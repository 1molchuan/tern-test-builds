//! Leaf text as source slices: the pieces a leaf block's text is made of
//! (line remainders after container prefixes and the newlines between them),
//! and the offset map that lets inline nodes borrow from the source even when
//! the joined text had to be allocated.

use std::{borrow::Cow, ops::Range};

/// Byte offset of `part` inside `src`, when `part` points into `src`.
fn offset_in(src: &str, part: &str) -> Option<usize> {
	let at = part.as_ptr().addr().wrapping_sub(src.as_ptr().addr());
	(at <= src.len() && part.len() <= src.len() - at).then_some(at)
}

/// A leaf's text: `text` is the pieces joined, borrowed from the source when
/// the pieces are adjacent there.
#[derive(Clone, Debug)]
pub struct Content<'a> {
	/// The joined text.
	text: Cow<'a, str>,
	/// For owned text: each piece with its offset in `text`.
	map:  Vec<(usize, &'a str)>,
}

impl<'a> Content<'a> {
	/// Joins `parts` (slices of `src`, or static filler such as `"\n"`).
	pub fn new(src: &'a str, parts: &[&'a str]) -> Self {
		let parts: Vec<&'a str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
		match parts.as_slice() {
			[] => return Self { text: Cow::Borrowed(""), map: Vec::new() },
			[one] => return Self { text: Cow::Borrowed(one), map: Vec::new() },
			_ => {},
		}
		let adjacent = parts.windows(2).all(|w| {
			matches!(
				(offset_in(src, w[0]), offset_in(src, w[1])),
				(Some(a), Some(b)) if a + w[0].len() == b
			)
		});
		if adjacent && let (Some(first), Some(last)) = (parts.first(), parts.last()) {
			let start = offset_in(src, first);
			let end = offset_in(src, last).map(|at| at + last.len());
			if let (Some(start), Some(end)) = (start, end) {
				return Self { text: Cow::Borrowed(&src[start..end]), map: Vec::new() };
			}
		}
		let mut text = String::with_capacity(parts.iter().map(|p| p.len()).sum());
		let mut map = Vec::with_capacity(parts.len());
		for part in parts {
			map.push((text.len(), part));
			text.push_str(part);
		}
		Self { text: Cow::Owned(text), map }
	}

	/// The joined text.
	pub fn as_str(&self) -> &str {
		&self.text
	}

	/// `range` of the text as a source slice, when it lies inside one piece.
	pub fn slice(&self, range: Range<usize>) -> Option<&'a str> {
		if let Cow::Borrowed(text) = self.text {
			return text.get(range);
		}
		let i = self
			.map
			.partition_point(|&(at, _)| at <= range.start)
			.checked_sub(1)?;
		let (at, part) = self.map[i];
		part.get(range.start - at..range.end - at)
	}

	/// `range` of the text, borrowed whenever [`Self::slice`] can borrow it.
	pub fn cow(&self, range: Range<usize>) -> Cow<'a, str> {
		match self.slice(range.clone()) {
			Some(s) => Cow::Borrowed(s),
			None => Cow::Owned(self.text[range].to_owned()),
		}
	}

	/// The text, consuming `self`.
	pub fn into_cow(self) -> Cow<'a, str> {
		self.text
	}
}

/// One line of a leaf block.
#[derive(Clone, Copy, Debug)]
pub struct Line<'a> {
	/// Spaces standing in for the unconsumed columns of a tab that a
	/// container prefix partly consumed.
	pub pad:  &'static str,
	/// The line after its container prefixes, without its line ending.
	pub text: &'a str,
	/// The line ending as a `"\n"` (a slice of the source when it has one).
	pub nl:   &'a str,
}

/// Joins `lines` with their newlines (none after the last).
pub fn join<'a>(src: &'a str, lines: &[Line<'a>]) -> Content<'a> {
	let mut parts = Vec::with_capacity(lines.len() * 3);
	for (i, line) in lines.iter().enumerate() {
		parts.push(line.pad);
		parts.push(line.text);
		if i + 1 < lines.len() {
			parts.push(line.nl);
		}
	}
	Content::new(src, &parts)
}

/// Drops the first `n` bytes of the text [`join`] makes of `lines`.
pub fn advance(lines: &mut Vec<Line<'_>>, mut n: usize) {
	let mut whole = 0;
	for line in lines.iter_mut() {
		let len = line.pad.len() + line.text.len() + line.nl.len();
		if n >= len {
			n -= len;
			whole += 1;
			continue;
		}
		let pad = n.min(line.pad.len());
		line.pad = &line.pad[pad..];
		line.text = &line.text[(n - pad).min(line.text.len())..];
		break;
	}
	lines.drain(..whole);
}
