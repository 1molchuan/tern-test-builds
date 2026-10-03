//! The grid's DOM: mounting, layout, the row and header rings and what
//! each slot shows, selection classes, the inline editor's box, fitting
//! columns to content, and the programmatic API that drives them.

use std::rc::Rc;

use stencil_icons::Icon;
use stencil_ui::{
	ImageKey, InlineStyle, NodeId, PaintCx, ScrollBehavior, Tag, Ui,
	css::{FontFamily, Property, Value},
	gfx,
};

use super::{
	AUTOFIT_CAP, Align, CellKind, CellStyle, Columns, DEFAULT_WIDTH, EXTRA_HEIGHT, EditMode,
	EditStart, FIT_ROWS, Grid, GridHost, GridModel, HEADER_HEIGHT, OVERSCAN_PX, OVERSCAN_ROWS, Pos,
	ROW_HEIGHT, Rows, SelectMode, Sort,
	geom::{float, index, px},
};
use crate::components::{MAX_SPACER, decorative_icon};

/// A slot showing nothing.
pub(super) const NONE: usize = usize::MAX;

/// Distance in CSS px the mounted rows may drift from the base row before
/// slots are re-anchored (virtual pixels), keeping their `top`s precise.
const REANCHOR: f64 = 262_144.0;

/// Selection state bits of a cell.
const ON: u8 = 1;
/// The current cell.
const CUR: u8 = 2;
/// A drag hovers it.
const DROP: u8 = 4;

/// Lines a multi-line editor shows before it scrolls.
const EDITOR_LINES: usize = 8;

/// Narrowest multi-line editor in CSS px.
const EDITOR_MIN: f32 = 220.0;

/// One pooled body cell.
pub(super) struct CellSlot {
	/// `div.gr-c`.
	node:   NodeId,
	/// Its text node.
	text:   NodeId,
	/// The thumbnail, while it shows one.
	thumb:  Option<NodeId>,
	/// Model column shown ([`NONE`]: none).
	col:    usize,
	/// Written `left` (ring cells).
	left:   f32,
	/// Written `width`.
	width:  f32,
	/// Carries `hidden`.
	hidden: bool,
	/// Kind class.
	kind:   Option<CellKind>,
	/// Skeleton width class (loading cells).
	shade:  u8,
	/// Forced look written.
	style:  Option<CellStyle>,
	/// Thumbnail shown.
	image:  Option<ImageKey>,
	/// Tooltip written.
	title:  Option<String>,
	/// Selection bits.
	state:  u8,
}

/// One pooled row.
pub(super) struct RowSlot {
	/// `div.gr-row`.
	node:   NodeId,
	/// Its sticky leading part.
	fz:     NodeId,
	/// The row number cell.
	num:    NodeId,
	/// Its text node.
	digits: NodeId,
	/// Frozen cells (in the sticky part).
	frozen: Vec<CellSlot>,
	/// The cell ring (`p mod q`).
	cells:  Vec<CellSlot>,
	/// Row shown ([`NONE`]: none).
	row:    usize,
	/// Written `top` relative to the plane.
	top:    f32,
	/// Carries `hidden`.
	hidden: bool,
	/// Row number highlighted.
	on:     bool,
}

/// One header cell (ring or frozen).
pub(super) struct HeadSlot {
	/// `div.gr-h`.
	node:      NodeId,
	/// Label text node.
	label:     NodeId,
	/// Sort indicator.
	sort_el:   NodeId,
	/// Its ordinal's text node.
	ordinal:   NodeId,
	/// Model column shown.
	col:       usize,
	/// Written `left` (ring cells).
	left:      f32,
	/// Written `width`.
	width:     f32,
	/// Carries `hidden`.
	hidden:    bool,
	/// Sort shown.
	sort:      Option<Sort>,
	/// Underlined.
	underline: bool,
	/// Italic.
	italic:    bool,
	/// Tooltip written.
	title:     Option<String>,
	/// Highlighted (column touched by the selection).
	on:        bool,
}

/// The inline editor's elements and state.
pub(super) struct Editor {
	/// Single-line field.
	pub input: NodeId,
	/// Multi-line field.
	pub area:  NodeId,
	/// App content box under it.
	pub slot:  NodeId,
	/// The cell edited.
	pub pos:   Option<Pos>,
	/// The field in use.
	pub field: Option<NodeId>,
	/// Lines of its value (multi-line height).
	pub lines: usize,
	/// Written geometry `[left, top, width, height]`.
	rect:      [f32; 4],
}

/// Creates a `tag` element with `class` under `parent`.
pub(super) fn el<A: 'static>(ui: &mut Ui<A>, tag: Tag, class: &str, parent: NodeId) -> NodeId {
	let node = ui.create(tag);
	for c in class.split_whitespace() {
		ui.add_class(node, c);
	}
	ui.append(parent, node);
	node
}

/// Sets a px property when it differs from `last`.
fn set_px<A: 'static>(ui: &mut Ui<A>, node: NodeId, prop: Property, last: &mut f32, value: f32) {
	if *last != value {
		*last = value;
		ui.style(node).set(prop, value);
	}
}

/// Shows or hides `node` when it differs from `last`.
fn set_hidden<A: 'static>(ui: &mut Ui<A>, node: NodeId, last: &mut bool, hidden: bool) {
	if *last != hidden {
		*last = hidden;
		ui.set_attr(node, "hidden", hidden);
	}
}

/// `n` in decimal into `buf`, without allocating.
fn decimal(mut n: usize, buf: &mut [u8; 20]) -> &str {
	let mut i = buf.len();
	loop {
		i -= 1;
		buf[i] = b'0' + u8::try_from(n % 10).expect("a digit");
		n /= 10;
		if n == 0 {
			break;
		}
	}
	std::str::from_utf8(&buf[i..]).expect("ascii digits")
}

