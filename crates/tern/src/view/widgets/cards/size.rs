//! The Grid size widget's card: the focused terminal's columns × rows as
//! the headline, and what makes it that size.
//!
//! - A map of the tab drawn to its proportions: every pane of the split with
//!   its own columns × rows, the focused one tinted, ruled every ten cells,
//!   with the classic 80 × 24 outlined in its corner (and how far the grid
//!   clears it, or falls short, said under the map).
//! - The font the grid draws in (named in its own face), the text size with − /
//!   + / reset steppers (the ⌘− ⌘+ ⌘0 commands), the cell and the pane in px.
//! - In a split tab, a foot that zooms the pane to fill the tab, or back.
//!
//! An image or 3D model block in focus shows its own readout (zoom and
//! dimensions, primitives and vertices) instead; nothing focused that has
//! a grid says so.
//!
//! Everything comes from what the window already has (the session's
//! panes, the stage's measured cells and boxes, the settings): reading is
//! cheap, so it runs on every sync.

use stencil_i18n::tr;
use stencil_kit::Kbds;
use stencil_math::Size;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId, Ui,
	css::{Length, Property},
	ui,
};

use super::{
	super::{Tern, draw::Glyph, face::Cx},
	Card, glyph_into,
};
use crate::{layout::Rect, settings::DEFAULT_FONT, view::commands::Command, widgets::Builtin};

/// The map's widest box (px): the card's width less its padding.
const MAP_W: f32 = 272.0;
/// The map's tallest box (px); a taller tab narrows it instead.
const MAP_MAX_H: f32 = 124.0;
/// The map's shortest box (px).
const MAP_MIN_H: f32 = 64.0;
/// The gap a pane keeps from its neighbours on the map (px, each side).
const GAP: f32 = 1.5;
/// The size programs have assumed since the first video terminals:
/// columns, rows.
const CLASSIC: (u16, u16) = (80, 24);
/// Cells between the map's rules.
const RULE: f32 = 10.0;
/// The closest rules may come (px) before the map drops them.
const RULE_MIN: f32 = 4.0;
/// The smallest pane box (px, across and down) that names its size.
const LABEL_MIN: Size = Size::new(52.0, 20.0);

/// The Grid size widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(SizeCard::default())
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq)]
enum Model {
	/// Nothing in focus with a grid or a readout.
	#[default]
	None,
	/// An image or 3D model block's readout.
	Block(Block),
	/// A terminal's grid.
	Grid(Grid),
}

/// An image or 3D model block's readout, as its pane widgets say it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Block {
	/// The Grid size widget's text (zoom, primitives).
	value: String,
	/// What it is (`Zoom`, `Primitives`).
	what:  String,
	/// The Scrollback widget's text and what it is (dimensions, vertices).
	more:  Option<(String, String)>,
}

/// A terminal's grid and what sizes it.
#[derive(Clone, Debug, PartialEq)]
struct Grid {
	/// Columns.
	cols:   u16,
	/// Rows.
	rows:   u16,
	/// The focused pane's place in the split's reading order (from 1).
	index:  usize,
	/// Panes in the split.
	count:  usize,
	/// The focused pane fills its tab.
	zoomed: bool,
	/// The map's box (px).
	map:    Size,
	/// The panes on the map.
	tiles:  Vec<Tile>,
	/// The font as the settings name it (its first family), and whether
	/// it is the built-in one.
	family: (String, bool),
	/// The grid's CSS family list, to name the font in its own face.
	face:   String,
	/// The terminal's font size (px).
	font:   u16,
	/// The cell (px, to a tenth), once measured.
	cell:   Option<Size>,
	/// The grid's box (px), once laid out.
	px:     Option<(u32, u32)>,
}

/// A pane on the map.
#[derive(Clone, Debug, PartialEq)]
struct Tile {
	/// Its box on the map (px): left, top, width, height.
	rect:  Rect,
	/// Its columns × rows (none while it has no terminal).
	size:  Option<(u16, u16)>,
	/// The focused pane.
	focus: bool,
}

/// The card: what it read, and what it drew.
#[derive(Default)]
struct SizeCard {
	/// What it read last.
	model: Model,
	/// What it drew.
	parts: Parts,
}

