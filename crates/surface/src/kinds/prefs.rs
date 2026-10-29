//! `prefs` (`docs/src/elements/work.md`): the program's settings drawn as
//! the kit Preferences page (`crates/kit/styles/prefs.css`).
//!
//! In a screen surface's `main` it is a full page over the pane; in `layer`
//! (omp's `/settings` over a live session) it is the kit's sheet (`.pf.sheet`:
//! title and close, search, the pages as an icon strip) docked at the pane's
//! right edge, `--tv-aside` wide, the host narrowing the transcript beside it
//! ([`crate::View::aside`]).
//!
//! The kit page ([`stencil_kit::prefs`]) is generic over an app that owns
//! its settings; here the program owns them, so this module builds the same
//! `.pf` DOM from the node's data and sends every pointer action back as a
//! TSP event:
//!
//! - page nav row, search result heading → `action {act:"page", value}`
//!   (nothing for a disabled page);
//! - a control → `change {item: row, value}` (switch `bool`, choice `string`,
//!   number `number`, multi `string[]` in order, Reset `null`); switches and
//!   segments flip at once, the program confirms;
//! - a popup button or text field → `activate {item: row}` (the program opens
//!   its editor, which comes back as `editing`); pointer over a menu option →
//!   `select {item: "row=value"}` (live preview); a click outside an open menu
//!   → `action {act:"close", value: row}`;
//! - an `action` control → `action {act, value: row}`; `esc` → `action
//!   {act:"close"}`; a click on a row off its control → `select {item: row}`.
//! - any click while the document's focus is a field outside the page (the
//!   composer beside the sheet) first sends `focus` for the page, so the keys
//!   come back to it.
//!
//! Keys stay the program's: `focus` (a row id, or a section id while the
//! program's section rail has focus) draws the focus ring and scrolls there;
//! `editing` opens a row's menu with the program's highlighted option, or
//! shows a text row's draft with a caret.
//!
//! The document rebuilds when its structure changes (page, query, the
//! sections' rows); otherwise rows patch in place so switches slide. Below
//! [`RAIL_BELOW`] px the page's nav collapses to an icon rail (`.pf.rail`).
//!
//! Children are previews placed by `role`: `omp.prefs.preview.status` after
//! the `status-line` section, `omp.prefs.editor` in a glass card over the
//! page (sub-editors without a native control) and a `picker` (a large
//! choice's submenu) in that same card, anything else after the sections.
//!
//! DOM: `div.sf-prefs > div.pf.on[.rail|.sheet] > [nav.pf-nav >
//! (div.pf-brand > (…, button.pf-close), div.pf-search, div.pf-groups),
//! div.pf-scroll > div.pf-doc, div.pf-top, div.pf-editor]` (the sheet shows
//! `.pf-close`, the page `.pf-top`).

use rustc_hash::FxHashMap;
use serde_json::{Map, Value, json};
use stencil_term::{Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, HasUi, NodeId, ScrollBlock, Tag, Ui,
	css::{Length, Property},
	paint::client_rect,
};

use super::{
	chips::{append_icon, keycap},
	editor::utf16_to_byte,
};
use crate::{
	icons,
	props::Props,
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// Page width (px) below which the nav collapses to an icon rail.
const RAIL_BELOW: f32 = 760.0;
/// Most options a choice shows as segments (`style: "auto"`).
const SEG_MAX_OPTIONS: usize = 4;
/// Most label characters, all options together, a segmented choice takes.
const SEG_MAX_CHARS: usize = 28;
/// The preview role placed after the status-line section.
const ROLE_STATUS: &str = "omp.prefs.preview.status";
/// The section the status preview follows.
const STATUS_SECTION: &str = "status-line";
/// The role of a sub-editor shown over the page.
const ROLE_EDITOR: &str = "omp.prefs.editor";

/// A drawn prefs page.
#[derive(Default)]
struct Pf {
	/// `.pf`.
	root:     Option<NodeId>,
	/// `.pf-brand` title text holder.
	title:    Option<NodeId>,
	/// `.pf-search` query holder.
	query:    Option<NodeId>,
	/// `.pf-groups`.
	groups:   Option<NodeId>,
	/// `.pf-scroll`.
	scroll:   Option<NodeId>,
	/// `.pf-doc`.
	doc:      Option<NodeId>,
	/// `.pf-editor` (sub-editor children).
	editor:   Option<NodeId>,
	/// `.pf-preview` of the status-line section, when drawn.
	preview:  Option<NodeId>,
	/// `.pf-extra` (other children), when drawn.
	extra:    Option<NodeId>,
	/// The nav drawn: pages JSON and current page.
	nav:      Option<(Value, String)>,
	/// The document structure drawn (see [`structure`]).
	shape:    Option<String>,
	/// Page and query of the document drawn (a change re-runs `arrive`).
	place:    Option<(String, String)>,
	/// Rows drawn by id: element and the row JSON drawn.
	rows:     FxHashMap<String, (NodeId, Value)>,
	/// Section title elements by section id.
	sections: FxHashMap<String, NodeId>,
	/// The element with the focus ring and its id.
	focus:    Option<(String, NodeId)>,
	/// The focus id last scrolled to.
	revealed: Option<String>,
	/// The `editing` JSON drawn.
	editing:  Value,
	/// Whether the pointer handlers are attached.
	bound:    bool,
	/// The page height set (px).
	height:   f32,
	/// The open choice menu and the room (CSS px) set on it ([`fit_menu`]).
	menu:     Option<(NodeId, f32)>,
}

/// Builds or patches a prefs page.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if pass.first || m.get::<Pf>().is_none_or(|pf| pf.root.is_none()) {
		build(cx, node, m);
	}
	if pass.props {
		patch(cx, node, m);
	}
	place_children(cx, node, m);
	m.fit = Some(FitWhen { resize: true, always: true, ..FitWhen::default() });
}

/// Sizes the page to its host (the pane cover of a screen surface, or the
/// layer), collapses the nav on narrow panes and scrolls the focus into
/// view (layout is up to date).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let el = m.el;
	let pf = m.state::<Pf>();
	let Some(root) = pf.root else { return };
	// `main` grows with its content; the page fills what holds `main`.
	let region = cx
		.ui
		.ancestors(el)
		.find(|&n| cx.ui.has_class(n, "sf-region"));
	let host = region.and_then(|r| {
		if cx.ui.has_class(r, "sf-main") {
			cx.ui.parent(r)
		} else {
			Some(r)
		}
	});
	let height = host.map_or_default(|h| cx.ui.client_size(h)[1]);
	if height > 0.0 && (height - pf.height).abs() > 0.5 {
		pf.height = height;
		cx.ui.style(el).set(Property::Height, cx.st.css(height));
	}
	let sheet = region.is_some_and(|r| cx.ui.has_class(r, "sf-layer"));
	if cx.ui.has_class(root, "sheet") != sheet {
		cx.ui.toggle_class(root, "sheet", sheet);
	}
	let rail = !sheet && cx.st.css(cx.ui.client_size(el)[0]) < RAIL_BELOW;
	if cx.ui.has_class(root, "rail") != rail {
		cx.ui.toggle_class(root, "rail", rail);
	}
	fit_menu(cx, pf);
	let focus = pf.focus.clone();
	if focus.as_ref().map(|f| &f.0) != pf.revealed.as_ref() {
		pf.revealed = focus.as_ref().map(|f| f.0.clone());
		if let Some((id, focus_el)) = focus {
			let block = if pf.sections.contains_key(&id) {
				ScrollBlock::Start
			} else {
				ScrollBlock::Nearest
			};
			cx.ui.scroll_into_view(focus_el, block);
		}
	}
}

