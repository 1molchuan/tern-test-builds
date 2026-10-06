//! Lists and selection (`docs/sdk/src/elements/lists.md`): `list`, `item` and
//! `tabs`.
//!
//! A `list` owns its `item` children. It draws the program's selection
//! (accent tint + a 2px leading bar), a hover tint, the `empty` line when it
//! has no items, and `<mark>` highlights of its `filter` query in the item
//! labels (contiguous case-insensitive substring first, else the kit's fuzzy
//! subsequence). `max` caps it to `{"lines":N}` rows or a fraction of the
//! window, and it scrolls inside itself. Past [`VIRTUAL_MIN`] items (or with
//! `virtual:true`) the items are not mounted as nodes: rows have a fixed
//! height and a pool of absolutely positioned rows is refilled from the
//! scroll offset ([`window`]) with item data cached in the list's state.
//! Clicks send `select`, double clicks `activate`, except a ⌘-click
//! on a link in the item, which opens it; the program owns the selection and
//! answers with `selected`, which the list keeps in view.
//!
//! An `item` renders on its own too (one row outside a list). A `tabs`
//! strip sends `select` with the tab id.
//!
//! DOM:
//! - `list`: `div.sf-list(role=listbox) > div.sf-list-scroll(.max: own
//!   scroller) > [div.sf-list-slot (item elements) | div.sf-list-spacer
//!   (virtual: div.sf-item.sf-vrow rows)] + div.sf-list-empty`.
//! - `item`: `div.sf-item(role=option in a list, .sel, .off) > span.sf-item-ic
//!   (icon, tinted by `tone`) + span.sf-item-label (`mark.sf-mark` hits) +
//!   span.sf-item-detail (dim, truncating; the flexible filler) +
//!   span.sf-item-value (right) + span.sf-item-hint.kbds (keycaps)`.
//! - `tabs`: `div.sf-tabs(role=tablist) > div.sf-tab(role=tab, aria-selected,
//!   data-tab, .on)`.

use std::ops::Range;

use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use stencil_kit::Kbd;
use stencil_term::{Document, Kind, Node, RevealAt};
use stencil_ui::{
	Component, Event, EventKind, HasUi, NodeId, ScrollBehavior, Tag, Ui,
	css::{Length, Property as P},
	paint::client_rect,
};

use crate::{
	icons,
	kinds::chips,
	props::Props,
	text::{self, Span},
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// Items past which a list virtualizes even without `virtual:true`.
pub const VIRTUAL_MIN: usize = 200;
/// Vertical padding of a row (CSS px, zoomed with the region) on top of the
/// line height.
const ROW_PAD: f32 = 6.0;
/// Rows mounted beyond each edge of the visible window.
const OVERSCAN: usize = 6;

/// Builds or patches a `list`, `item` or `tabs`.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	match node.kind() {
		Kind::List => render_list(cx, node, m),
		Kind::Item if pass.props => render_item(cx, node, m),
		Kind::Tabs if pass.props => render_tabs(cx, node, m),
		_ => {},
	}
}

/// After layout: keeps the selected item in view and refills the virtual
/// window.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	if node.kind() != Kind::List {
		return;
	}
	let ls = m.state::<ListState>();
	if let Some(item) = ls.reveal.take() {
		scroll_to_item(cx.ui, &cx.st.nodes, ls, &item, RevealAt::Nearest);
	}
	refill(cx, ls);
	let pending = ls
		.first_paint
		.is_some_and(|first| cx.ui.painted_frames() <= first);
	m.fit =
		Some(FitWhen { resize: ls.virt, scroll: ls.virt, always: pending, ..FitWhen::default() });
}

/// Scrolls list `node`'s own scroller so `item` shows at `at` (the view
/// calls this for `reveal` ops; the host scrolls the pane itself).
pub fn reveal<A: HasUi>(
	cx: &mut Cx<'_, A>,
	node: &Node,
	m: &mut Mounted,
	item: &str,
	at: RevealAt,
) {
	if node.kind() != Kind::List {
		return;
	}
	let ls = m.state::<ListState>();
	if scroll_to_item(cx.ui, &cx.st.nodes, ls, item, at) {
		refill(cx, ls);
	}
}

// ---------------------------------------------------------------- pure parts

/// The rows `[first, last)` to mount for a viewport `viewport_h` px tall
/// scrolled to `scroll_top` over `count` rows of `row_h` px, widened by
/// `overscan` rows each way. Partly visible rows count as visible.
pub fn window(
	scroll_top: f32,
	viewport_h: f32,
	row_h: f32,
	count: usize,
	overscan: usize,
) -> Range<usize> {
	if count == 0
		|| !row_h.is_finite()
		|| row_h <= 0.0
		|| !viewport_h.is_finite()
		|| viewport_h <= 0.0
	{
		return 0..0;
	}
	let top = scroll_top.max(0.0);
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "non-negative row indices, saturating"
	)]
	let (first, last) = (
		((top / row_h).floor() as usize).min(count),
		(((top + viewport_h) / row_h).ceil() as usize).min(count),
	);
	first.saturating_sub(overscan).min(last)..last.saturating_add(overscan).min(count)
}

