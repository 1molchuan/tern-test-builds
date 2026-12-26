//! Hold Space in Carly's field (the pill's, a Carly block's) or in the
//! composer of one of Tern's agent chats to dictate, as in omp's composer.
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
//!
//! In a chat ([`hold_chat`], on [`crate::view::surface::hold`]'s word) the
//! same speech-to-text hears on the same terms, whatever agent the chat runs:
//! what it hears draws at the composer's caret as it goes and goes to the
//! program once, whole, as an `edit` of its draft when omp has transcribed
//! it. It is never sent: the draft is the user's to send. A failure is a
//! toast.

#[cfg(desktop)]
use std::time::Duration;
use std::{
	ops::Range,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
};

use stencil_kit::ToastLevel;
use stencil_ui::{Document, EventKind, Key, NodeId, TimerId, input::Preedit};
use tern_carly::Dictation;
use tern_surface::LocalDraft;
#[cfg(desktop)]
use web_time::Instant;

use super::Brain;
use crate::{
	session::Toast,
	view::{
		Tern,
		surface::{Dictating, hold::HOLD},
	},
};

/// Space held in a Carly field and omp's capture ([`super::Carly`]'s).
#[derive(Default)]
pub(super) struct State {
	/// Space is down in a field.
	press:   Option<Press>,
	/// The capture omp runs, from its start until it ends.
	capture: Option<Capture>,
	/// The pane whose chat the capture under way is for, in place of a field.
	chat:    Option<Chat>,
	/// Whether there is an omp to dictate with.
	omp:     Omp,
}

/// Whether this machine has an omp, as last looked up off the UI thread
/// ([`look`]). It counts as there until a lookup finds none: the first hold
/// then says why it fails, and later ones leave Space to the chat.
#[derive(Default)]
struct Omp {
	missing: Arc<AtomicBool>,
	/// When it was last looked up.
	#[cfg(desktop)]
	looked:  Option<Instant>,
}

/// How long a lookup of omp holds: one installed meanwhile is found after it.
#[cfg(desktop)]
const LOOK: Duration = Duration::from_secs(10);

/// Looks omp up again when the last lookup is old, for the next press.
#[cfg(desktop)]
fn look(app: &mut Tern) {
	let now = Instant::now();
	let Some(agent) = app.carly.brain.as_mut().and_then(Brain::local) else {
		return;
	};
	let omp = &mut app.carly.dictation.omp;
	if omp.looked.is_some_and(|at| now.duration_since(at) < LOOK) {
		return;
	}
	omp.looked = Some(now);
	let (launcher, missing) = (agent.launcher(), Arc::clone(&omp.missing));
	let looking = stencil_thread::Builder::new("tern-dictation-omp", stencil_thread::Qos::User)
		.spawn(move || missing.store(launcher().is_err(), Ordering::Relaxed));
	if let Err(error) = looking {
		tracing::warn!(%error, "cannot look for omp");
	}
}

/// A capture for a chat's composer.
struct Chat {
	/// The chat's pane.
	pane:  u64,
	/// omp's phase, as [`Capture::phase`].
	phase: String,
	/// What it heard so far.
	heard: String,
	/// omp was asked to stop it.
	asked: bool,
}

/// A Carly field: the pill's (`block` none) or Carly block `block`'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Field {
	input: NodeId,
	block: Option<u64>,
}

/// Action emitted when a Space hold reaches [`HOLD`] ms.
#[derive(Clone, Copy)]
struct Hold(Field);

/// A second Space keydown before release is autorepeat, not another tap.
struct SpaceDown;