/// Tells the open choice menu its room (`--pf-room`): from its row's label
/// edge to its button's right edge, which it hangs from. A long option then
/// wraps inside the row instead of spilling past the page's left edge.
fn fit_menu<A: HasUi>(cx: &mut Cx<'_, A>, pf: &mut Pf) {
	let ui = &mut *cx.ui;
	let open = editing_row(&pf.editing)
		.and_then(|id| pf.rows.get(id))
		.and_then(|&(row, _)| {
			Some((find_class(ui, row, "pf-menu")?, find_class(ui, row, "pf-lbl")?))
		});
	let Some((menu, lbl)) = open else {
		pf.menu = None;
		return;
	};
	let Some(pop) = ui.parent(menu) else { return };
	let (pop, lbl) = (client_rect(ui, pop), client_rect(ui, lbl));
	let room = cx.st.css(pop.x + pop.w - lbl.x).floor();
	if pf
		.menu
		.is_some_and(|(m, r)| m == menu && (r - room).abs() < 0.5)
	{
		return;
	}
	pf.menu = Some((menu, room));
	ui.style(menu).var("--pf-room", Length::Px(room));
}

// ------------------------------------------------------------------ build

/// Builds the page skeleton and its (delegated) pointer handlers.
fn build<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let ui = &mut *cx.ui;
	let el = m.el;
	ui.clear_children(el);
	let root = div(ui, el, "pf on");
	let nav = ui.create(Tag::Nav);
	ui.add_class(nav, "pf-nav");
	ui.append(root, nav);
	let brand = div(ui, nav, "pf-brand");
	let mark = span(ui, brand, "pf-mark");
	append_icon(ui, mark, Icon::PiMark);
	let title = span(ui, brand, "pf-brand-t");
	let x = ui.create(Tag::Button);
	ui.add_class(x, "icon-btn");
	ui.add_class(x, "pf-close");
	ui.set_attr(x, "data-act", "close");
	ui.set_attr(x, "title", "Close settings  esc");
	ui.set_attr(x, "aria-label", "Close settings");
	append_icon(ui, x, Icon::X);
	ui.append(brand, x);
	let search = div(ui, nav, "pf-search");
	ui.set_attr(search, "title", "Type to search");
	append_icon(ui, search, Icon::Search);
	let query = span(ui, search, "q");
	let groups = div(ui, nav, "pf-groups");
	let scroll = div(ui, root, "pf-scroll");
	let doc = div(ui, scroll, "pf-doc");
	let top = div(ui, root, "pf-top");
	let close = ui.create(Tag::Button);
	ui.add_class(close, "btn");
	ui.add_class(close, "sm");
	ui.add_class(close, "quiet");
	ui.set_attr(close, "data-act", "close");
	ui.set_attr(close, "title", "Close settings");
	let esc = span(ui, close, "kbd");
	ui.append_text(esc, "esc");
	ui.append_text(close, "Close");
	ui.append(top, close);
	let editor = div(ui, root, "pf-editor");
	*m.state::<Pf>() = Pf {
		root: Some(root),
		title: Some(title),
		query: Some(query),
		groups: Some(groups),
		scroll: Some(scroll),
		doc: Some(doc),
		editor: Some(editor),
		..Pf::default()
	};
	let pf = m.state::<Pf>();
	if !pf.bound {
		pf.bound = true;
		let id = node.id().to_owned();
		let click_id = id.clone();
		cx.on(root, EventKind::Click, move |st, ui, e| on_click(st, ui, e, &click_id, root));
		let move_id = id.clone();
		cx.on(root, EventKind::PointerMove, move |st, ui, e| on_hover(st, ui, e, &move_id));
		cx.on(root, EventKind::PointerDown, move |_st, ui, e| on_grip(ui, e, root));
		cx.on(root, EventKind::PointerUp, move |st, ui, e| on_drop(st, ui, e, &id, root));
	}
}

/// Patches the page to the node's props.
fn patch<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let page = p.str("page").unwrap_or_default().to_owned();
	let typed = p.str("query").unwrap_or_default();
	let query = typed.trim().to_owned();
	let pages = p.get("pages").cloned().unwrap_or(Value::Null);
	let ui = &mut *cx.ui;
	let pf = m.state::<Pf>();
	let (Some(root), Some(title), Some(qel), Some(doc)) = (pf.root, pf.title, pf.query, pf.doc)
	else {
		return;
	};
	ui.set_text(title, p.str("title").unwrap_or("Settings"));
	ui.set_attr(root, "aria-label", p.str("title").unwrap_or("Settings").to_owned());
	// With a caret the program's search field has the keys: draw its text
	// as typed, the caret inside it.
	let cursor = p.count("cursor");
	let shown = if cursor.is_some() {
		typed
	} else {
		query.as_str()
	};
	ui.clear_children(qel);
	if let Some(cursor) = cursor {
		caret_text(ui, qel, typed, cursor);
	}
	if shown.is_empty() {
		ui.append_text(qel, "Search settings");
	} else if cursor.is_none() {
		ui.append_text(qel, shown);
	}
	ui.toggle_class(qel, "ph", shown.is_empty());
	// Search results highlight no page.
	let current = if query.is_empty() {
		page.clone()
	} else {
		String::new()
	};
	if pf
		.nav
		.as_ref()
		.is_none_or(|(v, pg)| *v != pages || *pg != current)
	{
		draw_nav(ui, pf, p, (!current.is_empty()).then_some(current.as_str()));
		pf.nav = Some((pages, current));
	}
	let sections = p.arr("sections");
	let editing = p
		.get("editing")
		.filter(|v| v.is_object())
		.cloned()
		.unwrap_or(Value::Null);
	let shape = structure(&page, &query, sections);
	if pf.shape.as_deref() != Some(shape.as_str()) {
		let place = (page, query.clone());
		let arrive = pf.place.as_ref() != Some(&place);
		pf.editing = editing;
		ui.toggle_class(doc, "arrive", false);
		draw_doc(ui, pf, p, &query);
		if arrive {
			ui.toggle_class(doc, "arrive", true);
			if let Some(scroll) = pf.scroll {
				ui.scroll_to(scroll, 0.0, 0.0, stencil_ui::ScrollBehavior::Instant);
			}
		}
		pf.shape = Some(shape);
		pf.place = Some(place);
		pf.focus = None;
	} else if pf.editing != editing {
		// Rows whose editing state flips redraw below.
		let old = std::mem::replace(&mut pf.editing, editing);
		for id in [editing_row(&old), editing_row(&pf.editing)]
			.into_iter()
			.flatten()
		{
			if let Some((_, drawn)) = pf.rows.get_mut(id) {
				*drawn = Value::Null;
			}
		}
	}
	let terms = terms(&query);
	for sec in sections {
		for row in obj(sec).arr("rows") {
			let Some(id) = row.get("id").and_then(Value::as_str) else {
				continue;
			};
			let Some((el, drawn)) = pf.rows.get(id).cloned() else {
				continue;
			};
			if drawn != *row {
				draw_row(ui, el, row, &pf.editing, &terms);
				pf.rows.insert(id.to_owned(), (el, row.clone()));
			}
		}
	}
	let focus = p.str("focus").map(str::to_owned);
	if pf.focus.as_ref().map(|f| &f.0) != focus.as_ref() {
		if let Some((_, old)) = pf.focus.take() {
			ui.toggle_class(old, "focus", false);
		}
		let el = focus.as_ref().and_then(|f| {
			pf.rows
				.get(f)
				.map(|r| r.0)
				.or_else(|| pf.sections.get(f).copied())
		});
		if let (Some(f), Some(el)) = (focus, el) {
			ui.toggle_class(el, "focus", true);
			pf.focus = Some((f, el));
		}
	}
}

/// The row id `editing` names.
fn editing_row(editing: &Value) -> Option<&str> {
	editing.get("row").and_then(Value::as_str)
}

