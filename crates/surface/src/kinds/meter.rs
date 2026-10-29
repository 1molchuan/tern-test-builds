//! `meter` (`docs/src/elements/motion.md`): a value, or stacked parts,
//! drawn as a bar, a ring or a block grid — the context segment, usage
//! windows, agent context bars.
//!
//! The level ([`level`]) comes from `thresholds` (`warn`, `bad`) and tints
//! the fill unless the node sets its own `tone`. `marks` are ticks on the
//! track (the auto-compaction threshold); a bar mark with an `icon` carries
//! it on the track, which breaks for it (a mask on the rail and fills, half
//! `--sf-mt-gap` either side, [`gap_mask`]). `parts` replace the single fill
//! and take the color a span of their token draws in ([`tokens::fill_color`]).
//! `label` reads the value, `total` the whole (a context window's `200K`).
//! On first show the fill grows from zero (`meter-fill`, .6s); later values
//! ease (.4s, CSS). Reduced motion draws the value at once. A block grid
//! with `steps` is one row of that many cells (`data-steps`: the effort
//! meter omp sends terminals without the `effort` kind, `▮▮▮▯`), else 10
//! columns by the size's rows.
//!
//! DOM: `div.sf-meter[data-style][data-size][data-level](role=meter) >
//! [div.sf-mt-track[.gapped] > [div.sf-mt-rail], (div.sf-mt-fill |
//! div.sf-mt-part…), div.sf-mt-mark[.icon]…]
//! | svg.sf-mt-ring > [circle.track, circle.arc…, line.mark…]
//! | div.sf-mt-blocks > i…` then `span.sf-mt-lbl`, `span.sf-mt-total`.

use std::fmt::Write as _;

use serde_json::Value;
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_ui::{
	HasUi, NodeId, Tag, Ui,
	anim::{KeyframeSpec, Timing},
	css::{Length, Property, Value as CssValue},
};

use crate::{
	icons,
	kinds::chips,
	props::Props,
	text::{self, Span},
	tokens,
	view::{Cx, Mounted, Pass},
};

/// Duration of the first fill, in ms (`meter-fill`).
const FILL_MS: f64 = 600.0;
/// Ring radius in the 16-unit view box (stroke 2 stays inside).
const RING_R: f64 = 6.5;
/// Block grid columns.
const BLOCK_COLS: usize = 10;
/// Most cells a stepped block grid takes.
const MAX_STEPS: usize = 20;

/// How a meter is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
	/// A 4/6/10px track.
	#[default]
	Bar,
	/// A 12/16/24px ring.
	Ring,
	/// A grid of 8px squares.
	Blocks,
}

impl Style {
	fn parse(s: Option<&str>) -> Self {
		match s {
			Some("ring") => Self::Ring,
			Some("blocks") => Self::Blocks,
			_ => Self::Bar,
		}
	}

	const fn name(self) -> &'static str {
		match self {
			Self::Bar => "bar",
			Self::Ring => "ring",
			Self::Blocks => "blocks",
		}
	}
}

/// One stacked part.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
	/// Share of the whole, 0–1.
	pub value: f64,
	/// omp theme token for its color.
	pub token: String,
	/// Tooltip label.
	pub label: String,
	/// Cross-hatched (reserved, estimated).
	pub hatch: bool,
}

/// One tick on the track.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
	/// Position, 0–1.
	pub at:    f64,
	/// Tone name.
	pub tone:  String,
	/// Tooltip.
	pub title: String,
	/// Drawn on a bar's track, which breaks for it.
	pub icon:  Option<Icon>,
}

/// What a meter shows (compared before redrawing).
#[derive(Clone, Debug, Default, PartialEq)]
struct Drawn {
	style: Style,
	size:  String,
	/// Cells of a stepped block grid.
	steps: Option<usize>,
	parts: Vec<Part>,
	marks: Vec<Mark>,
	label: Vec<Span>,
	total: Vec<Span>,
}

/// A drawn meter.
#[derive(Default)]
struct Meter {
	/// Structure drawn (style, parts count, marks): rebuilt when it changes.
	drawn: Option<Drawn>,
	/// The fill-bearing elements, one per part (a single fill without parts).
	fills: Vec<NodeId>,
	/// Label holder.
	label: Option<NodeId>,
	/// Total holder.
	total: Option<NodeId>,
	/// Number of block cells drawn.
	cells: Vec<NodeId>,
}

