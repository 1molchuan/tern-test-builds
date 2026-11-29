//! `tern ask [--model M] [--thinking LEVEL] [QUESTION…]`: asks omp at the
//! shell prompt, in the pane it runs in ([`stencil_ask`]).
//!
//! The shell integration runs it for a line that starts with `?` (in
//! nushell, for `?` at an empty prompt; `crates/term/shell`), adding what the
//! prompt knows: `--shell`, `--last` (the last command), `--status` (its exit
//! status) and `--out FILE`, where a command the user takes goes for the next
//! prompt.
//! The model and thinking level are `--model` and `--thinking`, else
//! `TERN_ASK_MODEL` and `TERN_ASK_THINKING`, else `@smol` and `low`.
//!
//! Exits 0 once omp replied or the user took a command, 130 when the user
//! left, 1 when omp failed, 2 on bad arguments.

use std::{path::PathBuf, process::ExitCode};

use stencil_ask::{End, Request};

/// The environment variable naming the model when `--model` doesn't.
const MODEL_ENV: &str = "TERN_ASK_MODEL";
/// The environment variable naming the thinking level when `--thinking`
/// doesn't.
const THINKING_ENV: &str = "TERN_ASK_THINKING";

/// Runs `tern ask …` (the process's arguments).
pub fn main() -> ExitCode {
	let request = match parse(std::env::args().skip(2), |name| std::env::var(name).ok()) {
		Ok(request) => request,
		Err(error) => {
			stencil_trace::errln!("{}", stencil_i18n::tr!(
				"cli.ask.tern_ask",
				error = stencil_i18n::Arg::display(&error),
			));
			return ExitCode::from(2);
		},
	};
	match stencil_ask::run(Request { omp: crate::omp::command(), ..request }) {
		Ok(End::Used(_) | End::Replied) => ExitCode::SUCCESS,
		Ok(End::Dismissed) => ExitCode::from(130),
		Ok(End::Failed) => ExitCode::FAILURE,
		Err(error) => {
			stencil_trace::errln!("{}", stencil_i18n::tr!(
				"cli.ask.tern_ask",
				error = stencil_i18n::Arg::display(&error),
			));
			ExitCode::FAILURE
		},
	}
}

/// The request `args` (after `ask`) make, with defaults from `env`; no omp
/// command yet.
fn parse(
	args: impl IntoIterator<Item = String>,
	env: impl Fn(&str) -> Option<String>,
) -> Result<Request, String> {
	let from_env = |name| env(name).filter(|value| !value.trim().is_empty());
	let mut request = Request {
		question: String::new(),
		omp:      None,
		model:    from_env(MODEL_ENV).unwrap_or_else(|| stencil_ask::MODEL.to_owned()),
		thinking: from_env(THINKING_ENV).unwrap_or_else(|| stencil_ask::THINKING.to_owned()),
		shell:    None,
		last:     None,
		status:   None,
		out:      None,
	};
	let mut words = Vec::new();
	let mut args = args.into_iter();
	while let Some(arg) = args.next() {
		if arg == "--" {
			words.extend(args.by_ref());
			break;
		}
		let (flag, inline) = match arg.split_once('=') {
			Some((flag, value)) if flag.starts_with("--") => (flag.to_owned(), Some(value.to_owned())),
			_ => (arg.clone(), None),
		};
		let mut value = || {
			inline
				.clone()
				.or_else(|| args.next())
				.ok_or_else(|| stencil_i18n::tr!(
					"cli.ask.needs_a_value",
					flag = stencil_i18n::Arg::display(&flag),
				))
		};
		match flag.as_str() {
			"--model" => request.model = value()?,
			"--thinking" => request.thinking = value()?,
			"--shell" => request.shell = Some(value()?),
			"--last" => request.last = Some(value()?),
			"--status" => {
				let status = value()?;
				request.status = Some(
					status
						.parse()
						.map_err(|_| format!("--status takes a number, not {status:?}"))?,
				);
			},
			"--out" => request.out = Some(PathBuf::from(value()?)),
			_ if flag.starts_with("--") => return Err(stencil_i18n::tr!(
				"cli.ask.unknown_flag",
				flag = stencil_i18n::Arg::display(&flag),
			)),
			_ => words.push(arg),
		}
	}
	request.question = words.join(" ");
	Ok(request)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn args(words: &[&str]) -> Vec<String> {
		words.iter().map(|word| (*word).to_owned()).collect()
	}

	#[test]
	fn flags_beat_the_environment_which_beats_the_defaults() {
		let none = |_: &str| None;
		let request = parse(args(&["why", "is", "it", "slow"]), none).unwrap();
		assert_eq!(
			(request.question.as_str(), request.model.as_str(), request.thinking.as_str()),
			("why is it slow", "@smol", "low")
		);
		let env = |name: &str| (name == MODEL_ENV).then(|| String::from("@default"));
		assert_eq!(parse(args(&["x"]), env).unwrap().model, "@default");
		let request = parse(args(&["--model=opus", "--thinking", "high", "x"]), env).unwrap();
		assert_eq!((request.model.as_str(), request.thinking.as_str()), ("opus", "high"));
	}

	#[test]
	fn the_shells_flags_end_at_the_dashes_and_bad_ones_are_named() {
		let none = |_: &str| None;
		let request = parse(
			args(&["--shell", "zsh", "--status", "101", "--last", "cargo b", "--", "--why", "?"]),
			none,
		)
		.unwrap();
		assert_eq!(request.question, "--why ?");
		assert_eq!((request.shell.as_deref(), request.status), (Some("zsh"), Some(101)));
		assert_eq!(request.last.as_deref(), Some("cargo b"));
		assert!(parse(args(&["--status", "x"]), none).is_err());
		assert!(parse(args(&["--colour"]), none).is_err());
		assert!(parse(args(&["--out"]), none).is_err());
	}
}
