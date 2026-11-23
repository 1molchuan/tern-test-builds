//! Pickers (`docs/src/elements/lists.md`): the data-first `picker` kind.
//!
//! The program sends the catalog (`items`), what to show in order
//! (`order`, with group headers), the selection, scopes, tabs, fact columns
//! and actions; this module draws the glass sheet the design calls for. The
//! node sits directly under `layer` and *is* the sheet (modal, over a dim
//! backdrop; `size:"screen"` fills the surface with no backdrop). Its
//! children are the preview, reconciled by the view into the preview slot.
//!
//! Keys stay the program's. The pointer sends:
//! - row click `select {item}`, a click on the selected (or just clicked) row
//!   `activate {item}`;
//! - scope/tab/strip chip `action {act:"scope"|"tab"|"strip", value}`, and the
//!   `level` slider's step `action {act:"level", value}`
//!   ([`super::picker_level`]);
//! - action bar button, head `esc` and confirm buttons `action {act:id}` (the
//!   backdrop and the head's esc send the action bound to `escape`, else
//!   `close`; `Keep` in a confirm strip sends `cancel`; the empty state's
//!   `Clear search` sends `clear`);
//! - in a narrow sheet the scopes fold into a head button whose menu answers
//!   `action {act:"scope", value}` (menu act `scope=<id>`);
//! - in a bar too narrow for its buttons the escape action folds into the
//!   head's esc, then secondary keycaps drop ([`Fold`]).
//!
//! Without a `title` the head is the icon and the search alone. An `md`
//! sheet with `anchor: "composer"` rises from the program's composer, drops
//! under it, or covers it when neither side has room (the fit places it,
//! [`Rise`]); `scopeStyle: "rail"` draws the scopes as an icon rail.
//!
//! Rows are virtualized: entries (items and group headers) have fixed
//! heights per layout and are the keyed items of an engine virtual container
//! (`div.pk-rows`; the fit mounts the rows it wants, in order),
//! one selection bar slides between rows, and the group of the first
//! visible row sticks to the top. Column heads ride on the first group
//! header and the sticky copy (their own `pk-colhead` row only when the list
//! opens without a group); the current item's check keeps a slot on every
//! row (`.has-cur`) so facts stay aligned.
//!
//! DOM: `div.sf-picker.sz-<size>.lay-<layout>[.pv-side|.pv-below|.pv-none]
//! [.narrow][.pv-hide][.has-cur][.no-title][.fold-esc][.fold-keys]
//! [.at-composer][.drop][.sc-rail] >
//! [div.pk-dim, div.pk-sheet(role=dialog) > [
//! div.pk-head > [span.pk-ic, div.pk-title, button.pk-scopebtn,
//! div.pk-search, span.pk-count, span.pk-hacts, button.pk-esc], div.pk-body >
//! [div.pk-scopes(role=tablist), div.pk-center >
//! [div.pk-main > [div.pk-tabs, div.pk-colhead, div.pk-list > [div.pk-sticky,
//! div.pk-scroll > div.pk-rows(role=listbox) > [div.pk-selbar,
//! div.pk-confirm, div.pk-row…]], div.pk-state], div.pk-pv >
//! [div.pk-pv-empty, div.pk-pv-slot]]], div.pk-strip, div.pk-level,
//! div.pk-bar]]`.
//!
//! On a phone the sheet is a phone sheet ([`super::picker_phone`]: `.ph`,
//! a grabber first in `pk-sheet`, rows at touch heights, a tap applies).

use std::{
	hash::{Hash, Hasher},
	ops::Range,
	time::Duration,
};

use serde_json::{Value, json};
use stencil_hash::{HashMap, HashSet};
use stencil_term::{Node, RevealAt};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, HasUi, NodeId, ScrollBehavior, Tag, Ui,
	css::{Length, Property as P, TransformFn},
	gfx,
};

use crate::{
	clock::{Format, Timer},
	icons,
	kinds::{chips, editor, list, picker_level, picker_phone},
	props::Props,
	text::{self, Span},
	view::{self, Cx, FitWhen, MenuItem, Mounted, Output, Pass, State},
};

/// Group header height (px).
const GROUP_H: f32 = 32.0;
/// Group header height on a phone (px).
const GROUP_H_PHONE: f32 = 40.0;
/// Group header height in a snug picker (px).
const GROUP_H_SNUG: f32 = 26.0;
/// How much a snug picker scales its sheet's contents (CSS `zoom` on the
/// sheet's parts): text and rows shrink together; the sheet keeps its box.
const SNUG_SCALE: f32 = 0.92;
/// Skeleton rows while loading.
const SKELETON_ROWS: usize = 8;
/// Rows that stagger in when the row set changes.
const STAGGER_MAX: usize = 8;
/// Sheet widths (px) below which the side preview moves below the list,
/// the preview hides, and the scopes fold into a head menu.
const PREVIEW_SIDE_MIN: f32 = 980.0;
const PREVIEW_MIN: f32 = 640.0;
/// Gap between a sheet rising from the composer and the composer (its inset
/// when it covers the composer), and the least room it keeps from the
/// layer's edges (px).
const RISE_GAP: f32 = 8.0;
/// How wide a sheet rising from the composer is, as a share of the
/// composer's width, and the least it takes (px).
const RISE_WIDTH: f32 = 2.0 / 3.0;
const RISE_MIN_W: f32 = 520.0;
/// The tallest a sheet rising from the composer gets (px), as
/// `omp-pickers.css` caps it.
const RISE_MAX_H: f32 = 380.0;
/// The least height (px) a side of the composer must offer a sheet taller
/// than that before it covers the composer instead ([`Toward::Over`]): the
/// head, the footer and about five rows.
const RISE_MIN_H: f32 = 240.0;
const SCOPES_MIN: f32 = 760.0;
/// Room (px) the label keeps before fact columns start to hide.
const LABEL_MIN: f32 = 260.0;
/// Most room (px) the label keeps for a row whose label and tags need more
/// than [`LABEL_MIN`] ([`PickerState::lines`]): past it the columns stay
/// and tags that do not fit drop.
const LABEL_MAX: f32 = 400.0;
/// Width (px) of one cell of a fact's 12px mono text.
const FACT_CH: f32 = 7.3;
/// Widest (px) a `text` column grows to fit its values.
const TEXT_MAX: f32 = 320.0;
/// Gap (px) between fact columns (`.pk-facts`).
const FACT_GAP: f32 = 12.0;
/// Fact columns with their own CSS width slot (`.c0`–`.c7`).
const MAX_COLUMNS: usize = 8;
/// omp's role of the preview section the program's keys walk while `focus`
/// is `preview` (its /copy block view, ↑/↓ after →), when the child says
/// nothing with `focused` ([`focused_section`]).
const FOCUSED_SECTION: &str = "omp.picker.block.focused";

// ---------------------------------------------------------------- data

/// Row template (`layout`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Layout {
	#[default]
	Rows,
	Cards,
	Timeline,
	Tree,
}

impl Layout {
	fn parse(s: Option<&str>) -> Self {
		match s {
			Some("cards") => Self::Cards,
			Some("timeline") => Self::Timeline,
			Some("tree") => Self::Tree,
			_ => Self::Rows,
		}
	}

	const fn class(self) -> &'static str {
		match self {
			Self::Rows => "rows",
			Self::Cards => "cards",
			Self::Timeline => "timeline",
			Self::Tree => "tree",
		}
	}

	/// The height of an item row (px); on a `phone` 52 for one line, 64 for
	/// two (tags, facts or a detail under the label).
	fn row_h(self, item: Option<&Item>, density: Density) -> f32 {
		if density == Density::Touch {
			let two = self == Self::Cards
				|| item.is_some_and(|i| {
					!i.detail.is_empty()
						|| !i.facts.is_empty()
						|| !i.badges.is_empty()
						|| !i.chips.is_empty()
				});
			return if two { 64.0 } else { 52.0 };
		}
		let snug = density == Density::Snug;
		match self {
			Self::Rows if snug => 30.0,
			Self::Rows => 36.0,
			Self::Cards if snug => 48.0,
			Self::Cards => 54.0,
			Self::Timeline => {
				if item.is_some_and(|i| i.node.as_deref() == Some("user")) {
					34.0
				} else {
					26.0
				}
			},
			Self::Tree => 24.0,
		}
	}
}

/// A fact column's `format`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fmt {
	Text,
	Num,
	Price,
	Bar,
	Time,
	Elapsed,
	Dim,
}

impl Fmt {
	fn parse(s: Option<&str>) -> Self {
		match s {
			Some("num") => Self::Num,
			Some("price") => Self::Price,
			Some("bar") => Self::Bar,
			Some("time") => Self::Time,
			Some("elapsed") => Self::Elapsed,
			Some("dim") => Self::Dim,
			_ => Self::Text,
		}
	}

	const fn class(self) -> &'static str {
		match self {
			Self::Text => "f-text",
			Self::Num => "f-num",
			Self::Price => "f-price",
			Self::Bar => "f-bar",
			Self::Time => "f-time",
			Self::Elapsed => "f-elapsed",
			Self::Dim => "f-dim",
		}
	}

	/// Default width (px) of a column in this format.
	const fn width(self) -> f32 {
		match self {
			Self::Bar => 44.0,
			Self::Num | Self::Elapsed => 52.0,
			Self::Price => 76.0,
			Self::Time => 44.0,
			Self::Dim => 64.0,
			Self::Text => 96.0,
		}
	}
}

/// One `columns` entry.
#[derive(Clone, Debug, PartialEq)]
struct Column {
	id:       String,
	head:     String,
	fmt:      Fmt,
	priority: f64,
	/// Its width (px) by format and `min`; it hides rather than narrows
	/// past this.
	width:    f32,
	/// The width (px) its widest value and head take, up to [`TEXT_MAX`]
	/// for a `text` column (`width` for others): the room it grows into
	/// while the label keeps [`LABEL_MIN`].
	natural:  f32,
}

/// The width (px) `s` takes as a fact.
#[expect(clippy::cast_precision_loss, reason = "a small cell count")]
fn fact_px(s: &str) -> f32 {
	stencil_textbuf::segment::width(s) as f32 * FACT_CH + 4.0
}

/// Sets each `text` column's [`Column::natural`] width from `items`' values.
fn measure_columns(columns: &mut [Column], items: &HashMap<String, Item>) {
	for col in columns {
		col.natural = col.width;
		if col.fmt != Fmt::Text {
			continue;
		}
		let widest = items
			.values()
			.filter_map(|item| match item.fact(&col.id) {
				Some(Fact::Text(spans)) => Some(fact_px(&text::plain(spans))),
				_ => None,
			})
			.fold(fact_px(&col.head), f32::max);
		col.natural = widest.min(TEXT_MAX).max(col.width);
	}
}

/// The width (px) of each column in a list `list_w` wide and the columns to
/// hide (bit per index): `text` columns grow toward their natural width
/// while the label keeps `label` px, sharing what room there is, and the
/// lowest-priority columns hide while even their base widths leave it less.
fn fit_columns(columns: &[Column], list_w: f32, label: f32) -> (Vec<f32>, u32) {
	let mut order: Vec<usize> = (0..columns.len()).collect();
	order.sort_by(|&a, &b| columns[a].priority.total_cmp(&columns[b].priority));
	let mut order = order.into_iter();
	let room = list_w - label;
	let mut hidden = 0_u32;
	loop {
		let shown = columns
			.iter()
			.enumerate()
			.filter(|(i, _)| hidden & (1 << i) == 0)
			.map(|(_, c)| c);
		let (base, natural) =
			shown.fold((0.0, 0.0), |(b, n), c| (b + c.width + FACT_GAP, n + c.natural + FACT_GAP));
		if list_w <= 0.0 || natural <= room {
			return (columns.iter().map(|c| c.natural).collect(), hidden);
		}
		if base <= room {
			let share = (room - base) / (natural - base);
			let widths = columns
				.iter()
				.map(|c| c.width + (c.natural - c.width) * share)
				.collect();
			return (widths, hidden);
		}
		match order.next() {
			Some(i) => hidden |= 1 << i,
			None => return (columns.iter().map(|c| c.width).collect(), hidden),
		}
	}
}

/// The room (the rows' CSS px) row `row` of a list `list_w` layout px wide
/// at rows' zoom `kz` asks [`fit_columns`] to keep beside its fact columns
/// so its label and every tag show whole; `None` for a row without tags.
/// The tags' strip gives way to the label by dropping whole tags (see
/// `.pk-tags`), so without this room a row with a longer label loses the
/// model chip its neighbours show.
fn line_need<A: 'static>(ui: &Ui<A>, row: NodeId, list_w: f32, kz: f32) -> Option<f32> {
	let parts = ui.children(row);
	let txt = parts.iter().copied().find(|&c| ui.has_class(c, "pk-txt"))?;
	let l1 = ui
		.children(txt)
		.first()
		.copied()
		.filter(|&c| ui.has_class(c, "pk-l1"))?;
	let tags = ui
		.children(l1)
		.iter()
		.copied()
		.find(|&c| ui.has_class(c, "pk-tags"))?;
	let kids = ui.children(tags);
	let &first = kids.first()?;
	// The gap between tags: as laid out between two on one line, else as
	// the sheet gives it (scaled like the layout).
	let gap = kids
		.array_windows()
		.find_map(|&[a, b]| {
			let ([ax, ay], [bx, by]) = (ui.offset_in(a, tags), ui.offset_in(b, tags));
			((ay - by).abs() < 0.5).then(|| bx - ax - ui.box_size(a).w)
		})
		.unwrap_or_else(|| ui.node(tags).style().computed.px(P::ColumnGap, 0.0) * kz);
	// The first tag's lead (the strip's zero-width `::before` and the gap
	// after it) when it still sits on the shown line.
	let [lead, top] = ui.offset_in(first, tags);
	let lead = if top < 0.5 { lead } else { 0.0 };
	#[expect(clippy::cast_precision_loss, reason = "a handful of tags")]
	let strip =
		lead + kids.iter().map(|&k| ui.box_size(k).w).sum::<f32>() + gap * (kids.len() - 1) as f32;
	// The label and what parts it from the strip, as laid out now.
	let line = ui.offset_in(tags, l1)[0] + strip;
	let facts = parts
		.iter()
		.copied()
		.find(|&c| ui.has_class(c, "pk-facts"))
		.map_or(0.0, |f| ui.box_size(f).w);
	// What the row takes besides its text and facts (padding, lead, gaps),
	// less the gap `fit_columns` counts after the last column.
	let chrome = list_w - ui.box_size(txt).w - facts;
	Some((chrome + line) / kz - FACT_GAP)
}

