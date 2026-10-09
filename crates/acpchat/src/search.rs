//! The key handling pickers and completions share (Hermes
//! `overlays/search.ts`): Tern draws a picker's search line from `query` but
//! never edits it, so typing, ↑/↓, the filtering and the match marks are
//! computed here. Positions are UTF-16 units, as `hits` counts them.

use tern_sdk::Key;

/// The rows PgUp/PgDn move.
const PAGE: isize = 10;

/// One ranked match: the item and the matched UTF-16 positions in its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranked<T> {
	/// The item.
	pub item:      T,
	/// The matched positions, ascending.
	pub positions: Vec<usize>,
}

/// The search `query` after a typing key, or `None` when `key` doesn't
/// edit it.
pub fn edit_query(key: &Key, query: &str) -> Option<String> {
	if key.name == "backspace" {
		if key.alt || key.ctrl {
			let kept = query.trim_end();
			return Some(
				kept
					.trim_end_matches(|c: char| !c.is_whitespace())
					.to_owned(),
			);
		}
		let mut query = query.to_owned();
		query.pop();
		return Some(query);
	}
	if key.ctrl && key.name == "u" {
		return Some(String::new());
	}
	let text = match key.text.as_deref() {
		Some(text) if key.name == "paste" || (!key.ctrl && !key.meta) => text,
		_ if key.name == "paste" => "",
		_ => return None,
	};
	let mut out = query.to_owned();
	let mut space = false;
	for c in text.chars() {
		if c.is_whitespace() {
			space = true;
			continue;
		}
		if space {
			out.push(' ');
			space = false;
		}
		out.push(c);
	}
	if space {
		out.push(' ');
	}
	Some(out)
}

/// The selection after ↑/↓ (⌃P/⌃N), PgUp/PgDn or Home/End among `ids`, or
/// `None` when `key` doesn't move it.
pub fn move_selection<S: AsRef<str>>(
	key: &Key,
	ids: &[S],
	selected: Option<&str>,
) -> Option<String> {
	let last = ids.len().checked_sub(1)?;
	let name = key.name.as_str();
	let step = match name {
		"up" => -1,
		"down" => 1,
		"p" if key.ctrl => -1,
		"n" if key.ctrl => 1,
		"page_up" => -PAGE,
		"page_down" => PAGE,
		"home" => return Some(ids[0].as_ref().to_owned()),
		"end" => return Some(ids[last].as_ref().to_owned()),
		_ => return None,
	};
	let at = selected
		.and_then(|s| ids.iter().position(|id| id.as_ref() == s))
		.map_or(-1, |at| isize::try_from(at).unwrap_or(isize::MAX));
	let to = usize::try_from(at.saturating_add(step))
		.unwrap_or(0)
		.min(last);
	Some(ids[to].as_ref().to_owned())
}

/// The items whose text contains every whitespace-separated word of `query`
/// (case-insensitive), best first: a word found whole beats one found as a
/// scattered subsequence, and earlier and word-start hits rank higher. An
/// empty query keeps every item in order.
pub fn rank<T>(
	items: impl IntoIterator<Item = T>,
	query: &str,
	text_of: impl Fn(&T) -> &str,
) -> Vec<Ranked<T>> {
	let words: Vec<Vec<char>> = query
		.split_whitespace()
		.map(|word| word.chars().flat_map(char::to_lowercase).collect())
		.collect();
	if words.is_empty() {
		return items
			.into_iter()
			.map(|item| Ranked { item, positions: Vec::new() })
			.collect();
	}
	let mut scored: Vec<(usize, Ranked<T>)> = items
		.into_iter()
		.filter_map(|item| {
			let (score, positions) = score(text_of(&item), &words)?;
			Some((score, Ranked { item, positions }))
		})
		.collect();
	// Stable: equal scores keep their order.
	scored.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
	scored.into_iter().map(|(_, ranked)| ranked).collect()
}

/// Contiguous `[from, to)` runs of matched positions below `limit`: a picker
/// item's `hits`.
pub fn hit_runs(positions: &[usize], limit: usize) -> Vec<[usize; 2]> {
	let mut runs: Vec<[usize; 2]> = Vec::new();
	for &p in positions.iter().take_while(|&&p| p < limit) {
		match runs.last_mut() {
			Some(last) if last[1] == p => last[1] = p + 1,
			_ => runs.push([p, p + 1]),
		}
	}
	runs
}

/// `text`'s score against lowercased `words` and its matched UTF-16
/// positions; `None` when a word matches neither whole nor scattered.
fn score(text: &str, words: &[Vec<char>]) -> Option<(usize, Vec<usize>)> {
	// The lowercased characters, each with its source character's UTF-16
	// offset and width (lowercasing can change the length).
	let mut lower: Vec<(char, usize, usize)> = Vec::with_capacity(text.len());
	let mut units = 0;
	for c in text.chars() {
		let width = c.len_utf16();
		lower.extend(c.to_lowercase().map(|l| (l, units, width)));
		units += width;
	}
	let mut marked = vec![false; units];
	let mut mark = |(_, at, width): (char, usize, usize)| marked[at..at + width].fill(true);
	let mut score = 0;
	for word in words {
		if let Some(at) = lower
			.windows(word.len())
			.position(|w| w.iter().map(|&(c, ..)| c).eq(word.iter().copied()))
		{
			let boundary = at.checked_sub(1).is_none_or(|i| separates(lower[i].0));
			score += 100 - lower[at].1.min(50) + if boundary { 25 } else { 0 };
			lower[at..at + word.len()]
				.iter()
				.copied()
				.for_each(&mut mark);
			continue;
		}
		// A scattered subsequence: each letter after the previous one.
		let mut from = 0;
		for &c in word {
			let i = from + lower[from..].iter().position(|&(l, ..)| l == c)?;
			mark(lower[i]);
			from = i + 1;
		}
		score += 10;
	}
	let positions = marked
		.iter()
		.enumerate()
		.filter_map(|(i, &on)| on.then_some(i))
		.collect();
	Some((score, positions))
}

/// Whether a match right after `c` starts a word.
const fn separates(c: char) -> bool {
	c.is_whitespace() || matches!(c, '/' | '_' | '.' | ':' | '-')
}