/// The level for `value` under `thresholds`: `"bad"`, `"warn"` or `None`.
pub fn level(value: Option<f64>, warn: Option<f64>, bad: Option<f64>) -> Option<&'static str> {
	let v = value?;
	if bad.is_some_and(|b| v >= b) {
		Some("bad")
	} else if warn.is_some_and(|w| v >= w) {
		Some("warn")
	} else {
		None
	}
}

/// The parts a meter fills: its `parts` (clamped so they sum to at most 1),
/// else one part of `value`.
pub fn parts(value: Option<f64>, raw: &[Value]) -> Vec<Part> {
	if raw.is_empty() {
		return vec![Part {
			value: value.unwrap_or(0.0).clamp(0.0, 1.0),
			token: String::new(),
			label: String::new(),
			hatch: false,
		}];
	}
	let mut left = 1.0_f64;
	raw.iter()
		.filter_map(Value::as_object)
		.map(|o| {
			let p = Props(o);
			let v = p.num("value").unwrap_or(0.0).clamp(0.0, left);
			left -= v;
			Part {
				value: v,
				token: p.str("token").unwrap_or_default().to_owned(),
				label: p.str("label").unwrap_or_default().to_owned(),
				hatch: p.flag("hatch"),
			}
		})
		.collect()
}

/// The tooltip a meter without a `title` shows: its labeled parts and
/// their shares (`used 42% · cache 8%`), empty when none is labeled.
pub fn tip(parts: &[Part]) -> String {
	let mut tip = String::new();
	for part in parts.iter().filter(|p| !p.label.is_empty()) {
		let _ = write!(
			tip,
			"{}{} {:.0}%",
			if tip.is_empty() { "" } else { " · " },
			part.label,
			part.value * 100.0
		);
	}
	tip
}

/// Cells per block grid for size `size` (10 columns × rows).
pub fn block_cells(size: &str) -> usize {
	BLOCK_COLS
		* match size {
			"sm" => 2,
			"lg" => 10,
			_ => 5,
		}
}

/// How many of `cells` each part fills: rounded shares that never exceed
/// the grid, largest remainders first so the total matches the rounded sum.
pub fn block_counts(parts: &[Part], cells: usize) -> Vec<usize> {
	#[expect(clippy::cast_precision_loss, reason = "cells ≤ 100")]
	let total = cells as f64;
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to 0..=cells"
	)]
	let want = (parts.iter().map(|p| p.value).sum::<f64>().clamp(0.0, 1.0) * total).round() as usize;
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to 0..=cells"
	)]
	let mut counts: Vec<usize> = parts
		.iter()
		.map(|p| (p.value * total).floor() as usize)
		.collect();
	let mut order: Vec<usize> = (0..parts.len()).collect();
	order.sort_by(|&a, &b| {
		(parts[b].value * total)
			.fract()
			.total_cmp(&(parts[a].value * total).fract())
	});
	let start: usize = counts.iter().sum();
	for (have, i) in (start..).zip(order.iter().cycle().take(parts.len() * 2)) {
		if have >= want {
			break;
		}
		counts[*i] += 1;
	}
	counts
}

