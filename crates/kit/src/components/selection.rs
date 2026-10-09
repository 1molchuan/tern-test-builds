//! List selection over row indices ([`Selection`]) and type-to-select
//! ([`TypeAhead`]), for lists whose rows an engine virtual container mounts
//! (`stencil_ui::Document::set_uniform_items`).

use std::ops::Range;

/// Type-ahead reset after the last key, in ms.
pub const TYPE_AHEAD_MS: f64 = 800.0;

/// List selection over row indices: a cursor, an anchor for range
/// extension, and a sorted set of selected rows (disjoint ranges).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
	/// The focused row.
	cursor: Option<usize>,
	/// Where range extension starts.
	anchor: Option<usize>,
	/// Selected rows: sorted, disjoint, non-adjacent ranges.
	ranges: Vec<Range<usize>>,
}

impl Selection {
	/// An empty selection with no cursor.
	pub const fn new() -> Self {
		Self { cursor: None, anchor: None, ranges: Vec::new() }
	}

	/// The focused row.
	pub const fn cursor(&self) -> Option<usize> {
		self.cursor
	}

	/// The row range extension starts from.
	pub const fn anchor(&self) -> Option<usize> {
		self.anchor
	}

	/// Moves the cursor without changing the set or the anchor.
	pub const fn set_cursor(&mut self, row: usize) {
		self.cursor = Some(row);
	}

	/// Selects only `row`, which becomes cursor and anchor.
	pub fn select_only(&mut self, row: usize) {
		self.ranges.clear();
		self.ranges.push(row..row + 1);
		self.cursor = Some(row);
		self.anchor = Some(row);
	}

	/// Adds or removes `row` (⌘-click); it becomes cursor and anchor.
	pub fn toggle(&mut self, row: usize) {
		if self.contains(row) {
			self.remove(row..row + 1);
		} else {
			self.insert(row..row + 1);
		}
		self.cursor = Some(row);
		self.anchor = Some(row);
	}

	/// Selects the range from the anchor to `row` (⇧-click, ⇧-arrows),
	/// replacing the set; `row` becomes the cursor (and the anchor when there
	/// was none).
	pub fn extend_to(&mut self, row: usize) {
		let anchor = *self.anchor.get_or_insert(row);
		self.ranges.clear();
		self.ranges.push(anchor.min(row)..anchor.max(row) + 1);
		self.cursor = Some(row);
	}

	/// Selects rows `0..rows` (cursor and anchor stay).
	pub fn select_all(&mut self, rows: usize) {
		self.ranges.clear();
		if rows > 0 {
			self.ranges.push(0..rows);
		}
	}

	/// Collapses the selection to the cursor row (Escape), which becomes the
	/// anchor; empty without a cursor.
	pub fn clear_to_cursor(&mut self) {
		self.ranges.clear();
		if let Some(cursor) = self.cursor {
			self.ranges.push(cursor..cursor + 1);
		}
		self.anchor = self.cursor;
	}

	/// Replaces everything: the set (`rows`, ascending), cursor and anchor
	/// (a list re-finding its selection after rebuilding its rows).
	pub fn reset(
		&mut self,
		rows: impl IntoIterator<Item = usize>,
		cursor: Option<usize>,
		anchor: Option<usize>,
	) {
		self.ranges.clear();
		for row in rows {
			push(&mut self.ranges, row..row + 1);
		}
		self.cursor = cursor;
		self.anchor = anchor;
	}

	/// Drops everything: set, cursor and anchor.
	pub fn clear(&mut self) {
		self.ranges.clear();
		self.cursor = None;
		self.anchor = None;
	}

	/// Whether `row` is selected.
	pub fn contains(&self, row: usize) -> bool {
		let at = self.ranges.partition_point(|r| r.end <= row);
		self.ranges.get(at).is_some_and(|r| r.start <= row)
	}

