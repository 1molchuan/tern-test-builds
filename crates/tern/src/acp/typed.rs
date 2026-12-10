//! `tern acp --typed=<cli> ARGS…`: a typed agent CLI opens Tern's chat when
//! the chat can do what its arguments ask, else runs as typed.
//!
//! The CLI runs as typed (passthrough) when Settings › Agents keeps its own
//! interface, when it is no built-in agent's, when the terminal can't carry
//! TSP ([`no_tsp`]), when its arguments ask for something the chat doesn't do
//! ([`grammar`]: `claude -p`, `codex exec`, subcommands, unknown flags), when
//! the agent can't start here, and when the chat says so.
//!
//! The question Settings › Agents › ACP chats asks is answered here too: the
//! first agent CLI typed in a pane asks once, in an alert over the pane
//! ([`stencil_acpchat::offer`]), and saves the answer, so it is asked once
//! per machine, not once per shell.

use std::{ffi::OsString, iter::Peekable, path::PathBuf, process::ExitCode, slice::Iter};

use stencil_acp::{
	Dirs,
	catalog::{BUILTINS, Launch},
};
use stencil_acpchat::{Exit, Offer, Start};

use super::Chat;
use crate::settings::Settings;

/// Claude Code's subcommands: a first positional naming one isn't a prompt.
const CLAUDE_COMMANDS: &[&str] = &[
	"agents",
	"attach",
	"auth",
	"auto-mode",
	"config",
	"doctor",
	"gateway",
	"import",
	"install",
	"kill",
	"login",
	"logout",
	"logs",
	"mcp",
	"migrate-installer",
	"plugin",
	"plugins",
	"purge",
	"respawn",
	"rm",
	"setup-token",
	"stop",
	"ultrareview",
	"update",
	"upgrade",
];

/// Codex's subcommands besides `resume` and `fork`: a first positional
/// naming one isn't a prompt.
const CODEX_COMMANDS: &[&str] = &[
	"agents",
	"exec",
	"e",
	"review",
	"login",
	"logout",
	"mcp",
	"mcp-server",
	"plugin",
	"app-server",
	"remote-control",
	"app",
	"completion",
	"update",
	"doctor",
	"sandbox",
	"debug",
	"apply",
	"a",
	"queue",
	"archive",
	"delete",
	"unarchive",
	"migrate-rollouts",
	"migrate-nfs-db",
	"cloud",
	"exec-server",
	"features",
	"help",
	"proto",
];

/// Copilot's permission and sandbox switches, which its ACP server takes
/// itself.
const COPILOT_SERVER_FLAGS: &[&str] = &[
	"--yolo",
	"--allow-all",
	"--allow-all-tools",
	"--allow-all-paths",
	"--allow-all-urls",
	"--sandbox",
	"--no-sandbox",
];

/// Copilot's tool and URL lists, which its ACP server takes itself; each
/// takes the arguments up to the next option.
const COPILOT_SERVER_LISTS: &[&str] = &[
	"--allow-tool",
	"--deny-tool",
	"--allow-url",
	"--deny-url",
	"--available-tools",
	"--excluded-tools",
];

