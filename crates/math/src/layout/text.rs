//! Text runs (`\text`, `\textbf`, operator names, unknown commands): the
//! font's upright Latin for regular text, the Unicode mathematical
//! alphanumerics for bold, italic, sans-serif and monospace.

use stencil_color::Rgba8;

use super::{St, boxes::MathBox, node::MISSING_ADVANCE};
use crate::{ast::TextFont, font::font};

/// Typesets `text` in `text_font` at the size of `st`.
pub(super) fn run(text: &str, text_font: TextFont, st: St, color: Option<Rgba8>) -> MathBox {
	let font = font();
	let scale = st.scale();
	let mut out = MathBox::default();
	for ch in text.chars() {
		let glyph = font.glyph(styled(ch, text_font)).or_else(|| font.glyph(ch));
		match glyph {
			Some(glyph) => out.append(MathBox::glyph(font.at_level(glyph, st.level()), scale, color)),
			None if ch.is_whitespace() => {
				out.width += font
					.glyph(' ')
					.map_or(MISSING_ADVANCE, |space| font.advance(space))
					* scale;
			},
			None => out.width += MISSING_ADVANCE * scale,
		}
	}
	out
}

/// `ch` in the mathematical alphanumeric block of `text_font`; unchanged
/// when the block has no such character.
fn styled(ch: char, text_font: TextFont) -> char {
	// (capital A, small a, digit zero) of each alphabet; 0 = none.
	let (upper, lower, digit) = match text_font {
		TextFont::Regular => return ch,
		TextFont::Bold => (0x1d400, 0x1d41a, 0x1d7ce),
		TextFont::Italic => (0x1d434, 0x1d44e, 0),
		TextFont::Sans => (0x1d5a0, 0x1d5ba, 0x1d7e2),
		TextFont::Mono => (0x1d670, 0x1d68a, 0x1d7f6),
	};
	// The italic h lives in the Letterlike Symbols block.
	if text_font == TextFont::Italic && ch == 'h' {
		return 'ℎ';
	}
	let code = match ch {
		'A'..='Z' => upper + (ch as u32 - 'A' as u32),
		'a'..='z' => lower + (ch as u32 - 'a' as u32),
		'0'..='9' if digit != 0 => digit + (ch as u32 - '0' as u32),
		_ => return ch,
	};
	char::from_u32(code).unwrap_or(ch)
}
