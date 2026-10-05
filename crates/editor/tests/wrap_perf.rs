//! Soft wrap turned on over large files, loaded or still streaming in: the
//! toggle and every frame after it stay within a frame budget while rows
//! are measured in the background, and the background work ends once every
//! line is measured (lines past the worker's long-line limit included).
//! Timing budgets are asserted in release builds only (`cargo test
//! --release -p stencil-editor --test wrap_perf -- --nocapture` prints
//! them).

use std::sync::{
	Arc,
	atomic::{AtomicU64, Ordering},
};

use stencil_editor::{
	CodeMut, CodeView, DocMut, Document, EditorHost, EditorMut, FileAction, FileMeta, Kind, Layout,
	Mode, SaveRequest, Waker, WrapMode,
};
use stencil_textbuf::{Builder, Rope, Transaction, encoding};
use stencil_ui::{
	HasUi, Ui,
	css::{Keyword as K, Property as P},
	gfx,
};
use web_time::Instant;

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

/// The text of `lines` produced by `line(i, &mut buf)`, in 1 MiB pieces
/// (as a file loads).
fn text(lines: usize, mut line: impl FnMut(usize, &mut String)) -> Vec<Rope> {
	let mut pieces = Vec::new();
	let mut chunk = String::with_capacity(1 << 20);
	let mut piece = |s: &str| {
		let mut b = Builder::new();
		b.push(s);
		pieces.push(b.finish());
	};
	for i in 0..lines {
		line(i, &mut chunk);
		chunk.push('\n');
		while chunk.len() >= 1 << 20 {
			let rest = chunk.split_off(1 << 20);
			piece(&chunk);
			chunk = rest;
		}
	}
	piece(&chunk);
	pieces
}

/// Minified-JSON-like filler of `bytes` bytes: words, punctuation and a
/// space now and then.
fn filler(out: &mut String, bytes: usize, seed: usize) {
	let end = out.len() + bytes;
	let mut i = seed;
	while out.len() < end {
		use std::fmt::Write as _;
		let _ = write!(out, "{{\"key_{i}\":\"value {i} of the record\",\"n\":{}}}, ", i % 977);
		i += 1;
	}
	out.truncate(end);
}

