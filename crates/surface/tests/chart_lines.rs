//! The `chart` kind's lines, areas, donuts and scatters: where points land in
//! the domain, what their tooltips say, gaps, clamping, live updates and the
//! scatter's frontier and clicks.

use serde_json::{Value, json};
use stencil_ui::NodeId;

use crate::support::Pane;

/// A pane showing `charts` in `main`.
fn pane(charts: Value) -> Pane {
	let mut pane = Pane::new();
	pane.frame(json!([["add", "main", "s1", null, {"id": "main", "k": "col", "c": charts}]]));
	pane.sync();
	pane
}

/// The elements matching `selector`.
fn all(pane: &Pane, selector: &str) -> Vec<NodeId> {
	pane.app.ui.query_all(selector).expect("a selector")
}

/// Custom property `name` of `el` as a number.
fn var(pane: &Pane, el: NodeId, name: &str) -> f64 {
	let text = pane
		.app
		.ui
		.node(el)
		.style()
		.computed
		.var(name)
		.expect("set");
	text.trim().parse().expect("a number")
}

/// Attribute `name` of `el`.
fn attr(pane: &Pane, el: NodeId, name: &str) -> Option<String> {
	pane
		.app
		.ui
		.attr(el, name)
		.and_then(|v| v.text())
		.map(|t| t.to_string())
}

/// The text of every element matching `selector`.
fn texts(pane: &Pane, selector: &str) -> Vec<String> {
	all(pane, selector)
		.into_iter()
		.map(|el| pane.app.ui.text_content(el))
		.collect()
}

/// The tooltips of every element matching `selector`.
fn titles(pane: &Pane, selector: &str) -> Vec<String> {
	all(pane, selector)
		.into_iter()
		.map(|el| attr(pane, el, "title").unwrap_or_default())
		.collect()
}

/// `--v` of every element matching `selector`, rounded to 1e-6.
fn heights(pane: &Pane, selector: &str) -> Vec<f64> {
	all(pane, selector)
		.into_iter()
		.map(|el| (var(pane, el, "--v") * 1e6).round() / 1e6)
		.collect()
}

#[test]
fn a_line_rounds_its_domain_up_breaks_at_gaps_and_labels_its_last_value() {
	let pane =
		pane(json!([{"id": "ln", "k": "chart", "p": {"kind": "line", "unit": "ms", "series": [
			{"value": 50, "label": "Mon"},
			{"value": 100, "label": "Tue"},
			{"value": null, "label": "Wed"},
			{"value": 150, "label": "Thu", "title": "deploy"},
			{"value": 182, "label": "Fri"},
		]}}]));
	// 182 rounds up to a top of 200: the last point sits under it.
	assert_eq!(heights(&pane, "[data-id=\"ln\"] .end"), [0.91]);
	assert_eq!(texts(&pane, "[data-id=\"ln\"] .lv"), ["182 ms"]);
	// A band per point, none for the gap; an item's `title` is its tooltip.
	assert_eq!(heights(&pane, "[data-id=\"ln\"] .col .pd"), [0.25, 0.5, 0.75, 0.91]);
	assert_eq!(titles(&pane, "[data-id=\"ln\"] .col"), [
		"Mon · 50 ms",
		"Tue · 100 ms",
		"deploy",
		"Fri · 182 ms"
	]);
	assert_eq!(texts(&pane, "[data-id=\"ln\"] .xl .x"), ["Mon", "Tue", "Wed", "Thu", "Fri"]);
	// Once laid out, the line is drawn in the plot's px, in two runs around the
	// gap, over its soft area.
	let svg = all(&pane, "[data-id=\"ln\"] .sv")[0];
	let view = attr(&pane, svg, "viewBox").expect("a viewBox");
	let height: f64 = view
		.split(' ')
		.next_back()
		.and_then(|h| h.parse().ok())
		.expect("a height");
	assert!((height - 112.0).abs() < 0.5, "{view}");
	let line = attr(&pane, all(&pane, "[data-id=\"ln\"] .st")[0], "d").expect("a line");
	assert!(line.starts_with("M0.0 "), "{line}");
	assert_eq!(line.matches('M').count(), 2, "{line}");
	let area = attr(&pane, all(&pane, "[data-id=\"ln\"] .fa")[0], "d").expect("an area");
	assert_eq!(area.matches('Z').count(), 2, "{area}");
}

