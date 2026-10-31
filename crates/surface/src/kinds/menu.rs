//! Menus (`docs/src/elements/lists.md`).
//!
//! `menu` is a button that opens a dropdown of commands; [`open`] draws the
//! popover other kinds open from their own anchors (a menubar's titles, a
//! nav's or breadcrumb's overflow).
//!
//! The rows are [`Item`]s, the model `actions.menu` context menus share
//! ([`crate::view::parse_menu`]): an action with an icon, shortcut keys, a
//! detail line (a rich two-line row), a check or radio mark, a submenu, a
//! disabled reason or a danger tone; `"-"` a separator, `{header}` a title.
//!
//! DOM: `div.sf.sf-menu[.open] > [button.sf-menu-trigger.sf-button(…as the
//! `button` kind…, aria-haspopup=menu, aria-expanded)[> span.sf-menu-caret],
//! div.sf-menu-pop]`, the popover being `div.sf-menu-pop[role=menu]
//! [data-variant=default|dense][data-align=start|end][.marks] > (
//! div.sf-menu-sep[role=separator] | div.sf-menu-head[role=presentation] |
//! div.sf-menu-item[role=menuitem|menuitemcheckbox|menuitemradio]
//! [data-act][.active][.open][.dis][.danger][.rich][.sub](aria-checked,
//! aria-disabled) > [span.sf-menu-lead > (svg.ico | i.sf-menu-check |
//! i.sf-menu-dot), span.sf-menu-text > [span.sf-menu-label,
//! span.sf-menu-detail], span.sf-menu-keys, span.sf-menu-more > svg,
//! div.sf-menu-pop.sf-menu-subpop]) )`.
//!
//! Pointer acts locally (like `el` controls): a click on the trigger opens or
//! closes the menu at once and sends `toggle {open}`; a click on a row sends
//! `action {act, checked?}` (a check flips, a radio turns on and its group's
//! others off), closes the menu and sends `toggle {open: false}`. A press
//! outside closes it too. Resting on a submenu row opens its submenu. A
//! changed `open` (or any item's `checked`) prop wins over what the pointer
//! did. Keys stay with the program, which drives `open` and `active` (the
//! highlighted row; its submenus open along the way).

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use stencil_term::Node;
use stencil_ui::{EventKind, HasUi, NodeId, PointerButton, Tag, Ui};

pub use crate::view::{MenuItem as Item, MenuRow as Row};
use crate::{
	icons,
	kinds::{button, chips},
	props::Props,
	view::{Cx, Mounted, Pass, State},
};

/// Reads menu entries (an `items` prop, an `actions.menu`): strings, `"-"`,
/// `{header}` and item objects ([`crate::view::parse_menu`]).
pub(crate) fn items(v: &[Value]) -> Vec<Item> {
	crate::view::parse_menu(v)
}

/// The popover's look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Variant {
	/// Kit's menu: 32px rows.
	#[default]
	Default,
	/// 24px rows, 12.5px text.
	Dense,
}

impl Variant {
	/// The `variant` prop (unknown: default).
	pub(crate) fn from_prop(v: Option<&str>) -> Self {
		if v == Some("dense") {
			Self::Dense
		} else {
			Self::Default
		}
	}

	/// Its `data-variant`.
	const fn name(self) -> &'static str {
		match self {
			Self::Default => "default",
			Self::Dense => "dense",
		}
	}
}

/// How [`open`] draws a popover.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Opts<'a> {
	/// Row size.
	pub variant: Variant,
	/// The highlighted row's id (the program's keyboard cursor); the
	/// submenus holding it, and its own, open.
	pub active:  Option<&'a str>,
	/// Align the popover's right edge with the anchor's (else its left).
	pub end:     bool,
}

/// What [`open`] calls when a row is chosen: the view state, the DOM, the
/// row's id and, for a check or radio row, its new state.
pub(crate) type Pick<A> = Rc<dyn Fn(&mut State, &mut Ui<A>, &str, Option<bool>)>;

