//! `effort`: the thinking-effort glyph of omp's composer chip.
//!
//! A ring fills
//! clockwise one rung per level (`off` empty … `xhigh` five sixths), in the
//! level's `thinking<Level>` color; at `max` it closes and catches fire, a
//! crown of flames rising off the ring with an ember inside, both flickering.
//! Any other level (`auto` before it resolves) is a dashed empty ring.
//!
//! Level changes sweep the arc and cross-fade the fire (CSS transitions);
//! the first show sweeps from empty. `.sf-paused` holds the fire still.
//!
//! DOM: `span.sf-effort[data-level](role=meter) > svg.sf-eff >
//! [defs > linearGradient#fire, path.crown, circle.track, circle.arc,
//! circle.blaze, path.ember]`.
//!
//! On a phone the composer's effort chip (its `effort` part, or the glyph
//! folded into its `model` part) no longer cycles the level: a tap, or a
//! press dragged across, opens a pull-down of the [`LEVELS`] growing from
//! the chip (`div.sf-eff-pull > [div.sf-eff-scrim, div.sf-eff-menu >
//! div.sf-eff-opt[data-v]…]` in the glyph), the selection haptic on each
//! level crossed; a pick (or the release over one) sets it with the chip's
//! `thinking.set` action (the level as `value`). Styles:
//! `omp-phone-pickers.css`.

use stencil_i18n::tr;
use stencil_term::{Document, Kind, Node, surface::part};
use stencil_ui::{
	Event, EventKind, HasUi, NodeId, PointerButton, SvgElement, Tag, Ui,
	anim::{KeyframeSpec, Timing},
	css::{Length, Property, Value},
};

use crate::{
	Haptic,
	kinds::chips,
	props::Props,
	tokens,
	view::{self, Cx, FitWhen, Mounted, Output, Pass, State},
};

/// The levels a phone picks from: omp's name and the short label, `auto`
/// first.
pub(crate) const LEVELS: [(&str, &str); 7] = [
	("auto", "auto"),
	("off", "off"),
	("minimal", "min"),
	("low", "low"),
	("medium", "med"),
	("high", "high"),
	("xhigh", "xhigh"),
];

/// The action on the effort chip that sets the session's thinking `level`
/// (`act=value`: omp hears `thinking.set` with the level as `value`).
pub(crate) fn set_act(level: &str) -> String {
	format!("thinking.set={level}")
}

/// The composer's effort chip and the session's thinking level: the node
/// whose actions run it (the composer's `effort` part, or the `effort` glyph
/// folded into its `model` part) and its `level`; `None` without one.
pub(crate) fn session(st: &State, doc: &Document) -> Option<(String, String)> {
	let bar = view::composer_bar(st, doc)?;
	let glyph_level = |n: &Node| Props(n.props()).str("level").map(str::to_owned);
	for n in doc.children(bar) {
		match part::composer(n) {
			Some("effort") => {
				let level = doc
					.children(n)
					.find(|k| k.kind() == Kind::Effort)
					.and_then(glyph_level)?;
				return Some((n.id().to_owned(), level));
			},
			Some("model") => {
				if let Some(g) = doc.children(n).find(|k| k.kind() == Kind::Effort) {
					return Some((g.id().to_owned(), glyph_level(g)?));
				}
			},
			_ => {},
		}
	}
	None
}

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
	/// The phone's pull-down, once hooked to the chip.
	pull:  Option<Pull>,
}

/// The phone's level pull-down on the composer's effort chip.
#[derive(Clone, Debug)]
struct Pull {
	/// The node whose `thinking.set` action sets the level.
	node:  String,
	/// The chip's element.
	chip:  NodeId,
	root:  NodeId,
	opts:  Vec<NodeId>,
	open:  bool,
	/// The press under way opened it (its click keeps it open).
	fresh: bool,
	held:  bool,
	/// The level under a press dragged across the menu.
	hover: Option<usize>,
}

