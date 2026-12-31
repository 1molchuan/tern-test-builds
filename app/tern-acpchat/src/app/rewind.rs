//! Going back in the conversation and branching off it.
//!
//! A rewind (Edit, Retry, the rewind page) goes on from an earlier point: in
//! a copy of the session cut there, else in a fresh session told what was
//! said until then. The session left stays open in the agent, and what it
//! held here is kept, so the rewind can be undone until the next prompt. A
//! branch opens the same earlier point in a pane of its own.

use stencil_acp::{
	acp,
	ext::{self, legacy},
};
use stencil_encoding::base64::{self, Engine as _};
use tern_sdk::{Key, SurfaceOptions, View, wire};

use super::{App, Ui, prompts::enqueue};
use crate::{
	Branch, BranchFrom, Draft, ForkRequest,
	composer::Attachment,
	model::{CardAction, Divider, Entry, Tone, Tool, Turn, TurnStatus},
	osc,
	transcript::{self, Log, Rewind, Transcript},
	view::{
		self,
		dock::{Delivery, Queued},
		rewind::{Bar, Target},
	},
};

/// What the session being opened is to the chat, for the line drawn once it
/// opened.
pub(super) enum Origin {
	/// The open one, gone back to an earlier point.
	Rewound(Box<Rewinding>),
	/// Another pane's, branched off.
	Branched,
	/// A new one, told what was said in this session of another pane.
	Told(acp::SessionId),
}

/// A rewind waiting for its session to open.
pub(super) struct Rewinding {
	/// How many entries stay.
	pub(super) keep: usize,
	/// How many prompts go.
	turns:           usize,
	/// The session gone back from.
	left:            Left,
	/// The prompt to send again there.
	again:           Option<Queued>,
	/// The prompt it put in the composer.
	edited:          Option<String>,
}

/// A session left behind, as it was.
struct Left {
	/// Its id.
	id:      acp::SessionId,
	/// Its modes.
	modes:   Option<acp::SessionModeState>,
	/// Its legacy models.
	legacy:  Option<legacy::Models>,
	/// Its settings, usage and title.
	session: transcript::Session,
}

/// What undoing the last rewind brings back.
pub(super) struct Undo {
	/// The session gone back from, still open in the agent.
	left:   Left,
	/// The transcript it had.
	kept:   Kept,
	/// The prompt the rewind put in the composer.
	edited: Option<String>,
	/// The user's commands its agent hasn't been told of.
	owed:   Vec<String>,
}

/// A transcript set aside by a rewind.
enum Kept {
	/// All of it.
	Whole(Transcript),
	/// What followed the first entries, which are still shown.
	Tail(usize, Transcript),
}

/// The rewind page.
pub(super) struct Walk {
	/// Which conversation the targets are in ([`Transcript::replaced`]).
	of:      u64,
	/// Where the chat can go back to, oldest first.
	targets: Vec<Target>,
	/// The picked one.
	at:      usize,
	/// The filter's text, while its field shows.
	filter:  Option<String>,
	/// The page's surface, once drawn.
	page:    Option<tern_sdk::Surface>,
	/// The page's nodes.
	main:    view::Main,
}

impl Walk {
	/// The picked place.
	pub(super) fn picked(&self) -> Target {
		self.targets[self.at]
	}

	/// Whether target `index` matches the filter.
	fn shows(&self, transcript: &Transcript, index: usize) -> bool {
		let Some(filter) = self.filter.as_deref().filter(|f| !f.is_empty()) else {
			return true;
		};
		let Some(prompt) = transcript.prompt_of(self.targets[index].entry) else {
			return false;
		};
		transcript
			.user_text(prompt)
			.is_some_and(|text| text.to_lowercase().contains(&filter.to_lowercase()))
	}

	/// Moves the pick to the next target in `forward`'s direction, only
	/// among prompts when `prompts`.
	fn step(&mut self, transcript: &Transcript, forward: bool, prompts: bool) {
		let fits = |&i: &usize| (!prompts || self.targets[i].prompt) && self.shows(transcript, i);
		let to = if forward {
			(self.at + 1..self.targets.len()).find(fits)
		} else {
			(0..self.at).rev().find(fits)
		};
		self.at = to.unwrap_or(self.at);
	}

