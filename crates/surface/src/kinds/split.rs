//! Splits (`docs/src/elements/layout.md`): `split`, panes the user resizes
//! by dragging the handles between them, in three looks.
//!
//! DOM: `div.sf.sf-split[data-variant=hairline|gutter|tiles][data-dir=row|col]
//! [.held]` > `div.sf-split-box[.fill]` holding, for each child in order, a
//! `div.sf-split-pane > div.sf-split-body > ` the child's element, and
//! between two panes a `div.sf-split-handle[role=separator][.active][.held]`
//! with `span.sf-split-grip` (six `span.sf-split-dot`s, which only the
//! gutter shows) and `span.sf-split-tip > (span.a, span.sep, span.b)`: the
//! shares of the panes before and after it, shown while it is held.
//!
//! Sizes: each pane's `flex-grow` is its fraction over a zero basis, so the
//! panes share what the handles leave; `min` (per pane) is its `min-width`
//! (`min-height` stacked) and bounds a drag too. `h` is the box's height
//! (stacked splits default to 12 lines); a split that grows fills its box.
//!
//! Pointer-only like `el` controls: a drag moves the boundary between the two
//! panes beside the handle at once, both kept at their minimums; the release
//! remembers the fractions by sibling-scoped `key` (else id) in
//! [`State::splits`] and sends `change {value}`. A double click on a handle
//! puts every pane back to `sizes`. A change of `sizes` drops the local
//! fractions, so a program mirroring `change` stays the owner. Surfaces that
//! do not listen draw handles that do not move.

use serde_json::{Value, json};
use stencil_term::Node;
use stencil_ui::{Event, EventKind, HasUi, NodeId, PointerButton, Tag, Ui, css::Property};

use crate::{
	props::{Extent, Props},
	view::{Cx, Mounted, Pass, State},
};

/// What `flex-grow` a whole split shares out: fractions summing to a hair
/// under 1 would leave free space unshared.
const GROW: f32 = 1000.0;

/// Dots of the gutter's grip (2 × 3).
const DOTS: usize = 6;

/// A drawn split, as its handle handlers read it.
#[derive(Default)]
struct Split {
	/// The box the panes and handles sit in.
	frame:   Option<NodeId>,
	panes:   Vec<Pane>,
	/// `panes.len() - 1` handles, the one after each pane but the last.
	handles: Vec<Handle>,
	/// Stacked (`dir: "col"`): the handles move up and down.
	col:     bool,
	/// The `sizes` prop last drawn, normalized; `None` before the first.
	prop:    Option<Vec<f32>>,
	/// The fractions shown.
	shown:   Vec<f32>,
	/// Each pane's `min`.
	mins:    Vec<Option<Extent>>,
	/// The local-state identity ([`local`]).
	key:     String,
	/// The handle being dragged.
	drag:    Option<Drag>,
}

/// One pane's elements.
struct Pane {
	el:   NodeId,
	/// Holds the child's element.
	body: NodeId,
}

/// One handle's elements.
struct Handle {
	el: NodeId,
	/// The tip's share of the pane before the handle.
	a:  NodeId,
	/// The tip's share of the pane after it.
	b:  NodeId,
}

/// A drag under way, measured at the press (window px along the split).
struct Drag {
	/// The handle's index.
	at:     usize,
	/// Where each pane starts.
	starts: Vec<f32>,
	/// Each pane's length.
	sizes:  Vec<f32>,
	/// Each pane's minimum length.
	mins:   Vec<f32>,
	/// The pointer's distance past the boundary when pressed.
	off:    f32,
	/// The fractions shown at the press.
	before: Vec<f32>,
}

/// Builds or patches a split (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let el = m.el;
	if pass.first {
		let frame = div(cx.ui, el, "sf-split-box");
		m.state::<Split>().frame = Some(frame);
	}
	let Some(frame) = m.state::<Split>().frame else {
		return;
	};
	let ids = node.children();
	let rebuilt = frames(cx, node.id(), m.state::<Split>(), frame, ids.len());
	let mut kids = Vec::with_capacity(ids.len());
	for (i, id) in ids.iter().enumerate() {
		let body = m.state::<Split>().panes[i].body;
		kids.extend(cx.place_children(body, std::slice::from_ref(id)));
	}
	m.kids = kids;
	if pass.props || rebuilt {
		patch(cx, node, m, frame);
	}
}

