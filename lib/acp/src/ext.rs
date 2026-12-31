//! Vendor extensions agents speak beyond the schema.
//!
//! Both adapters (claude-agent-acp, codex-acp):
//!
//! - Steering: the `_session/steering` request `{sessionId, prompt, _meta:
//!   {steering: {idleBehavior}}}` answered with `{outcome}`; advertised by
//!   `InitializeResponse._meta.steering.supported`.
//! - Account status: the `_auth/status_update` notification `{authStatus:
//!   {kind, label, detail?, account?, vendor?}}`.
//! - Quota: `session/prompt` results carry `_meta.quota: {token_count:
//!   {totalTokens, …}, model_usage: [{model, token_count}]}`.
//! - Rate limits: Claude's `usage_update._meta["_claude/rateLimit"]` `{status,
//!   rateLimitType?, utilization?, resetsAt?, unifiedWindows?: {<window>:
//!   {status?, utilization?, resetsAt?}}}`. Agents that advertise
//!   `agentCapabilities.quota` also answer `quota/status` and push
//!   `quota/status_update` ([`QuotaStatus`], ACP unstable), and fail a prompt
//!   over the limit with -32003 ([`QuotaExceeded`]).
//! - Tokens per model call: `token_usage` updates ([`CallUsage`]), only for
//!   clients that declare `session.tokenUsage`.
//! - Auto-compaction: Claude's `usage_update._meta.claudeCode.autoCompact`
//!   `{enabled, threshold}` ([`auto_compact`]).
//! - Subagents: `session/update`s tagged `subagent_spawned`
//!   `{subagentSessionId, name, task, prompt?}` and `subagent_state_update`
//!   `{subagentSessionId, state}` on the owner session.
//! - Claude's own turns: `_claude/sdkMessage` `{sessionId, message}` carries
//!   the Claude Code messages a session asked for ([`claude_turns_meta`],
//!   [`ClaudeMessage`]).
//! - API keys: auth methods carrying `_meta["api-key"]` take a key in
//!   `authenticate._meta["api-key"]` ([`ApiKeyPrompt`]; Gemini too).
//! - Fork points: `session/fork._meta.jetbrains.air.fork {version: 1,
//!   messageId, messageFingerprint?, messageOccurrence?}` forks up to a message
//!   ([`fork_meta`], [`fingerprint`]); both read it from any client.
//!
//! ACP beyond the schema crate:
//!
//! - Session cursors: `cursor_update` session updates announce the positions
//!   `session/fork` takes as its `cursorId` ([`Cursor`]), to a client that
//!   declared `session.cursors`.
//!
//! Other agents:
//!
//! - Claude's own messages beside the usual updates: [`claude`].
//! - Cursor's `cursor/*` requests and notifications: [`cursor`].
//! - Copilot, Mistral Vibe and `OpenCode`: [`copilot`], [`vibe`], [`opencode`].
//! - The legacy `models` state and `session/set_model` (Gemini, Qwen,
//!   Antigravity, Grok): [`legacy`].
//! - Codex without AIR: `session_info_update._meta.codex` ([`CodexStatus`]).
//! - Agents on an older ACP schema: `plan_update`s naming a file
//!   ([`PlanFile`]).
//! - Qwen: `_qwencode/start_turn` / `_qwencode/end_turn` around turns it starts
//!   itself ([`AgentTurn`]), `agentCapabilities._meta.imageCapability`
//!   ([`ImageLimits`]).
//! - fast-agent: `_meta.parentToolCallId` ([`parent_tool_call`]) and
//!   `_meta["openhands.dev/metrics"].status_line` ([`status_line`]).
//! - `OpenCode`: its subagents' sessions ([`opencode`]).
//! - Kimi, Qwen: auth methods in an error's `data.authMethods`
//!   ([`error_auth_methods`]).
//! - Antigravity: its step list as `update_steps` tool calls ([`steps`]),
//!   steering by another `session/prompt` ([`prompt_steering`]), and AIR's fork
//!   points by `messageId` alone, from 1.6.0 ([`cut`]).
//! - Mistral Vibe: `session/fork._meta.messageId` forks after the turn of that
//!   user message ([`prompt_fork_meta`], [`cut`]).
//! - `OpenCode`: the folder a session belongs to in the error refusing it
//!   elsewhere ([`session_folder`]), and `session/list` entries tagged
//!   `_meta["opencode/child-session"]` ([`child_session`]).
//!
//! Parsing is lenient: unknown strings and missing optional fields degrade
//! to `None` (or [`AuthKind::Other`]) instead of failing.

pub mod claude;
pub mod copilot;
pub mod cursor;
pub mod legacy;
pub mod opencode;
pub mod vibe;

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{RpcError, acp, catalog::CODEX_ADAPTER, news::Version};

/// `value[key]` as an owned string; `None` when absent or not a string.
fn text(value: &Value, key: &str) -> Option<String> {
	value.get(key)?.as_str().map(str::to_owned)
}

/// `value[key]`, an RFC 3339 time, in Unix seconds; `None` when absent or
/// not one.
fn time(value: &Value, key: &str) -> Option<i64> {
	let at: jiff::Timestamp = value.get(key)?.as_str()?.parse().ok()?;
	Some(at.as_second())
}

/// The first Antigravity release trusted to cut `session/fork` at a message.
/// 1.5.28 introduced it, but until 1.6.0 it could fail on a session configured
/// before its first prompt, as a saved model does.
const ANTIGRAVITY_CUT: (u64, u64, u64) = (1, 6, 0);

/// What a copy keeps when `session/fork` names a message to cut at.
///
/// ACP's fork capability alone copies the whole session, and an agent that
/// doesn't know the message's `_meta` would do so too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
	/// The session up to an answer's message ([`fork_meta`]): the calls its
	/// turn made after it are dropped (Claude).
	Message,
	/// The session up to the end of the turn holding an answer's message
	/// ([`fork_meta`]; Codex, Antigravity).
	Turn,
	/// The session up to the end of the turn a user message started
	/// ([`prompt_fork_meta`]; Mistral Vibe).
	Prompt,
}

/// How the agent's `session/fork` cuts, for one whose launch doesn't say so
/// ([`Launch::cut`](crate::catalog::Launch::cut)).
///
/// These agents advertise only the plain fork. Antigravity's version decides;
/// every Vibe that forks reads the message, or refuses.
pub fn cut(init: &acp::InitializeResponse) -> Option<Cut> {
	let info = init.agent_info.as_ref()?;
	match info.name.as_str() {
		ANTIGRAVITY => Version::parse(&info.version)
			.is_some_and(|v| (v.major, v.minor, v.patch) >= ANTIGRAVITY_CUT)
			.then_some(Cut::Turn),
		VIBE => Some(Cut::Prompt),
		_ => None,
	}
}

/// The folder a session belongs to, when `err` refuses to load or resume it
/// under another: `OpenCode`'s `-32602` with `data: {sessionId, cwd,
/// directory}`. `None` for any other error.
pub fn session_folder(err: &RpcError) -> Option<&str> {
	if err.code != RpcError::INVALID_PARAMS {
		return None;
	}
	let data = err.data.as_ref()?;
	data.get("cwd")?;
	data.get("directory")?.as_str()
}

/// Whether a `session/list` entry is a subagent's session (`OpenCode` lists
/// them beside the user's own).
pub fn child_session(info: &acp::SessionInfo) -> bool {
	info
		.meta
		.as_ref()
		.is_some_and(|meta| meta.contains_key("opencode/child-session"))
}

/// `_session/steering` (request).
pub const STEERING: &str = "_session/steering";

/// Some adapters advertise steering on the capabilities object itself.
pub fn steering(init: &acp::InitializeResponse) -> bool {
	[init.meta.as_ref(), init.agent_capabilities.meta.as_ref()]
		.into_iter()
		.flatten()
		.find_map(|meta| meta.get("steering"))
		.and_then(|steering| steering.get("supported"))
		.and_then(Value::as_bool)
		.unwrap_or(false)
}

/// Antigravity's `usage_update._meta.antigravity.turnUsage`: the turn's
/// tokens so far, in the shape of `PromptResponse.usage`. Each update holds
/// the whole turn, not one more call of it.
pub fn turn_usage(meta: Option<&acp::Meta>) -> Option<&Value> {
	meta?.get("antigravity")?.get("turnUsage")
}

/// Antigravity's `agentInfo.name` (`agy acp`).
pub const ANTIGRAVITY: &str = "Antigravity ACP Server";

/// Mistral Vibe's `agentInfo.name` (`vibe-acp`).
const VIBE: &str = "@mistralai/mistral-vibe";

/// Whether the agent steers its running turn with another `session/prompt`.
///
/// Antigravity, which advertises nothing for it, answers the prompt before
/// `end_turn` at once and carries the turn on under the new one.
pub fn prompt_steering(init: &acp::InitializeResponse) -> bool {
	init
		.agent_info
		.as_ref()
		.is_some_and(|info| info.name == ANTIGRAVITY)
}

/// Whether commands steer the running turn instead of waiting for it to end.
///
/// Codex's `_session/steering` passes the text to the model unparsed, so its
/// commands wait for the turn to end. Other agents handle the command.
pub fn steers_commands(init: &acp::InitializeResponse) -> bool {
	init
		.agent_info
		.as_ref()
		.is_none_or(|info| info.name != CODEX_ADAPTER)
}

