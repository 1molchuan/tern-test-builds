//! Folds ACP session updates into the structured transcript (`model.rs`).
//!
//! One live turn at a time: [`Transcript::submit_user`] pushes the user's
//! prompt and opens it (ACP doesn't echo live prompts), [`Transcript::apply`]
//! lands each `session/update` in it, and [`Transcript::end_turn`] closes it
//! from the `session/prompt` answer. Updates arriving with no live turn (a
//! `session/load` replay, agent-initiated output) go into a turn created as
//! done.
//!
//! API, for the controller:
//! - entries: [`Transcript::push`], [`Transcript::update`] (mutate one in
//!   place), [`Transcript::clear`], and the shorthands [`Transcript::notice`],
//!   [`Transcript::error`]; read with [`Transcript::get`];
//! - turns: `submit_user(user)`, `apply(update, now, &mut blob) -> Effect`,
//!   `end_turn(End, now)`, `working()` (the live plan's `in_progress` entry);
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
//!   stays the turn's checklist, and so do Antigravity's `update_steps` calls
//!   (`ext::steps`; no card of their own);
//! - fork points: `fork_point(index)` names the turn's last assistant message
//!   (`messageId`, text fingerprint, occurrence) for `session/fork`;
//!   `cursor(cursor)` notes a position the agent announced for it;
//!   `rewind_point(index, …)` picks where to go on before a prompt;
//! - rewinds without a fork: `rewind_context(carry)` is what a new session's
//!   first prompt brings from the entries kept (`transcript/context.rs`), and
//!   `keep_files(sent)` the attachments it needs for that;
//! - steering: `steer_user(user)` splits the live turn at a user card; the part
//!   before stays a segment whose calls still update, `end_turn` settles every
//!   segment and the footer sits on the last; `retract` takes back the whole
//!   submission (its prompt, steers and segments);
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
//! - Claude's own messages ([`Transcript::claude`]) add to the cards of the
//!   usual updates, whichever comes first: what a subagent used
//!   ([`Transcript::subagent_spent`]), how a background command ended
//!   ([`TermBuf`](crate::model::TermBuf)), the context before and after a
//!   compaction, a retry it waits for, which to-dos wait for which
//!   ([`ext::BLOCKED_BY`]), a live prompt's message id;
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
	path::{Path, PathBuf},
	time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stencil_acp::{
	acp,
	ext::{
		self, Anchor, Cut, Quota, RateLimit, Subagent, SubagentState, cursor,
		opencode::{self, Goal, GoalStatus},
	},
};
use stencil_filetype::FileType;
use stencil_image::Format;

use crate::{
	carry::{Said, Speaker},
	clips::Clips,
	composer,
	ledger::Record,
	model::{
		Aside, AsideState, Attachment, Block, CardAction, Compaction, CompactionStatus, Divider,
		Entry, Failure, Notice, PlanBody, PlanDoc, Retry, Thinking, Tokens, Tone, Tool, ToolStatus,
		Try, Turn, TurnStatus, User, assistant_only, meta_name, meta_parent, own_note,
	},
};

mod claude;
mod context;
mod plans;
mod receipts;
mod relays;
mod subagents;
mod workflow;
use context::Brought;
pub use context::Carry;
pub use subagents::{ChildPart, Log, NEEDS_INPUT, Observed, Spent, short_id, thread_status};
#[cfg(test)]
mod tests;
mod tools;

/// About how many bytes of text a token is: 4 letters, or a CJK character.
const TOKEN_BYTES: f64 = 4.0;

/// How many cards draw around a call at most. Agents nest calls as deep as
/// they like; calls past this list side by side in the innermost card, so
/// drawing them stays within the stack and the surface's depth limit.
pub const MAX_NESTING: usize = 16;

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
		.map_or_default(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cost {
	/// The amount.
	pub amount:   f64,
	/// Its ISO 4217 currency code (`USD`, `EUR`).
	pub currency: String,
}

/// The session's context window (`usage_update`).
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
	/// Tokens in context.
	pub used: u64,
	/// The context window.
	pub size: u64,
}

/// Session-level state the updates carry.
#[derive(Clone, Debug, Default)]
pub struct Session {
	/// `available_commands_update`.
	pub commands: Vec<acp::AvailableCommand>,
	/// The current mode id (`current_mode_update`).
	pub mode:     Option<String>,
	/// `config_option_update` (the whole set).
	pub config:   Vec<acp::SessionConfigOption>,
	/// `usage_update`.
	pub usage:    Option<Usage>,
	/// The context was compacted since, and its size not told again.
	pub outdated: bool,
	/// A result can report the total before the first context reading.
	pub cost:     Option<Cost>,
	/// `session_info_update.title`.
	pub title:    Option<String>,
	/// What `OpenCode` keeps working towards by itself.
	pub goal:     Option<Goal>,
	/// Plan windows arrive one at a time, independently of context usage.
	pub limits:   Limits,
	/// When the agent compacts the context on its own, when known: by its
	/// rule and the user's settings for it, or as Claude says in a
	/// `usage_update` ([`ext::auto_compact`]) or its `/context` report.
	pub compacts: Option<Compacts>,
	/// The agent's `PromptResponse.usage` adds up over the session (Copilot)
	/// rather than being the prompt's own.
	pub adds_up:  bool,
	/// What it had added up to when the last turn ended.
	added:        Tokens,
	/// The model the context window was last reported for.
	windowed:     Option<String>,
}

/// How full the context gets before an agent compacts it on its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Compacts {
	/// This share of the window (0 to 1).
	At(f64),
	/// This share, or this many tokens when that is less.
	Limit(f64, u64),
	/// When only this many tokens are left.
	Buffer(u64),
}

impl Compacts {
	/// The share of a window of `size` tokens (0 to 1); `None` when it is
	/// never reached.
	pub fn share(self, size: u64) -> Option<f64> {
		let of = |tokens: u64| tokens as f64 / size.max(1) as f64;
		let share = match self {
			Self::At(share) => share,
			Self::Limit(share, tokens) => share.min(of(tokens)),
			Self::Buffer(tokens) => 1.0 - of(tokens),
		};
		(share > 0.0 && share < 1.0).then_some(share)
	}
}

/// What a session took so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
	/// The tokens its turns reported.
	pub tokens: Tokens,
	/// How long the agent worked (ms).
	pub worked: u64,
}

/// The account's usage limits the dock shows: the plan's 5-hour and weekly
/// windows, and one other limit close to its cap.
#[derive(Clone, Debug, Default)]
pub struct Limits {
	pub five_hour: Option<RateLimit>,
	pub seven_day: Option<RateLimit>,
	/// The other limit near or at its cap, e.g. a model-specific cap.
	pub other:     Option<RateLimit>,
}

impl Session {
	/// The tokens of the turn `response` ends: its own, or what they added to
	/// the session's.
	fn turn_tokens(&mut self, response: &Value, quota: Option<&Quota>) -> Option<Tokens> {
		let told = tokens(response.get("usage")).or_else(|| quota.and_then(quota_tokens))?;
		if !self.adds_up {
			return Some(told);
		}
		// Less than before: the agent started counting again.
		let before = if told.total < self.added.total {
			Tokens::default()
		} else {
			self.added
		};
		self.added = told;
		Some(told.with(before, u64::saturating_sub)).filter(|turn| turn.total > 0)
	}
}

impl Limits {
	/// A legacy `_claude/rateLimit` event. An update without a utilization
	/// keeps the shown one while the window hasn't reset.
	fn update(&mut self, mut limit: RateLimit) {
		let slot = match limit.window.as_deref() {
			Some("five_hour") => &mut self.five_hour,
			Some("seven_day") => &mut self.seven_day,
			_ => &mut self.other,
		};
		if limit.utilization.is_none()
			&& limit.resets_at.is_some()
			&& let Some(old) = slot
			&& old.window == limit.window
			&& old.resets_at == limit.resets_at
		{
			limit.utilization = old.utilization;
		}
		*slot = Some(limit);
	}

	/// Limits from the agent's quota snapshot (`quota/status`,
	/// `quota/status_update`).
	///
	/// The plan's 5-hour and weekly windows come from the `plan` pool
	/// (Claude's; Codex calls it `codex`), else
	/// the pool with a `PT5H` meter, in display order: the plan lists only
	/// the windows it has readings for, so after its 5-hour window resets it
	/// can hold its week alone. A `P7D` meter of another pool is a model's
	/// weekly limit, never the plan's week. The other limit is the first
	/// remaining meter [`near_limit`]; a balance is none: most Codex accounts
	/// have no credits at all.
	pub fn from_quota(status: &ext::QuotaStatus) -> Self {
		let mut limits = Self::default();
		let plan = status
			.pools
			.iter()
			.position(|pool| matches!(pool.id.as_deref(), Some("plan" | "codex")))
			.or_else(|| {
				status.pools.iter().position(|pool| {
					pool
						.meters
						.iter()
						.any(|m| m.window.as_deref() == Some("PT5H"))
				})
			});
		for (index, pool) in status.pools.iter().enumerate() {
			let plan = plan == Some(index);
			for meter in &pool.meters {
				let limit = quota_limit(pool, meter);
				if plan && meter.window.as_deref() == Some("PT5H") && limits.five_hour.is_none() {
					limits.five_hour = Some(limit);
				} else if plan && meter.window.as_deref() == Some("P7D") && limits.seven_day.is_none() {
					limits.seven_day = Some(limit);
				} else if limits.other.is_none() && !meter.is_balance() && near_limit(&limit) {
					limits.other = Some(limit);
				}
			}
		}
		limits
	}
}

/// A quota meter as a rate limit. A meter without a status is under its
/// limit; it is named after its pool (`Opus weekly`), else its own label.
fn quota_limit(pool: &ext::QuotaPool, meter: &ext::QuotaMeter) -> RateLimit {
	RateLimit {
		status:      meter.status.unwrap_or(ext::LimitStatus::Allowed),
		window:      pool.label.clone().or_else(|| meter.label.clone()),
		utilization: meter.used_percent.map(|percent| percent / 100.0),
		resets_at:   meter.resets_at,
	}
}