/// The class of a cell kind.
const fn kind_class(kind: CellKind) -> &'static str {
	match kind {
		CellKind::Plain => "txt",
		CellKind::Number => "num",
		CellKind::Null => "null",
		CellKind::Blob => "blob",
		CellKind::Loading => "load",
		CellKind::Formatted => "fmt",
	}
}

/// Writes the difference between forced looks `old` and `new` on `node`.
fn apply_style<A: 'static>(
	ui: &mut Ui<A>,
	node: NodeId,
	old: Option<&CellStyle>,
	new: Option<&CellStyle>,
) {
	let none = CellStyle::default();
	let (o, n) = (old.unwrap_or(&none), new.unwrap_or(&none));
	if o.family != n.family {
		match &n.family {
			Some(f) => ui.style(node).set(
				Property::FontFamily,
				Value::FontFamilies([FontFamily::Named(f.replace('"', ""))].into()),
			),
			None => ui.style(node).clear(Property::FontFamily),
		};
	}
	if o.fg != n.fg {
		match n.fg {
			Some(c) => ui.style(node).set(Property::Color, c),
			None => ui.style(node).clear(Property::Color),
		};
	}
	if o.bg != n.bg {
		match n.bg {
			Some(c) => ui.style(node).set(Property::BackgroundColor, c),
			None => ui.style(node).clear(Property::BackgroundColor),
		};
	}
	if o.size != n.size {
		match n.size {
			Some(s) => ui.style(node).set(Property::FontSize, s),
			None => ui.style(node).clear(Property::FontSize),
		};
	}
	ui.toggle_class(node, "b", n.bold);
	ui.toggle_class(node, "i", n.italic);
	ui.toggle_class(node, "u", n.underline);
	ui.toggle_class(node, "al-l", n.align == Some(Align::Left));
	ui.toggle_class(node, "al-c", n.align == Some(Align::Center));
	ui.toggle_class(node, "al-r", n.align == Some(Align::Right));
}

/// A painter drawing image `key` contained in the node's content box.
#[expect(clippy::cast_precision_loss, reason = "image sizes stay far below 2^24")]
fn thumb_painter(key: ImageKey) -> stencil_ui::Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let Some(entry) = cx.doc.images.get(&key) else {
			return;
		};
		let Some(image) = entry.uploaded else {
			return;
		};
		let [iw, ih] = entry.size.map(|v| v.max(1) as f32);
		let b = cx.content;
		let s = (b.w / iw).min(b.h / ih);
		let (w, h) = (iw * s, ih * s);
		let rect = gfx::Rect { x: b.x + (b.w - w) / 2.0, y: b.y + (b.h - h) / 2.0, w, h };
		cx.scene
			.image(rect, gfx::Radii::all(2.0 * cx.scale), image, 1.0, gfx::Sampling::Linear);
	})
}

impl CellSlot {
	/// A new cell under `parent`.
	fn new<A: 'static>(ui: &mut Ui<A>, parent: NodeId, frozen: bool) -> Self {
		let node = el(ui, Tag::Div, if frozen { "gr-c fzc" } else { "gr-c" }, parent);
		ui.set_attr(node, "role", "gridcell");
		let span = el(ui, Tag::Span, "gr-tx", node);
		let text = ui.append_text(span, "");
		Self {
			node,
			text,
			thumb: None,
			col: NONE,
			left: f32::NAN,
			width: f32::NAN,
			hidden: false,
			kind: None,
			shade: 0,
			style: None,
			image: None,
			title: None,
			state: 0,
		}
	}

	/// Shows model cell (`row`, `col`).
	fn fill<A: 'static>(&mut self, ui: &mut Ui<A>, model: &dyn GridModel, row: usize, col: usize) {
		let cell = model.cell(row, col);
		if self.col != col {
			self.col = col;
			ui.set_attr(self.node, "aria-colindex", float(col + 1));
		}
		let loading = cell.kind == CellKind::Loading;
		ui.set_text(self.text, if loading { "" } else { &cell.text });
		if self.kind != Some(cell.kind) {
			if let Some(old) = self.kind {
				ui.remove_class(self.node, kind_class(old));
			}
			ui.add_class(self.node, kind_class(cell.kind));
			self.kind = Some(cell.kind);
		}
		let shade = if loading {
			1 + u8::try_from((row * 7 + col * 3) % 3).expect("< 3")
		} else {
			0
		};
		if shade != self.shade {
			for (s, class) in [(1, "w1"), (2, "w2"), (3, "w3")] {
				ui.toggle_class(self.node, class, shade == s);
			}
			self.shade = shade;
		}
		if self.style != cell.style {
			apply_style(ui, self.node, self.style.as_ref(), cell.style.as_ref());
			self.style = cell.style;
		}
		if self.image != cell.image {
			self.image = cell.image;
			match (cell.image, self.thumb) {
				(Some(key), thumb) => {
					let thumb = thumb.unwrap_or_else(|| {
						let t = ui.create(Tag::I);
						ui.add_class(t, "gr-im");
						ui.set_attr(t, "aria-hidden", "true");
						let first = ui.children(self.node).first().copied();
						ui.insert_before(self.node, t, first);
						t
					});
					self.thumb = Some(thumb);
					ui.set_painter(thumb, Some(thumb_painter(key)));
				},
				(None, Some(thumb)) => {
					ui.remove(thumb);
					self.thumb = None;
				},
				(None, None) => {},
			}
		}
		match cell.title {
			Some(t) if self.title.as_deref() != Some(&*t) => {
				ui.set_attr(self.node, "title", t.to_string());
				self.title = Some(t.into_owned());
			},
			None if self.title.is_some() => {
				ui.remove_attr(self.node, "title");
				self.title = None;
			},
			_ => {},
		}
	}

	/// Writes selection bits.
	fn mark<A: 'static>(&mut self, ui: &mut Ui<A>, state: u8) {
		if state == self.state {
			return;
		}
		ui.toggle_class(self.node, "on", state & ON != 0);
		ui.toggle_class(self.node, "cur", state & CUR != 0);
		ui.toggle_class(self.node, "drop", state & DROP != 0);
		if (state & ON != 0) != (self.state & ON != 0) {
			ui.set_attr(self.node, "aria-selected", if state & ON != 0 { "true" } else { "false" });
		}
		self.state = state;
	}
}

