//! Native shell visualization (`shell`).
//!
//! The host computes `ShellVizPresentation` once;
//! this renderer only draws its semantic rows, structure, and attributed
//! output. Controls emit `action {id: shell_id, act: "shell-viz", value}`.
//! Selection, expansion and UTF-16 source crosslinks respond locally before the
//! next frame.
//!
//! In a transcript the node is the command segment of omp's run box: it draws
//! no frame, fill or output of its own (the box's output segment and foot
//! follow it). Its only chrome is a Raw/Pseudo switch and an options menu
//! (layers, split, inspect) at the first line's right edge. With the
//! `inspector` prop it also mounts replay controls, the replay message and the
//! output retained up to the replay cursor.
//!
//! `preview: {lines}` clamps the command like a `code` command's preview: the
//! panes clip to that many drawn lines under a "N more lines" button (which
//! opens a folded parent disclosure, else expands in place, then offers
//! "Show less"); an open disclosure and the inspector show every line.
//!
//! DOM: `div.sf-shell[data-view] > [div.sf-shell-main > [div.sf-shell-toolbar >
//! [button.sf-shell-view-toggle, div.sf-shell-menu >
//! [button.sf-shell-menu-trigger, div.sf-menu-pop]], div.sf-shell-panes >
//! [div.sf-shell-original?, div.sf-shell-visual] > div.sf-shell-row*],
//! button.sf-shell-more, div.sf-shell-details,
//! (inspector) div.sf-shell-replay, div.sf-shell-message,
//! div.sf-shell-output]`, each row `div.sf-shell-row > [span.sf-shell-g,
//! span.sf-shell-effects, span.sf-shell-line > [span.sf-shell-t,
//! span.sf-shell-annotations], span.sf-shell-m, span.sf-shell-tools-gap?]`.

use std::{cell::RefCell, fmt::Write as _, rc::Rc};

use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_textbuf::segment;
use stencil_ui::{EventKind, HasUi, Key, NodeId, Tag, Ui, css::Length};

use super::{chips, layout, menu};
use crate::{
	props::Props,
	text,
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// Presentation layers the options menu toggles, with their labels.
const LAYERS: [(&str, &str); 5] = [
	("color", "Color"),
	("inline", "Inline vars"),
	("idioms", "Idioms"),
	("effects", "Effects"),
	("unwrap", "Unwrap"),
];

/// Replay controls the inspector offers, with their labels.
const REPLAY: [(&str, &str); 9] = [
	("Play", "play"),
	("Pause", "pause"),
	("Step", "step"),
	("Reset", "reset"),
	("Live", "live"),
	("½×", "speed:0.5"),
	("1×", "speed:1"),
	("2×", "speed:2"),
	("4×", "speed:4"),
];

/// Width the options menu opens at; it hangs from the trigger's right edge.
const MENU_WIDTH: f32 = 200.0;

#[derive(Clone)]
struct Reference {
	node:  Option<String>,
	range: Option<(u64, u64)>,
}

impl Reference {
	fn read(v: &Value) -> Self {
		Self {
			node:  v["node"].as_str().map(str::to_owned),
			range: v["range"]
				.as_array()
				.and_then(|r| Some((r.first()?.as_u64()?, r.get(1)?.as_u64()?))),
		}
	}

	fn matches(&self, other: &Self) -> bool {
		self.node.is_some() && self.node == other.node
			|| matches!((self.range, other.range), (Some((a, b)), Some((c, d))) if a < d && c < b)
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::{Reference, note_value};

	#[test]
	fn native_identity_keeps_unit_and_source_distinct() {
		let reference = Reference::read(&json!({"node": "2:3:12"}));
		assert!(reference.matches(&Reference::read(&json!({"node": "2:3:12"}))));
		assert!(!reference.matches(&Reference::read(&json!({"node": "1:3:12"}))));
		assert!(!reference.matches(&Reference::read(&json!({"node": "2:0:12"}))));
		assert!(Reference::read(&json!({"node": 12})).node.is_none());
	}

	#[test]
	fn source_crosslinks_still_use_overlapping_utf16_ranges() {
		let source = Reference::read(&json!({"range": [4, 12]}));
		assert!(source.matches(&Reference::read(&json!({"node": "2:3:12", "range": [8, 16]}))));
		assert!(!source.matches(&Reference::read(&json!({"range": [12, 16]}))));
	}

	#[test]
	fn note_values_cut_to_sixteen_cells_with_the_ellipsis_inside() {
		assert_eq!(note_value(""), "\"\"");
		assert_eq!(note_value("a\nb"), "a↵b");
		assert_eq!(note_value("0123456789abcdef"), "0123456789abcdef", "exactly 16 stays whole");
		assert_eq!(note_value("0123456789abcdefg"), "0123456789abcde…");
		// Wide characters take two cells: seven fit beside the ellipsis, an
		// eighth would not.
		assert_eq!(note_value("界".repeat(9).as_str()), format!("{}…", "界".repeat(7)));
		assert_eq!(note_value("界".repeat(8).as_str()), "界".repeat(8), "exactly 16 cells");
	}
}

struct Link {
	el:        NodeId,
	owner:     NodeId,
	reference: Reference,
	original:  bool,
}

#[derive(Default)]
struct Local {
	links:         Vec<Link>,
	selected:      Option<Reference>,
	hover:         Option<Reference>,
	hovered:       Vec<(NodeId, Reference, bool)>,
	raw:           bool,
	details:       Option<NodeId>,
	length:        u64,
	cursor:        u64,
	active_trails: Vec<NodeId>,
}

struct ExecutionAnchor {
	seq: u64,
	at:  f64,
}

#[derive(Default)]
struct Trails {
	anchors:       FxHashMap<String, ExecutionAnchor>,
	now:           f64,
	clock_ns:      f64,
	allow_new:     bool,
	reduced:       bool,
	root:          Option<NodeId>,
	epoch:         Option<u64>,
	replay:        bool,
	cursor:        usize,
	had_snapshot:  bool,
	was_executing: bool,
}

/// The inspector-only parts, mounted while the `inspector` prop is set.
struct Inspector {
	replay:  NodeId,
	seek:    NodeId,
	message: NodeId,
	output:  NodeId,
}

#[derive(Default)]
struct Shell {
	local:        Rc<RefCell<Local>>,
	toolbar:      Option<NodeId>,
	view_toggle:  Option<NodeId>,
	menu:         Option<NodeId>,
	menu_trigger: Option<NodeId>,
	menu_pop:     Option<NodeId>,
	/// What the drawn menu's marks show: view, split and layers.
	menu_shape:   Value,
	body:         Option<NodeId>,
	inspector:    Option<Inspector>,
	/// Inspector replay buttons and their action values.
	buttons:      Vec<(NodeId, String)>,
	rows:         FxHashMap<String, (NodeId, Value)>,
	markers:      Vec<(NodeId, NodeId)>,
	trails:       Trails,
	shape:        Value,
	selection:    Option<String>,
	/// The first visual row's trailing spacer: the switch and menu's room,
	/// a flex item so the row's code, notes and meta all stop before them.
	tools_gap:    Option<NodeId>,
	/// The preview's "N more lines" / "Show less" button.
	more:         Option<NodeId>,
	/// Drawn lines the command shows while folded (`preview.lines`); never
	/// in the inspector.
	preview:      Option<usize>,
	/// The user expanded the clamped preview.
	expanded:     bool,
	/// The folded disclosure the preview button opens instead (last fit).
	fold:         Option<String>,
	/// What the preview button says: lines hidden, `Some(0)` Show less,
	/// `None` hidden.
	note:         Option<usize>,
}

fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let child = ui.create(tag);
	for class in class.split_whitespace() {
		ui.add_class(child, class);
	}
	ui.append(parent, child);
	child
}

fn label<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str, value: &str) -> NodeId {
	let child = el(ui, parent, Tag::Div, class);
	ui.set_text(child, value);
	child
}

