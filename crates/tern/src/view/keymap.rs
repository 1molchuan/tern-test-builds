//! The keymap: which keys run which [`Action`], from the defaults
//! ([`DEFAULTS`], then the editor's own tables) and the `keybinds` of
//! `settings.json` ([`crate::settings::Settings::keybinds`]).
//!
//! A binding maps one [`Shortcut`] to actions in priority order; a press
//! runs the first that applies where focus is (`keys::resolve`), else it
//! goes on to the focused view, the text system or the program. Actions
//! know where they apply, so one key can mean different things by focus:
//! `cmd+f` finds in the scrollback, but in a code view it opens the
//! editor's find bar. A `keybinds` entry replaces every default binding of
//! its keys, and its first chord becomes the one menus and tooltips show:
//!
//! ```json
//! "keybinds": {
//!   "ctrl+a": "edit.select_all",
//!   "ctrl+shift+enter": "unbind",
//!   "cmd+d": ["editor.add_next_occurrence", "split_right"]
//! }
//! ```
//!
//! On Windows and Linux the keymap is read on the PC keyboard. The defaults
//! there their ⌘ layer moves onto Ctrl+Shift and their ⌃ onto Ctrl, so
//! plain Ctrl chords stay the program's: `cmd+d` splits on Ctrl+Shift+D
//! while Ctrl+D is EOF, `cmd+f` finds on Ctrl+Shift+F. Where two defaults
//! land on one chord the first listed that applies runs (Ctrl+Shift+T opens
//! a tab), so what would land behind another default takes a PC chord of
//! its own, after Windows Terminal, VS Code or kitty where they have one:
//! Ctrl+, opens the preferences, Alt+Shift+arrows move a divider, F3 and
//! Shift+F3 step through find matches. The editor's own chords keep ⌘ as Ctrl
//! (Ctrl+F finds in a code view). In `keybinds` there `ctrl` is the Ctrl
//! key and `cmd`/`super` the Windows or Super key, as menu accelerators
//! name them: the example's `cmd+d` is Win+D.
//!
//! Keys are `+`-joined modifiers (`ctrl`, `alt`/`opt`, `shift`,
//! `cmd`/`super`) and one key ([`Shortcut`]): a character as the layout
//! types it (`ctrl+shift+2`, `cmd+plus`), a named key, `f1`–`f20`, or a
//! physical key (`cmd+digit_1`, `ctrl+key_a`, `alt+bracket_left`). A press
//! tries its physical key, the character it typed, then the
//! character its key types alone, so `ctrl+shift+2` is ⌃⇧2 whether ⇧2
//! types `@` (US) or `'` (Turkish). Action names:
//!
//! - every palette command by its [`Command::id`] (`new_tab`, `split_right`,
//!   `layout:rail`, `move_pane:left`, …);
//! - `palette`; `goto_tab:N` (1-based); `focus_pane:DIR` and `resize_split:DIR`
//!   (`left`, `right`, `up`, `down`); `find_older`, `find_newer` (while the
//!   find bar is open); `scroll_top_at_shell`, `scroll_bottom_at_shell` (in a
//!   terminal, outside full-screen programs); `text:BYTES` writes bytes to the
//!   terminal's program (`\x1b`, `\e`, `\r`, `\n`, `\t`, `\\` escapes);
//! - `edit.select_all`, `edit.copy`, `edit.cut`, `edit.paste`, `edit.undo`,
//!   `edit.redo`: the text editing command for the focused editor or text field
//!   (never a terminal, whose program keeps the key);
//! - `editor.ID`: a code and hex view chord ([`CodeChord::id`]:
//!   `editor.toggle_comment`, …); `markdown.ID`: a rendered Markdown chord
//!   ([`MarkdownChord::id`]: `markdown.bold`, …);
//! - `unbind` (or `[]`): nothing, so the keys reach the view or program.
//!
//! The Keyboard preferences page writes these entries through [`bind`],
//! [`unbind`] and [`reset`], each keeping only what differs from the
//! defaults.

use std::{
	cell::RefCell,
	collections::{BTreeMap, HashMap},
	fmt::{self, Write},
	rc::Rc,
	str::FromStr,
};

use stencil_editor::{keys::Chord as CodeChord, markdown::keys::Chord as MarkdownChord};
use stencil_termview::Keyboard;
use stencil_ui::{EditCommand, Key, Modifiers, Shortcut, ShortcutError};

use super::commands::Command;
use crate::{layout::Dir, settings::Binding};

/// What a key runs.
#[derive(Clone, Debug, PartialEq, Eq)]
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
	/// Step to the older (`true`) or newer find match.
	FindStep(bool),
	/// Scroll to the top (`true`) or bottom, outside full-screen programs.
	Edge(bool),
	/// Write these bytes to the focused program.
	Send(Rc<[u8]>),
	/// Apply a text editing command to the focused editor or field.
	Edit(EditCommand),
	/// A code or hex view chord (the view runs it).
	Code(CodeChord),
	/// A rendered Markdown chord (the view runs it).
	Markdown(MarkdownChord),
}

/// Why an action name does not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownAction(pub String);

impl fmt::Display for UnknownAction {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "unknown action `{}`", self.0)
	}
}

/// The text editing commands `edit.*` names.
const EDITS: [(&str, EditCommand); 6] = [
	("select_all", EditCommand::SelectAll),
	("copy", EditCommand::Copy),
	("cut", EditCommand::Cut),
	("paste", EditCommand::Paste),
	("undo", EditCommand::Undo),
	("redo", EditCommand::Redo),
];

/// Direction names.
const DIRS: [(&str, Dir); 4] =
	[("left", Dir::Left), ("right", Dir::Right), ("up", Dir::Up), ("down", Dir::Down)];

/// The name of `dir`.
fn dir_name(dir: Dir) -> &'static str {
	DIRS
		.iter()
		.find(|&&(_, d)| d == dir)
		.map_or("", |&(name, _)| name)
}

impl FromStr for Action {
	type Err = UnknownAction;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		let unknown = || UnknownAction(s.to_owned());
		let dir = |name: &str| {
			DIRS
				.iter()
				.find(|&&(n, _)| n == name)
				.map(|&(_, d)| d)
				.ok_or_else(unknown)
		};
		if let Some(bytes) = s.strip_prefix("text:") {
			return unescape(bytes)
				.map(|b| Self::Send(b.into()))
				.ok_or_else(unknown);
		}
		if let Some((head, arg)) = s.split_once(':') {
			match head {
				"goto_tab" => {
					let n: usize = arg.parse().map_err(|_| unknown())?;
					return n.checked_sub(1).map(Self::Tab).ok_or_else(unknown);
				},
				"focus_pane" => return dir(arg).map(Self::Focus),
				"resize_split" => return dir(arg).map(Self::Resize),
				_ => {},
			}
		}
		if let Some(id) = s.strip_prefix("edit.") {
			return EDITS
				.iter()
				.find(|&&(name, _)| name == id)
				.map(|&(_, c)| Self::Edit(c))
				.ok_or_else(unknown);
		}
		if let Some(id) = s.strip_prefix("editor.") {
			return CodeChord::from_id(id).map(Self::Code).ok_or_else(unknown);
		}
		if let Some(id) = s.strip_prefix("markdown.") {
			return MarkdownChord::from_id(id)
				.map(Self::Markdown)
				.ok_or_else(unknown);
		}
		Ok(match s {
			"palette" => Self::Palette,
			"find_older" => Self::FindStep(true),
			"find_newer" => Self::FindStep(false),
			"scroll_top_at_shell" => Self::Edge(true),
			"scroll_bottom_at_shell" => Self::Edge(false),
			_ => return Command::from_id(s).map(Self::Run).ok_or_else(unknown),
		})
	}
}

