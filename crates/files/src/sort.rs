//! The one order of a folder's entries.
//!
//! Folders first, then names compared
//! case-insensitively and naturally (`file2` < `file10`), ties broken by the
//! raw bytes so the order is total. Files and the pickers share it.

use std::cmp::Ordering;

/// Folders first, then [`natural_cmp`] on the names.
pub fn order(a_dir: bool, a: &[u8], b_dir: bool, b: &[u8]) -> Ordering {
	b_dir.cmp(&a_dir).then_with(|| natural_cmp(a, b))
}

/// Case-folded natural compare of two names (raw bytes, UTF-8 or not):
/// runs of ASCII digits compare by value, everything else by lowercase
/// character; equal-looking names fall back to their bytes.
pub fn natural_cmp(a: &[u8], b: &[u8]) -> Ordering {
	let (mut i, mut j) = (0, 0);
	while i < a.len() && j < b.len() {
		let (x, y) = (a[i], b[j]);
		if x.is_ascii_digit() && y.is_ascii_digit() {
			let (end_a, end_b) = (digits_end(a, i), digits_end(b, j));
			match cmp_numbers(&a[i..end_a], &b[j..end_b]) {
				Ordering::Equal => {},
				other => return other,
			}
			(i, j) = (end_a, end_b);
			continue;
		}
		if x.is_ascii() && y.is_ascii() {
			match x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()) {
				Ordering::Equal => {},
				other => return other,
			}
			(i, j) = (i + 1, j + 1);
			continue;
		}
		let (cx, nx) = decode(a, i);
		let (cy, ny) = decode(b, j);
		match fold(cx).cmp(&fold(cy)) {
			Ordering::Equal => {},
			other => return other,
		}
		(i, j) = (i + nx, j + ny);
	}
	(a.len() - i).cmp(&(b.len() - j)).then_with(|| a.cmp(b))
}

/// Where the run of ASCII digits starting at `at` ends.
fn digits_end(s: &[u8], at: usize) -> usize {
	s[at..]
		.iter()
		.position(|c| !c.is_ascii_digit())
		.map_or(s.len(), |n| at + n)
}

/// Two digit runs by value (any length), then fewer leading zeros first.
fn cmp_numbers(a: &[u8], b: &[u8]) -> Ordering {
	fn trim(s: &[u8]) -> &[u8] {
		&s[s.iter().take_while(|&&c| c == b'0').count()..]
	}
	let (ta, tb) = (trim(a), trim(b));
	ta.len()
		.cmp(&tb.len())
		.then_with(|| ta.cmp(tb))
		.then_with(|| a.len().cmp(&b.len()))
}

/// The character at `at` and its byte length; an invalid byte stands for
/// itself (above every real character, so such names sort last).
fn decode(s: &[u8], at: usize) -> (u32, usize) {
	let len = match s[at] {
		0xc2..=0xdf => 2,
		0xe0..=0xef => 3,
		0xf0..=0xf4 => 4,
		_ => 1,
	};
	match s
		.get(at..at + len)
		.and_then(|b| std::str::from_utf8(b).ok())
	{
		Some(text) => text
			.chars()
			.next()
			.map_or_else(|| (u32::from(s[at]), 1), |c| (c as u32, len)),
		None => (0x11_0000 + u32::from(s[at]), 1),
	}
}

/// Simple lowercase of a code point (the first char of its lowercase
/// mapping); invalid bytes pass through.
fn fold(c: u32) -> u32 {
	char::from_u32(c).map_or(c, |c| c.to_lowercase().next().map_or(c as u32, |l| l as u32))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn sorted(names: &[&str]) -> Vec<String> {
		let mut v: Vec<&str> = names.to_vec();
		v.sort_by(|a, b| natural_cmp(a.as_bytes(), b.as_bytes()));
		v.into_iter().map(str::to_owned).collect()
	}

	#[test]
	fn numbers_compare_by_value_and_letters_ignore_case() {
		assert_eq!(sorted(&["file10", "File2", "file1", "file02", "a", "B", "b"]), [
			"a", "B", "b", "file1", "File2", "file02", "file10"
		]);
		assert_eq!(sorted(&["v1.10.0", "v1.9.3", "v1.9"]), ["v1.9", "v1.9.3", "v1.10.0"]);
	}

	#[test]
	fn the_order_is_total_and_consistent() {
		let names = ["a", "A", "a1", "a01", "a001", "ä", "Ä", "z", "é", "e", "10", "9", "_", "."];
		for x in names {
			assert_eq!(natural_cmp(x.as_bytes(), x.as_bytes()), Ordering::Equal);
			for y in names {
				let xy = natural_cmp(x.as_bytes(), y.as_bytes());
				assert_eq!(xy, natural_cmp(y.as_bytes(), x.as_bytes()).reverse(), "{x} {y}");
				if x != y {
					assert_ne!(xy, Ordering::Equal, "{x} {y}");
				}
				for z in names {
					let yz = natural_cmp(y.as_bytes(), z.as_bytes());
					if xy == Ordering::Less && yz == Ordering::Less {
						assert_eq!(
							natural_cmp(x.as_bytes(), z.as_bytes()),
							Ordering::Less,
							"{x} {y} {z}"
						);
					}
				}
			}
		}
	}

	#[test]
	fn folders_come_first_and_invalid_utf8_sorts() {
		assert_eq!(order(true, b"z", false, b"a"), Ordering::Less);
		assert_eq!(natural_cmp(b"a\xff", b"a\xfe"), Ordering::Greater);
		assert_eq!(natural_cmp(b"\xc3\xa4", b"\xc3\x84"), Ordering::Greater);
	}
}
