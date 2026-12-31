//! The records of delegated tasks and what may happen to them.
//!
//! The daemon of the machine a main agent's chat runs on owns one
//! [`Ledger`] and is the only one to decide on it
//! ([`crate::daemon`]'s `server::tasks`); each window keeps a copy and does
//! the work: it launches, sends, watches and wakes, and says what came of
//! it as an [`Op`]. Facing a daemon too old to keep one, a window decides on
//! its own copy by the same rules.
//!
//! A step that must not happen twice is written down before it is taken
//! ([`Op::Mark`] before a prompt goes out, [`Op::Wake`] before a parent is
//! woken), so whoever takes over finds out whether it was.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};
use stencil_encoding::base64::{Engine as _, URL_SAFE_NO_PAD};

use super::api::{ChatRef, Reason, State};

/// How deep agents may call agents: the ones a main agent calls may call
/// others, which may call none.
pub(crate) const MAX_DEPTH: u8 = 2;

/// How many tasks of one parent run at once.
pub(crate) const MAX_RUNNING: usize = 16;

/// How many tasks run at once on one ledger.
pub(crate) const MAX_RUNNING_TOTAL: usize = 48;

/// How many tasks a ledger remembers; the oldest that ended go first.
pub(crate) const MAX_TASKS: usize = 200;

/// The most bytes of one prompt.
pub(crate) const PROMPT_LIMIT: usize = 256 << 10;

/// The most bytes of why an agent did not start.
pub(crate) const ERROR_LIMIT: usize = 2 << 10;

/// How many prompts wait behind a turn.
pub(crate) const MAX_QUEUED: usize = 16;

/// The most bytes of a note its parent gets back with the news of a task.
pub(crate) const NOTE_LIMIT: usize = 1 << 10;

/// How long a task nobody moved is kept though it never ended.
const ABANDONED_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// What a task's chat is started with, where its parent said so: what it
/// leaves out is its machine's to say (`agents.delegate_defaults`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Setup {
	/// The model, by id or name.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub model:    Option<String>,
	/// The permission mode, by id or name.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub mode:     Option<String>,
	/// The reasoning effort, by id or name.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub effort:   Option<String>,
	/// The agent's other options, by id.
	#[serde(skip_serializing_if = "BTreeMap::is_empty")]
	pub options:  BTreeMap<String, String>,
	/// The checkout of its own it works in.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub worktree: Option<Worktree>,
}

/// A new git worktree on a new branch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Worktree {
	/// The branch.
	pub branch: String,
	/// What it starts at; `HEAD` unless given.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub base:   Option<String>,
}

/// The most bytes of one value of a [`Setup`].
#[cfg(native)]
const SETUP_VALUE: usize = 256;
/// The most options of a [`Setup`].
#[cfg(native)]
const SETUP_OPTIONS: usize = 16;

impl Setup {
	/// Whether it says nothing.
	pub(crate) fn is_empty(&self) -> bool {
		*self == Self::default()
	}

	/// The value that is blank, too long or no single line, or one more option
	/// than there may be.
	#[cfg(native)]
	pub(crate) fn wrong(&self) -> Option<&str> {
		let bad = |value: &&str| {
			value.trim().is_empty() || value.len() > SETUP_VALUE || value.chars().any(char::is_control)
		};
		let tree = self.worktree.as_ref();
		let values = [&self.model, &self.mode, &self.effort]
			.into_iter()
			.flatten()
			.chain(self.options.iter().flat_map(|(id, value)| [id, value]))
			.chain(tree.map(|tree| &tree.branch))
			.chain(tree.and_then(|tree| tree.base.as_ref()))
			.map(String::as_str);
		let mut over = self.options.keys().skip(SETUP_OPTIONS).map(String::as_str);
		values.clone().find(bad).or_else(|| over.next())
	}
}

/// What a task's chat gets on its command line (`tern acp AGENT
/// --delegated=DATA`): letters, digits, `-` and `_` alone, so that no value
/// of it means anything to a shell.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Start {
	/// The task's chat: a program started again for it finds the worktree it
	/// made.
	pub chat:   String,
	/// What to start with.
	#[serde(default)]
	pub setup:  Setup,
	/// [`Record::resume`].
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub resume: Option<String>,
	/// [`Record::users`].
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub users:  bool,
}

impl Start {
	/// It as the command line has it.
	pub(crate) fn encode(&self) -> String {
		URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).unwrap_or_default())
	}

	/// Reads [`Self::encode`] back; `None` for anything else.
	#[cfg(any(desktop, test))]
	pub(crate) fn decode(data: &str) -> Option<Self> {
		let start: Self = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(data).ok()?).ok()?;
		start.setup.wrong().is_none().then_some(start)
	}
}

/// Where a chat's transcript ended before a prompt went into it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Mark {
	/// How many prompts it showed.
	pub prompts: usize,
	/// The node of its last prompt.
	pub prompt:  Option<String>,
	/// The node of its last reply.
	pub reply:   Option<String>,
}

/// What an agent left at work in its chat as its turn ended: once that is
/// done, it may go on by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Left {
	/// How many commands ran on in the background.
	pub jobs:  u32,
	/// The node of its last reply then. What it says after that, though nobody
	/// wrote, is of a turn it went on with.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub reply: Option<String>,
}

/// What a parent is woken for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Notice {
	/// The turn ended.
	Completed,
	/// The turn failed.
	Failed,
	/// The turn was stopped.
	Interrupted,
	/// Its parent may not use the machine it was to run on.
	NotAllowed,
	/// The agent waits for an approval or an answer.
	Approval,
	/// Nothing moved for a long time.
	Stalled,
}

