//! The editor mounted headless on real layout: a generated 1 MB document
//! opens laying out only what is near the viewport, keystrokes rebuild one
//! chunk, carets map between source offsets and screen positions both
//! ways, the ⌘E anchor round-trips to the pixel, and scrolling away and
//! back finds the same text at the same place (the remembered sizes of
//! `content-visibility: auto` sections).

use std::{fmt::Write as _, sync::Arc};

use stencil_textbuf::{Rope, Selection, Transaction, encoding};
use stencil_ui::{
	HasUi, Ui,
	css::{Keyword as K, Property as P},
};

use super::{MarkdownEditor, input::Did};
use crate::{
	Document, EditorHost, EditorMut, FileAction, FileMeta, Kind, Mode, SaveRequest, Waker,
};

#[test]
fn svg_assets_retain_their_natural_size_without_raster_limits() {
	let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40000" height="100"><path d="M0 0H40000V100Z"/></svg>"#;
	let super::Decoded::Vector(svg) = super::decode(bytes, "chart.svg").unwrap() else {
		panic!("SVG assets must retain vector commands");
	};
	assert_eq!(svg.size(), [40000.0, 100.0]);
}

#[test]
fn raster_assets_keep_source_density_and_premultiplied_pixels() {
	let mut bytes = Vec::new();
	let pixel = stencil_color::Rgba8::new(255, 0, 0, 128);
	stencil_image::encode_png(2, 2, &[pixel; 4], &mut bytes).unwrap();
	let super::Decoded::Raster(bitmap, size) = super::decode(&bytes, "chart@2x.png").unwrap() else {
		panic!("PNG assets must upload raster pixels");
	};
	assert_eq!(size, [1.0, 1.0]);
	assert_eq!([bitmap.width, bitmap.height], [2, 2]);
	assert_eq!(bitmap.pixels[0].0, [128, 0, 0, 128]);
}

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
	stencil_kit::add_sheets(&mut app.ui, crate::SHEETS);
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

/// The key of the chunk showing at the viewport's top.
fn top_chunk(app: &mut App) -> u64 {
	app.ui.flush();
	let ed = app.ed.as_ref().expect("mounted");
	ed.chunks
		.list
		.iter()
		.find(|c| {
			ed.doms
				.get(&c.key)
				.and_then(|d| app.ui.visible_part(d.section))
				.is_some_and(|[top, bottom]| bottom > top)
		})
		.map(|c| c.key)
		.expect("a chunk shows")
}

