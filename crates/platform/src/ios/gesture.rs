//! Touches → pointer events and two-finger gestures.
//!
//! The first contact is a pointer (`PointerDown`, `PointerMove`,
//! `PointerUp`: taps, pans and long presses are the document's, as on the
//! web). A second contact cancels that pointer and the two fingers are
//! watched until they commit: spreading or pinching them by
//! [`DECIDE`] points is a pinch ([`Event::Magnify`], phased, about their
//! centroid), moving them together as far is a two-finger swipe
//! ([`Event::FingerSwipe`], the gesture a trackpad makes with three
//! fingers). Lifting either finger ends the gesture; a third finger
//! cancels it; either way the fingers left are ignored until every one
//! lifted.

use crate::{Event, Modifiers, MouseButton, Point, Pointer, PointerKind, ScrollPhase};

/// How far (points) two fingers move, apart or together, before the
/// gesture commits to a pinch or a swipe.
pub const DECIDE: f64 = 10.0;

/// A touch as `UIKit` reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
	/// The `UITouch`'s address: stable while the contact lasts.
	pub key:      usize,
	/// Position in view points.
	pub pos:      Point,
	/// Finger or pencil.
	pub kind:     PointerKind,
	/// Normalized force (0 when the screen reports none).
	pub pressure: f32,
	/// Pencil tilt from vertical in degrees (`[x, y]`).
	pub tilt:     [f32; 2],
	/// `tapCount`: 1 for a single tap, 2 for a double tap, …
	pub clicks:   u32,
}

/// A contact on the screen.
#[derive(Clone, Copy, Debug)]
struct Contact {
	/// Its touch's key.
	key: usize,
	/// Its pointer id.
	id:  u32,
	/// Last position.
	pos: Point,
}

/// What the contacts are doing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
	/// No contact.
	Idle,
	/// One contact, reported as pointer `id`.
	Pointer(u32),
	/// Two contacts that have not committed yet: their distance and
	/// centroid when the second landed.
	Undecided { span: f64, centroid: Point },
	/// A pinch: the fingers' last distance.
	Pinch { span: f64 },
	/// A two-finger swipe: the fingers' last centroid.
	Swipe { centroid: Point },
	/// A gesture ended or was cancelled; waiting for every finger to lift.
	Done,
}

/// The fingers on the view and what they are doing.
#[derive(Debug)]
pub struct Fingers {
	/// Contacts in landing order.
	contacts: Vec<Contact>,
	/// Their gesture.
	mode:     Mode,
	/// The next pointer id (1 is the mouse's).
	next:     u32,
}

impl Default for Fingers {
	fn default() -> Self {
		Self { contacts: Vec::new(), mode: Mode::Idle, next: 2 }
	}
}

impl Fingers {
	/// A contact landed.
	pub fn down(&mut self, touch: Touch) -> Vec<Event> {
		let id = self.next;
		self.next = self.next.wrapping_add(1).max(2);
		self
			.contacts
			.push(Contact { key: touch.key, id, pos: touch.pos });
		match (self.mode, self.contacts.len()) {
			(Mode::Idle, 1) => {
				self.mode = Mode::Pointer(id);
				vec![Event::PointerDown {
					pos:     touch.pos,
					button:  MouseButton::Left,
					clicks:  touch.clicks.max(1),
					pointer: pointer(id, &touch, true),
					mods:    Modifiers::default(),
				}]
			},
			(Mode::Pointer(first), 2) => {
				let [a, b] = [self.contacts[0].pos, self.contacts[1].pos];
				self.mode = Mode::Undecided { span: distance(a, b), centroid: midpoint(a, b) };
				vec![Event::PointerCancel { id: first }]
			},
			(Mode::Pinch { .. }, _) => {
				self.mode = Mode::Done;
				vec![self.magnify(0.0, ScrollPhase::Cancelled)]
			},
			(Mode::Swipe { centroid }, _) => {
				self.mode = Mode::Done;
				vec![Event::FingerSwipe {
					pos:   centroid,
					dx:    0.0,
					dy:    0.0,
					phase: ScrollPhase::Cancelled,
				}]
			},
			(Mode::Undecided { .. }, _) => {
				self.mode = Mode::Done;
				Vec::new()
			},
			_ => Vec::new(),
		}
	}