	/// Draws the page over the chat, the pick in view; `false` once it is
	/// gone.
	pub(super) fn draw(
		&mut self,
		ui: &mut Ui,
		transcript: &Transcript,
		cx: &view::Context<'_>,
	) -> bool {
		let page = match self.page {
			Some(page) if ui.tern.is_open(page) => page,
			// Tern closed it.
			Some(_) => return false,
			None => {
				let options = SurfaceOptions::screen()
					.role("omp.rewind")
					.title(cx.name)
					.keep(false);
				match ui.tern.open(options) {
					Ok(page) => *self.page.insert(page),
					Err(err) => {
						tracing::warn!(%err, "opening the rewind page failed");
						return false;
					},
				}
			},
		};
		let shown = |i: &usize| self.shows(transcript, *i);
		let bar = Bar {
			at:     shown(&self.at).then(|| (0..self.at).filter(shown).count()),
			count:  (0..self.targets.len()).filter(shown).count(),
			filter: self.filter.as_deref(),
		};
		let bar = view::rewind::bar(&bar);
		let picked = self.picked();
		let main = view::rewind::main(&mut self.main, transcript, &self.targets, picked, cx);
		let drawn = ui
			.tern
			.render(page, View::new().main(main).dock(vec![bar]))
			.and_then(|()| {
				ui.tern
					.reveal(page, view::rewind::HERE, wire::RevealAt::Start)
			});
		if let Err(err) = drawn {
			tracing::warn!(%err, "drawing the rewind page failed");
		}
		true
	}
}

impl App {
	/// Call `id` as the transcript on screen has it, a subagent's or the
	/// chat's own.
	pub(super) fn shown_tool(&self, id: &str) -> Option<&Tool> {
		let child = self.screen.child.as_ref().and_then(|(call, _)| {
			let agent = self.transcript.observed().find(|a| a.tool.id == *call)?;
			match agent.log {
				Log::Local(log) => log.tool(id),
				Log::Native(_) => None,
			}
		});
		child
			.or_else(|| self.transcript.tool(id))
			.or_else(|| self.transcript.shell(id))
	}

	/// Asks the agent to run the stopped command of call `id` again: no agent
	/// takes a call back itself. The prompt waits for a turn under way.
	/// The user's own runs here again.
	pub(super) fn rerun(&mut self, ui: &mut Ui, id: &str) {
		if self.rerun_shell(id) {
			return;
		}
		let command = self
			.shown_tool(id)
			.and_then(|tool| view::tools::command(tool, &self.launch.cwd));
		let Some(command) = command else {
			return;
		};
		self.screen.child = None;
		enqueue(&mut self.prompts.queue, Queued {
			text:        stencil_i18n::tr!("app_rewind.run_again", command = command.trim()),
			attachments: Vec::new(),
			delivery:    Delivery::FollowUp,
			held:        false,
			own:         None,
		});
		self.drain_queue(ui);
	}

	/// Sends the prompt of user entry `entry` again from right before it,
	/// with the files that went with it.
	pub(super) fn retry(&mut self, entry: usize) {
		let Some(user) = self.transcript.user(entry) else {
			return;
		};
		let again = Queued {
			text:        user.text.clone(),
			attachments: user.sent.clone(),
			delivery:    Delivery::Interrupt,
			held:        false,
			own:         None,
		};
		self.go_back(entry, Some(again));
	}

	/// F5 and a failed turn's Retry: sends the last prompt again when its
	/// turn failed; whether it did.
	pub(super) fn retry_failed(&mut self) -> bool {
		let failed = self
			.transcript
			.items()
			.iter()
			.rposition(|item| matches!(item.entry, Entry::Turn(_)))
			.filter(|&index| {
				matches!(self.transcript.get(index), Some(Entry::Turn(turn)) if turn.status == TurnStatus::Error)
			});
		let Some(prompt) = failed.and_then(|index| self.transcript.prompt_of(index)) else {
			return false;
		};
		self.retry(prompt);
		true
	}

	/// Goes back to right before user entry `entry`, its prompt and files in
	/// the composer.
	pub(super) fn edit(&mut self, entry: usize) {
		let Some(user) = self.transcript.user(entry) else {
			return;
		};
		let (text, files) = (user.visible().to_owned(), user.sent.clone());
		if !self.go_back(entry, None) {
			return;
		}
		if let Some(Origin::Rewound(rewinding)) = &mut self.session.origin {
			rewinding.edited = Some(text.clone());
		}
		self.draft.composer.take_attachments();
		self.draft.composer.set("", None);
		self.draft.composer.restore(&text, files);
	}

