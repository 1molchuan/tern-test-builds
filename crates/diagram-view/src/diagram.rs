//! Mermaid diagrams as elements (`.mmd`): merman layout + retained SVG,
//! cached per source and theme, independent of rendered size.
//!
//! The page's `Mmd.mount(host, src, { fit })` (index.html L1272-1292) puts the
//! rendered `<svg>` inside a host that gets class `mmd`; context CSS sizes it
//! (`.mfig-body svg`, `.tl-prev .mmd svg`, `.thumb .mmd svg`, `.rv-mmd svg`).
//! The painter draws retained geometry for the theme on `:root`, preserving
//! vector detail through resizing and zoom.
//!
//! Markdown fences lay out and prepare their SVG on a worker thread.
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

use parking_lot::Mutex;
use stencil_diagram::{Diagram, Fonts, Parsed};
use stencil_hash::HashMap;
use stencil_kit::Theme;
use stencil_thread::Wake;
#[cfg(native)]
use stencil_thread::{Builder, Qos};
use stencil_ui::{Component, Document, Handle, HasUi, NodeId, PaintCx, Painted, Tag, Ui, gfx};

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
		label_host(ui, host, self.label);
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
		let theme = Theme::current(ui.document());
		let source: Arc<str> = Arc::from(source);
		let layout = diagram(&source, theme);
		self.svg = show(ui, self.root, source, self.fit, theme, layout.as_deref(), false);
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
		let node = diagram.node_box(matches)?;
		let (dest, _) = place(self.fit, ui.rect(self.svg), diagram.width, diagram.height)?;
		let s = dest.w / diagram.width;
		Some(gfx::Rect::from_origin_size(dest.origin() + node.origin() * s, node.size() * s))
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

/// Attaches a Markdown fence, showing a placeholder while a cold layout runs.
///
/// A flowchart that has to shrink to fit the fence's width is laid out the
/// other way when that shows it [`TURN_GAIN`] times larger ([`turned`]): a
/// long left-to-right chain on a narrow card or a phone reads top-down. Its
/// host is `.turns` (a sheet may give other diagrams more room instead); its
/// Open, Copy and Source keep the authored source.
pub fn attach_fence<A: HasUi>(ui: &mut Ui<A>, host: NodeId, source: Arc<str>, label: String) {
	crate::adopt_fonts(&ui.fonts);
	label_host(ui, host, Some(label));
	let other = turned(&source);
	ui.toggle_class(host, "turns", other.is_some());
	match other {
		Some(other) => observe_turn(ui, host, Arc::clone(&source), Arc::from(other)),
		None => ui.unobserve_size(host),
	}
	let theme = Theme::current(ui.document());
	let key = (source_hash(&source), theme);
	// The wasm queue runs its jobs while collecting results. Let the
	// callback collect them there, never the Markdown build itself.
	let layout = if cfg!(native) {
		ready_layout(key)
	} else {
		cached_layout(key)
	};
	if let Some(layout) = layout {
		show(ui, host, source, DiagramFit::Natural, theme, layout.as_deref(), true);
		return;
	}
	request_layout(key, &source, ui.work_wake());
	let shown = Shown::new(key.0);
	let wait = ui.create(Tag::Div);
	ui.add_class(wait, "mmd-wait");
	ui.append(host, wait);
	ui.after_work(move |app| {
		let _shown = &shown;
		let ui = app.ui();
		if !ui.contains(wait) || ui.parent(wait) != Some(host) {
			return true;
		}
		let Some(layout) = ready_layout(key) else {
			return false;
		};
		show(ui, host, Arc::clone(&source), DiagramFit::Natural, theme, layout.as_deref(), true);
		true
	});
}

/// How much larger the other direction must show a flowchart in its fence's
/// width before the fence lays it out that way ([`attach_fence`]).
const TURN_GAIN: f32 = 1.5;