/// Whether `level` is a rung of the ring's ladder (`off` … `max`).
pub(crate) fn on_ladder(level: &str) -> bool {
	rung(level).is_some()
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
		cx.ui
			.set_attr(m.el, "aria-label", tr!("effort.thinking_effort"));
	}
	paint(cx.ui, m.el, m.state::<Glyph>(), p.str("level").unwrap_or_default(), false);
	if cx.env.phone {
		// After layout the glyph sits in its chip: [`fit`] hooks the pull-down.
		m.fit = Some(FitWhen::default());
		let glyph = m.state::<Glyph>();
		if let Some(pull) = &glyph.pull {
			let level = glyph.level.clone().unwrap_or_default();
			mark(cx.ui, pull, &level);
		}
	}
}

/// On a phone, hooks the level pull-down to the composer's effort chip this
/// glyph sits in (once).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	if !cx.env.phone || m.get::<Glyph>().is_some_and(|g| g.pull.is_some()) {
		return;
	}
	let doc = cx.doc();
	let Some(parent) = node.parent().and_then(|p| doc.get(p)) else {
		return;
	};
	let (chip_node, chip) = match part::composer(parent) {
		Some("effort") => {
			let Some(el) = cx.st.nodes.get(parent.id()).map(|pm| pm.el) else {
				return;
			};
			(parent.id().to_owned(), el)
		},
		Some("model") => (node.id().to_owned(), m.el),
		_ => return,
	};
	let ui = &mut *cx.ui;
	let root = ui.create(Tag::Div);
	ui.add_class(root, "sf-eff-pull");
	ui.add_class(root, "sf-hidden");
	let scrim = ui.create(Tag::Div);
	ui.add_class(scrim, "sf-eff-scrim");
	ui.append(root, scrim);
	let menu = ui.create(Tag::Div);
	ui.add_class(menu, "sf-eff-menu");
	ui.set_attr(menu, "role", "menu");
	ui.set_attr(menu, "aria-label", tr!("effort.thinking_level"));
	ui.append(root, menu);
	let opts = LEVELS
		.iter()
		.rev()
		.map(|(level, short)| {
			let o = ui.create(Tag::Div);
			ui.add_class(o, "sf-eff-opt");
			ui.set_attr(o, "role", "menuitemradio");
			ui.set_attr(o, "data-v", *level);
			let dot = ui.create(Tag::I);
			let token = rung(level).map_or("thinkingOff", |(_, t)| t);
			ui.style(dot)
				.text(Property::Background, &tokens::fill_color(token).unwrap_or_default());
			ui.append(o, dot);
			let l = ui.create(Tag::Span);
			ui.add_class(l, "l");
			ui.append_text(l, short);
			ui.append(o, l);
			let ck = ui.create(Tag::Span);
			ui.add_class(ck, "ck");
			chips::append_icon(ui, ck, stencil_tern_icons::Icon::Check);
			ui.append(o, ck);
			ui.append(menu, o);
			o
		})
		.collect();
	ui.append(m.el, root);
	let glyph = m.state::<Glyph>();
	let pull = Pull {
		node: chip_node,
		chip,
		root,
		opts,
		open: false,
		fresh: false,
		held: false,
		hover: None,
	};
	mark(ui, &pull, glyph.level.as_deref().unwrap_or_default());
	glyph.pull = Some(pull);
	let id = node.id().to_owned();
	for kind in [
		EventKind::PointerDown,
		EventKind::PointerMove,
		EventKind::PointerUp,
		EventKind::PointerCancel,
		EventKind::Click,
	] {
		let rc = std::rc::Rc::clone(cx.rc);
		let id = id.clone();
		cx.ui.on_capture(chip, kind, move |app: &mut A, ev| {
			let Ok(mut st) = rc.try_borrow_mut() else {
				return;
			};
			press(&mut st, app.ui(), ev, &id);
		});
	}
}

/// Checks `level`'s option.
fn mark<A: 'static>(ui: &mut Ui<A>, pull: &Pull, level: &str) {
	for &o in &pull.opts {
		let on = ui
			.attr(o, "data-v")
			.and_then(|v| v.text())
			.is_some_and(|v| v == level);
		ui.toggle_class(o, "on", on);
		ui.set_attr(o, "aria-checked", if on { "true" } else { "false" });
	}
}