/// Runs typed `cli` with `args`: its chat, or the CLI itself.
pub(super) fn run(cli: &str, args: &[String]) -> ExitCode {
	let passthrough = || super::passthrough(cli, args);
	if !BUILTINS.iter().any(|builtin| builtin.id == cli) || no_tsp(|key| std::env::var_os(key)) {
		return passthrough();
	}
	let settings = Settings::load();
	// A shell started before the question was answered still wraps the CLIs
	// after it is answered: `Some(false)` is the answer, `None` asks below.
	if settings.agents.auto_acp == Some(false) || settings.agents.keep_tui.iter().any(|id| id == cli)
	{
		return passthrough();
	}
	let Some(chat) = grammar(cli, args) else {
		return passthrough();
	};
	let Some(dirs) = Dirs::current() else {
		return passthrough();
	};
	let path = std::env::var_os("PATH").unwrap_or_default();
	let agents = super::detect(&settings, &dirs, &path);
	let Some(agent) = agents.iter().find(|agent| agent.id == cli).cloned() else {
		return passthrough();
	};
	if !agent.available {
		// An adapter's CLI is there; its runner isn't.
		if matches!(agent.launch, Launch::Npm { .. }) && agent.cli_path.is_some() {
			stencil_trace::errln!(
				"{}",
				stencil_i18n::tr!(
					"cli.acp_typed.tern_node_js_or_bun_is_needed",
					value_1 = stencil_i18n::Arg::display(&agent.name),
				)
			);
		}
		return passthrough();
	}
	// The first agent CLI typed asks once whether to open Tern's chat and
	// saves the answer. Dismissed, it runs nothing; a terminal that can't
	// show the alert runs the CLI without saving, so one that can asks later.
	if settings.agents.auto_acp.is_none() {
		match stencil_acpchat::offer(&agent) {
			Offer::Chat => answer(true),
			Offer::Own => {
				answer(false);
				return passthrough();
			},
			Offer::Dismissed => return ExitCode::from(130),
			Offer::Unsupported => return passthrough(),
		}
	}
	match super::run_chat(agent, agents, chat, dirs, path, &settings.agents) {
		Exit::Quit(code) => super::exit_code(code),
		Exit::Switch(target) => super::switch(target),
		Exit::NoTsp | Exit::Passthrough => passthrough(),
	}
}

/// Saves the user's answer to whether typed agent CLIs open in Tern's chat
/// (`agents.auto_acp`), re-read so the file's other settings stand.
fn answer(opens_chats: bool) {
	let mut settings = Settings::load();
	settings.agents.auto_acp = Some(opens_chats);
	if let Err(error) = settings.save_now() {
		tracing::warn!(error = %error, "cannot save the ACP chat answer");
	}
}

/// Whether the terminal can't carry TSP, by the environment `var` reads:
/// `TERN_TSP=0`, or inside tmux, screen or zellij.
pub(super) fn no_tsp(var: impl Fn(&str) -> Option<OsString>) -> bool {
	var("TERN_TSP").is_some_and(|value| value == "0")
		|| ["TMUX", "STY", "ZELLIJ"]
			.iter()
			.any(|key| var(key).is_some_and(|value| !value.is_empty()))
}

/// What the chat opens with for agent CLI `cli` typed with `args`; `None`
/// when they ask for something only the CLI itself does. Each built-in's
/// grammar takes what the chat can honor: the session to open, a first
/// prompt, model, effort, mode, extra directories, and permission flags as
/// a mode or as flags for the agent's own ACP server.
pub(super) fn grammar(cli: &str, args: &[String]) -> Option<Chat> {
	let mut args = args.iter().peekable();
	match cli {
		"claude" => claude(&mut args),
		"codex" => codex(&mut args),
		"copilot" => copilot(&mut args),
		"agy" => agy(&mut args),
		_ => None,
	}
}

/// The arguments still to read.
type Args<'a> = Peekable<Iter<'a, String>>;

