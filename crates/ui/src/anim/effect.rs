//! Keyframe effects: per-property keyframe tracks, playback state and
//! sampling into an overlay.

use std::rc::Rc;

use super::timing::{Direction, Fill, Timing};
use crate::{
	ComputedStyle,
	css::{self, Property, TimingFunction, Value},
	style::{self, Vars},
};

/// One property-specific keyframe.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
	/// Offset in `0..=1`.
	pub offset: f64,
	/// The value; `None` is a neutral keyframe (the underlying value).
	pub value:  Option<Value>,
	/// Easing of the segment starting at this keyframe.
	pub easing: TimingFunction,
}

/// The keyframes of one longhand, sorted by offset, always starting at 0 and
/// ending at 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
	/// The animated longhand.
	pub property: Property,
	/// Keyframes by offset (at least two).
	pub frames:   Vec<Frame>,
}

/// Who owns an effect; decides composite order and lifetime rules.
#[derive(Clone, Debug)]
pub enum Kind {
	/// A CSS transition on one property.
	Transition {
		/// The transitioned property.
		property:        Property,
		/// End value.
		end:             Value,
		/// Reversing-adjusted start value (CSS Transitions 1 §3).
		reversing_start: Value,
		/// Reversing shortening factor.
		shortening:      f64,
	},
	/// A CSS `@keyframes` animation.
	Css {
		/// `animation-name`.
		name:       String,
		/// Which occurrence of `name` in the `animation-name` list this is.
		occurrence: usize,
		/// Position in the `animation-name` list (composite order).
		position:   usize,
		/// The default keyframe easing (`animation-timing-function`).
		easing:     TimingFunction,
		/// The custom properties the keyframes were resolved against, when they
		/// contain `var()`.
		vars:       Option<Rc<Vars>>,
	},
	/// A WAAPI `animate()` animation.
	Waapi,
}

/// A running (or filling) keyframe effect plus its animation's playback
/// state.
#[derive(Clone, Debug)]
pub struct Effect {
	/// Unique id (WAAPI [`super::AnimId`] value; creation order otherwise).
	pub id:       u64,
	/// Owner.
	pub kind:     Kind,
	/// Timing.
	pub timing:   Timing,
	/// Property tracks sorted by property.
	pub tracks:   Vec<Track>,
	/// Timeline time at which local time is 0.
	pub start:    f64,
	/// Frozen local time (paused or finished).
	pub hold:     Option<f64>,
	/// Paused (`pause()` / `animation-play-state: paused`).
	pub paused:   bool,
	/// The finish was processed (event sent, time frozen at the end).
	pub finished: bool,
}

impl Effect {
	/// A new effect starting at `now`.
	pub const fn new(id: u64, kind: Kind, timing: Timing, tracks: Vec<Track>, now: f64) -> Self {
		Self { id, kind, timing, tracks, start: now, hold: None, paused: false, finished: false }
	}

	/// A CSS transition from `from` to `to`.
	#[allow(clippy::too_many_arguments, reason = "mirrors the spec's transition record fields")]
	pub fn transition(
		id: u64,
		now: f64,
		property: Property,
		from: Value,
		to: Value,
		reversing_start: Value,
		shortening: f64,
		settings: (f64, f64, TimingFunction),
	) -> Self {
		let (duration, delay, easing) = settings;
		let timing = Timing {
			duration: duration * shortening,
			delay: if delay < 0.0 {
				delay * shortening
			} else {
				delay
			},
			easing,
			// Transitions show their start value during the delay.
			fill: Fill::Backwards,
			iterations: 1.0,
			direction: Direction::Normal,
		};
		let frames =
			vec![Frame { offset: 0.0, value: Some(from), easing: TimingFunction::Linear }, Frame {
				offset: 1.0,
				value:  Some(to.clone()),
				easing: TimingFunction::Linear,
			}];
		let kind = Kind::Transition { property, end: to, reversing_start, shortening };
		Self::new(id, kind, timing, vec![Track { property, frames }], now)
	}

	/// Local time at timeline time `now`.
	pub fn local(&self, now: f64) -> f64 {
		self.hold.unwrap_or(now - self.start)
	}

	/// Eased iteration progress at `now`, `None` when not in effect.
	pub fn progress(&self, now: f64) -> Option<f64> {
		self.timing.progress(self.local(now))
	}

	/// Whether time still advances the effect (needs frames).
	pub const fn running(&self) -> bool {
		!self.paused && !self.finished
	}

	/// Composite order: transitions, then CSS animations by list position, then
	/// WAAPI animations by creation.
	pub const fn order(&self) -> (u8, u64) {
		match self.kind {
			Kind::Transition { .. } => (0, self.id),
			Kind::Css { position, .. } => (1, position as u64),
			Kind::Waapi => (2, self.id),
		}
	}

	/// Pauses at the current local time.
	pub fn pause(&mut self, now: f64) {
		if !self.paused {
			self.hold = Some(self.local(now));
			self.paused = true;
		}
	}

	/// Resumes a paused effect where it was paused.
	pub fn resume(&mut self, now: f64) {
		if self.paused {
			self.paused = false;
			if !self.finished {
				let held = self.hold.take().unwrap_or(0.0);
				self.start = now - held;
			}
		}
	}

	/// WAAPI `play()`: resumes, rewinding to 0 when at or past the end.
	pub fn play(&mut self, now: f64) {
		let mut t = self.local(now);
		if t < 0.0 || t >= self.timing.end_time() {
			t = 0.0;
		}
		self.start = now - t;
		self.hold = None;
		self.paused = false;
		self.finished = false;
	}

