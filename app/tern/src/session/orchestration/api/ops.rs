//! The operations behind `tern agents` and what they answer ([`super`]).

mod kept;
mod remote;
use std::{fmt::Write as _, path::PathBuf};

pub(crate) use kept::Kept;
pub(in crate::session) use remote::Inquiry;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stencil_i18n::{Arg, tr};

use super::{
	super::{
		ledger::{self, Mark, Op, Record, Refused, Setup},
		tasks,
	},
	ChatRef, Reason, State,
};
pub(crate) use crate::attention::Effect;
use crate::{
	attention::{self, Answer, Asked, Prompt, PromptAction, Request},
	daemon::agents::Operation,
	needs,
	plugins::ops::agents::{self, ChatTurn},
	session::{
		Pane, Session,
		hosts::{self, HostId, HostState, LOCAL},
		orchestration::defaults::DelegateOther,
		shell_events::SessionHandle,
		webdata,
	},
	settings::agents::valid_id,
};

impl ChatRef {
	/// The reference as commands spell it.
	pub(crate) fn as_str(&self) -> &str {
		&self.0
	}
}

/// Who asks for an operation, and from where: what a reference means depends
/// on both.
#[derive(Clone, Copy, Debug)]
pub(crate) struct By<'a> {
	/// The machine it asks from.
	pub home: HostId,
	/// Its chat; `None` for the user, who may act on every task.
	pub me:   Option<&'a ChatRef>,
}

impl By<'_> {
	/// The user, in this window.
	pub(crate) const USER: Self = By { home: LOCAL, me: None };

	/// Whether it started `task`; the user has every task.
	fn owns(&self, task: &Record) -> bool {
		self.me.is_none_or(|me| *me == task.parent)
	}
}

/// What a reference names.
enum Named {
	/// A task of this machine's ledger.
	Task(HostId, Box<Record>),
	/// The open chat in this pane, no task.
	Chat(u64),
}

/// A machine agents can start on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Node {
	/// What the window calls it.
	pub name:      String,
	/// What [`Start::node`] takes for it: the name while only it has that
	/// one, else the address.
	pub host:      String,
	/// Its stable address, which [`Start::node`] takes too (`local` for the
	/// window's own machine).
	pub address:   String,
	/// Whether it is the window's own machine.
	pub local:     bool,
	/// Whether it is connected now; agents start only on a connected one.
	pub connected: bool,
	/// Whether its daemon keeps the tasks started from its chats. When it
	/// is too old to, they last only as long as this window.
	pub persists:  bool,
	/// The agents it can run.
	pub agents:    Vec<AgentKind>,
	/// The folders its open blocks work in, the one used last first: where a
	/// task may run ([`Start::cwd`]).
	pub folders:   Vec<PathBuf>,
}

/// An agent a [`Node`] can run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct AgentKind {
	/// Its id, which [`Start::agent`] takes (`claude`).
	pub id:   String,
	/// Its display name.
	pub name: String,
	/// What it can be started with, once its machine saw a chat of it.
	#[serde(flatten, skip_serializing_if = "Option::is_none")]
	pub with: Option<Offer>,
}

/// What an [`AgentKind`] can be started with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Offer {
	/// Its models.
	pub model:   Choices,
	/// Its permission modes.
	pub mode:    Choices,
	/// Its reasoning efforts, as its last model had them.
	pub effort:  Choices,
	/// Its other options.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub options: Vec<DelegateOther>,
}

/// The values of a setting, by id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Choices {
	/// What it is unless [`Start::setup`] says otherwise; `None`: the
	/// agent's own.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub default: Option<String>,
	/// Every one.
	pub choices: Vec<String>,
}

/// One delegated request: a chat a main agent started, or one it wrote to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Task {
	/// Its id.
	pub id:         String,
	/// The chat that works on it.
	pub chat:       ChatRef,
	/// The chat that asked for it.
	pub parent:     ChatRef,
	/// The machine it runs on, as [`Start::node`] takes it ([`Node::host`]).
	pub host:       String,
	/// That machine's address ([`Node::address`]).
	pub node:       String,
	/// Its working directory.
	pub cwd:        PathBuf,
	/// Where it works instead, in the worktree made for it.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub checkout:   Option<PathBuf>,
	/// The agent's id; empty for a chat that was already open and does not
	/// say.
	pub agent:      String,
	/// Its name.
	pub title:      String,
	/// Where its current turn stands.
	pub state:      State,
	/// Why it failed.
	pub reason:     Option<Reason>,
	/// How many prompts it has been given, the current one included.
	pub turn:       u32,
	/// Prompts waiting for the current turn to end.
	pub queued:     usize,
	/// Whether its parent is woken when the turn ends.
	pub watched:    bool,
	/// How many commands its agent left running in the background as the turn
	/// ended, if any.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub background: Option<u32>,
	/// Whether the parent's daemon keeps it ([`Node::persists`]).
	pub persists:   bool,
	/// What its chat was started with.
	#[serde(default, skip_serializing_if = "Setup::is_empty")]
	pub setup:      Setup,
	/// What its parent is reminded of as it is woken.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub note:       Option<String>,
	/// When it was created, in Unix milliseconds.
	pub created_ms: u64,
	/// When its state last changed.
	pub updated_ms: u64,
	/// When its current turn ended.
	pub ended_ms:   Option<u64>,
}

/// What [`start`] launches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Start {
	/// The machine: its name or address, `None` for the parent's own.
	pub node:   Option<String>,
	/// The directory; `None` for the parent's, or on another machine its
	/// last active one.
	pub cwd:    Option<PathBuf>,
	/// The agent's id ([`AgentKind::id`]).
	pub agent:  String,
	/// The task's name; `None` takes the prompt's first line.
	pub title:  Option<String>,
	/// The first prompt.
	pub prompt: String,
	/// Wake the parent when the turn ends.
	pub watch:  bool,
	/// The model, mode and so on, and the worktree.
	pub setup:  Setup,
	/// What to remind the parent of then.
	pub note:   Option<String>,
}

/// An open chat, task or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ChatView {
	/// Its reference.
	pub id:     ChatRef,
	/// The same, as a [`Task`] has it.
	pub chat:   ChatRef,
	/// The chat that opened it.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub parent: Option<ChatRef>,
	/// The machine it runs on, as [`Task::host`].
	pub host:   String,
	/// That machine's address.
	pub node:   String,
	/// Its working directory.
	pub cwd:    PathBuf,
	/// The agent's id, where it is known.
	pub agent:  String,
	/// Its name.
	pub title:  String,
	/// How it stands.
	pub state:  Standing,
	/// The model it shows.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub model:  Option<String>,
	/// The task it works on, or did last.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub task:   Option<String>,
}

/// How a [`ChatView`] stands, in the words of [`State`] where they fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Standing {
	/// It waits for a prompt.
	Idle,
	/// It works.
	Running,
	/// It waits for an approval or an answer.
	AwaitingApproval,
	/// Its machine is out of reach.
	Offline,
	/// Its program ended.
	Exited,
}

/// What an operation came to: the task it was about, or a chat that is none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub(crate) enum Shown {
	/// The task.
	Task(Task),
	/// The chat.
	Chat(ChatView),
}

/// What a chat that is no task reads as.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct ChatReading {
	/// Its reference.
	chat:      ChatRef,
	/// The chat.
	info:      ChatView,
	/// Its last reply.
	reply:     Option<String>,
	/// Whether [`Self::reply`] is cut to [`REPLY_LIMIT`].
	truncated: bool,
	/// What the agent waits for the answer to.
	question:  Option<Question>,
	/// Who answers it, when not the caller.
	note:      Option<String>,
}

/// Some turns of a chat, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Excerpt {
	/// The task the chat works on, when it is one.
	#[serde(skip_serializing_if = "Option::is_none")]
	task:      Option<Task>,
	/// The turns.
	turns:     Vec<ChatTurn>,
	/// How many the chat has in all.
	total:     usize,
	/// Whether some of the text was cut to fit [`TURNS_LIMIT`].
	truncated: bool,
	/// Whether the chat was put away.
	#[serde(skip_serializing_if = "std::ops::Not::not")]
	archived:  bool,
}

/// The most bytes of text the turns of one answer hold.
const TURNS_LIMIT: usize = 256 << 10;
/// How many turns are read unless asked otherwise.
const TURNS_LAST: usize = 10;
/// The most turns of one answer.
const TURNS_MAX: usize = 50;

/// How [`send`] treats a turn under way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Delivery {
	/// Send once the turn ends.
	#[default]
	Queue,
	/// A message from the user or the task's owner into its current turn.
	Steer,
	/// Stop the turn first.
	Interrupt,
}

impl Delivery {
	pub(crate) const fn requested(
		mode: Option<crate::daemon::agents::SendMode>,
		interrupt: bool,
	) -> Self {
		use crate::daemon::agents::SendMode;
		match (mode, interrupt) {
			(_, true) => Self::Interrupt,
			(Some(SendMode::Steer), false) => Self::Steer,
			_ => Self::Queue,
		}
	}
}

/// A task with what its chat shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Reading {
	/// The task.
	pub task:      Task,
	/// All the agent said in the current turn so far; `None` before it said
	/// anything, or while its chat is out of reach.
	pub reply:     Option<String>,
	/// Whether [`Self::reply`] is cut to [`REPLY_LIMIT`], from its start.
	pub truncated: bool,
	/// The last of it alone, after the last of its work: what the user is
	/// shown.
	#[serde(skip)]
	pub last:      Option<String>,
	/// What the agent waits for the answer to.
	pub question:  Option<Question>,
	/// Why the agent did not start ([`Reason::NotStarted`]) or went away, as
	/// its chat or program said.
	pub error:     Option<String>,
	/// What the task's reason means for its parent, and what its agent left
	/// running, where that needs saying.
	pub note:      Option<String>,
}

/// The latest turns of a chat, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct History {
	/// The task the chat works on, when it is one.
	pub task:      Option<Task>,
	/// What was said in them.
	pub messages:  Vec<Message>,
	/// How many turns the chat shows in all.
	pub turns:     usize,
	/// Whether the oldest of [`Self::messages`] were cut to fit
	/// [`REPLY_LIMIT`].
	pub truncated: bool,
}

/// A prompt or a reply of a [`History`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Message {
	/// Who said it.
	pub role: Role,
	/// What.
	pub text: String,
}

/// Who a [`Message`] is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Role {
	/// Whoever prompts the agent: its user, or the agent that called it.
	User,
	/// The agent.
	Assistant,
}

/// The most bytes of a reply [`read`] returns.
pub(crate) const REPLY_LIMIT: usize = 64 << 10;

