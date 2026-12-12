//! Keyboard focus and what keys and text typed into the grid do: the input's
//! `keydown` ([`keydown`]) and `input` handlers.
//!
//! Input the host holds back from a program not ready for it
//! ([`TermHost::grid_holds`]: Tern's agent still starting) stays in the grid
//! in typing order ([`Held`]), and everything typed after it too, so nothing
//! overtakes it. The text draws at the cursor as an IME composition does.
//! It goes to the program as it would have, keys encoded as the program
//! reads them by then, once the host lets each go ([`release_ready`]), or
//! all of it ahead of input that would overtake it ([`release_held`]: a
//! paste, the keys a terminal turns into signals). Ctrl+C and Ctrl+D
//! discard it instead and go on themselves, as at a prompt: the line they
//! interrupt or end is the one held.

use std::mem;

use super::*;

impl Grid {
	/// Whether the grid's input has keyboard focus.
	pub fn focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.focused() == Some(self.typing.input)
	}

	/// Makes the grid one that never takes keyboard focus (a press leaves
	/// focus where it is) nor reports focus changes to its program: keys
	/// for its program reach it some other way (Tern's overlays over a tmux
	/// client, whose keys go to the client).
	pub const fn set_keyless(&mut self, on: bool) {
		self.typing.keyless = on;
	}

	/// Gives the grid keyboard focus (none for a keyless grid,
	/// [`Grid::set_keyless`]).
	pub fn focus<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.typing.keyless {
			return;
		}
		if ui.focused() != Some(self.typing.input) {
			ui.focus(self.typing.input);
		}
		self.cursor.epoch = ui.now;
	}

	/// Marks the composer as one whose sends are answered away from the live
	/// end, such as follow-ups to a side question's note in the transcript:
	/// a plain Return in it keeps the view where it is.
	pub const fn set_composer_stays(&mut self, on: bool) {
		self.editor.stays = on;
	}

	/// Marks the program's keys as kept for what its surface draws, no
	/// editor focused (an ask walking its options): keys move what shows
	/// there, so they keep the view where it is ([`Grid::follows_typing`]).
	pub const fn set_keys_held(&mut self, on: bool) {
		self.editor.held = on;
	}

	/// Whether keys or text the user sends the program tail-lock the view,
	/// so the prompt and what was typed show, as in every terminal: not
	/// while a surface editor or what the surface draws has the keys
	/// ([`Grid::set_keys_held`]). The docked composer is always in view, and
	/// only `sending` from it (a plain Return) follows, as in a chat, unless
	/// its sends are answered elsewhere ([`Grid::set_composer_stays`]); a
	/// field in a block keeps the view on it.
	const fn follows_typing(&self, sending: bool) -> bool {
		self.editor.field.is_none()
			&& !self.editor.held
			&& (!self.editor.composer || (sending && !self.editor.stays))
	}

	/// Sends keys or text the user typed (`sending`: a plain Return) to the
	/// program through `send`: the view follows the live end
	/// ([`Grid::follows_typing`]), or keeps its place, taking back the
	/// terminal's return to the live end for any input
	/// ([`Terminal::write`]), and scrolls a field's caret scrolled out of
	/// view back into it.
	fn send_typed<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		term: &mut Terminal,
		sending: bool,
		send: impl FnOnce(&mut Terminal),
	) {
		if self.follows_typing(sending) {
			self.follow();
			send(term);
			return;
		}
		let was = i64::try_from(term.screen().display_offset()).unwrap_or(0);
		send(term);
		let offset = i64::try_from(term.screen().display_offset()).unwrap_or(0);
		if was != offset {
			term.scroll(i32::try_from(was - offset).unwrap_or(0));
		}
		self.reveal_field(ui, term);
	}

	/// Back to the live end for text the host sends the program for the
	/// user (a paste, dropped or picked paths), as typing goes: the view
	/// stays put while the docked composer has the keys.
	pub fn show_input<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		if !self.editor.composer {
			self.scroll_to_end(ui, term);
		}
	}

	/// Sends `bytes` the host's keymap binds to a key the user pressed (Tern's
	/// `text:` bindings: ⌘⌫ as `^U`), as a typed key goes: the view follows
	/// the live end ([`Grid::send_typed`]), the echo predictor takes them as
	/// a keystroke it can't guess, and the cursor stops blinking.
	pub fn type_bytes<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal, bytes: &[u8]) {
		self
			.typing
			.predict
			.key(predict::Stroke::Other, term.screen(), ui.now);
		self.send_typed(ui, term, false, |term| term.write(bytes));
		self.cursor.epoch = ui.now;
		self.draw(ui, term);
		self.blink(ui, false);
	}

	/// Sets the link to a far-away program for predictive local echo
	/// ([`predict`]); `None` (a local program) turns it off.
	pub fn set_echo(&mut self, echo: Option<predict::Echo>) {
		self.typing.predict.set_echo(echo);
	}

	/// Whether the grid holds typing for its program ([`release_held`]).
	pub const fn holds(&self) -> bool {
		!self.typing.held.is_empty()
	}

	/// The held typing drawn at the cursor: the text typed since the last
	/// held Return, ⌫ erasing as it goes (other keys draw nothing).
	pub(crate) fn held_line(&self) -> String {
		let held = &self.typing.held;
		let start = held
			.iter()
			.rposition(|h| matches!(h, Held::Key { key: TermKey::Enter, .. }))
			.map_or(0, |at| at + 1);
		let mut line = String::new();
		for h in held.range(start..) {
			match h {
				Held::Text(text) => line.push_str(text),
				Held::Key { key: TermKey::Backspace, .. } => {
					let last = xutf::graphemes_str(&line).next_back().map_or(0, str::len);
					line.truncate(line.len() - last);
				},
				Held::Key { .. } => {},
			}
		}
		line
	}
}

