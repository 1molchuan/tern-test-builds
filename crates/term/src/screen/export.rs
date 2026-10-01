//! The screen as a document: plain text, HTML or ANSI text, for captures
//! (a session daemon's `Capture`, which scripts read instead of pixels).
//!
//! A capture covers the active screen's rows, under the scrollback when
//! asked (the alternate screen has none). Rows a program wrapped join into
//! their logical line, trailing blanks are trimmed and the empty lines below
//! the last written one are left out. A lens block's anchor row reads as the
//! block's output: its lines as a terminal shows them for text and HTML, its
//! raw bytes for ANSI.

use std::fmt::Write as _;

use stencil_color::Rgb8;

use super::{Screen, history::write_sgr};
use crate::{
	cell::{Attrs, Cell, Color, Line, Pen, Style, Underline},
	surface::{SurfaceId, SurfaceMode},
};

/// How [`Screen::capture`] writes the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CaptureFormat {
	/// The characters only.
	Text,
	/// A `<pre>` with a `<span>` per run of styled cells, its colors inline
	/// as the screen's palette resolves them.
	Html,
	/// The characters with SGR sequences for their colors and attributes.
	Ansi,
}

impl Screen {
	/// The active screen as `format`, under its scrollback with `scrollback`:
	/// one logical line per line of output, each ending in a newline.
	#[must_use]
	pub fn capture(&self, format: CaptureFormat, scrollback: bool) -> String {
		let raw = format == CaptureFormat::Ansi;
		let blocks = if raw {
			Vec::new()
		} else {
			self.block_screens(self.capture_first(scrollback))
		};
		let lines = self.capture_lines(self.capture_first(scrollback), &blocks, raw);
		match format {
			CaptureFormat::Text => capture_text(&lines),
			CaptureFormat::Html => self.capture_html(&lines),
			CaptureFormat::Ansi => capture_ansi(&lines),
		}
	}

	/// The first range row a capture covers.
	fn capture_first(&self, scrollback: bool) -> i64 {
		if scrollback && !self.alt_screen() {
			-(self.history.len() as i64)
		} else {
			0
		}
	}

	/// Every lens block anchored from range row `first` down, its output
	/// replayed on a screen of its own.
	fn block_screens(&self, first: i64) -> Vec<(SurfaceId, Self)> {
		(first..self.rows as i64)
			.filter_map(|row| {
				let surface = self.surfaces.get(self.line_at_range(row)?.surface?)?;
				let raw = surface.block_raw()?;
				Some((surface.key(), Self::block_screen(raw, surface.block_cols())))
			})
			.collect()
	}

