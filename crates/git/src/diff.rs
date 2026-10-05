//! One file's diff, aligned for side-by-side display, and whole files at a
//! revision for the file view.
//!
//! Diffs come from `git diff` with every output-affecting user setting pinned
//! (no color, external drivers or textconv, `a/`/`b/` prefixes, three lines
//! of context), so the same bytes also feed line staging in
//! [`crate::lines`]. Untracked files diff against `/dev/null` through
//! `git diff --no-index`.

use std::{borrow::Cow, fs, process::Command};

use crate::{
	Encoding, GitError, Repo, asset, formatting,
	model::{
		DiffDoc, DiffRequest, DiffRow, FileBases, FileDoc, Hunk, Line, Rev, RowKind, Scope,
		Whitespace, short,
	},
};

/// The empty tree: the base of a root commit.
pub(crate) const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Tab stops of expanded text, in columns.
const TAB_WIDTH: usize = 4;

/// How many leading bytes [`file`] scans for a NUL to call content binary.
const BINARY_PROBE: usize = 8000;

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
		find(inner, b"@@").map_or(&[], |at| &inner[at + 2..])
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

/// `git diff` with the output-affecting settings pinned, plus `extra`
/// (revisions, `--cached`, rename flags), limited to the literal `paths`.
pub(crate) fn git_diff(repo: &Repo, extra: &[&str], paths: &[&str]) -> Result<Vec<u8>, GitError> {
	let mut args = vec![
		"--literal-pathspecs",
		"diff",
		"--no-color",
		"--no-ext-diff",
		"--no-textconv",
		"--src-prefix=a/",
		"--dst-prefix=b/",
		"-U3",
	];
	args.extend_from_slice(extra);
	args.push("--");
	args.extend_from_slice(paths);
	repo.git_bytes(&args, None)
}

/// The index-to-worktree diff of `path` (also limited to `paths`, which
/// include it), or its `/dev/null` diff when it is untracked.
pub(crate) fn unstaged_patch(
	repo: &Repo,
	path: &str,
	extra: &[&str],
	paths: &[&str],
) -> Result<Vec<u8>, GitError> {
	let out = git_diff(repo, extra, paths)?;
	if !out.is_empty() || !untracked(repo, path)? {
		return Ok(out);
	}
	let args = [
		"diff",
		"--no-index",
		"--no-color",
		"--no-ext-diff",
		"--no-textconv",
		"--src-prefix=a/",
		"--dst-prefix=b/",
		"-U3",
		"--",
		"/dev/null",
		path,
	];
	no_index(repo.command(&args)?, &repo.config.program, &args)
}

/// Runs a `git diff --no-index`, which exits 1 when the files differ.
fn no_index(mut command: Command, program: &str, args: &[&str]) -> Result<Vec<u8>, GitError> {
	let _span = tracing::debug_span!("git", cmd = "diff --no-index").entered();
	let started = std::time::Instant::now();
	let output = command.output().map_err(|source| {
		tracing::warn!(program, error = %source, "cannot start git");
		GitError::Spawn { program: program.to_owned(), source }
	})?;
	crate::log_exit(args, output.status.code(), output.stdout.len(), started);
	match output.status.code() {
		Some(0 | 1) => Ok(output.stdout),
		code => Err(GitError::Failed {
			args: args.join(" "),
			code,
			message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
		}),
	}
}

/// Whether `path` exists in the worktree but not in the index.
fn untracked(repo: &Repo, path: &str) -> Result<bool, GitError> {
	if fs::symlink_metadata(repo.abs(path)).is_err() {
		return Ok(false);
	}
	Ok(repo
		.git_bytes(&["--literal-pathspecs", "ls-files", "-z", "--", path], None)?
		.is_empty())
}

/// The first parent of commit `id`, `None` for a root.
pub(crate) fn first_parent(repo: &Repo, id: &str) -> Result<Option<String>, GitError> {
	let out = repo.git(&["rev-list", "--parents", "-n", "1", id, "--"])?;
	Ok(out.split_whitespace().nth(1).map(str::to_owned))
}

