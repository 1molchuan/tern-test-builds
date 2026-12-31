//! The user's prompts: where a submission goes (a prompt, a steer, the
//! queue, or the queue after interrupting the turn), the turn it starts,
//! cancelling it, and the program status the turns report.

use std::time::Instant;

use serde_json::Value;
use stencil_acp::{
	acp,
	ext::{self, SteerOutcome},
};

use super::{
	ADVICE_STAY, App, Status, Turn, Ui,
	commands::Ran,
	requests::{Cancel, Pending},
	session::By,
	shell,
	sign_in::auth_need,
};
use crate::{
	activity::{self, Doing},
	agy,
	composer::Attachment,
	model::{self, Entry, Tone, User},
	osc,
	overlay::Effect,
	overlays::auth,
	prompt,
	reference::{self, Here},
	transcript::{Carry, End, now_ms},
	view::{
		self,
		dock::{Delivery, Queued},
	},
};

/// A steer the agent hasn't answered yet.
pub(super) struct Steer {
	/// Its text and images, queued as they are when it is refused.
	pub(super) prompt: Queued,
	/// The images the agent got, for its user card.
	pub(super) images: Vec<Option<String>>,
	pub(super) media:  Vec<model::Attachment>,
	/// The long pastes in its text.
	pub(super) pastes: Vec<String>,
	/// What was sent, for a later rewind once the agent takes it.
	pub(super) sent:   Vec<acp::ContentBlock>,
	/// How many prompts ahead of the follow-ups were queued before it.
	pub(super) before: usize,
}

impl Steer {
	/// The refused steer back in `queue`, behind the prompts submitted
	/// before it and ahead of those submitted while it was out and of the
	/// follow-ups.
	pub(super) fn requeue(self, queue: &mut Vec<Queued>) {
		let at = self.before.min(ahead(queue));
		queue.insert(at, self.prompt);
	}
}

/// How many queued prompts go before the follow-ups.
pub(super) fn ahead(queue: &[Queued]) -> usize {
	queue.partition_point(|q| q.delivery == Delivery::Interrupt)
}

/// Queues `prompt`: a follow-up last, any other behind the prompts already
/// waiting and ahead of the follow-ups.
pub(super) fn enqueue(queue: &mut Vec<Queued>, prompt: Queued) {
	let at = match prompt.delivery {
		Delivery::Interrupt => ahead(queue),
		Delivery::FollowUp => queue.len(),
	};
	queue.insert(at, prompt);
}

/// Where a submission goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
	/// Into the running turn: `_session/steering`, or another
	/// `session/prompt` to an agent that steers with one
	/// ([`ext::prompt_steering`]).
	Steer,
	/// The queue, ahead of the follow-ups, once the running turn is told to
	/// stop (`session/cancel`) so the prompt goes next.
	Interrupt,
	/// The queue, for later.
	Queue,
	/// `session/prompt`, starting a turn.
	Prompt,
}

/// What decides where a submission goes and whether the queue drains.
#[derive(Clone, Copy, Debug)]
pub(super) struct Gate {
	/// A session exists, the agent runs, and it refused no prompt for want
	/// of a sign-in: that one goes first.
	pub(super) session:  bool,
	/// A model, thinking level, mode or option the chat set is unanswered.
	pub(super) settling: bool,
	/// A turn runs.
	pub(super) turn:     bool,
	/// The running turn is being cancelled.
	pub(super) stopping: bool,
	/// A steer is unanswered.
	pub(super) steering: bool,
	/// The agent takes steers: `_session/steering`, or another
	/// `session/prompt`.
	pub(super) steers:   bool,
	/// A refused steer asked for a sign-in, which the queue waits for.
	pub(super) owed:     bool,
	/// The submission is a command the agent runs only as a prompt of its
	/// own, or goes behind one ([`App::held`]).
	pub(super) held:     bool,
}

impl Gate {
	/// Where a submission `delivery` asks for goes. Nothing overtakes an
	/// unanswered steer: while one is out, and while there is no session,
	/// submissions queue. A new turn waits for the settings the chat set to
	/// land. A running turn takes one that interrupts as a steer when the
	/// agent supports them, else stops for it; a follow-up, a command the
	/// agent wouldn't run from a steer with what is sent after it, and
	/// anything while the turn is already stopping, waits for it to end.
	pub(super) const fn lane(self, delivery: Delivery) -> Lane {
		if !self.session || self.steering {
			return Lane::Queue;
		}
		if !self.turn {
			return if self.settling {
				Lane::Queue
			} else {
				Lane::Prompt
			};
		}
		if self.stopping || matches!(delivery, Delivery::FollowUp) {
			Lane::Queue
		} else if self.steers {
			if self.held { Lane::Queue } else { Lane::Steer }
		} else {
			Lane::Interrupt
		}
	}

