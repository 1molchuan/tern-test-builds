//! Grid cells and their colors and attributes.

use std::num::NonZeroU32;

use stencil_color::Rgb8;

use crate::{prompt_bar::RowBar, surface::SurfaceId};

/// A foreground or background color as the program asked for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Color {
	/// The theme's default foreground or background.
	#[default]
	Default,
	/// An entry of the 256-color palette (0–15 are the themeable base colors).
	Indexed(u8),
	/// A 24-bit color.
	Rgb(Rgb8),
}

/// Text attributes set by SGR, as a small bit set. Underlines are not flags:
/// see [`Underline`].
///
/// `INVERSE` is kept as a flag: the renderer swaps foreground and background
/// (it alone knows the theme's default colors).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Attrs(u8);

impl Attrs {
	/// SGR 5 (kitty draws blinking text only while the cursor blinks).
	pub const BLINK: Self = Self(1 << 3);
	/// SGR 1.
	pub const BOLD: Self = Self(1);
	/// SGR 2.
	pub const DIM: Self = Self(1 << 1);
	/// No attributes.
	pub const EMPTY: Self = Self(0);
	/// SGR 8: drawn in the background color.
	pub const HIDDEN: Self = Self(1 << 6);
	/// SGR 7: swap foreground and background.
	pub const INVERSE: Self = Self(1 << 5);
	/// SGR 3.
	pub const ITALIC: Self = Self(1 << 2);
	/// SGR 9.
	pub const STRIKE: Self = Self(1 << 4);

	/// Whether every flag of `other` is set.
	#[must_use]
	pub const fn contains(self, other: Self) -> bool {
		self.0 & other.0 == other.0
	}

	/// Sets the flags of `other`.
	pub const fn insert(&mut self, other: Self) {
		self.0 |= other.0;
	}

	/// Clears the flags of `other`.
	pub const fn remove(&mut self, other: Self) {
		self.0 &= !other.0;
	}

	/// Whether no flag is set.
	#[must_use]
	pub const fn is_empty(self) -> bool {
		self.0 == 0
	}

	/// The raw flag bits (snapshots).
	pub(crate) const fn bits(self) -> u8 {
		self.0
	}

	/// Flags from [`Attrs::bits`].
	pub(crate) const fn from_bits(bits: u8) -> Self {
		Self(bits)
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Underline {
	/// No underline.
	#[default]
	None,
	/// `4`, `4:1`.
	Straight,
	/// `21`, `4:2`.
	Double,
	/// `4:3`.
	Curly,
	/// `4:4`.
	Dotted,
	/// `4:5`.
	Dashed,
}

/// What part of a (possibly wide) character a cell holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Width {
	/// A one-column character (or a blank).
	#[default]
	Narrow,
	/// The first column of a two-column character.
	Wide,
	/// The second column of a two-column character; holds no text.
	Spacer,
}

/// The pen: colors and attributes that printed and erased cells take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Pen {
	/// Foreground color.
	pub fg:              Color,
	/// Background color.
	pub bg:              Color,
	/// Underline color (SGR 58/59); `Default` follows the foreground.
	pub underline_color: Color,
	/// Attributes.
	pub attrs:           Attrs,
	/// Underline style.
	pub underline:       Underline,
}

/// A block of oversized text placed by the OSC 66 text sizing protocol
///
/// It is `scale` rows tall and `width * scale` columns wide, every cell of it
/// holding a copy of this description with `x`/`y` giving the cell's distance
/// from the block's top-left cell — which alone holds the text, the other
/// cells of the block being textless.
///
/// The values are packed into four bytes to keep [`Cell`] small; the
/// most 7 rows tall and `7 * 7` cells wide.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Multicell(NonZeroU32);

const MC_CELLS: u32 = 0b111;
/// Rows the block spans.
const MC_SCALE: u32 = 0b111 << 3;
/// Columns from the block's origin.
const MC_X: u32 = 0b11_1111 << 6;
/// Rows from the block's origin.
const MC_Y: u32 = 0b111 << 12;
/// Numerator of the fractional scale.
const MC_SUBSCALE_N: u32 = 0b1111 << 15;
/// Denominator of the fractional scale.
const MC_SUBSCALE_D: u32 = 0b1111 << 19;
/// Vertical alignment of fractionally scaled text.
const MC_VALIGN: u32 = 0b11 << 23;
/// Horizontal alignment of fractionally scaled text.
const MC_HALIGN: u32 = 0b11 << 25;
/// Whether the width came from measuring the text instead of the `w` key.
const MC_NATURAL: u32 = 1 << 27;

impl Multicell {
	/// The packed description (snapshots).
	pub(crate) const fn bits(self) -> u32 {
		self.0.get()
	}

