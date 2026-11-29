//! The General, Terminal, Sessions and Advanced pages.

use stencil_i18n::tr;
use stencil_kit::{
	Select,
	prefs::{Steps, actions, row, section, segmented, stack, stepper, switch, text},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Modifiers, NodeId, ui};

use super::{At, Tern};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use crate::{firstrun::Integration, settings::Renderer, view::hangs};
use crate::{
	profile,
	session::hosts,
	settings::{
		self, AutoSave, BrowserData, ConfirmClose, CrossSessionClick, FocusEdge, FrameRate,
		LinkClick, LinkTarget, Msaa, NewBlocks, Permission, SplitDir, TabDir,
	},
	view::{
		commands::Command,
		keymap::{self, chord_label, command_label as key},
		picker,
	},
};

/// Modifier `pick` alone as this keyboard labels it (`⌘`, `Ctrl`).
fn modifier(pick: fn(&mut Modifiers) -> &mut bool) -> String {
	let mut mods = Modifiers::default();
	*pick(&mut mods) = true;
	keymap::modifier_label(mods)
}

/// The Shell setting's hint: what runs on this machine, and the login shell
/// an empty setting runs.
fn shell_hint() -> String {
	let program = profile::shell();
	let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
	if name.is_empty() {
		stencil_i18n::tr!("prefs.pages.empty_runs_your_login_shell").into_owned()
	} else {
		stencil_i18n::tr!(
			"prefs.pages.empty_runs_your_login_shell_name",
			name = stencil_i18n::Arg::display(&(name))
		)
	}
}

/// The Browser section: the website data store new browser blocks start
/// in, and the profiles the user made, each deleted (with its data) after
/// asking ([`crate::view::ask::delete_profile`]). macOS and Linux.
fn browser(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.pages.browser"));
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.website_data_for_new_browser_blocks"),
		&stencil_i18n::tr!("prefs.pages.where_a_new_block_keeps_its_cookies"),
		&[
			(BrowserData::Shared, &stencil_i18n::tr!("prefs.pages.shared")),
			(BrowserData::Repository, &stencil_i18n::tr!("prefs.pages.per_repository")),
			(BrowserData::Session, &stencil_i18n::tr!("prefs.pages.per_session")),
		],
		|s| s.browser_data,
		|s, v| s.browser_data = v,
	);
	let ctl = row(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.profiles"),
		&stencil_i18n::tr!("prefs.pages.stores_of_your_own_made_with_new"),
	);
	stack(app, ctl);
	let profiles = app.session.settings.browser_profiles.clone();
	let ui = &mut app.ui;
	let list = stencil_kit::prefs::EditableList::mount(
		ui,
		ctl,
		profiles.len(),
		&stencil_i18n::tr!("prefs.pages.no_profiles_yet"),
	);
	ui.set_attr(list.root, "aria-label", stencil_i18n::tr!("prefs.pages.profiles"));
	for name in profiles {
		let (del, tip) = (name.clone(), name.clone());
		let title =
			stencil_i18n::tr!("prefs.pages.delete_name", name = stencil_i18n::Arg::display(&(name)));
		let row = list.row(ui, "pf-web-prof");
		ui!(ui, row => <i:user/>);
		ui!(ui, row => <span class="pf-web-prof-t" title={tip}>{name}</span>);
		stencil_kit::prefs::EditableList::action(
			ui,
			row,
			Icon::Trash,
			&title,
			&title,
			move |app: &mut Tern| crate::view::ask::delete_profile(app, &del),
		);
	}
}

/// The interface language: follow the system, or choose an available locale.
fn language(app: &mut Tern) {
	let sec = section(app, &tr!("language.section"));
	let label = tr!("language.label");
	let ctl = row(app, sec, &label, &tr!("language.hint"));
	Select::default()
		.label(label.into_owned())
		.options(picker::language_choices())
		.value(app.session.settings.language.clone())
		.on_change(|app: &mut Tern, pref| app.set_language(pref.clone()))
		.mount(&mut app.ui, ctl);
}

