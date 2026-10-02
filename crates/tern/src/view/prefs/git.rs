//! The Git page: how git blocks fetch, read history and show diffs, the
//! commit identities, SSH, signing, the external editor, notifications, AI
//! and the git executable ([`GitSettings`], `Settings::git`), then the
//! focused repository's git-flow, LFS and sparse checkout state, read from
//! it when the page shows.
//!
//! Path rows (keys, the GPG program, the git executable) are text fields
//! with the path picker's drop-down ([`pathpick`]).

use std::{path::PathBuf, rc::Rc};

use stencil_git::{
	Encoding, Identity,
	ai::{DEFAULT_MODEL, ENDPOINT_ENV, KEY_ENV, MODEL_ENV},
	model::{LfsOp, PullMode},
	notes::Level,
	ops::{Gitflow, Op},
	read::RepoPrefs,
	repos::Opening,
	settings::{GitSettings, MIN_INITIAL_COMMITS, Profile},
};
use stencil_icons::Icon;
use stencil_kit::prefs::{
	self as kit, Steps, actions, refresh, row, save, save_soon, section, segmented, stack, stepper,
	switch, text, text_input,
};
use stencil_ui::{Event, EventKind, Key as KeyName, NodeId, ui};

use super::Tern;
use crate::view::git::{Origin, focused_root, follow, menus, pathpick};

/// Reads a setting.
type Get<T> = kit::Get<Tern, T>;
/// Writes a setting.
type Set<T> = kit::Set<Tern, T>;

/// What the page's structure depends on besides the page: the focused
/// checkout with its repository's git-flow / LFS / sparse state (`None`
/// until the repository opens, then `Some(None)` until that is read), and
/// the profiles with the selected one.
pub(super) type Key =
	(Option<(PathBuf, Option<Option<RepoPrefs>>)>, (Vec<Profile>, Option<String>));

/// The page's own state.
#[derive(Default)]
pub(crate) struct GitPrefs {
	/// The AI key field is being edited.
	edit_key:           bool,
	/// Path pickers on the page ([`pathpick`] finds them by input).
	pub(crate) pickers: Vec<pathpick::Picker>,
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

/// The page is about to show: re-reads the focused repository's state
/// and closes the AI key field.
pub(super) fn showing(app: &mut Tern) {
	app.prefs.git.edit_key = false;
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
		ai_endpoint: String::new(),
		ai_model: String::new(),
		ai_key: String::new(),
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
	let sec = section(app, "Fetching");
	stepper(
		app,
		sec,
		"Auto-fetch",
		"Fetch every remote of the repositories git blocks show, in the background, at this \
		 interval.",
		|s| wide(s.git.auto_fetch_minutes),
		|s, v| s.git.auto_fetch_minutes = narrow(v),
		Steps { min: 0, max: 120, step: 1, unit: "min", zero: Some("Off") },
	);
	switch(
		app,
		sec,
		"Prune on fetch",
		"Remove remote-tracking branches deleted on the remote.",
		|s| s.git.auto_prune,
		|s, v| s.git.auto_prune = v,
	);
	segmented(
		app,
		sec,
		"Pull button",
		"How the git block toolbar's Pull integrates the upstream.",
		&[
			(PullMode::FetchAll, "Fetch only"),
			(PullMode::FastForward, "Fast-forward"),
			(PullMode::FastForwardOnly, "FF only"),
			(PullMode::Rebase, "Rebase"),
		],
		|s| s.git.pull_mode,
		|s, v| s.git.pull_mode = v,
	);

	let sec = section(app, "History");
	stepper(
		app,
		sec,
		"Commits loaded first",
		"History depth read when a repository opens.",
		|s| i64::try_from(s.git.initial_commits).unwrap_or(i64::MAX),
		|s, v| s.git.initial_commits = usize::try_from(v).unwrap_or(MIN_INITIAL_COMMITS),
		Steps {
			min:  i64::try_from(MIN_INITIAL_COMMITS).unwrap_or(200),
			max:  50_000,
			step: 100,
			unit: "commits",
			zero: None,
		},
	);
	switch(
		app,
		sec,
		"Load more while scrolling",
		"Read older history as you near the end of the graph.",
		|s| s.git.lazy_load_commits,
		|s, v| s.git.lazy_load_commits = v,
	);
	text(
		app,
		sec,
		"Default branch",
		"The first branch of repositories you create.",
		"main",
		|s| s.git.default_branch_name.clone(),
		|s, v| s.git.default_branch_name = v,
	);
}

/// Graph columns, diffs, encoding and panel sizes.
fn views(app: &mut Tern) {
	let sec = section(app, "Graph columns");
	switch(
		app,
		sec,
		"Author",
		"Avatar and name of each commit's author.",
		|s| s.git.show_commit_author,
		|s, v| s.git.show_commit_author = v,
	);
	switch(
		app,
		sec,
		"Date",
		"When each commit was made.",
		|s| s.git.show_commit_date,
		|s, v| s.git.show_commit_date = v,
	);
	switch(
		app,
		sec,
		"SHA",
		"The abbreviated commit id.",
		|s| s.git.show_commit_sha,
		|s, v| s.git.show_commit_sha = v,
	);

	let sec = section(app, "Diffs");
	switch(
		app,
		sec,
		"Side by side",
		"Old and new in two columns (else unified).",
		|s| s.git.diff_split,
		|s, v| s.git.diff_split = v,
	);
	switch(
		app,
		sec,
		"Open as whole file",
		"Show the full file instead of the changed hunks.",
		|s| s.git.diff_file_view,
		|s, v| s.git.diff_file_view = v,
	);
	switch(
		app,
		sec,
		"File tree",
		"List changed files as a folder tree (else flat paths).",
		|s| s.git.path_tree,
		|s, v| s.git.path_tree = v,
	);
	segmented(
		app,
		sec,
		"Text encoding",
		"How blob bytes decode to text in diffs and file views, in every repository.",
		&[(Encoding::Utf8, "UTF-8"), (Encoding::Latin1, "Latin-1 (ISO-8859-1)")],
		|s| s.git.encoding,
		|s, v| s.git.encoding = v,
	);
	let ctl = actions(app, sec, "Panel sizes", "The graph's column widths and the inspector width.");
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| {
			let d = GitSettings::default();
			let s = &mut app.session.settings.git;
			s.ref_column_width = d.ref_column_width;
			s.graph_column_width = d.graph_column_width;
			s.message_column_width = d.message_column_width;
			s.inspector_width = d.inspector_width;
			save(app);
		}}><i:rewind/>"Reset sizes"</button>
	);
}