	/// A description from [`Multicell::bits`]; `None` for zero.
	pub(crate) const fn from_bits(bits: u32) -> Option<Self> {
		match NonZeroU32::new(bits) {
			Some(bits) => Some(Self(bits)),
			None => None,
		}
	}

	/// A block with its origin at the cell it is stored in.
	///
	/// `width` is clamped to 1–7, `scale` to 1–7, the fractional scale to
	/// 0–15 and the alignments to 0–2, exactly as kitty clamps the OSC 66
	/// metadata. `None` when `width` is zero (nothing to place).
	#[must_use]
	pub const fn new(
		width: u8,
		scale: u8,
		subscale_n: u8,
		subscale_d: u8,
		valign: u8,
		halign: u8,
		natural_width: bool,
	) -> Option<Self> {
		if width == 0 {
			return None;
		}
		let scale = if scale == 0 { 1 } else { scale };
		let bits = pack(width, MC_CELLS, 7)
			| pack(scale, MC_SCALE, 7)
			| pack(subscale_n, MC_SUBSCALE_N, 15)
			| pack(subscale_d, MC_SUBSCALE_D, 15)
			| pack(valign, MC_VALIGN, 3)
			| pack(halign, MC_HALIGN, 3)
			| (if natural_width { MC_NATURAL } else { 0 });
		match NonZeroU32::new(bits) {
			Some(bits) => Some(Self(bits)),
			None => None,
		}
	}

	/// The same block seen from the cell `x` columns and `y` rows below and
	/// right of its origin.
	#[must_use]
	pub const fn offset(self, x: u8, y: u8) -> Self {
		let beyond = self.0.get() & !(MC_X | MC_Y);
		Self(nonzero(beyond | pack(x, MC_X, 48) | pack(y, MC_Y, 7)))
	}

	#[must_use]
	pub const fn cells_wide(self) -> u8 {
		let bits = self.0.get();
		let width = bits & MC_CELLS;
		let scale = (bits & MC_SCALE) >> 3;
		(width * scale) as u8
	}

	/// Rows the block spans.
	#[must_use]
	pub const fn cells_high(self) -> u8 {
		((self.0.get() & MC_SCALE) >> 3) as u8
	}

	/// The `w` key: columns the text is rendered in before scaling.
	#[must_use]
	pub const fn width(self) -> u8 {
		(self.0.get() & MC_CELLS) as u8
	}

	/// The `s` key: the integer scale.
	#[must_use]
	pub const fn scale(self) -> u8 {
		((self.0.get() & MC_SCALE) >> 3) as u8
	}

	/// Columns between this cell and the block's origin.
	#[must_use]
	pub const fn x(self) -> u8 {
		((self.0.get() & MC_X) >> 6) as u8
	}

	/// Rows between this cell and the block's origin.
	#[must_use]
	pub const fn y(self) -> u8 {
		((self.0.get() & MC_Y) >> 12) as u8
	}

	/// The `n`/`d` keys: the fractional scale numerator and denominator.
	#[must_use]
	pub const fn subscale(self) -> (u8, u8) {
		let bits = self.0.get();
		(((bits & MC_SUBSCALE_N) >> 15) as u8, ((bits & MC_SUBSCALE_D) >> 19) as u8)
	}

	/// The `v` key: 0 top, 1 bottom, 2 centered.
	#[must_use]
	pub const fn valign(self) -> u8 {
		((self.0.get() & MC_VALIGN) >> 23) as u8
	}

	/// The `h` key: 0 left, 1 right, 2 centered.
	#[must_use]
	pub const fn halign(self) -> u8 {
		((self.0.get() & MC_HALIGN) >> 25) as u8
	}

	/// Whether the width was measured from the text (the `w` key was absent).
	#[must_use]
	pub const fn natural_width(self) -> bool {
		self.0.get() & MC_NATURAL != 0
	}

	/// Whether this cell is the block's top-left cell, the one holding the
	/// text.
	#[must_use]
	pub const fn is_origin(self) -> bool {
		self.0.get() & (MC_X | MC_Y) == 0
	}
}

impl std::fmt::Debug for Multicell {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Multicell")
			.field("width", &self.width())
			.field("scale", &self.scale())
			.field("x", &self.x())
			.field("y", &self.y())
			.field("subscale", &self.subscale())
			.field("valign", &self.valign())
			.field("halign", &self.halign())
			.field("natural_width", &self.natural_width())
			.finish()
	}
}

/// `value` clamped to `max` and shifted into the bit field `mask`.
const fn pack(value: u8, mask: u32, max: u8) -> u32 {
	let value = if value > max { max } else { value };
	(value as u32) << mask.trailing_zeros()
}

