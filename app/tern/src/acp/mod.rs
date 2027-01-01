//! `tern acp`: Tern's native chat with an ACP agent (Claude Code, Codex,
//! Gemini, …), drawn over TSP in the pane it runs in
//! ([`tern_acpchat`]).
//!
//! - `tern acp <id> [--resume <session> | --fork <session> | --continue |
//!   --sessions] [--model <model>] [--effort <level>] [--mode <mode>] [--prompt
//!   <text>] [--add-dir <path>]…` opens agent `id`'s chat; `tern acp --resume
//!   <id>:<session>` (or `--fork`, with `--handoff <token>` naming what the
//!   fork handed over) is how the daemon reopens one, after the flags of the
//!   agent's own it was typed with and may keep ([`Forward::resume`]); `tern
//!   acp <id> --carried <token>` goes on with a conversation that came from
//!   another machine ([`tern_acpchat::carry`]).
//! - Sessions get Settings › Agents' MCP servers for the agent
//!   ([`mcp_servers`]), Tern's own feedback one ([`crate::mcp`]) among them
//!   when it is on, and the `--add-dir` directories, which a `/fork` hands its
//!   copy, as the chat has them then, along with the message a 'Fork from here'
//!   cuts at ([`fork`]).
//! - Settings › Agents also say whether Claude shows its thinking and which
//!   agents use their own file and terminal tools ([`host_tools`]); the chat
//!   keeps its state under Tern's state directory, in `acp/`.
//! - The secrets a user names in a chat are kept in the windows' secret store
//!   ([`secrets`]), for any chat that names one.
//! - `tern acp --typed=<cli> ARGS…` is what Tern's shell wrappers run for a
//!   typed agent CLI: the chat when it can take the arguments over, else the
//!   CLI itself with them ([`typed`]).
//!
//! Errors in the arguments exit 2.

mod args;
mod diagnostics;
mod fork;
mod open;
mod opencode;
mod pane;
mod secrets;
mod typed;
mod worktree;

use std::{
	collections::BTreeMap,
	ffi::{OsStr, OsString},
	io::Write as _,
	path::{Path, PathBuf},
	process::{Command, ExitCode},
	time::Duration,
};

use stencil_acp::{
	Dirs, acp,
	catalog::{self, Agent, Custom, Inputs},
	registry,
};
use stencil_os::user::Env;
use tern_acpchat::{
	Branch, Exit, ForkHook, ForkRequest, Forward, Launch, Start, Target, carry::Waiting,
};

use self::args::Invocation;
pub(crate) use self::typed::opens_idle;
use crate::{
	daemon::{
		identity::{PANE_ENV, PANE_SOCKET_ENV},
		open::ROUTE_ENV,
	},
	exec, mcp,
	session::orchestration::ledger,
	settings::{
		Settings,
		agents::{AgentSettings, ChatFact, McpServer, McpTransport},
	},
};

/// What a chat opens with, besides its agent.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chat {
	/// Reads this target machine's defaults for a delegated launch.
	delegated:    bool,
	/// What the agent that started it asks for (`--delegated=DATA`).
	task:         Option<ledger::Start>,
	/// Which session.
	start:        Start,
	/// A model to select.
	model:        Option<String>,
	/// A reasoning effort to select.
	effort:       Option<String>,
	/// A mode to select.
	mode:         Option<String>,
	/// A first prompt to send.
	prompt:       Option<String>,
	/// Directories the session may reach besides the working directory, as
	/// given (relative ones against it).
	add_dirs:     Vec<PathBuf>,
	/// The token of what the fork this chat opens handed over
	/// (`--handoff`, with `--fork`).
	handoff:      Option<String>,
	/// The token of the conversation from another machine it goes on with
	/// (`--carried`).
	carried:      Option<String>,
	/// The directory the session runs in, as given (relative to the working
	/// directory): `codex -C DIR`.
	cwd:          Option<PathBuf>,
	/// What the agent gets as typed with its CLI, beyond what ACP sets.
	forward:      Forward,
	/// Whether each permission request is allowed once without asking:
	/// `opencode --auto`.
	auto_approve: bool,
}

