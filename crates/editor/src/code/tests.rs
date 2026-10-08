//! The code view mounted headless on real layout, soft wrap on over lines
//! past the worker's long-line limit: the rows it shows follow their
//! line's rows as background measurements land (stand-ins, then the
//! worker's row starts), and an inline view of many such lines goes idle.

use std::{
	fmt::Write as _,
	rc::Rc,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};

use stencil_textbuf::{Rope, Transaction, encoding};
use stencil_ui::{
	HasUi, InputEvent, Pointer, PointerButton, ScrollPhase, Ui,
	css::{Keyword as K, Property as P},
};

use super::{CodeView, Layout, WrapMode};
use crate::{
	CodeMut, DocMut, Document, EditorHost, EditorMut, FileAction, FileMeta, Kind, Mode, SaveRequest,
	Waker, limits,
};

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

	fn code(&mut self, _id: u64, _slot: u32) -> Option<CodeMut<'_, Self>> {
		Some(CodeMut {
			ui:   &mut self.ui,
			view: self.view.as_mut()?,
			doc:  DocMut::Ref(&mut self.doc),
		})
	}

	fn edited(&mut self, _id: u64, _tx: &Transaction) {}

	fn save(&mut self, _id: u64, _req: SaveRequest) {}

	fn mode(&mut self, _id: u64, _mode: Mode) {}

	fn action(&mut self, _id: u64, _action: FileAction) {}

	fn waker(&self) -> Waker {
		Arc::new(|| {})
	}

	fn set_font_size(&mut self, _id: u64, _px: u16) {}
}

/// A code view laid out as `layout` over `text` in a `w`×`h` viewport,
/// and the count of the document's wakes (background results landing).
fn app(text: &str, layout: Layout, w: f32, h: f32) -> (App, Arc<AtomicU64>) {
	let wakes = Arc::new(AtomicU64::new(0));
	let counter = Arc::clone(&wakes);
	let waker: Waker = Arc::new(move || {
		counter.fetch_add(1, Ordering::Relaxed);
	});
	// No grammar: the highlighter's background pass would wake it too.
	let meta =
		FileMeta::new("notes.dat", Kind::Code, text.len() as u64, encoding::Meta::default(), false);
	let doc = Document::new(Rope::from(text), meta, &waker);
	let mut app = App { ui: Ui::new(), view: None, doc };
	stencil_kit::install(&mut app.ui);
	for (name, css) in crate::SHEETS {
		let errors = app.ui.add_sheet(name, css);
		assert!(errors.is_empty(), "{name}: {errors:?}");
	}
	app.ui.set_viewport(w, h, 1.0);
	let body = app.ui.body();
	if layout == Layout::Block {
		app.ui
			.style(body)
			.set(P::Display, K::Flex)
			.set(P::Height, h);
	}
	app.view = Some(CodeView::mount(&mut app.ui, body, 1, 0, layout));
	(app, wakes)
}

/// One frame: layout, the view's tick, layout again.
fn frame(app: &mut App, now: f64) {
	app.ui.update(now);
	if let Some(view) = &mut app.view {
		view.tick(&mut app.ui, &mut app.doc, now, true);
	}
	app.ui.update(now);
}

/// A real wheel event over the code text.
fn wheel(app: &mut App, dx: f32, dy: f32, precise: bool) {
	let text = app.view.as_ref().expect("mounted").text_el;
	let rect = app.ui.rect(text);
	Ui::handle_input(app, |a| &mut a.ui, InputEvent::Wheel {
		x: rect.x + rect.w * 0.5,
		y: rect.y + rect.h * 0.5,
		dx,
		dy,
		precise,
		phase: ScrollPhase::Changed,
		momentum: ScrollPhase::None,
		mods: Default::default(),
	});
}

#[test]
fn wheel_glides_both_axes_reverses_and_finishes_at_the_target() {
	let text = format!("{}\n", "wide ".repeat(80)).repeat(100);
	let (mut app, _) = app(&text, Layout::Block, 320.0, 200.0);
	frame(&mut app, 0.0);
	frame(&mut app, 16.0);
	app.ui.smooth_scroll = true;
	let travel = 3.0 * app.view.as_ref().expect("mounted").row_h();
	wheel(&mut app, 80.0, 80.0, false);
	assert_eq!(app.view.as_ref().expect("mounted").offset(), 0.0);
	frame(&mut app, 32.0);
	let view = app.view.as_ref().expect("mounted");
	assert!(view.offset() > 0.0 && view.offset() < 2.0 * travel);
	assert!(view.scroll_x > 0.0 && view.scroll_x < 80.0);
	let reverse_x = (view.scroll_x - 10.0).max(0.0);
	wheel(&mut app, -10.0, -40.0, false);
	for now in (48..=400).step_by(16) {
		frame(&mut app, f64::from(now));
	}
	let view = app.view.as_ref().expect("mounted");
	assert_eq!(view.offset(), 0.0, "reversal discards old travel and clamps to the top");
	assert!((view.scroll_x - reverse_x).abs() < 1e-9, "horizontal reversal discards old travel");
	assert!(!view.wheel_x.active() && !view.wheel_y.active());
	wheel(&mut app, 80.0, 40.0, false);
	for now in (416..=800).step_by(16) {
		frame(&mut app, f64::from(now));
	}
	let view = app.view.as_ref().expect("mounted");
	assert!((view.offset() - travel).abs() < 1e-4, "three-row target");
	assert!((view.scroll_x - reverse_x - 80.0).abs() < 1e-9, "horizontal pixel target");
}

