//! Shell commands as blocks: what a host that draws each command with its
//! output as one block ([`Screen::command_at`]) needs to know of it.
//!
//! All of it is read when asked from the rows' `OSC 133` marks and the
//! prompt bars on them ([`crate::prompt_bar`]), which already follow their
//! lines through scrolling, resizes and snapshots; nothing is indexed here.
//! A command's line, exit status and duration come from the bars, so a shell
//! that sends none (Tern's native prompt off) tells only where its output is.

use std::ops::Range;

use super::{Screen, elide::OutputFold};
use crate::{cell::Prompt, prompt_bar::RowBar};

/// Rows from a prompt's first one searched for its command's output: more
/// than a command line takes, so a prompt whose output lost its mark costs a
/// draw no walk through the scrollback.
const REACH: usize = 512;

/// A command the shell ran, by the prompt it ran at
/// ([`Screen::command_at`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandBlock<'a> {
	/// The command line, when the shell reported it to a prompt Tern draws.
	pub line:        Option<&'a str>,
	/// The range row its output starts on; `None` when it printed nothing.
	pub output:      Option<i64>,
	/// It is still running.
	pub running:     bool,
	/// Its exit status, once it finished at a prompt Tern draws.
	pub status:      Option<i32>,
	/// How long it ran (ms), when the shell says.
	pub duration_ms: Option<u64>,
	/// Whether its output is folded; `None` when it can't fold (too short,
	/// still running).
	pub fold:        Option<OutputFold>,
}