/// Built-ins of codex-acp 2.13.0 (`getBuiltinCommands`). In ACP v1 the
/// adapter publishes them asynchronously, after it finishes listing skills.
pub fn codex_builtin(name: &str) -> bool {
	const BUILTINS: &[&str] = &[
		"plan",
		"mcp",
		"skills",
		"status",
		"review",
		"review-branch",
		"review-commit",
		"compact",
		"goal",
		"rename",
		"logout",
	];
	BUILTINS.iter().any(|c| c.eq_ignore_ascii_case(name))
}

/// `_session/steering` params: `{sessionId, prompt, _meta: {steering:
/// {idleBehavior: "promptRequired"}}}`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerRequest {
	/// The session whose running turn takes the input.
	session_id: acp::SessionId,
	/// What to inject.
	pub prompt: Vec<acp::ContentBlock>,
	/// Asks for `promptRequired` instead of a detached turn when idle.
	#[serde(rename = "_meta")]
	meta:       Value,
}

impl SteerRequest {
	/// Steers `session`'s running turn with `prompt`.
	pub fn new(session: acp::SessionId, prompt: Vec<acp::ContentBlock>) -> Self {
		Self {
			session_id: session,
			prompt,
			meta: json!({ "steering": { "idleBehavior": "promptRequired" } }),
		}
	}
}

/// The `_session/steering` answer's `outcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SteerOutcome {
	/// Joined the running turn.
	Injected,
	/// No turn was running; the agent started a detached one.
	StartedNewTurn,
	/// No turn was running; send it as `session/prompt` instead.
	PromptRequired,
	/// The agent could not steer.
	Failed,
}

impl SteerOutcome {
	/// The outcome of a `_session/steering` result; `None` when unrecognized.
	pub fn parse(result: &Value) -> Option<Self> {
		match result.get("outcome")?.as_str()? {
			"injected" => Some(Self::Injected),
			"startedNewTurn" => Some(Self::StartedNewTurn),
			"promptRequired" => Some(Self::PromptRequired),
			"failed" => Some(Self::Failed),
			_ => None,
		}
	}
}

/// `_auth/status_update`'s `authStatus`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AuthStatus {
	/// How the agent is signed in.
	pub kind:    AuthKind,
	/// What to show ("Claude Max", "Not logged in").
	pub label:   String,
	/// A secondary line (key helper, gateway host).
	#[serde(default)]
	pub detail:  Option<String>,
	/// The signed-in account.
	#[serde(default)]
	pub account: Option<Account>,
	/// The provider behind the account.
	#[serde(default)]
	pub vendor:  Option<String>,
}

/// How an agent is signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
	/// A subscription account.
	Account,
	/// An API key.
	ApiKey,
	/// A custom model gateway.
	Gateway,
	/// A cloud provider (Bedrock, Vertex).
	External,
	/// Signed out.
	None,
	/// A kind this client doesn't know.
	#[serde(other)]
	Other,
}

/// A signed-in account.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Account {
	/// The account's email.
	#[serde(default)]
	pub email:        Option<String>,
	/// Its organization.
	#[serde(default)]
	pub organization: Option<String>,
	/// Its plan ("max", "plus").
	#[serde(default)]
	pub plan:         Option<String>,
}

/// `PromptResponse._meta.quota` (`token_count` + `model_usage`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quota {
	/// All tokens of the turn's main loop.
	pub total:     u64,
	/// Input tokens.
	pub input:     u64,
	/// Cached input tokens.
	pub cached:    u64,
	/// Input tokens written to the cache.
	pub written:   u64,
	/// Output tokens.
	pub output:    u64,
	/// Reasoning output tokens.
	pub reasoning: u64,
	/// Per-model totals, subagents and compaction included.
	pub models:    Vec<ModelUsage>,
}

/// One model's share of a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelUsage {
	/// The model id.
	pub model: String,
	/// Its total tokens.
	pub total: u64,
}

impl Quota {
	/// From the whole `session/prompt` result JSON.
	pub fn from_response(result: &Value) -> Option<Self> {
		let quota = result.pointer("/_meta/quota")?;
		let count = quota.get("token_count").filter(|count| count.is_object())?;
		let tokens = |key: &str| count.get(key).and_then(Value::as_u64).unwrap_or(0);
		let models = quota
			.get("model_usage")
			.and_then(Value::as_array)
			.into_iter()
			.flatten()
			.filter_map(|usage| {
				Some(ModelUsage {
					model: usage.get("model")?.as_str()?.to_owned(),
					total: usage
						.pointer("/token_count/totalTokens")
						.and_then(Value::as_u64)
						.unwrap_or(0),
				})
			})
			.collect();
		Some(Self {
			total: tokens("totalTokens"),
			input: tokens("inputTokens"),
			cached: tokens("cachedInputTokens"),
			// Codex's name, then Claude's.
			written: tokens("cacheWriteInputTokens").max(tokens("cachedWriteTokens")),
			output: tokens("outputTokens"),
			reasoning: tokens("reasoningOutputTokens"),
			models,
		})
	}
}

/// The tokens of one model call: a `token_usage` update
/// ([`acp::TokenUsage`]).
///
/// The update's `inputTokens` counts cached input too, unlike
/// `PromptResponse.usage` and [`Quota`]; here `input` leaves it out, so calls
/// add up to their turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallUsage {
	/// The model called; Codex doesn't say.
	pub model:       Option<String>,
	/// All tokens: input, cached or not, and output.
	pub total:       u64,
	/// Input tokens neither read from nor written to the cache.
	pub input:       u64,
	/// Input tokens read from the cache.
	pub cache_read:  u64,
	/// Input tokens written to the cache.
	pub cache_write: u64,
	/// Output tokens, `reasoning` included.
	pub output:      u64,
	/// Output tokens spent on reasoning.
	pub reasoning:   u64,
}

impl From<acp::TokenUsage> for CallUsage {
	fn from(call: acp::TokenUsage) -> Self {
		let usage = call.usage;
		let cache_read = usage.cached_read_tokens.unwrap_or(0);
		let cache_write = usage.cached_write_tokens.unwrap_or(0);
		Self {
			model: call.model,
			total: usage.total_tokens,
			input: usage
				.input_tokens
				.unwrap_or(0)
				.saturating_sub(cache_read)
				.saturating_sub(cache_write),
			cache_read,
			cache_write,
			output: usage.output_tokens.unwrap_or(0),
			reasoning: usage.thought_tokens.unwrap_or(0),
		}
	}
}

/// Claude's `usage_update._meta["_claude/rateLimit"]`.
#[derive(Clone, Debug, PartialEq)]
pub struct RateLimit {
	/// Whether requests still go through.
	pub status:      LimitStatus,
	/// `rateLimitType`: `five_hour`, `seven_day`, ….
	pub window:      Option<String>,
	/// How much of the window is used, `0..=1`.
	pub utilization: Option<f64>,
	/// When the window resets, Unix seconds.
	pub resets_at:   Option<i64>,
}

/// A rate limit's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitStatus {
	/// Under the limit.
	Allowed,
	/// Close to the limit (`allowed_warning`).
	Warning,
	/// Over the limit.
	Rejected,
}

impl LimitStatus {
	/// From a limit's `status`; `None` when it isn't a known one.
	fn parse(status: &Value) -> Option<Self> {
		match status.as_str()? {
			"allowed" => Some(Self::Allowed),
			"allowed_warning" => Some(Self::Warning),
			"rejected" => Some(Self::Rejected),
			_ => None,
		}
	}
}

impl RateLimit {
	/// From a `usage_update`'s `_meta`: the limit the event is about, then the
	/// other plan windows (`five_hour`, `seven_day`) it lists in
	/// `unifiedWindows`. Limits with an unknown status are left out, and so is
	/// the event's own without one; a listed window without one is allowed.
	pub fn from_meta(meta: Option<&acp::Meta>) -> Vec<Self> {
		let Some(event) = meta.and_then(|meta| meta.get("_claude/rateLimit")) else {
			return Vec::new();
		};
		let window = |name: &str| {
			let entry = event.get("unifiedWindows")?.get(name)?.as_object()?;
			let status = match entry.get("status") {
				Some(status) => LimitStatus::parse(status)?,
				None => LimitStatus::Allowed,
			};
			Some(Self { window: Some(name.to_owned()), ..Self::read(entry, status) })
		};
		let mut limits = Vec::new();
		if let Some(entry) = event.as_object()
			&& let Some(status) = entry.get("status").and_then(LimitStatus::parse)
		{
			let mut limit = Self::read(entry, status);
			// The event may leave out what its window's own entry says.
			if let Some(own) = limit.window.as_deref().and_then(window) {
				limit.utilization = limit.utilization.or(own.utilization);
				limit.resets_at = limit.resets_at.or(own.resets_at);
			}
			limits.push(limit);
		}
		for name in ["five_hour", "seven_day"] {
			if limits.iter().all(|l| l.window.as_deref() != Some(name)) {
				limits.extend(window(name));
			}
		}
		limits
	}

	/// One limit object, in the given state.
	fn read(limit: &acp::Meta, status: LimitStatus) -> Self {
		Self {
			status,
			window: limit
				.get("rateLimitType")
				.and_then(Value::as_str)
				.map(str::to_owned),
			utilization: limit.get("utilization").and_then(Value::as_f64),
			resets_at: limit.get("resetsAt").and_then(Value::as_i64),
		}
	}
}

