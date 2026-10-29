//! The view over a real editor and document, driven by `stencil-ui` input
//! the way a window drives it.

use stencil_ui::{
	HasUi, InputEvent, Key, Modifiers, Physical, Pointer as UiPointer, PointerButton, PointerType,
	Ui, run_callbacks,
};

use super::*;
use crate::model::{Color, Geo, Ids, Kind, Label, Shape, Swatch, ZIndex};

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
			form:       Form::Rect,
			w:          200.0,
			h:          100.0,
			stroke:     crate::model::Stroke::default(),
			fill:       None,
			label:      Label { text: "Old".to_owned(), ..Label::default() },
			fill_style: Default::default(),
			grown:      DVec2::ZERO,
		}),
	);
	shape.x = 100.0;
	shape.y = 100.0;
	Snapshot { shapes: vec![shape], ..Snapshot::default() }
}

impl App {
	/// A 1200×600 window (the wide layout) holding canvas 1 over `snapshot`.
	fn new(snapshot: Snapshot, options: Options) -> Self {
		let mut ui = Ui::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(1200.0, 600.0, 1.0);
		let body = ui.body();
		ui.set_style(body, "margin:0;width:1200px;height:600px;position:relative");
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
		self.input(InputEvent::KeyDown { key, mods, repeat: false, physical });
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
	let (_, errors) = stencil_ui::css::parse_stylesheet(SHEET.css, SHEET.name);
	assert!(errors.is_empty(), "canvas.css: {errors:?}");
}

#[test]
fn a_scaled_ancestor_leaves_the_visible_page_area_unscaled() {
	let mut app = App::new(boxed(), Options::default());
	let body = app.ui.body();
	app.ui.set_style(
		body,
		"margin:0;width:1000px;height:600px;position:relative;transform:scale(0.25);\
		 transform-origin:0 0",
	);
	app.frame();
	assert!(CanvasView::sync_view(&mut app, 1));
	let surface = app.view().surface();
	let stencil_ui::gfx::Size { w, h } = app.ui.box_size(surface);
	assert!(w > 500.0, "surface laid out unscaled");
	let view = app.view().editor().view();
	assert_eq!(view, DVec2::new(f64::from(w), f64::from(h)), "the view the painter draws");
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
fn typing_shows_live_and_escape_keeps_it_as_one_step() {
	let mut app = App::new(boxed(), Options::default());
	app.edit_label();
	let text = app.text();
	assert!(app.ui.attr(text, "hidden").is_none(), "the textarea opens");
	assert_eq!(app.ui.focused(), Some(text), "and takes the keys");
	app.input(InputEvent::Text("Typed".into()));
	assert!(app.label().contains("Typed"), "in the document as typed: {}", app.label());
	assert!(app.changed(), "other windows hear of it at once");
	app.key(Key::Escape, Modifiers::default());
	let typed = app.label();
	assert!(typed.contains("Typed"), "Esc keeps what was typed");
	assert!(app.view().editor().editing().is_none());
	assert!(app.ui.attr(text, "hidden").is_some());
	assert_eq!(app.ui.focused(), Some(app.view().surface()), "the canvas has the keys back");
	assert!(CanvasView::run(&mut app, 1, Command::Undo));
	assert_eq!(app.label(), "Old", "one undo takes the whole edit back");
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
fn command_enter_commits_and_blur_after_an_escape_commits_nothing() {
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
	CanvasView::edit(&mut app, 1, |e, _| e.key_down(&Key::Escape, Modifiers::default()));
	app.ui.set_input_value(text, "Discarded");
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
fn copy_and_export_as_hand_the_host_the_selection_or_the_whole_canvas() {
	let mut empty = App::new(Snapshot::default(), Options::default());
	assert!(!CanvasView::menu_command(&mut empty, 1, MenuCommand::CopyAs(ImageFormat::Png)));
	assert!(!CanvasView::menu_command(&mut empty, 1, MenuCommand::ExportAs(ImageFormat::Svg)));
	assert!(
		!empty
			.log
			.iter()
			.any(|e| matches!(e, CanvasEvent::CopyAs(_) | CanvasEvent::Export(_))),
		"an empty canvas has nothing to hand over"
	);
	let mut snapshot = boxed();
	let first = snapshot.shapes[0].id;
	let index = ZIndex::between(Some(&snapshot.shapes[0].index), None);
	let mut other = Shape::new(Ids::new(11).mint(), index, snapshot.shapes[0].kind.clone());
	other.x = 500.0;
	other.y = 100.0;
	snapshot.shapes.push(other);
	let mut app = App::new(snapshot, Options::default());
	assert!(CanvasView::menu_command(&mut app, 1, MenuCommand::ExportAs(ImageFormat::Svg)));
	assert!(CanvasView::menu_command(&mut app, 1, MenuCommand::CopyAs(ImageFormat::Svg)));
	assert_eq!(app.log[app.log.len() - 2..], [
		CanvasEvent::Export(Export::Svg),
		CanvasEvent::CopyAs(ImageFormat::Svg)
	]);
	let App { ui, view, .. } = &mut app;
	let view = view.as_ref().expect("mounted");
	let paths = |ui: &mut Ui<App>| {
		let svg = view
			.picture(ImageFormat::Svg, false, &mut ui.fonts)
			.expect("draws");
		String::from_utf8(svg)
			.expect("utf-8")
			.matches("<path ")
			.count()
	};
	let whole = paths(&mut *ui);
	view.inner.state.borrow_mut().editor.select(&[first]);
	let one = paths(&mut *ui);
	assert!(one > 0, "the selected box draws");
	assert_eq!(whole, 2 * one, "a selection exports alone, nothing selected exports both");
}

#[test]
fn shift_command_c_copies_as_png() {
	let mut app = App::new(boxed(), Options::default());
	let surface = app.view().surface();
	app.ui.focus(surface);
	let accel = if cfg!(any(target_os = "macos", target_os = "ios")) {
		Modifiers { meta: true, ..Modifiers::default() }
	} else {
		Modifiers { ctrl: true, ..Modifiers::default() }
	};
	app.key(Key::Char('a'), accel);
	app.key(Key::Char('C'), Modifiers { shift: true, ..accel });
	assert!(app.log.contains(&CanvasEvent::CopyAs(ImageFormat::Png)));
	assert!(!app.log.iter().any(|e| matches!(e, CanvasEvent::Copied(_))), "not a plain copy");
}

/// A pasteboard holding only the canvas's own clip.
struct ClipBoard(Vec<u8>);

impl Pasteboard for ClipBoard {
	fn types(&self) -> Vec<String> {
		vec![crate::editor::CLIP_TYPE.to_owned()]
	}

	fn flavors(&self, _: &[&str]) -> Vec<(String, Vec<u8>)> {
		vec![(crate::editor::CLIP_TYPE.to_owned(), self.0.clone())]
	}

	fn standard(&self) -> Standard {
		Standard::default()
	}
}

#[test]
fn shift_command_v_lands_the_paste_it_brings_in_place() {
	let mut app = App::new(boxed(), Options::default());
	let surface = app.view().surface();
	app.ui.focus(surface);
	let id = app.view().editor().doc().paint_order()[0];
	CanvasView::edit(&mut app, 1, |e, _| e.select(&[id]));
	let clip = CanvasView::copy(&mut app, 1).expect("clip");
	let x = |app: &App| {
		let editor = app.view().editor();
		editor.doc().shape(editor.selection()[0]).expect("pasted").x
	};
	let original = x(&app);
	let accel = if cfg!(any(target_os = "macos", target_os = "ios")) {
		Modifiers { meta: true, shift: true, ..Modifiers::default() }
	} else {
		Modifiers { ctrl: true, shift: true, ..Modifiers::default() }
	};
	app.key(Key::Char('V'), accel);
	let board = ClipBoard(clip.data);
	assert!(CanvasView::paste_board(&mut app, 1, &board, None, false));
	assert_eq!(x(&app), original, "in place, over the original");
	assert!(CanvasView::paste_board(&mut app, 1, &board, None, false));
	assert_ne!(x(&app), original, "a plain paste after it steps aside");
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
	assert!(!app.ui.has_class(root, "cv-narrow"), "1200 px is wide");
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
	app.click(styler);
	app.click(styler);
	assert!(app.ui.attr(style, "hidden").is_some(), "Style toggles it closed");
	app.click(styler);
	app.down(300.0, 200.0, PointerButton::Primary, MOUSE);
	assert!(app.ui.attr(style, "hidden").is_some(), "a press on the canvas closes it");
	app.up(300.0, 200.0, MOUSE);

	app.resize(400.0);
	assert!(app.ui.has_class(root, "cv-narrow") && app.ui.has_class(root, "cv-tiny"));
	app.resize(1200.0);
	assert!(!app.ui.has_class(root, "cv-narrow") && !app.ui.has_class(root, "cv-tiny"));
	assert!(app.ui.attr(style, "hidden").is_none(), "wide again: the side panel is back");
}

#[test]
fn the_empty_hint_stays_away_from_the_lasso_and_the_laser() {
	let mut app = App::new(Snapshot::default(), Options::default());
	let hint = app.view().inner.hint;
	for (tool, shown) in [(Tool::Lasso, false), (Tool::Laser, false), (Tool::Draw, true)] {
		assert!(CanvasView::run(&mut app, 1, Command::Tool(tool)));
		app.frame();
		assert_eq!(app.ui.attr(hint, "hidden").is_none(), shown, "{tool:?}");
	}
}

#[test]
fn the_more_button_shows_a_tool_that_left_the_bar_is_active() {
	let mut app = App::new(Snapshot::default(), Options::default());
	let more = app.view().inner.chrome.as_ref().expect("chrome").more;
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Laser));
	app.frame();
	assert!(!app.ui.has_class(more, "on"), "wide: the laser has its own button");
	app.resize(600.0);
	assert!(app.ui.has_class(more, "on"), "narrow: the laser is in the menu");
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Highlight));
	app.frame();
	assert!(!app.ui.has_class(more, "on"));
	app.resize(400.0);
	assert!(app.ui.has_class(more, "on"), "tiny: so is the highlighter");
}

