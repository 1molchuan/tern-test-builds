//! The operations behind `tern agents` and what they answer ([`super`]).

mod remote;
use std::path::PathBuf;

pub(in crate::session) use remote::Inquiry;
use serde::Serialize;
use stencil_i18n::{Arg, tr};

use super::{
	super::{
		ledger::{self, Op, Record, Refused},
		tasks,
	},
	ChatRef, Reason, State,
};
use crate::{
	attention::{self, Answer, Prompt, PromptAction, Request},
	needs,
	plugins::ops::agents,
	session::{
		Pane, Session,
		hosts::{self, HostId, HostState, LOCAL},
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

/// Who asks for an operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Caller {
	/// The user, who may act on every task.
	User,
	/// The agent of this chat, which may act only on the tasks it started.
	Agent(ChatRef),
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
}

/// An agent a [`Node`] can run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct AgentKind {
	/// Its id, which [`Start::agent`] takes (`claude`).
	pub id:   String,
	/// Its display name.
	pub name: String,
}

/// One delegated request: a chat a main agent started, or one it wrote to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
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
	/// Whether the parent's daemon keeps it ([`Node::persists`]).
	pub persists:   bool,
	/// When it was created, in Unix milliseconds.
	pub created_ms: u64,
	/// When its state last changed.
	pub updated_ms: u64,
	/// When its current turn ended.
	pub ended_ms:   Option<u64>,
}

/// What [`start`] launches.
#[derive(Clone, Debug, PartialEq, Eq)]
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
}

/// How [`send`] treats a turn under way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Delivery {
	/// Send once the turn ends.
	#[default]
	Queue,
	/// Stop the turn first.
	Interrupt,
}

/// A task with what its chat shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Reading {
	/// The task.
	pub task:      Task,
	/// The current turn's reply so far; `None` before there is one, or while
	/// its chat is out of reach.
	pub reply:     Option<String>,
	/// Whether [`Self::reply`] is cut to [`REPLY_LIMIT`].
	pub truncated: bool,
	/// What the agent waits for the answer to.
	pub question:  Option<Question>,
	/// Why the agent did not start ([`Reason::NotStarted`]) or went away, as
	/// its chat or program said.
	pub error:     Option<String>,
	/// What the task's reason means for its parent, where that needs saying.
	pub note:      Option<String>,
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
	/// Whether text and detail are all of it. When not, it can be allowed
	/// only in its own chat.
	pub complete: bool,
	/// The answers it takes; empty when only its own chat can answer.
	pub options:  Vec<Choice>,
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

/// What a [`Choice`] does to what is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Effect {
	/// Turns it down.
	Deny,
	/// Allows this one request.
	Once,
	/// Allows more than this one, or nobody says for how long: the user's to
	/// give.
	Lasting,
	/// Answers a question.
	Reply,
}

/// An answer to a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
	/// The choice with this id ([`Choice::id`]).
	Option(String),
	/// The choice with this label, ignoring case.
	Text(String),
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
	/// Only the user answers for an agent on another machine.
	#[error("{}", tr!("stage.tasks.user_answers"))]
	UsersToAnswer,
	/// The chat, or the daemon that keeps the task, is out of reach.
	#[error("{}", tr!("stage.tasks.unreachable"))]
	Unreachable,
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
/// [`Caller::Agent`].
///
/// # Errors
/// [`Error::NoChat`] when the pane is gone or runs no agent.
pub(crate) fn chat_ref(session: &mut Session, pane: u64) -> Result<ChatRef, Error> {
	session.refer(pane).ok_or(Error::NoChat)
}

/// The machines the window is attached to, its own first, with the agents
/// each can run.
pub(crate) fn nodes(session: &Session) -> Vec<Node> {
	let mut hosts: Vec<_> = session.hosts().iter().collect();
	hosts.sort_by_key(|h| !h.is_local());
	hosts.into_iter().map(|h| node(session, h)).collect()
}

/// `host` as this machine's agents see it.
fn node(session: &Session, host: &hosts::Host) -> Node {
	Node {
		name:      host.name.clone(),
		host:      session.called_from(LOCAL, host.id),
		address:   if host.is_local() {
			String::from("local")
		} else {
			host.address().to_owned()
		},
		local:     host.is_local(),
		connected: host.link.state == HostState::Connected,
		persists:  session.keeps_tasks(host.id),
		agents:    session
			.available_agents(host)
			.into_iter()
			.map(|(id, name)| AgentKind { id, name })
			.collect(),
	}
}

