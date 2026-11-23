//! The hold menu: what a long press on the omp transcript opens on a phone
//! ([`crate::Env::phone`]).
//!
//! A finger held on a turn (a block whose chat part is `prompt` or `reply`),
//! a tool card or a code block lifts a preview of it over the
//! blurred chat with its actions under it, so the transcript itself shows no
//! buttons at rest. The press arrives as the engine's secondary press
//! ([`press`]); the menu is built from the document on the next sync
//! ([`sync`]):
//!
//! - a prompt: the turn's actions omp lists for a long press (`actions.hold`:
//!   Copy message, Edit & resend, Retry turn, Rewind to here…, Fork from here),
//!   else those of its hover toolbar (Copy message, Rewind…), then Select
//!   text…; its turn and time head the preview;
//! - a reply: likewise (Copy reply, Retry turn, Rewind to here…, Fork from
//!   here), Select text…, and the turn's usage line at its desktop size in the
//!   foot;
//! - a tool card: Copy command, Copy output, Open file, Open full screen
//!   ([`crate::page`]) and Expand or Collapse;
//! - a code block: Copy code and Open full screen;
//! - any other node with `actions.hold`: those entries, under its text.
//!
//! An entry's `detail` reads dim at its row's end (Edit & resend's "To
//! composer"). A tap on the scrim or a row closes it (a quick fade); a row
//! runs its action at once. The lift plays a medium haptic; a copy or Edit &
//! resend a light one, Retry turn a medium one, Fork from here a success,
//! any other row a selection tick. Edit & resend also unfolds the composer
//! over the keyboard ([`Output::Compose`]), where omp puts the prompt.
//!
//! DOM (in `layer`): `div.sf-hold > div.sf-hold-scrim + div.sf-hold-card >`
//! `(div.sf-hold-head, div.sf-hold-lift[.user|.mono], div.sf-hold-menu >`
//! `(button.sf-hold-row > i.ico + span.sf-hold-label + span.sf-hold-value)…`
//! `+ div.sf-hold-foot | div.sf-hold-text)`.

use stencil_term::{
	Document, Kind, Node,
	surface::part::{self, Chat},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, HasUi, InlineStyle, NodeId, PointerButton, Tag, Ui,
	css::{Length, Property},
};

use crate::{
	Haptic,
	kinds::{self, chips},
	page::{self, Content},
	props::Props,
	view::{self, Cx, Output, State},
};

/// Height of a menu row (px; `.sf-hold-row`).
const ROW: f32 = 46.0;
/// The preview's tallest (px; `.sf-hold-lift`).
const LIFT: f32 = 168.0;

/// A long press waiting for the document: the ids of the nodes under the
/// finger, innermost first, and the element it landed on.
pub struct Press {
	ids: Vec<String>,
	el:  NodeId,
}

/// The open menu.
pub struct Hold {
	root:    NodeId,
	choices: Vec<Choice>,
	card:    NodeId,
	text:    String,
	/// The view's state, for the page a row opens.
	rc:      std::rc::Weak<std::cell::RefCell<State>>,
}

/// What a row does.
#[derive(Clone)]
enum Choice {
	/// Runs the program's action `act` on node `id`, as a click on it does.
	Act { id: String, act: String },
	/// Puts the text on the clipboard.
	Copy(String),
	/// Opens the file or address.
	Open(String),
	/// Shows the file in the host's file browser.
	Files(String),
	/// Shows the content full screen.
	Page(Content),
	/// Folds or unfolds the tool card.
	Toggle(String),
	/// Shows the held text to select.
	Select,
}

/// A row of the menu being built.
struct Row {
	icon:   Icon,
	label:  String,
	value:  Option<String>,
	choice: Choice,
}

/// Listens on `main` for the long presses the menu answers (once, at mount).
pub fn listen<A: HasUi>(ui: &mut Ui<A>, rc: &std::rc::Rc<std::cell::RefCell<State>>, main: NodeId) {
	let rc = std::rc::Rc::clone(rc);
	ui.on(main, EventKind::PointerDown, move |app: &mut A, ev| {
		let Ok(mut st) = rc.try_borrow_mut() else {
			return;
		};
		press(&mut st, app.ui(), ev);
	});
}

