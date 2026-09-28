//! The undo journal: what an undoable [`crate::git::ops::Op`] changed, enough
//! to reverse it ([`undo`]) and to replay it ([`redo`]).
//!
//! | op | record | undo | redo |
//! |---|---|---|---|
//! | commit, amend, reword | `Head` soft | `reset --soft before` | `reset --soft after` |
//! | merge, fast-forward, pull, rebase, cherry-pick, revert | `Head` hard | `reset --hard before` | `reset --hard after` |
//! | reset | `Head` with its mode | `reset --<mode> before` | `reset --<mode> after` |
//! | checkout | `Checkout` | check out `previous` | check out `target` |
//! | create branch | `BranchCreate` | back to `previous`, delete the branch if it still points at `target` | recreate and check out |
//! | delete branch | `BranchDelete` | recreate at `target` | delete again |
//! | rename branch | `BranchRename` | rename back | rename again |

use crate::git::{
	GitError, Repo,
	model::{Oid, ResetMode},
	ops::{current_branch, git, rev, switch_to},
};

/// One undoable change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
	/// `HEAD` (and its branch) moved.
	Head {
		/// Commit before.
		before: Oid,
		/// Commit after.
		after:  Oid,
		/// `soft`, `mixed` or `hard`.
		mode:   crate::git::model::ResetMode,
		/// What moved it (`commit`, `merge`, …) for toasts.
		label:  String,
	},
	/// `HEAD` switched branches or detached.
	Checkout {
		/// Branch name or commit id before.
		previous: String,
		/// Branch name or commit id after.
		target:   String,
	},
	/// A branch was created (and checked out).
	BranchCreate {
		/// Its name.
		branch:   String,
		/// Its commit.
		target:   Oid,
		/// What was checked out before (branch name or commit id).
		previous: String,
	},
	/// A branch was deleted.
	BranchDelete {
		/// Its name.
		branch: String,
		/// Its commit.
		target: Oid,
	},
	/// A branch was renamed.
	BranchRename {
		/// Old name.
		from: String,
		/// New name.
		to:   String,
	},
}

impl Record {
	/// Toast text for undoing (`Undid commit`).
	pub fn undo_label(&self) -> String {
		format!("Undid {}", self.noun())
	}

	/// Toast text for redoing (`Redid commit`).
	pub fn redo_label(&self) -> String {
		format!("Redid {}", self.noun())
	}

	/// What the record changed, as a noun phrase.
	fn noun(&self) -> String {
		match self {
			Self::Head { label, .. } => label.clone(),
			Self::Checkout { target, .. } => {
				format!("checkout of {}", crate::git::model::short(target))
			},
			Self::BranchCreate { branch, .. } => format!("create branch {branch}"),
			Self::BranchDelete { branch, .. } => format!("delete branch {branch}"),
			Self::BranchRename { from, to } => format!("rename {from} → {to}"),
		}
	}
}

/// Reverses `record`.
///
/// # Errors
/// The git error; a branch that moved since the record refuses deletion.
pub fn undo(repo: &Repo, record: &Record) -> Result<(), GitError> {
	match record {
		Record::Head { before, mode, .. } => reset(repo, *mode, before),
		Record::Checkout { previous, .. } => switch_to(repo, previous),
		Record::BranchCreate { branch, target, previous } => {
			if current_branch(repo)?.as_deref() == Some(branch.as_str()) {
				switch_to(repo, previous)?;
			}
			match rev(repo, &format!("refs/heads/{branch}"))? {
				None => Ok(()),
				Some(tip) if tip == *target => delete(repo, branch),
				Some(_) => {
					Err(GitError::Invalid(format!("kept {branch}: it has moved since it was created")))
				},
			}
		},
		Record::BranchDelete { branch, target } => {
			git(repo, &["branch", branch, target])?;
			Ok(())
		},
		Record::BranchRename { from, to } => rename(repo, to, from),
	}
}

/// Replays `record`.
///
/// # Errors
/// The git error.
pub fn redo(repo: &Repo, record: &Record) -> Result<(), GitError> {
	match record {
		Record::Head { after, mode, .. } => reset(repo, *mode, after),
		Record::Checkout { target, .. } => switch_to(repo, target),
		Record::BranchCreate { branch, target, .. } => {
			git(repo, &["switch", "-c", branch, target])?;
			Ok(())
		},
		Record::BranchDelete { branch, .. } => {
			if current_branch(repo)?.as_deref() == Some(branch.as_str()) {
				return Err(GitError::Invalid(format!("cannot delete {branch}: it is checked out")));
			}
			delete(repo, branch)
		},
		Record::BranchRename { from, to } => rename(repo, from, to),
	}
}

/// `git reset --<mode> <to>`.
fn reset(repo: &Repo, mode: ResetMode, to: &str) -> Result<(), GitError> {
	git(repo, &["reset", "-q", &format!("--{}", mode.as_str()), to])?;
	Ok(())
}

/// Force-deletes local branch `branch`.
fn delete(repo: &Repo, branch: &str) -> Result<(), GitError> {
	git(repo, &["branch", "-D", branch])?;
	Ok(())
}

