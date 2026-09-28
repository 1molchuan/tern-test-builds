//! Dispatch, state-flag, focus, text-field and scrolling behavior with an
//! injected hit test (geometry-independent; the scroll-snap and smooth-scroll
//! tests lay out a sheet for scroll extents and snap positions).

use super::{
	scroll::{Scroller, apply},
	*,
};
use crate::{AttrValue, Document, ElementState, NodeId, Tag, Ui};

struct App {
	ui:  Ui<Self>,
	log: Vec<String>,
}

fn ui_of(app: &mut App) -> &mut Ui<App> {
	&mut app.ui
}

fn app() -> App {
	App { ui: Ui::new(), log: Vec::new() }
}

fn el(app: &mut App, parent: NodeId, tag: Tag) -> NodeId {
	let node = app.ui.create(tag);
	app.ui.append(parent, node);
	node
}

/// Logs `label` whenever `kind` reaches `node`, checking `current`.
fn log(app: &mut App, node: NodeId, kind: EventKind, label: &'static str) {
	app.ui
		.on(node, kind, move |app: &mut App, event: &mut Event| {
			assert_eq!(event.current, node);
			app.log.push(label.to_owned());
		});
}

/// Sends `event` with every point hitting `hit`.
fn send(app: &mut App, event: InputEvent, hit: Option<NodeId>) -> bool {
	handle(app, ui_of, event, &move |_: &Document, _: f32, _: f32| hit)
}

fn down(clicks: u32) -> InputEvent {
	InputEvent::PointerDown {
		x: 1.0,
		y: 1.0,
		button: PointerButton::Primary,
		clicks,
		mods: Modifiers::default(),
	}
}

fn up() -> InputEvent {
	InputEvent::PointerUp {
		x:      1.0,
		y:      1.0,
		button: PointerButton::Primary,
		mods:   Modifiers::default(),
	}
}

fn move_to() -> InputEvent {
	InputEvent::PointerMove { x: 1.0, y: 1.0, mods: Modifiers::default() }
}

fn key(key: Key, shift: bool) -> InputEvent {
	InputEvent::KeyDown { key, mods: Modifiers { shift, ..Modifiers::default() }, repeat: false }
}

fn state(app: &App, node: NodeId, flag: ElementState) -> bool {
	app.ui.node(node).state.contains(flag)
}

#[test]
fn bubbles_from_target_to_root_until_stopped() {
	let mut app = app();
	let body = app.ui.body();
	let outer = el(&mut app, body, Tag::Div);
	let inner = el(&mut app, outer, Tag::Span);
	log(&mut app, inner, EventKind::PointerDown, "inner");
	log(&mut app, outer, EventKind::PointerDown, "outer");
	log(&mut app, body, EventKind::PointerDown, "body");
	assert!(send(&mut app, down(1), Some(inner)));
	send(&mut app, up(), Some(inner));
	assert_eq!(app.log, ["inner", "outer", "body"]);

	app.log.clear();
	app.ui
		.on(outer, EventKind::PointerDown, |_: &mut App, event: &mut Event| event.stop());
	send(&mut app, down(1), Some(inner));
	send(&mut app, up(), Some(inner));
	assert_eq!(app.log, ["inner", "outer"], "handlers on the stopping node all run");
}

#[test]
fn handler_removing_an_ancestor_ends_the_path() {
	let mut app = app();
	let body = app.ui.body();
	let outer = el(&mut app, body, Tag::Div);
	let inner = el(&mut app, outer, Tag::Span);
	app.ui
		.on(inner, EventKind::PointerDown, move |app: &mut App, _: &mut Event| app.ui.remove(outer));
	log(&mut app, outer, EventKind::PointerDown, "outer");
	log(&mut app, body, EventKind::PointerDown, "body");
	send(&mut app, down(1), Some(inner));
	assert_eq!(app.log, ["body"]);
}

#[test]
fn click_fires_once_at_common_ancestor_and_dblclick_on_second_click() {
	let mut app = app();
	let body = app.ui.body();
	let button = el(&mut app, body, Tag::Button);
	let icon = el(&mut app, button, Tag::Span);
	let label = el(&mut app, button, Tag::Span);
	let other = el(&mut app, body, Tag::Div);
	log(&mut app, button, EventKind::Click, "click");
	log(&mut app, button, EventKind::DblClick, "dblclick");

	send(&mut app, down(1), Some(icon));
	assert!(state(&app, button, ElementState::ACTIVE));
	send(&mut app, up(), Some(icon));
	assert!(!state(&app, button, ElementState::ACTIVE));
	assert_eq!(app.log, ["click"]);
	assert_eq!(app.ui.focused(), Some(button));
	assert!(
		!state(&app, button, ElementState::FOCUS_VISIBLE),
		"mouse focus on a button shows no ring"
	);

	app.log.clear();
	send(&mut app, down(1), Some(icon));
	send(&mut app, up(), Some(label));
	assert_eq!(app.log, ["click"], "press and release inside the button click it");

	app.log.clear();
	send(&mut app, down(1), Some(label));
	send(&mut app, up(), Some(other));
	assert!(app.log.is_empty(), "release outside clicks the common ancestor only");
	assert_eq!(app.ui.focused(), Some(button));

	app.log.clear();
	send(&mut app, down(2), Some(icon));
	send(&mut app, up(), Some(icon));
	assert_eq!(app.log, ["click", "dblclick"]);

	send(&mut app, down(1), Some(other));
	send(&mut app, up(), Some(other));
	assert_eq!(app.ui.focused(), None, "pressing a non-focusable element blurs");
}

#[test]
fn moves_and_release_go_to_the_press_target() {
	let mut app = app();
	let body = app.ui.body();
	let handle_el = el(&mut app, body, Tag::Div);
	let other = el(&mut app, body, Tag::Div);
	log(&mut app, handle_el, EventKind::PointerMove, "drag");
	log(&mut app, handle_el, EventKind::PointerUp, "up");
	log(&mut app, other, EventKind::PointerMove, "other");
	send(&mut app, down(1), Some(handle_el));
	send(&mut app, move_to(), Some(other));
	send(&mut app, up(), Some(other));
	send(&mut app, move_to(), Some(other));
	assert_eq!(app.log, ["drag", "up", "other"]);
}

#[test]
fn removed_capture_target_reports_lost_capture_before_the_release() {
	let mut app = app();
	let root = app.ui.root();
	let body = app.ui.body();
	let row = el(&mut app, body, Tag::Div);
	let label = el(&mut app, row, Tag::Span);
	let other = el(&mut app, body, Tag::Div);
	log(&mut app, row, EventKind::PointerUp, "row up");
	log(&mut app, other, EventKind::PointerMove, "other move");
	log(&mut app, other, EventKind::PointerUp, "other up");
	log(&mut app, root, EventKind::LostPointerCapture, "lost");

	// A re-render replaces the pressed label mid-press: the release cannot
	// reach its row any more, so the document hears about it first.
	send(&mut app, down(1), Some(label));
	app.ui.remove(label);
	send(&mut app, move_to(), Some(other));
	send(&mut app, move_to(), Some(other));
	send(&mut app, up(), Some(other));
	assert_eq!(app.log, ["lost", "other move", "other move", "other up"], "reported once");

	// An explicit capture removed right before the release.
	app.log.clear();
	let ghost = el(&mut app, body, Tag::Div);
	send(&mut app, down(1), Some(row));
	app.ui.set_pointer_capture(ghost);
	app.ui.remove(ghost);
	send(&mut app, up(), Some(other));
	assert_eq!(app.log, ["lost", "other up"]);

	app.log.clear();
	send(&mut app, down(1), Some(row));
	send(&mut app, up(), Some(other));
	assert_eq!(app.log, ["row up"], "a capture target in place hears the release");
}

