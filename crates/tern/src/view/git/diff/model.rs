//! The display model: which line every visual row of the diff surface
//! shows, for the unified, split and whole-file layouts, plus the pure
//! helpers the renderer needs (row text, find-hit ranges, minimap bands)
//! and the unchanged lines outside the hunks ([`Region`]), folded into gap
//! rows until revealed ([`Reveal`], [`unfold`]).

use std::ops::Range;

use stencil_git::model::{DiffDoc, DiffRow, Line, RowKind};

/// Unchanged lines one expand-up or expand-down step reveals.
pub const STEP: u32 = 20;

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
	/// Unchanged lines outside the hunks, folded away.
	Gap {
		/// Its first old line (1-based).
		old:   u32,
		/// Its first new line (1-based).
		new:   u32,
		/// Its lines.
		len:   u32,
		/// Lines show above it (it can expand down from them).
		above: bool,
		/// Lines show below it (it can expand up from them).
		below: bool,
	},
	/// An unchanged line outside the hunks, revealed (both sides, 1-based).
	Ctx {
		/// Old line.
		old: u32,
		/// New line.
		new: u32,
	},
}

impl Vis {
	/// The diff row this visual row shows (none for file lines, gaps and
	/// revealed context).
	pub const fn row(self) -> Option<usize> {
		match self {
			Self::Hunk { row, .. } | Self::Line { row, .. } | Self::Pair { row } => Some(row),
			Self::File { .. } | Self::Gap { .. } | Self::Ctx { .. } => None,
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

/// `layout` narrowed to hunk `hunk` of `doc`: the unchanged lines (gaps and
/// revealed context) above it, its header and rows, and the unchanged lines
/// below it up to the next header: the hunk view. Diff rows outside it map
/// to its first visual row.
pub fn only_hunk(doc: &DiffDoc, layout: &Layout, hunk: usize) -> Layout {
	let Some(h) = doc.hunks.get(hunk) else {
		return layout.clone();
	};
	let Some(head) = layout.vis.iter().position(|v| v.row() == Some(h.row)) else {
		return layout.clone();
	};
	let start = layout.vis[..head]
		.iter()
		.rposition(|v| v.row().is_some())
		.map_or(0, |at| at + 1);
	let end = layout.vis[head + 1..]
		.iter()
		.position(|v| matches!(v, Vis::Hunk { .. }))
		.map_or(layout.vis.len(), |n| head + 1 + n);
	let vis = layout.vis[start..end].to_vec();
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
/// split pair; hunk headers and gaps never wrap). Revealed context is not
/// in `doc`: its sides' text is measured by the caller.
pub fn vis_width(doc: &DiffDoc, v: Vis) -> usize {
	let len = |l: &Option<Line>| l.as_ref().map_or(0, |l| chars(&l.text));
	match v {
		Vis::Line { row, side: Side::Old } => len(&doc.rows[row].old),
		Vis::Line { row, .. } => len(&doc.rows[row].new),
		Vis::Pair { row } => len(&doc.rows[row].old).max(len(&doc.rows[row].new)),
		Vis::Hunk { .. } | Vis::File { .. } | Vis::Gap { .. } | Vis::Ctx { .. } => 0,
	}
}

/// Unchanged lines outside the hunks: before the first hunk, between two,
/// or after the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
	/// The hunk after it (`DiffDoc::hunks.len()`: after the last hunk).
	pub hunk: usize,
	/// Its first old line (1-based).
	pub old:  u32,
	/// Its first new line (1-based).
	pub new:  u32,
	/// Its lines.
	pub len:  u32,
}

impl Region {
	/// Its new lines.
	pub const fn lines(&self) -> Range<u32> {
		self.new..self.new + self.len
	}
}

/// The unchanged regions of `doc` between its hunks and the ends of its
/// sides (`old_len` and `new_len` lines), from the hunks' headers. A hunk
/// that adds or removes nothing on a side starts after the line its
/// header names, as git writes it. Adjacent hunks leave no region.
pub fn regions(doc: &DiffDoc, old_len: u32, new_len: u32) -> Vec<Region> {
	if doc.hunks.is_empty() {
		return Vec::new();
	}
	let mut out = Vec::with_capacity(doc.hunks.len() + 1);
	let mut push = |hunk, (old, new): (u32, u32), (old_end, new_end): (u32, u32)| {
		let len = old_end.saturating_sub(old).min(new_end.saturating_sub(new));
		if len > 0 {
			out.push(Region { hunk, old, new, len });
		}
	};
	let mut next = (1, 1);
	for (i, h) in doc.hunks.iter().enumerate() {
		let first =
			(h.old_start + u32::from(h.old_lines == 0), h.new_start + u32::from(h.new_lines == 0));
		push(i, next, first);
		next = (first.0 + h.old_lines, first.1 + h.new_lines);
	}
	push(doc.hunks.len(), next, (old_len + 1, new_len + 1));
	out
}

/// Whether every line of `doc` reads as its side does (`old` and `new` give
/// line `i`, 0-based), so the sides can show the lines around the hunks.
/// A context row needs one side: ignoring whitespace, git prints one text
/// for both. Sides that went through a filter or are LFS pointers differ.
pub fn agrees<'a>(
	doc: &DiffDoc,
	old: impl Fn(usize) -> Option<&'a str>,
	new: impl Fn(usize) -> Option<&'a str>,
) -> bool {
	let on = |side: &dyn Fn(usize) -> Option<&'a str>, line: &Option<Line>| {
		line.as_ref().is_none_or(|l| {
			(l.no as usize)
				.checked_sub(1)
				.and_then(side)
				.is_some_and(|t| t == l.text)
		})
	};
	doc.rows.iter().all(|r| match r.kind {
		RowKind::Hunk => true,
		RowKind::Context => on(&old, &r.old) || on(&new, &r.new),
		_ => on(&old, &r.old) && on(&new, &r.new),
	})
}

/// Which part of a gap a button reveals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expand {
	/// [`STEP`] lines at its bottom (up from the lines below it).
	Up,
	/// [`STEP`] lines at its top (down from the lines above it).
	Down,
	/// All of it.
	All,
}

