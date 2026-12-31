//! Chinese and Japanese punctuation, which no space separates from the text
//! around it: where a web address or a file path written in a sentence ends.

/// Chinese and Japanese punctuation (`，`, `。`, `（`, `「`, `“`), with its
/// full-width, half-width and vertical forms.
///
/// The letters of those languages are not in it, nor `‘’`: `’` is an
/// apostrophe too.
#[inline]
pub const fn is_cjk_punct(c: char) -> bool {
	// One comparison for everything before the first of them.
	c >= '\u{201C}'
		&& matches!(
			c,
			'\u{201C}'..='\u{201D}' |
				'\u{3001}'..='\u{3003}' |
				'\u{3008}'..='\u{3011}' |
				'\u{3014}'..='\u{301F}' |
				'\u{FE10}'..='\u{FE19}' |
				'\u{FE30}'..='\u{FE6B}' |
				'\u{FF01}'..='\u{FF0F}' |
				'\u{FF1A}'..='\u{FF20}' |
				'\u{FF3B}'..='\u{FF40}' |
				'\u{FF5B}'..='\u{FF65}'
		)
}

/// Whether `c` is one of [`is_cjk_punct`] that opens a pair (`（`, `《`, `「`).
#[inline]
pub const fn opens_cjk_pair(c: char) -> bool {
	matches!(
		c,
		'“' | '〈'
			| '《'
			| '「'
			| '『'
			| '【'
			| '〔'
			| '〖'
			| '〘'
			| '〚'
			| '〝'
			| '（'
			| '［'
			| '｛'
			| '｟'
			| '｢'
	)
}

/// Whether `c` is one of [`is_cjk_punct`] that closes a pair (`）`, `》`,
/// `」`).
#[inline]
pub const fn closes_cjk_pair(c: char) -> bool {
	matches!(
		c,
		'”' | '〉'
			| '》'
			| '」'
			| '』'
			| '】'
			| '〕'
			| '〗'
			| '〙'
			| '〛'
			| '〞'
			| '〟'
			| '）'
			| '］'
			| '｝'
			| '｠'
			| '｣'
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn marks_are_punctuation_and_the_text_around_them_is_not() {
		for c in
			"、。〃〈〉《》「」『』【】〔〕〖〗〝〞！（），．：；？［］｛｝～｡｢｣､･︰﹐﹔“”".chars()
		{
			assert!(is_cjk_punct(c), "{c}");
		}
		// Letters, digits (full-width ones too), the wave of a long vowel, and
		// the marks other languages write.
		for c in "终端々〆ーかカ한Ａｚ０９a9/._-,.:;()[]\"' é–—…·‘’".chars() {
			assert!(!is_cjk_punct(c), "{c}");
		}
	}

	#[test]
	fn pairs_open_and_close_with_marks_of_the_table() {
		for pair in [
			"“”", "（）", "［］", "｛｝", "〈〉", "《》", "「」", "『』", "【】", "〔〕", "〖〗", "｢｣",
		] {
			let [open, close] = pair.chars().collect::<Vec<_>>()[..] else {
				panic!("{pair}");
			};
			assert!(is_cjk_punct(open) && opens_cjk_pair(open) && !closes_cjk_pair(open), "{open}");
			assert!(
				is_cjk_punct(close) && closes_cjk_pair(close) && !opens_cjk_pair(close),
				"{close}"
			);
		}
	}
}
