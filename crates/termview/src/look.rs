//! How a screen run is drawn: the theme's colour slots ([`Tone`], [`Back`])
//! a run's pen resolves to, and [`Inks`], the theme's colours read from the
//! grid element's `termview.css` custom properties at paint time.

use stencil_term::{Attrs, Color, Palette, Run, Underline};
use stencil_ui::{
	ComputedStyle,
	color::{Rgb8, Rgba},
	css::{Property, Value},
};

/// A colour slot of the theme or an explicit colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
	/// The theme's default foreground.
	Fg,
	/// The theme's default background.
	Bg,
	/// ANSI colour 0–15 (theme palette).
	Ansi(u8),
	/// An exact colour (palette 16–255, truecolour).
	Rgb(Rgb8),
}

impl Tone {
	/// The tone of `color` on the foreground (`fg`) or background side;
	/// `palette` resolves 256-colour entries.
	const fn of(color: Color, fg: bool, palette: &Palette) -> Self {
		match color {
			Color::Default if fg => Self::Fg,
			Color::Default => Self::Bg,
			Color::Indexed(i) if i < 16 => Self::Ansi(i),
			Color::Indexed(i) => Self::Rgb(palette.palette(i)),
			Color::Rgb(rgb) => Self::Rgb(rgb),
		}
	}
}

/// What fills a run's cells behind its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
	/// A colour slot.
	Tone(Tone),
	/// The selection.
	Selected,
	/// Search mark group 1–3 (rounded).
	Mark(u8),
}

/// How a run is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
	/// Text colour.
	pub fg:        Tone,
	/// Cell fill; `None` shows the grid's background.
	pub back:      Option<Back>,
	/// The pen's attributes (bold, dim, italic, strike, blink, hidden, …).
	pub attrs:     Attrs,
	/// Underline style.
	pub underline: Underline,
	/// Underline colour; `None` follows the text.
	pub ul_color:  Option<Tone>,
}

/// The look of `run`: inverse swaps foreground and background (defaults
/// included), the selection and then search marks replace the background,
/// underlines keep their style and colour.
/// `bold_bright`: bold text in ANSI colours 0–7 takes their bright twins
/// 8–15.
pub fn look(run: &Run, palette: &Palette, bold_bright: bool) -> Look {
	let pen = &run.pen;
	let (mut fg, mut bg) = (Tone::of(pen.fg, true, palette), Tone::of(pen.bg, false, palette));
	if bold_bright
		&& pen.attrs.contains(Attrs::BOLD)
		&& let Tone::Ansi(i @ 0..8) = fg
	{
		fg = Tone::Ansi(i + 8);
	}
	if pen.attrs.contains(Attrs::INVERSE) {
		std::mem::swap(&mut fg, &mut bg);
	}
	let back = if run.selected {
		Some(Back::Selected)
	} else if (1..=3).contains(&run.mark) {
		Some(Back::Mark(run.mark))
	} else if bg == Tone::Bg {
		None
	} else {
		Some(Back::Tone(bg))
	};
	let ul_color = match Tone::of(pen.underline_color, true, palette) {
		Tone::Fg | Tone::Bg => None,
		tone => Some(tone),
	};
	Look { fg, back, attrs: pen.attrs, underline: pen.underline, ul_color }
}

/// The theme's colours, from the grid element's custom properties
/// (`--tv-fg`, `--tv-bg`, `--tv-sel`, `--tv-m1…3`, `--ansi0…15`), and the
/// host's optional contrast minimum (`--tv-contrast`) and selection
/// gradient (`--tv-sel-a`, `--tv-sel-b`).
pub struct Inks {
	fg:           Rgba,
	bg:           Rgba,
	sel:          Rgba,
	marks:        [Rgba; 3],
	ansi:         [Rgba; 16],
	/// The find's current match (`--tv-hit`).
	pub hit:      Rgba,
	/// The WCAG ratio text is corrected to, when set above 1.
	pub contrast: Option<f64>,
	/// The selection's top and bottom colours, when both are set.
	pub sel_grad: Option<(Rgb8, Rgb8)>,
}

