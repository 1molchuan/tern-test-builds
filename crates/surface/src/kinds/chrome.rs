//! Chrome kinds (`docs/src/elements/chrome.md`): the `status` strip with
//! its `seg`ments, and `toast` notices.
//!
//! **Status.** A 24px strip (kit status bar look: `--t3` labels, tabular
//! values, a hairline top and the page fill unless `transparent`). It owns
//! its children: segments go to the left group or, with `side:"right"`, the
//! right one. When the strip is too narrow, [`fit`] drops segments by
//! ascending `priority` ([`kept_segments`]) and the survivors that declare a
//! `min` width truncate down to it with an ellipsis.
//!
//! **Seg.** An icon, spans and a tone; `actions` are common props (the view
//! handles the clicks). A `seg` outside a status renders as one segment.
//!
//! **Toast.** Shown through kit's toast layer ([`stencil_kit::toast_level`]:
//! `error` → error, `info`/`accent` → info, else success) when first drawn
//! and whenever its props change; `ttl` (ms) takes it down early. A toast
//! that came with a restored snapshot (a cold start, a window attaching or
//! reconnecting: [`Document::restored`]) happened before the user was there
//! and counts as shown until it changes. What a
//! toast showed and the notice still up belong to the view
//! (`Chrome::toasts`), not to the node's element: a window letting go of the
//! node leaves its notice up, still above the dock, and mounting it again
//! shows it only when it changed meanwhile. While the surface's dock holds
//! something (a composer), the notices up rise above it ([`lift`]) instead
//! of covering it at the window's bottom, unless the host's sheets place
//! toasts elsewhere (Tern's phone: under its top bar). The node's own
//! element stays empty and hidden. A node gone from the document at a sync
//! ([`prune`]) takes down its notice still up, and its id used again names
//! a new toast. With `action`, the notice carries one button (`label`, else
//! the action's name labeled: Undo) and stays 6 s
//! ([`stencil_kit::toast_action`]); its click takes the notice down and
//! sends the action for the node, with a success haptic on a phone for
//! `undo` (a light one otherwise).
//!
//! DOM: `div.sf-status[.transparent](role=group) > div.sf-st-row >
//! [div.sf-st-l, div.sf-st-r][.shrinks]` holding
//! `div.sf-seg[data-tone][.sf-drop| .shrinks] > [span.sf-seg-ic > svg,
//! span.sf-seg-k (children: a context `meter`), span.sf-seg-t (spans)]`;
//! `div.sf-toast` (empty) plus kit's `div.toast` under `<body>`.