/// The scroll offset that shows the span `top..top + h` in a view `view_h`
/// tall currently scrolled to `view_top`, aligned by `at` (unclamped).
pub fn reveal_offset(top: f32, h: f32, view_top: f32, view_h: f32, at: RevealAt) -> f32 {
	match at {
		RevealAt::Start => top,
		RevealAt::End => top + h - view_h,
		RevealAt::Nearest => {
			if top < view_top || h > view_h {
				top
			} else if top + h > view_top + view_h {
				top + h - view_h
			} else {
				view_top
			}
		},
	}
}

/// `c` lowercased to one char, keeping char indices aligned.
fn lower(c: char) -> char {
	c.to_lowercase().next().unwrap_or(c)
}

/// The char ranges of `label` to mark for `filter`: the first
/// case-insensitive occurrence of the whole query, else the kit's fuzzy
/// subsequence hits merged into runs; empty when nothing matches.
pub fn marks(label: &str, filter: &str) -> Vec<Range<usize>> {
	let q: Vec<char> = filter.trim().chars().map(lower).collect();
	if q.is_empty() {
		return Vec::new();
	}
	let t: Vec<char> = label.chars().map(lower).collect();
	if let Some(at) = t.windows(q.len()).position(|w| w == q.as_slice()) {
		return std::iter::once(at..at + q.len()).collect();
	}
	let Some(hit) = stencil_kit::fuzzy::fuzzy(filter.trim(), label) else {
		return Vec::new();
	};
	let mut out: Vec<Range<usize>> = Vec::new();
	for i in hit.hits {
		match out.last_mut() {
			Some(run) if run.end == i => run.end = i + 1,
			_ => out.push(i..i + 1),
		}
	}
	out
}

/// `spans` cut at the char ranges `marks` into runs, each flagged whether it
/// is marked; adjacent runs with the same flag are merged.
pub fn split_marks(spans: &[Span], marks: &[Range<usize>]) -> Vec<(bool, Vec<Span>)> {
	let mut out: Vec<(bool, Vec<Span>)> = Vec::new();
	let mut push = |marked: bool, span: &Span, bytes: Range<usize>| {
		let piece = Span {
			t:    span.t[bytes].to_owned(),
			s:    span.s.clone(),
			fx:   span.fx.clone(),
			href: span.href.clone(),
		};
		match out.last_mut() {
			Some((m, run)) if *m == marked => run.push(piece),
			_ => out.push((marked, vec![piece])),
		}
	};
	let mut pos = 0;
	for span in spans {
		let mut run: Option<(bool, usize)> = None;
		for (b, _) in span.t.char_indices() {
			let marked = marks.iter().any(|r| r.contains(&pos));
			match run {
				Some((m, _)) if m == marked => {},
				Some((m, start)) => {
					push(m, span, start..b);
					run = Some((marked, b));
				},
				None => run = Some((marked, b)),
			}
			pos += 1;
		}
		if let Some((m, start)) = run {
			push(m, span, start..span.t.len());
		}
	}
	out
}

// ---------------------------------------------------------------- items

/// One item's content (props of an `item` node).
#[derive(Clone, Debug, Default, PartialEq)]
struct ItemData {
	/// `label` spans.
	label:    Vec<Span>,
	/// `detail` spans (dim, truncating).
	detail:   Vec<Span>,
	/// `value` spans (right).
	value:    Vec<Span>,
	/// `icon` name.
	icon:     Option<String>,
	/// `hint` key names.
	hint:     Vec<String>,
	/// `disabled`.
	disabled: bool,
	/// Known `tone`.
	tone:     Option<String>,
}

impl ItemData {
	/// Reads `node`'s item props.
	fn read(node: &Node) -> Self {
		let p = Props(node.props());
		Self {
			label:    p.text("label"),
			detail:   p.text("detail"),
			value:    p.text("value"),
			icon:     p.str("icon").map(str::to_owned),
			hint:     p
				.arr("hint")
				.iter()
				.filter_map(Value::as_str)
				.map(str::to_owned)
				.collect(),
			disabled: p.flag("disabled"),
			tone:     p.tone().map(str::to_owned),
		}
	}
}