/// The new lines revealed outside the hunks: sorted, disjoint ranges that
/// never touch (touching ones merge).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Reveal(Vec<Range<u32>>);

impl Reveal {
	/// Folds everything away again.
	pub fn clear(&mut self) {
		self.0.clear();
	}

	/// Reveals `lines`, merging the ranges it overlaps or touches; whether
	/// anything new shows.
	pub fn add(&mut self, lines: Range<u32>) -> bool {
		if lines.is_empty()
			|| self
				.0
				.iter()
				.any(|r| r.start <= lines.start && lines.end <= r.end)
		{
			return false;
		}
		let (mut start, mut end) = (lines.start, lines.end);
		self.0.retain(|r| {
			let apart = r.end < start || r.start > end;
			if !apart {
				start = start.min(r.start);
				end = end.max(r.end);
			}
			apart
		});
		let at = self.0.partition_point(|r| r.start < start);
		self.0.insert(at, start..end);
		true
	}

	/// The runs of `lines` still folded away, top to bottom.
	pub fn hidden(&self, lines: Range<u32>) -> Vec<Range<u32>> {
		let mut out = Vec::new();
		let mut at = lines.start;
		for r in &self.0 {
			if r.end <= at {
				continue;
			}
			if r.start >= lines.end {
				break;
			}
			if r.start > at {
				out.push(at..r.start);
			}
			at = r.end;
		}
		if at < lines.end {
			out.push(at..lines.end);
		}
		out
	}

	/// Reveals what `how` names of the folded run `run`.
	pub fn expand(&mut self, run: Range<u32>, how: Expand) -> bool {
		let step = (run.end - run.start).min(STEP);
		let lines = match how {
			Expand::Up => run.end - step..run.end,
			Expand::Down => run.start..run.start + step,
			Expand::All => run,
		};
		self.add(lines)
	}

	/// Reveals [`STEP`] more lines on each side of hunk `hunk`: the bottom
	/// of the folded run nearest above it, the top of the one nearest below.
	pub fn around(&mut self, regions: &[Region], hunk: usize) -> bool {
		let before = regions
			.iter()
			.find(|r| r.hunk == hunk)
			.and_then(|r| self.hidden(r.lines()).pop());
		let after = regions
			.iter()
			.find(|r| r.hunk == hunk + 1)
			.and_then(|r| self.hidden(r.lines()).into_iter().next());
		let up = before.is_some_and(|run| self.expand(run, Expand::Up));
		let down = after.is_some_and(|run| self.expand(run, Expand::Down));
		up || down
	}

	/// Whether any line of `regions` is folded away.
	pub fn hides(&self, regions: &[Region]) -> bool {
		regions.iter().any(|r| !self.hidden(r.lines()).is_empty())
	}

