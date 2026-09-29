//! The preferences pages' contents.

use stencil_icons::Icon;
use stencil_kit::prefs::{Steps, actions, segmented, stepper, switch, text, text_input};
use stencil_ui::{Event, ui};

use super::{Get, Kraken, Page, Set, path, refresh, row, save, save_soon, section};
use crate::{
	ai::{ENDPOINT_ENV, KEY_ENV, MODEL_ENV},
	git::{
		Encoding, Identity,
		model::{LfsOp, PullMode},
		ops::{Gitflow, Op},
	},
	settings::{
		EDITOR_FONT_MAX, EDITOR_FONT_MIN, MIN_INITIAL_COMMITS, Profile, Settings, ThemePref,
	},
	view::{fmt, menus, pathpick::Kind},
};

/// Builds `page`'s sections into the document.
pub fn build(app: &mut Kraken, page: Page) {
	match page {
		Page::General => general(app),
		Page::Appearance => appearance(app),
		Page::Profiles => profiles(app),
		Page::Ssh => ssh(app),
		Page::Signing => signing(app),
		Page::Tools => tools(app),
		Page::Notifications => notifications(app),
		Page::Editor => editor(app),
		Page::Terminal => terminal(app),
		Page::Ai => ai(app),
		Page::Experimental => experimental(app),
		Page::Encoding => encoding(app),
		Page::Gitflow => gitflow(app),
		Page::Lfs => lfs(app),
		Page::Sparse => sparse(app),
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

// ---------------------------------------------------------------- general

/// General: fetching, history, repositories.
fn general(app: &mut Kraken) {
	let sec = section(app, "Fetching");
	stepper(
		app,
		sec,
		"Auto-fetch",
		"Fetch every remote in the background at this interval.",
		|s| wide(s.auto_fetch_minutes),
		|s, v| s.auto_fetch_minutes = narrow(v),
		Steps { min: 0, max: 120, step: 1, unit: "min", zero: Some("Off") },
	);
	switch(
		app,
		sec,
		"Prune on fetch",
		"Remove remote-tracking branches deleted on the remote.",
		|s| s.auto_prune,
		|s, v| {
			s.auto_prune = v;
		},
	);
	segmented(
		app,
		sec,
		"Pull button",
		"How the toolbar's Pull integrates the upstream.",
		&[
			(PullMode::FetchAll, "Fetch only"),
			(PullMode::FastForward, "Fast-forward"),
			(PullMode::FastForwardOnly, "FF only"),
			(PullMode::Rebase, "Rebase"),
		],
		|s| s.pull_mode,
		|s, v| s.pull_mode = v,
	);

	let sec = section(app, "History");
	stepper(
		app,
		sec,
		"Commits loaded first",
		"History depth read when a repository opens.",
		|s| i64::try_from(s.initial_commits).unwrap_or(i64::MAX),
		|s, v| s.initial_commits = usize::try_from(v).unwrap_or(MIN_INITIAL_COMMITS),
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
		|s| s.lazy_load_commits,
		|s, v| {
			s.lazy_load_commits = v;
		},
	);
	switch(
		app,
		sec,
		"Show all commits",
		"Include commits no branch or tag reaches.",
		|s| s.show_all_commits,
		|s, v| {
			s.show_all_commits = v;
		},
	);

	let sec = section(app, "Repositories");
	text(
		app,
		sec,
		"Default branch",
		"The first branch of repositories you create.",
		"main",
		|s| s.default_branch_name.clone(),
		|s, v| s.default_branch_name = v,
	);
	switch(
		app,
		sec,
		"Keep submodules updated",
		"Update submodules after checkout and pull.",
		|s| s.keep_submodules_updated,
		|s, v| s.keep_submodules_updated = v,
	);
	switch(
		app,
		sec,
		"Delete .orig files after merging",
		"Clean up the backups merge tools leave behind.",
		|s| s.delete_orig_after_merge,
		|s, v| s.delete_orig_after_merge = v,
	);
	switch(
		app,
		sec,
		"Reopen tabs on launch",
		"Restore the repositories that were open.",
		|s| s.remember_tabs,
		|s, v| {
			s.remember_tabs = v;
		},
	);
	let n = app.session.settings.recent.len();
	let ctl = actions(
		app,
		sec,
		"Recent repositories",
		&format!("{} on the welcome screen.", fmt::count(n, "repository", "repositories")),
	);
	let ui = &mut app.ui;
	let clear = ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Kraken, _| {
			app.session.settings.recent.clear();
			refresh(app);
			save(app);
		}}><i:trash/>"Clear list"</button>
	)
	.root;
	ui.set_attr(clear, "disabled", n == 0);
}

