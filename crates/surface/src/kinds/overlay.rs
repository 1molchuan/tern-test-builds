//! Overlays (`docs/src/elements/chrome.md`): floating glass panels in the
//! `layer` region (completion popups, pickers, dialogs, sheets).
//!
//! The node's element covers the layer and lets the pointer through; inside
//! it an optional dim backdrop (`modal`: dims what is under it and takes the
//! pointer) and the glass card (the design system's glass recipe with rim
//! light, arriving with `popIn`; still under reduced motion). The card holds
//! an optional title row (`head` spans) and the body, the slot the view
//! draws the children into.
//!
//! `anchor` places the card: `center` (default), `top` and `bottom` by CSS;
//! `{node, side}` beside that node's element and `{caret}` at an editor's
//! caret are placed by [`fit`] after every sync (the anchor may move),
//! flipping to the other side when that has more room and clamped inside
//! the layer ([`place`]). `size` is `sm`/`md`/`lg` widths or `full`, a
//! sheet covering the layer.
//!
//! `side` docks the card to an edge of the layer instead (it wins over
//! `anchor`): `right` and `left` are full-height edge sheets, `bottom` a
//! drawer with rounded top corners and a grabber. `variant: "inset"` floats
//! either 8px off the edges, rounded, with the overlay's shadow (`edge`, the
//! default, sits flush). There `size` is `sm`/`md`/`lg` (the sheet's width,
//! the drawer's height) or a fraction of the layer in (0, 1], set on the
//! card as `--ov-size`. The card slides in from its edge.
//!
//! DOM: `div.sf-overlay.at-<anchor>.sz-<size>[.modal]` (docked:
//! `.at-side.side-<edge>[.inset]`, no `sz-` class for a fraction) `>
//! [div.sf-ov-dim, div.sf-ov-card(role=dialog,
//! aria-modal)[.above][.nohead][.foot] > [div.sf-ov-head > [span.sf-ov-ic,
//! span.sf-ov-title, span.sf-ov-meta, div.sf-ov-end], div.sf-ov-body,
//! div.sf-ov-foot]]`. The icon is the `icon` prop, else omp panel sheets'
//! (`role` `omp.overlay.<name>`, [`sheet_icon`]); `meta` spans follow the
//! title, dim. The children are the body's, except the `end` child (drawn at
//! the head's end) and the `foot` child (drawn in the footer bar under the
//! body).
//!
//! omp's read-only panels ([`LIGHT_DISMISS`]: `/context`, usage, session
//! info, jobs, shortcuts, Spotlight) close on a press outside the card as
//! Tern's popovers do: a primary press on their backdrop (`.sf-ov-dim.dismiss`)
//! presses Escape for the program ([`Output::Escape`]), which closes them.

use serde_json::Value;
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_ui::{
	EventKind, HasUi, InlineStyle, NodeId, PointerButton, Tag, css::Property as P, gfx,
};

use crate::{
	icons,
	kinds::chips,
	props::Props,
	text::{self, Span},
	view::{Cx, FitWhen, Mounted, Output, Pass, State},
};

/// Roles of omp's read-only panel sheets, which a press outside their card
/// closes (sheets that ask or edit something keep to Escape and their
/// buttons, so a stray click loses nothing).
const LIGHT_DISMISS: [&str; 8] = [
	"omp.overlay.report",
	"omp.overlay.context",
	"omp.overlay.usage",
	"omp.overlay.sessionInfo",
	"omp.overlay.jobs",
	"omp.overlay.hotkeys",
	"omp.overlay.btwHistory",
	"omp.overlay.spotlight",
];

/// Gap between an anchored card and its anchor, in px.
const GAP: f32 = 4.0;
/// Closest an anchored card comes to the layer's edges, in px.
const MARGIN: f32 = 8.0;
/// How far a caret-anchored card sits left of the caret, so its rows'
/// text lines up with the typed text (the card's inner padding), in px.
const CARET_INSET: f32 = 10.0;

/// Where an overlay goes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Anchor {
	/// Centered in the layer.
	Center,
	/// Near the top.
	Top,
	/// Near the bottom.
	Bottom,
	/// Beside node `id`'s element, on `side` when it fits.
	Node {
		/// The node.
		id:   String,
		/// The preferred side.
		side: Side,
	},
	/// At the caret of editor `id`.
	Caret(String),
	/// Docked to an edge of the layer (`side`).
	Edge(Edge),
}

