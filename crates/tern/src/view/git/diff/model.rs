//! The display model: which line every visual row of the diff surface
//! shows, for the unified, split and whole-file layouts, plus the pure
//! helpers the renderer needs (row text, find-hit ranges, minimap bands).

use stencil_git::model::{DiffDoc, DiffRow, Line, RowKind};

/// Which side of a diff row a unified row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
	/// The removed (old) line.
	Old,
	/// The added (new) line.
	New,
	/// Context: the line exists on both sides.
	Both,
}

/// One visual row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vis {
	/// A hunk header: its diff row and hunk index.
	Hunk {
		/// Diff row index.
		row:  usize,
		/// Index into `DiffDoc::hunks`.
		hunk: usize,
	},
	/// Unified: one side of a diff row.
	Line {
		/// Diff row index.
		row:  usize,
		/// Which side.
		side: Side,
	},
	/// Split: both sides of a diff row.
	Pair {
		/// Diff row index.
		row: usize,
	},
	/// Whole file: a line index (0-based).
	File {
		/// Line index.
		line: usize,
	},
}

impl Vis {
	/// The diff row this visual row shows (none for file lines).
	pub const fn row(self) -> Option<usize> {
		match self {
			Self::Hunk { row, .. } | Self::Line { row, .. } | Self::Pair { row } => Some(row),
			Self::File { .. } => None,
		}
	}
}

/// The visual rows of one layout and the way back from diff rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
	/// Visual rows, top to bottom.
	pub vis:   Vec<Vis>,
	/// The first visual row of every diff row (seeking, find hits).
	pub first: Vec<usize>,
}

impl Layout {
	/// Number of visual rows.
	pub const fn len(&self) -> usize {
		self.vis.len()
	}

	/// The visual row a diff row starts at (clamped).
	pub fn at(&self, row: usize) -> usize {
		self
			.first
			.get(row)
			.copied()
			.unwrap_or_else(|| self.vis.len().saturating_sub(1))
	}
}

/// Whether a diff row is a change (pickable, staged by line).
pub const fn is_change(kind: RowKind) -> bool {
	matches!(kind, RowKind::Changed | RowKind::Added | RowKind::Deleted)
}

/// The unified layout: context once, and within every change block all
/// removed lines first, then all added lines.
pub fn unified(doc: &DiffDoc) -> Layout {
	let rows = &doc.rows;
	let mut vis = Vec::with_capacity(rows.len() + rows.len() / 4);
	let mut first = vec![0; rows.len()];
	let mut hunk = 0;
	let mut i = 0;
	while i < rows.len() {
		match rows[i].kind {
			RowKind::Hunk => {
				first[i] = vis.len();
				vis.push(Vis::Hunk { row: i, hunk });
				hunk += 1;
				i += 1;
			},
			RowKind::Context => {
				first[i] = vis.len();
				vis.push(Vis::Line { row: i, side: Side::Both });
				i += 1;
			},
			_ => {
				let end = rows[i..]
					.iter()
					.position(|r| !is_change(r.kind))
					.map_or(rows.len(), |n| i + n);
				for (r, row) in rows.iter().enumerate().take(end).skip(i) {
					first[r] = vis.len();
					if row.old.is_some() {
						vis.push(Vis::Line { row: r, side: Side::Old });
					}
				}
				for (r, row) in rows.iter().enumerate().take(end).skip(i) {
					if row.new.is_some() {
						if row.old.is_none() {
							first[r] = vis.len();
						}
						vis.push(Vis::Line { row: r, side: Side::New });
					}
				}
				i = end;
			},
		}
	}
	Layout { vis, first }
}

/// The split layout: one visual row per diff row.
pub fn split(doc: &DiffDoc) -> Layout {
	let mut hunk = 0;
	let vis = doc
		.rows
		.iter()
		.enumerate()
		.map(|(row, r)| {
			if r.kind == RowKind::Hunk {
				hunk += 1;
				Vis::Hunk { row, hunk: hunk - 1 }
			} else {
				Vis::Pair { row }
			}
		})
		.collect();
	Layout { vis, first: (0..doc.rows.len()).collect() }
}

