//! The mochi lift: a spring chain the user stretches by dragging the cat.

/// One link of the chain: horizontal offset and velocity.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StretchSegment {
	/// Horizontal offset, pose units.
	pub x:        f64,
	/// Horizontal velocity per step.
	pub velocity: f64,
}

/// Spring chain behind the drag-to-stretch lift.
///
/// Dragging up raises [`StretchChain::up_offset`] and ratchets the morph
/// `stretch_t`, horizontal drag kicks the top segment, and the wobble
/// propagates down the depth-tapered segments. Steps once per frame
/// (unnormalized, as in Swift).
#[derive(Clone, Debug, Default)]
pub struct StretchChain {
	/// Segments from the head down.
	segments:  [StretchSegment; Self::SEGMENT_COUNT],
	/// Upward pull, points.
	up_offset: f64,
	/// Morph 0…1 between `stretch-start` and `stretch-end`.
	stretch_t: f64,
	/// A drag is in progress.
	dragging:  bool,
}

impl StretchChain {
	/// Pull of every segment toward its parent.
	pub const COUPLING: f64 = 0.28;
	/// Velocity damping per step.
	pub const DAMPING: f64 = 0.84;
	/// Per-depth taper of the maximum offset.
	pub const DEPTH_TAPER: f64 = 0.85;
	/// Drag distance before a press becomes a stretch drag, points.
	pub const DRAG_START_THRESHOLD: f64 = 4.0;
	/// Velocity kick per point of horizontal drag.
	pub const IMPULSE: f64 = 0.002;
	/// The render caps the lift morph at this fraction of the chain's
	/// `stretch_t` (see [`StretchChain::lift_morph_t`]).
	pub const LIFT_ELONGATION_MAX: f64 = 0.5;
	/// Maximum offset of the top segment.
	pub const MAX_DX: f64 = 2.5;
	/// Upward drag that fully stretches the cat, points.
	pub const MAX_UP_OFFSET: f64 = 140.0;
	/// Per-step ease of the lift back down after a drag.
	pub const RELEASE_EASE: f64 = 0.32;
	/// Number of chain segments.
	pub const SEGMENT_COUNT: usize = 6;
	/// Pull of every segment back to center.
	pub const SPRING: f64 = 0.10;

	/// The segments, head first.
	pub const fn segments(&self) -> &[StretchSegment; Self::SEGMENT_COUNT] {
		&self.segments
	}

	/// Upward pull, points.
	pub const fn up_offset(&self) -> f64 {
		self.up_offset
	}

	/// Morph 0…1 (raw; physics, activity and hit testing use this).
	pub const fn stretch_t(&self) -> f64 {
		self.stretch_t
	}

	/// Whether a drag is in progress.
	pub const fn dragging(&self) -> bool {
		self.dragging
	}

	/// Morph value the render consumes (`RenderState::stretch_t`): the lift
	/// draws the stretch pose at resting head scale, so the full morph would
	/// hang as an extreme noodle; capping it keeps the droop bounded and
	/// proportional to the pull.
	pub fn lift_morph_t(&self) -> f64 {
		self.stretch_t.clamp(0.0, 1.0) * Self::LIFT_ELONGATION_MAX
	}

	/// Largest of the morph, every segment's offset and velocity relative to
	/// its cap, and the lift, clamped to 1.
	pub fn activity(&self) -> f64 {
		let mut segment_activity: f64 = 0.0;
		for (i, segment) in self.segments.iter().enumerate() {
			let local_max = Self::local_max(i);
			segment_activity = segment_activity
				.max(segment.x.abs() / local_max)
				.max(segment.velocity.abs() / local_max);
		}
		self
			.stretch_t
			.max(segment_activity)
			.max(self.up_offset / Self::MAX_UP_OFFSET)
			.min(1.0)
	}

	/// Starts a drag.
	pub const fn begin_drag(&mut self) {
		self.dragging = true;
	}

	/// Applies a drag delta: `delta_y` is the upward pull in points (positive
	/// is up, whatever the caller's axis), `delta_x` the horizontal motion.
	pub fn drag(&mut self, delta_y: f64, delta_x: f64) {
		if !self.dragging {
			return;
		}
		let positive = delta_y.max(0.0);
		self.up_offset = positive.min(Self::MAX_UP_OFFSET);
		self.stretch_t = self
			.stretch_t
			.max((positive / Self::MAX_UP_OFFSET).min(1.0));
		self.segments[0].velocity -= delta_x * Self::IMPULSE;
	}