/// Builds or patches a `meter`.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let value = p.num("value");
	let th = p.obj("thresholds");
	let lvl = level(value, th.and_then(|t| t.num("warn")), th.and_then(|t| t.num("bad")));
	let next = Drawn {
		style: Style::parse(p.str("style")),
		size:  p
			.str("size")
			.filter(|s| matches!(*s, "sm" | "md" | "lg"))
			.unwrap_or("sm")
			.to_owned(),
		steps: p.count("steps").filter(|n| (1..=MAX_STEPS).contains(n)),
		parts: parts(value, p.arr("parts")),
		marks: p
			.arr("marks")
			.iter()
			.filter_map(Value::as_object)
			.filter_map(|o| {
				let p = Props(o);
				Some(Mark {
					at:    p.num("at")?.clamp(0.0, 1.0),
					tone:  p.tone().unwrap_or_default().to_owned(),
					title: p.str("title").unwrap_or_default().to_owned(),
					icon:  p.str("icon").and_then(icons::named),
				})
			})
			.collect(),
		label: p.text("label"),
		total: p.text("total"),
	};
	let still = cx.env.reduce_motion;
	let ui = &mut *cx.ui;
	let el = m.el;
	ui.set_attr(el, "role", "meter");
	ui.set_attr(el, "aria-valuemin", "0");
	ui.set_attr(el, "aria-valuemax", "100");
	let total: f64 = next.parts.iter().map(|p| p.value).sum();
	if let Some(v) = value.or_else(|| (!p.arr("parts").is_empty()).then_some(total)) {
		let pct = (v.clamp(0.0, 1.0) * 100.0).round();
		ui.set_attr(el, "aria-valuenow", format!("{pct}"));
		// The value (0–1) for sheets that redraw the meter (a chat
		// style's bar in place of the ring).
		ui.style(el).var("--sf-meter", v.clamp(0.0, 1.0));
		ui.remove_class(el, "unknown");
	} else {
		ui.remove_attr(el, "aria-valuenow");
		ui.add_class(el, "unknown");
	}
	match lvl {
		Some(l) => ui.set_attr(el, "data-level", l),
		None => ui.remove_attr(el, "data-level"),
	}
	if p.str("title").is_none() {
		let tip = tip(&next.parts);
		if tip.is_empty() {
			ui.remove_attr(el, "title");
		} else {
			ui.set_attr(el, "title", tip);
		}
	}
	let st = m.state::<Meter>();
	let first = st.drawn.is_none();
	let rebuild = st.drawn.as_ref().is_none_or(|d| {
		d.style != next.style
			|| d.size != next.size
			|| d.steps != next.steps
			|| d.marks != next.marks
			|| d.parts.len() != next.parts.len()
			|| d
				.parts
				.iter()
				.zip(&next.parts)
				.any(|(a, b)| a.token != b.token || a.hatch != b.hatch || a.label != b.label)
	});
	if rebuild {
		ui.clear_children(el);
		ui.set_attr(el, "data-style", next.style.name());
		ui.set_attr(el, "data-size", next.size.clone());
		match next.steps {
			Some(n) => ui.set_attr(el, "data-steps", n.to_string()),
			None => ui.remove_attr(el, "data-steps"),
		}
		st.cells.clear();
		st.fills = match next.style {
			Style::Bar => build_bar(ui, el, &next.parts, &next.marks),
			Style::Ring => build_ring(ui, el, &next),
			Style::Blocks => {
				let grid = ui.create(Tag::Div);
				ui.add_class(grid, "sf-mt-blocks");
				for _ in 0..next.steps.unwrap_or_else(|| block_cells(&next.size)) {
					let cell = ui.create(Tag::I);
					ui.append(grid, cell);
					st.cells.push(cell);
				}
				ui.append(el, grid);
				Vec::new()
			},
		};
		let label = ui.create(Tag::Span);
		ui.add_class(label, "sf-mt-lbl");
		ui.append(el, label);
		st.label = Some(label);
		let total = ui.create(Tag::Span);
		ui.add_class(total, "sf-mt-total");
		ui.append(el, total);
		st.total = Some(total);
	}
	let prev = if rebuild {
		None
	} else {
		st.drawn.as_ref().map(|d| d.parts.clone())
	};
	if prev.as_ref() != Some(&next.parts) || rebuild {
		let grow = first && !still;
		match next.style {
			Style::Bar => {
				fill_bar(ui, &st.fills, &next.parts, grow);
				gap_fills(ui, &st.fills, &next.parts, &next.marks);
			},
			Style::Ring => fill_ring(ui, &st.fills, &next.parts, grow),
			Style::Blocks => fill_blocks(ui, &st.cells, &next.parts),
		}
	}
	if let Some(label) = st.label
		&& st.drawn.as_ref().is_none_or(|d| d.label != next.label)
	{
		text::render(ui, label, &next.label);
		ui.toggle_class(label, "sf-hidden", next.label.is_empty());
	}
	if let Some(total) = st.total
		&& st.drawn.as_ref().is_none_or(|d| d.total != next.total)
	{
		text::render(ui, total, &next.total);
		ui.toggle_class(total, "sf-hidden", next.total.is_empty());
	}
	st.drawn = Some(next);
}