impl fmt::Display for Action {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Run(command) => f.write_str(command.id()),
			Self::Palette => f.write_str("palette"),
			Self::Tab(n) => write!(f, "goto_tab:{}", n + 1),
			Self::Focus(d) => write!(f, "focus_pane:{}", dir_name(*d)),
			Self::Resize(d) => write!(f, "resize_split:{}", dir_name(*d)),
			Self::FindStep(true) => f.write_str("find_older"),
			Self::FindStep(false) => f.write_str("find_newer"),
			Self::Edge(true) => f.write_str("scroll_top_at_shell"),
			Self::Edge(false) => f.write_str("scroll_bottom_at_shell"),
			Self::Send(bytes) => write!(f, "text:{}", escape(bytes)),
			Self::Edit(command) => {
				let name = EDITS
					.iter()
					.find(|&&(_, c)| c == *command)
					.map_or("?", |&(n, _)| n);
				write!(f, "edit.{name}")
			},
			Self::Code(chord) => write!(f, "editor.{}", chord.id()),
			Self::Markdown(chord) => write!(f, "markdown.{}", chord.id()),
		}
	}
}

/// The bytes a `text:` action spells, or `None` for a bad escape.
fn unescape(text: &str) -> Option<Vec<u8>> {
	let mut out = Vec::with_capacity(text.len());
	let mut bytes = text.bytes();
	while let Some(b) = bytes.next() {
		if b != b'\\' {
			out.push(b);
			continue;
		}
		out.push(match bytes.next()? {
			b'e' => 0x1b,
			b'r' => b'\r',
			b'n' => b'\n',
			b't' => b'\t',
			b'\\' => b'\\',
			b'x' => {
				let hex = [bytes.next()?, bytes.next()?];
				u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
			},
			_ => return None,
		});
	}
	Some(out)
}

/// `bytes` spelled for a `text:` action ([`unescape`] reads it back).
fn escape(bytes: &[u8]) -> String {
	let mut out = String::new();
	for &b in bytes {
		match b {
			b'\r' => out.push_str("\\r"),
			b'\n' => out.push_str("\\n"),
			b'\t' => out.push_str("\\t"),
			b'\\' => out.push_str("\\\\"),
			0x20..=0x7e => out.push(char::from(b)),
			_ => {
				let _ = write!(out, "\\x{b:02x}");
			},
		}
	}
	out
}