#[test]
fn wheel_is_immediate_without_motion_and_cancels_for_precise_reveal_and_thumb_drag() {
	let text = format!("{}\n", "wide ".repeat(80)).repeat(100);
	let (mut app, _) = app(&text, Layout::Block, 320.0, 200.0);
	frame(&mut app, 0.0);
	frame(&mut app, 16.0);
	let travel = 3.0 * app.view.as_ref().expect("mounted").row_h();
	wheel(&mut app, 20.0, 40.0, false);
	assert!((app.view.as_ref().expect("mounted").offset() - travel).abs() < 1e-4);
	app.ui.smooth_scroll = true;
	app.ui.set_reduced_motion(true);
	wheel(&mut app, 20.0, 40.0, false);
	assert!((app.view.as_ref().expect("mounted").offset() - 2.0 * travel).abs() < 1e-4);
	app.ui.set_reduced_motion(false);
	wheel(&mut app, 80.0, 40.0, false);
	wheel(&mut app, 7.0, 5.0, true);
	let direct = app.view.as_ref().expect("mounted").offset();
	frame(&mut app, 32.0);
	assert!((app.view.as_ref().expect("mounted").offset() - direct).abs() < 1e-4);
	wheel(&mut app, 80.0, 40.0, false);
	{
		let App { ui, view: Some(view), doc } = &mut app else {
			panic!("mounted")
		};
		view.reveal(ui, doc, 0, false);
		assert!(!view.wheel_x.active() && !view.wheel_y.active());
	}
	wheel(&mut app, 80.0, 40.0, false);
	let view = app.view.as_ref().expect("mounted");
	let bar_el = view.bar_el;
	let rect = app.ui.rect(bar_el);
	let (top, len) = view.bar.borrow().thumb(rect.h).expect("scrollbar");
	let (x, y) = (rect.x + rect.w * 0.5, rect.y + top + len * 0.5);
	Ui::handle_input(&mut app, |a| &mut a.ui, InputEvent::PointerDown {
		x,
		y,
		button: PointerButton::Primary,
		clicks: 1,
		pointer: Pointer::default(),
		mods: Default::default(),
	});
	assert!(app.view.as_ref().expect("mounted").grab.is_some());
	Ui::handle_input(&mut app, |a| &mut a.ui, InputEvent::PointerMove {
		x,
		y: y + 30.0,
		pointer: Pointer::default(),
		mods: Default::default(),
	});
	Ui::handle_input(&mut app, |a| &mut a.ui, InputEvent::PointerUp {
		x,
		y: y + 30.0,
		button: PointerButton::Primary,
		pointer: Pointer::default(),
		mods: Default::default(),
	});
	let dragged = app.view.as_ref().expect("mounted").offset();
	assert!(dragged > 0.0, "the thumb drag moves the view");
	for now in (48..=400).step_by(16) {
		frame(&mut app, f64::from(now));
	}
	assert!((app.view.as_ref().expect("mounted").offset() - dragged).abs() < 1e-4);
}

/// Every text row in the frame holds what the display map says that row
/// holds (its bytes, first column and indent), and a caret inside it
/// lands on it and hits back to itself.
fn assert_rows_agree(view: &mut CodeView, doc: &Document, when: &str) {
	let frame = Rc::clone(&view.frame);
	let frame = frame.borrow();
	let text = &doc.text;
	for (i, row) in frame.rows.iter().enumerate() {
		if row.line == usize::MAX || row.ghost.is_some() {
			continue;
		}
		let (line, sub) = (row.line, row.sub);
		let base = text.line_to_byte(line);
		let vrow = frame.first + i as u64;
		assert_eq!(view.map.line_of(vrow), (line, sub), "{when}: visual row {vrow}");
		if view.map.line_rows(line) <= 1 {
			if !row.window {
				let whole = text.text(text.line_range(line));
				assert_eq!((row.byte0, row.text.as_str()), (0, &*whole), "{when}: line {line}");
			}
			continue;
		}
		let (start, next) = view.map.row(text, line, sub);
		assert_eq!(
			(row.byte0, row.col0, row.x0),
			(start.byte as usize, start.col, start.indent),
			"{when}: line {line} row {sub}"
		);
		let shown = text.text(base + start.byte as usize..base + next);
		assert_eq!(row.text, &*shown, "{when}: line {line} row {sub}");
		// The texts here are ASCII: every byte is a char.
		let at = base + usize::midpoint(start.byte as usize, next);
		let (l, r, x) = view.map.point(text, at);
		assert_eq!((l, r), (line, vrow), "{when}: a caret at {at} sits on its row");
		assert_eq!(view.map.hit(text, r, f64::from(x)), at, "{when}: hitting the caret at {at}");
	}
}

