//! Folding on large generated files: fold all, keystrokes and a 1,000-caret
//! keystroke with every fold present, and scroll frames with the pointer
//! resting over the gutter (every shown row's fold chevron worked out),
//! measured headless on the real view, painted too when there is a GPU.
//! Timing budgets are asserted in release builds only (`cargo test
//! --release -p stencil-editor --test fold_perf -- --nocapture` prints
//! them).

use std::{fmt::Write as _, sync::Arc};

use stencil_editor::{
	CodeMut, CodeView, DocMut, Document, EditorHost, EditorMut, FileAction, FileMeta, Kind, Layout,
	Mode, SaveRequest, Waker, code::run_chord, keys::Chord,
};
use stencil_textbuf::{Builder, Rope, Selection, Selections, Transaction, encoding};
use stencil_ui::{
	HasUi, InputEvent, Modifiers, Pointer, Ui,
	css::{Keyword as K, Property as P},
	gfx,
};
use web_time::Instant;

/// Functions in the large file (five lines each).
const FUNCTIONS: usize = 40_000;
/// Functions in the unmatched-opener file (ten lines each, one `(` that
/// never closes in each).
const OPENERS: usize = 2_000;
/// Carets of the multi-caret keystroke.
const CARETS: usize = 1_000;
/// One frame at 120 Hz (ms).
const FRAME_MS: f64 = 1000.0 / 120.0;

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

	fn set_font_size(&mut self, _id: u64, _px: u16) {}

	fn code(&mut self, _id: u64, _slot: u32) -> Option<CodeMut<'_, Self>> {
		Some(CodeMut {
			ui:   &mut self.ui,
			view: self.view.as_mut()?,
			doc:  DocMut::Ref(&mut self.doc),
		})
	}
}

/// What paints the frames when there is a GPU (without one they are laid
/// out only).
struct Paint {
	/// The GPU.
	gpu:      gfx::Gpu,
	/// Its renderer.
	renderer: gfx::Renderer,
}

/// The text of `lines` lines, each written by `line(i, &mut buf)`, built
/// in 1 MiB pieces.
fn text(lines: usize, mut line: impl FnMut(usize, &mut String)) -> Rope {
	let mut b = Builder::new();
	let mut chunk = String::with_capacity(1 << 20);
	for i in 0..lines {
		line(i, &mut chunk);
		if chunk.len() > (1 << 20) - 256 {
			b.push(&chunk);
			chunk.clear();
		}
	}
	b.push(&chunk);
	b.finish()
}

/// A comment line, then `n` five-line Rust-like functions: header, three
/// body lines, closing brace.
fn functions(n: usize) -> Rope {
	text(1 + 5 * n, |i, out| {
		if i == 0 {
			out.push_str("// Generated functions.\n");
			return;
		}
		let f = (i - 1) / 5;
		let _ = match (i - 1) % 5 {
			0 => writeln!(out, "fn item_{f}(x: u32, s: &str) -> Option<String> {{"),
			1 => writeln!(out, "    let value = compute({f}, \"label {}\") + x; // note", f % 97),
			2 => writeln!(out, "    if value > {} {{ return Some(s.to_owned()); }}", f % 1000),
			3 => writeln!(out, "    None"),
			_ => writeln!(out, "}}"),
		};
	})
}

/// `n` ten-line functions whose second line ends in a `(` that never
/// closes.
fn openers(n: usize) -> Rope {
	text(10 * n, |i, out| {
		let (f, k) = (i / 10, i % 10);
		let _ = match k {
			0 => writeln!(out, "fn item_{f}() {{"),
			1 => writeln!(out, "    let value = open_call("),
			9 => writeln!(out, "}}"),
			_ => writeln!(out, "        argument_{k} + {f},"),
		};
	})
}

/// One frame at `now`: layout, the view's tick, layout again, and the
/// paint when there is a GPU.
fn frame(app: &mut App, paint: &mut Option<Paint>, now: f64) {
	app.ui.update(now);
	if let Some(view) = &mut app.view {
		view.tick(&mut app.ui, &mut app.doc, now, true);
	}
	app.ui.update(now);
	if let Some(Paint { gpu, renderer }) = paint {
		let _ = app.ui.scene(gpu, renderer);
	}
}

