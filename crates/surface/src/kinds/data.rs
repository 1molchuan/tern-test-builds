//! Data kinds (`docs/sdk/src/elements/data.md`): `kv`, `table` and `tree`.
//!
//! - `kv`: `items [{k, v}]` as an aligned two-column grid (`layout:grid`, the
//!   default: keys in `--t3`, values as spans) or one wrapping `k v · k v` line
//!   (`layout:inline`). DOM: `div.sf-kv(.inline) > div.sf-kv-item* >
//!   [span.sf-kv-sep, div.sf-kv-k, div.sf-kv-v]` (items are `display:contents`
//!   in the grid).
//! - `table`: `cols [{id, head, align, truncate, priority, grow}]` and `rows
//!   [{id, cells:{col: text | {meter}}}]` as a CSS grid with hairline rows and
//!   a small sans header. [`fit`] sizes the columns from their natural widths
//!   in cells: when they do not fit the element, the lowest `priority` columns
//!   hide first (ties: the rightmost first; a missing priority is 0) until they
//!   do or one is left ([`visible_columns`]); spare width goes to `grow`
//!   columns. Cells cut with an ellipsis per their column's `truncate` (`end`
//!   in CSS, `start`/`middle` by [`text::truncate`]). A cell `{"meter": {value,
//!   parts, thresholds, tone, title}}` is a thin bar across the cell instead of
//!   text, read as the `meter` kind reads those props ([`meter::parts`],
//!   [`meter::level`]): [`METER_CELLS`] wide naturally, as wide as the track in
//!   a `grow` column. DOM: `div.sf-table > div.sf-tbl(role=table) >
//!   [div.sf-tbl-row.head > div.sf-tbl-h*] + div.sf-tbl-row(role=row) >
//!   div.sf-tbl-c(role=cell)*` (rows are `display:contents`); a meter cell is
//!   `div.sf-tbl-c.meter > div.sf-meter[data-style=bar][data-level][data-tone]
//!   (role=meter) > div.sf-mt-track > (div.sf-mt-fill | div.sf-mt-part…)`.
//! - `tree`: `nodes [{id, label, icon, open, children}]` as a disclosure tree
//!   with 14px indents, guides and chevrons that turn. A chevron click opens or
//!   closes the item locally (remembered by item id until the program sends a
//!   different `open`) and tells the program
//!   `{"ev":"toggle","id":<tree>,"key":<item>,"collapsed":bool}`. DOM:
//!   `div.sf-tree(role=tree) > div.sf-tree-node(role=treeitem, --d depth,
//!   .shut) > [div.sf-tree-row > button.sf-tree-tw + span.sf-tree-ic +
//!   div.sf-tree-lbl] + div.sf-tree-kids(role=group) > div > items…`.
//!
//! Finite transcript viewports mount only their visible rows, then bounded
//! overscan after the visible window has completed its first paint,
//! between flow spacers. Table widths come from borrowed wire text, not rich
//! offscreen cells; trees index disclosure metadata independently of mounted
//! labels, so a window can unmount without forgetting local expansion. Grid
//! key/value rows use the transcript's measured/estimated ruler for wrapping.
//! Explicit full capture keeps every table/kv row and the nested tree DOM.
//! Mounted rows patch in place, retaining spans when their source is unchanged.

use std::ops::Range;

use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};
use stencil_icons::Icon;
use stencil_term::{Kind, Node};
use stencil_termview::{Child, Ruler};
use stencil_ui::{
	EventKind, HasUi, InlineStyle, NodeId, Tag, Ui,
	css::{Length, Property as P, TrackSize, Value as CssValue},
};

use crate::{
	icons,
	kinds::{
		chips, list,
		meter::{self, Part},
	},
	props::Props,
	text::{self, Span, Truncate},
	view::{Cx, FitWhen, Mounted, Pass, State, Viewport},
};

/// Horizontal padding of a table cell, both sides together (CSS px, zoomed
/// with the region; the grid overhangs the element by half of it on each
/// side, see `data.css`).
const CELL_PAD: f32 = 14.0;

/// Data rows mounted beyond each edge, using the list's shared window math.
const OVERSCAN: usize = 6;

/// Invisible rows wait for the visible window's first completed paint, not
/// merely an event-loop callback or another fit in the same frame.
#[derive(Default)]
struct FirstPaint {
	waiting: Option<u64>,
	ready:   bool,
}

impl FirstPaint {
	fn overscan(&mut self, part: Option<(f32, f32)>, count: usize, painted: u64) -> usize {
		let Some((top, bottom)) = part else {
			self.waiting = None;
			self.ready = true;
			return OVERSCAN;
		};
		if bottom <= top || count == 0 {
			self.waiting = None;
			return 0;
		}
		if self.ready {
			return OVERSCAN;
		}
		if self.waiting.is_some_and(|before| painted > before) {
			self.waiting = None;
			self.ready = true;
			return OVERSCAN;
		}
		self.waiting.get_or_insert(painted);
		0
	}

	const fn pending(&self) -> bool {
		self.waiting.is_some()
	}
}

/// Flow spacers, shared by the three data windows.
fn pads<A: 'static>(ui: &mut Ui<A>) -> [NodeId; 2] {
	std::array::from_fn(|_| {
		let el = ui.create(Tag::Div);
		ui.add_class(el, "sf-data-pad");
		ui.set_attr(el, "aria-hidden", "true");
		el
	})
}

/// A finite interval mounts no overscan when it has no visible content.
fn row_window(
	part: Option<(f32, f32)>,
	stride: f32,
	count: usize,
	overscan: usize,
) -> Range<usize> {
	part.map_or(0..count, |(top, bottom)| list::window(top, bottom - top, stride, count, overscan))
}

/// Writes spacer lengths in the region's CSS pixels.
#[expect(clippy::cast_precision_loss, reason = "data row counts stay below 2^24")]
fn size_pads<A: 'static>(
	ui: &mut Ui<A>,
	pads: [NodeId; 2],
	range: &Range<usize>,
	count: usize,
	stride: f32,
) {
	ui.style(pads[0])
		.set(P::Height, range.start as f32 * stride);
	ui.style(pads[1])
		.set(P::Height, count.saturating_sub(range.end) as f32 * stride);
	ui.toggle_class(pads[0], "sf-hidden", range.start == 0);
	ui.toggle_class(pads[1], "sf-hidden", range.end == count);
}

/// Builds or patches a `kv`, `table` or `tree` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	match node.kind() {
		Kind::Kv => kv(cx, node, m),
		Kind::Table => table(cx, node, m, pass.first),
		Kind::Tree => tree(cx, node, m, pass.first),
		_ => {},
	}
}

/// Puts `els` under `slot` in order, moving only what is out of place and
/// detaching whatever follows them.
fn place<A: 'static>(ui: &mut Ui<A>, slot: NodeId, els: &[NodeId]) {
	for (i, &el) in els.iter().enumerate() {
		let at = ui.children(slot).get(i).copied();
		if at != Some(el) {
			ui.insert_before(slot, el, at);
		}
	}
	while let Some(&extra) = ui.children(slot).get(els.len()) {
		ui.detach(extra);
	}
}

// ---------------------------------------------------------------- kv