	/// The logical lines a capture covers from range row `first`, their
	/// trailing blanks trimmed, without the empty lines at the end. A block's
	/// anchor row stands for its output: the lines of its screen in `blocks`,
	/// or with `raw` its raw bytes.
	fn capture_lines<'a>(
		&'a self,
		first: i64,
		blocks: &'a [(SurfaceId, Self)],
		raw: bool,
	) -> Vec<Captured<'a>> {
		let mut lines: Vec<Captured<'a>> = Vec::new();
		let mut current: Vec<(&Line, usize)> = Vec::new();
		let mut open = false;
		for row in first..self.rows as i64 {
			let Some(line) = self.line_at_range(row) else {
				continue;
			};
			let block = line
				.surface
				.and_then(|key| self.surfaces.get(key))
				.filter(|s| s.mode() == SurfaceMode::Block);
			if let Some(block) = block {
				if open {
					lines.push(Captured::Cells(std::mem::take(&mut current)));
					open = false;
				}
				if raw {
					lines.push(Captured::Raw(block.block_raw().unwrap_or_default()));
				} else if let Some((_, screen)) = blocks.iter().find(|(key, _)| *key == block.key()) {
					lines.extend(screen.capture_lines(screen.capture_first(true), &[], false));
				}
				continue;
			}
			// A row anchoring a surface holds no text.
			if line.surface.is_none() {
				current.extend((0..line.cells().len()).map(|col| (line, col)));
			}
			open = line.wrapped;
			if !open {
				lines.push(Captured::Cells(std::mem::take(&mut current)));
			}
		}
		if open {
			lines.push(Captured::Cells(current));
		}
		for line in &mut lines {
			if let Captured::Cells(cells) = line {
				while cells
					.last()
					.is_some_and(|&(line, col)| plain_blank(line, col))
				{
					cells.pop();
				}
			}
		}
		while lines
			.last()
			.is_some_and(|line| matches!(line, Captured::Cells(cells) if cells.is_empty()))
		{
			lines.pop();
		}
		lines
	}

	/// `lines` as a `<pre>` in the screen's default colors, a `<span>`
	/// styling each run of cells that differs from them.
	fn capture_html(&self, lines: &[Captured<'_>]) -> String {
		let base = self.resolve(&Pen::default(), false);
		let mut out = String::new();
		let _ =
			write!(out, "<pre style=\"color:{};background-color:{}\">", hex(base.fg), hex(base.bg));
		let mut text = String::new();
		for (index, line) in lines.iter().enumerate() {
			if index > 0 {
				out.push('\n');
			}
			let mut rest = match line {
				Captured::Cells(cells) => cells.as_slice(),
				Captured::Raw(raw) => {
					escape_html(raw, &mut out);
					continue;
				},
			};
			while let Some(&(line, col)) = rest.first() {
				let style = line.cells()[col].style();
				let len = rest
					.iter()
					.take_while(|(line, col)| line.cells()[*col].style() == style)
					.count();
				let pen = style.pen();
				text.clear();
				for &(line, col) in &rest[..len] {
					line.push_text(col, &mut text);
				}
				let style = self.html_style(&pen, base.fg, base.bg);
				if style.is_empty() {
					escape_html(&text, &mut out);
				} else {
					let _ = write!(out, "<span style=\"{style}\">");
					escape_html(&text, &mut out);
					out.push_str("</span>");
				}
				rest = &rest[len..];
			}
		}
		out.push_str("\n</pre>\n");
		out
	}

	/// The inline CSS that draws `pen` over the default colors `fg` and
	/// `bg`; empty when it looks like them.
	fn html_style(&self, pen: &Pen, fg: Rgb8, bg: Rgb8) -> String {
		let colors = self.resolve(pen, false);
		let mut style = String::new();
		if colors.fg != fg {
			let _ = write!(style, "color:{};", hex(colors.fg));
		}
		if colors.bg != bg {
			let _ = write!(style, "background-color:{};", hex(colors.bg));
		}
		if pen.attrs.contains(Attrs::BOLD) {
			style.push_str("font-weight:bold;");
		}
		if pen.attrs.contains(Attrs::DIM) {
			style.push_str("opacity:0.5;");
		}
		if pen.attrs.contains(Attrs::ITALIC) {
			style.push_str("font-style:italic;");
		}
		let underline = match pen.underline {
			Underline::None => None,
			Underline::Straight => Some("underline"),
			Underline::Double => Some("underline double"),
			Underline::Curly => Some("underline wavy"),
			Underline::Dotted => Some("underline dotted"),
			Underline::Dashed => Some("underline dashed"),
		};
		let strike = pen.attrs.contains(Attrs::STRIKE);
		match (underline, strike) {
			(Some(line), true) => {
				let _ = write!(style, "text-decoration:{line} line-through;");
			},
			(Some(line), false) => {
				let _ = write!(style, "text-decoration:{line};");
			},
			(None, true) => style.push_str("text-decoration:line-through;"),
			(None, false) => {},
		}
		if underline.is_some() && pen.underline_color != Color::Default {
			let _ = write!(style, "text-decoration-color:{};", hex(colors.underline));
		}
		style
	}
}