	/// Goes on from the conversation's first `keep` entries, sending `again`
	/// there; `false` when the chat stays as it is.
	fn go_back(&mut self, keep: usize, again: Option<Queued>) -> bool {
		let busy = if self.prompts.turn.is_some() {
			Some(stencil_i18n::tr!("app_rewind.stop_the_turn_first"))
		} else if self.opening_session() {
			Some(stencil_i18n::tr!("app_rewind.wait_for_the_session"))
		} else {
			None
		};
		if let Some(busy) = busy {
			self.hint(busy);
			return false;
		}
		let Some(id) = self
			.session
			.id
			.clone()
			.filter(|_| self.agent.client.is_some())
		else {
			return false;
		};
		let rewinding = Box::new(Rewinding {
			keep,
			turns: self.transcript.prompts_from(keep),
			left: Left {
				id:      id.clone(),
				modes:   self.session.modes.clone(),
				legacy:  self.session.legacy.clone(),
				session: self.transcript.session.clone(),
			},
			again,
			edited: None,
		});
		match self.rewind_to(keep) {
			Rewind::Start => self.new_session(),
			Rewind::WithContext(keep) => self.new_session_with_prefix(keep),
			Rewind::At(fork) => self.fork_session(id, Some(&fork)),
		}
		self.session.origin = Some(Origin::Rewound(rewinding));
		true
	}

	/// How to get to where the conversation's first `keep` entries end.
	/// Prefer a copy the agent cuts right there: it keeps all the agent knew
	/// then. A whole-session fork would leak later turns into the edited
	/// conversation, so otherwise start fresh, the next prompt bringing what
	/// the chat knows of the earlier ones.
	pub(super) fn rewind_to(&self, keep: usize) -> Rewind {
		// The copy has to be shown, too.
		let forks = self.agent.can_fork() && self.agent.caps().is_some_and(|c| c.load_session);
		let own = self.launch.agent.launch.cut();
		let cut = own.or_else(|| self.agent.init.as_ref().and_then(ext::cut));
		self.transcript.rewind_point(keep, forks, cut)
	}

	/// The agent refused the cut copy a rewind asked for: a fresh session
	/// told the conversation until there takes its place; `false` when no
	/// rewind waits.
	pub(super) fn rewind_without_a_cut(&mut self) -> bool {
		let Some(Origin::Rewound(rewinding)) = self.session.origin.take() else {
			return false;
		};
		self.new_session_with_prefix(rewinding.keep);
		self.session.origin = Some(Origin::Rewound(rewinding));
		true
	}

	/// A fresh session opened for `rewinding`: the entries it keeps stay on
	/// screen.
	pub(super) fn rewound_afresh(&mut self, rewinding: Rewinding) {
		let title = rewinding.left.session.title.clone();
		let kept = if rewinding.keep == 0 || self.transcript.prompts_from(0) == rewinding.turns {
			Kept::Whole(self.transcript.start_over())
		} else {
			Kept::Tail(rewinding.keep, self.transcript.split(rewinding.keep))
		};
		self.transcript.session.usage = None;
		self.transcript.session.title = title;
		self.rewound(rewinding, kept);
	}

	/// The copy opened for `rewinding` replayed in place of `whole`.
	pub(super) fn rewound_in_a_copy(&mut self, rewinding: Rewinding, whole: Transcript) {
		self.rewound(rewinding, Kept::Whole(whole));
	}

	/// Draws the line a rewind leaves, keeps what undoes it and queues the
	/// prompt it sends again.
	fn rewound(&mut self, rewinding: Rewinding, kept: Kept) {
		self.drop_undo();
		let Rewinding { turns, left, again, edited, .. } = rewinding;
		self.took_over(left.id.clone());
		self.session.was.1 = true;
		// Sent again, the prompt settles the rewind at once.
		self
			.transcript
			.push(Entry::Divider(Divider::Rewound { turns, undo: again.is_none() }));
		let owed = self.shell_aside();
		self.session.undo = Some(Undo { left, kept, edited, owed });
		if let Some(again) = again {
			enqueue(&mut self.prompts.queue, again);
		}
	}

	/// The chat goes on in another session than `left`.
	fn took_over(&mut self, left: acp::SessionId) {
		/// As many as a window that was away may have missed.
		const KEPT: usize = 16;
		let was = &mut self.session.was.0;
		was.push(left);
		let over = was.len().saturating_sub(KEPT);
		was.drain(..over);
	}

	/// Whether `session` stays open for an undo.
	pub(super) fn undoes_to(&self, session: &acp::SessionId) -> bool {
		self
			.session
			.undo
			.as_ref()
			.is_some_and(|undo| undo.left.id == *session)
	}

	/// The rewind stands: the session it left closes.
	pub(super) fn drop_undo(&mut self) {
		if let Some(undo) = self.session.undo.take() {
			self.close_session(undo.left.id);
			self.transcript.forget_undo();
		}
	}