/// Opens the text of `pieces` in a 1440×900 view and turns wrap on —
/// after it loaded, or (`stream`) before, the pieces then arriving one a
/// frame — and runs frames until nothing has woken the window for a second;
/// prints and returns (toggle ms, worst frame ms, wakes in the idle frames
/// after).
fn wrap_on(name: &str, pieces: Vec<Rope>, stream: bool) -> Option<(f64, f64, u64)> {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return None;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let size: u64 = pieces.iter().map(|p| p.len() as u64).sum();
	let mut text = Rope::new();
	let mut pending = Vec::new();
	if stream {
		pending = pieces;
		pending.reverse();
	} else {
		for p in pieces {
			text.append(p);
		}
	}
	// Background results wake the window through the document's waker.
	let wakes = Arc::new(AtomicU64::new(0));
	let counter = Arc::clone(&wakes);
	let waker: Waker = Arc::new(move || {
		counter.fetch_add(1, Ordering::Relaxed);
	});
	// No grammar: the highlighter's background pass would wake it too.
	let meta = FileMeta::new("bench.dat", Kind::Code, size, encoding::Meta::default(), false);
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
	app.view = Some(CodeView::mount(&mut app.ui, body, 1, 0, Layout::Block));
	let frame = |app: &mut App, renderer: &mut gfx::Renderer, now: f64| {
		app.ui.update(now);
		if let Some(view) = &mut app.view {
			view.tick(&mut app.ui, &mut app.doc, now, true);
		}
		app.ui.update(now);
		let _ = app.ui.scene(&gpu, renderer);
	};
	let mut now = 0.0;
	frame(&mut app, &mut renderer, now);
	frame(&mut app, &mut renderer, now);

	let t = Instant::now();
	if let App { ui, view: Some(view), doc } = &mut app {
		view.set_wrap(ui, doc, WrapMode::Whitespace);
	}
	let toggle = ms(t);
	let start = Instant::now();
	let (mut worst, mut last_total, mut settled) = (0.0f64, -1.0, 0.0);
	let (mut last_wakes, mut quiet) = (u64::MAX, Instant::now());
	while start.elapsed() < std::time::Duration::from_secs(30) {
		now += 1000.0 / 120.0;
		let t = Instant::now();
		if let Some(piece) = pending.pop() {
			app.doc.append(piece);
		}
		frame(&mut app, &mut renderer, now);
		worst = worst.max(ms(t));
		let total = app.view.as_ref().map_or(0.0, CodeView::total);
		if total != last_total {
			(last_total, settled) = (total, ms(start));
		}
		let woken = wakes.load(Ordering::Relaxed);
		if woken != last_wakes || !pending.is_empty() {
			(last_wakes, quiet) = (woken, Instant::now());
		} else if quiet.elapsed().as_secs_f64() >= 1.0 {
			break;
		}
		std::thread::sleep(std::time::Duration::from_millis(2));
	}
	// Measured: nothing more runs in the background.
	let before = wakes.load(Ordering::Relaxed);
	for _ in 0..60 {
		now += 1000.0 / 120.0;
		frame(&mut app, &mut renderer, now);
		std::thread::sleep(std::time::Duration::from_millis(5));
	}
	let idle_wakes = wakes.load(Ordering::Relaxed) - before;
	// Then jump to the end and back: the worst frame of each.
	let lines = app.doc.text.len_lines();
	for line in [lines, 1] {
		let t = Instant::now();
		if let Some(CodeMut { ui, view, doc }) = app.code(1, 0) {
			view.goto(ui, &doc, line, None);
		}
		now += 1000.0 / 120.0;
		frame(&mut app, &mut renderer, now);
		worst = worst.max(ms(t));
	}
	eprintln!(
		"{name}{}: {lines} lines / {:.1} MB: wrap toggle {toggle:.1} ms, worst frame {worst:.1} ms, \
		 rows settled after {settled:.0} ms, {idle_wakes} wakes once measured",
		if stream { ", streamed" } else { "" },
		size as f64 / 1e6
	);
	Some((toggle, worst, idle_wakes))
}

/// Milliseconds since `t`.
fn ms(t: Instant) -> f64 {
	t.elapsed().as_secs_f64() * 1e3
}

/// Runs `name` loaded, then streamed in: the background work ends, and in
/// release builds the toggle and every frame stay within budget.
fn check(name: &str, pieces: impl Fn() -> Vec<Rope>) {
	let runs = [wrap_on(name, pieces(), false), wrap_on(name, pieces(), true)];
	for (toggle, worst, idle_wakes) in runs.into_iter().flatten() {
		assert_eq!(idle_wakes, 0, "{name}: background work goes on once every line is measured");
		if !cfg!(debug_assertions) {
			assert!(toggle <= 50.0, "{name}: wrap toggle {toggle:.1} ms > 50 ms");
			assert!(worst <= 50.0, "{name}: worst frame {worst:.1} ms > 50 ms");
		}
	}
}

#[test]
fn wrap_on_many_lines() {
	// Every fourth line wraps.
	check("many lines", || {
		text(200_000, |i, s| {
			use std::fmt::Write as _;
			let _ = write!(s, "    let value_{i} = compute({i}, \"label {}\") + x;", i % 97);
			if i % 4 == 0 {
				filler(s, 200, i);
			}
		})
	});
}

#[test]
fn wrap_on_long_lines() {
	// 250 KB lines, each wrapped on the UI thread when shown (under the
	// worker's long-line limit), hundreds of rows each.
	check("long lines", || text(60, |i, s| filler(s, 250 << 10, i)));
}

#[test]
fn wrap_on_lines_past_the_long_line_limit() {
	// 2 MB lines among short ones: the first on screen, the others not.
	check("huge lines", || {
		text(3_000, |i, s| {
			if i % 1_000 == 2 {
				filler(s, 2 << 20, i);
			} else {
				s.push_str("  \"short\": true,");
			}
		})
	});
}