/// A fact value.
#[derive(Clone, Debug, PartialEq)]
enum Fact {
	Text(Vec<Span>),
	Num(f64),
}

/// A role-style chip after the label.
#[derive(Clone, Debug, PartialEq)]
struct Chip {
	text: String,
	on:   bool,
	auto: bool,
	dot:  Option<String>,
}

/// One `TspPickerItem`.
#[derive(Clone, Debug, Default, PartialEq)]
struct Item {
	label:    Vec<Span>,
	detail:   Vec<Span>,
	icon:     Option<Icon>,
	mark:     Option<Mark>,
	dot:      Option<String>,
	mono:     bool,
	facts:    Vec<(String, Fact)>,
	badges:   Vec<(String, Option<String>, Option<String>)>,
	chips:    Vec<Chip>,
	tone:     Option<String>,
	disabled: Option<String>,
	hits:     Vec<(usize, usize)>,
	node:     Option<String>,
	depth:    usize,
	open:     Option<bool>,
	title:    Option<String>,
	/// Document time (ms) it arrived: its running `elapsed` facts count on
	/// from there.
	at:       f64,
}

/// A known tone name, if `v` is one.
fn tone(v: Option<&Value>) -> Option<String> {
	v.and_then(Value::as_str)
		.filter(|t| crate::tokens::TONES.contains(t))
		.map(str::to_owned)
}

/// `disabled`: `true` or a reason; `Some("")` for a bare `true`.
pub(crate) fn disabled(v: Option<&Value>) -> Option<String> {
	match v? {
		Value::Bool(true) => Some(String::new()),
		Value::String(s) => Some(s.clone()),
		_ => None,
	}
}

/// `[from, to)` pairs of a `hits` array.
fn ranges(v: Option<&Value>) -> Vec<(usize, usize)> {
	let Some(arr) = v.and_then(Value::as_array) else {
		return Vec::new();
	};
	arr.iter()
		.filter_map(|r| {
			let r = r.as_array()?;
			#[expect(
				clippy::cast_possible_truncation,
				clippy::cast_sign_loss,
				reason = "UTF-16 offsets"
			)]
			let at = |i: usize| {
				r.get(i)
					.and_then(Value::as_f64)
					.filter(|v| *v >= 0.0)
					.map(|v| v as usize)
			};
			Some((at(0)?, at(1)?))
		})
		.collect()
}

/// A `{text, seed?, icon?}` mark: a provider's or person's avatar.
#[derive(Clone, Debug, PartialEq)]
struct Mark {
	/// Initials: its first two non-space chars.
	text: String,
	/// Picks the initials' gradient (default `text`).
	seed: String,
	/// Drawn instead of the initials (a provider's logo) when Tern has it.
	icon: Option<Icon>,
}

/// The mark `v` describes, if it has a `text`.
fn mark(v: Option<&Value>) -> Option<Mark> {
	let o = Props(v?.as_object()?);
	let text = o.str("text")?.to_owned();
	let seed = o.str("seed").map_or_else(|| text.clone(), str::to_owned);
	let icon = o.str("icon").and_then(icons::named);
	Some(Mark { text, seed, icon })
}

impl Item {
	/// Reads item `v`, arriving at document time `at` (ms).
	fn read(v: &Value, at: f64) -> Option<(String, Self)> {
		let o = v.as_object()?;
		let p = Props(o);
		let id = p.str("id")?.to_owned();
		let icon = p
			.str("icon")
			.and_then(icons::named)
			.or_else(|| p.str("role").and_then(icons::for_role));
		let facts = p.obj("facts").map_or_default(|f| {
			f.0.iter()
				.map(|(k, v)| {
					(
						k.clone(),
						v.as_f64()
							.map_or_else(|| Fact::Text(Span::parse(v)), Fact::Num),
					)
				})
				.collect()
		});
		let badges = p
			.arr("badges")
			.iter()
			.filter_map(|b| {
				let b = Props(b.as_object()?);
				Some((
					b.str("text")?.to_owned(),
					tone(b.get("tone")),
					b.str("title").map(str::to_owned),
				))
			})
			.collect();
		let chips = p
			.arr("chips")
			.iter()
			.filter_map(|c| {
				let c = Props(c.as_object()?);
				Some(Chip {
					text: c.str("text")?.to_owned(),
					on:   c.flag("on"),
					auto: c.flag("auto"),
					dot:  c.str("dot").map(str::to_owned),
				})
			})
			.collect();
		Some((id, Self {
			label: p.text("label"),
			detail: p.text("detail"),
			icon,
			mark: mark(p.get("mark")),
			dot: tone(p.get("dot")),
			mono: p.flag("mono"),
			facts,
			badges,
			chips,
			tone: p.tone().map(str::to_owned),
			disabled: disabled(p.get("disabled")),
			hits: ranges(p.get("hits")),
			node: p.str("node").map(str::to_owned),
			depth: p.count("depth").unwrap_or(0),
			open: p.bool("open"),
			title: p.str("title").map(str::to_owned),
			at,
		}))
	}

	fn fact(&self, col: &str) -> Option<&Fact> {
		self.facts.iter().find(|(k, _)| k == col).map(|(_, v)| v)
	}
}

/// One shown row: an item or a group header.
#[derive(Clone, Debug, PartialEq)]
enum Entry {
	Group { label: Vec<Span>, count: Option<u64> },
	Item(String),
}

// ---------------------------------------------------------------- state

/// The sheet's fixed elements.
#[derive(Clone, Copy, Debug)]
struct Dom {
	dim:      NodeId,
	sheet:    NodeId,
	icon:     NodeId,
	title:    NodeId,
	scopebtn: NodeId,
	search:   NodeId,
	count:    NodeId,
	/// The head's icon actions (`head: true`), before `esc`.
	hacts:    NodeId,
	esc:      NodeId,
	scopes:   NodeId,
	tabs:     NodeId,
	colhead:  NodeId,
	list:     NodeId,
	sticky:   NodeId,
	scroll:   NodeId,
	/// The virtual container of the rows.
	rows:     NodeId,
	selbar:   NodeId,
	confirm:  NodeId,
	state:    NodeId,
	pv:       NodeId,
	pv_empty: NodeId,
	pv_slot:  NodeId,
	strip:    NodeId,
	bar:      NodeId,
}

/// A mounted row element.
struct DrawnRow {
	el:    NodeId,
	/// The generation drawn; `None` until drawn.
	drawn: Option<u64>,
	sel:   bool,
	/// Fact columns (bit per index) whose running `elapsed` timer ticks in
	/// `State::timers` ([`timer_key`]).
	timed: u8,
}

/// Mounted `elapsed` timers (`State::timers`).
type Timers = HashMap<String, (NodeId, Timer)>;

/// The `State::timers` key of the `elapsed` fact in column `col` of the
/// row of entry `entry` of picker `id`.
fn timer_key(id: &str, entry: usize, col: usize) -> String {
	format!("{id}\u{1f}pk{entry}.{col}")
}

/// Stops the timers of entry `entry`'s row columns in `timed`.
fn stop_timers(timers: &mut Timers, id: &str, entry: usize, timed: u8) {
	for col in (0..MAX_COLUMNS).filter(|&c| timed & (1 << c) != 0) {
		timers.remove(&timer_key(id, entry, col));
	}
}

/// How tall entries run: the desktop's, snug (`density: "snug"`), or a
/// phone's touch heights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Density {
	Regular,
	Snug,
	Touch,
}

impl Density {
	/// A group header's height (px).
	const fn group_h(self) -> f32 {
		match self {
			Self::Regular => GROUP_H,
			Self::Snug => GROUP_H_SNUG,
			Self::Touch => GROUP_H_PHONE,
		}
	}
}

/// The height of entry `e` (the region's CSS px, which its zoom
/// multiplies) at `density`.
fn entry_h(layout: Layout, items: &HashMap<String, Item>, e: &Entry, density: Density) -> f32 {
	match e {
		Entry::Group { .. } => density.group_h(),
		Entry::Item(id) => layout.row_h(items.get(id), density),
	}
}

/// The virtual-container key of entry `e` at index `i`: an item by its id,
/// a group header by its place.
fn entry_key(e: &Entry, i: usize) -> u64 {
	let mut h = stencil_hash::hasher();
	match e {
		Entry::Item(id) => (0u8, id).hash(&mut h),
		Entry::Group { .. } => (1u8, i).hash(&mut h),
	}
	h.finish()
}

/// Draws the program's non-empty query `q` into search field `search`:
/// the caret where omp's field has it (`cursor`, a UTF-16 offset; else at
/// the end), or, selected whole (`all`), the query as one selection
/// (`span.q.sel`) and no caret.
fn draw_query<A: 'static>(
	ui: &mut Ui<A>,
	search: NodeId,
	q: &str,
	cursor: Option<usize>,
	all: bool,
) {
	if all {
		let sel = text_el(ui, search, "q", q);
		ui.add_class(sel, "sel");
		return;
	}
	let at = cursor.map_or(q.len(), |c| editor::utf16_to_byte(q, c));
	let (before, after) = q.split_at(at);
	if !before.is_empty() {
		text_el(ui, search, "q", before);
	}
	el(ui, search, Tag::Span, "caret");
	if !after.is_empty() {
		text_el(ui, search, "q", after);
	}
}

/// The program's query in picker `m`, when it has a non-empty one: what
/// select all (⌘A, Ctrl+A) takes ([`select_all`]).
pub fn query(m: &Mounted) -> Option<&str> {
	m.get::<PickerState>()
		.and_then(|ps| ps.query.as_ref())
		.map(|(q, _)| q.as_str())
		.filter(|q| !q.is_empty())
}

/// Whether picker `m`'s query is selected whole ([`select_all`]).
pub fn selected(m: &Mounted) -> bool {
	m.get::<PickerState>().is_some_and(|ps| ps.all)
}

/// Selects (`all`) or deselects picker `m`'s whole query and redraws its
/// search field; false when it has no query to select or nothing changed.
/// The program keeps the query: the host turns what replaces the
/// selection into its `clear` action ([`crate::View::edit`]).
pub fn select_all<A: 'static>(ui: &mut Ui<A>, m: &mut Mounted, all: bool) -> bool {
	if m.get::<PickerState>().is_none() {
		return false;
	}
	let ps = m.state::<PickerState>();
	let (Some(dom), Some((q, cursor))) = (ps.dom, ps.query.as_ref()) else {
		return false;
	};
	if ps.all == all || q.is_empty() {
		return false;
	}
	ps.all = all;
	ui.clear_children(dom.search);
	draw_query(ui, dom.search, q, *cursor, all);
	true
}

/// A drawn picker.
#[derive(Default)]
struct PickerState {
	/// The node's id, which keys its rows' timers.
	id:           String,
	dom:          Option<Dom>,
	/// Last drawn value of each prop group (skip rebuilds when equal).
	drawn:        HashMap<&'static str, Value>,
	items:        HashMap<String, Item>,
	entries:      Vec<Entry>,
	hits:         HashMap<String, Vec<(usize, usize)>>,
	columns:      Vec<Column>,
	/// Some column has a head label.
	heads:        bool,
	/// The search sits in the list's top row with the column heads
	/// (`search: "list"`): no head row.
	inline:       bool,
	/// Rows run snug (`density: "snug"`).
	snug:         bool,
	/// The search and head actions sit where `inline` puts them.
	homed:        bool,
	layout:       Layout,
	selected:     Option<String>,
	/// The row clicked last (a second click activates before the program
	/// answers with `selected`).
	clicked:      Option<String>,
	current:      HashSet<String>,
	confirm:      bool,
	generation:   u64,
	/// The row set changed: rows drawn this generation stagger in.
	arrive:       bool,
	/// The mounted rows, entries `first..first + rows.len()`.
	rows:         Vec<DrawnRow>,
	/// The first mounted entry.
	first:        usize,
	/// The generation the rows were last reported mounted at. The engine
	/// follows mounted rows by key while rows are kept by index, so rows
	/// kept through new entries are reported again.
	mounted:      u64,
	/// Rows have shown since the list was last empty (later rows do not
	/// replay their meters growing in).
	shown:        bool,
	/// Scroll the selection into view on the next fit.
	reveal:       bool,
	/// Scroll the active scope into view in its column on the next fit
	/// that shows the column.
	reveal_scope: bool,
	/// Scroll the active tab into view in its (redrawn) chip row on the
	/// next fit that shows the row.
	reveal_tab:   bool,
	/// The preview section last scrolled into view as the keys' focus.
	pv_focus:     Option<NodeId>,
	/// Scopes for the narrow head menu: `(id, label)`.
	scopes:       Vec<(String, String)>,
	/// Hidden fact columns (bit per column index).
	hidden:       u32,
	/// Fact column widths drawn (`--pk-w<i>` on the sheet).
	fact_w:       Vec<f32>,
	/// Room (the rows' CSS px) each item's label line asked of the fact
	/// columns when its row was last mounted ([`line_need`]): the label
	/// keeps the most of them (up to [`LABEL_MAX`]), so the lowest-priority
	/// columns hide before a longer label pushes its row's tags out. Rows
	/// scrolled away keep theirs: columns do not come and go with the scroll.
	lines:        HashMap<String, f32>,
	/// Width classes drawn: (narrow, preview below, preview hidden).
	widths:       (bool, bool, bool),
	/// The side preview was asked for.
	pv_side:      bool,
	/// How far the action bar is folded to fit.
	fold:         Fold,
	/// Width (px) the bar's buttons took at each fold level they overflowed
	/// ([`Fold::None`], [`Fold::Esc`]): it unfolds once that much is back.
	fold_need:    [f32; 2],
	/// An md sheet's height for its rows (`--pk-fit`, the region's CSS px);
	/// 0 until the first fit.
	fit_h:        f32,
	/// A query is narrowing the rows: the sheet keeps the height it had.
	filtering:    bool,
	/// The scope or tab moved since the sheet opened: like a query, a
	/// smaller set of rows keeps the sheet's height.
	rescoped:     bool,
	/// The program's query and caret (UTF-16) as drawn, while the picker
	/// has a search.
	query:        Option<(String, Option<usize>)>,
	/// The query is selected whole ([`select_all`]): typing replaces it,
	/// ⌫ clears it. A new query or caret ends it.
	all:          bool,
	/// The phone sheet's parts and state; `None` off a phone.
	phone:        Option<picker_phone::Phone>,
	/// The level slider docked above the action bar, once mounted.
	level:        Option<picker_level::Level>,
	/// The sheet rises from the composer (`anchor: "composer"`, off a
	/// phone).
	at_composer:  bool,
	/// Where the fit last put a sheet anchored to the composer.
	placed:       Option<Rise>,
}

