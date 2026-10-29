//! Folds ACP session updates into the structured transcript (`model.rs`).
//!
//! One live turn at a time: [`Transcript::submit`] pushes the user's prompt
//! and opens it (ACP doesn't echo live prompts), [`Transcript::apply`] lands
//! each `session/update` in it, and [`Transcript::end_turn`] closes it from
//! the `session/prompt` answer. Updates arriving with no live turn (a
//! `session/load` replay, agent-initiated output) go into a turn created as
//! done.
//!
//! API, for the controller:
//! - entries: [`Transcript::push`], [`Transcript::update`] (mutate one in
//!   place), [`Transcript::clear`], and the shorthands [`Transcript::notice`],
//!   [`Transcript::error`]; read with [`Transcript::get`];
//! - turns: `submit(text, images, now)`, `apply(update, now, &mut blob) ->
//!   Effect`, `end_turn(End, now)`, `working()` (the live plan's `in_progress`
//!   entry);
//! - session state the updates carry is in the public [`Transcript::session`]
//!   ([`Session`]: commands, mode, config options, usage, rate limit, title);
//!   `apply`'s [`Effect`] names what changed (`Effect::Title` → OSC 2);
//! - view state: `terminal_changed(id)` and `toggle(key, collapsed)` bump the
//!   containing entry's revision; `fold(key)` reads a toggle back;
//! - text: `last_assistant_text()` (`/copy`), `user_text(index)` (the user
//!   card's Copy), `tool_title(id)` (a permission request's tool);
//! - calls: `tool(id)` finds any call, top-level or nested;
//! - subagents: a call whose `_meta.claudeCode.parentToolUseId` names a known
//!   call becomes its child (in `Turn::nested`, listed in the parent's
//!   `Tool::children`, never a block); message and thought chunks with that
//!   `_meta` go to the parent's `Tool::said` / `Tool::thought`. Codex runs a
//!   collab agent in its own thread: `apply_thread(thread, update, …)` lands
//!   that thread's updates under the collab call that named it in
//!   `rawInput.receiverThreadIds` (`false`: no call claims the thread);
//! - native subagents (`subagent(owner, update, now)`): a spawn draws as a
//!   synthetic `task` call keyed by the child's session id and claims that
//!   thread, so `apply_thread(child, …)` lands the child's calls and text under
//!   it (a Codex collab call never re-claims it); a final state settles the
//!   call and drops the child's later updates; `subagents()` is the roster
//!   (depth-first: each subagent right after its owner);
//! - schema subagents: `subagent_update` (seen on the owner's session, so
//!   through `apply` for the open session's children and `apply_thread(owner,
//!   …)` for a subagent's) announces or patches the same synthetic card (one
//!   per child, whichever path announced it); its `state` sets the card's,
//!   `capabilities.cancel` makes the roster row cancellable; an idle child
//!   stays open. `session_message` / `session_message_chunk` land on the card
//!   of the subagent they were sent to (its prompt) or by (what it said);
//! - plans by id: `plan_update` is one [`Block::PlanDoc`] per `planId`,
//!   replaced in place (fold key `<planId>/plan`; a local `file://` plan is
//!   read when the update arrives), `plan_removed` hides it; the v1 `plan`
//!   stays the turn's checklist;
//! - fork points: `fork_point(index)` names the turn's last assistant message
//!   (`messageId`, text fingerprint, occurrence) for `session/fork`;
//! - steering: `steer(text, images, now)` splits the live turn at a user card;
//!   the part before stays a segment whose calls still update, `end_turn`
//!   settles every segment and the footer sits on the last; `retract` takes
//!   back the whole submission (its prompt, steers and segments);
//! - reveal: `reveal_folds(id)` names the folds to open so call `id` shows;
//! - `notice` and `compaction_update` / `compaction_summary_chunk` become
//!   [`Block::Notice`] / [`Block::Compaction`] blocks (a compaction's fold key
//!   is `<compactionId>/compaction`);
//! - `tool_call_update` is a PATCH: absent fields keep their value; `_meta`
//!   merges into `Tool::meta` (top-level keys replace, `claudeCode` merges by
//!   key);
//! - message ids: a text, thought or replayed user chunk whose `messageId`
//!   differs from the one its block (card) started with starts a new one;
//!   chunks without an id append as before;
//! - replays keep their content: a replayed prompt's images upload (the card's
//!   thumbnails), its resource links and embedded resources become chips; a
//!   blob resource anywhere is an attachment chip; content whose
//!   `annotations.audience` is only `assistant` is dropped;
//! - a live read of a local image file shows the file, not the re-encoded copy
//!   the agent sent the model (when Tern draws it); a replay shows the copy, as
//!   the file may have changed since;
//! - Cursor's notifications draw as calls keyed by their `toolCallId`: `todos`
//!   (a todo card, merged by todo id), `cursor_task` (an agent card),
//!   `generated_image` (the image, else its path), `cursor_plan` /
//!   `cursor_plan_outcome` (a plan card, pending until answered);
//! - agent-initiated turns (Qwen's `_qwencode/start_turn`): `agent_turn` opens
//!   a live turn labelled by its source, `end_agent_turn` ends it; a submit
//!   ends it first;
//! - vendor `_meta`: fast-agent's `parentToolCallId` nests a call like Claude's
//!   `parentToolUseId`, its `status_line` sets the turn's footer line; Codex's
//!   `_meta.codex` on `session_info_update` turns `error` (deduped), `closed`
//!   and `archived` into notices.
//!
//! Every mutation bumps the changed entry's `rev`; `view::Main` caches built
//! nodes per entry and rebuilds only entries whose `rev` moved. Times are
//! wall-clock milliseconds passed in as `now` (see [`now_ms`]).

use std::{
	collections::{HashMap, HashSet},
	fmt::Write as _,
	io::Read as _,
	path::Path,
	time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use stencil_acp::{
	acp,
	ext::{self, Quota, RateLimit, Subagent, SubagentState, cursor},
};
use stencil_image::Format;

use crate::model::{
	Attachment, Block, CardAction, Compaction, CompactionStatus, Entry, Failure, Notice, PlanBody,
	PlanDoc, TermBuf, Thinking, Tokens, Tone, Tool, ToolStatus, Turn, TurnStatus, User,
	assistant_only, meta_name, meta_parent,
};

/// Where a tool call lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Loc {
	/// The entry (a turn).
	entry: usize,
	/// Where in the turn.
	slot:  Slot,
}

/// A call's place in its turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
	/// `Turn::blocks[i]`.
	Block(usize),
	/// `Turn::nested[i]`.
	Nested(usize),
}

/// The call at `slot` of `turn`.
fn slot_mut(turn: &mut Turn, slot: Slot) -> Option<&mut Tool> {
	match slot {
		Slot::Block(i) => match turn.blocks.get_mut(i)? {
			Block::Tool(tool) => Some(tool),
			_ => None,
		},
		Slot::Nested(i) => turn.nested.get_mut(i),
	}
}

/// Wall-clock milliseconds since the Unix epoch (the `now` every method
/// takes).
pub fn now_ms() -> u64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// One entry with its identity and revision.
#[derive(Debug)]
pub struct Item {
	/// Unique within the transcript (the node key is `e<id>`).
	pub id:    u64,
	/// Bumped on every change to the entry.
	pub rev:   u64,
	/// The entry.
	pub entry: Entry,
}

/// An amount of money (`usage_update.cost`), shown by `view::money`.
#[derive(Clone, Debug, PartialEq)]
pub struct Cost {
	/// The amount.
	pub amount:   f64,
	/// Its ISO 4217 currency code (`USD`, `EUR`).
	pub currency: String,
}

/// The session's context window and spend (`usage_update`).
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
	/// Tokens in context.
	pub used: u64,
	/// The context window.
	pub size: u64,
	/// What the session cost so far, when reported.
	pub cost: Option<Cost>,
}

/// Session-level state the updates carry.
#[derive(Clone, Debug, Default)]
pub struct Session {
	/// `available_commands_update`.
	pub commands:   Vec<acp::AvailableCommand>,
	/// The current mode id (`current_mode_update`).
	pub mode:       Option<String>,
	/// `config_option_update` (the whole set).
	pub config:     Vec<acp::SessionConfigOption>,
	/// `usage_update`.
	pub usage:      Option<Usage>,
	/// `session_info_update.title`.
	pub title:      Option<String>,
	/// The account's rate limit (Claude's `usage_update._meta`), kept until a
	/// later update carries another.
	pub rate_limit: Option<RateLimit>,
}

/// One subagent of the roster ([`Transcript::subagents`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentRow {
	/// Its card's call id (for `view::transcript::tool_node`).
	pub id:          String,
	/// Its display name.
	pub name:        String,
	/// What it was asked to do.
	pub task:        String,
	/// Where it stands.
	pub status:      ToolStatus,
	/// When it spawned (wall-clock ms).
	pub started:     u64,
	/// How long it ran, once settled (ms).
	pub took:        Option<u64>,
	/// How many calls it made (not counting its own subagents).
	pub tools:       usize,
	/// How deep it nests: 0 for the open session's own subagents.
	pub depth:       usize,
	/// What it has said so far.
	pub output:      String,
	/// Its session id (what `session/cancel` names).
	pub session:     String,
	/// The agent lets the client stop its current work
	/// (`subagent_update.capabilities.cancel`) and it hasn't settled.
	pub cancellable: bool,
}

/// A subagent (`subagent_spawned`, `subagent_update`) and the synthetic call
/// drawing it.
#[derive(Clone, Debug)]
struct Agent {
	/// Its session id: the thread its updates arrive on.
	id:          String,
	/// Its card's call id (the session id, `<id>#<n>` for a re-spawn).
	call:        String,
	/// The owner's card call id (`None`: the open session's own).
	owner:       Option<String>,
	/// Its display name.
	name:        String,
	/// What it was asked to do.
	task:        String,
	/// How deep it nests (0: the open session's own).
	depth:       usize,
	/// Its final state, once the private path reported one (the schema's
	/// `idle` doesn't end a child: it can be messaged again).
	state:       Option<SubagentState>,
	/// `capabilities.cancel` was given: the client may stop its work.
	cancellable: bool,
	/// A message to it (`session_message`) set its card's prompt; the
	/// description no longer does.
	prompted:    bool,
}

/// A message between sessions (`session_message`,
/// `session_message_chunk`) as it landed on a subagent's card.
#[derive(Clone, Debug)]
struct Relay {
	/// The card's call id.
	call:     String,
	/// Sent to the subagent (its prompt), else sent by it (what it said).
	to_child: bool,
	/// Its text so far.
	text:     String,
}

/// What a `session_message` or `session_message_chunk` does to its message's
/// text.
enum RelayText {
	/// Upsert without content: unchanged.
	Keep,
	/// Upsert with content (empty: cleared).
	Replace(String),
	/// A chunk.
	Append(String),
}

impl RelayText {
	/// Applies this to the message's `text`.
	fn apply(self, text: &mut String) {
		match self {
			Self::Keep => {},
			Self::Replace(new) => *text = new,
			Self::Append(more) => text.push_str(&more),
		}
	}
}

/// Where 'Fork from here' on a turn forks (`Transcript::fork_point`): the
/// fields of `session/fork._meta.jetbrains.air.fork`.
///
/// Claude resolves `message_id` against its assistant message ids
/// (`msg_…`, the `messageId` its chunks carry), falling back to the
/// fingerprint of the message group's text and its occurrence; Codex resolves
/// it against the item ids of its turns (its agent message chunks carry the
/// item id) and forks after the turn holding it, falling back to the
/// fingerprint of an agent message's text. Both read the same id: the
/// `messageId` of the turn's last text block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkPoint {
	/// The assistant message's `messageId`.
	pub message_id:  String,
	/// `sha256:<hex>` of the message's full text.
	pub fingerprint: Option<String>,
	/// Which message with that text it is, counting from the transcript's
	/// start (1-based).
	pub occurrence:  Option<u32>,
}

/// What an applied update changed outside the entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
	/// Only entries (or nothing).
	Entries,
	/// [`Session::commands`].
	Commands,
	/// [`Session::mode`].
	Mode,
	/// [`Session::config`].
	Config,
	/// [`Session::usage`].
	Usage,
	/// [`Session::title`].
	Title,
}

/// How a turn ended.
#[derive(Clone, Debug)]
pub enum End {
	/// `session/prompt` answered: the response as sent (its `usage` is read
	/// from the JSON; the schema crate gates the field).
	Response(Value),
	/// `session/prompt` failed.
	Failed {
		/// The JSON-RPC code.
		code:    i64,
		/// Its message.
		message: String,
	},
	/// Abandoned without an answer (the agent exited, a new session).
	Interrupted,
}

/// The ordered entries of one chat plus the reducer that grows them.
#[derive(Debug, Default)]
pub struct Transcript {
	/// The entries, in order.
	items:         Vec<Item>,
	/// The next entry id.
	next:          u64,
	/// The streaming turn's index.
	live:          Option<usize>,
	/// The live turn's earlier segments (entry indices, oldest first): each
	/// steer closes the live segment and opens the next after its user card.
	segments:      Vec<usize>,
	/// The live submission's user entry (its index): where it starts.
	submission:    Option<usize>,
	/// Where each tool call is.
	tools:         HashMap<String, Loc>,
	/// Threads (Codex collab threads, subagent sessions) → the call their
	/// updates land under.
	threads:       HashMap<String, String>,
	/// Where each compaction is, by `compactionId`.
	compactions:   HashMap<String, Loc>,
	/// Where each plan document is, by `planId`.
	plans:         HashMap<String, Loc>,
	/// Inter-session messages, by (the session they were seen on, empty for
	/// the open one; `messageId`).
	relays:        HashMap<(String, String), Relay>,
	/// The text of messages streamed before the `session_message` that
	/// places them, keyed as `relays`.
	unplaced:      HashMap<(String, String), String>,
	/// The subagents spawned, in spawn order.
	agents:        Vec<Agent>,
	/// The user's fold toggles, by tool node key.
	folds:         HashMap<String, bool>,
	/// The session's cost when the live turn started.
	cost_at_start: Option<f64>,
	/// The live turn is agent-initiated ([`Transcript::agent_turn`]).
	agent_live:    bool,
	/// The last Codex error notice (`_meta.codex.error`), to drop repeats.
	codex_error:   Option<String>,
	/// Codex said the thread closed (noticed once).
	codex_closed:  bool,
	/// Codex said the thread was archived (noticed once).
	codex_archive: bool,
	/// Session-level state the updates carry.
	pub session:   Session,
}

impl Transcript {
	/// An empty transcript.
	pub fn new() -> Self {
		Self::default()
	}

	/// The entries with their ids and revisions.
	pub fn items(&self) -> &[Item] {
		&self.items
	}

	/// Entry `index`.
	pub fn get(&self, index: usize) -> Option<&Entry> {
		self.items.get(index).map(|i| &i.entry)
	}

	/// Appends an entry; returns its index.
	pub fn push(&mut self, entry: Entry) -> usize {
		let id = self.next;
		self.next += 1;
		self.items.push(Item { id, rev: 0, entry });
		self.items.len() - 1
	}

	/// Changes entry `index` in place (a setup card's progress).
	pub fn update(&mut self, index: usize, f: impl FnOnce(&mut Entry)) {
		if let Some(item) = self.items.get_mut(index) {
			f(&mut item.entry);
			item.rev += 1;
		}
	}

	/// Drops every entry and the session's turn state (not [`Session`]).
	pub fn clear(&mut self) {
		self.items.clear();
		self.live = None;
		self.segments.clear();
		self.submission = None;
		self.tools.clear();
		self.threads.clear();
		self.compactions.clear();
		self.plans.clear();
		self.relays.clear();
		self.unplaced.clear();
		self.agents.clear();
		self.folds.clear();
		self.agent_live = false;
		self.codex_error = None;
		self.codex_closed = false;
		self.codex_archive = false;
	}

	/// Appends a notice line.
	pub fn notice(&mut self, tone: Tone, text: impl Into<String>) -> usize {
		self.push(Entry::Notice { tone, text: text.into(), href: None })
	}

	/// Appends a notice line whose text links to `href` (a saved file's
	/// `file://` URL).
	pub fn notice_link(
		&mut self,
		tone: Tone,
		text: impl Into<String>,
		href: impl Into<String>,
	) -> usize {
		self.push(Entry::Notice { tone, text: text.into(), href: Some(href.into()) })
	}

	/// Appends an error card.
	pub fn error(
		&mut self,
		title: impl Into<String>,
		code: Option<String>,
		message: impl Into<String>,
		actions: Vec<CardAction>,
	) -> usize {
		self.push(Entry::Error { title: title.into(), code, message: message.into(), actions })
	}

	/// The live plan's `in_progress` entry (the `plan` checklist, else a
	/// shown `plan_update` checklist): what the agent is doing now.
	pub fn working(&self) -> Option<&str> {
		let live = self.live?;
		std::iter::once(live)
			.chain(self.segments.iter().rev().copied())
			.find_map(|index| {
				let Entry::Turn(turn) = &self.items.get(index)?.entry else {
					return None;
				};
				turn
					.blocks
					.iter()
					.rev()
					.find_map(|b| match b {
						Block::Plan(entries) => in_progress(entries),
						_ => None,
					})
					.or_else(|| {
						turn.blocks.iter().rev().find_map(|b| match b {
							Block::PlanDoc(PlanDoc {
								body: PlanBody::Items(entries),
								removed: false,
								..
							}) => in_progress(entries),
							_ => None,
						})
					})
			})
	}

	/// The user sent `text` with `images` images: pushes their entry and a
	/// live turn.
	pub fn submit(&mut self, text: impl Into<String>, images: usize, now: u64) {
		// A live agent-initiated turn is over once the user speaks.
		self.end_agent_turn(now);
		if self.live.is_some() {
			self.end_turn(End::Interrupted, now);
		}
		self.submission = Some(self.push(Entry::User(User::new(text.into(), images, now))));
		self.cost_at_start = self.session_cost();
		let index = self.push(Entry::Turn(Box::new(Turn::new(TurnStatus::Live, now))));
		self.live = Some(index);
	}

	/// The session's cost so far, when reported.
	fn session_cost(&self) -> Option<f64> {
		self
			.session
			.usage
			.as_ref()
			.and_then(|u| u.cost.as_ref())
			.map(|c| c.amount)
	}

	/// The agent started a turn of its own (Qwen's `_qwencode/start_turn`):
	/// a live turn without a user card, labelled by `source`
	/// (`background_notification` → `Background`, `goal` → `Goal`), that
	/// updates land in until [`Transcript::end_agent_turn`]. A live
	/// agent-initiated turn ends first; while a prompt's turn is live its
	/// updates stay in that turn.
	pub fn agent_turn(&mut self, source: &str, now: u64) {
		self.end_agent_turn(now);
		if self.live.is_some() {
			tracing::debug!(source, "agent turn while a prompt runs; it joins the prompt's turn");
			return;
		}
		self.cost_at_start = self.session_cost();
		let mut turn = Turn::new(TurnStatus::Live, now);
		turn.source = Some(source_label(source));
		self.live = Some(self.push(Entry::Turn(Box::new(turn))));
		self.agent_live = true;
	}

	/// The agent-initiated turn ended (Qwen's `_qwencode/end_turn`): closed
	/// like [`Transcript::end_turn`], without usage. Nothing when the live
	/// turn (if any) answers a prompt.
	pub fn end_agent_turn(&mut self, now: u64) {
		if self.agent_live {
			self.end_turn(End::Response(Value::Null), now);
		}
	}

	/// Steered text with `images` images joined the live turn: a user card
	/// at this point, later output after it. The live turn splits there: the
	/// part before becomes a segment whose calls keep taking their updates,
	/// the part after is the live turn (started when the turn did, so its
	/// footer covers the whole turn). With no live turn it is only the user
	/// card.
	pub fn steer(&mut self, text: impl Into<String>, images: usize, now: u64) {
		let user = Entry::User(User::new(text.into(), images, now));
		let Some(index) = self.live else {
			self.push(user);
			return;
		};
		let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(index) else {
			return;
		};
		if turn.blocks.is_empty() && turn.nested.is_empty() {
			// Nothing streamed yet: the card goes before the live turn.
			self.insert(index, user);
			return;
		}
		*rev += 1;
		end_thinking(turn, now);
		turn.status = TurnStatus::Done;
		let started = turn.started;
		self.segments.push(index);
		self.push(user);
		self.live = Some(self.push(Entry::Turn(Box::new(Turn::new(TurnStatus::Live, started)))));
	}

	/// Inserts `entry` at `index`, moving the entries from there down (and
	/// every index pointing at them).
	fn insert(&mut self, index: usize, entry: Entry) {
		let id = self.next;
		self.next += 1;
		self.items.insert(index, Item { id, rev: 0, entry });
		let shift = |i: &mut usize| {
			if *i >= index {
				*i += 1;
			}
		};
		for loc in self
			.tools
			.values_mut()
			.chain(self.compactions.values_mut())
			.chain(self.plans.values_mut())
		{
			shift(&mut loc.entry);
		}
		self
			.live
			.iter_mut()
			.chain(&mut self.submission)
			.chain(&mut self.segments)
			.for_each(shift);
		// Moved user cards rebuild: their Copy carries the entry index.
		for item in &mut self.items[index + 1..] {
			item.rev += 1;
		}
	}

	/// Takes back a prompt the agent refused before answering (it wants a
	/// sign-in): everything from the user entry `submit` pushed to the live
	/// turn goes (steers and segments too), as if the prompt was never sent.
	pub fn retract(&mut self) {
		let Some(index) = self.live.take() else {
			return;
		};
		self.agent_live = false;
		self.segments.clear();
		let from = self
			.submission
			.take()
			.filter(|&i| i <= index)
			.unwrap_or(index);
		let gone = index + 1 - from;
		self.items.drain(from..=index);
		// Moved user cards rebuild: their Copy carries the entry index.
		for item in &mut self.items[from..] {
			item.rev += 1;
		}
		let kept = |entry: usize| entry < from || entry > index;
		self.tools.retain(|_, loc| kept(loc.entry));
		self.compactions.retain(|_, loc| kept(loc.entry));
		self.plans.retain(|_, loc| kept(loc.entry));
		let tools = &self.tools;
		self.threads.retain(|_, parent| tools.contains_key(parent));
		self.agents.retain(|agent| tools.contains_key(&agent.call));
		self
			.relays
			.retain(|_, relay| tools.contains_key(&relay.call));
		for loc in self
			.tools
			.values_mut()
			.chain(self.compactions.values_mut())
			.chain(self.plans.values_mut())
		{
			if loc.entry > index {
				loc.entry -= gone;
			}
		}
	}

	/// Folds in one `session/update` of thread `thread` (a subagent's
	/// session, a Codex collab agent's thread): its calls become children of
	/// the call that claimed the thread (the subagent's card, the collab
	/// call), its messages and thoughts that call's `said` / `thought`; the
	/// update's own `parentToolUseId` doesn't matter. `false` when no call
	/// claims the thread (the update is not ours); a settled subagent's
	/// updates are claimed and dropped.
	///
	/// A subagent's own `subagent_update` announces or patches its children
	/// (owned by it: their cards nest under its card), and the
	/// `session_message` / `session_message_chunk` it sees land on the card
	/// of the subagent they were sent to or by (see
	/// [`Transcript::apply`]).
	pub fn apply_thread(
		&mut self,
		thread: &str,
		update: acp::SessionUpdate,
		now: u64,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) -> bool {
		let Some(parent) = self.threads.get(thread).cloned() else {
			return false;
		};
		match update {
			acp::SessionUpdate::SubagentUpdate(update) => {
				self.subagent_update(Some(thread), update, now);
				return true;
			},
			acp::SessionUpdate::SessionMessage(message) => {
				self.session_message(Some(thread), message);
				return true;
			},
			acp::SessionUpdate::SessionMessageChunk(chunk) => {
				self.session_message_chunk(Some(thread), chunk);
				return true;
			},
			_ => {},
		}
		if self
			.agents
			.iter()
			.any(|agent| agent.call == parent && agent.state.is_some())
		{
			tracing::debug!(thread, "update from a settled subagent; dropped");
			return true;
		}
		match update {
			acp::SessionUpdate::AgentMessageChunk(chunk) => {
				self.sub_chunk(&parent, chunk.content, false);
			},
			acp::SessionUpdate::AgentThoughtChunk(chunk) => {
				self.sub_chunk(&parent, chunk.content, true);
			},
			acp::SessionUpdate::ToolCall(call) => self.tool_call(call, Some(parent), now, blob),
			acp::SessionUpdate::ToolCallUpdate(update) => {
				self.tool_update(update, Some(parent), now, blob);
			},
			_ => {},
		}
		true
	}