	/// Whether a queued prompt may go: a session exists, the settings the
	/// chat set landed, no turn runs, no steer is unanswered and no sign-in
	/// is owed.
	pub(super) const fn drains(self) -> bool {
		self.session && !self.settling && !self.turn && !self.steering && !self.owed
	}
}

/// Whether a steer's outcome means the agent has the text; anything else
/// (an error, `promptRequired`, `failed`) sends it as a prompt after the
/// turn.
pub(super) const fn taken(outcome: Option<SteerOutcome>) -> bool {
	matches!(outcome, Some(SteerOutcome::Injected | SteerOutcome::StartedNewTurn))
}

/// The bytes base64 `data` decodes to.
pub(super) fn decoded_len(data: &str) -> u64 {
	let len = u64::try_from(data.len()).unwrap_or(u64::MAX);
	let pad = if data.ends_with("==") {
		2
	} else {
		u64::from(data.ends_with('='))
	};
	(len / 4 * 3).saturating_sub(pad)
}

/// Drops the images `limits` don't allow from the prompt (too large, or past
/// the count); how many it dropped.
pub(super) fn limit_images(prompt: &mut prompt::Prompt, limits: &ext::ImageLimits) -> usize {
	let before = prompt.blocks.len();
	let mut previews = std::mem::take(&mut prompt.images).into_iter();
	prompt.blocks.retain(|block| {
		let acp::ContentBlock::Image(image) = block else {
			return true;
		};
		let preview = previews.next().flatten();
		let fits = limits
			.max_bytes
			.is_none_or(|max| decoded_len(&image.data) <= max);
		let room = limits
			.max_images
			.is_none_or(|max| prompt.images.len() < max);
		if fits && room {
			prompt.images.push(preview);
		}
		fits && room
	});
	before - prompt.blocks.len()
}

/// How a turn that ended `end` settles the program status: stopped,
/// idle; failed, error with its message; else done.
pub(super) fn settled_of(end: &End) -> (osc::State, Option<String>) {
	match end {
		End::Response(result)
			if result.get("stopReason").and_then(Value::as_str) == Some("cancelled") =>
		{
			(osc::State::Idle, None)
		},
		End::Response(_) => (osc::State::Done, None),
		End::Failed { message, .. } => (osc::State::Error, Some(message.clone())),
		End::Interrupted | End::Preempted(_) => (osc::State::Idle, None),
	}
}

/// Rewrites a cancelled or interrupted turn end to [`End::Preempted`] when the
/// user interrupted it to send a queued prompt or ended it by turning
/// something down, leaving normal answers and
/// failures as they are.
pub(super) fn preempted_end(end: End) -> End {
	match end {
		End::Response(result)
			if result.get("stopReason").and_then(Value::as_str) == Some("cancelled") =>
		{
			End::Preempted(Some(result))
		},
		End::Interrupted => End::Preempted(None),
		other => other,
	}
}

/// The program status: blocked while a sheet waits on the user, working (and
/// at what, `turn`) while a turn runs, else how the last turn settled (`None`:
/// nothing to report).
pub(super) fn run_status<'a>(
	blocker: Option<(osc::Kind, &'a str)>,
	turn: Option<&'a str>,
	settled: Option<&'a (osc::State, Option<String>)>,
) -> Option<(osc::State, Option<osc::Kind>, Option<&'a str>)> {
	if let Some((kind, msg)) = blocker {
		return Some((osc::State::Blocked, Some(kind), Some(msg)));
	}
	if let Some(doing) = turn {
		return Some((osc::State::Working, None, Some(doing).filter(|d| !d.is_empty())));
	}
	settled.map(|(state, msg)| (*state, None, msg.as_deref()))
}

impl Status {
	/// Removes the program status (the session was replaced, the agent
	/// exited, the chat closes); nothing is reported until the next turn.
	pub(super) fn clear(&mut self, ui: &mut Ui) {
		self.settled = None;
		self.held = None;
		self.left.clear();
		self.children.clear();
		if self.reported.take().is_some() {
			ui.raw(osc::STATUS_CLEAR);
		}
	}

	/// Reports the child records `now` that are new or changed.
	fn tell(&mut self, ui: &mut Ui, now: &stencil_hash::HashMap<String, Vec<u8>>) {
		for (id, report) in now {
			if self.children.get(id) != Some(report) {
				ui.raw(report);
				self.children.insert(id.clone(), report.clone());
			}
		}
	}

