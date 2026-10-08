//! CSS second-order following on document time. Opted-in nodes alone retain
//! state; plain nodes have no allocation, polling, or solver work.
//!
//! ```css
//! .highlight {
//!   -stencil-follow: follow(3 .85 -.2);
//!   -stencil-follow-target: 0px 0px;
//!   -stencil-squash: .12;
//! }
//! .highlight.active { -stencil-follow-target: 140px 20px; }
//! ```
//! Follow translation and acceleration squash compose before the authored
//! CSS transform, so neither overwrites keyframes or the element's radii.

use glam::{Mat4, Vec3};
use rustc_hash::FxHashMap;

use crate::{
	ComputedStyle, Document, NodeId,
	css::{
		Property, Value,
		physics::{FollowParams, FollowState},
	},
};

struct Entry {
	state:           FollowState,
	last:            f64,
	target:          [f64; 2],
	initialized:     bool,
	active:          bool,
	scale:           [f64; 2],
	segment:         FollowState,
	segment_target:  [f64; 2],
	animated_target: Option<u64>,
}

/// Sparse document-owned follow state. Registration happens only on style
/// changes; sampling does not scan every node in the document.
#[derive(Default)]
pub(crate) struct FollowStore {
	entries: FxHashMap<NodeId, Entry>,
	dirty:   Vec<NodeId>,
	samples: Vec<(Property, Value)>,
	active:  bool,
}

fn params(style: &ComputedStyle) -> Option<FollowParams> {
	let Value::Follow(Some(value)) = style.get(Property::StencilFollow) else {
		return None;
	};
	Some(FollowParams::new(
		f64::from(value.frequency),
		f64::from(value.damping),
		f64::from(value.response),
	))
}

fn target_value(value: &Value, style: &ComputedStyle, size: [f32; 2]) -> [f64; 2] {
	match value {
		Value::LengthPair(lengths) => std::array::from_fn(|axis| {
			f64::from(lengths[axis].resolve(&style.length_context(size[axis])))
		}),
		_ => [0.0; 2],
	}
}

impl FollowStore {
	/// Called from style finalization; never forces layout.
	pub(crate) fn style_changed(&mut self, node: NodeId, style: &ComputedStyle, now: f64) {
		let Some(params) = params(style) else {
			self.remove(node);
			return;
		};
		if let Some(entry) = self.entries.get_mut(&node) {
			entry.state.retune(params);
			entry.segment.retune(params);
		} else {
			let state = FollowState::new(params, [0.0; 2]);
			self.entries.insert(node, Entry {
				state,
				last: now,
				target: [0.0; 2],
				initialized: false,
				active: false,
				scale: [1.0; 2],
				segment: state,
				segment_target: [0.0; 2],
				animated_target: None,
			});
		}
	}

	/// Releases removed node state without a later timer or callback.
	pub(crate) fn remove(&mut self, node: NodeId) {
		if self.entries.remove(&node).is_some() {
			self.active = self.entries.values().any(|entry| entry.active);
		}
	}

	/// Whether the document needs another frame for an unsettled follower.
	pub(crate) const fn active(&self) -> bool {
		self.active
	}

	/// Additional transform around the authored transform origin.
	pub(crate) fn transform(&self, node: NodeId, origin: [f32; 2]) -> Mat4 {
		let Some(entry) = self.entries.get(&node) else {
			return Mat4::IDENTITY;
		};
		#[expect(clippy::cast_possible_truncation, reason = "CSS pixels and scale use f32")]
		let translation =
			Vec3::new(entry.state.position[0] as f32, entry.state.position[1] as f32, 0.0);
		#[expect(clippy::cast_possible_truncation, reason = "bounded scale factors")]
		let scale = Vec3::new(entry.scale[0] as f32, entry.scale[1] as f32, 1.0);
		let origin = Vec3::new(origin[0], origin[1], 0.0);
		Mat4::from_translation(translation + origin)
			* Mat4::from_scale(scale)
			* Mat4::from_translation(-origin)
	}
}

impl Document {
	/// Whether this CSS follower is currently moving toward its target.
	pub fn follow_active(&self, node: NodeId) -> bool {
		self
			.follow
			.entries
			.get(&node)
			.is_some_and(|entry| entry.active)
	}