/// How far a bar too narrow for its buttons is folded, in order: the
/// escape action leaves the bar for the head's esc keycap, then secondary
/// actions drop their keycaps (the primary keeps its own).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Fold {
	#[default]
	None,
	Esc,
	Keys,
}

impl Fold {
	/// Sets the root's `fold-esc`/`fold-keys` classes for this level.
	fn apply<A: 'static>(self, ui: &mut Ui<A>, root: NodeId) {
		ui.toggle_class(root, "fold-esc", self >= Self::Esc);
		ui.toggle_class(root, "fold-keys", self >= Self::Keys);
	}

	const fn tighter(self) -> Option<Self> {
		match self {
			Self::None => Some(Self::Esc),
			Self::Esc => Some(Self::Keys),
			Self::Keys => None,
		}
	}

	const fn looser(self) -> Option<Self> {
		match self {
			Self::None => None,
			Self::Esc => Some(Self::None),
			Self::Keys => Some(Self::Esc),
		}
	}
}

/// Width (layout px) the action bar's buttons take: the last one's right
/// edge plus the bar's end padding. While they fit, the fill stretches and
/// this is the bar's own width.
fn bar_need<A: 'static>(ui: &Ui<A>, bar: NodeId) -> f32 {
	let Some(&last) = ui.children(bar).last() else {
		return 0.0;
	};
	ui.offset_in(last, bar)[0] + ui.box_size(last).w + ui.node(bar).layout().padding[1]
}

impl PickerState {
	/// Index of the selected entry.
	fn selected_index(&self) -> Option<usize> {
		let sel = self.selected.as_deref()?;
		self
			.entries
			.iter()
			.position(|e| matches!(e, Entry::Item(id) if id == sel))
	}

	/// The scroller's scroll offset in the rows container's space (layout
	/// px).
	fn rows_scroll<A: 'static>(ui: &Ui<A>, dom: Dom) -> f32 {
		ui.node(dom.scroll).scroll[1] - ui.offset_in(dom.rows, dom.scroll)[1]
	}

	/// Whether the selected row overlaps the scroller's visible part.
	/// `zoom` is the region's ([`State::zoom`]).
	fn selection_in_view<A: 'static>(&self, ui: &Ui<A>, zoom: f32) -> bool {
		let (Some(dom), Some(i)) = (self.dom, self.selected_index()) else {
			return false;
		};
		let top = Self::rows_scroll(ui, dom);
		let h = ui.client_size(dom.scroll).h;
		let y = ui.item_top(dom.rows, i);
		y + self.entry_h(i) * zoom > top && y < top + h
	}

	/// Entry `i`'s height (the region's CSS px).
	fn entry_h(&self, i: usize) -> f32 {
		self
			.entries
			.get(i)
			.map_or_default(|e| entry_h(self.layout, &self.items, e, self.density()))
	}

	/// The rows' zoom: the region's `zoom`, times [`SNUG_SCALE`] when snug.
	fn kz(&self, zoom: f32) -> f32 {
		if self.snug { zoom * SNUG_SCALE } else { zoom }
	}

	/// Measures the mounted rows' label lines into [`Self::lines`] for a
	/// list `list_w` layout px wide at rows' zoom `kz`, and returns the room
	/// the label keeps ([`fit_columns`]'s `label`).
	fn label_room<A: 'static>(&mut self, ui: &Ui<A>, list_w: f32, kz: f32) -> f32 {
		for (k, row) in self.rows.iter().enumerate() {
			let Some(Entry::Item(id)) = self.entries.get(self.first + k) else {
				continue;
			};
			// A row not yet redrawn still shows another item's tags.
			if row.drawn != Some(self.generation) {
				continue;
			}
			let Some(need) = line_need(ui, row.el, list_w, kz) else {
				self.lines.remove(id);
				continue;
			};
			if let Some(kept) = self.lines.get_mut(id) {
				*kept = need;
			} else {
				self.lines.insert(id.clone(), need);
			}
		}
		self
			.lines
			.values()
			.fold(LABEL_MIN, |room, &need| room.max(need.min(LABEL_MAX)))
	}

	/// How tall the entries run: touch on a phone, else as `density` asks.
	const fn density(&self) -> Density {
		if self.phone.is_some() {
			Density::Touch
		} else if self.snug {
			Density::Snug
		} else {
			Density::Regular
		}
	}

	/// Gives the rows container the entries as keyed items at their heights.
	/// `zoom` is the region's ([`State::zoom`]).
	fn sync_entries<A: 'static>(&self, ui: &mut Ui<A>, zoom: f32) {
		let Some(dom) = self.dom else { return };
		let density = self.density();
		let heights: Vec<f32> = self
			.entries
			.iter()
			.map(|e| entry_h(self.layout, &self.items, e, density) * zoom)
			.collect();
		ui.sync_items(
			dom.rows,
			self
				.entries
				.iter()
				.zip(&heights)
				.enumerate()
				.map(|(i, (e, h))| (entry_key(e, i), u64::from(h.to_bits()))),
			|i, _| heights[i],
		);
	}

	/// Mounts the rows the rows container wants (as of the last layout), in
	/// order, their running `elapsed` facts ticking in `timers` from document
	/// time `now`, and draws the sticky group; true when the DOM changed.
	fn fill<A: 'static>(&mut self, ui: &mut Ui<A>, timers: &mut Timers, now: f64) -> bool {
		let Some(dom) = self.dom else { return false };
		let wanted = ui.wanted_items(dom.rows);
		let mut changed =
			wanted != (self.first..self.first + self.rows.len()) || self.mounted != self.generation;
		if changed {
			let start = self.first;
			let mut old: Vec<Option<DrawnRow>> = self.rows.drain(..).map(Some).collect();
			for i in wanted.clone() {
				let kept = i
					.checked_sub(start)
					.and_then(|k| old.get_mut(k))
					.and_then(Option::take);
				let row = kept.unwrap_or_else(|| {
					let el = ui.create(Tag::Div);
					ui.add_class(el, "pk-row");
					DrawnRow { el, drawn: None, sel: false, timed: 0 }
				});
				// Appending in entry order keeps the DOM order the item order.
				ui.append(dom.rows, row.el);
				self.rows.push(row);
			}
			for (k, row) in old.into_iter().enumerate() {
				if let Some(row) = row {
					stop_timers(timers, &self.id, start + k, row.timed);
					ui.remove(row.el);
				}
			}
			self.first = wanted.start;
			self.mounted = self.generation;
			let els: Vec<NodeId> = self.rows.iter().map(|r| r.el).collect();
			ui.set_mounted_items(dom.rows, wanted.start, &els);
		}
		// Rows mounting once the list already showed (a scroll, an update)
		// must not replay the fill growing from zero.
		let fresh = !self.shown;
		let density = self.density();
		let columns = &self.columns;
		for (k, row) in self.rows.iter_mut().enumerate() {
			let i = self.first + k;
			let Some(entry) = self.entries.get(i) else {
				continue;
			};
			if row.drawn != Some(self.generation) {
				ui.style(row.el)
					.set(P::Height, entry_h(self.layout, &self.items, entry, density));
				let stagger = self
					.arrive
					.then(|| i.saturating_sub(self.first))
					.filter(|&d| d < STAGGER_MAX);
				stop_timers(timers, &self.id, i, std::mem::take(&mut row.timed));
				let ticking = draw_entry(ui, row.el, entry, &Ctx {
					layout: self.layout,
					items: &self.items,
					hits: &self.hits,
					columns,
					heads: (i == 0 && self.heads && !self.inline).then_some(columns.as_slice()),
					current: &self.current,
					stagger,
					generation: self.generation,
					fresh,
					now,
				});
				for (col, el, timer) in ticking {
					row.timed |= 1 << col;
					timers.insert(timer_key(&self.id, i, col), (el, timer));
				}
				if let Some(ph) = &self.phone {
					let item = match entry {
						Entry::Item(id) => Some(id.as_str()),
						Entry::Group { .. } => None,
					};
					let rows = matches!(self.layout, Layout::Rows | Layout::Tree);
					picker_phone::row(ui, row.el, item, rows, ph);
				}
				row.drawn = Some(self.generation);
				row.sel = false;
				changed = true;
			}
			let sel =
				matches!(entry, Entry::Item(id) if self.selected.as_deref() == Some(id.as_str()));
			if sel != row.sel {
				row.sel = sel;
				ui.toggle_class(row.el, "sel", sel);
				ui.set_attr(row.el, "aria-selected", if sel { "true" } else { "false" });
				changed = true;
			}
		}
		self.shown = !self.entries.is_empty() && (self.shown || !self.rows.is_empty());
		self.sticky(ui);
		changed
	}

	/// Shows the group of the first visible row stuck to the top while its
	/// header is scrolled away.
	fn sticky<A: 'static>(&self, ui: &mut Ui<A>) {
		let Some(dom) = self.dom else { return };
		if self.entries.is_empty() {
			ui.add_class(dom.sticky, "sf-hidden");
			return;
		}
		let top = Self::rows_scroll(ui, dom);
		let first = ui.item_at(dom.rows, top.max(0.0)).unwrap_or(0);
		let group = self.entries[..=first.min(self.entries.len() - 1)]
			.iter()
			.enumerate()
			.rev()
			.find_map(|(g, e)| match e {
				Entry::Group { label, count } => Some((g, label, *count)),
				Entry::Item(_) => None,
			})
			.filter(|(g, ..)| ui.item_top(dom.rows, *g) < top);
		match group {
			Some((_, label, count)) => {
				let heads = (self.heads && !self.inline).then_some(self.columns.as_slice());
				draw_group(ui, dom.sticky, label, count, heads);
				ui.remove_class(dom.sticky, "sf-hidden");
			},
			None => ui.add_class(dom.sticky, "sf-hidden"),
		}
	}
}

/// What drawing a row needs.
struct Ctx<'a> {
	layout:     Layout,
	items:      &'a HashMap<String, Item>,
	hits:       &'a HashMap<String, Vec<(usize, usize)>>,
	columns:    &'a [Column],
	/// The column heads a group header carries (the first one; the sticky
	/// copy always does).
	heads:      Option<&'a [Column]>,
	current:    &'a HashSet<String>,
	stagger:    Option<usize>,
	generation: u64,
	/// The row was hidden until now: its meters grow in.
	fresh:      bool,
	/// Document time (ms) of the draw.
	now:        f64,
}

// ---------------------------------------------------------------- helpers

/// Creates `tag.class` under `parent`.
fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let e = ui.create(tag);
	if !class.is_empty() {
		for c in class.split(' ') {
			ui.add_class(e, c);
		}
	}
	ui.append(parent, e);
	e
}

/// A `span.class` with `text`.
fn text_el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str, t: &str) -> NodeId {
	let e = el(ui, parent, Tag::Span, class);
	ui.append_text(e, t);
	e
}

fn set_attr_opt<A: 'static>(ui: &mut Ui<A>, e: NodeId, name: &str, value: Option<&str>) {
	match value {
		Some(v) => ui.set_attr(e, name, v.to_owned()),
		None => ui.remove_attr(e, name),
	}
}

/// Keycaps for `keys` (`["alt","enter"]` → `⌥ ⏎`) inside `parent`.
fn keycaps<A: 'static>(ui: &mut Ui<A>, parent: NodeId, keys: &[String]) {
	if keys.is_empty() {
		return;
	}
	let wrap = el(ui, parent, Tag::Span, "kbds");
	ui.set_attr(wrap, "aria-hidden", "true");
	let names: Vec<&str> = keys.iter().map(String::as_str).collect();
	stencil_kit::Kbds::default()
		.named_keys(&names)
		.mount_into(ui, wrap);
}

/// Keycaps as tooltip text (`⌥⏎`).
pub(crate) fn keys_title(keys: &[String]) -> String {
	keys.iter().map(|k| stencil_kit::keycap(k)).collect()
}

/// `n` with thousands separators (`1,604`).
fn thousands(n: u64) -> String {
	let s = n.to_string();
	let mut out = String::with_capacity(s.len() + s.len() / 3);
	for (i, c) in s.chars().enumerate() {
		if i > 0 && (s.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// A compact number (`272k`, `1.6M`, `96`).
pub(super) fn compact(n: f64) -> String {
	let (v, unit) = if n.abs() >= 1e9 {
		(n / 1e9, "B")
	} else if n.abs() >= 1e6 {
		(n / 1e6, "M")
	} else if n.abs() >= 1e3 {
		(n / 1e3, "k")
	} else {
		(n, "")
	};
	let s = if v.abs() >= 100.0 || v.fract().abs() < 0.05 {
		format!("{v:.0}")
	} else {
		format!("{v:.1}")
	};
	format!("{s}{unit}")
}

/// UTF-16 `[from, to)` ranges as char ranges of `s`.
fn utf16_to_chars(s: &str, hits: &[(usize, usize)]) -> Vec<Range<usize>> {
	if hits.is_empty() {
		return Vec::new();
	}
	let mut starts = Vec::with_capacity(s.len());
	let mut u = 0;
	for c in s.chars() {
		starts.push(u);
		u += c.len_utf16();
	}
	let mut out: Vec<Range<usize>> = Vec::new();
	for &(a, b) in hits {
		let from = starts.partition_point(|&x| x < a);
		let to = starts.partition_point(|&x| x < b);
		if from < to {
			match out.last_mut() {
				Some(r) if r.end >= from => r.end = r.end.max(to),
				_ => out.push(from..to),
			}
		}
	}
	out
}

/// The path rule for a plain `mono` label: `(dir, name)`, split after the
/// last `/`. The directory draws dim and truncates before the name does.
fn path_split(item: &Item) -> Option<(&str, &str)> {
	if !item.mono {
		return None;
	}
	let [only] = item.label.as_slice() else {
		return None;
	};
	if !only.s.is_empty() {
		return None;
	}
	let at = only.t.rfind('/')?;
	Some(only.t.split_at(at + 1))
}

/// The part of char ranges `marks` inside `win`, relative to its start.
fn marks_in(marks: &[Range<usize>], win: Range<usize>) -> Vec<Range<usize>> {
	marks
		.iter()
		.filter_map(|r| {
			let (from, to) = (r.start.max(win.start), r.end.min(win.end));
			(from < to).then(|| from - win.start..to - win.start)
		})
		.collect()
}

/// A plain span (no token, effect or link).
fn plain(t: &str) -> Span {
	Span {
		t:    t.to_owned(),
		s:    String::new(),
		fx:   String::new(),
		href: None,
		cite: Vec::new(),
	}
}

/// Draws `spans` into `parent`, the char `marks` wrapped in `mark.sf-mark`.
fn draw_marked<A: 'static>(ui: &mut Ui<A>, parent: NodeId, spans: &[Span], marks: &[Range<usize>]) {
	if marks.is_empty() {
		text::append(ui, parent, spans);
		return;
	}
	for (marked, run) in list::split_marks(spans, marks) {
		if marked {
			let m = el(ui, parent, Tag::Mark, "sf-mark");
			text::append(ui, m, &run);
		} else {
			text::append(ui, parent, &run);
		}
	}
}

/// An 18px mark: its icon (`.logo`), else its initials on the avatar gradient
/// of its seed.
fn draw_mark<A: 'static>(ui: &mut Ui<A>, parent: NodeId, mark: &Mark) {
	let m = el(ui, parent, Tag::Span, "pk-mark");
	ui.set_attr(m, "aria-hidden", "true");
	fill_mark(ui, m, &mark.text, &mark.seed, mark.icon);
}

/// Fills mark element `m` (the picker's `.pk-mark`, an `avatar`): `icon`
/// (class `logo`), else the initials of `text` on the avatar gradient of
/// `seed`.
pub(crate) fn fill_mark<A: 'static>(
	ui: &mut Ui<A>,
	m: NodeId,
	text: &str,
	seed: &str,
	icon: Option<Icon>,
) {
	if let Some(icon) = icon {
		ui.add_class(m, "logo");
		chips::append_icon(ui, m, icon);
		return;
	}
	ui.style(m)
		.text(P::Background, &stencil_kit::avatar_background(seed));
	ui.append_text(m, &mark_initials(text));
}