	/// Call `id`, top-level or nested.
	pub fn tool(&self, id: &str) -> Option<&Tool> {
		let loc = self.tools.get(id)?;
		let Entry::Turn(turn) = &self.items.get(loc.entry)?.entry else {
			return None;
		};
		match loc.slot {
			Slot::Block(i) => match turn.blocks.get(i)? {
				Block::Tool(tool) => Some(tool),
				_ => None,
			},
			Slot::Nested(i) => turn.nested.get(i),
		}
	}

	/// Folds one `session/update` in. `blob` uploads image bytes with their
	/// MIME type and returns the blob id (`None`: the image is dropped).
	///
	/// - `plan_update` places or replaces the plan document of its `planId`
	///   ([`Block::PlanDoc`], one per id, in place); `plan_removed` hides it.
	/// - `subagent_update` (on the owner's session; the update's `sessionId` is
	///   the child) announces a subagent card like `subagent_spawned` (title →
	///   name, description → task) or patches it (omitted keeps, `null` clears);
	///   see [`Transcript::subagent`]'s card.
	/// - `session_message` / `session_message_chunk` land on the card of the
	///   subagent named as recipient (its prompt) or sender (what it said).
	pub fn apply(
		&mut self,
		update: acp::SessionUpdate,
		now: u64,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) -> Effect {
		match update {
			acp::SessionUpdate::UserMessageChunk(chunk) => {
				let message = chunk.message_id.map(|m| m.0.to_string());
				self.user_chunk(chunk.content, message, blob);
			},
			acp::SessionUpdate::AgentMessageChunk(chunk) => {
				if let Some(line) = ext::status_line(chunk.meta.as_ref()) {
					self.status_line(line);
				}
				if !assistant_only(&chunk.content) {
					let message = chunk.message_id.map(|m| m.0.to_string());
					match self.known_parent(meta_parent(chunk.meta.as_ref())) {
						Some(parent) => self.sub_chunk(&parent, chunk.content, false),
						None => self.agent_chunk(chunk.content, message, now, blob),
					}
				}
			},
			acp::SessionUpdate::AgentThoughtChunk(chunk) => {
				if !assistant_only(&chunk.content) {
					match self.known_parent(meta_parent(chunk.meta.as_ref())) {
						Some(parent) => self.sub_chunk(&parent, chunk.content, true),
						None => {
							if let acp::ContentBlock::Text(t) = chunk.content {
								let message = chunk.message_id.map(|m| m.0.to_string());
								self.thought(t.text, message, now);
							}
						},
					}
				}
			},
			acp::SessionUpdate::ToolCall(call) => {
				let parent = meta_parent(call.meta.as_ref());
				self.tool_call(call, parent, now, blob);
			},
			acp::SessionUpdate::ToolCallUpdate(update) => {
				let parent = meta_parent(update.meta.as_ref());
				self.tool_update(update, parent, now, blob);
			},
			acp::SessionUpdate::Plan(plan) => self.plan(plan.entries, now),
			acp::SessionUpdate::PlanUpdate(update) => self.plan_update(update.plan, now),
			acp::SessionUpdate::PlanRemoved(removed) => {
				let id = removed.plan_id.0.to_string();
				if !self.with_plan(&id, |doc| doc.removed = true) {
					tracing::debug!(id, "removal of an unknown plan; dropped");
				}
			},
			acp::SessionUpdate::SubagentUpdate(update) => self.subagent_update(None, update, now),
			acp::SessionUpdate::SessionMessage(message) => self.session_message(None, message),
			acp::SessionUpdate::SessionMessageChunk(chunk) => self.session_message_chunk(None, chunk),
			acp::SessionUpdate::Notice(notice) => {
				let tone = match notice.severity {
					acp::NoticeSeverity::Warning => Tone::Warning,
					acp::NoticeSeverity::Error => Tone::Error,
					_ => Tone::Info,
				};
				let description = notice.description.filter(|d| !d.trim().is_empty());
				self.push_block(Block::Notice(Notice { tone, title: notice.title, description }), now);
			},
			acp::SessionUpdate::CompactionUpdate(update) => self.compaction_update(update, now),
			acp::SessionUpdate::CompactionSummaryChunk(chunk) => {
				if let acp::ContentBlock::Text(t) = chunk.content {
					let id = chunk.compaction_id.0.to_string();
					self.with_compaction(&id, now, |c| c.summary.push_str(&t.text));
				}
			},
			acp::SessionUpdate::AvailableCommandsUpdate(u) => {
				self.session.commands = u.available_commands;
				return Effect::Commands;
			},
			acp::SessionUpdate::CurrentModeUpdate(u) => {
				self.session.mode = Some(u.current_mode_id.0.to_string());
				return Effect::Mode;
			},
			acp::SessionUpdate::ConfigOptionUpdate(u) => {
				self.session.config = u.config_options;
				return Effect::Config;
			},
			acp::SessionUpdate::SessionInfoUpdate(u) => {
				if let Some(status) = ext::CodexStatus::from_meta(u.meta.as_ref()) {
					self.codex_status(status, now);
				}
				return match u.title.as_opt_ref() {
					Some(title) => {
						self.session.title = title.cloned();
						Effect::Title
					},
					None => Effect::Entries,
				};
			},
			acp::SessionUpdate::UsageUpdate(u) => {
				let cost = u
					.cost
					.map(|c| Cost { amount: c.amount, currency: c.currency });
				if let Some(limit) = RateLimit::from_meta(u.meta.as_ref()) {
					self.session.rate_limit = Some(limit);
				}
				if let (Some(index), Some(cost)) = (self.live, cost.as_ref()) {
					let spent = cost.amount - self.cost_at_start.unwrap_or(0.0);
					if spent > 0.0
						&& let Some(Item { entry: Entry::Turn(turn), rev, .. }) =
							self.items.get_mut(index)
					{
						turn.cost = Some(Cost { amount: spent, currency: cost.currency.clone() });
						*rev += 1;
					}
				}
				self.session.usage = Some(Usage { used: u.used, size: u.size, cost });
				return Effect::Usage;
			},
			_ => {},
		}
		Effect::Entries
	}

	/// Closes the live turn: the last segment takes the outcome and the
	/// footer; what any segment left running settles, except subagent cards
	/// and the calls nested under them: they live on until their own state
	/// updates or the agent goes away ([`Transcript::agent_gone`]).
	pub fn end_turn(&mut self, end: End, now: u64) {
		let Some(index) = self.live.take() else {
			return;
		};
		self.agent_live = false;
		let segments = std::mem::take(&mut self.segments);
		self.submission = None;
		let Some(Item { entry: Entry::Turn(turn), .. }) = self.items.get_mut(index) else {
			return;
		};
		turn.took = Some(now.saturating_sub(turn.started));
		turn.status = TurnStatus::Done;
		match end {
			End::Response(response) => {
				let reason = response
					.get("stopReason")
					.and_then(|r| serde_json::from_value::<acp::StopReason>(r.clone()).ok());
				match reason {
					Some(acp::StopReason::Cancelled) => turn.status = TurnStatus::Interrupted,
					Some(acp::StopReason::MaxTokens) => {
						turn.warning = Some("Stopped at the output limit".into());
					},
					Some(acp::StopReason::MaxTurnRequests) => {
						turn.warning = Some("Stopped after too many requests".into());
					},
					Some(acp::StopReason::Refusal) => turn.warning = Some("The model declined".into()),
					_ => {},
				}
				turn.quota = Quota::from_response(&response);
				turn.usage =
					tokens(response.get("usage")).or_else(|| turn.quota.as_ref().and_then(quota_tokens));
			},
			End::Failed { code, message } => {
				turn.status = TurnStatus::Error;
				turn.error = Some(Failure { code, message });
			},
			End::Interrupted => turn.status = TurnStatus::Interrupted,
		}
		let unsettled = if turn.status == TurnStatus::Interrupted {
			ToolStatus::Cancelled
		} else {
			ToolStatus::Error
		};
		let indices: Vec<usize> = segments.into_iter().chain([index]).collect();
		let spared = self.subagent_calls(&indices);
		for index in indices {
			if let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(index) {
				*rev += 1;
				settle(turn, unsettled, &spared, now);
			}
		}
	}

	/// The agent went away: every subagent still running, in whichever turn
	/// it started, ends cancelled with the calls nested under it.
	pub fn agent_gone(&mut self, now: u64) {
		let indices: Vec<usize> = (0..self.items.len()).collect();
		let calls = self.subagent_calls(&indices);
		for item in &mut self.items {
			let Entry::Turn(turn) = &mut item.entry else {
				continue;
			};
			let turn: &mut Turn = turn;
			let tools = turn
				.blocks
				.iter_mut()
				.filter_map(|block| match block {
					Block::Tool(tool) => Some(&mut **tool),
					_ => None,
				})
				.chain(turn.nested.iter_mut());
			let mut changed = false;
			for tool in tools.filter(|tool| calls.contains(&tool.id) && !tool.status.settled()) {
				tool.status = ToolStatus::Cancelled;
				tool.took = Some(now.saturating_sub(tool.started));
				changed = true;
			}
			if changed {
				item.rev += 1;
			}
		}
	}

	/// The subagent cards and every call nested under them, at any depth,
	/// in the turns at `indices`.
	fn subagent_calls(&self, indices: &[usize]) -> HashSet<String> {
		let mut calls: HashSet<String> = self.agents.iter().map(|agent| agent.call.clone()).collect();
		loop {
			let before = calls.len();
			for &index in indices {
				if let Some(Item { entry: Entry::Turn(turn), .. }) = self.items.get(index) {
					for tool in &turn.nested {
						if tool.parent.as_ref().is_some_and(|p| calls.contains(p)) {
							calls.insert(tool.id.clone());
						}
					}
				}
			}
			if calls.len() == before {
				return calls;
			}
		}
	}

	/// A terminal's output or exit changed: the entries showing it rebuild.
	pub fn terminal_changed(&mut self, terminal: &str) {
		for item in &mut self.items {
			let Entry::Turn(turn) = &item.entry else {
				continue;
			};
			let shows = turn
				.blocks
				.iter()
				.filter_map(|b| match b {
					Block::Tool(tool) => Some(&**tool),
					_ => None,
				})
				.chain(&turn.nested)
				.any(|tool| tool.terminals().any(|t| t == terminal));
			if shows {
				item.rev += 1;
			}
		}
	}

	/// The user folded (`collapsed`) or unfolded the tool node `key`.
	pub fn toggle(&mut self, key: &str, collapsed: bool) {
		self.folds.insert(key.to_owned(), collapsed);
		let call = key
			.strip_suffix("/compaction")
			.and_then(|id| self.compactions.get(id))
			.or_else(|| key.strip_suffix("/plan").and_then(|id| self.plans.get(id)))
			.or_else(|| self.tools.get(key))
			.or_else(|| {
				// A node inside a call's (`<toolCallId>/agent`,
				// `<toolCallId>/<thread>`).
				key.split_once('/').and_then(|(id, _)| self.tools.get(id))
			});
		let index = call.map(|loc| loc.entry).or_else(|| {
			key.strip_prefix("plan-")
				.and_then(|i| i.parse::<u64>().ok())
				.and_then(|id| self.items.iter().position(|item| item.id == id))
		});
		if let Some(item) = index.and_then(|i| self.items.get_mut(i)) {
			item.rev += 1;
		}
	}

	/// The user's fold of the tool node `key`, if they toggled it.
	pub fn fold(&self, key: &str) -> Option<bool> {
		self.folds.get(key).copied()
	}

	/// The text of the newest turn that has any (`/copy`).
	pub fn last_assistant_text(&self) -> Option<String> {
		self.items.iter().rev().find_map(|item| {
			let Entry::Turn(turn) = &item.entry else {
				return None;
			};
			let text = turn
				.blocks
				.iter()
				.filter_map(|b| match b {
					Block::Text(t, _) if !t.trim().is_empty() => Some(t.trim()),
					_ => None,
				})
				.collect::<Vec<_>>()
				.join("\n\n");
			(!text.is_empty()).then_some(text)
		})
	}

	/// The title of tool call `tool_call_id`, when it is known and has one.
	pub fn tool_title(&self, tool_call_id: &str) -> Option<&str> {
		self
			.tool(tool_call_id)
			.map(|tool| tool.title.as_str())
			.filter(|t| !t.is_empty())
	}

	/// The prompt of user entry `index`.
	pub fn user_text(&self, index: usize) -> Option<&str> {
		match self.get(index)? {
			Entry::User(user) => Some(&user.text),
			_ => None,
		}
	}

	/// Where 'Fork from here' on turn entry `index` forks: the message id,
	/// fingerprint and occurrence the agents read (see [`ForkPoint`]). The
	/// message is the turn's last text block that carries a `messageId`; its
	/// text is every text block in the transcript with that id (ids that
	/// differ only by a `:segment:<n>` suffix are one message, and a steer
	/// splitting a turn into segments doesn't split its messages, as Claude
	/// groups them), and its occurrence counts the distinct messages with the
	/// same text before it in the transcript, plus one. `None` for an entry
	/// that isn't a turn or a turn without such a block.
	pub fn fork_point(&self, index: usize) -> Option<ForkPoint> {
		let Entry::Turn(turn) = self.get(index)? else {
			return None;
		};
		let message_id = turn.last_message()?.to_owned();
		let messages = assistant_messages(self.items.iter().filter_map(|item| match &item.entry {
			Entry::Turn(turn) => Some(&**turn),
			_ => None,
		}));
		let at = messages
			.iter()
			.position(|(group, _)| *group == Some(message_group(&message_id)))?;
		let text = &messages[at].1;
		let before = messages[..at].iter().filter(|(_, t)| t == text).count();
		let occurrence = u32::try_from(before + 1).unwrap_or(u32::MAX);
		Some(ForkPoint {
			message_id,
			fingerprint: Some(ext::fingerprint(text)),
			occurrence: Some(occurrence),
		})
	}

	/// A subagent spawned or settled. `owner`: `None` = the open session,
	/// `Some(child id)` = a subagent's session.
	///
	/// A spawn draws as a running `task` call keyed by the child's session id
	/// (`<id>#<n>` when that key is taken, a re-spawn) in the turn updates
	/// land in, or under the owner's card; it claims the child's thread for
	/// [`Transcript::apply_thread`]. A repeated spawn of a running child is
	/// ignored. A state settles the card (a disconnected child is done with a
	/// `disconnected` note) and drops the child's later updates.
	pub fn subagent(&mut self, owner: Option<&str>, update: Subagent, now: u64) {
		match update {
			Subagent::Spawned { id, name, task, prompt } => {
				if self
					.agents
					.iter()
					.any(|agent| agent.id == id && agent.state.is_none())
				{
					tracing::debug!(id, "subagent announced again while running; ignored");
					return;
				}
				let mut call = id.clone();
				let mut n = 1;
				while self.tools.contains_key(&call) {
					n += 1;
					call = format!("{id}#{n}");
				}
				let owner = owner.and_then(|owner| self.agents.iter().rev().find(|a| a.id == owner));
				let depth = owner.map_or(0, |owner| owner.depth + 1);
				let parent = owner.map(|owner| owner.call.clone());
				let mut tool = Tool::new(call.clone(), now);
				tool.given = Some("Agent".to_owned());
				tool.title.clone_from(&name);
				tool.kind = acp::ToolKind::Think;
				tool.status = ToolStatus::Running;
				let prompt = prompt.unwrap_or_else(|| task.clone());
				tool.raw_input = Some(json!({"name": name, "prompt": prompt}));
				tool.resolve();
				self.place(tool, parent.clone(), now);
				self.threads.insert(id.clone(), call.clone());
				self.agents.push(Agent {
					id,
					call,
					owner: parent,
					name,
					task,
					depth,
					state: None,
					cancellable: false,
					prompted: false,
				});
			},
			Subagent::State { id, state } => {
				let Some(agent) = self
					.agents
					.iter_mut()
					.rev()
					.find(|agent| agent.id == id && agent.state.is_none())
				else {
					tracing::debug!(id, ?state, "state of an unknown or settled subagent; dropped");
					return;
				};
				agent.state = Some(state);
				let call = agent.call.clone();
				let (status, note) = match state {
					SubagentState::Completed => (ToolStatus::Done, None),
					SubagentState::Failed => (ToolStatus::Error, None),
					SubagentState::Cancelled => (ToolStatus::Cancelled, None),
					SubagentState::Disconnected => (ToolStatus::Done, Some("disconnected")),
				};
				self.with_tool(&call, |tool| {
					tool.status = status;
					tool.note = note;
					tool.took = Some(now.saturating_sub(tool.started));
				});
			},
		}
	}

	/// The subagents of the open session (roster), depth-first: each one
	/// right after its owner, siblings in spawn order.
	pub fn subagents(&self) -> Vec<SubagentRow> {
		let known = |call: &str| self.agents.iter().any(|a| a.call == call);
		let mut stack: Vec<&Agent> = self
			.agents
			.iter()
			.filter(|agent| agent.owner.as_deref().is_none_or(|owner| !known(owner)))
			.rev()
			.collect();
		let mut rows = Vec::with_capacity(self.agents.len());
		while let Some(agent) = stack.pop() {
			rows.push(self.subagent_row(agent));
			stack.extend(
				self
					.agents
					.iter()
					.filter(|child| child.owner.as_deref() == Some(agent.call.as_str()))
					.rev(),
			);
		}
		rows
	}

	/// The roster row of `agent`.
	fn subagent_row(&self, agent: &Agent) -> SubagentRow {
		let tool = self.tool(&agent.call);
		let tools = tool.map_or(0, |tool| {
			tool
				.children
				.iter()
				.filter(|child| !self.agents.iter().any(|a| &a.call == *child))
				.count()
		});
		let status = tool.map_or(ToolStatus::Pending, |tool| tool.status);
		SubagentRow {
			id: agent.call.clone(),
			name: agent.name.clone(),
			task: agent.task.clone(),
			status,
			started: tool.map_or(0, |tool| tool.started),
			took: tool.and_then(|tool| tool.took),
			tools,
			depth: agent.depth,
			output: tool.map_or_else(String::new, |tool| tool.said.clone()),
			session: agent.id.clone(),
			cancellable: agent.cancellable && !status.settled(),
		}
	}

	/// The fold keys to open, outermost first, so call `id`'s card and its
	/// contents show: for the call and each call enclosing it, its card's key
	/// (the first read's id for a grouped read) and its agent nodes' keys
	/// (`<id>/agent`, or `<id>/<thread>` for a Codex collab call). Empty for
	/// an unknown call.
	pub fn reveal_folds(&self, id: &str) -> Vec<String> {
		let mut chain = Vec::new();
		let mut at = self.tool(id);
		while let Some(tool) = at
			&& chain.len() < 16
		{
			chain.push(tool);
			at = tool.parent.as_deref().and_then(|parent| self.tool(parent));
		}
		let mut keys = Vec::with_capacity(chain.len() * 2);
		for tool in chain.into_iter().rev() {
			keys.push(self.card_key(&tool.id).unwrap_or_else(|| tool.id.clone()));
			let threads = receiver_threads(tool);
			if threads.is_empty() {
				keys.push(format!("{}/agent", tool.id));
			} else {
				keys.extend(threads.iter().map(|thread| format!("{}/{thread}", tool.id)));
			}
		}
		keys
	}

	/// The fold key of the card drawing call `id`: a top-level read in a run
	/// of two or more draws in the run's card, keyed by its first read (see
	/// `view::transcript::tool_node`); any other call is its own card.
	fn card_key(&self, id: &str) -> Option<String> {
		let loc = self.tools.get(id)?;
		let Slot::Block(i) = loc.slot else {
			return Some(id.to_owned());
		};
		let Entry::Turn(turn) = &self.items.get(loc.entry)?.entry else {
			return None;
		};
		let read = |b: &Block| matches!(b, Block::Tool(tool) if tool.groups_as_read());
		if !turn.blocks.get(i).is_some_and(read) {
			return Some(id.to_owned());
		}
		let start = turn.blocks[..i]
			.iter()
			.rposition(|b| !read(b))
			.map_or(0, |p| p + 1);
		let len = turn.blocks[start..].iter().take_while(|&b| read(b)).count();
		match &turn.blocks[start] {
			Block::Tool(first) if len > 1 => Some(first.id.clone()),
			_ => Some(id.to_owned()),
		}
	}

	/// How many subagents are running.
	pub fn running_subagents(&self) -> usize {
		self
			.agents
			.iter()
			.filter(|agent| {
				self
					.tool(&agent.call)
					.is_some_and(|tool| !tool.status.settled())
			})
			.count()
	}

	/// A replayed prompt chunk: it extends the last entry when that is a user
	/// entry of the same `message` (or either has no id), else starts one.
	/// Text appends; an image uploads through `blob` (a thumbnail, counted
	/// even when the upload fails); a resource link or embedded resource
	/// becomes a chip. Ignored while a turn is live (ACP doesn't echo live
	/// prompts; the submitted entry is already there) and when it is meant
	/// for the model only.
	fn user_chunk(
		&mut self,
		content: acp::ContentBlock,
		message: Option<String>,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) {
		if self.live.is_some() || assistant_only(&content) {
			return;
		}
		let mut text = String::new();
		let mut images = 0;
		let mut thumb = None;
		let mut attachment = None;
		match content {
			acp::ContentBlock::Text(t) => text = t.text,
			acp::ContentBlock::Image(image) => {
				images = 1;
				if let Ok(bytes) = stencil_encoding::base64::decode_forgiving(image.data.as_bytes()) {
					thumb = blob(bytes, &image.mime_type);
				} else {
					tracing::warn!(mime = image.mime_type, "replayed image isn't base64");
				}
			},
			acp::ContentBlock::ResourceLink(link) => attachment = Some(Attachment::of_link(&link)),
			acp::ContentBlock::Resource(res) => attachment = Attachment::of_resource(&res.resource),
			_ => return,
		}
		if text.is_empty() && images == 0 && attachment.is_none() {
			return;
		}
		if let Some(Item { entry: Entry::User(user), rev, .. }) = self.items.last_mut()
			&& same_message(user.message.as_deref(), message.as_deref())
		{
			user.text.push_str(&text);
			user.images += images;
			user.blobs.extend(thumb);
			user.attachments.extend(attachment);
			if message.is_some() {
				user.message = message;
			}
			*rev += 1;
			return;
		}
		let mut user = User::new(text, images, 0);
		user.blobs.extend(thumb);
		user.attachments.extend(attachment);
		user.message = message;
		self.push(Entry::User(user));
	}

	/// The agent's status line for the live turn (else the trailing turn).
	fn status_line(&mut self, line: String) {
		let trailing = matches!(self.items.last(), Some(Item { entry: Entry::Turn(_), .. }))
			.then(|| self.items.len() - 1);
		let Some(index) = self.live.or(trailing) else {
			tracing::debug!(line, "status line without a turn; dropped");
			return;
		};
		if let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(index)
			&& turn.status_line.as_deref() != Some(line.as_str())
		{
			turn.status_line = Some(line);
			*rev += 1;
		}
	}

	/// Codex's thread state (`session_info_update._meta.codex`): an error is
	/// a notice (`Retrying: …` as a warning when Codex retries) unless it
	/// repeats the last one; a closed or archived thread is noticed once.
	fn codex_status(&mut self, status: ext::CodexStatus, now: u64) {
		if let Some(error) = status.error {
			let (tone, text) = if error.will_retry {
				(Tone::Warning, format!("Retrying: {}", error.message))
			} else {
				(Tone::Error, error.message)
			};
			if self.codex_error.as_deref() != Some(text.as_str()) {
				self.codex_error = Some(text.clone());
				self.codex_notice(tone, text, now);
			}
		}
		if status.closed && !self.codex_closed {
			self.codex_closed = true;
			self.codex_notice(Tone::Info, "This thread was closed".to_owned(), now);
		}
		if status.archived && !self.codex_archive {
			self.codex_archive = true;
			self.codex_notice(Tone::Info, "This thread was archived".to_owned(), now);
		}
	}

	/// A notice in the live turn (in order with its output), else a notice
	/// line.
	fn codex_notice(&mut self, tone: Tone, title: String, now: u64) {
		if self.live.is_some() {
			self.push_block(Block::Notice(Notice { tone, title, description: None }), now);
		} else {
			self.notice(tone, title);
		}
	}

	/// The turn updates land in: the live one, else a trailing turn, else a
	/// new done one.
	fn turn_index(&mut self, now: u64) -> usize {
		if let Some(index) = self.live {
			return index;
		}
		if let Some(Item { entry: Entry::Turn(_), .. }) = self.items.last() {
			return self.items.len() - 1;
		}
		let mut turn = Turn::new(TurnStatus::Done, now);
		turn.took = Some(0);
		self.push(Entry::Turn(Box::new(turn)))
	}

