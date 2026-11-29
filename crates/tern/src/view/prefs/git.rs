//! The Git page: how git blocks fetch, read history and show diffs, the
//! commit identities, SSH, signing, the external editor, notifications, AI
//! and the git executable ([`GitSettings`], `Settings::git`), then the
//! focused repository's git-flow, LFS and sparse checkout state, read from
//! it when the page shows.
//!
//! Path rows (keys, the GPG program, the git executable) are text fields
//! with the path picker's drop-down ([`pathpick`]). They and the external
//! editor are this machine's, so they show only where git runs here
//! ([`runs_git_here`]); elsewhere the host's git, SSH agent and gpg run.

#[cfg(desktop)]
use std::rc::Rc;

#[cfg(desktop)]
use stencil_git::notes::Level;
use stencil_git::{
	Encoding, Identity,
	ai::DEFAULT_MODEL,
	model::{LfsOp, PullMode, RepoPrefs},
	ops::{Gitflow, Op},
	repos::Opening,
	settings::{GitSettings, MIN_INITIAL_COMMITS, Profile},
};
#[cfg(desktop)]
use stencil_kit::prefs::{row, save_soon, stack};
use stencil_kit::{
	focus::{self, Axis},
	prefs::{self as kit, Steps, actions, save, section, segmented, stepper, switch, text},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, Key as KeyName, NodeId, css::Property as P, ui};

use super::{At, Tern};
use crate::{
	session::hosts::{LOCAL, runs_git_here},
	view::git::{Origin, focused_root, menus, pathpick},
};

/// Reads a setting.
type Get<T> = kit::Get<Tern, T>;
/// Writes a setting.
type Set<T> = kit::Set<Tern, T>;

/// What the page's structure depends on besides the page: the focused
/// checkout with its repository's git-flow / LFS / sparse state (`None`
/// until the repository opens, then `Some(None)` until that is read), and
/// the profiles with the selected one.
pub(super) type Key =
	(Option<(stencil_git::repos::Place, Option<Option<RepoPrefs>>)>, (Vec<Profile>, Option<String>));

/// The page's own state.
#[derive(Default)]
pub struct GitPrefs {
	/// Path pickers on the page and General's Start folder ([`pathpick`]
	/// finds them by input).
	pub pickers: Vec<pathpick::Picker>,
}

/// The page's structure key ([`Key`]).
pub(super) fn key(app: &Tern) -> Key {
	let settings = &app.session.settings.git;
	let repo = focused_root(app).map(|dir| {
		let prefs = app.session.repos.holding(&dir).map(|r| r.prefs.clone());
		(dir, prefs)
	});
	(repo, (settings.profiles.clone(), settings.profile.clone()))
}

/// The checkout currently displayed by the visible page (including search,
/// which builds all pages). Recomputed from focus so a hidden page or a
/// previously focused checkout never keeps an unrelated repository alive.
pub fn retained_root(app: &Tern) -> Option<stencil_git::repos::Place> {
	let kit = &app.prefs.kit;
	if !kit.is_open() || (kit.page() != Some(super::Page::Git) && kit.query().is_empty()) {
		return None;
	}
	focused_root(app)
}

#[cfg(test)]
mod retention_tests {
	use std::{
		path::PathBuf,
		process::Command,
		sync::atomic::{AtomicU64, Ordering},
	};

	use super::*;

	struct Checkouts(PathBuf);

	impl Checkouts {
		fn new() -> Self {
			static NEXT: AtomicU64 = AtomicU64::new(0);
			let path = std::env::temp_dir().join(format!(
				"stencil-git-prefs-{}-{}",
				std::process::id(),
				NEXT.fetch_add(1, Ordering::Relaxed)
			));
			std::fs::create_dir_all(&path).unwrap();
			Self(path)
		}

		fn add(&self, name: &str) -> PathBuf {
			let path = self.0.join(name);
			std::fs::create_dir_all(&path).unwrap();
			assert!(
				Command::new("git")
					.args(["init", "-q"])
					.current_dir(&path)
					.status()
					.unwrap()
					.success()
			);
			dunce::canonicalize(path).unwrap()
		}
	}