/// An empty props map.
static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);

/// `v`'s fields (none when it is not an object).
fn obj(v: &Value) -> Props<'_> {
	Props(v.as_object().unwrap_or(&*EMPTY))
}

/// What makes the document rebuild: the page, the query and each section's
/// id, title, page and row ids and control kinds and options.
fn structure(page: &str, query: &str, sections: &[Value]) -> String {
	let mut s = format!("{page}\u{1}{query}");
	for sec in sections {
		let p = obj(sec);
		s.push('\u{2}');
		s.push_str(p.str("id").unwrap_or_default());
		s.push('\u{3}');
		s.push_str(p.str("title").unwrap_or_default());
		s.push('\u{3}');
		s.push_str(p.str("page").unwrap_or_default());
		for row in p.arr("rows") {
			let r = obj(row);
			s.push('\u{4}');
			s.push_str(r.str("id").unwrap_or_default());
			if let Some(c) = r.obj("control") {
				s.push('\u{5}');
				s.push_str(c.str("k").unwrap_or_default());
				if let Some(opts) = c.get("options") {
					s.push_str(&opts.to_string());
				}
			}
		}
	}
	s
}

// -------------------------------------------------------------------- nav

/// Rebuilds the nav's page groups with `page` current.
fn draw_nav<A: 'static>(ui: &mut Ui<A>, pf: &Pf, p: Props<'_>, page: Option<&str>) {
	let Some(into) = pf.groups else { return };
	ui.clear_children(into);
	let mut group: Option<(Option<String>, NodeId)> = None;
	for entry in p.arr("pages") {
		let e = obj(entry);
		let Some(id) = e.str("id") else { continue };
		let name = e.str("group").map(str::to_owned);
		let items = match &group {
			Some((g, items)) if *g == name => *items,
			_ => {
				let g = div(ui, into, "nav-group pf-group");
				if let Some(name) = &name {
					let head = div(ui, g, "nav-head");
					ui.append_text(head, name);
				}
				let items = div(ui, g, "pf-items");
				group = Some((name, items));
				items
			},
		};
		let row = ui.create(Tag::Button);
		ui.add_class(row, "nav-row");
		ui.set_attr(row, "data-act", "page");
		ui.set_attr(row, "data-v", id.to_owned());
		let label = e.str("label").unwrap_or(id);
		ui.set_attr(row, "title", e.str("disabled").unwrap_or(label).to_owned());
		ui.toggle_class(row, "on", page == Some(id));
		ui.toggle_class(row, "off", e.str("disabled").is_some());
		append_icon(
			ui,
			row,
			e.str("icon")
				.and_then(icons::named)
				.unwrap_or(Icon::Sliders),
		);
		let lbl = span(ui, row, "lbl");
		ui.append_text(lbl, label);
		if let Some(n) = e.count("changed").filter(|&n| n > 0) {
			let meta = span(ui, row, "meta pf-changed");
			ui.set_attr(meta, "title", format!("{n} changed from default"));
			ui.append_text(meta, n.format_into(&mut std::fmt::NumBuffer::new()));
		}
		ui.append(items, row);
	}
}

// --------------------------------------------------------------- document

/// Rebuilds the document: the page header and its sections, or search
/// results under their pages' headings.
fn draw_doc<A: 'static>(ui: &mut Ui<A>, pf: &mut Pf, p: Props<'_>, query: &str) {
	let Some(doc) = pf.doc else { return };
	// Placed children survive the rebuild; `place_children` puts them back.
	for slot in [pf.preview, pf.extra].into_iter().flatten() {
		for child in ui.children(slot).to_vec() {
			ui.detach(child);
		}
	}
	ui.clear_children(doc);
	pf.rows.clear();
	pf.sections.clear();
	pf.preview = None;
	pf.extra = None;
	let sections = p.arr("sections");
	let terms = terms(query);
	if query.is_empty() {
		let page = p.str("page").unwrap_or_default();
		let pages = p.arr("pages");
		let at = pages
			.iter()
			.position(|e| e.get("id").and_then(Value::as_str) == Some(page));
		let index = at.unwrap_or(0) + 1;
		let label = at
			.and_then(|i| pages[i].get("label"))
			.and_then(Value::as_str)
			.unwrap_or(page);
		let head = ui.create(Tag::Header);
		ui.add_class(head, "pf-head");
		ui.append(doc, head);
		let eyebrow = div(ui, head, "pf-eyebrow mono");
		ui.append_text(eyebrow, &format!("{index:02} · {label}"));
		let h1 = ui.create(Tag::H1);
		ui.add_class(h1, "pf-title");
		ui.append_text(h1, label);
		ui.append(head, h1);
		if let Some(lead) = p.str("lead").filter(|l| !l.is_empty()) {
			let lp = ui.create(Tag::P);
			ui.add_class(lp, "pf-lead");
			ui.append_text(lp, lead);
			ui.append(head, lp);
		}
		if sections.iter().all(|s| {
			s.get("rows")
				.and_then(Value::as_array)
				.is_none_or(Vec::is_empty)
		}) {
			none(ui, doc, "Nothing to set here", "This page has no settings that apply right now.");
		}
		for sec in sections {
			draw_section(ui, pf, doc, sec, &terms);
		}
		return;
	}
	let hits: usize = sections
		.iter()
		.map(|s| {
			s.get("rows")
				.and_then(Value::as_array)
				.map_or_default(Vec::len)
		})
		.sum();
	let head = ui.create(Tag::Header);
	ui.add_class(head, "pf-head");
	ui.add_class(head, "pf-found");
	ui.append(doc, head);
	let eyebrow = div(ui, head, "pf-eyebrow mono");
	ui.append_text(eyebrow, &format!("Search · {}", count(hits)));
	let h1 = ui.create(Tag::H1);
	ui.add_class(h1, "pf-title");
	ui.append_text(h1, &format!("Settings matching “{query}”"));
	ui.append(head, h1);
	if hits == 0 {
		none(
			ui,
			doc,
			&format!("No settings match “{query}”"),
			"Try a shorter word, or the name of a page.",
		);
		return;
	}
	let mut part: Option<(String, NodeId)> = None;
	for sec in sections {
		let page = sec.get("page").and_then(Value::as_str).unwrap_or_default();
		let body = match &part {
			Some((pg, body)) if pg == page => *body,
			_ => {
				let body = draw_part(ui, doc, p, page);
				part = Some((page.to_owned(), body));
				body
			},
		};
		draw_section(ui, pf, body, sec, &terms);
	}
}

/// A search result page heading (click: open the page; a disabled page's
/// heading is `.off`, titled with the reason, and opens nothing); returns
/// its body.
fn draw_part<A: 'static>(ui: &mut Ui<A>, doc: NodeId, p: Props<'_>, page: &str) -> NodeId {
	let entry = p
		.arr("pages")
		.iter()
		.find(|e| e.get("id").and_then(Value::as_str) == Some(page));
	let e = entry.and_then(Value::as_object).map(Props);
	let sec = ui.create(Tag::Section);
	ui.add_class(sec, "pf-part");
	ui.append(doc, sec);
	let h = ui.create(Tag::Button);
	ui.add_class(h, "pf-part-h");
	ui.set_attr(h, "data-act", "page");
	ui.set_attr(h, "data-v", page.to_owned());
	let disabled = e.and_then(|e| e.str("disabled"));
	if let Some(why) = disabled {
		ui.set_attr(h, "title", why.to_owned());
	}
	ui.toggle_class(h, "off", disabled.is_some());
	append_icon(
		ui,
		h,
		e.and_then(|e| e.str("icon"))
			.and_then(icons::named)
			.unwrap_or(Icon::Sliders),
	);
	let t = span(ui, h, "t");
	ui.append_text(t, e.and_then(|e| e.str("label")).unwrap_or(page));
	append_icon(ui, h, Icon::ChevR);
	ui.append(sec, h);
	div(ui, sec, "pf-part-b")
}