/// The layer edge a docked sheet or drawer sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
	/// A full-height sheet on the left.
	Left,
	/// A full-height sheet on the right.
	Right,
	/// A drawer along the bottom.
	Bottom,
}

impl Edge {
	/// Parses the wire `side`; anything else docks nowhere.
	fn parse(side: Option<&str>) -> Option<Self> {
		match side? {
			"left" => Some(Self::Left),
			"right" => Some(Self::Right),
			"bottom" => Some(Self::Bottom),
			_ => None,
		}
	}

	/// The edge's class suffix.
	const fn class(self) -> &'static str {
		match self {
			Self::Left => "left",
			Self::Right => "right",
			Self::Bottom => "bottom",
		}
	}
}

impl Anchor {
	/// Parses the wire `side` (an edge wins) and `anchor`; anything unknown
	/// centers.
	fn parse(value: Option<&Value>, side: Option<&str>) -> Self {
		if let Some(edge) = Edge::parse(side) {
			return Self::Edge(edge);
		}
		match value {
			Some(Value::String(s)) if s == "top" => Self::Top,
			Some(Value::String(s)) if s == "bottom" => Self::Bottom,
			Some(Value::Object(o)) => {
				let p = Props(o);
				if let Some(id) = p.str("caret") {
					Self::Caret(id.to_owned())
				} else if let Some(id) = p.str("node") {
					Self::Node {
						id:   id.to_owned(),
						side: if p.str("side") == Some("above") {
							Side::Above
						} else {
							Side::Below
						},
					}
				} else {
					Self::Center
				}
			},
			_ => Self::Center,
		}
	}

	/// The anchor's class suffix.
	const fn class(&self) -> &'static str {
		match self {
			Self::Center => "center",
			Self::Top => "top",
			Self::Bottom => "bottom",
			Self::Node { .. } => "node",
			Self::Caret(_) => "caret",
			Self::Edge(_) => "side",
		}
	}
}

/// Where [`place`] put a card, relative to the layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
	/// Left edge.
	pub x:     f32,
	/// Top edge.
	pub y:     f32,
	/// Tallest the card may be on its side.
	pub max_h: f32,
	/// The side of the anchor it sits on.
	pub side:  Side,
}

/// A side of an overlay's anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
	/// Over the anchor.
	Above,
	/// Under the anchor.
	Below,
}

/// Places a `size` card beside `anchor` inside a `layer`-sized area.
///
/// It goes on the preferred side when the card fits there or that side has
/// at least as much room, else on the other; left-aligned with the anchor;
/// clamped [`MARGIN`] inside the layer.
pub fn place(anchor: gfx::Rect, size: [f32; 2], layer: [f32; 2], prefer: Side) -> Placed {
	let [w, h] = size;
	let below_room = layer[1] - (anchor.y + anchor.h) - GAP - MARGIN;
	let above_room = anchor.y - GAP - MARGIN;
	let (first, second) = match prefer {
		Side::Above => (above_room, below_room),
		Side::Below => (below_room, above_room),
	};
	let keep = h <= first || first >= second;
	let above = (prefer == Side::Above) == keep;
	let room = if above { above_room } else { below_room }.max(0.0);
	let h = h.min(room);
	let y = if above {
		anchor.y - GAP - h
	} else {
		anchor.y + anchor.h + GAP
	};
	let y = y.clamp(MARGIN, (layer[1] - h - MARGIN).max(MARGIN));
	let x = anchor.x.clamp(MARGIN, (layer[0] - w - MARGIN).max(MARGIN));
	Placed { x, y, max_h: room, side: if above { Side::Above } else { Side::Below } }
}

/// A drawn overlay.
#[derive(Default)]
struct Ov {
	/// The backdrop (modal).
	dim:    Option<NodeId>,
	/// The glass card.
	card:   Option<NodeId>,
	/// The title row.
	head:   Option<NodeId>,
	/// The title row's role icon holder and title text.
	icon:   Option<NodeId>,
	title:  Option<NodeId>,
	/// The icon drawn.
	shown:  Option<Icon>,
	/// The `meta` holder, the `end` child's and the `foot` child's.
	meta:   Option<NodeId>,
	end:    Option<NodeId>,
	foot:   Option<NodeId>,
	/// Meta spans drawn.
	metas:  Vec<Span>,
	/// The body (children slot, scrolls).
	body:   Option<NodeId>,
	/// Head spans drawn.
	spans:  Vec<Span>,
	/// The anchor.
	anchor: Option<Anchor>,
	/// Inline style set on the card: by [`fit`] for the anchored cards, a
	/// docked card's `--ov-size` fraction by [`draw`].
	style:  InlineStyle,
}

