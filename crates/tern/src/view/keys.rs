//! Global shortcuts and outside-press dismissal.
//!
//! [`binding`] is the one shortcut table: the baked profile's
//! at once. A focused grid hands every bound key to the app
//! ([`kept`], through `TermHost::grid_keeps`); everything else goes to the
//! program. Chords apply wherever focus is; the plain keys (Home, End, ⇧↵,
//! ⌃←/→) only while a grid has focus, and Home/End only outside
//! full-screen programs so editors keep them. ⌥ chords (⌥1…9) apply
//! outside text fields, which keep typing what Option makes.
//!
//! While ⌥ alone is held, the tab lists show each of the current session's
//! first nine tabs' numbers, the digits ⌥1…9 pick them with
//! ([`numbers`]); releasing ⌥, another modifier joining or the window
//! losing focus hides them.
//!
//! | keys | action |
//! |---|---|
//! | ⌃⇧P, ⌘K, ⇧⌘P | palette |
//! | ⌃⇧T, ⌘T | new tab (in the focused pane's directory) |
//! | ⇧⌘T / ⇧⌘A | new shell block / agent block (a split of the focused pane) |
//! | ⇧⌘B | new browser block (a split of the focused pane, its address field focused); ⌥⌘-click on a link opens it in one |
//! | ⌘L | a browser block's address field (↵ loads an address or searches, Esc restores) |
//! | ⌃⌘K | switch session (the palette's Sessions scope) |
//! | ⌃⌘H / ⌃⌘N | switch host (the palette's Hosts scope) / add a remote host |
//! | ⌃⇧N, ⌃↵ | new window |
//! | ⌃⇧↵, ⌘D / ⌃⇧O, ⇧⌘D | split right / split down |
//! | ⌃⇧W, ⌘W / ⌃⇧Q, ⌥⌘W | close pane / close tab |
//! | ⌃⇧R, ⇧⌘↵ | zoom the focused pane, or restore it |
//! | ⌃⇧] ⌃⇧[, ⌘] ⌘[ | next / previous pane |
//! | ⌃⌥⇧←↑→↓, ⌥⌘←↑→↓ | focus the pane in that direction |
//! | ⌃⌘←↑→↓ / ⌃⌘= | move the nearest divider / even out splits |
//! | ⌃⇧→ ⌃⇧←, ⇧⌘] ⇧⌘[ | next / previous tab |
//! | ⌃⇧1…9, ⌘1…9, ⌥1…9 / ⌃⇧0 | the current session's tab by number / tab 10 |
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
//! | ⌃⌘E / ⇧⌘E | show/hide Files, focus unchanged / toggle Files with focus (hidden: show and focus; shown: focus; focused: hide, focus back to the focused block) |
//! | With focus in Files: ↑↓ ⇧↑↓ ⌥↑↓ ⌘↑ ←→ ⌥←→ ⌘←→ Home End ⇞⇟ | move, extend, siblings, parent, fold, fold deep, collapse/expand all, first/last, page |
//! | … ⏎ ⌘↓ / ⌘⏎ / ⌥⌘⏎ / Space | open / open beside / open in a new tab / preview (focus stays) |
//! | … ⌥⏎ / ⇧⏎ / ⌘T | insert the paths into the focused block / `cd` it there / new tab there |
//! | … F2 / ⌘N / ⇧⌘N / ⌘⌫ / ⌘Z ⇧⌘Z | rename / new file / new folder / move to Trash / undo, redo the last file operation |
//! | … ⌘C ⌘X ⌘V / ⌥⌘C ⌥⇧⌘C / ⌥⌘R | copy, cut, paste files / copy absolute, relative paths / reveal in Finder |
//! | … ⌘A / ⌘F or / / ⇧⌘. / ⌘W / Esc / letters | select all / filter / hidden files / hide Files / one layer back / type-ahead |
//! | ⌃⌘L | next layout (classic, edge, strip, rail, float, tiles) |
//! | ⌃⌘T | change theme (the picker previews live; ↵ keeps, Esc restores) |
//! | ⇧↵ | sends `ESC CR` |
//! | ⌃← / ⌃→ | word left / right (`ESC b` / `ESC f`) |
//! | ↵ | restart an exited pane's shell |
//! | ⇧⌘I | needs-attention inbox (↑↓ select, ↵ go to the pane, ⌫ dismiss, ⌘⌫ clear all, Esc close) |
//! | ⌃⌥↓ / ⌃⌥↑ | tab peek / Mission Control, or back (open: ←→↑↓ select, ↵ open, Esc close) |
//! | ⇧⌘S | horizontal ↔ vertical tabs |
//! | ⌃⇧⇥ | show the previous tab (the last one shown; again: back) |
//! | ⇧⌘G | go to directory (a new tab there; ⌘↵ a split), or the newer find match while the find bar is open |
//! | ⌘P | insert a path at the cursor |
//! | ⌃⌘P, ⌃⌥⇧P | picture in picture: pop the focused split pane out over the block taking its place; on a focused picture in picture, return it to its split |
//! | ⌃⌥⌘P | hide every picture in picture of the tab against its edge, or show them |
//! | ⌥⇧⌘B | new browser picture in picture over the focused block |
//! | ⇧⌥⌘←↑→↓ / ⌃⌘←↑→↓ / ⇧⌘↵ on a focused picture in picture | move it to the next corner (at the side: stash it) / grow or shrink it 32px / expand it to its frame, or back |
//! | ⌥ held over a picture in picture | see-through and click-through while held |
//! | ⇧⌥⌘←↑→↓ | move the focused pane past its neighbour that way (or to that edge of the tab); the palette's Move pane to tab… moves it into another tab. With the mouse: drag a pane's header (classic) or its grip (other layouts) |
//! | ⌘, | settings (the preferences page; on macOS the menu bar's Settings… item takes it first). Open: ⌘F searches, Esc clears the search or closes, ⌘W closes |
//! | ⌘O | open a file (the palette's Files scope: fuzzy over the focused pane's directory) |
//! | ⌥⌘N | new note: an empty Markdown block beside the focused one, rendered, kept with the session (no file to name; closing it offers Undo) |
//! | ⌘Z | while a closed note's Undo toast is up: bring the note back (else ⌘Z is the focused view's own) |
//!
//! **File blocks.** While a file block has focus, its view owns the editing
//! keys (the table in `stencil_editor::keys`): copy/paste/cut, find and its
//! steps, ⌃⇧↑↓ (add a caret above/below in text; scroll a row in images and
//! hex), page and document scrolling, ⌘↑↓ (document start/end), ⌘D (add the
//! next occurrence in text; split right stays on ⌃⇧↵ and the header),
//! ⌘+/−/0 in images (zoom; in text the shared font size, as in terminals).
//! Tern's chords that apply there:
//!
//! | keys | action |
//! |---|---|
//! | ⌘S / ⌥⇧⌘S | save / save as |
//! | ⌘E | Markdown: rendered ↔ source; code: use the selection for find (the view's) |
//! | ⌃G | go to line (the location field with `:`) |
//! | ⌥Z | wrap lines on or off (per kind, saved) |
//! | ⌥F5 / ⇧⌥F5 | next / previous git change (Rendered Markdown; code views take them themselves) |
//! | ⌘L | the location field (a path, or `:line[:col]`) |
//! | ⌘P | insert a path at the caret |
//! | ⌘W | close the block (asks first with unsaved changes) |
//! | Esc | close the open menu, rename field, preferences, find bar or glass HUD |
//! | ⌘Q | quit |

