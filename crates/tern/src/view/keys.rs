//! Global shortcuts and outside-press dismissal.
//!
//! [`binding`] is the one shortcut table: the baked profile's
//! at once. A focused grid hands every bound key to the app
//! ([`kept`], through `TermHost::grid_keeps`); everything else goes to the
//! program. Chords apply wherever focus is; the plain keys (Home, End, ⇧↵,
//! ⌃←/→) only while a grid has focus, and Home/End only outside
//! full-screen programs so editors keep them.
//!
//! | keys | action |
//! |---|---|
//! | ⌃⇧P, ⌘K, ⇧⌘P | palette |
//! | ⌃⇧T, ⌘T | new tab (in the focused pane's directory) |
//! | ⌃⇧N, ⌃↵ | new window |
//! | ⌃⇧↵, ⌘D / ⌃⇧O, ⇧⌘D | split right / split down |
//! | ⌃⇧W, ⌘W / ⌃⇧Q, ⌥⌘W | close pane / close tab |
//! | ⌃⇧R, ⇧⌘↵ | zoom the focused pane, or restore it |
//! | ⌃⇧] ⌃⇧[, ⌘] ⌘[ | next / previous pane |
//! | ⌃⌥⇧←↑→↓, ⌥⌘←↑→↓ | focus the pane in that direction |
//! | ⌃⌘←↑→↓ / ⌃⌘= | move the nearest divider / even out splits |
//! | ⌃⇧→ ⌃⇧←, ⇧⌘] ⇧⌘[ | next / previous tab |
//! | ⌃⇧1…9, ⌘1…9 / ⌃⇧0 | tab by number / tab 10 |
//! | ⌃⇧. / ⌃⇧, | move the tab right / left |
//! | ⌃⌥⇧T, ⇧⌘R | rename tab |
//! | ⌃⇧C, ⌘C / ⌃⇧V, ⌘V / ⌃⇧S | copy / paste / paste the selection |
//! | ⌃⇧↑ ⌃⇧↓ | scroll a line |
//! | ⌃⇧⇞ ⌃⇧⇟, ⇧⇞ ⇧⇟ | scroll a page |
//! | ⌃⇧↖ ⌃⇧↘, ↖ ↘ | scroll to the top / bottom |
//! | ⌃⇧Z ⌃⇧X, ⌘↑ ⌘↓ | previous / next prompt |
//! | ⌃⇧H | open the scrollback in an editor |
//! | ⌘F, ⌘G / ⇧⌘G | find in scrollback, older / newer match |
//! | ⇧⌘K | clear screen and scrollback |
//! | ⌃⇧= ⌃⇧− ⌃⇧⌫, ⌘+ ⌘− ⌘0 | font size up / down / reset |
//! | ⌃⇧F2 / ⌃⇧F5 | open / reload `settings.json` |
//! | ⌃⌘S | toggle the sidebar |
//! | ⌃⌘L | next layout (classic, edge, strip, rail, float, tiles) |
//! | ⇧↵ | sends `ESC CR` |
//! | ⌃← / ⌃→ | word left / right (`ESC b` / `ESC f`) |
//! | ↵ | restart an exited pane's shell |
//! | Esc | close the open menu, rename field or find bar |
//! | ⌘Q | quit |

use stencil_ui::{Event, EventKind, Key, Modifiers, NodeId};

use super::{Tern, commands, commands::Command, find, menus, palette};
use crate::layout::Dir;

/// The macOS key codes of F2 and F5 (`kVK_F2`, `kVK_F5`).
const F2: u16 = 0x78;
/// See [`F2`].
const F5: u16 = 0x60;

/// Digits and the characters Shift makes of them on a US layout (a chord
/// may arrive as either).
const DIGITS: [(char, char); 10] = [
	('1', '!'),
	('2', '@'),
	('3', '#'),
	('4', '$'),
	('5', '%'),
	('6', '^'),
	('7', '&'),
	('8', '*'),
	('9', '('),
	('0', ')'),
];

/// What a shortcut does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
	/// Run a command.
	Run(Command),
	/// Open the palette.
	Palette,
	/// Activate tab `n` (0-based).
	Tab(usize),
	/// Focus the pane in a direction.
	Focus(Dir),
	/// Move the nearest divider.
	Resize(Dir),
	/// Older (`true`) or newer find match.
	FindStep(bool),
	/// Scroll to the top (`true`) or bottom, outside full-screen programs.
	Edge(bool),
	/// Write these bytes to the focused program.
	Send(&'static [u8]),
}

