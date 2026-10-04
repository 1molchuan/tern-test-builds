//! Prompt bars ([`crate::prompt_bar`]): the information line of a shell
//! prompt, which the terminal draws natively in a block above the prompt's
//! input line. A bar is stored on the row below it (`Line::bar`), which
//! keeps its own text, and moves with that row. Bars belong to the main
//! screen; the alternate screen's rows never carry one.
//!
//! Rows in the scrollback are packed, so the scrollback's bars are indexed
//! on the side (`bar_index`, absolute line numbers oldest first, like the
//! surface anchors) and kept in step by every path that moves lines in or
//! out of it; bars in the grid are found by scanning its rows. At most one
//! bar is live: the one of the prompt the shell shows now.

use std::collections::VecDeque;

use super::Screen;
use crate::{
	cell::Line,
	prompt_bar::{Message, RowBar},
};

impl Screen {
	/// The prompt bar drawn above visible row `row` (honoring the scroll
	/// offset, like [`Screen::runs`]); `None` for a row without one and
	/// while the alternate screen is shown.
	#[must_use]
	pub fn prompt_bar(&self, row: u16) -> Option<RowBar> {
		if self.alt_screen() {
			return None;
		}
		self.visible_line(usize::from(row))?.bar.clone()
	}

	/// Every prompt bar of the main buffer, oldest first, with the range row
	/// it is drawn above (like [`Screen::anchors`]: a grid row at offset 0,
	/// negative for the scrollback). Nothing while the alternate screen is
	/// active. Costs a pass over the grid's rows and the bars, not over the
	/// scrollback.
	#[must_use]
	pub fn prompt_bars(&self) -> Vec<(i64, RowBar)> {
		if self.alt_screen() {
			return Vec::new();
		}
		let mut out: Vec<(i64, RowBar)> = self
			.bar_index
			.iter()
			.map(|(abs, bar)| (abs.wrapping_sub(self.pushed).cast_signed(), bar.clone()))
			.collect();
		for (row, line) in self.grid.iter().enumerate() {
			if let Some(bar) = &line.bar {
				out.push((i64::try_from(row).unwrap_or(i64::MAX), bar.clone()));
			}
		}
		out
	}

	/// An `APC npp;…` string: `inner` is what follows `npp;`. Ignored when
	/// malformed and on the alternate screen.
	pub(super) fn prompt_bar_apc(&mut self, inner: &[u8]) {
		if self.alt_screen() {
			return;
		}
		match Message::parse(inner) {
			Some(Message::Bar(bar)) => {
				let row = self.cursor.row;
				// A bar for another row: the live prompt was abandoned.
				if !self.grid[row].bar.as_ref().is_some_and(|bar| bar.live) {
					self.end_live_bar();
				}
				self.grid[row].bar = Some(RowBar { bar, live: true });
			},
			Some(Message::Update(bar)) => self.edit_live_bar(|slot| {
				if let Some(live) = slot {
					live.bar = bar;
				}
			}),
			None => {},
		}
	}

	/// The live bar's prompt is over (a command starts, or another prompt
	/// replaced it): an ephemeral bar goes, any other stays as a past bar.
	pub(super) fn end_live_bar(&mut self) {
		self.edit_live_bar(|slot| {
			if let Some(bar) = slot {
				if bar.bar.ephemeral {
					*slot = None;
				} else {
					bar.live = false;
				}
			}
		});
	}

	/// Runs `edit` on the bar slot of the row carrying the live bar, in the
	/// main buffer's grid or its scrollback; nothing without a live bar.
	fn edit_live_bar(&mut self, edit: impl FnOnce(&mut Option<RowBar>)) {
		let is_live = |line: &Line| line.bar.as_ref().is_some_and(|bar| bar.live);
		let grid = self.main_stash.as_mut().unwrap_or(&mut self.grid);
		if let Some(line) = grid.iter_mut().find(|line| is_live(line)) {
			edit(&mut line.bar);
			return;
		}
		let Some(at) = self.bar_index.iter().rposition(|(_, bar)| bar.live) else {
			return;
		};
		let (abs, bar) = self.bar_index[at].clone();
		let mut slot = Some(bar);
		edit(&mut slot);
		let oldest = self.pushed - self.history.len() as u64;
		if let Ok(index) = usize::try_from(abs - oldest)
			&& let Some(line) = self.history.get_mut(index)
		{
			line.bar.clone_from(&slot);
		}
		match slot {
			Some(bar) => self.bar_index[at].1 = bar,
			None => {
				self.bar_index.remove(at);
			},
		}
	}