	impl Drop for Checkouts {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	#[test]
	fn preferences_retention_tracks_visible_page_search_and_current_focus() {
		let checkouts = Checkouts::new();
		let a = checkouts.add("a");
		let b = checkouts.add("b");
		let session =
			crate::session::Session::new(crate::settings::Settings::default(), a.clone(), true);
		let mut app = Tern::new(session);
		let pane = app.session.focus_id().unwrap();
		assert_eq!(retained_root(&app), None, "closed preferences retain nothing");
		super::super::open(&mut app, Some(super::super::Page::Git));
		let root = |app: &Tern| retained_root(app).map(|p| p.root);
		assert_eq!(root(&app), Some(a));
		app.session.pane_mut(pane).unwrap().dir.path = b.clone();
		assert_eq!(root(&app), Some(b.clone()), "do not pin stale focus");
		super::super::open(&mut app, Some(super::super::Page::General));
		assert_eq!(retained_root(&app), None, "leaving Git releases the checkout");
		kit::set_query(&mut app, "lfs");
		assert_eq!(root(&app), Some(b), "search builds the Git controls too");
		kit::set_query(&mut app, "");
		assert_eq!(retained_root(&app), None);
		super::super::open(&mut app, Some(super::super::Page::Git));
		super::super::close(&mut app);
		assert_eq!(retained_root(&app), None);
	}
}

/// The page is about to show: re-reads the focused repository's state.
pub(super) fn showing(app: &mut Tern) {
	if let Some(root) = focused_root(app)
		&& let Some(repo) = app.session.repos.get_mut(&root)
		&& repo.prefs.is_some()
	{
		repo.load_prefs();
	}
}

/// The page's controls are going away: forgets their path pickers.
pub(super) fn clearing(app: &mut Tern) {
	app.prefs.git.pickers.clear();
}

/// `git` without what changes without restructuring the page: the text
/// fields as they are typed, the sizes the git blocks' columns and
/// inspector are dragged to.
pub(super) fn discrete(git: &GitSettings) -> GitSettings {
	let d = GitSettings::default();
	GitSettings {
		default_branch_name: String::new(),
		ssh_private_key: String::new(),
		ssh_public_key: String::new(),
		external_editor: String::new(),
		gpg_program: String::new(),
		gpg_key_id: String::new(),
		git_executable: String::new(),
		gitflow: Gitflow::default(),
		ai_model: String::new(),
		ref_column_width: d.ref_column_width,
		graph_column_width: d.graph_column_width,
		message_column_width: d.message_column_width,
		inspector_width: d.inspector_width,
		..git.clone()
	}
}

/// A `u16` setting as a stepper value.
fn wide(v: u16) -> i64 {
	i64::from(v)
}

/// A stepper value back into a `u16` setting (steppers clamp first).
fn narrow(v: i64) -> u16 {
	u16::try_from(v).unwrap_or(u16::MAX)
}

/// Builds the page's sections.
pub(super) fn build(app: &mut Tern) {
	fetching(app);
	views(app);
	profiles(app);
	ssh(app);
	signing(app);
	tools(app);
	ai(app);
	repository(app);
}

// ---------------------------------------------------------------- general

/// Fetching, history and new repositories.
fn fetching(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.fetching"));
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.auto_fetch"),
		&stencil_i18n::tr!("prefs.git.fetch_every_remote_of_the_repositories_git"),
		|s| wide(s.git.auto_fetch_minutes),
		|s, v| s.git.auto_fetch_minutes = narrow(v),
		Steps::new(0, 120, 1)
			.unit(stencil_i18n::tr!("prefs.units.min"))
			.zero(stencil_i18n::tr!("prefs.zero.off")),
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.prune_on_fetch"),
		&stencil_i18n::tr!("prefs.git.remove_remote_tracking_branches_deleted_on_the"),
		|s| s.git.auto_prune,
		|s, v| s.git.auto_prune = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.pull_button"),
		&stencil_i18n::tr!("prefs.git.how_the_git_block_toolbar_s_pull"),
		&[
			(PullMode::FetchAll, &stencil_i18n::tr!("prefs.git.fetch_only")),
			(PullMode::FastForward, &stencil_i18n::tr!("prefs.git.fast_forward")),
			(PullMode::FastForwardOnly, &stencil_i18n::tr!("prefs.git.ff_only")),
			(PullMode::Rebase, &stencil_i18n::tr!("prefs.git.rebase")),
		],
		|s| s.git.pull_mode,
		|s, v| s.git.pull_mode = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.git.history"));
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.commits_loaded_first"),
		&stencil_i18n::tr!("prefs.git.history_depth_read_when_a_repository_opens"),
		|s| i64::try_from(s.git.initial_commits).unwrap_or(i64::MAX),
		|s, v| s.git.initial_commits = usize::try_from(v).unwrap_or(MIN_INITIAL_COMMITS),
		Steps::new(i64::try_from(MIN_INITIAL_COMMITS).unwrap_or(200), 50_000, 100)
			.unit(stencil_i18n::tr!("prefs.units.commits")),
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.load_more_while_scrolling"),
		&stencil_i18n::tr!("prefs.git.read_older_history_as_you_near_the"),
		|s| s.git.lazy_load_commits,
		|s, v| s.git.lazy_load_commits = v,
	);
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.default_branch"),
		&stencil_i18n::tr!("prefs.git.the_first_branch_of_repositories_you_create"),
		"main",
		|s| s.git.default_branch_name.clone(),
		|s, v| s.git.default_branch_name = v,
	);
}

