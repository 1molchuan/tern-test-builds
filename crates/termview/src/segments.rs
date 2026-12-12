//! The segmented layout of a pane (anchoring in the grid,
//! `docs/src/protocol/surfaces.md`): grid rows at a fixed height
//! interleaved with surface blocks at their natural height and with gaps
//! inserted above rows.
//!
//! A surface occupies one grid row, its anchor; the pane draws the block in
//! that row's place. A gap is drawn *above* a row and adds its whole height
//! without taking a grid row (a prompt's bar, [`stencil_term::PromptBar`]).
//! Everything that converts between pixels and rows goes through [`Layout`]:
//! content y of a row, the row under a content y, the scroll extent. Rows
//! are kitty "range rows" (grid rows from the top of the live screen,
//! negative in the scrollback), so positions survive the viewport's own
//! scrolling.
//!
//! Scroll positions are content px measured from the oldest line ([`Pos`]
//! stores one relative to the terminal's display offset, which the
//! terminal keeps on the same text as output arrives).

/// One surface block (drawn in its anchor row's place) or gap (drawn above
/// its row) in the content.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
	/// The range row it replaces or sits above.
	pub row: i64,
	/// Its drawn height (px; a block's at least a row).
	pub h:   f64,
}

/// A row with a block or a gap, and the px the layout adds before it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Mark {
	/// Its range row.
	row:   i64,
	/// The gap above it (px, 0 for none).
	gap:   f64,
	/// Its block's height, `None` for a grid row.
	block: Option<f64>,
	/// Px the gaps and blocks before it add to the plain rows.
	extra: f64,
}

impl Mark {
	/// Px it adds itself: its gap and its block's height beyond a row's.
	fn adds(&self, row_h: f64) -> f64 {
		self.gap + self.block.map_or_default(|h| h - row_h)
	}
}

/// The pane's content: range rows `first..end` with their blocks and gaps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
	/// Row height (px).
	pub row_h: f64,
	/// The oldest range row (minus the scrollback's length).
	pub first: i64,
	/// One past the last range row shown.
	pub end:   i64,
	/// Rows with a block or a gap, ascending.
	marks:     Vec<Mark>,
	/// Px every mark adds.
	extra:     f64,
}

impl Layout {
	/// Rows `first..end` of `row_h` px with surface `blocks` and `gaps` (any
	/// order; those outside the rows are left out).
	pub fn new(row_h: f64, first: i64, end: i64, blocks: &[Span], gaps: &[Span]) -> Self {
		let mut marks: Vec<Mark> = Vec::with_capacity(blocks.len() + gaps.len());
		let inside = |s: &&Span| (first..end).contains(&s.row);
		for b in blocks.iter().filter(inside) {
			marks.push(Mark { row: b.row, block: Some(b.h), ..Mark::default() });
		}
		for g in gaps.iter().filter(inside) {
			marks.push(Mark { row: g.row, gap: g.h, ..Mark::default() });
		}
		marks.sort_by_key(|m| m.row);
		marks.dedup_by(|next, kept| {
			let same = next.row == kept.row;
			if same {
				kept.gap += next.gap;
				kept.block = kept.block.or(next.block);
			}
			same
		});
		let mut extra = 0.0;
		for m in &mut marks {
			m.extra = extra;
			extra += m.adds(row_h);
		}
		Self { row_h, first, end, marks, extra }
	}

	/// Whether the content has any block or gap (the pane then scrolls by
	/// pixels).
	pub const fn segmented(&self) -> bool {
		!self.marks.is_empty()
	}

	/// The mark at `row`.
	fn mark(&self, row: i64) -> Option<&Mark> {
		self
			.marks
			.binary_search_by(|m| m.row.cmp(&row))
			.ok()
			.map(|i| &self.marks[i])
	}

	/// The block anchored at `row`.
	pub fn block(&self, row: i64) -> Option<Span> {
		let m = self.mark(row)?;
		m.block.map(|h| Span { row, h })
	}

	/// The gap above `row` (px, 0 for none).
	pub fn gap(&self, row: i64) -> f64 {
		self.mark(row).map_or_default(|m| m.gap)
	}

