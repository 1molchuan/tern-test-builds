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
//! Keys are `+`-joined modifiers (`ctrl`, `alt`/`opt`, `shift`,
//! `cmd`/`super`) and one key ([`Shortcut`]). Action names:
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

use std::{
	cell::RefCell,
	collections::{BTreeMap, HashMap},
	fmt::{self, Write},
	rc::Rc,
	str::FromStr,
};

use stencil_editor::{keys::Chord as CodeChord, markdown::keys::Chord as MarkdownChord};
use stencil_ui::{EditCommand, Shortcut};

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
/// occurrence where text is edited, before splitting).
pub const DEFAULTS: &[(&str, &str)] = &[
	("ctrl+shift+p", "palette"),
	("cmd+k", "palette"),
	("shift+cmd+p", "palette"),
	("ctrl+shift+t", "new_tab"),
	("cmd+t", "new_tab"),
	("ctrl+shift+n", "new_window"),
	("ctrl+enter", "new_window"),
	("ctrl+cmd+k", "switch_session"),
	("ctrl+cmd+h", "switch_host"),
	("ctrl+cmd+n", "add_remote_host"),
	("shift+cmd+t", "new_shell_block"),
	("shift+cmd+a", "new_agent_block"),
	("shift+cmd+b", "new_browser_block"),
	("alt+shift+cmd+b", "new_browser_pip"),
	("cmd+l", "focus_address"),
	("ctrl+shift+enter", "split_right"),
	("cmd+d", "editor.add_next_occurrence"),
	("cmd+d", "markdown.duplicate_block"),
	("cmd+d", "split_right"),
	("ctrl+shift+o", "split_down"),
	("shift+cmd+d", "split_down"),
	("ctrl+shift+w", "close_pane"),
	("cmd+w", "close_pane"),
	("ctrl+shift+q", "close_tab"),
	("alt+cmd+w", "close_tab"),
	("ctrl+shift+r", "zoom"),
	("shift+cmd+enter", "zoom"),
	("ctrl+cmd+=", "equalize"),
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
	("ctrl+cmd+left", "resize_split:left"),
	("ctrl+cmd+right", "resize_split:right"),
	("ctrl+cmd+up", "resize_split:up"),
	("ctrl+cmd+down", "resize_split:down"),
	("alt+shift+cmd+left", "move_pane:left"),
	("alt+shift+cmd+right", "move_pane:right"),
	("alt+shift+cmd+up", "move_pane:up"),
	("alt+shift+cmd+down", "move_pane:down"),
	("ctrl+cmd+p", "pip"),
	("ctrl+alt+shift+p", "pip"),
	("ctrl+alt+cmd+p", "pip_stash_all"),
	("ctrl+shift+right", "next_tab"),
	("shift+cmd+]", "next_tab"),
	("ctrl+shift+left", "previous_tab"),
	("shift+cmd+[", "previous_tab"),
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
	("ctrl+shift+.", "move_tab_right"),
	("ctrl+shift+,", "move_tab_left"),
	("ctrl+alt+shift+t", "rename_tab"),
	("shift+cmd+r", "rename_tab"),
	("ctrl+shift+tab", "show_previous_tab"),
	("ctrl+alt+down", "peek"),
	("ctrl+alt+up", "mission_control"),
	("shift+cmd+s", "toggle_tab_orientation"),
	("ctrl+shift+c", "copy"),
	("ctrl+shift+v", "paste"),
	("ctrl+shift+s", "paste_selection"),
	("cmd+f", "find"),
	("cmd+g", "find_older"),
	("shift+cmd+g", "find_newer"),
	("shift+cmd+g", "editor.find_previous"),
	("shift+cmd+g", "goto_directory"),
	("ctrl+shift+up", "scroll_line_up"),
	("ctrl+shift+down", "scroll_line_down"),
	("ctrl+shift+page_up", "scroll_page_up"),
	("ctrl+shift+page_down", "scroll_page_down"),
	("ctrl+shift+home", "scroll_top"),
	("home", "scroll_top_at_shell"),
	("ctrl+shift+end", "scroll_bottom"),
	("end", "scroll_bottom_at_shell"),
	("ctrl+shift+z", "previous_prompt"),
	("cmd+up", "previous_prompt"),
	("ctrl+shift+x", "next_prompt"),
	("cmd+down", "next_prompt"),
	("ctrl+shift+h", "open_scrollback"),
	("shift+cmd+k", "clear"),
	("cmd+p", "insert_path"),
	("ctrl+shift+=", "increase_font_size"),
	("cmd+=", "increase_font_size"),
	("shift+cmd+=", "increase_font_size"),
	("ctrl+shift+-", "decrease_font_size"),
	("cmd+-", "decrease_font_size"),
	("ctrl+shift+backspace", "reset_font_size"),
	("cmd+0", "reset_font_size"),
	("ctrl+cmd+t", "theme"),
	("ctrl+cmd+s", "sidebar"),
	("ctrl+cmd+l", "next_layout"),
	("ctrl+cmd+e", "files"),
	("shift+cmd+e", "focus_files"),
	("shift+cmd+i", "inbox"),
	("cmd+,", "preferences"),
	("ctrl+shift+f2", "open_config"),
	("ctrl+shift+f5", "reload_config"),
	("cmd+q", "quit"),
	("cmd+o", "open_file"),
	("alt+cmd+n", "new_note"),
	("cmd+z", "reopen_note"),
	("cmd+s", "save"),
	("alt+shift+cmd+s", "save_as"),
	("cmd+e", "toggle_source"),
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
	/// The defaults with `keybinds` over them, and a message for each entry
	/// (or action name) that does not parse and was left out.
	pub fn new(keybinds: &BTreeMap<String, Binding>) -> (Self, Vec<String>) {
		let mut map = Self::default();
		let parse = |keys: &str| keys.parse::<Shortcut>().expect("default shortcuts parse");
		for &(keys, name) in DEFAULTS {
			map.push(parse(keys), name.parse().expect("default actions parse"));
		}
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
			let shortcut = match keys.parse::<Shortcut>() {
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

thread_local! {
	/// The keymap in effect on this (the UI) thread.
	static CURRENT: RefCell<Rc<Keymap>> = RefCell::new(Rc::new(Keymap::new(&BTreeMap::new()).0));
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

#[cfg(test)]
mod tests {
	use stencil_ui::{Key, Modifiers};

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
		let (map, errors) = Keymap::new(&BTreeMap::new());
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

	/// The first default action of `key` with modifiers from flags ⇧ ⌃ ⌥ ⌘.
	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	fn first(key: Key, shift: bool, ctrl: bool, alt: bool, meta: bool) -> Option<Action> {
		let (map, _) = Keymap::new(&BTreeMap::new());
		let mods = Modifiers { shift, ctrl, alt, meta, right_alt: false };
		map.get(&Shortcut::new(&key, mods)).first().cloned()
	}

	#[expect(clippy::unnecessary_wraps, reason = "compared with `first`'s result as is")]
	fn run(c: Command) -> Option<Action> {
		Some(Action::Run(c))
	}

	#[test]
	fn shifted_chords_match_either_shifted_form() {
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
		assert_eq!(first(Key::Char('s'), false, true, false, true), run(Command::Sidebar));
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
	fn shared_keys_list_their_actions_in_priority_order() {
		let (map, _) = Keymap::new(&BTreeMap::new());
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
		let (map, errors) = Keymap::new(&user(&[
			("ctrl+a", one("edit.select_all")),
			("cmd+d", one("split_right")),
			("ctrl+shift+t", one("unbind")),
			("cmd+t", Binding::Many(Vec::new())),
		]));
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
		let (map, errors) = Keymap::new(&user(&[
			("hyper+a", one("new_tab")),
			("ctrl+b", Binding::Many(vec!["nope".to_owned(), "new_tab".to_owned()])),
		]));
		assert_eq!(errors, [
			"`ctrl+b`: unknown action `nope`",
			"`hyper+a`: unknown modifier `hyper`"
		]);
		assert_eq!(map.get(&keys("ctrl+b")), [Action::Run(Command::NewTab)]);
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
