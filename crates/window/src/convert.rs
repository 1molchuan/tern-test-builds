//! Platform → document conversions: input events, keys, modifiers, editing
//! commands, drag and drop, system events, web view reports; and document →
//! platform cursors, text input, drags and web view commands.

use stencil_platform::{self as platform, Event};
// iOS and Android drag nothing out of the window.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use stencil_ui::input::DragImage;
use stencil_ui::{
	Document, InputEvent, Key, Modifiers, NodeId, Physical, Pointer, PointerButton, PointerType,
	SwipeDirection, WebEvent, WebInspector, WebNav, WebProfile,
	a11y::{self, accesskit},
	gfx,
	input::{
		Blob, Cursor, DragData, DragKinds, DragOps, DropOp, EditCommand, Pencil, PencilAction,
		PencilGesture, ScrollPhase,
	},
	paint,
};

use crate::{SystemEvent, WebReport};

/// The three drop operations.
const DROP_OPS: [DropOp; 3] = [DropOp::Copy, DropOp::Move, DropOp::Link];

/// Smallest pinch step factor handed to the document: a magnification at or
/// below -1 would flip or zero the scale, so it clamps to a tiny positive one.
const MIN_SCALE: f64 = 1e-3;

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

/// Document → platform rect (CSS px are view points).
fn host_rect(rect: gfx::Rect) -> platform::Rect {
	platform::Rect {
		x:      f64::from(rect.x),
		y:      f64::from(rect.y),
		width:  f64::from(rect.w),
		height: f64::from(rect.h),
	}
}

/// The document's text input as the host takes it (`None`: off): the
/// focused input's caret, accessibility id and whether it takes prose (its
/// `spellcheck` state, [`Document::spellchecks`]) and, for a host that reads
/// fields (`fields`), the focused text field when it takes handwriting
/// ([`Document::takes_handwriting`]).
pub fn text_input(doc: &Document, fields: bool) -> Option<platform::TextInput> {
	let [x, y, w, h] = doc.input.caret?;
	let focused = doc.focused();
	let field = focused
		.filter(|&node| fields && doc.takes_handwriting(node))
		.map(|node| text_field(doc, node));
	Some(platform::TextInput {
		caret: host_rect(gfx::Rect::new(x, y, w, h)),
		element: focused.map_or_default(|node| a11y::node_id(node).0),
		autocorrect: focused.is_some_and(|node| doc.spellchecks(node)),
		field,
	})
}

/// Document → platform edit menu
/// ([`stencil_ui::input::InputState::edit_menu`]).
#[cfg(target_os = "ios")]
pub fn host_edit_menu(menu: stencil_ui::input::EditMenu) -> platform::EditMenu {
	let [x, y, w, h] = menu.rect;
	platform::EditMenu {
		rect:       host_rect(gfx::Rect::new(x, y, w, h)),
		copy:       menu.copy,
		cut:        menu.cut,
		paste:      menu.paste,
		select_all: menu.select_all,
	}
}

/// Text field `node` as the host's text system reads it, named by its
/// accessibility id ([`text_field_node`] reads it back).
fn text_field(doc: &Document, node: NodeId) -> platform::TextField {
	let input = &doc.node(node).input;
	let lines = doc
		.field_lines(node)
		.into_iter()
		.map(|line| platform::TextLine {
			rect:  host_rect(line.rect),
			stops: line
				.stops
				.into_iter()
				.map(|(at, x)| (at, f64::from(x)))
				.collect(),
		})
		.collect();
	platform::TextField {
		id: a11y::node_id(node).0,
		frame: host_rect(paint::client_rect(doc, node)),
		text: input.value.clone(),
		selection: (input.anchor, input.caret),
		lines,
	}
}

/// The text fields taking handwriting in `rect` as the host names them.
pub fn text_fields(doc: &Document, rect: platform::Rect) -> Vec<platform::TextFieldFrame> {
	let rect = gfx::Rect::new(rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32);
	doc.handwriting_fields(rect)
		.into_iter()
		.map(|(node, frame)| platform::TextFieldFrame {
			id:    a11y::node_id(node).0,
			frame: host_rect(frame),
		})
		.collect()
}

/// The live text field the host names `id`.
pub fn text_field_node(doc: &Document, id: u64) -> Option<NodeId> {
	a11y::element(doc, accesskit::NodeId(id))
}

