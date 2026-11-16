//! Line breaks, points and the CRLF rules every other module shares.
//!
//! Three terminators end a line: `\n`, `\r\n` and a lone `\r` (classic Mac
//! files). `\r\n` is one break, so a position between its two bytes is still
//! on the line the pair ends: a break *ends* after its last byte, and
//! "breaks before `at`" counts breaks whose end is `<= at`.
//!
//! The functions here work on byte slices. The rope never splits a `\r\n`
//! pair across leaves, so a `\r` at the end of a slice that is a whole leaf is
//! a complete lone-`\r` break; callers that cut a slice mid-leaf pass the byte
//! after the cut where it matters ([`count_before`]).

use memchr::{memchr, memchr_iter, memchr2, memchr2_iter, memrchr2};

/// A position as a zero-based line and a byte column within that line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Point {
	/// Zero-based line index.
	pub line: u32,
	/// Byte offset from the line's start.
	pub col:  u32,
}

impl Point {
	/// The point at `line`, byte column `col`.
	#[must_use]
	pub const fn new(line: u32, col: u32) -> Self {
		Self { line, col }
	}
}

/// Whether `b` is a line-terminator byte (`\n` or `\r`).
#[must_use]
pub const fn is_break_byte(b: u8) -> bool {
	b == b'\n' || b == b'\r'
}

/// The terminators of `bytes` in order, as `start..end` byte ranges (`\r\n`
/// is one two-byte break).
#[must_use]
pub fn breaks(bytes: &[u8]) -> Breaks<'_> {
	Breaks { bytes, inner: memchr2_iter(b'\n', b'\r', bytes), skip: None }
}

/// Iterator over line terminators, see [`breaks`].
pub struct Breaks<'a> {
	/// The scanned bytes.
	bytes: &'a [u8],
	/// Positions of `\n` and `\r`.
	inner: memchr::Memchr2<'a>,
	/// The `\n` of a `\r\n` already reported.
	skip:  Option<usize>,
}

impl Iterator for Breaks<'_> {
	type Item = std::ops::Range<usize>;

	fn next(&mut self) -> Option<Self::Item> {
		loop {
			let at = self.inner.next()?;
			if self.skip.take() == Some(at) {
				continue;
			}
			if self.bytes[at] == b'\r' && self.bytes.get(at + 1) == Some(&b'\n') {
				self.skip = Some(at + 1);
				return Some(at..at + 2);
			}
			return Some(at..at + 1);
		}
	}
}

/// Number of line breaks in `bytes` (a trailing `\r` counts).
#[must_use]
pub fn count(bytes: &[u8]) -> usize {
	if memchr(b'\r', bytes).is_none() {
		return memchr_iter(b'\n', bytes).count();
	}
	breaks(bytes).count()
}

/// Number of breaks in `bytes` ending at or before `at`: a `\r` at `at - 1`
/// whose `\n` sits at `at` is not complete yet.
#[must_use]
pub fn count_before(bytes: &[u8], at: usize) -> usize {
	let split = at > 0 && at < bytes.len() && bytes[at - 1] == b'\r' && bytes[at] == b'\n';
	count(&bytes[..at]) - usize::from(split)
}

/// The end of the `n`th break (1-based) in `bytes`, if it has `n` breaks.
#[must_use]
pub fn nth_end(bytes: &[u8], n: usize) -> Option<usize> {
	if n == 0 {
		return Some(0);
	}
	// Whole `\r`-free blocks are skipped by their `\n` count (one vector pass
	// each) instead of visiting every break.
	let mut left = n;
	let mut base = 0;
	for block in bytes.as_chunks::<64>().0 {
		#[expect(clippy::naive_bytecount, reason = "a fixed 64-byte block vectorizes as is")]
		let count = block.iter().filter(|&&b| b == b'\n').count();
		if count >= left || block.contains(&b'\r') {
			break;
		}
		left -= count;
		base += block.len();
	}
	// Skipped blocks contain no CR, so a CRLF pair cannot straddle `base`.
	breaks(&bytes[base..]).nth(left - 1).map(|r| base + r.end)
}

/// The first break starting at or after `from`.
#[must_use]
pub fn next_break(bytes: &[u8], from: usize) -> Option<std::ops::Range<usize>> {
	let at = from + memchr2(b'\n', b'\r', &bytes[from..])?;
	let two = bytes[at] == b'\r' && bytes.get(at + 1) == Some(&b'\n');
	Some(at..at + 1 + usize::from(two))
}