/// A drawn `kv`.
#[derive(Default)]
struct Kv {
	/// First-paint gate for invisible overscan.
	paint:     FirstPaint,
	/// Items drawn, in order.
	items:     Vec<KvItem>,
	/// Variable-height rows use the transcript's measured/estimated ruler.
	ruler:     Ruler,
	/// Flow extents outside the mounted rows.
	pads:      Option<[NodeId; 2]>,
	/// Width at which measured heights are valid.
	width:     f32,
	/// Source version whose measured heights are current.
	version:   Option<u64>,
	/// Widest key from the raw source, independent of the mounted rows.
	key_width: usize,
	/// Cell geometry whose height estimates are current.
	cell:      (f32, f32),
}

/// One drawn key/value pair.
struct KvItem {
	/// Index in source `items`, independent of the mounted window.
	index: usize,
	/// `.sf-kv-item`.
	el:    NodeId,
	/// `.sf-kv-k`.
	k:     NodeId,
	/// `.sf-kv-v`.
	v:     NodeId,
	/// Key spans drawn.
	key:   Vec<Span>,
	/// Value spans drawn.
	val:   Vec<Span>,
}

/// Draws `kv` items, patching the pairs that changed.
fn kv<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let el = m.el;
	cx.ui
		.toggle_class(el, "inline", p.str("layout") == Some("inline"));
	let part = if p.str("layout") == Some("inline") && cx.env.viewport != Viewport::Hidden {
		None
	} else {
		cx.visible_part(el)
	};
	let line = cx.env.cell.1.max(1.0);
	let cw = cx.env.cell.0.max(1.0);
	let zoom = cx.st.zoom;
	let measured_width = cx.ui.box_size(el)[0];
	let width = if measured_width > 0.0 {
		measured_width
	} else {
		cx.ui.viewport[0]
	};
	let ui = &mut *cx.ui;
	let s = m.state::<Kv>();
	let items = p.arr("items");
	let source_changed = s.version != Some(node.version());
	if source_changed {
		s.key_width = items
			.iter()
			.filter_map(Value::as_object)
			.filter_map(|o| o.get("k"))
			.map(raw_width)
			.max()
			.unwrap_or(0);
	}
	let key = s.key_width;
	#[expect(clippy::cast_precision_loss, reason = "text widths below 2^24")]
	let key_px = key as f32 * cw;
	if part.is_some() {
		ui.set_style(
			el,
			InlineStyle::new()
				.with_text(P::GridTemplateColumns, &format!("{}px minmax(0, 1fr)", key_px / zoom)),
		);
	} else {
		ui.style(el).clear(P::GridTemplateColumns);
	}
	let old_width = s.width;
	s.width = width;
	let geometry_changed = s.cell != (cw, line);
	s.cell = (cw, line);
	s.version = Some(node.version());
	let spot = part.and_then(|(top, _)| s.ruler.spot(f64::from(top)));
	let value_width = (width - key_px - 14.0 * zoom).max(cw);
	s.ruler.children.resize(items.len(), Child::default());
	for (index, item) in items.iter().enumerate() {
		let height = &mut s.ruler.children[index];
		if !source_changed && !geometry_changed && (old_width - width).abs() < 0.5 {
			continue;
		}
		let rows = item
			.as_object()
			.and_then(|o| o.get("v"))
			.map_or(1, |value| raw_lines(value, (value_width / cw).floor().max(1.0)));
		#[expect(clippy::cast_precision_loss, reason = "row estimates below 2^24")]
		let px = rows as f32 * line + zoom;
		// KV entries are an unkeyed value array: their position is their
		// identity, unlike the protocol nodes on the main ruler.
		*height = Child { id: index as u64, px, after: zoom, measured: 0, element: None };
	}
	let part = part.map(|(top, bottom)| {
		let top_now = spot
			.and_then(|spot| s.ruler.y(spot))
			.unwrap_or(f64::from(top));
		#[expect(clippy::cast_possible_truncation, reason = "viewport px")]
		let top_now = top_now as f32;
		(top_now, top_now + bottom - top)
	});
	let visible = ruler_window(part, &s.ruler, 0);
	let overscan = s.paint.overscan(part, visible.len(), ui.painted_frames());
	let range = if overscan == 0 {
		visible
	} else {
		ruler_window(part, &s.ruler, overscan)
	};
	let mut old: FxHashMap<usize, KvItem> =
		s.items.drain(..).map(|item| (item.index, item)).collect();
	let pads = *s.pads.get_or_insert_with(|| pads(ui));
	let mut order = vec![pads[0]];
	for (i, item) in items.iter().enumerate().take(range.end).skip(range.start) {
		let item = item.as_object().map(Props);
		let key = item.map(|o| o.text("k")).unwrap_or_default();
		let val = item.map(|o| o.text("v")).unwrap_or_default();
		let mut drawn = old.remove(&i).unwrap_or_else(|| {
			let row = ui.create(Tag::Div);
			ui.add_class(row, "sf-kv-item");
			let sep = ui.create(Tag::Span);
			ui.add_class(sep, "sf-kv-sep");
			ui.set_attr(sep, "aria-hidden", "true");
			ui.append_text(sep, "·");
			ui.append(row, sep);
			let k = ui.create(Tag::Div);
			ui.add_class(k, "sf-kv-k");
			ui.append(row, k);
			let v = ui.create(Tag::Div);
			ui.add_class(v, "sf-kv-v");
			ui.append(row, v);
			ui.append(el, row);
			KvItem { index: i, el: row, k, v, key: Vec::new(), val: Vec::new() }
		});
		ui.toggle_class(drawn.el, "first", i == 0);
		if drawn.key != key || drawn.val != val {
			s.ruler.children[i].measured = 0;
		}
		if drawn.key != key {
			text::render(ui, drawn.k, &key);
			drawn.key = key;
		}
		if drawn.val != val {
			text::render(ui, drawn.v, &val);
			drawn.val = val;
		}
		order.push(drawn.el);
		s.items.push(drawn);
	}
	for gone in old.into_values() {
		ui.remove(gone.el);
	}
	order.push(pads[1]);
	for (pad, slice) in
		[(pads[0], &s.ruler.children[..range.start]), (pads[1], &s.ruler.children[range.end..])]
	{
		let height: f32 = slice.iter().map(|child| child.px).sum();
		ui.style(pad).set(P::Height, height / zoom);
		ui.toggle_class(pad, "sf-hidden", height == 0.0);
	}
	place(ui, el, &order);
	let pending = s.paint.pending();
	m.fit = Some(FitWhen { resize: true, scroll: true, always: pending, ..FitWhen::default() });
	if pending {
		ui.wake_at(cx.env.now);
	}
}

// ---------------------------------------------------------------- table

/// A column as the table was drawn with it.
#[derive(Clone, Debug, PartialEq)]
struct Col {
	/// Cell key in each row's `cells`.
	id:       String,
	/// Header spans.
	head:     Vec<Span>,
	/// `start`, `center` or `end`.
	align:    String,
	/// How cells cut.
	truncate: Truncate,
	/// Lower hides first.
	priority: f64,
	/// Share of spare width.
	grow:     f64,
}