/// A task as the ledger keeps it. Never holds a reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
	/// Its id.
	pub id:         String,
	/// The chat that works on it.
	pub chat:       ChatRef,
	/// The chat that asked for it, on the ledger's machine.
	pub parent:     ChatRef,
	/// The address of the machine it runs on; empty for the ledger's own,
	/// which every window calls something else.
	pub node:       String,
	/// Its working directory.
	pub cwd:        PathBuf,
	/// The agent's id.
	pub agent:      String,
	/// Its name.
	pub title:      String,
	/// How many calls deep it is (1: called by a main agent).
	pub depth:      u8,
	/// Whether Tern opens its chat, rather than writing to an open one.
	pub launch:     bool,
	/// The session (`<agent>:<session>`, or omp's file) its chat had before it
	/// was closed: Tern opens that again for this turn.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub resume:     Option<String>,
	/// Its user opened that chat first: it keeps the settings it has, and none
	/// of an agent's that another one starts.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub users:      bool,
	/// Where its turn stands.
	pub state:      State,
	/// Why it failed, as every Tern that keeps tasks knows it
	/// ([`Self::why`]).
	#[serde(default)]
	pub reason:     Option<Reason>,
	/// Why its agent did not start, or went away, as its chat or program said.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error:      Option<String>,
	/// The user themselves stopped its turn, or cancelled it.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub by_user:    bool,
	/// The user went on in its chat after its parent's last prompt: the turn
	/// is theirs, and the chat theirs to close.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub taken:      bool,
	/// The turn, from 1.
	pub turn:       u32,
	/// Prompts not in the chat yet, the current turn's first until
	/// [`Self::delivered`].
	#[serde(default)]
	pub prompts:    Vec<String>,
	/// The turn under way is to be stopped for the next prompt.
	#[serde(default)]
	pub interrupt:  bool,
	/// An explicit steer into an existing chat. Bind it to the prompt that
	/// was running when requested, and leave that turn's approvals to its user.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub join:       Option<Mark>,
	/// Where the transcript ended before the turn's prompt.
	#[serde(default)]
	pub mark:       Option<Mark>,
	/// The turn's prompt is in the chat.
	#[serde(default)]
	pub delivered:  bool,
	/// Nothing moved in the chat for a long time.
	#[serde(default)]
	pub stalled:    bool,
	/// Its parent is woken as the turn ends.
	#[serde(default)]
	pub watched:    bool,
	/// What its parent was last woken for in this turn.
	#[serde(default)]
	pub told:       Option<Notice>,
	/// What its chat was started with.
	#[serde(default, skip_serializing_if = "Setup::is_empty")]
	pub setup:      Setup,
	/// What its parent wants to be reminded of when it is woken.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub note:       Option<String>,
	/// When it was created, in Unix milliseconds.
	pub created_ms: u64,
	/// When it last changed.
	pub updated_ms: u64,
	/// When its turn ended.
	#[serde(default)]
	pub ended_ms:   Option<u64>,
	/// What its agent left at work then, or as the last turn its parent is
	/// told of ended.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub left:       Option<Left>,
}

impl Record {
	/// Why it failed.
	pub(crate) const fn why(&self) -> Option<Reason> {
		match self.reason {
			Some(Reason::LaunchTimeout) if self.error.is_some() => Some(Reason::NotStarted),
			Some(Reason::Interrupted) if self.by_user => Some(Reason::UserStopped),
			reason => reason,
		}
	}

	/// Whether Tern opens its chat for this turn.
	pub(crate) const fn opens(&self) -> bool {
		self.launch && (self.turn == 1 || self.resume.is_some())
	}

	/// What its parent would be told of it now.
	fn notice(&self) -> Option<Notice> {
		match self.state {
			State::Done => Some(Notice::Completed),
			State::Failed if self.reason == Some(Reason::Interrupted) => Some(Notice::Interrupted),
			State::Failed if self.reason == Some(Reason::NotAllowed) => Some(Notice::NotAllowed),
			State::Failed => Some(Notice::Failed),
			State::Cancelled => Some(Notice::Interrupted),
			State::AwaitingApproval => Some(Notice::Approval),
			State::Running if self.stalled => Some(Notice::Stalled),
			_ => None,
		}
	}

	/// Whether its parent was woken for what it asks now.
	pub(crate) fn asked_parent(&self) -> bool {
		self.state == State::AwaitingApproval && self.told == Some(Notice::Approval)
	}

	/// What its parent is still to be woken for.
	pub(crate) fn due(&self) -> Option<Notice> {
		self
			.notice()
			.filter(|&notice| self.watched && self.told != Some(notice))
	}

	/// How many commands its agent left running in the background as its turn
	/// ended, if any.
	pub(crate) fn left_running(&self) -> Option<u32> {
		let left = self.left.as_ref().filter(|_| self.state.ended());
		left.map(|left| left.jobs)
	}

	/// Prompts waiting behind the current one.
	pub(crate) fn queued(&self) -> usize {
		self
			.prompts
			.len()
			.saturating_sub(usize::from(!self.delivered))
	}

	/// Has it run the turn its chat went on with, whose prompt went in at
	/// `mark`: the user's if `user`. Its parent hears how that ends if `watch`,
	/// or if it still waits for the turn before.
	fn follow(&mut self, mark: Mark, user: bool, watch: bool) {
		if !self.delivered {
			// It never got them, and must not once it rests.
			self.prompts.clear();
		}
		let taken = self.taken || user;
		// What it was woken for last, and what ran on then, while it is told
		// nothing more.
		let told = self
			.told
			.filter(|told| !matches!(told, Notice::Approval | Notice::Stalled));
		let left = self.left.take();
		self.renew();
		(self.state, self.delivered) = (State::Running, true);
		(self.mark, self.taken) = (Some(mark), taken);
		self.watched |= watch;
		if !self.watched {
			(self.told, self.left) = (told, left);
		}
	}