/// Mermaid flowchart `source` laid out the other way: a top-down one (`TB`,
/// `TD`, `BT` or no direction) left to right, a left-to-right one (`LR`,
/// `RL`) top-down. Front matter, blank lines and `%%` lines before the header
/// stay. `None` for any other diagram or a direction this does not know.
fn turned(source: &str) -> Option<String> {
	let mut at = 0;
	let mut front_matter = false;
	for (index, line) in source.split_inclusive('\n').enumerate() {
		let start = at;
		at += line.len();
		let text = line.trim();
		if front_matter {
			front_matter = text != "---";
			continue;
		}
		if index == 0 && text == "---" {
			front_matter = true;
			continue;
		}
		if text.is_empty() || text.starts_with("%%") {
			continue;
		}
		let head = line.trim_start();
		let keyword = ["flowchart", "graph"].into_iter().find(|keyword| {
			head.strip_prefix(keyword).is_some_and(|rest| {
				rest
					.chars()
					.next()
					.is_none_or(|c| c.is_whitespace() || c == ';')
			})
		})?;
		let after = start + (line.len() - head.len()) + keyword.len();
		let rest = &source[after..at];
		let word = rest.trim_start();
		let from = at - word.len();
		let word = &word[..word
			.find(|c: char| c.is_whitespace() || c == ';')
			.unwrap_or(word.len())];
		let (replace, with) = match word {
			"" => (after..after, " LR"),
			"TB" | "TD" | "BT" => (from..from + 2, "LR"),
			"LR" | "RL" => (from..from + 2, "TD"),
			_ => return None,
		};
		let mut out = String::with_capacity(source.len() + with.len());
		out.push_str(&source[..replace.start]);
		out.push_str(with);
		out.push_str(&source[replace.end..]);
		return Some(out);
	}
	None
}

/// A fence's flowchart both ways ([`attach_fence`]).
struct Turn {
	/// The authored source.
	authored: Arc<str>,
	/// The source laid out the other way ([`turned`]).
	turned:   Arc<str>,
	/// Whether the fence shows the turned layout.
	shown:    Cell<bool>,
	/// Keeps both layouts cached while the fence lives.
	_pins:    [Shown; 2],
}

/// Shows `authored` or `turned` in fence `host`, whichever its width
/// favours ([`fit_turn`]), again whenever the host's size changes.
fn observe_turn<A: HasUi>(ui: &mut Ui<A>, host: NodeId, authored: Arc<str>, turned: Arc<str>) {
	let turn = Rc::new(Turn {
		_pins: [Shown::new(source_hash(&authored)), Shown::new(source_hash(&turned))],
		authored,
		turned,
		shown: Cell::new(false),
	});
	ui.observe_size(host, move |app: &mut A, host, _| fit_turn(app.ui(), host, &turn));
}

/// Shows `turn`'s turned layout in `host` when it fits the host's content
/// width at [`TURN_GAIN`] times the authored layout's scale, else the
/// authored one. A turned layout not laid out yet is requested, and the host
/// told again once it lands.
fn fit_turn<A: HasUi>(ui: &mut Ui<A>, host: NodeId, turn: &Turn) {
	let width = ui.content_size(host).w;
	let waiting = ui
		.children(host)
		.first()
		.is_some_and(|&child| ui.has_class(child, "mmd-wait"));
	if width <= 0.0 || waiting {
		return;
	}
	let theme = Theme::current(ui.document());
	let turned_key = (source_hash(&turn.turned), theme);
	let Some(Some(authored)) = ready_layout((source_hash(&turn.authored), theme)) else {
		return;
	};
	let turned = match ready_layout(turned_key) {
		Some(Some(turned)) => turned,
		Some(None) => return,
		None => {
			request_layout(turned_key, &turn.turned, ui.work_wake());
			ui.after_work(move |app: &mut A| {
				let ui = app.ui();
				if ui.contains(host) && ready_layout(turned_key).is_none() {
					return false;
				}
				ui.renotify_size(host);
				true
			});
			return;
		},
	};
	let scale = |diagram: &Diagram| (width / diagram.width).min(1.0);
	let turn_it = scale(&turned) >= TURN_GAIN * scale(&authored);
	if turn_it == turn.shown.get() {
		return;
	}
	turn.shown.set(turn_it);
	let (source, layout) = if turn_it {
		(&turn.turned, turned)
	} else {
		(&turn.authored, authored)
	};
	show(ui, host, Arc::clone(source), DiagramFit::Natural, theme, Some(&layout), true);
}

/// Marks the host and gives labelled diagrams image semantics.
fn label_host(doc: &mut Document, host: NodeId, label: Option<String>) {
	doc.add_class(host, "mmd");
	if let Some(label) = label {
		doc.set_attr(host, "role", "img");
		doc.set_attr(host, "aria-label", label);
	}
}

