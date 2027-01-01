//! Opening sessions (new, loaded, resumed, forked), moving them to another
//! folder, listing them, and setting their models, modes and options.

use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
};

use jiff::Timestamp;
use serde_json::{Value, json};
use stencil_acp::{
	RpcError, acp,
	ext::{self, legacy},
};
use stencil_os::path::enterable_dir;

use super::{
	App, BYPASS_MODE, Ui, params,
	requests::{Cancel, Pending, Renewal, Request, Waiting, Was},
	rewind::Origin,
};
use crate::{
	BranchFrom, Start,
	config::{self, PERSISTENT, choices, named, select_of},
	ledger::Choice,
	model::{Divider, Entry, Tone},
	osc,
	overlay::{self, Feed},
	overlays::picker::{self, Picker},
	picks::{Pick, Picks},
	transcript::{self, Fork, Transcript},
	view::dock::{Delivery, Queued},
};

/// Who sets a model or thinking level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum By {
	/// The user, in the chat: new chats start on it too ([`Picks`]).
	User,
	/// A launch flag, or Tern for another agent (`tern agents model`): it stays
	/// with its session.
	Flag,
	/// The chat, as a session opens: nobody asked just now, so one the agent
	/// doesn't have is no warning.
	Preset,
}

/// A thinking level to set, and who sets it.
#[derive(Clone, Debug)]
pub(super) struct Effort {
	/// The level's id or name.
	pub(super) level: acp::SessionConfigValueId,
	/// Who sets it.
	pub(super) by:    By,
}

impl Effort {
	/// `level`, set by the chat as a session opens.
	const fn preset(level: acp::SessionConfigValueId) -> Self {
		Self { level, by: By::Preset }
	}
}

/// What an opening session starts on where neither a launch flag nor its own
/// saved choice says.
#[derive(Debug, Default)]
pub(super) struct Preset {
	/// What the user last picked in a chat with the agent.
	pub(super) picks:      Picks,
	/// The model the agent's own settings name, for a chat without a picked
	/// one the agent still has.
	pub(super) configured: Option<String>,
}

/// The MCP servers whose transport the agent takes (stdio always; HTTP and
/// SSE when `mcpCapabilities` says so), and the names of those left out.
pub(super) fn mcp_for(
	servers: &[acp::McpServer],
	caps: &acp::McpCapabilities,
) -> (Vec<acp::McpServer>, Vec<String>) {
	let mut kept = Vec::with_capacity(servers.len());
	let mut skipped = Vec::new();
	for server in servers {
		let (takes, name) = match server {
			acp::McpServer::Stdio(s) => (true, &s.name),
			acp::McpServer::Http(s) => (caps.http, &s.name),
			acp::McpServer::Sse(s) => (caps.sse, &s.name),
			_ => {
				tracing::debug!("an MCP server of an unknown transport is left out");
				continue;
			},
		};
		if takes {
			kept.push(server.clone());
		} else {
			skipped.push(name.clone());
		}
	}
	(kept, skipped)
}

/// The `--add-dir` directories a session can take (absolute and existing),
/// and those left out.
pub(super) fn usable_dirs(dirs: &[PathBuf]) -> (Vec<PathBuf>, Vec<&PathBuf>) {
	let (kept, skipped): (Vec<&PathBuf>, Vec<&PathBuf>) =
		dirs.iter().partition(|d| d.is_absolute() && d.is_dir());
	(kept.into_iter().cloned().collect(), skipped)
}

/// The folder a session runs in and the directories it reaches besides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
	/// Its working directory.
	pub(super) cwd:      PathBuf,
	/// Its `additionalDirectories`.
	pub(super) add_dirs: Vec<PathBuf>,
}

/// What the user asked to open.
pub(super) enum Wanted {
	/// A new session.
	New,
	/// This stored one, in its place and under its title.
	Stored(acp::SessionId, Place, Option<String>),
}

/// Where a stored session the picker names (its `cwd` and
/// `additionalDirectories`) opens, for a chat in `here` launched with
/// `--add-dir` `launch_dirs`: in its own folder with its own directories when
/// that is elsewhere; else here, with the launch's directories and its own.
pub(super) fn place_of(
	here: &Path,
	launch_dirs: &[PathBuf],
	cwd: Option<&Path>,
	dirs: &[PathBuf],
) -> Place {
	if let Some(cwd) = cwd.filter(|cwd| *cwd != here) {
		Place { cwd: cwd.to_path_buf(), add_dirs: dirs.to_vec() }
	} else {
		let mut add_dirs = launch_dirs.to_vec();
		for dir in dirs {
			if !add_dirs.contains(dir) {
				add_dirs.push(dir.clone());
			}
		}
		Place { cwd: here.to_path_buf(), add_dirs }
	}
}

/// `session/list` from `cursor` of the sessions in `cwd`, or of every folder's
/// for [`overlay::Scope::All`].
pub(super) fn list_request(
	cwd: &Path,
	scope: overlay::Scope,
	cursor: Option<String>,
) -> acp::ListSessionsRequest {
	let cwd = (scope == overlay::Scope::Here).then(|| cwd.to_path_buf());
	acp::ListSessionsRequest::new().cwd(cwd).cursor(cursor)
}

/// `extra` merged into `base` ([`merge_into`]).
pub(super) fn merge_meta(base: Option<acp::Meta>, extra: acp::Meta) -> acp::Meta {
	let mut meta = base.unwrap_or_default();
	merge_into(&mut meta, extra);
	meta
}

/// `extra`'s keys added to `base`, objects under the same key merged key by
/// key.
fn merge_into(base: &mut acp::Meta, extra: acp::Meta) {
	for (key, value) in extra {
		match (base.get_mut(&key), value) {
			(Some(Value::Object(inner)), Value::Object(more)) => {
				merge_into(inner, more);
			},
			(_, value) => {
				base.insert(key, value);
			},
		}
	}
}

/// The value of `config`'s select option of `category` matching `wanted` by
/// id, else by name (case-insensitively): the option's id, the value, and
/// whether it is the current one.
pub(super) fn config_pick(
	config: &[acp::SessionConfigOption],
	category: &acp::SessionConfigOptionCategory,
	wanted: &str,
) -> Option<(acp::SessionConfigId, acp::SessionConfigValueId, bool)> {
	let (option, select) = select_of(config, category)?;
	let values = choices(select);
	let hit = values
		.iter()
		.find(|v| &*v.value.0 == wanted)
		.or_else(|| values.iter().find(|v| v.name.eq_ignore_ascii_case(wanted)))?;
	Some((option.id.clone(), hit.value.clone(), hit.value == select.current_value))
}

/// The pick setting `option` to `value` makes: its model or thinking level.
/// Codex's [`PERSISTENT`] is no level to start a chat on: it works until it is
/// told to stop.
fn pick_of(
	option: &acp::SessionConfigOption,
	value: &acp::SessionConfigOptionValue,
) -> Option<Pick> {
	use acp::SessionConfigOptionCategory::{Model, ThoughtLevel};
	let acp::SessionConfigOptionValue::ValueId { value } = value else {
		return None;
	};
	match option.category {
		Some(Model) => Some(Pick::Model(value.to_string())),
		Some(ThoughtLevel) if &*value.0 != PERSISTENT => Some(Pick::Effort(value.to_string())),
		_ => None,
	}
}

/// The thinking level `config` stands at.
fn level_of(config: &[acp::SessionConfigOption]) -> Option<String> {
	let (_, select) = select_of(config, &acp::SessionConfigOptionCategory::ThoughtLevel)?;
	Some(select.current_value.to_string())
}

/// What a session with these options runs on, as far as the agent tells;
/// `with` is what the user chose of those that go with the model.
fn choice_of(
	config: &[acp::SessionConfigOption],
	legacy: Option<&legacy::Models>,
	with: BTreeMap<String, String>,
) -> Choice {
	let model = select_of(config, &acp::SessionConfigOptionCategory::Model);
	let named = match model {
		Some((_, select)) => config::current_name(select).map(str::to_owned),
		None => legacy.and_then(|m| Some(legacy_find(m, &m.current)?.name.clone())),
	};
	Choice {
		model: model
			.map(|(_, select)| select.current_value.to_string())
			.or_else(|| legacy.map(|m| m.current.clone())),
		named,
		effort: level_of(config),
		with,
	}
}

/// Whether a model's id ends in its release date (`-20250929`).
fn dated(id: &str) -> bool {
	id.rsplit_once('-')
		.is_some_and(|(_, date)| date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()))
}

