//! The dock's own motion: exits kept as [`Ghost`]s, arrivals revealed and
//! the glide of `main` they cause ([`Flip`]), and swapped text.

use super::*;

/// A spring of `ms` plays out over this many times its duration (a smooth
/// spring has settled by then).
const SPRING_TAIL: f64 = 1.25;

/// How long a swapped text takes to narrow to a shorter one ([`swap_text`]),
/// as a smooth spring's duration (ms).
const SWAP_GLIDE_MS: f64 = 300.0;

/// Fits and ticks a [`Flip`] waits for the host to move `main` before it
/// lets go.
const FLIP_TRIES: u8 = 4;

/// Custom property `name` of `el` as a time in ms (`120ms`, `.3s`); `None`
/// unless set and positive.
fn var_ms<A: 'static>(ui: &Ui<A>, el: NodeId, name: &str) -> Option<f64> {
	let text = ui.node(el).style().computed.var(name)?.trim();
	let ms = match text.strip_suffix("ms") {
		Some(ms) => ms.trim().parse::<f64>().ok()?,
		None => text.strip_suffix('s')?.trim().parse::<f64>().ok()? * 1000.0,
	};
	(ms > 0.0).then_some(ms)
}

/// How long dropped `el` leaves for ([`Ghost`]): its `--sf-exit` when it is
/// laid out in the dock or the layer (a sheet such as a phone picker) of a
/// view in sight ([`Host::visible`]).
pub(super) fn exit_ms<A: 'static>(ui: &Ui<A>, st: &State, el: NodeId) -> Option<f64> {
	if !st.host.visible || !ui.contains(el) || !ui.node(el).layout().has_box {
		return None;
	}
	let ms = var_ms(ui, el, "--sf-exit")?;
	ui.ancestors(el)
		.any(|a| a == st.regions[1] || a == st.regions[2])
		.then_some(ms)
}

/// Turns dropped node `id`'s element `el` into a [`Ghost`] leaving over
/// `exit` ms.
pub(super) fn ghost<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: &str, el: NodeId, exit: f64) {
	let glide = var_ms(ui, el, "--sf-glide-out");
	ui.remove_attr(el, "data-id");
	ui.set_attr(el, "inert", "");
	ui.set_attr(el, "aria-hidden", "true");
	ui.add_class(el, "sf-ghost");
	let until = ui.now + exit;
	st.dock_motion.ghosts.push(Ghost {
		id: Some(id.to_owned()),
		el,
		until,
		pass: st.walk.pass,
		glide,
	});
}

/// Ends the exit of a [`Ghost`] of node `id` begun in an earlier sync (one
/// begun in this sync is the old element of a node drawn anew under its id,
/// its kind changed: it keeps leaving): removes it. True when it still took
/// room, which the new element takes over (no reveal, nothing moves).
pub(super) fn revive<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: &str) -> bool {
	let Some(at) = st
		.dock_motion
		.ghosts
		.iter()
		.position(|g| g.pass != st.walk.pass && g.id.as_deref() == Some(id))
	else {
		return false;
	};
	let g = st.dock_motion.ghosts.swap_remove(at);
	if !ui.contains(g.el) {
		return false;
	}
	let took = ui.node(g.el).layout().has_box;
	ui.remove(g.el);
	took
}

/// Arms a [`Flip`] of `main` from where it shows now (the last layout, a
/// running flip included, which this one takes over). None while `main`
/// shows nowhere to glide from: its view is out of sight
/// ([`Host::visible`]), or that layout gave it no box (a pane just laid
/// out again, whose transcript would glide in from the window's top).
pub(super) fn arm_flip<A: 'static>(ui: &mut Ui<A>, st: &mut State, ms: Option<f64>) {
	let main = st.regions[0];
	if !st.host.visible || !ui.node(main).layout().has_box {
		return;
	}
	let from = ui.rect_now(main).y;
	if let Some(anim) = st.dock_motion.flip_anim.take() {
		ui.anim_cancel(anim);
	}
	st.dock_motion.flip = Some(Flip { from, ms, tries: FLIP_TRIES });
}

