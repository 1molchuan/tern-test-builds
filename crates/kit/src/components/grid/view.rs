//! The grid's DOM: mounting, layout, the rows the engine mounts, the cell
//! and header rings and what each slot shows, selection classes, the inline
//! editor's box, fitting columns to content, and the programmatic API that
//! drives them.

use std::{cmp::Reverse, fmt::NumBuffer, ops::Range};

use stencil_math::{Rect, Vec2};
use stencil_ui::{
	ImageKey, InlineStyle, ItemSelection, Items, MAX_EXTENT, NodeId, PaintCx, ScrollBehavior, Tag,
	Ui,
	css::{FontFamily, Keyword, Property, Value},
	gfx,
};

use super::{
	Align, COLUMN_REACH, CellKind, CellStyle, Columns, DEFAULT_WIDTH, EXTRA_HEIGHT, EditMode,
	EditStart, FIT_CELLS, FIT_ROWS, Grid, GridCtx, GridHost, GridModel, GridPolicy, HEADER_HEIGHT,
	Pos, ROW_HEIGHT, Rows, Sort, geom::float,
};
use crate::components::{SelectMode, decorative_glyph};

/// A slot showing nothing.
pub(super) const NONE: usize = usize::MAX;

/// Keep measured small grid jumps immediate. Larger viewports spend only
/// a band of cell binds per refresh; the engine counts entering rows, not
/// rows already in the overlapping window.
const ATOMIC_VIEW_CELLS: usize = 360;
const BAND_CELLS: usize = 128;
const ROW_OVERSCAN: usize = 4;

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

/// Why the retained slots are being updated, besides viewport changes.
#[derive(Clone, Copy)]
enum Update<'a> {
	View,
	Selection,
	Rows(&'a [Range<usize>]),
	All,
}