/// A mark's initials: the first two non-space chars of `text`.
pub(crate) fn mark_initials(text: &str) -> String {
	text
		.chars()
		.filter(|c| !c.is_whitespace())
		.take(2)
		.collect()
}

/// A group header's content: the label, its count, and the column heads
/// right-aligned over their columns when given.
fn draw_group<A: 'static>(
	ui: &mut Ui<A>,
	e: NodeId,
	label: &[Span],
	count: Option<u64>,
	heads: Option<&[Column]>,
) {
	ui.clear_children(e);
	let l = el(ui, e, Tag::Span, "pk-gl");
	text::append(ui, l, label);
	if let Some(n) = count {
		text_el(ui, l, "pk-gc", &thousands(n));
	}
	if let Some(columns) = heads {
		draw_heads(ui, e, columns);
	}
}

/// Column head labels in their fact slots, then the current-mark slot, so
/// they line up with the rows' facts.
fn draw_heads<A: 'static>(ui: &mut Ui<A>, parent: NodeId, columns: &[Column]) {
	let facts = el(ui, parent, Tag::Span, "pk-facts");
	ui.set_attr(facts, "aria-hidden", "true");
	for (i, col) in columns.iter().enumerate() {
		let h = text_el(ui, facts, &format!("pk-fact pk-fh c{i} {}", col.fmt.class()), &col.head);
		ui.style(h).text(P::Width, &format!("var(--pk-w{i})"));
	}
	el(ui, parent, Tag::Span, "pk-cur");
}

/// Rebuilds pooled row `e` for `entry`; returns its running `elapsed`
/// facts' `(column, element, timer)` for the view to tick.
fn draw_entry<A: 'static>(
	ui: &mut Ui<A>,
	e: NodeId,
	entry: &Entry,
	cx: &Ctx<'_>,
) -> Vec<(usize, NodeId, Timer)> {
	ui.clear_children(e);
	let parity = cx.generation.is_multiple_of(2);
	ui.toggle_class(e, "arr-a", cx.stagger.is_some() && parity);
	ui.toggle_class(e, "arr-b", cx.stagger.is_some() && !parity);
	if let Some(i) = cx.stagger {
		ui.style(e)
			.set(P::AnimationDelay, Duration::from_millis(i as u64 * 24));
	}
	let item = match entry {
		Entry::Group { label, count } => {
			ui.add_class(e, "grp");
			for c in ["off", "cur", "sel"] {
				ui.remove_class(e, c);
			}
			ui.set_attr(e, "role", "presentation");
			for a in [
				"data-pk",
				"data-v",
				"data-node",
				"data-tone",
				"title",
				"aria-current",
				"aria-selected",
				"aria-disabled",
				"id",
			] {
				ui.remove_attr(e, a);
			}
			draw_group(ui, e, label, *count, cx.heads);
			return Vec::new();
		},
		Entry::Item(id) => {
			ui.remove_class(e, "grp");
			ui.set_attr(e, "role", "option");
			ui.set_attr(e, "data-pk", "row");
			ui.set_attr(e, "data-v", id.clone());
			ui.set_attr(e, "id", format!("pk-{id}"));
			(id, cx.items.get(id))
		},
	};
	let (id, Some(item)) = item else {
		return Vec::new();
	};
	let cur = cx.current.contains(id);
	ui.toggle_class(e, "cur", cur);
	set_attr_opt(ui, e, "aria-current", cur.then_some("true"));
	ui.toggle_class(e, "off", item.disabled.is_some());
	set_attr_opt(ui, e, "aria-disabled", item.disabled.is_some().then_some("true"));
	set_attr_opt(ui, e, "data-tone", item.tone.as_deref());
	set_attr_opt(ui, e, "data-node", item.node.as_deref());
	let title = item
		.disabled
		.as_deref()
		.filter(|r| !r.is_empty())
		.or(item.title.as_deref());
	set_attr_opt(ui, e, "title", title);

	// Tree guides and disclosure.
	if cx.layout == Layout::Tree {
		let guides = el(ui, e, Tag::Span, "pk-guides");
		ui.set_attr(guides, "aria-hidden", "true");
		for _ in 0..item.depth {
			let g = el(ui, guides, Tag::Span, "pk-g");
			ui.toggle_class(g, "on", item.dot.as_deref() == Some("accent"));
		}
		let chev = el(ui, e, Tag::Span, "pk-chev");
		match item.open {
			Some(open) => {
				chips::append_icon(ui, chev, Icon::ChevR);
				ui.toggle_class(chev, "open", open);
			},
			None => ui.add_class(chev, "leaf"),
		}
	}

	// Lead: timeline node, icon, mark or status dot.
	let lead = el(ui, e, Tag::Span, "pk-lead");
	if cx.layout == Layout::Timeline {
		ui.add_class(lead, "pk-tl");
		let n = el(ui, lead, Tag::Span, "pk-node");
		ui.add_class(n, &format!("n-{}", item.node.as_deref().unwrap_or("assistant")));
		if item.node.as_deref() == Some("tool")
			&& let Some(icon) = item.icon
		{
			chips::append_icon(ui, n, icon);
		}
	} else if let Some(mark) = &item.mark {
		draw_mark(ui, lead, mark);
	} else if let Some(icon) = item.icon {
		chips::append_icon(ui, lead, icon);
	} else if let Some(dot) = &item.dot {
		let d = el(ui, lead, Tag::Span, "pk-dot");
		ui.set_attr(d, "data-tone", dot.clone());
	} else {
		ui.add_class(lead, "none");
	}
	if cx.layout != Layout::Timeline
		&& (item.mark.is_some() || item.icon.is_some())
		&& let Some(dot) = &item.dot
		&& cx.layout != Layout::Tree
	{
		let d = el(ui, lead, Tag::Span, "pk-dot corner");
		ui.set_attr(d, "data-tone", dot.clone());
	}

	// Text: label line (badges, chips, inline detail) and the second line.
	let txt = el(ui, e, Tag::Div, "pk-txt");
	let l1 = el(ui, txt, Tag::Div, "pk-l1");
	let label = el(ui, l1, Tag::Span, "pk-label");
	ui.toggle_class(label, "mono", item.mono);
	let hits = cx.hits.get(id).unwrap_or(&item.hits);
	let marks = utf16_to_chars(&text::plain(&item.label), hits);
	match path_split(item) {
		// Middle truncation: `anthro…/claude-opus-4-8` keeps the name.
		Some((dir, name)) => {
			ui.add_class(label, "path");
			let cut = dir.chars().count();
			let d = el(ui, label, Tag::Span, "dir");
			draw_marked(ui, d, &[plain(dir)], &marks_in(&marks, 0..cut));
			let n = el(ui, label, Tag::Span, "name");
			draw_marked(ui, n, &[plain(name)], &marks_in(&marks, cut..usize::MAX));
		},
		None => draw_marked(ui, label, &item.label, &marks),
	}
	// Badges then role chips, in one strip that gives way to the label:
	// tags that don't fit drop out whole (CSS wraps them out of sight).
	let tags =
		(!item.badges.is_empty() || !item.chips.is_empty()).then(|| el(ui, l1, Tag::Span, "pk-tags"));
	if let Some(tags) = tags {
		for (i, (text, tone, title)) in item.badges.iter().enumerate() {
			if i >= 3 {
				break;
			}
			let b = text_el(ui, tags, "pk-badge", text);
			set_attr_opt(ui, b, "data-tone", tone.as_deref());
			set_attr_opt(ui, b, "title", title.as_deref());
		}
		if item.badges.len() > 3 {
			let rest: Vec<&str> = item.badges[3..].iter().map(|(t, ..)| t.as_str()).collect();
			let more = text_el(ui, tags, "pk-badge more", &format!("+{}", rest.len()));
			ui.set_attr(more, "title", rest.join(" · "));
		}
		for chip in &item.chips {
			let c = el(ui, tags, Tag::Span, "pk-chip");
			ui.toggle_class(c, "on", chip.on);
			ui.toggle_class(c, "auto", chip.auto);
			if let Some(dot) = &chip.dot {
				let d = el(ui, c, Tag::I, "pk-cdot");
				ui.style(d).text(
					P::Background,
					&crate::tokens::fill_color(dot).unwrap_or_else(|| "var(--t3)".to_owned()),
				);
			}
			ui.append_text(c, &chip.text);
		}
	}
	if !item.detail.is_empty() {
		let d = if cx.layout == Layout::Cards {
			el(ui, txt, Tag::Div, "pk-detail")
		} else {
			// The text sits in its own span so CSS can drop it whole when
			// too little room is left, never a lone `…`.
			let d = el(ui, l1, Tag::Span, "pk-detail");
			el(ui, d, Tag::Span, "t")
		};
		text::append(ui, d, &item.detail);
	}

	// Facts.
	let mut ticking = Vec::new();
	if !cx.columns.is_empty() {
		let facts = el(ui, e, Tag::Div, "pk-facts");
		for (i, col) in cx.columns.iter().enumerate().take(MAX_COLUMNS) {
			let f = el(ui, facts, Tag::Span, &format!("pk-fact c{i} {}", col.fmt.class()));
			ui.style(f).text(P::Width, &format!("var(--pk-w{i})"));
			match (col.fmt, item.fact(&col.id)) {
				(Fmt::Bar, Some(Fact::Num(v))) => {
					let track = el(ui, f, Tag::Span, "pk-meter");
					let fill = el(ui, track, Tag::I, if cx.fresh { "grow" } else { "" });
					#[expect(clippy::cast_possible_truncation, reason = "a CSS percentage")]
					let pct = (v.clamp(0.0, 1.0) * 100.0) as f32;
					ui.style(fill).set(P::Width, Length::Percent(pct));
					if let Some(t) = &item.title {
						ui.set_attr(f, "title", t.clone());
					}
				},
				// Milliseconds so far, counting on from the item's arrival.
				(Fmt::Elapsed, Some(Fact::Num(v))) => {
					let timer = Timer::new(item.at, v.max(0.0), None, Format::Duration);
					ui.append_text(f, &timer.text(cx.now));
					ui.set_attr(f, "role", "timer");
					ticking.push((i, f, timer));
				},
				(_, Some(Fact::Num(v))) => {
					ui.append_text(f, &compact(*v));
				},
				(_, Some(Fact::Text(spans))) => {
					text::append(ui, f, spans);
					// The whole value, should the column still cut it short.
					ui.set_attr(f, "title", text::plain(spans));
				},
				(_, None) => {},
			}
		}
	}

	// The current item's check (the slot is reserved on every row while
	// some item is current: `.has-cur`).
	let mark = el(ui, e, Tag::Span, "pk-cur");
	if cur {
		chips::append_icon(ui, mark, Icon::Check);
	}
	ticking
}

// ---------------------------------------------------------------- build

/// Builds the sheet's fixed elements inside `root` and attaches the
/// handlers.
fn build<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, root: NodeId) -> Dom {
	let ui = &mut *cx.ui;
	let dim = el(ui, root, Tag::Div, "pk-dim");
	ui.set_attr(dim, "aria-hidden", "true");
	let sheet = el(ui, root, Tag::Div, "pk-sheet");
	ui.set_attr(sheet, "role", "dialog");
	ui.set_attr(sheet, "aria-modal", "true");

	let head = el(ui, sheet, Tag::Div, "pk-head");
	let icon = el(ui, head, Tag::Span, "pk-ic");
	ui.set_attr(icon, "aria-hidden", "true");
	let title = el(ui, head, Tag::Div, "pk-title");
	let scopebtn = el(ui, head, Tag::Button, "pk-scopebtn");
	ui.set_attr(scopebtn, "data-pk", "menu");
	let search = el(ui, head, Tag::Div, "pk-search");
	let count = el(ui, head, Tag::Span, "pk-count");
	let hacts = el(ui, head, Tag::Span, "pk-hacts sf-hidden");
	let esc = el(ui, head, Tag::Button, "pk-esc");
	ui.set_attr(esc, "data-pk", "act");
	ui.set_attr(esc, "aria-label", "Close");
	stencil_ui::Component::<A>::mount(stencil_kit::Kbd::default().key("esc"), ui, esc);

	let body = el(ui, sheet, Tag::Div, "pk-body");
	let scopes = el(ui, body, Tag::Div, "pk-scopes sf-hidden");
	ui.set_attr(scopes, "role", "tablist");
	ui.set_attr(scopes, "aria-orientation", "vertical");
	let center = el(ui, body, Tag::Div, "pk-center");
	let main = el(ui, center, Tag::Div, "pk-main");
	let tabs = el(ui, main, Tag::Div, "pk-tabs sf-hidden");
	ui.set_attr(tabs, "role", "tablist");
	let colhead = el(ui, main, Tag::Div, "pk-colhead sf-hidden");
	ui.set_attr(colhead, "aria-hidden", "true");
	let list = el(ui, main, Tag::Div, "pk-list");
	let sticky = el(ui, list, Tag::Div, "pk-sticky pk-row grp sf-hidden");
	ui.set_attr(sticky, "aria-hidden", "true");
	let scroll = el(ui, list, Tag::Div, "pk-scroll");
	let rows = el(ui, scroll, Tag::Div, "pk-rows");
	ui.set_attr(rows, "role", "listbox");
	let selbar = el(ui, rows, Tag::Div, "pk-selbar sf-hidden");
	ui.set_attr(selbar, "aria-hidden", "true");
	let confirm = el(ui, rows, Tag::Div, "pk-confirm sf-hidden");
	ui.set_attr(confirm, "role", "alertdialog");
	let state = el(ui, main, Tag::Div, "pk-state sf-hidden");
	let pv = el(ui, center, Tag::Div, "pk-pv");
	let pv_empty = text_el(ui, pv, "pk-pv-empty sf-hidden", "Nothing to preview");
	let pv_slot = el(ui, pv, Tag::Div, "pk-pv-slot");

	let strip = el(ui, sheet, Tag::Div, "pk-strip sf-hidden");
	ui.set_attr(strip, "role", "toolbar");
	let bar = el(ui, sheet, Tag::Div, "pk-bar sf-hidden");
	ui.set_attr(bar, "role", "toolbar");

	let pid = node.id().to_owned();
	let id = pid.clone();
	// The engine mounts the rows a scroll reaches (the fit); the sticky
	// group follows every scroll.
	cx.on(scroll, EventKind::Scroll, move |st: &mut State, ui, _e| {
		if let Some(ps) = picker_state(st, &id) {
			ps.sticky(ui);
		}
	});
	let id = pid.clone();
	cx.on(root, EventKind::Click, move |st: &mut State, ui, e: &mut Event| {
		click(st, ui, e, &id, root, dim);
	});
	let id = pid;
	cx.on(rows, EventKind::DblClick, move |st: &mut State, ui, e: &mut Event| {
		let Some((kind, v, off)) = hit(ui, e.target, rows) else {
			return;
		};
		if kind != "row" || off {
			return;
		}
		e.stop();
		// The click before this one already sent `activate`.
		if picker_state(st, &id).is_some_and(|ps| ps.clicked.as_deref() == Some(v.as_str())) {
			return;
		}
		st.event(json!({ "ev": "activate", "id": id, "item": v }));
	});

	Dom {
		dim,
		sheet,
		icon,
		title,
		scopebtn,
		search,
		count,
		hacts,
		esc,
		scopes,
		tabs,
		colhead,
		list,
		sticky,
		scroll,
		rows,
		selbar,
		confirm,
		state,
		pv,
		pv_empty,
		pv_slot,
		strip,
		bar,
	}
}

