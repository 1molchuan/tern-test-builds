//! Global shortcuts and outside-press dismissal.
//!
//! Keys resolve through the keymap (`keymap`): Tern's chords (macOS ⌘ ones
//! on Apple keyboards, kitty's Ctrl+Shift ones on PCs) and the editor's
//! chords, all at once, under the preset of `settings.json`'s `keymap` and
//! its `keybinds`. [`resolve`] picks the first of a key's actions that
//! applies where focus is. A key that starts a sequence (tmux's prefix)
//! waits for the next ([`Sequence`]); while one is under way every key but
//! a modifier belongs to it. A focused grid hands every key that resolves
//! to a Tern action or a sequence to the app ([`kept`], through
//! `TermHost::grid_keeps`); everything else goes to the program. A file
//! view does the same ([`kept_in_file`], through `CodeHost::keeps`) and
//! runs the editor chords the key resolves to ([`code_chord`],
//! [`markdown_chord`]). What programs read (`text:` bindings,
//! `scroll_top_at_shell`) applies only while a grid has focus, the latter
//! only outside full-screen programs so editors keep their keys; the grid
//! never sees those keys, so a program speaking the kitty keyboard protocol
//! gets the bound text, not the chord. Text fields keep every key without ⌘
//! or ⌃, so ⌥ chords (⌥1…9) type what Option makes there.
//!
//! A modifier key pressed and released with nothing else within
//! [`TAP_MS`] is a tap, which the keymap names by the modifier alone
//! (`cmd>cmd`: ⌘ twice asks Carly). Taps run what they bind on the last
//! one's release, each pressed within [`TAP_MS`] of the one before
//! ([`Taps`]); any other key or a click ends them, and never waits for them.
//!
//! The tables below are the defaults, as Apple keyboards press them. On
//! Windows and Linux, and on a Mac with `swap_ctrl_cmd` (`keymap`), a ⌘
//! chord is Ctrl+Shift and a ⌃ chord Ctrl (⌘D is Ctrl+Shift+D), beside
//! kitty's Ctrl+Shift chords (Ctrl+Shift+T, Ctrl+Shift+Enter, …), so plain
//! Ctrl chords reach the program; the Windows/Super key has no defaults.
//!
//! While ⌥ alone is held, the tab lists show each of the current session's
//! first nine tabs' numbers, the digits ⌥1…9 pick them with
//! ([`numbers`]); releasing ⌥, another modifier joining, a key other than a
//! digit (⌥⌫, ⌥←) or the window losing focus hides them. An auto-hidden
//! tab column comes out for them only once ⌥ has stayed down a moment
//! (`sidebar`).
//!
//! | keys | action |
//! |---|---|
//! | ⌘K | palette |
//! | ⌘ ⌘ (⌘ tapped twice) | ask Carly; again while she has the keys: close her |
//! | ⇧⌘P | the palette's commands alone (its Commands scope; `>` in the palette lists them too, ⌫ on the empty query goes to Files) |
//! | ⌘T | new tab (in the focused pane's directory; a shell or an agent, per Preferences › General) |
//! | ⇧⌘T / ⇧⌘A | new shell block / agent block (a split of the focused pane) |
//! | ⇧⌘B | new browser block (a split of the focused pane, its address field focused); ⌥⌘-click on a link opens it in one |
//! | ⌘L | a browser block's address field (↵ loads an address or searches, Esc restores) |
//! | With a task-manager block focused: ↑↓ ⇧↑↓ ←→, letters / ⌘F, ⌫ / ⌘⌫, ⌘C | move, extend, fold; filter; quit / force quit (asks first); copy rows (`view::procs`) |
//! | With a SQLite block focused: ⌘S, ⌘Z, ⌥⌘1…4, ⌘E ⌥⌘D ⌘I, ⌘L; ⌘C ⌘V ⌘F go to its area | write, undo, areas, sheets, log (`keymap::sqlite`; `view::sqlite`) |
//! | With a notebook block focused: Jupyter's command- and edit-mode keys (⇧↵ ⌃↵ ⌥↵ run, A B X C V D,D Z Y M R 1–6 J K L O I,I 0,0 …), ⌘S; ⌘C ⌘V ⌘F go to its cells | cells, runs, kernel (`keymap::notebook`; `view::notebook`) |
//! | With a board block focused (outside its fields): ↑↓←→ / K J H L, ⌥ or ⇧ with them, Space X, ↵ F2, N O ⇧N ⇧O, ⌫, ⌘Z ⇧⌘Z, ⌘I I, /, V, ⇧X, Esc | select, move, mark done, edit, new, delete, undo, details, filter, view, hide done (`keymap::board`; `view::board`) |
//! | With a screen block focused (Control on): every key Tern doesn't bind, ⌃ and ⌥ chords and unbound ⌘ ones too; ⌘C / ⌘V; ⌃⌥⎋ (PCs: Ctrl+Alt+Esc) | goes to its host by position (`view::screen`); copy / paste on the host with its chord (⌘ on a Mac, else Ctrl), this clipboard's text going first; view only (the pointer and keys stay here), pressed twice it goes to the host |
//! | ⌃⌘K | switch session (the palette's Sessions scope; F2 / ⇧⌘⌫ rename / close the selected session) |
//! | ⌃⌘H / ⌃⌘N | switch host (the palette's Hosts scope) / add a remote host |
//! | ⌘D / ⇧⌘D | split right / split down |
//! | ⌘W / ⌥⌘W | close pane / close tab |
//! | ⇧⌘↵ | zoom the focused pane, or restore it |
//! | ⌘] ⌘[ | next / previous pane |
//! | ⌥⌘←↑→↓ | focus the pane in that direction |
//! | ⌃⌘←↑→↓ / ⌃⌘= | move the nearest divider / even out splits |
//! | ⇧⌘] ⇧⌘[ | next / previous tab (also three fingers swiping left / right) |
//! | ⌘1…9, ⌥1…9 | the tab by number: the current session's, or any session's while the side tabs number them all |
//! | ⇧⌘R | rename tab |
//! | ⌘C / ⌘V | copy / paste (the grid's and text fields' own keys) |
//! | ⌘⇞ ⌘⇟, ⇧⇞ ⇧⇟; ⇞ ⇟ at a shell prompt and in a chat's composer | scroll a page |
//! | ⌘↖ ⌘↘ | scroll to the top / bottom |
//! | ⌘↑ ⌘↓ | previous / next prompt (in a chat's composer holding text: first the message's start / end) |
//! | ⌘F, ⌘G / ⇧⌘G | find in scrollback, older / newer match |
//! | ⇧⌘K | clear screen and scrollback |
//! | ⌘← ⌘→ / ⌘⌫ | in a block: the line's start / end, delete to its start (`^A` `^E` / `^U`, even to a program speaking the kitty keyboard protocol; `unbind` hands it the ⌘ chord) |
//! | ⌘+ ⌘− ⌘0 | font size up / down / reset |
//! | ⌃⌘E / ⇧⌘E | show/hide Files, focus unchanged / toggle Files with focus (hidden: show and focus; shown: focus; focused: hide, focus back to the focused block) |
//! | With focus in Files: ↑↓ ⇧↑↓ ⌥↑↓ ⌘↑ ←→ ⌥←→ ⌘←→ Home End ⇞⇟ | move, extend, siblings, parent, fold, fold deep, collapse/expand all, first/last, page |
//! | … ⏎ ⌘↓ / ⌘⏎ / ⌥⌘⏎ / Space | open / open beside / open in a new tab / preview (focus stays) |
//! | … ⌥⏎ / ⇧⏎ / ⌘T | insert the paths into the focused block / `cd` it there / new tab there |
//! | … F2 / ⌘N / ⇧⌘N / ⌘⌫ / ⌘Z ⇧⌘Z | rename / new file / new folder / move to Trash / undo, redo the last file operation |
//! | … ⌘C ⌘X ⌘V / ⌥⌘C ⌥⇧⌘C / ⌥⌘R | copy, cut, paste files / copy absolute, relative paths / reveal in Finder |
//! | … ⌘A / ⌘F or / / ⇧⌘. / ⌘W / Esc / letters | select all / filter / hidden files / hide Files / one layer back / type-ahead |
//! | ⌃⌘L | next layout (rail, float, tiles, studio) |
//! | ⌃⌘T | change theme (the picker previews live; ↵ keeps, Esc restores) |
//! | ↵ | restart an exited pane's shell |
//! | ⇧⌘I | needs-attention inbox (↑↓ select, ↵ go to the pane, ⌫ dismiss, ⌘⌫ clear all, Esc close) |
//! | ⌃⌥↓ / ⌃⌥↑ | tab peek / Mission Control, or back (open: ←→↑↓ select, ↵ open, ⇧F10 tab menu, Esc close) |
//! | ⌃⇧↓ (PCs: Ctrl+Shift+↓) | park the focused pane in the session's deck (`park`; text views and notebooks keep the chord: the palette's Park pane) |
//! | ⌃⇧↑ (PCs: Ctrl+Shift+↑) | the parked panes' hand, its first card lifted; again: deal the lifted card into the current tab (open: ←→ pick, ↵ deal, ⌫ close the pane, Esc or ⌃⇧↓ back) |
//! | ⇧⌘S | horizontal ↔ vertical tabs |
//! | ⌘B (PCs: Ctrl+Alt+Shift+\\) | hide the vertical tab column to a strip at the window's edge, or show it again (`sidebar`; ⌘B is a new branch in a git block, bold in a Markdown view or a SQLite sheet) |
//! | ⌃⇧⇥ | show the previous tab (the last one shown; again: back) |
//! | ⇧⌘G | go to directory (a new tab there; ⌘↵ a split), or the newer find match while the find bar is open (in a code or hex view, its previous match) |
//! | ⌥⌘P | insert a path at the cursor |
//! | ↑↓ ⌃P ⌃N ⇥ ⇧⇥ / ↵ → / Esc ⌃G / ⌃W | with the shell's Tab completions open (`complete`): move / accept / dismiss / clear the filter; ⌫ on an empty filter dismisses and erases on the line |
//! | ⌃⌘P | picture in picture: pop the focused split pane out over the block taking its place; on a focused picture in picture, return it to its split |
//! | ⌃⌥⌘P | hide every picture in picture of the tab against its edge, or show them |
//! | ⌥⇧⌘B | new browser picture in picture over the focused block |
//! | ⇧⌥⌘←↑→↓ / ⌃⌘←↑→↓ / ⇧⌘↵ on a focused picture in picture | move it to the next corner (at the side: stash it) / grow or shrink it 32px / expand it to its frame, or back |
//! | ⌥ held over a picture in picture | see-through and click-through while held |
//! | ⇧⌥⌘←↑→↓ | move the focused pane past its neighbor that way (or to that edge of the tab); the palette's Move pane to tab… moves it into another tab. With the mouse: drag a pane's grip |
//! | ⌘, | settings (the preferences page; on macOS the menu bar's Settings… item takes it first). Open: ⌘F searches, Esc clears the search or closes, ⌘W closes |
//! | ⌥⌘I, F12 | in a browser block, its page's Web Inspector (Edge's `DevTools` on Windows); elsewhere developer tools for Tern's own interface, open or closed (F12 alone on PCs; `"f12": "unbind"` hands F12 to programs) |
//! | ⌘P, ⌘O | open a file (the palette's Files scope: fuzzy over the focused pane's directory) |
//! | ⌥⌘N | new note: an empty Markdown block beside the focused one, rendered, kept with the session (no file to name; closing it offers Undo) |
//! | ⌘Z | while a closed note's Undo toast is up: bring the note back (else ⌘Z is the focused view's own) |
//! | ⌥⌘G | new git block (on the focused pane's checkout, beside it) |
//!
//! **Git blocks.** While focus is in a git block, or in the Files pane's
//! Changes or Refs tab, the git keys act on its repository ([`git`]; text
//! fields keep the plain keys, undo/redo and back/forward):
//!
//! | keys | action |
//! |---|---|
//! | ⌘F | find in the open diff (the whole file: its code view's find bar), else search the graph (in the block) |
//! | ⌘B | new branch |
//! | ⌘Z / ⇧⌘Z (PCs: Ctrl+Z / Ctrl+Y) | undo / redo the last git operation |
//! | ⌃- / ⌃⇧- (PCs: Alt+← / Alt+→) | back / forward through selections and opened diffs (also a two-finger swipe right / left) |
//! | J / K, ↓ / ↑ | next / previous commit (in the block, no diff open) |
//! | Space | peek at the selected commit / close the peek (in the block) |
//! | W | select the working tree (the Changes tab) |
//! | C | the commit composer's summary field |
//! | R | refresh the repository |
//! | / | filter the Refs tab |
//! | Esc | close the commit peek, else the diff's find, the diff, the graph's search, the selection |
//!
//! While the repository has a file open in the diff surface:
//!
//! | keys | action |
//! |---|---|
//! | ⌥↓ / ⌥↑, ⌃↓ / ⌃↑ | next / previous hunk (the whole file: change), rolling into the adjacent file |
//! | J / K, ↓ / ↑ | in a review (`git::review`): the line cursor down / up, rolling into the adjacent file |
//! | ] / [ | next / previous changed file |
//! | W / B | wrap long lines / whitespace: exact → ignore whitespace → ignore formatting |
//! | Z / ⇧Z | 20 more unchanged lines above and below the current hunk / every unchanged line, or fold them again |
//! | E | edit the working-tree file in a file block |
//! | S / U | stage / unstage the picked lines, else the current hunk in hunk view, else the file |
//! | X | discard the picked lines, else the current hunk in hunk view (asks first) |
//! | ⌦ ⌫ | discard the whole file (asks first) |
//!
//! **File blocks.** While a file block has focus, its view owns the editing
//! keys (the table in `stencil_code::keys`): copy/paste/cut, find and its
//! steps, ⌃⇧↑↓ (add a caret above/below in code; rendered Markdown parks
//! instead), page and document scrolling, ⌘↑↓ (document start/end), ⌘D (add
//! the next occurrence in text; split right stays on the header and the
//! palette), ⌘L (select lines in code; PCs: Ctrl+L), ⌘⏎ (a new line below in
//! code), ⌘+/−/0 in images (zoom; in text the shared font size, as in
//! terminals).
//! Tern's chords that apply there:
//!
//! | keys | action |
//! |---|---|
//! | ⌘S (PCs: Ctrl+S) / ⌥⇧⌘S | save / save as |
//! | ⌘E (PCs: Ctrl+E) | Markdown: rendered ↔ source; code: use the selection for find (the view's) |
//! | PCs: Ctrl+Shift+V | paste (the editor's, as in a terminal) |
//! | ⌃G | go to line (the location field with `:`) |
//! | ⌥Z | wrap lines on or off (per kind, saved) |
//! | ⌥F5 / ⇧⌥F5 | next / previous git change (Rendered Markdown; code views take them themselves) |
//! | ⌘L (PCs: Ctrl+Shift+L) | the location field (a path, or `:line[:col]`); on a Mac code views take ⌘L to select lines (the palette's Focus address field still opens it there) |
//! | ⌥⌘P | insert a path at the caret |
//! | ⌘W | close the block (asks first with unsaved changes) |
//! | Esc | close the open menu, rename field, preferences, find bar or glass HUD |
//! | ⌘Q | quit |

