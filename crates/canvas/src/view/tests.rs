//! The view over a real editor and document, driven by `stencil-ui` input
//! the way a window drives it.

use stencil_ui::{
	HasUi, InputEvent, Key, Modifiers, Physical, Pointer as UiPointer, PointerButton, PointerType,
	Ui, run_callbacks,
};

use super::*;
use crate::model::{Geo, Ids, Kind, Label, Shape, ZIndex};

/// A host with one canvas, logging its events.
struct App {
	ui:   Ui<Self>,
	view: Option<CanvasView>,
	log:  Vec<CanvasEvent>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl CanvasHost for App {
	fn canvas(&mut self, key: u64) -> Option<&mut CanvasView> {
		(key == 1).then_some(self.view.as_mut()).flatten()
	}

	fn canvas_event(&mut self, _key: u64, event: CanvasEvent) {
		self.log.push(event);
	}
}

/// A 200×100 box labelled "Old" at page (100, 100).
fn boxed() -> Snapshot {
	let mut ids = Ids::new(9);
	let mut shape = Shape::new(
		ids.mint(),
		ZIndex::first(),
		Kind::Geo(Geo {
			form:   Form::Rect,
			w:      200.0,
			h:      100.0,
			stroke: crate::model::Stroke::default(),
			fill:   None,
			label:  Label { text: "Old".to_owned(), ..Label::default() },
		}),
	);
	shape.x = 100.0;
	shape.y = 100.0;
	Snapshot { shapes: vec![shape], ..Snapshot::default() }
}

impl App {
	/// A 1000×600 window (the wide layout) holding canvas 1 over `snapshot`.
	fn new(snapshot: Snapshot, options: Options) -> Self {
		let mut ui = Ui::new();
		ui.add_sheet("canvas.css", SHEET);
		ui.set_viewport(1000.0, 600.0, 1.0);
		let body = ui.body();
		ui.set_style(body, "margin:0;width:1000px;height:600px;position:relative");
		let editor = Editor::new(snapshot, 3);
		let view = CanvasView::mount(&mut ui, body, 1, editor, options);
		let mut app = Self { ui, view: Some(view), log: Vec::new() };
		app.frame();
		app
	}

	/// Lays out and runs due timers.
	fn frame(&mut self) {
		let now = self.ui.now + 16.0;
		self.ui.update(now);
		run_callbacks(self);
		let now = self.ui.now;
		self.ui.update(now);
	}

	fn input(&mut self, event: InputEvent) {
		Ui::handle_input(self, |app| &mut app.ui, event);
		Ui::dispatch_pending(self, |app| &mut app.ui);
		self.frame();
	}

	fn view(&self) -> &CanvasView {
		self.view.as_ref().expect("mounted")
	}

	/// Makes the canvas `width` px wide and lets the host fit it.
	fn resize(&mut self, width: f32) {
		let body = self.ui.body();
		self
			.ui
			.set_style(body, format!("margin:0;width:{width}px;height:600px;position:relative"));
		self.frame();
		self.view.as_ref().expect("mounted").fit(&mut self.ui);
		self.frame();
	}

	/// Clicks `node`'s center.
	fn click(&mut self, node: NodeId) {
		let r = self.ui.rect(node);
		self.down(r.x + r.w / 2.0, r.y + r.h / 2.0, PointerButton::Primary, MOUSE);
		self.up(r.x + r.w / 2.0, r.y + r.h / 2.0, MOUSE);
	}