/// One pooled body cell.
pub(super) struct CellSlot {
	/// `div.gr-c`.
	node:   NodeId,
	/// Its text node.
	text:   NodeId,
	/// Thumbnail and its neighboring text box, only for media cells.
	thumb:  Option<(NodeId, NodeId)>,
	/// Model column shown ([`NONE`]: none).
	col:    usize,
	/// Written `left` (ring cells).
	left:   f32,
	/// Written `width`.
	width:  f32,
	/// Carries `hidden`.
	hidden: bool,
	/// Kind class.
	kind:   CellKind,
	/// Painted skeleton width (zero for a loaded cell).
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

/// One mounted row.
pub(super) struct RowSlot {
	/// `div.gr-row`.
	node:     NodeId,
	/// Its sticky leading part.
	fz:       NodeId,
	/// The row number cell.
	num:      NodeId,
	/// Text node showing the row number.
	number:   NodeId,
	/// Frozen cells (in the sticky part).
	frozen:   Vec<CellSlot>,
	/// The cell ring (`p mod q`).
	cells:    Vec<CellSlot>,
	/// Row shown.
	row:      usize,
	/// Row number highlighted.
	on:       bool,
	/// The row is awaiting the contents of at least one shown cell.
	busy:     bool,
	/// A page has data for this placeholder; cleared by a refresh or rebind.
	deferred: bool,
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
	/// Written geometry.
	rect:      Rect,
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

/// Text styling for a value. A loading bar uses the box's fill, not a
/// temporary text style that would cascade to every cell on page delivery.
const fn kind_class(kind: CellKind) -> Option<&'static str> {
	match kind {
		CellKind::Plain => None,
		CellKind::Number => Some("num"),
		CellKind::Absent => Some("absent"),
		CellKind::Binary => Some("binary"),
		CellKind::Formatted => Some("fmt"),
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

/// Painted content drawing image `.0` contained in the node's content box.
struct Thumb(ImageKey);

impl stencil_ui::Painted for Thumb {
	#[expect(clippy::cast_precision_loss, reason = "image sizes stay far below 2^24")]
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Some(entry) = cx.doc.images.get(&self.0) else {
			return;
		};
		let Some(image) = entry.uploaded else {
			return;
		};
		let [iw, ih] = entry.size.map(|v| v.max(1) as f32);
		let b = cx.content;
		let s = (b.w / iw).min(b.h / ih);
		let (w, h) = (iw * s, ih * s);
		let size = gfx::Size::new(w, h);
		let rect = gfx::Rect::from_origin_size(b.origin() + Vec2::from(b.size() - size) * 0.5, size);
		cx.scene
			.image(rect, gfx::Radii::all(2.0 * cx.scale), image, 1.0, gfx::Sampling::Linear);
	}
}

/// A loading cell draws one bar in its existing box; a cold page therefore
/// needs no placeholder elements to mount, lay out, then immediately remove.
struct LoadingBar(f32);

impl stencil_ui::Painted for LoadingBar {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let b = cx.content;
		let h = 8.0 * cx.style.zoom();
		let y = if cx.style.is(Property::AlignContent, Keyword::Start) {
			b.y
		} else {
			b.y + (b.h - h) * 0.5
		};
		let rect = gfx::Rect::new(b.x, y, b.w * self.0, h);
		cx.scene.fill(
			rect,
			gfx::Radii::all(h * 0.5).clamped(&rect),
			&cx.style.color(Property::Fill).into(),
		);
	}
}

impl CellSlot {
	/// A new cell under `parent`.
	fn new<A: 'static>(ui: &mut Ui<A>, parent: NodeId, frozen: bool) -> Self {
		let node = el(ui, Tag::Div, if frozen { "gr-c fzc" } else { "gr-c" }, parent);
		ui.set_attr(node, "role", "gridcell");
		let text = ui.append_text(node, "");
		Self {
			node,
			text,
			thumb: None,
			col: NONE,
			left: f32::NAN,
			width: f32::NAN,
			hidden: false,
			kind: CellKind::Plain,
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
		let (text, style, image, title) = if cell.loading {
			("", None, None, None)
		} else {
			(cell.text.as_ref(), cell.style, cell.image, cell.title)
		};
		ui.set_text(self.text, text);
		if self.kind != cell.kind {
			if let Some(old) = kind_class(self.kind) {
				ui.remove_class(self.node, old);
			}
			if let Some(new) = kind_class(cell.kind) {
				ui.add_class(self.node, new);
			}
			self.kind = cell.kind;
		}
		let shade = if cell.loading {
			1 + u8::try_from(row % 3).expect("< 3")
		} else {
			0
		};
		if shade != self.shade {
			if shade == 0 {
				ui.clear_painted(self.node);
			} else {
				let width = super::pending::WIDTHS[usize::from(shade - 1)];
				if self.shade == 0 {
					ui.set_painted(self.node, LoadingBar(width));
				} else {
					ui.update_painted(self.node, |bar: &mut LoadingBar| bar.0 = width);
				}
			}
			self.shade = shade;
		}
		if self.style != style {
			apply_style(ui, self.node, self.style.as_ref(), style.as_ref());
			self.style = style;
		}
		if self.image != image {
			self.image = image;
			match (image, self.thumb) {
				(Some(key), thumb) => {
					let media = thumb.unwrap_or_else(|| {
						ui.add_class(self.node, "media");
						let t = ui.create(Tag::I);
						ui.add_class(t, "gr-im");
						ui.set_attr(t, "aria-hidden", "true");
						ui.insert_before(self.node, t, Some(self.text));
						let label = el(ui, Tag::Span, "gr-tx", self.node);
						ui.append(label, self.text);
						(t, label)
					});
					self.thumb = Some(media);
					ui.set_painted(media.0, Thumb(key));
				},
				(None, Some((thumb, label))) => {
					ui.append(self.node, self.text);
					ui.remove(label);
					ui.remove(thumb);
					ui.remove_class(self.node, "media");
					self.thumb = None;
				},
				(None, None) => {},
			}
		}
		match title {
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

	/// Marks this visible cell after a row/column rebind or selection change.
	fn mark_at<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		row: usize,
		sel: &super::GridSelection,
		drop: Option<Pos>,
	) {
		let p = Pos::new(row, self.col);
		let mut state = 0;
		if sel.contains(row, self.col) {
			state |= ON;
		}
		if sel.cursor() == Some(p) {
			state |= CUR;
		}
		if drop == Some(p) {
			state |= DROP;
		}
		self.mark(ui, state);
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
		decorative_glyph(ui, |g| g.sort, sort_el);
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
			let mut buf = NumBuffer::new();
			let ord = h
				.sort
				.and_then(|s| s.ordinal)
				.map(|o| o.format_into(&mut buf));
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
	/// A new detached row, ready for layout and binding.
	fn new<A: 'static>(ui: &mut Ui<A>) -> Self {
		let node = ui.create(Tag::Div);
		ui.add_class(node, "gr-row");
		ui.set_attr(node, "role", "row");
		let fz = el(ui, Tag::Div, "gr-fz", node);
		let num = el(ui, Tag::Div, "gr-rh", fz);
		ui.set_attr(num, "role", "rowheader");
		let number = ui.append_text(num, "");
		Self {
			node,
			fz,
			num,
			number,
			frozen: Vec::new(),
			cells: Vec::new(),
			row: NONE,
			on: false,
			busy: false,
			deferred: false,
		}
	}

	/// Applies pitch, row number width and frozen-column geometry.
	fn layout<A: 'static>(&mut self, ui: &mut Ui<A>, columns: &Columns, stride: f32) {
		ui.style(self.node).set(Property::Height, stride);
		ui.style(self.fz).set(Property::Width, columns.sticky());
		ui.style(self.num).set(Property::Width, columns.head);
		ui.set_attr(self.num, "hidden", columns.head == 0.0);
		while self.frozen.len() > columns.frozen {
			let cell = self.frozen.pop().expect("longer than frozen columns");
			ui.remove(cell.node);
		}
		while self.frozen.len() < columns.frozen {
			self.frozen.push(CellSlot::new(ui, self.fz, true));
		}
		for (p, cell) in self.frozen.iter_mut().enumerate() {
			set_px(ui, cell.node, Property::Width, &mut cell.width, columns.w(p));
		}
	}