#[test]
fn min_and_max_fix_a_line_domain_and_clamp_what_falls_outside() {
	let pane = pane(json!([
		{"id": "ln", "k": "chart", "p": {"kind": "area", "min": 100, "max": 200,
			"series": [50, 150, 250], "marks": [{"value": 175, "title": "target"}]}},
		{"id": "flat", "k": "chart", "p": {"kind": "line", "series": [0, 0, 0], "last": false}},
	]));
	assert_eq!(heights(&pane, "[data-id=\"ln\"] .col .pd"), [0.0, 0.5, 1.0]);
	assert_eq!(heights(&pane, "[data-id=\"ln\"] .end"), [1.0]);
	assert_eq!(heights(&pane, "[data-id=\"ln\"] .mk"), [0.75]);
	assert_eq!(titles(&pane, "[data-id=\"ln\"] .col"), ["50", "150", "250"]);
	// No domain (all zero): every point on the baseline; `last: false` drops the
	// label.
	assert_eq!(heights(&pane, "[data-id=\"flat\"] .col .pd"), [0.0, 0.0, 0.0]);
	assert!(all(&pane, "[data-id=\"flat\"] .lv").is_empty());
}

#[test]
fn several_series_get_a_legend_and_share_one_domain_and_tooltip_per_point() {
	let mut pane = pane(json!([{"id": "ms", "k": "chart", "p": {"kind": "line", "unit": "ms",
	"labels": ["Mon", "Tue", "Wed"],
	"series": [
		{"label": "p50", "token": "success", "values": [10, 12, null]},
		{"label": "p95", "values": [40, 45, 50]},
	]}}]));
	assert_eq!(texts(&pane, "[data-id=\"ms\"] .lg .lgi .t"), ["p50", "p95"]);
	assert_eq!(all(&pane, "[data-id=\"ms\"] .st").len(), 2);
	assert!(all(&pane, "[data-id=\"ms\"] .fa").is_empty(), "several lines draw no area");
	assert!(all(&pane, "[data-id=\"ms\"] .lv").is_empty(), "no last-value label");
	assert_eq!(titles(&pane, "[data-id=\"ms\"] .col"), [
		"Mon · p50 10 ms · p95 40 ms",
		"Tue · p50 12 ms · p95 45 ms",
		"Wed · p95 50 ms"
	]);
	// 50 rounds up to 60; p50 ends where its values stop.
	let ends = all(&pane, "[data-id=\"ms\"] .end");
	assert_eq!(heights(&pane, "[data-id=\"ms\"] .end"), [0.2, 0.833333]);
	assert_eq!([var(&pane, ends[0], "--x"), var(&pane, ends[1], "--x")], [0.5, 1.0]);

	pane.frame(json!([["set", "ms", {"kind": "area"}]]));
	pane.sync();
	assert_eq!(all(&pane, "[data-id=\"ms\"] .fa").len(), 2, "an area fills every series");
}

/// A live series keeps its drawn line, so the draw-on plays once.
#[test]
fn a_line_update_keeps_its_drawn_parts() {
	let mut pane =
		pane(json!([{"id": "ln", "k": "chart", "p": {"kind": "line", "series": [1, 2, 3]}}]));
	let before = all(&pane, "[data-id=\"ln\"] .st");
	pane.frame(json!([["set", "ln", {"series": [1, 2, 3, 4]}]]));
	pane.sync();
	assert_eq!(all(&pane, "[data-id=\"ln\"] .st"), before);
	assert_eq!(all(&pane, "[data-id=\"ln\"] .col").len(), 4);
	assert_eq!(texts(&pane, "[data-id=\"ln\"] .lv"), ["4"]);
	// Another shape (two series) rebuilds it.
	pane.frame(json!([["set", "ln", {"series": [{"values": [1, 2]}, {"values": [2, 1]}]}]]));
	pane.sync();
	assert_eq!(all(&pane, "[data-id=\"ln\"] .st").len(), 2);
	assert_eq!(all(&pane, "[data-id=\"ln\"] .lgi").len(), 2);
}

/// A point's hover column keeps its element as the series moves on, so the
/// tooltip under the pointer stays and reads the new value.
#[test]
fn a_line_update_keeps_its_hover_columns_and_retitles_them() {
	let mut pane =
		pane(json!([{"id": "ln", "k": "chart", "p": {"kind": "line", "series": [1, 2, 3]}}]));
	let before = all(&pane, "[data-id=\"ln\"] .col");
	assert_eq!(before.len(), 3);
	pane.frame(json!([["set", "ln", {"series": [1, 5, 3, 4]}]]));
	pane.sync();
	let after = all(&pane, "[data-id=\"ln\"] .col");
	assert_eq!(after.len(), 4);
	assert_eq!(after[..3], before[..]);
	let title = attr(&pane, after[1], "title").expect("a tooltip");
	assert!(title.ends_with('5'), "{title}");
}

