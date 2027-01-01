//! The information panels: what `/usage`, `/context`, `/session` and `/jobs`
//! show, and the readings that take a prompt. Opening a panel only sends
//! read-only requests; what an agent answers its own `/context` or `/usage`
//! with is a prompt in the session (Claude names a new session after it, with
//! a model call), so a button of the panel sends it.

use std::path::PathBuf;

use stencil_acp::{
	acp,
	catalog::Source,
	ext::{self, QuotaStatus},
};

use super::{
	App,
	requests::{Pending, Request},
};
use crate::{
	model::{Entry, ToolStatus},
	overlay::{Feed, Report},
	overlays::{
		context, info,
		jobs::{self, Job, Jobs, Stop},
		tape::{self, Tape},
		usage,
	},
	report::{self, Breakdown},
	transcript::{Compacts, now_ms},
	view::tools,
};

/// The readings taken for the panels.
#[derive(Default)]
pub(super) struct Panels {
	/// The agent is answering its own command: what it has said.
	reading:      Option<Reading>,
	/// The last breakdown of the context.
	breakdown:    Option<(Breakdown, u64)>,
	/// The last `/context` answer that was none.
	context_text: Option<String>,
	/// The last `/usage` answer's facts.
	usage:        Option<(Vec<(String, String)>, u64)>,
}

/// An agent's answer to its own command, as it comes.
struct Reading {
	/// Which command.
	what:    Report,
	/// The message it came in: Claude sends the answer twice, in two.
	message: Option<acp::MessageId>,
	/// What it said.
	text:    String,
}

impl Panels {
	/// Another session or model: its context isn't the one read.
	pub(super) fn forget_context(&mut self) {
		self.breakdown = None;
		self.context_text = None;
	}
}

impl App {
	/// Whether this is Tern's own agent `id`.
	fn builtin(&self, id: &str) -> bool {
		let agent = &self.launch.agent;
		agent.source == Source::BuiltIn && agent.id == id
	}

	/// Whether the agent answers `report`'s command from what it knows,
	/// without calling a model.
	fn answers(&self, report: Report) -> bool {
		let known = match report {
			Report::Context => self.builtin("claude") || self.builtin("copilot"),
			Report::Usage => self.builtin("copilot"),
		};
		known
			&& self
				.transcript
				.session
				.commands
				.iter()
				.any(|c| c.name == report.command())
	}

	/// Whether the agent can be asked for `report` now, and why not. `None`
	/// when it doesn't answer it at all.
	fn askable(&self, report: Report) -> Option<Result<(), String>> {
		if !self.answers(report) {
			return None;
		}
		let begun = self
			.transcript
			.items()
			.iter()
			.any(|item| matches!(item.entry, Entry::User(_)));
		Some(if self.session.id.is_none() || !begun {
			Err(stencil_i18n::tr!("app_panels.first_message", agent = self.name()))
		} else if self.prompts.turn.is_some() || self.opening_session() || self.settling() {
			Err(stencil_i18n::tr!("app_panels.after_the_turn", agent = self.name()))
		} else {
			Ok(())
		})
	}

	/// Sends the agent its own `report` command. The answer goes to the
	/// panel, not into the conversation; prompts written meanwhile wait
	/// ([`Self::settling`]).
	pub(super) fn ask_report(&mut self, report: Report) {
		if !matches!(self.askable(report), Some(Ok(())))
			|| self.panels.reading.is_some()
			|| self.agent.client.is_none()
		{
			return;
		}
		let Some(session) = self.session.id.clone() else {
			return;
		};
		self.panels.reading =
			Some(Reading { what: report, message: None, text: String::new() });
		let text = acp::ContentBlock::from(format!("/{}", report.command()));
		let request = acp::PromptRequest::new(session, vec![text]);
		self.request(acp::AGENT_METHOD_NAMES.session_prompt, &request, Pending::Report);
		self.feed_panels();
	}

	/// Takes what the agent says while it answers a panel's command; false
	/// for everything else.
	pub(super) fn read_aside(&mut self, note: &acp::SessionNotification) -> bool {
		if self.session.id.as_ref() != Some(&note.session_id) {
			return false;
		}
		let Some(reading) = &mut self.panels.reading else {
			return false;
		};
		match &note.update {
			acp::SessionUpdate::AgentMessageChunk(chunk) => {
				if reading.text.is_empty() {
					reading.message.clone_from(&chunk.message_id);
				}
				if let acp::ContentBlock::Text(text) = &chunk.content
					&& reading.message == chunk.message_id
				{
					reading.text.push_str(&text.text);
				}
				true
			},
			acp::SessionUpdate::UserMessageChunk(_) => true,
			_ => false,
		}
	}

