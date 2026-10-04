//! SGR: select graphic rendition, applied to the pen.

use stencil_color::Rgb8;

use crate::{
	cell::{Attrs, Color, Pen, Style, Underline},
	parser::Params,
};

/// Clamps a parameter to a color channel or palette index.
fn byte(value: u32) -> u8 {
	u8::try_from(value).unwrap_or(u8::MAX)
}

/// Parses an extended color (`38`/`48`/`58`) whose selector is `first`:
/// either colon subparameters in `first` or the following semicolon
/// parameters.
fn extended_color<'a>(first: &[u32], rest: &mut impl Iterator<Item = &'a [u32]>) -> Option<Color> {
	if first.len() > 1 {
		return match first[1..] {
			[5, index, ..] => Some(Color::Indexed(byte(index))),
			[2, _, r, g, b, ..] | [2, r, g, b] => {
				Some(Color::Rgb(Rgb8::new(byte(r), byte(g), byte(b))))
			},
			_ => None,
		};
	}
	match rest.next()?.first()? {
		5 => Some(Color::Indexed(byte(*rest.next()?.first()?))),
		2 => {
			let mut channel = || rest.next().and_then(|p| p.first().copied()).map(byte);
			Some(Color::Rgb(Rgb8::new(channel()?, channel()?, channel()?)))
		},
		_ => None,
	}
}

/// Applies SGR parameters to the packed `style`, exactly as
/// [`apply_sgr_groups`] would to its [`Pen`]; no parameters at all reset it.
/// Plain codes change the packed words in place
/// ([`Style::apply_simple_sgr`]); from the first group that takes more
/// (sub-parameters, an extended color) on, the rest go through the pen.
pub(super) fn apply_sgr(style: &mut Style, params: &Params) {
	if params.is_empty() {
		*style = Style::DEFAULT;
		return;
	}
	for i in 0..params.len() {
		let group = params.group(i);
		if group.len() > 1 || !style.apply_simple_sgr(group[0]) {
			let mut pen = style.pen();
			apply_sgr_groups(&mut pen, (i..params.len()).map(|i| params.group(i)));
			*style = Style::new(&pen);
			return;
		}
	}
}

/// Applies SGR parameter groups (each `;`-separated group with its `:`
/// sub-parameters) to `pen`; an empty list resets it, as an SGR with no
/// parameters does.
pub(super) fn apply_sgr_groups<'a>(pen: &mut Pen, groups: impl IntoIterator<Item = &'a [u32]>) {
	let mut iter = groups.into_iter().peekable();
	if iter.peek().is_none() {
		*pen = Pen::default();
		return;
	}
	while let Some(param) = iter.next() {
		match param[0] {
			0 => *pen = Pen::default(),
			1 => pen.attrs.insert(Attrs::BOLD),
			2 => pen.attrs.insert(Attrs::DIM),
			3 => pen.attrs.insert(Attrs::ITALIC),
			4 => {
				pen.underline = match param.get(1).copied().unwrap_or(1) {
					0 => Underline::None,
					1 => Underline::Straight,
					2 => Underline::Double,
					3 => Underline::Curly,
					4 => Underline::Dotted,
					_ => Underline::Dashed,
				};
			},
			5 => pen.attrs.insert(Attrs::BLINK),
			7 => pen.attrs.insert(Attrs::INVERSE),
			8 => pen.attrs.insert(Attrs::HIDDEN),
			9 => pen.attrs.insert(Attrs::STRIKE),
			21 => pen.underline = Underline::Double,
			22 => {
				pen.attrs.remove(Attrs::BOLD);
				pen.attrs.remove(Attrs::DIM);
			},
			23 => pen.attrs.remove(Attrs::ITALIC),
			24 => pen.underline = Underline::None,
			25 => pen.attrs.remove(Attrs::BLINK),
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
				pen.underline_color = extended_color(param, &mut iter).unwrap_or(pen.underline_color);
			},
			59 => pen.underline_color = Color::Default,
			n @ 90..=97 => pen.fg = Color::Indexed((n - 90 + 8) as u8),
			n @ 100..=107 => pen.bg = Color::Indexed((n - 100 + 8) as u8),
			221 => pen.attrs.remove(Attrs::BOLD),
			222 => pen.attrs.remove(Attrs::DIM),
			_ => {},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::screen::Screen;

	/// The groups of an SGR parameter string, as the parser splits them.
	fn groups(params: &str) -> Vec<Vec<u32>> {
		params
			.split(';')
			.map(|group| group.split(':').map(|v| v.parse().unwrap_or(0)).collect())
			.collect()
	}

	#[test]
	fn packed_sgr_matches_the_pen() {
		let cases = [
			"1;2;3;4;5;7;8;9",
			"31;42;4",
			"1;22;3;23;4;24;5;25;7;27;8;28;9;29",
			"21;24;4:3;4:0",
			"91;101;39;49",
			"38;5;196;48;2;1;2;3;1",
			"1;38:2::10:20:30;4:2;58;5;3;59",
			"0;1;0",
			"35;221;1;2;222;8",
			"38;5",
			"48;2;1",
			"6;10;53;73;99;200;300",
			"97;107;37;47;30;40",
		];
		let mut s = Screen::new(10, 2);
		for (i, case) in cases.iter().enumerate() {
			// From the default pen and from the one the previous case left.
			for start in [Pen::default(), s.cursor.style.pen()] {
				s.cursor.style = Style::new(&start);
				s.feed(format!("\x1b[{case}m").as_bytes());
				let mut pen = start;
				let groups = groups(case);
				apply_sgr_groups(&mut pen, groups.iter().map(Vec::as_slice));
				assert_eq!(s.cursor.style, Style::new(&pen), "case {i}: {case}");
			}
		}
		s.feed(b"\x1b[1;31m\x1b[m");
		assert_eq!(s.cursor.style, Style::DEFAULT);
	}
}
