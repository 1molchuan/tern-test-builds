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

use std::{
	fmt::{self, Display, Formatter},
	sync::OnceLock,
};

use glam::{Mat4, Vec3};
use rustc_hash::FxHashMap;
use stencil_ui::{
	ComputedStyle, Document, ElementExtension, ExtensionDesc, ExtensionId, Interest, NodeId,
	css::{
		self, Invalidation, Keyword, NativeValue, PResult, Parser, Property, PropertyDesc, Syntax,
		Value, grammar as css_grammar, invalid,
		physics::{FollowParams, FollowState},
	},
	gfx::glam::{Mat4, Vec3},
	register_extension,
};

use crate::grammar;

/// Second-order target following parameters: a `-stencil-follow` value
/// other than `none`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Follow {
	/// Positive natural frequency in Hz.
	pub frequency: f32,
	/// Nonnegative damping ratio.
	pub damping:   f32,
	/// Signed initial response coefficient.
	pub response:  f32,
}

/// `follow(frequency damping response)`.
impl Display for Follow {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "follow({} {} {})", self.frequency, self.damping, self.response)
	}
}

impl css::Native for Follow {
	/// Every parameter interpolates.
	fn interpolate(&self, other: &Self, t: f32) -> Option<Self> {
		Some(Self {
			frequency: lerp(self.frequency, other.frequency, t),
			damping:   lerp(self.damping, other.damping, t),
			response:  lerp(self.response, other.response, t),
		})
	}
}

/// `a` to `b` at `t`, as CSS interpolates numbers.
fn lerp(a: f32, b: f32, t: f32) -> f32 {
	a + (b - a) * t
}

/// Parses `none | follow(<frequency> <damping> <response>)`.
fn parse_follow(input: &mut Parser<'_>) -> PResult<Value> {
	if grammar::none(input) {
		return Ok(Value::Keyword(Keyword::None));
	}
	input.expect_function_matching("follow")?;
	let follow = input.parse_nested_block(|i| {
		let frequency = grammar::nonnegative(i)?;
		if frequency == 0.0 {
			return invalid("follow frequency must be positive");
		}
		Ok(Follow { frequency, damping: grammar::nonnegative(i)?, response: css_grammar::number(i)? })
	})?;
	Ok(Value::Native(NativeValue::new(follow)))
}

/// Parses `-stencil-follow-target`: two finite lengths.
fn parse_target(input: &mut Parser<'_>) -> PResult<Value> {
	Ok(Value::LengthPair(grammar::pair(input)?))
}

/// Parses `-stencil-squash`: a number in `[0, 0.15]`.
fn parse_squash(input: &mut Parser<'_>) -> PResult<Value> {
	let n = css_grammar::number(input)?;
	if !(0.0..=0.15).contains(&n) {
		return invalid("squash must be in [0, 0.15]");
	}
	Ok(Value::Number(n))
}

/// The longhands follow owns.
#[derive(Clone, Copy)]
struct Properties {
	/// `-stencil-follow`.
	follow: Property,
	/// `-stencil-follow-target`.
	target: Property,
	/// `-stencil-squash`.
	squash: Property,
}

/// The follow longhands, registered by [`crate::install`].
static PROPERTIES: OnceLock<Properties> = OnceLock::new();
/// The follow extension, registered by [`crate::install`].
static EXTENSION: OnceLock<ExtensionId> = OnceLock::new();

/// The follow longhands.
fn properties() -> Properties {
	*PROPERTIES
		.get()
		.expect("`stencil_effects::install` registers `-stencil-follow`")
}

/// `-stencil-follow` (registered by [`crate::install`]).
pub fn property() -> Property {
	properties().follow
}

/// `-stencil-follow-target` (registered by [`crate::install`]).
pub fn target_property() -> Property {
	properties().target
}

/// `-stencil-squash` (registered by [`crate::install`]).
pub fn squash_property() -> Property {
	properties().squash
}

