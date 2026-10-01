//! A compact binary form of grid lines and pens, shared by the compressed
//! scrollback pages ([`super::scrollback`]) and screen snapshots
//! ([`super::snapshot`]).
//!
//! A line is a flag byte (soft wrap, prompt mark, surface anchor, prompt
//! bar, live bar), the anchored surface's handle and the prompt bar's JSON
//! when there are any, its cell count and then segments of cells sharing a
//! pen, hyperlink and mark. A plain segment (narrow characters without
//! combining marks or text sizing) stores its characters as one UTF-8
//! string, so ordinary text costs about a byte a cell against a [`Cell`]'s
//! few dozen in memory; other cells are stored one by one. Integers are
//! LEB128 varints.

use std::sync::Arc;

use stencil_color::Rgb8;

use crate::{
	cell::{Attrs, Cell, Color, Line, Multicell, Pen, Prompt, Underline, Width},
	prompt_bar::{PromptBar, RowBar},
	surface::SurfaceId,
};

/// A snapshot ([`crate::Screen::restore`]) whose bytes do not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Corrupt;

impl std::fmt::Display for Corrupt {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("corrupt screen snapshot")
	}
}

impl std::error::Error for Corrupt {}

/// Segment flag: every cell is plain text.
const SEG_PLAIN: u8 = 1;
/// Segment flag: the pen follows (else the previous segment's).
const SEG_PEN: u8 = 1 << 1;
/// Segment flag: a hyperlink id follows.
const SEG_LINK: u8 = 1 << 2;
/// Segment flag: a mark group follows.
const SEG_MARK: u8 = 1 << 3;
/// Line flag: the line anchors a surface, whose handle follows.
const LINE_SURFACE: u8 = 1 << 3;
/// Line flag: a prompt bar is drawn above the line, whose JSON follows.
const LINE_BAR: u8 = 1 << 4;
/// Line flag: that prompt bar is the live one.
const LINE_LIVE: u8 = 1 << 5;

/// Bytes being written.
#[derive(Default)]
pub(crate) struct Writer(pub(crate) Vec<u8>);

impl Writer {
	/// One byte.
	pub(crate) fn u8(&mut self, v: u8) {
		self.0.push(v);
	}

	/// A boolean byte.
	pub(crate) fn bool(&mut self, v: bool) {
		self.0.push(u8::from(v));
	}

	/// An unsigned LEB128 varint.
	pub(crate) fn uint(&mut self, mut v: u64) {
		loop {
			let low = u8::try_from(v & 0x7f).unwrap_or_default();
			v >>= 7;
			if v == 0 {
				self.0.push(low);
				return;
			}
			self.0.push(low | 0x80);
		}
	}

	/// A `usize` as a varint.
	pub(crate) fn size(&mut self, v: usize) {
		self.uint(u64::try_from(v).unwrap_or(u64::MAX));
	}

	/// A signed value, zigzag-encoded.
	pub(crate) fn int(&mut self, v: i64) {
		self.uint((v.cast_unsigned() << 1) ^ (v >> 63).cast_unsigned());
	}

	/// A length-prefixed byte string.
	pub(crate) fn bytes(&mut self, v: &[u8]) {
		self.size(v.len());
		self.0.extend_from_slice(v);
	}

	/// A length-prefixed UTF-8 string.
	pub(crate) fn str(&mut self, v: &str) {
		self.bytes(v.as_bytes());
	}

	/// A colour: a kind byte and its value.
	fn color(&mut self, c: Color) {
		match c {
			Color::Default => self.u8(0),
			Color::Indexed(i) => {
				self.u8(1);
				self.u8(i);
			},
			Color::Rgb(Rgb8([r, g, b])) => {
				self.0.extend_from_slice(&[2, r, g, b]);
			},
		}
	}

