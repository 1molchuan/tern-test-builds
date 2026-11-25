//! The marks on the frame's rows: selections, carets, current lines, find
//! matches, occurrences, git tints and word marks, diagnostics, bracket
//! boxes, the ⌘-hovered link and the drop caret.

use std::ops::Range;

use crate::{
	CodeView, Document, DragMode, Layout,
	cells::{Clusters, advance},
	git,
	paint::{self, Caret, Frame, Row},
};

impl CodeView {
	/// Selections, carets, current lines, find marks, the selection's
	/// occurrences, bracket boxes, the ⌘-hovered link and the drop caret
	/// for the rows.
	pub(crate) fn marks(&self, doc: &Document) {
		let text = &doc.text;
		let tab = self.text.map.tab();
		let mut frame = self.rows.frame.borrow_mut();
		let focused = self.carets.focused;
		let first = frame.first;
		let visible = self.search.find.visible();
		let current_hit = self.search.find.current();
		let occur = self.search.occur.visible();
		let own = self.sels.primary().range();
		let any_selected = self.sels.iter().any(|s| !s.is_empty());
		let hunks = self.git.changes.hunks();
		let inline = self.inline_shown();
		let drop_at = match self.input.drag.as_ref().map(|d| d.mode) {
			Some(DragMode::Move(at)) => at,
			_ => None,
		};
		let Frame { rows, carets, current, lines, brackets, link, drop, .. } = &mut *frame;
		carets.clear();
		current.clear();
		lines.clear();
		brackets.clear();
		link.clear();
		*drop = None;
		let primary = self.sels.primary_index();
		// Word marks (byte ranges of a line) as display columns of a row.
		let word_cols = |row: &mut Row, line_start: usize, marks: Option<&git::Marks>| {
			row.words.clear();
			let len = row.text.len() - row.preedit.map_or_default(|(a, b)| (b - a) as usize);
			for r in marks.into_iter().flatten() {
				let (a, b) = ((r.start as usize).max(row.byte0), (r.end as usize).min(row.byte0 + len));
				if a >= b {
					continue;
				}
				let ca = Self::col_in_row(row, line_start, line_start + a, tab).unwrap_or(row.x0);
				let cb = Self::col_in_row(row, line_start, line_start + b, tab).unwrap_or(ca);
				if ca < cb {
					row.words.push((ca, cb));
				}
			}
		};
		for (i, row) in rows.iter_mut().enumerate() {
			row.sel.clear();
			row.marks.clear();
			row.occur.clear();
			row.diags.clear();
			row.atoms.clear();
			if row.line == usize::MAX {
				continue;
			}
			// Phantom rows hold no text: no carets, selections or finds.
			if let Some(k) = row.ghost {
				let room = self.room_rows(row.line);
				if k < room {
					continue;
				}
				let k = k - room;
				row.git = paint::GIT_PHANTOM;
				row.tint = paint::TINT_DEL;
				let marks = git::above(hunks, row.line)
					.and_then(|h| self.git.changes.words(h))
					.and_then(|w| w.old.get(k as usize));
				word_cols(row, 0, marks);
				continue;
			}
			let at = git::find(hunks, row.line);
			let h = at.map(|i| &hunks[i]);
			row.git = match h.map(|h| h.kind) {
				Some(git::Kind::Deleted)
					if row.sub == 0 && !(inline && h.is_some_and(|h| self.expanded(h))) =>
				{
					paint::GIT_DEL
				},
				Some(git::Kind::Deleted) | None => 0,
				Some(git::Kind::Added) => paint::GIT_ADD,
				Some(git::Kind::Modified) => paint::GIT_MOD,
			};
			row.tint = match h.map(|h| h.kind) {
				Some(git::Kind::Added) if inline => paint::TINT_ADD,
				Some(git::Kind::Modified) if inline => paint::TINT_MOD,
				_ => 0,
			};
			let range = text.line_range(row.line);
			let line_start = range.start;
			let line_end = range.end;
			let marks = match (at, h) {
				(Some(i), Some(h)) if inline && h.kind == git::Kind::Modified => self
					.git
					.changes
					.words(i)
					.and_then(|w| w.new.get(row.line - h.new.start)),
				_ => None,
			};
			word_cols(row, line_start, marks);
			let row_start = line_start + row.byte0;
			let text_len = row.text.len() - row.preedit.map_or_default(|(a, b)| (b - a) as usize);
			let row_end = row_start + text_len;
			let at_end = row_end == line_end;
			let vis_row = first + i as u64;
			for (k, sel) in self.sels.iter().enumerate() {
				let r = sel.range();
				if !sel.is_empty() && r.start <= row_end && r.end > row_start {
					let a =
						Self::col_in_row(row, line_start, r.start.max(row_start), tab).unwrap_or(row.x0);
					let b = Self::col_in_row(row, line_start, r.end.min(row_end), tab).unwrap_or(a);
					let eol = at_end && r.end > line_end;
					if a < b || eol {
						row.sel.push((a, b, eol));
					}
				}
				// A caret at a wrapped row's break belongs to the next row.
				// An inline view (a Markdown code block) shows none
				// unless it has focus: the document's caret is elsewhere.
				let head = sel.head;
				let on_row = (focused || self.layout != Layout::Inline)
					&& head >= row_start
					&& (head < row_end || (head == row_end && at_end));
				if on_row && let Some(col) = Self::col_in_row(row, line_start, head, tab) {
					let col = if k == primary {
						col + self.preedit_caret(row)
					} else {
						col
					};
					let caret = Caret { row: vis_row, col };
					if k == primary {
						carets.insert(0, caret);
					} else {
						carets.push(caret);
					}
					if !current.contains(&row.line) {
						current.push(row.line);
					}
					if focused && !any_selected {
						lines.push(vis_row);
					}
				}
			}
			if let Some(r) = &self.input.link
				&& r.start < row_end
				&& r.end > row_start
			{
				let a =
					Self::col_in_row(row, line_start, r.start.max(row_start), tab).unwrap_or(row.x0);
				let b = Self::col_in_row(row, line_start, r.end.min(row_end), tab).unwrap_or(a);
				if a < b {
					link.push((vis_row, a, b));
				}
			}
			if let Some(at) = drop_at
				&& at >= row_start
				&& (at < row_end || (at == row_end && at_end))
				&& let Some(col) = Self::col_in_row(row, line_start, at, tab)
			{
				*drop = Some(Caret { row: vis_row, col });
			}
			// Continuation rows of a current line are current too.
			if focused && !any_selected && current.contains(&row.line) && !lines.contains(&vis_row) {
				lines.push(vis_row);
			}
			for d in &self.diags.list {
				// An empty range marks one character (or the line end).
				let end = d.range.end.max(d.range.start + 1);
				if end <= row_start || d.range.start > row_end || (d.range.start == row_end && !at_end)
				{
					continue;
				}
				let a = Self::col_in_row(row, line_start, d.range.start.max(row_start), tab)
					.unwrap_or(row.x0);
				let b = Self::col_in_row(row, line_start, end.min(row_end), tab).unwrap_or(a);
				row.diags.push((a, b.max(a + 1), d.severity.code()));
			}
			// A mark's display columns on the row, when it shows there.
			let cols = |row: &Row, m: &Range<usize>| {
				if m.end < row_start || m.start > row_end {
					return None;
				}
				let a =
					Self::col_in_row(row, line_start, m.start.max(row_start), tab).unwrap_or(row.x0);
				let b = Self::col_in_row(row, line_start, m.end.min(row_end), tab).unwrap_or(a);
				(a < b).then_some((a, b))
			};
			let found = &self.atoms.found;
			let from = found.partition_point(|f| f.range.end <= row_start);
			for f in found[from..].iter().take_while(|f| f.range.start < row_end) {
				if let Some((a, b)) = cols(row, &f.range) {
					let kind = self.atoms.list[f.atom].kind.code();
					row.atoms.push((a, b, kind));
				}
			}
			for m in visible {
				if let Some((a, b)) = cols(row, m) {
					row.marks.push((a, b, current_hit.as_ref() == Some(m)));
				}
			}
			for m in occur {
				if *m != own
					&& let Some(span) = cols(row, m)
				{
					row.occur.push(span);
				}
			}
		}
		// The bracket pair at or around a lone caret.
		if self.sels.len() == 1
			&& !any_selected
			&& doc.meta.tier().brackets()
			&& let Some((a, b)) = self.caret_pair(doc, self.sels.primary().head)
		{
			for at in [a, b] {
				let line = text.byte_to_line(at);
				let line_start = text.line_to_byte(line);
				for (i, row) in rows.iter().enumerate() {
					if row.line == line
						&& let Some(col) = Self::col_in_row(row, line_start, at, tab)
						&& at < line_start + row.byte0 + row.text.len()
					{
						brackets.push((first + i as u64, col, 1));
						break;
					}
				}
			}
		}
		frame.focused = focused;
	}

	/// Display columns of the composition before its caret (the IME's own
	/// caret sits inside the composition).
	fn preedit_caret(&self, row: &Row) -> u32 {
		let (Some((pre, cursor)), Some(_)) = (&self.input.preedit, row.preedit) else {
			return 0;
		};
		let upto = cursor.map_or(pre.len(), |(s, _)| s.min(pre.len()));
		let mut col = 0;
		let tab = self.text.map.tab();
		for (_, cluster) in Clusters::from(&pre[..upto], 0) {
			col += advance(cluster, col, tab);
		}
		col
	}
}
