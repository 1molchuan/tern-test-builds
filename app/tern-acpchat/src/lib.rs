//! Tern's native chat for ACP agents.

use std::{ffi::OsString, path::PathBuf};

use serde::{Deserialize, Serialize};
use stencil_acp::{Dirs, acp, catalog::Agent};

mod activity;
mod agy;
mod app;
pub mod carry;
mod clips;
mod composer;
mod config;
pub mod delegate_options;
pub mod diagnostics;
mod export;
mod files;
mod history;
mod i18n;
mod ledger;
mod model;
mod msg;
mod offer;
mod osc;
mod overlay;
/// The overlays the app opens.
mod overlays {
	pub mod ask;
	pub mod auth;
	pub mod completion;
	pub mod context;
	pub mod copy;
	pub mod delete;
	pub mod dirs;
	pub mod help;
	pub mod info;
	pub mod jobs;
	pub mod link;
	pub mod panel;
	pub mod permission;
	pub mod picker;
	pub mod plan;
	pub mod plan_review;
	pub mod rename;
	pub mod roster;
	pub mod secret;
	pub mod settings;
	pub mod tape;
	pub mod traffic;
	pub mod usage;
}
mod paste;
mod picks;
mod preview;
mod prompt;
pub mod quota;
mod recents;
mod reference;
mod report;
mod search;
pub mod secrets;
mod sessions;
mod store;
mod transcript;
mod view;
mod vim;

pub use app::run;
pub use offer::{Offer, offer};
pub use transcript::{Fork, ForkPoint};

/// Where a branch of a chat starts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BranchFrom {
	/// A copy of the whole session.
	#[default]
	Whole,
	/// A copy of the session cut here.
	Cut(Fork),
	/// A new session told what was said before, for an agent that can't cut
	/// a copy there.
	Said(Vec<carry::Said>),
}

/// A prompt waiting in a branch's composer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
	/// Its text.
	pub text:   String,
	/// Its images: MIME type and base64 data.
	#[serde(default)]
	pub images: Vec<(String, String)>,
	/// Its audio, video and PDF files.
	#[serde(default)]
	pub media:  Vec<PathBuf>,
	/// The long pastes in its text, which fold again.
	#[serde(default)]
	pub pastes: Vec<String>,
}

/// What a chat opened by a fork starts with, handed over by the chat it
/// branches off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
	/// Where it starts.
	#[serde(default)]
	pub from:  BranchFrom,
	/// The prompt in its composer.
	#[serde(default)]
	pub draft: Option<Draft>,
}

/// What a fork asks the pane to open.
pub struct ForkRequest<'a> {
	/// The open session's id (the one announced in `tern_acp_session`).
	pub session:  &'a str,
	/// The chat's additional directories as they are now (loading a session
	/// can change them), which the copy gets too.
	pub add_dirs: &'a [PathBuf],
	/// What the copy starts with ([`Launch::branch`]).
	pub branch:   Branch,
}