/// The `provider/id` value of the model option Pi's own `--model` picks for
/// the pattern `wanted` (`sonnet`, `anthropic/sonnet`): of the models whose
/// id or name contains it, the one with that id, else an undated one before a
/// dated one, else the latest. `None` when nothing matches, or several
/// providers offer the one picked.
pub(super) fn pi_model_pick(
	config: &[acp::SessionConfigOption],
	wanted: &str,
) -> Option<(acp::SessionConfigId, acp::SessionConfigValueId, bool)> {
	let (option, select) = select_of(config, &acp::SessionConfigOptionCategory::Model)?;
	let wanted = wanted.to_ascii_lowercase();
	let models: Vec<_> = choices(select)
		.into_iter()
		.map(|choice| {
			let value = choice.value.0.to_ascii_lowercase();
			(value, choice.name.to_ascii_lowercase(), choice)
		})
		.collect();
	let matching = |provider: Option<&str>, pattern: &str| {
		let mut hits = Vec::new();
		for (value, name, choice) in &models {
			let (from, id) = value.split_once('/').unwrap_or(("", value.as_str()));
			if provider.is_none_or(|provider| provider == from)
				&& (id.contains(pattern) || name.contains(pattern))
			{
				hits.push(((id == pattern, !dated(id), id), *choice));
			}
		}
		hits
	};
	let mut hits = match wanted.split_once('/') {
		Some((provider, pattern)) if !pattern.is_empty() => matching(Some(provider), pattern),
		_ => Vec::new(),
	};
	if hits.is_empty() {
		hits = matching(None, &wanted);
	}
	let &(best, hit) = hits.iter().max_by_key(|(rank, _)| *rank)?;
	if hits.iter().filter(|(rank, _)| *rank == best).count() > 1 {
		return None;
	}
	Some((option.id.clone(), hit.value.clone(), hit.value == select.current_value))
}

/// Resolve an Antigravity selection against this session, not a hardcoded
/// model catalog. Newer agents split `Gemini … (High)` into two options;
/// an exact match (including `Orchestrator (Neon)`) always wins.
pub(super) fn saved_model(
	config: &[acp::SessionConfigOption],
	legacy: Option<&legacy::Models>,
	saved: &str,
) -> Option<(overlay::ModelChoice, Option<acp::SessionConfigValueId>)> {
	use acp::SessionConfigOptionCategory::Model;
	if let Some((id, value, current)) = config_pick(config, &Model, saved) {
		return (!current).then_some((overlay::ModelChoice::Config(id, value), None));
	}
	let old =
		legacy.and_then(|models| legacy_find(models, saved).or_else(|| spelled(models, saved)));
	let label = old.map_or(saved, |m| m.name.as_str());
	if let Some(named) = split_level(label).or_else(|| saved.rsplit_once('-'))
		&& let Some((id, value, effort, current)) = leveled_pick(config, named)
	{
		return (!current).then_some((overlay::ModelChoice::Config(id, value), Some(effort)));
	}
	let old = old?;
	(old.id != legacy?.current).then(|| (overlay::ModelChoice::Legacy(old.id.clone()), None))
}

/// `Gemini Neon (High)` as its model and its thinking level.
fn split_level(label: &str) -> Option<(&str, &str)> {
	label.strip_suffix(')')?.rsplit_once(" (")
}

/// What a model named with its thinking level sets in `config`: the model
/// option, its value and the level's, and whether the session is on both.
fn leveled_pick(
	config: &[acp::SessionConfigOption],
	(model, level): (&str, &str),
) -> Option<(acp::SessionConfigId, acp::SessionConfigValueId, acp::SessionConfigValueId, bool)> {
	use acp::SessionConfigOptionCategory::{Model, ThoughtLevel};
	let (id, model, on_model) = config_pick(config, &Model, model)?;
	let (_, level, on_level) = config_pick(config, &ThoughtLevel, &level.to_ascii_lowercase())?;
	Some((id, model, level, on_model && on_level))
}

/// The legacy model matching `model` by id, else by name
/// (case-insensitively).
pub(super) fn legacy_find<'a>(
	models: &'a legacy::Models,
	model: &str,
) -> Option<&'a legacy::Model> {
	models.available.iter().find(|m| m.id == model).or_else(|| {
		models
			.available
			.iter()
			.find(|m| m.name.eq_ignore_ascii_case(model))
	})
}

/// Antigravity's legacy model whose id `name` spells: lowercase ASCII
/// letters and digits, other runs a single `-`. agy keeps accepting names it
/// has since shortened (`Gemini 4 Neon (XHigh)` spells `gemini-4-neon-xhigh`,
/// now `Gemini Neon (XHigh)`), which its settings and `--model` may still
/// hold. Other agents' ids aren't spelled from their names.
fn spelled<'a>(models: &'a legacy::Models, name: &str) -> Option<&'a legacy::Model> {
	let mut id = String::with_capacity(name.len());
	for c in name.chars() {
		if c.is_ascii_alphanumeric() {
			id.push(c.to_ascii_lowercase());
		} else if !id.is_empty() && !id.ends_with('-') {
			id.push('-');
		}
	}
	if id.ends_with('-') {
		id.pop();
	}
	models.available.iter().find(|m| m.id == id)
}

impl App {
	/// Opens the session `launch.start` asks for, once initialized; what the
	/// user [wanted](Wanted) follows it.
	pub(super) fn open_start(&mut self) {
		let wanted = self.session.wanted.take();
		self.open_first();
		self.session.wanted = wanted;
	}

	fn open_first(&mut self) {
		match self.launch.start.clone() {
			Start::New => self.new_session(),
			Start::Resume(id) => self.reopen(acp::SessionId::new(id)),
			Start::Fork(id) => {
				let cut = match self.launch.branch.from.clone() {
					BranchFrom::Said(said) => {
						if !said.is_empty() {
							self.transcript.recall(&said);
							self.transcript.push(Entry::Divider(Divider::Branched));
						}
						// What was said is here now, also after a restart.
						self.launch.start = Start::New;
						self.new_session();
						self.session.origin = Some(Origin::Told(acp::SessionId::new(id)));
						return;
					},
					BranchFrom::Cut(cut) => Some(cut),
					BranchFrom::Whole => None,
				};
				if self.agent.can_fork() {
					self.fork_session(acp::SessionId::new(id), cut.as_ref());
					self.session.origin = Some(Origin::Branched);
				} else {
					self.transcript.notice(
						Tone::Warning,
						stencil_i18n::tr!(
							"app_session.can_t_fork_sessions_this_is_a_new_one",
							agent = self.name()
						),
					);
					self.new_session();
				}
			},
			Start::Continue if self.agent.can_list() => self.list(None, Pending::Newest),
			Start::Continue if self.session.index.is_some() => {
				let newest = self.session.index.as_ref().and_then(|i| {
					i.sessions(Some(self.launch.cwd.as_path()))
						.into_iter()
						.next()
				});
				match newest {
					Some(info) => self.reopen(info.session_id),
					None => self.new_session(),
				}
			},
			Start::Pick(search) if self.agent.can_list() || self.session.index.is_some() => {
				self.open_sessions(Picker::startup().searching(search.unwrap_or_default()));
			},
			Start::Continue | Start::Pick(_) => self.new_session(),
		}
	}

	/// `session/fork` of session `id` in the chat's folder, cut at `at` when
	/// given; the copy opens once forked.
	pub(super) fn fork_session(&mut self, id: acp::SessionId, at: Option<&Fork>) {
		self.copy_session(id, at, Pending::Fork);
	}

	/// `session/fork` of session `id`, cut at `at` when given, for `what`.
	pub(super) fn copy_session(&mut self, id: acp::SessionId, at: Option<&Fork>, what: Pending) {
		let dirs = self.launch.add_dirs.clone();
		let (servers, dirs) = self.extras(&dirs);
		let mut meta = self.session_meta();
		let fork = match at {
			Some(Fork::Answer(at)) => {
				Some(ext::fork_meta(&at.message_id, at.fingerprint.as_deref(), at.occurrence))
			},
			Some(Fork::Prompt(message)) => Some(ext::prompt_fork_meta(message)),
			Some(Fork::Cursor(_)) | None => None,
		};
		if let Some(fork) = fork {
			meta = Some(merge_meta(meta, fork));
		}
		let mut request = params(
			&acp::ForkSessionRequest::new(id, self.launch.cwd.clone())
				.mcp_servers(servers)
				.additional_directories(dirs)
				.meta(meta),
		);
		if let Some(Fork::Cursor(cursor)) = at {
			// The schema crate has no field for it yet.
			request["cursorId"] = json!(cursor);
		}
		self.send(Request { what, method: acp::AGENT_METHOD_NAMES.session_fork, params: request });
	}

	/// `session/new`.
	pub(super) fn new_session(&mut self) {
		self.new_session_with_prefix(0);
	}

	/// Keep the cut on the request, so a failed switch leaves the old
	/// transcript intact and a retried request uses the same boundary.
	pub(super) fn new_session_with_prefix(&mut self, keep: usize) {
		self.stop_opening();
		self.bring_back();
		let dirs = self.launch.add_dirs.clone();
		let (servers, dirs) = self.extras(&dirs);
		let request = acp::NewSessionRequest::new(self.launch.cwd.clone())
			.mcp_servers(servers)
			.additional_directories(dirs)
			.meta(self.session_meta());
		self.request(acp::AGENT_METHOD_NAMES.session_new, &request, Pending::New(keep, None));
	}

	/// Another session is asked for: the one still opening must neither be
	/// adopted when it answers nor undo what comes now.
	fn stop_opening(&mut self) {
		let creates = |p: &Pending| matches!(p, Pending::New(..) | Pending::Fork);
		let ids = self.requests.give_up(self.agent.client.as_ref(), creates);
		if !ids.is_empty() {
			self.cancel_scoped(&Cancel { session: None, requests: &ids });
		}
		self.forget(|p| matches!(p, Pending::Load(_) | Pending::Resume(_) | Pending::Newest));
		self
			.sign_in
			.retry
			.take_if(|r| r.what.opens() && !matches!(r.what, Pending::Initialize));
		self.session.wanted = None;
		self.session.given_up.extend(self.session.opening.take());
		self.session.moving = None;
		self.session.origin = None;
		self.session.resumed_title = None;
		self.session.untold = None;
	}

