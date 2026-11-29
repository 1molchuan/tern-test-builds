//! Breadcrumbs (`docs/src/elements/lists.md`): `breadcrumb`, the trail from
//! a root to where the user is, each step a crumb that takes them back.
//!
//! DOM: `div.sf.sf-breadcrumb[data-variant=chevron|path](role=navigation,
//! aria-label="Breadcrumb") > ol.bc-list > li.bc-it[.bc-fold][.open]… >
//! [span.bc-sep(aria-hidden) > (svg.ico | "/")], (button.bc-crumb
//! [data-item][data-href][.cur](aria-current=page) > [span.bc-ic > svg.ico],
//! span.bc-lbl | button.bc-more(aria-haspopup=menu, aria-expanded) > svg.ico,
//! div.sf-menu-pop…)`; the popover is the `menu` kind's ([`menu::open`]),
//! shown while its `li.bc-fold` is `.open`.
//!
//! `chevron` (default) draws sans crumbs with an optional leading icon,
//! chevrons between them and a hover pill; `path` draws a path, `/`
//! between dim parents and a strong leaf (no icons). The last crumb is where
//! the user is: strong, `aria-current="page"`, and inert. With `max`, a trail
//! longer than `max` crumbs keeps the first and the last `max - 1` (only the
//! last when `max` is 1) and folds the middle into a "…" button whose menu
//! lists the hidden crumbs ([`collapse`]).
//!
//! A click on a crumb, or on a folded one in the menu, sends `select` with
//! the crumb's `id` as `item`; ⌘-click on a crumb with an `href` opens the
//! link instead, as the common `href` does. The menu opens and closes
//! locally (a click on "…", a press outside, a pick), remembered until the
//! `open` prop changes, which wins. Keys stay with the program: it drives
//! `open` and `active` (the highlighted crumb, or menu row when folded). A
//! closed or `listen:false` surface draws the trail but neither opens the
//! menu nor sends anything. Labels too long for their crumb lose their middle
//! (`infra-…-eu-west`), cut in [`fit`] from the width the label gets; the
//! full label is then the crumb's tooltip.

use std::{cell::Cell, ops::Range, rc::Rc};

use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, HasUi, NodeId, PointerButton, Tag, Ui};

use crate::{
	icons,
	kinds::{chips, menu},
	props::Props,
	text::{self, Span, Truncate},
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// One step of the trail (an `items` entry).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Crumb {
	/// What `select` names.
	id:    String,
	/// What it shows.
	label: String,
	/// Its leading icon's name (`chevron` only).
	icon:  Option<String>,
	/// A link ⌘-click opens.
	href:  Option<String>,
}

impl Crumb {
	/// Reads an `items` entry; `None` without an `id`. A missing label
	/// shows the id.
	fn parse(v: &Value) -> Option<Self> {
		let p = Props(v.as_object()?);
		let id = match p.get("id")? {
			Value::String(s) => s.clone(),
			Value::Number(n) => n.to_string(),
			_ => return None,
		};
		Some(Self {
			label: p.str("label").map_or_else(|| id.clone(), str::to_owned),
			icon: p.str("icon").filter(|i| !i.is_empty()).map(str::to_owned),
			href: p.str("href").filter(|h| !h.is_empty()).map(str::to_owned),
			id,
		})
	}
}

/// What a breadcrumb draws.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Look {
	/// `path` instead of `chevron`.
	path:   bool,
	/// The trail, root first.
	items:  Vec<Crumb>,
	/// Most crumbs shown before the middle folds.
	max:    Option<usize>,
	/// The program's `open` for the fold's menu.
	open:   Option<bool>,
	/// The program's keyboard cursor: a crumb's id, drawn highlighted (in
	/// the menu when folded).
	active: Option<String>,
}

impl Look {
	/// Reads a breadcrumb's props.
	fn of(p: Props<'_>) -> Self {
		Self {
			path:   p.str("variant") == Some("path"),
			items:  p.arr("items").iter().filter_map(Crumb::parse).collect(),
			max:    p.count("max").filter(|&n| n > 0),
			open:   p.get("open").and_then(Value::as_bool),
			active: p.str("active").map(str::to_owned),
		}
	}
}

