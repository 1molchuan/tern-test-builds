//! Platform → document conversions: input events, keys, modifiers, editing
//! commands, and document → platform cursors.

use stencil_platform::{self as platform, Event};
use stencil_ui::{
	InputEvent, Key, Modifiers, PointerButton,
	input::{Cursor, EditCommand, ScrollPhase},
};

/// Platform → document modifiers.
pub const fn modifiers(m: platform::Modifiers) -> Modifiers {
	Modifiers { shift: m.shift, ctrl: m.ctrl, alt: m.alt, meta: m.cmd }
}

/// Platform → document mouse button.
const fn pointer_button(b: platform::MouseButton) -> PointerButton {
	match b {
		platform::MouseButton::Left => PointerButton::Primary,
		platform::MouseButton::Right => PointerButton::Secondary,
		platform::MouseButton::Middle => PointerButton::Auxiliary,
	}
}

/// Platform → document scroll phase (`MayBegin`, fingers down, is the
/// document's `Began`).
pub const fn scroll_phase(p: platform::ScrollPhase) -> ScrollPhase {
	match p {
		platform::ScrollPhase::None => ScrollPhase::None,
		platform::ScrollPhase::Began | platform::ScrollPhase::MayBegin => ScrollPhase::Began,
		platform::ScrollPhase::Changed => ScrollPhase::Changed,
		platform::ScrollPhase::Ended => ScrollPhase::Ended,
		platform::ScrollPhase::Cancelled => ScrollPhase::Cancelled,
	}
}

/// Platform → document key (letters lowercase; Shift is in the modifiers).
pub fn key(k: platform::Key) -> Key {
	match k {
		platform::Key::Char(c) if c.is_uppercase() => Key::Char(c.to_lowercase().next().unwrap_or(c)),
		platform::Key::Char(c) => Key::Char(c),
		platform::Key::Enter => Key::Enter,
		platform::Key::Escape => Key::Escape,
		platform::Key::Tab => Key::Tab,
		platform::Key::Backspace => Key::Backspace,
		platform::Key::Delete => Key::Delete,
		platform::Key::Left => Key::Left,
		platform::Key::Right => Key::Right,
		platform::Key::Up => Key::Up,
		platform::Key::Down => Key::Down,
		platform::Key::Home => Key::Home,
		platform::Key::End => Key::End,
		platform::Key::PageUp => Key::PageUp,
		platform::Key::PageDown => Key::PageDown,
		platform::Key::Space => Key::Space,
		platform::Key::Other(code) => Key::Other(code),
	}
}

/// Platform → document editing command (single-line fields treat vertical
/// and document-wide moves as line start / end themselves).
pub const fn edit_command(c: platform::EditCommand) -> EditCommand {
	use platform::EditCommand as P;
	match c {
		P::MoveLeft { extend } => EditCommand::MoveLeft { extend },
		P::MoveRight { extend } => EditCommand::MoveRight { extend },
		P::MoveWordLeft { extend } => EditCommand::MoveWordLeft { extend },
		P::MoveWordRight { extend } => EditCommand::MoveWordRight { extend },
		P::MoveUp { extend } => EditCommand::MoveUp { extend },
		P::MoveDown { extend } => EditCommand::MoveDown { extend },
		P::MoveLineStart { extend } => EditCommand::MoveLineStart { extend },
		P::MoveLineEnd { extend } => EditCommand::MoveLineEnd { extend },
		P::MoveDocStart { extend } => EditCommand::MoveDocStart { extend },
		P::MoveDocEnd { extend } => EditCommand::MoveDocEnd { extend },
		P::DeleteBackward => EditCommand::DeleteBackward,
		P::DeleteForward => EditCommand::DeleteForward,
		P::DeleteWordBackward => EditCommand::DeleteWordBackward,
		P::DeleteWordForward => EditCommand::DeleteWordForward,
		P::DeleteToLineStart => EditCommand::DeleteToLineStart,
		P::InsertNewline => EditCommand::InsertNewline,
		P::InsertTab => EditCommand::InsertTab,
		P::Cancel => EditCommand::Cancel,
		P::SelectAll => EditCommand::SelectAll,
		P::Copy => EditCommand::Copy,
		P::Cut => EditCommand::Cut,
		P::Paste => EditCommand::Paste,
		P::Undo => EditCommand::Undo,
		P::Redo => EditCommand::Redo,
	}
}