/// A secondary press in `main` (a finger's long press) on the phone: takes it
/// for the menu, to open on the next sync, when it landed in a node that may
/// have one ([`holds`]); anywhere else it goes on to the host's menu.
fn press<A: 'static>(st: &mut State, ui: &Ui<A>, ev: &mut Event) {
	if !st.host.phone || ev.button != PointerButton::Secondary || st.chrome.hold.is_some() {
		return;
	}
	let main = st.regions[0];
	let mut ids = Vec::new();
	for n in ui.inclusive_ancestors(ev.target) {
		if n == main {
			break;
		}
		if let Some(id) = ui.attr(n, "data-id").and_then(|v| v.text()) {
			ids.push(id.into_owned());
		}
	}
	if !holds(st, &ids) {
		return;
	}
	ev.stop();
	st.chrome.press = Some(Press { ids, el: ev.target });
	st.dirty = true;
}

/// Opens the menu a [`press`] asked for, now that the document is at hand.
/// Returns whether the DOM changed.
pub fn sync<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let Some(press) = cx.st.chrome.press.take() else {
		return false;
	};
	if !cx.env.phone {
		return false;
	}
	let doc = cx.doc();
	let Some((target, lift, head, rows, foot)) = menu(cx, doc, &press) else {
		return false;
	};
	let Some(el) = cx.st.nodes.get(&target).map(|m| m.el) else {
		return false;
	};
	open(cx, el, &lift, head.as_deref(), rows, foot.as_deref());
	true
}

/// The held node's id, its preview, head, rows and foot.
type Menu = (String, Lift, Option<String>, Vec<Row>, Option<String>);

/// The preview: its text and how it reads.
struct Lift {
	text:  String,
	class: Option<&'static str>,
}

/// Whether a long press on the nodes `ids` (innermost first) is the hold
/// menu's: not when a command block (`block`: a lens's or a program's
/// output, whose menu is the host's) holds it before a markdown text or a
/// tool card does.
fn holds(st: &State, ids: &[String]) -> bool {
	for id in ids {
		let Some(m) = st.nodes.get(id) else {
			continue;
		};
		if matches!(m.kind, Kind::Md | Kind::Tool) {
			return true;
		}
		if matches!(m.kind, Kind::Block) {
			return false;
		}
	}
	!ids.is_empty()
}

fn menu<A: HasUi>(cx: &Cx<'_, A>, doc: &Document, press: &Press) -> Option<Menu> {
	for id in &press.ids {
		let Some(node) = doc.get(id) else {
			continue;
		};
		if node.kind() == Kind::Md
			&& let Some(m) = cx.st.nodes.get(id)
			&& let Some(CodeAt { lang, code, run }) = code_at(cx.ui, press.el, m.el)
		{
			let rows = vec![
				row(Icon::Copy, "Copy code", None, Choice::Copy(code.clone())),
				row(
					Icon::Open,
					"Open full screen",
					None,
					Choice::Page(Content::Code {
						title: String::new(),
						lang: lang.clone(),
						text: code.clone(),
						href: None,
						run,
					}),
				),
			];
			let lift = Lift { text: code, class: Some("mono") };
			let head = (!lang.is_empty()).then_some(lang);
			return Some((id.clone(), lift, head, rows, None));
		}
		if node.kind() == Kind::Tool {
			return Some(tool(cx, doc, node));
		}
		if let Some(chat @ (Chat::Prompt | Chat::Reply)) = part::chat(node) {
			return Some(turn(doc, node, chat == Chat::Prompt));
		}
		let rows = hold_rows(node);
		if !rows.is_empty() {
			let lift = Lift { text: view::copy_text(doc, node), class: None };
			return Some((id.clone(), lift, None, rows, None));
		}
	}
	None
}

/// The rows of `node`'s `actions.hold` entries: its choosable items, each
/// running its action on the node.
fn hold_rows(node: &Node) -> Vec<Row> {
	let entries = Props(node.props())
		.obj("actions")
		.map_or_default(|a| view::parse_menu(a.arr("hold")));
	entries
		.into_iter()
		.filter(view::MenuItem::choosable)
		.map(|item| Row {
			icon:   item
				.icon
				.as_deref()
				.and_then(crate::icons::named)
				.unwrap_or(Icon::ChevR),
			label:  item.label,
			value:  item.detail,
			choice: Choice::Act { id: node.id().to_owned(), act: item.act },
		})
		.collect()
}

/// A code block of a markdown text, as kit draws it.
struct CodeAt {
	/// Its language, or empty.
	lang: String,
	/// Its code.
	code: String,
	/// Its Run, when the chat can run it ([`kinds::run`]).
	run:  Option<NodeId>,
}