/// Splits the pane into a copy of a chat, as `request` says; an error says
/// why it couldn't (the folders couldn't be handed over, the daemon
/// refused), and no pane opens.
pub type ForkHook = Box<dyn Fn(ForkRequest<'_>) -> Result<(), String>>;

/// A session open in a Tern pane.
pub struct OpenSession {
	/// Its agent's id.
	pub agent:   String,
	/// Its id.
	pub session: String,
	/// Its chat works on a turn, or waits for an answer in one.
	pub working: bool,
	/// It is the asking chat's own pane.
	pub here:    bool,
}

/// Finds the sessions open in Tern's panes; `None` when it can't tell.
/// Blocks: called on a thread.
pub type OpenHook = std::sync::Arc<dyn Fn() -> Option<Vec<OpenSession>> + Send + Sync>;

/// Opens a path in the window showing the chat's pane. Blocks on a worker
/// thread and returns the reason if the window couldn't open it.
pub type PathHook = std::sync::Arc<dyn Fn(&std::path::Path) -> Result<(), String> + Send + Sync>;

/// Everything [`run`] needs to open one agent's chat.
pub struct Launch {
	/// The agent to chat with.
	pub agent:         Agent,
	/// The available agents, for the switcher.
	pub agents:        Vec<Agent>,
	/// Whether omp was found: the switcher offers it.
	pub omp:           bool,
	/// The session's working directory.
	pub cwd:           PathBuf,
	/// Which session to open.
	pub start:         Start,
	/// What a [`Start::Fork`] starts with.
	pub branch:        Branch,
	/// A model to select once the session exists.
	pub model:         Option<String>,
	/// A reasoning effort (thought level) to select once the session exists.
	pub effort:        Option<String>,
	/// A mode to select once the session exists.
	pub mode:          Option<String>,
	/// Another agent started the chat and its user may not be looking: without
	/// a [`Self::mode`] it gets the one that asks least short of everything
	/// ([`delegate_options::unattended`]).
	pub unattended:    bool,
	/// Other options to set once the session exists, by id.
	pub options:       Vec<(String, String)>,
	/// A first prompt to send.
	pub prompt:        Option<String>,
	/// Where agents are installed and cached.
	pub dirs:          Dirs,
	/// The `PATH` agents and their runners are found on.
	pub path:          OsString,
	/// Splits the pane into a copy of this chat (`/fork`); `None` outside a
	/// daemon pane.
	pub fork:          Option<ForkHook>,
	/// Finds the sessions open in Tern's panes; `None` outside a daemon pane.
	pub open_sessions: Option<OpenHook>,
	/// How git runs for the Git page (`/git`): the user's executable,
	/// identity and signing.
	pub git:           stencil_git::GitConfig,
	/// What the user adds to what an agent is told when it writes a commit
	/// message (Settings › Git).
	pub git_prompts:   stencil_git::ai::AiPrompts,
	/// How the Git page's Pull takes the upstream in (Settings › Git).
	pub git_pull:      stencil_git::model::PullMode,
	/// Opens a repository in Tern's Git block (from the Git page); `None`
	/// outside a daemon pane.
	pub open_git:      Option<PathHook>,
	/// Opens an agent configuration file in Tern's editor (`/settings`).
	pub open_file:     Option<PathHook>,
	/// Tern's version, for `clientInfo`.
	pub tern_version:  String,
	/// The program that runs this Tern from a console (`tern::exe`: on
	/// Windows the `tern.com` launcher, which shells wait for and hand their
	/// console), named by the chat's resume reports (OSC 7577); `None`:
	/// `tern` on the `PATH`.
	pub exe:           Option<String>,
	/// The MCP servers every session gets (`mcpServers`), already filtered
	/// to this agent and `${VAR}`-expanded; HTTP and SSE ones go only to an
	/// agent whose `mcpCapabilities` takes them.
	pub mcp_servers:   Vec<acp::McpServer>,
	/// Absolute directories sessions may reach besides `cwd`
	/// (`additionalDirectories`), sent when the agent advertises
	/// `sessionCapabilities.additionalDirectories`.
	pub add_dirs:      Vec<PathBuf>,
	/// Whether Claude's sessions ask it to show its (summarized) thinking.
	pub show_thinking: bool,
	/// Whether a new chat shows the agent's release notes once after it was
	/// updated (`/changelog` shows them either way).
	pub whats_new:     bool,
	/// Whether a new chat has the agent update itself once a day, where the
	/// user left the agent's own updates on (`/settings` updates it either
	/// way).
	pub auto_update:   bool,
	/// Whether Tern serves the agent's file reads, writes and terminals
	/// (`clientCapabilities.fs` and `terminal`); off, the agent uses its own.
	pub host_tools:    bool,
	/// Where the chat keeps its own state (prompt history, session index,
	/// exported logs, the agents' last seen versions, the models last picked);
	/// created when first written.
	pub state_dir:     PathBuf,
	/// What the agent gets beyond what ACP sets, as typed with its CLI.
	pub forward:       Forward,
	/// Whether each permission request is allowed once without asking
	/// (`opencode --auto`). Plans and questions still ask.
	pub auto_approve:  bool,
	/// The conversation that came here from another machine, which the chat
	/// goes on with.
	pub carried:       Option<carry::Waiting>,
	/// Where the secrets the user names in a chat are kept beyond it (the
	/// system's keychain); `None`: a secret lasts as long as its chat.
	pub secrets:       Option<std::sync::Arc<dyn secrets::Vault>>,
	/// Whether the model is told, with a session's first prompt, what the
	/// chat draws of its replies (Markdown, LaTeX math): Tern's does, and an
	/// agent written for a terminal says otherwise.
	pub draws:         bool,
	/// Whether the chat asks the agent to name its session where it has no
	/// name of its own, and again as the conversation moves on.
	pub titles:        bool,
	/// How the chat looks and edits.
	pub prefs:         Prefs,
	/// Follows the user's changes to [`Self::prefs`].
	pub follow_prefs:  Option<PrefsHook>,
	/// Follows what a language server finds wrong with the files the agent
	/// edits; `None`: the edits' cards say nothing about it.
	pub diagnostics:   Option<diagnostics::DiagnosticsHook>,
}

/// The user's choices for every agent's chat (Settings › Agents).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
	/// The facts the composer's status bar shows, in order.
	pub bar:        Vec<BarFact>,
	/// The composer edits as Vim does.
	pub vim:        bool,
	/// Tool calls show their first lines until opened.
	pub fold_tools: bool,
}