/// What the card drew, by kind of model.
#[derive(Default)]
enum Parts {
	/// Nothing yet.
	#[default]
	None,
	/// The empty state.
	Empty,
	/// A block's readout.
	Block(BlockParts),
	/// A grid's parts.
	Grid(Box<GridParts>),
}

/// A block readout's nodes.
struct BlockParts {
	/// `.wgc-num`.
	num:  NodeId,
	/// `.wgc-unit`.
	unit: NodeId,
	/// The row under the hero (hidden without one).
	row:  NodeId,
	/// Its label.
	k:    NodeId,
	/// Its value.
	v:    NodeId,
}

/// A grid card's nodes.
struct GridParts {
	/// `.wgc-meta`: the pane's place in the split.
	meta:   NodeId,
	/// The headline's columns.
	cols:   NodeId,
	/// The headline's rows.
	rows:   NodeId,
	/// `.wgc-cap`: the cell count.
	cells:  NodeId,
	/// `.wgc-size-map`.
	map:    NodeId,
	/// The classic size's row: the row (`.short` when the grid is smaller).
	fit:    NodeId,
	/// Its value.
	fit_v:  NodeId,
	/// The font's name.
	family: NodeId,
	/// `default` after a built-in font.
	stock:  NodeId,
	/// The text size between the steppers.
	font:   NodeId,
	/// The − stepper.
	down:   NodeId,
	/// The + stepper.
	up:     NodeId,
	/// The reset button.
	reset:  NodeId,
	/// The cell's value.
	cell:   NodeId,
	/// The pane's value.
	pane:   NodeId,
	/// `.wgc-foot` (hidden outside a split).
	foot:   NodeId,
	/// The foot's hint: how many panes the tab has, or that they hide.
	hint:   NodeId,
	/// The zoom button's label.
	zoom:   NodeId,
	/// The zoom button's icon.
	zoom_i: NodeId,
}

impl Card for SizeCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let model = read(cx);
		let changed = model != self.model;
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let fits = matches!(
			(&self.model, &self.parts),
			(Model::None, Parts::Empty)
				| (Model::Block(_), Parts::Block(_))
				| (Model::Grid(_), Parts::Grid(_))
		);
		if !fits {
			ui.clear_children(body);
			let meta = head(ui, body);
			self.parts = match &self.model {
				Model::None => {
					ui!(ui, body =>
						<div class="wgc-empty">{tr!("widgets.cards_size.no_terminal_in_focus_focus_a_shell_to_see_its_grid")}</div>
					);
					Parts::Empty
				},
				Model::Block(_) => Parts::Block(mount_block(ui, body)),
				Model::Grid(_) => Parts::Grid(Box::new(mount_grid(ui, body, meta))),
			};
		}
		match (&self.model, &self.parts) {
			(Model::Block(b), Parts::Block(p)) => paint_block(ui, p, b),
			(Model::Grid(g), Parts::Grid(p)) => paint_grid(ui, p, g),
			_ => {},
		}
	}
}