/// The parameters `style` follows with; `None` for `none`.
pub fn of(style: &ComputedStyle) -> Option<&Follow> {
	style.get(property()).native::<Follow>()
}

/// Registers the follow longhands and their element extension.
pub(crate) fn register() {
	let follow = css::register_property(PropertyDesc {
		name:         "-stencil-follow",
		syntax:       Syntax::Native { parse: parse_follow, interpolate: None },
		initial:      "none",
		inherited:    false,
		animatable:   true,
		invalidation: Invalidation::Composite,
	});
	let target = css::register_property(PropertyDesc {
		name:         "-stencil-follow-target",
		syntax:       Syntax::Native { parse: parse_target, interpolate: None },
		initial:      "0 0",
		inherited:    false,
		animatable:   true,
		invalidation: Invalidation::Composite,
	});
	let squash = css::register_property(PropertyDesc {
		name:         "-stencil-squash",
		syntax:       Syntax::Native { parse: parse_squash, interpolate: None },
		initial:      "0",
		inherited:    false,
		animatable:   true,
		invalidation: Invalidation::Composite,
	});
	if PROPERTIES
		.set(Properties { follow, target, squash })
		.is_err()
	{
		unreachable!("`install` registers once");
	}
	let id = register_extension(ExtensionDesc {
		name:       "follow",
		properties: vec![follow],
		paints:     None,
		transforms: Some(|style| of(style).is_some()),
		prepare:    None,
		create:     |_| -> Box<dyn ElementExtension> { Box::new(Extension::default()) },
	});
	if EXTENSION.set(id).is_err() {
		unreachable!("`install` registers once");
	}
}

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

fn params(style: &ComputedStyle) -> Option<FollowParams> {
	let value = of(style)?;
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

/// CSS follow as an element extension: holds the document's followers.
/// Registration happens only on style changes; sampling does not scan every
/// node in the document.
#[derive(Default)]
struct Extension {
	entries: FxHashMap<NodeId, Entry>,
	dirty:   Vec<NodeId>,
	samples: Vec<(Property, Value)>,
	active:  bool,
}

impl Extension {
	/// Releases removed node state without a later timer or callback.
	fn remove(&mut self, node: NodeId) {
		if self.entries.remove(&node).is_some() {
			self.active = self.entries.values().any(|entry| entry.active);
		}
	}

	/// Advances opted-in nodes to the document time, or replays `seek`
	/// seconds of their current segment.
	fn sample(&mut self, doc: &mut Document, seek: Option<f64>) {
		if self.entries.is_empty() {
			return;
		}
		let Properties { target: target_p, squash: squash_p, .. } = properties();
		let now = doc.now;
		let mut active = false;
		let samples = &mut self.samples;
		let dirty = &mut self.dirty;
		self.entries.retain(|&node, entry| {
			let Some(n) = doc.nodes.get(node) else {
				return false;
			};
			let style = &n.style().computed;
			let Some(params) = params(style) else {
				return false;
			};
			entry.state.retune(params);
			entry.segment.retune(params);
			let size = [n.layout().width, n.layout().height];
			let animated_target = n.anim().running_source(target_p);
			let sample_target = |samples: &[(Property, Value)]| {
				let value = samples
					.iter()
					.find(|(p, _)| *p == target_p)
					.map_or_else(|| n.style().base.get(target_p), |(_, v)| v);
				target_value(value, style, size)
			};
			let target = if let Some(seconds) = seek.filter(|_| animated_target.is_some()) {
				n.anim()
					.sample_seek(&n.style().base, now, seconds * 1000.0, samples);
				sample_target(samples)
			} else {
				target_value(style.get(target_p), style, size)
			};
			let squash = match style.get(squash_p) {
				Value::Number(v) => f64::from(*v),
				_ => 0.0,
			};
			let before = (entry.state.position, entry.scale);
			let visible = n.layout().has_box && doc.is_attached(node);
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
							n.anim()
								.sample_seek(&n.style().base, now, sample_ms, samples);
							let target = sample_target(samples);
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
				dirty.push(node);
			}
			true
		});
		self.active = active;
		for &node in &self.dirty {
			// Geometry/a11y/hit testing are invalidated together. No layout or
			// subtree raster work: only the transformed layer needs recompositing.
			doc.extension_transform_changed(node);
		}
		self.dirty.clear();
		if active {
			doc.wake_at(now + 1000.0 / 120.0);
		}
	}
}