/// Plays an armed [`Flip`] once the host has moved `main` (read from the
/// layout as it is, never forcing one): `main` slides from where it showed
/// to its new place on `transform` alone. True while it still waits.
pub(super) fn settle_flip<A: 'static>(ui: &mut Ui<A>, st: &mut State) -> bool {
	let Some(mut flip) = st.dock_motion.flip.take() else {
		return false;
	};
	let Some(ms) = flip.ms else {
		return false;
	};
	let main = st.regions[0];
	let by = flip.from - ui.rect_now(main).y;
	if by.abs() < 0.5 {
		flip.tries = flip.tries.saturating_sub(1);
		st.dock_motion.flip = (flip.tries > 0).then_some(flip);
		return st.dock_motion.flip.is_some();
	}
	if !st.motionless(ui) {
		#[expect(clippy::cast_possible_truncation, reason = "a spring's duration in seconds")]
		let easing = TimingFunction::Spring { duration: (ms / 1000.0) as f32, bounce: 0.0 };
		st.dock_motion.flip_anim = Some(ui.animate(
			main,
			frames([
				Frame::new().set(Property::Transform, format!("translateY({}px)", st.css(by))),
				Frame::new().set(Property::Transform, "translateY(0px)"),
			]),
			timing(ms * SPRING_TAIL, easing, Fill::None),
		));
	}
	false
}

/// Removes the [`Ghost`]s whose time is up (or whose element went with its
/// parent), arming the glide of what one held up, and plays a [`Flip`] the
/// host's layout has made due; returns when the next is due (document ms).
pub(super) fn reap<A: 'static>(ui: &mut Ui<A>, st: &mut State, now: f64) -> Option<f64> {
	let mut next: Option<f64> = None;
	let mut due = |t: f64| next = Some(next.map_or(t, |n: f64| n.min(t)));
	let mut gone = None;
	st.dock_motion.ghosts.retain(|g| {
		if !ui.contains(g.el) {
			return false;
		}
		if now >= g.until {
			if let Some(ms) = g.glide.filter(|_| ui.node(g.el).layout().has_box) {
				gone = Some(gone.map_or(ms, |m: f64| m.max(ms)));
			}
			ui.remove(g.el);
			return false;
		}
		due(g.until);
		true
	});
	// The removals are not laid out yet: `main` shows where it was, and what
	// they held up glides down from there.
	if gone.is_some() {
		arm_flip(ui, st, gone);
	}
	if settle_flip(ui, st) || st.dock_motion.flip.is_some() {
		due(now);
	}
	next
}

/// Reveals the dock's new children that declare `--sf-glide-in`, now laid
/// out, upward from their bottom edge (`clip-path` and `transform`, their
/// layout boxes put), and gives the [`Flip`] armed when they arrived its
/// spring, so what they pushed up glides there.
pub(super) fn glide_in<A: HasUi>(cx: &mut Cx<'_, A>) {
	let mut ms = None;
	for el in std::mem::take(&mut cx.st.dock_motion.arrivals) {
		let ui = &mut *cx.ui;
		if !ui.contains(el) || !ui.node(el).layout().has_box {
			continue;
		}
		let Some(glide) = var_ms(ui, el, "--sf-glide-in") else {
			continue;
		};
		ms = Some(ms.map_or(glide, |m: f64| m.max(glide)));
		if cx.st.motionless(ui) {
			continue;
		}
		let h = cx.st.css(ui.node(el).layout().height);
		#[expect(clippy::cast_possible_truncation, reason = "a spring's duration in seconds")]
		let easing = TimingFunction::Spring { duration: (glide / 1000.0) as f32, bounce: 0.0 };
		ui.animate(
			el,
			frames([
				Frame::new()
					.set(Property::Transform, format!("translateY({}px)", (h * 0.25).min(4.0)))
					.set(Property::ClipPath, "inset(100% 0px 0px 0px)"),
				Frame::new()
					.set(Property::Transform, "translateY(0px)")
					.set(Property::ClipPath, "inset(0% 0px 0px 0px)"),
			]),
			timing(glide * SPRING_TAIL, easing, Fill::None),
		);
	}
	match (&mut cx.st.dock_motion.flip, ms) {
		(Some(flip), Some(ms)) if flip.ms.is_none() => flip.ms = Some(ms),
		(Some(flip), None) if flip.ms.is_none() => cx.st.dock_motion.flip = None,
		_ => {},
	}
	settle_flip(cx.ui, cx.st);
}