/// The color of part `part` as a CSS value, when it names a token.
fn part_color(part: &Part) -> Option<String> {
	(!part.token.is_empty() && !part.is_gap())
		.then(|| tokens::fill_color(&part.token))
		.flatten()
}

impl Part {
	/// A `token:"track"` part keeps its share and place but draws as the
	/// empty track (free space before a trailing reserved part).
	fn is_gap(&self) -> bool {
		self.token == "track"
	}
}

/// Builds a bar: the track with one element per part, then the marks (a
/// table's meter cells draw theirs with it too, `kinds::data`).
pub(crate) fn build_bar<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	parts: &[Part],
	marks: &[Mark],
) -> Vec<NodeId> {
	let track = ui.create(Tag::Div);
	ui.add_class(track, "sf-mt-track");
	let gaps = icon_gaps(marks);
	if let Some(mask) = gap_mask(&gaps, 0.0, 1.0) {
		// The rail draws the track's line so the mask spares the marks.
		ui.add_class(track, "gapped");
		let rail = ui.create(Tag::Div);
		ui.add_class(rail, "sf-mt-rail");
		ui.style(rail).text(Property::MaskImage, &mask);
		ui.append(track, rail);
	}
	let mut fills = Vec::with_capacity(parts.len());
	for (i, part) in parts.iter().enumerate() {
		let f = ui.create(Tag::Div);
		ui.toggle_class(f, "first", i == 0);
		ui.toggle_class(f, "last", i + 1 == parts.len());
		ui.add_class(
			f,
			if parts.len() > 1 || !part.token.is_empty() {
				"sf-mt-part"
			} else {
				"sf-mt-fill"
			},
		);
		ui.toggle_class(f, "hatch", part.hatch);
		ui.toggle_class(f, "gap", part.is_gap());
		if let Some(color) = part_color(part) {
			ui.style(f).text(Property::BackgroundColor, &color);
		}
		if !part.label.is_empty() {
			ui.set_attr(f, "title", part.label.clone());
		}
		ui.append(track, f);
		fills.push(f);
	}
	for mark in marks {
		let t = ui.create(Tag::Div);
		ui.add_class(t, "sf-mt-mark");
		#[expect(clippy::cast_possible_truncation, reason = "a CSS percentage")]
		let left = Length::Percent((mark.at * 100.0) as f32);
		ui.style(t).set(Property::Left, left);
		if !mark.tone.is_empty() {
			ui.set_attr(t, "data-tone", mark.tone.clone());
		}
		if !mark.title.is_empty() {
			ui.set_attr(t, "title", mark.title.clone());
		}
		if let Some(icon) = mark.icon {
			ui.add_class(t, "icon");
			chips::append_icon(ui, t, icon);
		}
		ui.append(track, t);
	}
	ui.append(el, track);
	fills
}

/// Where the bar breaks: the positions (0–1) of the marks carrying icons.
fn icon_gaps(marks: &[Mark]) -> Vec<f64> {
	marks
		.iter()
		.filter(|m| m.icon.is_some())
		.map(|m| m.at)
		.collect()
}

/// Breaks the fills for the icon marks, each in its own coordinates.
fn gap_fills<A: 'static>(ui: &mut Ui<A>, fills: &[NodeId], parts: &[Part], marks: &[Mark]) {
	let gaps = icon_gaps(marks);
	if gaps.is_empty() {
		return;
	}
	let mut at = 0.0;
	for (&f, part) in fills.iter().zip(parts) {
		let mask = gap_mask(&gaps, at, part.value);
		ui.style(f)
			.text(Property::MaskImage, mask.as_deref().unwrap_or("none"));
		at += part.value;
	}
}

/// A mask for an element spanning `from..from + span` of the track that
/// hides `--sf-mt-gap` around each of `gaps` (track positions, 0–1); `None`
/// without gaps or span.
pub fn gap_mask(gaps: &[f64], from: f64, span: f64) -> Option<String> {
	if gaps.is_empty() || span <= 0.0 {
		return None;
	}
	let mut sorted = gaps.to_vec();
	sorted.sort_by(f64::total_cmp);
	let mut mask = String::from("linear-gradient(90deg,#000");
	for g in sorted {
		let at = (g - from) / span * 100.0;
		let (lo, hi) = (
			format!("calc({at:.3}% - var(--sf-mt-gap, 14px) / 2)"),
			format!("calc({at:.3}% + var(--sf-mt-gap, 14px) / 2)"),
		);
		let _ = write!(mask, " {lo},transparent {lo},transparent {hi},#000 {hi}");
	}
	mask.push(')');
	Some(mask)
}