/// General: the interface language, shell, new tabs and splits, selection,
/// links, the browser (macOS and Linux), the Files pane, saving, and
/// (desktop) system integration and updates.
pub fn general(app: &mut Tern) {
	language(app);
	let sec = section(app, &stencil_i18n::tr!("prefs.pages.tabs_and_splits"));
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.shell"),
		&shell_hint(),
		profile::shell(),
		|s| s.shell.clone(),
		|s, v| s.shell = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.new_tabs_and_splits_open"),
		&stencil_i18n::tr!(
			"prefs.pages.what_new_tab_and_split_start",
			new_tab = stencil_i18n::Arg::display(&(key(Command::NewTab, "cmd+t"))),
			split = stencil_i18n::Arg::display(&(key(Command::SplitRight, "cmd+d")))
		),
		&[
			(NewBlocks::Shell, &stencil_i18n::tr!("prefs.pages.shell")),
			(NewBlocks::Agent, &stencil_i18n::tr!("prefs.pages.agent")),
			(NewBlocks::Ask, &stencil_i18n::tr!("prefs.pages.ask_every_time")),
		],
		|s| s.new_blocks,
		|s, v| s.new_blocks = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.place_new_blocks"),
		&stencil_i18n::tr!("prefs.pages.where_blocks_opened_beside_the_focused_one"),
		&[
			(SplitDir::Auto, &stencil_i18n::tr!("prefs.pages.where_they_fit")),
			(SplitDir::Right, &stencil_i18n::tr!("prefs.pages.right")),
			(SplitDir::Below, &stencil_i18n::tr!("prefs.pages.below")),
		],
		|s| s.new_splits,
		|s, v| s.new_splits = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.new_tabs_start_in"),
		&stencil_i18n::tr!("prefs.pages.splits_start_in_the_directory_of_the"),
		&[
			(TabDir::Focused, &stencil_i18n::tr!("prefs.pages.current_directory")),
			(TabDir::Home, &stencil_i18n::tr!("prefs.pages.start_folder")),
		],
		|s| s.new_tabs,
		|s, v| s.new_tabs = v,
	);
	#[cfg(desktop)]
	start_folder(app, sec);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.at_the_edge_of_a_tab"),
		&stencil_i18n::tr!("prefs.pages.what_moving_focus_past_a_tab_s"),
		&[
			(FocusEdge::Stop, &stencil_i18n::tr!("prefs.pages.stay")),
			(FocusEdge::Tab, &stencil_i18n::tr!("prefs.pages.next_tab")),
			(FocusEdge::Wrap, &stencil_i18n::tr!("prefs.pages.wrap_around")),
		],
		|s| s.focus_edge,
		|s, v| s.focus_edge = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.move_focus_left_into_files"),
		&stencil_i18n::tr!("prefs.pages.from_a_block_on_the_left_edge"),
		|s| s.focus_enters_files,
		|s, v| s.focus_enters_files = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.selection"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.copy_on_select"),
		&stencil_i18n::tr!("prefs.pages.finishing_a_selection_puts_it_on_the"),
		|s| s.copy_on_select,
		|s, v| s.copy_on_select = v,
	);
	#[cfg(target_os = "linux")]
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.middle_click_paste"),
		&stencil_i18n::tr!("prefs.pages.pastes_the_text_last_selected_in_any"),
		&[
			(settings::MiddlePaste::Desktop, &stencil_i18n::tr!("prefs.pages.desktop")),
			(settings::MiddlePaste::On, &stencil_i18n::tr!("prefs.pages.on")),
			(settings::MiddlePaste::Off, &stencil_i18n::tr!("prefs.pages.off")),
		],
		|s| s.middle_paste,
		|s, v| s.middle_paste = v,
	);

	let command_click = stencil_i18n::tr!(
		"prefs.pages.modifier_click",
		modifier = stencil_i18n::Arg::display(&(modifier(|m| &mut m.primary)))
	);
	let sec = section(app, &stencil_i18n::tr!("prefs.pages.links"));
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.open_links_with"),
		&format!("{command_click} always opens a link; a drag still selects."),
		&[
			(LinkClick::Click, &stencil_i18n::tr!("prefs.pages.click")),
			(LinkClick::Command, &command_click),
		],
		|s| s.link_click,
		|s, v| s.link_click = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.open_web_links_in"),
		&stencil_i18n::tr!(
			"prefs.pages.modifier_with_the_click_opens_the_other",
			modifier = stencil_i18n::Arg::display(&(modifier(|m| &mut m.alt)))
		),
		&[
			(LinkTarget::Tern, &stencil_i18n::tr!("prefs.pages.tern")),
			(LinkTarget::Browser, &stencil_i18n::tr!("prefs.pages.default_browser")),
		],
		|s| s.link_target,
		|s, v| s.link_target = v,
	);
	if crate::view::webdata::STORES {
		browser(app);
	}

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.files"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.show_hidden_files"),
		&stencil_i18n::tr!(
			"prefs.pages.dotfiles_show_in_files_shortcut_there",
			shortcut = stencil_i18n::Arg::display(&(chord_label("cmd+shift+.")))
		),
		|s| s.file_tree.hidden,
		|s, v| s.file_tree.hidden = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.show_ignored_files"),
		&stencil_i18n::tr!("prefs.pages.what_git_ignores_shows_dimmed"),
		|s| s.file_tree.ignored,
		|s, v| s.file_tree.ignored = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.search_ignored_files"),
		&stencil_i18n::tr!(
			"prefs.pages.the_filter_shortcut_also_looks_inside_node",
			shortcut = stencil_i18n::Arg::display(&(key(Command::Find, "cmd+f")))
		),
		|s| s.file_tree.search_ignored,
		|s, v| s.file_tree.search_ignored = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.compact_folders"),
		&stencil_i18n::tr!("prefs.pages.a_lone_subfolder_joins_its_parent_s"),
		|s| s.file_tree.compact,
		|s, v| s.file_tree.compact = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.reveal_the_active_file"),
		&stencil_i18n::tr!("prefs.pages.files_follows_the_editor_block_you_work"),
		|s| s.file_tree.reveal,
		|s, v| s.file_tree.reveal = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.open_on_click"),
		&stencil_i18n::tr!("prefs.pages.a_click_previews_a_file_otherwise_double"),
		|s| s.file_tree.preview_click,
		|s, v| s.file_tree.preview_click = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.saving"));
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.auto_save"),
		&stencil_i18n::tr!(
			"prefs.pages.file_blocks_save_without_shortcut_never_over",
			shortcut = stencil_i18n::Arg::display(&(key(Command::Save, "cmd+s")))
		),
		&[
			(AutoSaveKind::Off, &stencil_i18n::tr!("prefs.pages.off")),
			(AutoSaveKind::Delay, &stencil_i18n::tr!("prefs.pages.after_a_delay")),
			(AutoSaveKind::Focus, &stencil_i18n::tr!("prefs.pages.on_focus_change")),
		],
		|s| AutoSaveKind::of(s.files.auto_save),
		|s, v| s.files.auto_save = v.with(s.files.auto_save),
	);
	if let AutoSave::AfterDelay(_) = app.session.settings.files.auto_save {
		stepper(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.delay"),
			&stencil_i18n::tr!("prefs.pages.how_long_after_typing_stops_a_file"),
			|s| match s.files.auto_save {
				AutoSave::AfterDelay(ms) => i64::from(ms),
				_ => i64::from(settings::AUTO_SAVE_MS),
			},
			|s, v| {
				s.files.auto_save =
					AutoSave::AfterDelay(u32::try_from(v).unwrap_or(settings::AUTO_SAVE_MS));
			},
			Steps::new(250, 10_000, 250).unit(stencil_i18n::tr!("prefs.units.ms")),
		);
	}

	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	system(app);
	#[cfg(desktop)]
	crate::view::update::section(app);
	#[cfg(desktop)]
	for tool in crate::managed::TOOLS {
		crate::view::managed::section(app, tool);
	}
}

