//! The coloring every initials mark shares ([`initials`],
//! [`avatar_background`]): people, repositories, provider marks.

/// Up to two uppercase initials of a name (`Grace Hopper` → `GH`,
/// `example-rs` → `ER`, `x` → `X`, empty → `?`).
pub fn initials(name: &str) -> String {
	let words: Vec<&str> = name
		.split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.' | '/'))
		.filter(|w| !w.is_empty())
		.collect();
	let first = |w: &str| {
		w.chars()
			.next()
			.map(|c| c.to_uppercase().collect::<String>())
	};
	match words.as_slice() {
		[] => String::from("?"),
		[one] => one.chars().take(2).collect::<String>().to_uppercase(),
		[a, .., b] => first(a).unwrap_or_default() + &first(b).unwrap_or_default(),
	}
}

/// A stable hue (`0..360`) for `key` (FNV-1a).
fn hue(key: &str) -> u32 {
	let hash = key
		.bytes()
		.fold(2_166_136_261_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16_777_619));
	hash % 360
}

/// The mark gradient for `key` (a person's email, a repository's name).
///
/// Two close hues, like the page's `.pav` people; the same key always gets
/// the same colors, so a repository looks alike in the dock, the topbar and
/// the welcome list.
pub fn avatar_background(key: &str) -> String {
	let h = hue(key);
	format!("linear-gradient(135deg,hsl({h} 70% 62%),hsl({} 68% 48%))", (h + 28) % 360)
}

#[cfg(test)]
mod tests {
	use super::initials;

	#[test]
	fn initials_take_first_and_last_words() {
		assert_eq!(initials("Grace Brewster Hopper"), "GH");
		assert_eq!(initials("example-rs"), "ER");
		assert_eq!(initials("ada"), "AD");
		assert_eq!(initials(""), "?");
	}
}