/// The parts of a drawn item row.
#[derive(Clone, Copy, Debug)]
struct ItemView {
	/// The row.
	el:     NodeId,
	/// Icon holder.
	ic:     NodeId,
	/// Label spans.
	label:  NodeId,
	/// Detail spans; also the flexible filler.
	detail: NodeId,
	/// Value spans.
	value:  NodeId,
	/// Keycaps.
	hint:   NodeId,
}

impl ItemView {
	/// Builds the parts inside row `el`.
	fn build<A: 'static>(ui: &mut Ui<A>, el: NodeId) -> Self {
		let mut part = |class: &str| {
			let s = ui.create(Tag::Span);
			ui.add_class(s, class);
			ui.append(el, s);
			s
		};
		let (ic, label, detail, value, hint) = (
			part("sf-item-ic"),
			part("sf-item-label"),
			part("sf-item-detail"),
			part("sf-item-value"),
			part("sf-item-hint"),
		);
		ui.add_class(hint, "kbds");
		for hidden in [ic, value, hint] {
			ui.add_class(hidden, "sf-hidden");
		}
		Self { el, ic, label, detail, value, hint }
	}

	/// Draws `new` (marked by `filter`), touching only what differs from
	/// `old` (the data and filter drawn last; `None` draws everything).
	fn draw<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		new: &ItemData,
		old: Option<(&ItemData, &str)>,
		filter: &str,
	) {
		if old.is_none_or(|(o, f)| o.label != new.label || f != filter) {
			draw_label(ui, self.label, &new.label, filter);
		}
		if old.is_none_or(|(o, _)| o.icon != new.icon) {
			let icon = new.icon.as_deref().and_then(icons::named);
			chips::set_icon(ui, self.ic, icon);
			ui.toggle_class(self.ic, "sf-hidden", icon.is_none());
		}
		if old.is_none_or(|(o, _)| o.detail != new.detail) {
			text::render(ui, self.detail, &new.detail);
		}
		if old.is_none_or(|(o, _)| o.value != new.value) {
			text::render(ui, self.value, &new.value);
			ui.toggle_class(self.value, "sf-hidden", new.value.is_empty());
		}
		if old.is_none_or(|(o, _)| o.hint != new.hint) {
			ui.clear_children(self.hint);
			for key in &new.hint {
				Component::<A>::mount(Kbd::default().key(chips::keycap(key)), ui, self.hint);
			}
			ui.toggle_class(self.hint, "sf-hidden", new.hint.is_empty());
		}
		if old.is_none_or(|(o, _)| o.disabled != new.disabled) {
			ui.toggle_class(self.el, "off", new.disabled);
			set_attr_opt(ui, self.el, "aria-disabled", new.disabled.then_some("true"));
		}
		if old.is_none_or(|(o, _)| o.tone != new.tone) {
			set_attr_opt(ui, self.el, "data-tone", new.tone.as_deref());
		}
	}
}

/// Sets or removes attribute `name`.
fn set_attr_opt<A: 'static>(ui: &mut Ui<A>, el: NodeId, name: &str, value: Option<&str>) {
	match value {
		Some(v) => ui.set_attr(el, name, v.to_owned()),
		None => ui.remove_attr(el, name),
	}
}

/// Replaces `el`'s children with label `spans`, the runs matching `filter`
/// wrapped in `mark.sf-mark`.
fn draw_label<A: 'static>(ui: &mut Ui<A>, el: NodeId, spans: &[Span], filter: &str) {
	let ranges = marks(&text::plain(spans), filter);
	if ranges.is_empty() {
		text::render(ui, el, spans);
		return;
	}
	ui.clear_children(el);
	for (marked, run) in split_marks(spans, &ranges) {
		if marked {
			let mark = ui.create(Tag::Mark);
			ui.add_class(mark, "sf-mark");
			ui.append(el, mark);
			text::append(ui, mark, &run);
		} else {
			text::append(ui, el, &run);
		}
	}
}

/// A drawn `item` node.
#[derive(Default)]
struct ItemState {
	/// Its parts, once built.
	view:      Option<ItemView>,
	/// The data drawn.
	data:      Option<ItemData>,
	/// The filter its label was marked with.
	filter:    String,
	/// The list it belongs to (events name it); `None` when standalone.
	list:      Option<String>,
	/// The node's own `actions.click` replaces `select`.
	own_click: bool,
	/// The node's own `actions.dblclick` replaces `activate`.
	own_dbl:   bool,
}