	/// Only data changed: retain geometry and selection. Hidden ring
	/// columns must read fresh data if the viewport exposes them again.
	fn refresh<A: 'static>(&mut self, ui: &mut Ui<A>, model: &dyn GridModel) {
		self.deferred = false;
		let mut busy = false;
		for cell in self.frozen.iter_mut().chain(&mut self.cells) {
			if cell.hidden {
				cell.col = NONE;
			} else {
				cell.fill(ui, model, self.row, cell.col);
				busy |= cell.shade != 0;
			}
		}
		self.set_busy(ui, busy);
	}

	fn set_busy<A: 'static>(&mut self, ui: &mut Ui<A>, busy: bool) {
		if busy != self.busy {
			self.busy = busy;
			if busy {
				ui.set_attr(self.node, "aria-busy", "true");
			} else {
				ui.remove_attr(self.node, "aria-busy");
			}
		}
	}

	fn mark_number<A: 'static>(&mut self, ui: &mut Ui<A>, sel: &super::GridSelection) {
		let on = sel.ranges().iter().any(|r| r.rows.contains(&self.row));
		if on != self.on {
			self.on = on;
			ui.toggle_class(self.num, "on", on);
		}
	}
}

/// Writes selection classes on mounted row `slot`'s number and cells.
fn mark_row<A: 'static>(
	ui: &mut Ui<A>,
	slot: &mut RowSlot,
	sel: &super::GridSelection,
	drop: Option<Pos>,
) {
	slot.mark_number(ui, sel);
	for cell in slot.frozen.iter_mut().chain(slot.cells.iter_mut()) {
		if cell.col != NONE && !cell.hidden {
			cell.mark_at(ui, slot.row, sel, drop);
		}
	}
}

/// The row header's width for `rows` rows (room for the longest number).
fn number_width(rows: usize) -> f32 {
	let digits = rows.max(1).format_into(&mut NumBuffer::new()).len().max(2);
	#[expect(clippy::cast_precision_loss, reason = "at most 20 digits")]
	let digits = digits as f32;
	7.0f32.mul_add(digits, 18.0)
}