/// Pulls background measurements until `done` holds (60 s at most).
fn pull_until(view: &mut CodeView, doc: &Document, done: impl Fn(&CodeView) -> bool) {
	let start = Instant::now();
	while !done(view) {
		assert!(start.elapsed() < Duration::from_secs(60), "background measurement never landed");
		std::thread::sleep(Duration::from_millis(1));
		view.pull_measure(doc);
	}
}

#[test]
fn rows_shown_follow_their_line_as_its_rows_are_measured() {
	// One line past the worker's long-line limit: counted 1 row at first,
	// then by the background count (stand-in rows), then given the
	// worker's row starts, which keep that count but break elsewhere.
	let line = "word ".repeat(52_500);
	assert!(line.len() > limits::WRAP_SYNC_BYTES);
	let (mut app, _) = app(&format!("{line}\nshort\n"), Layout::Block, 1440.0, 900.0);
	frame(&mut app, 0.0);
	frame(&mut app, 16.0);
	let App { ui, view: Some(view), doc } = &mut app else {
		panic!("mounted");
	};
	view.set_wrap(ui, doc, WrapMode::Whitespace);
	assert_eq!(view.map.line_rows(0), 1, "not counted yet");
	assert_rows_agree(view, doc, "uncounted");
	// The background count lands first (the worker's row starts are
	// canceled to come after it).
	view.long_rows.clear();
	view.schedule_measure(doc);
	pull_until(view, doc, |v| v.measuring.is_none());
	view.layout(ui, doc);
	let n = view.map.line_rows(0);
	assert!(n > 100, "{n} rows");
	assert!(!view.map.touch_rows(0), "stand-in rows");
	assert_rows_agree(view, doc, "counted");
	// Then the worker's row starts: same count, rows broken at words.
	pull_until(view, doc, |v| v.long_rows.is_empty());
	view.layout(ui, doc);
	assert!(view.map.touch_rows(0), "the worker's row starts");
	assert_eq!(view.map.line_rows(0), n, "the count held");
	assert_rows_agree(view, doc, "measured");
}

/// Runs frames until no background result has landed for half a second
/// and none is in flight; false when that never happens within 30 s.
fn settle(app: &mut App, wakes: &AtomicU64, now: &mut f64) -> bool {
	let start = Instant::now();
	let (mut seen, mut quiet) = (u64::MAX, Instant::now());
	while start.elapsed() < Duration::from_secs(30) {
		*now += 1000.0 / 120.0;
		frame(app, *now);
		let woken = wakes.load(Ordering::Relaxed);
		let busy = app
			.view
			.as_ref()
			.is_some_and(|v| v.measuring.is_some() || !v.long_rows.is_empty());
		if woken != seen || busy {
			(seen, quiet) = (woken, Instant::now());
		} else if quiet.elapsed() >= Duration::from_millis(500) {
			return true;
		}
		std::thread::sleep(Duration::from_millis(2));
	}
	false
}

#[test]
fn an_inline_view_of_many_long_lines_goes_idle() {
	// Front matter of 20 values past the worker's long-line limit, hanging
	// under their keys: shown narrow (the viewport holds part of the first)
	// and wide (it holds every one, more than the map keeps by default).
	let mut text = String::new();
	for i in 0..20 {
		let _ = write!(text, "k{i}: ");
		text.push_str(&"word ".repeat(52_500));
		text.push('\n');
	}
	for (w, h, all) in [(800.0, 600.0, false), (400_000.0, 4_000.0, true)] {
		let (mut app, wakes) = app(&text, Layout::Inline, w, h);
		if let App { ui, view: Some(view), doc } = &mut app {
			view.set_range(ui, doc, 0..doc.text.len() - 1);
			view.set_hang(ui, doc, true);
			view.set_wrap(ui, doc, WrapMode::Whitespace);
			view.show(ui, doc);
		}
		let mut now = 0.0;
		assert!(settle(&mut app, &wakes, &mut now), "{w} px: the background work ends");
		let before = wakes.load(Ordering::Relaxed);
		for _ in 0..30 {
			now += 1000.0 / 120.0;
			frame(&mut app, now);
			std::thread::sleep(Duration::from_millis(5));
		}
		let App { view: Some(view), doc, .. } = &mut app else {
			panic!("mounted");
		};
		assert_eq!(wakes.load(Ordering::Relaxed) - before, 0, "{w} px: idle once measured");
		assert!(view.long_rows.is_empty(), "{w} px: nothing measured again");
		let mut shown: Vec<usize> = view
			.frame
			.borrow()
			.rows
			.iter()
			.filter(|r| r.line != usize::MAX)
			.map(|r| r.line)
			.collect();
		shown.dedup();
		if all {
			assert_eq!(shown.len(), 20, "the wide view shows every line");
		}
		for &line in &shown {
			assert!(view.map.touch_rows(line), "{w} px: line {line} shown with its row starts");
		}
		assert_rows_agree(view, doc, if all { "wide" } else { "narrow" });
	}
}
