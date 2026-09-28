//! Grid cells and their colors and attributes, plus the xterm 256-color
//! palette.

/// A foreground or background color as the program asked for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Color {
	/// The theme's default foreground or background.
	#[default]
	Default,
	/// An entry of the 256-color palette (0–15 are the themeable base colors).
	Indexed(u8),
	/// A 24-bit color.
	Rgb(u8, u8, u8),
}

/// Text attributes set by SGR, as a small bit set.
///
/// `INVERSE` is kept as a flag: the renderer swaps foreground and background
/// (it alone knows the theme's default colors).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Attrs(u8);

impl Attrs {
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
	/// SGR 4 (any underline style).
	pub const UNDERLINE: Self = Self(1 << 3);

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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pen {
	/// Foreground color.
	pub fg:    Color,
	/// Background color.
	pub bg:    Color,
	/// Attributes.
	pub attrs: Attrs,
}

/// One grid cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
	/// The character (a space when blank).
	pub ch:    char,
	/// Zero-width characters (combining marks, joiners) following `ch`.
	pub extra: Option<Box<str>>,
	/// Colors and attributes.
	pub pen:   Pen,
	/// Wide-character role.
	pub width: Width,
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
			ch:    ' ',
			extra: None,
			pen:   Pen { fg: Color::Default, bg, attrs: Attrs::EMPTY },
			width: Width::Narrow,
		}
	}

	/// Whether the cell is an untouched default blank.
	pub fn is_default_blank(&self) -> bool {
		self.ch == ' ' && self.extra.is_none() && self.pen == Pen::default()
	}

	/// Appends the cell's text (nothing for a wide spacer) to `out`.
	pub fn push_text(&self, out: &mut String) {
		if self.width == Width::Spacer {
			return;
		}
		out.push(self.ch);
		if let Some(extra) = &self.extra {
			out.push_str(extra);
		}
	}
}

/// One grid row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
	/// The row's cells (as many as the grid had columns when last touched).
	pub cells:   Vec<Cell>,
	/// Whether the text continues on the next row (autowrap, not a newline).
	pub wrapped: bool,
}

impl Line {
	/// A blank row of `cols` cells with background `bg`.
	pub fn blank(cols: usize, bg: Color) -> Self {
		Self { cells: vec![Cell::blank(bg); cols], wrapped: false }
	}

	/// Pads or truncates to exactly `cols` cells, never splitting a wide
	/// character.
	pub fn fit(&mut self, cols: usize) {
		self.cells.resize(cols, Cell::default());
		if let Some(last) = self.cells.last_mut()
			&& last.width == Width::Wide
		{
			*last = Cell::default();
		}
	}
}

/// The RGB value xterm uses for palette entry `index`: the 16 base colors,
/// the 6×6×6 cube and the 24-step gray ramp.
#[must_use]
pub const fn xterm_rgb(index: u8) -> (u8, u8, u8) {
	/// xterm's base colors.
	const BASE: [(u8, u8, u8); 16] = [
		(0, 0, 0),
		(205, 0, 0),
		(0, 205, 0),
		(205, 205, 0),
		(0, 0, 238),
		(205, 0, 205),
		(0, 205, 205),
		(229, 229, 229),
		(127, 127, 127),
		(255, 0, 0),
		(0, 255, 0),
		(255, 255, 0),
		(92, 92, 255),
		(255, 0, 255),
		(0, 255, 255),
		(255, 255, 255),
	];
	/// Channel values of the color cube.
	const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
	match index {
		0..=15 => BASE[index as usize],
		16..=231 => {
			let i = index - 16;
			(LEVELS[(i / 36) as usize], LEVELS[(i / 6 % 6) as usize], LEVELS[(i % 6) as usize])
		},
		_ => {
			let v = 8 + 10 * (index - 232);
			(v, v, v)
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn palette_covers_base_cube_and_ramp() {
		assert_eq!(xterm_rgb(1), (205, 0, 0));
		assert_eq!(xterm_rgb(16), (0, 0, 0));
		assert_eq!(xterm_rgb(196), (255, 0, 0));
		assert_eq!(xterm_rgb(21), (0, 0, 255));
		assert_eq!(xterm_rgb(231), (255, 255, 255));
		assert_eq!(xterm_rgb(232), (8, 8, 8));
		assert_eq!(xterm_rgb(255), (238, 238, 238));
	}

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
}