/// Graph columns, diffs, encoding and panel sizes.
fn views(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.graph_columns"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.author"),
		&stencil_i18n::tr!("prefs.git.avatar_and_name_of_each_commit_s"),
		|s| s.git.show_commit_author,
		|s, v| s.git.show_commit_author = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.date"),
		&stencil_i18n::tr!("prefs.git.when_each_commit_was_made"),
		|s| s.git.show_commit_date,
		|s, v| s.git.show_commit_date = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.sha"),
		&stencil_i18n::tr!("prefs.git.the_abbreviated_commit_id"),
		|s| s.git.show_commit_sha,
		|s, v| s.git.show_commit_sha = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.git.diffs"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.side_by_side"),
		&stencil_i18n::tr!("prefs.git.old_and_new_in_two_columns_else"),
		|s| s.git.diff_split,
		|s, v| s.git.diff_split = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.open_as_whole_file"),
		&stencil_i18n::tr!("prefs.git.show_the_full_file_instead_of_the"),
		|s| s.git.diff_file_view,
		|s, v| s.git.diff_file_view = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.file_tree"),
		&stencil_i18n::tr!("prefs.git.list_changed_files_as_a_folder_tree"),
		|s| s.git.path_tree,
		|s, v| s.git.path_tree = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.text_encoding"),
		&stencil_i18n::tr!("prefs.git.how_blob_bytes_decode_to_text_in"),
		&[
			(Encoding::Utf8, &stencil_i18n::tr!("prefs.git.utf_8")),
			(Encoding::Latin1, &stencil_i18n::tr!("prefs.git.latin_1_iso_8859_1")),
		],
		|s| s.git.encoding,
		|s, v| s.git.encoding = v,
	);
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.panel_sizes"),
		&stencil_i18n::tr!("prefs.git.the_graph_s_column_widths_and_the"),
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| {
			let d = GitSettings::default();
			let s = &mut app.session.settings.git;
			s.ref_column_width = d.ref_column_width;
			s.graph_column_width = d.graph_column_width;
			s.message_column_width = d.message_column_width;
			s.inspector_width = d.inspector_width;
			save(app, At::Client);
		}}><i:rewind/>{stencil_i18n::tr!("prefs.git.reset_sizes")}</button>
	);
}

// --------------------------------------------------------------- profiles