	/// Puts back the chat a load that won't open set aside.
	fn bring_back(&mut self) {
		if let Some(kept) = self.session.kept.take() {
			self.transcript.put_back(kept);
			let owed = self.shell_aside();
			self.restore_shell(owed);
		}
	}

	/// The agent went, or is about to restart, and the session it was opening
	/// with it: the chat a load set aside comes back. What the user wrote and
	/// the agent never took waits in the queue, in the order it was written,
	/// and with it the output it carried.
	pub(super) fn recover(&mut self) {
		self.bring_back();
		self.session.opening = None;
		self.session.moving = None;
		self.session.origin = None;
		self.session.resumed_title = None;
		// It may never have reached the turn.
		if let Some(steer) = self.prompts.steering.take() {
			steer.requeue(&mut self.prompts.queue);
			self.keep_shell();
		}
		if let Some(refused) = self.sign_in.resend.take() {
			self.prompts.queue.insert(0, refused);
		}
	}

	/// The session the user asked for that is still opening, or that waits
	/// for a sign-in. Not a rewind's or a move's to a new one: the chat they
	/// start from comes back as it was.
	pub(super) fn wanted(&self) -> Option<Wanted> {
		let refused = self.sign_in.retry.as_ref().map(|r| r.what.clone());
		let what = refused.or_else(|| self.requests.opening())?;
		if self.session.origin.is_some() {
			return None;
		}
		match what {
			Pending::New(0, None) => Some(Wanted::New),
			Pending::Load(id) | Pending::Resume(id) => {
				let moving = self.session.moving.as_ref();
				let place = moving
					.filter(|(session, _)| *session == id)
					.map_or_else(|| self.here(), |(_, place)| place.clone());
				let resumed = self.session.resumed_title.clone();
				let title = resumed.or_else(|| self.transcript.session.title.clone());
				Some(Wanted::Stored(id, place, title))
			},
			_ => None,
		}
	}

	/// Whether `id` is the session the chat is in, or after a restart the one
	/// it comes back to.
	pub(super) fn is_same(&self, id: &acp::SessionId) -> bool {
		match (&self.session.id, &self.launch.start) {
			(Some(open), _) => open == id,
			(None, Start::Resume(left)) => self.session.started && **left == *id.0,
			(None, _) => false,
		}
	}

	/// Whether the user gave `id` up while it opened.
	pub(super) fn gave_up(&self, id: &acp::SessionId) -> bool {
		self.session.given_up.contains(id)
			&& self.session.id.as_ref() != Some(id)
			&& self.session.opening.as_ref() != Some(id)
	}

	/// The chat goes on in another session: late answers about this one say
	/// nothing of it. A change of an option stays out, as its answer tells what
	/// to open this one on again ([`Self::option_answered`]).
	pub(super) fn forget_settings(&mut self) {
		self.forget(|p| {
			matches!(
				p,
				Pending::Halt
					| Pending::Reattach
					| Pending::Report
					| Pending::SetMode(_)
					| Pending::SetLegacyModel { .. }
			)
		});
		self.session.owed.clear();
		self.session.launched.clear();
		self.drop_reading();
		self.panels.forget_context();
	}

	/// `session/new` standing in for a session the agent can't reopen: once
	/// it opens, the chat moves to its place and says why the conversation
	/// didn't come along.
	fn renew(&mut self, renewal: Renewal) {
		let (servers, dirs) = self.extras(&renewal.place.add_dirs);
		let request = acp::NewSessionRequest::new(renewal.place.cwd.clone())
			.mcp_servers(servers)
			.additional_directories(dirs)
			.meta(self.session_meta());
		self.request(acp::AGENT_METHOD_NAMES.session_new, &request, Pending::New(0, Some(renewal)));
	}

	/// The agent reopens session `id` only in `home`, the folder it belongs
	/// to: a new one opens where the open chat was to move, else here. As the
	/// chat starts, the pending place is the retry's
	/// ([`Self::retry_reopen_in_session_folder`]), just refused.
	pub(super) fn renew_away(&mut self, id: &acp::SessionId, home: String) {
		let place = self
			.undo_reopen(id)
			.filter(|_| self.session.id.is_some())
			.unwrap_or_else(|| self.here());
		self.session.untold = self.waiting_for(id);
		self.renew(Renewal { place, home: Some(home) });
	}

	/// The session [`Self::renew`] asked for opened as `id`: it says why the
	/// conversation didn't come along, and the chat moves to its place as it
	/// is adopted.
	pub(super) fn renewed(&mut self, id: &acp::SessionId, renewal: Renewal) {
		let why = if let Some(home) = renewal.home {
			stencil_i18n::tr!(
				"app_session.session_belongs_to_another_folder_this_is_a_new_one",
				agent = self.name(),
				folder = home
			)
		} else {
			stencil_i18n::tr!(
				"app_session.can_t_reopen_sessions_this_is_a_new_one",
				agent = self.name()
			)
		};
		self.transcript.notice(Tone::Warning, why);
		self.session.moving = Some((id.clone(), renewal.place));
	}

	/// The chat's folder and the directories it reaches besides.
	fn here(&self) -> Place {
		Place { cwd: self.launch.cwd.clone(), add_dirs: self.launch.add_dirs.clone() }
	}

	/// Whether a session is opening: until it answers, what the chat sends
	/// or where it moves would reach the session it replaces.
	pub(super) fn opening_session(&self) -> bool {
		self.requests.in_flight(|p| {
			matches!(p, Pending::New(..) | Pending::Fork | Pending::Load(_) | Pending::Resume(_))
		})
	}

	/// Whether a model, thinking level, mode or option the chat set is still
	/// unanswered: a prompt sent now could run without it (the saved model's
	/// thinking level only goes out once the model is set). So could one sent
	/// while the session is let go to stop it ([`Self::halt`]).
	pub(super) fn settling(&self) -> bool {
		self.requests.in_flight(|p| match p {
			Pending::SetConfig { session, .. } => self.session.id.as_ref() == Some(session),
			Pending::SetLegacyModel { .. }
			| Pending::SetMode(_)
			| Pending::Report
			| Pending::Halt
			| Pending::Reattach => true,
			_ => false,
		})
	}

	/// The launch's MCP servers and the directories `add_dirs` as this agent
	/// takes them, with one notice each (per chat) for what it can't.
	pub(super) fn extras(&mut self, add_dirs: &[PathBuf]) -> (Vec<acp::McpServer>, Vec<PathBuf>) {
		let none = acp::McpCapabilities::default();
		let caps = self.agent.caps();
		let mcp = caps.map_or(&none, |c| &c.mcp_capabilities);
		let roots = caps.is_some_and(|c| c.session_capabilities.additional_directories.is_some());
		let (servers, left_out) = mcp_for(&self.launch.mcp_servers, mcp);
		let (dirs, unusable) = if roots {
			let (dirs, unusable) = usable_dirs(add_dirs);
			let unusable: Vec<String> = unusable.iter().map(|d| d.display().to_string()).collect();
			(dirs, unusable)
		} else {
			(Vec::new(), Vec::new())
		};
		if !left_out.is_empty() && !self.session.noticed.mcp {
			self.session.noticed.mcp = true;
			self.transcript.notice(
				Tone::Info,
				stencil_i18n::tr!(
					"app_session.mcp_excluded",
					agent = self.name(),
					servers = left_out.join(", ")
				),
			);
		}
		if !add_dirs.is_empty() && !self.session.noticed.dirs {
			if !roots {
				self.session.noticed.dirs = true;
				self.transcript.notice(
					Tone::Info,
					stencil_i18n::tr!("app_session.no_extra_dirs", agent = self.name()),
				);
			} else if !unusable.is_empty() {
				self.session.noticed.dirs = true;
				self.transcript.notice(
					Tone::Warning,
					stencil_i18n::tr!(
						"app_session.not_an_existing_absolute_directory_left_out",
						paths = unusable.join(", ")
					),
				);
			}
		}
		(servers, dirs)
	}

	/// Reopens stored session `id` in the chat's folder, under the title it
	/// has here.
	pub(super) fn reopen(&mut self, id: acp::SessionId) {
		let title = self.transcript.session.title.clone();
		self.reopen_in(id, self.here(), title);
	}

