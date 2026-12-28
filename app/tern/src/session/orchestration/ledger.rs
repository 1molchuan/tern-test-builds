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

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::api::{ChatRef, Reason, State};

/// How deep agents may call agents: the ones a main agent calls may call
/// others, which may call none.
pub(crate) const MAX_DEPTH: u8 = 2;

/// How many tasks of one parent run at once.
pub(crate) const MAX_RUNNING: usize = 8;

/// How many tasks run at once on one ledger.
pub(crate) const MAX_RUNNING_TOTAL: usize = 32;

/// How many tasks a ledger remembers; the oldest that ended go first.
pub(crate) const MAX_TASKS: usize = 200;

/// The most bytes of one prompt.
pub(crate) const PROMPT_LIMIT: usize = 256 << 10;

/// The most bytes of why an agent did not start.
pub(crate) const ERROR_LIMIT: usize = 2 << 10;

/// How many prompts wait behind a turn.
pub(crate) const MAX_QUEUED: usize = 16;

/// How long a task nobody moved is kept though it never ended.
const ABANDONED_MS: u64 = 30 * 24 * 60 * 60 * 1000;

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
	/// When it was created, in Unix milliseconds.
	pub created_ms: u64,
	/// When it last changed.
	pub updated_ms: u64,
	/// When its turn ended.
	#[serde(default)]
	pub ended_ms:   Option<u64>,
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

	/// What its parent is still to be woken for.
	pub(crate) fn due(&self) -> Option<Notice> {
		self
			.notice()
			.filter(|&notice| self.watched && self.told != Some(notice))
	}

	/// Prompts waiting behind the current one.
	#[cfg(native)]
	pub(crate) fn queued(&self) -> usize {
		self
			.prompts
			.len()
			.saturating_sub(usize::from(!self.delivered))
	}

	/// Starts the next turn on the prompts left.
	fn renew(&mut self) {
		self.turn += 1;
		self.state = State::Queued;
		self.reason = None;
		self.error = None;
		self.by_user = false;
		self.interrupt = false;
		self.join = None;
		self.mark = None;
		self.delivered = false;
		self.stalled = false;
		self.told = None;
		self.ended_ms = None;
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
		/// Wake the parent as the turn ends; false leaves that as it is.
		watch:     bool,
	},
	/// Wake the parent as the turn ends, or not.
	Watch {
		/// The task.
		task: String,
		/// Whether to.
		on:   bool,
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
	/// turn: what comes late is refused.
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

	/// Whether `parent` may run one more task `depth` calls deep.
	pub(crate) fn room(&self, parent: &ChatRef, depth: u8) -> Result<(), Refused> {
		if depth == 0 || depth > MAX_DEPTH {
			return Err(Refused::Depth);
		}
		let running = || self.tasks.iter().filter(|t| !t.state.ended());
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
			Op::Ask { task, prompt, interrupt, join, watch } => {
				let at = self.task(&task).ok_or(Refused::Unknown)?;
				if !fits(&prompt) || at.prompts.len() >= MAX_QUEUED {
					return Err(Refused::Prompt);
				}
				if at.state.ended() {
					let (parent, depth) = (at.parent.clone(), at.depth);
					self.room(&parent, depth)?;
				}
				let at = self.find(&task)?;
				at.prompts.push(prompt);
				at.watched |= watch;
				if at.state.ended() {
					at.renew();
					at.join = join;
				} else {
					at.interrupt |= interrupt;
				}
				at.updated_ms = now;
				changed.push(task);
			},
			Op::Watch { task, on } => {
				let at = self.find(&task)?;
				if on && !at.watched {
					// Asked again: what it stands at now is news.
					at.told = None;
				}
				at.watched = on;
				changed.push(task);
			},
			Op::Cancel { task, known } => {
				let at = self.find(&task)?;
				if !at.state.leads_to(State::Cancelled) {
					return Err(Refused::Illegal);
				}
				at.state = State::Cancelled;
				at.by_user = !known;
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
			Op::Step { task, turn, to, reason, error, by_user } => {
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
					if lost {
						at.prompts.clear();
					} else if at.delivered && !at.prompts.is_empty() {
						at.renew();
					}
				}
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
		Ok(Change {
			tasks: self
				.tasks
				.iter()
				.filter(|t| changed.contains(&t.id))
				.cloned()
				.collect(),
			gone,
			wakes: self.wakes.clone(),
		})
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
			state:      State::Queued,
			reason:     None,
			error:      None,
			by_user:    false,
			turn:       1,
			prompts:    vec!["go".into()],
			interrupt:  false,
			join:       None,
			mark:       None,
			delivered:  false,
			stalled:    false,
			watched:    true,
			told:       None,
			created_ms: 0,
			updated_ms: 0,
			ended_ms:   None,
		}
	}

	fn add(ledger: &mut Ledger, task: Record) -> Result<Change, Refused> {
		ledger.apply(Op::Add { task: Box::new(task) }, 1)
	}

	fn step(ledger: &mut Ledger, turn: u32, to: State) -> Result<Change, Refused> {
		let reason = (to == State::Failed).then_some(Reason::AgentError);
		ledger.apply(Op::Step { task: "a".into(), turn, to, reason, error: None, by_user: false }, 2)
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
			watch:     false,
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
			watch:     false,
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
			watch:     false,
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