	/// Contacts moved (every touch of one `UIKit` event: a pinch's two fingers
	/// move together).
	pub fn moved(&mut self, touches: &[Touch]) -> Vec<Event> {
		for touch in touches {
			if let Some(contact) = self.contacts.iter_mut().find(|c| c.key == touch.key) {
				contact.pos = touch.pos;
			}
		}
		match self.mode {
			Mode::Pointer(id) => touches
				.iter()
				.filter(|t| self.contact(t.key).is_some_and(|c| c.id == id))
				.map(|touch| Event::PointerMove {
					pos:     touch.pos,
					pressed: true,
					pointer: pointer(id, touch, true),
					mods:    Modifiers::default(),
				})
				.collect(),
			Mode::Undecided { span, centroid } => {
				let Some((now_span, now_centroid)) = self.pair() else {
					return Vec::new();
				};
				let spread = (now_span - span).abs();
				let travel = distance(now_centroid, centroid);
				if spread.max(travel) < DECIDE {
					return Vec::new();
				}
				if spread > travel {
					self.mode = Mode::Pinch { span: now_span };
					let delta = if span > 0.0 {
						now_span / span - 1.0
					} else {
						0.0
					};
					vec![self.magnify(delta, ScrollPhase::Began)]
				} else {
					self.mode = Mode::Swipe { centroid: now_centroid };
					vec![
						Event::FingerSwipe {
							pos:   centroid,
							dx:    0.0,
							dy:    0.0,
							phase: ScrollPhase::Began,
						},
						Event::FingerSwipe {
							pos:   now_centroid,
							dx:    now_centroid.x - centroid.x,
							dy:    now_centroid.y - centroid.y,
							phase: ScrollPhase::Changed,
						},
					]
				}
			},
			Mode::Pinch { span } => {
				let Some((now_span, _)) = self.pair() else {
					return Vec::new();
				};
				if now_span == span || span <= 0.0 {
					return Vec::new();
				}
				self.mode = Mode::Pinch { span: now_span };
				vec![self.magnify(now_span / span - 1.0, ScrollPhase::Changed)]
			},
			Mode::Swipe { centroid } => {
				let Some((_, now)) = self.pair() else {
					return Vec::new();
				};
				if now == centroid {
					return Vec::new();
				}
				self.mode = Mode::Swipe { centroid: now };
				vec![Event::FingerSwipe {
					pos:   now,
					dx:    now.x - centroid.x,
					dy:    now.y - centroid.y,
					phase: ScrollPhase::Changed,
				}]
			},
			Mode::Idle | Mode::Done => Vec::new(),
		}
	}

	/// A contact lifted.
	pub fn up(&mut self, touch: &Touch) -> Vec<Event> {
		let events = match self.mode {
			Mode::Pointer(id) if self.contact(touch.key).is_some_and(|c| c.id == id) => {
				vec![Event::PointerUp {
					pos:     touch.pos,
					button:  MouseButton::Left,
					pointer: pointer(id, touch, true),
					mods:    Modifiers::default(),
				}]
			},
			Mode::Pinch { .. } => vec![self.magnify(0.0, ScrollPhase::Ended)],
			Mode::Swipe { centroid } => {
				vec![Event::FingerSwipe {
					pos:   centroid,
					dx:    0.0,
					dy:    0.0,
					phase: ScrollPhase::Ended,
				}]
			},
			_ => Vec::new(),
		};
		self.lift(touch.key);
		events
	}

	/// The system took a contact away (an incoming call, a system gesture).
	pub fn cancel(&mut self, key: usize) -> Vec<Event> {
		let events = match self.mode {
			Mode::Pointer(id) => vec![Event::PointerCancel { id }],
			Mode::Pinch { .. } => vec![self.magnify(0.0, ScrollPhase::Cancelled)],
			Mode::Swipe { centroid } => {
				vec![Event::FingerSwipe {
					pos:   centroid,
					dx:    0.0,
					dy:    0.0,
					phase: ScrollPhase::Cancelled,
				}]
			},
			_ => Vec::new(),
		};
		self.lift(key);
		events
	}

	/// Forgets contact `key`; the mode ends with the gesture it was in.
	fn lift(&mut self, key: usize) {
		self.contacts.retain(|c| c.key != key);
		self.mode = if self.contacts.is_empty() {
			Mode::Idle
		} else {
			Mode::Done
		};
	}

	/// Contact `key`.
	fn contact(&self, key: usize) -> Option<&Contact> {
		self.contacts.iter().find(|c| c.key == key)
	}

	/// The first two contacts' distance and centroid.
	fn pair(&self) -> Option<(f64, Point)> {
		let [a, b] = [self.contacts.first()?.pos, self.contacts.get(1)?.pos];
		Some((distance(a, b), midpoint(a, b)))
	}

	/// A pinch step of `delta` at the first two contacts' centroid.
	fn magnify(&self, delta: f64, phase: ScrollPhase) -> Event {
		let pos = match self.pair() {
			Some((_, centroid)) => centroid,
			None => self.contacts.first().map_or_else(Point::default, |c| c.pos),
		};
		Event::Magnify { pos, delta, phase }
	}
}

/// The pointer of touch `touch` as pointer `id`.
const fn pointer(id: u32, touch: &Touch, primary: bool) -> Pointer {
	Pointer { kind: touch.kind, id, pressure: touch.pressure, tilt: touch.tilt, primary }
}

/// The distance between `a` and `b`.
fn distance(a: Point, b: Point) -> f64 {
	(a.x - b.x).hypot(a.y - b.y)
}

/// The point halfway between `a` and `b`.
const fn midpoint(a: Point, b: Point) -> Point {
	Point { x: f64::midpoint(a.x, b.x), y: f64::midpoint(a.y, b.y) }
}