/// Builds or patches an `item` node.
fn render_item<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let doc = cx.surface.doc();
	let list = node
		.parent()
		.and_then(|p| doc.get(p))
		.filter(|n| n.kind() == Kind::List);
	let filter = list
		.and_then(|l| Props(l.props()).str("filter"))
		.unwrap_or("")
		.trim();
	let data = ItemData::read(node);
	let actions = Props(node.props()).obj("actions");
	let el = m.el;
	let ui = &mut *cx.ui;
	let is = m.state::<ItemState>();
	let fresh = is.view.is_none();
	let view = *is.view.get_or_insert_with(|| ItemView::build(ui, el));
	let old = is.data.as_ref().map(|d| (d, is.filter.as_str()));
	view.draw(ui, &data, old, filter);
	set_attr_opt(ui, el, "role", list.map(|_| "option"));
	if fresh && list.is_some() {
		ui.set_attr(el, "aria-selected", "false");
	}
	is.data = Some(data);
	filter.clone_into(&mut is.filter);
	is.list = list.map(|l| l.id().to_owned());
	is.own_click = actions.is_some_and(|a| a.str("click").is_some());
	is.own_dbl = actions.is_some_and(|a| a.str("dblclick").is_some());
	if fresh {
		for (kind, ev) in [(EventKind::Click, "select"), (EventKind::DblClick, "activate")] {
			let id = node.id().to_owned();
			cx.on(el, kind, move |st: &mut State, ui, e: &mut Event| {
				// A click on a link in the item opens it instead.
				if st.link_click(ui, e).is_none() {
					item_event(st, e, &id, ev);
				}
			});
		}
	}
}

/// A click (`select`) or double click (`activate`) on item node `id`.
fn item_event(st: &mut State, e: &mut Event, id: &str, ev: &str) {
	let Some(is) = st.nodes.get(id).and_then(|m| m.get::<ItemState>()) else {
		return;
	};
	let own = if ev == "select" {
		is.own_click
	} else {
		is.own_dbl
	};
	if own || is.data.as_ref().is_some_and(|d| d.disabled) {
		return;
	}
	let list = is.list.clone().unwrap_or_else(|| id.to_owned());
	e.stop();
	st.event(json!({ "ev": ev, "id": list, "item": id }));
}

// ---------------------------------------------------------------- lists

/// The list's own elements.
#[derive(Clone, Copy, Debug)]
struct ListDom {
	/// Scrolls when `max` is set (`.max`).
	scroller: NodeId,
	/// Mounted item elements (not virtual).
	slot:     NodeId,
	/// Virtual: full height, holds the row pool.
	spacer:   NodeId,
	/// The `empty` line.
	empty:    NodeId,
}

/// A cached item of a virtual list.
struct Row {
	/// Item node id.
	id:      String,
	/// The node version read.
	version: u64,
	/// Rich content is parsed only when this row enters the window.
	data:    Option<ItemData>,
}

/// A pooled row element of a virtual list.
struct PoolRow {
	/// Its parts.
	view: ItemView,
	/// `(index, generation)` drawn; `None` while hidden.
	key:  Option<(usize, u64)>,
	/// Drawn as selected.
	sel:  bool,
}

/// A drawn `list`.
#[derive(Default)]
struct ListState {
	/// Elements, once built.
	dom:         Option<ListDom>,
	/// Virtualized.
	virt:        bool,
	/// Scrolls itself (`max` set).
	own:         bool,
	/// The `max-height` drawn.
	max:         Option<Length>,
	/// Row height (window px).
	row_h:       f32,
	/// Row height in the region's CSS px (its zoom makes it [`Self::row_h`]).
	row_css:     f32,
	/// `selected`.
	selected:    Option<String>,
	/// The element drawn selected (not virtual).
	sel_el:      Option<NodeId>,
	/// `filter`, trimmed.
	filter:      String,
	/// `empty` drawn.
	empty:       Vec<Span>,
	/// Virtual: the items.
	rows:        Vec<Row>,
	/// Virtual: bumps when rows, filter or row height change (pool rows redraw).
	generation:  u64,
	/// Virtual: row elements.
	pool:        Vec<PoolRow>,
	/// An item to bring into view in the next fit.
	reveal:      Option<String>,
	/// Overscan waits until the visible window has reached a paint.
	first_paint: Option<u64>,
}

impl ListState {
	/// Re-reads the items `ids` from `doc`; true when anything changed.
	fn refresh_rows(&mut self, doc: &Document, ids: &[std::sync::Arc<str>]) -> bool {
		let same =
			self.rows.len() == ids.len()
				&& self.rows.iter().zip(ids).all(|(r, id)| {
					*r.id == **id && doc.get(id).is_some_and(|n| n.version() == r.version)
				});
		if same {
			return false;
		}
		let mut old: FxHashMap<String, Row> =
			self.rows.drain(..).map(|r| (r.id.clone(), r)).collect();
		self.rows = ids
			.iter()
			.filter_map(|id| {
				let n = doc.get(id)?;
				Some(match old.remove(&**id) {
					Some(r) if r.version == n.version() => r,
					_ => Row { id: id.to_string(), version: n.version(), data: None },
				})
			})
			.collect();
		true
	}