	/// Clears the child records that aren't in `now`. That takes those under
	/// them along: the ones that stay are told again.
	fn untell(&mut self, ui: &mut Ui, now: &stencil_hash::HashMap<String, Vec<u8>>) {
		let gone = self.children.extract_if(|id, _| !now.contains_key(id));
		let gone: Vec<String> = gone.map(|(id, _)| id).collect();
		for id in &gone {
			ui.raw(&osc::child_clear(id));
		}
		self.children.retain(|id, _| {
			let under = |gone: &String| {
				id.strip_prefix(gone.as_str())
					.is_some_and(|rest| rest.starts_with('/'))
			};
			!gone.iter().any(under)
		});
		self.tell(ui, now);
	}

	/// The agent goes on with nothing any more: a finished turn that waited
	/// for it is told as done.
	pub(super) fn let_go(&mut self) {
		self.left.clear();
		if let Some(done) = self.held.take() {
			self.settled = Some(done);
		}
	}
}

impl App {
	/// The turn that just ended in the transcript settles the program status
	/// as `settled`, a finished one with the agent's last words. One that
	/// finished while subagents the agent goes on with are at work leaves the
	/// chat idle until it did ([`Self::follow_left`]).
	pub(super) fn settle_status(&mut self, settled: (osc::State, Option<String>)) {
		let (state, msg) = settled;
		let said = (state == osc::State::Done)
			.then(|| activity::ending(&self.transcript))
			.flatten();
		let failed = said
			.as_deref()
			.is_some_and(|said| activity::failed(&self.launch.agent.id, said));
		let state = if failed { osc::State::Error } else { state };
		let settled = (state, msg.or(said));
		self.status.held = None;
		self.follow_left();
		if state == osc::State::Done && !self.status.left.is_empty() {
			self.status.settled = Some((osc::State::Idle, None));
			self.status.held = Some(settled);
		} else {
			self.status.settled = Some(settled);
		}
	}

	/// What the running turn is at, for the program status: the to-do being
	/// done where the turn itself only says that the model is at it.
	fn doing(&self) -> Option<String> {
		let turn = self.prompts.turn.as_ref()?;
		if turn.stopping {
			return Some(String::new());
		}
		if let Some(retry) = self.transcript.retrying() {
			return Some(view::transcript::retry_label(retry));
		}
		let doing = Doing::of(&self.transcript);
		let step = self.transcript.working();
		Some(match (doing, step) {
			(Some(Doing::Thinking | Doing::Writing | Doing::Model(_)), Some(step)) => step.to_owned(),
			(Some(doing), _) => doing.label(self.active_model().unwrap_or_else(|| self.name())),
			(None, _) => String::new(),
		})
	}

	/// Reports the program status (OSC 7501) when it changed: blocked on the
	/// sign-in sheet or the first sheet waiting on the user, working while a
	/// turn runs, else how
	/// the last turn settled; cleared once none of those remain (a sheet
	/// opened before any turn was answered).
	pub(super) fn sync_status(&mut self, ui: &mut Ui) {
		self.follow_left();
		let sign_in = (self.requests.blocker().is_none() && self.overlays.contains(auth::KEY))
			.then(|| stencil_i18n::tr!("app_prompts.sign_in_to", agent = self.name()));
		let doing = self.doing();
		// The chat answers for the agent then.
		let waits = self
			.transcript
			.waiting_subagent()
			.filter(|_| !self.launch.auto_approve)
			.map(|name| stencil_i18n::tr!("subagents.waits", name = name));
		let kind = self
			.requests
			.blocker()
			.map(|(kind, _)| kind)
			.or_else(|| waits.is_some().then_some(osc::Kind::Question));
		let children = self.children(kind);
		self.status.tell(ui, &children);
		let blocker = self
			.requests
			.blocker()
			.or_else(|| Some((osc::Kind::Auth, sign_in.as_deref()?)))
			.or_else(|| Some((osc::Kind::Question, waits.as_deref()?)));
		let Some((state, kind, msg)) =
			run_status(blocker, doing.as_deref(), self.status.settled.as_ref())
		else {
			self.status.untell(ui, &children);
			if self.status.reported.take().is_some() {
				ui.raw(osc::STATUS_CLEAR);
			}
			return;
		};
		let tokens = self
			.transcript
			.session
			.usage
			.as_ref()
			.map(|u| u.used)
			.or_else(|| {
				self
					.transcript
					.items()
					.iter()
					.rev()
					.find_map(|item| match &item.entry {
						Entry::Turn(turn) => turn.usage.map(|u| u.total),
						_ => None,
					})
			});
		let meta = osc::StatusMeta { model: self.active_model(), tokens };
		let report = osc::status(state, kind, &self.launch.agent.id, msg, meta);
		if self.status.reported.as_ref() != Some(&report) {
			ui.raw(&report);
			self.status.reported = Some(report);
		}
		// After the chat's own: it isn't seen at rest in between.
		self.status.untell(ui, &children);
	}