	/// Reopens stored session `id`, called `title` when known, in `place`:
	/// `session/load` (the transcript
	/// replays from empty, the old one set aside until the load answers),
	/// else `session/resume`, else a new session in the chat's folder. The
	/// chat moves to `place` once the session opens.
	pub(super) fn reopen_in(&mut self, id: acp::SessionId, place: Place, title: Option<String>) {
		self.stop_opening();
		let caps = self.agent.caps();
		let load = caps.is_some_and(|c| c.load_session);
		let resume = caps.is_some_and(|c| c.session_capabilities.resume.is_some());
		if !load && !resume {
			self.session.untold = self.waiting_for(&id);
			return self.renew(Renewal { place: self.here(), home: None });
		}
		self.stop_asides();
		let here = place.cwd == self.launch.cwd && place.add_dirs == self.launch.add_dirs;
		self.session.moving = (!here).then(|| (id.clone(), place.clone()));
		self.session.opening = Some(id.clone());
		self.news.forget();
		if load {
			self.session.observer = None;
			self.screen.child = None;
			// A load replacing another keeps the chat set aside first.
			if self.session.kept.is_none() {
				self.set_shell_aside();
				self.session.kept = Some(self.transcript.set_aside());
			} else {
				self.transcript.clear();
				// What was run over the replay given up goes with it.
				let aside = self.shell_aside();
				self.restore_shell(aside);
				self.set_shell_aside();
			}
			self.transcript.session.title = title;
			self.transcript.session.usage = None;
			if self.session.id.as_ref() != Some(&id) {
				self.transcript.session.cost = None;
			}
			self.transcript.push(Entry::Welcome);
			let (servers, dirs) = self.extras(&place.add_dirs);
			let request = acp::LoadSessionRequest::new(id.clone(), place.cwd)
				.mcp_servers(servers)
				.additional_directories(dirs)
				.meta(self.session_meta());
			self.request(acp::AGENT_METHOD_NAMES.session_load, &request, Pending::Load(id));
		} else if resume {
			self.session.resumed_title = title;
			let (servers, dirs) = self.extras(&place.add_dirs);
			let request = acp::ResumeSessionRequest::new(id.clone(), place.cwd)
				.mcp_servers(servers)
				.additional_directories(dirs)
				.meta(self.session_meta());
			self.request(acp::AGENT_METHOD_NAMES.session_resume, &request, Pending::Resume(id));
		}
	}

	/// Whether the agent says it is `OpenCode`.
	pub(super) fn is_open_code(&self) -> bool {
		self
			.agent
			.init
			.as_ref()
			.and_then(|init| init.agent_info.as_ref())
			.is_some_and(|info| info.name.eq_ignore_ascii_case("opencode"))
	}

	/// Whether `err` is the agent saying on startup that it has no session
	/// `id`: the protocol's answer, or the one `OpenCode` gives in its place.
	/// A session nobody wrote in is not kept (Claude Code stores one at its
	/// first prompt, `OpenCode` deletes one closed before it), and
	/// `opencode --session` takes the id of one yet to be created. `OpenCode`
	/// refuses a session of another folder with that folder (`cwd`) as well.
	pub(super) fn session_is_gone(&self, id: &acp::SessionId, err: &RpcError) -> bool {
		let open_code = || {
			err.code == RpcError::INVALID_PARAMS
				&& self.is_open_code()
				&& err.data.as_ref().is_some_and(|data| {
					data.get("sessionId").and_then(Value::as_str) == Some(&id.0)
						&& data.get("cwd").is_none()
				})
		};
		self.session.id.is_none() && (err.unknown_session(&id.0) || open_code())
	}

	/// Follows the saved directory reported by `OpenCode` on startup, not
	/// when moving an open chat.
	pub(super) fn retry_reopen_in_session_folder(
		&mut self,
		id: &acp::SessionId,
		err: &RpcError,
	) -> bool {
		// A pending move already has a destination, from the picker or this
		// retry.
		if self.session.id.is_some()
			|| self.session.moving.is_some()
			|| err.code != RpcError::INVALID_PARAMS
			|| !self.is_open_code()
		{
			return false;
		}
		let Some(data) = &err.data else {
			return false;
		};
		let Some(directory) = data.get("directory").and_then(Value::as_str).map(Path::new) else {
			return false;
		};
		if !directory.is_absolute()
			|| directory == self.launch.cwd
			|| data.get("sessionId").and_then(Value::as_str) != Some(&id.0)
			|| data.get("cwd").and_then(Value::as_str).map(Path::new) != Some(&self.launch.cwd)
		{
			return false;
		}
		let place = Place { cwd: directory.to_owned(), add_dirs: self.launch.add_dirs.clone() };
		let title = self.transcript.session.title.clone();
		self.reopen_in(id.clone(), place, title);
		true
	}

	/// Brings back the conversation set aside for reopening `id`, which the
	/// agent refused; the place the chat was to move to, when elsewhere.
	fn undo_reopen(&mut self, id: &acp::SessionId) -> Option<Place> {
		self.session.opening.take_if(|opening| opening == id);
		let moving = self.session.moving.take_if(|(session, _)| session == id);
		self.session.origin = None;
		self.session.resumed_title = None;
		// `/delete` needs the session asked for: without it it is off.
		self.session.doomed = None;
		self.bring_back();
		moving.map(|(_, place)| place)
	}

	/// Restore the original conversation before reporting a failed load or
	/// resume; what was written meanwhile for that same session goes now. On
	/// startup there is no previous session to return to, and a carried
	/// conversation waiting for `id` goes on in a new one.
	pub(super) fn reopen_failed(
		&mut self,
		ui: &mut Ui,
		id: &acp::SessionId,
		report: impl FnOnce(&mut Self),
	) {
		self.undo_reopen(id);
		report(self);
		let open = self.session.id.as_ref();
		let untold = open
			.filter(|open| *open != id)
			.and_then(|_| self.waiting_for(id));
		if self.session.id.is_none() || untold.is_some() {
			self.new_session();
			self.session.untold = untold;
		} else if self.is_same(id) {
			self.drain_queue(ui);
		}
	}

	/// Moves the chat to `cwd`, picked from Tern's folder chip
	/// (`session.move`) or typed (`/move`).
	pub(super) fn move_session(&mut self, ui: &mut Ui, cwd: PathBuf) {
		self.relocate(ui, Place { cwd, add_dirs: self.launch.add_dirs.clone() });
	}

	/// Moves the chat to `place`: the open session reopens there, the chat
	/// following it once it opens ([`Self::reopen_in`]); a new one opens there
	/// when the agent can't reopen it, the chat following it the same way. Not
	/// while a turn runs or a session opens, nor to a folder that can't be
	/// entered: the pane's new tabs would start there.
	pub(super) fn relocate(&mut self, ui: &mut Ui, place: Place) {
		if place.cwd == self.launch.cwd && place.add_dirs == self.launch.add_dirs {
			return;
		}
		if self.prompts.turn.is_some() {
			self.hint(
				stencil_i18n::tr!("app_session.stop_the_turn_esc_before_moving_to_another_folder")
					.into_owned(),
			);
			return;
		}
		if self.opening_session() {
			self.hint(
				stencil_i18n::tr!("app_session.wait_for_the_session_to_open_before_moving")
					.into_owned(),
			);
			return;
		}
		if place.cwd != self.launch.cwd && !enterable_dir(&place.cwd) {
			self.hint(stencil_i18n::tr!(
				"app_session.can_t_open_the_folder",
				path = stencil_i18n::Arg::display(&place.cwd.display())
			));
			return;
		}
		let reopens = self
			.agent
			.caps()
			.is_some_and(|c| c.load_session || c.session_capabilities.resume.is_some());
		match self
			.session
			.id
			.clone()
			.filter(|_| self.agent.client.is_some())
		{
			Some(id) if reopens => {
				let title = self.transcript.session.title.clone();
				self.reopen_in(id, place, title);
			},
			Some(_) => self.renew(Renewal { place, home: None }),
			None => self.move_to(ui, place),
		}
	}

	/// `session/list` from `cursor`: the chat's folder's sessions, or every
	/// folder's for the sessions picker scoped to all.
	pub(super) fn list(&mut self, cursor: Option<String>, what: Pending) {
		let scope = match what {
			Pending::Sessions => self.session.scope,
			_ => overlay::Scope::Here,
		};
		let request = list_request(&self.launch.cwd, scope, cursor);
		self.request(acp::AGENT_METHOD_NAMES.session_list, &request, what);
	}

	/// The sessions picker's next page from `cursor` (the first without):
	/// `session/list`, else Tern's own index.
	pub(super) fn fetch_sessions(&mut self, cursor: Option<String>) {
		if self.agent.can_list() {
			return self.list(cursor, Pending::Sessions);
		}
		let Some(index) = &self.session.index else {
			return;
		};
		let folder =
			(self.session.scope == overlay::Scope::Here).then_some(self.launch.cwd.as_path());
		let mut list = index.sessions(folder);
		self.list_awaited(&mut list);
		self
			.overlays
			.feed(picker::SESSIONS, Feed::Sessions { list, next: None });
	}

	/// Puts the sessions a carried conversation waits for on the first page
	/// `list` of the picker: many agents don't list one nobody wrote in, and
	/// the others know no title for it.
	pub(super) fn list_awaited(&self, list: &mut Vec<acp::SessionInfo>) {
		let folder =
			(self.session.scope == overlay::Scope::Here).then_some(self.launch.cwd.as_path());
		let awaited = crate::carry::sessions(&self.launch.state_dir, &self.launch.agent.id, folder);
		list.retain(|s| awaited.iter().all(|a| a.session_id != s.session_id));
		list.extend(awaited);
	}