fn picker_state<'a>(st: &'a mut State, id: &str) -> Option<&'a mut PickerState> {
	st.nodes
		.get_mut(id)?
		.state
		.as_mut()?
		.downcast_mut::<PickerState>()
}

/// The level slider of picker `id`, once mounted.
pub(crate) fn level_of<'a>(st: &'a mut State, id: &str) -> Option<&'a mut picker_level::Level> {
	picker_state(st, id)?.level.as_mut()
}

/// The phone parts of picker `id` and the props it drew; `None` off a
/// phone.
pub(super) fn phone_of<'a>(
	st: &'a mut State,
	id: &str,
) -> Option<(&'a mut picker_phone::Phone, &'a HashMap<&'static str, Value>)> {
	let ps = picker_state(st, id)?;
	Some((ps.phone.as_mut()?, &ps.drawn))
}

/// The `(data-pk, data-v)` of the nearest tagged element from `target` up
/// to (not including) `stop`, and whether it is disabled (`.off`).
fn hit<A: 'static>(ui: &Ui<A>, target: NodeId, stop: NodeId) -> Option<(String, String, bool)> {
	let n = ui
		.inclusive_ancestors(target)
		.take_while(|&n| n != stop)
		.find(|&n| ui.attr(n, "data-pk").is_some())?;
	let get = |name: &str| {
		ui.attr(n, name)
			.and_then(|v| v.text())
			.map_or_default(|v| v.into_owned())
	};
	Some((get("data-pk"), get("data-v"), ui.has_class(n, "off")))
}

/// A click anywhere in the picker.
fn click<A: 'static>(
	st: &mut State,
	ui: &mut Ui<A>,
	e: &mut Event,
	id: &str,
	root: NodeId,
	dim: NodeId,
) {
	if e.target == dim {
		e.stop();
		let close = ui
			.attr(dim, "data-v")
			.and_then(|v| v.text())
			.map_or_else(|| "close".to_owned(), |v| v.into_owned());
		st.event(json!({ "ev": "action", "id": id, "act": close }));
		return;
	}
	let Some((kind, v, off)) = hit(ui, e.target, root) else {
		return;
	};
	e.stop();
	if off && kind != "row" {
		return;
	}
	match kind.as_str() {
		"row" => {
			if picker_phone::tap(st, ui, id, &v, off) {
				return;
			}
			let Some(ps) = picker_state(st, id) else {
				return;
			};
			// A disabled row still selects (the program may offer a way to
			// enable it) but never activates.
			let again = !off
				&& (ps.selected.as_deref() == Some(v.as_str())
					|| ps.clicked.as_deref() == Some(v.as_str()));
			ps.clicked = Some(v.clone());
			let ev = if again { "activate" } else { "select" };
			st.event(json!({ "ev": ev, "id": id, "item": v }));
		},
		"scope" | "tab" | "strip" => {
			picker_phone::chip_tap(st, id);
			st.event(json!({ "ev": "action", "id": id, "act": kind, "value": v }));
		},
		"act" => st.event(json!({ "ev": "action", "id": id, "act": v })),
		"menu" => {
			let Some(ps) = picker_state(st, id) else {
				return;
			};
			let items: Vec<MenuItem> = ps
				.scopes
				.iter()
				.map(|(s, label)| MenuItem::new(format!("scope={s}"), label.clone()))
				.collect();
			let r = ui.rect(e.target);
			st.out
				.push(Output::Menu { node: id.to_owned(), item: None, x: r.x, y: r.y + r.h, items });
		},
		_ => picker_phone::click(st, ui, e, id, &kind, &v),
	}
}

// ---------------------------------------------------------------- render

/// Whether prop `key` differs from what was drawn (and records it).
fn changed(drawn: &mut HashMap<&'static str, Value>, key: &'static str, v: &Value) -> bool {
	if drawn.get(key) == Some(v) {
		return false;
	}
	drawn.insert(key, v.clone());
	true
}

/// Stops the rows' `elapsed` timers as the picker's element goes.
pub fn unmount(st: &mut State, m: &Mounted) {
	let Some(ps) = m.get::<PickerState>() else {
		return;
	};
	for (k, row) in ps.rows.iter().enumerate() {
		stop_timers(&mut st.timers, &ps.id, ps.first + k, row.timed);
	}
	if let Some(ph) = &ps.phone {
		picker_phone::unmount(st, &ps.id, ph);
	}
}

