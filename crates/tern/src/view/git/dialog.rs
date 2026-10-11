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
	model::{Head, Oid, short},
	ops::Op,
	repo::{RepoSession, RowAction},
	repos::Place,
};
use stencil_icons::Icon;
use stencil_ui::{Event, Key, NodeId, ui};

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
	/// The error line.
	error:              NodeId,
	/// The resolved-URL line (Add Remote).
	preview:            Option<NodeId>,
	/// The subject length counter (Edit Message).
	counter:            Option<NodeId>,
	/// The primary button.
	primary:            NodeId,
	/// Add Remote's provider.
	provider:           Provider,
	/// Values carried across a rebuild (provider switch).
	draft:              Vec<(F, String)>,
	/// The user edited the clone destination (stop deriving it).
	dest_touched:       bool,
	/// A submit was attempted (missing values now show).
	tried:              bool,
	/// Path pickers in the form.
	pub(super) pickers: Vec<Picker>,
	/// What held focus when the dialog opened (it returns there on close).
	prior:              Option<NodeId>,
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
	d.counter = None;
	let prior = d.prior.take();
	if let Some(root) = d.root.take()
		&& app.ui.contains(root)
	{
		app.ui.remove(root);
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
		.map_or_else(String::new, head_name);
	let form = match name {
		"branch" => Form::CreateBranch { at: Some(id) },
		"rename" => Form::RenameBranch { name: branch },
		"tag" => Form::CreateTag { at: id },
		"message" => {
			Form::EditMessage { summary: subject, body: String::from("Explain the why here.") }
		},
		"remote" | "remote-url" => Form::AddRemote,
		"init" => Form::InitRepo,
		"clone" => Form::Clone,
		"patch" => Form::SavePatch { id },
		"stash" => Form::Stash,
		"confirm" => Form::Confirm {
			title:  format!("Delete {branch}?"),
			body:   String::from(
				"The branch is removed locally; its commits stay reachable from other refs.",
			),
			action: String::from("Delete branch"),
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
	repo(app).map_or_else(String::new, head_name)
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
		.map(|dir| pathpick::tilde(dir, home.as_deref()))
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

/// The card's copy for `form`.
fn spec(app: &Tern, form: &Form) -> Spec {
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
				|| format!("From HEAD · {}", head_label(app)),
				|id| format!("At {}", commit_line(app, id)),
			);
			Spec {
				note: Some((Icon::Check, String::from("Checked out right after it is created."))),
				..base(Icon::Branch, "New branch", sub, "Create branch")
			}
		},
		Form::RenameBranch { name } => base(Icon::Pen, "Rename branch", name.clone(), "Rename"),
		Form::CreateTag { at } => {
			let signed = app.session.settings.git.sign_tags_by_default;
			Spec {
				note: signed.then(|| {
					(Icon::Lock, String::from("Signed with your GPG key (Preferences › Git)."))
				}),
				..base(Icon::Tag, "New tag", format!("At {}", commit_line(app, at)), "Create tag")
			}
		},
		Form::EditMessage { .. } => {
			let head = repo(app)
				.and_then(|r| r.snap.commits.first())
				.map(|c| short(&c.id).to_owned());
			Spec {
				note: Some((
					Icon::Info,
					String::from("Rewrites HEAD; pushed history needs a force push."),
				)),
				..base(
					Icon::Message,
					"Edit commit message",
					format!("HEAD · {}", head.unwrap_or_default()),
					"Save message",
				)
			}
		},
		Form::AddRemote => {
			let name = repo(app).map_or_default(|r| r.snap.name.clone());
			base(Icon::Globe, "Add remote", name, "Add remote")
		},
		Form::InitRepo => {
			let branch = app.session.settings.git.default_branch_name.clone();
			Spec {
				wide: true,
				note: Some((Icon::Info, String::from("Missing folders are created."))),
				..base(
					Icon::Plus,
					"Create repository",
					format!("git init · first branch {branch}"),
					"Create",
				)
			}
		},
		Form::Clone => Spec {
			wide: true,
			..base(Icon::Download, "Clone repository", String::from("HTTPS or SSH"), "Clone")
		},
		Form::SavePatch { id } => {
			Spec { wide: true, ..base(Icon::File, "Save patch", commit_line(app, id), "Save") }
		},
		Form::Stash => {
			let n = repo(app).map_or(0, |r| r.snap.working.files.len());
			Spec {
				note: Some((Icon::Info, String::from("Untracked files are included."))),
				..base(
					Icon::Stash,
					"Stash changes",
					super::fmt::count(n, "changed file", "changed files"),
					"Stash",
				)
			}
		},
		Form::Confirm { title, body, action, danger, .. } => Spec {
			danger: *danger,
			body: Some(body.clone()),
			..base(if *danger { Icon::Warn } else { Icon::Info }, title, String::new(), action)
		},
		Form::AiStage => {
			let n = repo(app).map_or(0, |r| r.snap.working.unstaged().count());
			Spec {
				note: Some((
					Icon::Info,
					String::from(
						"Each hunk and new file is judged against your words; only clear matches are \
						 staged.",
					),
				)),
				..base(
					Icon::Wand,
					"Stage with AI",
					super::fmt::count(n, "unstaged file", "unstaged files"),
					"Stage matches",
				)
			}
		},
		Form::DiscardRows => {
			let (n, path) = repo(app)
				.and_then(|r| r.open.as_ref())
				.map_or_default(|o| (o.line_selection().len(), o.request.path.clone()));
			Spec {
				danger: true,
				body: Some(String::from("The picked lines are reverted in the working tree.")),
				..base(
					Icon::Trash,
					&format!("Discard {}?", super::fmt::count(n, "line", "lines")),
					path,
					"Discard",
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
	if let Some(root) = app.git.dialog.root.take()
		&& app.ui.contains(root)
	{
		app.ui.remove(root);
	}
	app.git.dialog.fields.clear();
	app.git.dialog.pickers.clear();
	app.git.dialog.preview = None;
	app.git.dialog.counter = None;
	let s = spec(app, &form);
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="dlg" on:pointerdown={backdrop} on:keydown={keydown}>
			<div ref=card class="dlg-card" class:wide={s.wide} class:danger={s.danger} tabindex="-1" role="dialog">
				<div class="dlg-head">
					<span class="dlg-ic">{s.icon}</span>
					<div class="dlg-ttl">
						<div class="t">{s.title.clone()}</div>
						if !s.sub.is_empty() { <div class="s">{s.sub.clone()}</div> }
					</div>
					<button class="icon-btn dlg-x" aria-label="Cancel" title="Cancel  esc"
						on:click={|app: &mut Tern, _| { close(app); app.render(); }}><i:x/></button>
				</div>
				<div ref=fields class="dlg-body"/>
				<div ref=error class="dlg-err"><i:warn/><span ref=error_text/></div>
				<div class="dlg-foot">
					<span ref=keys class="dlg-keys"/>
					<button class="btn sm quiet" on:click={|app: &mut Tern, _| { close(app); app.render(); }}>"Cancel"</button>
					<button ref=primary class="btn sm dlg-go" class:accent={!s.danger} class:bad={s.danger}
						on:click={|app: &mut Tern, _| submit(app)}>{s.action.clone()}</button>
				</div>
			</div>
		</div>
	);
	let _ = r.error_text;
	app.git.dialog.root = Some(r.root);
	app.git.dialog.card = r.card;
	app.git.dialog.error = r.error;
	app.git.dialog.primary = r.primary;
	let fields = r.fields;
	if let Some(text) = &s.body {
		ui!(ui, fields => <p class="dlg-text">{text.clone()}</p>);
	}
	let multiline = fill(app, fields, &form);
	if let Some((icon, text)) = s.note {
		let ui = &mut app.ui;
		ui!(ui, fields => <div class="dlg-note">{icon}<span>{text}</span></div>);
	}
	let ui = &mut app.ui;
	let keys = r.keys;
	if multiline {
		ui!(ui, keys => <span class="kbds"><span class="kbd">"⌘"</span><span class="kbd">"↵"</span></span>);
	} else {
		ui!(ui, keys => <span class="kbd">"↵"</span>);
	}
	ui!(ui, keys => <span>{s.action.to_lowercase()}</span>);
	ui!(ui, keys => <span class="kbd">"esc"</span>);
	ui!(ui, keys => <span>"cancel"</span>);
	stencil_kit::focus::contain(&mut app.ui, r.card);
	let first = app.git.dialog.fields.first().map(|(_, n)| *n);
	match first {
		Some(node) => stencil_kit::focus::focus(&mut app.ui, node),
		None => app.ui.focus(r.card),
	}
	revalidate(app);
}

/// Mounts `form`'s fields into `parent`; returns whether one is
/// multi-line (Enter breaks lines, ⌘Enter submits).
fn fill(app: &mut Tern, parent: NodeId, form: &Form) -> bool {
	match form {
		Form::CreateBranch { .. } => {
			input(app, parent, F::Name, "Branch name", "feature/my-change", "", true);
			false
		},
		Form::RenameBranch { name } => {
			input(app, parent, F::Name, "New name", "", name, true);
			false
		},
		Form::CreateTag { .. } => {
			input(app, parent, F::Name, "Tag name", "v1.0.0", "", true);
			textarea(app, parent, F::Message, "Message", "Optional: makes an annotated tag", "");
			true
		},
		Form::EditMessage { summary, body } => {
			let node =
				input(app, parent, F::Summary, "Summary", "Describe the change", summary, false);
			let ui = &mut app.ui;
			let field = ui.closest(node, ".dlg-field").unwrap_or(parent);
			let lbl = ui.children(field).first().copied().unwrap_or(field);
			let counter = ui!(ui, lbl => <span class="dlg-count mono"/>).root;
			app.git.dialog.counter = Some(counter);
			textarea(
				app,
				parent,
				F::Body,
				"Description",
				"Why, and anything reviewers should know",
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
			picker(app, parent, F::Path, "Folder", "~/", Kind::Dir, source);
			false
		},
		Form::Clone => {
			input(
				app,
				parent,
				F::Url,
				"Repository URL",
				"https://github.com/owner/repo.git",
				"",
				true,
			);
			let start = start_dir(app);
			let source = host_source(app);
			picker(app, parent, F::Dest, "Clone into", &start, Kind::Dir, source);
			false
		},
		Form::SavePatch { id } => {
			let file = format!("~/{}", patch_file(short(id), &subject_of(app, id)));
			picker(app, parent, F::Path, "Save to", &file, Kind::File, Source::Local);
			false
		},
		Form::Stash => {
			let head = head_label(app);
			input(app, parent, F::Message, "Message", &format!("WIP on {head}"), "", false);
			false
		},
		Form::AiStage => {
			textarea(
				app,
				parent,
				F::Message,
				"What should be staged?",
				"e.g. the login redirect fix and its tests",
				"",
			);
			true
		},
		Form::Confirm { .. } | Form::DiscardRows => false,
	}
}

/// Add Remote: the provider strip, then its fields and the resolved URL.
fn remote_fields(app: &mut Tern, parent: NodeId) {
	let current = app.git.dialog.provider;
	let ui = &mut app.ui;
	let strip = ui!(ui, parent => <div class="dlg-seg" role="tablist" aria-label="Provider"/>).root;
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
	let name = drafted(app, F::Name, "");
	input(app, parent, F::Name, "Name", "origin", &name, true);
	match current {
		Provider::Url => {
			let url = drafted(app, F::Url, "");
			input(app, parent, F::Url, "Fetch URL", "https://host/owner/repo.git", &url, true);
			let push = drafted(app, F::PushUrl, "");
			input(app, parent, F::PushUrl, "Push URL", "Optional: same as fetch", &push, true);
		},
		Provider::GitHub => {
			let slug = drafted(app, F::Slug, "");
			input(app, parent, F::Slug, "Repository", "owner/repo", &slug, true);
		},
		Provider::Gitea => {
			let host = drafted(app, F::Host, "");
			input(app, parent, F::Host, "Host", "https://gitea.example.com", &host, true);
			let slug = drafted(app, F::Slug, "");
			input(app, parent, F::Slug, "Repository", "owner/repo", &slug, true);
		},
	}
	if current != Provider::Url {
		let ui = &mut app.ui;
		let preview =
			ui!(ui, parent => <div class="dlg-preview mono"><i:link/><span ref=text/></div>);
		app.git.dialog.preview = Some(preview.text);
	}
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
	mono: bool,
) -> NodeId {
	let optional = matches!(f, F::PushUrl | F::Message);
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<div class="dlg-field">
			<div class="dlg-lbl">{label.to_owned()}if optional { <em>"optional"</em> }</div>
			<input ref=input class="dlg-in" class:mono={mono} aria-label={label.to_owned()} placeholder={placeholder.to_owned()} autocomplete="off" spellcheck="false"
				on:input={move |app: &mut Tern, _| changed(app, f)}/>
		</div>
	);
	ui.set_input_value(r.input, value);
	app.git.dialog.fields.push((f, r.input));
	r.input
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
		<div class="dlg-field">
			<div class="dlg-lbl">{label.to_owned()}</div>
			<textarea ref=input class="dlg-in dlg-area" aria-label={label.to_owned()} placeholder={placeholder.to_owned()} spellcheck="false"
				on:input={move |app: &mut Tern, _| changed(app, f)}/>
		</div>
	);
	ui.set_input_value(r.input, value);
	app.git.dialog.fields.push((f, r.input));
	r.input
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
fn host_home(app: &Tern) -> Option<PathBuf> {
	if on_this_machine(host(app)) {
		stencil_platform::user::home()
	} else {
		Some(PathBuf::from("~"))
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
	let d = &app.git.dialog;
	if f == F::Url && matches!(d.form, Some(Form::Clone)) && !d.dest_touched {
		derive_dest(app);
	}
	revalidate(app);
}

/// Clone: points the destination at `<parent>/<repo name>` for the typed
/// URL (until the user edits the destination).
fn derive_dest(app: &mut Tern) {
	let (Some(url), Some(dest)) = (field(app, F::Url), field(app, F::Dest)) else {
		return;
	};
	let url = app.ui.input_value(url).to_owned();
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
fn blank(text: &str) -> Problem {
	Problem { text: text.to_owned(), blank: true }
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
	let home = stencil_platform::user::home();
	let path = |f: F| pathpick::expand(&value(app, f), home.as_deref());
	let here = on_this_machine(host(app));
	let host_path = |f: F| pathpick::expand(&value(app, f), host_home(app).as_deref());
	match form {
		Form::CreateBranch { at } => {
			let name = value(app, F::Name);
			ref_name(&name, "Name the branch")?;
			if local_exists(&name) {
				return Err(bad(format!("A branch named {name} already exists")));
			}
			Ok(Submit::Op(Op::CreateBranch { name, at: at.clone() }))
		},
		Form::RenameBranch { name: from } => {
			let to = value(app, F::Name);
			ref_name(&to, "Enter the new name")?;
			if to == *from {
				return Err(blank("Enter a different name"));
			}
			if local_exists(&to) {
				return Err(bad(format!("A branch named {to} already exists")));
			}
			Ok(Submit::Op(Op::RenameBranch { from: from.clone(), to }))
		},
		Form::CreateTag { at } => {
			let name = value(app, F::Name);
			ref_name(&name, "Name the tag")?;
			if repo.is_some_and(|r| r.snap.tags.iter().any(|t| t.name == name)) {
				return Err(bad(format!("A tag named {name} already exists")));
			}
			let message = value(app, F::Message);
			let message = (!message.is_empty()).then_some(message);
			Ok(Submit::Op(Op::CreateTag { name, at: at.clone(), message }))
		},
		Form::EditMessage { .. } => {
			let summary = value(app, F::Summary);
			if summary.is_empty() {
				return Err(blank("Write a summary"));
			}
			let body =
				field(app, F::Body).map_or_default(|n| app.ui.input_value(n).trim_end().to_owned());
			Ok(Submit::Op(Op::Reword { summary, body }))
		},
		Form::AddRemote => {
			let name = value(app, F::Name);
			let name = if name.is_empty() {
				String::from("origin")
			} else {
				name
			};
			if let Some(problem) = ref_name_error(&name) {
				return Err(bad(problem));
			}
			if repo.is_some_and(|r| r.snap.remotes.iter().any(|x| x.name == name)) {
				return Err(bad(format!("A remote named {name} already exists")));
			}
			let (url, push_url) = match app.git.dialog.provider {
				Provider::Url => {
					let url = value(app, F::Url);
					if url.is_empty() {
						return Err(blank("Enter the fetch URL"));
					}
					let push = value(app, F::PushUrl);
					if url.contains(char::is_whitespace) || push.contains(char::is_whitespace) {
						return Err(bad("URLs can't contain spaces"));
					}
					(url, (!push.is_empty()).then_some(push))
				},
				Provider::GitHub => {
					let slug = value(app, F::Slug);
					if slug.is_empty() {
						return Err(blank("Enter owner/repo"));
					}
					(github_url(&slug).ok_or_else(|| bad("Use the owner/repo form"))?, None)
				},
				Provider::Gitea => {
					let (host, slug) = (value(app, F::Host), value(app, F::Slug));
					if host.is_empty() {
						return Err(blank("Enter the Gitea host"));
					}
					if slug.is_empty() {
						return Err(blank("Enter owner/repo"));
					}
					(gitea_url(&host, &slug).ok_or_else(|| bad("Use the owner/repo form"))?, None)
				},
			};
			Ok(Submit::Op(Op::AddRemote { name, url, push_url }))
		},
		Form::InitRepo => {
			if value(app, F::Path).is_empty() {
				return Err(blank("Choose a folder"));
			}
			let dir = host_path(F::Path);
			// A remote host checks its own disk.
			if here && dir.is_file() {
				return Err(bad("That is a file"));
			}
			if here && pathpick::is_repo(&dir) {
				return Err(bad("Already a git repository: open it instead"));
			}
			Ok(Submit::Init(Place::new(host(app), dir)))
		},
		Form::Clone => {
			let url = value(app, F::Url);
			if url.is_empty() {
				return Err(blank("Enter the repository URL"));
			}
			if url.contains(char::is_whitespace) {
				return Err(bad("URLs can't contain spaces"));
			}
			if value(app, F::Dest).is_empty() {
				return Err(blank("Choose where to clone"));
			}
			let dest = host_path(F::Dest);
			// A remote host refuses a non-empty destination itself.
			if here
				&& (dest.is_file() || std::fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_some()))
			{
				return Err(bad(format!(
					"{} exists and is not empty",
					pathpick::tilde(&dest, home.as_deref())
				)));
			}
			Ok(Submit::Clone(url, Place::new(host(app), dest)))
		},
		Form::SavePatch { id } => {
			let text = value(app, F::Path);
			if text.is_empty() || text.ends_with('/') {
				return Err(blank("Name the patch file"));
			}
			let dest = path(F::Path);
			if dest.is_dir() {
				return Err(bad("That is a folder: name a file inside it"));
			}
			if !dest.parent().is_some_and(Path::is_dir) {
				return Err(bad("The folder does not exist"));
			}
			Ok(Submit::Op(Op::SavePatch { id: id.clone(), dest }))
		},
		Form::Stash => {
			let message = value(app, F::Message);
			Ok(Submit::Op(Op::Stash((!message.is_empty()).then_some(message))))
		},
		Form::Confirm { op, .. } => Ok(Submit::Op(op.clone())),
		Form::DiscardRows => Ok(Submit::DiscardRows),
		Form::AiStage => {
			let instruction = value(app, F::Message);
			if instruction.is_empty() {
				return Err(blank("Describe the changes to stage"));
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
pub fn ref_name_error(name: &str) -> Option<&'static str> {
	if name.is_empty() {
		return Some("Enter a name");
	}
	if name.chars().any(char::is_whitespace) {
		return Some("Names can't contain spaces");
	}
	if name
		.chars()
		.any(|c| c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
	{
		return Some("Names can't contain ~ ^ : ? * [ or \\");
	}
	if name.starts_with('-') {
		return Some("Names can't start with -");
	}
	if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
		return Some("Slashes only go between words");
	}
	if name.contains("..") {
		return Some("Names can't contain ..");
	}
	if name == "@" || name.contains("@{") {
		return Some("Names can't contain @{");
	}
	if name.ends_with('.') {
		return Some("Names can't end with .");
	}
	if name.split('/').any(|part| part.starts_with('.')) {
		return Some("Parts can't start with .");
	}
	// Git rejects exactly `.lock` (case-sensitive), not a file extension.
	#[expect(
		clippy::case_sensitive_file_extension_comparisons,
		reason = "git's rule is case-sensitive"
	)]
	let locked = name.split('/').any(|part| part.ends_with(".lock"));
	if locked {
		return Some("Parts can't end with .lock");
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
		app.ui
			.set_text(preview, &url.unwrap_or_else(|| String::from("The resolved URL shows here")));
		if let Some(line) = app.ui.closest(preview, ".dlg-preview") {
			app.ui.toggle_class(line, "empty", empty);
		}
	}
	let d = &app.git.dialog;
	let (error, primary) = (d.error, d.primary);
	let ui = &mut app.ui;
	ui.toggle_class(error, "on", shown.is_some());
	if let Some(text) = ui.children(error).last().copied() {
		ui.set_text(text, shown.as_deref().unwrap_or_default());
	}
	ui.toggle_class(primary, "dim", result.is_err());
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
	close(app);
	match submit {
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

/// A press on the backdrop (outside the card) cancels.
fn backdrop(app: &mut Tern, ev: &mut Event) {
	if Some(ev.target) == app.git.dialog.root {
		close(app);
		app.render();
		ev.prevent();
	}
}

/// Enter submits (⌘Enter in a multi-line field), Esc cancels.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let cmd = ev.mods.meta || ev.mods.ctrl;
	match ev.key {
		Some(Key::Escape) => {
			close(app);
			app.render();
		},
		Some(Key::Enter) => {
			let area = app.ui.closest(ev.target, "textarea").is_some();
			if area && !cmd {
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
		assert_eq!(ref_name_error("my branch"), Some("Names can't contain spaces"));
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
