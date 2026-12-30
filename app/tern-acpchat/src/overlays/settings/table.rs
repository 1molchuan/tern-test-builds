//! The settings of the built-in agents that `/settings` draws controls for,
//! under the pages their desktop apps have. Only documented ones that a chat
//! in Tern goes by: what an agent's terminal interface alone reads stays in
//! its file.
//!
//! A default is given only where the agent documents one for every version;
//! else the control offers the agent's own ([`Kind::Choice`]).

use serde_json::Value;
use stencil_acp::config::Scope;

/// A page of the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
	/// The open session's options.
	Session,
	/// Models and how the agent works.
	General,
	/// What it may do unasked.
	Permissions,
	/// How it speaks and what it remembers.
	Personal,
	/// Commits and worktrees.
	Git,
	/// Its MCP servers.
	Mcp,
	/// What leaves this machine.
	Privacy,
	/// The agent's own version.
	Updates,
	/// The files behind the pages.
	Files,
}

impl Page {
	/// Every page, in the order of the navigation.
	pub const ALL: [Self; 9] = [
		Self::Session,
		Self::General,
		Self::Permissions,
		Self::Personal,
		Self::Git,
		Self::Mcp,
		Self::Privacy,
		Self::Updates,
		Self::Files,
	];

	/// Its id.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Session => "session",
			Self::General => "general",
			Self::Permissions => "permissions",
			Self::Personal => "personal",
			Self::Git => "git",
			Self::Mcp => "mcp",
			Self::Privacy => "privacy",
			Self::Updates => "updates",
			Self::Files => "files",
		}
	}

	/// The page with this id.
	pub fn named(id: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|page| page.id() == id)
	}

	/// The key of its name.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Session => "settings.session",
			Self::General => "settings.page_general",
			Self::Permissions => "settings.page_permissions",
			Self::Personal => "settings.page_personal",
			Self::Git => "settings.page_git",
			Self::Mcp => "settings.page_mcp",
			Self::Privacy => "settings.page_privacy",
			Self::Updates => "settings.page_updates",
			Self::Files => "settings.files",
		}
	}

	/// Its icon in the navigation.
	pub const fn icon(self) -> &'static str {
		match self {
			Self::Session => "message",
			Self::General => "settings",
			Self::Permissions => "shield",
			Self::Personal => "user",
			Self::Git => "branch",
			Self::Mcp => "plug",
			Self::Privacy => "lock",
			Self::Updates => "download",
			Self::Files => "file",
		}
	}
}

/// The files a setting takes effect from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum From {
	Any,
	/// The user's alone.
	User,
	/// All but the user's.
	Project,
}

/// How a setting is changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// `true` or `false`, and which stands unset.
	Switch(bool),
	/// A variable that turns something off by being set.
	Off,
	/// One of several values, each with the key of its name after
	/// `settings.v_`, and the one that stands unset; without one the first
	/// choice is the agent's default, whatever it is.
	Choice(Option<&'static str>, &'static [(&'static str, &'static str)]),
	/// A whole number of days, and how many unset.
	Days(u32),
	/// Any text.
	Text,
}

/// A setting with a control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
	/// Its key in the agent's file, dotted.
	pub key:   &'static str,
	/// The key of its name after `settings.k_`.
	pub label: &'static str,
	/// Its page.
	pub page:  Page,
	/// Its control.
	pub kind:  Kind,
	from:      From,
}

impl Setting {
	const fn new(page: Page, key: &'static str, label: &'static str, kind: Kind) -> Self {
		Self { key, label, page, kind, from: From::Any }
	}

	const fn users(mut self) -> Self {
		self.from = From::User;
		self
	}

	const fn projects(mut self) -> Self {
		self.from = From::Project;
		self
	}

	/// Its key's parts.
	pub fn path(&self) -> Vec<&'static str> {
		self.key.split('.').collect()
	}

	/// Whether the agent goes by it in a file of `scope`.
	pub const fn applies(&self, scope: Scope) -> bool {
		match self.from {
			From::Any => true,
			From::User => !matches!(scope, Scope::Project | Scope::Local),
			From::Project => matches!(scope, Scope::Project | Scope::Local),
		}
	}

	/// The values to choose from in a file of `scope`.
	pub fn options(&self, scope: Scope) -> Vec<(&'static str, &'static str)> {
		let Kind::Choice(_, options) = self.kind else {
			return Vec::new();
		};
		// Claude Code takes these from the user alone.
		let held =
			self.key == "permissions.defaultMode" && matches!(scope, Scope::Project | Scope::Local);
		options
			.iter()
			.filter(|(value, _)| !(held && matches!(*value, "auto" | "bypassPermissions")))
			.copied()
			.collect()
	}

	/// The key of what to warn of where `value` takes a safeguard away.
	pub fn risk(&self, value: &str) -> Option<&'static str> {
		let Kind::Choice(_, options) = self.kind else {
			return None;
		};
		let (_, name) = options.iter().find(|(v, _)| *v == value)?;
		match *name {
			"bypass" | "always" => Some("settings.risk_unasked"),
			"full" => Some("settings.risk_unconfined"),
			_ => None,
		}
	}
}

