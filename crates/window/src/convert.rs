//! Platform → document conversions: input events, keys, modifiers, editing
//! commands, drag and drop, system events; and document → platform cursors
//! and drags.

use stencil_platform::{self as platform, Event};
use stencil_ui::{
	InputEvent, Key, Modifiers, PointerButton,
	input::{
		Blob, Cursor, DragData, DragImage, DragKinds, DragOps, DropOp, EditCommand, ScrollPhase,
	},
};

use crate::SystemEvent;

/// The three drop operations.
const DROP_OPS: [DropOp; 3] = [DropOp::Copy, DropOp::Move, DropOp::Link];

/// Platform → document drop operation.
pub const fn drop_op(op: platform::DropOp) -> DropOp {
	match op {
		platform::DropOp::Copy => DropOp::Copy,
		platform::DropOp::Move => DropOp::Move,
		platform::DropOp::Link => DropOp::Link,
	}
}

/// Document → platform drop operation.
pub const fn host_drop_op(op: DropOp) -> platform::DropOp {
	match op {
		DropOp::Copy => platform::DropOp::Copy,
		DropOp::Move => platform::DropOp::Move,
		DropOp::Link => platform::DropOp::Link,
	}
}

/// Platform → document allowed operations.
pub fn drag_ops(ops: platform::DragOps) -> DragOps {
	DROP_OPS
		.into_iter()
		.filter(|&op| ops.contains(host_drop_op(op)))
		.fold(DragOps::NONE, DragOps::with)
}

/// Document → platform allowed operations.
pub fn host_drag_ops(ops: DragOps) -> platform::DragOps {
	DROP_OPS
		.into_iter()
		.filter(|&op| ops.contains(op))
		.fold(platform::DragOps::NONE, |set, op| set.with(host_drop_op(op)))
}

/// Platform → document drag contents summary.
pub const fn drag_kinds(k: platform::DragKinds) -> DragKinds {
	DragKinds { files: k.files, text: k.text, urls: k.urls }
}

/// Platform → document drag data (moved, blob bytes shared).
pub fn drag_data(data: platform::DragData) -> DragData {
	let blob = |b: platform::Blob| Blob { name: b.name, mime: b.mime, bytes: b.bytes };
	DragData {
		files: data.files,
		blobs: data.blobs.into_iter().map(blob).collect(),
		text:  data.text,
		urls:  data.urls,
	}
}

/// Document → platform drag data (blob bytes shared).
pub fn host_drag_data(data: &DragData) -> platform::DragData {
	let blob = |b: &Blob| platform::Blob {
		name:  b.name.clone(),
		mime:  b.mime.clone(),
		bytes: b.bytes.clone(),
	};
	platform::DragData {
		files: data.files.clone(),
		blobs: data.blobs.iter().map(blob).collect(),
		text:  data.text.clone(),
		urls:  data.urls.clone(),
	}
}

/// Document → platform drag image and the point holding it (view points =
/// CSS px from its top-left; pixels shared).
pub fn host_drag_image(image: &DragImage) -> (platform::Image, platform::Point) {
	let [x, y] = image.grab;
	let bitmap = platform::Image {
		width:    image.width,
		height:   image.height,
		scale:    f64::from(image.scale),
		rgba:     image.rgba.clone(),
		template: false,
	};
	(bitmap, platform::Point { x: f64::from(x), y: f64::from(y) })
}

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
	use platform::Cursor as P;
	match c {
		Cursor::Default => P::Arrow,
		Cursor::None => P::Hidden,
		Cursor::ContextMenu => P::ContextMenu,
		Cursor::Help => P::Help,
		Cursor::Pointer => P::Pointer,
		Cursor::Progress => P::Progress,
		Cursor::Wait => P::Wait,
		Cursor::Cell => P::Cell,
		Cursor::Crosshair => P::Crosshair,
		Cursor::Text => P::Text,
		Cursor::VerticalText => P::VerticalText,
		Cursor::Alias => P::Alias,
		Cursor::Copy => P::Copy,
		Cursor::Move => P::Move,
		Cursor::NoDrop => P::NoDrop,
		Cursor::NotAllowed => P::NotAllowed,
		Cursor::Grab => P::Grab,
		Cursor::Grabbing => P::Grabbing,
		Cursor::AllScroll => P::AllScroll,
		Cursor::ColResize => P::ColResize,
		Cursor::RowResize => P::RowResize,
		Cursor::NResize => P::NResize,
		Cursor::EResize => P::EResize,
		Cursor::SResize => P::SResize,
		Cursor::WResize => P::WResize,
		Cursor::NeResize => P::NeResize,
		Cursor::NwResize => P::NwResize,
		Cursor::SeResize => P::SeResize,
		Cursor::SwResize => P::SwResize,
		Cursor::EwResize => P::EwResize,
		Cursor::NsResize => P::NsResize,
		Cursor::NeswResize => P::NeswResize,
		Cursor::NwseResize => P::NwseResize,
		Cursor::ZoomIn => P::ZoomIn,
		Cursor::ZoomOut => P::ZoomOut,
	}
}