	/// A pen.
	pub(crate) fn pen(&mut self, pen: &Pen) {
		self.u8(pen.attrs.bits());
		self.u8(underline_code(pen.underline));
		self.color(pen.fg);
		self.color(pen.bg);
		self.color(pen.underline_color);
	}

	/// A line (see the module docs).
	pub(crate) fn line(&mut self, line: &Line) {
		let prompt = match line.prompt {
			Prompt::None => 0,
			Prompt::Start => 1,
			Prompt::Secondary => 2,
			Prompt::Output => 3,
		};
		let anchor = if line.surface.is_some() {
			LINE_SURFACE
		} else {
			0
		};
		let bar = match &line.bar {
			None => 0,
			Some(bar) if bar.live => LINE_BAR | LINE_LIVE,
			Some(_) => LINE_BAR,
		};
		self.u8(u8::from(line.wrapped) | (prompt << 1) | anchor | bar);
		if let Some(surface) = line.surface {
			self.uint(u64::from(surface.get()));
		}
		if let Some(bar) = &line.bar {
			self.str(bar.bar.json());
		}
		self.size(line.cells.len());
		let mut pen = Pen::default();
		let mut rest = line.cells.as_slice();
		let mut text = String::new();
		while let Some(first) = rest.first() {
			let plain = is_plain(first);
			let len = rest
				.iter()
				.position(|c| {
					c.pen != first.pen
						|| c.link != first.link
						|| c.mark != first.mark
						|| is_plain(c) != plain
				})
				.unwrap_or(rest.len());
			let (segment, tail) = rest.split_at(len);
			rest = tail;
			let mut flags = if plain { SEG_PLAIN } else { 0 };
			if first.pen != pen {
				flags |= SEG_PEN;
			}
			if first.link != 0 {
				flags |= SEG_LINK;
			}
			if first.mark != 0 {
				flags |= SEG_MARK;
			}
			self.u8(flags);
			if first.pen != pen {
				pen = first.pen;
				self.pen(&pen);
			}
			if first.link != 0 {
				self.uint(u64::from(first.link));
			}
			if first.mark != 0 {
				self.u8(first.mark);
			}
			self.size(segment.len());
			if plain {
				text.clear();
				text.extend(segment.iter().map(|c| c.ch));
				self.str(&text);
				continue;
			}
			for cell in segment {
				let width = match cell.width {
					Width::Narrow => 0,
					Width::Wide => 1,
					Width::Spacer => 2,
				};
				self.u8(
					width
						| (u8::from(cell.extra.is_some()) << 2)
						| (u8::from(cell.multicell.is_some()) << 3),
				);
				self.uint(u64::from(u32::from(cell.ch)));
				if let Some(extra) = &cell.extra {
					self.str(extra);
				}
				if let Some(multicell) = cell.multicell {
					self.uint(u64::from(multicell.bits()));
				}
			}
		}
	}
}

/// Bytes being read.
pub(crate) struct Reader<'a> {
	/// The input.
	buf: &'a [u8],
	/// Read position.
	at:  usize,
}

impl<'a> Reader<'a> {
	/// A reader over `buf`.
	pub(crate) const fn new(buf: &'a [u8]) -> Self {
		Self { buf, at: 0 }
	}

	/// Whether everything was read.
	pub(crate) const fn done(&self) -> bool {
		self.at == self.buf.len()
	}

