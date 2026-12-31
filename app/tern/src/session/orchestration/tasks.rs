//! The window's part in delegated tasks: it opens the chats, hands them
//! their prompts, sees how they fare and wakes the chats that asked.
//!
//! What happened is kept in the [`Ledger`] of the parent chat's machine
//! ([`super::ledger`]). Of the windows attached there one works for a
//! parent at a time, the one whose claim the daemon granted; the others
//! follow along. A daemon too old to keep a ledger leaves it to the window
//! ([`Keeper::Window`]), and it goes with the window.
//!
//! A ledger is its machine's word, and that machine may be another's: any
//! program there that reaches its daemon can write to it. So what a remote
//! one asks for is held against what the window knows itself before anything
//! starts, or is typed, on any other machine ([`Session::task_pane`],
//! [`Session::launchable`], [`Session::may_reach`]).
//!
//! A chat is found by its thread key, wherever the window shows it now. A
//! prompt and a wake go out in two steps, the first of them kept before the
//! second is taken, so a window taking over from one that died in between
//! looks in the transcript for what arrived rather than sending it again.

use std::fmt::Write as _;

use serde_json::Value as Json;
use stencil_hash::HashMap;
use stencil_i18n::{Arg, tr};
use stencil_term::{status::State as Status, surface::SurfaceId};
use web_time::Instant;

use super::{
	Thread,
	api::{ChatRef, Reason, State},
	ledger::{
		self, Ask, LEASE, Ledger, Left, Mark, Notice, Op, Record, Refused, Told, Wake, WakeItem,
	},
};
#[cfg(native)]
use crate::view::services::Capability;
use crate::{
	attention,
	daemon::client::Client,
	plugins::ops::agents::{self, SendState, Turn},
	session::{
		LaunchRole, Pane, Session, Tab,
		hosts::{self, HostId, HostState, LOCAL},
		shell_events::SessionHandle,
		webdata,
	},
};

/// What a wake starts with, in every language (`stage.tasks.wake`).
const WAKE: &str = "[tern wake ";

/// How long a launched program may take to open its chat.
const OPEN_MS: u64 = 60_000;
/// How long an open chat may take to accept its first prompt, not counting
/// the time it waits for its user: `tern acp` downloads its agent's adapter
/// in there.
const READY_MS: u64 = 15 * 60_000;
/// How long a chat may be missing on a machine that just came back.
const REJOIN_MS: u64 = 10_000;
/// How long a program may take to open its chat again after a restart.
const RESUME_MS: u64 = 60_000;
/// How long a transcript taken over gets to show what was sent into it.
const SETTLE_MS: u64 = 5_000;
/// How long a chat at rest may take to show the reply of its turn: its
/// status and its last frame arrive apart.
const REST_MS: u64 = 2_000;
/// The same for a turn this window did not start.
const RESTORED_REST_MS: u64 = 30_000;
/// How long a chat at rest may take to go on once the last subagent of its
/// own reported.
const REPORT_MS: u64 = 10_000;
/// How long a working chat may stand still before its parent hears.
const STALL_MS: u64 = 15 * 60_000;
/// How long news waits for more of it: tasks that end together wake their
/// parent once. An agent waiting for an answer is not kept waiting.
pub(super) const GATHER_MS: u64 = 400;
/// How long it waits at most for the parent's other tasks to show how they
/// stand, just after a window opened or a turn stopped.
pub(super) const GATHER_MAX_MS: u64 = 3_000;
/// How soon a claim another window holds is asked for again.
const RECLAIM: std::time::Duration = std::time::Duration::from_secs(5);
/// How much sooner than the daemon the window gives its claim up.
const MARGIN: std::time::Duration = std::time::Duration::from_secs(2);
/// How long the window acts on a claim.
const HELD: std::time::Duration = LEASE.saturating_sub(MARGIN);

/// The window's copies of the ledgers, and the turns it follows.
pub(crate) struct Tasks {
	/// By the machine whose chats started the tasks.
	books:           HashMap<HostId, Book>,
	/// What the window saw of each task, by its ledger's machine and its id.
	runs:            HashMap<(HostId, String), Run>,
	/// What it saw of each wake, by the parent and its machine.
	wakes:           HashMap<(HostId, ChatRef), WakeRun>,
	/// The news waiting for more, by the parent and its machine.
	news:            HashMap<(HostId, ChatRef), News>,
	/// What the chats of ended tasks did since, by the ledger's machine and
	/// the task's id.
	after:           HashMap<(HostId, String), After>,
	/// The tasks it archived last, with what they said.
	#[cfg(native)]
	pub(super) kept: Vec<super::api::Kept>,
	/// The origin of its timers.
	origin:          Instant,
}

impl Default for Tasks {
	fn default() -> Self {
		Self {
			books:               HashMap::default(),
			runs:                HashMap::default(),
			wakes:               HashMap::default(),
			news:                HashMap::default(),
			after:               HashMap::default(),
			#[cfg(native)]
			kept:                Vec::new(),
			origin:              Instant::now(),
		}
	}
}

impl Tasks {
	/// What the window wrote down may not have been kept, and another may
	/// have acted since: it looks at the transcripts again before it sends
	/// anything, as a window taking over does.
	fn distrust(&mut self) {
		for run in self.runs.values_mut() {
			run.marked = false;
			run.open = None;
		}
		for run in self.wakes.values_mut() {
			run.made = false;
			run.open = None;
		}
	}
}

/// Who decides on a ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keeper {
	/// This window: its daemon is too old, or there is none.
	Window,
	/// The daemon behind connection `conn`; `listed` once it said what it
	/// keeps.
	Daemon { conn: u64, listed: bool },
	/// The daemon, out of reach now.
	Away,
}

/// A request to the daemon not answered yet.
enum Sent {
	List,
	Change,
	Claim(ChatRef, Instant),
}

/// One machine's ledger as the window holds it.
struct Book {
	ledger:  Ledger,
	keeper:  Keeper,
	waiting: HashMap<u64, Sent>,
	/// Until when the window works for a parent.
	leases:  HashMap<ChatRef, Instant>,
	/// When it last asked to.
	asked:   HashMap<ChatRef, Instant>,
	/// Tasks the window kept itself, for a daemon that now can.
	adopt:   Vec<Record>,
	/// The machine's system (`windows`, `linux`…), once its daemon said.
	os:      Option<String>,
}

/// Which shells an agent may run commands in, as far as the window can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shells {
	Posix,
	Windows,
	/// Its machine did not say.
	Unknown,
}

impl Shells {
	/// How else than `"$TERN_EXE" agents` the command is spelled there.
	pub(super) const fn others(self) -> &'static str {
		match self {
			Self::Posix => "",
			Self::Windows => {
				"\nIn PowerShell use & \"$env:TERN_EXE\" agents, in cmd use \"%TERN_EXE%\" agents."
			},
			Self::Unknown => "\nIn PowerShell use & \"$env:TERN_EXE\" agents.",
		}
	}
}

impl Book {
	fn new(keeper: Keeper) -> Self {
		Self {
			ledger: Ledger::default(),
			keeper,
			waiting: HashMap::default(),
			leases: HashMap::default(),
			asked: HashMap::default(),
			adopt: Vec::new(),
			os: None,
		}
	}

	fn disconnect(&mut self) {
		self.waiting.clear();
		self.leases.clear();
		self.asked.clear();
	}

	fn send(&mut self, client: &Client, ask: &Ask, sent: Sent) {
		match serde_json::to_string(ask) {
			Ok(json) => {
				self.waiting.insert(client.tasks(json), sent);
			},
			Err(error) => tracing::error!(%error, "cannot encode an agent task request"),
		}
	}
}

/// What the window saw of a task's turn. Times are its own, in
/// milliseconds.
#[derive(Default)]
struct Run {
	turn:    u32,
	/// The link its chat was last seen over.
	link:    Option<u64>,
	/// Since when its chat is missing.
	missing: Option<u64>,
	/// Since when its program has no chat open.
	closed:  Option<u64>,
	/// Since when its chat is open.
	open:    Option<u64>,
	/// The window wrote the prompt's mark down itself.
	marked:  bool,
	/// The window handed the prompt over itself, or saw it come.
	sent:    bool,
	/// The window stopped the turn.
	stopped: bool,
	/// The window has had the turn before its eyes since it saw it at work:
	/// what ends it now ends it there, not a restart.
	live:    bool,
	/// The window saw its chat, which is the task's own
	/// ([`Session::task_pane`]).
	seen:    bool,
	/// The session that is and its folder, should it be closed meanwhile.
	session: Option<(String, std::path::PathBuf)>,
	/// Since when the chat rests.
	rest:    Option<u64>,
	/// When its agent, at rest, last had subagents of its own at work.
	below:   Option<u64>,
	/// The last frame seen, and when it came.
	frame:   Option<(u64, u64)>,
	/// The last look told how the turn stands: it runs, waits or is out of
	/// reach, rather than its screen being on the way or its end.
	sure:    bool,
	/// The request its agent waits on, by the frame it was read from: another
	/// one is news again.
	asked:   Option<(u64, String)>,
}

impl Run {
	/// Turn `turn`, which the task's chat went on with by itself.
	fn followed(turn: u32) -> Self {
		Self { turn, sent: true, live: true, seen: true, ..Self::default() }
	}
}

/// What the window saw of a chat after its task's turn ended. Times are its
/// own, in milliseconds.
#[derive(Default)]
struct After {
	turn:  u32,
	/// The chat, by its terminal and surface: one opened again reads its
	/// transcript anew, and shows prompts that joined a turn as turns.
	chat:  Option<(u64, SurfaceId)>,
	/// What it shows.
	shows: Option<Shows>,
	/// Those it showed as it rested, or since: another one starts a turn that
	/// came after.
	seen:  Vec<String>,
	/// How many it showed when last looked at.
	turns: usize,
	/// Since when it has shown the last of them.
	since: Option<u64>,
	/// They are known: the window saw the turn end there, or the chat has been
	/// at rest for a while, whatever it read before.
	known: bool,
	/// Since when it works though nobody wrote to it.
	work:  Option<u64>,
	/// The chat went on: what the ledger is to be told.
	next:  Option<Op>,
}