	/// Starts the next turn on the prompts left.
	fn renew(&mut self) {
		self.turn += 1;
		self.state = State::Queued;
		self.reason = None;
		self.error = None;
		self.by_user = false;
		self.taken = false;
		self.interrupt = false;
		self.join = None;
		self.resume = None;
		self.mark = None;
		self.delivered = false;
		self.stalled = false;
		self.told = None;
		self.ended_ms = None;
		self.left = None;
	}
}

/// One task's part of a [`Wake`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WakeItem {
	/// The task.
	pub task:   String,
	/// Its turn.
	pub turn:   u32,
	/// What its parent is told.
	pub notice: Notice,
}

/// A message on its way to a parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Wake {
	/// Its id, which its message carries: finding that in the parent's
	/// transcript proves it arrived.
	pub id:     String,
	/// The chat it goes to.
	pub parent: ChatRef,
	/// What it says.
	pub items:  Vec<WakeItem>,
}

/// A change to a [`Ledger`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Op {
	/// A new task.
	Add {
		/// The task.
		task: Box<Record>,
	},
	/// Another prompt for a task.
	Ask {
		/// The task.
		task:      String,
		/// The prompt.
		prompt:    String,
		/// Stop the turn under way for it.
		interrupt: bool,
		/// The existing chat's turn to join when reopening an ended task.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		join:      Option<Mark>,
		/// The session to open again for it: the ended task's chat was closed.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		resume:    Option<String>,
		/// Wake the parent as the turn ends; false leaves that as it is.
		watch:     bool,
		/// The note it gets then; `None` leaves that as it is.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		note:      Option<String>,
	},
	/// Wake the parent as the turn ends, or not.
	Watch {
		/// The task.
		task: String,
		/// Whether to.
		on:   bool,
		/// The note it gets then; `None` leaves that as it is.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		note: Option<String>,
	},
	/// Cancel a task.
	Cancel {
		/// The task.
		task:  String,
		/// Its parent did, and needs no telling.
		known: bool,
	},
	/// Forget a task that ended.
	Archive {
		/// The task.
		task: String,
	},
	/// The turn's prompt is about to go into the chat.
	Mark {
		/// The task.
		task: String,
		/// Its turn.
		turn: u32,
		/// Where the transcript ends.
		mark: Mark,
	},
	/// The turn's prompt is in the chat.
	Delivered {
		/// The task.
		task: String,
		/// Its turn.
		turn: u32,
	},
	/// The turn moved on.
	Step {
		/// The task.
		task:    String,
		/// Its turn.
		turn:    u32,
		/// To where.
		to:      State,
		/// Why it failed.
		reason:  Option<Reason>,
		/// [`Record::error`].
		#[serde(default, skip_serializing_if = "Option::is_none")]
		error:   Option<String>,
		/// [`Record::by_user`].
		#[serde(default, skip_serializing_if = "std::ops::Not::not")]
		by_user: bool,
		/// [`Record::left`].
		#[serde(default, skip_serializing_if = "Option::is_none")]
		left:    Option<Left>,
	},
	/// The chat Tern opened for the task went on after its turn: its user
	/// wrote, or the agent woke by itself. How the chat stands is how the task
	/// does, so it goes on too, as a new turn.
	Follow {
		/// The task.
		task:  String,
		/// Its turn, over or under way.
		turn:  u32,
		/// Where the transcript ended before the prompt of the one that goes on.
		mark:  Mark,
		/// The user wrote that prompt ([`Record::taken`]).
		#[serde(default, skip_serializing_if = "std::ops::Not::not")]
		user:  bool,
		/// Wake the parent as it ends, though it heard of the turn before;
		/// false leaves that as it is.
		#[serde(default, skip_serializing_if = "std::ops::Not::not")]
		watch: bool,
	},
	/// Nothing moved for a long time, or something did again.
	Stall {
		/// The task.
		task: String,
		/// Its turn.
		turn: u32,
		/// Whether it stands still.
		on:   bool,
	},
	/// A parent is about to be woken.
	Wake {
		/// The message.
		wake: Wake,
	},
	/// It was.
	Woken {
		/// The message's id.
		id: String,
	},
}

impl Op {
	/// The parent whose tasks only the window that claimed them may change
	/// so; `None` for what any window may ask.
	#[cfg(native)]
	pub(crate) fn claimed(&self, ledger: &Ledger) -> Option<ChatRef> {
		let of = |task: &str| ledger.task(task).map(|t| t.parent.clone());
		match self {
			Self::Add { .. }
			| Self::Ask { .. }
			| Self::Watch { .. }
			| Self::Cancel { .. }
			| Self::Archive { .. } => None,
			Self::Mark { task, .. }
			| Self::Delivered { task, .. }
			| Self::Step { task, .. }
			| Self::Follow { task, .. }
			| Self::Stall { task, .. } => of(task),
			Self::Wake { wake } => Some(wake.parent.clone()),
			Self::Woken { id } => ledger
				.wakes
				.iter()
				.find(|w| w.id == *id)
				.map(|w| w.parent.clone()),
		}
	}
}

/// Why a [`Ledger`] refused an [`Op`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Refused {
	/// It has no such task or wake.
	Unknown,
	/// The turn is another by now.
	Stale,
	/// The state does not lead there.
	Illegal,
	/// Too deep.
	Depth,
	/// The parent runs too many.
	Running,
	/// The machine runs too many.
	Total,
	/// The prompt is blank or too long, or too many wait.
	Prompt,
	/// Another window claimed the parent's tasks.
	Claimed,
	/// The request did not read.
	Malformed,
}

