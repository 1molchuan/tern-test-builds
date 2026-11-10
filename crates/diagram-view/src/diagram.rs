//! Mermaid diagrams as elements (`.mmd`): merman layout + retained SVG,
//! cached per source and theme, independent of rendered size.
//!
//! The page's `Mmd.mount(host, src, { fit })` (index.html L1272-1292) puts the
//! rendered `<svg>` inside a host that gets class `mmd`; context CSS sizes it
//! (`.mfig-body svg`, `.tl-prev .mmd svg`, `.thumb .mmd svg`, `.rv-mmd svg`).
//! The painter draws retained geometry for the theme on `:root`, preserving
//! vector detail through resizing and zoom.
//!
//! Parsing SVG (including text outlines) runs once on a worker thread.
//! Until geometry lands the painter asks for frames; [`settle_diagrams`]
//! waits for it before offscreen captures. The worker also prepares the other
//! theme. On wasm32 parsing runs when the UI collects the queued job, one
//! frame after the request; theme prefetch is skipped. Clipboard raster
//! export remains explicit and separate.

use std::{
	cell::{Cell, LazyCell, RefCell},
	collections::VecDeque,
	hash::{Hash, Hasher},
	rc::Rc,
	sync::Arc,
};

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use stencil_diagram::{Diagram, Fonts, Parsed};
use stencil_kit::Theme;
#[cfg(not(target_arch = "wasm32"))]
use stencil_thread::{Builder, Qos};
use stencil_ui::{Component, Handle, NodeId, PaintCx, Painted, Tag, Ui, gfx};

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
		crate::adopt_fonts(&ui.fonts);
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
		ui.set_painted(svg, DiagramPaint::new(source, self.fit));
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

/// Cached entries above which a sweep looks for idle ones.
const SWEEP_AT: usize = 32;

/// Cache insertions after which an unused entry of a source no painter shows
/// may go.
const IDLE: u64 = 32;

/// A cached value and the [`CLOCK`] reading of its last use.
struct Used<T> {
	/// The cached value.
	value: T,
	/// [`CLOCK`] when the entry was inserted or last used.
	tick:  u64,
}

impl<T> Used<T> {
	/// A new entry, counted as an insertion.
	fn new(value: T) -> Self {
		let tick = CLOCK.get() + 1;
		CLOCK.set(tick);
		Self { value, tick }
	}

	/// The value, marked as used now.
	fn touch(&mut self) -> &T {
		self.tick = CLOCK.get();
		&self.value
	}
}

/// Drops the entries that no painter shows and that no insertion or use has
/// kept for [`IDLE`] insertions, once the cache holds over [`SWEEP_AT`].
fn sweep<T>(cache: &mut FxHashMap<(u64, Theme), Used<T>>) {
	if cache.len() <= SWEEP_AT {
		return;
	}
	let now = CLOCK.get();
	SHOWN.with_borrow(|shown| {
		cache.retain(|&(hash, _), used| shown.contains_key(&hash) || now - used.tick <= IDLE);
	});
}

/// Rendered diagrams per (source hash, theme); `None` caches a render failure.
type DiagramCache = FxHashMap<(u64, Theme), Used<Option<Arc<Diagram>>>>;

thread_local! {
	/// Rendered diagrams per (source hash, theme).
	static DIAGRAMS: RefCell<DiagramCache> = RefCell::new(FxHashMap::default());
	/// Cache insertions so far, the age of [`Used`] entries.
	static CLOCK: Cell<u64> = const { Cell::new(0) };
	/// Painters alive per source hash: their diagrams stay cached.
	static SHOWN: RefCell<FxHashMap<u64, usize>> = RefCell::new(FxHashMap::default());
	/// The retained drawing worker and cache of this (UI) thread.
	static DRAWINGS: RefCell<Drawings> = RefCell::new(Drawings::new());
	/// The page fonts ([`crate::adopt_fonts`]) for diagrams laid out
	/// ([`diagram`]) or drawn ([`diagram_raster`], [`diagram_svg`]) on this
	/// thread.
	static FONTS: Fonts = Fonts::from_data(crate::page_fonts());
	/// Diagram recordings made on this thread.
	#[cfg(test)]
	static RECORDS: Cell<u32> = const { Cell::new(0) };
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
	/// Prepare retained drawing geometry.
	Prepare {
		/// Cache key: (source hash, theme).
		key:     (u64, Theme),
		/// The laid-out diagram.
		diagram: Arc<Diagram>,
	},
	/// Render the diagram for another theme ahead of a theme switch.
	Render {
		/// Mermaid source.
		source: Arc<str>,
		/// Theme to render for.
		theme:  Theme,
	},
}

