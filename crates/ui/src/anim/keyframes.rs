//! CSS Animations 1: `animation-*` lists → running `@keyframes` effects.

use std::rc::Rc;

use super::{
	FramePolicy, Motion, NodeAnim,
	effect::{Effect, Frame, Kind, Track, close_track, keyframe_property, push_frame, resolve},
	next_id,
	timing::{Direction, Fill, Timing, secs_to_ms},
};
use crate::{
	ComputedStyle, NodeId,
	css::{DeclValue, Keyframes, Keyword, Property, TimingFunction, Value},
};

/// `list[i]`, repeating the list to cover `i`.
fn cycle<T: Clone>(list: &[T], i: usize, default: T) -> T {
	if list.is_empty() {
		default
	} else {
		list[i % list.len()].clone()
	}
}

/// The value of a list-valued longhand as a slice.
macro_rules! list {
	($style:expr, $p:ident, $variant:ident) => {
		match $style.get(Property::$p) {
			Value::$variant(v) => &v[..],
			_ => &[],
		}
	};
}

/// Whether every CSS animation of `anim` runs with the delay `style`'s
/// `animation-delay` gives it, or `delay` (ms) when that replaces them all
/// ([`update`]).
pub fn timed_with(anim: &NodeAnim, style: &ComputedStyle, delay: Option<f64>) -> bool {
	let delays = list!(style, AnimationDelay, Times);
	anim.effects.iter().all(|e| match e.kind {
		Kind::Css { position, .. } => {
			e.timing.delay == delay.unwrap_or_else(|| secs_to_ms(cycle(delays, position, 0.0)))
		},
		_ => true,
	})
}

/// Whether the style names no animation.
pub fn no_animations(style: &ComputedStyle) -> bool {
	list!(style, AnimationName, AnimationNames)
		.iter()
		.all(Option::is_none)
}

/// Synchronizes the element's CSS animations with `new`'s `animation-*`
/// lists: animations are matched by name (and occurrence among equal names);
/// matched ones keep running with updated timing and play state, new names
/// start at `now` (endless ones on `policy`'s beat before it, as resumed
/// ones continue: [`FramePolicy::beat`]), and dropped names are canceled.
/// `delay` (ms), an ancestor's [`crate::Document::retime_subtree`] delay,
/// replaces every entry of `animation-delay`. Dropped running animations
/// are recorded in `motion` as canceled on `node`.
#[allow(clippy::too_many_arguments, reason = "split borrows of the animation state")]
pub fn update<'k>(
	anim: &mut NodeAnim,
	counter: &mut u64,
	motion: &mut Motion,
	node: NodeId,
	now: f64,
	new: &ComputedStyle,
	delay: Option<f64>,
	policy: FramePolicy,
	reversible: &[&str],
	keyframes: impl Fn(&str) -> Option<&'k Keyframes>,
) {
	let names = list!(new, AnimationName, AnimationNames);
	let has_css = anim
		.effects
		.iter()
		.any(|e| matches!(e.kind, Kind::Css { .. }));
	if !has_css && names.iter().all(Option::is_none) {
		return;
	}
	let durations = list!(new, AnimationDuration, Times);
	let delays = list!(new, AnimationDelay, Times);
	let easings = list!(new, AnimationTimingFunction, Timings);
	let counts = list!(new, AnimationIterationCount, IterationCounts);
	let directions = list!(new, AnimationDirection, Keywords);
	let fills = list!(new, AnimationFillMode, Keywords);
	let states = list!(new, AnimationPlayState, Keywords);

	let mut previous: Vec<_> = anim
		.effects
		.extract_if(.., |e| matches!(e.kind, Kind::Css { .. }))
		.collect();

	for (position, name) in names.iter().enumerate() {
		let Some(name) = name else {
			continue;
		};
		let occurrence = names[..position]
			.iter()
			.filter(|n| n.as_deref() == Some(name.as_str()))
			.count();
		let timing = Timing {
			duration:   secs_to_ms(cycle(durations, position, 0.0)),
			delay:      delay.unwrap_or_else(|| secs_to_ms(cycle(delays, position, 0.0))),
			easing:     TimingFunction::Linear,
			fill:       match cycle(fills, position, Keyword::None) {
				Keyword::Forwards => Fill::Forwards,
				Keyword::Backwards => Fill::Backwards,
				Keyword::Both => Fill::Both,
				_ => Fill::None,
			},
			iterations: f64::from(cycle(counts, position, 1.0)),
			direction:  match cycle(directions, position, Keyword::Normal) {
				Keyword::Reverse => Direction::Reverse,
				Keyword::Alternate => Direction::Alternate,
				Keyword::AlternateReverse => Direction::AlternateReverse,
				_ => Direction::Normal,
			},
		};
		let easing = cycle(easings, position, TimingFunction::EASE);
		let paused = cycle(states, position, Keyword::Running) == Keyword::Paused;

		let matched = previous.iter().position(
			|e| matches!(&e.kind, Kind::Css { name: n, occurrence: o, .. } if n == name && *o == occurrence),
		);
		if let Some(j) = matched {
			let mut effect = previous.swap_remove(j);
			let Kind::Css { position: at, easing: old_easing, vars, .. } = &mut effect.kind else {
				unreachable!("matched a CSS animation");
			};
			*at = position;
			let stale_vars = vars
				.as_ref()
				.is_some_and(|v| !Rc::ptr_eq(v, &new.vars) && **v != *new.vars);
			if (*old_easing != easing || stale_vars)
				&& let Some(kf) = keyframes(name)
			{
				let (tracks, uses_vars) = tracks(kf, new, easing);
				*old_easing = easing;
				*vars = uses_vars.then(|| Rc::clone(&new.vars));
				effect.tracks = tracks;
			}
			// A finished animation's frozen time is the old timing's end: retimed,
			// it goes back to the timeline (held there while paused), else a
			// pause across the change would hold it at the old end for good.
			if effect.timing != timing {
				let old = effect.timing;
				if one_pass(old)
					&& one_pass(timing)
					&& matches!(
						(old.direction, timing.direction),
						(Direction::Normal, Direction::Reverse) | (Direction::Reverse, Direction::Normal)
					)
					&& reversible.contains(&name.as_str())
				{
					let elapsed = (effect.local(now) / old.duration).clamp(0.0, 1.0);
					effect.seek(now, (1.0 - elapsed) * timing.duration);
				}
				effect.timing = timing;
				if effect.finished {
					effect.finished = false;
					effect.hold = effect.paused.then_some(now - effect.start);
				}
			}
			// The API's play state wins over `animation-play-state`.
			if !effect.controlled {
				if paused {
					effect.pause(now);
				} else if effect.paused {
					effect.resume(now);
					effect.start = on_beat(effect.start, &effect.timing, policy);
				}
			}
			anim.effects.push(effect);
		} else if let Some(kf) = keyframes(name) {
			let (tracks, uses_vars) = tracks(kf, new, easing);
			let kind = Kind::Css {
				name: name.clone(),
				occurrence,
				position,
				easing,
				vars: uses_vars.then(|| Rc::clone(&new.vars)),
			};
			let start = on_beat(now, &timing, policy);
			let mut effect = Effect::new(next_id(counter), kind, timing, tracks, start);
			if timing.direction == Direction::Reverse
				&& one_pass(timing)
				&& reversible.contains(&name.as_str())
			{
				// Open and closed before the first paint: there was no arrival
				// to reverse. Don't flash the fully-open surface on dismissal.
				effect.seek(now, timing.duration);
			}
			if paused {
				effect.pause(now);
			}
			anim.effects.push(effect);
		}
	}
	for gone in &previous {
		motion.canceled(node, gone);
	}
}