impl Default for Chat {
	fn default() -> Self {
		Self {
			delegated:    false,
			task:         None,
			start:        Start::New,
			model:        None,
			effort:       None,
			mode:         None,
			prompt:       None,
			add_dirs:     Vec::new(),
			handoff:      None,
			carried:      None,
			cwd:          None,
			forward:      Forward::default(),
			auto_approve: false,
		}
	}
}

impl Chat {
	/// Settings are loaded by the target's direct ACP entry point. Explicit
	/// CLI selections win independently, regardless of argument order; then
	/// what the agent that started the chat asks for.
	fn apply_delegate_defaults(&mut self, agent: &str, settings: &AgentSettings) {
		if let Some(task) = &self.task {
			let setup = &task.setup;
			self.model = self.model.take().or_else(|| setup.model.clone());
			self.mode = self.mode.take().or_else(|| setup.mode.clone());
			self.effort = self.effort.take().or_else(|| setup.effort.clone());
		}
		if self.delegated
			&& let Some(defaults) = settings.delegate_defaults.get(agent)
		{
			self.model = self.model.take().or_else(|| defaults.model.clone());
			self.mode = self.mode.take().or_else(|| defaults.mode.clone());
			self.effort = self.effort.take().or_else(|| defaults.effort.clone());
		}
	}
}

/// Runs `tern acp …` (the process's arguments).
pub fn main() -> ExitCode {
	let raw: Vec<OsString> = std::env::args_os().skip(2).collect();
	let Some(args) = raw
		.iter()
		.map(|arg| arg.to_str().map(str::to_owned))
		.collect::<Option<Vec<_>>>()
	else {
		// A typed CLI gets its arguments as they are, UTF-8 or not.
		if let Some(cli) = raw
			.first()
			.and_then(|arg| arg.to_str())
			.and_then(|arg| arg.strip_prefix("--typed="))
			.filter(|cli| !cli.is_empty())
		{
			return passthrough(cli, &raw[1..]);
		}
		stencil_trace::errln!("{}", stencil_i18n::tr!("cli.acp_mod.arguments_must_be_utf8"));
		return ExitCode::from(2);
	};
	match args::parse(args) {
		Ok(Invocation::Typed { cli, args }) => typed::run(&cli, &args),
		Ok(Invocation::Direct { agent, chat }) => direct(&agent, chat),
		Err(error) => {
			stencil_trace::errln!(
				"{}",
				stencil_i18n::tr!("cli.acp_mod.tern_acp", error = stencil_i18n::Arg::display(&error),)
			);
			ExitCode::from(2)
		},
	}
}

/// Where this user's agents are: adapters in `agents/` under Tern's state
/// directory ([`crate::daemon::state_dir`]), the registry in `acp/` under its
/// cache directory. `None` without a home directory.
pub(crate) fn dirs() -> Option<Dirs> {
	Some(Dirs {
		agents: crate::daemon::state_dir()?.join("agents"),
		cache:  Env::current().cache_dir("Tern")?.join("acp"),
	})
}

/// `tern acp <id> …`: agent `id`'s chat.
fn direct(id: &str, chat: Chat) -> ExitCode {
	let Some(dirs) = dirs() else {
		stencil_trace::errln!("{}", stencil_i18n::tr!("cli.acp_mod.no_home_directory"));
		return ExitCode::FAILURE;
	};
	if id == "omp"
		&& let Some(task) = &chat.task
	{
		return omp(task);
	}
	let path = std::env::var_os("PATH").unwrap_or_default();
	let settings = Settings::load();
	let agents = detect(&settings, &dirs, &path);
	let Some(agent) = agents.iter().find(|agent| agent.id == id).cloned() else {
		if let Some(token) = &chat.carried {
			stencil_trace::errln!(
				"{}",
				stencil_i18n::tr!("cli.acp_mod.carried_no_agent", id = id, token = token.as_str())
			);
			return ExitCode::from(2);
		}
		stencil_trace::errln!(
			"{}",
			stencil_i18n::tr!(
				"cli.acp_mod.tern_acp_no_agent_named_settings_agents",
				id = stencil_i18n::Arg::display(&id),
			)
		);
		return ExitCode::from(2);
	};
	let (name, cli) = (agent.name.clone(), agent.cli.clone());
	match run_chat(agent, agents, chat, dirs, path, &settings.agents) {
		Exit::Quit(code) => exit_code(code),
		Exit::Switch(target) => switch(target),
		Exit::NoTsp => {
			stencil_trace::errln!(
				"{}",
				stencil_i18n::tr!(
					"cli.acp_mod.tern_acp_s_chat_needs_a_tern",
					name = stencil_i18n::Arg::display(&name),
				)
			);
			ExitCode::FAILURE
		},
		Exit::Passthrough => {
			if let Some(cli) = cli {
				return passthrough(&cli, &[] as &[&str]);
			}
			stencil_trace::errln!(
				"{}",
				stencil_i18n::tr!(
					"cli.acp_mod.tern_acp_has_no_interface_of_its",
					name = stencil_i18n::Arg::display(&name),
				)
			);
			ExitCode::FAILURE
		},
	}
}

