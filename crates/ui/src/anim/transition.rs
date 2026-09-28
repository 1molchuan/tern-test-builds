//! CSS Transitions 1 §3 (with Blink's reversing shortening): starting,
//! retargeting and cancelling transitions on a style change.

use super::{
	NodeAnim,
	effect::{Effect, Kind},
	next_id,
	timing::secs_to_ms,
};
use crate::{
	ComputedStyle,
	css::{self, Property, TimingFunction, TransitionTarget, Value},
};

/// The element's `transition-*` lists (durations and delays in seconds).
pub struct Settings<'a> {
	/// `transition-property`.
	targets:   &'a [TransitionTarget],
	/// `transition-duration`.
	durations: &'a [f32],
	/// `transition-delay`.
	delays:    &'a [f32],
	/// `transition-timing-function`.
	easings:   &'a [TimingFunction],
}

/// `list[i]`, repeating the list to cover `i`.
const fn cycle<T: Copy>(list: &[T], i: usize, default: T) -> T {
	if list.is_empty() {
		default
	} else {
		list[i % list.len()]
	}
}

impl<'a> Settings<'a> {
	/// Reads the lists from a computed style.
	pub fn new(style: &'a ComputedStyle) -> Self {
		let times = move |p: Property| -> &'a [f32] {
			match style.get(p) {
				Value::Times(t) => t.as_slice(),
				_ => &[],
			}
		};
		Self {
			targets:   match style.get(Property::TransitionProperty) {
				Value::TransitionProperties(t) => t.as_slice(),
				_ => &[],
			},
			durations: times(Property::TransitionDuration),
			delays:    times(Property::TransitionDelay),
			easings:   match style.get(Property::TransitionTimingFunction) {
				Value::Timings(t) => t.as_slice(),
				_ => &[],
			},
		}
	}

	/// `(duration ms, delay ms, easing)` of list item `i`.
	fn at(&self, i: usize) -> (f64, f64, TimingFunction) {
		(
			secs_to_ms(cycle(self.durations, i, 0.0)),
			secs_to_ms(cycle(self.delays, i, 0.0)),
			cycle(self.easings, i, TimingFunction::EASE),
		)
	}

	/// Whether any item has a positive combined duration.
	pub fn any_positive(&self) -> bool {
		(0..self.targets.len()).any(|i| {
			let (duration, delay, _) = self.at(i);
			!matches!(self.targets[i], TransitionTarget::None | TransitionTarget::Unknown(_))
				&& duration.max(0.0) + delay > 0.0
		})
	}

	/// The settings of the last item covering `property`.
	fn matching(&self, property: Property) -> Option<(f64, f64, TimingFunction)> {
		self
			.targets
			.iter()
			.rposition(|t| covers(t, property))
			.map(|i| self.at(i))
	}
}

/// Whether a `transition-property` item covers longhand `property`.
fn covers(target: &TransitionTarget, property: Property) -> bool {
	match target {
		TransitionTarget::All => property.animatable(),
		TransitionTarget::Property(p) => *p == property || p.longhands().contains(&property),
		TransitionTarget::None | TransitionTarget::Unknown(_) => false,
	}
}

/// Whether two values can transition.
fn transitionable(a: &Value, b: &Value) -> bool {
	css::interpolate(a, b, 0.5).is_some()
}

/// Longhand bitset over `Property` discriminants.
struct Seen([u64; 4]);

impl Seen {
	/// Marks `p`; returns whether it was already marked.
	const fn insert(&mut self, p: Property) -> bool {
		let i = p as usize;
		let (word, bit) = (i / 64, 1_u64 << (i % 64));
		let had = self.0[word] & bit != 0;
		self.0[word] |= bit;
		had
	}
}

/// Applies a style change `old` → `new` to the element's transitions.
pub fn update(
	anim: &mut NodeAnim,
	counter: &mut u64,
	now: f64,
	old: &ComputedStyle,
	new: &ComputedStyle,
	settings: &Settings<'_>,
) {
	// Completed transitions no longer count as running.
	anim
		.effects
		.retain(|e| !matches!(e.kind, Kind::Transition { .. }) || e.local(now) < e.timing.end_time());

	let mut seen = Seen([0; 4]);

	// Running transitions: keep, retarget, reverse or cancel.
	let mut i = 0;
	while i < anim.effects.len() {
		let effect = &anim.effects[i];
		let Kind::Transition { property, ref end, ref reversing_start, shortening } = effect.kind
		else {
			i += 1;
			continue;
		};
		seen.insert(property);
		let after = new.get(property);
		let Some((duration, delay, easing)) = settings.matching(property) else {
			anim.effects.remove(i);
			continue;
		};
		if end == after {
			i += 1;
			continue;
		}
		let current = effect
			.current_value(now)
			.unwrap_or_else(|| old.get(property).clone());
		if current == *after || !transitionable(&current, after) || duration.max(0.0) + delay <= 0.0 {
			anim.effects.remove(i);
			continue;
		}
		let replacement = if reversing_start == after {
			let output = effect.progress(now).unwrap_or(0.0);
			let factor = (output * shortening + (1.0 - shortening))
				.abs()
				.clamp(0.0, 1.0);
			Effect::transition(
				next_id(counter),
				now,
				property,
				current,
				after.clone(),
				end.clone(),
				factor,
				(duration, delay, easing),
			)
		} else {
			Effect::transition(
				next_id(counter),
				now,
				property,
				current.clone(),
				after.clone(),
				current,
				1.0,
				(duration, delay, easing),
			)
		};
		anim.effects[i] = replacement;
		i += 1;
	}

	// Changed covered properties without a running transition.
	let mut consider = |p: Property, anim: &mut NodeAnim| {
		if !p.animatable() || seen.insert(p) {
			return;
		}
		let (before, after) = (old.get(p), new.get(p));
		if before == after {
			return;
		}
		let Some((duration, delay, easing)) = settings.matching(p) else {
			return;
		};
		if duration.max(0.0) + delay <= 0.0 || !transitionable(before, after) {
			return;
		}
		anim.effects.push(Effect::transition(
			next_id(counter),
			now,
			p,
			before.clone(),
			after.clone(),
			before.clone(),
			1.0,
			(duration, delay, easing),
		));
	};
	for target in settings.targets {
		match target {
			TransitionTarget::All => {
				for &p in Property::LONGHANDS {
					consider(p, anim);
				}
			},
			TransitionTarget::Property(q) if q.is_shorthand() => {
				for &p in q.longhands() {
					consider(p, anim);
				}
			},
			TransitionTarget::Property(q) => consider(*q, anim),
			TransitionTarget::None | TransitionTarget::Unknown(_) => {},
		}
	}
}
