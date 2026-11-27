//! Hold Space in Carly's field (the pill's, a Carly block's) to dictate, as
//! in omp's composer.
//!
//! A tap types a space. Held [`HOLD`] ms, the press takes its space back and
//! omp's speech-to-text records on Carly's omp ([`Dictation`], with omp's
//! dictation model and `stt.*` settings; in-process only, not while her
//! voice is on), the microphone red meanwhile. What it hears fills the field
//! where the caret stood as it goes. Releasing Space stops the recording;
//! once omp has transcribed it, two words or more are sent as ↵ sends the
//! field (omp's Release submit trigger) and fewer wait in it. Another key,
//! the field losing the keys or the window going to the background stops it
//! without sending.

use stencil_carly::Dictation;
use stencil_kit::KeyHandled;
use stencil_ui::{Event, Key, NodeId, TimerId};

use super::Brain;
use crate::view::Tern;

/// How long Space stays down before the press is a hold (ms): past a typing
/// tap's release.
const HOLD: f64 = 300.0;

/// Space held in a Carly field and omp's capture ([`super::Carly`]'s).
#[derive(Default)]
pub(super) struct State {
	/// Space is down in a field.
	press:   Option<Press>,
	/// The capture omp runs, from its start until it ends.
	capture: Option<Capture>,
}

/// A Carly field: the pill's (`block` none) or Carly block `block`'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Field {
	input: NodeId,
	block: Option<u64>,
}

/// Space down in a field.
enum Press {
	/// Not yet a hold: the timer making it one.
	Armed(Field, TimerId),
	/// A hold: its auto-repeat types nothing until Space comes up.
	Held(Field),
}

/// A capture writing into its field.
struct Capture {
	field: Field,
	/// Where its transcript goes in the field's value, in chars.
	at:    usize,
	/// What it wrote there so far.
	shown: String,
	/// omp's phase: `starting`, `recording` or `transcribing`.
	phase: String,
	/// omp was asked to stop it.
	asked: bool,
	/// Its transcript is sent once omp ends it (Space came up).
	send:  bool,
}

/// Space and the keys around a hold, before Carly's field (`block`: a Carly
/// block's) handles them: a plain Space arms a hold, its auto-repeat is
/// swallowed, any other key ends the hold.
pub(super) fn key(app: &mut Tern, ev: &Event, block: Option<u64>) -> KeyHandled {
	let field = Field { input: ev.current, block };
	let m = ev.mods;
	let space = ev.key == Some(Key::Space) && !(m.shift || m.alt || m.primary || m.secondary);
	match app.carly.dictation.press {
		Some(Press::Armed(at, _) | Press::Held(at)) if space && at == field => KeyHandled::Handled,
		Some(_) => {
			cancel(app);
			KeyHandled::Continue
		},
		None => {
			if space && available(app) {
				let timer = app.ui.after(HOLD, move |app: &mut Tern| hold(app, field));
				app.carly.dictation.press = Some(Press::Armed(field, timer));
			}
			KeyHandled::Continue
		},
	}
}

/// Space came up in a Carly field: a tap stays a space, a hold's recording
/// stops to be sent.
pub(super) fn key_up(app: &mut Tern, ev: &Event) {
	if ev.key != Some(Key::Space) {
		return;
	}
	match app.carly.dictation.press.take() {
		Some(Press::Armed(_, timer)) => app.ui.cancel_timer(timer),
		Some(Press::Held(_)) => stop(app, true),
		None => {},
	}
}

/// Carly field `input` lost the keys: its hold stops without sending.
pub(super) fn blurred(app: &mut Tern, input: NodeId) {
	let d = &app.carly.dictation;
	let pressed = matches!(d.press, Some(Press::Armed(f, _) | Press::Held(f)) if f.input == input);
	if pressed || d.capture.as_ref().is_some_and(|c| c.field.input == input) {
		cancel(app);
	}
}

/// The window went to the background, where Space's release goes to another
/// app: a hold stops without sending.
pub fn window_blurred(app: &mut Tern) {
	cancel(app);
}

impl State {
	/// omp's phase of the capture writing into field `input`, for its
	/// microphone to show.
	pub(super) fn phase(&self, input: NodeId) -> Option<&str> {
		let capture = self.capture.as_ref()?;
		(capture.field.input == input).then_some(capture.phase.as_str())
	}
}