/// Tern's default bindings, in priority order per shortcut and, per
/// action, the chord menus show first. The editor's tables
/// ([`stencil_editor::keys::DEFAULTS`],
/// [`stencil_editor::markdown::keys::DEFAULTS`]) follow, after Tern's
/// actions on shared keys unless listed here (`cmd+d` adds the next
/// occurrence where text is edited, before splitting). Written for Apple
/// keyboards; on PCs the ⌘ layer shares Ctrl+Shift with kitty's chords
/// (`default_keys`). Where a ⌘ or ⌃ chord would land there behind another
/// default, it is `apple:` only and a `pc:` row gives the action its PC
/// chord, after Windows Terminal, VS Code or kitty where they have one
/// (`pc:ctrl+,` opens the preferences, Alt+Shift+arrows move a divider).
pub const DEFAULTS: &[(&str, &str)] = &[
	("ctrl+shift+p", "palette"),
	("apple:cmd+k", "palette"),
	("shift+cmd+p", "palette"),
	("ctrl+shift+t", "new_tab"),
	("cmd+t", "new_tab"),
	("ctrl+shift+n", "new_window"),
	("apple:ctrl+enter", "new_window"),
	("apple:ctrl+cmd+k", "switch_session"),
	("pc:ctrl+shift+space", "switch_session"),
	("ctrl+shift+h", "open_scrollback"),
	("apple:ctrl+cmd+h", "switch_host"),
	("pc:ctrl+shift+j", "switch_host"),
	("apple:ctrl+cmd+n", "add_remote_host"),
	("pc:ctrl+shift+y", "add_remote_host"),
	("apple:shift+cmd+t", "new_shell_block"),
	("pc:ctrl+shift+`", "new_shell_block"),
	("shift+cmd+a", "new_agent_block"),
	("shift+cmd+b", "new_browser_block"),
	("alt+shift+cmd+b", "new_browser_pip"),
	("pc:ctrl+f2", "editor.select_all_occurrences"),
	("cmd+l", "focus_address"),
	("ctrl+shift+enter", "split_right"),
	("cmd+d", "editor.add_next_occurrence"),
	("cmd+d", "markdown.duplicate_block"),
	("cmd+d", "split_right"),
	("ctrl+shift+o", "split_down"),
	("apple:shift+cmd+d", "split_down"),
	("ctrl+shift+w", "close_pane"),
	("cmd+w", "close_pane"),
	("ctrl+shift+q", "close_tab"),
	("alt+cmd+w", "close_tab"),
	("ctrl+shift+r", "zoom"),
	("apple:shift+cmd+enter", "zoom"),
	("apple:ctrl+cmd+=", "equalize"),
	("pc:alt+shift+=", "equalize"),
	("ctrl+shift+]", "next_pane"),
	("cmd+]", "next_pane"),
	("ctrl+shift+[", "previous_pane"),
	("cmd+[", "previous_pane"),
	("ctrl+alt+shift+left", "focus_pane:left"),
	("alt+cmd+left", "focus_pane:left"),
	("ctrl+alt+shift+right", "focus_pane:right"),
	("alt+cmd+right", "focus_pane:right"),
	("ctrl+alt+shift+up", "focus_pane:up"),
	("alt+cmd+up", "focus_pane:up"),
	("ctrl+alt+shift+down", "focus_pane:down"),
	("alt+cmd+down", "focus_pane:down"),
	("ctrl+shift+right", "next_tab"),
	("ctrl+shift+left", "previous_tab"),
	("ctrl+shift+up", "scroll_line_up"),
	("ctrl+shift+down", "scroll_line_down"),
	("apple:ctrl+cmd+left", "resize_split:left"),
	("apple:ctrl+cmd+right", "resize_split:right"),
	("apple:ctrl+cmd+up", "resize_split:up"),
	("apple:ctrl+cmd+down", "resize_split:down"),
	// Code views keep the editor's line duplication on ⌥⇧↑↓.
	("pc:alt+shift+up", "editor.duplicate_lines_up"),
	("pc:alt+shift+down", "editor.duplicate_lines_down"),
	("pc:alt+shift+left", "resize_split:left"),
	("pc:alt+shift+right", "resize_split:right"),
	("pc:alt+shift+up", "resize_split:up"),
	("pc:alt+shift+down", "resize_split:down"),
	("apple:alt+shift+cmd+left", "move_pane:left"),
	("apple:alt+shift+cmd+right", "move_pane:right"),
	("apple:alt+shift+cmd+up", "move_pane:up"),
	("apple:alt+shift+cmd+down", "move_pane:down"),
	// Focus's keys on the ones Fn turns the arrows into.
	("pc:ctrl+alt+shift+home", "move_pane:left"),
	("pc:ctrl+alt+shift+end", "move_pane:right"),
	("pc:ctrl+alt+shift+page_up", "move_pane:up"),
	("pc:ctrl+alt+shift+page_down", "move_pane:down"),
	("apple:ctrl+cmd+p", "pip"),
	("ctrl+alt+shift+p", "pip"),
	("apple:ctrl+alt+cmd+p", "pip_stash_all"),
	("pc:ctrl+shift+;", "pip_stash_all"),
	("apple:shift+cmd+]", "next_tab"),
	("apple:shift+cmd+[", "previous_tab"),
	("ctrl+shift+1", "goto_tab:1"),
	("cmd+1", "goto_tab:1"),
	("alt+1", "goto_tab:1"),
	("ctrl+shift+2", "goto_tab:2"),
	("cmd+2", "goto_tab:2"),
	("alt+2", "goto_tab:2"),
	("ctrl+shift+3", "goto_tab:3"),
	("cmd+3", "goto_tab:3"),
	("alt+3", "goto_tab:3"),
	("ctrl+shift+4", "goto_tab:4"),
	("cmd+4", "goto_tab:4"),
	("alt+4", "goto_tab:4"),
	("ctrl+shift+5", "goto_tab:5"),
	("cmd+5", "goto_tab:5"),
	("alt+5", "goto_tab:5"),
	("ctrl+shift+6", "goto_tab:6"),
	("cmd+6", "goto_tab:6"),
	("alt+6", "goto_tab:6"),
	("ctrl+shift+7", "goto_tab:7"),
	("cmd+7", "goto_tab:7"),
	("alt+7", "goto_tab:7"),
	("ctrl+shift+8", "goto_tab:8"),
	("cmd+8", "goto_tab:8"),
	("alt+8", "goto_tab:8"),
	("ctrl+shift+9", "goto_tab:9"),
	("cmd+9", "goto_tab:9"),
	("alt+9", "goto_tab:9"),
	("ctrl+shift+0", "goto_tab:10"),
	// By physical key too: where the digit row types
	// `&é"'…` alone (AZERTY), ⌘ and ⌥ still pick tabs by position. ⌃⇧N
	// needs none: Shift types the digit there.
	("cmd+digit_1", "goto_tab:1"),
	("cmd+digit_2", "goto_tab:2"),
	("cmd+digit_3", "goto_tab:3"),
	("cmd+digit_4", "goto_tab:4"),
	("cmd+digit_5", "goto_tab:5"),
	("cmd+digit_6", "goto_tab:6"),
	("cmd+digit_7", "goto_tab:7"),
	("cmd+digit_8", "goto_tab:8"),
	("cmd+digit_9", "goto_tab:9"),
	("alt+digit_1", "goto_tab:1"),
	("alt+digit_2", "goto_tab:2"),
	("alt+digit_3", "goto_tab:3"),
	("alt+digit_4", "goto_tab:4"),
	("alt+digit_5", "goto_tab:5"),
	("alt+digit_6", "goto_tab:6"),
	("alt+digit_7", "goto_tab:7"),
	("alt+digit_8", "goto_tab:8"),
	("alt+digit_9", "goto_tab:9"),
	("ctrl+shift+.", "move_tab_right"),
	("ctrl+shift+,", "move_tab_left"),
	("ctrl+alt+shift+t", "rename_tab"),
	("apple:shift+cmd+r", "rename_tab"),
	("ctrl+shift+tab", "show_previous_tab"),
	("ctrl+alt+down", "peek"),
	("ctrl+alt+up", "mission_control"),
	("ctrl+shift+c", "copy"),
	("ctrl+shift+v", "paste"),
	("ctrl+shift+s", "paste_selection"),
	("cmd+f", "find"),
	("pc:f3", "find_older"),
	("pc:f3", "editor.find_next"),
	("pc:shift+f3", "find_newer"),
	("pc:shift+f3", "editor.find_previous"),
	("cmd+g", "find_older"),
	("apple:shift+cmd+g", "find_newer"),
	("shift+cmd+g", "editor.find_previous"),
	("shift+cmd+g", "goto_directory"),
	("ctrl+shift+page_up", "scroll_page_up"),
	("ctrl+shift+page_down", "scroll_page_down"),
	("ctrl+shift+home", "scroll_top"),
	("home", "scroll_top_at_shell"),
	("ctrl+shift+end", "scroll_bottom"),
	("end", "scroll_bottom_at_shell"),
	("ctrl+shift+z", "previous_prompt"),
	("apple:cmd+up", "previous_prompt"),
	("ctrl+shift+x", "next_prompt"),
	("apple:cmd+down", "next_prompt"),
	("shift+cmd+k", "clear"),
	("apple:cmd+p", "insert_path"),
	("pc:ctrl+shift+/", "insert_path"),
	// ⌃⇧ font keys by position: where ⇧0 types `=` (Turkish Q), ⌃⇧0 stays
	// tab 10.
	("ctrl+shift+equal", "increase_font_size"),
	("cmd+=", "increase_font_size"),
	("shift+cmd+=", "increase_font_size"),
	("ctrl+shift+minus", "decrease_font_size"),
	("cmd+-", "decrease_font_size"),
	("ctrl+shift+backspace", "reset_font_size"),
	("apple:cmd+0", "reset_font_size"),
	("apple:ctrl+cmd+t", "theme"),
	("pc:ctrl+shift+m", "theme"),
	("ctrl+cmd+l", "next_layout"),
	("ctrl+cmd+e", "files"),
	("apple:shift+cmd+e", "focus_files"),
	("pc:ctrl+digit_0", "focus_files"),
	("shift+cmd+i", "inbox"),
	("apple:cmd+,", "preferences"),
	("pc:ctrl+,", "preferences"),
	("ctrl+shift+f2", "open_config"),
	("ctrl+shift+f5", "reload_config"),
	("apple:cmd+q", "quit"),
	("pc:alt+f4", "quit"),
	("apple:cmd+o", "open_file"),
	("pc:ctrl+f12", "open_file"),
	("alt+cmd+n", "new_note"),
	("cmd+z", "reopen_note"),
	("cmd+s", "save"),
	("apple:shift+cmd+s", "toggle_tab_orientation"),
	("pc:ctrl+shift+\\", "toggle_tab_orientation"),
	("alt+shift+cmd+s", "save_as"),
	("apple:cmd+e", "toggle_source"),
	("pc:ctrl+shift+v", "toggle_source"),
	("ctrl+g", "go_to_line"),
	("alt+z", "toggle_wrap"),
	("alt+f5", "next_change"),
	("alt+shift+f5", "previous_change"),
	("shift+enter", "text:\\x1b\\r"),
	("ctrl+left", "text:\\x1bb"),
	("ctrl+right", "text:\\x1bf"),
];