/// What the chat of an ended task shows as of a frame.
struct Shows {
	/// The frame.
	seq:     u64,
	/// The prompts of its turns.
	prompts: Vec<String>,
	/// Its agent said more than it had as the turn ended, though nobody wrote
	/// ([`Left::reply`]).
	more:    bool,
}

/// The last turn of a chat, newer than its task's.
struct Newest {
	/// Where the transcript ended before its prompt.
	mark:     Mark,
	/// That is news of tasks the chat started itself.
	wake:     bool,
	/// The agent said something to it, or it was stopped.
	answered: bool,
}

/// Who had a chat go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Author {
	/// Its user.
	User,
	/// Another chat's agent, which asked for something of its own.
	Agent,
	/// Agents it started, which reported back.
	News,
	/// Itself, though nobody wrote: work it left running came to something.
	Itself,
}

/// What the window saw of a wake.
#[derive(Default)]
struct WakeRun {
	id:   String,
	/// The window wrote the wake down itself.
	made: bool,
	/// The window sent it itself.
	sent: bool,
	/// Since when the parent's chat could take it.
	open: Option<u64>,
}

/// News a parent is to be woken for. Times are the window's own, in
/// milliseconds.
struct News {
	/// Since when there is some.
	since: u64,
	/// When the window looks again.
	rings: u64,
}

/// What a look at a task calls for.
enum Act {
	Nothing,
	/// Write it down.
	Note(Op),
	/// The prompt is about to go out: write down where the transcript ends.
	Mark(Mark),
	/// Hand the prompt over.
	Deliver(Json),
	/// The turn ended.
	End(State, Option<Reason>),
	/// Its agent cannot start, and this is why.
	Unstarted(String),
	/// Its agent went away in the middle of the turn, and this is why.
	Crashed(String),
	/// Its chat went on with another turn: so does the task.
	Follow(Op),
	/// Open its chat.
	Launch(HostId),
	/// Stop the turn under way.
	Stop,
	/// Wake its sleeping pane.
	Rouse,
}

/// A turn as the transcript shows it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct TurnView {
	/// Its prompt shows.
	started:          bool,
	/// All it said.
	pub(super) reply: Option<String>,
	/// Its last reply: what came after the last of its work.
	pub(super) last:  Option<String>,
	/// Another prompt came before a reply did.
	taken:            bool,
	/// The user wrote that one: it is no news of tasks the chat started
	/// itself.
	by_user:          bool,
	/// Its user stopped it: its last reply was cut off, though it may have
	/// said something.
	aborted:          bool,
	/// Another prompt came, before a reply or after: what the chat does now
	/// is no longer this turn's.
	pub(super) over:  bool,
}

/// Where `pane`'s transcript ends.
#[cfg(native)]
pub(super) fn mark_of(pane: &Pane) -> Mark {
	mark_at(&agents::transcript(pane))
}

/// Where `turns` end.
fn mark_at(turns: &[Turn]) -> Mark {
	let mut mark = Mark::default();
	for turn in turns {
		match turn {
			Turn::Prompt { id, .. } => {
				mark.prompts += 1;
				mark.prompt = Some(id.clone());
			},
			Turn::Reply { id, .. } => mark.reply = Some(id.clone()),
		}
	}
	mark
}

/// Where `pane`'s transcript ended before the turn it shows last
/// ([`before_last`]).
#[cfg(native)]
pub(super) fn mark_before_turn(pane: &Pane) -> Option<Mark> {
	before_last(&agents::transcript(pane))
}

/// Where `turns` ended before the last turn: that of the last prompt that
/// joined no other's. `None` when nobody asked anything.
fn before_last(turns: &[Turn]) -> Option<Mark> {
	let last = turns
		.iter()
		.rposition(|t| matches!(t, Turn::Prompt { steer: false, .. }))?;
	Some(mark_at(&turns[..last]))
}

/// The prompt of the last turn in `turns`: the last that joined no other's.
fn last_prompt(turns: &[Turn]) -> Option<&str> {
	turns.iter().rev().find_map(|turn| match turn {
		Turn::Prompt { text, steer: false, .. } => Some(text.as_str()),
		_ => None,
	})
}

/// The prompts of the turns in `turns`: those that joined no other's.
fn prompts_of(turns: &[Turn]) -> Vec<String> {
	turns
		.iter()
		.filter_map(|turn| match turn {
			Turn::Prompt { id, steer: false, .. } => Some(id.clone()),
			_ => None,
		})
		.collect()
}

/// Whether the agent said more after its reply `last`, with no prompt that
/// asked for it.
fn said_more(turns: &[Turn], last: &str) -> bool {
	let is_last = |turn: &Turn| matches!(turn, Turn::Reply { id, .. } if id == last);
	let after = turns.iter().rposition(is_last).map(|at| &turns[at + 1..]);
	after.is_some_and(|after| {
		last_prompt(after).is_none()
			&& after
				.iter()
				.any(|turn| matches!(turn, Turn::Reply { text, .. } if !text.trim().is_empty()))
	})
}

/// The last turn of `turns`; `None` when nobody asked anything.
fn newest(turns: &[Turn]) -> Option<Newest> {
	let text = last_prompt(turns)?;
	let mark = before_last(turns)?;
	let view = turn_view(turns, &mark);
	Some(Newest { mark, wake: is_wake(text), answered: view.reply.is_some() || view.aborted })
}

/// Whether `prompt` is news of tasks a chat started itself, or what one of
/// their agents has to say.
fn is_wake(prompt: &str) -> bool {
	let prompt = prompt.trim_start();
	prompt.starts_with(WAKE) || tern_mentions::is_message(prompt)
}

/// The turn whose prompt went in at `mark`. The first prompt after it is the
/// task's, however the chat shows it: agents fold and shorten long ones. A
/// transcript read again names its nodes anew, so there the prompts before
/// it are counted.
pub(super) fn turn_view(turns: &[Turn], mark: &Mark) -> TurnView {
	let is_prompt = |turn: &Turn| matches!(turn, Turn::Prompt { .. });
	let same = mark.prompts == 0
		|| turns
			.iter()
			.any(|t| matches!(t, Turn::Prompt { id, .. } if Some(id) == mark.prompt.as_ref()));
	let start = if mark.prompts == 0 {
		0
	} else if let Some(at) = turns
		.iter()
		.rposition(|t| matches!(t, Turn::Prompt { id, .. } if Some(id) == mark.prompt.as_ref()))
	{
		at + 1
	} else {
		let mut prompts = turns.iter().enumerate().filter(|(_, t)| is_prompt(t));
		match prompts.nth(mark.prompts - 1) {
			Some((at, _)) => at + 1,
			None => return TurnView::default(),
		}
	};
	let after = &turns[start..];
	let own = after.iter().position(is_prompt);
	let mut view = TurnView { started: own.is_some(), ..TurnView::default() };
	if own.is_none() && !same {
		return view;
	}
	for turn in &after[own.map_or(0, |at| at + 1)..] {
		match turn {
			Turn::Reply { id, text, aborted } => {
				if own.is_none() && Some(id) == mark.reply.as_ref() {
					continue;
				}
				view.aborted = *aborted;
				if !text.trim().is_empty() {
					// Its work stands between them.
					match &mut view.reply {
						Some(said) => said.extend(["\n\n", text]),
						said => *said = Some(text.clone()),
					}
					view.last = Some(text.clone());
				}
			},
			Turn::Prompt { steer: true, .. } => {},
			Turn::Prompt { text, .. } => {
				view.taken = view.reply.is_none();
				view.by_user = view.taken && !is_wake(text);
				view.over = true;
				break;
			},
		}
	}
	view
}

/// Whether `pane`'s agent waits for its user.
pub(super) fn awaits_user(pane: &Pane) -> bool {
	if pane.state() == Some(Status::Blocked) {
		return true;
	}
	let Some(term) = &pane.term else {
		return false;
	};
	let screen = term.screen();
	screen
		.surfaces()
		.live()
		.is_some_and(|live| live.doc().has_blocking_overlay())
		&& attention::prompt_all(screen, "").is_some()
}

/// Whether the agent of `task`, at rest in `chat`, waits for subagents of its
/// own: it goes on by itself with what they report, so its turn is not over.
fn awaits_subagents(task: &Record, chat: &stencil_term::surface::Surface) -> bool {
	task.launch
		&& tern_mentions::goes_on_by_itself(&task.agent)
		&& crate::agent_snapshot::tray_at_work(chat.doc()).is_some_and(|(_, names)| !names.is_empty())
}

/// Whether the parent of `task`, told `told` of its last turn, is to hear how
/// the agent goes on by itself: it got no result then, or the chat is not its
/// user's by now.
const fn hears_more(task: &Record, told: Option<Notice>) -> bool {
	match told {
		Some(Notice::Failed | Notice::Interrupted) => true,
		Some(Notice::Completed) => !task.taken,
		_ => false,
	}
}

/// What the parent of `task`, told `told` of its turn, is to know of the
/// commands its agent left running as that ended: how many, and whether it
/// hears of the task again once the agent took up what came of them
/// ([`Session::hears_again`]).
pub(super) fn left_running(task: &Record, told: Option<Notice>) -> Option<String> {
	let count = task.left_running()?;
	let again =
		task.launch && tern_mentions::goes_on_by_itself(&task.agent) && hears_more(task, told);
	Some(if again {
		tr!("stage.tasks.left_goes_on", count = count)
	} else {
		tr!("stage.tasks.left_running", count = count)
	})
}

/// Whether what `pane`'s agent asks is part of `task`: its prompt is in the
/// chat and no other followed, or Tern opened the chat for it and the agent
/// asks before it can start (a sign-in). Anything else belongs to a turn of
/// the user's or of another agent's, which `task` waits behind.
pub(super) fn asks_for(task: &Record, pane: &Pane) -> bool {
	if !task.delivered {
		return task.opens();
	}
	same_turn(task, pane)
}

/// Whether the turn `task` started, or joined, is the one `pane` shows last,
/// or would without a subagent's conversation in its place.
pub(super) fn same_turn(task: &Record, pane: &Pane) -> bool {
	task.mark.as_ref().is_some_and(|mark| {
		agents::own_transcript(pane).is_none_or(|turns| !turn_view(&turns, mark).over)
	})
}

/// Whether `session` is one of the agent of `task`.
pub(super) fn its_session(task: &Record, session: &str) -> bool {
	SessionHandle::parse(session).is_some_and(|session| match session {
		SessionHandle::Omp(_) => task.agent == "omp",
		SessionHandle::Acp(session) => session
			.split_once(':')
			.is_some_and(|(agent, _)| agent == task.agent),
	})
}

