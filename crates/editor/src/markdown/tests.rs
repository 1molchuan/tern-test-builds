//! The editor mounted headless on real layout: a generated 1 MB document
//! opens virtualized, keystrokes rebuild one chunk within budget, carets
//! map between source offsets and screen positions both ways, the ⌘E
//! anchor round-trips to the pixel, and scrolling away and back finds the
//! same text at the same place (height cache stability). Budgets are
//! asserted in release builds; `--nocapture` prints the numbers.

use std::{fmt::Write as _, sync::Arc};

use stencil_textbuf::{Rope, Selection, Transaction, encoding};
use stencil_ui::{
	HasUi, Ui,
	css::{Keyword as K, Property as P},
};
use web_time::Instant;

use super::{MarkdownEditor, input::Did};
use crate::{
	Document, EditorHost, EditorMut, FileAction, FileMeta, Kind, Mode, SaveRequest, Waker,
};

/// A host with one editor over one document.
struct App {
	/// The UI.
	ui:  Ui<Self>,
	/// The editor.
	ed:  Option<MarkdownEditor>,
	/// The document.
	doc: Document,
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
}

/// A varied Markdown document of about `bytes` bytes.
fn corpus(bytes: usize) -> String {
	let mut s = String::with_capacity(bytes + 1024);
	let mut i = 0;
	while s.len() < bytes {
		let _ = match i % 9 {
			0 => writeln!(s, "## Section {i}\n"),
			1 => writeln!(
				s,
				"Paragraph {i} with **bold**, *emphasis*, `code`, a [link](https://example.com/{i}) \
				 and more words to wrap across the column width.\n"
			),
			2 => writeln!(
				s,
				"- item {i} one\n- item two with ~~strike~~\n  - nested item\n- [ ] a task\n"
			),
			3 => writeln!(s, "1. first\n2. second\n3. third\n"),
			4 => writeln!(s, "> A quote {i} that goes on\n> for two lines.\n"),
			5 => writeln!(s, "| Name | Value |\n| --- | ---: |\n| a{i} | 1 |\n| b | 2 |\n"),
			6 => {
				writeln!(s, "Inline math $x^{{{}}}$ and an entity &amp; an escape \\* here.\n", i % 7)
			},
			7 => writeln!(s, "```rust\nfn f{i}() -> u32 {{\n    {i}\n}}\n```\n"),
			_ => writeln!(s, "---\n"),
		};
		i += 1;
	}
	s
}

/// An app showing `text` in a 1280×800 viewport.
fn app(text: &str) -> App {
	let waker: Waker = Arc::new(|| {});
	let meta =
		FileMeta::new("doc.md", Kind::Markdown, text.len() as u64, encoding::Meta::default(), false);
	let doc = Document::new(Rope::from(text), meta, &waker);
	let mut app = App { ui: Ui::new(), ed: None, doc };
	stencil_kit::install(&mut app.ui);
	for (name, css) in crate::SHEETS {
		let errors = app.ui.add_sheet(name, css);
		assert!(errors.is_empty(), "{name}: {errors:?}");
	}
	app.ui.set_viewport(1280.0, 800.0, 2.0);
	let body = app.ui.body();
	app.ui
		.style(body)
		.set(P::Display, K::Flex)
		.set(P::Height, 800.0);
	let mut ed = MarkdownEditor::mount(&mut app.ui, body, 1, waker);
	ed.set_editable(&mut app.ui, true);
	app.ed = Some(ed);
	app
}

/// One frame: layout, the editor's tick, layout again.
fn frame(app: &mut App, now: f64) {
	app.ui.update(now);
	let ed = app.ed.as_mut().expect("mounted");
	ed.show(&mut app.ui, &app.doc);
	ed.tick(&mut app.ui, &mut app.doc, now);
	app.ui.update(now);
}

/// Milliseconds since `t`.
fn ms(t: Instant) -> f64 {
	t.elapsed().as_secs_f64() * 1e3
}

/// The p-th percentile of `samples`.
fn pct(samples: &mut [f64], p: f64) -> f64 {
	samples.sort_by(f64::total_cmp);
	samples[((samples.len() as f64 - 1.0) * p).round() as usize]
}