/// Whether `key` is `a` or its shifted form `b` (chords with Shift may
/// arrive either way).
const fn is(key: &Key, a: char, b: char) -> bool {
	matches!(key, Key::Char(c) if c.to_ascii_lowercase() == a || *c == b)
}

/// The direction of an arrow key.
const fn arrow(key: &Key) -> Option<Dir> {
	match key {
		Key::Left => Some(Dir::Left),
		Key::Right => Some(Dir::Right),
		Key::Up => Some(Dir::Up),
		Key::Down => Some(Dir::Down),
		_ => None,
	}
}

/// The shortcut `key` with `m` triggers, if any.
pub fn binding(key: &Key, m: Modifiers) -> Option<Action> {
	use Action::Run;
	let (ctrl, shift, alt, cmd) = (m.ctrl, m.shift, m.alt, m.meta);
	if ctrl && shift && !cmd {
		return ctrl_shift(key, alt);
	}
	if cmd {
		return mac(key, shift, alt, ctrl);
	}
	match (key, ctrl, shift, alt) {
		(Key::Enter, true, false, false) => Some(Run(Command::NewWindow)),
		(Key::Enter, false, true, false) => Some(Action::Send(b"\x1b\r")),
		(Key::Left, true, false, false) => Some(Action::Send(b"\x1bb")),
		(Key::Right, true, false, false) => Some(Action::Send(b"\x1bf")),
		(Key::Home, false, false, false) => Some(Action::Edge(true)),
		(Key::End, false, false, false) => Some(Action::Edge(false)),
		_ => None,
	}
}

/// The profile's bindings: ⌃⇧ (and ⌃⌥⇧) chords.
fn ctrl_shift(key: &Key, alt: bool) -> Option<Action> {
	use Action::Run;
	if let Some(dir) = arrow(key) {
		return Some(match (alt, dir) {
			(true, dir) => Action::Focus(dir),
			(false, Dir::Up) => Run(Command::LineUp),
			(false, Dir::Down) => Run(Command::LineDown),
			(false, Dir::Right) => Run(Command::NextTab),
			(false, Dir::Left) => Run(Command::PrevTab),
		});
	}
	if alt {
		return is(key, 't', 'T').then_some(Run(Command::Rename));
	}
	if let Some(n) = DIGITS.iter().position(|&(d, s)| is(key, d, s)) {
		return Some(Action::Tab(n));
	}
	let command = match key {
		Key::Enter => Command::SplitRight,
		Key::PageUp => Command::PageUp,
		Key::PageDown => Command::PageDown,
		Key::Home => Command::ScrollTop,
		Key::End => Command::ScrollBottom,
		Key::Backspace => Command::FontReset,
		Key::Other(F2) => Command::OpenConfig,
		Key::Other(F5) => Command::ReloadConfig,
		k if is(k, 'p', 'P') => return Some(Action::Palette),
		k if is(k, 'z', 'Z') => Command::PromptUp,
		k if is(k, 'x', 'X') => Command::PromptDown,
		k if is(k, 'h', 'H') => Command::OpenScrollback,
		k if is(k, 't', 'T') => Command::NewTab,
		k if is(k, 'q', 'Q') => Command::CloseTab,
		k if is(k, '.', '>') => Command::MoveTabRight,
		k if is(k, ',', '<') => Command::MoveTabLeft,
		k if is(k, 'c', 'C') => Command::Copy,
		k if is(k, 'v', 'V') => Command::Paste,
		k if is(k, 's', 'S') => Command::PasteSelection,
		k if is(k, '=', '+') => Command::FontUp,
		k if is(k, '-', '_') => Command::FontDown,
		k if is(k, 'n', 'N') => Command::NewWindow,
		k if is(k, 'w', 'W') => Command::ClosePane,
		k if is(k, ']', '}') => Command::NextPane,
		k if is(k, '[', '{') => Command::PrevPane,
		k if is(k, 'r', 'R') => Command::Zoom,
		k if is(k, 'o', 'O') => Command::SplitDown,
		_ => return None,
	};
	Some(Run(command))
}

