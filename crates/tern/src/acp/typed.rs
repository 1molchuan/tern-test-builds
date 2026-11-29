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
//! first agent CLI typed in a pane asks once ([`ask`]) and saves the answer,
//! so it is asked once per machine, not once per shell.

use std::{ffi::OsString, iter::Peekable, path::PathBuf, process::ExitCode, slice::Iter};

use stencil_acp::{
	Dirs,
	catalog::{BUILTINS, Launch},
};
use stencil_acpchat::{Exit, Start};

use super::Chat;
use crate::settings::Settings;

/// Claude Code's subcommands: a first positional naming one isn't a prompt.
const CLAUDE_COMMANDS: &[&str] = &[
	"mcp",
	"config",
	"doctor",
	"update",
	"install",
	"setup-token",
	"plugin",
	"plugins",
	"migrate-installer",
	"login",
	"logout",
	"agents",
];

/// Codex's subcommands besides `resume`: a positional naming one isn't a
/// prompt.
const CODEX_COMMANDS: &[&str] = &[
	"exec",
	"e",
	"login",
	"logout",
	"mcp",
	"mcp-server",
	"app-server",
	"completion",
	"sandbox",
	"debug",
	"apply",
	"a",
	"cloud",
	"features",
	"help",
	"proto",
	"fork",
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
	// The first agent CLI typed asks once whether to open Tern's chat; a
	// "no" saves it and runs the CLI, and a terminal that cannot ask runs it
	// without saving, so one that can may ask later.
	if settings.agents.auto_acp.is_none() && !ask(&agent.name) {
		return passthrough();
	}
	match super::run_chat(agent, agents, chat, dirs, path, &settings.agents) {
		Exit::Quit(code) => super::exit_code(code),
		Exit::Switch(target) => super::switch(target),
		Exit::NoTsp | Exit::Passthrough => passthrough(),
	}
}

/// Asks once, in this pane, whether to open `name` in Tern's chat instead of
/// its own interface, saving the answer (`true`: yes); `false` when it is no,
/// or when the terminal has no one to ask (the answer stays open).
fn ask(name: &str) -> bool {
	use std::io::{IsTerminal as _, Write as _};
	let mut err = std::io::stderr();
	if !std::io::stdin().is_terminal() || !err.is_terminal() {
		return false;
	}
	if writeln!(err, "Tern can open {name} as a native chat instead of {name}'s own interface.")
		.and_then(|()| write!(err, "Open it in Tern's chat? [Y/n] "))
		.and_then(|()| err.flush())
		.is_err()
	{
		return false;
	}
	let mut line = String::new();
	let Ok(read) = std::io::stdin().read_line(&mut line) else {
		return false;
	};
	if read == 0 {
		return false;
	}
	let yes = !line.trim_start().starts_with(['n', 'N']);
	let mut settings = Settings::load();
	settings.agents.auto_acp = Some(yes);
	if let Err(error) = settings.save_now() {
		tracing::warn!(error = %error, "cannot save the ACP chat answer");
	}
	yes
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
/// when they ask for something only the CLI itself does.
pub(super) fn grammar(cli: &str, args: &[String]) -> Option<Chat> {
	let mut args = args.iter().peekable();
	match cli {
		"claude" => claude(&mut args),
		"codex" => codex(&mut args),
		_ => {
			let mut chat = Chat::default();
			while let Some(arg) = args.next() {
				chat.model = Some(model(arg, &mut args)?.ok()?);
			}
			Some(chat)
		},
	}
}

/// The arguments still to read.
type Args<'a> = Peekable<Iter<'a, String>>;

/// `claude`: `-c`/`--continue`, `-r`/`--resume [ID]`, `--model`,
/// `--permission-mode`, `--add-dir` and at most one prompt.
fn claude(args: &mut Args<'_>) -> Option<Chat> {
	let mut chat = Chat::default();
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
		if let Some(value) = option(arg, &["--permission-mode"], args) {
			chat.mode = Some(value.ok()?);
			continue;
		}
		let start = match arg.as_str() {
			"-c" | "--continue" => Start::Continue,
			"-r" | "--resume" => args
				.next_if(|next| !next.is_empty() && !next.starts_with('-'))
				.map_or(Start::Pick, |id| Start::Resume(id.clone())),
			_ => match arg.strip_prefix("--resume=") {
				Some(id) if !id.is_empty() => Start::Resume(id.to_owned()),
				_ => {
					if arg.is_empty()
						|| arg.starts_with('-')
						|| chat.prompt.is_some()
						|| CLAUDE_COMMANDS.contains(&arg.as_str())
					{
						return None;
					}
					chat.prompt = Some(arg.clone());
					continue;
				},
			},
		};
		if chat.start != Start::New {
			return None;
		}
		chat.start = start;
	}
	Some(chat)
}