#[test]
fn enter_and_leave_follow_the_hovered_chain() {
	let mut app = app();
	let body = app.ui.body();
	let a = el(&mut app, body, Tag::Div);
	let a1 = el(&mut app, a, Tag::Span);
	let b = el(&mut app, body, Tag::Div);
	for (node, name) in [(a, "a"), (a1, "a1"), (b, "b")] {
		app.ui
			.on(node, EventKind::PointerEnter, move |app: &mut App, _: &mut Event| {
				app.log.push(format!("enter {name}"));
			});
		app.ui
			.on(node, EventKind::PointerLeave, move |app: &mut App, _: &mut Event| {
				app.log.push(format!("leave {name}"));
			});
	}
	send(&mut app, move_to(), Some(a1));
	assert_eq!(app.log, ["enter a", "enter a1"]);
	assert!(state(&app, a, ElementState::HOVER) && state(&app, body, ElementState::HOVER));

	app.log.clear();
	send(&mut app, move_to(), Some(a1));
	assert!(app.log.is_empty(), "moving inside the same element fires nothing");

	send(&mut app, move_to(), Some(b));
	assert_eq!(app.log, ["leave a1", "leave a", "enter b"]);
	assert!(!state(&app, a, ElementState::HOVER) && !state(&app, a1, ElementState::HOVER));
	assert!(state(&app, b, ElementState::HOVER) && state(&app, body, ElementState::HOVER));

	app.log.clear();
	send(&mut app, InputEvent::PointerLeave, None);
	assert_eq!(app.log, ["leave b"]);
	assert!(!state(&app, body, ElementState::HOVER));
}

#[test]
fn content_moving_under_a_still_pointer_updates_hover() {
	let mut app = app();
	let body = app.ui.body();
	let a = el(&mut app, body, Tag::Div);
	let b = el(&mut app, body, Tag::Div);
	for (node, name) in [(a, "a"), (b, "b")] {
		app.ui
			.on(node, EventKind::PointerEnter, move |app: &mut App, _: &mut Event| {
				app.log.push(format!("enter {name}"));
			});
		app.ui
			.on(node, EventKind::PointerLeave, move |app: &mut App, _: &mut Event| {
				app.log.push(format!("leave {name}"));
			});
	}
	log(&mut app, b, EventKind::PointerMove, "move b");
	let at_b = |_: &Document, _: f32, _: f32| Some(b);
	send(&mut app, move_to(), Some(a));
	app.log.clear();

	app.ui.paint.dirty = false;
	assert!(!update_hover(&mut app, ui_of, &at_b), "nothing repainted: no re-hit-test");
	app.ui.paint.dirty = true;
	assert!(update_hover(&mut app, ui_of, &at_b));
	assert_eq!(app.log, ["leave a", "enter b"], "boundary events only, no move");
	assert!(state(&app, b, ElementState::HOVER) && !state(&app, a, ElementState::HOVER));
	assert!(!update_hover(&mut app, ui_of, &at_b), "unchanged target");

	app.log.clear();
	send(&mut app, down(1), Some(b));
	app.ui.paint.dirty = true;
	assert!(
		!update_hover(&mut app, ui_of, &|_: &Document, _: f32, _: f32| Some(a)),
		"not while pressed"
	);
	send(&mut app, up(), Some(b));
	send(&mut app, InputEvent::PointerLeave, None);
	app.log.clear();
	app.ui.paint.dirty = true;
	assert!(!update_hover(&mut app, ui_of, &at_b), "not outside the window");
	assert!(app.log.is_empty());
}

/// A drag carrying one file entering at the injected hit.
fn drag_enter(allowed: DragOps) -> InputEvent {
	let kinds = DragKinds { files: 1, ..DragKinds::default() };
	InputEvent::DragEnter { x: 1.0, y: 1.0, kinds, allowed, mods: Modifiers::default() }
}

fn drag_over() -> InputEvent {
	InputEvent::DragOver {
		x:       1.0,
		y:       1.0,
		allowed: DragOps::ALL,
		mods:    Modifiers::default(),
	}
}

