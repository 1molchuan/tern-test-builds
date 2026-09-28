//! Escape-sequence dispatch: the `vte::Perform` side of [`Screen`].

use vte::{Params, Perform};

use super::{Charset, Screen};
use crate::cell::{Attrs, Cell, Color, Pen};

/// Longest title kept from OSC 0/2, in bytes.
const MAX_TITLE: usize = 4096;

/// The `i`-th parameter's first value (0 when absent).
fn arg(params: &Params, i: usize) -> u16 {
	params.iter().nth(i).map_or(0, |p| p[0])
}

/// The `i`-th parameter as a count or 1-based position: absent or 0 mean 1.
fn count(params: &Params, i: usize) -> usize {
	usize::from(arg(params, i).max(1))
}

/// Clamps a parameter to a color channel or palette index.
fn byte(value: u16) -> u8 {
	u8::try_from(value).unwrap_or(u8::MAX)
}

/// Parses an extended color (`38`/`48`) whose selector is `first`: either
/// colon subparameters in `first` or the following semicolon parameters.
fn extended_color<'a>(first: &[u16], rest: &mut impl Iterator<Item = &'a [u16]>) -> Option<Color> {
	if first.len() > 1 {
		return match first[1..] {
			[5, index, ..] => Some(Color::Indexed(byte(index))),
			[2, _, r, g, b, ..] | [2, r, g, b] => Some(Color::Rgb(byte(r), byte(g), byte(b))),
			_ => None,
		};
	}
	match rest.next()?.first()? {
		5 => Some(Color::Indexed(byte(*rest.next()?.first()?))),
		2 => {
			let mut channel = || rest.next().and_then(|p| p.first().copied()).map(byte);
			Some(Color::Rgb(channel()?, channel()?, channel()?))
		},
		_ => None,
	}
}

/// Applies SGR parameters to `pen`.
fn apply_sgr(pen: &mut Pen, params: &Params) {
	if params.is_empty() {
		*pen = Pen::default();
		return;
	}
	let mut iter = params.iter();
	while let Some(param) = iter.next() {
		match param[0] {
			0 => *pen = Pen::default(),
			1 => pen.attrs.insert(Attrs::BOLD),
			2 => pen.attrs.insert(Attrs::DIM),
			3 => pen.attrs.insert(Attrs::ITALIC),
			4 if param.get(1) == Some(&0) => pen.attrs.remove(Attrs::UNDERLINE),
			4 | 21 => pen.attrs.insert(Attrs::UNDERLINE),
			7 => pen.attrs.insert(Attrs::INVERSE),
			8 => pen.attrs.insert(Attrs::HIDDEN),
			9 => pen.attrs.insert(Attrs::STRIKE),
			22 => {
				pen.attrs.remove(Attrs::BOLD);
				pen.attrs.remove(Attrs::DIM);
			},
			23 => pen.attrs.remove(Attrs::ITALIC),
			24 => pen.attrs.remove(Attrs::UNDERLINE),
			27 => pen.attrs.remove(Attrs::INVERSE),
			28 => pen.attrs.remove(Attrs::HIDDEN),
			29 => pen.attrs.remove(Attrs::STRIKE),
			n @ 30..=37 => pen.fg = Color::Indexed((n - 30) as u8),
			38 => pen.fg = extended_color(param, &mut iter).unwrap_or(pen.fg),
			39 => pen.fg = Color::Default,
			n @ 40..=47 => pen.bg = Color::Indexed((n - 40) as u8),
			48 => pen.bg = extended_color(param, &mut iter).unwrap_or(pen.bg),
			49 => pen.bg = Color::Default,
			58 => {
				extended_color(param, &mut iter);
			},
			n @ 90..=97 => pen.fg = Color::Indexed((n - 90 + 8) as u8),
			n @ 100..=107 => pen.bg = Color::Indexed((n - 100 + 8) as u8),
			_ => {},
		}
	}
}

impl Screen {
	/// HT: advances to the `n`-th next tab stop (or the last column).
	fn tab(&mut self, n: usize) {
		for _ in 0..n {
			let next = (self.cursor.col + 1..self.cols).find(|&col| self.tabs[col]);
			self.cursor.col = next.unwrap_or(self.cols - 1);
		}
		self.cursor.wrap_pending = false;
	}