	/// The selected rows, ascending.
	pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
		self.ranges.iter().flat_map(Clone::clone)
	}

	/// The selected rows as ascending disjoint ranges.
	pub fn ranges(&self) -> &[Range<usize>] {
		&self.ranges
	}

	/// How many rows are selected.
	pub fn len(&self) -> usize {
		self.ranges.iter().map(ExactSizeIterator::len).sum()
	}

	/// Whether no row is selected.
	pub const fn is_empty(&self) -> bool {
		self.ranges.is_empty()
	}

	/// Follows a change of the rows like `Vec::splice(at..at + removed,
	/// inserted rows)` (a fold collapsing or expanding, entries added or
	/// deleted): selected rows after the span shift, removed ones drop, new
	/// rows are unselected. A cursor or anchor inside the removed span moves
	/// to the row before it (none at the top).
	pub fn splice(&mut self, at: usize, removed: usize, inserted: usize) {
		let gone = at..at + removed;
		let shift = |row: usize| row - removed + inserted;
		let follow = |row: Option<usize>| match row {
			Some(r) if r < at => Some(r),
			Some(r) if r >= gone.end => Some(shift(r)),
			Some(_) => at.checked_sub(1),
			None => None,
		};
		self.cursor = follow(self.cursor);
		self.anchor = follow(self.anchor);
		if self.ranges.last().is_none_or(|r| r.end <= at) {
			return;
		}
		let old = std::mem::take(&mut self.ranges);
		for r in old {
			if r.start < at {
				push(&mut self.ranges, r.start..r.end.min(at));
			}
			if r.end > gone.end {
				push(&mut self.ranges, shift(r.start.max(gone.end))..shift(r.end));
			}
		}
	}

	/// Adds `rows` to the set.
	fn insert(&mut self, rows: Range<usize>) {
		let from = self.ranges.partition_point(|r| r.end < rows.start);
		let to = self.ranges.partition_point(|r| r.start <= rows.end);
		let merged = self.ranges[from..to]
			.iter()
			.fold(rows, |m, r| m.start.min(r.start)..m.end.max(r.end));
		self.ranges.splice(from..to, [merged]);
	}

	/// Removes `rows` from the set.
	fn remove(&mut self, rows: Range<usize>) {
		let from = self.ranges.partition_point(|r| r.end <= rows.start);
		let to = self.ranges.partition_point(|r| r.start < rows.end);
		if from == to {
			return;
		}
		let (first, last) = (self.ranges[from].start, self.ranges[to - 1].end);
		let keep = [first..rows.start, rows.end..last];
		self
			.ranges
			.splice(from..to, keep.into_iter().filter(|r| !r.is_empty()));
	}
}

/// Appends `r` to sorted `ranges`, merging with the last when they touch.
fn push(ranges: &mut Vec<Range<usize>>, r: Range<usize>) {
	if r.is_empty() {
		return;
	}
	match ranges.last_mut() {
		Some(last) if last.end >= r.start => last.end = last.end.max(r.end),
		_ => ranges.push(r),
	}
}

/// Type-to-select: typed characters collect in a buffer that resets
/// [`TYPE_AHEAD_MS`] after the last one.
///
/// Times are document ms (`Document::now`); the caller wakes itself at
/// [`TypeAhead::deadline`] (`Document::wake_at`) to [`TypeAhead::expire`] it.
#[derive(Clone, Debug, Default)]
pub struct TypeAhead {
	/// The typed characters, as typed.
	buffer:   String,
	/// When the buffer resets.
	deadline: Option<f64>,
}

impl TypeAhead {
	/// An empty buffer.
	pub const fn new() -> Self {
		Self { buffer: String::new(), deadline: None }
	}

	/// Appends `ch` typed at `now` (starting over when the last key is older
	/// than [`TYPE_AHEAD_MS`]); returns the buffer.
	pub fn push(&mut self, ch: char, now: f64) -> &str {
		self.expire(now);
		self.buffer.push(ch);
		self.deadline = Some(now + TYPE_AHEAD_MS);
		&self.buffer
	}

	/// The buffer.
	pub fn buffer(&self) -> &str {
		&self.buffer
	}

	/// When the buffer resets (none while empty).
	pub const fn deadline(&self) -> Option<f64> {
		self.deadline
	}

	/// Clears the buffer once `now` reaches the deadline; returns whether it
	/// did.
	pub fn expire(&mut self, now: f64) -> bool {
		if self.deadline.is_some_and(|at| now >= at) {
			self.clear();
			return true;
		}
		false
	}

	/// Empties the buffer.
	pub fn clear(&mut self) {
		self.buffer.clear();
		self.deadline = None;
	}

	/// Whether the buffer is one character, possibly repeated (`c`, `ccc`):
	/// each press moves on to the next row starting with it.
	pub fn is_cycle(&self) -> bool {
		let mut chars = self.buffer.chars();
		chars
			.next()
			.is_some_and(|c| chars.all(|d| d.to_lowercase().eq(c.to_lowercase())))
	}

