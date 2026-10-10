//! Synthetic keyboard input, gestures and system drags in platform
//! vocabulary.
//!
//! Shared by the headless session and the live window's control channel:
//! Playwright key combos, what macOS's standard key bindings make of a key
//! a single-line field did not consume, the event sequences of the scenario
//! gestures (`pinch`, `rotate`, `swipe`, `force-click`, `touch`) and the
//! events of a scenario `drop`.

use stencil_platform::{
	DragData, DragKinds, DragOps, DropOp, EditCommand, Event, Key, Modifiers, MouseButton, Point,
	Pointer, PointerKind, ScrollPhase, SwipeDirection,
};

use crate::scenario::{SWIPE_TRAVEL, TouchAction};

/// A gesture's platform events in order, each with the display frames it
/// comes after the previous one (the first: after the command starts).
pub type Script = Vec<(u32, Event)>;

/// Scroll events of an interactive `swipe` (`Began` + `Changed`s).
const SWIPE_STEPS: u32 = 12;

/// The pressure a touch screen without pressure sensing reports while a
/// finger is down (DOM's default for such pointers).
const TOUCH_PRESSURE: f32 = 0.5;

/// A phased gesture: `Began` (`zero`), `steps` × `step`, `Ended` (`zero`),
/// one frame apart, made into events by `event`.
fn phased(steps: u32, zero: f64, step: f64, event: impl Fn(f64, ScrollPhase) -> Event) -> Script {
	let steps = steps.max(1);
	let mut script = Vec::with_capacity(steps as usize + 2);
	script.push((0, event(zero, ScrollPhase::Began)));
	script.extend((0..steps).map(|_| (1, event(step, ScrollPhase::Changed))));
	script.push((1, event(zero, ScrollPhase::Ended)));
	script
}

/// A trackpad pinch at `pos` zooming by `scale` in total over `steps`
/// `Changed` magnifications (the scenario's `pinch`).
pub fn pinch(pos: Point, scale: f64, steps: u32) -> Script {
	let step = scale.powf(1.0 / f64::from(steps.max(1))) - 1.0;
	phased(steps, 0.0, step, |delta, phase| Event::Magnify { pos, delta, phase })
}

/// A trackpad rotation about `pos` by `degrees` (positive clockwise) in
/// total over `steps` `Changed` events (the scenario's `rotate`).
pub fn rotate(pos: Point, degrees: f64, steps: u32) -> Script {
	let step = degrees / f64::from(steps.max(1));
	phased(steps, 0.0, step, |degrees, phase| Event::Rotate { pos, degrees, phase })
}

/// An interactive navigation swipe at `pos` (the scenario's `swipe`).
///
/// A two-finger precise scroll gesture whose fingers travel
/// [`SWIPE_TRAVEL`] of `width` (the viewport width) horizontally in
/// `direction`, then lift. With natural scrolling, fingers moving right
/// scroll toward the start: a negative `dx`.
pub fn swipe(pos: Point, direction: SwipeDirection, width: f64) -> Script {
	let sign = match direction {
		SwipeDirection::Left => 1.0,
		SwipeDirection::Right => -1.0,
		SwipeDirection::Up | SwipeDirection::Down => 0.0,
	};
	let step = sign * width * SWIPE_TRAVEL / f64::from(SWIPE_STEPS);
	let scroll = |dx, phase| Event::Scroll {
		pos,
		dx,
		dy: 0.0,
		precise: true,
		phase,
		momentum: ScrollPhase::None,
		mods: Modifiers::default(),
	};
	let mut script = vec![(0, scroll(step, ScrollPhase::Began))];
	script.extend((1..SWIPE_STEPS).map(|_| (1, scroll(step, ScrollPhase::Changed))));
	script.push((1, scroll(0.0, ScrollPhase::Ended)));
	script
}