/// Whether variable `value` counts as set ([`Kind::Off`]).
pub fn truthy(value: &Value) -> bool {
	match value {
		Value::Bool(on) => *on,
		Value::Number(n) => n.as_f64() != Some(0.0),
		Value::String(s) => !matches!(s.trim(), "" | "0" | "false" | "no" | "off"),
		_ => false,
	}
}

use Kind::{Choice, Days, Off, Switch, Text};
use Page::{General, Git, Permissions, Personal, Privacy, Updates};

const fn at(page: Page, key: &'static str, label: &'static str, kind: Kind) -> Setting {
	Setting::new(page, key, label, kind)
}

const CLAUDE: &[Setting] = &[
	at(General, "model", "model", Text),
	// The newer models take it from a project's file only.
	at(
		General,
		"effortLevel",
		"effort",
		Choice(None, &[("low", "low"), ("medium", "medium"), ("high", "high"), ("xhigh", "xhigh")]),
	)
	.projects(),
	at(General, "autoCompactEnabled", "compact", Switch(true)),
	at(General, "cleanupPeriodDays", "retention", Days(30)),
	at(
		Permissions,
		"permissions.defaultMode",
		"mode",
		Choice(None, &[
			("default", "ask"),
			("acceptEdits", "accept_edits"),
			("plan", "plan"),
			("auto", "auto"),
			("dontAsk", "deny_rest"),
			("bypassPermissions", "bypass"),
		]),
	),
	at(Permissions, "sandbox.enabled", "sandbox_on", Switch(false)),
	at(Personal, "language", "language", Text),
	at(
		Personal,
		"outputStyle",
		"style",
		Choice(Some("default"), &[
			("default", "standard"),
			("Proactive", "proactive"),
			("Explanatory", "explanatory"),
			("Learning", "learning"),
		]),
	),
	at(Personal, "autoMemoryEnabled", "memory", Switch(true)),
	at(Git, "includeGitInstructions", "git_context", Switch(true)),
	at(
		Git,
		"worktree.baseRef",
		"worktree_base",
		Choice(Some("fresh"), &[("fresh", "remote"), ("head", "head")]),
	),
	at(Updates, "env.DISABLE_AUTOUPDATER", "auto_update", Off).users(),
	at(
		Updates,
		"autoUpdatesChannel",
		"channel",
		Choice(Some("latest"), &[("latest", "latest"), ("stable", "stable")]),
	)
	.users(),
];

const CODEX: &[Setting] = &[
	at(General, "model", "model", Text),
	at(
		General,
		"model_reasoning_effort",
		"effort",
		Choice(None, &[
			("low", "low"),
			("medium", "medium"),
			("high", "high"),
			("xhigh", "xhigh"),
			("max", "max"),
			("ultra", "ultra"),
		]),
	),
	at(
		General,
		"model_reasoning_summary",
		"summary",
		Choice(None, &[
			("auto", "automatic"),
			("concise", "concise"),
			("detailed", "detailed"),
			("none", "none"),
		]),
	),
	at(
		General,
		"model_verbosity",
		"verbosity",
		Choice(None, &[("low", "low"), ("medium", "medium"), ("high", "high")]),
	),
	at(
		General,
		"web_search",
		"web_search",
		Choice(None, &[
			("disabled", "none"),
			("cached", "cached"),
			("indexed", "indexed"),
			("live", "live"),
		]),
	),
	at(General, "agents.enabled", "subagents", Switch(true)),
	at(
		Permissions,
		"approval_policy",
		"approvals",
		Choice(None, &[("on-request", "on_request"), ("never", "never")]),
	),
	at(
		Permissions,
		"approvals_reviewer",
		"reviewer",
		Choice(None, &[("user", "you"), ("auto_review", "reviewer")]),
	),
	at(
		Permissions,
		"sandbox_mode",
		"sandbox",
		Choice(None, &[
			("read-only", "read_only"),
			("workspace-write", "workspace"),
			("danger-full-access", "full"),
		]),
	),
	at(Permissions, "sandbox_workspace_write.network_access", "sandbox_network", Switch(false)),
	at(Personal, "features.memories", "memory", Switch(false)),
	at(Privacy, "feedback.enabled", "feedback", Switch(true)).users(),
	at(
		Privacy,
		"history.persistence",
		"history",
		Choice(Some("save-all"), &[("save-all", "save"), ("none", "none")]),
	)
	.users(),
	at(Updates, "check_for_update_on_startup", "auto_update", Switch(true)).users(),
];