/// The crumbs `max` folds out of a trail of `len`: none while it fits (or
/// without a `max`), else the middle, keeping the first crumb and the last
/// `max - 1` (with `max` 1, only the last).
fn collapse(len: usize, max: Option<usize>) -> Range<usize> {
	match max {
		Some(max) if max > 0 && len > max => {
			let head = usize::from(max > 1);
			head..len - (max - head)
		},
		_ => 0..0,
	}
}

/// A label drawn, with its full and shown text.
struct Label {
	/// The `span.bc-lbl`.
	el:    NodeId,
	/// The crumb holding it.
	crumb: NodeId,
	/// The label.
	full:  String,
	/// What it shows (cut in the middle when it did not fit).
	shown: String,
}

/// A breadcrumb's view state.
#[derive(Default)]
struct BcState {
	/// The `ol.bc-list`.
	list:   Option<NodeId>,
	/// What is drawn.
	shown:  Option<Look>,
	/// The labels drawn, in order.
	labels: Vec<Label>,
	/// The pointer's open or close of the fold's menu, until the `open`
	/// prop changes.
	local:  Rc<Cell<Option<bool>>>,
}

/// Builds or patches a `breadcrumb` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let el = m.el;
	if pass.first {
		cx.ui.set_attr(el, "role", "navigation");
		let list = cx.ui.create(Tag::Ol);
		cx.ui.add_class(list, "bc-list");
		cx.ui.append(el, list);
		let st = m.state::<BcState>();
		st.list = Some(list);
		let local = Rc::clone(&st.local);
		bind(cx, node.id(), list, local);
	}
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	// The common props just set (or cleared) `aria-label` from `aria`.
	if p.str("aria").is_none() {
		cx.ui
			.set_attr(el, "aria-label", tr!("breadcrumb.breadcrumb"));
	}
	let look = Look::of(p);
	let st = m.state::<BcState>();
	if st.shown.as_ref() == Some(&look) {
		return;
	}
	let list = st.list.expect("built on the first pass");
	// A changed `open` prop takes over from the pointer.
	if st.shown.as_ref().is_none_or(|s| s.open != look.open) {
		st.local.set(None);
	}
	let local = Rc::clone(&st.local);
	st.labels = draw(cx, node.id(), el, list, &look, &local);
	st.shown = Some(look);
	m.fit = Some(FitWhen { resize: true, ..FitWhen::default() });
}

/// Draws `look` into `list` (breadcrumb `id`'s) and returns its labels;
/// the fold's menu shows as `local` (else the `open` prop) says.
fn draw<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	el: NodeId,
	list: NodeId,
	look: &Look,
	local: &Rc<Cell<Option<bool>>>,
) -> Vec<Label> {
	let ui = &mut *cx.ui;
	ui.set_attr(el, "data-variant", if look.path { "path" } else { "chevron" });
	ui.clear_children(list);
	let len = look.items.len();
	let fold = collapse(len, look.max);
	let mut labels = Vec::with_capacity(len - fold.len());
	let mut first = true;
	for (i, crumb) in look.items.iter().enumerate() {
		if fold.contains(&i) {
			if i == fold.start {
				let li = item(cx.ui, list, look.path, first);
				first = false;
				fold_menu(cx, id, li, look, &look.items[fold.clone()], local);
			}
			continue;
		}
		let ui = &mut *cx.ui;
		let li = item(ui, list, look.path, first);
		first = false;
		let cur = i + 1 == len;
		let b = ui.create(Tag::Button);
		ui.add_class(b, "bc-crumb");
		ui.toggle_class(b, "cur", cur);
		ui.toggle_class(b, "active", !cur && look.active.as_deref() == Some(crumb.id.as_str()));
		ui.set_attr(b, "data-item", crumb.id.clone());
		if cur {
			ui.set_attr(b, "aria-current", "page");
		}
		if let Some(href) = &crumb.href {
			ui.set_attr(b, "data-href", href.clone());
		}
		if let Some(icon) = crumb
			.icon
			.as_deref()
			.and_then(icons::named)
			.filter(|_| !look.path)
		{
			let ic = span(ui, b, "bc-ic");
			ui.set_attr(ic, "aria-hidden", "true");
			chips::append_icon(ui, ic, icon);
		}
		let lbl = span(ui, b, "bc-lbl");
		ui.append_text(lbl, &crumb.label);
		ui.append(li, b);
		labels.push(Label {
			el:    lbl,
			crumb: b,
			full:  crumb.label.clone(),
			shown: crumb.label.clone(),
		});
	}
	labels
}