/// What the card shows now.
fn read(cx: &Cx<'_>) -> Model {
	let app = cx.app;
	let s = &app.session;
	let Some(pane) = s.focused() else {
		return Model::None;
	};
	let Some(term) = pane.term.as_ref() else {
		let Some(facts) = cx.facts.filter(|f| !f.size.text.is_empty()) else {
			return Model::None;
		};
		return Model::Block(Block {
			value: facts.size.text.clone(),
			what:  facts.size.title.clone(),
			more:  (!facts.lines.text.is_empty())
				.then(|| (facts.lines.title.clone(), facts.lines.text.clone())),
		});
	};
	let screen = term.screen();
	let (cols, rows) = (screen.cols(), screen.rows());
	let grid = app.stage.grid(pane.id);
	let px = grid
		.map(|g| app.ui.box_size(g.root()))
		.filter(|b| b.w > 0.0 && b.h > 0.0)
		.map(|b| (b.w.round() as u32, b.h.round() as u32));
	let cell = grid
		.and_then(stencil_termview::Grid::cell)
		.map(|c| (c.size() * 10.0).round() / 10.0);
	let tab = s.tab().filter(|t| t.root.contains(pane.id));
	let (laid, zoomed) = tab.map_or_else(
		|| (vec![(pane.id, crate::layout::FULL)], false),
		|t| (t.root.layout(crate::layout::FULL).0, t.zoomed),
	);
	let index = laid
		.iter()
		.position(|(id, _)| *id == pane.id)
		.map_or(1, |i| i + 1);
	let count = laid.len();
	let shown: Vec<(u64, Rect)> = if zoomed || count <= 1 {
		vec![(pane.id, crate::layout::FULL)]
	} else {
		laid
	};
	// The tab's proportions from the focused pane's box and its share of
	// the tab.
	let focus_rect = shown
		.iter()
		.find(|(id, _)| *id == pane.id)
		.map_or(crate::layout::FULL, |(_, r)| *r);
	let aspect = px.map_or(0.6, |(w, h)| {
		(h as f32 / focus_rect.h.max(0.01)) / (w as f32 / focus_rect.w.max(0.01))
	});
	let map = map_box(aspect);
	let tiles = shown
		.iter()
		.map(|(id, r)| Tile {
			rect:  tile_box(*r, map),
			size:  s
				.pane(*id)
				.and_then(|p| p.term.as_ref())
				.map(|t| (t.screen().cols(), t.screen().rows())),
			focus: *id == pane.id,
		})
		.collect();
	let settings = &s.settings;
	let first = settings
		.font_family
		.split(',')
		.map(|f| f.trim().trim_matches(['"', '\'']).trim())
		.find(|f| !f.is_empty());
	let family = first.map_or_else(|| (built_in_font().to_owned(), true), |f| (f.to_owned(), false));
	Model::Grid(Grid {
		cols,
		rows,
		index,
		count,
		zoomed: zoomed && count > 1,
		map,
		tiles,
		family,
		face: crate::profile::font_family(&settings.font_family),
		font: settings.font_size,
		cell,
		px,
	})
}

/// The built-in grid font's name as it draws here (the first of
/// [`crate::profile::FONT_FAMILY`] this platform has).
const fn built_in_font() -> &'static str {
	if cfg!(target_os = "macos") {
		"SF Mono"
	} else {
		"Ioskeley Mono Term"
	}
}

/// `v` to a tenth, so sub-pixel jitter doesn't repaint.
fn tenth(v: f32) -> f32 {
	(v * 10.0).round() / 10.0
}

/// The map's box (px) for a tab `aspect` (height / width) tall: as wide as
/// the card allows, narrower for a tall tab.
fn map_box(aspect: f32) -> Size {
	let aspect = if aspect.is_finite() && aspect > 0.0 {
		aspect
	} else {
		0.6
	};
	let h = MAP_W * aspect;
	if h > MAP_MAX_H {
		Size::new((MAP_MAX_H / aspect).round(), MAP_MAX_H)
	} else {
		Size::new(MAP_W, h.max(MAP_MIN_H).round())
	}
}

/// Pane share `r` of the tab as a box on a `map` (px), a [`GAP`] from its
/// neighbours but flush with the map's edges.
fn tile_box(r: Rect, map: Size) -> Rect {
	let edge = |at: f32| if at <= 0.001 || at >= 0.999 { 0.0 } else { GAP };
	let (x0, y0) = (r.x * map.w, r.y * map.h);
	let (x1, y1) = ((r.x + r.w) * map.w, (r.y + r.h) * map.h);
	let (x0, y0) = (x0 + edge(r.x), y0 + edge(r.y));
	let (x1, y1) = (x1 - edge(r.x + r.w), y1 - edge(r.y + r.h));
	Rect::new(tenth(x0), tenth(y0), tenth((x1 - x0).max(0.0)), tenth((y1 - y0).max(0.0)))
}