/// General › Tabs and splits › Start folder: this machine's folder for
/// windows, sessions and tabs with nothing to inherit
/// ([`settings::Settings::start_folder`]), a field with the path picker's
/// drop-down of folders; on the phone's stacked sheet, a text row pushing
/// its editor, which suggests folders ([`super::phone::suggest`]).
#[cfg(desktop)]
fn start_folder(app: &mut Tern, sec: NodeId) {
	use crate::view::git::pathpick;

	let hint = stencil_i18n::tr!(
		"prefs.pages.where_new_windows_and_sessions_on_host",
		host = hosts::this_machine().as_ref()
	);
	if app.prefs.kit.stacked() {
		text(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.start_folder"),
			&hint,
			"~",
			|s| s.start_folder.clone(),
			|s, v| s.start_folder = v,
		);
		return;
	}
	let ctl = row(app, sec, &stencil_i18n::tr!("prefs.pages.start_folder"), &hint);
	let at = super::remote::place_key(app, ctl, "start_folder");
	let value = super::remote::settings(app, at).start_folder.clone();
	// The host's folders, through its daemon, for a remote host's.
	let source = match (at, super::remote::host(app)) {
		(At::Host, Some(host)) => app
			.session
			.files_client(host)
			.map_or_default(crate::browse::Source::Remote),
		_ => crate::browse::Source::Local,
	};
	// The strip's narrow sheet has no room beside the label.
	if !app.prefs.kit.wide() {
		stack(app, ctl);
	}
	app.ui.add_class(ctl, "wide");
	let opts = pathpick::Opts {
		value: &value,
		placeholder: "~",
		kind: pathpick::Kind::Dir,
		inline: false,
		source,
		on_change: std::rc::Rc::new(move |app: &mut Tern, text: &str| {
			text.clone_into(&mut super::remote::settings(app, at).start_folder);
			stencil_kit::prefs::save_soon(app, at);
		}),
	};
	let picker = pathpick::mount(app, ctl, &opts);
	app.prefs.git.pickers.push(picker);
}

/// General › System: Tern's integration with the system
/// ([`crate::firstrun`]), made or taken back as the switch flips. On
/// Windows it shows the registration itself: Tern registers there only
/// when asked.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn system(app: &mut Tern) {
	let (label, hint) = crate::firstrun::integration_switch();
	let sec = section(app, &stencil_i18n::tr!("prefs.pages.system"));
	let ctl = row(app, sec, &label, &hint);
	#[cfg(windows)]
	let on = !app.session.ephemeral() && crate::firstrun::registered();
	#[cfg(not(windows))]
	let on = app.session.settings.desktop_integration;
	system_switch(app, ctl, &label, on, |app, on| {
		integrate(
			app,
			if on {
				Integration::Install
			} else {
				Integration::Remove
			},
		);
		true
	});
	#[cfg(target_os = "macos")]
	{
		let ctl = actions(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.macos_permissions"),
			&stencil_i18n::tr!("prefs.pages.what_tern_and_the_programs_you_run"),
		);
		let command = Command::MacosPermissions;
		let ui = &mut app.ui;
		ui!(ui, ctl =>
			<div class="pf-btns">
				<button class="btn sm" title={command.title()}
					on:click={move |app: &mut Tern, _| command.run(app)}><i:shield/>{stencil_i18n::tr!("prefs.pages.set_up")}</button>
			</div>
		);
	}
}

/// A switch in row slot `ctl` for what the system holds rather than a
/// setting: `on` as read now; a click has `flip` turn it on or off, and
/// when that says it could not, the switch goes back. Returns the switch.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn system_switch(
	app: &mut Tern,
	ctl: NodeId,
	label: &str,
	on: bool,
	flip: fn(&mut Tern, bool) -> bool,
) -> NodeId {
	stencil_ui::Component::mount(
		stencil_kit::Switch::default()
			.checked(on)
			.aria_label(label.to_owned())
			.on_change(move |app: &mut Tern, on| {
				if !flip(app, *on)
					&& let Some(root) = app.ui.children(ctl).last().copied()
				{
					app.ui.toggle_class(root, "on", !*on);
					app.ui.set_attr(root, "aria-checked", (!*on).to_string());
				}
			}),
		&mut app.ui,
		ctl,
	)
	.root
}

/// Sessions › Daemon › Start at login: whether the system runs
/// [`crate::daemon::LOGIN`] at login, read from the system as the page
/// builds and changed there as the switch flips ([`start_at_login`]). A
/// headless session shows it off.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn login(app: &mut Tern, sec: NodeId) {
	use stencil_platform::AgentError;

	let label = stencil_i18n::tr!("prefs.pages.start_at_login");
	let read = if app.session.ephemeral() {
		Ok(false)
	} else {
		stencil_platform::login_agent_registered(&crate::daemon::LOGIN)
	};
	let hint = match &read {
		Err(AgentError::Unavailable) => {
			stencil_i18n::tr!("prefs.pages.needs_tern_installed_as_an_app_this")
		},
		Err(AgentError::Disabled) => {
			stencil_i18n::tr!("prefs.pages.tern_s_background_items_are_off_in")
		},
		Ok(_) | Err(AgentError::Failed(_)) => {
			stencil_i18n::tr!("prefs.pages.the_daemon_starts_when_you_log_in")
		},
	};
	if let Err(AgentError::Failed(error)) = &read {
		tracing::warn!(error = %error, "cannot read whether Tern starts at login");
	}
	let ctl = row(app, sec, &label, &hint);
	let switch = system_switch(app, ctl, &label, matches!(read, Ok(true)), start_at_login);
	if matches!(read, Err(AgentError::Unavailable | AgentError::Disabled)) {
		app.ui.set_attr(switch, "disabled", "true");
	}
}