/// What Claude Code says of compacting the session by itself
/// ([`auto_compact`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoCompact {
	/// It doesn't.
	Off,
	/// It does once the context holds this many tokens.
	At(u64),
}

/// Whether Claude Code compacts the session by itself, and at how many
/// tokens, from a `usage_update`'s `_meta.claudeCode.autoCompact`. `None`
/// when it says neither: no such key, or one that is on without a positive
/// threshold.
pub fn auto_compact(meta: Option<&acp::Meta>) -> Option<AutoCompact> {
	let auto = meta?.get("claudeCode")?.get("autoCompact")?;
	if !auto.get("enabled")?.as_bool()? {
		return Some(AutoCompact::Off);
	}
	let tokens = auto.get("threshold")?.as_u64()?;
	(tokens > 0).then_some(AutoCompact::At(tokens))
}

/// `quota/status` (request): the account's quota snapshot ([`QuotaStatus`]).
pub const QUOTA_STATUS: &str = "quota/status";
/// `quota/status_update` (notification): a new quota snapshot, sent whenever
/// it changes.
pub const QUOTA_STATUS_UPDATE: &str = "quota/status_update";

/// A quota snapshot: ACP's unstable `quota/status` answer and
/// `quota/status_update` params.
///
/// It lists every pool the agent knows, in display order, such as a plan's
/// usage limits or a model's weekly limit. Each snapshot replaces the last
/// one whole.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaStatus {
	/// The pools, in display order.
	pub pools: Vec<QuotaPool>,
}

/// An allowance usage counts against, such as `Plan usage` or `Opus weekly`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaPool {
	/// `poolId`: a stable id, such as Claude's `plan` and `seven_day_opus` or
	/// Codex's `codex` and `credits`.
	pub id:     Option<String>,
	/// `label`: a display name.
	pub label:  Option<String>,
	/// `state`: whether requests can use it; `None` when absent or unknown.
	pub state:  Option<QuotaState>,
	/// `meters`, in display order.
	pub meters: Vec<QuotaMeter>,
}

/// Whether requests can use a [`QuotaPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaState {
	/// It has some left.
	Available,
	/// It is used up.
	Exhausted,
	/// The account doesn't have it.
	Unavailable,
}

/// One measurement of a [`QuotaPool`], such as its 5-hour or weekly window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaMeter {
	/// `meterId`: a stable id within its pool, such as Claude's `five_hour`
	/// or Codex's `primary`, `balance` and `spend_cap`.
	pub id:           Option<String>,
	/// `label`: a display name, such as `5-hour limit`.
	pub label:        Option<String>,
	/// `usedPercent`: how much of the limit is used, `0..=100` (more when
	/// over it).
	pub used_percent: Option<f64>,
	/// `used`, in `unit`s.
	pub used:         Option<f64>,
	/// `limit`, in `unit`s.
	pub limit:        Option<f64>,
	/// `remaining`, in `unit`s.
	pub remaining:    Option<f64>,
	/// `unit` of the three above: a currency code (`USD`) or a plain word
	/// (`credits`).
	pub unit:         Option<String>,
	/// `window`: the window's length as an ISO 8601 duration (`PT5H`,
	/// `P7D`).
	pub window:       Option<String>,
	/// `resetsAt`: when the window resets, Unix seconds.
	pub resets_at:    Option<i64>,
	/// `status` (`ok`, `warning`, `exceeded`); `None` when absent or unknown.
	pub status:       Option<LimitStatus>,
}

impl QuotaStatus {
	/// From a `quota/status` answer or `quota/status_update` params; `None`
	/// without a `pools` list. Pools and meters that aren't objects are
	/// skipped.
	pub fn parse(value: &Value) -> Option<Self> {
		let pools = value.get("pools")?.as_array()?;
		Some(Self { pools: pools.iter().filter_map(QuotaPool::parse).collect() })
	}
}

impl QuotaPool {
	fn parse(pool: &Value) -> Option<Self> {
		pool.as_object()?;
		let meters = pool
			.get("meters")
			.and_then(Value::as_array)
			.map_or(&[][..], Vec::as_slice);
		let state = match pool.get("state").and_then(Value::as_str) {
			Some("available") => Some(QuotaState::Available),
			Some("exhausted") => Some(QuotaState::Exhausted),
			Some("unavailable") => Some(QuotaState::Unavailable),
			_ => None,
		};
		Some(Self {
			id: text(pool, "poolId"),
			label: text(pool, "label"),
			state,
			meters: meters.iter().filter_map(QuotaMeter::parse).collect(),
		})
	}
}

impl QuotaMeter {
	/// Whether it only says what is left, such as Codex's credit balance:
	/// there is no limit to come near.
	pub const fn is_balance(&self) -> bool {
		self.remaining.is_some() && self.limit.is_none() && self.used_percent.is_none()
	}

	fn parse(meter: &Value) -> Option<Self> {
		meter.as_object()?;
		let status = match meter.get("status").and_then(Value::as_str) {
			Some("ok") => Some(LimitStatus::Allowed),
			Some("warning") => Some(LimitStatus::Warning),
			Some("exceeded") => Some(LimitStatus::Rejected),
			_ => None,
		};
		let number = |key: &str| meter.get(key).and_then(Value::as_f64);
		Some(Self {
			id: text(meter, "meterId"),
			label: text(meter, "label"),
			used_percent: number("usedPercent"),
			used: number("used"),
			limit: number("limit"),
			remaining: number("remaining"),
			unit: text(meter, "unit"),
			window: text(meter, "window"),
			resets_at: time(meter, "resetsAt"),
			status,
		})
	}
}

/// Mistral Vibe's `_account/read` (request, `{sessionId}`): the signed-in
/// plan and what is used of it ([`vibe_account`]).
pub const VIBE_ACCOUNT: &str = "_account/read";

/// The plan's name and quota in an `_account/read` answer. An account
/// without a Vibe plan (`budget: null`) has no pools.
pub fn vibe_account(result: &Value) -> (Option<String>, QuotaStatus) {
	let plan = result
		.get("plan")
		.and_then(|plan| text(plan, "title").or_else(|| text(plan, "name")));
	let Some(budget) = result.get("budget").filter(|budget| budget.is_object()) else {
		return (plan, QuotaStatus::default());
	};
	// Past its allowance, a pay-as-you-go account is billed instead of paused.
	let billed = budget.get("paygEnabled").and_then(Value::as_bool) == Some(true);
	let meter = |id: String, window: Option<&str>, value: &Value, resets: &str| {
		let used = value.get("usagePercentage").and_then(Value::as_f64)?;
		Some(QuotaMeter {
			label: window.is_none().then(|| id.clone()),
			id: Some(id),
			used_percent: Some(used),
			window: window.map(str::to_owned),
			resets_at: time(value, resets),
			status: (used >= 100.0).then_some(if billed {
				LimitStatus::Warning
			} else {
				LimitStatus::Rejected
			}),
			..QuotaMeter::default()
		})
	};
	let windows = budget.get("windows").and_then(Value::as_array);
	let meters = windows
		.into_iter()
		.flatten()
		.filter_map(|window| {
			let name = text(window, "name")?;
			let length = match name.as_str() {
				"day" => Some("P1D"),
				"week" => Some("P7D"),
				_ => None,
			};
			meter(name, length, window, "resetsAt")
		})
		.chain(meter("month".to_owned(), Some("P1M"), budget, "resetAt"))
		.collect();
	let pool = QuotaPool { id: Some("plan".to_owned()), label: plan.clone(), state: None, meters };
	(plan, QuotaStatus { pools: vec![pool] })
}

/// What a request failed on with [`RpcError::QUOTA_EXCEEDED`], as far as the
/// agent knows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuotaExceeded {
	/// `poolId`: the used-up [`QuotaPool`].
	pub pool:      Option<String>,
	/// `meterId`: its [`QuotaMeter`] over the limit.
	pub meter:     Option<String>,
	/// `resetsAt`: when a retry can pass, Unix seconds.
	pub resets_at: Option<i64>,
}

impl QuotaExceeded {
	/// From a request's error; `None` for other errors.
	pub fn from_error(error: &RpcError) -> Option<Self> {
		if error.code != RpcError::QUOTA_EXCEEDED {
			return None;
		}
		Some(error.data.as_ref().map_or_else(Self::default, |data| Self {
			pool:      text(data, "poolId"),
			meter:     text(data, "meterId"),
			resets_at: time(data, "resetsAt"),
		}))
	}
}

/// `sessionUpdate` tag of [`Subagent::Spawned`].
pub(crate) const SUBAGENT_SPAWNED: &str = "subagent_spawned";
/// `sessionUpdate` tag of [`Subagent::State`].
pub(crate) const SUBAGENT_STATE: &str = "subagent_state_update";

/// Adapter-private subagent lifecycle updates (`subagent_spawned`,
/// `subagent_state_update`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subagent {
	/// A subagent started; its updates arrive on session `id`.
	Spawned {
		/// The child's `subagentSessionId`.
		id:     String,
		/// Its display name.
		name:   String,
		/// What it was asked to do.
		task:   String,
		/// The full prompt, when the adapter sends it.
		prompt: Option<String>,
	},
	/// A subagent settled.
	State {
		/// The child's `subagentSessionId`.
		id:    String,
		/// How it ended.
		state: SubagentState,
	},
}