impl Col {
	/// Parses one `cols` entry (`None` without an `id`).
	fn parse(value: &Value) -> Option<Self> {
		let p = Props(value.as_object()?);
		Some(Self {
			id:       p.str("id")?.to_owned(),
			head:     p.text("head"),
			align:    p.str("align").unwrap_or("start").to_owned(),
			truncate: Truncate::parse(p.str("truncate")),
			priority: p.num("priority").unwrap_or(0.0),
			grow:     p.num("grow").filter(|g| *g > 0.0).unwrap_or(0.0),
		})
	}
}

/// A drawn `table`.
#[derive(Default)]
struct Table {
	/// First-paint gate for invisible overscan.
	paint:    FirstPaint,
	/// `.sf-tbl`: the grid.
	grid:     Option<NodeId>,
	/// `.sf-tbl-probe`: a hidden row measured by [`fit`]: [`PROBE`] zeros
	/// in the cells' face, then each column's head at its natural width.
	probe:    Option<NodeId>,
	/// The probe's zeros.
	zeros:    Option<NodeId>,
	/// The probe's heads, by column (empty without heads).
	measures: Vec<NodeId>,
	/// Columns drawn.
	cols:     Vec<Col>,
	/// The header row and its cells (when any column has a head).
	head:     Option<(NodeId, Vec<NodeId>)>,
	/// Rows drawn, in order.
	rows:     Vec<Row>,
	/// Natural width of each column's cells, in cells (widest cell; heads
	/// are measured by [`fit`]).
	natural:  Vec<usize>,
	/// Which columns show.
	shown:    Vec<bool>,
	/// `grid-template-columns` set.
	template: Vec<TrackSize>,
	/// Unmounted rows' flow extents.
	pads:     Option<[NodeId; 2]>,
	/// Valid source rows, indexed without copying their cell contents.
	indices:  Vec<usize>,
	/// Version whose raw widths and row indices were prepared.
	version:  Option<u64>,
}

/// One drawn table row.
struct Row {
	/// Row id.
	id:    String,
	/// `.sf-tbl-row`.
	el:    NodeId,
	/// Cells by column.
	cells: Vec<Cell>,
}

/// One drawn cell.
struct Cell {
	/// `.sf-tbl-c`.
	el:    NodeId,
	/// Its full spans.
	spans: Vec<Span>,
	/// The width (cells) its text is cut to, `None` when shown whole.
	cut:   Option<usize>,
	/// The meter it shows instead of text: what it shows, its `.sf-meter`
	/// and its fills.
	meter: Option<(CellMeter, NodeId, Vec<NodeId>)>,
}

/// Natural width of a meter cell, in cells: the bar's floor; a `grow`
/// column stretches it.
const METER_CELLS: usize = 8;

/// A cell's `{"meter": {value, parts, thresholds, tone, title}}`: a thin
/// bar across the cell.
#[derive(Clone, Debug, PartialEq)]
struct CellMeter {
	/// The value (0–1), `None` with neither `value` nor `parts`.
	value: Option<f64>,
	/// What fills the bar ([`meter::parts`]).
	parts: Vec<Part>,
	/// `warn`/`bad` under `thresholds` ([`meter::level`]).
	level: Option<&'static str>,
	/// A known tone coloring the fill.
	tone:  Option<String>,
	/// Tooltip: `title`, else the labeled parts ([`meter::tip`]).
	title: String,
}

impl CellMeter {
	/// Reads a cell value, `None` unless it is a meter object.
	fn parse(cell: &Value) -> Option<Self> {
		let p = Props(cell.as_object()?.get("meter")?.as_object()?);
		let raw = p.arr("parts");
		let parts = meter::parts(p.num("value"), raw);
		let value = p
			.num("value")
			.or_else(|| (!raw.is_empty()).then(|| parts.iter().map(|p| p.value).sum()))
			.map(|v| v.clamp(0.0, 1.0));
		let th = p.obj("thresholds");
		Some(Self {
			value,
			level: meter::level(value, th.and_then(|t| t.num("warn")), th.and_then(|t| t.num("bad"))),
			tone: p.tone().map(str::to_owned),
			title: p
				.str("title")
				.map_or_else(|| meter::tip(&parts), str::to_owned),
			parts,
		})
	}

	/// Whether `other` can be drawn by refilling this meter's bar.
	fn same_bar(&self, other: &Self) -> bool {
		self.parts.len() == other.parts.len()
			&& self
				.parts
				.iter()
				.zip(&other.parts)
				.all(|(a, b)| a.token == b.token && a.hatch == b.hatch && a.label == b.label)
	}
}

/// Shows `next` in `cell`: builds `div.sf-meter > div.sf-mt-track > fills`
/// when the bar's structure changed, else refills and retints it in place.
fn draw_meter<A: 'static>(ui: &mut Ui<A>, cell: &mut Cell, next: CellMeter) {
	if cell.meter.as_ref().is_some_and(|(m, ..)| *m == next) {
		return;
	}
	let (bar, fills) = match cell.meter.take() {
		Some((old, bar, fills)) if old.same_bar(&next) => {
			meter::fill_bar(ui, &fills, &next.parts, false);
			(bar, fills)
		},
		_ => {
			ui.clear_children(cell.el);
			let bar = ui.create(Tag::Div);
			ui.add_class(bar, "sf-meter");
			ui.set_attr(bar, "data-style", "bar");
			ui.set_attr(bar, "data-size", "sm");
			ui.set_attr(bar, "role", "meter");
			ui.set_attr(bar, "aria-valuemin", "0");
			ui.set_attr(bar, "aria-valuemax", "100");
			let fills = meter::build_bar(ui, bar, &next.parts, &[]);
			meter::fill_bar(ui, &fills, &next.parts, false);
			ui.append(cell.el, bar);
			(bar, fills)
		},
	};
	if let Some(v) = next.value {
		ui.set_attr(bar, "aria-valuenow", format!("{}", (v * 100.0).round()));
		ui.remove_class(bar, "unknown");
	} else {
		ui.remove_attr(bar, "aria-valuenow");
		ui.add_class(bar, "unknown");
	}
	if let Some(l) = next.level {
		ui.set_attr(bar, "data-level", l);
	} else {
		ui.remove_attr(bar, "data-level");
	}
	match &next.tone {
		Some(t) => ui.set_attr(bar, "data-tone", t.clone()),
		None => ui.remove_attr(bar, "data-tone"),
	}
	if next.title.is_empty() {
		ui.remove_attr(bar, "title");
	} else {
		ui.set_attr(bar, "title", next.title.clone());
	}
	ui.add_class(cell.el, "meter");
	cell.spans.clear();
	cell.cut = None;
	cell.meter = Some((next, bar, fills));
}

