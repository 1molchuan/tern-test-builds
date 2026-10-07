//! Cards turning over: a picked card turns to its back, where its full
//! title is set large under its index ([`super::fill`]), as a playing card
//! turns over in the hand. The hand's selected card and the pile's hovered
//! one turn over; the others show their faces. A turn reverses from
//! wherever it is, and the face and back swap as the card passes edge-on
//! (`.over`). At rest a card lies flat, with no turn left on it and its
//! back unmirrored (`.turning` mirrors it only on the way), so its back's
//! text is not resampled through a turn and a mirror.

use stencil_ui::{
	NodeId, Ui,
	css::{Property as P, TimingFunction, TransformFn},
};

use super::Tern;

/// A whole turn, face to back (ms).
const TURN_MS: f64 = 440.0;
/// How much a card grows halfway through its turn, lifted off the table.
const RISE: f32 = 0.06;

/// Where a card is in its turn.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Turn {
	/// Where the turn under way set off: 0 face up … 1 back up.
	from:  f32,
	/// When (ms).
	start: f64,
	/// Turning (or turned) over to its back.
	over:  bool,
}

impl Turn {
	/// Whether it is turning, or turned, over to its back.
	pub const fn over(self) -> bool {
		self.over
	}

	/// The end it turns to.
	const fn to(self) -> f32 {
		if self.over { 1.0 } else { 0.0 }
	}

	/// How far it has turned at `now`, linear in time: 0 face up … 1 back up.
	fn at(self, now: f64) -> f32 {
		let to = self.to();
		let span = f64::from((to - self.from).abs()) * TURN_MS;
		if span <= 0.0 {
			return to;
		}
		#[expect(clippy::cast_possible_truncation, reason = "a fraction")]
		let t = ((now - self.start) / span).clamp(0.0, 1.0) as f32;
		if t >= 1.0 {
			return to;
		}
		self.from + (to - self.from) * t
	}

	/// Turns it over to its back (`over`) or back to its face from where it
	/// is at `now`; `jump` lands there at once (reduced motion, scenarios).
	/// Returns whether it has somewhere new to go.
	pub fn set(&mut self, over: bool, now: f64, jump: bool) -> bool {
		if over == self.over && !jump {
			return false;
		}
		let from = if jump {
			if over { 1.0 } else { 0.0 }
		} else {
			self.at(now)
		};
		let moved = over != self.over || from != self.from;
		*self = Self { from, start: now, over };
		moved
	}
}

/// Draws card `card` (`.pk-c`) as `turn` has it at `now`: turned about its
/// upright axis, a little larger mid-turn, its back showing (`.over`) once
/// past edge-on, and flat again once it rests. Returns whether it is still
/// turning.
pub(super) fn show(ui: &mut Ui<Tern>, card: NodeId, turn: Turn, now: f64) -> bool {
	let at = turn.at(now);
	let turning = at != turn.to();
	let eased = TimingFunction::EASE_IN_OUT.evaluate(at);
	let mut style = ui.style(card);
	if turning {
		let rise = 1.0 + RISE * (eased * std::f32::consts::PI).sin();
		style
			.set(P::Rotate, vec![TransformFn::Rotate {
				x:     0.0,
				y:     1.0,
				z:     0.0,
				angle: 180.0 * eased,
			}])
			.set(P::Scale, vec![TransformFn::Scale(rise, rise, 1.0)]);
	} else {
		style.clear(P::Rotate).clear(P::Scale);
	}
	ui.toggle_class(card, "over", eased > 0.5);
	ui.toggle_class(card, "turning", turning);
	turning
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_turn_reverses_from_where_it_is() {
		let mut turn = Turn::default();
		assert!(turn.set(true, 0.0, false));
		let half = TURN_MS / 2.0;
		assert!((turn.at(half) - 0.5).abs() < 1e-6);
		// Picked away halfway: it turns back from there, taking half a turn.
		assert!(turn.set(false, half, false));
		assert!((turn.at(half) - 0.5).abs() < 1e-6);
		assert_eq!(turn.at(half + half), 0.0);
		// Asking again for where it is going changes nothing.
		assert!(!turn.set(false, half + half, false));
	}

	#[test]
	fn a_jump_lands_at_once() {
		let mut turn = Turn::default();
		assert!(turn.set(true, 0.0, true));
		assert_eq!(turn.at(0.0), 1.0);
		// Landing where it already rests has nowhere new to go.
		assert!(!turn.set(true, 5.0, true));
	}
}
