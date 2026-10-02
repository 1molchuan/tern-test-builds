//! Mermaid diagrams as elements (`.mmd`): merman layout + resvg raster, cached
//! per theme and size.
//!
//! The page's `Mmd.mount(host, src, { fit })` (index.html L1272-1292) puts the
//! rendered `<svg>` inside a host that gets class `mmd`; context CSS sizes it
//! (`.mfig-body svg`, `.tl-prev .mmd svg`, `.thumb .mmd svg`, `.rv-mmd svg`).
//! Here the `<svg>` element carries a painter that draws the diagram raster
//! for the theme on `:root` at paint time, so theme switches re-render.
//!
//! Rasters are drawn on a worker thread: parsing a diagram's SVG (text to
//! outlines) and rasterizing it take tens of ms for the larger figures, too
//! long for a frame. Until a raster lands the painter shows the diagram's
//! last raster at another size (scaled) or nothing, and asks for frames;
//! [`settle_diagrams`] waits for them (offscreen captures). wasm32 has no
//! threads: there the rasters run on the UI thread when the painter collects
//! them, one frame after the request.

#[cfg(target_arch = "wasm32")]
use std::collections::VecDeque;
use std::{
	borrow::Cow,
	cell::RefCell,
	hash::{Hash, Hasher},
	rc::Rc,
	sync::Arc,
};
#[cfg(not(target_arch = "wasm32"))]
use std::{collections::VecDeque, thread};

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use stencil_color::PremulRgba8;
use stencil_diagram::{Diagram, Fonts, Parsed};
use stencil_ui::{Component, Handle, NodeId, PaintCx, Tag, Ui, gfx};

use crate::{Theme, fonts};

/// How the diagram sits in the `<svg>` box (the SVG's `preserveAspectRatio`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DiagramFit {
	/// Intrinsic size capped to the container width (`.mfig-body
	/// svg{max-width:100%;height:auto}`); the element is sized from the
	/// diagram.
	#[default]
	Natural,
	/// `xMidYMid meet` inside a CSS-sized box (`Mmd.mount(…, { fit: true })`).
	Contain,
	/// The tile preview rule (L2566): viewBox aspect > 1.6 ? `xMidYMid meet` :
	/// `xMidYMin slice`.
	Auto,
}

/// A mermaid diagram: `<div class="mmd"><svg></svg></div>`; with a
/// [`DiagramView::label`] the host is `role="img"` with that `aria-label`.
#[derive(Clone, Debug, Default)]
pub struct DiagramView {
	/// Mermaid source.
	source: String,
	/// Placement inside the box.
	fit:    DiagramFit,
	/// Accessible name; the host becomes an image with it.
	label:  Option<String>,
}

impl DiagramView {
	/// Sets the mermaid source.
	#[must_use]
	pub fn source(mut self, source: impl Into<String>) -> Self {
		self.source = source.into();
		self
	}

	/// Sets the placement.
	#[must_use]
	pub const fn fit(mut self, fit: DiagramFit) -> Self {
		self.fit = fit;
		self
	}

	/// Names the diagram (its caption or title): the host becomes
	/// `role="img"` with this `aria-label`, the painted diagram having no text
	/// of its own. Unnamed diagrams stay plain containers.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = Some(label.into());
		self
	}

	/// Renders into an existing `host` like the page's `Mmd.mount(host, src)`:
	/// adds class `mmd` and fills it with the diagram's `<svg>` (or a
	/// `pre.mmd-fallback` with the source when mermaid rejects it, host
	/// `.failed`).
	pub fn attach<A: 'static>(self, ui: &mut Ui<A>, host: NodeId) -> DiagramHandle {
		ui.add_class(host, "mmd");
		if let Some(label) = self.label {
			ui.set_attr(host, "role", "img");
			ui.set_attr(host, "aria-label", label);
		}
		let mut handle = DiagramHandle { root: host, svg: host, fit: self.fit };
		handle.set_source(ui, &self.source);
		handle
	}
}

