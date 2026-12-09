//! Form dialogs: a centered glass card over a dimmed backdrop.
//!
//! A form acts on a repository ([`Origin`]): its operations run there, its
//! copy names that repository's commits and branches. Clone and Create
//! repository make a new one; the git block on it opens once git finishes
//! (from the repositories' poll).
//!
//! Every form has a title line (icon, title, what it acts on), its fields,
//! an inline error line and a footer (keyboard hint, Cancel, the primary
//! action). The first field takes focus; Enter submits (⌘Enter from a
//! multi-line field, where Enter breaks the line), Esc or a press on the
//! backdrop cancels. Fields validate as they change: format problems show at
//! once, missing required values once the user tried to submit; the primary
//! button dims while the form cannot submit.
//!
//! Paths use the [`pathpick`](super::pathpick) picker kept open under the
//! field (create, clone into, save patch).

use std::{
	path::{Path, PathBuf},
	rc::Rc,
};

use stencil_git::{
	model::{Head, Oid, Scope, short},
	ops::Op,
	repo::{RepoSession, RowAction},
	repos::Place,
};
use stencil_i18n::tr;
use stencil_kit::{
	Dialog as KitDialog, DialogHandle, DialogSize, SubmitPolicy, TextArea, TextField,
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Ui, ui};

use super::{
	Origin,
	pathpick::{self, Kind, Picker},
};
use crate::{
	browse::Source,
	session::hosts::{HostId, LOCAL, on_this_machine},
	view::Tern,
};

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
	/// Create a repository in a directory.
	InitRepo,
	/// Clone a URL into a directory.
	Clone,
	/// Save a commit as a patch file.
	SavePatch {
		/// The commit.
		id: Oid,
	},
	/// Save a list's changes under a folder as a patch file.
	SaveChanges {
		/// Which changes.
		scope: Scope,
		/// The folder.
		path:  String,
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
	/// Stage the unstaged changes an instruction describes, judged by the
	/// AI ([`stencil_git::ai_stage`]).
	AiStage,
}

/// Where Add Remote's URL comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provider {
	/// A fetch URL (and optional push URL).
	#[default]
	Url,
	/// `owner/repo` on github.com.
	GitHub,
	/// `owner/repo` on a Gitea host.
	Gitea,
}

impl Provider {
	/// Every provider in strip order.
	const ALL: [Self; 3] = [Self::Url, Self::GitHub, Self::Gitea];

	/// The strip label.
	const fn label(self) -> &'static str {
		match self {
			Self::Url => "URL",
			Self::GitHub => "GitHub",
			Self::Gitea => "Gitea",
		}
	}
}

/// A form field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum F {
	/// Branch, tag or remote name.
	Name,
	/// Tag or stash message.
	Message,
	/// Commit subject.
	Summary,
	/// Commit body.
	Body,
	/// Fetch or clone URL.
	Url,
	/// Push URL.
	PushUrl,
	/// Gitea host.
	Host,
	/// `owner/repo`.
	Slug,
	/// A path (create, patch file).
	Path,
	/// Clone destination.
	Dest,
}

/// The open dialog.
#[derive(Default)]
pub struct Dialog {
	/// The open form.
	form:               Option<Form>,
	/// The repository the open form acts on.
	origin:             Option<Origin>,
	/// The backdrop (`#dlg`), while mounted.
	root:               Option<NodeId>,
	/// The card.
	card:               NodeId,
	/// Text fields by role.
	fields:             Vec<(F, NodeId)>,
	/// The mounted kit dialog.
	handle:             Option<DialogHandle>,
	/// The resolved-URL line (Add Remote, the phone's Clone).
	preview:            Option<NodeId>,
	/// The phone Clone's Clone into path.
	into:               Option<NodeId>,
	/// The subject length counter (Edit Message).
	counter:            Option<NodeId>,
	/// The primary button.
	primary:            NodeId,
	/// Add Remote's (and the phone Clone's) provider.
	provider:           Provider,
	/// Values carried across a rebuild (provider switch).
	draft:              Vec<(F, String)>,
	/// The user edited the clone destination (stop deriving it).
	dest_touched:       bool,
	/// A submit was attempted (missing values now show).
	tried:              bool,
	/// The field last typed in: a validation message shows under it.
	edited:             Option<F>,
	/// The validation message under its field, while shown.
	error:              Option<NodeId>,
	/// Path pickers in the form.
	pub(super) pickers: Vec<Picker>,
	/// What held focus when the dialog opened (it returns there on close).
	prior:              Option<NodeId>,
	/// The phone's “Check out after creating” switch is off (remembered
	/// while Tern runs; on by default).
	no_checkout:        bool,
}

/// Opens `form` on `origin`'s repository (replacing any open dialog and
/// closing the open menu).
pub fn open(app: &mut Tern, origin: &Origin, form: Form) {
	crate::view::menus::close(app);
	close(app);
	let prior = app.ui.focused();
	let d = &mut app.git.dialog;
	d.prior = prior;
	d.form = Some(form);
	d.origin = Some(origin.clone());
	d.provider = Provider::Url;
	d.draft.clear();
	d.dest_touched = false;
	d.tried = false;
	d.edited = None;
	d.error = None;
	build(app);
	app.render();
}

/// Whether a dialog shows.
pub const fn is_open(app: &Tern) -> bool {
	app.git.dialog.form.is_some()
}

/// Closes the dialog without acting; focus returns where it was when the
/// dialog opened.
pub fn close(app: &mut Tern) {
	let d = &mut app.git.dialog;
	d.form = None;
	d.origin = None;
	d.pickers.clear();
	d.fields.clear();
	d.preview = None;
	d.into = None;
	d.counter = None;
	d.edited = None;
	d.error = None;
	let prior = d.prior.take();
	d.root = None;
	if let Some(handle) = d.handle.take() {
		handle.close(&mut app.ui);
		crate::view::stage::return_focus(app, prior);
	}
}

/// Opens a partly filled sample of form `name` on `origin`'s repository
/// (screenshots).
///
/// Names: `branch` (with a malformed name), `rename`, `tag`, `message`,
/// `remote` (GitHub), `remote-url`, `init`, `clone` (URL typed), `patch`,
/// `stash`, `confirm`, `discard`, `ai-stage`. Returns false for an unknown
/// name.
pub fn demo(app: &mut Tern, origin: &Origin, name: &str) -> bool {
	let head = app
		.session
		.repos
		.get(&origin.root)
		.and_then(|r| r.snap.commits.first())
		.map(|c| (c.id.clone(), c.subject.clone()));
	let (id, subject) = head.unwrap_or_default();
	let branch = app
		.session
		.repos
		.get(&origin.root)
		.map_or_default(head_name);
	let form = match name {
		"branch" => Form::CreateBranch { at: Some(id) },
		"rename" => Form::RenameBranch { name: branch },
		"tag" => Form::CreateTag { at: id },
		"message" => Form::EditMessage {
			summary: subject,
			body:    tr!("git.dialog.explain_the_why_here").into_owned(),
		},
		"remote" | "remote-url" => Form::AddRemote,
		"init" => Form::InitRepo,
		"clone" => Form::Clone,
		"patch" => Form::SavePatch { id },
		"stash" => Form::Stash,
		"confirm" => Form::Confirm {
			title:  tr!("git.dialog.delete_branch_2", branch = stencil_i18n::Arg::display(&branch)),
			body:   tr!("git.dialog.the_branch_is_removed_locally_its").into_owned(),
			action: tr!("git.dialog.delete_branch").into_owned(),
			danger: true,
			op:     Op::DeleteBranches(vec![branch]),
		},
		"discard" => Form::DiscardRows,
		"ai-stage" => Form::AiStage,
		_ => return false,
	};
	open(app, origin, form);
	let type_into = |app: &mut Tern, f: F, text: &str| {
		if let Some(node) = field(app, f) {
			app.ui.set_input_value(node, text);
			changed(app, f);
		}
	};
	match name {
		"branch" => {
			type_into(app, F::Name, "feature/new login");
			app.git.dialog.tried = true;
			revalidate(app);
		},
		"remote" => {
			switch_provider(app, Provider::GitHub);
			type_into(app, F::Name, "upstream");
			type_into(app, F::Slug, "rust-lang/rust");
		},
		"remote-url" => type_into(app, F::Url, "git@github.com:owner/repo.git"),
		"clone" => type_into(app, F::Url, "https://github.com/rust-lang/rustlings.git"),
		"ai-stage" => type_into(app, F::Message, "the login redirect fix and its tests"),
		_ => {},
	}
	app.render();
	true
}

