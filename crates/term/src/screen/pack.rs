//! A compact binary form of grid lines and pens, shared by the scrollback's
//! cold pages ([`super::scrollback`]) and screen snapshots
//! ([`super::snapshot`]).
//!
//! A line is a flag byte (soft wrap, prompt mark, surface anchor, prompt
//! frame, command mark), the surface handle, prompt bar and command mark
//! when present, its cell count and then
//! segments of cells sharing a pen, hyperlink and mark. A plain segment (narrow
//! characters without combining marks or text sizing) stores its characters
//! as one UTF-8 string, so ordinary text costs about a byte a cell against a
//! [`Cell`]'s 24 in memory; other cells are stored one by one. Integers are
//! LEB128 varints.
//!
//! Live scrollback pages compress these bytes with LZ4 (fast enough to keep
//! up with the screen); snapshots store them deflated ([`Codec`]), the
//! format they always had.

use stencil_color::Rgb8;
use stencil_encoding::base64::{Engine as _, STANDARD};

use crate::{
	cell::{
		Attrs, Cell, Color, CommandMark, Line, Multicell, OutputTab, Pen, Prompt, PromptFrame, Style,
		Underline, Width, ascii_segment, push_utf8, segment_len, utf8_len,
	},
	surface::SurfaceId,
};

/// A snapshot ([`crate::Screen::restore`]) whose bytes do not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Corrupt;

impl std::fmt::Display for Corrupt {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(&stencil_i18n::tr!("screen_pack.corrupt_screen_snapshot"))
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
/// Keep the old length-prefixed UTF-8 envelope so older readers skip the
/// header. `native:` distinguishes packed segments from legacy JSON.
const LINE_BAR: u8 = 1 << 4;
const NATIVE_BAR: &str = "native:";
/// The row with the command's frame prefix.
const LINE_INPUT: u8 = 1 << 5;
/// Line flag: a [`CommandMark`] follows (flag byte + optional status /
/// duration).
const LINE_COMMAND_MARK: u8 = 1 << 7;
/// [`CommandMark`] flag: exit status follows as zigzag int.
const MARK_STATUS: u8 = 1;
/// [`CommandMark`] flag: `duration_ms` follows as varint u64.
const MARK_DURATION: u8 = 1 << 1;

/// Lines being packed ([`encode_lines`]).
#[derive(Default)]
pub(crate) struct Writer(pub(crate) Vec<u8>);

impl Writer {
	/// One byte.
	fn u8(&mut self, v: u8) {
		self.0.push(v);
	}

