//! `prefs` (`docs/src/elements/work.md`): the program's settings drawn as
//! the kit Preferences page (`lib/kit/styles/prefs.css`).
//!
//! In a screen surface's `main` it is a full page over the pane; in `layer`
//! (omp's `/settings` over a live session) it is the kit's sheet (`.pf.sheet`:
//! title and close, search, the pages as an icon strip) docked at the pane's
//! right edge, `--tv-aside` wide, the host narrowing the transcript beside it
//! ([`crate::View::aside`]), or, with [`crate::Env::settings_window`], a
//! window centered over the pane on a dim backdrop (`.sf-prefs.sf-window`,
//! a click on the backdrop closes it) whose pages are a labeled column when
//! it has room (`.pf.sheet.wide`), as Tern's own Settings; a single page
//! (`.sf-prefs.single`) has none. On a phone it is a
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
use stencil_term::{Document, Kind, Node, surface::Derived};
use stencil_ui::{
	Document as UiDoc, Event, EventKind, NodeId, ScrollBlock, Tag,
	css::{Length, Property},
};
use tern_icons::Icon;

use super::{chips::append_icon, editor::utf16_to_byte, forms_phone, mention};
use crate::{
	icons,
	props::Props,
	view::{self, Cx, FitWhen, Mounted, Pass, State},
};

/// Page width (px) below which the nav collapses to an icon rail.
const RAIL_BELOW: f32 = 760.0;
/// Settings window width (px) below which its pages are an icon strip, not a
/// labeled column (Tern's Settings: the column and a document of 500).
const WIDE_BELOW: f32 = 712.0;
/// What a pinned section keeps from the page's bottom edge (`.pf-sec.pin`),
/// and what is scrolled to from it.
const PIN_ROOM: f32 = 16.0 + 8.0;
/// Most options a choice shows as segments (`style: "auto"`).
const SEG_MAX_OPTIONS: usize = 4;
/// Most columns the labels of a segmented choice take, all options together
/// (a CJK character two).
const SEG_MAX_COLUMNS: usize = 28;
/// [`SEG_MAX_COLUMNS`] on a phone, whose row also holds Reset.
const SEG_MAX_COLUMNS_PHONE: usize = 20;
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
	root:      Option<NodeId>,
	/// `.pf-brand` title text holder.
	title:     Option<NodeId>,
	/// `.pf-search` query holder.
	query:     Option<NodeId>,
	/// `.pf-search`.
	search:    Option<NodeId>,
	/// `.pf-field` (the `search` child).
	field:     Option<NodeId>,
	/// `.pf-groups`.
	groups:    Option<NodeId>,
	/// `.pf-nav-foot` (the `nav-foot` slot).
	nav_foot:  Option<NodeId>,
	/// `.pf-scroll`.
	scroll:    Option<NodeId>,
	/// `.pf-doc`.
	doc:       Option<NodeId>,
	/// `.pf-bar` (the `head` slot).
	bar:       Option<NodeId>,
	/// Whether a `head` child is present, as the document was drawn.
	has_head:  bool,
	/// `.pf-editor` (sub-editor children).
	editor:    Option<NodeId>,
	/// `.pf-preview` of each section drawn that children are placed after,
	/// by section id.
	previews:  HashMap<String, NodeId>,
	/// The sections children are placed after, as the document was drawn.
	slotted:   Vec<String>,
	/// `.pf-extra` (other children), when drawn.
	extra:     Option<NodeId>,
	/// The nav drawn: pages JSON and current page.
	nav:       Option<(Value, String)>,
	/// The document structure drawn (see [`structure`]).
	shape:     Option<String>,
	/// Page and query of the document drawn (a change re-runs `arrive`).
	place:     Option<(String, String)>,
	/// Rows drawn by id: element and the row JSON drawn.
	rows:      HashMap<String, (NodeId, Value)>,
	/// Section title elements by section id.
	sections:  HashMap<String, NodeId>,
	/// The element with the focus ring and its id.
	focus:     Option<(String, NodeId)>,
	/// The focus id last scrolled to.
	revealed:  Option<String>,
	/// The page whose nav row was last scrolled into view (the phone's
	/// sideways page strip hides the later pages past its edge).
	shown:     Option<String>,
	/// The `editing` JSON drawn.
	editing:   Value,
	/// The labels are drawn as the program wrote them (`labels`).
	written:   bool,
	/// Whether the pointer handlers are attached.
	bound:     bool,
	/// The page height set (px).
	height:    f32,
	/// The `scroll-padding-top` and `-bottom` set on `.pf-scroll` (CSS px):
	/// the wide window's sticky heading, the section pinned below.
	pads:      [f32; 2],
	/// The open choice menu and the room (CSS px) set on it ([`fit_menu`]).
	menu:      Option<(NodeId, f32)>,
	/// The row whose open menu was scrolled into view.
	opened:    Option<String>,
	/// The phone sheet's parts, drawn on a phone ([`forms_phone::prefs`]).
	phone:     Option<forms_phone::Sheet>,
	/// Epoch-stamped props cache.
	props:     Derived<()>,
	/// Generation counter for `build`.
	build_seq: u64,
	/// Generation counter for `query`.
	q_seq:     u64,
	/// Generation counter for `draw_row`.
	row_seq:   u64,
}

/// The phone sheet builds its own header, editor and click targets.
pub fn built_for_other_device(m: &Mounted, phone: bool) -> bool {
	m.get::<Pf>()
		.is_some_and(|pf| pf.root.is_some() && pf.phone.is_some() != phone)
}

/// Builds or patches a prefs page.
pub fn render(cx: &mut Cx<'_>, node: &Node, m: &mut Mounted, pass: Pass) {
	if pass.first || m.get::<Pf>().is_none_or(|pf| pf.root.is_none()) {
		build(cx, node, m);
	}
	let slotted = slotted(cx.doc(), node);
	let has_head = has_head(cx.doc(), node);
	let epoch = cx.doc().node_epoch(node);
	let force = cx.st.look.force;
	let props_due = {
		let pf = m.state::<Pf>();
		if force {
			pf.props.clear();
		}
		let slot_changed = pf.slotted != slotted || pf.has_head != has_head;
		if pf.props.get(epoch).is_none() || slot_changed {
			pf.props.set(epoch, ());
			true
		} else {
			false
		}
	};
	if props_due {
		patch(cx, node, m, &slotted, has_head);
	}
	place_children(cx, node, m);
	m.fit = Some(FitWhen { resize: true, always: true, ..FitWhen::default() });
}

