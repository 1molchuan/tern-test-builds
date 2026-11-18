//! Discrete wheel travel reserved along a scroll chain and applied each frame
//! with the shared critically damped [`crate::WheelScroll`] accumulator.

use super::{EventKind, dispatch::queue, scroll, smooth, snap};
use crate::{Document, NodeId, WheelScroll};

/// One container's independent wheel glides. Keep positions in f64 so rounding
/// a displayed f32 offset each frame cannot change the requested final travel.
#[derive(Debug)]
pub(super) struct Animation {
	pub(super) node: NodeId,
	position:        [f64; 2],
	axes:            [WheelScroll; 2],
}

impl Animation {
	pub(super) fn active(&self) -> bool {
		self.axes.iter().any(WheelScroll::active)
	}
}

/// Pending offsets, used by snap-wheel selection and scroll chaining rather
/// than the as-yet-unmoved view.
pub(super) fn target(doc: &Document, node: NodeId) -> Option<[f32; 2]> {
	let anim = doc.input.wheels.iter().find(|a| a.node == node)?;
	let max = doc.max_scroll(node);
	Some(std::array::from_fn(|axis| {
		anim.axes[axis].target(anim.position[axis], f64::from(max[axis])) as f32
	}))
}

/// Moves `node`'s wheel glide by `delta` (where it is and where it heads),
/// as its content moved.
pub(super) fn shift(doc: &mut Document, node: NodeId, delta: [f32; 2]) {
	for anim in doc.input.wheels.iter_mut().filter(|a| a.node == node) {
		for (axis, d) in delta.into_iter().enumerate() {
			anim.position[axis] += f64::from(d);
		}
	}
}

/// A reversal discards opposite pending travel throughout the chain, including
/// an ancestor that the new step may no longer reach.
pub(super) fn reverse(doc: &mut Document, path: &[NodeId], delta: [f32; 2]) {
	for anim in &mut doc.input.wheels {
		if !path.contains(&anim.node) {
			continue;
		}
		for (axis, &d) in delta.iter().enumerate() {
			let gap = anim.axes[axis].target(anim.position[axis], f64::MAX) - anim.position[axis];
			if gap * f64::from(d) < 0.0 {
				anim.axes[axis].clear();
			}
		}
	}
	doc.input.wheels.retain(|anim| anim.active());
}

/// Stops pending wheel travel in the target's chain when a direct gesture or
/// a pointer interaction takes over, without applying the discarded distance.
pub(super) fn cancel_path(doc: &mut Document, target: NodeId) {
	let mut running = std::mem::take(&mut doc.input.wheels);
	running.retain(|anim| {
		let cancel = doc
			.inclusive_ancestors(target)
			.any(|node| node == anim.node);
		if cancel {
			snap::forget(doc, anim.node);
		}
		!cancel
	});
	doc.input.wheels = running;
}

/// Reserves each step against pending targets, passing only unclaimed travel
/// to ancestors. A box whose `overscroll-behavior` stops the travel
/// ([`scroll::stops_chain`]) consumes the whole remainder, exactly as in
/// immediate wheel scrolling; no hidden travel accumulates at an edge.
pub(super) fn push(
	doc: &mut Document,
	path: &[NodeId],
	delta: [f32; 2],
) -> (Option<NodeId>, [f32; 2]) {
	let mut remaining = delta.map(f64::from);
	let now = doc.input.time.unwrap_or(doc.now);
	let mut first = None;
	for &node in path {
		if remaining == [0.0; 2] {
			break;
		}
		let stops = scroll::stops_chain(doc, node, remaining.map(|d| d != 0.0));
		if let Some(sc) = scroll::scroller(doc, node)
			&& reserve(doc, node, sc, &mut remaining, now)
		{
			first.get_or_insert(node);
		}
		if stops {
			remaining = [0.0; 2];
		}
	}
	(first, remaining.map(|v| v as f32))
}