/// Nothing to mount up front: the dialog mounts when opened.
pub const fn mount(_app: &mut Tern) {}

/// Removes a dialog whose form was dropped, mounts one that was set.
pub fn sync(app: &mut Tern) {
	match (&app.git.dialog.form, app.git.dialog.root) {
		(None, Some(_)) => close(app),
		(Some(_), None) => build(app),
		_ => {},
	}
}

// ------------------------------------------------------------------ build

/// What a form's card says and asks.
struct Spec {
	/// Header icon.
	icon:   Icon,
	/// Title.
	title:  String,
	/// What it acts on.
	sub:    String,
	/// Primary button label.
	action: String,
	/// Red primary button.
	danger: bool,
	/// Card width class (`wide` for path pickers).
	wide:   bool,
	/// Explanation paragraph (confirmations).
	body:   Option<String>,
	/// A note under the fields.
	note:   Option<(Icon, String)>,
}

/// The repository the open form acts on, once open.
fn repo(app: &Tern) -> Option<&RepoSession> {
	let origin = app.git.dialog.origin.as_ref()?;
	app.session.repos.get(&origin.root)
}

/// `short · subject` of commit `id`.
fn commit_line(app: &Tern, id: &str) -> String {
	let subject = subject_of(app, id);
	if subject.is_empty() {
		short(id).to_owned()
	} else {
		format!("{} · {subject}", short(id))
	}
}

/// The subject of commit `id`, if loaded.
fn subject_of(app: &Tern, id: &str) -> String {
	repo(app)
		.and_then(|r| r.snap.commits.iter().find(|c| c.id == id))
		.map_or_default(|c| c.subject.clone())
}

/// `repo`'s HEAD branch name (or short id).
fn head_name(repo: &RepoSession) -> String {
	match &repo.snap.head {
		Head::Branch { name, .. } => name.clone(),
		Head::Detached { oid } => short(oid).to_owned(),
	}
}

/// HEAD's branch name (or short id).
fn head_label(app: &Tern) -> String {
	repo(app).map_or_default(head_name)
}

/// The folder new paths start in: the parent of the repository root the
/// form acts on, else the folder it names when that is no repository root
/// (Clone and Create repository from a pane's directory), else the home
/// directory (tilde form, trailing `/`). New repositories are made on the
/// form's host: there an open repository's parent, else the folder named.
fn start_dir(app: &Tern) -> String {
	let home = host_home(app);
	let here = on_this_machine(host(app));
	app.git
		.dialog
		.origin
		.as_ref()
		.and_then(|o| {
			let root = &o.root.root;
			if here {
				if pathpick::is_repo(root) {
					root.parent()
				} else {
					root.is_dir().then_some(root.as_path())
				}
			} else if app.session.repos.get(&o.root).is_some() {
				root.parent()
			} else {
				Some(root.as_path()).filter(|dir| dir.is_absolute())
			}
		})
		.map(|dir| pathpick::tilde(dir, Some(&home)))
		.map_or_else(
			|| String::from("~/"),
			|dir| {
				if dir.ends_with('/') {
					dir
				} else {
					format!("{dir}/")
				}
			},
		)
}

/// The card's copy for `form`. The phone's form sheet names its header
/// button with the bare verb beside the title (git-repo-10: “New branch”,
/// Create), where the desktop's footer button names the object too.
fn spec(app: &Tern, form: &Form) -> Spec {
	let phone = crate::view::phone::on(app);
	const fn verb<'a>(phone: bool, desktop: &'a str, mobile: &'a str) -> &'a str {
		if phone { mobile } else { desktop }
	}
	let base = |icon, title: &str, sub: String, action: &str| Spec {
		icon,
		title: title.to_owned(),
		sub,
		action: action.to_owned(),
		danger: false,
		wide: false,
		body: None,
		note: None,
	};
	match form {
		Form::CreateBranch { at } => {
			let sub = at.as_deref().map_or_else(
				|| tr!("git.dialog.from_head_value", value = head_label(app)),
				|id| tr!("git.dialog.at_value", value = commit_line(app, id)),
			);
			Spec {
				note: Some((Icon::Check, tr!("git.dialog.checked_out_right_after_it_is").into_owned())),
				..base(
					Icon::Branch,
					&tr!("git.dialog.new_branch"),
					sub,
					verb(phone, &tr!("git.dialog.create_branch"), &tr!("git.dialog.create")),
				)
			}
		},
		Form::RenameBranch { name } => {
			base(Icon::Pen, &tr!("git.dialog.rename_branch"), name.clone(), &tr!("git.dialog.rename"))
		},
		Form::CreateTag { at } => {
			let signed = app.session.settings.git.sign_tags_by_default;
			Spec {
				note: signed.then(|| {
					(Icon::Lock, tr!("git.dialog.signed_with_your_gpg_key_preferences").into_owned())
				}),
				..base(
					Icon::Tag,
					&tr!("git.dialog.new_tag"),
					tr!("git.dialog.at_value", value = commit_line(app, at)),
					verb(phone, &tr!("git.dialog.create_tag"), &tr!("git.dialog.create")),
				)
			}
		},
		Form::EditMessage { .. } => {
			let head = repo(app)
				.and_then(|r| r.snap.commits.first())
				.map(|c| short(&c.id).to_owned());
			Spec {
				note: Some((
					Icon::Info,
					tr!("git.dialog.rewrites_head_pushed_history_needs_a").into_owned(),
				)),
				..base(
					Icon::Message,
					&tr!("git.dialog.edit_commit_message"),
					tr!(
						"git.dialog.head_value",
						value = stencil_i18n::Arg::display(&head.unwrap_or_default())
					),
					verb(phone, &tr!("git.dialog.save_message"), &tr!("git.dialog.save")),
				)
			}
		},
		Form::AddRemote => {
			let name = repo(app).map_or_default(|r| r.snap.name.clone());
			base(
				Icon::Globe,
				&tr!("git.dialog.add_remote"),
				name,
				verb(phone, &tr!("git.dialog.add_remote"), &tr!("git.dialog.add")),
			)
		},
		Form::InitRepo => {
			let branch = app.session.settings.git.default_branch_name.clone();
			Spec {
				wide: true,
				note: Some((Icon::Info, tr!("git.dialog.missing_folders_are_created").into_owned())),
				..base(
					Icon::Plus,
					&tr!("git.dialog.create_repository"),
					tr!("git.dialog.git_init_first_branch", branch = &branch),
					&tr!("git.dialog.create"),
				)
			}
		},
		Form::Clone => Spec {
			wide: true,
			..base(
				Icon::Download,
				&tr!("git.dialog.clone_repository"),
				tr!("git.dialog.https_or_ssh").into_owned(),
				&tr!("git.dialog.clone"),
			)
		},
		Form::SavePatch { id } => Spec {
			wide: true,
			..base(
				Icon::File,
				&tr!("git.dialog.save_patch"),
				commit_line(app, id),
				&tr!("git.dialog.save"),
			)
		},
		Form::SaveChanges { path, .. } => Spec {
			wide: true,
			..base(
				Icon::File,
				&tr!("git.dialog.save_patch"),
				format!("{path}/"),
				&tr!("git.dialog.save"),
			)
		},
		Form::Stash => {
			let n = repo(app).map_or_default(|r| r.snap.working.files.len());
			Spec {
				note: Some((Icon::Info, tr!("git.dialog.untracked_files_are_included").into_owned())),
				..base(
					Icon::Stash,
					&tr!("git.dialog.stash_changes"),
					tr!("git.dialog.count_plural_one_changed_file_other", count = n),
					&tr!("git.dialog.stash"),
				)
			}
		},
		Form::Confirm { title, body, action, danger, .. } => Spec {
			danger: *danger,
			body: Some(body.clone()),
			..base(if *danger { Icon::Warn } else { Icon::Info }, title, String::new(), action)
		},
		Form::AiStage => {
			let n = repo(app).map_or_default(|r| r.snap.working.unstaged().count());
			Spec {
				note: Some((Icon::Info, tr!("git.dialog.ai_stage_hint").into_owned())),
				..base(
					Icon::Wand,
					&tr!("git.dialog.stage_with_ai"),
					tr!("git.dialog.count_plural_one_unstaged_file_other", count = n),
					verb(phone, &tr!("git.dialog.stage_matches"), &tr!("git.dialog.stage")),
				)
			}
		},
		Form::DiscardRows => {
			let (n, path) = repo(app)
				.and_then(|r| r.open.as_ref())
				.map_or_default(|o| (o.line_selection().len(), o.request.path.clone()));
			Spec {
				danger: true,
				body: Some(tr!("git.dialog.the_picked_lines_are_reverted_in").into_owned()),
				..base(
					Icon::Trash,
					&tr!("git.dialog.discard_count", count = n),
					path,
					&tr!("git.dialog.discard"),
				)
			}
		},
	}
}