	/// The agent answered the panel's command (or, `false`, didn't).
	pub(super) fn report_read(&mut self, answered: bool) {
		let Some(reading) = self.panels.reading.take() else {
			return;
		};
		if answered {
			let now = now_ms();
			match reading.what {
				Report::Context => {
					if let Some(read) = Breakdown::parse(&reading.text) {
						if let Some(kept) = read.reserve() {
							self.transcript.session.compacts = Some(Compacts::Buffer(kept));
						}
						self.panels.breakdown = Some((read, now));
						self.panels.context_text = None;
					} else {
						self.panels.breakdown = None;
						self.panels.context_text = Some(reading.text);
					}
				},
				Report::Usage => self.panels.usage = Some((report::facts(&reading.text), now)),
			}
		}
		self.feed_panels();
	}

	/// The agent went away: nothing answers any more.
	pub(super) fn drop_reading(&mut self) {
		self.panels.reading = None;
	}

	/// Asks for the account's quota again, where that takes no prompt.
	/// Whether a reading is on its way.
	pub(super) fn refresh_quota(&mut self) -> bool {
		let asked = |p: &Pending| matches!(p, Pending::QuotaStatus | Pending::Account);
		if self.requests.in_flight(asked) {
			return true;
		}
		if self.agent.client.is_none() || self.session.id.is_none() {
			return false;
		}
		if self.agent.quota.supported {
			self.send(Request {
				what:   Pending::QuotaStatus,
				method: ext::QUOTA_STATUS,
				params: serde_json::json!({}),
			});
			true
		} else if self.builtin("vibe") {
			let params = serde_json::json!({ "sessionId": self.session.id });
			self.send(Request { what: Pending::Account, method: ext::VIBE_ACCOUNT, params });
			true
		} else {
			self.refresh_agy(true);
			self.builtin("agy")
		}
	}

	/// Vibe's account answered: its plan and what is used of it.
	pub(super) fn read_account(&mut self, result: &serde_json::Value) {
		let (plan, status): (_, QuotaStatus) = ext::vibe_account(result);
		self.agent.quota.plan = plan;
		self.read_quota(status);
	}

	/// `/usage`, with a fresh reading asked for.
	pub(super) fn open_usage(&mut self) {
		self.refresh_quota();
		self.overlays.open(usage::Usage::new(self.usage_data()));
	}

	/// `/context`.
	pub(super) fn open_context(&mut self) {
		self
			.overlays
			.open(context::Context::new(self.context_data()));
	}

	/// `/session`.
	pub(super) fn open_info(&mut self) {
		self.overlays.open(info::Info::new(self.info_data()));
	}

	/// `/jobs`.
	pub(super) fn open_jobs(&mut self) {
		self.overlays.open(Jobs::new(self.job_rows()));
	}

	/// `/hub`, including when only the host knows of any agents.
	pub(super) fn open_tape(&mut self) {
		self
			.overlays
			.open(Tape::new(&self.transcript, &self.launch.cwd));
	}

	/// Gives the open panels what changed.
	pub(super) fn feed_panels(&mut self) {
		if self.overlays.contains(usage::KEY) {
			let data = self.usage_data();
			self.overlays.feed(usage::KEY, Feed::Usage(Box::new(data)));
		}
		if self.overlays.contains(context::KEY) {
			let data = self.context_data();
			self
				.overlays
				.feed(context::KEY, Feed::Context(Box::new(data)));
		}
		if self.overlays.contains(info::KEY) {
			let data = self.info_data();
			self.overlays.feed(info::KEY, Feed::Session(Box::new(data)));
		}
		if self.overlays.contains(jobs::KEY) {
			let jobs = self.job_rows();
			self.overlays.feed(jobs::KEY, Feed::Jobs(jobs));
		}
		if self.overlays.contains(tape::KEY) {
			let tape = Tape::new(&self.transcript, &self.launch.cwd);
			self.overlays.feed(tape::KEY, Feed::Tape(tape));
		}
	}

	pub(super) fn settings_snapshot(&self) -> crate::overlays::settings::Snapshot {
		let quota = &self.agent.quota;
		let account = self.sign_in.account.as_ref();
		let account_meta = account.and_then(|a| a.account.as_ref());
		let version = self
			.updates
			.state
			.version
			.clone()
			.or_else(|| (!self.agent.version.is_empty()).then(|| self.agent.version.clone()))
			.or_else(|| self.launch.agent.version.clone());
		crate::overlays::settings::Snapshot {
			account: account.map(|a| a.label.clone()),
			plan: quota
				.plan
				.clone()
				.or_else(|| account_meta.and_then(|a| a.plan.clone())),
			quota: quota.status.as_ref().map(|(status, _)| status.clone()),
			refreshes_quota: self.session.id.is_some()
				&& (quota.supported || self.builtin("vibe") || self.builtin("agy")),
			loading_quota: quota.agy.pending()
				|| self
					.requests
					.in_flight(|p| matches!(p, Pending::QuotaStatus | Pending::Account)),
			version,
		}
	}