/// Draws a menu popover of `items` into `anchor` (which it makes the
/// positioning box: `.sf-menu-anchor`, `position: relative`), below it, and
/// returns it (`div.sf-menu-pop`; remove it, or toggle its `hidden` class,
/// to close). A click on a choosable row while the surface listens flips its
/// mark in place and calls `pick`; it does not close the popover (the
/// caller does). Resting on a submenu row opens its submenu.
pub(crate) fn open<A: HasUi>(
	cx: &mut Cx<'_, A>,
	anchor: NodeId,
	items: &[Item],
	opts: Opts<'_>,
	pick: Pick<A>,
) -> NodeId {
	cx.ui.add_class(anchor, "sf-menu-anchor");
	let pop = level(cx, anchor, items, opts, true);
	cx.ui.set_attr(pop, "data-variant", opts.variant.name());
	cx.ui
		.set_attr(pop, "data-align", if opts.end { "end" } else { "start" });
	// One click handler for every level: the innermost row hit.
	let marks: Rc<Marks> = Rc::new({
		let mut m = FxHashMap::default();
		collect(items, &mut m);
		m
	});
	cx.on(pop, EventKind::PointerDown, |_: &mut State, _ui, ev| {
		if ev.button == PointerButton::Primary {
			ev.keep_focus();
		}
	});
	cx.on(pop, EventKind::Click, move |st, ui, ev| {
		ev.stop();
		let Some(row) = ui
			.inclusive_ancestors(ev.target)
			.find(|&n| ui.has_class(n, "sf-menu-item"))
		else {
			return;
		};
		if ui.has_class(row, "dis") {
			return;
		}
		if ui.has_class(row, "sub") {
			show_sub(ui, row);
			return;
		}
		let Some(act) = ui
			.attr(row, "data-act")
			.and_then(|v| v.text())
			.map(|t| t.into_owned())
		else {
			return;
		};
		if !st.listens {
			return;
		}
		let (checked, radio) = marks.get(&act).cloned().unwrap_or_default();
		// The row's drawn state: an earlier flip stands until a rebuild.
		let now = checked.map(|_| radio.is_some() || !ui.has_class(row, "on"));
		if let Some(on) = now {
			if let Some(group) = &radio {
				// The group's rows are this row's siblings in the same level.
				if let Some(parent) = ui.parent(row) {
					for sib in ui.children(parent).to_vec() {
						if ui.attr(sib, "data-radio").and_then(|v| v.text()).as_deref()
							== Some(group.as_str())
						{
							set_mark(ui, sib, sib == row);
						}
					}
				}
			} else {
				set_mark(ui, row, on);
			}
		}
		pick(st, ui, &act, now);
	});
	pop
}

/// Every row's `checked` and `radio` group, by id.
type Marks = FxHashMap<String, (Option<bool>, Option<String>)>;

/// Records every row's mark state by id.
fn collect(items: &[Item], out: &mut Marks) {
	for i in items {
		if i.row == Row::Item {
			out.insert(i.act.clone(), (i.checked, i.radio.clone()));
			collect(&i.items, out);
		}
	}
}

/// Whether row `item` is, or holds, the active row `active`.
fn holds(item: &Item, active: &str) -> bool {
	item.act == active || item.items.iter().any(|i| holds(i, active))
}

/// Draws one level (`div.sf-menu-pop`) of `items` into `parent`.
fn level<A: HasUi>(
	cx: &mut Cx<'_, A>,
	parent: NodeId,
	items: &[Item],
	opts: Opts<'_>,
	top: bool,
) -> NodeId {
	let ui = &mut *cx.ui;
	let pop = el(ui, parent, Tag::Div, "sf-menu-pop");
	ui.set_attr(pop, "role", "menu");
	if !top {
		ui.add_class(pop, "sf-menu-subpop");
	}
	// Labels align: every row keeps the lead column when any row has one.
	let lead = items
		.iter()
		.any(|i| i.row == Row::Item && (i.icon.is_some() || i.checked.is_some()));
	ui.toggle_class(pop, "marks", lead);
	for item in items {
		match item.row {
			Row::Separator => {
				let sep = el(cx.ui, pop, Tag::Div, "sf-menu-sep");
				cx.ui.set_attr(sep, "role", "separator");
			},
			Row::Header => {
				let head = el(cx.ui, pop, Tag::Div, "sf-menu-head");
				cx.ui.set_attr(head, "role", "presentation");
				cx.ui.append_text(head, &item.label);
			},
			Row::Item => {
				let row = draw_row(cx.ui, pop, item, lead);
				let on_path = opts.active.is_some_and(|a| holds(item, a));
				cx.ui.toggle_class(row, "active", on_path);
				if !item.items.is_empty() {
					cx.ui.add_class(row, "sub");
					cx.ui.set_attr(row, "aria-haspopup", "menu");
					cx.ui
						.set_attr(row, "aria-expanded", if on_path { "true" } else { "false" });
					cx.ui.toggle_class(row, "open", on_path);
					level(cx, row, &item.items, opts, false);
				}
				// Resting on a row opens its submenu and closes its siblings'.
				cx.on(row, EventKind::PointerEnter, move |_: &mut State, ui, _| {
					if ui.has_class(row, "dis") {
						return;
					}
					show_sub(ui, row);
				});
			},
		}
	}
	pop
}