	/// Mounts the rows of the window over `top..bottom` (px in the spacer);
	/// true when the DOM changed.
	fn fill<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, top: f32, bottom: f32) -> bool {
		let Some(dom) = self.dom else { return false };
		let frames = ui.painted_frames();
		let over = if self.first_paint.is_some_and(|first| frames > first) {
			OVERSCAN
		} else {
			0
		};
		let range = if bottom <= top {
			0..0
		} else {
			window(top, bottom - top, self.row_h, self.rows.len(), over)
		};
		if !range.is_empty() && self.first_paint.is_none() {
			self.first_paint = Some(frames);
		}
		let mut changed = false;
		while self.pool.len() < range.len() {
			let el = ui.create(Tag::Div);
			for class in ["sf", "sf-item", "sf-vrow", "sf-hidden"] {
				ui.add_class(el, class);
			}
			ui.set_attr(el, "role", "option");
			ui.set_attr(el, "aria-selected", "false");
			ui.append(dom.spacer, el);
			self
				.pool
				.push(PoolRow { view: ItemView::build(ui, el), key: None, sel: false });
			changed = true;
		}
		let n = self.pool.len();
		for (k, row) in self.pool.iter_mut().enumerate() {
			// Index `i` lives in slot `i % n`, so scrolling keeps rows put.
			let i = range.start + (k + n - range.start % n) % n;
			let el = row.view.el;
			let Some(item) = self.rows.get_mut(i).filter(|_| i < range.end) else {
				if row.key.take().is_some() {
					ui.add_class(el, "sf-hidden");
					changed = true;
				}
				continue;
			};
			if row.key != Some((i, self.generation)) {
				if row.key.is_none() {
					ui.remove_class(el, "sf-hidden");
				}
				#[expect(clippy::cast_precision_loss, reason = "row indices stay far below 2^24")]
				let y = i as f32 * self.row_css;
				ui.style(el).set(P::Top, y).set(P::Height, self.row_css);
				ui.set_attr(el, "data-item", item.id.clone());
				if item.data.is_none() {
					item.data = doc.get(&item.id).map(ItemData::read);
				}
				if let Some(data) = &item.data {
					row.view.draw(ui, data, None, &self.filter);
				}
				row.key = Some((i, self.generation));
				changed = true;
			}
			let sel = self.selected.as_deref() == Some(item.id.as_str());
			if sel != row.sel {
				row.sel = sel;
				ui.toggle_class(el, "sel", sel);
				ui.set_attr(el, "aria-selected", if sel { "true" } else { "false" });
				changed = true;
			}
		}
		changed
	}

	/// Removes the row pool.
	fn clear_pool<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for row in self.pool.drain(..) {
			ui.remove(row.view.el);
		}
	}
}

/// The `max-height` for list prop `max` with rows `row_css` CSS px tall:
/// rows for `{"lines":N}`, a share of the window for a fraction.
#[expect(clippy::cast_possible_truncation, reason = "CSS lengths are f32")]
fn max_css(p: Props<'_>, row_css: f32) -> Option<Length> {
	match p.get("max")? {
		Value::Number(n) => n
			.as_f64()
			.filter(|f| f.is_finite() && *f > 0.0)
			.map(|f| Length::Vh((f * 100.0) as f32)),
		Value::Object(o) => o
			.get("lines")
			.and_then(Value::as_f64)
			.filter(|l| l.is_finite() && *l > 0.0)
			.map(|l| Length::Px((l * f64::from(row_css)) as f32)),
		_ => None,
	}
}

