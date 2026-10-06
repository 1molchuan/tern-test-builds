//! zsh prompt strings, as the looks build them (`%F{76}`, `%B`, `%n@%m`, …),
//! expanded to styled text the way zsh's `${(%)…}` prints them.

use stencil_color::Rgb8;

use crate::{
	cell::Color,
	prompt_bar::{StyledRun, StyledText},
	width::char_width,
};

/// What a prompt string's data escapes expand to.
pub(super) struct Env<'a> {
	/// `%n`.
	pub user: &'a str,
	/// `%m`.
	pub host: &'a str,
	/// The directory's components as `%~` shows them: `~` or the root
	/// first (`""` for `/`), then the parts.
	pub path: &'a [String],
	/// The path separator.
	pub sep:  &'a str,
}

/// Expands `s` to styled text, starting with the default pen.
pub(super) fn expand(s: &str, env: &Env<'_>) -> StyledText {
	expand_after(s, env, &mut StyledRun::default())
}

/// Expands `s` after other expansions that left zsh's attributes at
/// `attrs` (updated): zsh remembers them from one expansion to the next.
/// Text starts in the default pen, as each expansion is printed on its own,
/// but `%B` and `%b` print every remembered attribute again (zsh resets and
/// reapplies them), so a color set by an earlier expansion shows up there.
pub(super) fn expand_after(s: &str, env: &Env<'_>, attrs: &mut StyledRun) -> StyledText {
	let mut out = StyledText::default();
	let mut pen = StyledRun::default();
	let mut chars = s.chars().peekable();
	while let Some(ch) = chars.next() {
		if ch != '%' {
			push(&mut out, &pen, ch);
			continue;
		}
		let mut count = String::new();
		while let Some(d) = chars.next_if(char::is_ascii_digit) {
			count.push(d);
		}
		let Some(esc) = chars.next() else { break };
		match esc {
			'%' => push(&mut out, &pen, '%'),
			'F' | 'K' => {
				let arg = if count.is_empty() && chars.next_if_eq(&'{').is_some() {
					chars.by_ref().take_while(|&c| c != '}').collect()
				} else {
					count
				};
				if let Some(color) = color(&arg) {
					if esc == 'F' {
						(pen.fg, attrs.fg) = (color, color);
					} else {
						(pen.bg, attrs.bg) = (color, color);
					}
				}
			},
			'f' => (pen.fg, attrs.fg) = (Color::Default, Color::Default),
			'k' => (pen.bg, attrs.bg) = (Color::Default, Color::Default),
			'B' | 'b' | 'U' | 'u' => {
				match esc {
					'B' | 'b' => attrs.bold = esc == 'B',
					_ => attrs.underline = esc == 'U',
				}
				pen = attrs.clone();
				pen.text.clear();
			},
			// Standout and the zero-width markers draw nothing here.
			'S' | 's' | '{' | '}' => {},
			'n' => env.user.chars().for_each(|c| push(&mut out, &pen, c)),
			'm' => env.host.chars().for_each(|c| push(&mut out, &pen, c)),
			'~' => {
				let n = count.parse::<usize>().unwrap_or(0);
				tilde(env, n).chars().for_each(|c| push(&mut out, &pen, c));
			},
			other => {
				push(&mut out, &pen, '%');
				count.chars().for_each(|c| push(&mut out, &pen, c));
				push(&mut out, &pen, other);
			},
		}
	}
	out
}

/// The text `s` prints.
pub(super) fn plain(s: &str, env: &Env<'_>) -> String {
	expand(s, env).plain()
}

/// Whether `s` prints anything (zsh's `_npp_prints`).
pub(super) fn prints(s: &str, env: &Env<'_>) -> bool {
	!s.is_empty() && (!s.contains('%') || !expand(s, env).is_empty())
}

/// The columns `s` prints.
pub(super) fn width(s: &str, env: &Env<'_>) -> usize {
	text_width(&plain(s, env))
}

/// The columns of plain text.
pub(super) fn text_width(s: &str) -> usize {
	s.chars().map(|c| usize::from(char_width(c))).sum()
}

/// `s` with `%` doubled, so a prompt string prints it as is.
pub(super) fn escape(s: &str) -> String {
	s.replace('%', "%%")
}

/// Appends `more` to `text`, joining runs of the same style.
pub(super) fn append(text: &mut StyledText, more: StyledText) {
	for run in more.0 {
		match text.0.last_mut() {
			Some(last) if last.same_style(&run) => last.text.push_str(&run.text),
			_ => text.0.push(run),
		}
	}
}

/// Appends `ch` in `pen`'s style.
fn push(out: &mut StyledText, pen: &StyledRun, ch: char) {
	match out.0.last_mut() {
		Some(last) if last.same_style(pen) => last.text.push(ch),
		_ => {
			let mut run = pen.clone();
			run.text.push(ch);
			out.0.push(run);
		},
	}
}

/// A `%F{…}` argument: a palette index (empty is 0, as zsh has it), a
/// `#rrggbb`, one of the eight color names or `default`; `None` leaves the
/// color alone.
fn color(arg: &str) -> Option<Color> {
	if arg.bytes().all(|b| b.is_ascii_digit()) {
		return Some(Color::Indexed(arg.parse::<u32>().map_or(0, |n| n.min(255) as u8)));
	}
	if let Some(hex) = arg.strip_prefix('#')
		&& hex.len() == 6
		&& let Ok(v) = u32::from_str_radix(hex, 16)
	{
		let [_, r, g, b] = v.to_be_bytes();
		return Some(Color::Rgb(Rgb8::new(r, g, b)));
	}
	const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
	if arg == "default" {
		return Some(Color::Default);
	}
	NAMES
		.iter()
		.position(|&n| n == arg)
		.map(|i| Color::Indexed(i as u8))
}

/// `%~` (`n` 0) or `%N~`: the path with `~` for home, or its last `n`
/// components when it has more.
fn tilde(env: &Env<'_>, n: usize) -> String {
	let path = env.path;
	// `/` alone is `["", ""]`: one component.
	let comps = if path.first().is_some_and(String::is_empty) {
		path.len() - 1
	} else {
		path.len()
	};
	if n == 0 || comps <= n {
		return path.join(env.sep);
	}
	path[path.len() - n..].join(env.sep)
}