/// A value carried in the draft, else `fallback`.
fn drafted(app: &Tern, f: F, fallback: &str) -> String {
	app.git
		.dialog
		.draft
		.iter()
		.find(|(g, _)| *g == f)
		.map_or_else(|| fallback.to_owned(), |(_, v)| v.clone())
}

/// Mounts the card for the open form and focuses its first field.
fn build(app: &mut Tern) {
	let Some(form) = app.git.dialog.form.clone() else {
		return;
	};
	if let Some(handle) = app.git.dialog.handle.take() {
		handle.close(&mut app.ui);
	}
	app.git.dialog.root = None;
	app.git.dialog.fields.clear();
	app.git.dialog.pickers.clear();
	app.git.dialog.preview = None;
	app.git.dialog.into = None;
	app.git.dialog.counter = None;
	let s = spec(app, &form);
	let ui = &mut app.ui;
	let body = ui.body();
	let handle = KitDialog::new(s.title.clone())
		.subtitle(s.sub.clone())
		.icon(s.icon)
		.size(if s.wide {
			DialogSize::Md
		} else {
			DialogSize::Sm
		})
		.danger(s.danger)
		.dismiss_on_backdrop()
		.primary(s.action.clone(), submit)
		.on_close(|app: &mut Tern| {
			close(app);
			app.render();
		})
		.open(ui, body);
	ui.set_attr(handle.layer, "id", "dlg");
	ui.add_class(handle.card, "dlg-card");
	ui.toggle_class(handle.card, "wide", s.wide);
	ui.add_class(handle.body, "dlg-body");
	ui.add_class(handle.foot, "dlg-foot");
	if let Some(primary) = handle.primary {
		ui.add_class(primary, "dlg-go");
	}
	ui.on(handle.card, EventKind::KeyDown, keydown);
	if crate::view::phone::on(app) && !matches!(form, Form::Confirm { .. } | Form::DiscardRows) {
		header_actions(&mut app.ui, &handle);
	}
	let ui = &mut app.ui;
	app.git.dialog.root = Some(handle.layer);
	app.git.dialog.card = handle.card;
	app.git.dialog.handle = Some(handle);
	app.git.dialog.primary = handle.primary.unwrap_or_default();
	let fields = handle.body;
	if let Some(text) = &s.body {
		ui!(ui, fields => <p class="dlg-text">{text.clone()}</p>);
	}
	fill(app, fields, &form);
	if let Some((icon, text)) = s.note {
		let ui = &mut app.ui;
		ui!(ui, fields => <div class="dlg-note">{icon}<span>{text}</span></div>);
	}
	let first = app.git.dialog.fields.first().map(|(_, n)| *n);
	match first {
		Some(node) => stencil_kit::focus::focus(&mut app.ui, node),
		None => app.ui.focus(handle.card),
	}
	revalidate(app);
}

/// The phone's form sheet (git-repo-10): Cancel leads its header and the
/// primary action trails it, over the fields and above the keyboard; the
/// foot and × go (`.gp-hacts`, git-repo-phone.css).
fn header_actions(ui: &mut Ui<Tern>, handle: &DialogHandle) {
	let find = |ui: &Ui<Tern>, parent: NodeId, class: &str| {
		ui.children(parent)
			.iter()
			.copied()
			.find(|&c| ui.has_class(c, class))
	};
	let Some(head) = find(ui, handle.card, "mdl-head") else {
		return;
	};
	if let Some(cancel) = find(ui, handle.foot, "mdl-cancel") {
		let first = ui.children(head).first().copied();
		ui.insert_before(head, cancel, first);
	}
	if let Some(primary) = handle.primary {
		ui.append(head, primary);
	}
	ui.add_class(handle.card, "gp-hacts");
}