	/// Runs `f` on the turn updates land in, bumping its revision.
	fn with_turn<R>(&mut self, now: u64, f: impl FnOnce(&mut Turn, usize) -> R) -> R {
		let index = self.turn_index(now);
		let item = &mut self.items[index];
		item.rev += 1;
		let Entry::Turn(turn) = &mut item.entry else {
			unreachable!("turn_index returns a turn");
		};
		f(turn, index)
	}

	/// Pushes a block that isn't a thought, ending a running thought.
	fn push_block(&mut self, block: Block, now: u64) {
		self.with_turn(now, |turn, _| {
			end_thinking(turn, now);
			turn.blocks.push(block);
		});
	}

	/// An agent message chunk: text (and a resource link as a Markdown link,
	/// a text resource as its text) appends to the last text block unless
	/// its `message` differs from the block's; an image uploads; a blob
	/// resource is an attachment chip.
	fn agent_chunk(
		&mut self,
		content: acp::ContentBlock,
		message: Option<String>,
		now: u64,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) {
		let text = match content {
			acp::ContentBlock::Text(t) => t.text,
			acp::ContentBlock::ResourceLink(link) => format!("[{}]({})", link.name, link.uri),
			acp::ContentBlock::Resource(res) => match res.resource {
				acp::EmbeddedResourceResource::TextResourceContents(t) => t.text,
				other => {
					if let Some(attachment) = Attachment::of_resource(&other) {
						self.push_block(Block::Attachment(attachment), now);
					}
					return;
				},
			},
			acp::ContentBlock::Image(image) => {
				let Ok(bytes) = stencil_encoding::base64::decode_forgiving(image.data.as_bytes())
				else {
					tracing::warn!(mime = image.mime_type, "agent image isn't base64; dropped");
					return;
				};
				if let Some(id) = blob(bytes, &image.mime_type) {
					self.push_block(Block::Image(id), now);
				}
				return;
			},
			_ => return,
		};
		if text.is_empty() {
			return;
		}
		self.with_turn(now, |turn, _| {
			end_thinking(turn, now);
			let same = same_message(turn.message.as_deref(), message.as_deref());
			match turn.blocks.last_mut() {
				Some(Block::Text(last, id)) if same => {
					last.push_str(&text);
					if message.is_some() {
						id.clone_from(&message);
						turn.message = message;
					}
				},
				_ => {
					turn.blocks.push(Block::Text(text, message.clone()));
					turn.message = message;
				},
			}
		});
	}

	/// A thought chunk: appends to the running thought unless its `message`
	/// differs from the thought's (that one ends, a new one starts).
	fn thought(&mut self, text: String, message: Option<String>, now: u64) {
		if text.is_empty() {
			return;
		}
		self.with_turn(now, |turn, _| {
			let same = same_message(turn.message.as_deref(), message.as_deref());
			match turn.blocks.last_mut() {
				Some(Block::Thinking(t)) if t.took.is_none() && same => {
					t.text.push_str(&text);
					if message.is_some() {
						turn.message = message;
					}
				},
				_ => {
					end_thinking(turn, now);
					turn
						.blocks
						.push(Block::Thinking(Thinking { text, started: now, took: None }));
					turn.message = message;
				},
			}
		});
	}

	/// A known call's id, when `parent` names one.
	fn known_parent(&self, parent: Option<String>) -> Option<String> {
		parent.filter(|p| self.tools.contains_key(p))
	}

	/// A subagent's message or thought chunk for call `parent`.
	fn sub_chunk(&mut self, parent: &str, content: acp::ContentBlock, thought: bool) {
		if assistant_only(&content) {
			return;
		}
		let acp::ContentBlock::Text(t) = content else {
			return;
		};
		if t.text.is_empty() {
			return;
		}
		self.with_tool(parent, |tool| {
			if thought {
				tool.thought.push_str(&t.text);
			} else {
				tool.said.push_str(&t.text);
			}
		});
	}

	/// Runs `f` on call `id`, bumping its entry's revision (and its
	/// ancestors' entries').
	fn with_tool<R>(&mut self, id: &str, f: impl FnOnce(&mut Tool) -> R) -> Option<R> {
		let loc = *self.tools.get(id)?;
		let item = self.items.get_mut(loc.entry)?;
		let Entry::Turn(turn) = &mut item.entry else {
			return None;
		};
		let tool = slot_mut(turn, loc.slot)?;
		item.rev += 1;
		let out = f(tool);
		let mut parent = tool.parent.clone();
		let mut hops = 0;
		while let Some(id) = parent.take()
			&& hops < 16
		{
			hops += 1;
			let Some(&loc) = self.tools.get(&id) else {
				break;
			};
			let Some(item) = self.items.get_mut(loc.entry) else {
				break;
			};
			item.rev += 1;
			if let Entry::Turn(turn) = &mut item.entry {
				parent = slot_mut(turn, loc.slot).and_then(|t| t.parent.clone());
			}
		}
		Some(out)
	}

	/// Places a new call: a child of `parent` when that call is known, else
	/// a block of the turn updates land in.
	fn place(&mut self, mut tool: Tool, parent: Option<String>, now: u64) {
		let id = tool.id.clone();
		if let Some(parent) = self.known_parent(parent) {
			let entry = self.tools[&parent].entry;
			if let Some(Item { entry: Entry::Turn(turn), .. }) = self.items.get_mut(entry) {
				tool.parent = Some(parent.clone());
				turn.nested.push(tool);
				let slot = Slot::Nested(turn.nested.len() - 1);
				self.tools.insert(id.clone(), Loc { entry, slot });
				self.with_tool(&parent, |p| p.children.push(id));
				return;
			}
		}
		let at = self.with_turn(now, |turn, index| {
			end_thinking(turn, now);
			turn.blocks.push(Block::Tool(Box::new(tool)));
			Loc { entry: index, slot: Slot::Block(turn.blocks.len() - 1) }
		});
		self.tools.insert(id, at);
	}

	fn tool_call(
		&mut self,
		call: acp::ToolCall,
		parent: Option<String>,
		now: u64,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) {
		let id = call.tool_call_id.0.to_string();
		if self.tools.contains_key(&id) {
			let mut fields = acp::ToolCallUpdateFields::new();
			fields.kind = Some(call.kind);
			fields.status = Some(call.status);
			fields.title = Some(call.title);
			fields.name = call.name;
			fields.content = Some(call.content);
			fields.locations = Some(call.locations);
			fields.raw_input = call.raw_input;
			fields.raw_output = call.raw_output;
			let mut update = acp::ToolCallUpdate::new(call.tool_call_id, fields);
			update.meta = call.meta;
			self.tool_update(update, parent, now, blob);
			return;
		}
		let live = self.live.is_some();
		let mut tool = Tool::new(id.clone(), now);
		tool.given = meta_name(call.meta.as_ref()).or(call.name);
		tool.title = call.title;
		tool.kind = call.kind;
		tool.status = ToolStatus::from_acp(call.status);
		tool.content = shown(call.content);
		tool.locations = call.locations;
		tool.raw_input = call.raw_input;
		tool.raw_output = call.raw_output;
		merge_meta(&mut tool, call.meta.as_ref());
		tool.resolve();
		tool.images = upload(&tool.content, read_image(&tool, live), blob);
		if tool.status.settled() {
			tool.took = Some(0);
		}
		let threads = receiver_threads(&tool);
		self.place(tool, parent, now);
		self.claim_threads(&id, threads);
	}

	/// A `tool_call_update`: a PATCH, absent fields keep their value.
	fn tool_update(
		&mut self,
		update: acp::ToolCallUpdate,
		parent: Option<String>,
		now: u64,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) {
		let id = update.tool_call_id.0.to_string();
		if !self.tools.contains_key(&id) {
			self.place(Tool::new(id.clone(), now), parent, now);
		}
		let live = self.live.is_some();
		let threads = self.with_tool(&id, |tool| {
			let f = update.fields;
			let content_changed = f.content.is_some();
			if let Some(name) = meta_name(update.meta.as_ref()).or(f.name) {
				tool.given = Some(name);
			}
			if let Some(kind) = f.kind {
				tool.kind = kind;
			}
			if let Some(title) = f.title {
				tool.title = title;
			}
			if let Some(content) = f.content {
				tool.content = shown(content);
			}
			if let Some(locations) = f.locations {
				tool.locations = locations;
			}
			if f.raw_input.is_some() {
				tool.raw_input = f.raw_input;
			}
			if f.raw_output.is_some() {
				tool.raw_output = f.raw_output;
			}
			if let Some(status) = f.status {
				tool.status = ToolStatus::from_acp(status);
				if tool.status.settled() && tool.took.is_none() {
					tool.took = Some(now.saturating_sub(tool.started));
				}
			}
			merge_meta(tool, update.meta.as_ref());
			tool.resolve();
			if content_changed {
				tool.images = upload(&tool.content, read_image(tool, live), blob);
			}
			receiver_threads(tool)
		});
		if let Some(threads) = threads {
			self.claim_threads(&id, threads);
		}
	}

	/// Runs `f` on call `id` (placing a pending one in the turn updates land
	/// in when it is new), then re-derives its name: Cursor's notifications
	/// draw into the call their `toolCallId` names.
	fn with_ext_call(&mut self, id: &str, now: u64, f: impl FnOnce(&mut Tool)) {
		if !self.tools.contains_key(id) {
			self.place(Tool::new(id.to_owned(), now), None, now);
		}
		self.with_tool(id, |tool| {
			f(tool);
			tool.resolve();
		});
	}

	/// Cursor's `cursor/update_todos`: the todo card of its call. `merge`
	/// replaces the todos with the same id and appends the rest; otherwise
	/// the list is replaced.
	pub fn todos(&mut self, update: cursor::UpdateTodos, now: u64) {
		let merge = update.merge;
		let todos = update.todos;
		self.with_ext_call(&update.tool_call_id, now, |tool| {
			let mut list: Vec<Value> = if merge {
				tool
					.raw_input
					.as_ref()
					.and_then(|i| i.get("todos"))
					.and_then(Value::as_array)
					.cloned()
					.unwrap_or_default()
			} else {
				Vec::with_capacity(todos.len())
			};
			for todo in &todos {
				let entry = todo_json(todo);
				match list
					.iter_mut()
					.find(|t| t.get("id").and_then(Value::as_str) == Some(todo.id.as_str()))
				{
					Some(old) => *old = entry,
					None => list.push(entry),
				}
			}
			tool.given = Some("UpdateTodos".to_owned());
			if tool.title.is_empty() {
				"Update todos".clone_into(&mut tool.title);
			}
			tool.raw_input = Some(json!({ "todos": list }));
			finish_call(tool, ToolStatus::Done, now);
		});
	}

	/// Cursor's `cursor/task`: an agent card (Claude's `Task` shape: the
	/// description, the prompt as its assignment, the subagent type and
	/// model); done after `duration_ms` once that is known, else running.
	pub fn cursor_task(&mut self, task: cursor::Task, now: u64) {
		let mut input = json!({ "description": task.description, "prompt": task.prompt });
		if let Some(kind) = task.subagent_type {
			input["subagent_type"] = Value::String(kind);
		}
		if let Some(model) = task.model {
			input["model"] = Value::String(model);
		}
		let took = task.duration_ms;
		self.with_ext_call(&task.tool_call_id, now, |tool| {
			tool.given = Some("Task".to_owned());
			if tool.title.is_empty()
				&& let Some(description) = input.get("description").and_then(Value::as_str)
			{
				description.clone_into(&mut tool.title);
			}
			tool.raw_input = Some(input);
			match took {
				Some(ms) => {
					tool.status = ToolStatus::Done;
					tool.took = Some(ms);
				},
				None if !tool.status.settled() => tool.status = ToolStatus::Running,
				None => {},
			}
		});
	}

	/// Cursor's `cursor/generate_image`: an image card titled by the
	/// description; the image at `file_path` uploads through `blob` when it
	/// is a readable local image, else the path shows as a link.
	pub fn generated_image(
		&mut self,
		image: cursor::GenerateImage,
		now: u64,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) {
		let content: Vec<acp::ToolCallContent> = image
			.file_path
			.into_iter()
			.map(|path| {
				let uri = if path.starts_with('/') {
					format!("file://{path}")
				} else {
					path.clone()
				};
				acp::ToolCallContent::from(acp::ContentBlock::ResourceLink(acp::ResourceLink::new(
					path, uri,
				)))
			})
			.collect();
		let images = upload(&content, None, blob);
		let description = image.description;
		self.with_ext_call(&image.tool_call_id, now, |tool| {
			tool.given = Some("GenerateImage".to_owned());
			tool.title = description;
			tool.images = images;
			tool.content = content;
			finish_call(tool, ToolStatus::Done, now);
		});
	}

	/// Cursor's `cursor/create_plan`: a plan card (name, overview, the plan
	/// as Markdown, its todos and phases) waiting for the user's answer
	/// ([`Transcript::cursor_plan_outcome`]).
	pub fn cursor_plan(&mut self, plan: &cursor::CreatePlan, now: u64) {
		let todos = |list: &[cursor::Todo]| list.iter().map(todo_json).collect::<Vec<_>>();
		let phases: Vec<Value> = plan
			.phases
			.iter()
			.enumerate()
			.map(|(i, p)| {
				// An unnamed phase reads `Phase N` (1-based), not an empty head.
				let name = if p.name.trim().is_empty() {
					format!("Phase {}", i + 1)
				} else {
					p.name.clone()
				};
				json!({ "name": name, "todos": todos(&p.todos) })
			})
			.collect();
		let mut input = json!({ "plan": plan.plan, "todos": todos(&plan.todos), "phases": phases });
		if let Some(name) = &plan.name {
			input["name"] = Value::String(name.clone());
		}
		if let Some(overview) = &plan.overview {
			input["overview"] = Value::String(overview.clone());
		}
		self.with_ext_call(&plan.tool_call_id, now, |tool| {
			tool.given = Some("CreatePlan".to_owned());
			if tool.title.is_empty() {
				tool.title = plan.name.clone().unwrap_or_else(|| "Plan".to_owned());
			}
			tool.raw_input = Some(input);
			tool.raw_output = None;
			tool.status = ToolStatus::Pending;
			tool.took = None;
		});
	}

	/// The user answered Cursor's plan `tool_call_id`: accepted and rejected
	/// plans are done (the outcome, with the reason, in `rawOutput`), a
	/// cancelled one is cancelled.
	pub fn cursor_plan_outcome(
		&mut self,
		tool_call_id: &str,
		outcome: &cursor::PlanOutcome,
		now: u64,
	) {
		let (status, output) = match outcome {
			cursor::PlanOutcome::Accepted => (ToolStatus::Done, json!({ "outcome": "accepted" })),
			cursor::PlanOutcome::Rejected(reason) => {
				(ToolStatus::Done, json!({ "outcome": "rejected", "reason": reason }))
			},
			cursor::PlanOutcome::Cancelled => {
				(ToolStatus::Cancelled, json!({ "outcome": "cancelled" }))
			},
		};
		let found = self.with_tool(tool_call_id, |tool| {
			tool.raw_output = Some(output);
			finish_call(tool, status, now);
		});
		if found.is_none() {
			tracing::debug!(tool_call_id, "outcome of an unknown plan; dropped");
		}
	}

	/// Codex threads `threads` run subagents of call `id`; a subagent's
	/// session stays its own card's.
	fn claim_threads(&mut self, id: &str, threads: Vec<String>) {
		for thread in threads {
			if self.agents.iter().any(|agent| agent.id == thread) {
				continue;
			}
			self.threads.insert(thread, id.to_owned());
		}
	}

	/// A `compaction_update`: the first one places the compaction, later
	/// ones patch it (an omitted `summary` / `error` keeps its value, `null`
	/// or `[]` clears it; an unknown status keeps the old one).
	fn compaction_update(&mut self, update: acp::CompactionUpdate, now: u64) {
		let id = update.compaction_id.0.to_string();
		let status = match update.status {
			acp::CompactionStatus::InProgress => Some(CompactionStatus::Running),
			acp::CompactionStatus::Completed => Some(CompactionStatus::Done),
			acp::CompactionStatus::Failed => Some(CompactionStatus::Failed),
			acp::CompactionStatus::Cancelled => Some(CompactionStatus::Cancelled),
			_ => None,
		};
		let summary = update
			.summary
			.as_opt_ref()
			.map(|blocks| blocks.map_or_else(String::new, |blocks| summary_text(blocks)));
		let error = update.error.as_opt_ref().map(Option::<&String>::cloned);
		self.with_compaction(&id, now, |c| {
			if let Some(status) = status {
				c.status = status;
			}
			if let Some(summary) = summary {
				c.summary = summary;
			}
			if let Some(error) = error {
				c.error = error;
			}
			c.took = match c.status {
				CompactionStatus::Running => None,
				_ => c.took.or_else(|| Some(now.saturating_sub(c.started))),
			};
		});
	}

	/// Runs `f` on compaction `id`, placing a running one in the turn
	/// updates land in first when it is new.
	fn with_compaction(&mut self, id: &str, now: u64, f: impl FnOnce(&mut Compaction)) {
		if !self.compactions.contains_key(id) {
			let compaction = Compaction {
				id:      id.to_owned(),
				status:  CompactionStatus::Running,
				summary: String::new(),
				error:   None,
				started: now,
				took:    None,
			};
			let at = self.with_turn(now, |turn, index| {
				end_thinking(turn, now);
				turn.blocks.push(Block::Compaction(compaction));
				Loc { entry: index, slot: Slot::Block(turn.blocks.len() - 1) }
			});
			self.compactions.insert(id.to_owned(), at);
		}
		let Some(&Loc { entry, slot: Slot::Block(i) }) = self.compactions.get(id) else {
			return;
		};
		let Some(item) = self.items.get_mut(entry) else {
			return;
		};
		if let Entry::Turn(turn) = &mut item.entry
			&& let Some(Block::Compaction(c)) = turn.blocks.get_mut(i)
		{
			f(c);
			item.rev += 1;
		}
	}

	/// The turn's plan: replaced where it is (an earlier segment of the live
	/// turn too), else a new block.
	fn plan(&mut self, entries: Vec<acp::PlanEntry>, now: u64) {
		let earlier = self.segments.iter().rev().copied().find(|&index| {
			matches!(
				self.items.get(index).map(|item| &item.entry),
				Some(Entry::Turn(turn)) if turn.blocks.iter().any(|b| matches!(b, Block::Plan(_)))
			)
		});
		if let Some(item) = earlier.and_then(|index| self.items.get_mut(index))
			&& let Entry::Turn(turn) = &mut item.entry
			&& let Some(Block::Plan(old)) =
				turn.blocks.iter_mut().find(|b| matches!(b, Block::Plan(_)))
		{
			*old = entries;
			item.rev += 1;
			return;
		}
		self.with_turn(now, |turn, _| {
			if let Some(Block::Plan(old)) =
				turn.blocks.iter_mut().find(|b| matches!(b, Block::Plan(_)))
			{
				*old = entries;
			} else {
				end_thinking(turn, now);
				turn.blocks.push(Block::Plan(entries));
			}
		});
	}

	/// A `plan_update`: the plan document of its `planId` is placed in the
	/// turn updates land in the first time and replaced in place after
	/// (shown again when it was removed). A `file` plan naming a local file
	/// reads it now ([`plan_file`]).
	fn plan_update(&mut self, content: acp::PlanUpdateContent, now: u64) {
		let (id, body) = match content {
			acp::PlanUpdateContent::Items(plan) => (plan.plan_id, PlanBody::Items(plan.entries)),
			acp::PlanUpdateContent::Markdown(plan) => (plan.plan_id, PlanBody::Markdown(plan.content)),
			acp::PlanUpdateContent::File(plan) => {
				let text = plan_file(&plan.uri);
				(plan.plan_id, PlanBody::File { uri: plan.uri, text })
			},
			_ => {
				tracing::debug!("plan update of an unknown kind; dropped");
				return;
			},
		};
		let id = id.0.to_string();
		if self.plans.contains_key(&id) {
			self.with_plan(&id, |doc| {
				doc.body = body;
				doc.removed = false;
			});
			return;
		}
		let doc = PlanDoc { id: id.clone(), body, removed: false };
		let at = self.with_turn(now, |turn, index| {
			end_thinking(turn, now);
			turn.blocks.push(Block::PlanDoc(doc));
			Loc { entry: index, slot: Slot::Block(turn.blocks.len() - 1) }
		});
		self.plans.insert(id, at);
	}

	/// Runs `f` on plan document `id`, bumping its entry's revision; `false`
	/// when the plan is unknown.
	fn with_plan(&mut self, id: &str, f: impl FnOnce(&mut PlanDoc)) -> bool {
		let Some(&Loc { entry, slot: Slot::Block(i) }) = self.plans.get(id) else {
			return false;
		};
		let Some(item) = self.items.get_mut(entry) else {
			return false;
		};
		let Entry::Turn(turn) = &mut item.entry else {
			return false;
		};
		let Some(Block::PlanDoc(doc)) = turn.blocks.get_mut(i) else {
			return false;
		};
		f(doc);
		item.rev += 1;
		true
	}

	/// A `subagent_update` seen on session `owner` (`None`: the open
	/// session; the update's `sessionId` is the child). The first one for a
	/// child announces its card as [`Transcript::subagent`]'s spawn does
	/// (title → name, description → task), so a child the private
	/// `subagent_spawned` announced too stays one card. Every one patches
	/// it: an omitted field keeps its value, `null` clears it (the name, the
	/// task, the cancel capability); a state sets the card's: `running` →
	/// running, `requires_action` → running with a `needs input` note,
	/// `idle` → done (cancelled for a `cancelled` stop reason, failed for a
	/// `refusal`); `unknown`, custom states and `null` keep it. An idle child
	/// stays open: it can be messaged and run again, and its updates keep
	/// landing under its card.
	fn subagent_update(&mut self, owner: Option<&str>, update: acp::SubagentUpdate, now: u64) {
		let id = update.session_id.0.to_string();
		let title = update
			.title
			.as_opt_ref()
			.map(|t| t.cloned().unwrap_or_default());
		let description = update
			.description
			.as_opt_ref()
			.map(|d| d.cloned().unwrap_or_default());
		if !self.agents.iter().any(|agent| agent.id == id) {
			let spawned = Subagent::Spawned {
				id:     id.clone(),
				name:   title.clone().unwrap_or_default(),
				task:   description.clone().unwrap_or_default(),
				prompt: None,
			};
			self.subagent(owner, spawned, now);
		}
		let Some(agent) = self.agents.iter_mut().rev().find(|agent| agent.id == id) else {
			return;
		};
		if let Some(title) = &title {
			agent.name.clone_from(title);
		}
		if let Some(description) = &description {
			agent.task.clone_from(description);
		}
		if let Some(capabilities) = update.capabilities.as_opt_ref() {
			agent.cancellable = capabilities.is_some_and(|c| c.cancel.is_some());
		}
		let state = update
			.state
			.as_opt_ref()
			.flatten()
			.and_then(subagent_status);
		if state.is_some_and(|(status, _)| !status.settled()) {
			// Running again after the private path settled it: its updates
			// land again.
			agent.state = None;
		}
		let prompt = description.filter(|_| !agent.prompted);
		let call = agent.call.clone();
		self.with_tool(&call, |tool| {
			if let Some(title) = title {
				set_input(tool, "name", &title);
				tool.title = title;
			}
			if let Some(prompt) = prompt {
				set_input(tool, "prompt", &prompt);
			}
			if let Some((status, note)) = state {
				tool.status = status;
				tool.note = note;
				tool.took = status.settled().then(|| now.saturating_sub(tool.started));
			}
			tool.resolve();
		});
	}

	/// A `session_message` seen on session `envelope` (`None`: the open
	/// session): an upsert of its message's text (omitted content keeps it,
	/// `null` or `[]` clears it). See [`Transcript::relay`].
	fn session_message(&mut self, envelope: Option<&str>, message: acp::SessionMessage) {
		let text = match message.content.as_opt_ref() {
			None => RelayText::Keep,
			Some(blocks) => {
				RelayText::Replace(blocks.map_or_else(String::new, |b| message_text(b.as_slice())))
			},
		};
		let id = message.message_id.0.to_string();
		let (sender, recipient) =
			(message.sender_session_id.value(), message.recipient_session_id.value());
		self.relay(envelope, id, sender, recipient, text);
	}

	/// A `session_message_chunk` seen on session `envelope` (`None`: the
	/// open session): appends to its message's text. A chunk names no
	/// participants, so one that comes before the `session_message` placing
	/// its message is held until that arrives. See [`Transcript::relay`].
	fn session_message_chunk(&mut self, envelope: Option<&str>, chunk: acp::SessionMessageChunk) {
		let text = message_text(std::slice::from_ref(&chunk.content));
		if text.is_empty() {
			return;
		}
		let key = (envelope.unwrap_or_default().to_owned(), chunk.message_id.0.to_string());
		if !self.relays.contains_key(&key) {
			self.unplaced.entry(key).or_default().push_str(&text);
			return;
		}
		self.relay(envelope, key.1, None, None, RelayText::Append(text));
	}