/// Why `task`'s program never got to open its chat in `pane`, if it did
/// not: it ended with a failure, or its machine could not run it; `linked`:
/// over the link the window saw the pane on, so its error is not the link's.
fn unstarted(task: &Record, pane: &Pane, linked: bool) -> Option<String> {
	if !task.opens() {
		return None;
	}
	if let Some(status) = pane.exited.filter(|&status| status != 0) {
		let said = pane.term.as_ref().or(pane.ended.as_ref()).map(last_lines);
		return Some(format!("{}exit status {status}", said.unwrap_or_default()));
	}
	pane
		.error
		.as_ref()
		.filter(|_| linked && pane.term.is_none())
		.cloned()
}

/// The last lines `term` shows, a line break after each.
fn last_lines(term: &stencil_term::Terminal) -> String {
	const LINES: usize = 4;
	let screen = term.screen();
	let mut lines: Vec<String> = (0..screen.rows())
		.rev()
		.map(|row| {
			let line: String = screen.runs(row).into_iter().map(|run| run.text).collect();
			line.trim_end().to_owned() + "\n"
		})
		.filter(|line| line != "\n")
		.take(LINES)
		.collect();
	lines.reverse();
	lines.concat()
}

/// The first line of `text`, short enough to name a task by.
pub(super) fn title_of(text: &str) -> String {
	text
		.trim()
		.lines()
		.next()
		.unwrap_or_default()
		.chars()
		.filter(|c| !c.is_control())
		.take(100)
		.collect()
}

impl Session {
	/// The panes showing `chat`: one, unless a machine claims another's.
	fn chat_panes(&self, chat: &ChatRef) -> impl Iterator<Item = &Pane> {
		self
			.panes
			.iter()
			.filter(|p| p.agent.thread.as_ref().is_some_and(|t| t.id == chat.0))
	}

	/// The pane showing `chat`, this machine's own if it has one.
	pub(super) fn chat_pane(&self, chat: &ChatRef) -> Option<&Pane> {
		self
			.chat_on(LOCAL, chat)
			.or_else(|| self.chat_panes(chat).next())
	}

	/// The pane of `host` showing `chat`.
	pub(super) fn chat_on(&self, host: HostId, chat: &ChatRef) -> Option<&Pane> {
		self.chat_panes(chat).find(|p| hosts::host_of(p.id) == host)
	}

	/// The pane `task` of `home`'s ledger works in.
	///
	/// A remote ledger names any chat it likes. On its own machine, and on one
	/// its agents may use ([`Session::may_reach`]), that is its business; on
	/// another it reaches only the chats the window opened for it there, whose
	/// threads that other machine keeps.
	pub(super) fn task_pane(&self, home: HostId, task: &Record) -> Option<&Pane> {
		let node = self.node_host(home, &task.node);
		let there = node.and_then(|node| self.chat_on(node, &task.chat));
		if home == LOCAL {
			// Its own word counts though the machine goes by another address
			// now.
			return there.or_else(|| self.chat_pane(&task.chat));
		}
		there.filter(|pane| {
			node.is_some_and(|node| self.may_reach(home, node))
				|| (task.launch
					&& pane
						.agent
						.thread
						.as_ref()
						.is_some_and(|t| t.parent.as_ref() == Some(&task.parent.0)))
		})
	}

	/// Whether agents of `home` may use other machines at all: this one's do,
	/// a remote one's when the user allowed it ([`Session::host_delegates`]).
	pub(crate) fn may_leave(&self, home: HostId) -> bool {
		home == LOCAL
			|| self
				.host(home)
				.is_some_and(|h| self.host_delegates(h.address()))
	}

	/// Whether agents of `home` may start agents on `node`, and read, message,
	/// answer and stop its chats: always on their own machine and from this one,
	/// elsewhere when they may leave ([`Self::may_leave`]). A host kept from
	/// other devices ([`Session::host_private`]) is kept from them too: to them
	/// there is no such machine.
	pub(crate) fn may_reach(&self, home: HostId, node: HostId) -> bool {
		home == node
			|| home == LOCAL
			|| (self.may_leave(home)
				&& self
					.host(node)
					.is_some_and(|h| !self.host_private(h.address())))
	}