/// Three fingers moving together on the trackpad over `pos`.
///
/// The scenario's `swipe up|down`: `Began`, [`SWIPE_STEPS`] `Changed` steps
/// travelling `to` of `stencil_ui`'s swipe distance in `direction`, then
/// `Ended` unless `hold`.
pub fn finger_swipe(pos: Point, direction: SwipeDirection, to: f32, hold: bool) -> Script {
	let travel = f64::from(to * stencil_ui::input::SWIPE_DISTANCE) / f64::from(SWIPE_STEPS);
	let (dx, dy) = match direction {
		SwipeDirection::Left => (-travel, 0.0),
		SwipeDirection::Right => (travel, 0.0),
		SwipeDirection::Up => (0.0, -travel),
		SwipeDirection::Down => (0.0, travel),
	};
	let step = |dx, dy, phase| Event::FingerSwipe { pos, dx, dy, phase };
	let mut script = vec![(0, step(0.0, 0.0, ScrollPhase::Began))];
	script.extend((0..SWIPE_STEPS).map(|_| (1, step(dx, dy, ScrollPhase::Changed))));
	if !hold {
		script.push((1, step(0.0, 0.0, ScrollPhase::Ended)));
	}
	script
}

/// A Force Touch click at `pos`: press, pressure stage 1, stage 2, back to
/// stage 1, release (the scenario's `force-click`).
pub fn force_click(pos: Point) -> Script {
	let (button, pointer, mods) = (MouseButton::Left, Pointer::MOUSE, Modifiers::default());
	let pressure = |stage| Event::Pressure { pos, stage, pressure: 0.5 };
	vec![
		(0, Event::PointerDown { pos, button, clicks: 1, pointer, mods }),
		(1, pressure(1)),
		(1, pressure(2)),
		(1, pressure(1)),
		(1, Event::PointerUp { pos, button, pointer, mods }),
	]
}

/// The fingers a scenario's `touch` commands hold down on a touch screen.
#[derive(Clone, Debug, Default)]
pub struct Touches {
	/// Each finger down and where it is, in touch-down order.
	down:    Vec<(u32, Point)>,
	/// The primary finger: the first one down while none were.
	primary: Option<u32>,
}

impl Touches {
	/// The events of `touch <action> <id>`.
	///
	/// # Errors
	/// `down` for a finger already down; any other action for one that is
	/// not.
	pub fn run(&mut self, id: u32, action: TouchAction) -> Result<Script, String> {
		let at = |[x, y]: [f32; 2]| Point { x: f64::from(x), y: f64::from(y) };
		let (button, mods) = (MouseButton::Left, Modifiers::default());
		let held = self.down.iter().position(|(i, _)| *i == id);
		let index = || held.ok_or_else(|| format!("touch: {id} is not down"));
		Ok(match action {
			TouchAction::Down(to) => {
				if held.is_some() {
					return Err(format!("touch: {id} is already down"));
				}
				if self.down.is_empty() {
					self.primary = Some(id);
				}
				let pos = at(to);
				self.down.push((id, pos));
				let pointer = self.pointer(id, TOUCH_PRESSURE);
				vec![(0, Event::PointerDown { pos, button, clicks: 1, pointer, mods })]
			},
			TouchAction::Move { to, steps } => {
				let index = index()?;
				let (from, to, steps) = (self.down[index].1, at(to), steps.max(1));
				let pointer = self.pointer(id, TOUCH_PRESSURE);
				self.down[index].1 = to;
				(1..=steps)
					.map(|i| {
						let t = f64::from(i) / f64::from(steps);
						let pos =
							Point { x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t };
						(1, Event::PointerMove { pos, pressed: true, pointer, mods })
					})
					.collect()
			},
			TouchAction::Up(to) => {
				let index = index()?;
				let pointer = self.pointer(id, 0.0);
				self.lift(index);
				vec![(0, Event::PointerUp { pos: at(to), button, pointer, mods })]
			},
			TouchAction::Cancel => {
				self.lift(index()?);
				vec![(0, Event::PointerCancel { id })]
			},
		})
	}

	/// Finger `id` as a pointer with `pressure`.
	fn pointer(&self, id: u32, pressure: f32) -> Pointer {
		Pointer {
			kind: PointerKind::Touch,
			id,
			pressure,
			tilt: [0.0, 0.0],
			primary: self.primary == Some(id),
			eraser: false,
		}
	}

	/// Forgets finger `index`; the next finger down after the last lifts is
	/// primary again.
	fn lift(&mut self, index: usize) {
		self.down.remove(index);
		if self.down.is_empty() {
			self.primary = None;
		}
	}
}