/// Draws a `table`, reconciling rows by id and patching changed cells.
fn table<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, first: bool) {
	let p = Props(node.props());
	let el = m.el;
	let part = cx.visible_part(el);
	let stride = cx.st.css(cx.env.cell.1) + 6.0;
	let zoom = cx.st.zoom;
	let ui = &mut *cx.ui;
	let s = m.state::<Table>();
	if first {
		let grid = ui.create(Tag::Div);
		ui.add_class(grid, "sf-tbl");
		ui.set_attr(grid, "role", "table");
		ui.append(el, grid);
		s.grid = Some(grid);
		let probe = ui.create(Tag::Div);
		ui.add_class(probe, "sf-tbl-probe");
		ui.set_attr(probe, "aria-hidden", "true");
		let zeros = ui.create(Tag::Span);
		ui.append_text(zeros, &"0".repeat(PROBE));
		ui.append(probe, zeros);
		ui.append(el, probe);
		s.probe = Some(probe);
		s.zeros = Some(zeros);
	}
	let Some(grid) = s.grid else { return };
	let cols: Vec<Col> = p.arr("cols").iter().filter_map(Col::parse).collect();
	if cols != s.cols {
		// New columns: every row redraws.
		ui.clear_children(grid);
		s.rows.clear();
		s.pads = Some(pads(ui));
		s.head = None;
		s.shown = vec![true; cols.len()];
		s.template.clear();
		for gone in s.measures.drain(..) {
			ui.remove(gone);
		}
		if cols.iter().any(|c| !c.head.is_empty()) {
			let row = ui.create(Tag::Div);
			ui.add_class(row, "sf-tbl-row");
			ui.add_class(row, "head");
			ui.set_attr(row, "role", "row");
			let mut heads = Vec::with_capacity(cols.len());
			for col in &cols {
				let h = ui.create(Tag::Div);
				ui.add_class(h, "sf-tbl-h");
				ui.set_attr(h, "role", "columnheader");
				align_class(ui, h, &col.align);
				text::render(ui, h, &col.head);
				ui.append(row, h);
				heads.push(h);
				if let Some(probe) = s.probe {
					let h = ui.create(Tag::Div);
					ui.add_class(h, "sf-tbl-h");
					text::render(ui, h, &col.head);
					ui.append(probe, h);
					s.measures.push(h);
				}
			}
			s.head = Some((row, heads));
		}
		s.cols = cols;
		s.version = None;
	}
	let mut old: FxHashMap<String, Row> = s.rows.drain(..).map(|r| (r.id.clone(), r)).collect();
	let mut order = Vec::new();
	if let Some((row, _)) = &s.head
		&& part.is_none_or(|(top, bottom)| bottom > top)
	{
		ui.set_attr(*row, "aria-rowindex", "1");
		order.push(*row);
	}
	let raw = p.arr("rows");
	if s.version != Some(node.version()) {
		let mut seen = FxHashSet::default();
		s.indices.clear();
		s.natural = vec![0; s.cols.len()];
		for (index, value) in raw.iter().enumerate() {
			let Some(row) = value.as_object().map(Props) else {
				continue;
			};
			let Some(id) = row.str("id") else { continue };
			if !seen.insert(id) {
				continue;
			}
			s.indices.push(index);
			let cells = row.obj("cells");
			for (col, width) in s.cols.iter().zip(&mut s.natural) {
				*width = (*width).max(cells.and_then(|c| c.0.get(&col.id)).map_or(0, cell_width));
			}
		}
		s.version = Some(node.version());
	}
	let head_h = if s.head.is_some() { 24.0 * zoom } else { 0.0 };
	let part = part.map(|(top, bottom)| {
		if bottom <= top || bottom <= head_h {
			(0.0, 0.0)
		} else {
			((top - head_h).max(0.0), (bottom - head_h).max(0.0))
		}
	});
	let visible = row_window(part, stride * zoom, s.indices.len(), 0);
	let overscan = s.paint.overscan(part, visible.len(), ui.painted_frames());
	let range = if overscan == 0 {
		visible
	} else {
		row_window(part, stride * zoom, s.indices.len(), overscan)
	};
	let pads = *s.pads.get_or_insert_with(|| pads(ui));
	order.push(pads[0]);
	for index in range.clone() {
		let Some(row) = raw[s.indices[index]].as_object().map(Props) else {
			continue;
		};
		let Some(id) = row.str("id") else { continue };
		let cells = row.obj("cells");
		let mut drawn = old.remove(id).unwrap_or_else(|| {
			let el = ui.create(Tag::Div);
			ui.add_class(el, "sf-tbl-row");
			ui.set_attr(el, "role", "row");
			let cells = s
				.cols
				.iter()
				.enumerate()
				.map(|(i, col)| {
					let c = ui.create(Tag::Div);
					ui.add_class(c, "sf-tbl-c");
					ui.set_attr(c, "role", "cell");
					align_class(ui, c, &col.align);
					ui.toggle_class(c, "off", !s.shown.get(i).copied().unwrap_or(true));
					ui.append(el, c);
					Cell { el: c, spans: Vec::new(), cut: None, meter: None }
				})
				.collect();
			Row { id: id.to_owned(), el, cells }
		});
		ui.set_attr(
			drawn.el,
			"aria-rowindex",
			(index + 1 + usize::from(s.head.is_some())).to_string(),
		);
		ui.set_attr(drawn.el, "data-key", id.to_owned());
		ui.toggle_class(drawn.el, "last", index + 1 == s.indices.len());
		for (col, cell) in s.cols.iter().zip(&mut drawn.cells) {
			let value = cells.and_then(|c| c.0.get(&col.id));
			if let Some(next) = value.and_then(CellMeter::parse) {
				draw_meter(ui, cell, next);
				continue;
			}
			let spans = value.map(Span::parse).unwrap_or_default();
			if cell.spans != spans || cell.meter.is_some() {
				if cell.meter.take().is_some() {
					ui.remove_class(cell.el, "meter");
				}
				text::render(ui, cell.el, &spans);
				cell.spans = spans;
				cell.cut = None;
			}
		}
		order.push(drawn.el);
		s.rows.push(drawn);
	}
	for gone in old.into_values() {
		ui.remove(gone.el);
	}
	order.push(pads[1]);
	size_pads(ui, pads, &range, s.indices.len(), stride);
	ui.set_attr(
		grid,
		"aria-rowcount",
		(s.indices.len() + usize::from(s.head.is_some())).to_string(),
	);
	place(ui, grid, &order);
	let pending = s.paint.pending();
	m.fit = Some(FitWhen { resize: true, scroll: true, always: pending, ..FitWhen::default() });
	if pending {
		ui.wake_at(cx.env.now);
	}
}

/// Width from the wire, without allocating styled spans or meter parts.
fn raw_width(value: &Value) -> usize {
	match value {
		Value::String(s) => s.chars().count(),
		Value::Array(spans) => spans
			.iter()
			.map(|span| match span {
				Value::String(s) => s.chars().count(),
				Value::Object(o) => o
					.get("t")
					.and_then(Value::as_str)
					.map_or(0, |s| s.chars().count()),
				_ => 0,
			})
			.sum(),
		_ => 0,
	}
}

/// Estimated wrapped lines without allocating offscreen styled text.
#[expect(clippy::cast_precision_loss, reason = "text widths below 2^24")]
fn raw_lines(value: &Value, columns: f32) -> usize {
	let mut lines = 1;
	let mut width = 0usize;
	let mut add = |s: &str| {
		for c in s.chars() {
			if c == '\n' {
				lines += 1;
				width = 0;
			} else {
				width += 1;
				if width as f32 > columns {
					lines += 1;
					width = 1;
				}
			}
		}
	};
	match value {
		Value::String(s) => add(s),
		Value::Array(spans) => {
			for span in spans {
				if let Some(s) = span
					.as_str()
					.or_else(|| span.get("t").and_then(Value::as_str))
				{
					add(s);
				}
			}
		},
		_ => {},
	}
	lines
}