/// The open chrome menu's rows.
fn menu_rows(app: &App) -> Vec<NodeId> {
	app.ui.query_all(".cv-menu .mi").expect("parses")
}

/// Chooses menu row `row` (the harness has no kit sheets to place menus).
fn choose(app: &mut App, row: NodeId) {
	Ui::click(app, |app| &mut app.ui, row);
	app.frame();
}

#[test]
fn the_zoom_readout_opens_the_zoom_menu_and_a_double_click_resets() {
	let mut app = App::new(boxed(), Options::default());
	let zoom = app.one(".cv-zoom");
	app.click(zoom);
	let rows = menu_rows(&app);
	assert_eq!(rows.len(), 6, "in, out, 100%, fit, selection, minimap");
	assert!(app.ui.has_class(rows[4], "dis"), "nothing selected to zoom to");
	let before = app.ui.text_content(zoom);
	choose(&mut app, rows[0]);
	app.settle();
	assert_eq!(menu_rows(&app), rows, "Zoom in leaves the menu open, as tldraw's does");
	assert!(app.view().editor().camera().zoom > 1.0, "zoomed in");
	let zoomed = app.ui.text_content(zoom);
	assert_ne!(zoomed, before, "the readout follows while the menu stays open");
	choose(&mut app, rows[0]);
	app.settle();
	assert_ne!(app.ui.text_content(zoom), zoomed, "and a second Zoom in counts on");
	app.click(zoom);
	assert!(menu_rows(&app).is_empty(), "the readout closes its menu");
	app.click(zoom);
	app.click(zoom);
	assert!(menu_rows(&app).is_empty(), "the readout toggles its menu");
	let r = app.ui.rect(zoom);
	let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
	for clicks in [1, 2] {
		let mods = Modifiers::default();
		let button = PointerButton::Primary;
		app.input(InputEvent::PointerDown { x, y, button, clicks, pointer: MOUSE, mods });
		app.up(x, y, MOUSE);
	}
	app.settle();
	assert!((app.view().editor().camera().zoom - 1.0).abs() < 1e-6, "a double click is 100%");
	assert!(menu_rows(&app).is_empty(), "and leaves no menu behind");
	CanvasView::run(&mut app, 1, Command::SelectAll);
	app.click(zoom);
	assert!(!app.ui.has_class(menu_rows(&app)[4], "dis"), "a selection to zoom to");
}

