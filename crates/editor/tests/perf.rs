//! The code view on a generated 1M-line file (plan §6): open to first
//! paint, steady scroll frames and keystrokes, measured headless on the
//! real paint path. A counting allocator proves a steady scroll frame
//! allocates nothing: in the view (its scroll, layout and paint) nor in the
//! rest of the frame (`stencil-ui`'s own passes). Timing budgets are
//! asserted in release builds only (`cargo test
//! --release -p stencil-editor --test perf -- --nocapture` prints them).

use std::{
	alloc::{GlobalAlloc, Layout as AllocLayout, System},
	cell::Cell,
	rc::Rc,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use stencil_editor::{
	CodeMut, CodeView, DocMut, Document, EditorHost, EditorMut, FileAction, FileMeta, Kind, Layout,
	Mode, SaveRequest, Waker,
};
use stencil_textbuf::{Builder, Transaction, encoding};
use stencil_ui::{
	HasUi, InputEvent, Painter, Ui,
	css::{Keyword as K, Property as P},
	gfx,
};
use web_time::Instant;

/// Counts allocations made on this thread while counting is on.
struct Counting;

thread_local! {
	/// Counting is on.
	static ON: Cell<bool> = const { Cell::new(false) };
}

/// Allocations counted.
static COUNT: AtomicU64 = AtomicU64::new(0);

/// Counts one allocation when counting is on.
fn tally() {
	if ON.try_with(Cell::get).unwrap_or(false) {
		COUNT.fetch_add(1, Ordering::Relaxed);
	}
}

// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: AllocLayout) -> *mut u8 {
		tally();
		// SAFETY: the caller's contract is forwarded unchanged.
		unsafe { System.alloc(layout) }
	}

	unsafe fn alloc_zeroed(&self, layout: AllocLayout) -> *mut u8 {
		tally();
		// SAFETY: the caller's contract is forwarded unchanged.
		unsafe { System.alloc_zeroed(layout) }
	}

	unsafe fn realloc(&self, ptr: *mut u8, layout: AllocLayout, new: usize) -> *mut u8 {
		tally();
		// SAFETY: the caller's contract is forwarded unchanged.
		unsafe { System.realloc(ptr, layout, new) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: AllocLayout) {
		// SAFETY: the caller's contract is forwarded unchanged.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Runs `f` counting its allocations (nested counts restore the outer
/// state).
fn counted<R>(f: impl FnOnce() -> R) -> (R, u64) {
	let before = COUNT.load(Ordering::Relaxed);
	let was = ON.with(|on| on.replace(true));
	let out = f();
	ON.with(|on| on.set(was));
	(out, COUNT.load(Ordering::Relaxed) - before)
}

/// A host with one code view over one document.
struct App {
	/// The UI.
	ui:   Ui<Self>,
	/// The view.
	view: Option<CodeView>,
	/// The document.
	doc:  Document,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl EditorHost for App {
	fn editor(&mut self, _id: u64) -> Option<EditorMut<'_, Self>> {
		None
	}

	fn edited(&mut self, _id: u64, _tx: &Transaction) {}

	fn save(&mut self, _id: u64, _req: SaveRequest) {}

	fn mode(&mut self, _id: u64, _mode: Mode) {}

	fn action(&mut self, _id: u64, _action: FileAction) {}

	fn waker(&self) -> Waker {
		Arc::new(|| {})
	}

	fn set_font_size(&mut self, _id: u64, px: u16) {
		if let Some(view) = &mut self.view {
			view.set_font(&mut self.ui, px);
		}
	}

	fn code(&mut self, _id: u64, _slot: u32) -> Option<CodeMut<'_, Self>> {
		Some(CodeMut {
			ui:   &mut self.ui,
			view: self.view.as_mut()?,
			doc:  DocMut::Ref(&mut self.doc),
		})
	}
}

/// `n` lines of Rust-like code (~60 bytes each).
fn corpus(n: usize) -> stencil_textbuf::Rope {
	let mut b = Builder::new();
	let mut chunk = String::with_capacity(1 << 20);
	for i in 0..n {
		use std::fmt::Write as _;
		let _ = match i % 4 {
			0 => writeln!(chunk, "fn item_{i}(x: u32, s: &str) -> Option<String> {{"),
			1 => writeln!(chunk, "    let value = compute({i}, \"label {}\") + x; // note", i % 97),
			2 => writeln!(chunk, "    if value > {} {{ return Some(s.to_owned()); }}", i % 1000),
			_ => writeln!(chunk, "    None }}"),
		};
		if chunk.len() > (1 << 20) - 128 {
			b.push(&chunk);
			chunk.clear();
		}
	}
	b.push(&chunk);
	b.finish()
}

/// The p-th percentile of `samples` (ms).
fn pct(samples: &mut [f64], p: f64) -> f64 {
	samples.sort_by(f64::total_cmp);
	let i = ((samples.len() as f64 - 1.0) * p).round() as usize;
	samples[i]
}

/// Milliseconds since `t`.
fn ms(t: Instant) -> f64 {
	t.elapsed().as_secs_f64() * 1e3
}

#[test]
fn a_million_lines_open_scroll_and_type_within_budget() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	const LINES: usize = 1_000_000;
	let t = Instant::now();
	let text = corpus(LINES);
	let build = ms(t);
	let size = text.len() as u64;
	let waker: Waker = Arc::new(|| {});

	// Open: document, mount, first frame painted.
	let t = Instant::now();
	let meta = FileMeta::new("bench.rs", Kind::Code, size, encoding::Meta::default(), false);
	let doc = Document::new(text, meta, &waker);
	let mut app = App { ui: Ui::new(), view: None, doc };
	stencil_kit::install(&mut app.ui);
	for (name, css) in stencil_editor::SHEETS {
		let errors = app.ui.add_sheet(name, css);
		assert!(errors.is_empty(), "{name}: {errors:?}");
	}
	app.ui.set_viewport(1440.0, 900.0, 2.0);
	let body = app.ui.body();
	app.ui
		.style(body)
		.set(P::Display, K::Flex)
		.set(P::Height, 900.0);
	let view = CodeView::mount(&mut app.ui, body, 1, 0, Layout::Block);
	app.view = Some(view);
	let mut now = 0.0;
	let frame = |app: &mut App, renderer: &mut gfx::Renderer, now: f64| {
		app.ui.update(now);
		if let Some(view) = &mut app.view {
			view.tick(&mut app.ui, &mut app.doc, now, true);
		}
		app.ui.update(now);
		let _ = app.ui.scene(&gpu, renderer);
	};
	frame(&mut app, &mut renderer, now);
	frame(&mut app, &mut renderer, now);
	let open = ms(t);

	// Steady state: the first highlighting pass is done and its spans are
	// in the rows (a highlighted line's spans allocate once, in the
	// tracker's window slot, as they first arrive).
	while app.doc.highlighter().is_some_and(|h| {
		let (known, lines) = h.progress();
		known < lines
	}) {
		std::thread::sleep(std::time::Duration::from_millis(1));
	}
	frame(&mut app, &mut renderer, now);

	// Count the view's own allocations inside the paint pass through a
	// mirror of its painter.
	let text_node = app.view.as_ref().map(CodeView::text_node).expect("mounted");
	let inner = app.view.as_ref().map(CodeView::painter).expect("mounted");
	let painted = Rc::new(Cell::new(0u64));
	let seen = Rc::clone(&painted);
	let wrapped: Painter = Rc::new(move |cx| {
		let ((), n) = counted(|| inner(cx));
		seen.set(seen.get() + n);
	});
	app.ui.set_painter(text_node, Some(wrapped));
	if let Some(view) = &mut app.view {
		view.focus(&mut app.ui);
	}

	// Scroll: a steady trackpad fling (37 px a frame) through new content.
	// Allocations per part: (scroll, tick, paint) and the rest of the frame.
	let step = |app: &mut App, renderer: &mut gfx::Renderer, now: f64| -> (f64, [u64; 3], u64) {
		painted.set(0);
		let t = Instant::now();
		let App { ui, view, doc } = app;
		let Some(view) = view else {
			return (0.0, [0; 3], 0);
		};
		let ((), scrolled) = counted(|| view.scroll_by(ui, doc, 0.0, 37.0));
		let ((), ticked) = counted(|| {
			view.tick(ui, doc, now, true);
		});
		let ((), whole) = counted(|| {
			ui.update(now);
			let _ = ui.scene(&gpu, renderer);
		});
		(ms(t), [scrolled, ticked, painted.get()], whole - painted.get())
	};
	// Prime: the fling's path once, the highlighter caught up every frame,
	// then back to the top. The first pass leaves lines it lexed before it
	// saw the window unpublished; their spans first arrive when they scroll
	// in, allocating their window slots, and on a loaded machine they arrive
	// late, so rows paint plain and the glyph buckets grow to a new
	// high-water mark. Both are first-visit fills, not steady scrolling.
	for _ in 0..840 {
		now += 1000.0 / 120.0;
		stencil_kit::highlight::settle_trackers();
		step(&mut app, &mut renderer, now);
	}
	if let App { ui, view: Some(view), doc } = &mut app {
		view.scroll_by(ui, doc, 0.0, -37.0 * 840.0);
	}
	for _ in 0..240 {
		now += 1000.0 / 120.0;
		step(&mut app, &mut renderer, now);
	}
	let mut scroll = Vec::with_capacity(600);
	let (mut parts, mut frame_allocs) = ([0u64; 3], 0);
	for _ in 0..600 {
		now += 1000.0 / 120.0;
		let (t, p, f) = step(&mut app, &mut renderer, now);
		scroll.push(t);
		for (sum, n) in parts.iter_mut().zip(p) {
			*sum += n;
		}
		frame_allocs += f;
	}
	let view_allocs: u64 = parts.iter().sum();

	// Jump to the middle, then type 200 characters.
	if let Some(CodeMut { ui, view, doc }) = app.code(1, 0) {
		view.goto(ui, &doc, LINES / 2, None);
	}
	for _ in 0..30 {
		now += 1000.0 / 120.0;
		frame(&mut app, &mut renderer, now);
	}
	let mut keys = Vec::with_capacity(200);
	for i in 0..200 {
		now += 1000.0 / 120.0;
		let ch = char::from(b'a' + (i % 26) as u8).to_string();
		let t = Instant::now();
		Ui::handle_input(&mut app, |a| &mut a.ui, InputEvent::Text(ch));
		frame(&mut app, &mut renderer, now);
		keys.push(ms(t));
	}
	let typed = app.doc.text.line(LINES / 2 - 1).into_owned();
	assert!(typed.contains("abcdefghijklmnopqrstuvwxyz"), "the keystrokes landed: {typed}");

	let (scroll_p50, scroll_p95) = (pct(&mut scroll, 0.5), pct(&mut scroll, 0.95));
	let (key_p50, key_p95) = (pct(&mut keys, 0.5), pct(&mut keys, 0.95));
	eprintln!(
		"code view, {LINES} lines / {:.1} MB: rope build {build:.1} ms, open to first paint \
		 {open:.1} ms; scroll frame p50 {scroll_p50:.2} ms p95 {scroll_p95:.2} ms, view allocations \
		 {view_allocs} in 600 frames (scroll {} / tick {} / paint {}; the rest of the frame in \
		 stencil-ui: {frame_allocs}); keystroke p50 {key_p50:.2} ms p95 {key_p95:.2} ms",
		size as f64 / 1e6,
		parts[0],
		parts[1],
		parts[2]
	);
	assert_eq!(view_allocs, 0, "steady scroll frames allocate nothing in the view");
	assert_eq!(frame_allocs, 0, "steady scroll frames allocate nothing in stencil-ui");
	if !cfg!(debug_assertions) {
		assert!(scroll_p95 <= 4.0, "scroll frame p95 {scroll_p95:.2} ms > 4 ms");
		assert!(key_p95 <= 2.0, "keystroke p95 {key_p95:.2} ms > 2 ms");
		assert!(open <= 120.0, "open to first paint {open:.1} ms > 120 ms");
	}
}