/// A platform web view report as a driver delivers it.
pub enum WebIn {
	/// To the element, as a document event.
	Event(WebEvent),
	/// A still, for the driver to register with the document first.
	Still(platform::WebViewSnapshot),
	/// To the app ([`Doc::web_report`](crate::Doc::web_report)).
	Report(WebReport),
	/// The page's context menu, for the window to draw (Linux).
	Menu(
		#[cfg_attr(
			not(target_os = "linux"),
			expect(dead_code, reason = "only Linux pages ask the app for their menu")
		)]
		platform::WebContextMenu,
	),
}

/// Platform → document web view report.
pub fn web_event(event: platform::WebViewEvent) -> WebIn {
	use platform::WebViewEvent as E;
	WebIn::Event(match event {
		E::Title(title) => WebEvent::Title(title),
		E::Url(url) => WebEvent::Url(url),
		E::Progress(p) => WebEvent::Progress(p),
		E::Failed(error) => WebEvent::Failed(error),
		E::History { back, forward } => WebEvent::History { back, forward },
		E::Focus(focused) => WebEvent::Focus(focused),
		E::NewWindow(url) => WebEvent::NewWindow(url),
		E::SecurityKey => WebEvent::SecurityKey,
		E::MediaBlocked(hint) => WebEvent::MediaBlocked(hint),
		E::Snapshot(still) => return WebIn::Still(still),
		E::Answer { call, result } => return WebIn::Report(WebReport::Answer { call, result }),
		E::Page(event) => return WebIn::Report(WebReport::Page(event)),
		E::ContextMenu(menu) => return WebIn::Menu(menu),
	})
}

/// Platform → document Web Inspector location.
pub fn web_inspector(inspector: platform::WebInspector) -> WebInspector {
	match inspector {
		platform::WebInspector::Page(url) => WebInspector::Page(url),
		platform::WebInspector::Unavailable(why) => WebInspector::Unavailable(why),
	}
}

/// Document → platform web view command.
pub const fn host_web_nav(nav: WebNav) -> platform::WebNav {
	match nav {
		WebNav::Back => platform::WebNav::Back,
		WebNav::Forward => platform::WebNav::Forward,
		WebNav::Reload => platform::WebNav::Reload,
		WebNav::Stop => platform::WebNav::Stop,
	}
}

