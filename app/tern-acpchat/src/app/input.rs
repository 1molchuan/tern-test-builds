//! Tern's input: keys, handler messages, transcript cards and the dock,
//! and what overlays ask for, including the agent requests' sheets.

use std::{
	path::Path,
	time::{Duration, Instant},
};

use serde_json::Value;
use stencil_acp::{acp, catalog::Source, ext::cursor};
use tern_sdk::{Input, Key, wire};

use super::{
	App, INPUT_ID, Ui,
	commands::Ran,
	guard::To,
	params,
	requests::{Pending, Request, Sheet, Shown, Waiting},
	session::{By, Effort, place_of},
};
use crate::{
	Exit,
	composer::{Attachment, KeyResult, Preview},
	model::CardAction,
	msg::Msg,
	osc,
	overlay::{Effect, Outcome, Overlay},
	overlays::{
		ask::Ask, auth::Method, completion, help::Help, link::Link, permission::Permission, picker,
		plan::PlanSheet, plan_review::Proposal,
	},
	paste::PasteStep,
	prompt, store,
	transcript::now_ms,
	view::{
		self, Hidden,
		dock::{self, Delivery, Queued},
	},
};

/// How long a first Ctrl+C on an empty draft arms the exit, and a first Esc
/// on a draft its clearing.
const EXIT_ARM: Duration = Duration::from_millis(1500);

/// The thumbnails of named image files kept.
const PREVIEWS: usize = 32;

/// Mistral Vibe, whose questions take any text as an answer.
const VIBE: &str = "vibe";

/// The chat's own keys, after Claude Code's prompt, that an open overlay
/// or completion list did not take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shortcut {
	/// Esc: stops the turn, else clears the draft on a second press
	/// ([`escape`]).
	Escape,
	/// Alt+M: the next mode (`session/set_mode`, or the mode option's
	/// `session/set_config_option`).
	CycleMode,
	/// Alt+↑: the last queued prompt back into the composer.
	Unqueue,
	/// Ctrl+Enter: insert the draft into the running turn.
	Steer,
	/// Ctrl+Q: queue the draft, as Enter does.
	FollowUp,
	/// Ctrl+D on an empty draft: quits.
	Quit,
	/// Ctrl+R: searches the prompts sent before.
	SearchHistory,
	/// Alt+P: the model picker.
	PickModel,
	/// Shift+Tab or Alt+T: the thought level's next value
	/// (`session/set_config_option`).
	CycleThinking,
	/// Ctrl+O: every tool's output open, or back as it was.
	ExpandAll,
	/// Ctrl+P: the next of the models used last.
	NextModel,
	/// F5 or Alt+R: the failed turn's prompt again.
	Retry,
	/// Ctrl+T: shows or hides the thinking, as omp's.
	Thinking,
	/// Ctrl+Shift+O, as omp's, or Alt+Shift+O, where Tern takes that itself
	/// (PCs split the block with it): shows or hides the tool activity.
	Tools,
	/// Ctrl+G: the draft in the user's editor. Tern takes the key while the
	/// draft holds something and opens it in its own.
	EditOutside,
	/// Alt+Shift+L: copies the draft's line under the caret.
	CopyLine,
	/// Alt+Shift+C: copies the whole draft.
	CopyDraft,
	/// Alt+A: the subagents.
	Agents,
	/// Alt+Shift+T: folds or unfolds the to-do list.
	Todos,
	/// `?` on an empty draft: the shortcuts and commands.
	Help,
}

/// The shortcut `key` is; `empty`: the draft holds no text.
pub(super) fn shortcut(key: &Key, empty: bool) -> Option<Shortcut> {
	const KEYS: &[(&str, Shortcut)] = &[
		("escape", Shortcut::Escape),
		("alt+m", Shortcut::CycleMode),
		("alt+up", Shortcut::Unqueue),
		("ctrl+enter", Shortcut::Steer),
		("ctrl+q", Shortcut::FollowUp),
		("ctrl+r", Shortcut::SearchHistory),
		("alt+p", Shortcut::PickModel),
		("shift+tab", Shortcut::CycleThinking),
		("alt+t", Shortcut::CycleThinking),
		("ctrl+o", Shortcut::ExpandAll),
		("ctrl+p", Shortcut::NextModel),
		("f5", Shortcut::Retry),
		("alt+r", Shortcut::Retry),
		("ctrl+t", Shortcut::Thinking),
		("ctrl+shift+o", Shortcut::Tools),
		("alt+shift+o", Shortcut::Tools),
		("ctrl+g", Shortcut::EditOutside),
		("alt+shift+l", Shortcut::CopyLine),
		("alt+shift+c", Shortcut::CopyDraft),
		("alt+a", Shortcut::Agents),
		("alt+shift+t", Shortcut::Todos),
	];
	if let Some(&(_, shortcut)) = KEYS.iter().find(|(chord, _)| key.is(chord)) {
		return Some(shortcut);
	}
	if !empty {
		return None;
	}
	if key.is("ctrl+d") {
		Some(Shortcut::Quit)
	} else if key.typed() == Some("?") {
		Some(Shortcut::Help)
	} else {
		None
	}
}