	/// An unsigned LEB128 varint.
	fn uint(&mut self, mut v: u64) {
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
	fn size(&mut self, v: usize) {
		self.uint(u64::try_from(v).unwrap_or(u64::MAX));
	}

	/// A zigzag-encoded signed value.
	fn int(&mut self, v: i64) {
		self.uint(((v << 1) ^ (v >> 63)).cast_unsigned());
	}

	/// A length-prefixed byte string.
	fn bytes(&mut self, v: &[u8]) {
		self.size(v.len());
		self.0.extend_from_slice(v);
	}

	/// A length-prefixed UTF-8 string.
	fn str(&mut self, v: &str) {
		self.bytes(v.as_bytes());
	}

	/// A color: a kind byte and its value.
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
	fn pen(&mut self, pen: &Pen) {
		self.u8(pen.attrs.bits());
		self.u8(pen.underline.code());
		self.color(pen.fg);
		self.color(pen.bg);
		self.color(pen.underline_color);
	}

	/// A line (see the module docs).
	fn line(&mut self, line: &Line) {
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
		let mark = if line.command_mark().is_some() {
			LINE_COMMAND_MARK
		} else {
			0
		};
		let frame = match line.prompt_frame() {
			PromptFrame::None => 0,
			PromptFrame::Header(_) => LINE_BAR,
			PromptFrame::Input => LINE_INPUT,
		};
		self.u8(u8::from(line.wrapped) | (prompt << 1) | anchor | mark | frame);
		if let Some(surface) = line.surface {
			self.uint(u64::from(surface.get()));
		}
		if let PromptFrame::Header(bar) = line.prompt_frame() {
			let mut parts = Self::default();
			for side in [&bar.left, &bar.right] {
				parts.size(side.len());
				for part in side {
					parts.pen(&part.pen);
					parts.str(&part.text);
				}
			}
			let encoded = STANDARD.encode(parts.0);
			self.size(NATIVE_BAR.len() + encoded.len());
			self.0.extend_from_slice(NATIVE_BAR.as_bytes());
			self.0.extend_from_slice(encoded.as_bytes());
		}
		if let Some(mark) = line.command_mark() {
			let flags = u8::from(mark.status.is_some()) | (u8::from(mark.duration_ms.is_some()) << 1);
			self.u8(flags);
			if let Some(status) = mark.status {
				self.int(i64::from(status));
			}
			if let Some(duration_ms) = mark.duration_ms {
				self.uint(duration_ms);
			}
		}
		self.size(line.cells().len());
		let mut style = Style::DEFAULT;
		let mut rest = line.cells();
		while let Some(&first) = rest.first() {
			let ascii = ascii_segment(rest);
			let (segment, tail) = rest.split_at(ascii.unwrap_or_else(|| segment_len(rest)));
			rest = tail;
			let plain = first.is_plain();
			let mut flags = if plain { SEG_PLAIN } else { 0 };
			if first.style() != style {
				flags |= SEG_PEN;
			}
			if first.link() != 0 {
				flags |= SEG_LINK;
			}
			if first.mark() != 0 {
				flags |= SEG_MARK;
			}
			self.u8(flags);
			if first.style() != style {
				style = first.style();
				self.pen(&style.pen());
			}
			if first.link() != 0 {
				self.uint(u64::from(first.link()));
			}
			if first.mark() != 0 {
				self.u8(first.mark());
			}
			self.size(segment.len());
			if plain {
				let len = if ascii.is_some() {
					segment.len()
				} else {
					utf8_len(segment)
				};
				self.size(len);
				push_utf8(segment, len, &mut self.0);
				continue;
			}
			for &cell in segment {
				if let Some(tab) = cell.output_tab() {
					self.u8(3);
					self.uint(u64::from(tab.code()));
					continue;
				}
				let width = match cell.width() {
					Width::Narrow => 0,
					Width::Wide => 1,
					Width::Spacer => 2,
				};
				let extra = line.extra_of(cell);
				let block = cell.multicell();
				self.u8(width | (u8::from(extra.is_some()) << 2) | (u8::from(block.is_some()) << 3));
				self.uint(u64::from(u32::from(cell.ch())));
				if let Some(extra) = extra {
					self.str(extra);
				}
				if let Some(block) = block {
					self.uint(u64::from(block.bits()));
				}
			}
		}
	}
}

/// Packed lines being read ([`decode_lines`]), and the previous build's
/// snapshots ([`super::snapshot_legacy`]).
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