	/// A line entered the scrollback as its newest, absolute line `abs`.
	pub(super) fn bar_line_pushed(&mut self, abs: u64, line: &Line) {
		if let Some(bar) = &line.bar {
			self.bar_index.push_back((abs, bar.clone()));
		}
	}

	/// Lines left either end of the scrollback: their bars leave the index.
	pub(super) fn bar_index_trim(&mut self) {
		// Every evicted line comes here: most outputs have no bars at all.
		if self.bar_index.is_empty() {
			return;
		}
		let oldest = self.pushed - self.history.len() as u64;
		while self.bar_index.front().is_some_and(|(abs, _)| *abs < oldest) {
			self.bar_index.pop_front();
		}
		while self
			.bar_index
			.back()
			.is_some_and(|(abs, _)| *abs >= self.pushed)
		{
			self.bar_index.pop_back();
		}
	}

	/// The scrollback was cleared.
	pub(super) fn bar_history_cleared(&mut self) {
		self.bar_index.clear();
	}

	/// The scrollback was rebuilt (a resize) with `bars` (index among its
	/// lines, bar): re-index it.
	pub(super) fn bar_history_rebuilt(&mut self, bars: Vec<(usize, RowBar)>) {
		let base = self.pushed - self.history.len() as u64;
		self.bar_index = bars
			.into_iter()
			.map(|(i, bar)| (base + i as u64, bar))
			.collect();
	}