impl ElementExtension for Extension {
	/// Called from style finalization; never forces layout.
	fn style_changed(
		&mut self,
		doc: &mut Document,
		node: NodeId,
		style: &ComputedStyle,
	) -> Interest {
		let Some(params) = params(style) else {
			self.remove(node);
			return Interest::Ignore;
		};
		if let Some(entry) = self.entries.get_mut(&node) {
			entry.state.retune(params);
			entry.segment.retune(params);
		} else {
			let state = FollowState::new(params, [0.0; 2]);
			self.entries.insert(node, Entry {
				state,
				last: doc.now,
				target: [0.0; 2],
				initialized: false,
				active: false,
				scale: [1.0; 2],
				segment: state,
				segment_target: [0.0; 2],
				animated_target: None,
			});
		}
		Interest::Track
	}

	/// Advances followers after CSS animation sampling and layout; never
	/// installs inline styles.
	fn flushed(&mut self, doc: &mut Document) {
		self.sample(doc, None);
	}

	/// `motion-at` samples the current target segment from its retained
	/// initial state. Animated inputs replay their actual retained CSS
	/// timing/keyframe curve at 120Hz (at most 4096 steps for very long
	/// seeks); constant targets use one exact analytic step. Replay precedes
	/// animation completion so even the final input step retains its curve.
	/// Once the input finishes, seeks address the physical tail from its
	/// retained position and velocity. Repeated seeks and flushes do not
	/// accumulate error.
	fn seek(&mut self, doc: &mut Document, ms: f64) {
		if !ms.is_finite() {
			return;
		}
		self.sample(doc, Some(ms.max(0.0) / 1000.0));
	}

	fn active(&self, _doc: &Document) -> bool {
		self.active
	}

	/// Additional transform around the authored transform origin.
	fn transform(&self, _doc: &Document, node: NodeId, origin: [f32; 2]) -> Option<Mat4> {
		let entry = self.entries.get(&node)?;
		#[expect(clippy::cast_possible_truncation, reason = "CSS pixels and scale use f32")]
		let translation =
			Vec3::new(entry.state.position[0] as f32, entry.state.position[1] as f32, 0.0);
		#[expect(clippy::cast_possible_truncation, reason = "bounded scale factors")]
		let scale = Vec3::new(entry.scale[0] as f32, entry.scale[1] as f32, 1.0);
		let origin = Vec3::new(origin[0], origin[1], 0.0);
		Some(
			Mat4::from_translation(translation + origin)
				* Mat4::from_scale(scale)
				* Mat4::from_translation(-origin),
		)
	}

	fn removed(&mut self, _doc: &mut Document, node: NodeId) {
		self.remove(node);
	}
}

/// CSS follow queries on a [`Document`].
pub trait DocumentFollow {
	/// Whether this CSS follower is currently moving toward its target.
	fn follow_active(&self, node: NodeId) -> bool;

	/// Current analytic state of a CSS follower; `None` for ordinary nodes.
	/// Read after `update`/`flush` when inspecting newly changed CSS.
	fn follow_sample(&self, node: NodeId) -> Option<FollowState>;
}

impl DocumentFollow for Document {
	fn follow_active(&self, node: NodeId) -> bool {
		entry(self, node).is_some_and(|entry| entry.active)
	}

	fn follow_sample(&self, node: NodeId) -> Option<FollowState> {
		entry(self, node).map(|entry| entry.state)
	}
}

/// `node`'s follower state in `doc`.
fn entry(doc: &Document, node: NodeId) -> Option<&Entry> {
	let id = *EXTENSION.get()?;
	doc.extension::<Extension>(id)?.entries.get(&node)
}