/// Applies the capture's news: its phase, its transcript so far, its end.
pub(super) fn apply(app: &mut Tern, news: Dictation) {
	match news {
		Dictation::Phase(phase) => {
			if let Some(capture) = &mut app.carly.dictation.capture {
				capture.phase = phase;
			}
		},
		Dictation::Heard(text) => write(app, &text),
		Dictation::Ended(text, error) => {
			write(app, &text);
			let Some(capture) = app.carly.dictation.capture.take() else {
				return;
			};
			if let Some(why) = error {
				app.carly.notice = Some(why);
			} else if capture.send
				&& text.split_whitespace().nth(1).is_some()
				&& app.ui.contains(capture.field.input)
			{
				match capture.field.block {
					Some(id) => super::block::submit(app, id),
					None => super::submit(app),
				}
			}
		},
	}
}

/// Whether a hold may dictate: Carly thinks in this process and neither her
/// voice nor another capture has the microphone.
fn available(app: &Tern) -> bool {
	app.carly.brain.as_ref().is_some_and(Brain::is_local)
		&& !app.carly.voice.on
		&& app.carly.dictation.capture.is_none()
}

/// The press lasted [`HOLD`]: it takes back the space it typed and starts
/// recording where the caret stands.
fn hold(app: &mut Tern, field: Field) {
	let d = &mut app.carly.dictation;
	if !matches!(d.press, Some(Press::Armed(f, _)) if f == field) {
		return;
	}
	d.press = Some(Press::Held(field));
	if !available(app) || app.ui.focused() != Some(field.input) {
		return;
	}
	let state = app.ui.node(field.input).input();
	let before = &state.value()[..state.caret()];
	let typed = state.caret() == state.anchor() && before.ends_with(' ');
	let mut at = before.chars().count();
	if typed {
		app.ui.select_input_range(field.input, at - 1, at);
		app.ui.insert_input_text(field.input, "");
		at -= 1;
	}
	app.carly.dictation.capture = Some(Capture {
		field,
		at,
		shown: String::new(),
		phase: String::from("starting"),
		asked: false,
		send: false,
	});
	#[cfg(desktop)]
	if let Some(agent) = app.carly.brain.as_mut().and_then(Brain::local) {
		agent.dictation_start();
	}
	super::poll(app);
	super::sync(app);
}

/// Ends the press and has omp stop the capture, without sending.
fn cancel(app: &mut Tern) {
	if let Some(Press::Armed(_, timer)) = app.carly.dictation.press.take() {
		app.ui.cancel_timer(timer);
	}
	stop(app, false);
}

/// Has omp stop the capture and transcribe it; `send` decides whether its
/// transcript is sent then (a later stop only takes sending back).
fn stop(app: &mut Tern, send: bool) {
	let Some(capture) = &mut app.carly.dictation.capture else {
		return;
	};
	let ask = !capture.asked;
	capture.send = send && ask;
	capture.asked = true;
	if !ask {
		return;
	}
	#[cfg(desktop)]
	if let Some(agent) = app.carly.brain.as_mut().and_then(Brain::local) {
		agent.dictation_stop();
	}
	super::poll(app);
}

/// Writes the capture's transcript `text` where it goes, over what it wrote
/// there before; when the user edited that, it goes on at the caret. A
/// transcript after a word gets a space ahead of it.
fn write(app: &mut Tern, text: &str) {
	let Tern { ui, carly, .. } = app;
	let Some(capture) = &mut carly.dictation.capture else {
		return;
	};
	let input = capture.field.input;
	if !ui.contains(input) {
		return;
	}
	let state = ui.node(input).input();
	let value = state.value();
	let mut kept = value.chars().skip(capture.at);
	let intact =
		value.chars().count() >= capture.at && capture.shown.chars().all(|c| kept.next() == Some(c));
	if !intact {
		capture.at = value[..state.caret()].chars().count();
		capture.shown.clear();
	}
	let after_word = capture
		.at
		.checked_sub(1)
		.and_then(|i| value.chars().nth(i))
		.is_some_and(|c| !c.is_whitespace());
	let text = text.trim();
	let next = if text.is_empty() || !after_word {
		text.to_owned()
	} else {
		format!(" {text}")
	};
	if next == capture.shown {
		return;
	}
	let end = capture.at + capture.shown.chars().count();
	ui.select_input_range(input, capture.at, end);
	ui.insert_input_text(input, &next);
	capture.shown = next;
}