/// A finished layout and retained drawing.
struct Done {
	/// Cache key: (source hash, theme).
	key:     (u64, Theme),
	/// The render, `None` when merman rejected the source.
	diagram: Option<Arc<Diagram>>,
	/// Retained geometry, `None` when SVG parsing failed.
	drawing: Option<gfx::Svg>,
}

/// Diagrams prepared off the UI thread and retained at every drawing size.
struct Drawings {
	/// Runs the jobs.
	worker:  Worker,
	/// Keys sent and not received yet, including theme prefetches.
	pending: FxHashSet<(u64, Theme)>,
	/// Retained drawings; `None` caches a preparation failure.
	ready:   FxHashMap<(u64, Theme), Used<Option<Rc<gfx::Svg>>>>,
}

impl Drawings {
	/// Starts the worker.
	fn new() -> Self {
		Self {
			worker:  Worker::spawn(),
			pending: FxHashSet::default(),
			ready:   FxHashMap::default(),
		}
	}

	/// Queues each source/theme once, independent of its rendered size.
	fn request(&mut self, key: (u64, Theme), job: impl FnOnce() -> Job) {
		if self.ready.contains_key(&key) || !self.pending.insert(key) {
			return;
		}
		if !self.worker.send(job()) {
			self.pending.remove(&key);
			self.ready.insert(key, Used::new(None));
		}
	}

	/// Frees the drawings and layouts of sources no longer shown.
	fn sweep(&mut self) {
		sweep(&mut self.ready);
		DIAGRAMS.with_borrow_mut(sweep);
	}

	/// Takes finished geometry and layouts. With `block`, waits for all
	/// pending jobs. Returns whether any drawing arrived.
	fn receive(&mut self, block: bool) -> bool {
		let mut any = false;
		loop {
			let waiting = block && !self.pending.is_empty();
			let Some(done) = self.worker.recv(waiting) else {
				if waiting {
					// The worker is gone: nothing pending will arrive.
					for key in self.pending.drain() {
						self.ready.insert(key, Used::new(None));
					}
				}
				self.sweep();
				return any;
			};
			self.pending.remove(&done.key);
			self
				.ready
				.insert(done.key, Used::new(done.drawing.map(Rc::new)));
			DIAGRAMS.with_borrow_mut(|cache| {
				cache
					.entry(done.key)
					.or_insert_with(|| Used::new(done.diagram));
			});
			any = true;
		}
	}
}

/// Job execution with the page fonts.
struct Jobs {
	/// Fonts text outlines are drawn with, loaded by the first job (the
	/// worker may start before a document gave the page fonts).
	fonts: LazyCell<Fonts>,
}

impl Jobs {
	/// Fonts that load with the first job.
	fn new() -> Self {
		Self { fonts: LazyCell::new(|| Fonts::from_data(crate::page_fonts())) }
	}

	/// Runs `job`; the UI deduplicates requests by source and theme.
	fn run(&self, job: Job) -> Done {
		let (key, diagram) = match job {
			Job::Prepare { key, diagram } => (key, Some(diagram)),
			Job::Render { source, theme } => {
				((source_hash(&source), theme), render(&source, theme, &self.fonts).map(Arc::new))
			},
		};
		let drawing = diagram.as_ref().and_then(|diagram| {
			let _span = tracing::trace_span!("diagram_parse").entered();
			Parsed::new(diagram, &self.fonts)
				.inspect_err(|e| tracing::debug!(error = %e, "cannot parse a diagram"))
				.ok()
				.map(|parsed| gfx::Svg::new(Arc::clone(parsed.tree())))
		});
		Done { key, diagram, drawing }
	}
}

/// The worker thread's channels.
#[cfg(not(target_arch = "wasm32"))]
struct Worker {
	/// Requests to the worker.
	jobs: flume::Sender<Job>,
	/// Finished jobs from the worker.
	done: flume::Receiver<Done>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Worker {
	/// Starts the worker thread, in the user class: diagrams on screen wait
	/// for it.
	fn spawn() -> Self {
		let (jobs, requests) = flume::unbounded::<Job>();
		let (finished, done) = flume::unbounded();
		Builder::new("stencil-diagram-svg", Qos::User)
			.spawn(move || work(&requests, &finished))
			.expect("the OS starts the diagram SVG thread");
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
			self.done.try_recv().ok()
		}
	}
}

