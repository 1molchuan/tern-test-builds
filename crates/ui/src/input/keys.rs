//! Keyboard: key events to the focused element (or body), their default
//! actions (Tab navigation, button activation, a line break in a textarea,
//! copying the document selection), and routing of committed text, IME
//! composition and editing commands to the focused edit context (as
//! [`super::EventKind::BeforeInput`]) or text field.

use super::{
	BeforeInput, EditCommand, Event, EventKind, Key, KeyPress, Modifiers, Physical, Preedit, UiOf,
	assist, dispatch::dispatch, edit, field, focus, select,
};
use crate::{Document, NodeId, Tag};

/// The focused `<button>`, if any.
fn focused_button(doc: &Document) -> Option<NodeId> {
	doc.focused()
		.filter(|&n| doc.node(n).tag() == Some(Tag::Button))
}

/// A key event of `kind` at the focused element (or body).
fn key_event(doc: &Document, kind: EventKind, key: &Key, mods: Modifiers) -> Event {
	let mut event = Event::new(kind, doc.focused().unwrap_or_else(|| doc.body()));
	event.key = Some(*key);
	event.mods = mods;
	event
}

/// Activates `button` from the keyboard (a Click with `clicks == 0`).
fn activate<A: 'static>(app: &mut A, ui_of: UiOf<A>, button: NodeId) {
	dispatch(app, ui_of, &mut Event::new(EventKind::Click, button));
}

/// Whether the focused edit context's or field's IME composition is open.
fn composing(doc: &Document) -> bool {
	focus::edit_context(doc).is_some_and(|node| edit::composing(doc, node))
		|| focus::focused_field(doc).is_some_and(|node| doc.node(node).input.preedit.is_some())
}

/// Key pressed. Consumed when a handler prevented it or a default action ran;
/// with a text field or an edit context focused, handlers that do not
/// prevent leave the key to the host's text input (so typing still reaches
/// it). While a native view has the keyboard
/// ([`NativeSlot::keyboard`](crate::NativeSlot::keyboard)) they leave it to
/// the view and the menu bar (⌘C copies a page's selection), and no
/// default action runs. While the focused field's or edit context's IME
/// composition is open, keys without ⌘ or ⌃ belong to the IME and are not
/// dispatched: the IME may still pass the key back ([`command`]).
pub(super) fn down<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	key: Key,
	mods: Modifiers,
	physical: Physical,
) -> bool {
	let doc: &mut Document = ui_of(app);
	focus::key_pressed(doc, mods.ctrl, mods.alt, mods.meta);
	let press = KeyPress { key, mods, physical };
	if composing(doc) && !mods.primary && !mods.secondary {
		doc.input.ime_key = Some(press);
		return false;
	}
	pressed(app, ui_of, press)
}

/// Dispatches key press `press` and runs its default action ([`down`]).
fn pressed<A: 'static>(app: &mut A, ui_of: UiOf<A>, press: KeyPress) -> bool {
	let mods = press.mods;
	let doc: &mut Document = ui_of(app);
	let editing = focus::edit_context(doc);
	let mut event = key_event(doc, EventKind::KeyDown, &press.key, mods);
	event.physical = press.physical;
	let ran = dispatch(app, ui_of, &mut event);
	if event.is_prevented() {
		return true;
	}
	let doc: &mut Document = ui_of(app);
	if doc.native_keyboard() {
		return false;
	}
	// The handlers may have moved focus.
	let editing = editing.filter(|&node| doc.focused() == Some(node));
	let focused = focus::focused_field(doc);
	let in_field = focused.is_some() || editing.is_some();
	let plain = !mods.primary && !mods.secondary && !mods.alt;
	// An editable multi-line context takes Tab as text (`insertTab:`).
	let tab_is_text = editing.is_some_and(|node| edit::takes_tab(doc, node));
	let button = focused_button(doc).filter(|_| plain);
	let textarea = focused.filter(|&n| plain && doc.node(n).tag() == Some(Tag::Textarea));
	// ⌘C copies on any layout: a non-Latin letter reads as its US key.
	let default = match press.latin_key() {
		Key::Tab if plain && !tab_is_text => focus::move_focus(doc, !mods.shift),
		Key::Enter if textarea.is_some() => {
			textarea.is_some_and(|node| field::command(doc, node, EditCommand::InsertNewline))
		},
		Key::Enter if let Some(button) = button => {
			activate(app, ui_of, button);
			true
		},
		// Space activates on release; swallow the press.
		Key::Space if button.is_some() => true,
		Key::Char('c') if mods.primary && !in_field => select::copy(doc),
		_ => false,
	};
	default || (ran && !in_field)
}