/// Launches an agent for `parent` and gives it its prompt once it is ready.
/// The focus stays where it is.
///
/// # Errors
/// When the parent, machine, agent or prompt is no good, or a limit on
/// depth or running tasks is reached; nothing starts then.
pub(crate) fn start(session: &mut Session, parent: &ChatRef, start: Start) -> Result<Task, Error> {
	let home = home_of(session, parent)?;
	let at = match &start.node {
		None => home,
		Some(spec) => node_named(session, spec)?,
	};
	start_at(session, home, parent, at, start)
}

/// The machine `chat` runs on.
fn home_of(session: &Session, chat: &ChatRef) -> Result<HostId, Error> {
	session
		.chat_pane(chat)
		.map(|p| hosts::host_of(p.id))
		.ok_or_else(|| Error::Unknown(chat.to_string()))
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

/// [`start`] on `at` for `home`'s chat `parent`, whatever machine `start`
/// names.
fn start_at(
	session: &mut Session,
	home: HostId,
	parent: &ChatRef,
	at: HostId,
	start: Start,
) -> Result<Task, Error> {
	let Start { node: _, cwd, agent, title, prompt, watch } = start;
	reaches(session, home, at)?;
	let pane = session
		.chat_on(home, parent)
		.ok_or_else(|| Error::Unknown(parent.to_string()))?;
	let host = session.host(at).ok_or(Error::Unreachable)?;
	if host.link.state != HostState::Connected {
		return Err(Error::Disconnected(host.name.clone()));
	}
	let offered = session.available_agents(host);
	if !valid_id(&agent) || !offered.iter().any(|(id, _)| *id == agent) {
		return Err(Error::UnknownAgent(agent));
	}
	if !ledger::fits(&prompt) {
		return Err(Error::BadPrompt);
	}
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
		..record(session, home, at, parent, ChatRef(webdata::space_key()), title, prompt, watch)
	};
	add(session, home, task)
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
		state: State::Queued,
		reason: None,
		error: None,
		by_user: false,
		turn: 1,
		prompts: vec![prompt],
		interrupt: false,
		mark: None,
		delivered: false,
		stalled: false,
		watched,
		told: None,
		created_ms: session.tasks_unix_ms(),
		updated_ms: 0,
		ended_ms: None,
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

/// The machine called `spec`: its address, `local` or its name.
fn node_named(session: &Session, spec: &str) -> Result<HostId, Error> {
	let spec = spec.trim();
	if spec.is_empty() || spec == "local" {
		return Ok(LOCAL);
	}
	session
		.host_called(LOCAL, spec)
		.ok_or_else(|| Error::UnknownNode(spec.to_owned()))
}

/// Every task the window knows, but those a machine's ledger has under the
/// chat of another: only its own chats' are its to keep.
fn records(session: &Session) -> impl Iterator<Item = (HostId, &Record)> {
	session.task_records().filter(|(host, task)| {
		session.chat_pane(&task.parent).is_none() || session.chat_on(*host, &task.parent).is_some()
	})
}

/// The tasks the window knows, oldest first; only `parent`'s when given.
pub(crate) fn tasks(session: &Session, parent: Option<&ChatRef>) -> Vec<Task> {
	let mut tasks: Vec<Task> = records(session)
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

/// The task `spec` names, `caller`'s own first: its id or chat, else an
/// unambiguous start of either. `None` when no task goes by it.
fn find(session: &Session, caller: &Caller, spec: &str) -> Result<Option<(HostId, Record)>, Error> {
	let own = |task: &Record| matches!(caller, Caller::Agent(chat) if *chat == task.parent);
	pick(records(session), own, spec)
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

/// The task `spec` names, if `caller` may act on it.
fn owned(session: &Session, caller: &Caller, spec: &str) -> Result<(HostId, Record), Error> {
	let (host, task) =
		find(session, caller, spec)?.ok_or_else(|| Error::Unknown(spec.to_owned()))?;
	match caller {
		Caller::Agent(chat) if *chat != task.parent => Err(Error::NotYours(spec.to_owned())),
		_ => Ok((host, task)),
	}
}

/// The open chat `spec` names.
fn open_chat<'a>(session: &'a Session, spec: &str) -> Result<&'a Pane, Error> {
	let key = |p: &Pane| p.agent.thread.as_ref().map(|t| t.id.clone());
	let mut found = session
		.panes
		.iter()
		.filter(|p| p.is_agent() && key(p).is_some_and(|key| names(spec, &key)));
	let first = found
		.next()
		.ok_or_else(|| Error::Unknown(spec.to_owned()))?;
	if found.next().is_some() {
		return Err(Error::Ambiguous(spec.to_owned()));
	}
	Ok(first)
}

/// Where a task stands, with its current turn's reply. `spec` may also be a
/// chat that is no task ([`chat`] reads those).
///
/// # Errors
/// [`Error::Unknown`] or [`Error::Ambiguous`].
pub(crate) fn read(session: &Session, spec: &str) -> Result<Reading, Error> {
	let (host, task) =
		find(session, &Caller::User, spec)?.ok_or_else(|| Error::Unknown(spec.to_owned()))?;
	Ok(reading(session, host, &task))
}

/// How `task` of `host`'s ledger stands ([`read`]).
fn reading(session: &Session, host: HostId, task: &Record) -> Reading {
	let pane = session.task_pane(host, task);
	let mut reply = pane
		.zip(task.mark.as_ref())
		.and_then(|(pane, mark)| tasks::turn_view(&agents::transcript(pane), mark).reply);
	let truncated = reply.as_mut().is_some_and(|text| cut(text, REPLY_LIMIT));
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
		question: pane
			.filter(|pane| task.state == State::AwaitingApproval && tasks::asks_for(task, pane))
			.and_then(asked)
			.map(question),
		task: view,
	}
}