/// What an [`Op`] changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Change {
	/// The tasks as they are now.
	pub tasks: Vec<Record>,
	/// Tasks forgotten.
	pub gone:  Vec<String>,
	/// Every wake on its way.
	pub wakes: Vec<Wake>,
}

/// The tasks started from one machine's chats.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ledger {
	/// Oldest first.
	pub tasks: Vec<Record>,
	/// Messages on their way, one a parent.
	#[serde(default)]
	pub wakes: Vec<Wake>,
}

impl State {
	/// Whether a turn may go from here to `to`. Nothing leaves an ended
	/// turn: what comes late is refused, and what goes on is another turn
	/// ([`Op::Follow`]).
	pub(crate) const fn leads_to(self, to: Self) -> bool {
		match self {
			Self::Queued => !matches!(to, Self::Queued | Self::Done),
			Self::Starting => !matches!(to, Self::Queued | Self::Starting),
			Self::Running => !matches!(to, Self::Queued | Self::Starting | Self::Running),
			Self::AwaitingApproval => !matches!(to, Self::Queued | Self::AwaitingApproval),
			Self::Offline => !matches!(to, Self::Queued | Self::Offline),
			Self::Done | Self::Failed | Self::Cancelled => false,
		}
	}
}

impl Ledger {
	/// Task `id`.
	pub(crate) fn task(&self, id: &str) -> Option<&Record> {
		self.tasks.iter().find(|t| t.id == id)
	}

	/// The message on its way to `parent`.
	pub(crate) fn wake(&self, parent: &ChatRef) -> Option<&Wake> {
		self.wakes.iter().find(|w| w.parent == *parent)
	}

	/// Whether something is left to do for `parent`.
	pub(crate) fn active(&self, parent: &ChatRef) -> bool {
		self.wake(parent).is_some()
			|| self
				.tasks
				.iter()
				.any(|t| t.parent == *parent && (!t.state.ended() || t.due().is_some()))
	}

	/// Whether `parent` may run one more task `depth` calls deep. Those its
	/// user went on with take no room: nobody could tell the parent when there
	/// is some.
	pub(crate) fn room(&self, parent: &ChatRef, depth: u8) -> Result<(), Refused> {
		if depth == 0 || depth > MAX_DEPTH {
			return Err(Refused::Depth);
		}
		let running = || self.tasks.iter().filter(|t| !t.state.ended() && !t.taken);
		if running().filter(|t| t.parent == *parent).count() >= MAX_RUNNING {
			return Err(Refused::Running);
		}
		if running().count() >= MAX_RUNNING_TOTAL {
			return Err(Refused::Total);
		}
		Ok(())
	}

	/// Task `id` in turn `turn`.
	fn turn(&mut self, id: &str, turn: u32) -> Result<&mut Record, Refused> {
		let task = self.find(id)?;
		if task.turn == turn {
			Ok(task)
		} else {
			Err(Refused::Stale)
		}
	}

	/// Task `id`, to change.
	fn find(&mut self, id: &str) -> Result<&mut Record, Refused> {
		self
			.tasks
			.iter_mut()
			.find(|t| t.id == id)
			.ok_or(Refused::Unknown)
	}