	/// Rejects a blank draft before taking it; empty Enter still controls the
	/// queue.
	pub(super) fn submit_draft(&mut self, ui: &mut Ui, delivery: Delivery) {
		if !self.draft.composer.text.is_empty()
			&& self.draft.composer.text.trim().is_empty()
			&& self.draft.composer.attachments().is_empty()
		{
			return;
		}
		let text = self.draft.composer.take();
		self.submit(ui, &text, delivery);
	}

	/// Sends what the user wrote with the composer's images: a local command
	/// runs here; else it goes where [`Gate::lane`] says for `delivery`. An
	/// empty submit that interrupts while a turn runs and prompts are queued
	/// stops the turn quietly so the queued prompts send next.
	pub(super) fn submit(&mut self, ui: &mut Ui, raw: &str, delivery: Delivery) {
		let text = raw.trim();
		if text.is_empty() && self.draft.composer.attachments().is_empty() {
			if raw.is_empty()
				&& delivery == Delivery::Interrupt
				&& self.prompts.turn.is_some()
				&& !self.prompts.queue.is_empty()
			{
				self.preempt_turn(ui);
			}
			return;
		}
		match self.command(ui, text, By::User) {
			Ran::Not if !self.stand_in(ui, text) => {},
			Ran::Left(text) => return self.give_back(&text),
			_ => return,
		}
		let prompt = Queued {
			text: text.to_owned(),
			attachments: self.draft.composer.take_attachments(),
			delivery,
			held: delivery == Delivery::Interrupt && self.held(text),
			own: None,
		};
		// Written in place of an answer: the question is declined first.
		if let Some(skipped) = self.overlays.skip() {
			let ends = match &skipped {
				Effect::Plan(decision) => decision.ends,
				_ => self.is_open_code(),
			};
			self.effect(ui, skipped);
			return self.say_after(ui, prompt, ends);
		}
		self.dispatch(ui, prompt);
	}

	/// Whether answering a permission `outcome` ends the agent's turn: any
	/// rejection does at `OpenCode`, and Codex' `cancel`.
	pub(super) fn ends_turn(&self, outcome: &acp::RequestPermissionOutcome) -> bool {
		self.is_open_code()
			|| match outcome {
				acp::RequestPermissionOutcome::Selected(picked) => &*picked.option_id.0 == "cancel",
				_ => true,
			}
	}

	/// Sends `prompt` after a request was turned down: next, when that `ends`
	/// the turn (a steer would be lost with it), else into the turn.
	pub(super) fn say_after(&mut self, ui: &mut Ui, prompt: Queued, ends: bool) {
		if ends && self.prompts.turn.is_some() {
			enqueue(&mut self.prompts.queue, prompt);
		} else {
			self.dispatch(ui, prompt);
		}
	}

	/// Sends `prompt` where [`Gate::lane`] says; behind a prompt put back for
	/// a sign-in the user turned down, which waits with nothing to send it.
	pub(super) fn dispatch(&mut self, ui: &mut Ui, prompt: Queued) {
		let gate = Gate { held: prompt.held, ..self.gate() };
		if gate.drains() && !self.prompts.queue.is_empty() {
			enqueue(&mut self.prompts.queue, prompt);
			return self.drain_queue(ui);
		}
		match gate.lane(prompt.delivery) {
			Lane::Steer => self.steer(prompt, ahead(&self.prompts.queue)),
			Lane::Interrupt => {
				enqueue(&mut self.prompts.queue, prompt);
				self.preempt_turn(ui);
			},
			Lane::Queue => enqueue(&mut self.prompts.queue, prompt),
			Lane::Prompt => self.prompt(ui, prompt, false),
		}
	}

	/// Runs `text`, given `by` the user or by Tern, when it is a local slash
	/// command; any other goes to the agent.
	pub(super) fn command(&mut self, ui: &mut Ui, text: &str, by: By) -> Ran {
		let Some(command) = text.strip_prefix('/') else {
			return Ran::Not;
		};
		let (name, arg) = command
			.split_once(char::is_whitespace)
			.unwrap_or((command, ""));
		self.local_by(ui, name, arg.trim(), by)
	}