/// The undelayed, single traversal used by a reversible animation.
fn one_pass(timing: Timing) -> bool {
	timing.iterations == 1.0 && timing.duration > 0.0 && timing.delay == 0.0
}

/// `start` moved back onto `policy`'s beat ([`FramePolicy::beat_floor`])
/// when `timing` repeats forever; finite animations keep their exact start.
fn on_beat(start: f64, timing: &Timing, policy: FramePolicy) -> f64 {
	if timing.iterations.is_infinite() {
		policy.beat_floor(start)
	} else {
		start
	}
}

/// Builds per-property tracks from a `@keyframes` rule, resolving `var()` and
/// `light-dark()` against the element's `style`; `default` is the animation's
/// timing function. Returns the tracks and whether any declaration needed
/// that resolution.
pub fn tracks(
	keyframes: &Keyframes,
	style: &ComputedStyle,
	default: TimingFunction,
) -> (Vec<Track>, bool) {
	let mut tracks: Vec<Track> = Vec::new();
	let mut uses_vars = false;
	let mut decls: Vec<(Property, Value)> = Vec::new();
	for frame in &keyframes.frames {
		decls.clear();
		let mut easing = default;
		let mut accept = |property: Property, value: Value| {
			if property == Property::AnimationTimingFunction {
				if let Value::Timings(list) = &value
					&& let Some(&first) = list.first()
				{
					easing = first;
				}
			} else if keyframe_property(property) && !matches!(value, Value::Wide(_)) {
				decls.push((property, value));
			}
		};
		for decl in &frame.declarations {
			match &decl.value {
				DeclValue::Value(value) => accept(decl.property, value.clone()),
				DeclValue::Unresolved(raw) => {
					uses_vars = true;
					for (property, value) in resolve(decl.property, raw, style).unwrap_or_default() {
						accept(property, value);
					}
				},
				DeclValue::Custom { .. } => {},
			}
		}
		for &offset in &frame.offsets {
			for (property, value) in &decls {
				push_frame(&mut tracks, *property, Frame {
					offset: f64::from(offset),
					value: Some(value.clone()),
					easing,
				});
			}
		}
	}
	for track in &mut tracks {
		track.frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
		// Equal offsets: the keyframe later in source order wins.
		track.frames.reverse();
		track
			.frames
			.dedup_by(|later, kept| later.offset == kept.offset);
		track.frames.reverse();
		close_track(track, default);
	}
	tracks.sort_by_key(|t| t.property);
	(tracks, uses_vars)
}