	/// Whether queued `task` of `home`'s ledger may open its chat on `node`:
	/// false while the window does not know yet which agents run there.
	///
	/// # Errors
	/// Why it never may. The daemon of `home` checked nothing the window can
	/// rely on.
	fn launchable(&self, home: HostId, node: HostId, task: &Record) -> Result<bool, &'static str> {
		if home == LOCAL {
			return Ok(true);
		}
		if !crate::settings::agents::valid_id(&task.agent) {
			return Err("no agent goes by that id");
		}
		if !task.prompts.first().is_some_and(|p| ledger::fits(p)) {
			return Err("no prompt");
		}
		if !(1..=ledger::MAX_DEPTH).contains(&task.depth) {
			return Err("too deep");
		}
		// A chat opened under another's reference would pass for it.
		// One opened again may have called agents before, and have worked for
		// others, as this ledger knows.
		let known = self.chat_panes(&task.chat).next().is_some()
			|| self.task_records().any(|(host, t)| {
				let itself = host == home && t.id == task.id;
				let its = host == home && task.resume.is_some();
				!its && (t.parent == task.chat || (!itself && t.chat == task.chat))
			});
		if task.chat.0.is_empty() || known {
			return Err("its chat's reference is taken");
		}
		if task
			.resume
			.as_deref()
			.is_some_and(|session| !its_session(task, session))
		{
			return Err("no such session");
		}
		if node == home {
			return Ok(true);
		}
		if !self.may_reach(home, node) {
			return Err("its machine may not start agents on others");
		}
		// Its ledger may say they all ended.
		let busy = self
			.panes
			.iter()
			.filter(|p| hosts::host_of(p.id) != home && !agents::exited(p))
			.filter(|p| p.working() || p.state().is_none())
			.filter(|p| {
				let parent = p.agent.thread.as_ref().and_then(|t| t.parent.clone());
				parent.is_some_and(|parent| self.chat_on(home, &ChatRef(parent)).is_some())
			})
			.count();
		if busy >= ledger::MAX_RUNNING_TOTAL {
			return Err("too many run at once");
		}
		let Some(host) = self.host(node) else {
			return Ok(false);
		};
		let mut offered = self.agents_on(host).map(|(id, _)| id).peekable();
		if offered.peek().is_none() {
			return Ok(false);
		}
		if !offered.any(|id| id == task.agent) {
			return Err("that machine has no such agent");
		}
		Ok(true)
	}

	/// The shells of `host`'s agents.
	pub(super) fn shells(&self, host: HostId) -> Shells {
		if host == LOCAL && cfg!(native) {
			return if cfg!(windows) {
				Shells::Windows
			} else {
				Shells::Posix
			};
		}
		match self.tasks.books.get(&host).and_then(|b| b.os.as_deref()) {
			Some("windows") => Shells::Windows,
			Some(_) => Shells::Posix,
			None => Shells::Unknown,
		}
	}

	/// The window's timer, in milliseconds.
	fn tasks_ms(&self) -> u64 {
		#[cfg(test)]
		if let Some(ms) = self.test_clock_ms {
			return ms;
		}
		u64::try_from(self.tasks.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
	}

	/// The time a task's record gets.
	#[cfg_attr(not(test), expect(clippy::unused_self, reason = "tests set the session's time"))]
	pub(super) fn tasks_unix_ms(&self) -> u64 {
		#[cfg(test)]
		if let Some(ms) = self.test_clock_ms {
			return ms;
		}
		u64::try_from(stencil_time::clock::now().as_millisecond()).unwrap_or_default()
	}

	fn connected(&self, host: HostId) -> bool {
		self
			.host(host)
			.is_some_and(|h| h.link.state == HostState::Connected)
	}

	/// The address of `host` as agents of `home` may write it: this machine
	/// has none of its own.
	pub(super) fn address_from(&self, home: HostId, host: HostId) -> String {
		let Some(at) = self.host(host) else {
			return String::new();
		};
		if !at.is_local() {
			return at.address().to_owned();
		}
		if home == LOCAL {
			return String::from("local");
		}
		Some(self.own_name())
			.filter(|name| name != "local")
			.unwrap_or_else(|| at.name.clone())
	}

	/// The machine agents of `home` mean by `spec`, among those they may
	/// reach: its address, or its name, a connected one first. A name two
	/// connected machines share means neither: a machine names itself, and the
	/// work must not go to one that took another's.
	pub(super) fn host_called(&self, home: HostId, spec: &str) -> Option<HostId> {
		let there = || self.hosts().iter().filter(|h| self.may_reach(home, h.id));
		let named = || there().filter(|h| h.name.eq_ignore_ascii_case(spec));
		if let Some(at) = there().find(|h| self.address_from(home, h.id) == spec) {
			return Some(at.id);
		}
		let mut connected = named().filter(|h| h.link.state == HostState::Connected);
		match (connected.next(), connected.next()) {
			(Some(at), None) => Some(at.id),
			(Some(_), Some(_)) => None,
			(None, _) => named().next().map(|h| h.id),
		}
	}

	/// What agents of `home` call `host` in a command: `local` where they
	/// are, else its name, which is short and the user's own, while no other
	/// connected machine they may reach has it too; else its address.
	pub(super) fn called_from(&self, home: HostId, host: HostId) -> String {
		if host == home {
			return String::from("local");
		}
		let Some(at) = self.host(host) else {
			return String::new();
		};
		let name = at.name.as_str();
		// It goes into a command line, whatever the machine calls itself.
		let plain = name.starts_with(char::is_alphanumeric)
			&& !name.ends_with(' ')
			&& name
				.chars()
				.all(|c| c.is_alphanumeric() || "@._:-[] ".contains(c));
		let only = self
			.hosts()
			.iter()
			.filter(|h| self.may_reach(home, h.id) && h.link.state == HostState::Connected)
			.all(|h| h.id == host || !h.name.eq_ignore_ascii_case(name));
		if plain
			&& only
			&& !name.eq_ignore_ascii_case("local")
			&& self.host_called(home, name) == Some(host)
		{
			name.to_owned()
		} else {
			self.address_from(home, host)
		}
	}

	/// What other machines' windows would know this machine by.
	pub(super) fn own_name(&self) -> String {
		self
			.host(LOCAL)
			.and_then(|h| h.link.identity.as_ref()?.hops.last())
			.map_or_else(|| String::from("local"), |hop| format!("{}@{}", hop.user, hop.host))
	}

	/// The machine a record of `ledger`'s names as `node`, if the window has
	/// it.
	pub(super) fn node_host(&self, ledger: HostId, node: &str) -> Option<HostId> {
		if node.is_empty() {
			return Some(ledger);
		}
		self
			.hosts()
			.iter()
			.find(|h| !h.is_local() && h.address() == node)
			.map(|h| h.id)
			.or_else(|| (node == self.own_name()).then_some(LOCAL))
	}

	/// Every task the window knows, with the machine whose ledger has it.
	pub(super) fn task_records(&self) -> impl Iterator<Item = (HostId, &Record)> {
		self
			.tasks
			.books
			.iter()
			.flat_map(|(&host, book)| book.ledger.tasks.iter().map(move |task| (host, task)))
	}

	/// How many calls deep `host`'s `chat` is (0: a main agent's).
	pub(super) fn depth_on(&self, host: HostId, chat: &ChatRef) -> u8 {
		let Some(pane) = self.chat_on(host, chat) else {
			return 0;
		};
		let own = pane.agent.thread.as_ref().map_or(0, |t| t.depth);
		self
			.task_records()
			.filter(|(_, t)| t.chat == *chat && !t.state.ended())
			.filter(|&(at, t)| self.task_pane(at, t).is_some_and(|p| p.id == pane.id))
			.map(|(_, t)| t.depth)
			.fold(own, u8::max)
	}

	/// Follows `host`'s link: which daemon keeps its ledger now, if one does.
	fn sync_book(&mut self, host: HostId) {
		let client = self.host(host).and_then(|h| h.link.client().cloned());
		let book = self.tasks.books.entry(host);
		let Some(client) = client else {
			// Without a daemon the window keeps what it started itself.
			let book = book.or_insert_with(|| Book::new(Keeper::Window));
			if matches!(book.keeper, Keeper::Daemon { .. }) {
				book.keeper = Keeper::Away;
				book.disconnect();
			}
			return;
		};
		if !client.keeps_tasks() {
			book.or_insert_with(|| Book::new(Keeper::Window)).keeper = Keeper::Window;
			return;
		}
		let book = book.or_insert_with(|| Book::new(Keeper::Away));
		let conn = client.conn_id();
		if matches!(book.keeper, Keeper::Daemon { conn: at, .. } if at == conn) {
			return;
		}
		if book.keeper == Keeper::Window {
			book.adopt = std::mem::take(&mut book.ledger.tasks);
			book.ledger.wakes.clear();
		}
		book.disconnect();
		book.keeper = Keeper::Daemon { conn, listed: false };
		book.send(&client, &Ask::List, Sent::List);
		self.tasks.distrust();
	}

	/// Host `host`'s daemon said `json` of its ledger, as the answer to
	/// request `id` (0: to none).
	pub(in crate::session) fn hear_tasks(&mut self, host: HostId, id: u64, json: &str) {
		let Some(client) = self.host(host).and_then(|h| h.link.client().cloned()) else {
			return;
		};
		let Some(book) = self.tasks.books.get_mut(&host) else {
			return;
		};
		let told = match serde_json::from_str::<Told>(json) {
			Ok(told) => told,
			Err(error) => {
				tracing::warn!(host, line = error.line(), "cannot decode agent tasks");
				return;
			},
		};
		let sent = book.waiting.remove(&id);
		match told {
			Told::All { ledger, os } => {
				book.ledger = ledger;
				book.os = os;
				if let Keeper::Daemon { listed, .. } = &mut book.keeper {
					*listed = true;
				}
				for task in std::mem::take(&mut book.adopt) {
					if book.ledger.task(&task.id).is_none() {
						let change = Op::Add { task: Box::new(task) };
						book.send(&client, &Ask::Change { change }, Sent::Change);
					}
				}
			},
			Told::Changed { change } => book.ledger.take(change),
			Told::Freed { parent } => {
				book.asked.remove(&parent);
			},
			Told::Done => {
				if let Some(Sent::Claim(parent, at)) = sent {
					book.leases.insert(parent, at + HELD);
				}
			},
			Told::Refused { why } => match sent {
				Some(Sent::Claim(parent, _)) => {
					book.leases.remove(&parent);
				},
				Some(Sent::Change) => {
					tracing::debug!(host, ?why, "agent task change refused");
					book.leases.clear();
					book.send(&client, &Ask::List, Sent::List);
					self.tasks.distrust();
				},
				Some(Sent::List) | None => {},
			},
		}
		self.touch();
	}

	/// Makes change `op` in `host`'s ledger, and tells its daemon.
	///
	/// # Errors
	/// Why not; nothing changed then.
	pub(super) fn change_task(&mut self, host: HostId, op: Op) -> Result<(), Refused> {
		self.sync_book(host);
		let now = self.tasks_unix_ms();
		let client = self.host(host).and_then(|h| h.link.client().cloned());
		let book = self.tasks.books.get_mut(&host).ok_or(Refused::Unknown)?;
		match (book.keeper, client) {
			(Keeper::Window, _) => {
				book.ledger.apply(op, now)?;
			},
			(Keeper::Daemon { listed: true, .. }, Some(client)) => {
				book.ledger.apply(op.clone(), now)?;
				book.send(&client, &Ask::Change { change: op }, Sent::Change);
			},
			_ => return Err(Refused::Unknown),
		}
		self.touch();
		Ok(())
	}

	/// Whether the window may act for `parent` of `host` now: it works for
	/// it, and everything it said is kept. Asks to when it does not.
	fn acts_for(&mut self, host: HostId, parent: &ChatRef) -> bool {
		let client = self.host(host).and_then(|h| h.link.client().cloned());
		let Some(book) = self.tasks.books.get_mut(&host) else {
			return false;
		};
		match (book.keeper, client) {
			(Keeper::Window, _) => true,
			(Keeper::Daemon { listed: true, .. }, Some(client)) => {
				let now = Instant::now();
				let left = book
					.leases
					.get(parent)
					.map_or_default(|until| until.saturating_duration_since(now));
				let asks = book
					.asked
					.get(parent)
					.is_none_or(|at| now.duration_since(*at) >= RECLAIM);
				if left < LEASE / 2 && asks {
					book.asked.insert(parent.clone(), now);
					let claim = Ask::Claim { parent: parent.clone() };
					book.send(&client, &claim, Sent::Claim(parent.clone(), now));
				}
				!left.is_zero() && book.waiting.is_empty()
			},
			_ => false,
		}
	}

	/// Moves every task on as far as it goes now; true when something
	/// changed.
	pub(in crate::session) fn drive_tasks(&mut self) -> bool {
		let attached: Vec<HostId> = self
			.hosts()
			.iter()
			.filter(|h| h.link.client().is_some() || self.tasks.books.contains_key(&h.id))
			.map(|h| h.id)
			.collect();
		for &host in &attached {
			self.sync_book(host);
		}
		// A machine taken off the window takes its copy along.
		self.tasks.books.retain(|host, _| attached.contains(host));
		let mut changed = self.follow_sessions();
		self.look_after();
		for host in attached {
			for parent in self.active_parents(host) {
				// What the window keeps itself goes on at once; the daemon's
				// answer to each step brings the next.
				for _ in 0..8 {
					if !self.acts_for(host, &parent) || !self.drive_parent(host, &parent) {
						break;
					}
					changed = true;
				}
			}
		}
		let runs = std::mem::take(&mut self.tasks.runs);
		self.tasks.runs = runs
			.into_iter()
			.filter(|((at, id), _)| {
				self
					.task_records()
					.any(|(host, t)| host == *at && t.id == *id && !t.state.ended())
			})
			.collect();
		changed
	}

	/// Whether a pane of `host` shows `chat`, or did before another session
	/// was loaded in it: its tasks go on, and it hears of them once it is
	/// back.
	fn keeps_chat(&self, host: HostId, chat: &ChatRef) -> bool {
		self.panes.iter().any(|p| {
			hosts::host_of(p.id) == host
				&& p
					.agent
					.thread
					.as_ref()
					.is_some_and(|t| t.id == chat.0 || t.before.iter().any(|t| t.id == chat.0))
		})
	}

	/// The chats of `host` the window has and that something is left to do
	/// for.
	fn active_parents(&self, host: HostId) -> Vec<ChatRef> {
		let Some(book) = self.tasks.books.get(&host) else {
			return Vec::new();
		};
		let went_on: Vec<&ChatRef> = self
			.tasks
			.after
			.iter()
			.filter(|((at, _), after)| *at == host && after.next.is_some())
			.filter_map(|((_, id), _)| Some(&book.ledger.task(id)?.parent))
			.collect();
		let mut parents: Vec<ChatRef> = Vec::new();
		let asked = book.ledger.tasks.iter().map(|t| &t.parent);
		for parent in asked.chain(book.ledger.wakes.iter().map(|w| &w.parent)) {
			let active = || went_on.contains(&parent) || book.ledger.active(parent);
			if !parents.contains(parent) && active() && self.keeps_chat(host, parent) {
				parents.push(parent.clone());
			}
		}
		parents
	}

	/// Whether every daemon that keeps tasks has listed them.
	#[cfg(test)]
	pub(super) fn tasks_listed(&self) -> bool {
		let listed = |b: &Book| matches!(b.keeper, Keeper::Daemon { listed: true, .. });
		!self.tasks.books.is_empty() && self.tasks.books.values().all(listed)
	}

	/// Whether tasks go on that the window has to look after though nothing
	/// reaches it: timers and its claim run.
	pub(super) fn tasks_active(&self) -> bool {
		// A task goes on once its chat has worked unasked for a moment.
		let after = &self.tasks.after;
		after.values().any(|after| after.work.is_some())
			|| self
				.tasks
				.books
				.keys()
				.any(|&host| !self.active_parents(host).is_empty())
	}

	/// Moves each of `parent`'s tasks one step on, then wakes it when there
	/// is news; true when something changed.
	fn drive_parent(&mut self, host: HostId, parent: &ChatRef) -> bool {
		let Some(book) = self.tasks.books.get(&host) else {
			return false;
		};
		let tasks: Vec<Record> = book
			.ledger
			.tasks
			.iter()
			.filter(|t| t.parent == *parent && !t.state.ended())
			.cloned()
			.collect();
		let mut changed = false;
		for task in tasks {
			let mut run = self
				.tasks
				.runs
				.remove(&(host, task.id.clone()))
				.filter(|run| run.turn == task.turn)
				.unwrap_or_else(|| Run { turn: task.turn, ..Run::default() });
			run.sure = false;
			let act = self.look(host, &task, &mut run);
			changed |= self.act(host, &task, &mut run, act);
			self.tasks.runs.insert((host, task.id), run);
		}
		changed |= self.follow_ended(host, parent);
		changed | self.wake_parent(host, parent)
	}

	/// Whether the ledger of `host` has a task go on as its chat does
	/// ([`Op::Follow`]).
	fn follows(&self, host: HostId) -> bool {
		let keeper = self.tasks.books.get(&host).map(|book| book.keeper);
		match keeper {
			Some(Keeper::Window) => true,
			Some(Keeper::Daemon { listed: true, .. }) => self
				.host(host)
				.and_then(|h| h.link.client())
				.is_some_and(Client::follows_chats),
			_ => false,
		}
	}

	/// Sees which chats went on after their tasks ended. How such a chat
	/// stands is what its task shows, not how a turn of it once ended.
	fn look_after(&mut self) {
		let mut all = std::mem::take(&mut self.tasks.after);
		let mut seen: HashMap<(HostId, String), After> = HashMap::default();
		for (&host, book) in &self.tasks.books {
			if !self.follows(host) {
				continue;
			}
			// The window has few chats, however many tasks a ledger remembers.
			for pane in &self.panes {
				let Some(thread) = &pane.agent.thread else {
					continue;
				};
				let ended = |t: &&Record| t.launch && t.state.ended() && t.chat.0 == thread.id;
				for task in book.ledger.tasks.iter().filter(ended) {
					let key = (host, task.id.clone());
					if seen.contains_key(&key) {
						continue;
					}
					let mut after = all
						.remove(&key)
						.filter(|after| after.turn == task.turn)
						.unwrap_or_else(|| After { turn: task.turn, ..After::default() });
					after.next = self.look_ended(host, task, &mut after);
					seen.insert(key, after);
				}
			}
		}
		self.tasks.after = seen;
	}

	/// What the ledger of `host` is to be told of `task`, which ended, if its
	/// chat went on since.
	fn look_ended(&self, host: HostId, task: &Record, after: &mut After) -> Option<Op> {
		let now = self.tasks_ms();
		let pane = self.task_pane(host, task).filter(|pane| {
			let at = hosts::host_of(pane.id);
			let awake = !pane.hibernated && !pane.waking && !agents::exited(pane);
			awake && self.connected(at) && self.may_reach(host, at)
		});
		let Some((pane, chat)) = pane.and_then(|pane| Some((pane, agents::chat(pane)?))) else {
			*after = After { turn: after.turn, ..After::default() };
			return None;
		};
		let shown = Some((pane.terminal_instance(), chat.key()));
		if after.chat != shown {
			*after = After { turn: after.turn, chat: shown, ..After::default() };
		}
		if after
			.shows
			.as_ref()
			.is_none_or(|shows| shows.seq != chat.seq())
		{
			let turns = agents::own_transcript(pane)?;
			let last = task.left.as_ref().and_then(|left| left.reply.as_deref());
			after.shows = Some(Shows {
				seq:     chat.seq(),
				prompts: prompts_of(&turns),
				more:    last.is_some_and(|last| said_more(&turns, last)),
			});
		}
		let shows = after.shows.as_ref().map_or(&[][..], |shows| &shows.prompts);
		let working = pane.in_turn();
		if !after.known {
			if working {
				// Still the turn's end, or the window opened as the chat went on.
				let turns = agents::own_transcript(pane)?;
				if task.delivered && turn_view(&turns, task.mark.as_ref()?).over {
					return self.follow(task, newest(&turns)?);
				}
			} else {
				// It may be reading its transcript still.
				if after.since.is_none() || after.seen.last() != shows.last() {
					(after.seen, after.turns, after.since) = (shows.to_vec(), shows.len(), Some(now));
				}
				after.known = now.saturating_sub(after.since?) >= SETTLE_MS;
			}
			// Its agent may do so by itself, as whoever saw the turn end noted.
			return task
				.left
				.as_ref()
				.and_then(|_| self.went_on_unasked(task, pane, after));
		}
		let turns = std::mem::replace(&mut after.turns, shows.len());
		if let Some(last) = shows.last()
			&& !after.seen.contains(last)
		{
			if !working && shows.len() <= turns {
				// Its user went back in it, which has some agents tell all that is
				// left again, and wrote nothing yet.
				after.seen.extend_from_slice(shows);
				return None;
			}
			(after.turns, after.work) = (turns, None);
			let newest = newest(&agents::own_transcript(pane)?)?;
			// One nobody has taken up yet may still end nowhere. It may have gone
			// in where the task's own did, which its user wrote anew.
			return (working || newest.answered).then(|| self.went_on(task, newest));
		}
		self.went_on_unasked(task, pane, after)
	}

	/// Has `task`, which ended, go on with what its agent does in `pane` though
	/// nobody wrote: once it works for a moment, as one just stopped may take
	/// its time. One that left commands running may be done sooner, with a word
	/// on what came of them, or ask for something at once.
	fn went_on_unasked(&self, task: &Record, pane: &Pane, after: &mut After) -> Option<Op> {
		let now = self.tasks_ms();
		let working = pane.in_turn();
		let asks = working && task.left.is_some() && after.work.is_some();
		let works = asks || working && pane.state() == Some(Status::Working);
		after.work = works.then(|| after.work.unwrap_or(now));
		let worked = after
			.work
			.is_some_and(|since| now.saturating_sub(since) >= REST_MS);
		let more = after.shows.as_ref().is_some_and(|shows| shows.more);
		let mark = task.mark.clone().filter(|_| worked || more)?;
		Some(Op::Follow {
			task: task.id.clone(),
			turn: task.turn,
			mark,
			user: false,
			watch: self.hears_again(task, Author::Itself),
		})
	}

	/// Has `task` go on with the turn `newest` of its chat; `None` for one it
	/// has already.
	fn follow(&self, task: &Record, newest: Newest) -> Option<Op> {
		(task.mark.as_ref() != Some(&newest.mark) || !task.delivered)
			.then(|| self.went_on(task, newest))
	}

	/// Has `task` go on with the turn `newest` of its chat.
	fn went_on(&self, task: &Record, newest: Newest) -> Op {
		let author = self.author(task, &newest);
		Op::Follow {
			task:  task.id.clone(),
			turn:  task.turn,
			watch: self.hears_again(task, author),
			mark:  newest.mark,
			user:  author == Author::User,
		}
	}

	/// Who asked for the turn `newest` of the chat of `task`.
	fn author(&self, task: &Record, newest: &Newest) -> Author {
		let went_in =
			|mark: &Mark| (mark.prompts, &mark.prompt) == (newest.mark.prompts, &newest.mark.prompt);
		if newest.wake {
			Author::News
		} else if self.task_records().any(|(_, t)| {
			t.chat == task.chat && t.id != task.id && t.mark.as_ref().is_some_and(went_in)
		}) {
			Author::Agent
		} else {
			Author::User
		}
	}

	/// Whether the parent of `task` hears how the newer turn of its chat ends,
	/// though it was told how the one before did: it got no result then, and
	/// the user went on; or that turn waited for agents of its own, and the
	/// last of them just reported; or it left commands running, which came to
	/// something. What others want of the chat, and what its user talks about in
	/// there besides, is not for the parent.
	fn hears_again(&self, task: &Record, author: Author) -> bool {
		// Their news may be on its way to it still.
		let waits = |t: &Record| t.watched && (!t.state.ended() || t.due().is_some());
		match author {
			Author::User => matches!(task.told, Some(Notice::Failed | Notice::Interrupted)),
			Author::Agent => false,
			// It was told all there was.
			Author::Itself if task.left.is_none() => false,
			Author::News | Author::Itself => {
				hears_more(task, task.told)
					&& !self
						.task_records()
						.any(|(_, t)| t.parent == task.chat && waits(t))
			},
		}
	}

	/// Has `parent`'s ended tasks go on whose chats did; true when one does.
	fn follow_ended(&mut self, host: HostId, parent: &ChatRef) -> bool {
		let Some(book) = self.tasks.books.get(&host) else {
			return false;
		};
		let mut next = Vec::new();
		for task in book.ledger.tasks.iter().filter(|t| t.parent == *parent) {
			let key = (host, task.id.clone());
			let went = self
				.tasks
				.after
				.get_mut(&key)
				.filter(|after| after.turn == task.turn)
				.and_then(|after| after.next.take());
			if let Some(op) = went {
				next.push((key, task.turn + 1, op));
			}
		}
		let mut changed = false;
		for (key, turn, op) in next {
			match self.change_task(host, op) {
				Ok(()) => {
					self.tasks.runs.insert(key, Run::followed(turn));
					changed = true;
				},
				Err(why) => tracing::debug!(host, task = %key.1, ?why, "agent task did not go on"),
			}
		}
		changed
	}

	/// Does what a look at `task` called for; true when it changed.
	fn act(&mut self, host: HostId, task: &Record, run: &mut Run, act: Act) -> bool {
		let pane = self.task_pane(host, task).map(|p| p.id);
		let (id, turn) = (task.id.clone(), task.turn);
		let mut op = match act {
			Act::Nothing => return false,
			Act::Note(op) => op,
			Act::Follow(op) => {
				let went = self.change_task(host, op).is_ok();
				if went {
					*run = Run::followed(turn + 1);
				}
				return went;
			},
			Act::Mark(mark) => {
				run.marked = true;
				Op::Mark { task: id, turn, mark }
			},
			Act::Deliver(event) => {
				let Some(pane) = pane.and_then(|id| self.pane_mut(id)) else {
					return false;
				};
				agents::deliver_chat(pane, event);
				(run.sent, run.live) = (true, true);
				Op::Delivered { task: id, turn }
			},
			Act::End(to, reason) => {
				// A prompt it took up without ever reporting work must not
				// leave it pending: it is free for its next.
				if let Some(pane) = pane.and_then(|id| self.pane_mut(id))
					&& pane.agent.prompt.is_none()
				{
					pane.agent.pending = false;
				}
				// Under a reason older Terns know ([`Record::why`]).
				let by_user = reason == Some(Reason::UserStopped);
				let reason = if by_user {
					Some(Reason::Interrupted)
				} else {
					reason
				};
				Op::Step { task: id, turn, to, reason, error: None, by_user, left: None }
			},
			// The same.
			Act::Unstarted(error) => Op::Step {
				task: id,
				turn,
				to: State::Failed,
				reason: Some(Reason::LaunchTimeout),
				error: Some(error),
				by_user: false,
				left: None,
			},
			Act::Crashed(error) => Op::Step {
				task: id,
				turn,
				to: State::Failed,
				reason: Some(Reason::AgentError),
				error: Some(error),
				by_user: false,
				left: None,
			},
			Act::Launch(at) => {
				self.launch_task(host, at, task);
				Op::Step {
					task: id,
					turn,
					to: State::Starting,
					reason: None,
					error: None,
					by_user: false,
					left: None,
				}
			},
			Act::Stop => {
				run.stopped = true;
				if let Some(pane) = pane.and_then(|id| self.pane_mut(id)) {
					agents::stop_turn(pane);
				}
				return false;
			},
			Act::Rouse => {
				if let Some(pane) = pane {
					self.wake_pane(pane);
				}
				return false;
			},
		};
		if let Op::Step { to, left, .. } = &mut op
			&& to.ended()
		{
			*left = self.left_by(host, task);
		}
		match self.change_task(host, op) {
			Ok(()) => {
				self.saw_end(host, task, run);
				true
			},
			Err(why) => {
				tracing::debug!(host, task = %task.id, ?why, "agent task step refused");
				false
			},
		}
	}

	/// What the agent of `task`, whose turn just ended, leaves at work in its
	/// chat: nothing outlives its program.
	fn left_by(&self, host: HostId, task: &Record) -> Option<Left> {
		let pane = self
			.task_pane(host, task)
			.filter(|pane| !agents::exited(pane))?;
		let chat = pane.term.as_ref()?.screen().surfaces().live()?;
		let jobs = crate::agent_snapshot::chat_job_count(chat.doc());
		(jobs > 0).then(|| Left {
			jobs:  u32::try_from(jobs).unwrap_or(u32::MAX),
			reply: agents::own_transcript(pane).and_then(|turns| mark_at(&turns).reply),
		})
	}

	/// Keeps what the chat of `task` said if its turn just ended there, and
	/// notes how it rests: what comes after that has the task go on
	/// ([`Self::look_ended`]).
	fn saw_end(&mut self, host: HostId, task: &Record, run: &Run) {
		let ended = self
			.tasks
			.books
			.get(&host)
			.and_then(|book| book.ledger.task(&task.id))
			.filter(|now| now.turn == task.turn && now.state.ended())
			.cloned();
		let Some(ended) = ended else {
			return;
		};
		#[cfg(native)]
		if ended.delivered {
			use super::api::Kept;
			let kept = Kept::of_turn(self, host, &ended)
				.or_else(|| Kept::closed(self, host, &ended, run.session.as_ref()?));
			if let Some(kept) = kept {
				kept.save(self);
			}
		}
		#[cfg(not(native))]
		let _ = run;
		if !ended.launch {
			return;
		}
		let rests = self.task_pane(host, &ended).and_then(|pane| {
			let turns = agents::own_transcript(pane)?;
			let chat = (pane.terminal_instance(), agents::chat(pane)?.key());
			Some((chat, prompts_of(&turns)))
		});
		let Some((chat, seen)) = rests else {
			return;
		};
		let after = After {
			turn: task.turn,
			chat: Some(chat),
			turns: seen.len(),
			seen,
			known: true,
			..After::default()
		};
		self.tasks.after.insert((host, task.id.clone()), after);
	}

	/// Give a task its own background tab. Activating it even briefly would
	/// put an unseen child into the tab and host navigation history.
	fn launch_task(&mut self, home: HostId, at: HostId, task: &Record) {
		let depth = self.depth_on(home, &task.parent).saturating_add(1);
		let space = self.last_space_on(at).unwrap_or_else(|| {
			let focus = self.focus_id();
			let space = self.new_space_on(at, None);
			if let Some(focus) = focus {
				self.focus(focus);
			}
			space
		});
		let command = self.task_command(at, task);
		let id =
			self.add_pane_on(space, task.cwd.clone(), Some(command), LaunchRole::Auto, None, None);
		if let Some(pane) = self.pane_mut(id) {
			let parent = Some(task.parent.0.clone());
			pane.agent.thread = Some(Thread {
				depth: task.depth.max(depth),
				..Thread::with_id(task.chat.0.clone(), parent, Some(title_of(&task.title)))
			});
		}
		let tab = self.id_on(at);
		self.push_tab(Tab::alone(tab, space, id));
		self.touch();
	}

	/// What `task`, a task of `host`'s ledger, calls for now.
	fn look(&self, host: HostId, task: &Record, run: &mut Run) -> Act {
		let now = self.tasks_ms();
		let step = |to: State| {
			if task.state.leads_to(to) {
				let (task, turn) = (task.id.clone(), task.turn);
				let (reason, error, left) = (None, None, None);
				Act::Note(Op::Step { task, turn, to, reason, error, by_user: false, left })
			} else {
				Act::Nothing
			}
		};
		let fail = |why: Reason| Act::End(State::Failed, Some(why));
		// Out of reach is no failure: it may well be working there. One that
		// still waits to start waits on.
		let away = |run: &mut Run| {
			*run = Run {
				turn: run.turn,
				marked: run.marked,
				sent: run.sent,
				stopped: run.stopped,
				seen: run.seen,
				session: run.session.take(),
				..Run::default()
			};
			if task.state == State::Queued {
				Act::Nothing
			} else {
				step(State::Offline)
			}
		};
		let Some(pane) = self.task_pane(host, task) else {
			let node = self.node_host(host, &task.node);
			// A machine it may not use and one there is not look the same from
			// there: how its task fares must not tell them apart.
			let may = node.is_some_and(|node| self.may_reach(host, node));
			if host != LOCAL && !may && !run.seen {
				if task.state != State::Queued {
					let act = away(run);
					run.sure = true;
					return act;
				}
				run.sure = true;
				let since = *run.missing.get_or_insert(now);
				return if self.may_leave(host) && now.saturating_sub(since) < RESUME_MS {
					// The window may still be getting its machines back.
					Act::Nothing
				} else {
					fail(Reason::NotAllowed)
				};
			}
			let node = node.filter(|&node| self.connected(node));
			let Some(node) = node else {
				let act = away(run);
				run.sure = true;
				return act;
			};
			if task.opens() && task.state == State::Queued {
				return match self.launchable(host, node, task) {
					Ok(true) => Act::Launch(node),
					Ok(false) => Act::Nothing,
					Err(why) => {
						tracing::warn!(host, node, why, "did not start a remote machine's task");
						fail(Reason::NotAllowed)
					},
				};
			}
			// Gone from a link it was seen over: closed. On a new link its
			// structure may still be on its way.
			let link = self.host(node).map(|h| h.link.incarnation);
			if run.link.is_some() && run.link == link {
				return fail(Reason::Gone);
			}
			let since = *run.missing.get_or_insert(now);
			return if now.saturating_sub(since) >= REJOIN_MS {
				fail(Reason::Gone)
			} else {
				Act::Nothing
			};
		};
		run.seen = true;
		let at = hosts::host_of(pane.id);
		// The user took the right back: what runs goes on, and nothing more
		// goes in.
		let may = self.may_reach(host, at);
		if !task.delivered && !may {
			return fail(Reason::NotAllowed);
		}
		let link = self.host(at).map(|h| h.link.incarnation);
		if !task.delivered
			&& self.connected(at)
			&& let Some(error) = unstarted(task, pane, run.link.is_some() && run.link == link)
		{
			return Act::Unstarted(error);
		}
		if !self.connected(at) || (pane.error.is_some() && pane.term.is_none() && !pane.is_gone()) {
			// Its machine is gone, or just back and its screen on the way.
			let act = away(run);
			run.sure = !self.connected(at);
			return act;
		}
		run.missing = None;
		run.link = link;
		if agents::exited(pane) {
			return fail(Reason::Gone);
		}
		if pane.hibernated || pane.waking {
			run.live = false;
			return if pane.hibernated {
				Act::Rouse
			} else {
				Act::Nothing
			};
		}
		let session = pane.chat_session().map(SessionHandle::text);
		if session.is_some() && session != run.session.as_ref().map(|(session, _)| session.as_str()) {
			run.session = session.map(|session| (session.to_owned(), pane.dir.path.clone()));
		}
		let none = Mark::default();
		let turns = agents::own_transcript(pane).filter(|_| task.delivered);
		let view = match &turns {
			Some(turns) => turn_view(turns, task.mark.as_ref().unwrap_or(&none)),
			// A subagent's conversation stands in its place, or none yet.
			None => TurnView { started: task.delivered, ..TurnView::default() },
		};
		// Its user stopped it and went on, or had more to say: the task is over
		// when its chat is, and what counts is what came last. One opened again
		// at rest shows prompts that joined the turn as turns.
		if view.over
			&& task.launch
			&& may
			&& !task.interrupt
			&& self.follows(host)
			&& let Some(newest) = turns.as_deref().and_then(newest)
			&& (pane.in_turn() || run.live && newest.answered)
			&& let Some(op) = self.follow(task, newest)
		{
			return Act::Follow(op);
		}
		if awaits_user(pane) {
			// The time its user takes counts against nothing.
			(run.closed, run.open, run.rest, run.frame) = (None, None, None, None);
			run.sure = true;
			let its = if task.delivered {
				!view.over
			} else {
				asks_for(task, pane)
			};
			return if its {
				if self.asks_anew(host, task, pane, run) {
					// By way of a turn that runs, which every ledger knows: the
					// next look has it wait again, and its parent hears.
					step(State::Running)
				} else {
					step(State::AwaitingApproval)
				}
			} else if task.delivered {
				step(State::Running)
			} else if task.state == State::Offline {
				step(State::Starting)
			} else {
				Act::Nothing
			};
		}
		let chat = pane
			.term
			.as_ref()
			.and_then(|t| t.screen().surfaces().live())
			.filter(|live| live.chat());
		let Some(chat) = chat else {
			(run.open, run.live) = (None, false);
			// One that was at work may be back in a moment; a program just
			// starting takes its time.
			run.sure = !task.delivered;
			let since = *run.closed.get_or_insert(now);
			let waited = now.saturating_sub(since);
			return if task.delivered {
				if waited >= RESUME_MS {
					fail(Reason::Interrupted)
				} else {
					Act::Nothing
				}
			} else if waited >= if task.launch { OPEN_MS } else { RESUME_MS } {
				fail(if task.opens() {
					Reason::LaunchTimeout
				} else {
					Reason::Gone
				})
			} else if task.launch {
				step(State::Starting)
			} else {
				Act::Nothing
			};
		};
		run.closed = None;
		let open = *run.open.get_or_insert(now);
		if !task.delivered {
			run.sure = true;
			return Self::look_unsent(task, run, pane, now.saturating_sub(open), step);
		}
		let turn = pane.in_turn() || pane.agent.prompt.is_some();
		if task.interrupt && task.join.is_none() && may && turn && !run.stopped {
			return Act::Stop;
		}
		// A chat at rest whose subagents work on, which it goes on with. What
		// comes of them is part of a task that has the chat for itself; one of
		// any other chat is over with its turn.
		let rests =
			!turn && !task.launch && pane.working() && tern_mentions::goes_on_by_itself(&task.agent);
		let working = turn || pane.working() && !rests;
		// A prompt nobody took up yet: unless it shows in the transcript,
		// where a turn may end without ever reporting work.
		let pending = pane.agent.pending && !view.started && view.reply.is_none();
		if working {
			run.below = None;
		} else if awaits_subagents(task, chat) {
			run.below = Some(now);
		}
		let reports = !(run.stopped || view.taken || view.aborted)
			&& pane.state() != Some(Status::Error)
			&& run
				.below
				.is_some_and(|at| now.saturating_sub(at) < REPORT_MS);
		if let Some(error) = agents::start_error(pane).filter(|_| !working) {
			if !view.started && view.reply.is_none() {
				// It waits in a chat that sends it nowhere.
				return Act::Unstarted(error);
			}
			if view.aborted {
				return Act::Crashed(error);
			}
		} else if working || pending || reports {
			run.live |= working;
			run.rest = None;
			run.sure = true;
			if task.state != State::Running {
				return step(State::Running);
			}
			let seq = chat.seq();
			let (seen, since) = *run.frame.get_or_insert((seq, now));
			let stall = |on| {
				let (task, turn) = (task.id.clone(), task.turn);
				Act::Note(Op::Stall { task, turn, on })
			};
			if seen != seq {
				run.frame = Some((seq, now));
				return if task.stalled {
					stall(false)
				} else {
					Act::Nothing
				};
			}
			return if !task.stalled && now.saturating_sub(since) >= STALL_MS {
				stall(true)
			} else {
				Act::Nothing
			};
		}
		if pane.state() == Some(Status::Error) && !pane.agent.pending {
			return agents::failure(pane).map_or_else(|| fail(Reason::AgentError), Act::Crashed);
		}
		// How it ended is not to be seen: that it did is.
		if turns.is_none() && pane.state() != Some(Status::Done) && !rests {
			return Act::Nothing;
		}
		if run.stopped || view.taken || view.aborted {
			// Its parent may have asked for that itself, and a chat read again
			// after a restart shows a turn cut off as one stopped.
			let parents = run.stopped || task.interrupt;
			let users = view.by_user || (view.aborted && run.live);
			return fail(if users && !parents {
				Reason::UserStopped
			} else {
				Reason::Interrupted
			});
		}
		// Whether the turn is known to be over, not cut off by a restart.
		let over = run.sent || pane.state() == Some(Status::Done) || rests;
		if view.reply.is_some() && over {
			return Act::End(State::Done, None);
		}
		let since = *run.rest.get_or_insert(now);
		if now.saturating_sub(since) < if over { REST_MS } else { RESTORED_REST_MS } {
			return Act::Nothing;
		}
		if over || view.reply.is_some() {
			Act::End(State::Done, None)
		} else {
			fail(Reason::Interrupted)
		}
	}

	/// What `task`, whose prompt is not known to be in its open chat `pane`,
	/// calls for; the chat has been open for `open` milliseconds.
	fn look_unsent(
		task: &Record,
		run: &Run,
		pane: &Pane,
		open: u64,
		step: impl Fn(State) -> Act,
	) -> Act {
		let Some(prompt) = task.prompts.first() else {
			return Act::Nothing;
		};
		let Some(turns) = agents::own_transcript(pane) else {
			// Where the prompt goes in is not to be seen yet.
			return if !task.opens() {
				Act::Nothing
			} else if open >= READY_MS {
				Act::End(State::Failed, Some(Reason::LaunchTimeout))
			} else {
				step(State::Starting)
			};
		};
		let arrived = |mark| turn_view(&turns, mark).started;
		if let Some(mark) = &task.mark
			&& (run.sent || (!run.marked && arrived(mark)))
		{
			// Whoever wrote the mark down got as far as sending it.
			return Act::Note(Op::Delivered { task: task.id.clone(), turn: task.turn });
		}
		// It takes no prompt until its user does something about it. Still
		// installing, or signing in, it says nothing of the kind.
		if let Some(error) = agents::start_error(pane) {
			return Act::Unstarted(error);
		}
		let current = task
			.join
			.as_ref()
			.filter(|_| !task.launch && pane.in_turn())
			.map(|_| mark_at(&turns));
		let join = task
			.join
			.as_ref()
			.zip(current.as_ref())
			.is_some_and(|(asked, now)| asked.prompt == now.prompt && asked.prompts == now.prompts);
		match agents::chat_input(pane, prompt, join) {
			SendState::Unsupported => Act::End(State::Failed, Some(Reason::Unsupported)),
			SendState::Waiting if task.opens() => {
				if open >= READY_MS {
					Act::End(State::Failed, Some(Reason::LaunchTimeout))
				} else {
					step(State::Starting)
				}
			},
			// Busy with something else: its turn comes.
			SendState::Waiting => Act::Nothing,
			SendState::Ready(event) => {
				if task.mark.is_some() && !run.marked && open < SETTLE_MS {
					return Act::Nothing;
				}
				let mark = current.unwrap_or_else(|| mark_at(&turns));
				if run.marked && task.mark.as_ref() == Some(&mark) {
					Act::Deliver(event)
				} else {
					Act::Mark(mark)
				}
			},
		}
	}

	/// Whether `task`'s agent, which waits in `pane`, asks something else than
	/// what its parent was told of: the one request answered, the next may
	/// stand there at once.
	fn asks_anew(&self, host: HostId, task: &Record, pane: &Pane, run: &mut Run) -> bool {
		let Some(screen) = pane.term.as_ref().map(stencil_term::Terminal::screen) else {
			return false;
		};
		let seq = screen.surfaces().live().map_or(0, |live| live.seq());
		if run.asked.as_ref().is_some_and(|(at, _)| *at == seq) {
			return false;
		}
		let Some((_, request)) = attention::request(screen) else {
			return false;
		};
		let told = task.told == Some(Notice::Approval);
		let telling = self
			.tasks
			.books
			.get(&host)
			.is_some_and(|book| book.ledger.wake(&task.parent).is_some());
		match &mut run.asked {
			Some((_, id)) if *id != request.id && told && task.state == State::AwaitingApproval => {
				run.asked = None;
				true
			},
			// What it is being told of is the one before: look again after.
			Some((_, id)) if *id != request.id && telling => false,
			asked => {
				*asked = Some((seq, request.id));
				false
			},
		}
	}

	/// Wakes `parent` when there is news and it rests; true when the ledger
	/// changed.
	fn wake_parent(&mut self, host: HostId, parent: &ChatRef) -> bool {
		let now = self.tasks_ms();
		let Some(book) = self.tasks.books.get(&host) else {
			return false;
		};
		let wake = book.ledger.wake(parent).cloned();
		let due: Vec<WakeItem> = book
			.ledger
			.tasks
			.iter()
			.filter(|t| t.parent == *parent)
			.filter_map(|t| Some(WakeItem { task: t.id.clone(), turn: t.turn, notice: t.due()? }))
			.collect();
		if due.is_empty() || wake.is_some() {
			self.tasks.news.remove(&(host, parent.clone()));
		}
		if wake.is_none() && (due.is_empty() || self.gathers(host, parent, &due, now)) {
			return false;
		}
		let Some(pane) = self.chat_on(host, parent) else {
			return false;
		};
		let pane_id = pane.id;
		if pane.hibernated {
			self.wake_pane(pane_id);
			return false;
		}
		let Some(wake) = wake else {
			// It hears of everything that ended meanwhile once it rests.
			if !matches!(agents::chat_send_state(pane, "."), SendState::Ready(_)) {
				return false;
			}
			let id = short_key();
			self.tasks.wakes.insert((host, parent.clone()), WakeRun {
				id: id.clone(),
				made: true,
				..WakeRun::default()
			});
			let wake = Wake { id, parent: parent.clone(), items: due };
			return self.change_task(host, Op::Wake { wake }).is_ok();
		};
		let arrived = agents::transcript(pane)
			.iter()
			.any(|t| matches!(t, Turn::Prompt { text, .. } if text.contains(&wake.id)));
		// What its tasks have gone on from since is no news any more.
		let stale = |item: &WakeItem| {
			let task = self
				.tasks
				.books
				.get(&host)
				.and_then(|b| b.ledger.task(&item.task));
			task.is_none_or(|task| task.turn != item.turn)
		};
		let wake =
			Wake { items: wake.items.into_iter().filter(|item| !stale(item)).collect(), ..wake };
		if wake.items.is_empty() {
			return self.change_task(host, Op::Woken { id: wake.id }).is_ok();
		}
		let text = self.wake_text(host, &wake);
		let state = agents::chat_send_state(pane, &text);
		let run = self.tasks.wakes.entry((host, parent.clone())).or_default();
		if run.id != wake.id {
			*run = WakeRun { id: wake.id.clone(), ..WakeRun::default() };
		}
		if !arrived && !run.sent {
			let SendState::Ready(event) = state else {
				run.open = None;
				return false;
			};
			let open = *run.open.get_or_insert(now);
			if !run.made && now.saturating_sub(open) < SETTLE_MS {
				return false;
			}
			run.sent = true;
			agents::deliver_chat(self.pane_mut(pane_id).expect("the parent's chat"), event);
		}
		self.change_task(host, Op::Woken { id: wake.id }).is_ok()
	}

	/// Whether `parent`'s news `due` waits for more at `now`: a moment for
	/// what ends together, and up to [`GATHER_MAX_MS`] while another task it
	/// watches has yet to show how it stands. One known to run, to be out of
	/// reach or to wait for its turn keeps nobody waiting.
	fn gathers(&mut self, host: HostId, parent: &ChatRef, due: &[WakeItem], now: u64) -> bool {
		if due.iter().any(|item| item.notice == Notice::Approval) {
			return false;
		}
		let unsure = self.tasks.books.get(&host).is_some_and(|book| {
			book.ledger.tasks.iter().any(|t| {
				t.parent == *parent
					&& t.watched
					&& !t.state.ended()
					&& self
						.tasks
						.runs
						.get(&(host, t.id.clone()))
						.is_none_or(|run| run.turn == t.turn && !run.sure)
			})
		});
		let news = self
			.tasks
			.news
			.entry((host, parent.clone()))
			.or_insert(News { since: now, rings: now });
		let waited = now.saturating_sub(news.since);
		if waited >= if unsure { GATHER_MAX_MS } else { GATHER_MS } {
			return false;
		}
		if now >= news.rings {
			news.rings = now + GATHER_MS;
			self.look_again_in(std::time::Duration::from_millis(GATHER_MS));
		}
		true
	}

	/// Has the window look at its tasks again in `wait`, should nothing else
	/// have it do so. A browser tab looks every other second while tasks go on
	/// ([`Session::waiting_for_reply_frame`]).
	#[cfg(native)]
	pub(crate) fn look_again_in(&self, wait: std::time::Duration) {
		let wake = self.waker_for(Capability::Session);
		let timer = stencil_thread::Builder::new("tern-task-news", stencil_thread::Qos::Utility)
			.spawn(move || {
				std::thread::sleep(wait);
				wake.wake();
			});
		if let Err(error) = timer {
			tracing::warn!(%error, "cannot time the news of agent tasks");
		}
	}

	#[cfg(not(native))]
	#[expect(clippy::unused_self, reason = "the native one's signature")]
	pub(crate) const fn look_again_in(&self, _: std::time::Duration) {}

	/// What `wake` says: what each task came to, the commands its agent left
	/// running and where to read it, never what it replied; of one that waits,
	/// also what for and the answers it takes.
	fn wake_text(&self, host: HostId, wake: &Wake) -> String {
		let mut text = tr!("stage.tasks.wake", id = Arg::display(&wake.id));
		let ledger = self.tasks.books.get(&host).map(|b| &b.ledger);
		for item in &wake.items {
			let task = ledger.and_then(|l| l.task(&item.task));
			let title = task.map_or("", |t| t.title.as_str());
			let what = match item.notice {
				Notice::Completed => tr!("stage.tasks.wake_completed"),
				Notice::Failed if task.and_then(Record::why) == Some(Reason::NotStarted) => {
					tr!("stage.tasks.wake_not_started")
				},
				Notice::Failed => tr!("stage.tasks.wake_failed"),
				// Its parent hears of a task cancelled only when the user did it.
				Notice::Interrupted if task.is_some_and(|t| t.state == State::Cancelled) => {
					tr!("stage.tasks.wake_cancelled")
				},
				Notice::Interrupted if task.and_then(Record::why) == Some(Reason::UserStopped) => {
					tr!("stage.tasks.wake_user_stopped")
				},
				Notice::Interrupted => tr!("stage.tasks.wake_interrupted"),
				Notice::NotAllowed => tr!("stage.tasks.wake_not_allowed"),
				Notice::Approval => tr!("stage.tasks.wake_approval"),
				Notice::Stalled => tr!("stage.tasks.wake_stalled", minutes = STALL_MS / 60_000).into(),
			};
			let _ = write!(text, "\n- {title} ({}): {what}", item.task);
			if let Some(note) = task.and_then(|t| t.note.as_deref()) {
				let _ = write!(text, " ({})", one_line(note));
			}
			// They wait for a word of its parent's.
			let waiting = task.map_or(0, |task| if task.state.ended() { task.queued() } else { 0 });
			if waiting > 0 {
				let _ = write!(text, " ({})", tr!("stage.tasks.wake_waiting", count = waiting));
			}
			if let Some(left) = task.and_then(|task| left_running(task, Some(item.notice))) {
				let _ = write!(text, "\n  {left}");
			}
			#[cfg(native)]
			if item.notice == Notice::Approval
				&& let Some(task) = task
				&& let Some(question) = super::api::question_of(self, host, task)
			{
				question.brief(&mut text);
			}
		}
		text.push('\n');
		text.push_str(&tr!("stage.tasks.wake_read"));
		if wake
			.items
			.iter()
			.any(|item| item.notice == Notice::Approval)
		{
			text.push('\n');
			text.push_str(&if self.settings.agents.answer_approvals {
				tr!("stage.tasks.wake_answer")
			} else {
				tr!("stage.tasks.wake_users_answer")
			});
		}
		text.push_str(self.shells(host).others());
		text
	}
}