	/// Current analytic state of a CSS follower; `None` for ordinary nodes.
	/// Read after `update`/`flush` when inspecting newly changed CSS.
	pub fn follow_sample(&self, node: NodeId) -> Option<FollowState> {
		self.follow.entries.get(&node).map(|entry| entry.state)
	}
}

/// Advances opted-in nodes after CSS animation sampling and layout. Returns
/// active work through `FollowStore::active`; never installs inline styles.
pub(crate) fn tick(doc: &mut Document) {
	sample(doc, None);
}

fn sample(doc: &mut Document, seek: Option<f64>) {
	if doc.follow.entries.is_empty() {
		return;
	}
	let mut store = std::mem::take(&mut doc.follow);
	let now = doc.now;
	let mut active = false;
	store.entries.retain(|&node, entry| {
		let Some(n) = doc.nodes.get(node) else {
			return false;
		};
		let style = &n.style.computed;
		let Some(params) = params(style) else {
			return false;
		};
		entry.state.retune(params);
		entry.segment.retune(params);
		let size = [n.layout.width, n.layout.height];
		let animated_target = n.anim.running_source(Property::StencilFollowTarget);
		let sample_target = |samples: &[(Property, Value)]| {
			let value = samples
				.iter()
				.find(|(p, _)| *p == Property::StencilFollowTarget)
				.map_or_else(|| n.style.base.get(Property::StencilFollowTarget), |(_, v)| v);
			target_value(value, style, size)
		};
		let target = if let Some(seconds) = seek.filter(|_| animated_target.is_some()) {
			n.anim
				.sample_seek(&n.style.base, now, seconds * 1000.0, &mut store.samples);
			sample_target(&store.samples)
		} else {
			target_value(style.get(Property::StencilFollowTarget), style, size)
		};
		let squash = match style.get(Property::StencilSquash) {
			Value::Number(v) => f64::from(*v),
			_ => 0.0,
		};
		let before = (entry.state.position, entry.scale);
		let visible = n.layout.has_box && doc.is_attached(node);
		let dt = ((now - entry.last) / 1000.0).max(0.0);
		if !entry.initialized || doc.reduced_motion || !visible {
			entry.state.snap(target);
			entry.segment = entry.state;
			entry.segment_target = target;
			entry.initialized = visible;
		} else {
			if (animated_target.is_some() && animated_target != entry.animated_target)
				|| (animated_target.is_none() && target != entry.target)
			{
				entry.segment = entry.state;
				entry.segment_target = entry.target;
			}
			if let Some(seconds) = seek {
				entry.state = entry.segment;
				if animated_target.is_some() && seconds > 0.0 {
					// Replay the actual CSS timing/keyframe curve, not a
					// fabricated linear path to the sought endpoint.
					#[expect(
						clippy::cast_possible_truncation,
						clippy::cast_sign_loss,
						reason = "bounded replay count"
					)]
					let count = (seconds * 120.0).ceil().clamp(1.0, 4096.0) as u32;
					let h = seconds / f64::from(count);
					let mut previous = entry.segment_target;
					for step in 1..=count {
						let sample_ms = f64::from(step) * h * 1000.0;
						n.anim
							.sample_seek(&n.style.base, now, sample_ms, &mut store.samples);
						let target = sample_target(&store.samples);
						let velocity = std::array::from_fn(|axis| (target[axis] - previous[axis]) / h);
						entry.state.advance(target, velocity, h);
						previous = target;
					}
				} else {
					entry.state.advance(target, [0.0; 2], seconds);
				}
			} else {
				let velocity =
					if (animated_target.is_some() || entry.animated_target.is_some()) && dt > 0.0 {
						std::array::from_fn(|axis| (target[axis] - entry.target[axis]) / dt)
					} else {
						[0.0; 2]
					};
				entry.state.advance(target, velocity, dt);
			}
		}
		entry.active = visible && !entry.state.is_settled(target);
		if !entry.active {
			entry.state.snap(target);
		}
		if animated_target.is_none() && entry.animated_target.is_some() {
			// Finish the last moving-input step before retaining the physical
			// tail. A paint/flush at the same time must not rebase it again.
			entry.segment = entry.state;
			entry.segment_target = target;
		}
		entry.scale = entry.state.scale(0.00002, squash);
		entry.target = target;
		entry.animated_target = animated_target;
		entry.last = now;
		active |= entry.active;
		if before != (entry.state.position, entry.scale) {
			store.dirty.push(node);
		}
		true
	});
	store.active = active;
	let mut dirty = std::mem::take(&mut store.dirty);
	doc.follow = store;
	for &node in &dirty {
		// Geometry/a11y/hit testing are invalidated together. No layout or
		// subtree raster work: only the transformed layer needs recompositing.
		doc.moved(node);
		doc.input.moved(node);
		doc.recomposite(node);
	}
	dirty.clear();
	doc.follow.dirty = dirty;
	if active {
		doc.wake_at(now + 1000.0 / 120.0);
	}
}