	/// Sets the local time, keeping the paused state.
	pub fn seek(&mut self, now: f64, t: f64) {
		if self.paused {
			self.hold = Some(t);
		} else {
			self.start = now - t;
			self.hold = None;
		}
		self.finished = false;
	}

	/// The value of the single-property effect (transitions) at `now`.
	pub fn current_value(&self, now: f64) -> Option<Value> {
		let track = self.tracks.first()?;
		let p = self.progress(now).unwrap_or_else(|| {
			if self.local(now) >= self.timing.end_time() {
				1.0
			} else {
				0.0
			}
		});
		let underlying = track.frames.iter().find_map(|f| f.value.as_ref())?;
		Some(sample_track(&track.frames, p, underlying))
	}
}

/// Samples a track at iteration progress `p` (Web Animations 1 §"The effect
/// value of a keyframe effect"); neutral keyframes take `underlying`.
pub fn sample_track(frames: &[Frame], p: f64, underlying: &Value) -> Value {
	let value = |f: &Frame| f.value.as_ref().unwrap_or(underlying).clone();
	let n = frames.len();
	if n < 2 {
		return frames.first().map_or_else(|| underlying.clone(), value);
	}
	let (a, b) = if p < 0.0 {
		if frames[1].offset == 0.0 {
			return value(&frames[0]);
		}
		(0, 1)
	} else if p >= 1.0 {
		if frames[n - 2].offset == 1.0 {
			return value(&frames[n - 1]);
		}
		(n - 2, n - 1)
	} else {
		let after = frames.partition_point(|f| f.offset <= p);
		let start = after.saturating_sub(1).min(n - 2);
		(start, start + 1)
	};
	let (fa, fb) = (&frames[a], &frames[b]);
	let span = fb.offset - fa.offset;
	let local = if span > 0.0 {
		(p - fa.offset) / span
	} else {
		1.0
	};
	let eased = fa.easing.evaluate(local as f32);
	if eased == 0.0 {
		return value(fa);
	}
	if eased == 1.0 {
		return value(fb);
	}
	let va = fa.value.as_ref().unwrap_or(underlying);
	let vb = fb.value.as_ref().unwrap_or(underlying);
	css::interpolate(va, vb, eased)
		.unwrap_or_else(|| if eased < 0.5 { va.clone() } else { vb.clone() })
}

/// Samples `effects` (in composite order) at `now` into `out`, a
/// property-sorted overlay; neutral keyframes see `base` overridden by lower
/// effects.
///
/// CSS animations and `animate()` keyframes hold declared px, which the
/// element's zoom multiplies like the cascade's: they are sampled against the
/// unzoomed underlying value and the result is zoomed. Transitions run
/// between computed (already zoomed) values.
pub fn sample(
	effects: &[Effect],
	base: &ComputedStyle,
	now: f64,
	out: &mut Vec<(Property, Value)>,
) {
	let zoom = base.zoom();
	for effect in effects {
		let Some(p) = effect.progress(now) else {
			continue;
		};
		let declared = zoom != 1.0 && !matches!(effect.kind, Kind::Transition { .. });
		for track in &effect.tracks {
			let slot = out.binary_search_by_key(&track.property, |(q, _)| *q);
			let underlying = match slot {
				Ok(i) => &out[i].1,
				Err(_) => base.get(track.property),
			};
			let value = if declared {
				let mut underlying = underlying.clone();
				style::zoom_lengths(&mut underlying, zoom.recip());
				let mut value = sample_track(&track.frames, p, &underlying);
				style::zoom_lengths(&mut value, zoom);
				value
			} else {
				sample_track(&track.frames, p, underlying)
			};
			match slot {
				Ok(i) => out[i].1 = value,
				Err(i) => out.insert(i, (track.property, value)),
			}
		}
	}
}

/// Appends a keyframe to `property`'s track, creating the track.
pub fn push_frame(tracks: &mut Vec<Track>, property: Property, frame: Frame) {
	match tracks.iter_mut().find(|t| t.property == property) {
		Some(track) => track.frames.push(frame),
		None => tracks.push(Track { property, frames: vec![frame] }),
	}
}

/// Sorts a track's keyframes stably by offset and adds neutral keyframes at 0
/// and 1 where missing.
pub fn close_track(track: &mut Track, easing: TimingFunction) {
	track.frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
	if track.frames.first().is_none_or(|f| f.offset > 0.0) {
		track
			.frames
			.insert(0, Frame { offset: 0.0, value: None, easing });
	}
	if track.frames.last().is_none_or(|f| f.offset < 1.0) {
		track
			.frames
			.push(Frame { offset: 1.0, value: None, easing });
	}
}

/// Whether keyframes may animate `property` (animation and transition
/// settings, `display` and `all` are ignored, as in CSS Animations 1).
pub const fn keyframe_property(property: Property) -> bool {
	use Property as P;
	!matches!(
		property,
		P::Display
			| P::All
			| P::Custom
			| P::TransitionProperty
			| P::TransitionDuration
			| P::TransitionTimingFunction
			| P::TransitionDelay
			| P::AnimationName
			| P::AnimationDuration
			| P::AnimationTimingFunction
			| P::AnimationDelay
			| P::AnimationIterationCount
			| P::AnimationDirection
			| P::AnimationFillMode
			| P::AnimationPlayState
	)
}

/// Parses keyframe text for `property` (shorthands expand) after substituting
/// `var()` from `vars`.
pub fn resolve(property: Property, text: &str, vars: &Vars) -> Option<Vec<(Property, Value)>> {
	css::resolve_unresolved(property, text, &|name| vars.get(name).map(|v| String::from(&**v))).ok()
}
