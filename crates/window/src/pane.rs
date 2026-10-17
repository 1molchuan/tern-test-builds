//! [`Pane`]: any [`Doc`] behind one object-safe interface, so drivers run
//! an app's documents of different types side by side, plus the offscreen
//! capture every driver's `shot` uses.

use stencil_thread::Wake;
use stencil_ui::{
	Document, InputEvent, NodeId, Ui, WebEvent, a11y::accesskit::ActionRequest, color::Rgba, gfx,
};

use crate::{
	Clipboard, Doc, Menus, RenderOptions, System, SystemEvent, WebCalls, WebReport, clear_color,
};

/// A document as drivers see it (implemented for every [`Doc`]).
pub trait Pane {
	/// The document.
	fn doc(&mut self) -> &mut Document;
	/// Feeds one input event; returns whether a handler took it.
	fn input(&mut self, event: InputEvent) -> bool;
	/// Performs an assistive-technology action
	/// ([`Ui::accessibility_action`]); returns whether it was performed.
	fn accessibility_action(&mut self, request: &ActionRequest) -> bool;
	/// Delivers what element `node`'s web view reported
	/// ([`Ui::web_event`]); returns whether a handler ran.
	fn web_event(&mut self, node: NodeId, event: WebEvent) -> bool;
	/// [`Doc::gpu`].
	fn gpu(&mut self, info: &gfx::GpuInfo);
	/// [`Doc::waker`].
	fn waker(&mut self, wake: Wake);
	/// [`Doc::tick`].
	fn tick(&mut self, now_ms: f64) -> bool;
	/// [`Doc::update`].
	fn update(&mut self, now_ms: f64) -> bool;
	/// [`Doc::refresh`].
	fn refresh(&mut self);
	/// Delivers the events stencil-ui queued ([`Ui::dispatch_pending`]);
	/// returns whether a handler ran.
	fn dispatch_pending(&mut self) -> bool;
	/// [`Doc::appearance`].
	fn appearance(&mut self, dark: bool);
	/// [`Doc::reduce_motion`].
	fn reduce_motion(&mut self, on: bool);
	/// [`Doc::reduce_transparency`].
	fn reduce_transparency(&mut self, on: bool);
	/// [`Doc::increase_contrast`].
	fn increase_contrast(&mut self, on: bool);
	/// [`Doc::differentiate_without_color`].
	fn differentiate_without_color(&mut self, on: bool);
	/// [`Doc::background`].
	fn background(&mut self) -> Rgba;
	/// [`Doc::render_options`].
	fn render_options(&mut self) -> RenderOptions;
	/// Document time (ms) of the earliest pending timer.
	fn next_timer_due(&mut self) -> Option<f64>;
	/// [`Doc::menus`].
	fn menus(&mut self) -> Option<&mut Menus>;
	/// [`Doc::menu_action`].
	fn menu_action(&mut self, id: &str);
	/// [`Doc::menu_closed`].
	fn menu_closed(&mut self);
	/// [`Doc::paste`].
	fn paste(&mut self, clipboard: &dyn Clipboard) -> bool;
	/// [`Doc::system`].
	fn system(&mut self) -> Option<&mut System>;
	/// [`Doc::system_event`].
	fn system_event(&mut self, event: &SystemEvent);
	/// [`Doc::web_calls`].
	fn web_calls(&mut self) -> Option<&mut WebCalls>;
	/// [`Doc::web_report`].
	fn web_report(&mut self, node: NodeId, report: WebReport);
}

impl<D: Doc> Pane for D {
	fn doc(&mut self) -> &mut Document {
		self.ui()
	}

	fn input(&mut self, event: InputEvent) -> bool {
		Ui::handle_input(self, D::ui, event)
	}

	fn accessibility_action(&mut self, request: &ActionRequest) -> bool {
		self.ui().flush();
		Ui::accessibility_action(self, D::ui, request)
	}

	fn web_event(&mut self, node: NodeId, event: WebEvent) -> bool {
		Ui::web_event(self, D::ui, node, event)
	}