/// A mounted [`DiagramView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagramHandle {
	/// The `.mmd` host.
	pub root: NodeId,
	/// The `<svg>` element (the `pre.mmd-fallback` when the source failed to
	/// render).
	pub svg:  NodeId,
	/// Placement inside the box.
	pub fit:  DiagramFit,
}

impl Handle for DiagramHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl DiagramHandle {
	/// Replaces the diagram (re-renders the host's content).
	pub fn set_source<A: 'static>(&mut self, ui: &mut Ui<A>, source: &str) {
		ui.clear_children(self.root);
		ui.remove_class(self.root, "failed");
		let source: Arc<str> = Arc::from(source);
		let Some(diagram) = diagram(&source, Theme::current(ui.document())) else {
			let pre = ui.create(Tag::Pre);
			ui.add_class(pre, "mmd-fallback");
			ui.append_text(pre, &source);
			ui.append(self.root, pre);
			ui.add_class(self.root, "failed");
			self.svg = pre;
			return;
		};
		prefetch(&source, Theme::current(ui.document()));
		let svg = ui.create(Tag::Svg);
		if self.fit == DiagramFit::Natural {
			ui.set_intrinsic(svg, Some([diagram.width, diagram.height]));
		}
		let fit = self.fit;
		ui.set_painter(svg, Some(Rc::new(move |cx: &mut PaintCx<'_>| paint(&source, fit, cx))));
		ui.append(self.root, svg);
		self.svg = svg;
	}

	/// Viewport rect of the node (`g.node`) whose id satisfies `matches` in the
	/// diagram rendered from `source` (the source this handle shows), placed
	/// the way the painter places the diagram in the `<svg>` box: the page's
	/// `svg.querySelector('g.node…').getBoundingClientRect()`. Review mode's
	/// `placeAnn` pins its note to the `limiter` node with it. `None` without
	/// a render or a matching node.
	pub fn node_rect<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		source: &str,
		matches: impl Fn(&str) -> bool,
	) -> Option<gfx::Rect> {
		let diagram = diagram(source, Theme::current(ui.document()))?;
		let [x, y, w, h] = diagram.node_box(matches)?;
		let (dest, _) = place(self.fit, ui.rect(self.svg), diagram.width, diagram.height)?;
		let s = dest.w / diagram.width;
		Some(gfx::Rect::new(dest.x + x * s, dest.y + y * s, w * s, h * s))
	}
}

impl<A: 'static> Component<A> for DiagramView {
	type Handle = DiagramHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> DiagramHandle {
		let root = ui.create(Tag::Div);
		ui.append(parent, root);
		self.attach(ui, root)
	}
}

/// Rendered diagrams per (source hash, theme); `None` caches a render failure.
type DiagramCache = FxHashMap<(u64, Theme), Option<Arc<Diagram>>>;

thread_local! {
	/// Rendered diagrams per (source hash, theme).
	static DIAGRAMS: RefCell<DiagramCache> = RefCell::new(FxHashMap::default());
	/// The raster worker of this (UI) thread.
	static RASTERS: RefCell<Rasterizer> = RefCell::new(Rasterizer::new());
	/// The page fonts for diagrams drawn on this thread ([`diagram_raster`],
	/// [`diagram_svg`]).
	static FONTS: Fonts = Fonts::from_data(page_fonts());
}

/// The page fonts' bytes, skipping (and logging) unreadable files.
fn page_fonts() -> impl Iterator<Item = Cow<'static, [u8]>> {
	fonts::files().filter_map(|font| {
		font
			.inspect_err(|e| tracing::warn!(error = %e, "cannot read a page font for diagrams"))
			.ok()
	})
}

/// Largest copied raster, in pixels ([`diagram_raster`]).
const COPY_PIXELS: f32 = 16e6;