/// Has the system start the daemon at login ([`crate::daemon::LOGIN`]) or
/// stop doing so; whether it did (a toast says why not). A headless session
/// changes nothing on the system.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn start_at_login(app: &mut Tern, on: bool) -> bool {
	if app.session.ephemeral() {
		return true;
	}
	let done = if on {
		stencil_platform::register_login_agent(&crate::daemon::LOGIN)
	} else {
		stencil_platform::unregister_login_agent(&crate::daemon::LOGIN)
	};
	let Err(error) = done else {
		tracing::info!(on, "start at login changed");
		return true;
	};
	tracing::warn!(on, error = %error, "cannot change whether Tern starts at login");
	let title = if on {
		stencil_i18n::tr!("prefs.pages.could_not_start_tern_at_login")
	} else {
		stencil_i18n::tr!("prefs.pages.could_not_stop_starting_tern_at_login")
	};
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Error,
		&title,
		&error.to_string(),
	);
	false
}

/// What General › System's switch does: it sets
/// [`settings::Settings::desktop_integration`] (launches ask it) and
/// integrates; a headless session changes nothing on the system.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn integrate(app: &mut Tern, how: Integration) {
	app.session.settings.desktop_integration = how == Integration::Install;
	stencil_kit::prefs::save(app, At::Client);
	if !app.session.ephemeral() {
		crate::firstrun::integrate(how);
	}
}

/// What General › System's switch does: it changes the registration itself
/// (no setting: the switch shows the registration, so a rebuild must not
/// read it before the worker is done); a headless session changes nothing.
#[cfg(windows)]
fn integrate(app: &Tern, how: Integration) {
	if !app.session.ephemeral() {
		crate::firstrun::integrate(how);
	}
}

/// The auto-save choices the segmented control shows (the delay has its
/// own row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutoSaveKind {
	/// [`AutoSave::Off`].
	Off,
	/// [`AutoSave::AfterDelay`].
	Delay,
	/// [`AutoSave::OnFocusChange`].
	Focus,
}

impl AutoSaveKind {
	/// The choice `auto_save` is.
	const fn of(auto_save: AutoSave) -> Self {
		match auto_save {
			AutoSave::Off => Self::Off,
			AutoSave::AfterDelay(_) => Self::Delay,
			AutoSave::OnFocusChange => Self::Focus,
		}
	}

	/// This choice, keeping the delay `was` had.
	const fn with(self, was: AutoSave) -> AutoSave {
		match (self, was) {
			(Self::Off, _) => AutoSave::Off,
			(Self::Focus, _) => AutoSave::OnFocusChange,
			(Self::Delay, AutoSave::AfterDelay(ms)) => AutoSave::AfterDelay(ms),
			(Self::Delay, _) => AutoSave::AfterDelay(settings::AUTO_SAVE_MS),
		}
	}
}

