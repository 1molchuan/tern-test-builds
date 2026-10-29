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
	let t: Vec<char> = s.chars().map(lower).collect();
	let (mut ti, mut prev) = (0_usize, None::<usize>);
	for ch in q.chars().map(lower).filter(|&c| c != ' ') {
		let k = ti + t.get(ti..)?.iter().position(|&c| c == ch)?;
		m.score += if prev.is_some_and(|p| k == p + 1) {
			6.0
		} else {
			1.0
		};
		if k == 0 || t[k - 1].is_whitespace() || matches!(t[k - 1], '/' | '.' | '_' | '-') {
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