/// The events a system drag carrying `data` sends as it enters the window
/// at `pos` and moves over it (the scenario's `drop`, before the drop);
/// the source allows `only` that operation, or any.
pub fn drag_in(pos: Point, data: &DragData, only: Option<DropOp>) -> [Event; 2] {
	let kinds = DragKinds {
		files: data.files.len() + data.blobs.len(),
		text:  data.text.is_some(),
		urls:  !data.urls.is_empty(),
	};
	let allowed = only.map_or(DragOps::ALL, DragOps::from);
	let mods = Modifiers::default();
	[Event::DragEnter { pos, kinds, allowed, mods }, Event::DragOver { pos, allowed, mods }]
}

/// The scenario `drop`'s error when the document rejected the drag at `pos`.
pub fn drop_rejected(pos: Point) -> String {
	format!("drop: rejected at {} {} (no DragOver handler accepted the drag)", pos.x, pos.y)
}

/// macOS virtual key codes (`kVK_F1` … `kVK_F12`) of the function keys, as
/// hosts report them in [`Key::Other`].
const FUNCTION_KEYS: [u16; 12] =
	[0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f];

/// macOS virtual key code of Shift (`kVK_Shift`): hosts report a modifier
/// key itself as [`Key::Other`] (`flagsChanged:`).
const SHIFT: u16 = 0x38;
/// `kVK_Control`; see [`SHIFT`].
const CONTROL: u16 = 0x3b;
/// `kVK_Option`; see [`SHIFT`].
const OPTION: u16 = 0x3a;
/// `kVK_RightOption`; see [`SHIFT`].
const RIGHT_OPTION: u16 = 0x3d;
/// `kVK_Command`; see [`SHIFT`].
const COMMAND: u16 = 0x37;

/// Sets the flags modifier key `code` holds in `mods` (`on`: it is down);
/// other keys change nothing.
const fn hold(mods: &mut Modifiers, code: u16, on: bool) {
	match code {
		SHIFT => mods.shift = on,
		CONTROL => mods.ctrl = on,
		OPTION => mods.alt = on,
		RIGHT_OPTION => {
			mods.alt = on;
			mods.right_alt = on;
		},
		COMMAND => mods.cmd = on,
		_ => {},
	}
}

/// The [`Event::Key`] of a scenario `keydown` / `keyup` (`down`: a press).
/// A modifier key alone (`Alt`, `Shift`, …) carries its own flag as
/// `flagsChanged:` does: held on the press ([`parse_combo`]), gone on the
/// release.
///
/// # Errors
/// The combo names no known key or modifier.
pub fn key_event(combo: &str, down: bool) -> Result<Event, String> {
	let (key, mut mods) = self::combo(combo)?;
	if let Key::Other(code) = key {
		hold(&mut mods, code, down);
	}
	let chars = key_text(key, mods).unwrap_or_default();
	let (code, unshifted) = stencil_platform::us_physical(key);
	Ok(Event::Key { key, code, unshifted, chars, mods, repeat: false, down })
}

/// [`parse_combo`] with the harness's error message.
///
/// # Errors
/// The combo names no known key or modifier.
pub fn combo(combo: &str) -> Result<(Key, Modifiers), String> {
	parse_combo(combo).ok_or_else(|| {
		format!("unknown key `{combo}` (Playwright names: Meta+k, Escape, ArrowLeft, F1, [, …)")
	})
}