/// Reserves what scroller `node` (`sc`) can take of `remaining` on its glide,
/// leaving the rest in `remaining`; returns whether it accepted any.
fn reserve(
	doc: &mut Document,
	node: NodeId,
	sc: scroll::Scroller,
	remaining: &mut [f64; 2],
	now: f64,
) -> bool {
	let old = doc.node(node).scroll;
	let index = doc.input.wheels.iter().position(|a| a.node == node);
	let mut accepted = [0.0; 2];
	for axis in 0..2 {
		let d = remaining[axis];
		if sc.user[axis] && d != 0.0 {
			let base = index.map_or_else(
				|| f64::from(old[axis]),
				|i| {
					let anim = &doc.input.wheels[i];
					anim.axes[axis].target(anim.position[axis], f64::from(sc.max[axis]))
				},
			);
			let next = (base + d).clamp(0.0, f64::from(sc.max[axis]));
			let taken = next - base;
			if taken != 0.0 {
				accepted[axis] = d;
			}
			let rest = d - taken;
			remaining[axis] = if rest * d > 0.0 { rest } else { 0.0 };
		}
	}
	if accepted == [0.0; 2] {
		return false;
	}
	let index = index.unwrap_or_else(|| {
		// Starting wheel motion interrupts programmatic/snap animation.
		// An existing wheel glide must retain its speed and pending target.
		smooth::cancel(doc, node);
		doc.input.wheels.push(Animation {
			node,
			position: old.map(f64::from),
			axes: std::array::from_fn(|_| WheelScroll::default()),
		});
		doc.input.wheels.len() - 1
	});
	let anim = &mut doc.input.wheels[index];
	for (axis, &d) in accepted.iter().enumerate() {
		if d != 0.0 {
			anim.axes[axis].push(d, now, anim.position[axis], f64::from(sc.max[axis]));
		}
	}
	snap::scrolled(doc, node, old);
	true
}

/// Applies this frame's share, or all pending travel when preferences disable
/// motion. The retained list owns its allocation again after every tick.
pub(super) fn tick(doc: &mut Document) -> bool {
	if doc.input.wheels.is_empty() {
		return false;
	}
	if doc.needs_flush() {
		doc.flush();
	}
	let now = doc.now;
	let animate = doc.host.prefs.smooth_scroll && !doc.reduced_motion;
	let mut running = std::mem::take(&mut doc.input.wheels);
	running.retain(|anim| {
		if !doc.contains(anim.node) || !doc.is_attached(anim.node) {
			return false;
		}
		let Some(sc) = scroll::scroller(doc, anim.node) else {
			return false;
		};
		let old = doc.node(anim.node).scroll;
		for axis in 0..2 {
			if !sc.user[axis] {
				anim.axes[axis].clear();
				continue;
			}
			let end = f64::from(sc.max[axis]);
			let target = anim.axes[axis].target(anim.position[axis], end);
			let step = anim.axes[axis].step(now, animate);
			let next = if anim.axes[axis].active() {
				anim.position[axis] + step
			} else {
				target
			};
			anim.position[axis] = next.clamp(0.0, end);
			// At the edge it heads for, travel past it (content that shrank)
			// is dropped; the edge it leaves keeps the glide, which may not
			// have moved yet.
			if anim.position[axis] == target && (target == 0.0 || target == end) {
				anim.axes[axis].clear();
			}
		}
		let next = anim.position.map(|v| v as f32);
		if next != old {
			doc.set_scroll_offset(anim.node, next[0], next[1]);
			doc.node_mut(anim.node).input.last_scroll = now;
			if !doc.input.scrolling.contains(&anim.node) {
				doc.input.scrolling.push(anim.node);
			}
			queue(doc, EventKind::Scroll, anim.node);
		}
		anim.active()
	});
	doc.input.wheels = running;
	!doc.input.wheels.is_empty()
}