/// Applies the props: look, direction, height, minimums and fractions.
fn patch<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, frame: NodeId) {
	let p = Props(node.props());
	let el = m.el;
	let n = node.children().len();
	let variant = match p.str("variant") {
		Some("gutter") => "gutter",
		Some("tiles") => "tiles",
		_ => "hairline",
	};
	let col = p.str("dir") == Some("col");
	let ui = &mut *cx.ui;
	ui.set_attr(el, "data-variant", variant);
	ui.set_attr(el, "data-dir", if col { "col" } else { "row" });
	ui.toggle_class(frame, "fill", p.num("grow").is_some_and(|g| g > 0.0));
	match p.get("h").and_then(Extent::parse) {
		Some(h) => {
			ui.style(frame).text(Property::Height, &h.css());
		},
		None => {
			ui.style(frame).clear(Property::Height);
		},
	}
	let prop = sizes(p, n);
	let key = local(node);
	let s = m.state::<Split>();
	// The program's change of `sizes` wins over the user's drags.
	if s.prop.as_ref().is_some_and(|old| *old != prop) {
		cx.st.splits.remove(&key);
	}
	s.col = col;
	s.mins = mins(p, n);
	let (dim, other) = if col {
		(Property::MinHeight, Property::MinWidth)
	} else {
		(Property::MinWidth, Property::MinHeight)
	};
	for (pane, min) in s.panes.iter().zip(&s.mins) {
		let mut style = ui.style(pane.el);
		style.clear(other);
		match min {
			Some(e) => {
				style.text(dim, &e.css());
			},
			None => {
				style.clear(dim);
			},
		}
	}
	let active = p.count("active");
	for (i, h) in s.handles.iter().enumerate() {
		ui.toggle_class(h.el, "active", active == Some(i));
		ui.set_attr(h.el, "aria-orientation", if col { "horizontal" } else { "vertical" });
		ui.set_attr(h.el, "title", "Double-click to reset");
	}
	let fr = cx
		.st
		.splits
		.get(&key)
		.filter(|f| f.len() == n)
		.cloned()
		.unwrap_or_else(|| prop.clone());
	s.prop = Some(prop);
	s.key = key;
	// A held handle keeps the pointer's fractions until it lets go.
	if s.drag.is_none() {
		draw(ui, s, fr);
	}
}

/// Makes `frame` hold `n` panes with handles between them when it holds
/// another number, with handlers for node `id`; returns whether it did. The
/// children's elements are lifted out of the old panes first, so removing
/// those never takes a child's element with it.
fn frames<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, s: &mut Split, frame: NodeId, n: usize) -> bool {
	if s.panes.len() == n {
		return false;
	}
	let ui = &mut *cx.ui;
	for pane in std::mem::take(&mut s.panes) {
		for kid in ui.children(pane.body).to_vec() {
			ui.lift(kid);
		}
		ui.remove(pane.el);
	}
	for h in std::mem::take(&mut s.handles) {
		ui.remove(h.el);
	}
	s.drag = None;
	for i in 0..n {
		if i > 0 {
			let h = handle(cx.ui, frame);
			hook(cx, id, i - 1, h.el);
			s.handles.push(h);
		}
		let el = div(cx.ui, frame, "sf-split-pane");
		let body = div(cx.ui, el, "sf-split-body");
		s.panes.push(Pane { el, body });
	}
	true
}

/// Appends a handle to `frame`.
fn handle<A: 'static>(ui: &mut Ui<A>, frame: NodeId) -> Handle {
	let el = div(ui, frame, "sf-split-handle");
	ui.set_attr(el, "role", "separator");
	ui.set_attr(el, "aria-label", "Resize panes");
	ui.set_attr(el, "aria-valuemin", "0");
	ui.set_attr(el, "aria-valuemax", "100");
	let grip = span(ui, el, "sf-split-grip");
	ui.set_attr(grip, "aria-hidden", "true");
	for _ in 0..DOTS {
		span(ui, grip, "sf-split-dot");
	}
	let tip = span(ui, el, "sf-split-tip");
	ui.set_attr(tip, "aria-hidden", "true");
	let a = span(ui, tip, "a");
	span(ui, tip, "sep");
	let b = span(ui, tip, "b");
	Handle { el, a, b }
}