fn action(st: &mut State, id: &str, value: &str) {
	st.event(json!({"ev": "action", "id": id, "act": "shell-viz", "value": value}));
	st.dirty = true;
}

fn crosslink<A: 'static>(ui: &mut Ui<A>, local: &Local) {
	for link in &local.links {
		let selected = ui.has_class(link.el, "sf-shell-node-select")
			&& local
				.selected
				.as_ref()
				.is_some_and(|r| r.matches(&link.reference));
		ui.toggle_class(link.el, "selected", selected);
		let opposite = local
			.hovered
			.last()
			.is_some_and(|(_, _, original)| *original != link.original);
		ui.toggle_class(
			link.el,
			"linked",
			opposite
				&& local
					.hover
					.as_ref()
					.is_some_and(|r| r.matches(&link.reference)),
		);
	}
}

fn select<A: 'static>(
	st: &mut State,
	ui: &mut Ui<A>,
	local: &Rc<RefCell<Local>>,
	reference: Reference,
	detail: &str,
	id: &str,
	expand: bool,
) {
	let mut l = local.borrow_mut();
	l.selected = Some(reference.clone());
	crosslink(ui, &l);
	if let Some(details) = l.details {
		ui.set_text(details, detail);
		ui.toggle_class(details, "open", !detail.is_empty());
	}
	if let Some(node) = &reference.node {
		action(st, id, &format!("select:{node}"));
		if expand {
			action(st, id, &format!("expand:{node}"));
		}
	}
	st.refit.push(String::from("main"));
	st.dirty = true;
}

fn link<A: HasUi>(
	cx: &mut Cx<'_, A>,
	element: NodeId,
	owner: NodeId,
	reference: Reference,
	local: &Rc<RefCell<Local>>,
	id: &str,
	mut detail: String,
	activation: Option<bool>,
) {
	if reference.node.is_none() && reference.range.is_none() && detail.is_empty() {
		return;
	}
	if activation.is_some() {
		if !detail.is_empty() {
			detail.push('\n');
		}
		if let Some(node) = &reference.node {
			let _ = write!(detail, "AST node {node}");
		}
		if let Some((lo, hi)) = reference.range {
			if reference.node.is_some() {
				detail.push_str(" · ");
			}
			let _ = write!(detail, "Source UTF-16 [{lo}, {hi})");
		}
	}
	for kind in
		[EventKind::PointerEnter, EventKind::PointerLeave, EventKind::Click, EventKind::KeyDown]
	{
		cx.ui.off(element, kind);
	}
	let original = cx
		.ui
		.node(owner)
		.attr("data-row".into())
		.and_then(|value| value.text())
		.is_some_and(|key| key.starts_with("original/"));
	local.borrow_mut().links.push(Link {
		el: element,
		owner,
		reference: reference.clone(),
		original,
	});
	if activation.is_some() {
		cx.ui.set_attr(element, "tabindex", "0");
		cx.ui.set_attr(element, "role", "button");
	} else {
		cx.ui.remove_attr(element, "tabindex");
		cx.ui.remove_attr(element, "role");
	}
	if let Some(node) = &reference.node {
		cx.ui.set_attr(element, "data-node", node.to_string());
	}
	if let Some((lo, hi)) = reference.range {
		cx.ui.set_attr(element, "data-range", format!("{lo}:{hi}"));
	}
	if activation.is_some() && !detail.is_empty() {
		cx.ui.set_attr(element, "title", detail.clone());
	} else {
		cx.ui.remove_attr(element, "title");
	}
	let l = Rc::clone(local);
	let hover_reference = reference.clone();
	cx.on(element, EventKind::PointerEnter, move |_: &mut State, ui, _| {
		let mut l = l.borrow_mut();
		l.hovered.retain(|(el, ..)| *el != element);
		l.hovered.push((element, hover_reference.clone(), original));
		l.hover = Some(hover_reference.clone());
		crosslink(ui, &l);
	});
	let l = Rc::clone(local);
	cx.on(element, EventKind::PointerLeave, move |_: &mut State, ui, _| {
		let mut l = l.borrow_mut();
		l.hovered.retain(|(el, ..)| *el != element);
		l.hover = l.hovered.last().map(|(_, reference, _)| reference.clone());
		crosslink(ui, &l);
	});
	let Some(expand) = activation else {
		return;
	};
	let (l, key, text) = (Rc::clone(local), id.to_owned(), detail.clone());
	let click_reference = reference.clone();
	cx.on(element, EventKind::Click, move |st: &mut State, ui, ev| {
		if crate::view::click_selected(ui) {
			return;
		}
		ev.stop();
		select(st, ui, &l, click_reference.clone(), &text, &key, expand);
	});
	let (l, key) = (Rc::clone(local), id.to_owned());
	cx.on(element, EventKind::KeyDown, move |st: &mut State, ui, ev| {
		if matches!(ev.key, Some(Key::Enter | Key::Space)) {
			ev.prevent();
			ev.stop();
			select(st, ui, &l, reference.clone(), &detail, &key, expand);
		}
	});
}