/// An approval or question an agent waits on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Question {
	/// Which request it is ([`attention::Request::id`]): [`answer`] takes an
	/// answer only for the one it was given to.
	pub request:  String,
	/// What it asks, in full.
	pub text:     String,
	/// The command, the changes and whatever else comes with it, in full.
	pub detail:   Option<String>,
	/// Whether text and detail are all of it, as its chat says.
	pub complete: bool,
	/// Whether they are all there is to go by ([`attention::Request::known`]).
	/// When not, it can be allowed only in its own chat.
	#[serde(skip)]
	pub known:    bool,
	/// The answers it takes; empty when only its own chat can answer, or it
	/// takes [`Reply::Answers`].
	pub options:  Vec<Choice>,
	/// Every question of it, where all are answered at once
	/// ([`Reply::Answers`]).
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub form:     Vec<Asked>,
}

impl Question {
	/// Adds to a wake what it asks and how to answer it, a line each.
	pub(in crate::session::orchestration) fn brief(&self, out: &mut String) {
		let line = tasks::one_line;
		let _ = write!(out, "\n  request {}: {}", self.request, line(&self.text));
		if let Some(detail) = self.detail.as_deref().filter(|_| self.form.is_empty()) {
			let _ = write!(out, " | {}", line(detail));
		}
		if !self.options.is_empty() {
			let options: Vec<String> = self
				.options
				.iter()
				.map(|option| format!("{} ({})", option.id, line(&option.label)))
				.collect();
			let _ = write!(out, "\n  options: {}", options.join(", "));
		} else if self.form.is_empty() {
			let _ = write!(out, "\n  {}", tr!("stage.tasks.wake_own_chat"));
		}
		if self.form.len() > 1 || self.options.is_empty() {
			for (at, asked) in self.form.iter().enumerate() {
				let _ = write!(out, "\n  {}. {}", at + 1, line(&asked.question));
				let choices: Vec<String> = asked.choices.iter().map(|c| line(&c.label)).collect();
				if !choices.is_empty() {
					let _ = write!(out, " [{}]", choices.join(" / "));
				}
			}
		}
	}
}

/// One answer a [`Question`] takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Choice {
	/// Its id, which [`Reply::Option`] takes (`allow-once`, `deny`, `opt:0`).
	pub id:     String,
	/// Its label.
	pub label:  String,
	/// What giving it does.
	pub effect: Effect,
}

/// An answer to a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
	/// The choice with this id ([`Choice::id`]).
	Option(String),
	/// The choice with this label, ignoring case, else the answer in other
	/// words to a question that takes them.
	Text(String),
	/// The choice that allows it once, else the first that allows it.
	Primary,
	/// For each question of [`Question::form`] the labels picked, or the
	/// answer in other words.
	Answers(Vec<Vec<String>>),
	/// The choice that turns it down, and why.
	Refuse {
		/// The choice's id, unless there is only one.
		option: Option<String>,
		/// What the agent is told.
		why:    String,
	},
}

impl From<crate::daemon::agents::Answer> for Reply {
	fn from(answer: crate::daemon::agents::Answer) -> Self {
		use crate::daemon::agents::Answer as Said;
		match answer {
			Said::Option(id) => Self::Option(id),
			Said::Text(text) => Self::Text(text),
			Said::Primary => Self::Primary,
			Said::Answers(answers) => Self::Answers(answers),
			Said::Refuse { option, why } => Self::Refuse { option, why },
		}
	}
}

/// Why an operation was refused. Its text is ready to show.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
	/// The caller's pane runs no agent.
	#[error("{}", tr!("stage.tasks.no_chat"))]
	NoChat,
	/// Nothing goes by this reference.
	#[error("{}", tr!("stage.tasks.unknown", reference = Arg::display(.0)))]
	Unknown(String),
	/// More than one task or chat starts with this reference.
	#[error("{}", tr!("stage.tasks.ambiguous", reference = Arg::display(.0)))]
	Ambiguous(String),
	/// The task belongs to another agent.
	#[error("{}", tr!("stage.tasks.not_yours", reference = Arg::display(.0)))]
	NotYours(String),
	/// No machine goes by this name.
	#[error("{}", tr!("stage.tasks.unknown_node", node = Arg::display(.0)))]
	UnknownNode(String),
	/// The machine is not connected.
	#[error("{}", tr!("stage.tasks.disconnected", node = Arg::display(.0)))]
	Disconnected(String),
	/// The machine has no such agent.
	#[error("{}", tr!("stage.tasks.unknown_agent", agent = Arg::display(.0)))]
	UnknownAgent(String),
	/// The prompt is blank or too long.
	#[error("{}", tr!("stage.tasks.bad_prompt"))]
	BadPrompt,
	/// Agents called by agents may call no further ones.
	#[error("{}", tr!("stage.tasks.too_deep", limit = Arg::display(.0)))]
	TooDeep(u8),
	/// Too many tasks run at once.
	#[error("{}", tr!("stage.tasks.too_many", limit = Arg::display(.0)))]
	TooMany(usize),
	/// The turn already ended.
	#[error("{}", tr!("stage.tasks.ended"))]
	Ended,
	/// The task, or one its agent started, is still at work.
	#[error("{}", tr!("stage.tasks.still_working"))]
	Working,
	/// The agent waits for no answer.
	#[error("{}", tr!("stage.tasks.no_question"))]
	NoQuestion,
	/// The question takes no such answer.
	#[error("{}", tr!("stage.tasks.bad_answer", answer = Arg::display(.0)))]
	BadAnswer(String),
	/// What is asked is not the request that was answered.
	#[error("{}", tr!("stage.tasks.replaced"))]
	Replaced,
	/// Not all of what is asked is known, so it can only be refused.
	#[error("{}", tr!("stage.tasks.incomplete"))]
	Incomplete,
	/// Agents of this machine may only call each other
	/// ([`Session::may_reach`]).
	#[error("{}", tr!("stage.tasks.withheld", machine = Arg::display(.0)))]
	Withheld(String),
	/// This machine is kept from agents of others ([`Session::may_reach`]).
	/// For the user alone: to such an agent it is [`Self::UnknownNode`].
	#[error("{}", tr!("stage.tasks.private", machine = Arg::display(.0)))]
	Private(String),
	/// The agent has no such model.
	#[error("{}", tr!("stage.tasks.unknown_model", model = Arg::display(.0), models = Arg::display(.1)))]
	UnknownModel(String, String),
	/// The agent has no models to choose from.
	#[error("{}", tr!("stage.tasks.fixed_model"))]
	FixedModel,
	/// The chat takes no commands now.
	#[error("{}", tr!("stage.tasks.not_ready"))]
	NotReady,
	/// The Tern on this machine does not know how to do that yet.
	#[error("{}", tr!("stage.tasks.too_old", machine = Arg::display(.0)))]
	TooOld(String),
	/// This value of a [`Setup`] is no good, or its agent takes none.
	#[error("{}", tr!("stage.tasks.bad_setup", value = Arg::display(.0)))]
	BadSetup(String),
	/// The agent offers no such model or mode, but these.
	#[error("{}", tr!("stage.tasks.unknown_choice", value = Arg::display(.0), choices = Arg::display(.1)))]
	UnknownChoice(String, String),
	/// The request was turned down, but the agent could not be told why.
	#[error("{}", tr!("stage.tasks.untold"))]
	Untold,
	/// The user answers approvals themself
	/// ([`answer_approvals`](crate::settings::agents::AgentSettings::answer_approvals)).
	#[error("{}", tr!("stage.tasks.user_answers"))]
	UsersToAnswer,
	/// The chat, or the daemon that keeps the task, is out of reach.
	#[error("{}", tr!("stage.tasks.unreachable"))]
	Unreachable,
	/// The chat slept, and shows what was said once it is awake.
	#[error("{}", tr!("stage.tasks.asleep"))]
	Asleep,
}

impl From<Refused> for Error {
	fn from(why: Refused) -> Self {
		match why {
			Refused::Depth => Self::TooDeep(ledger::MAX_DEPTH),
			Refused::Running => Self::TooMany(ledger::MAX_RUNNING),
			Refused::Total => Self::TooMany(ledger::MAX_RUNNING_TOTAL),
			Refused::Prompt => Self::BadPrompt,
			Refused::Illegal | Refused::Stale => Self::Ended,
			Refused::Unknown | Refused::Claimed | Refused::Malformed => Self::Unreachable,
		}
	}
}

/// The reference of the chat in pane `pane` (the window's id for it), given
/// one if it has none yet: how a command run in a pane becomes a
/// caller ([`By::me`]).
///
/// # Errors
/// [`Error::NoChat`] when the pane is gone or runs no agent.
pub(crate) fn chat_ref(session: &mut Session, pane: u64) -> Result<ChatRef, Error> {
	session.refer(pane).ok_or(Error::NoChat)
}

/// The machines agents of `home` may use, their own first, with the agents
/// each can run.
pub(crate) fn nodes(session: &Session, home: HostId) -> Vec<Node> {
	let mut hosts: Vec<_> = session
		.hosts()
		.iter()
		.filter(|h| session.may_reach(home, h.id))
		.collect();
	hosts.sort_by_key(|h| h.id != home);
	hosts
		.into_iter()
		.map(|host| Node {
			name:      host.name.clone(),
			host:      session.called_from(home, host.id),
			address:   if host.id == home {
				String::from("local")
			} else {
				session.address_from(home, host.id)
			},
			local:     host.id == home,
			connected: host.link.state == HostState::Connected,
			persists:  session.keeps_tasks(host.id),
			agents:    session
				.available_agents(host)
				.into_iter()
				.map(|(id, name)| AgentKind { with: session.offered(host.id, &id), id, name })
				.collect(),
			folders:   folders(session, host.id),
		})
		.collect()
}

/// How many folders of a machine agents are told of.
const FOLDERS: usize = 12;

/// The folders `host`'s blocks work in, the one used last first.
fn folders(session: &Session, host: HostId) -> Vec<PathBuf> {
	let mut panes: Vec<&Pane> = session
		.panes
		.iter()
		.filter(|p| hosts::host_of(p.id) == host && p.body.is_program())
		.collect();
	panes.sort_by_key(|p| std::cmp::Reverse(session.focus_recency(p.id)));
	let mut folders: Vec<PathBuf> = Vec::new();
	for pane in panes {
		let dir = &pane.dir.path;
		if !dir.as_os_str().is_empty() && !folders.contains(dir) && folders.len() < FOLDERS {
			folders.push(dir.clone());
		}
	}
	folders
}

/// Fails unless agents of `home` may start agents on `node` and tell them
/// what to do.
fn reaches(session: &Session, home: HostId, node: HostId) -> Result<(), Error> {
	if session.may_reach(home, node) {
		return Ok(());
	}
	leaves(session, home)?;
	let name = session.host(node).map_or_default(|h| h.name.clone());
	Err(Error::Private(name))
}

/// Fails unless agents of `home` may use other machines.
fn leaves(session: &Session, home: HostId) -> Result<(), Error> {
	if session.may_leave(home) {
		return Ok(());
	}
	let name = session.host(home).map_or_default(|h| h.name.clone());
	Err(Error::Withheld(name))
}

