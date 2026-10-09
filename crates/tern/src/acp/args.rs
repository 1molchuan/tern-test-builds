//! `tern acp`'s arguments.

use std::path::PathBuf;

use stencil_acpchat::Start;

use super::Chat;
use crate::daemon::handoff_token;

/// What `tern acp …` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Invocation {
	/// `--typed=<cli> ARGS…`: a shell wrapper's typed agent CLI, its
	/// arguments as typed.
	Typed {
		/// The CLI typed (`claude`).
		cli:  String,
		/// Its arguments, verbatim.
		args: Vec<String>,
	},
	/// `<id> [FLAGS…]`, or `--resume`/`--fork <id>:<session>` alone (a
	/// fork's with `--handoff <token>`): agent `id`'s chat.
	Direct {
		/// The agent's id.
		agent: String,
		/// What the chat opens with.
		chat:  Chat,
	},
}

/// What a missing agent prints.
const USAGE: &str = "usage: tern acp <agent> [--resume <session> | --fork <session> | --continue \
                     | --sessions] [--model <model>] [--mode <mode>] [--prompt <text>] [--add-dir \
                     <path>]… [--handoff <token>]";

/// Parses `tern acp`'s arguments (after `acp`); the error is what is wrong.
pub(super) fn parse(args: Vec<String>) -> Result<Invocation, String> {
	let mut args = args.into_iter();
	let first = args.next();
	if let Some(cli) = first
		.as_deref()
		.and_then(|arg| arg.strip_prefix("--typed="))
	{
		if cli.is_empty() {
			return Err("--typed= needs the command typed".into());
		}
		return Ok(Invocation::Typed { cli: cli.to_owned(), args: args.collect() });
	}
	let mut rest = first.into_iter().chain(args);
	let mut agent = None;
	let mut chat = Chat::default();
	while let Some(arg) = rest.next() {
		let (flag, inline) = match arg.split_once('=') {
			Some((flag, value)) if arg.starts_with("--") => (flag, Some(value)),
			_ => (arg.as_str(), None),
		};
		let mut value = || {
			inline
				.map(str::to_owned)
				.or_else(|| rest.next())
				.filter(|value| !value.is_empty())
				.ok_or_else(|| format!("{flag} needs a value"))
		};
		match flag {
			"--resume" => set_start(&mut chat, Start::Resume(value()?))?,
			"--fork" => set_start(&mut chat, Start::Fork(value()?, None))?,
			"--continue" if inline.is_none() => set_start(&mut chat, Start::Continue)?,
			"--sessions" if inline.is_none() => set_start(&mut chat, Start::Pick)?,
			"--model" => chat.model = Some(value()?),
			"--mode" => chat.mode = Some(value()?),
			"--prompt" => chat.prompt = Some(value()?),
			"--add-dir" => chat.add_dirs.push(PathBuf::from(value()?)),
			"--handoff" => {
				let token = value()?;
				if handoff_token(&token).is_none() {
					return Err(format!("{token} is no handoff token"));
				}
				chat.handoff = Some(token);
			},
			_ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
			_ if agent.is_some() => return Err(format!("unexpected argument {arg}")),
			_ => agent = Some(arg),
		}
	}
	let agent = match (agent, &mut chat.start) {
		(Some(agent), _) => agent,
		// The daemon's relaunch: the agent rides on the session.
		(None, Start::Resume(token) | Start::Fork(token, _)) => {
			let Some((agent, session)) = token
				.split_once(':')
				.filter(|(agent, session)| !agent.is_empty() && !session.is_empty())
			else {
				return Err(format!("which agent's session is {token}? (<agent>:<session>)"));
			};
			let agent = agent.to_owned();
			*token = session.to_owned();
			agent
		},
		(None, _) => return Err(USAGE.into()),
	};
	if chat.handoff.is_some() && !matches!(chat.start, Start::Fork(..)) {
		return Err("--handoff goes with --fork".into());
	}
	Ok(Invocation::Direct { agent, chat })
}

/// Sets `chat`'s start, unless an earlier flag set one.
fn set_start(chat: &mut Chat, start: Start) -> Result<(), String> {
	if chat.start != Start::New {
		return Err("only one of --resume, --fork, --continue and --sessions".into());
	}
	chat.start = start;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn arguments_parse_into_a_typed_cli_or_an_agents_chat() {
		let direct = |agent: &str, start: Start| Invocation::Direct {
			agent: agent.into(),
			chat:  Chat { start, ..Chat::default() },
		};
		let cases: [(&[&str], Option<Invocation>); 17] = [
			(
				&["--typed=claude", "-p", "hi"],
				Some(Invocation::Typed { cli: "claude".into(), args: vec!["-p".into(), "hi".into()] }),
			),
			(&["--resume", "claude:abc"], Some(direct("claude", Start::Resume("abc".into())))),
			(&["--fork=codex:a:b"], Some(direct("codex", Start::Fork("a:b".into(), None)))),
			(&["claude", "--resume", "x:y"], Some(direct("claude", Start::Resume("x:y".into())))),
			(&["gemini", "--sessions"], Some(direct("gemini", Start::Pick))),
			(
				&["codex", "--continue", "--model", "o3", "--mode=auto", "--prompt", "fix it"],
				Some(Invocation::Direct {
					agent: "codex".into(),
					chat:  Chat {
						start:    Start::Continue,
						model:    Some("o3".into()),
						mode:     Some("auto".into()),
						prompt:   Some("fix it".into()),
						add_dirs: Vec::new(),
						handoff:  None,
					},
				}),
			),
			(
				&["claude", "--add-dir", "../lib", "--add-dir=/srv/data"],
				Some(Invocation::Direct {
					agent: "claude".into(),
					chat:  Chat {
						add_dirs: vec![PathBuf::from("../lib"), PathBuf::from("/srv/data")],
						..Chat::default()
					},
				}),
			),
			(
				&["--fork", "claude:s-1", "--handoff", "000123-45-6"],
				Some(Invocation::Direct {
					agent: "claude".into(),
					chat:  Chat {
						start: Start::Fork("s-1".into(), None),
						handoff: Some("000123-45-6".into()),
						..Chat::default()
					},
				}),
			),
			(&["--fork=codex:s", "--handoff=../x"], None),
			(&["claude", "--handoff", "1-2-3"], None),
			(&["--fork", "codex:s", "--handoff"], None),
			(&["claude", "--add-dir"], None),
			(&[], None),
			(&["--resume", "abc"], None),
			(&["claude", "--continue", "--sessions"], None),
			(&["claude", "codex"], None),
			(&["claude", "--yolo"], None),
		];
		for (args, want) in cases {
			let got = parse(args.iter().map(|&arg| arg.to_owned()).collect());
			assert_eq!(got.ok(), want, "{args:?}");
		}
	}
}