/// Opens row `row`'s submenu (if any) and closes its siblings'.
fn show_sub<A: 'static>(ui: &mut Ui<A>, row: NodeId) {
	let Some(parent) = ui.parent(row) else {
		return;
	};
	for sib in ui.children(parent).to_vec() {
		if ui.has_class(sib, "sub") {
			let open = sib == row;
			ui.toggle_class(sib, "open", open);
			ui.set_attr(sib, "aria-expanded", if open { "true" } else { "false" });
		}
	}
}

/// Draws check or radio row `row` checked or not.
fn set_mark<A: 'static>(ui: &mut Ui<A>, row: NodeId, on: bool) {
	ui.toggle_class(row, "on", on);
	ui.set_attr(row, "aria-checked", if on { "true" } else { "false" });
}

/// Draws item row `item` into level `pop`; `lead`: the level keeps a lead
/// column.
fn draw_row<A: 'static>(ui: &mut Ui<A>, pop: NodeId, item: &Item, lead: bool) -> NodeId {
	let row = el(ui, pop, Tag::Div, "sf-menu-item");
	ui.set_attr(row, "data-act", item.act.clone());
	let role = match (item.checked, &item.radio) {
		(Some(_), Some(group)) => {
			ui.set_attr(row, "data-radio", group.clone());
			"menuitemradio"
		},
		(Some(_), None) => "menuitemcheckbox",
		_ => "menuitem",
	};
	ui.set_attr(row, "role", role);
	if let Some(on) = item.checked {
		set_mark(ui, row, on);
	}
	if let Some(reason) = &item.disabled {
		ui.add_class(row, "dis");
		ui.set_attr(row, "aria-disabled", "true");
		if !reason.is_empty() {
			ui.set_attr(row, "title", reason.clone());
		}
	}
	ui.toggle_class(row, "danger", item.danger);
	ui.toggle_class(row, "rich", item.detail.is_some());
	if lead || item.detail.is_some() {
		let l = el(ui, row, Tag::Span, "sf-menu-lead");
		ui.set_attr(l, "aria-hidden", "true");
		// A mark shows while on; an icon shows otherwise (or beside it in a
		// rich row's tile).
		let icon = item.icon.as_deref().and_then(icons::named);
		if item.checked.is_some() && (icon.is_none() || item.detail.is_none()) {
			let mark = el(
				ui,
				l,
				Tag::I,
				if item.radio.is_some() {
					"sf-menu-dot"
				} else {
					"sf-menu-check"
				},
			);
			if item.radio.is_none()
				&& let Some(check) = icons::named("check")
			{
				chips::append_icon(ui, mark, check);
			}
			if let Some(icon) = icon {
				ui.add_class(row, "iconed");
				let i = el(ui, l, Tag::Span, "sf-menu-ic");
				chips::append_icon(ui, i, icon);
			}
		} else if let Some(icon) = icon {
			chips::append_icon(ui, l, icon);
		}
	}
	let text = el(ui, row, Tag::Span, "sf-menu-text");
	let label = el(ui, text, Tag::Span, "sf-menu-label");
	ui.append_text(label, &item.label);
	if let Some(detail) = &item.detail {
		let d = el(ui, text, Tag::Span, "sf-menu-detail");
		ui.append_text(d, detail);
	}
	if !item.keys.is_empty() {
		let keys = el(ui, row, Tag::Span, "sf-menu-keys");
		ui.set_attr(keys, "aria-hidden", "true");
		let caps: Vec<String> = item.keys.iter().map(|k| chips::keycap(k)).collect();
		ui.append_text(keys, &caps.concat());
	}
	if !item.items.is_empty() {
		let more = el(ui, row, Tag::Span, "sf-menu-more");
		ui.set_attr(more, "aria-hidden", "true");
		if let Some(icon) = icons::named("chev-r") {
			chips::append_icon(ui, more, icon);
		}
	}
	row
}