/// Mounts `form`'s fields into `parent`; returns whether one is
/// multi-line (Enter breaks lines, ⌘Enter submits).
fn fill(app: &mut Tern, parent: NodeId, form: &Form) -> bool {
	match form {
		Form::CreateBranch { at } => {
			input(
				app,
				parent,
				F::Name,
				&tr!("git.dialog.branch_name"),
				&tr!("git.dialog.feature_my_change"),
				"",
			);
			if crate::view::phone::on(app) {
				phone_branch_extras(app, parent, at.as_deref());
			}
			false
		},
		Form::RenameBranch { name } => {
			input(app, parent, F::Name, &tr!("git.dialog.new_name"), "", name);
			false
		},
		Form::CreateTag { .. } => {
			input(app, parent, F::Name, &tr!("git.dialog.tag_name"), "v1.0.0", "");
			textarea(
				app,
				parent,
				F::Message,
				&tr!("git.dialog.message"),
				&tr!("git.dialog.optional_makes_an_annotated_tag"),
				"",
			);
			true
		},
		Form::EditMessage { summary, body } => {
			let node = input(
				app,
				parent,
				F::Summary,
				&tr!("git.dialog.summary"),
				&tr!("git.dialog.describe_the_change"),
				summary,
			);
			let ui = &mut app.ui;
			let field = ui.closest(node, ".dlg-field").unwrap_or(parent);
			let lbl = ui.children(field).first().copied().unwrap_or(field);
			let counter = ui!(ui, lbl => <span class="dlg-count"/>).root;
			app.git.dialog.counter = Some(counter);
			textarea(
				app,
				parent,
				F::Body,
				&tr!("git.dialog.description"),
				&tr!("git.dialog.why_and_anything_reviewers_should_know"),
				body,
			);
			true
		},
		Form::AddRemote => {
			remote_fields(app, parent);
			false
		},
		Form::InitRepo => {
			let source = host_source(app);
			picker(app, parent, F::Path, &tr!("git.dialog.folder"), "~/", Kind::Dir, source);
			false
		},
		Form::Clone if crate::view::phone::on(app) => {
			phone_clone_fields(app, parent);
			false
		},
		Form::Clone => {
			input(
				app,
				parent,
				F::Url,
				&tr!("git.dialog.repository_url"),
				"https://github.com/owner/repo.git",
				"",
			);
			let start = start_dir(app);
			let source = host_source(app);
			picker(app, parent, F::Dest, &tr!("git.dialog.clone_into"), &start, Kind::Dir, source);
			false
		},
		Form::SavePatch { id } => {
			let file = format!("~/{}", patch_file(short(id), &subject_of(app, id)));
			picker(app, parent, F::Path, &tr!("git.dialog.save_to"), &file, Kind::File, Source::Local);
			false
		},
		Form::SaveChanges { path, .. } => {
			let file = format!("~/{}.patch", super::fmt::split_path(path).1);
			picker(app, parent, F::Path, &tr!("git.dialog.save_to"), &file, Kind::File, Source::Local);
			false
		},
		Form::Stash => {
			let head = head_label(app);
			input(
				app,
				parent,
				F::Message,
				&tr!("git.dialog.message"),
				&tr!("git.dialog.wip_on_head", head = stencil_i18n::Arg::display(&head)),
				"",
			);
			false
		},
		Form::AiStage => {
			textarea(
				app,
				parent,
				F::Message,
				&tr!("git.dialog.what_should_be_staged"),
				&tr!("git.dialog.e_g_the_login_redirect_fix"),
				"",
			);
			true
		},
		Form::Confirm { .. } | Form::DiscardRows => false,
	}
}

/// The phone's New branch extras under the name: prefix chips from the
/// existing branch folders (a tap puts the prefix in front of the name) and
/// Clear, the commit it starts at, and a remembered “Check out after
/// creating” switch.
fn phone_branch_extras(app: &mut Tern, parent: NodeId, at: Option<&str>) {
	let (prefixes, start) = match repo(app) {
		Some(r) => {
			let mut p: Vec<String> = r
				.snap
				.branches
				.iter()
				.filter(|b| b.remote.is_none())
				.filter_map(|b| b.name.split_once('/').map(|(f, _)| format!("{f}/")))
				.collect();
			p.sort();
			p.dedup();
			let at = at
				.map(str::to_owned)
				.or_else(|| r.snap.head.oid().map(str::to_owned));
			(p, at)
		},
		None => (Vec::new(), None),
	};
	let start = start.map_or_default(|id| commit_line(app, &id));
	let on = !app.git.dialog.no_checkout;
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<div class="gp-fx">
			<div ref=chips class="gp-fchips"/>
			<div class="dlg-lbl">{tr!("git.dialog.starts_at")}</div>
			<div class="gp-fcard">
				<div class="gp-frow"><i:commit/><span>{start}</span></div>
				<button ref=sw class="gp-frow gp-fsw" role="switch"
					aria-checked={if on { "true" } else { "false" }}>
					<span>{tr!("git.dialog.check_out_after_creating")}</span><span class="ps-sw" aria-hidden="true"><i/></span>
				</button>
			</div>
		</div>
	);
	for prefix in prefixes.into_iter().map(Some).chain([None]) {
		let label = prefix
			.clone()
			.unwrap_or_else(|| tr!("git.dialog.clear").into_owned());
		let chip = ui!(ui, r.chips => <button class="gp-fchip tp-press tp-btn">{label}</button>).root;
		ui.on(chip, EventKind::Click, move |app: &mut Tern, _| {
			let Some(node) = field(app, F::Name) else {
				return;
			};
			let text = app.ui.input_value(node).to_owned();
			let leaf = text
				.rsplit_once('/')
				.map_or(text.as_str(), |(_, l)| l)
				.to_owned();
			let next = match &prefix {
				Some(p) => format!("{p}{leaf}"),
				None => String::new(),
			};
			app.ui.set_input_value(node, &next);
			stencil_kit::focus::focus(&mut app.ui, node);
			crate::view::touch::haptic(app, crate::view::touch::Haptic::Selection);
			revalidate(app);
		});
	}
	ui.on(r.sw, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		let off = !app.git.dialog.no_checkout;
		app.git.dialog.no_checkout = off;
		app.ui
			.set_attr(ev.current, "aria-checked", if off { "false" } else { "true" });
		crate::view::touch::haptic(app, crate::view::touch::Haptic::Selection);
	});
}

/// Add Remote: the provider strip, its Name, then the provider's fields and
/// the resolved URL.
fn remote_fields(app: &mut Tern, parent: NodeId) {
	provider_strip(app, parent);
	let name = drafted(app, F::Name, "");
	input(app, parent, F::Name, &tr!("git.dialog.name"), "origin", &name);
	provider_fields(app, parent, false);
}

/// The phone's Clone (git-repo-11): the provider strip, the provider's
/// fields and the resolved URL, then Clone into: a row naming the folder
/// that opens the folder picker sheet ([`super::folders`]).
fn phone_clone_fields(app: &mut Tern, parent: NodeId) {
	provider_strip(app, parent);
	provider_fields(app, parent, true);
	let dest = drafted(app, F::Dest, &start_dir(app));
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<div class="dlg-field">
			<div class="dlg-lbl">{tr!("git.dialog.clone_into")}</div>
			<button ref=row class="gp-fcard gp-into tp-press tp-btn">
				<span class="gp-into-ic"><i:folder/></span>
				<span ref=path class="gp-into-p"/>
				<span class="gp-into-c">{tr!("git.dialog.change")}<i:chev-r/></span>
			</button>
			<input ref=input class="gp-into-in" tabindex="-1" aria-hidden="true"/>
		</div>
	);
	ui.set_input_value(r.input, &dest);
	ui.on(r.row, EventKind::Click, |app: &mut Tern, _| {
		let Some(input) = field(app, F::Dest) else {
			return;
		};
		let (dir, _) = pathpick::split(app.ui.input_value(input));
		let pick = |app: &mut Tern, dir: String| {
			let Some(input) = field(app, F::Dest) else {
				return;
			};
			let (_, leaf) = pathpick::split(app.ui.input_value(input));
			app.ui.set_input_value(input, &format!("{dir}{leaf}"));
			if !app.git.dialog.dest_touched {
				derive_dest(app);
			}
			revalidate(app);
		};
		super::folders::open(app, host_source(app), &dir, pick);
	});
	app.git.dialog.fields.push((F::Dest, r.input));
	app.git.dialog.into = Some(r.path);
}