/// Launches an agent for the one that asks and gives it its prompt once it is
/// ready. The focus stays where it is.
///
/// # Errors
/// When the parent, machine, agent, prompt or setup is no good, or a limit on
/// depth or running tasks is reached; nothing starts then.
pub(crate) fn start(session: &mut Session, by: By<'_>, start: Start) -> Result<Task, Error> {
	let Start { node, cwd, agent, title, prompt, watch, setup, note } = start;
	let (home, parent) = (by.home, by.me.ok_or(Error::NoChat)?);
	let at = node_from(session, home, node.as_deref())?;
	reaches(session, home, at)?;
	let pane = session
		.chat_on(home, parent)
		.ok_or_else(|| Error::Unknown(parent.to_string()))?;
	let host = session.host(at).ok_or(Error::Unreachable)?;
	if host.link.state != HostState::Connected {
		return Err(Error::Disconnected(host.name.clone()));
	}
	let agent = agent_called(&session.available_agents(host), &agent)
		.filter(|id| valid_id(id))
		.ok_or(Error::UnknownAgent(agent))?;
	if !ledger::fits(&prompt) {
		return Err(Error::BadPrompt);
	}
	let setup = session.checked_setup(home, at, &agent, setup)?;
	takes_note(session, home, note.as_ref())?;
	let cwd = match cwd {
		Some(dir) => Session::task_path(at, &dir),
		None => session.task_dir(pane, at),
	};
	let title = title
		.map(|t| tasks::title_of(&t))
		.filter(|t| !t.is_empty())
		.unwrap_or_else(|| tasks::title_of(&prompt));
	let task = Record {
		cwd,
		agent,
		launch: true,
		setup,
		note,
		..record(session, home, at, parent, ChatRef(webdata::space_key()), title, prompt, watch)
	};
	add(session, home, task)
}

/// Fails when the ledger of `home` would drop `note`.
fn takes_note(session: &Session, home: HostId, note: Option<&String>) -> Result<(), Error> {
	if note.is_none() || session.takes_setups(home) {
		return Ok(());
	}
	Err(Error::TooOld(session.host(home).map_or_default(|h| h.name.clone())))
}

/// The one of `agents` (id and display name) `spec` means: by its id, else by
/// either however it is written (`claude-code` is Claude Code).
fn agent_called(agents: &[(String, String)], spec: &str) -> Option<String> {
	let plain = |name: &str| -> String {
		name
			.chars()
			.filter(|c| c.is_alphanumeric())
			.flat_map(char::to_lowercase)
			.collect()
	};
	let named = plain(spec);
	agents
		.iter()
		.find(|(id, _)| id == spec)
		.or_else(|| {
			agents
				.iter()
				.find(|(id, name)| [id, name].iter().any(|called| plain(called) == named))
		})
		.map(|(id, _)| id.clone())
}

/// A task of `parent`'s, whose ledger `home`'s machine has, for `chat` on
/// `at`.
fn record(
	session: &Session,
	home: HostId,
	at: HostId,
	parent: &ChatRef,
	chat: ChatRef,
	title: String,
	prompt: String,
	watched: bool,
) -> Record {
	Record {
		id: tasks::short_key(),
		chat,
		parent: parent.clone(),
		node: session.node_key(home, at),
		cwd: PathBuf::new(),
		agent: String::new(),
		title,
		depth: session.depth_on(home, parent).saturating_add(1),
		launch: false,
		resume: None,
		users: false,
		state: State::Queued,
		reason: None,
		error: None,
		by_user: false,
		taken: false,
		turn: 1,
		prompts: vec![prompt],
		interrupt: false,
		join: None,
		mark: None,
		delivered: false,
		stalled: false,
		watched,
		told: None,
		setup: Setup::default(),
		note: None,
		created_ms: session.tasks_unix_ms(),
		updated_ms: 0,
		ended_ms: None,
		left: None,
	}
}

/// Adds `task` to `home`'s ledger and sets it going.
fn add(session: &mut Session, home: HostId, task: Record) -> Result<Task, Error> {
	let id = task.id.clone();
	session.change_task(home, Op::Add { task: Box::new(task) })?;
	session.drive_tasks();
	view(session, home, &id)
}

/// Task `id` of `home`'s ledger as it stands.
fn view(session: &Session, home: HostId, id: &str) -> Result<Task, Error> {
	session
		.task_records()
		.find(|(host, task)| *host == home && task.id == id)
		.map(|(host, task)| session.task_view(host, task))
		.ok_or(Error::Unreachable)
}

/// The machine an agent of `home` calls `spec` (none: its own). One that may
/// not go elsewhere is told so whatever it calls, not which names exist; one
/// that may is not told of a machine kept from it.
fn node_from(session: &Session, home: HostId, spec: Option<&str>) -> Result<HostId, Error> {
	let Some(spec) = spec.map(str::trim).filter(|s| *s != "local") else {
		return Ok(home);
	};
	let hosts = session.hosts();
	let own = hosts
		.iter()
		.find(|h| h.id == home)
		.is_some_and(|h| h.address() == spec || h.name.eq_ignore_ascii_case(spec));
	if own {
		return Ok(home);
	}
	leaves(session, home)?;
	session
		.host_called(home, spec)
		.ok_or_else(|| Error::UnknownNode(spec.to_owned()))
}

/// The tasks the window knows, oldest first; only `parent`'s when given.
pub(crate) fn tasks(session: &Session, parent: Option<&ChatRef>) -> Vec<Task> {
	let mut tasks: Vec<Task> = session
		.own_records()
		.filter(|(_, task)| parent.is_none_or(|p| task.parent == *p))
		.map(|(host, task)| session.task_view(host, task))
		.collect();
	tasks.sort_by(|a, b| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
	tasks
}

/// Whether `spec` names `key`, whole or by its start.
fn names(spec: &str, key: &str) -> bool {
	!spec.is_empty() && key.starts_with(spec)
}

/// The task `spec` names, `by`'s own first: its id or chat, else an
/// unambiguous start of either. `None` when no task goes by it. An agent of
/// another machine is told of those its own machine's ledger has.
fn find(session: &Session, by: By<'_>, spec: &str) -> Result<Option<(HostId, Record)>, Error> {
	let own = |task: &Record| by.me.is_some_and(|me| *me == task.parent);
	let records = session
		.own_records()
		.filter(|(host, _)| by.home == LOCAL || *host == by.home);
	pick(records, own, spec)
}

/// What the chat an agent works for goes by to it.
const PARENT: &str = "parent";

/// The chat `by` works for.
fn parent_of(session: &Session, by: By<'_>) -> Option<String> {
	let me = session.chat_on(by.home, by.me?)?;
	let parent = session.parent_chat(me)?.agent.thread.as_ref()?;
	Some(parent.id.clone())
}

/// What `spec` names for `by`: a task ([`find`]), else an open chat on a
/// machine it may use; [`PARENT`] the one it works for.
fn named(session: &Session, by: By<'_>, spec: &str) -> Result<Named, Error> {
	let parent = Some(spec)
		.filter(|spec| *spec == PARENT)
		.and_then(|_| parent_of(session, by));
	if parent.is_some() {
		let at = parent
			.as_ref()
			.and_then(|p| session.chat_pane(&ChatRef(p.clone())));
		if at.is_some_and(|pane| !session.may_reach(by.home, hosts::host_of(pane.id))) {
			leaves(session, by.home)?;
			return Err(Error::Unreachable);
		}
	}
	let spec = parent.as_deref().unwrap_or(spec);
	if let Some((host, task)) = find(session, by, spec)? {
		if !by.owns(&task) {
			reach(session, by, host, &task)?;
		}
		return Ok(Named::Task(host, Box::new(task)));
	}
	open_chat(session, by.home, spec).map(|pane| Named::Chat(pane.id))
}

/// [`named`] for one that acts on the turn under way: the chat of a task that
/// ended may be at work on another's since, and is named by its reference.
fn at_work(session: &Session, by: By<'_>, spec: &str) -> Result<Named, Error> {
	let found = named(session, by, spec)?;
	let Named::Task(host, task) = &found else {
		return Ok(found);
	};
	if !task.state.ended() || names(spec, &task.id) {
		return Ok(found);
	}
	let busy = |pane: &&Pane| pane.working() || tasks::awaits_user(pane);
	Ok(match session.task_pane(*host, task).filter(busy) {
		Some(pane) => Named::Chat(pane.id),
		None => found,
	})
}

/// The pane of the open chat or task `spec` names, for the user.
///
/// # Errors
/// [`Error::Unknown`], [`Error::Ambiguous`], or [`Error::Unreachable`] when
/// the task's chat is closed.
pub(crate) fn pane_called(session: &Session, spec: &str) -> Result<u64, Error> {
	match named(session, By::USER, spec)? {
		Named::Task(host, task) => session
			.task_pane(host, &task)
			.map(|pane| pane.id)
			.ok_or(Error::Unreachable),
		Named::Chat(pane) => Ok(pane),
	}
}

/// Fails unless `by` may use the machine `task` of `host`'s ledger runs on.
/// One kept from it is as though it were not there.
fn reach(session: &Session, by: By<'_>, host: HostId, task: &Record) -> Result<(), Error> {
	match session.node_host(host, &task.node) {
		Some(node) => reaches(session, by.home, node).map_err(|error| match error {
			Error::Private(_) => Error::UnknownNode(task.node.clone()),
			error => error,
		}),
		None if by.home != LOCAL => {
			leaves(session, by.home)?;
			Err(Error::UnknownNode(task.node.clone()))
		},
		None => Ok(()),
	}
}

/// The one of `tasks` that `spec` names, as [`find`] says.
fn pick<'a>(
	tasks: impl Iterator<Item = (HostId, &'a Record)>,
	own: impl Fn(&Record) -> bool,
	spec: &str,
) -> Result<Option<(HostId, Record)>, Error> {
	let mut found: Vec<(HostId, &Record)> = tasks
		.filter(|(_, t)| names(spec, &t.id) || names(spec, t.chat.as_str()))
		.collect();
	if found
		.iter()
		.any(|(_, t)| t.id == spec || t.chat.as_str() == spec)
	{
		found.retain(|(_, t)| t.id == spec || t.chat.as_str() == spec);
	}
	if found.iter().any(|(_, t)| own(t)) {
		found.retain(|(_, t)| own(t));
	}
	// One chat may have worked for several: the latest counts.
	found.sort_by_key(|(_, t)| std::cmp::Reverse((!t.state.ended(), t.created_ms)));
	let Some(&(host, first)) = found.first() else {
		return Ok(None);
	};
	if found.iter().any(|(_, t)| t.chat != first.chat) {
		return Err(Error::Ambiguous(spec.to_owned()));
	}
	Ok(Some((host, first.clone())))
}

/// The task `spec` names, if `by` started it.
fn owned(session: &Session, by: By<'_>, spec: &str) -> Result<(HostId, Record), Error> {
	match find(session, by, spec)? {
		Some((host, task)) if by.owns(&task) => Ok((host, task)),
		None if open_chat(session, by.home, spec).is_err() => Err(Error::Unknown(spec.to_owned())),
		_ => Err(Error::NotYours(spec.to_owned())),
	}
}

/// The open chat `spec` names, on a machine agents of `home` may use.
fn open_chat<'a>(session: &'a Session, home: HostId, spec: &str) -> Result<&'a Pane, Error> {
	let key = |p: &Pane| p.agent.thread.as_ref().map(|t| t.id.clone());
	let mut found = session
		.panes
		.iter()
		.filter(|p| p.is_agent() && session.may_reach(home, hosts::host_of(p.id)))
		.filter(|p| key(p).is_some_and(|key| names(spec, &key)));
	let first = found
		.next()
		.ok_or_else(|| Error::Unknown(spec.to_owned()))?;
	if found.next().is_some() {
		return Err(Error::Ambiguous(spec.to_owned()));
	}
	Ok(first)
}

