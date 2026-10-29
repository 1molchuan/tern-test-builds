//! One file's diff, aligned for side-by-side display, and whole files at a
//! revision for the file view.
//!
//! Diffs come from `git diff` with every output-affecting user setting pinned
//! (no color, external drivers or textconv, `a/`/`b/` prefixes, three lines
//! of context), so the same bytes also feed line staging in
//! [`crate::lines`]. Untracked files diff against `/dev/null` through
//! `git diff --no-index`.

use std::borrow::Cow;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(crate) use exec::{EMPTY_TREE, first_parent, git_diff, unstaged_patch};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use exec::{bases, diff, file, whole};

use crate::{
	Encoding,
	model::{DiffRow, Hunk, Line, RowKind},
};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod exec;
#[cfg(test)]
pub(crate) use exec::tests;

/// Tab stops of expanded text, in columns.
const TAB_WIDTH: usize = 4;

/// How a parsed diff line relates the two sides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
	/// On both sides (` `).
	Context,
	/// Old side only (`-`).
	Removed,
	/// New side only (`+`).
	Added,
}

/// One body line of a parsed hunk, as raw bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatchLine<'a> {
	/// Which side(s) it is on.
	pub kind:   LineKind,
	/// Old-side line number (context and removed lines).
	pub old:    Option<u32>,
	/// New-side line number (context and added lines).
	pub new:    Option<u32>,
	/// Content without the prefix character and the newline.
	pub text:   &'a [u8],
	/// Followed by `\ No newline at end of file`.
	pub no_eol: bool,
}

/// One `@@` hunk of a parsed diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchHunk<'a> {
	/// The whole `@@ -a,b +c,d @@ context` line.
	pub header:    &'a [u8],
	/// First old line (the line before the hunk when `old_lines` is 0).
	pub old_start: u32,
	/// Old line count.
	pub old_lines: u32,
	/// First new line (the line before the hunk when `new_lines` is 0).
	pub new_start: u32,
	/// New line count.
	pub new_lines: u32,
	/// Body lines.
	pub lines:     Vec<PatchLine<'a>>,
}

impl PatchHunk<'_> {
	/// The bytes after the header's closing `@@` (the function context,
	/// with its leading space).
	pub fn context(&self) -> &[u8] {
		let inner = &self.header[2.min(self.header.len())..];
		find(inner, b"@@").map_or_default(|at| &inner[at + 2..])
	}
}

/// One file's section of `git diff` output, parsed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch<'a> {
	/// Lines before the first hunk (`diff --git`, modes, `index`, `---`,
	/// `+++`).
	pub header: Vec<&'a [u8]>,
	/// Git reported binary content (no hunks).
	pub binary: bool,
	/// Hunks in order.
	pub hunks:  Vec<PatchHunk<'a>>,
}

impl Patch<'_> {
	/// Whether the header creates the file (`new file mode`).
	pub fn creates(&self) -> bool {
		self
			.header
			.iter()
			.any(|line| line.starts_with(b"new file mode"))
	}

	/// Whether the header deletes the file (`deleted file mode`).
	pub fn deletes(&self) -> bool {
		self
			.header
			.iter()
			.any(|line| line.starts_with(b"deleted file mode"))
	}

	/// `(added, removed)` line counts.
	pub fn counts(&self) -> (u32, u32) {
		let mut counts = (0, 0);
		for line in self.hunks.iter().flat_map(|hunk| &hunk.lines) {
			match line.kind {
				LineKind::Added => counts.0 += 1,
				LineKind::Removed => counts.1 += 1,
				LineKind::Context => {},
			}
		}
		counts
	}
}

/// A stretch of a hunk body: one context line, or a maximal run of changes
/// whose i-th removal pairs with its i-th addition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
	/// Index of a context line.
	Context(usize),
	/// Indices of a run's removed and added lines, each in order.
	Change {
		/// Removed lines.
		removed: Vec<usize>,
		/// Added lines.
		added:   Vec<usize>,
	},
}