	fn gpu(&mut self, info: &gfx::GpuInfo) {
		Doc::gpu(self, info);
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

	fn dispatch_pending(&mut self) -> bool {
		Ui::dispatch_pending(self, D::ui)
	}

	fn appearance(&mut self, dark: bool) {
		Doc::appearance(self, dark);
	}

	fn reduce_motion(&mut self, on: bool) {
		Doc::reduce_motion(self, on);
	}

	fn reduce_transparency(&mut self, on: bool) {
		Doc::reduce_transparency(self, on);
	}

	fn increase_contrast(&mut self, on: bool) {
		Doc::increase_contrast(self, on);
	}

	fn differentiate_without_color(&mut self, on: bool) {
		Doc::differentiate_without_color(self, on);
	}

	fn background(&mut self) -> Rgba {
		Doc::background(self)
	}

	fn render_options(&mut self) -> RenderOptions {
		Doc::render_options(self)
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

	fn paste(&mut self, clipboard: &dyn Clipboard) -> bool {
		Doc::paste(self, clipboard)
	}

	fn system(&mut self) -> Option<&mut System> {
		Doc::system(self)
	}

	fn system_event(&mut self, event: &SystemEvent) {
		Doc::system_event(self, event);
	}

	fn web_calls(&mut self) -> Option<&mut WebCalls> {
		Doc::web_calls(self)
	}

	fn web_report(&mut self, node: NodeId, report: WebReport) {
		Doc::web_report(self, node, report);
	}
}

/// Whether [`capture`] draws the focused field's text caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caret {
	/// Hidden, like Playwright's `caret: "hide"`: a shot does not depend on
	/// the blink's phase.
	Hidden,
	/// As the window shows it (a video's frames).
	Shown,
}

/// Renders `pane` offscreen at its viewport's device size as a window
/// showing it idle would: waits for the code highlighting, diagram rasters
/// and streamed models worker threads are producing (ticking the app at
/// `now_ms`, app time, while editable views have highlighting to pull), paints
/// again while layers settle, renders again when the glyph atlas ran out of
/// room.
pub fn capture(
	pane: &mut dyn Pane,
	gpu: &gfx::Gpu,
	renderer: &mut gfx::Renderer,
	transparent: bool,
	now_ms: f64,
	caret: Caret,
) -> gfx::Image {
	let clear = clear_color(pane.background(), transparent);
	renderer.set_options(gpu, &pane.render_options());
	// Each round pulls what landed; a pull can ask for more (lines lexed
	// while the viewport moved). A round that brings nothing new ends it.
	for _ in 0..TRACKER_ROUNDS {
		if !stencil_kit::highlight::settle_trackers() {
			break;
		}
		pane.tick(now_ms);
		let now = pane.doc().now;
		pane.update(now);
	}
	if stencil_kit::highlight::settle() {
		let now = pane.doc().now;
		pane.update(now);
	}
	// Streamed model fences show what their worker built when the app's
	// callbacks run; a round that brings nothing ends it.
	while stencil_kit::model::settle_models() {
		let now = pane.doc().now;
		pane.update(now);
	}
	let doc = pane.doc();
	doc.flush();
	let hide = caret == Caret::Hidden;
	if hide {
		doc.set_caret_hidden(true);
	}
	doc.scene(gpu, renderer);
	while stencil_kit::settle_diagrams() | stencil_kit::figure::settle_figures() {
		doc.scene(gpu, renderer);
	}
	if doc.paint.animating {
		doc.scene(gpu, renderer);
	}
	let (scale, [w, h]) = (doc.scale, doc.viewport);
	let px = |v: f32| (v * scale).round() as u32;
	let (scene, mut glyphs) = doc.frame(gpu, renderer);
	let first = renderer.render_to_image(gpu, scene, &mut glyphs, px(w), px(h), scale, clear);
	// Glyphs the atlas had no room for draw in the next frame, which makes
	// room and which the window renders at once.
	let image = if renderer.missing_glyphs() {
		renderer.render_to_image(gpu, scene, &mut glyphs, px(w), px(h), scale, clear)
	} else {
		first
	};
	if hide {
		doc.set_caret_hidden(false);
	}
	image
}

/// Most tick rounds [`capture`] spends pulling tracked highlighting (one
/// normally does; a viewport lexed while it moved takes a second).
const TRACKER_ROUNDS: usize = 4;

/// Frees `renderer`'s copies of `doc`'s images (before the document goes
/// away while the renderer stays).
pub fn release_images(doc: &mut Document, renderer: &mut gfx::Renderer) {
	for entry in doc.images.values_mut() {
		if let Some(id) = entry.uploaded.take() {
			renderer.remove_image(id);
		}
	}
}