// ------------------------------------------------------------- appearance

/// Appearance: theme tiles, graph columns, layout.
fn appearance(app: &mut Kraken) {
	let sec = section(app, "Theme");
	let current = app.session.settings.theme;
	let ui = &mut app.ui;
	let tiles = ui!(ui, sec => <div class="kp-themes" role="radiogroup"/>).root;
	for (theme, label, icon) in [
		(ThemePref::System, "System", Icon::Laptop),
		(ThemePref::Light, "Light", Icon::Sun),
		(ThemePref::Dark, "Dark", Icon::Moon),
	] {
		let kind = match theme {
			ThemePref::System => "sys",
			ThemePref::Light => "light",
			ThemePref::Dark => "dark",
		};
		let r = ui!(ui, tiles =>
			<button class="kp-theme" class:on={theme == current} role="radio"
				on:click={move |app: &mut Kraken, ev: &mut Event| {
					if let Some(group) = app.ui.closest(ev.current, ".kp-themes") {
						for tile in app.ui.children(group).to_vec() {
							app.ui.toggle_class(tile, "on", tile == ev.current);
						}
					}
					app.session.settings.theme = theme;
					save(app);
				}}>
				<span ref=mock class="mock">
					<i class="m-side"/><i class="m-panel"><b/><b/><b/></i>
				</span>
				<span class="lbl">{icon}{label}</span>
			</button>
		);
		ui.add_class(r.mock, kind);
	}

	let sec = section(app, "Graph columns");
	switch(
		app,
		sec,
		"Author",
		"Avatar and name of each commit's author.",
		|s| s.show_commit_author,
		|s, v| {
			s.show_commit_author = v;
		},
	);
	switch(
		app,
		sec,
		"Date",
		"When each commit was made.",
		|s| s.show_commit_date,
		|s, v| s.show_commit_date = v,
	);
	switch(
		app,
		sec,
		"SHA",
		"The abbreviated commit id.",
		|s| s.show_commit_sha,
		|s, v| s.show_commit_sha = v,
	);

	let sec = section(app, "Layout");
	switch(
		app,
		sec,
		"Compact sidebar",
		"Shrink the sidebar to an icon rail (press [ anywhere).",
		|s| s.sidebar_collapsed,
		|s, v| {
			s.sidebar_collapsed = v;
		},
	);
	let ctl = actions(
		app,
		sec,
		"Panel sizes",
		"Column widths, the inspector width and the terminal height.",
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Kraken, _| {
			let d = Settings::default();
			let s = &mut app.session.settings;
			s.ref_column_width = d.ref_column_width;
			s.graph_column_width = d.graph_column_width;
			s.message_column_width = d.message_column_width;
			s.inspector_width = d.inspector_width;
			s.terminal_height = d.terminal_height;
			save(app);
		}}><i:rewind/>"Reset sizes"</button>
	);
}

// --------------------------------------------------------------- profiles