impl Inks {
	/// Reads the colours `style` inherits; unset or unparsable ones fall
	/// back to the foreground (text) or transparent (fills).
	pub fn of(style: &ComputedStyle) -> Self {
		let clear = Rgba::new(0.0, 0.0, 0.0, 0.0);
		let fg = var_color(style, "--tv-fg").unwrap_or(Rgba::new(0.5, 0.5, 0.5, 1.0));
		Self {
			fg,
			bg: var_color(style, "--tv-bg").unwrap_or(clear),
			sel: var_color(style, "--tv-sel").unwrap_or(clear),
			marks: ["--tv-m1", "--tv-m2", "--tv-m3"].map(|n| var_color(style, n).unwrap_or(clear)),
			ansi: std::array::from_fn(|i| var_color(style, &format!("--ansi{i}")).unwrap_or(fg)),
			hit: var_color(style, "--tv-hit").unwrap_or(Rgba::new(0.96, 0.69, 0.24, 0.85)),
			contrast: style
				.var("--tv-contrast")
				.and_then(|v| v.trim().parse::<f64>().ok())
				.filter(|&min| min > 1.0),
			sel_grad: var_color(style, "--tv-sel-a")
				.zip(var_color(style, "--tv-sel-b"))
				.map(|(a, b)| (a.to_rgba8().rgb(), b.to_rgba8().rgb())),
		}
	}

	/// The colour of `tone`.
	pub fn tone(&self, tone: Tone) -> Rgba {
		match tone {
			Tone::Fg => self.fg,
			Tone::Bg => self.bg,
			Tone::Ansi(i) => self.ansi[usize::from(i & 15)],
			Tone::Rgb(rgb) => rgb.into(),
		}
	}

	/// The fill of `back`.
	pub fn back(&self, back: Back) -> Rgba {
		match back {
			Back::Tone(tone) => self.tone(tone),
			Back::Selected => self.sel,
			Back::Mark(n) => self.marks[usize::from(n.clamp(1, 3) - 1)],
		}
	}
}

/// Custom property `name` of `style` parsed as a colour.
fn var_color(style: &ComputedStyle, name: &str) -> Option<Rgba> {
	match stencil_ui::css::parse_value(Property::Color, style.var(name)?.trim()).ok()? {
		Value::Color(c) => Some(c),
		_ => None,
	}
}

/// Columns each character of `run` covers: 1 or 2 when every character is
/// that wide, `None` when the run mixes widths.
pub fn char_cols(run: &Run) -> Option<u16> {
	let count = run.text.chars().count();
	if count == usize::from(run.cols) {
		Some(1)
	} else if count * 2 == usize::from(run.cols) {
		Some(2)
	} else {
		None
	}
}

/// The character at column `col` of a row's `runs` and the columns it
/// covers; empty when the cell is blank or its run mixes widths.
pub fn cell_text(runs: &[Run], col: u16) -> (String, u16) {
	let Some(run) = runs.iter().find(|r| (r.col..r.col + r.cols).contains(&col)) else {
		return (String::new(), 1);
	};
	let Some(w) = char_cols(run) else {
		return (String::new(), 1);
	};
	let ch = run
		.text
		.chars()
		.nth(usize::from((col - run.col) / w))
		.unwrap_or(' ');
	(ch.to_string(), w)
}

#[cfg(test)]
mod tests {
	use stencil_term::{Marker, Screen};

	use super::*;

	/// The first run of `ab` printed after escape sequence(s) `sgr`,
	/// selected when `selected`.
	fn run(sgr: &str, selected: bool) -> Run {
		let mut screen = Screen::new(20, 1);
		screen.feed(format!("{sgr}ab").as_bytes());
		if selected {
			screen.select((0, 0), (0, 1));
		}
		screen.runs(0).swap_remove(0)
	}

