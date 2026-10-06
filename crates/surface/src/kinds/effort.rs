//! `effort`: the thinking-effort glyph of omp's composer chip.
//!
//! A ring fills
//! clockwise one rung per level (`off` empty … `xhigh` five sixths), in the
//! level's `thinking<Level>` color; at `max` it closes and catches fire, a
//! crown of flames rising off the ring with an ember inside, both flickering.
//! Any other level (`auto` before it resolves) is a dashed empty ring.
//!
//! Level changes sweep the arc and cross-fade the fire (CSS transitions);
//! the first show sweeps from empty. Reduced motion, `.sf-still` and
//! `.sf-paused` hold the fire still.
//!
//! DOM: `span.sf-effort[data-level](role=meter) > svg.sf-eff >
//! [defs > linearGradient#fire, path.crown, circle.track, circle.arc,
//! circle.blaze, path.ember]`.

use stencil_term::Node;
use stencil_ui::{
	HasUi, NodeId, Tag, Ui,
	anim::{KeyframeSpec, Timing},
	css::{Length, Property, Value},
};

use crate::{
	props::Props,
	tokens,
	view::{Cx, Mounted, Pass},
};

/// The effort ladder, emptiest first: a level's index is how many sixths of
/// the ring it fills, beside the palette token that colors it.
const LADDER: [(&str, &str); 7] = [
	("off", "thinkingOff"),
	("minimal", "thinkingMinimal"),
	("low", "thinkingLow"),
	("medium", "thinkingMedium"),
	("high", "thinkingHigh"),
	("xhigh", "thinkingXhigh"),
	("max", "thinkingMax"),
];
/// Ring radius in the 16-unit view box.
const R: f64 = 5.25;
/// The flames over the ring's upper half; their base runs along the ring's
/// center line, under its stroke.
const CROWN: &str = "M2.8 7.27C1.4 5.4 2 3 3.3 1.3C4.1 .3 4.4-.9 4.1-2.4C6.2-1.2 7.3.4 7.3 \
                     1.8C8.2 1.1 8.8.1 8.9-1C10.8.3 11.7 1.9 11.6 3.2C12.2 2.9 12.7 2.4 13.1 \
                     1.8C14.2 3.4 14.3 5.4 13.2 7.27A5.25 5.25 0 0 0 2.8 7.27Z";
/// The flame inside the ring.
const EMBER: &str = "M8 11.2C6.6 11.2 5.9 10.1 6.2 8.9C6.4 9.4 6.8 9.6 7.2 9.6C7 8.3 7.6 7.1 8.9 \
                     6.5C8.7 7.7 10.1 8.4 9.9 9.8C9.8 10.6 9 11.2 8 11.2Z";
/// Duration of the first sweep, in ms.
const SWEEP_MS: f64 = 600.0;

/// A drawn glyph: the kind's mounted state, or the view's for a glyph it
/// draws itself (the composer bar's merged level, [`crate::bar`]).
#[derive(Default)]
pub(crate) struct Glyph {
	/// The level arc.
	arc:   Option<NodeId>,
	/// The level last drawn.
	level: Option<String>,
}

/// The rung (0–6) and color token of `level`, `None` off the ladder.
fn rung(level: &str) -> Option<(usize, &'static str)> {
	LADDER
		.iter()
		.position(|(l, _)| *l == level)
		.map(|i| (i, LADDER[i].1))
}

/// Builds or patches an `effort` glyph.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	if p.str("aria").is_none() {
		cx.ui.set_attr(m.el, "aria-label", "Thinking effort");
	}
	paint(cx.ui, m.el, m.state::<Glyph>(), p.str("level").unwrap_or_default(), cx.env.reduce_motion);
}