/// Mermaid `source` drawn for `theme` as a standalone raster, or `None`.
///
/// Drawn at `scale` device px per CSS px (capped at 16 Mpx) over the theme's
/// page background, on this thread: a raster that stands on its own (Copy
/// Image). `None` when the source does not render.
pub fn diagram_raster(source: &str, theme: Theme, scale: f32) -> Option<stencil_diagram::Raster> {
	let diagram = diagram(source, theme)?;
	let cap = (COPY_PIXELS / (diagram.width * diagram.height).max(1.0)).sqrt();
	let parsed = FONTS.with(|fonts| Parsed::new(&diagram, fonts).ok())?;
	parsed
		.rasterize_on(scale.min(cap), diagram_theme(theme).background())
		.ok()
}

/// Mermaid `source` drawn for `theme` as a standalone SVG over the theme's
/// page background, text as outlines (a viewer shows it without the page
/// fonts). `None` when the source does not render.
pub fn diagram_svg(source: &str, theme: Theme) -> Option<String> {
	let diagram = diagram(source, theme)?;
	let parsed = FONTS.with(|fonts| Parsed::new(&diagram, fonts).ok())?;
	Some(parsed.to_svg(diagram_theme(theme).background()))
}

/// The diagram crate's name for `theme`.
const fn diagram_theme(theme: Theme) -> stencil_diagram::Theme {
	match theme {
		Theme::Light => stencil_diagram::Theme::Light,
		Theme::Dark => stencil_diagram::Theme::Dark,
	}
}

/// A request for the worker.
enum Job {
	/// Draw a raster.
	Raster {
		/// Raster cache key (source, theme, pixel size).
		key:     u64,
		/// Parsed-tree cache key: (source hash, theme).
		source:  (u64, Theme),
		/// The diagram.
		diagram: Arc<Diagram>,
		/// Device px per CSS px.
		scale:   f32,
		/// Pixel size of the raster.
		size:    [u32; 2],
	},
	/// Render the diagram for another theme ahead of a theme switch.
	Render {
		/// Mermaid source.
		source: Arc<str>,
		/// Theme to render for.
		theme:  Theme,
	},
}

/// A finished job.
enum Done {
	/// A raster.
	Raster {
		/// The job's raster key.
		key:    u64,
		/// The job's pixel size.
		size:   [u32; 2],
		/// Premultiplied pixels of `size`; `None` when the diagram failed to
		/// parse or rasterize.
		pixels: Option<Vec<PremulRgba8>>,
	},
	/// A render for [`DIAGRAMS`].
	Render {
		/// Cache key: (source hash, theme).
		key:     (u64, Theme),
		/// The render, `None` when merman rejected the source.
		diagram: Option<Diagram>,
	},
}

/// Diagram rasters drawn off the UI thread.
struct Rasterizer {
	/// Runs the jobs.
	worker:  Worker,
	/// Keys sent and not received yet.
	pending: FxHashSet<u64>,
	/// Received rasters not uploaded yet: (key, pixel size, pixels).
	ready:   Vec<(u64, [u32; 2], Vec<PremulRgba8>)>,
	/// Keys the worker failed to draw (not requested again).
	failed:  FxHashSet<u64>,
	/// Per (source hash, theme): the last raster painted (key, pixel size),
	/// shown scaled while another size is drawn.
	last:    FxHashMap<(u64, Theme), (u64, [u32; 2])>,
}

impl Rasterizer {
	/// Starts the worker.
	fn new() -> Self {
		Self {
			worker:  Worker::spawn(),
			pending: FxHashSet::default(),
			ready:   Vec::new(),
			failed:  FxHashSet::default(),
			last:    FxHashMap::default(),
		}
	}

	/// Takes finished jobs: rasters into [`Self::ready`], renders into
	/// [`DIAGRAMS`]. With `block`, waits for every pending raster. Returns
	/// whether any raster arrived.
	fn receive(&mut self, block: bool) -> bool {
		let mut any = false;
		loop {
			let waiting = block && !self.pending.is_empty();
			let Some(done) = self.worker.recv(waiting) else {
				if waiting {
					// The worker is gone: nothing pending will arrive.
					self.pending.clear();
				}
				return any;
			};
			match done {
				Done::Raster { key, size, pixels } => {
					self.pending.remove(&key);
					match pixels {
						Some(pixels) => self.ready.push((key, size, pixels)),
						None => {
							self.failed.insert(key);
						},
					}
					any = true;
				},
				Done::Render { key, diagram } => DIAGRAMS.with_borrow_mut(|cache| {
					cache.entry(key).or_insert_with(|| diagram.map(Arc::new));
				}),
			}
		}
	}
}