/// Where a task stands, with its current turn's reply, for the user.
///
/// # Errors
/// [`Error::Unknown`] or [`Error::Ambiguous`].
pub(crate) fn read(session: &Session, spec: &str) -> Result<Reading, Error> {
	let (host, task) =
		find(session, By::USER, spec)?.ok_or_else(|| Error::Unknown(spec.to_owned()))?;
	Ok(reading(session, host, &task))
}

/// How `task` of `host`'s ledger stands ([`read`]).
fn reading(session: &Session, host: HostId, task: &Record) -> Reading {
	let pane = session.task_pane(host, task);
	let turns = pane.and_then(agents::own_transcript);
	let said = turns
		.zip(task.mark.as_ref())
		.map(|(turns, mark)| tasks::turn_view(&turns, mark));
	// Asleep, or another conversation in its place: what it came to is kept.
	let (mut reply, last) = if let Some(view) = said {
		(view.reply, view.last)
	} else {
		let said = kept::turn(session, task).map(|turn| turn.reply);
		let said = said.filter(|text| !text.is_empty());
		(said.clone(), said)
	};
	let truncated = reply
		.as_mut()
		.is_some_and(|text| cut_start(text, REPLY_LIMIT));
	let mut view = session.task_view(host, task);
	// A daemon that keeps no such error dropped it; the chat may still show
	// it.
	let error = task.error.clone().or_else(|| {
		pane
			.filter(|_| task.state == State::Failed && task.reason == Some(Reason::LaunchTimeout))
			.and_then(agents::start_error)
	});
	if error.is_some() && view.reason == Some(Reason::LaunchTimeout) {
		view.reason = Some(Reason::NotStarted);
	}
	Reading {
		error,
		note: note(task, view.reason),
		reply,
		truncated,
		last,
		question: pane
			.filter(|pane| task.state == State::AwaitingApproval && tasks::asks_for(task, pane))
			.and_then(asked)
			.map(question),
		task: view,
	}
}

/// What `reason` means for the parent of `task`, and what its agent left
/// running, as the news of it says.
fn note(task: &Record, reason: Option<Reason>) -> Option<String> {
	let users = |what: &str| format!("{what} {}", tr!("stage.tasks.no_rerun"));
	let ended = match reason {
		Some(Reason::NotStarted) => Some(tr!("stage.tasks.reason_not_started").into_owned()),
		Some(Reason::NotAllowed) => Some(tr!("stage.tasks.reason_not_allowed").into_owned()),
		Some(Reason::Interrupted) => Some(tr!("stage.tasks.reason_interrupted").into_owned()),
		Some(Reason::UserStopped) => Some(users(&tr!("stage.tasks.reason_user_stopped"))),
		_ if task.state == State::Cancelled && task.by_user => {
			Some(users(&tr!("stage.tasks.reason_user_cancelled")))
		},
		_ if task.taken => Some(tr!("stage.tasks.note_taken").into_owned()),
		_ => None,
	};
	let left = tasks::left_running(task, task.due().or(task.told));
	match (ended, left) {
		(Some(ended), Some(left)) => Some(format!("{ended} {left}")),
		(ended, left) => ended.or(left),
	}
}

/// Cuts `text` to its last `limit` bytes; whether it had to.
fn cut_start(text: &mut String, limit: usize) -> bool {
	let Some(over) = text.len().checked_sub(limit).filter(|&over| over > 0) else {
		return false;
	};
	text.drain(..text.ceil_char_boundary(over));
	true
}

/// Cuts `text` to at most `limit` bytes; whether it had to.
fn cut(text: &mut String, limit: usize) -> bool {
	if text.len() <= limit {
		return false;
	}
	text.truncate(text.floor_char_boundary(limit));
	true
}

/// The last `turns` turns of the chat `spec` names, a task's or any other the
/// window shows.
///
/// # Errors
/// [`Error::Unknown`], [`Error::Ambiguous`], or [`Error::Unreachable`] when
/// its chat is closed or away.
pub(crate) fn history(
	session: &Session,
	by: By<'_>,
	spec: &str,
	turns: u16,
) -> Result<History, Error> {
	match named(session, by, spec)? {
		Named::Task(host, task) => {
			let shown = session
				.task_pane(host, &task)
				.filter(|pane| agents::own_transcript(pane).is_some());
			let history = match (shown, kept::of_task(session, &task)) {
				(None, Some(kept)) => last_said(&kept.turns, turns),
				(None, None) => return Err(Error::Unreachable),
				(Some(pane), _) => said(pane, turns)?,
			};
			Ok(History { task: Some(told(session, by, host, &task)), ..history })
		},
		Named::Chat(pane) => said(session.pane(pane).ok_or(Error::Unreachable)?, turns),
	}
}

/// Turns `from` to `to` (from 1; the latest unless given) of the chat `spec`
/// names, or of one put away.
///
/// # Errors
/// As for [`history`].
fn turns(
	session: &Session,
	by: By<'_>,
	spec: &str,
	from: Option<usize>,
	to: Option<usize>,
) -> Result<Excerpt, Error> {
	let (task, pane) = match named(session, by, spec) {
		Ok(Named::Task(host, task)) => {
			let told = Some(told(session, by, host, &task));
			let shown = session
				.task_pane(host, &task)
				.filter(|pane| agents::own_transcript(pane).is_some());
			match (shown, kept::of_task(session, &task)) {
				(Some(pane), _) => (told, pane),
				(None, Some(kept)) => {
					let (turns, total, truncated) = page(kept.turns, from, to);
					return Ok(Excerpt { task: told, turns, total, truncated, archived: false });
				},
				(None, None) => return Err(Error::Unreachable),
			}
		},
		Ok(Named::Chat(pane)) => (None, session.pane(pane).ok_or(Error::Unreachable)?),
		Err(Error::Unknown(_)) => {
			let kept = kept::find(session, by, spec)?;
			let (turns, total, truncated) = page(kept.turns, from, to);
			return Ok(Excerpt { task: Some(kept.task), turns, total, truncated, archived: true });
		},
		Err(error) => return Err(error),
	};
	if agents::chat(pane).is_none() {
		return Err(Error::Unreachable);
	}
	let (turns, total, truncated) = page(agents::turns(pane), from, to);
	Ok(Excerpt { task, turns, total, truncated, archived: false })
}

/// Turns `from` to `to` of `all`, how many there are, and whether their text
/// was cut: the latest of them count most.
fn page(
	all: Vec<ChatTurn>,
	from: Option<usize>,
	to: Option<usize>,
) -> (Vec<ChatTurn>, usize, bool) {
	// Of a long chat only the last were kept, by the number each has.
	let total = all.last().map_or(0, |turn| turn.index);
	let to = to.unwrap_or(total).min(total);
	let from = from.unwrap_or_else(|| (to + 1).saturating_sub(TURNS_LAST));
	let from = from.max(1).max((to + 1).saturating_sub(TURNS_MAX));
	let mut page: Vec<ChatTurn> = all
		.into_iter()
		.filter(|turn| (from..=to).contains(&turn.index))
		.collect();
	let mut room = TURNS_LIMIT;
	let mut truncated = false;
	for turn in page.iter_mut().rev() {
		for text in [&mut turn.reply, &mut turn.prompt] {
			truncated |= cut(text, room);
			room -= text.len();
		}
	}
	(page, total, truncated)
}

/// The last `turns` turns of `pane`'s chat. A turn starts at its prompt; what
/// came before the first one belongs to the oldest.
fn said(pane: &Pane, turns: u16) -> Result<History, Error> {
	if agents::chat(pane).is_none() {
		return Err(Error::Unreachable);
	}
	let all = agents::transcript(pane);
	let prompts: Vec<usize> = all
		.iter()
		.enumerate()
		.filter_map(|(at, turn)| matches!(turn, agents::Turn::Prompt { .. }).then_some(at))
		.collect();
	let start = match prompts.len().checked_sub(usize::from(turns.max(1))) {
		None | Some(0) => 0,
		Some(skipped) => prompts[skipped],
	};
	let mut room = REPLY_LIMIT;
	let mut truncated = false;
	let mut messages = Vec::new();
	// The latest count most: what does not fit goes from the oldest.
	for turn in all.into_iter().skip(start).rev() {
		let (role, mut text) = match turn {
			agents::Turn::Prompt { text, .. } => (Role::User, text),
			agents::Turn::Reply { text, .. } => (Role::Assistant, text),
		};
		if text.trim().is_empty() {
			continue;
		}
		if room == 0 {
			truncated = true;
			break;
		}
		truncated |= cut(&mut text, room);
		room -= text.len();
		messages.push(Message { role, text });
		if truncated {
			break;
		}
	}
	messages.reverse();
	Ok(History { task: None, messages, turns: prompts.len(), truncated })
}

/// [`said`] of the turns `all` that were kept.
fn last_said(all: &[ChatTurn], turns: u16) -> History {
	let mut room = REPLY_LIMIT;
	let mut truncated = false;
	let mut messages = Vec::new();
	let last = all
		.iter()
		.skip(all.len().saturating_sub(usize::from(turns.max(1))));
	for turn in last.rev() {
		for (role, text) in [(Role::Assistant, &turn.reply), (Role::User, &turn.prompt)] {
			if text.trim().is_empty() || room == 0 {
				continue;
			}
			let mut text = text.clone();
			truncated |= cut(&mut text, room);
			room -= text.len();
			messages.push(Message { role, text });
		}
	}
	messages.reverse();
	let turns = all.last().map_or(0, |turn| turn.index);
	History { task: None, messages, turns, truncated }
}

/// `task` of `host`'s ledger, as `by` calls the machine it runs on.
fn told(session: &Session, by: By<'_>, host: HostId, task: &Record) -> Task {
	seen_from(session, by.home, host, task, session.task_view(host, task))
}

/// `task` of `ledger`'s, shown to the user as `view`, as an agent of `home`
/// sees it.
fn seen_from(session: &Session, home: HostId, ledger: HostId, task: &Record, view: Task) -> Task {
	if home == LOCAL {
		return view;
	}
	let Some(at) = session.node_host(ledger, &task.node) else {
		return Task { host: task.node.clone(), node: task.node.clone(), ..view };
	};
	let node = if at == home {
		String::from("local")
	} else {
		session.address_from(home, at)
	};
	Task { host: session.called_from(home, at), node, ..view }
}