/// `claude`: `-c`/`--continue`, `-r`/`--resume [ID]` (forked with
/// `--fork-session`), `--model`, `--effort`, `--permission-mode`,
/// `--dangerously-skip-permissions` (which outranks `--permission-mode`, as
/// in Claude Code), `--add-dir` and at most one prompt.
fn claude(args: &mut Args<'_>) -> Option<Chat> {
	let mut chat = Chat::default();
	let (mut bypass, mut fork) = (false, false);
	while let Some(arg) = args.next() {
		if arg == "--add-dir" {
			// Variadic, as Claude's parser reads it: the next argument, then
			// every one up to the next option.
			let first = args.next().filter(|dir| !dir.is_empty())?;
			chat.add_dirs.push(PathBuf::from(first));
			while let Some(dir) = args.next_if(|next| !(next.len() > 1 && next.starts_with('-'))) {
				if dir.is_empty() {
					return None;
				}
				chat.add_dirs.push(PathBuf::from(dir));
			}
			continue;
		}
		if let Some(value) = option(arg, &["--add-dir"], args) {
			chat.add_dirs.push(PathBuf::from(value.ok()?));
			continue;
		}
		if let Some(value) = option(arg, &["--model"], args) {
			chat.model = Some(value.ok()?);
			continue;
		}
		if let Some(value) = option(arg, &["--effort"], args) {
			chat.effort = Some(value.ok()?);
			continue;
		}
		if let Some(value) = option(arg, &["--permission-mode"], args) {
			chat.mode = Some(value.ok()?);
			continue;
		}
		match arg.as_str() {
			"--dangerously-skip-permissions" => bypass = true,
			// Only offers Bypass Permissions, which the chat's modes do anyway.
			"--allow-dangerously-skip-permissions" => {},
			"--fork-session" => fork = true,
			"-c" | "--continue" => set_start(&mut chat, Start::Continue)?,
			"-r" | "--resume" => {
				let resume = args
					.next_if(|next| !next.is_empty() && !next.starts_with('-'))
					.map_or(Start::Pick, |id| Start::Resume(id.clone()));
				set_start(&mut chat, resume)?;
			},
			_ => match arg.strip_prefix("--resume=") {
				Some(id) if !id.is_empty() => set_start(&mut chat, Start::Resume(id.to_owned()))?,
				_ if arg.is_empty()
					|| arg.starts_with('-')
					|| chat.prompt.is_some()
					|| CLAUDE_COMMANDS.contains(&arg.as_str()) =>
				{
					return None;
				},
				_ => chat.prompt = Some(arg.clone()),
			},
		}
	}
	if bypass {
		chat.mode = Some("bypassPermissions".to_owned());
	}
	if fork {
		// The chat forks a session it names, not the newest or a picked one.
		let Start::Resume(id) = chat.start else {
			return None;
		};
		chat.start = Start::Fork(id, None);
	}
	Some(chat)
}

/// `codex`: `resume` (`--last`, a session, or neither) or `fork SESSION`,
/// each with a prompt after the session; `-m`/`--model`, `-c model=…`, `-c
/// model_reasoning_effort=…`, `--add-dir`, the approval and sandbox flags
/// that make one of the chat's modes, and one prompt.
fn codex(args: &mut Args<'_>) -> Option<Chat> {
	let mut chat = Chat::default();
	let (mut sandbox, mut approval, mut review, mut bypass) = (None, None, false, false);
	// `resume` or `fork`, typed first.
	let mut command = None;
	// Whether a positional (a command, a session or the prompt) came.
	let mut positional = false;
	while let Some(arg) = args.next() {
		if let Some(value) = model(arg, args) {
			chat.model = Some(value.ok()?);
			continue;
		}
		if let Some(value) = option(arg, &["--add-dir"], args) {
			chat.add_dirs.push(PathBuf::from(value.ok()?));
			continue;
		}
		if let Some(value) = option(arg, &["-c", "--config"], args) {
			let value = value.ok()?;
			let (key, value) = value.split_once('=')?;
			match key.trim() {
				"model" => chat.model = Some(toml_string(value)),
				"model_reasoning_effort" => chat.effort = Some(toml_string(value)),
				_ => return None,
			}
			continue;
		}
		if let Some(value) = option(arg, &["-s", "--sandbox"], args) {
			sandbox = Some(value.ok()?);
			continue;
		}
		if let Some(value) = option(arg, &["-a", "--ask-for-approval"], args) {
			approval = Some(value.ok()?);
			continue;
		}
		match arg.as_str() {
			"--dangerously-bypass-approvals-and-sandbox" | "--yolo" => bypass = true,
			"--approve-for-me" => review = true,
			// Keeps Codex's own screen inline; the chat draws its own.
			"--no-alt-screen" => {},
			"resume" | "fork" if !positional => {
				command = Some(arg.as_str());
				positional = true;
			},
			"--last" if command == Some("resume") && chat.start == Start::New => {
				chat.start = Start::Continue;
			},
			_ if arg.is_empty() || arg.starts_with('-') => return None,
			_ if command.is_some() && chat.start == Start::New => {
				chat.start = if command == Some("fork") {
					Start::Fork(arg.clone(), None)
				} else {
					Start::Resume(arg.clone())
				};
			},
			_ if chat.prompt.is_some()
				|| chat.start == Start::Continue
				|| (!positional && CODEX_COMMANDS.contains(&arg.as_str())) =>
			{
				return None;
			},
			_ => {
				chat.prompt = Some(arg.clone());
				positional = true;
			},
		}
	}
	if chat.start == Start::New {
		match command {
			Some("resume") => chat.start = Start::Pick,
			// Without a session, `fork` picks one or takes the newest.
			Some(_) => return None,
			None => {},
		}
	}
	// The approval and sandbox flags as one of codex-acp's modes (Read-only,
	// Workspace access, Auto review, Full access); a mix none is stays the
	// CLI's.
	chat.mode = match (sandbox.as_deref(), approval.as_deref(), review, bypass) {
		(None, None, false, false) => None,
		(None, None, false, true) | (Some("danger-full-access"), Some("never"), false, false) => {
			Some("agent-full-access")
		},
		(None | Some("workspace-write"), None, true, false) => Some("agent"),
		(Some(mode @ ("read-only" | "workspace-write")), None | Some("on-request"), false, false) => {
			Some(mode)
		},
		_ => return None,
	}
	.map(str::to_owned);
	Some(chat)
}