/// Typing a grid holds for its program ([`TermHost::grid_holds`]).
#[derive(Clone, Debug)]
pub enum Held {
	/// Text typed or committed by an input method.
	Text(String),
	/// A key, encoded for the program as it reads keys once released.
	Key {
		/// The key.
		key:  TermKey,
		/// Its modifiers.
		mods: Mods,
		/// The US key at its position ([`send_key`]).
		base: Option<char>,
	},
}

impl Held {
	/// What it is to the host as it goes ([`TermHost::grid_sending`]).
	const fn sending(&self) -> Sending<'_> {
		match self {
			Self::Text(text) => Sending::Text(text.as_str()),
			Self::Key { key, mods, .. } => Sending::Key(*key, *mods),
		}
	}
}

/// Whether a terminal turns `key` with `mods` into a signal or end of input
/// (Ctrl+C, Ctrl+D, Ctrl+Z, Ctrl+\): never held, so a program that never
/// starts can still be stopped.
fn signals(key: TermKey, mods: Mods) -> bool {
	mods == Mods::CTRL && matches!(key, TermKey::Char('c' | 'd' | 'z' | '\\'))
}

/// Takes `input` (a key's US key `base`) for grid `id`'s program before it
/// goes: holds it while the grid holds anything (so it never overtakes what
/// waits) or the host holds it ([`TermHost::grid_holds`]). Ctrl+C and
/// Ctrl+D discard held typing and go on (the line they would interrupt or
/// end is the one held). A paste and the other keys that signal go on,
/// after what was held ([`release_held`]). True when it does not go on now.
fn hold<A: TermHost>(app: &mut A, id: u64, input: Sending<'_>, base: Option<char>) -> bool {
	let holding = app.grid(id).is_some_and(|g| g.grid.holds());
	match input {
		Sending::Key(TermKey::Char('c' | 'd'), Mods::CTRL) => {
			if holding {
				if let Some(GridMut { grid, .. }) = app.grid(id) {
					grid.typing.held.clear();
				}
				show_held(app, id);
			}
			return false;
		},
		Sending::Key(key, mods) if signals(key, mods) => {
			release_held(app, id);
			return false;
		},
		Sending::Paste(_) => {
			release_held(app, id);
			return false;
		},
		Sending::Text(_) | Sending::Key(..) => {},
	}
	if !holding && !app.grid_holds(id, input) {
		return false;
	}
	let Some(GridMut { grid, .. }) = app.grid(id) else {
		return false;
	};
	let held = &mut grid.typing.held;
	match input {
		Sending::Text(text) => match held.back_mut() {
			Some(Held::Text(line)) => line.push_str(text),
			_ => held.push_back(Held::Text(text.to_owned())),
		},
		Sending::Key(key, mods) => held.push_back(Held::Key { key, mods, base }),
		Sending::Paste(_) => {},
	}
	true
}

