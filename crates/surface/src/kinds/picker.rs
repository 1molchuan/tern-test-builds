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
//! - scope/tab/strip chip `action {act:"scope"|"tab"|"strip", value}` (a scope
//!   bar's buttons too, and its pill's icon for the active scope), and the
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
//! under it, or covers it when neither side has room; with `anchor: {caret}`
//! it sits by that editor's caret line (the fit places both, [`Rise`]);
//! `scopeStyle: "rail"` draws the scopes as an icon rail. `preview: "aside"`
//! takes the preview out of an anchored md sheet into a glass card of its
//! own beside it, on the side with more room, sharing its vertical edge; it
//! hides while that side is too narrow or there is nothing to show
//! ([`fit::Aside`]). `search: "bar"`
//! takes the search and the scopes out of an anchored sheet into a bar
//! between it and its anchor ([`bar`]). With `anchor: {caret, query}` the
//! bar is where the query is typed: `query` is the range of that editor's
//! text it stands for, which the editor then leaves, with its caret, out of
//! its drawing ([`view::elide`], `.sq-held`), and the pill draws the caret.
//! With `flow: "up"` (`.flow-up`) the list reads up from the bar and the
//! sheet rises unless a compact host seats the composer at the top. The
//! list reads mirrored: the first entry is the bottom row and each group's
//! header sits under its items, and rows coming into sight as typing
//! refines them fade up.
//!
//! `layout: "tiles"` draws the items left to right as tiles instead of the
//! list (`div.pk-tiles`), the lit one's (`selected`) or the hovered one's
//! short name and `detail` on a line under them (`div.pk-tdesc`); the fit
//! drops the labels for the short names (the first column's facts), then
//! those for the icons alone, while the tiles overflow ([`TileFace`]).
//!
//! Rows are virtualized: entries (items and group headers) have fixed
//! heights per layout and are the keyed items of an engine virtual container
//! (`div.pk-rows`; the fit mounts the rows it wants, in order),
//! one selection bar slides between rows, and the group of the first
//! visible row sticks to the top (in a list reading up, the group of the
//! last visible row to the bottom). Column heads ride on the first group
//! header and the sticky copy (their own `pk-colhead` row only when the list
//! opens without a group); the current item's check keeps a slot on every
//! row (`.has-cur`) so facts stay aligned.
//!
//! DOM: `div.sf-picker.sz-<size>.lay-<layout>[.pv-side|.pv-below|.pv-none|
//! .pv-aside][.aside-off][.narrow][.pv-hide][.has-cur][.no-title]
//! [.fold-esc][.fold-keys][.at-composer][.drop][.moored][.sc-rail][.sq-bar]
//! [.sq-held][.filtering][.flow-up] >
//! [div.pk-dim, div.pk-sheet(role=dialog) > [
//! div.pk-head > [span.pk-ic, div.pk-title, button.pk-scopebtn,
//! div.pk-search, span.pk-count, span.pk-hacts, button.pk-esc], div.pk-body >
//! [div.pk-scopes(role=tablist), div.pk-center >
//! [div.pk-main > [div.pk-tabs, div.pk-colhead, div.pk-list > [div.pk-sticky,
//! div.pk-scroll > div.pk-rows(role=listbox) > [div.pk-selbar,
//! div.pk-confirm, div.pk-row…]], div.pk-tiles(role=listbox) >
//! div.pk-cell[.sel][.hot]…, div.pk-tdesc, div.pk-state], div.pk-pv >
//! [div.pk-pv-empty, div.pk-pv-slot]]], div.pk-strip, div.pk-level,
//! div.pk-bar]]`; with `search: "bar"` a `div.pk-sbar` follows the sheet
//! ([`bar`]); with `preview: "aside"` the `div.pk-pv[.aside-l]` does
//! (`.aside-l`: on the sheet's left).
//!
//! On a phone the sheet is a phone sheet ([`super::picker_phone`]: `.ph`,
//! a grabber first in `pk-sheet`, rows at touch heights, a tap applies),
//! but for the mention bar (`modal: false`, `search: "bar"`: omp's `@`, `^`
//! and `#`), which keeps the desktop's bar and list docked above the
//! composer at touch sizes (`.pk-tap`, [`Density::Tap`]): a row tap
//! applies, the draft stays whole in the composer.