	/// The next of `rows` rows whose name (`name_of(row)`) starts with the
	/// buffer, case-insensitively, searching from `from` and wrapping (Finder
	/// semantics): a cycling buffer ([`TypeAhead::is_cycle`]) matches its one
	/// character and starts after `from`, others start at `from` itself.
	pub fn find<'n>(
		&self,
		rows: usize,
		from: usize,
		mut name_of: impl FnMut(usize) -> &'n str,
	) -> Option<usize> {
		let first = self.buffer.chars().next()?;
		let cycle = self.is_cycle();
		let prefix = if cycle {
			&self.buffer[..first.len_utf8()]
		} else {
			self.buffer.as_str()
		};
		if rows == 0 {
			return None;
		}
		let from = if from < rows { from } else { 0 };
		let skip = usize::from(cycle);
		(0..rows)
			.map(|k| (from + skip + k) % rows)
			.find(|&row| starts_with_folded(name_of(row), prefix))
	}
}

/// Whether `name` starts with `prefix`, comparing lowercase forms.
fn starts_with_folded(name: &str, prefix: &str) -> bool {
	let mut name = name.chars().flat_map(char::to_lowercase);
	prefix
		.chars()
		.flat_map(char::to_lowercase)
		.all(|p| name.next() == Some(p))
}

#[cfg(test)]
mod tests {
	use super::{Selection, TypeAhead};

	#[test]
	fn selection_ranges_toggles_and_splices() {
		let mut s = Selection::new();
		s.select_only(5);
		s.extend_to(2);
		assert_eq!(s.iter().collect::<Vec<_>>(), [2, 3, 4, 5]);
		assert_eq!((s.cursor(), s.anchor()), (Some(2), Some(5)));
		s.extend_to(7);
		assert_eq!(s.iter().collect::<Vec<_>>(), [5, 6, 7], "extension replaces the range");
		s.toggle(6);
		s.toggle(10);
		assert_eq!(s.iter().collect::<Vec<_>>(), [5, 7, 10]);
		s.toggle(6);
		assert_eq!(s.ranges(), [5..8, 10..11], "toggling back merges");
		assert_eq!(s.len(), 4);
		assert!(s.contains(7) && !s.contains(8) && !s.contains(4));

		// Expanding row 5 (3 children at 6): new rows unselected, later shift.
		s.splice(6, 0, 3);
		assert_eq!(s.iter().collect::<Vec<_>>(), [5, 9, 10, 13]);
		assert_eq!(s.cursor(), Some(9));
		// Collapsing it again restores the rows and merges.
		s.splice(6, 3, 0);
		assert_eq!(s.ranges(), [5..8, 10..11]);
		// Deleting rows 6..11 drops them; the cursor inside moves before.
		s.set_cursor(8);
		s.splice(6, 5, 0);
		assert_eq!(s.iter().collect::<Vec<_>>(), [5]);
		assert_eq!(s.cursor(), Some(5));
		s.clear_to_cursor();
		assert_eq!((s.len(), s.anchor()), (1, Some(5)));
		s.select_all(3);
		assert_eq!(s.iter().collect::<Vec<_>>(), [0, 1, 2]);
	}

	#[test]
	fn type_ahead_cycles_repeated_chars_and_resets() {
		let names = ["Cargo.toml", "crates", "docs", "cc.rs", "Cleanup"];
		let name = |row: usize| names[row];
		let mut t = TypeAhead::new();
		t.push('c', 0.0);
		assert_eq!(t.find(5, 0, name), Some(1), "one char starts after the cursor");
		t.push('c', 100.0);
		assert!(t.is_cycle());
		assert_eq!(t.find(5, 1, name), Some(3));
		t.push('C', 200.0);
		assert_eq!(t.find(5, 3, name), Some(4), "case folds");
		assert_eq!(t.find(5, 4, name), Some(0), "wraps");
		assert_eq!(t.deadline(), Some(1000.0));
		assert!(!t.expire(999.0));
		t.push('r', 900.0);
		assert_eq!(t.buffer(), "ccCr");
		assert!(!t.is_cycle());
		assert_eq!(t.find(5, 0, name), None);
		t.push('c', 2000.0);
		t.push('r', 2100.0);
		assert_eq!(t.buffer(), "cr", "a pause starts over");
		assert_eq!(t.find(5, 1, name), Some(1), "multi-char matches include the cursor");
		assert!(t.expire(2900.0));
		assert_eq!(t.find(5, 0, name), None, "empty finds nothing");
	}
}