/// How a subagent ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubagentState {
	/// It finished.
	Completed,
	/// It failed.
	Failed,
	/// It was stopped.
	Cancelled,
	/// It was lost (replay of an unfinished child).
	Disconnected,
}

impl Subagent {
	/// From a `session/update`'s `update` object; `None` when it is not a
	/// well-formed subagent update (other tags, missing ids, unknown states).
	pub(crate) fn parse(update: &Value) -> Option<Self> {
		let text = |key: &str| update.get(key).and_then(Value::as_str).map(str::to_owned);
		let id = text("subagentSessionId")?;
		match update.get("sessionUpdate")?.as_str()? {
			SUBAGENT_SPAWNED => Some(Self::Spawned {
				id,
				name: text("name").unwrap_or_default(),
				task: text("task").unwrap_or_default(),
				prompt: text("prompt"),
			}),
			SUBAGENT_STATE => {
				let state = match update.get("state")?.as_str()? {
					"completed" => SubagentState::Completed,
					"failed" => SubagentState::Failed,
					"cancelled" => SubagentState::Cancelled,
					"disconnected" => SubagentState::Disconnected,
					_ => return None,
				};
				Some(Self::State { id, state })
			},
			_ => None,
		}
	}
}

/// `_meta.codex` on a `session_info_update` (Codex without AIR): one of the
/// thread's status, archival, closing or a turn error per update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexStatus {
	/// `threadStatus`'s kind (`idle`, `active`, `systemError`, …).
	pub thread:   Option<String>,
	/// What the `active` thread waits for (`threadStatus.activeFlags`);
	/// nothing in any other state.
	pub waiting:  CodexWait,
	/// The thread was closed.
	pub closed:   bool,
	/// The thread was archived.
	pub archived: bool,
	/// A turn failed.
	pub error:    Option<CodexError>,
}

/// What a Codex thread waits for; it can be both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodexWait {
	/// The user's approval (`waitingOnApproval`).
	pub approval: bool,
	/// The user's answer to a question (`waitingOnUserInput`).
	pub input:    bool,
}

/// A Codex turn error (`_meta.codex.error`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexError {
	/// What went wrong.
	pub message:    String,
	/// Why, in the server's words (`additionalDetails`).
	pub details:    Option<String>,
	/// Codex retries the turn on its own.
	pub will_retry: bool,
}

impl CodexStatus {
	/// From a `session_info_update`'s `_meta`; `None` without `codex` or
	/// when it carries none of the fields above.
	pub fn from_meta(meta: Option<&acp::Meta>) -> Option<Self> {
		let codex = meta?.get("codex")?;
		// `threadStatus` is `{type, activeFlags?}`; older Codex sent the bare
		// kind.
		let thread = codex.get("threadStatus").and_then(|status| {
			status
				.as_str()
				.or_else(|| status.get("type")?.as_str())
				.map(str::to_owned)
		});
		let mut waiting = CodexWait::default();
		let flags = codex
			.pointer("/threadStatus/activeFlags")
			.and_then(Value::as_array);
		for flag in flags.into_iter().flatten().filter_map(Value::as_str) {
			match flag {
				"waitingOnApproval" => waiting.approval = true,
				"waitingOnUserInput" => waiting.input = true,
				_ => {},
			}
		}
		let flag = |key: &str| codex.get(key).and_then(Value::as_bool);
		let (closed, archived) = (flag("closed"), flag("archived"));
		let error = codex.get("error").and_then(|error| {
			Some(CodexError {
				message:    text(error, "message")?,
				details:    text(error, "additionalDetails"),
				will_retry: error
					.get("willRetry")
					.and_then(Value::as_bool)
					.unwrap_or(false),
			})
		});
		if thread.is_none() && closed.is_none() && archived.is_none() && error.is_none() {
			return None;
		}
		Some(Self {
			thread,
			waiting,
			closed: closed.unwrap_or(false),
			archived: archived.unwrap_or(false),
			error,
		})
	}
}

/// A `plan_update` whose plan is a file (`plan: {type: "file", planId,
/// uri}`), which ACP's schema no longer has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanFile {
	/// `planId`: the plan it replaces.
	pub id:  String,
	/// Where the plan is.
	pub uri: String,
}

impl PlanFile {
	/// From a `session/update`'s `update` object; `None` when it is anything
	/// else.
	pub(crate) fn parse(update: &Value) -> Option<Self> {
		if update.get("sessionUpdate")?.as_str()? != "plan_update" {
			return None;
		}
		let plan = update.get("plan")?;
		if plan.get("type")?.as_str()? != "file" {
			return None;
		}
		Some(Self { id: text(plan, "planId")?, uri: text(plan, "uri")? })
	}
}

/// `_qwencode/start_turn`: Qwen starts a turn on its own (a background
/// notification or its goal). It comes as a request when Qwen waits for
/// admission: answer `{}` (or `{"accepted": false}` to defer the turn).
pub const QWEN_START_TURN: &str = "_qwencode/start_turn";
/// `_qwencode/end_turn` (notification): that turn ended.
pub const QWEN_END_TURN: &str = "_qwencode/end_turn";

/// Qwen's [`QWEN_START_TURN`] (`start` = true) / [`QWEN_END_TURN`]: a turn
/// no prompt of ours started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTurn {
	/// Whether the turn starts (or ends).
	pub start:  bool,
	/// Why it runs: `background_notification` or `goal`.
	pub source: String,
	/// How it ended (a stop reason); ends only.
	pub reason: Option<String>,
}

impl AgentTurn {
	/// From either method's params; `None` for other methods and without a
	/// `source`.
	pub fn parse(method: &str, params: &Value) -> Option<Self> {
		let start = match method {
			QWEN_START_TURN => true,
			QWEN_END_TURN => false,
			_ => return None,
		};
		Some(Self { start, source: text(params, "source")?, reason: text(params, "reason") })
	}
}

/// `_claude/sdkMessage` (notification): a Claude Code message the session
/// asked for with [`claude_turns_meta`].
pub const CLAUDE_SDK_MESSAGE: &str = "_claude/sdkMessage";

/// The `_meta` of a Claude session request that asks for the messages
/// [`ClaudeMessage`] reads.
///
/// AIR's `asyncTasks` capability reports Claude's own turns too, but declaring
/// it makes the adapter end every background subagent on `session/cancel`.
pub fn claude_turns_meta() -> acp::Meta {
	let mut meta = acp::Meta::new();
	meta.insert("claudeCode".to_owned(), json!({ "emitRawSDKMessages": claude::raw_messages() }));
	meta
}

/// A Claude Code message about where its turns start and end
/// ([`CLAUDE_SDK_MESSAGE`]). The turns of prompts and the ones Claude starts
/// itself send the same ones.
#[derive(Clone, Debug, PartialEq)]
pub enum ClaudeMessage {
	/// A cycle starts. It may have no work: its result is then a
	/// [`ClaudeMessage::Placeholder`].
	Init,
	/// Claude Code went from idle to running.
	Running,
	/// Claude Code went idle, after the result of its last cycle. Not sent
	/// between cycles, nor while background agents run.
	Idle,
	/// A cycle without a model call ended. Background tasks that finish
	/// together each get one, before or after the cycle that answers them.
	Placeholder,
	/// A cycle ended.
	Result {
		/// How: `end_turn`, `cancelled` or `error`.
		reason: &'static str,
		/// What the session cost so far, in USD. The adapter sends the same
		/// amount in the `usage_update` that follows.
		cost:   Option<f64>,
	},
}

impl ClaudeMessage {
	/// From the params of `method`; `None` for other methods and messages.
	pub fn parse(method: &str, params: &Value) -> Option<Self> {
		if method != CLAUDE_SDK_MESSAGE {
			return None;
		}
		let message = params.get("message")?;
		let field = |key: &str| message.get(key).and_then(Value::as_str);
		match (field("type")?, field("subtype")) {
			("system", Some("init")) => Some(Self::Init),
			("system", Some("session_state_changed")) => match field("state")? {
				"running" => Some(Self::Running),
				"idle" => Some(Self::Idle),
				_ => None,
			},
			("result", subtype) => {
				let error = message.get("is_error").and_then(Value::as_bool) == Some(true);
				if !error && message.get("num_turns").and_then(Value::as_u64) == Some(0) {
					return Some(Self::Placeholder);
				}
				let ended = field("terminal_reason");
				// Auto mode refusing calls it couldn't check flags work that ran to
				// its end, as the adapter's `isFailedResult` has it.
				let unchecked = subtype == Some("success")
					&& ended == Some("completed")
					&& message
						.get("permission_denials")
						.and_then(Value::as_array)
						.is_some_and(|denials| {
							denials
								.iter()
								.any(|denial| denial.get("auto_mode_unchecked").is_some())
						});
				let reason = if matches!(ended, Some("aborted_streaming" | "aborted_tools")) {
					"cancelled"
				} else if error && !unchecked {
					"error"
				} else {
					"end_turn"
				};
				Some(Self::Result {
					reason,
					cost: message.get("total_cost_usd").and_then(Value::as_f64),
				})
			},
			_ => None,
		}
	}
}

/// fast-agent's `_meta.parentToolCallId` on a tool call: the call (an agent
/// used as a tool) it runs under.
pub fn parent_tool_call(meta: Option<&acp::Meta>) -> Option<String> {
	meta?
		.get("parentToolCallId")?
		.as_str()
		.filter(|id| !id.is_empty())
		.map(str::to_owned)
}