use std::{
	hash::{Hash, Hasher},
	ops::Range,
	time::Duration,
};

use serde_json::{Value, json};
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_math::Vec2;
use stencil_term::{Node, RevealAt};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, HasUi, NodeId, ScrollBehavior, Tag, Ui,
	css::{Length, Property as P, TransformFn},
	gfx,
	placement::{Side, place},
};

use crate::{
	Haptic,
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
/// A row's height in a phone's mention bar (px): a touch target.
const TAP_ROW_H: f32 = 44.0;
/// Group header height in a snug picker (px).
const GROUP_H_SNUG: f32 = 26.0;
/// How much a snug picker scales its sheet's contents (CSS `zoom` on the
/// sheet's parts): text and rows shrink together; the sheet keeps its box.
const SNUG_SCALE: f32 = 0.92;
/// Skeleton rows while loading.
const SKELETON_ROWS: usize = 8;
/// The longest list a `window` lays out (an entry per row): a longer
/// `size` from the program is cut there.
const WINDOW_MAX: usize = 1 << 20;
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
/// The widest a sheet with a scope bar gets (px): it is as wide as the
/// composer up to here, so the bar's pill is a text field's length and both
/// line up with the field they complete.
const BAR_MAX_W: f32 = 820.0;
/// The tallest a sheet rising from the composer gets (px), as
/// `omp-pickers.css` caps it.
const RISE_MAX_H: f32 = 380.0;
/// The aside preview card (`preview: "aside"`, [`fit::Aside`]): its gap to
/// the sheet, the least and most width it takes of the room beside the
/// sheet (less room hides it), and the least height it keeps within the
/// room there (px).
const ASIDE_GAP: f32 = 10.0;
const ASIDE_MIN_W: f32 = 300.0;
const ASIDE_MAX_W: f32 = 480.0;
const ASIDE_MIN_H: f32 = 260.0;
/// How far under (or over) the caret's line a sheet anchored at the caret
/// sits, and how far left of the caret it starts, so its rows' text starts
/// near the token being typed (px).
const CARET_GAP: f32 = 4.0;
const CARET_INSET: f32 = 16.0;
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
/// Width (px) a fact's 12px sans text takes per cell: a tabular figure's
/// advance, which bounds its letters too.
const FACT_CH: f32 = 7.3;
/// Widest (px) a `text` column grows to fit its values.
const TEXT_MAX: f32 = 320.0;
/// Gap (px) between fact columns (`.pk-facts`).
const FACT_GAP: f32 = 12.0;
/// Fact columns with their own CSS width slot (`.c0`–`.c7`).
const MAX_COLUMNS: usize = 8;
/// omp's role of the preview section the program's keys walk while `focus`
/// is `preview` (its /copy block view, ↑/↓ after →), when the child says
/// nothing with `focused` ([`fit::focused_section`]).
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
	/// The items left to right as tiles, not rows (`div.pk-tiles`).
	Tiles,
}

impl Layout {
	const ALL: [Self; 5] = [Self::Rows, Self::Cards, Self::Timeline, Self::Tree, Self::Tiles];

	fn parse(s: Option<&str>) -> Self {
		match s {
			Some("cards") => Self::Cards,
			Some("timeline") => Self::Timeline,
			Some("tree") => Self::Tree,
			Some("tiles") => Self::Tiles,
			_ => Self::Rows,
		}
	}