/// What only the operations ask ([`super::api`]).
#[cfg(native)]
impl Session {
	/// The address `host` goes by in the ledger of `ledger`'s machine, in any
	/// window: none for that machine itself.
	pub(super) fn node_key(&self, ledger: HostId, host: HostId) -> String {
		if host == ledger {
			String::new()
		} else if host == LOCAL {
			self.own_name()
		} else {
			self.host(host).map_or_default(|h| h.address().to_owned())
		}
	}

	/// Whether `host`'s daemon keeps the tasks of its chats.
	pub(super) fn keeps_tasks(&self, host: HostId) -> bool {
		self
			.host(host)
			.and_then(|h| h.link.client())
			.is_some_and(Client::keeps_tasks)
	}

	/// Whether `chat` works, directly or not, for `target`.
	pub(super) fn works_for(&self, chat: &ChatRef, target: &ChatRef) -> bool {
		let mut seen = vec![chat.clone()];
		let mut at = 0;
		while let Some(chat) = seen.get(at).cloned() {
			if chat == *target {
				return true;
			}
			at += 1;
			let parents: Vec<ChatRef> = self
				.task_records()
				.filter(|(_, t)| t.chat == chat && !t.state.ended())
				.filter(|&(at, t)| self.task_pane(at, t).is_some())
				.map(|(_, t)| t.parent.clone())
				.chain(
					self
						.chat_pane(&chat)
						.and_then(|p| p.agent.thread.as_ref()?.parent.clone())
						.map(ChatRef),
				)
				.collect();
			for parent in parents {
				if !seen.contains(&parent) {
					seen.push(parent);
				}
			}
		}
		false
	}