	/// `added` older lines are about to go before the scrollback, whose
	/// lines' absolute numbers then move up by that: their bars (`older`, by
	/// index among them) go before the indexed ones.
	pub(super) fn bar_history_prepending(&mut self, added: u64, mut older: VecDeque<(u64, RowBar)>) {
		for (abs, _) in &mut self.bar_index {
			*abs += added;
		}
		let base = self.pushed - self.history.len() as u64;
		for (abs, _) in &mut older {
			*abs += base;
		}
		older.append(&mut self.bar_index);
		self.bar_index = older;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::Config;

	/// OSC 133;C: the command starts.
	const C: &str = "\x1b]133;C\x07";

	/// A `b` message showing a native bar whose only segment reads `dir`.
	fn bar(dir: &str) -> String {
		format!("\x1b_npp;b;{}\x1b\\", payload(dir, false))
	}

	/// [`bar`] for an ephemeral bar.
	fn ephemeral(dir: &str) -> String {
		format!("\x1b_npp;b;{}\x1b\\", payload(dir, true))
	}

	/// A `u` message with [`bar`]'s payload.
	fn update(dir: &str) -> String {
		format!("\x1b_npp;u;{}\x1b\\", payload(dir, false))
	}

	/// [`update`] for an ephemeral bar.
	fn ephemeral_update(dir: &str) -> String {
		format!("\x1b_npp;u;{}\x1b\\", payload(dir, true))
	}

	/// A native bar payload whose only segment reads `dir`.
	fn payload(dir: &str, ephemeral: bool) -> String {
		format!(r#"{{"v":1,"ephemeral":{ephemeral},"left":[{{"k":"dir","t":[{{"t":"{dir}"}}]}}]}}"#)
	}

	/// The directory a bar shows and whether it is live.
	fn seen(bar: &RowBar) -> (String, bool) {
		let crate::prompt_bar::BarLook::Native { left, .. } = &bar.bar.look else {
			panic!("a native bar");
		};
		(left[0].spans[0].text.clone(), bar.live)
	}

	/// What the bar above visible row `row` shows, if any.
	fn shown(s: &Screen, row: u16) -> Option<(String, bool)> {
		s.prompt_bar(row).as_ref().map(seen)
	}

	/// Every bar with its range row, directory and liveness.
	fn all(s: &Screen) -> Vec<(i64, String, bool)> {
		s.prompt_bars()
			.iter()
			.map(|(row, bar)| {
				let (dir, live) = seen(bar);
				(*row, dir, live)
			})
			.collect()
	}

	/// `(row, dir, live)` for [`all`].
	fn at(row: i64, dir: &str, live: bool) -> (i64, String, bool) {
		(row, dir.into(), live)
	}

	/// Visible row `row` as text.
	fn text(s: &Screen, row: u16) -> String {
		s.runs(row).into_iter().map(|run| run.text).collect()
	}

	/// Range row `row` as text, without trailing blanks.
	fn line_text(s: &Screen, row: i64) -> String {
		let line = s.line_at_range(row).expect("a row");
		let text: String = line
			.cells()
			.iter()
			.filter(|c| c.ch() != '\0')
			.map(|c| c.ch())
			.collect();
		text.trim_end().to_owned()
	}

	/// Whether no row of the main buffer, scrollback included, carries a
	/// bar (the index could miss one).
	fn no_rows_with_bars(s: &Screen) -> bool {
		(-(s.history_len() as i64)..i64::from(s.rows()))
			.all(|row| s.line_at_range(row).is_none_or(|line| line.bar.is_none()))
	}

	/// A `cols`×`rows` screen fed `input`.
	fn screen(cols: u16, rows: u16, input: &str) -> Screen {
		let mut s = Screen::new(cols, rows);
		s.feed(input.as_bytes());
		s
	}

	/// A zsh-like prompt: the mark, the bar message `bar`, then `❯ ` on the
	/// same (input) line.
	fn prompt(bar: &str) -> String {
		format!("\x1b]133;A\x07{bar}❯ ")
	}

	#[test]
	fn a_bar_goes_above_the_cursor_row_which_keeps_its_text() {
		let s = screen(20, 4, &format!("out\r\n{}", prompt(&bar("~/a"))));
		assert_eq!(all(&s), [at(1, "~/a", true)]);
		assert_eq!(shown(&s, 1), Some(("~/a".into(), true)));
		assert_eq!(shown(&s, 0), None);
		assert_eq!(text(&s, 1), "❯ ");
		assert!(s.scrollback_text().starts_with("out\n❯"));
		let s = screen(20, 4, "\x1b_npp;b;nope\x1b\\\x1b_npp;x;{}\x1b\\");
		assert!(s.prompt_bars().is_empty());
	}

	#[test]
	fn a_redraw_replaces_the_live_bar_and_updates_reach_it_until_the_command_starts() {
		let mut s = screen(20, 4, &prompt(&bar("~/a")));
		s.feed(format!("\r\x1b[K{}", prompt(&bar("~/b"))).as_bytes());
		assert_eq!(all(&s), [at(0, "~/b", true)]);
		s.feed(update("~/c").as_bytes());
		assert_eq!(all(&s), [at(0, "~/c", true)]);
		// Typing and redrawing the input line leave the bar alone.
		s.feed("ls -l\r\x1b[K❯ ls".as_bytes());
		assert_eq!(text(&s, 0), "❯ ls");
		assert_eq!(all(&s), [at(0, "~/c", true)]);
		// The command starts: the bar stays as a past one, updates stop.
		s.feed(format!("\r\n{C}out\r\n{}", update("~/d")).as_bytes());
		assert_eq!(all(&s), [at(0, "~/c", false)]);
		assert_eq!(text(&s, 1), "out");
		// Nothing to update without any bar.
		let s = screen(20, 3, &update("~/a"));
		assert!(s.prompt_bars().is_empty());
	}

	#[test]
	fn an_ephemeral_bar_goes_when_the_command_starts_before_its_output() {
		// The input line is on the last row: the output scrolls it into the
		// scrollback within the same feed.
		for (message, kept) in [(ephemeral("~/a"), vec![]), (bar("~/a"), vec![at(-2, "~/a", false)])]
		{
			let mut s = screen(20, 2, &format!("\r\n{}", prompt(&message)));
			s.feed(format!("ls\r\n{C}one\r\ntwo\r\nthree").as_bytes());
			assert_eq!(all(&s), kept);
			assert_eq!(line_text(&s, -2), "❯ ls");
			if kept.is_empty() {
				assert!(no_rows_with_bars(&s));
			}
		}
	}

	#[test]
	fn a_bar_on_another_row_ends_the_live_one() {
		// Ctrl-C: zsh leaves the typed line as it is and prompts below.
		let mut s = screen(20, 4, &prompt(&ephemeral("~/a")));
		s.feed(format!("abc\r\n{}", prompt(&ephemeral("~/b"))).as_bytes());
		assert_eq!(all(&s), [at(1, "~/b", true)]);
		assert_eq!(text(&s, 0), "❯ abc");
		let mut s = screen(20, 4, &prompt(&bar("~/a")));
		s.feed(format!("abc\r\n{}", prompt(&bar("~/b"))).as_bytes());
		assert_eq!(all(&s), [at(0, "~/a", false), at(1, "~/b", true)]);
		// A reset takes every bar with the text.
		s.feed(format!("\x1bc{}", update("~/c")).as_bytes());
		assert!(s.prompt_bars().is_empty());
	}

	#[test]
	fn erasing_keeps_a_bar_and_blanking_its_row_drops_it() {
		let mut s = screen(20, 3, &prompt(&bar("~/a")));
		s.feed(b"\r\x1b[K\x1b[2X\x1b[P\x1b[1K\x1b[J");
		assert_eq!(all(&s), [at(0, "~/a", true)]);
		s.feed(b"\x1b[2J");
		assert!(s.prompt_bars().is_empty());
		assert!(no_rows_with_bars(&s));
	}

	#[test]
	fn bars_scroll_into_the_scrollback_with_their_row() {
		let mut s = screen(20, 3, &format!("{}ls\r\n{C}", prompt(&bar("~/a"))));
		for i in 0..5 {
			s.feed(format!("line {i}\r\n").as_bytes());
		}
		assert_eq!(s.history_len(), 4);
		assert_eq!(all(&s), [at(-4, "~/a", false)]);
		assert_eq!((0..3).map(|row| shown(&s, row)).collect::<Vec<_>>(), [None, None, None]);
		s.scroll_display(4);
		assert_eq!(shown(&s, 0), Some(("~/a".into(), false)));
		assert_eq!(text(&s, 0), "❯ ls");
		// Pulled back into the grid (`CSI + T`), it is found there.
		s.feed(b"\x1b[3+T");
		assert_eq!(all(&s), [at(-1, "~/a", false)]);
		s.feed(b"\x1b[+T");
		assert_eq!(all(&s), [at(0, "~/a", false)]);
		assert_eq!(line_text(&s, 0), "❯ ls");
	}

	#[test]
	fn a_live_bar_in_the_scrollback_still_updates_and_ends() {
		// A long command scrolls its prompt's input line away, past a packed
		// page of the scrollback.
		for ephemeral_bar in [false, true] {
			let (message, update) = if ephemeral_bar {
				(ephemeral("~/a"), ephemeral_update("~/b"))
			} else {
				(bar("~/a"), update("~/b"))
			};
			let mut s = screen(20, 2, &prompt(&message));
			s.feed(b"for x in a b\r\n");
			for _ in 0..300 {
				s.feed(b"> x\r\n");
			}
			s.feed(update.as_bytes());
			let row = -(s.history_len() as i64);
			assert_eq!(all(&s), [at(row, "~/b", true)]);
			// Snapshots keep which bar is live.
			let mut copy = Screen::restore(&s.save(), Config::default()).expect("restores");
			copy
				.restore_history(&s.save_history())
				.expect("restores history");
			assert_eq!(all(&copy), all(&s));
			for s in [&mut s, &mut copy] {
				s.feed(format!("> done\r\n{C}").as_bytes());
				if ephemeral_bar {
					assert!(s.prompt_bars().is_empty());
					assert!(no_rows_with_bars(s));
				} else {
					assert_eq!(all(s), [at(row - 1, "~/b", false)]);
					let line = s.line_at_range(row - 1).expect("the input line");
					assert_eq!(line.bar.as_ref().map(|bar| bar.live), Some(false));
				}
				assert_eq!(line_text(s, row - 1), "❯ for x in a b");
			}
		}
	}

	#[test]
	fn the_alternate_screen_shows_no_bars_and_takes_none() {
		let mut s = screen(20, 3, &prompt(&bar("~/a")));
		s.feed(format!("\x1b[?1049h{}", bar("~/vim")).as_bytes());
		assert!(s.prompt_bars().is_empty());
		assert_eq!(shown(&s, 0), None);
		s.feed(b"\x1b[?1049l");
		assert_eq!(all(&s), [at(0, "~/a", true)]);
	}

	#[test]
	fn bars_travel_with_their_row_through_resizes() {
		let mut s = screen(
			20,
			4,
			&format!("{}ls -la src\r\n{C}out\r\n{}vim", prompt(&bar("~/a")), prompt(&bar("~/b"))),
		);
		for (cols, rows) in [(8, 4), (30, 4), (8, 3), (20, 4)] {
			s.resize(cols, rows);
			let bars = all(&s);
			let seen: Vec<(&str, bool)> = bars
				.iter()
				.map(|(_, dir, live)| (dir.as_str(), *live))
				.collect();
			assert_eq!(seen, [("~/a", false), ("~/b", true)], "at {cols}x{rows}");
			// The current prompt stays put: its bar is above the cursor's
			// input line, which keeps its text.
			assert_eq!(bars[1].0, s.cursor.row as i64, "at {cols}x{rows}");
			assert_eq!(line_text(&s, bars[1].0), "❯ vim", "at {cols}x{rows}");
			// The earlier one rewraps: its bar stays on the first row.
			let first = line_text(&s, bars[0].0);
			if cols == 8 {
				assert_eq!(first, "❯ ls -la", "at {cols}x{rows}");
				assert_eq!(line_text(&s, bars[0].0 + 1), " src", "at {cols}x{rows}");
			} else {
				assert_eq!(first, "❯ ls -la src", "at {cols}x{rows}");
			}
		}
	}

	#[test]
	fn a_bar_continuing_a_long_line_goes_to_its_first_row_in_the_scrollback() {
		let mut s = screen(
			10,
			3,
			&format!(
				"{}\r\n{}ls\r\n{C}out\r\n{}vim",
				"x".repeat(25),
				prompt(&bar("~/a")),
				prompt(&bar("~/b"))
			),
		);
		// The `ls` prompt's row continues the long line: rewrapped five wide
		// and three high, that line's first row has gone to the new
		// scrollback by the time the bar's row is reached.
		s.history
			.get_mut(2)
			.expect("the long line's last row")
			.wrapped = true;
		s.resize(5, 3);
		let bars = all(&s);
		let seen: Vec<(&str, bool)> = bars
			.iter()
			.map(|(_, dir, live)| (dir.as_str(), *live))
			.collect();
		assert_eq!(seen, [("~/a", false), ("~/b", true)]);
		let first = bars[0].0;
		assert_eq!(first, -(s.history_len() as i64), "the oldest line");
		assert_eq!(line_text(&s, first), "xxxxx");
		assert!(
			s.line_at_range(first)
				.is_some_and(|line| line.bar.is_some())
		);
	}

	#[test]
	fn bars_round_trip_snapshots_and_the_packed_scrollback() {
		let mut s = screen(20, 3, &format!("{}ls\r\n{C}", prompt(&bar("~/a"))));
		// Past a page of scrollback, so the earlier bar's row is packed.
		for i in 0..400 {
			s.feed(format!("line {i}\r\n").as_bytes());
		}
		s.feed(prompt(&ephemeral("~/b")).as_bytes());
		let expected = all(&s);
		assert_eq!(expected.len(), 2);
		let mut copy = Screen::restore(&s.save(), Config::default()).expect("restores");
		copy
			.restore_history(&s.save_history())
			.expect("restores history");
		assert_eq!(all(&copy), expected);
		// The restored live bar is still the one updates reach, and it goes
		// when its command starts.
		copy.feed(ephemeral_update("~/c").as_bytes());
		assert_eq!(all(&copy), [expected[0].clone(), at(expected[1].0, "~/c", true)]);
		// (Its line feed scrolls the screen by a row.)
		copy.feed(format!("ls\r\n{C}").as_bytes());
		assert_eq!(all(&copy), [at(expected[0].0 - 1, "~/a", false)]);
	}
}