	/// Undoes the last rewind: back to the session it left, as it was.
	pub(super) fn undo_rewind(&mut self, ui: &mut Ui) {
		if self.prompts.turn.is_some() || self.opening_session() {
			return;
		}
		let Some(Undo { left, kept, edited, owed }) = self.session.undo.take() else {
			return;
		};
		self.stop_asides();
		self.forget_settings();
		self.restore_shell(owed);
		match kept {
			Kept::Whole(whole) => self.transcript.put_back(whole),
			Kept::Tail(keep, tail) => self.transcript.rejoin(keep, tail),
		}
		self.transcript.session = left.session;
		self.session.modes = left.modes;
		self.session.legacy = left.legacy;
		self.session.observer = None;
		self.screen.child = None;
		// The prompt the rewind put in the composer is back in its place.
		if edited.is_some_and(|text| text == self.draft.composer.text) {
			self.draft.composer.take_attachments();
			self.draft.composer.set("", None);
		}
		if let Some(copy) = self.session.id.replace(left.id) {
			self.took_over(copy.clone());
			self.close_session(copy);
		}
		self.report_session(ui);
		self.feed_panels();
		// A prompt may have waited for an option of the copy.
		self.drain_queue(ui);
	}

	/// Opens a copy of the chat in a pane of its own (`/fork`).
	pub(super) fn fork(&mut self) {
		self.branch(self.transcript.items().len(), None);
	}

	/// The menu's and the hover tools' Fork from here on entry `entry`: a
	/// prompt's copy ends before it, with the prompt to edit in its composer;
	/// an answer's ends after it.
	pub(super) fn fork_from(&mut self, entry: usize) {
		let Some(user) = self.transcript.user(entry) else {
			return self.branch(self.transcript.end_of(entry), None);
		};
		let draft = Draft::new(user.visible().to_owned(), &user.sent);
		self.branch(entry, Some(draft));
	}

	/// Opens the conversation's first `keep` entries in a pane of its own,
	/// with `draft` in its composer.
	fn branch(&mut self, keep: usize, draft: Option<Draft>) {
		let (Some(fork), Some(session)) = (&self.launch.fork, &self.session.id) else {
			let why = if self.launch.fork.is_some() {
				stencil_i18n::tr!("app_input.no_session_to_fork_yet")
			} else {
				stencil_i18n::tr!("app_input.forking_needs_a_tern_pane")
			};
			self.hint(why);
			return;
		};
		let whole = self.transcript.prompts_from(keep) == 0
			&& self.agent.can_fork()
			&& !self.transcript.awaits_context();
		let from = if whole {
			BranchFrom::Whole
		} else {
			match self.rewind_to(keep) {
				Rewind::Start => BranchFrom::Said(Vec::new()),
				Rewind::At(fork) => BranchFrom::Cut(fork),
				Rewind::WithContext(keep) => BranchFrom::Said(self.transcript.said_until(keep)),
			}
		};
		// The branch starts on it.
		self.keep_choice();
		let request = ForkRequest {
			session:  &session.0,
			add_dirs: &self.launch.add_dirs,
			branch:   Branch { from, draft },
		};
		if let Err(err) = fork(request) {
			self.transcript.notice(Tone::Error, err);
		}
	}

	/// Puts the draft a branch came with in the composer.
	pub(super) fn take_draft(&mut self, ui: &mut Ui) {
		let Some(draft) = self.launch.branch.draft.take() else {
			return;
		};
		let mut files = draft.files();
		for file in &mut files {
			file.upload_preview(|bytes, mime| {
				ui.tern
					.blob(bytes, Some(mime))
					.map_err(|err| tracing::warn!(%err, "could not preview an image"))
					.ok()
			});
		}
		self.draft.composer.restore(&draft.text, files);
	}

	/// A failed turn's button.
	pub(super) fn failed_turn(&mut self, ui: &mut Ui, action: CardAction, entry: u64) {
		let Some(index) = self.transcript.index_of(entry) else {
			return;
		};
		match action {
			CardAction::Retry => {
				if let Some(prompt) = self.transcript.prompt_of(index) {
					self.retry(prompt);
				}
			},
			CardAction::CopyError => {
				if let Some(Entry::Turn(turn)) = self.transcript.get(index)
					&& let Turn { error: Some(error), .. } = &**turn
				{
					ui.raw(&osc::copy(&error.message));
				}
			},
			CardAction::ChangeModel => self.open_model(),
			_ => {},
		}
	}