	fn down(&mut self, x: f32, y: f32, button: PointerButton, pointer: UiPointer) {
		let mods = Modifiers::default();
		self.input(InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	}

	fn moved(&mut self, x: f32, y: f32, pointer: UiPointer) {
		self.input(InputEvent::PointerMove { x, y, pointer, mods: Modifiers::default() });
	}

	fn up(&mut self, x: f32, y: f32, pointer: UiPointer) {
		let mods = Modifiers::default();
		let button = PointerButton::Primary;
		self.input(InputEvent::PointerUp { x, y, button, pointer, mods });
	}

	fn key(&mut self, key: Key, mods: Modifiers) {
		let physical = Physical::default();
		self.input(InputEvent::KeyDown { key: key.clone(), mods, repeat: false, physical });
		self.input(InputEvent::KeyUp { key, mods, physical });
	}

	fn shapes(&self) -> usize {
		self.view().editor().doc().paint_order().len()
	}

	fn label(&self) -> String {
		let editor = self.view().editor();
		let id = editor.doc().paint_order()[0];
		match &editor.doc().shape(id).expect("shape").kind {
			Kind::Geo(g) => g.label.text.clone(),
			other => panic!("not a box: {other:?}"),
		}
	}

	fn changed(&self) -> bool {
		self
			.log
			.iter()
			.any(|e| matches!(e, CanvasEvent::Changed(c) if !c.is_empty()))
	}

	/// Opens the selected box's label in place.
	fn edit_label(&mut self) {
		let id = self.view().editor().doc().paint_order()[0];
		CanvasView::edit(self, 1, |e, _| e.select(&[id]));
		assert!(CanvasView::run(self, 1, Command::EditText));
		self.frame();
	}

	fn text(&self) -> NodeId {
		self.view().inner.text
	}
}

/// A mouse pressing its button.
const MOUSE: UiPointer = UiPointer { pressure: 0.5, ..UiPointer::MOUSE };

#[test]
fn stylesheet_parses() {
	let (_, errors) = stencil_ui::css::parse_stylesheet(SHEET, "canvas.css");
	assert!(errors.is_empty(), "canvas.css: {errors:?}");
}

#[test]
fn a_scaled_ancestor_leaves_the_visible_page_area_unscaled() {
	let mut app = App::new(boxed(), Options::default());
	let body = app.ui.body();
	app.ui.set_style(
		body,
		"margin:0;width:1000px;height:600px;position:relative;\
		 transform:scale(0.25);transform-origin:0 0",
	);
	app.frame();
	assert!(CanvasView::sync_view(&mut app, 1));
	let surface = app.view().surface();
	let [w, h] = app.ui.box_size(surface);
	assert!(w > 500.0, "surface laid out unscaled");
	let editor = app.view().editor();
	let zoom = editor.camera().zoom;
	let seen = editor.visible();
	assert!((seen.w * zoom - f64::from(w)).abs() < 1e-3, "{seen:?}");
	assert!((seen.h * zoom - f64::from(h)).abs() < 1e-3, "{seen:?}");
}

#[test]
fn a_stroke_drawn_with_the_mouse_lands_and_is_reported() {
	let mut app = App::new(Snapshot::default(), Options::default());
	let hint = app.view().inner.hint;
	assert!(app.ui.attr(hint, "hidden").is_none(), "an empty canvas shows its hint");
	assert!(CanvasView::run(&mut app, 1, Command::Tool(Tool::Draw)));
	app.down(100.0, 100.0, PointerButton::Primary, MOUSE);
	for i in 1..=12 {
		app.moved(100.0 + 10.0 * i as f32, 100.0 + 4.0 * i as f32, MOUSE);
	}
	app.up(220.0, 148.0, MOUSE);
	assert_eq!(app.shapes(), 1);
	assert!(app.changed(), "the host hears of the stroke");
	assert!(app.ui.attr(hint, "hidden").is_some(), "the hint goes with the first shape");
}

#[test]
fn the_pen_eraser_erases_from_the_draw_tool_through_its_release_hand_a9() {
	let mut app = App::new(boxed(), Options::default());
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Draw));
	let camera = app.view().editor().camera();
	let edge = camera.to_view(glam::DVec2::new(100.0, 150.0));
	let (x, y) = (edge.x as f32, edge.y as f32);
	let pen = UiPointer { kind: PointerType::Pen, id: 4, pressure: 0.6, eraser: true, ..MOUSE };
	app.down(x - 30.0, y, PointerButton::Primary, pen);
	app.moved(x, y, pen);
	app.moved(x + 30.0, y, pen);
	// The release no longer says "eraser": the press's button counts.
	app.up(x + 30.0, y, UiPointer { eraser: false, ..pen });
	assert_eq!(app.shapes(), 0, "the box under the eraser's path is gone");
	assert_eq!(app.view().editor().tool(), Tool::Draw, "the pen keeps drawing afterwards");
}