impl Grid {
	/// Mounts an empty grid under `parent`; `key` is what the host's
	/// [`GridHost::with_grid`] receives to find it. Call
	/// [`Grid::refresh`] with the model next.
	pub fn mount<A: GridHost>(ui: &mut Ui<A>, parent: NodeId, key: u128) -> Self {
		let root = el(ui, Tag::Div, "gr", parent);
		ui.set_attr(root, "role", "grid");
		ui.set_attr(root, "tabindex", 0);
		ui.set_attr(root, "aria-multiselectable", "true");
		let scroller = el(ui, Tag::Div, "gr-scroll", root);
		ui.style(scroller)
			.var("--gr-head-h", format!("{HEADER_HEIGHT}px").as_str())
			.var("--gr-extra-h", format!("{EXTRA_HEIGHT}px").as_str());
		let body = el(ui, Tag::Div, "gr-body", scroller);
		let head = el(ui, Tag::Div, "gr-head", body);
		ui.set_attr(head, "role", "row");
		let head_row = el(ui, Tag::Div, "gr-hrow", head);
		let extra_row = el(ui, Tag::Div, "gr-xrow", head);
		let head_fz = el(ui, Tag::Div, "gr-hfz", head);
		let head_top = el(ui, Tag::Div, "gr-htop", head_fz);
		let corner = el(ui, Tag::Div, "gr-corner", head_top);
		ui.set_attr(corner, "title", format!("{}  ⌘A", stencil_i18n::tr!("grid.select_all")));
		let extra_fz = el(ui, Tag::Div, "gr-xfz", head_fz);
		let extra_gap = el(ui, Tag::Div, "gr-xgap", extra_fz);
		let items = el(ui, Tag::Div, "gr-rows", body);
		ui.set_attr(items, "role", "rowgroup");
		ui.set_uniform_items(items, 0, ROW_HEIGHT);
		ui.set_item_overscan(items, ROW_OVERSCAN);
		ui.set_item_selection(items, ItemSelection::Widget);
		ui.set_painted(
			items,
			super::pending::PendingRows::new(root, scroller, head, head_row, head_top, corner),
		);
		let builders = Items {
			mount:   Box::new(move |app: &mut A, i| {
				let mut node = None;
				app.with_grid(key, &mut |GridCtx { ui, grid, model }| {
					if grid.items == items {
						node = Some(grid.mount_row(ui, model, i));
					}
				});
				node.unwrap_or_else(|| app.ui().create(Tag::Div))
			}),
			unmount: Box::new(move |app: &mut A, _, node| {
				app.with_grid(key, &mut |GridCtx { grid, ui, .. }| grid.unmount_row(ui, node));
				app.ui().remove(node);
			}),
		};
		ui.set_rebinding_items(items, builders, move |app: &mut A, row, node| {
			let mut rebound = false;
			app.with_grid(key, &mut |GridCtx { ui, grid, model }| {
				if let Some(j) = grid.live.iter().position(|s| s.node == node) {
					grid.bind_row(ui, model, j, row);
					rebound = true;
				}
			});
			rebound
		});
		let input = el(ui, Tag::Input, "gr-ed", body);
		ui.set_attr(input, "hidden", true);
		ui.set_attr(input, "spellcheck", "false");
		ui.set_attr(input, "aria-label", stencil_i18n::tr!("grid.cell_value"));
		let area = el(ui, Tag::Textarea, "gr-ed multi", body);
		ui.set_attr(area, "hidden", true);
		ui.set_attr(area, "spellcheck", "false");
		ui.set_attr(area, "aria-label", stencil_i18n::tr!("grid.cell_value"));
		let slot = el(ui, Tag::Div, "gr-eslot", body);
		ui.set_attr(slot, "hidden", true);
		let grid = Self {
			key,
			root,
			scroller,
			body,
			head,
			head_fz,
			head_top,
			corner,
			extra_fz,
			extra_gap,
			head_row,
			extra_row,
			items,
			editor: Editor {
				input,
				area,
				slot,
				pos: None,
				field: None,
				lines: 1,
				rect: Rect::from([f32::NAN; 4]),
			},
			stride: ROW_HEIGHT,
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
			live: Vec::new(),
			heads: Vec::new(),
			frozen_head: Vec::new(),
			q: 0,
			visible: 0..0,
			colwin: 0..0,
			needed: 0..0,
			pending: 0,
			publishing: false,
			sel: super::GridSelection::new(),
			drag: None,
			pointer: Vec2::ZERO,
			ticking: false,
			resized: false,
			drop: None,
			outbox: Vec::new(),
			activate: false,
			policy: GridPolicy::default(),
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

	/// Vertical geometry for the current counts and scrollport, as the
	/// engine maps the rows (see [`Rows`]).
	pub(super) fn row_geom<A: 'static>(&self, ui: &Ui<A>) -> Rows {
		let (_, Vec2 { y: ch, .. }) = self.viewport(ui);
		let cap = MAX_EXTENT / self.zoom(ui);
		Rows::new(self.rows, self.stride, self.head_height(), ch, cap)
	}

	/// The grid's effective CSS `zoom`: its px (widths, row pitch, the
	/// header) are multiplied by it on screen, while measurements (rects,
	/// scroll offsets, pointer positions) are window px.
	pub(super) fn zoom<A: 'static>(&self, ui: &Ui<A>) -> f32 {
		ui.node(self.scroller).style().computed.zoom()
	}