/// Renames local branch `from` to `to`.
fn rename(repo: &Repo, from: &str, to: &str) -> Result<(), GitError> {
	git(repo, &["branch", "-m", from, to])?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::git::ops::{Op, execute, local_exists, tests::TempRepo};

	/// The record `op` returns.
	fn record_of(t: &TempRepo, op: Op) -> Record {
		t.exec(op).record.expect("undoable op records")
	}

	#[test]
	fn commit_round_trip() {
		let t = TempRepo::with_commit();
		let first = t.head();
		t.write("b.txt", "b\n");
		t.exec(Op::StageAll);
		let op = Op::Commit {
			summary: String::from("b"),
			body:    String::new(),
			amend:   false,
			push:    false,
		};
		let record = record_of(&t, op);
		let second = t.head();

		// Through `execute`, as the worker runs it.
		assert_eq!(t.exec(Op::Undo(record.clone())).message, "Undid commit");
		assert_eq!(t.head(), first);
		assert_eq!(t.staged(), ["b.txt"]);
		redo(&t.repo, &record).unwrap();
		assert_eq!(t.head(), second);
		assert!(t.staged().is_empty());
	}

	#[test]
	fn checkout_round_trip() {
		let t = TempRepo::with_commit();
		t.git(&["branch", "feature"]);
		let record = record_of(&t, Op::Checkout(String::from("feature")));
		undo(&t.repo, &record).unwrap();
		assert_eq!(t.branch().as_deref(), Some("main"));
		redo(&t.repo, &record).unwrap();
		assert_eq!(t.branch().as_deref(), Some("feature"));

		// A detached checkout goes back to the branch and forward to the commit.
		let first = t.head();
		let record = record_of(&t, Op::CheckoutDetached(first.clone()));
		undo(&t.repo, &record).unwrap();
		assert_eq!(t.branch().as_deref(), Some("feature"));
		redo(&t.repo, &record).unwrap();
		assert_eq!(t.branch(), None);
		assert_eq!(t.head(), first);
	}

	#[test]
	fn reset_hard_round_trip() {
		let t = TempRepo::with_commit();
		let first = t.head();
		t.write("a.txt", "two\n");
		let second = t.commit("second");
		let record = record_of(&t, Op::Reset { to: first.clone(), mode: ResetMode::Hard });
		undo(&t.repo, &record).unwrap();
		assert_eq!(t.head(), second);
		assert_eq!(t.read("a.txt").as_deref(), Some("two\n"));
		redo(&t.repo, &record).unwrap();
		assert_eq!(t.head(), first);
		assert_eq!(t.read("a.txt").as_deref(), Some("one\n"));
	}

	#[test]
	fn create_branch_round_trip() {
		let t = TempRepo::with_commit();
		let record = record_of(&t, Op::CreateBranch { name: String::from("x"), at: None });
		undo(&t.repo, &record).unwrap();
		assert_eq!(t.branch().as_deref(), Some("main"));
		assert!(!local_exists(&t.repo, "x").unwrap());
		redo(&t.repo, &record).unwrap();
		assert_eq!(t.branch().as_deref(), Some("x"));

		// Once the branch has moved, undo returns to `previous` but keeps it.
		t.write("x.txt", "x\n");
		let tip = t.commit("on x");
		let moved = undo(&t.repo, &record);
		assert!(matches!(moved, Err(GitError::Invalid(_))));
		assert_eq!(t.branch().as_deref(), Some("main"));
		assert_eq!(t.rev("x"), tip);
	}

	#[test]
	fn delete_branch_round_trip() {
		let t = TempRepo::with_commit();
		t.git(&["branch", "gone"]);
		let target = t.rev("gone");
		let record = record_of(&t, Op::DeleteBranch(String::from("gone")));
		undo(&t.repo, &record).unwrap();
		assert_eq!(t.rev("gone"), target);
		assert_eq!(t.branch().as_deref(), Some("main"));
		redo(&t.repo, &record).unwrap();
		assert!(!local_exists(&t.repo, "gone").unwrap());
	}

	#[test]
	fn rename_branch_round_trip() {
		let t = TempRepo::with_commit();
		t.git(&["branch", "old"]);
		let record =
			record_of(&t, Op::RenameBranch { from: String::from("old"), to: String::from("new") });
		undo(&t.repo, &record).unwrap();
		assert!(local_exists(&t.repo, "old").unwrap());
		assert!(!local_exists(&t.repo, "new").unwrap());
		redo(&t.repo, &record).unwrap();
		assert!(local_exists(&t.repo, "new").unwrap());
		assert!(!local_exists(&t.repo, "old").unwrap());
	}

	#[test]
	fn merge_round_trip() {
		let t = TempRepo::with_commit();
		t.git(&["switch", "-q", "-c", "side"]);
		t.write("side.txt", "s\n");
		t.commit("side");
		t.git(&["switch", "-q", "main"]);
		t.write("main.txt", "m\n");
		let before = t.commit("main");
		let record = record_of(&t, Op::Merge(String::from("side")));
		let merged = t.head();
		undo(&t.repo, &record).unwrap();
		assert_eq!(t.head(), before);
		assert_eq!(t.read("side.txt"), None);
		assert!(execute(&t.repo, &Op::Redo(record)).is_ok());
		assert_eq!(t.head(), merged);
		assert_eq!(t.read("side.txt").as_deref(), Some("s\n"));
	}
}
