//! The General, Terminal, Sessions and Advanced pages.

use stencil_icons::Icon;
use stencil_kit::prefs::{Steps, actions, row, section, segmented, stack, stepper, switch, text};
use stencil_termview::OptionAsAlt;
use stencil_ui::{NodeId, ui};

use super::Tern;
use crate::{
	profile,
	settings::{self, AutoSave, BlockKind, DEFAULT_AGENT, LinkClick, LinkTarget, Msaa, TabDir},
	view::commands::Command,
};

/// General: the shell, the agent command, new tabs and splits, selection,
/// links, the Files pane, saving and (desktop) updates.
pub fn general(app: &mut Tern) {
	let sec = section(app, "Shell");
	text(
		app,
		sec,
		"Shell",
		"What new blocks on this Mac run, as a login shell. Empty runs zsh.",
		profile::SHELL.0,
		|s| s.shell.clone(),
		|s, v| s.shell = v,
	);
	text(
		app,
		sec,
		"Agent command",
		"What agent blocks (⇧⌘A) run through the shell.",
		DEFAULT_AGENT,
		|s| s.agent_command.clone(),
		|s, v| s.agent_command = v,
	);

	let sec = section(app, "Tabs and splits");
	segmented(
		app,
		sec,
		"New tabs and splits open",
		"What ⌘T, ⌘D and ⇧⌘D start. ⇧⌘T always opens a shell block, ⇧⌘A an agent block.",
		&[(BlockKind::Shell, "Shell"), (BlockKind::Agent, "Agent")],
		|s| s.new_blocks,
		|s, v| s.new_blocks = v,
	);
	segmented(
		app,
		sec,
		"New tabs start in",
		"Splits always start in the directory of the block they split.",
		&[(TabDir::Focused, "Current directory"), (TabDir::Home, "Home")],
		|s| s.new_tabs,
		|s, v| s.new_tabs = v,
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

	let sec = section(app, "Links");
	segmented(
		app,
		sec,
		"Open links with",
		"Links in terminal output and program views. ⌘-click always opens one; with Click, a drag \
		 still selects and programs that use the mouse, such as vim and tmux, keep plain clicks.",
		&[(LinkClick::Click, "Click"), (LinkClick::Command, "⌘-click")],
		|s| s.link_click,
		|s, v| s.link_click = v,
	);
	segmented(
		app,
		sec,
		"Open web links in",
		"⌥ with the click opens the other one. File links always open in Tern.",
		&[(LinkTarget::Tern, "Tern"), (LinkTarget::Browser, "Default browser")],
		|s| s.link_target,
		|s, v| s.link_target = v,
	);

	let sec = section(app, "Files");
	switch(
		app,
		sec,
		"Show hidden files",
		"Dotfiles show in the Files pane (⇧⌘. there). .git and .DS_Store never do.",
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
		"The filter (⌘F in Files) also looks inside ignored folders such as node_modules.",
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
		"Preview on click",
		"A click on a file previews it even when no editor block is open (else ⏎ or Space).",
		|s| s.file_tree.preview_click,
		|s, v| s.file_tree.preview_click = v,
	);

	let sec = section(app, "Saving");
	segmented(
		app,
		sec,
		"Auto-save",
		"File blocks save without ⌘S. Unsaved text survives quitting either way, and a file changed \
		 on disk is never saved over.",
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

	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	crate::view::update::section(app);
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

/// Terminal: native program surfaces, command output and completion, the
/// native prompt and its style, and the profile Tern is built with.
pub fn terminal(app: &mut Tern) {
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
	switch(
		app,
		sec,
		"Native completion",
		"Show Tab completions in a native popover; the shell still decides what completes.",
		|s| s.native_completion,
		|s, v| s.native_completion = v,
	);
	switch(
		app,
		sec,
		"Native composer editing",
		"Select with ⇧ and the arrows or by dragging in omp's composer, then type over it, ⌘X, ⌘C \
		 or ⌘A. Off, or in Vim mode, every key goes to the program.",
		|s| s.native_editing,
		|s, v| s.native_editing = v,
	);

	let sec = section(app, "Prompt");
	switch(
		app,
		sec,
		"Native prompt",
		"Tern draws zsh's prompt line itself, so it never wraps or smears on resize. Applies to new \
		 blocks.",
		|s| s.native_prompt,
		|s, v| s.native_prompt = v,
	);
	super::prompt::build(app, sec);

	let sec = section(app, "Built in");
	let (x, y) = profile::GRID.padding;
	let face = profile::FONT_FAMILY
		.split(',')
		.next()
		.unwrap_or_default()
		.trim_matches([' ', '"']);
	let facts = [
		("Scrollback", format!("{} lines per block", thousands(profile::SCROLLBACK_LINES))),
		("Font", format!("{face}, line height {}", profile::GRID.line_height)),
		("Padding", format!("{x} × {y} px")),
		("Option key", String::from(option_key(profile::GRID.option_as_alt))),
		(
			"Bold text",
			String::from(if profile::GRID.bold_is_bright {
				"Bright colours"
			} else {
				"Same colours"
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

/// The Built in fact for an Option key choice.
const fn option_key(option: Option<OptionAsAlt>) -> &'static str {
	match option {
		None => "Alt on U.S. layouts, else composes",
		Some(OptionAsAlt::Off) => "Composes characters",
		Some(OptionAsAlt::Both) => "Alt (either key)",
		Some(OptionAsAlt::Left) => "Left is Alt, right composes",
		Some(OptionAsAlt::Right) => "Right is Alt, left composes",
	}
}

/// `n` with thin thousands separators (`200 000`).
fn thousands(n: usize) -> String {
	let digits = n.to_string();
	let mut out = String::new();
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push('\u{2009}');
		}
		out.push(c);
	}
	out
}

/// Sessions: the daemon, this window's sessions, launch.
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

	let sec = section(app, "At launch");
	switch(
		app,
		sec,
		"Reconnect to remote hosts",
		"Hosts the last window used attach again in the background. Sessions on this Mac always \
		 come back: the daemon keeps them.",
		|s| s.reconnect_hosts,
		|s, v| s.reconnect_hosts = v,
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
		"Every setting on these pages, as JSON. Reload applies edits made by hand.",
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

	if let Some(source) = crate::themes::Source::find() {
		let profile = source
			.profile
			.as_ref()
			.map_or_else(String::new, |name| format!("omp profile {name}. "));
		let hint = format!(
			"{profile}Themes follow config.yml here as it changes; your own themes in themes/ join \
			 the built-in ones."
		);
		value(app, sec, "omp folder", &hint, &source.dir.display().to_string());
	}
}

/// Rendering: anti-aliasing, MSAA, vsync and frame queueing
/// ([`settings::Settings::render_options`]), applied from the next frame.
fn rendering(app: &mut Tern) {
	let sec = section(app, "Rendering");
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
	switch(
		app,
		sec,
		"VSync",
		"Frames wait for the display's refresh. Off shows them at once and may tear.",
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
		|s| s.frame_latency,
		|s, v| s.frame_latency = v,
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
	app.session.clipboard = Some(text.to_owned());
	stencil_kit::toast(&mut app.ui, "Copied", text);
	app.render();
}

#[cfg(test)]
mod tests {
	use super::thousands;

	#[test]
	fn thousands_group_from_the_right() {
		assert_eq!(thousands(200_000), "200\u{2009}000");
		assert_eq!(thousands(1_234_567), "1\u{2009}234\u{2009}567");
		assert_eq!(thousands(999), "999");
	}
}