/// Add Remote's and the phone Clone's provider strip: URL, GitHub, Gitea.
fn provider_strip(app: &mut Tern, parent: NodeId) {
	let current = app.git.dialog.provider;
	let ui = &mut app.ui;
	let strip = ui!(ui, parent => <div class="dlg-seg" role="tablist" aria-label={tr!("git.dialog.provider")}/>).root;
	for provider in Provider::ALL {
		let icon = match provider {
			Provider::Url => Icon::Link,
			Provider::GitHub => Icon::Globe,
			Provider::Gitea => Icon::Box,
		};
		ui!(ui, strip =>
			<button class:on={provider == current} role="tab" aria-selected={if provider == current { "true" } else { "false" }}
				on:click={move |app: &mut Tern, _| switch_provider(app, provider)}>{icon}{provider.label()}</button>
		);
	}
	stencil_kit::focus::roving(ui, strip, stencil_kit::focus::Axis::Row);
}

/// The chosen provider's fields and, for GitHub and Gitea, the URL they
/// resolve to: a fetch and push URL for a remote, one URL for a `clone`.
fn provider_fields(app: &mut Tern, parent: NodeId, clone: bool) {
	let current = app.git.dialog.provider;
	match current {
		Provider::Url if clone => {
			let url = drafted(app, F::Url, "");
			let placeholder = "https://github.com/owner/repo.git";
			input(app, parent, F::Url, &tr!("git.dialog.repository_url"), placeholder, &url);
		},
		Provider::Url => {
			let url = drafted(app, F::Url, "");
			input(
				app,
				parent,
				F::Url,
				&tr!("git.dialog.fetch_url"),
				"https://host/owner/repo.git",
				&url,
			);
			let push = drafted(app, F::PushUrl, "");
			input(
				app,
				parent,
				F::PushUrl,
				&tr!("git.dialog.push_url"),
				&tr!("git.dialog.optional_same_as_fetch"),
				&push,
			);
		},
		Provider::GitHub => {
			let slug = drafted(app, F::Slug, "");
			input(app, parent, F::Slug, &tr!("git.dialog.repository"), "owner/repo", &slug);
		},
		Provider::Gitea => {
			let host = drafted(app, F::Host, "");
			input(app, parent, F::Host, &tr!("git.dialog.host"), "https://gitea.example.com", &host);
			let slug = drafted(app, F::Slug, "");
			input(app, parent, F::Slug, &tr!("git.dialog.repository"), "owner/repo", &slug);
		},
	}
	if current != Provider::Url {
		let ui = &mut app.ui;
		let preview = ui!(ui, parent => <div class="dlg-preview"><i:link/><span ref=text/></div>);
		app.git.dialog.preview = Some(preview.text);
	}
}

/// The URL GitHub's or Gitea's fields name (`None` for URL, which has its
/// own fields), or what to fix.
fn provider_url(app: &Tern) -> Option<Result<String, Problem>> {
	Some(match app.git.dialog.provider {
		Provider::Url => return None,
		Provider::GitHub => {
			let slug = value(app, F::Slug);
			if slug.is_empty() {
				return Some(Err(blank(tr!("git.dialog.enter_owner_repo"))));
			}
			github_url(&slug).ok_or_else(|| bad(tr!("git.dialog.use_the_owner_repo_form")))
		},
		Provider::Gitea => {
			let (host, slug) = (value(app, F::Host), value(app, F::Slug));
			if host.is_empty() {
				return Some(Err(blank(tr!("git.dialog.enter_the_gitea_host"))));
			}
			if slug.is_empty() {
				return Some(Err(blank(tr!("git.dialog.enter_owner_repo"))));
			}
			gitea_url(&host, &slug).ok_or_else(|| bad(tr!("git.dialog.use_the_owner_repo_form")))
		},
	})
}

/// Switches Add Remote's provider, keeping what was typed.
fn switch_provider(app: &mut Tern, provider: Provider) {
	if app.git.dialog.provider == provider {
		return;
	}
	app.git.dialog.draft = app
		.git
		.dialog
		.fields
		.iter()
		.map(|&(f, node)| (f, app.ui.input_value(node).to_owned()))
		.collect();
	app.git.dialog.provider = provider;
	let on_strip = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, ".dlg-seg").is_some());
	build(app);
	// Arrowing along the strip rebuilt the card: focus stays on the strip.
	if on_strip {
		let card = app.git.dialog.card;
		let chosen = stencil_kit::focus::focusables(&mut app.ui, card)
			.into_iter()
			.find(|&n| app.ui.closest(n, ".dlg-seg").is_some());
		if let Some(tab) = chosen {
			stencil_kit::focus::focus(&mut app.ui, tab);
		}
	}
}

/// A labeled single-line field.
fn input(
	app: &mut Tern,
	parent: NodeId,
	f: F,
	label: &str,
	placeholder: &str,
	value: &str,
) -> NodeId {
	let optional = matches!(f, F::PushUrl | F::Message);
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<div class="dlg-field">
			<div class="dlg-lbl">{label.to_owned()}if optional { <em>{tr!("git.dialog.optional")}</em> }</div>
		</div>
	);
	let field = TextField::default()
		.value(value)
		.placeholder(placeholder)
		.label(label)
		.on_input(move |app: &mut Tern, _| changed(app, f))
		.mount(ui, r.root);
	ui.add_class(field.root, "dlg-in");
	app.git.dialog.fields.push((f, field.input));
	field.input
}

/// A labeled multi-line field.
fn textarea(
	app: &mut Tern,
	parent: NodeId,
	f: F,
	label: &str,
	placeholder: &str,
	value: &str,
) -> NodeId {
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<div class="dlg-field"><div class="dlg-lbl">{label.to_owned()}</div></div>
	);
	let area = TextArea::default()
		.value(value)
		.placeholder(placeholder)
		.label(label)
		.spellcheck(false)
		.min_rows(4)
		.max_rows(10)
		.submit_policy(SubmitPolicy::Never)
		.on_input(move |app: &mut Tern, _| changed(app, f))
		.mount(ui, r.root);
	ui.add_class(area.root, "dlg-in");
	ui.add_class(area.input, "dlg-area");
	app.git.dialog.fields.push((f, area.input));
	area.input
}

/// The host the form makes repositories on: its repository's (or pane's).
fn host(app: &Tern) -> HostId {
	app.git
		.dialog
		.origin
		.as_ref()
		.map_or(LOCAL, |o| o.root.host)
}

/// Where the form's new repositories' folders are listed: its host's.
fn host_source(app: &Tern) -> Source {
	app.session.source_on(host(app))
}

/// The home directory paths on the form's host start at: this user's here,
/// `~` (expanded there) on a remote host.
fn host_home(app: &Tern) -> PathBuf {
	if on_this_machine(host(app)) {
		crate::session::home_dir()
	} else {
		PathBuf::from("~")
	}
}

/// A labeled path picker (list kept open under the field) listing
/// `source`'s folders.
fn picker(
	app: &mut Tern,
	parent: NodeId,
	f: F,
	label: &str,
	value: &str,
	kind: Kind,
	source: Source,
) {
	let ui = &mut app.ui;
	let field =
		ui!(ui, parent => <div class="dlg-field"><div class="dlg-lbl">{label.to_owned()}</div></div>)
			.root;
	let placeholder = if kind == Kind::Dir {
		"~/path/to/folder"
	} else {
		"~/path/to/file"
	};
	let opts =
		pathpick::Opts { value, placeholder, kind, inline: true, source, on_change: Rc::new(picked) };
	let picker = pathpick::mount(app, field, &opts);
	app.git.dialog.fields.push((f, picker.input));
	app.git.dialog.pickers.push(picker);
}

/// A picker's text changed (the user edited or completed it).
fn picked(app: &mut Tern, _text: &str) {
	app.git.dialog.dest_touched = true;
	revalidate(app);
}