/// What an Esc does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Escape {
	/// Stops the running turn (`session/cancel`).
	Stop,
	/// Arms a second Esc to clear the draft or rewind.
	Arm,
	/// Clears the draft (a second Esc soon after the first).
	Clear,
	/// Opens the selector for editing a past prompt.
	Rewind,
}

/// What an Esc does: stops a running `turn`, else on a `draft` clears it
/// when `armed` by an Esc just before, or arms it.
pub(super) const fn escape(turn: bool, draft: bool, armed: bool) -> Escape {
	match (turn, draft, armed) {
		(true, ..) => Escape::Stop,
		(false, true, true) => Escape::Clear,
		(false, _, false) => Escape::Arm,
		(false, false, true) => Escape::Rewind,
	}
}

/// The outcome a plan sheet's answer ([`cursor::PlanOutcome::to_result`],
/// `{outcome: {outcome, reason?}}`) carries, for the plan's card.
pub(super) fn plan_outcome(result: &Value) -> cursor::PlanOutcome {
	let outcome = result.get("outcome");
	match outcome
		.and_then(|o| o.get("outcome"))
		.and_then(Value::as_str)
	{
		Some("accepted") => cursor::PlanOutcome::Accepted,
		Some("rejected") => {
			let reason = outcome
				.and_then(|o| o.get("reason"))
				.and_then(Value::as_str)
				.map(str::to_owned);
			cursor::PlanOutcome::Rejected(reason)
		},
		_ => cursor::PlanOutcome::Cancelled,
	}
}

/// Hands Tern the image `bytes` of type `mime`; its blob id.
fn upload(ui: &mut Ui, bytes: Vec<u8>, mime: &str) -> Option<String> {
	ui.tern
		.blob(bytes, Some(mime))
		.map_err(|err| tracing::warn!(%err, "could not preview an image"))
		.ok()
}

impl App {
	/// One input from Tern.
	pub(super) fn input(&mut self, ui: &mut Ui, input: Input<Msg>) {
		match input {
			Input::Key(key) => {
				// What was composed comes as keys, once it is committed.
				self.draft.composing = false;
				self.key(ui, &key);
			},
			// The window annotates a draft containing mentions or a handoff
			// before submitting it. Keep the delivery chosen at the keyboard.
			Input::Msg(Msg::Dock(dock::Action::Send(text)), wire::Event::Send(event))
				if self.screen.child.is_none()
					&& event.raw.get("queue") == Some(&Value::Bool(true)) =>
			{
				self.send_text(ui, text, Delivery::FollowUp);
			},
			// A press that stands for an answer given outside the chat: on a
			// "needs you" card or a notification, or by another agent.
			Input::Msg(Msg::Overlay(key, action), event)
				if event.raw().get("elsewhere") == Some(&Value::Bool(true)) =>
			{
				if let Some(effect) = self.overlays.answer(&key, action) {
					self.effect(ui, effect);
				}
			},
			Input::Msg(msg, _) => self.msg(ui, msg),
			Input::Event(event) => self.tern_event(ui, &event),
			Input::Clipboard(bytes) if self.screen.git.is_some() => {
				for step in self.draft.paste.feed(&bytes) {
					match step {
						PasteStep::Write(bytes) => ui.raw(&bytes),
						PasteStep::Attach(_) => {},
						PasteStep::Text(text) => self.paste_git(&text),
					}
				}
			},
			// A message to a subagent takes text alone.
			Input::Clipboard(bytes) if self.screen.child.is_some() => {
				for step in self.draft.paste.feed(&bytes) {
					match step {
						PasteStep::Write(bytes) => ui.raw(&bytes),
						PasteStep::Attach(_) => {},
						PasteStep::Text(text) if self.overlays.paste(&text) => {},
						PasteStep::Text(text) if self.guard_paste(&text, To::Aside) => {},
						PasteStep::Text(text) => {
							if let Some(aside) = self.aside() {
								let at = aside.cursor;
								aside.splice(at, at, &text);
							}
						},
					}
				}
			},
			Input::Clipboard(bytes) => {
				for step in self.draft.paste.feed(&bytes) {
					match step {
						PasteStep::Write(bytes) => ui.raw(&bytes),
						PasteStep::Attach(attachment) => {
							self.draft.composer.paste_attachment(attachment);
							self.upload_previews(ui);
						},
						// A question's text field on top takes it, as it takes
						// typing.
						PasteStep::Text(text) if self.overlays.paste(&text) => {},
						PasteStep::Text(text) if self.draft.composer.attach_paths(&text) => {},
						// A secret in it is asked about before it gets there.
						PasteStep::Text(text) if self.guard_paste(&text, To::Draft) => {},
						PasteStep::Text(text) => {
							let at = self.draft.composer.cursor;
							self.draft.composer.paste(at, at, &text);
						},
					}
				}
			},
		}
		// The sessions picker closed with a page still loading.
		if !self.overlays.contains(picker::SESSIONS) {
			self.abandon(|p| matches!(p, Pending::Sessions));
		}
		self.show_waiting();
		self.sync_status(ui);
		self.sync_title(ui);
		self.sync_rewind(ui);
	}

