//! Menubars (`docs/src/elements/lists.md`): `menubar`, a row of menu titles
//! each opening a menu of commands below it, as an app's menu bar does.
//!
//! Variants: `strip` (the default), a quiet text strip for a head or the
//! dock, the open title on a soft pill; `pill`, a floating glass capsule
//! led by the app's `icon` whose open title takes an accent tint. The menus
//! are [`menu`]'s popovers and rows (icons, keys, checks, radios,
//! submenus, separators, headers).
//!
//! DOM: `div.sf.sf-menubar[data-variant=strip|pill][role=menubar][.open] >
//! [span.sf-mb-mark(aria-hidden) > svg.ico, span.sf-mb-menu.sf-menu-anchor
//! [.open][data-menu]… > [span.sf-mb-title[role=menuitem][aria-haspopup=menu]
//! (aria-expanded), div.sf-menu-pop…]]`: every menu's popover is drawn and
//! only the open one shows, so pointer switches need no redraw.
//!
//! Pointer acts locally (like `el` controls): a click on a title opens its
//! menu at once and sends `toggle {item, open: true}`; while one is open,
//! resting on another title switches to it (`toggle {item, open: true}`);
//! a click on the open title, or a press outside the open menu, closes it
//! (`toggle {item, open: false}`). A click on a row sends `action {act,
//! item, checked?}` (`item`: the menu's id; a check flips, a radio turns on
//! and its group's others off), closes the menu and sends its `toggle`.
//! A changed `open` prop (or any row's `checked`) wins over what the
//! pointer did. The program drives `open` and `active` (the open menu's
//! highlighted row); focused titles also support horizontal roving and
//! Down or Enter to open.

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use stencil_term::Node;
use stencil_ui::{EventKind, HasUi, NodeId, PointerButton, Tag, Ui};

use crate::{
	icons,
	kinds::{
		chips,
		menu::{self, Item, Opts, Pick, Variant},
	},
	props::Props,
	view::{Cx, Mounted, Pass, State},
};

/// One menu of the bar, as the props give it.
struct Menu {
	/// Its id: the `item` of its events, the `open` prop's value.
	id:    String,
	/// Its title.
	label: String,
	/// Its rows.
	items: Vec<Item>,
}

/// Reads the `menus` prop: objects with an `id` (others are skipped), a
/// `label` (default: the id) and `items` ([`menu::items`]).
fn parse_menus(p: Props<'_>) -> Vec<Menu> {
	p.arr("menus")
		.iter()
		.filter_map(|v| {
			let m = Props(v.as_object()?);
			let id = m.str("id").filter(|id| !id.is_empty())?;
			Some(Menu {
				id:    id.to_owned(),
				label: m.str("label").unwrap_or(id).to_owned(),
				items: menu::items(m.arr("items")),
			})
		})
		.collect()
}

/// A drawn title and the box its menu hangs from.
struct Part {
	/// The menu's id.
	id:    String,
	/// `span.sf-mb-menu`: the title and its popover.
	wrap:  NodeId,
	/// `span.sf-mb-title`.
	title: NodeId,
}

/// What the bar shows, shared with its handlers.
#[derive(Default)]
struct Local {
	/// The `open` prop last drawn: a change takes over from the pointer.
	prop:   Option<String>,
	/// The menu shown open.
	shown:  Option<String>,
	/// Check rows the pointer flipped, by menu id then row id.
	checks: FxHashMap<String, FxHashMap<String, bool>>,
	/// Radio groups' picked row, by menu id then group.
	radios: FxHashMap<String, FxHashMap<String, String>>,
	/// Every row's `checked` prop, depth first: a change drops the flips.
	marks:  Vec<Option<bool>>,
	/// The drawn titles, in order.
	parts:  Vec<Part>,
	/// The bar's element.
	root:   Option<NodeId>,
}

/// A drawn `menubar` node.
#[derive(Default)]
struct Bar {
	/// Shared with the handlers.
	local:    Rc<RefCell<Local>>,
	/// Whether the shared keyboard controller is installed.
	attached: bool,
}

/// Every row's `checked` prop, depth first.
fn marks(items: &[Item], out: &mut Vec<Option<bool>>) {
	for i in items {
		out.push(i.checked);
		marks(&i.items, out);
	}
}

/// Applies the pointer's flips in menu `id` to `items`.
fn apply(items: &mut [Item], local: &Local, id: &str) {
	let (checks, radios) = (local.checks.get(id), local.radios.get(id));
	for i in items.iter_mut() {
		if i.checked.is_some() {
			match &i.radio {
				Some(group) => {
					if let Some(picked) = radios.and_then(|r| r.get(group)) {
						i.checked = Some(*picked == i.act);
					}
				},
				None => {
					if let Some(&on) = checks.and_then(|c| c.get(&i.act)) {
						i.checked = Some(on);
					}
				},
			}
		}
		apply(&mut i.items, local, id);
	}
}