/// Builds or patches a `list` and places its items.
fn render_list<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let doc = cx.surface.doc();
	let env = cx.env;
	let p = Props(node.props());
	let el = m.el;
	let ids = node.children();
	let existing = m.state::<ListState>().dom;
	let dom = existing.unwrap_or_else(|| {
		let dom = build_list(cx, node, el);
		m.state::<ListState>().dom = Some(dom);
		dom
	});
	let ls = m.state::<ListState>();
	let ui = &mut *cx.ui;

	let row_css = cx.st.css(env.cell.1.max(1.0)) + ROW_PAD;
	let row_h = row_css * cx.st.zoom;
	if (row_css - ls.row_css).abs() > f32::EPSILON || (row_h - ls.row_h).abs() > f32::EPSILON {
		ls.row_css = row_css;
		ls.row_h = row_h;
		ls.generation += 1;
	}
	let max = max_css(p, row_css);
	if ls.max != max {
		ui.toggle_class(dom.scroller, "max", max.is_some());
		let mut style = ui.style(dom.scroller);
		match &max {
			Some(len) => style.set(P::MaxHeight, len.clone()),
			None => style.clear(P::MaxHeight),
		};
		ls.own = max.is_some();
		ls.max = max;
	}
	let filter = p.str("filter").unwrap_or("").trim();
	let refilter = ls.filter != filter;
	if refilter {
		filter.clone_into(&mut ls.filter);
		ls.generation += 1;
	}
	let empty = p.text("empty");
	if ls.empty != empty {
		text::render(ui, dom.empty, &empty);
		ls.empty = empty;
	}
	ui.toggle_class(dom.empty, "sf-hidden", !ids.is_empty() || ls.empty.is_empty());
	ui.toggle_class(dom.scroller, "sf-hidden", ids.is_empty());
	let selected = p.str("selected");
	if ls.selected.as_deref() != selected {
		ls.selected = selected.map(str::to_owned);
		ls.reveal = ls.selected.clone();
	}

	let virt = p.flag("virtual") || ids.len() > VIRTUAL_MIN;
	if virt != ls.virt {
		ls.virt = virt;
		ui.toggle_class(dom.slot, "sf-hidden", virt);
		ui.toggle_class(dom.spacer, "sf-hidden", !virt);
		ui.toggle_class(el, "virtual", virt);
		ls.sel_el = None;
		if !virt {
			ls.clear_pool(ui);
			ls.rows.clear();
		}
	}
	if virt {
		m.kids = cx.place_children(dom.slot, &[] as &[&str]);
		let ls = m.state::<ListState>();
		if ls.refresh_rows(doc, ids) {
			ls.generation += 1;
		}
		#[expect(clippy::cast_precision_loss, reason = "row counts stay far below 2^24")]
		let height = ls.rows.len() as f32 * ls.row_css;
		cx.ui.style(dom.spacer).set(P::Height, height);
	} else {
		let kids = cx.place_children(dom.slot, ids);
		let ls = m.state::<ListState>();
		if refilter {
			for kid in &kids {
				let Some(is) = cx
					.st
					.nodes
					.get_mut(kid)
					.and_then(|k| k.state.as_mut())
					.and_then(|s| s.downcast_mut::<ItemState>())
				else {
					continue;
				};
				if let (Some(view), Some(data)) = (is.view, &is.data)
					&& is.filter != ls.filter
				{
					view.draw(cx.ui, data, Some((data, &is.filter)), &ls.filter);
					is.filter.clone_from(&ls.filter);
				}
			}
		}
		let sel_el = ls
			.selected
			.as_deref()
			.filter(|s| kids.iter().any(|k| k == s))
			.and_then(|s| cx.st.nodes.get(s))
			.map(|k| k.el);
		if sel_el != ls.sel_el {
			if let Some(old) = ls.sel_el.filter(|&e| cx.ui.contains(e)) {
				cx.ui.remove_class(old, "sel");
				cx.ui.set_attr(old, "aria-selected", "false");
			}
			if let Some(new) = sel_el {
				cx.ui.add_class(new, "sel");
				cx.ui.set_attr(new, "aria-selected", "true");
			}
			ls.sel_el = sel_el;
		}
		m.kids = kids;
	}
	let ls = m.state::<ListState>();
	let pending = ls
		.first_paint
		.is_some_and(|first| cx.ui.painted_frames() <= first);
	m.fit =
		Some(FitWhen { resize: ls.virt, scroll: ls.virt, always: pending, ..FitWhen::default() });
}

/// Builds a list's elements and handlers inside `el`.
fn build_list<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, el: NodeId) -> ListDom {
	let ui = &mut *cx.ui;
	let mut div = |parent: NodeId, class: &str| {
		let d = ui.create(Tag::Div);
		ui.add_class(d, class);
		ui.append(parent, d);
		d
	};
	let scroller = div(el, "sf-list-scroll");
	let slot = div(scroller, "sf-list-slot");
	let spacer = div(scroller, "sf-list-spacer");
	let empty = div(el, "sf-list-empty");
	ui.add_class(spacer, "sf-hidden");
	ui.set_attr(el, "role", "listbox");
	let list = node.id().to_owned();
	let id = list.clone();
	cx.on(scroller, EventKind::Scroll, move |st: &mut State, ui, _e| {
		let Some(ls) = st
			.nodes
			.get_mut(&id)
			.and_then(|m| m.state.as_mut())
			.and_then(|s| s.downcast_mut::<ListState>())
		else {
			return;
		};
		if !ls.virt || !ls.own {
			return;
		}
		st.refit.push(id.clone());
		st.dirty = true;
		let now = ui.now;
		ui.wake_at(now);
	});
	for (kind, ev) in [(EventKind::Click, "select"), (EventKind::DblClick, "activate")] {
		let list = list.clone();
		cx.on(spacer, kind, move |st: &mut State, ui, e: &mut Event| {
			let row = ui
				.inclusive_ancestors(e.target)
				.take_while(|&n| n != spacer)
				.find(|&n| ui.attr(n, "data-item").is_some());
			let Some(row) = row else { return };
			if ui.has_class(row, "off") {
				return;
			}
			let Some(item) = ui
				.attr(row, "data-item")
				.and_then(|v| v.text())
				.map(|v| v.into_owned())
			else {
				return;
			};
			e.stop();
			st.event(json!({ "ev": ev, "id": list, "item": item }));
		});
	}
	ListDom { scroller, slot, spacer, empty }
}