/// The chat in `pane`, as `by` calls the machine it runs on.
fn chat_view(session: &Session, by: By<'_>, pane: &Pane) -> Option<ChatView> {
	let thread = pane.agent.thread.as_ref()?;
	let at = hosts::host_of(pane.id);
	let connected = session
		.host(at)
		.is_some_and(|h| h.link.state == HostState::Connected);
	let state = if agents::exited(pane) {
		Standing::Exited
	} else if !connected {
		Standing::Offline
	} else if tasks::awaits_user(pane) {
		Standing::AwaitingApproval
	} else if pane.working() || pane.agent.pending || pane.agent.prompt.is_some() {
		Standing::Running
	} else {
		Standing::Idle
	};
	let chat = ChatRef(thread.id.clone());
	Some(ChatView {
		id: chat.clone(),
		parent: thread
			.parent
			.clone()
			.map(ChatRef)
			.filter(|parent| told_of(session, by, parent)),
		host: session.called_from(by.home, at),
		node: if at == by.home {
			String::from("local")
		} else {
			session.address_from(by.home, at)
		},
		cwd: pane.dir.path.clone(),
		agent: agent_of(pane),
		title: thread
			.title
			.clone()
			.or_else(|| pane.title().map(std::borrow::Cow::into_owned))
			.unwrap_or_default(),
		state,
		model: agents::model(pane),
		task: session
			.task_records()
			.filter(|(host, t)| (by.home == LOCAL || *host == by.home) && t.chat == chat)
			.max_by_key(|(_, t)| (!t.state.ended(), t.created_ms))
			.map(|(_, t)| t.id.clone()),
		chat,
	})
}

/// Whether `by` is told of `chat`: a closed one is of no machine any more.
fn told_of(session: &Session, by: By<'_>, chat: &ChatRef) -> bool {
	by.home == LOCAL
		|| session
			.chat_pane(chat)
			.is_some_and(|pane| session.may_reach(by.home, hosts::host_of(pane.id)))
}

/// The id of the agent `pane` runs, where its session or command says.
fn agent_of(pane: &Pane) -> String {
	let id = match pane.chat_session() {
		Some(SessionHandle::Omp(_)) => Some("omp"),
		Some(SessionHandle::Acp(session)) => session.split(':').next(),
		None => pane.agent.command.as_deref().and_then(|line| {
			let mut words = line.split_whitespace();
			match (words.next(), words.next(), words.next()) {
				(Some("tern"), Some("acp"), id) => id,
				(Some("omp"), ..) => Some("omp"),
				_ => None,
			}
		}),
	};
	id.filter(|id| valid_id(id)).unwrap_or_default().to_owned()
}

/// The chats on `host`, or on every machine `by` may use, those of its own
/// first. Each gets a reference if it has none yet.
fn chats(session: &mut Session, by: By<'_>, host: Option<&str>) -> Result<Vec<ChatView>, Error> {
	let only = host
		.map(|spec| node_from(session, by.home, Some(spec)))
		.transpose()?;
	let mut panes: Vec<u64> = session
		.panes
		.iter()
		.filter(|p| p.is_agent())
		.map(|p| p.id)
		.filter(|&id| {
			let at = hosts::host_of(id);
			only.is_none_or(|only| only == at) && session.may_reach(by.home, at)
		})
		.collect();
	panes.sort_by_key(|&id| hosts::host_of(id) != by.home);
	for &pane in &panes {
		session.refer(pane);
	}
	Ok(panes
		.into_iter()
		.filter_map(|id| chat_view(session, by, session.pane(id)?))
		.collect())
}

/// Gives a task another prompt. An agent may also name an open chat that is
/// not its own: the request becomes a task of its own. One that was closed
/// since, put away or not, is opened again for it. `note` is what to remind
/// the caller of when it is woken.
///
/// # Errors
/// [`Error::NotYours`] for a chat the caller works for ([`tell`]), and as
/// [`start`] says.
pub(crate) fn send(
	session: &mut Session,
	by: By<'_>,
	spec: &str,
	prompt: String,
	delivery: Delivery,
	watch: bool,
	note: Option<String>,
) -> Result<Task, Error> {
	if !ledger::fits(&prompt) {
		return Err(Error::BadPrompt);
	}
	takes_note(session, by.home, note.as_ref())?;
	let found = match named(session, by, spec) {
		Err(Error::Unknown(_)) if let Some(me) = by.me => {
			let kept = kept::find(session, by, spec)?;
			return reopen(session, by.home, me, None, kept, prompt, watch, note);
		},
		found => found?,
	};
	let pane = match (found, by.me) {
		(Named::Task(host, task), _) if by.owns(&task) => {
			if let Some(kept) = closed(session, host, &task) {
				let parent = task.parent.clone();
				return reopen(session, host, &parent, Some(&task), kept, prompt, watch, note);
			}
			return ask(session, host, &task, prompt, delivery, watch, note);
		},
		(Named::Task(host, task), Some(me)) => {
			if let Some(kept) = closed(session, host, &task) {
				return reopen(session, by.home, me, None, kept, prompt, watch, note);
			}
			session
				.task_pane(host, &task)
				.map(|pane| pane.id)
				.ok_or(Error::Unreachable)?
		},
		(Named::Chat(pane), Some(_)) => pane,
		(_, None) => return Err(Error::Unknown(spec.to_owned())),
	};
	let parent = by.me.ok_or(Error::NoChat)?;
	ask_chat(session, by.home, parent, pane, prompt, delivery, watch, note)
}

/// What is kept of `task` of `host`'s ledger, which ended, if its chat was
/// closed since or its program ended: its machine is there and has none.
fn closed(session: &Session, host: HostId, task: &Record) -> Option<Kept> {
	let at = session.node_host(host, &task.node)?;
	let connected = session
		.host(at)
		.is_some_and(|h| h.link.state == HostState::Connected);
	// They may be on their way still.
	let arriving = session.host_arriving(at) || (at == LOCAL && session.opening_daemon());
	let shown = session
		.task_pane(host, task)
		.is_some_and(|pane| !agents::exited(pane));
	(task.state.ended() && connected && !arriving && !shown)
		.then(|| kept::of_task(session, task))
		.flatten()
		.filter(|kept| kept.session.is_some())
}

/// Opens the closed chat `kept` tells of again, in a tab of its own, and has
/// it go on with `prompt`, for `parent` on `home`: as its `task` there, else
/// as a new one.
///
/// # Errors
/// As for [`start`], or [`Error::Unreachable`] when its agent kept no session.
#[expect(clippy::too_many_arguments, reason = "what a request is made of")]
fn reopen(
	session: &mut Session,
	home: HostId,
	parent: &ChatRef,
	task: Option<&Record>,
	kept: Kept,
	prompt: String,
	watch: bool,
	note: Option<String>,
) -> Result<Task, Error> {
	let at = kept::machine(session, &kept).ok_or(Error::Unreachable)?;
	reaches(session, home, at)?;
	let host = session.host(at).ok_or(Error::Unreachable)?;
	if host.link.state != HostState::Connected {
		return Err(Error::Disconnected(host.name.clone()));
	}
	let resume = kept.session.ok_or(Error::Unreachable)?;
	let handle = SessionHandle::parse(&resume).ok_or(Error::Unreachable)?;
	// Whoever opened it again: it may be about to tell its session.
	let known = |pane: &&Pane| {
		let thread = pane.agent.thread.as_ref();
		thread.is_some_and(|thread| thread.id == kept.task.chat.0)
	};
	let (dead, there): (Vec<&Pane>, Vec<&Pane>) = session
		.panes
		.iter()
		.filter(|p| hosts::host_of(p.id) == at && p.is_agent())
		.filter(|p| p.chat_session() == Some(handle) || known(p))
		.partition(|p| agents::exited(p));
	if let Some(pane) = there.first().map(|pane| pane.id) {
		return ask_chat(session, home, parent, pane, prompt, Delivery::Queue, watch, note);
	}
	// What is left of its program makes room for the new one.
	let dead: Vec<u64> = dead.into_iter().filter(known).map(|pane| pane.id).collect();
	let agent = match handle {
		SessionHandle::Omp(_) => "omp",
		SessionHandle::Acp(session) => session.split(':').next().unwrap_or_default(),
	};
	if !valid_id(agent)
		|| !session
			.available_agents(host)
			.iter()
			.any(|(id, _)| id == agent)
	{
		return Err(Error::UnknownAgent(agent.to_owned()));
	}
	for machine in [home, at] {
		if !session.takes_setups(machine) {
			return Err(Error::TooOld(session.host(machine).map_or_default(|h| h.name.clone())));
		}
	}
	if !ledger::fits(&prompt) {
		return Err(Error::BadPrompt);
	}
	let agent = agent.to_owned();
	for pane in dead {
		session.close_pane(pane);
	}
	if let Some(task) = task.filter(|task| task.agent == agent) {
		session.change_task(home, Op::Ask {
			task: task.id.clone(),
			prompt,
			interrupt: false,
			join: None,
			resume: Some(resume),
			watch,
			note,
		})?;
		session.drive_tasks();
		return view(session, home, &task.id);
	}
	let Task { id, chat, title, mut setup, mut cwd, .. } = kept.task;
	let used = session.task_records().any(|(_, t)| t.id == id);
	let id = if used { tasks::short_key() } else { id };
	// Whoever worked with it knows it by its reference; but a pane may come
	// back to it.
	let chat = if session.has_chat(chat.as_str()) {
		setup.worktree = None;
		ChatRef(webdata::space_key())
	} else {
		chat
	};
	if setup.worktree.is_none() {
		cwd = kept.cwd;
	}
	let task = Record {
		id,
		cwd,
		agent,
		launch: true,
		resume: Some(resume),
		users: kept.users,
		setup,
		note,
		..record(session, home, at, parent, chat, title, prompt, watch)
	};
	add(session, home, task)
}

