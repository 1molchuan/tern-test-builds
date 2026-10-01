//! Global shortcuts and outside-press dismissal.
//!
//! Keys resolve through the keymap (`keymap`): the baked profile's
//! chords, all at once, with `settings.json`'s `keybinds` over them.
//! [`resolve`] picks the first of a key's actions that applies where focus
//! is. A focused grid hands every key that resolves to a Tern action to the
//! app ([`kept`], through `TermHost::grid_keeps`); everything else goes to
//! the program. A file view does the same ([`kept_in_file`], through
//! `EditorHost::keeps`) and runs the editor chords the key resolves to
//! ([`code_chord`], [`markdown_chord`]). What programs read (⇧↵, ⌃←/→,
//! Home/End) applies only while a grid has focus, Home/End only outside
//! full-screen programs so editors keep them. Text fields keep every key
//! without ⌘ or ⌃, so ⌥ chords (⌥1…9) type what Option makes there.
//!
//! The tables below are the defaults, as Apple keyboards press them. On
//! Windows and Linux (`keymap`) a ⌘ chord is Ctrl+Shift and a ⌃ chord
//! Ctrl (⌘D is Ctrl+Shift+D, ⌃⇧T Ctrl+Shift+T, ⌃← Ctrl+←), so plain Ctrl
//! chords reach the program; the Windows/Super key has no defaults.
//!
//! While ⌥ alone is held, the tab lists show each of the current session's
//! first nine tabs' numbers, the digits ⌥1…9 pick them with
//! ([`numbers`]); releasing ⌥, another modifier joining or the window
//! losing focus hides them.
//!
//! | keys | action |
//! |---|---|
//! | ⌃⇧P, ⌘K, ⇧⌘P | palette |
//! | ⌃⇧T, ⌘T | new tab (in the focused pane's directory; a shell or an agent, per Preferences › General) |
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
//! | ⌃⌘E / ⇧⌘E | show/hide Files, focus unchanged / toggle Files with focus (hidden: show and focus; shown: focus; focused: hide, focus back to the focused block) |
//! | With focus in Files: ↑↓ ⇧↑↓ ⌥↑↓ ⌘↑ ←→ ⌥←→ ⌘←→ Home End ⇞⇟ | move, extend, siblings, parent, fold, fold deep, collapse/expand all, first/last, page |
//! | … ⏎ ⌘↓ / ⌘⏎ / ⌥⌘⏎ / Space | open / open beside / open in a new tab / preview (focus stays) |
//! | … ⌥⏎ / ⇧⏎ / ⌘T | insert the paths into the focused block / `cd` it there / new tab there |
//! | … F2 / ⌘N / ⇧⌘N / ⌘⌫ / ⌘Z ⇧⌘Z | rename / new file / new folder / move to Trash / undo, redo the last file operation |
//! | … ⌘C ⌘X ⌘V / ⌥⌘C ⌥⇧⌘C / ⌥⌘R | copy, cut, paste files / copy absolute, relative paths / reveal in Finder |
//! | … ⌘A / ⌘F or / / ⇧⌘. / ⌘W / Esc / letters | select all / filter / hidden files / hide Files / one layer back / type-ahead |
//! | ⌃⌘L | next layout (rail, float, tiles, studio) |
//! | ⌃⌘T | change theme (the picker previews live; ↵ keeps, Esc restores) |
//! | ⇧↵ | sends `ESC CR` |
//! | ⌃← / ⌃→ | word left / right (`ESC b` / `ESC f`) |
//! | ↵ | restart an exited pane's shell |
//! | ⇧⌘I | needs-attention inbox (↑↓ select, ↵ go to the pane, ⌫ dismiss, ⌘⌫ clear all, Esc close) |
//! | ⌃⌥↓ / ⌃⌥↑ | tab peek / Mission Control, or back (open: ←→↑↓ select, ↵ open, Esc close) |
//! | ⇧⌘S | horizontal ↔ vertical tabs |
//! | ⌃⇧⇥ | show the previous tab (the last one shown; again: back) |
//! | ⇧⌘G | go to directory (a new tab there; ⌘↵ a split), or the newer find match while the find bar is open (in a code or hex view, its previous match) |
//! | ⌘P | insert a path at the cursor |
//! | ↑↓ ⌃P ⌃N ⇥ ⇧⇥ / ↵ → / Esc ⌃G / ⌃W | with the shell's Tab completions open (`complete`): move / accept / dismiss / clear the filter; ⌫ on an empty filter dismisses and erases on the line |
//! | ⌃⌘P, ⌃⌥⇧P | picture in picture: pop the focused split pane out over the block taking its place; on a focused picture in picture, return it to its split |
//! | ⌃⌥⌘P | hide every picture in picture of the tab against its edge, or show them |
//! | ⌥⇧⌘B | new browser picture in picture over the focused block |
//! | ⇧⌥⌘←↑→↓ / ⌃⌘←↑→↓ / ⇧⌘↵ on a focused picture in picture | move it to the next corner (at the side: stash it) / grow or shrink it 32px / expand it to its frame, or back |
//! | ⌥ held over a picture in picture | see-through and click-through while held |
//! | ⇧⌥⌘←↑→↓ | move the focused pane past its neighbour that way (or to that edge of the tab); the palette's Move pane to tab… moves it into another tab. With the mouse: drag a pane's grip |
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

