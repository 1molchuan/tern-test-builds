//! ANSI-colored text as DOM: runs of [`stencil_notebook::ansi`] spans as
//! `span`s (the 16 ANSI colors from the theme's `--ansiN`, 256-color and
//! truecolor runs exact), web addresses as links.

use std::{fmt::Write as _, ops::Range};

use stencil_notebook::ansi::{Color, Span, Style};
use stencil_ui::{InlineStyle, NodeId, Tag, Ui, css};

use crate::view::Tern;

/// The xterm 256-color palette entry `index` as RGB: the 16 system colors
/// (xterm's defaults; Tern shows those from the theme instead), the 6×6×6
/// cube and the 24-step gray ramp.
pub fn xterm(index: u8) -> [u8; 3] {
	const SYSTEM: [[u8; 3]; 16] = [
		[0, 0, 0],
		[205, 0, 0],
		[0, 205, 0],
		[205, 205, 0],
		[0, 0, 238],
		[205, 0, 205],
		[0, 205, 205],
		[229, 229, 229],
		[127, 127, 127],
		[255, 0, 0],
		[0, 255, 0],
		[255, 255, 0],
		[92, 92, 255],
		[255, 0, 255],
		[0, 255, 255],
		[255, 255, 255],
	];
	const fn level(v: u8) -> u8 {
		if v == 0 { 0 } else { 55 + 40 * v }
	}
	match index {
		0..=15 => SYSTEM[usize::from(index)],
		16..=231 => {
			let n = index - 16;
			[level(n / 36), level(n / 6 % 6), level(n % 6)]
		},
		_ => {
			let g = 8 + 10 * (index - 232);
			[g, g, g]
		},
	}
}

/// `color` as a CSS value: `var(--ansiN)` for the 16 theme colors, else
/// the exact `rgb(…)`.
pub fn color_css(color: Color) -> String {
	match color {
		Color::Indexed(i) if i < 16 => format!("var(--ansi{i})"),
		Color::Indexed(i) => {
			let [r, g, b] = xterm(i);
			format!("rgb({r},{g},{b})")
		},
		Color::Rgb(r, g, b) => format!("rgb({r},{g},{b})"),
	}
}

/// The SGR sequence that sets `style` from scratch: prefixed to a chunk of a
/// long stream so it parses as if it followed the chunk before it.
pub fn sgr(style: &Style) -> String {
	let mut out = String::from("\x1b[0");
	for (on, code) in [
		(style.bold, 1),
		(style.dim, 2),
		(style.italic, 3),
		(style.underline, 4),
		(style.inverse, 7),
		(style.strike, 9),
	] {
		if on {
			let _ = write!(out, ";{code}");
		}
	}
	for (color, base) in [(style.fg, 38), (style.bg, 48)] {
		match color {
			Some(Color::Indexed(i)) => {
				let _ = write!(out, ";{base};5;{i}");
			},
			Some(Color::Rgb(r, g, b)) => {
				let _ = write!(out, ";{base};2;{r};{g};{b}");
			},
			None => {},
		}
	}
	out.push('m');
	out
}