	/// Deals with a command of the agent's own interface that `text` is, but
	/// that a chat can't hand to it: the agent would take it for a message, and
	/// a turn would go on it. Tern's in its place runs, or a hint says where it
	/// works; what was written after it and isn't used goes back to the
	/// composer. False for what goes to the agent.
	fn stand_in(&mut self, ui: &mut Ui, text: &str) -> bool {
		let (name, arg) = text
			.split_once(char::is_whitespace)
			.map_or((text, ""), |(name, arg)| (name, arg.trim()));
		let found = reference::find(self.table(), name);
		let Some((bare, command)) = name.strip_prefix('/').zip(found) else {
			return false;
		};
		// One it tells of goes to it, by another name of that too, unless the
		// chat has it itself.
		let main = command.name.trim_start_matches('/');
		let theirs = self.agent_has(bare) || command.told(self.told()) && !self.covers(main);
		if theirs && command.here != Here::Gone {
			return false;
		}
		// Until its list comes, one that isn't typed as this may be the user's.
		if self.told().next().is_none() && command.args.is_empty() && !arg.is_empty() {
			return false;
		}
		let whole = if arg.is_empty() { "" } else { text };
		let (line, mut unused) = match command.here {
			Here::Works | Here::Untold if !command.left_out(self.told()) => return false,
			Here::Works | Here::Untold | Here::Terminal | Here::Gone => {
				let agent = self.name();
				let why = match command.here {
					Here::Gone => stencil_i18n::tr!("reference.no_more", agent = agent, name = bare),
					Here::Terminal => {
						stencil_i18n::tr!("reference.terminal_only", agent = agent, name = bare)
					},
					_ => stencil_i18n::tr!("reference.not_offered", agent = agent, name = bare),
				};
				self.hint_for(why, ADVICE_STAY);
				self.give_back(whole);
				return true;
			},
			Here::Tern(line) => match line.strip_suffix('…') {
				Some(line) => (format!("{line}{arg}"), ""),
				// `/plan do this`: the mode, then the message to send.
				None => (line.to_owned(), arg),
			},
		};
		if let Some((line, private)) = shell::command(&line) {
			self.run_alone(line.to_owned(), private);
		} else {
			match self.command(ui, line.trim_end(), By::User) {
				Ran::Done => {},
				Ran::Not => {
					if !self.no_session_yet() {
						self.hint(stencil_i18n::tr!("reference.not_now", name = bare));
					}
					unused = whole;
				},
				// It said what is wrong with what was typed.
				Ran::Left(_) => unused = whole,
			}
		}
		self.give_back(unused);
		true
	}

	/// Puts `text` of a draft that wasn't sent back in the composer, with its
	/// pictures and files.
	fn give_back(&mut self, text: &str) {
		let files = self.draft.composer.take_attachments();
		if !text.is_empty() || !files.is_empty() {
			self.draft.composer.restore(text, files);
		}
	}

	/// The state routing submissions and draining the queue.
	fn gate(&self) -> Gate {
		Gate {
			// A promptly edited message must not reach the old session while
			// its replacement is still opening; a prompt waits while the
			// agent's program is gone (Restart reopens the session first).
			session:  self.agent.client.is_some()
				&& self.session.id.is_some()
				&& !self.opening_session()
				&& self.sign_in.resend.is_none(),
			settling: self.settling(),
			turn:     self.prompts.turn.is_some(),
			stopping: self.prompts.turn.as_ref().is_some_and(|t| t.stopping),
			steering: self.prompts.steering.is_some(),
			steers:   self.steers(),
			owed:     self.sign_in.owed,
			// About a submission: [`App::submit`] fills it in.
			held:     false,
		}
	}

	/// Whether the agent takes a message into its running turn.
	pub(super) fn steers(&self) -> bool {
		self
			.agent
			.init
			.as_ref()
			.is_some_and(|init| ext::steering(init) || ext::prompt_steering(init))
	}

	/// Whether the agent takes a steer as another `session/prompt` rather
	/// than `_session/steering` ([`ext::prompt_steering`]).
	fn steers_by_prompt(&self) -> bool {
		self
			.agent
			.init
			.as_ref()
			.is_some_and(|init| !ext::steering(init) && ext::prompt_steering(init))
	}

	/// Whether `text` waits for the running turn to end instead of steering
	/// into it ([`Gate::held`]): a slash command for an agent that runs none
	/// from a steer (Codex passes steered text to the model unparsed), and
	/// what is sent while such a command, or a prompt behind it, still waits.
	/// `/plan`, then `design X`, plans X.
	fn held(&self, text: &str) -> bool {
		let Some(init) = self.agent.init.as_ref() else {
			return false;
		};
		if ext::steers_commands(init) {
			return false;
		}
		let queue = &self.prompts.queue;
		if queue[..ahead(queue)].last().is_some_and(|q| q.held) {
			return true;
		}
		let Some(name) = text
			.strip_prefix('/')
			.and_then(|rest| rest.split_whitespace().next())
		else {
			return false;
		};
		let commands = &self.transcript.session.commands;
		if commands.is_empty() {
			return ext::codex_builtin(name);
		}
		commands
			.iter()
			.any(|command| !command.name.starts_with('$') && command.name.eq_ignore_ascii_case(name))
	}

	/// Whether a `session/prompt` is in flight. An agent steered with another
	/// prompt answers the one before it at once: only the last answer ends
	/// the turn.
	pub(super) fn prompting(&self) -> bool {
		self.requests.in_flight(|p| matches!(p, Pending::Prompt(_)))
	}