/// Profiles: the identity radio list and the add form.
fn profiles(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.commit_identity"));
	let settings = &app.session.settings.git;
	let (list, picked) = (settings.profiles.clone(), settings.profile.clone());
	let ui = &mut app.ui;
	let group = ui!(ui, sec => <div class="gp-profiles" role="radiogroup"/>).root;
	let list_slot = kit::EditableList::in_slot(group);
	ui!(ui, list_slot.root =>
		<button class="gp-prof" class:on={picked.is_none()} role="radio"
			aria-checked={picked.is_none().to_string()}
			on:click={|app: &mut Tern, _| {
				app.session.settings.git.profile = None;
				save(app, At::Client);
			}}>
			<span class="radio"/>
			<span class="gp-prof-ic"><i:branch/></span>
			<span class="who"><span class="t">{stencil_i18n::tr!("prefs.git.git_configuration")}</span><span class="s">{stencil_i18n::tr!("prefs.git.user_name_and_user_email_from_git")}</span></span>
		</button>
	);
	for profile in list {
		let on = picked.as_deref() == Some(profile.name.as_str());
		let (name, del, key) = (profile.name.clone(), profile.name.clone(), profile.name.clone());
		let r = ui!(ui, list_slot.root =>
			<button class="gp-prof" class:on={on} role="radio" aria-checked={on.to_string()}
				aria-keyshortcuts="Delete Backspace"
				on:click={move |app: &mut Tern, _| {
					app.session.settings.git.profile = Some(name.clone());
					save(app, At::Client);
				}}
				on:keydown={move |app: &mut Tern, ev: &mut Event| {
					let m = ev.mods;
					let plain = !(m.primary || m.secondary || m.alt || m.shift);
					if plain && matches!(ev.key, Some(KeyName::Delete | KeyName::Backspace)) {
						ev.prevent();
						ev.stop();
						delete_profile(app, &key);
					}
				}}>
				<span class="radio"/>
				<span ref=av class="gp-prof-ic av">{stencil_kit::initials(&profile.identity.name)}</span>
				<span class="who">
					<span class="t">{profile.name.clone()}</span>
					<span class="s">{format!("{} <{}>", profile.identity.name, profile.identity.email)}</span>
				</span>
				<span class="icon-btn del" title={stencil_i18n::tr!("prefs.git.delete_profile")} aria-hidden="true"
					on:click={move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						delete_profile(app, &del);
					}}><i:trash/></span>
			</button>
		);
		ui.style(r.av)
			.text(P::Background, &stencil_kit::avatar_background(&profile.identity.email));
	}
	// One Tab stop: ↑↓ choose another identity.
	focus::roving(ui, group, Axis::Column);

	let sec = section(app, &stencil_i18n::tr!("prefs.git.add_a_profile"));
	let ui = &mut app.ui;
	let r = ui!(ui, sec =>
		<div class="gp-add">
			<div class="gp-add-grid">
				<label class="gp-fld"><span>{stencil_i18n::tr!("prefs.git.profile")}</span><input ref=name class="pf-in" placeholder={stencil_i18n::tr!("prefs.git.work")} autocomplete="off" spellcheck="false"/></label>
				<label class="gp-fld"><span>{stencil_i18n::tr!("prefs.git.author_name")}</span><input ref=author class="pf-in" placeholder={stencil_i18n::tr!("prefs.git.ada_lovelace")} autocomplete="off" spellcheck="false"/></label>
				<label class="gp-fld"><span>{stencil_i18n::tr!("prefs.git.email")}</span><input ref=email class="pf-in" placeholder={stencil_i18n::tr!("prefs.git.ada_example_com")} autocomplete="off" spellcheck="false"/></label>
			</div>
			<div ref=foot class="gp-add-foot">
				<span ref=error class="gp-err"/>
			</div>
		</div>
	);
	let (name, author, email, error) = (r.name, r.author, r.email, r.error);
	let add = move |app: &mut Tern| {
		let value = |app: &Tern, node| app.ui.input_value(node).trim().to_owned();
		let (n, a, e) = (value(app, name), value(app, author), value(app, email));
		let problem = profile_problem(&app.session.settings.git.profiles, &n, &a, &e);
		if let Some(problem) = problem {
			app.ui.set_text(error, &problem);
			return;
		}
		let s = &mut app.session.settings.git;
		if s.profiles.is_empty() {
			s.profile = Some(n.clone());
		}
		s.profiles
			.push(Profile { name: n, identity: Identity { name: a, email: e } });
		save(app, At::Client);
	};
	let button = kit::EditableList::add(
		ui,
		r.foot,
		Icon::Plus,
		&stencil_i18n::tr!("prefs.git.add_profile"),
		add,
	);
	ui.add_class(button, "accent");
	for input in [name, author, email] {
		ui.on(input, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
			if ev.key == Some(KeyName::Enter) {
				ev.prevent();
				add(app);
			}
		});
	}
}

/// Deletes profile `name` (the git configuration's identity is used when it
/// was the chosen one).
fn delete_profile(app: &mut Tern, name: &str) {
	let s = &mut app.session.settings.git;
	s.profiles.retain(|p| p.name != name);
	if s.profile.as_deref() == Some(name) {
		s.profile = None;
	}
	save(app, At::Client);
}

/// Why a new profile cannot be added, or `None`.
fn profile_problem(
	profiles: &[Profile],
	name: &str,
	author: &str,
	email: &str,
) -> Option<std::borrow::Cow<'static, str>> {
	if name.is_empty() || author.is_empty() || email.is_empty() {
		return Some(stencil_i18n::tr!("prefs.git.fill_in_all_three_fields"));
	}
	if profiles.iter().any(|p| p.name == name) {
		return Some(stencil_i18n::tr!("prefs.git.a_profile_with_that_name_exists"));
	}
	if !email.contains('@') || email.contains(char::is_whitespace) {
		return Some(stencil_i18n::tr!("prefs.git.that_email_looks_wrong"));
	}
	None
}

// -------------------------------------------------------------- ssh, gpg

/// A path field row with the (drop-down) path picker.
#[cfg(desktop)]
fn path(
	app: &mut Tern,
	sec: NodeId,
	label: &str,
	hint: &str,
	placeholder: &str,
	get: Get<String>,
	set: Set<String>,
) {
	let v = get(&app.session.settings);
	let ctl = row(app, sec, label, hint);
	if !app.prefs.kit.wide() {
		stack(app, ctl);
	}
	app.ui.add_class(ctl, "wide");
	let opts = pathpick::Opts {
		value: &v,
		placeholder,
		kind: pathpick::Kind::File,
		inline: false,
		// This machine's programs and keys.
		source: crate::browse::Source::Local,
		on_change: Rc::new(move |app: &mut Tern, text: &str| {
			set(&mut app.session.settings, text.to_owned());
			save_soon(app, At::Client);
		}),
	};
	let picker = pathpick::mount(app, ctl, &opts);
	app.prefs.git.pickers.push(picker);
}