/// A heatmap's cells keep their elements through new values, each taking
/// its new level.
#[test]
fn a_heatmap_update_keeps_its_cells_and_relevels_them() {
	let mut pane = pane(json!([{"id": "hm", "k": "chart", "p": {"kind": "heatmap",
		"rows": ["a", "b"], "cells": [[0, 4], [4, 4]]}}]));
	let before = all(&pane, "[data-id=\"hm\"] .c");
	let level = attr(&pane, before[0], "data-l");
	pane.frame(json!([["set", "hm", {"cells": [[4, 4], [4, 4]]}]]));
	pane.sync();
	assert_eq!(all(&pane, "[data-id=\"hm\"] .c"), before);
	assert_ne!(attr(&pane, before[0], "data-l"), level);
	assert_eq!(attr(&pane, before[0], "data-l"), attr(&pane, before[1], "data-l"));
}

#[test]
fn a_donut_splits_its_ring_by_share_and_totals_in_the_middle() {
	let mut pane = pane(json!([{"id": "dn", "k": "chart", "p": {"kind": "donut",
	"caption": "requests",
	"series": [
		{"label": "api", "value": 552},
		{"label": "web", "value": 288},
		{"label": "worker", "value": 216},
		{"label": "cron", "value": 144},
		{"label": "idle", "value": 0},
	]}}]));
	assert_eq!(texts(&pane, "[data-id=\"dn\"] .tot"), ["1.2k"]);
	assert_eq!(texts(&pane, "[data-id=\"dn\"] .cap"), ["requests"]);
	assert_eq!(texts(&pane, "[data-id=\"dn\"] .lr .t"), ["api", "web", "worker", "cron", "idle"]);
	assert_eq!(texts(&pane, "[data-id=\"dn\"] .lr .v"), ["552", "288", "216", "144", "0"]);
	let segs = all(&pane, "[data-id=\"dn\"] .sg");
	assert_eq!(attr(&pane, segs[0], "title").as_deref(), Some("api · 552 · 46%"));
	assert_eq!(attr(&pane, segs[4], "title").as_deref(), Some("idle · 0 · 0%"));
	// A zero segment draws nothing; the rest are long enough for round caps.
	assert!(pane.app.ui.has_class(segs[4], "off"));
	let ring = all(&pane, "[data-id=\"dn\"] .dv")[0];
	assert!(pane.app.ui.has_class(ring, "rd"));
	// Each segment is its share less the gap and its caps (12 units wide on a
	// radius of 40).
	let caps = 12.0 / (std::f64::consts::TAU * 40.0) * 100.0;
	let dashes: Vec<f64> = segs[..4]
		.iter()
		.map(|&s| {
			let a = attr(&pane, s, "stroke-dasharray").expect("a dash");
			a.split(' ')
				.next()
				.and_then(|d| d.parse().ok())
				.expect("a number")
		})
		.collect();
	for (dash, share) in dashes.iter().zip([46.0, 24.0, 18.0, 12.0]) {
		assert!((dash - (share - 1.2 - caps)).abs() < 0.01, "{dash} for {share}");
	}

	pane.frame(json!([["set", "dn", {"total": "≈1.2k", "caption": ""}]]));
	pane.sync();
	assert_eq!(texts(&pane, "[data-id=\"dn\"] .tot"), ["≈1.2k"]);
	assert!(
		pane
			.app
			.ui
			.has_class(all(&pane, "[data-id=\"dn\"] .cap")[0], "off")
	);
	// Nothing to share: an empty ring, a zero total.
	pane.frame(json!([["set", "dn", {"series": [], "total": null}]]));
	pane.sync();
	assert!(all(&pane, "[data-id=\"dn\"] .sg").is_empty());
	assert_eq!(texts(&pane, "[data-id=\"dn\"] .tot"), ["0"]);
}

#[test]
fn a_scatter_dims_what_its_frontier_beats_and_a_click_selects_the_dot() {
	let mut pane = pane(json!([{"id": "ch", "k": "chart", "p": {
		"kind": "scatter", "frontier": "up-left", "xLog": true,
		"points": [
			{"id": "a", "x": 1, "y": 10},
			{"id": "b", "x": 2, "y": 20},
			{"id": "c", "x": 4, "y": 15},
			{"id": "d", "x": 8, "y": 30},
			{"id": "free", "x": 0, "y": 50},
			{"x": 16, "y": 5},
		],
	}}]));
	let dots = all(&pane, ".pt");
	// `free` has no place on a log axis.
	assert_eq!(dots.len(), 5);
	let dim: Vec<bool> = dots
		.iter()
		.map(|&d| pane.app.ui.has_class(d, "dim"))
		.collect();
	assert_eq!(dim, [false, false, true, false, true]);
	// The dots pop in from nothing; a click lands once they are drawn.
	pane.now += 1000.0;
	pane.sync();
	pane.events();
	pane.click(dots[2]);
	assert_eq!(pane.events(), [json!({"ev": "select", "id": "ch", "item": "c", "sf": "s1"})]);
	// A point without an `id` sends nothing.
	pane.click(dots[4]);
	assert_eq!(pane.events(), Vec::<Value>::new());
}