	/// `text` and `attachments` as prompt blocks for this agent, behind the
	/// chat's own `note` for the model, with a notice when images had to stay
	/// behind.
	fn build(
		&mut self,
		text: &str,
		attachments: &[Attachment],
		note: Option<&str>,
	) -> prompt::Prompt {
		let (text, history) = tern_mentions::split_handoff(text);
		let text = self.to_agent(text);
		let mut built = self.attach(text, attachments);
		if !built.blocks.is_empty()
			&& let Some(shell) = self.take_shell()
		{
			built.blocks.insert(0, shell);
		}
		// It says how to read what the user wrote, or stands in for it.
		if let Some(note) = note {
			let note = format!("{}{note}", model::OURS);
			built.blocks.insert(0, super::notes::for_the_model(note));
		}
		// What the chat draws and how the secrets named are used, ahead of
		// everything else the model reads.
		if !built.blocks.is_empty() {
			if let Some(history) = history {
				built
					.blocks
					.insert(0, super::notes::for_the_model(history.to_owned()));
			}
			let notes = self.notes(text);
			built.blocks.splice(0..0, notes);
		}
		built
	}

	/// `text` and `attachments` alone as prompt blocks, the files `text` names
	/// among them, with a notice when images had to stay behind.
	pub(super) fn attach(&mut self, text: &str, attachments: &[Attachment]) -> prompt::Prompt {
		let none = acp::PromptCapabilities::default();
		let caps = self.agent.caps().map_or(&none, |c| &c.prompt_capabilities);
		let mut built = prompt::build(text, &self.launch.cwd, attachments, caps);
		if built.dropped > 0 {
			self.transcript.notice(
				Tone::Warning,
				stencil_i18n::tr!("app_prompts.doesn_t_take_images", agent = self.name()),
			);
		}
		// The files the text names have the thumbnails their chips showed.
		for (index, path) in &built.typed {
			let chip = self.draft.previews.iter().find(|(p, _)| p == path);
			built.images[*index] = chip.map(|(_, preview)| preview.blob.clone());
		}
		let cut = limit_images(&mut built, &self.agent.images);
		if cut > 0 {
			self.transcript.notice(
				Tone::Warning,
				stencil_i18n::tr!(
					"app_prompts.left_out_other_can_t_take_too_large_or_too_many",
					count = cut,
					agent = self.name()
				),
			);
		}
		built
	}

	/// Sends `prompt` into the running turn: as `_session/steering`, which
	/// the dock shows until the agent answers, or as another `session/prompt`
	/// to an agent that steers with one.
	fn steer(&mut self, prompt: Queued, before: usize) {
		let Some(session) = self.session.id.clone() else {
			return;
		};
		if self.steers_by_prompt() {
			return self.prompt_into_turn(session, prompt);
		}
		self.spoken(&prompt);
		// The images are kept to go with the text if it has to queue.
		let built = self.build(&prompt.text, &prompt.attachments, prompt.note());
		if built.blocks.is_empty() {
			return;
		}
		let request = ext::SteerRequest::new(session, built.blocks);
		self.request(ext::STEERING, &request, Pending::Steer);
		self.prompts.steering = Some(Steer {
			prompt,
			images: built.images,
			media: built.media,
			pastes: built.pastes,
			sent: request.prompt,
			before,
		});
	}

	/// Sends `prompt` as another `session/prompt` while the turn runs. The
	/// agent takes it into the turn, or starts the next turn with it when
	/// this one just ended, so it joins the transcript now; the turn ends with
	/// its answer ([`App::prompting`]). Nothing is cancelled: the agent's
	/// subagents and background tasks keep running.
	fn prompt_into_turn(&mut self, session: acp::SessionId, prompt: Queued) {
		self.spoken(&prompt);
		let built = self.build(&prompt.text, &prompt.attachments, prompt.note());
		if built.blocks.is_empty() {
			return;
		}
		self.drop_undo();
		self.transcript.steer_user(User {
			attachments: built.media,
			pastes: built.pastes,
			sent: prompt.attachments,
			..User::live(prompt.text, built.images, now_ms())
		});
		let request = acp::PromptRequest::new(session, built.blocks);
		self.request(acp::AGENT_METHOD_NAMES.session_prompt, &request, Pending::Prompt(None));
		self.transcript.keep_files(request.prompt);
	}