/// Draws glyph `el` at `level` (built on the first call, `st` keeping what
/// it drew): the arc sweeps in from empty on its first show unless `still`.
pub(crate) fn paint<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	st: &mut Glyph,
	level: &str,
	still: bool,
) {
	let arc = if let Some(arc) = st.arc {
		arc
	} else {
		let arc = build(ui, el);
		st.arc = Some(arc);
		arc
	};
	if st.level.as_deref() == Some(level) {
		return;
	}
	let first = st.level.is_none();
	st.level = Some(level.to_owned());
	let step = rung(level);
	ui.set_attr(el, "data-level", level.to_owned());
	ui.toggle_class(el, "unknown", step.is_none());
	ui.set_attr(el, "role", "meter");
	ui.set_attr(el, "aria-valuemin", "0");
	ui.set_attr(el, "aria-valuemax", (LADDER.len() - 1).to_string());
	ui.set_attr(el, "aria-valuetext", level.to_owned());
	let (n, token) = step.unwrap_or((0, "thinkingOff"));
	ui.set_attr(el, "aria-valuenow", n.to_string());
	let frac = n as f32 / (LADDER.len() - 1) as f32;
	let dash = format!("{frac} 1");
	ui.style(arc)
		.set(Property::StrokeDasharray, Value::Dashes(vec![Length::Px(frac), Length::Px(1.0)]))
		.text(Property::Stroke, &tokens::fill_color(token).unwrap_or_default());
	ui.toggle_class(arc, "sf-hidden", n == 0);
	if first && !still && n > 0 {
		ui.animate(
			arc,
			vec![frame(Property::StrokeDasharray, "0 1"), frame(Property::StrokeDasharray, &dash)],
			Timing { duration: SWEEP_MS, easing: stencil_kit::motion::OUT, ..Timing::default() },
		);
	}
}

/// Builds the glyph's SVG into `el` (see the module docs); returns the arc.
fn build<A: 'static>(ui: &mut Ui<A>, el: NodeId) -> NodeId {
	let svg = ui.create(Tag::Svg);
	ui.add_class(svg, "sf-eff");
	ui.set_attr(svg, "viewBox", "0 0 16 16");
	ui.set_attr(svg, "aria-hidden", "true");
	let defs = ui.create(Tag::Defs);
	let grad = ui.create(Tag::LinearGradient);
	ui.set_attr(grad, "id", "fire");
	ui.set_attr(grad, "gradientUnits", "userSpaceOnUse");
	for (attr, v) in [("x1", 0.0), ("y1", 14.0), ("x2", 0.0), ("y2", -3.0)] {
		ui.set_attr(grad, attr, v);
	}
	for (class, offset) in [("lo", 0.0), ("hi", 1.0)] {
		let stop = ui.create(Tag::Stop);
		ui.add_class(stop, class);
		ui.set_attr(stop, "offset", offset);
		ui.append(grad, stop);
	}
	ui.append(defs, grad);
	ui.append(svg, defs);
	let crown = path(ui, "crown", CROWN);
	ui.append(svg, crown);
	let track = circle(ui, "track");
	ui.append(svg, track);
	let arc = circle(ui, "arc");
	ui.set_attr(arc, "pathLength", 1.0);
	ui.set_attr(arc, "transform", "rotate(-90 8 8)");
	ui.append(svg, arc);
	let blaze = circle(ui, "blaze");
	ui.set_attr(blaze, "stroke", "url(#fire)");
	ui.append(svg, blaze);
	let ember = path(ui, "ember", EMBER);
	ui.append(svg, ember);
	ui.append(el, svg);
	arc
}

/// A ring circle of class `class`.
fn circle<A: 'static>(ui: &mut Ui<A>, class: &str) -> NodeId {
	let c = ui.create(Tag::Circle);
	ui.add_class(c, class);
	ui.set_attr(c, "cx", 8.0);
	ui.set_attr(c, "cy", 8.0);
	ui.set_attr(c, "r", R);
	c
}

/// A path of class `class` drawing `d`, filled with the fire.
fn path<A: 'static>(ui: &mut Ui<A>, class: &str, d: &'static str) -> NodeId {
	let p = ui.create(Tag::Path);
	ui.add_class(p, class);
	ui.set_attr(p, "d", d);
	ui.set_attr(p, "fill", "url(#fire)");
	p
}

/// One keyframe setting `prop` to `value`.
fn frame(prop: Property, value: &str) -> KeyframeSpec {
	KeyframeSpec { offset: None, easing: None, props: vec![(prop, value.to_owned())] }
}
