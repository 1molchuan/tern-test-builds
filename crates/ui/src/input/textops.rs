//! Grapheme and word boundaries for caret motion and double-click selection.
//!
//! A compact subset of UAX #29: combining marks, variation selectors, emoji
//! modifiers, ZWJ sequences, regional-indicator pairs and CRLF stay together;
//! words are runs of alphanumerics (plus `_` and in-word apostrophes), like
//! macOS option-arrow motion.

/// Zero-width joiner: glues the next character into the cluster.
const ZWJ: char = '\u{200D}';

/// Whether `c` extends the preceding grapheme cluster.
const fn is_extend(c: char) -> bool {
	matches!(
		c as u32,
		0x0300..=0x036F
			| 0x0483..=0x0489
			| 0x0591..=0x05BD
			| 0x05BF
			| 0x05C1..=0x05C2
			| 0x05C4..=0x05C5
			| 0x05C7
			| 0x0610..=0x061A
			| 0x064B..=0x065F
			| 0x0670
			| 0x06D6..=0x06DC
			| 0x06DF..=0x06E4
			| 0x06E7..=0x06E8
			| 0x06EA..=0x06ED
			| 0x0900..=0x0903
			| 0x093A..=0x094F
			| 0x0951..=0x0957
			| 0x0962..=0x0963
			| 0x0E31
			| 0x0E34..=0x0E3A
			| 0x0E47..=0x0E4E
			| 0x1AB0..=0x1AFF
			| 0x1DC0..=0x1DFF
			| 0x200C
			| 0x20D0..=0x20FF
			| 0x302A..=0x302F
			| 0x3099..=0x309A
			| 0xFE00..=0xFE0F
			| 0xFE20..=0xFE2F
			| 0x1F3FB..=0x1F3FF
			| 0xE0020..=0xE007F
			| 0xE0100..=0xE01EF
	)
}

/// Whether `c` is a regional indicator (flag halves).
const fn is_regional(c: char) -> bool {
	matches!(c as u32, 0x1f1e6..=0x1f1ff)
}

/// The largest char boundary `<= at` (clamped to the string).
pub(super) fn floor_char(s: &str, at: usize) -> usize {
	let mut at = at.min(s.len());
	while !s.is_char_boundary(at) {
		at -= 1;
	}
	at
}

/// The end of the grapheme cluster starting at char boundary `at`.
pub fn next_grapheme(s: &str, at: usize) -> usize {
	let at = floor_char(s, at);
	let mut chars = s[at..].chars().peekable();
	let Some(first) = chars.next() else {
		return s.len();
	};
	let mut end = at + first.len_utf8();
	if first == '\r' && chars.peek() == Some(&'\n') {
		return end + 1;
	}
	if is_regional(first)
		&& let Some(&second) = chars.peek()
		&& is_regional(second)
	{
		end += second.len_utf8();
		chars.next();
	}
	while let Some(&c) = chars.peek() {
		if is_extend(c) {
			end += c.len_utf8();
			chars.next();
		} else if c == ZWJ {
			end += c.len_utf8();
			chars.next();
			if let Some(joined) = chars.next() {
				end += joined.len_utf8();
			}
		} else {
			break;
		}
	}
	end
}

/// The start of the grapheme cluster ending at (or containing) `at`.
pub(super) fn prev_grapheme(s: &str, at: usize) -> usize {
	let at = at.min(s.len());
	let mut boundary = 0;
	while boundary < at {
		let next = next_grapheme(s, boundary);
		if next >= at {
			return boundary;
		}
		boundary = next;
	}
	0
}

/// The largest grapheme boundary `<= at`.
pub fn snap(s: &str, at: usize) -> usize {
	let at = floor_char(s, at);
	let mut boundary = 0;
	while boundary < at {
		let next = next_grapheme(s, boundary);
		if next > at {
			break;
		}
		boundary = next;
	}
	boundary
}

/// Character classes for word motion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
	/// Whitespace.
	Space,
	/// Letters, digits, `_`, combining marks and in-word apostrophes.
	Word,
	/// Everything else.
	Punct,
}

/// `(byte offset, class)` of every char of `s`.
fn classes(s: &str) -> Vec<(usize, Class)> {
	let chars: Vec<(usize, char)> = s.char_indices().collect();
	chars
		.iter()
		.enumerate()
		.map(|(i, &(at, c))| {
			let class = if c.is_whitespace() {
				Class::Space
			} else if c.is_alphanumeric()
				|| c == '_'
				|| is_extend(c)
				|| c == ZWJ
				|| (matches!(c, '\'' | '\u{2019}')
					&& i > 0 && chars[i - 1].1.is_alphanumeric()
					&& chars
						.get(i + 1)
						.is_some_and(|&(_, next)| next.is_alphanumeric()))
			{
				Class::Word
			} else {
				Class::Punct
			};
			(at, class)
		})
		.collect()
}