/// Variable data rows share the transcript ruler's box/gap semantics.
fn ruler_window(part: Option<(f32, f32)>, ruler: &Ruler, overscan: usize) -> Range<usize> {
	let Some((top, bottom)) = part else {
		return 0..ruler.children.len();
	};
	if bottom <= top {
		return 0..0;
	}
	let first = ruler
		.spot(f64::from(top.max(0.0)))
		.map_or(ruler.children.len(), |s| s.index);
	let last = ruler
		.spot(f64::from(bottom.max(0.0).next_down()))
		.map_or(ruler.children.len(), |s| s.index + 1);
	first.saturating_sub(overscan)..last.saturating_add(overscan).min(ruler.children.len())
}

fn cell_width(value: &Value) -> usize {
	if value
		.as_object()
		.and_then(|o| o.get("meter"))
		.is_some_and(Value::is_object)
	{
		METER_CELLS
	} else {
		raw_width(value)
	}
}

/// Sets `ta-center` / `ta-end` on a cell for `align`.
fn align_class<A: 'static>(ui: &mut Ui<A>, el: NodeId, align: &str) {
	ui.toggle_class(el, "ta-center", align == "center");
	ui.toggle_class(el, "ta-end", align == "end");
}

/// Which columns show when their widths (px, gaps included) must fit
/// `available` px: the lowest `priorities` hide first, ties from the right,
/// until the rest fit or one is left. A missing priority reads as 0.
pub fn visible_columns(widths: &[f32], priorities: &[f64], available: f32) -> Vec<bool> {
	let mut shown = vec![true; widths.len()];
	let mut total: f32 = widths.iter().sum();
	let mut order: Vec<usize> = (0..widths.len()).collect();
	let priority = |i: usize| priorities.get(i).copied().unwrap_or(0.0);
	order.sort_by(|&a, &b| priority(a).total_cmp(&priority(b)).then(b.cmp(&a)));
	let mut left = widths.len();
	for i in order {
		// Sub-pixel slack absorbs float sums.
		if total <= available + 0.01 || left <= 1 {
			break;
		}
		shown[i] = false;
		total -= widths[i];
		left -= 1;
	}
	shown
}

/// Cells a `grow` column keeps before other columns give up width.
const ELASTIC_CELLS: f32 = 24.0;

/// Width (px) a column needs to show: its natural width, or for a `grow`
/// column at most `floor` (it cuts its cells instead of pushing others out).
fn needed(natural: f32, grow: f64, floor: f32) -> f32 {
	if grow > 0.0 {
		natural.min(floor)
	} else {
		natural
	}
}

/// Track widths (px) for the shown columns: natural widths, spare width
/// shared by `grow`. Overflow comes out of the `grow` columns first, each
/// down to `floor`, so ids and numbers beside a long command never cut;
/// what still overflows is taken from every column proportionally.
fn track_widths(natural: &[f32], grow: &[f64], available: f32, floor: f32) -> Vec<f32> {
	let sum: f32 = natural.iter().sum();
	let spare = available - sum;
	let weight: f64 = grow.iter().sum();
	if spare < 0.0 && sum > 0.0 {
		let room: Vec<f32> = natural
			.iter()
			.zip(grow)
			.map(|(&w, &g)| if g > 0.0 { (w - floor).max(0.0) } else { 0.0 })
			.collect();
		let elastic: f32 = room.iter().sum();
		let taken = (-spare).min(elastic);
		let widths: Vec<f32> = natural
			.iter()
			.zip(&room)
			.map(|(&w, &r)| {
				if elastic > 0.0 {
					w - taken * r / elastic
				} else {
					w
				}
			})
			.collect();
		let rest = -spare - taken;
		let left: f32 = widths.iter().sum();
		return widths
			.iter()
			.map(|&w| {
				if rest > 0.0 && left > 0.0 {
					(w - rest * w / left).max(0.0)
				} else {
					w
				}
			})
			.collect();
	}
	natural
		.iter()
		.zip(grow)
		.map(|(&w, &g)| {
			if spare > 0.0 && weight > 0.0 {
				#[expect(clippy::cast_possible_truncation, reason = "a share in 0..=1")]
				let share = (g / weight) as f32;
				w + spare * share
			} else {
				w
			}
		})
		.collect()
}

/// Characters in a table's advance probe.
const PROBE: usize = 32;

/// Hides low-priority columns that do not fit, sizes the tracks and cuts
/// `start`/`middle` cells to their column.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	match node.kind() {
		Kind::Kv => {
			let zoom = cx.st.zoom;
			let s = m.state::<Kv>();
			for item in &s.items {
				let h = cx.ui.box_size(item.k)[1].max(cx.ui.box_size(item.v)[1]);
				if h > 0.0 {
					s.ruler.children[item.index] = Child {
						id:       item.index as u64,
						px:       h + zoom,
						after:    zoom,
						measured: 1,
						element:  None,
					};
				}
			}
			kv(cx, node, m);
			return;
		},
		Kind::Tree => {
			tree(cx, node, m, false);
			return;
		},
		Kind::Table => table(cx, node, m, false),
		_ => return,
	}
	let el = m.el;
	let cell = cx.env.cell.0;
	let zoom = cx.st.zoom;
	let pad = CELL_PAD * zoom;
	let available = cx.ui.box_size(el)[0] + pad;
	let ui = &mut *cx.ui;
	let s = m.state::<Table>();
	let Some(grid) = s.grid else { return };
	// The cells' text advance, not the grid's cell: a cell a hair under the
	// face's advance sizes a track that ellipsizes eight sha digits or a
	// five-digit PID.
	#[expect(clippy::cast_precision_loss, reason = "a small constant")]
	let cw = s
		.zeros
		.map(|z| ui.box_size(z)[0] / PROBE as f32)
		.filter(|w| *w > 0.0)
		.unwrap_or(cell)
		.max(1.0);
	// Whole pixels, rounded up: a track written to one decimal must not
	// fall a hair under its text. Heads are sans and measured as drawn.
	#[expect(clippy::cast_precision_loss, reason = "cell counts far below 2^24")]
	let natural: Vec<f32> = s
		.natural
		.iter()
		.enumerate()
		.map(|(i, &n)| {
			let head = s.measures.get(i).map_or(0.0, |&h| ui.box_size(h)[0]);
			(n as f32 * cw + pad).max(head).ceil()
		})
		.collect();
	let floor = ELASTIC_CELLS * cw + pad;
	let priorities: Vec<f64> = s.cols.iter().map(|c| c.priority).collect();
	let needs: Vec<f32> = natural
		.iter()
		.zip(&s.cols)
		.map(|(&w, c)| needed(w, c.grow, floor))
		.collect();
	let shown = visible_columns(&needs, &priorities, available);
	if shown != s.shown {
		for (i, &on) in shown.iter().enumerate() {
			if s.shown.get(i) == Some(&on) {
				continue;
			}
			if let Some((_, heads)) = &s.head {
				ui.toggle_class(heads[i], "off", !on);
			}
			for row in &s.rows {
				ui.toggle_class(row.cells[i].el, "off", !on);
			}
		}
		s.shown.clone_from(&shown);
	}
	let idx: Vec<usize> = (0..shown.len()).filter(|&i| shown[i]).collect();
	let nat: Vec<f32> = idx.iter().map(|&i| natural[i]).collect();
	let grow: Vec<f64> = idx.iter().map(|&i| s.cols[i].grow).collect();
	let tracks = track_widths(&nat, &grow, available, floor);
	let template: Vec<TrackSize> = tracks
		.iter()
		.map(|w| TrackSize::Length(Length::Px(w / zoom)))
		.collect();
	if template != s.template {
		ui.set_style(
			grid,
			InlineStyle::new().with(P::GridTemplateColumns, CssValue::GridTracks(template.clone())),
		);
		s.template = template;
	}
	for (&i, &w) in idx.iter().zip(&tracks) {
		let mode = s.cols[i].truncate;
		if mode == Truncate::End {
			continue;
		}
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "non-negative, small"
		)]
		let room = ((w - pad).max(0.0) / cw + 0.01).floor() as usize;
		for row in &mut s.rows {
			let cell = &mut row.cells[i];
			let cut = (text::width(&cell.spans) > room).then_some(room);
			if cut == cell.cut {
				continue;
			}
			let spans = match cut {
				Some(room) => text::truncate(&cell.spans, room, mode),
				None => cell.spans.clone(),
			};
			text::render(ui, cell.el, &spans);
			cell.cut = cut;
		}
	}
}