/// Profiles: the identity radio list and the add form.
fn profiles(app: &mut Kraken) {
	let sec = section(app, "Identity");
	let settings = &app.session.settings;
	let (list, picked) = (settings.profiles.clone(), settings.profile.clone());
	let ui = &mut app.ui;
	let group = ui!(ui, sec => <div class="kp-profiles" role="radiogroup"/>).root;
	ui!(ui, group =>
		<button class="kp-prof" class:on={picked.is_none()} role="radio"
			on:click={|app: &mut Kraken, _| {
				app.session.settings.profile = None;
				save(app);
			}}>
			<span class="radio"/>
			<span class="kp-prof-ic"><i:branch/></span>
			<span class="who"><span class="t">"Git configuration"</span><span class="s">"user.name and user.email from git config"</span></span>
		</button>
	);
	for profile in list {
		let on = picked.as_deref() == Some(profile.name.as_str());
		let (name, del) = (profile.name.clone(), profile.name.clone());
		let r = ui!(ui, group =>
			<button class="kp-prof" class:on={on} role="radio"
				on:click={move |app: &mut Kraken, _| {
					app.session.settings.profile = Some(name.clone());
					save(app);
				}}>
				<span class="radio"/>
				<span ref=av class="kp-prof-ic av">{stencil_kit::initials(&profile.identity.name)}</span>
				<span class="who">
					<span class="t">{profile.name.clone()}</span>
					<span class="s mono">{format!("{} <{}>", profile.identity.name, profile.identity.email)}</span>
				</span>
				<span class="icon-btn del" title="Delete profile"
					on:click={move |app: &mut Kraken, ev: &mut Event| {
						ev.stop();
						let s = &mut app.session.settings;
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
		<div class="kp-add">
			<div class="kp-add-grid">
				<label class="kp-fld"><span>"Profile"</span><input ref=name class="pf-in" placeholder="Work" autocomplete="off" spellcheck="false"/></label>
				<label class="kp-fld"><span>"Author name"</span><input ref=author class="pf-in" placeholder="Ada Lovelace" autocomplete="off" spellcheck="false"/></label>
				<label class="kp-fld"><span>"Email"</span><input ref=email class="pf-in mono" placeholder="ada@example.com" autocomplete="off" spellcheck="false"/></label>
			</div>
			<div class="kp-add-foot">
				<span ref=error class="kp-err"/>
				<button ref=add class="btn sm accent"><i:plus/>"Add profile"</button>
			</div>
		</div>
	);
	let (name, author, email, error) = (r.name, r.author, r.email, r.error);
	let add = move |app: &mut Kraken, _: &mut Event| {
		let value = |app: &Kraken, node| app.ui.input_value(node).trim().to_owned();
		let (n, a, e) = (value(app, name), value(app, author), value(app, email));
		let problem = profile_problem(&app.session.settings.profiles, &n, &a, &e);
		if let Some(problem) = problem {
			app.ui.set_text(error, problem);
			return;
		}
		let s = &mut app.session.settings;
		if s.profiles.is_empty() {
			s.profile = Some(n.clone());
		}
		s.profiles
			.push(Profile { name: n, identity: Identity { name: a, email: e } });
		save(app);
	};
	ui.on(r.add, stencil_ui::EventKind::Click, add);
	for input in [name, author, email] {
		ui.on(input, stencil_ui::EventKind::KeyDown, move |app: &mut Kraken, ev: &mut Event| {
			if ev.key == Some(stencil_ui::Key::Enter) {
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

/// SSH: agent switch and key paths.
fn ssh(app: &mut Kraken) {
	let sec = section(app, "Authentication");
	switch(
		app,
		sec,
		"Use the SSH agent",
		"Authenticate through the system agent and ~/.ssh/config.",
		|s| s.use_local_ssh_agent,
		|s, v| s.use_local_ssh_agent = v,
	);
	let sec = section(app, "Keys");
	path(
		app,
		sec,
		"Private key",
		"Used when the agent is off.",
		Kind::File,
		"~/.ssh/id_ed25519",
		|s| s.ssh_private_key.clone(),
		|s, v| s.ssh_private_key = v,
	);
	path(
		app,
		sec,
		"Public key",
		"Add it to your git host.",
		Kind::File,
		"~/.ssh/id_ed25519.pub",
		|s| s.ssh_public_key.clone(),
		|s, v| s.ssh_public_key = v,
	);
	let ctl = actions(app, sec, "Copy public key", "Puts the public key on the clipboard.");
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Kraken, _| {
			let text = app.session.settings.ssh_public_key.clone();
			let file = crate::view::pathpick::expand(&text, stencil_platform::user::home().as_deref());
			match std::fs::read_to_string(&file) {
				Ok(key) if !text.trim().is_empty() => menus::copy(app, key.trim()),
				_ => {
					app.session.notes.push(crate::session::notes::Level::Error, "No public key to copy", "choose the .pub file first");
					app.render();
				},
			}
		}}><i:copy/>"Copy"</button>
	);
}

/// Signing: GPG program and key, defaults.
fn signing(app: &mut Kraken) {
	let sec = section(app, "GPG");
	path(
		app,
		sec,
		"GPG program",
		"gpg, or the full path to it.",
		Kind::File,
		"gpg",
		|s| s.gpg_program.clone(),
		|s, v| {
			s.gpg_program = v;
		},
	);
	text(
		app,
		sec,
		"Signing key",
		"Key id; empty uses git's user.signingkey.",
		"Default key",
		|s| s.gpg_key_id.clone(),
		|s, v| {
			s.gpg_key_id = v;
		},
	);
	let sec = section(app, "Defaults");
	switch(
		app,
		sec,
		"Sign commits",
		"Add -S to every commit.",
		|s| s.sign_commits_by_default,
		|s, v| {
			s.sign_commits_by_default = v;
		},
	);
	switch(
		app,
		sec,
		"Sign tags",
		"Create signed (-s) tags.",
		|s| s.sign_tags_by_default,
		|s, v| {
			s.sign_tags_by_default = v;
		},
	);
}

// ---------------------------------------------------------- tools, notes

/// External tools: editor and terminal commands, test launchers.
fn tools(app: &mut Kraken) {
	let sec = section(app, "Commands");
	text(
		app,
		sec,
		"Editor",
		"Runs with the file or repository path; empty uses the system handler.",
		"code --wait",
		|s| s.external_editor.clone(),
		|s, v| s.external_editor = v,
	);
	text(
		app,
		sec,
		"Terminal",
		"Runs with the repository path.",
		"open -a Terminal",
		|s| s.external_terminal.clone(),
		|s, v| {
			s.external_terminal = v;
		},
	);
	switch(
		app,
		sec,
		"Show arguments",
		"Say which command line ran when launching.",
		|s| s.show_external_tool_arguments,
		|s, v| s.show_external_tool_arguments = v,
	);
	let has_repo = app.session.repo().is_some();
	let hint = if has_repo {
		"Opens the current repository."
	} else {
		"Open a repository to try them."
	};
	let ctl = actions(app, sec, "Try them", hint);
	let ui = &mut app.ui;
	let r = ui!(ui, ctl =>
		<div class="pf-btns">
			<button ref=editor class="btn sm" on:click={|app: &mut Kraken, _| menus::external_editor(app, None)}><i:open/>"Open editor"</button>
			<button ref=term class="btn sm" on:click={|app: &mut Kraken, _| menus::external_terminal(app)}><i:terminal/>"Open terminal"</button>
		</div>
	);
	ui.set_attr(r.editor, "disabled", !has_repo);
	ui.set_attr(r.term, "disabled", !has_repo);
}

/// Notifications: which results toast.
fn notifications(app: &mut Kraken) {
	let sec = section(app, "Toasts");
	switch(
		app,
		sec,
		"Operation succeeded",
		"Checkouts, commits, pushes…",
		|s| s.notify_operation_success,
		|s, v| {
			s.notify_operation_success = v;
		},
	);
	switch(
		app,
		sec,
		"Operation failed",
		"With git's error message.",
		|s| s.notify_operation_failure,
		|s, v| {
			s.notify_operation_failure = v;
		},
	);
	switch(
		app,
		sec,
		"Fetch results",
		"When a background fetch finishes.",
		|s| s.notify_fetch_results,
		|s, v| {
			s.notify_fetch_results = v;
		},
	);
}

// ------------------------------------------------------- editor, terminal

/// Editor: font size and diff defaults.
fn editor(app: &mut Kraken) {
	let sec = section(app, "Text");
	stepper(
		app,
		sec,
		"Font size",
		"Diffs and the file view.",
		|s| wide(s.editor_font_size),
		|s, v| s.editor_font_size = narrow(v),
		Steps {
			min:  wide(EDITOR_FONT_MIN),
			max:  wide(EDITOR_FONT_MAX),
			step: 1,
			unit: "px",
			zero: None,
		},
	);
	switch(
		app,
		sec,
		"Spell-check messages",
		"Underline misspellings in commit messages.",
		|s| s.spell_check,
		|s, v| {
			s.spell_check = v;
		},
	);
	let sec = section(app, "Diffs");
	switch(
		app,
		sec,
		"Side by side",
		"Old and new in two columns (else unified).",
		|s| s.diff_split,
		|s, v| s.diff_split = v,
	);
	switch(
		app,
		sec,
		"Open as whole file",
		"Show the full file instead of the changed hunks.",
		|s| s.diff_file_view,
		|s, v| {
			s.diff_file_view = v;
		},
	);
	switch(
		app,
		sec,
		"File tree",
		"List changed files as a folder tree (else flat paths).",
		|s| s.path_tree,
		|s, v| s.path_tree = v,
	);
}

/// Terminal: font size.
fn terminal(app: &mut Kraken) {
	let sec = section(app, "Text");
	stepper(
		app,
		sec,
		"Font size",
		"The embedded terminal's grid.",
		|s| wide(s.terminal_font_size),
		|s, v| s.terminal_font_size = narrow(v),
		Steps { min: 9, max: 24, step: 1, unit: "px", zero: None },
	);
	let sec = section(app, "Shell");
	let ctl = actions(app, sec, "Drawer", "Starts your login shell in the repository root.");
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Kraken, _| {
			super::close(app);
			app.session.set_terminal(true);
			app.render();
		}}><i:terminal/>"Open terminal"</button>
	);
}

// --------------------------------------------------------------------- ai

/// AI: endpoint, model, key and the effective configuration.
fn ai(app: &mut Kraken) {
	let config = app.session.settings.ai_config();
	let env = |key: &str| std::env::var_os(key).is_some_and(|v| !v.is_empty());
	let sec = section(app, "Status");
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
	let sec = section(app, "Provider");
	let overridden = |key: &str| {
		if env(key) {
			format!("Overridden by {key}.")
		} else {
			String::new()
		}
	};
	let hint = format!("An OpenAI-compatible chat-completions URL. {}", overridden(ENDPOINT_ENV));
	text(
		app,
		sec,
		"Endpoint",
		hint.trim_end(),
		"https://api.example.com/v1/chat/completions",
		|s| s.ai_endpoint.clone(),
		|s, v| {
			s.ai_endpoint = v;
		},
	);
	let hint = format!("Empty uses {}. {}", crate::ai::DEFAULT_MODEL, overridden(MODEL_ENV));
	text(
		app,
		sec,
		"Model",
		hint.trim_end(),
		crate::ai::DEFAULT_MODEL,
		|s| s.ai_model.clone(),
		|s, v| s.ai_model = v,
	);
	let hint = format!("Sent as a bearer token; empty sends none. {}", overridden(KEY_ENV));
	let ctl = row(app, sec, "API key", hint.trim_end());
	let key = app.session.settings.ai_key.clone();
	if key.is_empty() || app.prefs.edit_key {
		let input = text_input(app, ctl, "sk-…", &key, |s, v| s.ai_key = v);
		if app.prefs.edit_key {
			app.ui.focus(input);
		}
		return;
	}
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="kp-secret">
			<span class="mono">{mask(&key)}</span>
			<button class="btn sm quiet" on:click={|app: &mut Kraken, _| {
				app.prefs.edit_key = true;
				refresh(app);
				app.render();
			}}>"Change"</button>
			<button class="btn sm quiet" on:click={|app: &mut Kraken, _| {
				app.session.settings.ai_key.clear();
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

// ----------------------------------------------------------- experimental

/// Experimental switches and the git executable.
fn experimental(app: &mut Kraken) {
	let sec = section(app, "Git");
	switch(
		app,
		sec,
		"Custom git executable",
		"Run the program below instead of git from PATH.",
		|s| s.use_git_executable,
		|s, v| s.use_git_executable = v,
	);
	path(
		app,
		sec,
		"Git executable",
		"Path or command name.",
		Kind::File,
		"git",
		|s| s.git_executable.clone(),
		|s, v| {
			s.git_executable = v;
		},
	);
	switch(
		app,
		sec,
		"Extended logging",
		"Log every git command Kraken runs.",
		|s| s.extended_logging,
		|s, v| {
			s.extended_logging = v;
		},
	);
	let sec = section(app, "Collaboration");
	switch(
		app,
		sec,
		"Conflict prediction",
		"Warn about conflicts with the upstream before merging.",
		|s| s.proactive_conflict_detection,
		|s, v| s.proactive_conflict_detection = v,
	);
	switch(
		app,
		sec,
		"Share branch status",
		"Let collaborators see what you are working on.",
		|s| s.share_branch_status,
		|s, v| {
			s.share_branch_status = v;
		},
	);
	switch(
		app,
		sec,
		"Agents panel",
		"Show agent runs next to the graph.",
		|s| s.show_agents,
		|s, v| s.show_agents = v,
	);
}

// ------------------------------------------------------------- repository

/// A card saying the repository state is loading; returns whether it is.
fn loading(app: &mut Kraken) -> bool {
	if app.session.repo().is_some_and(|r| r.prefs.is_some()) {
		return false;
	}
	let doc = app.prefs.kit.doc();
	let ui = &mut app.ui;
	ui!(ui, doc => <div class="pf-status loading"><i class="kp-spin"/><span>"Reading repository settings…"</span></div>);
	true
}

/// Runs `op` in the active repository.
fn run(app: &mut Kraken, op: Op) {
	app.session.run(op);
	app.render();
}

/// Encoding: how blobs decode.
fn encoding(app: &mut Kraken) {
	let sec = section(app, "Decoding");
	segmented(
		app,
		sec,
		"Text encoding",
		"Applies to diffs and file views in every repository.",
		&[(Encoding::Utf8, "UTF-8"), (Encoding::Latin1, "Latin-1 (ISO-8859-1)")],
		|s| s.encoding,
		|s, v| s.encoding = v,
	);
}

/// Git-flow: names, status, initialization.
fn gitflow(app: &mut Kraken) {
	if loading(app) {
		return;
	}
	let current = app
		.session
		.repo()
		.and_then(|r| r.prefs.as_ref())
		.and_then(|p| p.gitflow.clone());
	let sec = section(app, "Status");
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
	} else {
		ui!(ui, sec => <div class="pf-status"><i:info/><span>"git-flow is not set up here yet"</span></div>);
	}
	let sec = section(
		app,
		if current.is_some() {
			"Defaults for other repositories"
		} else {
			"Branches"
		},
	);
	let fields: [(&str, &str, Get<String>, Set<String>); 5] = [
		("Production branch", "main", |s| s.gitflow.main.clone(), |s, v| s.gitflow.main = v),
		(
			"Development branch",
			"develop",
			|s| s.gitflow.develop.clone(),
			|s, v| s.gitflow.develop = v,
		),
		("Feature prefix", "feature/", |s| s.gitflow.feature.clone(), |s, v| s.gitflow.feature = v),
		("Release prefix", "release/", |s| s.gitflow.release.clone(), |s, v| s.gitflow.release = v),
		("Hotfix prefix", "hotfix/", |s| s.gitflow.hotfix.clone(), |s, v| s.gitflow.hotfix = v),
	];
	for (label, placeholder, get, set) in fields {
		text(app, sec, label, "", placeholder, get, set);
	}
	if current.is_none() {
		let ctl = actions(
			app,
			sec,
			"Initialize",
			"Writes gitflow.* to .git/config and creates the development branch.",
		);
		let ui = &mut app.ui;
		ui!(ui, ctl =>
			<button class="btn sm accent" on:click={|app: &mut Kraken, _| {
				let flow = app.session.settings.gitflow.clone();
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

/// LFS: install state, tracked patterns, transfers.
fn lfs(app: &mut Kraken) {
	if loading(app) {
		return;
	}
	let Some(prefs) = app.session.repo().and_then(|r| r.prefs.clone()) else {
		return;
	};
	let sec = section(app, "Status");
	let ui = &mut app.ui;
	if prefs.lfs_installed {
		ui!(ui, sec => <div class="pf-status ok"><i:check/><span>"Git LFS is set up for this repository"</span></div>);
	} else {
		ui!(ui, sec =>
			<div class="pf-status warn"><i:warn/><span>"Git LFS isn't set up. Install it, then run"</span>
				<code class="mono">"git lfs install"</code>
				<button class="icon-btn" title="Copy" on:click={|app: &mut Kraken, _| menus::copy(app, "git lfs install")}><i:copy/></button>
			</div>
		);
	}
	let sec = section(app, "Tracked patterns");
	let ui = &mut app.ui;
	let list = ui!(ui, sec => <div class="pf-list"/>).root;
	if prefs.lfs_patterns.is_empty() {
		ui!(ui, list => <div class="pf-empty">"No patterns yet: files are stored in git as usual."</div>);
	}
	for pattern in &prefs.lfs_patterns {
		let p = pattern.clone();
		ui!(ui, list =>
			<div class="pf-item"><i:database/><span class="mono">{pattern.clone()}</span>
				<button class="icon-btn" title="Stop tracking"
					on:click={move |app: &mut Kraken, _| run(app, Op::LfsUntrack(p.clone()))}><i:x/></button>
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
	let track = move |app: &mut Kraken, _: &mut Event| {
		let pattern = app.ui.input_value(input).trim().to_owned();
		if !pattern.is_empty() {
			app.ui.set_input_value(input, "");
			run(app, Op::LfsTrack(pattern));
		}
	};
	ui.on(r.add, stencil_ui::EventKind::Click, track);
	ui.on(input, stencil_ui::EventKind::KeyDown, move |app: &mut Kraken, ev: &mut Event| {
		if ev.key == Some(stencil_ui::Key::Enter) {
			ev.prevent();
			track(app, ev);
		}
	});
	let sec = section(app, "Transfers");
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
		ui!(ui, group => <button class="btn sm" on:click={move |app: &mut Kraken, _| run(app, Op::Lfs(op))}>{icon}{label}</button>);
	}
}

/// Sparse checkout: paths, apply, disable.
fn sparse(app: &mut Kraken) {
	if loading(app) {
		return;
	}
	let sparse = app
		.session
		.repo()
		.and_then(|r| r.prefs.as_ref())
		.and_then(|p| p.sparse.clone());
	let sec = section(app, "Status");
	let ui = &mut app.ui;
	if sparse.is_some() {
		ui!(ui, sec => <div class="pf-status ok"><i:check/><span>"Sparse checkout is on"</span></div>);
	} else {
		ui!(ui, sec => <div class="pf-status"><i:info/><span>"Every file is checked out"</span></div>);
	}
	let sec = section(app, "Directories");
	let ui = &mut app.ui;
	let r = ui!(ui, sec =>
		<div class="kp-sparse">
			<textarea ref=area class="pf-area mono" spellcheck="false"/>
			<div class="pf-hint">"One directory per line; files at the top level always stay."</div>
			<div class="pf-btns">
				<button ref=apply class="btn sm accent"><i:check/>"Apply"</button>
				<button ref=off class="btn sm"><i:x/>"Disable"</button>
			</div>
		</div>
	);
	ui.set_attr(r.area, "placeholder", "src/app\ndocs");
	ui.set_input_value(r.area, sparse.as_deref().unwrap_or_default());
	ui.set_attr(r.off, "disabled", sparse.is_none());
	let area = r.area;
	ui.on(r.apply, stencil_ui::EventKind::Click, move |app: &mut Kraken, _| {
		let paths = app.ui.input_value(area).trim().to_owned();
		run(app, Op::SparseSet(paths));
	});
	ui.on(r.off, stencil_ui::EventKind::Click, |app: &mut Kraken, _| run(app, Op::SparseDisable));
}

#[cfg(test)]
mod tests {
	use super::{mask, profile_problem};
	use crate::{git::Identity, settings::Profile};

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