	/// Makes change `op` at `now` (Unix milliseconds).
	///
	/// # Errors
	/// Why not; the ledger is as it was then.
	pub(crate) fn apply(&mut self, op: Op, now: u64) -> Result<Change, Refused> {
		let mut changed: Vec<String> = Vec::new();
		let mut gone: Vec<String> = Vec::new();
		match op {
			Op::Add { task } => {
				if self.task(&task.id).is_some() {
					return Err(Refused::Illegal);
				}
				if task.prompts.iter().any(|p| !fits(p)) {
					return Err(Refused::Prompt);
				}
				if !task.state.ended() {
					self.room(&task.parent, task.depth)?;
				}
				changed.push(task.id.clone());
				self.tasks.push(Record { updated_ms: now, ..*task });
			},
			Op::Ask { task, prompt, interrupt, join, resume, watch, note } => {
				let at = self.task(&task).ok_or(Refused::Unknown)?;
				if !fits(&prompt) || at.prompts.len() >= MAX_QUEUED {
					return Err(Refused::Prompt);
				}
				// One its user went on with took none, and is the parent's again.
				if at.state.ended() || at.taken {
					let (parent, depth) = (at.parent.clone(), at.depth);
					self.room(&parent, depth)?;
				}
				let at = self.find(&task)?;
				if interrupt {
					// What it is stopped for goes first, but for a prompt on its
					// way.
					let first = usize::from(!at.delivered && !at.state.ended());
					at.prompts.insert(first.min(at.prompts.len()), prompt);
				} else {
					at.prompts.push(prompt);
				}
				at.watched |= watch;
				at.note = note.map(noted).or_else(|| at.note.take());
				if at.state.ended() {
					at.renew();
					at.join = join;
					if resume.is_some() {
						at.users |= !at.launch;
						at.launch = true;
					}
					at.resume = resume;
				} else {
					at.interrupt |= interrupt;
				}
				at.updated_ms = now;
				changed.push(task);
			},
			Op::Watch { task, on, note } => {
				let at = self.find(&task)?;
				at.note = note.map(noted).or_else(|| at.note.take());
				if on && !at.watched {
					// Asked again: what it stands at now is news.
					at.told = None;
				} else if !on && at.told != Some(Notice::Approval) {
					// Nor does its parent hear how the chat goes on after its turn.
					at.told = None;
				}
				at.watched = on;
				changed.push(task);
			},
			Op::Cancel { task, known } => {
				let at = self.find(&task)?;
				if at.state.ended() && !at.prompts.is_empty() {
					// Only what was still to come is called off.
					at.prompts.clear();
					at.updated_ms = now;
					changed.push(task);
					return Ok(self.change(&changed, Vec::new()));
				}
				if !at.state.leads_to(State::Cancelled) {
					return Err(Refused::Illegal);
				}
				at.state = State::Cancelled;
				at.by_user = !known;
				at.left = None;
				at.prompts.clear();
				at.watched &= !known;
				at.updated_ms = now;
				at.ended_ms = Some(now);
				changed.push(task);
			},
			Op::Archive { task } => {
				if !self.find(&task)?.state.ended() {
					return Err(Refused::Illegal);
				}
				gone.push(task);
				self.forget(&gone);
			},
			Op::Mark { task, turn, mark } => {
				let at = self.turn(&task, turn)?;
				if at.delivered || at.state.ended() {
					return Err(Refused::Illegal);
				}
				at.mark = Some(mark);
				at.state = State::Starting;
				at.updated_ms = now;
				changed.push(task);
			},
			Op::Delivered { task, turn } => {
				let at = self.turn(&task, turn)?;
				if at.delivered || at.mark.is_none() || at.state.ended() {
					return Err(Refused::Illegal);
				}
				at.delivered = true;
				if !at.prompts.is_empty() {
					at.prompts.remove(0);
				}
				at.state = State::Running;
				at.updated_ms = now;
				changed.push(task);
			},
			Op::Step { task, turn, to, reason, error, by_user, left } => {
				let at = self.turn(&task, turn)?;
				if !at.state.leads_to(to) || (to == State::Failed) != reason.is_some() {
					return Err(Refused::Illegal);
				}
				at.state = to;
				at.reason = reason;
				at.error = error.filter(|_| to == State::Failed).map(|mut error| {
					error.truncate(error.floor_char_boundary(ERROR_LIMIT));
					error
				});
				at.by_user = by_user;
				at.stalled = false;
				at.updated_ms = now;
				if to == State::Running && at.told == Some(Notice::Approval) {
					// The next question is news again.
					at.told = None;
				}
				if to.ended() {
					at.ended_ms = Some(now);
					// What a turn others asked for left running is none of its
					// parent's, unless something of its own ran on before.
					let others = !at.watched && at.told.is_some();
					at.left = left.filter(|_| !others || at.left.is_some());
					let lost = matches!(
						reason,
						Some(
							Reason::Gone
								| Reason::LaunchTimeout
								| Reason::NotStarted
								| Reason::Unsupported
								| Reason::NotAllowed
						)
					);
					// What failed or was stopped says so before anything more goes
					// in: the prompts left wait for whoever goes on.
					let next = to == State::Done || at.interrupt;
					if lost {
						at.prompts.clear();
					} else if next && at.delivered && !at.prompts.is_empty() {
						at.renew();
					}
				}
				changed.push(task);
			},
			Op::Follow { task, turn, mark, user, watch } => {
				let at = self.turn(&task, turn)?;
				// One to be stopped for the next prompt makes way for that.
				let goes = at.state.ended() || (at.delivered && !at.interrupt);
				if !at.launch || !goes {
					return Err(Refused::Illegal);
				}
				at.follow(mark, user, watch);
				at.updated_ms = now;
				changed.push(task);
			},
			Op::Stall { task, turn, on } => {
				let at = self.turn(&task, turn)?;
				if at.state != State::Running {
					return Err(Refused::Illegal);
				}
				at.stalled = on;
				if !on && at.told == Some(Notice::Stalled) {
					at.told = None;
				}
				changed.push(task);
			},
			Op::Wake { wake } => {
				if wake.items.is_empty() || self.wake(&wake.parent).is_some() {
					return Err(Refused::Illegal);
				}
				self.wakes.push(wake);
			},
			Op::Woken { id } => {
				let at = self
					.wakes
					.iter()
					.position(|w| w.id == id)
					.ok_or(Refused::Unknown)?;
				let wake = self.wakes.remove(at);
				for item in wake.items {
					if let Ok(task) = self.turn(&item.task, item.turn) {
						task.told = Some(item.notice);
						task.watched &= !task.state.ended() || task.notice() != Some(item.notice);
						changed.push(item.task);
					}
				}
			},
		}
		gone.extend(self.prune(now));
		Ok(self.change(&changed, gone))
	}

	/// What changed: the tasks `changed`, and those `gone`.
	fn change(&self, changed: &[String], gone: Vec<String>) -> Change {
		let of = |task: &&Record| changed.contains(&task.id);
		Change {
			tasks: self.tasks.iter().filter(of).cloned().collect(),
			gone,
			wakes: self.wakes.clone(),
		}
	}

	/// Takes `change`, which another ledger made.
	pub(crate) fn take(&mut self, change: Change) {
		self.tasks.retain(|t| !change.gone.contains(&t.id));
		for task in change.tasks {
			match self.tasks.iter_mut().find(|t| t.id == task.id) {
				Some(at) => *at = task,
				None => self.tasks.push(task),
			}
		}
		self.wakes = change.wakes;
	}