	/// Content y of the top of `row` itself, below its gap (rows past the
	/// end continue at the row height).
	pub fn y(&self, row: i64) -> f64 {
		let i = self.marks.partition_point(|m| m.row < row);
		let extra = match self.marks.get(i) {
			Some(m) if m.row == row => m.extra + m.gap,
			Some(m) => m.extra,
			None => self.extra,
		};
		rows(row - self.first).mul_add(self.row_h, extra)
	}

	/// Content y of the top of `row`'s gap (its own top without one).
	pub fn top(&self, row: i64) -> f64 {
		self.y(row) - self.gap(row)
	}

	/// The content's height.
	pub const fn total(&self) -> f64 {
		rows(self.end - self.first).mul_add(self.row_h, self.extra)
	}

	/// The row under content y `y` (clamped to the content) and how far into
	/// it `y` is; negative inside the gap above it (no row's text).
	pub fn at(&self, y: f64) -> (i64, f64) {
		if self.end <= self.first || self.row_h <= 0.0 {
			return (self.first, 0.0);
		}
		let y = y.clamp(0.0, (self.total() - 1e-6).max(0.0));
		let mark_top = |m: &Mark| rows(m.row - self.first).mul_add(self.row_h, m.extra);
		let i = self.marks.partition_point(|m| mark_top(m) <= y);
		let (row, top) = match i.checked_sub(1).map(|i| &self.marks[i]) {
			None => (self.first, 0.0),
			Some(m) => {
				let text = mark_top(m) + m.gap;
				let h = m.block.unwrap_or(self.row_h);
				if y < text + h {
					return (m.row, y - text);
				}
				(m.row + 1, text + h)
			},
		};
		#[expect(clippy::cast_possible_truncation, reason = "a row count inside the content")]
		let n = ((y - top) / self.row_h).floor() as i64;
		let hit = (row + n).min(self.end - 1);
		(hit, y - top - rows(hit - row) * self.row_h)
	}

	/// The largest scroll position for a `view` px viewport: the content's
	/// end at the viewport's bottom (0 when it all fits).
	pub fn max_scroll(&self, view: f64) -> f64 {
		(self.total() - view).max(0.0)
	}

	/// The tail-locked scroll position for a `view` px viewport: the
	/// content's end at the viewport's bottom, raised so row `pin` starts in
	/// view with its gap, but never so far that row `keep` (the cursor's)
	/// leaves the bottom.
	pub fn tail(&self, view: f64, pin: Option<i64>, keep: Option<i64>) -> f64 {
		let max = self.max_scroll(view);
		let s = pin.map_or(max, |row| max.min(self.top(row)));
		keep
			.map_or(s, |row| s.max(self.y(row) + self.row_h - view))
			.min(max)
	}

	/// Scroll position `s` with a grid row or a gap at the top moved to its
	/// nearest edge (grid rows and gaps scroll whole, blocks by the pixel),
	/// and the px it moved by.
	pub fn snap(&self, s: f64) -> (f64, f64) {
		let (row, px) = self.at(s);
		let (into, h) = if px < 0.0 {
			let gap = self.gap(row);
			(px + gap, gap)
		} else if self.block(row).is_some() {
			return (s, 0.0);
		} else {
			(px, self.row_h)
		};
		if into == 0.0 {
			return (s, 0.0);
		}
		let top = s - into;
		let snapped = if into < h * 0.5 { top } else { top + h };
		(snapped, s - snapped)
	}
}

/// A scroll position kept across draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pos {
	/// The top row, in rows after the display offset's first visible row
	/// (the terminal keeps that row on its text as output arrives).
	pub lead:   i64,
	/// How far into the top row the viewport starts (px).
	pub px:     f64,
	/// Tail-locked: the end of the content stays at the viewport's bottom.
	pub follow: bool,
}

impl Default for Pos {
	fn default() -> Self {
		Self { lead: 0, px: 0.0, follow: true }
	}
}

