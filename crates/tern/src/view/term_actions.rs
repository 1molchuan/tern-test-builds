//! The Terminal Actions sheet (phone): what the desktop's pane menu offers
//! a shell, for a thumb (`.ta-acts`, `styles/term-actions.css`).
//!
//! A long press on a terminal's blank space, or ⋯ in the selection's edit
//! menu, opens it in place of the desktop's pane menu ([`routes`]: the
//! phone shell, a shell pane that isn't a chat). It holds no layout
//! actions (splits, picture in picture, zoom, park: a phone shows one pane
//! at a time; the top bar's ⋯ sheet keeps the pane's and tab's own) and no
//! keycaps:
//!
//! - three tiles in thumb reach: Paste, Select Output (the latest command's
//!   output, with handles), Find;
//! - the keys the key row leaves out: Home, End, Page Up, Page Down;
//! - Command History…, Insert Path…, Open Scrollback in Editor and Fold Long
//!   Output, each naming what it acts on;
//! - the shell's own: Clear Screen & Scrollback (which confirms with its exact
//!   scope) and Restart Shell.
//!
//! Done, a swipe down, the scrim or Esc dismisses it.

use serde_json::{Value, json};
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, ui};

use super::{
	Tern,
	commands::Command,
	phone,
	phone_sheet::{self, Detent, Row, Spec, Tile},
	softkeys, term_history, term_run,
	touch::{self, Haptic},
};

/// The keys the sheet presses: label, accessible name, glyph and key.
const KEYS: [(&str, &str, &str, stencil_platform::Key); 4] = [
	("Home", "Home", "⇤", stencil_platform::Key::Home),
	("End", "End", "⇥", stencil_platform::Key::End),
	("PgUp", "Page up", "⇞", stencil_platform::Key::PageUp),
	("PgDn", "Page down", "⇟", stencil_platform::Key::PageDown),
];

/// Whether a press on pane `id`'s content opens the sheet rather than the
/// pane menu: on the phone shell, in a shell (running or ended) that shows
/// no chat.
pub fn routes(app: &Tern, id: u64) -> bool {
	if !phone::on(app) {
		return false;
	}
	let Some(pane) = app.session.pane(id) else {
		return false;
	};
	if pane.term.is_none() && pane.ended.is_none() {
		return false;
	}
	!app
		.stage
		.grid(id)
		.is_some_and(|grid| softkeys::chat(&app.ui, grid.root()))
}

/// Opens the sheet for pane `id` (focusing it), at Medium.
pub fn open(app: &mut Tern, id: u64) {
	if app.session.focus_id() != Some(id) {
		app.session.focus(id);
		app.render();
	}
	let spec = Spec::new("Terminal Actions")
		.at(Detent::Medium)
		.class("ta-acts");
	phone_sheet::open(app, spec, move |app, parts| build(app, parts.page, id));
}

/// Fills the sheet's first page for pane `id`.
fn build(app: &mut Tern, page: NodeId, id: u64) {
	let facts = Facts::of(app, id);
	let ui = &mut app.ui;
	let tiles = phone_sheet::tiles(ui, page);
	Tile::new("Paste", Icon::Clipboard)
		.key("paste")
		.on_click(move |app| run(app, Command::Paste))
		.mount(ui, tiles);
	Tile::new("Select Output", Icon::Selection)
		.key("select-output")
		.disabled(!facts.blocks)
		.on_click(move |app| {
			phone_sheet::close(app);
			super::term_select::select_output(app, id);
		})
		.mount(ui, tiles);
	Tile::new("Find", Icon::Search)
		.key("find")
		.on_click(move |app| run(app, Command::Find))
		.mount(ui, tiles);
	let nav = ui!(ui, page => <div class="ta-nav" role="group" aria-label="Keys"/>).root;
	for (label, name, glyph, key) in KEYS {
		ui!(ui, nav =>
			<button class="ta-key tp-press tp-btn" type="button" aria-label={name}
				on:click={move |app: &mut Tern, _| press(app, key)}>
				<span class="ta-glyph" aria-hidden="true">{glyph}</span>
				<span aria-hidden="true">{label}</span>
			</button>
		);
	}
	let group = phone_sheet::group(ui, page, "Scrollback");
	Row::new("Command History…")
		.icon(Icon::History)
		.value(format!("{} cmds", facts.commands))
		.chevron()
		.key("history")
		.on_click(move |app| term_history::push(app, id))
		.mount(ui, group);
	Row::new("Insert Path…")
		.icon(Icon::PathInsert)
		.value(facts.folder.clone())
		.key("insert-path")
		.on_click(|app| run(app, Command::InsertPath))
		.mount(ui, group);
	Row::new("Open Scrollback in Editor")
		.icon(Icon::File)
		.value(format!("{} ln", grouped(facts.lines)))
		.key("open-scrollback")
		.disabled(!facts.live)
		.on_click(|app| run(app, Command::OpenScrollback))
		.mount(ui, group);
	Row::new("Fold Long Output")
		.icon(Icon::List)
		.value("nearest")
		.key("fold")
		.disabled(!facts.blocks)
		.on_click(|app| run(app, Command::FoldOutput))
		.mount(ui, group);
	let shell = phone_sheet::group(ui, page, "Shell");
	Row::new("Clear Screen & Scrollback")
		.icon(Icon::Eraser)
		.value(format!("{} ln", grouped(facts.lines)))
		.key("clear")
		.disabled(!facts.live)
		.on_click(|app| run(app, Command::Clear))
		.mount(ui, shell);
	let running = facts.running.clone();
	let name = facts.shell.clone();
	Row::new("Restart Shell")
		.icon(Icon::Refresh)
		.value(facts.shell)
		.destructive()
		.key("restart")
		.on_click(move |app| restart(app, &name, running.as_deref()))
		.mount(ui, shell);
}