/// One inspector replay button routing `value`.
fn control<A: HasUi>(
	cx: &mut Cx<'_, A>,
	parent: NodeId,
	id: &str,
	text: &str,
	value: &str,
	buttons: &mut Vec<(NodeId, String)>,
) {
	let button = el(cx.ui, parent, Tag::Button, "sf-shell-control");
	cx.ui.set_text(button, text);
	cx.ui.set_attr(button, "type", "button");
	cx.ui.set_attr(button, "data-value", value.to_owned());
	let (id, value) = (id.to_owned(), value.to_owned());
	buttons.push((button, value.clone()));
	cx.on(button, EventKind::Click, move |st: &mut State, ui, ev| {
		ev.stop();
		if ui.has_class(button, "disabled") || !st.listens {
			return;
		}
		action(st, &id, &value);
	});
}

/// Labels the Raw/Pseudo switch with the view it shows.
fn view_label<A: 'static>(ui: &mut Ui<A>, toggle: NodeId, raw: bool) {
	ui.set_text(toggle, if raw { "Raw" } else { "Pseudo" });
	ui.set_attr(toggle, "aria-pressed", if raw { "true" } else { "false" });
	ui.set_attr(
		toggle,
		"aria-label",
		if raw {
			"View: Raw; switch to Pseudo"
		} else {
			"View: Pseudo; switch to Raw"
		},
	);
	ui.set_attr(
		toggle,
		"title",
		if raw {
			"Switch to Pseudo"
		} else {
			"Switch to Raw"
		},
	);
}

/// Opens or closes the options menu `menu` of trigger `trigger`.
fn show_menu<A: 'static>(ui: &mut Ui<A>, menu: NodeId, trigger: NodeId, open: bool) {
	ui.toggle_class(menu, "open", open);
	ui.set_attr(trigger, "aria-expanded", if open { "true" } else { "false" });
}

fn mount<A: HasUi>(cx: &mut Cx<'_, A>, root: NodeId, shell: &mut Shell, id: &str) {
	cx.ui.set_attr(root, "role", "group");
	cx.ui.set_attr(root, "aria-label", "Shell visualization");
	let main = el(cx.ui, root, Tag::Div, "sf-shell-main");
	let toolbar = el(cx.ui, main, Tag::Div, "sf-shell-toolbar");
	let toggle = el(cx.ui, toolbar, Tag::Button, "sf-shell-view-toggle");
	cx.ui.set_attr(toggle, "type", "button");
	let local = Rc::clone(&shell.local);
	let key = id.to_owned();
	cx.on(toggle, EventKind::Click, move |st: &mut State, ui, ev| {
		ev.stop();
		if !st.listens {
			return;
		}
		let raw = !local.borrow().raw;
		local.borrow_mut().raw = raw;
		view_label(ui, toggle, raw);
		action(st, &key, if raw { "view:raw" } else { "view:pseudo" });
	});
	shell.view_toggle = Some(toggle);
	let menu = el(cx.ui, toolbar, Tag::Div, "sf-shell-menu");
	let trigger = el(cx.ui, menu, Tag::Button, "sf-shell-menu-trigger");
	chips::append_icon(cx.ui, trigger, Icon::AlignJustify);
	cx.ui.set_attr(trigger, "type", "button");
	cx.ui
		.set_attr(trigger, "aria-label", "Visualization options");
	cx.ui
		.set_attr(trigger, "title", "Layers, split and inspector");
	cx.ui.set_attr(trigger, "aria-haspopup", "menu");
	cx.ui.set_attr(trigger, "aria-expanded", "false");
	let rc = Rc::clone(cx.rc);
	cx.on(trigger, EventKind::Click, move |st: &mut State, ui, ev| {
		ev.stop();
		let open = !ui.has_class(menu, "open");
		show_menu(ui, menu, trigger, open);
		st.dirty = true;
		if !open {
			return;
		}
		// Fixed, so the run box's clip never cuts the menu off.
		let anchor = ui.rect(trigger);
		ui.style(menu)
			.var("--sv-menu-x", &format!("{}px", (anchor.x + anchor.w - MENU_WIDTH).max(4.0)));
		ui.style(menu)
			.var("--sv-menu-y", &format!("{}px", anchor.y + anchor.h + 4.0));
		let rc = Rc::clone(&rc);
		ui.light_dismiss(menu, Some(trigger), move |app: &mut A| {
			let ui = app.ui();
			if !ui.contains(menu) || !ui.has_class(menu, "open") {
				return;
			}
			show_menu(ui, menu, trigger, false);
			if let Ok(mut st) = rc.try_borrow_mut() {
				st.dirty = true;
			}
		});
	});
	cx.on(menu, EventKind::KeyDown, move |st: &mut State, ui, ev| {
		if ev.key == Some(Key::Escape) && ui.has_class(menu, "open") {
			show_menu(ui, menu, trigger, false);
			ui.focus(trigger);
			ev.prevent();
			ev.stop();
			st.dirty = true;
		}
	});
	shell.toolbar = Some(toolbar);
	shell.menu = Some(menu);
	shell.menu_trigger = Some(trigger);
	shell.body = Some(el(cx.ui, main, Tag::Div, "sf-shell-panes"));
	// Outside `main`, so the clamp never clips it or the first line's controls.
	let more = el(cx.ui, root, Tag::Button, "sf-shell-more sf-code-more sf-hidden");
	cx.ui.set_attr(more, "type", "button");
	hook_more(cx, id, more);
	shell.more = Some(more);
	let details = el(cx.ui, root, Tag::Div, "sf-shell-details");
	cx.ui.set_attr(details, "aria-live", "polite");
	shell.local.borrow_mut().details = Some(details);
}

/// Hooks the preview button of shell node `id`: inside a folded disclosure
/// it opens that (the command stays clamped there), else it expands or
/// folds the command, as a `code` block's preview button does.
fn hook_more<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, more: NodeId) {
	let key = id.to_owned();
	cx.on(more, EventKind::Click, move |st: &mut State, ui, ev| {
		ev.stop();
		let Some(m) = st.nodes.get_mut(&key) else {
			return;
		};
		let s = m.state::<Shell>();
		if let Some(fold) = s.fold.clone() {
			st.toggle(ui, &fold);
			return;
		}
		s.expanded = !s.expanded;
		st.refit.push(key.clone());
		st.dirty = true;
	});
}