/// `copilot`: `--continue`, `-r`/`--resume [ID]`, `--model`, `--effort`
/// (`--reasoning-effort`), `--mode`, `--plan` or `--autopilot`, `-i
/// PROMPT`, and the permission and tool flags its ACP server takes itself
/// ([`COPILOT_SERVER_FLAGS`], [`COPILOT_SERVER_LISTS`]).
fn copilot(args: &mut Args<'_>) -> Option<Chat> {
	let mut chat = Chat::default();
	let (mut mode, mut plan, mut autopilot) = (None, false, false);
	while let Some(arg) = args.next() {
		if let Some(value) = option(arg, &["--model"], args) {
			chat.model = Some(value.ok()?);
			continue;
		}
		if let Some(value) = option(arg, &["--effort", "--reasoning-effort"], args) {
			chat.effort = Some(value.ok()?);
			continue;
		}
		if let Some(value) = option(arg, &["--mode"], args) {
			mode = Some(value.ok()?);
			continue;
		}
		if let Some(value) = option(arg, &["-i", "--interactive"], args) {
			chat.prompt = Some(value.ok()?);
			continue;
		}
		if COPILOT_SERVER_FLAGS.contains(&arg.as_str()) {
			chat.server_args.push(arg.clone());
			continue;
		}
		if COPILOT_SERVER_LISTS.contains(&arg.as_str()) {
			chat.server_args.push(arg.clone());
			while let Some(value) = args.next_if(|next| !next.starts_with('-')) {
				chat.server_args.push(value.clone());
			}
			continue;
		}
		if arg
			.split_once('=')
			.is_some_and(|(name, _)| COPILOT_SERVER_LISTS.contains(&name))
		{
			chat.server_args.push(arg.clone());
			continue;
		}
		match arg.as_str() {
			"--plan" => plan = true,
			"--autopilot" => autopilot = true,
			"--continue" => set_start(&mut chat, Start::Continue)?,
			"-r" | "--resume" => {
				let resume = args
					.next_if(|next| !next.is_empty() && !next.starts_with('-'))
					.map_or(Start::Pick, |id| Start::Resume(id.clone()));
				set_start(&mut chat, resume)?;
			},
			// How Copilot's own screen draws; the chat draws its own.
			"--banner" | "--no-banner" | "--no-color" | "--plain-diff" | "--no-mouse" => {},
			_ => match arg.strip_prefix("--resume=") {
				Some(id) if !id.is_empty() => set_start(&mut chat, Start::Resume(id.to_owned()))?,
				// `-p`, `--add-dir` (which its ACP server leaves out), commands…
				_ => return None,
			},
		}
	}
	// The chat's modes are named as `--mode` names them, but for
	// `interactive`, the first.
	chat.mode = match (mode.as_deref(), plan, autopilot) {
		(None | Some("interactive"), false, false) => None,
		(None, true, false) | (Some("plan"), false, false) => Some("plan"),
		(None | Some("autopilot"), false, true) | (Some("autopilot"), false, false) => {
			Some("autopilot")
		},
		// Plan then autopilot (`--plan --mode autopilot`), clashes, unknown
		// modes.
		_ => return None,
	}
	.map(str::to_owned);
	Some(chat)
}