/// Fills `li` with the "…" button of breadcrumb `id` and the menu of the
/// crumbs `hidden` it folds, open as `local` (else `look.open`) says.
fn fold_menu<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	li: NodeId,
	look: &Look,
	hidden: &[Crumb],
	local: &Rc<Cell<Option<bool>>>,
) {
	let path = look.path;
	let ui = &mut *cx.ui;
	ui.add_class(li, "bc-fold");
	let more = ui.create(Tag::Button);
	ui.add_class(more, "bc-more");
	ui.set_attr(more, "aria-haspopup", "menu");
	let n = hidden.len();
	let name = format!("{n} more {}", if n == 1 { "crumb" } else { "crumbs" });
	ui.set_attr(more, "aria-label", name.clone());
	ui.set_attr(more, "title", name);
	chips::append_icon(ui, more, Icon::More);
	ui.append(li, more);
	let items: Vec<menu::Item> = hidden
		.iter()
		.map(|c| {
			let mut item = menu::Item::new(c.id.clone(), c.label.clone());
			item.icon = c.icon.clone().filter(|_| !path);
			item
		})
		.collect();
	let opts = menu::Opts {
		variant: if path {
			menu::Variant::Dense
		} else {
			menu::Variant::Default
		},
		active: look.active.as_deref(),
		..menu::Opts::default()
	};
	let (bc, picked) = (id.to_owned(), Rc::clone(local));
	let pick = move |st: &mut State, ui: &mut Ui<A>, item: &str, _| {
		picked.set(Some(false));
		show(ui, li, more, false);
		select(st, &bc, item);
	};
	menu::open(cx, li, &items, opts, pick);
	let open = local.get().unwrap_or_else(|| look.open.unwrap_or(false));
	show(cx.ui, li, more, open);
	if open && cx.st.host.listens {
		dismiss(cx.ui, li, more, local);
	}
}

/// Closes the open menu of fold `li` on a press outside it and its "…"
/// button `more`, as the pointer closing it would.
fn dismiss<A: HasUi>(ui: &mut Ui<A>, li: NodeId, more: NodeId, local: &Rc<Cell<Option<bool>>>) {
	let local = Rc::clone(local);
	ui.light_dismiss(li, Some(more), move |app: &mut A| {
		let ui = app.ui();
		if ui.contains(li) && ui.has_class(li, "open") {
			local.set(Some(false));
			show(ui, li, more, false);
		}
	});
}

/// Opens or closes the menu of fold `li` (its "…" button `more`).
fn show<A: 'static>(ui: &mut Ui<A>, li: NodeId, more: NodeId, open: bool) {
	ui.toggle_class(li, "open", open);
	ui.set_attr(more, "aria-expanded", if open { "true" } else { "false" });
}

/// Appends an `li.bc-it` to `list`, with a separator before all but the
/// first.
fn item<A: 'static>(ui: &mut Ui<A>, list: NodeId, path: bool, first: bool) -> NodeId {
	let li = ui.create(Tag::Li);
	ui.add_class(li, "bc-it");
	ui.append(list, li);
	if !first {
		let sep = span(ui, li, "bc-sep");
		ui.set_attr(sep, "aria-hidden", "true");
		if path {
			ui.append_text(sep, "/");
		} else {
			chips::append_icon(ui, sep, Icon::ChevR);
		}
	}
	li
}

/// Appends a `span.<class>` to `parent`.
fn span<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Span);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