/// Tern's macOS ⌘ chords.
fn mac(key: &Key, shift: bool, alt: bool, ctrl: bool) -> Option<Action> {
	use Action::Run;
	if let Some(dir) = arrow(key) {
		return match (alt, ctrl, dir) {
			(true, false, dir) => Some(Action::Focus(dir)),
			(false, true, dir) => Some(Action::Resize(dir)),
			(false, false, Dir::Up) => Some(Run(Command::PromptUp)),
			(false, false, Dir::Down) => Some(Run(Command::PromptDown)),
			_ => None,
		};
	}
	if let Some(n) = DIGITS[..9].iter().position(|&(d, _)| matches!(key, Key::Char(c) if *c == d)) {
		return Some(Action::Tab(n));
	}
	let command = match key {
		Key::Enter if shift => Command::Zoom,
		k if shift && is(k, 'k', 'K') => Command::Clear,
		k if is(k, 'k', 'K') => return Some(Action::Palette),
		k if shift && is(k, 'p', 'P') => return Some(Action::Palette),
		k if shift && is(k, 'd', 'D') => Command::SplitDown,
		k if is(k, 'd', 'D') => Command::SplitRight,
		k if alt && is(k, 'w', 'W') => Command::CloseTab,
		k if is(k, 'w', 'W') => Command::ClosePane,
		k if ctrl && is(k, '=', '+') => Command::Equalize,
		k if ctrl && is(k, 's', 'S') => Command::Sidebar,
		k if ctrl && is(k, 'l', 'L') => Command::NextLayout,
		k if shift && is(k, ']', '}') => Command::NextTab,
		k if shift && is(k, '[', '{') => Command::PrevTab,
		k if is(k, ']', '}') => Command::NextPane,
		k if is(k, '[', '{') => Command::PrevPane,
		k if shift && is(k, 'r', 'R') => Command::Rename,
		k if is(k, 'g', 'G') => return Some(Action::FindStep(!shift)),
		k if is(k, 'f', 'F') => Command::Find,
		k if is(k, 't', 'T') => Command::NewTab,
		k if is(k, '=', '+') => Command::FontUp,
		k if is(k, '-', '_') => Command::FontDown,
		k if is(k, '0', ')') => Command::FontReset,
		k if is(k, 'q', 'Q') => Command::Quit,
		_ => return None,
	};
	Some(Run(command))
}

/// Whether `action` applies now: find steps need the find bar, Home/End
/// stay with full-screen programs.
fn applies(app: &Tern, action: Action) -> bool {
	match action {
		Action::FindStep(_) => find::is_open(app),
		Action::Edge(_) => app
			.session
			.focused()
			.and_then(|p| p.term.as_ref())
			.is_some_and(|t| !t.screen().alt_screen()),
		_ => true,
	}
}

/// Whether a focused grid hands `key` to the app (`TermHost::grid_keeps`).
pub fn kept(app: &Tern, key: &Key, mods: Modifiers) -> bool {
	binding(key, mods).is_some_and(|a| applies(app, a))
}

/// Installs the document-level key and press handlers.
pub fn install(app: &mut Tern) {
	let body = app.ui.body();
	app.ui.on(body, EventKind::KeyDown, keydown);
	app.ui.on(body, EventKind::PointerDown, pointerdown);
}

/// Closes the open menu or rename field on a press outside it. A target
/// gone by now was re-rendered by its own handler (a sidebar row that just
/// opened a menu), which already decided what stays open.
fn pointerdown(app: &mut Tern, ev: &mut Event) {
	if !app.ui.contains(ev.target) {
		return;
	}
	let outside = |app: &Tern, root: Option<NodeId>| {
		root.is_some_and(|r| {
			app.ui.contains(r) && ev.target != r && !app.ui.ancestors(ev.target).any(|a| a == r)
		})
	};
	if outside(app, app.menus.root()) {
		menus::close(app);
		super::stage::focus_grid(app);
	}
}