/// Runs `n` frames.
fn frames(app: &mut App, paint: &mut Option<Paint>, now: &mut f64, n: usize) {
	for _ in 0..n {
		*now += FRAME_MS;
		frame(app, paint, *now);
	}
}

/// `text` as a document named `name` in a focused 1440×900 view, its first
/// highlighting pass done.
fn open(name: &str, text: Rope, paint: &mut Option<Paint>, now: &mut f64) -> App {
	let waker: Waker = Arc::new(|| {});
	let meta = FileMeta::new(name, Kind::Code, text.len() as u64, encoding::Meta::default(), false);
	let doc = Document::new(text, meta, &waker);
	let mut app = App { ui: Ui::new(), view: None, doc };
	stencil_kit::install(&mut app.ui);
	stencil_kit::add_sheets(&mut app.ui, stencil_editor::SHEETS);
	app.ui.set_viewport(1440.0, 900.0, 2.0);
	let body = app.ui.body();
	app.ui
		.style(body)
		.set(P::Display, K::Flex)
		.set(P::Height, 900.0);
	app.view = Some(CodeView::mount(&mut app.ui, body, 1, 0, Layout::Block));
	frames(&mut app, paint, now, 2);
	while app.doc.highlighter().is_some_and(|h| {
		let (known, lines) = h.progress();
		known < lines
	}) {
		std::thread::sleep(std::time::Duration::from_millis(1));
	}
	if let App { ui, view: Some(view), .. } = &mut app {
		view.focus(ui);
	}
	frames(&mut app, paint, now, 2);
	app
}

/// The view's content height (px): rows shown, so it drops as lines fold.
fn total(app: &App) -> f64 {
	app.view.as_ref().map_or(0.0, CodeView::total)
}

/// Runs chord `c` and the frame after it: its time (ms).
fn chord(app: &mut App, paint: &mut Option<Paint>, now: &mut f64, c: Chord) -> f64 {
	*now += FRAME_MS;
	let t = Instant::now();
	run_chord(app, 1, 0, c);
	frame(app, paint, *now);
	ms(t)
}

/// Types `text` and runs the frame after it: its time (ms).
fn key(app: &mut App, paint: &mut Option<Paint>, now: &mut f64, text: String) -> f64 {
	*now += FRAME_MS;
	let t = Instant::now();
	Ui::handle_input(app, |a| &mut a.ui, InputEvent::Text(text));
	frame(app, paint, *now);
	ms(t)
}

/// Goes to the first line and types 200 characters there: each keystroke's
/// time (ms).
fn type_at_top(app: &mut App, paint: &mut Option<Paint>, now: &mut f64) -> Vec<f64> {
	if let Some(CodeMut { ui, view, doc }) = app.code(1, 0) {
		view.goto(ui, &doc, 1, None);
	}
	frames(app, paint, now, 30);
	(0..200)
		.map(|i| key(app, paint, now, char::from(b'a' + (i % 26) as u8).to_string()))
		.collect()
}