/// `n` with its thousands grouped (`4,080`).
fn grouped(n: u32) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i) % 3 == 0 {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// How a `cols` × `rows` grid compares with the classic 80 × 24: what it
/// has to spare, or what it lacks; whether it falls short.
fn against_classic(cols: u16, rows: u16) -> (String, bool) {
	let (c, r) = (i32::from(cols) - i32::from(CLASSIC.0), i32::from(rows) - i32::from(CLASSIC.1));
	if c >= 0 && r >= 0 {
		return (
			tr!(
				"widgets.cards_size.cols_rows",
				c = stencil_i18n::Arg::display(&c),
				r = stencil_i18n::Arg::display(&r),
			),
			false,
		);
	}
	let short = match (c < 0, r < 0) {
		(true, true) => tr!(
			"widgets.cards_size.cols_rows_short",
			value1 = stencil_i18n::Arg::display(&(-c)),
			value2 = stencil_i18n::Arg::display(&(-r)),
		),
		(true, false) => {
			tr!("widgets.cards_size.cols_short", value = stencil_i18n::Arg::display(&(-c)))
		},
		_ => tr!("widgets.cards_size.rows_short", value = stencil_i18n::Arg::display(&(-r))),
	};
	(short, true)
}

/// The card's head: the widget's icon and name; its `.wgc-meta`.
fn head(ui: &mut Ui<Tern>, body: NodeId) -> NodeId {
	let h = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<span class="wgc-title">{Builtin::Size.name()}</span>
			<span ref=meta class="wgc-meta"/>
		</div>
	);
	glyph_into(ui, h.ico, &Glyph::Icon(Builtin::Size.icon()));
	h.meta
}

/// Mounts a block readout's parts.
fn mount_block(ui: &mut Ui<Tern>, body: NodeId) -> BlockParts {
	let hero = ui!(ui, body =>
		<div class="wgc-hero">
			<span ref=num class="wgc-num"/>
			<span ref=unit class="wgc-unit"/>
		</div>
	);
	let sec = ui!(ui, body =>
		<div class="wgc-sec">
			<div class="wgc-row">
				<span ref=k class="wgc-k"/>
				<span ref=v class="wgc-v"/>
			</div>
		</div>
	);
	BlockParts { num: hero.num, unit: hero.unit, row: sec.root, k: sec.k, v: sec.v }
}

/// Brings a block readout's parts up to `b`.
fn paint_block(ui: &mut Ui<Tern>, p: &BlockParts, b: &Block) {
	ui.set_text(p.num, &b.value);
	ui.set_text(p.unit, &b.what.to_lowercase());
	show(ui, p.row, b.more.is_some());
	if let Some((k, v)) = &b.more {
		ui.set_text(p.k, k);
		ui.set_text(p.v, v);
	}
}

/// A press on a card button with a mouse keeps the keyboard where it is
/// (the terminal), so ⌘+ and typing go on there.
fn keep_focus(app: &mut Tern, ev: &mut Event) {
	if !app.ui.direct(ev.pointer) {
		ev.prevent();
	}
}

/// Makes `button` run `command`.
fn runs(ui: &mut Ui<Tern>, button: NodeId, command: Command) {
	ui.set_attr(button, "title", command.title());
	ui.on(button, EventKind::PointerDown, keep_focus);
	ui.on(button, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		command.run(app);
	});
}