/// `agy`: `-c`/`--continue`, `-r`/`--resume`/`--conversation ID`,
/// `--model`, `--effort`, `--mode`, `-i`/`--prompt-interactive PROMPT`,
/// `--add-dir`, and the flags its ACP server takes itself
/// (`--dangerously-skip-permissions`, `--sandbox`, `--agent`). Its flags
/// are Go's: one dash or two, a value after `=` or as the next argument.
fn agy(args: &mut Args<'_>) -> Option<Chat> {
	let mut chat = Chat::default();
	while let Some(arg) = args.next() {
		// A positional is a command.
		let flag = arg
			.strip_prefix("--")
			.or_else(|| arg.strip_prefix('-'))
			.filter(|flag| !flag.is_empty())?;
		let (name, inline) = match flag.split_once('=') {
			Some((name, value)) => (name, Some(value)),
			None => (flag, None),
		};
		let mut value = || {
			inline
				.map(str::to_owned)
				.or_else(|| args.next().cloned())
				.filter(|value| !value.is_empty())
		};
		match name {
			// Switches, `=false` and all.
			"dangerously-skip-permissions" | "sandbox" => chat.server_args.push(arg.clone()),
			"agent" => chat.server_args.push(format!("--agent={}", value()?)),
			"model" => chat.model = Some(value()?),
			"effort" => chat.effort = Some(value()?),
			"mode" => chat.mode = Some(value()?),
			"i" | "prompt-interactive" => chat.prompt = Some(value()?),
			"add-dir" => chat.add_dirs.push(PathBuf::from(value()?)),
			"c" | "continue" if inline.is_none() => set_start(&mut chat, Start::Continue)?,
			"r" | "resume" | "conversation" => set_start(&mut chat, Start::Resume(value()?))?,
			_ => return None,
		}
	}
	Some(chat)
}

/// Sets `chat`'s start; `None` when an earlier argument set one.
fn set_start(chat: &mut Chat, start: Start) -> Option<()> {
	(chat.start == Start::New).then(|| chat.start = start)
}

/// A `-c key=value` value as TOML reads a string: `"high"`, `'high'` or a
/// bare `high`.
fn toml_string(value: &str) -> String {
	let value = value.trim();
	value
		.strip_circumfix('"', '"')
		.or_else(|| value.strip_circumfix('\'', '\''))
		.unwrap_or(value)
		.to_owned()
}

/// An option given without its value.
struct NoValue;

/// `-m V`, `--model V` or `--model=V`: [`option`] for the model.
fn model(arg: &str, args: &mut Args<'_>) -> Option<Result<String, NoValue>> {
	option(arg, &["-m", "--model"], args)
}

/// When `arg` is one of options `names`, its value: `NAME V` (the next
/// argument) or, for a long name, `NAME=V`.
fn option(arg: &str, names: &[&str], args: &mut Args<'_>) -> Option<Result<String, NoValue>> {
	let value = if names.contains(&arg) {
		args.next().cloned()
	} else {
		let (name, value) = arg.split_once('=')?;
		if !name.starts_with("--") || !names.contains(&name) {
			return None;
		}
		Some(value.to_owned())
	};
	Some(value.filter(|value| !value.is_empty()).ok_or(NoValue))
}

#[cfg(test)]
mod tests {
	use std::collections::HashMap;

	use super::*;