/// Draws grid `id` after its held typing changed ([`hold`]): the text shows
/// at the cursor.
fn show_held<A: TermHost>(app: &mut A, id: u64) {
	if let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) {
		grid.cursor.epoch = ui.now;
		grid.draw(ui, term);
		grid.blink(ui, false);
	}
	app.grid_typed(id);
}

/// Sends `held` to grid `id`'s program as it would have gone when typed:
/// through [`TermHost::grid_sending`], keys encoded as the program reads
/// them now; false when the program is gone.
fn send_held<A: TermHost>(app: &mut A, id: u64, held: &Held) -> bool {
	app.grid_sending(id, held.sending());
	let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
		return false;
	};
	match held {
		Held::Text(text) => grid.send_typed(ui, term, false, |term| term.write(text.as_bytes())),
		&Held::Key { key, mods, base } => {
			let sending = key == TermKey::Enter && mods == Mods::EMPTY;
			grid.send_typed(ui, term, sending, |term| send_key(term, key, mods, base));
		},
	}
	true
}

/// Redraws grid `id` after held typing went to its program: what is left
/// shows at the cursor, and the echo predictor guesses nothing of it.
fn sent_held<A: TermHost>(app: &mut A, id: u64) {
	if let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) {
		grid
			.typing
			.predict
			.key(predict::Stroke::Other, term.screen(), ui.now);
		grid.draw(ui, term);
	}
}

/// Sends grid `id`'s program the held typing the host lets go.
///
/// [`TermHost::grid_holds`] is asked of each, oldest first, up to the first
/// it still holds. Hosts call it when what they wait on may have come
/// (Tern: after every frame).
pub fn release_ready<A: TermHost>(app: &mut A, id: u64) {
	let mut sent = false;
	while let Some(first) = app
		.grid(id)
		.and_then(|g| g.grid.typing.held.front().cloned())
	{
		if app.grid_holds(id, first.sending()) {
			break;
		}
		if let Some(GridMut { grid, .. }) = app.grid(id) {
			grid.typing.held.pop_front();
		}
		sent = true;
		if !send_held(app, id, &first) {
			return;
		}
	}
	if sent {
		sent_held(app, id);
	}
}

/// Sends grid `id`'s program all the typing it held, in typing order.
///
/// Whether or not the host still holds it: ahead of input that would
/// overtake it, such as a paste or a keybind's bytes the host sends itself.
pub fn release_held<A: TermHost>(app: &mut A, id: u64) {
	let held = match app.grid(id) {
		Some(GridMut { grid, .. }) if grid.holds() => mem::take(&mut grid.typing.held),
		_ => return,
	};
	for h in &held {
		if !send_held(app, id, h) {
			return;
		}
	}
	sent_held(app, id);
}

/// The input's keydown: sends terminal keys (consuming them so the app's
/// shortcuts don't fire), copies on ⌘C (Ctrl+Shift+C on PCs) and leaves text
/// to the text input.
///
/// Without a running program every key is left to the app.
///
/// A host whose own control inside a surface holds the keyboard over grid
/// `id` (Tern's chat tray) passes the keys it leaves through here: a key
/// that went to the program, or to the text input, comes back stopped, and
/// the host gives the input the keyboard back for what follows.
pub fn keydown<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(pressed) = ev.key_press() else {
		return;
	};
	if app.grid_keeps(&pressed) {
		return;
	}
	let pages = app.grid_pages(id);
	let press = {
		let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
			return;
		};
		let composing = ui.node(grid.typing.input).input().preedit().is_some();
		let option = grid.options.option_as_alt.unwrap_or_else(|| {
			if ev.mods.alt {
				OptionAsAlt::for_layout(
					ui.host_config()
						.caps
						.keyboard_layout
						.map(Atom::text)
						.as_deref(),
				)
			} else {
				OptionAsAlt::Off
			}
		});
		let kitty = term.screen().key_flags() != 0;
		let press = press(grid.options.keyboard, &pressed, composing, option, kitty);
		if pages || term.screen().at_prompt() {
			page_scrollback(press)
		} else {
			press
		}
	};
	if let Press::Send(key, mods) = press {
		if hold(app, id, Sending::Key(key, mods), pressed.us_char()) {
			ev.prevent();
			ev.stop();
			show_held(app, id);
			return;
		}
		app.grid_sending(id, Sending::Key(key, mods));
	}
	let Some(GridMut { ui, grid, mut term }) = app.grid(id) else {
		return;
	};
	let typed = !matches!(press, Press::Copy);
	match press {
		Press::App => return,
		Press::Text => {
			ev.stop();
			return;
		},
		Press::Copy => {
			if !grid.copy(ui, term.as_deref()) {
				return;
			}
		},
		Press::Send(key, mods) => {
			if let Some(term) = term.as_deref_mut() {
				grid
					.typing
					.predict
					.key(stroke(key, mods), term.screen(), ui.now);
				// A plain Return follows the live end even from the
				// composer: sending brings the reply into view, like a chat.
				let sending = key == TermKey::Enter && mods == Mods::EMPTY;
				let base = pressed.us_char();
				grid.send_typed(ui, term, sending, |term| send_key(term, key, mods, base));
			}
		},
		Press::Page(dir) => {
			if let Some(term) = term.as_deref_mut() {
				let screen = term.screen();
				if screen.alt_screen() {
					let code = if dir > 0 {
						TermKey::PageUp
					} else {
						TermKey::PageDown
					};
					send_key(term, code, Mods::SHIFT, None);
				} else {
					let page = i32::from(screen.rows().saturating_sub(1).max(1));
					grid.scroll_by(ui, term, dir * page);
				}
			}
		},
	}
	ev.prevent();
	ev.stop();
	grid.cursor.epoch = ui.now;
	if let Some(term) = term {
		grid.draw(ui, term);
	}
	grid.blink(ui, false);
	if typed {
		app.grid_typed(id);
	}
}