/// A text field changed.
fn changed(app: &mut Tern, f: F) {
	// On the phone a ref name fixes itself as it is typed: a space types a
	// dash.
	let naming = matches!(
		app.git.dialog.form,
		Some(Form::CreateBranch { .. } | Form::RenameBranch { .. } | Form::CreateTag { .. })
	);
	if f == F::Name
		&& naming
		&& crate::view::phone::on(app)
		&& let Some(node) = field(app, F::Name)
	{
		let text = app.ui.input_value(node).to_owned();
		if text.contains(' ') {
			app.ui.set_input_value(node, &text.replace(' ', "-"));
		}
	}
	app.git.dialog.edited = Some(f);
	let d = &app.git.dialog;
	if matches!(f, F::Url | F::Slug | F::Host)
		&& matches!(d.form, Some(Form::Clone))
		&& !d.dest_touched
	{
		derive_dest(app);
	}
	revalidate(app);
}

/// Clone: points the destination at `<parent>/<repo name>` for the typed
/// URL, or the one GitHub's or Gitea's fields resolve to (until the user
/// edits the destination).
fn derive_dest(app: &mut Tern) {
	let Some(dest) = field(app, F::Dest) else {
		return;
	};
	let url = match provider_url(app) {
		Some(url) => url.unwrap_or_default(),
		None => value(app, F::Url),
	};
	let (parent, _) = pathpick::split(app.ui.input_value(dest));
	let text = repo_name(&url).map_or_else(|| parent.clone(), |name| format!("{parent}{name}"));
	app.ui.set_input_value(dest, &text);
	pathpick::refresh(app, dest);
}

/// The node of field `f`.
fn field(app: &Tern, f: F) -> Option<NodeId> {
	app.git
		.dialog
		.fields
		.iter()
		.find(|(g, _)| *g == f)
		.map(|(_, n)| *n)
}

/// The trimmed text of field `f` (empty when absent).
fn value(app: &Tern, f: F) -> String {
	field(app, f).map_or_default(|n| app.ui.input_value(n).trim().to_owned())
}

// ------------------------------------------------------------- validation

/// What a valid form does.
enum Submit {
	/// Run a git operation in the form's repository.
	Op(Op),
	/// `git init` this directory (on its host).
	Init(Place),
	/// Clone the URL into the directory (on its host).
	Clone(String, Place),
	/// Discard the picked diff rows.
	DiscardRows,
	/// Start AI staging with this instruction.
	AiStage(String),
}

/// Why a form cannot submit.
struct Problem {
	/// What to fix.
	text:  String,
	/// A required value is missing (shown only after a submit attempt).
	blank: bool,
}

/// A missing required value.
fn blank(text: impl Into<String>) -> Problem {
	Problem { text: text.into(), blank: true }
}

/// An invalid value.
fn bad(text: impl Into<String>) -> Problem {
	Problem { text: text.into(), blank: false }
}

/// Validates the open form.
fn check(app: &Tern) -> Result<Submit, Problem> {
	let Some(form) = &app.git.dialog.form else {
		return Err(blank(""));
	};
	let repo = repo(app);
	let local_exists = |name: &str| {
		repo.is_some_and(|r| {
			r.snap
				.branches
				.iter()
				.any(|b| b.remote.is_none() && b.name == name)
		})
	};
	let home = Some(crate::session::home_dir());
	let here = on_this_machine(host(app));
	let host_path = |f: F| pathpick::expand(&value(app, f), Some(&host_home(app)));
	match form {
		Form::CreateBranch { at } => {
			let name = value(app, F::Name);
			ref_name(&name, &tr!("git.dialog.name_the_branch"))?;
			if local_exists(&name) {
				return Err(bad(tr!("git.dialog.a_branch_named_name_already_exists", name = &name)));
			}
			Ok(Submit::Op(Op::CreateBranch { name, at: at.clone() }))
		},
		Form::RenameBranch { name: from } => {
			let to = value(app, F::Name);
			ref_name(&to, &tr!("git.dialog.enter_the_new_name"))?;
			if to == *from {
				return Err(blank(tr!("git.dialog.enter_a_different_name")));
			}
			if local_exists(&to) {
				return Err(bad(tr!("git.dialog.a_branch_named_to_already_exists", to = &to)));
			}
			Ok(Submit::Op(Op::RenameBranch { from: from.clone(), to }))
		},
		Form::CreateTag { at } => {
			let name = value(app, F::Name);
			ref_name(&name, &tr!("git.dialog.name_the_tag"))?;
			if repo.is_some_and(|r| r.snap.tags.iter().any(|t| t.name == name)) {
				return Err(bad(tr!("git.dialog.a_tag_named_name_already_exists", name = &name)));
			}
			let message = value(app, F::Message);
			let message = (!message.is_empty()).then_some(message);
			Ok(Submit::Op(Op::CreateTag { name, at: at.clone(), message }))
		},
		Form::EditMessage { .. } => {
			let summary = value(app, F::Summary);
			if summary.is_empty() {
				return Err(blank(tr!("git.dialog.write_a_summary")));
			}
			let body =
				field(app, F::Body).map_or_default(|n| app.ui.input_value(n).trim_end().to_owned());
			Ok(Submit::Op(Op::Reword { summary, body }))
		},
		Form::AddRemote => {
			let name = value(app, F::Name);
			let name = if name.is_empty() {
				"origin".to_owned()
			} else {
				name
			};
			if let Some(problem) = ref_name_error(&name) {
				return Err(bad(problem));
			}
			if repo.is_some_and(|r| r.snap.remotes.iter().any(|x| x.name == name)) {
				return Err(bad(tr!("git.dialog.a_remote_named_name_already_exists", name = &name)));
			}
			let (url, push_url) = if let Some(url) = provider_url(app) {
				(url?, None)
			} else {
				let url = value(app, F::Url);
				if url.is_empty() {
					return Err(blank(tr!("git.dialog.enter_the_fetch_url")));
				}
				let push = value(app, F::PushUrl);
				if url.contains(char::is_whitespace) || push.contains(char::is_whitespace) {
					return Err(bad(tr!("git.dialog.urls_can_t_contain_spaces")));
				}
				(url, (!push.is_empty()).then_some(push))
			};
			Ok(Submit::Op(Op::AddRemote { name, url, push_url }))
		},
		Form::InitRepo => {
			if value(app, F::Path).is_empty() {
				return Err(blank(tr!("git.dialog.choose_a_folder")));
			}
			let dir = host_path(F::Path);
			// A remote host checks its own disk.
			if here && dir.is_file() {
				return Err(bad(tr!("git.dialog.that_is_a_file")));
			}
			if here && pathpick::is_repo(&dir) {
				return Err(bad(tr!("git.dialog.already_a_git_repository_open_it")));
			}
			Ok(Submit::Init(Place::new(host(app), dir)))
		},
		Form::Clone => {
			let url = match provider_url(app) {
				Some(url) => url?,
				None => value(app, F::Url),
			};
			if url.is_empty() {
				return Err(blank(tr!("git.dialog.enter_the_repository_url")));
			}
			if url.contains(char::is_whitespace) {
				return Err(bad(tr!("git.dialog.urls_can_t_contain_spaces")));
			}
			if value(app, F::Dest).is_empty() {
				return Err(blank(tr!("git.dialog.choose_where_to_clone")));
			}
			let dest = host_path(F::Dest);
			// A remote host refuses a non-empty destination itself.
			if here
				&& (dest.is_file() || std::fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_some()))
			{
				return Err(bad(tr!(
					"git.dialog.value_exists_and_is_not_empty",
					value = pathpick::tilde(&dest, home.as_deref())
				)));
			}
			Ok(Submit::Clone(url, Place::new(host(app), dest)))
		},
		Form::SavePatch { id } => {
			Ok(Submit::Op(Op::SavePatch { id: id.clone(), dest: patch_dest(app)? }))
		},
		Form::SaveChanges { scope, path } => Ok(Submit::Op(Op::SaveChanges {
			scope: scope.clone(),
			path:  path.clone(),
			dest:  patch_dest(app)?,
		})),
		Form::Stash => {
			let message = value(app, F::Message);
			Ok(Submit::Op(Op::Stash((!message.is_empty()).then_some(message))))
		},
		Form::Confirm { op, .. } => Ok(Submit::Op(op.clone())),
		Form::DiscardRows => Ok(Submit::DiscardRows),
		Form::AiStage => {
			let instruction = value(app, F::Message);
			if instruction.is_empty() {
				return Err(blank(tr!("git.dialog.describe_the_changes_to_stage")));
			}
			Ok(Submit::AiStage(instruction))
		},
	}
}

