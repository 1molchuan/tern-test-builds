//! Copying a selection in a document with the Markdown plugin installed
//! ([`stencil_markdown_view::MarkdownCopy`]): blocks apart by a blank line,
//! list markers drawn as `::before` on their items' lines, formulas as their
//! TeX.

use stencil_markdown_view::Markdown;
use stencil_ui::{
	HasUi, InputEvent, Modifiers, NodeId, Plugin, Pointer, PointerButton, Tag, Ui,
	input::selection_text,
};

/// A bare document with the Markdown plugin installed.
struct App {
	/// The UI under test.
	ui: Ui<Self>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

/// An app styled by `css`, copying as Markdown does.
fn app(css: &str) -> App {
	let mut app = App { ui: Ui::new() };
	<Markdown as Plugin>::install(&mut app.ui);
	let errors = app.ui.add_sheet("copy.css", css);
	assert!(errors.is_empty(), "{errors:?}");
	app
}

fn el(app: &mut App, parent: NodeId, tag: Tag) -> NodeId {
	let node = app.ui.create(tag);
	app.ui.append(parent, node);
	node
}

/// A `p` holding `text` in `body`.
fn para(app: &mut App, text: &str) -> NodeId {
	let body = app.ui.body();
	let p = el(app, body, Tag::P);
	app.ui.append_text(p, text);
	p
}

/// Drags from the left edge of block `from`'s first line to past the end
/// of block `to`'s last line (its text's start to its end).
fn drag(app: &mut App, from: NodeId, to: NodeId) {
	app.ui.update(0.0);
	let (first, last) = (app.ui.rect(from), app.ui.rect(to));
	let (pointer, mods, button) = (Pointer::MOUSE, Modifiers::default(), PointerButton::Primary);
	let (x, y) = (first.x + 1.0, first.y + 10.0);
	Ui::handle_input(app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	let (x, y) = (last.x + last.w - 1.0, last.y + last.h - 10.0);
	Ui::handle_input(app, InputEvent::PointerMove { x, y, pointer, mods });
	Ui::handle_input(app, InputEvent::PointerUp { x, y, button, pointer, mods });
}

/// A list drawn as omp's console draws Markdown (`list-style: none`, each
/// item's `-` an absolutely positioned `::before`, its text a block
/// `span.li-t`), with a nested list of `·` items. Returns the items'
/// `span.li-t`s.
fn console_list(app: &mut App, parent: NodeId, items: &[(&str, &[&str])]) -> Vec<NodeId> {
	let ul = el(app, parent, Tag::Ul);
	let mut texts = Vec::new();
	for &(text, nested) in items {
		let li = el(app, ul, Tag::Li);
		let t = el(app, li, Tag::Span);
		app.ui.add_class(t, "li-t");
		app.ui.append_text(t, text);
		texts.push(t);
		if !nested.is_empty() {
			console_list(app, t, &nested.iter().map(|&n| (n, &[][..])).collect::<Vec<_>>());
		}
	}
	texts
}

const CONSOLE_LISTS: &str = "html,body{margin:0;font:16px/20px \
                             sans-serif}p{margin:0}ul{list-style:none;padding-left:0;margin:\
                             0}li{position:relative;padding-left:16px}li::before{content:'-';\
                             position:absolute;left:0;top:0}ul ul > \
                             li::before{content:'\u{b7}'}.li-t{display:block}";

/// Copied Markdown keeps its paragraphs apart by a blank line and each
/// `::before` list marker on its item's line (tern-sdk#152).
#[test]
fn copied_markdown_keeps_paragraphs_apart_and_before_markers_on_their_lines() {
	let mut app = app(CONSOLE_LISTS);
	let body = app.ui.body();
	let first = para(&mut app, "Weekly status");
	para(&mut app, "The import job is done and validated.");
	para(&mut app, "Validated so far:");
	console_list(&mut app, body, &[
		("The parser reads every record and reports bad rows.", &[]),
		("The loader retries failed batches and resumes after a restart.", &[]),
	]);
	para(&mut app, "Next steps:");
	let last = console_list(&mut app, body, &[("Run the full import against staging.", &[])]);
	drag(&mut app, first, last[0]);
	assert_eq!(
		selection_text(app.ui.document()),
		"Weekly status\n\nThe import job is done and validated.\n\nValidated so far:\n\n- The \
		 parser reads every record and reports bad rows.\n- The loader retries failed batches and \
		 resumes after a restart.\n\nNext steps:\n\n- Run the full import against staging."
	);
}

/// A copied nested list drawn with `::before` markers keeps each marker on
/// its item's line, nested items indented under their parent's text.
#[test]
fn a_copied_nested_list_indents_its_items_under_their_parent() {
	let mut app = app(CONSOLE_LISTS);
	let body = app.ui.body();
	let items = console_list(&mut app, body, &[
		("item one", &["bullet item", "bullet item"]),
		("item two", &[]),
	]);
	drag(&mut app, items[0], items[1]);
	assert_eq!(
		selection_text(app.ui.document()),
		"item one\n  \u{b7} bullet item\n  \u{b7} bullet item\n- item two"
	);
}

/// An empty item copies as its marker alone on its line; one whose nested
/// list starts on its line keeps both markers there.
#[test]
fn a_copied_empty_item_keeps_its_own_line() {
	let mut app = app(CONSOLE_LISTS);
	let body = app.ui.body();
	let items =
		console_list(&mut app, body, &[("first", &[]), ("", &[]), ("", &["nested"]), ("last", &[])]);
	drag(&mut app, items[0], items[3]);
	assert_eq!(selection_text(app.ui.document()), "first\n-\n- \u{b7} nested\n- last");
}

/// A table between paragraphs copies as tab-separated rows set apart by
/// blank lines.
#[test]
fn a_copied_table_is_set_apart_from_its_paragraphs() {
	let mut app = app("html,body{margin:0;font:16px/20px sans-serif}p{margin:0}");
	let body = app.ui.body();
	let before = para(&mut app, "intro");
	let table = el(&mut app, body, Tag::Table);
	let rows = [["a", "b", "c"], ["", "2", "3"], ["x", "", "z"]];
	let mut cells = Vec::new();
	for row in rows {
		let tr = el(&mut app, table, Tag::Tr);
		for text in row {
			let td = el(&mut app, tr, Tag::Td);
			if !text.is_empty() {
				app.ui.append_text(td, text);
			}
			cells.push(td);
		}
	}
	let two = el(&mut app, cells[4], Tag::P);
	app.ui.append_text(two, "more");
	let after = para(&mut app, "outro");
	drag(&mut app, before, after);
	assert_eq!(selection_text(app.ui.document()), "intro\n\na\tb\tc\n\t2 more\t3\nx\t\tz\n\noutro");
}

/// A selection spanning a typeset formula copies its TeX in place: inline
/// within its line, a block formula on a line of its own, set apart from
/// the paragraphs around it.
#[test]
fn a_copied_formula_is_its_source() {
	let mut app = app(
		"html,body{margin:0;font:16px/20px \
		 sans-serif}p{margin:0}.block{display:block}svg{width:20px;height:10px}",
	);
	let body = app.ui.body();
	let p = para(&mut app, "area ");
	let inline = el(&mut app, p, Tag::Svg);
	app.ui.set_copy_text(inline, Some("$\\pi r^2$".into()));
	app.ui.append_text(p, " here");
	let display = el(&mut app, body, Tag::Div);
	let block = el(&mut app, display, Tag::Svg);
	app.ui.add_class(block, "block");
	app.ui.set_copy_text(block, Some("$$e^{i\\pi}$$".into()));
	let after = para(&mut app, "done");
	drag(&mut app, p, after);
	assert_eq!(selection_text(app.ui.document()), "area $\\pi r^2$ here\n\n$$e^{i\\pi}$$\n\ndone");
}