mod git;

use stencil_code::{Mode, keys::Chord as CodeChord};
use stencil_editor::markdown::keys::Chord as MarkdownChord;
use stencil_termview::{GridMut, Keyboard, OptionAsAlt, TermHost as _};
use stencil_ui::{
	Atom, Code, EditCommand, Event, EventKind, InputEvent, Key, KeyPress, Modifiers, NodeId,
	Shortcut, Tag, Ui,
};

use super::{
	Tern, commands,
	commands::Command,
	find, keymap,
	keymap::{Action, Keymap},
	menus, palette, prefs, tabbar,
};

/// The left Option / Alt key.
const OPTION: Key = Key::Other(Code::AltLeft);

/// How long after a sequence moves focus or a divider its last key alone
/// does it again (ms): tmux's `repeat-time` for its `bind -r` keys.
const REPEAT_MS: f64 = 500.0;

/// How long a modifier key may stay down and still be a tap, and how soon
/// after a tap's press the next tap's must come to go on with it (ms).
const TAP_MS: f64 = 500.0;

/// Modifier keys tapped alone (`keymap`'s `cmd>cmd`): the one pressed
/// alone, which becomes a tap if released in time, and the taps so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taps {
	/// The modifier key pressed alone and when (document time, ms); `None`
	/// once anything else comes.
	down: Option<(Key, f64)>,
	/// The taps so far.
	keys: Vec<Shortcut>,
	/// When the last of `keys` was pressed (document time, ms).
	last: f64,
}

impl Taps {
	/// Notes `press` before anything handles it: anything but the held
	/// modifier's own auto-repeat ends its tap, and anything but a modifier
	/// pressed alone ends the taps so far.
	fn interrupt(&mut self, press: &KeyPress) {
		if self.down.as_ref().is_some_and(|(key, _)| *key == press.key) {
			return;
		}
		self.down = None;
		if press.lone_modifier().is_none() {
			self.keys.clear();
		}
	}

	/// Notes `press` at `at` once it reaches the keymap: a modifier key
	/// pressed alone may become a tap.
	fn arm(&mut self, press: &KeyPress, at: f64) {
		if self.down.is_none() && press.lone_modifier().is_some() {
			self.down = Some((press.key, at));
		}
	}
}

/// A key's release `up` at `at` with `taps` under way: the action that
/// applies (`here`) of the taps it finishes, and the taps after it.
/// Releasing the modifier pressed alone within [`TAP_MS`] taps it; the tap
/// goes on with the taps so far when pressed within [`TAP_MS`] of the last,
/// else starts over. Taps that run nothing and start no bound taps end.
fn release(
	keymap: &Keymap,
	taps: &Taps,
	up: &KeyPress,
	at: f64,
	here: impl Fn(&Action) -> bool,
) -> (Option<Action>, Taps) {
	let pressed = taps
		.down
		.as_ref()
		.filter(|(down, from)| *down == up.key && at - from <= TAP_MS)
		.map(|&(_, from)| from);
	let tap = up.lone_modifier().and_then(Shortcut::tap);
	let (Some(from), Some(tap)) = (pressed, tap) else {
		return (None, Taps { down: None, ..taps.clone() });
	};
	let fresh = vec![tap];
	let on = (!taps.keys.is_empty() && from - taps.last <= TAP_MS)
		.then(|| [taps.keys.as_slice(), &fresh].concat());
	for keys in on.into_iter().chain([fresh]) {
		if let Some(action) = keymap.get(&keys).iter().find(|a| here(a)) {
			return (Some(action.clone()), Taps::default());
		}
		if keymap.starts(&keys) {
			return (None, Taps { down: None, keys, last: from });
		}
	}
	(None, Taps::default())
}

/// A key sequence under way (`keymap`): the chords pressed so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sequence {
	/// The chords so far; empty while no sequence is under way.
	keys:         Vec<Shortcut>,
	/// Document time (ms) until which a repeating sequence's last key runs
	/// again without the chords before it; `None` while the sequence waits
	/// for its next key.
	repeat_until: Option<f64>,
}

/// What a key press does in the keymap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
	/// Runs a chord's action.
	Run(Action),
	/// Belongs to a sequence: starts or continues it (`None`), finishes it
	/// with an action, or ends it with a key it has no binding for (`None`).
	Sequence(Option<Action>),
}

/// What `press` does where focus is now ([`advance`]).
pub fn resolve(app: &Tern, press: &KeyPress) -> Option<Resolved> {
	advance(app, press).0
}

/// What `press` does where focus is now, and the sequence after it: the
/// next key of the sequence under way ([`next`]), else the first keymap
/// binding that [`applies`] of the first of its chords bound, or the first
/// key of a sequence ([`first`]). A modifier alone changes nothing. Outside
/// a sequence text fields keep keys without ⌘ or ⌃ (a terminal's input is
/// no text field here), and an Option that is no Alt types the layout's
/// characters ([`option_types`]: `|` on German ⌥7).
fn advance(app: &Tern, press: &KeyPress) -> (Option<Resolved>, Sequence) {
	if matches!(press.key, Key::Other(code) if code.is_modifier()) {
		return (None, app.input.sequence.clone());
	}
	let keymap = keymap::current();
	let here = |action: &Action| applies(app, action);
	if let Some((resolved, after)) = next(&keymap, &app.input.sequence, app.ui.now, press, here) {
		return (Some(resolved), after);
	}
	let mods = press.mods;
	let chord = mods.secondary || mods.primary;
	let typed = option_types(app, mods) && !chord && matches!(press.key, Key::Char(_));
	let media_key = !chord
		&& !mods.alt
		&& matches!(
			press.key,
			Key::Space
				| Key::Left
				| Key::Right
				| Key::Up
				| Key::Down
				| Key::Home
				| Key::End
				| Key::Char(_)
		)
		&& super::file::focused(app).is_some_and(|id| {
			app.session
				.pane(id)
				.and_then(crate::session::Pane::file)
				.is_some_and(|b| matches!(b.mode, Mode::Audio | Mode::Video))
		});
	if typed || media_key || (!chord && app.ui.focused().is_some_and(|n| is_field(app, n))) {
		return (None, Sequence::default());
	}
	first(&keymap, press, here)
}

/// Whether the Option held in `mods` types the layout's characters rather
/// than acting as Alt, by the grid's rule ([`option_types_by`]).
fn option_types(app: &Tern, mods: Modifiers) -> bool {
	let settings = &app.session.settings;
	let layout = app.ui.host_config().caps.keyboard_layout.map(Atom::text);
	option_types_by(settings.option_as_alt.alt(), layout.as_deref(), settings.keyboard(), mods)
}

/// Whether the Option held in `mods` types characters on `keyboard`: by
/// `setting`, else by the keyboard `layout` ([`OptionAsAlt::for_layout`]).
/// With neither (a headless session reports no layout) the left Option is
/// Alt and the right one types, so ⌥ shortcuts stay scriptable.
fn option_types_by(
	setting: Option<OptionAsAlt>,
	layout: Option<&str>,
	keyboard: Keyboard,
	mods: Modifiers,
) -> bool {
	let option = match (setting, layout) {
		(Some(option), _) => option,
		(None, Some(_)) => OptionAsAlt::for_layout(layout),
		(None, None) => OptionAsAlt::Left,
	};
	mods.alt && !option.is_alt(keyboard, mods)
}

/// The chords `press` may mean ([`Shortcut::pressed`]: physical key, typed
/// character, unshifted character), then a symbol typed with ⇧ without the
/// ⇧ that typed it, so tmux's `%` is ⇧5 on US keyboards and 5 itself on
/// AZERTY.
fn chords(press: &KeyPress) -> impl Iterator<Item = Shortcut> {
	let typed = match press.key {
		Key::Char(c) if press.mods.shift && !c.is_alphabetic() => Some(Shortcut {
			key:  Key::Char(c),
			mods: Modifiers { shift: false, alt_right: false, ..press.mods },
		}),
		_ => None,
	};
	Shortcut::pressed(press).chain(typed)
}

/// Whether a sequence's last key repeats `action` on its own for
/// [`REPEAT_MS`] (tmux binds its pane keys `-r`).
const fn repeats(action: &Action) -> bool {
	matches!(action, Action::Focus(_) | Action::Resize(_))
}

/// `press` with no sequence under way: the first action that applies
/// (`here`) of its first chord bound, or the first key of a sequence.
fn first(
	keymap: &Keymap,
	press: &KeyPress,
	here: impl Fn(&Action) -> bool,
) -> (Option<Resolved>, Sequence) {
	for chord in chords(press) {
		let keys = [chord];
		if let Some(action) = keymap.get(&keys).iter().find(|a| here(a)) {
			return (Some(Resolved::Run(action.clone())), Sequence::default());
		}
		if keymap.starts(&keys) {
			let after = Sequence { keys: keys.to_vec(), repeat_until: None };
			return (Some(Resolved::Sequence(None)), after);
		}
	}
	(None, Sequence::default())
}