	/// The agent answered the steer: taken, it joins the transcript (its own
	/// user card when the turn already ended); else it queues with its
	/// images, ahead of what was submitted while it was out. Either way the
	/// queue it held back may drain.
	pub(super) fn steered(&mut self, ui: &mut Ui, outcome: Option<SteerOutcome>) {
		let Some(steer) = self.prompts.steering.take() else {
			return;
		};
		if taken(outcome) {
			if let Some(heard) = self.prompts.turn.as_mut().and_then(|t| t.woken.as_mut()) {
				*heard = Instant::now();
			}
			self.transcript.steer_user(User {
				attachments: steer.media,
				pastes: steer.pastes,
				sent: steer.prompt.attachments,
				..User::live(steer.prompt.text, steer.images, now_ms())
			});
			self.transcript.keep_files(steer.sent);
			// Only prompts held behind this request can join it. Never retry
			// an earlier refused steer or pull in an explicit follow-up.
			// Nor a command the agent runs only from a prompt of its own.
			let held = self.prompts.queue.first().is_some_and(|next| next.held);
			let gate = Gate { held, ..self.gate() };
			if steer.before == 0
				&& ahead(&self.prompts.queue) > 0
				&& matches!(gate.lane(Delivery::Interrupt), Lane::Steer)
				&& !self.sign_in.owed
			{
				let next = self.prompts.queue.remove(0);
				return self.steer(next, 0);
			}
		} else {
			steer.requeue(&mut self.prompts.queue);
			self.keep_shell();
			// Nothing runs any more, so the turn the agent started is over.
			if outcome == Some(SteerOutcome::PromptRequired)
				&& self
					.prompts
					.turn
					.as_ref()
					.is_some_and(|t| t.woken.is_some())
			{
				return self.end_agent_turn(ui, (osc::State::Done, None));
			}
			if outcome == Some(SteerOutcome::Failed) && !self.sign_in.owed {
				self.preempt_turn(ui);
			}
		}
		self.drain_queue(ui);
	}

	/// What goes ahead of `new` in a session that began without the
	/// conversation before it ([`Transcript::rewind_context`]): for Antigravity
	/// as much as it reads along.
	///
	/// [`Transcript::rewind_context`]: crate::transcript::Transcript::rewind_context
	pub(super) fn earlier_messages(&self, new: &prompt::Prompt) -> Vec<acp::ContentBlock> {
		let room = if self.antigravity() {
			agy::REWOUND_PROMPT.saturating_sub(new.text_len())
		} else {
			usize::MAX
		};
		let none = acp::PromptCapabilities::default();
		let limits = &self.agent.images;
		let client = self.agent.client.as_ref();
		self.transcript.rewind_context(&Carry {
			room,
			caps: self.agent.caps().map_or(&none, |c| &c.prompt_capabilities),
			images: ext::ImageLimits {
				max_bytes:  limits.max_bytes,
				max_images: limits
					.max_images
					.map(|max| max.saturating_sub(new.images.len())),
			},
			terminal: &|id: &str| Some(client?.terminal(id)?.output.to_owned()),
		})
	}

	/// Sends `prompt` as `session/prompt`.
	fn prompt(&mut self, ui: &mut Ui, prompt: Queued, continued: bool) {
		let Some(session) = self.session.id.clone() else {
			return;
		};
		self.spoken(&prompt);
		let mut built = self.build(&prompt.text, &prompt.attachments, prompt.note());
		if built.blocks.is_empty() {
			return;
		}
		self.drop_undo();
		let mut blocks = self.earlier_messages(&built);
		let earlier = blocks.len();
		blocks.append(&mut built.blocks);
		let request = acp::PromptRequest::new(session, blocks);
		let method = acp::AGENT_METHOD_NAMES.session_prompt;
		if let Some(label) = prompt.own.and_then(|own| own.label) {
			// The chat's own: no card of the user's, and nothing of theirs to
			// send again or to name the session after.
			self.transcript.own_turn(label, now_ms());
			self.request(method, &request, Pending::Prompt(None));
		} else {
			self.transcript.submit_user(User {
				steer: continued,
				attachments: built.media,
				pastes: built.pastes,
				sent: prompt.attachments,
				..User::live(prompt.text.clone(), built.images, now_ms())
			});
			self.request(method, &request, Pending::Prompt(Some(prompt.text)));
			self
				.transcript
				.keep_files(request.prompt.into_iter().skip(earlier));
			self.transcript.name_from_prompt();
			self.title_prompted();
			let title = self.transcript.session.title.clone();
			self.index_session(title.as_deref());
		}
		self.model_used();
		self.prompts.turn = Some(Turn {
			started:   Instant::now(),
			age:       None,
			stopping:  false,
			preempted: false,
			agent:     false,
			woken:     None,
		});
		ui.raw(osc::BUSY);
	}