impl HeadSlot {
	/// A new header cell under `parent`.
	fn new<A: 'static>(ui: &mut Ui<A>, parent: NodeId, frozen: bool) -> Self {
		let node = el(ui, Tag::Div, if frozen { "gr-h fzc" } else { "gr-h" }, parent);
		ui.set_attr(node, "role", "columnheader");
		let span = el(ui, Tag::Span, "gr-hl", node);
		let label = ui.append_text(span, "");
		let sort_el = el(ui, Tag::Span, "gr-so", node);
		ui.set_attr(sort_el, "hidden", true);
		ui.set_attr(sort_el, "aria-hidden", "true");
		decorative_icon(ui, Icon::ArrowDown, sort_el);
		let ord = el(ui, Tag::B, "", sort_el);
		let ordinal = ui.append_text(ord, "");
		el(ui, Tag::Div, "gr-grip", node);
		Self {
			node,
			label,
			sort_el,
			ordinal,
			col: NONE,
			left: f32::NAN,
			width: f32::NAN,
			hidden: false,
			sort: None,
			underline: false,
			italic: false,
			title: None,
			on: false,
		}
	}

	/// Shows model column `col`'s header.
	fn fill<A: 'static>(&mut self, ui: &mut Ui<A>, model: &dyn GridModel, col: usize) {
		let h = model.header(col);
		if self.col != col {
			self.col = col;
			ui.set_attr(self.node, "aria-colindex", float(col + 1));
		}
		ui.set_text(self.label, &h.text);
		if self.sort != h.sort {
			ui.set_attr(self.sort_el, "hidden", h.sort.is_none());
			ui.toggle_class(self.node, "sorted", h.sort.is_some());
			ui.toggle_class(self.sort_el, "up", h.sort.is_some_and(|s| !s.descending));
			let mut buf = [0; 20];
			let ord = h
				.sort
				.and_then(|s| s.ordinal)
				.map(|o| decimal(usize::from(o), &mut buf));
			ui.set_text(self.ordinal, ord.unwrap_or(""));
			let aria = match h.sort {
				Some(s) if s.descending => "descending",
				Some(_) => "ascending",
				None => "none",
			};
			ui.set_attr(self.node, "aria-sort", aria);
			self.sort = h.sort;
		}
		if self.underline != h.underline {
			self.underline = h.underline;
			ui.toggle_class(self.node, "u", h.underline);
		}
		if self.italic != h.italic {
			self.italic = h.italic;
			ui.toggle_class(self.node, "i", h.italic);
		}
		let title = h.title.as_deref().unwrap_or(&h.text);
		if self.title.as_deref() != Some(title) {
			ui.set_attr(self.node, "title", title.to_owned());
			self.title = Some(title.to_owned());
		}
	}

	/// Highlights it (its column holds selected cells).
	fn mark<A: 'static>(&mut self, ui: &mut Ui<A>, on: bool) {
		if on != self.on {
			self.on = on;
			ui.toggle_class(self.node, "on", on);
		}
	}
}

impl RowSlot {
	/// A new hidden row under `plane`, `stride` px tall.
	fn new<A: 'static>(ui: &mut Ui<A>, plane: NodeId, stride: f32) -> Self {
		let node = el(ui, Tag::Div, "gr-row", plane);
		ui.set_attr(node, "role", "row");
		ui.set_attr(node, "hidden", true);
		ui.set_style(
			node,
			InlineStyle::new()
				.with(Property::Top, 0.0)
				.with(Property::Height, stride),
		);
		let fz = el(ui, Tag::Div, "gr-fz", node);
		let num = el(ui, Tag::Div, "gr-rh", fz);
		ui.set_attr(num, "role", "rowheader");
		let digits = ui.append_text(num, "");
		Self {
			node,
			fz,
			num,
			digits,
			frozen: Vec::new(),
			cells: Vec::new(),
			row: NONE,
			top: f32::NAN,
			hidden: true,
			on: false,
		}
	}
}

/// The row header's width for `rows` rows (room for the longest number).
fn number_width(rows: usize) -> f32 {
	let mut buf = [0; 20];
	let digits = decimal(rows.max(1), &mut buf).len().max(2);
	#[expect(clippy::cast_precision_loss, reason = "at most 20 digits")]
	let digits = digits as f32;
	7.0f32.mul_add(digits, 18.0)
}

