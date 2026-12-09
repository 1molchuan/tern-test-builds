//! `prefs` (`docs/src/elements/work.md`): the program's settings drawn as
//! the kit Preferences page (`crates/kit/styles/prefs.css`).
//!
//! In a screen surface's `main` it is a full page over the pane; in `layer`
//! (omp's `/settings` over a live session) it is the kit's sheet (`.pf.sheet`:
//! title and close, search, the pages as an icon strip) docked at the pane's
//! right edge, `--tv-aside` wide, the host narrowing the transcript beside it
//! ([`crate::View::aside`]), or, with [`crate::Env::settings_window`], a
//! window centered over the pane on a dim backdrop (`.sf-prefs.sf-window`,
//! a click on the backdrop closes it) whose pages are a labeled column when
//! it has room (`.pf.sheet.wide`), as Tern's own Settings. On a phone it is a
//! full-width sheet instead, its editors pushed pages ([`super::forms_phone`]).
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
//! shows a text row's draft with a caret. The search field is the program's
//! `input` child in slot `search` when it sends one (omp's
//! `omp.prefs.search`): an input like any other, which takes clicks, native
//! selection and `edit` events, in place of the drawn query.
//!
//! The document rebuilds when its structure changes (page, query, the
//! sections' rows); otherwise rows patch in place so switches slide. Below
//! [`RAIL_BELOW`] px the page's nav collapses to an icon rail (`.pf.rail`).
//!
//! Children are placed by their `slot` ([`slot`]): `section:<id>` after
//! section `<id>` (drawn for them even without rows), `editor` in a glass
//! card over the page (sub-editors without a native control), `search` in the
//! search field, anything else after the sections. Without `slot`, a `picker`
//! (a large choice's submenu) goes in that same card, and omp's roles place
//! its children: `omp.prefs.preview.status` after the `status-line` section,
//! `omp.prefs.editor` over the page, `omp.prefs.search` in the search field.
//!
//! DOM: `div.sf-prefs > div.pf.on[.rail|.sheet] > [nav.pf-nav >
//! (div.pf-brand > (…, button.pf-close), div.pf-search[.has-field] > (…,
//! span.q, div.pf-field), div.pf-groups),
//! div.pf-scroll > div.pf-doc, div.pf-editor]` (page and sheet alike close
//! through `.pf-close`, `esc` named in its tooltip).

use serde_json::{Map, Value, json};
use stencil_hash::HashMap;
use stencil_i18n::tr;
use stencil_kit::{Kbd, keycap, prefs};
use stencil_term::{Document, Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, HasUi, NodeId, ScrollBlock, Tag, Ui,
	css::{Length, Property},
};