	/// The next `N` bytes.
	pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], Corrupt> {
		let out = self
			.buf
			.get(self.at..)
			.and_then(<[u8]>::first_chunk)
			.ok_or(Corrupt)?;
		self.at += N;
		Ok(*out)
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

	/// A color.
	fn color(&mut self) -> Result<Color, Corrupt> {
		Ok(match self.u8()? {
			0 => Color::Default,
			1 => Color::Indexed(self.u8()?),
			2 => Color::Rgb(Rgb8(self.array()?)),
			_ => return Err(Corrupt),
		})
	}

	/// A pen.
	pub(crate) fn pen(&mut self) -> Result<Pen, Corrupt> {
		let attrs = Attrs::from_bits(self.u8()?);
		let underline = Underline::from_code(self.u8()?).ok_or(Corrupt)?;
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
		let mut frame = PromptFrame::None;
		if flags & LINE_BAR != 0 {
			if let Some(encoded) = self.str()?.strip_prefix(NATIVE_BAR) {
				let bytes = STANDARD.decode(encoded).map_err(|_| Corrupt)?;
				let mut parts = Reader::new(&bytes);
				let mut bar = crate::PromptBar::default();
				for side in [&mut bar.left, &mut bar.right] {
					for _ in 0..parts.size()? {
						side.push(crate::PromptPart { pen: parts.pen()?, text: parts.str()?.into() });
					}
				}
				if !parts.done() {
					return Err(Corrupt);
				}
				frame = PromptFrame::Header(bar.into());
			}
		} else if flags & LINE_INPUT != 0 {
			frame = PromptFrame::Input;
		}
		let command_mark = if flags & LINE_COMMAND_MARK == 0 {
			None
		} else {
			let mflags = self.u8()?;
			let status = if mflags & MARK_STATUS != 0 {
				Some(i32::try_from(self.int()?).map_err(|_| Corrupt)?)
			} else {
				None
			};
			let duration_ms = if mflags & MARK_DURATION != 0 {
				Some(self.uint()?)
			} else {
				None
			};
			Some(CommandMark { status, duration_ms })
		};
		let count = self.size()?;
		let mut line = Line::from_cells(Vec::with_capacity(count.min(self.buf.len())));
		if !matches!(frame, PromptFrame::None) {
			line.set_prompt_frame(frame);
		}
		let mut has_tabs = false;
		let mut style = Style::DEFAULT;
		while line.cells().len() < count {
			let seg = self.u8()?;
			if seg & SEG_PEN != 0 {
				style = Style::new(&self.pen()?);
			}
			let link = if seg & SEG_LINK != 0 { self.u32()? } else { 0 };
			let mark = if seg & SEG_MARK != 0 { self.u8()? } else { 0 };
			let len = self.size()?;
			if len == 0 || line.cells().len() + len > count {
				return Err(Corrupt);
			}
			let mut base = Cell::text('\0', style, link);
			base.set_mark(mark);
			if seg & SEG_PLAIN != 0 {
				let bytes = self.bytes()?;
				let cells = line.cells_mut();
				let before = cells.len();
				let cell = |ch: char| {
					let mut cell = base;
					cell.set_ch(ch);
					cell
				};
				// One byte per cell is ASCII text (most of a scrollback): no
				// UTF-8 to decode.
				if bytes.len() == len && bytes.is_ascii() {
					cells.extend(bytes.iter().map(|&b| cell(char::from(b))));
				} else {
					let text = std::str::from_utf8(bytes).map_err(|_| Corrupt)?;
					cells.extend(text.chars().map(cell));
				}
				if cells.len() - before != len {
					return Err(Corrupt);
				}
				continue;
			}
			for _ in 0..len {
				let tag = self.u8()?;
				if tag == 3 {
					let mut cell = base;
					cell.set_output_tab(OutputTab::decode(self.u32()?).ok_or(Corrupt)?);
					line.cells_mut().push(cell);
					has_tabs = true;
					continue;
				}
				let width = match tag & 0b11 {
					0 => Width::Narrow,
					1 => Width::Wide,
					2 => Width::Spacer,
					_ => return Err(Corrupt),
				};
				let mut cell = base;
				cell.set_ch(char::from_u32(self.u32()?).ok_or(Corrupt)?);
				cell.set_width(width);
				let extra = if tag & 0b100 != 0 {
					Some(self.str()?)
				} else {
					None
				};
				if tag & 0b1000 != 0 {
					cell.set_multicell(Multicell::from_bits(self.u32()?));
				}
				line.cells_mut().push(cell);
				if extra.is_some() {
					line.set_extra(line.cells().len() - 1, extra);
				}
			}
		}
		if has_tabs {
			// A restored tail must point to a complete head in this row.
			let mut cells = line.cells();
			while let Some((cell, rest)) = cells.split_first() {
				match cell.output_tab() {
					None => cells = rest,
					Some(OutputTab::Tail(_)) => return Err(Corrupt),
					Some(OutputTab::Head(len)) => {
						let (tails, next) = rest.split_at_checked(usize::from(len) - 1).ok_or(Corrupt)?;
						if !tails
							.iter()
							.enumerate()
							.all(|(i, cell)| cell.output_tab() == Some(OutputTab::Tail((i + 1) as u16)))
						{
							return Err(Corrupt);
						}
						cells = next;
					},
				}
			}
		}
		line.wrapped = flags & 1 != 0;
		line.prompt = prompt;
		line.surface = surface;
		line.set_command_mark(command_mark);
		Ok(line)
	}
}

/// How a page's packed lines are compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
	/// LZ4 block with the raw length in front: live scrollback pages.
	Lz4,
	/// zlib deflate: snapshots, and the pages restored from them.
	Deflate,
}