/// omp as another agent started it: in its checkout, on the model and
/// thinking level it asks for, or in the session it had. omp draws its own
/// chat.
fn omp(task: &ledger::Start) -> ExitCode {
	let place = std::env::current_dir()
		.map_err(|error| error.to_string())
		.and_then(|cwd| checkout(task, cwd))
		.and_then(|cwd| std::env::set_current_dir(cwd).map_err(|error| error.to_string()));
	if let Err(error) = place {
		stencil_trace::errln!("{error}");
		return ExitCode::FAILURE;
	}
	let mut args = vec!["--append-system-prompt", crate::omp::SYSTEM_NOTE];
	for (flag, value) in [("--model", &task.setup.model), ("--thinking", &task.setup.effort)] {
		if let Some(value) = value {
			args.extend([flag, value]);
		}
	}
	if let Some(file) = &task.resume {
		args.extend(["--resume", file]);
	}
	passthrough("omp", &args)
}

/// Where the chat of `task` works instead of `cwd`: the worktree it asks for,
/// made now.
fn checkout(task: &ledger::Start, cwd: PathBuf) -> Result<PathBuf, String> {
	let Some(tree) = &task.setup.worktree else {
		return Ok(cwd);
	};
	let dir = worktree::open(&cwd, tree, &task.chat)?;
	announce(&dir);
	Ok(dir)
}

/// Every agent `tern acp AGENT` takes for this user ([`detect`] under their
/// settings); none without a home directory. `tern __complete` offers them.
pub(crate) fn agents() -> Vec<Agent> {
	let Some(dirs) = dirs() else {
		return Vec::new();
	};
	let path = std::env::var_os("PATH").unwrap_or_default();
	detect(&Settings::load(), &dirs, &path)
}

/// Every agent Tern knows under `settings`: built-ins (their adapter
/// versions from the cached registry, never fetched here) and the user's
/// own.
fn detect(settings: &Settings, dirs: &Dirs, path: &OsStr) -> Vec<Agent> {
	let registry = registry::load(dirs).map(|(registry, _)| registry);
	let custom: Vec<Custom> = settings.agents.custom.iter().map(Into::into).collect();
	catalog::detect(&Inputs { path, dirs, registry: registry.as_ref(), custom: &custom })
}

/// The MCP servers `settings` give agent `id`, `${VAR}`s read from the
/// process's environment, as ACP sends them, with Tern's own when it is on
/// ([`feedback_server`]).
fn mcp_servers(settings: &AgentSettings, id: &str) -> Vec<acp::McpServer> {
	let var = |key: &str| std::env::var(key).ok();
	let mut servers = expanded_mcp_servers(settings, id, &var);
	pane::lend_servers(&mut servers, &pane::vars(&var));
	if let Some(exe) = crate::exe() {
		servers.extend(feedback_server(settings, id, exe, &var).map(to_acp));
	}
	servers
}