#[test]
fn the_minimap_toggles_and_a_drag_in_it_pans_the_view() {
	let mut app = App::new(boxed(), Options::default());
	let panel = app
		.view()
		.inner
		.chrome
		.as_ref()
		.expect("chrome")
		.minimap
		.root;
	let toggle = app
		.view()
		.inner
		.chrome
		.as_ref()
		.expect("chrome")
		.minimap
		.toggle;
	assert!(app.ui.attr(panel, "hidden").is_some(), "off at first, as tldraw's");
	app.click(toggle);
	assert!(app.view().minimap() && app.ui.attr(panel, "hidden").is_none());
	assert!(app.log.contains(&CanvasEvent::Minimap(true)), "the host hears of it");
	// The whole page is in view, so the view's rectangle fills the fit: a
	// press grabs it and a drag moves the view by the travel in page units.
	let before = app.view().editor().camera();
	let r = app.ui.rect(panel);
	let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
	app.down(x, y, PointerButton::Primary, MOUSE);
	assert_eq!(app.view().editor().camera(), before, "a press in the view's rectangle stays");
	// The fit the press froze, with the view as the press measured it.
	let map = {
		let editor = app.view().editor();
		let stencil_ui::gfx::Size { w, h } = app.ui.box_size(panel);
		let size = DVec2::new(f64::from(w), f64::from(h));
		minimap::Map::fit(editor.doc().content(), before.visible(editor.view()), size).expect("fits")
	};
	app.moved(x + 10.0, y, MOUSE);
	app.moved(x + 20.0, y, MOUSE);
	app.up(x + 20.0, y, MOUSE);
	let after = app.view().editor().camera();
	let moved = map.to_page(DVec2::new(20.0, 0.0)) - map.to_page(DVec2::ZERO);
	assert!((after.origin - before.origin - moved).length() < 1e-6, "{after:?}");
	// The zoom menu's last row hides it again.
	let zoom = app.one(".cv-zoom");
	app.click(zoom);
	let rows = menu_rows(&app);
	choose(&mut app, rows[5]);
	assert!(!app.view().minimap() && app.ui.attr(panel, "hidden").is_some());
	assert!(app.log.contains(&CanvasEvent::Minimap(false)));
}

