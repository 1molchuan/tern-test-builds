//! Form dialogs (placeholder until the dialog view lands).

use stencil_git::{model::Oid, ops::Op};

use super::Kraken;

/// A form to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Form {
	/// New branch at a commit (HEAD when `None`), checked out.
	CreateBranch {
		/// Start point.
		at: Option<Oid>,
	},
	/// Rename a local branch.
	RenameBranch {
		/// Current name.
		name: String,
	},
	/// New tag at a commit (lightweight, or annotated with a message).
	CreateTag {
		/// The commit.
		at: Oid,
	},
	/// Rewrite HEAD's message.
	EditMessage {
		/// Current subject.
		summary: String,
		/// Current body.
		body:    String,
	},
	/// Add a remote (URL, GitHub or Gitea).
	AddRemote,
	/// Open a repository by path.
	OpenRepo,
	/// Create a repository in a directory.
	InitRepo,
	/// Clone a URL into a directory.
	Clone,
	/// Save a commit as a patch file.
	SavePatch {
		/// The commit.
		id: Oid,
	},
	/// Stash with a message.
	Stash,
	/// Confirm a destructive operation.
	Confirm {
		/// Headline.
		title:  String,
		/// Explanation.
		body:   String,
		/// Confirm button label.
		action: String,
		/// Red confirm button.
		danger: bool,
		/// What confirming runs.
		op:     Op,
	},
	/// Confirm discarding the picked diff rows.
	DiscardRows,
}

/// The open dialog.
#[derive(Default)]
pub struct Dialog {
	/// The open form.
	form: Option<Form>,
}

/// Opens `form`.
pub fn open(app: &mut Kraken, form: Form) {
	app.dialog.form = Some(form);
}

/// Whether a dialog shows.
pub const fn is_open(app: &Kraken) -> bool {
	app.dialog.form.is_some()
}

/// Mounts the dialog host.
pub const fn mount(_app: &mut Kraken) {}

/// Syncs the dialog.
pub const fn sync(_app: &mut Kraken) {}