#[test]
fn escape_reverts_the_text_editor_hand_a2() {
	let mut app = App::new(boxed(), Options::default());
	app.edit_label();
	let text = app.text();
	assert!(app.ui.attr(text, "hidden").is_none(), "the textarea opens");
	assert_eq!(app.ui.focused(), Some(text), "and takes the keys");
	app.ui.set_input_value(text, "Typed");
	app.key(Key::Escape, Modifiers::default());
	assert_eq!(app.label(), "Old", "Esc keeps the old text");
	assert!(app.view().editor().editing().is_none());
	assert!(app.ui.attr(text, "hidden").is_some());
	assert_eq!(app.ui.focused(), Some(app.view().surface()), "the canvas has the keys back");
}

#[test]
fn a_press_outside_commits_the_text_editor() {
	let mut app = App::new(boxed(), Options::default());
	app.edit_label();
	let text = app.text();
	app.ui.set_input_value(text, "New");
	app.down(700.0, 500.0, PointerButton::Primary, MOUSE);
	app.up(700.0, 500.0, MOUSE);
	assert_eq!(app.label(), "New");
	assert!(app.changed());
	assert!(app.view().editor().editing().is_none());
}

#[test]
fn command_enter_commits_and_blur_after_a_cancel_commits_nothing() {
	let mut app = App::new(boxed(), Options::default());
	app.edit_label();
	let text = app.text();
	app.ui.set_input_value(text, "Saved");
	let accel = if cfg!(any(target_os = "macos", target_os = "ios")) {
		Modifiers { meta: true, ..Modifiers::default() }
	} else {
		Modifiers { ctrl: true, ..Modifiers::default() }
	};
	app.key(Key::Enter, accel);
	assert_eq!(app.label(), "Saved");
	app.edit_label();
	let text = app.text();
	app.ui.set_input_value(text, "Discarded");
	CanvasView::edit(&mut app, 1, |e, _| e.cancel_edit());
	app.ui.blur();
	app.frame();
	assert_eq!(app.label(), "Saved", "a closed editor's blur commits nothing");
}

#[test]
fn losing_focus_mid_drag_abandons_the_gesture_hand_a8() {
	let mut app = App::new(Snapshot::default(), Options::default());
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Geo(Form::Rect)));
	app.down(100.0, 100.0, PointerButton::Primary, MOUSE);
	app.moved(200.0, 180.0, MOUSE);
	app.ui.blur();
	app.frame();
	app.frame();
	assert!(app.log.contains(&CanvasEvent::Focus(false)));
	assert!(app.view().inner.state.borrow().pressed.is_empty());
	app.up(260.0, 220.0, MOUSE);
	assert_eq!(app.shapes(), 0, "the abandoned rectangle never lands");
}

#[test]
fn a_secondary_press_asks_for_the_object_menu_at_the_pointer() {
	let mut app = App::new(boxed(), Options::default());
	let at = app
		.view()
		.editor()
		.camera()
		.to_view(glam::DVec2::new(200.0, 150.0));
	app.down(at.x as f32, at.y as f32, PointerButton::Secondary, MOUSE);
	app.up(at.x as f32, at.y as f32, MOUSE);
	let menu = app.log.iter().find_map(|e| match e {
		CanvasEvent::Menu { x, y, facts } => Some((*x, *y, *facts)),
		_ => None,
	});
	let (x, y, facts) = menu.expect("the host is asked for the menu");
	assert!((x - at.x as f32).abs() < 1.0 && (y - at.y as f32).abs() < 1.0);
	assert!(facts.selected, "the shape under the press is selected first");
	assert!(
		menu_items(&facts)
			.iter()
			.any(|e| e.label == "Delete" && e.enabled)
	);
}

#[test]
fn the_view_maps_its_keys_only_when_asked() {
	let none = Modifiers::default();
	let rect = Key::Char('r');
	let mut own = App::new(Snapshot::default(), Options::default());
	let surface = own.view().surface();
	own.ui.focus(surface);
	own.key(rect.clone(), none);
	assert_eq!(own.view().editor().tool(), Tool::Geo(Form::Rect));
	let mut hosted = App::new(Snapshot::default(), Options { keys: false, chrome: false });
	let surface = hosted.view().surface();
	hosted.ui.focus(surface);
	hosted.key(rect, none);
	assert_eq!(hosted.view().editor().tool(), Tool::Select, "the host's keymap decides");
}

