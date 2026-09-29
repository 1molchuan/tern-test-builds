//! The hub's git side (on its disk workers): a file's stored versions for
//! the inline diff ([`read`]) and staging one hunk into the index
//! ([`stage`]), both through `stencil_vcs` in process (no `git` spawned).
//!
//! The stored versions are decoded like the buffer (its encoding; a UTF-8
//! BOM dropped as the buffer drops it; LF blobs of a CRLF buffer given CRLF
//! as git's `autocrlf` checks them out), so the editor diffs text against
//! text. Staging applies the editor's hunk under the file's `diff --git`
//! header with the applier Kraken's line staging uses
//! (`GitRepo::apply_patch`, cached), which refuses a hunk whose context
//! the index no longer holds. It is offered only where the index holds the
//! buffer's bytes as they are.

use std::path::{Path, PathBuf};

use stencil_textbuf::encoding::{Eol, Meta as TextMeta, UTF_8, decode_as};
use stencil_vcs::{ApplyOptions, BlobRev, git::GitRepo};

use super::wire::GitBases;

/// The largest stored version read (the editor's fully featured tier:
/// larger files show no git changes).
const MAX_BLOB: usize = stencil_editor::limits::FULL as usize;

/// What [`read`] found.
#[derive(Debug, Default)]
pub struct Read {
	/// The repository files whose change means the stored versions may
	/// have changed: the index, `HEAD`, the checked-out branch's ref and
	/// the packed refs. Empty outside a repository.
	pub files: Vec<PathBuf>,
	/// The stored versions; `None` when the file is in no repository, is
	/// untracked, or is too large.
	pub bases: Option<GitBases>,
}

/// The stored versions of the file at canonical `path`, whose buffer
/// decodes as `text`.
pub fn read(path: &Path, text: TextMeta) -> Read {
	let Some(repo) = path.parent().and_then(|dir| GitRepo::discover(dir).ok().flatten()) else {
		return Read::default();
	};
	let files = watched(&repo);
	let blob = |rev| repo.blob(path, rev).ok().flatten().filter(|b: &Vec<u8>| b.len() <= MAX_BLOB);
	let Some(index) = blob(BlobRev::Index) else {
		// Untracked (or too large): nothing to compare with, but `git add`
		// changes that.
		return Read { files, bases: None };
	};
	let head = blob(BlobRev::Head);
	let (index, converted) = decode(index, text);
	let head = head.map(|h| decode(h, text).0);
	let stage = std::ptr::eq(text.encoding, UTF_8) && !text.bom && !converted && text.eol != Eol::Cr;
	Read { files, bases: Some(GitBases { index: Some(index), head, stage }) }
}

/// The files of `repo` whose change may change a file's stored versions.
fn watched(repo: &GitRepo) -> Vec<PathBuf> {
	let info = repo.info();
	let mut files = vec![info.git_dir.join("index"), info.head_path.clone(), info.common_dir.join("packed-refs")];
	if let Ok(head) = std::fs::read_to_string(&info.head_path)
		&& let Some(name) = head.trim().strip_prefix("ref: ")
		&& !name.split('/').any(|part| part == ".." || part.is_empty())
	{
		files.push(info.common_dir.join(name));
	}
	files
}

/// `bytes` decoded as a buffer decoding as `text` does, and whether line
/// endings were converted (LF stored, CRLF checked out).
fn decode(bytes: Vec<u8>, text: TextMeta) -> (String, bool) {
	let mut s = if std::ptr::eq(text.encoding, UTF_8) {
		let s = String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
		match s.strip_prefix('\u{feff}') {
			Some(rest) => rest.to_owned(),
			None => s,
		}
	} else {
		let rope = decode_as(&bytes, text.encoding).rope;
		rope.text(0..rope.len()).into_owned()
	};
	let converted = text.eol == Eol::CrLf && s.contains('\n') && !s.contains('\r');
	if converted {
		s = s.replace('\n', "\r\n");
	}
	(s, converted)
}

/// Stages `hunk` (a unified-diff hunk of the file at canonical `path`
/// against the index) into its repository's index.
pub fn stage(path: &Path, hunk: &str) -> Result<(), String> {
	let repo = path
		.parent()
		.and_then(|dir| GitRepo::discover(dir).ok().flatten())
		.ok_or_else(|| String::from("not in a git repository"))?;
	let relative = path
		.strip_prefix(repo.root())
		.map_err(|_| String::from("outside the repository's checkout"))?;
	let name = relative
		.components()
		.map(|c| c.as_os_str().to_string_lossy())
		.collect::<Vec<_>>()
		.join("/");
	let patch = format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n{hunk}");
	let options = ApplyOptions { cached: true, index_path: None, reverse: false, three_way: false };
	repo.apply_patch(&patch, &options).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
	use std::process::Command;

	use super::*;

	/// Runs `git args` in `dir`.
	fn git(dir: &Path, args: &[&str]) {
		let out = Command::new("git").args(args).current_dir(dir).output().expect("git runs");
		assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
	}

	#[test]
	fn a_staged_hunk_lands_in_the_index_and_the_bases_follow() {
		let dir = tempfile::tempdir().expect("temp dir");
		let root = dir.path().canonicalize().expect("canonical");
		git(&root, &["init", "-q"]);
		git(&root, &["config", "user.email", "t@example.com"]);
		git(&root, &["config", "user.name", "T"]);
		let file = root.join("a.txt");
		std::fs::write(&file, "one\ntwo\nthree\n").expect("write");
		git(&root, &["add", "a.txt"]);
		git(&root, &["commit", "-qm", "first"]);
		let text = TextMeta::default();
		let read = read(&file, text);
		let bases = read.bases.expect("tracked");
		assert_eq!(bases.index.as_deref(), Some("one\ntwo\nthree\n"));
		assert_eq!(bases.head.as_deref(), Some("one\ntwo\nthree\n"));
		assert!(bases.stage);
		assert!(read.files.iter().any(|f| f.ends_with("index")));
		// The worktree's text differs in two places; one hunk is staged.
		stage(&file, "@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n").expect("stages");
		let bases = super::read(&file, text).bases.expect("tracked");
		assert_eq!(bases.index.as_deref(), Some("one\nTWO\nthree\n"));
		assert_eq!(bases.head.as_deref(), Some("one\ntwo\nthree\n"));
		// A hunk whose context the index no longer holds is refused.
		assert!(stage(&file, "@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n").is_err());
		// Untracked files have no stored versions, but are watched.
		let new = root.join("new.txt");
		std::fs::write(&new, "x\n").expect("write");
		let read = super::read(&new, text);
		assert!(read.bases.is_none() && !read.files.is_empty());
	}
}
