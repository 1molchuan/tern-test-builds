//! `screen …` world commands: open a screen block, drive the focused one's
//! modes and send its host input directly (in display px), waiting for the
//! frames that answer.

use std::{fmt, time::Duration};

use stencil_screen::{Buttons, Mods, keys::Code, proto::Request};
use stencil_window::{CommandError, Settle};

use super::{Phase, ScreenView, Tern, focused, input::send, open};

/// Settle after a command (ms of app time).
const SETTLED_MS: f64 = 300.0;
/// Real time without a new frame after which the host has drawn what it
/// was sent.
const QUIET: Duration = Duration::from_millis(250);
/// Real time after which input the host drew nothing for counts as done.
const UNDRAWN: Duration = Duration::from_secs(2);

/// A `screen` world command.
#[derive(Clone, Debug, PartialEq)]
pub enum Script {
	/// `screen open`: a screen block beside the focused pane, once its
	/// first frame shows (or sharing failed).
	Open,
	/// `screen display ID`: share display `ID` (`main`: the host's main one).
	Display(Option<String>),
	/// `screen fit|actual`.
	Actual(bool),
	/// `screen control on|off`.
	Control(bool),
	/// `screen click X Y`: a primary click at display px (`X`, `Y`).
	Click(f32, f32),
	/// `screen key NAME`: press and release a key (`a`–`z`, `0`–`9`,
	/// `enter`, `escape`, `backspace`, `tab`, `space`, arrows).
	Key(String),
	/// `screen type "TEXT"`: type `TEXT` as text (an input method's commit).
	Type(String),
	/// `screen wait`: until the host has drawn the input sent last.
	Wait,
}

/// The usage line.
const USAGE: &str = "screen takes open, display ID|main, fit, actual, control on|off, click X Y, \
                     key NAME, type \"TEXT\" or wait";

impl Script {
	/// Parses the words after `screen`.
	///
	/// # Errors
	///
	/// A missing or unknown verb, or arguments that don't parse.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let rest = || words[1..].join(" ").trim_matches('"').to_owned();
		match words.first().copied() {
			Some("open") => Ok(Self::Open),
			Some("display") => match words.get(1).copied() {
				Some("main") => Ok(Self::Display(None)),
				Some(id) => Ok(Self::Display(Some(id.trim_matches('"').to_owned()))),
				None => Err(String::from("screen display takes a display id or main")),
			},
			Some("fit") => Ok(Self::Actual(false)),
			Some("actual") => Ok(Self::Actual(true)),
			Some("control") => match words.get(1).copied() {
				Some("on") => Ok(Self::Control(true)),
				Some("off") => Ok(Self::Control(false)),
				_ => Err(String::from("screen control takes on or off")),
			},
			Some("click") => {
				let at = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok());
				match (at(1), at(2)) {
					(Some(x), Some(y)) => Ok(Self::Click(x, y)),
					_ => Err(String::from("screen click takes X Y (display px)")),
				}
			},
			Some("key") => match words.get(1) {
				Some(name) if hid(name).is_some() => Ok(Self::Key((*name).to_owned())),
				_ => Err(String::from(
					"screen key takes a-z, 0-9, enter, escape, backspace, tab, space, left, right, up \
					 or down",
				)),
			},
			Some("type") => Ok(Self::Type(rest())),
			Some("wait") => Ok(Self::Wait),
			_ => Err(String::from(USAGE)),
		}
	}

	/// Runs it on the focused screen block (`open`: a new one).
	///
	/// # Errors
	///
	/// When no screen block has focus (all but `open`).
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		if *self == Self::Open {
			open(app);
			return Ok(Settle::Until { done: started, then: SETTLED_MS });
		}
		let id = app
			.session
			.focus_id()
			.filter(|_| focused(app))
			.ok_or_else(|| CommandError::Failed(String::from("no screen block has focus")))?;
		match self {
			Self::Open | Self::Wait => {},
			Self::Display(display) => app.session.set_screen_display(id, display.clone()),
			Self::Actual(actual) => app.session.set_screen_actual(id, *actual),
			Self::Control(control) => {
				app.session.set_screen_control(id, *control);
				app.render();
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Click(x, y) => {
				let view = driven(app, id)?;
				let (x, y) = (*x, *y);
				let left = stencil_screen::Button::Left.bit();
				for buttons in [Buttons(0), left, Buttons(0)] {
					send(view, Request::Pointer { x, y, buttons, mods: Mods::NONE });
				}
			},
			Self::Key(name) => {
				let view = driven(app, id)?;
				let code = Code(hid(name).unwrap_or_default());
				for down in [true, false] {
					send(view, Request::Key { code, down, mods: Mods::NONE });
				}
			},
			Self::Type(text) => send(driven(app, id)?, Request::Text(text.clone())),
		}
		if matches!(self, Self::Display(_) | Self::Actual(_)) {
			// The host starts over: wait for its next frame.
			if let Some(view) = app.stage.screen_mut(id) {
				view.held.sent = Some(web_time::Instant::now());
			}
		}
		app.render();
		Ok(Settle::Until { done: drawn, then: SETTLED_MS })
	}
}