/// The document keydown listener.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if palette::is_open(app) {
		return;
	}
	let m = ev.mods;
	let in_grid = app.ui.has_class(ev.target, "tv-input");
	let chord = m.meta || (m.ctrl && m.shift);
	let handled = match binding(&key, m) {
		Some(action) if (chord || in_grid) && applies(app, action) => {
			run(app, action);
			true
		},
		_ if m.meta || m.ctrl => false,
		_ => match key {
			Key::Escape => menus::close(app) || close_find(app),
			Key::Enter => restart_ended(app),
			_ => false,
		},
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Runs a shortcut's action.
fn run(app: &mut Tern, action: Action) {
	match action {
		Action::Run(command) => command.run(app),
		Action::Palette => palette::open(app),
		Action::Tab(n) => {
			app.session.select_tab(n);
			app.render();
		},
		Action::Focus(dir) => commands::focus_dir(app, dir),
		Action::Resize(dir) => commands::resize(app, dir),
		Action::FindStep(older) => find::step(app, older),
		Action::Edge(top) => {
			let command = if top { Command::ScrollTop } else { Command::ScrollBottom };
			command.run(app);
		},
		Action::Send(bytes) => {
			if let Some(term) = app
				.session
				.focus_id()
				.and_then(|id| app.session.pane_mut(id))
				.and_then(|p| p.term.as_mut())
			{
				term.write(bytes);
			}
			app.render();
		},
	}
}

/// Esc with the find bar open (and its field unfocused): closes it.
fn close_find(app: &mut Tern) -> bool {
	let open = find::is_open(app);
	if open {
		find::close(app);
	}
	open
}

/// ↵ on a pane whose shell exited or failed to start: restarts it.
fn restart_ended(app: &mut Tern) -> bool {
	let Some(pane) = app.session.focused().filter(|p| !p.alive()) else {
		return false;
	};
	let id = pane.id;
	app.session.restart(id);
	app.render();
	true
}

/// Copies pane `id`'s selection and says so.
pub fn copy(app: &mut Tern, id: u64) {
	let Tern { ui, session, stage, .. } = app;
	let term = session.pane(id).and_then(|p| p.term.as_ref());
	if let Some(grid) = stage.grid(id)
		&& grid.copy(ui, term)
	{
		stencil_kit::toast(ui, "Copied", "");
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Modifiers from flags: ⇧ ⌃ ⌥ ⌘.
	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	const fn mods(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
		Modifiers { shift, ctrl, alt, meta }
	}

	const CS: Modifiers = mods(true, true, false, false);
	const CSA: Modifiers = mods(true, true, true, false);
	const CMD: Modifiers = mods(false, false, false, true);
	const NONE: Modifiers = mods(false, false, false, false);

	#[expect(clippy::unnecessary_wraps, reason = "compared with `binding`'s result as is")]
	fn run(c: Command) -> Option<Action> {
		Some(Action::Run(c))
	}

	#[test]
	fn shifted_chords_match_either_shifted_form() {
		assert_eq!(binding(&Key::Char('t'), CS), run(Command::NewTab));
		assert_eq!(binding(&Key::Char('T'), CS), run(Command::NewTab));
		assert_eq!(binding(&Key::Char('>'), CS), run(Command::MoveTabRight));
		assert_eq!(binding(&Key::Char('+'), CS), run(Command::FontUp));
		assert_eq!(binding(&Key::Char('@'), CS), Some(Action::Tab(1)));
		assert_eq!(binding(&Key::Char('0'), CS), Some(Action::Tab(9)));
		assert_eq!(binding(&Key::Enter, CS), run(Command::SplitRight));
		assert_eq!(binding(&Key::Char('p'), CS), Some(Action::Palette));
	}

	#[test]
	fn arrows_scroll_switch_tabs_and_with_option_move_focus() {
		assert_eq!(binding(&Key::Up, CS), run(Command::LineUp));
		assert_eq!(binding(&Key::Left, CS), run(Command::PrevTab));
		assert_eq!(binding(&Key::Left, CSA), Some(Action::Focus(Dir::Left)));
		assert_eq!(binding(&Key::Char('t'), CSA), run(Command::Rename));
		assert_eq!(binding(&Key::Char('q'), CSA), None);
	}

	#[test]
	fn mac_chords_keep_working_beside_the_profile() {
		assert_eq!(binding(&Key::Char('d'), CMD), run(Command::SplitRight));
		assert_eq!(binding(&Key::Char('D'), mods(true, false, false, true)), run(Command::SplitDown));
		assert_eq!(binding(&Key::Char('3'), CMD), Some(Action::Tab(2)));
		assert_eq!(binding(&Key::Char('0'), CMD), run(Command::FontReset));
		assert_eq!(binding(&Key::Left, mods(false, true, false, true)), Some(Action::Resize(Dir::Left)));
		// ⌘V and ⌘C stay with the text input and the grid.
		assert_eq!(binding(&Key::Char('v'), CMD), None);
		assert_eq!(binding(&Key::Char('c'), CMD), None);
	}

	#[test]
	fn plain_keys_the_profile_rebinds_and_those_it_leaves() {
		assert_eq!(binding(&Key::Enter, mods(true, false, false, false)), Some(Action::Send(b"\x1b\r")));
		assert_eq!(binding(&Key::Right, mods(false, true, false, false)), Some(Action::Send(b"\x1bf")));
		assert_eq!(binding(&Key::Enter, mods(false, true, false, false)), run(Command::NewWindow));
		assert_eq!(binding(&Key::Home, NONE), Some(Action::Edge(true)));
		// ⌃L stays a form feed for the program; plain typing is never bound.
		assert_eq!(binding(&Key::Char('l'), mods(false, true, false, false)), None);
		assert_eq!(binding(&Key::Char('a'), NONE), None);
		assert_eq!(binding(&Key::Enter, NONE), None);
	}
}