/// Tells the chat `spec` names, which the caller works for, `prompt`: once its
/// turn is over. Nobody waits for that, as asking it would go round in a
/// circle. `None` for any other chat.
///
/// # Errors
/// As for [`send`], [`Error::NotReady`] while it waits for an answer, or
/// [`Error::Asleep`].
fn tell(
	session: &mut Session,
	by: By<'_>,
	spec: &str,
	prompt: &str,
) -> Result<Option<Shown>, Error> {
	let Some(me) = by.me else {
		return Ok(None);
	};
	let pane = match named(session, by, spec) {
		Ok(Named::Chat(pane)) => session.pane(pane),
		Ok(Named::Task(host, task)) if !by.owns(&task) => session.task_pane(host, &task),
		_ => None,
	};
	let its = |pane: &&Pane| {
		let chat = pane.agent.thread.as_ref().map(|t| ChatRef(t.id.clone()));
		chat.is_some_and(|chat| chat != *me && session.works_for(me, &chat))
	};
	let Some(pane) = pane.filter(its) else {
		return Ok(None);
	};
	if !ledger::fits(prompt) {
		return Err(Error::BadPrompt);
	}
	if pane.hibernated || pane.waking {
		let pane = pane.id;
		session.wake_pane(pane);
		return Err(Error::Asleep);
	}
	let title = session.chat_on(by.home, me).map_or_default(|pane| {
		let own = pane.agent.thread.as_ref().and_then(|t| t.title.clone());
		own.or_else(|| pane.title().map(std::borrow::Cow::into_owned))
			.unwrap_or_default()
	});
	let text = tr!(
		"stage.tasks.message",
		id = Arg::display(me),
		title = Arg::display(&tasks::title_of(&title)),
	);
	let shells = session.shells(hosts::host_of(pane.id)).others();
	let text = format!("{text}{shells}\n\n{prompt}");
	let event = match agents::chat_input(pane, &text, true) {
		agents::SendState::Ready(event) => event,
		agents::SendState::Waiting => return Err(Error::NotReady),
		agents::SendState::Unsupported => return Err(Error::Unreachable),
	};
	let id = pane.id;
	agents::deliver_chat(session.pane_mut(id).ok_or(Error::Unreachable)?, event);
	let pane = session.pane(id).ok_or(Error::Unreachable)?;
	Ok(chat_view(session, by, pane).map(Shown::Chat))
}

/// What an operation answers that waits for its chat to wake: whoever asks may
/// ask again in a moment.
fn asleep() -> Value {
	json!({ "asleep": true, "note": Error::Asleep.to_string() })
}

/// Wakes the chat `spec` names, no task of anyone's, if it sleeps: nothing of
/// it is to be read until it is awake. Whether it does.
fn rouse(session: &mut Session, by: By<'_>, spec: &str) -> bool {
	let Ok(Named::Chat(pane)) = named(session, by, spec) else {
		return false;
	};
	let asleep = session
		.pane(pane)
		.is_some_and(|pane| pane.hibernated || pane.waking);
	if asleep {
		session.wake_pane(pane);
	}
	asleep
}

/// Gives `task` of `host`'s ledger another prompt.
fn ask(
	session: &mut Session,
	host: HostId,
	task: &Record,
	prompt: String,
	delivery: Delivery,
	watch: bool,
	note: Option<String>,
) -> Result<Task, Error> {
	if !ledger::fits(&prompt) {
		return Err(Error::BadPrompt);
	}
	reach(session, By { home: host, me: None }, host, task)?;
	let (id, interrupt) = (task.id.clone(), delivery == Delivery::Interrupt);
	let target = session.task_pane(host, task);
	// A correction may also pass a queued task in an existing chat.
	// Leave its waiting prompt and watch in the ledger.
	if delivery == Delivery::Steer
		&& !task.interrupt
		&& let Some(pane) = target
		&& session
			.host(hosts::host_of(pane.id))
			.is_some_and(|h| h.link.state == HostState::Connected)
		&& pane.working()
		&& ((task.state == State::Running && task.delivered && tasks::same_turn(task, pane))
			|| (!task.launch && task.state == State::Queued && task.join.is_none()))
		&& let Some(event) = agents::user_message(pane, &prompt)
	{
		let pane_id = pane.id;
		if watch && !task.watched || note.is_some() {
			let on = watch || task.watched;
			session.change_task(host, Op::Watch { task: id.clone(), on, note })?;
		}
		let pane = session.pane_mut(pane_id).ok_or(Error::Unreachable)?;
		agents::deliver_chat(pane, event);
		return view(session, host, &id);
	}
	let join = if task.state.ended() && !task.launch && delivery == Delivery::Steer {
		target.filter(|pane| pane.working()).map(tasks::mark_of)
	} else {
		None
	};
	let task = id.clone();
	session.change_task(host, Op::Ask {
		task,
		prompt,
		interrupt,
		join,
		resume: None,
		watch,
		note,
	})?;
	session.drive_tasks();
	view(session, host, &id)
}

/// Makes a task of `parent`'s request to the open chat in `pane`, whoever
/// opened it or has it at work.
#[expect(clippy::too_many_arguments, reason = "what a request is made of")]
fn ask_chat(
	session: &mut Session,
	home: HostId,
	parent: &ChatRef,
	pane: u64,
	prompt: String,
	delivery: Delivery,
	watch: bool,
	note: Option<String>,
) -> Result<Task, Error> {
	let title = tasks::title_of(&prompt);
	let task = beside(session, home, parent, pane, title, vec![prompt], watch, note)?;
	let pane = session.pane(pane).ok_or(Error::Unreachable)?;
	// The ones the caller works for wait for it: asking them would go round in
	// a circle.
	if session.works_for(parent, &task.chat) {
		return Err(Error::NotYours(task.chat.to_string()));
	}
	let join = (delivery == Delivery::Steer && pane.working()).then(|| tasks::mark_of(pane));
	add(session, home, Record { join, ..task })
}

/// A task of `parent`'s for the open chat in `pane`, which goes by its own
/// name if it has one.
#[expect(clippy::too_many_arguments, reason = "what a task is made of")]
fn beside(
	session: &mut Session,
	home: HostId,
	parent: &ChatRef,
	pane: u64,
	title: String,
	prompts: Vec<String>,
	watch: bool,
	note: Option<String>,
) -> Result<Record, Error> {
	let chat = session.refer(pane).ok_or(Error::NoChat)?;
	let pane = session.pane(pane).ok_or(Error::Unreachable)?;
	let at = hosts::host_of(pane.id);
	reaches(session, home, at)?;
	let named = pane.agent.thread.as_ref().and_then(|t| t.title.clone());
	let task = record(session, home, at, parent, chat, named.unwrap_or(title), String::new(), watch);
	Ok(Record { cwd: pane.dir.path.clone(), agent: agent_of(pane), prompts, note, ..task })
}

/// Has `parent` woken as the turn under way in `pane`, not its own, ends.
fn follow(
	session: &mut Session,
	home: HostId,
	parent: &ChatRef,
	pane: u64,
	note: Option<String>,
) -> Result<Task, Error> {
	let at = session.pane(pane).ok_or(Error::Unreachable)?;
	let mark: Option<Mark> = tasks::mark_before_turn(at);
	let busy = at.working() || tasks::awaits_user(at);
	let Some(mark) = mark.filter(|_| busy) else {
		return Err(Error::Ended);
	};
	let title = at.title().map_or_default(std::borrow::Cow::into_owned);
	let task = beside(session, home, parent, pane, tasks::title_of(&title), Vec::new(), true, note)?;
	if task.chat == *parent {
		return Err(Error::NotYours(task.chat.to_string()));
	}
	add(session, home, Record {
		// It looks on, and calls nobody.
		depth: task.depth.min(ledger::MAX_DEPTH),
		state: State::Running,
		mark: Some(mark),
		delivered: true,
		..task
	})
}

/// What `pane`'s agent waits on.
fn asked(pane: &Pane) -> Option<(Prompt, Request)> {
	attention::request(pane.term.as_ref()?.screen())
}

/// What the agent of `task` of `host`'s ledger waits on, as its parent is
/// told.
pub(in crate::session::orchestration) fn question_of(
	session: &Session,
	host: HostId,
	task: &Record,
) -> Option<Question> {
	let mut asked = session
		.task_pane(host, task)
		.and_then(asked)
		.map(question)?;
	if !session.settings.agents.answer_approvals {
		asked.options.clear();
		asked.form.clear();
	}
	Some(asked)
}

/// The answers `prompt` takes, as `request` tells them.
fn choices(prompt: &Prompt, request: &Request) -> Vec<(Answer, Choice)> {
	// One question whose answers stand in a form its prompt cannot tap.
	if let Some(form) = request.form.as_ref().filter(|_| request.options.is_empty()) {
		let picks = match form.questions.as_slice() {
			[asked] if !asked.multi => asked.choices.as_slice(),
			_ => &[],
		};
		return (0..=u8::MAX)
			.zip(picks)
			.map(|(at, pick)| {
				let id = format!("opt:{at}");
				(Answer::Option(at), Choice { id, label: pick.label.clone(), effect: Effect::Reply })
			})
			.collect();
	}
	let named = |answer: Answer, label: String| {
		let id = match answer {
			// `Answer::as_str` stops at what a notification offers.
			Answer::Option(at) => format!("opt:{at}"),
			answer => answer.as_str().to_owned(),
		};
		let effect = prompt.effect(request, answer);
		(answer, Choice { id, label, effect })
	};
	let mut all: Vec<_> = (0..=u8::MAX)
		.zip(&request.options)
		.map(|(at, label)| named(Answer::Option(at), label.clone()))
		.collect();
	if all.is_empty() {
		let allow = request.lasting.clone();
		let allow = allow.unwrap_or_else(|| tr!("stage.tasks.allow_once").into_owned());
		all.push(named(Answer::Once, allow));
		if prompt.scopes {
			all.push(named(Answer::Session, tr!("stage.tasks.allow_session").into_owned()));
		}
	}
	// A permission sheet's own buttons include its refusal.
	if !matches!(prompt.action, PromptAction::PermissionOverlay { .. }) {
		all.push(named(Answer::Deny, tr!("stage.tasks.deny").into_owned()));
	}
	all.retain(|&(answer, _)| !prompt.events(answer).is_empty());
	all
}

fn question((prompt, request): (Prompt, Request)) -> Question {
	let options = choices(&prompt, &request)
		.into_iter()
		.map(|(_, choice)| choice)
		.filter(|choice| request.known || choice.effect == Effect::Deny)
		.collect();
	let Request { id, text, detail, complete, known, form, .. } = request;
	let form = form.map_or_default(|form| form.questions);
	Question { request: id, text, detail, complete, known, options, form }
}

/// Takes from `question` what its reader may not answer: the user keeps
/// approvals to themself. Says so then.
fn withhold(session: &Session, question: &mut Option<Question>) -> Option<String> {
	let question = question.as_mut()?;
	if !question.form.is_empty() {
		// What stands beside the one in view, which the form has in full.
		question.detail = None;
	}
	if session.settings.agents.answer_approvals {
		// One tap answers the step in view alone.
		if question.form.len() > 1 {
			question.options.clear();
		}
		return None;
	}
	question.options.clear();
	question.form.clear();
	Some(Error::UsersToAnswer.to_string())
}