/// Draws the preview button: `Some(0)` offers to fold again, `None` hides it.
fn more_note<A: 'static>(ui: &mut Ui<A>, more: NodeId, note: Option<usize>) {
	ui.clear_children(more);
	let Some(hidden) = note else {
		ui.add_class(more, "sf-hidden");
		return;
	};
	ui.remove_class(more, "sf-hidden");
	let (label, title) = match hidden {
		0 => (String::from("Show less"), "Show fewer lines"),
		1 => (String::from("1 more line"), "Show all lines"),
		n => (format!("{n} more lines"), "Show all lines"),
	};
	ui.append_text(more, &label);
	let chev = chips::append_icon(ui, more, Icon::Chev);
	ui.add_class(chev, "chev");
	ui.toggle_class(more, "open", hidden == 0);
	ui.set_attr(more, "title", title);
	ui.set_attr(more, "aria-expanded", if hidden == 0 { "true" } else { "false" });
}

/// Clamps the command to its preview's drawn lines.
///
/// A wrapped line counts as many. The clamp holds while the disclosure is
/// folded or until the user expands it; an open disclosure, or the
/// inspector, shows every line. Only the panes clip: the switch and menu
/// stay on the first line.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let opened = cx.opened(node);
	let fold = cx.folded(node);
	let line = cx.st.line;
	let el = m.el;
	let s = m.state::<Shell>();
	let (Some(body), Some(more)) = (s.body, s.more) else {
		return;
	};
	s.fold = fold;
	// The panes' content keeps its natural height under the clamp.
	let natural = layout::content_height(cx.ui, body);
	let preview = s.preview.filter(|_| !opened).and_then(|n| {
		#[expect(clippy::cast_precision_loss, reason = "a small line count")]
		let px = n as f32 * line;
		layout::clamp_state(natural, px, line).map(|hidden| (px, hidden))
	});
	// Inside a folded disclosure the button opens it: the command stays clamped.
	let shut = preview.filter(|_| !s.expanded || s.fold.is_some());
	cx.ui.toggle_class(el, "clamped", shut.is_some());
	if let Some((px, _)) = shut {
		cx.ui
			.style(body)
			.var("--sf-clamp", Length::Px(cx.st.css(px)));
	}
	let note = preview.map(|(_, hidden)| if shut.is_some() { hidden } else { 0 });
	if note != s.note {
		s.note = note;
		more_note(cx.ui, more, note);
	}
}

/// Draws the options menu's rows for the current view, split and layers.
fn draw_menu<A: HasUi>(
	cx: &mut Cx<'_, A>,
	shell: &mut Shell,
	id: &str,
	raw: bool,
	split: bool,
	layers: Option<Props<'_>>,
) {
	let (Some(anchor), Some(trigger)) = (shell.menu, shell.menu_trigger) else {
		return;
	};
	let on: Vec<bool> = LAYERS
		.iter()
		.map(|(layer, _)| layers.is_some_and(|l| l.flag(layer)))
		.collect();
	let shape = json!([raw, split, &on]);
	if shell.menu_shape == shape {
		return;
	}
	shell.menu_shape = shape;
	if let Some(pop) = shell.menu_pop.take()
		&& cx.ui.contains(pop)
	{
		cx.ui.remove(pop);
	}
	let mut entries = vec![json!({"header": "Layers"})];
	for ((layer, name), checked) in LAYERS.iter().zip(on) {
		entries.push(json!({"id": format!("layer:{layer}"), "label": name, "checked": checked}));
	}
	entries.push(json!("-"));
	let mut split_row = json!({"id": "split", "label": "Split", "checked": split});
	if raw {
		split_row["disabled"] = json!("Raw is always a single exact-source pane");
	}
	entries.push(split_row);
	entries.push(json!({"id": "inspect", "label": "Inspect"}));
	let key = id.to_owned();
	let pick: menu::Pick<A> = Rc::new(move |st: &mut State, ui: &mut Ui<A>, act: &str, _| {
		show_menu(ui, anchor, trigger, false);
		action(st, &key, act);
	});
	let opts = menu::Opts { variant: menu::Variant::Dense, end: true, ..menu::Opts::default() };
	shell.menu_pop = Some(menu::open(cx, anchor, &menu::items(&entries), opts, pick));
}