// --------------------------------------------------------------- profiles

/// Profiles: the identity radio list and the add form.
fn profiles(app: &mut Tern) {
	let sec = section(app, "Commit identity");
	let settings = &app.session.settings.git;
	let (list, picked) = (settings.profiles.clone(), settings.profile.clone());
	let ui = &mut app.ui;
	let group = ui!(ui, sec => <div class="gp-profiles" role="radiogroup"/>).root;
	ui!(ui, group =>
		<button class="gp-prof" class:on={picked.is_none()} role="radio"
			on:click={|app: &mut Tern, _| {
				app.session.settings.git.profile = None;
				save(app);
			}}>
			<span class="radio"/>
			<span class="gp-prof-ic"><i:branch/></span>
			<span class="who"><span class="t">"Git configuration"</span><span class="s">"user.name and user.email from git config"</span></span>
		</button>
	);
	for profile in list {
		let on = picked.as_deref() == Some(profile.name.as_str());
		let (name, del) = (profile.name.clone(), profile.name.clone());
		let r = ui!(ui, group =>
			<button class="gp-prof" class:on={on} role="radio"
				on:click={move |app: &mut Tern, _| {
					app.session.settings.git.profile = Some(name.clone());
					save(app);
				}}>
				<span class="radio"/>
				<span ref=av class="gp-prof-ic av">{stencil_kit::initials(&profile.identity.name)}</span>
				<span class="who">
					<span class="t">{profile.name.clone()}</span>
					<span class="s mono">{format!("{} <{}>", profile.identity.name, profile.identity.email)}</span>
				</span>
				<span class="icon-btn del" title="Delete profile"
					on:click={move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						let s = &mut app.session.settings.git;
						s.profiles.retain(|p| p.name != del);
						if s.profile.as_deref() == Some(del.as_str()) {
							s.profile = None;
						}
						save(app);
					}}><i:trash/></span>
			</button>
		);
		ui.set_style_prop(
			r.av,
			"background",
			&stencil_kit::avatar_background(&profile.identity.email),
		);
	}

	let sec = section(app, "Add a profile");
	let ui = &mut app.ui;
	let r = ui!(ui, sec =>
		<div class="gp-add">
			<div class="gp-add-grid">
				<label class="gp-fld"><span>"Profile"</span><input ref=name class="pf-in" placeholder="Work" autocomplete="off" spellcheck="false"/></label>
				<label class="gp-fld"><span>"Author name"</span><input ref=author class="pf-in" placeholder="Ada Lovelace" autocomplete="off" spellcheck="false"/></label>
				<label class="gp-fld"><span>"Email"</span><input ref=email class="pf-in mono" placeholder="ada@example.com" autocomplete="off" spellcheck="false"/></label>
			</div>
			<div class="gp-add-foot">
				<span ref=error class="gp-err"/>
				<button ref=add class="btn sm accent"><i:plus/>"Add profile"</button>
			</div>
		</div>
	);
	let (name, author, email, error) = (r.name, r.author, r.email, r.error);
	let add = move |app: &mut Tern, _: &mut Event| {
		let value = |app: &Tern, node| app.ui.input_value(node).trim().to_owned();
		let (n, a, e) = (value(app, name), value(app, author), value(app, email));
		let problem = profile_problem(&app.session.settings.git.profiles, &n, &a, &e);
		if let Some(problem) = problem {
			app.ui.set_text(error, problem);
			return;
		}
		let s = &mut app.session.settings.git;
		if s.profiles.is_empty() {
			s.profile = Some(n.clone());
		}
		s.profiles
			.push(Profile { name: n, identity: Identity { name: a, email: e } });
		save(app);
	};
	ui.on(r.add, EventKind::Click, add);
	for input in [name, author, email] {
		ui.on(input, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
			if ev.key == Some(KeyName::Enter) {
				ev.prevent();
				add(app, ev);
			}
		});
	}
}

