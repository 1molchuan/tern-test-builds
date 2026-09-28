//! How a screen run is drawn: CSS classes for the theme's 16 ANSI colours,
//! the attributes, the selection and search marks; inline declarations for
//! exact (256-colour, truecolour) colours.

use std::fmt::Write as _;

use stencil_term::{Attrs, Color, Palette, Run, Underline};

/// Classes for foreground ANSI colours 0–15 (`termview.css`).
const FG: [&str; 16] = [
	"tv-f0", "tv-f1", "tv-f2", "tv-f3", "tv-f4", "tv-f5", "tv-f6", "tv-f7", "tv-f8", "tv-f9",
	"tv-f10", "tv-f11", "tv-f12", "tv-f13", "tv-f14", "tv-f15",
];
/// Classes for background ANSI colours 0–15.
const BG: [&str; 16] = [
	"tv-b0", "tv-b1", "tv-b2", "tv-b3", "tv-b4", "tv-b5", "tv-b6", "tv-b7", "tv-b8", "tv-b9",
	"tv-b10", "tv-b11", "tv-b12", "tv-b13", "tv-b14", "tv-b15",
];
/// Classes for search mark groups 1–3.
const MARK: [&str; 3] = ["tv-m1", "tv-m2", "tv-m3"];

/// A colour slot of the theme or an explicit colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
	/// The theme's default foreground.
	Fg,
	/// The theme's default background.
	Bg,
	/// ANSI colour 0–15 (theme palette).
	Ansi(u8),
	/// An exact colour (palette 16–255, truecolour).
	Rgb(u8, u8, u8),
}

impl Tone {
	/// The tone of `color` on the foreground (`fg`) or background side;
	/// `palette` resolves 256-colour entries.
	const fn of(color: Color, fg: bool, palette: &Palette) -> Self {
		match color {
			Color::Default if fg => Self::Fg,
			Color::Default => Self::Bg,
			Color::Indexed(i) if i < 16 => Self::Ansi(i),
			Color::Indexed(i) => {
				let rgb = palette.palette(i);
				Self::Rgb(rgb.r, rgb.g, rgb.b)
			},
			Color::Rgb(r, g, b) => Self::Rgb(r, g, b),
		}
	}
}

/// How a run is drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look {
	/// Classes.
	pub classes: Vec<&'static str>,
	/// Inline declarations, each ending in `;`.
	pub style:   String,
}

/// The look of `run`: inverse swaps foreground and background (defaults
/// included), the selection and then search marks replace the background,
/// underlines keep their style and colour, hidden text takes no colour.
/// `bold_bright`: bold text in ANSI colours 0–7 takes their bright twins
/// 8–15.
pub fn look(run: &Run, palette: &Palette, bold_bright: bool) -> Look {
	let mut out = Look::default();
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
	match fg {
		Tone::Fg => {},
		Tone::Bg => out.classes.push("tv-fbg"),
		Tone::Ansi(i) => out.classes.push(FG[usize::from(i)]),
		Tone::Rgb(r, g, b) => {
			let _ = write!(out.style, "color:#{r:02x}{g:02x}{b:02x};");
		},
	}
	if run.selected {
		out.classes.push("tv-sel");
	} else if let Some(&mark) = MARK.get(usize::from(run.mark).wrapping_sub(1)) {
		out.classes.push(mark);
	} else {
		match bg {
			Tone::Bg => {},
			Tone::Fg => out.classes.push("tv-bfg"),
			Tone::Ansi(i) => out.classes.push(BG[usize::from(i)]),
			Tone::Rgb(r, g, b) => {
				let _ = write!(out.style, "background-color:#{r:02x}{g:02x}{b:02x};");
			},
		}
	}
	for (attr, class) in [
		(Attrs::BOLD, "tv-bold"),
		(Attrs::DIM, "tv-dim"),
		(Attrs::ITALIC, "tv-it"),
		(Attrs::STRIKE, "tv-strike"),
		(Attrs::BLINK, "tv-blink"),
		(Attrs::HIDDEN, "tv-hidden"),
	] {
		if pen.attrs.contains(attr) {
			out.classes.push(class);
		}
	}
	let underline = match pen.underline {
		Underline::None => None,
		Underline::Straight => Some("tv-u"),
		Underline::Double => Some("tv-u2"),
		Underline::Curly => Some("tv-uc"),
		Underline::Dotted => Some("tv-ud"),
		Underline::Dashed => Some("tv-uh"),
	};
	if let Some(class) = underline {
		if class != "tv-u" {
			out.classes.push("tv-u");
		}
		out.classes.push(class);
		let color = match Tone::of(pen.underline_color, true, palette) {
			Tone::Ansi(i) => Some(format!("var(--ansi{i})")),
			Tone::Rgb(r, g, b) => Some(format!("#{r:02x}{g:02x}{b:02x}")),
			Tone::Fg | Tone::Bg => None,
		};
		if let Some(color) = color {
			let _ = write!(out.style, "text-decoration-color:{color};");
		}
	}
	out
}