/// Terminal: scrolling, native program surfaces, command output and
/// completion, the native prompt and its style, what programs may do and
/// what pasting confirms, and the built-in profile.
pub fn terminal(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.pages.scrolling"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.smooth_scrolling"),
		&stencil_i18n::tr!("prefs.pages.ease_mouse_wheel_steps_in_terminals_files"),
		|s| s.smooth_scroll,
		|s, v| s.smooth_scroll = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.elastic_overscroll"),
		&stencil_i18n::tr!("prefs.pages.stretch_and_spring_back_when_scrolling_past"),
		|s| s.overscroll,
		|s, v| s.overscroll = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.scrollbar"),
		&stencil_i18n::tr!("prefs.pages.when_terminals_show_their_draggable_scrollbar_automatic"),
		&[
			(settings::Scrollbar::Auto, &stencil_i18n::tr!("prefs.pages.automatic")),
			(settings::Scrollbar::Always, &stencil_i18n::tr!("prefs.pages.always")),
			(settings::Scrollbar::Never, &stencil_i18n::tr!("prefs.pages.never")),
		],
		|s| s.scrollbar,
		|s, v| s.scrollbar = v,
	);
	// Only macOS and Linux trackpads report three fingers moving.
	if cfg!(any(target_os = "macos", target_os = "linux")) {
		switch(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.three_finger_swipes"),
			&stencil_i18n::tr!("prefs.pages.swipe_down_with_three_fingers_on_the"),
			|s| s.three_finger_swipes,
			|s, v| s.three_finger_swipes = v,
		);
	}
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.scroll_speed"),
		&stencil_i18n::tr!("prefs.pages.how_far_the_mouse_wheel_and_trackpad"),
		|s| i64::from(s.scroll_speed),
		|s, v| s.scroll_speed = u16::try_from(v).unwrap_or(100),
		Steps::new(
			i64::from(settings::SCROLL_SPEED_RANGE.0),
			i64::from(settings::SCROLL_SPEED_RANGE.1),
			25,
		)
		.unit(stencil_i18n::tr!("prefs.units.percent")),
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.scrollback"),
		&stencil_i18n::tr!("prefs.pages.lines_each_terminal_keeps_compressed_in_memory"),
		|s| i64::try_from(s.scrollback_lines).unwrap_or(i64::MAX),
		|s, v| s.scrollback_lines = usize::try_from(v).unwrap_or(profile::SCROLLBACK_LINES),
		Steps::new(1_000, 10_000_000, 10_000).unit(stencil_i18n::tr!("prefs.units.lines")),
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.programs"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.native_program_surfaces"),
		&stencil_i18n::tr!("prefs.pages.programs_that_speak_the_tern_surface_protocol"),
		|s| s.native_surfaces,
		|s, v| s.native_surfaces = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.native_command_output"),
		&stencil_i18n::tr!("prefs.pages.show_recognized_commands_git_ls_cargo_docker"),
		|s| s.command_lenses,
		|s, v| s.command_lenses = v,
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.fold_output_longer_than"),
		&stencil_i18n::tr!("prefs.pages.a_command_s_longer_output_folds_to"),
		|s| i64::from(s.fold_output_lines),
		|s, v| s.fold_output_lines = u32::try_from(v).unwrap_or(profile::FOLD_OUTPUT_LINES),
		Steps::new(0, 10_000_000, 10_000)
			.unit(stencil_i18n::tr!("prefs.units.lines"))
			.zero(stencil_i18n::tr!("prefs.zero.never")),
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.native_completion"),
		&stencil_i18n::tr!("prefs.pages.show_tab_completions_in_a_native_popover"),
		|s| s.native_completion,
		|s, v| s.native_completion = v,
	);
	// The Ctrl key: `primary` on PCs (`composer::pc_command`).
	let undo = chord_label(if app.session.settings.keyboard().is_pc() {
		"cmd+z"
	} else {
		"ctrl+z"
	});
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.native_composer_editing"),
		&format!(
			"Select with {} and the arrows or by dragging in omp's composer, then type over it, {}, \
			 {} or {}; {undo} undoes instead of suspending omp. Off, or in Vim mode, every key goes \
			 to the program.",
			modifier(|m| &mut m.shift),
			chord_label("cmd+x"),
			chord_label("cmd+c"),
			chord_label("cmd+a")
		),
		|s| s.native_editing,
		|s, v| s.native_editing = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.autocorrect_in_chat"),
		&stencil_i18n::tr!("prefs.pages.the_keyboard_corrects_words_and_suggests_the"),
		|s| s.chat_autocorrect,
		|s, v| s.chat_autocorrect = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.prompt"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.native_prompt"),
		&stencil_i18n::tr!("prefs.pages.tern_draws_the_shell_s_prompt_line"),
		|s| s.native_prompt,
		|s, v| s.native_prompt = v,
	);
	super::prompt::build(app, sec);
	super::segments::build(app, sec);
	super::prompt::build_collapse(app, sec);
	security(app);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.built_in"));
	let faces = profile::FONT_FAMILY.replace('"', "");
	let facts = [
		(stencil_i18n::tr!("prefs.pages.fonts_after_yours"), faces),
		(
			stencil_i18n::tr!("prefs.pages.row_height"),
			String::from(
				stencil_i18n::tr!("prefs.pages.the_font_s_own_line_height_then").into_owned(),
			),
		),
		(
			stencil_i18n::tr!("prefs.pages.bold_text"),
			String::from(if profile::GRID.bold_is_bright {
				stencil_i18n::tr!("prefs.pages.bright_colors")
			} else {
				stencil_i18n::tr!("prefs.pages.same_colors")
			}),
		),
		(std::borrow::Cow::Borrowed("TERM_PROGRAM"), String::from("tern")),
	];
	let ui = &mut app.ui;
	let dl = ui!(ui, sec => <dl class="pf-dl tn-pf-facts"/>).root;
	for (k, v) in facts {
		ui!(ui, dl => <dt>{k}</dt>);
		ui!(ui, dl => <dd>{v}</dd>);
	}
}

/// Terminal › Security and Pasting: what programs may do with the
/// clipboard, links and notifications, and what pasting confirms (kitty's
/// `clipboard_control`, `allow_hyperlinks`, `filter_notification` and
/// `paste_actions`).
fn security(app: &mut Tern) {
	let choices =
		[(Permission::Allow, "Allow"), (Permission::Ask, "Ask"), (Permission::Deny, "Never")];
	let sec = section(app, &stencil_i18n::tr!("prefs.pages.security"));
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.programs_copy_to_the_clipboard"),
		&stencil_i18n::tr!("prefs.pages.vim_tmux_and_programs_over_ssh_copy"),
		&choices,
		|s| s.clipboard_write,
		|s, v| s.clipboard_write = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.program_links"),
		&stencil_i18n::tr!("prefs.pages.osc_8_links_whose_text_need_not"),
		&choices,
		|s| s.hyperlinks,
		|s, v| s.hyperlinks = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.program_notifications"),
		&stencil_i18n::tr!("prefs.pages.programs_alerts_osc_9_99_and_777"),
		|s| s.notifications,
		|s, v| s.notifications = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.pasting"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.confirm_risky_pastes"),
		&stencil_i18n::tr!("prefs.pages.ask_before_pasting_control_codes_or_line"),
		|s| s.paste.confirm,
		|s, v| s.paste.confirm = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.sanitize_control_codes"),
		&stencil_i18n::tr!("prefs.pages.control_codes_paste_as_visible_symbols_without"),
		|s| s.paste.replace_dangerous_control_codes,
		|s, v| s.paste.replace_dangerous_control_codes = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.paste_line_breaks_without_enter"),
		&stencil_i18n::tr!("prefs.pages.into_a_program_that_would_run_each"),
		|s| s.paste.replace_newline,
		|s, v| s.paste.replace_newline = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.confirm_large_pastes"),
		&stencil_i18n::tr!("prefs.pages.confirm_large_pastes_hint", kb = crate::paste::LARGE / 1024),
		|s| s.paste.confirm_if_large,
		|s, v| s.paste.confirm_if_large = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.quote_urls_at_the_prompt"),
		&stencil_i18n::tr!("prefs.pages.a_url_pasted_at_the_shell_prompt"),
		|s| s.paste.quote_urls_at_prompt,
		|s, v| s.paste.quote_urls_at_prompt = v,
	);
}