impl Screen {
	/// The range rows within `rows` a prompt starts on (`OSC 133;A`), top
	/// first: where one command's block ends and the next one's begins.
	/// Nothing on the alternate screen.
	pub fn prompt_rows(&self, rows: Range<i64>) -> impl Iterator<Item = i64> + '_ {
		(!self.alt_screen())
			.then_some(rows)
			.into_iter()
			.flatten()
			.filter(|&row| self.starts_prompt(row))
	}

	/// The command run at the prompt starting on range row `row`. `None` when
	/// no prompt starts there or no command ran at it (an empty line, the
	/// prompt taking input), and for a command whose output a surface shows
	/// (a lens block), which has controls of its own.
	#[must_use]
	pub fn command_at(&self, row: i64) -> Option<CommandBlock<'_>> {
		if self.alt_screen() || !self.starts_prompt(row) {
			return None;
		}
		let bar = self.line_at_range(row)?.bar.as_ref();
		let output = self.output_below(row);
		if output.is_some_and(|at| {
			self
				.line_at_range(at)
				.is_some_and(|line| line.surface.is_some())
		}) {
			return None;
		}
		let status = bar.and_then(RowBar::status);
		if output.is_none() && status.is_none() {
			return None;
		}
		let running = self.shell.command_running
			&& status.is_none()
			&& (bar.is_some_and(RowBar::live)
				|| output.is_some_and(|at| self.shell.command_row == Some(self.abs_of_range(at))));
		Some(CommandBlock {
			line: bar.and_then(|bar| bar.bar.command()),
			output,
			running,
			status,
			duration_ms: status.and_then(|_| self.bar_below(row)?.bar.shell_state()?.duration_ms),
			fold: output
				.filter(|_| !running)
				.and_then(|at| self.output_fold(at)),
		})
	}

	/// The whole text the command run at the prompt on range row `row`
	/// printed, folded lines included; `None` when it printed nothing
	/// ([`Screen::command_at`]).
	#[must_use]
	pub fn command_text(&self, row: i64) -> Option<String> {
		let output = self.command_at(row)?.output?;
		let text = self.whole_output(self.abs_of_range(output));
		(!text.trim().is_empty()).then_some(text)
	}

	/// Folds the output of the command run at the prompt on range row `row`
	/// to its first and last lines, however long outputs that fold by
	/// themselves are, or unfolds it. How it is now; `None` when it can't
	/// fold ([`CommandBlock::fold`]).
	pub fn toggle_command_fold(&mut self, row: i64) -> Option<OutputFold> {
		let command = self.command_at(row)?;
		command.fold?;
		self.toggle_output_fold(command.output?)
	}

	/// Whether a prompt starts on range row `row`.
	pub(super) fn starts_prompt(&self, row: i64) -> bool {
		self
			.line_at_range(row)
			.is_some_and(|line| line.prompt == Prompt::Start)
	}

	/// The range row the output of the command run at the prompt on range row
	/// `row` starts on.
	fn output_below(&self, row: i64) -> Option<i64> {
		(row + 1..self.rows as i64)
			.take(REACH)
			.map_while(|at| Some((at, self.line_at_range(at)?.prompt)))
			.take_while(|&(_, mark)| mark != Prompt::Start)
			.find_map(|(at, mark)| (mark == Prompt::Output).then_some(at))
	}

	/// The first prompt bar below range row `row`.
	fn bar_below(&self, row: i64) -> Option<&RowBar> {
		let abs = self.abs_of_range(row);
		let index = &self.shell.bar_index;
		index
			.get(index.partition_point(|&(at, _)| at <= abs))
			.map(|(_, bar)| bar)
			.or_else(|| {
				self
					.grid
					.iter()
					.skip(usize::try_from(row + 1).unwrap_or(0))
					.find_map(|line| line.bar.as_ref())
			})
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Config, Event};

	/// A 40×10 screen that can fold output, no length set for it to fold by
	/// itself.
	fn screen() -> Screen {
		let config = Config { scrollback_lines: 2000, fold_long_output: true, ..Config::default() };
		Screen::with_config(40, 10, config)
	}

	/// A prompt Tern draws, the last command line having taken `ms`.
	fn prompt(ms: Option<u64>) -> String {
		let ms = ms.map_or_default(|ms| format!(r#","duration_ms":{ms}"#));
		format!("\x1b_npp;s;{{\"status\":0{ms}}}\x1b\\\x1b]133;A\x07  \x1b]133;B\x07")
	}

	/// `line` entered at the prompt, printing `output` and still running.
	fn enter(line: &str, output: &str) -> String {
		let quoted = line
			.replace(' ', "\\ ")
			.replace('&', "\\&")
			.replace('|', "\\|");
		format!("{line}\r\n\x1b]133;C;cmdline={quoted}\x07{output}")
	}

	/// `1..=n`, a line each.
	fn lines(n: usize) -> String {
		(1..=n).map(|i| format!("{i}\r\n")).collect()
	}

	/// The range rows of every prompt.
	fn prompts(s: &Screen) -> Vec<i64> {
		s.prompt_rows(-(s.history_len() as i64)..i64::from(s.rows()))
			.collect()
	}

	/// Every prompt's command: its line, status and duration.
	fn all(s: &Screen) -> Vec<Option<(Option<String>, Option<i32>, Option<u64>)>> {
		prompts(s)
			.into_iter()
			.map(|row| {
				let c = s.command_at(row)?;
				Some((c.line.map(str::to_owned), c.status, c.duration_ms))
			})
			.collect()
	}

	#[test]
	fn commands_keep_their_line_status_and_duration_through_scrolling_resizes_and_a_restore() {
		let mut s = screen();
		s.feed(prompt(None).as_bytes());
		s.feed(enter("echo a | cat && echo b", "a\r\nb\r\n\x1b]133;D;0\x07").as_bytes());
		s.feed(prompt(Some(1400)).as_bytes());
		// Nothing printed: the next prompt starts where the output would.
		s.feed(enter("false", "\x1b]133;D;1\x07").as_bytes());
		s.feed(prompt(Some(3)).as_bytes());
		// An empty line runs nothing.
		s.feed(format!("\r\n{}", prompt(None)).as_bytes());
		s.feed(enter("seq 30", &format!("{}\x1b]133;D;0\x07", lines(30))).as_bytes());
		s.feed(prompt(Some(20)).as_bytes());
		let command = |line: &str, status, ms| Some((Some(line.to_owned()), Some(status), Some(ms)));
		let want = [
			command("echo a | cat && echo b", 0, 1400),
			command("false", 1, 3),
			None,
			command("seq 30", 0, 20),
			None,
		];
		assert_eq!(all(&s), want);
		let rows = prompts(&s);
		assert_eq!(s.command_text(rows[0]).as_deref(), Some("a\nb\n"));
		assert_eq!(s.command_text(rows[1]), None, "it printed nothing");
		s.resize(12, 6);
		assert_eq!(all(&s), want, "narrower");
		s.resize(40, 10);
		let mut restored = Screen::restore(&s.save_bare(), Config::default()).expect("a snapshot");
		restored
			.restore_history(&s.save_history())
			.expect("a scrollback");
		assert_eq!(all(&restored), want, "restored");
	}

	#[test]
	fn without_a_native_prompt_only_the_output_is_known() {
		let mut s = screen();
		s.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
		s.feed(enter("ls", "one\r\n").as_bytes());
		let running = s.command_at(0).expect("a command");
		assert!(running.running);
		assert_eq!((running.line, running.status, running.output), (None, None, Some(1)));
		s.feed(b"\x1b]133;D;2\x07\x1b]133;A\x07$ \x1b]133;B\x07");
		let ended = s.command_at(0).expect("a command");
		assert!(!ended.running);
		assert_eq!(s.command_text(0).as_deref(), Some("one\n"));
		assert_eq!(s.command_at(1), None, "its output isn't a prompt");
		assert_eq!(s.command_at(2), None, "nothing ran at the live prompt");
	}

	#[test]
	fn an_output_folds_on_request_and_keeps_its_text_and_the_commands_after_it() {
		let mut s = screen();
		s.feed(prompt(None).as_bytes());
		s.feed(enter("seq 60", &lines(60)).as_bytes());
		let first = prompts(&s)[0];
		let running = s.command_at(first).expect("a command");
		assert!(running.running);
		assert_eq!(running.fold, None, "it may print more");
		s.feed(format!("\x1b]133;D;0\x07{}", prompt(Some(5))).as_bytes());
		s.feed(enter("seq 15", &format!("{}\x1b]133;D;0\x07", lines(15))).as_bytes());
		s.feed(prompt(Some(6)).as_bytes());
		s.feed(enter("sleep 9", "").as_bytes());
		s.take_events();
		let (before, commands) = (s.scrollback_text(), all(&s));
		let rows = prompts(&s);
		assert_eq!(s.command_at(rows[1]).and_then(|c| c.fold), None, "too short");
		assert_eq!(s.toggle_command_fold(rows[1]), None);
		assert_eq!(s.command_at(rows[0]).and_then(|c| c.fold), Some(OutputFold::Open));

		assert_eq!(s.toggle_command_fold(rows[0]), Some(OutputFold::Folded));
		let folded = prompts(&s);
		assert!(folded[0] > rows[0], "lines left: {rows:?} to {folded:?}");
		assert_eq!(all(&s), commands);
		assert!(s.command_at(folded[2]).is_some_and(|c| c.running), "still the running one");
		let text = s.command_text(folded[0]).expect("its output");
		assert_eq!(text.lines().count(), 60);
		assert_eq!(s.command_at(folded[0]).and_then(|c| c.fold), Some(OutputFold::Folded));

		assert_eq!(s.toggle_command_fold(folded[0]), Some(OutputFold::Open));
		// The marker stays to fold it again.
		assert_eq!(prompts(&s), [rows[0] - 1, rows[1], rows[2]]);
		assert_eq!(all(&s), commands);
		let marker = |line: &&str| !line.starts_with('▾');
		assert!(
			s.scrollback_text()
				.lines()
				.filter(marker)
				.eq(before.lines()),
			"every line is back"
		);
		assert!(
			!s.take_events()
				.iter()
				.any(|e| matches!(e, Event::CommandFinished { .. })),
			"folding ends no command"
		);
	}
}
