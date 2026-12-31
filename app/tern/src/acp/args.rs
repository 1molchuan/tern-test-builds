//! `tern acp`'s arguments.

use std::path::PathBuf;

use tern_acpchat::Start;

use super::{Chat, typed};
use crate::{daemon::handoff_token, session::orchestration::ledger};

/// What `tern acp …` was asked to do.
#[derive(Debug, PartialEq, Eq)]
#[expect(clippy::large_enum_variant, reason = "one per process")]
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
	/// fork's with `--handoff <token>`, a resume's after the agent's own
	/// flags): agent `id`'s chat.
	Direct {
		/// The agent's id.
		agent: String,
		/// What the chat opens with.
		chat:  Chat,
	},
}

/// Parses `tern acp`'s arguments (after `acp`); the error is what is wrong.
pub(super) fn parse(args: Vec<String>) -> Result<Invocation, String> {
	if let Some((agent, chat)) = typed::reopened(&args) {
		return Ok(Invocation::Direct { agent, chat });
	}
	let mut args = args.into_iter();
	let first = args.next();
	if let Some(cli) = first
		.as_deref()
		.and_then(|arg| arg.strip_prefix("--typed="))
	{
		if cli.is_empty() {
			return Err(stencil_i18n::tr!("cli.acp_args.typed_needs_command").into_owned());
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
				.ok_or_else(|| stencil_i18n::tr!("cli.acp_args.needs_a_value", flag = flag,))
		};
		match flag {
			"--delegated" => {
				chat.delegated = true;
				if let Some(data) = inline {
					let task = ledger::Start::decode(data).ok_or_else(|| {
						stencil_i18n::tr!("cli.acp_args.unknown_option", arg = arg.as_str(),)
					})?;
					chat.task = Some(task);
				}
			},
			"--resume" => set_start(&mut chat, Start::Resume(value()?))?,
			"--fork" => set_start(&mut chat, Start::Fork(value()?))?,
			"--continue" if inline.is_none() => set_start(&mut chat, Start::Continue)?,
			"--sessions" if inline.is_none() => set_start(&mut chat, Start::Pick(None))?,
			"--model" => chat.model = Some(value()?),
			"--effort" => chat.effort = Some(value()?),
			"--mode" => chat.mode = Some(value()?),
			"--prompt" => chat.prompt = Some(value()?),
			"--add-dir" => chat.add_dirs.push(PathBuf::from(value()?)),
			"--carried" => {
				let token = value()?;
				if handoff_token(&token).is_none() {
					return Err(stencil_i18n::tr!(
						"cli.acp_args.is_no_handoff_token",
						token = token.as_str(),
					));
				}
				chat.carried = Some(token);
			},
			"--handoff" => {
				let token = value()?;
				if handoff_token(&token).is_none() {
					return Err(stencil_i18n::tr!(
						"cli.acp_args.is_no_handoff_token",
						token = token.as_str(),
					));
				}
				chat.handoff = Some(token);
			},
			_ if arg.starts_with('-') => {
				return Err(stencil_i18n::tr!("cli.acp_args.unknown_option", arg = arg.as_str(),));
			},
			_ if agent.is_some() => {
				return Err(stencil_i18n::tr!("cli.acp_args.unexpected_argument", arg = arg.as_str(),));
			},
			_ => agent = Some(arg),
		}
	}
	let agent = match (agent, &mut chat.start) {
		(Some(agent), _) => agent,
		// The daemon's relaunch: the agent rides on the session.
		(None, Start::Resume(token) | Start::Fork(token)) => {
			let Some((agent, session)) = token
				.split_once(':')
				.filter(|(agent, session)| !agent.is_empty() && !session.is_empty())
			else {
				return Err(stencil_i18n::tr!(
					"cli.acp_args.which_agent_s_session_is_agent_session",
					token = token.as_str(),
				));
			};
			let agent = agent.to_owned();
			*token = session.to_owned();
			agent
		},
		(None, _) => return Err(stencil_i18n::tr!("cli.acp_args.usage").into_owned()),
	};
	// omp draws its own chat, and takes the file as it is.
	if let Some(session) = chat.task.as_ref().and_then(|task| task.resume.clone())
		&& agent != "omp"
	{
		let session = session
			.strip_prefix(agent.as_str())
			.and_then(|rest| rest.strip_prefix(':'))
			.filter(|session| !session.is_empty())
			.ok_or_else(|| {
				stencil_i18n::tr!(
					"cli.acp_args.which_agent_s_session_is_agent_session",
					token = session.as_str(),
				)
			})?;
		set_start(&mut chat, Start::Resume(session.to_owned()))?;
	}
	chat.delegated &= chat.task.as_ref().is_none_or(|task| !task.users);
	// What came here names the session itself.
	if chat.carried.is_some() && chat.start != Start::New {
		return Err(
			stencil_i18n::tr!("cli.acp_args.only_one_of_resume_fork_continue_and").into_owned(),
		);
	}
	if chat.handoff.is_some() && !matches!(chat.start, Start::Fork(..)) {
		return Err(stencil_i18n::tr!("cli.acp_args.handoff_requires_fork").into_owned());
	}
	Ok(Invocation::Direct { agent, chat })
}