/// Checks a branch or tag name: missing (`missing` shown after a submit
/// attempt) or malformed.
fn ref_name(name: &str, missing: &str) -> Result<(), Problem> {
	if name.is_empty() {
		return Err(blank(missing));
	}
	ref_name_error(name).map_or(Ok(()), |problem| Err(bad(problem)))
}

/// Why `name` is not a valid branch, tag or remote name (`git
/// check-ref-format` rules), or `None` when it is.
pub fn ref_name_error(name: &str) -> Option<std::borrow::Cow<'static, str>> {
	if name.is_empty() {
		return Some(tr!("git.dialog.enter_a_name"));
	}
	if name.chars().any(char::is_whitespace) {
		return Some(tr!("git.dialog.names_can_t_contain_spaces"));
	}
	if name
		.chars()
		.any(|c| c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
	{
		return Some(tr!("git.dialog.names_can_t_contain_or"));
	}
	if name.starts_with('-') {
		return Some(tr!("git.dialog.names_can_t_start_with"));
	}
	if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
		return Some(tr!("git.dialog.slashes_only_go_between_words"));
	}
	if name.contains("..") {
		return Some(tr!("git.dialog.names_can_t_contain"));
	}
	if name == "@" || name.contains("@{") {
		return Some(tr!("git.dialog.names_can_t_contain_2", token = "@{").into());
	}
	if name.ends_with('.') {
		return Some(tr!("git.dialog.names_can_t_end_with"));
	}
	if name.split('/').any(|part| part.starts_with('.')) {
		return Some(tr!("git.dialog.parts_can_t_start_with"));
	}
	// Git rejects exactly `.lock` (case-sensitive), not a file extension.
	#[expect(
		clippy::case_sensitive_file_extension_comparisons,
		reason = "git's rule is case-sensitive"
	)]
	let locked = name.split('/').any(|part| part.ends_with(".lock"));
	if locked {
		return Some(tr!("git.dialog.parts_can_t_end_with_lock"));
	}
	None
}

/// `<host>/<owner>/<repo>.git` for an `owner/repo` slug (a full URL passes
/// through with `.git`), or `None` without an owner.
pub fn hosted_url(host: &str, slug: &str) -> Option<String> {
	let slug = slug.trim().trim_matches('/');
	if slug.is_empty() {
		return None;
	}
	if slug.contains("://") || slug.starts_with("git@") {
		return Some(format!("{}.git", slug.trim_end_matches(".git")));
	}
	let (owner, repo) = slug.split_once('/')?;
	if owner.is_empty() || repo.is_empty() || slug.contains(char::is_whitespace) {
		return None;
	}
	Some(format!("{}/{}.git", host.trim_end_matches('/'), slug.trim_end_matches(".git")))
}

/// The GitHub HTTPS URL for `owner/repo`.
pub fn github_url(slug: &str) -> Option<String> {
	hosted_url("https://github.com", slug)
}

/// The Gitea URL for `owner/repo` on `host` (HTTPS when no scheme is given).
pub fn gitea_url(host: &str, slug: &str) -> Option<String> {
	let host = host.trim().trim_end_matches('/');
	if host.is_empty() {
		return None;
	}
	let host = if host.contains("://") {
		host.to_owned()
	} else {
		format!("https://{host}")
	};
	hosted_url(&host, slug)
}

/// The directory name a clone of `url` gets (`…/owner/repo.git` → `repo`).
pub fn repo_name(url: &str) -> Option<String> {
	let url = url.trim().trim_end_matches('/');
	let url = url
		.strip_suffix(".git")
		.unwrap_or(url)
		.trim_end_matches('/');
	let name = url.rsplit(['/', ':']).next()?;
	(!name.is_empty() && !url.ends_with(':')).then(|| name.to_owned())
}

/// A file-name slug of a commit subject: lowercase ASCII letters and
/// digits, runs of anything else as one `-`, at most 52 characters.
pub fn patch_slug(subject: &str) -> String {
	let mut slug = String::new();
	for c in subject.chars() {
		if c.is_ascii_alphanumeric() {
			slug.push(c.to_ascii_lowercase());
		} else if !slug.is_empty() && !slug.ends_with('-') {
			slug.push('-');
		}
		if slug.len() >= 52 {
			break;
		}
	}
	slug.trim_end_matches('-').to_owned()
}

/// The patch file the Save patch forms' path field names, on this machine.
fn patch_dest(app: &Tern) -> Result<PathBuf, Problem> {
	let text = value(app, F::Path);
	if text.is_empty() || text.ends_with('/') {
		return Err(blank(tr!("git.dialog.name_the_patch_file")));
	}
	let dest = pathpick::expand(&text, Some(&crate::session::home_dir()));
	if dest.is_dir() {
		return Err(bad(tr!("git.dialog.that_is_a_folder_name_a")));
	}
	if !dest.parent().is_some_and(Path::is_dir) {
		return Err(bad(tr!("git.dialog.the_folder_does_not_exist")));
	}
	Ok(dest)
}

/// The default patch file name for commit `short` with `subject`.
pub fn patch_file(short: &str, subject: &str) -> String {
	let slug = patch_slug(subject);
	if slug.is_empty() {
		format!("{short}.patch")
	} else {
		format!("{short}-{slug}.patch")
	}
}