/// The calm empty state: an icon, a line and a hint.
fn none<A: 'static>(ui: &mut Ui<A>, doc: NodeId, title: &str, hint: &str) {
	let n = div(ui, doc, "pf-none");
	let ic = span(ui, n, "pf-none-ic");
	append_icon(ui, ic, Icon::Search);
	let t = div(ui, n, "t");
	ui.append_text(t, title);
	let s = div(ui, n, "s");
	ui.append_text(s, hint);
}

/// A titled card of rows (plus the status preview slot after the status-line
/// section).
fn draw_section<A: 'static>(
	ui: &mut Ui<A>,
	pf: &mut Pf,
	into: NodeId,
	sec: &Value,
	terms: &[String],
) {
	let p = obj(sec);
	let rows = p.arr("rows");
	let id = p.str("id").unwrap_or_default();
	if rows.is_empty() && id != STATUS_SECTION {
		return;
	}
	let el = ui.create(Tag::Section);
	ui.add_class(el, "pf-sec");
	ui.set_attr(el, "data-sec", id.to_owned());
	ui.append(into, el);
	let h2 = ui.create(Tag::H2);
	ui.add_class(h2, "pf-sec-t");
	ui.append_text(h2, p.str("title").unwrap_or_default());
	ui.append(el, h2);
	if !id.is_empty() {
		pf.sections.insert(id.to_owned(), el);
	}
	if !rows.is_empty() {
		let card = div(ui, el, "pf-rows");
		for row in rows {
			let Some(rid) = row.get("id").and_then(Value::as_str) else {
				continue;
			};
			let r = div(ui, card, "pf-row");
			ui.set_attr(r, "data-row", rid.to_owned());
			draw_row(ui, r, row, &pf.editing, terms);
			pf.rows.insert(rid.to_owned(), (r, row.clone()));
		}
	}
	if id == STATUS_SECTION {
		pf.preview = Some(div(ui, el, "pf-preview"));
	}
}

// -------------------------------------------------------------------- rows

/// (Re)draws row `el` from `row`.
fn draw_row<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	row: &Value,
	editing: &Value,
	terms: &[String],
) {
	let r = obj(row);
	let id = r.str("id").unwrap_or_default();
	let ctl = r.obj("control");
	let kind = ctl.and_then(|c| c.str("k")).unwrap_or_default();
	let edit = editing_row(editing) == Some(id);
	let resettable =
		r.str("disabled").is_none_or(str::is_empty) && kind != "action" && kind != "keys";
	// A switch flipping in place keeps its knob's slide.
	if let Some(sw) = find_class(ui, el, "pf-sw")
		&& kind == "switch"
		&& same_frame(ui, el, r)
	{
		let on = ctl.is_some_and(|c| c.flag("on"));
		ui.toggle_class(sw, "on", on);
		ui.set_attr(sw, "aria-checked", on.to_string());
		set_changed(ui, el, r, resettable);
		return;
	}
	// A menu already open (the program moved its highlight) must not pop in
	// again.
	let was_open = find_class(ui, el, "pf-menu").is_some();
	ui.clear_children(el);
	let warning = r.str("warning").filter(|w| !w.is_empty());
	let disabled = r.str("disabled").filter(|d| !d.is_empty());
	ui.toggle_class(el, "warn", warning.is_some());
	ui.toggle_class(el, "off", disabled.is_some());
	ui.toggle_class(el, "editing", edit);
	ui.toggle_class(el, "stack", kind == "multi");
	ui.set_attr(el, "data-sig", frame_sig(r));
	let lbl = div(ui, el, "pf-lbl");
	let t = div(ui, lbl, "t");
	if warning.is_some() {
		let w = append_icon(ui, t, Icon::Warn);
		ui.add_class(w, "pf-warn-ic");
	}
	marked(ui, t, r.str("label").unwrap_or(id), terms);
	if let Some(w) = warning {
		let h = div(ui, lbl, "h pf-warn");
		ui.append_text(h, w);
	}
	if let Some(hint) = r.str("hint").filter(|h| !h.is_empty()) {
		let h = div(ui, lbl, "h");
		marked(ui, h, hint, terms);
	}
	if let Some(d) = disabled {
		let h = div(ui, lbl, "h pf-why");
		ui.append_text(h, d);
		ui.set_attr(el, "title", d.to_owned());
	}
	let slot = div(ui, el, "pf-ctl");
	set_changed(ui, el, r, resettable);
	let Some(c) = ctl else { return };
	let label = r.str("label").unwrap_or(id);
	match kind {
		"switch" => switch(ui, slot, c.flag("on"), label),
		"choice" => {
			choice(ui, slot, c, edit.then_some(editing), label);
			if was_open && let Some(menu) = find_class(ui, slot, "pf-menu") {
				ui.add_class(menu, "still");
			}
		},
		"number" => number(ui, slot, c, label),
		"text" => text_field(ui, slot, c, label, edit.then_some(editing)),
		"keys" => keys(ui, el, slot, c),
		"multi" => multi(ui, slot, c, edit.then_some(editing)),
		"action" => {
			let b = ui.create(Tag::Button);
			ui.add_class(b, "btn");
			ui.add_class(b, "sm");
			ui.set_attr(b, "data-act", "act");
			ui.set_attr(b, "data-a", c.str("act").unwrap_or("edit").to_owned());
			ui.append_text(b, c.str("label").unwrap_or("Edit…"));
			ui.append(slot, b);
		},
		_ => {},
	}
}

/// Everything about a row but a switch's state and the changed flag (which
/// flips with it): when only those changed the switch flips in place.
fn frame_sig(r: Props<'_>) -> String {
	let mut m = r.0.clone();
	m.remove("changed");
	m.remove("defaultLabel");
	if let Some(Value::Object(c)) = m.get_mut("control") {
		c.remove("on");
	}
	Value::Object(m).to_string()
}

/// Shows row `el`'s changed state: the class, the accent dot hung left of
/// the label (its title names the default) and the Reset button before the
/// control.
fn set_changed<A: 'static>(ui: &mut Ui<A>, el: NodeId, r: Props<'_>, resettable: bool) {
	let changed = r.flag("changed");
	ui.toggle_class(el, "changed", changed);
	let dot = ui
		.children(el)
		.iter()
		.copied()
		.find(|&n| !ui.node(n).is_text() && ui.has_class(n, "pf-dot"));
	let slot = ui
		.children(el)
		.iter()
		.copied()
		.find(|&n| !ui.node(n).is_text() && ui.has_class(n, "pf-ctl"));
	let reset = slot
		.and_then(|s| ui.children(s).first().copied())
		.filter(|&n| ui.has_class(n, "pf-reset"));
	match (changed, dot) {
		(true, None) => {
			let dot = ui.create(Tag::Span);
			ui.add_class(dot, "pf-dot");
			let first = ui.children(el).first().copied();
			ui.insert_before(el, dot, first);
			let default = r.str("defaultLabel").unwrap_or_default();
			let title = if default.is_empty() {
				"Changed from default".to_owned()
			} else {
				format!("Changed from default: {default}")
			};
			ui.set_attr(dot, "title", title);
		},
		(false, Some(dot)) => ui.remove(dot),
		_ => {},
	}
	match (changed && resettable, reset, slot) {
		(true, None, Some(slot)) => {
			let reset = ui.create(Tag::Button);
			ui.add_class(reset, "pf-reset");
			ui.set_attr(reset, "data-act", "reset");
			ui.set_attr(reset, "title", "Reset to default");
			ui.append_text(reset, "Reset");
			let first = ui.children(slot).first().copied();
			ui.insert_before(slot, reset, first);
		},
		(false, Some(reset), _) => ui.remove(reset),
		_ => {},
	}
}