/// Scrolls from the top 37 px a frame for 600 frames, the pointer resting
/// over the gutter (so every shown row's chevron is worked out): each
/// frame's time (ms).
fn gutter_frames(app: &mut App, paint: &mut Option<Paint>, now: &mut f64) -> Vec<f64> {
	if let App { ui, view: Some(view), doc } = app {
		view.scroll_to_edge(ui, doc, false);
	}
	frames(app, paint, now, 2);
	let text = app.view.as_ref().map(CodeView::text_node).expect("mounted");
	let rect = app.ui.rect(text);
	Ui::handle_input(app, |a| &mut a.ui, InputEvent::PointerMove {
		x:       rect.x + 2.0,
		y:       rect.y + rect.h * 0.5,
		pointer: Pointer::MOUSE,
		mods:    Modifiers::default(),
	});
	frames(app, paint, now, 2);
	(0..600)
		.map(|_| {
			*now += FRAME_MS;
			let t = Instant::now();
			if let App { ui, view: Some(view), doc } = app {
				view.scroll_by(ui, doc, 0.0, 37.0);
			}
			frame(app, paint, *now);
			ms(t)
		})
		.collect()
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
fn folding_large_files_stays_within_budget() {
	let mut paint = gfx::Gpu::new().ok().map(|gpu| {
		let renderer = gfx::Renderer::new(&gpu);
		Paint { gpu, renderer }
	});
	if paint.is_none() {
		eprintln!("no GPU; frames are laid out, not painted");
	}
	let mut now = 0.0;

	// The large file: keystrokes on its first line with nothing folded,
	// fold all, the same keystrokes with every function folded.
	let mut app = open("bench.rs", functions(FUNCTIONS), &mut paint, &mut now);
	let lines = app.doc.text.len_lines();
	let mut plain_keys = type_at_top(&mut app, &mut paint, &mut now);
	let unfolded = total(&app);
	let fold_all = chord(&mut app, &mut paint, &mut now, Chord::FoldAll);
	let folded = total(&app);
	assert!(folded < unfolded / 2.0, "every function folded: {folded} px of {unfolded} px");
	let mut folded_keys = type_at_top(&mut app, &mut paint, &mut now);
	let typed = app.doc.text.line(0).into_owned();
	assert!(typed.contains("abcdefghijklmnopqrstuvwxyz"), "the keystrokes landed: {typed}");
	let mut big_gutter = gutter_frames(&mut app, &mut paint, &mut now);

	// One keystroke with a caret at the end of every 40th function's header.
	let carets = Selections::new(
		(0..CARETS).map(|k| {
			let header = 1 + 5 * (k * FUNCTIONS / CARETS);
			Selection::caret(app.doc.text.line_range(header).end)
		}),
		0,
	);
	if let App { ui, view: Some(view), doc } = &mut app {
		view.set_selections(ui, doc, carets);
	}
	frames(&mut app, &mut paint, &mut now, 10);
	let mut caret_keys: Vec<f64> = (0..9)
		.map(|_| key(&mut app, &mut paint, &mut now, "x".to_owned()))
		.collect();
	let last = 1 + 5 * ((CARETS - 1) * FUNCTIONS / CARETS);
	let header = app.doc.text.line(last).into_owned();
	assert!(header.contains("{xxxxxxxxx"), "every caret typed: {header}");
	assert!(total(&app) < unfolded / 2.0, "the folds outlived the edits");
	drop(app);

	// Unmatched openers: fold all, then frames over the gutter with nothing
	// folded, so every opener shown gets its chevron worked out.
	let mut app = open("openers.rs", openers(OPENERS), &mut paint, &mut now);
	let opener_lines = app.doc.text.len_lines();
	let unfolded_openers = total(&app);
	let opener_fold_all = chord(&mut app, &mut paint, &mut now, Chord::FoldAll);
	assert!(total(&app) < unfolded_openers, "the openers' functions folded");
	chord(&mut app, &mut paint, &mut now, Chord::UnfoldAll);
	let mut opener_gutter = gutter_frames(&mut app, &mut paint, &mut now);

	let (plain_p95, folded_p95) = (pct(&mut plain_keys, 0.95), pct(&mut folded_keys, 0.95));
	let big_p95 = pct(&mut big_gutter, 0.95);
	let opener_p95 = pct(&mut opener_gutter, 0.95);
	let (caret_p50, caret_max) = (pct(&mut caret_keys, 0.5), pct(&mut caret_keys, 1.0));
	eprintln!(
		"folding, {lines} lines / {FUNCTIONS} functions: fold all {fold_all:.1} ms; keystroke p95 \
		 {plain_p95:.3} ms unfolded, {folded_p95:.3} ms folded; gutter frame p95 {big_p95:.2} ms; \
		 {CARETS}-caret keystroke p50 {caret_p50:.2} ms max {caret_max:.2} ms. {opener_lines} lines \
		 / {OPENERS} unmatched openers: fold all {opener_fold_all:.1} ms; gutter frame p95 \
		 {opener_p95:.2} ms"
	);
	if !cfg!(debug_assertions) {
		assert!(fold_all <= 100.0, "fold all {fold_all:.1} ms > 100 ms");
		assert!(folded_p95 <= 2.0, "folded keystroke p95 {folded_p95:.3} ms > 2 ms");
		assert!(big_p95 <= 4.0, "gutter frame p95 {big_p95:.2} ms > 4 ms (folded file)");
		assert!(caret_p50 <= 16.0, "{CARETS}-caret keystroke {caret_p50:.2} ms > 16 ms");
		assert!(opener_fold_all <= 50.0, "fold all {opener_fold_all:.1} ms > 50 ms (openers)");
		assert!(opener_p95 <= 4.0, "gutter frame p95 {opener_p95:.2} ms > 4 ms (openers)");
	}
}