/// The last break ending at or before `at` (a `\r` whose `\n` is at `at` is
/// not complete).
#[must_use]
pub fn last_break_before(bytes: &[u8], at: usize) -> Option<std::ops::Range<usize>> {
	let mut end = at;
	loop {
		let i = memrchr2(b'\n', b'\r', &bytes[..end])?;
		if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
			if i + 1 < at {
				return Some(i..i + 2);
			}
			end = i;
			continue;
		}
		if bytes[i] == b'\n' && i > 0 && bytes[i - 1] == b'\r' {
			return Some(i - 1..i + 1);
		}
		return Some(i..i + 1);
	}
}

/// The length (0, 1 or 2) of the terminator ending exactly at `end` in
/// `bytes` (`bytes[..end]` ends with it).
#[must_use]
pub fn terminator_before(bytes: &[u8], end: usize) -> usize {
	match bytes[..end] {
		[.., b'\r', b'\n'] => 2,
		[.., b'\n' | b'\r'] => 1,
		_ => 0,
	}
}

/// Number of chars in UTF-8 `bytes` (non-continuation bytes; a vectorised
/// count).
#[must_use]
pub fn char_count(bytes: &[u8]) -> usize {
	bytes.iter().filter(|&&b| (b as i8) >= -0x40).count()
}

/// Number of UTF-16 code units in UTF-8 `bytes` (chars plus one per
/// four-byte sequence).
#[must_use]
pub fn utf16_count(bytes: &[u8]) -> usize {
	char_count(bytes) + bytes.iter().filter(|&&b| b >= 0xf0).count()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn crlf_is_one_break_and_lone_cr_counts() {
		let s = b"a\r\nb\rc\nd\r";
		let found: Vec<_> = breaks(s).collect();
		assert_eq!(found, [1..3, 4..5, 6..7, 8..9]);
		assert_eq!(count(s), 4);
		assert_eq!(count_before(s, 2), 0, "between \\r and \\n the break is incomplete");
		assert_eq!(count_before(s, 3), 1);
		assert_eq!(nth_end(s, 2), Some(5));
		assert_eq!(nth_end(s, 5), None);
		assert_eq!(next_break(s, 3), Some(4..5));
		assert_eq!(last_break_before(s, 2), None);
		assert_eq!(last_break_before(s, 3), Some(1..3));
		assert_eq!(last_break_before(s, 6), Some(4..5));
		assert_eq!(terminator_before(s, 3), 2);
		assert_eq!(terminator_before(s, 5), 1);
		assert_eq!(terminator_before(s, 4), 0);
	}

	#[test]
	fn nth_end_matches_breaks_across_block_boundaries() {
		let check = |bytes: &[u8], label: &dyn std::fmt::Display| {
			let count = breaks(bytes).count();
			for n in 0..=count + 1 {
				let expected = if n == 0 {
					Some(0)
				} else {
					breaks(bytes).nth(n - 1).map(|r| r.end)
				};
				assert_eq!(nth_end(bytes, n), expected, "{label}, n={n}");
			}
		};
		let patterns: &[&[u8]] = &[b"", b"\n", b"\r\n", b"\r", b"\n\r\n\r"];
		for len in [0, 63, 64, 65, 2040] {
			for &pattern in patterns {
				for offset in 0..64 {
					let bytes: Vec<_> = (0..len)
						.map(|i| pattern.get((i + offset) % 64).copied().unwrap_or(b'x'))
						.collect();
					check(&bytes, &format_args!("len={len}, pattern={pattern:?}, offset={offset}"));
				}
			}
			// Many LF-only lines per block, then the same with one `\r` (lone
			// and paired) somewhere past the first blocks.
			for line in [1, 2, 7, 60] {
				let lf: Vec<_> = (0..len)
					.map(|i| if i % line == line - 1 { b'\n' } else { b'x' })
					.collect();
				check(&lf, &format_args!("len={len}, line={line}"));
				for cr in [100, 127, 128, 1000] {
					if cr < len {
						let mut bytes = lf.clone();
						bytes[cr] = b'\r';
						check(&bytes, &format_args!("len={len}, line={line}, cr={cr}"));
					}
				}
			}
		}
	}

	#[test]
	fn unit_counts_follow_utf8_and_utf16() {
		let s = "aé中😀";
		assert_eq!(char_count(s.as_bytes()), 4);
		assert_eq!(utf16_count(s.as_bytes()), 5);
	}
}