/// SSH: the agent switch, then this machine's key paths and copying the
/// public key where git runs here, else that the host's git, SSH agent
/// and gpg run there.
fn ssh(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.ssh"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.use_the_ssh_agent"),
		&stencil_i18n::tr!("prefs.git.authenticate_to_ssh_remotes_through_the_system"),
		|s| s.git.use_local_ssh_agent,
		|s, v| s.git.use_local_ssh_agent = v,
	);
	if runs_git_here(LOCAL) {
		#[cfg(desktop)]
		ssh_keys(app, sec);
	} else {
		let ui = &mut app.ui;
		ui!(ui, sec =>
			<div class="pf-status"><i:info/><span>{stencil_i18n::tr!("prefs.git.git_the_ssh_agent_and_gpg_run")}</span></div>
		);
	}
}

/// This machine's SSH key paths and copying the public key.
#[cfg(desktop)]
fn ssh_keys(app: &mut Tern, sec: NodeId) {
	path(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.private_key"),
		&stencil_i18n::tr!("prefs.git.used_when_the_agent_is_off"),
		"~/.ssh/id_ed25519",
		|s| s.git.ssh_private_key.clone(),
		|s, v| s.git.ssh_private_key = v,
	);
	path(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.public_key"),
		&stencil_i18n::tr!("prefs.git.add_it_to_your_git_host"),
		"~/.ssh/id_ed25519.pub",
		|s| s.git.ssh_public_key.clone(),
		|s, v| s.git.ssh_public_key = v,
	);
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.copy_public_key"),
		&stencil_i18n::tr!("prefs.git.puts_the_public_key_on_the_clipboard"),
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| {
			let text = app.session.settings.git.ssh_public_key.clone();
			let file = pathpick::expand(&text, stencil_sys::user::home().as_deref());
			match std::fs::read_to_string(&file) {
				Ok(key) if !text.trim().is_empty() => menus::copy(app, key.trim()),
				result => {
					if !text.trim().is_empty() && let Err(error) = result {
						tracing::warn!(path = %file.display(), error = %error, "cannot read the public key");
					}
					app.session.repos.notes.push(Level::Error, stencil_i18n::tr!("prefs.git.no_public_key_to_copy"), stencil_i18n::tr!("prefs.git.choose_the_pub_file_first"));
					app.render();
				},
			}
		}}><i:copy/>{stencil_i18n::tr!("prefs.git.copy")}</button>
	);
}

/// Signing: the GPG program (where git runs here) and key, and what signs
/// by default.
fn signing(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.signing"));
	#[cfg(desktop)]
	if runs_git_here(LOCAL) {
		path(
			app,
			sec,
			&stencil_i18n::tr!("prefs.git.gpg_program"),
			&stencil_i18n::tr!("prefs.git.gpg_or_the_full_path_to_it"),
			"gpg",
			|s| s.git.gpg_program.clone(),
			|s, v| s.git.gpg_program = v,
		);
	}
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.signing_key"),
		&stencil_i18n::tr!("prefs.git.key_id_empty_uses_git_s_user"),
		&stencil_i18n::tr!("prefs.git.default_key"),
		|s| s.git.gpg_key_id.clone(),
		|s, v| s.git.gpg_key_id = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.sign_commits"),
		&stencil_i18n::tr!("prefs.git.add_s_to_every_commit"),
		|s| s.git.sign_commits_by_default,
		|s, v| s.git.sign_commits_by_default = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.sign_tags"),
		&stencil_i18n::tr!("prefs.git.create_signed_s_tags"),
		|s| s.git.sign_tags_by_default,
		|s, v| s.git.sign_tags_by_default = v,
	);
}

// ---------------------------------------------------------- tools, notes