/// Mounts the inspector's replay controls, replay message and output.
fn mount_inspector<A: HasUi>(
	cx: &mut Cx<'_, A>,
	root: NodeId,
	shell: &mut Shell,
	id: &str,
) -> Inspector {
	let replay = el(cx.ui, root, Tag::Div, "sf-shell-replay");
	let replay_buttons = el(cx.ui, replay, Tag::Div, "sf-shell-controls");
	for (name, value) in REPLAY {
		control(cx, replay_buttons, id, name, value, &mut shell.buttons);
	}
	let seek = el(cx.ui, replay, Tag::Div, "sf-shell-seek");
	cx.ui.set_attr(seek, "role", "slider");
	cx.ui.set_attr(seek, "tabindex", "0");
	cx.ui.set_attr(
		seek,
		"aria-label",
		"Replay position; arrows step, Home resets, End returns live",
	);
	let (local, key) = (Rc::clone(&shell.local), id.to_owned());
	cx.on(seek, EventKind::Click, move |st: &mut State, ui, ev| {
		let l = local.borrow();
		if l.length == 0 {
			return;
		}
		let rect = ui.rect(seek);
		let fraction = f64::from((ev.x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
		let cursor = (fraction * f64::from(u32::try_from(l.length).unwrap_or(u32::MAX))).round();
		action(st, &key, &format!("seek:{cursor:.0}"));
	});
	let (local, key) = (Rc::clone(&shell.local), id.to_owned());
	cx.on(seek, EventKind::KeyDown, move |st: &mut State, _, ev| {
		let l = local.borrow();
		if l.length == 0 {
			return;
		}
		let value = match ev.key {
			Some(Key::Left) => format!("seek:{}", l.cursor.saturating_sub(1)),
			Some(Key::Right) => format!("seek:{}", (l.cursor + 1).min(l.length)),
			Some(Key::Home) => String::from("reset"),
			Some(Key::End) => String::from("live"),
			_ => return,
		};
		ev.prevent();
		ev.stop();
		action(st, &key, &value);
	});
	let message = el(cx.ui, root, Tag::Div, "sf-shell-message");
	let output = el(cx.ui, root, Tag::Div, "sf-shell-output");
	cx.ui
		.set_attr(output, "aria-label", "Visible output at replay cursor");
	Inspector { replay, seek, message, output }
}

fn execution_node<'a>(segment: &'a Value, row: &'a Value) -> Option<&'a str> {
	segment["executionNode"]
		.as_str()
		.or_else(|| segment["node"].as_str())
		.or_else(|| row["node"].as_str())
}

/// Completion identity is independent of a rendered span: recreated spans
/// resume the same exact 500ms decay rather than starting it again.
fn execution_trail<A: HasUi>(
	cx: &mut Cx<'_, A>,
	span: NodeId,
	segment: &Value,
	row: &Value,
	trails: &mut Trails,
	local: &Rc<RefCell<Local>>,
) {
	let inherit = segment["node"].is_null() || execution_node(segment, row) == row["node"].as_str();
	if trails.reduced
		|| segment["active"]
			.as_bool()
			.unwrap_or_else(|| inherit && row["active"].as_bool().unwrap_or(false))
	{
		return;
	}
	let node = execution_node(segment, row);
	let seq = segment["executionSeq"]
		.as_u64()
		.or_else(|| inherit.then(|| row["executionSeq"].as_u64()).flatten());
	let end = segment["executedAtNs"]
		.as_f64()
		.or_else(|| inherit.then(|| row["executedAtNs"].as_f64()).flatten());
	let (Some(node), Some(seq), Some(end), Some(root)) = (node, seq, end, trails.root) else {
		return;
	};
	let journal_age = ((trails.clock_ns - end) / 1e6).max(0.0);
	let entry = trails
		.anchors
		.entry(node.to_owned())
		.or_insert_with(|| ExecutionAnchor {
			seq,
			at: trails.now - journal_age - if trails.allow_new { 0.0 } else { 500.0 },
		});
	if entry.seq != seq {
		*entry = ExecutionAnchor {
			seq,
			at: trails.now - journal_age - if trails.allow_new { 0.0 } else { 500.0 },
		};
	}
	let age = (trails.now - entry.at).max(0.0);
	if age >= 500.0 {
		return;
	}
	cx.ui.add_class(span, "sf-shell-trail");
	cx.ui
		.style(span)
		.var("--sv-trail-delay", &format!("-{age:.3}ms"));
	local.borrow_mut().active_trails.push(span);
	for kind in [EventKind::AnimationEnd, EventKind::AnimationCancel] {
		let local = Rc::clone(local);
		cx.on(span, kind, move |st: &mut State, ui, ev| {
			if ev.target != span {
				return;
			}
			ui.remove_class(span, "sf-shell-trail");
			let mut local = local.borrow_mut();
			local
				.active_trails
				.retain(|el| *el != span && ui.contains(*el));
			ui.toggle_class(root, "sv-trailing", !local.active_trails.is_empty());
			st.dirty = true;
		});
	}
}

fn segments<A: HasUi>(
	cx: &mut Cx<'_, A>,
	parent: NodeId,
	owner: NodeId,
	values: &[Value],
	local: &Rc<RefCell<Local>>,
	id: &str,
	row: &Value,
	trails: &mut Trails,
) {
	let mut failed = Vec::new();
	let last_text = values.iter().rposition(|segment| {
		segment["text"]
			.as_str()
			.is_some_and(|text| !text.is_empty())
	});
	for (index, segment) in values.iter().enumerate() {
		let node = execution_node(segment, row);
		if segment["state"] == "fail" && !node.is_some_and(|node| failed.contains(&node)) {
			let glyph = el(cx.ui, parent, Tag::Span, "sf-shell-part-g");
			cx.ui.set_text(glyph, "×");
			cx.ui
				.set_attr(glyph, "title", "Failed executable part; inspect for exit status");
			if let Some(node) = node {
				failed.push(node);
			}
		}
		let span = el(cx.ui, parent, Tag::Span, "sf-shell-segment");
		let text = segment["text"].as_str().unwrap_or_default();
		let text = if row.is_object() && Some(index) == last_text {
			text
				.strip_suffix('\n')
				.map_or(text, |text| text.strip_suffix('\r').unwrap_or(text))
		} else {
			text
		};
		cx.ui.set_text(span, text);
		execution_trail(cx, span, segment, row, trails, local);
		for style in segment["style"]
			.as_str()
			.unwrap_or_default()
			.split_whitespace()
		{
			let token = match style {
				"cmd" | "fn" => "tk-function",
				"flag" => "tk-operator",
				"path" | "str" => "tk-string",
				"var" => "tk-variable",
				"subst" | "kw" => "tk-keyword",
				"op" | "redir" => "tk-operator",
				"num" => "tk-number",
				"comment" => "tk-comment",
				_ => "",
			};
			if !token.is_empty() {
				cx.ui.add_class(span, token);
			}
			if matches!(style, "chip" | "badge" | "secret") {
				cx.ui.add_class(span, &format!("sv-{style}"));
			}
		}
		cx.ui
			.toggle_class(span, "active", segment["active"].as_bool().unwrap_or(false));
		cx.ui
			.toggle_class(span, "st-skipped", segment["state"] == "skipped");
		if let Some(lang) = segment["language"].as_str() {
			cx.ui.set_attr(span, "data-language", lang.to_owned());
		}
		let expanded = segment["expanded"].as_str();
		let detail = expanded
			.or_else(|| segment["tip"].as_str())
			.or_else(|| row["detail"].as_str())
			.unwrap_or_default();
		let mut reference = Reference::read(segment);
		let row_reference = Reference::read(row);
		if reference.node.is_none() {
			reference.node = row_reference.node.clone();
		}
		if reference.range.is_none() && reference.node == row_reference.node {
			reference.range = row_reference.range;
		}
		let chip = segment["style"].as_str().is_some_and(|style| {
			style
				.split_whitespace()
				.any(|token| matches!(token, "chip" | "badge"))
		});
		let activation = if chip && expanded.is_some() {
			Some(true)
		} else if chip && segment["tip"].is_string() {
			Some(false)
		} else {
			None
		};
		link(
			cx,
			span,
			owner,
			reference,
			local,
			id,
			if activation.is_some() {
				detail.to_owned()
			} else {
				String::new()
			},
			activation,
		);
	}
}

fn draw_row<A: HasUi>(
	cx: &mut Cx<'_, A>,
	parent: NodeId,
	value: &Value,
	shell: &mut Shell,
	id: &str,
	prefix: &str,
) {
	let key = format!("{prefix}/{}", value["id"].as_str().unwrap_or_default());
	let row = if let Some((row, old)) = shell.rows.get(&key) {
		if old == value {
			return;
		}
		let row = *row;
		cx.ui.clear_children(row);
		shell
			.local
			.borrow_mut()
			.links
			.retain(|link| link.owner != row);
		row
	} else {
		el(cx.ui, parent, Tag::Div, "sf-shell-row")
	};
	cx.ui.set_attr(row, "data-row", key.clone());
	let role = value["role"].as_str().unwrap_or("stmt");
	for r in ["stmt", "head", "mid", "tail", "raw", "context", "document"] {
		cx.ui.toggle_class(row, r, r == role);
	}
	let state = value["state"].as_str().unwrap_or("pending");
	for st in ["pending", "running", "ok", "fail", "skipped"] {
		cx.ui.toggle_class(row, &format!("st-{st}"), state == st);
	}
	cx.ui
		.toggle_class(row, "active", value["active"].as_bool().unwrap_or(false));
	cx.ui.toggle_class(
		row,
		"has-active-segment",
		value["segments"].as_array().is_some_and(|segments| {
			segments
				.iter()
				.any(|segment| segment["active"].as_bool().unwrap_or(false))
		}),
	);
	let gutter = el(cx.ui, row, Tag::Span, "sf-shell-g");
	let scope = matches!(role, "head" | "mid" | "tail");
	let segment_failure = value["segments"]
		.as_array()
		.is_some_and(|segments| segments.iter().any(|segment| segment["state"] == "fail"));
	cx.ui.set_text(
		gutter,
		if state == "fail" && !segment_failure && !scope {
			"×"
		} else {
			""
		},
	);
	// Every row keeps a marker slot; only the executing row's is the playhead.
	let marker = el(cx.ui, gutter, Tag::Span, "sf-shell-mark");
	cx.ui.set_attr(marker, "aria-hidden", "true");
	shell.markers.retain(|(owner, _)| *owner != row);
	shell.markers.push((row, marker));
	if prefix != "original" {
		let inspect = el(cx.ui, gutter, Tag::Button, "sf-shell-node-select");
		cx.ui.set_attr(inspect, "type", "button");
		cx.ui.set_attr(inspect, "aria-label", "Inspect command");
		link(
			cx,
			inspect,
			row,
			Reference::read(value),
			&shell.local,
			id,
			value["detail"].as_str().unwrap_or_default().to_owned(),
			Some(false),
		);
	}
	let effects = el(cx.ui, row, Tag::Span, "sf-shell-effects");
	if let Some(values) = value["effects"].as_array() {
		for effect in values {
			let chip = el(cx.ui, effects, Tag::Span, "sf-shell-effect");
			cx.ui
				.set_text(chip, effect["glyph"].as_str().unwrap_or_default());
			link(
				cx,
				chip,
				row,
				Reference::read(value),
				&shell.local,
				id,
				format!(
					"{}: {}",
					effect["label"].as_str().unwrap_or_default(),
					effect["why"].as_str().unwrap_or_default()
				),
				Some(false),
			);
		}
	}
	// The line is every row's filler between the effects and the right-aligned
	// meta, so the meta never needs an auto margin. It holds the code and its
	// notes, which wrap under the code rather than narrow it.
	let line = el(cx.ui, row, Tag::Span, "sf-shell-line");
	cx.ui
		.style(line)
		.var("--sf-shell-d", &value["depth"].as_u64().unwrap_or(0).to_string());
	let text = el(cx.ui, line, Tag::Span, "sf-shell-t");
	segments(
		cx,
		text,
		row,
		value["segments"].as_array().map_or(&[], Vec::as_slice),
		&shell.local,
		id,
		value,
		&mut shell.trails,
	);
	// The notes take the line's free width beside the code while the first
	// note's prefix fits there, else wrap under the code. Only the
	// visualization owns annotations; the split original stays exact. Full
	// row equality includes annotations, so setter moves patch the existing
	// row elements without depending on a status/text change.
	let notes = el(cx.ui, line, Tag::Span, "sf-shell-annotations");
	if prefix != "original"
		&& let Some(annotations) = value["annotations"].as_array()
	{
		let cell = cx.st.css(cx.env.cell.0);
		// The first note's prefix: its name, separator, value and one rounding
		// cell. Spacing stays outside so short values do not become ellipses
		// at the boundary.
		if let Some(first) = annotations.first() {
			let value_cells = first["value"]
				.as_str()
				.unwrap_or_default()
				.chars()
				.count()
				.clamp(1, 8);
			let name_cells = text::cells(first["name"].as_str().unwrap_or_default());
			cx.ui
				.style(notes)
				.var("--sv-note-min", Length::Px(cells(cell, name_cells + 4 + value_cells)));
		}
		for annotation in annotations {
			let name = annotation["name"].as_str().unwrap_or_default();
			let recorded = annotation["value"].as_str().unwrap_or_default();
			let preview = note_value(recorded);
			let note = el(cx.ui, notes, Tag::Span, "sf-shell-annotation");
			// It starts at its name, separator and one cell for the value's
			// ellipsis and grows to its whole width (CSS `max-width:
			// max-content` does not bound a flex item), plus a pixel: text
			// runs measure a fraction wider than their cells.
			let name_cells = text::cells(name);
			let whole = name_cells + 3 + text::cells(&preview);
			cx.ui
				.style(note)
				.var("--sv-name-min", Length::Px(cells(cell, name_cells + 4)))
				.var("--sv-note-max", Length::Px(cells(cell, whole) + 1.0));
			cx.ui.set_attr(note, "data-watch", name.to_owned());
			if let Some(scope) = annotation["scopeId"].as_str() {
				cx.ui.set_attr(note, "data-scope", scope.to_owned());
			}
			if let Some(seq) = annotation["setterSeq"].as_u64() {
				cx.ui.set_attr(note, "data-setter-seq", seq.to_string());
			}
			let variable = el(cx.ui, note, Tag::Span, "tk-variable");
			cx.ui.set_text(variable, name);
			let equals = el(cx.ui, note, Tag::Span, "tk-operator");
			cx.ui.set_text(equals, " = ");
			let literal = el(cx.ui, note, Tag::Span, "tk-string");
			cx.ui.set_text(literal, &preview);
			let mut detail = format!("{name} = {recorded}");
			if let Some(scope) = annotation["scope"].as_str() {
				let _ = write!(detail, "\nScope: {scope}");
			}
			if let Some(scope) = annotation["scopeId"].as_str() {
				let _ = write!(detail, "\nScope identity: {scope}");
			}
			if let Some(length) = annotation["fullLength"].as_u64() {
				let _ = write!(detail, "\nOriginal length: {length}; recorded value may be truncated");
			}
			if let Some(seq) = annotation["setterSeq"].as_u64() {
				let _ = write!(detail, "\nSetter event: {seq}");
			}
			let mut reference = Reference::read(annotation);
			let row_reference = Reference::read(value);
			if reference.node.is_none() {
				reference.node = row_reference.node.clone();
			}
			if reference.range.is_none() && reference.node == row_reference.node {
				reference.range = row_reference.range;
			}
			link(cx, note, row, reference, &shell.local, id, detail, Some(false));
		}
	}
	let meta = el(cx.ui, row, Tag::Span, "sf-shell-m");
	cx.ui.set_text(
		meta,
		if matches!(role, "mid" | "tail") {
			""
		} else {
			value["meta"].as_str().unwrap_or_default()
		},
	);
	link(cx, row, row, Reference::read(value), &shell.local, id, String::new(), None);
	shell.rows.insert(key, (row, value.clone()));
}

/// The most cells a note's value shows.
const NOTE_VALUE_CELLS: usize = 16;

/// What a note shows of `value`: line breaks as `↵`, `""` when empty, and
/// past [`NOTE_VALUE_CELLS`] cut to an ellipsis (the note's title has it all).
fn note_value(value: &str) -> String {
	let mut shown = String::new();
	let mut width = 0;
	// The longest prefix that leaves the ellipsis its cell.
	let mut cut = 0;
	for ch in value.chars() {
		let ch = if matches!(ch, '\n' | '\r') { '↵' } else { ch };
		width += segment::char_width(ch);
		if width > NOTE_VALUE_CELLS {
			shown.truncate(cut);
			shown.push('…');
			return shown;
		}
		shown.push(ch);
		if width < NOTE_VALUE_CELLS {
			cut = shown.len();
		}
	}
	if shown.is_empty() {
		shown.push_str("\"\"");
	}
	shown
}

/// The CSS px of `n` grid cells, `cell` px each.
fn cells(cell: f32, n: usize) -> f32 {
	f32::from(u16::try_from(n).unwrap_or(u16::MAX)) * cell
}

/// Keeps the switch and menu's room at the end of the first visual row (a
/// redrawn row loses its spacer, so it is re-added). Split panes reserve it
/// on their titles in CSS instead.
fn reserve_tools<A: 'static>(ui: &mut Ui<A>, shell: &mut Shell, visual: NodeId, split: bool) {
	let lead = if split {
		None
	} else {
		ui.children(visual).first().copied()
	};
	if let Some(gap) = shell.tools_gap {
		let placed = lead
			.is_some_and(|row| ui.parent(gap) == Some(row) && ui.children(row).last() == Some(&gap));
		if placed {
			return;
		}
		if ui.contains(gap) {
			ui.remove(gap);
		}
		shell.tools_gap = None;
	}
	if let Some(row) = lead {
		let gap = el(ui, row, Tag::Span, "sf-shell-tools-gap");
		ui.set_attr(gap, "aria-hidden", "true");
		shell.tools_gap = Some(gap);
	}
}

/// The first executing visual row, never its duplicate in the original pane.
fn executing_row<A: 'static>(ui: &Ui<A>, parent: NodeId) -> Option<NodeId> {
	if ui.has_class(parent, "sf-shell-row")
		&& (ui.has_class(parent, "active") || ui.has_class(parent, "has-active-segment"))
	{
		return Some(parent);
	}
	ui.children(parent)
		.iter()
		.find_map(|child| executing_row(ui, *child))
}

