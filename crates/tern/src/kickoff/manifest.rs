//! What the window tells the machine about a checkout: `manifest.json` in
//! the job directory, written by [`super::capture`] and read by
//! [`super::apply`].

use serde::{Deserialize, Serialize};

/// A captured checkout: the commits the bundle carries and how to rebuild
/// the checkout from them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
	/// The project's folder and session name on the machine
	/// ([`super::project_name`]).
	pub name:     String,
	/// The checked-out branch (`main`); `None` on a detached HEAD.
	pub branch:   Option<String>,
	/// HEAD's commit; `None` in a repository without commits.
	pub head:     Option<String>,
	/// The synthetic commit whose tree is the index.
	pub index:    String,
	/// The synthetic commit whose tree is the working tree (untracked and
	/// included ignored files too); its parent is `index`, the bundle's
	/// ref points at it.
	pub worktree: String,
	/// The remote the machine clones; `None` without one (then `full`).
	pub remote:   Option<Remote>,
	/// The branch's upstream ref on the remote (`refs/heads/main`), when
	/// configured.
	pub merge:    Option<String>,
	/// Whether the bundle carries the whole history (no remote, or the thin
	/// bundle could not be applied) rather than what the remote lacks.
	pub full:     bool,
	/// The git identity to set on the machine where none is set.
	pub user:     Option<GitUser>,
	/// Whether a `github-token` file travels in the job directory.
	pub github:   bool,
}

/// A git remote to clone from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remote {
	/// Its name (`origin`).
	pub name: String,
	/// Its fetch URL.
	pub url:  String,
}

/// A git identity (`user.name`, `user.email`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitUser {
	/// `user.name`.
	pub name:  String,
	/// `user.email`.
	pub email: String,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn round_trips_through_json() {
		let manifest = Manifest {
			name:     String::from("repo"),
			branch:   Some(String::from("main")),
			head:     Some(String::from("a".repeat(40))),
			index:    String::from("b".repeat(40)),
			worktree: String::from("c".repeat(40)),
			remote:   Some(Remote {
				name: String::from("origin"),
				url:  String::from("https://github.com/x/repo.git"),
			}),
			merge:    Some(String::from("refs/heads/main")),
			full:     false,
			user:     Some(GitUser {
				name:  String::from("Ada"),
				email: String::from("ada@example.com"),
			}),
			github:   true,
		};
		let json = serde_json::to_string(&manifest).unwrap();
		assert_eq!(serde_json::from_str::<Manifest>(&json).unwrap(), manifest);
	}
}
