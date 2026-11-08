//! Fuzzy subsequence matching for finders (the command palette, quick
//! pickers): ranks labels by how well a typed query hits them and reports
//! which chars to highlight.
//!
//! [`long_match`] is the variant for long texts, which hold most queries as
//! a scattered subsequence.

/// A fuzzy match: the page's `fuzzy` result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Match {
	/// Rank; higher is better.
	pub score: f64,
	/// Matched char indices into the label, ascending.
	pub hits:  Vec<usize>,
}

/// Subsequence match of `q` in `s` (the page's `fuzzy`): consecutive and
/// word-start hits score higher, gaps cost a little. `None` when some query
/// char is missing; an empty query matches everything with score 0.
pub fn fuzzy(q: &str, s: &str) -> Option<Match> {
	let mut m = Match::default();
	if q.is_empty() {
		return Some(m);
	}
	let mut text = s.chars().map(lower).enumerate();
	let (mut ti, mut prev, mut preceding) = (0_usize, None::<usize>, None::<char>);
	for ch in q.chars().map(lower).filter(|&c| c != ' ') {
		let (k, before) = loop {
			let (k, c) = text.next()?;
			let before = preceding;
			preceding = Some(c);
			if c == ch {
				break (k, before);
			}
		};
		m.score += if prev.is_some_and(|p| k == p + 1) {
			6.0
		} else {
			1.0
		};
		if before.is_none_or(|c| c.is_whitespace() || matches!(c, '/' | '.' | '_' | '-')) {
			m.score += 4.0;
		}
		#[expect(clippy::cast_precision_loss, reason = "label gaps are tiny")]
		let gap = (k - ti) as f64;
		m.score -= gap * 0.05;
		m.hits.push(k);
		prev = Some(k);
		ti = k + 1;
	}
	Some(m)
}

/// An item ranked by [`rank`], with matched character indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranked<T> {
	/// The original item.
	pub item: T,
	/// Matched character indices, sorted and deduplicated.
	pub hits: Vec<usize>,
}

/// Rank items against whitespace-separated query words, highest first.
///
/// Every word must match independently. A contiguous match scores above a
/// scattered subsequence; earlier matches and word boundaries score higher.
/// Equal scores preserve input order, including for an empty query.
pub fn rank<T>(
	items: impl IntoIterator<Item = T>,
	query: &str,
	text_of: impl Fn(&T) -> &str,
) -> Vec<Ranked<T>> {
	let words: Vec<Vec<char>> = query
		.split_whitespace()
		.map(|word| word.chars().flat_map(char::to_lowercase).collect())
		.collect();
	let mut scored: Vec<_> = items
		.into_iter()
		.filter_map(|item| {
			let text = text_of(&item);
			let mut lower = Vec::new();
			for (index, c) in text.chars().enumerate() {
				lower.extend(c.to_lowercase().map(|ch| (ch, index)));
			}
			let mut hits = Vec::new();
			let mut score = 0;
			for word in &words {
				if let Some(at) = lower
					.windows(word.len())
					.position(|window| window.iter().map(|entry| entry.0).eq(word.iter().copied()))
				{
					let boundary = at.checked_sub(1).is_none_or(|i| {
						let c = lower[i].0;
						c.is_whitespace() || matches!(c, '/' | '_' | '.' | ':' | '-')
					});
					score += 100 - lower[at].1.min(50) + if boundary { 25 } else { 0 };
					hits.extend(lower[at..at + word.len()].iter().map(|entry| entry.1));
				} else {
					let mut from = 0;
					for &ch in word {
						let at = from + lower[from..].iter().position(|entry| entry.0 == ch)?;
						hits.push(lower[at].1);
						from = at + 1;
					}
					score += 10;
				}
			}
			hits.sort_unstable();
			hits.dedup();
			Some((score, Ranked { item, hits }))
		})
		.collect();
	scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
	scored.into_iter().map(|(_, ranked)| ranked).collect()
}

/// Coalesces matched character indices into sorted, non-overlapping runs.
pub fn runs(hits: &[usize]) -> Vec<std::ops::Range<usize>> {
	let mut indices = hits.to_vec();
	indices.sort_unstable();
	indices.dedup();
	let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
	for index in indices {
		if let Some(last) = runs.last_mut()
			&& last.end == index
		{
			last.end = index.saturating_add(1);
		} else {
			runs.push(index..index.saturating_add(1));
		}
	}
	runs
}