	/// Forgets tasks past [`MAX_TASKS`], the oldest that ended first, and
	/// those abandoned; returns their ids.
	pub(crate) fn prune(&mut self, now: u64) -> Vec<String> {
		let mut gone: Vec<String> = self
			.tasks
			.iter()
			.filter(|t| now.saturating_sub(t.updated_ms) > ABANDONED_MS)
			.map(|t| t.id.clone())
			.collect();
		let over = (self.tasks.len() - gone.len()).saturating_sub(MAX_TASKS);
		let mut ended: Vec<(u64, &str)> = self
			.tasks
			.iter()
			.filter(|t| t.state.ended() && !gone.contains(&t.id))
			.map(|t| (t.ended_ms.unwrap_or(t.updated_ms), t.id.as_str()))
			.collect();
		ended.sort_unstable();
		let oldest: Vec<String> = ended
			.into_iter()
			.take(over)
			.map(|(_, id)| id.to_owned())
			.collect();
		gone.extend(oldest);
		if !gone.is_empty() {
			self.forget(&gone);
		}
		gone
	}

	/// Drops the tasks `gone` and what their parents were to be told of them.
	fn forget(&mut self, gone: &[String]) {
		self.tasks.retain(|t| !gone.contains(&t.id));
		self.wakes.retain_mut(|wake| {
			wake.items.retain(|item| !gone.contains(&item.task));
			!wake.items.is_empty()
		});
	}
}

/// `note` cut to what a ledger keeps of one.
fn noted(mut note: String) -> String {
	note.truncate(note.floor_char_boundary(NOTE_LIMIT));
	note
}

/// Whether `prompt` says something and is not too long.
pub(crate) fn fits(prompt: &str) -> bool {
	!prompt.trim().is_empty() && prompt.len() <= PROMPT_LIMIT
}

/// What a window asks the daemon about its ledger
/// ([`crate::daemon::wire::Request::Tasks`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub(crate) enum Ask {
	/// All of it, and each change from now on.
	List,
	/// A change.
	Change {
		/// The change.
		change: Op,
	},
	/// To be the one window working for `parent`, for [`LEASE`]; asking
	/// again renews it.
	Claim {
		/// The parent.
		parent: ChatRef,
	},
}

/// What the daemon says of its ledger
/// ([`crate::daemon::wire::Reply::Tasks`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "told", rename_all = "snake_case")]
pub(crate) enum Told {
	/// All of it.
	All {
		/// The ledger.
		ledger: Ledger,
		/// The machine's system (`std::env::consts::OS`): how commands are
		/// spelled in its agents' shells.
		#[serde(default)]
		os:     Option<String>,
	},
	/// What changed, whoever asked.
	Changed {
		/// The change.
		change: Change,
	},
	/// The window working for `parent` left: another may claim it.
	Freed {
		/// The parent.
		parent: ChatRef,
	},
	/// The request was granted.
	Done,
	/// It was not.
	Refused {
		/// Why.
		why: Refused,
	},
}

/// How long a claim lasts unless renewed.
pub(crate) const LEASE: std::time::Duration = std::time::Duration::from_secs(20);

#[cfg(test)]
mod tests {
	use super::*;

	const STATES: [State; 8] = [
		State::Queued,
		State::Starting,
		State::Running,
		State::AwaitingApproval,
		State::Offline,
		State::Done,
		State::Failed,
		State::Cancelled,
	];

	fn record(id: &str, parent: &str) -> Record {
		Record {
			id:         id.into(),
			chat:       ChatRef(format!("chat-{id}")),
			parent:     ChatRef(parent.into()),
			node:       String::new(),
			cwd:        PathBuf::from("/work"),
			agent:      "codex".into(),
			title:      id.into(),
			depth:      1,
			launch:     true,
			resume:     None,
			users:      false,
			state:      State::Queued,
			reason:     None,
			error:      None,
			by_user:    false,
			taken:      false,
			turn:       1,
			prompts:    vec!["go".into()],
			interrupt:  false,
			join:       None,
			mark:       None,
			delivered:  false,
			stalled:    false,
			watched:    true,
			told:       None,
			setup:      Setup::default(),
			note:       None,
			created_ms: 0,
			updated_ms: 0,
			ended_ms:   None,
			left:       None,
		}
	}

	fn add(ledger: &mut Ledger, task: Record) -> Result<Change, Refused> {
		ledger.apply(Op::Add { task: Box::new(task) }, 1)
	}

	fn step(ledger: &mut Ledger, turn: u32, to: State) -> Result<Change, Refused> {
		let reason = (to == State::Failed).then_some(Reason::AgentError);
		let (task, error, left) = ("a".into(), None, None);
		ledger.apply(Op::Step { task, turn, to, reason, error, by_user: false, left }, 2)
	}

	fn running(ledger: &mut Ledger) {
		add(ledger, record("a", "p")).unwrap();
		let mark = Op::Mark { task: "a".into(), turn: 1, mark: Mark::default() };
		ledger.apply(mark, 1).unwrap();
		ledger
			.apply(Op::Delivered { task: "a".into(), turn: 1 }, 1)
			.unwrap();
	}

	#[test]
	fn an_ended_turn_never_moves_and_no_state_goes_back_to_queued() {
		for from in STATES {
			assert!(!from.leads_to(State::Queued), "{from:?}");
			assert!(!from.leads_to(from), "{from:?}");
			for to in STATES {
				assert!(!(from.ended() && from.leads_to(to)), "{from:?} to {to:?}");
			}
		}
		let mut ledger = Ledger::default();
		running(&mut ledger);
		assert_eq!(step(&mut ledger, 1, State::Starting), Err(Refused::Illegal));
		step(&mut ledger, 1, State::Done).unwrap();
		let before = ledger.clone();
		for to in STATES {
			assert_eq!(step(&mut ledger, 1, to), Err(Refused::Illegal));
		}
		let cancel = Op::Cancel { task: "a".into(), known: true };
		assert_eq!(ledger.apply(cancel, 3), Err(Refused::Illegal));
		assert_eq!(ledger, before, "a refused change leaves no trace");
	}