/// Why a new profile cannot be added, or `None`.
fn profile_problem(
	profiles: &[Profile],
	name: &str,
	author: &str,
	email: &str,
) -> Option<&'static str> {
	if name.is_empty() || author.is_empty() || email.is_empty() {
		return Some("Fill in all three fields");
	}
	if profiles.iter().any(|p| p.name == name) {
		return Some("A profile with that name exists");
	}
	if !email.contains('@') || email.contains(char::is_whitespace) {
		return Some("That email looks wrong");
	}
	None
}

// -------------------------------------------------------------- ssh, gpg

/// A path field row with the (drop-down) path picker.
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
	stack(app, ctl);
	app.ui.add_class(ctl, "wide");
	let opts = pathpick::Opts {
		value: &v,
		placeholder,
		kind: pathpick::Kind::File,
		inline: false,
		on_change: Rc::new(move |app: &mut Tern, text: &str| {
			set(&mut app.session.settings, text.to_owned());
			save_soon(app);
		}),
	};
	let picker = pathpick::mount(app, ctl, &opts);
	app.prefs.git.pickers.push(picker);
}

/// SSH: the agent switch, key paths and copying the public key.
fn ssh(app: &mut Tern) {
	let sec = section(app, "SSH");
	switch(
		app,
		sec,
		"Use the SSH agent",
		"Authenticate to SSH remotes through the system agent and ~/.ssh/config.",
		|s| s.git.use_local_ssh_agent,
		|s, v| s.git.use_local_ssh_agent = v,
	);
	path(
		app,
		sec,
		"Private key",
		"Used when the agent is off.",
		"~/.ssh/id_ed25519",
		|s| s.git.ssh_private_key.clone(),
		|s, v| s.git.ssh_private_key = v,
	);
	path(
		app,
		sec,
		"Public key",
		"Add it to your git host.",
		"~/.ssh/id_ed25519.pub",
		|s| s.git.ssh_public_key.clone(),
		|s, v| s.git.ssh_public_key = v,
	);
	let ctl = actions(app, sec, "Copy public key", "Puts the public key on the clipboard.");
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| {
			let text = app.session.settings.git.ssh_public_key.clone();
			let file = pathpick::expand(&text, stencil_platform::user::home().as_deref());
			match std::fs::read_to_string(&file) {
				Ok(key) if !text.trim().is_empty() => menus::copy(app, key.trim()),
				result => {
					if !text.trim().is_empty() && let Err(error) = result {
						tracing::warn!(path = %file.display(), error = %error, "cannot read the public key");
					}
					app.session.repos.notes.push(Level::Error, "No public key to copy", "choose the .pub file first");
					app.render();
				},
			}
		}}><i:copy/>"Copy"</button>
	);
}