/// `press` while `seq` is under way at document time `now`: the action
/// that applies (`here`) of the first of its chords that finishes the
/// sequence, else the sequence it continues, else its end. In a repeat
/// window only a repeating action's key counts, and any other key goes on
/// as one of its own (`None`, as also when no sequence is under way or its
/// window has passed).
fn next(
	keymap: &Keymap,
	seq: &Sequence,
	now: f64,
	press: &KeyPress,
	here: impl Fn(&Action) -> bool,
) -> Option<(Resolved, Sequence)> {
	if seq.keys.is_empty() {
		return None;
	}
	let repeating = match seq.repeat_until {
		None => false,
		Some(until) if now <= until => true,
		Some(_) => return None,
	};
	for chord in chords(press) {
		let mut keys = seq.keys.clone();
		keys.push(chord);
		let ran = keymap
			.get(&keys)
			.iter()
			.find(|a| (!repeating || repeats(a)) && here(a));
		if let Some(action) = ran {
			let after = if repeats(action) {
				Sequence { keys: seq.keys.clone(), repeat_until: Some(now + REPEAT_MS) }
			} else {
				Sequence::default()
			};
			return Some((Resolved::Sequence(Some(action.clone())), after));
		}
		if !repeating && keymap.starts(&keys) {
			return Some((Resolved::Sequence(None), Sequence { keys, repeat_until: None }));
		}
	}
	(!repeating).then(|| (Resolved::Sequence(None), Sequence::default()))
}

/// Whether Tern runs `action` itself (the views run editor chords).
const fn is_tern(action: &Action) -> bool {
	!matches!(action, Action::Code(_) | Action::Markdown(_))
}

/// Whether `action` applies where focus is: editor chords in their views,
/// file commands in file blocks, git keys in git blocks and the Files
/// pane's git tabs, browser keys in browser blocks, the chords that act on
/// a terminal's content outside browser pages, file views and git, text
/// editing where text is focused, find steps while the find bar is open,
/// and what programs read (`text:`, Home/End) in a terminal. Under a layer
/// over the stage, what acts on the stage behind it ([`moves_stage`])
/// applies nowhere.
fn applies(app: &Tern, action: &Action) -> bool {
	if app.is_embed()
		&& !matches!(
			action,
			Action::Run(
				Command::Copy
					| Command::Paste
					| Command::SelectAll
					| Command::Find
					| Command::FontUp
					| Command::FontDown
					| Command::FontReset
					| Command::LineUp
					| Command::LineDown
					| Command::PageUp
					| Command::PageDown
					| Command::ScrollTop
					| Command::ScrollBottom
					| Command::PromptUp
					| Command::PromptDown
					| Command::ReplyStart
			) | Action::FindStep(_)
				| Action::Edge(_)
				| Action::Edit(_)
				| Action::Send(_)
		) {
		return false;
	}
	if moves_stage(action) && over_stage(app) {
		return false;
	}
	let browser = super::browser::focused(app);
	let file = super::file::focused(app).and_then(|id| app.session.pane(id)?.file().map(|b| b.mode));
	// Task-manager and profile blocks have no terminal content.
	let procs = super::procs::focused(app) || super::profiler::focused(app);
	let git = in_git(app);
	let sqlite = super::sqlite::focused(app).is_some();
	// A SQLite block's SQL editor takes the editor chords (⌘⏎ stays its
	// Execute), and the font size keys zoom it.
	let sql_editor = sqlite && super::sqlite::editor_focused(app);
	let notebook = super::notebook::focused(app).is_some();
	// A notebook cell's editor takes the editor chords too (its run keys
	// come first), and the font size keys zoom it.
	let cell_editor = notebook && super::notebook::editor_focused(app);
	let board = super::board::focused(app).is_some();
	let canvas = super::canvas::focused(app).is_some();
	let disasm = super::disasm::focused(app).is_some();
	let screen = super::screen::focused(app);
	// The scratch file editor takes keys before the pane it covers.
	let draft = super::draft::focused(app);
	let editor = draft.or(file);
	let grid = app
		.ui
		.focused()
		.is_some_and(|n| app.ui.has_class(n, "tv-input"));
	match action {
		// ⌘⏎ stays a SQL editor's Execute (a cell editor's Run comes first).
		Action::Code(CodeChord::Leave | CodeChord::NewLine(false)) => {
			editor.is_some_and(|m| m.is_code() || m == Mode::Hex)
		},
		// ⌘L stays a SQLite block's log.
		Action::Code(CodeChord::SelectLine) if sql_editor => false,
		// The notebook's find bar searches every cell: a cell editor's own
		// find chords (⌥⌘F) give way to it.
		Action::Code(CodeChord::Find(_)) if cell_editor => false,
		// Rendered Markdown finds over the text it draws.
		Action::Code(CodeChord::Find(_) | CodeChord::FindStep(_) | CodeChord::UseSelection)
			if editor == Some(Mode::Rendered) =>
		{
			true
		},
		Action::Code(_) => {
			editor.is_some_and(|m| m.is_code() || m == Mode::Hex) || sql_editor || cell_editor
		},
		Action::Markdown(_) => editor == Some(Mode::Rendered),
		Action::Sqlite(chord) => super::sqlite::applies(app, *chord),
		Action::Notebook(chord) => super::notebook::applies(app, *chord),
		Action::Board(chord) => super::board::applies(app, *chord),
		Action::Canvas(chord) => super::canvas::applies(app, *chord),
		Action::Disasm(chord) => super::disasm::applies(app, *chord),
		Action::Edit(command) => {
			(!browser
				&& !grid
				&& !screen
				&& app
					.ui
					.focused()
					.is_some_and(|n| is_field(app, n) || app.ui.edit_context(n).is_some()))
				|| super::composer::applies(app, *command)
		},
		// Only while a closed note's or canvas's Undo toast is up; else ⌘Z
		// stays the focused view's (the editor's undo).
		Action::Run(Command::ReopenNote) => {
			super::file::note_undo_pending(app) || super::canvas::undo_pending(app)
		},
		// Only in the quick terminal, on a terminal.
		Action::Run(Command::KeepQuick) => Command::KeepQuick.available(app),
		// A terminal's own text: a field or editor keeps its select all.
		Action::Run(Command::SelectAll) => grid,
		// Where a composer holds a draft, or in the draft editor (back to
		// the composer); elsewhere ⌃G stays the program's or the view's.
		Action::Run(Command::EditDraft) => super::draft::applies(app),
		// In a chat with a glance; elsewhere ⌘. stays the view's or the
		// program's.
		Action::Run(Command::FocusGlance) => super::surface::has_glance(app),
		Action::Run(Command::FocusAddress) => browser || file.is_some(),
		Action::Run(Command::InspectPage) => browser,
		// Only while a screen block drives its host; elsewhere the program
		// gets the keys.
		Action::Run(Command::ReleaseScreen) => super::screen::controlled(app),
		// Only on a screen block; elsewhere the program gets the keys.
		Action::Run(Command::ScreenFullScreen) => super::screen::focused(app),
		Action::Run(Command::ScreenGrab) => super::screen::drives(app),
		// With tabs along the top ⌘B reaches the view or the program.
		Action::Run(Command::Sidebar) => super::vtabs::vertical(app),
		// With no widget bar to put away ⌘J reaches the view or the program.
		Action::Run(Command::WidgetBar) => Command::WidgetBar.available(app),
		// Only on an omp chat: elsewhere the keys stay the view's (a canvas
		// block's Copy as PNG on PCs).
		#[cfg(desktop)]
		Action::Run(Command::CopySessionLink) => app
			.session
			.focus_id()
			.is_some_and(|id| super::session_link::shows(app, id)),
		#[cfg(not(desktop))]
		Action::Run(Command::CopySessionLink) => false,
		// The outline and the forms edit the text in place: they save too.
		Action::Run(command @ (Command::Save | Command::SaveAs | Command::Revert)) => {
			command.available(app)
		},
		Action::Run(Command::LspGoToDefinition)
			if draft.is_none()
				&& !super::files::has_focus(app)
				&& super::file::lsp::focused_server(app).is_some_and(|s| {
					matches!(
						s.state,
						super::file::lsp::Status::Waiting | super::file::lsp::Status::Starting
					)
				}) =>
		{
			true
		},
		Action::Run(
			cmd @ (Command::LspGoToDefinition
			| Command::LspGoToTypeDefinition
			| Command::LspGoToImplementation
			| Command::LspFindReferences
			| Command::LspCodeActions
			| Command::LspRenameSymbol
			| Command::LspHover
			| Command::LspTriggerCompletion
			| Command::LspNextDiagnostic
			| Command::LspPrevDiagnostic),
		) => draft.is_none() && !super::files::has_focus(app) && cmd.available(app),
		Action::Run(Command::GoToLine) => {
			file.is_some_and(Mode::is_text) || super::draft::value_focused(app)
		},
		Action::Run(
			Command::FormatDocument | Command::DocumentSymbols | Command::WorkspaceSymbols,
		) => file.is_some_and(Mode::is_text),
		Action::Run(Command::ToggleSource) => {
			matches!(
				file,
				Some(
					Mode::Rendered
						| Mode::Diagram
						| Mode::Source
						| Mode::Outline
						| Mode::Form
						| Mode::Packages
						| Mode::Rules
				)
			)
		},
		// Code views keep ⌃⇧↑↓ for their carets, notebooks for moving cells
		// (the palette parks them); rendered Markdown has no carets to add,
		// so it parks. The open hand takes them anywhere.
		Action::Run(Command::ParkPane | Command::ParkedPanes) => {
			app.park.is_open()
				|| !(file.is_some_and(Mode::is_code) || draft.is_some() || sql_editor || notebook)
		},
		Action::Run(Command::ToggleWrap | Command::InsertSnippet) => file.is_some_and(Mode::is_code),
		Action::Run(
			Command::NextChange
			| Command::PrevChange
			| Command::NavigateBack
			| Command::NavigateForward,
		) => file.is_some(),
		Action::Run(Command::InsertPath) => {
			file.is_none_or(Mode::is_text) && draft.is_none() && !browser && !git && !screen
		},
		// Images and PDFs zoom with the font size keys; a screen's host gets
		// them.
		Action::Run(Command::FontUp | Command::FontDown | Command::FontReset) => {
			!matches!(file, Some(Mode::Image | Mode::Pdf)) && !sql_editor && !cell_editor && !screen
		},
		// A task-manager block copies its selected rows and finds with its
		// filter; a screen block copies on its host.
		// A surface `doc` being edited copies its own selection (`edit.copy`).
		Action::Run(Command::Copy) => {
			!browser && file.is_none() && draft.is_none() && !git && !super::surface::doc_editing(app)
		},
		Action::Run(Command::Find) => {
			!browser && file.is_none() && draft.is_none() && !git && !screen && !disasm
		},
		// A screen block pastes on its host; a focused text field takes the
		// editor's paste.
		Action::Run(Command::Paste) => {
			!browser
				&& file.is_none()
				&& draft.is_none()
				&& !procs
				&& !git
				&& !sqlite
				&& !notebook
				&& !board
				&& !disasm
				&& !app
					.ui
					.focused()
					.is_some_and(|n| is_field(app, n) || app.ui.edit_context(n).is_some())
		},
		// Only in a chat: elsewhere its keys jump to the previous prompt.
		Action::Run(Command::ReplyStart) => {
			!browser && file.is_none() && Command::ReplyStart.available(app)
		},
		Action::Run(
			Command::PasteSelection
			| Command::LineUp
			| Command::LineDown
			| Command::PageUp
			| Command::PageDown
			| Command::ScrollTop
			| Command::ScrollBottom
			| Command::PromptUp
			| Command::PromptDown
			| Command::OpenScrollback
			| Command::FoldOutput
			| Command::Clear
			| Command::Restart,
		) => {
			!browser
				&& file.is_none()
				&& draft.is_none()
				&& !procs
				&& !git
				&& !sqlite
				&& !notebook
				&& !board
				&& !canvas
				&& !disasm
				&& !screen
		},
		Action::Git(key) => git::applies(app, *key),
		// In the browser block itself, not the Files pane beside it; its
		// tab keys only once it has tabs.
		Action::Browser(key) => {
			browser
				&& !git
				&& !super::files::has_focus(app)
				&& (!key.on_tabs() || super::browser::tabbed(app))
		},
		Action::FindStep(_) => file.is_none() && find::is_open(app),
		Action::Send(_) => grid,
		Action::Edge(_) => {
			grid
				&& app
					.session
					.focused()
					.and_then(|p| p.term.as_ref())
					.is_some_and(|t| !t.screen().alt_screen())
		},
		_ => true,
	}
}