// ---------------------------------------------------------------- tree

/// A drawn `tree`.
#[derive(Default)]
struct Tree {
	/// First-paint gate for invisible overscan.
	paint:   FirstPaint,
	/// Items drawn, by item id.
	items:   FxHashMap<String, Item>,
	/// Local open state by item id (the user's chevron clicks).
	open:    FxHashMap<String, bool>,
	/// Program open props persist independently of the mounted row window.
	props:   FxHashMap<String, Option<bool>>,
	/// Flow extents of unmounted visible-preorder rows.
	pads:    Option<[NodeId; 2]>,
	/// Whether the current DOM is the flat finite tree.
	flat:    bool,
	/// Cheap visible-preorder metadata, rebuilt only on source/disclosure
	/// changes.
	rows:    Vec<TreeRow>,
	version: Option<u64>,
}

/// One drawn tree item.
struct Item {
	/// `.sf-tree-node` (treeitem).
	node:   NodeId,
	/// `.sf-tree-row`.
	row:    NodeId,
	/// The chevron button.
	tw:     NodeId,
	/// Icon holder.
	ic:     NodeId,
	/// Label.
	lbl:    NodeId,
	/// `.sf-tree-kids` (group).
	group:  NodeId,
	/// Where the children go.
	kids:   NodeId,
	/// Label spans drawn.
	label:  Vec<Span>,
	/// Icon name drawn.
	icon:   Option<String>,
	/// Depth drawn.
	depth:  usize,
	/// Whether it has children.
	parent: bool,
	/// Whether it shows open.
	open:   bool,
}

/// Draws a `tree`, reconciling items by id.
fn tree<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, first: bool) {
	let el = m.el;
	if first {
		cx.ui.set_attr(el, "role", "tree");
		let tree_id = node.id().to_owned();
		cx.on(el, EventKind::Click, move |st: &mut State, ui, ev| {
			let tw = ui
				.inclusive_ancestors(ev.target)
				.find(|&n| ui.has_class(n, "sf-tree-tw"));
			let Some(key) = tw
				.and_then(|n| ui.attr(n, "data-key"))
				.and_then(|v| v.text())
				.map(|v| v.into_owned())
			else {
				return;
			};
			let Some(m) = st.nodes.get_mut(&tree_id) else {
				return;
			};
			let t = m.state::<Tree>();
			let Some(item) = t.items.get_mut(&key).filter(|i| i.parent) else {
				return;
			};
			let open = !item.open;
			show_open(ui, item, open);
			t.open.insert(key.clone(), open);
			t.version = None;
			ev.stop();
			st.event(json!({ "ev": "toggle", "id": tree_id, "key": key, "collapsed": !open }));
			// A windowed tree mounts its rows only while drawing: nothing
			// else redraws it once its first paint is over.
			st.refit.push(tree_id.clone());
			st.dirty = true;
		});
	}
	let part = cx.visible_part(el);
	let stride = cx.st.css(cx.env.cell.1) + 6.0;
	let zoom = cx.st.zoom;
	let ui = &mut *cx.ui;
	let t = m.state::<Tree>();
	let flat = part.is_some();
	if flat != t.flat {
		ui.clear_children(el);
		t.items.clear();
		t.pads = None;
		t.flat = flat;
	}
	ui.toggle_class(el, "windowed", flat);
	let source = Props(node.props()).arr("nodes");
	if t.version != Some(node.version()) {
		let mut seen = FxHashSet::default();
		let mut rows = Vec::new();
		tree_rows(source, 0, true, t, &mut seen, &mut Vec::new(), &mut rows);
		t.open.retain(|id, _| seen.contains(id.as_str()));
		t.props.retain(|id, _| seen.contains(id.as_str()));
		// The window below is picked within the tree's height as last laid
		// out: with more or fewer rows, pick it again once that settled.
		if flat && rows.len() != t.rows.len() {
			cx.st.refit.push(node.id().to_owned());
		}
		t.rows = rows;
		t.version = Some(node.version());
	}
	let mut seen = FxHashSet::default();
	let visible = row_window(part, stride * zoom, t.rows.len(), 0);
	let overscan = t.paint.overscan(part, visible.len(), ui.painted_frames());
	let roots = if flat {
		let range = if overscan == 0 {
			visible
		} else {
			row_window(part, stride * zoom, t.rows.len(), overscan)
		};
		let pads = *t.pads.get_or_insert_with(|| pads(ui));
		let mut roots = vec![pads[0]];
		let mut mounted = FxHashSet::default();
		for row in &t.rows[range.clone()] {
			let Some(p) = tree_props(source, &row.path) else {
				continue;
			};
			let id = row.id.as_str();
			mounted.insert(id.to_owned());
			let item = t
				.items
				.entry(id.to_owned())
				.or_insert_with(|| new_item(ui, id));
			draw_item(ui, item, p, row.depth, row.parent, row.open);
			ui.set_attr(item.node, "aria-posinset", row.position.to_string());
			ui.set_attr(item.node, "aria-setsize", row.siblings.to_string());
			roots.push(item.node);
		}
		for id in t
			.items
			.keys()
			.filter(|id| !mounted.contains(*id))
			.cloned()
			.collect::<Vec<_>>()
		{
			if let Some(item) = t.items.remove(&id) {
				ui.remove(item.node);
			}
		}
		size_pads(ui, pads, &range, t.rows.len(), stride);
		roots.push(pads[1]);
		roots
	} else {
		items(ui, t, source, 0, &mut seen)
	};
	place(ui, el, &roots);
	let gone: Vec<String> = if flat {
		Vec::new()
	} else {
		t.items
			.keys()
			.filter(|k| !seen.contains(k.as_str()))
			.cloned()
			.collect()
	};
	for id in gone {
		if let Some(item) = t.items.remove(&id)
			&& ui.contains(item.node)
		{
			ui.remove(item.node);
		}
		t.open.remove(&id);
	}
	let pending = t.paint.pending();
	m.fit = Some(FitWhen { resize: true, scroll: true, always: pending, ..FitWhen::default() });
	if pending {
		ui.wake_at(cx.env.now);
	}
}