/// Appends a `<tag class=class>` to `parent`.
fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let n = ui.create(tag);
	ui.add_class(n, class);
	ui.append(parent, n);
	n
}

/// The pointer's choices, kept until a changed prop takes over.
#[derive(Default)]
struct Local {
	/// Opened or closed by the pointer.
	open:   Option<bool>,
	/// Check rows flipped, by id.
	checks: FxHashMap<String, bool>,
	/// Radio groups' picked row, by group.
	radios: FxHashMap<String, String>,
}

/// A drawn `menu` node.
#[derive(Default)]
struct Menu {
	/// The trigger button.
	trigger: Option<NodeId>,
	/// The popover drawn.
	pop:     Option<NodeId>,
	/// The pointer's choices (shared with the handlers).
	local:   Rc<RefCell<Local>>,
	/// The `open` prop last drawn.
	open:    Option<bool>,
	/// Every row's `checked` prop last drawn, in order.
	checked: Vec<Option<bool>>,
}

/// Every row's `checked` prop, depth first.
fn checks(items: &[Item], out: &mut Vec<Option<bool>>) {
	for i in items {
		out.push(i.checked);
		checks(&i.items, out);
	}
}

/// Applies the pointer's flips to `items`.
fn apply(items: &mut [Item], local: &Local) {
	for i in items {
		if i.checked.is_some() {
			if let Some(group) = &i.radio {
				if let Some(on) = local.radios.get(group) {
					i.checked = Some(*on == i.act);
				}
			} else if let Some(&on) = local.checks.get(&i.act) {
				i.checked = Some(on);
			}
		}
		apply(&mut i.items, local);
	}
}

/// Opens or closes `menu` node element `root` as the pointer did.
fn show<A: 'static>(ui: &mut Ui<A>, root: NodeId, trigger: NodeId, open: bool) {
	ui.toggle_class(root, "open", open);
	ui.set_attr(trigger, "aria-expanded", if open { "true" } else { "false" });
}