/// Positions the bar's parts side by side (growing from zero on `grow`).
pub(crate) fn fill_bar<A: 'static>(ui: &mut Ui<A>, fills: &[NodeId], parts: &[Part], grow: bool) {
	let mut at = 0.0;
	for (&f, part) in fills.iter().zip(parts) {
		#[expect(clippy::cast_possible_truncation, reason = "CSS percentages")]
		let (left, width) =
			(Length::Percent((at * 100.0) as f32), Length::Percent((part.value * 100.0) as f32));
		ui.style(f)
			.set(Property::Left, left)
			.set(Property::Width, width.clone());
		if grow {
			ui.animate(
				f,
				vec![frame(Property::Width, "0%"), frame(Property::Width, &width.to_string())],
				timing(),
			);
		}
		at += part.value;
	}
}

/// Builds a ring: the track circle, one arc per part and the marks as short
/// radial ticks.
fn build_ring<A: 'static>(ui: &mut Ui<A>, el: NodeId, d: &Drawn) -> Vec<NodeId> {
	let svg = ui.create(Tag::Svg);
	ui.add_class(svg, "sf-mt-ring");
	ui.set_attr(svg, "viewBox", "0 0 16 16");
	ui.set_attr(svg, "aria-hidden", "true");
	let track = circle(ui, "track");
	ui.append(svg, track);
	let mut fills = Vec::with_capacity(d.parts.len());
	for part in &d.parts {
		let arc = circle(ui, "arc");
		ui.set_attr(arc, "pathLength", 1.0);
		ui.set_attr(arc, "transform", "rotate(-90 8 8)");
		ui.toggle_class(arc, "gap", part.is_gap());
		if let Some(color) = part_color(part) {
			ui.style(arc).text(Property::Stroke, &color);
		}
		ui.append(svg, arc);
		fills.push(arc);
	}
	for mark in &d.marks {
		let a = (mark.at * 360.0 - 90.0).to_radians();
		let (s, c) = a.sin_cos();
		let (r0, r1) = (RING_R - 2.2, RING_R + 1.6);
		let line = ui.create(Tag::Line);
		ui.add_class(line, "mark");
		ui.set_attr(line, "x1", 8.0 + r0 * c);
		ui.set_attr(line, "y1", 8.0 + r0 * s);
		ui.set_attr(line, "x2", 8.0 + r1 * c);
		ui.set_attr(line, "y2", 8.0 + r1 * s);
		if !mark.tone.is_empty() {
			ui.set_attr(line, "data-tone", mark.tone.clone());
		}
		ui.append(svg, line);
	}
	ui.append(el, svg);
	fills
}

/// Appends a lone ring filled to `value` (0–1) to `parent`, for rows that
/// draw a meter inline rather than mounting the kind (an agent row's `done`).
pub(crate) fn inline_ring<A: 'static>(ui: &mut Ui<A>, parent: NodeId, value: f64) {
	let value = value.clamp(0.0, 1.0);
	let svg = ui.create(Tag::Svg);
	ui.add_class(svg, "sf-mt-ring");
	ui.set_attr(svg, "viewBox", "0 0 16 16");
	ui.set_attr(svg, "aria-hidden", "true");
	let track = circle(ui, "track");
	ui.append(svg, track);
	let arc = circle(ui, "arc");
	ui.set_attr(arc, "pathLength", 1.0);
	ui.set_attr(arc, "transform", "rotate(-90 8 8)");
	#[expect(clippy::cast_possible_truncation, reason = "a dash length")]
	let dash = CssValue::Dashes(vec![Length::Px(value as f32), Length::Px(1.0)]);
	ui.style(arc).set(Property::StrokeDasharray, dash);
	ui.toggle_class(arc, "sf-hidden", value <= 0.0);
	ui.append(svg, arc);
	ui.append(parent, svg);
}

/// A ring circle of class `class`.
fn circle<A: 'static>(ui: &mut Ui<A>, class: &str) -> NodeId {
	let c = ui.create(Tag::Circle);
	ui.add_class(c, class);
	ui.set_attr(c, "cx", 8.0);
	ui.set_attr(c, "cy", 8.0);
	ui.set_attr(c, "r", RING_R);
	c
}