/// Least [`fuzzy`] score per query char a long text needs without
/// containing the query: a scattered subsequence is noise (`theme` in
/// `natives cache with minimal changes`); word-start runs (`mrs` →
/// `src/main.rs`) stay.
const TIGHT: f64 = 4.5;

/// [`fuzzy`] for long texts: commit subjects, pane titles, paths.
///
/// A text containing `q` (case-insensitively) matches that run, scored as
/// [`fuzzy`] scores consecutive hits there (a little lower the later it
/// starts); otherwise only a [`fuzzy`] match of at least [`TIGHT`] per
/// query char counts. An empty query matches everything with score 0.
#[expect(clippy::cast_precision_loss, reason = "query lengths and offsets are tiny")]
pub fn long_match(q: &str, s: &str) -> Option<Match> {
	if q.is_empty() {
		return Some(Match::default());
	}
	let qc: Vec<char> = q.chars().map(lower).collect();
	let t: Vec<char> = s.chars().map(lower).collect();
	if let Some(at) = t.windows(qc.len()).position(|w| w == qc.as_slice()) {
		let start = at == 0 || !t[at - 1].is_alphanumeric();
		let score = 6.0 * qc.len() as f64 - if start { 1.0 } else { 5.0 } - at as f64 * 0.01;
		return Some(Match { score, hits: (at..at + qc.len()).collect() });
	}
	let chars = qc.iter().filter(|c| !c.is_whitespace()).count() as f64;
	fuzzy(q, s).filter(|m| m.score >= TIGHT * chars)
}

/// `c` lowercased to a single char, keeping indices aligned with the label.
fn lower(c: char) -> char {
	c.to_lowercase().next().unwrap_or(c)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rank_prefers_contiguous_early_and_word_boundary_matches() {
		let items = ["a---b", "zab", "ab", "x ab"];
		let ranked = rank(items, "ab", |s| s);
		assert_eq!(ranked.iter().map(|r| r.item).collect::<Vec<_>>(), ["ab", "x ab", "zab", "a---b"]);
		assert_eq!(ranked[3].hits, [0, 4]);
	}

	#[test]
	fn rank_matches_independent_words_and_unicode_expansions() {
		let ranked = rank(["😀 İdea alpha", "alpha alone"], "alpha i\u{307}", |s| s);
		assert_eq!(ranked.len(), 1);
		assert_eq!(ranked[0].hits, [2, 7, 8, 9, 10, 11]);
		assert_eq!(
			rank(["b", "a"], " ", |s| s)
				.into_iter()
				.map(|r| r.item)
				.collect::<Vec<_>>(),
			["b", "a"]
		);
	}

	#[test]
	fn runs_coalesce_unsorted_and_duplicate_hits() {
		assert_eq!(runs(&[4, 1, 2, 2, 6, 5]), [1..3, 4..7]);
		assert!(runs(&[]).is_empty());
	}

	#[test]
	fn fuzzy_ranks_consecutive_word_start_hits() {
		let m = fuzzy("auth", "Auth architecture").expect("matches");
		assert_eq!(m.hits, [0, 1, 2, 3]);
		// 1 + 4 (word start), then three consecutive hits at 6 each.
		assert!((m.score - 23.0).abs() < 1e-9, "{}", m.score);
		let scattered = fuzzy("auth", "a useful thing").expect("matches");
		assert!(scattered.score < m.score);
		assert_eq!(fuzzy("zz", "Auth"), None);
	}

	#[test]
	fn fuzzy_skips_spaces_and_scores_gaps() {
		let m = fuzzy("s l", "session-lifecycle").expect("matches");
		assert_eq!(m.hits, [0, 8]);
		// s: 1 + 4; l: 1 + 4 (after `-`) - 7 * 0.05.
		assert!((m.score - 9.65).abs() < 1e-9, "{}", m.score);
	}

	#[test]
	fn long_match_takes_the_contained_run_and_drops_scattered_hits() {
		// Greedy `fuzzy` scatters `theme` over `teh th…`; the run counts.
		let m = long_match("theme", "teh thing theme").expect("contains the query");
		assert_eq!(m.hits, [10, 11, 12, 13, 14]);
		// Scored as `fuzzy` scores the same run at a word start, less 0.01
		// per char before it.
		let label = fuzzy("theme", "theme").expect("matches");
		assert!((m.score - (label.score - 0.1)).abs() < 1e-9, "{}", m.score);
		let scattered = "CACHE: Secure natives cache with minimal changes";
		assert!(fuzzy("theme", scattered).is_some());
		assert_eq!(long_match("theme", scattered), None);
		assert!(long_match("mrs", "src/main.rs").is_some(), "word starts stay");
	}
}