const COPILOT: &[Setting] = &[
	at(General, "model", "model", Text),
	at(
		General,
		"effortLevel",
		"effort",
		Choice(None, &[
			("none", "none"),
			("minimal", "minimal"),
			("low", "low"),
			("medium", "medium"),
			("high", "high"),
			("xhigh", "xhigh"),
			("max", "max"),
		]),
	),
	at(
		General,
		"reasoningSummary",
		"summary",
		Choice(Some("auto"), &[
			("auto", "automatic"),
			("concise", "concise"),
			("detailed", "detailed"),
			("none", "none"),
		]),
	)
	.users(),
	at(General, "askUser", "questions", Switch(true)).users(),
	at(General, "connectors", "connectors", Switch(true)).users(),
	at(Permissions, "sandbox.enabled", "sandbox_on", Switch(false)).users(),
	at(Permissions, "sandbox.allowBypass", "sandbox_leave", Switch(true)).users(),
	at(Permissions, "sandbox.userPolicy.network.allowOutbound", "sandbox_network", Switch(true))
		.users(),
	at(Git, "includeCoAuthoredBy", "credit", Switch(true)),
	at(Git, "mergeStrategy", "merge", Choice(None, &[("rebase", "rebase"), ("merge", "merge")])),
	at(
		Git,
		"worktreeBaseRef",
		"worktree_base",
		Choice(Some("head"), &[("head", "head"), ("defaultBranch", "remote")]),
	)
	.users(),
	at(Privacy, "remoteExport", "sync", Switch(true)).users(),
	at(Updates, "autoUpdate", "auto_update", Switch(true)).users(),
	at(
		Updates,
		"autoUpdatesChannel",
		"channel",
		Choice(Some("stable"), &[("stable", "stable"), ("prerelease", "prerelease")]),
	)
	.users(),
];

const AGY: &[Setting] = &[
	at(General, "model", "model", Text),
	at(General, "useG1Credits", "credits", Switch(false)),
	at(
		Permissions,
		"agentMode",
		"mode",
		Choice(None, &[("accept-edits", "accept_edits"), ("auto", "auto"), ("plan", "plan")]),
	),
	at(
		Permissions,
		"toolPermission",
		"tools",
		Choice(Some("request-review"), &[
			("request-review", "ask"),
			("proceed-in-sandbox", "in_sandbox"),
			("always-proceed", "always"),
			("strict", "strict"),
		]),
	),
	at(
		Permissions,
		"artifactReviewPolicy",
		"plans",
		Choice(Some("asks-for-review"), &[
			("asks-for-review", "wait"),
			("agent-decides", "agent_decides"),
			("always-proceed", "go_on"),
		]),
	),
	at(Permissions, "enableTerminalSandbox", "sandbox_on", Switch(false)),
	at(Permissions, "allowNonWorkspaceAccess", "outside_on", Switch(false)),
];

const OPENCODE: &[Setting] = &[
	at(General, "model", "model", Text),
	at(General, "small_model", "small_model", Text),
	at(General, "default_agent", "agent", Text),
	at(General, "compaction.auto", "compact", Switch(true)),
	at(
		Privacy,
		"share",
		"share",
		Choice(None, &[("manual", "by_hand"), ("auto", "automatic"), ("disabled", "none")]),
	),
	at(
		Updates,
		"update",
		"auto_update",
		Choice(None, &[("auto", "automatic"), ("notify", "notify"), ("disable", "none")]),
	)
	.users(),
];

const VIBE: &[Setting] = &[
	at(General, "active_model", "model", Text),
	at(General, "enable_subagents", "subagents", Switch(true)),
	at(General, "enable_mcp", "mcp", Switch(true)),
	at(General, "enable_connectors", "connectors", Switch(true)),
	at(
		Permissions,
		"default_approval_policy",
		"mode",
		Choice(Some("accept-edits"), &[
			("ask", "ask"),
			("accept-edits", "accept_edits"),
			("smart-approve", "auto"),
			("auto-approve", "bypass"),
		]),
	),
	at(
		Permissions,
		"outside_workdir",
		"outside",
		Choice(Some("ask"), &[("ask", "ask"), ("deny", "deny")]),
	),
	at(Personal, "include_project_context", "context", Switch(true)),
	at(Git, "auto_worktree", "worktree", Switch(false)),
	at(Git, "include_commit_signature", "credit", Switch(true)),
	at(Privacy, "enable_telemetry", "telemetry", Switch(true)).users(),
	at(Updates, "enable_update_checks", "auto_update", Switch(true)).users(),
];

/// The settings of built-in agent `agent`.
pub fn settings(agent: &str) -> &'static [Setting] {
	match agent {
		"claude" => CLAUDE,
		"codex" => CODEX,
		"copilot" => COPILOT,
		"agy" => AGY,
		"opencode" => OPENCODE,
		"vibe" => VIBE,
		_ => &[],
	}
}