	/// The next `n` bytes.
	pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], Corrupt> {
		let end = self
			.at
			.checked_add(n)
			.filter(|&e| e <= self.buf.len())
			.ok_or(Corrupt)?;
		let out = &self.buf[self.at..end];
		self.at = end;
		Ok(out)
	}

	/// One byte.
	pub(crate) fn u8(&mut self) -> Result<u8, Corrupt> {
		Ok(self.take(1)?[0])
	}

	/// A boolean byte.
	pub(crate) fn bool(&mut self) -> Result<bool, Corrupt> {
		Ok(self.u8()? != 0)
	}

	/// An unsigned LEB128 varint.
	pub(crate) fn uint(&mut self) -> Result<u64, Corrupt> {
		let mut value = 0u64;
		for shift in (0..64).step_by(7) {
			let byte = self.u8()?;
			value |= u64::from(byte & 0x7f) << shift;
			if byte & 0x80 == 0 {
				return Ok(value);
			}
		}
		Err(Corrupt)
	}

	/// A varint that fits a `usize`.
	pub(crate) fn size(&mut self) -> Result<usize, Corrupt> {
		usize::try_from(self.uint()?).map_err(|_| Corrupt)
	}

	/// A zigzag-encoded signed value.
	pub(crate) fn int(&mut self) -> Result<i64, Corrupt> {
		let v = self.uint()?;
		Ok((v >> 1).cast_signed() ^ -(v & 1).cast_signed())
	}

	/// A varint that fits a `u32`.
	pub(crate) fn u32(&mut self) -> Result<u32, Corrupt> {
		u32::try_from(self.uint()?).map_err(|_| Corrupt)
	}

	/// A length-prefixed byte string.
	pub(crate) fn bytes(&mut self) -> Result<&'a [u8], Corrupt> {
		let len = self.size()?;
		self.take(len)
	}

	/// A length-prefixed UTF-8 string.
	pub(crate) fn str(&mut self) -> Result<&'a str, Corrupt> {
		std::str::from_utf8(self.bytes()?).map_err(|_| Corrupt)
	}

	/// A colour.
	fn color(&mut self) -> Result<Color, Corrupt> {
		Ok(match self.u8()? {
			0 => Color::Default,
			1 => Color::Indexed(self.u8()?),
			2 => {
				let rgb = self.take(3)?;
				Color::Rgb(Rgb8([rgb[0], rgb[1], rgb[2]]))
			},
			_ => return Err(Corrupt),
		})
	}

	/// A pen.
	pub(crate) fn pen(&mut self) -> Result<Pen, Corrupt> {
		let attrs = Attrs::from_bits(self.u8()?);
		let underline = underline_from(self.u8()?)?;
		Ok(Pen {
			fg: self.color()?,
			bg: self.color()?,
			underline_color: self.color()?,
			attrs,
			underline,
		})
	}

	/// A line.
	pub(crate) fn line(&mut self) -> Result<Line, Corrupt> {
		let flags = self.u8()?;
		let prompt = match (flags >> 1) & 0b11 {
			0 => Prompt::None,
			1 => Prompt::Start,
			2 => Prompt::Secondary,
			_ => Prompt::Output,
		};
		let surface = if flags & LINE_SURFACE == 0 {
			None
		} else {
			Some(SurfaceId::new(self.u32()?).ok_or(Corrupt)?)
		};
		let bar = if flags & LINE_BAR == 0 {
			None
		} else {
			Some(RowBar {
				bar:  Arc::new(PromptBar::from_json(self.str()?).ok_or(Corrupt)?),
				live: flags & LINE_LIVE != 0,
			})
		};
		let count = self.size()?;
		let mut cells = Vec::with_capacity(count.min(self.buf.len()));
		let mut pen = Pen::default();
		while cells.len() < count {
			let seg = self.u8()?;
			if seg & SEG_PEN != 0 {
				pen = self.pen()?;
			}
			let link = if seg & SEG_LINK != 0 { self.u32()? } else { 0 };
			let mark = if seg & SEG_MARK != 0 { self.u8()? } else { 0 };
			let len = self.size()?;
			if len == 0 || cells.len() + len > count {
				return Err(Corrupt);
			}
			let base =
				Cell { ch: '\0', extra: None, pen, width: Width::Narrow, link, mark, multicell: None };
			if seg & SEG_PLAIN != 0 {
				let text = self.str()?;
				let before = cells.len();
				cells.extend(text.chars().map(|ch| Cell { ch, ..base.clone() }));
				if cells.len() - before != len {
					return Err(Corrupt);
				}
				continue;
			}
			for _ in 0..len {
				let tag = self.u8()?;
				let width = match tag & 0b11 {
					0 => Width::Narrow,
					1 => Width::Wide,
					2 => Width::Spacer,
					_ => return Err(Corrupt),
				};
				let ch = char::from_u32(self.u32()?).ok_or(Corrupt)?;
				let extra = if tag & 0b100 != 0 {
					Some(Box::from(self.str()?))
				} else {
					None
				};
				let multicell = if tag & 0b1000 != 0 {
					Multicell::from_bits(self.u32()?)
				} else {
					None
				};
				cells.push(Cell { ch, extra, width, multicell, ..base.clone() });
			}
		}
		Ok(Line { cells, wrapped: flags & 1 != 0, prompt, surface, bar })
	}
}