/// Mounts a grid card's parts.
fn mount_grid(ui: &mut Ui<Tern>, body: NodeId, meta: NodeId) -> GridParts {
	let zoom_keys = Command::Zoom.keys();
	let hero = ui!(ui, body =>
		<div class="wgc-hero wgc-size-hero">
			<span class="wgc-num"><span ref=cols/><span class="wgc-size-x">"×"</span><span ref=rows/></span>
			<span class="wgc-unit">{tr!("widgets.cards_size.columns_rows")}</span>
			<span ref=cells class="wgc-cap"/>
		</div>
	);
	let stage = ui!(ui, body =>
		<div class="wgc-size-stage">
			<div ref=map class="wgc-size-map" aria-hidden="true"/>
			<div ref=fit class="wgc-row wgc-size-fit">
				<span class="wgc-k"><span class="wgc-size-swatch"/>{tr!("widgets.cards_size.classic_80_24")}</span>
				<span ref=fit_v class="wgc-v"/>
			</div>
		</div>
	);
	let sec = ui!(ui, body =>
		<div class="wgc-sec">
			<div class="wgc-row">
				<span class="wgc-k">{tr!("widgets.cards_size.font")}</span>
				<span class="wgc-size-font"><span ref=stock class="wgc-size-stock">{tr!("widgets.cards_size.default")}</span><span ref=family class="wgc-size-family"/></span>
			</div>
			<div class="wgc-row wgc-size-steprow">
				<span class="wgc-k">{tr!("widgets.cards_size.text_size")}</span>
				<span class="wgc-size-step">
					<button ref=reset class="wgc-act wgc-size-reset" aria-label={tr!("widgets.cards_size.reset_font_size")}><i:undo/></button>
					<button ref=down class="wgc-act" aria-label={tr!("widgets.cards_size.decrease_font_size")}><i:minus/></button>
					<span ref=font class="wgc-size-pt"/>
					<button ref=up class="wgc-act" aria-label={tr!("widgets.cards_size.increase_font_size")}><i:plus/></button>
				</span>
			</div>
			<div class="wgc-row">
				<span class="wgc-k">{tr!("widgets.cards_size.cell")}</span>
				<span ref=cell class="wgc-v"/>
			</div>
			<div class="wgc-row">
				<span class="wgc-k">{tr!("widgets.cards_size.pane")}</span>
				<span ref=pane class="wgc-v"/>
			</div>
		</div>
	);
	let foot = ui!(ui, body =>
		<div class="wgc-foot">
			<span ref=hint class="wgc-hint"/>
			<button ref=zoom class="wgc-btn">
				<span ref=zoom_i class="wgc-size-zi" aria-hidden="true"/>
				<span ref=label/>
				<Kbds keys={&zoom_keys}/>
			</button>
		</div>
	);
	runs(ui, sec.down, Command::FontDown);
	runs(ui, sec.up, Command::FontUp);
	runs(ui, sec.reset, Command::FontReset);
	runs(ui, foot.zoom, Command::Zoom);
	GridParts {
		meta,
		cols: hero.cols,
		rows: hero.rows,
		cells: hero.cells,
		map: stage.map,
		fit: stage.fit,
		fit_v: stage.fit_v,
		family: sec.family,
		stock: sec.stock,
		font: sec.font,
		down: sec.down,
		up: sec.up,
		reset: sec.reset,
		cell: sec.cell,
		pane: sec.pane,
		foot: foot.root,
		hint: foot.hint,
		zoom: foot.label,
		zoom_i: foot.zoom_i,
	}
}

/// Brings a grid card's parts up to `g`.
fn paint_grid(ui: &mut Ui<Tern>, p: &GridParts, g: &Grid) {
	let meta = if g.zoomed {
		String::from("Zoomed")
	} else if g.count > 1 {
		tr!(
			"widgets.cards_size.pane_of",
			value1 = stencil_i18n::Arg::display(&g.index),
			value2 = stencil_i18n::Arg::display(&g.count),
		)
	} else {
		String::new()
	};
	ui.set_text(p.meta, &meta);
	ui.set_text(p.cols, &g.cols.to_string());
	ui.set_text(p.rows, &g.rows.to_string());
	ui.set_text(
		p.cells,
		&tr!(
			"widgets.cards_size.cells",
			value = stencil_i18n::Arg::display(&(grouped(u32::from(g.cols) * u32::from(g.rows)))),
		),
	);
	paint_map(ui, p.map, g);
	let (fit, short) = against_classic(g.cols, g.rows);
	ui.set_text(p.fit_v, &fit);
	ui.toggle_class(p.fit, "short", short);
	ui.set_text(p.family, &g.family.0);
	ui.style(p.family).text(Property::FontFamily, &g.face);
	ui.set_attr(p.family, "title", g.face.clone());
	show(ui, p.stock, g.family.1);
	ui.set_text(
		p.font,
		&tr!("widgets.cards_size.px_3", value = stencil_i18n::Arg::display(&g.font)),
	);
	let (min, max) = stencil_termview::FONT_RANGE;
	ui.toggle_class(p.down, "off", g.font <= min);
	ui.toggle_class(p.up, "off", g.font >= max);
	show(ui, p.reset, g.font != DEFAULT_FONT);
	let cell = g.cell.map_or_else(
		|| String::from("—"),
		|s| {
			tr!(
				"widgets.cards_size.px_2",
				value1 = stencil_i18n::Arg::display(&(trim(s.w))),
				value2 = stencil_i18n::Arg::display(&(trim(s.h))),
			)
		},
	);
	ui.set_text(p.cell, &cell);
	let pane = g.px.map_or_else(
		|| String::from("—"),
		|(w, h)| {
			tr!(
				"widgets.cards_size.px",
				w = stencil_i18n::Arg::display(&w),
				h = stencil_i18n::Arg::display(&h),
			)
		},
	);
	ui.set_text(p.pane, &pane);
	show(ui, p.foot, g.count > 1);
	let hint = if g.zoomed {
		tr!("widgets.cards_size.other_panes_hidden").into_owned()
	} else {
		tr!("widgets.cards_size.panes_in_this_tab", value = stencil_i18n::Arg::display(&g.count))
	};
	ui.set_text(p.hint, &hint);
	ui.set_text(
		p.zoom,
		&if g.zoomed {
			tr!("widgets.cards_size.show_all_panes")
		} else {
			tr!("widgets.cards_size.zoom_pane")
		},
	);
	ui.clear_children(p.zoom_i);
	let icon = if g.zoomed { Icon::Shrink } else { Icon::Expand };
	glyph_into(ui, p.zoom_i, &Glyph::Icon(icon));
}