/// What `spec` names, as an agent reads it: a task, any open chat, or one put
/// away. Whatever its chat asks is told, whoever's turn it is.
fn read_any(session: &Session, by: By<'_>, spec: &str) -> Result<Value, Error> {
	match named(session, by, spec) {
		Ok(Named::Task(host, task)) => {
			let mut read = reading(session, host, &task);
			read.task = seen_from(session, by.home, host, &task, read.task);
			if read.question.is_none() {
				let pane = session
					.task_pane(host, &task)
					.filter(|p| tasks::awaits_user(p));
				read.question = pane.and_then(asked).map(question);
			}
			if let Some(why) = withhold(session, &mut read.question) {
				read.note = Some(why);
			}
			Ok(json!(read))
		},
		Ok(Named::Chat(pane)) => {
			let pane = session.pane(pane).ok_or(Error::Unreachable)?;
			let info = chat_view(session, by, pane).ok_or(Error::Unreachable)?;
			if agents::chat(pane).is_none() {
				return Err(Error::Unreachable);
			}
			let mut reply = agents::last_answer(pane, false);
			let truncated = reply.as_mut().is_some_and(|text| cut(text, REPLY_LIMIT));
			let mut question = Some(pane)
				.filter(|pane| tasks::awaits_user(pane))
				.and_then(asked)
				.map(question);
			let note = withhold(session, &mut question);
			let chat = info.chat.clone();
			Ok(json!(ChatReading { chat, info, reply, truncated, question, note }))
		},
		Err(Error::Unknown(_)) => {
			let kept = kept::find(session, by, spec)?;
			let mut reply = kept
				.turns
				.iter()
				.rev()
				.map(|turn| turn.reply.clone())
				.find(|reply| !reply.is_empty());
			let truncated = reply.as_mut().is_some_and(|text| cut(text, REPLY_LIMIT));
			Ok(json!({
				"task": kept.task, "reply": reply, "truncated": truncated, "archived": true,
			}))
		},
		Err(error) => Err(error),
	}
}

/// Answers the approval or question a task or chat waits on, for the user or
/// an agent, which answers for any chat as the user would, lasting permissions
/// too, unless the user keeps that to themself. For the user, one a task's
/// chat asks in another turn is none of the task's.
///
/// `request` is the one the answer is for ([`Question::request`]), as whoever
/// answers read it: nothing is said to another that took its place. Nobody can
/// allow here what is not all there is to go by ([`Question::known`]).
///
/// # Errors
/// [`Error::Unknown`], [`Error::UsersToAnswer`], [`Error::NoQuestion`],
/// [`Error::Replaced`], [`Error::Incomplete`], [`Error::BadAnswer`] or
/// [`Error::Untold`].
pub(crate) fn answer(
	session: &mut Session,
	by: By<'_>,
	spec: &str,
	request: &str,
	reply: &Reply,
) -> Result<Shown, Error> {
	let found = named(session, by, spec)?;
	if by.me.is_some() && !session.settings.agents.answer_approvals {
		return Err(Error::UsersToAnswer);
	}
	let pane = match &found {
		Named::Task(host, task) => {
			reach(session, by, *host, task)?;
			let pane = session.task_pane(*host, task).ok_or(Error::Unreachable)?;
			let its = !task.state.ended() && tasks::asks_for(task, pane);
			if by.me.is_none() && !its {
				return Err(Error::NoQuestion);
			}
			pane
		},
		Named::Chat(pane) => session.pane(*pane).ok_or(Error::Unreachable)?,
	};
	let id = pane.id;
	let (prompt, asked) = asked(pane).ok_or(Error::NoQuestion)?;
	if asked.id != request.trim() {
		return Err(Error::Replaced);
	}
	let told = say(session, id, &prompt, &asked, reply)?;
	let shown = shown(session, by, &found)?;
	if told { Ok(shown) } else { Err(Error::Untold) }
}

/// Gives `reply` to what `prompt` in `pane` asks; false when it was turned
/// down but its agent could not be told why.
fn say(
	session: &mut Session,
	pane: u64,
	prompt: &Prompt,
	asked: &Request,
	reply: &Reply,
) -> Result<bool, Error> {
	let bad = |answer: &str| Error::BadAnswer(answer.to_owned());
	let all = choices(prompt, asked);
	let by_effect = |effect| all.iter().find(|(_, choice)| choice.effect == effect);
	// Whatever its choices go by, one allows it once and one turns it down.
	let by_id = |id: &str| {
		let exact = all.iter().find(|(_, choice)| choice.id == id.trim());
		exact.or_else(|| match id.trim() {
			"allow-once" => by_effect(Effect::Once),
			"deny" => by_effect(Effect::Deny),
			_ => None,
		})
	};
	let form = asked.form.as_ref();
	let picked = match reply {
		Reply::Option(id) => by_id(id).ok_or_else(|| bad(id))?,
		Reply::Text(text) => {
			let label = text.trim().to_lowercase();
			let own = form.filter(
				|form| matches!(form.questions.as_slice(), [asked] if asked.own || asked.multi),
			);
			match (all.iter().find(|(_, c)| c.label.to_lowercase() == label), own) {
				(Some(choice), _) => choice,
				(None, Some(_)) => {
					let answers = vec![vec![text.trim().to_owned()]];
					return say(session, pane, prompt, asked, &Reply::Answers(answers));
				},
				(None, None) => return Err(bad(text)),
			}
		},
		Reply::Primary => by_effect(Effect::Once)
			.or_else(|| by_effect(Effect::Lasting))
			.ok_or_else(|| bad(""))?,
		Reply::Refuse { option, why } => {
			let refuses = |(_, choice): &&(Answer, Choice)| choice.effect == Effect::Deny;
			let picked = match option {
				Some(id) => by_id(id).filter(refuses).ok_or_else(|| bad(id))?,
				None => all.iter().find(refuses).ok_or_else(|| bad(why))?,
			};
			if let Some(event) = asked.refusal(why) {
				let target = session.pane_mut(pane).ok_or(Error::Unreachable)?;
				return if agents::send_event(target, &event) {
					Ok(true)
				} else {
					Err(Error::Unreachable)
				};
			}
			// A chat that takes no reason with a refusal hears it after.
			if !needs::deliver(session, pane, prompt, picked.0) {
				return Err(Error::Unreachable);
			}
			let target = session.pane_mut(pane).ok_or(Error::Unreachable)?;
			return Ok(agents::run_command(target, why));
		},
		Reply::Answers(answers) => {
			let event = match (form, answers.as_slice()) {
				(Some(form), answers) => form.fill(answers).map_err(Error::BadAnswer)?,
				(None, [one]) if one.len() == 1 => {
					return say(session, pane, prompt, asked, &Reply::Text(one[0].clone()));
				},
				(None, _) => return Err(bad(&json!(answers).to_string())),
			};
			let target = session.pane_mut(pane).ok_or(Error::Unreachable)?;
			return if agents::send_event(target, &event) {
				Ok(true)
			} else {
				Err(Error::Unreachable)
			};
		},
	};
	let (answer, choice) = picked;
	if !asked.known && choice.effect != Effect::Deny {
		return Err(Error::Incomplete);
	}
	// A choice of a form is an answer of it.
	if let Some(form) = form.filter(|_| asked.options.is_empty()) {
		let event = form
			.fill(&[vec![choice.label.clone()]])
			.map_err(Error::BadAnswer)?;
		let target = session.pane_mut(pane).ok_or(Error::Unreachable)?;
		return if agents::send_event(target, &event) {
			Ok(true)
		} else {
			Err(Error::Unreachable)
		};
	}
	if needs::deliver(session, pane, prompt, *answer) {
		Ok(true)
	} else {
		Err(Error::Unreachable)
	}
}

/// What `found` is now.
fn shown(session: &Session, by: By<'_>, found: &Named) -> Result<Shown, Error> {
	match found {
		Named::Task(host, task) => {
			let view = view(session, *host, &task.id)?;
			Ok(Shown::Task(seen_from(session, by.home, *host, task, view)))
		},
		Named::Chat(pane) => session
			.pane(*pane)
			.and_then(|pane| chat_view(session, by, pane))
			.map(Shown::Chat)
			.ok_or(Error::Unreachable),
	}
}

/// Has the caller woken when the turn under way of the task or chat `spec`
/// names ends (`on`), or not. Of a task of its own that ended already it is
/// told so now, and not woken for it.
///
/// # Errors
/// [`Error::Unknown`], [`Error::Ambiguous`], or [`Error::Ended`] for a chat
/// that is not at work.
pub(crate) fn watch(
	session: &mut Session,
	by: By<'_>,
	spec: &str,
	on: bool,
	note: Option<String>,
) -> Result<Task, Error> {
	takes_note(session, by.home, note.as_ref())?;
	let found = if on {
		at_work(session, by, spec)?
	} else {
		named(session, by, spec)?
	};
	let pane = match (&found, by.me) {
		(Named::Task(host, task), _) if by.owns(task) => {
			if !on || !task.state.ended() {
				let op = Op::Watch { task: task.id.clone(), on, note };
				session.change_task(*host, op)?;
			}
			return view(session, *host, &task.id);
		},
		(Named::Task(host, task), _) => session.task_pane(*host, task).map(|pane| pane.id),
		(Named::Chat(pane), _) => Some(*pane),
	};
	let me = by.me.ok_or(Error::NoChat)?;
	if !on {
		// It watches none of it, or there would be a task of its own.
		return Err(Error::Unknown(spec.to_owned()));
	}
	follow(session, by.home, me, pane.ok_or(Error::Unreachable)?, note)
}

/// Stops the turn of the task or chat `spec` names. A task of the caller's is
/// cancelled with it: its queued prompts are dropped. Its chat stays open.
///
/// # Errors
/// [`Error::Unknown`], or [`Error::Ended`] when there is nothing to stop.
pub(crate) fn cancel(session: &mut Session, by: By<'_>, spec: &str) -> Result<Shown, Error> {
	let found = at_work(session, by, spec)?;
	let pane = match &found {
		Named::Task(host, task) if by.owns(task) => {
			cancel_task(session, *host, task, by.me.is_some())?;
			return shown(session, by, &found);
		},
		Named::Task(host, task) => session.task_pane(*host, task).map(|pane| pane.id),
		Named::Chat(pane) => Some(*pane),
	};
	let target = pane
		.and_then(|pane| session.pane_mut(pane))
		.ok_or(Error::Unreachable)?;
	if !target.working() && !tasks::awaits_user(target) {
		return Err(Error::Ended);
	}
	agents::stop_turn(target);
	shown(session, by, &found)
}

/// How the model of the agent in `pane` can be changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Models {
	/// It cannot.
	Fixed,
	/// To what its program knows; the window has no list.
	Unlisted,
	/// To one of these, by id and display name.
	Listed(Vec<(String, String)>),
}