/// Whether a cell stores as plain text: narrow, no combining marks, no text
/// sizing.
fn is_plain(cell: &Cell) -> bool {
	cell.width == Width::Narrow && cell.extra.is_none() && cell.multicell.is_none()
}

/// The byte an underline style packs to.
const fn underline_code(u: Underline) -> u8 {
	match u {
		Underline::None => 0,
		Underline::Straight => 1,
		Underline::Double => 2,
		Underline::Curly => 3,
		Underline::Dotted => 4,
		Underline::Dashed => 5,
	}
}

/// The underline style [`underline_code`] packed.
const fn underline_from(code: u8) -> Result<Underline, Corrupt> {
	Ok(match code {
		0 => Underline::None,
		1 => Underline::Straight,
		2 => Underline::Double,
		3 => Underline::Curly,
		4 => Underline::Dotted,
		5 => Underline::Dashed,
		_ => return Err(Corrupt),
	})
}

/// Packs `lines` and deflates them (a scrollback page).
pub(crate) fn pack_lines<'a>(lines: impl IntoIterator<Item = &'a Line>) -> Box<[u8]> {
	let mut w = Writer::default();
	for line in lines {
		w.line(line);
	}
	miniz_oxide::deflate::compress_to_vec(&w.0, 1).into_boxed_slice()
}

/// The lines [`pack_lines`] packed.
pub(crate) fn unpack_lines(packed: &[u8]) -> Result<Vec<Line>, Corrupt> {
	let raw = miniz_oxide::inflate::decompress_to_vec(packed).map_err(|_| Corrupt)?;
	let mut r = Reader::new(&raw);
	let mut lines = Vec::new();
	while !r.done() {
		lines.push(r.line()?);
	}
	Ok(lines)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::Screen;

	#[test]
	fn lines_round_trip_with_styles_links_and_wide_text() {
		let mut s = Screen::new(30, 3);
		s.feed(
			"\x1b[1;4:3;38;2;1;2;3;48;5;200mhot\x1b[m \x1b]8;;https://x.io\x1b\\link\x1b]8;;\x1b\\ \
			 漢字 e\u{301}\r\n"
				.as_bytes(),
		);
		s.feed(b"\x1b[44m\x1b[K\x1b[m");
		let lines = s.grid.iter().cloned().collect::<Vec<Line>>();
		let packed = pack_lines(&lines);
		assert_eq!(unpack_lines(&packed), Ok(lines));
	}

	#[test]
	fn varints_and_signed_values_round_trip() {
		let mut w = Writer::default();
		for v in [0, 1, 127, 128, u64::MAX] {
			w.uint(v);
		}
		for v in [0, -1, 1, i64::MIN, i64::MAX] {
			w.int(v);
		}
		let mut r = Reader::new(&w.0);
		for v in [0, 1, 127, 128, u64::MAX] {
			assert_eq!(r.uint(), Ok(v));
		}
		for v in [0, -1, 1, i64::MIN, i64::MAX] {
			assert_eq!(r.int(), Ok(v));
		}
		assert!(r.done());
		assert_eq!(Reader::new(&[0x80]).uint(), Err(Corrupt));
	}
}