/// Source paths and disclosure metadata; rich labels/icons are read only on
/// mount.
struct TreeRow {
	id:       String,
	path:     Vec<usize>,
	depth:    usize,
	parent:   bool,
	open:     bool,
	position: usize,
	siblings: usize,
}

/// Visible preorder with stable program/local disclosure state, including
/// reconciliation of changed props on descendants that are currently shut.
fn tree_rows<'a>(
	nodes: &'a [Value],
	depth: usize,
	visible: bool,
	t: &mut Tree,
	seen: &mut FxHashSet<&'a str>,
	path: &mut Vec<usize>,
	rows: &mut Vec<TreeRow>,
) {
	let mut sibling_ids = FxHashSet::default();
	let siblings = nodes
		.iter()
		.filter_map(|v| v.as_object()?.get("id")?.as_str())
		.filter(|id| !seen.contains(*id) && sibling_ids.insert(*id))
		.count();
	let mut position = 0;
	for (index, value) in nodes.iter().enumerate() {
		let Some(p) = value.as_object().map(Props) else {
			continue;
		};
		let Some(id) = p.str("id") else { continue };
		if !seen.insert(id) {
			continue;
		}
		position += 1;
		let prop = p.bool("open");
		if t.props.get(id) != Some(&prop) {
			t.open.remove(id);
			t.props.insert(id.to_owned(), prop);
		}
		let open = t
			.open
			.get(id)
			.copied()
			.unwrap_or_else(|| prop.unwrap_or(false));
		let children = p.arr("children");
		let before = seen.len();
		let row_index = rows.len();
		path.push(index);
		if visible {
			rows.push(TreeRow {
				id: id.to_owned(),
				path: path.clone(),
				depth,
				parent: false,
				open,
				position,
				siblings,
			});
		}
		tree_rows(children, depth + 1, visible && open, t, seen, path, rows);
		if visible {
			rows[row_index].parent = seen.len() > before;
		}
		path.pop();
	}
}

/// Resolves a cached source path without copying the node's rich content.
fn tree_props<'a>(mut nodes: &'a [Value], path: &[usize]) -> Option<Props<'a>> {
	for (depth, &index) in path.iter().enumerate() {
		let p = Props(nodes.get(index)?.as_object()?);
		if depth + 1 == path.len() {
			return Some(p);
		}
		nodes = p.arr("children");
	}
	None
}

/// Patches only a mounted item's rich label, icon and disclosure affordance.
fn draw_item<A: 'static>(
	ui: &mut Ui<A>,
	item: &mut Item,
	p: Props<'_>,
	depth: usize,
	parent: bool,
	open: bool,
) {
	let label = p.text("label");
	if label != item.label {
		text::render(ui, item.lbl, &label);
		item.label = label;
	}
	let icon = p.str("icon");
	if icon != item.icon.as_deref() {
		ui.toggle_class(item.ic, "sf-hidden", icon.is_none());
		chips::set_icon(ui, item.ic, icon.and_then(icons::named));
		item.icon = icon.map(str::to_owned);
	}
	if depth != item.depth {
		item.depth = depth;
		ui.style(item.node).var("--d", depth);
		ui.set_attr(item.node, "aria-level", (depth + 1).to_string());
	}
	if parent != item.parent {
		item.parent = parent;
		ui.toggle_class(item.row, "leaf", !parent);
		ui.toggle_class(item.group, "sf-hidden", !parent);
		if parent {
			ui.remove_attr(item.tw, "tabindex");
			ui.remove_attr(item.tw, "aria-hidden");
		} else {
			ui.set_attr(item.tw, "tabindex", "-1");
			ui.set_attr(item.tw, "aria-hidden", "true");
			ui.remove_attr(item.node, "aria-expanded");
		}
	}
	if parent {
		show_open(ui, item, open);
	}
}

/// Draws the tree items `nodes` at `depth` and returns their elements in
/// order; records every id drawn in `seen`.
fn items<A: 'static>(
	ui: &mut Ui<A>,
	t: &mut Tree,
	nodes: &[Value],
	depth: usize,
	seen: &mut FxHashSet<String>,
) -> Vec<NodeId> {
	let mut els = Vec::with_capacity(nodes.len());
	for value in nodes {
		let Some(p) = value.as_object().map(Props) else {
			continue;
		};
		let Some(id) = p.str("id") else { continue };
		if !seen.insert(id.to_owned()) {
			continue;
		}
		if !t.items.contains_key(id) {
			let item = new_item(ui, id);
			t.items.insert(id.to_owned(), item);
		}
		let children = p.arr("children");
		let kids = items(ui, t, children, depth + 1, seen);
		let Some(item) = t.items.get_mut(id) else {
			continue;
		};
		place(ui, item.kids, &kids);
		let open = t
			.open
			.get(id)
			.copied()
			.unwrap_or_else(|| p.bool("open").unwrap_or(false));
		draw_item(ui, item, p, depth, !kids.is_empty(), open);
		els.push(item.node);
	}
	els
}

/// Mounts an empty tree item.
fn new_item<A: 'static>(ui: &mut Ui<A>, id: &str) -> Item {
	let node = ui.create(Tag::Div);
	ui.add_class(node, "sf-tree-node");
	ui.set_attr(node, "role", "treeitem");
	ui.set_attr(node, "aria-level", "1");
	ui.style(node).var("--d", 0);
	let row = ui.create(Tag::Div);
	ui.add_class(row, "sf-tree-row");
	ui.add_class(row, "leaf");
	ui.append(node, row);
	let tw = ui.create(Tag::Button);
	ui.add_class(tw, "sf-tree-tw");
	ui.set_attr(tw, "data-key", id.to_owned());
	ui.set_attr(tw, "tabindex", "-1");
	ui.set_attr(tw, "aria-hidden", "true");
	chips::append_icon(ui, tw, Icon::Chev);
	ui.append(row, tw);
	let ic = ui.create(Tag::Span);
	ui.add_class(ic, "sf-tree-ic");
	ui.add_class(ic, "sf-hidden");
	ui.set_attr(ic, "aria-hidden", "true");
	ui.append(row, ic);
	let lbl = ui.create(Tag::Div);
	ui.add_class(lbl, "sf-tree-lbl");
	ui.append(row, lbl);
	let group = ui.create(Tag::Div);
	ui.add_class(group, "sf-tree-kids");
	ui.add_class(group, "sf-hidden");
	ui.set_attr(group, "role", "group");
	ui.append(node, group);
	let kids = ui.create(Tag::Div);
	ui.append(group, kids);
	Item {
		node,
		row,
		tw,
		ic,
		lbl,
		group,
		kids,
		label: Vec::new(),
		icon: None,
		depth: 0,
		parent: false,
		open: false,
	}
}