	/// The look of `ab` printed after `sgr`.
	fn look_of(sgr: &str) -> Look {
		look(&run(sgr, false), &Palette::default(), false)
	}

	#[test]
	fn default_run_uses_the_theme_defaults() {
		let l = look_of("");
		assert_eq!((l.fg, l.back, l.ul_color), (Tone::Fg, None, None));
	}

	#[test]
	fn base_colours_use_the_theme_palette_and_others_are_exact() {
		let l = look_of("\x1b[31;104m");
		assert_eq!((l.fg, l.back), (Tone::Ansi(1), Some(Back::Tone(Tone::Ansi(12)))));
		let l = look_of("\x1b[38;5;196;48;2;1;2;3m");
		assert_eq!(l.fg, Tone::Rgb(Palette::default().palette(196)));
		assert_eq!(l.back, Some(Back::Tone(Tone::Rgb(Rgb8::new(1, 2, 3)))));
	}

	#[test]
	fn inverse_swaps_colours_including_defaults() {
		let l = look_of("\x1b[7m");
		assert_eq!((l.fg, l.back), (Tone::Bg, Some(Back::Tone(Tone::Fg))));
		let l = look_of("\x1b[38;2;255;0;0;44;7m");
		assert_eq!(
			(l.fg, l.back),
			(Tone::Ansi(4), Some(Back::Tone(Tone::Rgb(Rgb8::new(255, 0, 0)))))
		);
	}

	#[test]
	fn selection_replaces_the_background_and_keeps_the_text_colour() {
		let l = look(&run("\x1b[33;48;2;9;9;9m", true), &Palette::default(), false);
		assert_eq!((l.fg, l.back), (Tone::Ansi(3), Some(Back::Selected)));
	}

	#[test]
	fn search_marks_replace_the_background_below_the_selection() {
		let mut screen = Screen::new(20, 1);
		screen.feed(b"\x1b[41mfind me");
		screen.set_marker(Marker::itext("FIND", 1).ok());
		let back = |r: &Run| look(r, &Palette::default(), false).back;
		let runs = screen.runs(0);
		assert_eq!(back(&runs[0]), Some(Back::Mark(1)));
		assert_eq!(back(&runs[1]), Some(Back::Tone(Tone::Ansi(1))));
		screen.select((0, 0), (0, 6));
		assert_eq!(back(&screen.runs(0)[0]), Some(Back::Selected));
	}

	#[test]
	fn bold_base_colours_brighten_only_when_asked() {
		let fg = |sgr: &str, bright: bool| look(&run(sgr, false), &Palette::default(), bright).fg;
		assert_eq!(fg("\x1b[1;31m", true), Tone::Ansi(9));
		assert_eq!(fg("\x1b[1;31m", false), Tone::Ansi(1));
		// Already bright, not bold, or the default colour: unchanged.
		assert_eq!(fg("\x1b[1;91m", true), Tone::Ansi(9));
		assert_eq!(fg("\x1b[31m", true), Tone::Ansi(1));
		assert_eq!(fg("\x1b[1m", true), Tone::Fg);
	}

	#[test]
	fn underline_colour_is_kept_only_when_set() {
		let l = look_of("\x1b[4:2;58;5;9m");
		assert_eq!((l.underline, l.ul_color), (Underline::Double, Some(Tone::Ansi(9))));
		assert_eq!(look_of("\x1b[4m").ul_color, None);
	}

	#[test]
	fn cursor_cell_text_follows_character_widths() {
		let mut screen = Screen::new(20, 1);
		screen.feed("   xyz\x1b[31m日本".as_bytes());
		let runs = screen.runs(0);
		assert_eq!(cell_text(&runs, 4), (String::from("y"), 1));
		assert_eq!(cell_text(&runs, 6), (String::from("日"), 2));
		assert_eq!(cell_text(&runs, 8), (String::from("本"), 2));
		assert_eq!(cell_text(&runs, 12), (String::new(), 1));
	}
}