/// The external editor and the git executable (where git runs here), and
/// which results toast.
fn tools(app: &mut Tern) {
	#[cfg(desktop)]
	if runs_git_here(LOCAL) {
		programs(app);
	}
	let sec = section(app, &stencil_i18n::tr!("prefs.git.git_notifications"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.operation_succeeded"),
		&stencil_i18n::tr!("prefs.git.checkouts_commits_pushes"),
		|s| s.git.notify_operation_success,
		|s, v| s.git.notify_operation_success = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.operation_failed"),
		&stencil_i18n::tr!("prefs.git.with_git_s_error_message"),
		|s| s.git.notify_operation_failure,
		|s, v| s.git.notify_operation_failure = v,
	);
}

/// This machine's external editor and git executable.
#[cfg(desktop)]
fn programs(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.external_editor"));
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.editor"),
		&stencil_i18n::tr!("prefs.git.runs_with_the_file_or_repository_path"),
		&stencil_i18n::tr!("prefs.git.code_wait"),
		|s| s.git.external_editor.clone(),
		|s, v| s.git.external_editor = v,
	);
	let has_repo = focused_here(app).is_some();
	let hint = if has_repo {
		&stencil_i18n::tr!("prefs.git.opens_the_focused_repository")
	} else {
		&stencil_i18n::tr!("prefs.git.focus_a_git_block_or_a_terminal")
	};
	let ctl = actions(app, sec, &stencil_i18n::tr!("prefs.git.try_it"), hint);
	let ui = &mut app.ui;
	let open = ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| {
			if let Some(origin) = focused_here(app) {
				menus::external_editor(app, &origin, None);
			}
		}}><i:open/>{stencil_i18n::tr!("prefs.git.open_editor")}</button>
	)
	.root;
	ui.set_attr(open, "disabled", !has_repo);

	let sec = section(app, &stencil_i18n::tr!("prefs.git.git_executable"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.custom_git_executable"),
		&stencil_i18n::tr!("prefs.git.run_the_program_below_instead_of_git"),
		|s| s.git.use_git_executable,
		|s, v| s.git.use_git_executable = v,
	);
	path(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.git_executable"),
		&stencil_i18n::tr!("prefs.git.path_or_command_name"),
		"git",
		|s| s.git.git_executable.clone(),
		|s, v| s.git.git_executable = v,
	);
}

/// The focused repository, when it is on this machine (the external
/// editor opens it).
#[cfg(desktop)]
fn focused_here(app: &Tern) -> Option<Origin> {
	focused_root(app).map(Origin::repo).filter(menus::here)
}

// --------------------------------------------------------------------- ai

/// AI: the omp model that explains commits, writes messages and stages.
fn ai(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.ai_assistant"));
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.model"),
		&stencil_i18n::tr!("prefs.git.runs_through_omp_with_its_sign_ins"),
		DEFAULT_MODEL,
		|s| s.git.ai_model.clone(),
		|s, v| s.git.ai_model = v,
	);
}

// ------------------------------------------------------------- repository

/// Runs `op` in the focused repository.
fn run(app: &mut Tern, op: Op) {
	if let Some(root) = focused_root(app) {
		crate::view::git::run(app, &Origin::repo(root), op);
	}
	app.render();
}

/// The focused repository's state for its sections: its name and
/// git-flow / LFS / sparse state (`None` while the repository is found or
/// that is read, which this starts); `None` without a repository. The page
/// follows it, so it stays open until that state arrives.
fn repo_state(app: &mut Tern) -> Option<(String, Option<RepoPrefs>)> {
	let dir = focused_root(app)?;
	let root = match app.session.repos.open(&dir) {
		Opening::Open(root) => root,
		Opening::Finding => {
			let name = dir
				.root
				.file_name()
				.map(|n| n.to_string_lossy().into_owned());
			return Some((name.unwrap_or_else(|| dir.root.display().to_string()), None));
		},
		Opening::Failed(_) => return None,
	};
	let repo = app.session.repos.get_mut(&root)?;
	if repo.prefs.is_none() {
		repo.load_prefs();
	}
	Some((repo.snap.name.clone(), repo.prefs.clone()))
}

/// The focused repository: git-flow names and initialization, LFS and
/// sparse checkout.
fn repository(app: &mut Tern) {
	let state = repo_state(app);
	let sec = section(app, &stencil_i18n::tr!("prefs.git.repository"));
	let ui = &mut app.ui;
	match &state {
		None => {
			ui!(ui, sec =>
				<div class="pf-status"><i:info/><span>{stencil_i18n::tr!("prefs.git.no_repository_focus_a_git_block_or")}</span></div>
			);
		},
		Some((name, None)) => {
			ui!(ui, sec =>
				<div class="pf-status loading"><i class="gp-spin"/><span>{stencil_i18n::tr!("prefs.git.reading_repository_settings")}</span>
					<span class="dim">{name.clone()}</span></div>
			);
		},
		Some((name, Some(_))) => {
			ui!(ui, sec =>
				<div class="pf-status ok"><i:check/><span>{stencil_i18n::tr!("prefs.git.the_focused_repository")}</span>
					<span class="dim">{name.clone()}</span></div>
			);
		},
	}
	let prefs = state.and_then(|(_, prefs)| prefs);
	gitflow(app, prefs.as_ref());
	if let Some(prefs) = prefs {
		lfs(app, &prefs);
		sparse(app, prefs.sparse.as_deref());
	}
}