#[test]
fn a_finger_sizes_the_chrome_for_touch_and_a_mouse_sizes_it_back() {
	let mut app = App::new(Snapshot::default(), Options::default());
	let root = app.view().root();
	let finger = UiPointer { kind: PointerType::Touch, id: 9, ..MOUSE };
	app.down(300.0, 200.0, PointerButton::Primary, finger);
	app.up(300.0, 200.0, finger);
	assert!(app.ui.has_class(root, "cv-touch"), "a tap sizes the chrome for fingers");
	assert!(app.ui.has_class(root, "cv-narrow"), "1200 px is too narrow for touch-sized bars");
	let undo = app.view().inner.chrome.as_ref().expect("chrome").undo;
	app.click(undo);
	assert!(!app.ui.has_class(root, "cv-touch"), "a mouse press on the chrome sizes it back");
	assert!(!app.ui.has_class(root, "cv-narrow"), "and the wide layout returns");
}

#[test]
fn back_to_content_shows_only_while_every_shape_is_out_of_view() {
	let mut app = App::new(boxed(), Options::default());
	let back = app.one(".cv-back");
	assert!(app.ui.attr(back, "hidden").is_some(), "the box is in view");
	let away = crate::camera::Camera { origin: DVec2::new(9000.0, 9000.0), zoom: 1.0 };
	CanvasView::edit(&mut app, 1, |ed, _| ed.set_camera(away));
	assert!(app.ui.attr(back, "hidden").is_none(), "nothing in view: the way back shows");
	app.click(back);
	app.settle();
	assert!(app.ui.attr(back, "hidden").is_some(), "the box is back in view");
	let mut empty = App::new(Snapshot::default(), Options::default());
	CanvasView::edit(&mut empty, 1, |ed, _| ed.set_camera(away));
	let back = empty.one(".cv-back");
	assert!(empty.ui.attr(back, "hidden").is_some(), "an empty canvas has nothing to go back to");
}

