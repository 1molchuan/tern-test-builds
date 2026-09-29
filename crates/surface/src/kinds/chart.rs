//! `chart`: series data drawn natively, the usage
//! heatmap and app dashboards.
//!
//! DOM:
//! - `div.sf-chart[data-kind][data-size](role=figure)`, the fill colour in
//!   `--chart-c` (the `token` prop through the program palette).
//! - heatmap: `div.hm > [div.mls > span.ml (month labels, placed by `--at` =
//!   column index), div.grid > [div.rls > span.rl (row labels), div.wk (one per
//!   column, `--x` = its index for the column-staggered fade-in) >
//!   span.c[data-l=n|0..4] (titled with its tip)]]`: flex rows and columns, no
//!   grid placement.
//! - bars/spark: `div.bars > span.b` with `--v` = the value over the max,
//!   titled.
//! - `div.sum`: the summary line.
//!
//! The whole chart is rebuilt when its props change; charts are small
//! (a year heatmap is 371 cells) and change rarely.

use serde_json::Value;
use stencil_term::Node;
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	props::Props,
	text::{self, Span},
	tokens,
	view::{Cx, Mounted, Pass},
};

/// Builds or rebuilds a chart.
pub fn render_chart<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let ui = &mut *cx.ui;
	let el = m.el;
	ui.clear_children(el);
	let kind: &'static str = match p.str("kind") {
		Some("bars") => "bars",
		Some("spark") => "spark",
		_ => "heatmap",
	};
	ui.set_attr(el, "data-kind", kind);
	ui.set_attr(el, "data-size", p.str("size").unwrap_or("md").to_owned());
	ui.set_attr(el, "role", "figure");
	let color = match p.str("token") {
		None | Some("accent") => "var(--sf-p-accent, var(--accent))".to_owned(),
		Some(token) => tokens::program_color(token).unwrap_or_else(|| "var(--accent)".to_owned()),
	};
	ui.set_style_prop(el, "--chart-c", &color);
	if kind == "heatmap" {
		heatmap(ui, el, p);
	} else {
		bars(ui, el, p);
	}
	let summary = p.text("summary");
	if summary.is_empty() {
		ui.remove_attr(el, "aria-label");
	} else {
		ui.set_attr(el, "aria-label", text::plain(&summary));
		let sum = ui.create(Tag::Div);
		ui.add_class(sum, "sum");
		text::render(ui, sum, &summary);
		ui.append(el, sum);
	}
}

/// The intensity step of a 0–1 value: 0 for none, then four steps of the fill.
fn level(v: f64) -> u8 {
	match v {
		v if v <= 0.0 => 0,
		v if v <= 0.25 => 1,
		v if v <= 0.5 => 2,
		v if v <= 0.75 => 3,
		_ => 4,
	}
}

/// Appends a `span.<class>` with plain text.
fn label<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str, content: &str) -> NodeId {
	let s = ui.create(Tag::Span);
	ui.add_class(s, class);
	text::render(ui, s, &[Span::plain(content)]);
	ui.append(parent, s);
	s
}

/// Draws the heatmap grid.
fn heatmap<A: 'static>(ui: &mut Ui<A>, el: NodeId, p: Props<'_>) {
	let cells = p.arr("cells");
	let tips = p.arr("tips");
	let rows = p.arr("rows");
	let ncols = cells
		.iter()
		.map(|r| r.as_array().map_or(0, Vec::len))
		.max()
		.unwrap_or(0);
	let hm = ui.create(Tag::Div);
	ui.add_class(hm, "hm");
	ui.append(el, hm);
	let mls = ui.create(Tag::Div);
	ui.add_class(mls, "mls");
	ui.append(hm, mls);
	for col in p.arr("cols") {
		let (Some(at), Some(text)) =
			(col.get("at").and_then(Value::as_u64), col.get("label").and_then(Value::as_str))
		else {
			continue;
		};
		let ml = label(ui, mls, "ml", text);
		ui.set_style_prop(ml, "--at", &at.to_string());
	}
	let grid = ui.create(Tag::Div);
	ui.add_class(grid, "grid");
	ui.append(hm, grid);
	let rls = ui.create(Tag::Div);
	ui.add_class(rls, "rls");
	ui.append(grid, rls);
	for y in 0..cells.len() {
		label(ui, rls, "rl", rows.get(y).and_then(Value::as_str).unwrap_or(""));
	}
	for x in 0..ncols {
		let wk = ui.create(Tag::Div);
		ui.add_class(wk, "wk");
		ui.set_style_prop(wk, "--x", &x.to_string());
		ui.append(grid, wk);
		for (y, row) in cells.iter().enumerate() {
			let c = ui.create(Tag::Span);
			ui.add_class(c, "c");
			let l = match row.get(x) {
				Some(v) => v
					.as_f64()
					.map_or_else(|| "n".to_owned(), |v| level(v).to_string()),
				None => "n".to_owned(),
			};
			ui.set_attr(c, "data-l", l);
			if let Some(tip) = tips.get(y).and_then(|t| t.get(x)).and_then(Value::as_str) {
				ui.set_attr(c, "title", tip.to_owned());
			}
			ui.append(wk, c);
		}
	}
}

/// Draws a bar series (`bars`) or a sparkline of thin bars (`spark`).
fn bars<A: 'static>(ui: &mut Ui<A>, el: NodeId, p: Props<'_>) {
	let series = p.arr("series");
	let max = series
		.iter()
		.filter_map(|s| s.get("value").and_then(Value::as_f64))
		.fold(0.0_f64, f64::max);
	let box_ = ui.create(Tag::Div);
	ui.add_class(box_, "bars");
	ui.append(el, box_);
	for (i, s) in series.iter().enumerate() {
		let v = s.get("value").and_then(Value::as_f64).unwrap_or(0.0);
		let b = ui.create(Tag::Span);
		ui.add_class(b, "b");
		let frac = if max > 0.0 {
			(v / max).clamp(0.0, 1.0)
		} else {
			0.0
		};
		ui.set_style_prop(b, "--v", &format!("{frac:.4}"));
		ui.set_style_prop(b, "--x", &i.to_string());
		let title = s
			.get("title")
			.and_then(Value::as_str)
			.or_else(|| s.get("label").and_then(Value::as_str));
		if let Some(title) = title {
			ui.set_attr(b, "title", title.to_owned());
		}
		ui.append(box_, b);
	}
}

#[cfg(test)]
mod tests {
	use super::level;

	#[test]
	fn heatmap_levels_split_into_four_steps_above_zero() {
		// Senders quantize to quarters (level / 4): each quarter is its own step.
		assert_eq!([0.0, 0.25, 0.5, 0.75, 1.0].map(level), [0, 1, 2, 3, 4]);
		assert_eq!([0.1, 0.3, 0.6, 0.9].map(level), [1, 2, 3, 4]);
	}
}