/// The character at column `col` of a row's `runs` and the columns it
/// covers; empty when the cell is blank or its run mixes widths.
pub fn cell_text(runs: &[Run], col: u16) -> (String, u16) {
	let Some(run) = runs.iter().find(|r| (r.col..r.col + r.cols).contains(&col)) else {
		return (String::new(), 1);
	};
	let count = run.text.chars().count();
	if count == usize::from(run.cols) {
		let ch = run
			.text
			.chars()
			.nth(usize::from(col - run.col))
			.unwrap_or(' ');
		return (ch.to_string(), 1);
	}
	if count * 2 == usize::from(run.cols) {
		// Only wide characters: every character covers two columns.
		let ch = run
			.text
			.chars()
			.nth(usize::from(col - run.col) / 2)
			.unwrap_or(' ');
		return (ch.to_string(), 2);
	}
	(String::new(), 1)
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
	fn default_run_has_no_classes_or_style() {
		assert_eq!(look_of(""), Look::default());
	}

	#[test]
	fn base_colours_use_the_theme_palette_and_others_are_exact() {
		let l = look_of("\x1b[31;104m");
		assert_eq!(l.classes, ["tv-f1", "tv-b12"]);
		assert!(l.style.is_empty());
		let l = look_of("\x1b[38;5;196;48;2;1;2;3m");
		let rgb = Palette::default().palette(196);
		let (r, g, b) = (rgb.r, rgb.g, rgb.b);
		assert_eq!(l.style, format!("color:#{r:02x}{g:02x}{b:02x};background-color:#010203;"));
		assert!(l.classes.is_empty());
	}

	#[test]
	fn inverse_swaps_colours_including_defaults() {
		assert_eq!(look_of("\x1b[7m").classes, ["tv-fbg", "tv-bfg"]);
		assert_eq!(look_of("\x1b[32;7m").classes, ["tv-fbg", "tv-b2"]);
		let l = look_of("\x1b[38;2;255;0;0;44;7m");
		assert_eq!(l.classes, ["tv-f4"]);
		assert_eq!(l.style, "background-color:#ff0000;");
	}

	#[test]
	fn selection_replaces_the_background_and_keeps_the_text_colour() {
		let l = look(&run("\x1b[33;48;2;9;9;9m", true), &Palette::default(), false);
		assert_eq!(l.classes, ["tv-f3", "tv-sel"]);
		assert!(l.style.is_empty());
	}

	#[test]
	fn search_marks_replace_the_background_below_the_selection() {
		let mut screen = Screen::new(20, 1);
		screen.feed(b"\x1b[41mfind me");
		screen.set_marker(Marker::itext("FIND", 1).ok());
		let runs = screen.runs(0);
		assert_eq!(look(&runs[0], &Palette::default(), false).classes, ["tv-m1"]);
		assert_eq!(look(&runs[1], &Palette::default(), false).classes, ["tv-b1"]);
		screen.select((0, 0), (0, 6));
		let runs = screen.runs(0);
		assert_eq!(look(&runs[0], &Palette::default(), false).classes, ["tv-sel"]);
	}

	#[test]
	fn bold_base_colours_brighten_only_when_asked() {
		let bold = |sgr: &str, bright: bool| look(&run(sgr, false), &Palette::default(), bright).classes;
		assert_eq!(bold("\x1b[1;31m", true), ["tv-f9", "tv-bold"]);
		assert_eq!(bold("\x1b[1;31m", false), ["tv-f1", "tv-bold"]);
		// Already bright, not bold, or the default colour: unchanged.
		assert_eq!(bold("\x1b[1;91m", true), ["tv-f9", "tv-bold"]);
		assert_eq!(bold("\x1b[31m", true), ["tv-f1"]);
		assert_eq!(bold("\x1b[1m", true), ["tv-bold"]);
	}

	#[test]
	fn attributes_map_to_classes() {
		let l = look_of("\x1b[1;2;3;9;5;8m");
		assert_eq!(l.classes, ["tv-bold", "tv-dim", "tv-it", "tv-strike", "tv-blink", "tv-hidden"]);
	}

	#[test]
	fn underline_styles_and_colours() {
		assert_eq!(look_of("\x1b[4m").classes, ["tv-u"]);
		assert_eq!(look_of("\x1b[4:3m").classes, ["tv-u", "tv-uc"]);
		let l = look_of("\x1b[4:2;58;5;9m");
		assert_eq!(l.classes, ["tv-u", "tv-u2"]);
		assert_eq!(l.style, "text-decoration-color:var(--ansi9);");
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