#[test]
fn a_selected_box_swaps_its_form_and_places_its_label_from_the_style_panel() {
	let mut app = App::new(boxed(), Options::default());
	CanvasView::run(&mut app, 1, Command::SelectAll);
	app.frame();
	let pick = app.one(".cv-pick");
	assert_eq!(app.attr(pick, "title").as_deref(), Some("Shape · Rectangle"));
	app.click(pick);
	let ellipse = menu_rows(&app)[1];
	choose(&mut app, ellipse);
	let geo = |app: &App| {
		let editor = app.view().editor();
		let id = editor.doc().paint_order()[0];
		match &editor.doc().shape(id).expect("shape").kind {
			Kind::Geo(g) => (g.form, g.label.style.valign),
			other => panic!("not a box: {other:?}"),
		}
	};
	assert_eq!(geo(&app).0, Form::Ellipse);
	assert_eq!(app.attr(pick, "title").as_deref(), Some("Shape · Ellipse"));
	let top = app.one("[aria-label=\"Label at the top\"]");
	app.click(top);
	assert_eq!(geo(&app).1, crate::model::VAlign::Top);
	assert!(app.ui.has_class(top, "on"));
	CanvasView::run(&mut app, 1, Command::Undo);
	CanvasView::run(&mut app, 1, Command::Undo);
	assert_eq!(geo(&app).0, Form::Rect, "each change is one undo step");
}

#[test]
fn input_on_the_canvas_closes_the_object_menu() {
	let mut app = App::new(boxed(), Options::default());
	let facts = app.view().editor().menu();
	let open = |app: &App| !app.ui.query_all(".pop").expect("parses").is_empty();
	for wheel in [false, true] {
		CanvasView::open_menu(&mut app, 1, 600.0, 300.0, &facts);
		assert!(open(&app), "the menu opens");
		if wheel {
			app.input(InputEvent::Wheel {
				x:        500.0,
				y:        250.0,
				dx:       0.0,
				dy:       40.0,
				precise:  true,
				phase:    stencil_ui::ScrollPhase::Began,
				momentum: stencil_ui::ScrollPhase::None,
				mods:     Modifiers::default(),
			});
		} else {
			app.down(500.0, 250.0, PointerButton::Primary, MOUSE);
			app.up(500.0, 250.0, MOUSE);
		}
		assert!(!open(&app), "scrolling or pressing the canvas closes it (wheel: {wheel})");
	}
}

/// The Apple Pencil hovering, not touching.
const PEN: UiPointer = UiPointer { kind: PointerType::Pen, id: 7, pressure: 0.0, ..MOUSE };