/// The whole-file layout of `lines` lines.
pub fn file(lines: usize) -> Layout {
	Layout { vis: (0..lines).map(|line| Vis::File { line }).collect(), first: Vec::new() }
}

/// The rows of the hunk whose header is diff row `header`: up to the next
/// header or the end.
pub fn hunk_rows(doc: &DiffDoc, header: usize) -> std::ops::Range<usize> {
	let start = header + 1;
	let end = doc.rows[start.min(doc.rows.len())..]
		.iter()
		.position(|r| r.kind == RowKind::Hunk)
		.map_or(doc.rows.len(), |n| start + n);
	start..end
}

/// `layout` narrowed to hunk `hunk` of `doc` (its header and rows): the
/// hunk view. Diff rows outside it map to its first visual row.
pub fn only_hunk(doc: &DiffDoc, layout: &Layout, hunk: usize) -> Layout {
	let Some(h) = doc.hunks.get(hunk) else {
		return layout.clone();
	};
	let rows = h.row..hunk_rows(doc, h.row).end;
	let vis: Vec<Vis> = layout
		.vis
		.iter()
		.copied()
		.filter(|v| v.row().is_some_and(|r| rows.contains(&r)))
		.collect();
	let mut first: Vec<Option<usize>> = vec![None; layout.first.len()];
	for (at, v) in vis.iter().enumerate() {
		if let Some(slot) = v.row().and_then(|r| first.get_mut(r))
			&& slot.is_none()
		{
			*slot = Some(at);
		}
	}
	Layout { vis, first: first.into_iter().map(|at| at.unwrap_or(0)).collect() }
}

/// Characters of `text` (the wrap unit: tab-expanded monospace cells).
fn chars(text: &str) -> usize {
	text.chars().count()
}

/// The characters visual row `v` of `doc` shows (the longer side of a
/// split pair; hunk headers never wrap).
pub fn vis_width(doc: &DiffDoc, v: Vis) -> usize {
	let len = |l: &Option<Line>| l.as_ref().map_or(0, |l| chars(&l.text));
	match v {
		Vis::Line { row, side: Side::Old } => len(&doc.rows[row].old),
		Vis::Line { row, .. } => len(&doc.rows[row].new),
		Vis::Pair { row } => len(&doc.rows[row].old).max(len(&doc.rows[row].new)),
		Vis::Hunk { .. } | Vis::File { .. } => 0,
	}
}

/// `layout` with every visual row repeated once per `cols`-character
/// segment of its text (`width` of each row), and each repeat's segment
/// index: word wrap on a fixed-width grid.
pub fn wrap(layout: &Layout, cols: usize, width: impl Fn(Vis) -> usize) -> (Layout, Vec<u32>) {
	let cols = cols.max(8);
	let mut vis = Vec::with_capacity(layout.vis.len());
	let mut seg = Vec::with_capacity(layout.vis.len());
	let mut moved = Vec::with_capacity(layout.vis.len());
	for &v in &layout.vis {
		moved.push(vis.len());
		let n = width(v).div_ceil(cols).max(1);
		for s in 0..n {
			vis.push(v);
			seg.push(u32::try_from(s).unwrap_or(u32::MAX));
		}
	}
	let first = layout
		.first
		.iter()
		.map(|&at| moved.get(at).copied().unwrap_or(0))
		.collect();
	(Layout { vis, first }, seg)
}

/// The byte range of segment `seg` (`cols` characters each) of `text`.
pub fn segment(text: &str, cols: usize, seg: usize) -> std::ops::Range<usize> {
	let cols = cols.max(8);
	let byte = |nth: usize| {
		text
			.char_indices()
			.nth(nth)
			.map_or(text.len(), |(at, _)| at)
	};
	byte(seg * cols)..byte((seg + 1) * cols)
}

/// The text a picked row copies as: the new side for additions, changes
/// and context, the old side for deletions.
pub fn row_text(row: &DiffRow) -> Option<&str> {
	match row.kind {
		RowKind::Hunk => None,
		RowKind::Deleted => row.old.as_ref().map(|l| l.text.as_str()),
		_ => row
			.new
			.as_ref()
			.or(row.old.as_ref())
			.map(|l| l.text.as_str()),
	}
}