/// Tern's feedback server ([`mcp`], run by `exe`) when `settings` hand it
/// to agents, unless a server of the user's for agent `id` has its name.
/// Agents may start servers without the chat's environment, so it takes
/// what leads to the pane's window along.
fn feedback_server(
	settings: &AgentSettings,
	id: &str,
	exe: &str,
	var: &dyn Fn(&str) -> Option<String>,
) -> Option<McpServer> {
	if !settings.drafts_feedback() || settings.mcp_for(id).any(|s| s.name.trim() == mcp::SERVER) {
		return None;
	}
	Some(McpServer {
		name:      mcp::SERVER.to_owned(),
		enabled:   true,
		agents:    Vec::new(),
		transport: McpTransport::Stdio {
			command: exe.to_owned(),
			args:    vec![String::from("mcp")],
			env:     ROUTE_ENV
				.into_iter()
				.filter_map(|key| Some((key.to_owned(), var(key)?)))
				.collect(),
		},
	})
}

/// [`mcp_servers`] with `${VAR}`s read by `var`; one that expansion leaves
/// unusable (an empty or non-http(s) URL, a blank command) is skipped with a
/// warning naming it.
fn expanded_mcp_servers(
	settings: &AgentSettings,
	id: &str,
	var: &dyn Fn(&str) -> Option<String>,
) -> Vec<acp::McpServer> {
	settings
		.mcp_for(id)
		.filter_map(|server| {
			let server = server.expand(var);
			if let Some(reason) = server.launch_problem() {
				tracing::warn!(server = %server.name, reason, "skipping MCP server");
				return None;
			}
			Some(to_acp(server))
		})
		.collect()
}

/// `server` as ACP's `McpServer`: environment variables and headers as
/// name/value lists.
fn to_acp(server: McpServer) -> acp::McpServer {
	let headers = |headers: BTreeMap<String, String>| -> Vec<acp::HttpHeader> {
		headers
			.into_iter()
			.map(|(name, value)| acp::HttpHeader::new(name, value))
			.collect()
	};
	match server.transport {
		McpTransport::Stdio { command, args, env } => acp::McpServer::Stdio(
			acp::McpServerStdio::new(server.name, command)
				.args(args)
				.env(
					env.into_iter()
						.map(|(name, value)| acp::EnvVariable::new(name, value))
						.collect(),
				),
		),
		McpTransport::Http { url, headers: list } => {
			acp::McpServer::Http(acp::McpServerHttp::new(server.name, url).headers(headers(list)))
		},
		McpTransport::Sse { url, headers: list } => {
			acp::McpServer::Sse(acp::McpServerSse::new(server.name, url).headers(headers(list)))
		},
	}
}