/// Whether `action` acts on the stage: shows another tab, moves focus to
/// another pane, or rearranges or closes the active tab's panes. A layer
/// over the stage ([`KeyCapture::OverStage`]) holds these keys.
const fn moves_stage(action: &Action) -> bool {
	matches!(
		action,
		Action::Tab(_)
			| Action::LastTab
			| Action::Focus(_)
			| Action::Resize(_)
			| Action::Run(
				Command::NextTab
					| Command::PrevTab
					| Command::NextTabAcross
					| Command::PrevTabAcross
					| Command::ShowPreviousTab
					| Command::MoveTabLeft
					| Command::MoveTabRight
					| Command::CloseTab
					| Command::NextPane
					| Command::PrevPane
					| Command::SplitRight
					| Command::SplitDown
					| Command::Equalize
					| Command::Zoom
					| Command::MovePane(_)
					| Command::NextLayout
					| Command::Layout(_)
			)
	)
}

/// Whether `command`'s chord runs it where focus is, for menus that show the
/// chord beside it (a notebook keeps ⌃⇧↓ for its cells).
pub fn runs(app: &Tern, command: Command) -> bool {
	applies(app, &Action::Run(command))
}

/// Whether focus is in a git block or the Files pane's Changes or Refs tab
/// (the terminal's chords don't apply there).
fn in_git(app: &Tern) -> bool {
	let block =
		app.session.focused().is_some_and(|p| p.git().is_some()) && !super::files::has_focus(app);
	block || super::git::changes::has_focus(app) || super::git::refs::has_focus(app)
}

/// Whether a focused grid hands `press` to the app (`TermHost::grid_keeps`):
/// Tern's actions and every key of a sequence.
pub fn kept(app: &Tern, press: &KeyPress) -> bool {
	match resolve(app, press) {
		Some(Resolved::Run(action)) => is_tern(&action),
		Some(Resolved::Sequence(_)) => true,
		None => false,
	}
}

/// Whether the focused grid's text takes `press` ahead of the window's
/// shortcuts: the transcript's copy, the composer's editing keys and the
/// `edit.*` keybinds that apply to it. A chat tray hands the keyboard back
/// to the composer for them ([`super::surface::tray_key`]).
pub fn edits_grid(app: &Tern, press: &KeyPress) -> bool {
	super::transcript::takes(app, press)
		|| super::composer::takes(app, press)
		|| matches!(resolve(app, press), Some(Resolved::Run(Action::Edit(_))))
}

/// Whether `press` is one of `action`'s keys wherever focus is, for views
/// that look a chord up themselves: a screen block passing its release
/// chord through, a dialog's text fields their Set NULL.
pub fn binds(press: &KeyPress, action: &Action) -> bool {
	let keymap = keymap::current();
	chords(press).any(|chord| keymap.get(&[chord]).contains(action))
}

/// Whether a focused grid hands a plain Escape to the app because its pane
/// shows a surface popover (omp's todo list), which the Escape closes
/// ([`dismiss_chrome`]) instead of interrupting the program, a tab or
/// session is being dragged, which it puts back, it is a canvas shown as
/// the glimpse, which reads no keys and closes as a file glimpse does, or a
/// pane is summoned, which it puts off ([`super::summon`]).
pub fn closes_popover(app: &Tern, press: &KeyPress) -> bool {
	matches!(press.key, Key::Escape)
		&& press.mods == Modifiers::default()
		&& (super::surface::popover_open(app)
			|| super::tabdrag::lifted(app)
			|| super::glimpse::canvas_focused(app)
			|| super::summon::shown(app))
}

/// Whether a focused file view hands `press` to the app
/// (`CodeHost::keeps`).
pub fn kept_in_file(app: &Tern, press: &KeyPress) -> bool {
	kept(app, press)
}

/// The code or hex view chord `press` runs (`CodeHost::chord`).
pub fn code_chord(app: &Tern, press: &KeyPress) -> Option<CodeChord> {
	match resolve(app, press)? {
		Resolved::Run(Action::Code(chord)) => Some(chord),
		_ => None,
	}
}

/// The rendered Markdown chord `press` runs (`EditorHost::markdown_chord`).
pub fn markdown_chord(app: &Tern, press: &KeyPress) -> Option<MarkdownChord> {
	match resolve(app, press)? {
		Resolved::Run(Action::Markdown(chord)) => Some(chord),
		_ => None,
	}
}

/// Puts `settings.json`'s preset, the plugins' binds and `keybinds` in
/// effect (ending a sequence under way) and rebuilds the menu bar, which
/// shows them; `keybinds` entries that do not parse or were left out raise
/// an error toast.
pub fn apply(app: &mut Tern) {
	app.input.sequence = Sequence::default();
	let errors = keymap::apply(&app.session.settings, app.plugins.binds());
	app.bar.set_bar(super::window::menu_bar(app));
	// The mode controls show the keys: relabel them from the new keymap.
	let ids: Vec<u64> = app.stage.files().map(|(id, _)| id).collect();
	for id in ids {
		if let Some(view) = app.stage.file_mut(id) {
			view.refresh_keys(&mut app.ui);
		}
	}
	if let Some(first) = errors.first() {
		let more = match errors.len() {
			1 => String::new(),
			n => stencil_i18n::tr!(
				"core.keys.and_value1_more",
				value1 = stencil_i18n::Arg::display(&(n - 1))
			),
		};
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			&stencil_i18n::tr!("core.keys.some_keybinds_were_left_out"),
			&format!("{first}{more}"),
		);
	}
}

/// Puts the keymap in effect and installs the document-level key handlers
/// and the press listener ending a modifier tap.
pub fn install(app: &mut Tern) {
	apply(app);
	let body = app.ui.body();
	app.ui.on(body, EventKind::KeyDown, keydown);
	app.ui.on(body, EventKind::KeyUp, keyup);
	app.ui.on_capture(body, EventKind::KeyDown, interrupt);
	app.ui.on_capture(body, EventKind::PointerDown, interrupt);
	app.ui.on_capture(body, EventKind::KeyDown, follow_numbers);
	app.ui.on_capture(body, EventKind::KeyUp, follow_numbers);
	// omp's ←← and Escape echoes, ahead of the composer's own keys.
	app.ui
		.on_capture(body, EventKind::KeyDown, super::surface::tray_keys);
	app.ui
		.on_capture(body, EventKind::KeyUp, super::surface::tray_keys);
}

/// The document's capture-phase key listener: follows ⌥ alone held for the
/// tabs' numbers ([`numbers`], [`tabbar::hold_numbers`]) whatever handles
/// the key, as a focused grid keeps
/// ⌥⌫ from the document's own listeners. None show while the left ⌥ types
/// characters ([`option_types`]).
fn follow_numbers(app: &mut Tern, ev: &mut Event) {
	// The sign-in card keeps every shortcut from the window behind it.
	let Some(press) = ev.key_press().filter(|_| !super::account::is_shown(app)) else {
		return;
	};
	let held = tabbar::numbers_held(app);
	let typing = option_types(app, Modifiers { alt: true, alt_right: false, ..press.mods });
	let down = ev.kind == EventKind::KeyDown;
	tabbar::hold_numbers(app, !typing && numbers(held, &press, down));
}

/// The document's capture-phase key and pointer press listener: ends the
/// modifier tap under way, whatever handles the press ([`Taps`]).
fn interrupt(app: &mut Tern, ev: &mut Event) {
	match ev.key_press() {
		Some(press) => app.input.taps.interrupt(&press),
		None => app.input.taps = Taps::default(),
	}
}

/// How an open overlay participates in key routing, Escape dismissal, and
/// Android back navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyCapture {
	/// Owns all keys (including Escape) before the window keymap runs, and
	/// blocks Android back navigation so its own handler decides.
	AllKeys,
	/// Blocks Android back navigation while open (its own focused handler
	/// owns dismissal), while still letting global window shortcuts run.
	BlockBack,
	/// Does not block the window keymap, but participates in one-layer-per-Esc
	/// dismissal ([`dismiss_chrome`]) and Android back dismissal.
	EscapeOnly,
	/// Stands over the stage (a glimpse, a summoned pane) as
	/// [`Self::EscapeOnly`] does, and holds the keys that act on the stage
	/// behind it ([`moves_stage`]): tabs, pane focus and layout stay put
	/// until it leaves.
	OverStage,
}

/// Declarative entry in [`OVERLAYS`], ordered from topmost layer down.
#[derive(Clone, Copy)]
struct OverlaySpec {
	/// Unique overlay name.
	name:    &'static str,
	/// Whether this overlay is currently open or active.
	is_open: fn(&Tern) -> bool,
	/// How the overlay captures keys and interacts with Android back.
	capture: KeyCapture,
	/// Dismisses one layer of this overlay, returning whether anything closed.
	dismiss: Option<fn(&mut Tern) -> bool>,
}

/// Every overlay layer in precedence order, highest first.
///
/// Governs [`local_keys`], [`top_key_owner`], [`blocks_back`],
/// [`dismiss_chrome`], [`over_stage`], and modal key gating in [`keydown`].
const OVERLAYS: &[OverlaySpec] = &[
	OverlaySpec {
		name:    "account",
		is_open: super::account::is_shown,
		capture: KeyCapture::AllKeys,
		dismiss: None,
	},
	OverlaySpec {
		name:    "palette",
		is_open: palette::is_open,
		capture: KeyCapture::AllKeys,
		dismiss: Some(dismiss_palette),
	},
	OverlaySpec {
		name:    "theme_picker",
		is_open: super::theme_picker::is_open,
		capture: KeyCapture::AllKeys,
		dismiss: Some(dismiss_theme_picker),
	},
	OverlaySpec {
		name:    "picker",
		is_open: super::picker::is_open,
		capture: KeyCapture::AllKeys,
		dismiss: Some(dismiss_picker),
	},
	OverlaySpec {
		name:    "complete",
		is_open: super::complete::is_open,
		capture: KeyCapture::AllKeys,
		dismiss: None,
	},
	OverlaySpec {
		name:    "crumbs",
		is_open: super::crumbs::is_open,
		capture: KeyCapture::AllKeys,
		dismiss: None,
	},
	OverlaySpec {
		name:    "git_dialog",
		is_open: super::git::dialog::is_open,
		capture: KeyCapture::AllKeys,
		dismiss: Some(dismiss_git_dialog),
	},
	OverlaySpec {
		name:    "glass",
		is_open: super::glass::is_open,
		capture: KeyCapture::AllKeys,
		dismiss: Some(dismiss_glass),
	},
	OverlaySpec {
		name:    "annotate",
		is_open: super::annotate::is_open,
		capture: KeyCapture::AllKeys,
		dismiss: Some(super::annotate::escape),
	},
	OverlaySpec {
		name:    "peek",
		is_open: super::peek::is_open,
		capture: KeyCapture::BlockBack,
		dismiss: None,
	},
	OverlaySpec {
		name:    "lightbox",
		is_open: super::lightbox::is_open,
		capture: KeyCapture::BlockBack,
		dismiss: Some(super::lightbox::close),
	},
	OverlaySpec {
		name:    "phone_sheet",
		is_open: super::phone_sheet::is_open,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(super::phone_sheet::escape),
	},
	OverlaySpec {
		name:    "hosts_popover",
		is_open: super::hosts::popover_open,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(dismiss_hosts_popover),
	},
	OverlaySpec {
		name:    "tab_drag",
		is_open: super::tabdrag::lifted,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(super::tabdrag::cancel),
	},
	OverlaySpec {
		name:    "pane_drag",
		is_open: pane_drag_active,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(super::panedrag::cancel),
	},
	OverlaySpec {
		name:    "menus",
		is_open: menus::is_open,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(menus::close),
	},
	OverlaySpec {
		name:    "surface",
		is_open: super::surface::popover_open,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(super::surface::escape),
	},
	OverlaySpec {
		name:    "git",
		is_open: in_git,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(git_escape),
	},
	OverlaySpec {
		name:    "prefs",
		is_open: prefs::is_open,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(prefs::escape),
	},
	OverlaySpec {
		name:    "find",
		is_open: find::is_open,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(close_find),
	},
	OverlaySpec {
		name:    "summon",
		is_open: super::summon::shown,
		capture: KeyCapture::OverStage,
		dismiss: Some(super::summon::escape),
	},
	OverlaySpec {
		name:    "glimpse",
		is_open: has_glimpse,
		capture: KeyCapture::OverStage,
		dismiss: Some(super::glimpse::escape),
	},
	OverlaySpec {
		name:    "chrome_focus",
		is_open: chrome_focused,
		capture: KeyCapture::EscapeOnly,
		dismiss: Some(super::tabbar::escape_chrome),
	},
];