/// Document → platform cursor.
pub const fn cursor(c: Cursor) -> platform::Cursor {
	match c {
		Cursor::Default => platform::Cursor::Arrow,
		Cursor::Pointer => platform::Cursor::Pointer,
		Cursor::Text => platform::Cursor::Text,
		Cursor::Grab => platform::Cursor::Grab,
		Cursor::Grabbing => platform::Cursor::Grabbing,
		Cursor::Crosshair => platform::Cursor::Crosshair,
		Cursor::ZoomIn => platform::Cursor::ZoomIn,
		Cursor::NotAllowed => platform::Cursor::NotAllowed,
	}
}

/// Translates a platform event into a document input event; `None` for
/// window/environment events the document has no input for. Positions are
/// view points, which are CSS px.
pub fn translate(event: Event) -> Option<InputEvent> {
	Some(match event {
		Event::PointerDown { pos, button, clicks, mods } => InputEvent::PointerDown {
			x: pos.x as f32,
			y: pos.y as f32,
			button: pointer_button(button),
			clicks,
			mods: modifiers(mods),
		},
		Event::PointerUp { pos, button, mods } => InputEvent::PointerUp {
			x:      pos.x as f32,
			y:      pos.y as f32,
			button: pointer_button(button),
			mods:   modifiers(mods),
		},
		Event::PointerMove { pos, mods, .. } => {
			InputEvent::PointerMove { x: pos.x as f32, y: pos.y as f32, mods: modifiers(mods) }
		},
		Event::PointerLeave => InputEvent::PointerLeave,
		Event::Scroll { pos, dx, dy, precise, phase, momentum, mods } => InputEvent::Wheel {
			x: pos.x as f32,
			y: pos.y as f32,
			dx: dx as f32,
			dy: dy as f32,
			precise,
			phase: scroll_phase(phase),
			momentum: scroll_phase(momentum),
			mods: modifiers(mods),
		},
		// Chrome turns a pinch into a ctrl+wheel whose deltaY zooms by
		// exp(-deltaY / 100).
		Event::Magnify { pos, delta } => InputEvent::Wheel {
			x:        pos.x as f32,
			y:        pos.y as f32,
			dx:       0.0,
			dy:       (-100.0 * (1.0 + delta).max(1e-3).ln()) as f32,
			precise:  true,
			phase:    ScrollPhase::None,
			momentum: ScrollPhase::None,
			mods:     Modifiers { ctrl: true, ..Modifiers::default() },
		},
		Event::Key { key: k, mods, repeat, down: true, .. } => {
			InputEvent::KeyDown { key: key(k), mods: modifiers(mods), repeat }
		},
		Event::Key { key: k, mods, down: false, .. } => {
			InputEvent::KeyUp { key: key(k), mods: modifiers(mods) }
		},
		Event::Text(text) => InputEvent::Text(text),
		Event::Preedit { cursor, text } => {
			// Platform byte offsets → document char offsets.
			let chars = |byte: usize| text.get(..byte).map_or(0, |s| s.chars().count());
			let cursor = cursor.map(|(a, b)| (chars(a), chars(b)));
			InputEvent::Preedit { text, cursor }
		},
		Event::Command(command) => InputEvent::Command(edit_command(command)),
		Event::WindowFocus(focused) => InputEvent::WindowFocus(focused),
		Event::Fullscreen(_)
		| Event::Appearance { .. }
		| Event::ReduceMotion(_)
		| Event::WindowMoved => return None,
	})
}