	/// A key: Ctrl+C, the top overlay, completion, the chat's keys, then
	/// the composer.
	pub(super) fn key(&mut self, ui: &mut Ui, key: &Key) {
		if self.screen.walk.is_some() {
			return self.rewind_key(ui, key);
		}
		if self.screen.git.is_some() {
			return self.git_key(ui, key);
		}
		if key.is("ctrl+c") && self.screen.child.is_none() {
			return self.ctrl_c(ui);
		}
		match self.overlays.key_press(key) {
			Outcome::Taken(Some(effect)) => return self.effect(ui, effect),
			Outcome::Taken(None) => return,
			Outcome::Pass => {},
		}
		if let Some((call, _)) = &self.screen.child {
			if key.is("escape") {
				self.screen.child = None;
			} else if key.is("ctrl+o")
				&& let Some(log) = self.transcript.observed_mut(call)
			{
				log.expand_all();
			} else if let Some(shortcut @ (Shortcut::Thinking | Shortcut::Tools | Shortcut::Todos)) =
				shortcut(key, true)
			{
				self.shortcut(ui, shortcut, false);
			} else if let Some(aside) = self.aside() {
				if key.is("ctrl+c") {
					aside.set("", None);
				} else if aside.key(key) == KeyResult::Submit {
					self.send_aside();
				}
			}
			return;
		}
		if self
			.draft
			.completion
			.key_press(key, &mut self.draft.composer)
		{
			return;
		}
		// Vim's modes come before the chat's own keys.
		if let Some(copied) = self.draft.composer.vim_key(key) {
			if let Some(text) = copied {
				ui.raw(&osc::copy(&text));
			}
			return;
		}
		// Esc in the composer under a docked question gives the question the
		// keys back (its own Esc then answers it).
		if key.is("escape") && self.overlays.reclaim() {
			return;
		}
		// Only an Esc right after an Esc clears the draft.
		let armed = self
			.draft
			.escaped
			.take()
			.is_some_and(|at| at.elapsed() < EXIT_ARM);
		if let Some(shortcut) = shortcut(key, self.draft.composer.text.is_empty()) {
			return self.shortcut(ui, shortcut, armed);
		}
		if key.name == "paste"
			&& key
				.text
				.as_deref()
				.is_some_and(|s| self.draft.composer.attach_paths(s) || self.guard_paste(s, To::Draft))
		{
			return;
		}
		if self.draft.composer.key(key) == KeyResult::Submit {
			self.send_draft(ui, Delivery::FollowUp);
		}
	}

	/// Runs a chat shortcut; `armed`: an Esc came just before.
	fn shortcut(&mut self, ui: &mut Ui, shortcut: Shortcut, armed: bool) {
		match shortcut {
			// The user's own command first: it is what they started last.
			Shortcut::Escape if self.stop_shell() => {},
			Shortcut::Escape => {
				let draft = !self.draft.composer.text.is_empty();
				let opening = |p: &Pending| {
					matches!(
						p,
						Pending::New(..) | Pending::Load(_) | Pending::Resume(_) | Pending::Authenticate
					)
				};
				if self.prompts.turn.is_none() && !draft && self.requests.in_flight(opening) {
					self.abandon(opening);
					return;
				}
				if self.prompts.turn.is_none() && !draft && self.stop_asides() {
					return;
				}
				match escape(self.prompts.turn.is_some(), draft, armed) {
					Escape::Stop => self.cancel_turn(ui),
					Escape::Arm => {
						self.draft.escaped = Some(Instant::now());
						if draft {
							self.hint_for(
								stencil_i18n::tr!("app_input.press_esc_again_to_clear").into_owned(),
								EXIT_ARM,
							);
						}
					},
					// One undo step: Ctrl+Z brings it back.
					Escape::Clear => self.draft.composer.set("", None),
					Escape::Rewind => self.open_rewind(None),
				}
			},
			Shortcut::CycleMode => self.cycle_mode(),
			Shortcut::Unqueue => self.unqueue(),
			Shortcut::Steer => self.send_draft(ui, Delivery::Interrupt),
			Shortcut::FollowUp => self.send_draft(ui, Delivery::FollowUp),
			Shortcut::Quit => self.leave.exit = Some(Exit::Quit(0)),
			Shortcut::SearchHistory => {
				let picker =
					picker::Picker::prompts(self.draft.composer.history(), jiff::Timestamp::now());
				self.overlays.open(picker);
			},
			Shortcut::PickModel => self.open_model(),
			Shortcut::CycleThinking => self.cycle_effort(),
			Shortcut::ExpandAll => {
				self.transcript.expand_all();
			},
			Shortcut::NextModel => self.next_model(),
			Shortcut::Retry => {
				if !self.retry_failed() {
					self.hint(stencil_i18n::tr!("app_input.nothing_to_retry"));
				}
			},
			Shortcut::Thinking => {
				let hidden = !self.screen.hidden.thinking;
				self.hide(Hidden { thinking: hidden, ..self.screen.hidden });
				self.hint(if hidden {
					stencil_i18n::tr!("app_input.thinking_hidden")
				} else {
					stencil_i18n::tr!("app_input.thinking_shown")
				});
			},
			Shortcut::Tools => {
				let hidden = !self.screen.hidden.tools;
				self.hide(Hidden { tools: hidden, ..self.screen.hidden });
				self.hint(if hidden {
					stencil_i18n::tr!("app_input.tools_hidden")
				} else {
					stencil_i18n::tr!("app_input.tools_shown")
				});
			},
			Shortcut::EditOutside => self.draft.outside = true,
			Shortcut::CopyLine => self.copy_draft(ui, false),
			Shortcut::CopyDraft => self.copy_draft(ui, true),
			Shortcut::Agents => self.open_roster(),
			Shortcut::Todos => {
				let child = self.screen.child.as_ref().map(|(call, _)| call.as_str());
				view::tools::todo::toggle(&mut self.transcript, child);
			},
			Shortcut::Help => self.overlays.open(Help),
		}
	}