#[test]
fn a_megabyte_opens_virtualized_and_types_within_budget() {
	let text = corpus(1 << 20);
	let t = Instant::now();
	let mut app = app(&text);
	frame(&mut app, 0.0);
	frame(&mut app, 16.0);
	let open = ms(t);
	let ed = app.ed.as_mut().expect("mounted");
	let total = ed.chunks.list.len();
	let mounted = ed.doms.len();
	assert!(total > super::VIRTUAL_MIN * 10, "{total} chunks");
	assert!(mounted < 60, "only the chunks near the viewport mount ({mounted} of {total})");
	eprintln!("1 MB markdown: {total} chunks, {mounted} mounted, first screen {open:.1} ms");

	// Type in the first paragraph.
	let at = text.find("Paragraph 1 ").expect("a paragraph") + "Paragraph 1".len();
	ed.sel = Selection::caret(at);
	let mut samples = Vec::new();
	let mut now = 32.0;
	for k in 0..200 {
		let before = ed.rebuilt();
		let t = Instant::now();
		let ch = if k % 6 == 5 { " " } else { "x" };
		let did = ed.type_text(&mut app.ui, &mut app.doc, ch);
		assert!(matches!(did, Did::Edited(_)), "typing edits");
		app.ui.update(now);
		ed.tick(&mut app.ui, &mut app.doc, now);
		app.ui.update(now);
		samples.push(ms(t));
		assert!(ed.rebuilt() - before <= 1, "a keystroke rebuilds only its chunk");
		now += 8.0;
	}
	let (p50, p95) = (pct(&mut samples, 0.5), pct(&mut samples, 0.95));
	eprintln!("keystroke app time: p50 {p50:.2} ms, p95 {p95:.2} ms");
	let typed = &app.doc.text.text(at..at + 12);
	assert_eq!(&**typed, "xxxxx xxxxx ", "the text went where the caret was");
	if !cfg!(debug_assertions) {
		assert!(open <= 150.0, "first screen {open:.1} ms");
		assert!(p95 <= 4.0, "keystroke p95 {p95:.2} ms");
	}
}

#[test]
fn carets_map_between_source_and_screen() {
	let text =
		"# Title\n\nSome **bold** and *em* text with a [link](u) and `code`.\n\n- one\n- two\n";
	let mut app = app(text);
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	let src = text.to_owned();
	let mut stops = Vec::new();
	let mut at = ed.snap(0);
	stops.push(at);
	while let Some(next) = ed.stop_after(at) {
		if next <= at || next > src.len() {
			break;
		}
		at = next;
		stops.push(at);
	}
	assert!(stops.len() > 30, "{stops:?}");
	for &s in &stops {
		let Some(rect) = ed.caret_rect(&mut app.ui, s) else {
			continue;
		};
		let back = ed
			.offset_at(&mut app.ui, rect.x + 0.25, rect.y + rect.h / 2.0)
			.expect("a position");
		let rect_back = ed.caret_rect(&mut app.ui, back).expect("a rect");
		assert!(
			(rect_back.x - rect.x).abs() < 0.5 && (rect_back.y - rect.y).abs() < 0.5,
			"stop {s} at {rect:?} maps back to {back} at {rect_back:?}"
		);
	}
}

#[test]
fn the_mode_toggle_anchor_round_trips_to_the_pixel() {
	let text = corpus(200 << 10);
	let mut app = app(&text);
	frame(&mut app, 0.0);
	let at = text.find("Paragraph 100 ").expect("a paragraph") + 3;
	let ed = app.ed.as_mut().expect("mounted");
	ed.goto(&mut app.ui, &app.doc, at);
	frame(&mut app, 16.0);
	let ed = app.ed.as_mut().expect("mounted");
	let a = ed.anchor(&mut app.ui);
	assert_eq!(a.offset, at, "the caret is the anchor");
	// Somewhere else, then back to the anchor (as after Source mode).
	ed.goto(&mut app.ui, &app.doc, text.len() / 2);
	frame(&mut app, 32.0);
	let ed = app.ed.as_mut().expect("mounted");
	ed.set_anchor(&mut app.ui, &app.doc, a);
	frame(&mut app, 48.0);
	let ed = app.ed.as_mut().expect("mounted");
	let b = ed.anchor(&mut app.ui);
	assert_eq!(b.offset, a.offset);
	assert!((b.y - a.y).abs() < 0.5, "caret at {} then {}", a.y, b.y);
}

