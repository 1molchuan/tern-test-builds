//! `screen …` world commands.
//!
//! They open a screen block, drive the focused one's modes and send its host
//! input directly (in display px), waiting for the frames that answer.
//! Headless runs share the synthetic test pattern, never the real screen.

use std::{fmt, str::FromStr, time::Duration};

use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_screen::{Buttons, Mods, keys::Code, proto::Request};
use stencil_window::grammar::{Arg, Grammar, OnOff};

use super::{Phase, ScreenView, Tern, focused, input::send, open};

/// Settle after a command (ms of app time).
const SETTLED_MS: f64 = 300.0;
/// Real time without a new frame after which the host has drawn what it
/// was sent.
const QUIET: Duration = Duration::from_millis(250);
/// Real time after which input the host drew nothing for counts as done.
const UNDRAWN: Duration = Duration::from_secs(2);

/// A `screen` world command: drives screen blocks.
#[derive(Clone, Debug, PartialEq, Grammar)]
pub enum Script {
	/// Opens a screen block beside the focused pane.
	///
	/// Settles once its first frame shows (or sharing failed).
	#[op("screen open")]
	Open,
	/// Shares the host's main display in the focused screen block.
	#[op("screen display main")]
	MainDisplay,
	/// Shares a display by its id in the focused screen block.
	#[op("screen display {id}")]
	Display(String),
	/// Scales the focused screen block's display to fit the block.
	#[op("screen fit")]
	Fit,
	/// Shows the focused screen block's display at its actual size.
	#[op("screen actual")]
	Actual,
	/// Turns sending input to the focused screen block's host on or off.
	#[op("screen control {on}")]
	Control(OnOff),
	/// Sends a primary click at a point of the focused screen block's display.
	///
	/// `x` and `y` are display px.
	#[op("screen click {x} {y}")]
	Click(f32, f32),
	/// Sends a key press and release to the focused screen block's host.
	#[op("screen key {key}")]
	Key(HidKey),
	/// Sends text to the focused screen block's host as an input method's
	/// commit.
	#[op("screen type {text}")]
	Type(String),
	/// Waits until the focused screen block's host has drawn the input sent
	/// last.
	#[op("screen wait")]
	Wait,
}

/// A key `screen key` sends: `a`–`z`, `0`–`9`, `enter`, `escape`,
/// `backspace`, `tab`, `space` or an arrow (`left`, `right`, `up`,
/// `down`), with its USB HID usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidKey {
	/// Its name.
	name:  String,
	/// Its USB HID usage.
	usage: u16,
}

impl FromStr for HidKey {
	type Err = String;

	fn from_str(name: &str) -> Result<Self, Self::Err> {
		hid(name)
			.map(|usage| Self { name: name.to_owned(), usage })
			.ok_or_else(|| tr!("widgets.screen_world.expected_screen_key").into_owned())
	}
}

impl fmt::Display for HidKey {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.name)
	}
}

impl Arg for HidKey {}

impl Script {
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
			.ok_or_else(|| {
				CommandError::Failed(tr!("widgets.screen_world.no_screen_block_has_focus").into_owned())
			})?;
		match self {
			Self::Open | Self::Wait => {},
			Self::MainDisplay => app.session.set_screen_display(id, None),
			Self::Display(display) => app.session.set_screen_display(id, Some(display.clone())),
			Self::Fit => app.session.set_screen_actual(id, false),
			Self::Actual => app.session.set_screen_actual(id, true),
			Self::Control(control) => {
				app.session.set_screen_control(id, control.on());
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
			Self::Key(key) => {
				let view = driven(app, id)?;
				let code = Code(key.usage);
				for down in [true, false] {
					send(view, Request::Key { code, down, mods: Mods::NONE });
				}
			},
			Self::Type(text) => send(driven(app, id)?, Request::Text(text.clone())),
		}
		if matches!(self, Self::MainDisplay | Self::Display(_) | Self::Fit | Self::Actual) {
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
			CommandError::Failed(
				tr!("widgets.screen_world.the_screen_block_isn_t_sharing_with_control").into_owned(),
			)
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
			"screen type hello",
			"screen type \"hello world\"",
			"screen wait",
		] {
			let script: Script = text.parse().expect(text);
			assert_eq!(script.to_string(), text);
		}
		let quoted = "screen type \"!\"".parse::<Script>();
		assert_eq!(quoted, Ok(Script::Type(String::from("!"))));
		assert!("screen key f13".parse::<Script>().is_err(), "only the keys it names");
	}
}