	/// The sessions picker switched to `scope`: the page loading for the
	/// other one is dropped and the first of this one fetched.
	pub(super) fn rescope(&mut self, scope: overlay::Scope) {
		self.session.scope = scope;
		self.forget(|p| matches!(p, Pending::Sessions));
		self.fetch_sessions(None);
	}

	/// Records the open session in Tern's index (when kept) as used now,
	/// with `title` when given.
	pub(super) fn index_session(&mut self, title: Option<&str>) {
		let (Some(index), Some(session)) = (&mut self.session.index, &self.session.id) else {
			return;
		};
		if let Err(err) = index.touch(&session.0, &self.launch.cwd, title, Timestamp::now()) {
			tracing::warn!(%err, "saving the session index failed");
		}
	}

	/// The chat moves to `place`: host terminals, `@` completion and paths
	/// resolve there and Tern hears the folder (OSC 7).
	fn move_to(&mut self, ui: &mut Ui, place: Place) {
		if place.cwd != self.launch.cwd {
			tracing::info!(cwd = %place.cwd.display(), "the chat follows the session's folder");
			ui.raw(&osc::place(&place.cwd));
			if let Some(client) = &mut self.agent.client {
				client.set_cwd(place.cwd.clone());
			}
		}
		self.draft.composer.moved(place.cwd.clone());
		self.launch.cwd = place.cwd;
		self.launch.add_dirs = place.add_dirs;
		self.report_session(ui);
	}

	/// Tells Tern which session is open and how to come back to it.
	pub(super) fn report_session(&self, ui: &mut Ui) {
		if let Some(id) = &self.session.id {
			ui.raw(&osc::reopen(
				self.launch.exe.as_deref(),
				&self.launch.agent.id,
				&id.0,
				&self.launch.cwd,
				&self.launch.forward.resume,
				self.resume_token.as_deref(),
			));
		}
	}

	/// Titles the pane after the session (OSC 2) when its title changed, or
	/// after the agent once it has none.
	pub(super) fn sync_title(&mut self, ui: &mut Ui) {
		let title = &self.transcript.session.title;
		if self.session.titled.as_ref() == Some(title) {
			return;
		}
		ui.raw(&osc::title(title.as_deref().unwrap_or(&self.launch.agent.name)));
		self.session.titled = Some(title.clone());
	}

	/// A session exists: how to reopen it, its modes and options, the
	/// launch's `--model`/`--mode`/`--prompt`, then the queue.
	pub(super) fn adopt(
		&mut self,
		ui: &mut Ui,
		id: acp::SessionId,
		modes: Option<acp::SessionModeState>,
		config: Option<Vec<acp::SessionConfigOption>>,
		preset: Preset,
	) {
		// A load already reset the transcript before its replay. A new
		// session or a resume keeps the scrollback, not its agent routes.
		let reopened = self.session.opening.as_ref() == Some(&id);
		let replayed = reopened && self.agent.caps().is_some_and(|c| c.load_session);
		let same = self.is_same(&id);
		self.session.opening = None;
		self.session.given_up.remove(&id);
		// Whatever opened makes a chat set aside for a load obsolete.
		let mut whole = self.session.kept.take().filter(|_| replayed);
		if replayed {
			self.transcript.date(&self.session.ledger.read(&id.0));
		}
		// The session holds nothing yet: what it is still to be told is here.
		if same
			&& self.transcript.prompts_from(0) == 0
			&& let Some(untold) = whole.take_if(|whole| whole.awaits_context())
		{
			self.transcript.put_back(untold);
		}
		match self.session.origin.take() {
			Some(Origin::Rewound(rewinding)) => {
				if let Some(whole) = whole {
					self.rewound_in_a_copy(*rewinding, whole);
				}
			},
			Some(Origin::Branched) => {
				self.transcript.push(Entry::Divider(Divider::Branched));
			},
			Some(Origin::Told(from)) => self.go_on_as(&from, &id),
			None => {},
		}
		if !replayed && self.session.id.as_ref().is_some_and(|old| *old != id) {
			self.session.observer = None;
			self.screen.child = None;
			self.transcript.forget_observed();
			self.set_shell_aside();
		}
		// Another session is owed nothing; one that only moved, or came back
		// after a restart, still is.
		let owed = self.shell_aside();
		if replayed && same {
			self.owe_shell(owed);
		}
		if let Some(title) = self.session.resumed_title.take() {
			self.transcript.session.title = Some(title);
		}
		let old = self.session.id.take_if(|old| *old != id);
		let switched = old.is_some();
		if !same {
			self.session.bypass = false;
		}
		if !std::mem::take(&mut self.session.was.1) && old.is_some() {
			self.session.was.0.clear();
		}
		if old.is_some() {
			self.prompts.claude = super::ClaudeCycle::default();
		}
		// Whatever opened, the mark is spent: it must never outlive the session
		// it was set for.
		let doomed = self.session.doomed.take();
		self.adopt_carried(&id, old.is_some());
		// Claude Code and OpenCode replay a session without its title, and
		// the one it got in Tern no agent knows.
		let untitled = |title: &Option<String>| title.as_ref().is_none_or(|t| t.trim().is_empty());
		if reopened && untitled(&self.transcript.session.title) {
			self.transcript.session.title = self.name_here(&id);
		}
		let title = &self.transcript.session.title;
		if reopened
			&& title.as_ref().is_none_or(|title| title.trim().is_empty())
			&& self.agent.can_list()
		{
			self.list(None, Pending::Title(id.clone()));
		}
		self.transcript.name_from_prompt();
		if let Some(old) = old {
			self.stop_asides();
			let doomed = doomed.as_ref() == Some(&old);
			let let_go = self.halting();
			self.forget_settings();
			// The session a rewind left stays open for its undo, unless it was
			// just closed to stop it.
			if doomed || let_go || !self.undoes_to(&old) {
				self.drop_undo();
				if doomed {
					self.send_close(&old);
				} else {
					self.close_session(old.clone());
				}
			}
			if doomed {
				let request = acp::DeleteSessionRequest::new(old.clone());
				let method = acp::AGENT_METHOD_NAMES.session_delete;
				self.request(method, &request, Pending::Delete(old));
			}
			self.feed_panels();
			self.status.clear(ui);
		}
		if let Some((_, place)) = self.session.moving.take_if(|(session, _)| *session == id) {
			self.move_to(ui, place);
		}
		self.session.moving = None;
		// ACP asks clients that support config options to ignore the legacy
		// modes when an agent sends both (pi-acp sends its thinking level as
		// each), else the dock shows the same setting twice.
		let modes = modes.filter(|_| config.as_ref().is_none_or(Vec::is_empty));
		let options = crate::delegate_options::Options::observe(
			config.as_deref().unwrap_or_default(),
			modes.as_ref(),
			self.session.legacy.as_ref(),
		);
		if let Err(error) = options.save(&self.launch.state_dir, &self.launch.agent.id) {
			tracing::warn!(%error, "could not cache agent options");
		}
		if let Some(modes) = &modes {
			self.transcript.session.mode = Some(modes.current_mode_id.0.to_string());
		}
		self.session.modes = modes;
		if let Some(config) = config {
			self.transcript.session.config = config;
		}
		self.session.id = Some(id);
		self.sync_bypass();
		self.report_session(ui);
		self.sign_in.signed_out = false;
		self.agent.failure = None;
		let title = self.transcript.session.title.clone();
		self.index_session(title.as_deref());
		// The agent reads the account's usage through a live session, so it
		// has a full snapshot only once one exists.
		self.refresh_quota();
		let first = !std::mem::replace(&mut self.session.started, true);
		let model_found = self.choose(first, preset);
		if first {
			// What only the model asked for may have waits until it is set.
			let later = self.settling();
			if let Some(mode) = self.launch.mode.clone() {
				if self.valid_launch_selection(&mode) {
					self.apply_mode(&mode);
				}
			} else if self.agy_launched_bypass() && self.has_synthetic_bypass() {
				self.enable_bypass();
			} else if self.launch.unattended {
				self.go_unattended();
			}
			for (id, value) in self.launch.options.clone() {
				if self.valid_launch_selection(&id) && self.valid_launch_selection(&value) {
					let config = &self.transcript.session.config;
					if later && named(config, &id, &value).is_none() {
						self.session.launched.push((id, value));
					} else {
						self.apply_option(&id, &value);
					}
				}
			}
			if let Some(text) = self.launch.prompt.take() {
				// Nobody may be looking at a chat another agent started.
				if model_found || self.launch.unattended {
					self.prompts.queue.insert(0, Queued {
						text,
						attachments: Vec::new(),
						delivery: Delivery::Interrupt,
						held: false,
						own: None,
					});
				} else {
					// The model asked for isn't the chat's: the prompt waits in
					// the composer, ahead of what was typed meanwhile, instead
					// of running on another one.
					let typed = &self.draft.composer.text;
					let text = if typed.is_empty() {
						text
					} else {
						format!("{text}\n{typed}")
					};
					self.draft.composer.set(text, None);
				}
			}
		} else if switched && self.agy_launched_bypass() && self.has_synthetic_bypass() {
			self.enable_bypass();
		}
		match self.session.wanted.take() {
			Some(Wanted::New) => self.new_session(),
			Some(Wanted::Stored(id, place, title)) => self.reopen_in(id, place, title),
			None => self.drain_queue(ui),
		}
	}