/// Job execution: the page fonts plus parsed trees per (source hash, theme).
struct Jobs {
	/// Fonts text outlines are drawn with.
	fonts:  Fonts,
	/// Parsed trees; `None` caches a parse failure.
	parsed: FxHashMap<(u64, Theme), Option<Parsed>>,
}

impl Jobs {
	/// Loads the page fonts (unreadable files are skipped).
	fn new() -> Self {
		Self { fonts: Fonts::from_data(page_fonts()), parsed: FxHashMap::default() }
	}

	/// Runs `job`.
	fn run(&mut self, job: Job) -> Done {
		match job {
			Job::Raster { key, source, diagram, scale, size } => {
				let _span =
					tracing::trace_span!("diagram_raster", width = size[0], height = size[1]).entered();
				let fonts = &self.fonts;
				let tree = self.parsed.entry(source).or_insert_with(|| {
					Parsed::new(&diagram, fonts)
						.inspect_err(|e| tracing::debug!(error = %e, "cannot parse a diagram"))
						.ok()
				});
				let pixels = tree.as_ref().and_then(|tree| draw(tree, scale, size));
				Done::Raster { key, size, pixels }
			},
			Job::Render { source, theme } => {
				Done::Render { key: (source_hash(&source), theme), diagram: render(&source, theme) }
			},
		}
	}
}

/// The worker thread's channels.
#[cfg(not(target_arch = "wasm32"))]
struct Worker {
	/// Requests to the worker.
	jobs: kanal::Sender<Job>,
	/// Finished jobs from the worker.
	done: kanal::Receiver<Done>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Worker {
	/// Starts the worker thread.
	fn spawn() -> Self {
		let (jobs, requests) = kanal::unbounded::<Job>();
		let (finished, done) = kanal::unbounded();
		thread::Builder::new()
			.name("stencil-diagram-raster".to_owned())
			.spawn(move || work(&requests, &finished))
			.expect("the OS starts the diagram raster thread");
		Self { jobs, done }
	}

	/// Queues `job`; `false` when the worker is gone.
	#[expect(clippy::needless_pass_by_ref_mut, reason = "same signature as the wasm32 queue")]
	fn send(&mut self, job: Job) -> bool {
		self.jobs.send(job).is_ok()
	}

	/// The next finished job, waiting for one with `block`; `None` when none
	/// is finished (or the worker is gone).
	#[expect(clippy::needless_pass_by_ref_mut, reason = "same signature as the wasm32 queue")]
	fn recv(&mut self, block: bool) -> Option<Done> {
		if block {
			self.done.recv().ok()
		} else {
			self.done.try_recv().ok().flatten()
		}
	}
}

/// Rasters queued for the UI thread (wasm32 has no threads).
#[cfg(target_arch = "wasm32")]
struct Worker {
	/// Job execution.
	jobs:    Jobs,
	/// Raster jobs not run yet.
	rasters: VecDeque<Job>,
}

#[cfg(target_arch = "wasm32")]
impl Worker {
	/// An empty queue.
	fn spawn() -> Self {
		Self { jobs: Jobs::new(), rasters: VecDeque::new() }
	}

	/// Queues a raster. Prefetch renders are dropped: on the UI thread they
	/// would cost the frame time they exist to save.
	fn send(&mut self, job: Job) -> bool {
		if matches!(job, Job::Raster { .. }) {
			self.rasters.push_back(job);
		}
		true
	}