/// Builds or patches a `menu` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let root = m.el;
	let id = node.id().to_owned();
	if pass.first {
		let trigger = cx.ui.create(Tag::Button);
		cx.ui.add_class(trigger, "sf-menu-trigger");
		cx.ui.append(root, trigger);
		cx.ui.set_attr(trigger, "aria-haspopup", "menu");
		let local = Rc::clone(&m.state::<Menu>().local);
		m.state::<Menu>().trigger = Some(trigger);
		cx.on(trigger, EventKind::PointerDown, |_: &mut State, _ui, ev| {
			if ev.button == PointerButton::Primary {
				ev.keep_focus();
			}
		});
		let rc = Rc::clone(cx.rc);
		let tid = id.clone();
		cx.on(trigger, EventKind::Click, move |st, ui, ev| {
			ev.stop();
			if !st.listens || ui.has_class(trigger, "disabled") {
				return;
			}
			let open = !ui.has_class(root, "open");
			local.borrow_mut().open = Some(open);
			show(ui, root, trigger, open);
			st.event(json!({ "ev": "toggle", "id": tid, "open": open }));
			st.dirty = true;
			if open {
				dismiss(ui, &rc, &local, root, trigger, &tid);
			}
		});
	}
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let mut items = items(p.arr("items"));
	let menu = m.state::<Menu>();
	let Some(trigger) = menu.trigger else {
		return;
	};
	let local = Rc::clone(&menu.local);
	// A changed prop takes over from the pointer.
	let open_prop = p.get("open").and_then(Value::as_bool);
	if open_prop != menu.open {
		local.borrow_mut().open = None;
		menu.open = open_prop;
	}
	let mut drawn = Vec::new();
	checks(&items, &mut drawn);
	if drawn != menu.checked {
		let mut l = local.borrow_mut();
		l.checks.clear();
		l.radios.clear();
		menu.checked = drawn;
	}
	apply(&mut items, &local.borrow());
	let old_pop = menu.pop.take();
	let is_open = local
		.borrow()
		.open
		.unwrap_or_else(|| open_prop.unwrap_or(false));

	// The trigger: a `button` with the trigger look.
	let mut look = button::Look::from_props(p);
	look.variant = match p.str("trigger") {
		Some("primary") => "primary",
		Some("quiet") => "quiet",
		_ => "default",
	};
	look.keys = Vec::new();
	look.on = false;
	look.busy = false;
	if look.text.is_empty() && look.icon.is_none() {
		look.icon = icons::named("more");
	}
	button::draw(cx.ui, trigger, &look);
	if look.text.is_empty() {
		cx.ui
			.set_attr(trigger, "aria-label", p.str("title").unwrap_or("Menu").to_owned());
	} else {
		cx.ui.remove_attr(trigger, "aria-label");
	}
	if p.flag("caret")
		&& let Some(icon) = icons::named("chev")
	{
		let caret = el(cx.ui, trigger, Tag::Span, "sf-menu-caret");
		cx.ui.set_attr(caret, "aria-hidden", "true");
		chips::append_icon(cx.ui, caret, icon);
	}
	show(cx.ui, root, trigger, is_open);

	if let Some(old) = old_pop {
		cx.ui.remove(old);
	}
	let opts = Opts {
		variant: Variant::from_prop(p.str("variant")),
		active:  p.str("active"),
		end:     p.str("align") == Some("end"),
	};
	// Radio rows' groups, to remember a pick by group.
	let mut groups = FxHashMap::default();
	radio_groups(&items, &mut groups);
	let (pid, plocal) = (id.clone(), Rc::clone(&local));
	let pick: Pick<A> =
		Rc::new(move |st: &mut State, ui: &mut Ui<A>, act: &str, checked: Option<bool>| {
			{
				let mut l = plocal.borrow_mut();
				if let Some(on) = checked {
					match groups.get(act) {
						Some(group) => {
							l.radios.insert(group.clone(), act.to_owned());
						},
						None => {
							l.checks.insert(act.to_owned(), on);
						},
					}
				}
				l.open = Some(false);
			}
			let mut ev = json!({ "ev": "action", "id": pid, "act": act });
			if let Some(on) = checked {
				ev["checked"] = json!(on);
			}
			st.event(ev);
			show(ui, root, trigger, false);
			st.event(json!({ "ev": "toggle", "id": pid, "open": false }));
			st.dirty = true;
		});
	let pop = open(cx, root, &items, opts, pick);
	m.state::<Menu>().pop = Some(pop);
	if is_open && cx.st.listens {
		dismiss(cx.ui, cx.rc, &local, root, trigger, &id);
	}
}

/// Every radio row's group, by id.
fn radio_groups(items: &[Item], out: &mut FxHashMap<String, String>) {
	for i in items {
		if let Some(g) = &i.radio {
			out.insert(i.act.clone(), g.clone());
		}
		radio_groups(&i.items, out);
	}
}

/// Closes open menu `root` on a press outside it (and outside its trigger),
/// as the pointer closing it would.
fn dismiss<A: HasUi>(
	ui: &mut Ui<A>,
	rc: &Rc<RefCell<State>>,
	local: &Rc<RefCell<Local>>,
	root: NodeId,
	trigger: NodeId,
	id: &str,
) {
	let (rc, local, id) = (Rc::clone(rc), Rc::clone(local), id.to_owned());
	ui.light_dismiss(root, Some(trigger), move |app: &mut A| {
		let ui = app.ui();
		if !ui.contains(root) || !ui.has_class(root, "open") {
			return;
		}
		local.borrow_mut().open = Some(false);
		show(ui, root, trigger, false);
		if let Ok(mut st) = rc.try_borrow_mut() {
			st.event(json!({ "ev": "toggle", "id": id, "open": false }));
			st.dirty = true;
		}
	});
}