/// The code block (`div.code > div.code-head + pre`) that `el` is in,
/// inside markdown element `md`: a fence at the text's top level or in a
/// list item alike.
fn code_at<A: 'static>(ui: &Ui<A>, el: NodeId, md: NodeId) -> Option<CodeAt> {
	let card = ui
		.inclusive_ancestors(el)
		.take_while(|&n| n != md)
		.find(|&n| ui.has_class(n, "code"))?;
	let kids = ui.children(card);
	let head = kids
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "code-head"))?;
	let pre = kids
		.iter()
		.copied()
		.find(|&n| ui.node(n).tag() == Some(Tag::Pre))?;
	// The head's label says `text` for a fence without a language.
	let lang = ui
		.children(head)
		.first()
		.map(|&label| ui.text_content(label))
		.filter(|l| l != "text")
		.unwrap_or_default();
	let run = ui
		.children(head)
		.iter()
		.copied()
		.find(|&b| ui.has_class(b, "code-run"));
	Some(CodeAt { lang, code: ui.text_content(pre), run })
}

/// Markdown read as plain text for the preview: emphasis and code marks and
/// heading hashes dropped.
fn plain(md: &str) -> String {
	md.lines()
		.map(|l| {
			l.trim_start_matches('#')
				.trim_start()
				.replace("**", "")
				.replace('`', "")
		})
		.collect::<Vec<_>>()
		.join("\n")
}

fn row(icon: Icon, label: &str, value: Option<String>, choice: Choice) -> Row {
	Row { icon, label: label.to_owned(), value, choice }
}

/// A prompt's or reply's menu.
fn turn(doc: &Document, node: &Node, user: bool) -> Menu {
	let (n, of) = turn_number(doc, node);
	// The turn's own list for a long press, else (an omp before it) its
	// hover toolbar's icons.
	let mut rows = hold_rows(node);
	let toolbar = rows.is_empty();
	let mut time = None;
	let mut usage = None;
	let mut text = String::new();
	walk(doc, node, &mut |n| {
		let p = Props(n.props());
		let role = p.str("role").unwrap_or_default();
		if role == "omp.user.time" {
			time = Some(view::copy_text(doc, n));
		}
		if role == "omp.turn.usage" {
			usage = Some(
				view::copy_text(doc, n)
					.trim_start_matches(['·', ' '])
					.to_owned(),
			);
		}
		if matches!(role, "omp.user.tool" | "omp.turn.copy")
			&& let Some(act) = p.obj("actions").and_then(|a| a.str("click"))
		{
			if !toolbar {
				return false;
			}
			let label = match act {
				"copy-message" => "Copy message",
				"copy-answer" => "Copy reply",
				"rewind" => "Rewind…",
				_ => p.str("aria").or_else(|| p.str("title")).unwrap_or(act),
			};
			let icon = match act {
				"rewind" => Icon::Rewind,
				_ if act.starts_with("copy") => Icon::Copy,
				_ => Icon::ChevR,
			};
			rows.push(row(icon, label, None, Choice::Act {
				id:  n.id().to_owned(),
				act: act.to_owned(),
			}));
			return false;
		}
		if n.kind() == Kind::Md {
			if !text.is_empty() {
				text.push_str("\n\n");
			}
			text.push_str(n.text());
			return false;
		}
		// Into the toolbars too: their icons are the rows (above).
		true
	});
	rows.push(row(Icon::AlignJustify, "Select text…", None, Choice::Select));
	let mut head = format!("Turn {n} of {of}");
	if let Some(time) = time {
		head.push_str(" · ");
		head.push_str(time.trim());
	}
	let lift = Lift { text: plain(&text), class: user.then_some("user") };
	(node.id().to_owned(), lift, Some(head), rows, usage)
}

/// Which prompt `node` is (or answers), and how many there are.
fn turn_number(doc: &Document, node: &Node) -> (usize, usize) {
	let Some(main) = doc.get("main") else {
		return (0, 0);
	};
	let (mut n, mut of) = (0, 0);
	let mut seen = false;
	for block in doc.children(main) {
		if part::chat(block) == Some(Chat::Prompt) {
			of += 1;
			if !seen {
				n = of;
			}
		}
		if block.id() == node.id() {
			seen = true;
		}
	}
	(n.max(1), of.max(1))
}

