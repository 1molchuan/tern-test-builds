//! Data types of the git backend: repository metadata, HEAD, diff and apply
//! options.

use std::path::PathBuf;

/// Resolved git repository metadata, discovered by walking the filesystem —
/// never a subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepoInfo {
	/// Checkout root: the directory containing the `.git` entry.
	pub repo_root:      PathBuf,
	/// The `.git` entry itself (directory, or pointer file for linked
	/// worktrees).
	pub git_entry_path: PathBuf,
	/// Resolved git directory (worktree-private for linked worktrees).
	pub git_dir:        PathBuf,
	/// Shared common directory (equals `git_dir` for primary checkouts).
	pub common_dir:     PathBuf,
	/// Path of the `HEAD` file inside `git_dir`.
	pub head_path:      PathBuf,
	/// Whether refs are stored in the reftable format (`extensions.refStorage`).
	/// Reftable repos route ref reads through the git CLI: neither gitoxide nor
	/// libgit2 can read reftable yet.
	pub is_reftable:    bool,
}

/// HEAD resolution: on a ref (born or unborn) or detached at a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadState {
	/// HEAD is a symbolic ref.
	Ref {
		/// Full ref name (`refs/heads/main`).
		ref_name: String,
		/// Short branch name when the ref lives under `refs/heads/`.
		branch:   Option<String>,
		/// Commit the ref points at; `None` for an unborn branch.
		commit:   Option<String>,
	},
	/// HEAD points directly at a commit.
	Detached {
		/// The commit SHA; `None` when HEAD is unreadable/empty.
		commit: Option<String>,
	},
}

impl HeadState {
	/// Commit SHA HEAD ultimately resolves to, when born.
	pub fn commit(&self) -> Option<&str> {
		match self {
			Self::Ref { commit, .. } | Self::Detached { commit } => commit.as_deref(),
		}
	}
}

/// Options for diff generation.
///
/// The output contract is git patch format: header lines, `index`/mode lines,
/// `GIT binary patch` blocks, and rename headers match the CLI dialect, so
/// callers parse it exactly like `git diff` output.
#[derive(Debug, Clone, Default)]
pub struct DiffOptions {
	/// Diff the index against HEAD instead of the worktree against the index.
	pub cached:    bool,
	/// Base revision; with `head` produces a two-rev diff.
	pub base:      Option<String>,
	/// Head revision (requires `base`).
	pub head:      Option<String>,
	/// Restrict to these worktree-relative paths.
	pub files:     Vec<String>,
	/// Unified context lines (default 3).
	pub context:   Option<u32>,
	/// Include binary patch blocks (`GIT binary patch`) instead of the
	/// "Binary files differ" placeholder.
	pub binary:    bool,
	/// Refuse with [`crate::Error::OutputTooLarge`] once the rendered patch
	/// exceeds this many bytes. Rendering stops at the first change that
	/// crosses the cap, and a change whose input blobs alone would push the
	/// buffered total past it is refused from its object headers before any
	/// content is read. This bounds the patch and the blobs held to render it;
	/// the change list itself is still proportional to the number of changed
	/// paths, and a binary change transiently holds a few multiples of its
	/// input (both blobs, delta, compressed and base85 bodies) while rendering.
	pub max_bytes: Option<usize>,
}

/// Options for patch application (`git apply` semantics).
#[derive(Debug, Clone, Default)]
pub struct ApplyOptions {
	/// Apply to the index instead of the worktree.
	pub cached:     bool,
	/// Alternate index file for cached application (`GIT_INDEX_FILE`
	/// equivalent); ignored for worktree application.
	pub index_path: Option<PathBuf>,
	/// Apply in reverse.
	pub reverse:    bool,
	/// Fall back to 3-way merge using the patch's recorded blob bases.
	pub three_way:  bool,
}