/// Git-flow: its state in the focused repository (`prefs`, once read),
/// the branch names and prefixes, initialization.
fn gitflow(app: &mut Tern, prefs: Option<&RepoPrefs>) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.git_flow"));
	let current = prefs.and_then(|p| p.gitflow.clone());
	let ui = &mut app.ui;
	if let Some(flow) = &current {
		ui!(ui, sec =>
			<div class="pf-status ok"><i:check/><span>{stencil_i18n::tr!("prefs.git.initialized_in_this_repository")}</span>
				<span class="dim">{format!("{} · {}", flow.main, flow.develop)}</span></div>
		);
		let grid = ui!(ui, sec => <dl class="pf-dl"/>).root;
		for (k, v) in flow_rows(flow) {
			ui!(ui, grid => <dt>{k}</dt>);
			ui!(ui, grid => <dd>{v}</dd>);
		}
	} else if prefs.is_some() {
		ui!(ui, sec => <div class="pf-status"><i:info/><span>{stencil_i18n::tr!("prefs.git.git_flow_is_not_set_up_here")}</span></div>);
	}
	let hint = if current.is_some() {
		stencil_i18n::tr!("prefs.git.default_for_other_repositories")
	} else {
		"".into()
	};
	let fields: [(&str, &str, Get<String>, Set<String>); 5] = [
		(
			&stencil_i18n::tr!("prefs.git.production_branch"),
			"main",
			|s| s.git.gitflow.main.clone(),
			|s, v| s.git.gitflow.main = v,
		),
		(
			&stencil_i18n::tr!("prefs.git.development_branch"),
			"develop",
			|s| s.git.gitflow.develop.clone(),
			|s, v| s.git.gitflow.develop = v,
		),
		(
			&stencil_i18n::tr!("prefs.git.feature_prefix"),
			"feature/",
			|s| s.git.gitflow.feature.clone(),
			|s, v| s.git.gitflow.feature = v,
		),
		(
			&stencil_i18n::tr!("prefs.git.release_prefix"),
			"release/",
			|s| s.git.gitflow.release.clone(),
			|s, v| s.git.gitflow.release = v,
		),
		(
			&stencil_i18n::tr!("prefs.git.hotfix_prefix"),
			"hotfix/",
			|s| s.git.gitflow.hotfix.clone(),
			|s, v| s.git.gitflow.hotfix = v,
		),
	];
	for (label, placeholder, get, set) in fields {
		text(app, sec, label, &hint, placeholder, get, set);
	}
	if prefs.is_some() && current.is_none() {
		let ctl = actions(
			app,
			sec,
			&stencil_i18n::tr!("prefs.git.initialize"),
			&stencil_i18n::tr!("prefs.git.writes_gitflow_to_git_config_and_creates"),
		);
		let ui = &mut app.ui;
		ui!(ui, ctl =>
			<button class="btn sm accent" on:click={|app: &mut Tern, _| {
				let flow = app.session.settings.git.gitflow.clone();
				run(app, Op::GitflowInit(flow));
			}}><i:flow/>{stencil_i18n::tr!("prefs.git.initialize_git_flow")}</button>
		);
	}
}