/// The [`SystemEvent`] a platform event is, or the event back when it is
/// none. A dialog's id is still the host's.
pub fn system_event(event: Event) -> Result<SystemEvent, Event> {
	Ok(match event {
		Event::Dialog { id, result } => SystemEvent::Dialog { id, result },
		Event::NotificationClicked { id, action } => SystemEvent::NotificationClicked { id, action },
		Event::OpenFiles(paths) => SystemEvent::OpenFiles(paths),
		Event::OpenUrl(url) => SystemEvent::OpenUrl(url),
		Event::SecondInstance { args, cwd } => SystemEvent::SecondInstance { args, cwd },
		Event::GlobalShortcut(accelerator) => SystemEvent::GlobalShortcut(accelerator),
		Event::Power(power) => SystemEvent::Power(power),
		Event::AccentColor(color) => SystemEvent::AccentColor(color),
		Event::DisplaysChanged => SystemEvent::DisplaysChanged,
		Event::ShareFinished(service) => SystemEvent::ShareFinished(service),
		other => return Err(other),
	})
}

/// Translates a platform event into a document input event; `None` for
/// window, menu, system and environment events the document has no input
/// for. Positions are view points, which are CSS px.
///
/// System events go to [`Doc::system_event`](crate::Doc::system_event)
/// instead.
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
		Event::DragEnter { pos, kinds, allowed, mods } => InputEvent::DragEnter {
			x:       pos.x as f32,
			y:       pos.y as f32,
			kinds:   drag_kinds(kinds),
			allowed: drag_ops(allowed),
			mods:    modifiers(mods),
		},
		Event::DragOver { pos, allowed, mods } => InputEvent::DragOver {
			x:       pos.x as f32,
			y:       pos.y as f32,
			allowed: drag_ops(allowed),
			mods:    modifiers(mods),
		},
		Event::DragLeave => InputEvent::DragLeave,
		Event::Drop { pos, data, op } => InputEvent::Drop {
			x:    pos.x as f32,
			y:    pos.y as f32,
			data: drag_data(data),
			op:   drop_op(op),
		},
		Event::DragEnded(op) => InputEvent::DragEnd(op.map(drop_op)),
		Event::Fullscreen(_)
		| Event::Appearance { .. }
		| Event::ReduceMotion(_)
		| Event::WindowMoved
		| Event::Menu(_)
		| Event::MenuClosed
		| Event::TrayClick
		| Event::AccessibilityActive(_)
		| Event::AccessibilityAction(_)
		| Event::Dialog { .. }
		| Event::NotificationClicked { .. }
		| Event::OpenFiles(_)
		| Event::OpenUrl(_)
		| Event::SecondInstance { .. }
		| Event::GlobalShortcut(_)
		| Event::Power(_)
		| Event::AccentColor(_)
		| Event::DisplaysChanged
		| Event::ShareFinished(_) => return None,
	})
}

#[cfg(test)]
mod tests {
	use std::collections::HashSet;

	use super::*;

	#[test]
	fn every_document_cursor_has_its_own_platform_shape() {
		let shapes: HashSet<platform::Cursor> = Cursor::ALL.iter().map(|&c| cursor(c)).collect();
		assert_eq!(shapes.len(), Cursor::ALL.len(), "two CSS cursors share a platform shape");
	}
}