use super::{chips::append_icon, editor::utf16_to_byte, forms_phone};
use crate::{
	icons,
	props::Props,
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// Page width (px) below which the nav collapses to an icon rail.
const RAIL_BELOW: f32 = 760.0;
/// Settings window width (px) below which its pages are an icon strip, not a
/// labeled column (Tern's Settings: the column and a document of 500).
const WIDE_BELOW: f32 = 712.0;
/// Most options a choice shows as segments (`style: "auto"`).
const SEG_MAX_OPTIONS: usize = 4;
/// Most label characters, all options together, a segmented choice takes.
const SEG_MAX_CHARS: usize = 28;
/// omp's role of the preview placed after its status-line section.
const ROLE_STATUS: &str = "omp.prefs.preview.status";
/// The section omp's status preview follows.
const STATUS_SECTION: &str = "status-line";
/// omp's role of a sub-editor shown over the page.
const ROLE_EDITOR: &str = "omp.prefs.editor";
/// omp's role of its search field.
const ROLE_SEARCH: &str = "omp.prefs.search";

/// A drawn prefs page.
#[derive(Default)]
struct Pf {
	/// `.pf`.
	root:     Option<NodeId>,
	/// `.pf-brand` title text holder.
	title:    Option<NodeId>,
	/// `.pf-search` query holder.
	query:    Option<NodeId>,
	/// `.pf-search`.
	search:   Option<NodeId>,
	/// `.pf-field` (the `search` child).
	field:    Option<NodeId>,
	/// `.pf-groups`.
	groups:   Option<NodeId>,
	/// `.pf-scroll`.
	scroll:   Option<NodeId>,
	/// `.pf-doc`.
	doc:      Option<NodeId>,
	/// `.pf-editor` (sub-editor children).
	editor:   Option<NodeId>,
	/// `.pf-preview` of each section drawn that children are placed after,
	/// by section id.
	previews: HashMap<String, NodeId>,
	/// The sections children are placed after, as the document was drawn.
	slotted:  Vec<String>,
	/// `.pf-extra` (other children), when drawn.
	extra:    Option<NodeId>,
	/// The nav drawn: pages JSON and current page.
	nav:      Option<(Value, String)>,
	/// The document structure drawn (see [`structure`]).
	shape:    Option<String>,
	/// Page and query of the document drawn (a change re-runs `arrive`).
	place:    Option<(String, String)>,
	/// Rows drawn by id: element and the row JSON drawn.
	rows:     HashMap<String, (NodeId, Value)>,
	/// Section title elements by section id.
	sections: HashMap<String, NodeId>,
	/// The element with the focus ring and its id.
	focus:    Option<(String, NodeId)>,
	/// The focus id last scrolled to.
	revealed: Option<String>,
	/// The page whose nav row was last scrolled into view (the phone's
	/// sideways page strip hides the later pages past its edge).
	shown:    Option<String>,
	/// The `editing` JSON drawn.
	editing:  Value,
	/// Whether the pointer handlers are attached.
	bound:    bool,
	/// The page height set (px).
	height:   f32,
	/// The `scroll-padding-top` set on `.pf-scroll` (CSS px): the wide
	/// window's sticky heading.
	pad:      f32,
	/// The open choice menu and the room (CSS px) set on it ([`fit_menu`]).
	menu:     Option<(NodeId, f32)>,
	/// The phone sheet's parts, drawn on a phone ([`forms_phone::prefs`]).
	phone:    Option<forms_phone::Sheet>,
}

/// Builds or patches a prefs page.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if pass.first || m.get::<Pf>().is_none_or(|pf| pf.root.is_none()) {
		build(cx, node, m);
	}
	let slotted = slotted(cx.doc(), node);
	if pass.props || m.get::<Pf>().is_some_and(|pf| pf.slotted != slotted) {
		patch(cx, node, m, &slotted);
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
	let in_layer = region.is_some_and(|r| cx.ui.has_class(r, "sf-layer"));
	// A settings window covers the layer as its backdrop; the card in it
	// takes its size from the sheet (`.sf-window`).
	let window = in_layer && cx.env.settings_window && !cx.env.phone;
	if cx.ui.has_class(el, "sf-window") != window {
		cx.ui.toggle_class(el, "sf-window", window);
	}
	if window {
		if pf.height > 0.0 {
			pf.height = 0.0;
			cx.ui.style(el).clear(Property::Height);
		}
	} else {
		let height = host.map_or_default(|h| cx.ui.client_size(h).h);
		if height > 0.0 && (height - pf.height).abs() > 0.5 {
			pf.height = height;
			cx.ui.style(el).set(Property::Height, cx.st.css(height));
		}
	}
	// A phone shows the page as its full-width sheet wherever omp draws it
	// (the layer or a screen surface's main region): one head, no rail.
	let sheet = cx.env.phone || in_layer;
	if cx.ui.has_class(root, "sheet") != sheet {
		cx.ui.toggle_class(root, "sheet", sheet);
	}
	let rail = !sheet && cx.st.css(cx.ui.client_size(el).w) < RAIL_BELOW;
	if cx.ui.has_class(root, "rail") != rail {
		cx.ui.toggle_class(root, "rail", rail);
	}
	// A window with room lists its pages as a labeled column beside the
	// document, as Tern's Settings does; narrower, the sheet's icon strip.
	let wide = window && cx.st.css(cx.ui.client_size(root).w) >= WIDE_BELOW;
	if cx.ui.has_class(root, "wide") != wide {
		cx.ui.toggle_class(root, "wide", wide);
	}
	// The wide window's heading sticks over the document's top: the focus
	// scrolls to just below it, not under it.
	let pad = if wide {
		pf.doc
			.and_then(|doc| find_class(cx.ui, doc, "pf-head"))
			.map_or_default(|head| cx.st.css(cx.ui.rect_now(head).h))
	} else {
		0.0
	};
	if (pad - pf.pad).abs() > 0.5
		&& let Some(scroll) = pf.scroll
	{
		pf.pad = pad;
		if pad > 0.0 {
			cx.ui.style(scroll).set(Property::ScrollPaddingTop, pad);
		} else {
			cx.ui.style(scroll).clear(Property::ScrollPaddingTop);
		}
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
	let page = pf.nav.as_ref().map(|(_, page)| page);
	if page != pf.shown.as_ref() {
		pf.shown = page.cloned();
		if let Some(on) = pf.groups.and_then(|groups| find_class(cx.ui, groups, "on")) {
			cx.ui.scroll_into_view(on, ScrollBlock::Nearest);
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
	let (pop, lbl) = (ui.rect_now(pop), ui.rect_now(lbl));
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
	let frame = prefs::page_frame(ui, el);
	let root = frame.root;
	ui.add_class(root, "on");
	let chrome = prefs::page_chrome(ui, &frame);
	append_icon(ui, chrome.mark, Icon::PiMark);
	let title = chrome.title;
	ui.set_attr(chrome.close, "data-act", "close");
	ui.set_attr(chrome.close, "title", tr!("prefs.close_settings_esc"));
	ui.set_attr(chrome.close, "aria-label", tr!("prefs.close_settings"));
	append_icon(ui, chrome.close, Icon::X);
	ui.set_attr(chrome.search, "title", tr!("prefs.type_to_search"));
	append_icon(ui, chrome.search, Icon::Search);
	ui.append(chrome.search, chrome.query);
	let query = chrome.query;
	let field = ui.create(Tag::Div);
	ui.add_class(field, "pf-field");
	ui.append(chrome.search, field);
	let groups = frame.groups;
	let scroll = frame.scroll;
	let doc = frame.doc;
	let editor = chrome.editor;
	let (brand, search) = (frame.brand, chrome.search);
	*m.state::<Pf>() = Pf {
		root: Some(root),
		title: Some(title),
		query: Some(query),
		search: Some(search),
		field: Some(field),
		groups: Some(groups),
		scroll: Some(scroll),
		doc: Some(doc),
		editor: Some(editor),
		..Pf::default()
	};
	let phone = cx.env.phone;
	if phone {
		let sheet = forms_phone::prefs(cx, root, brand, search, scroll);
		m.state::<Pf>().phone = Some(sheet);
	}
	let pf = m.state::<Pf>();
	if !pf.bound {
		pf.bound = true;
		let id = node.id().to_owned();
		let click_id = id.clone();
		cx.on(root, EventKind::Click, move |st, ui, e| {
			on_click(st, ui, e, &click_id, root, phone);
		});
		let move_id = id.clone();
		cx.on(root, EventKind::PointerMove, move |st, ui, e| on_hover(st, ui, e, &move_id));
		cx.on(root, EventKind::PointerDown, move |_st, ui, e| on_grip(ui, e, root));
		let scrim_id = id.clone();
		cx.on(root, EventKind::PointerUp, move |st, ui, e| on_drop(st, ui, e, &id, root));
		// A settings window's backdrop: a click on it closes the window, as a
		// click outside Tern's own Settings does.
		cx.on(el, EventKind::Click, move |st, ui, e| {
			if e.target == el && ui.has_class(el, "sf-window") {
				e.stop();
				st.event(json!({ "ev": "action", "id": scrim_id, "act": "close" }));
			}
		});
	}
}

/// Patches the page to the node's props.
fn patch<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, slotted: &[String]) {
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
	let heading = p
		.str("title")
		.map_or_else(|| tr!("prefs.settings"), std::borrow::Cow::Borrowed);
	ui.set_text(title, &heading);
	ui.set_attr(root, "aria-label", heading.as_ref().to_owned());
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
		ui.append_text(qel, &tr!("prefs.search_settings"));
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
	let shape = structure(&page, &query, sections, slotted);
	if pf.shape.as_deref() != Some(shape.as_str()) {
		let place = (page, query.clone());
		let arrive = pf.place.as_ref() != Some(&place);
		pf.editing = editing;
		slotted.clone_into(&mut pf.slotted);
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
				draw_row(ui, el, row, &pf.editing, &terms, pf.phone.is_some());
				pf.rows.insert(id.to_owned(), (el, row.clone()));
			}
		}
	}
	if let Some(sheet) = pf.phone {
		forms_phone::prefs_patch(ui, sheet, &heading, sections, &query);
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

/// What makes the document rebuild: the page, the query, the sections
/// children are placed after and each section's id, title, page and row ids
/// and control kinds and options.
fn structure(page: &str, query: &str, sections: &[Value], slotted: &[String]) -> String {
	let mut s = format!("{page}\u{1}{query}");
	for id in slotted {
		s.push('\u{6}');
		s.push_str(id);
	}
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
				let items = prefs::nav_group(ui, into, name.as_deref());
				group = Some((name, items));
				items
			},
		};
		let label = e.str("label").unwrap_or(id);
		let row = prefs::nav_item(ui, items, label, |ui, row| {
			append_icon(
				ui,
				row,
				e.str("icon")
					.and_then(icons::named)
					.unwrap_or(Icon::Sliders),
			);
		});
		ui.set_attr(row, "data-act", "page");
		ui.set_attr(row, "data-v", id.to_owned());
		ui.set_attr(row, "title", e.str("disabled").unwrap_or(label).to_owned());
		ui.toggle_class(row, "on", page == Some(id));
		ui.toggle_class(row, "off", e.str("disabled").is_some());
		if let Some(n) = e.count("changed").filter(|&n| n > 0) {
			prefs::nav_changed(ui, row, n);
		}
	}
}