	/// What the open session told of itself. While another one loads it isn't
	/// on screen: the load replays there, the chat's own is set aside.
	pub(super) fn told_of(&self) -> &transcript::Session {
		&self
			.session
			.kept
			.as_ref()
			.unwrap_or(&self.transcript)
			.session
	}

	/// The model and thinking level the session runs on, as far as the agent
	/// tells.
	pub(super) fn running_on(&self) -> Choice {
		let legacy = self.session.legacy.as_ref();
		choice_of(&self.told_of().config, legacy, self.session.chosen.clone())
	}

	/// Keeps what the open session runs on for when it is opened again. Not
	/// while a change is unanswered: that isn't settled yet.
	pub(super) fn keep_choice(&self) {
		if let Some(session) = &self.session.id
			&& self.session.owed.is_empty()
			&& !self.settling()
		{
			self.choose_for(session, self.running_on());
		}
	}

	/// Keeps `choice` as what `session` is to be opened again on.
	fn choose_for(&self, session: &acp::SessionId, choice: Choice) {
		if choice == Choice::default() {
			return;
		}
		if let Err(err) = self.session.ledger.choose(&session.0, choice) {
			tracing::warn!(%err, "keeping a session's model failed");
		}
	}

	/// Session `next` goes on from session `from`: it is to run on what that
	/// runs on now, or was left on.
	pub(super) fn go_on_as(&self, from: &acp::SessionId, next: &acp::SessionId) {
		let choice = if self.session.id.as_ref() == Some(from) {
			Some(self.running_on())
		} else {
			self.session.ledger.choice(&from.0)
		};
		if let Some(choice) = choice {
			self.choose_for(next, choice);
		}
	}

	/// Puts the session that just opened on its model and thinking level: the
	/// launch's on the chat's `first` one, else those it was left on, else
	/// `preset`'s. The launch's `--effort` goes before either level. False when
	/// it lacks the model it was launched for and doesn't start on another, as
	/// Pi doesn't.
	fn choose(&mut self, first: bool, preset: Preset) -> bool {
		self.session.chosen.clear();
		let effort = self.launch.effort.clone().filter(|_| first);
		let effort = effort
			.filter(|level| self.valid_launch_selection(level))
			.map(|level| Effort { level: acp::SessionConfigValueId::new(level), by: By::Flag });
		let own = self
			.session
			.id
			.as_ref()
			.and_then(|id| self.session.ledger.choice(&id.0));
		// A copy opening for the first time has only its parent's choice.
		let copied = first && matches!(self.launch.start, Start::Fork(_));
		let unsaved = copied || own.is_none() && self.agy();
		let mut found = true;
		if first
			&& let Some(model) = self.launch.model.clone()
			&& self.valid_launch_selection(&model)
		{
			found = self.apply_model(&model, effort, By::Flag) || !self.pi();
		} else if let Some(own) = own {
			self.choose_again(first, own, effort);
		} else {
			self.apply_preset(preset, effort);
		}
		// What needed no change has no answer to save it.
		if unsaved {
			self.keep_choice();
		}
		found
	}

	/// Puts a session opened again back on the model, thinking level and speed
	/// it was left on: many agents bring it back on their default. The launch's
	/// own options, which the chat's `first` session gets, go before.
	fn choose_again(&mut self, first: bool, own: Choice, effort: Option<Effort>) {
		let Choice { model, named, effort: level, with } = own;
		let launched = &self.launch.options;
		let ours = |id: &String| first && launched.iter().any(|(own, _)| own == id);
		self.session.chosen = with.clone();
		self.session.owed = with.into_iter().filter(|(id, _)| !ours(id)).collect();
		self.choose_model_again(model, named, level, effort);
		self.pay_options();
	}

	/// Sets the picked model and thinking level when the agent still has the
	/// model, else the configured one at its own level. `effort`, the launch's,
	/// goes before either level.
	fn apply_preset(&mut self, Preset { picks, configured }: Preset, effort: Option<Effort>) {
		let picked = picks
			.model
			.as_deref()
			.and_then(|model| self.find_model(model));
		// The level was picked for the model: it goes when the agent drops it.
		let retired = picks.model.is_some() && picked.is_none();
		let effort = effort.or_else(|| {
			picks
				.effort
				.filter(|_| !retired)
				.map(|level| Effort::preset(acp::SessionConfigValueId::new(level)))
		});
		let named = |name: &str| {
			saved_model(&self.transcript.session.config, self.session.legacy.as_ref(), name)
		};
		let switch = match picked {
			// Set through the options where they name the model too: their
			// answer tells the level a picked one is matched against.
			Some((overlay::ModelChoice::Legacy(id), _)) => named(&id),
			Some((model, current)) => (!current).then_some((model, None)),
			None => configured.as_deref().and_then(named),
		};
		if let Some((model, own)) = switch {
			self.switch_model(model, effort.or_else(|| own.map(Effort::preset)), By::Preset);
		} else if let Some(effort) = effort {
			self.apply_effort(&effort);
		}
	}

	/// Keeps `pick`, which the agent agreed to, for its new chats.
	pub(super) fn keep_pick(&self, pick: Pick) {
		let effort = level_of(&self.told_of().config).filter(|level| level != PERSISTENT);
		let (dir, agent) = (&self.launch.state_dir, &self.launch.agent.id);
		if let Err(err) = Picks::keep(dir, agent, pick, effort) {
			tracing::warn!(%err, "keeping the picked model failed");
		}
	}

	/// Sets the options a session opened again was left with, and those of the
	/// launch that waited for its model, once nothing they wait for is
	/// unanswered. One of the former the agent no longer offers is let go.
	pub(super) fn pay_options(&mut self) {
		if self.settling() {
			return;
		}
		for (id, value) in std::mem::take(&mut self.session.launched) {
			self.apply_option(&id, &value);
		}
		for (id, value) in std::mem::take(&mut self.session.owed) {
			let config = &self.transcript.session.config;
			if let Some((id, value, false)) = named(config, &id, &value) {
				self.set_config(id, value, By::Preset);
			}
		}
	}

	/// The model and level of [`Self::choose_again`], the launch's `effort`
	/// before the latter.
	fn choose_model_again(
		&mut self,
		model: Option<String>,
		named: Option<String>,
		level: Option<String>,
		effort: Option<Effort>,
	) {
		let config = &self.transcript.session.config;
		let legacy = self.session.legacy.as_ref();
		let offered = |saved: &str| {
			let model = acp::SessionConfigOptionCategory::Model;
			config_pick(config, &model, saved).is_some()
				|| legacy.is_some_and(|models| legacy_find(models, saved).is_some())
		};
		// `default` names whatever is the default now, not what the session
		// ran on: the agent knows that better. A model the session no longer
		// lists by its id is looked for by its name.
		let by = match (model, named) {
			(Some(id), _) if id == "default" => None,
			(Some(id), Some(name)) if !offered(&id) && offered(&name) => Some(name),
			(id, _) => id,
		};
		// A level belongs to its model: with another it isn't asked for.
		let gone = by.as_ref().is_some_and(|saved| !offered(saved));
		let effort = effort.or_else(|| {
			let level = level.filter(|_| !gone)?;
			Some(Effort::preset(acp::SessionConfigValueId::new(level)))
		});
		let model = by.and_then(|saved| saved_model(config, legacy, &saved));
		if let Some((model, own)) = model {
			self.switch_model(model, effort.or_else(|| own.map(Effort::preset)), By::Preset);
		} else if let Some(effort) = effort {
			self.apply_effort(&effort);
		}
	}