/// Screen block `id`'s view while it shares with control on.
fn driven(app: &mut Tern, id: u64) -> Result<&mut ScreenView, CommandError> {
	let control = super::block_of(app, id).control;
	app.stage
		.screen_mut(id)
		.filter(|v| v.live(control))
		.ok_or_else(|| {
			CommandError::Failed(String::from("the screen block isn't sharing with control"))
		})
}

/// The USB HID usage of key `name`.
fn hid(name: &str) -> Option<u16> {
	if let &[b] = name.as_bytes() {
		return match b {
			b'a'..=b'z' => Some(0x04 + u16::from(b - b'a')),
			b'1'..=b'9' => Some(0x1e + u16::from(b - b'1')),
			b'0' => Some(0x27),
			_ => None,
		};
	}
	Some(match name {
		"enter" => 0x28,
		"escape" => 0x29,
		"backspace" => 0x2a,
		"tab" => 0x2b,
		"space" => 0x2c,
		"right" => 0x4f,
		"left" => 0x50,
		"down" => 0x51,
		"up" => 0x52,
		_ => return None,
	})
}

/// The focused screen block's view.
fn view_of(app: &Tern) -> Option<&ScreenView> {
	app.stage.screen(app.session.focus_id()?)
}

/// Whether the focused screen block shows its first frame, settled, or
/// failed.
fn started(app: &Tern) -> bool {
	view_of(app).is_some_and(|v| {
		matches!(v.phase, Phase::Failed(_))
			|| (v.frames > 0 && v.shown_at.is_some_and(|t| t.elapsed() >= QUIET))
	})
}

/// Whether the focused screen block's host has drawn what it was sent last:
/// a frame came after it and none since for [`QUIET`] (or it drew nothing
/// for [`UNDRAWN`]).
fn drawn(app: &Tern) -> bool {
	view_of(app).is_some_and(|v| {
		let Some(sent) = v.held.sent else {
			return started(app);
		};
		let after = v.shown_at.is_some_and(|t| t > sent && t.elapsed() >= QUIET);
		after || sent.elapsed() >= UNDRAWN || matches!(v.phase, Phase::Failed(_))
	})
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Open => write!(f, "screen open"),
			Self::Display(None) => write!(f, "screen display main"),
			Self::Display(Some(id)) => write!(f, "screen display {id}"),
			Self::Actual(false) => write!(f, "screen fit"),
			Self::Actual(true) => write!(f, "screen actual"),
			Self::Control(on) => write!(f, "screen control {}", if *on { "on" } else { "off" }),
			Self::Click(x, y) => write!(f, "screen click {x} {y}"),
			Self::Key(name) => write!(f, "screen key {name}"),
			Self::Type(text) => write!(f, "screen type {text:?}"),
			Self::Wait => write!(f, "screen wait"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Script;

	#[test]
	fn world_commands_print_back_as_they_parse() {
		for text in [
			"screen open",
			"screen display main",
			"screen display synthetic",
			"screen fit",
			"screen actual",
			"screen control off",
			"screen click 120 64.5",
			"screen key enter",
			"screen type \"hello\"",
			"screen wait",
		] {
			let words: Vec<&str> = text.split(' ').skip(1).collect();
			let script = Script::parse(&words).expect(text);
			assert_eq!(script.to_string(), text);
		}
		assert!(Script::parse(&["key", "f13"]).is_err(), "only the keys it names");
	}
}