/// Byte offset of class entry `i` (the string end past the last).
fn offset(s: &str, cs: &[(usize, Class)], i: usize) -> usize {
	cs.get(i).map_or(s.len(), |&(at, _)| at)
}

/// Option-left: the start of the word before `at` (skipping non-word chars).
pub(super) fn word_left(s: &str, at: usize) -> usize {
	let cs = classes(s);
	let mut i = cs.partition_point(|&(b, _)| b < at);
	while i > 0 && cs[i - 1].1 != Class::Word {
		i -= 1;
	}
	while i > 0 && cs[i - 1].1 == Class::Word {
		i -= 1;
	}
	offset(s, &cs, i)
}

/// Option-right: the end of the word after `at` (skipping non-word chars).
pub(super) fn word_right(s: &str, at: usize) -> usize {
	let cs = classes(s);
	let mut i = cs.partition_point(|&(b, _)| b < at);
	while i < cs.len() && cs[i].1 != Class::Word {
		i += 1;
	}
	while i < cs.len() && cs[i].1 == Class::Word {
		i += 1;
	}
	offset(s, &cs, i)
}

/// Byte offsets where words start, ascending: word chars after a non-word
/// char (or at the start), the stops of option-left motion. Whitespace and
/// punctuation belong to the word before them.
pub fn word_starts(s: &str) -> Vec<usize> {
	let cs = classes(s);
	cs.iter()
		.enumerate()
		.filter(|&(i, &(_, class))| class == Class::Word && (i == 0 || cs[i - 1].1 != Class::Word))
		.map(|(_, &(at, _))| at)
		.collect()
}

/// The run of same-class chars around caret `at` (double-click selection);
/// a caret right after a word selects that word.
pub(super) fn word_at(s: &str, at: usize) -> (usize, usize) {
	let cs = classes(s);
	if cs.is_empty() {
		return (0, 0);
	}
	let mut i = cs.partition_point(|&(b, _)| b < at).min(cs.len() - 1);
	if i > 0 && cs[i].0 >= at && cs[i].1 != Class::Word && cs[i - 1].1 == Class::Word {
		i -= 1;
	}
	let class = cs[i].1;
	let mut start = i;
	while start > 0 && cs[start - 1].1 == class {
		start -= 1;
	}
	let mut end = i + 1;
	while end < cs.len() && cs[end].1 == class {
		end += 1;
	}
	(cs[start].0, offset(s, &cs, end))
}

/// The line between line breaks around `at`, without its `\n` (a textarea's
/// triple-click selection).
pub(super) fn line_at(s: &str, at: usize) -> (usize, usize) {
	let at = floor_char(s, at);
	let start = s[..at].rfind('\n').map_or(0, |i| i + 1);
	let end = s[at..].find('\n').map_or(s.len(), |i| at + i);
	(start, end)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn clusters_keep_marks_modifiers_and_flags_together() {
		let s = "ae\u{301}👍🏽🇫🇷👩\u{200D}💻\r\nz";
		let mut stops = vec![0];
		while *stops.last().unwrap() < s.len() {
			stops.push(next_grapheme(s, *stops.last().unwrap()));
		}
		let clusters: Vec<&str> = stops.windows(2).map(|w| &s[w[0]..w[1]]).collect();
		assert_eq!(clusters, ["a", "e\u{301}", "👍🏽", "🇫🇷", "👩\u{200D}💻", "\r\n", "z"]);
		assert_eq!(prev_grapheme(s, s.len()), s.len() - 1);
		assert_eq!(prev_grapheme(s, 4), 1);
		assert_eq!(snap(s, 2), 1);
	}

	#[test]
	fn words_move_like_option_arrows() {
		let s = "don't stop, now";
		assert_eq!(word_right(s, 0), 5);
		assert_eq!(word_right(s, 5), 10);
		assert_eq!(word_left(s, s.len()), 12);
		assert_eq!(word_left(s, 12), 6);
		assert_eq!(word_at(s, 2), (0, 5));
		assert_eq!(word_at(s, 10), (6, 10));
		assert_eq!(word_at(s, 11), (11, 12));
	}
}