/// Scrolls `ls`'s own scroller so `item` shows at `at`; false when the list
/// does not scroll itself or does not show `item`.
fn scroll_to_item<A: 'static>(
	ui: &mut Ui<A>,
	nodes: &FxHashMap<String, Mounted>,
	ls: &ListState,
	item: &str,
	at: RevealAt,
) -> bool {
	let Some(dom) = ls.dom.filter(|_| ls.own) else {
		return false;
	};
	ui.flush();
	let span = if ls.virt {
		ls.rows.iter().position(|r| r.id == item).map(|i| {
			#[expect(clippy::cast_precision_loss, reason = "row indices stay far below 2^24")]
			let y = i as f32 * ls.row_h;
			(ui.offset_in(dom.spacer, dom.scroller)[1] + y, ls.row_h)
		})
	} else {
		nodes
			.get(item)
			.map(|k| k.el)
			.filter(|&el| ui.contains(el) && ui.parent(el) == Some(dom.slot))
			.map(|el| (ui.offset_in(el, dom.scroller)[1], ui.box_size(el)[1]))
	};
	let Some((top, h)) = span else { return false };
	let [left, current] = ui.node(dom.scroller).scroll;
	let view_h = ui.client_size(dom.scroller)[1];
	let y = reveal_offset(top, h, current, view_h, at);
	ui.scroll_to(dom.scroller, left, y, ScrollBehavior::Instant);
	true
}