/// Every binding: shortcuts with their actions in priority order.
#[derive(Debug, Default)]
pub struct Keymap {
	/// Bound shortcuts in display order: the user's first, then the
	/// defaults'.
	binds: Vec<(Shortcut, Vec<Action>)>,
	/// Index into `binds` by shortcut.
	index: HashMap<Shortcut, usize>,
}

impl Keymap {
	/// The defaults alone.
	pub fn defaults() -> Self {
		Self::new(&BTreeMap::new()).0
	}

	/// The defaults with `keybinds` over them, and a message for each entry
	/// (or action name) that does not parse and was left out.
	pub fn new(keybinds: &BTreeMap<String, Binding>) -> (Self, Vec<String>) {
		Self::on(Keyboard::HOST, keybinds)
	}

	/// [`Keymap::new`] for the modifiers `keyboard` reports.
	fn on(keyboard: Keyboard, keybinds: &BTreeMap<String, Binding>) -> (Self, Vec<String>) {
		let mut map = Self::default();
		for &(keys, name) in DEFAULTS {
			if let Some(shortcut) = default_keys(keyboard, keys) {
				map.push(shortcut, name.parse().expect("default actions parse"));
			}
		}
		let parse = |keys: &str| keys.parse::<Shortcut>().expect("default shortcuts parse");
		let editor = stencil_editor::keys::DEFAULTS
			.iter()
			.map(|&(k, c)| (k, Action::Code(c)));
		let markdown = stencil_editor::markdown::keys::DEFAULTS
			.iter()
			.map(|&(k, c)| (k, Action::Markdown(c)));
		for (keys, action) in editor.chain(markdown) {
			map.push(parse(keys), action);
		}
		let mut errors = Vec::new();
		let mut user = Vec::new();
		for (keys, binding) in keybinds {
			let shortcut = match keybind_keys(keyboard, keys) {
				Ok(shortcut) => shortcut,
				Err(err) => {
					errors.push(format!("`{keys}`: {err}"));
					continue;
				},
			};
			let actions = binding
				.actions()
				.iter()
				.filter(|name| name.as_str() != "unbind")
				.filter_map(|name| {
					name
						.parse::<Action>()
						.map_err(|err| errors.push(format!("`{keys}`: {err}")))
						.ok()
				})
				.collect();
			user.push((shortcut, actions));
		}
		map.binds.retain(|(s, _)| !user.iter().any(|(u, _)| u == s));
		user.append(&mut map.binds);
		map.binds = user;
		map.index = map
			.binds
			.iter()
			.enumerate()
			.map(|(i, (s, _))| (s.clone(), i))
			.collect();
		(map, errors)
	}

	/// Appends `action` to `shortcut`'s bindings (unless there already).
	fn push(&mut self, shortcut: Shortcut, action: Action) {
		let Self { binds, index } = self;
		let i = *index.entry(shortcut.clone()).or_insert_with(|| {
			binds.push((shortcut, Vec::new()));
			binds.len() - 1
		});
		let actions = &mut binds[i].1;
		if !actions.contains(&action) {
			actions.push(action);
		}
	}

	/// `shortcut`'s actions in priority order (empty when unbound).
	pub fn get(&self, shortcut: &Shortcut) -> &[Action] {
		self.index.get(shortcut).map_or(&[], |&i| &self.binds[i].1)
	}

	/// Every bound shortcut with its actions, in display order.
	pub fn binds(&self) -> &[(Shortcut, Vec<Action>)] {
		&self.binds
	}

	/// The shortcuts bound to `action`, the one to show first first.
	pub fn keys<'a>(&'a self, action: &'a Action) -> impl Iterator<Item = &'a Shortcut> + 'a {
		self
			.binds
			.iter()
			.filter(move |(_, a)| a.contains(action))
			.map(|(s, _)| s)
	}
}

/// A [`DEFAULTS`] row's chord on `keyboard`; `None` where the row is the
/// other keyboard's. `pc:` rows bind on PCs alone and name the physical
/// keys as `keybinds` does there ([`keybind_keys`]: `ctrl` is the Ctrl
/// key); `apple:` rows bind on Apple keyboards alone. The rest bind on
/// both: on PCs, whose hosts report Ctrl as `meta`, their ⌘ layer moves
/// onto Ctrl+Shift (keeping its ⌥) and ⌃ onto Ctrl, so plain Ctrl chords
/// stay the program's and the Windows key has no defaults.
fn default_keys(keyboard: Keyboard, keys: &str) -> Option<Shortcut> {
	const PARSE: &str = "default shortcuts parse";
	let pc = keyboard.is_pc();
	if let Some(keys) = keys.strip_prefix("pc:") {
		return pc.then(|| keybind_keys(keyboard, keys).expect(PARSE));
	}
	let apple = keys.strip_prefix("apple:");
	if pc && apple.is_some() {
		return None;
	}
	let shortcut = apple.unwrap_or(keys).parse::<Shortcut>().expect(PARSE);
	if !pc {
		return Some(shortcut);
	}
	let Modifiers { shift, ctrl, alt, meta, right_alt } = shortcut.mods;
	let mods = Modifiers { shift: shift || meta, ctrl: false, alt, meta: ctrl || meta, right_alt };
	Some(Shortcut { mods, ..shortcut })
}

/// The chord a `keybinds` entry's keys name on `keyboard`. On PCs `ctrl` is
/// the Ctrl key and `cmd`/`super`/`meta` the Windows or Super key, as menu
/// accelerators name them; their hosts report the two the other way round.
fn keybind_keys(keyboard: Keyboard, keys: &str) -> Result<Shortcut, ShortcutError> {
	let shortcut = keys.parse::<Shortcut>()?;
	Ok(Shortcut { mods: keyboard.physical(shortcut.mods), ..shortcut })
}

/// `shortcut` as `keybinds` spells it on `keyboard` ([`keybind_keys`] reads
/// it back).
fn keybind_name(keyboard: Keyboard, shortcut: &Shortcut) -> String {
	let mods = keyboard.physical(shortcut.mods);
	Shortcut { key: shortcut.key.clone(), mods }.to_string()
}

/// How `shortcut` reads on this host's keyboard, as keycaps: macOS's glyphs
/// on Apple keyboards (`⌃`, `⇧`, `T`), the key names on PCs (`Ctrl`,
/// `Shift`, `T`).
pub fn caps(shortcut: &Shortcut) -> Vec<&'static str> {
	caps_on(Keyboard::HOST, shortcut)
}