	/// The turn ended: the transcript closes it, then the queue drains,
	/// unless a refused steer asked for a sign-in: that is asked for first.
	pub(super) fn end_turn(&mut self, ui: &mut Ui, end: End) {
		// `OpenCode` cancels its turn itself when the user turns down a
		// permission or a question.
		let quiet = self
			.prompts
			.turn
			.take()
			.is_some_and(|t| t.preempted || (!t.stopping && self.is_open_code()));
		let end = if quiet { preempted_end(end) } else { end };
		let continued = matches!(end, End::Preempted(_));
		let answered = matches!(end, End::Response(_));
		let settled = settled_of(&end);
		self.transcript.end_turn(end, now_ms());
		self.record_turn();
		self.settle_status(settled.clone());
		self.settle_carried();
		ui.raw(osc::IDLE);
		if answered {
			self.refresh_agy(false);
			self.title_due();
		}
		if self.sign_in.owed {
			match self.sign_in.offer.take() {
				Some(err) => self.open_auth_for(&err, auth_need(&err)),
				// A prompt sent since then went through: no sign-in is needed.
				None if answered => self.sign_in.owed = false,
				None => {},
			}
		}
		if std::mem::take(&mut self.sign_in.restart) {
			return self.restart_agent();
		}
		self.drain_after(ui, continued);
		if answered && settled.0 == osc::State::Done {
			self.goal_due(ui);
			self.precise_due();
		}
	}

	/// `prompt` goes to the agent: what the chat was about to ask of its own
	/// accord gives way to what the user says.
	fn spoken(&mut self, prompt: &Queued) {
		if prompt.users() {
			self.precise_spoken();
		}
	}

	/// Keeps when the turn that just ended ran, what it used and what the
	/// session runs on.
	pub(super) fn record_turn(&self) {
		let Some(session) = &self.session.id else {
			return;
		};
		if let Err(err) = self
			.session
			.ledger
			.add(&session.0, &self.transcript.ended())
		{
			tracing::warn!(%err, "keeping a turn's time and usage failed");
		}
		self.keep_choice();
	}

	/// Sends the oldest queued prompt once a session exists, no turn runs
	/// and no steer is out ([`Gate::drains`]); a queued local command (the
	/// launch's `--prompt`) runs and the next one goes.
	pub(super) fn drain_queue(&mut self, ui: &mut Ui) {
		self.drain_after(ui, false);
	}

	/// A replacement prompt sent as soon as a cancellation lands continues
	/// the same task for the window, just like a native steer.
	fn drain_after(&mut self, ui: &mut Ui, continued: bool) {
		while self.gate().drains() && !self.prompts.queue.is_empty() {
			let next = self.prompts.queue.remove(0);
			if self.command(ui, &next.text, By::User) == Ran::Not {
				let steer = continued && next.delivery == Delivery::Interrupt;
				self.prompt(ui, next, steer);
			}
		}
	}

	/// Alt+Up / the queue's Edit: the last queued prompt back into the
	/// composer, text and images ahead of the draft's.
	pub(super) fn unqueue(&mut self) {
		let Some(index) = self.prompts.queue.iter().rposition(Queued::users) else {
			return;
		};
		let last = self.prompts.queue.remove(index);
		// A prompt submitted before the steer out left: the steer's place
		// moves up with it.
		if let Some(steer) = &mut self.prompts.steering {
			steer.before = steer.before.min(self.prompts.queue.len());
		}
		self.draft.composer.restore(&last.text, last.attachments);
	}

	/// Esc while busy: `session/cancel`; the agent requests the turn scopes
	/// (permissions, Cursor's asks, elicitations of the session or of the
	/// prompt request) close, answered cancelled. A turn the agent started
	/// itself ends here, as no prompt answer will.
	pub(super) fn cancel_turn(&mut self, ui: &mut Ui) {
		self.stop_turn(ui, false);
	}

	/// A prompt that interrupts while a turn runs: stops the turn quietly so
	/// the queued prompts send next.
	pub(super) fn preempt_turn(&mut self, ui: &mut Ui) {
		self.stop_turn(ui, true);
	}

	/// Cancels the running turn (`session/cancel`); `preempted` suppresses the
	/// interrupt error when the turn settles.
	fn stop_turn(&mut self, ui: &mut Ui, preempted: bool) {
		if self
			.prompts
			.turn
			.as_ref()
			.is_some_and(|t| t.woken.is_some())
		{
			return self.halt(ui);
		}
		let (Some(turn), Some(session)) = (&mut self.prompts.turn, self.session.id.clone()) else {
			return;
		};
		if preempted && turn.stopping {
			return;
		}
		if preempted {
			turn.preempted = true;
		}
		turn.stopping = true;
		let agent = turn.agent;
		let Some(client) = &self.agent.client else {
			return;
		};
		client.notify(
			acp::AGENT_METHOD_NAMES.session_cancel,
			&acp::CancelNotification::new(session.clone()),
		);
		let prompts = self.requests.ids(|p| matches!(p, Pending::Prompt(_)));
		self.cancel_scoped(&Cancel { session: Some(&*session.0), requests: &prompts });
		if agent {
			self.end_agent_turn(ui, (osc::State::Idle, None));
		}
	}
}
