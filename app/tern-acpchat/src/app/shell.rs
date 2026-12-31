//! The user's own shell commands: a draft starting with `!` runs in the
//! chat's folder, by Tern and not the agent, and its output goes along with
//! the next prompt; one starting with `!!` keeps it to the user (omp's bash
//! mode). Only the composer runs them: text another program sends to the chat
//! is a prompt, whatever it starts with, and so is a draft typed under a
//! question the agent asked.

use std::{fmt::Write as _, time::Duration};

use serde_json::json;
use stencil_acp::{ShellCommand, ShellLimits, acp};

use super::{App, Ui};
use crate::{
	model::{TermBuf, Tone, Tool, ToolStatus},
	transcript::now_ms,
	view::dock::Delivery,
};

/// What a command may use: its card keeps the last megabyte it printed.
const LIMITS: ShellLimits = ShellLimits { output: 1024 * 1024, time: Duration::from_mins(10) };
/// The end of its output the agent gets, as omp cuts it.
const SHARED: usize = 50 * 1024;

/// The user's commands: the one running, and what the agent hasn't got yet.
#[derive(Default)]
pub(super) struct Shell {
	running: Option<Running>,
	/// The commands the next prompt tells the agent about.
	owed:    Vec<String>,
	/// Those the last prompt did, until the agent takes it.
	sent:    Vec<String>,
	/// What was owed in the conversation set aside while another opens.
	aside:   Vec<String>,
}

/// A command under way.
struct Running {
	command: ShellCommand,
	/// What was typed after the `!`.
	line:    String,
	/// Its transcript entry.
	entry:   u64,
	started: u64,
	/// Its output is the user's alone.
	private: bool,
	/// Its age when the working row first showed it.
	age:     Option<i64>,
}

/// The command draft `text` runs and whether it stays private, when it is one.
pub(super) fn command(text: &str) -> Option<(&str, bool)> {
	let rest = text.trim_start().strip_prefix('!')?;
	Some(match rest.strip_prefix('!') {
		Some(rest) => (rest.trim(), true),
		None => (rest.trim(), false),
	})
}

/// What the agent is told of `line`, which printed `output`.
fn report(line: &str, output: &str, truncated: bool, how: &str) -> String {
	let cut = output.ceil_char_boundary(output.len().saturating_sub(SHARED));
	let output = output[cut..].trim_end();
	// Longer than any fence in it.
	let longest = output
		.split(|c| c != '`')
		.map(str::len)
		.max()
		.unwrap_or_default();
	let fence = "`".repeat(longest.max(2) + 1);
	let mut text = format!("{}\n{fence}sh\n{line}\n{fence}\n", crate::model::RAN);
	if output.is_empty() {
		text.push_str("It printed nothing.\n");
	} else {
		let what = if truncated || cut > 0 {
			"The end of its output"
		} else {
			"Its output"
		};
		let _ = write!(text, "{what}:\n{fence}\n{output}\n{fence}\n");
	}
	let _ = writeln!(text, "{how}");
	text
}

impl App {
	/// Whether the draft is a command: `Some(private)`.
	pub(super) fn shell_draft(&self) -> Option<bool> {
		if self.overlays.asks() || self.screen.child.is_some() {
			return None;
		}
		command(&self.draft.composer.text).map(|(_, private)| private)
	}

	/// Sends the draft: runs it when it is a command, else submits it for
	/// `delivery`.
	pub(super) fn send_draft(&mut self, ui: &mut Ui, delivery: Delivery) {
		if self.shell_draft().is_none() {
			return self.submit_draft(ui, delivery);
		}
		let draft = self.draft.composer.expand(&self.draft.composer.text);
		let Some((line, private)) = command(&draft).filter(|(line, _)| !line.is_empty()) else {
			return;
		};
		if self.shell.running.is_some() {
			return self.hint(stencil_i18n::tr!("app_shell.one_at_a_time"));
		}
		let line = line.to_owned();
		self.draft.composer.take();
		self.run_shell(line, private);
	}

	/// Runs the user's command `id` again; false when it is none of theirs.
	pub(super) fn rerun_shell(&mut self, id: &str) -> bool {
		let Some(input) = self.transcript.shell(id).map(|t| t.raw_input.clone()) else {
			return false;
		};
		let input = input.unwrap_or_default();
		let line = input["command"].as_str().unwrap_or_default().to_owned();
		self.run_alone(line, input["private"] == true);
		true
	}

	/// Runs `line` in the chat's folder, or says that one runs already.
	pub(super) fn run_alone(&mut self, line: String, private: bool) {
		if self.shell.running.is_some() {
			self.hint(stencil_i18n::tr!("app_shell.one_at_a_time"));
		} else {
			self.run_shell(line, private);
		}
	}

	/// Runs `line` in the chat's folder.
	fn run_shell(&mut self, line: String, private: bool) {
		let command = match ShellCommand::run(&line, &self.launch.cwd, LIMITS, &self.wake()) {
			Ok(command) => command,
			Err(error) => {
				self.transcript.notice(
					Tone::Error,
					stencil_i18n::tr!("app_shell.couldn_t_run", error = error.to_string()),
				);
				return;
			},
		};
		let started = now_ms();
		let mut tool = Tool::new(format!("shell-{started}"), started);
		"bash".clone_into(&mut tool.name);
		tool.kind = acp::ToolKind::Execute;
		tool.status = ToolStatus::Running;
		let mut input = json!({"command": line});
		if private {
			input["private"] = json!(true);
			input["description"] = json!(stencil_i18n::tr!("app_shell.only_you_see_this"));
		}
		tool.raw_input = Some(input);
		tool.term = Some(TermBuf { id: tool.id.clone(), ..TermBuf::default() });
		let entry = self.transcript.push_shell(tool);
		self.shell.running = Some(Running { command, line, entry, started, private, age: None });
	}