/// Builds or patches a picker.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let root = m.el;
	let dom = if let Some(dom) = m.get::<PickerState>().and_then(|ps| ps.dom) {
		dom
	} else {
		let dom = build(cx, node, root);
		let phone = cx.env.phone.then(|| {
			picker_phone::build(cx, node.id(), picker_phone::Frame {
				root,
				dim: dom.dim,
				sheet: dom.sheet,
				title: dom.title,
				search: dom.search,
				esc: dom.esc,
				bar: dom.bar,
			})
		});
		let level = picker_level::mount(cx, dom.sheet, dom.bar, node.id());
		let ps = m.state::<PickerState>();
		ps.dom = Some(dom);
		ps.phone = phone;
		ps.level = Some(level);
		node.id().clone_into(&mut ps.id);
		dom
	};
	m.slot = Some(dom.pv_slot);
	// Every size the fit reads (the sheet's, bar's and list's widths)
	// follows the node's box: a pane only growing taller changes no
	// region's width. The rows the engine wants mount in every fit pass.
	m.fit = Some(FitWhen { box_size: true, always: true, ..FitWhen::default() });
	cx.st.track_items(dom.rows);
	cx.ui
		.toggle_class(dom.pv_empty, "sf-hidden", !node.children().is_empty());
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let ui = &mut *cx.ui;
	// `title` is the sheet's heading here, not the common tooltip.
	ui.remove_attr(root, "title");
	let ps = m.state::<PickerState>();
	let null = Value::Null;
	let get = |k: &str| p.get(k).unwrap_or(&null);

	// Frame classes.
	let size = p
		.str("size")
		.filter(|s| matches!(*s, "md" | "lg" | "screen"))
		.unwrap_or("lg");
	for s in ["md", "lg", "screen"] {
		ui.toggle_class(root, &format!("sz-{s}"), s == size);
	}
	let layout = Layout::parse(p.str("layout"));
	for l in [Layout::Rows, Layout::Cards, Layout::Timeline, Layout::Tree] {
		ui.toggle_class(root, &format!("lay-{}", l.class()), l == layout);
	}
	let default_pv = if size == "md" { "none" } else { "side" };
	let preview = p
		.str("preview")
		.filter(|s| matches!(*s, "side" | "below" | "none"))
		.unwrap_or(default_pv);
	for pv in ["side", "below", "none"] {
		ui.toggle_class(root, &format!("pv-{pv}"), pv == preview);
	}
	ps.pv_side = preview == "side";
	ui.toggle_class(dom.pv, "sf-hidden", preview == "none");
	ui.toggle_class(dom.dim, "sf-hidden", size == "screen");
	// Search in the list (`search: "list"`): the head row goes, the search
	// leads the column heads' row and the head actions top the scopes.
	// Snug rows (`density: "snug"`): shorter rows and group headers, tighter
	// rail and level (`.snug`).
	let snug = p.str("density") == Some("snug") && ps.phone.is_none();
	if snug != ps.snug {
		ps.snug = snug;
		ui.toggle_class(root, "snug", snug);
		ps.drawn.remove("order");
		let parts = ui.children(dom.sheet).to_vec();
		for part in parts {
			if snug {
				ui.style(part).set(P::Zoom, SNUG_SCALE);
			} else {
				ui.style(part).clear(P::Zoom);
			}
		}
	}
	let inline = p.str("search") == Some("list") && ps.phone.is_none();
	if inline != ps.inline {
		ps.inline = inline;
		ui.toggle_class(root, "sq-list", inline);
		ps.homed = false;
		// The rows redraw their group heads with or without the columns',
		// and the icon becomes the search's glyph.
		ps.drawn.remove("columns");
		ps.drawn.remove("order");
		ps.drawn.remove("head");
	}
	// The fit places a sheet rising from the composer (`.at-composer` once
	// it found one).
	ps.at_composer = p.str("anchor") == Some("composer") && ps.phone.is_none();
	if !ps.at_composer && ps.placed.take().is_some() {
		ui.remove_class(root, "at-composer");
		ui.remove_class(root, "drop");
	}
	let focus = p.str("focus").unwrap_or("list");
	for f in ["list", "scopes", "tabs", "strip", "preview"] {
		ui.toggle_class(dom.sheet, &format!("f-{f}"), f == focus);
	}
	let state = p.str("state").unwrap_or("ready");
	for s in ["loading", "error"] {
		ui.toggle_class(root, &format!("st-{s}"), s == state);
	}

	// Head.
	if changed(
		&mut ps.drawn,
		"head",
		&json!([get("title"), get("subtitle"), get("icon"), get("placeholder"), get("noun")]),
	) {
		let icon = if ps.inline {
			Some(Icon::Search)
		} else {
			p.str("icon").and_then(icons::named).or(Some(Icon::List))
		};
		chips::set_icon(ui, dom.icon, icon);
		ui.clear_children(dom.title);
		// Without a title the head is the icon and the search alone; the
		// placeholder (else the noun) names the sheet.
		let title = p.text("title");
		let sub = p.text("subtitle");
		let plain = text::plain(&title);
		let untitled = plain.is_empty();
		ui.toggle_class(root, "no-title", untitled);
		ui.toggle_class(dom.title, "sf-hidden", untitled);
		if untitled {
			let name = p
				.str("placeholder")
				.or_else(|| p.str("noun"))
				.unwrap_or_default();
			ui.set_attr(dom.sheet, "aria-label", name.trim_end_matches('…').to_owned());
		} else {
			let t = el(ui, dom.title, Tag::Span, "t");
			text::append(ui, t, &title);
			if sub.is_empty() {
				ui.set_attr(dom.title, "title", plain.clone());
			} else {
				let s = el(ui, dom.title, Tag::Span, "sub");
				text::append(ui, s, &sub);
				ui.set_attr(dom.title, "title", format!("{plain} · {}", text::plain(&sub)));
			}
			ui.set_attr(dom.sheet, "aria-label", plain);
		}
	}
	let query = p.str("query");
	if changed(
		&mut ps.drawn,
		"search",
		&json!([get("query"), get("cursor"), get("placeholder"), get("noun")]),
	) {
		ui.toggle_class(dom.search, "sf-hidden", query.is_none());
		// Without a search an md sheet's head is the title's alone: it wraps
		// there whole, the subtitle under it (a question with its options).
		ui.toggle_class(root, "no-query", query.is_none());
		ui.clear_children(dom.search);
		let q = query.unwrap_or("");
		ps.filtering = !q.is_empty();
		ps.query = query.map(|q| (q.to_owned(), p.count("cursor")));
		ps.all = false;
		if q.is_empty() {
			let noun = p.str("noun").unwrap_or("items");
			let ph = p
				.str("placeholder")
				.map_or_else(|| format!("Search {noun}…"), str::to_owned);
			el(ui, dom.search, Tag::Span, "caret");
			text_el(ui, dom.search, "ph", &ph);
		} else {
			draw_query(ui, dom.search, q, p.count("cursor"), false);
		}
	}

	// Actions (the head's esc and the backdrop use the one bound to escape).
	if changed(&mut ps.drawn, "actions", get("actions")) {
		draw_actions(ui, dom, p.arr("actions"));
		// New buttons: the next fit measures them unfolded.
		ps.fold = Fold::None;
		ps.fold.apply(ui, root);
	}

	// Scopes. The active one follows the keys into sight; counts updating
	// leave a column scrolled by hand where it is.
	let opened = !ps.drawn.contains_key("scope");
	let moved =
		changed(&mut ps.drawn, "scope", get("scope")) | changed(&mut ps.drawn, "tab", get("tab"));
	ps.reveal_scope |= moved;
	ps.rescoped |= moved && !opened;
	let rail = p.str("scopeStyle") == Some("rail");
	ui.toggle_class(root, "sc-rail", rail);
	if changed(&mut ps.drawn, "scopes", &json!([get("scopes"), get("scope"), rail])) {
		ps.scopes = draw_scopes(ui, dom, p.arr("scopes"), p.str("scope"), rail);
	}

	// Tabs. A redrawn chip row starts scrolled to its start: the active
	// chip comes into sight.
	if changed(&mut ps.drawn, "tabs", &json!([get("tabs"), get("tab")])) {
		draw_tabs(ui, dom, p.arr("tabs"), p.str("tab"));
		ps.reveal_tab = true;
	}

	// Columns.
	let mut regrow = changed(&mut ps.drawn, "columns", get("columns"));
	if regrow {
		ps.columns = p
			.arr("columns")
			.iter()
			.filter_map(|c| {
				let c = Props(c.as_object()?);
				let fmt = Fmt::parse(c.str("format"));
				#[expect(clippy::cast_precision_loss, reason = "small ch counts")]
				let min = c
					.count("min")
					.map_or_default(|ch| ch as f32 * FACT_CH + 4.0);
				let width = fmt.width().max(min);
				Some(Column {
					id: c.str("id")?.to_owned(),
					head: c.str("head").unwrap_or("").to_owned(),
					fmt,
					priority: c.num("priority").unwrap_or(100.0),
					width,
					natural: width,
				})
			})
			.take(MAX_COLUMNS)
			.collect();
		// The search and its glyph wait in the head while their row is
		// rebuilt.
		if let Some(head) = ui.parent(dom.esc) {
			ui.insert_before(head, dom.search, Some(dom.count));
			let first = ui.children(head).first().copied();
			ui.insert_before(head, dom.icon, first);
		}
		ui.clear_children(dom.colhead);
		el(ui, dom.colhead, Tag::Span, "pk-ch-fill");
		draw_heads(ui, dom.colhead, &ps.columns);
		ps.homed = false;
		ps.heads = ps.columns.iter().any(|c| !c.head.is_empty());
		ps.hidden = u32::MAX;
	}

	// Catalog.
	let reset = changed(&mut ps.drawn, "items", get("items"));
	let now = cx.env.now;
	if reset {
		ps.items = p
			.arr("items")
			.iter()
			.filter_map(|v| Item::read(v, now))
			.collect();
		regrow = true;
	}
	// Patches apply on top of the catalog: again after it was replaced.
	if changed(&mut ps.drawn, "itemsPatch", &json!([get("itemsAdd"), get("itemsDel")])) || reset {
		for v in p.arr("itemsAdd") {
			if let Some((id, item)) = Item::read(v, now) {
				ps.items.insert(id, item);
			}
		}
		for id in p.arr("itemsDel").iter().filter_map(Value::as_str) {
			ps.items.remove(id);
		}
		regrow = true;
	}
	// Columns or values changed: `text` columns measure again.
	if regrow {
		measure_columns(&mut ps.columns, &ps.items);
		ps.fact_w.clear();
		let items = &ps.items;
		ps.lines.retain(|id, _| items.contains_key(id));
	}
	if changed(&mut ps.drawn, "hits", get("hits")) {
		ps.hits = p.obj("hits").map_or_default(|h| {
			h.0.iter()
				.map(|(k, v)| (k.clone(), ranges(Some(v))))
				.collect()
		});
		regrow = true;
	}
	if changed(&mut ps.drawn, "current", get("current")) {
		ps.current = p
			.arr("current")
			.iter()
			.filter_map(Value::as_str)
			.map(str::to_owned)
			.collect();
		ui.toggle_class(root, "has-cur", !ps.current.is_empty());
		regrow = true;
	}
	let mut arrive = false;
	if changed(&mut ps.drawn, "order", get("order")) || layout != ps.layout || regrow {
		let order = p.arr("order");
		// A phone's roles fold their fallbacks into the role's page.
		let folded = ps.phone.is_some() && p.str("noun") == Some("roles");
		let tracked = ps.selection_in_view(ui, ps.kz(cx.st.zoom));
		let old = std::mem::take(&mut ps.entries);
		ps.entries = if p.get("order").is_some() {
			order
				.iter()
				.filter_map(|o| match o {
					Value::String(id) => (ps.items.contains_key(id)
						&& !(folded && id.starts_with("fallback:")))
					.then(|| Entry::Item(id.clone())),
					Value::Object(g) => {
						let g = Props(g);
						g.get("group").map(|_| Entry::Group {
							label: g.text("label"),
							count: g.count("count").map(|c| c as u64),
						})
					},
					_ => None,
				})
				.collect()
		} else {
			let mut ids: Vec<(usize, String)> = p
				.arr("items")
				.iter()
				.enumerate()
				.filter_map(|(i, v)| Some((i, v.get("id")?.as_str()?.to_owned())))
				.filter(|(_, id)| ps.items.contains_key(id))
				.collect();
			ids.sort_by_key(|(i, _)| *i);
			ids.into_iter().map(|(_, id)| Entry::Item(id)).collect()
		};
		arrive = old != ps.entries && !old.is_empty();
		// Rows coming and going keep a selection the reader was watching in
		// view; a list scrolled away from it stays put however the live
		// updates (costs ticking, new activity) reshuffle it.
		ps.reveal |= old.is_empty() || layout != ps.layout || (tracked && old != ps.entries);
		ps.layout = layout;
		ps.sync_entries(ui, ps.kz(cx.st.zoom));
		ps.generation += 1;
		// The heads ride on the first group header when the list opens
		// with one; otherwise they get their own row.
		let own_row =
			ps.inline || (ps.heads && !matches!(ps.entries.first(), Some(Entry::Group { .. })));
		ui.toggle_class(dom.colhead, "sf-hidden", !own_row);
	}
	ps.arrive = arrive;

	// Selection.
	let selected = p.str("selected").map(str::to_owned);
	if selected != ps.selected {
		if ps.clicked.as_deref() != selected.as_deref() {
			ps.clicked = None;
		}
		ps.selected = selected;
		ps.reveal = true;
	}
	if let Some(i) = ps.selected_index() {
		let (y, h) = (ui.item_top(dom.rows, i) / ps.kz(cx.st.zoom), ps.entry_h(i));
		ui.remove_class(dom.selbar, "sf-hidden");
		ui.style(dom.selbar)
			.set(P::Transform, TransformFn::translate_y(y))
			.set(P::Height, h);
		set_attr_opt(
			ui,
			dom.rows,
			"aria-activedescendant",
			ps.selected.as_deref().map(|s| format!("pk-{s}")).as_deref(),
		);
	} else {
		ui.add_class(dom.selbar, "sf-hidden");
		ui.remove_attr(dom.rows, "aria-activedescendant");
	}

	// Confirm strip over the selected row.
	if changed(&mut ps.drawn, "confirm", &json!([get("confirm"), get("selected"), ps.generation])) {
		let confirm = p.obj("confirm");
		let at = ps.selected_index();
		ps.confirm = confirm.is_some() && at.is_some();
		ui.toggle_class(dom.rows, "confirming", ps.confirm);
		ui.toggle_class(dom.confirm, "sf-hidden", !ps.confirm);
		ui.clear_children(dom.confirm);
		if let (Some(c), Some(i)) = (confirm, at) {
			let top = ui.item_top(dom.rows, i) / ps.kz(cx.st.zoom);
			ui.style(dom.confirm)
				.set(P::Top, top)
				.set(P::Height, ps.entry_h(i));
			chips::append_icon(ui, dom.confirm, Icon::Trash);
			let t = el(ui, dom.confirm, Tag::Span, "pk-ct");
			text::append(ui, t, &c.text("text"));
			// Their keys show in their tooltips (the keycaps are hidden, as
			// on the bar's buttons).
			let label = c.str("label").unwrap_or("Delete");
			let yes = el(ui, dom.confirm, Tag::Button, "pk-btn danger");
			ui.set_attr(yes, "data-pk", "act");
			ui.set_attr(yes, "data-v", c.str("act").unwrap_or("confirm").to_owned());
			ui.set_attr(yes, "title", format!("{label}  {}", keys_title(&["enter".to_owned()])));
			ui.append_text(yes, label);
			keycaps(ui, yes, &["enter".to_owned()]);
			let no = el(ui, dom.confirm, Tag::Button, "pk-btn");
			ui.set_attr(no, "data-pk", "act");
			ui.set_attr(no, "data-v", "cancel");
			ui.set_attr(no, "title", format!("Keep  {}", keys_title(&["esc".to_owned()])));
			ui.append_text(no, "Keep");
			keycaps(ui, no, &["esc".to_owned()]);
		}
	}

	// The search and head actions where `search` puts them.
	if !ps.homed {
		ps.homed = true;
		if ps.inline {
			let first = ui.children(dom.colhead).first().copied();
			ui.insert_before(dom.colhead, dom.icon, first);
			ui.insert_before(dom.colhead, dom.search, first);
			if let Some(body) = ui.parent(dom.scopes) {
				ui.insert_before(body, dom.hacts, Some(dom.scopes));
			}
		} else if let Some(head) = ui.parent(dom.esc) {
			let first = ui.children(head).first().copied();
			ui.insert_before(head, dom.icon, first);
			ui.insert_before(head, dom.search, Some(dom.count));
			ui.insert_before(head, dom.hacts, Some(dom.esc));
		}
	}

	// Strip, level.
	if changed(&mut ps.drawn, "strip", get("strip")) {
		draw_strip(ui, dom, p.obj("strip"));
	}
	if changed(&mut ps.drawn, "level", get("level"))
		&& let Some(lv) = &mut ps.level
	{
		picker_level::draw(ui, lv, p.obj("level"));
	}
	if let Some(ph) = &mut ps.phone {
		picker_phone::render(ui, ph, &ps.drawn, p.get("level").is_some());
	}

	// Count, states.
	let shown = ps
		.entries
		.iter()
		.filter(|e| matches!(e, Entry::Item(_)))
		.count() as u64;
	let total = p.count("total").map(|t| t as u64);
	let count = match (state, total) {
		("loading", _) => "…".to_owned(),
		(_, Some(t)) if t != shown => format!("{} of {}", thousands(shown), thousands(t)),
		_ => thousands(shown),
	};
	if ui.text_content(dom.count) != count {
		ui.set_text(dom.count, &count);
	}
	if changed(
		&mut ps.drawn,
		"state",
		&json!([
			state,
			get("message"),
			get("empty"),
			shown == 0,
			get("query"),
			get("noun"),
			get("actions")
		]),
	) {
		draw_state(ui, dom, p, state, shown == 0);
	}
	let listing = state != "loading" && state != "error" && shown > 0;
	ui.toggle_class(dom.list, "sf-hidden", !listing);
	ui.toggle_class(dom.colhead, "pk-off", !listing && !ps.inline);
	ps.fill(ui, &mut cx.st.timers, now);
	crate::agents::picker(cx, node, root);
}

/// The action bar (plus the head's esc target). Secondary actions sit on
/// the left, those flagged `end` on the right, and the primary one last,
/// in the corner, as in a macOS sheet. The head's esc button shows only
/// when no bar action is bound to escape, or once a tight bar folds that
/// action away ([`Fold`]).
fn draw_actions<A: 'static>(ui: &mut Ui<A>, dom: Dom, actions: &[Value]) {
	ui.clear_children(dom.bar);
	ui.clear_children(dom.hacts);
	let mut close = None;
	let mut folds = false;
	let mut spacer = false;
	let mut in_bar = false;
	let (primary, rest): (Vec<Props<'_>>, Vec<Props<'_>>) = actions
		.iter()
		.filter_map(|a| a.as_object().map(Props))
		.partition(|a| a.flag("primary"));
	for a in rest.into_iter().chain(primary) {
		let Some(id) = a.str("id") else { continue };
		let label = a.str("label").unwrap_or(id);
		let keys: Vec<String> = a
			.arr("keys")
			.iter()
			.filter_map(Value::as_str)
			.map(str::to_owned)
			.collect();
		if a.flag("head") {
			draw_head_action(ui, dom.hacts, a, id, label, &keys);
			continue;
		}
		in_bar = true;
		let escape = keys.iter().any(|k| matches!(k.as_str(), "escape" | "esc"));
		let primary = a.flag("primary");
		if escape {
			close = Some(id.to_owned());
			folds = !primary;
		}
		if (a.flag("end") || primary) && !spacer {
			el(ui, dom.bar, Tag::Span, "pk-bar-fill");
			spacer = true;
		}
		let b = el(ui, dom.bar, Tag::Button, "pk-btn");
		ui.toggle_class(b, "primary", primary);
		// A tight bar folds this one into the head's esc ([`Fold::Esc`]).
		ui.toggle_class(b, "esc", escape && !primary);
		ui.toggle_class(b, "danger", a.flag("danger"));
		if let Some(on) = a.bool("on") {
			ui.toggle_class(b, "on", on);
			ui.set_attr(b, "aria-pressed", if on { "true" } else { "false" });
		}
		ui.set_attr(b, "data-pk", "act");
		ui.set_attr(b, "data-v", id.to_owned());
		text_el(ui, b, "lbl", label);
		keycaps(ui, b, &keys);
		let reason = disabled(a.get("disabled"));
		let title = match &reason {
			Some(r) if !r.is_empty() => r.clone(),
			_ if keys.is_empty() => label.to_owned(),
			_ => format!("{label}  {}", keys_title(&keys)),
		};
		ui.set_attr(b, "title", title);
		if reason.is_some() {
			ui.add_class(b, "off");
			ui.set_attr(b, "aria-disabled", "true");
		}
	}
	ui.toggle_class(dom.bar, "sf-hidden", !in_bar);
	let no_hacts = ui.children(dom.hacts).is_empty();
	ui.toggle_class(dom.hacts, "sf-hidden", no_hacts);
	ui.toggle_class(dom.esc, "dup", close.is_some());
	ui.toggle_class(dom.esc, "folds", folds);
	let close = close.unwrap_or_else(|| "close".to_owned());
	ui.set_attr(dom.esc, "data-v", close.clone());
	ui.set_attr(dom.esc, "title", "Close  esc");
	ui.set_attr(dom.dim, "data-v", close);
}

/// Head action `a` (`head: true`): an icon-only button in the head (its
/// `icon`, else its label's initial), the label and keys as tooltip, `on`
/// pressed, `disabled` dimmed and silent.
fn draw_head_action<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	a: Props<'_>,
	id: &str,
	label: &str,
	keys: &[String],
) {
	let b = el(ui, parent, Tag::Button, "pk-hact");
	ui.set_attr(b, "data-pk", "act");
	ui.set_attr(b, "data-v", id.to_owned());
	ui.set_attr(b, "aria-label", label.to_owned());
	if let Some(icon) = a.str("icon").and_then(icons::named) {
		chips::append_icon(ui, b, icon);
	} else {
		text_el(ui, b, "pk-hact-l", &label.chars().take(1).collect::<String>());
	}
	if let Some(on) = a.bool("on") {
		ui.toggle_class(b, "on", on);
		ui.set_attr(b, "aria-pressed", if on { "true" } else { "false" });
	}
	let reason = disabled(a.get("disabled"));
	let title = match &reason {
		Some(r) if !r.is_empty() => r.clone(),
		_ if keys.is_empty() => label.to_owned(),
		_ => format!("{label}  {}", keys_title(keys)),
	};
	ui.set_attr(b, "title", title);
	if reason.is_some() {
		ui.add_class(b, "off");
		ui.set_attr(b, "aria-disabled", "true");
	}
}