/// SVG preparation queued for the UI thread (wasm32 has no threads).
#[cfg(target_arch = "wasm32")]
struct Worker {
	/// Job execution.
	jobs:   Jobs,
	/// Preparation jobs not run yet.
	queued: VecDeque<Job>,
}

#[cfg(target_arch = "wasm32")]
impl Worker {
	/// An empty queue.
	fn spawn() -> Self {
		Self { jobs: Jobs::new(), queued: VecDeque::new() }
	}

	/// Queues SVG preparation. Theme prefetch is skipped by the caller.
	fn send(&mut self, job: Job) -> bool {
		self.queued.push_back(job);
		true
	}

	/// Runs the next queued preparation (synchronously, so `block` changes
	/// nothing).
	fn recv(&mut self, _block: bool) -> Option<Done> {
		let job = self.queued.pop_front()?;
		Some(self.jobs.run(job))
	}
}

/// The worker loop: runs jobs until the UI thread hangs up, requested
/// geometry first and theme prefetches when none is queued.
#[cfg(not(target_arch = "wasm32"))]
fn work(requests: &flume::Receiver<Job>, finished: &flume::Sender<Done>) {
	let jobs = Jobs::new();
	let mut renders = VecDeque::new();
	loop {
		let job = match requests.try_recv() {
			Ok(job @ Job::Render { .. }) => {
				renders.push_back(job);
				continue;
			},
			Ok(job) => job,
			Err(flume::TryRecvError::Disconnected) => return,
			// Nothing queued: a deferred render, else wait.
			Err(flume::TryRecvError::Empty) => match renders.pop_front() {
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

/// Prepares `source` for the other theme, so a switch finds both its layout
/// and retained geometry cached. wasm32 skips this speculative work.
fn prefetch(source: &Arc<str>, theme: Theme) {
	if cfg!(target_arch = "wasm32") {
		return;
	}
	let other = match theme {
		Theme::Light => Theme::Dark,
		Theme::Dark => Theme::Light,
	};
	let key = (source_hash(source), other);
	let cached =
		DIAGRAMS.with_borrow_mut(|cache| cache.get_mut(&key).map(|used| used.touch().clone()));
	DRAWINGS.with_borrow_mut(|drawings| match cached {
		Some(Some(diagram)) => drawings.request(key, || Job::Prepare { key, diagram }),
		Some(None) => {},
		None => drawings.request(key, || Job::Render { source: Arc::clone(source), theme: other }),
	});
}

/// Blocks until every diagram drawing requested so far is prepared.
/// Returns whether any arrived: painting again then shows them (hosts call
/// this before capturing a frame so every diagram is in it).
pub fn settle_diagrams() -> bool {
	DRAWINGS.with_borrow_mut(|drawings| drawings.receive(true))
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
	let cached =
		|| DIAGRAMS.with_borrow_mut(|cache| cache.get_mut(&key).map(|used| used.touch().clone()));
	if let Some(diagram) = cached() {
		return diagram;
	}
	DRAWINGS.with_borrow_mut(|drawings| {
		// A requested theme may still be prefetched. Finish its existing
		// layout instead of rendering the same source/theme a second time.
		let waiting = drawings.pending.contains(&key);
		drawings.receive(waiting);
	});
	if let Some(diagram) = cached() {
		return diagram;
	}
	let rendered = FONTS
		.with(|fonts| render(source, theme, fonts))
		.map(Arc::new);
	DIAGRAMS.with_borrow_mut(|cache| cache.insert(key, Used::new(rendered.clone())));
	DRAWINGS.with_borrow_mut(Drawings::sweep);
	rendered
}

/// Renders `source` with merman for `theme`, measuring with `fonts`.
fn render(source: &str, theme: Theme, fonts: &Fonts) -> Option<Diagram> {
	let _span = tracing::trace_span!("diagram_render", bytes = source.len()).entered();
	let rendered = stencil_diagram::render(source, diagram_theme(theme), fonts).ok();
	if rendered.is_none() {
		// The error may quote the user's source: only its size is logged.
		tracing::debug!(bytes = source.len(), "a diagram does not render");
	}
	rendered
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

/// Retained geometry for a source/theme, requesting it only once. Until
/// parsing finishes, ask for another frame.
fn drawing(cx: &PaintCx<'_>, diagram: &Arc<Diagram>, key: (u64, Theme)) -> Option<Rc<gfx::Svg>> {
	let (drawing, waiting) = DRAWINGS.with_borrow_mut(|drawings| {
		drawings.receive(false);
		drawings.request(key, || Job::Prepare { key, diagram: Arc::clone(diagram) });
		let ready = drawings.ready.get_mut(&key);
		(ready.and_then(|used| used.touch().clone()), drawings.pending.contains(&key))
	});
	if waiting {
		cx.request_frame();
	}
	drawing
}

/// The `<svg>` content: the diagram of `source` placed per `fit` in the
/// content box (inside the border box, so the default ink holds).
struct DiagramPaint {
	/// The mermaid source.
	source: Arc<str>,
	/// [`source_hash`] of `source`.
	hash:   u64,
	/// Placement inside the box.
	fit:    DiagramFit,
}

impl DiagramPaint {
	/// A painter of `source`, which keeps its diagram cached while alive.
	fn new(source: Arc<str>, fit: DiagramFit) -> Self {
		let hash = source_hash(&source);
		SHOWN.with_borrow_mut(|shown| *shown.entry(hash).or_default() += 1);
		Self { source, hash, fit }
	}
}

impl Drop for DiagramPaint {
	fn drop(&mut self) {
		// The thread's locals may be gone when the UI drops at thread exit.
		let _ = SHOWN.try_with(|shown| {
			let mut shown = shown.borrow_mut();
			if let Some(count) = shown.get_mut(&self.hash) {
				*count -= 1;
				if *count == 0 {
					shown.remove(&self.hash);
				}
			}
		});
	}
}

impl Painted for DiagramPaint {
	/// Places retained SVG per `fit` in the content box.
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let rect = cx.content;
		let theme = Theme::current(cx.doc);
		let Some(diagram) = diagram(&self.source, theme) else {
			return;
		};
		let (w, h) = (diagram.width, diagram.height);
		if place(self.fit, rect, w, h).is_none() {
			return;
		}
		let key = (self.hash, theme);
		let Some(drawing) = drawing(cx, &diagram, key) else {
			return;
		};
		let mut hasher = FxHasher::default();
		key.hash(&mut hasher);
		let fit = self.fit;
		cx.retained(hasher.finish(), 0, rect, move |cx| {
			#[cfg(test)]
			RECORDS.set(RECORDS.get() + 1);
			let rect = cx.content;
			let Some((dest, slice)) = place(fit, rect, w, h) else {
				return;
			};
			if slice {
				cx.scene.push_clip(rect, gfx::Radii::ZERO);
			}
			drawing.draw(cx.scene, dest, None);
			if slice {
				cx.scene.pop_clip();
			}
		});
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::Document;

	use super::*;

	/// A diagram's recording is reused while it scrolls and repaints, and
	/// recorded again for a new theme.
	#[test]
	fn diagrams_record_once_per_theme() {
		let Ok(gpu) = gfx::Gpu::new() else {
			tracing::warn!("no GPU; skipping");
			return;
		};
		let mut fonts = stencil_ui::text::FontSystem::new();
		stencil_theme_geist::GEIST
			.register_fonts(&mut fonts)
			.expect("the Geist faces parse");
		crate::adopt_fonts(&fonts);
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut doc = Document::new();
		let errors =
			doc.add_sheet("t.css", "body{margin:0}svg{display:block;width:200px;height:120px}");
		assert!(errors.is_empty(), "{errors:?}");
		doc.set_viewport(200.0, 120.0, 1.0);
		let svg = doc.create(Tag::Svg);
		let body = doc.body();
		doc.append(body, svg);
		doc.set_painted(
			svg,
			DiagramPaint::new(Arc::from("graph TD\n  A --> B"), DiagramFit::Contain),
		);
		let mut now = 0.0;
		let mut frame = |doc: &mut Document| {
			doc.mark_paint(svg);
			doc.update(now);
			doc.scene(&gpu, &mut renderer);
			now += 16.0;
			settle_diagrams();
			RECORDS.get()
		};
		frame(&mut doc);
		assert_eq!(frame(&mut doc), 1, "the drawing records once ready");
		assert_eq!(frame(&mut doc), 1, "repainting reuses the recording");
		let root = doc.root();
		doc.set_attr(root, "data-theme", "dark");
		frame(&mut doc);
		assert_eq!(frame(&mut doc), 2, "a new theme records once");
		assert_eq!(frame(&mut doc), 2, "and is reused");
	}
}