/// Whether row `el` was drawn with the same frame as `r` ([`frame_sig`]).
fn same_frame<A: 'static>(ui: &Ui<A>, el: NodeId, r: Props<'_>) -> bool {
	ui.attr(el, "data-sig")
		.and_then(|v| v.text())
		.is_some_and(|s| *s == frame_sig(r))
}

/// The first descendant of `el` with `class` (depth-first).
fn find_class<A: 'static>(ui: &Ui<A>, el: NodeId, class: &str) -> Option<NodeId> {
	for &child in ui.children(el) {
		if ui.node(child).is_text() {
			continue;
		}
		if ui.has_class(child, class) {
			return Some(child);
		}
		if let Some(found) = find_class(ui, child, class) {
			return Some(found);
		}
	}
	None
}

/// `.pf-sw` switch.
fn switch<A: 'static>(ui: &mut Ui<A>, slot: NodeId, on: bool, label: &str) {
	let b = ui.create(Tag::Button);
	ui.add_class(b, "pf-sw");
	ui.toggle_class(b, "on", on);
	ui.set_attr(b, "role", "switch");
	ui.set_attr(b, "aria-checked", on.to_string());
	ui.set_attr(b, "aria-label", label.to_owned());
	ui.set_attr(b, "data-act", "sw");
	let knob = ui.create(Tag::I);
	ui.add_class(knob, "knob");
	ui.append(b, knob);
	ui.append(slot, b);
}

/// One option of a choice or multi control.
struct Opt<'a> {
	value:  &'a str,
	label:  &'a str,
	detail: Option<&'a str>,
}

/// The `options` of control `c`.
fn options(c: Props<'_>) -> Vec<Opt<'_>> {
	c.arr("options")
		.iter()
		.filter_map(|o| {
			let o = Props(o.as_object()?);
			let value = o.str("value")?;
			Some(Opt {
				value,
				label: o.str("label").unwrap_or(value),
				detail: o.str("detail").filter(|d| !d.is_empty()),
			})
		})
		.collect()
}

/// Whether a choice draws as segments: `style` says so, or (`auto`) it has
/// few options with short labels.
fn segmented(style: Option<&str>, labels: &[&str]) -> bool {
	match style {
		Some("segmented") => true,
		Some("menu") => false,
		_ => {
			labels.len() >= 2
				&& labels.len() <= SEG_MAX_OPTIONS
				&& labels.iter().map(|l| l.chars().count()).sum::<usize>() <= SEG_MAX_CHARS
		},
	}
}

/// A choice: `.pf-seg` segments, or a popup button with its menu open
/// while the program edits the row.
fn choice<A: 'static>(
	ui: &mut Ui<A>,
	slot: NodeId,
	c: Props<'_>,
	editing: Option<&Value>,
	label: &str,
) {
	let value = c.str("value").unwrap_or_default();
	let opts = options(c);
	let labels: Vec<&str> = opts.iter().map(|o| o.label).collect();
	if segmented(c.str("style"), &labels) {
		let seg = div(ui, slot, "pf-seg");
		ui.set_attr(seg, "role", "radiogroup");
		ui.set_attr(seg, "aria-label", label.to_owned());
		for o in &opts {
			let b = ui.create(Tag::Button);
			let on = o.value == value;
			ui.toggle_class(b, "on", on);
			ui.set_attr(b, "role", "radio");
			ui.set_attr(b, "aria-checked", on.to_string());
			ui.set_attr(b, "data-act", "seg");
			ui.set_attr(b, "data-v", o.value.to_owned());
			if let Some(d) = o.detail {
				ui.set_attr(b, "title", d.to_owned());
			}
			ui.append_text(b, o.label);
			ui.append(seg, b);
		}
		return;
	}
	let mono = c.flag("mono");
	let wrap = div(ui, slot, "pf-pop");
	let b = ui.create(Tag::Button);
	ui.add_class(b, "btn");
	ui.add_class(b, "sm");
	ui.add_class(b, "pf-pick");
	ui.toggle_class(b, "on", editing.is_some());
	ui.set_attr(b, "data-act", "pick");
	ui.set_attr(b, "aria-haspopup", "menu");
	ui.set_attr(b, "aria-expanded", editing.is_some().to_string());
	let v = span(ui, b, if mono { "v mono" } else { "v" });
	ui.append_text(
		v,
		opts
			.iter()
			.find(|o| o.value == value)
			.map_or(value, |o| o.label),
	);
	append_icon(ui, b, Icon::Chev);
	ui.append(wrap, b);
	let Some(editing) = editing else { return };
	let hi = editing
		.get("option")
		.and_then(Value::as_str)
		.unwrap_or(value);
	let menu = div(ui, wrap, "pop pf-menu");
	ui.set_attr(menu, "role", "menu");
	for o in &opts {
		let mi = ui.create(Tag::Button);
		ui.add_class(mi, "mi");
		ui.toggle_class(mi, "cur", o.value == value);
		ui.toggle_class(mi, "sel", o.value == hi);
		ui.toggle_class(mi, "two", o.detail.is_some());
		ui.set_attr(mi, "role", "menuitemradio");
		ui.set_attr(mi, "aria-checked", (o.value == value).to_string());
		ui.set_attr(mi, "data-act", "opt");
		ui.set_attr(mi, "data-v", o.value.to_owned());
		let check = span(ui, mi, "pf-check");
		if o.value == value {
			append_icon(ui, check, Icon::Check);
		}
		let l = span(ui, mi, "pf-ml");
		let t = span(ui, l, if mono { "t mono" } else { "t" });
		ui.append_text(t, o.label);
		if let Some(d) = o.detail {
			let s = span(ui, l, "d");
			ui.append_text(s, d);
		}
		ui.append(menu, mi);
	}
}

/// The values a stepper steps through: the numeric keys of `labels`
/// (sorted) when given, else `min..=max` by `step` (when both bounds are
/// there and the range is small); empty when free.
fn steps(c: Props<'_>) -> Vec<f64> {
	if let Some(labels) = c.obj("labels") {
		let mut v: Vec<f64> = labels
			.0
			.keys()
			.filter_map(|k| k.parse::<f64>().ok())
			.filter(|v| v.is_finite())
			.collect();
		v.sort_by(f64::total_cmp);
		v.dedup();
		return v;
	}
	Vec::new()
}

/// The next stepper value from `value` in direction `dir` (±1): the next of
/// `steps`, else `value ± step` clamped to `min`/`max`; `None` at an end.
fn step_value(
	value: f64,
	dir: f64,
	steps: &[f64],
	min: Option<f64>,
	max: Option<f64>,
	step: f64,
) -> Option<f64> {
	if !steps.is_empty() {
		return if dir > 0.0 {
			steps.iter().copied().find(|&s| s > value)
		} else {
			steps.iter().rev().copied().find(|&s| s < value)
		};
	}
	let next = (value + dir * step).clamp(min.unwrap_or(f64::MIN), max.unwrap_or(f64::MAX));
	((next - value).abs() > f64::EPSILON).then_some(next)
}

/// A number's label: its `labels` entry, else the number and unit.
fn number_label(c: Props<'_>, value: f64) -> String {
	let key = fmt_num(value);
	if let Some(l) = c.obj("labels").and_then(|l| l.str(&key)) {
		return l.to_owned();
	}
	match c.str("unit").filter(|u| !u.is_empty()) {
		Some(unit) => format!("{key} {unit}"),
		None => key,
	}
}

/// `v` without a trailing `.0`.
fn fmt_num(v: f64) -> String {
	if v.fract() == 0.0 && v.abs() < 1e15 {
		#[expect(clippy::cast_possible_truncation, reason = "integral and below 2^53")]
		let i = v as i64;
		i.to_string()
	} else {
		v.to_string()
	}
}