/// Document → platform website data store.
pub const fn host_web_store(profile: &WebProfile) -> platform::WebStore<'_> {
	match profile {
		WebProfile::Default => platform::WebStore::Default,
		WebProfile::Named(name) => platform::WebStore::Named(name.as_str()),
		WebProfile::Private => platform::WebStore::Private,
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
#[cfg(not(any(target_os = "ios", target_os = "android")))]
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
#[cfg(not(any(target_os = "ios", target_os = "android")))]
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
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn host_drag_image(image: &DragImage) -> (platform::Image, platform::Point) {
	let [x, y] = image.grab;
	let bitmap = platform::Image {
		width:    image.width,
		height:   image.height,
		scale:    f64::from(image.scale),
		pixels:   image.pixels.clone(),
		template: false,
	};
	(bitmap, platform::Point { x: f64::from(x), y: f64::from(y) })
}

/// Platform → document modifiers.
pub const fn modifiers(m: platform::Modifiers) -> Modifiers {
	Modifiers {
		shift:     m.shift,
		ctrl:      m.ctrl,
		alt:       m.alt,
		meta:      m.cmd,
		right_alt: m.right_alt,
	}
}

/// Platform → document mouse button.
const fn pointer_button(b: platform::MouseButton) -> PointerButton {
	match b {
		platform::MouseButton::Left => PointerButton::Primary,
		platform::MouseButton::Right => PointerButton::Secondary,
		platform::MouseButton::Middle => PointerButton::Auxiliary,
		platform::MouseButton::Back => PointerButton::Back,
		platform::MouseButton::Forward => PointerButton::Forward,
	}
}

/// Document → platform pointer kind (a tap the host hears of,
/// [`stencil_ui::input::InputState::tapped`]).
#[cfg(any(target_os = "ios", target_os = "android", target_arch = "wasm32"))]
pub const fn host_pointer_kind(kind: PointerType) -> platform::PointerKind {
	match kind {
		PointerType::Mouse => platform::PointerKind::Mouse,
		PointerType::Pen => platform::PointerKind::Pen,
		PointerType::Touch => platform::PointerKind::Touch,
	}
}

/// Platform → document pointer identity and contact details.
pub const fn pointer(p: platform::Pointer) -> Pointer {
	let kind = match p.kind {
		platform::PointerKind::Mouse => PointerType::Mouse,
		platform::PointerKind::Pen => PointerType::Pen,
		platform::PointerKind::Touch => PointerType::Touch,
	};
	Pointer {
		kind,
		id: p.id,
		pressure: p.pressure,
		tilt: p.tilt,
		primary: p.primary,
		eraser: p.eraser,
	}
}

/// Platform → document Pencil gesture.
pub const fn pencil_gesture(g: platform::PencilGesture) -> PencilGesture {
	match g {
		platform::PencilGesture::DoubleTap => PencilGesture::DoubleTap,
		platform::PencilGesture::Squeeze => PencilGesture::Squeeze,
	}
}

/// Platform → document Pencil action.
pub const fn pencil_action(a: platform::PencilAction) -> PencilAction {
	match a {
		platform::PencilAction::Ignore => PencilAction::Ignore,
		platform::PencilAction::SwitchEraser => PencilAction::SwitchEraser,
		platform::PencilAction::SwitchPrevious => PencilAction::SwitchPrevious,
		platform::PencilAction::ShowColorPalette => PencilAction::ShowColorPalette,
		platform::PencilAction::ShowInkAttributes => PencilAction::ShowInkAttributes,
		platform::PencilAction::ShowContextualPalette => PencilAction::ShowContextualPalette,
		platform::PencilAction::RunSystemShortcut => PencilAction::RunSystemShortcut,
	}
}

/// Platform → document swipe direction.
pub const fn swipe_direction(d: platform::SwipeDirection) -> SwipeDirection {
	match d {
		platform::SwipeDirection::Left => SwipeDirection::Left,
		platform::SwipeDirection::Right => SwipeDirection::Right,
		platform::SwipeDirection::Up => SwipeDirection::Up,
		platform::SwipeDirection::Down => SwipeDirection::Down,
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
		platform::ScrollPhase::Canceled => ScrollPhase::Canceled,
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
		P::PageUp { extend } => EditCommand::PageUp { extend },
		P::PageDown { extend } => EditCommand::PageDown { extend },
		P::ScrollToStart => EditCommand::ScrollToStart,
		P::ScrollToEnd => EditCommand::ScrollToEnd,
		P::DeleteBackward => EditCommand::DeleteBackward,
		P::DeleteForward => EditCommand::DeleteForward,
		P::DeleteWordBackward => EditCommand::DeleteWordBackward,
		P::DeleteWordForward => EditCommand::DeleteWordForward,
		P::DeleteToLineStart => EditCommand::DeleteToLineStart,
		P::DeleteToLineEnd => EditCommand::DeleteToLineEnd,
		P::InsertNewline => EditCommand::InsertNewline,
		P::InsertTab => EditCommand::InsertTab,
		P::Cancel => EditCommand::Cancel,
		P::SelectAll => EditCommand::SelectAll,
		P::Copy => EditCommand::Copy,
		P::Cut => EditCommand::Cut,
		P::Paste => EditCommand::Paste,
		P::Yank => EditCommand::Yank,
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
		Cursor::Rotate(degrees) => P::Rotate(degrees),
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
		Event::GlobalInput(input) => SystemEvent::GlobalInput(input),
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
		Event::PointerDown { pos, button, clicks, pointer: p, mods } => InputEvent::PointerDown {
			x: pos.x as f32,
			y: pos.y as f32,
			button: pointer_button(button),
			clicks,
			pointer: pointer(p),
			mods: modifiers(mods),
		},
		Event::PointerUp { pos, button, pointer: p, mods } => InputEvent::PointerUp {
			x:       pos.x as f32,
			y:       pos.y as f32,
			button:  pointer_button(button),
			pointer: pointer(p),
			mods:    modifiers(mods),
		},
		Event::PointerMove { pos, pointer: p, mods, .. } => InputEvent::PointerMove {
			x:       pos.x as f32,
			y:       pos.y as f32,
			pointer: pointer(p),
			mods:    modifiers(mods),
		},
		Event::PointerCancel { id } => InputEvent::PointerCancel { id },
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
		Event::Magnify { pos, delta, phase } => InputEvent::Magnify {
			x:     pos.x as f32,
			y:     pos.y as f32,
			scale: (1.0 + delta).max(MIN_SCALE) as f32,
			phase: scroll_phase(phase),
		},
		Event::Rotate { pos, degrees, phase } => InputEvent::Rotate {
			x:       pos.x as f32,
			y:       pos.y as f32,
			degrees: degrees as f32,
			phase:   scroll_phase(phase),
		},
		Event::SmartMagnify { pos } => InputEvent::SmartMagnify { x: pos.x as f32, y: pos.y as f32 },
		Event::Swipe { pos, direction } => InputEvent::Swipe {
			x:         pos.x as f32,
			y:         pos.y as f32,
			direction: swipe_direction(direction),
		},
		Event::FingerSwipe { pos, dx, dy, phase } => InputEvent::FingerSwipe {
			x:     pos.x as f32,
			y:     pos.y as f32,
			dx:    dx as f32,
			dy:    dy as f32,
			phase: scroll_phase(phase),
		},
		Event::Pressure { pos, stage, pressure } => {
			InputEvent::Pressure { x: pos.x as f32, y: pos.y as f32, stage, pressure }
		},
		Event::Pencil { gesture, phase, preferred, pos } => {
			let pencil = Pencil {
				gesture:   pencil_gesture(gesture),
				preferred: pencil_action(preferred),
				hover:     pos.map(|p| [p.x as f32, p.y as f32]),
			};
			InputEvent::Pencil { pencil, phase: scroll_phase(phase) }
		},
		Event::Key { key: k, code, unshifted, mods, repeat, down: true, .. } => InputEvent::KeyDown {
			key: key(k),
			mods: modifiers(mods),
			repeat,
			physical: Physical { code, unshifted },
		},
		Event::Key { key: k, code, unshifted, mods, down: false, .. } => InputEvent::KeyUp {
			key:      key(k),
			mods:     modifiers(mods),
			physical: Physical { code, unshifted },
		},
		Event::Text(text) => InputEvent::Text(text),
		Event::Preedit { cursor, text } => InputEvent::Preedit { text, cursor },
		Event::Command(command) => InputEvent::Command(edit_command(command)),
		Event::SelectText { anchor, focus } => InputEvent::Select { anchor, focus },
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
		| Event::Back
		| Event::Appearance { .. }
		| Event::ReduceMotion(_)
		| Event::ReduceTransparency(_)
		| Event::IncreaseContrast(_)
		| Event::DifferentiateWithoutColor(_)
		| Event::WindowMoved
		| Event::CloseRequested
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
		| Event::GlobalInput(_)
		| Event::Power(_)
		| Event::AccentColor(_)
		| Event::DisplaysChanged
		| Event::ShareFinished(_)
		| Event::FindTextFields { .. }
		| Event::FocusTextField { .. }
		| Event::WebView { .. } => return None,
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

	const AT: platform::Point = platform::Point { x: 12.5, y: 40.0 };

	#[test]
	fn pointer_events_carry_the_pointer() {
		let pen = platform::Pointer {
			kind:     platform::PointerKind::Pen,
			id:       7,
			pressure: 0.25,
			tilt:     [10.0, -20.0],
			primary:  false,
			eraser:   false,
		};
		let down = translate(Event::PointerDown {
			pos:     AT,
			button:  platform::MouseButton::Left,
			clicks:  1,
			pointer: pen,
			mods:    platform::Modifiers::default(),
		});
		let want = Pointer {
			kind:     PointerType::Pen,
			id:       7,
			pressure: 0.25,
			tilt:     [10.0, -20.0],
			primary:  false,
			eraser:   false,
		};
		assert!(matches!(
			down,
			Some(InputEvent::PointerDown { x: 12.5, y: 40.0, button: PointerButton::Primary, pointer, .. })
				if pointer == want
		));
		let touch = platform::Pointer {
			kind: platform::PointerKind::Touch,
			id: 3,
			..platform::Pointer::MOUSE
		};
		let moved = translate(Event::PointerMove {
			pos:     AT,
			pressed: true,
			pointer: touch,
			mods:    platform::Modifiers::default(),
		});
		assert!(matches!(
			moved,
			Some(InputEvent::PointerMove {
				pointer: Pointer { kind: PointerType::Touch, id: 3, primary: true, .. },
				..
			})
		));
		let up = translate(Event::PointerUp {
			pos:     AT,
			button:  platform::MouseButton::Left,
			pointer: platform::Pointer::MOUSE,
			mods:    platform::Modifiers::default(),
		});
		assert!(
			matches!(up, Some(InputEvent::PointerUp { pointer, .. }) if pointer == Pointer::MOUSE)
		);
		assert_eq!(
			translate(Event::PointerCancel { id: 3 }),
			Some(InputEvent::PointerCancel { id: 3 })
		);
	}

	#[test]
	fn magnify_is_a_scale_factor_with_its_phase() {
		let magnify = |delta, phase| translate(Event::Magnify { pos: AT, delta, phase });
		assert_eq!(
			magnify(0.25, platform::ScrollPhase::Changed),
			Some(InputEvent::Magnify {
				x:     12.5,
				y:     40.0,
				scale: 1.25,
				phase: ScrollPhase::Changed,
			})
		);
		// Fingers down is the gesture's start; Ctrl+wheel pinches stay phaseless.
		assert!(matches!(
			magnify(0.0, platform::ScrollPhase::MayBegin),
			Some(InputEvent::Magnify { scale: 1.0, phase: ScrollPhase::Began, .. })
		));
		assert!(matches!(
			magnify(-0.5, platform::ScrollPhase::None),
			Some(InputEvent::Magnify { scale: 0.5, phase: ScrollPhase::None, .. })
		));
		// A step at or past -100% never zeroes or flips the scale.
		assert!(matches!(
			magnify(-1.5, platform::ScrollPhase::Changed),
			Some(InputEvent::Magnify { scale, .. }) if scale > 0.0 && scale < 0.01
		));
	}

	#[test]
	fn rotate_keeps_its_clockwise_sign() {
		assert_eq!(
			translate(Event::Rotate {
				pos:     AT,
				degrees: -15.0,
				phase:   platform::ScrollPhase::Ended,
			}),
			Some(InputEvent::Rotate {
				x:       12.5,
				y:       40.0,
				degrees: -15.0,
				phase:   ScrollPhase::Ended,
			})
		);
		assert!(matches!(
			translate(Event::Rotate {
				pos:     AT,
				degrees: 4.5,
				phase:   platform::ScrollPhase::Began,
			}),
			Some(InputEvent::Rotate { degrees: 4.5, phase: ScrollPhase::Began, .. })
		));
	}

	#[test]
	fn discrete_gestures_translate() {
		assert_eq!(
			translate(Event::SmartMagnify { pos: AT }),
			Some(InputEvent::SmartMagnify { x: 12.5, y: 40.0 })
		);
		for (from, to) in [
			(platform::SwipeDirection::Left, SwipeDirection::Left),
			(platform::SwipeDirection::Right, SwipeDirection::Right),
			(platform::SwipeDirection::Up, SwipeDirection::Up),
			(platform::SwipeDirection::Down, SwipeDirection::Down),
		] {
			assert_eq!(
				translate(Event::Swipe { pos: AT, direction: from }),
				Some(InputEvent::Swipe { x: 12.5, y: 40.0, direction: to })
			);
		}
		assert_eq!(
			translate(Event::Pressure { pos: AT, stage: 2, pressure: 0.5 }),
			Some(InputEvent::Pressure { x: 12.5, y: 40.0, stage: 2, pressure: 0.5 })
		);
	}

	#[test]
	fn pencil_gestures_translate() {
		let tap = translate(Event::Pencil {
			gesture:   platform::PencilGesture::DoubleTap,
			phase:     platform::ScrollPhase::None,
			preferred: platform::PencilAction::SwitchEraser,
			pos:       Some(AT),
		});
		assert_eq!(
			tap,
			Some(InputEvent::Pencil {
				pencil: Pencil {
					gesture:   PencilGesture::DoubleTap,
					preferred: PencilAction::SwitchEraser,
					hover:     Some([12.5, 40.0]),
				},
				phase:  ScrollPhase::None,
			})
		);
	}
}