#[test]
fn copy_and_cut_keys_hand_the_clip_to_the_host() {
	let mut app = App::new(boxed(), Options::default());
	let surface = app.view().surface();
	app.ui.focus(surface);
	let accel = if cfg!(any(target_os = "macos", target_os = "ios")) {
		Modifiers { meta: true, ..Modifiers::default() }
	} else {
		Modifiers { ctrl: true, ..Modifiers::default() }
	};
	app.key(Key::Char('a'), accel);
	app.key(Key::Char('x'), accel);
	let clip = app.log.iter().find_map(|e| match e {
		CanvasEvent::Copied(clip) => Some(clip.clone()),
		_ => None,
	});
	let clip = clip.expect("the clip reaches the host");
	assert_eq!(clip.ids.len(), 1);
	assert_eq!(app.shapes(), 0, "a cut removes the selection");
	assert!(CanvasView::paste(&mut app, 1, Paste::Clip(clip.data), None));
	assert_eq!(app.shapes(), 1);
}

#[test]
fn the_chrome_follows_the_tool_and_runs_commands() {
	let mut app = App::new(Snapshot::default(), Options::default());
	let chrome = app.view().inner.chrome.as_ref().expect("chrome");
	let (draw, style) = (
		chrome
			.tools
			.iter()
			.find(|(t, _)| *t == Tool::Draw)
			.expect("draw button")
			.1,
		chrome.style.root,
	);
	assert!(app.ui.attr(style, "hidden").is_some(), "no style panel for the idle select tool");
	app.click(draw);
	assert_eq!(app.view().editor().tool(), Tool::Draw);
	assert!(app.ui.has_class(draw, "on"));
	assert!(app.ui.attr(style, "hidden").is_none(), "the pen shows its colors and sizes");
}

#[test]
fn a_narrow_view_condenses_the_chrome_and_pops_the_style_panel_over_the_tools() {
	let mut app = App::new(Snapshot::default(), Options::default());
	let root = app.view().root();
	let chrome = app.view().inner.chrome.as_ref().expect("chrome");
	let (styler, style, pen, undo) =
		(chrome.styler, chrome.style.root, chrome.tools[0].1, chrome.undo);
	let bar = app.ui.parent(pen).expect("the tool bar");
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Draw));
	assert!(!app.ui.has_class(root, "cv-narrow"), "1000 px is wide");
	assert!(app.ui.attr(style, "hidden").is_none(), "the side panel shows for the pen");

	app.resize(600.0);
	assert!(app.ui.has_class(root, "cv-narrow") && !app.ui.has_class(root, "cv-tiny"));
	assert!(app.ui.attr(style, "hidden").is_some(), "narrow: the popover waits for Style");
	let (tools, nav) = (app.ui.rect(pen), app.ui.rect(undo));
	assert!(nav.y + nav.h < tools.y, "the pill leaves the tool bar's row");
	app.click(styler);
	assert!(app.ui.attr(style, "hidden").is_none(), "Style opens the popover");
	assert!(app.ui.has_class(styler, "on"));
	let (panel, bar) = (app.ui.rect(style), app.ui.rect(bar));
	assert!(panel.y + panel.h <= bar.y, "the popover sits over the tool bar");
	let surface = app.view().surface();
	app.ui.focus(surface);
	app.key(Key::Escape, Modifiers::default());
	assert!(app.ui.attr(style, "hidden").is_some(), "Esc closes it");
	assert_eq!(app.view().editor().tool(), Tool::Draw, "and leaves the tool alone");

	app.resize(400.0);
	assert!(app.ui.has_class(root, "cv-narrow") && app.ui.has_class(root, "cv-tiny"));
	app.resize(1000.0);
	assert!(!app.ui.has_class(root, "cv-narrow") && !app.ui.has_class(root, "cv-tiny"));
	assert!(app.ui.attr(style, "hidden").is_none(), "wide again: the side panel is back");
}