/// Refills a virtual list's window from its scroll offset (own scroller)
/// or the part of it the host shows.
fn refill<A: HasUi>(cx: &mut Cx<'_, A>, ls: &mut ListState) {
	let Some(dom) = ls.dom.filter(|_| ls.virt) else {
		return;
	};
	let off = cx.ui.offset_in(dom.spacer, dom.scroller)[1];
	let (top, bottom) = if ls.own {
		let top = cx.ui.node(dom.scroller).scroll[1];
		(top, top + cx.ui.client_size(dom.scroller)[1])
	} else if let Some(part) = cx.visible_part(dom.scroller) {
		part
	} else {
		// Not in `main`: what of it is inside the window.
		let r = client_rect(cx.ui, dom.scroller);
		let vh = cx.ui.viewport[1];
		((-r.y).clamp(0.0, r.h), (vh - r.y).clamp(0.0, r.h))
	};
	if ls.fill(cx.ui, cx.surface.doc(), top - off, bottom - off) {
		cx.st.dirty = true;
	}
	if ls
		.first_paint
		.is_some_and(|first| cx.ui.painted_frames() <= first)
	{
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
}

// ---------------------------------------------------------------- tabs

/// One drawn tab.
struct Tab {
	/// Tab id.
	id:    String,
	/// Its element.
	el:    NodeId,
	/// Label drawn.
	label: Vec<Span>,
}

/// A drawn `tabs` strip.
#[derive(Default)]
struct TabsState {
	/// Tabs in order.
	tabs:   Vec<Tab>,
	/// Active id drawn.
	active: Option<String>,
	/// Click handler attached.
	bound:  bool,
}

/// Builds or patches a `tabs` strip.
fn render_tabs<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let items: Vec<(&str, Vec<Span>)> = p
		.arr("items")
		.iter()
		.filter_map(|t| {
			let t = Props(t.as_object()?);
			Some((t.str("id")?, t.text("label")))
		})
		.collect();
	let el = m.el;
	let ts = m.state::<TabsState>();
	let ui = &mut *cx.ui;
	let same =
		ts.tabs.len() == items.len() && ts.tabs.iter().zip(&items).all(|(t, (id, _))| t.id == *id);
	if same {
		for (tab, (_, label)) in ts.tabs.iter_mut().zip(&items) {
			if tab.label != *label {
				text::render(ui, tab.el, label);
				tab.label.clone_from(label);
			}
		}
	} else {
		for tab in ts.tabs.drain(..) {
			ui.remove(tab.el);
		}
		for (id, label) in &items {
			let tab = ui.create(Tag::Div);
			ui.add_class(tab, "sf-tab");
			ui.set_attr(tab, "role", "tab");
			ui.set_attr(tab, "aria-selected", "false");
			ui.set_attr(tab, "data-tab", (*id).to_owned());
			text::render(ui, tab, label);
			ui.append(el, tab);
			ts.tabs
				.push(Tab { id: (*id).to_owned(), el: tab, label: label.clone() });
		}
		ts.active = None;
	}
	let active = p.str("active");
	if !same || ts.active.as_deref() != active {
		for tab in &ts.tabs {
			let on = Some(tab.id.as_str()) == active;
			ui.toggle_class(tab.el, "on", on);
			ui.set_attr(tab.el, "aria-selected", if on { "true" } else { "false" });
		}
		ts.active = active.map(str::to_owned);
	}
	if !ts.bound {
		ts.bound = true;
		ui.set_attr(el, "role", "tablist");
		let id = node.id().to_owned();
		cx.on(el, EventKind::Click, move |st: &mut State, ui, e: &mut Event| {
			let tab = ui
				.inclusive_ancestors(e.target)
				.take_while(|&n| n != el)
				.find_map(|n| {
					ui.attr(n, "data-tab")
						.and_then(|v| v.text())
						.map(|v| v.into_owned())
				});
			let Some(tab) = tab else { return };
			e.stop();
			st.event(json!({ "ev": "select", "id": id, "item": tab }));
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn window_at_top_mounts_visible_rows_plus_overscan_below() {
		assert_eq!(window(0.0, 100.0, 20.0, 1000, 0), 0..5);
		assert_eq!(window(0.0, 100.0, 20.0, 1000, 3), 0..8);
	}

	#[test]
	fn window_counts_partly_visible_rows() {
		// Rows 0 (10..20 visible) through 5 (100..110 visible).
		assert_eq!(window(10.0, 100.0, 20.0, 1000, 0), 0..6);
	}

	#[test]
	fn window_clamps_at_the_bottom() {
		assert_eq!(window(19_900.0, 200.0, 20.0, 1000, 3), 992..1000);
		// Scrolled past the end (stale offset): nothing beyond the count.
		let past = window(50_000.0, 100.0, 20.0, 1000, 2);
		assert!(past.end <= 1000 && past.start <= past.end, "{past:?}");
	}

	#[test]
	fn window_of_nothing_is_empty() {
		assert_eq!(window(0.0, 100.0, 20.0, 0, 3), 0..0);
		assert_eq!(window(0.0, 0.0, 20.0, 10, 3), 0..0);
		assert_eq!(window(0.0, 100.0, 0.0, 10, 3), 0..0);
	}

	/// `marks` as `(start, end)` pairs.
	fn runs(label: &str, filter: &str) -> Vec<(usize, usize)> {
		marks(label, filter)
			.into_iter()
			.map(|r| (r.start, r.end))
			.collect()
	}

	#[test]
	fn marks_prefer_a_contiguous_match_then_fuzzy_runs() {
		assert_eq!(runs("Session Lifecycle", "LIFE"), [(8, 12)]);
		assert_eq!(runs("session-lifecycle", "sl"), [(0, 1), (8, 9)]);
		assert_eq!(runs("abcdef", "abd"), [(0, 2), (3, 4)]);
		assert!(marks("abc", "zz").is_empty());
		assert!(marks("abc", "  ").is_empty());
	}

	#[test]
	fn split_marks_cuts_across_spans_and_keeps_styles() {
		let spans =
			[Span::plain("foo"), Span { t: "bar".into(), s: "accent".into(), ..Span::default() }];
		let cut = split_marks(&spans, &[Range { start: 2, end: 4 }]);
		let texts: Vec<(bool, Vec<(&str, &str)>)> = cut
			.iter()
			.map(|(m, r)| (*m, r.iter().map(|s| (s.t.as_str(), s.s.as_str())).collect()))
			.collect();
		assert_eq!(texts, [
			(false, vec![("fo", "")]),
			(true, vec![("o", ""), ("b", "accent")]),
			(false, vec![("ar", "accent")]),
		]);
	}

	#[test]
	fn reveal_offset_aligns_and_scrolls_least_for_nearest() {
		// View 100 px tall at 200.
		assert!((reveal_offset(250.0, 20.0, 200.0, 100.0, RevealAt::Nearest) - 200.0).abs() < 1e-6);
		assert!((reveal_offset(150.0, 20.0, 200.0, 100.0, RevealAt::Nearest) - 150.0).abs() < 1e-6);
		assert!((reveal_offset(300.0, 20.0, 200.0, 100.0, RevealAt::Nearest) - 220.0).abs() < 1e-6);
		assert!((reveal_offset(300.0, 20.0, 200.0, 100.0, RevealAt::Start) - 300.0).abs() < 1e-6);
		assert!((reveal_offset(300.0, 20.0, 200.0, 100.0, RevealAt::End) - 220.0).abs() < 1e-6);
	}
}