/// Shows the current problem (missing values only after a submit attempt),
/// dims the primary button, updates the counter and URL preview.
fn revalidate(app: &mut Tern) {
	if app.git.dialog.root.is_none() {
		return;
	}
	let result = check(app);
	let shown = match &result {
		Ok(_) => None,
		Err(p) if p.blank && !app.git.dialog.tried => None,
		Err(p) => Some(p.text.clone()),
	};
	if let Some(counter) = app.git.dialog.counter {
		let n = value(app, F::Summary).chars().count();
		app.ui.set_text(counter, &format!("{n}/72"));
		app.ui.toggle_class(counter, "over", n > 72);
	}
	if let Some(preview) = app.git.dialog.preview {
		let url = match app.git.dialog.provider {
			Provider::Url => None,
			Provider::GitHub => github_url(&value(app, F::Slug)),
			Provider::Gitea => gitea_url(&value(app, F::Host), &value(app, F::Slug)),
		};
		let empty = url.is_none();
		app.ui.set_text(
			preview,
			&url.unwrap_or_else(|| tr!("git.dialog.the_resolved_url_shows_here").into_owned()),
		);
		if let Some(line) = app.ui.closest(preview, ".dlg-preview") {
			app.ui.toggle_class(line, "empty", empty);
		}
	}
	if let Some(into) = app.git.dialog.into {
		let dest = value(app, F::Dest);
		app.ui.set_text(into, &dest);
	}
	// The message shows under the field it is about (the one last typed
	// in, else the first), its frame ringed --bad; a form without text
	// fields keeps the kit's banner.
	let d = &mut app.git.dialog;
	let (handle, primary, old) = (d.handle, d.primary, d.error.take());
	let target = d.edited.or_else(|| d.fields.first().map(|&(f, _)| f));
	let input = target.and_then(|t| d.fields.iter().find(|&&(f, _)| f == t).map(|&(_, n)| n));
	let frames: Vec<NodeId> = d.fields.iter().map(|&(_, n)| n).collect();
	let ui = &mut app.ui;
	if let Some(old) = old.filter(|&n| ui.contains(n)) {
		ui.remove(old);
	}
	for n in frames {
		if let Some(frame) = ui.closest(n, ".dlg-in") {
			ui.remove_class(frame, "bad");
		}
	}
	let slot = input.and_then(|i| ui.closest(i, ".dlg-field").map(|s| (i, s)));
	let mut error = None;
	match (shown, slot) {
		(Some(text), Some((input, slot))) => {
			if let Some(handle) = handle {
				handle.set_error(ui, None);
			}
			error = Some(ui!(ui, slot => <div class="dlg-err" role="alert">{text}</div>).root);
			if let Some(frame) = ui.closest(input, ".dlg-in") {
				ui.add_class(frame, "bad");
			}
		},
		(shown, _) => {
			if let Some(handle) = handle {
				handle.set_error(ui, shown.as_deref());
			}
		},
	}
	ui.toggle_class(primary, "dim", result.is_err());
	app.git.dialog.error = error;
}

// ---------------------------------------------------------------- actions

/// Submits the form: acts and closes, or shows why not.
fn submit(app: &mut Tern) {
	app.git.dialog.tried = true;
	let checked = check(app);
	let Some(origin) = app.git.dialog.origin.clone() else {
		return;
	};
	let Ok(submit) = checked else {
		revalidate(app);
		shake(app);
		return;
	};
	let checkout_too = crate::view::phone::on(app) && !app.git.dialog.no_checkout;
	close(app);
	match submit {
		Submit::Op(Op::CreateBranch { name, at }) if checkout_too => {
			super::run(app, &origin, Op::CreateBranch { name: name.clone(), at });
			super::run(app, &origin, Op::Checkout(name));
			crate::view::touch::haptic(app, crate::view::touch::Haptic::Success);
		},
		Submit::Op(op) => super::run(app, &origin, op),
		Submit::Init(dir) => app.session.repos.init(dir),
		Submit::Clone(url, dest) => app.session.repos.clone_repo(url, dest),
		Submit::DiscardRows => app
			.session
			.repos
			.with(&origin.root, |repo, notes| repo.apply_rows(RowAction::Discard, notes)),
		Submit::AiStage(instruction) => app.session.repos.ai_stage(&origin.root, &instruction),
	}
	app.render();
}

/// Nudges the card sideways (a submit that cannot go through).
fn shake(app: &mut Tern) {
	let card = app.git.dialog.card;
	app.ui.remove_class(card, "shake");
	app.ui.add_class(card, "shake");
	app.ui.after(420.0, move |app: &mut Tern| {
		if app.ui.contains(card) {
			app.ui.remove_class(card, "shake");
		}
	});
}

/// Enter submits (⌘Enter in a multi-line field), Esc cancels.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let cmd = ev.mods.primary || ev.mods.secondary;
	match ev.key {
		Some(Key::Enter) if !cmd => {
			if app.ui.closest(ev.target, "textarea").is_some() {
				return;
			}
			submit(app);
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

#[cfg(test)]
mod tests {
	use super::{
		gitea_url, github_url, hosted_url, patch_file, patch_slug, ref_name_error, repo_name,
	};

	#[test]
	fn github_and_gitea_urls_from_slugs() {
		assert_eq!(
			github_url("rust-lang/rust").as_deref(),
			Some("https://github.com/rust-lang/rust.git")
		);
		assert_eq!(
			github_url(" /owner/repo.git/ ").as_deref(),
			Some("https://github.com/owner/repo.git")
		);
		assert_eq!(github_url("owner"), None, "needs owner/repo");
		assert_eq!(github_url("owner/"), None);
		assert_eq!(github_url(""), None);
		assert_eq!(
			github_url("git@github.com:owner/repo").as_deref(),
			Some("git@github.com:owner/repo.git"),
			"full URLs pass through"
		);
		assert_eq!(
			gitea_url("gitea.example.com", "team/app").as_deref(),
			Some("https://gitea.example.com/team/app.git")
		);
		assert_eq!(
			gitea_url("http://git.local:3000/", "a/b").as_deref(),
			Some("http://git.local:3000/a/b.git")
		);
		assert_eq!(gitea_url("  ", "a/b"), None);
		assert_eq!(hosted_url("https://h", "a b/c"), None, "no spaces");
	}

	#[test]
	fn branch_names_follow_check_ref_format() {
		for ok in ["main", "feature/login", "fix-12", "v1.2.0", "user/ada/wip", "a.b"] {
			assert_eq!(ref_name_error(ok), None, "{ok}");
		}
		for bad in [
			"",
			"my branch",
			"tab\there",
			"-lead",
			"/lead",
			"trail/",
			"a//b",
			"a..b",
			"a~1",
			"a^",
			"a:b",
			"what?",
			"st*r",
			"br[",
			"back\\slash",
			"@",
			"a@{1}",
			"end.",
			".hidden",
			"x/.dot",
			"x.lock",
			"a.lock/b",
		] {
			assert!(ref_name_error(bad).is_some(), "{bad:?} should be rejected");
		}
		assert_eq!(ref_name_error("my branch").as_deref(), Some("Names can't contain spaces"));
	}

	#[test]
	fn clone_directory_names() {
		assert_eq!(repo_name("https://github.com/owner/repo.git").as_deref(), Some("repo"));
		assert_eq!(repo_name("https://github.com/owner/repo/").as_deref(), Some("repo"));
		assert_eq!(repo_name("git@github.com:owner/tool.git").as_deref(), Some("tool"));
		assert_eq!(repo_name("git@host:solo").as_deref(), Some("solo"));
		assert_eq!(repo_name("/srv/git/project/.git").as_deref(), Some("project"));
		assert_eq!(repo_name(""), None);
		assert_eq!(repo_name("git@host:"), None);
	}

	#[test]
	fn patch_file_names_slug_the_subject() {
		assert_eq!(
			patch_slug("Fix: crash when opening repo (#12)"),
			"fix-crash-when-opening-repo-12"
		);
		assert_eq!(patch_slug("  --Leading and trailing!!  "), "leading-and-trailing");
		assert_eq!(patch_slug("Ünïcode ✨ only"), "n-code-only");
		assert_eq!(patch_slug("日本語"), "");
		let long = patch_slug(&"word ".repeat(30));
		assert!(long.len() <= 52 && !long.ends_with('-'), "{long}");
		assert_eq!(patch_file("2c109ef", "Add remote form"), "2c109ef-add-remote-form.patch");
		assert_eq!(patch_file("2c109ef", "!!!"), "2c109ef.patch");
	}
}