/// Shows `node`, or hides it (`hidden`).
fn show(ui: &mut Ui<Tern>, node: NodeId, on: bool) {
	if on {
		ui.remove_attr(node, "hidden");
	} else {
		ui.set_attr(node, "hidden", "");
	}
}

/// `v` without a trailing `.0` (`8`, `7.8`).
fn trim(v: f32) -> String {
	if v.fract() == 0.0 {
		format!("{v:.0}")
	} else {
		format!("{v:.1}")
	}
}

/// Redraws the map: the panes as boxes, the focused one ruled every
/// [`RULE`] cells with the classic size outlined in its corner.
fn paint_map(ui: &mut Ui<Tern>, map: NodeId, g: &Grid) {
	ui.style(map)
		.set(Property::Width, Length::Px(g.map.w))
		.set(Property::Height, Length::Px(g.map.h));
	ui.clear_children(map);
	for tile in &g.tiles {
		let Rect { x, y, w, h } = tile.rect;
		let t = ui!(ui, map => <div class="wgc-size-tile"/>).root;
		ui.style(t)
			.set(Property::Left, Length::Px(x))
			.set(Property::Top, Length::Px(y))
			.set(Property::Width, Length::Px(w))
			.set(Property::Height, Length::Px(h));
		ui.toggle_class(t, "focus", tile.focus);
		if tile.focus && g.cols > 0 && g.rows > 0 {
			let (gx, gy) = (w * RULE / f32::from(g.cols), h * RULE / f32::from(g.rows));
			if gx >= RULE_MIN && gy >= RULE_MIN {
				ui.style(t)
					.text(Property::BackgroundSize, &format!("{gx:.2}px {gy:.2}px"));
				ui.add_class(t, "ruled");
			}
			let rw = (f32::from(CLASSIC.0) / f32::from(g.cols)).min(1.0);
			let rh = (f32::from(CLASSIC.1) / f32::from(g.rows)).min(1.0);
			let r = ui!(ui, t => <div class="wgc-size-ref"/>).root;
			ui.toggle_class(r, "short", g.cols < CLASSIC.0 || g.rows < CLASSIC.1);
			ui.style(r)
				.set(Property::Width, Length::Percent(rw * 100.0))
				.set(Property::Height, Length::Percent(rh * 100.0));
		}
		if let Some((cols, rows)) = tile.size
			&& w >= LABEL_MIN.w
			&& h >= LABEL_MIN.h
		{
			ui!(ui, t => <span class="wgc-size-tl">{format!("{cols}×{rows}")}</span>);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn counts_group_and_the_classic_size_compares() {
		assert_eq!(grouped(4080), "4,080");
		assert_eq!(grouped(999), "999");
		assert_eq!(grouped(1_234_567), "1,234,567");
		assert_eq!(against_classic(120, 34), (String::from("+40 cols, +10 rows"), false));
		assert_eq!(against_classic(68, 30), (String::from("12 cols short"), true));
		assert_eq!(against_classic(70, 20), (String::from("10 cols, 4 rows short"), true));
	}
}