/// Sets the ring's arcs end to end (sweeping from zero on `grow`).
fn fill_ring<A: 'static>(ui: &mut Ui<A>, arcs: &[NodeId], parts: &[Part], grow: bool) {
	let mut at = 0.0;
	for (&arc, part) in arcs.iter().zip(parts) {
		#[expect(clippy::cast_possible_truncation, reason = "a dash length")]
		let dash = CssValue::Dashes(vec![Length::Px(part.value as f32), Length::Px(1.0)]);
		ui.style(arc)
			.set(Property::StrokeDasharray, dash)
			.set(Property::StrokeDashoffset, -at);
		ui.toggle_class(arc, "sf-hidden", part.value <= 0.0);
		if grow {
			ui.animate(
				arc,
				vec![
					frame(Property::StrokeDasharray, "0 1"),
					frame(Property::StrokeDasharray, &format!("{} 1", part.value)),
				],
				timing(),
			);
		}
		at += part.value;
	}
}

/// Colors the block grid's cells part by part; the rest stay empty.
fn fill_blocks<A: 'static>(ui: &mut Ui<A>, cells: &[NodeId], parts: &[Part]) {
	let counts = block_counts(parts, cells.len());
	let mut it = cells.iter();
	for (part, n) in parts.iter().zip(counts) {
		let color = part_color(part);
		for &cell in it.by_ref().take(n) {
			ui.toggle_class(cell, "on", !part.is_gap());
			ui.toggle_class(cell, "hatch", part.hatch && !part.is_gap());
			let mut style = ui.style(cell);
			match &color {
				Some(c) => style.text(Property::BackgroundColor, c),
				None => style.clear(Property::BackgroundColor),
			};
			if part.label.is_empty() {
				ui.remove_attr(cell, "title");
			} else {
				ui.set_attr(cell, "title", part.label.clone());
			}
		}
	}
	for &cell in it {
		ui.remove_class(cell, "on");
		ui.remove_class(cell, "hatch");
		ui.style(cell).clear(Property::BackgroundColor);
		ui.remove_attr(cell, "title");
	}
}

/// One keyframe setting `prop` to `value`.
fn frame(prop: Property, value: &str) -> KeyframeSpec {
	KeyframeSpec { offset: None, easing: None, props: vec![(prop, value.to_owned())] }
}

/// The `meter-fill` timing.
fn timing() -> Timing {
	Timing { duration: FILL_MS, easing: stencil_kit::motion::OUT, ..Timing::default() }
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn thresholds_raise_the_level_at_or_above_each_bound() {
		assert_eq!(level(Some(0.69), Some(0.7), Some(0.9)), None);
		assert_eq!(level(Some(0.7), Some(0.7), Some(0.9)), Some("warn"));
		assert_eq!(level(Some(0.95), Some(0.7), Some(0.9)), Some("bad"));
		assert_eq!(level(None, Some(0.7), Some(0.9)), None);
		assert_eq!(level(Some(0.95), None, None), None);
	}

	#[test]
	fn parts_are_clamped_so_they_never_overfill() {
		let raw = json!([{"value": 0.6, "token": "a"}, {"value": 0.7, "token": "b"}, {"value": 0.2}]);
		let ps = parts(None, raw.as_array().unwrap());
		let values: Vec<f64> = ps.iter().map(|p| p.value).collect();
		assert!((values[0] - 0.6).abs() < 1e-9);
		assert!((values[1] - 0.4).abs() < 1e-9);
		assert!(values[2].abs() < 1e-9);
		assert!((parts(Some(1.4), &[])[0].value - 1.0).abs() < 1e-9);
	}

	#[test]
	fn block_counts_match_the_rounded_total() {
		let p = |v| Part { value: v, token: String::new(), label: String::new(), hatch: false };
		let counts = block_counts(&[p(0.333), p(0.333), p(0.334)], 50);
		assert_eq!(counts.iter().sum::<usize>(), 50);
		let counts = block_counts(&[p(0.014), p(0.014)], 50);
		assert_eq!(counts.iter().sum::<usize>(), 1);
		assert_eq!(block_counts(&[p(0.0)], 20), vec![0]);
	}
}