/// Whether `limit` is worth a warning: near its cap (`allowed_warning`, or
/// at least 80% used) or over it.
pub fn near_limit(limit: &RateLimit) -> bool {
	limit.status != ext::LimitStatus::Allowed || limit.utilization.is_some_and(|u| u >= 0.8)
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

/// A native subagent's synthetic call or an observed Antigravity launch.
#[derive(Debug)]
struct Agent {
	/// The child's transcript, in presentation order.
	log:         Log,
	/// Disambiguates missing, reserved or repeated names in the switcher.
	alias:       Option<String>,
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
	/// The user put it away once it had finished: the tray and the roster
	/// leave it out.
	dismissed:   bool,
	/// What it used, as far as the agent said outside its card's result.
	spent:       Spent,
	/// Why it failed, when the agent said.
	why:         Option<String>,
	/// The user looked at it since it finished.
	seen:        bool,
	/// Known only by its thread, from an older Codex's collab calls
	/// ([`Transcript::claim_threads`]): nothing announces how it ends but
	/// those calls.
	thread:      bool,
	/// Its state is `unknown`: it may run on, but the agent can't see it any
	/// more, nor will it hear from it.
	lost:        bool,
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

/// Where a copy of the session cut after a turn ends
/// (`Transcript::fork_point`): the fields of
/// `session/fork._meta.jetbrains.air.fork`.
///
/// Claude resolves `message_id` against its assistant message ids
/// (`msg_…`, the `messageId` its chunks carry), falling back to the
/// fingerprint of the message group's text and its occurrence; Codex resolves
/// it against the item ids of its turns (its agent message chunks carry the
/// item id) and forks after the turn holding it, falling back to the
/// fingerprint of an agent message's text. Antigravity resolves only the id
/// (`step-<n>`) and forks after the turn holding it. All read the same id: the
/// `messageId` of the turn's last text block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkPoint {
	/// The assistant message's `messageId`.
	pub message_id:  String,
	/// `sha256:<hex>` of the message's full text.
	pub fingerprint: Option<String>,
	/// Which message with that text it is, counting from the transcript's
	/// start (1-based).
	pub occurrence:  Option<u32>,
}

/// Where a copy of the session ends that keeps only what came before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fork {
	/// At the cursor with this id, which the agent announced there.
	Cursor(String),
	/// After this answer, or the turn holding it ([`Cut`]).
	Answer(ForkPoint),
	/// After the turn that the user message with this id started.
	Prompt(String),
}

/// Where keeping only the transcript's first entries
/// (`Transcript::rewind_point`) takes the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rewind {
	/// Before the first prompt: a new session.
	Start,
	/// A fresh session with this many earlier entries as context.
	WithContext(usize),
	/// A copy of the session cut there.
	At(Fork),
}

/// How long after an agent-initiated turn ended its updates still join it.
const REJOIN: u64 = 60_000;

/// What the live turn does while nothing arrives ([`Transcript::pause`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pause {
	/// A call or a compaction runs, or a failed request goes again.
	Busy,
	/// The model has yet to say something.
	Thinking,
	/// It said something or was turned down: that may have been all.
	Ended,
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
	/// Interrupted to send a queued prompt: ends without an abort error,
	/// settling open tool calls as cancelled.
	Preempted(Option<Value>),
}

/// Per-conversation fold choices. A child view and the inline parent card
/// can show the same call without changing each other's folds.
#[derive(Debug, Default)]
pub struct Folds {
	overrides: HashMap<String, bool>,
	expanded:  bool,
	/// Tool calls open whole unless folded by hand (the user's preference).
	open:      bool,
}

impl Folds {
	/// The user's override, or the state set by Expand all.
	pub fn get(&self, key: &str) -> Option<bool> {
		self
			.overrides
			.get(key)
			.copied()
			.or_else(|| self.expanded.then_some(false))
	}

	/// Whether tool calls open whole unless folded by hand.
	pub const fn opens_tools(&self) -> bool {
		self.open
	}

	fn expand_all(&mut self) -> bool {
		self.expanded = !self.expanded;
		self.overrides.clear();
		self.expanded
	}
}

/// The ordered entries of one chat plus the reducer that grows them.
#[derive(Debug, Default)]
pub struct Transcript {
	/// The entries, in order.
	items:         Vec<Item>,
	/// The next id for an entry or a question recorded inside a turn.
	next:          u64,
	/// How often another conversation took this one's place.
	replaced:      u64,
	/// The prefix the first edited prompt must bring to a fresh session.
	rewind_prefix: usize,
	/// Where in it that starts: past what the session replayed itself when
	/// only the end came from elsewhere ([`Transcript::recall`]).
	context_start: usize,
	/// The records of conversations such prompts brought to this session, as
	/// its replay told: they are on no entry. Each with the index of the
	/// entry it came ahead of, in order.
	prior:         Vec<(usize, String)>,
	/// How many attachments of those records are still to be replayed, ahead
	/// of the prompt's own.
	brought:       usize,
	/// The open session's first entry. Those before it were kept from one it
	/// replaced: it doesn't hold their messages, and may use their ids again
	/// (Antigravity's count its steps).
	session_start: usize,
	/// The streaming turn's index.
	live:          Option<usize>,
	/// The live turn's earlier segments (entry indices, oldest first): each
	/// steer closes the live segment and opens the next after its user card.
	segments:      Vec<usize>,
	/// The live submission's user entry (its index): where it starts.
	submission:    Option<usize>,
	/// Where each tool call is.
	tools:         HashMap<String, Loc>,
	/// Running shell calls in display order. Never populated by history replay.
	jobs:          Vec<String>,
	/// The background commands that ended, until they are put away, and how
	/// long each ran (ms).
	ended_jobs:    Vec<(String, u64)>,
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
	/// Fold choices in the main conversation.
	pub folds:     Folds,
	/// The session's cost when the live turn started; `None` when the agent
	/// hasn't told what it cost before.
	cost_at_start: Option<f64>,
	/// The live turn is agent-initiated ([`Transcript::agent_turn`]).
	agent_live:    bool,
	/// The start of a user message the agent sent during the live turn, while
	/// it only repeats a prompt sent from here ([`Transcript::elsewhere`]).
	echo:          Option<User>,
	/// Which of Copilot's to-dos wait for which.
	todo_graph:    ext::copilot::TodoGraph,
	/// Where recordings are kept; without it they show as chips.
	clips:         Option<Clips>,
	/// The last Codex error notice (`_meta.codex.error`), to drop repeats.
	codex_error:   Option<String>,
	/// The [`Block::Retry`] of the live turn while the agent waits to send its
	/// request again: until the turn goes on or ends.
	retrying:      Option<Loc>,
	/// When the prompt, last tool result or user's answer went to the model.
	asked:         u64,
	/// What a Codex thread says it waits for.
	waits:         ext::CodexWait,
	/// The compaction whose size after the next usage tells.
	measuring:     Option<String>,
	/// The context before and after a compaction Claude has yet to announce.
	compacted:     Option<(Option<u64>, Option<u64>)>,
	/// What Claude's task tools said of its to-dos: its plan has only their
	/// texts.
	todos:         Vec<claude::Todo>,
	/// What subagents without a card yet used, by their session.
	spent_early:   HashMap<String, Spent>,
	/// A prompt Claude took in that has no card yet.
	taken:         Option<claude::Taken>,
	/// Codex said the thread closed (noticed once).
	codex_closed:  bool,
	/// Codex said the thread was archived (noticed once).
	codex_archive: bool,
	/// Session-level state the updates carry.
	pub session:   Session,
	/// The pictures this Antigravity subagent's calls looked at, by call, until
	/// its transcript opens ([`Transcript::show_pictures`]).
	pub pictures:  Vec<(String, PathBuf)>,
}

impl Transcript {
	/// An empty transcript.
	#[cfg(test)]
	pub fn new() -> Self {
		Self::default()
	}

	/// An empty transcript whose recordings are kept in `clips`.
	pub fn keeping(clips: Clips) -> Self {
		Self { clips: Some(clips), ..Self::default() }
	}

	/// The entries with their ids and revisions.
	pub fn items(&self) -> &[Item] {
		&self.items
	}

	/// Entry `index`.
	pub fn get(&self, index: usize) -> Option<&Entry> {
		self.items.get(index).map(|i| &i.entry)
	}

	/// The last ended turn that told its tokens: what the composer's rate
	/// comes from.
	pub fn last_measured(&self) -> Option<&Turn> {
		self.items.iter().rev().find_map(|item| match &item.entry {
			Entry::Turn(turn) if turn.took.is_some() && turn.usage.is_some() => Some(&**turn),
			_ => None,
		})
	}

	const fn next_id(&mut self) -> u64 {
		let id = self.next;
		self.next += 1;
		id
	}

	/// Appends an entry; returns its index.
	pub fn push(&mut self, entry: Entry) -> usize {
		let id = self.next_id();
		self.items.push(Item { id, rev: 0, entry });
		self.items.len() - 1
	}

	/// Whether neither the conversation has begun nor release notes show:
	/// Tern may still seat the composer in the middle of the pane, and the
	/// first such entry moves it down.
	pub fn opening(&self) -> bool {
		!self.items.iter().any(|item| {
			matches!(
				item.entry,
				Entry::User(_)
					| Entry::Turn(_)
					| Entry::Shell(_)
					| Entry::News(Some(_))
					| Entry::Aside(_)
			)
		})
	}

	/// Places `entry` after the welcome card (first without one), unless the
	/// conversation has begun (nothing in it may move) or release notes show
	/// already ([`Transcript::opening`]). Whether it did.
	pub fn introduce(&mut self, entry: Entry) -> bool {
		if !self.opening() {
			return false;
		}
		let index = self
			.items
			.iter()
			.position(|item| matches!(item.entry, Entry::Welcome))
			.map_or(0, |welcome| welcome + 1);
		self.insert(index, entry);
		true
	}

	/// Appends the card of `notes`, in place of the one shown before.
	pub fn show_news(&mut self, notes: stencil_acp::news::Notes) {
		for item in &mut self.items {
			if let Entry::News(shown @ Some(_)) = &mut item.entry {
				*shown = None;
				item.rev += 1;
			}
		}
		self.push(Entry::News(Some(notes)));
	}

	/// Appends a command the user ran; returns its entry's id.
	pub fn push_shell(&mut self, tool: Tool) -> u64 {
		let index = self.push(Entry::Shell(Box::new(tool)));
		self.items[index].id
	}

	/// The user's command `id`.
	pub fn shell(&self, id: &str) -> Option<&Tool> {
		self.items.iter().rev().find_map(|item| match &item.entry {
			Entry::Shell(tool) if tool.id == id => Some(&**tool),
			_ => None,
		})
	}

	/// Changes the user's command in entry `id`; false once it is gone (a new
	/// session took its place).
	pub fn update_shell(&mut self, id: u64, f: impl FnOnce(&mut Tool)) -> bool {
		let found = self.items.iter_mut().rev().find(|item| item.id == id);
		let Some(Item { entry: Entry::Shell(tool), rev, .. }) = found else {
			return false;
		};
		f(tool);
		*rev += 1;
		true
	}

	/// Changes entry `index` in place (a setup card's progress).
	pub fn update(&mut self, index: usize, f: impl FnOnce(&mut Entry)) {
		if let Some(item) = self.items.get_mut(index) {
			f(&mut item.entry);
			item.rev += 1;
		}
	}

	/// A fresh conversation. Keep agent settings (including updates sent
	/// before `session/new` answered), but not the old title or usage.
	pub fn start_session(&mut self, keep: usize) {
		if keep != 0 {
			self.forget_observed();
		}
		self.reset(keep);
		self.session.title = None;
		self.session.usage = None;
		self.session.goal = None;
		self.session.added = Tokens::default();
		self.session.cost = None;
		if keep == 0 {
			self.push(Entry::Welcome);
		}
	}

	/// The prefix belongs only to the new session it was created for.
	/// A session switch without replay can leave those entries on screen.
	pub fn forget_rewind_context(&mut self) {
		self.rewind_prefix = 0;
	}

	/// What the user and the agent said, in order; not tools, attachments or
	/// thoughts. With it what the session was told of a conversation before
	/// its own, which is on no entry.
	pub fn said(&self) -> Vec<Said> {
		self.said_until(self.items.len())
	}