	/// Copies the draft, or its line under the caret.
	fn copy_draft(&mut self, ui: &mut Ui, whole: bool) {
		let composer = &self.draft.composer;
		let text = if whole {
			composer.text.as_str()
		} else {
			composer.line()
		};
		if text.is_empty() {
			self.hint(stencil_i18n::tr!("app_input.nothing_to_copy"));
			return;
		}
		ui.raw(&osc::copy(text));
		self.hint(stencil_i18n::tr!("app_input.copied"));
	}

	/// Hides `hidden` from the transcript, in the chats opened later too.
	pub(super) fn hide(&mut self, hidden: Hidden) {
		self.screen.hidden = hidden;
		let path = self.launch.state_dir.join(view::HIDDEN);
		let saved = store::update(&path, |saved: &mut Hidden| {
			*saved = hidden;
			true
		});
		if let Err(err) = saved {
			tracing::warn!(%err, "saving what the transcript hides failed");
		}
	}

	/// Ctrl+C: clears the draft, else stops the turn, else arms the exit
	/// (a second press within 1.5 s quits).
	fn ctrl_c(&mut self, ui: &mut Ui) {
		if !self.draft.composer.text.is_empty() {
			self.draft.composer.set("", None);
		} else if self.stop_shell() {
		} else if self.prompts.turn.is_some() {
			self.cancel_turn(ui);
		} else if self.stop_asides() {
			// Stopped; the next press arms the exit.
		} else if self.leave.armed.is_some_and(|at| at.elapsed() < EXIT_ARM) {
			self.leave.exit = Some(Exit::Quit(0));
		} else {
			self.leave.armed = Some(Instant::now());
			self.hint_for(
				stencil_i18n::tr!("app_input.press_ctrl_c_again_to_exit").into_owned(),
				EXIT_ARM,
			);
		}
	}

	/// A handler's message.
	fn msg(&mut self, ui: &mut Ui, msg: Msg) {
		match msg {
			Msg::Transcript(view::Action::Toggle { key, collapsed }) => {
				if let Some((call, _)) = &self.screen.child {
					if let Some(log) = self.transcript.observed_mut(call) {
						log.toggle(&key, collapsed);
					}
				} else {
					self.transcript.toggle(&key, collapsed);
				}
			},
			Msg::Transcript(view::Action::Copy(index)) => {
				if let Some(text) = self.transcript.user_text(index) {
					let bytes = osc::copy(text);
					ui.raw(&bytes);
				}
			},
			Msg::Transcript(view::Action::CopyReply(id)) => {
				if let Some(text) = self.transcript.reply_text(id) {
					ui.raw(&osc::copy(&text));
				}
			},
			Msg::Transcript(view::Action::Edit(index)) => self.edit(index),
			Msg::Transcript(view::Action::Retry(index)) => {
				if let Some(prompt) = self.transcript.prompt_of(index) {
					self.retry(prompt);
				}
			},
			Msg::Transcript(view::Action::Rewind(index)) => self.open_rewind(Some(index)),
			Msg::Transcript(view::Action::Fork(index)) => self.fork_from(index),
			Msg::Transcript(view::Action::UndoRewind) => self.undo_rewind(ui),
			Msg::Transcript(view::Action::CopyOutput(id)) => {
				let client = self.agent.client.as_ref();
				let terminal = |id: &str| {
					let t = client?.terminal(id)?;
					Some((t.output.to_owned(), t.exit, t.running))
				};
				let text = self
					.shown_tool(&id)
					.and_then(|tool| view::tools::output(tool, &terminal));
				if let Some(text) = text {
					ui.raw(&osc::copy(&text));
				}
			},
			Msg::Transcript(view::Action::Rerun(id)) => self.rerun(ui, &id),
			Msg::Transcript(view::Action::Card(action)) => self.card(action),
			Msg::Transcript(view::Action::Failed(action, id)) => self.failed_turn(ui, action, id),
			Msg::Transcript(view::Action::Pick(index)) => self.pick_rewind(index),
			Msg::Transcript(view::Action::RewindHere) => self.rewind_here(ui),
			Msg::Transcript(view::Action::CloseRewind) => self.close_rewind(ui),
			Msg::Transcript(view::Action::CopyAside(id)) => {
				if let Some(aside) = self.transcript.aside(id) {
					ui.raw(&osc::copy(aside.answer.trim()));
				}
			},
			Msg::Transcript(view::Action::StopAside(id)) => self.stop_aside(id),
			Msg::Transcript(view::Action::FoldAside(id, folded)) => {
				self
					.transcript
					.update_aside(id, |aside| aside.folded = folded);
			},
			Msg::Dock(action) => self.dock(ui, action),
			Msg::Git(action) => self.git_action(ui, action),
			Msg::Overlay(key, action) if key == completion::KEY => {
				self
					.draft
					.completion
					.action(&action, &mut self.draft.composer);
			},
			Msg::Overlay(key, action) => {
				if let Some(effect) = self.overlays.action(&key, action) {
					self.effect(ui, effect);
				}
			},
		}
	}