/// Byte ranges of case-insensitive occurrences of `query` in `text`
/// (non-overlapping, left to right).
pub fn find_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
	let mut out = Vec::new();
	if query.is_empty() {
		return out;
	}
	let mut at = 0;
	while at < text.len() {
		if let Some(len) = match_len(&text[at..], query) {
			out.push((at, at + len));
			at += len.max(1);
		} else {
			at += text[at..].chars().next().map_or(1, char::len_utf8);
		}
	}
	out
}

/// The byte length of the prefix of `text` equal to `query` ignoring case.
fn match_len(text: &str, query: &str) -> Option<usize> {
	let mut t = text.char_indices();
	for q in query.chars() {
		let (_, c) = t.next()?;
		if c != q && !c.to_lowercase().eq(q.to_lowercase()) {
			return None;
		}
	}
	Some(t.next().map_or(text.len(), |(i, _)| i))
}

/// What a minimap band marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Band {
	/// Added lines.
	Added,
	/// Removed lines.
	Deleted,
	/// Replaced lines (split layout).
	Changed,
}

/// The band a visual row belongs to, if any.
pub fn band(doc: &DiffDoc, vis: Vis) -> Option<Band> {
	match vis {
		Vis::Line { side: Side::Old, .. } => Some(Band::Deleted),
		Vis::Line { side: Side::New, .. } => Some(Band::Added),
		Vis::Pair { row } => match doc.rows[row].kind {
			RowKind::Added => Some(Band::Added),
			RowKind::Deleted => Some(Band::Deleted),
			RowKind::Changed => Some(Band::Changed),
			_ => None,
		},
		_ => None,
	}
}