	fn valid_launch_selection(&mut self, value: &str) -> bool {
		if !value.trim().is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control) {
			return true;
		}
		tracing::warn!("invalid startup selection ignored");
		self
			.transcript
			.notice(Tone::Warning, stencil_i18n::tr!("app_session.invalid_launch_selection"));
		false
	}

	/// The pick that setting the legacy list's `model` makes. An agent with a
	/// model option as well (Antigravity) lists each model's thinking levels
	/// there as models of their own.
	fn legacy_pick(&self, model: String) -> Pick {
		let config = &self.told_of().config;
		if select_of(config, &acp::SessionConfigOptionCategory::Model).is_some() {
			Pick::Leveled(model)
		} else {
			Pick::Model(model)
		}
	}

	/// The model option's value matching `model` by id, else by name
	/// (case-insensitively), else the legacy model list's (for Antigravity,
	/// also the one whose id the name spells), and whether the session is on
	/// it.
	fn find_model(&self, model: &str) -> Option<(overlay::ModelChoice, bool)> {
		let config = &self.told_of().config;
		if let Some((id, value, current)) =
			config_pick(config, &acp::SessionConfigOptionCategory::Model, model)
		{
			return Some((overlay::ModelChoice::Config(id, value), current));
		}
		// A model only the legacy list has: Antigravity lists each model's
		// thinking levels there as models of their own.
		let agy = self.agy();
		let models = self.session.legacy.as_ref()?;
		let hit =
			legacy_find(models, model).or_else(|| if agy { spelled(models, model) } else { None })?;
		// agy tells changes in its options: the list's current model stays the
		// one the session opened on. Just after `session/set_model` the options
		// are the ones behind, so both have to agree.
		let told = agy && select_of(config, &acp::SessionConfigOptionCategory::Model).is_some();
		let on = || {
			split_level(&hit.name)
				.and_then(|named| leveled_pick(config, named))
				.is_some_and(|(.., current)| current)
		};
		let current = hit.id == models.current && (!told || on());
		Some((overlay::ModelChoice::Legacy(hit.id.clone()), current))
	}

	/// `--model` and `/model`: the model [`Self::find_model`] finds, for Pi
	/// else the one its pattern picks ([`pi_model_pick`]), then thought level
	/// `effort`. False, with a notice, when there is none; the level is set
	/// all the same.
	pub(super) fn apply_model(&mut self, model: &str, effort: Option<Effort>, by: By) -> bool {
		let found = self.find_model(model).or_else(|| {
			if !self.pi() {
				return None;
			}
			let (id, value, current) = pi_model_pick(&self.told_of().config, model)?;
			Some((overlay::ModelChoice::Config(id, value), current))
		});
		let known = found.is_some();
		match found {
			Some((choice, false)) => {
				self.switch_model(choice, effort, by);
				return true;
			},
			Some((choice, true)) => {
				if by == By::User {
					self.keep_pick(match choice {
						overlay::ModelChoice::Config(_, value) => Pick::Model(value.to_string()),
						overlay::ModelChoice::Legacy(model) => self.legacy_pick(model),
					});
				}
			},
			None => {
				self.transcript.notice(
					Tone::Warning,
					stencil_i18n::tr!(
						"app_session.has_no_model_named",
						agent = self.name(),
						model = model
					),
				);
			},
		}
		if let Some(effort) = effort {
			self.apply_effort(&effort);
		}
		known
	}

	/// `--effort`, `/effort`, or the level that goes with a model: the
	/// thought-level option's value matching it by id, else by name
	/// (case-insensitively). False without one, with a notice unless the chat
	/// set it by itself.
	pub(super) fn apply_effort(&mut self, effort: &Effort) -> bool {
		let by = effort.by;
		let level = &*effort.level.0;
		let category = acp::SessionConfigOptionCategory::ThoughtLevel;
		match config_pick(&self.told_of().config, &category, level) {
			Some((_, value, true)) => {
				if by == By::User && &*value.0 != PERSISTENT {
					self.keep_pick(Pick::Effort(value.to_string()));
				}
				true
			},
			Some((id, value, false)) => {
				self.set_config(id, acp::SessionConfigOptionValue::value_id(value), by);
				true
			},
			None if by == By::Preset => {
				tracing::debug!(level, "the session's model lacks the saved thinking level");
				false
			},
			None => {
				self.transcript.notice(
					Tone::Warning,
					stencil_i18n::tr!(
						"app_session.has_no_effort_named",
						agent = self.name(),
						effort = level
					),
				);
				false
			},
		}
	}

	/// The mode for a chat whose user is another agent, when the agent has one.
	fn go_unattended(&mut self) {
		let modes: Vec<(String, String)> = match &self.session.modes {
			Some(modes) => modes
				.available_modes
				.iter()
				.map(|m| (m.id.0.to_string(), m.name.clone()))
				.collect(),
			None => {
				select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Mode)
					.map_or_default(|(_, select)| {
						choices(select)
							.into_iter()
							.map(|o| (o.value.0.to_string(), o.name.clone()))
							.collect()
					})
			},
		};
		let modes = modes.iter().map(|(id, name)| (id.as_str(), name.as_str()));
		if let Some(mode) = crate::delegate_options::unattended(modes) {
			self.apply_mode(mode);
		}
	}

	/// `--option ID=VALUE`: config option `id`, its value by id or name; the
	/// thought level goes by `effort` and `reasoning` too.
	fn apply_option(&mut self, id: &str, value: &str) {
		let config = &self.transcript.session.config;
		let has = config.iter().any(|o| o.id.0.eq_ignore_ascii_case(id));
		match named(config, id, value) {
			Some((id, value, _)) => self.set_config(id, value, By::Flag),
			None if !has && matches!(id, "effort" | "reasoning") => {
				let level = acp::SessionConfigValueId::new(value);
				self.apply_effort(&Effort { level, by: By::Flag });
			},
			None => {
				self.transcript.notice(
					Tone::Warning,
					stencil_i18n::tr!(
						"app_session.has_no_option_named",
						agent = self.name(),
						option = format!("{id}={value}")
					),
				);
			},
		}
	}

	/// The model switcher's pick: `model`, then thought level `effort` once
	/// the agent agreed to the model, matched against the levels it offers
	/// then ([`Self::apply_effort`]).
	pub(super) fn switch_model(
		&mut self,
		model: overlay::ModelChoice,
		effort: Option<Effort>,
		by: By,
	) {
		match model {
			overlay::ModelChoice::Config(id, value) => {
				self.change_config(id, acp::SessionConfigOptionValue::value_id(value), effort, by);
			},
			overlay::ModelChoice::Legacy(model) => self.set_legacy_model(model, effort, by),
		}
	}

	/// The legacy `session/set_model`, then thought level `effort`; the chip
	/// follows once the agent agrees.
	fn set_legacy_model(&mut self, model: String, effort: Option<Effort>, by: By) {
		let Some(session) = &self.session.id else {
			return;
		};
		let body = legacy::set_model_params(session, &model);
		let picked = (by == By::User).then(|| self.legacy_pick(model.clone()));
		self.send(Request {
			what:   Pending::SetLegacyModel { model, effort, picked },
			method: legacy::SET_MODEL,
			params: body,
		});
	}

	/// Whether the chat offers Tern's synthetic Bypass mode for Antigravity
	/// (`auto` mode plus client-side auto-approval), because `agy acp` does not
	/// expose a bypass mode of its own.
	pub(super) fn has_synthetic_bypass(&self) -> bool {
		self.bypass_target().is_some()
	}

	/// The real Antigravity execution mode that backs Tern's synthetic Bypass
	/// mode: `auto` when offered, else `accept-edits`, else `default`, else the
	/// first non-plan mode.
	fn bypass_target(&self) -> Option<&str> {
		if !self.antigravity() {
			return None;
		}
		let ids: Vec<&str> = if let Some(modes) = &self.session.modes {
			modes.available_modes.iter().map(|m| &*m.id.0).collect()
		} else {
			let (_, select) =
				select_of(&self.told_of().config, &acp::SessionConfigOptionCategory::Mode)?;
			choices(select).into_iter().map(|o| &*o.value.0).collect()
		};
		if ids.iter().any(|id| {
			id.eq_ignore_ascii_case(BYPASS_MODE) || id.eq_ignore_ascii_case("bypassPermissions")
		}) {
			return None;
		}
		for wanted in ["auto", "accept-edits", "default"] {
			if let Some(&id) = ids.iter().find(|id| id.eq_ignore_ascii_case(wanted)) {
				return Some(id);
			}
		}
		ids.into_iter().find(|id| !super::plans::plans(id))
	}

	/// Whether this request changes the open session's mode.
	pub(super) fn changes_mode(&self, pending: &Pending) -> bool {
		match pending {
			Pending::SetMode(_) => true,
			Pending::SetConfig { session, before: Some(was), .. }
				if self.session.id.as_ref() == Some(session) =>
			{
				select_of(&self.told_of().config, &acp::SessionConfigOptionCategory::Mode)
					.is_some_and(|(option, _)| option.id == was.id)
			},
			_ => false,
		}
	}

	/// Whether a mode change request is currently in flight.
	pub(super) fn setting_mode(&self) -> bool {
		self.requests.in_flight(|p| self.changes_mode(p))
	}

	/// Both notifications and option replies can change the underlying mode.
	/// A local, optimistic selection alone never authorizes a permission.
	pub(super) fn sync_bypass(&mut self) {
		if !self.session.bypass || self.setting_mode() {
			return;
		}
		let session = self.told_of();
		let current = if let Some(modes) = &self.session.modes {
			session.mode.as_deref().unwrap_or(&modes.current_mode_id.0)
		} else {
			let mode = select_of(&session.config, &acp::SessionConfigOptionCategory::Mode);
			mode.map_or("", |(_, select)| &*select.current_value.0)
		};
		if self.planning() || self.bypass_target() != Some(current) {
			self.session.bypass = false;
			return;
		}
		self.approve_pending_permissions();
	}

	/// Immediately approves any open or queued non-plan tool permission prompts
	/// once Bypass mode is turned on.
	fn approve_pending_permissions(&mut self) {
		let blocked = self.requests.blocker().is_some();
		let mut approved = self.requests.approve_shown(&mut self.overlays);
		let mut keep = std::collections::VecDeque::new();
		for item in self.requests.take_waiting() {
			match &item {
				Waiting::Permission(id, request) if let Some(option) = self.approves(request) => {
					approved.push((id.clone(), option));
				},
				_ => keep.push_back(item),
			}
		}
		self.requests.restore_waiting(keep);
		if let Some(client) = &self.agent.client {
			for (id, option) in approved {
				let outcome =
					acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(option));
				client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
			}
		}
		if blocked && self.requests.blocker().is_none() {
			self.transcript.unblocked(transcript::now_ms());
		}
	}

	/// Switches Antigravity into Tern's synthetic Bypass mode: puts the agent
	/// in `auto` (or its closest working mode) and auto-approves tool
	/// permission requests in Tern.
	pub(super) fn enable_bypass(&mut self) {
		let Some(target) = self.bypass_target() else {
			return;
		};
		if self.session.id.is_none() || self.agent.client.is_none() {
			return;
		}
		if let Some(modes) = &self.session.modes {
			let current = self
				.told_of()
				.mode
				.as_deref()
				.unwrap_or(&modes.current_mode_id.0);
			if current != target {
				self.set_mode(acp::SessionModeId::new(target));
			}
		} else if let Some((option, select)) =
			select_of(&self.told_of().config, &acp::SessionConfigOptionCategory::Mode)
			&& &*select.current_value.0 != target
		{
			let id = option.id.clone();
			let value =
				acp::SessionConfigOptionValue::value_id(acp::SessionConfigValueId::new(target));
			self.set_config(id, value, By::User);
		}
		self.session.bypass = true;
		self.sync_bypass();
	}

	/// `--mode`: a session mode by id or name, else the mode option's value.
	/// False, with a notice, without one.
	pub(super) fn apply_mode(&mut self, mode: &str) -> bool {
		if self.has_synthetic_bypass() && mode.eq_ignore_ascii_case(BYPASS_MODE) {
			self.enable_bypass();
			return true;
		}
		let by_mode = self.session.modes.as_ref().and_then(|m| {
			m.available_modes
				.iter()
				.find(|x| &*x.id.0 == mode)
				.or_else(|| {
					m.available_modes
						.iter()
						.find(|x| x.name.eq_ignore_ascii_case(mode))
				})
				.map(|x| x.id.clone())
		});
		if let Some(id) = by_mode {
			self.set_mode(id);
			return true;
		}
		let config = &self.told_of().config;
		if let Some((id, value, _)) =
			config_pick(config, &acp::SessionConfigOptionCategory::Mode, mode)
		{
			self.set_config(id, acp::SessionConfigOptionValue::value_id(value), By::User);
			return true;
		}
		self.transcript.notice(
			Tone::Warning,
			stencil_i18n::tr!("app_session.has_no_mode_named", agent = self.name(), mode = mode),
		);
		false
	}

	/// `session/set_mode`.
	pub(super) fn set_mode(&mut self, mode: acp::SessionModeId) {
		let Some(session) = self.session.id.clone() else {
			return;
		};
		self.session.bypass = false;
		// Shown at once; the answer (or a `current_mode_update`) confirms.
		for transcript in self.transcripts(&session) {
			transcript.session.mode = Some(mode.0.to_string());
		}
		let request = acp::SetSessionModeRequest::new(session, mode.clone());
		self.request(acp::AGENT_METHOD_NAMES.session_set_mode, &request, Pending::SetMode(mode));
	}

	/// `session/set_config_option`.
	pub(super) fn set_config(
		&mut self,
		id: acp::SessionConfigId,
		value: acp::SessionConfigOptionValue,
		by: By,
	) {
		self.change_config(id, value, None, by);
	}

	/// `session/set_config_option`, then thought level `effort` once it is
	/// answered.
	fn change_config(
		&mut self,
		id: acp::SessionConfigId,
		value: acp::SessionConfigOptionValue,
		effort: Option<Effort>,
		by: By,
	) {
		let Some(session) = self.session.id.clone() else {
			return;
		};
		// What it was left at counts no more.
		self.session.owed.retain(|(owed, _)| *owed != *id.0);
		let mut picked = None;
		let mut before = None;
		let mut is_mode = false;
		if let Some(option) = self.told_of().config.iter().find(|option| option.id == id) {
			is_mode = option.category == Some(acp::SessionConfigOptionCategory::Mode);
			picked = pick_of(option, &value).filter(|_| by == By::User);
			before = config::value(option).map(|stood| Was {
				id:     id.clone(),
				value:  stood,
				asked:  value.clone(),
				chosen: self.session.chosen.get(&*id.0).cloned(),
			});
			let kept = config::kept(option, &value);
			if option.category == Some(acp::SessionConfigOptionCategory::Model) {
				self.panels.forget_context();
			}
			if let Some(kept) = kept {
				self.session.chosen.insert(id.to_string(), kept);
			}
		}
		if is_mode {
			self.session.bypass = false;
		}
		// Shown at once; the answer carries the whole set.
		for transcript in self.transcripts(&session) {
			config::show(&mut transcript.session.config, &id, &value);
		}
		let request = acp::SetSessionConfigOptionRequest::new(session.clone(), id, value);
		self.request(
			acp::AGENT_METHOD_NAMES.session_set_config_option,
			&request,
			Pending::SetConfig { session, effort, before, picked },
		);
	}

	/// The transcripts that tell of `session`: the one on screen, and while a
	/// load replays there, the one of the open session it set aside.
	pub(super) fn transcripts(
		&mut self,
		session: &acp::SessionId,
	) -> impl Iterator<Item = &mut Transcript> {
		let open = self.session.id.as_ref() == Some(session);
		let shown = match &self.session.kept {
			Some(_) => self.session.opening.as_ref() == Some(session),
			None => open,
		};
		let kept = self.session.kept.as_mut().filter(|_| open);
		kept
			.into_iter()
			.chain(shown.then_some(&mut self.transcript))
	}

	/// The agent answered a change of an option of `session` with `result`,
	/// which tells all of them; `before` is what it was, `effort` the thought
	/// level to set next.
	pub(super) fn option_answered(
		&mut self,
		ui: &mut Ui,
		session: &acp::SessionId,
		effort: Option<Effort>,
		before: Option<Was>,
		picked: Option<Pick>,
		result: Value,
	) {
		let silent = result.as_object().is_some_and(serde_json::Map::is_empty);
		let told = serde_json::from_value::<acp::SetSessionConfigOptionResponse>(result)
			.map(|r| r.config_options)
			.inspect_err(|err| tracing::debug!(%err, "the answer to an option's change tells none"))
			.ok();
		if self.session.id.as_ref() != Some(session) {
			if let Some(config) = told {
				self.left_on(session, &config, before);
			}
			return;
		}
		self.option_set();
		let agreed = if let Some(config) = told {
			// It may have left the option where it was.
			let changed = before.is_none_or(|was| {
				let option = config.iter().find(|option| option.id == was.id);
				was.value == was.asked || option.and_then(config::value) != Some(was.value)
			});
			crate::delegate_options::update_config(
				&self.launch.state_dir,
				&self.launch.agent.id,
				&config,
			);
			for transcript in self.transcripts(session) {
				transcript.session.config.clone_from(&config);
			}
			changed
		} else {
			if !silent {
				self.unset(session, before);
			}
			silent
		};
		if let Some(picked) = picked.filter(|_| agreed) {
			self.keep_pick(picked);
		}
		self.sync_bypass();
		self.level_follows(effort, agreed);
		self.pay_options();
		self.keep_choice();
		self.drain_queue(ui);
	}

	/// The agent refused a change of an option of the open `session`, or it was
	/// withdrawn.
	pub(super) fn option_refused(
		&mut self,
		ui: &mut Ui,
		session: &acp::SessionId,
		effort: Option<Effort>,
		before: Option<Was>,
	) {
		self.unset(session, before);
		self.level_follows(effort, false);
		self.pay_options();
		self.drain_queue(ui);
	}

	/// Sets thought level `effort`, which was to follow a model: only the
	/// launch's own goes on another one when the agent hasn't `agreed` to it.
	pub(super) fn level_follows(&mut self, effort: Option<Effort>, agreed: bool) {
		if let Some(effort) = effort.filter(|effort| agreed || effort.by == By::Flag) {
			self.apply_effort(&effort);
		}
	}

	/// The agent did not take the change of an option of the open `session`,
	/// shown since it was asked for: it stands where it was `before`, unless a
	/// later change of it is still out or the agent told of another value.
	fn unset(&mut self, session: &acp::SessionId, before: Option<Was>) {
		let Some(Was { id, value, asked, chosen }) =
			before.and_then(|was| self.requests.hand_back(session, was))
		else {
			return;
		};
		for transcript in self.transcripts(session) {
			let config = &mut transcript.session.config;
			let option = config.iter().find(|option| option.id == id);
			if option.and_then(config::value).as_ref() == Some(&asked) {
				config::show(config, &id, &value);
			}
		}
		match chosen {
			Some(chosen) => self.session.chosen.insert(id.to_string(), chosen),
			None => self.session.chosen.remove(&*id.0),
		};
	}

	/// The agent took a change of `session` after the chat left it, whose
	/// options are `config` now: that is what to open it again on.
	fn left_on(
		&self,
		session: &acp::SessionId,
		config: &[acp::SessionConfigOption],
		before: Option<Was>,
	) {
		let own = self.session.ledger.choice(&session.0).unwrap_or_default();
		let mut with = own.with;
		if let Some(was) = before
			&& let Some(option) = config.iter().find(|option| option.id == was.id)
			&& let Some(kept) = config::kept(option, &was.asked)
		{
			with.insert(was.id.to_string(), kept);
		}
		let mut choice = choice_of(config, None, with);
		if choice.model.is_none() {
			(choice.model, choice.named) = (own.model, own.named);
		}
		self.choose_for(session, choice);
	}
}
