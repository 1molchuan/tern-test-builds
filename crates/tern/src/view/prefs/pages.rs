//! The General, Terminal, Sessions and Advanced pages.

use stencil_kit::prefs::{Steps, actions, row, section, segmented, stack, stepper, switch, text};
use stencil_tern_icons::Icon;
use stencil_ui::{Modifiers, NodeId, ui};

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
	let fallback = if name.is_empty() {
		String::from("Empty runs your login shell.")
	} else {
		format!("Empty runs your login shell ({name}).")
	};
	format!("What new blocks on {} run, as a login shell. {fallback}", hosts::THIS_MACHINE)
}

/// The Browser section: the website data store new browser blocks start
/// in, and the profiles the user made, each deleted (with its data) after
/// asking ([`crate::view::ask::delete_profile`]). macOS and Linux.
fn browser(app: &mut Tern) {
	let sec = section(app, "Browser");
	segmented(
		app,
		sec,
		"Website data for new browser blocks",
		"Where a new block keeps its cookies, storage and caches: one store for all, its \
		 repository's or its session's. A block's profile chip switches it.",
		&[
			(BrowserData::Shared, "Shared"),
			(BrowserData::Repository, "Per repository"),
			(BrowserData::Session, "Per session"),
		],
		|s| s.browser_data,
		|s, v| s.browser_data = v,
	);
	let ctl = row(
		app,
		sec,
		"Profiles",
		"Stores of your own, made with New profile… in a block's profile chip.",
	);
	stack(app, ctl);
	let profiles = app.session.settings.browser_profiles.clone();
	let ui = &mut app.ui;
	let list = stencil_kit::prefs::EditableList::mount(ui, ctl, profiles.len(), "No profiles yet.");
	ui.set_attr(list.root, "aria-label", "Profiles");
	for name in profiles {
		let (del, tip) = (name.clone(), name.clone());
		let title = format!("Delete “{name}”");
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

/// General: the shell, new tabs and splits, selection, links, the browser
/// (macOS and Linux), the Files pane, saving and (desktop) the system
/// integration and updates.
pub fn general(app: &mut Tern) {
	let sec = section(app, "Shell");
	text(
		app,
		sec,
		"Shell",
		&shell_hint(),
		profile::shell(),
		|s| s.shell.clone(),
		|s, v| s.shell = v,
	);

	let sec = section(app, "Tabs and splits");
	segmented(
		app,
		sec,
		"New tabs and splits open",
		&format!(
			"What {}, {} and {} start; Ask every time lists the block types to choose from. {} \
			 always opens a shell block, {} an agent block.",
			key(Command::NewTab, "cmd+t"),
			key(Command::SplitRight, "cmd+d"),
			key(Command::SplitDown, "cmd+shift+d"),
			key(Command::NewShellBlock, "cmd+shift+t"),
			key(Command::NewAgentBlock, "cmd+shift+a")
		),
		&[
			(NewBlocks::Shell, "Shell"),
			(NewBlocks::Agent, "Agent"),
			(NewBlocks::Ask, "Ask every time"),
		],
		|s| s.new_blocks,
		|s, v| s.new_blocks = v,
	);
	segmented(
		app,
		sec,
		"Place new blocks",
		&format!(
			"Where blocks opened beside the focused one go: {}, files, browsers and agents. Where \
			 they fit fills the tab side by side first, then in rows. {} and {} always split right \
			 and down.",
			key(Command::NewShellBlock, "cmd+shift+t"),
			key(Command::SplitRight, "cmd+d"),
			key(Command::SplitDown, "cmd+shift+d")
		),
		&[(SplitDir::Auto, "Where they fit"), (SplitDir::Right, "Right"), (SplitDir::Below, "Below")],
		|s| s.new_splits,
		|s, v| s.new_splits = v,
	);
	segmented(
		app,
		sec,
		"New tabs start in",
		"Splits always start in the directory of the block they split.",
		&[(TabDir::Focused, "Current directory"), (TabDir::Home, "Start folder")],
		|s| s.new_tabs,
		|s, v| s.new_tabs = v,
	);
	#[cfg(desktop)]
	start_folder(app, sec);
	segmented(
		app,
		sec,
		"At the edge of a tab",
		"What moving focus further towards a tab's edge does. Next tab goes to the previous or next \
		 tab (← and → with tabs along the top, ↑ and ↓ with side tabs) and stops at the first and \
		 last; Wrap around loops to the block on the opposite edge.",
		&[(FocusEdge::Stop, "Stay"), (FocusEdge::Tab, "Next tab"), (FocusEdge::Wrap, "Wrap around")],
		|s| s.focus_edge,
		|s, v| s.focus_edge = v,
	);
	switch(
		app,
		sec,
		"Move focus left into Files",
		"Moving focus left from a block along the left edge focuses the Files pane while it shows.",
		|s| s.focus_enters_files,
		|s, v| s.focus_enters_files = v,
	);

	let sec = section(app, "Selection");
	switch(
		app,
		sec,
		"Copy on select",
		"Finishing a selection puts it on the clipboard.",
		|s| s.copy_on_select,
		|s, v| s.copy_on_select = v,
	);
	#[cfg(target_os = "linux")]
	segmented(
		app,
		sec,
		"Middle-click paste",
		"A middle click pastes the text last selected in any app. Desktop follows its middle-click \
		 paste setting.",
		&[
			(settings::MiddlePaste::Desktop, "Desktop"),
			(settings::MiddlePaste::On, "On"),
			(settings::MiddlePaste::Off, "Off"),
		],
		|s| s.middle_paste,
		|s, v| s.middle_paste = v,
	);

	let command_click = format!("{}-click", modifier(|m| &mut m.primary));
	let sec = section(app, "Links");
	segmented(
		app,
		sec,
		"Open links with",
		&format!(
			"Links in terminal output and program views. {command_click} always opens one; with \
			 Click, a drag still selects and programs that use the mouse, such as vim and tmux, keep \
			 plain clicks."
		),
		&[(LinkClick::Click, "Click"), (LinkClick::Command, &command_click)],
		|s| s.link_click,
		|s, v| s.link_click = v,
	);
	segmented(
		app,
		sec,
		"Open web links in",
		&format!(
			"{} with the click opens the other one. File links always open in Tern.",
			modifier(|m| &mut m.alt)
		),
		&[(LinkTarget::Tern, "Tern"), (LinkTarget::Browser, "Default browser")],
		|s| s.link_target,
		|s, v| s.link_target = v,
	);
	if crate::view::webdata::STORES {
		browser(app);
	}

	let sec = section(app, "Files");
	switch(
		app,
		sec,
		"Show hidden files",
		&format!(
			"Dotfiles show in the Files pane ({} there). .git and .DS_Store never do.",
			chord_label("cmd+shift+.")
		),
		|s| s.file_tree.hidden,
		|s, v| s.file_tree.hidden = v,
	);
	switch(
		app,
		sec,
		"Show ignored files",
		"What git ignores shows dimmed.",
		|s| s.file_tree.ignored,
		|s, v| s.file_tree.ignored = v,
	);
	switch(
		app,
		sec,
		"Search ignored files",
		&format!(
			"The filter ({} in Files) also looks inside ignored folders such as node_modules.",
			key(Command::Find, "cmd+f")
		),
		|s| s.file_tree.search_ignored,
		|s, v| s.file_tree.search_ignored = v,
	);
	switch(
		app,
		sec,
		"Compact folders",
		"A folder holding only one folder shows as one row: crates / tern / src.",
		|s| s.file_tree.compact,
		|s, v| s.file_tree.compact = v,
	);
	switch(
		app,
		sec,
		"Reveal the active file",
		"Files follows the editor block you work in, except inside ignored folders.",
		|s| s.file_tree.reveal,
		|s, v| s.file_tree.reveal = v,
	);
	switch(
		app,
		sec,
		"Open on click",
		"A click on a file shows it over your blocks until you click elsewhere (else double-click \
		 or Space).",
		|s| s.file_tree.preview_click,
		|s, v| s.file_tree.preview_click = v,
	);

	let sec = section(app, "Saving");
	segmented(
		app,
		sec,
		"Auto-save",
		&format!(
			"File blocks save without {}. Unsaved text survives quitting either way, and a file \
			 changed on disk is never saved over.",
			key(Command::Save, "cmd+s")
		),
		&[
			(AutoSaveKind::Off, "Off"),
			(AutoSaveKind::Delay, "After a delay"),
			(AutoSaveKind::Focus, "On focus change"),
		],
		|s| AutoSaveKind::of(s.files.auto_save),
		|s, v| s.files.auto_save = v.with(s.files.auto_save),
	);
	if let AutoSave::AfterDelay(_) = app.session.settings.files.auto_save {
		stepper(
			app,
			sec,
			"Delay",
			"How long after typing stops a file saves.",
			|s| match s.files.auto_save {
				AutoSave::AfterDelay(ms) => i64::from(ms),
				_ => i64::from(settings::AUTO_SAVE_MS),
			},
			|s, v| {
				s.files.auto_save =
					AutoSave::AfterDelay(u32::try_from(v).unwrap_or(settings::AUTO_SAVE_MS));
			},
			Steps { min: 250, max: 10_000, step: 250, unit: "ms", zero: None },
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

	let hint = format!(
		"Where new windows and sessions on {} start, and new tabs with no directory to inherit; a \
		 remote host's tabs start in its own. Empty, or a folder that is gone, starts at home.",
		hosts::THIS_MACHINE
	);
	if app.prefs.kit.stacked() {
		text(
			app,
			sec,
			"Start folder",
			&hint,
			"~",
			|s| s.start_folder.clone(),
			|s, v| s.start_folder = v,
		);
		return;
	}
	let ctl = row(app, sec, "Start folder", &hint);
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
	let (label, hint) = crate::firstrun::SWITCH;
	let sec = section(app, "System");
	let ctl = row(app, sec, label, hint);
	#[cfg(windows)]
	let on = !app.session.ephemeral() && crate::firstrun::registered();
	#[cfg(not(windows))]
	let on = app.session.settings.desktop_integration;
	system_switch(app, ctl, label, on, |app, on| {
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
			"macOS permissions",
			"What Tern and the programs you run in it may do: reach your network, read every folder, \
			 start new programs at once.",
		);
		let command = Command::MacosPermissions;
		let ui = &mut app.ui;
		ui!(ui, ctl =>
			<div class="pf-btns">
				<button class="btn sm" title={command.title()}
					on:click={move |app: &mut Tern, _| command.run(app)}><i:shield/>"Set up…"</button>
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

	const LABEL: &str = "Start at login";
	let read = if app.session.ephemeral() {
		Ok(false)
	} else {
		stencil_platform::login_agent_registered(&crate::daemon::LOGIN)
	};
	let hint = match &read {
		Err(AgentError::Unavailable) => {
			"Needs Tern installed as an app: this build cannot run at login."
		},
		Err(AgentError::Disabled) => {
			"Tern's background items are off in System Settings › General › Login Items & Extensions. \
			 Turn them on there first."
		},
		Ok(_) | Err(AgentError::Failed(_)) => {
			"The daemon starts when you log in, with no window, and brings back the sessions it kept: \
			 an agent cut off mid-turn (a crash, a power loss) picks up where it left off."
		},
	};
	if let Err(AgentError::Failed(error)) = &read {
		tracing::warn!(error = %error, "cannot read whether Tern starts at login");
	}
	let ctl = row(app, sec, LABEL, hint);
	let switch = system_switch(app, ctl, LABEL, matches!(read, Ok(true)), start_at_login);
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
		"Could not start Tern at login"
	} else {
		"Could not stop starting Tern at login"
	};
	stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Error, title, &error.to_string());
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
	let sec = section(app, "Scrolling");
	switch(
		app,
		sec,
		"Smooth scrolling",
		"Ease mouse-wheel steps in terminals, files, lists and canvases. Off, scrolling is \
		 immediate and terminals scroll by whole rows. Respects Reduce Motion; trackpads follow the \
		 fingers directly and programs that handle the mouse keep their own scrolling.",
		|s| s.smooth_scroll,
		|s, v| s.smooth_scroll = v,
	);
	switch(
		app,
		sec,
		"Elastic overscroll",
		"Stretch and spring back when scrolling past the edges of terminals, files, lists and \
		 canvases. Off, scrolling stops at the edge.",
		|s| s.overscroll,
		|s, v| s.overscroll = v,
	);
	segmented(
		app,
		sec,
		"Scrollbar",
		"When terminals show their draggable scrollbar. Automatic shows it while scrolling or when \
		 the pointer nears the right edge.",
		&[
			(settings::Scrollbar::Auto, "Automatic"),
			(settings::Scrollbar::Always, "Always"),
			(settings::Scrollbar::Never, "Never"),
		],
		|s| s.scrollbar,
		|s, v| s.scrollbar = v,
	);
	// Only macOS and Linux trackpads report three fingers moving.
	if cfg!(any(target_os = "macos", target_os = "linux")) {
		switch(
			app,
			sec,
			"Three-finger swipes",
			"Swipe down with three fingers on the trackpad to peek at tabs, then Mission Control, up \
			 to go back, left or right to switch tabs. Off, Tern ignores these gestures.",
			|s| s.three_finger_swipes,
			|s, v| s.three_finger_swipes = v,
		);
	}
	stepper(
		app,
		sec,
		"Scroll speed",
		"How far the mouse wheel and trackpad scroll terminals, files, lists and canvases, against \
		 the system's own speed.",
		|s| i64::from(s.scroll_speed),
		|s, v| s.scroll_speed = u16::try_from(v).unwrap_or(100),
		Steps {
			min:  i64::from(settings::SCROLL_SPEED_RANGE.0),
			max:  i64::from(settings::SCROLL_SPEED_RANGE.1),
			step: 25,
			unit: "%",
			zero: None,
		},
	);
	stepper(
		app,
		sec,
		"Scrollback",
		"Lines each terminal keeps, compressed in memory in the session daemon and in this window; \
		 lowering it frees the oldest at once, Clear frees them all. Crash recovery saves each \
		 terminal's newest 2 MiB.",
		|s| i64::try_from(s.scrollback_lines).unwrap_or(i64::MAX),
		|s, v| s.scrollback_lines = usize::try_from(v).unwrap_or(profile::SCROLLBACK_LINES),
		Steps { min: 1_000, max: 10_000_000, step: 10_000, unit: "lines", zero: None },
	);

	let sec = section(app, "Programs");
	switch(
		app,
		sec,
		"Native program surfaces",
		"Programs that speak the Tern Surface Protocol (omp) draw native views. Off, they draw in \
		 cells.",
		|s| s.native_surfaces,
		|s, v| s.native_surfaces = v,
	);
	switch(
		app,
		sec,
		"Native command output",
		"Show recognized commands (git, ls, cargo, docker…) as native views; the raw output stays \
		 one click away.",
		|s| s.command_lenses,
		|s, v| s.command_lenses = v,
	);
	stepper(
		app,
		sec,
		"Fold output longer than",
		"A command's longer output folds to its first and last lines once it finishes, and one \
		 command keeps this many lines or an eighth of the scrollback, whichever is more. Never: \
		 every line stays.",
		|s| i64::from(s.fold_output_lines),
		|s, v| s.fold_output_lines = u32::try_from(v).unwrap_or(profile::FOLD_OUTPUT_LINES),
		Steps { min: 0, max: 10_000_000, step: 10_000, unit: "lines", zero: Some("Never") },
	);
	switch(
		app,
		sec,
		"Native completion",
		"Show Tab completions in a native popover; the shell still decides what completes.",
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
		"Native composer editing",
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
		"Autocorrect in chat",
		"The keyboard corrects words and suggests the next one in omp's and agent chats' composers, \
		 as in a messaging app. Off, what you type goes in as typed.",
		|s| s.chat_autocorrect,
		|s, v| s.chat_autocorrect = v,
	);

	let sec = section(app, "Prompt");
	switch(
		app,
		sec,
		"Native prompt",
		"Tern draws the shell's prompt line itself (zsh, bash, fish, nushell and PowerShell), so it \
		 never wraps or smears on resize. Applies to new blocks.",
		|s| s.native_prompt,
		|s, v| s.native_prompt = v,
	);
	super::prompt::build(app, sec);
	super::segments::build(app, sec);
	super::prompt::build_collapse(app, sec);
	security(app);

	let sec = section(app, "Built in");
	let faces = profile::FONT_FAMILY.replace('"', "");
	let facts = [
		("Fonts after yours", faces),
		("Row height", String::from("The font's own line height, then Appearance › Line height")),
		(
			"Bold text",
			String::from(if profile::GRID.bold_is_bright {
				"Bright colors"
			} else {
				"Same colors"
			}),
		),
		("TERM_PROGRAM", String::from("tern")),
	];
	let ui = &mut app.ui;
	let dl = ui!(ui, sec => <dl class="pf-dl tn-pf-facts"/>).root;
	for (k, v) in facts {
		ui!(ui, dl => <dt>{k}</dt>);
		ui!(ui, dl => <dd class="mono">{v}</dd>);
	}
}

/// Terminal › Security and Pasting: what programs may do with the
/// clipboard, links and notifications, and what pasting confirms (kitty's
/// `clipboard_control`, `allow_hyperlinks`, `filter_notification` and
/// `paste_actions`).
fn security(app: &mut Tern) {
	let choices =
		[(Permission::Allow, "Allow"), (Permission::Ask, "Ask"), (Permission::Deny, "Never")];
	let sec = section(app, "Security");
	segmented(
		app,
		sec,
		"Programs copy to the clipboard",
		"vim, tmux and programs over ssh copy with OSC 52. Ask shows what a program copies first. \
		 Programs never read the clipboard.",
		&choices,
		|s| s.clipboard_write,
		|s, v| s.clipboard_write = v,
	);
	segmented(
		app,
		sec,
		"Program links",
		"OSC 8 links, whose text need not show where they go. Ask shows the address before opening; \
		 Never ignores them.",
		&choices,
		|s| s.hyperlinks,
		|s, v| s.hyperlinks = v,
	);
	switch(
		app,
		sec,
		"Program notifications",
		"Programs' alerts (OSC 9, 99 and 777) show as toasts and in the inbox. notification_filters \
		 in settings.json drops some, as kitty's filter_notification does.",
		|s| s.notifications,
		|s, v| s.notifications = v,
	);

	let sec = section(app, "Pasting");
	switch(
		app,
		sec,
		"Confirm risky pastes",
		"Ask before pasting control codes, or line breaks into a program that would run each line, \
		 offering to sanitize them.",
		|s| s.paste.confirm,
		|s, v| s.paste.confirm = v,
	);
	switch(
		app,
		sec,
		"Sanitize control codes",
		"Control codes paste as visible symbols, without asking.",
		|s| s.paste.replace_dangerous_control_codes,
		|s, v| s.paste.replace_dangerous_control_codes = v,
	);
	switch(
		app,
		sec,
		"Paste line breaks without Enter",
		"Into a program that would run each line, line breaks paste as NEL, which starts a new line \
		 without running the one before.",
		|s| s.paste.replace_newline,
		|s, v| s.paste.replace_newline = v,
	);
	switch(
		app,
		sec,
		"Confirm large pastes",
		&format!("Ask before pasting more than {} KB.", crate::paste::LARGE / 1024),
		|s| s.paste.confirm_if_large,
		|s, v| s.paste.confirm_if_large = v,
	);
	switch(
		app,
		sec,
		"Quote URLs at the prompt",
		"A URL pasted at the shell prompt is quoted, so ? and & stay part of it.",
		|s| s.paste.quote_urls_at_prompt,
		|s, v| s.paste.quote_urls_at_prompt = v,
	);
}

/// Sessions › Daemon's switch for [`settings::Settings::tray_icon`], named
/// after where the system puts the icon.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const TRAY_ICON: &str = if cfg!(target_os = "macos") {
	"Show in the menu bar"
} else {
	"Show in the system tray"
};

/// Where [`TRAY_ICON`]'s icon sits, for its hint. A Linux desktop shows it
/// only where its panel has a tray for status notifier items.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const TRAY_PLACE: &str = if cfg!(target_os = "macos") {
	"in the menu bar"
} else if cfg!(windows) {
	"in the system tray"
} else {
	"in the system tray (desktops with a status notifier tray, such as KDE Plasma)"
};

/// Sessions: the daemon (whether it starts at login and shows its icon),
/// this window's sessions, launch.
pub fn sessions(app: &mut Tern) {
	let sec = section(app, "Daemon");
	let attached = app.session.attached();
	let (tone, icon, line) = if attached {
		("ok", Icon::Check, "Running: sessions outlive this window")
	} else if app.session.is_ephemeral() {
		("", Icon::Info, "Off in headless runs: programs run in this process")
	} else {
		("warn", Icon::Warn, "Unavailable: programs here end with this window")
	};
	let ui = &mut app.ui;
	let status = ui!(ui, sec => <div class="pf-status">{icon}<span>{line}</span></div>).root;
	if !tone.is_empty() {
		ui.add_class(status, tone);
	}
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	login(app, sec);
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	switch(
		app,
		sec,
		TRAY_ICON,
		&format!(
			"While the daemon runs, Tern's icon {TRAY_PLACE} shows what is working and what needs \
			 you, and opens Tern, a new window or a kept one. Stop Sessions is there too."
		),
		|s| s.tray_icon,
		|s, v| s.tray_icon = v,
	);
	if let Some(socket) = crate::daemon::socket_path() {
		value(
			app,
			sec,
			"Socket",
			"Where windows, and tern whoami in a block, reach the daemon.",
			&socket.display().to_string(),
		);
	}

	let sec = section(app, "This window");
	let s = &app.session;
	let blocks: usize = s.tabs.iter().map(|t| t.root.leaves().len()).sum();
	let summary = format!(
		"{} · {} · {}",
		count(s.spaces.len(), "session"),
		count(s.tabs.len(), "tab"),
		count(blocks, "block")
	);
	let ctl = actions(app, sec, "Sessions", &summary);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" title={Command::SwitchSession.title()}
			on:click={|app: &mut Tern, _| Command::SwitchSession.run(app)}><i:layers/>"Switch session…"</button>
	);
	segmented(
		app,
		sec,
		"Clicking another session's tab",
		&format!(
			"In the side tab list and Mission Control. Stay keeps this session until a double click; \
			 the session switcher ({}) and the inbox always switch.",
			key(Command::SwitchSession, "ctrl+cmd+k")
		),
		&[(CrossSessionClick::Switch, "Switch"), (CrossSessionClick::Stay, "Stay")],
		|s| s.cross_session_click,
		|s, v| s.cross_session_click = v,
	);

	let sec = section(app, "At launch");
	switch(
		app,
		sec,
		"Reconnect to remote hosts",
		&format!(
			"Hosts the last window used attach again in the background. Off, they stay saved: \
			 Settings › Hosts lists them to connect when you choose. Sessions on {} always come \
			 back: the daemon keeps them.",
			hosts::THIS_MACHINE
		),
		|s| s.reconnect_hosts,
		|s, v| s.reconnect_hosts = v,
	);

	let sec = section(app, "Closing");
	segmented(
		app,
		sec,
		"Confirm before closing",
		"Closing a block, tab or session ends its programs. Running programs asks only when one is \
		 busy (a command, an agent mid-turn, an editor); idle shells and agents close at once. A \
		 locked session refuses to close either way.",
		&[
			(ConfirmClose::Never, "Never"),
			(ConfirmClose::RunningPrograms, "Running programs"),
			(ConfirmClose::Always, "Always"),
		],
		|s| s.confirm_close,
		|s, v| s.confirm_close = v,
	);
	switch(
		app,
		sec,
		"Close empty sessions",
		"A session closes once its last tab closes or moves away, and the window shows the one \
		 before it; turning this on closes the empty ones now. Locked sessions, sessions with \
		 parked panes and the last session stay.",
		|s| s.close_empty_sessions,
		|s, v| s.close_empty_sessions = v,
	);
}

/// `1 tab` / `3 tabs`.
fn count(n: usize, what: &str) -> String {
	if n == 1 {
		format!("1 {what}")
	} else {
		format!("{n} {what}s")
	}
}

/// Advanced: rendering, `settings.json`, the configuration folder, omp's
/// folder.
pub fn advanced(app: &mut Tern) {
	rendering(app);

	let sec = section(app, "Settings file");
	let ctl = actions(
		app,
		sec,
		"settings.json",
		"The settings changed from their defaults, as JSON. Reload applies edits made by hand.",
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title={Command::OpenConfig.title()}
				on:click={|app: &mut Tern, _| Command::OpenConfig.run(app)}><i:open/>"Open settings.json"</button>
			<button class="btn sm" title={Command::ReloadConfig.title()}
				on:click={|app: &mut Tern, _| Command::ReloadConfig.run(app)}><i:rewind/>"Reload"</button>
		</div>
	);
	if let Some(dir) = settings::config_dir() {
		value(
			app,
			sec,
			"Configuration folder",
			"settings.json, known_hosts and the hosts list live here.",
			&dir.display().to_string(),
		);
	}

	let sec = section(app, "Diagnostics");
	let ctl = actions(
		app,
		sec,
		"Logs and app state",
		"Each Tern process's log, a snapshot of what Tern shows now (the running command and the \
		 selection included), and the state Tern keeps between runs.",
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title={Command::OpenLogs.title()}
				on:click={|app: &mut Tern, _| Command::OpenLogs.run(app)}><i:bug/>"Open logs"</button>
			<button class="btn sm" title={Command::OpenAppData.title()}
				on:click={|app: &mut Tern, _| Command::OpenAppData.run(app)}><i:database/>"Open app data"</button>
		</div>
	);
	#[cfg(native)]
	if let Some(dir) = stencil_trace::log_dir() {
		value(
			app,
			sec,
			"Logs folder",
			"STENCIL_LOG sets what the logs record, STENCIL_TRACE records a profile.",
			&dir.display().to_string(),
		);
	}
	#[cfg(desktop)]
	switch(
		app,
		sec,
		"Send crash reports",
		"When Tern crashes, send the error, recent log lines and system and GPU details to Stencil. \
		 Reports also stay in the logs folder.",
		|s| s.crash_reports,
		|s, v| s.crash_reports = v,
	);

	if let Some(dir) = crate::themes::folder() {
		value(
			app,
			sec,
			"Themes folder",
			"CSS themes here (NAME.css, each built on another theme) join the built-in ones and \
			 change as you edit them. Make the folder if it is missing.",
			&dir.display().to_string(),
		);
	}

	#[cfg(native)]
	if let Some(dir) = crate::syntaxes::folder() {
		value(
			app,
			sec,
			"Syntaxes folder",
			"Sublime syntaxes here (NAME.sublime-syntax) highlight more languages, or replace the \
			 built-in ones. Make the folder if it is missing; changes show after a restart.",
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
	let ctl = row(app, sec, "omp folder", &hint);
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
			"All files access",
			"Lets Tern read an omp folder in shared storage. Android asks in its settings; come back \
			 to Tern once it is on.",
		);
		let ui = &mut app.ui;
		if granted {
			ui!(ui, ctl => <span class="dim">"Allowed"</span>);
		} else {
			ui!(ui, ctl =>
				<div class="pf-btns">
					<button class="btn sm" on:click={|_: &mut Tern, _| {
						stencil_platform::android::storage::request_all_files_access();
					}}><i:folder-open/>"Allow…"</button>
				</div>
			);
		}
	}
}

/// What "Drawing with" says when the CPU renderer was asked for but the
/// system has none: what to install on Linux.
#[cfg(target_os = "linux")]
const CPU_MISSING_HINT: &str = "The CPU renderer needs Mesa's lavapipe: install \
                                mesa-vulkan-drivers (Debian, Ubuntu, Fedora) or vulkan-swrast \
                                (Arch), then restart Tern.";
/// What "Drawing with" says when the CPU renderer was asked for but the
/// system has none.
#[cfg(not(target_os = "linux"))]
const CPU_MISSING_HINT: &str = "This system has no CPU renderer, so Tern draws on the GPU.";

/// Rendering: what draws the windows from the next start (desktop), the
/// adapter the window draws with now (warning when it fell back to a CPU
/// rasterizer, or when the CPU renderer asked for is missing) and the GPUs
/// that hung, then anti-aliasing, MSAA, frame rate, vsync and
/// frame queueing ([`settings::Settings::render_options`]), applied from the
/// next frame. Snapping text to pixels sits with the fonts
/// ([`super::appearance`]).
fn rendering(app: &mut Tern) {
	let sec = section(app, "Rendering");
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	renderer(app, sec);
	if let Some(gpu) = super::gpu(app).cloned() {
		// The CPU renderer the Renderer setting chose is no fallback.
		let fallback = gpu.software && !gpu.cpu;
		if fallback {
			let ui = &mut app.ui;
			ui!(ui, sec =>
				<div class="pf-status warn">{Icon::Warn}<span>"Software rendering: no usable GPU driver, so every frame is drawn on the CPU"</span></div>
			);
		}
		if gpu.cpu_missing {
			let ui = &mut app.ui;
			ui!(ui, sec =>
				<div class="pf-status warn">{Icon::Warn}<span>"CPU renderer unavailable: no software renderer is installed, so Tern draws on the GPU"</span></div>
			);
		}
		let (hint, text) = if gpu.cpu_missing {
			(CPU_MISSING_HINT, gpu.to_string())
		} else if gpu.cpu {
			(
				"Tern draws on the CPU: glass, blurs and animation cost CPU time.",
				format!("CPU renderer: {gpu}"),
			)
		} else if fallback {
			(
				"Glass, blurs and animation cost CPU time. On Linux, install Mesa's Vulkan driver for \
				 the GPU; the Solid material spares the window's blur.",
				gpu.to_string(),
			)
		} else {
			("The GPU and graphics API the window draws with.", gpu.to_string())
		};
		value(app, sec, "Drawing with", hint, &text);
	}
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	hung_gpus(app, sec);
	switch(
		app,
		sec,
		"Anti-aliasing",
		"Smooth edges on shapes, borders and strokes. Text keeps its own smoothing.",
		|s| s.antialias,
		|s, v| s.antialias = v,
	);
	let levels: Vec<(Msaa, &str)> = Msaa::ALL.iter().map(|&m| (m, m.label())).collect();
	segmented(
		app,
		sec,
		"MSAA",
		"Shades every edge at several samples per pixel: finer curves and hairlines, more GPU work. \
		 Lowered to what the GPU supports.",
		&levels,
		|s| s.msaa,
		|s, v| s.msaa = v,
	);
	let rates = FrameRate::ALL.map(|rate| (rate, rate.label()));
	segmented(
		app,
		sec,
		"Frame rate",
		"Most frames a second Tern draws. Lower uses less power on fast displays; it rounds down to \
		 an even share of the display's refresh, so 60 draws 55 on a 165 Hz display.",
		&rates,
		|s| s.frame_rate,
		|s, v| s.frame_rate = v,
	);
	switch(
		app,
		sec,
		"VSync",
		"Frames wait for the display's refresh. Off shows each one at once: a little sooner, but it \
		 may tear. Doesn't change the frame rate.",
		|s| s.sync_to_display,
		|s, v| s.sync_to_display = v,
	);
	segmented(
		app,
		sec,
		"Frames queued",
		"Frames the GPU may prepare ahead of the display: fewer answer input sooner, more keep \
		 heavy animation smooth.",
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
		"Renderer",
		"What draws Tern's windows. Automatic uses the graphics card and stops using one that stops \
		 responding. Applies after a restart.",
		&[
			(Renderer::Auto, "Automatic"),
			(Renderer::Gpu, "GPU"),
			(Renderer::Integrated, "Integrated GPU"),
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
		"Restart to switch renderers",
		"Tern draws with the new renderer once it starts again; your programs keep running.",
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title={Command::RestartTern.title()}
				on:click={|app: &mut Tern, _| Command::RestartTern.run(app)}><i:repeat/>"Restart Tern"</button>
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
	let ctl = actions(app, sec, "Graphics cards that stopped responding", &hint);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title="Forget the graphics cards that stopped responding"
				on:click={|app: &mut Tern, _| hangs::forget(app)}><i:trash/>"Forget"</button>
		</div>
	);
}

/// A stacked row showing `text` in mono, selectable, with a Copy button.
fn value(app: &mut Tern, sec: NodeId, label: &str, hint: &str, text: &str) {
	let ctl = row(app, sec, label, hint);
	stack(app, ctl);
	let (copied, name) = (text.to_owned(), format!("Copy {}", label.to_lowercase()));
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<div class="tn-pf-val">
			<span class="mono" title={text.to_owned()}>{text.to_owned()}</span>
			<button class="icon-btn" title={name.clone()} aria-label={name}
				on:click={move |app: &mut Tern, _| copy(app, &copied)}><i:copy/></button>
		</div>
	);
}

/// Puts `text` on the clipboard and says so.
pub(super) fn copy(app: &mut Tern, text: &str) {
	app.session.out.copy(text.to_owned());
	stencil_kit::toast(&mut app.ui, "Copied", text);
	app.render();
}