/// The ids of `node`'s children drawn at the head's end and in the footer
/// (the `end` and `foot` props naming a child).
fn parts(node: &Node) -> (Option<&str>, Option<&str>) {
	let p = Props(node.props());
	let child = |prop: &str| {
		p.str(prop)
			.filter(|id| node.children().iter().any(|c| &**c == *id))
	};
	let end = child("end");
	(end, child("foot").filter(|id| end != Some(*id)))
}

/// Builds or patches an overlay and places its children.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if pass.props {
		draw(cx, node, m, pass);
	}
	let Some(o) = m.get::<Ov>() else { return };
	let (Some(body), Some(end), Some(foot)) = (o.body, o.end, o.foot) else {
		return;
	};
	let (end_id, foot_id) = parts(node);
	let mut kids = Vec::new();
	kids.extend(cx.place_children(end, end_id.as_slice()));
	kids.extend(cx.place_children(foot, foot_id.as_slice()));
	let rest: Vec<&str> = node
		.children()
		.iter()
		.map(|id| &**id)
		.filter(|id| end_id != Some(*id) && foot_id != Some(*id))
		.collect();
	kids.extend(cx.place_children(body, &rest));
	m.kids = kids;
}

/// Builds or patches the overlay's own parts.
fn draw<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let ui = &mut *cx.ui;
	let el = m.el;
	let mut fresh = None;
	if pass.first || m.get::<Ov>().is_none_or(|o| o.card.is_none()) {
		let dim = ui.create(Tag::Div);
		fresh = Some(dim);
		ui.add_class(dim, "sf-ov-dim");
		ui.set_attr(dim, "aria-hidden", "true");
		let card = ui.create(Tag::Div);
		ui.add_class(card, "sf-ov-card");
		ui.add_class(card, "nohead");
		ui.set_attr(card, "role", "dialog");
		let head = ui.create(Tag::Div);
		ui.add_class(head, "sf-ov-head");
		// Hidden until `head` has spans (the first draw compares against none).
		ui.add_class(head, "sf-hidden");
		let icon = ui.create(Tag::Span);
		ui.add_class(icon, "sf-ov-ic");
		ui.add_class(icon, "sf-hidden");
		ui.set_attr(icon, "aria-hidden", "true");
		let title = ui.create(Tag::Span);
		ui.add_class(title, "sf-ov-title");
		let meta = ui.create(Tag::Span);
		ui.add_class(meta, "sf-ov-meta");
		ui.add_class(meta, "sf-hidden");
		let end = ui.create(Tag::Div);
		ui.add_class(end, "sf-ov-end");
		ui.add_class(end, "sf-hidden");
		ui.append(head, icon);
		ui.append(head, title);
		ui.append(head, meta);
		ui.append(head, end);
		let body = ui.create(Tag::Div);
		ui.add_class(body, "sf-ov-body");
		let foot = ui.create(Tag::Div);
		ui.add_class(foot, "sf-ov-foot");
		ui.add_class(foot, "sf-hidden");
		ui.append(card, head);
		ui.append(card, body);
		ui.append(card, foot);
		ui.append(el, dim);
		ui.append(el, card);
		m.slot = Some(body);
		m.fit = Some(FitWhen { always: true, ..FitWhen::default() });
		*m.state::<Ov>() = Ov {
			dim: Some(dim),
			card: Some(card),
			head: Some(head),
			icon: Some(icon),
			title: Some(title),
			meta: Some(meta),
			end: Some(end),
			foot: Some(foot),
			body: Some(body),
			..Ov::default()
		};
	}
	if let Some(dim) = fresh {
		cx.on(dim, EventKind::PointerDown, move |st: &mut State, ui, ev| {
			if ev.button != PointerButton::Primary || !ui.has_class(dim, "dismiss") {
				return;
			}
			ev.stop();
			st.out.push(Output::Escape);
		});
	}
	let ui = &mut *cx.ui;
	let p = Props(node.props());
	let anchor = Anchor::parse(p.get("anchor"), p.str("side"));
	let edge = match anchor {
		Anchor::Edge(edge) => Some(edge),
		_ => None,
	};
	let modal = p.flag("modal");
	let default_size = if matches!(anchor, Anchor::Caret(_) | Anchor::Node { .. }) {
		"sm"
	} else {
		"md"
	};
	// A docked card also takes a fraction of the layer; it has no `full`.
	let fraction = edge
		.and_then(|_| p.num("size"))
		.filter(|f| *f > 0.0 && *f <= 1.0);
	let size = p
		.str("size")
		.filter(|s| matches!(*s, "sm" | "md" | "lg") || (*s == "full" && edge.is_none()))
		.unwrap_or(default_size);
	let size = if fraction.is_some() { "" } else { size };
	let spans = p.text("head");
	let o = m.state::<Ov>();
	let (Some(dim), Some(card), Some(head)) = (o.dim, o.card, o.head) else {
		return;
	};
	for s in ["sm", "md", "lg", "full"] {
		ui.toggle_class(el, &format!("sz-{s}"), s == size);
	}
	for a in ["center", "top", "bottom", "node", "caret", "side"] {
		ui.toggle_class(el, &format!("at-{a}"), a == anchor.class());
	}
	for e in [Edge::Left, Edge::Right, Edge::Bottom] {
		ui.toggle_class(el, &format!("side-{}", e.class()), edge == Some(e));
	}
	ui.toggle_class(el, "inset", edge.is_some() && p.str("variant") == Some("inset"));
	ui.toggle_class(el, "modal", modal);
	ui.toggle_class(dim, "sf-hidden", !modal);
	let role = p.str("role").unwrap_or_default();
	ui.toggle_class(dim, "dismiss", modal && LIGHT_DISMISS.contains(&role));
	if modal {
		ui.set_attr(card, "aria-modal", "true");
	} else {
		ui.remove_attr(card, "aria-modal");
	}
	if let Some(label) = p.str("aria") {
		ui.set_attr(card, "aria-label", label.to_owned());
	} else if text::plain(&spans).trim().is_empty() {
		ui.remove_attr(card, "aria-label");
	} else {
		ui.set_attr(card, "aria-label", text::plain(&spans));
	}
	if o.spans != spans {
		if let Some(title) = o.title {
			text::render(ui, title, &spans);
		}
		o.spans = spans;
	}
	let metas = p.text("meta");
	if o.metas != metas
		&& let Some(holder) = o.meta
	{
		text::render(ui, holder, &metas);
		ui.toggle_class(holder, "sf-hidden", metas.is_empty());
		o.metas = metas;
	}
	let (end_id, foot_id) = parts(node);
	if let Some(end) = o.end {
		ui.toggle_class(end, "sf-hidden", end_id.is_none());
	}
	if let Some(foot) = o.foot {
		ui.toggle_class(foot, "sf-hidden", foot_id.is_none());
	}
	ui.toggle_class(card, "foot", foot_id.is_some());
	// `head: ""` or blank spans with no meta and no end child are no title:
	// no empty strip.
	let blank = text::plain(&o.spans).trim().is_empty() && o.metas.is_empty() && end_id.is_none();
	ui.toggle_class(head, "sf-hidden", blank);
	ui.toggle_class(card, "nohead", blank);
	let icon = p
		.str("icon")
		.and_then(icons::named)
		.or_else(|| sheet_icon(role));
	if (pass.first || o.shown != icon)
		&& let Some(holder) = o.icon
	{
		chips::set_icon(ui, holder, icon);
		ui.toggle_class(holder, "sf-hidden", icon.is_none());
		o.shown = icon;
	}
	if o.anchor.as_ref() != Some(&anchor) {
		// CSS places the fixed anchors; clear what fit set for the old one.
		if !o.style.is_empty() {
			ui.set_style(card, "");
			o.style = InlineStyle::new();
		}
		ui.remove_class(card, "above");
		ui.remove_class(card, "lost");
		o.anchor = Some(anchor);
	}
	// A docked card's fractional size; fit owns the style of the anchored ones.
	if edge.is_some() {
		let style = fraction.map_or_else(InlineStyle::new, |f| {
			// Whole tenths of a percent: `0.4` is `40%`, not `40.00000000000001%`.
			let share = format!("{}%", (f * 1000.0).round() / 10.0);
			InlineStyle::new().with_var("--ov-size", &share)
		});
		if style != o.style {
			ui.set_style(card, style.clone());
			o.style = style;
		}
	}
}