	/// `record` of `host`'s ledger as [`super::api`] shows it.
	pub(super) fn task_view(&self, host: HostId, record: &Record) -> super::api::Task {
		let node = match self.node_host(host, &record.node) {
			Some(LOCAL) => String::from("local"),
			Some(at) => self.host(at).map_or_default(|h| h.address().to_owned()),
			None => record.node.clone(),
		};
		super::api::Task {
			id: record.id.clone(),
			chat: record.chat.clone(),
			parent: record.parent.clone(),
			host: self
				.node_host(host, &record.node)
				.map_or_else(|| record.node.clone(), |at| self.called_from(LOCAL, at)),
			node,
			cwd: record.cwd.clone(),
			checkout: record
				.setup
				.worktree
				.as_ref()
				.and_then(|_| self.task_pane(host, record))
				.map(|pane| pane.dir.path.clone())
				.filter(|dir| *dir != record.cwd),
			agent: record.agent.clone(),
			title: record.title.clone(),
			state: record.state,
			reason: record.why(),
			turn: record.turn,
			queued: record.queued(),
			watched: record.watched,
			background: record.left_running(),
			persists: self
				.tasks
				.books
				.get(&host)
				.is_some_and(|b| b.keeper != Keeper::Window),
			setup: record.setup.clone(),
			note: record.note.clone(),
			created_ms: record.created_ms,
			updated_ms: record.updated_ms,
			ended_ms: record.ended_ms,
		}
	}
}