/// Sizes the page to its host (the pane cover of a screen surface, or the
/// layer), collapses the nav on narrow panes and scrolls the focus into
/// view (layout is up to date).
pub fn fit(cx: &mut Cx<'_>, _node: &Node, m: &mut Mounted) {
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
	// The wide window's heading sticks over the document's top, a pinned
	// section over its bottom: what is scrolled to stops short of both.
	let head = pf.doc.filter(|_| wide);
	let head = head.and_then(|doc| find_class(cx.ui, doc, "pf-head"));
	let mut sections = pf.sections.values().copied();
	let pinned = sections.find(|&section| cx.ui.has_class(section, "pin"));
	let stuck =
		[(head, 0.0, Property::ScrollPaddingTop), (pinned, PIN_ROOM, Property::ScrollPaddingBottom)];
	for ((el, room, property), was) in stuck.into_iter().zip(&mut pf.pads) {
		let pad = el.map_or(0.0, |el| cx.st.css(cx.ui.rect_now(el).raw().h) + room);
		if (pad - *was).abs() > 0.5
			&& let Some(scroll) = pf.scroll
		{
			*was = pad;
			if pad > 0.0 {
				cx.ui.style(scroll).set(property, pad);
			} else {
				cx.ui.style(scroll).clear(property);
			}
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
/// wraps inside the row instead of spilling past the page's left edge. A menu
/// that opens past the page's bottom edge scrolls into view.
fn fit_menu(cx: &mut Cx<'_>, pf: &mut Pf) {
	let ui = &mut *cx.ui;
	let edited = editing_row(&pf.editing);
	let open = edited.and_then(|id| pf.rows.get(id)).and_then(|&(row, _)| {
		Some((find_class(ui, row, "pf-menu")?, find_class(ui, row, "pf-lbl")?))
	});
	let Some((menu, lbl)) = open else {
		pf.menu = None;
		pf.opened = None;
		return;
	};
	let Some(pop) = ui.parent(menu) else { return };
	let (pop, lbl) = (ui.rect_now(pop).raw(), ui.rect_now(lbl).raw());
	let room = cx.st.css(pop.x + pop.w - lbl.x).floor();
	let fits = pf
		.menu
		.is_some_and(|(m, r)| m == menu && (r - room).abs() < 0.5);
	if !fits {
		pf.menu = Some((menu, room));
		ui.style(menu).var("--pf-room", Length::Px(room));
	}
	if pf.opened.as_deref() != edited {
		pf.opened = edited.map(str::to_owned);
		ui.scroll_into_view(menu, ScrollBlock::Nearest);
	}
}

// ------------------------------------------------------------------ build

/// Builds the page skeleton and its (delegated) pointer handlers.
fn build(cx: &mut Cx<'_>, node: &Node, m: &mut Mounted) {
	let seq = m.state::<Pf>().build_seq.wrapping_add(1);
	let ui = &mut *cx.ui;
	let el = m.el;
	let staging = ui.create(Tag::Div);
	let frame = prefs::page_frame(ui, staging);
	let root = frame.root;
	ui.detach(root);
	ui.remove(staging);
	#[derive(Clone, Copy, PartialEq, Eq, Hash)]
	struct PageRoot(u64);
	ui.reconcile_children(
		el,
		[(el, PageRoot(seq), root)],
		|doc, parent, _, &r| {
			doc.append(parent, r);
			r
		},
		|_, _, _, _| {},
	);
	ui.add_class(root, "on");
	let chrome = prefs::page_chrome(ui, &frame);
	let acp = node.role() == Some("acp.settings");
	if acp {
		ui.add_class(root, "acp");
		if let Some(app) = cx.env.surfaces.app() {
			ui.set_attr(root, "data-agent", app.to_owned());
		}
	}
	let mark = if acp {
		cx.env
			.surfaces
			.app()
			.and_then(mention::agent)
			.map_or(Icon::Sliders, |(_, icon)| icon)
	} else {
		Icon::PiMark
	};
	append_icon(ui, chrome.mark, mark);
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
	let nav_foot = ui.create(Tag::Div);
	ui.add_class(nav_foot, "pf-nav-foot");
	ui.append(frame.nav, nav_foot);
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
		nav_foot: Some(nav_foot),
		scroll: Some(scroll),
		doc: Some(doc),
		editor: Some(editor),
		build_seq: seq,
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
fn patch(cx: &mut Cx<'_>, node: &Node, m: &mut Mounted, slotted: &[String], has_head: bool) {
	let p = Props(node.props());
	let page = p.str("page").unwrap_or_default().to_owned();
	let typed = p.str("query").unwrap_or_default();
	let query = typed.trim().to_owned();
	let pages = p.get("pages").cloned().unwrap_or(Value::Null);
	let ui = &mut *cx.ui;
	ui.toggle_class(m.el, "single", pages.as_array().is_some_and(|pages| pages.len() == 1));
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
	pf.q_seq = pf.q_seq.wrapping_add(1);
	let q_seq = pf.q_seq;
	let staging = ui.create(Tag::Div);
	if let Some(cursor) = cursor {
		caret_text(ui, staging, typed, cursor);
	}
	if shown.is_empty() {
		ui.append_text(staging, &tr!("prefs.search_settings"));
	} else if cursor.is_none() {
		ui.append_text(staging, shown);
	}
	let q_kids = ui.children(staging).to_vec();
	for &c in &q_kids {
		ui.detach(c);
	}
	ui.remove(staging);
	#[derive(Clone, Copy, PartialEq, Eq, Hash)]
	struct QueryPart(u64, usize);
	ui.reconcile_children(
		qel,
		q_kids
			.into_iter()
			.enumerate()
			.map(|(i, c)| (qel, QueryPart(q_seq, i), c)),
		|doc, parent, _, &c| {
			doc.append(parent, c);
			c
		},
		|_, _, _, _| {},
	);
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
	let shape = structure(&page, &query, sections, slotted, has_head);
	if pf.shape.as_deref() != Some(shape.as_str()) {
		let place = (page, query.clone());
		let arrive = pf.place.as_ref() != Some(&place);
		let was = std::mem::replace(&mut pf.editing, editing);
		slotted.clone_into(&mut pf.slotted);
		pf.has_head = has_head;
		ui.toggle_class(doc, "arrive", false);
		draw_doc(ui, pf, p, &query, arrive);
		// Kept rows whose editing state flips redraw below.
		for id in [editing_row(&was), editing_row(&pf.editing)]
			.into_iter()
			.flatten()
		{
			if let Some((_, drawn)) = pf.rows.get_mut(id) {
				*drawn = Value::Null;
			}
		}
		if arrive {
			ui.toggle_class(doc, "arrive", true);
			if let Some(scroll) = pf.scroll {
				ui.scroll_to(scroll, 0.0, 0.0, stencil_ui::ScrollBehavior::Instant);
			}
		}
		pf.shape = Some(shape);
		pf.place = Some(place);
		// A kept row may still wear the focus: the focus draws again below.
		if let Some((_, old)) = pf.focus.take() {
			ui.toggle_class(old, "focus", false);
		}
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
	let written = p.str("labels") == Some("written");
	if std::mem::replace(&mut pf.written, written) != written {
		for (_, drawn) in pf.rows.values_mut() {
			*drawn = Value::Null;
		}
	}
	let terms = terms(&query);
	let look = Look { terms: &terms, phone: pf.phone.is_some(), written };
	for sec in sections {
		for row in obj(sec).arr("rows") {
			let Some(id) = row.get("id").and_then(Value::as_str) else {
				continue;
			};
			let Some((el, drawn)) = pf.rows.get(id).cloned() else {
				continue;
			};
			if drawn != *row {
				draw_row(ui, el, row, &pf.editing, look, &mut pf.row_seq);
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
fn structure(
	page: &str,
	query: &str,
	sections: &[Value],
	slotted: &[String],
	has_head: bool,
) -> String {
	let mut s = format!("{page}\u{1}{query}\u{7}{}", u8::from(has_head));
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

/// Draws the nav's page groups with `page` current. A run of pages under
/// one name is a group, keyed by the name (a name coming back after another
/// group is a group of its own); a page is keyed by its id and icon: a page
/// kept keeps its row (its focus with it) as another page turns current,
/// and only its label, state and changed count are written again.
fn draw_nav(ui: &mut UiDoc, pf: &Pf, p: Props<'_>, page: Option<&str>) {
	let Some(into) = pf.groups else { return };
	let mut groups: Vec<(Option<String>, Vec<Props<'_>>)> = Vec::new();
	for e in p.arr("pages").iter().map(obj) {
		if e.str("id").is_none() {
			continue;
		}
		let name = e.str("group").map(str::to_owned);
		match groups.last_mut() {
			Some((g, pages)) if *g == name => pages.push(e),
			_ => groups.push((name, vec![e])),
		}
	}
	let names = groups.iter().map(|(name, _)| (name.clone(), name.clone()));
	let drawn =
		view::keyed_rows(ui, into, names, |doc, name| prefs::nav_group(doc, name.as_deref()).0);
	for ((group, _), (_, pages)) in drawn.into_iter().zip(&groups) {
		let Some(&items) = ui.children(group).last() else {
			continue;
		};
		let rows = pages.iter().map(|&e| {
			let id = e.str("id").unwrap_or_default();
			let icon = e
				.str("icon")
				.and_then(icons::named)
				.unwrap_or(Icon::Sliders);
			((id.to_owned(), icon.name()), (e, icon))
		});
		let rows = view::keyed_rows(ui, items, rows, |doc, &(e, icon)| {
			let label = e.str("label").or_else(|| e.str("id")).unwrap_or_default();
			prefs::nav_item(doc, label, |doc, row| {
				append_icon(doc, row, icon);
			})
		});
		for (row, (e, _)) in rows {
			let id = e.str("id").unwrap_or_default();
			let label = e.str("label").unwrap_or(id);
			prefs::set_nav_label(ui, row, label);
			ui.set_attr(row, "data-act", "page");
			ui.set_attr(row, "data-v", id.to_owned());
			ui.set_attr(row, "title", e.str("disabled").unwrap_or(label).to_owned());
			ui.toggle_class(row, "on", page == Some(id));
			ui.toggle_class(row, "off", e.str("disabled").is_some());
			prefs::set_nav_changed(ui, row, e.count("changed").unwrap_or(0));
		}
	}
}

// --------------------------------------------------------------- document

/// What the document shows, in order ([`draw_doc`]).
#[derive(Clone)]
enum Block<'a> {
	/// The page's heading, or a search's.
	Head { eyebrow: Option<String>, title: String, lead: Option<&'a str>, found: bool },
	/// The compact bar directly under the heading (`slot: "head"`).
	Bar,
	/// The calm empty state: a line and a hint.
	Empty { title: String, hint: String },
	/// A titled card of rows, plus its preview slot ([`Pf::slotted`]).
	Section(&'a Value),
	/// A search result page and the sections found on it.
	Part(&'a str, Vec<&'a Value>),
}

/// Draws the document: the page header and its sections, or search
/// results under their pages' headings. Every block is keyed: the heading
/// and empty state by what they say, a section by its id, title and parts,
/// a result page by its page, a row by its id; a block kept keeps its
/// element (the focus and placed children in it), and a row kept keeps its
/// drawing, which the patch after redraws when its value changed. `fresh`:
/// another page or query, whose rows all draw again (their search
/// highlights with them).
fn draw_doc(ui: &mut UiDoc, pf: &mut Pf, p: Props<'_>, query: &str, fresh: bool) {
	let Some(doc) = pf.doc else { return };
	// Placed previews survive their section going; `place_children` puts
	// them back.
	for slot in pf.previews.values().copied().chain(pf.bar) {
		for child in ui.children(slot).to_vec() {
			ui.lift(child);
		}
	}
	let sections = p.arr("sections");
	let slotted = pf.slotted.clone();
	let has_head = pf.has_head;
	let draws = |sec: &Value| {
		let s = obj(sec);
		!s.arr("rows").is_empty() || slotted.iter().any(|id| Some(id.as_str()) == s.str("id"))
	};
	let mut blocks: Vec<((u8, String), Block<'_>)> = Vec::new();
	let mut say = |block| {
		let key = block_key(&block, p, &slotted);
		blocks.push((key, block));
	};
	if query.is_empty() {
		let page = p.str("page").unwrap_or_default();
		let title = p
			.arr("pages")
			.iter()
			.find(|e| e.get("id").and_then(Value::as_str) == Some(page))
			.and_then(|e| e.get("label"))
			.and_then(Value::as_str)
			.unwrap_or(page);
		let lead = p.str("lead").filter(|l| !l.is_empty());
		say(Block::Head { eyebrow: None, title: title.to_owned(), lead, found: false });
		if has_head {
			say(Block::Bar);
		}
		if !sections.iter().any(draws) {
			say(Block::Empty {
				title: tr!("prefs.nothing_to_set_here").into_owned(),
				hint:  tr!("prefs.this_page_has_no_settings_that").into_owned(),
			});
		}
		for sec in sections.iter().filter(|s| draws(s)) {
			say(Block::Section(sec));
		}
	} else {
		let hits: usize = sections
			.iter()
			.map(|s| {
				s.get("rows")
					.and_then(Value::as_array)
					.map_or_default(Vec::len)
			})
			.sum();
		say(Block::Head {
			eyebrow: Some(tr!("prefs.search_count", total = count(hits))),
			title:   tr!("prefs.settings_matching", query = query),
			lead:    None,
			found:   true,
		});
		if hits == 0 {
			say(Block::Empty {
				title: tr!("prefs.no_settings_match", query = query),
				hint:  tr!("prefs.try_a_shorter_word_or_the").into_owned(),
			});
		} else {
			// A run of sections on one page is one result page.
			let mut parts: Vec<(&str, Vec<&Value>)> = Vec::new();
			for sec in sections {
				let page = sec.get("page").and_then(Value::as_str).unwrap_or_default();
				match parts.last_mut() {
					Some((pg, secs)) if *pg == page => secs.push(sec),
					_ => parts.push((page, vec![sec])),
				}
			}
			for (page, secs) in parts {
				say(Block::Part(page, secs));
			}
		}
	}
	let drawn = view::keyed_rows(ui, doc, blocks, |doc, block| match block {
		Block::Head { eyebrow, title, lead, found } => {
			prefs::page_heading(doc, eyebrow.as_deref(), title, *lead, *found)
		},
		Block::Bar => {
			let bar = doc.create(Tag::Div);
			doc.add_class(bar, "pf-bar");
			bar
		},
		Block::Empty { title, hint } => prefs::empty_frame(doc, title, hint, |doc, node| {
			append_icon(doc, node, Icon::Search);
		}),
		Block::Section(sec) => mount_section(doc, sec, &slotted),
		Block::Part(page, _) => mount_part(doc, p, page),
	});
	let old = std::mem::take(&mut pf.rows);
	pf.sections.clear();
	pf.previews.clear();
	pf.bar = None;
	for (el, block) in drawn {
		match block {
			Block::Bar => pf.bar = Some(el),
			Block::Section(sec) => fill_section(ui, pf, el, sec, (&old, fresh)),
			Block::Part(page, secs) => {
				draw_part(ui, el, p, page);
				let Some(&body) = ui.children(el).last() else {
					continue;
				};
				let secs = secs
					.into_iter()
					.filter(|s| draws(s))
					.map(|s| ((2, section_key(s, &slotted)), s));
				let secs =
					view::keyed_rows(ui, body, secs, |doc, sec| mount_section(doc, sec, &slotted));
				for (el, sec) in secs {
					fill_section(ui, pf, el, sec, (&old, fresh));
				}
			},
			Block::Head { .. } | Block::Empty { .. } => {},
		}
	}
}

/// Page `page`'s entry among `p`'s `pages`.
fn page_entry<'a>(p: Props<'a>, page: &str) -> Option<Props<'a>> {
	p.arr("pages")
		.iter()
		.find(|e| e.get("id").and_then(Value::as_str) == Some(page))
		.and_then(Value::as_object)
		.map(Props)
}

/// Builds search result page `page`'s frame (detached): its heading (the
/// page's icon and label, then a chevron) over its body.
fn mount_part(doc: &mut stencil_ui::Document, p: Props<'_>, page: &str) -> NodeId {
	let e = page_entry(p, page);
	let icon = e
		.and_then(|e| e.str("icon"))
		.and_then(icons::named)
		.unwrap_or(Icon::Sliders);
	let label = e.and_then(|e| e.str("label")).unwrap_or(page);
	let (part, ..) = prefs::result_part(
		doc,
		label,
		|doc, h| {
			append_icon(doc, h, icon);
		},
		|doc, h| {
			append_icon(doc, h, Icon::ChevR);
		},
	);
	part
}

/// A search result page heading (click: open the page; a disabled page's
/// heading is `.off`, titled with the reason, and opens nothing).
fn draw_part(ui: &mut UiDoc, part: NodeId, p: Props<'_>, page: &str) {
	let Some(&h) = ui.children(part).first() else {
		return;
	};
	ui.set_attr(h, "data-act", "page");
	ui.set_attr(h, "data-v", page.to_owned());
	let disabled = page_entry(p, page).and_then(|e| e.str("disabled"));
	match disabled {
		Some(why) => ui.set_attr(h, "title", why.to_owned()),
		None => ui.remove_attr(h, "title"),
	}
	ui.toggle_class(h, "off", disabled.is_some());
}

/// What keys `block` ([`draw_doc`]): what a heading or empty state says, a
/// section's [`section_key`], a result page's page with its label and icon.
fn block_key(block: &Block<'_>, p: Props<'_>, slotted: &[String]) -> (u8, String) {
	match block {
		Block::Head { eyebrow, title, lead, found } => {
			(0, format!("{eyebrow:?}\u{1}{title}\u{1}{lead:?}\u{1}{found}"))
		},
		Block::Bar => (4, String::new()),
		Block::Empty { title, hint } => (1, format!("{title}\u{1}{hint}")),
		Block::Section(sec) => (2, section_key(sec, slotted)),
		Block::Part(page, _) => {
			let e = page_entry(p, page);
			let label = e.and_then(|e| e.str("label")).unwrap_or(page);
			let icon = e.and_then(|e| e.str("icon")).unwrap_or_default();
			(3, format!("{page}\u{1}{label}\u{1}{icon}"))
		},
	}
}

/// What keys section `sec`: its id, title, hint and parts (a rows card, a
/// preview slot), the frame [`mount_section`] builds.
fn section_key(sec: &Value, slotted: &[String]) -> String {
	let p = obj(sec);
	let id = p.str("id").unwrap_or_default();
	let rows = !p.arr("rows").is_empty();
	let slot = slotted.iter().any(|s| s == id);
	let (title, hint) = (p.str("title").unwrap_or_default(), p.str("hint").unwrap_or_default());
	format!("{id}\u{1}{title}\u{1}{hint}\u{1}{rows}\u{1}{slot}")
}

/// Builds section `sec`'s frame (detached): its title and hint, then its rows
/// card when it has rows, then its preview slot when children are placed there.
fn mount_section(doc: &mut stencil_ui::Document, sec: &Value, slotted: &[String]) -> NodeId {
	let p = obj(sec);
	let el = prefs::section_frame(
		doc,
		p.str("title").unwrap_or_default(),
		p.str("hint").unwrap_or_default(),
	);
	if !p.arr("rows").is_empty() {
		prefs::section_rows(doc, el);
	}
	let id = p.str("id").unwrap_or_default();
	if slotted.iter().any(|s| s == id) {
		prefs::content_slot(doc, el, prefs::ContentSlot::Preview);
	}
	el
}

/// Fills section `el` from `sec`: its rows keyed by id in its card (a row
/// kept keeps what it drew from `old` unless the document is `fresh`; a new
/// one draws in the patch after), and its preview slot.
fn fill_section(
	ui: &mut UiDoc,
	pf: &mut Pf,
	el: NodeId,
	sec: &Value,
	(old, fresh): (&HashMap<String, (NodeId, Value)>, bool),
) {
	let p = obj(sec);
	let id = p.str("id").unwrap_or_default();
	ui.set_attr(el, "data-sec", id.to_owned());
	ui.toggle_class(el, "pin", p.flag("pin"));
	if !id.is_empty() {
		pf.sections.insert(id.to_owned(), el);
	}
	let rows = p.arr("rows");
	if let (false, Some(card)) = (rows.is_empty(), find_class(ui, el, "pf-rows")) {
		let bare = rows.iter().all(is_bare_cards_row);
		ui.toggle_class(card, "pf-rows-bare", bare);
		let rows = rows
			.iter()
			.filter_map(|row| Some((row.get("id")?.as_str()?.to_owned(), row)));
		let rows = view::keyed_rows(ui, card, rows, |doc, _| prefs::row_frame(doc));
		for (r, row) in rows {
			let Some(rid) = row.get("id").and_then(Value::as_str) else {
				continue;
			};
			ui.set_attr(r, "data-row", rid.to_owned());
			let drawn = old
				.get(rid)
				.filter(|(was, _)| *was == r && !fresh)
				.map_or(Value::Null, |(_, drawn)| drawn.clone());
			pf.rows.insert(rid.to_owned(), (r, drawn));
		}
	}
	if pf.slotted.iter().any(|s| s == id)
		&& let Some(&slot) = ui.children(el).last()
	{
		pf.previews.insert(id.to_owned(), slot);
	}
}

// -------------------------------------------------------------------- rows

/// How the page draws its rows.
#[derive(Clone, Copy)]
struct Look<'a> {
	/// The words of the search, marked in labels and hints.
	terms:   &'a [String],
	/// In the phone's sheet.
	phone:   bool,
	/// The labels keep the case they are written in.
	written: bool,
}

/// (Re)draws row `el` from `row`.
fn draw_row(
	ui: &mut UiDoc,
	el: NodeId,
	row: &Value,
	editing: &Value,
	look: Look<'_>,
	row_seq: &mut u64,
) {
	let Look { terms, phone, written } = look;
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
		&& same_frame(ui, el, r, look)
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
	*row_seq = row_seq.wrapping_add(1);
	let seq = *row_seq;
	let staging = ui.create(Tag::Div);
	let warning = r.str("warning").filter(|w| !w.is_empty());
	let disabled = r.str("disabled").filter(|d| !d.is_empty());
	ui.toggle_class(el, "warn", warning.is_some());
	ui.toggle_class(el, "off", disabled.is_some());
	ui.toggle_class(el, "editing", edit);
	let cards = kind == "choice" && ctl.and_then(|c| c.str("style")) == Some("cards");
	let bare = is_bare_cards_row(row);
	let summary = phone && kind == "multi" && ctl.is_some_and(forms_phone::summarizes);
	let hint = r.str("hint").filter(|h| !h.is_empty());
	let raw_label = r.str("label").filter(|l| !l.is_empty());
	let aria_label = raw_label.unwrap_or(id);
	ui.toggle_class(el, "stack", (kind == "multi" && !summary) || cards);
	ui.toggle_class(el, "pf-cards-row", cards);
	ui.toggle_class(el, "pf-bare", bare);
	ui.toggle_class(
		el,
		"pf-no-lbl",
		raw_label.is_none() && warning.is_none() && hint.is_none() && disabled.is_none(),
	);
	ui.set_attr(el, "data-sig", frame_sig(r, look));
	let (lbl, t, slot) = prefs::row_slots(ui, staging);
	if warning.is_some() {
		prefs::row_warning(ui, t, |ui, node| append_icon(ui, node, Icon::Warn));
	}
	ui.toggle_class(t, "mono", r.flag("mono"));
	if let Some(label) = raw_label {
		if written || r.flag("mono") {
			marked(ui, t, label, terms);
		} else {
			marked(ui, t, &sentence_case(label), terms);
		}
	}
	if let Some(badge) = r.str("badge").filter(|b| !b.is_empty()) {
		let b = ui.create(Tag::Span);
		ui.add_class(b, "pf-badge");
		if let Some(tone) = r.str("badgeTone").filter(|t| !t.is_empty()) {
			ui.set_attr(b, "data-tone", tone.to_owned());
		}
		ui.append_text(b, badge);
		ui.append(t, b);
	}
	if let Some(w) = warning {
		let h = prefs::row_hint(ui, lbl, prefs::RowHint::Warning);
		ui.append_text(h, w);
	}
	if let Some(hint) = hint {
		let h = prefs::row_hint(ui, lbl, prefs::RowHint::Description);
		marked(ui, h, hint, terms);
	}
	if let Some(d) = disabled {
		let h = prefs::row_hint(ui, lbl, prefs::RowHint::Disabled);
		ui.append_text(h, d);
		ui.set_attr(el, "title", d.to_owned());
	}
	set_changed(ui, staging, r, resettable);
	if let Some(c) = ctl {
		match kind {
			"switch" => switch(ui, slot, c.flag("on"), aria_label),
			"choice" if cards => cards_choice(ui, slot, c, aria_label),
			"choice" => {
				choice(ui, slot, c, edit.then_some(editing), aria_label, phone);
				if was_open && let Some(menu) = find_class(ui, slot, "pf-menu") {
					ui.add_class(menu, "still");
					if let Some(at) = menu_scroll {
						ui.set_scroll(menu, at[0], at[1]);
					}
				}
			},
			"number" => number(ui, slot, c, aria_label),
			"text" => text_field(ui, slot, c, aria_label, edit.then_some(editing)),
			"keys" => keys(ui, staging, slot, c),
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
	for action in r.arr("actions") {
		row_action(ui, slot, obj(action));
	}
	ui.toggle_class(el, "changed", ui.has_class(staging, "changed"));
	ui.toggle_class(el, "pf-key", ui.has_class(staging, "pf-key"));
	let kids = ui.children(staging).to_vec();
	for &k in &kids {
		ui.detach(k);
	}
	ui.remove(staging);
	#[derive(Clone, Copy, PartialEq, Eq, Hash)]
	struct RowPart(u64, usize);
	ui.reconcile_children(
		el,
		kids
			.into_iter()
			.enumerate()
			.map(|(i, k)| (el, RowPart(seq, i), k)),
		|doc, parent, _, &k| {
			doc.append(parent, k);
			k
		},
		|_, _, _, _| {},
	);
}

/// Everything a row draws with `look`, but a switch's state and the changed
/// flag (which flips with it): when only those changed the switch flips in
/// place.
fn frame_sig(r: Props<'_>, look: Look<'_>) -> String {
	let mut m = r.0.clone();
	m.remove("changed");
	m.remove("defaultLabel");
	if let Some(Value::Object(c)) = m.get_mut("control") {
		c.remove("on");
	}
	format!("{}\u{1}{}\u{1}{}", look.terms.join(" "), look.written, Value::Object(m))
}

/// Shows row `el`'s changed state: the class, the accent dot hung left of
/// the label (its title names the default) and the Reset button before the
/// control.
fn set_changed(ui: &mut UiDoc, el: NodeId, r: Props<'_>, resettable: bool) {
	prefs::changed_frame(
		ui,
		el,
		r.flag("changed"),
		resettable,
		r.str("defaultLabel").unwrap_or_default(),
		|ui, reset| ui.set_attr(reset, "data-act", "reset"),
	);
}

/// Whether row `el` was drawn with the same frame as `r` has with `look`
/// ([`frame_sig`]).
fn same_frame(ui: &UiDoc, el: NodeId, r: Props<'_>, look: Look<'_>) -> bool {
	ui.attr(el, "data-sig")
		.and_then(|v| v.text())
		.is_some_and(|s| *s == frame_sig(r, look))
}

/// The first descendant of `el` with `class` (depth-first).
fn find_class(ui: &UiDoc, el: NodeId, class: &str) -> Option<NodeId> {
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
fn switch(ui: &mut UiDoc, slot: NodeId, on: bool, label: &str) {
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
fn segmented(style: Option<&str>, labels: &[&str], phone: bool) -> bool {
	let room = if phone {
		SEG_MAX_COLUMNS_PHONE
	} else {
		SEG_MAX_COLUMNS
	};
	match style {
		Some("segmented") => true,
		Some("menu") => false,
		_ => {
			labels.len() >= 2
				&& labels.len() <= SEG_MAX_OPTIONS
				&& labels.iter().map(|l| xutf::width_str(l)).sum::<usize>() <= room
		},
	}
}

/// Whether `row` is a `cards` choice, so its `.pf-rows` wrapper drops its
/// outer card frame even when a warning or disabled notice sits above it.
fn is_bare_cards_row(row: &Value) -> bool {
	let r = obj(row);
	r.obj("control")
		.is_some_and(|c| c.str("k") == Some("choice") && c.str("style") == Some("cards"))
}

/// Renders a secondary row action button (icon-only or flat chip).
fn row_action(ui: &mut UiDoc, slot: NodeId, a: Props<'_>) {
	let Some(act) = a.str("act").filter(|s| !s.is_empty()) else {
		return;
	};
	let b = ui.create(Tag::Button);
	ui.add_class(b, "pf-row-act");
	ui.set_attr(b, "data-act", "act");
	ui.set_attr(b, "data-a", act.to_owned());
	if let Some(tone) = a.str("tone").filter(|t| !t.is_empty()) {
		ui.set_attr(b, "data-tone", tone.to_owned());
	}
	if a.flag("disabled") {
		ui.set_attr(b, "disabled", "true");
	}
	let icon = a.str("icon").and_then(icons::named);
	let label = a.str("label").filter(|l| !l.is_empty());
	if let Some(icon) = icon {
		ui.add_class(b, "icon-btn");
		append_icon(ui, b, icon);
		if let Some(label) = label {
			ui.set_attr(b, "title", label.to_owned());
			ui.set_attr(b, "aria-label", label.to_owned());
		}
	} else {
		ui.add_class(b, "btn");
		ui.add_class(b, "sm");
		ui.append_text(b, label.unwrap_or(act));
	}
	ui.append(slot, b);
}

/// Renders a `choice` with `style: "cards"` as a 2-column (1-column when
/// narrow/phone) grid of selectable posture cards.
fn cards_choice(ui: &mut UiDoc, slot: NodeId, c: Props<'_>, label: &str) {
	let current = c.str("value").unwrap_or_default();
	let grid = ui.create(Tag::Div);
	ui.add_class(grid, "pf-cards");
	ui.set_attr(grid, "role", "radiogroup");
	if !label.is_empty() {
		ui.set_attr(grid, "aria-label", label.to_owned());
	}
	for o in c.arr("options") {
		let o = obj(o);
		let Some(value) = o.str("value") else {
			continue;
		};
		let on = value == current;
		let tone = o.str("tone").filter(|t| !t.is_empty());
		let card = ui.create(Tag::Button);
		ui.add_class(card, "pf-card");
		ui.toggle_class(card, "on", on);
		ui.set_attr(card, "role", "radio");
		ui.set_attr(card, "aria-checked", on.to_string());
		ui.set_attr(card, "data-act", "seg");
		ui.set_attr(card, "data-v", value.to_owned());
		if let Some(tone) = tone {
			ui.set_attr(card, "data-tone", tone.to_owned());
		}
		let head = ui.create(Tag::Div);
		ui.add_class(head, "pf-card-h");
		if matches!(tone, Some("warn" | "bad" | "ok")) {
			let dot = ui.create(Tag::Span);
			ui.add_class(dot, "pf-card-dot");
			ui.append(head, dot);
		}
		let title = ui.create(Tag::Span);
		ui.add_class(title, "pf-card-t");
		ui.append_text(title, o.str("label").unwrap_or(value));
		ui.append(head, title);
		let ck = ui.create(Tag::Span);
		ui.add_class(ck, "pf-card-ck");
		append_icon(ui, ck, Icon::Check);
		ui.append(head, ck);
		ui.append(card, head);
		if let Some(detail) = o.str("detail").filter(|d| !d.is_empty()) {
			let d = ui.create(Tag::Div);
			ui.add_class(d, "pf-card-d");
			ui.append_text(d, detail);
			ui.append(card, d);
		}
		if let Some(meta) = o.str("meta").filter(|m| !m.is_empty()) {
			let m = ui.create(Tag::Div);
			ui.add_class(m, "pf-card-m");
			ui.append_text(m, meta);
			ui.append(card, m);
		}
		ui.append(grid, card);
	}
	ui.append(slot, grid);
}

/// A choice: `.pf-seg` segments, or a popup button with its menu open
/// while the program edits the row.
fn choice(
	ui: &mut UiDoc,
	slot: NodeId,
	c: Props<'_>,
	editing: Option<&Value>,
	label: &str,
	phone: bool,
) {
	let value = c.str("value").unwrap_or_default();
	let opts = options(c);
	let tones: Vec<(&str, &str)> = c
		.arr("options")
		.iter()
		.filter_map(|o| {
			let o = obj(o);
			Some((o.str("value")?, o.str("tone").filter(|t| !t.is_empty())?))
		})
		.collect();
	let labels: Vec<&str> = opts.iter().map(|o| o.label).collect();
	let highlight = editing.map(|e| e.get("option").and_then(Value::as_str).unwrap_or(value));
	prefs::choice_frame(
		ui,
		slot,
		prefs::ChoiceData {
			label,
			value,
			options: &opts,
			segmented: segmented(c.str("style"), &labels, phone),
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
				if action == "seg"
					&& let Some((_, tone)) = tones.iter().find(|(v, _)| *v == value)
				{
					ui.set_attr(node, "data-tone", (*tone).to_owned());
				}
			}
		},
	);
}

/// The numeric keys of `labels`, sorted; empty for arithmetic steps.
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
	let min = min.unwrap_or(f64::MIN);
	let max = max.unwrap_or(f64::MAX);
	// Contradictory limits leave neither button a valid destination.
	if min > max {
		return None;
	}
	let next = (value + dir * step).clamp(min, max);
	((next - value).abs() > f64::EPSILON).then_some(next)
}

/// A number's label: its `labels` entry, else the number and unit.
fn number_label(c: Props<'_>, value: f64) -> String {
	let key = fmt_num(value);
	if let Some(l) = c.obj("labels").and_then(|l| l.str(&key)) {
		return l.to_owned();
	}
	match c.str("unit").filter(|u| !u.is_empty()) {
		// A sign goes right after it.
		Some("%") => format!("{key}%"),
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
fn number(ui: &mut UiDoc, slot: NodeId, c: Props<'_>, label: &str) {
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
fn text_field(ui: &mut UiDoc, slot: NodeId, c: Props<'_>, label: &str, editing: Option<&Value>) {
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
fn keys(ui: &mut UiDoc, row: NodeId, slot: NodeId, c: Props<'_>) {
	prefs::key_row(ui, row);
	for chord in c.arr("keys") {
		let group = prefs::chord_frame(ui, row, slot);
		for key in chord.as_array().map_or_default(Vec::as_slice) {
			if let Some(k) = key.as_str() {
				Kbd::default().key(keycap(k)).mount_in(ui, group);
			}
		}
	}
}

/// Toggle chips, or for an `ordered` list a reorderable list (grip,
/// position, label, toggle); the program's highlighted option (keyboard
/// editing) gets the focus ring.
fn multi(ui: &mut UiDoc, slot: NodeId, c: Props<'_>, editing: Option<&Value>) {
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
	/// Directly under the page heading (`head`).
	Head,
	/// At the foot of the wide sidebar (`nav-foot`).
	NavFoot,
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
			"head" => Slot::Head,
			"nav-foot" => Slot::NavFoot,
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

/// Whether `node` carries a `slot: "head"` child.
fn has_head(doc: &Document, node: &Node) -> bool {
	doc.children(node)
		.any(|child| matches!(slot(child), Slot::Head))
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
fn place_children(cx: &mut Cx<'_>, node: &Node, m: &mut Mounted) {
	let mut sections: Vec<(String, Vec<String>)> = Vec::new();
	let (mut head, mut nav_foot, mut editor, mut search, mut extra) =
		(Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
	for id in node.children() {
		let Some(child) = cx.doc().get(id.as_ref()) else {
			continue;
		};
		match slot(child) {
			Slot::Head => head.push(id.to_string()),
			Slot::NavFoot => nav_foot.push(id.to_string()),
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
	let (bar_el, nav_foot_el, editor_el, doc, search_el, field) =
		(pf.bar, pf.nav_foot, pf.editor, pf.doc, pf.search, pf.field);
	if !extra.is_empty()
		&& pf.extra.is_none()
		&& let Some(doc) = doc
	{
		pf.extra = Some(prefs::content_slot(&mut *cx.ui, doc, prefs::ContentSlot::Extra));
	}
	let extra_el = m.state::<Pf>().extra;
	let mut kids = Vec::new();
	if let Some(slot) = bar_el {
		kids.extend(cx.place_children(slot, &head));
	}
	if let Some(slot) = nav_foot_el {
		kids.extend(cx.place_children(slot, &nav_foot));
	}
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
fn attr(ui: &UiDoc, el: NodeId, name: &str) -> Option<String> {
	ui.attr(el, name)
		.and_then(|v| v.text())
		.map(|v| v.into_owned())
}

/// `el` and its ancestors up to (not past) `root`.
fn path(ui: &UiDoc, el: NodeId, root: NodeId) -> Vec<NodeId> {
	let mut out = vec![el];
	out.extend(ui.ancestors(el).take_while(|&n| n != root));
	out
}

/// The row id around `el`.
fn row_of(ui: &UiDoc, el: NodeId, root: NodeId) -> Option<String> {
	path(ui, el, root)
		.into_iter()
		.find_map(|n| attr(ui, n, "data-row"))
}

/// Pointer clicks (see the module docs).
fn on_click(st: &mut State, ui: &mut UiDoc, e: &mut Event, id: &str, root: NodeId, phone: bool) {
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
			if let Some(group) = ui.parent(el) {
				for b in ui.children(group).to_vec() {
					if ui.has_class(b, "mthumb") {
						continue;
					}
					ui.toggle_class(b, "on", b == el);
					ui.set_attr(b, "aria-checked", (b == el).to_string());
				}
				if !ui.has_class(group, "pf-cards") {
					stencil_kit::slide_thumb(ui, group);
				}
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
fn multi_values(
	ui: &UiDoc,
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
fn find_row(ui: &UiDoc, el: NodeId, row: &str) -> Option<NodeId> {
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
fn collect_multi(ui: &UiDoc, el: NodeId, out: &mut Vec<(String, bool)>) {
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
fn on_hover(st: &mut State, ui: &mut UiDoc, e: &Event, id: &str) {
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
fn on_grip(ui: &mut UiDoc, e: &mut Event, root: NodeId) {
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
fn on_drop(st: &mut State, ui: &mut UiDoc, e: &mut Event, id: &str, root: NodeId) {
	let Some(src) = find_class(ui, root, "drag").filter(|&n| ui.has_class(n, "pf-oi")) else {
		return;
	};
	ui.toggle_class(src, "drag", false);
	st.dirty = true;
	// The release goes to the grip that captured the press: the item it
	// lands on is the one under the pointer.
	let target = ui
		.hit_test(e.x, e.y)
		.map_or_default(|hit| path(ui, hit, root))
		.into_iter()
		.find(|&n| ui.has_class(n, "pf-oi"));
	let (Some(target), Some(list)) = (target, ui.parent(src)) else {
		return;
	};
	if target == src || ui.parent(target) != Some(list) {
		return;
	}
	let r = ui.rect(target).raw();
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
fn caret_text(ui: &mut UiDoc, parent: NodeId, text: &str, cursor: usize) {
	let (before, after) = text.split_at(utf16_to_byte(text, cursor));
	prefs::caret_frame(ui, parent, before, after);
}

/// The query's words, lowercased.
fn terms(query: &str) -> Vec<String> {
	query.split_whitespace().map(str::to_lowercase).collect()
}

/// `n settings` / `1 setting`.
fn count(n: usize) -> String {
	tr!("prefs.settings_count", count = n)
}

/// The byte ranges of `text` that match any of `terms` (case-insensitive,
/// merged, in order).
fn matches(text: &str, terms: &[String]) -> Vec<(usize, usize)> {
	if terms.is_empty() {
		return Vec::new();
	}
	let lower = text.to_lowercase();
	let mut hits = Vec::new();
	for t in terms.iter().filter(|t| !t.is_empty()) {
		hits.extend(
			lower
				.match_indices(t.as_str())
				.map(|(at, word)| (at, at + word.len())),
		);
	}
	hits.sort_unstable();
	hits.dedup_by(|next, prev| {
		if next.0 > prev.1 {
			return false;
		}
		prev.1 = prev.1.max(next.1);
		true
	});
	if hits.is_empty() || text.is_ascii() {
		return hits;
	}

	// Lowercasing can shift boundaries even when the total byte length
	// stays the same. Walk the sorted hits once, marking a whole source
	// character even when only part of its lowercase form matched.
	let mut chars = text.char_indices();
	let mut lower_end = 0;
	let mut start = 0;
	let mut original = |byte| {
		while lower_end <= byte
			&& let Some((at, c)) = chars.next()
		{
			start = at;
			lower_end += c.to_lowercase().map(char::len_utf8).sum::<usize>();
		}
		start..chars.offset()
	};
	for (s, e) in &mut hits {
		*s = original(*s).start;
		*e = original(*e - 1).end;
	}
	hits
}

/// Appends `text` to `parent` with the words of `terms` in `<mark>`.
fn marked(ui: &mut UiDoc, parent: NodeId, text: &str, terms: &[String]) {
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
		assert!(segmented(None, &["Unicode", "Nerd", "ASCII"], false));
		assert!(
			!segmented(Some("auto"), &["a", "b", "c", "d", "e"], false),
			"five options take a menu"
		);
		assert!(
			!segmented(None, &["dark-celestial", "light-celestial"], false),
			"long labels take a menu"
		);
		assert!(segmented(None, &["默认", "低", "中", "高"], false));
		assert!(
			!segmented(None, &["默认", "只读", "工作区可写", "完全访问权限"], false),
			"wide characters"
		);
		let sandbox = ["默认", "只读", "工作区可写", "完全访问"];
		assert!(segmented(None, &sandbox, false) && !segmented(None, &sandbox, true));
		assert!(!segmented(None, &["only"], false), "a single option is no choice");
		assert!(segmented(Some("segmented"), &["a", "b", "c", "d", "e"], false));
		assert!(!segmented(Some("menu"), &["on", "off"], false));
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