/// Closes the palette if open.
fn dismiss_palette(app: &mut Tern) -> bool {
	if !palette::is_open(app) {
		return false;
	}
	palette::close(app);
	true
}

/// Closes the theme picker without keeping its preview if open.
fn dismiss_theme_picker(app: &mut Tern) -> bool {
	if !super::theme_picker::is_open(app) {
		return false;
	}
	super::theme_picker::close(app, false);
	true
}

/// Cancels the picker if open.
fn dismiss_picker(app: &mut Tern) -> bool {
	if !super::picker::is_open(app) {
		return false;
	}
	super::picker::cancel(app);
	true
}

/// Closes the git dialog if open.
fn dismiss_git_dialog(app: &mut Tern) -> bool {
	if !super::git::dialog::is_open(app) {
		return false;
	}
	super::git::dialog::close(app);
	true
}

/// Dismisses any top layer over the glass HUD, else closes the HUD itself.
fn dismiss_glass(app: &mut Tern) -> bool {
	if !super::glass::is_open(app) {
		return false;
	}
	if !stencil_kit::dismiss_top_layer(app) {
		super::glass::close(app);
	}
	true
}

/// Closes the host popover if open.
fn dismiss_hosts_popover(app: &mut Tern) -> bool {
	if !super::hosts::popover_open(app) {
		return false;
	}
	super::hosts::close_popover(app);
	true
}

/// Whether a pane drag is actively lifting a pane.
fn pane_drag_active(app: &Tern) -> bool {
	app.ui.has_class(app.ui.root(), "tn-dragging")
}

/// Whether a glimpse overlay is open.
fn has_glimpse(app: &Tern) -> bool {
	app.session.glimpse().is_some()
}

/// Whether keyboard focus sits on window chrome outside the stage.
fn chrome_focused(app: &Tern) -> bool {
	app.ui.focused().is_some_and(|f| {
		app.ui
			.closest(f, "#tabbar,#widgetbar,#sidebar,.tn-head,.csd-ctl")
			.is_some()
	})
}

/// Whether keyboard focus sits inside a modal dialog or menu other than the
/// phone shell's navigation drawer.
fn focused_in_dialog(app: &Tern) -> bool {
	app.ui.focused().is_some_and(|focused| {
		app.ui
			.closest(focused, "dialog,[role=dialog],[role=alertdialog],[role=menu]")
			.is_some_and(|root| {
				app.ui
					.attr(root, "id")
					.and_then(|value| value.text())
					.as_deref()
					!= Some("tn-drawer")
			})
	})
}

/// The topmost open overlay in [`OVERLAYS`] that owns all keys before the
/// keymap.
fn top_key_owner(app: &Tern) -> Option<&'static OverlaySpec> {
	OVERLAYS
		.iter()
		.find(|spec| spec.capture == KeyCapture::AllKeys && (spec.is_open)(app))
}

/// Whether a layer stands over the stage ([`KeyCapture::OverStage`]).
fn over_stage(app: &Tern) -> bool {
	OVERLAYS
		.iter()
		.any(|spec| spec.capture == KeyCapture::OverStage && (spec.is_open)(app))
}

/// Whether any overlay owns its keys, including Escape, before the keymap.
fn local_keys(app: &Tern) -> bool {
	top_key_owner(app).is_some()
}

/// Whether an open overlay or focused modal dialog owns Android back
/// navigation ahead of [`dismiss_chrome`] and [`super::phone::back`].
fn blocks_back(app: &Tern) -> bool {
	local_keys(app)
		|| OVERLAYS
			.iter()
			.any(|spec| spec.capture == KeyCapture::BlockBack && (spec.is_open)(app))
		|| focused_in_dialog(app)
}

/// Android navigation, not a key for the focused program. Transients keep
/// their own Escape handlers; only the unobscured phone shell goes back
/// ([`super::phone::back`]: up a level of a child page, else its drawer).
/// The Android host gives a visible software keyboard Back first.
pub fn back(app: &mut Tern) -> bool {
	if !super::phone::on(app) || blocks_back(app) {
		return false;
	}
	dismiss_chrome(app) || super::phone::back(app)
}

/// One Escape dismisses one layer of application chrome: first the kit's
/// dynamic top layer, then the topmost dismissible [`OVERLAYS`] layer.
fn dismiss_chrome(app: &mut Tern) -> bool {
	if stencil_kit::dismiss_top_layer(app) {
		return true;
	}
	for spec in OVERLAYS {
		if matches!(spec.capture, KeyCapture::EscapeOnly | KeyCapture::OverStage)
			&& let Some(dismiss) = spec.dismiss
			&& dismiss(app)
		{
			tracing::trace!(overlay = spec.name, "dismissed overlay");
			return true;
		}
	}
	false
}

/// The document keydown listener.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let _span = tracing::trace_span!("keymap_dispatch").entered();
	let Some(press) = ev.key_press() else {
		return;
	};
	let key = press.key;
	// The sign-in dialog owns its keys ahead of chat trays and modifiers;
	// window shortcuts stand down.
	if super::account::is_shown(app) {
		return;
	}
	// A chat tray's cards have the keyboard: what they left goes on to the
	// program before the window's shortcuts, as from the composer.
	if super::surface::tray_key(app, ev) {
		return;
	}
	super::termlinks::modifiers(app, ev.mods);
	if matches!(key, OPTION) {
		super::pip::option(app, true);
	}
	// The palette's own shortcuts still reach it while it is open: pressed
	// again, they close it or switch its scope (`palette::toggle_scope`).
	if palette::is_open(app)
		&& let Some(Resolved::Run(
			action @ (Action::Palette
			| Action::Run(Command::SwitchSession | Command::FindPane | Command::ShowCommands)),
		)) = resolve(app, &press)
	{
		pressed(app, action);
		ev.prevent();
		ev.stop();
		return;
	}
	if let Some(owner) = top_key_owner(app) {
		tracing::trace!(overlay = owner.name, "overlay owns keys");
		if matches!(key, Key::Escape)
			&& let Some(dismiss) = owner.dismiss
			&& dismiss(app)
		{
			ev.prevent();
			ev.stop();
		}
		return;
	}
	// A summoned pane has Escape whatever it shows: it puts one layer off,
	// the pane itself when nothing over it closes first ([`super::summon`]).
	if matches!(key, Key::Escape)
		&& press.mods == Modifiers::default()
		&& super::summon::shown(app)
		&& dismiss_chrome(app)
	{
		ev.prevent();
		ev.stop();
		return;
	}
	// A web page in the focused chat has the keyboard (a click into it):
	// Escape hands it back to the chat, and no other key that reaches the
	// window is the program's or the composer's. Chords go on unprevented,
	// to the menu bar and the page (⌘C copies in the page).
	if super::surface::web_focused(app) {
		if matches!(key, Key::Escape) && press.mods == Modifiers::default() {
			super::surface::leave_web(app);
		}
		if !ev.mods.primary && !ev.mods.secondary {
			ev.prevent();
			ev.stop();
		}
		return;
	}
	// A surface `doc` being edited (an omp plan) has the keyboard: its own
	// handlers took what it reads, Escape ends the editing, and no other key
	// without ⌘ or ⌃ is the window's. Chords go on to the keymap (the
	// palette, tabs, the editing commands it sends the doc).
	if super::surface::doc_editing(app) {
		if matches!(key, Key::Escape) && press.mods == Modifiers::default() {
			super::surface::leave_doc(app);
			ev.prevent();
			ev.stop();
			return;
		}
		if !ev.mods.primary && !ev.mods.secondary {
			return;
		}
	}
	// omp's way back from a subagent (Esc on an empty draft; ←← is
	// `surface::tray_keys`'), taken here so it never depends on the keys
	// reaching omp as it reads them.
	if super::surface::leave_agent(app, &press) {
		ev.prevent();
		ev.stop();
		return;
	}
	let m = ev.mods;
	app.input.taps.arm(&press, ev.time);
	let (resolved, after) = advance(app, &press);
	let handled = prefs::key(app, &key, m) || {
		app.input.sequence = after;
		match resolved {
			Some(Resolved::Sequence(action)) => {
				if let Some(action) = action {
					pressed(app, action);
				}
				true
			},
			resolved => {
				super::transcript::key(app, &press)
					|| super::composer::key(app, &press)
					|| match resolved {
						Some(Resolved::Run(action)) if is_tern(&action) => {
							pressed(app, action);
							true
						},
						_ if m.primary || m.secondary => false,
						_ => match key {
							Key::Escape => dismiss_chrome(app),
							Key::Enter => !prefs::has_focus(app) && restart_ended(app),
							_ => false,
						},
					}
			},
		}
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// The document keyup listener: tracks ⌥ for pictures in picture and the
/// link modifier for terminal links, and runs what modifier taps bind
/// ([`Taps`]).
fn keyup(app: &mut Tern, ev: &mut Event) {
	super::termlinks::modifiers(app, ev.mods);
	let Some(up) = ev.key_press() else {
		return;
	};
	if matches!(up.key, OPTION) || !ev.mods.alt {
		super::pip::option(app, false);
	}
	let keymap = keymap::current();
	let (ran, after) = release(&keymap, &app.input.taps, &up, ev.time, |a| applies(app, a));
	app.input.taps = after;
	if let Some(action) = ran {
		app.input.sequence = Sequence::default();
		pressed(app, action);
		ev.prevent();
		ev.stop();
	}
}

/// Whether ⌥ alone is held for the tabs' numbers after a key event (`down`:
/// a press; `held`: whether it was before it): from a press of the left ⌥
/// alone until ⌥ goes up, another modifier joins or a key other than a
/// digit goes down (an ⌥ chord such as ⌥⌫ picks no tab). Hosts report a
/// modifier key's own flag before (Wayland) or after (macOS, the web) its
/// change, so ⌥'s own event decides by `down` and every other key by the
/// flags it carries.
fn numbers(held: bool, press: &KeyPress, down: bool) -> bool {
	let m = press.mods;
	let others = m.secondary || m.shift || m.primary;
	match press.key {
		OPTION => down && !others,
		Key::Other(code) if code.is_modifier() => false,
		_ => held && m.alt && !m.alt_right && !others && (!down || digit(press)),
	}
}

/// Whether `press` is on a digit key: by what it types, or by its place
/// where the layout types something else there (AZERTY's `é` on `2`), as
/// the keymap's `alt+digit_N` picks tabs.
fn digit(press: &KeyPress) -> bool {
	matches!(press.key, Key::Char(c) if c.is_ascii_digit())
		|| press.physical.us().is_some_and(|c| c.is_ascii_digit())
}

/// Whether `node` is a text field (a terminal's or a screen's input is not
/// one here).
pub(super) fn is_field(app: &Tern, node: NodeId) -> bool {
	app.ui.contains(node)
		&& matches!(app.ui.node(node).tag(), Some(Tag::Input | Tag::Textarea))
		&& !app.ui.has_class(node, "tv-input")
		&& !app.ui.has_class(node, super::screen::INPUT_CLASS)
}

/// Runs a named action through the same dispatch as a shortcut.
#[cfg(native)]
pub fn named(app: &mut Tern, name: &str) -> Result<(), String> {
	run(app, name.parse::<Action>().map_err(|error| error.to_string())?);
	Ok(())
}

/// Runs the action keys pressed (a chord, a sequence's last key, a modifier
/// tap). While the settings window shows, the Close block and Close tab
/// keys close it instead, wherever focus is: a close meant for it never
/// ends the block behind it.
fn pressed(app: &mut Tern, action: Action) {
	if matches!(action, Action::Run(Command::ClosePane | Command::CloseTab)) {
		if prefs::is_open(app) {
			prefs::close(app);
			return;
		}
		if super::draft::value_focused(app) {
			super::draft::close(app);
			return;
		}
	}
	run(app, action);
}

/// Runs a shortcut's action.
pub(super) fn run(app: &mut Tern, action: Action) {
	let _span = tracing::trace_span!("keymap_action").entered();
	match action {
		Action::Run(command) => command.run(app),
		Action::Palette => palette::toggle_scope(app, palette::Scope::All),
		Action::Tab(n) => {
			app.session.select_numbered_tab(n);
			app.render();
		},
		Action::LastTab => {
			app.session.select_last_numbered_tab();
			app.render();
		},
		Action::Focus(dir) => commands::focus_dir(app, dir),
		Action::Resize(dir) => commands::resize(app, dir),
		Action::FindStep(older) => find::step(app, older),
		Action::Edge(top) => {
			let command = if top {
				Command::ScrollTop
			} else {
				Command::ScrollBottom
			};
			command.run(app);
		},
		Action::Send(bytes) => {
			if let Some(id) = app.session.focus_id() {
				stencil_termview::release_held(app, id);
				super::composer::send_kept(app, id);
				super::composer::sent(app, id, stencil_surface::EditSent::Other);
				if let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) {
					grid.type_bytes(ui, term, &bytes);
				}
				app.grid_typed(id);
			}
			app.render();
		},
		// The window reads the clipboard (`Doc::sync`).
		Action::Edit(EditCommand::Paste) => app.input.paste = Some(super::Paste::Text),
		Action::Edit(command) => {
			if !super::composer::run(app, command) {
				Ui::handle_input(app, InputEvent::Command(command));
			}
		},
		Action::Code(chord) => {
			if super::draft::focused(app).is_some() {
				stencil_code::run_chord(app, super::draft::BLOCK, 0, chord);
			} else if let Some(id) = super::file::focused(app)
				&& !stencil_editor::markdown::find_chord(app, id, chord)
			{
				stencil_code::run_chord(app, id, 0, chord);
			}
		},
		Action::Markdown(chord) => {
			if let Some(id) = super::file::focused(app) {
				stencil_editor::markdown::run_chord(app, id, chord);
			}
		},
		Action::Git(key) => git::run(app, key),
		Action::Browser(key) => super::browser::run(app, key),
		Action::Sqlite(chord) => super::sqlite::run_chord(app, chord),
		Action::Notebook(chord) => super::notebook::run_chord(app, chord),
		Action::Board(chord) => super::board::run_chord(app, chord),
		Action::Canvas(chord) => super::canvas::run_chord(app, chord),
		Action::Disasm(chord) => super::disasm::run_chord(app, chord),
		Action::Plugin(name) => {
			if !crate::plugins::run_action(app, &name) {
				stencil_kit::toast_level(
					&mut app.ui,
					stencil_kit::ToastLevel::Error,
					&stencil_i18n::tr!("core.keys.no_plugin_has_this_action"),
					&name,
				);
			}
		},
	}
}