/// The base tree-ish and old-side label for a diff whose oldest commit is
/// `oldest` (its first parent, else the empty tree).
fn base(
	repo: &Repo,
	oldest: &str,
	label: impl FnOnce(&str) -> String,
) -> Result<(String, String), GitError> {
	Ok(match first_parent(repo, oldest)? {
		Some(parent) => {
			let label = label(&parent);
			(parent, label)
		},
		None => (EMPTY_TREE.to_owned(), String::from("empty")),
	})
}

/// One file's diff for `req`: rename-aware (`-M` with both paths), aligned
/// into rows with a hunk index, decoded with `repo.config.encoding`, with
/// `req.whitespace` applied.
///
/// Files over [`asset::MAX_FILE_BYTES`] are not diffed (placeholders in
/// `assets`); binary diffs, image paths and LFS pointer changes get their
/// sides classified into `assets` (previews, resolved LFS objects).
pub fn diff(repo: &Repo, req: &DiffRequest) -> Result<DiffDoc, GitError> {
	let _span = tracing::debug_span!("diff_doc", path = %req.path).entered();
	if let Some(assets) = asset::sizes_exceed(repo, req)? {
		let (old_label, new_label) = match &req.scope {
			Scope::Staged => (String::from("HEAD"), String::from("index")),
			Scope::Unstaged => (String::from("index"), String::from("worktree")),
			Scope::Commit(id) => (String::from("parent"), short(id).to_owned()),
			Scope::Range { newest, .. } => (String::from("base"), short(newest).to_owned()),
		};
		return Ok(DiffDoc {
			request: req.clone(),
			old_label,
			new_label,
			rows: Vec::new(),
			hunks: Vec::new(),
			binary: true,
			adds: 0,
			dels: 0,
			patchable: false,
			assets: Some(Box::new(assets)),
		});
	}
	let mut paths = vec![req.path.as_str()];
	paths.extend(req.old_path.as_deref().filter(|old| *old != req.path));
	let ws = req.whitespace.diff_args();
	let with = |first: &[&'static str]| -> Vec<&'static str> { [first, ws].concat() };
	let (out, old_label, new_label) = match &req.scope {
		Scope::Commit(id) => {
			let (base, old_label) = base(repo, id, |parent| short(parent).to_owned())?;
			let mut args: Vec<&str> = with(&["-M"]);
			args.extend([base.as_str(), id.as_str()]);
			(git_diff(repo, &args, &paths)?, old_label, short(id).to_owned())
		},
		Scope::Range { oldest, newest } => {
			let (base, old_label) = base(repo, oldest, |_| format!("{}^", short(oldest)))?;
			let mut args: Vec<&str> = with(&["-M"]);
			args.extend([base.as_str(), newest.as_str()]);
			(git_diff(repo, &args, &paths)?, old_label, short(newest).to_owned())
		},
		Scope::Staged => (
			git_diff(repo, &with(&["-M", "--cached"]), &paths)?,
			String::from("HEAD"),
			String::from("index"),
		),
		Scope::Unstaged => (
			unstaged_patch(repo, &req.path, &with(&["-M"]), &paths)?,
			String::from("index"),
			String::from("worktree"),
		),
	};
	let sections = sections(&out);
	let patch = parse(pick(&sections, &req.path));
	let (rows, hunks) = if patch.binary {
		(Vec::new(), Vec::new())
	} else {
		align(&patch.hunks, repo.config.encoding)
	};
	let (adds, dels) = patch.counts();
	let lfs_pointer = rows.iter().any(|r| {
		r.kind != RowKind::Context
			&& [&r.old, &r.new].into_iter().flatten().any(|l| {
				l.no == 1
					&& l
						.text
						.starts_with("version https://git-lfs.github.com/spec/")
			})
	});
	let assets = if patch.binary || lfs_pointer || asset::path_is_image(&req.path) {
		asset::load(repo, req)?.map(Box::new)
	} else {
		None
	};
	let mut doc = DiffDoc {
		request: req.clone(),
		old_label,
		new_label,
		rows,
		hunks,
		binary: patch.binary,
		adds,
		dels,
		patchable: req.whitespace.patchable() && matches!(req.scope, Scope::Staged | Scope::Unstaged),
		assets,
	};
	if req.whitespace == Whitespace::IgnoreFormatting {
		formatting::demote(&mut doc);
	}
	Ok(doc)
}

/// The whole of `path` at `rev`, without bases ([`whole`] adds them).
///
/// Decoded with `repo.config.encoding` ([`decode`]), or `binary` (a NUL in
/// the first 8000 bytes) with no text. A worktree symlink reads as its
/// target, like git stores it.
pub fn file(repo: &Repo, path: &str, rev: &Rev) -> Result<FileDoc, GitError> {
	let bytes = match rev {
		Rev::Worktree => worktree_bytes(repo, path)?,
		Rev::Index => repo.git_bytes(&["cat-file", "blob", &format!(":0:{path}")], None)?,
		Rev::Commit(id) => repo.git_bytes(&["cat-file", "blob", &format!("{id}:{path}")], None)?,
	};
	let binary = is_binary(&bytes);
	let size = bytes.len() as u64;
	let (text, stored, lossy) = if binary {
		(stencil_textbuf::Rope::new(), stencil_textbuf::encoding::Meta::default(), false)
	} else {
		decode(&bytes, repo.config.encoding)
	};
	Ok(FileDoc {
		path: path.to_owned(),
		rev: rev.clone(),
		text,
		stored,
		lossy,
		size,
		binary,
		bases: FileBases::default(),
	})
}

/// The whole file `req` names at its scope's new side ([`file`]) with the
/// versions its changes show against ([`bases`]).
pub fn whole(repo: &Repo, req: &DiffRequest) -> Result<FileDoc, GitError> {
	let rev = match &req.scope {
		Scope::Unstaged => Rev::Worktree,
		Scope::Staged => Rev::Index,
		Scope::Commit(id) => Rev::Commit(id.clone()),
		Scope::Range { newest, .. } => Rev::Commit(newest.clone()),
	};
	let mut doc = file(repo, &req.path, &rev)?;
	if !doc.binary {
		doc.bases = bases(repo, req)?;
	}
	Ok(doc)
}

/// The versions the whole file of `req` shows its changes against.
///
/// See [`FileBases`]: the index and `HEAD` for the worktree, else the old
/// side of the scope's diff (`HEAD`, or the first parent of the commit or
/// the range's oldest commit) at the old path of a rename.
pub fn bases(repo: &Repo, req: &DiffRequest) -> Result<FileBases, GitError> {
	let old = req.old_path.as_deref().unwrap_or(&req.path);
	let blob = |spec: String| -> Option<stencil_textbuf::Rope> {
		let bytes = repo.git_bytes(&["cat-file", "blob", &spec], None).ok()?;
		Some(decode(&bytes, repo.config.encoding).0)
	};
	// A side the path is missing from shows every line as added.
	let old_side = |tree: Option<String>| {
		let text = tree
			.and_then(|tree| blob(format!("{tree}:{old}")))
			.unwrap_or_default();
		FileBases { index: Some(text.snapshot()), head: Some(text) }
	};
	Ok(match &req.scope {
		Scope::Unstaged => FileBases {
			// Untracked: every line is an unstaged addition.
			index: Some(blob(format!(":0:{}", req.path)).unwrap_or_default()),
			head:  blob(format!("HEAD:{}", req.path)),
		},
		Scope::Staged => old_side(Some(String::from("HEAD"))),
		Scope::Commit(id) => old_side(first_parent(repo, id)?),
		Scope::Range { oldest, .. } => old_side(first_parent(repo, oldest)?),
	})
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

/// The worktree content of `path` (a symlink's target path).
pub(crate) fn worktree_bytes(repo: &Repo, path: &str) -> Result<Vec<u8>, GitError> {
	let abs = repo.abs(path);
	if fs::symlink_metadata(&abs)?.file_type().is_symlink() {
		return Ok(fs::read_link(&abs)?.into_os_string().into_encoded_bytes());
	}
	Ok(fs::read(abs)?)
}

/// Whether `bytes` has a NUL within the probe window.
pub(crate) fn is_binary(bytes: &[u8]) -> bool {
	bytes[..bytes.len().min(BINARY_PROBE)].contains(&0)
}

#[cfg(test)]
pub(crate) mod tests {
	use std::{
		path::PathBuf,
		process::Command,
		sync::atomic::{AtomicUsize, Ordering},
	};

	use stencil_textbuf::Rope;

	use super::*;
	use crate::GitConfig;

	/// A throwaway repository under the temp dir, removed on drop.
	pub struct TempRepo {
		/// The worktree root.
		pub dir: PathBuf,
	}

	impl TempRepo {
		/// `git init -b main` with a fixed identity and no signing.
		pub fn new() -> Self {
			static NEXT: AtomicUsize = AtomicUsize::new(0);
			let dir = std::env::temp_dir().join(format!(
				"git-git-diff-{}-{}",
				std::process::id(),
				NEXT.fetch_add(1, Ordering::Relaxed)
			));
			let _ = std::fs::remove_dir_all(&dir);
			std::fs::create_dir_all(&dir).unwrap();
			let repo = Self { dir };
			repo.git(&["init", "-q", "-b", "main"]);
			repo.git(&["config", "user.name", "Test"]);
			repo.git(&["config", "user.email", "test@example.com"]);
			repo.git(&["config", "commit.gpgsign", "false"]);
			repo.git(&["config", "core.autocrlf", "false"]);
			repo
		}

		/// Runs git in the repo, panicking on failure; returns stdout.
		pub fn git(&self, args: &[&str]) -> String {
			let out = Command::new("git")
				.arg("-C")
				.arg(&self.dir)
				.args(args)
				.output()
				.unwrap();
			assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
			String::from_utf8(out.stdout).unwrap()
		}

		/// Writes `content` to `path`, creating parent directories.
		pub fn write(&self, path: &str, content: impl AsRef<[u8]>) {
			let path = self.dir.join(path);
			std::fs::create_dir_all(path.parent().unwrap()).unwrap();
			std::fs::write(path, content).unwrap();
		}

		/// Reads `path` from the worktree.
		pub fn read(&self, path: &str) -> String {
			std::fs::read_to_string(self.dir.join(path)).unwrap()
		}

		/// The index content of `path`.
		pub fn index(&self, path: &str) -> String {
			self.git(&["show", &format!(":{path}")])
		}

		/// Stages everything and commits; returns the new HEAD id.
		pub fn commit(&self, message: &str) -> String {
			self.git(&["add", "-A"]);
			self.git(&["commit", "-q", "-m", message]);
			self.git(&["rev-parse", "HEAD"]).trim().to_owned()
		}

		/// A `Repo` handle with default settings.
		pub fn repo(&self) -> Repo {
			Repo { root: self.dir.clone(), config: GitConfig::default() }
		}
	}

	impl Drop for TempRepo {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.dir);
		}
	}

	/// A request for `path` in `scope`.
	fn request(path: &str, scope: Scope) -> DiffRequest {
		DiffRequest { path: path.to_owned(), old_path: None, scope, whitespace: Default::default() }
	}

	/// Rows as compact `kind old new` strings for assertions.
	fn render(rows: &[DiffRow]) -> Vec<String> {
		rows
			.iter()
			.map(|row| {
				let side = |line: &Option<Line>| {
					line
						.as_ref()
						.map_or_else(|| String::from("·"), |l| format!("{}:{}", l.no, l.text))
				};
				format!("{:?} {} {}", row.kind, side(&row.old), side(&row.new))
			})
			.collect()
	}

	/// Parses and aligns a literal patch.
	fn aligned(patch: &str) -> (Vec<DiffRow>, Vec<Hunk>) {
		align(&parse(patch.as_bytes()).hunks, Encoding::Utf8)
	}

	#[test]
	fn parse_reads_header_ranges_numbers_and_no_eol() {
		let text = b"diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@ fn x\n a\n-b\n\\ No newline at end of file\n+c\n\\ No newline at end of file\n";
		let patch = parse(text);
		assert_eq!(patch.header.len(), 4);
		assert!(!patch.binary);
		let hunk = &patch.hunks[0];
		assert_eq!((hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines), (1, 2, 1, 2));
		assert_eq!(hunk.context(), b" fn x");
		let lines: Vec<_> = hunk
			.lines
			.iter()
			.map(|l| (l.kind, l.old, l.new, l.text, l.no_eol))
			.collect();
		assert_eq!(lines, vec![
			(LineKind::Context, Some(1), Some(1), &b"a"[..], false),
			(LineKind::Removed, Some(2), None, &b"b"[..], true),
			(LineKind::Added, None, Some(2), &b"c"[..], true),
		]);
	}

	#[test]
	fn parse_defaults_missing_counts_and_keeps_empty_context_lines() {
		let patch = parse(b"@@ -3 +3,2 @@\n\n+x\n@@ -9,0 +11 @@\n+y\n");
		assert_eq!(patch.hunks.len(), 2);
		let first = &patch.hunks[0];
		assert_eq!((first.old_lines, first.new_lines), (1, 2));
		assert_eq!(first.lines[0].kind, LineKind::Context);
		assert_eq!(first.lines[0].text, b"");
		assert_eq!((first.lines[1].new, first.lines[1].text), (Some(4), &b"x"[..]));
		assert_eq!(patch.hunks[1].lines[0].new, Some(11));
	}

	#[test]
	fn parse_flags_binary() {
		let patch = parse(b"diff --git a/i.png b/i.png\nindex 1..2 100644\nBinary files a/i.png and b/i.png differ\n");
		assert!(patch.binary);
		assert!(patch.hunks.is_empty());
	}

	#[test]
	fn sections_split_and_pick_by_new_path() {
		let out = b"diff --git a/old b/old\ndeleted file mode 100644\ndiff --git a/new b/new\nnew file mode 100644\n";
		let parts = sections(out);
		assert_eq!(parts.len(), 2);
		assert!(pick(&parts, "new").starts_with(b"diff --git a/new"));
		assert!(pick(&parts, "zzz").starts_with(b"diff --git a/new"));
		assert!(pick(&[], "x").is_empty());
	}

	#[test]
	fn align_pairs_uneven_change_runs() {
		let (rows, hunks) = aligned("@@ -1,4 +1,3 @@\n ctx\n-a1\n-a2\n-a3\n+b1\n+b2\n");
		assert_eq!(render(&rows), vec![
			"Hunk · ·",
			"Context 1:ctx 1:ctx",
			"Changed 2:a1 2:b1",
			"Changed 3:a2 3:b2",
			"Deleted 4:a3 ·",
		]);
		assert_eq!(hunks[0].row, 0);
		let (rows, _) = aligned("@@ -1,1 +1,3 @@\n-a\n+b\n+c\n+d\n");
		assert_eq!(render(&rows)[1..], ["Changed 1:a 1:b", "Added · 2:c", "Added · 3:d"]);
	}

	#[test]
	fn align_handles_pure_blocks_and_multiple_hunks() {
		let (rows, hunks) = aligned("@@ -0,0 +1,2 @@\n+x\n+y\n@@ -10,2 +12,0 @@\n-p\n-q\n");
		assert_eq!(render(&rows), vec![
			"Hunk · ·",
			"Added · 1:x",
			"Added · 2:y",
			"Hunk · ·",
			"Deleted 10:p ·",
			"Deleted 11:q ·",
		]);
		assert_eq!(hunks.iter().map(|h| h.row).collect::<Vec<_>>(), [0, 3]);
		assert_eq!(hunks[1].header, "@@ -10,2 +12,0 @@");
	}

	#[test]
	fn align_skips_no_eol_marker_and_expands_tabs_before_marking() {
		let (rows, _) = aligned("@@ -1 +1 @@\n-\tfoo\r\n\\ No newline at end of file\n+\tfoO\n");
		assert_eq!(rows.len(), 2);
		let old = rows[1].old.as_ref().unwrap();
		let new = rows[1].new.as_ref().unwrap();
		assert_eq!(old.text, "    foo");
		assert_eq!(old.mark, Some((6, 7)));
		assert_eq!(new.mark, Some((6, 7)));
	}

	#[test]
	fn align_decodes_latin1() {
		let (rows, _) = align(&parse(b"@@ -1 +1 @@\n-caf\xe9\n+cafe\n").hunks, Encoding::Latin1);
		assert_eq!(rows[1].old.as_ref().unwrap().text, "café");
		assert_eq!(rows[1].old.as_ref().unwrap().mark, Some((3, 5)));
	}

	#[test]
	fn intraline_marks_the_middle_on_char_boundaries() {
		assert_eq!(intraline("let x = 1;", "let x = 22;"), (Some((8, 9)), Some((8, 10))));
		assert_eq!(intraline("abc", "abXc"), (None, Some((2, 3))));
		assert_eq!(intraline("héllo wörld", "héllo wèrld"), (Some((8, 10)), Some((8, 10))));
		let (old, new) = intraline("日本語", "日英語");
		assert_eq!((old, new), (Some((3, 6)), Some((3, 6))));
		assert_eq!(intraline("same", "same"), (None, None));
		assert_eq!(intraline("", "x"), (None, None));
		// Repeated chars: prefix and suffix must not overlap.
		assert_eq!(intraline("aa", "aaa"), (None, Some((2, 3))));
	}

	#[test]
	fn expand_tabs_uses_four_column_stops_counting_chars() {
		assert_eq!(expand_tabs("\tx"), "    x");
		assert_eq!(expand_tabs("ab\tc"), "ab  c");
		assert_eq!(expand_tabs("abcd\te"), "abcd    e");
		assert_eq!(expand_tabs("é\t|"), "é   |");
		assert!(matches!(expand_tabs("plain"), Cow::Borrowed("plain")));
	}

	#[test]
	fn diff_covers_every_scope() {
		let temp = TempRepo::new();
		temp.write("f.txt", "one\ntwo\nthree\n");
		let first = temp.commit("first");
		temp.write("f.txt", "one\nTWO\nthree\n");
		let second = temp.commit("second");
		let repo = temp.repo();

		let root = diff(&repo, &request("f.txt", Scope::Commit(first.clone()))).unwrap();
		assert_eq!((root.adds, root.dels, root.old_label.as_str()), (3, 0, "empty"));
		assert!(root.rows[1..].iter().all(|row| row.kind == RowKind::Added));

		let commit = diff(&repo, &request("f.txt", Scope::Commit(second.clone()))).unwrap();
		assert_eq!(commit.old_label, short(&first));
		assert_eq!(render(&commit.rows)[2], "Changed 2:two 2:TWO");
		assert_eq!(commit.rows[2].new.as_ref().unwrap().mark, Some((0, 3)));

		let range = Scope::Range { oldest: first, newest: second };
		let range = diff(&repo, &request("f.txt", range)).unwrap();
		assert_eq!((range.adds, range.dels), (3, 0));

		temp.write("f.txt", "one\nTWO\nthree\nfour\n");
		temp.git(&["add", "f.txt"]);
		temp.write("f.txt", "zero\none\nTWO\nthree\nfour\n");
		let staged = diff(&repo, &request("f.txt", Scope::Staged)).unwrap();
		assert_eq!((staged.adds, staged.dels, staged.old_label.as_str()), (1, 0, "HEAD"));
		assert_eq!(render(&staged.rows).last().unwrap(), "Added · 4:four");
		let unstaged = diff(&repo, &request("f.txt", Scope::Unstaged)).unwrap();
		assert_eq!(render(&unstaged.rows)[1], "Added · 1:zero");
		assert_eq!(unstaged.hunks[0].header, "@@ -1,3 +1,4 @@");
	}

	#[test]
	fn diff_of_untracked_file_is_all_additions() {
		let temp = TempRepo::new();
		temp.write("base", "x\n");
		temp.commit("base");
		temp.write("dir/new.txt", "a\nb\n");
		let doc = diff(&temp.repo(), &request("dir/new.txt", Scope::Unstaged)).unwrap();
		assert_eq!(render(&doc.rows), vec!["Hunk · ·", "Added · 1:a", "Added · 2:b"]);
		assert_eq!(doc.adds, 2);
	}

	#[test]
	fn diff_follows_renames_with_old_path() {
		let temp = TempRepo::new();
		let body = (1..=20)
			.map(|n| format!("line {n}"))
			.collect::<Vec<_>>()
			.join("\n")
			+ "\n";
		temp.write("old.txt", &body);
		temp.commit("add");
		std::fs::remove_file(temp.dir.join("old.txt")).unwrap();
		temp.write("new.txt", body.replace("line 10\n", "line ten\n"));
		let id = temp.commit("rename");
		let req = DiffRequest {
			path:       String::from("new.txt"),
			old_path:   Some(String::from("old.txt")),
			scope:      Scope::Commit(id),
			whitespace: Default::default(),
		};
		let doc = diff(&temp.repo(), &req).unwrap();
		assert_eq!((doc.adds, doc.dels), (1, 1));
		assert!(render(&doc.rows).contains(&String::from("Changed 10:line 10 10:line ten")));
	}

	#[test]
	fn diff_detects_binary_files() {
		let temp = TempRepo::new();
		temp.write("blob.bin", [0_u8, 1, 2, 3]);
		temp.commit("bin");
		temp.write("blob.bin", [0_u8, 9, 9]);
		let doc = diff(&temp.repo(), &request("blob.bin", Scope::Unstaged)).unwrap();
		assert!(doc.binary);
		assert!(doc.rows.is_empty());
	}

	#[test]
	fn file_reads_worktree_index_and_commit() {
		let temp = TempRepo::new();
		temp.write("f.txt", "a\n\tb\n");
		let id = temp.commit("c");
		temp.write("f.txt", "a\nstaged\n");
		temp.git(&["add", "f.txt"]);
		temp.write("f.txt", "worktree\r\nonly");
		let repo = temp.repo();
		let commit = file(&repo, "f.txt", &Rev::Commit(id.clone())).unwrap();
		assert_eq!(commit.text, "a\n\tb\n");
		assert_eq!(file(&repo, "f.txt", &Rev::Index).unwrap().text, "a\nstaged\n");
		let worktree = file(&repo, "f.txt", &Rev::Worktree).unwrap();
		assert_eq!(worktree.text, "worktree\r\nonly");
		assert!(!worktree.stored.final_newline);
		temp.write("bin", [b'x', 0, b'y']);
		let bin = file(&repo, "bin", &Rev::Worktree).unwrap();
		assert!(bin.binary && bin.text.is_empty());
		assert!(file(&repo, "missing", &Rev::Index).is_err());

		// Each scope's whole file shows its changes against its diff's
		// old side.
		let req = |scope: Scope| DiffRequest {
			path: String::from("f.txt"),
			old_path: None,
			scope,
			whitespace: Whitespace::Exact,
		};
		let unstaged = whole(&repo, &req(Scope::Unstaged)).unwrap().bases;
		assert_eq!(unstaged.index.unwrap(), "a\nstaged\n");
		assert_eq!(unstaged.head.unwrap(), "a\n\tb\n");
		let staged = whole(&repo, &req(Scope::Staged)).unwrap();
		assert_eq!(
			(staged.text, staged.bases.index.unwrap()),
			(Rope::from("a\nstaged\n"), Rope::from("a\n\tb\n"))
		);
		// A root commit's files were all added.
		let root = whole(&repo, &req(Scope::Commit(id))).unwrap().bases;
		assert_eq!((root.index.unwrap(), root.head.unwrap()), (Rope::new(), Rope::new()));
		// An untracked file is all unstaged additions, with nothing at HEAD.
		temp.write("new.txt", "fresh\n");
		let mut untracked = req(Scope::Unstaged);
		untracked.path = String::from("new.txt");
		let bases = whole(&repo, &untracked).unwrap().bases;
		assert_eq!((bases.index, bases.head), (Some(Rope::new()), None));
	}
}