/// Signing: the GPG program and key, and what signs by default.
fn signing(app: &mut Tern) {
	let sec = section(app, "Signing");
	path(
		app,
		sec,
		"GPG program",
		"gpg, or the full path to it.",
		"gpg",
		|s| s.git.gpg_program.clone(),
		|s, v| s.git.gpg_program = v,
	);
	text(
		app,
		sec,
		"Signing key",
		"Key id; empty uses git's user.signingkey.",
		"Default key",
		|s| s.git.gpg_key_id.clone(),
		|s, v| s.git.gpg_key_id = v,
	);
	switch(
		app,
		sec,
		"Sign commits",
		"Add -S to every commit.",
		|s| s.git.sign_commits_by_default,
		|s, v| s.git.sign_commits_by_default = v,
	);
	switch(
		app,
		sec,
		"Sign tags",
		"Create signed (-s) tags.",
		|s| s.git.sign_tags_by_default,
		|s, v| s.git.sign_tags_by_default = v,
	);
}

// ---------------------------------------------------------- tools, notes

/// The external editor, the git executable and which results toast.
fn tools(app: &mut Tern) {
	let sec = section(app, "External editor");
	text(
		app,
		sec,
		"Editor",
		"Runs with the file or repository path; empty uses the system handler.",
		"code --wait",
		|s| s.git.external_editor.clone(),
		|s, v| s.git.external_editor = v,
	);
	let has_repo = focused_root(app).is_some();
	let hint = if has_repo {
		"Opens the focused repository."
	} else {
		"Focus a git block or a terminal in a checkout to try it."
	};
	let ctl = actions(app, sec, "Try it", hint);
	let ui = &mut app.ui;
	let open = ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| {
			if let Some(root) = focused_root(app) {
				menus::external_editor(app, &Origin::repo(root), None);
			}
		}}><i:open/>"Open editor"</button>
	)
	.root;
	ui.set_attr(open, "disabled", !has_repo);

	let sec = section(app, "Git executable");
	switch(
		app,
		sec,
		"Custom git executable",
		"Run the program below instead of git from PATH.",
		|s| s.git.use_git_executable,
		|s, v| s.git.use_git_executable = v,
	);
	path(
		app,
		sec,
		"Git executable",
		"Path or command name.",
		"git",
		|s| s.git.git_executable.clone(),
		|s, v| s.git.git_executable = v,
	);

	let sec = section(app, "Git notifications");
	switch(
		app,
		sec,
		"Operation succeeded",
		"Checkouts, commits, pushes…",
		|s| s.git.notify_operation_success,
		|s, v| s.git.notify_operation_success = v,
	);
	switch(
		app,
		sec,
		"Operation failed",
		"With git's error message.",
		|s| s.git.notify_operation_failure,
		|s, v| s.git.notify_operation_failure = v,
	);
	switch(
		app,
		sec,
		"Fetch results",
		"When a background fetch finishes.",
		|s| s.git.notify_fetch_results,
		|s, v| s.git.notify_fetch_results = v,
	);
}

// --------------------------------------------------------------------- ai

/// AI: the effective configuration, endpoint, model and key.
fn ai(app: &mut Tern) {
	let config = app.session.settings.git.ai_config();
	let env = |key: &str| std::env::var_os(key).is_some_and(|v| !v.is_empty());
	let sec = section(app, "AI assistant");
	let ui = &mut app.ui;
	let (ok, line) = if config.is_configured() {
		(true, format!("Ready · {}", config.model))
	} else {
		(false, String::from("Not configured: add an endpoint below"))
	};
	let icon = if ok { Icon::Check } else { Icon::Info };
	ui!(ui, sec =>
		<div class="pf-status" class:ok={ok}>
			{icon}
			<span>{line}</span>
			<span class="mono dim">{config.endpoint}</span>
		</div>
	);
	let overridden = |key: &str| {
		if env(key) {
			format!("Overridden by {key}.")
		} else {
			String::new()
		}
	};
	let hint = format!(
		"An OpenAI-compatible chat-completions URL, for explaining commits and writing messages. {}",
		overridden(ENDPOINT_ENV)
	);
	text(
		app,
		sec,
		"Endpoint",
		hint.trim_end(),
		"https://api.example.com/v1/chat/completions",
		|s| s.git.ai_endpoint.clone(),
		|s, v| s.git.ai_endpoint = v,
	);
	let hint = format!("Empty uses {DEFAULT_MODEL}. {}", overridden(MODEL_ENV));
	text(
		app,
		sec,
		"Model",
		hint.trim_end(),
		DEFAULT_MODEL,
		|s| s.git.ai_model.clone(),
		|s, v| s.git.ai_model = v,
	);
	let hint = format!("Sent as a bearer token; empty sends none. {}", overridden(KEY_ENV));
	let ctl = row(app, sec, "API key", hint.trim_end());
	stack(app, ctl);
	let key = app.session.settings.git.ai_key.clone();
	if key.is_empty() || app.prefs.git.edit_key {
		let input = text_input(app, ctl, "sk-…", &key, |s, v| s.git.ai_key = v);
		if app.prefs.git.edit_key {
			app.ui.focus(input);
		}
		return;
	}
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="gp-secret">
			<span class="mono">{mask(&key)}</span>
			<button class="btn sm quiet" on:click={|app: &mut Tern, _| {
				app.prefs.git.edit_key = true;
				refresh(app);
				app.render();
			}}>"Change"</button>
			<button class="btn sm quiet" on:click={|app: &mut Tern, _| {
				app.session.settings.git.ai_key.clear();
				save_soon(app);
				refresh(app);
				app.render();
			}}>"Remove"</button>
		</div>
	);
}

