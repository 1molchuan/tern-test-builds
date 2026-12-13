//! The code view on a generated file, driven headless on the real
//! paint path. A counting allocator proves a steady scroll frame allocates
//! nothing: in the view (its scroll, layout and paint) nor in the rest of
//! the frame (`stencil-ui`'s own passes); keystrokes in the middle land.

use std::{
	alloc::{GlobalAlloc, Layout as AllocLayout, System},
	cell::Cell,
	rc::Rc,
	sync::atomic::{AtomicU64, Ordering},
};

use stencil_code::{CodeHost, CodeMut, CodeView, DocMut, Document, FileMeta, Kind, Layout};
use stencil_textbuf::{Builder, Transaction, encoding};
use stencil_thread::Wake;
use stencil_ui::{
	HasUi, InputEvent, PaintCx, Painted, Ui,
	css::{Keyword as K, Property as P},
	gfx,
};

/// Counts allocations made on this thread while counting is on.
struct Counting;

thread_local! {
	/// Counting is on.
	static ON: Cell<bool> = const { Cell::new(false) };
}

/// Allocations counted.
static COUNT: AtomicU64 = AtomicU64::new(0);

/// The view's text painter, counting the allocations its paints make.
struct CountedPaint {
	/// The view's own painted content (sharing its rows).
	inner: stencil_code::paint::TextPainted,
	/// Allocations seen inside paints.
	seen:  Rc<Cell<u64>>,
}

impl Painted for CountedPaint {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let ((), n) = counted(|| self.inner.paint(cx));
		self.seen.update(|seen| seen + n);
	}

	fn ink(&self, border_box: gfx::Rect) -> Option<gfx::Rect> {
		self.inner.ink(border_box)
	}
}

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

impl CodeHost for App {
	fn edited(&mut self, _id: u64, _tx: &Transaction) {}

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

#[test]
fn steady_scrolling_allocates_nothing_and_keystrokes_land() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	const LINES: usize = 8_000;
	const PRIME: usize = 240;
	const WARM: usize = 60;
	let text = corpus(LINES);
	let size = text.len() as u64;
	let waker: Wake = Wake::Noop;

	// Open: document, mount, first frame painted.
	let meta = FileMeta::new("bench.rs", Kind::Code, size, encoding::Meta::default(), false);
	let doc = Document::new(text, meta, &waker);
	let mut app = App { ui: Ui::new(), view: None, doc };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, &[stencil_highlight::SHEET]);
	<stencil_highlight::Highlight as stencil_ui::Plugin>::register();
	stencil_kit::add_sheets(&mut app.ui, &[stencil_code::SHEET]);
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

	// Steady state: the first highlighting pass is done and its spans are
	// in the rows (a highlighted line's spans allocate once, in the
	// tracker's window slot, as they first arrive).
	while app.doc.highlighter().is_some_and(|h| {
		let (known, lines) = h.progress();
		known < lines
	}) {
		std::thread::sleep(std::time::Duration::from_millis(1));
	}
	#[cfg(not(target_arch = "wasm32"))]
	while app.doc.ast().is_some_and(|a| {
		a.lang().is_some_and(stencil_ast::Lang::is_available)
			&& a.tree().is_none_or(|t| t.version < app.doc.version)
	}) {
		app.doc.ast_pull();
		std::thread::sleep(std::time::Duration::from_millis(1));
	}
	frame(&mut app, &mut renderer, now);

	// Count the view's own allocations inside the paint pass through a
	// mirror of its painter.
	let text_node = app.view.as_ref().map(CodeView::text_node).expect("mounted");
	let inner = app.view.as_ref().map(CodeView::painted).expect("mounted");
	let painted = Rc::new(Cell::new(0u64));
	let seen = Rc::clone(&painted);
	app.ui.set_painted(text_node, CountedPaint { inner, seen });
	if let Some(view) = &mut app.view {
		view.focus(&mut app.ui);
	}

	// Scroll: a steady trackpad fling (37 px a frame) through new content.
	// Allocations per part: (scroll, tick, paint) and the rest of the frame.
	let step = |app: &mut App, renderer: &mut gfx::Renderer, now: f64| -> ([u64; 3], u64) {
		painted.set(0);
		let App { ui, view, doc } = app;
		let Some(view) = view else {
			return ([0; 3], 0);
		};
		let ((), scrolled) = counted(|| view.scroll_by(ui, doc, 0.0, 37.0));
		let ((), ticked) = counted(|| {
			view.tick(ui, doc, now, true);
		});
		let ((), whole) = counted(|| {
			ui.update(now);
			let _ = ui.scene(&gpu, renderer);
		});
		([scrolled, ticked, painted.get()], whole - painted.get())
	};
	// Prime: the fling's path once, the highlighter caught up every frame,
	// then back to the top. The first pass leaves lines it lexed before it
	// saw the window unpublished; their spans first arrive when they scroll
	// in, allocating their window slots, and on a loaded machine they arrive
	// late, so rows paint plain and the glyph buckets grow to a new
	// high-water mark. Both are first-visit fills, not steady scrolling.
	for _ in 0..PRIME {
		now += 1000.0 / 120.0;
		stencil_highlight::settle_trackers();
		step(&mut app, &mut renderer, now);
	}
	if let App { ui, view: Some(view), doc } = &mut app {
		view.scroll_by(ui, doc, 0.0, -37.0 * PRIME as f64);
	}
	for _ in 0..WARM {
		now += 1000.0 / 120.0;
		step(&mut app, &mut renderer, now);
	}
	let (mut parts, mut frame_allocs) = ([0u64; 3], 0);
	for _ in WARM..PRIME {
		now += 1000.0 / 120.0;
		let (p, f) = step(&mut app, &mut renderer, now);
		for (sum, n) in parts.iter_mut().zip(p) {
			*sum += n;
		}
		frame_allocs += f;
	}
	let view_allocs: u64 = parts.iter().sum();

	// Jump to the middle, then type the alphabet.
	if let Some(CodeMut { ui, view, doc }) = app.code(1, 0) {
		view.goto(ui, &doc, LINES / 2, None);
	}
	for _ in 0..4 {
		now += 1000.0 / 120.0;
		frame(&mut app, &mut renderer, now);
	}
	for ch in 'a'..='z' {
		now += 1000.0 / 120.0;
		let ch = ch.to_string();
		Ui::handle_input(&mut app, InputEvent::Text(ch));
		frame(&mut app, &mut renderer, now);
	}
	let typed = app.doc.text.line(LINES / 2 - 1).into_owned();
	assert!(typed.contains("abcdefghijklmnopqrstuvwxyz"), "the keystrokes landed: {typed}");

	assert_eq!(
		view_allocs, 0,
		"steady scroll frames allocate nothing in the view (scroll {} / tick {} / paint {})",
		parts[0], parts[1], parts[2]
	);
	assert_eq!(frame_allocs, 0, "steady scroll frames allocate nothing in stencil-ui");
}