impl Codec {
	/// `raw` compressed.
	pub(crate) fn compress(self, raw: &[u8]) -> Box<[u8]> {
		match self {
			Self::Lz4 => lz4_flex::compress_prepend_size(raw).into_boxed_slice(),
			Self::Deflate => miniz_oxide::deflate::compress_to_vec(raw, 1).into_boxed_slice(),
		}
	}

	/// The raw bytes [`Codec::compress`] compressed.
	pub(crate) fn decompress(self, packed: &[u8]) -> Result<Vec<u8>, Corrupt> {
		match self {
			Self::Lz4 => lz4_flex::decompress_size_prepended(packed).map_err(|_| Corrupt),
			Self::Deflate => miniz_oxide::inflate::decompress_to_vec(packed).map_err(|_| Corrupt),
		}
	}
}

/// Packs `lines` into `w` (raw, uncompressed).
pub(crate) fn encode_lines<'a>(w: &mut Writer, lines: impl IntoIterator<Item = &'a Line>) {
	for line in lines {
		w.line(line);
	}
}

/// The lines [`encode_lines`] packed.
pub(crate) fn decode_lines(raw: &[u8]) -> Result<Vec<Line>, Corrupt> {
	let mut r = Reader::new(raw);
	let mut lines = Vec::new();
	while !r.done() {
		lines.push(r.line()?);
	}
	Ok(lines)
}

/// Packs `lines` and deflates them (a snapshot page).
pub(crate) fn pack_lines<'a>(lines: impl IntoIterator<Item = &'a Line>) -> Box<[u8]> {
	let mut w = Writer::default();
	encode_lines(&mut w, lines);
	Codec::Deflate.compress(&w.0)
}

/// The lines [`pack_lines`] packed.
pub(crate) fn unpack_lines(packed: &[u8]) -> Result<Vec<Line>, Corrupt> {
	decode_lines(&Codec::Deflate.decompress(packed)?)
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
		assert_eq!(unpack_lines(&packed), Ok(lines.clone()));
		let mut w = Writer::default();
		encode_lines(&mut w, &lines);
		let live = Codec::Lz4.compress(&w.0);
		assert_eq!(decode_lines(&Codec::Lz4.decompress(&live).expect("lz4")), Ok(lines));
	}

	#[test]
	fn command_marks_round_trip_in_packed_lines() {
		let mut a = Line::from_cells(Vec::new());
		a.set_command_mark(Some(CommandMark { status: Some(-2), duration_ms: Some(1540) }));
		let mut b = Line::from_cells(Vec::new());
		b.set_command_mark(Some(CommandMark { status: None, duration_ms: None }));
		let mut c = Line::from_cells(Vec::new());
		c.set_command_mark(Some(CommandMark { status: Some(130), duration_ms: None }));
		let lines = [a, b, c];
		let packed = pack_lines(&lines);
		assert_eq!(unpack_lines(&packed), Ok(lines.to_vec()));
	}

	#[test]
	fn legacy_line_bar_payload_is_skipped_on_decode() {
		let mut w = Writer::default();
		// Flag byte with LINE_BAR set (and Prompt::Start = 1 << 1), followed by
		// legacy bar JSON string and 0 cells.
		w.u8(LINE_BAR | (1 << 1));
		w.str(r#"{"v":1,"left":[]}"#);
		w.size(0);
		let decoded = decode_lines(&w.0).expect("decodes legacy line");
		assert_eq!(decoded.len(), 1);
		assert_eq!(decoded[0].prompt, Prompt::Start);
		assert_eq!(decoded[0].command_mark(), None);
	}

	#[test]
	fn varints_and_signed_values_round_trip() {
		let mut w = Writer::default();
		for v in [0, 1, 127, 128, u64::MAX] {
			w.uint(v);
		}
		let mut r = Reader::new(&w.0);
		for v in [0, 1, 127, 128, u64::MAX] {
			assert_eq!(r.uint(), Ok(v));
		}
		assert!(r.done());
		assert_eq!(Reader::new(&[0x80]).uint(), Err(Corrupt));
		// Zigzag: 0, -1, 1, -2 are 0, 1, 2, 3.
		let mut r = Reader::new(&[0, 1, 2, 3]);
		for v in [0, -1, 1, -2] {
			assert_eq!(r.int(), Ok(v));
		}
		assert!(r.done());
	}
}