	/// CBT: moves back `n` tab stops (or to column 0).
	fn back_tab(&mut self, n: usize) {
		for _ in 0..n {
			let prev = (0..self.cursor.col).rev().find(|&col| self.tabs[col]);
			self.cursor.col = prev.unwrap_or(0);
		}
		self.cursor.wrap_pending = false;
	}

	/// ED: erases part of the display.
	fn erase_display(&mut self, mode: u16) {
		let (row, col) = (self.cursor.row, self.cursor.col);
		match mode {
			0 => {
				self.erase(row, col, self.cols);
				self.grid[row].wrapped = false;
				self.erase_rows(row + 1, self.rows);
			},
			1 => {
				self.erase_rows(0, row);
				self.erase(row, 0, col + 1);
			},
			2 => self.erase_rows(0, self.rows),
			3 => {
				self.history.clear();
				self.offset = 0;
			},
			_ => {},
		}
	}

	/// EL: erases part of the cursor row.
	fn erase_line(&mut self, mode: u16) {
		let (row, col) = (self.cursor.row, self.cursor.col);
		match mode {
			0 => {
				self.erase(row, col, self.cols);
				self.grid[row].wrapped = false;
			},
			1 => self.erase(row, 0, col + 1),
			2 => {
				self.erase(row, 0, self.cols);
				self.grid[row].wrapped = false;
			},
			_ => {},
		}
	}

	/// IL (`insert`) / DL: inserts or deletes `n` rows at the cursor inside
	/// the scroll region.
	fn insert_delete_lines(&mut self, n: usize, insert: bool) {
		let row = self.cursor.row;
		if row < self.top || row > self.bottom {
			return;
		}
		if insert {
			self.scroll_down(row, self.bottom, n);
		} else {
			self.scroll_up(row, self.bottom, n, false);
		}
		self.goto(row, 0);
	}

	/// DECSTBM: sets the scroll region and homes the cursor.
	fn set_region(&mut self, params: &Params) {
		let top = count(params, 0) - 1;
		let bottom = match arg(params, 1) {
			0 => self.rows,
			n => usize::from(n).min(self.rows),
		} - 1;
		if top < bottom {
			self.top = top;
			self.bottom = bottom;
			self.goto_origin(0, 0);
		}
	}

	/// DECSET / DECRST for one private mode.
	fn set_private_mode(&mut self, mode: u16, on: bool) {
		match mode {
			1 => self.modes.app_cursor = on,
			6 => {
				self.modes.origin = on;
				self.goto_origin(0, 0);
			},
			7 => self.modes.autowrap = on,
			25 => self.modes.show_cursor = on,
			47 | 1047 if on => self.enter_alt(mode == 1047),
			47 | 1047 => self.exit_alt(),
			1048 if on => self.save_cursor(),
			1048 => self.restore_cursor(),
			1049 if on => {
				self.save_cursor();
				self.enter_alt(true);
			},
			1049 => {
				self.exit_alt();
				self.restore_cursor();
			},
			2004 => self.modes.bracketed_paste = on,
			_ => {},
		}
	}

	/// DSR: reports status or the cursor position.
	fn device_status(&mut self, kind: u16) {
		match kind {
			5 => self.replies.extend_from_slice(b"\x1b[0n"),
			6 => {
				let row = if self.modes.origin {
					self.cursor.row - self.top
				} else {
					self.cursor.row
				};
				let reply = format!("\x1b[{};{}R", row + 1, self.cursor.col + 1);
				self.replies.extend_from_slice(reply.as_bytes());
			},
			_ => {},
		}
	}

	/// REP: repeats the last printed character `n` times.
	fn repeat(&mut self, n: usize) {
		if let Some(c) = self.last_char {
			for _ in 0..n.min(self.cols * self.rows) {
				self.print_char(c);
			}
		}
	}

	/// DECALN: fills the screen with `E`.
	fn alignment_test(&mut self) {
		for line in &mut self.grid {
			line.cells.fill(Cell { ch: 'E', ..Cell::default() });
			line.wrapped = false;
		}
		self.top = 0;
		self.bottom = self.rows - 1;
		self.goto(0, 0);
	}