/// The scope column, or the icon `rail` (group heads become separators,
/// labels tooltips, and it never folds into the head); returns `(id,
/// label)` pairs for the narrow menu.
fn draw_scopes<A: 'static>(
	ui: &mut Ui<A>,
	dom: Dom,
	scopes: &[Value],
	active: Option<&str>,
	rail: bool,
) -> Vec<(String, String)> {
	ui.clear_children(dom.scopes);
	let mut out = Vec::new();
	let mut group: Option<&str> = None;
	let mut active_label = None;
	for s in scopes {
		let Some(s) = s.as_object().map(Props) else {
			continue;
		};
		let Some(id) = s.str("id") else { continue };
		let g = s.str("group");
		if g != group {
			if let Some(g) = g.filter(|_| !rail) {
				let h = el(ui, dom.scopes, Tag::Div, "pk-sgh");
				ui.set_attr(h, "role", "presentation");
				ui.append_text(h, g);
			} else if !out.is_empty() {
				el(ui, dom.scopes, Tag::Div, "pk-ssep");
			}
			group = g;
		}
		let label = s.text("label");
		let plain = text::plain(&label);
		let row = el(ui, dom.scopes, Tag::Div, "pk-scope nav-row");
		let on = Some(id) == active;
		ui.toggle_class(row, "on", on);
		ui.set_attr(row, "role", "tab");
		ui.set_attr(row, "aria-selected", if on { "true" } else { "false" });
		ui.set_attr(row, "data-pk", "scope");
		ui.set_attr(row, "data-v", id.to_owned());
		if let Some(mark) = mark(s.get("mark")) {
			draw_mark(ui, row, &mark);
		} else if let Some(icon) = s.str("icon").and_then(icons::named) {
			chips::append_icon(ui, row, icon);
		} else {
			el(ui, row, Tag::Span, "pk-mark none");
		}
		let l = el(ui, row, Tag::Span, "lbl");
		text::append(ui, l, &label);
		let meta = el(ui, row, Tag::Span, "meta");
		if let Some(dot) = tone(s.get("dot")) {
			let d = el(ui, meta, Tag::Span, "pk-dot");
			ui.set_attr(d, "data-tone", dot);
		}
		if let Some(n) = s.count("count") {
			ui.append_text(meta, &thousands(n as u64));
		}
		if let Some(reason) = disabled(s.get("disabled")) {
			ui.set_attr(row, "aria-disabled", "true");
			let lock = el(ui, row, Tag::Span, "pk-lock");
			chips::append_icon(ui, lock, Icon::KeyRound);
			let reason = if reason.is_empty() {
				format!("{plain} is unavailable")
			} else {
				reason
			};
			ui.set_attr(row, "title", format!("{reason}  ⏎"));
			// Not `.off`: a disabled scope still sends its action, and the
			// program runs its sign-in path for it.
			ui.add_class(row, "dis");
		}
		if on {
			active_label = Some(plain.clone());
		}
		let count = s
			.count("count")
			.map_or_default(|n| format!("  {}", thousands(n as u64)));
		if rail {
			ui.set_attr(row, "aria-label", plain.clone());
			// A disabled scope's reason already titles it.
			if ui.attr(row, "title").is_none() {
				ui.set_attr(row, "title", format!("{plain}{count}"));
			}
		}
		out.push((id.to_owned(), format!("{plain}{count}")));
	}
	ui.toggle_class(dom.scopes, "sf-hidden", out.is_empty());
	ui.toggle_class(dom.scopebtn, "has", !out.is_empty() && !rail);
	ui.clear_children(dom.scopebtn);
	text_el(ui, dom.scopebtn, "lbl", active_label.as_deref().unwrap_or("Scope"));
	chips::append_icon(ui, dom.scopebtn, Icon::Chev);
	ui.set_attr(dom.scopebtn, "title", "Scope");
	out
}

/// The tab row: a segmented control for up to four, chips beyond.
fn draw_tabs<A: 'static>(ui: &mut Ui<A>, dom: Dom, tabs: &[Value], active: Option<&str>) {
	ui.clear_children(dom.tabs);
	let seg = tabs.len() <= 4;
	ui.toggle_class(dom.tabs, "seg", seg);
	ui.toggle_class(dom.tabs, "chips", !seg);
	let wrap = el(ui, dom.tabs, Tag::Div, "pk-tabs-in");
	for t in tabs {
		let Some(t) = t.as_object().map(Props) else {
			continue;
		};
		let Some(id) = t.str("id") else { continue };
		let b = el(ui, wrap, Tag::Button, "pk-tab");
		let on = Some(id) == active;
		ui.toggle_class(b, "on", on);
		ui.set_attr(b, "role", "tab");
		ui.set_attr(b, "aria-selected", if on { "true" } else { "false" });
		ui.set_attr(b, "data-pk", "tab");
		ui.set_attr(b, "data-v", id.to_owned());
		let l = el(ui, b, Tag::Span, "lbl");
		text::append(ui, l, &t.text("label"));
		if let Some(n) = t.count("count") {
			text_el(ui, b, "n", &thousands(n as u64));
		}
	}
	ui.toggle_class(dom.tabs, "sf-hidden", tabs.is_empty());
}

/// The chip strip docked above the action bar.
fn draw_strip<A: 'static>(ui: &mut Ui<A>, dom: Dom, strip: Option<Props<'_>>) {
	ui.clear_children(dom.strip);
	let Some(s) = strip else {
		ui.add_class(dom.strip, "sf-hidden");
		return;
	};
	ui.remove_class(dom.strip, "sf-hidden");
	let label = s.text("label");
	if !label.is_empty() {
		let l = el(ui, dom.strip, Tag::Span, "pk-strip-l");
		text::append(ui, l, &label);
	}
	let chips_el = el(ui, dom.strip, Tag::Div, "pk-strip-chips");
	let selected = s.str("selected");
	for c in s.arr("items") {
		let Some(c) = c.as_object().map(Props) else {
			continue;
		};
		let Some(id) = c.str("id") else { continue };
		let b = el(ui, chips_el, Tag::Button, "pk-schip");
		let on = c.flag("on");
		ui.toggle_class(b, "on", on);
		ui.toggle_class(b, "sel", Some(id) == selected);
		ui.set_attr(b, "role", "switch");
		ui.set_attr(b, "aria-checked", if on { "true" } else { "false" });
		ui.set_attr(b, "data-pk", "strip");
		ui.set_attr(b, "data-v", id.to_owned());
		if let Some(dot) = c.str("dot") {
			let d = el(ui, b, Tag::I, "pk-cdot");
			ui.style(d).text(
				P::Background,
				&crate::tokens::fill_color(dot).unwrap_or_else(|| "var(--t3)".to_owned()),
			);
		}
		let l = el(ui, b, Tag::Span, "lbl");
		text::append(ui, l, &c.text("label"));
	}
}

/// Loading skeleton, error card and empty states in the list area.
fn draw_state<A: 'static>(ui: &mut Ui<A>, dom: Dom, p: Props<'_>, state: &str, empty: bool) {
	ui.clear_children(dom.state);
	for c in ["loading", "error", "empty"] {
		ui.remove_class(dom.state, c);
	}
	let action = |ui: &mut Ui<A>, parent: NodeId, id: &str, label: &str, keys: &[String]| {
		let b = el(ui, parent, Tag::Button, "pk-btn");
		ui.set_attr(b, "data-pk", "act");
		ui.set_attr(b, "data-v", id.to_owned());
		text_el(ui, b, "lbl", label);
		keycaps(ui, b, keys);
	};
	let find_action = |pred: &dyn Fn(Props<'_>) -> bool| {
		p.arr("actions")
			.iter()
			.filter_map(|a| a.as_object().map(Props))
			.find(|a| pred(*a))
			.and_then(|a| {
				let keys = a
					.arr("keys")
					.iter()
					.filter_map(Value::as_str)
					.map(str::to_owned)
					.collect::<Vec<_>>();
				Some((a.str("id")?.to_owned(), a.str("label").unwrap_or("").to_owned(), keys))
			})
	};
	match state {
		"loading" => {
			ui.add_class(dom.state, "loading");
			ui.set_attr(dom.state, "aria-busy", "true");
			for i in 0..SKELETON_ROWS {
				let r = el(ui, dom.state, Tag::Div, "pk-sk");
				el(ui, r, Tag::Span, "b lead");
				let b = el(ui, r, Tag::Span, "b line");
				#[expect(clippy::cast_precision_loss, reason = "a small percentage")]
				let pct = (38 + (i * 17) % 40) as f32;
				ui.style(b).set(P::Width, Length::Percent(pct));
				el(ui, r, Tag::Span, "b fact");
			}
		},
		"error" => {
			ui.add_class(dom.state, "error");
			ui.remove_attr(dom.state, "aria-busy");
			let card = el(ui, dom.state, Tag::Div, "pk-err");
			ui.set_attr(card, "role", "alert");
			let ic = el(ui, card, Tag::Span, "ic");
			chips::append_icon(ui, ic, Icon::Warn);
			let msg = el(ui, card, Tag::Div, "msg");
			text::append(ui, msg, &p.text("message"));
			if let Some((id, label, keys)) = find_action(&|a| a.str("id") == Some("retry")) {
				action(ui, card, &id, if label.is_empty() { "Retry" } else { &label }, &keys);
			}
		},
		_ if empty => {
			ui.add_class(dom.state, "empty");
			ui.remove_attr(dom.state, "aria-busy");
			let q = p.str("query").unwrap_or("").trim();
			let noun = p.str("noun").unwrap_or("items");
			let box_ = el(ui, dom.state, Tag::Div, "pk-empty");
			if q.is_empty() {
				let t = el(ui, box_, Tag::Div, "t");
				let empty = p.text("empty");
				if empty.is_empty() {
					ui.append_text(t, &format!("No {noun} yet"));
				} else {
					text::append(ui, t, &empty);
				}
				if let Some((id, label, keys)) =
					find_action(&|a| a.arr("keys").iter().any(|k| k.as_str() == Some("tab")))
				{
					action(ui, box_, &id, &label, &keys);
				}
			} else {
				text_el(ui, box_, "t", &format!("No {noun} match \u{201c}{q}\u{201d}"));
				action(ui, box_, "clear", "Clear search", &["esc".to_owned()]);
			}
		},
		_ => {
			ui.remove_attr(dom.state, "aria-busy");
			ui.add_class(dom.state, "sf-hidden");
			return;
		},
	}
	ui.remove_class(dom.state, "sf-hidden");
}

// ---------------------------------------------------------------- fit

/// After layout: width classes, column hiding, the virtual window and the
/// selection kept in view.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let Some(ps) = m.get::<PickerState>() else {
		return;
	};
	let Some(dom) = ps.dom else { return };
	let root = m.el;
	let doc = cx.doc();
	let composer = if ps.at_composer {
		view::composer(cx)
	} else {
		None
	};
	let ui = &mut *cx.ui;
	let zoom = cx.st.zoom;
	if ui.frame_layout_pending() {
		ui.flush();
	}
	let ps = m.state::<PickerState>();
	if ps.at_composer {
		let composer = composer.filter(|&c| ui.contains(c) && ui.is_attached(c));
		ui.toggle_class(root, "at-composer", composer.is_some());
		let want = if ps.fit_h > 0.0 {
			ps.fit_h.min(RISE_MAX_H)
		} else {
			RISE_MAX_H
		};
		let placed = composer.map(|c| Rise::of(ui, cx.st, c, want));
		if placed != ps.placed {
			if let Some(r) = placed {
				ui.toggle_class(root, "drop", r.at == Toward::Below);
				ui.style(dom.sheet)
					.var("--pk-left", Length::Px(r.left))
					.var("--pk-w", Length::Px(r.width))
					.var("--pk-edge", Length::Px(r.edge))
					.var("--pk-room", Length::Px(r.room));
			}
			ps.placed = placed;
			ui.flush();
		}
	}
	// Widths in the region's CSS px, like the constants.
	let w = ui.box_size(dom.sheet).w / zoom;
	let widths = (w < SCOPES_MIN, ps.pv_side && w < PREVIEW_SIDE_MIN, w < PREVIEW_MIN);
	if widths != ps.widths {
		ps.widths = widths;
		ui.toggle_class(root, "narrow", widths.0);
		ui.toggle_class(root, "pv-below-auto", widths.1);
		ui.toggle_class(root, "pv-hide", widths.2);
		ui.flush();
	}
	// Fold the action bar while its buttons overflow; unfold once the width
	// they needed one level looser is back.
	let bar_w = ui.box_size(dom.bar).w / zoom;
	if bar_w > 0.0 {
		loop {
			let need = bar_need(ui, dom.bar) / zoom;
			let next = if need > bar_w + 0.5 {
				ps.fold
					.tighter()
					.inspect(|_| ps.fold_need[ps.fold as usize] = need)
			} else {
				ps.fold
					.looser()
					.filter(|l| bar_w >= ps.fold_need[*l as usize])
			};
			let Some(next) = next else { break };
			ps.fold = next;
			ps.fold.apply(ui, root);
			ui.flush();
		}
	}
	// Text columns take the room the label leaves; the lowest-priority
	// columns hide while it keeps too little for the rows' labels and tags.
	let kz = ps.kz(zoom);
	let list_px = ui.box_size(dom.list).w;
	let list_w = list_px / kz;
	// A phone's facts sit on the rows' second line, none hidden.
	let (widths, hidden) = if ps.phone.is_some() {
		(ps.columns.iter().map(|c| c.width).collect(), 0)
	} else if ps.columns.is_empty() {
		(Vec::new(), 0)
	} else {
		let label = ps.label_room(ui, list_px, kz);
		fit_columns(&ps.columns, list_w, label)
	};
	if widths != ps.fact_w {
		let mut style = ui.style(dom.sheet);
		for (i, w) in widths.iter().enumerate() {
			style.var(&format!("--pk-w{i}"), Length::Px(w.round()));
		}
		ps.fact_w = widths;
	}
	if hidden != ps.hidden {
		for i in 0..MAX_COLUMNS {
			ui.toggle_class(root, &format!("h{i}"), hidden & (1 << i) != 0);
		}
		ps.hidden = hidden;
	}
	// An md sheet is as tall as its chrome and rows (CSS caps it): a short
	// list is not a mostly empty sheet. While a query narrows the rows, and
	// once another scope or tab shows, it keeps its height, so typing or
	// switching does not make it jump.
	if ui.has_class(root, "sz-md") {
		if ui.frame_layout_pending() {
			ui.flush();
		}
		// The scroller's own extent is never under its height: measure the
		// rows' box and the scroller's padding around it instead.
		let chrome = ui.box_size(dom.sheet).h - ui.client_size(dom.scroll).h;
		let rows = ui.offset_in(dom.rows, dom.scroll)[1]
			+ ui.box_size(dom.rows).h
			+ ui.node(dom.scroll).layout().padding[2];
		// A rail shows every scope: the list is at least as tall as the rail
		// reaches below the list's top.
		let rows = if ui.has_class(root, "sc-rail") && !ui.has_class(dom.scopes, "sf-hidden") {
			let above = ui.rect(dom.scroll).y - ui.rect(dom.scopes).y;
			rows.max(ui.scroll_size(dom.scopes).h - above)
		} else {
			rows
		};
		let fit = ((chrome + rows) / zoom).ceil();
		let fit = if ps.filtering || ps.rescoped {
			fit.max(ps.fit_h)
		} else {
			fit
		};
		if (fit - ps.fit_h).abs() > 0.5 {
			ps.fit_h = fit;
			ui.style(dom.sheet).var("--pk-fit", Length::Px(fit));
			ui.flush();
		}
	}
	if ps.reveal {
		ps.reveal = false;
		if let Some(i) = ps.selected_index() {
			let y = ui.offset_in(dom.rows, dom.scroll)[1] + ui.item_top(dom.rows, i);
			let kz = ps.kz(zoom);
			let h = ps.entry_h(i) * kz;
			let [left, current] = ui.node(dom.scroll).scroll;
			let view_h = ui.client_size(dom.scroll).h;
			// Keep the sticky header's height clear above the row.
			let group = ps.density().group_h() * kz;
			let at = list::reveal_offset(y - group, h + group, current, view_h, RevealAt::Nearest);
			if (at - current).abs() > 0.5 {
				ui.scroll_to(dom.scroll, left, at.max(0.0), ScrollBehavior::Instant);
			}
		}
	}
	// The tab chips scroll inside the row's wrap (`div.pk-tabs-in`). A
	// column or row not shown (a narrow sheet folds the scopes into the
	// head) reveals its active one once it shows.
	let tabs = ui.children(dom.tabs).first().copied();
	for (due, scroller) in [(&mut ps.reveal_scope, Some(dom.scopes)), (&mut ps.reveal_tab, tabs)] {
		if let Some(scroller) = scroller
			&& *due
			&& ui.node(scroller).layout().has_box
		{
			*due = false;
			let on = ui
				.children(scroller)
				.iter()
				.copied()
				.find(|&c| ui.has_class(c, "on"));
			if let Some(on) = on {
				reveal_in(ui, scroller, on);
			}
		}
	}
	let focused = doc
		.children(node)
		.find(|kid| focused_section(kid))
		.and_then(|kid| cx.st.nodes.get(kid.id()))
		.map(|kid| kid.el);
	reveal_preview_focus(ui, dom, ps, focused);
	if let Some(ph) = &mut ps.phone
		&& picker_phone::fit(ui, cx.st, doc, ph, &ps.drawn)
	{
		cx.st.dirty = true;
	}
	if ps.fill(ui, &mut cx.st.timers, cx.env.now) {
		cx.st.dirty = true;
	}
}