/// Handles the trail's clicks: a crumb selects, ⌘ on a linked one opens the
/// link, "…" opens or closes the menu of folded crumbs.
fn bind<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, list: NodeId, local: Rc<Cell<Option<bool>>>) {
	// Pointer-only: a press leaves focus (and keys) with the program.
	cx.on(list, EventKind::PointerDown, |_: &mut State, _ui, ev: &mut Event| {
		if ev.button == PointerButton::Primary {
			ev.keep_focus();
		}
	});
	let id = id.to_owned();
	cx.on(list, EventKind::Click, move |st: &mut State, ui, ev: &mut Event| {
		let Some(hit) = ui
			.inclusive_ancestors(ev.target)
			.take_while(|&n| n != list)
			.find(|&n| ui.has_class(n, "bc-crumb") || ui.has_class(n, "bc-more"))
		else {
			return;
		};
		if ui.has_class(hit, "bc-more") {
			ev.stop();
			let Some(li) = ui.parent(hit) else { return };
			let open = !ui.has_class(li, "open");
			if !st.host.listens && open {
				return;
			}
			local.set(Some(open));
			show(ui, li, hit, open);
			if open {
				dismiss(ui, li, hit, &local);
			}
			return;
		}
		// ⌘ on a linked crumb: the region opens the link.
		if ui.has_class(hit, "cur") || st.link_click(ui, ev).is_some() {
			return;
		}
		let Some(item) = ui
			.attr(hit, "data-item")
			.and_then(|v| v.text())
			.map(|v| v.into_owned())
		else {
			return;
		};
		ev.stop();
		select(st, &id, &item);
	});
}

/// Sends `select` naming crumb `item` of breadcrumb `id`, when its surface
/// listens.
fn select(st: &mut State, id: &str, item: &str) {
	if st.host.listens {
		st.event(json!({ "ev": "select", "id": id, "item": item }));
	}
}

/// Shows the full labels again where [`fit`] cut them, so the next layout
/// measures the width each label wants.
pub fn unfit<A: HasUi>(cx: &mut Cx<'_, A>, m: &mut Mounted) {
	let st = m.state::<BcState>();
	for l in &mut st.labels {
		if l.shown != l.full {
			cx.ui.set_text(l.el, &l.full);
			l.shown.clone_from(&l.full);
			cx.ui.remove_attr(l.crumb, "title");
		}
	}
}

/// Cuts the middle out of every label wider than the room its crumb gets.
///
/// Measured as laid out after [`unfit`]: a first cut by the share of the width
/// that fits, then a character less at a time while the cut text still
/// overflows (sans letters differ in width, so the share alone can clip a
/// glyph).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, m: &mut Mounted) {
	/// Most re-measured shortenings per label.
	const TRIES: usize = 8;
	let st = m.state::<BcState>();
	// Measure every label before cutting any: a cut one gives its room to
	// the others.
	let sizes: Vec<(f32, f32)> = st
		.labels
		.iter()
		.map(|l| (cx.ui.client_size(l.el).w, cx.ui.scroll_size(l.el).w))
		.collect();
	for (l, (room, natural)) in st.labels.iter_mut().zip(sizes) {
		if room <= 0.0 || natural <= room + 0.5 {
			if l.shown != l.full {
				cx.ui.set_text(l.el, &l.full);
				l.shown.clone_from(&l.full);
				cx.ui.remove_attr(l.crumb, "title");
			}
			continue;
		}
		let full = [Span::plain(&l.full)];
		let total = text::width(&full).max(1);
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			clippy::cast_precision_loss,
			reason = "a small positive character count"
		)]
		let mut cols = ((total as f32) * room / natural).floor().max(2.0) as usize;
		for _ in 0..TRIES {
			let shown = text::plain(&text::truncate(&full, cols, Truncate::Middle));
			if shown != l.shown {
				cx.ui.set_text(l.el, &shown);
				l.shown = shown;
				if cols <= 2 {
					break;
				}
				// The room taken before any cut: a cut label's box shrinks with
				// its text, so its own width would never be caught up with.
				cx.ui.flush();
			} else if cols <= 2 {
				break;
			}
			if cx.ui.scroll_size(l.el).w <= room + 0.5 {
				break;
			}
			cols -= 1;
		}
		if cx
			.ui
			.attr(l.crumb, "title")
			.and_then(|v| v.text())
			.as_deref()
			!= Some(l.full.as_str())
		{
			cx.ui.set_attr(l.crumb, "title", l.full.clone());
		}
	}
}