/// `shortcut` as keycaps on `keyboard`: macOS's glyphs in its order on
/// Apple keyboards ([`Shortcut::caps`]: `⌃`, `⇧`, `T`); on PCs the modifiers
/// by name in Windows' order, Ctrl for `meta` and Win (Linux: Super) for
/// `ctrl`, and named keys by name (`Ctrl`, `Shift`, `Enter`).
fn caps_on(keyboard: Keyboard, shortcut: &Shortcut) -> Vec<&'static str> {
	let mut caps = shortcut.caps();
	if !keyboard.is_pc() {
		return caps;
	}
	let key = caps.pop().unwrap_or("?");
	let m = shortcut.mods;
	let win = if keyboard == Keyboard::Linux {
		"Super"
	} else {
		"Win"
	};
	let mut out: Vec<&'static str> =
		[(m.meta, "Ctrl"), (m.ctrl, win), (m.alt, "Alt"), (m.shift, "Shift")]
			.into_iter()
			.filter_map(|(held, name)| held.then_some(name))
			.collect();
	out.push(pc_key(&shortcut.key).unwrap_or(key));
	out
}

/// What PC keyboards call named key `key`; `None` where its keycap reads
/// the same (characters, arrows, Space, function keys).
const fn pc_key(key: &Key) -> Option<&'static str> {
	Some(match key {
		Key::Enter => "Enter",
		Key::Escape => "Esc",
		Key::Tab => "Tab",
		Key::Backspace => "Backspace",
		Key::Delete => "Delete",
		Key::Home => "Home",
		Key::End => "End",
		Key::PageUp => "PgUp",
		Key::PageDown => "PgDn",
		_ => return None,
	})
}

/// The keycaps of the chord shown for `action` (the keymap's first), empty
/// when no key runs it.
pub fn shown_caps(action: &Action) -> Vec<&'static str> {
	let keymap = current();
	keymap.keys(action).next().map(caps).unwrap_or_default()
}

/// Keycaps ([`caps`]) as one label: run together on Apple keyboards
/// (`⌃⇧T`), `+`-joined on PCs (`Ctrl+Shift+T`).
pub fn label(caps: &[&str]) -> String {
	if Keyboard::HOST.is_pc() {
		caps.join("+")
	} else {
		caps.concat()
	}
}

/// [`shown_caps`] as one [`label`]; empty when no key runs `action`.
pub fn shown_label(action: &Action) -> String {
	label(&shown_caps(action))
}

thread_local! {
	/// The keymap in effect on this (the UI) thread.
	static CURRENT: RefCell<Rc<Keymap>> = RefCell::new(Rc::new(Keymap::defaults()));
}

/// The keymap in effect.
pub fn current() -> Rc<Keymap> {
	CURRENT.with(|k| Rc::clone(&k.borrow()))
}

/// Puts the defaults with `keybinds` over them in effect; returns the
/// entries that do not parse ([`Keymap::new`]).
pub fn apply(keybinds: &BTreeMap<String, Binding>) -> Vec<String> {
	let (keymap, errors) = Keymap::new(keybinds);
	CURRENT.with(|k| *k.borrow_mut() = Rc::new(keymap));
	errors
}

/// Binds `shortcut` to `action` alone in `keybinds`, as recording it on the
/// preferences page does; returns what else its keys ran, now unbound
/// from them.
pub fn bind(
	keybinds: &mut BTreeMap<String, Binding>,
	shortcut: &Shortcut,
	action: &Action,
) -> Vec<Action> {
	let before = Keymap::new(keybinds).0.get(shortcut).to_vec();
	rebind(keybinds, shortcut, vec![action.clone()]);
	before.into_iter().filter(|a| a != action).collect()
}

/// Takes `action` off `shortcut` in `keybinds`; its keys keep running
/// whatever else they did.
pub fn unbind(keybinds: &mut BTreeMap<String, Binding>, shortcut: &Shortcut, action: &Action) {
	let mut actions = Keymap::new(keybinds).0.get(shortcut).to_vec();
	actions.retain(|a| a != action);
	rebind(keybinds, shortcut, actions);
}

/// Gives `action` its default shortcuts back in `keybinds` and takes it
/// off every other: a default shortcut of it bound to something else
/// since runs its defaults again.
pub fn reset(keybinds: &mut BTreeMap<String, Binding>, action: &Action) {
	let defaults = Keymap::defaults();
	let current = Keymap::new(keybinds).0;
	let mut touched: Vec<&Shortcut> = Vec::new();
	for (shortcut, _) in current.binds().iter().chain(defaults.binds()) {
		let differs =
			current.get(shortcut).contains(action) != defaults.get(shortcut).contains(action);
		if differs && !touched.contains(&shortcut) {
			touched.push(shortcut);
		}
	}
	for shortcut in touched {
		let mut actions = defaults.get(shortcut).to_vec();
		if !actions.contains(action) {
			actions = current.get(shortcut).to_vec();
			actions.retain(|a| a != action);
		}
		rebind(keybinds, shortcut, actions);
	}
}

/// Makes `shortcut` run `actions` in priority order (none: nothing, so its
/// keys reach the view or program) in `keybinds`: its entry, however
/// spelled, is replaced, or dropped where the defaults run just that.
fn rebind(keybinds: &mut BTreeMap<String, Binding>, shortcut: &Shortcut, actions: Vec<Action>) {
	keybinds.retain(|keys, _| keybind_keys(Keyboard::HOST, keys).ok().as_ref() != Some(shortcut));
	if Keymap::defaults().get(shortcut) == actions.as_slice() {
		return;
	}
	let mut names: Vec<String> = actions.iter().map(ToString::to_string).collect();
	let binding = match names.len() {
		1 => Binding::One(names.remove(0)),
		_ => Binding::Many(names),
	};
	keybinds.insert(keybind_name(Keyboard::HOST, shortcut), binding);
}

#[cfg(test)]
mod tests {
	use stencil_ui::{KeyPress, Physical};

	use super::*;

	fn keys(s: &str) -> Shortcut {
		s.parse().expect(s)
	}

	fn user(entries: &[(&str, Binding)]) -> BTreeMap<String, Binding> {
		entries
			.iter()
			.map(|(k, b)| ((*k).to_owned(), b.clone()))
			.collect()
	}

	fn one(name: &str) -> Binding {
		Binding::One(name.to_owned())
	}

	#[test]
	fn every_default_names_an_action_and_every_action_prints_its_name() {
		let (map, errors) = Keymap::on(Keyboard::Apple, &BTreeMap::new());
		assert!(errors.is_empty());
		for (_, actions) in map.binds() {
			for action in actions {
				assert_eq!(action.to_string().parse::<Action>().as_ref(), Ok(action));
			}
		}
		for command in Command::ALL {
			assert_eq!(Command::from_id(command.id()), Some(command), "{}", command.id());
		}
	}

	/// The first default action of `press` on an Apple keyboard, through
	/// its chords in order.
	fn first_of(press: &KeyPress) -> Option<Action> {
		let (map, _) = Keymap::on(Keyboard::Apple, &BTreeMap::new());
		Shortcut::pressed(press).find_map(|chord| map.get(&chord).first().cloned())
	}

	/// A US keyboard's press of `key` (a character as typed, Shift applied)
	/// with `mods`.
	fn us_press(key: Key, mods: Modifiers) -> KeyPress {
		let physical = match key {
			Key::Char(c) => {
				let (code, unshifted) = stencil_platform::us_physical(stencil_platform::Key::Char(c));
				Physical { code, unshifted }
			},
			_ => Physical::default(),
		};
		KeyPress { key, mods, physical }
	}