use stencil_i18n::tr;
use stencil_kit::ToastLevel;
use stencil_term::{Document, Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{
	HasUi, InlineStyle, Modifiers, NodeId, Tag, Ui,
	anim::{Fill, KeyframeSpec, Timing},
	css::{Length, Property},
};

use crate::{
	Haptic, icons,
	kinds::chips,
	props::{Extent, Props},
	text::{self, Span},
	view::{self, Cx, FitWhen, Mounted, Output, Pass, State},
};

/// Fade of a toast taken down by `ttl`, in ms.
const TOAST_FADE_MS: f64 = 200.0;
/// Room between a toast and the dock it rises above, in window px.
const TOAST_GAP: f32 = 12.0;

/// Which status segments stay when the strip is `available` px wide.
///
/// Segments come in *drop order*: the caller lists them so that, among equal
/// priorities, a later one should go first ([`fit`] interleaves the two
/// sides from their edges inwards: left 0, right 0, left 1, right 1, … so
/// the segment farthest from its edge goes first, the right one on a tie).
/// Each segment needs `widths[i]` px, or only `mins[i]` when it declares a
/// min width it may truncate down to. While the kept segments' needs exceed
/// `available`, the one with the lowest `priorities[i]` (the latest on a
/// tie) is dropped; the last one always stays (it truncates instead).
pub fn kept_segments(
	widths: &[f32],
	priorities: &[f64],
	mins: &[Option<f32>],
	available: f32,
) -> Vec<bool> {
	let n = widths.len();
	let need = |i: usize| {
		mins
			.get(i)
			.copied()
			.flatten()
			.map_or(widths[i], |m| m.min(widths[i]))
	};
	let mut kept = vec![true; n];
	let mut total: f32 = (0..n).map(need).sum();
	let mut order: Vec<usize> = (0..n).collect();
	let priority = |i: usize| priorities.get(i).copied().unwrap_or(0.0);
	order.sort_by(|&a, &b| priority(a).total_cmp(&priority(b)).then(b.cmp(&a)));
	let mut left = n;
	for i in order {
		// Half a px of slack: layout widths are fractional.
		if total <= available + 0.5 || left <= 1 {
			break;
		}
		kept[i] = false;
		total -= need(i);
		left -= 1;
	}
	kept
}

/// A drawn status strip.
#[derive(Default)]
struct Strip {
	/// The row inside the padding (its width is the space to fill).
	row:    Option<NodeId>,
	/// Left group.
	left:   Option<NodeId>,
	/// Right group.
	right:  Option<NodeId>,
	/// Children placed left, in order.
	lefts:  Vec<String>,
	/// Children placed right, in order.
	rights: Vec<String>,
}

/// A drawn segment.
#[derive(Default)]
struct Seg {
	/// Icon holder.
	icon:  Option<NodeId>,
	/// Spans holder.
	text:  Option<NodeId>,
	/// Icon shown.
	shown: Option<Icon>,
	/// Spans shown.
	spans: Option<Vec<Span>>,
}

/// What a toast showed: text, sub, tone, ttl.
type Shown = (String, String, String, Option<usize>);

/// A shown toast, kept by node id in
/// [`Chrome::toasts`](crate::view::Chrome::toasts) whether or not a window has
/// its node mounted.
#[derive(Default)]
pub(crate) struct Toasted {
	/// What was shown.
	shown:  Option<Shown>,
	/// Kit's toast element.
	el:     Option<NodeId>,
	/// Its `bottom` while raised over the dock ([`lift`]), in its px.
	lifted: Option<f32>,
}

/// Builds or patches a chrome kind.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	match node.kind() {
		Kind::Status => status(cx, node, m, pass),
		Kind::Seg => {
			if pass.props {
				seg(cx, node, m);
			} else if let Some(kids) = m.slot {
				// The child slot shows only while there are children.
				cx.ui
					.toggle_class(kids, "sf-hidden", node.children().is_empty());
			}
		},
		Kind::Toast if pass.props => {
			toast(cx, node, m);
		},
		_ => {},
	}
}

/// The status strip: groups, then its children split by side.
fn status<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let el = m.el;
	if pass.first || m.get::<Strip>().is_none() {
		let ui = &mut *cx.ui;
		let row = ui.create(Tag::Div);
		ui.add_class(row, "sf-st-row");
		let left = ui.create(Tag::Div);
		ui.add_class(left, "sf-st-l");
		let right = ui.create(Tag::Div);
		ui.add_class(right, "sf-st-r");
		ui.append(row, left);
		ui.append(row, right);
		ui.append(el, row);
		*m.state::<Strip>() =
			Strip { row: Some(row), left: Some(left), right: Some(right), ..Strip::default() };
		m.fit = Some(FitWhen { resize: true, ..FitWhen::default() });
	}
	if pass.props {
		let p = Props(node.props());
		cx.ui.toggle_class(el, "transparent", p.flag("transparent"));
		cx.ui.set_attr(el, "role", "group");
		if p.str("aria").is_none() {
			cx.ui.set_attr(el, "aria-label", tr!("chrome.status"));
		}
	}
	let (mut lefts, mut rights) = (Vec::new(), Vec::new());
	for id in node.children() {
		let id: &str = id.as_ref();
		let right = cx
			.doc()
			.get(id)
			.is_some_and(|n| n.kind() == Kind::Seg && Props(n.props()).str("side") == Some("right"));
		if right {
			rights.push(id.to_owned());
		} else {
			lefts.push(id.to_owned());
		}
	}
	let strip = m.state::<Strip>();
	let (Some(left), Some(right)) = (strip.left, strip.right) else {
		return;
	};
	let lefts = cx.place_children(left, &lefts);
	let rights = cx.place_children(right, &rights);
	m.kids = lefts.iter().chain(&rights).cloned().collect();
	let strip = m.state::<Strip>();
	strip.lefts = lefts;
	strip.rights = rights;
}