/// `codex`: `resume` (`--last`, an id, or neither), `-m`/`--model`,
/// `--add-dir`, or one prompt.
fn codex(args: &mut Args<'_>) -> Option<Chat> {
	let mut chat = Chat::default();
	// Whether a positional (`resume` or the prompt) came.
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
		// `resume` with nothing after it yet picks.
		let resuming = chat.start == Start::Pick;
		match arg.as_str() {
			"resume" if !positional => chat.start = Start::Pick,
			"--last" if resuming => chat.start = Start::Continue,
			_ if arg.is_empty() || arg.starts_with('-') => return None,
			_ if resuming => chat.start = Start::Resume(arg.clone()),
			_ if positional || CODEX_COMMANDS.contains(&arg.as_str()) => return None,
			_ => chat.prompt = Some(arg.clone()),
		}
		positional = true;
	}
	Some(chat)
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
		let chat = |start: Start, model: Option<&str>, prompt: Option<&str>| Chat {
			start,
			model: model.map(str::to_owned),
			mode: None,
			prompt: prompt.map(str::to_owned),
			add_dirs: Vec::new(),
			handoff: None,
		};
		let dirs = |chat: Chat, dirs: &[&str]| Chat {
			add_dirs: dirs.iter().map(PathBuf::from).collect(),
			..chat
		};
		let cases: [(&str, &[&str], Option<Chat>); 25] = [
			("claude", &["-p", "hi"], None),
			("claude", &["fix it"], Some(chat(Start::New, None, Some("fix it")))),
			("claude", &["mcp", "list"], None),
			("claude", &["-r"], Some(chat(Start::Pick, None, None))),
			("claude", &["--resume", "abc"], Some(chat(Start::Resume("abc".into()), None, None))),
			(
				"claude",
				&["-c", "--model=opus", "go on"],
				Some(chat(Start::Continue, Some("opus"), Some("go on"))),
			),
			("claude", &["-c", "-r"], None),
			("claude", &["one", "two"], None),
			("codex", &[], Some(chat(Start::New, None, None))),
			("codex", &["resume"], Some(chat(Start::Pick, None, None))),
			("codex", &["resume", "--last"], Some(chat(Start::Continue, None, None))),
			("codex", &["resume", "id-1"], Some(chat(Start::Resume("id-1".into()), None, None))),
			("codex", &["-m", "o3", "fix it"], Some(chat(Start::New, Some("o3"), Some("fix it")))),
			("codex", &["exec", "x"], None),
			("gemini", &["--yolo"], None),
			("gemini", &["--model", "pro"], Some(chat(Start::New, Some("pro"), None))),
			("gemini", &["hi"], None),
			(
				"claude",
				&["--add-dir", "../a", "b", "-c"],
				Some(dirs(chat(Start::Continue, None, None), &["../a", "b"])),
			),
			(
				"claude",
				&["--add-dir=../a", "fix it"],
				Some(dirs(chat(Start::New, None, Some("fix it")), &["../a"])),
			),
			(
				"claude",
				&["--add-dir", "/x", "fix it"],
				Some(dirs(chat(Start::New, None, None), &["/x", "fix it"])),
			),
			("claude", &["--add-dir"], None),
			("claude", &["--add-dir", "a", ""], None),
			(
				"codex",
				&["--add-dir", "../a", "--add-dir=/b", "go"],
				Some(dirs(chat(Start::New, None, Some("go")), &["../a", "/b"])),
			),
			("codex", &["--add-dir"], None),
			("gemini", &["--add-dir", "x"], None),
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