/// Sets `chat`'s start, unless an earlier flag set one.
fn set_start(chat: &mut Chat, start: Start) -> Result<(), String> {
	if chat.start != Start::New {
		return Err(
			stencil_i18n::tr!("cli.acp_args.only_one_of_resume_fork_continue_and").into_owned(),
		);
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
		let cases: [(&[&str], Option<Invocation>); 19] = [
			(
				&["--typed=claude", "-p", "hi"],
				Some(Invocation::Typed { cli: "claude".into(), args: vec!["-p".into(), "hi".into()] }),
			),
			(&["--resume", "claude:abc"], Some(direct("claude", Start::Resume("abc".into())))),
			(&["--fork=codex:a:b"], Some(direct("codex", Start::Fork("a:b".into())))),
			(&["claude", "--resume", "x:y"], Some(direct("claude", Start::Resume("x:y".into())))),
			(&["gemini", "--sessions"], Some(direct("gemini", Start::Pick(None)))),
			(
				&[
					"codex",
					"--continue",
					"--model",
					"o3",
					"--effort=high",
					"--mode=auto",
					"--prompt",
					"fix it",
				],
				Some(Invocation::Direct {
					agent: "codex".into(),
					chat:  Chat {
						start: Start::Continue,
						model: Some("o3".into()),
						effort: Some("high".into()),
						mode: Some("auto".into()),
						prompt: Some("fix it".into()),
						..Chat::default()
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
						start: Start::Fork("s-1".into()),
						handoff: Some("000123-45-6".into()),
						..Chat::default()
					},
				}),
			),
			(
				&["opencode", "--carried", "12-3-0"],
				Some(Invocation::Direct {
					agent: "opencode".into(),
					chat:  Chat { carried: Some("12-3-0".into()), ..Chat::default() },
				}),
			),
			(&["--resume", "claude:s", "--carried", "12-3-0"], None),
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

	#[test]
	fn a_delegated_chat_opens_its_session_again() {
		let parsed = |agent: &str, resume: &str| {
			let task = ledger::Start {
				chat: "c".into(),
				resume: Some(resume.into()),
				..ledger::Start::default()
			};
			parse(vec![agent.into(), format!("--delegated={}", task.encode())]).map(|parsed| {
				match parsed {
					Invocation::Direct { chat, .. } => chat.start,
					typed => panic!("{typed:?}"),
				}
			})
		};
		assert_eq!(parsed("claude", "claude:a:b"), Ok(Start::Resume("a:b".into())));
		assert_eq!(parsed("omp", "/s/1.jsonl"), Ok(Start::New), "omp gets the file itself");
		// Its user opened it: nothing another agent's chat starts with is its.
		for users in [false, true] {
			let task =
				ledger::Start { resume: Some("claude:a".into()), users, ..ledger::Start::default() };
			let args = vec!["claude".into(), format!("--delegated={}", task.encode())];
			let Ok(Invocation::Direct { chat, .. }) = parse(args) else {
				panic!("direct invocation")
			};
			assert_eq!(chat.delegated, !users);
		}
		assert!(parsed("claude", "codex:a").is_err());
		assert!(parsed("claude", "claude:").is_err());
	}

	#[test]
	fn delegated_defaults_are_read_from_current_target_settings_and_cli_wins() {
		use crate::settings::Settings;
		let dir = tempfile::tempdir().unwrap();
		let defaults = serde_json::json!({"agents":{"delegate_defaults":{"codex":{
			"model":"old", "mode":"old mode", "effort":"old effort"
		}}}});
		let path = dir.path().join("settings.json");
		std::fs::write(&path, defaults.to_string()).unwrap();
		let old = Settings::load_from(dir.path());
		for value in ["claude-opus-5-6[1m]", "a b", "a'b", "a\"b", "中文", "--", "$(whoami)"] {
			let latest = serde_json::json!({"agents":{"delegate_defaults":{"codex":{"model":value,"mode":value,"effort":value}}}});
			std::fs::write(&path, latest.to_string()).unwrap();
			let settings = Settings::load_from(dir.path());
			let Invocation::Direct { mut chat, .. } =
				parse(vec!["codex".into(), "--delegated".into()]).unwrap()
			else {
				panic!("direct invocation")
			};
			chat.apply_delegate_defaults("codex", &settings.agents);
			assert_eq!(chat.model.as_deref(), Some(value));
			assert_eq!(chat.mode.as_deref(), Some(value));
			assert_eq!(chat.effort.as_deref(), Some(value));
			assert_ne!(chat.model, old.agents.delegate_defaults["codex"].model);
		}
		let settings = Settings::load_from(dir.path());
		for args in [
			vec![
				"codex",
				"--delegated",
				"--model",
				"manual model",
				"--mode",
				"manual mode",
				"--effort",
				"manual effort",
			],
			vec![
				"codex",
				"--model",
				"manual model",
				"--mode",
				"manual mode",
				"--effort",
				"manual effort",
				"--delegated",
			],
		] {
			let Invocation::Direct { mut chat, .. } =
				parse(args.into_iter().map(str::to_owned).collect()).unwrap()
			else {
				panic!("direct invocation")
			};
			chat.apply_delegate_defaults("codex", &settings.agents);
			assert_eq!(
				(chat.model.as_deref(), chat.mode.as_deref(), chat.effort.as_deref()),
				(Some("manual model"), Some("manual mode"), Some("manual effort"))
			);
		}
		let Invocation::Direct { mut chat, .. } =
			parse(vec!["codex".into(), "--delegated".into(), "--mode".into(), "manual".into()])
				.unwrap()
		else {
			panic!("direct invocation")
		};
		chat.apply_delegate_defaults("codex", &settings.agents);
		assert_eq!(chat.mode.as_deref(), Some("manual"));
		assert_eq!(chat.model, settings.agents.delegate_defaults["codex"].model);
		let Invocation::Direct { mut chat, .. } = parse(vec!["codex".into()]).unwrap() else {
			panic!("direct invocation")
		};
		chat.apply_delegate_defaults("codex", &settings.agents);
		assert_eq!((chat.model, chat.mode, chat.effort), (None, None, None));
		assert!(parse(vec!["codex".into(), "--delegated=true".into()]).is_err());
	}
}