impl Session {
	/// Where a task `pane`'s chat starts on `node` works: its own directory,
	/// or on another machine that of the agent or shell used there last. With
	/// none to inherit, the start folder of that one's session, or of the
	/// session the task opens in.
	pub(super) fn task_dir(&self, pane: &Pane, node: HostId) -> std::path::PathBuf {
		let used = if hosts::host_of(pane.id) == node {
			Some(pane)
		} else {
			self
				.panes
				.iter()
				.filter(|p| hosts::host_of(p.id) == node && p.body.is_program())
				.max_by_key(|p| self.focus_recency(p.id))
		};
		if let Some(dir) = used.and_then(Self::inherited_dir) {
			return dir.to_owned();
		}
		used
			.and_then(|p| self.pane_space(p.id))
			.or_else(|| self.last_space_on(node))
			.map_or_else(
				|| {
					if node == LOCAL {
						self.local_home()
					} else {
						hosts::remote_home()
					}
				},
				|space| self.start_folder(space),
			)
	}

	/// `dir` as the machine `node` reads it.
	#[cfg(native)]
	pub(super) fn task_path(node: HostId, dir: &std::path::Path) -> std::path::PathBuf {
		crate::plugins::ops::layout::launch_dir(node, Some(dir), std::path::Path::new(""))
	}
}

/// `text` on one line, short enough for a wake.
pub(super) fn one_line(text: &str) -> String {
	const MAX: usize = 300;
	let mut line = String::new();
	for word in text.split_whitespace() {
		if !line.is_empty() {
			line.push(' ');
		}
		line.extend(word.chars().filter(|c| !c.is_control()));
		if line.len() > MAX {
			line.truncate(line.floor_char_boundary(MAX));
			line.push('…');
			break;
		}
	}
	line
}

/// A key short enough to type, for a task or wake.
pub(super) fn short_key() -> String {
	webdata::space_key().chars().take(12).collect()
}