	/// A transcript card's button. Cards keep theirs, so one that starts the
	/// agent does nothing while it runs or installs.
	pub(super) fn card(&mut self, action: CardAction) {
		match action {
			CardAction::RetryInstall | CardAction::Restart
				if self.agent.client.is_some() || self.agent.install.is_some() => {},
			CardAction::RetryInstall => self.install_or_spawn(),
			CardAction::Restart => self.restart(),
			CardAction::Passthrough => self.leave.exit = Some(Exit::Passthrough),
			CardAction::SignIn => self.open_auth(),
			// A failed turn's own ([`App::failed_turn`]).
			CardAction::Retry | CardAction::CopyError | CardAction::ChangeModel => {},
		}
	}

	/// A dock node's action.
	fn dock(&mut self, ui: &mut Ui, action: dock::Action) {
		match action {
			dock::Action::Agents => self.open_roster(),
			dock::Action::Tape => self.open_tape(),
			dock::Action::NextJobs => self.transcript.next_jobs(),
			dock::Action::View(id) => self.view_child(&id),
			dock::Action::Task(id) => self.reveal(ui, &id),
			dock::Action::Tray(act, name) => self.tray_act(ui, act, &name),
			dock::Action::Back => self.screen.child = None,
			dock::Action::Move(cwd) => self.move_session(ui, cwd),
			dock::Action::HandOver(file) => self.hand_over(&file),
			dock::Action::Stop if self.stop_shell() => {},
			dock::Action::Stop => self.cancel_turn(ui),
			_ if self.screen.child.is_some() => match (action, self.aside()) {
				(dock::Action::Edit(edit), Some(aside)) => aside.edit_draft(&edit),
				(dock::Action::Undo, Some(aside)) => aside.undo(),
				(dock::Action::Send(text), Some(aside)) => {
					aside.set(text, None);
					self.send_aside();
				},
				(dock::Action::Submit, Some(_)) => self.send_aside(),
				_ => {},
			},
			dock::Action::Edit(edit) => {
				let empties = edit.from == 0 && edit.to == edit.len && edit.text.is_empty();
				if !(std::mem::take(&mut self.draft.returned) && empties) {
					self.draft.composer.edit_draft(&edit);
				}
			},
			dock::Action::Undo => self.draft.composer.undo(),
			dock::Action::Send(text)
				if tern_mentions::wake(&text).is_some() || tern_mentions::is_message(&text) =>
			{
				// A watched task resumed this session, or an agent it started has
				// something to say. It owns no part of the draft, even if the user
				// is composing another message, and stops no turn.
				self.dispatch(ui, Queued {
					text,
					attachments: Vec::new(),
					delivery: Delivery::FollowUp,
					held: false,
					own: None,
				});
			},
			dock::Action::Send(text) => self.send_text(ui, text, Delivery::Interrupt),
			dock::Action::Submit => self.send_draft(ui, Delivery::FollowUp),
			dock::Action::Model => self.open_model(),
			dock::Action::Effort => self.press_effort(),
			dock::Action::SetEffort(level) => self.pick_effort(&level),
			dock::Action::Mode => self.open_mode(),
			dock::Action::Context => self.open_context(),
			dock::Action::Usage => self.open_usage(),
			dock::Action::Session => self.open_info(),
			dock::Action::Config => {
				self.local(ui, "config", "");
			},
			dock::Action::Unqueue => self.unqueue(),
			dock::Action::Detach(i) => self.draft.composer.detach(i),
			dock::Action::Paste(id, text) => self.draft.composer.edit_paste(id, text),
			dock::Action::Redraw(id, value) => {
				if let Some((data, mime)) = dock::drawn(&value) {
					self.draft.composer.redraw(id, data, mime);
					self.upload_previews(ui);
				}
			},
			dock::Action::Unname(path) => {
				self.unname(&path);
			},
			dock::Action::Draw(path, value) => {
				if let Some((data, mime)) = dock::drawn(&value)
					&& self.unname(&path)
				{
					self
						.draft
						.composer
						.paste_attachment(Attachment::new(data, mime));
					self.upload_previews(ui);
				}
			},
		}
	}