/// `.pf-step`: − value +; each button carries the value it sets.
fn number<A: 'static>(ui: &mut Ui<A>, slot: NodeId, c: Props<'_>, label: &str) {
	let value = c.num("value").unwrap_or(0.0);
	let steps = steps(c);
	let step = c.num("step").filter(|s| *s > 0.0).unwrap_or(1.0);
	let st = div(ui, slot, "pf-step");
	for (dir, icon, verb) in [(-1.0, Icon::Minus, "Decrease"), (1.0, Icon::Plus, "Increase")] {
		let b = ui.create(Tag::Button);
		let name = format!("{verb} {label}");
		ui.set_attr(b, "aria-label", name.clone());
		ui.set_attr(b, "title", name);
		append_icon(ui, b, icon);
		match step_value(value, dir, &steps, c.num("min"), c.num("max"), step) {
			Some(next) => {
				ui.set_attr(b, "data-act", "step");
				ui.set_attr(b, "data-n", fmt_num(next));
			},
			None => ui.set_attr(b, "disabled", "true"),
		}
		ui.append(st, b);
		if dir < 0.0 {
			let v = span(ui, st, "v mono");
			ui.append_text(v, &number_label(c, value));
		}
	}
}

/// `.pf-in`: the value (dots when secret), or while the program edits the
/// row its draft with a caret at `cursor`. Keys go to the program, so this is
/// a field look, not an input.
fn text_field<A: 'static>(
	ui: &mut Ui<A>,
	slot: NodeId,
	c: Props<'_>,
	label: &str,
	editing: Option<&Value>,
) {
	let f = div(ui, slot, "pf-in");
	ui.toggle_class(f, "mono", c.flag("mono"));
	ui.toggle_class(f, "editing", editing.is_some());
	ui.set_attr(f, "data-act", "text");
	ui.set_attr(f, "role", "textbox");
	ui.set_attr(f, "aria-label", label.to_owned());
	if let Some(e) = editing {
		let draft = e.get("draft").and_then(Value::as_str).unwrap_or_default();
		let cursor = e
			.get("cursor")
			.and_then(Value::as_u64)
			.map_or(usize::MAX, |c| usize::try_from(c).unwrap_or(usize::MAX));
		caret_text(ui, f, draft, cursor);
		return;
	}
	let value = c.str("value").unwrap_or_default();
	if value.is_empty() {
		let ph = span(ui, f, "ph");
		ui.append_text(ph, c.str("placeholder").unwrap_or("Not set"));
	} else if c.flag("secret") {
		let v = span(ui, f, "v secret");
		ui.append_text(v, "••••••••");
		ui.set_attr(f, "title", "Hidden");
	} else {
		let v = span(ui, f, "v");
		ui.append_text(v, value);
		ui.set_attr(f, "title", value.to_owned());
	}
}

/// A shortcut row's keycaps (kit `.pf-key`).
fn keys<A: 'static>(ui: &mut Ui<A>, row: NodeId, slot: NodeId, c: Props<'_>) {
	ui.add_class(row, "pf-key");
	for chord in c.arr("keys") {
		let group = span(ui, slot, "pf-chord");
		for key in chord.as_array().map_or_default(Vec::as_slice) {
			if let Some(k) = key.as_str() {
				let cap = span(ui, group, "kbd");
				ui.append_text(cap, &keycap(k));
			}
		}
	}
}

/// Toggle chips, or for an `ordered` list a reorderable list (grip,
/// position, label, toggle); the program's highlighted option (keyboard
/// editing) gets the focus ring.
fn multi<A: 'static>(ui: &mut Ui<A>, slot: NodeId, c: Props<'_>, editing: Option<&Value>) {
	let values: Vec<&str> = c.arr("values").iter().filter_map(Value::as_str).collect();
	let hi = editing
		.and_then(|e| e.get("option"))
		.and_then(Value::as_str);
	let opts = options(c);
	if !c.flag("ordered") {
		let wrap = div(ui, slot, "pf-chips");
		for o in &opts {
			let on = values.contains(&o.value);
			let b = ui.create(Tag::Button);
			ui.add_class(b, "pf-chip");
			ui.toggle_class(b, "on", on);
			ui.toggle_class(b, "sel", hi == Some(o.value));
			ui.set_attr(b, "role", "checkbox");
			ui.set_attr(b, "aria-checked", on.to_string());
			ui.set_attr(b, "data-act", "chip");
			ui.set_attr(b, "data-v", o.value.to_owned());
			if let Some(d) = o.detail {
				ui.set_attr(b, "title", d.to_owned());
			}
			if on {
				append_icon(ui, b, Icon::Check);
			}
			ui.append_text(b, o.label);
			ui.append(wrap, b);
		}
		return;
	}
	// Enabled ones in their order, then the rest in option order.
	let mut ordered: Vec<&Opt<'_>> = values
		.iter()
		.filter_map(|v| opts.iter().find(|o| o.value == *v))
		.collect();
	ordered.extend(opts.iter().filter(|o| !values.contains(&o.value)));
	let list = div(ui, slot, "pf-order");
	for (i, o) in ordered.iter().enumerate() {
		let on = values.contains(&o.value);
		let it = div(ui, list, "pf-oi");
		ui.toggle_class(it, "on", on);
		ui.toggle_class(it, "sel", hi == Some(o.value));
		ui.set_attr(it, "data-v", o.value.to_owned());
		let grip = span(ui, it, "pf-grip");
		ui.set_attr(grip, "title", "Drag to reorder");
		append_icon(ui, grip, Icon::Grip);
		let n = span(ui, it, "n mono");
		ui.append_text(
			n,
			&if on {
				(i + 1).to_string()
			} else {
				"–".to_owned()
			},
		);
		let l = span(ui, it, "pf-ml");
		let t = span(ui, l, "t");
		ui.append_text(t, o.label);
		if let Some(d) = o.detail {
			let s = span(ui, l, "d");
			ui.append_text(s, d);
		}
		let sw = ui.create(Tag::Button);
		ui.add_class(sw, "pf-sw");
		ui.add_class(sw, "sm");
		ui.toggle_class(sw, "on", on);
		ui.set_attr(sw, "role", "switch");
		ui.set_attr(sw, "aria-checked", on.to_string());
		ui.set_attr(sw, "aria-label", o.label.to_owned());
		ui.set_attr(sw, "data-act", "chip");
		ui.set_attr(sw, "data-v", o.value.to_owned());
		let knob = ui.create(Tag::I);
		ui.add_class(knob, "knob");
		ui.append(sw, knob);
		ui.append(it, sw);
	}
}

// ---------------------------------------------------------------- children

/// Places the preview children by role (see the module docs).
fn place_children<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let (mut status, mut editor, mut extra) = (Vec::new(), Vec::new(), Vec::new());
	for id in node.children() {
		let Some(child) = cx.doc().get(id.as_ref()) else {
			continue;
		};
		let role = child
			.prop("role")
			.and_then(Value::as_str)
			.unwrap_or_default();
		match role {
			ROLE_STATUS => status.push(id.to_string()),
			// A large choice's submenu arrives as a picker sheet.
			_ if role == ROLE_EDITOR || child.kind() == Kind::Picker => editor.push(id.to_string()),
			_ => extra.push(id.to_string()),
		}
	}
	let pf = m.state::<Pf>();
	let (preview, editor_el, doc) = (pf.preview, pf.editor, pf.doc);
	if !extra.is_empty()
		&& pf.extra.is_none()
		&& let Some(doc) = doc
	{
		pf.extra = Some(div(&mut *cx.ui, doc, "pf-extra"));
	}
	let extra_el = m.state::<Pf>().extra;
	let mut kids = Vec::new();
	// Status previews without their section (search, other pages) wait out
	// of the document.
	if let Some(slot) = preview {
		kids.extend(cx.place_children(slot, &status));
	}
	if let Some(slot) = editor_el {
		cx.ui.toggle_class(slot, "on", !editor.is_empty());
		kids.extend(cx.place_children(slot, &editor));
	}
	if let Some(slot) = extra_el {
		kids.extend(cx.place_children(slot, &extra));
	}
	// The view drops the children not placed (a status preview while its
	// section is not shown).
	m.kids = kids;
}