/// Key released; Space activates a focused button.
pub(super) fn up<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	key: Key,
	mods: Modifiers,
	physical: Physical,
) -> bool {
	let mut event = key_event(ui_of(app), EventKind::KeyUp, &key, mods);
	event.physical = physical;
	let ran = dispatch(app, ui_of, &mut event);
	if event.is_prevented() {
		return true;
	}
	let plain = !mods.primary && !mods.secondary && !mods.alt;
	if key == Key::Space
		&& plain
		&& let Some(button) = focused_button(ui_of(app))
	{
		activate(app, ui_of, button);
		return true;
	}
	ran
}

/// Committed (IME or typed) or pasted text for the focused edit context or
/// field.
pub(super) fn text<A: 'static>(app: &mut A, ui_of: UiOf<A>, text: String, paste: bool) -> bool {
	let doc: &mut Document = ui_of(app);
	if let Some(node) = focus::edit_context(doc) {
		let input = if paste {
			BeforeInput::Paste(text)
		} else {
			BeforeInput::Insert(text)
		};
		edit::deliver(app, ui_of, node, input);
		return true;
	}
	let Some(node) = focus::focused_field(doc) else {
		return false;
	};
	if !paste && doc.node(node).input.overwrite {
		field::overwrite(doc, node, &text);
		return true;
	}
	let group = if paste {
		field::Group::None
	} else {
		field::Group::Typing
	};
	field::insert(doc, node, &text, group);
	true
}

/// IME marked text for the focused edit context or field.
pub(super) fn preedit<A: 'static>(app: &mut A, ui_of: UiOf<A>, preedit: Preedit) -> bool {
	let doc: &mut Document = ui_of(app);
	if let Some(node) = focus::edit_context(doc) {
		let Preedit { text, cursor } = preedit;
		edit::deliver(app, ui_of, node, BeforeInput::Preedit { text, cursor });
		return true;
	}
	let Some(node) = focus::focused_field(doc) else {
		return false;
	};
	field::compose(doc, node, preedit.text, preedit.cursor);
	true
}

/// An editing command: to the focused edit context (Copy copies the
/// document selection unless its handler prevents it) or field, else Copy
/// copies the document selection. Paste is the host's to answer with
/// clipboard text ([`super::InputEvent::Paste`]).
///
/// An input method that ends its composition on a key may pass the key on
/// as its key binding's command (macOS Hangul input methods commit on Enter,
/// Tab, Escape or an arrow, then send `insertNewline:` …): handlers get
/// that key press first, now that nothing composes, as if it went down now,
/// so a terminal sends Return and a form submits. The command applies only
/// when they leave the key.
pub(super) fn command<A: 'static>(app: &mut A, ui_of: UiOf<A>, command: EditCommand) -> bool {
	let doc: &mut Document = ui_of(app);
	if let Some(press) = doc.input.ime_key.take()
		&& !composing(doc)
		&& pressed(app, ui_of, press)
	{
		return true;
	}
	let doc: &mut Document = ui_of(app);
	if let Some(node) = focus::edit_context(doc) {
		if command == EditCommand::Paste {
			return false;
		}
		let event = edit::deliver(app, ui_of, node, BeforeInput::Command(command));
		return event.is_prevented() || (command == EditCommand::Copy && select::copy(ui_of(app)));
	}
	let menu_field = doc.input.menu_field.take();
	match focus::focused_field(doc) {
		// Select All from the field's edit menu shows it again over the
		// selected value, offering Copy and Cut.
		Some(node) if command == EditCommand::SelectAll && menu_field == Some(node) => {
			let ran = field::command(doc, node, command);
			let r = doc.rect_now(node);
			assist::field_menu(doc, node, [r.x, r.y, r.w, r.h]);
			ran
		},
		// A field that keeps the keys while text outside it is selected (a
		// terminal's hidden input under its selected transcript) copies
		// that text when nothing in it is selected.
		Some(node) => {
			field::command(doc, node, command) || (command == EditCommand::Copy && select::copy(doc))
		},
		None => command == EditCommand::Copy && select::copy(doc),
	}
}