	/// [`first_of`] a US keyboard's press of `key` with modifiers from flags
	/// ⇧ ⌃ ⌥ ⌘.
	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	fn first(key: Key, shift: bool, ctrl: bool, alt: bool, meta: bool) -> Option<Action> {
		first_of(&us_press(key, Modifiers { shift, ctrl, alt, meta, right_alt: false }))
	}

	/// The first Tern action (the editor's chords apply only in their views)
	/// `map` runs for a US PC keyboard's press of `key` with physical ⇧,
	/// Ctrl, Alt and Win held, which PC hosts report with Ctrl as `meta` and
	/// Win as `ctrl`.
	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	fn pc(map: &Keymap, key: Key, shift: bool, ctrl: bool, alt: bool, win: bool) -> Option<Action> {
		let press = us_press(key, Modifiers { shift, ctrl: win, alt, meta: ctrl, right_alt: false });
		Shortcut::pressed(&press).find_map(|chord| {
			let actions = map.get(&chord);
			actions
				.iter()
				.find(|a| !matches!(a, Action::Code(_) | Action::Markdown(_)))
				.cloned()
		})
	}

	#[expect(clippy::unnecessary_wraps, reason = "compared with `first`'s result as is")]
	fn run(c: Command) -> Option<Action> {
		Some(Action::Run(c))
	}

	#[test]
	fn other_layouts_reach_the_keys_by_their_own_character_or_position() {
		let press = |key, mods, code, unshifted| KeyPress {
			key: Key::Char(key),
			mods,
			physical: Physical { code: Some(code), unshifted: Some(unshifted) },
		};
		let cs = Modifiers { ctrl: true, shift: true, ..Modifiers::default() };
		// Turkish Q: ⌃⇧3 types `^` (US ⇧6), ⌃⇧4 `+` (US ⇧=), ⌃⇧0 `=`; the
		// font keys are where US `=` and `-` are.
		assert_eq!(first_of(&press('^', cs, 0x14, '3')), Some(Action::Tab(2)));
		assert_eq!(first_of(&press('+', cs, 0x15, '4')), Some(Action::Tab(3)));
		assert_eq!(first_of(&press('=', cs, 0x1d, '0')), Some(Action::Tab(9)));
		assert_eq!(first_of(&press('_', cs, 0x18, '-')), Some(Action::Run(Command::FontUp)));
		assert_eq!(first_of(&press('?', cs, 0x1b, '*')), Some(Action::Run(Command::FontDown)));
		// AZERTY: the digit row types `&` alone; ⌘ on it is still tab 1.
		let cmd = Modifiers { meta: true, ..Modifiers::default() };
		assert_eq!(first_of(&press('&', cmd, 0x12, '&')), Some(Action::Tab(0)));
	}

	#[test]
	fn shifted_chords_match_the_keys_own_character() {
		let cs = |key| first(key, true, true, false, false);
		assert_eq!(cs(Key::Char('t')), run(Command::NewTab));
		assert_eq!(cs(Key::Char('T')), run(Command::NewTab));
		assert_eq!(cs(Key::Char('>')), run(Command::MoveTabRight));
		assert_eq!(cs(Key::Char('+')), run(Command::FontUp));
		assert_eq!(cs(Key::Char('@')), Some(Action::Tab(1)));
		assert_eq!(cs(Key::Char('0')), Some(Action::Tab(9)));
		assert_eq!(cs(Key::Enter), run(Command::SplitRight));
		assert_eq!(cs(Key::Char('p')), Some(Action::Palette));
		assert_eq!(cs(Key::Up), run(Command::LineUp));
		assert_eq!(cs(Key::Left), run(Command::PrevTab));
		assert_eq!(first(Key::Left, true, true, true, false), Some(Action::Focus(Dir::Left)));
		assert_eq!(first(Key::Char('t'), true, true, true, false), run(Command::Rename));
		assert_eq!(first(Key::Char('q'), true, true, true, false), None);
	}

	#[test]
	fn mac_chords_work_beside_the_profile_without_shadowing_their_neighbours() {
		let cmd = |key| first(key, false, false, false, true);
		let shift_cmd = |key| first(key, true, false, false, true);
		assert_eq!(cmd(Key::Char('3')), Some(Action::Tab(2)));
		assert_eq!(cmd(Key::Char('0')), run(Command::FontReset));
		assert_eq!(shift_cmd(Key::Char('D')), run(Command::SplitDown));
		assert_eq!(shift_cmd(Key::Char('S')), run(Command::ToggleTabOrientation));
		assert_eq!(first(Key::Char('l'), false, true, false, true), run(Command::NextLayout));
		assert_eq!(shift_cmd(Key::Char('G')), Some(Action::FindStep(false)));
		assert_eq!(cmd(Key::Char('g')), Some(Action::FindStep(true)));
		assert_eq!(cmd(Key::Char('p')), run(Command::InsertPath));
		assert_eq!(shift_cmd(Key::Char('P')), Some(Action::Palette));
		assert_eq!(first(Key::Left, false, true, false, true), Some(Action::Resize(Dir::Left)));
		assert_eq!(first(Key::Left, true, false, true, true), run(Command::MovePane(Dir::Left)));
		assert_eq!(first(Key::Left, false, false, true, true), Some(Action::Focus(Dir::Left)));
		// ⌘V and ⌘C stay with the text input and the grid.
		assert_eq!(cmd(Key::Char('v')), None);
		assert_eq!(cmd(Key::Char('c')), None);
	}

	#[test]
	fn plain_keys_the_profile_rebinds_and_those_it_leaves_to_programs() {
		let alt = |key| first(key, false, false, true, false);
		assert_eq!(alt(Key::Char('1')), Some(Action::Tab(0)));
		assert_eq!(alt(Key::Char('0')), None);
		// ⌥ stays Meta for programs on other keys.
		assert_eq!(alt(Key::Char('b')), None);
		assert_eq!(
			first(Key::Enter, true, false, false, false),
			Some(Action::Send(b"\x1b\r".as_slice().into()))
		);
		assert_eq!(
			first(Key::Right, false, true, false, false),
			Some(Action::Send(b"\x1bf".as_slice().into()))
		);
		assert_eq!(first(Key::Enter, false, true, false, false), run(Command::NewWindow));
		assert_eq!(first(Key::Home, false, false, false, false), Some(Action::Edge(true)));
		assert_eq!(first(Key::Down, false, true, true, false), run(Command::Peek));
		// ⌃↑ alone stays with the program (and macOS's own Mission Control),
		// ⌃L a form feed; plain typing is never bound.
		assert_eq!(first(Key::Up, false, true, false, false), None);
		assert_eq!(first(Key::Char('l'), false, true, false, false), None);
		assert_eq!(first(Key::Char('a'), false, false, false, false), None);
		assert_eq!(first(Key::Enter, false, false, false, false), None);
	}