	/// [`Transcript::said`] in the first `keep` entries.
	pub fn said_until(&self, keep: usize) -> Vec<Said> {
		let mut all = Vec::new();
		let mut from = 0;
		for (at, records) in self.prior.iter().filter(|(at, _)| *at <= keep) {
			all.extend(said(&self.items[from..*at]));
			all.extend(context::messages(records));
			from = *at;
		}
		all.extend(said(&self.items[from..keep]));
		all
	}

	/// Appends what was said elsewhere, which the next prompt brings to the
	/// session as context ([`Transcript::rewind_context`]).
	pub fn recall(&mut self, said: &[Said]) {
		self.context_start = self.items.len();
		for messages in said.chunk_by(|a, b| a.by == Speaker::Agent && b.by == Speaker::Agent) {
			let entry = match messages[0].by {
				Speaker::User => Entry::User(User::new(messages[0].text.clone(), 0, 0)),
				Speaker::Agent => {
					let mut turn = Turn::new(TurnStatus::Done, 0);
					turn
						.blocks
						.extend(messages.iter().map(|m| Block::Text(m.text.clone(), None)));
					Entry::Turn(Box::new(turn))
				},
			};
			self.push(entry);
		}
		self.rewind_prefix = self.items.len();
	}

	/// Whether the next prompt brings earlier conversation along.
	pub const fn awaits_context(&self) -> bool {
		self.rewind_prefix > self.context_start
	}

	/// Empties it for a fresh session that keeps nothing of this conversation,
	/// handing back all of it for [`Transcript::put_back`]. What went along
	/// with the first prompt goes along again.
	pub fn start_over(&mut self) -> Self {
		let whole = self.set_aside();
		self.push(Entry::Welcome);
		let first = whole
			.items
			.iter()
			.position(|item| matches!(item.entry, Entry::User(_)))
			.unwrap_or(whole.items.len());
		let prior = whole.prior.iter().filter(|(at, _)| *at <= first);
		self
			.prior
			.extend(prior.map(|(_, records)| (1, records.clone())));
		if !self.prior.is_empty() {
			self.rewind_prefix = self.items.len();
		}
		whole
	}

	/// Keeps the first `keep` entries for a fresh session, handing back the
	/// rest for [`Transcript::rejoin`].
	pub fn split(&mut self, keep: usize) -> Self {
		self.agent_gone(now_ms());
		self.touch_agents();
		let mut tail = Self {
			items: self.items.split_off(keep),
			rewind_prefix: self.rewind_prefix,
			context_start: self.context_start,
			prior: self.prior.clone(),
			session_start: self.session_start,
			todos: std::mem::take(&mut self.todos),
			threads: std::mem::take(&mut self.threads),
			relays: std::mem::take(&mut self.relays),
			unplaced: std::mem::take(&mut self.unplaced),
			agents: std::mem::take(&mut self.agents),
			folds: std::mem::take(&mut self.folds),
			..Self::default()
		};
		let gone = |_: &String, loc: &mut Loc| loc.entry >= keep;
		tail.tools.extend(self.tools.extract_if(gone));
		tail.compactions.extend(self.compactions.extract_if(gone));
		tail.plans.extend(self.plans.extract_if(gone));
		self.reset(keep);
		// What comes next is another session, counting from nothing.
		self.session.added = Tokens::default();
		tail
	}

	/// Puts back what [`Transcript::split`] took off after `keep` entries,
	/// dropping what came since.
	pub fn rejoin(&mut self, keep: usize, tail: Self) {
		self.reset(keep);
		self.items.extend(tail.items);
		self.rewind_prefix = tail.rewind_prefix;
		self.context_start = tail.context_start;
		self.prior = tail.prior;
		self.session_start = tail.session_start;
		self.tools.extend(tail.tools);
		self.compactions.extend(tail.compactions);
		self.plans.extend(tail.plans);
		self.todos = tail.todos;
		self.threads = tail.threads;
		self.relays = tail.relays;
		self.unplaced = tail.unplaced;
		self.agents = tail.agents;
		self.folds = tail.folds;
		self.touch_agents();
	}

	/// The rewind can't be undone any more: its line loses Undo.
	pub fn forget_undo(&mut self) {
		for item in &mut self.items {
			if let Entry::Divider(Divider::Rewound { undo: undo @ true, .. }) = &mut item.entry {
				*undo = false;
				item.rev += 1;
			}
		}
	}

	/// Names an untitled session after its first prompt's first sentence;
	/// whether it did.
	pub fn name_from_prompt(&mut self) -> bool {
		if self
			.session
			.title
			.as_ref()
			.is_some_and(|title| !title.trim().is_empty())
		{
			return false;
		}
		self.session.title = self.items.iter().find_map(|item| match &item.entry {
			Entry::User(user) => first_sentence(user.visible()),
			_ => None,
		});
		self.session.title.is_some()
	}

	/// Whether the session has no title of its own: none, or the one its
	/// first prompt stands in for ([`Self::name_from_prompt`]).
	pub fn makeshift_title(&self) -> bool {
		let Some(title) = self.session.title.as_deref().map(str::trim) else {
			return true;
		};
		title.is_empty() || self.prompts().next().and_then(first_sentence).as_deref() == Some(title)
	}

	/// What the user asked for, oldest first.
	pub fn prompts(&self) -> impl DoubleEndedIterator<Item = &str> {
		self.items.iter().filter_map(|item| match &item.entry {
			Entry::User(user) => Some(user.visible()).filter(|s| !s.trim().is_empty()),
			_ => None,
		})
	}

	/// Changes whenever entries are dropped, set aside or put back: indices
	/// from before are worth nothing then.
	pub const fn replaced(&self) -> u64 {
		self.replaced
	}

	/// Drops every entry and the session's turn state (not [`Session`]).
	pub fn clear(&mut self) {
		self.reset(0);
	}

	/// Sets the entries aside for a `session/load` that replays the
	/// conversation from empty, leaving this as [`Transcript::clear`] would;
	/// [`Transcript::put_back`] restores them should the load fail.
	pub fn set_aside(&mut self) -> Self {
		let mut session = self.session.clone();
		session.goal = None;
		session.added = Tokens::default();
		let mut replay =
			Self { next: self.next, session, clips: self.clips.clone(), ..Self::default() };
		replay.folds.open = self.folds.open;
		replay.replaced = self.replaced + 1;
		std::mem::replace(self, replay)
	}

	/// Puts back the entries [`Transcript::set_aside`] took, dropping what
	/// replayed since. Entry ids keep counting, so none comes back reused.
	pub fn put_back(&mut self, kept: Self) {
		let (next, replaced) = (self.next, self.replaced + 1);
		*self = kept;
		self.next = next;
		self.replaced = replaced;
	}

	fn reset(&mut self, keep: usize) {
		self.replaced += 1;
		// What went along with the prompt after them goes along again.
		self.prior.retain(|(at, _)| keep > 0 && *at <= keep);
		self.brought = 0;
		self.items.truncate(keep);
		self.rewind_prefix = self.items.len();
		self.context_start = 0;
		self.session_start = self.items.len();
		self.live = None;
		self.segments.clear();
		self.submission = None;
		self.tools.retain(|_, loc| loc.entry < keep);
		self.jobs.clear();
		self.ended_jobs.clear();
		self.threads.clear();
		self.compactions.retain(|_, loc| loc.entry < keep);
		self.plans.retain(|_, loc| loc.entry < keep);
		self.relays.clear();
		self.unplaced.clear();
		self.agents.clear();
		self.folds.overrides.clear();
		self.folds.expanded = false;
		self.agent_live = false;
		self.cost_at_start = None;
		self.codex_error = None;
		self.retrying = None;
		self.waits = ext::CodexWait::default();
		self.measuring = None;
		self.compacted = None;
		self.todos.clear();
		self.spent_early.clear();
		self.taken = None;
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
		self.live_plans().find_map(in_progress)
	}

	/// The live turn's plans, the latest first: of each segment its `plan`
	/// checklists, then its shown `plan_update` checklists.
	fn live_plans(&self) -> impl Iterator<Item = &[acp::PlanEntry]> {
		self.live_turns().flat_map(plans_of)
	}

	/// The live turn, then its earlier segments, the latest first.
	pub fn live_turns(&self) -> impl Iterator<Item = &Turn> {
		self
			.live
			.into_iter()
			.chain(
				self
					.segments
					.iter()
					.rev()
					.copied()
					.filter(|_| self.live.is_some()),
			)
			.filter_map(|index| match &self.items.get(index)?.entry {
				Entry::Turn(turn) => Some(&**turn),
				_ => None,
			})
	}

	/// Since when the live turn has waited for the model, unless something of
	/// the turn runs (wall-clock ms); `None` between turns.
	pub fn asked_at(&self) -> Option<u64> {
		self.live.map(|_| self.asked)
	}

	/// A blocking request ended. The model's next wait starts here, while
	/// the turn's clock includes the time the user spent answering.
	pub const fn unblocked(&mut self, now: u64) {
		self.asked = now;
	}

	/// Whether anything of the live turn came yet.
	pub fn heard(&self) -> bool {
		self.live_turns().any(|turn| turn.first.is_some())
	}

	/// What a Codex thread says it waits for.
	pub const fn waits_for(&self) -> ext::CodexWait {
		self.waits
	}

	/// The failure after which the agent waits to send its request again.
	pub fn retrying(&self) -> Option<&Try> {
		let Loc { entry, slot: Slot::Block(at) } = self.retrying? else {
			return None;
		};
		match &self.items.get(entry)?.entry {
			Entry::Turn(turn) => match turn.blocks.get(at)? {
				Block::Retry(retry) => retry.tries.last(),
				_ => None,
			},
			_ => None,
		}
	}

	/// The live turn's request failed and the agent sends it again on its own.
	/// Failures in a row are one [`Block::Retry`]; between turns there is
	/// nothing to retry.
	pub fn retry(&mut self, failure: Try, now: u64) {
		if self.live.is_none() {
			return;
		}
		if let Some(Loc { entry, slot: Slot::Block(at) }) = self.retrying
			&& let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(entry)
			&& let Some(Block::Retry(retry)) = turn.blocks.get_mut(at)
		{
			// Codex repeats a failure it already told.
			let told = retry.tries.last().is_some_and(|last| {
				failure.attempt.is_some()
					&& (last.attempt, &last.reason) == (failure.attempt, &failure.reason)
			});
			if !told {
				retry.tries.push(failure);
				*rev += 1;
			}
			return;
		}
		let at = self.with_turn(now, |turn, entry| {
			end_thinking(turn, now);
			turn
				.blocks
				.push(Block::Retry(Retry { tries: vec![failure], over: false }));
			Loc { entry, slot: Slot::Block(turn.blocks.len() - 1) }
		});
		self.retrying = Some(at);
	}

	/// The turn went on or ended: the agent retries no more.
	fn retried(&mut self) {
		if let Some(Loc { entry, slot: Slot::Block(at) }) = self.retrying.take()
			&& let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(entry)
			&& let Some(Block::Retry(retry)) = turn.blocks.get_mut(at)
		{
			retry.over = true;
			*rev += 1;
		}
	}