	/// Runs the next queued raster (synchronously, so `block` changes
	/// nothing).
	fn recv(&mut self, _block: bool) -> Option<Done> {
		let job = self.rasters.pop_front()?;
		Some(self.jobs.run(job))
	}
}

/// The worker loop: runs jobs until the UI thread hangs up, rasters first
/// (someone waits for them) and prefetch renders when none is queued.
#[cfg(not(target_arch = "wasm32"))]
fn work(requests: &kanal::Receiver<Job>, finished: &kanal::Sender<Done>) {
	let mut jobs = Jobs::new();
	let mut renders = VecDeque::new();
	loop {
		let job = match requests.try_recv() {
			Ok(Some(job @ Job::Render { .. })) => {
				renders.push_back(job);
				continue;
			},
			Ok(Some(job)) => job,
			Err(_) => return,
			// Nothing queued: a deferred render, else wait.
			Ok(None) => match renders.pop_front() {
				Some(job) => job,
				None => match requests.recv() {
					Ok(job) => job,
					Err(_) => return,
				},
			},
		};
		if finished.send(jobs.run(job)).is_err() {
			return;
		}
	}
}

/// Queues a render of `source` for the theme other than `theme`, so a theme
/// switch finds it cached instead of running merman in the painter.
fn prefetch(source: &Arc<str>, theme: Theme) {
	let other = match theme {
		Theme::Light => Theme::Dark,
		Theme::Dark => Theme::Light,
	};
	if DIAGRAMS.with_borrow(|cache| cache.contains_key(&(source_hash(source), other))) {
		return;
	}
	RASTERS.with_borrow_mut(|r| {
		// A gone worker only loses the head start.
		if !r
			.worker
			.send(Job::Render { source: Arc::clone(source), theme: other })
		{
			tracing::debug!("the diagram worker is gone, no prefetch");
		}
	});
}

/// Rasterizes `tree` at `scale` into `size` premultiplied pixels.
fn draw(tree: &Parsed, scale: f32, size: [u32; 2]) -> Option<Vec<PremulRgba8>> {
	let raster = tree
		.rasterize(scale)
		.inspect_err(|e| tracing::debug!(error = %e, "cannot rasterize a diagram"))
		.ok()?;
	if [raster.width, raster.height] == size {
		return Some(raster.pixels);
	}
	let mut pixmap = tiny_skia::Pixmap::new(size[0], size[1])?;
	let src = tiny_skia::PixmapRef::from_bytes(
		bytemuck::cast_slice(&raster.pixels),
		raster.width,
		raster.height,
	)?;
	pixmap.draw_pixmap(
		0,
		0,
		src,
		&tiny_skia::PixmapPaint::default(),
		tiny_skia::Transform::identity(),
		None,
	);
	Some(PremulRgba8::vec_from_bytes(pixmap.take()))
}

/// Blocks until every diagram raster requested so far is drawn. Returns
/// whether any was pending: painting again then shows them (hosts call this
/// before capturing a frame so every diagram is in it).
pub fn settle_diagrams() -> bool {
	RASTERS.with_borrow_mut(|r| r.receive(true))
}

/// Hash of a diagram source.
fn source_hash(source: &str) -> u64 {
	let mut hasher = FxHasher::default();
	source.hash(&mut hasher);
	hasher.finish()
}

/// The page's `Mmd.render(src)` for `theme`, cached (renders the worker
/// finished ahead included).
fn diagram(source: &str, theme: Theme) -> Option<Arc<Diagram>> {
	let key = (source_hash(source), theme);
	let cached = || DIAGRAMS.with_borrow(|cache| cache.get(&key).cloned());
	if let Some(diagram) = cached() {
		return diagram;
	}
	RASTERS.with_borrow_mut(|r| r.receive(false));
	if let Some(diagram) = cached() {
		return diagram;
	}
	let rendered = render(source, theme).map(Arc::new);
	DIAGRAMS.with_borrow_mut(|cache| cache.insert(key, rendered.clone()));
	rendered
}

/// Renders `source` with merman for `theme`.
fn render(source: &str, theme: Theme) -> Option<Diagram> {
	let _span = tracing::trace_span!("diagram_render", bytes = source.len()).entered();
	let rendered = stencil_diagram::render(source, diagram_theme(theme)).ok();
	if rendered.is_none() {
		// The error may quote the user's source: only its size is logged.
		tracing::debug!(bytes = source.len(), "a diagram does not render");
	}
	rendered
}

/// Pixel extent of `len` CSS px at `scale` (as [`Parsed::rasterize`] sizes
/// its pixmap).
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "positive, bounded pixel sizes"
)]
fn px(len: f32, scale: f32) -> u32 {
	(len * scale).ceil().max(1.0) as u32
}