	#[test]
	fn pc_ctrl_chords_reach_programs_and_ctrl_shift_runs_tern() {
		let (map, errors) = Keymap::on(Keyboard::Windows, &BTreeMap::new());
		assert!(errors.is_empty(), "{errors:?}");
		let ctrl = |key| pc(&map, key, false, true, false, false);
		let ctrl_shift = |key| pc(&map, key, true, true, false, false);
		for c in ['c', 'd', 'w', 'k', 'l', 't', 'f', 'z'] {
			assert_eq!(ctrl(Key::Char(c)), None, "Ctrl+{c}");
		}
		assert_eq!(ctrl_shift(Key::Char('T')), run(Command::NewTab));
		assert_eq!(ctrl_shift(Key::Char('W')), run(Command::ClosePane));
		assert_eq!(ctrl_shift(Key::Char('C')), run(Command::Copy));
		assert_eq!(ctrl_shift(Key::Char('V')), run(Command::Paste));
		assert_eq!(ctrl_shift(Key::Char('F')), run(Command::Find));
		assert_eq!(ctrl_shift(Key::Char('P')), Some(Action::Palette));
		assert_eq!(ctrl_shift(Key::Char('H')), run(Command::OpenScrollback));
		// ⌘'s chords land there too, behind kitty's.
		assert_eq!(ctrl_shift(Key::Char('D')), run(Command::SplitRight));
		assert_eq!(ctrl_shift(Key::Char('!')), Some(Action::Tab(0)));
		assert_eq!(ctrl_shift(Key::Left), run(Command::PrevTab));
		assert_eq!(ctrl_shift(Key::Up), run(Command::LineUp));
		// ⌃ chords are Ctrl's; the Windows key has no defaults.
		assert_eq!(ctrl(Key::Right), Some(Action::Send(b"\x1bf".as_slice().into())));
		assert_eq!(pc(&map, Key::Char('t'), false, false, false, true), None);
		assert_eq!(pc(&map, Key::Left, false, false, true, true), None);
	}

	#[test]
	fn pc_keybinds_name_the_physical_keys() {
		let (map, errors) = Keymap::on(
			Keyboard::Windows,
			&user(&[("ctrl+d", one("split_right")), ("super+t", one("new_tab"))]),
		);
		assert!(errors.is_empty(), "{errors:?}");
		assert_eq!(pc(&map, Key::Char('d'), false, true, false, false), run(Command::SplitRight));
		assert_eq!(pc(&map, Key::Char('t'), false, false, false, true), run(Command::NewTab));
		// Recorded keys are written back the same way.
		let split = Action::Run(Command::SplitRight);
		let keys = map.keys(&split).next().expect("bound");
		assert_eq!(keybind_name(Keyboard::Windows, keys), "ctrl+d");
	}

	#[test]
	fn pc_chords_show_as_pc_keys() {
		let (map, _) = Keymap::on(Keyboard::Windows, &BTreeMap::new());
		let shown = |action: Action| {
			let first = map.keys(&action).next().cloned();
			first.map(|s| caps_on(Keyboard::Windows, &s))
		};
		assert_eq!(shown(Action::Run(Command::NewTab)), Some(vec!["Ctrl", "Shift", "T"]));
		assert_eq!(shown(Action::Run(Command::SplitRight)), Some(vec!["Ctrl", "Shift", "Enter"]));
		assert_eq!(shown(Action::Focus(Dir::Left)), Some(vec!["Ctrl", "Alt", "Shift", "←"]));
		// The Super key (reported as `ctrl`) by Linux's name.
		assert_eq!(caps_on(Keyboard::Linux, &keys("ctrl+k")), ["Super", "K"]);
		assert_eq!(caps_on(Keyboard::Apple, &keys("ctrl+shift+t")), ["⌃", "⇧", "T"]);
	}

	#[test]
	fn shared_keys_list_their_actions_in_priority_order() {
		let (map, _) = Keymap::on(Keyboard::Apple, &BTreeMap::new());
		assert_eq!(map.get(&keys("cmd+d")), [
			Action::Code(CodeChord::AddNext),
			Action::Markdown(MarkdownChord::Duplicate),
			Action::Run(Command::SplitRight),
		]);
		// Tern's scrollback find first; in files it does not apply and the
		// editor's find bar opens.
		assert_eq!(map.get(&keys("cmd+f")), [
			Action::Run(Command::Find),
			Action::Code(CodeChord::Find(false))
		]);
		assert_eq!(map.get(&keys("ctrl+a")), []);
	}

	#[test]
	fn a_user_binding_replaces_every_default_of_its_keys_and_shows_first() {
		let (map, errors) = Keymap::on(
			Keyboard::Apple,
			&user(&[
				("ctrl+a", one("edit.select_all")),
				("cmd+d", one("split_right")),
				("ctrl+shift+t", one("unbind")),
				("cmd+t", Binding::Many(Vec::new())),
			]),
		);
		assert!(errors.is_empty(), "{errors:?}");
		assert_eq!(map.get(&keys("ctrl+a")), [Action::Edit(EditCommand::SelectAll)]);
		assert_eq!(map.get(&keys("cmd+d")), [Action::Run(Command::SplitRight)]);
		assert_eq!(map.get(&keys("ctrl+shift+t")), []);
		assert_eq!(map.get(&keys("cmd+t")), []);
		let split = Action::Run(Command::SplitRight);
		assert_eq!(map.keys(&split).next(), Some(&keys("cmd+d")), "the user's chord shows first");
		assert!(map.keys(&split).any(|k| *k == keys("ctrl+shift+enter")), "other defaults stay");
		assert_eq!(map.keys(&Action::Run(Command::NewTab)).count(), 0);
	}

	#[test]
	fn bad_entries_are_reported_and_the_rest_still_bind() {
		let (map, errors) = Keymap::on(
			Keyboard::Apple,
			&user(&[
				("hyper+a", one("new_tab")),
				("ctrl+b", Binding::Many(vec!["nope".to_owned(), "new_tab".to_owned()])),
			]),
		);
		assert_eq!(errors, [
			"`ctrl+b`: unknown action `nope`",
			"`hyper+a`: unknown modifier `hyper`"
		]);
		assert_eq!(map.get(&keys("ctrl+b")), [Action::Run(Command::NewTab)]);
	}

	#[test]
	fn edits_write_only_what_differs_from_the_defaults_and_reset_undoes_them() {
		let split = Action::Run(Command::SplitRight);
		let new_tab = Action::Run(Command::NewTab);
		let mut binds = BTreeMap::new();
		// Off a shared key: the editor's chords keep it.
		unbind(&mut binds, &keys("cmd+d"), &split);
		assert_eq!(
			binds.get("cmd+d"),
			Some(&Binding::Many(vec![
				"editor.add_next_occurrence".to_owned(),
				"markdown.duplicate_block".to_owned()
			]))
		);
		// Recording takes the keys over and says from what.
		assert_eq!(
			bind(&mut binds, &keys("ctrl+shift+enter"), &new_tab),
			std::slice::from_ref(&split)
		);
		assert_eq!(binds.get("ctrl+shift+enter"), Some(&one("new_tab")));
		let map = Keymap::new(&binds).0;
		assert_eq!(map.keys(&split).count(), 0);
		// Put back by hand, a default key's entry goes: spelling does not matter.
		binds.insert("Shift+Cmd+T".to_owned(), one("new_tab"));
		unbind(&mut binds, &keys("shift+cmd+t"), &new_tab);
		bind(&mut binds, &keys("shift+cmd+t"), &Action::Run(Command::NewShellBlock));
		assert!(!binds.contains_key("Shift+Cmd+T"));
		assert!(!binds.contains_key("shift+cmd+t"));
		reset(&mut binds, &split);
		reset(&mut binds, &new_tab);
		assert!(binds.is_empty(), "{binds:?}");
	}