/// Hooks handle `at` (element `el`) of split node `id`: press, drag,
/// release and double click.
fn hook<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, at: usize, el: NodeId) {
	let key = id.to_owned();
	cx.on(el, EventKind::PointerDown, move |st: &mut State, ui, ev| {
		if ev.button == PointerButton::Primary {
			press(st, ui, &key, at, ev);
		}
	});
	let key = id.to_owned();
	cx.on(el, EventKind::PointerMove, move |st: &mut State, ui, ev| drag(st, ui, &key, ev));
	let key = id.to_owned();
	cx.on(el, EventKind::PointerUp, move |st: &mut State, ui, _| release(st, ui, &key));
	let key = id.to_owned();
	cx.on(el, EventKind::PointerCancel, move |st: &mut State, ui, _| release(st, ui, &key));
	let key = id.to_owned();
	cx.on(el, EventKind::DblClick, move |st: &mut State, ui, ev| {
		ev.prevent();
		reset(st, ui, &key);
	});
}

/// A primary press on handle `at` of split `id`: measures the panes and
/// holds the handle, when the surface listens.
fn press<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, at: usize, ev: &mut Event) {
	if !st.listens {
		return;
	}
	let cell = st.grid().1.0;
	let line = st.text_line();
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let host = m.el;
	let s = m.state::<Split>();
	let (Some(frame), Some(h)) = (s.frame, s.handles.get(at)) else {
		return;
	};
	let col = s.col;
	let mut along = |n: NodeId| {
		let r = ui.rect(n);
		if col { (r.y, r.h) } else { (r.x, r.w) }
	};
	let total = along(frame).1;
	let (starts, sizes): (Vec<f32>, Vec<f32>) = s.panes.iter().map(|p| along(p.el)).unzip();
	let mins = s
		.mins
		.iter()
		.map(|e| e.map_or(0.0, |e| min_px(e, cell, line, total)))
		.collect();
	let pos = if col { ev.y } else { ev.x };
	let off = pos - (starts[at] + sizes[at]);
	let el = h.el;
	s.drag = Some(Drag { at, starts, sizes, mins, off, before: s.shown.clone() });
	ui.set_pointer_capture(el);
	ui.add_class(el, "held");
	ui.add_class(host, "held");
	ev.prevent();
	ev.stop();
}

/// Extent `e` as window px: cells of `cell` px, lines of `line` px, or a
/// fraction of the box's `total` px (as the pane's CSS minimum reads it).
#[expect(clippy::cast_possible_truncation, reason = "px")]
fn min_px(e: Extent, cell: f32, line: f32, total: f32) -> f32 {
	match e {
		Extent::Ch(n) => n as f32 * cell,
		Extent::Lines(n) => n as f32 * line,
		Extent::Fraction(f) => f as f32 * total,
	}
}

/// The pointer moving with split `id`'s handle held: moves the boundary.
fn drag<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, ev: &mut Event) {
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let s = m.state::<Split>();
	let Some(d) = &s.drag else {
		return;
	};
	let pos = if s.col { ev.y } else { ev.x };
	let sizes = resize(&d.sizes, &d.mins, d.at, pos - d.off - d.starts[d.at]);
	let total: f32 = sizes.iter().sum();
	if total <= 0.0 {
		return;
	}
	let fr = sizes.iter().map(|w| w / total).collect();
	draw(ui, s, fr);
	ev.stop();
}

/// Pane lengths `sizes` once the boundary after pane `at` moves so that pane
/// is `want` long: only the two panes beside it change, each kept at its
/// minimum (the pair shared by their minimums when it cannot hold both).
fn resize(sizes: &[f32], mins: &[f32], at: usize, want: f32) -> Vec<f32> {
	let mut out = sizes.to_vec();
	let pair = sizes[at] + sizes[at + 1];
	let (lo, hi) = (mins[at], pair - mins[at + 1]);
	let first = if lo > hi {
		let both = mins[at] + mins[at + 1];
		if both > 0.0 {
			pair * mins[at] / both
		} else {
			pair / 2.0
		}
	} else {
		want.clamp(lo, hi)
	};
	out[at] = first;
	out[at + 1] = pair - first;
	out
}