/// Shows a known layout or the source of a rejected diagram.
fn show(
	doc: &mut Document,
	host: NodeId,
	source: Arc<str>,
	fit: DiagramFit,
	theme: Theme,
	layout: Option<&Diagram>,
	asynchronous: bool,
) -> NodeId {
	doc.clear_children(host);
	doc.toggle_class(host, "failed", layout.is_none());
	let node = if let Some(layout) = layout {
		prefetch(&source, theme);
		let svg = doc.create(Tag::Svg);
		if fit == DiagramFit::Natural {
			doc.set_intrinsic(svg, Some(gfx::Size::new(layout.width, layout.height)));
		}
		doc.set_painted(svg, DiagramPaint::new(source, fit, asynchronous));
		svg
	} else {
		let pre = doc.create(Tag::Pre);
		doc.add_class(pre, "mmd-fallback");
		doc.append_text(pre, &source);
		pre
	};
	doc.append(host, node);
	node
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
fn sweep<T>(cache: &mut HashMap<(u64, Theme), Used<T>>) {
	if cache.len() <= SWEEP_AT {
		return;
	}
	let now = CLOCK.get();
	SHOWN.with_borrow(|shown| {
		cache.retain(|&(hash, _), used| shown.contains_key(&hash) || now - used.tick <= IDLE);
	});
}

/// Rendered diagrams per (source hash, theme); `None` caches a render failure.
type DiagramCache = HashMap<CacheKey, Used<Option<Arc<Diagram>>>>;

/// One rendered source in one page theme.
type CacheKey = (u64, Theme);

thread_local! {
	/// Rendered diagrams per (source hash, theme).
	static DIAGRAMS: RefCell<DiagramCache> = RefCell::new(HashMap::default());
	/// Cache insertions so far, the age of [`Used`] entries.
	static CLOCK: Cell<u64> = const { Cell::new(0) };
	/// Painters alive per source hash: their diagrams stay cached.
	static SHOWN: RefCell<HashMap<u64, usize>> = RefCell::new(HashMap::default());
	/// The retained drawing worker and cache of this (UI) thread.
	static DRAWINGS: RefCell<Drawings> = RefCell::new(Drawings::new());
	/// Foreground work was queued since the last layout settler.
	static LAYOUT_QUEUED: Cell<bool> = const { Cell::new(false) };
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
struct Job {
	/// Cache key shared with the UI.
	key:   CacheKey,
	/// What to build.
	work:  Work,
	/// Documents to wake after delivering it; `None` after delivery.
	wakes: Arc<Wakes>,
}

/// Wakers waiting for one job.
type Wakes = Mutex<Option<Vec<Wake>>>;

/// What a worker prepares.
enum Work {
	/// Prepare retained drawing geometry.
	Prepare(Arc<Diagram>),
	/// Layout and prepare retained geometry from source.
	Render {
		/// Mermaid source.
		source:   Arc<str>,
		/// Whether it is speculative (another theme).
		#[cfg_attr(wasm, expect(dead_code, reason = "only native schedules prefetches"))]
		prefetch: bool,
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
	pending: HashMap<CacheKey, Pending>,
	/// Retained drawings; `None` caches a preparation failure.
	ready:   HashMap<(u64, Theme), Used<Option<Rc<gfx::Svg>>>>,
}

/// A job in flight, possibly awaited by a visible fence.
struct Pending {
	/// Documents subscribed to the result.
	wakes:  Arc<Wakes>,
	/// A fence needs this layout at the current virtual time.
	layout: bool,
}

impl Drawings {
	/// Starts the worker.
	fn new() -> Self {
		Self { worker: Worker::spawn(), pending: HashMap::default(), ready: HashMap::default() }
	}

	/// Queues each source/theme once, independent of its rendered size.
	fn request(&mut self, key: CacheKey, wake: Option<Wake>, work: impl FnOnce() -> Work) {
		if wake.is_none() && self.ready.contains_key(&key) {
			return;
		}
		if let Some(pending) = self.pending.get_mut(&key) {
			if let Some(wake) = wake {
				pending.layout = true;
				let mut wakes = pending.wakes.lock();
				if let Some(wakes) = wakes.as_mut() {
					wakes.push(wake);
				} else {
					wake.wake();
				}
			}
			return;
		}
		let layout = wake.is_some();
		let wakes = Arc::new(Mutex::new(Some(wake.into_iter().collect())));
		let job = Job { key, work: work(), wakes: Arc::clone(&wakes) };
		if self.worker.send(job) {
			self.pending.insert(key, Pending { wakes, layout });
		} else {
			self.finished(Done { key, diagram: None, drawing: None });
			notify(&wakes);
		}
	}

	/// Frees the drawings and layouts of sources no longer shown.
	fn sweep(&mut self) {
		sweep(&mut self.ready);
		DIAGRAMS.with_borrow_mut(sweep);
	}

	/// Takes finished geometry and layouts. With `block`, waits for all
	/// pending jobs. Returns whether any drawing arrived.
	fn receive(&mut self, wait: impl Fn(&Self) -> bool) -> bool {
		let mut any = false;
		loop {
			let waiting = wait(self) && !self.pending.is_empty();
			let Some(done) = self.worker.recv(waiting) else {
				if waiting {
					// The worker is gone: nothing pending will arrive.
					for (key, _) in std::mem::take(&mut self.pending) {
						self.finished(Done { key, diagram: None, drawing: None });
					}
				}
				self.sweep();
				return any;
			};
			self.pending.remove(&done.key);
			self.finished(done);
			any = true;
		}
	}

	/// Caches a finished result, including rejection by the renderer.
	fn finished(&mut self, done: Done) {
		self
			.ready
			.insert(done.key, Used::new(done.drawing.map(Rc::new)));
		DIAGRAMS.with_borrow_mut(|cache| {
			cache
				.entry(done.key)
				.or_insert_with(|| Used::new(done.diagram));
		});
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
		let key = job.key;
		let diagram = match job.work {
			Work::Prepare(diagram) => Some(diagram),
			Work::Render { source, .. } => render(&source, key.1, &self.fonts).map(Arc::new),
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
#[cfg(native)]
struct Worker {
	/// Requests to the worker.
	jobs: flume::Sender<Job>,
	/// Finished jobs from the worker.
	done: flume::Receiver<Done>,
}

#[cfg(native)]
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
#[cfg(wasm)]
struct Worker {
	/// Job execution.
	jobs:   Jobs,
	/// Preparation jobs not run yet.
	queued: VecDeque<Job>,
}

#[cfg(wasm)]
impl Worker {
	/// An empty queue.
	fn spawn() -> Self {
		Self { jobs: Jobs::new(), queued: VecDeque::new() }
	}

	/// Queues SVG preparation. Theme prefetch is skipped by the caller.
	fn send(&mut self, job: Job) -> bool {
		notify(&job.wakes);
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
#[cfg(native)]
fn work(requests: &flume::Receiver<Job>, finished: &flume::Sender<Done>) {
	let jobs = Jobs::new();
	let mut renders = VecDeque::new();
	loop {
		let job = match requests.try_recv() {
			Ok(job @ Job { work: Work::Render { prefetch: true, .. }, .. }) => {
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
		let wakes = Arc::clone(&job.wakes);
		if finished.send(jobs.run(job)).is_err() {
			return;
		}
		notify(&wakes);
	}
}

/// Wakes the consumers of this job, after its result was sent.
fn notify(wakes: &Wakes) {
	let wakes = wakes.lock().take().unwrap_or_default();
	for wake in wakes {
		wake.wake();
	}
}

/// Requests foreground layout and geometry without waiting on the UI thread.
fn request_layout(key: CacheKey, source: &Arc<str>, wake: Wake) {
	LAYOUT_QUEUED.set(true);
	DRAWINGS.with_borrow_mut(|drawings| {
		drawings.request(key, Some(wake), || Work::Render {
			source:   Arc::clone(source),
			prefetch: false,
		});
	});
}

/// Waits for cold layouts before a headless frame at the same virtual time.
/// Does not wait for speculative themes or already sized drawings.
pub fn settle_layouts() -> bool {
	if !LAYOUT_QUEUED.replace(false) {
		return false;
	}
	DRAWINGS.with_borrow_mut(|drawings| {
		drawings.receive(|d| d.pending.values().any(|job| job.layout));
	});
	true
}

/// Prepares `source` for the other theme, so a switch finds both its layout
/// and retained geometry cached. wasm32 skips this speculative work.
fn prefetch(source: &Arc<str>, theme: Theme) {
	if cfg!(wasm) {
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
		Some(Some(diagram)) => drawings.request(key, None, || Work::Prepare(diagram)),
		Some(None) => {},
		None => drawings
			.request(key, None, || Work::Render { source: Arc::clone(source), prefetch: true }),
	});
}

/// Blocks until every diagram drawing requested so far is prepared.
/// Returns whether any arrived: painting again then shows them (hosts call
/// this before capturing a frame so every diagram is in it).
pub fn settle_diagrams() -> bool {
	DRAWINGS.with_borrow_mut(|drawings| drawings.receive(|_| true))
}

/// Hash of a diagram source.
fn source_hash(source: &str) -> u64 {
	let mut hasher = stencil_hash::hasher();
	source.hash(&mut hasher);
	hasher.finish()
}

/// Looks up a completed layout, distinguishing a cache miss from rejection.
#[expect(
	clippy::option_option,
	reason = "outer None is a cache miss, inner None a rejected layout"
)]
fn cached_layout(key: CacheKey) -> Option<Option<Arc<Diagram>>> {
	DIAGRAMS.with_borrow_mut(|cache| cache.get_mut(&key).map(|used| used.touch().clone()))
}

/// Takes an already completed layout without waiting, including worker output
/// not yet in the cache.
#[expect(clippy::option_option, reason = "outer None is a miss, inner None a rejected layout")]
fn ready_layout(key: CacheKey) -> Option<Option<Arc<Diagram>>> {
	cached_layout(key).or_else(|| {
		DRAWINGS.with_borrow_mut(|drawings| drawings.receive(|_| false));
		cached_layout(key)
	})
}

/// The page's `Mmd.render(src)` for `theme`, cached (renders the worker
/// finished ahead included).
fn diagram(source: &str, theme: Theme) -> Option<Arc<Diagram>> {
	let key = (source_hash(source), theme);
	if let Some(diagram) = cached_layout(key) {
		return diagram;
	}
	DRAWINGS.with_borrow_mut(|drawings| {
		// A requested theme may still be prefetched. Finish its existing
		// layout instead of rendering the same source/theme a second time.
		drawings.receive(|d| d.pending.contains_key(&key));
	});
	if let Some(diagram) = cached_layout(key) {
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
		drawings.receive(|_| false);
		drawings.request(key, None, || Work::Prepare(Arc::clone(diagram)));
		let ready = drawings.ready.get_mut(&key);
		(ready.and_then(|used| used.touch().clone()), drawings.pending.contains_key(&key))
	});
	if waiting {
		cx.request_frame();
	}
	drawing
}

/// Keeps a pending or painted fence's cached layouts alive.
struct Shown(u64);

impl Shown {
	/// Pins both themes of `hash` until this view goes away.
	fn new(hash: u64) -> Self {
		SHOWN.with_borrow_mut(|shown| *shown.entry(hash).or_default() += 1);
		Self(hash)
	}
}

/// The `<svg>` content: the diagram of `source` placed per `fit` in the
/// content box (inside the border box, so the default ink holds).
struct DiagramPaint {
	/// The mermaid source.
	source:       Arc<str>,
	/// The source hash and its cache pin.
	shown:        Shown,
	/// Placement inside the box.
	fit:          DiagramFit,
	/// Keep layout asynchronous even when an already mounted fence changes
	/// theme.
	asynchronous: bool,
}

impl DiagramPaint {
	/// A painter of `source`, which keeps its diagram cached while alive.
	fn new(source: Arc<str>, fit: DiagramFit, asynchronous: bool) -> Self {
		let shown = Shown::new(source_hash(&source));
		Self { source, shown, fit, asynchronous }
	}
}

impl Drop for Shown {
	fn drop(&mut self) {
		// The thread's locals may be gone when the UI drops at thread exit.
		let _ = SHOWN.try_with(|shown| {
			let mut shown = shown.borrow_mut();
			if let Some(count) = shown.get_mut(&self.0) {
				*count -= 1;
				if *count == 0 {
					shown.remove(&self.0);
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
		let key = (self.shown.0, theme);
		let layout = if self.asynchronous {
			if let Some(layout) = ready_layout(key) {
				layout
			} else {
				request_layout(key, &self.source, Wake::Noop);
				cx.request_frame();
				return;
			}
		} else {
			diagram(&self.source, theme)
		};
		let Some(diagram) = layout else {
			return;
		};
		let (w, h) = (diagram.width, diagram.height);
		if place(self.fit, rect, w, h).is_none() {
			return;
		}
		let Some(drawing) = drawing(cx, &diagram, key) else {
			return;
		};
		let mut hasher = stencil_hash::hasher();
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

	/// Cold fences wake the UI, and success and rejection both survive a
	/// remount.
	#[test]
	fn fence_settles_and_remounts_from_cache() {
		struct App(Ui<Self>);

		impl HasUi for App {
			fn ui(&mut self) -> &mut Ui<Self> {
				&mut self.0
			}
		}

		let mut app = App(Ui::new());
		let (tx, rx) = flume::bounded(1);
		app.0.set_work_wake(Wake::Channel(tx));
		let cases = [
			(Arc::<str>::from("flowchart LR\n  Start --> Finish"), false),
			(Arc::<str>::from("not a mermaid diagram"), true),
		];
		let hosts = cases.each_ref().map(|(source, _)| {
			let host = app.0.create(Tag::Div);
			let body = app.0.body();
			app.0.append(body, host);
			attach_fence(&mut app.0, host, Arc::clone(source), String::from("Mermaid"));
			assert!(app.0.has_class(app.0.children(host)[0], "mmd-wait"));
			host
		});
		rx.recv_timeout(std::time::Duration::from_secs(10))
			.expect("the renderer wakes the UI");
		assert!(settle_layouts());
		stencil_ui::run_callbacks(&mut app);
		for ((source, fails), host) in cases.into_iter().zip(hosts) {
			assert_eq!(app.0.has_class(host, "failed"), fails);
			let child = app.0.children(host)[0];
			assert!(!app.0.has_class(child, "mmd-wait"));
			assert_eq!(app.0.has_class(child, "mmd-fallback"), fails);
			app.0.clear_children(host);
			attach_fence(&mut app.0, host, source, String::from("Mermaid"));
			assert!(!app.0.has_class(app.0.children(host)[0], "mmd-wait"));
		}
		assert!(!settle_layouts(), "both remounts were cache hits");
	}

	#[test]
	fn turned_swaps_a_flowchart_header_direction() {
		for (source, expected) in [
			("flowchart LR\n  a --> b", Some("flowchart TD\n  a --> b")),
			("graph RL;a-->b", Some("graph TD;a-->b")),
			("flowchart BT", Some("flowchart LR")),
			("graph\n  a --> b", Some("graph LR\n  a --> b")),
			("graph;a-->b", Some("graph LR;a-->b")),
			(
				"---\ntitle: flow\n---\n%%{init: {}}%%\n\n  flowchart TB\n  a --> b",
				Some("---\ntitle: flow\n---\n%%{init: {}}%%\n\n  flowchart LR\n  a --> b"),
			),
			("sequenceDiagram\n  a->>b: hi", None),
			("flowchart-elk LR\n  a --> b", None),
			("flowchart lr\n  a --> b", None),
		] {
			assert_eq!(turned(source).as_deref(), expected, "{source:?}");
		}
	}

	/// A left-to-right chain too wide for its fence is laid out top-down
	/// there, and left to right again once the fence is wide enough.
	#[test]
	fn a_flowchart_turns_to_fit_its_fence() {
		struct App(Ui<Self>);

		impl HasUi for App {
			fn ui(&mut self) -> &mut Ui<Self> {
				&mut self.0
			}
		}

		let mut app = App(Ui::new());
		app.0.set_work_wake(Wake::Noop);
		let host = app.0.create(Tag::Div);
		let body = app.0.body();
		app.0.append(body, host);
		let chain =
			"flowchart LR\n  fetch --> parse --> validate --> transform --> store --> publish";
		attach_fence(&mut app.0, host, Arc::from(chain), String::from("Mermaid"));
		let top_down = |app: &mut App, width: f32| {
			app.0
				.set_style(host, format!("width:{width}px;padding:0 20px"));
			for _ in 0..3 {
				settle_layouts();
				stencil_ui::run_callbacks(app);
				app.0.begin_layout_batch();
				stencil_ui::finish_layout(app, |_| {});
			}
			let svg = app.0.children(host)[0];
			let size = app.0.node(svg).intrinsic.expect("the diagram is drawn");
			size.h > size.w
		};
		assert!(top_down(&mut app, 240.0), "a narrow fence turns the chain");
		assert!(!top_down(&mut app, 2000.0), "a wide one shows it as authored");
		assert!(top_down(&mut app, 240.0), "and narrow again turns it back");
	}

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
			DiagramPaint::new(Arc::from("graph TD\n  A --> B"), DiagramFit::Contain, false),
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