/// How the model of `pane`'s agent can be changed, `agent` its id.
pub(crate) fn models(session: &Session, pane: &Pane, agent: &str) -> Models {
	use stencil_term::surface::part;
	let Some(chat) = agents::chat(pane).filter(|_| !agents::exited(pane)) else {
		return Models::Fixed;
	};
	let app = pane.term.as_ref().and_then(|t| t.screen().surfaces().app());
	if app == Some("omp") {
		return Models::Unlisted;
	}
	// Only `tern acp` takes `/model NAME` for an order of the user's.
	let doc = chat.doc();
	let chip = |node: &_| part::composer(node) == Some("model");
	let has_chip = doc
		.get("dock")
		.is_some_and(|dock| agents::find(doc, dock, &chip).is_some());
	let acp = matches!(pane.chat_session(), Some(SessionHandle::Acp(_)));
	if !acp || !has_chip {
		return Models::Fixed;
	}
	let options = session.delegate_options(hosts::host_of(pane.id), agent);
	match (options.known, options.model.is_empty()) {
		(true, true) => Models::Fixed,
		(true, false) => Models::Listed(options.model),
		(false, _) => Models::Unlisted,
	}
}

/// Changes the model of the agent of the task or chat `spec` names, for its
/// session. A turn under way goes on as its agent sees fit: most use the new
/// one from the next.
///
/// # Errors
/// [`Error::Unknown`], [`Error::Unreachable`], [`Error::FixedModel`],
/// [`Error::UnknownModel`], or [`Error::NotReady`] while its chat is opening
/// or waits for an answer.
pub(crate) fn set_model(
	session: &mut Session,
	by: By<'_>,
	spec: &str,
	model: &str,
) -> Result<Shown, Error> {
	let found = named(session, by, spec)?;
	let (pane, agent) = match &found {
		Named::Task(host, task) => {
			reach(session, by, *host, task)?;
			(session.task_pane(*host, task), task.agent.clone())
		},
		Named::Chat(pane) => {
			let pane = session.pane(*pane);
			(pane, pane.map_or_default(agent_of))
		},
	};
	let pane = pane.ok_or(Error::Unreachable)?;
	let model = model.trim();
	// It goes in as one line of a chat.
	let no_such = |models: String| Error::UnknownModel(model.to_owned(), models);
	if model.is_empty() || model.len() > 256 || model.chars().any(char::is_control) {
		return Err(no_such(String::new()));
	}
	let name = match models(session, pane, &agent) {
		Models::Fixed => return Err(Error::FixedModel),
		Models::Unlisted => model.to_owned(),
		Models::Listed(models) => models
			.iter()
			.find(|(id, _)| id == model)
			.or_else(|| {
				models
					.iter()
					.find(|(id, name)| [id, name].iter().any(|s| s.eq_ignore_ascii_case(model)))
			})
			.map(|(id, _)| id.clone())
			.ok_or_else(|| {
				let ids: Vec<&str> = models.iter().map(|(id, _)| id.as_str()).collect();
				no_such(ids.join(", "))
			})?,
	};
	let omp = pane.term.as_ref().and_then(|t| t.screen().surfaces().app()) == Some("omp");
	// omp's `/model` would set the default of every session.
	let verb = if omp { "switch" } else { "model" };
	let id = pane.id;
	let sent = session
		.pane_mut(id)
		.is_some_and(|pane| agents::run_command(pane, &format!("/{verb} {name}")));
	if !sent {
		return Err(Error::NotReady);
	}
	shown(session, by, &found)
}

/// Archives a task that ended: it leaves the lists, and the chat Tern opened
/// for it closes. The conversation stays with its agent, to be resumed there,
/// and what it said can still be read ([`Kept`]).
///
/// A chat Tern did not open stays, and so does one its user took over or, for
/// an agent that archives, one the user is in or has a tab of: it is theirs
/// from then on.
///
/// # Errors
/// [`Error::NotYours`], or [`Error::Working`] while the task, its chat or a
/// task its agent started is at work.
pub(crate) fn archive(session: &mut Session, by: By<'_>, spec: &str) -> Result<Task, Error> {
	let (host, task) = owned(session, by, spec)?;
	let view = archive_task(session, host, &task, by.me.is_some())?;
	Ok(seen_from(session, by.home, host, &task, view))
}

/// [`archive`] of `task` of `host`'s ledger; `known`: its parent asked.
fn archive_task(
	session: &mut Session,
	host: HostId,
	task: &Record,
	known: bool,
) -> Result<Task, Error> {
	let pane = session.task_pane(host, task);
	if session.task_busy(task, pane) {
		return Err(Error::Working);
	}
	let view = session.task_view(host, task);
	let opened = pane.filter(|_| task.launch).map(|pane| {
		let theirs = task.taken || (task.mark.is_some() && !tasks::same_turn(task, pane));
		let open = session.focus_id() == Some(pane.id) || session.kept_open(pane.id);
		(pane.id, theirs || (known && open))
	});
	let kept = Kept::of(session, host, task, &view);
	session.change_task(host, Op::Archive { task: task.id.clone() })?;
	kept.save(session);
	match opened {
		Some((pane, true)) => session.release_chat(pane),
		Some((pane, false)) => session.close_pane(pane),
		None => {},
	}
	Ok(view)
}

/// Cancels `task` of `host`'s ledger; `known`: its parent asked.
fn cancel_task(
	session: &mut Session,
	host: HostId,
	task: &Record,
	known: bool,
) -> Result<Task, Error> {
	session.change_task(host, Op::Cancel { task: task.id.clone(), known })?;
	if task.state.ended() {
		// What works in its chat since is not its turn.
		return view(session, host, &task.id);
	}
	let now = session
		.task_records()
		.find(|(at, now)| *at == host && now.id == task.id && now.delivered)
		.map(|(_, now)| now.clone());
	if let Some(kept) = now.and_then(|now| Kept::of_turn(session, host, &now)) {
		kept.save(session);
	}
	let pane = session.task_pane(host, task).map(|p| p.id);
	if task.delivered
		&& let Some(pane) = pane.and_then(|id| session.pane_mut(id))
	{
		if pane.working() {
			agents::stop_turn(pane);
		} else if pane.agent.prompt.is_none() {
			pane.agent.pending = false;
		}
		// What they report would only have it go on.
		if task.launch {
			agents::stop_subagents(pane);
		}
	}
	view(session, host, &task.id)
}

/// Carries out `op` for the agent of chat `me` on `home`, this machine or
/// another; `None`: a program in no agent's pane, which may only look.
///
/// Every agent goes through here, wherever it runs. What it names it is told
/// of, and may act on, where [`named`] finds it: tasks of its own machine's
/// ledger, and open chats on the machines it may use.
///
/// # Errors
/// Why not, for the agent.
pub(crate) fn operate(
	session: &mut Session,
	home: HostId,
	me: Option<&ChatRef>,
	op: Operation,
) -> Result<Value, Error> {
	let by = By { home, me };
	let acts = || me.ok_or(Error::NoChat);
	Ok(match op {
		Operation::Hosts => json!(nodes(session, home)),
		Operation::Tasks { parent } => json!(task_list(session, by, parent.as_deref())?),
		Operation::Chats { host } => json!(chats(session, by, host.as_deref())?),
		Operation::Read(spec) | Operation::History { spec, .. } | Operation::Turns { spec, .. }
			if rouse(session, by, &spec) =>
		{
			asleep()
		},
		Operation::Read(spec) => read_any(session, by, &spec)?,
		Operation::History { spec, turns } => json!(history(session, by, &spec, turns)?),
		Operation::Turns { spec, from, to } => json!(turns(session, by, &spec, from, to)?),
		Operation::Start { agent, host, cwd, title, prompt, watch } => {
			let (cwd, setup, note) = (cwd.map(Into::into), Setup::default(), None);
			let new = Start { agent, node: host, cwd, title, prompt, watch, setup, note };
			let task = start(session, by, new)?;
			json!(retold(session, by, task))
		},
		Operation::Launch { agent, host, cwd, title, prompt, watch, setup, note } => {
			let cwd = cwd.map(Into::into);
			let new = Start { agent, node: host, cwd, title, prompt, watch, setup, note };
			let task = start(session, by, new)?;
			json!(retold(session, by, task))
		},
		Operation::Send { spec, prompt, delivery, interrupt, watch, note } => {
			acts()?;
			let delivery = Delivery::requested(delivery, interrupt);
			if !watch
				&& !interrupt
				&& let Some(told) = tell(session, by, &spec, &prompt).transpose()
			{
				return match told {
					Err(Error::Asleep) => Ok(asleep()),
					told => Ok(json!(told?)),
				};
			}
			let task = send(session, by, &spec, prompt, delivery, watch, note)?;
			json!(retold(session, by, task))
		},
		Operation::Answer { spec, request, reply } => {
			acts()?;
			json!(answer(session, by, &spec, &request, &reply.into())?)
		},
		Operation::Watch { spec, on, note } => {
			acts()?;
			let task = watch(session, by, &spec, on, note)?;
			json!(retold(session, by, task))
		},
		Operation::Model { spec, model } => {
			acts()?;
			json!(set_model(session, by, &spec, &model)?)
		},
		Operation::Cancel(spec) => {
			acts()?;
			json!(cancel(session, by, &spec)?)
		},
		Operation::Archive(spec) => {
			acts()?;
			json!(archive(session, by, &spec)?)
		},
	})
}

/// `task` of `by`'s own ledger as it calls the machine it runs on.
fn retold(session: &Session, by: By<'_>, task: Task) -> Task {
	let record = session
		.task_records()
		.find(|(host, record)| *host == by.home && record.id == task.id)
		.map(|(_, record)| record);
	match record {
		Some(record) => seen_from(session, by.home, by.home, record, task),
		None => task,
	}
}

/// The tasks `by` is told of, oldest first: those of the chat `parent` names,
/// or its own on another machine and every one on this.
fn task_list(session: &Session, by: By<'_>, parent: Option<&str>) -> Result<Vec<Task>, Error> {
	let mut tasks: Vec<(HostId, &Record)> = session
		.own_records()
		.filter(|(host, _)| by.home == LOCAL || *host == by.home)
		.filter(|(_, task)| match (parent, by.me) {
			(Some(parent), _) => names(parent, task.parent.as_str()),
			(None, Some(me)) if by.home != LOCAL => task.parent == *me,
			(None, _) => true,
		})
		.collect();
	if let (Some(parent), Some((_, first))) = (parent, tasks.first())
		&& tasks.iter().any(|(_, task)| task.parent != first.parent)
	{
		return Err(Error::Ambiguous(parent.to_owned()));
	}
	tasks.sort_by(|(_, a), (_, b)| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
	Ok(tasks
		.into_iter()
		.map(|(host, task)| told(session, by, host, task))
		.collect())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn turns_kept_of_a_long_chat_go_by_their_number() {
		let kept: Vec<ChatTurn> = (31..=80)
			.map(|index| ChatTurn { index, reply: index.to_string(), ..ChatTurn::default() })
			.collect();
		let read = |from, to| {
			let (turns, total, _) = page(kept.clone(), from, to);
			assert_eq!(total, 80);
			let ends = turns.first().zip(turns.last());
			ends.map(|(first, last)| (first.index, last.index))
		};
		assert_eq!(read(Some(75), None), Some((75, 80)));
		assert_eq!(read(None, None), Some((71, 80)));
		assert_eq!(read(Some(1), Some(40)), Some((31, 40)));
		assert_eq!(read(Some(81), None), None);
	}
}