/// The release of split `id`'s held handle: remembers what it shows and
/// sends `change` when that moved.
fn release<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str) {
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let host = m.el;
	let s = m.state::<Split>();
	let Some(d) = s.drag.take() else {
		return;
	};
	ui.remove_class(host, "held");
	if let Some(h) = s.handles.get(d.at) {
		ui.remove_class(h.el, "held");
	}
	if s.shown == d.before {
		return;
	}
	let (fr, key) = (s.shown.clone(), s.key.clone());
	st.event(json!({ "ev": "change", "id": id, "value": wire(&fr) }));
	st.splits.insert(key, fr);
	st.dirty = true;
}

/// A double click on one of split `id`'s handles: every pane back to
/// `sizes`, telling the program when that moved something.
fn reset<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str) {
	if !st.listens {
		return;
	}
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let s = m.state::<Split>();
	let Some(prop) = s.prop.clone() else {
		return;
	};
	if s.drag.is_some() {
		return;
	}
	let moved = s.shown != prop;
	let key = s.key.clone();
	draw(ui, s, prop.clone());
	st.splits.remove(&key);
	if moved {
		st.event(json!({ "ev": "change", "id": id, "value": wire(&prop) }));
		st.dirty = true;
	}
}

/// Shows fractions `fr` (one per pane): the panes' grow, each handle's value
/// and tip.
fn draw<A: 'static>(ui: &mut Ui<A>, s: &mut Split, fr: Vec<f32>) {
	for (pane, f) in s.panes.iter().zip(&fr) {
		ui.style(pane.el).set(Property::FlexGrow, f * GROW);
	}
	for (i, h) in s.handles.iter().enumerate() {
		let (a, b) = (pct(fr[i]), pct(fr[i + 1]));
		ui.set_attr(h.el, "aria-valuenow", a.to_string());
		ui.set_text(h.a, &format!("{a}%"));
		ui.set_text(h.b, &format!("{b}%"));
	}
	s.shown = fr;
}

/// Fraction `f` as a whole percentage.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0..=100")]
fn pct(f: f32) -> u32 {
	(f.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// Fractions as the wire's numbers, to four places.
fn wire(fr: &[f32]) -> Value {
	fr.iter()
		.map(|&f| ((f64::from(f) * 10_000.0).round() / 10_000.0).into())
		.collect::<Vec<Value>>()
		.into()
}

/// The `sizes` prop for `n` panes, summing to 1: positive entries keep
/// their proportions; missing or other entries share what the given ones
/// leave of 1 (their average when they leave nothing); none at all is equal
/// panes.
#[expect(clippy::cast_possible_truncation, clippy::cast_precision_loss, reason = "fractions")]
fn sizes(p: Props<'_>, n: usize) -> Vec<f32> {
	let given: Vec<f32> = p
		.arr("sizes")
		.iter()
		.take(n)
		.map(|v| {
			v.as_f64()
				.filter(|f| f.is_finite() && *f > 0.0)
				.unwrap_or(0.0) as f32
		})
		.collect();
	let named = given.iter().filter(|&&f| f > 0.0).count();
	let sum: f32 = given.iter().sum();
	let rest = if named == n {
		0.0
	} else if sum < 1.0 {
		(1.0 - sum) / (n - named) as f32
	} else {
		sum / named as f32
	};
	let mut out: Vec<f32> = (0..n)
		.map(|i| given.get(i).copied().filter(|&f| f > 0.0).unwrap_or(rest))
		.collect();
	let total: f32 = out.iter().sum();
	if total > 0.0 {
		for f in &mut out {
			*f /= total;
		}
	}
	out
}

/// The `min` prop for `n` panes: an array gives each pane its own (`null`
/// for none), one extent applies to every pane. An object is the common
/// `{w, h}` bound of the split itself, not the panes'.
fn mins(p: Props<'_>, n: usize) -> Vec<Option<Extent>> {
	match p.get("min") {
		Some(Value::Array(a)) => (0..n).map(|i| a.get(i).and_then(Extent::parse)).collect(),
		Some(v) if v.is_string() || v.is_number() => vec![Extent::parse(v); n],
		_ => vec![None; n],
	}
}

/// `node`'s local-state identity: its `key` among its siblings, else its id.
fn local(node: &Node) -> String {
	match Props(node.props()).str("key") {
		Some(key) => format!("{}\u{1f}{key}", node.parent().unwrap_or_default()),
		None => format!("\u{1e}{}", node.id()),
	}
}

/// Appends a `div.<class>` to `parent`.
fn div<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Div);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

/// Appends a `span.<class>` to `parent`.
fn span<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Span);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}