/// `key` hidden but for its last four characters.
fn mask(key: &str) -> String {
	let n = key.chars().count();
	let tail: String = key.chars().skip(n.saturating_sub(4)).collect();
	format!("{}{tail}", "•".repeat(n.saturating_sub(4).clamp(4, 12)))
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
			let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
			return Some((name.unwrap_or_else(|| dir.display().to_string()), None));
		},
		Opening::Failed(_) => return None,
	};
	follow(app, &root);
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
	let sec = section(app, "Repository");
	let ui = &mut app.ui;
	match &state {
		None => {
			ui!(ui, sec =>
				<div class="pf-status"><i:info/><span>"No repository: focus a git block or a terminal in a checkout to set up its git-flow, LFS and sparse checkout."</span></div>
			);
		},
		Some((name, None)) => {
			ui!(ui, sec =>
				<div class="pf-status loading"><i class="gp-spin"/><span>"Reading repository settings…"</span>
					<span class="mono dim">{name.clone()}</span></div>
			);
		},
		Some((name, Some(_))) => {
			ui!(ui, sec =>
				<div class="pf-status ok"><i:check/><span>"The focused repository"</span>
					<span class="mono dim">{name.clone()}</span></div>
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
	let sec = section(app, "Git-flow");
	let current = prefs.and_then(|p| p.gitflow.clone());
	let ui = &mut app.ui;
	if let Some(flow) = &current {
		ui!(ui, sec =>
			<div class="pf-status ok"><i:check/><span>"Initialized in this repository"</span>
				<span class="mono dim">{format!("{} · {}", flow.main, flow.develop)}</span></div>
		);
		let grid = ui!(ui, sec => <dl class="pf-dl"/>).root;
		for (k, v) in flow_rows(flow) {
			ui!(ui, grid => <dt>{k}</dt>);
			ui!(ui, grid => <dd class="mono">{v}</dd>);
		}
	} else if prefs.is_some() {
		ui!(ui, sec => <div class="pf-status"><i:info/><span>"git-flow is not set up here yet"</span></div>);
	}
	let hint = if current.is_some() {
		"Default for other repositories."
	} else {
		""
	};
	let fields: [(&str, &str, Get<String>, Set<String>); 5] = [
		("Production branch", "main", |s| s.git.gitflow.main.clone(), |s, v| s.git.gitflow.main = v),
		(
			"Development branch",
			"develop",
			|s| s.git.gitflow.develop.clone(),
			|s, v| s.git.gitflow.develop = v,
		),
		(
			"Feature prefix",
			"feature/",
			|s| s.git.gitflow.feature.clone(),
			|s, v| s.git.gitflow.feature = v,
		),
		(
			"Release prefix",
			"release/",
			|s| s.git.gitflow.release.clone(),
			|s, v| s.git.gitflow.release = v,
		),
		(
			"Hotfix prefix",
			"hotfix/",
			|s| s.git.gitflow.hotfix.clone(),
			|s, v| s.git.gitflow.hotfix = v,
		),
	];
	for (label, placeholder, get, set) in fields {
		text(app, sec, label, hint, placeholder, get, set);
	}
	if prefs.is_some() && current.is_none() {
		let ctl = actions(
			app,
			sec,
			"Initialize",
			"Writes gitflow.* to .git/config and creates the development branch.",
		);
		let ui = &mut app.ui;
		ui!(ui, ctl =>
			<button class="btn sm accent" on:click={|app: &mut Tern, _| {
				let flow = app.session.settings.git.gitflow.clone();
				run(app, Op::GitflowInit(flow));
			}}><i:flow/>"Initialize git-flow"</button>
		);
	}
}

/// Label/value rows of a git-flow configuration.
fn flow_rows(flow: &Gitflow) -> [(&'static str, String); 5] {
	[
		("Production", flow.main.clone()),
		("Development", flow.develop.clone()),
		("Features", flow.feature.clone()),
		("Releases", flow.release.clone()),
		("Hotfixes", flow.hotfix.clone()),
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
	let sec = section(app, "Large file storage");
	let ui = &mut app.ui;
	if prefs.lfs_installed {
		ui!(ui, sec => <div class="pf-status ok"><i:check/><span>"Git LFS is set up for this repository"</span></div>);
	} else {
		ui!(ui, sec =>
			<div class="pf-status warn"><i:warn/><span>"Git LFS isn't set up. Install it, then run"</span>
				<code class="mono">"git lfs install"</code>
				<button class="icon-btn" title="Copy" on:click={|app: &mut Tern, _| menus::copy(app, "git lfs install")}><i:copy/></button>
			</div>
		);
	}
	let list = ui!(ui, sec => <div class="pf-list"/>).root;
	if prefs.lfs_patterns.is_empty() {
		ui!(ui, list => <div class="pf-empty">"No patterns yet: files are stored in git as usual."</div>);
	}
	for pattern in &prefs.lfs_patterns {
		let p = pattern.clone();
		ui!(ui, list =>
			<div class="pf-item"><i:database/><span class="mono">{pattern.clone()}</span>
				<button class="icon-btn" title="Stop tracking"
					on:click={move |app: &mut Tern, _| run(app, Op::LfsUntrack(p.clone()))}><i:x/></button>
			</div>
		);
	}
	let r = ui!(ui, sec =>
		<div class="pf-inline">
			<input ref=input class="pf-in mono" placeholder="*.psd" autocomplete="off" spellcheck="false"/>
			<button ref=add class="btn sm"><i:plus/>"Track"</button>
		</div>
	);
	let input = r.input;
	ui.on(r.add, EventKind::Click, move |app: &mut Tern, _| track(app, input));
	ui.on(input, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.key == Some(KeyName::Enter) {
			ev.prevent();
			track(app, input);
		}
	});
	let ctl = actions(app, sec, "Objects", "Download, upload or clean up LFS content.");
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
	let sec = section(app, "Sparse checkout");
	let ui = &mut app.ui;
	if sparse.is_some() {
		ui!(ui, sec => <div class="pf-status ok"><i:check/><span>"Sparse checkout is on"</span></div>);
	} else {
		ui!(ui, sec => <div class="pf-status"><i:info/><span>"Every file is checked out"</span></div>);
	}
	let r = ui!(ui, sec =>
		<div class="gp-sparse">
			<textarea ref=area class="pf-area mono" spellcheck="false"/>
			<div class="pf-hint">"One directory per line; files at the top level always stay."</div>
			<div class="pf-btns">
				<button ref=apply class="btn sm accent"><i:check/>"Apply"</button>
				<button ref=off class="btn sm"><i:x/>"Disable"</button>
			</div>
		</div>
	);
	ui.set_attr(r.area, "placeholder", "src/app\ndocs");
	ui.set_input_value(r.area, sparse.unwrap_or_default());
	ui.set_attr(r.off, "disabled", sparse.is_none());
	let area = r.area;
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| {
		let paths = app.ui.input_value(area).trim().to_owned();
		run(app, Op::SparseSet(paths));
	});
	ui.on(r.off, EventKind::Click, |app: &mut Tern, _| run(app, Op::SparseDisable));
}

#[cfg(test)]
mod tests {
	use stencil_git::{Identity, settings::Profile};

	use super::{mask, profile_problem};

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

	#[test]
	fn keys_are_masked_to_their_tail() {
		assert_eq!(mask("sk-abcdefgh1234"), "•••••••••••1234");
		assert_eq!(mask("ab"), "••••ab");
	}
}