impl Grid {
	/// Mounts an empty grid under `parent`; `key` is what the host's
	/// [`GridHost::with_grid`] receives to find it. Call
	/// [`Grid::refresh`] with the model next.
	pub fn mount<A: GridHost>(ui: &mut Ui<A>, parent: NodeId, key: u64) -> Self {
		let root = el(ui, Tag::Div, "gr", parent);
		ui.set_attr(root, "role", "grid");
		ui.set_attr(root, "tabindex", 0);
		ui.set_attr(root, "aria-multiselectable", "true");
		let scroller = el(ui, Tag::Div, "gr-scroll", root);
		let space = el(ui, Tag::Div, "gr-space", scroller);
		let head = el(ui, Tag::Div, "gr-head", space);
		ui.set_attr(head, "role", "row");
		let head_row = el(ui, Tag::Div, "gr-hrow", head);
		let extra_row = el(ui, Tag::Div, "gr-xrow", head);
		let head_fz = el(ui, Tag::Div, "gr-hfz", head);
		let head_top = el(ui, Tag::Div, "gr-htop", head_fz);
		let corner = el(ui, Tag::Div, "gr-corner", head_top);
		ui.set_attr(corner, "title", "Select all  ⌘A");
		let extra_fz = el(ui, Tag::Div, "gr-xfz", head_fz);
		let extra_gap = el(ui, Tag::Div, "gr-xgap", extra_fz);
		let plane = el(ui, Tag::Div, "gr-plane", space);
		let input = el(ui, Tag::Input, "gr-ed", space);
		ui.set_attr(input, "hidden", true);
		ui.set_attr(input, "spellcheck", "false");
		ui.set_attr(input, "aria-label", "Cell value");
		let area = el(ui, Tag::Textarea, "gr-ed multi", space);
		ui.set_attr(area, "hidden", true);
		ui.set_attr(area, "spellcheck", "false");
		ui.set_attr(area, "aria-label", "Cell value");
		let slot = el(ui, Tag::Div, "gr-eslot", space);
		ui.set_attr(slot, "hidden", true);
		let grid = Self {
			key,
			root,
			scroller,
			space,
			head,
			head_fz,
			head_top,
			corner,
			extra_fz,
			extra_gap,
			head_row,
			extra_row,
			plane,
			editor: Editor {
				input,
				area,
				slot,
				pos: None,
				field: None,
				lines: 1,
				rect: [f32::NAN; 4],
			},
			stride: ROW_HEIGHT,
			restride: false,
			wrap: false,
			numbers: true,
			frozen: 0,
			widths: Vec::new(),
			hidden: Vec::new(),
			extra: false,
			slots: Vec::new(),
			rows: 0,
			cols: 0,
			columns: Columns::default(),
			dirty: true,
			ring: Vec::new(),
			heads: Vec::new(),
			frozen_head: Vec::new(),
			q: 0,
			base: 0,
			plane_top: f32::NAN,
			window: 0..0,
			visible: 0..0,
			colwin: 0..0,
			needed: 0..0,
			sel: super::GridSelection::new(),
			drag: None,
			pointer: [0.0; 2],
			ticking: false,
			resized: false,
			drop: None,
			focused: false,
			outbox: Vec::new(),
			activate: false,
		};
		super::input::wire(ui, &grid);
		grid
	}

	/// Header height (labels plus the extra row when shown).
	pub(super) fn head_height(&self) -> f32 {
		if self.extra {
			HEADER_HEIGHT + EXTRA_HEIGHT
		} else {
			HEADER_HEIGHT
		}
	}

	/// Vertical geometry for the current counts.
	pub(super) const fn row_geom(&self, head: f32) -> Rows {
		Rows { count: self.rows, stride: self.stride, head }
	}