#[test]
fn scrolling_away_and_back_finds_the_same_text() {
	let text = corpus(400 << 10);
	let mut app = app(&text);
	frame(&mut app, 0.0);
	let root = app.ed.as_ref().expect("mounted").root();
	let mut now = 16.0;
	let mut scroll = |app: &mut App, y: f32| {
		for _ in 0..3 {
			app.ui.set_scroll(root, 0.0, y);
			app.ed.as_mut().expect("mounted").dirty = true;
			frame(app, now);
			now += 16.0;
		}
	};
	// The first visit measures the region (estimates give way to real
	// heights); from then on the same scroll shows the same text.
	scroll(&mut app, 60_000.0);
	let there = app.ui.node(root).scroll[1];
	scroll(&mut app, 0.0);
	scroll(&mut app, there);
	let first = app.ed.as_mut().expect("mounted").top_block(&mut app.ui);
	scroll(&mut app, 200_000.0);
	scroll(&mut app, 0.0);
	scroll(&mut app, there);
	let again = app.ed.as_mut().expect("mounted").top_block(&mut app.ui);
	assert_eq!(first.0, again.0, "the same block is at the top");
	assert!((first.1 - again.1).abs() < 1.0, "at the same place: {} then {}", first.1, again.1);
}

#[test]
fn edits_elsewhere_keep_the_caret_on_its_text() {
	let text = "alpha\n\nbeta gamma\n";
	let mut app = app(text);
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	ed.sel = Selection::caret(text.find("gamma").expect("gamma"));
	// Another window inserts before it.
	let cs = stencil_textbuf::ChangeSet::insert(text.len(), 0, "zero\n\n");
	app.doc.apply_remote(&cs);
	frame(&mut app, 16.0);
	let ed = app.ed.as_mut().expect("mounted");
	let head = ed.sel.head;
	assert_eq!(&*app.doc.text.text(head..head + 5), "gamma");
}

#[test]
fn spaces_typed_at_a_heading_end_stay() {
	let text = "# Title\n\nFirst paragraph.\n";
	let mut app = app(text);
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	ed.sel = Selection::caret("# Title".len());
	let mut now = 16.0;
	for ch in ["a", " ", "b", " ", " ", "c"] {
		let ed = app.ed.as_mut().expect("mounted");
		let did = ed.type_text(&mut app.ui, &mut app.doc, ch);
		assert!(matches!(did, Did::Edited(_)), "typing {ch:?} edits");
		frame(&mut app, now);
		now += 16.0;
	}
	assert_eq!(&*app.doc.text.text(0..app.doc.text.len()), "# Titlea b  c\n\nFirst paragraph.\n");
}

#[test]
fn zz_probe_spaces() {
	let cases: &[(&str, &str)] = &[
		("First paragraph.\n", "First paragraph."),
		("First paragraph.\n", "First"),
		("# Title\n", "# Title"),
		("- item one\n", "- item one"),
		("> quoted\n", "> quoted"),
		("| a | b |\n| --- | --- |\n| cell | x |\n", "| cell"),
		("Some **bold** text\n", "Some **bold**"),
	];
	for &(text, after) in cases {
		let mut app = app(text);
		frame(&mut app, 0.0);
		let ed = app.ed.as_mut().expect("mounted");
		let at = text.find(after).unwrap() + after.len();
		ed.sel = Selection::caret(at);
		let mut now = 16.0;
		let mut xs = Vec::new();
		let ed = app.ed.as_mut().expect("mounted");
		xs.push(ed.caret_rect(&mut app.ui, ed.sel.head).map(|r| r.x));
		for ch in [" ", " ", "x", " "] {
			let ed = app.ed.as_mut().expect("mounted");
			ed.type_text(&mut app.ui, &mut app.doc, ch);
			frame(&mut app, now);
			now += 16.0;
			let ed = app.ed.as_mut().expect("mounted");
			xs.push(ed.caret_rect(&mut app.ui, ed.sel.head).map(|r| r.x));
		}
		eprintln!("{after:?}: {xs:?} -> {:?}", &*app.doc.text.text(0..app.doc.text.len()));
	}
}