	/// Uploads the thumbnails of images attached since.
	fn upload_previews(&mut self, ui: &mut Ui) {
		self
			.draft
			.composer
			.upload_previews(|bytes, mime| upload(ui, bytes, mime));
	}

	/// Expand only the original draft. History and delegation instructions
	/// are literal, including pasted-text labels. An external instruction
	/// leaves the user's draft and attachments in place.
	fn send_text(&mut self, ui: &mut Ui, text: String, delivery: Delivery) {
		if !text.is_empty() && text.trim().is_empty() && self.draft.composer.attachments().is_empty()
		{
			return;
		}
		let visible = tern_mentions::visible(&text);
		if visible == self.draft.composer.text || text == self.draft.composer.text {
			let suffix = &text[self.draft.composer.text.len()..];
			let mut whole = self.draft.composer.take();
			whole.push_str(suffix);
			self.submit(ui, &whole, delivery);
			// The window sent the draft with a note of its own, and empties it
			// there next: not one that came back.
			self.draft.returned = !suffix.is_empty() && !self.draft.composer.text.is_empty();
		} else if self.command(ui, &text, By::Flag) == Ran::Not {
			self.dispatch(ui, Queued {
				text,
				attachments: Vec::new(),
				delivery,
				held: false,
				own: None,
			});
		}
	}

	/// Takes image file `path` out of the draft's text; whether it named it.
	fn unname(&mut self, path: &Path) -> bool {
		// The draft may have changed since it was drawn.
		let named = prompt::named(&self.draft.composer.text, &self.launch.cwd);
		let Some((range, _)) = named.images.into_iter().find(|(_, p)| p == path) else {
			return false;
		};
		self.draft.composer.cut_out(range);
		true
	}

	/// Reads what the draft names, once per change: the files, folders and
	/// agents to mark, and the image files to show.
	pub(super) fn look_at_draft(&mut self, ui: &mut Ui) {
		let rev = self.draft.composer.rev;
		if self.draft.looked == Some(rev) {
			return;
		}
		self.draft.looked = Some(rev);
		let text = &self.draft.composer.text;
		let mut named = prompt::named(text, &self.launch.cwd);
		named.mentions.extend(tern_mentions::mentions(
			text,
			self
				.launch
				.agents
				.iter()
				.map(|a| a.id.as_str())
				.chain(["omp"]),
		));
		named.mentions.extend(self.secrets.marks(text));
		let takes_images = self
			.agent
			.caps()
			.is_none_or(|c| c.prompt_capabilities.image);
		self.draft.typed.clear();
		for (_, path) in named.images.iter().filter(|_| takes_images) {
			let known = self.draft.previews.iter().find(|(p, _)| p == path);
			let preview = known.map(|(_, preview)| preview.clone()).or_else(|| {
				let preview = Preview::of(path, |bytes, mime| upload(ui, bytes, mime))?;
				self
					.draft
					.previews
					.push_back((path.clone(), preview.clone()));
				if self.draft.previews.len() > PREVIEWS {
					self.draft.previews.pop_front();
				}
				Some(preview)
			});
			if let Some(preview) = preview {
				self.draft.typed.push((path.clone(), preview));
			}
		}
		self.draft.named = named;
	}

	/// A Tern event no handler took.
	fn tern_event(&mut self, ui: &mut Ui, event: &wire::Event) {
		if let wire::Event::Unknown(event) = event
			&& event.get("ev").and_then(Value::as_str) == Some("compose")
		{
			self.draft.composing = event.get("on") == Some(&Value::Bool(true));
			return;
		}
		// Its size and what Tern can show may have changed.
		if let Some(page) = &mut self.screen.git {
			return page.stale();
		}
		let wire::Event::Focus(focus) = event else {
			return;
		};
		if focus.id != INPUT_ID {
			return;
		}
		// A click on the composer's folded row under a docked question: the
		// composer opens with the keys, the question staying over it (the
		// render moves the caret).
		if self.overlays.lend() {
			return;
		}
		// A click in the composer asks for the keys back from an overlay.
		if !self.overlays.modal() {
			ui.focus = Some(INPUT_ID.to_owned());
			if let Err(err) = ui.tern.focus(ui.sf, Some(INPUT_ID)) {
				tracing::warn!(%err, "focusing the composer failed");
			}
		}
	}