	/// Opens the rewind page on entry `entry`, else on the last prompt;
	/// nothing without a prompt to go back to.
	pub(super) fn open_rewind(&mut self, entry: Option<usize>) {
		if self.prompts.turn.is_some() {
			self.hint(stencil_i18n::tr!("app_rewind.stop_the_turn_first"));
			return;
		}
		if self.opening_session() {
			self.hint(stencil_i18n::tr!("app_rewind.wait_for_the_session"));
			return;
		}
		let targets = view::rewind::targets(&self.transcript);
		let picked = entry.and_then(|entry| targets.iter().rposition(|t| t.entry <= entry));
		let Some(at) = picked.or_else(|| targets.iter().rposition(|t| t.prompt)) else {
			return;
		};
		self.screen.walk = Some(Walk {
			of: self.transcript.replaced(),
			targets,
			at,
			filter: None,
			page: None,
			main: view::Main::page(),
		});
	}

	/// Closes the rewind page once another conversation took the place of the
	/// one it walks.
	pub(super) fn sync_rewind(&mut self, ui: &mut Ui) {
		let replaced = self.transcript.replaced();
		if self
			.screen
			.walk
			.as_ref()
			.is_some_and(|walk| walk.of != replaced)
		{
			self.close_rewind(ui);
			self.screen.dirty = true;
		}
	}

	/// Closes the rewind page.
	pub(super) fn close_rewind(&mut self, ui: &mut Ui) {
		if let Some(page) = self.screen.walk.take().and_then(|walk| walk.page) {
			if let Err(err) = ui.tern.close_surface(page, false) {
				tracing::warn!(%err, "closing the rewind page failed");
			}
			// The caret goes back to the composer.
			ui.focus = None;
		}
	}

	/// Moves the rewind page's pick to entry `entry`.
	pub(super) fn pick_rewind(&mut self, entry: usize) {
		if let Some(walk) = &mut self.screen.walk
			&& let Some(at) = walk.targets.iter().position(|t| t.entry == entry)
		{
			walk.at = at;
		}
	}

	/// Goes back to the rewind page's pick.
	pub(super) fn rewind_here(&mut self, ui: &mut Ui) {
		let picked = self
			.screen
			.walk
			.as_ref()
			.map(|walk| (walk.picked(), walk.shows(&self.transcript, walk.at)));
		let Some((target, true)) = picked else {
			return;
		};
		self.close_rewind(ui);
		if target.prompt {
			self.edit(target.entry);
		} else {
			self.go_back(target.keep, None);
		}
	}

	/// A key while the rewind page is open.
	pub(super) fn rewind_key(&mut self, ui: &mut Ui, key: &Key) {
		if key.is("enter") {
			return self.rewind_here(ui);
		}
		let Some(walk) = &mut self.screen.walk else {
			return;
		};
		if key.is("escape") || key.is("ctrl+c") {
			if walk.filter.take().is_none() {
				self.close_rewind(ui);
			}
			return;
		}
		let transcript = &self.transcript;
		match key.name.as_str() {
			"up" => walk.step(transcript, false, false),
			"down" => walk.step(transcript, true, false),
			"left" => walk.step(transcript, false, true),
			"right" => walk.step(transcript, true, true),
			_ => {
				let Some(filter) = &walk.filter else {
					if matches!(key.typed(), Some("f" | "/")) {
						walk.filter = Some(String::new());
					}
					return;
				};
				let Some(filter) = crate::search::edit_query(key, filter) else {
					return;
				};
				walk.filter = Some(filter);
				if !walk.shows(transcript, walk.at) {
					let last = walk.targets.len() - 1;
					let near = (0..=last)
						.filter(|&i| walk.targets[i].prompt && walk.shows(transcript, i))
						.min_by_key(|&i| i.abs_diff(walk.at));
					walk.at = near.unwrap_or(walk.at);
				}
			},
		}
	}
}

impl Draft {
	/// `text` and the files that went with it.
	fn new(text: String, files: &[Attachment]) -> Self {
		let mut draft = Self { text, ..Self::default() };
		for file in files {
			match file {
				Attachment::Image { data, mime, .. } => {
					draft
						.images
						.push((mime.clone(), base64::STANDARD.encode(data)));
				},
				Attachment::Media { path, .. } => draft.media.push(path.clone()),
				Attachment::Pasted(text) => draft.pastes.push(text.clone()),
			}
		}
		draft
	}

	/// Its files, for the composer; those gone since are left out.
	fn files(&self) -> Vec<Attachment> {
		let images = self.images.iter().filter_map(|(mime, data)| {
			let bytes = base64::decode_forgiving(data.as_bytes()).ok()?;
			Some(Attachment::new(bytes, mime.clone()))
		});
		images
			.chain(self.media.iter().filter_map(|path| Attachment::media(path)))
			.chain(self.pastes.iter().cloned().map(Attachment::Pasted))
			.collect()
	}
}