/// The web addresses in `text` (`http://`, `https://`, `www.`), as byte
/// ranges: an address runs to whitespace, quotes or angle brackets, less
/// trailing sentence punctuation and unbalanced closing brackets.
pub fn links(text: &str) -> Vec<Range<usize>> {
	let mut out = Vec::new();
	let mut from = 0;
	while let Some(found) = next_start(&text[from..]) {
		let start = from + found;
		let rest = &text[start..];
		let mut end = rest
			.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`'))
			.unwrap_or(rest.len());
		// Trailing punctuation belongs to the sentence; a closing bracket
		// only to the address when it opened one.
		while let Some(last) = rest[..end].chars().next_back() {
			let unbalanced = |open: char, close: char| {
				last == close && rest[..end].matches(open).count() < rest[..end].matches(close).count()
			};
			if matches!(last, '.' | ',' | ';' | ':' | '!' | '?')
				|| unbalanced('(', ')')
				|| unbalanced('[', ']')
				|| unbalanced('{', '}')
			{
				end -= last.len_utf8();
			} else {
				break;
			}
		}
		let scheme = rest.find("://").map_or(4, |at| at + 3);
		if end > scheme {
			out.push(start..start + end);
		}
		from = start + end.max(1);
	}
	out
}

/// Where the next address starts in `text`: a scheme or `www.` at a word
/// boundary.
fn next_start(text: &str) -> Option<usize> {
	let mut from = 0;
	loop {
		let at = ["https://", "http://", "www."]
			.iter()
			.filter_map(|p| text[from..].find(p).map(|i| from + i))
			.min()?;
		let boundary = text[..at]
			.chars()
			.next_back()
			.is_none_or(|c| !c.is_alphanumeric() && c != '/' && c != '.');
		if boundary {
			return Some(at);
		}
		from = at + 1;
	}
}

/// The address a link found by [`links`] opens (`www.` gets `https://`).
pub fn href(link: &str) -> String {
	if link.starts_with("www.") {
		format!("https://{link}")
	} else {
		link.to_owned()
	}
}

/// Appends `text` to `parent`, its web addresses as `a` links.
pub fn append_linked(ui: &mut Ui<Tern>, parent: NodeId, text: &str) {
	let mut at = 0;
	for link in links(text) {
		if link.start > at {
			ui.append_text(parent, &text[at..link.start]);
		}
		let a = ui.create(Tag::A);
		ui.add_class(a, "nbo-link");
		let target = href(&text[link.clone()]);
		ui.set_attr(a, "title", target.clone());
		ui.set_attr(a, "href", target);
		ui.append_text(a, &text[link.clone()]);
		ui.append(parent, a);
		at = link.end;
	}
	if at < text.len() {
		ui.append_text(parent, &text[at..]);
	}
}

/// Inline declarations from CSS the renderer wrote (always valid).
pub fn inline(css_text: &str) -> InlineStyle {
	InlineStyle(css::parse_inline(css_text).0)
}

/// Appends `spans` to `parent`: unstyled runs as text, styled ones as
/// `span`s (`.b` bold, `.d` dim, `.i` italic, `.u` underline, `.s` struck,
/// colors inline; inverse swaps them, the page and text colors standing in
/// for missing ones).
pub fn append_spans(ui: &mut Ui<Tern>, parent: NodeId, spans: &[Span]) {
	for span in spans {
		if span.text.is_empty() {
			continue;
		}
		let style = &span.style;
		if *style == Style::default() {
			append_linked(ui, parent, &span.text);
			continue;
		}
		let el = ui.create(Tag::Span);
		for (on, class) in [
			(style.bold, "b"),
			(style.dim, "d"),
			(style.italic, "i"),
			(style.underline, "u"),
			(style.strike, "s"),
		] {
			if on {
				ui.add_class(el, class);
			}
		}
		let (fg, bg) = if style.inverse {
			(
				Some(
					style
						.bg
						.map_or_else(|| String::from("var(--nbo-bg)"), color_css),
				),
				Some(
					style
						.fg
						.map_or_else(|| String::from("var(--t1)"), color_css),
				),
			)
		} else {
			(style.fg.map(color_css), style.bg.map(color_css))
		};
		let mut decls = String::new();
		if let Some(fg) = fg {
			let _ = write!(decls, "color:{fg};");
		}
		if let Some(bg) = bg {
			let _ = write!(decls, "background:{bg};");
		}
		if !decls.is_empty() {
			ui.set_style(el, inline(&decls));
		}
		append_linked(ui, el, &span.text);
		ui.append(parent, el);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn xterm_palette_cube_and_ramp() {
		assert_eq!(xterm(16), [0, 0, 0]);
		assert_eq!(xterm(21), [0, 0, 255]);
		assert_eq!(xterm(196), [255, 0, 0]);
		assert_eq!(xterm(208), [255, 135, 0]);
		assert_eq!(xterm(231), [255, 255, 255]);
		assert_eq!(xterm(232), [8, 8, 8]);
		assert_eq!(xterm(244), [128, 128, 128]);
		assert_eq!(xterm(255), [238, 238, 238]);
		assert_eq!(xterm(9), [255, 0, 0]);
	}

	#[test]
	fn theme_colors_stay_variables() {
		assert_eq!(color_css(Color::Indexed(1)), "var(--ansi1)");
		assert_eq!(color_css(Color::Indexed(15)), "var(--ansi15)");
		assert_eq!(color_css(Color::Indexed(16)), "rgb(0,0,0)");
		assert_eq!(color_css(Color::Rgb(1, 2, 3)), "rgb(1,2,3)");
	}

	#[test]
	fn sgr_rebuilds_the_style() {
		let style = Style {
			fg: Some(Color::Indexed(160)),
			bg: Some(Color::Rgb(1, 2, 3)),
			bold: true,
			strike: true,
			..Style::default()
		};
		assert_eq!(sgr(&style), "\x1b[0;1;9;38;5;160;48;2;1;2;3m");
		assert_eq!(sgr(&Style::default()), "\x1b[0m");
		// A chunk prefixed with it parses as if it followed the last one.
		for style in [style, Style { fg: Some(Color::Indexed(3)), dim: true, inverse: true, ..style }]
		{
			let spans = stencil_notebook::ansi::parse(&(sgr(&style) + "x"));
			assert_eq!(spans.last().map(|s| s.style), Some(style));
		}
	}

	fn found(text: &str) -> Vec<&str> {
		links(text).into_iter().map(|r| &text[r]).collect()
	}

	#[test]
	fn links_stop_at_sentence_punctuation() {
		assert_eq!(found("see https://a.io/x."), ["https://a.io/x"]);
		assert_eq!(found("(http://a.io/b) and www.b.org, ok"), ["http://a.io/b", "www.b.org"]);
		assert_eq!(found("https://en.wikipedia.org/wiki/A_(b)"), [
			"https://en.wikipedia.org/wiki/A_(b)"
		]);
		assert_eq!(found("<https://a.io>"), ["https://a.io"]);
		assert_eq!(found("xhttps://a.io http:// nope"), Vec::<&str>::new());
		assert_eq!(found("a https://x.y/?q=1&r=2 b"), ["https://x.y/?q=1&r=2"]);
	}
}