/// The pointer on the effort chip (phone): a press opens the pull-down, a
/// drag across it lights each level (a selection haptic each), a release or
/// tap over one sets it; a tap outside closes it.
fn press<A: 'static>(st: &mut State, ui: &mut Ui<A>, ev: &mut Event, id: &str) {
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let glyph = m.state::<Glyph>();
	let Some(pull) = &mut glyph.pull else {
		return;
	};
	let at = |ui: &mut Ui<A>, pull: &Pull, ev: &Event| {
		pull.opts.iter().position(|&o| {
			let r = ui.rect(o);
			ev.x >= r.x && ev.x < r.x + r.w && ev.y >= r.y && ev.y < r.y + r.h
		})
	};
	let inside = ui.inclusive_ancestors(ev.target).any(|n| n == pull.root);
	let mut pick = None;
	let mut haptic = false;
	match ev.kind {
		EventKind::PointerDown if ev.button == PointerButton::Primary => {
			ev.prevent();
			pull.held = true;
			if !pull.open {
				pull.open = true;
				pull.fresh = true;
				let r = ui.rect(pull.chip);
				let vh = ui.viewport.h;
				let mut s = ui.style(pull.root);
				s.var("--eff-x", Length::Px(r.x));
				s.var("--eff-b", Length::Px(vh - r.y + 8.0));
				ui.remove_class(pull.root, "sf-hidden");
			}
		},
		EventKind::PointerMove if pull.held && pull.open => {
			let hover = at(ui, pull, ev);
			if hover.is_some() && hover != pull.hover {
				haptic = true;
			}
			if hover != pull.hover {
				for (i, &o) in pull.opts.iter().enumerate() {
					ui.toggle_class(o, "hover", Some(i) == hover);
				}
				pull.hover = hover;
			}
		},
		EventKind::PointerUp | EventKind::PointerCancel => {
			pull.held = false;
			if ev.kind == EventKind::PointerUp && pull.open {
				pick = at(ui, pull, ev).or(pull.hover);
			}
			for &o in &pull.opts {
				ui.remove_class(o, "hover");
			}
			pull.hover = None;
		},
		EventKind::Click => {
			ev.stop();
			if pull.fresh {
				pull.fresh = false;
			} else if (pull.open && !inside) || (inside && at(ui, pull, ev).is_none()) {
				pull.open = false;
				ui.add_class(pull.root, "sf-hidden");
			}
			return;
		},
		_ => return,
	}
	let set = pick.and_then(|i| {
		let level = ui.attr(pull.opts[i], "data-v")?.text()?.into_owned();
		pull.open = false;
		pull.fresh = false;
		ui.add_class(pull.root, "sf-hidden");
		mark(ui, pull, &level);
		Some((pull.node.clone(), level))
	});
	if haptic || set.is_some() {
		st.out.push(Output::Haptic(Haptic::Selection));
	}
	if let Some((node, level)) = set {
		view::run_action(st, ui, &node, &set_act(&level), ev);
	}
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
	let defs = ui.create(Tag::SvgElement(SvgElement::Defs));
	let grad = ui.create(Tag::SvgElement(SvgElement::LinearGradient));
	ui.set_attr(grad, "id", "fire");
	ui.set_attr(grad, "gradientUnits", "userSpaceOnUse");
	for (attr, v) in [("x1", 0.0), ("y1", 14.0), ("x2", 0.0), ("y2", -3.0)] {
		ui.set_attr(grad, attr, v);
	}
	for (class, offset) in [("lo", 0.0), ("hi", 1.0)] {
		let stop = ui.create(Tag::SvgElement(SvgElement::Stop));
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
	let c = ui.create(Tag::SvgElement(SvgElement::Circle));
	ui.add_class(c, class);
	ui.set_attr(c, "cx", 8.0);
	ui.set_attr(c, "cy", 8.0);
	ui.set_attr(c, "r", R);
	c
}

/// A path of class `class` drawing `d`, filled with the fire.
fn path<A: 'static>(ui: &mut Ui<A>, class: &str, d: &'static str) -> NodeId {
	let p = ui.create(Tag::SvgElement(SvgElement::Path));
	ui.add_class(p, class);
	ui.set_attr(p, "d", d);
	ui.set_attr(p, "fill", "url(#fire)");
	p
}

/// One keyframe setting `prop` to `value`.
fn frame(prop: Property, value: &str) -> KeyframeSpec {
	KeyframeSpec { offset: None, easing: None, props: vec![(prop, value.to_owned())] }
}