/// Sessions › Daemon's switch, named after where the system puts the icon.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn tray_switch(app: &mut Tern, sec: NodeId) {
	let (label, place) = if cfg!(target_os = "macos") {
		("prefs.pages.show_menu_bar", "prefs.pages.in_menu_bar")
	} else if cfg!(windows) {
		("prefs.pages.show_system_tray", "prefs.pages.in_system_tray")
	} else {
		("prefs.pages.show_system_tray", "prefs.pages.in_linux_tray")
	};
	switch(
		app,
		sec,
		&stencil_i18n::tr!(label),
		&stencil_i18n::tr!("prefs.pages.tray_icon_hint", place = stencil_i18n::tr!(place)),
		|s| s.tray_icon,
		|s, v| s.tray_icon = v,
	);
}

/// Sessions: the daemon (whether it starts at login and shows its icon),
/// this window's sessions, launch.
pub fn sessions(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.pages.daemon"));
	let attached = app.session.attached();
	let (tone, icon, line) = if attached {
		("ok", Icon::Check, stencil_i18n::tr!("prefs.pages.running_sessions_outlive_this_window"))
	} else if app.session.is_ephemeral() {
		("", Icon::Info, stencil_i18n::tr!("prefs.pages.off_in_headless_runs_programs_run_in"))
	} else {
		(
			"warn",
			Icon::Warn,
			stencil_i18n::tr!("prefs.pages.unavailable_programs_here_end_with_this_window"),
		)
	};
	let ui = &mut app.ui;
	let status = ui!(ui, sec => <div class="pf-status">{icon}<span>{line}</span></div>).root;
	if !tone.is_empty() {
		ui.add_class(status, tone);
	}
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	login(app, sec);
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	tray_switch(app, sec);
	if let Some(socket) = crate::daemon::socket_path() {
		value(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.socket"),
			&stencil_i18n::tr!("prefs.pages.where_windows_and_tern_whoami_in_a"),
			&socket.display().to_string(),
		);
	}

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.this_window"));
	let s = &app.session;
	let blocks: usize = s.tabs.iter().map(|t| t.root.leaves().len()).sum();
	let summary = stencil_i18n::tr!(
		"prefs.pages.window_summary",
		sessions = s.spaces.len(),
		tabs = s.tabs.len(),
		blocks = blocks
	);
	let ctl = actions(app, sec, &stencil_i18n::tr!("prefs.pages.sessions"), &summary);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" title={Command::SwitchSession.title()}
			on:click={|app: &mut Tern, _| Command::SwitchSession.run(app)}><i:layers/>{stencil_i18n::tr!("prefs.pages.switch_session")}</button>
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.clicking_another_session_s_tab"),
		&format!(
			"In the side tab list and Mission Control. Stay keeps this session until a double click; \
			 the session switcher ({}) and the inbox always switch.",
			key(Command::SwitchSession, "ctrl+cmd+k")
		),
		&[
			(CrossSessionClick::Switch, &stencil_i18n::tr!("prefs.pages.switch")),
			(CrossSessionClick::Stay, &stencil_i18n::tr!("prefs.pages.stay")),
		],
		|s| s.cross_session_click,
		|s, v| s.cross_session_click = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.at_launch"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.reconnect_to_remote_hosts"),
		&stencil_i18n::tr!(
			"prefs.pages.reconnect_hosts_hint",
			machine = hosts::this_machine().as_ref(),
		),
		|s| s.reconnect_hosts,
		|s, v| s.reconnect_hosts = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.closing"));
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.confirm_before_closing"),
		&stencil_i18n::tr!("prefs.pages.closing_a_block_tab_or_session_ends"),
		&[
			(ConfirmClose::Never, &stencil_i18n::tr!("prefs.pages.never")),
			(ConfirmClose::RunningPrograms, &stencil_i18n::tr!("prefs.pages.running_programs")),
			(ConfirmClose::Always, &stencil_i18n::tr!("prefs.pages.always")),
		],
		|s| s.confirm_close,
		|s, v| s.confirm_close = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.close_empty_sessions"),
		&stencil_i18n::tr!("prefs.pages.a_session_closes_once_its_last_tab"),
		|s| s.close_empty_sessions,
		|s, v| s.close_empty_sessions = v,
	);
}

/// Advanced: rendering, `settings.json`, the configuration folder, omp's
/// folder.
pub fn advanced(app: &mut Tern) {
	rendering(app);

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.settings_file"));
	let ctl = actions(
		app,
		sec,
		"settings.json",
		&stencil_i18n::tr!("prefs.pages.the_settings_changed_from_their_defaults_as"),
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title={Command::OpenConfig.title()}
				on:click={|app: &mut Tern, _| Command::OpenConfig.run(app)}><i:open/>{stencil_i18n::tr!("prefs.pages.open_settings_json")}</button>
			<button class="btn sm" title={Command::ReloadConfig.title()}
				on:click={|app: &mut Tern, _| Command::ReloadConfig.run(app)}><i:rewind/>{stencil_i18n::tr!("prefs.pages.reload")}</button>
		</div>
	);
	if let Some(dir) = settings::config_dir() {
		value(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.configuration_folder"),
			&stencil_i18n::tr!("prefs.pages.settings_json_known_hosts_and_the_hosts"),
			&dir.display().to_string(),
		);
	}

	let sec = section(app, &stencil_i18n::tr!("prefs.pages.diagnostics"));
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.logs_and_app_state"),
		&stencil_i18n::tr!("prefs.pages.each_tern_process_s_log_a_snapshot"),
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title={Command::OpenLogs.title()}
				on:click={|app: &mut Tern, _| Command::OpenLogs.run(app)}><i:bug/>{stencil_i18n::tr!("prefs.pages.open_logs")}</button>
			<button class="btn sm" title={Command::OpenAppData.title()}
				on:click={|app: &mut Tern, _| Command::OpenAppData.run(app)}><i:database/>{stencil_i18n::tr!("prefs.pages.open_app_data")}</button>
		</div>
	);
	#[cfg(native)]
	if let Some(dir) = stencil_trace::log_dir() {
		value(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.logs_folder"),
			&stencil_i18n::tr!("prefs.pages.stencil_log_sets_what_the_logs_record"),
			&dir.display().to_string(),
		);
	}
	#[cfg(desktop)]
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.send_crash_reports"),
		&stencil_i18n::tr!("prefs.pages.when_tern_crashes_send_the_error_recent"),
		|s| s.crash_reports,
		|s, v| s.crash_reports = v,
	);

	if let Some(dir) = crate::themes::folder() {
		value(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.themes_folder"),
			&stencil_i18n::tr!("prefs.pages.css_themes_here_name_css_each_built"),
			&dir.display().to_string(),
		);
	}

	#[cfg(native)]
	if let Some(dir) = crate::syntaxes::folder() {
		value(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.syntaxes_folder"),
			&stencil_i18n::tr!("prefs.pages.sublime_syntaxes_here_name_sublime_syntax_highlight"),
			&dir.display().to_string(),
		);
	}

	#[cfg(native)]
	omp_folder(app, sec);
}