use stencil_editor::{Mode, keys::Chord as CodeChord, markdown::keys::Chord as MarkdownChord};
use stencil_ui::{
	EditCommand, Event, EventKind, InputEvent, Key, KeyPress, Modifiers, NodeId, Shortcut, Tag, Ui,
};

use super::{
	Tern, commands, commands::Command, find, keymap, keymap::Action, menus, palette, prefs, tabbar,
};

/// The macOS key code of the left Option key (`kVK_Option`), which every
/// host reports its left Alt key as.
const OPTION: u16 = 0x3a;
/// The macOS key codes of the modifier keys: `kVK_RightCommand` to
/// `kVK_Function`.
const FIRST_MODIFIER: u16 = 0x36;
/// See [`FIRST_MODIFIER`].
const LAST_MODIFIER: u16 = 0x3f;

/// The action `press` runs where focus is now: the first keymap binding
/// that [`applies`] of the first of its chords bound
/// ([`Shortcut::pressed`]: physical key, typed character, unshifted
/// character). Text fields keep keys without ⌘ or ⌃ (a terminal's input
/// is no text field here), and the right Option types the layout's
/// characters (`[` on German ⌥5; `macos-option-as-alt = left`).
pub fn resolve(app: &Tern, press: &KeyPress) -> Option<Action> {
	let mods = press.mods;
	if mods.right_alt && !mods.ctrl && !mods.meta && matches!(press.key, Key::Char(_)) {
		return None;
	}
	if !mods.meta && !mods.ctrl && app.ui.focused().is_some_and(|n| is_field(app, n)) {
		return None;
	}
	let keymap = keymap::current();
	Shortcut::pressed(press)
		.find_map(|chord| keymap.get(&chord).iter().find(|a| applies(app, a)).cloned())
}

/// Whether Tern runs `action` itself (the views run editor chords).
const fn is_tern(action: &Action) -> bool {
	!matches!(action, Action::Code(_) | Action::Markdown(_))
}