/// Logs `DragEnter`, `DragLeave` and `Drop` as they reach `node` from their
/// targets (`enter a` …), naming targets from `names`.
fn log_drags(app: &mut App, node: NodeId, names: &[(NodeId, &'static str)]) {
	for (kind, label) in
		[(EventKind::DragEnter, "enter"), (EventKind::DragLeave, "leave"), (EventKind::Drop, "drop")]
	{
		let names = names.to_vec();
		app.ui
			.on(node, kind, move |app: &mut App, event: &mut Event| {
				let name = names
					.iter()
					.find(|(n, _)| *n == event.target)
					.map_or("?", |(_, name)| name);
				app.log.push(format!("{label} {name}"));
			});
	}
}

#[test]
fn drag_enter_and_leave_pair_as_the_target_changes() {
	let mut app = app();
	let body = app.ui.body();
	let outer = el(&mut app, body, Tag::Div);
	let inner = el(&mut app, outer, Tag::Span);
	let other = el(&mut app, body, Tag::Div);
	log_drags(&mut app, body, &[(outer, "outer"), (inner, "inner"), (other, "other")]);

	send(&mut app, drag_enter(DragOps::ALL), Some(inner));
	assert_eq!(app.log, ["enter inner"]);
	app.log.clear();
	send(&mut app, drag_over(), Some(inner));
	assert!(app.log.is_empty(), "moving inside the same element fires no enter/leave");
	send(&mut app, drag_over(), Some(outer));
	assert_eq!(app.log, ["enter outer", "leave inner"], "into the parent: enter first");
	app.log.clear();
	send(&mut app, drag_over(), Some(inner));
	send(&mut app, drag_over(), Some(other));
	assert_eq!(app.log, ["enter inner", "leave outer", "enter other", "leave inner"]);
	app.log.clear();
	send(&mut app, InputEvent::DragLeave, None);
	assert_eq!(app.log, ["leave other"], "leaving the window leaves the last target");
	app.log.clear();
	send(&mut app, InputEvent::DragLeave, None);
	assert!(app.log.is_empty(), "no drag, no leave");
	assert!(!state(&app, other, ElementState::HOVER), "drags do not hover");
}

#[test]
fn a_drop_reaches_only_an_accepting_target() {
	let mut app = app();
	let body = app.ui.body();
	let zone = el(&mut app, body, Tag::Div);
	let plain = el(&mut app, body, Tag::Div);
	log_drags(&mut app, body, &[(zone, "zone"), (plain, "plain")]);
	app.ui
		.on(zone, EventKind::DragOver, |_: &mut App, event: &mut Event| {
			if event.kinds.files > 0 {
				event.set_drop_operation(Some(DropOp::Copy));
			}
		});
	app.ui
		.on(zone, EventKind::Drop, |app: &mut App, event: &mut Event| {
			let data = event.data.as_ref().expect("drop data");
			app.log
				.push(format!("{:?} {:?}", data.files, event.drop_operation()));
		});
	let data = DragData { files: vec!["/tmp/a.png".into()], ..DragData::default() };
	let dropped = |data: &DragData| InputEvent::Drop {
		x:    1.0,
		y:    1.0,
		data: data.clone(),
		op:   DropOp::Copy,
	};

	send(&mut app, drag_enter(DragOps::ALL), Some(plain));
	assert_eq!(app.ui.input.drop_operation(), None, "unanswered: rejected");
	send(&mut app, dropped(&data), Some(plain));
	assert_eq!(app.log, ["enter plain", "leave plain"], "no drop on a rejecting target");

	app.log.clear();
	send(&mut app, drag_enter(DragOps::ALL), Some(zone));
	assert_eq!(app.ui.input.drop_operation(), Some(DropOp::Copy));
	send(&mut app, dropped(&data), Some(zone));
	assert_eq!(app.log, ["enter zone", "[\"/tmp/a.png\"] Some(Copy)", "drop zone", "leave zone"]);
	assert_eq!(app.ui.input.drop_operation(), None, "the drag is over");

	app.log.clear();
	send(&mut app, drag_enter(DragOps::MOVE), Some(zone));
	assert_eq!(app.ui.input.drop_operation(), None, "an operation the source forbids rejects");
}

#[test]
fn the_deepest_answering_handler_chooses_the_operation() {
	let mut app = app();
	let body = app.ui.body();
	let outer = el(&mut app, body, Tag::Div);
	let inner = el(&mut app, outer, Tag::Span);
	let quiet = el(&mut app, outer, Tag::Span);
	let answer = |app: &mut App, node: NodeId, op: Option<DropOp>| {
		app.ui
			.on(node, EventKind::DragOver, move |_: &mut App, event: &mut Event| {
				event.set_drop_operation(op);
			});
	};
	answer(&mut app, inner, Some(DropOp::Move));
	answer(&mut app, outer, Some(DropOp::Copy));
	answer(&mut app, body, Some(DropOp::Link));

	send(&mut app, drag_enter(DragOps::ALL), Some(inner));
	assert_eq!(app.ui.input.drop_operation(), Some(DropOp::Move));
	send(&mut app, drag_over(), Some(quiet));
	assert_eq!(app.ui.input.drop_operation(), Some(DropOp::Copy), "unanswered: the parent decides");
	send(&mut app, drag_over(), Some(outer));
	assert_eq!(app.ui.input.drop_operation(), Some(DropOp::Copy));

	answer(&mut app, inner, None);
	send(&mut app, drag_over(), Some(inner));
	assert_eq!(
		app.ui.input.drop_operation(),
		None,
		"the node's own later handler rejects; ancestors cannot overrule it"
	);
}

#[test]
fn start_drag_ends_at_the_source_element() {
	let mut app = app();
	let body = app.ui.body();
	let row = el(&mut app, body, Tag::Div);
	let label = el(&mut app, row, Tag::Span);
	app.ui
		.on(row, EventKind::PointerDown, |app: &mut App, _: &mut Event| {
			let data = DragData { text: Some("row".into()), ..DragData::default() };
			app.ui
				.start_drag(data, None, DragOps::COPY.with(DropOp::Move));
		});
	log(&mut app, row, EventKind::Click, "click");
	app.ui
		.on(row, EventKind::DragEnd, |app: &mut App, event: &mut Event| {
			app.log.push(format!("end {:?}", event.drop_operation()));
		});

	send(&mut app, down(1), Some(label));
	let request = app
		.ui
		.input
		.start_drag_request()
		.expect("a request")
		.clone();
	assert_eq!(request.data.text.as_deref(), Some("row"));
	assert_eq!(request.source, label);
	assert!(app.ui.input.start_drag_request().is_none(), "handed to the host once");
	send(&mut app, up(), Some(label));
	assert!(app.log.is_empty(), "a press that dragged out does not click");
	assert!(app.ui.input.drag_out().is_some(), "in progress until the host reports its end");

	send(&mut app, InputEvent::DragEnd(Some(DropOp::Copy)), None);
	assert_eq!(app.log, ["end Some(Copy)"]);
	assert!(app.ui.input.drag_out().is_none());
	app.log.clear();
	send(&mut app, InputEvent::DragEnd(None), None);
	assert!(app.log.is_empty(), "no drag, no end");
}

/// The visible tooltip's anchor and text after a frame at `now`.
fn tip_at(app: &mut App, now: f64) -> Option<(NodeId, String)> {
	app.ui.update(now);
	app.ui
		.input
		.tooltip
		.as_ref()
		.map(|tip| (tip.anchor, tip.text.clone()))
}

/// Two titled buttons and an untitled gap.
fn tooltip_app() -> (App, NodeId, NodeId, NodeId) {
	let mut app = app();
	let body = app.ui.body();
	let a = el(&mut app, body, Tag::Button);
	let b = el(&mut app, body, Tag::Button);
	let gap = el(&mut app, body, Tag::Div);
	app.ui.set_attr(a, "title", "New branch  ⌘B");
	app.ui.set_attr(b, "title", "Undo  ⌘Z");
	(app, a, b, gap)
}

#[test]
fn tooltip_shows_once_the_pointer_rests_on_the_nearest_title() {
	let mut app = app();
	let body = app.ui.body();
	let row = el(&mut app, body, Tag::Div);
	let icon = el(&mut app, row, Tag::Span);
	let silent = el(&mut app, row, Tag::Span);
	app.ui.set_attr(row, "title", "Open run");
	app.ui.set_attr(silent, "title", "");
	send(&mut app, move_to(), Some(icon));
	assert_eq!(app.ui.input.tooltip_due(), Some(TOOLTIP_DELAY_MS));
	assert_eq!(app.ui.next_timer_due(), Some(TOOLTIP_DELAY_MS), "drivers wake for it");
	assert_eq!(tip_at(&mut app, 300.0), None);
	send(&mut app, move_to(), Some(icon));
	assert_eq!(tip_at(&mut app, 700.0), None, "moving restarts the rest");
	assert_eq!(tip_at(&mut app, 800.0), Some((row, "Open run".to_owned())));
	assert_eq!(app.ui.input.tooltip_due(), None);

	send(&mut app, move_to(), Some(silent));
	assert_eq!(tip_at(&mut app, 2000.0), None, "an empty title silences ancestors");
}

#[test]
fn tooltip_stays_warm_across_neighbours() {
	let (mut app, a, b, gap) = tooltip_app();
	send(&mut app, move_to(), Some(a));
	assert_eq!(tip_at(&mut app, 500.0).map(|t| t.0), Some(a));
	send(&mut app, move_to(), Some(b));
	assert_eq!(tip_at(&mut app, 516.0), Some((b, "Undo  ⌘Z".to_owned())), "switches at once");

	send(&mut app, move_to(), Some(gap));
	assert_eq!(tip_at(&mut app, 600.0), None);
	send(&mut app, move_to(), Some(a));
	assert_eq!(tip_at(&mut app, 616.0).map(|t| t.0), Some(a), "still warm after a gap");

	send(&mut app, move_to(), Some(gap));
	app.ui.update(700.0);
	app.ui.update(700.0 + TOOLTIP_WARM_MS + 1.0);
	send(&mut app, move_to(), Some(b));
	let cold = 700.0 + TOOLTIP_WARM_MS + 1.0;
	assert_eq!(tip_at(&mut app, cold + 16.0), None, "cooled down");
	assert_eq!(tip_at(&mut app, cold + TOOLTIP_DELAY_MS).map(|t| t.0), Some(b));
}

#[test]
fn press_key_and_scroll_dismiss_until_another_element() {
	let (mut app, a, b, _) = tooltip_app();
	send(&mut app, move_to(), Some(a));
	assert!(tip_at(&mut app, 500.0).is_some());
	send(&mut app, down(1), Some(a));
	assert_eq!(app.ui.input.tooltip, None, "hidden on press");
	send(&mut app, up(), Some(a));
	send(&mut app, move_to(), Some(a));
	assert_eq!(tip_at(&mut app, 2000.0), None, "silent while on the pressed element");

	send(&mut app, move_to(), Some(b));
	assert_eq!(tip_at(&mut app, 2016.0), None, "a press cools the warm state");
	assert_eq!(tip_at(&mut app, 2500.0).map(|t| t.0), Some(b));
	send(&mut app, key(Key::Tab, false), None);
	assert_eq!(tip_at(&mut app, 2516.0), None, "hidden on key press");

	send(&mut app, move_to(), Some(a));
	assert!(tip_at(&mut app, 3100.0).is_some());
	send(&mut app, wheel(40.0, ScrollPhase::None, ScrollPhase::None), Some(a));
	assert_eq!(tip_at(&mut app, 3116.0), None, "hidden on scroll");
}

#[test]
fn tooltip_hides_with_its_element_and_ignores_moves_while_pressed() {
	let (mut app, a, b, _) = tooltip_app();
	send(&mut app, move_to(), Some(a));
	assert!(tip_at(&mut app, 500.0).is_some());
	app.ui.remove(a);
	assert_eq!(tip_at(&mut app, 516.0), None);

	send(&mut app, down(1), Some(b));
	send(&mut app, move_to(), Some(b));
	assert_eq!(app.ui.input.tooltip_due(), None, "drags arm nothing");
	send(&mut app, InputEvent::PointerLeave, None);
	assert_eq!(tip_at(&mut app, 2000.0), None);
}

#[test]
fn icon_only_controls_use_their_aria_label() {
	let mut app = app();
	let body = app.ui.body();
	let icon = el(&mut app, body, Tag::Button);
	let glyph = el(&mut app, icon, Tag::Span);
	let labelled = el(&mut app, body, Tag::Button);
	let region = el(&mut app, body, Tag::Div);
	app.ui.set_attr(icon, "aria-label", "Fetch");
	app.ui.set_attr(labelled, "aria-label", "Push");
	app.ui.append_text(labelled, "Push");
	app.ui.set_attr(region, "aria-label", "Graph");
	send(&mut app, move_to(), Some(glyph));
	assert_eq!(tip_at(&mut app, 500.0), Some((icon, "Fetch".to_owned())));
	send(&mut app, move_to(), Some(labelled));
	assert_eq!(tip_at(&mut app, 1500.0), None, "visible text already names it");
	send(&mut app, move_to(), Some(region));
	assert_eq!(tip_at(&mut app, 2500.0), None, "not a control");
}

fn field_app() -> (App, NodeId) {
	let mut app = app();
	let body = app.ui.body();
	let input = el(&mut app, body, Tag::Input);
	log(&mut app, input, EventKind::Input, "input");
	app.ui.focus(input);
	(app, input)
}

fn command(app: &mut App, command: EditCommand) -> bool {
	send(app, InputEvent::Command(command), None)
}

fn caret(app: &App, input: NodeId) -> (usize, usize) {
	let state = &app.ui.node(input).input;
	(state.anchor, state.caret)
}

#[test]
fn field_typing_word_motion_and_grapheme_deletion() {
	let (mut app, input) = field_app();
	assert!(send(&mut app, InputEvent::Text("hello world".into()), None));
	assert_eq!(app.ui.input_value(input), "hello world");
	assert_eq!(app.log, ["input"]);
	assert!(state(&app, input, ElementState::FOCUS_VISIBLE), "text fields always show focus");

	command(&mut app, EditCommand::MoveWordLeft { extend: false });
	assert_eq!(caret(&app, input), (6, 6));
	command(&mut app, EditCommand::MoveWordLeft { extend: true });
	assert_eq!(caret(&app, input), (6, 0));
	command(&mut app, EditCommand::MoveRight { extend: false });
	assert_eq!(caret(&app, input), (6, 6), "a plain move collapses to the selection end");
	command(&mut app, EditCommand::MoveLineEnd { extend: false });

	send(&mut app, InputEvent::Text(" ae\u{301}👍🏽".into()), None);
	command(&mut app, EditCommand::DeleteBackward);
	assert_eq!(app.ui.input_value(input), "hello world ae\u{301}");
	command(&mut app, EditCommand::DeleteBackward);
	assert_eq!(app.ui.input_value(input), "hello world a");
	command(&mut app, EditCommand::DeleteWordBackward);
	assert_eq!(app.ui.input_value(input), "hello world ");

	command(&mut app, EditCommand::Undo);
	assert_eq!(app.ui.input_value(input), "hello world a");
	command(&mut app, EditCommand::Undo);
	assert_eq!(app.ui.input_value(input), "hello world ae\u{301}👍🏽", "backspaces coalesce");
	command(&mut app, EditCommand::Undo);
	assert_eq!(
		app.ui.input_value(input),
		"hello world",
		"typing after a caret move is its own step"
	);
	command(&mut app, EditCommand::Redo);
	command(&mut app, EditCommand::Redo);
	command(&mut app, EditCommand::Redo);
	assert_eq!(app.ui.input_value(input), "hello world ");
}

#[test]
fn field_select_all_copy_cut_and_paste() {
	let (mut app, input) = field_app();
	send(&mut app, InputEvent::Text("abc".into()), None);
	assert!(!command(&mut app, EditCommand::Copy), "nothing selected");
	command(&mut app, EditCommand::SelectAll);
	assert_eq!(caret(&app, input), (0, 3));
	assert!(command(&mut app, EditCommand::Copy));
	assert_eq!(app.ui.input.copied.as_deref(), Some("abc"));
	assert_eq!(app.ui.input_value(input), "abc");

	app.log.clear();
	command(&mut app, EditCommand::Cut);
	assert_eq!(app.ui.input_value(input), "");
	assert_eq!(app.log, ["input"]);

	send(&mut app, InputEvent::Paste("line\none".into()), None);
	assert_eq!(app.ui.input_value(input), "lineone", "single-line fields strip line breaks");
	assert!(!command(&mut app, EditCommand::Paste), "the host answers Paste with InputEvent::Paste");
}

#[test]
fn ime_preedit_then_commit() {
	let (mut app, input) = field_app();
	send(&mut app, InputEvent::Text("ab".into()), None);
	app.log.clear();
	send(&mut app, InputEvent::Preedit { text: "ni".into(), cursor: Some((2, 2)) }, None);
	let state = &app.ui.node(input).input;
	assert_eq!(state.value, "ab");
	assert_eq!(state.preedit, Some(Preedit { text: "ni".into(), cursor: Some((2, 2)) }));
	assert!(app.log.is_empty(), "composition does not change the value");
	assert!(
		!command(&mut app, EditCommand::DeleteBackward),
		"keys belong to the IME while composing"
	);

	send(&mut app, InputEvent::Preedit { text: String::new(), cursor: None }, None);
	send(&mut app, InputEvent::Text("你".into()), None);
	let state = &app.ui.node(input).input;
	assert_eq!(state.value, "ab你");
	assert_eq!(state.preedit, None);
	assert_eq!((state.anchor, state.caret), (5, 5));
	assert_eq!(app.log, ["input"]);
}

#[test]
fn keys_go_to_the_focused_field_and_are_left_to_the_host_unless_prevented() {
	let (mut app, input) = field_app();
	let body = app.ui.body();
	log(&mut app, body, EventKind::KeyDown, "body");
	assert!(!send(&mut app, key(Key::Char('x'), false), None), "unprevented keys reach text input");
	app.ui
		.on(input, EventKind::KeyDown, |_: &mut App, event: &mut Event| {
			if event.key == Some(Key::Enter) {
				event.prevent();
			}
		});
	assert!(send(&mut app, key(Key::Enter, false), None));
	assert_eq!(app.log, ["body", "body"]);
}

#[test]
fn focus_visible_follows_blinks_keyboard_heuristic() {
	let mut app = app();
	let body = app.ui.body();
	let a = el(&mut app, body, Tag::Button);
	let b = el(&mut app, body, Tag::Div);
	app.ui.set_attr(b, "tabindex", 0);
	let visible = |app: &App, n| state(app, n, ElementState::FOCUS_VISIBLE);
	let chord = |key: Key, meta: bool, ctrl: bool| InputEvent::KeyDown {
		key,
		mods: Modifiers { meta, ctrl, ..Modifiers::default() },
		repeat: false,
	};

	app.ui.focus(b);
	assert!(visible(&app, b), "script focus before any click matches");

	send(&mut app, down(1), Some(a));
	send(&mut app, up(), Some(a));
	assert!(!visible(&app, a), "click focus does not match");
	send(&mut app, chord(Key::Char('c'), true, false), None);
	send(&mut app, chord(Key::Other(59), false, true), None);
	assert!(!visible(&app, a), "Command / Control chords do not count");
	send(&mut app, InputEvent::KeyUp { key: Key::Char('a'), mods: Modifiers::default() }, None);
	assert!(!visible(&app, a), "key releases do not count");
	send(&mut app, key(Key::Char('a'), false), None);
	assert!(visible(&app, a), "a plain key after the click matches");

	send(&mut app, down(1), Some(a));
	send(&mut app, up(), Some(a));
	assert!(visible(&app, a), "clicking the focused element changes nothing");

	send(&mut app, down(1), Some(b));
	send(&mut app, up(), Some(b));
	assert!(!visible(&app, b), "clicking another element resets the key flag");
	app.ui.focus(a);
	assert!(!visible(&app, a), "script focus keeps the last (mouse) focus type");
	send(&mut app, key(Key::Other(56), true), None);
	assert!(visible(&app, a), "a lone Shift press counts");

	send(&mut app, InputEvent::WindowFocus(false), None);
	assert!(!visible(&app, a) && state(&app, a, ElementState::FOCUS), "inactive window: no ring");
	send(&mut app, InputEvent::WindowFocus(true), None);
	assert!(visible(&app, a));

	send(&mut app, key(Key::Tab, false), None);
	assert_eq!(app.ui.focused(), Some(b));
	assert!(visible(&app, b), "Tab focus matches");
}

#[test]
fn tab_moves_focus_in_tree_order() {
	let mut app = app();
	let body = app.ui.body();
	let a = el(&mut app, body, Tag::Button);
	let wrap = el(&mut app, body, Tag::Div);
	let b = el(&mut app, wrap, Tag::Input);
	let skipped = el(&mut app, body, Tag::Div);
	app.ui.set_attr(skipped, "tabindex", -1);
	let d = el(&mut app, body, Tag::Span);
	app.ui.set_attr(d, "tabindex", AttrValue::from("0"));
	app.ui.set_input_value(b, "xyz");
	log(&mut app, a, EventKind::Blur, "blur a");
	log(&mut app, b, EventKind::Focus, "focus b");

	assert!(send(&mut app, key(Key::Tab, false), None));
	assert_eq!(app.ui.focused(), Some(a));
	assert!(state(&app, a, ElementState::FOCUS_VISIBLE));
	send(&mut app, key(Key::Tab, false), None);
	assert_eq!(app.ui.focused(), Some(b));
	assert_eq!(app.log, ["blur a", "focus b"]);
	assert_eq!(caret(&app, b), (0, 3), "tabbing into a field selects its text");
	assert!(
		state(&app, wrap, ElementState::FOCUS_WITHIN)
			&& state(&app, body, ElementState::FOCUS_WITHIN)
	);
	assert!(!state(&app, a, ElementState::FOCUS));
	send(&mut app, key(Key::Tab, false), None);
	assert_eq!(app.ui.focused(), Some(d));
	assert!(!state(&app, wrap, ElementState::FOCUS_WITHIN));
	send(&mut app, key(Key::Tab, false), None);
	assert_eq!(app.ui.focused(), Some(a), "wraps around");
	send(&mut app, key(Key::Tab, true), None);
	assert_eq!(app.ui.focused(), Some(d));
}

/// A focused, laid-out `<textarea>` with declarations `css` (monospace UA
/// font, no padding or border), logging its Input events.
fn textarea_app(css: &str) -> (App, NodeId) {
	let mut app = app();
	let sheet = format!("html,body{{margin:0}}textarea{{padding:0;border:0;{css}}}");
	let errors = app.ui.add_sheet("textarea.css", &sheet, 0);
	assert!(errors.is_empty(), "{errors:?}");
	let body = app.ui.body();
	let area = el(&mut app, body, Tag::Textarea);
	log(&mut app, area, EventKind::Input, "input");
	app.ui.focus(area);
	app.ui.update(0.0);
	(app, area)
}

/// Index of the visual line textarea `area`'s caret is on.
fn caret_line(app: &App, area: NodeId) -> usize {
	let n = app.ui.node(area);
	let para = &n.layout.inline.as_ref().expect("laid out").paragraph;
	let (_, y, _) = para.caret(0, n.input.caret);
	para
		.lines
		.iter()
		.position(|l| l.y == y)
		.expect("caret on a line")
}

#[test]
fn textarea_enter_inserts_line_breaks_and_tab_leaves() {
	let (mut app, area) = textarea_app("");
	let body = app.ui.body();
	let next = el(&mut app, body, Tag::Button);
	send(&mut app, InputEvent::Text("ab".into()), None);
	app.log.clear();
	assert!(send(&mut app, key(Key::Enter, false), None), "Enter is consumed");
	assert_eq!(app.ui.input_value(area), "ab\n");
	assert_eq!(app.log, ["input"]);
	assert!(command(&mut app, EditCommand::InsertNewline));
	assert_eq!(app.ui.input_value(area), "ab\n\n");
	assert_eq!(caret(&app, area), (4, 4));

	send(&mut app, InputEvent::Preedit { text: "ni".into(), cursor: None }, None);
	assert!(!send(&mut app, key(Key::Enter, false), None), "Enter commits the composition");
	send(&mut app, InputEvent::Preedit { text: String::new(), cursor: None }, None);
	assert_eq!(app.ui.input_value(area), "ab\n\n");

	send(&mut app, InputEvent::Paste("x\r\ny\rz".into()), None);
	assert_eq!(app.ui.input_value(area), "ab\n\nx\ny\nz", "paste keeps (normalized) line breaks");
	command(&mut app, EditCommand::Undo);
	assert_eq!(app.ui.input_value(area), "ab\n\n");

	assert!(!command(&mut app, EditCommand::InsertTab));
	send(&mut app, key(Key::Tab, false), None);
	assert_eq!(app.ui.focused(), Some(next), "Tab moves focus");
	assert_eq!(app.ui.input_value(area), "ab\n\n");
}

#[test]
fn textarea_set_value_normalizes_and_fires_nothing() {
	let (mut app, area) = textarea_app("");
	app.ui.set_input_value(area, "one\r\ntwo");
	assert_eq!(app.ui.input_value(area), "one\ntwo");
	assert_eq!(caret(&app, area), (7, 7));
	app.ui.update(16.0);
	assert!(app.log.is_empty(), "script values fire no Input");
	assert_eq!(caret_line(&app, area), 1, "the caret follows the value onto its second line");
}

#[test]
fn textarea_up_down_follow_explicit_lines_and_keep_the_goal_x() {
	let (mut app, area) = textarea_app("width:300px");
	app.ui.set_input_value(area, "abc\na\nabd");
	app.ui.update(16.0);
	command(&mut app, EditCommand::MoveDocStart { extend: false });
	command(&mut app, EditCommand::MoveRight { extend: false });
	command(&mut app, EditCommand::MoveRight { extend: false });
	assert_eq!(caret(&app, area), (2, 2));
	command(&mut app, EditCommand::MoveDown { extend: false });
	assert_eq!(caret(&app, area), (5, 5), "clamped to the short line's end");
	command(&mut app, EditCommand::MoveDown { extend: true });
	assert_eq!(caret(&app, area), (5, 8), "the goal x survives the short line; Shift extends");
	command(&mut app, EditCommand::MoveDown { extend: false });
	assert_eq!(caret(&app, area), (9, 9), "Down on the last line goes to the end");
	command(&mut app, EditCommand::MoveUp { extend: false });
	assert_eq!(caret_line(&app, area), 1);
	command(&mut app, EditCommand::MoveUp { extend: false });
	command(&mut app, EditCommand::MoveUp { extend: false });
	assert_eq!(caret(&app, area), (0, 0), "Up on the first line goes to the start");
	command(&mut app, EditCommand::MoveLineEnd { extend: false });
	assert_eq!(caret(&app, area), (3, 3), "End stops at the line break");
}

#[test]
fn textarea_moves_by_soft_wrapped_lines() {
	// Each 4-letter word fits the 50px content box alone, two do not.
	let (mut app, area) = textarea_app("width:50px");
	app.ui.set_input_value(area, "aaaa bbbb cccc");
	app.ui.update(16.0);
	let lines = app
		.ui
		.node(area)
		.layout
		.inline
		.as_ref()
		.unwrap()
		.paragraph
		.lines
		.len();
	assert_eq!(lines, 3, "the value wraps at the content width");
	assert_eq!(caret_line(&app, area), 2);
	command(&mut app, EditCommand::MoveUp { extend: false });
	assert_eq!(caret(&app, area), (9, 9), "end of the middle line, before its hanging space");
	assert_eq!(caret_line(&app, area), 1);
	command(&mut app, EditCommand::MoveLineStart { extend: true });
	assert_eq!(caret(&app, area), (9, 5), "Home goes to the visual line start");
	command(&mut app, EditCommand::MoveUp { extend: false });
	assert_eq!(caret(&app, area), (0, 0));
	command(&mut app, EditCommand::MoveRight { extend: false });
	command(&mut app, EditCommand::MoveDown { extend: false });
	assert_eq!(caret(&app, area), (6, 6));
	command(&mut app, EditCommand::MoveLineEnd { extend: false });
	assert_eq!(caret(&app, area), (9, 9));
	assert_eq!(caret_line(&app, area), 1);
	command(&mut app, EditCommand::DeleteToLineStart);
	assert_eq!(app.ui.input_value(area), "aaaa  cccc");
}

#[test]
fn textarea_scrolls_to_keep_the_caret_visible() {
	let (mut app, area) = textarea_app("");
	let height = app.ui.client_size(area)[1];
	assert!(height > 0.0, "two lines tall by default");
	for line in ["1", "2", "3", "4", "5"] {
		send(&mut app, InputEvent::Text(line.into()), None);
		send(&mut app, key(Key::Enter, false), None);
	}
	let bottom = scroll_top(&app, area);
	assert!(bottom > 0.0, "typing past the bottom scrolls");
	assert_eq!(bottom, app.ui.max_scroll(area)[1], "the caret's last line is in view");
	let [_, y, _, h] = app.ui.input.caret.expect("caret published");
	assert!(y >= 0.0 && y + h <= height + 0.01, "the IME caret rect follows the line: {y} {h}");

	command(&mut app, EditCommand::MoveDocStart { extend: false });
	assert_eq!(scroll_top(&app, area), 0.0);

	let hit = Some(area);
	send(&mut app, wheel(40.0, ScrollPhase::None, ScrollPhase::None), hit);
	let scrolled = scroll_top(&app, area);
	assert!(scrolled > 0.0, "the wheel scrolls an overflowing textarea");
	app.ui.update(32.0);
	assert_eq!(scroll_top(&app, area), scrolled, "the caret does not pull the view back");

	app.ui.set_input_value(area, "x");
	app.ui.update(48.0);
	assert_eq!(scroll_top(&app, area), 0.0, "shrinking content clamps the offset");
}

#[test]
fn wheel_scroll_clamps_and_chains_unless_contained() {
	let mut doc = Document::new();
	let body = doc.body();
	let outer = doc.create(Tag::Div);
	doc.append(body, outer);
	let inner = doc.create(Tag::Div);
	doc.append(outer, inner);
	doc.set_scroll(inner, 0.0, 40.0);
	let y_scroller = |max: f32, contain: bool| Scroller {
		max:     [0.0, max],
		user:    [false, true],
		contain: [contain; 2],
	};
	let chaining = move |_: &Document, node: NodeId| {
		(node == inner)
			.then(|| y_scroller(50.0, false))
			.or_else(|| (node == outer).then(|| y_scroller(100.0, false)))
	};
	let path = [inner, outer, body];

	assert_eq!(apply(&mut doc, &path, [0.0, 30.0], &chaining), Some(inner));
	assert_eq!(doc.node(inner).scroll, [0.0, 50.0]);
	assert_eq!(doc.node(outer).scroll, [0.0, 20.0], "the rest chains outward");
	let scrolled: Vec<_> = doc
		.input
		.pending
		.iter()
		.map(|e| (e.kind, e.target))
		.collect();
	assert_eq!(scrolled, [(EventKind::Scroll, inner), (EventKind::Scroll, outer)]);

	assert_eq!(apply(&mut doc, &path, [0.0, 500.0], &chaining), Some(outer));
	assert_eq!(doc.node(outer).scroll, [0.0, 100.0], "clamped to the extent");
	apply(&mut doc, &path, [0.0, -1000.0], &chaining);
	assert_eq!((doc.node(inner).scroll, doc.node(outer).scroll), ([0.0, 0.0], [0.0, 0.0]));

	let contained = move |_: &Document, node: NodeId| {
		(node == inner)
			.then(|| y_scroller(50.0, true))
			.or_else(|| (node == outer).then(|| y_scroller(100.0, false)))
	};
	assert_eq!(
		apply(&mut doc, &path, [0.0, -10.0], &contained),
		None,
		"contain stops chaining at the edge"
	);
	assert_eq!(doc.node(outer).scroll, [0.0, 0.0]);
	assert_eq!(apply(&mut doc, &path, [5.0, 80.0], &contained), Some(inner));
	assert_eq!((doc.node(inner).scroll, doc.node(outer).scroll), ([0.0, 50.0], [0.0, 0.0]));
}

#[test]
fn scroll_alignment_follows_cssom_view() {
	use super::scroll::align_axis;
	use crate::ScrollBlock::*;
	// View 0..100 at offset 50.
	assert_eq!(align_axis(10.0, 30.0, 0.0, 100.0, 50.0, Nearest), 50.0, "visible: stays");
	assert_eq!(align_axis(-20.0, 10.0, 0.0, 100.0, 50.0, Nearest), 30.0, "above: aligns start");
	assert_eq!(align_axis(90.0, 120.0, 0.0, 100.0, 50.0, Nearest), 70.0, "below: aligns end");
	assert_eq!(
		align_axis(90.0, 250.0, 0.0, 100.0, 50.0, Nearest),
		140.0,
		"taller, below: aligns start"
	);
	assert_eq!(
		align_axis(-10.0, 110.0, 0.0, 100.0, 50.0, Nearest),
		50.0,
		"overflows both sides: stays"
	);
	assert_eq!(align_axis(20.0, 40.0, 8.0, 92.0, 50.0, Start), 62.0, "start honors scroll-padding");
	assert_eq!(align_axis(20.0, 40.0, 8.0, 92.0, 50.0, End), -2.0, "clamped by the caller");
	assert_eq!(align_axis(20.0, 40.0, 0.0, 100.0, 50.0, Center), 30.0);
}

#[test]
fn scroll_extents_snap_like_blink() {
	use super::scroll::snap_size;
	assert_eq!(snap_size(876.72, 0.0), 877.0);
	assert_eq!(snap_size(752.0, 0.0), 752.0);
	assert_eq!(snap_size(10.2, 0.4), 11.0, "the start fraction joins the span");
	assert_eq!(snap_size(10.2, 0.2), 10.0);
	assert_eq!(snap_size(9.5, 0.0), 10.0, "halves round up");
}

#[test]
fn prevented_wheel_does_not_scroll() {
	let mut app = app();
	let body = app.ui.body();
	let canvas = el(&mut app, body, Tag::Div);
	app.ui
		.on(canvas, EventKind::Wheel, |app: &mut App, event: &mut Event| {
			event.prevent();
			app.log.push(format!("{:?}", event.delta));
		});
	let wheel = InputEvent::Wheel {
		x:        1.0,
		y:        1.0,
		dx:       0.0,
		dy:       12.0,
		precise:  true,
		phase:    ScrollPhase::Began,
		momentum: ScrollPhase::None,
		mods:     Modifiers::default(),
	};
	assert!(send(&mut app, wheel, Some(canvas)));
	assert_eq!(app.log, ["[0.0, 12.0]"]);
	assert!(app.ui.input.pending.is_empty());
}

/// A laid-out app whose body holds a 100px-tall `.s` y-scroller of ten
/// 100px `.i` items, styled further by `css`.
fn scroller_app(css: &str) -> (App, NodeId, Vec<NodeId>) {
	let mut app = app();
	let sheet =
		format!("html,body{{margin:0}}.s{{height:100px;overflow-y:auto}}.i{{height:100px}}{css}");
	let errors = app.ui.add_sheet("scroll.css", &sheet, 0);
	assert!(errors.is_empty(), "{errors:?}");
	let body = app.ui.body();
	let s = el(&mut app, body, Tag::Div);
	app.ui.add_class(s, "s");
	let items = (0..10)
		.map(|_| {
			let item = el(&mut app, s, Tag::Div);
			app.ui.add_class(item, "i");
			item
		})
		.collect();
	app.ui.update(0.0);
	(app, s, items)
}

/// A vertical wheel event; precise (trackpad) when it has a phase.
fn wheel(dy: f32, phase: ScrollPhase, momentum: ScrollPhase) -> InputEvent {
	InputEvent::Wheel {
		x: 1.0,
		y: 1.0,
		dx: 0.0,
		dy,
		precise: phase != ScrollPhase::None || momentum != ScrollPhase::None,
		phase,
		momentum,
		mods: Modifiers::default(),
	}
}

fn scroll_top(app: &App, node: NodeId) -> f32 {
	app.ui.node(node).scroll[1]
}

/// Takes the queued Scroll events at `node`, returning how many there were.
fn take_scroll_events(app: &mut App, node: NodeId) -> usize {
	let pending = std::mem::take(&mut app.ui.input.pending);
	pending
		.iter()
		.filter(|e| e.kind == EventKind::Scroll && e.target == node)
		.count()
}

/// Runs 16 ms frames from `t` until [`Document::update`] needs no more;
/// returns the last frame time.
fn run_frames(app: &mut App, mut t: f64) -> f64 {
	let end = t + 10_000.0;
	loop {
		t += 16.0;
		if !app.ui.update(t) {
			return t;
		}
		assert!(t < end, "frames never settle");
	}
}

/// A mandatory y feed of 558px-tall `.i` chapters in a 558px scroller.
const FEED: &str =
	".s{height:558px;scroll-snap-type:y mandatory}.i{height:558px;scroll-snap-align:start}";

#[test]
fn wheel_ticks_animate_to_the_next_snap_position_in_their_direction() {
	let (mut app, s, items) = scroller_app(FEED);
	let tick = |dy: f32| wheel(dy, ScrollPhase::None, ScrollPhase::None);
	assert!(send(&mut app, tick(100.0), Some(items[0])));
	assert_eq!(scroll_top(&app, s), 0.0, "animates from the next frame");
	assert!(app.ui.update(16.0));
	take_scroll_events(&mut app, s);
	let t = run_frames(&mut app, 16.0);
	assert_eq!(scroll_top(&app, s), 558.0, "one tick moves one chapter, not back to the closest");
	assert!(take_scroll_events(&mut app, s) > 0, "the animation fires Scroll events");

	send(&mut app, tick(-100.0), Some(items[1]));
	let t = run_frames(&mut app, t);
	assert_eq!(scroll_top(&app, s), 0.0, "a tick back returns a chapter");

	send(&mut app, tick(100.0), Some(items[0]));
	app.ui.update(t + 16.0);
	app.ui.update(t + 32.0);
	let mid = scroll_top(&app, s);
	assert!(mid > 0.0 && mid < 558.0, "{mid}");
	send(&mut app, tick(100.0), Some(items[0]));
	run_frames(&mut app, t + 32.0);
	assert_eq!(scroll_top(&app, s), 1116.0, "a tick mid-animation continues from its target");

	let (mut app, s, items) = scroller_app(&format!("{FEED}.stop{{scroll-snap-stop:always}}"));
	app.ui.add_class(items[1], "stop");
	app.ui.update(0.0);
	send(&mut app, tick(1500.0), Some(items[0]));
	run_frames(&mut app, 0.0);
	assert_eq!(scroll_top(&app, s), 558.0, "a big tick does not pass an always-area");
}

#[test]
fn proximity_snaps_only_near_a_snap_position() {
	let css = ".s{scroll-snap-type:y proximity}.i{height:300px;scroll-snap-align:start}";
	let (mut app, s, items) = scroller_app(css);
	send(&mut app, wheel(150.0, ScrollPhase::None, ScrollPhase::None), Some(items[0]));
	run_frames(&mut app, 0.0);
	assert_eq!(scroll_top(&app, s), 150.0, "150px from any position: no snap");

	let (mut app, s, items) = scroller_app(css);
	send(&mut app, wheel(280.0, ScrollPhase::None, ScrollPhase::None), Some(items[0]));
	run_frames(&mut app, 0.0);
	assert_eq!(scroll_top(&app, s), 300.0, "within a third of the scrollport: snaps");

	let (mut app, s, items) = scroller_app(css);
	send(&mut app, wheel(20.0, ScrollPhase::None, ScrollPhase::None), Some(items[0]));
	assert_eq!(scroll_top(&app, s), 20.0, "the next position is out of range: plain scroll");
	assert!(app.ui.update(16.0), "the idle wait needs frames");
	assert!(app.ui.update(200.0));
	assert_eq!(scroll_top(&app, s), 20.0, "still within the wheel idle wait");
	run_frames(&mut app, 200.0);
	assert_eq!(scroll_top(&app, s), 0.0, "settles back onto the near position when idle");
}

#[test]
fn trackpad_flings_prefer_the_direction_of_travel() {
	let trackpad = |app: &mut App, over: NodeId, events: &[(f32, ScrollPhase, ScrollPhase)]| {
		for &(dy, phase, momentum) in events {
			send(app, wheel(dy, phase, momentum), Some(over));
		}
	};
	let gesture = [
		(100.0, ScrollPhase::Began, ScrollPhase::None),
		(50.0, ScrollPhase::Changed, ScrollPhase::None),
		(0.0, ScrollPhase::Ended, ScrollPhase::None),
	];
	let (mut app, s, items) = scroller_app(FEED);
	trackpad(&mut app, items[0], &gesture);
	assert_eq!(scroll_top(&app, s), 150.0);
	run_frames(&mut app, 0.0);
	assert_eq!(scroll_top(&app, s), 0.0, "no momentum: the closest position");

	let (mut app, s, items) = scroller_app(FEED);
	trackpad(&mut app, items[0], &gesture);
	trackpad(&mut app, items[0], &[
		(30.0, ScrollPhase::None, ScrollPhase::Began),
		(0.0, ScrollPhase::None, ScrollPhase::Ended),
	]);
	run_frames(&mut app, 0.0);
	assert_eq!(scroll_top(&app, s), 558.0, "a fling prefers the position ahead");
}

#[test]
fn snap_stop_always_stops_a_long_trackpad_gesture() {
	let (mut app, s, items) = scroller_app(
		".s{scroll-snap-type:y mandatory}.i{scroll-snap-align:start}.stop{scroll-snap-stop:always}",
	);
	app.ui.add_class(items[3], "stop");
	app.ui.update(0.0);
	send(&mut app, wheel(100.0, ScrollPhase::Began, ScrollPhase::None), Some(items[0]));
	send(&mut app, wheel(300.0, ScrollPhase::Changed, ScrollPhase::None), Some(items[0]));
	send(&mut app, wheel(300.0, ScrollPhase::Changed, ScrollPhase::None), Some(items[0]));
	send(&mut app, wheel(0.0, ScrollPhase::Ended, ScrollPhase::None), Some(items[0]));
	send(&mut app, wheel(50.0, ScrollPhase::None, ScrollPhase::Began), Some(items[0]));
	for t in [16.0, 150.0, 300.0] {
		app.ui.update(t);
	}
	assert_eq!(scroll_top(&app, s), 750.0, "no settle while momentum runs");
	send(&mut app, wheel(0.0, ScrollPhase::None, ScrollPhase::Ended), Some(items[0]));
	run_frames(&mut app, 300.0);
	assert_eq!(scroll_top(&app, s), 300.0, "stops at the first always-area passed");
}

#[test]
fn smooth_scroll_to_eases_to_the_target() {
	let (mut app, s, _) = scroller_app("");
	app.ui.update(1000.0);
	app.ui.scroll_to(s, 0.0, 400.0, ScrollBehavior::Smooth);
	assert_eq!(scroll_top(&app, s), 0.0, "animates from the next frame");
	let mut t = 1000.0;
	let mut tops = vec![0.0];
	let mut events = 0;
	loop {
		t += 16.0;
		let running = app.ui.update(t);
		let top = scroll_top(&app, s);
		let moved = top != *tops.last().unwrap();
		assert_eq!(take_scroll_events(&mut app, s), usize::from(moved), "a Scroll event per move");
		events += usize::from(moved);
		tops.push(top);
		if !running {
			break;
		}
		assert!(top < 400.0, "running until the target: {top} at {t}");
	}
	assert_eq!(*tops.last().unwrap(), 400.0, "ends exactly on the target");
	assert!(tops[2..].windows(2).all(|w| w[0] < w[1]), "strictly monotonic: {tops:?}");
	assert!(events > 10, "animated over many frames: {tops:?}");

	app.ui.scroll_to(s, 0.0, 50.0, ScrollBehavior::Instant);
	assert_eq!(scroll_top(&app, s), 50.0, "instant is immediate");
	assert_eq!(take_scroll_events(&mut app, s), 1);
	app.ui.scroll_to(s, 0.0, 5000.0, ScrollBehavior::Auto);
	assert_eq!(scroll_top(&app, s), 900.0, "auto with scroll-behavior:auto is immediate, clamped");

	let (mut app, s, _) = scroller_app(".s{scroll-behavior:smooth}");
	app.ui.scroll_to(s, 0.0, 200.0, ScrollBehavior::Auto);
	assert_eq!(scroll_top(&app, s), 0.0, "auto follows scroll-behavior:smooth");
	run_frames(&mut app, 0.0);
	assert_eq!(scroll_top(&app, s), 200.0);
}

#[test]
fn reduced_motion_sheet_makes_auto_scrolls_instant() {
	let (mut app, s, _) = scroller_app(
		".s{scroll-behavior:smooth}@media (prefers-reduced-motion: reduce){*{scroll-behavior:auto \
		 !important}}",
	);
	app.ui.set_reduced_motion(true);
	app.ui.scroll_to(s, 0.0, 300.0, ScrollBehavior::Auto);
	assert_eq!(scroll_top(&app, s), 300.0);
	app.ui.scroll_to(s, 0.0, 0.0, ScrollBehavior::Smooth);
	assert_eq!(scroll_top(&app, s), 300.0, "an explicit smooth scroll still animates");
	run_frames(&mut app, 0.0);
	assert_eq!(scroll_top(&app, s), 0.0);
}

#[test]
fn wheel_interrupts_a_smooth_scroll() {
	let (mut app, s, items) = scroller_app("");
	app.ui.scroll_to(s, 0.0, 800.0, ScrollBehavior::Smooth);
	for t in [16.0, 32.0, 48.0, 64.0] {
		app.ui.update(t);
	}
	let mid = scroll_top(&app, s);
	assert!(mid > 0.0 && mid < 800.0, "{mid}");
	send(&mut app, wheel(-10.0, ScrollPhase::None, ScrollPhase::None), Some(items[0]));
	assert_eq!(scroll_top(&app, s), mid - 10.0);
	run_frames(&mut app, 64.0);
	assert_eq!(scroll_top(&app, s), mid - 10.0, "the animation stopped");
}

/// A laid-out app with one `.g` element in `<body>`, styled by `css`.
fn grip_app(css: &str) -> (App, NodeId) {
	let mut app = app();
	let errors = app.ui.add_sheet("grip.css", &format!("html,body{{margin:0}}{css}"), 0);
	assert!(errors.is_empty(), "{errors:?}");
	let body = app.ui.body();
	let grip = el(&mut app, body, Tag::Div);
	app.ui.add_class(grip, "g");
	app.ui.update(0.0);
	(app, grip)
}

/// Sends `event` hit tested against the laid-out document.
fn send_real(app: &mut App, event: InputEvent) -> bool {
	handle(app, ui_of, event, &crate::paint::hit_test)
}

fn move_at(x: f32, y: f32) -> InputEvent {
	InputEvent::PointerMove { x, y, mods: Modifiers::default() }
}

#[test]
fn every_css_cursor_keyword_reaches_the_host() {
	for &cursor in Cursor::ALL {
		let (mut app, _) = grip_app(&format!(".g{{height:20px;cursor:{}}}", cursor.name()));
		send_real(&mut app, move_at(5.0, 5.0));
		assert_eq!(app.ui.input.cursor, cursor, "cursor:{}", cursor.name());
	}
}

#[test]
fn a_generated_grip_strip_shows_its_own_cursor() {
	// Kraken's inspector edge: a zero-width host whose `::before` is the hit
	// strip either side of it.
	let (mut app, grip) = grip_app(
		".g{position:absolute;left:100px;top:0;width:0;height:100px;cursor:default}\
		 .g::before{content:\"\";position:absolute;top:0;bottom:0;left:-3px;width:7px;\
		 cursor:col-resize}",
	);
	send_real(&mut app, move_at(98.0, 50.0));
	assert_eq!(app.ui.input.hovered, Some(grip), "events go to the host");
	assert_eq!(app.ui.input.cursor, Cursor::ColResize);
	send_real(&mut app, move_at(120.0, 50.0));
	assert_eq!(app.ui.input.cursor, Cursor::Default, "off the strip");
}

#[test]
fn a_captured_resize_keeps_its_cursor_until_release() {
	let (mut app, grip) = grip_app(".g{width:7px;height:100px;cursor:row-resize}");
	app.ui
		.on(grip, EventKind::PointerDown, |app: &mut App, event: &mut Event| {
			app.ui.set_pointer_capture(event.current);
		});
	let press = |x, y| InputEvent::PointerDown {
		x,
		y,
		button: PointerButton::Primary,
		clicks: 1,
		mods: Modifiers::default(),
	};
	send_real(&mut app, press(3.0, 50.0));
	assert_eq!(app.ui.input.cursor, Cursor::RowResize);
	send_real(&mut app, move_at(300.0, 400.0));
	assert_eq!(app.ui.input.cursor, Cursor::RowResize, "dragged off the grip");
	send_real(&mut app, InputEvent::PointerLeave);
	assert_eq!(app.ui.input.cursor, Cursor::RowResize, "dragged out of the window");
	send_real(&mut app, InputEvent::PointerUp {
		x:      300.0,
		y:      -20.0,
		button: PointerButton::Primary,
		mods:   Modifiers::default(),
	});
	assert_eq!(app.ui.input.cursor, Cursor::Default, "released off the grip");
}

#[test]
fn programmatic_scrolls_land_on_mandatory_snap_positions() {
	let (mut app, s, items) = scroller_app(
		".s{scroll-snap-type:y \
		 mandatory}.i{scroll-snap-align:center}.pad{padding-top:40px;height:60px}.c{height:10px}",
	);
	app.ui.scroll_to(s, 0.0, 240.0, ScrollBehavior::Instant);
	assert_eq!(scroll_top(&app, s), 200.0);
	app.ui.scroll_to(s, 0.0, 260.0, ScrollBehavior::Smooth);
	run_frames(&mut app, 0.0);
	assert_eq!(scroll_top(&app, s), 300.0);
	app.ui.add_class(items[7], "pad");
	let inner = el(&mut app, items[7], Tag::Div);
	app.ui.add_class(inner, "c");
	app.ui.scroll_into_view(inner, ScrollBlock::Start);
	assert_eq!(scroll_top(&app, s), 700.0, "scrollIntoView (740) lands on a snap position too");
}