#[cfg(test)]
mod tests {
	use super::*;

	fn touch(key: usize, x: f64, y: f64) -> Touch {
		Touch {
			key,
			pos: Point { x, y },
			kind: PointerKind::Touch,
			pressure: 0.0,
			tilt: [0.0, 0.0],
			clicks: 1,
		}
	}

	fn phases(events: &[Event]) -> Vec<String> {
		events
			.iter()
			.map(|e| match e {
				Event::PointerDown { .. } => "down".to_owned(),
				Event::PointerMove { .. } => "move".to_owned(),
				Event::PointerUp { .. } => "up".to_owned(),
				Event::PointerCancel { .. } => "cancel".to_owned(),
				Event::Magnify { phase, .. } => format!("magnify {phase:?}"),
				Event::FingerSwipe { phase, .. } => format!("swipe {phase:?}"),
				other => format!("{other:?}"),
			})
			.collect()
	}

	#[test]
	fn one_finger_is_a_pointer_from_down_to_up() {
		let mut f = Fingers::default();
		let mut events = f.down(touch(7, 10.0, 10.0));
		events.extend(f.moved(&[touch(7, 30.0, 10.0)]));
		events.extend(f.up(&touch(7, 30.0, 10.0)));
		assert_eq!(phases(&events), ["down", "move", "up"]);
		let ids: Vec<u32> = events
			.iter()
			.filter_map(|e| match e {
				Event::PointerDown { pointer, .. }
				| Event::PointerMove { pointer, .. }
				| Event::PointerUp { pointer, .. } => Some(pointer.id),
				_ => None,
			})
			.collect();
		assert!(
			ids.iter()
				.all(|&id| id == ids[0] && id != Pointer::MOUSE.id)
		);
	}

	#[test]
	fn spreading_two_fingers_pinches_by_their_distance() {
		let mut f = Fingers::default();
		f.down(touch(1, 100.0, 100.0));
		assert_eq!(phases(&f.down(touch(2, 200.0, 100.0))), ["cancel"]);
		// Below the decision distance nothing happens yet.
		assert!(f.moved(&[touch(2, 205.0, 100.0)]).is_empty());
		let began = f.moved(&[touch(1, 90.0, 100.0), touch(2, 210.0, 100.0)]);
		assert_eq!(phases(&began), ["magnify Began"]);
		let Event::Magnify { delta, pos, .. } = began[0] else {
			unreachable!()
		};
		assert!((delta - 0.2).abs() < 1e-9);
		assert_eq!(pos, Point { x: 150.0, y: 100.0 });
		let step = f.moved(&[touch(2, 270.0, 100.0)]);
		let Event::Magnify { delta, phase, .. } = step[0] else {
			unreachable!()
		};
		assert_eq!(phase, ScrollPhase::Changed);
		assert!((delta - 0.5).abs() < 1e-9);
		assert_eq!(phases(&f.up(&touch(1, 90.0, 100.0))), ["magnify Ended"]);
		// The finger left is ignored until it lifts.
		assert!(f.moved(&[touch(2, 300.0, 300.0)]).is_empty());
		assert!(f.up(&touch(2, 300.0, 300.0)).is_empty());
		assert_eq!(phases(&f.down(touch(3, 1.0, 1.0))), ["down"]);
	}

	#[test]
	fn two_fingers_moving_together_swipe_with_their_travel() {
		let mut f = Fingers::default();
		f.down(touch(1, 100.0, 100.0));
		f.down(touch(2, 140.0, 100.0));
		let began = f.moved(&[touch(1, 100.0, 130.0), touch(2, 140.0, 130.0)]);
		assert_eq!(phases(&began), ["swipe Began", "swipe Changed"]);
		assert!(matches!(began[1], Event::FingerSwipe { dx, dy, .. } if dx == 0.0 && dy == 30.0));
		let step = f.moved(&[touch(1, 100.0, 140.0), touch(2, 140.0, 140.0)]);
		assert!(matches!(step[0], Event::FingerSwipe { dy, .. } if dy == 10.0));
		assert_eq!(phases(&f.up(&touch(2, 140.0, 140.0))), ["swipe Ended"]);
	}

	#[test]
	fn a_third_finger_or_the_system_cancels_the_gesture() {
		let mut f = Fingers::default();
		f.down(touch(1, 0.0, 0.0));
		f.down(touch(2, 50.0, 0.0));
		f.moved(&[touch(2, 100.0, 0.0)]);
		assert_eq!(phases(&f.down(touch(3, 10.0, 10.0))), ["magnify Cancelled"]);
		assert!(f.up(&touch(1, 0.0, 0.0)).is_empty());

		let mut f = Fingers::default();
		f.down(touch(1, 0.0, 0.0));
		assert_eq!(phases(&f.cancel(1)), ["cancel"]);
		assert_eq!(phases(&f.down(touch(4, 5.0, 5.0))), ["down"]);
	}
}