/// Runs `agent`'s chat in this pane until it ends; `agents` is the catalog
/// it was found in, `settings` hold its MCP servers.
fn run_chat(
	agent: Agent,
	agents: Vec<Agent>,
	mut chat: Chat,
	dirs: Dirs,
	path: OsString,
	settings: &AgentSettings,
) -> Exit {
	chat.apply_delegate_defaults(&agent.id, settings);
	let cwd = match std::env::current_dir() {
		Ok(cwd) => cwd,
		Err(error) => {
			stencil_trace::errln!(
				"{}",
				stencil_i18n::tr!(
					"cli.acp_mod.tern_acp_no_working_directory",
					error = stencil_i18n::Arg::display(&error),
				)
			);
			return Exit::Quit(1);
		},
	};
	// A directory that isn't one is the CLI's to report.
	let cwd = match chat.cwd {
		Some(dir) => match folder(&cwd.join(dir)) {
			Some(dir) => {
				announce(&dir);
				dir
			},
			None => return Exit::Passthrough,
		},
		None => cwd,
	};
	let (options, unattended) = chat.task.as_ref().map_or_default(|task| {
		let options = &task.setup.options;
		(options.clone().into_iter().collect(), !task.users)
	});
	let cwd = match &chat.task {
		Some(task) => match checkout(task, cwd) {
			Ok(cwd) => cwd,
			Err(error) => {
				stencil_trace::errln!("{error}");
				return Exit::Quit(1);
			},
		},
		None => cwd,
	};
	let in_pane = [PANE_ENV, PANE_SOCKET_ENV]
		.iter()
		.all(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()));
	let mut add_dirs: Vec<PathBuf> = chat.add_dirs.iter().map(|dir| cwd.join(dir)).collect();
	let mut start = chat.start;
	if start == Start::Continue
		&& agent.id == opencode::ID
		&& agent.source == catalog::Source::BuiltIn
		&& let Some(found) = opencode::newest(&agent, &cwd)
	{
		start = found;
	}
	let mut branch = Branch::default();
	// A fork gets the folders of the chat it forked, cut where it said.
	if matches!(start, Start::Fork(_))
		&& let Some(token) = &chat.handoff
	{
		// Opening the fork whole, or without its folders, would be a
		// different fork than the one asked for.
		let Some(handoff) = fork::take(&dirs.cache, token) else {
			stencil_trace::errln!("{}", stencil_i18n::tr!("cli.acp_mod.handoff_gone"));
			return Exit::Quit(1);
		};
		branch = handoff.branch;
		for dir in handoff.dirs {
			if !add_dirs.contains(&dir) {
				add_dirs.push(dir);
			}
		}
	}
	let fork: Option<ForkHook> = in_pane.then(|| {
		let cache = dirs.cache.clone();
		Box::new(move |request: ForkRequest<'_>| fork::fork_pane(&cache, request)) as _
	});
	let mcp_servers = mcp_servers(settings, &agent.id);
	// Codex may keep the pane's variables from the commands it runs.
	if agent.id == "codex" && agent.source == catalog::Source::BuiltIn {
		pane::lend_codex(&mut chat.forward, &cwd);
	}
	// An agent that never calls the host's file and terminal tools (Pi) gets
	// none advertised, whatever the setting says.
	let host_tools = agent.host_tools && host_tools(settings, &agent.id);
	// The chat creates it when it first writes there.
	let state_dir = state_dir().unwrap_or_else(|| dirs.cache.join("state"));
	tern_acpchat::carry::sweep(&state_dir, std::time::SystemTime::now());
	let carried = match (&chat.carried, &start) {
		(Some(token), _) => match Waiting::named(&state_dir, token) {
			Ok(waiting) => {
				if let Some(session) = &waiting.carried.session {
					start = Start::Resume(session.clone());
				}
				Some(waiting)
			},
			Err(error) => {
				tracing::warn!(%error, "no carried conversation");
				stencil_trace::errln!("{}", stencil_i18n::tr!("cli.acp_mod.carried_gone"));
				return Exit::Quit(1);
			},
		},
		(None, Start::Resume(session)) => Waiting::of(&state_dir, &agent.id, session),
		(None, _) => None,
	};
	if let Some(Waiting { carried, .. }) = &carried {
		chat.model = chat.model.or_else(|| carried.model.clone());
		chat.effort = chat.effort.or_else(|| carried.effort.clone());
		chat.mode = chat.mode.or_else(|| carried.mode.clone());
	}
	tracing::info!(
		agent = %agent.id,
		start = ?start,
		mcp_servers = mcp_servers.len(),
		host_tools,
		"acp chat starting"
	);
	let git = Settings::saved_git();
	tern_acpchat::run(Launch {
		agent,
		agents: agents.into_iter().filter(|agent| agent.available).collect(),
		omp: stencil_os::path::which("omp", &path, None).is_some(),
		cwd,
		start,
		branch,
		model: chat.model,
		effort: chat.effort,
		mode: chat.mode,
		unattended,
		options,
		prompt: chat.prompt,
		dirs,
		path,
		fork,
		open_sessions: in_pane.then(|| std::sync::Arc::new(open::sessions) as _),
		git: git.git_config(),
		git_prompts: git.ai().prompts,
		git_pull: git.pull_mode,
		open_git: in_pane.then(|| std::sync::Arc::new(open::git) as _),
		open_file: (in_pane
			|| std::env::var_os(crate::daemon::open::WINDOW_SOCKET_ENV)
				.is_some_and(|socket| !socket.is_empty()))
		.then(|| std::sync::Arc::new(open::file) as _),
		tern_version: crate::VERSION.to_owned(),
		exe: crate::exe().map(str::to_owned),
		mcp_servers,
		add_dirs,
		show_thinking: settings.show_claude_thinking,
		whats_new: settings.whats_new,
		// Not a headless run's: it would change the machine it runs on.
		auto_update: settings.update_agents && in_pane,
		prefs: prefs(settings),
		follow_prefs: Some(Box::new(follow_prefs)),
		host_tools,
		state_dir,
		forward: chat.forward,
		auto_approve: chat.auto_approve,
		carried,
		secrets: Some(std::sync::Arc::new(secrets::Keychain::open())),
		draws: settings.rich_replies,
		titles: settings.name_chats,
		diagnostics: settings.edit_diagnostics.then(diagnostics::hook).flatten(),
	})
}