#[test]
fn a_megabyte_opens_laying_out_the_viewport_and_types_rebuilding_one_chunk() {
	let text = corpus(1 << 20);
	let mut app = app(&text);
	frame(&mut app, 0.0);
	frame(&mut app, 16.0);
	let laid_out = std::mem::take(&mut app.ui.flush_times).laid_out;
	let ed = app.ed.as_mut().expect("mounted");
	let total = ed.chunks.list.len();
	assert!(total > 640, "{total} chunks");
	assert_eq!(ed.doms.len(), total, "every chunk is mounted");
	assert!(
		laid_out < 3 * total as u64,
		"only the chunks near the viewport lay out ({laid_out} boxes for {total} chunks)"
	);

	// Type in the first paragraph.
	let at = text.find("Paragraph 1 ").expect("a paragraph") + "Paragraph 1".len();
	ed.sel = Selection::caret(at);
	let mut now = 32.0;
	for k in 0..200 {
		let before = ed.rebuilt();
		let ch = if k % 6 == 5 { " " } else { "x" };
		let did = ed.type_text(&mut app.ui, &mut app.doc, ch);
		assert!(matches!(did, Did::Edited(_)), "typing edits");
		app.ui.update(now);
		ed.tick(&mut app.ui, &mut app.doc, now);
		app.ui.update(now);
		assert!(ed.rebuilt() - before <= 1, "a keystroke rebuilds only its chunk");
		now += 8.0;
	}
	let typed = &app.doc.text.text(at..at + 12);
	assert_eq!(&**typed, "xxxxx xxxxx ", "the text went where the caret was");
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
	let top = top_chunk(&mut app);
	let ed = app.ed.as_mut().expect("mounted");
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
	assert_eq!(top_chunk(&mut app), top, "the same chunk is at the top");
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
fn literal_html_hit_positions_stay_on_atom_edges() {
	use stencil_markdown::{AtomKind, RunKind};
	use stencil_ui::TextPos;

	let text = "before <b>é😀漢字</b> after\n";
	let mut app = app(text);
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	let atoms: Vec<_> = ed
		.doms
		.values()
		.flat_map(|dom| {
			dom.runs.iter().filter_map(|&(node, run, _)| {
				let span = &dom.map.runs[run as usize];
				(span.kind == RunKind::Atom(AtomKind::Html)).then_some(node)
			})
		})
		.collect();
	assert_eq!(atoms.len(), 2);
	for node in atoms {
		let tag = app.ui.text_content(node);
		let start = text.find(&tag).expect("literal HTML");
		let end = start + tag.len();
		for byte in 0..=tag.len() {
			let at = ed
				.source_of(&app.ui, TextPos::new(node, byte))
				.expect("HTML caret stop");
			assert_eq!(at, if byte == 0 { start } else { end }, "{tag} byte {byte}");
			assert!(text.is_char_boundary(at));
		}
	}
	let node = ed
		.text_node_at(&app.ui, text.find('😀').expect("inside Unicode text"))
		.expect("text beside HTML")
		.0;
	let unicode = "é😀漢字";
	let start = text.find(unicode).expect("Unicode text");
	for byte in (0..=unicode.len()).filter(|&byte| unicode.is_char_boundary(byte)) {
		let at = ed
			.source_of(&app.ui, TextPos::new(node, byte))
			.expect("Unicode caret stop");
		assert_eq!(at, start + byte);
	}
}

#[test]
fn the_slash_menu_closes_once_its_slash_is_gone() {
	// ⌘⌫ took the `/` with the line; the menu stayed open on its old
	// offset, which the emoji typed next put inside a character.
	use super::ops::block::{Unit, backspace};
	let mut app = app("x\n");
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	ed.sel = Selection::caret(1);
	ed.type_text(&mut app.ui, &mut app.doc, "/");
	assert!(ed.menus.slash.is_some(), "`/` opens the menu");
	ed.edit(&mut app.ui, &mut app.doc, |c, s| backspace(c, s, Unit::Line));
	ed.type_text(&mut app.ui, &mut app.doc, "👍🏽");
	assert!(ed.menus.slash.is_none(), "the menu closed with its `/` gone");
	assert_eq!(&*app.doc.text.text(0..app.doc.text.len()), "👍🏽\n");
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
fn every_typed_space_moves_the_caret() {
	let text = "First paragraph.\n";
	// At the paragraph's end, then a double space mid-line.
	for at in [text.find('\n').expect("a line end"), "First".len()] {
		let mut app = app(text);
		frame(&mut app, 0.0);
		let ed = app.ed.as_mut().expect("mounted");
		ed.sel = Selection::caret(at);
		let mut x = ed.caret_rect(&mut app.ui, at).expect("a caret rect").x;
		let mut now = 16.0;
		for k in 1..=3 {
			let ed = app.ed.as_mut().expect("mounted");
			let did = ed.type_text(&mut app.ui, &mut app.doc, " ");
			assert!(matches!(did, Did::Edited(_)), "typing a space edits");
			frame(&mut app, now);
			now += 16.0;
			let ed = app.ed.as_mut().expect("mounted");
			assert_eq!(ed.sel.head, at + k, "the caret is after the typed spaces");
			let moved = ed
				.caret_rect(&mut app.ui, ed.sel.head)
				.expect("a caret rect")
				.x;
			assert!(moved > x + 1.0, "space {k} at {at} moves the caret right: {x} then {moved}");
			x = moved;
		}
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
fn enter_above_a_tall_block_keeps_the_caret_on_the_new_line() {
	// ⏎ at the end of a list item holding 200 nested items, or of a quote's
	// paragraph with 200 more lines after it, leaves the caret on an empty
	// line inside the item or quote. It shows there and the view stays (it
	// showed no caret and scrolled to the block's far end, then typing
	// snapped back).
	let mut nested = String::from("Intro\n\n- Parent item\n");
	let mut quote = String::from("Intro\n\n> Quoted paragraph\n");
	for k in 0..200 {
		let _ = writeln!(nested, "  - child {k}");
		let _ = writeln!(quote, ">\n> quoted line {k}");
	}
	nested.push_str("\nOutro\n");
	quote.push_str("\nOutro\n");
	for (text, end) in [(nested, "- Parent item"), (quote, "> Quoted paragraph")] {
		let mut app = app(&text);
		frame(&mut app, 0.0);
		let ed = app.ed.as_mut().expect("mounted");
		let root = ed.root();
		let at = text.find(end).expect("the block") + end.len();
		ed.sel = Selection::caret(at);
		let line = ed
			.caret_rect(&mut app.ui, at)
			.expect("a caret at the line's end");
		let scroll = app.ui.node(root).scroll[1];
		let did = ed.edit(&mut app.ui, &mut app.doc, super::ops::block::split);
		assert!(matches!(did, Did::Edited(_)), "{end:?}: ⏎ edits");
		frame(&mut app, 16.0);
		let ed = app.ed.as_mut().expect("mounted");
		assert_eq!(app.ui.node(root).scroll[1], scroll, "{end:?}: the view stays");
		let caret = ed
			.caret_rect(&mut app.ui, ed.sel.head)
			.unwrap_or_else(|| panic!("{end:?}: the caret has a place"));
		let below = caret.y - line.y;
		assert!(
			below > line.h * 0.5 && below < line.h * 2.5,
			"{end:?}: the caret is on the next line ({below} px below)"
		);
		let col = app.ui.rect(ed.col);
		let painted = ed.overlay.borrow().caret.map(|c| c.y + col.y);
		assert!(
			painted.is_some_and(|y| (y - caret.y).abs() < 0.5),
			"{end:?}: the caret is painted there ({painted:?}, not {})",
			caret.y
		);
		// Typing lands on that line, the view still.
		let did = ed.type_text(&mut app.ui, &mut app.doc, "x");
		assert!(matches!(did, Did::Edited(_)), "{end:?}: typing edits");
		frame(&mut app, 32.0);
		let ed = app.ed.as_mut().expect("mounted");
		assert_eq!(app.ui.node(root).scroll[1], scroll, "{end:?}: the view stays as it types");
		let typed = ed.caret_rect(&mut app.ui, ed.sel.head).expect("the caret");
		assert!((typed.y - caret.y).abs() < 1.0, "{end:?}: the text went on the new line");
	}
}

#[test]
fn an_empty_callout_or_quote_takes_the_caret_and_its_deletes() {
	// An empty callout (as the slash menu inserts it, or typed with or without
	// its empty body line) or quote: a click in it puts the caret there,
	// typing goes into it, and ⌫ or ⌦ there removes it, never touching the
	// blocks around it (they had no caret stop: the click and the deletes
	// landed in the paragraph above).
	use super::ops::block::{Unit, backspace, delete_forward};
	let (above, below) = ("A paragraph above.", "## Done");
	for block in [
		"> [!CAUTION]\n> ",
		"> [!NOTE]\n> ",
		"> [!TIP]\n> ",
		"> [!IMPORTANT]\n> ",
		"> [!WARNING]\n> ",
		"> [!CAUTION]",
		"> [!CAUTION]\n>",
		">",
	] {
		let text = format!("- [ ] a task\n\n{above}\n\n{block}\n\n{below}\n");
		let start = text.find(block).expect("the block");
		for act in ["type", "backspace", "delete"] {
			let mut app = app(&text);
			frame(&mut app, 0.0);
			let ed = app.ed.as_mut().expect("mounted");
			let i = ed.chunks.index_of(start);
			let key = ed.chunks.list[i].key;
			let base = ed.chunks.list[i].start;
			let el = ed.doms[&key]
				.blocks
				.iter()
				.find(|&&(_, b)| {
					ed.doms[&key].map.blocks[b as usize].span.start as usize + base == start
				})
				.map(|&(el, _)| el)
				.expect("the block's element");
			let r = app.ui.rect(el);
			let at = ed
				.offset_at(&mut app.ui, r.x + r.w / 2.0, r.y + r.h - 4.0)
				.expect("a position");
			assert!(
				(start..=start + block.len()).contains(&at),
				"{block:?}: the click lands in it ({at}, not in {:?})",
				&text[at.saturating_sub(10)..at]
			);
			ed.set_selection(&mut app.ui, Selection::caret(at));
			let caret = ed
				.caret_rect(&mut app.ui, at)
				.expect("the caret has a place");
			assert!(
				caret.y >= r.y - 1.0 && caret.y + caret.h <= r.y + r.h + 1.0,
				"{block:?}: the caret {caret:?} is drawn in it {r:?}"
			);
			let did = match act {
				"type" => ed.type_text(&mut app.ui, &mut app.doc, "x"),
				"backspace" => {
					ed.edit(&mut app.ui, &mut app.doc, |ctx, sel| backspace(ctx, sel, Unit::Char))
				},
				_ => {
					ed.edit(&mut app.ui, &mut app.doc, |ctx, sel| delete_forward(ctx, sel, Unit::Char))
				},
			};
			assert!(matches!(did, Did::Edited(_)), "{block:?}: {act} edits");
			frame(&mut app, 16.0);
			let now = app.doc.text.text(0..app.doc.text.len()).into_owned();
			assert!(
				now.contains(&format!("{above}\n")),
				"{block:?}: {act} keeps the paragraph above: {now:?}"
			);
			assert!(
				now.ends_with(&format!("{below}\n")),
				"{block:?}: {act} keeps the heading below: {now:?}"
			);
			match act {
				"type" => {
					let (map, base) = {
						let ed = app.ed.as_mut().expect("mounted");
						let i = ed.chunks.index_of(start);
						(ed.chunks.map(i), ed.chunks.list[i].start)
					};
					let x = now.find('x').expect("the typed text");
					let owner = map
						.blocks
						.iter()
						.filter(|b| b.kind.is_leaf())
						.find(|b| {
							(b.span.start as usize + base..=b.span.end as usize + base).contains(&x)
						})
						.map(|b| b.parent)
						.expect("a paragraph");
					assert!(
						matches!(
							map.blocks[owner as usize].kind,
							stencil_markdown::BlockKind::Quote | stencil_markdown::BlockKind::Callout
						),
						"{block:?}: typing goes into it: {now:?}"
					);
				},
				_ => assert!(!now.contains('>'), "{block:?}: {act} removes it: {now:?}"),
			}
		}
	}
}

#[test]
fn a_tall_list_at_the_viewport_top_holds_the_view_across_edits() {
	// The viewport top sits inside a 300-item list (one chunk taller than
	// the viewport); every edit inside it rebuilds the chunk, and the view
	// must not creep: the anchored text stays at the same screen y.
	let mut list = String::new();
	for k in 0..300 {
		let _ = writeln!(list, "- item {k}");
	}
	let text = format!("{list}\n{}", corpus(200 << 10));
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
	// The viewport top lands mid-way inside the tall list chunk.
	scroll(&mut app, 3_000.0);
	let (top, _) = app.ed.as_mut().expect("mounted").top_block(&mut app.ui);
	let chunk = app.ed.as_mut().expect("mounted").chunks.index_of(top);
	assert_eq!(chunk, 0, "the top is inside the first (tall list) chunk");
	// A caret stop on a block well inside the viewport (never auto-revealed).
	let view = app.ui.rect(root);
	let at = {
		let ed = app.ed.as_mut().expect("mounted");
		ed.units(&mut app.ui)
			.into_iter()
			.find(|(_, _, r)| r.y >= view.y + 60.0 && r.y + r.h <= view.y + view.h - 60.0)
			.map(|(_, range, _)| range.start)
			.expect("a block inside the viewport")
	};
	let at = app.ed.as_mut().expect("mounted").snap(at);
	let ed = app.ed.as_mut().expect("mounted");
	ed.sel = Selection::caret(at);
	let y0 = ed.caret_rect(&mut app.ui, at).expect("a caret rect").y;
	assert!(y0 >= view.y && y0 < view.y + view.h, "the caret is visible at {y0}");
	let scroll0 = app.ui.node(root).scroll[1];
	// Five edits at the caret: the same line stays put.
	let mut y = y0;
	for k in 1..=5 {
		let ed = app.ed.as_mut().expect("mounted");
		assert_eq!(ed.sel.head, at + k - 1, "the caret is on the anchored line");
		let did = ed.type_text(&mut app.ui, &mut app.doc, "x");
		assert!(matches!(did, Did::Edited(_)), "edit {k} edits");
		frame(&mut app, now);
		now += 16.0;
		let ed = app.ed.as_mut().expect("mounted");
		y = ed.caret_rect(&mut app.ui, at + k).expect("a caret rect").y;
		let drift = y - y0;
		let went = app.ui.node(root).scroll[1] - scroll0;
		eprintln!("edit {k}: y {y} (drift {drift:.2}), scroll moved {went:.2}");
		assert!(drift.abs() < 1.0, "edit {k}: the line drifted {drift:.2} px");
		assert!(went.abs() < 1.0, "edit {k}: the view scrolled {went:.2} px");
	}
	assert!((y - y0).abs() < 1.0, "no accumulation over 5 edits");
}

#[test]
fn a_second_key_on_a_split_empty_line_lands_on_a_stop() {
	use super::ops::block::{Unit, backspace, delete_forward, split};
	// The second key on the empty line a ⏎ left inside a list item or quote
	// must keep the caret on a real stop (snapped, drawn and painted): ⏎
	// outdents the line into the enclosing level (a blank separator between
	// the parent item's text and its children, or a top-level gap between two
	// quotes), ⌫ undoes the split and ⌦ pulls the next line up.
	let cases = [
		("Intro\n\n- Parent item\n  - child 0\n  - child 1\n\nOutro\n", "- Parent item", [
			(
				"enter",
				"Intro\n\n- Parent item\n\n  \n\n  - child 0\n  - child 1\n\nOutro\n",
				"Intro\n\n- Parent item\n\n  x\n\n  - child 0\n  - child 1\n\nOutro\n",
			),
			("backspace", "Intro\n\n- Parent item\n  - child 0\n  - child 1\n\nOutro\n", ""),
			("delete", "Intro\n\n- Parent item\n  - child 0\n  - child 1\n\nOutro\n", ""),
		]),
		("Intro\n\n> Quoted paragraph\n>\n> quoted line 0\n\nOutro\n", "> Quoted paragraph", [
			(
				"enter",
				"Intro\n\n> Quoted paragraph\n\n\n\n> quoted line 0\n\nOutro\n",
				"Intro\n\n> Quoted paragraph\n\nx\n\n> quoted line 0\n\nOutro\n",
			),
			("backspace", "Intro\n\n> Quoted paragraph\n>\n> quoted line 0\n\nOutro\n", ""),
			("delete", "Intro\n\n> Quoted paragraph\n>\n>\n> quoted line 0\n\nOutro\n", ""),
		]),
	];
	for (text, end, keys) in cases {
		for (key, want, typed) in keys {
			let mut app = app(text);
			frame(&mut app, 0.0);
			let ed = app.ed.as_mut().expect("mounted");
			let at = text.find(end).expect("the block") + end.len();
			ed.sel = Selection::caret(at);
			assert!(
				matches!(ed.edit(&mut app.ui, &mut app.doc, split), Did::Edited(_)),
				"{end:?}: the first ⏎ edits"
			);
			frame(&mut app, 16.0);
			let ed = app.ed.as_mut().expect("mounted");
			let did = match key {
				"enter" => ed.edit(&mut app.ui, &mut app.doc, split),
				"backspace" => ed.edit(&mut app.ui, &mut app.doc, |c, s| backspace(c, s, Unit::Char)),
				_ => ed.edit(&mut app.ui, &mut app.doc, |c, s| delete_forward(c, s, Unit::Char)),
			};
			assert!(matches!(did, Did::Edited(_)), "{end:?} then {key}: edits");
			frame(&mut app, 32.0);
			let ed = app.ed.as_mut().expect("mounted");
			let now = app.doc.text.text(0..app.doc.text.len()).into_owned();
			assert_eq!(now, want, "{end:?} then {key}: source");
			let head = ed.sel.head;
			assert_eq!(ed.snap(head), head, "{end:?} then {key}: the caret is on a stop");
			assert!(
				ed.caret_rect(&mut app.ui, head).is_some(),
				"{end:?} then {key}: the caret is drawn"
			);
			let col = app.ui.rect(ed.col);
			assert!(
				ed.overlay
					.borrow()
					.caret
					.is_some_and(|c| c.y + col.y >= 0.0),
				"{end:?} then {key}: the caret is painted"
			);
			if typed.is_empty() {
				continue;
			}
			// Typing goes on that line.
			let did = ed.type_text(&mut app.ui, &mut app.doc, "x");
			assert!(matches!(did, Did::Edited(_)), "{end:?} then {key}: typing edits");
			frame(&mut app, 48.0);
			let ed = app.ed.as_mut().expect("mounted");
			let now = app.doc.text.text(0..app.doc.text.len()).into_owned();
			assert_eq!(now, typed, "{end:?} then {key}: the typed text is on the new line");
			let head = ed.sel.head;
			assert_eq!(ed.snap(head), head, "{end:?} then {key}: the typed caret is on a stop");
		}
	}
}

#[test]
fn deleting_a_paragraph_and_typing_in_gaps_keeps_their_visual_order() {
	use super::ops::block::{Unit, backspace};

	let text = "## Todo\n\n- [ ] Need some onboarding\n- [ ] why is md block giving me native \
	            menu\n\n\nh\n\n\n\n## Done\n";
	let mut app = app(text);
	frame(&mut app, 0.0);
	let ed = app.ed.as_mut().expect("mounted");
	let h = text.find("\nh\n").expect("h") + 1;
	let original = ed.caret_rect(&mut app.ui, h).expect("paragraph");
	ed.sel = Selection::caret(h + 1);
	let did = ed.edit(&mut app.ui, &mut app.doc, |c, s| backspace(c, s, Unit::Char));
	assert!(matches!(did, Did::Edited(_)));
	frame(&mut app, 16.0);

	let ed = app.ed.as_mut().expect("mounted");
	let src = app.doc.text.text(0..app.doc.text.len()).to_string();
	let preceding_end = src.find("native menu").expect("preceding block") + "native menu".len();
	assert_eq!(ed.sel.head, preceding_end, "deleting the last character returns to the block above");
	let previous = ed
		.caret_rect(&mut app.ui, ed.sel.head)
		.expect("preceding block caret");
	assert!(previous.y < original.y);
	let start = src.find("\n\n\n").expect("gap run") + 2;
	let stop_offsets: Vec<_> = (start..src.find("## Done").expect("heading"))
		.filter(|&at| ed.snap(at) == at)
		.collect();
	assert_eq!(stop_offsets.len(), 2, "the empty paragraph and the gap below survive");
	let col = app.ui.rect(ed.col);
	let mut last_y = f32::NEG_INFINITY;
	for at in stop_offsets {
		let rect = ed.caret_rect(&mut app.ui, at).expect("gap rect");
		assert!(rect.y > last_y, "source order matches visual order");
		assert_eq!(
			ed.offset_at(&mut app.ui, col.x + 60.0, rect.y + rect.h / 2.0),
			Some(at),
			"each empty row can be clicked"
		);
		last_y = rect.y;
	}
	ed.sel = Selection::caret(start);
	let did = ed.type_text(&mut app.ui, &mut app.doc, "h");
	assert!(matches!(did, Did::Edited(_)));
	frame(&mut app, 32.0);
	let ed = app.ed.as_mut().expect("mounted");
	let typed = ed
		.caret_rect(&mut app.ui, ed.sel.head)
		.expect("typed paragraph");
	assert!((typed.y - original.y).abs() < 2.0, "typing does not collapse the gap above");
	let src = app.doc.text.text(0..app.doc.text.len()).to_string();
	assert!(src.starts_with(text.split("\n\n\nh").next().expect("preceding blocks")));
	assert!(src.ends_with("## Done\n"));
	let gap = src
		.find("h\n\n\n\n")
		.expect("the following empty row remains")
		+ 3;
	assert_eq!(ed.snap(gap), gap);
	let below = ed.caret_rect(&mut app.ui, gap).expect("following row");
	assert!(below.y > typed.y);
}