// ------------------------------------------------------------------ events

/// The value of attribute `name` on `el`.
fn attr<A: 'static>(ui: &Ui<A>, el: NodeId, name: &str) -> Option<String> {
	ui.attr(el, name)
		.and_then(|v| v.text())
		.map(|v| v.into_owned())
}

/// `el` and its ancestors up to (not past) `root`.
fn path<A: 'static>(ui: &Ui<A>, el: NodeId, root: NodeId) -> Vec<NodeId> {
	let mut out = vec![el];
	out.extend(ui.ancestors(el).take_while(|&n| n != root));
	out
}

/// The row id around `el`.
fn row_of<A: 'static>(ui: &Ui<A>, el: NodeId, root: NodeId) -> Option<String> {
	path(ui, el, root)
		.into_iter()
		.find_map(|n| attr(ui, n, "data-row"))
}

/// Pointer clicks (see the module docs).
fn on_click<A: 'static>(st: &mut State, ui: &mut Ui<A>, e: &mut Event, id: &str, root: NodeId) {
	// A sheet beside the transcript: a click in it while the keys are in a
	// field outside (the composer) asks for them back before acting.
	let focus_el = st
		.focus
		.as_deref()
		.and_then(|f| st.nodes.get(f))
		.map(|m| m.el);
	if focus_el.is_some_and(|f| f != root && !ui.ancestors(f).any(|n| n == root)) {
		st.event(json!({ "ev": "focus", "id": id }));
	}
	let chain = path(ui, e.target, root);
	let act_el = chain
		.iter()
		.copied()
		.find(|&n| attr(ui, n, "data-act").is_some());
	let row = row_of(ui, e.target, root);
	// A click off an open menu (and off its button) closes it.
	let menu_open = chain.iter().any(|&n| ui.has_class(n, "pf-menu"));
	let open_row = find_class(ui, root, "pf-menu").and_then(|m| row_of(ui, m, root));
	if let Some(open) = &open_row
		&& !menu_open
		&& !(row.as_ref() == Some(open) && act_el.is_some_and(|n| ui.has_class(n, "pf-pick")))
	{
		e.stop();
		st.event(json!({ "ev": "action", "id": id, "act": "close", "value": open }));
		return;
	}
	let Some(el) = act_el else {
		if let Some(row) = row {
			e.stop();
			st.event(json!({ "ev": "select", "id": id, "item": row }));
		}
		return;
	};
	if ui.attr(el, "disabled").is_some()
		|| chain
			.iter()
			.any(|&n| ui.has_class(n, "off") && ui.has_class(n, "pf-row"))
	{
		return;
	}
	let act = attr(ui, el, "data-act").unwrap_or_default();
	let v = attr(ui, el, "data-v");
	e.stop();
	let row = row.unwrap_or_default();
	let ev = match act.as_str() {
		"page" => {
			if ui.has_class(el, "off") {
				return;
			}
			json!({ "ev": "action", "id": id, "act": "page", "value": v })
		},
		"close" => json!({ "ev": "action", "id": id, "act": "close" }),
		"sw" => {
			let on = !ui.has_class(el, "on");
			ui.toggle_class(el, "on", on);
			ui.set_attr(el, "aria-checked", on.to_string());
			st.dirty = true;
			json!({ "ev": "change", "id": id, "item": row, "value": on })
		},
		"seg" => {
			if let Some(seg) = ui.parent(el) {
				for b in ui.children(seg).to_vec() {
					ui.toggle_class(b, "on", b == el);
					ui.set_attr(b, "aria-checked", (b == el).to_string());
				}
			}
			st.dirty = true;
			json!({ "ev": "change", "id": id, "item": row, "value": v })
		},
		"opt" => json!({ "ev": "change", "id": id, "item": row, "value": v }),
		"pick" if ui.has_class(el, "on") => {
			json!({ "ev": "action", "id": id, "act": "close", "value": row })
		},
		"pick" | "text" => json!({ "ev": "activate", "id": id, "item": row }),
		"step" => {
			let n = attr(ui, el, "data-n")
				.and_then(|n| n.parse::<f64>().ok())
				.unwrap_or(0.0);
			json!({ "ev": "change", "id": id, "item": row, "value": n })
		},
		"chip" => {
			let Some(v) = v else { return };
			json!({ "ev": "change", "id": id, "item": row, "value": multi_values(ui, root, &row, Some(&v), None) })
		},
		"act" => json!({ "ev": "action", "id": id, "act": attr(ui, el, "data-a"), "value": row }),
		"reset" => json!({ "ev": "change", "id": id, "item": row, "value": null }),
		_ => return,
	};
	st.event(ev);
}

/// The enabled values of multi row `row` in document order, with `toggle`
/// flipped and `moved` = (dragged, before) moved before that value (or to
/// the end of the enabled ones when `before` is `None`).
fn multi_values<A: 'static>(
	ui: &Ui<A>,
	root: NodeId,
	row: &str,
	toggle: Option<&str>,
	moved: Option<(&str, Option<&str>)>,
) -> Vec<String> {
	let Some(row_el) = find_row(ui, root, row) else {
		return Vec::new();
	};
	let mut items: Vec<(String, bool)> = Vec::new();
	collect_multi(ui, row_el, &mut items);
	for (v, on) in &mut items {
		if Some(v.as_str()) == toggle {
			*on = !*on;
		}
	}
	if let Some((drag, before)) = moved
		&& let Some(from) = items.iter().position(|(v, _)| v == drag)
	{
		let mut item = items.remove(from);
		item.1 = true;
		let to = before
			.and_then(|b| items.iter().position(|(v, _)| v == b))
			.unwrap_or(items.len());
		items.insert(to, item);
	}
	items
		.into_iter()
		.filter(|(_, on)| *on)
		.map(|(v, _)| v)
		.collect()
}

/// Row `row`'s element under `root`.
fn find_row<A: 'static>(ui: &Ui<A>, el: NodeId, row: &str) -> Option<NodeId> {
	for &child in ui.children(el) {
		if ui.node(child).is_text() {
			continue;
		}
		if attr(ui, child, "data-row").as_deref() == Some(row) {
			return Some(child);
		}
		if let Some(found) = find_row(ui, child, row) {
			return Some(found);
		}
	}
	None
}

/// The (value, on) pairs of a multi row's chips or list items, in order.
fn collect_multi<A: 'static>(ui: &Ui<A>, el: NodeId, out: &mut Vec<(String, bool)>) {
	for &child in ui.children(el) {
		if ui.node(child).is_text() {
			continue;
		}
		if ui.has_class(child, "pf-chip") || ui.has_class(child, "pf-oi") {
			if let Some(v) = attr(ui, child, "data-v") {
				out.push((v, ui.has_class(child, "on")));
			}
			continue;
		}
		collect_multi(ui, child, out);
	}
}