	/// Where focus is, as far as which defaults apply goes.
	#[derive(Clone, Copy, PartialEq, Eq)]
	enum Place {
		Terminal,
		Code,
		Markdown,
		Browser,
	}

	/// Where `action` applies, coarsely as `keys::applies` has it, and
	/// whether only for a moment there (a find step while the find bar is
	/// open, reopening a note while its Undo toast is up), so that it never
	/// keeps a later action on its keys from running.
	fn applies(action: &Action) -> (&'static [Place], bool) {
		const ALL: &[Place] = &[Place::Terminal, Place::Code, Place::Markdown, Place::Browser];
		const TEXT: &[Place] = &[Place::Code, Place::Markdown];
		let places: &[Place] = match action {
			Action::Code(_) | Action::Run(Command::ToggleWrap) => &[Place::Code],
			Action::Markdown(_) | Action::Run(Command::ToggleSource) => &[Place::Markdown],
			Action::FindStep(_) => return (&[Place::Terminal], true),
			Action::Run(Command::ReopenNote) => return (ALL, true),
			Action::Run(Command::FocusAddress) => &[Place::Code, Place::Markdown, Place::Browser],
			Action::Run(Command::InsertPath) => &[Place::Terminal, Place::Code, Place::Markdown],
			Action::Run(
				Command::Save
				| Command::SaveAs
				| Command::Revert
				| Command::GoToLine
				| Command::NextChange
				| Command::PrevChange,
			) => TEXT,
			Action::Send(_)
			| Action::Edge(_)
			| Action::Run(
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
			) => &[Place::Terminal],
			_ => ALL,
		};
		(places, false)
	}

	/// Whether keys bound to `actions` run `action` somewhere: where it
	/// applies and no action before it does for good.
	fn runs(actions: &[Action], action: &Action) -> bool {
		let Some(i) = actions.iter().position(|a| a == action) else {
			return false;
		};
		applies(action).0.iter().any(|place| {
			actions[..i].iter().all(|a| {
				let (places, moment) = applies(a);
				moment || !places.contains(place)
			})
		})
	}

	#[test]
	fn every_action_a_mac_key_runs_shows_a_pc_chord_that_runs_it() {
		let (apple, _) = Keymap::on(Keyboard::Apple, &BTreeMap::new());
		let (map, errors) = Keymap::on(Keyboard::Windows, &BTreeMap::new());
		assert!(errors.is_empty(), "{errors:?}");
		let on_mac = |action: &Action| apple.binds().iter().any(|(_, a)| runs(a, action));
		for (_, actions) in apple.binds() {
			for action in actions.iter().filter(|a| on_mac(a)) {
				let shown = map.keys(action).next();
				assert!(
					shown.is_some_and(|keys| runs(map.get(keys), action)),
					"{action} shows {:?} on PCs, which runs something else",
					shown.map(|keys| label(&caps_on(Keyboard::Windows, keys)))
				);
			}
		}
	}

	#[test]
	fn pc_chords_of_their_own_follow_windows_terminal_vs_code_and_kitty() {
		let (map, _) = Keymap::on(Keyboard::Windows, &BTreeMap::new());
		let get = |keys: &str| {
			map.get(&keybind_keys(Keyboard::Windows, keys).expect(keys))
				.to_vec()
		};
		let ctrl = |key| pc(&map, key, false, true, false, false);
		let ctrl_shift = |key| pc(&map, key, true, true, false, false);
		let f = |name: &str| keys(name).key;
		assert_eq!(ctrl(Key::Char(',')), run(Command::Preferences));
		assert_eq!(ctrl_shift(Key::Char('K')), run(Command::Clear));
		assert_eq!(pc(&map, f("f4"), false, false, true, false), run(Command::Quit));
		assert_eq!(pc(&map, Key::Left, true, false, true, false), Some(Action::Resize(Dir::Left)));
		assert_eq!(pc(&map, Key::Char('+'), true, false, true, false), run(Command::Equalize));
		assert_eq!(ctrl(Key::Char('0')), run(Command::FocusFiles));
		assert_eq!(ctrl_shift(Key::Char('~')), run(Command::NewShellBlock));
		assert_eq!(ctrl(f("f12")), run(Command::OpenFile));
		assert_eq!(ctrl_shift(Key::Space), run(Command::SwitchSession));
		assert_eq!(ctrl_shift(Key::Char('J')), run(Command::SwitchHost));
		assert_eq!(ctrl_shift(Key::Char('Y')), run(Command::AddRemoteHost));
		assert_eq!(ctrl_shift(Key::Char('M')), run(Command::Theme));
		assert_eq!(ctrl_shift(Key::Char(':')), run(Command::PipStashAll));
		assert_eq!(ctrl_shift(Key::Char('?')), run(Command::InsertPath));
		assert_eq!(ctrl_shift(Key::Char('|')), run(Command::ToggleTabOrientation));
		assert_eq!(pc(&map, Key::Home, true, true, true, false), run(Command::MovePane(Dir::Left)));
		// F3 and Shift+F3 step through matches, the find bar's or the editor's.
		assert_eq!(get("f3"), [Action::FindStep(true), Action::Code(CodeChord::FindStep(false))]);
		assert_eq!(get("shift+f3"), [
			Action::FindStep(false),
			Action::Code(CodeChord::FindStep(true))
		]);
		// VS Code's Markdown preview key shows the source; terminals paste.
		assert_eq!(get("ctrl+shift+v"), [
			Action::Run(Command::Paste),
			Action::Run(Command::ToggleSource)
		]);
		// Code views keep VS Code's line duplication and occurrence keys.
		assert_eq!(get("alt+shift+up"), [
			Action::Code(CodeChord::DuplicateLines(false)),
			Action::Resize(Dir::Up)
		]);
		assert_eq!(get("ctrl+f2"), [Action::Code(CodeChord::SelectAllMatches)]);
		// Ctrl+Enter leaves an inline block in a code view, else is the
		// program's.
		assert_eq!(get("ctrl+enter"), [Action::Code(CodeChord::Leave)]);
		assert_eq!(ctrl(Key::Enter), None);
	}

	#[test]
	fn text_actions_round_trip_their_escapes() {
		let action: Action = "text:\\e[A\\x00\\\\".parse().expect("parses");
		assert_eq!(action, Action::Send(b"\x1b[A\x00\\".as_slice().into()));
		assert_eq!(action.to_string(), "text:\\x1b[A\\x00\\\\");
		assert!("text:\\q".parse::<Action>().is_err());
		assert!("text:\\x1".parse::<Action>().is_err());
		assert_eq!("goto_tab:10".parse(), Ok(Action::Tab(9)));
		assert!("goto_tab:0".parse::<Action>().is_err());
	}
}