/// Every radio row's group, by row id.
fn radio_groups(items: &[Item], out: &mut FxHashMap<String, String>) {
	for i in items {
		if let (Some(_), Some(group)) = (i.checked, &i.radio) {
			out.insert(i.act.clone(), group.clone());
		}
		radio_groups(&i.items, out);
	}
}

/// Draws `local.shown` open and every other menu closed.
fn show<A: 'static>(ui: &mut Ui<A>, local: &Local) {
	for part in &local.parts {
		let open = local.shown.as_deref() == Some(part.id.as_str());
		ui.toggle_class(part.wrap, "open", open);
		ui.set_attr(part.title, "aria-expanded", if open { "true" } else { "false" });
	}
	if let Some(root) = local.root {
		ui.toggle_class(root, "open", local.shown.is_some());
	}
}

/// The part of menu `id`.
fn part<'a>(local: &'a Local, id: &str) -> Option<&'a Part> {
	local.parts.iter().find(|p| p.id == id)
}

/// Queues `toggle {item, open}` for menubar `node`.
fn toggled(st: &mut State, node: &str, item: &str, open: bool) {
	st.event(json!({ "ev": "toggle", "id": node, "item": item, "open": open }));
	st.dirty = true;
}

/// Shows menu `id` open, as the pointer did: closes any other, and arms
/// the light dismiss of its box.
fn open_menu<A: HasUi>(
	st: &mut State,
	ui: &mut Ui<A>,
	rc: &Rc<RefCell<State>>,
	local: &Rc<RefCell<Local>>,
	node: &str,
	id: &str,
) {
	let wrap = {
		let mut l = local.borrow_mut();
		l.shown = Some(id.to_owned());
		show(ui, &l);
		part(&l, id).map(|p| p.wrap)
	};
	toggled(st, node, id, true);
	if let Some(wrap) = wrap {
		dismiss(ui, rc, local, wrap, node, id);
	}
}

/// Closes menu `id` when it is the one shown; whether it was.
fn close_menu<A: 'static>(ui: &mut Ui<A>, local: &Rc<RefCell<Local>>, id: &str) -> bool {
	let mut l = local.borrow_mut();
	if l.shown.as_deref() != Some(id) {
		return false;
	}
	l.shown = None;
	show(ui, &l);
	true
}

/// Closes menu `id`'s box `wrap` on a press outside it (another title, the
/// bar's padding, anything else), as a click on its title would. A stale
/// registration (the bar switched menus since) leaves the bar alone.
fn dismiss<A: HasUi>(
	ui: &mut Ui<A>,
	rc: &Rc<RefCell<State>>,
	local: &Rc<RefCell<Local>>,
	wrap: NodeId,
	node: &str,
	id: &str,
) {
	let (rc, local, node, id) = (Rc::clone(rc), Rc::clone(local), node.to_owned(), id.to_owned());
	ui.light_dismiss(wrap, None, move |app: &mut A| {
		let ui = app.ui();
		if !ui.contains(wrap) || !close_menu(ui, &local, &id) {
			return;
		}
		if let Ok(mut st) = rc.try_borrow_mut() {
			toggled(&mut st, &node, &id, false);
		}
	});
}

/// Appends a `<tag class=class>` to `parent`.
fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let n = ui.create(tag);
	ui.add_class(n, class);
	ui.append(parent, n);
	n
}

/// Builds or patches a `menubar` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let root = m.el;
	let id = node.id();
	let p = Props(node.props());
	let mut bar = parse_menus(p);
	let state = m.state::<Bar>();
	let local = Rc::clone(&state.local);
	if !state.attached {
		state.attached = true;
		let (rc, local, node) = (Rc::clone(cx.rc), Rc::clone(&local), id.to_owned());
		stencil_kit::MenuBar::attach(cx.ui, root, move |app: &mut A, title| {
			let id = local
				.borrow()
				.parts
				.iter()
				.find(|part| part.title == title)
				.map(|part| part.id.clone());
			if let Some(id) = id
				&& local.borrow().shown.as_deref() != Some(id.as_str())
				&& let Ok(mut st) = rc.try_borrow_mut()
				&& st.listens
			{
				open_menu(&mut st, app.ui(), &rc, &local, &node, &id);
			}
		});
	}
	settle(&mut local.borrow_mut(), p, &mut bar, root);

	let ui = &mut *cx.ui;
	let pill = p.str("variant") == Some("pill");
	ui.set_attr(root, "data-variant", if pill { "pill" } else { "strip" });
	ui.set_attr(root, "role", "menubar");
	ui.clear_children(root);
	if let Some(icon) = p.str("icon").and_then(icons::named) {
		let mark = el(ui, root, Tag::Span, "sf-mb-mark");
		ui.set_attr(mark, "aria-hidden", "true");
		chips::append_icon(ui, mark, icon);
	}
	for mb in &bar {
		draw_menu(cx, &local, root, id, mb, p.str("active"));
	}

	let shown = {
		let l = local.borrow();
		show(cx.ui, &l);
		l.shown
			.clone()
			.and_then(|s| part(&l, &s).map(|p| (s, p.wrap)))
	};
	if let Some((open, wrap)) = shown
		&& cx.st.listens
	{
		dismiss(cx.ui, cx.rc, &local, wrap, id, &open);
	}
}