/// Where a `w`×`h` diagram lands in box `rect` per `fit`, and whether it is
/// clipped to the box (`slice`); `None` for empty sizes.
fn place(fit: DiagramFit, rect: gfx::Rect, w: f32, h: f32) -> Option<(gfx::Rect, bool)> {
	if rect.w <= 0.0 || rect.h <= 0.0 || w <= 0.0 || h <= 0.0 {
		return None;
	}
	let slice = fit == DiagramFit::Auto && w / h <= 1.6;
	let s = if slice {
		(rect.w / w).max(rect.h / h)
	} else {
		(rect.w / w).min(rect.h / h)
	};
	let (dw, dh) = (w * s, h * s);
	let x = rect.x + (rect.w - dw) * 0.5;
	let y = if slice {
		rect.y
	} else {
		rect.y + (rect.h - dh) * 0.5
	};
	Some((gfx::Rect::new(x, y, dw, dh), slice))
}

/// The raster of `diagram` for key `key` at pixel size `size`: cached, just
/// drawn by the worker, or requested from it, in which case the diagram's
/// last raster at another size stands in and the painter asks for frames
/// until the right one lands. Uploads every raster the worker finished
/// (they then age out of the paint cache like any unused raster).
fn raster(
	cx: &mut PaintCx<'_>,
	diagram: &Arc<Diagram>,
	source: (u64, Theme),
	key: u64,
	scale: f32,
	size: [u32; 2],
) -> Option<gfx::ImageId> {
	let ready = RASTERS.with_borrow_mut(|r| {
		r.receive(false);
		std::mem::take(&mut r.ready)
	});
	for (key, size, pixels) in ready {
		cx.insert_raster_image(key, size, pixels);
	}
	if let Some(image) = cx.cached_raster_image(key, size) {
		RASTERS.with_borrow_mut(|r| r.last.insert(source, (key, size)));
		return Some(image);
	}
	let (waiting, stale) = RASTERS.with_borrow_mut(|r| {
		if !r.failed.contains(&key) && r.pending.insert(key) {
			let job = Job::Raster { key, source, diagram: Arc::clone(diagram), scale, size };
			if !r.worker.send(job) {
				r.pending.remove(&key);
			}
		}
		(r.pending.contains(&key), r.last.get(&source).copied())
	});
	if waiting {
		cx.request_frame();
	}
	let (key, size) = stale?;
	cx.cached_raster_image(key, size)
}

/// The diagram painter: places the raster per `fit` in the content box.
fn paint(source: &str, fit: DiagramFit, cx: &mut PaintCx<'_>) {
	let rect = cx.content;
	let theme = Theme::current(cx.doc);
	let Some(diagram) = diagram(source, theme) else {
		return;
	};
	let (w, h) = (diagram.width, diagram.height);
	let Some((dest, slice)) = place(fit, rect, w, h) else {
		return;
	};
	let s = dest.w / w;
	let scale = s * cx.scale;
	let size = [px(w, scale), px(h, scale)];
	let hash = source_hash(source);
	let mut hasher = FxHasher::default();
	("mmd", hash, theme, size).hash(&mut hasher);
	let key = hasher.finish();
	let Some(image) = raster(cx, &diagram, (hash, theme), key, scale, size) else {
		return;
	};
	if slice {
		cx.scene.push_clip(rect, gfx::Radii::ZERO);
		cx.scene
			.image(dest, gfx::Radii::ZERO, image, 1.0, gfx::Sampling::Linear);
		cx.scene.pop_clip();
	} else {
		cx.scene
			.image(dest, gfx::Radii::ZERO, image, 1.0, gfx::Sampling::Linear);
	}
}