/// `n` rows as a float for geometry (scrollbacks are far below 2⁵³ rows).
#[expect(clippy::cast_precision_loss, reason = "row counts stay far below f64's exact range")]
pub const fn rows(n: i64) -> f64 {
	n as f64
}

#[cfg(test)]
mod tests {
	use super::*;

	/// 10 px rows `-5..8`, a 45 px block at row 0, a 10 px one at row 3,
	/// 10 px gaps above rows -2 and 5 and a 4 px one above row 0's block.
	fn layout() -> Layout {
		Layout::new(10.0, -5, 8, &[Span { row: 3, h: 10.0 }, Span { row: 0, h: 45.0 }], &[
			Span { row: 5, h: 10.0 },
			Span { row: -2, h: 10.0 },
			Span { row: 0, h: 4.0 },
			Span { row: 9, h: 10.0 },
		])
	}

	#[test]
	fn rows_below_a_block_or_a_gap_move_down_by_its_extra_height() {
		let l = layout();
		assert_eq!(l.y(-5), 0.0);
		assert_eq!(l.y(-3), 20.0);
		assert_eq!((l.top(-2), l.y(-2)), (30.0, 40.0));
		assert_eq!((l.top(0), l.y(0)), (60.0, 64.0));
		assert_eq!(l.y(1), 109.0);
		assert_eq!(l.y(4), 139.0);
		assert_eq!((l.top(5), l.y(5)), (149.0, 159.0));
		// The gap past the end is left out.
		assert_eq!(l.total(), 189.0);
		assert_eq!(l.gap(9), 0.0);
	}

	#[test]
	fn the_row_under_a_y_round_trips_clamps_and_marks_gaps_as_no_text() {
		let l = layout();
		for row in -5..8 {
			assert_eq!(l.at(l.y(row)), (row, 0.0), "row {row}");
		}
		assert_eq!(l.at(84.0), (0, 20.0));
		assert_eq!(l.at(111.5), (1, 2.5));
		assert_eq!(l.at(-40.0), (-5, 0.0));
		assert_eq!(l.at(1e9).0, 7);
		// Inside a gap: the row below, before its top.
		assert_eq!(l.at(33.0), (-2, -7.0));
		assert_eq!(l.at(61.0), (0, -3.0));
		assert_eq!(l.at(158.0), (5, -1.0));
		assert_eq!(l.at(165.0), (5, 6.0));
	}

	#[test]
	fn grid_rows_and_gaps_at_the_top_snap_to_their_nearest_edge_and_a_block_never() {
		let l = layout();
		assert_eq!(l.snap(13.0), (10.0, 3.0));
		assert_eq!(l.snap(17.0), (20.0, -3.0));
		assert_eq!(l.snap(33.0), (30.0, 3.0));
		assert_eq!(l.snap(36.0), (40.0, -4.0));
		assert_eq!(l.snap(61.0), (60.0, 1.0));
		assert_eq!(l.snap(62.0), (64.0, -2.0));
		assert_eq!(l.snap(76.0), (76.0, 0.0));
	}

	#[test]
	fn the_tail_shows_the_live_bar_unless_that_hides_the_cursor_row() {
		let l = layout();
		// The end at the bottom: the bar above row 5 is in view.
		assert_eq!(l.tail(100.0, Some(5), Some(5)), 89.0);
		// A short view: raised to the bar above row 5.
		assert_eq!(l.tail(35.0, Some(5), Some(5)), 149.0);
		// The cursor two rows below the bar: its row stays at the bottom.
		assert_eq!(l.tail(25.0, Some(5), Some(6)), 154.0);
		assert_eq!(l.tail(35.0, None, None), l.max_scroll(35.0));
	}

	#[test]
	fn content_shorter_than_the_view_never_scrolls() {
		let l = layout();
		assert_eq!(l.max_scroll(400.0), 0.0);
		assert_eq!(l.max_scroll(100.0), 89.0);
		let empty = Layout::new(10.0, 0, 0, &[], &[]);
		assert_eq!(empty.at(5.0), (0, 0.0));
		assert!(!empty.segmented());
	}
}
