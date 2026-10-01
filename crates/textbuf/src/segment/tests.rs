use super::*;
use crate::testutil::Rng;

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
	assert_eq!(next_grapheme(s, s.len()), s.len());
	assert_eq!(prev_grapheme(s, 0), 0);
}

#[test]
fn flag_pairs_hold_from_the_middle_of_a_run() {
	// No ASCII around the run: pairing depends on every indicator before `at`.
	let s = "é🇫🇷🇩🇪🇯🇵é";
	let ri = |n: usize| 2 + 4 * n;
	assert_eq!(snap(s, ri(3)), ri(2));
	assert_eq!(next_grapheme(s, ri(3)), ri(4));
	assert_eq!(prev_grapheme(s, ri(4)), ri(2));
	assert_eq!(prev_grapheme(s, ri(5)), ri(4));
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
	assert_eq!(word_starts(s), [0, 6, 12]);
	assert_eq!(word_at("", 0), (0, 0));
}

#[test]
fn lines_break_at_every_terminator() {
	let s = "ab\r\ncd\ref\ngh";
	assert_eq!(line_at(s, 0), (0, 2));
	assert_eq!(line_at(s, 3), (0, 2), "between \\r and \\n is still the first line");
	assert_eq!(line_at(s, 5), (4, 6));
	assert_eq!(line_at(s, 8), (7, 9));
	assert_eq!(line_at(s, s.len()), (10, 12));
}

#[test]
fn widths_count_cells() {
	assert_eq!(width("abc"), 3);
	assert_eq!(width("中文"), 4);
	assert_eq!(width("e\u{301}"), 1);
	assert_eq!(width("😀"), 2);
	assert_eq!(width("a\u{0}b"), 3, "controls draw as one-cell pictures");
	assert_eq!(columns("\tx", 0, 4), 5);
	assert_eq!(columns("ab\tc", 0, 4), 5);
	assert_eq!(columns("中\t", 1, 4), 4);
	assert_eq!(advance(3, '\t', 4), 4);
	assert_eq!(advance(4, '\t', 4), 8);
}

#[test]
fn rope_boundaries_equal_str_boundaries_across_leaves() {
	const PIECES: [&str; 14] = [
		"a",
		" ",
		"'",
		"e\u{301}",
		"👍🏽",
		"🇫🇷",
		"🇩",
		"👩\u{200D}💻",
		"\r\n",
		"\r",
		"\n",
		"한",
		"क्षि",
		".",
	];
	let mut rng = Rng::new(21);
	for _ in 0..4 {
		let mut s = String::new();
		while s.len() < 30_000 {
			if rng.one_in(2) {
				s.push_str(PIECES[rng.below(PIECES.len())]);
			} else {
				s.push(char::from(b'a' + rng.below(26) as u8));
			}
		}
		let rope = Rope::from(s.as_str());
		for _ in 0..3000 {
			let at = rng.below(s.len() + 1);
			assert_eq!(next_grapheme(&rope, at), next_grapheme(s.as_str(), at), "next at {at}");
			assert_eq!(prev_grapheme(&rope, at), prev_grapheme(s.as_str(), at), "prev at {at}");
			assert_eq!(snap(&rope, at), snap(s.as_str(), at), "snap at {at}");
			assert_eq!(word_left(&rope, at), word_left(s.as_str(), at), "word_left at {at}");
			assert_eq!(word_right(&rope, at), word_right(s.as_str(), at), "word_right at {at}");
			assert_eq!(word_at(&rope, at), word_at(s.as_str(), at), "word_at {at}");
			assert_eq!(line_at(&rope, at), line_at(s.as_str(), at), "line_at {at}");
		}
		// Every seam: walking clusters forward and back visits the same stops.
		let mut fwd = vec![0];
		while *fwd.last().unwrap() < rope.len() {
			fwd.push(next_grapheme(&rope, *fwd.last().unwrap()));
		}
		let mut back = vec![rope.len()];
		while *back.last().unwrap() > 0 {
			back.push(prev_grapheme(&rope, *back.last().unwrap()));
		}
		back.reverse();
		assert_eq!(fwd, back);
	}
}