/// Where the chats keep their state; `None` without a state directory.
pub(crate) fn state_dir() -> Option<PathBuf> {
	Some(crate::daemon::state_dir()?.join("acp"))
}

/// What `settings` say of how the chat looks and edits.
fn prefs(settings: &AgentSettings) -> tern_acpchat::Prefs {
	use tern_acpchat::BarFact;
	tern_acpchat::Prefs {
		bar:        settings
			.chat_bar
			.iter()
			.map(|fact| match fact {
				ChatFact::Account => BarFact::Account,
				ChatFact::Limits => BarFact::Limits,
				ChatFact::Time => BarFact::Time,
				ChatFact::Tokens => BarFact::Tokens,
				ChatFact::Cache => BarFact::Cache,
				ChatFact::Rate => BarFact::Rate,
				ChatFact::Cost => BarFact::Cost,
			})
			.collect(),
		vim:        settings.chat_vim,
		fold_tools: settings.chat_fold_tools,
	}
}

/// Hands `sink` the chat's preferences each time the settings file changes,
/// until the watch is dropped.
fn follow_prefs(mut sink: tern_acpchat::PrefsSink) -> Option<stencil_os::watch::FileWatch> {
	let file = crate::settings::file()?;
	let watch = stencil_os::watch::files(Duration::from_millis(200), move |_| {
		sink(prefs(&Settings::saved_agents()));
	})
	.ok()?;
	watch.add(&file);
	Some(watch)
}

/// The directory `path` names, its `..` and links resolved as entering it
/// would: agents keep their sessions under that path. `None` for no directory.
fn folder(path: &Path) -> Option<PathBuf> {
	// `canonicalize` gives Windows' verbatim form, which not every CLI takes.
	let real = if cfg!(windows) {
		std::path::absolute(path)
	} else {
		path.canonicalize()
	};
	real.ok().filter(|dir| dir.is_dir())
}

/// Tells Tern (OSC 7) that the pane works in `dir`, not in its shell's
/// folder: the chat shows it, and the daemon reopens the chat there. The
/// shell reports its own again at its next prompt.
fn announce(dir: &Path) {
	let Some(url) = stencil_os::path::file_url(dir) else {
		return;
	};
	let mut stdout = std::io::stdout().lock();
	if let Err(error) = write!(stdout, "\x1b]7;{url}\x07").and_then(|()| stdout.flush()) {
		tracing::warn!(%error, "cannot report the chat's folder");
	}
}

/// Whether Tern serves agent `id`'s file and terminal tools: unless
/// `settings` let it use its own.
fn host_tools(settings: &AgentSettings, id: &str) -> bool {
	!settings.own_tools.iter().any(|own| own == id)
}

/// The process's exit code for a chat's `code`.
fn exit_code(code: i32) -> ExitCode {
	u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from)
}

/// Becomes `target`: another agent's chat or omp, in this pane.
fn switch(target: Target) -> ExitCode {
	match target {
		Target::Agent(id) => match std::env::current_exe() {
			Ok(exe) => exec::replace(Command::new(exe).arg("acp").arg(&id), "tern"),
			Err(error) => {
				stencil_trace::errln!(
					"{}",
					stencil_i18n::tr!(
						"cli.acp_mod.tern_acp_cannot_find_tern_itself",
						error = stencil_i18n::Arg::display(&error),
					)
				);
				ExitCode::FAILURE
			},
		},
		// The pane's own `PATH` and environment, as typing `omp` would.
		Target::Omp => passthrough("omp", &["--append-system-prompt", crate::omp::SYSTEM_NOTE]),
	}
}