/// Esc for git: cancels a ref drag, else closes the git transients
/// ([`git::escape`]).
fn git_escape(app: &mut Tern) -> bool {
	super::git::refdrag::cancel(app) || git::escape(app)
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
	app.session.retry(id);
	app.render();
	true
}

/// Copies pane `id`'s selection; the grid flashes it and raises its
/// "Copied" chip. False when nothing is selected.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	if super::procs::copy(app, id)
		|| super::screen::copy(app, id)
		|| super::board::copy(app, id)
		|| super::canvas::copy(app, id)
		|| super::profiler::copy(app, id)
	{
		return true;
	}
	if super::sqlite::copy(app, id) {
		return true;
	}
	if super::notebook::copy(app, id) {
		return true;
	}
	let Tern { ui, session, stage, .. } = app;
	let term = session.pane(id).and_then(|p| p.term.as_ref());
	stage.grid_mut(id).is_some_and(|grid| grid.copy(ui, term))
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Held, Physical};

	use super::*;

	/// Modifiers from flags: ⇧ ⌃ ⌥ ⌘.
	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	const fn mods(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
		Modifiers { shift, secondary: ctrl, alt, primary: meta, alt_right: false }
	}

	const NONE: Modifiers = mods(false, false, false, false);

	/// A press of `key`, with Ctrl as this host reports it when `ctrl`.
	fn press(key: Key, ctrl: bool) -> KeyPress {
		let held = Held { ctrl, ..Held::default() };
		KeyPress::new(key, held.modifiers(stencil_termview::Keyboard::HOST.keymap()))
	}

	/// tmux's table behind ⌃B.
	fn tmux() -> Keymap {
		let settings = crate::settings::Settings {
			keymap: crate::settings::KeymapPreset::Tmux,
			..Default::default()
		};
		Keymap::new(&settings, &[]).0
	}

	#[test]
	fn a_prefix_waits_for_its_next_key_and_an_unbound_one_ends_it() {
		let map = tmux();
		let all = |_: &Action| true;
		let (started, seq) = first(&map, &press(Key::Char('b'), true), all);
		assert_eq!(started, Some(Resolved::Sequence(None)));
		// ⇧5 types `%` on US keyboards.
		let percent = KeyPress::new(Key::Char('%'), mods(true, false, false, false));
		let (ran, after) = next(&map, &seq, 0.0, &percent, all).expect("under way");
		assert_eq!(ran, Resolved::Sequence(Some(Action::Run(Command::SplitRight))));
		assert_eq!(after, Sequence::default());
		let unbound = next(&map, &seq, 0.0, &press(Key::Char('y'), false), all);
		assert_eq!(unbound, Some((Resolved::Sequence(None), Sequence::default())));
		// Without a sequence the same key is the program's.
		assert!(next(&map, &Sequence::default(), 0.0, &percent, all).is_none());
		assert_eq!(first(&map, &percent, all).0, None);
		// Where its action does not apply, the sequence still swallows it.
		let nowhere = |_: &Action| false;
		let swallowed = next(&map, &seq, 0.0, &percent, nowhere);
		assert_eq!(swallowed, Some((Resolved::Sequence(None), Sequence::default())));
	}

	/// tmux's `send-prefix`: the prefix pressed again goes to the program as
	/// itself, for a prefix the user's own sequences start too.
	#[test]
	fn a_prefix_pressed_twice_sends_itself_to_the_program() {
		let tmux = crate::settings::Settings {
			keymap: crate::settings::KeymapPreset::Tmux,
			keymap_prefix: String::from("ctrl+a"),
			..Default::default()
		};
		let own = crate::settings::Settings {
			keybinds: [(String::from("ctrl+a>c"), crate::settings::Binding::One("new_tab".into()))]
				.into(),
			..Default::default()
		};
		for settings in [tmux, own] {
			let map = Keymap::new(&settings, &[]).0;
			let all = |_: &Action| true;
			let ctrl_a = press(Key::Char('a'), true);
			let (started, seq) = first(&map, &ctrl_a, all);
			assert_eq!(started, Some(Resolved::Sequence(None)));
			let (ran, after) = next(&map, &seq, 0.0, &ctrl_a, all).expect("under way");
			assert_eq!(ran, Resolved::Sequence(Some(Action::Send(b"\x01".as_slice().into()))));
			assert_eq!(after, Sequence::default(), "the next ⌃A starts over");
		}
	}

	#[test]
	fn pane_keys_repeat_without_the_prefix_for_a_moment() {
		let map = tmux();
		let all = |_: &Action| true;
		let (_, seq) = first(&map, &press(Key::Char('b'), true), all);
		let (ran, after) = next(&map, &seq, 1000.0, &press(Key::Left, false), all).expect("bound");
		assert_eq!(ran, Resolved::Sequence(Some(Action::Focus(crate::layout::Dir::Left))));
		let right = press(Key::Right, false);
		let (ran, again) = next(&map, &after, 1000.0 + REPEAT_MS, &right, all).expect("repeats");
		assert_eq!(ran, Resolved::Sequence(Some(Action::Focus(crate::layout::Dir::Right))));
		// A key that does not repeat goes on as one of its own, as does any
		// key once the window has passed.
		assert!(next(&map, &again, 1100.0, &press(Key::Char('c'), false), all).is_none());
		assert!(next(&map, &again, 1000.0 + 3.0 * REPEAT_MS, &right, all).is_none());
	}

	/// The left ⌘ key (a PC's Ctrl, by role).
	const CMD: Key = Key::Other(Code::MetaLeft);
	const META: Modifiers = mods(false, false, false, true);

	/// ⌘ pressed at `at` with `down` held and released `held` ms later with
	/// `up` held, after `taps`.
	fn tap(
		map: &Keymap,
		taps: &Taps,
		at: f64,
		held: f64,
		(down, up): (Modifiers, Modifiers),
	) -> (Option<Action>, Taps) {
		let press = KeyPress::new(CMD, down);
		let mut taps = taps.clone();
		taps.interrupt(&press);
		taps.arm(&press, at);
		release(map, &taps, &KeyPress::new(CMD, up), at + held, |_| true)
	}

	#[test]
	fn cmd_tapped_twice_within_half_a_second_asks_carly() {
		let map = Keymap::new(&crate::settings::Settings::default(), &[]).0;
		let carly = Some(Action::Run(Command::Carly));
		// macOS reports a modifier's own flag after its change, Wayland before.
		for flags in [(META, NONE), (NONE, META)] {
			let (ran, once) = tap(&map, &Taps::default(), 0.0, 80.0, flags);
			assert_eq!(ran, None);
			let (ran, after) = tap(&map, &once, 300.0, 80.0, flags);
			assert_eq!(ran, carly);
			assert_eq!(after, Taps::default());
		}
		let flags = (META, NONE);
		let (_, once) = tap(&map, &Taps::default(), 0.0, 80.0, flags);
		assert_eq!(tap(&map, &once, TAP_MS + 1.0, 80.0, flags).0, None, "too far apart");
		assert_eq!(tap(&map, &once, 300.0, TAP_MS + 1.0, flags).0, None, "held too long");
		let shift = mods(true, false, false, true);
		assert_eq!(tap(&map, &once, 300.0, 80.0, (shift, NONE)).0, None, "with ⇧ held");
		// Typing between the taps ends them.
		let mut typed = once.clone();
		typed.interrupt(&press(Key::Char('a'), false));
		assert_eq!(tap(&map, &typed, 300.0, 80.0, flags).0, None);
		// A held ⌘'s auto-repeat keeps its first press's time.
		let mut held = once;
		let press = KeyPress::new(CMD, META);
		for at in [300.0, 700.0, 800.0] {
			held.interrupt(&press);
			held.arm(&press, at);
		}
		assert_eq!(release(&map, &held, &KeyPress::new(CMD, NONE), 820.0, |_| true).0, None);
	}

	/// A US keyboard's press of letter `c` (lowercase) with `mods` as the host
	/// reports them, typing the capital with ⇧.
	fn letter(c: char, mods: Modifiers) -> KeyPress {
		let (code, unshifted) = Key::Char(c).us_physical();
		let key = Key::Char(if mods.shift {
			c.to_ascii_uppercase()
		} else {
			c
		});
		KeyPress { key, mods, physical: stencil_ui::Physical { code, unshifted } }
	}

	/// `press` as a host delivers it to `app`: the key down, the character
	/// it types when nothing took it and no ⌘ or ⌃ is held, the key up.
	fn type_key(app: &mut Tern, press: &KeyPress) {
		let KeyPress { key, mods, physical } = press.clone();
		let down = InputEvent::KeyDown { key, mods, repeat: false, physical };
		if !Ui::handle_input(app, down)
			&& !mods.primary
			&& !mods.secondary
			&& let Key::Char(c) = key
		{
			Ui::handle_input(app, InputEvent::Text(c.to_string()));
		}
		Ui::handle_input(app, InputEvent::KeyUp { key, mods, physical });
		app.render();
	}

	/// A window on a PC keyboard (a Mac with Ctrl and ⌘ swapped reads keys
	/// as one) with `path`, a Markdown file, open rendered and focused: the
	/// window, the block and the keyboard.
	fn pc_markdown(
		dir: &std::path::Path,
		path: &std::path::Path,
	) -> (Tern, u64, stencil_termview::Keyboard) {
		use crate::view::file::{self, FileRef, Open, Where};
		let mut settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			swap_ctrl_cmd: true,
			..Default::default()
		};
		settings.files.markdown_rendered = true;
		let keyboard = settings.keyboard();
		assert!(keyboard.is_pc());
		let session = crate::session::Session::new(settings, dir.to_path_buf(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		apply(&mut app);
		let file = FileRef::local(dunce::canonicalize(path).expect("the file"));
		let block = file::open(&mut app, Open::new(file, Where::Default)).expect("a file block");
		let start = std::time::Instant::now();
		while file::load(&app, block) != Some(stencil_editor::Load::Ready)
			|| app.stage.file(block).is_none()
		{
			assert!(start.elapsed().as_secs() < 20, "the file never loaded");
			std::thread::sleep(std::time::Duration::from_millis(10));
			app.poll();
			app.render();
		}
		assert_eq!(
			(file::focused(&app), file_mode(&app, block)),
			(Some(block), Some(Mode::Rendered))
		);
		(app, block, keyboard)
	}

	/// Block `block`'s file view mode.
	fn file_mode(app: &Tern, block: u64) -> Option<Mode> {
		app.session
			.pane(block)
			.and_then(|p| p.file())
			.map(|b| b.mode)
	}

	/// On PC keyboards, and on a Mac with Ctrl and ⌘ swapped, kitty's paste
	/// key pastes in a rendered Markdown block instead of showing its
	/// source, Ctrl+E (⌘E as a view's chord) shows the source, and ⇧ with a
	/// letter types the capital.
	#[test]
	fn ctrl_shift_v_pastes_in_rendered_markdown_and_ctrl_e_shows_the_source() {
		use crate::view::file;
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("notes.md");
		std::fs::write(&path, "# Notes\n\nSome text.\n").expect("write");
		let (mut app, block, keyboard) = pc_markdown(dir.path(), &path);
		let mode = |app: &Tern| file_mode(app, block);
		// The host reports the PC's Ctrl key as `primary`.
		let ctrl =
			|shift: bool| Held { shift, ctrl: true, ..Held::default() }.modifiers(keyboard.keymap());
		let shift = mods(true, false, false, false);

		let capital = letter('v', shift);
		assert_eq!(resolve(&app, &capital), None);
		type_key(&mut app, &capital);
		assert_eq!(mode(&app), Some(Mode::Rendered));
		assert!(
			file::text(&app, block).is_some_and(|t| t.contains('V')),
			"{:?}",
			file::text(&app, block)
		);

		let paste = letter('v', ctrl(true));
		assert_eq!(resolve(&app, &paste), Some(Resolved::Run(Action::Edit(EditCommand::Paste))));
		type_key(&mut app, &paste);
		assert_eq!(mode(&app), Some(Mode::Rendered));
		assert_eq!(app.input.paste, Some(crate::view::Paste::Text));

		type_key(&mut app, &letter('e', ctrl(false)));
		assert_eq!(mode(&app), Some(Mode::Source));
	}

	/// On PC keyboards kitty's paste key over a terminal pastes into a
	/// focused text field (an omp popup's), not the pane's program.
	#[test]
	fn ctrl_shift_v_pastes_into_a_focused_field_over_a_terminal() {
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			swap_ctrl_cmd: true,
			..Default::default()
		};
		let keyboard = settings.keyboard();
		assert!(keyboard.is_pc());
		let dir = tempfile::tempdir().expect("tmp");
		let session = crate::session::Session::new(settings, dir.path().to_path_buf(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		apply(&mut app);
		app.render();
		let field = app.ui.create(Tag::Input);
		let body = app.ui.body();
		app.ui.append(body, field);
		app.render();
		app.ui.focus(field);
		assert_eq!(app.ui.focused(), Some(field));
		let ctrl = Held { shift: true, ctrl: true, ..Held::default() }.modifiers(keyboard.keymap());
		let paste = letter('v', ctrl);
		assert_eq!(resolve(&app, &paste), Some(Resolved::Run(Action::Edit(EditCommand::Paste))));
		type_key(&mut app, &paste);
		assert_eq!(app.input.paste, Some(crate::view::Paste::Text));
	}

	/// On PC keyboards Ctrl+S saves a Markdown block, as in every PC editor
	/// (Windows' and Linux's, and a Mac with Ctrl and ⌘ swapped), rendered
	/// or in source.
	#[test]
	fn ctrl_s_saves_a_markdown_file_on_pc_keyboards() {
		use crate::view::file;
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("notes.md");
		std::fs::write(&path, "# Notes\n\nSome text.\n").expect("write");
		let (mut app, block, keyboard) = pc_markdown(dir.path(), &path);
		let ctrl = Held { ctrl: true, ..Held::default() }.modifiers(keyboard.keymap());
		let ctrl_s = letter('s', ctrl);
		let on_disk = |want: char| std::fs::read_to_string(&path).expect("read").contains(want);
		let saved = |app: &mut Tern, want: char| {
			let start = std::time::Instant::now();
			while !on_disk(want) {
				assert!(start.elapsed().as_secs() < 20, "Ctrl+S never saved {want:?}");
				std::thread::sleep(std::time::Duration::from_millis(10));
				app.poll();
				app.render();
			}
		};
		for (letter_typed, toggle) in [('q', true), ('z', false)] {
			let capital = letter_typed.to_ascii_uppercase();
			type_key(&mut app, &letter(letter_typed, mods(true, false, false, false)));
			assert!(file::text(&app, block).is_some_and(|t| t.contains(capital)));
			assert!(!on_disk(capital), "nothing saves before Ctrl+S (auto-save is off)");
			assert_eq!(resolve(&app, &ctrl_s), Some(Resolved::Run(Action::Run(Command::Save))));
			type_key(&mut app, &ctrl_s);
			saved(&mut app, capital);
			if toggle {
				type_key(&mut app, &letter('e', ctrl));
				assert_eq!(file_mode(&app, block), Some(Mode::Source));
			}
		}
	}

	/// The first node at or under `node` whose class list holds `class`.
	fn find_class(ui: &Ui<Tern>, node: NodeId, class: &str) -> Option<NodeId> {
		if ui.has_class(node, class) {
			return Some(node);
		}
		ui.children(node)
			.iter()
			.find_map(|&child| find_class(ui, child, class))
	}

	/// The Markdown block's mode control segment tooltips on `settings`'
	/// keyboard, whose keymap the toggle key comes from: Ctrl+E where ⌘ is
	/// Ctrl (a Mac with `swap_ctrl_cmd`, Windows, Linux), ⌘E on Apple
	/// keyboards.
	#[test]
	fn the_mode_control_tooltip_shows_the_keymap_key() {
		let titles = |settings: crate::settings::Settings| {
			let dir = tempfile::tempdir().expect("tmp");
			let mut app =
				Tern::new(crate::session::Session::new(settings, dir.path().to_path_buf(), true));
			app.session.set_wake(stencil_thread::Wake::Noop);
			app.ui.set_viewport(1280.0, 800.0, 1.0);
			apply(&mut app);
			let parent = app.ui.body();
			let view = stencil_editor::FileView::mount(
				&mut app.ui,
				parent,
				1,
				stencil_code::Kind::Markdown,
				Mode::Rendered,
				true,
				stencil_thread::Wake::Noop,
			);
			let seg = find_class(&app.ui, view.root(), "mode-seg").expect("the mode control");
			app.ui
				.children(seg)
				.iter()
				.filter(|&&button| app.ui.has_class(button, "ico-seg"))
				.map(|&button| {
					app.ui
						.attr(button, "title")
						.and_then(|v| v.text())
						.map(std::borrow::Cow::into_owned)
						.expect("a tooltip")
				})
				.collect::<Vec<_>>()
		};

		let pc = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			swap_ctrl_cmd: true,
			..crate::settings::Settings::default()
		};
		assert!(pc.keyboard().is_pc());
		assert_eq!(titles(pc), ["Rendered  Ctrl+E", "Source  Ctrl+E"]);
		// A Mac's own keys.
		#[cfg(target_os = "macos")]
		{
			let apple = crate::settings::Settings {
				shell: String::from("/bin/sh"),
				..crate::settings::Settings::default()
			};
			assert!(!apple.keyboard().is_pc());
			assert_eq!(titles(apple), ["Rendered  ⌘E", "Source  ⌘E"]);
		}
	}

	/// With Settings open and focus outside it, Close block's key closes
	/// Settings and leaves the blocks alone; pressed again, it closes the
	/// focused block.
	#[test]
	fn close_block_key_closes_open_settings_before_any_block() {
		let dir = tempfile::tempdir().expect("tmp");
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			confirm_close: crate::settings::ConfirmClose::Never,
			..Default::default()
		};
		let keyboard = settings.keyboard();
		let mut app =
			Tern::new(crate::session::Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		apply(&mut app);
		app.session.split(crate::layout::Axis::Row);
		app.render();
		let close = if keyboard.is_pc() {
			let ctrl_shift = Held { shift: true, ctrl: true, ..Held::default() };
			letter('w', ctrl_shift.modifiers(keyboard.keymap()))
		} else {
			letter('w', META)
		};
		assert_eq!(resolve(&app, &close), Some(Resolved::Run(Action::Run(Command::ClosePane))));

		prefs::open(&mut app, None);
		app.ui.blur();
		app.render();
		assert!(prefs::is_open(&app) && !prefs::has_focus(&app));
		type_key(&mut app, &close);
		assert!(!prefs::is_open(&app));
		assert_eq!(app.session.panes.len(), 2);

		type_key(&mut app, &close);
		assert_eq!(app.session.panes.len(), 1);
	}

	/// ⌘[ ⌘] ⌘R (PCs: Alt+← Alt+→ Ctrl+R) go back, forward and reload in a
	/// focused browser block's page, as in Safari, and focus stays there; in
	/// a terminal ⌘[ (PCs: Ctrl+Shift+[) still steps to the previous block
	/// and ⌘R (PCs: Ctrl+R, the shell's history search) reaches the program.
	#[test]
	fn browser_keys_drive_the_page_and_leave_terminals_alone() {
		use stencil_webview::{WebDocument as _, WebNav};

		use crate::view::keymap::BrowserKey;

		let dir = tempfile::tempdir().expect("tmp");
		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let keyboard = settings.keyboard();
		let mut app =
			Tern::new(crate::session::Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		apply(&mut app);
		let shell = app.session.focus_id().expect("the shell block");
		let web = app
			.session
			.new_browser("https://example.com/", crate::session::file::Where::Beside);
		app.render();
		crate::view::browser::sync(&mut app);
		assert_eq!(app.session.focus_id(), Some(web));
		let (back, forward, reload, previous) = if keyboard.is_pc() {
			let alt = mods(false, false, true, false);
			let ctrl = Held { ctrl: true, ..Held::default() }.modifiers(keyboard.keymap());
			let ctrl_shift =
				Held { shift: true, ctrl: true, ..Held::default() }.modifiers(keyboard.keymap());
			(
				KeyPress::new(Key::Left, alt),
				KeyPress::new(Key::Right, alt),
				KeyPress::new(Key::Char('r'), ctrl),
				KeyPress::new(Key::Char('['), ctrl_shift),
			)
		} else {
			(
				KeyPress::new(Key::Char('['), META),
				KeyPress::new(Key::Char(']'), META),
				KeyPress::new(Key::Char('r'), META),
				KeyPress::new(Key::Char('['), META),
			)
		};

		let page = app.stage.web(web).expect("the block's view").page();
		app.ui.take_web_requests(page);
		for (press, key) in
			[(&back, BrowserKey::Back), (&forward, BrowserKey::Forward), (&reload, BrowserKey::Reload)]
		{
			let action = Action::Browser(key);
			assert_eq!(resolve(&app, press), Some(Resolved::Run(action.clone())), "{key:?}");
			run(&mut app, action);
		}
		assert_eq!(app.ui.take_web_requests(page).navs, [
			WebNav::Back,
			WebNav::Forward,
			WebNav::Reload
		]);
		assert_eq!(app.session.focus_id(), Some(web), "focus stays on the browser block");

		app.session.focus(shell);
		app.render();
		assert_eq!(app.session.focus_id(), Some(shell));
		assert_eq!(resolve(&app, &previous), Some(Resolved::Run(Action::Run(Command::PrevPane))));
		assert_eq!(resolve(&app, &reload), None, "⌘R / Ctrl+R is the program's in a terminal");
		if keyboard.is_pc() {
			assert_eq!(resolve(&app, &back), None, "Alt+← is the program's in a terminal");
		}
	}

	/// A browser block takes Chrome's tab keys once it has tabs; before,
	/// ⌘T / ⌘W (PCs Ctrl+T / Ctrl+Shift+W) stay a new Tern tab and closing
	/// the block, and ⌃⇧Tab the previous Tern tab.
	#[test]
	fn browser_tab_keys_take_over_only_in_a_block_with_tabs() {
		use stencil_kit::browser::{BrowserHost as _, TabEdit};

		use crate::view::keymap::BrowserKey;

		let dir = tempfile::tempdir().expect("tmp");
		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let keyboard = settings.keyboard();
		let mut app =
			Tern::new(crate::session::Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		apply(&mut app);
		let web = app
			.session
			.new_browser("https://a.example/", crate::session::file::Where::Beside);
		app.render();
		let held = |shift: bool, ctrl: bool, meta: bool| {
			Held { shift, ctrl, meta, ..Held::default() }.modifiers(keyboard.keymap())
		};
		// ⌘ on Apple keyboards, Ctrl on PCs.
		let shortcut = held(false, keyboard.is_pc(), !keyboard.is_pc());
		let new_tab = KeyPress::new(Key::Char('t'), shortcut);
		let close = KeyPress::new(Key::Char('w'), shortcut);
		let previous = KeyPress::new(Key::Tab, held(true, true, false));
		let next = KeyPress::new(Key::Tab, held(false, true, false));
		assert_eq!(
			resolve(&app, &previous),
			Some(Resolved::Run(Action::Run(Command::ShowPreviousTab)))
		);
		if !keyboard.is_pc() {
			assert_eq!(resolve(&app, &new_tab), Some(Resolved::Run(Action::Run(Command::NewTab))));
			assert_eq!(resolve(&app, &close), Some(Resolved::Run(Action::Run(Command::ClosePane))));
		}

		app.edit_tabs(web, TabEdit::New);
		let tabs = |app: &Tern| {
			app.session
				.pane(web)
				.and_then(crate::session::Pane::tabs)
				.cloned()
				.expect("tabs")
		};
		for (press, key) in [
			(&new_tab, BrowserKey::NewTab),
			(&close, BrowserKey::CloseTab),
			(&next, BrowserKey::NextTab),
			(&previous, BrowserKey::PrevTab),
		] {
			assert_eq!(resolve(&app, press), Some(Resolved::Run(Action::Browser(key))), "{key:?}");
		}
		run(&mut app, Action::Browser(BrowserKey::NewTab));
		assert_eq!(tabs(&app).len(), 3);
		run(&mut app, Action::Browser(BrowserKey::NextTab));
		assert_eq!(tabs(&app).shown_index(), 0, "the next after the last is the first");
		run(&mut app, Action::Browser(BrowserKey::PrevTab));
		run(&mut app, Action::Browser(BrowserKey::CloseTab));
		assert_eq!(tabs(&app).len(), 2);
		assert_eq!(app.session.focus_id(), Some(web), "the block stays");
	}

	/// Settings' and the palette's shortcuts toggle: open and focused they
	/// close; Settings open without focus takes focus first; another
	/// palette scope's shortcut switches scope instead of closing.
	#[test]
	fn settings_and_palette_shortcuts_toggle() {
		let dir = tempfile::tempdir().expect("tmp");
		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app =
			Tern::new(crate::session::Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		apply(&mut app);
		app.render();

		let settings = Action::Run(Command::Preferences);
		run(&mut app, settings.clone());
		app.render();
		assert!(prefs::is_open(&app) && prefs::has_focus(&app));
		run(&mut app, settings.clone());
		assert!(!prefs::is_open(&app), "second press closes");

		run(&mut app, settings.clone());
		app.ui.blur();
		app.render();
		assert!(prefs::is_open(&app) && !prefs::has_focus(&app));
		run(&mut app, settings.clone());
		app.render();
		assert!(prefs::is_open(&app) && prefs::has_focus(&app), "unfocused: focuses");
		run(&mut app, settings);
		assert!(!prefs::is_open(&app));

		run(&mut app, Action::Palette);
		app.render();
		assert!(palette::is_open(&app));
		run(&mut app, Action::Run(Command::SwitchSession));
		app.render();
		assert!(palette::is_open(&app), "another scope's key switches scope");
		assert_eq!(palette::scope(&app), palette::Scope::Sessions);
		run(&mut app, Action::Run(Command::SwitchSession));
		assert!(!palette::is_open(&app), "same scope's key closes");
	}

	#[test]
	fn numbers_show_while_left_option_alone_is_held() {
		let alt = mods(false, false, true, false);
		let chord = KeyPress::new;
		let option = OPTION;
		// macOS and the web report ⌥'s own flag after the change, Wayland
		// before it.
		assert!(numbers(false, &chord(option, alt), true));
		assert!(numbers(false, &chord(option, NONE), true));
		assert!(!numbers(true, &chord(option, NONE), false));
		assert!(!numbers(true, &chord(option, alt), false));
		// Picking a tab keeps them; typing without ⌥ hides them.
		assert!(numbers(true, &chord(Key::Char('2'), alt), true));
		assert!(numbers(true, &chord(Key::Char('2'), alt), false));
		assert!(!numbers(true, &chord(Key::Char('a'), NONE), true));
		assert!(
			!numbers(false, &chord(Key::Char('2'), alt), true),
			"only ⌥ pressed alone shows them"
		);
		// An ⌥ chord picking no tab hides them; AZERTY's digit keys type
		// letters but pick tabs by their place.
		assert!(!numbers(true, &chord(Key::Backspace, alt), true), "⌥⌫");
		assert!(!numbers(true, &chord(Key::Char('b'), alt), true), "⌥B");
		let azerty_2 = KeyPress {
			physical: Physical { code: Code::Digit2, unshifted: Some('é') },
			..chord(Key::Char('é'), alt)
		};
		assert!(numbers(true, &azerty_2, true));
		// Another modifier joining, before or after ⌥, hides them.
		assert!(!numbers(true, &chord(Key::Other(Code::ShiftLeft), alt), true), "⇧ down");
		assert!(!numbers(true, &chord(Key::Char('2'), mods(false, false, true, true)), true));
		assert!(!numbers(false, &chord(option, mods(true, false, true, false)), true));
		// The right Option types characters: no numbers.
		assert!(!numbers(false, &chord(Key::Other(Code::AltRight), alt), true));
	}

	#[test]
	fn option_types_by_layout_unless_set() {
		const GERMAN: Option<&str> = Some("com.apple.keylayout.German");
		const US: Option<&str> = Some("com.apple.keylayout.US");
		let left = mods(false, false, true, false);
		let right = Modifiers { alt_right: true, ..left };
		let apple = Keyboard::Apple;
		assert!(option_types_by(None, GERMAN, apple, left), "German ⌥7 types |");
		assert!(!option_types_by(None, US, apple, left), "U.S. ⌥7 picks tab 7");
		let set = Some(OptionAsAlt::Left);
		assert!(!option_types_by(set, GERMAN, apple, left), "left ⌥7 picks tab 7");
		assert!(option_types_by(set, GERMAN, apple, right), "right ⌥7 types |");
		assert!(!option_types_by(None, GERMAN, apple, NONE), "no ⌥ held");
		assert!(!option_types_by(None, GERMAN, Keyboard::Linux, left), "Alt is Alt off Apple");
		assert!(!option_types_by(None, None, apple, left), "no layout: left ⌥ is Alt");
		assert!(option_types_by(None, None, apple, right), "no layout: right ⌥ types");
	}

	#[test]
	fn overlay_registry_invariants() {
		assert!(!OVERLAYS.is_empty());
		assert_eq!(OVERLAYS[0].name, "account");
		assert_eq!(OVERLAYS[0].capture, KeyCapture::AllKeys);
		let mut seen = stencil_hash::HashSet::default();
		let mut max_tier = 0u8;
		for spec in OVERLAYS {
			assert!(!spec.name.is_empty(), "overlay name must be non-empty");
			assert!(seen.insert(spec.name), "duplicate overlay name: {}", spec.name);
			let tier = match spec.capture {
				KeyCapture::AllKeys => 0,
				KeyCapture::BlockBack => 1,
				KeyCapture::EscapeOnly | KeyCapture::OverStage => 2,
			};
			assert!(
				tier >= max_tier,
				"overlay `{}` ({:?}) appears after a lower-precedence tier",
				spec.name,
				spec.capture
			);
			max_tier = tier;
			if matches!(spec.capture, KeyCapture::EscapeOnly | KeyCapture::OverStage) {
				assert!(
					spec.dismiss.is_some(),
					"Esc-dismissed overlay `{}` must provide a dismiss fn",
					spec.name
				);
			}
			if spec.capture == KeyCapture::AllKeys {
				assert!(
					matches!(spec.capture, KeyCapture::AllKeys | KeyCapture::BlockBack),
					"AllKeys overlay `{}` must block Android back",
					spec.name
				);
			}
		}
	}

	#[test]
	fn overlay_registry_gates_and_dismisses_open_layers() {
		let dir = tempfile::tempdir().expect("tmp");
		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app =
			Tern::new(crate::session::Session::new(settings, dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		apply(&mut app);
		app.render();

		assert!(!local_keys(&app));
		assert!(!blocks_back(&app));

		palette::toggle_scope(&mut app, palette::Scope::All);
		app.render();
		assert_eq!(top_key_owner(&app).map(|s| s.name), Some("palette"));
		assert!(local_keys(&app));
		assert!(blocks_back(&app));
		assert!(dismiss_palette(&mut app));
		assert!(!local_keys(&app));

		crate::view::glass::open(&mut app, crate::view::glass::Knob::Opacity);
		app.render();
		assert_eq!(top_key_owner(&app).map(|s| s.name), Some("glass"));
		assert!(blocks_back(&app));
		type_key(&mut app, &KeyPress::new(Key::Escape, NONE));
		assert!(!crate::view::glass::is_open(&app));
		assert_eq!(top_key_owner(&app).map(|s| s.name), None);

		prefs::open(&mut app, None);
		find::open(&mut app);
		app.render();
		assert!(prefs::is_open(&app) && find::is_open(&app));
		assert!(dismiss_chrome(&mut app), "first Esc dismisses prefs ahead of find");
		assert!(!prefs::is_open(&app) && find::is_open(&app));
		assert!(dismiss_chrome(&mut app), "second Esc dismisses find");
		assert!(!find::is_open(&app));
	}

	/// Regression: tab and pane keys switched tabs and moved focus behind a
	/// glimpse (a review over the stage); they stand down until it closes,
	/// while the window's own keys still run.
	#[test]
	fn a_glimpse_holds_the_stage_keys_until_it_closes() {
		use crate::{
			layout::{Axis, Dir},
			session::{
				file::{FileRef, Open, Where},
				hosts,
			},
		};

		let dir = tempfile::tempdir().expect("tmp");
		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app =
			Tern::new(crate::session::Session::new(settings, dir.path().to_path_buf(), true));
		app.session.split(Axis::Row);
		let stage = [
			Action::Run(Command::NextTab),
			Action::Tab(0),
			Action::Focus(Dir::Left),
			Action::Resize(Dir::Left),
			Action::Run(Command::SplitRight),
			Action::Run(Command::CloseTab),
		];
		assert!(stage.iter().all(|a| applies(&app, a)));

		let file = FileRef { host: hosts::LOCAL, path: dir.path().join("one.rs") };
		app.session
			.open_file(&Open::new(file, Where::Glimpse))
			.expect("opens");
		assert!(over_stage(&app));
		for action in &stage {
			assert!(!applies(&app, action), "{action:?} reached the stage behind the glimpse");
		}
		assert!(applies(&app, &Action::Run(Command::NewTab)));
		assert!(applies(&app, &Action::Palette));

		assert!(dismiss_chrome(&mut app), "Esc closes the glimpse");
		assert!(!over_stage(&app));
		assert!(stage.iter().all(|a| applies(&app, a)));
	}
}