	/// How often the agent compacted the context: what the model was told
	/// before one may be gone with it.
	pub fn compactions(&self) -> usize {
		let blocks = self.items.iter().filter_map(|item| match &item.entry {
			Entry::Turn(turn) => Some(turn.blocks.iter()),
			_ => None,
		});
		blocks
			.flatten()
			.filter(
				|block| matches!(block, Block::Compaction(c) if c.status == CompactionStatus::Done),
			)
			.count()
	}

	/// What the session took so far, over its ended turns.
	pub fn totals(&self) -> Totals {
		let mut totals = Totals::default();
		for item in &self.items {
			if let Entry::Turn(turn) = &item.entry {
				totals.worked += turn.took.unwrap_or(0);
				if let Some(usage) = turn.usage {
					totals.tokens = totals.tokens.with(usage, |a, b| a + b);
				}
			}
		}
		totals
	}

	/// The live turn's output tokens per second so far, from the length of
	/// what it wrote (the agent counts only at the end); `None` until it wrote
	/// for a second.
	pub fn live_rate(&self, now: u64) -> Option<f64> {
		let mut first = None;
		let mut bytes = 0;
		for turn in self.live_turns() {
			first = turn.first.or(first);
			for block in &turn.blocks {
				bytes += match block {
					Block::Text(text, _) => text.len(),
					Block::Thinking(thought) => thought.text.len(),
					_ => 0,
				};
			}
		}
		let ms = now.checked_sub(first?).filter(|&ms| ms >= 1_000)?;
		(bytes > 0).then_some(bytes as f64 / TOKEN_BYTES * 1000.0 / ms as f64)
	}

	/// The size of the context window `size` was just reported for. Claude
	/// switches between the model's window and the one it compacts in: while
	/// the model stays, the smaller holds, so the gauge doesn't jump.
	fn window(&mut self, size: u64) -> u64 {
		let model = self.chosen_model().map(|[value, _]| value.to_owned());
		let same = self.session.windowed == model;
		self.session.windowed = model;
		match &self.session.usage {
			Some(usage) if same && usage.size > 0 && size > 0 => usage.size.min(size),
			_ => size,
		}
	}

	/// The value and the name of the model the user chose.
	fn chosen_model(&self) -> Option<[&str; 2]> {
		let (_, select) =
			crate::config::select_of(&self.session.config, &acp::SessionConfigOptionCategory::Model)?;
		let name = crate::config::current_name(select).unwrap_or_default();
		Some([&select.current_value.0, name])
	}

	/// Pushes the user's entry and starts a live turn.
	pub fn submit_user(&mut self, user: User) {
		let now = user.at;
		// A live agent-initiated turn is over once the user speaks.
		self.end_agent_turn(now);
		if self.live.is_some() {
			self.end_turn(End::Interrupted, now);
		}
		self.compacted = None;
		self.taken = None;
		self.submission = Some(self.push(Entry::User(user)));
		self.asked = now;
		self.measuring = None;
		self.cost_at_start = self.cost_so_far();
		let index = self.push(Entry::Turn(Box::new(Turn::new(TurnStatus::Live, now))));
		self.live = Some(index);
	}

	/// The chat itself asks the agent for a turn (`Own::label`): a live turn
	/// without a card of the user's, labelled `label`, which its prompt's
	/// answer ends as it does a turn of the user's.
	pub fn own_turn(&mut self, label: String, now: u64) {
		self.end_agent_turn(now);
		if self.live.is_some() {
			self.end_turn(End::Interrupted, now);
		}
		self.compacted = None;
		self.taken = None;
		self.submission = None;
		self.asked = now;
		self.measuring = None;
		self.cost_at_start = self.cost_so_far();
		let mut turn = Turn::new(TurnStatus::Live, now);
		turn.source = Some(label);
		turn.own = true;
		self.live = Some(self.push(Entry::Turn(Box::new(turn))));
	}

	/// What the session cost before the turn about to start; `None` when it
	/// has turns from before whose cost nobody told, as after a load.
	fn cost_so_far(&self) -> Option<f64> {
		self.session_cost().or_else(|| {
			let ours = &self.items[self.rewind_prefix.min(self.items.len())..];
			if ours.iter().any(|item| matches!(item.entry, Entry::Turn(_))) {
				self.cost_at_start
			} else {
				Some(0.0)
			}
		})
	}

	/// The session's cost so far, when reported.
	fn session_cost(&self) -> Option<f64> {
		self.session.cost.as_ref().map(|c| c.amount)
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
		self.cost_at_start = self.cost_so_far();
		self.asked = now;
		let mut turn = Turn::new(TurnStatus::Live, now);
		turn.source = Some(source_label(source));
		self.live = Some(self.push(Entry::Turn(Box::new(turn))));
		self.agent_live = true;
	}

	/// The agent-initiated turn that ended last goes on, unless it ended over
	/// [`REJOIN`] ago or something followed it: how long it has run, or `None`
	/// when there is no such turn.
	pub fn resume_agent_turn(&mut self, now: u64) -> Option<u64> {
		if self.live.is_some() {
			return None;
		}
		let index = self.items.len().checked_sub(1)?;
		let Item { entry: Entry::Turn(turn), rev, .. } = &mut self.items[index] else {
			return None;
		};
		let ended = turn.started + turn.took?;
		if turn.source.is_none()
			|| turn.own
			|| turn.status != TurnStatus::Done
			|| now.saturating_sub(ended) > REJOIN
		{
			return None;
		}
		turn.status = TurnStatus::Live;
		turn.took = None;
		*rev += 1;
		let ran = now.saturating_sub(turn.started);
		self.live = Some(index);
		self.agent_live = true;
		Some(ran)
	}

	/// What the live turn's last part says about whether more follows.
	pub fn pause(&self) -> Pause {
		if self.retrying.is_some() {
			return Pause::Busy;
		}
		let turns = self.segments.iter().copied().chain(self.live);
		let mut last = None;
		for index in turns {
			let Some(Entry::Turn(turn)) = self.get(index) else {
				continue;
			};
			let runs = turn.blocks.iter().any(|block| match block {
				Block::Tool(tool) => {
					!tool.status.settled() && !self.agents.iter().any(|agent| agent.call == tool.id)
				},
				Block::Compaction(c) => c.status == CompactionStatus::Running,
				_ => false,
			});
			if runs {
				return Pause::Busy;
			}
			let told = |block: &&Block| !matches!(block, Block::Receipt(_) | Block::Notice(_));
			last = turn.blocks.iter().rev().find(told);
		}
		match last {
			Some(Block::Text(..)) => Pause::Ended,
			Some(Block::Tool(tool)) if tool.status == ToolStatus::Cancelled => Pause::Ended,
			_ => Pause::Thinking,
		}
	}

	/// The agent-initiated turn ended (Qwen's `_qwencode/end_turn`): closed
	/// like [`Transcript::end_turn`], without usage. Nothing when the live
	/// turn (if any) answers a prompt.
	pub fn end_agent_turn(&mut self, now: u64) {
		if self.agent_live {
			self.end_turn(End::Response(Value::Null), now);
		}
	}

	/// What the session cost so far, as the live agent-initiated turn ends:
	/// that turn takes its share and the next one counts from there.
	pub fn agent_turn_cost(&mut self, cost: Cost) {
		if self.agent_live {
			self.charge(&cost);
		} else {
			// Stop already released a prompt. Its cycle hasn't started yet.
			self.cost_at_start = Some(cost.amount);
		}
		self.session.cost = Some(cost);
	}

	/// The live turn cost what the session's `cost` grew by since it started.
	fn charge(&mut self, cost: &Cost) {
		let Some(before) = self.cost_at_start else {
			return;
		};
		let spent = cost.amount - before;
		if spent > 0.0
			&& let Some(index) = self.live
			&& let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(index)
		{
			turn.cost = Some(Cost { amount: spent, currency: cost.currency.clone() });
			*rev += 1;
		}
	}

	/// A steer joined the live turn: a user card
	/// at this point, later output after it. The live turn splits there: the
	/// part before becomes a segment whose calls keep taking their updates,
	/// the part after is the live turn (started when the turn did, so its
	/// footer covers the whole turn). With no live turn it is only the user
	/// card.
	pub fn steer_user(&mut self, mut user: User) {
		user.steer = self.live.is_some();
		let now = user.at;
		self.name_taken(&mut user);
		let user = Entry::User(user);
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
		let first = turn.first;
		self.segments.push(index);
		self.push(user);
		let mut next = Turn::new(TurnStatus::Live, started);
		next.first = first;
		self.live = Some(self.push(Entry::Turn(Box::new(next))));
	}

	/// Inserts `entry` at `index`, moving the entries from there down (and
	/// every index pointing at them).
	fn insert(&mut self, index: usize, entry: Entry) {
		let id = self.next_id();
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
			.chain(self.prior.iter_mut().map(|(at, _)| at))
			.for_each(shift);
		// Moved user cards rebuild: their Copy carries the entry index.
		for item in &mut self.items[index + 1..] {
			item.rev += 1;
		}
	}

	/// Takes back a prompt the agent refused before answering (it wants a
	/// sign-in): everything from the user entry `submit_user` pushed to the live
	/// turn goes (steers and segments too), as if the prompt was never sent.
	/// The files that went with it.
	pub fn retract(&mut self) -> Vec<composer::Attachment> {
		let Some(index) = self.live.take() else {
			return Vec::new();
		};
		self.agent_live = false;
		self.retrying = None;
		self.segments.clear();
		let from = self
			.submission
			.take()
			.filter(|&i| i <= index)
			.unwrap_or(index);
		let gone = index + 1 - from;
		let sent = match self.items.drain(from..=index).next() {
			Some(Item { entry: Entry::User(user), .. }) => user.sent,
			_ => Vec::new(),
		};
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
		self.jobs.retain(|id| tools.contains_key(id));
		self.ended_jobs.retain(|(id, _)| tools.contains_key(id));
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
		sent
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
		if self
			.tool(&parent)
			.is_some_and(|tool| tool.status == ToolStatus::Pending)
		{
			self.with_tool(&parent, |tool| tool.status = ToolStatus::Running);
		}
		match update {
			acp::SessionUpdate::AgentMessageChunk(chunk) => {
				self.sub_chunk(&parent, chunk.content, false, now);
			},
			acp::SessionUpdate::AgentThoughtChunk(chunk) => {
				self.sub_chunk(&parent, chunk.content, true, now);
			},
			acp::SessionUpdate::Plan(plan) => {
				if let Some(stream) = self.stream_mut(&parent) {
					stream.plan(None, plan.entries, now);
				}
			},
			acp::SessionUpdate::PlanUpdate(update) => {
				if let acp::PlanUpdateContent::Items(plan) = update.plan
					&& let Some(stream) = self.stream_mut(&parent)
				{
					stream.plan(Some(&plan.plan_id.0), plan.entries, now);
				}
			},
			acp::SessionUpdate::PlanRemoved(removed) => {
				if let Some(stream) = self.stream_mut(&parent) {
					stream.plan(Some(&removed.plan_id.0), Vec::new(), now);
				}
			},
			acp::SessionUpdate::ConfigOptionUpdate(update) => {
				let model = crate::config::select_of(
					&update.config_options,
					&acp::SessionConfigOptionCategory::Model,
				)
				.and_then(|(_, option)| crate::config::current_name(option));
				if let Some(model) = model
					&& self.agents.iter().any(|a| a.call == parent)
				{
					self.with_tool(&parent, |tool| set_input(tool, "model", model));
				}
			},
			acp::SessionUpdate::ToolCall(mut call) => {
				self.scope_call(&parent, &mut call.tool_call_id);
				self.tool_call(call, Some(parent), now, blob);
			},
			acp::SessionUpdate::ToolCallUpdate(mut update) => {
				self.scope_call(&parent, &mut update.tool_call_id);
				self.tool_update(update, Some(parent), now, blob);
			},
			acp::SessionUpdate::UsageUpdate(update) => {
				let context = (update.size > 0).then_some((update.used, update.size));
				self.subagent_spent(thread, Spent { context, ..Spent::default() });
			},
			_ => {},
		}
		true
	}