/// fast-agent's `_meta["openhands.dev/metrics"].status_line` ("12,345 in,
/// 987 out, 3 tools (4.1%)") on a chunk or a prompt result.
pub fn status_line(meta: Option<&acp::Meta>) -> Option<String> {
	meta?
		.get("openhands.dev/metrics")?
		.get("status_line")?
		.as_str()
		.filter(|line| !line.trim().is_empty())
		.map(str::to_owned)
}

/// The `_meta` key of a plan entry [`steps`] made from a `skipped` or
/// `failed` step (statuses ACP's plan lacks): that status.
pub const STEP_STATUS: &str = "stepStatus";

/// The `_meta` key of a plan entry other entries block: their texts.
pub const BLOCKED_BY: &str = "blockedBy";

/// Antigravity's step list as the turn's plan entries.
///
/// An `update_steps` call (`name`) carries the whole list each time
/// (`rawInput.steps: [{title, status}]`, statuses `pending`, `in_progress`,
/// `done`, `skipped`, `failed`); a skipped or failed step is a pending entry
/// marked with [`STEP_STATUS`]. `None` for other calls and lists that don't
/// parse.
pub fn steps(name: Option<&str>, input: Option<&Value>) -> Option<Vec<acp::PlanEntry>> {
	if name != Some("update_steps") {
		return None;
	}
	input?
		.get("steps")?
		.as_array()?
		.iter()
		.map(|step| {
			let title = step.get("title")?.as_str()?;
			let given = step.get("status").and_then(Value::as_str);
			let status = match given {
				Some("in_progress") => acp::PlanEntryStatus::InProgress,
				Some("done") => acp::PlanEntryStatus::Completed,
				_ => acp::PlanEntryStatus::Pending,
			};
			let mut entry = acp::PlanEntry::new(title, acp::PlanEntryPriority::Medium, status);
			if let Some(other @ ("skipped" | "failed")) = given {
				entry.meta = Some(acp::Meta::from_iter([(STEP_STATUS.to_owned(), other.into())]));
			}
			Some(entry)
		})
		.collect()
}

/// Qwen's `agentCapabilities._meta.imageCapability{maxBytes,
/// maxImagesPerTurn}`: what a prompt's images may weigh; no limits when
/// absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageLimits {
	/// The most bytes one image may have (`maxBytes`).
	pub max_bytes:  Option<u64>,
	/// The most images one prompt may carry (`maxImagesPerTurn`).
	pub max_images: Option<usize>,
}

impl ImageLimits {
	/// From the `initialize` result.
	pub fn from_init(init: &acp::InitializeResponse) -> Self {
		let Some(image) = init
			.agent_capabilities
			.meta
			.as_ref()
			.and_then(|meta| meta.get("imageCapability"))
		else {
			return Self::default();
		};
		Self {
			max_bytes:  image.get("maxBytes").and_then(Value::as_u64),
			max_images: image
				.get("maxImagesPerTurn")
				.and_then(Value::as_u64)
				.and_then(|max| usize::try_from(max).ok()),
		}
	}
}

/// The auth methods an error carries in `data.authMethods` (Kimi, Qwen on a
/// -32000 from `session/new`); the ones that don't parse are skipped.
pub fn error_auth_methods(data: Option<&Value>) -> Vec<acp::AuthMethod> {
	data
		.and_then(|data| data.get("authMethods"))
		.and_then(Value::as_array)
		.into_iter()
		.flatten()
		.filter_map(|method| match acp::AuthMethod::deserialize(method) {
			Ok(method) => Some(method),
			Err(error) => {
				tracing::debug!(%error, %method, "skipped an error auth method that doesn't parse");
				None
			},
		})
		.collect()
}

/// What an API-key auth method asks for: methods whose `_meta["api-key"]`
/// is present (`{provider: "google"}` on Gemini's `gemini-api-key`,
/// `{provider: "openai"}` on Codex's `api-key`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiKeyPrompt {
	/// Whose key (`google`, `openai`).
	pub provider: Option<String>,
	/// What to tell the user about it: the meta's `hint` (or
	/// `instructions`), else the method's description.
	pub hint:     Option<String>,
	/// How the agent reads the key.
	shape:        KeyShape,
}

/// Where in `authenticate._meta["api-key"]` an agent reads the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyShape {
	/// The key itself: Gemini (`typeof meta["api-key"] === "string"`).
	Bare,
	/// `{apiKey}`: Codex (`meta["api-key"]?.apiKey`), and the guess for
	/// agents not known to read the bare key.
	Object,
}

impl ApiKeyPrompt {
	/// `None` unless `method` carries `_meta["api-key"]` (an object, or
	/// `true`).
	pub fn of(method: &acp::AuthMethod) -> Option<Self> {
		let api = method.meta()?.get("api-key")?;
		if !api.is_object() && api.as_bool() != Some(true) {
			return None;
		}
		let provider = text(api, "provider");
		let shape = if provider.as_deref() == Some("google") || &*method.id().0 == "gemini-api-key" {
			KeyShape::Bare
		} else {
			KeyShape::Object
		};
		let hint = text(api, "hint")
			.or_else(|| text(api, "instructions"))
			.or_else(|| method.description().map(str::to_owned));
		Some(Self { provider, hint, shape })
	}

	/// `authenticate` params for `method` carrying `key` in the shape the
	/// agent reads: `{methodId, _meta: {"api-key": "<key>"}}` (Gemini) or
	/// `{methodId, _meta: {"api-key": {apiKey: "<key>"}}}` (Codex).
	pub fn params(&self, method: &acp::AuthMethodId, key: &str) -> Value {
		let key = match self.shape {
			KeyShape::Bare => json!(key),
			KeyShape::Object => json!({ "apiKey": key }),
		};
		json!({ "methodId": method, "_meta": { "api-key": key } })
	}
}

/// `sha256:<hex>` of `text` (Claude's fork fingerprint): Claude hashes the
/// text of the whole assistant message (every entry with its API message
/// id), Codex an agent message item's text.
pub fn fingerprint(text: &str) -> String {
	let mut print = String::with_capacity(7 + 64);
	print.push_str("sha256:");
	for byte in Sha256::digest(text.as_bytes()) {
		let _ = write!(print, "{byte:02x}");
	}
	print
}

/// `_meta` for `session/fork` naming the fork point.
///
/// Its shape is `{jetbrains: {air: {fork: {version: 1, messageId,
/// messageFingerprint?, messageOccurrence?}}}}`. The adapters fork up to and
/// including message `message_id` (Claude's API message id or uuid, Codex's
/// item id, Antigravity's `step-<n>`); `fingerprint` ([`fingerprint`]) and the
/// 1-based `occurrence` among the messages with that fingerprint find it when
/// Claude's or Codex's adapter doesn't know the id.
pub fn fork_meta(
	message_id: &str,
	fingerprint: Option<&str>,
	occurrence: Option<u32>,
) -> acp::Meta {
	let mut fork = serde_json::Map::new();
	fork.insert(String::from("version"), json!(1));
	fork.insert(String::from("messageId"), json!(message_id));
	if let Some(fingerprint) = fingerprint {
		fork.insert(String::from("messageFingerprint"), json!(fingerprint));
	}
	if let Some(occurrence) = occurrence {
		fork.insert(String::from("messageOccurrence"), json!(occurrence));
	}
	let mut meta = acp::Meta::new();
	meta.insert(String::from("jetbrains"), json!({ "air": { "fork": fork } }));
	meta
}

/// `_meta` for a `session/fork` that ends with the turn of the user message
/// `message_id` (Mistral Vibe).
pub fn prompt_fork_meta(message_id: &str) -> acp::Meta {
	let mut meta = acp::Meta::new();
	meta.insert(String::from("messageId"), json!(message_id));
	meta
}

/// The `sessionUpdate` tag of a [`Cursor`].
pub const CURSOR_UPDATE: &str = "cursor_update";

/// A position in a session that `session/fork` can end a copy at: everything
/// the agent did before it is in the copy, nothing after it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
	/// Its id, the fork's `cursorId`.
	pub id: String,
	/// Where it is.
	pub at: Anchor,
}

/// What a [`Cursor`] is next to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Anchor {
	/// Right before the user message with this `messageId`.
	BeforeUser(String),
	/// Right after the agent message with this `messageId`.
	AfterMessage(String),
	/// Right after the thought with this `messageId`.
	AfterThought(String),
	/// Right after the call with this `toolCallId`.
	AfterTool(String),
	/// Right after the compaction with this `compactionId`.
	AfterCompaction(String),
}