// --------------------------------------------------------------- document

/// Rebuilds the document: the page header and its sections, or search
/// results under their pages' headings.
fn draw_doc<A: 'static>(ui: &mut Ui<A>, pf: &mut Pf, p: Props<'_>, query: &str) {
	let Some(doc) = pf.doc else { return };
	// Placed children survive the rebuild; `place_children` puts them back.
	for slot in pf.previews.values().copied().chain(pf.extra) {
		for child in ui.children(slot).to_vec() {
			ui.detach(child);
		}
	}
	ui.clear_children(doc);
	pf.rows.clear();
	pf.sections.clear();
	pf.previews.clear();
	pf.extra = None;
	let sections = p.arr("sections");
	let terms = terms(query);
	if query.is_empty() {
		let page = p.str("page").unwrap_or_default();
		let pages = p.arr("pages");
		let at = pages
			.iter()
			.position(|e| e.get("id").and_then(Value::as_str) == Some(page));
		let label = at
			.and_then(|i| pages[i].get("label"))
			.and_then(Value::as_str)
			.unwrap_or(page);
		prefs::page_heading(ui, doc, None, label, p.str("lead").filter(|l| !l.is_empty()), false);
		if sections.iter().all(|s| {
			s.get("rows")
				.and_then(Value::as_array)
				.is_none_or(Vec::is_empty)
		}) {
			none(
				ui,
				doc,
				&tr!("prefs.nothing_to_set_here"),
				&tr!("prefs.this_page_has_no_settings_that"),
			);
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
	prefs::page_heading(
		ui,
		doc,
		Some(&tr!("prefs.search_count", total = count(hits))),
		&tr!("prefs.settings_matching", query = query),
		None,
		true,
	);
	if hits == 0 {
		none(
			ui,
			doc,
			&tr!("prefs.no_settings_match", query = query),
			&tr!("prefs.try_a_shorter_word_or_the"),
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
	let (h, body) = prefs::result_part(
		ui,
		doc,
		e.and_then(|e| e.str("label")).unwrap_or(page),
		|ui, h| {
			append_icon(
				ui,
				h,
				e.and_then(|e| e.str("icon"))
					.and_then(icons::named)
					.unwrap_or(Icon::Sliders),
			);
		},
		|ui, h| {
			append_icon(ui, h, Icon::ChevR);
		},
	);
	ui.set_attr(h, "data-act", "page");
	ui.set_attr(h, "data-v", page.to_owned());
	let disabled = e.and_then(|e| e.str("disabled"));
	if let Some(why) = disabled {
		ui.set_attr(h, "title", why.to_owned());
	}
	ui.toggle_class(h, "off", disabled.is_some());
	body
}

/// The calm empty state: an icon, a line and a hint.
fn none<A: 'static>(ui: &mut Ui<A>, doc: NodeId, title: &str, hint: &str) {
	prefs::empty_frame(ui, doc, title, hint, |ui, node| {
		append_icon(ui, node, Icon::Search);
	});
}

/// A titled card of rows, plus the preview slot after it when children are
/// placed there ([`Pf::slotted`]).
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
	let slotted = pf.slotted.iter().any(|s| s == id);
	if rows.is_empty() && !slotted {
		return;
	}
	let el = prefs::section_frame(ui, into, p.str("title").unwrap_or_default());
	ui.set_attr(el, "data-sec", id.to_owned());
	if !id.is_empty() {
		pf.sections.insert(id.to_owned(), el);
	}
	if !rows.is_empty() {
		let card = prefs::section_rows(ui, el);
		for row in rows {
			let Some(rid) = row.get("id").and_then(Value::as_str) else {
				continue;
			};
			let r = prefs::row_frame(ui, card);
			ui.set_attr(r, "data-row", rid.to_owned());
			draw_row(ui, r, row, &pf.editing, terms, pf.phone.is_some());
			pf.rows.insert(rid.to_owned(), (r, row.clone()));
		}
	}
	if slotted {
		let slot = prefs::content_slot(ui, el, prefs::ContentSlot::Preview);
		pf.previews.insert(id.to_owned(), slot);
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
	phone: bool,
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
	let open_menu = find_class(ui, el, "pf-menu");
	let was_open = open_menu.is_some();
	// The rebuilt menu starts at the top; hovering a scrolled one previews an
	// option, which rebuilds it, so its scroll offset carries over.
	let menu_scroll = open_menu.map(|m| ui.node(m).scroll);
	ui.clear_children(el);
	let warning = r.str("warning").filter(|w| !w.is_empty());
	let disabled = r.str("disabled").filter(|d| !d.is_empty());
	ui.toggle_class(el, "warn", warning.is_some());
	ui.toggle_class(el, "off", disabled.is_some());
	ui.toggle_class(el, "editing", edit);
	let summary = phone && kind == "multi" && ctl.is_some_and(forms_phone::summarizes);
	ui.toggle_class(el, "stack", kind == "multi" && !summary);
	ui.set_attr(el, "data-sig", frame_sig(r));
	let (lbl, t, slot) = prefs::row_slots(ui, el);
	if warning.is_some() {
		prefs::row_warning(ui, t, |ui, node| append_icon(ui, node, Icon::Warn));
	}
	marked(ui, t, &sentence_case(r.str("label").unwrap_or(id)), terms);
	if let Some(w) = warning {
		let h = prefs::row_hint(ui, lbl, prefs::RowHint::Warning);
		ui.append_text(h, w);
	}
	if let Some(hint) = r.str("hint").filter(|h| !h.is_empty()) {
		let h = prefs::row_hint(ui, lbl, prefs::RowHint::Description);
		marked(ui, h, hint, terms);
	}
	if let Some(d) = disabled {
		let h = prefs::row_hint(ui, lbl, prefs::RowHint::Disabled);
		ui.append_text(h, d);
		ui.set_attr(el, "title", d.to_owned());
	}
	set_changed(ui, el, r, resettable);
	let Some(c) = ctl else { return };
	let label = r.str("label").unwrap_or(id);
	match kind {
		"switch" => switch(ui, slot, c.flag("on"), label),
		"choice" => {
			choice(ui, slot, c, edit.then_some(editing), label);
			if was_open && let Some(menu) = find_class(ui, slot, "pf-menu") {
				ui.add_class(menu, "still");
				if let Some(at) = menu_scroll {
					ui.set_scroll(menu, at[0], at[1]);
				}
			}
		},
		"number" => number(ui, slot, c, label),
		"text" => text_field(ui, slot, c, label, edit.then_some(editing)),
		"keys" => keys(ui, el, slot, c),
		"multi" if summary => forms_phone::multi(ui, slot, c),
		"multi" => multi(ui, slot, c, edit.then_some(editing)),
		"action" => {
			let b = prefs::action_frame(
				ui,
				slot,
				&c.str("label")
					.map_or_else(|| tr!("prefs.edit"), std::borrow::Cow::Borrowed),
			);
			ui.set_attr(b, "data-act", "act");
			ui.set_attr(b, "data-a", c.str("act").unwrap_or("edit").to_owned());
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
	prefs::changed_frame(
		ui,
		el,
		r.flag("changed"),
		resettable,
		r.str("defaultLabel").unwrap_or_default(),
		|ui, reset| ui.set_attr(reset, "data-act", "reset"),
	);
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
	let b = prefs::switch_frame(ui, slot, on, label);
	ui.set_attr(b, "data-act", "sw");
}

/// One option of a choice or multi control.
type Opt<'a> = prefs::ChoiceOption<'a>;

/// The `options` of control `c`.
fn options(c: Props<'_>) -> Vec<Opt<'_>> {
	c.arr("options")
		.iter()
		.filter_map(|o| {
			let o = Props(o.as_object()?);
			let value = o.str("value")?;
			Some(prefs::ChoiceOption {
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
	let highlight = editing.map(|e| e.get("option").and_then(Value::as_str).unwrap_or(value));
	prefs::choice_frame(
		ui,
		slot,
		prefs::ChoiceData {
			label,
			value,
			options: &opts,
			segmented: segmented(c.str("style"), &labels),
			highlight,
			tabular: c.flag("mono"),
		},
		|ui, node, icon| {
			append_icon(ui, node, match icon {
				prefs::ChoiceIcon::Chevron => Icon::Chev,
				prefs::ChoiceIcon::Check => Icon::Check,
			});
		},
		|ui, node, target| {
			let (action, value) = match target {
				prefs::ChoiceTarget::Segment(value) => ("seg", Some(value)),
				prefs::ChoiceTarget::Picker => ("pick", None),
				prefs::ChoiceTarget::Option(value) => ("opt", Some(value)),
			};
			ui.set_attr(node, "data-act", action);
			if let Some(value) = value {
				ui.set_attr(node, "data-v", value.to_owned());
			}
		},
	);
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
	prefs::stepper_frame(ui, slot, label, &number_label(c, value), |ui, b, direction| {
		let (dir, icon) = match direction {
			prefs::StepDirection::Decrease => (-1.0, Icon::Minus),
			prefs::StepDirection::Increase => (1.0, Icon::Plus),
		};
		append_icon(ui, b, icon);
		match step_value(value, dir, &steps, c.num("min"), c.num("max"), step) {
			Some(next) => {
				ui.set_attr(b, "data-act", "step");
				ui.set_attr(b, "data-n", fmt_num(next));
				// The step that reaches an end (a phone's rigid haptic).
				if step_value(next, dir, &steps, c.num("min"), c.num("max"), step).is_none() {
					ui.set_attr(b, "data-end", "true");
				}
			},
			None => ui.set_attr(b, "disabled", "true"),
		}
	});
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
	let f = prefs::text_frame(ui, slot, label, c.flag("mono"), editing.is_some());
	ui.set_attr(f, "data-act", "text");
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
	prefs::text_value(
		ui,
		f,
		value,
		&c.str("placeholder")
			.map_or_else(|| tr!("prefs.not_set"), std::borrow::Cow::Borrowed),
		c.flag("secret"),
	);
}

/// A shortcut row's keycaps (kit `.pf-key`).
fn keys<A: 'static>(ui: &mut Ui<A>, row: NodeId, slot: NodeId, c: Props<'_>) {
	prefs::key_row(ui, row);
	for chord in c.arr("keys") {
		let group = prefs::chord_frame(ui, row, slot);
		for key in chord.as_array().map_or_default(Vec::as_slice) {
			if let Some(k) = key.as_str() {
				Component::<A>::mount(Kbd::default().key(keycap(k)), ui, group);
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
	prefs::multi_frame(
		ui,
		slot,
		&opts,
		&values,
		hi,
		c.flag("ordered"),
		|ui, node, icon| {
			append_icon(ui, node, match icon {
				prefs::MultiIcon::Check => Icon::Check,
				prefs::MultiIcon::Grip => Icon::Grip,
			});
		},
		|ui, node, value| {
			ui.set_attr(node, "data-act", "chip");
			ui.set_attr(node, "data-v", value.to_owned());
		},
	);
}

// ---------------------------------------------------------------- children

/// Where a child of the page goes.
enum Slot<'a> {
	/// In the card over the page (`editor`).
	Editor,
	/// After the section with this id (`section:<id>`).
	Section(&'a str),
	/// In the search field (`search`).
	Search,
	/// After the sections.
	Extra,
}

/// Where `child` goes: its `slot` prop, else what its omp role or kind
/// means (see the module docs).
fn slot(child: &Node) -> Slot<'_> {
	if let Some(slot) = child.prop("slot").and_then(Value::as_str) {
		return match slot {
			"editor" => Slot::Editor,
			"search" => Slot::Search,
			_ => slot
				.strip_prefix("section:")
				.map_or(Slot::Extra, Slot::Section),
		};
	}
	match child.prop("role").and_then(Value::as_str) {
		Some(ROLE_STATUS) => Slot::Section(STATUS_SECTION),
		Some(ROLE_EDITOR) => Slot::Editor,
		Some(ROLE_SEARCH) => Slot::Search,
		// A large choice's submenu arrives as a picker sheet.
		_ if child.kind() == Kind::Picker => Slot::Editor,
		_ => Slot::Extra,
	}
}

/// The sections `node`'s children are placed after, each once, in order.
fn slotted(doc: &Document, node: &Node) -> Vec<String> {
	let mut out: Vec<String> = Vec::new();
	for child in doc.children(node) {
		if let Slot::Section(id) = slot(child)
			&& !out.iter().any(|s| s == id)
		{
			out.push(id.to_owned());
		}
	}
	out
}

/// Places the preview children by their [`slot`] (see the module docs).
fn place_children<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let mut sections: Vec<(String, Vec<String>)> = Vec::new();
	let (mut editor, mut search, mut extra) = (Vec::new(), Vec::new(), Vec::new());
	for id in node.children() {
		let Some(child) = cx.doc().get(id.as_ref()) else {
			continue;
		};
		match slot(child) {
			Slot::Section(sec) => match sections.iter_mut().find(|(s, _)| s == sec) {
				Some((_, ids)) => ids.push(id.to_string()),
				None => sections.push((sec.to_owned(), vec![id.to_string()])),
			},
			Slot::Editor => editor.push(id.to_string()),
			Slot::Search => search.push(id.to_string()),
			Slot::Extra => extra.push(id.to_string()),
		}
	}
	let pf = m.state::<Pf>();
	let previews: Vec<(NodeId, Vec<String>)> = sections
		.into_iter()
		.filter_map(|(sec, ids)| pf.previews.get(&sec).map(|&slot| (slot, ids)))
		.collect();
	let (editor_el, doc, search_el, field) = (pf.editor, pf.doc, pf.search, pf.field);
	if !extra.is_empty()
		&& pf.extra.is_none()
		&& let Some(doc) = doc
	{
		pf.extra = Some(prefs::content_slot(&mut *cx.ui, doc, prefs::ContentSlot::Extra));
	}
	let extra_el = m.state::<Pf>().extra;
	let mut kids = Vec::new();
	// Previews without their section (search, other pages) wait out of the
	// document.
	for (slot, ids) in previews {
		kids.extend(cx.place_children(slot, &ids));
	}
	if let Some(slot) = editor_el {
		cx.ui.toggle_class(slot, "on", !editor.is_empty());
		if let Some(sheet) = m.state::<Pf>().phone {
			let doc = cx.doc();
			let first = editor.first().map(String::as_str);
			forms_phone::prefs_editor(&mut *cx.ui, sheet, doc, first);
		}
		kids.extend(cx.place_children(slot, &editor));
	}
	if let Some(slot) = extra_el {
		kids.extend(cx.place_children(slot, &extra));
	}
	// The program's search field stands in for the drawn query.
	if let (Some(search_el), Some(slot)) = (search_el, field) {
		let placed = cx.place_children(slot, &search);
		let on = !placed.is_empty();
		if cx.ui.has_class(search_el, "has-field") != on {
			cx.ui.toggle_class(search_el, "has-field", on);
		}
		kids.extend(placed);
	}
	// The view drops the children not placed (a preview while its section
	// is not shown).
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
fn on_click<A: 'static>(
	st: &mut State,
	ui: &mut Ui<A>,
	e: &mut Event,
	id: &str,
	root: NodeId,
	phone: bool,
) {
	if phone {
		forms_phone::step_haptic(st, ui, e.target);
	}
	// A sheet beside the transcript: a click in it while the keys are in a
	// field outside (the composer) asks for them back before acting.
	let focus_el = st
		.editing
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
	// On a phone a row presses as a whole: its one action or summary.
	let act_el = act_el.or_else(|| {
		let row = chain
			.iter()
			.copied()
			.find(|&n| attr(ui, n, "data-row").is_some())?;
		phone.then(|| forms_phone::row_target(ui, row)).flatten()
	});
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
					if ui.has_class(b, "mthumb") {
						continue;
					}
					ui.toggle_class(b, "on", b == el);
					ui.set_attr(b, "aria-checked", (b == el).to_string());
				}
				stencil_kit::slide_thumb(ui, seg);
			}
			st.dirty = true;
			json!({ "ev": "change", "id": id, "item": row, "value": v })
		},
		"opt" => json!({ "ev": "change", "id": id, "item": row, "value": v }),
		"pick" if ui.has_class(el, "on") => {
			json!({ "ev": "action", "id": id, "act": "close", "value": row })
		},
		"pick" | "text" | "ph-more" => json!({ "ev": "activate", "id": id, "item": row }),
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

/// `text` into `parent` as `.pre`, `.pf-caret`, `.post`, the caret at
/// UTF-16 offset `cursor` (clamped): a field the program edits.
fn caret_text<A: 'static>(ui: &mut Ui<A>, parent: NodeId, text: &str, cursor: usize) {
	let (before, after) = text.split_at(utf16_to_byte(text, cursor));
	prefs::caret_frame(ui, parent, before, after);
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
		prefs::match_frame(ui, parent, &text[s..e]);
		at = e;
	}
	if at < text.len() {
		ui.append_text(parent, &text[at..]);
	}
}

/// A Title Case label (`Dark Theme`, `Color-Blind Mode`) in sentence case
/// (`Dark theme`, `Color-blind mode`): every word after the first that is a
/// capital then lower case letters is lowered; acronyms (`MCP`), camel-case
/// names (`OpenAI`) and the first word stay. Same length, so search marks
/// hold.
fn sentence_case(label: &str) -> String {
	let mut out = String::with_capacity(label.len());
	let mut first = true;
	for (i, word) in label.split_inclusive([' ', '-']).enumerate() {
		let body = word.trim_end_matches([' ', '-']);
		let mut chars = body.chars();
		let titled = chars.next().is_some_and(|c| c.is_ascii_uppercase())
			&& body.len() > 1
			&& chars.all(|c| c.is_ascii_lowercase());
		if i > 0 && !first && titled {
			out.push_str(&word.to_ascii_lowercase());
		} else {
			out.push_str(word);
		}
		first = first && body.is_empty();
	}
	out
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