/// The head icon of an omp panel sheet (`omp.overlay.<name>`).
fn sheet_icon(role: &str) -> Option<Icon> {
	let name = match role.strip_prefix("omp.overlay.")? {
		"usage" => "gauge",
		"hotkeys" => "keyboard",
		"login" => "key-round",
		"sessionInfo" => "info",
		"planReview" => "list-checks",
		"ask" => "message",
		"context" => "layers",
		"jobs" => "job",
		_ => return None,
	};
	icons::named(name)
}

/// Places a node- or caret-anchored card beside its anchor (layout is up
/// to date); hides it while the anchor is not drawn.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let Some(o) = m.get::<Ov>() else { return };
	let (Some(card), Some(body)) = (o.card, o.body) else {
		return;
	};
	let (target, side) = match &o.anchor {
		Some(Anchor::Node { id, side }) => (cx.st.nodes.get(id).map(|n| n.el), *side),
		Some(Anchor::Caret(id)) => (cx.st.nodes.get(id).and_then(|n| n.caret), Side::Below),
		_ => return,
	};
	let ui = &mut *cx.ui;
	let target = target.filter(|&t| ui.contains(t) && ui.is_attached(t));
	let lost = target.is_none();
	ui.toggle_class(card, "lost", lost);
	let Some(target) = target else { return };
	let layer = cx.st.regions[2];
	// Placed in the layer's CSS px (window px over its zoom), where the card's
	// `left`/`top` and the constants are.
	let css = |v: f32| cx.st.css(v);
	let (lr, ar) = (ui.rect_now(layer), ui.rect_now(target));
	let mut ar = gfx::Rect { x: css(ar.x - lr.x), y: css(ar.y - lr.y), w: css(ar.w), h: css(ar.h) };
	if matches!(o.anchor, Some(Anchor::Caret(_))) {
		ar.x -= CARET_INSET;
	}
	// The card's natural height, even while capped: the body scrolls what
	// the cap hides.
	let gfx::Size { w, h } = ui.box_size(card);
	let natural = css(h - ui.client_size(body).h + ui.scroll_size(body).h);
	let layer = ui.box_size(layer);
	let at = place(ar, [css(w), natural], [css(layer.w), css(layer.h)], side);
	let mut style = InlineStyle::new().with(P::Left, at.x).with(P::Top, at.y);
	if natural > at.max_h {
		style = style.with(P::MaxHeight, at.max_h);
	}
	ui.toggle_class(card, "above", at.side == Side::Above);
	let o = m.state::<Ov>();
	if style != o.style {
		ui.set_style(card, style.clone());
		o.style = style;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn rect(x: f32, y: f32, w: f32, h: f32) -> gfx::Rect {
		gfx::Rect { x, y, w, h }
	}

	#[test]
	fn places_below_when_it_fits() {
		let at = place(rect(40.0, 20.0, 100.0, 17.0), [200.0, 120.0], [800.0, 600.0], Side::Below);
		assert_eq!(at, Placed {
			x:     40.0,
			y:     41.0,
			max_h: 600.0 - 37.0 - GAP - MARGIN,
			side:  Side::Below,
		});
	}

	#[test]
	fn flips_above_near_the_bottom() {
		// A caret in the dock at the layer's bottom: the popup goes above.
		let at = place(rect(40.0, 570.0, 2.0, 17.0), [200.0, 120.0], [800.0, 600.0], Side::Below);
		assert_eq!(at.side, Side::Above);
		assert_eq!(at.y, 570.0 - GAP - 120.0);
		// Preferring above near the top flips below.
		let at = place(rect(40.0, 10.0, 100.0, 17.0), [200.0, 120.0], [800.0, 600.0], Side::Above);
		assert_eq!(at.side, Side::Below);
		assert_eq!(at.y, 27.0 + GAP);
	}

	#[test]
	fn keeps_the_preferred_side_when_neither_fits_but_it_is_roomier() {
		let at = place(rect(0.0, 150.0, 10.0, 10.0), [100.0, 400.0], [300.0, 300.0], Side::Above);
		assert_eq!(at.side, Side::Above);
		assert_eq!(at.max_h, 150.0 - GAP - MARGIN);
		assert_eq!(at.y, MARGIN);
	}

	#[test]
	fn clamps_inside_the_layer_horizontally() {
		let at = place(rect(750.0, 20.0, 10.0, 17.0), [200.0, 50.0], [800.0, 600.0], Side::Below);
		assert_eq!(at.x, 800.0 - 200.0 - MARGIN);
		let at = place(rect(-30.0, 20.0, 10.0, 17.0), [200.0, 50.0], [800.0, 600.0], Side::Below);
		assert_eq!(at.x, MARGIN);
	}
}