/// One line of a capture.
enum Captured<'a> {
	/// A logical line's cells, each as its row and column.
	Cells(Vec<(&'a Line, usize)>),
	/// A lens block's raw output, as the command wrote it.
	Raw(&'a str),
}

/// Whether cell `col` of `line` shows nothing: a blank or a space in the
/// default background, neither underlined nor inverse.
fn plain_blank(line: &Line, col: usize) -> bool {
	let cell: Cell = line.cells()[col];
	if !matches!(cell.ch(), '\0' | ' ') || cell.has_extra() || cell.multicell().is_some() {
		return false;
	}
	let pen = cell.pen();
	pen.bg == Color::Default
		&& pen.underline == Underline::None
		&& !pen.attrs.contains(Attrs::INVERSE)
}

/// `lines` as plain text, trailing whitespace trimmed.
fn capture_text(lines: &[Captured<'_>]) -> String {
	let mut out = String::new();
	let mut text = String::new();
	for line in lines {
		text.clear();
		match line {
			Captured::Cells(cells) => {
				for &(line, col) in cells {
					line.push_text(col, &mut text);
				}
			},
			Captured::Raw(raw) => text.push_str(raw),
		}
		out.push_str(text.trim_end());
		out.push('\n');
	}
	out
}

/// `lines` with an SGR sequence wherever the pen changes, reset at the end
/// of each line that is not in the default pen; a block's raw output is
/// written as it came, reset after when it holds escape sequences.
fn capture_ansi(lines: &[Captured<'_>]) -> String {
	let mut out = String::new();
	for line in lines {
		let line = match line {
			Captured::Cells(cells) => cells,
			Captured::Raw(raw) => {
				out.push_str(raw);
				if raw.contains('\x1b') {
					out.push_str("\x1b[m");
				}
				if !raw.is_empty() && !out.ends_with('\n') {
					out.push('\n');
				}
				continue;
			},
		};
		let mut style = Style::DEFAULT;
		for &(row, col) in line {
			let cell = row.cells()[col];
			if cell.style() != style {
				style = cell.style();
				write_sgr(&style.pen(), &mut out);
			}
			row.push_text(col, &mut out);
		}
		if style != Style::DEFAULT {
			out.push_str("\x1b[m");
		}
		out.push('\n');
	}
	out
}

/// `color` as a CSS hex color.
fn hex(Rgb8([red, green, blue]): Rgb8) -> String {
	format!("#{red:02x}{green:02x}{blue:02x}")
}

/// Appends `text` to `out` with the characters HTML gives meaning escaped.
fn escape_html(text: &str, out: &mut String) {
	for ch in text.chars() {
		match ch {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' => out.push_str("&quot;"),
			ch => out.push(ch),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A `cols`×`rows` screen that was fed `bytes`.
	fn fed(cols: u16, rows: u16, bytes: &[u8]) -> Screen {
		let mut screen = Screen::new(cols, rows);
		screen.feed(bytes);
		screen
	}

	#[test]
	fn text_trims_blanks_and_the_empty_rows_below() {
		let screen = fed(20, 5, b"one  \r\n\r\ntwo\r\n");
		assert_eq!(screen.capture(CaptureFormat::Text, false), "one\n\ntwo\n");
	}

	#[test]
	fn wrapped_rows_join_into_one_line() {
		let screen = fed(5, 4, b"abcdefgh\r\nx");
		assert_eq!(screen.capture(CaptureFormat::Text, false), "abcdefgh\nx\n");
	}

	#[test]
	fn the_scrollback_is_only_captured_when_asked() {
		let screen = fed(10, 2, b"line 1\r\nline 2\r\nline 3\r\nline 4");
		assert_eq!(screen.capture(CaptureFormat::Text, false), "line 3\nline 4\n");
		assert_eq!(screen.capture(CaptureFormat::Text, true), "line 1\nline 2\nline 3\nline 4\n");
	}

	#[test]
	fn wide_characters_are_written_once() {
		let screen = fed(10, 2, "日本x".as_bytes());
		assert_eq!(screen.capture(CaptureFormat::Text, false), "日本x\n");
		assert!(
			screen
				.capture(CaptureFormat::Html, false)
				.contains(">日本x\n</pre>")
		);
		assert_eq!(screen.capture(CaptureFormat::Ansi, false), "日本x\n");
	}

	#[test]
	fn html_escapes_markup_and_quotes() {
		let screen = fed(40, 2, b"<b>&\"x\"</b>");
		let html = screen.capture(CaptureFormat::Html, false);
		assert!(html.contains("&lt;b&gt;&amp;&quot;x&quot;&lt;/b&gt;"), "{html}");
		assert!(!html.contains("<b>"), "{html}");
	}

	#[test]
	fn html_styles_attributes_and_swaps_inverse_colors() {
		let screen = fed(40, 2, b"\x1b[1;3;4mB\x1b[m \x1b[7mI\x1b[m \x1b[31mR\x1b[m plain");
		let base = screen.resolve(&Pen::default(), false);
		let red = screen
			.resolve(&Pen { fg: Color::Indexed(1), ..Pen::default() }, false)
			.fg;
		let html = screen.capture(CaptureFormat::Html, false);
		assert!(
			html.contains(
				"<span style=\"font-weight:bold;font-style:italic;text-decoration:underline;\">B</\
				 span>"
			),
			"{html}"
		);
		let inverse = format!(
			"<span style=\"color:{};background-color:{};\">I</span>",
			hex(base.bg),
			hex(base.fg)
		);
		assert!(html.contains(&inverse), "{html}");
		assert!(html.contains(&format!("<span style=\"color:{};\">R</span>", hex(red))), "{html}");
		assert!(html.contains("</span> plain\n</pre>"), "{html}");
	}

	#[test]
	fn ansi_re_encodes_the_pens_and_resets_each_line() {
		let screen = fed(40, 3, b"\x1b[1;31mhot\r\ncold\x1b[m ok");
		assert_eq!(
			screen.capture(CaptureFormat::Ansi, false),
			"\x1b[0;1;38;5;1mhot\x1b[m\n\x1b[0;1;38;5;1mcold\x1b[m ok\n"
		);
	}
}