	/// Plain CSI sequences (no intermediates).
	fn csi_plain(&mut self, params: &Params, action: char) {
		let (row, col) = (self.cursor.row, self.cursor.col);
		let n = count(params, 0);
		match action {
			'@' => self.insert_blanks(n),
			'A' => {
				let min = if row >= self.top { self.top } else { 0 };
				self.goto(row.saturating_sub(n).max(min), col);
			},
			'B' | 'e' => {
				let max = if row <= self.bottom {
					self.bottom
				} else {
					self.rows - 1
				};
				self.goto((row + n).min(max), col);
			},
			'C' | 'a' => self.goto(row, col + n),
			'D' => self.goto(row, col.saturating_sub(n)),
			'E' => {
				let max = if row <= self.bottom {
					self.bottom
				} else {
					self.rows - 1
				};
				self.goto((row + n).min(max), 0);
			},
			'F' => {
				let min = if row >= self.top { self.top } else { 0 };
				self.goto(row.saturating_sub(n).max(min), 0);
			},
			'G' | '`' => self.goto(row, n - 1),
			'H' | 'f' => self.goto_origin(n - 1, count(params, 1) - 1),
			'I' => self.tab(n),
			'J' => self.erase_display(arg(params, 0)),
			'K' => self.erase_line(arg(params, 0)),
			'L' => self.insert_delete_lines(n, true),
			'M' => self.insert_delete_lines(n, false),
			'P' => self.delete_chars(n),
			'S' => self.scroll_up(self.top, self.bottom, n, true),
			'T' if params.iter().count() <= 1 => self.scroll_down(self.top, self.bottom, n),
			'X' => self.erase(row, col, col + n),
			'Z' => self.back_tab(n),
			'b' => self.repeat(n),
			'c' if arg(params, 0) == 0 => self.replies.extend_from_slice(b"\x1b[?62;22c"),
			'd' => self.goto_origin(n - 1, col),
			'g' => match arg(params, 0) {
				0 => self.tabs[col] = false,
				3 => self.tabs.fill(false),
				_ => {},
			},
			'h' | 'l' => {
				if params.iter().any(|p| p[0] == 4) {
					self.modes.insert = action == 'h';
				}
			},
			'm' => apply_sgr(&mut self.cursor.pen, params),
			'n' => self.device_status(arg(params, 0)),
			'r' => self.set_region(params),
			's' => self.save_cursor(),
			'u' => self.restore_cursor(),
			_ => {},
		}
	}
}

impl Perform for Screen {
	fn print(&mut self, c: char) {
		self.print_char(c);
	}

	fn execute(&mut self, byte: u8) {
		match byte {
			0x08 => {
				let col = self.cursor.col.saturating_sub(1);
				self.goto(self.cursor.row, col);
			},
			0x09 => self.tab(1),
			0x0a..=0x0c => self.linefeed(),
			0x0d => {
				self.cursor.col = 0;
				self.cursor.wrap_pending = false;
			},
			0x0e => self.shift = 1,
			0x0f => self.shift = 0,
			_ => {},
		}
	}

	fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
		if let [b"0" | b"2", rest @ ..] = params {
			let mut title = rest.join(&b';');
			title.truncate(MAX_TITLE);
			self.title = String::from_utf8_lossy(&title).into_owned();
		}
	}

	fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
		if ignore {
			return;
		}
		match (intermediates, action) {
			([], _) => self.csi_plain(params, action),
			([b'?'], 'h' | 'l') => {
				for mode in params {
					self.set_private_mode(mode[0], action == 'h');
				}
			},
			([b'?'], 'J') => self.erase_display(arg(params, 0)),
			([b'?'], 'K') => self.erase_line(arg(params, 0)),
			([b'>'], 'c') => self.replies.extend_from_slice(b"\x1b[>0;0;0c"),
			([b'!'], 'p') => self.soft_reset(),
			_ => {},
		}
	}

	fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
		if ignore {
			return;
		}
		match (intermediates, byte) {
			([], b'7') => self.save_cursor(),
			([], b'8') => self.restore_cursor(),
			([], b'D') => self.linefeed(),
			([], b'E') => {
				self.linefeed();
				self.cursor.col = 0;
			},
			([], b'H') => self.tabs[self.cursor.col] = true,
			([], b'M') => self.reverse_index(),
			([], b'c') => self.full_reset(),
			([b'#'], b'8') => self.alignment_test(),
			([set @ (b'(' | b')')], designation) => {
				let charset = if designation == b'0' {
					Charset::LineDrawing
				} else {
					Charset::Ascii
				};
				self.charsets[usize::from(*set == b')')] = charset;
			},
			_ => {},
		}
	}
}