/// Pointer over a menu option: preview it once per option.
fn on_hover<A: 'static>(st: &mut State, ui: &mut Ui<A>, e: &Event, id: &str) {
	let Some(mi) = ui
		.inclusive_ancestors(e.target)
		.find(|&n| ui.has_class(n, "mi"))
	else {
		return;
	};
	let Some(menu) = ui.parent(mi).filter(|&m| ui.has_class(m, "pf-menu")) else {
		return;
	};
	if ui.has_class(mi, "sel") {
		return;
	}
	for o in ui.children(menu).to_vec() {
		ui.toggle_class(o, "sel", o == mi);
	}
	st.dirty = true;
	let (Some(v), Some(row)) =
		(attr(ui, mi, "data-v"), ui.ancestors(mi).find_map(|n| attr(ui, n, "data-row")))
	else {
		return;
	};
	st.event(json!({ "ev": "select", "id": id, "item": format!("{row}={v}") }));
}

/// A press on an ordered item's grip starts a drag (remembered on the
/// page).
fn on_grip<A: 'static>(ui: &mut Ui<A>, e: &mut Event, root: NodeId) {
	let chain = path(ui, e.target, root);
	if !chain.iter().any(|&n| ui.has_class(n, "pf-grip")) {
		return;
	}
	let Some(item) = chain.iter().copied().find(|&n| ui.has_class(n, "pf-oi")) else {
		return;
	};
	ui.toggle_class(item, "drag", true);
	e.stop();
}

/// Releasing a dragged item over another moves it before that one (after
/// it when released on its lower half).
fn on_drop<A: 'static>(st: &mut State, ui: &mut Ui<A>, e: &mut Event, id: &str, root: NodeId) {
	let Some(src) = find_class(ui, root, "drag").filter(|&n| ui.has_class(n, "pf-oi")) else {
		return;
	};
	ui.toggle_class(src, "drag", false);
	st.dirty = true;
	let target = path(ui, e.target, root)
		.into_iter()
		.find(|&n| ui.has_class(n, "pf-oi"));
	let (Some(target), Some(list)) = (target, ui.parent(src)) else {
		return;
	};
	if target == src || ui.parent(target) != Some(list) {
		return;
	}
	let r = ui.rect(target);
	let below = e.y > r.y + r.h / 2.0;
	let sibs = ui.children(list).to_vec();
	let at = sibs.iter().position(|&n| n == target).unwrap_or(0);
	let before = if below {
		sibs.get(at + 1).copied()
	} else {
		Some(target)
	};
	let (Some(v), Some(row)) = (attr(ui, src, "data-v"), row_of(ui, src, root)) else {
		return;
	};
	let before_v = before
		.filter(|&b| b != src)
		.and_then(|b| attr(ui, b, "data-v"));
	let values = multi_values(ui, root, &row, None, Some((&v, before_v.as_deref())));
	e.stop();
	st.event(json!({ "ev": "change", "id": id, "item": row, "value": values }));
}

// ----------------------------------------------------------------- helpers

/// Appends a `div` with `classes` (space-separated) to `parent`.
fn div<A: 'static>(ui: &mut Ui<A>, parent: NodeId, classes: &str) -> NodeId {
	el(ui, Tag::Div, parent, classes)
}

/// Appends a `span` with `classes` to `parent`.
fn span<A: 'static>(ui: &mut Ui<A>, parent: NodeId, classes: &str) -> NodeId {
	el(ui, Tag::Span, parent, classes)
}

/// Appends a `tag` element with `classes` to `parent`.
fn el<A: 'static>(ui: &mut Ui<A>, tag: Tag, parent: NodeId, classes: &str) -> NodeId {
	let n = ui.create(tag);
	for c in classes.split_whitespace() {
		ui.add_class(n, c);
	}
	ui.append(parent, n);
	n
}

/// `text` into `parent` as `.pre`, `.pf-caret`, `.post`, the caret at
/// UTF-16 offset `cursor` (clamped): a field the program edits.
fn caret_text<A: 'static>(ui: &mut Ui<A>, parent: NodeId, text: &str, cursor: usize) {
	let (before, after) = text.split_at(utf16_to_byte(text, cursor));
	let b = span(ui, parent, "pre");
	ui.append_text(b, before);
	span(ui, parent, "pf-caret");
	let a = span(ui, parent, "post");
	ui.append_text(a, after);
}

/// The query's words, lowercased.
fn terms(query: &str) -> Vec<String> {
	query.split_whitespace().map(str::to_lowercase).collect()
}

/// `n settings` / `1 setting`.
fn count(n: usize) -> String {
	if n == 1 {
		String::from("1 setting")
	} else {
		format!("{n} settings")
	}
}

/// The byte ranges of `text` that match any of `terms` (case-insensitive,
/// merged, in order).
fn matches(text: &str, terms: &[String]) -> Vec<(usize, usize)> {
	let lower = text.to_lowercase();
	// Lowercasing can change byte lengths; mark only when it did not.
	if lower.len() != text.len() {
		return Vec::new();
	}
	let mut hits: Vec<(usize, usize)> = Vec::new();
	for t in terms.iter().filter(|t| !t.is_empty()) {
		let mut from = 0;
		while let Some(at) = lower[from..].find(t.as_str()) {
			let start = from + at;
			hits.push((start, start + t.len()));
			from = start + t.len();
		}
	}
	hits.sort_unstable();
	let mut merged: Vec<(usize, usize)> = Vec::new();
	for (s, e) in hits {
		match merged.last_mut() {
			Some(last) if s <= last.1 => last.1 = last.1.max(e),
			_ => merged.push((s, e)),
		}
	}
	merged
}

/// Appends `text` to `parent` with the words of `terms` in `<mark>`.
fn marked<A: 'static>(ui: &mut Ui<A>, parent: NodeId, text: &str, terms: &[String]) {
	let mut at = 0;
	for (s, e) in matches(text, terms) {
		if s > at {
			ui.append_text(parent, &text[at..s]);
		}
		let m = el(ui, Tag::Mark, parent, "pf-hit");
		ui.append_text(m, &text[s..e]);
		at = e;
	}
	if at < text.len() {
		ui.append_text(parent, &text[at..]);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn auto_choices_segment_only_when_few_and_short() {
		assert!(segmented(None, &["Unicode", "Nerd", "ASCII"]));
		assert!(!segmented(Some("auto"), &["a", "b", "c", "d", "e"]), "five options take a menu");
		assert!(!segmented(None, &["dark-celestial", "light-celestial"]), "long labels take a menu");
		assert!(!segmented(None, &["only"]), "a single option is no choice");
		assert!(segmented(Some("segmented"), &["a", "b", "c", "d", "e"]));
		assert!(!segmented(Some("menu"), &["on", "off"]));
	}

	#[test]
	fn steppers_walk_labeled_values_numerically_and_stop_at_the_ends() {
		let steps = [1000.0, 2000.0, 10_000.0];
		assert_eq!(step_value(2000.0, 1.0, &steps, None, None, 1.0), Some(10_000.0));
		assert_eq!(step_value(2000.0, -1.0, &steps, None, None, 1.0), Some(1000.0));
		assert_eq!(step_value(10_000.0, 1.0, &steps, None, None, 1.0), None);
		// A value between labels moves to the neighboring label.
		assert_eq!(step_value(1500.0, 1.0, &steps, None, None, 1.0), Some(2000.0));
		assert_eq!(step_value(5.0, 1.0, &[], Some(0.0), Some(5.0), 1.0), None);
		assert_eq!(step_value(4.5, 1.0, &[], Some(0.0), Some(5.0), 1.0), Some(5.0));
	}

	#[test]
	fn labeled_steps_sort_numerically_not_as_text() {
		let map = json!({ "labels": { "200": "a", "1000": "b", "30": "c", "x": "d" } });
		assert_eq!(steps(Props(map.as_object().unwrap())), vec![30.0, 200.0, 1000.0]);
	}

	#[test]
	fn search_marks_merge_overlapping_terms_case_insensitively() {
		let t = terms("them THEME");
		assert_eq!(matches("Dark theme · Theme", &t), vec![(5, 10), (14, 19)]);
	}
}