/// Starts a text swap on `el` where its CSS sets `--sf-swap` (a time): its
/// children move into a `span.sf-was` laid over what the caller draws next,
/// and `.sf-swap-a`/`.sf-swap-b` flip, so the CSS plays the old text out and
/// the new one in (an animation restarts on its new name). A shorter new
/// text narrows `el` on a smooth spring of [`SWAP_GLIDE_MS`] rather than at
/// once, so what sits beside it glides. A swap still under way is cut
/// short. Returns the `span.sf-was` and how long it stays, for
/// [`State::linger`]; `None`, `el` untouched, where the CSS asks for no swap.
pub fn swap_text<A: 'static>(ui: &mut Ui<A>, el: NodeId) -> Option<(NodeId, f64)> {
	let ms = var_ms(ui, el, "--sf-swap")?;
	let node = ui.node(el);
	// Layout is in window px; the region's zoom (`--sf-zoom`) unzooms it.
	let zoom = node
		.style()
		.computed
		.var("--sf-zoom")
		.and_then(|z| z.trim().parse::<f32>().ok())
		.filter(|z| *z > 0.0)
		.unwrap_or(1.0);
	let width = node.layout().width / zoom;
	let still = ui.reduced_motion || ui.ancestors(el).any(|a| ui.has_class(a, "sf-still"));
	if width > 0.0 && !still {
		#[expect(clippy::cast_possible_truncation, reason = "a spring's duration in seconds")]
		let easing =
			TimingFunction::Spring { duration: (SWAP_GLIDE_MS / 1000.0) as f32, bounce: 0.0 };
		ui.animate(
			el,
			frames([
				Frame::new().set(Property::MinWidth, format!("{width}px")),
				Frame::new().set(Property::MinWidth, "0px"),
			]),
			timing(SWAP_GLIDE_MS * SPRING_TAIL, easing, Fill::None),
		);
	}
	let was = ui.create(Tag::Span);
	ui.add_class(was, "sf-was");
	for kid in ui.children(el).to_vec() {
		if ui.node(kid).pseudo.is_some() {
			continue;
		}
		if ui.has_class(kid, "sf-was") {
			ui.remove(kid);
		} else {
			ui.lift(kid);
			ui.append(was, kid);
		}
	}
	ui.append(el, was);
	let a = ui.has_class(el, "sf-swap-a");
	ui.toggle_class(el, "sf-swap-a", !a);
	ui.toggle_class(el, "sf-swap-b", a);
	Some((was, ms))
}

impl State {
	/// Whether the view plays none of its own motion (the dock's reveals and
	/// glides, layout transitions): motion is reduced (the system's, or the
	/// host's `.sf-still`), or the view is out of sight ([`Env::visible`]),
	/// where a host lays it out only for a picture of it and what arrived
	/// shows as arrived.
	pub(crate) fn motionless<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.reduced_motion || ui.has_class(self.regions[0], "sf-still") || !self.host.visible
	}

	/// Keeps `el`, a part of a drawn node its CSS plays out (a label's old
	/// text), for `ms` before removing it ([`Ghost`]).
	pub(crate) fn linger<A: 'static>(&mut self, ui: &mut Ui<A>, el: NodeId, ms: f64) {
		ui.set_attr(el, "aria-hidden", "true");
		self.dock_motion.ghosts.push(Ghost {
			id: None,
			el,
			until: ui.now + ms,
			pass: self.walk.pass,
			glide: None,
		});
	}
}
