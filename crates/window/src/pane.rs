//! [`Pane`]: any [`Doc`] behind one object-safe interface, so drivers run
//! an app's documents of different types side by side, plus the offscreen
//! capture every driver's `shot` uses.

use stencil_ui::{Document, InputEvent, Ui, a11y::accesskit::ActionRequest, color::Rgba, gfx};

use crate::{Doc, Menus, System, SystemEvent, Wake, clear_color};

/// A document as drivers see it (implemented for every [`Doc`]).
pub trait Pane {
	/// The document.
	fn doc(&mut self) -> &mut Document;
	/// Feeds one input event; returns whether a handler took it.
	fn input(&mut self, event: InputEvent) -> bool;
	/// Performs an assistive-technology action
	/// ([`Ui::accessibility_action`]); returns whether it was performed.
	fn accessibility_action(&mut self, request: &ActionRequest) -> bool;
	/// [`Doc::waker`].
	fn waker(&mut self, wake: Wake);
	/// [`Doc::tick`].
	fn tick(&mut self, now_ms: f64) -> bool;
	/// [`Doc::update`].
	fn update(&mut self, now_ms: f64) -> bool;
	/// [`Doc::refresh`].
	fn refresh(&mut self);
	/// [`Doc::appearance`].
	fn appearance(&mut self, dark: bool);
	/// [`Doc::background`].
	fn background(&mut self) -> Rgba;
	/// Document time (ms) of the earliest pending timer.
	fn next_timer_due(&mut self) -> Option<f64>;
	/// [`Doc::menus`].
	fn menus(&mut self) -> Option<&mut Menus>;
	/// [`Doc::menu_action`].
	fn menu_action(&mut self, id: &str);
	/// [`Doc::menu_closed`].
	fn menu_closed(&mut self);
	/// [`Doc::system`].
	fn system(&mut self) -> Option<&mut System>;
	/// [`Doc::system_event`].
	fn system_event(&mut self, event: &SystemEvent);
}

impl<D: Doc> Pane for D {
	fn doc(&mut self) -> &mut Document {
		self.ui()
	}

	fn input(&mut self, event: InputEvent) -> bool {
		self.ui().flush();
		Ui::handle_input(self, D::ui, event)
	}

	fn accessibility_action(&mut self, request: &ActionRequest) -> bool {
		self.ui().flush();
		Ui::accessibility_action(self, D::ui, request)
	}

	fn waker(&mut self, wake: Wake) {
		Doc::waker(self, wake);
	}

	fn tick(&mut self, now_ms: f64) -> bool {
		Doc::tick(self, now_ms)
	}

	fn update(&mut self, now_ms: f64) -> bool {
		Doc::update(self, now_ms)
	}

	fn refresh(&mut self) {
		Doc::refresh(self);
	}

	fn appearance(&mut self, dark: bool) {
		Doc::appearance(self, dark);
	}

	fn background(&mut self) -> Rgba {
		Doc::background(self)
	}

	fn next_timer_due(&mut self) -> Option<f64> {
		self.ui().next_timer_due()
	}

	fn menus(&mut self) -> Option<&mut Menus> {
		Doc::menus(self)
	}

	fn menu_action(&mut self, id: &str) {
		Doc::menu_action(self, id);
	}

	fn menu_closed(&mut self) {
		Doc::menu_closed(self);
	}

	fn system(&mut self) -> Option<&mut System> {
		Doc::system(self)
	}

	fn system_event(&mut self, event: &SystemEvent) {
		Doc::system_event(self, event);
	}
}

/// Renders `pane` offscreen at its viewport's device size as a window
/// showing it idle would: waits for the code highlighting and diagram
/// rasters worker threads are producing, paints again while layers settle,
/// hides the text caret (like Playwright's `caret: "hide"`).
pub fn capture(
	pane: &mut dyn Pane,
	gpu: &gfx::Gpu,
	renderer: &mut gfx::Renderer,
	transparent: bool,
) -> gfx::Image {
	let clear = clear_color(pane.background(), transparent);
	while stencil_kit::highlight::settle() {
		let now = pane.doc().now;
		pane.update(now);
	}
	let doc = pane.doc();
	doc.flush();
	doc.set_caret_hidden(true);
	doc.scene(gpu, renderer);
	while stencil_kit::settle_diagrams() {
		doc.scene(gpu, renderer);
	}
	if doc.paint.animating {
		doc.scene(gpu, renderer);
	}
	let (scale, [w, h]) = (doc.scale, doc.viewport);
	let px = |v: f32| (v * scale).round() as u32;
	let (scene, mut glyphs) = doc.frame(gpu, renderer);
	let image = renderer.render_to_image(gpu, scene, &mut glyphs, px(w), px(h), scale, clear);
	doc.set_caret_hidden(false);
	image
}

/// Frees `renderer`'s copies of `doc`'s images (before the document goes
/// away while the renderer stays).
pub fn release_images(doc: &mut Document, renderer: &mut gfx::Renderer) {
	for entry in doc.images.values_mut() {
		if let Some(id) = entry.uploaded.take() {
			renderer.remove_image(id);
		}
	}
}