impl Cursor {
	/// The cursor a `cursor_update` announces; `None` for one that a fork
	/// can't take, or at a place Tern doesn't know.
	pub fn parse(update: &Value) -> Option<Self> {
		update
			.pointer("/capabilities/fork")
			.filter(|fork| fork.is_object())?;
		let anchor = update.get("anchor")?;
		let at = match (anchor.get("type")?.as_str()?, anchor.get("position")?.as_str()?) {
			("user_message", "before") => Anchor::BeforeUser(text(anchor, "messageId")?),
			("agent_message", "after") => Anchor::AfterMessage(text(anchor, "messageId")?),
			("agent_thought", "after") => Anchor::AfterThought(text(anchor, "messageId")?),
			("tool_call", "after") => Anchor::AfterTool(text(anchor, "toolCallId")?),
			("compaction", "after") => Anchor::AfterCompaction(text(anchor, "compactionId")?),
			_ => return None,
		};
		Some(Self { id: text(update, "cursorId")?, at })
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn vibes_plan_reads_as_a_week_and_a_month() {
		let (plan, status) = vibe_account(&json!({
			"status": "ready",
			"plan": {"kind": "pro", "name": "pro", "title": "Vibe Pro"},
			"budget": {
				"usagePercentage": 104.0, "resetAt": "2026-12-31T00:00:00+00:00", "paygEnabled": false,
				"windows": [{"name": "week", "usagePercentage": 35.5, "resetsAt": null}],
			},
		}));
		assert_eq!(plan.as_deref(), Some("Vibe Pro"));
		let meters: Vec<_> = status.pools[0]
			.meters
			.iter()
			.map(|m| (m.window.as_deref(), m.used_percent, m.resets_at.is_some(), m.status))
			.collect();
		assert_eq!(meters, [
			(Some("P7D"), Some(35.5), false, None),
			(Some("P1M"), Some(104.0), true, Some(LimitStatus::Rejected)),
		]);
		let none = json!({"status": "unavailable", "plan": null, "budget": null});
		assert_eq!(vibe_account(&none), (None, QuotaStatus::default()));
	}

	#[test]
	fn fingerprints_text_like_the_adapters() {
		assert_eq!(
			fingerprint("abc"),
			"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
		);
		assert_eq!(
			fingerprint(""),
			"sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
		);
	}

	#[test]
	fn builds_the_fork_point_meta() {
		let full = fork_meta("msg_01", Some("sha256:ab"), Some(2));
		assert_eq!(
			Value::Object(full),
			json!({ "jetbrains": { "air": { "fork": { "version": 1, "messageId": "msg_01",
				"messageFingerprint": "sha256:ab", "messageOccurrence": 2 } } } })
		);
		let bare = fork_meta("item_9", None, None);
		assert_eq!(
			Value::Object(bare),
			json!({ "jetbrains": { "air": { "fork": { "version": 1, "messageId": "item_9" } } } })
		);
	}

	#[test]
	fn reads_steering_support_and_outcomes() {
		let init: acp::InitializeResponse = serde_json::from_value(json!({
			"protocolVersion": 1,
			"_meta": { "steering": { "supported": true } },
		}))
		.unwrap();
		assert!(steering(&init));
		let nested = serde_json::from_value(json!({
			"protocolVersion": 1,
			"agentCapabilities": { "_meta": { "steering": { "supported": true } } },
		}))
		.unwrap();
		assert!(steering(&nested));
		let plain: acp::InitializeResponse =
			serde_json::from_value(json!({ "protocolVersion": 1 })).unwrap();
		assert!(!steering(&plain));
		// agy 1.6.1's answer, trimmed: nothing advertised, yet a second
		// `session/prompt` steers its turn.
		let agy: acp::InitializeResponse = serde_json::from_value(json!({
			"protocolVersion": 1,
			"agentCapabilities": { "_meta": { "antigravity": { "turnUsage": true } } },
			"agentInfo": { "name": "Antigravity ACP Server", "version": "1.6.1" },
		}))
		.unwrap();
		assert!(!steering(&agy));
		assert!(prompt_steering(&agy));
		assert!(!prompt_steering(&init));
		assert!(!prompt_steering(&plain));

		let outcome = |value| SteerOutcome::parse(&value);
		assert_eq!(outcome(json!({ "outcome": "injected" })), Some(SteerOutcome::Injected));
		assert_eq!(
			outcome(json!({ "outcome": "promptRequired", "reason": "noRunningTurn" })),
			Some(SteerOutcome::PromptRequired)
		);
		assert_eq!(
			outcome(json!({ "outcome": "startedNewTurn" })),
			Some(SteerOutcome::StartedNewTurn)
		);
		assert_eq!(outcome(json!({ "outcome": "failed" })), Some(SteerOutcome::Failed));
		assert_eq!(outcome(json!({ "outcome": "later" })), None);
		assert_eq!(outcome(json!({})), None);
	}

	#[test]
	fn steer_request_has_the_wire_shape() {
		let request =
			SteerRequest::new(acp::SessionId::new("sess_01"), vec![acp::ContentBlock::from(
				"use the staging database instead",
			)]);
		assert_eq!(
			serde_json::to_value(request).unwrap(),
			json!({
				"sessionId": "sess_01",
				"prompt": [{ "type": "text", "text": "use the staging database instead" }],
				"_meta": { "steering": { "idleBehavior": "promptRequired" } },
			})
		);
	}

	#[test]
	fn a_fork_is_cut_only_for_agents_known_to_cut_it() {
		let cuts = |info: Value| {
			let mut init = json!({ "protocolVersion": 1 });
			if !info.is_null() {
				init["agentInfo"] = info;
			}
			cut(&serde_json::from_value(init).unwrap())
		};
		for (name, version, cut) in [
			(ANTIGRAVITY, "1.5.32", None),
			(ANTIGRAVITY, "1.6.0", Some(Cut::Turn)),
			(ANTIGRAVITY, "1.10.0", Some(Cut::Turn)),
			(ANTIGRAVITY, "", None),
			("@mistralai/mistral-vibe", "3.2.10", Some(Cut::Prompt)),
			("claude-agent-acp", "1.6.1", None),
		] {
			assert_eq!(cuts(json!({ "name": name, "version": version })), cut, "{name} {version}");
		}
		assert_eq!(cuts(Value::Null), None);
	}

	#[test]
	fn auth_status_tolerates_unknown_kinds_and_missing_fields() {
		let status: AuthStatus = serde_json::from_value(json!({
			"kind": "account",
			"label": "Claude Max",
			"account": { "email": "dev@example.com", "organization": "Acme", "plan": "max" },
		}))
		.unwrap();
		assert_eq!(status.kind, AuthKind::Account);
		assert_eq!(status.account.unwrap().plan.as_deref(), Some("max"));

		let key: AuthStatus = serde_json::from_value(
			json!({ "kind": "api_key", "label": "Anthropic API key", "detail": "apiKeyHelper" }),
		)
		.unwrap();
		assert_eq!((key.kind, key.detail.as_deref()), (AuthKind::ApiKey, Some("apiKeyHelper")));

		let odd: AuthStatus =
			serde_json::from_value(json!({ "kind": "sso", "label": "Okta" })).unwrap();
		assert_eq!(odd.kind, AuthKind::Other);
	}

	#[test]
	fn quota_reads_token_counts_and_models() {
		let result = json!({
			"stopReason": "end_turn",
			"_meta": { "quota": {
				"token_count": { "totalTokens": 9540, "inputTokens": 1200, "cachedInputTokens": 8000,
					"cachedWriteTokens": 0, "outputTokens": 340, "reasoningOutputTokens": 0 },
				"model_usage": [
					{ "model": "claude-sonnet-4-5", "token_count": { "totalTokens": 9540 } },
					{ "token_count": { "totalTokens": 1 } },
				],
			} },
		});
		assert_eq!(
			Quota::from_response(&result),
			Some(Quota {
				total:     9540,
				input:     1200,
				cached:    8000,
				written:   0,
				output:    340,
				reasoning: 0,
				models:    vec![ModelUsage { model: "claude-sonnet-4-5".into(), total: 9540 }],
			})
		);
		let empty = json!({ "_meta": { "quota": { "token_count": null, "model_usage": [] } } });
		assert_eq!(Quota::from_response(&empty), None);
		assert_eq!(Quota::from_response(&json!({ "stopReason": "end_turn" })), None);
	}

	/// codex-acp 2.18.0 on one model call: its `token_usage` update counts
	/// cached input as input, the prompt's `_meta.quota` doesn't.
	#[test]
	fn a_codex_call_counts_the_same_as_its_turn() {
		let update: acp::SessionUpdate = serde_json::from_value(json!({
			"sessionUpdate": "token_usage",
			"usage": { "totalTokens": 50, "inputTokens": 40, "cachedReadTokens": 25,
				"cachedWriteTokens": 5, "outputTokens": 10, "thoughtTokens": 4 },
		}))
		.unwrap();
		let acp::SessionUpdate::TokenUsage(call) = update else {
			panic!("expected a token_usage: {update:?}");
		};
		let call = CallUsage::from(call);
		assert_eq!(call, CallUsage {
			model:       None,
			total:       50,
			input:       10,
			cache_read:  25,
			cache_write: 5,
			output:      10,
			reasoning:   4,
		});

		let count = json!({ "totalTokens": 50, "inputTokens": 10, "cachedInputTokens": 25,
			"cacheWriteInputTokens": 5, "outputTokens": 10, "reasoningOutputTokens": 4 });
		let turn = Quota::from_response(&json!({ "stopReason": "end_turn", "_meta": { "quota": {
			"token_count": count,
			"model_usage": [{ "model": "gpt-5.5-codex", "token_count": count }],
		} } }))
		.unwrap();
		assert_eq!(
			(turn.total, turn.input, turn.cached, turn.written, turn.output, turn.reasoning),
			(call.total, call.input, call.cache_read, call.cache_write, call.output, call.reasoning)
		);
	}

	#[test]
	fn rate_limit_reads_claude_meta() {
		let meta = json!({
			"_claude/rateLimit": { "status": "allowed_warning", "rateLimitType": "five_hour",
				"utilization": 0.82, "resetsAt": 1767225600 },
		});
		let meta = meta.as_object();
		assert_eq!(RateLimit::from_meta(meta), [RateLimit {
			status:      LimitStatus::Warning,
			window:      Some("five_hour".into()),
			utilization: Some(0.82),
			resets_at:   Some(1_767_225_600),
		}]);
		let bare = json!({ "_claude/rateLimit": { "status": "rejected" } });
		assert_eq!(RateLimit::from_meta(bare.as_object()), [RateLimit {
			status:      LimitStatus::Rejected,
			window:      None,
			utilization: None,
			resets_at:   None,
		}]);
		let odd = json!({ "_claude/rateLimit": { "status": "throttled" } });
		assert_eq!(RateLimit::from_meta(odd.as_object()), []);
		assert_eq!(RateLimit::from_meta(None), []);
	}

	#[test]
	fn rate_limit_reads_every_unified_window() {
		let limit = |status, window: &str, utilization, resets_at| RateLimit {
			status,
			window: Some(window.into()),
			utilization: Some(utilization),
			resets_at: Some(resets_at),
		};
		let read =
			|event: Value| RateLimit::from_meta(json!({ "_claude/rateLimit": event }).as_object());
		let windows = json!({
			"five_hour": { "status": "allowed", "utilization": 0.06, "resetsAt": 1_797_867_000 },
			"seven_day": { "status": "allowed_warning", "utilization": 0.82,
				"resetsAt": 1_797_930_000, "surpassedThreshold": 0.75 },
		});
		let five_hour = limit(LimitStatus::Allowed, "five_hour", 0.06, 1_797_867_000);
		let seven_day = limit(LimitStatus::Warning, "seven_day", 0.82, 1_797_930_000);
		assert_eq!(
			read(json!({ "status": "allowed_warning", "rateLimitType": "seven_day",
				"utilization": 0.82, "resetsAt": 1_797_930_000, "unifiedWindows": windows })),
			[seven_day.clone(), five_hour.clone()]
		);
		// The event's own window fills in what the event leaves out.
		assert_eq!(
			read(json!({ "status": "allowed", "rateLimitType": "five_hour",
				"unifiedWindows": windows })),
			[five_hour.clone(), seven_day.clone()]
		);
		// A model's cap comes with both plan windows.
		assert_eq!(
			read(json!({ "status": "rejected", "rateLimitType": "seven_day_opus",
				"utilization": 1.0, "resetsAt": 1_797_940_000, "unifiedWindows": windows })),
			[limit(LimitStatus::Rejected, "seven_day_opus", 1.0, 1_797_940_000), five_hour, seven_day]
		);
		// Windows may come without a status; an unknown one drops the
		// window.
		let event = |five_hour: Value| {
			json!({ "status": "allowed", "rateLimitType": "seven_day", "unifiedWindows": {
				"five_hour": five_hour,
				"seven_day": { "utilization": 0.368, "resetsAt": 2_051_654_400 },
			} })
		};
		let seven_day = limit(LimitStatus::Allowed, "seven_day", 0.368, 2_051_654_400);
		assert_eq!(read(event(json!({ "utilization": 0.125, "resetsAt": 2_051_222_400 }))), [
			seven_day.clone(),
			limit(LimitStatus::Allowed, "five_hour", 0.125, 2_051_222_400),
		]);
		assert_eq!(read(event(json!({ "status": "throttled", "utilization": 0.125 }))), [seven_day]);
	}

	/// A `quota/status_update` as claude-agent-acp 0.118 sends it.
	#[test]
	fn quota_status_reads_pools_and_meters() {
		let update = json!({ "pools": [
			{ "poolId": "plan", "label": "Plan usage", "state": "available", "meters": [
				{ "meterId": "five_hour", "label": "5-hour limit", "usedPercent": 41.5,
					"window": "PT5H", "resetsAt": "2026-12-21T14:00:00.000Z", "status": "ok" },
				{ "meterId": "seven_day", "label": "Weekly limit", "usedPercent": 12, "window": "P7D" },
			] },
			{ "poolId": "extra_usage", "label": "Extra usage", "state": "unavailable", "meters": [] },
			"not a pool",
			{ "poolId": "odd", "meters": [{ "meterId": "x", "status": "throttled" }, 7] },
		] });
		let status = QuotaStatus::parse(&update).expect("a snapshot");
		assert_eq!(status.pools.len(), 3);
		assert_eq!(status.pools[0].state, Some(QuotaState::Available));
		assert_eq!(status.pools[0].meters, vec![
			QuotaMeter {
				id: Some("five_hour".into()),
				label: Some("5-hour limit".into()),
				used_percent: Some(41.5),
				window: Some("PT5H".into()),
				resets_at: Some(1_797_861_600),
				status: Some(LimitStatus::Allowed),
				..QuotaMeter::default()
			},
			QuotaMeter {
				id: Some("seven_day".into()),
				label: Some("Weekly limit".into()),
				used_percent: Some(12.0),
				window: Some("P7D".into()),
				..QuotaMeter::default()
			},
		]);
		assert_eq!(status.pools[1].state, Some(QuotaState::Unavailable));
		assert!(status.pools[1].meters.is_empty());
		assert_eq!(status.pools[2].meters.len(), 1, "a meter that isn't an object is skipped");
		assert_eq!(status.pools[2].meters[0].status, None, "an unknown status reads as none");

		assert_eq!(QuotaStatus::parse(&json!({})), None);
	}

	/// The `credits` pool of codex-acp 2.18.0's `quotaSnapshot`: a balance and
	/// a spending cap, measured in units instead of percent.
	#[test]
	fn quota_status_reads_codex_credits() {
		let status = QuotaStatus::parse(&json!({ "pools": [
			{ "poolId": "credits", "label": "Credits", "state": "exhausted", "meters": [
				{ "meterId": "balance", "unit": "credits", "remaining": 0, "status": "exceeded" },
				{ "meterId": "spend_cap", "label": "Monthly spend limit", "window": "P1M",
					"unit": "USD", "used": 12.5, "limit": 50, "resetsAt": "2027-01-01T00:00:00.000Z" },
			] },
		] }))
		.expect("a snapshot");
		let [credits] = status.pools.as_slice() else {
			panic!("expected one pool: {status:?}");
		};
		assert_eq!(credits.state, Some(QuotaState::Exhausted));
		assert_eq!(credits.meters, [
			QuotaMeter {
				id: Some("balance".into()),
				remaining: Some(0.0),
				unit: Some("credits".into()),
				status: Some(LimitStatus::Rejected),
				..QuotaMeter::default()
			},
			QuotaMeter {
				id: Some("spend_cap".into()),
				label: Some("Monthly spend limit".into()),
				used: Some(12.5),
				limit: Some(50.0),
				unit: Some("USD".into()),
				window: Some("P1M".into()),
				resets_at: Some(1_798_761_600),
				..QuotaMeter::default()
			},
		]);
		assert!(credits.meters[0].is_balance());
		assert!(!credits.meters[1].is_balance());
	}

	#[test]
	fn quota_exceeded_reads_what_the_agent_knows() {
		let mut error = RpcError::new(-32003, "You've hit your usage limit.");
		assert_eq!(QuotaExceeded::from_error(&error), Some(QuotaExceeded::default()));
		error.data = Some(json!({ "poolId": "codex", "meterId": "secondary",
			"resetsAt": "2026-12-21T14:00:00.000Z" }));
		assert_eq!(
			QuotaExceeded::from_error(&error),
			Some(QuotaExceeded {
				pool:      Some("codex".into()),
				meter:     Some("secondary".into()),
				resets_at: Some(1_797_861_600),
			})
		);
		error.code = RpcError::INTERNAL;
		assert_eq!(QuotaExceeded::from_error(&error), None);
	}

	#[test]
	fn subagent_updates_parse_and_reject_unknown_states() {
		let spawned = json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "a7f3c2",
			"name": "Find parser", "task": "Find the parser entry points", "capabilities": {} });
		assert_eq!(
			Subagent::parse(&spawned),
			Some(Subagent::Spawned {
				id:     "a7f3c2".into(),
				name:   "Find parser".into(),
				task:   "Find the parser entry points".into(),
				prompt: None,
			})
		);
		let done = json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "a7f3c2",
			"state": "disconnected" });
		assert_eq!(
			Subagent::parse(&done),
			Some(Subagent::State { id: "a7f3c2".into(), state: SubagentState::Disconnected })
		);
		let running = json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "a7f3c2",
			"state": "running" });
		assert_eq!(Subagent::parse(&running), None);
		let anonymous = json!({ "sessionUpdate": "subagent_spawned", "name": "x", "task": "y" });
		assert_eq!(Subagent::parse(&anonymous), None);
	}

	#[test]
	fn codex_status_reads_each_meta_kind() {
		let status = |meta: Value| CodexStatus::from_meta(meta.as_object());
		assert_eq!(
			status(json!({ "codex": { "threadStatus": { "type": "systemError" } } })),
			Some(CodexStatus {
				thread:   Some("systemError".into()),
				waiting:  CodexWait::default(),
				closed:   false,
				archived: false,
				error:    None,
			})
		);
		assert_eq!(
			status(json!({ "codex": { "threadStatus": "idle" } })).and_then(|status| status.thread),
			Some("idle".into())
		);
		let waiting = |flags: Value| {
			status(json!({ "codex": { "threadStatus": { "type": "active", "activeFlags": flags } } }))
				.unwrap()
				.waiting
		};
		assert_eq!(waiting(json!([])), CodexWait::default());
		assert_eq!(waiting(json!(["waitingOnApproval"])), CodexWait {
			approval: true,
			input:    false,
		});
		assert_eq!(
			waiting(json!(["waitingOnUserInput", "waitingOnApproval", "waitingOnRain"])),
			CodexWait { approval: true, input: true }
		);
		assert!(
			status(json!({ "codex": { "closed": true } }))
				.unwrap()
				.closed
		);
		assert!(
			status(json!({ "codex": { "archived": true } }))
				.unwrap()
				.archived
		);
		assert_eq!(
			status(json!({ "codex": { "error": { "message": "stream disconnected before completion",
				"codexErrorInfo": "other", "additionalDetails": null, "turnId": "t1",
				"willRetry": true } } }))
			.and_then(|status| status.error),
			Some(CodexError {
				details:    None,
				message:    "stream disconnected before completion".into(),
				will_retry: true,
			})
		);
		assert_eq!(status(json!({ "codex": {} })), None);
		assert_eq!(status(json!({ "codex": { "error": { "turnId": "t1" } } })), None);
		assert_eq!(status(json!({ "other": true })), None);
		assert_eq!(CodexStatus::from_meta(None), None);
	}

	#[test]
	fn agent_turn_reads_qwens_start_and_end() {
		let start = json!({ "sessionId": "s1", "source": "background_notification",
			"turnId": "t7", "afterPromptId": "p3" });
		assert_eq!(
			AgentTurn::parse("_qwencode/start_turn", &start),
			Some(AgentTurn { start: true, source: "background_notification".into(), reason: None })
		);
		let end = json!({ "sessionId": "s1", "reason": "end_turn", "source": "goal",
			"promptId": "s1########2" });
		assert_eq!(
			AgentTurn::parse("_qwencode/end_turn", &end),
			Some(AgentTurn { start: false, source: "goal".into(), reason: Some("end_turn".into()) })
		);
		assert_eq!(AgentTurn::parse("_qwencode/end_turn", &json!({ "sessionId": "s1" })), None);
		assert_eq!(AgentTurn::parse("cursor/task", &start), None);
	}

	#[test]
	fn claude_messages_tell_placeholders_and_failures_from_ended_work() {
		let parse = |message: Value| {
			ClaudeMessage::parse(CLAUDE_SDK_MESSAGE, &json!({ "sessionId": "s1", "message": message }))
		};
		let state = |state: &str| {
			parse(json!({ "type": "system", "subtype": "session_state_changed", "state": state }))
		};
		let result = |reason: &'static str| Some(ClaudeMessage::Result { reason, cost: Some(0.5) });
		assert_eq!(parse(json!({ "type": "system", "subtype": "init" })), Some(ClaudeMessage::Init));
		assert_eq!(state("running"), Some(ClaudeMessage::Running));
		assert_eq!(state("idle"), Some(ClaudeMessage::Idle));
		assert_eq!(state("requires_action"), None);
		assert_eq!(parse(json!({ "type": "assistant" })), None);

		// As Claude Code sends them, less the fields nobody reads.
		assert_eq!(
			parse(json!({ "type": "result", "subtype": "success", "is_error": false, "num_turns": 0,
				"result": "", "total_cost_usd": 0.5 })),
			Some(ClaudeMessage::Placeholder)
		);
		assert_eq!(
			parse(json!({ "type": "result", "subtype": "success", "is_error": false, "num_turns": 1,
				"terminal_reason": "completed", "total_cost_usd": 0.5 })),
			result("end_turn")
		);
		assert_eq!(
			parse(json!({ "type": "result", "subtype": "error_during_execution", "is_error": true,
				"num_turns": 0, "terminal_reason": "aborted_streaming", "total_cost_usd": 0.5 })),
			result("cancelled")
		);

		// Refused calls alone don't fail the work; an API error after them does.
		let refused = |ended: &str, denial: Value| {
			parse(json!({ "type": "result", "subtype": "success", "is_error": true, "num_turns": 3,
				"terminal_reason": ended, "permission_denials": [denial], "total_cost_usd": 0.5 }))
		};
		let unchecked =
			json!({ "tool_name": "Bash", "auto_mode_unchecked": { "reason": "timeout" } });
		assert_eq!(refused("completed", unchecked.clone()), result("end_turn"));
		assert_eq!(refused("api_error", unchecked), result("error"));
		assert_eq!(refused("completed", json!({ "tool_name": "Bash" })), result("error"));
	}

	#[test]
	fn reads_fast_agent_meta() {
		let child = json!({ "parentToolCallId": "call_parent" });
		assert_eq!(parent_tool_call(child.as_object()).as_deref(), Some("call_parent"));
		assert_eq!(parent_tool_call(json!({ "parentToolCallId": 3 }).as_object()), None);
		assert_eq!(parent_tool_call(None), None);

		let metrics = json!({ "openhands.dev/metrics": {
			"status_line": "12,345 in, 987 out, 3 tools (4.1%)" } });
		assert_eq!(
			status_line(metrics.as_object()).as_deref(),
			Some("12,345 in, 987 out, 3 tools (4.1%)")
		);
		assert_eq!(status_line(json!({ "openhands.dev/metrics": {} }).as_object()), None);
		assert_eq!(
			status_line(json!({ "openhands.dev/metrics": { "status_line": " " } }).as_object()),
			None
		);
	}

	#[test]
	fn image_limits_read_qwens_capability() {
		let init: acp::InitializeResponse = serde_json::from_value(json!({
			"protocolVersion": 1,
			"agentCapabilities": { "loadSession": true, "_meta": { "imageCapability": {
				"autoHandlesWrongModel": true, "maxBytes": 10485760, "maxImagesPerTurn": 8 } } },
		}))
		.unwrap();
		assert_eq!(ImageLimits::from_init(&init), ImageLimits {
			max_bytes:  Some(10_485_760),
			max_images: Some(8),
		});
		let plain: acp::InitializeResponse =
			serde_json::from_value(json!({ "protocolVersion": 1 })).unwrap();
		assert_eq!(ImageLimits::from_init(&plain), ImageLimits::default());
	}

	#[test]
	fn error_auth_methods_read_kimi_and_qwen_errors() {
		// Kimi 1.52.0's `session/new` error data, probed live.
		let kimi = json!({ "authMethods": [{ "id": "login", "name": "Login with Kimi account",
			"description": "Run `kimi login` command in the terminal, then follow the instructions to finish login.",
			"type": "terminal", "args": ["login"], "env": {} }] });
		let methods = error_auth_methods(Some(&kimi));
		let [acp::AuthMethod::Terminal(login)] = methods.as_slice() else {
			panic!("expected one terminal method: {methods:?}");
		};
		assert_eq!((&*login.id.0, login.args.as_slice()), ("login", ["login".to_owned()].as_slice()));

		// Qwen 0.25.0's `buildAuthMethods`: an agent method with a terminal hint.
		let qwen = json!({ "authMethods": [
			{ "id": "openai", "name": "Use OpenAI API key",
				"description": "Requires setting the `OPENAI_API_KEY` environment variable",
				"_meta": { "type": "terminal", "args": ["--auth-type=openai"] } },
			{ "name": "No id" },
		] });
		let methods = error_auth_methods(Some(&qwen));
		assert!(
			matches!(methods.as_slice(), [acp::AuthMethod::Agent(openai)] if &*openai.id.0 == "openai")
		);

		assert!(error_auth_methods(Some(&json!("Authentication required"))).is_empty());
		assert!(error_auth_methods(None).is_empty());
	}

	/// An auth method from its wire JSON.
	fn method(value: Value) -> acp::AuthMethod {
		serde_json::from_value(value).unwrap()
	}

	#[test]
	fn api_key_prompts_send_the_key_where_each_agent_reads_it() {
		let gemini = method(json!({ "id": "gemini-api-key", "name": "Gemini API key",
			"description": "Use an API key with Gemini Developer API",
			"_meta": { "api-key": { "provider": "google" } } }));
		let prompt = ApiKeyPrompt::of(&gemini).unwrap();
		assert_eq!(prompt.provider.as_deref(), Some("google"));
		assert_eq!(prompt.hint.as_deref(), Some("Use an API key with Gemini Developer API"));
		assert_eq!(
			prompt.params(gemini.id(), "AIza-test"),
			json!({ "methodId": "gemini-api-key", "_meta": { "api-key": "AIza-test" } })
		);

		let codex = method(json!({ "id": "api-key", "name": "API Key",
			"description": "Use an API key to authenticate",
			"_meta": { "api-key": { "provider": "openai" } } }));
		let prompt = ApiKeyPrompt::of(&codex).unwrap();
		assert_eq!(prompt.provider.as_deref(), Some("openai"));
		assert_eq!(
			prompt.params(codex.id(), "sk-test"),
			json!({ "methodId": "api-key", "_meta": { "api-key": { "apiKey": "sk-test" } } })
		);

		let oauth = method(json!({ "id": "oauth-personal", "name": "Log in with Google" }));
		assert_eq!(ApiKeyPrompt::of(&oauth), None);
		let odd = method(json!({ "id": "k", "name": "Key", "_meta": { "api-key": "yes" } }));
		assert_eq!(ApiKeyPrompt::of(&odd), None);
	}
}