/// Advanced › omp folder ([`settings::Settings::omp_dir`]): a field with
/// the path picker's drop-down of folders, empty showing the folder omp's
/// environment selects. On Android, the shared storage access a folder
/// outside Tern's own needs.
#[cfg(native)]
fn omp_folder(app: &mut Tern, sec: NodeId) {
	use crate::view::git::pathpick;

	let value = app.session.settings.omp_dir.clone();
	let home = stencil_sys::user::home();
	let automatic = crate::themes::Source::automatic();
	let placeholder = automatic
		.as_ref()
		.map_or_default(|s| pathpick::tilde(&s.dir, home.as_deref()));
	let profile = automatic
		.and_then(|s| s.profile)
		.map_or_default(|name| format!(" (omp profile {name})"));
	let android = if cfg!(target_os = "android") {
		" Termux's home is private to Termux: keep omp's folder in shared storage (/sdcard/omp), \
		 link ~/.omp/agent to it in Termux, name it here and allow all files access."
	} else {
		""
	};
	let hint = format!(
		"Where Tern reads omp's theme choice (config.yml) and your themes in themes/, following \
		 them as they change. Empty uses the folder omp itself would{profile}.{android}"
	);
	let ctl = row(app, sec, &stencil_i18n::tr!("prefs.pages.omp_folder"), &hint);
	if !app.prefs.kit.wide() {
		stack(app, ctl);
	}
	app.ui.add_class(ctl, "wide");
	let opts = pathpick::Opts {
		value:       &value,
		placeholder: &placeholder,
		kind:        pathpick::Kind::Dir,
		inline:      false,
		source:      crate::browse::Source::Local,
		on_change:   std::rc::Rc::new(|app: &mut Tern, text: &str| {
			text.trim().clone_into(&mut app.session.settings.omp_dir);
			stencil_kit::prefs::save_soon(app, At::Client);
		}),
	};
	let picker = pathpick::mount(app, ctl, &opts);
	app.prefs.git.pickers.push(picker);

	#[cfg(target_os = "android")]
	{
		let granted = stencil_platform::android::storage::all_files_access();
		let ctl = actions(
			app,
			sec,
			&stencil_i18n::tr!("prefs.pages.all_files_access"),
			&stencil_i18n::tr!("prefs.pages.lets_tern_read_an_omp_folder_in"),
		);
		let ui = &mut app.ui;
		if granted {
			ui!(ui, ctl => <span class="dim">{stencil_i18n::tr!("prefs.pages.allowed")}</span>);
		} else {
			ui!(ui, ctl =>
				<div class="pf-btns">
					<button class="btn sm" on:click={|_: &mut Tern, _| {
						stencil_platform::android::storage::request_all_files_access();
					}}><i:folder-open/>{stencil_i18n::tr!("prefs.pages.allow")}</button>
				</div>
			);
		}
	}
}

/// What "Drawing with" says when the CPU renderer was asked for but the
/// system has none: what to install on Linux.
#[cfg(target_os = "linux")]
fn cpu_missing_hint() -> std::borrow::Cow<'static, str> {
	stencil_i18n::tr!("prefs.pages.cpu_missing_linux")
}
/// What "Drawing with" says when the CPU renderer was asked for but the
/// system has none.
#[cfg(not(target_os = "linux"))]
fn cpu_missing_hint() -> std::borrow::Cow<'static, str> {
	stencil_i18n::tr!("prefs.pages.cpu_missing")
}