/// Draws Raw/Pseudo semantic rows; parsing and execution remain host-owned.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let props = Props(node.props());
	let root = m.el;
	m.fit = Some(FitWhen { resize: true, ..FitWhen::default() });
	let shell = m.state::<Shell>();
	let id = node.id();
	if shell.toolbar.is_none() {
		mount(cx, root, shell, id);
	}
	let inspector = props.flag("inspector");
	let preview = props
		.obj("preview")
		.and_then(|preview| preview.count("lines"))
		.filter(|_| !inspector);
	if preview != shell.preview {
		shell.preview = preview;
		shell.expanded = false;
	}
	cx.ui.toggle_class(root, "sv-inspector", inspector);
	if inspector && shell.inspector.is_none() {
		shell.inspector = Some(mount_inspector(cx, root, shell, id));
	} else if !inspector && let Some(parts) = shell.inspector.take() {
		for part in [parts.replay, parts.message, parts.output] {
			cx.ui.remove(part);
		}
		shell.buttons.clear();
	}
	let Some(p) = props.obj("presentation") else {
		if let Some(details) = shell.local.borrow().details {
			cx.ui
				.set_text(details, "Shell visualization unavailable: presentation is required.");
			cx.ui.add_class(details, "open");
		}
		return;
	};
	let prefs = p.obj("preferences");
	let view = if prefs.and_then(|prefs| prefs.str("view")) == Some("raw") {
		"raw"
	} else {
		"pseudo"
	};
	let split = view == "pseudo" && prefs.is_some_and(|p| p.flag("split"));
	shell.local.borrow_mut().raw = view == "raw";
	if let Some(toggle) = shell.view_toggle {
		view_label(cx.ui, toggle, view == "raw");
	}
	let layers = prefs.and_then(|p| p.obj("layers"));
	draw_menu(cx, shell, id, view == "raw", split, layers);
	let timeline = p.obj("timeline");
	let length = timeline.and_then(|t| t.count("length")).unwrap_or(0);
	let cursor = timeline.and_then(|t| t.count("cursor")).unwrap_or(length);
	let replay = prefs.is_some_and(|prefs| prefs.get("cursor").is_some());
	let playing = prefs.is_some_and(|prefs| prefs.flag("playing"));
	let epoch = props.get("replayEpoch").and_then(Value::as_u64);
	let reduced = cx.env.reduce_motion
		|| cx.ui.reduced_motion
		|| cx.ui.has_class(root, "sf-still")
		|| cx
			.ui
			.ancestors(root)
			.any(|el| cx.ui.has_class(el, "sf-still"));
	let rebase = shell.trails.had_snapshot
		&& (epoch != shell.trails.epoch
			|| replay != shell.trails.replay
			|| cursor < shell.trails.cursor
			|| (epoch.is_none() && replay && !playing && cursor != shell.trails.cursor));
	if rebase || reduced {
		shell.trails.anchors.clear();
		let old = std::mem::take(&mut shell.local.borrow_mut().active_trails);
		for span in old {
			if cx.ui.contains(span) {
				cx.ui.remove_class(span, "sf-shell-trail");
			}
		}
		for (_, value) in shell.rows.values_mut() {
			if value.is_object() {
				*value = Value::Null;
			}
		}
	}
	let stepped = replay && cursor > shell.trails.cursor && shell.trails.had_snapshot && !rebase;
	shell.trails.allow_new = !reduced
		&& (playing
			|| (!rebase
				&& ((!replay && props.flag("liveOrigin"))
					|| (shell.trails.had_snapshot
						&& (stepped
							|| (!replay && (p.flag("executing") || shell.trails.was_executing)))))));
	shell.trails.now = cx.env.now;
	shell.trails.clock_ns = timeline
		.and_then(|timeline| timeline.num("elapsedNs"))
		.unwrap_or(0.0);
	shell.trails.reduced = reduced;
	shell.trails.root = Some(root);
	shell.trails.epoch = epoch;
	shell.trails.replay = replay;
	shell.trails.cursor = cursor;
	shell.trails.had_snapshot = true;
	shell.trails.was_executing = p.flag("executing");
	{
		let mut local = shell.local.borrow_mut();
		local.length = u64::try_from(length).unwrap_or(u64::MAX);
		local.cursor = u64::try_from(cursor).unwrap_or(u64::MAX);
		let selected = prefs
			.and_then(|p| p.get("selectedNode"))
			.and_then(Value::as_str)
			.map(str::to_owned);
		if shell.selection != selected {
			local.selected = selected
				.clone()
				.map(|node| Reference { node: Some(node), range: None });
			shell.selection = selected;
		}
	}
	cx.ui.toggle_class(
		root,
		"sv-running",
		p.flag("running") || p.flag("executing") || prefs.is_some_and(|p| p.flag("playing")),
	);
	cx.ui
		.toggle_class(root, "sv-no-color", layers.is_some_and(|layers| !layers.flag("color")));
	cx.ui.set_attr(root, "data-view", view.to_owned());
	for (button, value) in &shell.buttons {
		let on = if let Some(speed) = value.strip_prefix("speed:") {
			prefs
				.and_then(|p| p.num("speed"))
				.unwrap_or(1.0)
				.to_string()
				== speed
		} else {
			match value.as_str() {
				"play" => playing,
				"live" => !replay,
				_ => false,
			}
		};
		cx.ui.toggle_class(*button, "pressed", on);
		cx.ui
			.set_attr(*button, "aria-pressed", if on { "true" } else { "false" });
		let disabled = length == 0;
		cx.ui.toggle_class(*button, "disabled", disabled);
		cx.ui
			.set_attr(*button, "aria-disabled", if disabled { "true" } else { "false" });
		if disabled {
			cx.ui
				.set_attr(*button, "title", "Replay unavailable: no retained execution history");
		} else {
			cx.ui.remove_attr(*button, "title");
		}
	}
	if let Some(parts) = &shell.inspector {
		let seek = parts.seek;
		cx.ui.set_attr(seek, "aria-valuemin", "0");
		cx.ui.set_attr(seek, "aria-valuemax", length.to_string());
		cx.ui.set_attr(seek, "aria-valuenow", cursor.to_string());
		cx.ui.style(seek).var(
			"--sv-progress",
			&format!(
				"{}%",
				if length == 0 {
					0.0
				} else {
					timeline.and_then(|t| t.num("cursor")).unwrap_or(0.0)
						/ timeline.and_then(|t| t.num("length")).unwrap_or(1.0)
						* 100.0
				}
			),
		);
		cx.ui
			.set_text(parts.output, p.str("output").unwrap_or_default());
		let mut text = p.str("message").unwrap_or_default().to_owned();
		if length == 0 {
			if !text.is_empty() {
				text.push_str(" · ");
			}
			text.push_str("Replay unavailable: no retained execution history");
		}
		if timeline.is_some_and(|timeline| timeline.flag("trimmed")) {
			if !text.is_empty() {
				text.push_str(" · ");
			}
			text.push_str("Retained execution history was truncated");
		}
		cx.ui.set_text(parts.message, &text);
	}
	let rows_shape: Vec<&Value> = p.arr("rows").iter().map(|row| &row["id"]).collect();
	let original_shape: Vec<&Value> = p.arr("original").iter().map(|row| &row["id"]).collect();
	let shape = json!([view, split, rows_shape, original_shape]);
	let rebuild = shell.shape != shape;
	let Some(body) = shell.body else {
		return;
	};
	if rebuild {
		cx.ui.clear_children(body);
		shell.rows.clear();
		shell.markers.clear();
		{
			let mut local = shell.local.borrow_mut();
			local.links.clear();
			local.hovered.clear();
			local.hover = None;
		}
		shell.shape = shape;
		cx.ui.toggle_class(body, "split", split);
		if split {
			let original = el(cx.ui, body, Tag::Div, "sf-shell-original");
			label(cx.ui, original, "sf-shell-pane-title", "Original");
			shell
				.rows
				.insert(String::from("original"), (original, Value::Null));
		}
		let visual = el(cx.ui, body, Tag::Div, "sf-shell-visual");
		if split {
			label(cx.ui, visual, "sf-shell-pane-title", "Visualization");
		}
		shell
			.rows
			.insert(String::from("visual"), (visual, Value::Null));
	}
	if split && let Some((original, _)) = shell.rows.get("original") {
		let original = *original;
		for row in p.arr("original") {
			draw_row(cx, original, row, shell, id, "original");
		}
	}
	let Some((visual, _)) = shell.rows.get("visual") else {
		return;
	};
	let visual = *visual;
	for row in p.arr("rows") {
		draw_row(cx, visual, row, shell, id, "visual");
	}
	reserve_tools(cx.ui, shell, visual, split);
	let executing = (p.flag("running") || playing)
		.then(|| executing_row(cx.ui, visual))
		.flatten();
	for (row, marker) in &shell.markers {
		let on = Some(*row) == executing;
		cx.ui.set_text(*marker, if on { "▸" } else { "" });
		cx.ui.toggle_class(*marker, "sf-shell-playhead", on);
	}
	let mut local = shell.local.borrow_mut();
	local.active_trails.retain(|el| cx.ui.contains(*el));
	cx.ui
		.toggle_class(root, "sv-trailing", !local.active_trails.is_empty());
	local.hovered.retain(|(el, ..)| cx.ui.contains(*el));
	local.hover = local
		.hovered
		.last()
		.map(|(_, reference, _)| reference.clone());
	crosslink(cx.ui, &local);
}