	#[test]
	fn the_chat_takes_over_interactive_forms_and_the_cli_keeps_the_rest() {
		let at = |start: Start| Chat { start, ..Chat::default() };
		let new = Chat::default;
		let text = |text: &str| Some(text.to_owned());
		let words = |words: &[&str]| words.iter().map(|&word| word.to_owned()).collect();
		let dirs = |dirs: &[&str]| dirs.iter().map(PathBuf::from).collect();
		let cases: Vec<(&str, &[&str], Option<Chat>)> = vec![
			("claude", &["-p", "hi"], None),
			("claude", &["fix it"], Some(Chat { prompt: text("fix it"), ..new() })),
			("claude", &["mcp", "list"], None),
			("claude", &["auth"], None),
			("claude", &["-r"], Some(at(Start::Pick))),
			("claude", &["--resume", "abc"], Some(at(Start::Resume("abc".into())))),
			(
				"claude",
				&["-c", "--model=opus", "go on"],
				Some(Chat { model: text("opus"), prompt: text("go on"), ..at(Start::Continue) }),
			),
			("claude", &["-c", "-r"], None),
			("claude", &["one", "two"], None),
			(
				"claude",
				&["--dangerously-skip-permissions"],
				Some(Chat { mode: text("bypassPermissions"), ..new() }),
			),
			(
				"claude",
				&["--dangerously-skip-permissions", "--permission-mode", "plan", "--effort", "max"],
				Some(Chat { mode: text("bypassPermissions"), effort: text("max"), ..new() }),
			),
			(
				"claude",
				&["--allow-dangerously-skip-permissions", "--permission-mode=plan"],
				Some(Chat { mode: text("plan"), ..new() }),
			),
			("claude", &["-r", "abc", "--fork-session"], Some(at(Start::Fork("abc".into(), None)))),
			("claude", &["-c", "--fork-session"], None),
			(
				"claude",
				&["--add-dir", "../a", "b", "-c"],
				Some(Chat { add_dirs: dirs(&["../a", "b"]), ..at(Start::Continue) }),
			),
			(
				"claude",
				&["--add-dir=../a", "fix it"],
				Some(Chat { add_dirs: dirs(&["../a"]), prompt: text("fix it"), ..new() }),
			),
			(
				"claude",
				&["--add-dir", "/x", "fix it"],
				Some(Chat { add_dirs: dirs(&["/x", "fix it"]), ..new() }),
			),
			("claude", &["--add-dir"], None),
			("claude", &["--add-dir", "a", ""], None),
			("codex", &[], Some(new())),
			("codex", &["resume"], Some(at(Start::Pick))),
			("codex", &["resume", "--last"], Some(at(Start::Continue))),
			("codex", &["resume", "--last", "go on"], None),
			(
				"codex",
				&["resume", "id-1", "go on"],
				Some(Chat { prompt: text("go on"), ..at(Start::Resume("id-1".into())) }),
			),
			("codex", &["fork", "id-1"], Some(at(Start::Fork("id-1".into(), None)))),
			("codex", &["fork"], None),
			("codex", &["fork", "--last"], None),
			(
				"codex",
				&["-m", "o3", "fix it"],
				Some(Chat { model: text("o3"), prompt: text("fix it"), ..new() }),
			),
			("codex", &["exec", "x"], None),
			("codex", &["fix it", "resume"], None),
			("codex", &["--yolo"], Some(Chat { mode: text("agent-full-access"), ..new() })),
			(
				"codex",
				&["-a", "never", "--sandbox=danger-full-access"],
				Some(Chat { mode: text("agent-full-access"), ..new() }),
			),
			("codex", &["-s", "read-only"], Some(Chat { mode: text("read-only"), ..new() })),
			(
				"codex",
				&["-s", "workspace-write", "-a", "on-request"],
				Some(Chat { mode: text("workspace-write"), ..new() }),
			),
			("codex", &["--approve-for-me"], Some(Chat { mode: text("agent"), ..new() })),
			("codex", &["-s", "danger-full-access"], None),
			("codex", &["-a", "never"], None),
			("codex", &["--yolo", "-s", "read-only"], None),
			(
				"codex",
				&["-c", "model_reasoning_effort=\"high\"", "--config=model='o3'"],
				Some(Chat { effort: text("high"), model: text("o3"), ..new() }),
			),
			("codex", &["-c", "sandbox_mode=read-only"], None),
			(
				"codex",
				&["--add-dir", "../a", "--add-dir=/b", "go"],
				Some(Chat { add_dirs: dirs(&["../a", "/b"]), prompt: text("go"), ..new() }),
			),
			("codex", &["--add-dir"], None),
			(
				"copilot",
				&["--yolo", "--model", "gpt-6.2-sol", "--no-banner"],
				Some(Chat { model: text("gpt-6.2-sol"), server_args: words(&["--yolo"]), ..new() }),
			),
			(
				"copilot",
				&["--allow-tool", "shell(git)", "write", "--deny-tool=shell(rm)", "-i", "fix it"],
				Some(Chat {
					prompt: text("fix it"),
					server_args: words(&[
						"--allow-tool",
						"shell(git)",
						"write",
						"--deny-tool=shell(rm)",
					]),
					..new()
				}),
			),
			("copilot", &["--plan"], Some(Chat { mode: text("plan"), ..new() })),
			("copilot", &["--mode", "autopilot"], Some(Chat { mode: text("autopilot"), ..new() })),
			("copilot", &["--plan", "--mode", "autopilot"], None),
			("copilot", &["--plan", "--autopilot"], None),
			(
				"copilot",
				&["--mode=interactive", "--reasoning-effort", "high"],
				Some(Chat { effort: text("high"), ..new() }),
			),
			("copilot", &["--resume"], Some(at(Start::Pick))),
			("copilot", &["--resume=abc"], Some(at(Start::Resume("abc".into())))),
			("copilot", &["--continue", "--resume"], None),
			("copilot", &["-p", "hi"], None),
			("copilot", &["--add-dir", "x"], None),
			("copilot", &["hi"], None),
			(
				"agy",
				&["--dangerously-skip-permissions"],
				Some(Chat { server_args: words(&["--dangerously-skip-permissions"]), ..new() }),
			),
			(
				"agy",
				&["-dangerously-skip-permissions", "--mode=plan", "-model", "gemini-4-neon"],
				Some(Chat {
					mode: text("plan"),
					model: text("gemini-4-neon"),
					server_args: words(&["-dangerously-skip-permissions"]),
					..new()
				}),
			),
			(
				"agy",
				&["--sandbox", "--agent", "reviewer", "-c"],
				Some(Chat {
					server_args: words(&["--sandbox", "--agent=reviewer"]),
					..at(Start::Continue)
				}),
			),
			(
				"agy",
				&["-r", "conv-1", "-i", "go on", "--effort", "xhigh", "--add-dir", "../lib"],
				Some(Chat {
					prompt: text("go on"),
					effort: text("xhigh"),
					add_dirs: dirs(&["../lib"]),
					..at(Start::Resume("conv-1".into()))
				}),
			),
			("agy", &["-c", "--conversation=x"], None),
			("agy", &["--resume"], None),
			("agy", &["-p", "hi"], None),
			("agy", &["models"], None),
			("gemini", &["--model", "pro"], None),
		];
		for (cli, args, want) in cases {
			let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
			assert_eq!(grammar(cli, &args), want, "{cli} {args:?}");
		}

		let env = |pairs: &[(&str, &str)]| {
			let vars: HashMap<String, OsString> = pairs
				.iter()
				.map(|&(key, value)| (key.to_owned(), value.into()))
				.collect();
			no_tsp(move |key| vars.get(key).cloned())
		};
		assert!(!env(&[]));
		assert!(!env(&[("TERN_TSP", "1"), ("TMUX", "")]));
		assert!(env(&[("TERN_TSP", "0")]));
		assert!(env(&[("TMUX", "/tmp/tmux-501/default,1,0")]));
		assert!(env(&[("ZELLIJ", "0")]));
	}
}