/// Rendering: what draws the windows from the next start (desktop), the
/// adapter the window draws with now (warning when it fell back to a CPU
/// rasterizer, or when the CPU renderer asked for is missing) and the GPUs
/// that hung, then anti-aliasing, MSAA, frame rate, vsync and
/// frame queueing ([`settings::Settings::render_options`]), applied from the
/// next frame. Snapping text to pixels sits with the fonts
/// ([`super::appearance`]).
fn rendering(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.pages.rendering"));
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	renderer(app, sec);
	if let Some(gpu) = super::gpu(app).cloned() {
		// The CPU renderer the Renderer setting chose is no fallback.
		let fallback = gpu.software && !gpu.cpu;
		if fallback {
			let ui = &mut app.ui;
			ui!(ui, sec =>
				<div class="pf-status warn">{Icon::Warn}<span>{stencil_i18n::tr!("prefs.pages.software_rendering_no_usable_gpu_driver_so")}</span></div>
			);
		}
		if gpu.cpu_missing {
			let ui = &mut app.ui;
			ui!(ui, sec =>
				<div class="pf-status warn">{Icon::Warn}<span>{stencil_i18n::tr!("prefs.pages.cpu_renderer_unavailable_no_software_renderer_is")}</span></div>
			);
		}
		let (hint, text) = if gpu.cpu_missing {
			(cpu_missing_hint(), gpu.to_string())
		} else if gpu.cpu {
			(
				stencil_i18n::tr!("prefs.pages.tern_draws_on_the_cpu_glass_blurs"),
				format!("CPU renderer: {gpu}"),
			)
		} else if fallback {
			(stencil_i18n::tr!("prefs.pages.glass_blurs_and_animation_cost_cpu_time"), gpu.to_string())
		} else {
			(stencil_i18n::tr!("prefs.pages.the_gpu_and_graphics_api_the_window"), gpu.to_string())
		};
		value(app, sec, &stencil_i18n::tr!("prefs.pages.drawing_with"), &hint, &text);
	}
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	hung_gpus(app, sec);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.anti_aliasing"),
		&stencil_i18n::tr!("prefs.pages.smooth_edges_on_shapes_borders_and_strokes"),
		|s| s.antialias,
		|s, v| s.antialias = v,
	);
	let labels =
		std::array::from_fn::<_, { Msaa::ALL.len() }, _>(|i| Msaa::ALL[i].localized_label());
	let levels =
		std::array::from_fn::<_, { Msaa::ALL.len() }, _>(|i| (Msaa::ALL[i], labels[i].as_ref()));
	segmented(
		app,
		sec,
		"MSAA",
		&stencil_i18n::tr!("prefs.pages.shades_every_edge_at_several_samples_per"),
		&levels,
		|s| s.msaa,
		|s, v| s.msaa = v,
	);
	let labels = std::array::from_fn::<_, { FrameRate::ALL.len() }, _>(|i| {
		FrameRate::ALL[i].localized_label()
	});
	let rates = std::array::from_fn::<_, { FrameRate::ALL.len() }, _>(|i| {
		(FrameRate::ALL[i], labels[i].as_ref())
	});
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.frame_rate"),
		&stencil_i18n::tr!("prefs.pages.most_frames_a_second_tern_draws_lower"),
		&rates,
		|s| s.frame_rate,
		|s, v| s.frame_rate = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.vsync"),
		&stencil_i18n::tr!("prefs.pages.frames_wait_for_the_display_s_refresh"),
		|s| s.sync_to_display,
		|s, v| s.sync_to_display = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.frames_queued"),
		&stencil_i18n::tr!("prefs.pages.frames_the_gpu_may_prepare_ahead_of"),
		&[(1, "1"), (2, "2"), (3, "3")],
		|s| s.frames_queued,
		|s, v| s.frames_queued = v,
	);
}

/// The Renderer choice (no CPU renderer on macOS), and once it changed, a
/// Restart button to apply it.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn renderer(app: &mut Tern, sec: NodeId) {
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.renderer"),
		&stencil_i18n::tr!("prefs.pages.what_draws_tern_s_windows_automatic_uses"),
		&[
			(Renderer::Auto, &stencil_i18n::tr!("prefs.pages.automatic")),
			(Renderer::Gpu, "GPU"),
			(Renderer::Integrated, &stencil_i18n::tr!("prefs.pages.integrated_gpu")),
			#[cfg(not(target_os = "macos"))]
			(Renderer::Cpu, "CPU"),
		],
		|s| s.renderer,
		|s, v| s.renderer = v,
	);
	if !hangs::restart_pending(app) {
		return;
	}
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.restart_to_switch_renderers"),
		&stencil_i18n::tr!("prefs.pages.tern_draws_with_the_new_renderer_once"),
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title={Command::RestartTern.title()}
				on:click={|app: &mut Tern, _| Command::RestartTern.run(app)}><i:repeat/>{stencil_i18n::tr!("prefs.pages.restart_tern")}</button>
		</div>
	);
}

/// The GPUs that stopped responding while Tern drew, with a button to
/// forget them ([`hangs`]).
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn hung_gpus(app: &mut Tern, sec: NodeId) {
	let hung = hangs::hung(app);
	if hung.is_empty() {
		return;
	}
	let them = if hung.len() == 1 { "it" } else { "them" };
	let hint = format!(
		"{} stopped responding while Tern drew, so Automatic draws without {them}. Forget {them} to \
		 try again from the next start.",
		hung.join(", "),
	);
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.pages.graphics_cards_that_stopped_responding"),
		&hint,
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title={stencil_i18n::tr!("prefs.pages.forget_the_graphics_cards_that_stopped_responding")}
				on:click={|app: &mut Tern, _| hangs::forget(app)}><i:trash/>{stencil_i18n::tr!("prefs.pages.forget")}</button>
		</div>
	);
}

/// A stacked row showing `text`, selectable, with a Copy button.
fn value(app: &mut Tern, sec: NodeId, label: &str, hint: &str, text: &str) {
	let ctl = row(app, sec, label, hint);
	stack(app, ctl);
	let (copied, name) = (text.to_owned(), format!("Copy {}", label.to_lowercase()));
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="tn-pf-val">
			<span title={text.to_owned()}>{text.to_owned()}</span>
			<button class="icon-btn" title={name.clone()} aria-label={name}
				on:click={move |app: &mut Tern, _| copy(app, &copied)}><i:copy/></button>
		</div>
	);
}

/// Puts `text` on the clipboard and says so.
pub(super) fn copy(app: &mut Tern, text: &str) {
	app.session.out.copy(text.to_owned());
	stencil_kit::toast(&mut app.ui, &stencil_i18n::tr!("prefs.pages.copied"), text);
	app.render();
}