/// A tool card's menu.
fn tool<A: HasUi>(cx: &Cx<'_, A>, doc: &Document, node: &Node) -> Menu {
	let p = Props(node.props());
	let command = p.str("command").map(str::to_owned).or_else(|| {
		(p.str("targetKind") == Some("command"))
			.then(|| p.str("target").map(str::to_owned))
			.flatten()
	});
	let href = p.str("href").map(str::to_owned);
	let target = p.str("target").unwrap_or_default().to_owned();
	let mut output = None;
	let mut content = None;
	walk(doc, node, &mut |n| {
		let role = Props(n.props()).str("role").unwrap_or_default();
		match n.kind() {
			Kind::Diff if content.is_none() => {
				let dp = Props(n.props());
				let hunks = match dp.get("hunks").and_then(serde_json::Value::as_array) {
					Some(values) => kinds::diff::from_hunks(values),
					None => kinds::diff::parse(n.text()).hunks,
				};
				content = Some(Content::Diff { title: target.clone(), hunks, href: href.clone() });
			},
			Kind::Code if !role.ends_with(".command") && content.is_none() => {
				content = Some(Content::Code {
					title: target.clone(),
					lang:  Props(n.props()).str("lang").unwrap_or_default().to_owned(),
					text:  n.text().to_owned(),
					href:  href.clone(),
					run:   None,
				});
			},
			Kind::Ansi if output.is_none() => output = Some(n.text().to_owned()),
			_ => {},
		}
		true
	});
	let mut rows = Vec::new();
	if let Some(cmd) = &command {
		rows.push(row(Icon::Copy, "Copy command", None, Choice::Copy(cmd.clone())));
	}
	if let Some(out) = &output {
		rows.push(row(Icon::Copy, "Copy output", None, Choice::Copy(out.clone())));
		if content.is_none() {
			content = Some(Content::Output {
				title: command.clone().unwrap_or_else(|| target.clone()),
				text:  out.clone(),
			});
		}
	}
	if let Some(href) = &href {
		rows.push(row(Icon::File, "Open file", None, Choice::Open(href.clone())));
		if href.starts_with("file://") || href.starts_with('/') {
			rows.push(row(Icon::Folder, "Show in Files", None, Choice::Files(href.clone())));
		}
	}
	if let Some(content) = content {
		rows.push(row(Icon::Open, "Open full screen", None, Choice::Page(content)));
	}
	if p.flag("collapsible") {
		let label = if cx.collapsed(node) {
			"Expand"
		} else {
			"Collapse"
		};
		rows.push(row(Icon::Chev, label, None, Choice::Toggle(node.id().to_owned())));
	}
	let title = p.str("title").unwrap_or_default();
	let lift = Lift {
		text:  format!("{title}  {}", command.as_deref().unwrap_or(&target)),
		class: Some("mono"),
	};
	(node.id().to_owned(), lift, None, rows, None)
}

/// The haptic a phone pairs with action `act` on `node`: an error card's
/// Retry a medium impact, its Copy error and Switch model a light one; a tap
/// picking a turn on omp's rewind page (`rewind-pick`) a selection tick.
pub fn feel(node: &Node, act: &str) -> Option<Haptic> {
	if act == "rewind-pick" {
		return Some(Haptic::Selection);
	}
	(Props(node.props()).str("role") == Some("omp.error.action")).then_some(if act == "retry" {
		Haptic::Medium
	} else {
		Haptic::Light
	})
}

/// Visits `node`'s descendants depth first; `f` returning false skips a
/// node's own children.
fn walk<'d>(doc: &'d Document, node: &'d Node, f: &mut impl FnMut(&'d Node) -> bool) {
	for child in doc.children(node) {
		if f(child) {
			walk(doc, child, f);
		}
	}
}