	#[test]
	fn what_an_earlier_turn_reports_late_is_refused() {
		let mut ledger = Ledger::default();
		running(&mut ledger);
		step(&mut ledger, 1, State::Failed).unwrap();
		let ask = |prompt: &str| Op::Ask {
			task:      "a".into(),
			prompt:    prompt.into(),
			interrupt: false,
			join:      None,
			resume:    None,
			watch:     false,
			note:      None,
		};
		ledger.apply(ask("again"), 3).unwrap();
		let task = ledger.task("a").unwrap();
		assert_eq!((task.turn, task.state, task.reason), (2, State::Queued, None));
		assert_eq!(step(&mut ledger, 1, State::Done), Err(Refused::Stale));
		assert_eq!(ledger.task("a").unwrap().state, State::Queued);
	}

	#[test]
	fn a_queued_prompt_starts_the_next_turn_without_waking_the_parent() {
		let mut ledger = Ledger::default();
		running(&mut ledger);
		let ask = Op::Ask {
			task:      "a".into(),
			prompt:    "and then".into(),
			interrupt: false,
			join:      None,
			resume:    None,
			watch:     false,
			note:      None,
		};
		ledger.apply(ask, 2).unwrap();
		assert_eq!(ledger.task("a").unwrap().queued(), 1);
		step(&mut ledger, 1, State::Done).unwrap();
		let task = ledger.task("a").unwrap();
		assert_eq!((task.turn, task.state, task.queued()), (2, State::Queued, 0));
		assert_eq!(task.due(), None);
	}

	#[test]
	fn a_parent_hears_each_thing_once_and_a_new_question_again() {
		let mut ledger = Ledger::default();
		running(&mut ledger);
		let woken = |ledger: &mut Ledger, id: &str| {
			let notice = ledger.task("a").unwrap().due().expect("news");
			let items = vec![WakeItem { task: "a".into(), turn: 1, notice }];
			let wake = Wake { id: id.into(), parent: ChatRef("p".into()), items };
			ledger.apply(Op::Wake { wake: wake.clone() }, 3).unwrap();
			let twice = Op::Wake { wake: Wake { id: "other".into(), ..wake } };
			assert_eq!(ledger.apply(twice, 3), Err(Refused::Illegal), "one at a time");
			ledger.apply(Op::Woken { id: id.into() }, 3).unwrap();
			assert_eq!(ledger.task("a").unwrap().due(), None);
			notice
		};
		step(&mut ledger, 1, State::AwaitingApproval).unwrap();
		assert_eq!(woken(&mut ledger, "w1"), Notice::Approval);
		step(&mut ledger, 1, State::Offline).unwrap();
		step(&mut ledger, 1, State::AwaitingApproval).unwrap();
		assert_eq!(ledger.task("a").unwrap().due(), None, "the same question");
		step(&mut ledger, 1, State::Running).unwrap();
		step(&mut ledger, 1, State::AwaitingApproval).unwrap();
		assert_eq!(woken(&mut ledger, "w2"), Notice::Approval);
		step(&mut ledger, 1, State::Done).unwrap();
		assert_eq!(woken(&mut ledger, "w3"), Notice::Completed);
		assert!(!ledger.task("a").unwrap().watched, "a watch lasts one turn");
		assert!(!ledger.active(&ChatRef("p".into())));
	}

	#[test]
	fn a_task_goes_on_with_its_chat_as_another_turn() {
		let follow = |turn, user, watch| Op::Follow {
			task: "a".into(),
			turn,
			mark: Mark { prompts: 3, ..Mark::default() },
			user,
			watch,
		};
		let mut ledger = Ledger::default();
		add(&mut ledger, record("a", "p")).unwrap();
		assert_eq!(ledger.apply(follow(1, true, false), 1), Err(Refused::Illegal), "not begun");
		let mut ledger = Ledger::default();
		running(&mut ledger);
		step(&mut ledger, 1, State::Failed).unwrap();
		ledger.tasks[0].watched = false;
		ledger.tasks[0].told = Some(Notice::Failed);
		assert_eq!(ledger.apply(follow(2, true, false), 3), Err(Refused::Stale));
		ledger.apply(follow(1, true, true), 3).unwrap();
		let task = ledger.task("a").unwrap();
		assert_eq!((task.turn, task.state, task.reason), (2, State::Running, None));
		assert_eq!((task.ended_ms, task.told, task.watched), (None, None, true));
		assert!(task.taken && task.delivered);
		assert_eq!(task.mark.as_ref().map(|mark| mark.prompts), Some(3));
		step(&mut ledger, 2, State::Done).unwrap();
		assert_eq!(ledger.task("a").unwrap().due(), Some(Notice::Completed));
		// One it is told nothing of leaves what it knows, and the chat its
		// user's.
		ledger.tasks[0].watched = false;
		ledger.tasks[0].told = Some(Notice::Completed);
		ledger.apply(follow(2, false, false), 4).unwrap();
		step(&mut ledger, 3, State::Done).unwrap();
		let task = ledger.task("a").unwrap();
		assert_eq!((task.told, task.due(), task.taken), (Some(Notice::Completed), None, true));
		// Its parent's next prompt makes it the parent's again, and one that is
		// to stop the turn is not passed over.
		let ask = |interrupt| Op::Ask {
			task: "a".into(),
			prompt: "next".into(),
			interrupt,
			join: None,
			resume: None,
			watch: false,
			note: None,
		};
		ledger.apply(follow(3, true, false), 5).unwrap();
		ledger.apply(ask(true), 5).unwrap();
		assert_eq!(ledger.apply(follow(4, true, false), 5), Err(Refused::Illegal));
		step(&mut ledger, 4, State::Failed).unwrap();
		let task = ledger.task("a").unwrap();
		assert_eq!((task.turn, task.state, task.taken), (5, State::Queued, false));
		// A chat that was there before is its user's own.
		let mut ledger = Ledger::default();
		running(&mut ledger);
		ledger.tasks[0].launch = false;
		step(&mut ledger, 1, State::Done).unwrap();
		assert_eq!(ledger.apply(follow(1, true, false), 3), Err(Refused::Illegal));
	}