/// `bits` as a `NonZeroU32`; a block always has a width, so `bits` is never
/// zero.
const fn nonzero(bits: u32) -> NonZeroU32 {
	match NonZeroU32::new(bits) {
		Some(bits) => bits,
		None => panic!("a multicell always encodes its width"),
	}
}

/// One grid cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
	/// The character; `'\0'` for a cell nothing was printed into (erased or
	/// never written), which reads as a space but, like kitty, is not text:
	/// trailing blanks are trimmed on copy and reflow, printed spaces are
	/// kept.
	pub ch:        char,
	/// Zero-width characters (combining marks, joiners) following `ch`.
	pub extra:     Option<Box<str>>,
	/// Colors and attributes.
	pub pen:       Pen,
	/// Wide-character role.
	pub width:     Width,
	/// OSC 8 hyperlink id (see `Screen::hyperlink`); 0 when none.
	pub link:      u32,
	/// `Screen::set_marker`. Not part of [`Self::is_blank`]: kitty masks the
	/// mark bits out of its cell comparisons.
	pub mark:      u8,
	/// The OSC 66 block this cell belongs to (`None` for ordinary text).
	pub multicell: Option<Multicell>,
}

impl Default for Cell {
	fn default() -> Self {
		Self::blank(Color::Default)
	}
}

impl Cell {
	/// An erased cell with background `bg` (xterm's background color erase).
	pub const fn blank(bg: Color) -> Self {
		Self {
			ch:        '\0',
			extra:     None,
			pen:       Pen {
				fg: Color::Default,
				bg,
				underline_color: Color::Default,
				attrs: Attrs::EMPTY,
				underline: Underline::None,
			},
			width:     Width::Narrow,
			link:      0,
			mark:      0,
			multicell: None,
		}
	}

	/// Whether nothing was printed into the cell (any background).
	///
	/// The cells of an OSC 66 block are not blank even when they hold no
	/// character: the block's text lives in its top-left cell and the rest
	/// belong to it, so trimming them would destroy the block.
	pub const fn is_blank(&self) -> bool {
		self.ch == '\0' && self.multicell.is_none()
	}

	/// Whether the cell is an untouched default blank.
	pub fn is_default_blank(&self) -> bool {
		self.ch == '\0'
			&& self.extra.is_none()
			&& self.pen == Pen::default()
			&& self.link == 0
			&& self.multicell.is_none()
	}