/// Restarts pane `id`'s shell (`name`): at once at a prompt; while a
/// program runs (`running`, its command line) only after a confirmation
/// naming it, as restarting ends it.
fn restart(app: &mut Tern, name: &str, running: Option<&str>) {
	phone_sheet::close(app);
	let Some(line) = running else {
		Command::Restart.run(app);
		return;
	};
	let ask =
		term_run::Confirm::new("Restart the shell?", format!("Restart {name}"), |app: &mut Tern| {
			Command::Restart.run(app);
		})
		.prose("Ends ")
		.machine(line.to_owned())
		.prose(", which is still running, and starts a fresh ")
		.machine(name.to_owned())
		.prose(". The scrollback stays.");
	term_run::confirm(app, ask);
}

/// What the sheet's rows say about pane `id`.
struct Facts {
	/// Commands in the history log.
	commands: usize,
	/// The pane's folder, as the history's scope names it.
	folder:   String,
	/// Lines in the scrollback and on the screen.
	lines:    usize,
	/// The shell runs (it has a terminal to clear or save).
	live:     bool,
	/// The shell marks its commands (OSC 133), so output can be selected
	/// and folded by command.
	blocks:   bool,
	/// The shell's name: `zsh`.
	shell:    String,
	/// The command line running in it, if any.
	running:  Option<String>,
}

impl Facts {
	/// Reads them off pane `id`.
	fn of(app: &Tern, id: u64) -> Self {
		let pane = app.session.pane(id);
		let term = pane.and_then(|p| p.term.as_ref());
		let lines = term.map_or(0, |t| {
			let screen = t.screen();
			screen.history_len() + usize::from(screen.rows())
		});
		let blocks = pane.is_some_and(|p| p.commands.running.is_some() || p.commands.last.is_some());
		let shell = pane
			.and_then(|p| p.agent.command.as_deref())
			.and_then(|c| c.split_whitespace().next())
			.map(|c| c.rsplit('/').next().unwrap_or(c).to_owned())
			.or_else(|| {
				std::env::var("SHELL")
					.ok()
					.and_then(|s| s.rsplit('/').next().map(str::to_owned))
			})
			.unwrap_or_else(|| String::from("shell"));
		let running = pane
			.and_then(|p| p.commands.running.as_ref())
			.map(|r| r.line.clone())
			.filter(|l| !l.is_empty());
		Self {
			running,
			commands: term_history::count(app),
			folder: term_history::folder_label(app, id),
			lines,
			live: term.is_some(),
			blocks,
			shell,
		}
	}
}

/// `n` with thousands grouped: `2,048`.
fn grouped(n: usize) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// Closes the sheet and runs `command` on the focused pane.
fn run(app: &mut Tern, command: Command) {
	phone_sheet::close(app);
	command.run(app);
}

/// Presses `key` in the focused pane, the sheet staying up: a selection
/// tick per press.
fn press(app: &mut Tern, key: stencil_platform::Key) {
	touch::haptic(app, Haptic::Selection);
	super::extrakeys::press_key(app, key);
}

/// Where the sheet stands (automation state).
pub fn state(app: &Tern) -> Value {
	json!({ "open": phone_sheet::is_open(app) && !app.ui.query_all(".ps-sheet.ta-acts").unwrap_or_default().is_empty() })
}

#[cfg(test)]
mod tests {
	use super::grouped;

	#[test]
	fn counts_group_thousands() {
		assert_eq!(grouped(7), "7");
		assert_eq!(grouped(2048), "2,048");
		assert_eq!(grouped(1_234_567), "1,234,567");
	}
}