/// What `reason` means for the parent of `task`.
fn note(task: &Record, reason: Option<Reason>) -> Option<String> {
	let users = |what: &str| format!("{what} {}", tr!("stage.tasks.no_rerun"));
	match reason {
		Some(Reason::NotStarted) => Some(tr!("stage.tasks.reason_not_started").into_owned()),
		Some(Reason::NotAllowed) => Some(tr!("stage.tasks.reason_not_allowed").into_owned()),
		Some(Reason::Interrupted) => Some(tr!("stage.tasks.reason_interrupted").into_owned()),
		Some(Reason::UserStopped) => Some(users(&tr!("stage.tasks.reason_user_stopped"))),
		_ if task.state == State::Cancelled && task.by_user => {
			Some(users(&tr!("stage.tasks.reason_user_cancelled")))
		},
		_ => None,
	}
}

/// Cuts `text` to at most `limit` bytes; whether it had to.
fn cut(text: &mut String, limit: usize) -> bool {
	if text.len() <= limit {
		return false;
	}
	text.truncate(text.floor_char_boundary(limit));
	true
}

/// The last reply of any chat the window shows, task or not: what a
/// referenced chat reads as. Cut to [`REPLY_LIMIT`].
///
/// # Errors
/// [`Error::Unknown`], [`Error::Ambiguous`] or [`Error::Unreachable`].
pub(crate) fn chat(session: &Session, spec: &str) -> Result<Option<String>, Error> {
	let pane = open_chat(session, spec)?;
	if agents::chat(pane).is_none() {
		return Err(Error::Unreachable);
	}
	Ok(agents::last_answer(pane, false).map(|mut text| {
		cut(&mut text, REPLY_LIMIT);
		text
	}))
}

/// Gives a task another prompt. An agent may also name an open chat that is
/// nobody's task: the request becomes a task of its own.
///
/// # Errors
/// [`Error::NotYours`] for another agent's task or a chat the caller works
/// for, and as [`start`] says.
pub(crate) fn send(
	session: &mut Session,
	caller: &Caller,
	spec: &str,
	prompt: String,
	delivery: Delivery,
	watch: bool,
) -> Result<Task, Error> {
	if !ledger::fits(&prompt) {
		return Err(Error::BadPrompt);
	}
	let found = find(session, caller, spec)?;
	let (host, task) = match (found, caller) {
		(Some(found), Caller::User) => found,
		(Some((host, task)), Caller::Agent(chat)) if task.parent == *chat => (host, task),
		// Another agent launched it, or has it at work.
		(Some((_, task)), Caller::Agent(_)) if task.launch || !task.state.ended() => {
			return Err(Error::NotYours(spec.to_owned()));
		},
		(_, Caller::Agent(parent)) => return ask_chat(session, parent, spec, prompt, watch),
		(None, Caller::User) => return Err(Error::Unknown(spec.to_owned())),
	};
	ask(session, host, &task, prompt, delivery, watch)
}