/// Parses a Playwright-style combo (`Meta+k`, `cmd+shift+z`, `Escape`, `F1`,
/// `[`, `Shift++`, `Alt`) into a key and modifiers.
///
/// `AltRight+q` holds the right Option key. A modifier key alone (`Alt`,
/// `AltRight`, `Shift`, `Control`, `Meta`) is that key, holding its own
/// flag as when pressed. Like
/// `charactersIgnoringModifiers`, a letter with Shift reports its uppercase
/// form.
pub fn parse_combo(combo: &str) -> Option<(Key, Modifiers)> {
	let (mods_part, key_name) = match combo.rsplit_once('+') {
		// `+` itself as the key (`Shift++` or `+`).
		Some((head, "")) => (head.strip_suffix('+').unwrap_or(head), "+"),
		Some((head, key)) => (head, key),
		None => ("", combo),
	};
	let mut mods = Modifiers::default();
	for part in mods_part.split('+').filter(|p| !p.is_empty()) {
		match part.to_ascii_lowercase().as_str() {
			"meta" | "cmd" | "command" | "controlormeta" => mods.cmd = true,
			"ctrl" | "control" => mods.ctrl = true,
			"alt" | "option" | "opt" => mods.alt = true,
			"altright" | "ralt" | "rightoption" => {
				mods.alt = true;
				mods.right_alt = true;
			},
			"shift" => mods.shift = true,
			_ => return None,
		}
	}
	let key = match key_name.to_ascii_lowercase().as_str() {
		"enter" | "return" => Key::Enter,
		"escape" | "esc" => Key::Escape,
		"tab" => Key::Tab,
		"backspace" => Key::Backspace,
		"delete" => Key::Delete,
		"arrowleft" | "left" => Key::Left,
		"arrowright" | "right" => Key::Right,
		"arrowup" | "up" => Key::Up,
		"arrowdown" | "down" => Key::Down,
		"home" => Key::Home,
		"end" => Key::End,
		"pageup" => Key::PageUp,
		"pagedown" => Key::PageDown,
		"space" | " " => Key::Space,
		"shift" => Key::Other(SHIFT),
		"control" | "ctrl" => Key::Other(CONTROL),
		"alt" | "option" | "opt" => Key::Other(OPTION),
		"altright" | "ralt" | "rightoption" => Key::Other(RIGHT_OPTION),
		"meta" | "cmd" | "command" => Key::Other(COMMAND),
		f if f.len() > 1
			&& let Some(n) = f.strip_prefix('f').and_then(|n| n.parse::<usize>().ok())
			&& (1..=12).contains(&n) =>
		{
			Key::Other(FUNCTION_KEYS[n - 1])
		},
		_ => {
			let mut chars = key_name.chars();
			let ch = chars.next()?;
			if chars.next().is_some() {
				return None;
			}
			if ch.is_uppercase() {
				mods.shift = true;
			}
			return Some((shifted(ch, mods), mods));
		},
	};
	if let Key::Other(code) = key {
		hold(&mut mods, code, true);
	}
	Some((key, mods))
}

/// The key a typed character presses, with Shift for uppercase letters.
pub fn typed_key(ch: char) -> (Key, Modifiers) {
	let key = match ch {
		' ' => Key::Space,
		'\n' => Key::Enter,
		'\t' => Key::Tab,
		c => Key::Char(c),
	};
	(key, Modifiers { shift: ch.is_uppercase(), ..Modifiers::default() })
}

/// `Key::Char` for `ch` as `charactersIgnoringModifiers` reports it: Shift
/// uppercases letters.
fn shifted(ch: char, mods: Modifiers) -> Key {
	if mods.shift {
		Key::Char(ch.to_uppercase().next().unwrap_or(ch))
	} else {
		Key::Char(ch.to_lowercase().next().unwrap_or(ch))
	}
}

/// The editing command macOS's standard key bindings
/// (`StandardKeyBinding.dict`) map an unconsumed key to.
pub const fn edit_command(key: Key, mods: Modifiers) -> Option<EditCommand> {
	let extend = mods.shift;
	Some(match key {
		Key::Backspace if mods.cmd => EditCommand::DeleteToLineStart,
		Key::Backspace if mods.alt => EditCommand::DeleteWordBackward,
		Key::Backspace => EditCommand::DeleteBackward,
		// AppKit sends `noop:` for ⌘⌦; the macOS host reads it as this.
		Key::Delete if mods.cmd => EditCommand::DeleteToLineEnd,
		Key::Delete if mods.alt => EditCommand::DeleteWordForward,
		Key::Delete => EditCommand::DeleteForward,
		Key::Left if mods.cmd => EditCommand::MoveLineStart { extend },
		Key::Left if mods.alt => EditCommand::MoveWordLeft { extend },
		Key::Left => EditCommand::MoveLeft { extend },
		Key::Right if mods.cmd => EditCommand::MoveLineEnd { extend },
		Key::Right if mods.alt => EditCommand::MoveWordRight { extend },
		Key::Right => EditCommand::MoveRight { extend },
		Key::Up => EditCommand::MoveUp { extend },
		Key::Down => EditCommand::MoveDown { extend },
		Key::Home if extend => EditCommand::MoveDocStart { extend },
		Key::End if extend => EditCommand::MoveDocEnd { extend },
		Key::Home => EditCommand::ScrollToStart,
		Key::End => EditCommand::ScrollToEnd,
		Key::PageUp => EditCommand::PageUp { extend },
		Key::PageDown => EditCommand::PageDown { extend },
		Key::Enter => EditCommand::InsertNewline,
		Key::Tab => EditCommand::InsertTab,
		Key::Escape => EditCommand::Cancel,
		Key::Char('a' | 'A') if mods.cmd => EditCommand::SelectAll,
		Key::Char('c' | 'C') if mods.cmd => EditCommand::Copy,
		Key::Char('x' | 'X') if mods.cmd => EditCommand::Cut,
		Key::Char('v' | 'V') if mods.cmd => EditCommand::Paste,
		Key::Char('z' | 'Z') if mods.cmd && mods.shift => EditCommand::Redo,
		Key::Char('z' | 'Z') if mods.cmd => EditCommand::Undo,
		_ => return None,
	})
}