	/// The grid's effective CSS `zoom`: its px (widths, row pitch, the
	/// header) are multiplied by it on screen, while measurements (rects,
	/// scroll offsets, pointer positions) are window px.
	pub(super) fn zoom<A: 'static>(&self, ui: &Ui<A>) -> f32 {
		ui.node(self.scroller).style.computed.zoom()
	}

	/// The scroller's `[left, top]` offset and client `[width, height]`
	/// as laid out (the window's size before the first layout), in the
	/// grid's px (window px over its zoom).
	pub(super) fn viewport<A: 'static>(&self, ui: &Ui<A>) -> ([f32; 2], [f32; 2]) {
		let [w, h] = ui.client_size(self.scroller);
		let client = if w > 0.0 && h > 0.0 {
			[w, h]
		} else {
			ui.viewport
		};
		let z = self.zoom(ui);
		let [left, top] = ui.node(self.scroller).scroll;
		([left / z, top / z], [client[0] / z, client[1] / z])
	}

	/// Re-reads the model (counts, every mounted cell and header) and
	/// applies pending configuration; call after the data, sort, widths,
	/// hidden or frozen columns changed or a page loaded. Returns whether
	/// the column count changed (extra-row slots past the old count are
	/// new; filters on the old ones survive).
	pub fn refresh<A: 'static>(&mut self, ui: &mut Ui<A>, model: &mut dyn GridModel) -> bool {
		let (rows, cols) = (model.rows(), model.columns());
		let _span = tracing::trace_span!("grid refresh", rows, cols).entered();
		let changed = cols != self.cols;
		if rows != self.rows || changed {
			if number_width(rows) != number_width(self.rows) || changed {
				self.dirty = true;
			}
			if rows != self.rows {
				self.dirty = true;
			}
			self.rows = rows;
			self.cols = cols;
			if self.widths.len() < cols {
				self.widths.resize(cols, DEFAULT_WIDTH);
			}
			self.hidden.resize(cols.max(self.hidden.len()), false);
			self.sel.clamp(rows, cols);
			ui.set_attr(self.root, "aria-rowcount", float(rows + 1));
			ui.set_attr(self.root, "aria-colcount", float(cols));
			if self
				.editor
				.pos
				.is_some_and(|p| p.row >= rows || p.col >= cols)
			{
				self.cancel(ui);
			}
		}
		self.update(ui, model, true);
		changed
	}

	/// Follows the scroll offset and the grid's size (call after a resize;
	/// scrolling calls it itself): rewrites only slots whose row or column
	/// changed. Applies pending configuration.
	pub fn sync<A: 'static>(&mut self, ui: &mut Ui<A>, model: &mut dyn GridModel) {
		self.update(ui, model, false);
	}

	/// Rebuilds the horizontal layout and everything sized by it.
	fn relayout<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.dirty = false;
		let head = if self.numbers {
			number_width(self.rows)
		} else {
			0.0
		};
		let cols = self.cols;
		self.columns = Columns::new(&self.widths[..cols], &self.hidden, self.frozen, head);
		let height = self.head_height();
		let sticky = self.columns.sticky();
		let rows = self.row_geom(height);
		ui.set_style(
			self.space,
			InlineStyle::new()
				.with(Property::Width, self.columns.width())
				.with(Property::Height, height + rows.spacer()),
		);
		ui.set_style(self.head, InlineStyle::new().with(Property::Height, height));
		ui.set_style(
			self.head_fz,
			InlineStyle::new()
				.with(Property::Width, sticky)
				.with(Property::Height, height),
		);
		ui.set_style(self.corner, InlineStyle::new().with(Property::Width, head));
		ui.set_attr(self.corner, "hidden", head == 0.0);
		ui.set_style(self.extra_gap, InlineStyle::new().with(Property::Width, head));
		ui.set_attr(self.extra_fz, "hidden", !self.extra);
		ui.set_attr(self.extra_row, "hidden", !self.extra);
		ui.toggle_class(self.root, "has-extra", self.extra);
		ui.toggle_class(self.root, "frozen", self.columns.frozen > 0);
		self.place_slots(ui);
		// Frozen header cells, one per frozen shown column.
		let fz = self.columns.frozen;
		while self.frozen_head.len() > fz {
			let slot = self.frozen_head.pop().expect("longer than fz");
			ui.remove(slot.node);
		}
		while self.frozen_head.len() < fz {
			let slot = HeadSlot::new(ui, self.head_top, true);
			self.frozen_head.push(slot);
		}
		for (p, slot) in self.frozen_head.iter_mut().enumerate() {
			slot.col = NONE;
			set_px(ui, slot.node, Property::Width, &mut slot.width, self.columns.w(p));
		}
		for slot in &mut self.heads {
			slot.col = NONE;
		}
		// Rows: a new pitch rebuilds them; otherwise resize their sticky
		// part and frozen cells.
		if self.restride {
			self.restride = false;
			for slot in self.ring.drain(..) {
				ui.remove(slot.node);
			}
		}
		for slot in &mut self.ring {
			slot.row = NONE;
			ui.style(slot.fz).set(Property::Width, sticky);
			ui.style(slot.num).set(Property::Width, head);
			ui.set_attr(slot.num, "hidden", head == 0.0);
			while slot.frozen.len() > fz {
				let cell = slot.frozen.pop().expect("longer than fz");
				ui.remove(cell.node);
			}
			while slot.frozen.len() < fz {
				let cell = CellSlot::new(ui, slot.fz, true);
				slot.frozen.push(cell);
			}
			for (p, cell) in slot.frozen.iter_mut().enumerate() {
				cell.col = NONE;
				set_px(ui, cell.node, Property::Width, &mut cell.width, self.columns.w(p));
			}
			for cell in &mut slot.cells {
				cell.col = NONE;
			}
		}
		self.plane_top = f32::NAN;
	}

	/// Creates or removes extra-row slots to match the column count and
	/// places each beside its column (frozen ones in the sticky part).
	fn place_slots<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if !self.extra {
			return;
		}
		while self.slots.len() > self.cols {
			let slot = self.slots.pop().expect("longer than cols");
			ui.remove(slot);
		}
		while self.slots.len() < self.cols {
			let slot = el(ui, Tag::Div, "gr-xs", self.extra_row);
			self.slots.push(slot);
		}
		for (col, &slot) in self.slots.iter().enumerate() {
			let Some(p) = self.columns.pos_exact(col) else {
				ui.set_attr(slot, "hidden", true);
				continue;
			};
			ui.set_attr(slot, "hidden", false);
			let w = self.columns.w(p);
			if p < self.columns.frozen {
				ui.append(self.extra_fz, slot);
				ui.set_style(slot, InlineStyle::new().with(Property::Width, w));
			} else {
				if ui.parent(slot) != Some(self.extra_row) {
					ui.append(self.extra_row, slot);
				}
				ui.set_style(
					slot,
					InlineStyle::new()
						.with(Property::Left, self.columns.x[p])
						.with(Property::Width, w),
				);
			}
		}
	}

	/// Brings slots up to date with the scroll offset and size; `all`
	/// rereads every mounted cell.
	pub(super) fn update<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		all: bool,
	) {
		let _span = tracing::trace_span!("grid refill", all).entered();
		if self.dirty {
			self.relayout(ui);
		}
		let head = self.head_height();
		let ([left, offset], [cw, ch]) = self.viewport(ui);
		let view = (ch - head).max(0.0);
		let rows = self.row_geom(head);
		let stride = f64::from(self.stride);
		let virt = rows.virt(offset, view);
		self.visible = rows.visible(offset, view);
		let count = index((f64::from(view) / stride).ceil()) + 1 + 2 * OVERSCAN_ROWS;
		let start = self.visible.start.saturating_sub(OVERSCAN_ROWS);
		let window = start..(start + count).min(self.rows);
		self.window = window.clone();

		// Ring size follows the view's row count (remapping every row).
		if self.ring.len() != count {
			while self.ring.len() > count {
				let slot = self.ring.pop().expect("longer than count");
				ui.remove(slot.node);
			}
			while self.ring.len() < count {
				let slot = self.new_row(ui);
				self.ring.push(slot);
			}
			for slot in &mut self.ring {
				slot.row = NONE;
			}
		}
		// Virtual pixels: re-anchor near the window (every top changes).
		let base = self.base;
		if rows.total() <= f64::from(MAX_SPACER) {
			self.base = 0;
		} else if (float(start) - float(self.base)).abs() * stride > REANCHOR {
			self.base = start;
		}
		let rebase = base != self.base;
		let plane_top = head + px(f64::from(offset) + float(self.base).mul_add(stride, -virt));
		if plane_top != self.plane_top {
			self.plane_top = plane_top;
			ui.style(self.plane).set(Property::Top, plane_top);
		}

		// Column ring: grows to the widest window seen (remapping cells).
		let colwin = self.columns.window(left, cw, OVERSCAN_PX);
		if colwin.len() > self.q {
			self.q = colwin.len();
			for slot in &mut self.heads {
				slot.col = NONE;
			}
			for slot in &mut self.ring {
				for cell in &mut slot.cells {
					cell.col = NONE;
				}
			}
		}
		let q = self.q;
		while self.heads.len() < q {
			let slot = HeadSlot::new(ui, self.head_row, false);
			self.heads.push(slot);
		}
		self.colwin = colwin;

		self.fill_heads(ui, model, all);
		let lead = window.start % count.max(1);
		for j in 0..count {
			let row = window.start + (j + count - lead) % count;
			self.fill_row(ui, model, j, row, all, rebase);
		}
		self.mark(ui);
		self.place_editor(ui);
		if all || self.needed != window {
			self.needed = window.clone();
			model.need(window);
		}
	}

	/// A new row slot with the current layout's sticky part.
	fn new_row<A: 'static>(&self, ui: &mut Ui<A>) -> RowSlot {
		let mut slot = RowSlot::new(ui, self.plane, self.stride);
		let head = self.columns.head;
		ui.style(slot.fz)
			.set(Property::Width, self.columns.sticky());
		ui.style(slot.num).set(Property::Width, head);
		ui.set_attr(slot.num, "hidden", head == 0.0);
		for p in 0..self.columns.frozen {
			let mut cell = CellSlot::new(ui, slot.fz, true);
			set_px(ui, cell.node, Property::Width, &mut cell.width, self.columns.w(p));
			slot.frozen.push(cell);
		}
		slot
	}

	/// Fills the frozen header cells and the header ring for the column
	/// window.
	fn fill_heads<A: 'static>(&mut self, ui: &mut Ui<A>, model: &dyn GridModel, all: bool) {
		let Self { heads, frozen_head, columns, colwin, q, .. } = self;
		for (p, slot) in frozen_head.iter_mut().enumerate() {
			let col = columns.shown[p];
			if all || slot.col != col {
				slot.fill(ui, model, col);
			}
		}
		let q = *q;
		let lead = if q == 0 { 0 } else { colwin.start % q };
		for (j, slot) in heads.iter_mut().enumerate() {
			let p = colwin.start + (j + q - lead) % q.max(1);
			if p >= colwin.end {
				set_hidden(ui, slot.node, &mut slot.hidden, true);
				continue;
			}
			set_hidden(ui, slot.node, &mut slot.hidden, false);
			set_px(ui, slot.node, Property::Left, &mut slot.left, columns.x[p]);
			set_px(ui, slot.node, Property::Width, &mut slot.width, columns.w(p));
			let col = columns.shown[p];
			if all || slot.col != col {
				slot.fill(ui, model, col);
			}
		}
	}

	/// Shows `row` in ring slot `j` (hidden past the rows); `all` rereads
	/// its cells, `rebase` rewrites its `top`.
	fn fill_row<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &dyn GridModel,
		j: usize,
		row: usize,
		all: bool,
		rebase: bool,
	) {
		let Self { ring, columns, colwin, q, base, stride, rows, window, .. } = self;
		let slot = &mut ring[j];
		if row >= window.end || row >= *rows {
			slot.row = NONE;
			set_hidden(ui, slot.node, &mut slot.hidden, true);
			return;
		}
		set_hidden(ui, slot.node, &mut slot.hidden, false);
		let top = px((float(row) - float(*base)) * f64::from(*stride));
		if rebase {
			slot.top = f32::NAN;
		}
		set_px(ui, slot.node, Property::Top, &mut slot.top, top);
		let fresh = all || slot.row != row;
		if slot.row != row {
			slot.row = row;
			let mut buf = [0; 20];
			ui.set_text(slot.digits, decimal(row + 1, &mut buf));
			ui.set_attr(slot.node, "aria-rowindex", float(row + 2));
		}
		for (p, cell) in slot.frozen.iter_mut().enumerate() {
			let col = columns.shown[p];
			if fresh || cell.col != col {
				cell.fill(ui, model, row, col);
			}
		}
		let q = *q;
		while slot.cells.len() < q {
			let cell = CellSlot::new(ui, slot.node, false);
			slot.cells.push(cell);
		}
		let lead = if q == 0 { 0 } else { colwin.start % q };
		for (j, cell) in slot.cells.iter_mut().enumerate() {
			let p = colwin.start + (j + q - lead) % q.max(1);
			if p >= colwin.end {
				set_hidden(ui, cell.node, &mut cell.hidden, true);
				continue;
			}
			set_hidden(ui, cell.node, &mut cell.hidden, false);
			set_px(ui, cell.node, Property::Left, &mut cell.left, columns.x[p]);
			set_px(ui, cell.node, Property::Width, &mut cell.width, columns.w(p));
			let col = columns.shown[p];
			if fresh || cell.col != col {
				cell.fill(ui, model, row, col);
			}
		}
	}

	/// Writes selection classes on every mounted cell, row number and
	/// header.
	pub(super) fn mark<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let Self { ring, heads, frozen_head, sel, drop, root, focused, .. } = self;
		ui.toggle_class(*root, "focused", *focused);
		let cursor = sel.cursor();
		let state = |row: usize, col: usize| {
			let mut s = 0;
			if sel.contains(row, col) {
				s |= ON;
			}
			if cursor == Some(super::Pos::new(row, col)) {
				s |= CUR;
			}
			if *drop == Some(super::Pos::new(row, col)) {
				s |= DROP;
			}
			s
		};
		for slot in ring.iter_mut().filter(|s| s.row != NONE) {
			let row = slot.row;
			let on = sel.ranges().iter().any(|r| r.rows.contains(&row));
			if on != slot.on {
				slot.on = on;
				ui.toggle_class(slot.num, "on", on);
			}
			for cell in slot.frozen.iter_mut().chain(slot.cells.iter_mut()) {
				if cell.col != NONE && !cell.hidden {
					cell.mark(ui, state(row, cell.col));
				}
			}
		}
		for h in heads.iter_mut().chain(frozen_head.iter_mut()) {
			if h.col != NONE {
				let col = h.col;
				h.mark(ui, sel.ranges().iter().any(|r| r.cols.contains(&col)));
			}
		}
	}

	/// The content-space box `[left, top, width, height]` of cell `p` as
	/// laid out now (frozen cells at the scroll's left).
	pub(super) fn cell_box<A: 'static>(&self, ui: &Ui<A>, p: Pos) -> Option<[f32; 4]> {
		let at = self.columns.pos_exact(p.col)?;
		let ([left, offset], [_, ch]) = self.viewport(ui);
		let head = self.head_height();
		let rows = self.row_geom(head);
		let virt = rows.virt(offset, (ch - head).max(0.0));
		let y = head + px(float(p.row).mul_add(f64::from(self.stride), -virt)) + offset;
		let x = if at < self.columns.frozen {
			self.columns.x[at] + left
		} else {
			self.columns.x[at]
		};
		Some([x, y, self.columns.w(at), self.stride])
	}

	/// Places the inline editor and its slot over the edited cell.
	pub(super) fn place_editor<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let (Some(p), Some(field)) = (self.editor.pos, self.editor.field) else {
			return;
		};
		let Some([x, y, w, h]) = self.cell_box(ui, p) else {
			return;
		};
		let multi = field == self.editor.area;
		let (w, h) = if multi {
			let lines = self.editor.lines.clamp(1, EDITOR_LINES);
			#[expect(clippy::cast_precision_loss, reason = "at most 8 lines")]
			let tall = 18.0f32.mul_add(lines as f32, 10.0);
			(w.max(EDITOR_MIN), tall.max(h))
		} else {
			(w, h)
		};
		let rect = [x, y, w, h];
		if rect != self.editor.rect {
			self.editor.rect = rect;
			ui.set_style(
				field,
				InlineStyle::new()
					.with(Property::Left, x)
					.with(Property::Top, y)
					.with(Property::Width, w)
					.with(Property::Height, h),
			);
			ui.set_style(
				self.editor.slot,
				InlineStyle::new()
					.with(Property::Left, x)
					.with(Property::Top, y + h)
					.with(Property::MinWidth, w),
			);
		}
	}

	/// Scrolls so cell `p` is in view (as little as possible, or
	/// centered vertically), then syncs.
	pub fn scroll_to<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		p: Pos,
		center: bool,
	) {
		if self.dirty {
			self.relayout(ui);
		}
		ui.flush();
		let head = self.head_height();
		let ([left, offset], [cw, ch]) = self.viewport(ui);
		let rows = self.row_geom(head);
		let top = if p.row < self.rows {
			rows.reveal(p.row, offset, (ch - head).max(0.0), center)
		} else {
			offset
		};
		let x = self
			.columns
			.pos(p.col)
			.map_or(left, |at| self.columns.reveal(at, left, cw));
		if [x, top] != [left, offset] {
			let z = self.zoom(ui);
			ui.scroll_to(self.scroller, x * z, top * z, ScrollBehavior::Auto);
		}
		self.update(ui, model, false);
	}

	/// Selects cell `p` in `mode` (making it current) and repaints the
	/// selection; does not scroll.
	pub fn select<A: 'static>(&mut self, ui: &mut Ui<A>, p: Pos, mode: SelectMode) {
		self.sel.click(p, mode);
		self.mark(ui);
	}

	/// Selects whole rows: `row` in `mode` (⇧ extends from the anchor, ⌘
	/// toggles).
	pub fn select_rows<A: 'static>(&mut self, ui: &mut Ui<A>, row: usize, mode: SelectMode) {
		let col = self
			.sel
			.cursor()
			.map_or_else(|| self.columns.shown.first().copied().unwrap_or(0), |c| c.col);
		self.sel.rows(row, col, self.cols, mode);
		self.mark(ui);
	}

	/// Selects whole columns: `col` in `mode` (the app calls it from a
	/// header click when it selects rather than sorts).
	pub fn select_columns<A: 'static>(&mut self, ui: &mut Ui<A>, col: usize, mode: SelectMode) {
		let row = self.sel.cursor().map_or(0, |c| c.row);
		self.sel.columns(col, row, self.rows, mode);
		self.mark(ui);
	}

	/// Selects every cell.
	pub fn select_all<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.sel.cursor().is_none()
			&& let Some(&col) = self.columns.shown.first()
			&& self.rows > 0
		{
			self.sel.set_cursor(Pos::new(0, col));
		}
		self.sel.select_all(self.rows, self.cols);
		self.mark(ui);
	}

	/// Replaces the selection.
	pub fn set_selection<A: 'static>(&mut self, ui: &mut Ui<A>, sel: super::GridSelection) {
		self.sel = sel;
		self.sel.clamp(self.rows, self.cols);
		self.mark(ui);
	}

	/// Opens the inline editor on cell `p` (scrolled into view), starting
	/// from `initial` (typed text) or the model's [`GridModel::edit_text`]
	/// (all selected). An open editor is canceled first: [`Grid::commit`]
	/// it beforehand to keep its text.
	pub fn edit<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		p: Pos,
		initial: Option<&str>,
	) -> EditStart {
		if p.row >= self.rows || p.col >= self.cols {
			return EditStart::Denied;
		}
		match model.edit_mode(p.row, p.col) {
			EditMode::ReadOnly => return EditStart::Denied,
			EditMode::Custom => return EditStart::Custom,
			EditMode::Text => {},
		}
		self.cancel(ui);
		self.scroll_to(ui, model, p, false);
		let full = model.edit_text(p.row, p.col);
		let text = initial.unwrap_or(&full);
		let multi = full.contains('\n') || text.contains('\n');
		let field = if multi {
			self.editor.area
		} else {
			self.editor.input
		};
		self.editor.lines = text.lines().count().max(full.lines().count()).max(1);
		self.editor.pos = Some(p);
		self.editor.field = Some(field);
		self.editor.rect = [f32::NAN; 4];
		ui.set_input_value(field, text);
		let end = text.len();
		if initial.is_some() {
			ui.select_input_range(field, end, end);
		} else {
			ui.select_input_range(field, 0, end);
		}
		ui.set_attr(field, "hidden", false);
		ui.clear_children(self.editor.slot);
		ui.set_attr(self.editor.slot, "hidden", false);
		self.place_editor(ui);
		ui.focus(field);
		EditStart::Opened { input: field, slot: self.editor.slot }
	}

	/// Closes the inline editor and returns its cell and text for the app
	/// to write (refocusing the grid when the editor had focus).
	pub fn commit<A: 'static>(&mut self, ui: &mut Ui<A>) -> Option<(Pos, String)> {
		let field = self.editor.field?;
		let text = ui.input_value(field).to_owned();
		self.cancel(ui).map(|p| (p, text))
	}

	/// Closes the inline editor without a commit; returns the cell it
	/// edited.
	pub fn cancel<A: 'static>(&mut self, ui: &mut Ui<A>) -> Option<Pos> {
		let p = self.editor.pos.take()?;
		let field = self.editor.field.take()?;
		if ui.focused() == Some(field) {
			ui.focus(self.root);
		}
		ui.set_attr(field, "hidden", true);
		ui.clear_children(self.editor.slot);
		ui.set_attr(self.editor.slot, "hidden", true);
		Some(p)
	}

	/// Sets the widths of `cols` (model columns) to fit their header and
	/// the loaded cells near the view (up to [`FIT_ROWS`] each side;
	/// skeletons don't count), capped at `cap` px ([`AUTOFIT_CAP`] for a
	/// table's first look, as DB4S). Returns the new (column, width) pairs
	/// for the app to persist; the layout follows at once.
	pub fn fit<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		cols: &[usize],
		cap: Option<f32>,
	) -> Vec<(usize, f32)> {
		let cols: Vec<usize> = cols.iter().copied().filter(|&c| c < self.cols).collect();
		if cols.is_empty() {
			return Vec::new();
		}
		// Bound the work: ~20k sample cells across all columns.
		let per = (20_000 / cols.len()).clamp(20, 2 * FIT_ROWS);
		let mid = self.visible.start;
		let start = mid.saturating_sub(per / 2);
		let rows = start..(start + per).min(self.rows);
		let measure = el(ui, Tag::Div, "gr-measure", self.root);
		let mut items: Vec<(usize, NodeId)> = Vec::with_capacity(cols.len() * (rows.len() + 1));
		for &col in &cols {
			let h = model.header(col);
			let node = el(ui, Tag::Div, "gr-h", measure);
			let label = el(ui, Tag::Span, "gr-hl", node);
			ui.append_text(label, &h.text);
			if let Some(sort) = h.sort {
				ui.add_class(node, "sorted");
				let so = el(ui, Tag::Span, "gr-so", node);
				decorative_icon(ui, Icon::ArrowDown, so);
				if let Some(o) = sort.ordinal {
					let b = el(ui, Tag::B, "", so);
					let mut buf = [0; 20];
					ui.append_text(b, decimal(usize::from(o), &mut buf));
				}
			}
			items.push((col, node));
			for row in rows.clone() {
				let cell = model.cell(row, col);
				if cell.kind == CellKind::Loading || cell.text.is_empty() {
					continue;
				}
				let node = el(ui, Tag::Div, "gr-c", measure);
				ui.add_class(node, kind_class(cell.kind));
				apply_style(ui, node, None, cell.style.as_ref());
				if cell.image.is_some() {
					el(ui, Tag::I, "gr-im", node);
				}
				let span = el(ui, Tag::Span, "gr-tx", node);
				ui.append_text(span, &cell.text);
				items.push((col, node));
			}
		}
		ui.flush();
		// An extra row's inputs (filters) need room to read their
		// placeholder rather than show a clipped fragment of it.
		let floor = if self.extra {
			MIN_WIDTH_FIT_EXTRA
		} else {
			MIN_WIDTH_FIT
		};
		let mut out: Vec<(usize, f32)> = cols.iter().map(|&c| (c, floor)).collect();
		let z = self.zoom(ui);
		for (col, node) in items {
			let w = (ui.rect(node).w / z).ceil() + 1.0;
			if let Some(slot) = out.iter_mut().find(|(c, _)| *c == col) {
				slot.1 = slot.1.max(w);
			}
		}
		ui.remove(measure);
		for (col, w) in &mut out {
			*w = cap.map_or(*w, |cap| w.min(cap));
			self.set_width(*col, *w);
		}
		self.update(ui, model, false);
		out
	}

	/// Fits every column that has no persisted width: DB4S's first look
	/// at a table ([`Grid::fit`] capped at [`AUTOFIT_CAP`]).
	pub fn fit_all<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
	) -> Vec<(usize, f32)> {
		let cols: Vec<usize> = (0..self.cols).filter(|&c| !self.is_hidden(c)).collect();
		self.fit(ui, model, &cols, Some(AUTOFIT_CAP))
	}

	/// The extra-row slots' positions (tests).
	#[cfg(test)]
	pub(super) fn colwin(&self) -> std::ops::Range<usize> {
		self.colwin.clone()
	}

	/// Mounted rows (tests).
	#[cfg(test)]
	pub(super) fn window(&self) -> std::ops::Range<usize> {
		self.window.clone()
	}

	/// The element showing cell `p`, when mounted (tests).
	#[cfg(test)]
	pub(super) fn cell_node(&self, p: Pos) -> Option<NodeId> {
		self.ring.iter().filter(|r| r.row == p.row).find_map(|r| {
			r.frozen
				.iter()
				.chain(r.cells.iter())
				.find(|c| c.col == p.col && !c.hidden)
				.map(|c| c.node)
		})
	}

	/// Mounted row slots (tests).
	#[cfg(test)]
	pub(super) const fn ring_len(&self) -> usize {
		self.ring.len()
	}

	/// Cell slots per row (tests).
	#[cfg(test)]
	pub(super) const fn ring_cols(&self) -> usize {
		self.q
	}
}

/// Narrowest width a fit gives (an empty column stays grabbable).
const MIN_WIDTH_FIT: f32 = 40.0;

/// Narrowest width a fit gives while the extra header row (filter inputs)
/// shows, so a field fits its placeholder.
const MIN_WIDTH_FIT_EXTRA: f32 = 64.0;