impl App {
	/// Hovers the Pencil over (`x`, `y`), squeezes it and lets the palette
	/// settle.
	fn squeeze(&mut self, x: f32, y: f32) {
		let surface = self.view().surface();
		self.ui.focus(surface);
		self.moved(x, y, PEN);
		let pencil = stencil_ui::Pencil {
			gesture:   stencil_ui::PencilGesture::Squeeze,
			preferred: stencil_ui::PencilAction::ShowContextualPalette,
			hover:     Some([x, y]),
		};
		self.input(InputEvent::Pencil { pencil, phase: stencil_ui::ScrollPhase::Ended });
		self.settle();
	}

	/// Runs frames until motion lands.
	fn settle(&mut self) {
		for _ in 0..50 {
			self.frame();
		}
	}

	/// The only node matching `selector`.
	fn one(&self, selector: &str) -> NodeId {
		let found = self.ui.query_all(selector).expect("selector parses");
		assert_eq!(found.len(), 1, "one {selector}");
		found[0]
	}

	fn palette_open(&self) -> bool {
		palette::is_open(&self.view().inner)
	}

	/// `node`'s attribute `name` as text.
	fn attr(&self, node: NodeId, name: &str) -> Option<String> {
		self
			.ui
			.attr(node, name)
			.and_then(|v| v.text().map(std::borrow::Cow::into_owned))
	}

	/// A node's center, viewport px.
	fn center(&mut self, node: NodeId) -> DVec2 {
		let r = self.ui.rect(node);
		DVec2::new(f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0))
	}
}

#[test]
fn a_pencil_squeeze_opens_the_palette_around_the_pen() {
	let mut app = App::new(Snapshot::default(), Options::default());
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Draw));
	app.squeeze(500.0, 420.0);
	assert!(app.palette_open());
	let pen = DVec2::new(500.0, 420.0);
	let undo = app.one(".cv-pal-btn[aria-label=\"Undo\"]");
	let more = app.one(".cv-pal-btn[aria-label=\"Options\"]");
	for node in [undo, more] {
		let r = app.center(node).distance(pen);
		assert!((r - 176.0).abs() < 2.0, "buttons ride the band around the pen ({r})");
	}
	let (u, m) = (app.center(undo), app.center(more));
	assert!(u.x < pen.x && m.x > pen.x && u.y < pen.y, "an arc over the pen, Undo at its left");
	let draw = app.one(".cv-pal-tool[aria-label=\"Pen\"]");
	assert!(app.ui.has_class(draw, "on"), "the active instrument is raised");
	assert_eq!(app.attr(draw, "aria-pressed").as_deref(), Some("true"));

	// Near the top edge it turns to hang below the pen, still inside.
	app.key(Key::Escape, Modifiers::default());
	app.settle();
	app.squeeze(500.0, 30.0);
	let undo = app.one(".cv-pal-btn[aria-label=\"Undo\"]");
	let at = app.center(undo);
	assert!(at.y > 30.0 && at.y < 600.0, "below the pen, in view ({at})");
}

#[test]
fn choosing_an_instrument_switches_the_tool_and_the_pen_on_the_canvas_puts_it_away() {
	let mut app = App::new(Snapshot::default(), Options::default());
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Draw));
	app.squeeze(500.0, 420.0);
	let marker = app.one(".cv-pal-tool[aria-label=\"Highlighter\"]");
	app.click(marker);
	assert_eq!(app.view().editor().tool(), Tool::Highlight);
	assert!(app.ui.has_class(marker, "on"));
	assert!(app.palette_open(), "it stays open after choosing, as on iPadOS");

	// A press on the band between two instruments belongs to the palette.
	let a = (-2.0_f64).to_radians();
	let band = DVec2::new(500.0, 420.0) + DVec2::new(a.sin(), -a.cos()) * 176.0;
	let (bx, by) = (band.x as f32, band.y as f32);
	app.down(bx, by, PointerButton::Primary, MOUSE);
	app.up(bx, by, MOUSE);
	assert!(app.palette_open() && app.shapes() == 0, "the band takes its presses");

	let pen = UiPointer { pressure: 0.5, ..PEN };
	app.down(150.0, 480.0, PointerButton::Primary, pen);
	for i in 1..=10 {
		app.moved(150.0 + 10.0 * i as f32, 480.0 + 3.0 * i as f32, pen);
	}
	app.up(250.0, 510.0, pen);
	assert!(!app.palette_open(), "the pen touching the canvas closes it");
	assert_eq!(app.shapes(), 1, "and draws with the chosen highlighter");
}