/// A segment: icon and spans.
fn seg<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let ui = &mut *cx.ui;
	if m.get::<Seg>().is_none_or(|s| s.text.is_none()) {
		let icon = ui.create(Tag::Span);
		ui.add_class(icon, "sf-seg-ic");
		ui.add_class(icon, "sf-hidden");
		let kids = ui.create(Tag::Span);
		ui.add_class(kids, "sf-seg-k");
		let text = ui.create(Tag::Span);
		ui.add_class(text, "sf-seg-t");
		ui.append(m.el, icon);
		ui.append(m.el, kids);
		ui.append(m.el, text);
		m.slot = Some(kids);
		*m.state::<Seg>() = Seg { icon: Some(icon), text: Some(text), ..Seg::default() };
	}
	let p = Props(node.props());
	// The named `icon`, else the one the role names (`omp.status.git` → branch).
	let icon = p.str("icon").and_then(icons::named).or_else(|| {
		p.str("role")
			.and_then(|r| r.strip_prefix("omp.status."))
			.and_then(icons::named)
	});
	let spans = p.spans_or_text();
	if let Some(kids) = m.slot {
		ui.toggle_class(kids, "sf-hidden", node.children().is_empty());
	}
	let s = m.state::<Seg>();
	let (Some(holder), Some(text_el)) = (s.icon, s.text) else {
		return;
	};
	if s.shown != icon {
		chips::set_icon(ui, holder, icon);
		ui.toggle_class(holder, "sf-hidden", icon.is_none());
		s.shown = icon;
	}
	if s.spans.as_ref() != Some(&spans) {
		text::render(ui, text_el, &spans);
		s.spans = Some(spans);
	}
}