	/// Appends the cell's text to `out`: a space for a blank, the character
	/// and its combining marks for text, and nothing for the second cell of a
	/// wide character or for a cell of an OSC 66 block that is not its
	/// top-left one (the block's text is emitted once, by its origin).
	pub fn push_text(&self, out: &mut String) {
		match self.multicell {
			Some(multicell) if !multicell.is_origin() => return,
			_ => {},
		}
		if self.width == Width::Spacer {
			return;
		}
		out.push(if self.ch == '\0' { ' ' } else { self.ch });
		if let Some(extra) = &self.extra {
			out.push_str(extra);
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Prompt {
	/// No mark.
	#[default]
	None,
	/// The row starts a prompt (`OSC 133;A`).
	Start,
	/// The row starts a secondary (continuation) prompt (`OSC 133;A;k=s`).
	Secondary,
	/// The row starts command output (`OSC 133;C`).
	Output,
}

/// One grid row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
	/// The row's cells (as many as the grid had columns when last touched).
	pub cells:   Vec<Cell>,
	/// Whether the text continues on the next row (autowrap, not a newline).
	pub wrapped: bool,
	/// Shell-integration mark.
	pub prompt:  Prompt,
	/// The TSP surface this row anchors: its block is drawn in the row's
	/// place, and the row never joins, splits or holds text.
	pub surface: Option<SurfaceId>,
	/// The shell prompt bar drawn above the row ([`crate::prompt_bar`]): the
	/// prompt's information line, laid out by the terminal in a block of its
	/// own. The row keeps its text (the prompt's input line).
	pub bar:     Option<RowBar>,
}

impl Line {
	/// A blank row of `cols` cells with background `bg`.
	pub fn blank(cols: usize, bg: Color) -> Self {
		Self {
			cells:   vec![Cell::blank(bg); cols],
			wrapped: false,
			prompt:  Prompt::None,
			surface: None,
			bar:     None,
		}
	}

	/// Makes the row a default-background [`Line::blank`] of the same width
	/// in place, rewriting only the cells up to the last one that is not
	/// blank already: a row scrolling off a screen with no scrollback.
	pub(crate) fn reset(&mut self) {
		let blank = Cell::blank(Color::Default);
		let used = self
			.cells
			.iter()
			.rposition(|cell| *cell != blank)
			.map_or(0, |i| i + 1);
		self.cells[..used].fill(blank);
		*self = Self { cells: std::mem::take(&mut self.cells), ..Self::default() };
	}

	/// Pads or truncates to exactly `cols` cells, neither splitting a wide
	/// character nor leaving a fragment of an OSC 66 block behind.
	pub fn fit(&mut self, cols: usize) {
		self.cells.resize(cols, Cell::default());
		if let Some(last) = self.cells.last_mut()
			&& last.width == Width::Wide
		{
			*last = Cell::default();
		}
		let mut col = 0;
		while col < self.cells.len() {
			let Some(multicell) = self.cells[col].multicell else {
				col += 1;
				continue;
			};
			// Cells of the block to the left of `col` start at the origin's
			// column; the block keeps its columns only if all of them
			// survived the resize.
			let Some(start) = col.checked_sub(usize::from(multicell.x())) else {
				col += 1;
				continue;
			};
			let end = start + usize::from(multicell.cells_wide());
			if end > self.cells.len() {
				for cell in &mut self.cells[start..] {
					if cell.multicell.is_some() {
						*cell = Cell::default();
					}
				}
			}
			col = end.max(col + 1);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn fit_drops_a_split_wide_character() {
		let mut line = Line::blank(3, Color::Default);
		line.cells[1].ch = '中';
		line.cells[1].width = Width::Wide;
		line.cells[2].width = Width::Spacer;
		line.fit(2);
		assert_eq!(line.cells.len(), 2);
		assert_eq!(line.cells[1], Cell::default());
	}

	#[test]
	fn multicell_packs_its_metadata_into_four_bytes() {
		let block = Multicell::new(3, 2, 1, 2, 1, 2, true).expect("a block");
		assert_eq!(
			(block.width(), block.scale(), block.cells_wide(), block.cells_high()),
			(3, 2, 6, 2)
		);
		assert_eq!(block.subscale(), (1, 2));
		assert_eq!((block.valign(), block.halign(), block.natural_width()), (1, 2, true));
		assert!(block.is_origin());
		let offset = block.offset(4, 1);
		assert_eq!((offset.x(), offset.y(), offset.is_origin()), (4, 1, false));
		assert_eq!(offset.cells_wide(), 6);
		assert_eq!(std::mem::size_of::<Option<Multicell>>(), 4);
	}

	#[test]
	fn multicell_clamps_like_kitty() {
		let block = Multicell::new(9, 9, 99, 99, 9, 9, false).expect("a block");
		assert_eq!((block.width(), block.scale()), (7, 7));
		assert_eq!(block.cells_wide(), 49);
		assert_eq!(block.subscale(), (15, 15));
		assert_eq!((block.valign(), block.halign()), (3, 3));
		assert!(!block.natural_width());
		// A zero width has nothing to place, and scale 0 becomes 1.
		assert!(Multicell::new(0, 1, 0, 0, 0, 0, false).is_none());
		assert_eq!(Multicell::new(1, 0, 0, 0, 0, 0, false).map(Multicell::scale), Some(1));
	}

	#[test]
	fn fit_drops_a_truncated_block_but_keeps_a_whole_one() {
		let block = Multicell::new(2, 1, 0, 0, 0, 0, true).expect("a block");
		let mut line = Line::blank(4, Color::Default);
		for (col, cell) in line.cells.iter_mut().enumerate().take(2) {
			*cell = Cell {
				width: Width::Narrow,
				multicell: Some(block.offset(col as u8, 0)),
				..Cell::default()
			};
		}
		line.cells[0].ch = 'X';
		let mut intact = line.clone();
		intact.fit(4);
		assert!(intact.cells[0].multicell.is_some());
		assert_eq!(intact.cells[0].ch, 'X');
		line.fit(1);
		assert_eq!(line.cells.len(), 1);
		assert_eq!(line.cells[0], Cell::default());
	}

	#[test]
	fn block_cells_are_not_blank_and_emit_their_text_once() {
		let block = Multicell::new(2, 1, 0, 0, 0, 0, true).expect("a block");
		let mut origin = Cell { multicell: Some(block), ..Cell::default() };
		origin.ch = 'X';
		origin.extra = Some("Y".into());
		let second = Cell { multicell: Some(block.offset(1, 0)), ..Cell::default() };
		assert!(!origin.is_blank());
		assert!(!second.is_blank());
		assert!(!second.is_default_blank());
		let mut out = String::new();
		origin.push_text(&mut out);
		second.push_text(&mut out);
		assert_eq!(out, "XY");
	}
}