impl Default for Prefs {
	fn default() -> Self {
		Self { bar: BarFact::ALL.to_vec(), vim: false, fold_tools: true }
	}
}

/// A fact in the composer's status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarFact {
	/// Who the agent is signed in as.
	Account,
	/// The plan's usage limits.
	Limits,
	/// How long the agent worked this session.
	Time,
	/// The session's tokens.
	Tokens,
	/// How much of the prompts came from the cache.
	Cache,
	/// How fast the last answer came.
	Rate,
	/// What the session cost.
	Cost,
}

impl BarFact {
	/// Every fact, in the order they show by default.
	pub const ALL: [Self; 7] =
		[Self::Account, Self::Limits, Self::Tokens, Self::Cache, Self::Time, Self::Rate, Self::Cost];
}

/// Starts following the preferences: each change goes to the sink, from any
/// thread, until the returned watch is dropped. `None` when they can't be
/// followed.
pub type PrefsHook = Box<dyn FnOnce(PrefsSink) -> Option<stencil_os::watch::FileWatch>>;
/// Takes changed preferences.
pub type PrefsSink = Box<dyn FnMut(Prefs) + Send>;

/// What a chat hands its agent as the agent's CLI was typed with it, for
/// what ACP has no request for: Antigravity's and Copilot's permission
/// flags, Claude Code's CLI flags, Codex's config overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Forward {
	/// Arguments after the agent's own (`agy acp --sandbox`).
	pub args:   Vec<String>,
	/// Those of `args` the chat's resume report (OSC 7577) keeps for when
	/// Tern reopens it. The daemon saves them, so none holds a credential.
	pub resume: Vec<String>,
	/// Environment on top of the process's (Codex's `CODEX_CONFIG`).
	pub env:    Vec<(String, String)>,
	/// `_meta` every session request carries, merged with the chat's own
	/// (Claude Code's `claudeCode.options.extraArgs` and `systemPrompt`).
	pub meta:   acp::Meta,
}

/// Which session a chat opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
	/// A new one.
	New,
	/// This one, by id.
	Resume(String),
	/// A copy of this one, by id.
	Fork(String),
	/// The newest one in the working directory.
	Continue,
	/// One the user picks from a list, searching for this text when given
	/// (a session's name).
	Pick(Option<String>),
}

/// How a chat ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
	/// The user quit; the process exits with this code.
	Quit(i32),
	/// The terminal doesn't speak TSP.
	NoTsp,
	/// The user asked for the agent's own interface.
	Passthrough,
	/// The user switched to another agent.
	Switch(Target),
}

/// What a switch opens instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
	/// An ACP agent, by id.
	Agent(String),
	/// omp, through its own native path.
	Omp,
}
