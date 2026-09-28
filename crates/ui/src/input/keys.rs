//! Keyboard: key events to the focused element (or body), their default
//! actions (Tab navigation, button activation, a line break in a textarea,
//! copying the document selection), and routing of committed text, IME
//! composition and editing commands to the focused text field.

use super::{
	EditCommand, Event, EventKind, Key, Modifiers, Preedit, UiOf, dispatch::dispatch, field, focus,
	select,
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
	event.key = Some(key.clone());
	event.mods = mods;
	event
}

/// Activates `button` from the keyboard (a Click with `clicks == 0`).
fn activate<A: 'static>(app: &mut A, ui_of: UiOf<A>, button: NodeId) {
	dispatch(app, ui_of, &mut Event::new(EventKind::Click, button));
}

/// Key pressed. Consumed when a handler prevented it or a default action ran;
/// with a text field focused, handlers that do not prevent leave the key to
/// the host's text input (so typing still reaches the field).
pub(super) fn down<A: 'static>(app: &mut A, ui_of: UiOf<A>, key: Key, mods: Modifiers) -> bool {
	let doc: &mut Document = ui_of(app);
	focus::key_pressed(doc, mods.ctrl, mods.alt, mods.meta);
	let mut event = key_event(doc, EventKind::KeyDown, &key, mods);
	let ran = dispatch(app, ui_of, &mut event);
	if event.is_prevented() {
		return true;
	}
	let doc: &mut Document = ui_of(app);
	let focused = focus::focused_field(doc);
	let in_field = focused.is_some();
	let plain = !mods.meta && !mods.ctrl && !mods.alt;
	let button = focused_button(doc).filter(|_| plain);
	// While composing, Enter belongs to the IME (it commits).
	let textarea = focused.filter(|&n| {
		plain && doc.node(n).tag() == Some(Tag::Textarea) && doc.node(n).input.preedit.is_none()
	});
	let default = match key {
		Key::Tab if plain => focus::move_focus(doc, !mods.shift),
		Key::Enter if textarea.is_some() => {
			textarea.is_some_and(|node| field::command(doc, node, EditCommand::InsertNewline))
		},
		Key::Enter if button.is_some() => {
			if let Some(button) = button {
				activate(app, ui_of, button);
			}
			true
		},
		// Space activates on release; swallow the press.
		Key::Space if button.is_some() => true,
		Key::Char('c') if mods.meta && !in_field => select::copy(doc),
		_ => false,
	};
	default || (ran && !in_field)
}

/// Key released; Space activates a focused button.
pub(super) fn up<A: 'static>(app: &mut A, ui_of: UiOf<A>, key: Key, mods: Modifiers) -> bool {
	let mut event = key_event(ui_of(app), EventKind::KeyUp, &key, mods);
	let ran = dispatch(app, ui_of, &mut event);
	if event.is_prevented() {
		return true;
	}
	let plain = !mods.meta && !mods.ctrl && !mods.alt;
	if key == Key::Space
		&& plain
		&& let Some(button) = focused_button(ui_of(app))
	{
		activate(app, ui_of, button);
		return true;
	}
	ran
}

/// Committed (IME or typed) or pasted text for the focused field.
pub(super) fn text(doc: &mut Document, text: &str, group: field::Group) -> bool {
	let Some(node) = focus::focused_field(doc) else {
		return false;
	};
	field::insert(doc, node, text, group);
	true
}

/// IME marked text for the focused field.
pub(super) fn preedit(doc: &mut Document, preedit: Preedit) -> bool {
	let Some(node) = focus::focused_field(doc) else {
		return false;
	};
	field::compose(doc, node, preedit.text, preedit.cursor);
	true
}

/// An editing command: to the focused field, else Copy copies the document
/// selection.
pub(super) fn command(doc: &mut Document, command: EditCommand) -> bool {
	match focus::focused_field(doc) {
		Some(node) => field::command(doc, node, command),
		None => command == EditCommand::Copy && select::copy(doc),
	}
}