	/// What an overlay asked for.
	pub(super) fn effect(&mut self, ui: &mut Ui, effect: Effect) {
		let blocked = self.requests.blocker().is_some();
		match effect {
			Effect::Permission { id, outcome } => {
				self.transcript.answered();
				self.requests.close_sheet(&id);
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
				}
			},
			Effect::Refuse { id, outcome, say } => {
				self.transcript.answered();
				self.requests.close_sheet(&id);
				let ends = self.ends_turn(&outcome);
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
				}
				let prompt = Queued {
					text:        say,
					attachments: Vec::new(),
					delivery:    Delivery::Interrupt,
					held:        false,
					own:         None,
				};
				self.say_after(ui, prompt, ends);
			},
			Effect::Plan(decision) => self.decide_plan(ui, *decision),
			Effect::Elicitation { id, response, asked } => {
				if let Some(asked) = asked {
					self.transcript.asked(asked, now_ms());
				}
				// A URL sheet's Continue keeps it open, waiting for the browser.
				let accepted = matches!(response.action, acp::ElicitationAction::Accept(_));
				self.transcript.answered();
				self.requests.elicited(&id, accepted);
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(params(&response)));
				}
			},
			Effect::PickModel => self.open_model(),
			Effect::PickMode => self.open_mode(),
			Effect::PickSetting(id) => self.pick_setting(&id),
			Effect::EditSettings(path) => {
				if let Some(open) = self.launch.open_file.clone() {
					self.open_path(open, path, "app_commands.no_settings_file");
				}
			},
			Effect::UpdateAgent => self.update_agent(),
			Effect::Restart => self.restart_command(),
			Effect::RenameSession { id, title } => self.rename_session(id, title),
			Effect::MarkSession { id, change } => self.mark_session(&id, change),
			Effect::DeleteSession(id) => {
				let request = acp::DeleteSessionRequest::new(id.clone());
				self.request(acp::AGENT_METHOD_NAMES.session_delete, &request, Pending::Delete(id));
			},
			Effect::Logout => {
				self.request(
					acp::AGENT_METHOD_NAMES.logout,
					&acp::LogoutRequest::new(),
					Pending::Logout,
				);
			},
			Effect::ViewChild(id) => self.view_child(&id),
			Effect::Authenticate(Method::Agent(id)) => {
				self.request(
					acp::AGENT_METHOD_NAMES.authenticate,
					&acp::AuthenticateRequest::new(id),
					Pending::Authenticate,
				);
			},
			Effect::Authenticate(Method::ApiKey { id, prompt, key }) => {
				// The key goes on the wire only; nothing keeps or logs it.
				let body = prompt.params(&id, &key);
				if let Some(client) = &self.agent.client {
					let request = Request {
						what:   Pending::Authenticate,
						method: acp::AGENT_METHOD_NAMES.authenticate,
						params: Value::Null,
					};
					self.requests.issue_secret(client, request, &body);
				}
			},
			Effect::Authenticate(method) => self.sign_in.login = Some(method),
			Effect::NotSignedIn => {
				self.abandon(|p| matches!(p, Pending::Authenticate));
				self.sign_in.signed_out = true;
				if let Some(prompt) = self.sign_in.resend.take() {
					let composer = &mut self.draft.composer;
					let first = super::prompts::ahead(&self.prompts.queue) == 0;
					if first && composer.text.is_empty() && composer.attachments().is_empty() {
						composer.restore(&prompt.text, prompt.attachments);
					} else {
						// Another message is being written or waits: this one goes
						// first.
						self.prompts.queue.insert(0, prompt);
					}
				}
				self.cannot_start(
					stencil_i18n::tr!("app_input.not_signed_in").into_owned(),
					None,
					stencil_i18n::tr!(
						"app_input.needs_you_to_sign_in_before_it_can_answer",
						agent = self.name()
					),
					vec![CardAction::SignIn],
				);
			},
			Effect::SetConfig { id, value } => self.set_config(id, value, By::User),
			Effect::SetMode(mode) => self.set_mode(mode),
			Effect::SetBypass => self.enable_bypass(),
			Effect::Judge(model) => self.set_judge(model),
			Effect::Load { id, cwd, add_dirs, title } => {
				if self.prompts.turn.is_some() {
					self.hint(
						stencil_i18n::tr!("app_input.stop_the_turn_esc_before_opening_another_session")
							.into_owned(),
					);
				} else {
					let place =
						place_of(&self.launch.cwd, &self.launch.add_dirs, cwd.as_deref(), &add_dirs);
					self.reopen_in(id, place, title);
				}
			},
			Effect::MoreSessions(cursor) => {
				self.fetch_sessions((!cursor.is_empty()).then_some(cursor));
			},
			Effect::SessionScope(scope) => self.rescope(scope),
			Effect::StopSubagent(id) => self.stop_subagent(id),
			Effect::DismissSubagent(call) => self.transcript.dismiss_subagent(&call),
			Effect::ExportLog => self.export_log(),
			Effect::Draft(text) => self.draft.composer.set(text, None),
			Effect::Reference => self.open_reference(""),
			Effect::Secret(answer) => self.secret_answered(answer),
			Effect::Copy(text) => {
				ui.raw(&osc::copy(&text));
				self.hint(stencil_i18n::tr!("app_input.copied").into_owned());
			},
			Effect::NewSession => self.new_session(),
			Effect::Switch(target) => self.leave.exit = Some(Exit::Switch(target)),
			Effect::RefreshUsage => {
				self.refresh_quota();
				self.feed_panels();
			},
			Effect::Ask(report) => self.ask_report(report),
			Effect::Reveal(id) => self.reveal(ui, &id),
			Effect::StopJob(id) => self.stop_job(&id),
			Effect::RemoveDir(dir) => self.remove_dir(ui, &dir),
			Effect::DeleteOpen => self.delete_open(),
			Effect::Open(overlay) => self.overlays.open(overlay),
			Effect::Respond { id, result } => {
				if let Some(Sheet::Plan { tool_call }) = self.requests.take_sheet(&id) {
					self
						.transcript
						.cursor_plan_outcome(&tool_call, &plan_outcome(&result), now_ms());
				}
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(result));
				}
			},
			Effect::SwitchModel { model, effort } => {
				if !self.tune_subagent(&model) {
					let effort = effort.map(|level| Effort { level, by: By::User });
					self.switch_model(model, effort, By::User);
				}
			},
		}
		if blocked && self.requests.blocker().is_none() {
			self.transcript.unblocked(now_ms());
		}
	}

	/// Whether the user is writing in the composer on screen: it holds what is
	/// still to be sent, or will once that is composed.
	fn writing(&self) -> bool {
		let composer = match &self.screen.child {
			None => Some(&self.draft.composer),
			Some((call, _)) => {
				let aside = self.screen.subagents.aside.as_ref();
				aside.filter(|(of, _)| of == call).map(|(_, draft)| draft)
			},
		};
		self.draft.composing
			|| composer.is_some_and(|c| !c.text.trim().is_empty() || !c.attachments().is_empty())
	}

	/// Opens the next agent request's sheet when none shows, and settles
	/// whether what the agent raised or the composer has the keys.
	pub(super) fn show_waiting(&mut self) {
		if let Some(next) = self.requests.next_waiting(&self.overlays) {
			self.show(next);
		}
		self.overlays.settle(self.writing());
	}

	/// Opens the sheet of agent request `next`.
	fn show(&mut self, next: Waiting) {
		self.screen.dirty = true;
		let (sheet, scope) = (next.sheet(), next.scope());
		let question = |msg: String| (osc::Kind::Question, msg);
		let (id, key, blocker, auto_allow) = match next {
			Waiting::Permission(id, request) => {
				let tool = &request.tool_call.tool_call_id.0;
				let title = self
					.transcript
					.tool_title(tool)
					.map(str::to_owned)
					.or_else(|| request.tool_call.fields.title.clone())
					.unwrap_or_else(|| stencil_i18n::tr!("app_input.permission").into_owned());
				let known = self.transcript.tool(tool);
				if let Some(proposal) = Proposal::of(&id, &request, known) {
					let (key, title) = self.open_plan(proposal);
					(id, key, question(title), None)
				} else {
					let allow = self.allow_once(&request);
					let call = &request.tool_call;
					let asker =
						self.asker(&request.session_id.0, Some(&call.tool_call_id.0), call.meta.as_ref());
					let sheet = Permission::new(id.clone(), *request, known).asked_by(asker);
					let key = sheet.key().to_owned();
					self.overlays.raise(sheet);
					(id, key, (osc::Kind::Permission, title), allow)
				}
			},
			Waiting::Ask(id, message, form) => {
				// The agent's own call in the conversation shows the answers.
				let drawn = match &form.scope {
					acp::ElicitationScope::Session(scope) => scope
						.tool_call_id
						.as_ref()
						.and_then(|call| self.transcript.tool(&call.0))
						.is_some_and(|tool| tool.name == "ask"),
					_ => false,
				};
				let asker = match &form.scope {
					acp::ElicitationScope::Session(scope) => self.asker(&scope.session_id.0, None, None),
					_ => None,
				};
				let mut sheet = Ask::new(id.clone(), message, &form)
					.recorded(!drawn)
					.asked_by(asker);
				if self.launch.agent.id == VIBE && self.launch.agent.source == Source::BuiltIn {
					sheet = sheet.taking_any_text();
				}
				let blocker = question(sheet.title().to_owned());
				let key = sheet.key().to_owned();
				self.overlays.raise(sheet);
				(id, key, blocker, None)
			},
			Waiting::Link(id, message, url) => {
				let key = Link::key_for(&url.elicitation_id.0);
				let blocker = (osc::Kind::Auth, message.clone());
				let sheet = Link::new(self.name(), id.clone(), message, *url);
				self.overlays.raise(sheet);
				(id, key, blocker, None)
			},
			Waiting::CursorAsk(id, asked) => {
				let msg = asked
					.title
					.clone()
					.or_else(|| asked.questions.first().map(|q| q.prompt.clone()))
					.unwrap_or_else(|| stencil_i18n::tr!("app_input.question").into_owned());
				let sheet = Ask::cursor(id.clone(), *asked);
				let key = sheet.key().to_owned();
				self.overlays.raise(sheet);
				(id, key, question(msg), None)
			},
			Waiting::CursorPlan(id, plan) => {
				let msg = plan
					.name
					.clone()
					.unwrap_or_else(|| stencil_i18n::tr!("app_input.plan").into_owned());
				let sheet = PlanSheet::new(self.name(), id.clone(), *plan);
				self.overlays.raise(sheet);
				(id, PlanSheet::KEY.to_owned(), question(msg), None)
			},
		};
		self
			.requests
			.show(Shown { id, key, sheet, scope, blocker, auto_allow });
	}
}
