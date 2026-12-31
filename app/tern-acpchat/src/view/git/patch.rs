//! A file's diff as the text a `diff` node takes.
//!
//! [`DiffDoc`] pairs removed with added lines and may show a change that is
//! only formatting as context, so the text is written from its rows rather
//! than taken from git.

use std::fmt::Write as _;

use stencil_git::{
	model::{DiffDoc, DiffRow, LineSel, RowKind},
	repo::hunk_rows,
};

/// A diff's text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
	/// Unified hunks.
	pub text:    String,
	/// Its runs of removed and added lines, which a `diff` node jumps to by
	/// number.
	pub changes: usize,
}

/// A hunk's lines while they are written.
#[derive(Default)]
struct Body {
	text:    String,
	/// The added lines of the change being written: they follow all of its
	/// removed ones, for the renderer to pair.
	added:   String,
	old:     u32,
	new:     u32,
	changes: usize,
	/// A change is being written.
	open:    bool,
}

impl Body {
	/// A line on both sides.
	fn context(&mut self, line: &str) {
		self.flush();
		self.open = false;
		self.old += 1;
		self.new += 1;
		let _ = writeln!(self.text, " {line}");
	}

	/// The added lines after the removed ones.
	fn flush(&mut self) {
		self.text.push_str(&self.added);
		self.added.clear();
	}

	fn rows(&mut self, rows: &[DiffRow]) {
		for row in rows {
			let (old, new) = (row.old.as_ref(), row.new.as_ref());
			match row.kind {
				RowKind::Hunk => {},
				// A removed line that is only formatting is on no side shown.
				RowKind::Context => {
					if let Some(line) = new {
						self.context(line.source());
					}
				},
				RowKind::Changed | RowKind::Added | RowKind::Deleted => {
					self.changes += usize::from(!self.open);
					self.open = true;
					if let Some(line) = old {
						self.old += 1;
						let _ = writeln!(self.text, "-{}", line.source());
					}
					if let Some(line) = new {
						self.new += 1;
						let _ = writeln!(self.added, "+{}", line.source());
					}
				},
			}
		}
	}

	/// Appends the hunk to `patch`, from lines `old` and `new` on, `context`
	/// naming what encloses it.
	fn finish(mut self, patch: &mut Patch, old: u32, new: u32, context: &str) {
		self.flush();
		let _ = writeln!(patch.text, "@@ -{old},{} +{new},{} @@{context}", self.old, self.new);
		patch.text.push_str(&self.text);
		patch.changes += self.changes;
	}
}

/// What a hunk's header says after its ranges, with the space before it.
fn enclosing(header: &str) -> &str {
	header.splitn(3, "@@").nth(2).unwrap_or_default()
}

/// Hunk number `hunk` of `doc`.
pub fn hunk(doc: &DiffDoc, hunk: usize) -> Patch {
	let mut patch = Patch::default();
	if let Some(hunk) = doc.hunks.get(hunk) {
		let mut body = Body::default();
		body.rows(&doc.rows[hunk_rows(doc, hunk.row)]);
		body.finish(&mut patch, hunk.old_start, hunk.new_start, enclosing(&hunk.header));
	}
	patch
}

/// Every hunk of `doc`.
pub fn hunks(doc: &DiffDoc) -> Patch {
	let mut all = Patch::default();
	for at in 0..doc.hunks.len() {
		let one = hunk(doc, at);
		all.text.push_str(&one.text);
		all.changes += one.changes;
	}
	all
}

/// The whole file, `text` its new side, with the changes of `doc` in place.
pub fn whole(doc: &DiffDoc, text: &str) -> Patch {
	let mut lines = text.lines();
	let mut body = Body::default();
	let mut next = 0;
	for hunk in &doc.hunks {
		// An empty range names the line before it.
		let start = if hunk.new_lines == 0 {
			hunk.new_start
		} else {
			hunk.new_start.saturating_sub(1)
		};
		for line in lines.by_ref().take(start.saturating_sub(next) as usize) {
			body.context(line);
		}
		body.rows(&doc.rows[hunk_rows(doc, hunk.row)]);
		next = start.saturating_add(hunk.new_lines);
		// The hunk's own lines came from its rows.
		if hunk.new_lines > 0 {
			lines.nth(hunk.new_lines as usize - 1);
		}
	}
	for line in lines {
		body.context(line);
	}
	let start = |count: u32| u32::from(count > 0);
	let (old, new) = (start(body.old), start(body.new));
	let mut patch = Patch::default();
	body.finish(&mut patch, old, new, "");
	patch
}

/// The changed lines of hunk number `hunk`, for staging it.
pub fn lines(doc: &DiffDoc, hunk: usize) -> Vec<LineSel> {
	let Some(hunk) = doc.hunks.get(hunk) else {
		return Vec::new();
	};
	doc.rows[hunk_rows(doc, hunk.row)]
		.iter()
		.filter(|row| matches!(row.kind, RowKind::Changed | RowKind::Added | RowKind::Deleted))
		.map(|row| LineSel {
			old: row.old.as_ref().map(|line| line.no),
			new: row.new.as_ref().map(|line| line.no),
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use stencil_git::{
		diff,
		model::{DiffRequest, Scope, Whitespace},
	};

	use super::*;

	/// The diff git writes as `patch`.
	fn doc(patch: &str) -> DiffDoc {
		let file = diff::parse(patch.as_bytes());
		let (rows, hunks) = diff::align(&file.hunks, stencil_git::Encoding::Utf8);
		DiffDoc {
			request: DiffRequest {
				path:       "a.rs".to_owned(),
				old_path:   None,
				scope:      Scope::Unstaged,
				whitespace: Whitespace::Exact,
			},
			old_label: String::new(),
			new_label: String::new(),
			rows,
			hunks,
			binary: false,
			adds: 0,
			dels: 0,
			patchable: true,
			assets: None,
		}
	}

	const PATCH: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -2,4 +2,5 @@ fn \
	                     main() {\n two\n-three\n-four\n+THREE\n+FOUR\n+more\n five\n@@ -9,2 +10 \
	                     @@\n nine\n-ten\n";

	#[test]
	fn hunks_keep_their_ranges_and_put_added_lines_after_removed_ones() {
		let doc = doc(PATCH);
		let patch = hunks(&doc);
		let expected = "@@ -2,4 +2,5 @@ fn main() {\n two\n-three\n-four\n+THREE\n+FOUR\n+more\n \
		                five\n@@ -9,2 +10,1 @@\n nine\n-ten\n";
		assert_eq!(patch.text, expected);
		assert_eq!(patch.changes, 2);
		assert_eq!(hunk(&doc, 1).changes, 1);
		assert_eq!(lines(&doc, 1), [LineSel { old: Some(10), new: None }]);
	}

	#[test]
	fn the_whole_file_has_every_line_once_with_the_changes_in_place() {
		let text = "one\ntwo\nTHREE\nFOUR\nmore\nfive\nsix\nseven\neight\nnine\neleven\n";
		let patch = whole(&doc(PATCH), text);
		let expected = "@@ -1,11 +1,11 @@\n one\n two\n-three\n-four\n+THREE\n+FOUR\n+more\n five\n \
		                six\n seven\n eight\n nine\n-ten\n eleven\n";
		assert_eq!(patch.text, expected);
		assert_eq!(patch.changes, 2);
	}

	#[test]
	fn a_file_that_lost_every_line_has_an_empty_new_side() {
		let doc = doc("--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +0,0 @@\n-one\n-two\n");
		assert_eq!(whole(&doc, "").text, "@@ -1,2 +0,0 @@\n-one\n-two\n");
	}
}