	/// Takes what the running command printed, and its end.
	pub(super) fn poll_shell(&mut self) {
		let Some(run) = &mut self.shell.running else {
			return;
		};
		if !run.command.poll() {
			return;
		}
		self.screen.dirty = true;
		let view = run.command.view();
		if view.running {
			let kept = self.transcript.update_shell(run.entry, |tool| {
				if let Some(term) = &mut tool.term {
					view.output.clone_into(&mut term.output);
				}
			});
			if !kept {
				self.shell.running = None;
			}
			return;
		}
		if let Some(run) = self.shell.running.take() {
			self.finish_shell(&run);
		}
	}

	/// Settles the card of `run`, which ended or, still running, is stopped
	/// here, and owes the agent its output.
	fn finish_shell(&mut self, run: &Running) {
		self.screen.dirty = true;
		let view = run.command.view();
		let timed_out = run.command.timed_out();
		let truncated = run.command.truncated();
		let kept = self.transcript.update_shell(run.entry, |tool| {
			let Some(term) = &mut tool.term else {
				return;
			};
			view.output.clone_into(&mut term.output);
			if truncated {
				let note = stencil_i18n::tr!("app_shell.only_its_end_is_kept");
				let _ = write!(term.output, "\n[Output truncated: {note}]");
			}
			term.exit = view.exit;
			term.ended = true;
			tool.took = Some(now_ms().saturating_sub(run.started));
			tool.status = match view.exit {
				Some(0) => ToolStatus::Done,
				None if !timed_out => ToolStatus::Cancelled,
				_ => ToolStatus::Error,
			};
			if timed_out {
				let ms = u64::try_from(LIMITS.time.as_millis()).unwrap_or(u64::MAX);
				tool
					.meta
					.insert("claudeCode".to_owned(), json!({"toolResponse": {"timedOutAfterMs": ms}}));
			}
		});
		// Its session gone, so is what the agent would be told of it.
		if kept && !run.private {
			let how = match view.exit {
				_ if timed_out => "It was stopped for running too long.".to_owned(),
				Some(code) => format!("Exit code: {code}"),
				None => "The user stopped it.".to_owned(),
			};
			let text = report(&run.line, view.output, truncated, &how);
			self.shell.owed.push(text);
		}
	}

	/// Stops the running command; false without one.
	pub(super) fn stop_shell(&self) -> bool {
		let running = self.shell.running.as_ref();
		if let Some(run) = running {
			run.command.kill();
		}
		running.is_some()
	}

	/// How long the running command had run when the working row first showed
	/// it.
	pub(super) fn shell_age(&mut self) -> Option<i64> {
		let run = self.shell.running.as_mut()?;
		Some(*run.age.get_or_insert_with(|| {
			i64::try_from(now_ms().saturating_sub(run.started)).unwrap_or(i64::MAX)
		}))
	}

	/// The commands run since the last prompt, for the agent alone, to go
	/// ahead of the prompt being sent.
	pub(super) fn take_shell(&mut self) -> Option<acp::ContentBlock> {
		self.shell.sent = std::mem::take(&mut self.shell.owed);
		if self.shell.sent.is_empty() {
			return None;
		}
		Some(acp::ContentBlock::Text(
			acp::TextContent::new(self.shell.sent.join("\n"))
				.annotations(acp::Annotations::new().audience(vec![acp::Role::Assistant])),
		))
	}

	/// The agent refused the prompt that carried them: the next one does,
	/// and the notes that went with it ([`super::notes`]) too.
	pub(super) fn keep_shell(&mut self) {
		let sent = std::mem::take(&mut self.shell.sent);
		self.owe_shell(sent);
		self.briefed = None;
	}

	/// The next prompt tells of `earlier` ahead of the commands run since.
	pub(super) fn owe_shell(&mut self, earlier: Vec<String>) {
		let newer = std::mem::replace(&mut self.shell.owed, earlier);
		self.shell.owed.extend(newer);
	}

	/// Another conversation is about to take this one's place: stops the
	/// running command, its card saying so, and sets aside what the agent is
	/// owed.
	pub(super) fn set_shell_aside(&mut self) {
		if let Some(mut run) = self.shell.running.take() {
			run.command.poll();
			self.finish_shell(&run);
		}
		self.shell.sent.clear();
		self.shell.aside = std::mem::take(&mut self.shell.owed);
	}

	/// Takes what [`Self::set_shell_aside`] did.
	pub(super) fn shell_aside(&mut self) -> Vec<String> {
		std::mem::take(&mut self.shell.aside)
	}

	/// The conversation on screen went, one whose agent is owed `owed` in its
	/// place: the commands run since went with their cards.
	pub(super) fn restore_shell(&mut self, owed: Vec<String>) {
		self.shell = Shell { owed, ..Shell::default() };
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_report_fences_output_that_has_fences_and_keeps_its_end() {
		let text = report("cat a.md", "```sh\nls\n```", false, "Exit code: 0");
		assert!(text.contains("````\n```sh\nls\n```\n````\n"), "{text}");
		let long = format!("first\n{}last", "é".repeat(SHARED));
		let text = report("x", &long, false, "Exit code: 1");
		assert!(text.contains("The end of its output") && text.contains("last"));
		assert!(!text.contains("first") && text.len() < SHARED + 500);
	}

	#[test]
	fn only_a_leading_bang_is_a_command() {
		assert_eq!(command("! git status "), Some(("git status", false)));
		assert_eq!(command("!!env"), Some(("env", true)));
		assert_eq!(command("wow! ls"), None);
	}
}