	/// The scroller's `[left, top]` offset and client `[width, height]`
	/// as laid out (the window's size before the first layout), in the
	/// grid's px (window px over its zoom).
	pub(super) fn viewport<A: 'static>(&self, ui: &Ui<A>) -> (Vec2, Vec2) {
		let gfx::Size { w, h } = ui.client_size(self.scroller);
		let client = if w > 0.0 && h > 0.0 {
			[w, h]
		} else {
			[ui.viewport.w, ui.viewport.h]
		};
		let z = self.zoom(ui);
		let (left, top) = {
			let s = ui.node(self.scroller).scroll;
			(s.x, s.y)
		};
		(Vec2::new(left / z, top / z), Vec2::new(client[0] / z, client[1] / z))
	}

	/// Re-reads the model (counts, every mounted cell and header) and
	/// applies pending configuration; call after the data, sort, widths,
	/// hidden or frozen columns changed. Returns whether
	/// the column count changed (extra-row slots past the old count are
	/// new; filters on the old ones survive).
	pub fn refresh<A: 'static>(&mut self, ui: &mut Ui<A>, model: &mut dyn GridModel) -> bool {
		self.refresh_model(ui, model, Update::All)
	}

	/// Re-reads only mounted rows in the changed ranges and asks for any
	/// missing page again. Use for row data changes in the same model with
	/// unchanged headers and formats. Changed counts trigger a full refresh;
	/// as with [`Grid::refresh`], returns whether the column count changed.
	pub fn refresh_rows<A: GridHost>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		rows: &[Range<usize>],
	) -> bool {
		self.pace_page(ui, model, rows);
		self.refresh_model(ui, model, Update::Rows(rows))
	}

	/// A slow read can finish after the whole viewport has mounted skeletons.
	/// Publish those rows in bands too; a change to an actual displayed value
	/// is not a placeholder and still appears immediately.
	fn pace_page<A: GridHost>(
		&mut self,
		ui: &mut Ui<A>,
		model: &dyn GridModel,
		rows: &[Range<usize>],
	) {
		let cells = (self.colwin.len() + self.columns.frozen).max(1);
		let atomic = ATOMIC_VIEW_CELLS / cells;
		if self.dirty
			|| self.shape() != (model.rows(), model.columns())
			|| self.live.len() <= atomic
			|| rows.is_empty()
		{
			return;
		}
		let blank = |r: &RowSlot| {
			r.busy
				&& rows.iter().any(|range| range.contains(&r.row))
				&& r
					.frozen
					.iter()
					.chain(&r.cells)
					.all(|c| c.hidden || c.shade != 0)
		};
		if !self.publishing && self.live.iter().filter(|r| blank(r)).nth(atomic).is_none() {
			return;
		}
		for row in self.live.iter_mut().filter(|r| blank(r)) {
			row.deferred = true;
		}
		if !self.publishing {
			self.publishing = true;
			let (key, items) = (self.key, self.items);
			ui.on_refresh(move |app: &mut A| {
				let mut done = true;
				app.with_grid(key, &mut |GridCtx { ui, grid, model }| {
					if grid.items == items {
						done = grid.publish_page(ui, model);
					}
				});
				done
			});
		}
	}

	fn publish_page<A: 'static>(&mut self, ui: &mut Ui<A>, model: &dyn GridModel) -> bool {
		// Never charge both a new window and its deferred data to the same
		// refresh.
		if self.pending != 0 {
			return false;
		}
		let cells = (self.colwin.len() + self.columns.frozen).max(1);
		let budget = (BAND_CELLS / cells).max(1);
		let mut left = self.live.iter_mut().filter(|r| r.deferred);
		for slot in left.by_ref().take(budget) {
			if slot.row < self.rows {
				slot.refresh(ui, model);
			} else {
				slot.deferred = false;
			}
		}
		self.publishing = left.next().is_some();
		!self.publishing
	}

	fn refresh_model<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		mut update: Update<'_>,
	) -> bool {
		let (rows, cols) = (model.rows(), model.columns());
		let _span = tracing::trace_span!("grid refresh", rows, cols).entered();
		let changed = cols != self.cols;
		if rows != self.rows || changed {
			self.dirty = true;
			update = Update::All;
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
		let layout = self.prepare_layout(ui);
		self.update(ui, model, update, layout);
		changed
	}

	/// Follows the scroll offset and the grid's size (call after a resize;
	/// scrolling calls it itself): rewrites only cells whose column changed
	/// (the engine mounts and releases rows). Applies pending configuration.
	pub fn sync<A: 'static>(&mut self, ui: &mut Ui<A>, model: &mut dyn GridModel) {
		let layout = self.prepare_layout(ui);
		self.update(ui, model, Update::View, layout);
	}

	/// Auto-scroll moved the drag pointer's logical target. Mark its new
	/// extent together with any horizontal remap.
	pub(super) fn sync_drag<A: 'static>(&mut self, ui: &mut Ui<A>, model: &mut dyn GridModel) {
		let layout = self.prepare_layout(ui);
		let update = if self.extend_drag(ui) {
			Update::Selection
		} else {
			Update::View
		};
		self.update(ui, model, update, layout);
	}

	/// Apply pending grid geometry before measuring the viewport or revealing
	/// a cell. Mounted rows take that geometry during the single refill pass.
	fn prepare_layout<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		let dirty = self.dirty;
		if dirty {
			self.relayout(ui);
		}
		let stride = self.stride * self.zoom(ui);
		ui.set_uniform_items(self.items, self.rows, stride);
		dirty
	}

	/// Rebuilds the horizontal layout and the header sized by it.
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
		ui.set_style(self.body, InlineStyle::new().with(Property::Width, self.columns.width()));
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
			set_px(ui, slot.node, Property::Width, &mut slot.width, self.columns.w(p));
		}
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

	/// A vertical scroll leaves existing slots alone: new and recycled rows
	/// are filled by the item callbacks. A horizontal remap and row damage
	/// share one pass so a changed cell is never read twice.
	fn update<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		update: Update<'_>,
		layout: bool,
	) {
		let all = matches!(update, Update::All);
		let _span = tracing::trace_span!("grid refill", all).entered();
		let (Vec2 { x: left, y: offset }, Vec2 { x: cw, .. }) = self.viewport(ui);
		self.visible = self.row_geom(ui).visible(offset);
		let colwin = self.columns.window(left, cw, COLUMN_REACH);
		let cells = (colwin.len() + self.columns.frozen).max(1);
		let budget = if self.visible.len().saturating_mul(cells) <= ATOMIC_VIEW_CELLS {
			self.visible.len() + 2 * ROW_OVERSCAN + 1
		} else {
			(BAND_CELLS / cells).max(1)
		};
		ui.set_item_bind_budget(self.items, budget);
		let remap = layout || self.colwin != colwin;
		let mark = remap || matches!(update, Update::Selection);
		if remap {
			self.q = self.q.max(colwin.len());
			while self.heads.len() < self.q {
				self.heads.push(HeadSlot::new(ui, self.head_row, false));
			}
			self.colwin = colwin;
		}
		if remap || all {
			self.fill_heads(ui, model, all);
		}
		if mark {
			self.mark_heads(ui);
		}
		let changed = match update {
			Update::Rows(rows) => rows,
			_ => &[],
		};
		if mark || all || !changed.is_empty() {
			for j in 0..self.live.len() {
				let slot = &mut self.live[j];
				if layout {
					slot.layout(ui, &self.columns, self.stride);
				}
				let read = all || changed.iter().any(|r| r.contains(&slot.row));
				if remap {
					let read = read || slot.deferred;
					self.fill_row(ui, model, j, read);
				} else if read && slot.row < self.rows && (all || !slot.deferred) {
					slot.refresh(ui, model);
				} else if mark {
					mark_row(ui, slot, &self.sel, self.drop);
				}
			}
		}
		self.place_editor(ui);
		let mut wanted = ui.wanted_items(self.items);
		// Scroll events see the new offset before layout checks the item
		// container. Start a disjoint jump's read now; binding will ask for
		// the exact clipped window (including overscan) when it is known.
		if !wanted.is_empty()
			&& !self.visible.is_empty()
			&& (wanted.end <= self.visible.start || self.visible.end <= wanted.start)
		{
			wanted = self.visible.clone();
		}
		self.need(ui, model, wanted, matches!(update, Update::All | Update::Rows(_)));
	}

	/// Tells the model which rows the view wants when they changed (`all`:
	/// always). A binding callback has the engine's exact paging goal even
	/// when the host hasn't handled the scroll event yet.
	fn need<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		wanted: Range<usize>,
		all: bool,
	) {
		if self.needed != wanted {
			let bound = self.live.iter().filter(|s| wanted.contains(&s.row)).count();
			self.set_pending(ui, wanted.len() - bound);
			self.needed = wanted.clone();
		} else if !all {
			return;
		}
		model.need(wanted);
	}

	fn set_pending<A: 'static>(&mut self, ui: &mut Ui<A>, missing: usize) {
		if self.pending == 0 && missing != 0 {
			ui.set_attr(self.items, "aria-busy", "true");
		} else if self.pending != 0 && missing == 0 {
			ui.remove_attr(self.items, "aria-busy");
		}
		self.pending = missing;
	}

	/// Builds row `row`'s element for the engine to mount (see
	/// [`stencil_ui::Items`]).
	fn mount_row<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		row: usize,
	) -> NodeId {
		let mut slot = RowSlot::new(ui);
		slot.layout(ui, &self.columns, self.stride);
		let node = slot.node;
		self.live.push(slot);
		self.bind_row(ui, model, self.live.len() - 1, row);
		node
	}

	/// Rewrites every row-dependent value while retaining the geometry and
	/// cells.
	fn bind_row<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		j: usize,
		row: usize,
	) {
		let slot = &mut self.live[j];
		let old = slot.row;
		slot.row = row;
		ui.set_attr(slot.node, "aria-rowindex", float(row + 2));
		ui.set_text(slot.number, (row + 1).format_into(&mut NumBuffer::new()));
		self.fill_row(ui, model, j, true);
		match (self.needed.contains(&old), self.needed.contains(&row)) {
			(false, true) => self.set_pending(ui, self.pending - 1),
			(true, false) => self.set_pending(ui, self.pending + 1),
			_ => {},
		}
		let wanted = ui.wanted_items(self.items);
		self.need(ui, model, wanted, false);
	}

	/// Forgets the row the engine released as `node` (it removes it).
	fn unmount_row<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId) {
		if let Some(j) = self.live.iter().position(|s| s.node == node) {
			let old = self.live.swap_remove(j);
			if self.needed.contains(&old.row) {
				self.set_pending(ui, self.pending + 1);
			}
		}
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
				if all {
					slot.col = NONE;
				}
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

	/// Shows the cells of mounted row `j` for the column window; `all`
	/// rereads them. Rows past the model's end wait for the engine to
	/// release them.
	fn fill_row<A: 'static>(&mut self, ui: &mut Ui<A>, model: &dyn GridModel, j: usize, all: bool) {
		let Self { live, columns, colwin, q, rows, sel, drop, .. } = self;
		let slot = &mut live[j];
		let row = slot.row;
		if all {
			slot.deferred = false;
		}
		if row >= *rows {
			return;
		}
		slot.mark_number(ui, sel);
		let mut busy = false;
		for (p, cell) in slot.frozen.iter_mut().enumerate() {
			let col = columns.shown[p];
			if all || cell.col != col {
				cell.fill(ui, model, row, col);
			}
			cell.mark_at(ui, row, sel, *drop);
			busy |= cell.shade != 0;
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
				if all {
					// When revealed at the same column, read the new row/data too.
					cell.col = NONE;
				}
				continue;
			}
			set_hidden(ui, cell.node, &mut cell.hidden, false);
			set_px(ui, cell.node, Property::Left, &mut cell.left, columns.x[p]);
			set_px(ui, cell.node, Property::Width, &mut cell.width, columns.w(p));
			let col = columns.shown[p];
			if all || cell.col != col {
				cell.fill(ui, model, row, col);
			}
			cell.mark_at(ui, row, sel, *drop);
			busy |= cell.shade != 0;
		}
		slot.set_busy(ui, busy);
	}

	/// Writes selection classes on every mounted cell, row number and
	/// header.
	pub(super) fn mark<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for slot in &mut self.live {
			mark_row(ui, slot, &self.sel, self.drop);
		}
		self.mark_heads(ui);
	}

	fn mark_heads<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for h in self.heads.iter_mut().chain(&mut self.frozen_head) {
			if h.col != NONE && !h.hidden {
				let col = h.col;
				h.mark(ui, self.sel.ranges().iter().any(|r| r.cols.contains(&col)));
			}
		}
	}

	/// The content-space box `[left, top, width, height]` of cell `p` as
	/// laid out now (frozen cells at the scroll's left).
	pub(super) fn cell_box<A: 'static>(&self, ui: &Ui<A>, p: Pos) -> Option<Rect> {
		let at = self.columns.pos_exact(p.col)?;
		let (Vec2 { x: left, y: offset }, _) = self.viewport(ui);
		let y = self.row_geom(ui).y(p.row, offset) + offset;
		let x = if at < self.columns.frozen {
			self.columns.x[at] + left
		} else {
			self.columns.x[at]
		};
		Some(Rect::new(x, y, self.columns.w(at), self.stride))
	}

	/// Places the inline editor and its slot over the edited cell.
	pub(super) fn place_editor<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let (Some(p), Some(field)) = (self.editor.pos, self.editor.field) else {
			return;
		};
		let Some(Rect { x, y, w, h }) = self.cell_box(ui, p) else {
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
		let rect = Rect::new(x, y, w, h);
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
		self.reveal(ui, model, p, center, Update::View);
	}

	/// Reveals a keyboard destination and marks the new selection in the
	/// same pass as any column remap.
	pub(super) fn reveal_selection<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		p: Pos,
	) {
		self.reveal(ui, model, p, false, Update::Selection);
	}

	fn reveal<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
		p: Pos,
		center: bool,
		update: Update<'_>,
	) {
		let layout = self.prepare_layout(ui);
		ui.flush();
		let (Vec2 { x: left, y: offset }, Vec2 { x: cw, .. }) = self.viewport(ui);
		let top = if p.row < self.rows {
			self.row_geom(ui).reveal(p.row, offset, center)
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
		self.update(ui, model, update, layout);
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
		let row = self.sel.cursor().map_or_default(|c| c.row);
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
		self.editor.rect = Rect::new(f32::NAN, f32::NAN, f32::NAN, f32::NAN);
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
	/// skeletons don't count; each column's [`FIT_CELLS`] longest texts are
	/// measured), capped at `cap` px ([`GridPolicy::autofit_cap`]
	/// for a table's first look). Returns the new (column, width) pairs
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
		// Bound the reads: ~20k sample cells across all columns, of which
		// only each column's longest texts are laid out.
		let per = (20_000 / cols.len()).clamp(20, 2 * FIT_ROWS);
		let mid = self.visible.start;
		let start = mid.saturating_sub(per / 2);
		let rows = start..(start + per).min(self.rows);
		let measure = el(ui, Tag::Div, "gr-measure", self.root);
		let mut items: Vec<(usize, NodeId)> = Vec::with_capacity(cols.len() * (FIT_CELLS + 1));
		// (chars, row) of a column's sampled cells; a thumbnail counts as
		// two characters.
		let mut longest: Vec<(usize, usize)> = Vec::with_capacity(rows.len());
		for &col in &cols {
			let h = model.header(col);
			let node = el(ui, Tag::Div, "gr-h", measure);
			let label = el(ui, Tag::Span, "gr-hl", node);
			ui.append_text(label, &h.text);
			if let Some(sort) = h.sort {
				ui.add_class(node, "sorted");
				let so = el(ui, Tag::Span, "gr-so", node);
				decorative_glyph(ui, |g| g.sort, so);
				if let Some(o) = sort.ordinal {
					let b = el(ui, Tag::B, "", so);
					ui.append_text(b, o.format_into(&mut NumBuffer::new()));
				}
			}
			items.push((col, node));
			longest.clear();
			longest.extend(rows.clone().filter_map(|row| {
				let cell = model.cell(row, col);
				(!cell.loading && !cell.text.is_empty())
					.then(|| (cell.text.chars().count() + 2 * usize::from(cell.image.is_some()), row))
			}));
			if longest.len() > FIT_CELLS {
				longest.select_nth_unstable_by_key(FIT_CELLS, |&(chars, _)| Reverse(chars));
				longest.truncate(FIT_CELLS);
			}
			for &(_, row) in &longest {
				let cell = model.cell(row, col);
				let node = el(ui, Tag::Div, "gr-c", measure);
				if let Some(class) = kind_class(cell.kind) {
					ui.add_class(node, class);
				}
				apply_style(ui, node, None, cell.style.as_ref());
				let label = if cell.image.is_some() {
					ui.add_class(node, "media");
					el(ui, Tag::I, "gr-im", node);
					el(ui, Tag::Span, "gr-tx", node)
				} else {
					node
				};
				ui.append_text(label, &cell.text);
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
		self.sync(ui, model);
		out
	}

	/// Fits every column that has no persisted width: the first look
	/// at a table ([`Grid::fit`] capped at [`GridPolicy::autofit_cap`]).
	pub fn fit_all<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		model: &mut dyn GridModel,
	) -> Vec<(usize, f32)> {
		let cols: Vec<usize> = (0..self.cols).filter(|&c| !self.is_hidden(c)).collect();
		self.fit(ui, model, &cols, self.policy.autofit_cap)
	}

	/// The extra-row slots' positions (tests).
	#[cfg(test)]
	pub(super) fn colwin(&self) -> std::ops::Range<usize> {
		self.colwin.clone()
	}

	/// The rows' virtual container (tests).
	#[cfg(test)]
	pub(super) const fn items(&self) -> NodeId {
		self.items
	}

	/// The element showing cell `p`, when mounted (tests).
	#[cfg(test)]
	pub(super) fn cell_node(&self, p: Pos) -> Option<NodeId> {
		self.live.iter().filter(|r| r.row == p.row).find_map(|r| {
			r.frozen
				.iter()
				.chain(r.cells.iter())
				.find(|c| c.col == p.col && !c.hidden)
				.map(|c| c.node)
		})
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