use stencil_ui::{Event, EventKind, Key, Modifiers, NodeId, Tag};

use super::{Tern, commands, commands::Command, find, menus, palette, prefs, tabbar};
use crate::layout::Dir;

/// The macOS key codes of F2 and F5 (`kVK_F2`, `kVK_F5`).
const F2: u16 = 0x78;
/// See [`F2`].
const F5: u16 = 0x60;
/// The macOS key code of the left Option key (`kVK_Option`), which every
/// host reports its left Alt key as.
const OPTION: u16 = 0x3a;
/// The macOS key codes of the modifier keys: `kVK_RightCommand` …
/// `kVK_Function`.
const FIRST_MODIFIER: u16 = 0x36;
/// See [`FIRST_MODIFIER`].
const LAST_MODIFIER: u16 = 0x3f;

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
	/// Activate the current session's tab `n` (0-based).
	Tab(usize),
	/// Focus the pane in a direction.
	Focus(Dir),
	/// Move the nearest divider.
	Resize(Dir),
	/// Older (`true`) or newer find match.
	FindStep(bool),
	/// The newer find match while the find bar is open, else this command
	/// (⇧⌘G: Go to directory).
	FindNewerOr(Command),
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

/// The tab `key` picks by digit (`1`…`9`: tabs 0…8). Hosts report a key
/// Option modified by its unmodified character (`charactersIgnoringModifiers`,
/// the web by its physical `code`), so ⌥1 arrives as `1`, not `¡`.
fn tab_digit(key: &Key) -> Option<usize> {
	DIGITS[..9]
		.iter()
		.position(|&(d, _)| matches!(key, Key::Char(c) if *c == d))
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
	// ⌥1…⌥9 with the left Option only: the profile's right one types the
	// layout's characters (`macos-option-as-alt = left`).
	if alt
		&& !ctrl
		&& !shift
		&& !m.right_alt
		&& let Some(n) = tab_digit(key)
	{
		return Some(Action::Tab(n));
	}
	match (key, ctrl, shift, alt) {
		(k, true, false, false) if is(k, 'g', 'G') => Some(Run(Command::GoToLine)),
		(Key::Other(F5), false, back, true) if !m.meta => {
			Some(Run(if back { Command::PrevChange } else { Command::NextChange }))
		},
		(k, false, false, true) if is(k, 'z', 'Z') || matches!(k, Key::Char('Ω')) => {
			Some(Run(Command::ToggleWrap))
		},
		(Key::Down, true, false, true) => Some(Run(Command::Peek)),
		(Key::Up, true, false, true) => Some(Run(Command::MissionControl)),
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
		return match key {
			k if is(k, 't', 'T') => Some(Run(Command::Rename)),
			k if is(k, 'p', 'P') => Some(Run(Command::Pip)),
			_ => None,
		};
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
		Key::Tab => Command::ShowPreviousTab,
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
			(true, false, dir) if shift => Some(Run(Command::MovePane(dir))),
			(true, false, dir) => Some(Action::Focus(dir)),
			(false, true, dir) => Some(Action::Resize(dir)),
			(false, false, Dir::Up) => Some(Run(Command::PromptUp)),
			(false, false, Dir::Down) => Some(Run(Command::PromptDown)),
			_ => None,
		};
	}
	if let Some(n) = tab_digit(key) {
		return Some(Action::Tab(n));
	}
	let command = match key {
		Key::Enter if shift => Command::Zoom,
		k if shift && is(k, 'k', 'K') => Command::Clear,
		k if ctrl && alt && is(k, 'p', 'P') => Command::PipStashAll,
		k if ctrl && is(k, 'p', 'P') => Command::Pip,
		k if alt && shift && is(k, 'b', 'B') => Command::NewBrowserPip,
		k if ctrl && is(k, 'k', 'K') => Command::SwitchSession,
		k if ctrl && is(k, 'h', 'H') => Command::SwitchHost,
		k if ctrl && is(k, 'n', 'N') => Command::AddRemoteHost,
		k if alt && !shift && is(k, 'n', 'N') => Command::NewNote,
		k if !shift && !alt && !ctrl && is(k, 'z', 'Z') => Command::ReopenNote,
		k if is(k, 'k', 'K') => return Some(Action::Palette),
		k if shift && is(k, 'p', 'P') => return Some(Action::Palette),
		k if is(k, 'p', 'P') => Command::InsertPath,
		k if alt && shift && is(k, 's', 'S') => Command::SaveAs,
		k if !shift && !alt && !ctrl && is(k, 's', 'S') => Command::Save,
		k if !shift && !alt && !ctrl && is(k, 'o', 'O') => Command::OpenFile,
		k if !shift && !alt && !ctrl && is(k, 'e', 'E') => Command::ToggleSource,
		k if shift && is(k, 'd', 'D') => Command::SplitDown,
		k if is(k, 'd', 'D') => Command::SplitRight,
		k if alt && is(k, 'w', 'W') => Command::CloseTab,
		k if is(k, 'w', 'W') => Command::ClosePane,
		k if ctrl && is(k, '=', '+') => Command::Equalize,
		k if ctrl && is(k, 's', 'S') => Command::Sidebar,
		k if ctrl && is(k, 'e', 'E') => Command::Files,
		k if shift && is(k, 'e', 'E') => Command::FocusFiles,
		k if shift && is(k, 's', 'S') => Command::ToggleTabOrientation,
		k if ctrl && is(k, 'l', 'L') => Command::NextLayout,
		k if ctrl && is(k, 't', 'T') => Command::Theme,
		k if shift && is(k, ']', '}') => Command::NextTab,
		k if shift && is(k, '[', '{') => Command::PrevTab,
		k if is(k, ']', '}') => Command::NextPane,
		k if is(k, '[', '{') => Command::PrevPane,
		k if shift && is(k, 'r', 'R') => Command::Rename,
		k if shift && is(k, 'g', 'G') => return Some(Action::FindNewerOr(Command::GotoDirectory)),
		k if is(k, 'g', 'G') => return Some(Action::FindStep(true)),
		k if is(k, 'f', 'F') => Command::Find,
		k if shift && is(k, 't', 'T') => Command::NewShellBlock,
		k if shift && is(k, 'a', 'A') => Command::NewAgentBlock,
		k if shift && is(k, 'b', 'B') => Command::NewBrowserBlock,
		k if !shift && is(k, 'l', 'L') => Command::FocusAddress,
		k if is(k, 't', 'T') => Command::NewTab,
		k if is(k, '=', '+') => Command::FontUp,
		k if is(k, '-', '_') => Command::FontDown,
		k if is(k, '0', ')') => Command::FontReset,
		k if is(k, 'q', 'Q') => Command::Quit,
		k if is(k, ',', '<') => Command::Preferences,
		k if shift && is(k, 'i', 'I') => Command::Inbox,
		_ => return None,
	};
	Some(Run(command))
}