/// Runs the real `cli` with `args` in place of this process: what typing it
/// would have run without Tern's wrapper.
fn passthrough(cli: &str, args: &[impl AsRef<OsStr>]) -> ExitCode {
	match exec::command(cli) {
		Ok(mut command) => exec::replace(command.args(args), cli),
		Err(code) => code,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tern_serves_tools_unless_the_agent_uses_its_own() {
		let settings = AgentSettings { own_tools: vec!["codex".into()], ..AgentSettings::default() };
		assert!(!host_tools(&settings, "codex"));
		assert!(host_tools(&settings, "claude"));
		assert!(host_tools(&AgentSettings::default(), "codex"));
	}

	#[test]
	fn placeholder_urls_are_checked_once_expanded() {
		let web = |name: &str, url: &str| McpServer {
			name:      name.into(),
			enabled:   true,
			agents:    Vec::new(),
			transport: McpTransport::Http { url: url.into(), headers: BTreeMap::new() },
		};
		let settings = AgentSettings {
			mcp: vec![
				web("set", "${SET_URL}"),
				web("unset", "${UNSET_URL}"),
				web("bare", "$BARE_HOST"),
				web("plain", "https://mcp.example.com"),
			],
			..AgentSettings::default()
		};
		let var = |key: &str| match key {
			"SET_URL" => Some(String::from("https://set.example.com/mcp")),
			"BARE_HOST" => Some(String::from("bare.example.com")),
			_ => None,
		};
		let urls: Vec<serde_json::Value> = expanded_mcp_servers(&settings, "claude", &var)
			.into_iter()
			.map(|server| serde_json::to_value(server).unwrap()["url"].clone())
			.collect();
		assert_eq!(urls, ["https://set.example.com/mcp", "https://mcp.example.com"]);
	}

	#[test]
	fn the_feedback_server_waits_to_be_turned_on_and_finds_its_window() {
		let var = |key: &str| (key == PANE_ENV).then(|| String::from("7"));
		let server = |settings: &AgentSettings| feedback_server(settings, "codex", "/bin/tern", &var);
		assert_eq!(server(&AgentSettings::default()), None);

		let mut on = AgentSettings { feedback_mcp: Some(true), ..AgentSettings::default() };
		let tern = server(&on).expect("on");
		assert_eq!(tern.transport, McpTransport::Stdio {
			command: "/bin/tern".into(),
			args:    vec!["mcp".into()],
			env:     BTreeMap::from([(PANE_ENV.into(), "7".into())]),
		});

		// Two servers of one name: the user's own stays, for its agents.
		on.mcp = vec![McpServer { agents: vec!["codex".into()], ..tern }];
		assert_eq!(server(&on), None);
		assert!(feedback_server(&on, "claude", "/bin/tern", &var).is_some());
	}

	#[test]
	fn mcp_servers_become_acp_name_value_lists() {
		let stdio = McpServer {
			name:      "fs".into(),
			enabled:   true,
			agents:    Vec::new(),
			transport: McpTransport::Stdio {
				command: "/usr/bin/fs".into(),
				args:    vec!["--root".into(), "/srv".into()],
				env:     BTreeMap::from([("KEY".into(), "v".into())]),
			},
		};
		assert_eq!(
			serde_json::to_value(to_acp(stdio)).unwrap(),
			serde_json::json!({
				"name": "fs",
				"command": "/usr/bin/fs",
				"args": ["--root", "/srv"],
				"env": [{"name": "KEY", "value": "v"}],
			})
		);
		let http = McpServer {
			name:      "linear".into(),
			enabled:   true,
			agents:    Vec::new(),
			transport: McpTransport::Sse {
				url:     "https://mcp.linear.app/sse".into(),
				headers: BTreeMap::from([("Authorization".into(), "Bearer t".into())]),
			},
		};
		assert_eq!(
			serde_json::to_value(to_acp(http)).unwrap(),
			serde_json::json!({
				"type": "sse",
				"name": "linear",
				"url": "https://mcp.linear.app/sse",
				"headers": [{"name": "Authorization", "value": "Bearer t"}],
			})
		);
	}
}