	/// Reveals every line of `regions`.
	pub fn all(&mut self, regions: &[Region]) {
		for r in regions {
			self.add(r.lines());
		}
	}
}

/// `layout` (unified or split) of `doc` with its unchanged `regions` in
/// place, above the header of the hunk after each and at the end: lines
/// `reveal` shows as context rows, each run of the others folded into a gap
/// row.
pub fn unfold(doc: &DiffDoc, layout: &Layout, regions: &[Region], reveal: &Reveal) -> Layout {
	if regions.is_empty() {
		return layout.clone();
	}
	let tail = doc.hunks.len();
	let emit = |vis: &mut Vec<Vis>, region: &Region| {
		let lines = region.lines();
		let ctx = |vis: &mut Vec<Vis>, run: Range<u32>| {
			vis.extend(run.map(|new| Vis::Ctx { old: region.old + (new - region.new), new }));
		};
		let mut at = lines.start;
		for run in reveal.hidden(lines.clone()) {
			ctx(vis, at..run.start);
			vis.push(Vis::Gap {
				old:   region.old + (run.start - region.new),
				new:   run.start,
				len:   run.end - run.start,
				above: region.hunk > 0 || run.start > lines.start,
				below: region.hunk < tail || run.end < lines.end,
			});
			at = run.end;
		}
		ctx(vis, at..lines.end);
	};
	let mut vis = Vec::with_capacity(layout.vis.len() + regions.len());
	let mut moved = Vec::with_capacity(layout.vis.len());
	let mut next = regions.iter().peekable();
	for &v in &layout.vis {
		if let Vis::Hunk { hunk, .. } = v {
			while let Some(region) = next.next_if(|r| r.hunk <= hunk) {
				emit(&mut vis, region);
			}
		}
		moved.push(vis.len());
		vis.push(v);
	}
	for region in next {
		emit(&mut vis, region);
	}
	let first = layout
		.first
		.iter()
		.map(|&at| moved.get(at).copied().unwrap_or(0))
		.collect();
	Layout { vis, first }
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

	/// A doc of `hunks` hunks, each `(old_start, old_lines, new_start,
	/// new_lines)`: a header row and one row per line, its context and
	/// changes not modeled.
	fn hunked(hunks: &[(u32, u32, u32, u32)]) -> DiffDoc {
		let mut d = doc();
		d.rows.clear();
		d.hunks.clear();
		for &(old_start, old_lines, new_start, new_lines) in hunks {
			d.hunks.push(Hunk {
				row: d.rows.len(),
				header: format!("@@ -{old_start},{old_lines} +{new_start},{new_lines} @@"),
				old_start,
				old_lines,
				new_start,
				new_lines,
			});
			d.rows
				.push(DiffRow { kind: RowKind::Hunk, old: None, new: None });
			for i in 0..old_lines.max(new_lines) {
				let old = (i < old_lines).then(|| line(old_start + i, "o"));
				let new = (i < new_lines).then(|| line(new_start + i, "n"));
				d.rows.push(DiffRow { kind: RowKind::Changed, old, new });
			}
		}
		d
	}

	#[test]
	fn regions_cover_the_lines_between_and_around_hunks() {
		// 40 lines; old 10–12 became new 10–13, old 30–31 new 31–32.
		let d = hunked(&[(10, 3, 10, 4), (30, 2, 31, 2)]);
		assert_eq!(regions(&d, 40, 41), vec![
			Region { hunk: 0, old: 1, new: 1, len: 9 },
			Region { hunk: 1, old: 13, new: 14, len: 17 },
			Region { hunk: 2, old: 32, new: 33, len: 9 },
		]);
		// Adjacent hunks and hunks at either end of the file leave nothing.
		let d = hunked(&[(1, 2, 1, 2), (3, 1, 3, 1)]);
		assert_eq!(regions(&d, 3, 3), vec![]);
		// A pure addition after old line 5 and a pure deletion of the last line.
		let d = hunked(&[(5, 0, 6, 2), (9, 1, 10, 0)]);
		assert_eq!(regions(&d, 9, 10), vec![Region { hunk: 0, old: 1, new: 1, len: 5 }, Region {
			hunk: 1,
			old:  6,
			new:  8,
			len:  3,
		},]);
	}

	#[test]
	fn folded_regions_become_gaps_around_revealed_context() {
		let d = hunked(&[(10, 1, 10, 1), (60, 1, 60, 1)]);
		let r = regions(&d, 65, 65);
		let base = unified(&d);
		let gap = |new: u32, len: u32, above, below| Vis::Gap { old: new, new, len, above, below };
		let mut reveal = Reveal::default();
		let all = unfold(&d, &base, &r, &reveal);
		assert_eq!(all.vis, vec![
			gap(1, 9, false, true),
			Vis::Hunk { row: 0, hunk: 0 },
			Vis::Line { row: 1, side: Side::Old },
			Vis::Line { row: 1, side: Side::New },
			gap(11, 49, true, true),
			Vis::Hunk { row: 2, hunk: 1 },
			Vis::Line { row: 3, side: Side::Old },
			Vis::Line { row: 3, side: Side::New },
			gap(61, 5, true, false),
		]);
		assert_eq!(all.first, vec![1, 2, 5, 6], "diff rows seek past the gaps");

		// Expanding the middle gap down then up leaves the run between.
		let middle = 11..60;
		assert!(reveal.expand(middle.clone(), Expand::Down));
		assert!(reveal.expand(reveal.hidden(middle.clone())[0].clone(), Expand::Up));
		assert_eq!(reveal.hidden(middle.clone()), vec![31..40]);
		let some = unfold(&d, &base, &r, &reveal);
		let ctx: Vec<u32> = some
			.vis
			.iter()
			.filter_map(|v| match v {
				Vis::Ctx { new, .. } => Some(*new),
				_ => None,
			})
			.collect();
		assert_eq!(ctx, (11..31).chain(40..60).collect::<Vec<_>>());
		assert!(some.vis.contains(&gap(31, 9, true, true)));
		// The rest of the run merges both reveals into one: no gap is left.
		assert!(reveal.expand(31..40, Expand::Up));
		assert_eq!(reveal, Reveal(std::iter::once(11..60).collect()));
		assert!(reveal.hidden(middle).is_empty());
		assert!(!reveal.add(12..20), "nothing new");
	}

	#[test]
	fn around_and_all_reveal_both_sides_of_a_hunk() {
		let d = hunked(&[(30, 1, 30, 1), (80, 1, 80, 1)]);
		let r = regions(&d, 100, 100);
		let mut reveal = Reveal::default();
		assert!(reveal.around(&r, 0));
		assert_eq!(reveal, Reveal(vec![10..30, 31..51]));
		assert!(reveal.around(&r, 0), "again: 20 more each way");
		assert_eq!(reveal, Reveal(vec![1..30, 31..71]));
		assert!(reveal.hides(&r));
		reveal.all(&r);
		assert!(!reveal.hides(&r));
		assert_eq!(reveal, Reveal(vec![1..30, 31..80, 81..101]));
		// Around the last hunk: the tail region below it.
		let mut reveal = Reveal::default();
		assert!(reveal.around(&r, 1));
		assert_eq!(reveal, Reveal(vec![60..80, 81..101]));
	}

	#[test]
	fn the_hunk_view_keeps_the_gaps_around_its_hunk() {
		let d = hunked(&[(10, 1, 10, 1), (40, 1, 40, 1)]);
		let r = regions(&d, 45, 45);
		let full = unfold(&d, &split(&d), &r, &Reveal::default());
		let one = only_hunk(&d, &full, 1);
		assert_eq!(one.vis, vec![
			Vis::Gap { old: 11, new: 11, len: 29, above: true, below: true },
			Vis::Hunk { row: 2, hunk: 1 },
			Vis::Pair { row: 3 },
			Vis::Gap { old: 41, new: 41, len: 5, above: true, below: false },
		]);
	}

	#[test]
	fn sides_agree_unless_a_line_differs() {
		let d = doc();
		let old = ["a", "b", "c", "e"];
		let new = ["a", "B", "d", "e"];
		assert!(agrees(&d, |i| old.get(i).copied(), |i| new.get(i).copied()));
		let filtered = ["a", "b", "x", "e"];
		assert!(!agrees(&d, |i| filtered.get(i).copied(), |i| new.get(i).copied()));
		// Context needs only one side (git prints one text ignoring whitespace).
		let spaced = ["  a", "b", "c", "e"];
		assert!(agrees(&d, |i| spaced.get(i).copied(), |i| new.get(i).copied()));
		assert!(!agrees(&d, |i| old.get(i).copied(), |_| None));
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