/// Whether `action` applies where focus is: editor chords in their views,
/// file commands in file blocks, the chords that act on a terminal's
/// content outside browser pages and file views, text editing where text
/// is focused, find steps while the find bar is open, and what programs
/// read (`text:`, Home/End) in a terminal.
fn applies(app: &Tern, action: &Action) -> bool {
	let browser = super::browser::focused(app);
	let file = super::file::focused(app).and_then(|id| app.session.pane(id)?.file().map(|b| b.mode));
	let grid = app
		.ui
		.focused()
		.is_some_and(|n| app.ui.has_class(n, "tv-input"));
	match action {
		Action::Code(_) => file.is_some_and(|m| m.is_code() || m == Mode::Hex),
		Action::Markdown(_) => file == Some(Mode::Rendered),
		Action::Edit(command) => {
			(!browser
				&& !grid && app
				.ui
				.focused()
				.is_some_and(|n| is_field(app, n) || app.ui.edit_context(n).is_some()))
				|| super::composer::accepts(app, stencil_surface::EditOp::Command(*command))
		},
		// Only while a closed note's Undo toast is up; else ⌘Z stays the
		// focused view's (the editor's undo).
		Action::Run(Command::ReopenNote) => super::file::note_undo_pending(app),
		Action::Run(Command::FocusAddress) => browser || file.is_some(),
		Action::Run(Command::Save | Command::SaveAs | Command::Revert | Command::GoToLine) => {
			file.is_some_and(Mode::is_text)
		},
		Action::Run(Command::ToggleSource) => matches!(file, Some(Mode::Rendered | Mode::Source)),
		Action::Run(Command::ToggleWrap) => file.is_some_and(Mode::is_code),
		Action::Run(Command::NextChange | Command::PrevChange) => file.is_some(),
		Action::Run(Command::InsertPath) => file.is_none_or(Mode::is_text) && !browser,
		// Images zoom with the font size keys.
		Action::Run(Command::FontUp | Command::FontDown | Command::FontReset) => {
			file != Some(Mode::Image)
		},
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
		) => !browser && file.is_none(),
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

/// Whether a focused grid hands `press` to the app (`TermHost::grid_keeps`).
pub fn kept(app: &Tern, press: &KeyPress) -> bool {
	resolve(app, press).is_some_and(|a| is_tern(&a))
}

/// Whether a focused file view hands `press` to the app
/// (`EditorHost::keeps`).
pub fn kept_in_file(app: &Tern, press: &KeyPress) -> bool {
	kept(app, press)
}

/// The code or hex view chord `press` runs (`EditorHost::chord`).
pub fn code_chord(app: &Tern, press: &KeyPress) -> Option<CodeChord> {
	match resolve(app, press)? {
		Action::Code(chord) => Some(chord),
		_ => None,
	}
}

/// The rendered Markdown chord `press` runs (`EditorHost::markdown_chord`).
pub fn markdown_chord(app: &Tern, press: &KeyPress) -> Option<MarkdownChord> {
	match resolve(app, press)? {
		Action::Markdown(chord) => Some(chord),
		_ => None,
	}
}

/// Puts `settings.json`'s `keybinds` in effect and rebuilds the menu bar,
/// which shows them; entries that do not parse raise an error toast.
pub fn apply(app: &mut Tern) {
	let errors = keymap::apply(&app.session.settings.keybinds);
	app.bar.set_bar(super::window::menu_bar(app));
	if let Some(first) = errors.first() {
		let more = match errors.len() {
			1 => String::new(),
			n => format!(" (and {} more)", n - 1),
		};
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Some keybinds were left out",
			&format!("{first}{more}"),
		);
	}
}

/// Puts the keymap in effect and installs the document-level key and press
/// handlers.
pub fn install(app: &mut Tern) {
	apply(app);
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
	super::complete::press_outside(app, ev.target);
}

/// The document keydown listener.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	let key = press.key.clone();
	// The closed-beta gate keeps every shortcut from the window behind it.
	if super::gate::is_shown(app) {
		return;
	}
	super::termlinks::modifiers(app, ev.mods);
	let shown = tabbar::numbers(app);
	tabbar::show_numbers(app, numbers(shown, &key, ev.mods, true));
	if matches!(key, Key::Other(OPTION)) {
		super::pip::option(app, true);
	}
	if palette::is_open(app)
		|| super::theme_picker::is_open(app)
		|| super::picker::is_open(app)
		|| super::complete::is_open(app)
	{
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
	let handled = prefs::key(app, &key, m)
		|| super::composer::key(app, &key, m)
		|| match resolve(app, &press) {
			Some(action) if is_tern(&action) => {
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

/// Whether `node` is a text field (a terminal's input is not one here).
fn is_field(app: &Tern, node: NodeId) -> bool {
	app.ui.contains(node)
		&& matches!(app.ui.node(node).tag(), Some(Tag::Input | Tag::Textarea))
		&& !app.ui.has_class(node, "tv-input")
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
				term.write(&bytes);
			}
			app.render();
		},
		// The window reads the clipboard (`Doc::sync`).
		Action::Edit(EditCommand::Paste) => app.paste = Some(super::Paste::Text),
		Action::Edit(command) => {
			if !super::composer::run(app, command) {
				Ui::handle_input(app, |app| &mut app.ui, InputEvent::Command(command));
			}
		},
		Action::Code(_) | Action::Markdown(_) => {},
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
/// "Copied" chip. False when nothing is selected.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let Tern { ui, session, stage, .. } = app;
	let term = session.pane(id).and_then(|p| p.term.as_ref());
	stage.grid_mut(id).is_some_and(|grid| grid.copy(ui, term))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Modifiers from flags: ⇧ ⌃ ⌥ ⌘.
	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	const fn mods(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
		Modifiers { shift, ctrl, alt, meta, right_alt: false }
	}

	const NONE: Modifiers = mods(false, false, false, false);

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
}