/// A toast: shows kit's toast when its props differ from what the node's
/// record in [`Chrome::toasts`](crate::view::Chrome::toasts) showed (none: a
/// new toast), it changed since a snapshot restored the document, the view
/// is in sight and the notice's stay has not ended since its props arrived;
/// otherwise it is only recorded: one that came with the snapshot, one in a
/// pane drawn out of sight (a hidden tab's picture) or one its view draws
/// late (its tab shown again) is old news.
fn toast<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &Mounted) {
	let p = Props(node.props());
	cx.ui.set_attr(m.el, "aria-hidden", "true");
	if cx.st.host.copy {
		return;
	}
	let text = p.str("text").unwrap_or_default().to_owned();
	let sub = p.str("sub").unwrap_or_default().to_owned();
	let tone = p.tone().unwrap_or_default().to_owned();
	let ttl = p.count("ttl");
	let next = (text, sub, tone, ttl);
	let restored = node.version() <= cx.surface.doc().restored();
	let action = p.str("action").filter(|a| !a.is_empty()).map(|act| {
		let label = p
			.str("label")
			.map_or_else(|| view::label(act), str::to_owned);
		(act.to_owned(), label)
	});
	let level = match next.2.as_str() {
		"error" => ToastLevel::Error,
		"info" | "accent" => ToastLevel::Info,
		_ => ToastLevel::Success,
	};
	let has_button = action.is_some();
	#[expect(clippy::cast_precision_loss, reason = "ms, far below 2^52")]
	let (stay, since) = (
		ttl.map_or_else(|| level.stay(has_button), |ttl| (ttl as f64).min(level.stay(has_button))),
		cx.env.surfaces.clock().saturating_sub(node.arrived()) as f64,
	);
	let quiet = restored || cx.st.out_of_sight() || since >= stay;
	let t = cx.st.chrome.toasts.entry(node.id().to_owned()).or_default();
	if t.shown.as_ref() == Some(&next) {
		return;
	}
	if quiet {
		t.shown = Some(next);
		return;
	}
	let rc = std::rc::Rc::clone(cx.rc);
	let ui = &mut *cx.ui;
	match action {
		Some((act, label)) => {
			let id = node.id().to_owned();
			stencil_kit::toast_action(ui, level, &next.0, &next.1, &label, "", move |_: &mut A| {
				let Ok(mut st) = rc.try_borrow_mut() else {
					return;
				};
				view::queue_act(&mut st, &id, None, &act, Modifiers::default());
				if st.host.phone {
					let feel = if act == "undo" {
						Haptic::Success
					} else {
						Haptic::Light
					};
					st.out.push(Output::Haptic(feel));
				}
			});
		},
		None => stencil_kit::toast_level(ui, level, &next.0, &next.1),
	}
	let body = ui.body();
	let shown = ui
		.children(body)
		.iter()
		.rev()
		.copied()
		.find(|&n| ui.has_class(n, "toast"));
	// One row with a button a thumb can hit on a phone (`omp-chat-touch.css`).
	if let Some(shown) = shown {
		ui.toggle_class(shown, "sf-toast-act", has_button);
	}
	if let (Some(shown), Some(ttl)) = (shown, ttl) {
		#[expect(clippy::cast_precision_loss, reason = "ttl in ms, far below 2^52")]
		let ms = ttl as f64;
		ui.after(ms, move |app: &mut A| take_down(app.ui(), shown));
	}
	t.el = shown;
	t.lifted = None;
	t.shown = Some(next);
}

/// Keeps the view's toast notices still up over the surface's dock, their
/// nodes mounted or not; returns whether it moved one.
///
/// Each gets `--toast-bottom` [`TOAST_GAP`] above the dock region when that
/// holds something on screen (the program's composer stays in sight under
/// it), else none: kit's place at the window's bottom. A variable, not
/// `bottom`, so a sheet that anchors toasts at the top (Tern's phone) keeps
/// them there rather than stretching them down to the dock. A notice gone
/// (its stay ended, or a newer one replaced it) is let go of.
pub fn lift<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let ui = &mut *cx.ui;
	let st = &mut *cx.st;
	let mut up = false;
	for t in st.chrome.toasts.values_mut() {
		t.el = t
			.el
			.filter(|&el| ui.contains(el) && ui.has_class(el, "toast"));
		up |= t.el.is_some();
	}
	if !up {
		return false;
	}
	let r = ui.rect(st.regions[1]);
	let height = ui.viewport.h;
	let docked = r.w > 0.0 && r.h > 0.0 && r.y > 0.0 && r.y < height;
	let mut moved = false;
	for t in st.chrome.toasts.values_mut() {
		let Some(el) = t.el else { continue };
		let bottom = docked.then(|| {
			// The toast's zoom multiplies the px written into its style.
			let zoom = ui.current_zoom(el).max(f32::EPSILON);
			(height - r.y + TOAST_GAP) / zoom
		});
		if t.lifted != bottom {
			t.lifted = bottom;
			// It keeps to the dock as the dock moves, at once: kit's glide
			// of `bottom` (raised over a modal sheet) would show a new
			// notice over the composer and leave it there while the
			// composer grows.
			let style = InlineStyle::new().with_text(Property::TransitionProperty, "none");
			let style = match bottom {
				Some(b) => style.with_var("--toast-bottom", Length::Px(b)),
				None => style,
			};
			ui.set_style(el, style);
			moved = true;
		}
	}
	moved
}