/// Takes the props into `local` before a redraw: a changed `open` wins
/// over the pointer, a changed `checked` drops its flips, which apply to
/// `bar`'s rows.
fn settle(l: &mut Local, p: Props<'_>, bar: &mut [Menu], root: NodeId) {
	l.root = Some(root);
	let prop = p.str("open").filter(|o| !o.is_empty());
	if prop != l.prop.as_deref() {
		l.prop = prop.map(str::to_owned);
		l.shown.clone_from(&l.prop);
	}
	if l
		.shown
		.as_deref()
		.is_some_and(|s| !bar.iter().any(|mb| mb.id == s))
	{
		l.shown = None;
	}
	let mut drawn = Vec::new();
	for mb in bar.iter() {
		marks(&mb.items, &mut drawn);
	}
	if drawn != l.marks {
		l.checks.clear();
		l.radios.clear();
		l.marks = drawn;
	}
	for mb in bar.iter_mut() {
		apply(&mut mb.items, l, &mb.id);
	}
	l.parts.clear();
}

/// Draws menu `mb`'s title and popover into bar element `root`, with its
/// handlers; `active` is the open menu's highlighted row.
fn draw_menu<A: HasUi>(
	cx: &mut Cx<'_, A>,
	local: &Rc<RefCell<Local>>,
	root: NodeId,
	node: &str,
	mb: &Menu,
	active: Option<&str>,
) {
	let ui = &mut *cx.ui;
	let wrap = el(ui, root, Tag::Span, "sf-mb-menu");
	ui.set_attr(wrap, "data-menu", mb.id.clone());
	let title = el(ui, wrap, Tag::Span, "sf-mb-title");
	stencil_kit::MenuBar::title(ui, title, local.borrow().parts.is_empty());
	ui.append_text(title, &mb.label);
	local
		.borrow_mut()
		.parts
		.push(Part { id: mb.id.clone(), wrap, title });

	cx.on(title, EventKind::PointerDown, |_: &mut State, _ui, ev| {
		if ev.button == PointerButton::Primary {
			ev.keep_focus();
		}
	});
	let (rc, tl, nid, mid) = (Rc::clone(cx.rc), Rc::clone(local), node.to_owned(), mb.id.clone());
	cx.on(title, EventKind::Click, move |st, ui, ev| {
		ev.stop();
		if !st.listens {
			return;
		}
		if close_menu(ui, &tl, &mid) {
			toggled(st, &nid, &mid, false);
		} else {
			open_menu(st, ui, &rc, &tl, &nid, &mid);
		}
	});
	// Menubar tracking: while a menu is open, resting on another title
	// switches to it.
	let (rc, tl, nid, mid) = (Rc::clone(cx.rc), Rc::clone(local), node.to_owned(), mb.id.clone());
	cx.on(title, EventKind::PointerEnter, move |st, ui, _| {
		if !st.listens {
			return;
		}
		let switch = tl
			.borrow()
			.shown
			.as_deref()
			.is_some_and(|shown| shown != mid);
		if switch {
			open_menu(st, ui, &rc, &tl, &nid, &mid);
		}
	});

	let mut groups = FxHashMap::default();
	radio_groups(&mb.items, &mut groups);
	let (pl, nid, mid) = (Rc::clone(local), node.to_owned(), mb.id.clone());
	let pick: Pick<A> =
		Rc::new(move |st: &mut State, ui: &mut Ui<A>, act: &str, checked: Option<bool>| {
			if let Some(on) = checked {
				let mut l = pl.borrow_mut();
				match groups.get(act) {
					Some(group) => {
						l.radios
							.entry(mid.clone())
							.or_default()
							.insert(group.clone(), act.to_owned());
					},
					None => {
						l.checks
							.entry(mid.clone())
							.or_default()
							.insert(act.to_owned(), on);
					},
				}
			}
			let mut ev = json!({ "ev": "action", "id": nid, "act": act, "item": mid });
			if let Some(on) = checked {
				ev["checked"] = Value::Bool(on);
			}
			st.event(ev);
			if close_menu(ui, &pl, &mid) {
				toggled(st, &nid, &mid, false);
			}
			st.dirty = true;
		});
	let is_open = local.borrow().shown.as_deref() == Some(mb.id.as_str());
	let opts =
		Opts { variant: Variant::Default, active: active.filter(|_| is_open), end: false };
	menu::open(cx, wrap, &mb.items, opts, pick);
}