	const fn class(self) -> &'static str {
		match self {
			Self::Rows => "rows",
			Self::Cards => "cards",
			Self::Timeline => "timeline",
			Self::Tree => "tree",
			Self::Tiles => "tiles",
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
			Self::Rows | Self::Tiles if density == Density::Tap => TAP_ROW_H,
			// Tiles draw no rows: the hidden list keeps the rows' heights.
			Self::Rows | Self::Tiles if snug => 30.0,
			Self::Rows | Self::Tiles => 36.0,
			Self::Cards if snug => {
				if item.is_some_and(|i| i.detail.is_empty()) {
					34.0
				} else {
					54.0
				}
			},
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
			let (Vec2 { x: ax, y: ay }, Vec2 { x: bx, y: by }) =
				(ui.offset_in(a, tags), ui.offset_in(b, tags));
			((ay - by).abs() < 0.5).then(|| bx - ax - ui.box_size(a).w)
		})
		.unwrap_or_else(|| ui.node(tags).style().computed.px(P::ColumnGap, 0.0) * kz);
	// The first tag's lead (the strip's zero-width `::before` and the gap
	// after it) when it still sits on the shown line.
	let at = ui.offset_in(first, tags);
	let (lead, top) = (at.x, at.y);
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
		// omp names a model's provider twice (`meta: "anthropic"`, `right:
		// "Anthropic"`): the row shows it once.
		let label_text = text::plain(&p.text("label"));
		let facts = p.obj("facts").map_or_default(|f| {
			let right = f.str("right");
			f.0.iter()
				.filter(|(k, v)| {
					k.as_str() != "meta"
						|| v.as_str().is_none_or(|m| {
							!right.is_some_and(|r| r.eq_ignore_ascii_case(m))
								&& !label_text.eq_ignore_ascii_case(m)
						})
				})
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
					sentence_case(b.str("text")?),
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
		let (label, detail) = sentence_label(p.text("label"), p.text("detail"));
		Some((id, Self {
			label,
			detail,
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

/// An ALL CAPS id label (`DEFAULT`) in sentence case: when the detail
/// repeats it (`Default`), the detail becomes the label and the row says
/// it once; otherwise the label alone reads `Default`. Same length, so
/// match ranges hold.
fn sentence_label(label: Vec<Span>, detail: Vec<Span>) -> (Vec<Span>, Vec<Span>) {
	let l = text::plain(&label);
	if sentence_case(&l) == l {
		return (label, detail);
	}
	if text::plain(&detail).eq_ignore_ascii_case(&l) {
		return (detail, Vec::new());
	}
	(vec![Span::plain(&sentence_case(&l))], detail)
}

/// An ALL CAPS word (`TASK`, `DEFAULT`) in sentence case (`Task`); other
/// text as it is.
fn sentence_case(s: &str) -> String {
	let caps = s.chars().count() >= 4
		&& s.chars().any(|c| c.is_ascii_uppercase())
		&& s
			.chars()
			.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '-'));
	if !caps {
		return s.to_owned();
	}
	let mut out = s.to_ascii_lowercase();
	if let Some(first) = out.get_mut(..1) {
		first.make_ascii_uppercase();
	}
	out
}

/// One shown row: an item, a group header, or the placeholder of an entry
/// outside the program's `window`.
#[derive(Clone, Debug, PartialEq)]
enum Entry {
	Group { label: Vec<Span>, count: Option<u64> },
	Item(String),
	Pending,
}

impl Entry {
	const fn is_group(&self) -> bool {
		matches!(self, Self::Group { .. })
	}
}

/// Whether `new` only moves the window `old` showed of one list: as long,
/// and every entry loaded in both the same item.
fn window_moved(old: &[Entry], new: &[Entry]) -> bool {
	old.len() == new.len()
		&& old.iter().zip(new).all(|pair| match pair {
			(Entry::Item(a), Entry::Item(b)) => a == b,
			_ => true,
		})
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
	/// The list's and the preview's row, which the preview leaves for the
	/// aside card.
	center:   NodeId,
	pv:       NodeId,
	pv_empty: NodeId,
	pv_slot:  NodeId,
	/// The tiles of `layout: "tiles"`, and the line under them.
	tiles:    NodeId,
	tdesc:    NodeId,
	strip:    NodeId,
	bar:      NodeId,
}

/// A mounted row element.
struct DrawnRow {
	el:         NodeId,
	/// The generation drawn; `None` until drawn.
	drawn:      Option<u64>,
	sel:        bool,
	/// Fact columns (bit per index) whose running `elapsed` timer ticks in
	/// `State::timers` ([`timer_key`]).
	timed:      u8,
	/// Whether the row last drew a second-line detail (gates the one-shot reveal
	/// animation).
	has_detail: bool,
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
	/// A phone sheet's rows ([`Layout::row_h`]).
	Touch,
	/// A phone's mention bar: the desktop's one-line rows at a touch height
	/// ([`TAP_ROW_H`]).
	Tap,
}

impl Density {
	/// A group header's height (px).
	const fn group_h(self) -> f32 {
		match self {
			Self::Regular | Self::Tap => GROUP_H,
			Self::Snug => GROUP_H_SNUG,
			Self::Touch => GROUP_H_PHONE,
		}
	}
}

/// The height of entry `e` (the region's CSS px, which its zoom
/// multiplies) at `density`; a placeholder's is `pend_h`.
fn entry_h(
	layout: Layout,
	items: &HashMap<String, Item>,
	e: &Entry,
	density: Density,
	pend_h: f32,
) -> f32 {
	match e {
		Entry::Group { .. } => density.group_h(),
		Entry::Item(id) => layout.row_h(items.get(id), density),
		Entry::Pending => pend_h,
	}
}

/// The virtual-container key of entry `e` at index `i`: an item by its id,
/// a group header or a placeholder by its place.
fn entry_key(e: &Entry, i: usize) -> u64 {
	let mut h = stencil_hash::hasher();
	match e {
		Entry::Item(id) => (0u8, id).hash(&mut h),
		Entry::Group { .. } => (1u8, i).hash(&mut h),
		Entry::Pending => (2u8, i).hash(&mut h),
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

/// Whether the picker is modal (`modal != false`).
pub fn is_modal(m: &Mounted) -> bool {
	m.get::<PickerState>().is_none_or(|ps| !ps.modeless)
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
///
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
	/// An actual header to measure when budgeting one sticky group in a short
	/// list.
	first_group:  Option<usize>,
	/// `entries` is the whole list of which the program sent a `window`:
	/// the entries it lacks are [`Entry::Pending`].
	windowed:     bool,
	/// A placeholder's height (CSS px): the first loaded item's, else an
	/// item's without a detail line.
	pend_h:       f32,
	/// The span of entries last asked for (`range`).
	asked:        Option<Range<usize>>,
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
	/// The row set changed: rows drawn this generation stagger in (in a
	/// list reading up, those not in sight before fade up instead).
	arrive:       bool,
	/// The entries drawn in the previous generation, and in this one so far:
	/// a list reading up fades in only the rows that were not in sight.
	seen:         Vec<Entry>,
	showing:      Vec<Entry>,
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
	/// The preview is a card beside the anchored sheet (`preview: "aside"`).
	aside:        bool,
	/// Where the fit last put the aside card; `None` while it hides.
	aside_at:     Option<fit::Aside>,
	/// How far the action bar is folded to fit.
	fold:         Fold,
	/// Width (px) the bar's buttons took at each fold level they overflowed
	/// ([`Fold::None`], [`Fold::Esc`]): it unfolds once that much is back.
	fold_need:    [f32; 2],
	/// An md sheet's height (`--pk-fit`, the region's CSS px): its chrome
	/// and rows when anchored to the composer, [`hold_h`](Self::hold_h)
	/// otherwise; 0 until the first fit.
	fit_h:        f32,
	/// The result viewport limit used for this fit, if this is a short anchored
	/// sheet.
	popup_rows:   Option<u8>,
	/// The tallest height an md sheet's chrome and rows asked for while a
	/// query or another scope or tab narrowed them (what they ask for now
	/// otherwise): a centered sheet keeps it, an anchored one is placed for
	/// it, so narrowing rows never moves it to the composer's other side.
	hold_h:       f32,
	/// A query is narrowing the rows ([`hold_h`](Self::hold_h)).
	filtering:    bool,
	/// The scope or tab moved since the sheet opened: like a query, a
	/// smaller set of rows holds [`hold_h`](Self::hold_h).
	rescoped:     bool,
	/// The program's query and caret (UTF-16) as drawn, while the picker
	/// has a search.
	query:        Option<(String, Option<usize>)>,
	/// The query is selected whole ([`select_all`]): typing replaces it,
	/// ⌫ clears it. A new query or caret ends it.
	all:          bool,
	/// The phone sheet's parts and state; `None` off a phone and for a
	/// phone's mention bar ([`Self::tap`]).
	phone:        Option<picker_phone::Phone>,
	/// A mention bar on a phone (`.pk-tap`, [`touch_bar`]): the desktop's
	/// bar and list at touch sizes, a row tap applies.
	tap:          bool,
	/// The level slider docked above the action bar, once mounted.
	level:        Option<picker_level::Level>,
	/// The sheet rises from the composer (`anchor: "composer"` or
	/// `{ caret }`, off a phone sheet).
	at_composer:  bool,
	/// Optional editor id whose caret horizontally anchors the sheet.
	anchor_caret: Option<String>,
	/// Modeless inline palette (`modal: false`): no dim backdrop, keeps
	/// composer focus on pointer interaction.
	modeless:     bool,
	/// The composer or caret the fit actually placed this sheet beside.
	anchor:       Option<fit::Anchor>,
	/// Where the fit last put a sheet anchored to the composer.
	placed:       Option<Rise>,
	/// What the tiles show to fit (`layout: "tiles"`).
	face:         TileFace,
	/// Width (px) the tiles took with each face they overflowed with
	/// ([`TileFace::Label`], [`TileFace::Short`]): that face comes back once
	/// that much room is.
	face_need:    [f32; 2],
	/// The tile under the pointer: it lights and its line shows.
	hot:          Option<String>,
	/// The search and the scopes sit in a bar beside the anchored sheet
	/// (`search: "bar"`).
	barred:       bool,
	/// The scope bar, once a `search: "bar"` built it.
	bar:          Option<bar::Bar>,
	/// The list reads up from the bar (`flow: "up"`): `entries` run in
	/// reverse, so the first sits by it at the bottom and each group's
	/// header under its items, and the sheet always rises.
	up:           bool,
	/// The list's visible height at the last fit: a list reading up reveals
	/// its selection again when it changes.
	view_h:       f32,
	/// Its anchor editor leaves the query's range out of its drawing for
	/// the bar (`anchor.query`, [`view::elide`]).
	elides:       bool,
}

/// What each tile of a `tiles` picker shows, tightest last: its label, its
/// short name (the first column's fact), its icon alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum TileFace {
	#[default]
	Label,
	Short,
	Icon,
}

impl TileFace {
	/// Sets the root's `tf-short`/`tf-icon` class for this face.
	fn apply<A: 'static>(self, ui: &mut Ui<A>, root: NodeId) {
		ui.toggle_class(root, "tf-short", self == Self::Short);
		ui.toggle_class(root, "tf-icon", self == Self::Icon);
	}

	const fn tighter(self) -> Option<Self> {
		match self {
			Self::Label => Some(Self::Short),
			Self::Short => Some(Self::Icon),
			Self::Icon => None,
		}
	}

	const fn looser(self) -> Option<Self> {
		match self {
			Self::Label => None,
			Self::Short => Some(Self::Label),
			Self::Icon => Some(Self::Short),
		}
	}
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
	ui.offset_in(last, bar)[0] + ui.box_size(last).w + ui.node(bar).layout().padding.right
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
			.map_or_default(|e| entry_h(self.layout, &self.items, e, self.density(), self.pend_h))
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
		} else if self.tap {
			Density::Tap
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
			.map(|e| entry_h(self.layout, &self.items, e, density, self.pend_h) * zoom)
			.collect();
		let animated = self.layout == Layout::Cards && density == Density::Snug;
		ui.sync_items(
			dom.rows,
			self
				.entries
				.iter()
				.zip(&heights)
				.enumerate()
				.map(|(i, (e, h))| {
					// Snug cards animate between 1-line and 2-line heights via CSS
					// transitions; keeping their stamp stable preserves the live
					// measured extent so rows glide smoothly instead of snapping on
					// frame 0.
					let stamp = if animated && matches!(e, Entry::Item(_)) {
						(u64::from(self.layout as u8) << 8) | u64::from(density as u8)
					} else {
						u64::from(h.to_bits())
					};
					(entry_key(e, i), stamp)
				}),
			|i, _| heights[i],
		);
	}

	/// Mounts the rows the rows container wants (as of the last layout), in
	/// order, their running `elapsed` facts ticking in `timers` from document
	/// time `now`, and draws the sticky group; true when the DOM changed.
	fn fill<A: 'static>(&mut self, ui: &mut Ui<A>, timers: &mut Timers, now: f64) -> bool {
		let Some(dom) = self.dom else { return false };
		if self.mounted != self.generation {
			self.seen = std::mem::take(&mut self.showing);
		}
		let wanted = ui.wanted_items(dom.rows);
		let window_changed = wanted != (self.first..self.first + self.rows.len());
		let mut changed = window_changed || self.mounted != self.generation;
		if window_changed {
			let start = self.first;
			let mut old: Vec<Option<DrawnRow>> = self.rows.drain(..).map(Some).collect();
			// Keep surviving rows attached in place: detaching a row cancels its
			// running CSS transitions (such as a 1-line to 2-line height
			// expansion).
			let mut prepend = wanted.clone().find_map(|i| {
				i.checked_sub(start)
					.and_then(|k| old.get(k)?.as_ref())
					.map(|r| r.el)
			});
			for i in wanted.clone() {
				if let Some(row) = i
					.checked_sub(start)
					.and_then(|k| old.get_mut(k))
					.and_then(Option::take)
				{
					prepend = None;
					self.rows.push(row);
				} else {
					let el = ui.create(Tag::Div);
					ui.add_class(el, "pk-row");
					if let Some(before) = prepend {
						ui.insert_before(dom.rows, el, Some(before));
					} else {
						ui.append(dom.rows, el);
					}
					self.rows.push(DrawnRow {
						el,
						drawn: None,
						sel: false,
						timed: 0,
						has_detail: false,
					});
				}
			}
			for (k, row) in old.into_iter().enumerate() {
				if let Some(row) = row {
					stop_timers(timers, &self.id, start + k, row.timed);
					ui.remove(row.el);
				}
			}
			self.first = wanted.start;
		}
		if changed {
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
					.set(P::Height, entry_h(self.layout, &self.items, entry, density, self.pend_h));
				let stagger = (self.arrive && !self.up)
					.then(|| i.saturating_sub(self.first))
					.filter(|&d| d < STAGGER_MAX);
				let new = self.arrive && self.up && !self.seen.contains(entry);
				if !self.showing.contains(entry) {
					self.showing.push(entry.clone());
				}
				let next_detail = matches!(
					entry,
					Entry::Item(id) if self.items.get(id).is_some_and(|item| !item.detail.is_empty())
				);
				let detail_in = self.shown && !row.has_detail && next_detail;
				row.has_detail = next_detail;
				stop_timers(timers, &self.id, i, std::mem::take(&mut row.timed));
				let ticking = draw_entry(ui, row.el, entry, &Ctx {
					layout: self.layout,
					items: &self.items,
					hits: &self.hits,
					columns,
					heads: (i == 0 && self.heads && !self.inline).then_some(columns.as_slice()),
					current: &self.current,
					stagger,
					new,
					detail_in,
					generation: self.generation,
					fresh,
					now,
					index: i,
				});
				for (col, el, timer) in ticking {
					row.timed |= 1 << col;
					timers.insert(timer_key(&self.id, i, col), (el, timer));
				}
				if let Some(ph) = &self.phone {
					let item = match entry {
						Entry::Item(id) => Some(id.as_str()),
						Entry::Group { .. } | Entry::Pending => None,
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

	/// Asks the program for the mounted entries (`range`) when they include
	/// placeholders, unless it asked for that span last.
	fn ask(&mut self, st: &mut State) {
		if !self.windowed {
			return;
		}
		let span = self.first..self.first + self.rows.len();
		let pending = self
			.entries
			.get(span.clone())
			.is_some_and(|mounted| mounted.iter().any(|e| matches!(e, Entry::Pending)));
		if pending && self.asked.as_ref() != Some(&span) {
			st.event(json!({"ev": "range", "id": self.id, "from": span.start, "to": span.end}));
			self.asked = Some(span);
		}
	}

	/// Shows the group of the rows at the list's edge stuck to it while
	/// that group's header is scrolled away: the first visible row's at the
	/// top ([`Self::stuck_top`]), or in a list reading up, whose headers sit
	/// under their items, the last visible row's at the bottom
	/// ([`Self::stuck_bottom`]).
	fn sticky<A: 'static>(&self, ui: &mut Ui<A>) {
		let Some(dom) = self.dom else { return };
		let stuck = if self.up {
			self.stuck_bottom(ui, dom)
		} else {
			self.stuck_top(ui, dom)
		};
		match stuck.map(|g| &self.entries[g]) {
			Some(Entry::Group { label, count }) => {
				// A list reading up has its column heads on a row of their own.
				let heads = (self.heads && !self.inline && !self.up).then_some(self.columns.as_slice());
				draw_group(ui, dom.sticky, label, *count, heads);
				ui.remove_class(dom.sticky, "sf-hidden");
			},
			_ => ui.add_class(dom.sticky, "sf-hidden"),
		}
	}

	/// The header of the first visible row's group while it is above the
	/// top, unless the next group's header is within a header's height of
	/// the top: that header, in sight, names the rows under it (the copy
	/// would cover it with the group above).
	fn stuck_top<A: 'static>(&self, ui: &Ui<A>, dom: Dom) -> Option<usize> {
		let end = self.entries.len().checked_sub(1)?;
		let top = Self::rows_scroll(ui, dom);
		let first = ui.item_at(dom.rows, top.max(0.0)).unwrap_or(0).min(end);
		let g = self.entries[..=first].iter().rposition(Entry::is_group)?;
		let next = self.entries[first + 1..]
			.iter()
			.position(Entry::is_group)
			.map(|k| first + 1 + k);
		let header = ui.item_top(dom.rows, g + 1) - ui.item_top(dom.rows, g);
		(ui.item_top(dom.rows, g) < top
			&& next.is_none_or(|n| ui.item_top(dom.rows, n) >= top + header))
		.then_some(g)
	}

	/// In a list reading up: the header under the last visible row's group
	/// while it is below the bottom, unless the previous group's header is
	/// within a header's height of the bottom, naming the rows over it.
	fn stuck_bottom<A: 'static>(&self, ui: &Ui<A>, dom: Dom) -> Option<usize> {
		let end = self.entries.len().checked_sub(1)?;
		let bottom = Self::rows_scroll(ui, dom) + ui.client_size(dom.scroll).h;
		let last = ui.item_at(dom.rows, bottom).unwrap_or(end).min(end);
		let g = last + self.entries[last..].iter().position(Entry::is_group)?;
		let prev = self.entries[..last].iter().rposition(Entry::is_group);
		let header = ui.item_top(dom.rows, g + 1) - ui.item_top(dom.rows, g);
		(ui.item_top(dom.rows, g + 1) > bottom
			&& prev.is_none_or(|p| ui.item_top(dom.rows, p + 1) <= bottom - header))
		.then_some(g)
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
	/// The row set changed and this row was not in sight: it fades up.
	new:        bool,
	/// A card row just expanded from one line to two: reveal its detail smoothly
	/// once.
	detail_in:  bool,
	generation: u64,
	/// The row was hidden until now: its meters grow in.
	fresh:      bool,
	/// Document time (ms) of the draw.
	now:        f64,
	/// The entry's index (a placeholder's bars vary their length by it).
	index:      usize,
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

/// The loading skeleton's bars for its row `i` under `row`: a lead, a line
/// of a length varying with `i`, a fact.
fn skeleton_bars<A: 'static>(ui: &mut Ui<A>, row: NodeId, i: usize) {
	el(ui, row, Tag::Span, "b lead");
	let b = el(ui, row, Tag::Span, "b line");
	#[expect(clippy::cast_precision_loss, reason = "a small percentage")]
	let pct = (38 + (i * 17) % 40) as f32;
	ui.style(b).set(P::Width, Length::Percent(pct));
	el(ui, row, Tag::Span, "b fact");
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
		t:      t.to_owned(),
		s:      String::new(),
		fx:     String::new(),
		href:   None,
		title:  None,
		cite:   Vec::new(),
		status: None,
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
	ui.toggle_class(e, "new-a", cx.new && parity);
	ui.toggle_class(e, "new-b", cx.new && !parity);
	if let Some(i) = cx.stagger {
		ui.style(e)
			.set(P::AnimationDelay, Duration::from_millis(i as u64 * 24));
	}
	let pend = matches!(entry, Entry::Pending);
	ui.toggle_class(e, "pend", pend);
	if !pend {
		ui.remove_attr(e, "aria-hidden");
	}
	// What only an item row has (a group header and a placeholder drop it).
	let unitem = |ui: &mut Ui<A>| {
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
	};
	let item = match entry {
		Entry::Group { label, count } => {
			ui.add_class(e, "grp");
			unitem(ui);
			draw_group(ui, e, label, *count, cx.heads);
			return Vec::new();
		},
		// The loading skeleton's bars until the program's window holds the
		// entry; no `data-pk`, so clicks pass it by.
		Entry::Pending => {
			ui.remove_class(e, "grp");
			ui.remove_class(e, "tp-press");
			ui.remove_attr(e, "data-depth");
			unitem(ui);
			ui.set_attr(e, "aria-hidden", "true");
			skeleton_bars(ui, e, cx.index);
			return Vec::new();
		},
		Entry::Item(id) => {
			// The element may have shown the selected item: `fill` lights the
			// selection after the draw, from an unselected row.
			ui.remove_class(e, "grp");
			ui.remove_class(e, "sel");
			ui.set_attr(e, "aria-selected", "false");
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

	// A nested row outside a tree (a role's fallbacks): indented under its
	// parent with a guide.
	if cx.layout != Layout::Tree && item.depth > 0 {
		ui.set_attr(e, "data-depth", item.depth.min(3).to_string());
	} else {
		ui.remove_attr(e, "data-depth");
	}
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
	// omp's `mono` marks names and ids: interface text stays sans, with tabular
	// figures
	ui.toggle_class(label, "tabular", item.mono);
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
			el(
				ui,
				txt,
				Tag::Div,
				if cx.detail_in {
					"pk-detail detail-in"
				} else {
					"pk-detail"
				},
			)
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
	ui.set_attr(esc, "aria-label", tr!("picker.close"));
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
	let tiles = el(ui, main, Tag::Div, "pk-tiles");
	ui.set_attr(tiles, "role", "listbox");
	ui.set_attr(tiles, "aria-orientation", "horizontal");
	let tdesc = el(ui, main, Tag::Div, "pk-tdesc");
	ui.set_attr(tdesc, "aria-hidden", "true");
	let state = el(ui, main, Tag::Div, "pk-state sf-hidden");
	let pv = el(ui, center, Tag::Div, "pk-pv");
	let pv_empty = text_el(ui, pv, "pk-pv-empty sf-hidden", &tr!("picker.nothing_to_preview"));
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
	// A modeless picker leaves the keys where they are: a press on its sheet
	// or its scope bar keeps the editor's focus.
	cx.on(root, EventKind::PointerDown, move |st: &mut State, _ui, e: &mut Event| {
		if picker_state(st, &id).is_some_and(|ps| ps.modeless) {
			e.keep_focus();
		}
	});
	let id = pid.clone();
	cx.on(root, EventKind::Click, move |st: &mut State, ui, e: &mut Event| {
		click(st, ui, e, &id, root, dim);
	});
	let id = pid.clone();
	cx.on(tiles, EventKind::PointerMove, move |st: &mut State, ui, e: &mut Event| {
		let hot = hit(ui, e.target, tiles)
			.filter(|(kind, ..)| kind == "row")
			.map(|(_, v, _)| v);
		hover_tile(st, ui, &id, hot);
	});
	let id = pid.clone();
	cx.on(tiles, EventKind::PointerLeave, move |st: &mut State, ui, _e| {
		hover_tile(st, ui, &id, None);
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
		center,
		pv,
		pv_empty,
		pv_slot,
		tiles,
		tdesc,
		strip,
		bar,
	}
}

/// The pointer moved onto tile `hot` (`None`: off the tiles) of picker `id`.
fn hover_tile<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, hot: Option<String>) {
	let Some(ps) = picker_state(st, id) else {
		return;
	};
	if ps.hot != hot {
		ps.hot = hot;
		render::mark_tiles(ui, ps);
	}
}

/// Whether a picker with props `p` is a mention bar (`modal: false`,
/// `search: "bar"`: omp's `@`, `^` and `#`), which a phone draws as the
/// desktop does, at touch sizes ([`PickerState::tap`]).
fn touch_bar(p: Props<'_>) -> bool {
	p.get("modal") == Some(&Value::Bool(false)) && p.str("search") == Some("bar")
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
			// A phone's mention bar applies the row tapped, as its sheets do.
			if ps.tap && !off {
				st.event(json!({ "ev": "select", "id": id, "item": v }));
				st.event(json!({ "ev": "activate", "id": id, "item": v }));
				st.out.push(Output::Haptic(Haptic::Selection));
				return;
			}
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
			// A tap on a phone: the selection haptic.
			if picker_state(st, id).is_some_and(|ps| ps.phone.is_some() || ps.tap) {
				st.out.push(Output::Haptic(Haptic::Selection));
			}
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
			st.out.push(Output::Menu {
				node: id.to_owned(),
				item: None,
				x: r.x,
				y: r.y + r.h,
				items,
				from: None,
			});
		},
		_ => picker_phone::click(st, ui, e, id, &kind, &v),
	}
}

mod bar;
mod fit;
mod render;
#[cfg(test)]
mod tests;

use fit::Rise;
pub use fit::fit;
pub(crate) use fit::float;
pub use render::{render, unmount};