/// A hunk being filled by [`parse`], with the lines it still expects.
struct Open<'a> {
	/// The hunk so far.
	hunk:     PatchHunk<'a>,
	/// Old-side lines still expected.
	old_left: u32,
	/// New-side lines still expected.
	new_left: u32,
	/// Next old line number.
	old_no:   u32,
	/// Next new line number.
	new_no:   u32,
}

impl<'a> Open<'a> {
	/// Starts a hunk at its header.
	const fn new(
		header: &'a [u8],
		(old_start, old_lines, new_start, new_lines): (u32, u32, u32, u32),
	) -> Self {
		Self {
			hunk:     PatchHunk {
				header,
				old_start,
				old_lines,
				new_start,
				new_lines,
				lines: Vec::new(),
			},
			old_left: old_lines,
			new_left: new_lines,
			old_no:   old_start,
			new_no:   new_start,
		}
	}

	/// Whether the header's counts still expect body lines.
	const fn expects(&self) -> bool {
		self.old_left > 0 || self.new_left > 0
	}

	/// Adds a body line; `false` when `line` is not one the hunk expects.
	fn push(&mut self, line: &'a [u8]) -> bool {
		let (kind, text) = match line.first() {
			None => (LineKind::Context, line),
			Some(b' ') => (LineKind::Context, &line[1..]),
			Some(b'-') => (LineKind::Removed, &line[1..]),
			Some(b'+') => (LineKind::Added, &line[1..]),
			Some(_) => return false,
		};
		let (old, new) = match kind {
			LineKind::Context if self.old_left > 0 && self.new_left > 0 => (true, true),
			LineKind::Removed if self.old_left > 0 => (true, false),
			LineKind::Added if self.new_left > 0 => (false, true),
			_ => return false,
		};
		let old = old.then(|| {
			self.old_left -= 1;
			self.old_no += 1;
			self.old_no - 1
		});
		let new = new.then(|| {
			self.new_left -= 1;
			self.new_no += 1;
			self.new_no - 1
		});
		self
			.hunk
			.lines
			.push(PatchLine { kind, old, new, text, no_eol: false });
		true
	}
}

/// Parses one file's section of unified diff output (see [`sections`]).
/// Hunk bodies are read by their header counts, so an empty line inside a
/// hunk is an empty context line; malformed hunks end early.
pub fn parse(section: &[u8]) -> Patch<'_> {
	let mut patch = Patch::default();
	let mut open: Option<Open<'_>> = None;
	for line in section.split(|&byte| byte == b'\n') {
		if line.starts_with(b"\\") {
			if let Some(last) = open.as_mut().and_then(|open| open.hunk.lines.last_mut()) {
				last.no_eol = true;
			}
			continue;
		}
		if let Some(hunk) = open.as_mut()
			&& hunk.expects()
			&& hunk.push(line)
		{
			continue;
		}
		if line.starts_with(b"@@") {
			if let Some(range) = hunk_range(line) {
				patch.hunks.extend(open.take().map(|open| open.hunk));
				open = Some(Open::new(line, range));
			}
		} else if open.is_none() && patch.hunks.is_empty() && !line.is_empty() {
			patch.binary |= line.starts_with(b"Binary files ") || line == b"GIT binary patch";
			patch.header.push(line);
		}
	}
	patch.hunks.extend(open.map(|open| open.hunk));
	patch
}

/// Splits `git diff` output into per-file sections at `diff ` lines.
pub fn sections(out: &[u8]) -> Vec<&[u8]> {
	let mut starts = Vec::new();
	let mut at = 0;
	for line in out.split_inclusive(|&byte| byte == b'\n') {
		if line.starts_with(b"diff ") {
			starts.push(at);
		}
		at += line.len();
	}
	if starts.first() != Some(&0) {
		starts.insert(0, 0);
	}
	let mut sections: Vec<&[u8]> = starts
		.iter()
		.zip(starts.iter().skip(1).chain([&out.len()]))
		.map(|(&start, &end)| &out[start..end])
		.collect();
	sections.retain(|section| !section.is_empty());
	sections
}