	#[test]
	fn a_task_tells_what_its_last_turn_left_running_until_it_goes_on() {
		let mut ledger = Ledger::default();
		running(&mut ledger);
		let left = Some(Left { jobs: 2, reply: Some("r1".into()) });
		let (task, reason, error) = (String::from("a"), None, None);
		let done = Op::Step { task, turn: 1, to: State::Done, reason, error, by_user: false, left };
		ledger.apply(done, 2).unwrap();
		assert_eq!(ledger.task("a").unwrap().left_running(), Some(2));
		// Another agent asks something of its chat, and it is cancelled then.
		ledger.tasks[0].watched = false;
		ledger.tasks[0].told = Some(Notice::Completed);
		let (task, mark) = (String::from("a"), Mark::default());
		let follow = Op::Follow { task, turn: 1, mark, user: false, watch: false };
		ledger.apply(follow, 3).unwrap();
		assert_eq!(ledger.task("a").unwrap().left_running(), None, "it is at work");
		ledger
			.apply(Op::Cancel { task: "a".into(), known: false }, 4)
			.unwrap();
		assert_eq!(ledger.task("a").unwrap().left_running(), None);
	}

	#[test]
	fn a_parent_that_stops_watching_a_task_hears_of_no_later_turn_either() {
		let watch = |on| Op::Watch { task: "a".into(), on, note: None };
		let mut ledger = Ledger::default();
		running(&mut ledger);
		step(&mut ledger, 1, State::AwaitingApproval).unwrap();
		ledger.tasks[0].told = Some(Notice::Approval);
		ledger.apply(watch(false), 3).unwrap();
		assert!(ledger.task("a").unwrap().asked_parent(), "it was asked all the same");
		step(&mut ledger, 1, State::Done).unwrap();
		ledger.tasks[0].told = Some(Notice::Completed);
		ledger.apply(watch(false), 4).unwrap();
		assert_eq!(ledger.task("a").unwrap().told, None);
	}

	#[test]
	fn tasks_their_user_went_on_with_take_no_room() {
		let mut ledger = Ledger::default();
		running(&mut ledger);
		for n in 1..MAX_RUNNING {
			add(&mut ledger, record(&n.to_string(), "p")).unwrap();
		}
		assert_eq!(add(&mut ledger, record("over", "p")), Err(Refused::Running));
		let mark = Mark::default();
		let follow = Op::Follow { task: "a".into(), turn: 1, mark, user: true, watch: false };
		ledger.apply(follow, 2).unwrap();
		add(&mut ledger, record("over", "p")).unwrap();
		// Asked again it is the parent's, and there is none left for it.
		let ask = Op::Ask {
			task:      "a".into(),
			prompt:    "x".into(),
			interrupt: false,
			join:      None,
			resume:    None,
			watch:     false,
			note:      None,
		};
		assert_eq!(ledger.apply(ask, 3), Err(Refused::Running));
	}

	#[test]
	fn depth_and_running_tasks_are_limited_and_ended_ones_make_room() {
		let mut ledger = Ledger::default();
		let deep = Record { depth: MAX_DEPTH + 1, ..record("deep", "p") };
		assert_eq!(add(&mut ledger, deep), Err(Refused::Depth));
		add(&mut ledger, record("a", "p")).unwrap();
		for n in 1..MAX_RUNNING {
			add(&mut ledger, record(&n.to_string(), "p")).unwrap();
		}
		assert_eq!(add(&mut ledger, record("over", "p")), Err(Refused::Running));
		add(&mut ledger, record("other", "q")).unwrap();
		ledger
			.apply(Op::Cancel { task: "a".into(), known: true }, 2)
			.unwrap();
		add(&mut ledger, record("over", "p")).unwrap();
		let ask = Op::Ask {
			task:      "a".into(),
			prompt:    "x".into(),
			interrupt: false,
			join:      None,
			resume:    None,
			watch:     false,
			note:      None,
		};
		assert_eq!(ledger.apply(ask, 3), Err(Refused::Running), "asking again takes room too");
		assert!(ledger.task("a").unwrap().prompts.is_empty());
		for n in 0..MAX_RUNNING_TOTAL {
			let _ = add(&mut ledger, record(&format!("t{n}"), &format!("p{n}")));
		}
		assert_eq!(add(&mut ledger, record("full", "z")), Err(Refused::Total));
	}

	#[test]
	fn the_oldest_ended_tasks_are_forgotten_and_running_ones_stay() {
		let mut ledger = Ledger::default();
		add(&mut ledger, record("runs", "p")).unwrap();
		let mut gone = Vec::new();
		for n in 0..MAX_TASKS + 5 {
			let ended = Record {
				state: State::Done,
				watched: false,
				ended_ms: Some(n as u64),
				..record(&format!("d{n}"), "p")
			};
			gone.extend(add(&mut ledger, ended).unwrap().gone);
		}
		assert_eq!(ledger.tasks.len(), MAX_TASKS);
		assert_eq!(gone, ["d0", "d1", "d2", "d3", "d4", "d5"]);
		assert!(ledger.task("runs").is_some());
	}
}