	/// Lands message `message` seen on session `envelope` on a subagent's
	/// card. Sent to a known subagent (the recipient), it is that
	/// subagent's prompt (it replaces the description as the card's
	/// assignment); sent by one (the sender), it is what it said (added to
	/// the card's output, unless the subagent's own stream already carried
	/// that text). Seen on a subagent's own session without either naming a
	/// known subagent, it is that subagent's: received unless it sent it.
	/// The first `session_message` places it, starting from the text its
	/// chunks streamed before; later updates land where it did (the ids may
	/// be omitted then). A message of no known subagent is dropped.
	fn relay(
		&mut self,
		envelope: Option<&str>,
		message: String,
		sender: Option<&acp::SessionId>,
		recipient: Option<&acp::SessionId>,
		text: RelayText,
	) {
		let key = (envelope.unwrap_or_default().to_owned(), message);
		let fresh = !self.relays.contains_key(&key);
		if fresh {
			let known = |id: &str| {
				self
					.agents
					.iter()
					.rev()
					.find(|agent| agent.id == id)
					.map(|agent| agent.call.clone())
			};
			let sender = sender.map(|s| &*s.0);
			let recipient = recipient.map(|r| &*r.0);
			let found = recipient
				.and_then(known)
				.map(|call| (call, true))
				.or_else(|| sender.and_then(known).map(|call| (call, false)))
				.or_else(|| envelope.and_then(|e| known(e).map(|call| (call, sender != Some(e)))));
			let held = self.unplaced.remove(&key).unwrap_or_default();
			let Some((call, to_child)) = found else {
				tracing::debug!(id = key.1.as_str(), "message of no known subagent; dropped");
				return;
			};
			self
				.relays
				.insert(key.clone(), Relay { call, to_child, text: held });
		}
		let Some(relay) = self.relays.get_mut(&key) else {
			return;
		};
		// A fresh card shows none of the held text yet.
		let old = if fresh {
			String::new()
		} else {
			relay.text.clone()
		};
		if matches!(text, RelayText::Keep) && relay.text == old {
			return;
		}
		text.apply(&mut relay.text);
		let call = relay.call.clone();
		let new = relay.text.clone();
		if relay.to_child {
			if let Some(agent) = self.agents.iter_mut().find(|agent| agent.call == call) {
				agent.prompted = true;
			}
			self.with_tool(&call, |tool| set_input(tool, "prompt", &new));
		} else {
			self.with_tool(&call, |tool| relay_said(&mut tool.said, &old, &new));
		}
	}
}

/// The card state of a subagent's `subagent_update.state`: (status, note);
/// `None` keeps the card's (`unknown`, custom states).
const fn subagent_status(state: &acp::StateUpdate) -> Option<(ToolStatus, Option<&'static str>)> {
	match state {
		acp::StateUpdate::Running(_) => Some((ToolStatus::Running, None)),
		acp::StateUpdate::RequiresAction(_) => Some((ToolStatus::Running, Some("needs input"))),
		acp::StateUpdate::Idle(idle) => Some(match idle.stop_reason {
			Some(acp::IdleStopReason::Cancelled) => (ToolStatus::Cancelled, None),
			Some(acp::IdleStopReason::Refusal | acp::IdleStopReason::Error(_)) => {
				(ToolStatus::Error, None)
			},
			_ => (ToolStatus::Done, None),
		}),
		_ => None,
	}
}

/// Sets `rawInput[key]` of a synthetic call to `value`, or removes it when
/// `value` is empty.
fn set_input(tool: &mut Tool, key: &str, value: &str) {
	let input = tool.raw_input.get_or_insert_with(|| json!({}));
	if let Some(map) = input.as_object_mut() {
		if value.is_empty() {
			map.remove(key);
		} else {
			map.insert(key.to_owned(), Value::String(value.to_owned()));
		}
	}
}

/// The text of a message's content: its text, resource links as Markdown
/// links, text resources' text; content for the model only is skipped.
fn message_text(blocks: &[acp::ContentBlock]) -> String {
	let mut out = String::new();
	for block in blocks.iter().filter(|b| !assistant_only(b)) {
		match block {
			acp::ContentBlock::Text(t) => out.push_str(&t.text),
			acp::ContentBlock::ResourceLink(link) => {
				let _ = write!(out, "[{}]({})", link.name, link.uri);
			},
			acp::ContentBlock::Resource(res) => {
				if let acp::EmbeddedResourceResource::TextResourceContents(t) = &res.resource {
					out.push_str(&t.text);
				}
			},
			_ => {},
		}
	}
	out
}

/// Moves a subagent's message from `old` to `new` text in what it said:
/// replaced in place while `said` still ends with the old text, else added
/// as its own paragraph unless `said` already holds it (the subagent's own
/// stream carried it); an emptied message leaves no trailing gap.
fn relay_said(said: &mut String, old: &str, new: &str) {
	if !old.is_empty() && said.ends_with(old) {
		said.truncate(said.len() - old.len());
		if new.is_empty() {
			let kept = said.trim_end().len();
			said.truncate(kept);
		} else {
			said.push_str(new);
		}
	} else if !new.is_empty() && !said.contains(new) {
		if !said.is_empty() && !said.ends_with('\n') {
			said.push_str("\n\n");
		}
		said.push_str(new);
	}
}

/// The largest plan file read into the transcript (longer ones are cut).
const PLAN_FILE_MAX: u64 = 256 << 10;

/// The text of a plan file at `uri` when it is a local `file://` URI (no
/// host, or `localhost`), read up to [`PLAN_FILE_MAX`] bytes; `None` for
/// other URIs and unreadable files.
fn plan_file(uri: &str) -> Option<String> {
	let path = local_path(uri)?;
	let file = match std::fs::File::open(&path) {
		Ok(file) => file,
		Err(err) => {
			tracing::warn!(path = path.as_str(), %err, "plan file unreadable");
			return None;
		},
	};
	let mut bytes = Vec::new();
	if let Err(err) = file.take(PLAN_FILE_MAX).read_to_end(&mut bytes) {
		tracing::warn!(path = path.as_str(), %err, "plan file unreadable");
		return None;
	}
	Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The absolute path a local `file://` URI names (`%XX` escapes decoded).
fn local_path(uri: &str) -> Option<String> {
	let rest = uri.strip_prefix("file://")?;
	let rest = rest.strip_prefix("localhost").unwrap_or(rest);
	let path = rest.split(['?', '#']).next().unwrap_or(rest);
	if !path.starts_with('/') {
		return None;
	}
	percent_decode(path)
}

/// `text` with its `%XX` escapes decoded; `None` when that isn't UTF-8.
fn percent_decode(text: &str) -> Option<String> {
	let bytes = text.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		let hex = |b: u8| char::from(b).to_digit(16);
		if bytes[i] == b'%'
			&& let (Some(hi), Some(lo)) =
				(bytes.get(i + 1).and_then(|&b| hex(b)), bytes.get(i + 2).and_then(|&b| hex(b)))
		{
			out.push(u8::try_from(hi * 16 + lo).unwrap_or(b'%'));
			i += 3;
		} else {
			out.push(bytes[i]);
			i += 1;
		}
	}
	String::from_utf8(out).ok()
}

/// The assistant messages of `turns` (turn entries, steer segments
/// included) in order of first appearance: (the message group, its full
/// text). Text blocks with a `messageId` join the message of their group
/// ([`message_group`]) wherever it started; each block without one is a
/// message of its own (group `None`).
fn assistant_messages<'a>(turns: impl Iterator<Item = &'a Turn>) -> Vec<(Option<&'a str>, String)> {
	let mut messages: Vec<(Option<&str>, String)> = Vec::new();
	let mut groups: HashMap<&str, usize> = HashMap::new();
	for block in turns.flat_map(|turn| &turn.blocks) {
		let Block::Text(text, id) = block else {
			continue;
		};
		let group = id.as_deref().map(message_group);
		if let Some(&at) = group.and_then(|g| groups.get(g)) {
			messages[at].1.push_str(text);
		} else {
			if let Some(g) = group {
				groups.insert(g, messages.len());
			}
			messages.push((group, text.clone()));
		}
	}
	messages
}

/// The message a `messageId` belongs to: the id without a `:segment:<n>`
/// suffix (Claude and Codex both strip it when they resolve a fork point).
fn message_group(id: &str) -> &str {
	match id.rsplit_once(":segment:") {
		Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => base,
		_ => id,
	}
}

/// The `in_progress` entry of a plan.
fn in_progress(entries: &[acp::PlanEntry]) -> Option<&str> {
	entries
		.iter()
		.find(|e| e.status == acp::PlanEntryStatus::InProgress)
		.map(|e| e.content.as_str())
}

/// Whether a chunk of `message` continues a block (or user card) of
/// `current`: unless both have ids and they differ.
fn same_message(current: Option<&str>, message: Option<&str>) -> bool {
	match (current, message) {
		(Some(current), Some(message)) => current == message,
		_ => true,
	}
}

/// The label of an agent-initiated turn's `source`.
fn source_label(source: &str) -> String {
	match source {
		"background_notification" | "background" => "Background".to_owned(),
		"goal" => "Goal".to_owned(),
		"" => "Agent".to_owned(),
		other => {
			let words = other.replace(['_', '-'], " ");
			let mut chars = words.chars();
			chars
				.next()
				.map_or_default(|first| first.to_uppercase().chain(chars).collect())
		},
	}
}

/// A Cursor todo as `TodoWrite`'s `{id, content, status}` (the todo card's
/// shape).
fn todo_json(todo: &cursor::Todo) -> Value {
	let status = match todo.status {
		cursor::TodoStatus::Pending => "pending",
		cursor::TodoStatus::InProgress => "in_progress",
		cursor::TodoStatus::Completed => "completed",
		cursor::TodoStatus::Cancelled => "cancelled",
	};
	json!({ "id": todo.id, "content": todo.content, "status": status })
}

/// Sets a call's `status`, timing it when that settles it.
const fn finish_call(tool: &mut Tool, status: ToolStatus, now: u64) {
	tool.status = status;
	if status.settled() && tool.took.is_none() {
		tool.took = Some(now.saturating_sub(tool.started));
	}
}

/// Tool content without the items meant for the model only.
fn shown(content: Vec<acp::ToolCallContent>) -> Vec<acp::ToolCallContent> {
	content
		.into_iter()
		.filter(|c| !matches!(c, acp::ToolCallContent::Content(c) if assistant_only(&c.content)))
		.collect()
}

/// The largest local image a `resource_link` uploads.
const LINKED_IMAGE_MAX: u64 = 20 << 20;

/// The longest side, in px, of a raster image Tern draws
/// (`docs/src/elements/data.md`).
const DRAWN_SIDE_MAX: u32 = 4096;

/// The largest SVG Tern draws (`docs/src/elements/data.md`).
const DRAWN_SVG_MAX: usize = 256 << 10;

/// Uploads the images of tool content: `image` items, and `resource_link`s
/// naming a local image file (read from disk, up to [`LINKED_IMAGE_MAX`]);
/// (content index, blob id) in order. `read` is the file a read call read
/// ([`read_image`]): it stands in for the first `image` item when Tern draws
/// it, as agents send the model a re-encoded copy (rescaled, recompressed,
/// sometimes flattened).
fn upload(
	content: &[acp::ToolCallContent],
	mut read: Option<&Path>,
	blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
) -> Vec<(usize, String)> {
	content
		.iter()
		.enumerate()
		.filter_map(|(i, c)| {
			let acp::ToolCallContent::Content(c) = c else {
				return None;
			};
			let id = match &c.content {
				acp::ContentBlock::Image(image) => read
					.take()
					.and_then(local_image)
					.filter(|(bytes, mime)| drawable(bytes, mime))
					.and_then(|(bytes, mime)| blob(bytes, mime))
					.or_else(|| {
						let bytes =
							stencil_encoding::base64::decode_forgiving(image.data.as_bytes()).ok()?;
						blob(bytes, &image.mime_type)
					}),
				acp::ContentBlock::ResourceLink(link) => {
					let path = link.uri.strip_prefix("file://").unwrap_or(&link.uri);
					local_image(Path::new(path)).and_then(|(bytes, mime)| blob(bytes, mime))
				},
				_ => None,
			}?;
			Some((i, id))
		})
		.collect()
}

/// The image file a live `read` call read, by its first location, else its
/// `file_path` / `path` input: an absolute path [`image_mime`] knows. `None`
/// on replay (`live` false), as the file may have changed since.
fn read_image(tool: &Tool, live: bool) -> Option<&Path> {
	if !live || tool.name != "read" {
		return None;
	}
	let input = tool.raw_input.as_ref();
	let path = tool
		.locations
		.first()
		.map(|l| l.path.as_path())
		.or_else(|| input?.get("file_path")?.as_str().map(Path::new))
		.or_else(|| input?.get("path")?.as_str().map(Path::new))?;
	image_mime(path).is_some().then_some(path)
}

/// The image file at `path` (by [`image_mime`]) and its MIME type, up to
/// [`LINKED_IMAGE_MAX`].
fn local_image(path: &Path) -> Option<(Vec<u8>, &'static str)> {
	let mime = image_mime(path)?;
	let size = std::fs::metadata(path).ok()?.len();
	if size > LINKED_IMAGE_MAX {
		tracing::warn!(path = %path.display(), size, "local image too large");
		return None;
	}
	match std::fs::read(path) {
		Ok(bytes) => Some((bytes, mime)),
		Err(err) => {
			tracing::warn!(path = %path.display(), %err, "local image unreadable");
			None
		},
	}
}

/// Whether Tern draws `bytes` of type `mime`: a PNG, JPEG, GIF or WebP at
/// most [`DRAWN_SIDE_MAX`] px a side, or an SVG of at most [`DRAWN_SVG_MAX`]
/// bytes.
fn drawable(bytes: &[u8], mime: &str) -> bool {
	if mime == "image/svg+xml" {
		return bytes.len() <= DRAWN_SVG_MAX;
	}
	stencil_image::info(bytes).is_ok_and(|info| {
		matches!(info.format, Format::Png | Format::Jpeg | Format::Gif | Format::Webp)
			&& info.width.max(info.height) <= DRAWN_SIDE_MAX
	})
}

/// The MIME type of an absolute image file path, by extension.
fn image_mime(path: &Path) -> Option<&'static str> {
	if !path.is_absolute() {
		return None;
	}
	let ext = path.extension()?.to_str()?.to_ascii_lowercase();
	Some(match ext.as_str() {
		"png" => "image/png",
		"jpg" | "jpeg" => "image/jpeg",
		"gif" => "image/gif",
		"webp" => "image/webp",
		"svg" => "image/svg+xml",
		_ => return None,
	})
}

/// Ends a running thought at `now`.
fn end_thinking(turn: &mut Turn, now: u64) {
	for block in &mut turn.blocks {
		if let Block::Thinking(t) = block
			&& t.took.is_none()
		{
			t.took = Some(now.saturating_sub(t.started));
		}
	}
}

/// Settles what a turn (segment) left running at its end: the thought ends,
/// unsettled calls but the `spared` ones become `unsettled`, a running
/// compaction is cancelled.
fn settle(turn: &mut Turn, unsettled: ToolStatus, spared: &HashSet<String>, now: u64) {
	end_thinking(turn, now);
	let settle_tool = |tool: &mut Tool| {
		if !tool.status.settled() && !spared.contains(&tool.id) {
			tool.status = unsettled;
			tool.took = Some(now.saturating_sub(tool.started));
		}
	};
	for block in &mut turn.blocks {
		match block {
			Block::Tool(tool) => settle_tool(tool),
			Block::Compaction(c) if c.status == CompactionStatus::Running => {
				c.status = CompactionStatus::Cancelled;
				c.took = Some(now.saturating_sub(c.started));
			},
			_ => {},
		}
	}
	turn.nested.iter_mut().for_each(settle_tool);
}

/// The tokens of a turn from its quota, when its `usage` had none.
fn quota_tokens(quota: &Quota) -> Option<Tokens> {
	(quota.total > 0).then_some(Tokens {
		total:  quota.total,
		input:  quota.input,
		output: quota.output,
	})
}

/// A compaction summary's text: its text blocks, one paragraph each.
fn summary_text(blocks: &[acp::ContentBlock]) -> String {
	blocks
		.iter()
		.filter_map(|b| match b {
			acp::ContentBlock::Text(t) => Some(t.text.as_str()),
			_ => None,
		})
		.collect::<Vec<_>>()
		.join("\n\n")
}

/// Merges an update's `_meta` into the call's: terminal output goes to the
/// display buffer (see [`terminal_meta`]); `claudeCode` merges by key; other
/// keys replace.
fn merge_meta(tool: &mut Tool, meta: Option<&acp::Meta>) {
	let Some(meta) = meta else {
		return;
	};
	terminal_meta(tool, meta);
	for (key, value) in meta {
		match key.as_str() {
			"terminal_output" => {},
			"claudeCode" => match (tool.meta.get_mut(key), value) {
				(Some(Value::Object(old)), Value::Object(new)) => {
					old.extend(new.iter().map(|(k, v)| (k.clone(), v.clone())));
				},
				_ => {
					tool.meta.insert(key.clone(), value.clone());
				},
			},
			_ => {
				tool.meta.insert(key.clone(), value.clone());
			},
		}
	}
}

/// The Codex threads a collab call runs its agents in
/// (`rawInput.receiverThreadIds`, legacy `agentThreadId`).
fn receiver_threads(tool: &Tool) -> Vec<String> {
	let Some(input) = tool.raw_input.as_ref() else {
		return Vec::new();
	};
	let ids = input
		.get("receiverThreadIds")
		.and_then(Value::as_array)
		.into_iter()
		.flatten()
		.chain(input.get("agentThreadId"));
	ids.filter_map(Value::as_str)
		.filter(|s| !s.is_empty())
		.map(str::to_owned)
		.collect()
}

/// Folds `_meta.terminal_info` / `terminal_output` / `terminal_exit` into the
/// tool's display buffer.
fn terminal_meta(tool: &mut Tool, meta: &acp::Meta) {
	let id_of = |v: &Value| {
		v.get("terminal_id")
			.and_then(Value::as_str)
			.map(str::to_owned)
	};
	if let Some(info) = meta.get("terminal_info") {
		let buf = tool.term.get_or_insert_with(TermBuf::default);
		if let Some(id) = id_of(info) {
			buf.id = id;
		}
	}
	if let Some(out) = meta.get("terminal_output") {
		let buf = tool.term.get_or_insert_with(TermBuf::default);
		if let Some(id) = id_of(out) {
			buf.id = id;
		}
		if let Some(data) = out.get("data").and_then(Value::as_str) {
			buf.output.push_str(data);
		}
	}
	if let Some(exit) = meta.get("terminal_exit") {
		let buf = tool.term.get_or_insert_with(TermBuf::default);
		buf.exit = exit
			.get("exit_code")
			.and_then(Value::as_i64)
			.and_then(|c| i32::try_from(c).ok());
	}
}