/// Forgets the toasts whose node is gone from `doc` (or no longer a
/// toast), taking down a notice still up: an id used again names a new
/// toast, shown even with the same props.
pub fn prune<A: 'static>(ui: &mut Ui<A>, st: &mut State, doc: &Document) {
	st.chrome.toasts.retain(|id, t| {
		let live = doc.get(id).is_some_and(|n| n.kind() == Kind::Toast);
		if !live
			&& let Some(el) = t.el
			&& ui.contains(el)
			&& ui.has_class(el, "toast")
		{
			ui.remove(el);
		}
		live
	});
}

/// Fades toast `el` out and removes it.
fn take_down<A: HasUi>(ui: &mut Ui<A>, el: NodeId) {
	if !ui.contains(el) {
		return;
	}
	let frames = vec![
		KeyframeSpec {
			offset: None,
			easing: None,
			props:  vec![(Property::Opacity, "1".to_owned())],
		},
		KeyframeSpec {
			offset: None,
			easing: None,
			props:  vec![
				(Property::Opacity, "0".to_owned()),
				(Property::Transform, "translate(-50%,6px)".to_owned()),
			],
		},
	];
	let anim = ui.animate(el, frames, Timing {
		duration: TOAST_FADE_MS,
		fill: Fill::Forwards,
		..Timing::default()
	});
	ui.on_finish(anim, move |app: &mut A| {
		let ui = app.ui();
		if ui.contains(el) {
			ui.remove(el);
		}
	});
}

/// Restores all segments before the level's shared natural-width measurement.
pub fn unfit<A: HasUi>(cx: &mut Cx<'_, A>, m: &Mounted) {
	let Some(strip) = m.get::<Strip>() else {
		return;
	};
	for id in strip.lefts.iter().chain(&strip.rights) {
		if let Some(child) = cx.st.nodes.get(id) {
			cx.ui.remove_class(child.el, "sf-drop");
			cx.ui.remove_class(child.el, "shrinks");
		}
	}
	for side in [strip.left, strip.right].into_iter().flatten() {
		cx.ui.remove_class(side, "shrinks");
	}
}