/// The section of `path` among `sections` (the one whose `diff --git`
/// line ends in `b/<path>`), else the last one; empty when there is none.
pub fn pick<'a>(sections: &[&'a [u8]], path: &str) -> &'a [u8] {
	let plain = format!("b/{path}");
	let quoted = format!("b/{path}\"");
	let first_line = |section: &[u8]| {
		section
			.split(|&byte| byte == b'\n')
			.next()
			.unwrap_or_default()
			.to_vec()
	};
	sections
		.iter()
		.find(|section| {
			let line = first_line(section);
			line.ends_with(plain.as_bytes()) || line.ends_with(quoted.as_bytes())
		})
		.or_else(|| sections.last())
		.copied()
		.unwrap_or_default()
}

/// The ranges of an `@@ -a[,b] +c[,d] @@` line (a missing count is 1).
fn hunk_range(line: &[u8]) -> Option<(u32, u32, u32, u32)> {
	let inner = line.strip_prefix(b"@@ ")?;
	let spec = std::str::from_utf8(&inner[..find(inner, b" @@")?]).ok()?;
	let (old, new) = spec.split_once(' ')?;
	let range = |text: &str| -> Option<(u32, u32)> {
		match text.split_once(',') {
			Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
			None => Some((text.parse().ok()?, 1)),
		}
	};
	let (old_start, old_lines) = range(old.strip_prefix('-')?)?;
	let (new_start, new_lines) = range(new.strip_prefix('+')?)?;
	Some((old_start, old_lines, new_start, new_lines))
}

/// The first index of `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
	haystack
		.windows(needle.len())
		.position(|window| window == needle)
}