/// `PromptResponse.usage` (`{totalTokens, inputTokens, outputTokens}`).
fn tokens(usage: Option<&Value>) -> Option<Tokens> {
	let usage = usage?;
	let n = |k: &str| usage.get(k).and_then(Value::as_u64);
	let input = n("inputTokens").unwrap_or(0);
	let output = n("outputTokens").unwrap_or(0);
	let total = n("totalTokens").unwrap_or(input + output);
	(total > 0).then_some(Tokens { total, input, output })
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use serde_json::{Value, json};
	use stencil_acp::{
		acp,
		ext::{LimitStatus, Subagent, SubagentState},
	};
	use tern_sdk::ui::Node;

	use super::{Effect, End, ForkPoint, Transcript};
	use crate::{
		model::{Block, CompactionStatus, Entry, Tone, ToolStatus, TurnStatus},
		msg::Msg,
		view::{Context, Main, transcript::tool_node},
	};

	/// Applies `update` of thread `thread` at `now`; whether a call claims
	/// the thread.
	fn thread(t: &mut Transcript, thread: &str, update: Value, now: u64) -> bool {
		let update: acp::SessionUpdate = serde_json::from_value(update).expect("valid update");
		t.apply_thread(thread, update, now, &mut |_, _| None)
	}

	/// An `agent_message_chunk` of `text`.
	fn said(text: &str) -> Value {
		json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
	}

	/// A `subagent_spawned`.
	fn spawned(id: &str, name: &str, task: &str, prompt: Option<&str>) -> Subagent {
		Subagent::Spawned {
			id:     id.to_owned(),
			name:   name.to_owned(),
			task:   task.to_owned(),
			prompt: prompt.map(str::to_owned),
		}
	}

	/// A `subagent_state_update`.
	fn state(id: &str, state: SubagentState) -> Subagent {
		Subagent::State { id: id.to_owned(), state }
	}

	/// The `main` nodes at t=6000.
	fn render(t: &Transcript) -> Vec<Node<Msg>> {
		let lookup = |_: &str| None;
		let cx = Context {
			cwd:      Path::new("/work/app"),
			now:      6_000,
			terminal: &lookup,
			name:     "Agent",
			version:  "",
			logo:     None,
			fork:     true,
		};
		Main::new().nodes(t, &cx)
	}

	/// The node with TSP id `id` (`main.<key>.<key>…`) among the `main`
	/// nodes.
	fn at<'a>(nodes: &'a [Node<Msg>], id: &str) -> Option<&'a Node<Msg>> {
		let key = |n: &Node<Msg>| {
			n.props()
				.get("key")
				.and_then(Value::as_str)
				.map(str::to_owned)
		};
		let mut keys = id.strip_prefix("main.")?.split('.');
		let first = keys.next()?;
		let mut node = nodes.iter().find(|n| key(n).as_deref() == Some(first))?;
		for k in keys {
			node = node
				.child_nodes()
				.iter()
				.find(|n| key(n).as_deref() == Some(k))?;
		}
		Some(node)
	}

	/// The nodes under `node` (itself included) with role `role`.
	fn with_role<'a>(node: &'a Node<Msg>, role: &str) -> Vec<&'a Node<Msg>> {
		let mut out = Vec::new();
		let mut stack = vec![node];
		while let Some(n) = stack.pop() {
			if n.props().get("role").and_then(Value::as_str) == Some(role) {
				out.push(n);
			}
			stack.extend(n.child_nodes());
		}
		out
	}

	/// Applies `update` (a `session/update` notification's `update`) at `now`.
	fn apply(t: &mut Transcript, update: Value, now: u64) {
		let update: acp::SessionUpdate = serde_json::from_value(update).expect("valid update");
		t.apply(update, now, &mut |_, _| None);
	}

	fn turn(t: &Transcript, index: usize) -> &crate::model::Turn {
		match t.get(index) {
			Some(Entry::Turn(turn)) => turn,
			other => panic!("entry {index} isn't a turn: {other:?}"),
		}
	}

	/// The first node in `node`'s subtree of kind `kind`.
	fn find<'a>(node: &'a Node<Msg>, kind: &str) -> Option<&'a Node<Msg>> {
		if node.kind() == kind {
			return Some(node);
		}
		node.child_nodes().iter().find_map(|c| find(c, kind))
	}

	#[test]
	fn chunks_merge_into_text_and_a_timed_thought() {
		let mut t = Transcript::new();
		t.submit("hi", 0, 1_000);
		for (text, at) in [("Let me ", 1_000), ("think", 1_500)] {
			let chunk = json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": text}});
			apply(&mut t, chunk, at);
		}
		for (text, at) in [("Hel", 3_000), ("lo", 3_100)] {
			let chunk = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}});
			apply(&mut t, chunk, at);
		}
		let blocks = &turn(&t, 1).blocks;
		assert_eq!(blocks.len(), 2);
		let Block::Thinking(thought) = &blocks[0] else {
			panic!("{:?}", blocks[0])
		};
		assert_eq!((thought.text.as_str(), thought.took), ("Let me think", Some(2_000)));
		assert!(matches!(&blocks[1], Block::Text(text, _) if text == "Hello"));
	}

	/// A call whose id is one of the turn's own keys (`b0`, its first text
	/// block's) draws beside that block instead of failing the whole chat
	/// with a duplicate key: cards key in their own namespace.
	#[test]
	fn a_call_named_like_a_text_block_renders_beside_it() {
		let mut t = Transcript::new();
		t.submit("list it", 0, 1_000);
		apply(&mut t, said("Looking."), 1_050);
		apply(
			&mut t,
			json!({"sessionUpdate": "tool_call", "toolCallId": "b0", "title": "Run ls", "kind": "execute",
				"status": "completed", "rawInput": {"command": "ls"}}),
			1_100,
		);
		apply(&mut t, said("Done."), 1_200);
		let nodes = render(&t);
		let card = tool_node(&t, "b0").expect("on screen");
		assert!(at(&nodes, &card).is_some(), "the card is at {card}");
		let rendered = tern_sdk::reconcile::Doc::from_view(tern_sdk::View::new().main(nodes));
		assert_eq!(rendered.err().map(|e| e.to_string()), None);
	}

	#[test]
	fn an_edit_with_a_diff_carries_clawdis_props() {
		let mut t = Transcript::new();
		t.submit("rename b", 0, 1_000);
		let path = "/work/app/src/main.rs";
		apply(
			&mut t,
			json!({
				"sessionUpdate": "tool_call",
				"toolCallId": "toolu_01Edit",
				"title": format!("Edit `{path}`"),
				"kind": "edit",
				"status": "pending",
				"rawInput": {"file_path": path, "old_string": "b", "new_string": "B\nc\nd"},
				"content": [],
				"locations": [{"path": path}],
				"_meta": {"claudeCode": {"toolName": "Edit"}}
			}),
			1_100,
		);
		apply(
			&mut t,
			json!({
				"sessionUpdate": "tool_call_update",
				"toolCallId": "toolu_01Edit",
				"status": "completed",
				"content": [{"type": "diff", "path": path, "oldText": "a\nb\nc\n", "newText": "a\nB\nc\nd\n"}],
				"_meta": {"claudeCode": {"toolName": "Edit", "toolResponse": {"filePath": path}}}
			}),
			1_400,
		);
		let lookup = |_: &str| None;
		let cx = Context {
			cwd:      Path::new("/work/app"),
			now:      1_500,
			terminal: &lookup,
			name:     "Claude Code",
			version:  "",
			logo:     None,
			fork:     true,
		};
		let nodes = Main::new().nodes(&t, &cx);
		let tool = find(&nodes[1], "tool").expect("a tool node");
		let props = tool.props();
		assert_eq!(props["role"], "omp.tool.edit");
		assert_eq!(props["status"], "done");
		assert_eq!(props["href"], format!("file://{path}"));
		assert_eq!(props["meta"], json!(["+2 −1"]));
	}

	#[test]
	fn a_cancelled_turn_cancels_its_unfinished_tools() {
		let mut t = Transcript::new();
		t.submit("list files", 0, 1_000);
		apply(
			&mut t,
			json!({
				"sessionUpdate": "tool_call",
				"toolCallId": "toolu_01Bash",
				"title": "`ls -la`",
				"kind": "execute",
				"status": "pending",
				"rawInput": {"command": "ls -la", "description": "List files"},
				"_meta": {"claudeCode": {"toolName": "Bash"}}
			}),
			1_100,
		);
		t.end_turn(End::Response(json!({"stopReason": "cancelled"})), 2_000);
		let turn = turn(&t, 1);
		assert_eq!(turn.status, TurnStatus::Interrupted);
		let Block::Tool(tool) = &turn.blocks[0] else {
			panic!("{:?}", turn.blocks[0])
		};
		assert_eq!((tool.name.as_str(), tool.status), ("bash", ToolStatus::Cancelled));
	}

	#[test]
	fn a_refused_prompt_is_taken_back_and_its_resend_streams_into_a_new_turn() {
		let mut t = Transcript::new();
		t.submit("first", 0, 1_000);
		let chunk = |text: &str| json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}});
		apply(&mut t, chunk("one"), 1_100);
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 1_200);
		t.submit("second", 0, 2_000);
		t.retract();
		assert_eq!(t.items().len(), 2);
		assert_eq!(t.user_text(0), Some("first"));
		t.submit("second", 0, 3_000);
		apply(&mut t, chunk("two"), 3_100);
		assert_eq!(t.user_text(2), Some("second"));
		assert!(matches!(&turn(&t, 1).blocks[..], [Block::Text(text, _)] if text == "one"));
		let resent = turn(&t, 3);
		assert_eq!(resent.status, TurnStatus::Live);
		assert!(matches!(&resent.blocks[..], [Block::Text(text, _)] if text == "two"));
	}

	#[test]
	fn replayed_user_chunks_rebuild_user_entries() {
		let mut t = Transcript::new();
		let user = |text: &str| json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": text}});
		apply(&mut t, user("fix "), 0);
		apply(&mut t, user("the bug"), 0);
		apply(
			&mut t,
			json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Fixed."}}),
			0,
		);
		apply(&mut t, user("thanks"), 0);
		assert_eq!(t.user_text(0), Some("fix the bug"));
		assert_eq!(turn(&t, 1).status, TurnStatus::Done);
		assert_eq!(t.user_text(2), Some("thanks"));
		assert!(t.get(3).is_none());
	}

	/// A Claude `tool_call` of tool `name` (`_meta.claudeCode.toolName`, the
	/// top-level `name`) with `fields` merged in.
	fn claude(id: &str, name: &str, fields: Value) -> Value {
		let mut call = json!({
			"sessionUpdate": "tool_call", "toolCallId": id, "name": name,
			"title": name, "kind": "other", "status": "pending", "content": [],
			"_meta": {"claudeCode": {"toolName": name}}
		});
		if let (Some(call), Value::Object(fields)) = (call.as_object_mut(), fields) {
			call.extend(fields);
		}
		call
	}

	#[test]
	fn every_claude_tool_and_codex_item_gets_one_canonical_name() {
		let claude_names: &[(&str, &str)] = &[
			("Bash", "bash"),
			("PowerShell", "bash"),
			("BashOutput", "proc"),
			("TaskOutput", "proc"),
			("KillShell", "proc"),
			("Read", "read"),
			("WebFetch", "read"),
			("NotebookRead", "notebook"),
			("NotebookEdit", "notebook"),
			("Edit", "edit"),
			("MultiEdit", "edit"),
			("Write", "write"),
			("Grep", "grep"),
			("Glob", "glob"),
			("LS", "glob"),
			("WebSearch", "web_search"),
			("Agent", "task"),
			("Task", "task"),
			("TodoWrite", "todo"),
			("TaskCreate", "todo"),
			("TaskUpdate", "todo"),
			("TaskList", "todo"),
			("TaskGet", "todo"),
			("ExitPlanMode", "plan_mode"),
			("EnterPlanMode", "plan_mode"),
			("AskUserQuestion", "ask"),
			("Skill", "skill"),
			("SendMessage", "agent_control"),
			("TaskStop", "agent_control"),
			("ListAgents", "agent_control"),
			("Monitor", "agent_control"),
			("compact", "compaction"),
			("ReportFindings", "tool"),
			("ListMcpResources", "tool"),
			("mcp__github__create_issue", "mcp__github__create_issue"),
		];
		let mut cases: Vec<(String, Vec<Value>, String)> = claude_names
			.iter()
			.map(|&(name, want)| {
				let id = format!("toolu_{name}");
				(id.clone(), vec![claude(&id, name, json!({}))], want.to_owned())
			})
			.collect();
		let codex: Vec<(&str, Vec<Value>, &str)> = vec![
			(
				"item_term",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_term","name":"exec_command","kind":"execute","title":"npm test","status":"in_progress","content":[{"type":"terminal","terminalId":"item_term"}],"rawInput":{"command":"npm test","cwd":"/work/repo"},"_meta":{"terminal_info":{"cwd":"/work/repo","terminal_id":"item_term"}}}),
				],
				"bash",
			),
			(
				"item_shell",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_shell","kind":"execute","title":"ls","status":"in_progress","content":[{"type":"terminal","terminalId":"item_shell"}],"rawInput":{"command":"ls","cwd":"/w"}}),
				],
				"bash",
			),
			(
				"item_stdin",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_stdin","name":"write_stdin","kind":"execute","title":"python","status":"in_progress","content":[{"type":"terminal","terminalId":"item_stdin"}]}),
				],
				"proc",
			),
			(
				"item_read",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_read","kind":"read","title":"Read file 'src/lib.rs'","status":"in_progress","locations":[{"path":"src/lib.rs"}]}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_read","name":"exec_command","status":"completed","content":[{"type":"content","content":{"type":"text","text":"pub fn main() {}\n"}}],"rawOutput":{"exit_code":0}}),
				],
				"read",
			),
			(
				"item_ls",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_ls","kind":"read","title":"List files in 'src'","status":"in_progress","locations":[{"path":"src"}]}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_ls","name":"exec_command","status":"completed","rawOutput":{"exit_code":0}}),
				],
				"glob",
			),
			(
				"item_search",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_search","kind":"search","title":"Search for 'todo' in src","status":"in_progress"}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_search","name":"exec_command","status":"completed","rawOutput":{"exit_code":0}}),
				],
				"grep",
			),
			(
				"item_patch",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_patch","title":"Editing files","kind":"edit","status":"in_progress","content":[{"type":"diff","oldText":"fn a() {}\n","newText":"fn a() { 1 }\n","path":"/work/repo/src/a.rs","_meta":{"kind":"update"}}]}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_patch","status":"completed"}),
				],
				"edit",
			),
			(
				"item_add",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_add","title":"Editing files","kind":"edit","status":"in_progress","content":[{"type":"diff","oldText":null,"newText":"x\n","path":"/work/repo/new.rs","_meta":{"kind":"add"}}]}),
				],
				"write",
			),
			(
				"item_delete",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_delete","title":"Editing files","kind":"edit","status":"in_progress","content":[{"type":"diff","oldText":"x\n","newText":"","path":"/work/repo/old.rs","_meta":{"kind":"delete"}}]}),
				],
				"edit",
			),
			(
				"item_mcp",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_mcp","kind":"execute","title":"mcp.github.search_issues","status":"in_progress","rawInput":{"server":"github","tool":"search_issues","arguments":{"q":"is:open"}},"_meta":{"is_mcp_tool_call":true}}),
				],
				"mcp__github__search_issues",
			),
			(
				"item_dyn",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_dyn","name":"open","kind":"execute","title":"open","status":"in_progress","rawInput":{"arguments":{"url":"https://example.com"}}}),
				],
				"tool",
			),
			(
				"item_web",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_web","kind":"search","title":"Web search: codex","status":"in_progress","rawInput":{"type":"webSearch","id":"item_web","query":"codex","action":{"type":"search","query":"codex"}}}),
				],
				"web_search",
			),
			(
				"item_web_history",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_web_history","kind":"search","title":"Open page: https://x.dev","status":"completed","rawInput":{"query":"","action":{"type":"openPage","url":"https://x.dev"}}}),
				],
				"web_search",
			),
			(
				"item_image",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_image","name":"view_image","kind":"read","title":"View Image /work/repo/shot.png","status":"completed","content":[{"type":"content","content":{"type":"resource_link","name":"/work/repo/shot.png","uri":"/work/repo/shot.png"}}],"locations":[{"path":"/work/repo/shot.png"}],"rawInput":{"path":"/work/repo/shot.png"}}),
				],
				"read",
			),
			(
				"item_gen",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_gen","kind":"other","title":"Image generation","status":"in_progress","rawInput":{"id":"item_gen"}}),
				],
				"tool",
			),
			(
				"item_collab",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_collab","kind":"other","title":"spawnAgent","status":"in_progress","rawInput":{"prompt":"Audit","senderThreadId":"thr_01","receiverThreadIds":["thr_02"],"agentsStates":{},"model":"gpt-5","reasoningEffort":"medium","status":"inProgress"}}),
				],
				"task",
			),
			(
				"item_sub",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_sub","kind":"other","title":"Start subagent fixer","status":"in_progress","rawInput":{"agentThreadId":"thr_09","agentPath":"/root/fixer","activityKind":"start"}}),
				],
				"task",
			),
			(
				"item_compact",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_compact","title":"Compact conversation","kind":"think","status":"in_progress"}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_compact","title":"Compact conversation","status":"completed"}),
				],
				"compaction",
			),
			(
				"guardian_assessment:rev_01",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"guardian_assessment:rev_01","kind":"think","title":"Guardian Review","status":"in_progress","rawInput":{"reviewId":"rev_01","action":{"type":"command","command":"curl x"}}}),
				],
				"review",
			),
			(
				"mcp_startup.fs.u1",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"mcp_startup.fs.u1","kind":"other","title":"mcp__fs__startup","status":"failed","content":[{"type":"content","content":{"type":"text","text":"MCP server `fs` failed to start: boom"}}]}),
				],
				"mcp__fs__startup",
			),
			(
				"fuzzyFileSearch.s1",
				vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"fuzzyFileSearch.s1","kind":"search","title":"Search for 'main'","status":"in_progress","locations":[{"path":"/work/repo/src/main.rs"}],"rawInput":{"query":"main"}}),
				],
				"find",
			),
		];
		cases.extend(
			codex
				.into_iter()
				.map(|(id, updates, want)| (id.to_owned(), updates, want.to_owned())),
		);
		let mut wrong = Vec::new();
		for (id, updates, want) in cases {
			let mut t = Transcript::new();
			t.submit("go", 0, 1_000);
			for update in updates {
				apply(&mut t, update, 1_100);
			}
			let got = t.tool(&id).map(|tool| tool.name.clone());
			if got.as_deref() != Some(want.as_str()) {
				wrong.push(format!("{id}: want {want}, got {got:?}"));
			}
		}
		assert!(wrong.is_empty(), "{wrong:#?}");
	}

	#[test]
	fn a_claude_agents_child_calls_nest_under_it() {
		let mut t = Transcript::new();
		t.submit("find the bug", 0, 1_000);
		let parent = json!({"parentToolUseId": "toolu_09A"});
		apply(
			&mut t,
			claude(
				"toolu_09A",
				"Agent",
				json!({"kind": "think", "title": "Find auth bug", "rawInput": {"description": "Find auth bug", "prompt": "Locate the token refresh bug", "subagent_type": "Explore"}}),
			),
			1_100,
		);
		let mut read = claude(
			"toolu_09C",
			"Read",
			json!({"kind": "read", "rawInput": {"file_path": "/work/app/src/auth.ts"}, "locations": [{"path": "/work/app/src/auth.ts", "line": 1}]}),
		);
		read["_meta"]["claudeCode"]["parentToolUseId"] = parent["parentToolUseId"].clone();
		apply(&mut t, read, 1_200);
		let mut grep =
			claude("toolu_09D", "Grep", json!({"kind": "search", "rawInput": {"pattern": "refresh"}}));
		grep["_meta"]["claudeCode"]["parentToolUseId"] = parent["parentToolUseId"].clone();
		apply(&mut t, grep, 1_300);
		apply(
			&mut t,
			json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "The refresh path drops the lock"}, "_meta": {"claudeCode": {"parentToolUseId": "toolu_09A"}}}),
			1_400,
		);
		let rev = t.items()[1].rev;
		apply(
			&mut t,
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "toolu_09C", "status": "completed", "_meta": {"claudeCode": {"toolName": "Read"}}}),
			1_500,
		);
		assert!(t.items()[1].rev > rev, "a child's change rebuilds the parent's entry");

		let turn = turn(&t, 1);
		assert!(
			matches!(&turn.blocks[..], [Block::Tool(tool)] if tool.id == "toolu_09A"),
			"children aren't blocks and the subagent's text isn't the turn's: {:?}",
			turn.blocks
		);
		let agent = t.tool("toolu_09A").expect("the agent call");
		assert_eq!(agent.children, ["toolu_09C", "toolu_09D"]);
		assert_eq!(agent.said, "The refresh path drops the lock");
		let child = t.tool("toolu_09C").expect("the child call");
		assert_eq!((child.name.as_str(), child.parent.as_deref()), ("read", Some("toolu_09A")));
		assert_eq!(child.status, ToolStatus::Done);
		assert_eq!(t.tool("toolu_09D").map(|c| c.name.as_str()), Some("grep"));

		let lookup = |_: &str| None;
		let cx = Context {
			cwd:      Path::new("/work/app"),
			now:      2_000,
			terminal: &lookup,
			name:     "Claude Code",
			version:  "",
			logo:     None,
			fork:     true,
		};
		let nodes = Main::new().nodes(&t, &cx);
		let keys = nodes[1]
			.child_nodes()
			.iter()
			.filter(|n| n.kind() == "tool")
			.map(|n| n.props()["key"].clone())
			.collect::<Vec<_>>();
		assert_eq!(keys, [json!("tool:toolu_09A")]);
	}

	#[test]
	fn a_codex_collab_threads_updates_land_under_its_call() {
		let mut t = Transcript::new();
		t.submit("audit", 0, 1_000);
		apply(
			&mut t,
			json!({"sessionUpdate":"tool_call","toolCallId":"item_0009","kind":"other","title":"spawnAgent","status":"in_progress","rawInput":{"prompt":"Audit the parser","senderThreadId":"thr_01","receiverThreadIds":["thr_02"],"agentsStates":{"thr_02":{"status":"pendingInit"}},"model":"gpt-5","reasoningEffort":"medium","status":"inProgress"}}),
			1_100,
		);
		let update =
			|v: Value| serde_json::from_value::<acp::SessionUpdate>(v).expect("valid update");
		let child = json!({"sessionUpdate":"tool_call","toolCallId":"item_c1","kind":"read","title":"Read file 'parser.rs'","status":"in_progress","locations":[{"path":"parser.rs"}]});
		assert!(t.apply_thread("thr_02", update(child.clone()), 1_200, &mut |_, _| None));
		let said = json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Parser looks fine."}});
		assert!(t.apply_thread("thr_02", update(said), 1_300, &mut |_, _| None));
		assert!(!t.apply_thread("thr_99", update(child), 1_400, &mut |_, _| None));
		let collab = t.tool("item_0009").expect("the collab call");
		assert_eq!(collab.name, "task");
		assert_eq!(collab.children, ["item_c1"]);
		assert_eq!(collab.said, "Parser looks fine.");
		assert_eq!(turn(&t, 1).blocks.len(), 1);
	}

	#[test]
	fn updates_patch_the_call_and_merge_its_meta() {
		let mut t = Transcript::new();
		t.submit("test", 0, 1_000);
		for (update, at) in [
			(
				json!({"sessionUpdate":"tool_call","toolCallId":"item_0001","name":"exec_command","kind":"execute","title":"npm test","status":"in_progress","content":[{"type":"terminal","terminalId":"item_0001"}],"rawInput":{"command":"npm test","cwd":"/work/repo"},"_meta":{"terminal_info":{"cwd":"/work/repo","terminal_id":"item_0001"}}}),
				1_100,
			),
			(
				json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0001","_meta":{"terminal_output":{"data":"> vitest\n","terminal_id":"item_0001"}}}),
				1_200,
			),
			(
				json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0001","_meta":{"terminal_output":{"data":"PASS\n","terminal_id":"item_0001"}}}),
				1_300,
			),
			(
				json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0001","name":"exec_command","status":"completed","_meta":{"terminal_exit":{"exit_code":0,"signal":null,"terminal_id":"item_0001"}}}),
				1_400,
			),
		] {
			apply(&mut t, update, at);
		}
		let tool = t.tool("item_0001").expect("the call");
		assert_eq!((tool.name.as_str(), tool.title.as_str()), ("bash", "npm test"));
		assert_eq!(tool.raw_input, Some(json!({"command": "npm test", "cwd": "/work/repo"})));
		assert_eq!(tool.content.len(), 1, "an update without content keeps it");
		assert_eq!((tool.status, tool.took), (ToolStatus::Done, Some(300)));
		let term = tool.term.as_ref().expect("terminal output");
		assert_eq!((term.output.as_str(), term.exit), ("> vitest\nPASS\n", Some(0)));
		assert!(tool.meta.get("terminal_output").is_none());
		assert!(tool.meta.contains_key("terminal_exit") && tool.meta.contains_key("terminal_info"));

		let path = "/work/app/src/a.ts";
		for (update, at) in [
			(
				claude(
					"toolu_03E",
					"Edit",
					json!({"kind": "edit", "rawInput": {"file_path": path, "old_string": "1", "new_string": "2"}}),
				),
				2_000,
			),
			(
				json!({"sessionUpdate":"tool_call_update","toolCallId":"toolu_03E","status":"completed","rawOutput":"updated","_meta":{"claudeCode":{"toolName":"Edit"}}}),
				2_100,
			),
			(
				json!({"sessionUpdate":"tool_call_update","toolCallId":"toolu_03E","_meta":{"claudeCode":{"toolName":"Edit","toolResponse":{"filePath":path,"structuredPatch":[]}}}}),
				2_200,
			),
			(
				json!({"sessionUpdate":"tool_call_update","toolCallId":"toolu_03E","_meta":{"claudeCode":{"toolName":"Edit"}}}),
				2_300,
			),
		] {
			apply(&mut t, update, at);
		}
		let edit = t.tool("toolu_03E").expect("the edit");
		assert_eq!(edit.raw_output, Some(json!("updated")));
		assert_eq!(edit.raw_input.as_ref().and_then(|i| i.get("file_path")), Some(&json!(path)));
		let claude = &edit.meta["claudeCode"];
		assert_eq!(claude["toolName"], "Edit");
		assert_eq!(claude["toolResponse"]["filePath"], path, "toolResponse outlives later updates");
	}

	#[test]
	fn notices_keep_their_order_and_map_severity_to_tone() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		let notice = |severity: &str, title: &str, description: Value| json!({"sessionUpdate": "notice", "severity": severity, "title": title, "description": description});
		apply(
			&mut t,
			notice(
				"warning",
				"Fast mode turned off",
				json!("Fast mode is not available for this model."),
			),
			1_100,
		);
		apply(&mut t, said("Carrying on."), 1_200);
		apply(
			&mut t,
			notice("info", "Model rerouted", json!("Switched from gpt-5 to gpt-5-mini (capacity).")),
			1_300,
		);
		apply(&mut t, notice("error", "Hook failed", Value::Null), 1_400);
		apply(&mut t, notice("critical", "Something new", json!("  ")), 1_500);
		let got: Vec<_> = turn(&t, 1)
			.blocks
			.iter()
			.map(|b| match b {
				Block::Notice(n) => (Some(n.tone), n.title.clone(), n.description.is_some()),
				Block::Text(text, _) => (None, text.clone(), false),
				other => panic!("{other:?}"),
			})
			.collect();
		assert_eq!(got, [
			(Some(Tone::Warning), "Fast mode turned off".to_owned(), true),
			(None, "Carrying on.".to_owned(), false),
			(Some(Tone::Info), "Model rerouted".to_owned(), true),
			(Some(Tone::Error), "Hook failed".to_owned(), false),
			(Some(Tone::Info), "Something new".to_owned(), false),
		]);
		let nodes = render(&t);
		let shown = with_role(&nodes[1], "omp.notice.agent");
		assert_eq!(shown.len(), 4);
		let warning = shown
			.iter()
			.find(|n| n.props()["tone"] == "warning")
			.expect("the warning");
		assert_eq!(warning.child_nodes().len(), 2, "head and description");
		// A warning's icon and title wear its tone; the description is muted
		// body text; an info notice stays quiet.
		let parts = |n: &Node<Msg>| {
			let head = &n.child_nodes()[0];
			let [icon, title] = head.child_nodes() else {
				panic!("the head is the icon and the title")
			};
			(icon.props().get("tone").cloned(), title.props()["spans"][0].get("s").cloned())
		};
		assert_eq!(parts(warning), (Some(json!("warning")), Some(json!("warning"))));
		let body = &warning.child_nodes()[1];
		assert_eq!((body.kind(), body.props()["tone"].clone()), ("md", json!("muted")));
		assert_eq!(body.props()["text"], "Fast mode is not available for this model.");
		let error = shown
			.iter()
			.find(|n| n.props()["tone"] == "error")
			.expect("the error");
		assert_eq!(parts(error), (Some(json!("error")), Some(json!("error"))));
		let info = shown
			.iter()
			.find(|n| n.props()["tone"] == "info")
			.expect("an info notice");
		assert_eq!(parts(info), (None, None));
	}

	#[test]
	fn compaction_updates_patch_one_block_and_turn_end_cancels_a_running_one() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		let update = |fields: Value| {
			let mut u = json!({"sessionUpdate": "compaction_update"});
			if let (Some(u), Value::Object(fields)) = (u.as_object_mut(), fields) {
				u.extend(fields);
			}
			u
		};
		let chunk = |id: &str, text: &str| json!({"sessionUpdate": "compaction_summary_chunk", "compactionId": id, "content": {"type": "text", "text": text}});
		let compaction = |t: &Transcript, id: &str| {
			let found: Vec<_> = t
				.items()
				.iter()
				.filter_map(|item| match &item.entry {
					Entry::Turn(turn) => Some(turn),
					_ => None,
				})
				.flat_map(|turn| &turn.blocks)
				.filter_map(|b| match b {
					Block::Compaction(c) if c.id == id => Some(c.clone()),
					_ => None,
				})
				.collect();
			assert_eq!(found.len(), 1, "one block per compaction");
			found.into_iter().next().expect("the compaction")
		};

		apply(&mut t, update(json!({"compactionId": "cmp_01", "status": "in_progress"})), 1_100);
		apply(&mut t, chunk("cmp_01", "Goal: finish "), 1_200);
		apply(&mut t, chunk("cmp_01", "the parser."), 1_300);
		let c = compaction(&t, "cmp_01");
		assert_eq!(
			(c.status, c.summary.as_str(), c.took),
			(CompactionStatus::Running, "Goal: finish the parser.", None)
		);
		apply(&mut t, update(json!({"compactionId": "cmp_01", "status": "completed"})), 1_600);
		let c = compaction(&t, "cmp_01");
		assert_eq!(
			(c.status, c.summary.as_str(), c.took),
			(CompactionStatus::Done, "Goal: finish the parser.", Some(500))
		);
		apply(
			&mut t,
			update(
				json!({"compactionId": "cmp_01", "status": "completed", "summary": [{"type": "text", "text": "Keep the v1 API."}]}),
			),
			1_700,
		);
		assert_eq!(compaction(&t, "cmp_01").summary, "Keep the v1 API.");
		apply(
			&mut t,
			update(json!({"compactionId": "cmp_01", "status": "other_thing", "summary": []})),
			1_800,
		);
		let c = compaction(&t, "cmp_01");
		assert_eq!(
			(c.status, c.summary.as_str()),
			(CompactionStatus::Done, ""),
			"[] clears, an unknown status keeps"
		);

		apply(
			&mut t,
			update(
				json!({"compactionId": "cmp_02", "status": "failed", "error": "context still too large"}),
			),
			1_900,
		);
		apply(&mut t, update(json!({"compactionId": "cmp_02", "status": "failed"})), 1_950);
		assert_eq!(compaction(&t, "cmp_02").error.as_deref(), Some("context still too large"));
		apply(
			&mut t,
			update(json!({"compactionId": "cmp_02", "status": "failed", "error": null})),
			1_960,
		);
		assert_eq!(compaction(&t, "cmp_02").error, None);

		apply(&mut t, update(json!({"compactionId": "cmp_03", "status": "in_progress"})), 2_000);
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 2_500);
		let c = compaction(&t, "cmp_03");
		assert_eq!((c.status, c.took), (CompactionStatus::Cancelled, Some(500)));
		assert_eq!(compaction(&t, "cmp_01").status, CompactionStatus::Done);

		// Done with a summary folds (collapsed by default), without one it
		// doesn't.
		apply(
			&mut t,
			update(
				json!({"compactionId": "cmp_01", "status": "completed", "summary": [{"type": "text", "text": "Keep the v1 API."}]}),
			),
			3_000,
		);
		let nodes = render(&t);
		let done = at(&nodes, "main.e1.cmp_01/compaction").expect("the compaction section");
		assert_eq!(done.props()["role"], "omp.compaction");
		assert_eq!(
			(done.props()["collapsible"].clone(), done.props()["collapsed"].clone()),
			(json!(true), json!(true))
		);
		assert_eq!(with_role(done, "omp.compaction.caption").len(), 1);
		let rev = t.items()[1].rev;
		t.toggle("cmp_01/compaction", false);
		assert!(t.items()[1].rev > rev, "the fold rebuilds the compaction's turn");
		assert_eq!(t.fold("cmp_01/compaction"), Some(false));
		let failed = at(&nodes, "main.e1.cmp_02/compaction").expect("the failed compaction");
		assert_eq!(failed.props()["tone"], "error");
		assert!(failed.props().get("collapsible").is_none());
	}

	/// A running compaction without a summary is a bare divider (no fold, no
	/// body); its streamed summary shows open under it; done, it folds.
	#[test]
	fn a_running_compaction_shows_its_summary_only_once_it_streams() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		apply(
			&mut t,
			json!({"sessionUpdate": "compaction_update", "compactionId": "cmp_s", "status": "in_progress"}),
			1_100,
		);
		let nodes = render(&t);
		let c = at(&nodes, "main.e1.cmp_s/compaction").expect("the compaction");
		assert!(c.props().get("collapsible").is_none() && c.props().get("collapsed").is_none());
		assert_eq!(c.child_nodes().len(), 1, "only the head");

		apply(
			&mut t,
			json!({"sessionUpdate": "compaction_summary_chunk", "compactionId": "cmp_s", "content": {"type": "text", "text": "Goal: ship."}}),
			1_200,
		);
		let nodes = render(&t);
		let c = at(&nodes, "main.e1.cmp_s/compaction").expect("the compaction");
		assert_eq!(
			(c.props()["collapsible"].clone(), c.props()["collapsed"].clone()),
			(json!(true), json!(false)),
			"open while it streams"
		);
		let summary = at(&nodes, "main.e1.cmp_s/compaction.summary").expect("the summary");
		assert_eq!(
			(summary.props()["text"].clone(), summary.props()["stream"].clone()),
			(json!("Goal: ship."), json!(true))
		);

		apply(
			&mut t,
			json!({"sessionUpdate": "compaction_update", "compactionId": "cmp_s", "status": "completed"}),
			1_300,
		);
		let nodes = render(&t);
		let c = at(&nodes, "main.e1.cmp_s/compaction").expect("the compaction");
		assert_eq!(c.props()["collapsed"], true, "done folds");
		let summary = at(&nodes, "main.e1.cmp_s/compaction.summary").expect("the summary");
		assert!(summary.props().get("stream").is_none());
	}

	#[test]
	fn a_steer_splits_the_live_turn_and_earlier_calls_still_update() {
		let mut t = Transcript::new();
		t.submit("fix the build", 0, 1_000);
		apply(&mut t, said("Looking."), 1_100);
		let bash = |id: &str, command: &str| {
			claude(id, "Bash", json!({"kind": "execute", "rawInput": {"command": command}}))
		};
		apply(&mut t, bash("toolu_A", "cargo build"), 1_200);
		apply(&mut t, bash("toolu_B", "cargo test"), 1_250);
		t.steer("use the staging database instead", 0, 1_300);
		apply(&mut t, said("Switching."), 1_400);
		apply(
			&mut t,
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "toolu_A", "status": "completed"}),
			1_500,
		);
		t.end_turn(
			End::Response(json!({"stopReason": "end_turn", "usage": {"inputTokens": 10, "outputTokens": 5, "totalTokens": 15}})),
			2_000,
		);

		assert_eq!(t.user_text(2), Some("use the staging database instead"));
		let first = turn(&t, 1);
		assert_eq!((first.status, first.usage), (TurnStatus::Done, None));
		let [Block::Text(text, _), Block::Tool(a), Block::Tool(b)] = &first.blocks[..] else {
			panic!("{:?}", first.blocks)
		};
		assert_eq!(text, "Looking.");
		assert_eq!(
			(a.status, a.took),
			(ToolStatus::Done, Some(300)),
			"the early call took its update"
		);
		assert_eq!(b.status, ToolStatus::Error, "turn end settles the early segment too");
		let last = turn(&t, 3);
		assert!(matches!(&last.blocks[..], [Block::Text(text, _)] if text == "Switching."));
		assert_eq!((last.took, last.usage.map(|u| u.total)), (Some(1_000), Some(15)));
		assert!(t.get(4).is_none());

		let nodes = render(&t);
		let footers: usize = nodes
			.iter()
			.map(|n| with_role(n, "omp.turn.usage").len())
			.sum();
		assert_eq!(footers, 1);
		assert_eq!(with_role(&nodes[3], "omp.turn.usage").len(), 1);
	}

	#[test]
	fn a_steer_before_any_output_or_without_a_turn_is_only_a_user_card() {
		let mut t = Transcript::new();
		t.steer("hello", 0, 500);
		assert_eq!(t.user_text(0), Some("hello"));
		assert!(t.get(1).is_none());

		t.submit("go", 0, 1_000);
		t.steer("and quickly", 0, 1_050);
		assert_eq!((t.user_text(1), t.user_text(2)), (Some("go"), Some("and quickly")));
		apply(&mut t, said("On it."), 1_100);
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 1_200);
		let turn = turn(&t, 3);
		assert_eq!((turn.status, turn.took), (TurnStatus::Done, Some(200)));
		assert!(matches!(&turn.blocks[..], [Block::Text(text, _)] if text == "On it."));
		assert!(t.get(4).is_none());
	}

	#[test]
	fn a_steer_keeps_its_images() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		apply(&mut t, said("On it."), 1_100);
		t.steer("", 2, 1_200);
		assert!(
			matches!(t.get(2), Some(Entry::User(user)) if user.text.is_empty() && user.images == 2),
			"{:?}",
			t.get(2)
		);
	}

	/// A refused prompt that was steered before any output: the prompt, the
	/// steer and the turn all go, so its resend shows once.
	#[test]
	fn retract_after_an_early_steer_takes_back_the_whole_submission() {
		let mut t = Transcript::new();
		t.submit("first", 0, 1_000);
		apply(
			&mut t,
			claude("toolu_old", "Bash", json!({"kind": "execute", "rawInput": {"command": "ls"}})),
			1_100,
		);
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 1_200);
		t.submit("A", 0, 2_000);
		t.steer("B", 0, 2_050);
		assert_eq!((t.user_text(2), t.user_text(3)), (Some("A"), Some("B")));
		t.retract();
		assert_eq!(t.items().len(), 2, "{:?}", t.items());
		assert_eq!(t.user_text(0), Some("first"));
		assert_eq!(t.tool("toolu_old").map(|tool| tool.id.as_str()), Some("toolu_old"));

		t.submit("A", 0, 3_000);
		apply(&mut t, said("Done."), 3_100);
		let prompts: Vec<_> = (0..t.items().len())
			.filter_map(|i| t.user_text(i))
			.collect();
		assert_eq!(prompts, ["first", "A"]);
		assert!(matches!(&turn(&t, 3).blocks[..], [Block::Text(text, _)] if text == "Done."));
	}

	/// A refused prompt whose turn split at a steer: its segments, calls,
	/// compactions and subagents go; what followed the turn stays, its
	/// indices moved.
	#[test]
	fn retract_after_a_split_steer_keeps_indices_right() {
		let mut t = Transcript::new();
		t.submit("A", 0, 1_000);
		apply(
			&mut t,
			claude("toolu_A", "Bash", json!({"kind": "execute", "rawInput": {"command": "ls"}})),
			1_100,
		);
		t.subagent(None, spawned("sub1", "Helper", "Help", None), 1_150);
		t.steer("B", 0, 1_200);
		apply(
			&mut t,
			json!({"sessionUpdate": "compaction_update", "compactionId": "cmp_r", "status": "in_progress"}),
			1_300,
		);
		let notice = t.notice(Tone::Info, "Sign in to continue");
		assert_eq!(notice, 4);
		t.retract();
		assert_eq!(t.items().len(), 1);
		assert!(matches!(t.get(0), Some(Entry::Notice { .. })));
		assert!(t.tool("toolu_A").is_none() && t.tool("sub1").is_none());
		assert!(t.subagents().is_empty());
		assert!(!thread(&mut t, "sub1", said("late"), 1_400));

		t.submit("A", 0, 2_000);
		apply(
			&mut t,
			json!({"sessionUpdate": "compaction_update", "compactionId": "cmp_r", "status": "in_progress"}),
			2_100,
		);
		apply(
			&mut t,
			claude("toolu_A", "Bash", json!({"kind": "execute", "rawInput": {"command": "ls"}})),
			2_200,
		);
		let resent = turn(&t, 2);
		assert!(
			matches!(&resent.blocks[..], [Block::Compaction(c), Block::Tool(tool)] if c.id == "cmp_r" && tool.id == "toolu_A"),
			"{:?}",
			resent.blocks
		);
	}

	#[test]
	fn the_quota_feeds_the_usage_title() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		let count = |total: u64| json!({"totalTokens": total, "inputTokens": 1200, "cachedInputTokens": 8000, "cachedWriteTokens": 0, "outputTokens": 340, "reasoningOutputTokens": 0});
		t.end_turn(
			End::Response(json!({
				"stopReason": "end_turn",
				"usage": {"inputTokens": 1200, "outputTokens": 340, "cachedReadTokens": 8000, "cachedWriteTokens": 0, "totalTokens": 9540},
				"_meta": {"quota": {"token_count": count(9540), "model_usage": [
					{"model": "claude-sonnet-4-5", "token_count": count(9000)},
					{"model": "claude-haiku-4-5", "token_count": count(540)}
				]}}
			})),
			3_000,
		);
		let quota = turn(&t, 1).quota.as_ref().expect("the quota");
		assert_eq!((quota.cached, quota.models.len()), (8_000, 2));
		let nodes = render(&t);
		let footer = with_role(&nodes[1], "omp.turn.usage");
		assert_eq!(
			footer[0].props()["title"],
			"This turn: 2.0s · 9,540 tokens (1,200 in · 8,000 cached · 340 out)\nclaude-sonnet-4-5: \
			 9,000 tokens\nclaude-haiku-4-5: 540 tokens"
		);
	}

	#[test]
	fn a_rate_limit_stays_until_another_replaces_it() {
		let mut t = Transcript::new();
		let usage = |t: &mut Transcript, meta: Option<Value>| {
			let mut u = json!({"sessionUpdate": "usage_update", "used": 184000, "size": 200000});
			if let Some(meta) = meta {
				u["_meta"] = meta;
			}
			let u: acp::SessionUpdate = serde_json::from_value(u).expect("valid update");
			t.apply(u, 1_000, &mut |_, _| None)
		};
		let effect = usage(
			&mut t,
			Some(
				json!({"_claude/rateLimit": {"status": "allowed_warning", "rateLimitType": "five_hour", "utilization": 0.82, "resetsAt": 1767225600}, "_claude/model": "claude-sonnet-4-5"}),
			),
		);
		assert_eq!(effect, Effect::Usage);
		let limit = t.session.rate_limit.clone().expect("the limit");
		assert_eq!(limit.status, LimitStatus::Warning);
		assert_eq!(limit.window.as_deref(), Some("five_hour"));
		assert_eq!(limit.utilization, Some(0.82));
		assert_eq!(limit.resets_at, Some(1_767_225_600));
		usage(&mut t, None);
		usage(&mut t, Some(json!({"_claude/model": "claude-sonnet-4-5"})));
		assert_eq!(t.session.rate_limit.as_ref(), Some(&limit), "updates without one keep it");
		usage(&mut t, Some(json!({"_claude/rateLimit": {"status": "rejected"}})));
		assert_eq!(t.session.rate_limit.as_ref().map(|l| l.status), Some(LimitStatus::Rejected));
	}

	/// A Claude child's calls and text land once under
	/// its card, by its session, not by the `parentToolUseId` they carry.
	#[test]
	fn a_claude_subagent_owns_its_session() {
		let mut t = Transcript::new();
		t.submit("where is the parser?", 0, 1_000);
		apply(&mut t, said("I'll look into it."), 1_100);
		t.subagent(
			None,
			spawned(
				"a7f3c2",
				"Find parser",
				"Find the parser entry points",
				Some("Find the parser entry points"),
			),
			1_200,
		);
		assert_eq!(t.running_subagents(), 1);
		assert!(thread(
			&mut t,
			"a7f3c2",
			json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_02", "name": "Grep", "title": "grep parse", "kind": "search", "status": "pending",
				"rawInput": {"pattern": "parse"}, "content": [], "_meta": {"claudeCode": {"toolName": "Grep", "parentToolUseId": "toolu_01"}}}),
			1_300,
		));
		assert!(thread(
			&mut t,
			"a7f3c2",
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "toolu_02", "status": "completed", "rawOutput": "src/parser.rs:12: pub fn parse",
				"_meta": {"claudeCode": {"toolName": "Grep"}}}),
			1_400,
		));
		let mut chunk = said("Entry point is parse() in src/parser.rs:12.");
		chunk["_meta"] = json!({"claudeCode": {"parentToolUseId": "toolu_01"}});
		assert!(thread(&mut t, "a7f3c2", chunk, 1_500));
		t.subagent(None, state("a7f3c2", SubagentState::Completed), 2_200);
		assert!(
			thread(&mut t, "a7f3c2", said(" Late."), 2_300),
			"a settled child's update is claimed"
		);
		apply(&mut t, said("The parser is in src/parser.rs."), 2_400);
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 2_500);

		let blocks = &turn(&t, 1).blocks;
		let [Block::Text(..), Block::Tool(card), Block::Text(..)] = &blocks[..] else {
			panic!("{blocks:?}")
		};
		assert_eq!(
			(card.id.as_str(), card.name.as_str(), card.title.as_str()),
			("a7f3c2", "task", "Find parser")
		);
		assert_eq!((card.status, card.took), (ToolStatus::Done, Some(1_000)));
		assert_eq!(card.children, ["toolu_02"]);
		assert_eq!(
			card.said, "Entry point is parse() in src/parser.rs:12.",
			"the late chunk is dropped"
		);
		let child = t.tool("toolu_02").expect("the child call");
		assert_eq!((child.parent.as_deref(), child.status), (Some("a7f3c2"), ToolStatus::Done));
		assert_eq!(t.running_subagents(), 0);
		let rows = t.subagents();
		assert_eq!(rows.len(), 1);
		assert_eq!(
			(rows[0].id.as_str(), rows[0].name.as_str(), rows[0].task.as_str()),
			("a7f3c2", "Find parser", "Find the parser entry points")
		);
		assert_eq!(
			(rows[0].status, rows[0].tools, rows[0].depth, rows[0].took),
			(ToolStatus::Done, 1, 0, Some(1_000))
		);

		let nodes = render(&t);
		for (id, want) in [
			("a7f3c2", "main.e1.tool:a7f3c2"),
			("toolu_02", "main.e1.tool:a7f3c2.a7f3c2/agent.tool:toolu_02"),
		] {
			let node = tool_node(&t, id).expect("on screen");
			assert_eq!(node, want);
			assert_eq!(at(&nodes, &node).map(Node::kind), Some("tool"), "{node} is the card");
		}
	}

	/// A replayed spawn lands in the done turn, its
	/// assignment is the task.
	#[test]
	fn a_replayed_subagent_lands_in_the_done_turn() {
		let mut t = Transcript::new();
		let child = "sess-P:replay-subagent:toolu_01";
		apply(
			&mut t,
			json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "where is the parser?"}}),
			0,
		);
		apply(&mut t, said("I'll look into it."), 0);
		t.subagent(None, spawned(child, "Find parser", "Find the parser entry points", None), 0);
		thread(
			&mut t,
			child,
			json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_02", "title": "grep parse", "kind": "search", "status": "pending",
				"_meta": {"claudeCode": {"toolName": "Grep", "parentToolUseId": "toolu_01"}}}),
			0,
		);
		thread(
			&mut t,
			child,
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "toolu_02", "status": "completed"}),
			0,
		);
		t.subagent(None, state(child, SubagentState::Completed), 0);
		let turn = turn(&t, 1);
		assert_eq!(turn.status, TurnStatus::Done);
		assert!(matches!(&turn.blocks[..], [Block::Text(..), Block::Tool(card)] if card.id == child));
		let card = t.tool(child).expect("the card");
		assert_eq!(
			card.raw_input,
			Some(json!({"name": "Find parser", "prompt": "Find the parser entry points"}))
		);
		assert_eq!(card.children, ["toolu_02"]);
		assert!(t.get(2).is_none());
	}

	/// Codex's `wait` names the child's thread but the
	/// subagent keeps it; a re-spawn of the same id is a new card.
	#[test]
	fn a_codex_wait_never_takes_a_subagents_thread() {
		let mut t = Transcript::new();
		t.submit("audit", 0, 1_000);
		t.subagent(None, spawned("thr-C1", "Auditor", "Audit the parser", None), 1_100);
		let mut message = said("Reading parser.rs");
		message["messageId"] = json!("m1");
		assert!(thread(&mut t, "thr-C1", message, 1_200));
		let read = |id: &str| json!({"sessionUpdate": "tool_call", "toolCallId": id, "kind": "read", "title": "Read file 'src/parser.rs'", "status": "in_progress", "locations": [{"path": "src/parser.rs"}]});
		thread(&mut t, "thr-C1", read("item_c1"), 1_300);
		thread(
			&mut t,
			"thr-C1",
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "item_c1", "status": "completed"}),
			1_400,
		);
		apply(
			&mut t,
			json!({"sessionUpdate": "tool_call", "toolCallId": "call_w1", "title": "wait", "kind": "other", "status": "in_progress",
				"rawInput": {"senderThreadId": "thr-P", "receiverThreadIds": ["thr-C1"], "agentsStates": {"thr-C1": {"status": "running"}}}}),
			1_500,
		);
		thread(&mut t, "thr-C1", read("item_c2"), 1_600);
		t.subagent(None, state("thr-C1", SubagentState::Completed), 1_700);
		apply(
			&mut t,
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "call_w1", "status": "completed"}),
			1_800,
		);

		let card = t.tool("thr-C1").expect("the subagent card");
		assert_eq!(card.children, ["item_c1", "item_c2"]);
		assert_eq!(card.said, "Reading parser.rs");
		let wait = t.tool("call_w1").expect("the wait call");
		assert!(wait.children.is_empty() && wait.said.is_empty());
		let nodes = render(&t);
		let wait = at(&nodes, &tool_node(&t, "call_w1").expect("on screen")).expect("the wait card");
		assert_eq!(wait.child_nodes().len(), 1, "the wait card still shows its receiver");

		t.subagent(None, spawned("thr-C1:generation:2", "Auditor", "Audit the parser", None), 2_000);
		t.subagent(None, spawned("thr-C1", "Auditor", "Audit again", None), 2_100);
		t.subagent(None, spawned("thr-C1", "Auditor", "Audit again", None), 2_150);
		assert!(thread(&mut t, "thr-C1", read("item_c3"), 2_200));
		assert_eq!(t.tool("thr-C1#2").map(|c| c.children.clone()), Some(vec!["item_c3".to_owned()]));
		let ids: Vec<_> = t.subagents().into_iter().map(|row| row.id).collect();
		assert_eq!(
			ids,
			["thr-C1", "thr-C1:generation:2", "thr-C1#2"],
			"an announcement while running isn't a new card"
		);
		assert_eq!(t.running_subagents(), 2);
	}

	/// The roster is depth-first: a grandchild right after its owner, before
	/// the owner's later sibling; each row carries what it said.
	#[test]
	fn the_roster_lists_each_subagent_after_its_owner() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		t.subagent(None, spawned("a7f3c2", "Find parser", "Find it", None), 1_100);
		t.subagent(None, spawned("c4", "Write docs", "Write the docs", None), 1_150);
		t.subagent(Some("a7f3c2"), spawned("b9", "Check tests", "Check the tests", None), 1_200);
		assert!(thread(&mut t, "b9", said("Tests pass."), 1_300));
		let rows = t.subagents();
		let got: Vec<_> = rows
			.iter()
			.map(|r| (r.id.as_str(), r.depth, r.output.as_str()))
			.collect();
		assert_eq!(got, [("a7f3c2", 0, ""), ("b9", 1, "Tests pass."), ("c4", 0, "")]);
	}

	/// Revealing a grandchild's call opens every enclosing card and agent
	/// node, outermost first.
	#[test]
	fn reveal_folds_open_every_enclosing_card() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		t.subagent(None, spawned("a7f3c2", "Find parser", "Find it", None), 1_100);
		t.subagent(Some("a7f3c2"), spawned("b9", "Check tests", "Check the tests", None), 1_200);
		thread(
			&mut t,
			"b9",
			json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_g", "title": "ls", "kind": "execute", "status": "in_progress"}),
			1_300,
		);
		let keys = t.reveal_folds("b9");
		assert_eq!(keys, ["a7f3c2", "a7f3c2/agent", "b9", "b9/agent"]);
		assert_eq!(t.reveal_folds("toolu_g")[..4], keys[..]);
		assert!(t.reveal_folds("nope").is_empty());

		let nodes = render(&t);
		let card =
			at(&nodes, "main.e1.tool:a7f3c2.a7f3c2/agent.tool:b9").expect("the grandchild card");
		assert_eq!(card.props()["collapsed"], true, "folded by default");
		for key in &keys {
			t.toggle(key, false);
		}
		let nodes = render(&t);
		for id in [
			"main.e1.tool:a7f3c2",
			"main.e1.tool:a7f3c2.a7f3c2/agent",
			"main.e1.tool:a7f3c2.a7f3c2/agent.tool:b9",
			"main.e1.tool:a7f3c2.a7f3c2/agent.tool:b9.b9/agent",
		] {
			let node = at(&nodes, id).unwrap_or_else(|| panic!("{id} on screen"));
			assert_eq!(node.props()["collapsed"], false, "{id} is open");
		}
	}

	/// A grouped read reveals through its group's card (keyed by its first
	/// read).
	#[test]
	fn reveal_folds_of_a_grouped_read_name_the_group() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		let read = |id: &str, path: &str| {
			claude(
				id,
				"Read",
				json!({"kind": "read", "rawInput": {"file_path": path}, "locations": [{"path": path}]}),
			)
		};
		apply(&mut t, read("toolu_r1", "/work/app/a.rs"), 1_100);
		apply(&mut t, read("toolu_r2", "/work/app/b.rs"), 1_200);
		assert_eq!(t.reveal_folds("toolu_r2")[0], "toolu_r1");
		assert_eq!(tool_node(&t, "toolu_r2").as_deref(), Some("main.e1.tool:toolu_r1"));
	}

	/// A child's own subagent nests under the child's card; a disconnected
	/// child is done with a note.
	#[test]
	fn a_grandchild_nests_under_its_owner() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		t.subagent(None, spawned("a7f3c2", "Find parser", "Find it", None), 1_100);
		t.subagent(Some("a7f3c2"), spawned("b9", "Check tests", "Check the tests", None), 1_200);
		thread(
			&mut t,
			"b9",
			json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_g", "title": "ls", "kind": "execute", "status": "in_progress"}),
			1_300,
		);
		t.subagent(Some("a7f3c2"), state("b9", SubagentState::Disconnected), 1_400);

		assert_eq!(turn(&t, 1).blocks.len(), 1, "the grandchild isn't a block");
		let grandchild = t.tool("b9").expect("the grandchild card");
		assert_eq!(
			(grandchild.parent.as_deref(), grandchild.children.clone()),
			(Some("a7f3c2"), vec!["toolu_g".to_owned()])
		);
		assert_eq!((grandchild.status, grandchild.note), (ToolStatus::Done, Some("disconnected")));
		let rows = t.subagents();
		assert_eq!(rows.iter().map(|r| (r.depth, r.tools)).collect::<Vec<_>>(), [(0, 0), (1, 1)]);

		let nodes = render(&t);
		let id = tool_node(&t, "toolu_g").expect("on screen");
		assert_eq!(id, "main.e1.tool:a7f3c2.a7f3c2/agent.tool:b9.b9/agent.tool:toolu_g");
		assert!(at(&nodes, &id).is_some());
		let card =
			at(&nodes, "main.e1.tool:a7f3c2.a7f3c2/agent.tool:b9").expect("the grandchild card");
		assert_eq!(card.props()["note"], "disconnected");

		t.clear();
		assert!(t.subagents().is_empty());
		assert!(!thread(&mut t, "b9", said("gone"), 1_500));
	}

	/// Applies `update` at `now`, uploading images through `blob`.
	fn apply_blob(
		t: &mut Transcript,
		update: Value,
		now: u64,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) {
		let update: acp::SessionUpdate = serde_json::from_value(update).expect("valid update");
		t.apply(update, now, blob);
	}

	/// A chunk of `kind` (`agent_message_chunk`, …) with `text` and
	/// `messageId` `id`.
	fn chunk(kind: &str, text: &str, id: Option<&str>) -> Value {
		let mut chunk = json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}});
		if let Some(id) = id {
			chunk["messageId"] = json!(id);
		}
		chunk
	}

	/// Whether any node under `node` (itself included) has a prop mentioning
	/// `needle`.
	fn mentions(node: &Node<Msg>, needle: &str) -> bool {
		let mut stack = vec![node];
		while let Some(n) = stack.pop() {
			if serde_json::to_string(n.props()).is_ok_and(|props| props.contains(needle)) {
				return true;
			}
			stack.extend(n.child_nodes());
		}
		false
	}

	/// The direct child of `parent` keyed `key`.
	fn keyed<'a>(parent: &'a Node<Msg>, key: &str) -> Option<&'a Node<Msg>> {
		parent
			.child_nodes()
			.iter()
			.find(|n| n.props().get("key").and_then(Value::as_str) == Some(key))
	}

	/// The user entry at `index`.
	fn user(t: &Transcript, index: usize) -> &crate::model::User {
		match t.get(index) {
			Some(Entry::User(user)) => user,
			other => panic!("entry {index} isn't a user card: {other:?}"),
		}
	}

	#[test]
	fn costs_keep_their_currency() {
		use super::Cost;
		use crate::view::money;

		let cost = |amount: f64, currency: &str| Cost { amount, currency: currency.to_owned() };
		assert_eq!(money(&cost(0.42, "USD")), "$0.42");
		assert_eq!(money(&cost(0.42, "eur")), "€0.42");
		assert_eq!(money(&cost(1.5, "GBP")), "£1.50");
		assert_eq!(money(&cost(0.42, "CHF")), "0.42 CHF");

		let mut t = Transcript::new();
		let usage = |amount: f64| {
			json!({"sessionUpdate": "usage_update", "used": 1_000, "size": 200_000,
				"cost": {"amount": amount, "currency": "EUR"}})
		};
		apply(&mut t, usage(1.0), 900);
		t.submit("hi", 0, 1_000);
		apply(&mut t, usage(1.42), 1_100);
		let session = t.session.usage.as_ref().and_then(|u| u.cost.as_ref());
		assert_eq!(session, Some(&cost(1.42, "EUR")));
		let spent = turn(&t, 1).cost.as_ref().expect("the turn's cost");
		assert!((spent.amount - 0.42).abs() < 1e-9 && spent.currency == "EUR", "{spent:?}");
		t.end_turn(
			End::Response(json!({"stopReason": "end_turn",
				"usage": {"totalTokens": 10, "inputTokens": 6, "outputTokens": 4}})),
			2_000,
		);
		let nodes = render(&t);
		let footer = with_role(&nodes[1], "omp.turn.usage");
		let title = footer[0].props()["title"].as_str().expect("title");
		assert!(title.ends_with("· €0.42"), "{title}");
	}

	#[test]
	fn message_ids_start_new_blocks_and_cards() {
		let mut t = Transcript::new();
		t.submit("hi", 0, 1_000);
		for (kind, text, id, at) in [
			("agent_thought_chunk", "a", Some("t1"), 1_100),
			("agent_thought_chunk", "b", Some("t1"), 1_200),
			("agent_thought_chunk", "c", Some("t2"), 1_300),
			("agent_message_chunk", "Hel", Some("m1"), 1_400),
			("agent_message_chunk", "lo", Some("m1"), 1_500),
			("agent_message_chunk", "Bye", Some("m2"), 1_600),
			("agent_message_chunk", "!", None, 1_700),
		] {
			apply(&mut t, chunk(kind, text, id), at);
		}
		let blocks = &turn(&t, 1).blocks;
		let shape: Vec<(&str, &str)> = blocks
			.iter()
			.map(|b| match b {
				Block::Thinking(th) => ("thought", th.text.as_str()),
				Block::Text(text, _) => ("text", text.as_str()),
				other => panic!("{other:?}"),
			})
			.collect();
		assert_eq!(shape, [("thought", "ab"), ("thought", "c"), ("text", "Hello"), ("text", "Bye!")]);
		let Block::Thinking(first) = &blocks[0] else {
			unreachable!()
		};
		assert_eq!(first.took, Some(200), "a new thought ends the one before");

		// Replay: the same id is one card, another id another.
		let mut t = Transcript::new();
		for (text, id) in
			[("Hi ", Some("u1")), ("there", Some("u1")), ("Again", Some("u2")), (" more", None)]
		{
			apply(&mut t, chunk("user_message_chunk", text, id), 0);
		}
		assert_eq!(t.items().len(), 2);
		assert_eq!(user(&t, 0).text, "Hi there");
		assert_eq!(user(&t, 1).text, "Again more");
	}

	#[test]
	fn replayed_prompts_keep_images_and_resources() {
		let mut t = Transcript::new();
		let mut uploads = Vec::new();
		let mut blob = |bytes: Vec<u8>, mime: &str| {
			uploads.push((bytes, mime.to_owned()));
			Some(format!("blob{}", uploads.len()))
		};
		for content in [
			json!({"type": "text", "text": "Look at these"}),
			json!({"type": "image", "mimeType": "image/png", "data": "cG5n"}),
			json!({"type": "resource_link", "name": "main.rs", "uri": "file:///work/app/src/main.rs",
				"mimeType": "text/x-rust", "size": 2048}),
			json!({"type": "resource", "resource": {"uri": "file:///work/app/notes.md",
				"mimeType": "text/markdown", "text": "abc"}}),
			json!({"type": "resource", "resource": {"uri": "file:///work/app/spec.pdf",
				"mimeType": "application/pdf", "blob": "AAAA"}}),
		] {
			let update =
				json!({"sessionUpdate": "user_message_chunk", "messageId": "u1", "content": content});
			apply_blob(&mut t, update, 0, &mut blob);
		}
		assert_eq!(uploads, [(b"png".to_vec(), "image/png".to_owned())]);
		let card = user(&t, 0);
		assert_eq!(
			(card.text.as_str(), card.images, card.blobs.clone()),
			("Look at these", 1, vec!["blob1".to_owned()])
		);
		let chips: Vec<(&str, Option<&str>, Option<u64>)> = card
			.attachments
			.iter()
			.map(|a| (a.name.as_str(), a.mime.as_deref(), a.size))
			.collect();
		assert_eq!(chips, [
			("main.rs", Some("text/x-rust"), Some(2048)),
			("notes.md", Some("text/markdown"), Some(3)),
			("spec.pdf", Some("application/pdf"), Some(3)),
		]);
		let nodes = render(&t);
		let images = with_role(&nodes[0], "omp.user.image");
		assert_eq!(images.len(), 1);
		assert_eq!(images[0].props()["blob"], "blob1");
		assert_eq!(with_role(&nodes[0], "omp.attachment").len(), 3);
		assert!(at(&nodes, "main.e0.images").is_none(), "uploaded images aren't counted again");
	}

	#[test]
	fn blob_resources_are_chips_and_assistant_only_content_is_hidden() {
		let mut t = Transcript::new();
		t.submit("hi", 0, 1_000);
		let blob = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "resource",
			"resource": {"uri": "file:///tmp/out.zip", "mimeType": "application/zip", "blob": "AAAAAAAA"}}});
		apply(&mut t, blob, 1_100);
		let hidden = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text",
			"text": "<context>", "annotations": {"audience": ["assistant"]}}});
		apply(&mut t, hidden, 1_200);
		let shared = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text",
			"text": "Done", "annotations": {"audience": ["user", "assistant"]}}});
		apply(&mut t, shared, 1_300);
		let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run", "kind": "other",
			"status": "completed", "content": [
				{"type": "content", "content": {"type": "text", "text": "secret", "annotations": {"audience": ["assistant"]}}},
				{"type": "content", "content": {"type": "text", "text": "visible"}},
				{"type": "content", "content": {"type": "resource", "resource": {"uri": "file:///tmp/a.bin", "blob": "AAAA"}}}]});
		apply(&mut t, call, 1_400);

		let blocks = &turn(&t, 1).blocks;
		let Block::Attachment(zip) = &blocks[0] else {
			panic!("{:?}", blocks[0])
		};
		assert_eq!(
			(zip.name.as_str(), zip.mime.as_deref(), zip.size),
			("out.zip", Some("application/zip"), Some(6))
		);
		assert!(matches!(&blocks[1], Block::Text(text, _) if text == "Done"));
		assert_eq!(t.tool("c1").expect("the call").content.len(), 2);
		let nodes = render(&t);
		// The out.zip chip and the call's a.bin chip.
		assert_eq!(with_role(&nodes[1], "omp.attachment").len(), 2);
	}

	#[test]
	fn a_single_location_shows_and_links_its_line() {
		let mut t = Transcript::new();
		t.submit("look", 0, 1_000);
		for update in [
			json!({"sessionUpdate": "tool_call", "toolCallId": "r1", "kind": "read", "title": "Read file 'src/main.rs'",
				"status": "completed", "locations": [{"path": "/work/app/src/main.rs", "line": 42}]}),
			json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "and"}}),
			json!({"sessionUpdate": "tool_call", "toolCallId": "e1", "kind": "edit", "title": "Edit",
				"status": "completed", "locations": [{"path": "/work/app/src/lib.rs", "line": 7}]}),
			json!({"sessionUpdate": "tool_call", "toolCallId": "fuzzyFileSearch.s1", "kind": "search",
				"title": "Search for 'main'", "status": "completed", "rawInput": {"query": "main"},
				"locations": [{"path": "/work/app/src/main.rs", "line": 3}, {"path": "/work/app/src/bin/main.rs"}]}),
		] {
			apply(&mut t, update, 1_100);
		}
		let nodes = render(&t);
		let read = at(&nodes, "main.e1.tool:r1").expect("the read");
		assert_eq!(read.props()["target"], "src/main.rs:42");
		assert_eq!(read.props()["href"], "file:///work/app/src/main.rs#L42");
		let edit = at(&nodes, "main.e1.tool:e1").expect("the edit");
		assert_eq!(edit.props()["target"], "src/lib.rs:7");
		assert_eq!(edit.props()["href"], "file:///work/app/src/lib.rs#L7");
		let find = keyed(&nodes[1], "tool:fuzzyFileSearch.s1").expect("the find");
		let hits = with_role(find, "omp.tool.file");
		let hrefs: Vec<String> = hits
			.iter()
			.flat_map(|row| row.child_nodes())
			.flat_map(|n| {
				n.props()
					.get("spans")
					.and_then(Value::as_array)
					.cloned()
					.unwrap_or_default()
			})
			.filter_map(|span| span.get("href").and_then(Value::as_str).map(str::to_owned))
			.collect();
		assert!(hrefs.contains(&"file:///work/app/src/main.rs#L3".to_owned()), "{hrefs:?}");
		assert!(hrefs.contains(&"file:///work/app/src/bin/main.rs".to_owned()), "{hrefs:?}");
	}

	#[test]
	fn high_priority_plan_entries_are_marked() {
		let mut t = Transcript::new();
		t.submit("plan", 0, 1_000);
		apply(
			&mut t,
			json!({"sessionUpdate": "plan", "entries": [
				{"content": "Fix the crash", "status": "pending", "priority": "high"},
				{"content": "Tidy up", "status": "pending", "priority": "low"}]}),
			1_100,
		);
		let nodes = render(&t);
		let list = find(&nodes[1], "checklist").expect("the checklist");
		let items = list.props()["phases"][0]["items"]
			.as_array()
			.expect("items")
			.clone();
		assert!(items[0]["note"].to_string().contains("high priority"), "{items:?}");
		assert!(items[1].get("note").is_none(), "{items:?}");
	}

	#[test]
	fn cursor_todos_merge_by_id_and_replace_otherwise() {
		use stencil_acp::ext::cursor::UpdateTodos;

		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		let todos = |params: Value| UpdateTodos::parse(&params).expect("todos");
		t.todos(
			todos(json!({"toolCallId": "c1", "merge": false, "todos": [
				{"id": "1", "content": "Read", "status": "completed"},
				{"id": "2", "content": "Write", "status": "in_progress"}]})),
			1_100,
		);
		t.todos(
			todos(json!({"toolCallId": "c1", "merge": true, "todos": [
				{"id": "2", "content": "Write", "status": "completed"},
				{"id": "3", "content": "Ship", "status": "pending"}]})),
			1_200,
		);
		let list = |t: &Transcript| -> Vec<(String, String)> {
			t.tool("c1")
				.expect("the todo card")
				.raw_input
				.as_ref()
				.expect("input")["todos"]
				.as_array()
				.expect("todos")
				.iter()
				.map(|todo| {
					(
						todo["content"].as_str().unwrap_or("").to_owned(),
						todo["status"].as_str().unwrap_or("").to_owned(),
					)
				})
				.collect()
		};
		let expect = |items: &[(&str, &str)]| -> Vec<(String, String)> {
			items
				.iter()
				.map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
				.collect()
		};
		assert_eq!(
			list(&t),
			expect(&[("Read", "completed"), ("Write", "completed"), ("Ship", "pending")])
		);
		assert_eq!(turn(&t, 1).blocks.len(), 1, "one card for the call");
		let nodes = render(&t);
		let card = at(&nodes, "main.e1.tool:c1").expect("the todo card");
		assert_eq!(card.props()["role"], "omp.tool.todo");
		assert_eq!(card.props()["target"], "2/3");

		t.todos(
			todos(json!({"toolCallId": "c1", "merge": false, "todos": [
				{"id": "9", "content": "Start over", "status": "pending"}]})),
			1_300,
		);
		assert_eq!(list(&t), expect(&[("Start over", "pending")]));
	}

	#[test]
	fn a_cursor_task_is_an_agent_card() {
		use stencil_acp::ext::cursor::Task;

		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		let task = Task::parse(&json!({"toolCallId": "c2", "description": "Explore the repo",
			"prompt": "Find the parser", "subagentType": "explore", "model": "gpt-5", "durationMs": 4_200}))
		.expect("task");
		t.cursor_task(task, 5_200);
		let tool = t.tool("c2").expect("the task card");
		assert_eq!(
			(tool.name.as_str(), tool.status, tool.took),
			("task", ToolStatus::Done, Some(4_200))
		);
		let nodes = render(&t);
		let card = at(&nodes, "main.e1.tool:c2").expect("the card");
		assert_eq!(card.props()["role"], "omp.tool.task");
		assert_eq!(card.props()["target"], "Explore the repo");
		let agent = find(card, "agent").expect("the agent node");
		assert_eq!(agent.props()["model"], "gpt-5");
		assert_eq!(with_role(card, "omp.task.assignment").len(), 1);
	}

	#[test]
	fn a_generated_image_uploads_a_local_file_else_links_its_path() {
		use stencil_acp::ext::cursor::GenerateImage;

		let path = std::env::temp_dir().join(format!("acpchat-generated-{}.png", std::process::id()));
		std::fs::write(&path, b"png").expect("write the image");
		let mut t = Transcript::new();
		t.submit("draw", 0, 1_000);
		let image = |id: &str, file: &str| {
			GenerateImage::parse(&json!({"toolCallId": id, "description": "A cat", "filePath": file}))
				.expect("image")
		};
		let mut uploads = Vec::new();
		let mut blob = |bytes: Vec<u8>, mime: &str| {
			uploads.push((bytes, mime.to_owned()));
			Some("cat".to_owned())
		};
		t.generated_image(image("g1", path.to_str().expect("a UTF-8 path")), 1_100, &mut blob);
		t.generated_image(image("g2", "/nowhere/cat.png"), 1_200, &mut blob);
		std::fs::remove_file(&path).expect("remove the image");

		assert_eq!(uploads, [(b"png".to_vec(), "image/png".to_owned())]);
		assert_eq!(t.tool("g1").expect("g1").images, [(0, "cat".to_owned())]);
		assert!(t.tool("g2").expect("g2").images.is_empty());
		let nodes = render(&t);
		let shown = at(&nodes, "main.e1.tool:g1").expect("g1");
		assert_eq!(find(shown, "image").expect("the image").props()["blob"], "cat");
		assert_eq!(shown.props()["role"], "omp.tool.image", "the image icon");
		assert_eq!(shown.props()["title"], "Generate image");
		assert_eq!(shown.props()["target"], "A cat");
		let linked = at(&nodes, "main.e1.tool:g2").expect("g2");
		assert!(find(linked, "image").is_none());
		assert!(mentions(linked, "file:///nowhere/cat.png"));
	}

	#[test]
	fn a_live_image_read_shows_the_file_it_read() {
		// A 1×1 PNG on disk; the agent sends the model its own re-encoding.
		let png = stencil_encoding::base64::decode_forgiving(
			b"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
		)
		.expect("base64");
		let dir = std::env::temp_dir().join(format!("acpchat-read-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("create the dir");
		let (good, bad) = (dir.join("logo.png"), dir.join("broken.png"));
		std::fs::write(&good, &png).expect("write the image");
		std::fs::write(&bad, b"not a png").expect("write the broken image");
		let read = |id: &str, path: &Path| {
			serde_json::from_value::<acp::SessionUpdate>(json!({"sessionUpdate":"tool_call","toolCallId":id,
				"kind":"read","title":"Read","status":"completed","locations":[{"path":path}],
				"content":[{"type":"content","content":{"type":"image","data":"anBlZw==","mimeType":"image/jpeg"}}]}))
			.expect("valid update")
		};
		let mut uploads = Vec::new();
		let mut blob = |bytes: Vec<u8>, mime: &str| {
			uploads.push((bytes, mime.to_owned()));
			Some(format!("b{}", uploads.len()))
		};
		// A replay keeps the agent's copy: the file may have changed since.
		Transcript::new().apply(read("r0", &good), 500, &mut blob);
		let mut t = Transcript::new();
		t.submit("look", 0, 1_000);
		t.apply(read("r1", &good), 1_100, &mut blob);
		// A file Tern can't draw falls back to the agent's copy.
		t.apply(read("r2", &bad), 1_200, &mut blob);
		std::fs::remove_dir_all(&dir).expect("remove the dir");

		let copy = (b"jpeg".to_vec(), "image/jpeg".to_owned());
		assert_eq!(uploads, [copy.clone(), (png, "image/png".to_owned()), copy]);
		assert_eq!(t.tool("r1").expect("r1").images, [(0, "b2".to_owned())]);
		assert_eq!(t.tool("r2").expect("r2").images, [(0, "b3".to_owned())]);
	}

	#[test]
	fn a_cursor_plan_waits_for_its_outcome() {
		use stencil_acp::ext::cursor::{CreatePlan, PlanOutcome};

		let plan = CreatePlan::parse(&json!({"toolCallId": "p1", "name": "Refactor", "overview": "Split the parser",
			"plan": "## Steps\n1. Split", "todos": [{"id": "t1", "content": "Split", "status": "pending"}],
			"phases": [{"name": "Phase 1", "todos": [{"id": "t2", "content": "Test", "status": "pending"}]}]}))
		.expect("plan");
		let mut t = Transcript::new();
		t.submit("plan it", 0, 1_000);
		t.cursor_plan(&plan, 1_100);
		assert_eq!(t.tool("p1").expect("the plan").status, ToolStatus::Pending);
		let nodes = render(&t);
		let card = at(&nodes, "main.e1.tool:p1").expect("the plan card");
		assert_eq!(card.props()["role"], "omp.tool.plan_mode");
		assert_eq!(card.props()["target"], "Refactor");
		let list = find(card, "checklist").expect("the todos");
		assert_eq!(list.props()["phases"].as_array().map(Vec::len), Some(2));

		t.cursor_plan_outcome("p1", &PlanOutcome::Rejected(Some("Too big".to_owned())), 1_500);
		let tool = t.tool("p1").expect("the plan");
		assert_eq!((tool.status, tool.took), (ToolStatus::Done, Some(400)));
		let nodes = render(&t);
		let card = at(&nodes, "main.e1.tool:p1").expect("the plan card");
		assert_eq!(card.props()["badges"][0]["text"], "rejected");
		assert_eq!(with_role(card, "omp.tool.context").len(), 2, "the overview and the reason");

		let mut t = Transcript::new();
		t.cursor_plan(&plan, 1_100);
		t.cursor_plan_outcome("p1", &PlanOutcome::Cancelled, 1_200);
		assert_eq!(t.tool("p1").expect("the plan").status, ToolStatus::Cancelled);

		// Unnamed phases read `Phase N`.
		let plan = CreatePlan::parse(&json!({"toolCallId": "p2", "plan": "x",
			"phases": [{"name": "Build", "todos": []}, {"name": "", "todos": []}]}))
		.expect("plan");
		t.cursor_plan(&plan, 1_300);
		let input = t
			.tool("p2")
			.expect("the plan")
			.raw_input
			.clone()
			.expect("input");
		assert_eq!(input["phases"][0]["name"], "Build");
		assert_eq!(input["phases"][1]["name"], "Phase 2");
	}

	#[test]
	fn codex_errors_and_thread_states_notice_once() {
		let mut t = Transcript::new();
		let info =
			|codex: Value| json!({"sessionUpdate": "session_info_update", "_meta": {"codex": codex}});
		for codex in [
			json!({"error": {"message": "Overloaded", "willRetry": true}}),
			json!({"error": {"message": "Overloaded", "willRetry": true}}),
			json!({"error": {"message": "Overloaded", "willRetry": false}}),
			json!({"closed": true}),
			json!({"closed": true, "archived": true}),
			json!({"threadStatus": {"type": "idle"}}),
		] {
			apply(&mut t, info(codex), 1_000);
		}
		let notices: Vec<(Tone, &str)> = t
			.items()
			.iter()
			.filter_map(|item| match &item.entry {
				Entry::Notice { tone, text, .. } => Some((*tone, text.as_str())),
				_ => None,
			})
			.collect();
		assert_eq!(notices, [
			(Tone::Warning, "Retrying: Overloaded"),
			(Tone::Error, "Overloaded"),
			(Tone::Info, "This thread was closed"),
			(Tone::Info, "This thread was archived"),
		]);

		// In a live turn the notice goes in with its output.
		t.submit("again", 0, 2_000);
		apply(&mut t, info(json!({"error": {"message": "Rate limited", "willRetry": false}})), 2_100);
		let last = t.items().len() - 1;
		assert!(matches!(
			turn(&t, last).blocks.as_slice(),
			[Block::Notice(n)] if n.tone == Tone::Error && n.title == "Rate limited"
		));
	}

	#[test]
	fn agent_turns_open_without_a_prompt_and_end_before_one() {
		let mut t = Transcript::new();
		t.agent_turn("background_notification", 1_000);
		apply(&mut t, said("Build finished"), 1_100);
		assert_eq!(t.items().len(), 1, "no user card");
		let bg = turn(&t, 0);
		assert_eq!((bg.status, bg.source.as_deref()), (TurnStatus::Live, Some("Background")));
		assert!(matches!(bg.blocks.as_slice(), [Block::Text(text, _)] if text == "Build finished"));
		let nodes = render(&t);
		assert_eq!(with_role(&nodes[0], "omp.turn.source").len(), 1);
		t.end_agent_turn(1_500);
		assert_eq!((turn(&t, 0).status, turn(&t, 0).took), (TurnStatus::Done, Some(500)));

		// A prompt while an agent turn runs ends that turn first.
		t.agent_turn("goal", 2_000);
		assert_eq!(turn(&t, 1).source.as_deref(), Some("Goal"));
		t.submit("thanks", 0, 2_500);
		assert_eq!(turn(&t, 1).status, TurnStatus::Done);
		apply(&mut t, said("You're welcome"), 2_600);
		// The agent turn's end doesn't touch the prompt's turn.
		t.end_agent_turn(2_700);
		assert_eq!(turn(&t, 3).status, TurnStatus::Live);
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 3_000);
		let answer = turn(&t, 3);
		assert_eq!((answer.status, answer.source.as_deref()), (TurnStatus::Done, None));
		assert!(
			matches!(answer.blocks.as_slice(), [Block::Text(text, _)] if text == "You're welcome")
		);
	}

	#[test]
	fn fast_agent_parents_nest_and_status_lines_show() {
		let mut t = Transcript::new();
		t.submit("research", 0, 1_000);
		for update in [
			json!({"sessionUpdate": "tool_call", "toolCallId": "p", "title": "researcher", "kind": "other", "status": "in_progress"}),
			json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "fetch", "kind": "fetch", "status": "completed",
				"_meta": {"parentToolCallId": "p"}}),
			json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": ""},
				"_meta": {"openhands.dev/metrics": {"status_line": "12,345 in, 987 out, 3 tools (4.1%)"}}}),
		] {
			apply(&mut t, update, 1_100);
		}
		let live = turn(&t, 1);
		assert_eq!(live.blocks.len(), 1, "the child isn't a block");
		assert!(
			live.blocks.iter().all(|b| !matches!(b, Block::Text(..))),
			"the empty chunk adds no text"
		);
		assert_eq!(live.status_line.as_deref(), Some("12,345 in, 987 out, 3 tools (4.1%)"));
		let parent = t.tool("p").expect("the parent");
		assert_eq!(parent.children, ["c"]);
		assert_eq!(t.tool("c").expect("the child").parent.as_deref(), Some("p"));

		let nodes = render(&t);
		let id = tool_node(&t, "c").expect("on screen");
		assert_eq!(id, "main.e1.tool:p.tool:c");
		assert!(at(&nodes, &id).is_some());
		let status = with_role(&nodes[1], "omp.turn.status");
		assert_eq!(status.len(), 1);
	}

	/// The plan documents of turn `index`: (planId, body, removed).
	fn plan_docs(t: &Transcript, index: usize) -> Vec<(String, crate::model::PlanBody, bool)> {
		turn(t, index)
			.blocks
			.iter()
			.filter_map(|b| match b {
				Block::PlanDoc(doc) => Some((doc.id.clone(), doc.body.clone(), doc.removed)),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn plan_updates_keep_one_card_per_id_and_removal_hides_it() {
		use crate::model::PlanBody;

		let mut t = Transcript::new();
		t.submit("plan it", 0, 1_000);
		let items = |entries: Value| json!({"sessionUpdate": "plan_update", "plan": {"type": "items", "planId": "p1", "entries": entries}});
		let markdown = |text: &str| json!({"sessionUpdate": "plan_update", "plan": {"type": "markdown", "planId": "p2", "content": text}});
		apply(
			&mut t,
			items(json!([
				{"content": "Read", "priority": "high", "status": "completed"},
				{"content": "Write", "priority": "medium", "status": "in_progress"},
			])),
			1_100,
		);
		apply(&mut t, markdown("# Plan\n"), 1_200);
		apply(&mut t, markdown("# Plan\n- step 1"), 1_350);
		apply(
			&mut t,
			json!({"sessionUpdate": "plan", "entries": [{"content": "v1", "priority": "low", "status": "pending"}]}),
			1_400,
		);
		assert_eq!(t.working(), Some("Write"), "a plan_update checklist says what runs");
		apply(
			&mut t,
			items(json!([{"content": "Write", "priority": "medium", "status": "in_progress"}])),
			1_500,
		);
		let docs = plan_docs(&t, 1);
		assert_eq!(docs.len(), 2, "one card per planId, replaced in place: {docs:?}");
		assert!(
			matches!(&docs[0], (id, PlanBody::Items(entries), false) if id == "p1" && entries.len() == 1)
		);
		assert!(
			matches!(&docs[1], (id, PlanBody::Markdown(text), false) if id == "p2" && text == "# Plan\n- step 1")
		);
		assert!(
			turn(&t, 1)
				.blocks
				.iter()
				.any(|b| matches!(b, Block::Plan(e) if e.len() == 1)),
			"the v1 plan is its own checklist"
		);

		let nodes = render(&t);
		let card = at(&nodes, "main.e1.p2/plan").expect("the markdown plan");
		assert_eq!(card.props()["role"], "omp.tool.plan_mode");
		assert_eq!(card.props()["collapsed"], false, "open while the turn runs");
		assert!(find(card, "md").is_some());
		let list = at(&nodes, "main.e1.p1/plan").expect("the items plan");
		assert_eq!(list.props()["target"], "0/1");
		assert!(find(list, "checklist").is_some());

		apply(&mut t, json!({"sessionUpdate": "plan_removed", "planId": "p2"}), 1_600);
		assert!(plan_docs(&t, 1)[1].2, "removed");
		let nodes = render(&t);
		assert!(at(&nodes, "main.e1.p2/plan").is_none(), "a removed plan isn't drawn");
		apply(&mut t, json!({"sessionUpdate": "plan_removed", "planId": "nope"}), 1_650);

		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 2_000);
		let nodes = render(&t);
		let list = at(&nodes, "main.e1.p1/plan").expect("the items plan");
		assert_eq!(list.props()["collapsed"], true, "folded once the turn ended");
		t.toggle("p1/plan", false);
		assert_eq!(t.fold("p1/plan"), Some(false));
		let nodes = render(&t);
		let list = at(&nodes, "main.e1.p1/plan").expect("the items plan");
		assert_eq!(list.props()["collapsed"], false, "the user's fold wins");

		// A replayed plan lands in a done turn.
		let mut t = Transcript::new();
		apply(&mut t, markdown("# Replayed"), 0);
		assert_eq!(turn(&t, 0).status, TurnStatus::Done);
		assert_eq!(plan_docs(&t, 0).len(), 1);
	}

	#[test]
	fn a_file_plan_reads_a_local_file_else_links_its_uri() {
		use crate::model::PlanBody;

		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("plan doc.md");
		std::fs::write(&path, "# From file\n- one").unwrap();
		let uri = format!("file://{}", path.display()).replace(' ', "%20");
		let file = |uri: &str| json!({"sessionUpdate": "plan_update", "plan": {"type": "file", "planId": "f", "uri": uri}});
		let mut t = Transcript::new();
		t.submit("plan", 0, 1_000);
		apply(&mut t, file(&uri), 1_100);
		let docs = plan_docs(&t, 1);
		assert!(
			matches!(&docs[0].1, PlanBody::File { text: Some(text), .. } if text == "# From file\n- one"),
			"{docs:?}"
		);
		let nodes = render(&t);
		let card = at(&nodes, "main.e1.f/plan").expect("the file plan");
		assert!(
			card.props()["target"]
				.as_str()
				.is_some_and(|name| name.ends_with("doc.md"))
		);
		assert!(find(card, "md").is_some());

		std::fs::write(&path, "x".repeat(300 << 10)).unwrap();
		apply(&mut t, file(&uri), 1_200);
		assert!(
			matches!(&plan_docs(&t, 1)[0].1, PlanBody::File { text: Some(text), .. } if text.len() == 256 << 10),
			"read up to 256 KiB"
		);

		apply(&mut t, file("https://example.com/plan.md"), 1_300);
		let docs = plan_docs(&t, 1);
		assert_eq!(docs.len(), 1);
		assert!(
			matches!(&docs[0].1, PlanBody::File { text: None, uri } if uri == "https://example.com/plan.md")
		);
		let nodes = render(&t);
		let card = at(&nodes, "main.e1.f/plan").expect("the file plan");
		assert!(mentions(card, "https://example.com/plan.md"), "the URI is a link");
		assert!(find(card, "md").is_none());

		apply(&mut t, file("file:///no/such/plan.md"), 1_400);
		assert!(matches!(&plan_docs(&t, 1)[0].1, PlanBody::File { text: None, .. }));
	}

	/// A `subagent_update` of child `child` with `fields`.
	fn subagent_update(child: &str, fields: Value) -> Value {
		let mut update = json!({"sessionUpdate": "subagent_update", "sessionId": child});
		for (key, value) in fields.as_object().into_iter().flatten() {
			update[key] = value.clone();
		}
		update
	}

	#[test]
	fn subagent_updates_announce_patch_and_map_states() {
		let mut t = Transcript::new();
		t.submit("investigate", 0, 1_000);
		apply(
			&mut t,
			subagent_update(
				"C1",
				json!({"title": "Investigator", "description": "Find the bug", "capabilities": {"cancel": {}}, "state": {"state": "running"}}),
			),
			1_100,
		);
		let rows = t.subagents();
		assert_eq!(rows.len(), 1);
		let row = &rows[0];
		assert_eq!(
			(row.id.as_str(), row.session.as_str(), row.name.as_str(), row.task.as_str()),
			("C1", "C1", "Investigator", "Find the bug")
		);
		assert_eq!((row.status, row.cancellable), (ToolStatus::Running, true));
		let card = t.tool("C1").expect("the card");
		assert_eq!(card.name, "task");
		assert_eq!(card.raw_input, Some(json!({"name": "Investigator", "prompt": "Find the bug"})));
		assert!(thread(&mut t, "C1", said("Looking."), 1_200));
		assert_eq!(t.tool("C1").expect("the card").said, "Looking.");

		apply(&mut t, subagent_update("C1", json!({"state": {"state": "requires_action"}})), 1_300);
		let card = t.tool("C1").expect("the card");
		assert_eq!((card.status, card.note), (ToolStatus::Running, Some("needs input")));

		// Omitted keeps, null clears.
		apply(&mut t, subagent_update("C1", json!({"title": null, "capabilities": null})), 1_400);
		let row = &t.subagents()[0];
		assert_eq!(
			(row.name.as_str(), row.task.as_str(), row.cancellable),
			("", "Find the bug", false)
		);
		let card = t.tool("C1").expect("the card");
		assert_eq!(card.raw_input, Some(json!({"prompt": "Find the bug"})));
		assert_eq!(card.title, "");

		apply(
			&mut t,
			subagent_update("C1", json!({"state": {"state": "idle", "stopReason": "end_turn"}})),
			2_000,
		);
		let card = t.tool("C1").expect("the card");
		assert_eq!((card.status, card.note, card.took), (ToolStatus::Done, None, Some(900)));
		assert_eq!(t.running_subagents(), 0);
		assert!(thread(&mut t, "C1", said(" More."), 2_100), "an idle child stays open");
		assert_eq!(t.tool("C1").expect("the card").said, "Looking. More.");

		for (state, now, status) in [
			(json!({"state": "running"}), 2_200, ToolStatus::Running),
			(json!({"state": "unknown"}), 2_300, ToolStatus::Running),
			(json!({"state": "_custom"}), 2_350, ToolStatus::Running),
			(Value::Null, 2_400, ToolStatus::Running),
			(json!({"state": "idle", "stopReason": "cancelled"}), 2_500, ToolStatus::Cancelled),
			(json!({"state": "idle", "stopReason": "refusal"}), 2_600, ToolStatus::Error),
			(
				json!({"state": "idle", "stopReason": "error",
					"error": {"code": -32603, "message": "Internal error"}}),
				2_650,
				ToolStatus::Error,
			),
			(json!({"state": "idle"}), 2_700, ToolStatus::Done),
		] {
			apply(&mut t, subagent_update("C1", json!({ "state": state })), now);
			assert_eq!(t.tool("C1").expect("the card").status, status, "{now}");
		}
		apply(&mut t, subagent_update("C1", json!({"state": {"state": "running"}})), 2_800);
		assert_eq!(t.tool("C1").expect("the card").took, None, "running again");
		assert_eq!(t.subagents().len(), 1, "every update patches the one card");
	}

	#[test]
	fn a_child_announced_by_both_paths_is_one_card() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		t.subagent(None, spawned("C1", "Helper", "Help", Some("Help with the parser")), 1_100);
		apply(&mut t, subagent_update("C1", json!({"title": "Parser helper"})), 1_150);
		apply(&mut t, subagent_update("C2", json!({"title": "Second"})), 1_200);
		t.subagent(None, spawned("C2", "Second", "", None), 1_250);
		let rows = t.subagents();
		let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
		assert_eq!(names, ["Parser helper", "Second"]);
		assert_eq!(
			t.tool("C1").expect("the card").raw_input,
			Some(json!({"name": "Parser helper", "prompt": "Help with the parser"})),
			"an omitted description keeps the private prompt"
		);

		// The private path settles it; the schema's `running` takes it back.
		t.subagent(None, state("C1", SubagentState::Completed), 1_300);
		assert!(thread(&mut t, "C1", said("late"), 1_350));
		assert_eq!(t.tool("C1").expect("the card").said, "", "a settled child's updates drop");
		apply(&mut t, subagent_update("C1", json!({"state": {"state": "running"}})), 1_400);
		assert!(thread(&mut t, "C1", said("again"), 1_450));
		assert_eq!(t.tool("C1").expect("the card").said, "again");
		assert_eq!(t.subagents().len(), 2);

		// A grandchild announced on its owner's session nests under it.
		assert!(thread(&mut t, "C1", subagent_update("G1", json!({"title": "Grandchild"})), 1_500));
		let rows = t.subagents();
		assert_eq!(rows.len(), 3);
		assert_eq!((rows[1].session.as_str(), rows[1].depth), ("G1", 1));
		assert_eq!(t.tool("G1").expect("the grandchild").parent.as_deref(), Some("C1"));
	}

	#[test]
	fn session_messages_land_on_the_childs_card() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		apply(
			&mut t,
			subagent_update("C1", json!({"title": "Investigator", "description": "Look around"})),
			1_100,
		);
		let message = |id: &str, from: &str, to: &str, content: Value| {
			json!({"sessionUpdate": "session_message", "messageId": id, "senderSessionId": from,
				"recipientSessionId": to, "content": content})
		};
		let text = |text: &str| json!([{"type": "text", "text": text}]);
		let piece = |id: &str, text: &str| {
			json!({"sessionUpdate": "session_message_chunk", "messageId": id,
				"content": {"type": "text", "text": text}})
		};
		let prompt = |t: &Transcript| {
			t.tool("C1")
				.and_then(|c| c.raw_input.as_ref())
				.and_then(|i| i.get("prompt"))
				.and_then(Value::as_str)
				.map(str::to_owned)
		};
		let output = |t: &Transcript| t.tool("C1").expect("the card").said.clone();

		// Sent to the child: its prompt, which a later description doesn't
		// replace.
		apply(&mut t, message("m1", "P", "C1", text("Check parser.rs")), 1_200);
		assert_eq!(prompt(&t).as_deref(), Some("Check parser.rs"));
		apply(&mut t, subagent_update("C1", json!({"description": "Parser"})), 1_250);
		assert_eq!(prompt(&t).as_deref(), Some("Check parser.rs"));
		assert_eq!(t.subagents()[0].task, "Parser");

		// Sent by the child: what it said, streamed before and after the
		// upsert naming it (chunks name no participants), replaced, cleared.
		apply(&mut t, piece("m2", "Parser "), 1_300);
		assert_eq!(output(&t), "", "held until an upsert places it");
		apply(
			&mut t,
			json!({"sessionUpdate": "session_message", "messageId": "m2",
			"senderSessionId": "C1", "recipientSessionId": "P"}),
			1_305,
		);
		assert_eq!(output(&t), "Parser ");
		apply(&mut t, piece("m2", "is fine."), 1_310);
		assert_eq!(output(&t), "Parser is fine.");
		apply(&mut t, message("m2", "C1", "P", text("Parser is fine!")), 1_320);
		assert_eq!(output(&t), "Parser is fine!");
		apply(&mut t, message("m2", "C1", "P", Value::Null), 1_330);
		assert_eq!(output(&t), "");
		// An upsert without content keeps the text.
		apply(&mut t, json!({"sessionUpdate": "session_message", "messageId": "m1"}), 1_340);
		assert_eq!(prompt(&t).as_deref(), Some("Check parser.rs"));

		// On the child's own session, unnamed: received.
		assert!(thread(
			&mut t,
			"C1",
			json!({"sessionUpdate": "session_message", "messageId": "m3", "content": text("Also check the lexer")}),
			1_400
		));
		assert_eq!(prompt(&t).as_deref(), Some("Also check the lexer"));

		// What its own stream already said isn't repeated.
		assert!(thread(&mut t, "C1", said("Done here."), 1_500));
		apply(&mut t, message("m4", "C1", "P", text("Done here.")), 1_510);
		assert_eq!(output(&t), "Done here.");
		apply(&mut t, message("m5", "C1", "P", text("Summary.")), 1_520);
		assert_eq!(output(&t), "Done here.\n\nSummary.");

		// A message between unknown sessions is dropped, with what streamed
		// before its upsert.
		apply(&mut t, piece("m6", "not "), 1_590);
		apply(&mut t, message("m6", "X", "Y", text("not ours")), 1_600);
		assert_eq!(output(&t), "Done here.\n\nSummary.");
		assert!(t.unplaced.is_empty());
		assert_eq!(t.items().len(), 2, "no entry for it");
	}

	#[test]
	fn fork_points_name_the_last_message_with_its_fingerprint_and_occurrence() {
		use stencil_acp::ext::fingerprint;

		let mut t = Transcript::new();
		let read = |id: &str| json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "Read a.rs", "kind": "read", "status": "completed"});
		let done = json!({"stopReason": "end_turn"});
		// 1: one message.
		t.submit("a", 0, 1_000);
		apply(&mut t, chunk("agent_message_chunk", "Same answer", Some("msg_1")), 1_100);
		t.end_turn(End::Response(done.clone()), 1_200);
		// 3: the same text again, split by a call.
		t.submit("b", 0, 2_000);
		apply(&mut t, chunk("agent_thought_chunk", "hmm", Some("msg_2")), 2_050);
		apply(&mut t, chunk("agent_message_chunk", "Same ", Some("msg_2")), 2_100);
		apply(&mut t, read("r1"), 2_150);
		apply(&mut t, chunk("agent_message_chunk", "answer", Some("msg_2")), 2_200);
		t.end_turn(End::Response(done.clone()), 2_300);
		// 5: two messages; the last one forks.
		t.submit("c", 0, 3_000);
		apply(&mut t, chunk("agent_message_chunk", "Same answer", Some("msg_3")), 3_100);
		apply(&mut t, chunk("agent_message_chunk", "Same answer", Some("msg_4")), 3_200);
		t.end_turn(End::Response(done.clone()), 3_300);
		// 7: segments of one message.
		t.submit("d", 0, 4_000);
		apply(&mut t, chunk("agent_message_chunk", "Part one. ", Some("msg_5:segment:1")), 4_100);
		apply(&mut t, read("r2"), 4_150);
		apply(&mut t, chunk("agent_message_chunk", "Part two.", Some("msg_5:segment:2")), 4_200);
		t.end_turn(End::Response(done.clone()), 4_300);
		// 9: no ids.
		t.submit("e", 0, 5_000);
		apply(&mut t, chunk("agent_message_chunk", "Same answer", None), 5_100);
		t.end_turn(End::Response(done), 5_200);

		let point = |index: usize| t.fork_point(index).expect("a fork point");
		let same = Some(fingerprint("Same answer"));
		assert_eq!(point(1), ForkPoint {
			message_id:  "msg_1".into(),
			fingerprint: same.clone(),
			occurrence:  Some(1),
		});
		assert_eq!(point(3), ForkPoint {
			message_id:  "msg_2".into(),
			fingerprint: same.clone(),
			occurrence:  Some(2),
		});
		assert_eq!(point(5), ForkPoint {
			message_id:  "msg_4".into(),
			fingerprint: same,
			occurrence:  Some(4),
		});
		assert_eq!(point(7), ForkPoint {
			message_id:  "msg_5:segment:2".into(),
			fingerprint: Some(fingerprint("Part one. Part two.")),
			occurrence:  Some(1),
		});
		assert_eq!(t.fork_point(9), None, "no message id");
		assert_eq!(t.fork_point(0), None, "a user entry");

		let nodes = render(&t);
		let fork = |entry: usize| {
			with_role(&nodes[entry], "omp.btn")
				.iter()
				.any(|b| b.props()["key"] == "fork")
		};
		assert!(fork(1) && fork(3) && fork(5) && fork(7));
		assert!(!fork(9), "no message id, no button");
		t.submit("f", 0, 6_000);
		apply(&mut t, chunk("agent_message_chunk", "Streaming", Some("msg_6")), 6_100);
		let nodes = render(&t);
		assert!(with_role(&nodes[11], "omp.btn").is_empty(), "a live turn has no button yet");
	}

	#[test]
	fn a_steer_doesnt_split_a_message_for_its_fork_point() {
		use stencil_acp::ext::fingerprint;

		let mut t = Transcript::new();
		let done = json!({"stopReason": "end_turn"});
		t.submit("a", 0, 1_000);
		apply(&mut t, chunk("agent_message_chunk", "Same answer", Some("msg_0")), 1_050);
		t.end_turn(End::Response(done.clone()), 1_080);
		// 3: one message split by a steer (4 is the steer, 5 the segment).
		t.submit("b", 0, 1_100);
		apply(&mut t, chunk("agent_message_chunk", "Same ", Some("msg_1")), 1_150);
		t.steer("more", 0, 1_200);
		apply(&mut t, chunk("agent_message_chunk", "answer", Some("msg_1")), 1_250);
		t.end_turn(End::Response(done), 1_300);
		assert_eq!(
			t.fork_point(5),
			Some(ForkPoint {
				message_id:  "msg_1".into(),
				fingerprint: Some(fingerprint("Same answer")),
				occurrence:  Some(2),
			})
		);
	}

	#[test]
	fn a_subagent_outlives_its_parent_turn_until_its_own_state() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		t.subagent(None, spawned("c2", "Helper", "Help", None), 1_100);
		assert!(thread(
			&mut t,
			"c2",
			json!({"sessionUpdate": "tool_call", "toolCallId": "k1", "title": "grep", "kind": "search", "status": "pending"}),
			1_150,
		));
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 1_200);
		assert!(!t.tool("c2").expect("the card").status.settled(), "still running");
		assert!(!t.tool("k1").expect("its call").status.settled(), "its call too");
		assert_eq!(t.running_subagents(), 1);
		t.subagent(None, state("c2", SubagentState::Completed), 1_500);
		assert_eq!(t.tool("c2").expect("the card").status, ToolStatus::Done);
		assert_eq!(t.running_subagents(), 0);
	}

	#[test]
	fn the_agent_exiting_cancels_subagents_left_running_by_earlier_turns() {
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		t.subagent(None, spawned("c2", "Helper", "Help", None), 1_100);
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 1_200);
		t.submit("next", 0, 1_300);
		t.end_turn(End::Interrupted, 1_400);
		assert!(!t.tool("c2").expect("the card").status.settled(), "a turn ending spares it");
		t.agent_gone(1_500);
		assert_eq!(t.tool("c2").expect("the card").status, ToolStatus::Cancelled);
		assert_eq!(t.running_subagents(), 0);
	}
}