/// The text a printable key inserts (none with ⌘ or ⌃ held):
/// `NSEvent.characters`.
pub fn key_text(key: Key, mods: Modifiers) -> Option<String> {
	if mods.cmd || mods.ctrl {
		return None;
	}
	match key {
		Key::Space => Some(" ".to_owned()),
		Key::Char(c) if mods.shift => Some(c.to_uppercase().collect()),
		Key::Char(c) => Some(c.to_string()),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn combos_parse_like_playwright() {
		let cmd = Modifiers { cmd: true, ..Modifiers::default() };
		assert_eq!(parse_combo("Meta+k"), Some((Key::Char('k'), cmd)));
		let shift = Modifiers { shift: true, ..Modifiers::default() };
		assert_eq!(parse_combo("Shift++"), Some((Key::Char('+'), shift)));
		assert_eq!(parse_combo("K"), Some((Key::Char('K'), shift)));
		let redo = parse_combo("cmd+shift+z").and_then(|(k, m)| edit_command(k, m));
		assert_eq!(redo, Some(EditCommand::Redo));
		assert_eq!(parse_combo("Hyper+k"), None);
		assert_eq!(parse_combo("Escape"), Some((Key::Escape, Modifiers::default())));
	}

	#[test]
	fn home_end_and_page_keys_follow_the_mac_bindings() {
		let command = |combo| parse_combo(combo).and_then(|(k, m)| edit_command(k, m));
		assert_eq!(command("Home"), Some(EditCommand::ScrollToStart));
		assert_eq!(command("End"), Some(EditCommand::ScrollToEnd));
		assert_eq!(command("Shift+Home"), Some(EditCommand::MoveDocStart { extend: true }));
		assert_eq!(command("Shift+End"), Some(EditCommand::MoveDocEnd { extend: true }));
		assert_eq!(command("PageUp"), Some(EditCommand::PageUp { extend: false }));
		assert_eq!(command("Shift+PageDown"), Some(EditCommand::PageDown { extend: true }));
		assert_eq!(command("Meta+Delete"), Some(EditCommand::DeleteToLineEnd));
		assert_eq!(command("Meta+Backspace"), Some(EditCommand::DeleteToLineStart));
	}

	#[test]
	fn a_bare_modifier_holds_its_flag_until_released() {
		let alt = Modifiers { alt: true, ..Modifiers::default() };
		assert_eq!(parse_combo("Alt"), Some((Key::Other(OPTION), alt)));
		let shift_alt = Modifiers { shift: true, ..alt };
		assert_eq!(parse_combo("Alt+Shift"), Some((Key::Other(SHIFT), shift_alt)));
		let release = |mods| Event::Key {
			key: Key::Other(OPTION),
			code: Some(OPTION),
			unshifted: None,
			chars: String::new(),
			mods,
			repeat: false,
			down: false,
		};
		assert_eq!(key_event("Alt", false), Ok(release(Modifiers::default())));
		assert_eq!(
			key_event("Shift+Alt", false),
			Ok(release(Modifiers { shift: true, ..Modifiers::default() }))
		);
	}

	/// The pointer of a touch script's only event.
	fn touch_pointer(script: &Script) -> Pointer {
		match script.as_slice() {
			[(_, Event::PointerDown { pointer, .. } | Event::PointerUp { pointer, .. })] => *pointer,
			other => panic!("not one press or release: {other:?}"),
		}
	}

	#[test]
	fn the_first_finger_down_stays_primary_until_all_lift() {
		let mut touches = Touches::default();
		let first = touches.run(4, TouchAction::Down([1.0, 1.0])).unwrap();
		assert!(touch_pointer(&first).primary);
		assert_eq!(touch_pointer(&first).kind, PointerKind::Touch);
		let second = touches.run(9, TouchAction::Down([5.0, 5.0])).unwrap();
		assert!(!touch_pointer(&second).primary);
		// The primary lifting does not promote the other finger.
		assert!(touch_pointer(&touches.run(4, TouchAction::Up([1.0, 1.0])).unwrap()).primary);
		let third = touches.run(2, TouchAction::Down([3.0, 3.0])).unwrap();
		assert!(!touch_pointer(&third).primary);
		assert_eq!(touches.run(9, TouchAction::Cancel).unwrap(), vec![(0, Event::PointerCancel {
			id: 9,
		})]);
		touches.run(2, TouchAction::Up([3.0, 3.0])).unwrap();
		// All lifted: the next finger down is primary again.
		assert!(touch_pointer(&touches.run(9, TouchAction::Down([0.0, 0.0])).unwrap()).primary);
		assert_eq!(
			touches.run(9, TouchAction::Down([0.0, 0.0])).unwrap_err(),
			"touch: 9 is already down"
		);
		assert_eq!(touches.run(3, TouchAction::Cancel).unwrap_err(), "touch: 3 is not down");
	}

	#[test]
	fn touch_moves_interpolate_from_the_finger_one_frame_apart() {
		let mut touches = Touches::default();
		touches.run(1, TouchAction::Down([0.0, 10.0])).unwrap();
		let moves = touches
			.run(1, TouchAction::Move { to: [30.0, 40.0], steps: 3 })
			.unwrap();
		let points: Vec<_> = moves
			.iter()
			.map(|(frames, event)| match event {
				Event::PointerMove { pos, pressed: true, pointer, .. } if pointer.id == 1 => {
					(*frames, pos.x, pos.y)
				},
				other => panic!("not a touch move: {other:?}"),
			})
			.collect();
		assert_eq!(points, [(1, 10.0, 20.0), (1, 20.0, 30.0), (1, 30.0, 40.0)]);
		// The next move starts where this one ended.
		let next = touches
			.run(1, TouchAction::Move { to: [30.0, 50.0], steps: 1 })
			.unwrap();
		assert!(matches!(next[..], [(1, Event::PointerMove {
			pos: Point { x: 30.0, y: 50.0 },
			..
		})]));
	}

	#[test]
	fn pinch_steps_multiply_to_the_scale_between_began_and_ended() {
		let script = pinch(Point::default(), 2.0, 4);
		let phases: Vec<_> = script
			.iter()
			.map(|(_, e)| match e {
				Event::Magnify { phase, .. } => *phase,
				other => panic!("not a magnify: {other:?}"),
			})
			.collect();
		assert_eq!(phases, [
			ScrollPhase::Began,
			ScrollPhase::Changed,
			ScrollPhase::Changed,
			ScrollPhase::Changed,
			ScrollPhase::Changed,
			ScrollPhase::Ended
		]);
		let total: f64 = script
			.iter()
			.map(|(_, e)| match e {
				Event::Magnify { delta, .. } => 1.0 + delta,
				_ => 1.0,
			})
			.product();
		assert!((total - 2.0).abs() < 1e-9, "{total}");
	}

	#[test]
	fn a_rightward_swipe_scrolls_back_by_most_of_the_width() {
		let script = swipe(Point::default(), SwipeDirection::Right, 1000.0);
		let dx: f64 = script
			.iter()
			.map(|(_, e)| match e {
				Event::Scroll { dx, dy: 0.0, precise: true, .. } => *dx,
				other => panic!("not a precise horizontal scroll: {other:?}"),
			})
			.sum();
		assert!((dx + 600.0).abs() < 1e-9, "{dx}");
		assert!(matches!(script.first(), Some((0, Event::Scroll { phase: ScrollPhase::Began, .. }))));
		assert!(matches!(script.last(), Some((1, Event::Scroll { phase: ScrollPhase::Ended, .. }))));
	}
}