/// Fits a status strip: drops and truncates segments to its width.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	if node.kind() != Kind::Status {
		return;
	}
	let Some(strip) = m.get::<Strip>() else {
		return;
	};
	let Some(row) = strip.row else { return };
	// Drop order: both sides from their edges inwards, interleaved; the
	// right side's segment first on a tie ("later drops first").
	let mut ranked: Vec<(usize, bool, &String)> = strip
		.lefts
		.iter()
		.enumerate()
		.map(|(i, id)| (i, false, id))
		.collect();
	let n_right = strip.rights.len();
	ranked.extend(
		strip
			.rights
			.iter()
			.enumerate()
			.map(|(i, id)| (n_right - 1 - i, true, id)),
	);
	ranked.sort_by_key(|&(rank, right, _)| (rank, right));
	let segs: Vec<(String, NodeId)> = ranked
		.into_iter()
		.filter_map(|(_, _, id)| cx.st.nodes.get(id).map(|k| (id.clone(), k.el)))
		.collect();
	let ui = &mut *cx.ui;
	let available = ui.box_size(row).w;
	let widths: Vec<f32> = segs.iter().map(|&(_, el)| ui.box_size(el).w).collect();
	let cell = cx.env.cell.w;
	let surface = cx.surface;
	let doc = surface.doc();
	let (mut priorities, mut mins) =
		(Vec::with_capacity(segs.len()), Vec::with_capacity(segs.len()));
	for (id, _) in &segs {
		let Some(n) = doc.get(id).filter(|n| n.kind() == Kind::Seg) else {
			// Other children never drop and never shrink.
			priorities.push(f64::INFINITY);
			mins.push(None);
			continue;
		};
		let p = Props(n.props());
		priorities.push(p.num("priority").unwrap_or(0.0));
		#[expect(clippy::cast_possible_truncation, reason = "px widths")]
		let min = p
			.obj("min")
			.and_then(|b| b.get("w"))
			.and_then(Extent::parse)
			.and_then(|e| match e {
				Extent::Ch(c) => Some(c as f32 * cell),
				Extent::Fraction(f) => Some(f as f32 * available),
				Extent::Lines(_) => None,
			});
		mins.push(min);
	}
	let kept = kept_segments(&widths, &priorities, &mins, available);
	let alone = kept.iter().filter(|&&k| k).count() == 1;
	let ui = &mut *cx.ui;
	let mut sides_shrink = [false; 2];
	for (i, &(_, el)) in segs.iter().enumerate() {
		let shrinks = kept[i] && (mins[i].is_some() || alone);
		ui.toggle_class(el, "sf-drop", !kept[i]);
		ui.toggle_class(el, "shrinks", shrinks);
		if shrinks && let Some(side) = ui.parent(el) {
			sides_shrink[usize::from(Some(side) == strip.right)] |= true;
		}
	}
	// Only a side holding a shrinking segment gives up width: a side of
	// fixed segments that shrank would push them over its neighbour.
	for (side, shrinks) in [strip.left, strip.right].into_iter().zip(sides_shrink) {
		if let Some(side) = side {
			ui.toggle_class(side, "shrinks", shrinks);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn all_fit_keeps_everything() {
		assert_eq!(
			kept_segments(&[50.0, 60.0, 40.0], &[0.0, 1.0, 2.0], &[None, None, None], 150.0),
			vec![true, true, true]
		);
		assert!(kept_segments(&[], &[], &[], 0.0).is_empty());
	}

	#[test]
	fn drops_by_ascending_priority_until_it_fits() {
		let widths = [50.0, 60.0, 40.0, 30.0];
		let prio = [5.0, 1.0, 3.0, 2.0];
		let none = [None; 4];
		// 180 needed, 150 available: the priority-1 segment goes.
		assert_eq!(kept_segments(&widths, &prio, &none, 150.0), vec![true, false, true, true]);
		// 100 available: then priority 2 goes too, then priority 3.
		assert_eq!(kept_segments(&widths, &prio, &none, 100.0), vec![true, false, true, false]);
		assert_eq!(kept_segments(&widths, &prio, &none, 60.0), vec![true, false, false, false]);
	}

	#[test]
	fn the_last_segment_stays_to_truncate() {
		assert_eq!(kept_segments(&[80.0, 90.0], &[1.0, 2.0], &[None, None], 10.0), vec![false, true]);
	}

	#[test]
	fn ties_drop_the_later_segment_first() {
		let widths = [40.0, 40.0, 40.0];
		assert_eq!(kept_segments(&widths, &[1.0, 1.0, 1.0], &[None; 3], 90.0), vec![
			true, true, false
		]);
		assert_eq!(kept_segments(&widths, &[1.0, 1.0, 1.0], &[None; 3], 50.0), vec![
			true, false, false
		]);
		// A lower priority still goes before a tie.
		assert_eq!(kept_segments(&widths, &[0.0, 1.0, 1.0], &[None; 3], 90.0), vec![
			false, true, true
		]);
	}

	#[test]
	fn min_widths_let_segments_truncate_instead_of_dropping() {
		let widths = [120.0, 60.0];
		// 180 wide, 140 available: the path may shrink to 70, so both stay.
		assert_eq!(kept_segments(&widths, &[5.0, 1.0], &[Some(70.0), None], 140.0), vec![true, true]);
		// Not even the min fits beside it: the low-priority one drops.
		assert_eq!(kept_segments(&widths, &[5.0, 1.0], &[Some(90.0), None], 140.0), vec![
			true, false
		]);
		// A min above the natural width asks for nothing more.
		assert_eq!(kept_segments(&[30.0, 30.0], &[1.0, 1.0], &[Some(80.0), None], 60.0), vec![
			true, true
		]);
	}
}