/// `motion-at` samples the current target segment from its retained initial
/// state. Animated inputs replay their actual retained CSS timing/keyframe
/// curve at 120Hz (at most 4096 steps for very long seeks); constant targets
/// use one exact analytic step. Replay precedes animation completion so even
/// the final input step retains its curve. Once the input finishes, seeks
/// address the physical tail from its retained position and velocity.
/// Repeated seeks and flushes do not accumulate error.
pub(crate) fn seek(doc: &mut Document, ms: f64) {
	if !ms.is_finite() {
		return;
	}
	sample(doc, Some(ms.max(0.0) / 1000.0));
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::Tag;

	fn document() -> (Document, NodeId) {
		let mut doc = Document::new();
		doc.set_viewport(400.0, 240.0, 1.0);
		let node = doc.create(Tag::Div);
		let body = doc.body();
		doc.append(body, node);
		doc.add_class(node, "f");
		let errors = doc.add_sheet(
			"follow",
			"
			.f { width:40px; height:20px; transform:scale(2); transform-origin:0 0;
				-stencil-follow:follow(3 .85 -.2); -stencil-follow-target:0px 0px; }
			.f.move { -stencil-follow-target:135px 20px; }
			.f.cancel { -stencil-follow:none; }
			.f.ramp { animation: target 1s ease-in-out both; }
			.f.fast { animation: target 250ms linear both; }
			.f.slide { transition:-stencil-follow-target 250ms linear;
				-stencil-follow-target:135px 20px; }
			@keyframes target { from { -stencil-follow-target:0px 0px; }
				to { -stencil-follow-target:135px 20px; } }
		",
		);
		assert!(errors.is_empty(), "{errors:?}");
		doc.update(0.0);
		(doc, node)
	}

	#[test]
	fn css_follow_moves_real_geometry_without_overwriting_transform() {
		let (mut doc, node) = document();
		let initial = crate::paint::client_rect(&doc, node);
		doc.add_class(node, "move");
		doc.flush();
		assert!(doc.follow_active(node));
		assert_eq!(doc.follow_sample(node).unwrap().position, [0.0; 2]);
		doc.update(100.0);
		let state = doc.follow_sample(node).unwrap();
		let moved = crate::paint::client_rect(&doc, node);
		assert!(state.position[0] > 0.0 && state.position[0] < 135.0);
		assert!((f64::from(moved.x - initial.x) - state.position[0]).abs() < 0.001);
		assert!((moved.w - initial.w).abs() < 0.0001, "authored scale remains intact");
		doc.add_class(node, "cancel");
		doc.flush();
		assert!(doc.follow_sample(node).is_none());
		assert_eq!(crate::paint::client_rect(&doc, node), initial);
	}

	#[test]
	fn reduced_motion_and_removal_clear_follow_work() {
		let (mut doc, node) = document();
		doc.add_class(node, "move");
		doc.update(50.0);
		assert!(doc.follow_active(node));
		doc.set_reduced_motion(true);
		doc.update(50.0);
		let state = doc.follow_sample(node).unwrap();
		assert_eq!(state.position, [135.0, 20.0]);
		assert_eq!(state.velocity, [0.0; 2]);
		assert!(!doc.follow_active(node));
		doc.remove(node);
		assert!(doc.follow_sample(node).is_none());
		assert!(!doc.follow.active());
	}

	#[test]
	fn repeated_seek_uses_retained_state_not_accumulated_time() {
		let (mut doc, node) = document();
		doc.add_class(node, "move");
		doc.flush();
		let tuning = params(&doc.node(node).style.computed).unwrap();
		for ms in [150.0, 50.0, 150.0] {
			doc.seek_animations(ms);
			doc.flush();
			let actual = doc.follow_sample(node).unwrap();
			// CSS numbers are f32; compare against those exact authored
			// parameters, not the nearby f64 defaults.
			let mut expected = FollowState::new(tuning, [0.0; 2]);
			expected.advance([135.0, 20.0], [0.0; 2], ms / 1000.0);
			for axis in 0..2 {
				assert!((actual.position[axis] - expected.position[axis]).abs() < 1e-9);
				assert!((actual.velocity[axis] - expected.velocity[axis]).abs() < 1e-9);
			}
		}
	}

	#[test]
	fn finished_input_hands_off_a_seekable_physical_tail() {
		for class in ["fast", "slide"] {
			let (mut played, node) = document();
			played.add_class(node, class);
			played.update(0.0);
			for i in 1..=30 {
				played.update(f64::from(i) * 1000.0 / 120.0);
			}
			let expected = played.follow_sample(node).unwrap();

			let (mut sought, node) = document();
			sought.add_class(node, class);
			sought.seek_animations(250.0);
			let handoff = sought.follow_sample(node).unwrap();
			assert!(sought.follow_active(node), "{class}: the input finishes before its follower");
			for axis in 0..2 {
				assert!((handoff.position[axis] - expected.position[axis]).abs() < 0.001);
				assert!((handoff.velocity[axis] - expected.velocity[axis]).abs() < 0.001);
			}

			for ms in [50.0, 0.0, 50.0] {
				sought.seek_animations(ms);
				sought.flush();
				sought.flush();
				let mut expected = handoff;
				expected.advance([135.0, 20.0], [0.0; 2], ms / 1000.0);
				let actual = sought.follow_sample(node).unwrap();
				for axis in 0..2 {
					assert!((actual.position[axis] - expected.position[axis]).abs() < 1e-9);
					assert!((actual.velocity[axis] - expected.velocity[axis]).abs() < 1e-9);
				}
			}

			// Resuming the document clock continues from the sought tail,
			// not from the input's original position or its clamped endpoint.
			sought.update(100.0);
			let mut expected = handoff;
			expected.advance([135.0, 20.0], [0.0; 2], 0.15);
			let actual = sought.follow_sample(node).unwrap();
			for axis in 0..2 {
				assert!((actual.position[axis] - expected.position[axis]).abs() < 1e-9);
				assert!((actual.velocity[axis] - expected.velocity[axis]).abs() < 1e-9);
			}
		}
	}

	#[test]
	fn seek_replays_the_nonlinear_css_target_curve() {
		let (mut played, node) = document();
		played.add_class(node, "ramp");
		played.update(0.0);
		for i in 1..=30 {
			played.update(f64::from(i) * 1000.0 / 120.0);
		}
		let expected = played.follow_sample(node).unwrap();
		let (mut sought, node) = document();
		sought.add_class(node, "ramp");
		// Seeking must resolve a newly authored animation before retaining
		// its initial state, even without an intervening update.
		sought.seek_animations(250.0);
		let actual = sought.follow_sample(node).unwrap();
		for axis in 0..2 {
			assert!((actual.position[axis] - expected.position[axis]).abs() < 0.001);
			assert!((actual.velocity[axis] - expected.velocity[axis]).abs() < 0.001);
		}
		sought.seek_animations(50.0);
		sought.flush();
		sought.flush();
		sought.seek_animations(250.0);
		let replayed = sought.follow_sample(node).unwrap();
		assert_eq!(actual.position, replayed.position);
		assert_eq!(actual.velocity, replayed.velocity);
		assert_eq!(actual.acceleration, replayed.acceleration);
	}
}