#[test]
fn a_click_past_a_line_end_lands_at_that_line_end() {
	let text = "# Title\n\nFirst paragraph.\n\n1. Numbered\n2. Lists\n   1. nested and \
	            numbered\n\n> Quoted line.\n\n```rust\nfn main() {}\n```\n\nLast.\n";
	let mut app = app(text);
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	let col = app.ui.rect(ed.col);
	for line in [
		"# Title",
		"First paragraph.",
		"Numbered",
		"Lists",
		"nested and numbered",
		"Quoted line.",
		"Last.",
	] {
		let end = text.find(line).expect("the line") + line.len();
		let rect = ed.caret_rect(&mut app.ui, end).expect("a caret rect");
		let y = rect.y + rect.h / 2.0;
		// Past the text, in the column's padding, and beside the column.
		for x in [rect.x + 40.0, col.x + col.w - 8.0, col.x + col.w + 100.0] {
			assert_eq!(
				ed.offset_at(&mut app.ui, x, y),
				Some(end),
				"a click at x {x} right of {line:?}"
			);
		}
	}
}

#[test]
fn a_margin_click_in_an_empty_document_picks_nothing() {
	let mut app = app("");
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	let col = app.ui.rect(ed.col);
	let at = ed
		.offset_at(&mut app.ui, col.x + 2.0, col.y + 10.0)
		.expect("the empty stop");
	ed.pick_at(&mut app.ui, at);
	assert!(ed.picked.is_empty());
}

#[test]
fn front_matter_shows_as_properties_not_prose() {
	let text = "---\ntitle: Field notes\ntags: [a, b]\n---\n\n# Field notes\n\nBody.\n";
	let mut app = app(text);
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	let map = ed.chunks.map(0);
	let kinds = map.blocks.iter().map(|b| std::mem::discriminant(&b.kind));
	assert!(
		matches!(map.blocks[0].kind, stencil_markdown::BlockKind::Code { .. }),
		"{:?}",
		map.blocks
	);
	assert_eq!(kinds.count(), 1, "the front matter is one block of its own chunk");
	assert_eq!(ed.codes.len(), 1, "shown in a code view");
	let host = ed.codes[0].host.expect("attached");
	assert!(app.ui.has_class(host, "mde-meta"));
	assert_eq!(ed.codes[0].lang, "yaml");
	assert_eq!(&*app.doc.text.text(ed.codes[0].body.clone()), "title: Field notes\ntags: [a, b]");
	// The heading after it is the document's first heading.
	let at = text.find("# Field").expect("heading");
	let i = ed.chunks.index_of(at);
	let map = ed.chunks.map(i);
	assert!(
		map.blocks
			.iter()
			.any(|b| matches!(b.kind, stencil_markdown::BlockKind::Heading { level: 1, .. }))
	);
	// Typing at a freshly opened document's caret never breaks its syntax.
	let did = ed.type_text(&mut app.ui, &mut app.doc, "x");
	assert!(matches!(did, Did::Edited(_)));
	assert!(
		app.doc
			.text
			.text(0..app.doc.text.len())
			.starts_with("---\n"),
		"the front matter's fence stays"
	);
}