/// Groups a hunk body into context lines and change runs.
pub fn blocks(lines: &[PatchLine<'_>]) -> Vec<Block> {
	let mut blocks = Vec::new();
	for (index, line) in lines.iter().enumerate() {
		match (line.kind, blocks.last_mut()) {
			(LineKind::Context, _) => blocks.push(Block::Context(index)),
			(LineKind::Removed, Some(Block::Change { removed, .. })) => removed.push(index),
			(LineKind::Added, Some(Block::Change { added, .. })) => added.push(index),
			(LineKind::Removed, _) => {
				blocks.push(Block::Change { removed: vec![index], added: Vec::new() });
			},
			(LineKind::Added, _) => {
				blocks.push(Block::Change { removed: Vec::new(), added: vec![index] });
			},
		}
	}
	blocks
}

/// Aligned rows and the hunk index of parsed `hunks`.
///
/// Each hunk gets a `Hunk` row, then context rows and each change run as
/// `Changed` pairs followed by the leftover `Deleted` or `Added` rows. Text
/// is decoded with `encoding`, stripped of a trailing CR and tab-expanded;
/// `Changed` rows carry intraline marks.
pub fn align(hunks: &[PatchHunk<'_>], encoding: Encoding) -> (Vec<DiffRow>, Vec<Hunk>) {
	let mut rows = Vec::new();
	let mut index = Vec::with_capacity(hunks.len());
	for hunk in hunks {
		index.push(Hunk {
			row:       rows.len(),
			header:    encoding.decode(hunk.header),
			old_start: hunk.old_start,
			old_lines: hunk.old_lines,
			new_start: hunk.new_start,
			new_lines: hunk.new_lines,
		});
		rows.push(DiffRow { kind: RowKind::Hunk, old: None, new: None });
		for block in blocks(&hunk.lines) {
			match block {
				Block::Context(at) => {
					let line = &hunk.lines[at];
					let text = display(line.text, encoding);
					rows.push(DiffRow {
						kind: RowKind::Context,
						old:  line
							.old
							.map(|no| Line { no, text: text.clone(), mark: None }),
						new:  line.new.map(|no| Line { no, text, mark: None }),
					});
				},
				Block::Change { removed, added } => {
					for pair in 0..removed.len().max(added.len()) {
						let old = removed.get(pair).map(|&at| &hunk.lines[at]);
						let new = added.get(pair).map(|&at| &hunk.lines[at]);
						rows.push(change_row(old, new, encoding));
					}
				},
			}
		}
	}
	(rows, index)
}

/// The row of one removed/added pair (either may be missing).
fn change_row(
	old: Option<&PatchLine<'_>>,
	new: Option<&PatchLine<'_>>,
	encoding: Encoding,
) -> DiffRow {
	let old_text = old.map(|line| display(line.text, encoding));
	let new_text = new.map(|line| display(line.text, encoding));
	let (old_mark, new_mark) = match (&old_text, &new_text) {
		(Some(old), Some(new)) => intraline(old, new),
		_ => (None, None),
	};
	let kind = match (old, new) {
		(Some(_), Some(_)) => RowKind::Changed,
		(Some(_), None) => RowKind::Deleted,
		_ => RowKind::Added,
	};
	DiffRow {
		kind,
		old: old
			.and_then(|line| line.old)
			.zip(old_text)
			.map(|(no, text)| Line { no, text, mark: old_mark }),
		new: new
			.and_then(|line| line.new)
			.zip(new_text)
			.map(|(no, text)| Line { no, text, mark: new_mark }),
	}
}

/// Diff-line bytes as display text: one trailing CR dropped, decoded,
/// tabs expanded.
pub(crate) fn display(bytes: &[u8], encoding: Encoding) -> String {
	let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
	expand_tabs(&encoding.decode(bytes)).into_owned()
}

/// The intraline marks of a paired line: old and new changed byte ranges.
pub type Marks = (Option<(usize, usize)>, Option<(usize, usize)>);

/// The differing middles of two paired lines after their common prefix and
/// suffix.
///
/// Ranges are bytes on char boundaries. A side whose middle is empty gets
/// `None`; so do both when the lines are equal or either is empty (the
/// whole line changed, nothing to single out).
pub fn intraline(old: &str, new: &str) -> Marks {
	if old.is_empty() || new.is_empty() || old == new {
		return (None, None);
	}
	let prefix: usize = old
		.chars()
		.zip(new.chars())
		.take_while(|(left, right)| left == right)
		.map(|(ch, _)| ch.len_utf8())
		.sum();
	let suffix: usize = old[prefix..]
		.chars()
		.rev()
		.zip(new[prefix..].chars().rev())
		.take_while(|(left, right)| left == right)
		.map(|(ch, _)| ch.len_utf8())
		.sum();
	let mark = |text: &str| {
		let end = text.len() - suffix;
		(end > prefix).then_some((prefix, end))
	};
	(mark(old), mark(new))
}

/// `text` with each tab replaced by spaces up to the next 4-column stop
/// (columns count chars); borrowed when there is no tab.
pub fn expand_tabs(text: &str) -> Cow<'_, str> {
	if !text.contains('\t') {
		return Cow::Borrowed(text);
	}
	let mut out = String::with_capacity(text.len() + TAB_WIDTH * 2);
	let mut column = 0;
	for ch in text.chars() {
		if ch == '\t' {
			let pad = TAB_WIDTH - column % TAB_WIDTH;
			out.extend(std::iter::repeat_n(' ', pad));
			column += pad;
		} else {
			out.push(ch);
			column += 1;
		}
	}
	Cow::Owned(out)
}

/// Decodes a file's `bytes` for the code view.
///
/// UTF-8 (a byte order mark names UTF-16; invalid UTF-8 falls back to
/// Windows-1252), or Latin-1 as Windows-1252 when that is the repository's
/// encoding. Returns the text, how it is stored and whether bytes were
/// replaced.
pub fn decode(
	bytes: &[u8],
	encoding: Encoding,
) -> (stencil_textbuf::Rope, stencil_textbuf::encoding::Meta, bool) {
	use stencil_textbuf::encoding;
	let decoded = match encoding {
		Encoding::Utf8 => encoding::decode(bytes),
		Encoding::Latin1 => encoding::decode_as(bytes, encoding::WINDOWS_1252),
	};
	(decoded.rope, decoded.meta, decoded.lossy)
}