	/// ACP call ids are session-local. Preserve the adapter id when free,
	/// but never let a sibling's call or patch mutate the first child's tool.
	fn scope_call(&self, parent: &str, id: &mut acp::ToolCallId) {
		let mut n = 0;
		let original = id.0.clone();
		while self
			.tool(&id.0)
			.is_some_and(|t| t.parent.as_deref() != Some(parent))
		{
			n += 1;
			*id = acp::ToolCallId::new(format!("{parent}:{n}:{original}"));
		}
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

	/// Active processes for the dock. A completed launch alone is not
	/// evidence that a detached process is still alive.
	pub fn jobs(&self) -> impl Iterator<Item = &Tool> {
		self.jobs.iter().filter_map(|id| self.tool(id))
	}

	/// Page through the two-line job preview without growing the dock.
	pub fn next_jobs(&mut self) {
		if self.jobs.len() > 2 {
			self.jobs.rotate_left(2);
		}
	}

	fn track_job(&mut self, id: &str, now: u64) {
		let running = self.tool(id).is_some_and(|t| {
			t.detached()
				|| (t.shell_pid().is_some() && t.term.as_ref().is_none_or(|b| !b.ended))
				|| (t.name == "bash"
					&& t.status == ToolStatus::Running
					&& t.term.as_ref().is_none_or(|b| !b.ended))
		});
		match self.jobs.iter().position(|key| key == id) {
			None if running && self.live.is_some() => self.jobs.push(id.to_owned()),
			Some(index) if !running => {
				self.jobs.remove(index);
				self.job_receipt(id, now);
			},
			_ => {},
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
				// What a subagent was asked is on its card.
				let child = meta_parent(chunk.meta.as_ref()).is_some()
					|| chunk
						.meta
						.as_ref()
						.is_some_and(|m| m.contains_key("opencode/child-session"));
				if self.live.is_none() || !child {
					let message = chunk.message_id.map(|m| m.0.to_string());
					self.user_chunk(chunk.content, message, now, blob);
				}
			},
			acp::SessionUpdate::AgentMessageChunk(chunk) => {
				if let Some(line) = ext::status_line(chunk.meta.as_ref()) {
					self.status_line(line);
				}
				if !assistant_only(&chunk.content) {
					let message = chunk.message_id.map(|m| m.0.to_string());
					match self.known_parent(meta_parent(chunk.meta.as_ref())) {
						Some(parent) => self.sub_chunk(&parent, chunk.content, false, now),
						None => self.agent_chunk(chunk.content, message, now, blob),
					}
				}
			},
			acp::SessionUpdate::AgentThoughtChunk(chunk) => {
				if !assistant_only(&chunk.content) {
					match self.known_parent(meta_parent(chunk.meta.as_ref())) {
						Some(parent) => self.sub_chunk(&parent, chunk.content, true, now),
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
				if let Some(entries) = ext::steps(call.name.as_deref(), call.raw_input.as_ref()) {
					self.plan(entries, now);
				} else {
					let parent =
						meta_parent(call.meta.as_ref()).or_else(|| self.agy_caller(&call.tool_call_id.0));
					self.tool_call(call, parent, now, blob);
				}
			},
			acp::SessionUpdate::ToolCallUpdate(update) => {
				let fields = &update.fields;
				if let Some(entries) = ext::steps(fields.name.as_deref(), fields.raw_input.as_ref()) {
					self.plan(entries, now);
				} else {
					let parent = meta_parent(update.meta.as_ref())
						.or_else(|| self.agy_caller(&update.tool_call_id.0));
					self.tool_update(update, parent, now, blob);
				}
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
				self.session.commands = commands(u.available_commands);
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
				match opencode::Retry::from_meta(u.meta.as_ref()) {
					Some(Some(retry)) => {
						let failure = Try {
							attempt: retry.attempt,
							of:      None,
							reason:  retry.reason,
							at:      now,
							until:   retry.until,
						};
						self.retry(failure, now);
					},
					Some(None) => self.retried(),
					None => {},
				}
				if let Some(goal) = Goal::from_meta(u.meta.as_ref()) {
					self.goal(goal, now);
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
				for limit in RateLimit::from_meta(u.meta.as_ref()) {
					self.session.limits.update(limit);
				}
				self.turn_stats(u.meta.as_ref());
				if let Some(cost) = cost {
					self.charge(&cost);
					self.session.cost = Some(cost);
				}
				let size = self.window(u.size);
				self.session.usage = Some(Usage { used: u.used, size });
				self.session.outdated = false;
				// Where Claude says it compacts marks the gauge, which stays
				// the window's.
				match ext::auto_compact(u.meta.as_ref()) {
					Some(ext::AutoCompact::At(tokens)) => {
						self.session.compacts = Some(Compacts::Limit(1.0, tokens));
					},
					Some(ext::AutoCompact::Off) => self.session.compacts = None,
					None => {},
				}
				self.measure_compaction(u.used, size);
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
		self.echo = None;
		self.waits = ext::CodexWait::default();
		self.retried();
		let chosen = self
			.chosen_model()
			.map(|[value, name]| [value.to_owned(), name.to_owned()]);
		let segments = std::mem::take(&mut self.segments);
		self.submission = None;
		let Some(Item { entry: Entry::Turn(turn), .. }) = self.items.get_mut(index) else {
			return;
		};
		turn.took = Some(now.saturating_sub(turn.started));
		turn.status = TurnStatus::Done;
		let mut cancelled = false;
		match end {
			End::Response(response) => {
				self.rewind_prefix = 0;
				let reason = response
					.get("stopReason")
					.and_then(|r| serde_json::from_value::<acp::StopReason>(r.clone()).ok());
				match reason {
					Some(acp::StopReason::Cancelled) => {
						turn.status = TurnStatus::Interrupted;
						cancelled = true;
					},
					Some(acp::StopReason::MaxTokens) => {
						turn.warning = Some(stencil_i18n::tr!("transcript.output_limit").into());
					},
					Some(acp::StopReason::MaxTurnRequests) => {
						turn.warning = Some(stencil_i18n::tr!("transcript.request_limit").into());
					},
					Some(acp::StopReason::Refusal) => {
						turn.warning = Some(stencil_i18n::tr!("transcript.declined").into());
					},
					_ => {},
				}
				turn.quota = Quota::from_response(&response);
				turn.usage = self
					.session
					.turn_tokens(&response, turn.quota.as_ref())
					.or(turn.usage);
				turn.answered = turn
					.quota
					.as_ref()
					.zip(chosen.as_ref())
					.and_then(|(quota, chosen)| other_model(quota, chosen));
			},
			End::Preempted(response) => {
				cancelled = true;
				if let Some(response) = response {
					// The agent took the prompt in, with what went before it.
					self.rewind_prefix = 0;
					turn.quota = Quota::from_response(&response);
					turn.usage = self.session.turn_tokens(&response, turn.quota.as_ref());
				}
			},
			End::Failed { code, message } => {
				turn.status = TurnStatus::Error;
				turn.error = Some(Failure { code, message });
			},
			End::Interrupted => {
				turn.status = TurnStatus::Interrupted;
				cancelled = true;
			},
		}
		let unsettled = if cancelled {
			ToolStatus::Cancelled
		} else {
			ToolStatus::Error
		};
		let finished = turn.status == TurnStatus::Done;
		let indices: Vec<usize> = segments.into_iter().chain([index]).collect();
		self.end_threads(now);
		let mut spared = self.subagent_calls(&indices);
		// An explicitly asynchronous invocation can keep sending tool updates
		// after the reply. Ordinary calls must still settle with their turn.
		// A process of its own runs on however the turn ended.
		let goes_on = !cancelled && finished;
		for job in self.jobs() {
			if job.shell_pid().is_some() || (goes_on && (job.detached() || job.backgrounded())) {
				spared.insert(job.id.clone());
			}
		}
		let tools = &self.tools;
		self.jobs.retain(|id| {
			spared.contains(id)
				|| tools
					.get(id)
					.is_some_and(|loc| !indices.contains(&loc.entry))
		});
		for index in indices {
			if let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(index) {
				*rev += 1;
				settle(turn, unsettled, &spared, now);
			}
		}
	}

	/// The turn that just ended, for [`crate::ledger`]: its parts (a steer
	/// starts another) that said something with an id.
	pub fn ended(&self) -> Vec<Record> {
		let mut out = Vec::new();
		let mut last = true;
		for (index, item) in self.items.iter().enumerate().rev() {
			let Entry::Turn(turn) = &item.entry else {
				continue;
			};
			if turn.took.is_none() == last || turn.status == TurnStatus::Live {
				break;
			}
			last = false;
			let Some(id) = turn.last_message() else {
				continue;
			};
			let sent = index
				.checked_sub(1)
				.and_then(|before| self.user(before))
				.map(|user| user.at);
			out.push(Record {
				id: message_group(id).to_owned(),
				sent,
				started: turn.started,
				took: turn.took,
				first: turn.first,
				tokens: turn.usage,
				cost: turn.cost.clone(),
			});
		}
		out
	}

	/// Gives a replayed conversation's turns the times and usage `records`
	/// have for their messages, and their prompts when they were sent. A
	/// turn holding several recorded ones gets the first's time alone.
	pub fn date(&mut self, records: &HashMap<String, Record>) {
		if records.is_empty() {
			return;
		}
		for index in 0..self.items.len() {
			let Entry::Turn(turn) = &mut self.items[index].entry else {
				continue;
			};
			let mut found = turn.blocks.iter().filter_map(|block| match block {
				Block::Text(_, Some(id)) => records.get(message_group(id)),
				_ => None,
			});
			let Some(record) = found.next() else {
				continue;
			};
			let alone = found.all(|other| other.id == record.id);
			turn.started = record.started;
			if alone {
				turn.took = record.took;
				turn.first = record.first;
				turn.usage = record.tokens;
				turn.cost.clone_from(&record.cost);
			}
			self.items[index].rev += 1;
			if let Some(sent) = record.sent
				&& let Some(Item { entry: Entry::User(user), rev, .. }) = index
					.checked_sub(1)
					.and_then(|before| self.items.get_mut(before))
			{
				user.at = sent;
				*rev += 1;
			}
		}
	}

	/// The agent went away: every subagent still running, in whichever turn
	/// it started, ends cancelled with the calls nested under it.
	pub fn agent_gone(&mut self, now: u64) {
		let indices: Vec<usize> = (0..self.items.len()).collect();
		let mut calls = self.subagent_calls(&indices);
		calls.extend(self.jobs.drain(..));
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
			for tool in tools.filter(|tool| calls.contains(&tool.id)) {
				if let Some(term) = tool.term.as_mut().filter(|term| !term.ended) {
					term.ended = true;
					changed = true;
				}
				if !tool.status.settled() {
					tool.status = ToolStatus::Cancelled;
					tool.took = Some(now.saturating_sub(tool.started));
					changed = true;
				}
			}
			if changed {
				item.rev += 1;
			}
		}
	}

	/// The subagent cards and every call nested under them, at any depth,
	/// in the turns at `indices`.
	fn subagent_calls(&self, indices: &[usize]) -> HashSet<String> {
		let mut calls: HashSet<String> = self
			.agents
			.iter()
			.filter(|agent| agent.outlives_its_turn())
			.map(|agent| agent.call.clone())
			.collect();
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
		self.folds.overrides.insert(key.to_owned(), collapsed);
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
				.or_else(|| {
					let rest = key
						.strip_prefix("news-")
						.or_else(|| key.strip_prefix("retry-"))?;
					Some(rest.split_once('/')?.0)
				})
				.and_then(|i| i.parse::<u64>().ok())
				.and_then(|id| self.items.iter().position(|item| item.id == id))
		});
		if let Some(item) = index.and_then(|i| self.items.get_mut(i)) {
			item.rev += 1;
		}
	}

	/// The user's fold of the tool node `key`, if they toggled it, else
	/// open while every node is expanded ([`Transcript::expand_all`]).
	pub fn fold(&self, key: &str) -> Option<bool> {
		self.folds.get(key)
	}

	/// Ctrl+O: opens every foldable node (tool output, subagents, plans,
	/// summaries), or puts each back as it opens by default; the user's
	/// own folds are forgotten either way. Whether they are now expanded.
	pub fn expand_all(&mut self) -> bool {
		for item in &mut self.items {
			item.rev += 1;
		}
		self.folds.expand_all()
	}

	/// Has tool calls open whole, or as their first lines, unless the user
	/// folded them otherwise.
	pub fn open_tools(&mut self, open: bool) {
		if self.folds.open != open {
			self.folds.open = open;
			for item in &mut self.items {
				item.rev += 1;
			}
		}
	}

	/// The text of the newest turn that has any (`/copy`).
	pub fn last_assistant_text(&self) -> Option<String> {
		self.items.iter().rev().find_map(|item| match &item.entry {
			Entry::Turn(turn) => turn_text(turn),
			_ => None,
		})
	}

	/// The text of the turn entry with id `id` (a turn footer's Copy).
	pub fn reply_text(&self, id: u64) -> Option<String> {
		match &self.items.iter().find(|item| item.id == id)?.entry {
			Entry::Turn(turn) => turn_text(turn),
			_ => None,
		}
	}

	/// The side question of entry `id`.
	pub fn aside(&self, id: u64) -> Option<&Aside> {
		match &self.items.iter().rfind(|item| item.id == id)?.entry {
			Entry::Aside(aside) => Some(aside),
			_ => None,
		}
	}

	/// Changes the side question of entry `id`.
	pub fn update_aside(&mut self, id: u64, f: impl FnOnce(&mut Aside)) {
		if let Some(item) = self.items.iter_mut().rfind(|item| item.id == id)
			&& let Entry::Aside(aside) = &mut item.entry
		{
			f(aside);
			item.rev += 1;
		}
	}

	/// The entry ids of the side questions still being answered.
	pub fn asking(&self) -> Vec<u64> {
		self
			.items
			.iter()
			.filter(
				|item| matches!(&item.entry, Entry::Aside(aside) if aside.state == AsideState::Asking),
			)
			.map(|item| item.id)
			.collect()
	}

	/// The turns, oldest first.
	fn turns(&self) -> impl DoubleEndedIterator<Item = &Turn> {
		self.items.iter().filter_map(|item| match &item.entry {
			Entry::Turn(turn) => Some(&**turn),
			_ => None,
		})
	}

	/// How many prompts were sent, turns answered and calls made.
	pub fn counts(&self) -> [usize; 3] {
		let prompts = self
			.items
			.iter()
			.filter(|item| matches!(item.entry, Entry::User(_)))
			.count();
		let (mut turns, mut calls) = (0, 0);
		for turn in self.turns() {
			turns += 1;
			let own = turn.blocks.iter().filter(|b| matches!(b, Block::Tool(_)));
			calls += own.count() + turn.nested.len();
		}
		[prompts, turns, calls]
	}

	/// The tokens each model spent over the session's turns, the most first.
	pub fn model_tokens(&self) -> Vec<(String, u64)> {
		let mut models: Vec<(String, u64)> = Vec::new();
		for usage in self
			.turns()
			.filter_map(|turn| turn.quota.as_ref())
			.flat_map(|quota| &quota.models)
		{
			match models.iter_mut().find(|(name, _)| *name == usage.model) {
				Some((_, total)) => *total += usage.total,
				None => models.push((usage.model.clone(), usage.total)),
			}
		}
		models.sort_by_key(|(_, total)| std::cmp::Reverse(*total));
		models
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
		self.user(index).map(User::visible)
	}

	/// User entry `index`.
	pub fn user(&self, index: usize) -> Option<&User> {
		match self.get(index)? {
			Entry::User(user) => Some(user),
			_ => None,
		}
	}

	/// The prompt entry `index` (a prompt or an answer) belongs to.
	pub fn prompt_of(&self, index: usize) -> Option<usize> {
		self
			.items
			.get(..=index)?
			.iter()
			.rposition(|item| matches!(item.entry, Entry::User(_)))
	}

	/// The index of the entry with id `id`.
	pub fn index_of(&self, id: u64) -> Option<usize> {
		self.items.iter().position(|item| item.id == id)
	}

	/// How many entries keeping everything up to the end of turn entry
	/// `index` keeps: all before the next prompt.
	pub fn end_of(&self, index: usize) -> usize {
		self
			.items
			.iter()
			.skip(index)
			.position(|item| matches!(item.entry, Entry::User(_)))
			.map_or(self.items.len(), |next| index + next)
	}

	/// How many prompts follow the first `keep` entries.
	pub fn prompts_from(&self, keep: usize) -> usize {
		self
			.items
			.iter()
			.skip(keep)
			.filter(|item| matches!(item.entry, Entry::User(_)))
			.count()
	}

	/// Where a copy cut after turn entry `index` ends: the message id,
	/// fingerprint and occurrence the agents read (see [`ForkPoint`]). The
	/// message is the turn's last text block that carries a `messageId`; its
	/// text is every text block in the transcript with that id (ids that
	/// differ only by a `:segment:<n>` suffix are one message, and a steer
	/// splitting a turn into segments doesn't split its messages, as Claude
	/// groups them), and its occurrence counts the distinct messages with the
	/// same text before it in the session, plus one. `None` for an entry that
	/// isn't a turn of the open session or a turn without such a block.
	pub fn fork_point(&self, index: usize) -> Option<ForkPoint> {
		if index < self.session_start {
			return None;
		}
		let Entry::Turn(turn) = self.get(index)? else {
			return None;
		};
		let message_id = turn.last_message()?.to_owned();
		let session = &self.items[self.session_start..];
		let messages = assistant_messages(session.iter().filter_map(|item| match &item.entry {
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

	/// Where keeping only the first `keep` entries takes the session: to a
	/// copy the agent cuts there, where it `forks` sessions and one of its
	/// cursors, or how it cuts (`cut`), gets a copy with everything it did
	/// until then.
	pub fn rewind_point(&self, keep: usize, forks: bool, cut: Option<Cut>) -> Rewind {
		if !self.items[..keep]
			.iter()
			.any(|item| matches!(item.entry, Entry::User(_)))
		{
			// What went along with the first prompt goes along again.
			return if self.prior.iter().any(|(at, _)| *at <= keep) {
				Rewind::WithContext(keep)
			} else {
				Rewind::Start
			};
		}
		let fork = if forks { self.fork_at(keep, cut) } else { None };
		fork.map_or(Rewind::WithContext(keep), Rewind::At)
	}

	/// Where a copy of the open session ends that keeps the first `keep`
	/// entries.
	///
	/// `None` when the session doesn't hold them all (it has yet to be told the
	/// conversation before it, or they were kept from one it replaced), or the
	/// cut would lose part of them: even a capable adapter can omit a message
	/// id, a prompt that got no answer of its own (a steer before any output)
	/// would be dropped too, and so would, by a [`Cut::Message`], the calls
	/// after the last message of a turn that was stopped.
	fn fork_at(&self, keep: usize, cut: Option<Cut>) -> Option<Fork> {
		if self.awaits_context() {
			return None;
		}
		let earlier = self.items.get(self.session_start..keep)?;
		let asked = earlier.iter().rev().find_map(|item| match &item.entry {
			Entry::User(user) => Some(user),
			_ => None,
		})?;
		if let Some(prompt) = self.user(keep)
			&& let Some(cursor) = &prompt.cursor
		{
			return Some(Fork::Cursor(cursor.clone()));
		}
		let last = earlier
			.iter()
			.rposition(|item| matches!(item.entry, Entry::User(_) | Entry::Turn(_)))?;
		let turn = match &earlier[last].entry {
			Entry::Turn(turn) => Some(turn),
			_ => None,
		};
		if let Some(turn) = turn
			&& let Some(cursor) = &turn.cursor
			&& turn.ends_at(&cursor.at)
		{
			return Some(Fork::Cursor(cursor.id.clone()));
		}
		match cut? {
			Cut::Prompt => asked.message.clone().map(Fork::Prompt),
			Cut::Message if turn?.calls_after_message() => None,
			Cut::Message | Cut::Turn => self.fork_point(self.session_start + last).map(Fork::Answer),
		}
	}

	/// The agent can end a copy of the open session at `cursor`. Noted on the
	/// prompt it is before, or on the turn it ends: the agent didn't tell the
	/// id of a prompt sent live, so its cursor is after what it did last.
	pub fn cursor(&mut self, cursor: ext::Cursor) {
		let open = self.items[self.session_start..].iter_mut().rev();
		if let Anchor::BeforeUser(message) = &cursor.at {
			for Item { entry, .. } in open {
				if let Entry::User(user) = entry
					&& user.message.as_ref() == Some(message)
				{
					user.cursor = Some(cursor.id);
					return;
				}
			}
			return;
		}
		for Item { entry, .. } in open {
			if let Entry::Turn(turn) = entry
				&& turn.ends_at(&cursor.at)
			{
				// A later one there can be after a prompt that got no answer.
				if turn
					.cursor
					.as_ref()
					.is_none_or(|known| known.at != cursor.at)
				{
					turn.cursor = Some(cursor);
				}
				return;
			}
		}
	}

	/// A user message chunk, replayed or typed elsewhere (in the agent's own
	/// app) while a turn runs: it extends the last entry when that is a user
	/// entry of the same `message` (or either has no id), else starts one.
	/// Text appends; an image uploads through `blob` (a thumbnail, counted
	/// even when the upload fails); a resource link or embedded resource
	/// becomes a chip; images and local media files stay to be sent again, and
	/// all of these for a later rewind. During a turn it goes where a steer
	/// does, unless it only repeats a prompt sent from here
	/// ([`Transcript::echoes`]). Ignored when it is meant for the model only.
	/// The conversation a rewind brought to the session stays off the card
	/// ([`Transcript::rewind_context`]).
	fn user_chunk(
		&mut self,
		mut content: acp::ContentBlock,
		message: Option<String>,
		now: u64,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) {
		if let acp::ContentBlock::Text(t) = &mut content {
			self.brought = 0;
			if let Some(brought) = Brought::of(&t.text) {
				// The echo of a prompt sent from here brings what is on screen.
				if self.live.is_none() {
					self
						.prior
						.push((self.items.len(), brought.records.to_owned()));
				}
				self.brought = brought.files;
				t.text = brought.rest.to_owned();
			}
		} else if let Some(left) = self.brought.checked_sub(1) {
			// They go along with the prompt again, but aren't what it has.
			self.brought = left;
			if self.live.is_none() {
				let mut piece = User::new(String::new(), 0, 0);
				piece.files.push(content);
				piece.message = message;
				self.replayed_user(piece);
			}
			return;
		}
		if assistant_only(&content) || own_note(&content) {
			return;
		}
		let mut text = String::new();
		let mut images = 0;
		let mut thumb = None;
		let mut attachment = None;
		let mut sent = None;
		match &mut content {
			acp::ContentBlock::Text(t) => text = std::mem::take(&mut t.text),
			acp::ContentBlock::Image(image) => {
				images = 1;
				if let Ok(bytes) = stencil_encoding::base64::decode_forgiving(image.data.as_bytes()) {
					let mut image = composer::Attachment::new(bytes, image.mime_type.clone());
					image.upload_preview(&mut *blob);
					if let composer::Attachment::Image { preview: Some(preview), .. } = &image {
						thumb = Some(preview.blob.clone());
					}
					sent = Some(image);
				} else {
					tracing::warn!(mime = image.mime_type, "replayed image isn't base64");
				}
			},
			acp::ContentBlock::Audio(audio) => {
				attachment = Some(Attachment::of_audio(audio, self.clips.as_ref()));
			},
			acp::ContentBlock::ResourceLink(link) => attachment = Some(Attachment::of_link(link)),
			acp::ContentBlock::Resource(res) => attachment = Attachment::of_resource(&res.resource),
			_ => return,
		}
		if text.is_empty() && images == 0 && attachment.is_none() {
			return;
		}
		if let Some(path) = attachment
			.as_ref()
			.and_then(|a: &Attachment| local_path(&a.uri))
		{
			sent = composer::Attachment::media(Path::new(&path));
		}
		let mut piece = User::new(text, images, 0);
		piece.blobs.extend(thumb);
		piece.attachments.extend(attachment);
		piece.sent.extend(sent);
		if !matches!(content, acp::ContentBlock::Text(_)) {
			piece.files.push(content);
		}
		piece.message = message;
		if self.live.is_some() {
			piece.at = now;
			let files = !piece.files.is_empty();
			self.elsewhere(piece);
			if files {
				self.trim_files();
			}
		} else {
			self.replayed_user(piece);
		}
	}

	/// A `piece` of a replayed prompt: of the last one when it is of the same
	/// message, else of a new one.
	fn replayed_user(&mut self, piece: User) {
		let files = !piece.files.is_empty();
		if let Some(Item { entry: Entry::User(user), rev, .. }) = self.items.last_mut()
			&& same_message(user.message.as_deref(), piece.message.as_deref())
		{
			if piece.message.is_some() {
				user.message.clone_from(&piece.message);
			}
			user.join(piece);
			*rev += 1;
		} else {
			self.push(Entry::User(piece));
		}
		if files {
			self.trim_files();
		}
	}

	/// What a `usage_update` says about the turn itself, the live one or, as
	/// Vibe's last one may come after its answer, the one that just ended:
	/// Antigravity's tokens so far, Vibe's output rate.
	fn turn_stats(&mut self, meta: Option<&acp::Meta>) {
		let usage = tokens(ext::turn_usage(meta));
		let rate = ext::vibe::output_rate(meta);
		if usage.is_none() && rate.is_none() {
			return;
		}
		let trailing = self.items.len().checked_sub(1);
		if let Some(index) = self.live.or(trailing)
			&& let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(index)
		{
			turn.usage = usage.or(turn.usage);
			turn.rate = rate.or(turn.rate);
			*rev += 1;
		}
	}

	/// A piece of a user message that came while a turn runs. What repeats a
	/// prompt of this turn is held back until it says something else, so an
	/// agent that echoes prompts shows none twice.
	fn elsewhere(&mut self, piece: User) {
		if let Some(live) = self.live
			&& let Some(Item { entry: Entry::User(user), rev, .. }) =
				live.checked_sub(1).and_then(|i| self.items.get_mut(i))
			&& user.message.is_some()
			&& user.message == piece.message
		{
			user.join(piece);
			*rev += 1;
			return;
		}
		let user = match self.echo.take() {
			Some(mut held) if same_message(held.message.as_deref(), piece.message.as_deref()) => {
				held.join(piece);
				held
			},
			_ => piece,
		};
		match self.echoes(&user) {
			// The whole prompt: what follows is another message.
			Some("") => {},
			Some(_) => self.echo = Some(user),
			None => self.steer_user(user),
		}
	}

	/// What a prompt sent during this turn has beyond `user`, when `user` is
	/// its start; attachments alone repeat one that had some.
	fn echoes(&self, user: &User) -> Option<&str> {
		let from = self.submission.unwrap_or(self.items.len());
		let text = user.text.trim();
		self.items[from..]
			.iter()
			.find_map(|item| match &item.entry {
				Entry::User(sent) if sent.message.is_none() => {
					let left = sent.text.trim().strip_prefix(text)?;
					let attached = sent.images > 0 || !sent.attachments.is_empty();
					(!text.is_empty() || attached).then_some(left)
				},
				_ => None,
			})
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
		if self.waits != ext::CodexWait::default() && status.waiting == ext::CodexWait::default() {
			self.unblocked(now);
		}
		self.waits = status.waiting;
		if let Some(error) = status.error {
			if error.will_retry && self.live.is_some() {
				self.retry(codex_try(&error, now), now);
				return;
			}
			let (tone, text) = if error.will_retry {
				(
					Tone::Warning,
					stencil_i18n::tr!("transcript.retrying", error = error.message.as_str()),
				)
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
			self.codex_notice(
				Tone::Info,
				stencil_i18n::tr!("transcript.thread_closed").into_owned(),
				now,
			);
		}
		if status.archived && !self.codex_archive {
			self.codex_archive = true;
			self.codex_notice(
				Tone::Info,
				stencil_i18n::tr!("transcript.thread_archived").into_owned(),
				now,
			);
		}
	}

	/// `OpenCode`'s goal changed: that it is reached or waits for the user is
	/// noticed once.
	fn goal(&mut self, goal: Option<Goal>, now: u64) {
		if let Some(goal) = &goal
			&& self.session.goal.as_ref().map(|old| old.status) != Some(goal.status)
			&& let Some(title) = match goal.status {
				GoalStatus::Active => None,
				GoalStatus::Paused => Some(stencil_i18n::tr!("transcript.goal_paused")),
				GoalStatus::Complete => Some(stencil_i18n::tr!("transcript.goal_reached")),
			} {
			let description = goal
				.reason
				.clone()
				.or_else(|| Some(goal.objective.clone()).filter(|it| !it.is_empty()));
			let notice = Notice { tone: Tone::Info, title: title.into_owned(), description };
			self.push_block(Block::Notice(notice), now);
		}
		self.session.goal = goal;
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
		self.retried();
		let index = self.turn_index(now);
		let item = &mut self.items[index];
		item.rev += 1;
		let Entry::Turn(turn) = &mut item.entry else {
			unreachable!("turn_index returns a turn");
		};
		turn.first.get_or_insert(now);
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
			acp::ContentBlock::Audio(audio) => {
				let recording = Attachment::of_audio(&audio, self.clips.as_ref());
				self.push_block(Block::Attachment(recording), now);
				return;
			},
			_ => return,
		};
		// Copilot's own line about the retry it just told of.
		let repeats = "Info: Request failed due to a transient API error. Retrying";
		if text.is_empty() || (self.retrying.is_some() && text.starts_with(repeats)) {
			return;
		}
		// Claude sends the answer to its own `/context` twice, as two messages.
		let command = self.submission.is_some_and(|index| {
			self
				.user_text(index)
				.is_some_and(|text| text.starts_with('/'))
		});
		if let Some(at) = compacts_at(&text) {
			self.session.compacts = Some(Compacts::At(at));
		}
		self.with_turn(now, |turn, _| {
			end_thinking(turn, now);
			let same = same_message(turn.message.as_deref(), message.as_deref());
			if command
				&& !same
				&& matches!(turn.blocks.last(), Some(Block::Text(last, _)) if last.trim() == text.trim())
			{
				return;
			}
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
	fn sub_chunk(&mut self, parent: &str, content: acp::ContentBlock, thought: bool, now: u64) {
		if assistant_only(&content) {
			return;
		}
		let acp::ContentBlock::Text(t) = content else {
			return;
		};
		if t.text.is_empty() {
			return;
		}
		let range = self.with_tool(parent, |tool| {
			let text = if thought {
				&mut tool.thought
			} else {
				&mut tool.said
			};
			let start = text.len();
			text.push_str(&t.text);
			start..text.len()
		});
		if let Some(range) = range
			&& let Some(stream) = self.stream_mut(parent)
		{
			stream.chunk(range, thought, now);
		}
	}
}

/// The card state of a subagent's `subagent_update.state`: (status, note);
/// `None` keeps the card's (`unknown`, custom states).
const fn subagent_status(state: &acp::StateUpdate) -> Option<(ToolStatus, Option<&'static str>)> {
	match state {
		acp::StateUpdate::Running(_) => Some((ToolStatus::Running, None)),
		acp::StateUpdate::RequiresAction(_) => Some((ToolStatus::Running, Some(NEEDS_INPUT))),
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
fn read_plan(uri: &str) -> Option<String> {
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
	Some(String::from_utf8_lossy_owned(bytes))
}

/// The absolute path a local `file://` URI names (`%XX` escapes decoded).
pub fn local_path(uri: &str) -> Option<String> {
	let rest = uri.strip_prefix("file://")?;
	let rest = rest.strip_prefix("localhost").unwrap_or(rest);
	let path = rest.split(['?', '#']).next().unwrap_or(rest);
	if !path.starts_with('/') {
		return None;
	}
	let path = stencil_encoding::percent::decode_str(path)?;
	#[cfg(windows)]
	if path.as_bytes().get(2..4) == Some(b":/") {
		return Some(path[1..].to_owned());
	}
	Some(path.into_owned())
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

/// The most characters of a session's name taken from a prompt.
const NAME_MAX: usize = 72;

/// The first sentence of `text`'s first line, cut at a word when it is
/// long; `None` when blank.
pub fn first_sentence(text: &str) -> Option<String> {
	let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
	let mut chars = line.char_indices().peekable();
	let mut end = line.len();
	while let Some((_, c)) = chars.next() {
		let next = chars.peek().copied();
		let stops = matches!(c, '。' | '！' | '？')
			|| matches!(c, '.' | '!' | '?') && next.is_some_and(|(_, c)| c.is_whitespace());
		if stops {
			end = next.map_or(line.len(), |(at, _)| at);
			break;
		}
	}
	let sentence = &line[..end];
	let Some((cut, _)) = sentence.char_indices().nth(NAME_MAX) else {
		return Some(sentence.to_owned());
	};
	let head = &sentence[..cut];
	let head = head
		.rsplit_once(char::is_whitespace)
		.map_or(head, |(kept, _)| kept);
	Some(format!("{}…", head.trim_end()))
}

/// `turn`'s plans: its `plan` checklists, then its shown `plan_update`
/// checklists, the latest first.
fn plans_of(turn: &Turn) -> impl Iterator<Item = &[acp::PlanEntry]> {
	let lists = turn.blocks.iter().rev().filter_map(|block| match block {
		Block::Plan(entries) => Some(&entries[..]),
		_ => None,
	});
	let docs = turn.blocks.iter().rev().filter_map(|block| match block {
		Block::PlanDoc(PlanDoc { body: PlanBody::Items(entries), removed: false, .. }) => {
			Some(&entries[..])
		},
		_ => None,
	});
	lists.chain(docs)
}

/// The model that did most of the turn `quota` counts and the `chosen` one
/// (its value and name), when the chosen one had no part in it. A subagent on
/// another model beside it is no surprise.
fn other_model(quota: &Quota, chosen: &[String; 2]) -> Option<(String, String)> {
	let [value, name] = chosen;
	let fits = |model: &str| crate::activity::same_model(model, [value, name]);
	if quota.models.iter().any(|used| fits(&used.model)) {
		return None;
	}
	let most = quota.models.iter().max_by_key(|used| used.total)?;
	let chosen = if name.is_empty() { value } else { name };
	Some((most.model.clone(), chosen.clone()))
}

/// How full the context gets (0 to 1) before Claude compacts it, from its
/// `/context` report: all but the share its `Autocompact buffer` row keeps.
fn compacts_at(report: &str) -> Option<f64> {
	if !report.trim_start().starts_with("## Context Usage") {
		return None;
	}
	let row = report
		.lines()
		.find(|line| line.contains("| Autocompact buffer |"))?;
	let share = row.trim().trim_end_matches('|').rsplit('|').next()?;
	let kept: f64 = share.trim().strip_suffix('%')?.parse().ok()?;
	(0.0..100.0).contains(&kept).then_some(1.0 - kept / 100.0)
}

/// Codex's `Reconnecting... 2/5`: which retry of how many, and why.
fn codex_try(error: &ext::CodexError, now: u64) -> Try {
	let count = error
		.message
		.rsplit(' ')
		.next()
		.and_then(|last| last.split_once('/'))
		.and_then(|(n, of)| Some((n.parse().ok()?, of.parse().ok()?)));
	Try {
		attempt: count.map(|(n, _)| n),
		of:      count.map(|(_, of)| of),
		reason:  error.details.as_ref().unwrap_or(&error.message).clone(),
		at:      now,
		until:   None,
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
		"background_notification" | "background" => {
			stencil_i18n::tr!("transcript.background").into_owned()
		},
		"goal" => stencil_i18n::tr!("transcript.goal").into_owned(),
		"" => stencil_i18n::tr!("transcript.agent").into_owned(),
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

/// How Antigravity's `read_file` answers for an image: the model sees it, the
/// client only gets `Showing binary file of type image/png (…)`.
const LOOKED_AT_IMAGE: &str = "Showing binary file of type image/";

/// The largest SVG Tern draws (`docs/src/elements/data.md`).
const DRAWN_SVG_MAX: usize = 256 << 10;

/// Uploads the images of tool content: `image` items, and `resource_link`s
/// naming a local image file (read from disk, up to [`LINKED_IMAGE_MAX`]);
/// (content index, blob id) in order. `read` is the file a read call read
/// ([`read_image`]): it stands in for the first `image` item when Tern draws
/// it, as agents send the model a re-encoded copy (rescaled, recompressed,
/// sometimes flattened), and for the text Antigravity sends instead of one
/// ([`LOOKED_AT_IMAGE`]).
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
				acp::ContentBlock::Text(text) if text.text.starts_with(LOOKED_AT_IMAGE) => read
					.take()
					.and_then(drawn_image)
					.and_then(|(bytes, mime)| blob(bytes, mime)),
				acp::ContentBlock::Image(image) => read
					.take()
					.and_then(drawn_image)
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
/// `file_path` / `path` input (`Path` for Antigravity): an absolute path
/// [`image_mime`] knows. `None` on replay (`live` false), as the file may
/// have changed since.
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
		.or_else(|| input?.get("path")?.as_str().map(Path::new))
		.or_else(|| input?.get("Path")?.as_str().map(Path::new))?;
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

/// The image file at `path`, if Tern draws it ([`local_image`],
/// [`drawable`]).
fn drawn_image(path: &Path) -> Option<(Vec<u8>, &'static str)> {
	local_image(path).filter(|(bytes, mime)| drawable(bytes, mime))
}

/// Whether Tern draws `bytes` of type `mime`: a raster image it can shrink
/// ([`Format::shrinks`]), or an SVG of at most [`DRAWN_SVG_MAX`] bytes.
fn drawable(bytes: &[u8], mime: &str) -> bool {
	if mime == FileType::Svg.mime() {
		return bytes.len() <= DRAWN_SVG_MAX;
	}
	let info = stencil_image::info(bytes).or_else(|_| {
		FileType::from_mime(mime)
			.and_then(Format::from_file_type)
			.ok_or(())
			.and_then(|format| stencil_image::read_info(format, bytes).map_err(|_| ()))
	});
	info.is_ok_and(|info| info.format.shrinks(info.width, info.height))
}

/// The MIME type of an absolute image file path, by extension.
fn image_mime(path: &Path) -> Option<&'static str> {
	if !path.is_absolute() {
		return None;
	}
	let kind = FileType::from_path(path)?;
	stencil_image::is_picture_type(kind.unwrapped().unwrap_or(kind)).then_some(kind.mime())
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

/// Who said what in `items`: the prompts and the text of the replies.
fn said(items: &[Item]) -> impl Iterator<Item = Said> {
	items
		.iter()
		.flat_map(|item| {
			let (user, blocks): (_, &[Block]) = match &item.entry {
				Entry::User(user) => (Some((Speaker::User, user.text.as_str())), &[]),
				Entry::Turn(turn) => (None, &turn.blocks),
				_ => (None, &[]),
			};
			user
				.into_iter()
				.chain(blocks.iter().filter_map(|block| match block {
					Block::Text(text, _) => Some((Speaker::Agent, text.as_str())),
					_ => None,
				}))
		})
		.filter(|(_, text)| !text.is_empty())
		.map(|(by, text)| Said { by, text: text.to_owned() })
}

/// A turn's text blocks, trimmed, one paragraph each; `None` without any.
fn turn_text(turn: &Turn) -> Option<String> {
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
}

/// ClaudeKit advertises the same skill as both `ck:name` and `ck-name`.
/// Prefer the namespaced spelling only if it exists. Carry flags from both
/// descriptions into the argument hint before reducing each to one line.
fn commands(mut commands: Vec<acp::AvailableCommand>) -> Vec<acp::AvailableCommand> {
	let mut aliases = HashMap::new();
	for c in &commands {
		if let Some(name) = c.name.strip_prefix("ck:") {
			aliases.insert(name.to_owned(), String::new());
		}
	}
	commands.retain(|c| {
		if let Some(alias) = c.name.strip_prefix("ck-").and_then(|n| aliases.get_mut(n)) {
			alias.clone_from(&c.description);
			return false;
		}
		true
	});
	for command in &mut commands {
		let other = command
			.name
			.strip_prefix("ck:")
			.and_then(|n| aliases.get(n));
		let description = &mut command.description;
		if description.trim().is_empty()
			&& let Some(alias) = other
		{
			description.clone_from(alias);
		}
		let mut hint = match &command.input {
			Some(acp::AvailableCommandInput::Unstructured(input)) => {
				input.hint.split_whitespace().collect::<Vec<_>>().join(" ")
			},
			None => String::new(),
			_ => continue,
		};
		let mut flags = Vec::new();
		for text in std::iter::once(description.as_str()).chain(other.map(String::as_str)) {
			for word in text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_')) {
				if let Some(flag) = word.strip_prefix("--")
					&& flag.starts_with(|c: char| c.is_ascii_alphabetic())
					&& !flags.contains(&word)
					&& !hint.split_whitespace().any(|w| w == word)
				{
					flags.push(word);
				}
			}
		}
		for flag in flags {
			if !hint.is_empty() {
				hint.push(' ');
			}
			hint.push_str(flag);
		}
		if !hint.is_empty() {
			command.input = Some(acp::AvailableCommandInput::Unstructured(
				acp::UnstructuredCommandInput::new(hint),
			));
		}
		let line = description
			.trim()
			.lines()
			.next()
			.unwrap_or_default()
			.trim_end();
		if line.len() != description.len() {
			*description = line.to_owned();
		}
	}
	commands
}

/// The tokens of a turn from its quota, when its `usage` had none.
fn quota_tokens(quota: &Quota) -> Option<Tokens> {
	(quota.total > 0).then_some(Tokens {
		total:       quota.total,
		input:       quota.input,
		output:      quota.output,
		cache_read:  quota.cached,
		cache_write: quota.written,
		reasoning:   quota.reasoning,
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
			"claudeCode"
				if let (Some(Value::Object(old)), Value::Object(new)) =
					(tool.meta.get_mut(key), value) =>
			{
				old.extend(new.iter().map(|(k, v)| (k.clone(), v.clone())));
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
		let buf = tool.term.get_or_insert_default();
		if let Some(id) = id_of(info) {
			buf.id = id;
		}
	}
	if let Some(out) = meta.get("terminal_output") {
		let buf = tool.term.get_or_insert_default();
		if let Some(id) = id_of(out) {
			buf.id = id;
		}
		if let Some(data) = out.get("data").and_then(Value::as_str) {
			buf.output.push_str(data);
		}
	}
	if let Some(exit) = meta.get("terminal_exit") {
		let buf = tool.term.get_or_insert_default();
		buf.ended = true;
		buf.exit = exit
			.get("exit_code")
			.and_then(Value::as_i64)
			.and_then(|c| i32::try_from(c).ok())
			.or(buf.exit);
	}
}

/// `PromptResponse.usage` (`{totalTokens, inputTokens, outputTokens}`).
fn tokens(usage: Option<&Value>) -> Option<Tokens> {
	let usage = usage?;
	let n = |k: &str| usage.get(k).and_then(Value::as_u64);
	let input = n("inputTokens").unwrap_or(0);
	let output = n("outputTokens").unwrap_or(0);
	let cache_read = n("cachedReadTokens").unwrap_or(0);
	let cache_write = n("cachedWriteTokens").unwrap_or(0);
	let total = n("totalTokens").unwrap_or(input + output + cache_read + cache_write);
	let reasoning = n("thoughtTokens").unwrap_or(0);
	(total > 0).then_some(Tokens { total, input, output, cache_read, cache_write, reasoning })
}