#[test]
fn goto_lands_on_a_visible_stop_anywhere() {
	let text = corpus(200 << 10);
	// A blank line between two blocks far down, and a word inside a paragraph.
	let para = text.find("Paragraph 1801 ").expect("a paragraph");
	let blank = para - 1;
	assert_eq!(&text[blank - 1..=blank], "\n\n", "a blank line before the paragraph");
	for (at, first_frame) in
		[(blank, false), (para + 4, false), (blank, true), (text.len() - 1, false)]
	{
		let mut app = app(&text);
		if !first_frame {
			frame(&mut app, 0.0);
		}
		let ed = app.ed.as_mut().expect("mounted");
		ed.goto(&mut app.ui, &app.doc, at);
		let head = ed.sel.head;
		let rect = ed
			.caret_rect(&mut app.ui, head)
			.unwrap_or_else(|| panic!("goto {at}: the caret at {head} is drawn"));
		let view = app.ui.rect(ed.root());
		assert!(
			rect.y >= view.y && rect.y + rect.h <= view.y + view.h,
			"goto {at}: caret {rect:?} on screen {view:?}"
		);
		assert!(head.abs_diff(at) < 40, "goto {at}: the caret stays near ({head})");
		frame(&mut app, 16.0);
		let ed = app.ed.as_mut().expect("mounted");
		let a = ed.anchor(&mut app.ui);
		assert_eq!(a.offset, head, "the ⌘E anchor is the caret");
	}
}

#[test]
fn zz_probe_enter() {
	let long = corpus(200 << 10);
	let short = corpus(4 << 10);
	let cases: &[(&str, &str)] = &[
		("para end", "Paragraph 1801 with **bold**, *emphasis*, `code`, a [link](https://example.com/1801) and more words to wrap across the column width."),
		("mid para", "Paragraph 1801 with **bold**"),
		("list end", "- item two with ~~strike~~"),
		("heading end", "## Section 1800"),
		("quote end", "for two lines."),
		("ordered end", "3. third"),
		("table", "| a1804 "),
		("math", "escape \\* here."),
	];
	for (label, text) in [("long", &long), ("short", &short)] {
		for &(name, needle) in cases {
			let needle = if label == "short" {
				needle.replace("1801", "10").replace("1800", "9").replace("1804", "13")
			} else {
				needle.to_owned()
			};
			let Some(pos) = text.find(&needle) else {
				eprintln!("{label} {name}: not found");
				continue;
			};
			let at = pos + needle.len();
			let mut app = app(text);
			frame(&mut app, 0.0);
			let root = app.ed.as_ref().unwrap().root();
			let ed = app.ed.as_mut().expect("mounted");
			ed.goto(&mut app.ui, &app.doc, at);
			let mut now = 16.0;
			for _ in 0..3 {
				frame(&mut app, now);
				now += 16.0;
			}
			let view = app.ui.rect(root);
			let ed = app.ed.as_mut().expect("mounted");
			let s0 = app.ui.node(root).scroll[1];
			let c0 = ed.caret_rect(&mut app.ui, ed.sel.head).map(|r| r.y - view.y);
			for k in 0..2 {
				let ed = app.ed.as_mut().expect("mounted");
				let did = ed.edit(&mut app.ui, &mut app.doc, super::ops::block::split);
				let s1 = app.ui.node(root).scroll[1];
				let c1 = ed.caret_rect(&mut app.ui, ed.sel.head).map(|r| r.y - view.y);
				let mut trace = Vec::new();
				for _ in 0..5 {
					frame(&mut app, now);
					now += 16.0;
					let ed = app.ed.as_mut().expect("mounted");
					let s = app.ui.node(root).scroll[1];
					let c = ed.caret_rect(&mut app.ui, ed.sel.head).map(|r| r.y - view.y);
					let o = ed.overlay.borrow().caret.map(|r| r.y + app.ui.rect(ed.col).y - view.y);
					trace.push((s, c, o));
				}
				eprintln!(
					"{label} {name} enter#{k} ok={} s0={s0} c0={c0:?} commit: s={s1} c={c1:?} frames: {trace:?}",
					matches!(did, Did::Edited(_))
				);
			}
			let ed = app.ed.as_mut().expect("mounted");
			ed.type_text(&mut app.ui, &mut app.doc, "x");
			frame(&mut app, now);
			let ed = app.ed.as_mut().expect("mounted");
			let s = app.ui.node(root).scroll[1];
			let c = ed.caret_rect(&mut app.ui, ed.sel.head).map(|r| r.y - view.y);
			eprintln!("{label} {name} typed: s={s} c={c:?}");
		}
	}
}