/// Gives `task` of `host`'s ledger another prompt.
fn ask(
	session: &mut Session,
	host: HostId,
	task: &Record,
	prompt: String,
	delivery: Delivery,
	watch: bool,
) -> Result<Task, Error> {
	if !ledger::fits(&prompt) {
		return Err(Error::BadPrompt);
	}
	match session.node_host(host, &task.node) {
		Some(node) => reaches(session, host, node)?,
		None if host != LOCAL => {
			leaves(session, host)?;
			return Err(Error::UnknownNode(task.node.clone()));
		},
		None => {},
	}
	let (id, interrupt) = (task.id.clone(), delivery == Delivery::Interrupt);
	session.change_task(host, Op::Ask { task: id.clone(), prompt, interrupt, watch })?;
	session.drive_tasks();
	view(session, host, &id)
}

/// Makes a task of `parent`'s request to the open chat `spec` names.
fn ask_chat(
	session: &mut Session,
	parent: &ChatRef,
	spec: &str,
	prompt: String,
	watch: bool,
) -> Result<Task, Error> {
	let home = home_of(session, parent)?;
	let pane = open_chat(session, spec)?;
	// What a machine's agents did not open on another is out of their hands
	// there ([`Session::task_pane`]).
	if home != LOCAL && hosts::host_of(pane.id) != home {
		return Err(Error::NotYours(spec.to_owned()));
	}
	let thread = pane.agent.thread.as_ref().ok_or(Error::NoChat)?;
	let chat = ChatRef(thread.id.clone());
	// A chat another agent opened answers to that one, and the ones the
	// caller works for wait for it: asking them would go round in a circle.
	let theirs = thread
		.parent
		.as_ref()
		.is_some_and(|opened| *opened != parent.0);
	if theirs || session.works_for(parent, &chat) {
		return Err(Error::NotYours(spec.to_owned()));
	}
	let title = thread
		.title
		.clone()
		.unwrap_or_else(|| tasks::title_of(&prompt));
	let agent = pane
		.agent
		.command
		.as_deref()
		.map(|line| line.strip_prefix("tern acp ").unwrap_or(line))
		.filter(|id| valid_id(id))
		.unwrap_or_default()
		.to_owned();
	let (at, cwd) = (hosts::host_of(pane.id), pane.dir.path.clone());
	let task =
		Record { cwd, agent, ..record(session, home, at, parent, chat, title, prompt, watch) };
	add(session, home, task)
}

/// What `pane`'s agent waits on.
fn asked(pane: &Pane) -> Option<(Prompt, Request)> {
	attention::request(pane.term.as_ref()?.screen())
}