	fn usage_data(&self) -> usage::Data {
		let quota = &self.agent.quota;
		let account = self
			.sign_in
			.account
			.as_ref()
			.and_then(|a| a.account.as_ref());
		usage::Data {
			agent:     self.name().to_owned(),
			plan:      quota
				.plan
				.clone()
				.or_else(|| account.and_then(|a| a.plan.clone())),
			quota:     quota.status.clone(),
			error:     quota.error.clone(),
			refreshes: self.session.id.is_some()
				&& (quota.supported || self.builtin("vibe") || self.builtin("agy")),
			loading:   self.reading(Report::Usage)
				|| quota.agy.pending()
				|| self
					.requests
					.in_flight(|p| matches!(p, Pending::QuotaStatus | Pending::Account)),
			told:      self.panels.usage.clone(),
			ask:       self.askable(Report::Usage),
		}
	}

	/// Whether the agent is answering `report`'s command.
	fn reading(&self, report: Report) -> bool {
		self
			.panels
			.reading
			.as_ref()
			.is_some_and(|r| r.what == report)
	}

	/// The context's tokens and window, as last reported.
	fn window(&self) -> Option<(u64, u64)> {
		let usage = self.transcript.session.usage.as_ref()?;
		(usage.size > 0).then_some((usage.used, usage.size))
	}

	/// The session's cost, once there is one.
	fn cost(&self) -> Option<crate::transcript::Cost> {
		self
			.transcript
			.session
			.cost
			.clone()
			.filter(|cost| cost.amount > 0.0)
	}

	fn context_data(&self) -> context::Data {
		context::Data {
			model:     self.active_model().map(str::to_owned).or_else(|| {
				let (read, _) = self.panels.breakdown.as_ref()?;
				read.model.clone()
			}),
			usage:     self.window(),
			compacts:  self.transcript.session.compacts,
			breakdown: self.panels.breakdown.clone(),
			told:      self.panels.context_text.clone(),
			cost:      self.cost(),
			models:    self.transcript.model_tokens(),
			ask:       self.askable(Report::Context),
			loading:   self.reading(Report::Context),
		}
	}

	fn info_data(&self) -> info::Data {
		let mut agent = Vec::new();
		let mut fact = |key: &str, value: Option<String>| {
			if let Some(value) = value.filter(|v| !v.is_empty()) {
				agent.push((stencil_i18n::tr!(key).into_owned(), value));
			}
		};
		fact("overlays_info.name", Some(self.name().to_owned()));
		fact("overlays_info.version", Some(self.agent.version.clone()));
		fact("overlays_info.model", self.active_model().map(str::to_owned));
		fact("overlays_info.account", self.sign_in.account.as_ref().map(|a| a.label.clone()));
		fact(
			"overlays_info.started",
			self
				.transcript
				.items()
				.iter()
				.find_map(|item| match &item.entry {
					Entry::User(user) if user.at > 0 => i64::try_from(user.at).ok(),
					_ => None,
				})
				.and_then(|at| jiff::Timestamp::from_millisecond(at).ok())
				.map(|at| {
					let at = at.to_zoned(jiff::tz::TimeZone::system());
					at.strftime("%Y-%m-%d %H:%M").to_string()
				}),
		);
		info::Data {
			id: self.session.id.as_ref().map(|id| id.0.to_string()),
			cwd: self.launch.cwd.clone(),
			usage: self.window(),
			agent,
			turns: self.transcript.counts(),
			tokens: Some(self.transcript.totals().tokens).filter(|t| t.total > 0),
			cost: self.cost(),
		}
	}

	/// The running commands, then the subagents.
	fn job_rows(&self) -> Vec<Job> {
		let now = now_ms();
		let client = self.agent.client.as_ref();
		let terminal = |id: &str| {
			let view = client?.terminal(id)?;
			Some((view.output.to_owned(), view.exit, view.running))
		};
		let commands = self.transcript.jobs().map(|tool| Job {
			id:     tool.id.clone(),
			title:  tools::command(tool, &self.launch.cwd).unwrap_or_else(|| tool.title.clone()),
			agent:  None,
			status: ToolStatus::Running,
			took:   now.saturating_sub(tool.started),
			output: tools::output(tool, &terminal).unwrap_or_default(),
			stop:   self
				.stops_job(&tool.id)
				.then(|| Stop::Command(tool.id.clone())),
		});
		let agents = self.transcript.subagents().into_iter().map(|row| Job {
			stop:   (row.cancellable && !row.status.settled()).then_some(Stop::Agent(row.session)),
			took:   row.took.unwrap_or_else(|| now.saturating_sub(row.started)),
			title:  if row.task.is_empty() {
				row.name.clone()
			} else {
				row.task
			},
			id:     row.id,
			agent:  Some(row.name),
			status: row.status,
			output: row.output,
		});
		commands.chain(agents).collect()
	}

	/// The folder `text` names: absolute, `~/…`, or from the chat's folder.
	/// `None` when it is no folder.
	pub(super) fn folder(&self, text: &str) -> Option<PathBuf> {
		let text = text.trim().trim_matches(['"', '\'']);
		let path = match text.strip_prefix('~') {
			Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
				std::env::home_dir()?.join(rest.trim_start_matches(['/', '\\']))
			},
			_ => self.launch.cwd.join(text),
		};
		// Without `..` and links, so the same folder is recognized again.
		let path = std::fs::canonicalize(&path).ok()?;
		path.is_dir().then_some(path)
	}
}