/// Runs of equal bands over the visual rows: `(first, count, band)`.
pub fn bands(
	len: usize,
	mut band_of: impl FnMut(usize) -> Option<Band>,
) -> Vec<(usize, usize, Band)> {
	let mut out: Vec<(usize, usize, Band)> = Vec::new();
	for i in 0..len {
		let Some(b) = band_of(i) else {
			continue;
		};
		match out.last_mut() {
			Some((start, n, last)) if *last == b && *start + *n == i => *n += 1,
			_ => out.push((i, 1, b)),
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use stencil_git::model::{DiffRequest, Hunk, Line, Scope};

	use super::*;

	/// A line numbered `no` reading `text`.
	fn line(no: u32, text: &str) -> Line {
		Line { no, text: text.to_owned(), mark: None }
	}

	/// A doc with one hunk: context, a replacement, a pure deletion, a pure
	/// addition, context.
	fn doc() -> DiffDoc {
		let row = |kind, old, new| DiffRow { kind, old, new };
		DiffDoc {
			request:   DiffRequest {
				path:       "a.rs".into(),
				old_path:   None,
				scope:      Scope::Unstaged,
				whitespace: Default::default(),
			},
			old_label: "index".into(),
			new_label: "worktree".into(),
			rows:      vec![
				row(RowKind::Hunk, None, None),
				row(RowKind::Context, Some(line(1, "a")), Some(line(1, "a"))),
				row(RowKind::Changed, Some(line(2, "b")), Some(line(2, "B"))),
				row(RowKind::Deleted, Some(line(3, "c")), None),
				row(RowKind::Added, None, Some(line(3, "d"))),
				row(RowKind::Context, Some(line(4, "e")), Some(line(4, "e"))),
			],
			hunks:     vec![Hunk {
				row:       0,
				header:    "@@ -1,4 +1,4 @@".into(),
				old_start: 1,
				old_lines: 4,
				new_start: 1,
				new_lines: 4,
			}],
			binary:    false,
			adds:      2,
			dels:      2,
			patchable: true,
			assets:    None,
		}
	}

	#[test]
	fn wrapping_repeats_rows_per_segment_and_keeps_seeks() {
		let base = unified(&doc());
		// The removed half of row 2 is 20 characters: three 8-column segments.
		let width = |v: Vis| {
			if v == (Vis::Line { row: 2, side: Side::Old }) {
				20
			} else {
				1
			}
		};
		let (layout, seg) = wrap(&base, 8, width);
		assert_eq!(layout.len(), base.len() + 2);
		assert_eq!(seg, [0, 0, 0, 1, 2, 0, 0, 0, 0]);
		assert_eq!(layout.first, vec![0, 1, 2, 5, 7, 8]);
		assert_eq!(segment("abcdefghijkl", 8, 1), 8..12);
		assert_eq!(segment("äöüäöüäöüx", 8, 1), 16..19);
		assert_eq!(segment("short", 8, 1), 5..5);
	}

	#[test]
	fn hunk_view_keeps_one_hunk() {
		let mut d = doc();
		// A second hunk after the first.
		d.rows
			.push(DiffRow { kind: RowKind::Hunk, old: None, new: None });
		d.rows
			.push(DiffRow { kind: RowKind::Added, old: None, new: Some(line(9, "z")) });
		let mut second = d.hunks[0].clone();
		second.row = 6;
		d.hunks.push(second);
		let base = split(&d);
		let one = only_hunk(&d, &base, 1);
		assert_eq!(one.vis, vec![Vis::Hunk { row: 6, hunk: 1 }, Vis::Pair { row: 7 }]);
		assert_eq!(one.first[7], 1);
		assert_eq!(one.first[2], 0, "rows of other hunks seek to the top");
		assert_eq!(only_hunk(&d, &base, 0).len(), 6);
	}

	#[test]
	fn unified_lists_removed_lines_before_added_ones() {
		let layout = unified(&doc());
		let line = |row, side| Vis::Line { row, side };
		assert_eq!(layout.vis, vec![
			Vis::Hunk { row: 0, hunk: 0 },
			line(1, Side::Both),
			line(2, Side::Old),
			line(3, Side::Old),
			line(2, Side::New),
			line(4, Side::New),
			line(5, Side::Both),
		]);
		// A replacement starts at its removed half; a pure addition at its
		// added line.
		assert_eq!(layout.first, vec![0, 1, 2, 3, 5, 6]);
	}

	#[test]
	fn split_is_one_row_per_diff_row() {
		let layout = split(&doc());
		assert_eq!(layout.len(), 6);
		assert_eq!(layout.vis[0], Vis::Hunk { row: 0, hunk: 0 });
		assert_eq!(layout.at(4), 4);
		assert_eq!(layout.at(99), 5);
	}

	#[test]
	fn hunk_rows_stop_at_the_next_header() {
		let mut d = doc();
		d.rows
			.insert(3, DiffRow { kind: RowKind::Hunk, old: None, new: None });
		assert_eq!(hunk_rows(&d, 0), 1..3);
		assert_eq!(hunk_rows(&d, 3), 4..7);
	}

	#[test]
	fn copied_text_takes_the_side_that_has_the_line() {
		let d = doc();
		let texts: Vec<_> = d.rows.iter().map(row_text).collect();
		assert_eq!(texts, vec![None, Some("a"), Some("B"), Some("c"), Some("d"), Some("e")]);
	}

	#[test]
	fn find_is_case_insensitive_and_non_overlapping() {
		assert_eq!(find_ranges("Foo foo FOO", "foo"), vec![(0, 3), (4, 7), (8, 11)]);
		assert_eq!(find_ranges("aaaa", "aa"), vec![(0, 2), (2, 4)]);
		assert_eq!(find_ranges("ÉtÉ été", "été"), vec![(0, 5), (6, 11)]);
		assert!(find_ranges("abc", "").is_empty());
		assert!(find_ranges("ab", "abc").is_empty());
	}

	#[test]
	fn bands_merge_adjacent_rows_of_one_kind() {
		let d = doc();
		let layout = unified(&d);
		let runs = bands(layout.len(), |i| band(&d, layout.vis[i]));
		assert_eq!(runs, vec![(2, 2, Band::Deleted), (4, 2, Band::Added)]);
		let layout = split(&d);
		let runs = bands(layout.len(), |i| band(&d, layout.vis[i]));
		assert_eq!(runs, vec![(2, 1, Band::Changed), (3, 1, Band::Deleted), (4, 1, Band::Added)]);
	}
}