#[test]
fn picking_a_color_sets_the_active_instruments_style() {
	let mut app = App::new(Snapshot::default(), Options::default());
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Draw));
	app.squeeze(500.0, 420.0);
	let ring = app.one(".cv-pal-color");
	app.click(ring);
	assert_eq!(app.attr(ring, "aria-expanded").as_deref(), Some("true"));
	let red = app.one(".cv-pal-fly .cv-sw[aria-label=\"Red\"]");
	app.click(red);
	assert_eq!(app.view().editor().style().color, Color::Swatch(Swatch::RED));
	assert_eq!(app.attr(red, "aria-checked").as_deref(), Some("true"));

	// The highlighter's color is its own marker.
	let marker = app.one(".cv-pal-tool[aria-label=\"Highlighter\"]");
	app.click(marker);
	let sky = app.one(".cv-pal-fly .cv-sw[aria-label=\"Sky\"]");
	app.click(sky);
	let style = *app.view().editor().style();
	assert_eq!(style.marker, Color::Swatch(Swatch::SKY));
	assert_eq!(style.color, Color::Swatch(Swatch::RED), "the pen keeps its ink");

	// A spectrum pick is a custom color, remembered among the recent ones.
	let field = app.one(".cv-pal-field");
	let fly = app.one(".cv-pal-colors");
	// Past the flyout's entrance (bounding rects include its scale).
	for _ in 0..40 {
		app.frame();
	}
	let before = app.ui.rect(fly);
	app.click(field);
	let picked = app.view().editor().style().marker;
	assert!(matches!(picked, Color::Rgba(_)), "a fixed color ({picked:?})");
	let recent = app.one(".cv-pal-recent");
	assert!(!app.ui.has_class(recent, "empty"), "the recent row shows");
	let after = app.ui.rect(fly);
	assert!((after.h - before.h).abs() < 0.5, "the flyout keeps its size");
	let chips = app
		.ui
		.query_all(".cv-pal-chips .cv-sw")
		.expect("selector parses");
	assert_eq!(chips.len(), 1);
	assert_eq!(app.attr(chips[0], "aria-checked").as_deref(), Some("true"));
}

#[test]
fn tapping_the_active_instrument_toggles_its_options() {
	let mut app = App::new(Snapshot::default(), Options::default());
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Eraser));
	app.squeeze(500.0, 420.0);
	let eraser = app.one(".cv-pal-tool[aria-label=\"Eraser\"]");
	app.click(eraser);
	app.one(".cv-pal-opts");
	assert_eq!(
		app.ui
			.query_all(".cv-pal-opts .cv-tab")
			.expect("parses")
			.len(),
		2,
		"erase modes"
	);
	assert_eq!(app.attr(eraser, "aria-expanded").as_deref(), Some("true"));
	assert_eq!(app.view().editor().tool(), Tool::Eraser);
	// "…" is the same flyout: it closes it.
	let more = app.one(".cv-pal-btn[aria-label=\"Options\"]");
	app.click(more);
	assert!(app.ui.query_all(".cv-pal-opts").expect("parses").is_empty());
	// Tapping again opens it again; another instrument just switches.
	app.click(eraser);
	assert_eq!(app.ui.query_all(".cv-pal-opts").expect("parses").len(), 1);
	let pen = app.one(".cv-pal-tool[aria-label=\"Pen\"]");
	app.click(pen);
	assert_eq!(app.view().editor().tool(), Tool::Draw);
	assert!(app.ui.query_all(".cv-pal-opts").expect("parses").is_empty(), "the eraser's options go");
}