pub(super) fn bind(doc: &mut Document, input: NodeId, block: Option<u64>) {
	let field = Field { input, block };
	doc.on_capture(input, EventKind::KeyDown, move |doc, ev| {
		let m = ev.mods;
		let space = ev.key == Some(Key::Space) && !(m.shift || m.alt || m.primary || m.secondary);
		if space && doc.state::<SpaceDown>(input).is_some() {
			ev.prevent();
			ev.stop();
			return;
		}
		if space {
			doc.set_state(input, SpaceDown);
		}
		crate::view::defer(doc, move |app| key_at(app, field, space));
	});
	doc.on(input, EventKind::KeyUp, move |doc, ev| {
		if ev.key == Some(Key::Space) {
			doc.take_state::<SpaceDown>(input);
			crate::view::defer(doc, move |app| key_up_at(app, field));
		}
	});
	doc.on(input, EventKind::FocusOut, move |doc, _| {
		doc.take_state::<SpaceDown>(input);
		crate::view::defer(doc, move |app| blurred(app, input));
	});
	doc.on_action::<Hold>(input, |doc, Hold(field)| {
		let field = *field;
		crate::view::defer(doc, move |app| hold(app, field));
		true
	});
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
/// block's) handles them: a plain Space arms a hold, any other key ends the
/// hold.
fn key_at(app: &mut Tern, field: Field, space: bool) {
	match app.carly.dictation.press {
		Some(Press::Armed(at, _) | Press::Held(at)) if space && at == field => {},
		Some(_) => cancel(app),
		None => {
			if space && available(app) && app.ui.state::<SpaceDown>(field.input).is_some() {
				let timer = app.ui.after_for(field.input, HOLD, move |doc| {
					doc.emit(field.input, Hold(field));
				});
				app.carly.dictation.press = Some(Press::Armed(field, timer));
			} else if space {
				app.ui.take_state::<SpaceDown>(field.input);
			}
		},
	}
}

/// Space came up in a Carly field: a tap stays a space, a hold's recording
/// stops to be sent.
fn key_up_at(app: &mut Tern, field: Field) {
	if !matches!(app.carly.dictation.press, Some(Press::Armed(at, _) | Press::Held(at)) if at == field)
	{
		return;
	}
	match app.carly.dictation.press.take() {
		Some(Press::Armed(field, timer)) => {
			app.ui.cancel_timer_for(field.input, timer);
		},
		Some(Press::Held(_)) => stop(app, true),
		None => {},
	}
}

/// Carly field `input` lost the keys: its hold stops without sending.
fn blurred(app: &mut Tern, input: NodeId) {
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

#[cfg(desktop)]
impl State {
	/// omp's phase of the capture for a chat's composer.
	pub(super) fn phase_of_chat(&self) -> Option<&str> {
		Some(self.chat.as_ref()?.phase.as_str())
	}
}

/// Applies the capture's news: its phase, its transcript so far, its end.
pub(super) fn apply(app: &mut Tern, news: Dictation) {
	if app.carly.dictation.chat.is_some() {
		return apply_chat(app, news);
	}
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

/// Whether Space held in a chat's composer dictates: a capture may start
/// ([`available`]) and there is an omp to hear it.
pub fn offered(app: &mut Tern) -> bool {
	#[cfg(desktop)]
	look(app);
	available(app) && !app.carly.dictation.omp.missing.load(Ordering::Relaxed)
}

/// Whether a hold may dictate: Carly thinks in this process and neither her
/// voice nor another capture has the microphone.
fn available(app: &Tern) -> bool {
	app.carly.brain.as_ref().is_some_and(Brain::is_local)
		&& !app.carly.voice.on
		&& app.carly.dictation.capture.is_none()
		&& app.carly.dictation.chat.is_none()
}

/// Space was held in the focused chat's composer: the press takes its space
/// back and omp records. Nothing while it cannot ([`available`]).
pub fn hold_chat(app: &mut Tern) {
	if !available(app) {
		return;
	}
	let Some(pane) = crate::view::composer::focused_grid(app) else {
		return;
	};
	let unspaced = edit_chat(app, pane, |draft| {
		let typed = draft.text[..draft.cursor].ends_with(' ');
		Some((draft.cursor - usize::from(typed)..draft.cursor, String::new()))
	});
	if !unspaced {
		return;
	}
	begin_chat(app, pane);
	#[cfg(desktop)]
	if let Some(agent) = app.carly.brain.as_mut().and_then(Brain::local) {
		agent.dictation_start();
	}
	super::poll(app);
}

/// The hold ended: omp stops recording and transcribes.
pub fn release_chat(app: &mut Tern) {
	let Some(chat) = &mut app.carly.dictation.chat else {
		return;
	};
	if std::mem::replace(&mut chat.asked, true) {
		return;
	}
	#[cfg(desktop)]
	if let Some(agent) = app.carly.brain.as_mut().and_then(Brain::local) {
		agent.dictation_stop();
	}
	super::poll(app);
}

/// Shows a capture starting for the chat in pane `pane`.
pub(super) fn begin_chat(app: &mut Tern, pane: u64) {
	app.carly.dictation.chat =
		Some(Chat { pane, phase: String::from("starting"), heard: String::new(), asked: false });
	show_chat(app);
}

/// Applies the news of a chat's capture.
fn apply_chat(app: &mut Tern, news: Dictation) {
	let Some(chat) = &mut app.carly.dictation.chat else {
		return;
	};
	match news {
		Dictation::Phase(phase) => chat.phase = phase,
		Dictation::Heard(text) => text.trim().clone_into(&mut chat.heard),
		Dictation::Ended(text, error) => {
			let pane = chat.pane;
			app.carly.dictation.chat = None;
			if let Some(views) = app.stage.surfaces_only_mut(pane) {
				views.dictate(None);
			}
			edit_chat(app, pane, |draft| {
				let before = draft.text[..draft.cursor].chars().next_back();
				let text = spaced(before, &text);
				(!text.is_empty()).then_some((draft.cursor..draft.cursor, text))
			});
			if let Some(why) = error {
				app.session.out.toast(Toast {
					level: ToastLevel::Warning,
					text:  why,
					sub:   String::new(),
					pane:  Some(pane),
				});
			}
			app.render();
			return;
		},
	}
	show_chat(app);
}

/// Draws the chat's capture at its composer's caret: what it heard, else
/// what it does.
fn show_chat(app: &mut Tern) {
	let Some(chat) = &app.carly.dictation.chat else {
		return;
	};
	let before = app
		.session
		.pane(chat.pane)
		.and_then(|p| p.term.as_ref())
		.and_then(|term| app.stage.surfaces(chat.pane)?.draft(&app.ui, term))
		.and_then(|draft| draft.text[..draft.cursor].chars().next_back());
	let shown = if chat.heard.is_empty() {
		let hint = if chat.phase == "transcribing" {
			stencil_i18n::tr!("files_carly.dictate.transcribing")
		} else {
			stencil_i18n::tr!("files_carly.dictate.listening")
		};
		Preedit { text: spaced(before, &hint), cursor: Some((0, 0)) }
	} else {
		let text = spaced(before, &chat.heard);
		let end = text.len();
		Preedit { text, cursor: Some((end, end)) }
	};
	let dictating = Dictating { phase: chat.phase.clone(), shown };
	if let Some(views) = app.stage.surfaces_only_mut(chat.pane) {
		views.dictate(Some(dictating));
	}
	app.render();
}

/// Edits the composer draft of the chat in pane `pane`: `edit` gives the
/// bytes to replace and with what, `None` to leave it. Whether the composer
/// takes edits.
fn edit_chat(
	app: &mut Tern,
	pane: u64,
	edit: impl FnOnce(&LocalDraft) -> Option<(Range<usize>, String)>,
) -> bool {
	let Tern { ui, session, stage, .. } = &mut *app;
	let Some(term) = session.pane_mut(pane).and_then(|p| p.term.as_mut()) else {
		return false;
	};
	let Some(views) = stage.surfaces_only_mut(pane) else {
		return false;
	};
	let Some(draft) = views.draft(ui, term) else {
		return false;
	};
	if let Some((range, with)) = edit(&draft)
		&& !(range.is_empty() && with.is_empty())
	{
		if !views.splice(ui, term, &draft, range, &with) {
			return false;
		}
		crate::view::composer::publish(app);
	}
	true
}

/// Transcript `text` as it goes after character `before`: one after a word
/// gets a space ahead of it.
fn spaced(before: Option<char>, text: &str) -> String {
	let text = text.trim();
	if !text.is_empty() && before.is_some_and(|c| !c.is_whitespace()) {
		format!(" {text}")
	} else {
		text.to_owned()
	}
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
	match app.carly.dictation.press.take() {
		Some(Press::Armed(field, timer)) => {
			app.ui.take_state::<SpaceDown>(field.input);
			app.ui.cancel_timer_for(field.input, timer);
		},
		Some(Press::Held(field)) => {
			app.ui.take_state::<SpaceDown>(field.input);
		},
		None => {},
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
	let before = capture.at.checked_sub(1).and_then(|i| value.chars().nth(i));
	let next = spaced(before, text);
	if next == capture.shown {
		return;
	}
	let end = capture.at + capture.shown.chars().count();
	ui.select_input_range(input, capture.at, end);
	ui.insert_input_text(input, &next);
	capture.shown = next;
}