	/// Ends the drag; the chain eases back on later steps.
	pub const fn end_drag(&mut self) {
		self.dragging = false;
	}

	/// Settled with no drag: [`StretchChain::step`] is a no-op and every offset
	/// is zero.
	pub fn is_at_rest(&self) -> bool {
		!self.dragging
			&& self.up_offset == 0.0
			&& self.stretch_t == 0.0
			&& self
				.segments
				.iter()
				.all(|s| *s == StretchSegment::default())
	}

	/// Writes the per-segment cumulative offsets into `out`
	/// (`RenderState::stretch_segment_dx`), reusing its allocation; empty at
	/// rest (the renderer reads missing segments as zero).
	pub fn segment_dx(&self, out: &mut Vec<f64>) {
		out.clear();
		if self.is_at_rest() {
			return;
		}
		let mut dx = 0.0;
		out.extend(self.segments.iter().map(|segment| {
			dx += segment.x;
			dx
		}));
	}

	/// Sum of the segment offsets from the head down to segment `i` (clamped
	/// into range).
	pub fn cumulative_dx(&self, i: usize) -> f64 {
		let end = i.min(Self::SEGMENT_COUNT - 1);
		self.segments[..=end].iter().map(|s| s.x).sum()
	}

	/// Advances the springs one frame.
	pub fn step(&mut self) {
		if self.is_at_rest() {
			return;
		}
		if !self.dragging {
			self.up_offset -= self.up_offset * Self::RELEASE_EASE;
			if self.up_offset < 0.01 {
				self.up_offset = 0.0;
			}
			self.stretch_t -= self.stretch_t * Self::RELEASE_EASE;
			if self.stretch_t < 0.01 {
				self.stretch_t = 0.0;
			}
		}
		let mut next = self.segments;
		let mut max_motion: f64 = 0.0;
		for i in 0..Self::SEGMENT_COUNT {
			let parent_x = if i > 0 { self.segments[i - 1].x } else { 0.0 };
			let current = self.segments[i];
			let mut v = current.velocity;
			v += (parent_x - current.x) * Self::COUPLING;
			v += -current.x * Self::SPRING;
			v *= Self::DAMPING;
			let local_max = Self::local_max(i);
			let x = (current.x + v).clamp(-local_max, local_max);
			next[i] = StretchSegment { x, velocity: v };
			max_motion = max_motion.max(x.abs()).max(v.abs());
		}
		self.segments = next;
		if !self.dragging && self.stretch_t == 0.0 && max_motion < 0.15 {
			self.up_offset = 0.0;
			self.segments = [StretchSegment::default(); Self::SEGMENT_COUNT];
		}
	}

	/// Depth-tapered offset cap of segment `i`.
	fn local_max(i: usize) -> f64 {
		// SEGMENT_COUNT is tiny, so the index always fits.
		Self::MAX_DX * Self::DEPTH_TAPER.powi(i as i32)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ratchets_horizontal_wobble_and_releases() {
		let mut chain = StretchChain::default();
		chain.begin_drag();
		chain.drag(70.0, 0.0);
		assert!((chain.stretch_t() - 0.5).abs() < 1e-4);
		chain.drag(200.0, 40.0);
		assert_eq!(chain.up_offset(), StretchChain::MAX_UP_OFFSET);
		assert!((chain.stretch_t() - 1.0).abs() < 1e-4);
		for _ in 0..4 {
			chain.step();
		}
		// The wobble propagated downstream within the tapered caps.
		assert!(chain.cumulative_dx(StretchChain::SEGMENT_COUNT - 1).abs() > 0.0);
		for (i, segment) in chain.segments().iter().enumerate() {
			assert!(segment.x.abs() <= StretchChain::local_max(i) + 1e-6);
		}

		chain.end_drag();
		chain.step();
		assert!(chain.up_offset() < StretchChain::MAX_UP_OFFSET);
		for _ in 0..160 {
			chain.step();
		}
		assert_eq!(chain.up_offset(), 0.0);
		assert_eq!(chain.stretch_t(), 0.0);
		assert!(chain.segments().iter().all(|s| s.x == 0.0));
		assert!(chain.is_at_rest());
		let mut dx = vec![1.0];
		chain.segment_dx(&mut dx);
		assert!(dx.is_empty());
	}

	#[test]
	fn lift_morph_caps_at_half_the_pull() {
		let mut chain = StretchChain::default();
		chain.begin_drag();
		chain.drag(400.0, 0.0);
		assert_eq!(chain.lift_morph_t(), 0.5);
	}
}