/// Label/value rows of a git-flow configuration.
fn flow_rows(flow: &Gitflow) -> [(std::borrow::Cow<'static, str>, String); 5] {
	[
		(stencil_i18n::tr!("prefs.git.production"), flow.main.clone()),
		(stencil_i18n::tr!("prefs.git.development"), flow.develop.clone()),
		(stencil_i18n::tr!("prefs.git.features"), flow.feature.clone()),
		(stencil_i18n::tr!("prefs.git.releases"), flow.release.clone()),
		(stencil_i18n::tr!("prefs.git.hotfixes"), flow.hotfix.clone()),
	]
}

/// Tracks the pattern typed into `input` through Git LFS.
fn track(app: &mut Tern, input: NodeId) {
	let pattern = app.ui.input_value(input).trim().to_owned();
	if !pattern.is_empty() {
		app.ui.set_input_value(input, "");
		run(app, Op::LfsTrack(pattern));
	}
}

/// LFS: install state, tracked patterns, transfers.
fn lfs(app: &mut Tern, prefs: &RepoPrefs) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.large_file_storage"));
	let ui = &mut app.ui;
	if prefs.lfs_installed {
		ui!(ui, sec => <div class="pf-status ok"><i:check/><span>{stencil_i18n::tr!("prefs.git.git_lfs_is_set_up_for_this")}</span></div>);
	} else {
		ui!(ui, sec =>
			<div class="pf-status warn"><i:warn/><span>{stencil_i18n::tr!("prefs.git.git_lfs_isn_t_set_up_install")}</span>
				<code class="mono">{stencil_i18n::tr!("prefs.git.git_lfs_install")}</code>
				<button class="icon-btn" title={stencil_i18n::tr!("prefs.git.copy")} aria-label={stencil_i18n::tr!("prefs.git.copy_git_lfs_install")} on:click={|app: &mut Tern, _| menus::copy(app, "git lfs install")}><i:copy/></button>
			</div>
		);
	}
	let list = kit::EditableList::mount(
		ui,
		sec,
		prefs.lfs_patterns.len(),
		&stencil_i18n::tr!("prefs.git.no_patterns_yet_files_are_stored_in"),
	);
	for pattern in &prefs.lfs_patterns {
		let p = pattern.clone();
		let label = format!("Stop tracking {pattern}");
		let row = list.row(ui, "");
		ui!(ui, row => <i:database/>);
		ui!(ui, row => <span>{pattern.clone()}</span>);
		kit::EditableList::action(
			ui,
			row,
			Icon::X,
			&stencil_i18n::tr!("prefs.git.stop_tracking"),
			&label,
			move |app: &mut Tern| run(app, Op::LfsUntrack(p.clone())),
		);
	}
	let r = ui!(ui, sec =>
		<div class="pf-inline">
			<input ref=input class="pf-in" placeholder={stencil_i18n::tr!("prefs.git.psd")} autocomplete="off" spellcheck="false"/>
		</div>
	);
	let input = r.input;
	kit::EditableList::add(ui, r.root, Icon::Plus, "Track", move |app: &mut Tern| track(app, input));
	ui.on(input, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.key == Some(KeyName::Enter) {
			ev.prevent();
			track(app, input);
		}
	});
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.git.objects"),
		&stencil_i18n::tr!("prefs.git.download_upload_or_clean_up_lfs_content"),
	);
	let ui = &mut app.ui;
	let group = ui!(ui, ctl => <div class="pf-btns"/>).root;
	for op in LfsOp::ALL {
		let (label, icon) = match op {
			LfsOp::Checkout => ("Checkout", Icon::Download),
			LfsOp::Pull => ("Pull", Icon::Pull),
			LfsOp::Push => ("Push", Icon::Push),
			LfsOp::Prune => ("Prune", Icon::Trash),
		};
		ui!(ui, group => <button class="btn sm" on:click={move |app: &mut Tern, _| run(app, Op::Lfs(op))}>{icon}{label}</button>);
	}
}

/// Sparse checkout: its paths (`None`: off), apply, disable.
fn sparse(app: &mut Tern, sparse: Option<&str>) {
	let sec = section(app, &stencil_i18n::tr!("prefs.git.sparse_checkout"));
	let ui = &mut app.ui;
	if sparse.is_some() {
		ui!(ui, sec => <div class="pf-status ok"><i:check/><span>{stencil_i18n::tr!("prefs.git.sparse_checkout_is_on")}</span></div>);
	} else {
		ui!(ui, sec => <div class="pf-status"><i:info/><span>{stencil_i18n::tr!("prefs.git.every_file_is_checked_out")}</span></div>);
	}
	let r = ui!(ui, sec =>
		<div class="gp-sparse">
			<div ref=slot/>
			<div class="pf-hint">{stencil_i18n::tr!("prefs.git.one_directory_per_line_files_at_the")}</div>
			<div class="pf-btns">
				<button ref=apply class="btn sm accent"><i:check/>{stencil_i18n::tr!("prefs.git.apply")}</button>
				<button ref=off class="btn sm"><i:x/>{stencil_i18n::tr!("prefs.git.disable")}</button>
			</div>
		</div>
	);
	let area = stencil_ui::Component::mount(
		stencil_kit::TextArea::default()
			.value(sparse.unwrap_or_default())
			.placeholder("src/app\ndocs")
			.label(stencil_i18n::tr!("prefs.git.sparse_checkout_paths"))
			.spellcheck(false)
			.min_rows(7)
			.submit_policy(stencil_kit::SubmitPolicy::Never),
		ui,
		r.slot,
	);
	ui.set_attr(r.off, "disabled", sparse.is_none());
	let area = area.input;
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| {
		let paths = app.ui.input_value(area).trim().to_owned();
		run(app, Op::SparseSet(paths));
	});
	ui.on(r.off, EventKind::Click, |app: &mut Tern, _| run(app, Op::SparseDisable));
}

#[cfg(test)]
mod tests {
	use stencil_git::{Identity, settings::Profile};

	use super::profile_problem;

	#[test]
	fn profiles_need_unique_names_and_an_email() {
		let existing = [Profile {
			name:     String::from("Work"),
			identity: Identity { name: String::from("Ada"), email: String::from("ada@corp.example") },
		}];
		assert_eq!(profile_problem(&existing, "Home", "Ada", "ada@home.example"), None);
		assert!(profile_problem(&existing, "Work", "Ada", "a@b").is_some(), "duplicate name");
		assert!(profile_problem(&existing, "Home", "", "a@b").is_some(), "missing author");
		assert!(profile_problem(&existing, "Home", "Ada", "not-an-email").is_some());
	}
}