/// Whether text the input committed goes to the program as a paste
/// ([`TermHost::grid_paste`]) rather than as typed: several characters
/// holding a line break or another control character, which a program
/// could run as keys. Anything else is typing, an input method's committed
/// word or dictated sentence too, written at once and so in order with the
/// keys around it: a paste may reach the program later (one that reads
/// pastes itself asks for the text first), and a space typed after a word
/// would land before it.
pub fn commits_as_paste(text: &str) -> bool {
	let mut chars = text.chars();
	chars.next().is_some() && chars.next().is_some() && text.contains(char::is_control)
}

/// The input's `input`: writes what the text input committed (typed text
/// as is, several characters with a line break or control character as a
/// paste, [`commits_as_paste`]) and empties it.
pub fn input<A: TermHost>(app: &mut A, id: u64, ev: &Event) {
	let text = {
		let Some(GridMut { ui, .. }) = app.grid(id) else {
			return;
		};
		let text = ui.input_value(ev.target).to_owned();
		if text.is_empty() {
			return;
		}
		ui.set_input_value(ev.target, "");
		text
	};
	let sending = if commits_as_paste(&text) {
		Sending::Paste(&text)
	} else {
		Sending::Text(&text)
	};
	// Before the host's own editing: text typed while something is held
	// waits behind it.
	if hold(app, id, sending, None) {
		show_held(app, id);
		return;
	}
	if app.grid_text(id, &text) {
		return;
	}
	app.grid_sending(id, sending);
	let pasted = {
		let Some(GridMut { ui, grid, term }) = app.grid(id) else {
			return;
		};
		grid.cursor.epoch = ui.now;
		let mut pasted = false;
		if let Some(term) = term {
			let mut chars = text.chars();
			let typed = match (chars.next(), chars.next()) {
				(Some(ch), None) => predict::Stroke::Char(ch),
				_ => predict::Stroke::Other,
			};
			grid.typing.predict.key(typed, term.screen(), ui.now);
			if commits_as_paste(&text) {
				pasted = true;
			} else {
				grid.send_typed(ui, term, false, |term| term.write(text.as_bytes()));
				grid.draw(ui, term);
			}
		}
		grid.blink(ui, false);
		pasted
	};
	if pasted {
		app.grid_paste(id, &text);
		if let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) {
			grid.draw(ui, term);
		}
	}
	app.grid_typed(id);
}

/// What a key sent to the program means to the echo predictor.
const fn stroke(key: TermKey, mods: Mods) -> predict::Stroke {
	if !mods.is_empty() {
		return predict::Stroke::Other;
	}
	match key {
		TermKey::Backspace => predict::Stroke::Backspace,
		TermKey::Left => predict::Stroke::Left,
		TermKey::Right => predict::Stroke::Right,
		TermKey::Enter => predict::Stroke::Enter,
		_ => predict::Stroke::Other,
	}
}