#[test]
fn the_pens_options_choose_its_type() {
	let mut app = App::new(Snapshot::default(), Options::default());
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Draw));
	app.squeeze(500.0, 420.0);
	let pen = app.one(".cv-pal-tool[aria-label=\"Pen\"]");
	app.click(pen);
	let chips = app
		.ui
		.query_all(".cv-pal-opts .cv-pal-brush")
		.expect("parses");
	assert_eq!(chips.len(), 3, "pen, monoline, fountain pen");
	assert_eq!(app.attr(chips[0], "aria-checked").as_deref(), Some("true"), "the pen to start");
	let fountain = app.one(".cv-pal-brush[aria-label=\"Fountain pen\"]");
	app.click(fountain);
	assert_eq!(app.view().editor().style().brush, crate::ink::Brush::Fountain);
	assert_eq!(app.attr(fountain, "aria-checked").as_deref(), Some("true"));
	assert_eq!(app.attr(chips[0], "aria-checked").as_deref(), Some("false"));
	// The highlighter's options have sizes only.
	let marker = app.one(".cv-pal-tool[aria-label=\"Highlighter\"]");
	app.click(marker);
	app.click(marker);
	app.one(".cv-pal-opts");
	assert!(
		app.ui
			.query_all(".cv-pal-brush")
			.expect("parses")
			.is_empty()
	);
}

#[test]
fn a_narrow_views_flyouts_keep_off_the_pen_and_the_chrome() {
	let mut app = App::new(Snapshot::default(), Options::default());
	app.resize(390.0);
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Draw));
	let nav = {
		let chrome = app.view().inner.chrome.as_ref().expect("chrome");
		app.ui.parent(chrome.undo).expect("the view pill")
	};
	for (x, y) in [(200.0, 450.0), (200.0, 120.0)] {
		app.squeeze(x, y);
		let more = app.one(".cv-pal-btn[aria-label=\"Options\"]");
		app.click(more);
		let fly = app.one(".cv-pal-opts");
		let (f, n) = (app.ui.rect(fly), app.ui.rect(nav));
		let near = |px: f32, lo: f32, len: f32| px > lo - 16.0 && px < lo + len + 16.0;
		assert!(!(near(x, f.x, f.w) && near(y, f.y, f.h)), "off the pen at ({x}, {y}): {f:?}");
		let apart = f.x >= n.x + n.w || n.x >= f.x + f.w || f.y >= n.y + n.h || n.y >= f.y + f.h;
		assert!(apart, "off the view pill: {f:?} {n:?}");
		app.key(Key::Escape, Modifiers::default());
		app.key(Key::Escape, Modifiers::default());
		app.settle();
	}
}

#[test]
fn escape_closes_the_flyout_then_the_palette() {
	let mut app = App::new(Snapshot::default(), Options::default());
	CanvasView::run(&mut app, 1, Command::Tool(Tool::Eraser));
	app.squeeze(500.0, 420.0);
	let more = app.one(".cv-pal-btn[aria-label=\"Options\"]");
	app.click(more);
	let partial = app.one(".cv-pal-fly .cv-tab[aria-label=\"Partial eraser\"]");
	app.click(partial);
	assert_eq!(app.view().editor().style().erase, crate::editor::EraseMode::Partial);
	let none = Modifiers::default();
	app.key(Key::Escape, none);
	assert!(app.ui.query_all(".cv-pal-fly").expect("parses").is_empty(), "one layer: the flyout");
	assert!(app.palette_open());
	app.key(Key::Escape, none);
	assert!(!app.palette_open(), "then the palette");
	assert_eq!(app.view().editor().tool(), Tool::Eraser, "the tool stays");
}