/// The answers `prompt` takes, as `request` tells them.
fn choices(prompt: &Prompt, request: &Request) -> Vec<(Answer, Choice)> {
	let named = |answer: Answer, label: String| {
		let id = match answer {
			// `Answer::as_str` stops at what a notification offers.
			Answer::Option(at) => format!("opt:{at}"),
			answer => answer.as_str().to_owned(),
		};
		let effect = effect(prompt, request, answer);
		(answer, Choice { id, label, effect })
	};
	let mut all: Vec<_> = (0..=u8::MAX)
		.zip(&request.options)
		.map(|(at, label)| named(Answer::Option(at), label.clone()))
		.collect();
	if all.is_empty() {
		all.push(named(Answer::Once, tr!("stage.tasks.allow_once").into_owned()));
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
		.filter(|choice| request.complete || choice.effect == Effect::Deny)
		.collect();
	let Request { id, text, detail, complete, .. } = request;
	Question { request: id, text, detail, complete, options }
}

/// What `answer` does to what `prompt` asks. A sheet's buttons do not show how
/// long they last (its default may well be a lasting one), so one allows just
/// once only where its chat says so ([`Request::once`]).
fn effect(prompt: &Prompt, request: &Request, answer: Answer) -> Effect {
	match (&prompt.action, answer) {
		(_, Answer::Deny) => Effect::Deny,
		(PromptAction::ToolApproval { .. }, Answer::Once) => Effect::Once,
		(PromptAction::PermissionOverlay { option_ids, deny_btn_id, .. }, Answer::Option(at)) => {
			let at = usize::from(at);
			if deny_btn_id.is_some() && option_ids.get(at) == deny_btn_id.as_ref() {
				Effect::Deny
			} else if request.once.get(at) == Some(&true) {
				Effect::Once
			} else {
				Effect::Lasting
			}
		},
		_ if prompt.kind == attention::AskKind::Permission => Effect::Lasting,
		_ => Effect::Reply,
	}
}

/// Answers the approval or question a task waits on; one its chat asks in
/// another turn is none of the task's. An agent may grant a permission only
/// once: lasting ones, and those that may be, stay the user's to give.
///
/// `request` is the one the answer is for ([`Question::request`]), as whoever
/// answers read it: nothing is said to another that took its place. One not
/// known in full nobody, the user included, can allow from here.
///
/// # Errors
/// [`Error::NotYours`], [`Error::NoQuestion`], [`Error::Replaced`],
/// [`Error::Incomplete`] or [`Error::BadAnswer`].
pub(crate) fn answer(
	session: &mut Session,
	caller: &Caller,
	spec: &str,
	request: &str,
	reply: &Reply,
) -> Result<Task, Error> {
	let (host, task) = owned(session, caller, spec)?;
	let pane = session.task_pane(host, &task).ok_or(Error::Unreachable)?;
	let id = pane.id;
	let (prompt, asked) = asked(pane)
		.filter(|_| !task.state.ended() && tasks::asks_for(&task, pane))
		.ok_or(Error::NoQuestion)?;
	if asked.id != request.trim() {
		return Err(Error::Replaced);
	}
	let wanted = match reply {
		Reply::Option(wanted) | Reply::Text(wanted) => wanted.trim(),
	};
	let choice = choices(&prompt, &asked)
		.into_iter()
		.find(|(_, choice)| match reply {
			Reply::Option(_) => choice.id == wanted,
			Reply::Text(_) => choice.label.to_lowercase() == wanted.to_lowercase(),
		})
		.map(|(answer, choice)| (answer, choice.effect));
	let Some((answer, effect)) = choice else {
		return Err(Error::BadAnswer(wanted.to_owned()));
	};
	if !asked.complete && effect != Effect::Deny {
		return Err(Error::Incomplete);
	}
	if effect == Effect::Lasting && *caller != Caller::User {
		return Err(Error::BadAnswer(wanted.to_owned()));
	}
	if !needs::deliver(session, id, &prompt, answer) {
		return Err(Error::Unreachable);
	}
	view(session, host, &task.id)
}

/// Has the task's parent woken when its current turn ends (`on`), or not.
/// Watching a turn that ended already wakes it at once.
///
/// # Errors
/// [`Error::NotYours`], [`Error::Unknown`] or [`Error::Ambiguous`].
pub(crate) fn watch(
	session: &mut Session,
	caller: &Caller,
	spec: &str,
	on: bool,
) -> Result<Task, Error> {
	let (host, task) = owned(session, caller, spec)?;
	watch_task(session, host, &task, on)
}

fn watch_task(session: &mut Session, host: HostId, task: &Record, on: bool) -> Result<Task, Error> {
	session.change_task(host, Op::Watch { task: task.id.clone(), on })?;
	view(session, host, &task.id)
}

/// Cancels a task: its turn is stopped, its queued prompts are dropped and
/// its chat stays open.
///
/// # Errors
/// [`Error::NotYours`], or [`Error::Ended`] when there is nothing to
/// cancel.
pub(crate) fn cancel(session: &mut Session, caller: &Caller, spec: &str) -> Result<Task, Error> {
	let (host, task) = owned(session, caller, spec)?;
	cancel_task(session, host, &task, matches!(caller, Caller::Agent(_)))
}

/// Cancels `task` of `host`'s ledger; `known`: its parent asked.
fn cancel_task(
	session: &mut Session,
	host: HostId,
	task: &Record,
	known: bool,
) -> Result<Task, Error> {
	session.change_task(host, Op::Cancel { task: task.id.clone(), known })?;
	let pane = session.task_pane(host, task).map(|p| p.id);
	if task.delivered
		&& let Some(pane) = pane.and_then(|id| session.pane_mut(id))
	{
		if pane.working() {
			agents::stop_turn(pane);
		} else if pane.agent.prompt.is_none() {
			pane.agent.pending = false;
		}
	}
	view(session, host, &task.id)
}