/// Draws the menu over the held element `held`.
fn open<A: HasUi>(
	cx: &mut Cx<'_, A>,
	held: NodeId,
	lift: &Lift,
	head: Option<&str>,
	rows: Vec<Row>,
	foot: Option<&str>,
) {
	let layer = cx.st.regions[2];
	let ui = &mut *cx.ui;
	let at = ui.rect(held);
	let pane = ui.rect(layer);
	let root = el(ui, layer, Tag::Div, "sf-hold");
	ui.set_attr(root, "role", "dialog".to_owned());
	ui.set_attr(root, "aria-label", "Actions".to_owned());
	let scrim = el(ui, root, Tag::Div, "sf-hold-scrim");
	let card = el(ui, root, Tag::Div, "sf-hold-card");
	if let Some(head) = head {
		let h = el(ui, card, Tag::Div, "sf-hold-head");
		ui.append_text(h, head);
	}
	let preview = el(ui, card, Tag::Div, "sf-hold-lift");
	if let Some(class) = lift.class {
		ui.add_class(preview, class);
	}
	ui.append_text(preview, lift.text.trim());
	let menu = el(ui, card, Tag::Div, "sf-hold-menu");
	ui.set_attr(menu, "role", "menu".to_owned());
	let n = rows.len();
	let mut choices = Vec::with_capacity(n);
	for (i, r) in rows.into_iter().enumerate() {
		let b = el(ui, menu, Tag::Button, "sf-hold-row");
		ui.add_class(b, "tp-press");
		ui.set_attr(b, "role", "menuitem".to_owned());
		chips::append_icon(ui, b, r.icon);
		let l = el(ui, b, Tag::Span, "sf-hold-label");
		ui.append_text(l, &r.label);
		if let Some(v) = &r.value {
			let v_el = el(ui, b, Tag::Span, "sf-hold-value");
			ui.append_text(v_el, v);
		}
		choices.push(r.choice);
		let rc = cx.rc.clone();
		ui.on(b, EventKind::Click, move |app: &mut A, ev| {
			let Ok(mut st) = rc.try_borrow_mut() else {
				return;
			};
			ev.stop();
			choose(&mut st, app.ui(), i);
		});
	}
	if let Some(foot) = foot.filter(|f| !f.is_empty()) {
		let f = el(ui, menu, Tag::Div, "sf-hold-foot");
		ui.append_text(f, foot);
	}
	// Where the held thing is, kept on the pane: lifted in place, the menu under
	// it.
	let rows_h = f32::from(u16::try_from(n).unwrap_or(u16::MAX)) * ROW;
	let tall = 24.0 + at.h.min(LIFT) + 16.0 + rows_h + foot.map_or(0.0, |_| 56.0);
	let top = (at.y - pane.y - 24.0).min(pane.h - tall - 12.0).max(12.0);
	ui.set_style(
		card,
		InlineStyle::new().with(Property::Top, Length::Px(top / cx.st.zoom.max(0.01))),
	);
	let rc = cx.rc.clone();
	ui.on(scrim, EventKind::Click, move |app: &mut A, ev| {
		let Ok(mut st) = rc.try_borrow_mut() else {
			return;
		};
		ev.stop();
		close(&mut st, app.ui());
	});
	cx.st.chrome.hold = Some(Hold {
		root,
		choices,
		card,
		text: lift.text.clone(),
		rc: std::rc::Rc::downgrade(cx.rc),
	});
	cx.st.out.push(Output::Haptic(Haptic::Medium));
}

fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let e = ui.create(tag);
	ui.add_class(e, class);
	ui.append(parent, e);
	e
}

/// Row `i` chosen.
fn choose<A: HasUi>(st: &mut State, ui: &mut Ui<A>, i: usize) {
	let Some(choice) = st
		.chrome
		.hold
		.as_ref()
		.and_then(|h| h.choices.get(i).cloned())
	else {
		return;
	};
	match choice {
		Choice::Act { id, act } => {
			view::commit_composition(st, ui);
			view::queue_act(st, &id, None, &act, stencil_ui::Modifiers::default());
			let feel = match act.as_str() {
				"edit-turn" => Haptic::Light,
				"retry-turn" => Haptic::Medium,
				"fork-turn" => Haptic::Success,
				_ if act.starts_with("copy") => Haptic::Light,
				_ => Haptic::Selection,
			};
			st.out.push(Output::Haptic(feel));
			// Edit & resend: the prompt comes back in the composer, typed into.
			if act == "edit-turn" {
				st.out.push(Output::Compose);
			}
		},
		Choice::Copy(text) => {
			st.out.push(Output::Copy { text, node: None });
			st.out.push(Output::Haptic(Haptic::Light));
		},
		Choice::Open(target) => st
			.out
			.push(Output::Open { target, mods: stencil_ui::Modifiers::default() }),
		Choice::Files(path) => st.out.push(Output::ShowInFiles(path)),
		Choice::Toggle(id) => {
			st.toggle(ui, &id);
			st.out.push(Output::Haptic(Haptic::Selection));
		},
		Choice::Page(content) => {
			let Some(rc) = st.chrome.hold.as_ref().map(|h| h.rc.clone()) else {
				return;
			};
			close(st, ui);
			page::open(&rc, st, ui, content);
			return;
		},
		Choice::Select => {
			select(st, ui);
			return;
		},
	}
	close(st, ui);
}

/// Select text…: the menu gives way to the held text, selectable.
fn select<A: 'static>(st: &mut State, ui: &mut Ui<A>) {
	let Some(hold) = &st.chrome.hold else {
		return;
	};
	ui.clear_children(hold.card);
	let t = el(ui, hold.card, Tag::Div, "sf-hold-text");
	ui.append_text(t, hold.text.trim());
	st.dirty = true;
}

/// Closes the menu with its exit fade.
pub fn close<A: 'static>(st: &mut State, ui: &mut Ui<A>) -> bool {
	let Some(hold) = st.chrome.hold.take() else {
		return false;
	};
	ui.remove(hold.root);
	st.dirty = true;
	true
}