/// Where a sheet anchored to the composer sits, in the layer's CSS px
/// ([`PickerState::placed`]).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rise {
	/// Its left edge: the composer's ([`RISE_GAP`] in from it when covering
	/// it), inside the layer's margins.
	left:  f32,
	/// Its width: [`RISE_WIDTH`] of the composer's, at least [`RISE_MIN_W`],
	/// within the layer.
	width: f32,
	/// Its bottom edge's distance from the layer's bottom ([`RISE_GAP`] over
	/// the composer's top, or over its bottom when covering it), or, dropping,
	/// its top edge's from the layer's top (under the composer's bottom).
	edge:  f32,
	/// The height it may take there.
	room:  f32,
	/// Which way it goes.
	at:    Toward,
}

/// Which way a sheet anchored to the composer goes ([`Rise::beside`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Toward {
	/// Up from the composer's top.
	Above,
	/// Down from the composer's bottom (`.drop`): too little room above and
	/// more below (a composer high in a fresh session).
	Below,
	/// Up from inside the composer's bottom edge, over the composer: neither
	/// side has room for a useful list (a tall draft, a short window).
	Over,
}

impl Rise {
	/// Where the sheet goes beside `composer` when `want` px tall
	/// ([`Rise::beside`]).
	fn of<A: 'static>(ui: &Ui<A>, st: &State, composer: NodeId, want: f32) -> Self {
		let layer = st.regions[2];
		let (lr, cr) = (ui.rect_now(layer), ui.rect_now(composer));
		let size = gfx::Size { w: st.css(lr.w), h: st.css(lr.h) };
		let composer = gfx::Rect {
			x: st.css(cr.x - lr.x),
			y: st.css(cr.y - lr.y),
			w: st.css(cr.w),
			h: st.css(cr.h),
		};
		Self::beside(size, composer, want)
	}

	/// Where the sheet goes beside `composer` in a `layer` that size (CSS
	/// px) when `want` px tall: above; below when above is short of `want`
	/// and below has more room; over the composer when the side chosen
	/// offers less than [`RISE_MIN_H`] (or `want`, if less) and that gives
	/// more.
	fn beside(layer: gfx::Size, composer: gfx::Rect, want: f32) -> Self {
		let (top, bottom) = (composer.y, composer.y + composer.h);
		let room = |span: f32| (span - 2.0 * RISE_GAP).max(0.0);
		let (above, below, over) = (room(top), room(layer.h - bottom), room(bottom));
		let (at, side) = if above < want && below > above {
			(Toward::Below, below)
		} else {
			(Toward::Above, above)
		};
		let at = if side < want.min(RISE_MIN_H) && over > side {
			Toward::Over
		} else {
			at
		};
		let (x, edge, room) = match at {
			Toward::Above => (composer.x, layer.h - top + RISE_GAP, above),
			Toward::Below => (composer.x, bottom + RISE_GAP, below),
			Toward::Over => (composer.x + RISE_GAP, layer.h - bottom + RISE_GAP, over),
		};
		let width = (composer.w * RISE_WIDTH)
			.max(RISE_MIN_W)
			.min(layer.w - 2.0 * RISE_GAP);
		let left = x.min(layer.w - RISE_GAP - width).max(RISE_GAP);
		Self { left, width, edge, room, at }
	}
}

/// Whether preview child `node` is the section the program's keys walk now:
/// `focused: true`, else omp's [`FOCUSED_SECTION`] role.
fn focused_section(node: &Node) -> bool {
	node
		.prop("focused")
		.and_then(Value::as_bool)
		.unwrap_or_else(|| Props(node.props()).str("role") == Some(FOCUSED_SECTION))
}

/// While the keys drive the preview, scrolls the pane to the section they
/// moved to (`focused`, the element of the child [`focused_section`] names),
/// once per move: a section below the fold (a long whole message first) is
/// otherwise focused out of sight. Wheel scrolling stays free. A preview
/// hidden (`pv-hide`, too narrow a sheet) has nothing to scroll: its section
/// is revealed once the preview shows again.
fn reveal_preview_focus<A: 'static>(
	ui: &mut Ui<A>,
	dom: Dom,
	ps: &mut PickerState,
	focused: Option<NodeId>,
) {
	let focused = focused.filter(|&section| {
		ui.has_class(dom.sheet, "f-preview") && ui.parent(section) == Some(dom.pv_slot)
	});
	if focused == ps.pv_focus {
		return;
	}
	// `display: none` keeps the sizes last laid out: only a box tells.
	if focused.is_some() && !ui.node(dom.pv).layout().has_box {
		return;
	}
	ps.pv_focus = focused;
	if let Some(section) = focused {
		reveal_in(ui, dom.pv, section);
	}
}

/// Scrolls `scroller` as little as needed to show its descendant `el` with
/// the scroller's padding around it. Unlike
/// [`stencil_ui::Document::scroll_into_view`], no scroller around it moves:
/// the pane under the sheet stays where it is.
fn reveal_in<A: 'static>(ui: &mut Ui<A>, scroller: NodeId, el: NodeId) {
	let l = ui.node(scroller).layout();
	let (border, pad) = (l.border, l.padding);
	let [x, y] = ui.offset_in(el, scroller);
	let size = ui.box_size(el);
	let view = ui.client_size(scroller);
	let current = ui.node(scroller).scroll;
	let max = ui.max_scroll(scroller);
	// Padding-box coordinates, which scroll offsets are in.
	let at = |start: f32, len: f32, axis: usize, view: f32| {
		list::reveal_offset(start, len, current[axis], view, RevealAt::Nearest).clamp(0.0, max[axis])
	};
	let next = [
		at(x - border[3] - pad[3], size.w + pad[3] + pad[1], 0, view.w),
		at(y - border[0] - pad[0], size.h + pad[0] + pad[2], 1, view.h),
	];
	if next.iter().zip(current).any(|(n, c)| (n - c).abs() > 0.5) {
		ui.scroll_to(scroller, next[0], next[1], ScrollBehavior::Instant);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn thousands_groups_digits() {
		assert_eq!(thousands(7), "7");
		assert_eq!(thousands(1604), "1,604");
		assert_eq!(thousands(1_000_000), "1,000,000");
	}

	#[test]
	fn compact_numbers() {
		assert_eq!(compact(272_000.0), "272k");
		assert_eq!(compact(1_600_000.0), "1.6M");
		assert_eq!(compact(96.0), "96");
		assert_eq!(compact(0.5), "0.5");
	}

	/// A range list as `(start, end)` pairs.
	fn pairs(v: &[Range<usize>]) -> Vec<(usize, usize)> {
		v.iter().map(|r| (r.start, r.end)).collect()
	}

	#[test]
	fn utf16_hits_map_to_chars() {
		// "é" is one UTF-16 unit, "𝄞" two.
		assert_eq!(pairs(&utf16_to_chars("a𝄞bc", &[(3, 5)])), [(2, 4)]);
		assert_eq!(pairs(&utf16_to_chars("sonnet", &[(0, 2), (2, 4)])), [(0, 4)]);
		assert!(utf16_to_chars("abc", &[(5, 9)]).is_empty());
	}

	#[test]
	fn text_columns_grow_into_the_room_the_label_leaves() {
		let col = |id: &str, fmt: Fmt, priority: f64| Column {
			id: id.to_owned(),
			head: String::new(),
			fmt,
			priority,
			width: fmt.width(),
			natural: fmt.width(),
		};
		let mut cols = vec![col("model", Fmt::Text, 2.0), col("thinking", Fmt::Dim, 1.0)];
		let items: HashMap<_, _> =
			[("role:smol", "anthropic/claude-haiku-4-5"), ("role:tiny", "auto → x")]
				.into_iter()
				.filter_map(|(id, model)| {
					Item::read(&json!({ "id": id, "label": "R", "facts": { "model": model } }), 0.0)
				})
				.collect();
		measure_columns(&mut cols, &items);
		let natural = fact_px("anthropic/claude-haiku-4-5");
		assert_eq!(cols[0].natural, natural);
		// Room for the whole model: no cut.
		assert_eq!(fit_columns(&cols, 700.0, LABEL_MIN), (vec![natural, 64.0], 0));
		// Less room: the model narrows (not under its default) before any hides.
		let (widths, hidden) = fit_columns(&cols, 480.0, LABEL_MIN);
		assert_eq!(hidden, 0);
		assert!(widths[0] > 96.0 && widths[0] < natural, "{widths:?}");
		assert!((widths[0] + 64.0 + 2.0 * FACT_GAP + LABEL_MIN - 480.0).abs() < 0.01);
		// Too little even at the defaults: the lowest priority hides.
		assert_eq!(fit_columns(&cols, 400.0, LABEL_MIN).1, 0b10);
		// A label line that needs more room than the default hides the
		// lowest priority where the default kept every column.
		assert_eq!(fit_columns(&cols, 460.0, LABEL_MIN).1, 0);
		assert_eq!(fit_columns(&cols, 460.0, 300.0).1, 0b10);
	}

	#[test]
	fn a_composer_sheet_covers_the_composer_when_no_side_has_room() {
		let layer = gfx::Size { w: 900.0, h: 600.0 };
		let at = |y: f32, h: f32, want: f32| {
			Rise::beside(layer, gfx::Rect { x: 40.0, y, w: 820.0, h }, want)
		};
		// Docked at the bottom with the transcript above: it rises over it.
		let docked = at(460.0, 120.0, RISE_MAX_H);
		assert_eq!((docked.at, docked.edge, docked.room), (Toward::Above, 148.0, 444.0));
		// High in a fresh session: it drops under it.
		let fresh = at(120.0, 160.0, RISE_MAX_H);
		assert_eq!((fresh.at, fresh.edge, fresh.room), (Toward::Below, 288.0, 304.0));
		// A tall draft leaves 154px below and none above: it covers the
		// composer, rising from inside its bottom edge.
		let tall = at(10.0, 420.0, RISE_MAX_H);
		assert_eq!((tall.at, tall.edge, tall.room, tall.left), (Toward::Over, 178.0, 414.0, 48.0));
		// A short list that fits a short side stays beside the composer.
		assert_eq!(at(176.0, 300.0, 150.0).at, Toward::Above);
		assert_eq!(at(176.0, 300.0, RISE_MAX_H).at, Toward::Over);
	}

	#[test]
	fn mono_paths_split_after_the_last_slash() {
		let read = |v| Item::read(&v, 0.0).expect("item").1;
		let item = read(json!({ "id": "a", "label": "groq/openai/gpt-oss-20b", "mono": true }));
		assert_eq!(path_split(&item), Some(("groq/openai/", "gpt-oss-20b")));
		// Sans labels and labels without a slash stay whole.
		assert_eq!(path_split(&read(json!({ "id": "b", "label": "a/b" }))), None);
		assert_eq!(path_split(&read(json!({ "id": "c", "label": "demo", "mono": true }))), None);
	}

	#[test]
	fn hits_split_across_the_path_parts() {
		// "openai/gpt" with hits on "ai/g": the dir keeps "ai/", the name "g".
		let marks = std::iter::once(4..8).collect::<Vec<_>>();
		assert_eq!(pairs(&marks_in(&marks, 0..7)), [(4, 7)]);
		assert_eq!(pairs(&marks_in(&marks, 7..usize::MAX)), [(0, 1)]);
		let early = std::iter::once(0..2).collect::<Vec<_>>();
		assert!(marks_in(&early, 7..usize::MAX).is_empty());
	}
}