/// Shows `item` open or closed: chevron, children, ARIA and tooltip.
fn show_open<A: 'static>(ui: &mut Ui<A>, item: &mut Item, open: bool) {
	item.open = open;
	ui.toggle_class(item.node, "shut", !open);
	ui.set_attr(item.node, "aria-expanded", if open { "true" } else { "false" });
	let label = if open { "Collapse" } else { "Expand" };
	ui.set_attr(item.tw, "title", label);
	ui.set_attr(item.tw, "aria-label", label);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn overscan_waits_for_a_completed_paint_not_another_fit() {
		let mut paint = FirstPaint::default();
		let visible = Some((0.0, 300.0));
		assert_eq!(paint.overscan(visible, 10_050, 7), 0);
		assert!(paint.pending());
		assert_eq!(
			paint.overscan(visible, 10_050, 7),
			0,
			"same-frame fit must not fill invisible rows"
		);
		assert_eq!(row_window(visible, 23.0, 10_050, 0), 0..14);
		assert_eq!(paint.overscan(visible, 10_050, 8), OVERSCAN);
		assert!(!paint.pending());
		assert_eq!(row_window(visible, 23.0, 10_050, OVERSCAN), 0..20);
	}

	#[test]
	fn hiding_cancels_a_pending_window_and_capture_never_waits() {
		let mut paint = FirstPaint::default();
		let visible = Some((0.0, 300.0));
		paint.overscan(visible, 10_050, 1);
		assert_eq!(paint.overscan(Some((0.0, 0.0)), 10_050, 1), 0);
		assert!(!paint.pending());
		assert_eq!(paint.overscan(visible, 10_050, 2), 0, "new visible window needs its own paint");
		assert_eq!(paint.overscan(None, 10_050, 2), OVERSCAN);
		assert!(!paint.pending());
	}

	#[test]
	fn hidden_data_has_no_rows_and_late_windows_are_bounded() {
		assert_eq!(row_window(Some((0.0, 0.0)), 23.0, 10_050, OVERSCAN), 0..0);
		let range = row_window(Some((230_000.0, 230_300.0)), 23.0, 10_050, OVERSCAN);
		assert!(range.start > 9_000);
		assert!(range.len() < 30);
		assert_eq!(row_window(None, 23.0, 10_050, OVERSCAN), 0..10_050);
	}

	#[test]
	fn offscreen_widths_match_rich_spans_without_preparing_them() {
		let wire = json!([{"t": "αβ", "s": "b", "href": "https://example.test"}, " tail"]);
		assert_eq!(raw_width(&wire), text::width(&Span::parse(&wire)));
		assert_eq!(
			cell_width(&json!({"meter": {"parts": [{"value": 0.5, "label": "x"}]}})),
			METER_CELLS
		);
		assert_eq!(raw_lines(&json!(["abc", {"t": "def\nx"}]), 4.0), 3);
	}

	#[test]
	fn disclosure_state_outlives_row_windows_but_changed_program_props_win() {
		let nodes = json!([{"id": "root", "open": true, "children": [
			{"id": "branch", "open": false, "children": [{"id": "leaf", "label": "last"}]},
		]}]);
		let mut tree = Tree::default();
		let index = |tree: &mut Tree, nodes: &Value| {
			let mut rows = Vec::new();
			tree_rows(
				nodes.as_array().expect("nodes"),
				0,
				true,
				tree,
				&mut FxHashSet::default(),
				&mut Vec::new(),
				&mut rows,
			);
			rows
		};
		assert_eq!(index(&mut tree, &nodes).len(), 2);
		tree.open.insert("branch".into(), true);
		assert_eq!(index(&mut tree, &nodes).len(), 3, "an unchanged prop keeps local expansion");
		let mut changed = nodes.clone();
		changed[0]["open"] = json!(false);
		changed[0]["children"][0]["open"] = json!(true);
		assert_eq!(index(&mut tree, &changed).len(), 1);
		assert!(
			!tree.open.contains_key("branch"),
			"even a shut ancestor reconciles descendant props"
		);
		changed[0]["open"] = json!(true);
		let rows = index(&mut tree, &changed);
		assert_eq!(rows.len(), 3);
		assert_eq!(
			tree_props(changed.as_array().expect("nodes"), &rows[2].path)
				.expect("real source node")
				.str("label"),
			Some("last")
		);
	}

	#[test]
	fn columns_that_fit_exactly_all_show() {
		assert_eq!(visible_columns(&[10.0, 20.0, 30.0], &[0.0, 0.0, 0.0], 60.0), [true, true, true]);
	}

	#[test]
	fn lowest_priority_hides_first_until_the_rest_fit() {
		// 100 over by 10: the priority-1 column goes, priority 2 stays.
		let shown = visible_columns(&[40.0, 30.0, 30.0], &[5.0, 1.0, 2.0], 90.0);
		assert_eq!(shown, [true, false, true]);
		// Over by more: priority 2 goes next.
		let shown = visible_columns(&[40.0, 30.0, 30.0], &[5.0, 1.0, 2.0], 45.0);
		assert_eq!(shown, [true, false, false]);
	}

	#[test]
	fn equal_priorities_hide_from_the_right() {
		let shown = visible_columns(&[20.0, 20.0, 20.0, 20.0], &[1.0, 1.0, 1.0, 1.0], 50.0);
		assert_eq!(shown, [true, true, false, false]);
		// A missing priority reads as 0, below explicit ones.
		let shown = visible_columns(&[20.0, 20.0, 20.0], &[3.0], 45.0);
		assert_eq!(shown, [true, true, false]);
	}

	#[test]
	fn the_highest_priority_column_stays_when_nothing_fits() {
		let shown = visible_columns(&[50.0, 50.0, 50.0], &[1.0, 3.0, 2.0], 10.0);
		assert_eq!(shown, [false, true, false]);
		assert_eq!(visible_columns(&[], &[], 0.0), Vec::<bool>::new());
	}

	#[test]
	fn spare_width_goes_to_grow_columns_and_overflow_shrinks_proportionally() {
		assert_eq!(track_widths(&[20.0, 30.0], &[0.0, 1.0], 100.0, 10.0), [20.0, 80.0]);
		assert_eq!(track_widths(&[20.0, 30.0], &[0.0, 0.0], 100.0, 10.0), [20.0, 30.0]);
		assert_eq!(track_widths(&[200.0], &[0.0], 100.0, 10.0), [100.0]);
	}

	#[test]
	fn a_long_grow_column_gives_way_before_its_neighbors_cut() {
		// `ps`: PID beside a long command keeps its width; the command cuts.
		assert_eq!(track_widths(&[40.0, 400.0], &[0.0, 1.0], 200.0, 100.0), [40.0, 160.0]);
		// Past the command's floor, the rest shrinks proportionally.
		assert_eq!(track_widths(&[100.0, 300.0], &[0.0, 1.0], 100.0, 100.0), [50.0, 50.0]);
		// Counting the command at its floor, the PID column stays shown.
		let needs = [needed(40.0, 0.0, 100.0), needed(400.0, 1.0, 100.0)];
		assert_eq!(visible_columns(&needs, &[3.0, 3.0], 200.0), [true, true]);
	}
}