/// Whether `action` applies now: find steps need the find bar, Home/End
/// stay with full-screen programs.
fn applies(app: &Tern, action: Action) -> bool {
	// A browser block's page takes the chords that act on a terminal's
	// content (copy, find, scrolling, …).
	let browser = super::browser::focused(app);
	let file = super::file::focused(app).and_then(|id| app.session.pane(id)?.file().map(|b| b.mode));
	if let Some(mode) = file
		&& file_owns(mode, action)
	{
		return false;
	}
	match action {
		// Only while a closed note's Undo toast is up; else ⌘Z stays the
		// focused view's (the editor's undo).
		Action::Run(Command::ReopenNote) => super::file::note_undo_pending(app),
		Action::Run(Command::FocusAddress) => browser || file.is_some(),
		Action::Run(
			Command::Save | Command::SaveAs | Command::Revert | Command::GoToLine,
		) => file.is_some_and(stencil_editor::Mode::is_text),
		Action::Run(Command::ToggleSource) => file.is_some_and(|m| matches!(m, stencil_editor::Mode::Rendered | stencil_editor::Mode::Source)),
		Action::Run(Command::ToggleWrap) => file.is_some_and(stencil_editor::Mode::is_code),
		Action::Run(Command::NextChange | Command::PrevChange) => file.is_some(),
		Action::Run(Command::InsertPath) => file.is_none_or(stencil_editor::Mode::is_text) && !browser,
		Action::Run(
			Command::Copy
			| Command::Paste
			| Command::PasteSelection
			| Command::Find
			| Command::LineUp
			| Command::LineDown
			| Command::PageUp
			| Command::PageDown
			| Command::ScrollTop
			| Command::ScrollBottom
			| Command::PromptUp
			| Command::PromptDown
			| Command::OpenScrollback
			| Command::Clear
			| Command::Restart,
		)
		| Action::Send(_) => !browser,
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

/// Whether a focused file view hands `key` to the app
/// (`EditorHost::keeps`): Tern's chords that apply to file blocks.
pub fn kept_in_file(app: &Tern, key: &Key, mods: Modifiers) -> bool {
	let chord = mods.meta || (mods.ctrl && (mods.shift || mods.alt));
	binding(key, mods).is_some_and(|a| {
		(chord || matches!(a, Action::Run(Command::GoToLine | Command::ToggleWrap)))
			&& !matches!(a, Action::Send(_) | Action::Edge(_))
			&& applies(app, a)
	})
}

/// Whether a file view shown in `mode` handles `action`'s keys itself (the
/// file-block rows of the module table).
fn file_owns(mode: stencil_editor::Mode, action: Action) -> bool {
	use stencil_editor::Mode;
	let text = mode.is_text();
	match action {
		Action::Run(
			Command::Copy
			| Command::Paste
			| Command::PasteSelection
			| Command::Find
			| Command::LineUp
			| Command::LineDown
			| Command::PageUp
			| Command::PageDown
			| Command::ScrollTop
			| Command::ScrollBottom
			| Command::PromptUp
			| Command::PromptDown
			| Command::OpenScrollback
			| Command::Clear
			| Command::Restart,
		)
		| Action::FindStep(_)
		| Action::Send(_)
		| Action::Edge(_) => true,
		// ⌘D adds the next occurrence where text is edited.
		Action::Run(Command::SplitRight) => text,
		// Images zoom with the font size keys.
		Action::Run(Command::FontUp | Command::FontDown | Command::FontReset) => mode == Mode::Image,
		_ => false,
	}
}

/// Modifier keycaps in macOS order, with their [`chords`] bit.
const MODS: [(&str, u8); 4] = [("⌃", 1), ("⌥", 2), ("⇧", 4), ("⌘", 8)];

/// Letters, sliced into keycaps.
const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// Digits, sliced into keycaps.
const NUMBERS: &str = "1234567890";

/// Every key a chord may end in, with its keycap.
fn keycaps() -> Vec<(Key, &'static str)> {
	let mut keys: Vec<(Key, &'static str)> = Vec::new();
	for (i, c) in LETTERS.char_indices() {
		keys.push((Key::Char(c.to_ascii_lowercase()), &LETTERS[i..=i]));
	}
	for (i, c) in NUMBERS.char_indices() {
		keys.push((Key::Char(c), &NUMBERS[i..=i]));
	}
	for (c, cap) in [
		('[', "["),
		(']', "]"),
		('=', "="),
		('-', "−"),
		(',', ","),
		('.', "."),
		('/', "/"),
		(';', ";"),
	] {
		keys.push((Key::Char(c), cap));
	}
	keys.extend([
		(Key::Enter, "↵"),
		(Key::Tab, "⇥"),
		(Key::Backspace, "⌫"),
		(Key::Left, "←"),
		(Key::Right, "→"),
		(Key::Up, "↑"),
		(Key::Down, "↓"),
		(Key::Home, "↖"),
		(Key::End, "↘"),
		(Key::PageUp, "⇞"),
		(Key::PageDown, "⇟"),
		(Key::Other(F2), "F2"),
		(Key::Other(F5), "F5"),
	]);
	keys
}

/// Every chord [`binding`] answers, as keycaps (modifiers in macOS order),
/// grouped by action in the order found: the shortcut table the keyboard
/// preferences list, read off the bindings themselves. A chord that only
/// adds modifiers to another chord of the same key and action (bindings
/// that ignore an extra ⌥) is left out.
pub fn chords() -> Vec<(Action, Vec<Vec<&'static str>>)> {
	let mut found: Vec<(Action, Vec<(u8, &'static str)>)> = Vec::new();
	for (key, cap) in keycaps() {
		for bits in 0..16_u8 {
			let on = |bit: u8| bits & bit != 0;
			let m = Modifiers {
				ctrl:      on(1),
				alt:       on(2),
				shift:     on(4),
				meta:      on(8),
				right_alt: false,
			};
			let Some(action) = binding(&key, m) else {
				continue;
			};
			match found.iter_mut().find(|(a, _)| *a == action) {
				Some((_, list)) => list.push((bits, cap)),
				None => found.push((action, vec![(bits, cap)])),
			}
		}
	}
	found
		.into_iter()
		.map(|(action, list)| {
			let minimal = list
				.iter()
				.filter(|&&(bits, cap)| {
					!list
						.iter()
						.any(|&(b, c)| c == cap && b != bits && b & bits == b)
				})
				.map(|&(bits, cap)| {
					let mut chord: Vec<&str> = MODS
						.iter()
						.filter(|&&(_, bit)| bits & bit != 0)
						.map(|&(m, _)| m)
						.collect();
					chord.push(cap);
					chord
				})
				.collect();
			(action, minimal)
		})
		.collect()
}

/// Installs the document-level key and press handlers.
pub fn install(app: &mut Tern) {
	let body = app.ui.body();
	app.ui.on(body, EventKind::KeyDown, keydown);
	app.ui.on(body, EventKind::KeyUp, keyup);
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
	super::inbox::press_outside(app, ev.target);
	super::quicklook::press_outside(app, ev.target);
}

/// The document keydown listener.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	super::termlinks::modifiers(app, ev.mods);
	let shown = tabbar::numbers(app);
	tabbar::show_numbers(app, numbers(shown, &key, ev.mods, true));
	if matches!(key, Key::Other(OPTION)) {
		super::pip::option(app, true);
	}
	if palette::is_open(app) || super::theme_picker::is_open(app) || super::picker::is_open(app) {
		return;
	}
	// The HUD's slider takes its own keys; Esc still dismisses it when a
	// press inside the HUD left the slider unfocused.
	if super::glass::is_open(app) {
		if matches!(key, Key::Escape) {
			super::glass::close(app);
			ev.prevent();
			ev.stop();
		}
		return;
	}
	let m = ev.mods;
	let in_grid = app.ui.has_class(ev.target, "tv-input");
	let chord = m.meta || (m.ctrl && (m.shift || m.alt)) || (m.alt && !is_field(app, ev.target));
	let handled = prefs::key(app, &key, m)
		|| match binding(&key, m) {
			Some(action) if (chord || in_grid) && applies(app, action) => {
				run(app, action);
				true
			},
			_ if m.meta || m.ctrl => false,
			_ => match key {
				Key::Escape => {
					super::panedrag::cancel(app)
						|| menus::close(app)
						|| prefs::escape(app)
						|| close_find(app)
				},
				Key::Enter => !prefs::has_focus(app) && restart_ended(app),
				_ => false,
			},
		};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// The document keyup listener: tracks ⌥ for the tabs' numbers and the
/// link modifier for terminal links.
fn keyup(app: &mut Tern, ev: &mut Event) {
	super::termlinks::modifiers(app, ev.mods);
	if let Some(key) = &ev.key {
		let shown = tabbar::numbers(app);
		tabbar::show_numbers(app, numbers(shown, key, ev.mods, false));
		if matches!(key, Key::Other(OPTION)) || !ev.mods.alt {
			super::pip::option(app, false);
		}
	}
}

/// Whether the tabs' numbers show after a key event (`down`: a press;
/// `shown`: whether they showed before it): from a press of the left ⌥
/// alone until ⌥ goes up or another modifier joins. Hosts report a
/// modifier key's own flag before (Wayland) or after (macOS, the web) its
/// change, so ⌥'s own event decides by `down` and every other key by the
/// flags it carries.
const fn numbers(shown: bool, key: &Key, m: Modifiers, down: bool) -> bool {
	let others = m.ctrl || m.shift || m.meta;
	match key {
		Key::Other(OPTION) => down && !others,
		Key::Other(FIRST_MODIFIER..=LAST_MODIFIER) => false,
		_ => shown && m.alt && !m.right_alt && !others,
	}
}

/// Whether `node` is a text field, where ⌥ chords type what Option makes.
fn is_field(app: &Tern, node: NodeId) -> bool {
	app.ui.contains(node) && matches!(app.ui.node(node).tag(), Some(Tag::Input | Tag::Textarea))
}

/// Runs a shortcut's action.
fn run(app: &mut Tern, action: Action) {
	match action {
		Action::Run(command) => command.run(app),
		Action::Palette => palette::open(app),
		Action::Tab(n) => {
			app.session.select_space_tab(n);
			app.render();
		},
		Action::Focus(dir) => commands::focus_dir(app, dir),
		Action::Resize(dir) => commands::resize(app, dir),
		Action::FindStep(older) => find::step(app, older),
		Action::FindNewerOr(command) => {
			if find::is_open(app) {
				find::step(app, false);
			} else {
				command.run(app);
			}
		},
		Action::Edge(top) => {
			let command = if top {
				Command::ScrollTop
			} else {
				Command::ScrollBottom
			};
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

/// Copies pane `id`'s selection; the grid flashes it and raises its
/// "Copied" chip.
pub fn copy(app: &mut Tern, id: u64) {
	let Tern { ui, session, stage, .. } = app;
	let term = session.pane(id).and_then(|p| p.term.as_ref());
	if let Some(grid) = stage.grid_mut(id) {
		grid.copy(ui, term);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Modifiers from flags: ⇧ ⌃ ⌥ ⌘.
	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	const fn mods(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
		Modifiers { shift, ctrl, alt, meta, right_alt: false }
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
		assert_eq!(
			binding(&Key::Left, mods(false, true, false, true)),
			Some(Action::Resize(Dir::Left))
		);
		// ⌘V and ⌘C stay with the text input and the grid.
		assert_eq!(binding(&Key::Char('v'), CMD), None);
		assert_eq!(binding(&Key::Char('c'), CMD), None);
	}

	#[test]
	fn left_option_digits_pick_tabs_and_leave_other_option_keys_to_programs() {
		let alt = mods(false, false, true, false);
		assert_eq!(binding(&Key::Char('1'), alt), Some(Action::Tab(0)));
		assert_eq!(binding(&Key::Char('9'), alt), Some(Action::Tab(8)));
		assert_eq!(binding(&Key::Char('0'), alt), None);
		// ⌥ stays Meta for programs on other keys.
		assert_eq!(binding(&Key::Char('b'), alt), None);
		assert_eq!(binding(&Key::Char('!'), mods(true, false, true, false)), None);
		// The right Option types the layout's characters (`[` on German ⌥5).
		let right = Modifiers { right_alt: true, ..alt };
		assert_eq!(binding(&Key::Char('5'), right), None);
	}

	#[test]
	fn numbers_show_while_left_option_alone_is_held() {
		let alt = mods(false, false, true, false);
		let option = Key::Other(OPTION);
		// macOS and the web report ⌥'s own flag after the change, Wayland
		// before it.
		assert!(numbers(false, &option, alt, true));
		assert!(numbers(false, &option, NONE, true));
		assert!(!numbers(true, &option, NONE, false));
		assert!(!numbers(true, &option, alt, false));
		// Picking a tab keeps them; typing without ⌥ hides them.
		assert!(numbers(true, &Key::Char('2'), alt, true));
		assert!(numbers(true, &Key::Char('2'), alt, false));
		assert!(!numbers(true, &Key::Char('a'), NONE, true));
		assert!(!numbers(false, &Key::Char('2'), alt, true), "only ⌥ pressed alone shows them");
		// Another modifier joining, before or after ⌥, hides them.
		assert!(!numbers(true, &Key::Other(FIRST_MODIFIER + 2), alt, true), "⇧ down");
		assert!(!numbers(true, &Key::Char('2'), mods(false, false, true, true), true));
		assert!(!numbers(false, &option, mods(true, false, true, false), true));
		// The right Option types characters: no numbers.
		assert!(!numbers(false, &Key::Other(OPTION + 3), alt, true));
	}

	#[test]
	fn tab_and_pane_chords_do_not_shadow_their_neighbours() {
		let shift_cmd = mods(true, false, false, true);
		assert_eq!(binding(&Key::Char('S'), shift_cmd), run(Command::ToggleTabOrientation));
		assert_eq!(binding(&Key::Char('s'), mods(false, true, false, true)), run(Command::Sidebar));
		assert_eq!(
			binding(&Key::Char('G'), shift_cmd),
			Some(Action::FindNewerOr(Command::GotoDirectory))
		);
		assert_eq!(binding(&Key::Char('g'), CMD), Some(Action::FindStep(true)));
		assert_eq!(binding(&Key::Char('p'), CMD), run(Command::InsertPath));
		assert_eq!(binding(&Key::Char('P'), shift_cmd), Some(Action::Palette));
		assert_eq!(binding(&Key::Tab, CS), run(Command::ShowPreviousTab));
		assert_eq!(
			binding(&Key::Left, mods(true, false, true, true)),
			run(Command::MovePane(Dir::Left))
		);
		assert_eq!(
			binding(&Key::Left, mods(false, false, true, true)),
			Some(Action::Focus(Dir::Left))
		);
	}

	#[test]
	fn the_chord_table_reads_every_binding_back() {
		let table = chords();
		let of = |action: Action| {
			table
				.iter()
				.find(|(a, _)| *a == action)
				.map(|(_, c)| c.clone())
		};
		let new_tab = of(run(Command::NewTab).expect("action")).expect("new tab is bound");
		assert!(new_tab.contains(&vec!["⌃", "⇧", "T"]) && new_tab.contains(&vec!["⌘", "T"]));
		assert_eq!(
			of(run(Command::Preferences).expect("action")),
			Some(vec![vec!["⌘", ","]]),
			"⇧⌘, only adds ⇧"
		);
		assert!(of(Action::Tab(8)).is_some_and(|c| c == [
			vec!["⌥", "9"],
			vec!["⌃", "⇧", "9"],
			vec!["⌘", "9"]
		]));
		assert!(
			of(Action::Tab(9)).is_some_and(|c| c == [vec!["⌃", "⇧", "0"]]),
			"⌘0 resets the font instead"
		);
	}

	#[test]
	fn plain_keys_the_profile_rebinds_and_those_it_leaves() {
		assert_eq!(
			binding(&Key::Enter, mods(true, false, false, false)),
			Some(Action::Send(b"\x1b\r"))
		);
		assert_eq!(
			binding(&Key::Right, mods(false, true, false, false)),
			Some(Action::Send(b"\x1bf"))
		);
		assert_eq!(binding(&Key::Enter, mods(false, true, false, false)), run(Command::NewWindow));
		assert_eq!(binding(&Key::Home, NONE), Some(Action::Edge(true)));
		assert_eq!(binding(&Key::Down, mods(false, true, true, false)), run(Command::Peek));
		assert_eq!(binding(&Key::Up, mods(false, true, true, false)), run(Command::MissionControl));
		// ⌃↑ ⌃↓ alone stay with the program (and macOS's own Mission Control).
		assert_eq!(binding(&Key::Up, mods(false, true, false, false)), None);
		// ⌃L stays a form feed for the program; plain typing is never bound.
		assert_eq!(binding(&Key::Char('l'), mods(false, true, false, false)), None);
		assert_eq!(binding(&Key::Char('a'), NONE), None);
		assert_eq!(binding(&Key::Enter, NONE), None);
	}
}
