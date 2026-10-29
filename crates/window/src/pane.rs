//! [`Pane`]: any [`Doc`] behind one object-safe interface, so drivers run
//! an app's documents of different types side by side, plus the offscreen
//! capture every driver's `shot` uses.

use stencil_thread::Wake;
use stencil_ui::{
	Document, InputEvent, Ui,
	a11y::accesskit::ActionRequest,
	color::Rgba,
	gfx,
	settle::{Phase, settle},
};

use crate::{Clipboard, Doc, Lent, Menus, RenderOptions, clear_color};

/// A document as drivers see it (implemented for every [`Doc`]).
pub trait Pane {
	/// The document.
	fn doc(&mut self) -> &mut Document;
	/// Feeds one input event; returns whether a handler took it.
	fn input(&mut self, event: InputEvent) -> bool;
	/// Performs an assistive-technology action
	/// ([`Ui::accessibility_action`]); returns whether it was performed.
	fn accessibility_action(&mut self, request: &ActionRequest) -> bool;
	/// [`GpuPolicy::opened`](crate::GpuPolicy::opened).
	fn gpu_opened(&mut self, info: &gfx::GpuInfo);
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
	/// [`GpuPolicy::render_options`](crate::GpuPolicy::render_options).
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
	/// It lent to an extension's hook.
	fn lent(&mut self) -> Lent<'_>;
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

	fn gpu_opened(&mut self, info: &gfx::GpuInfo) {
		if let Some(gpu) = Doc::gpu(self) {
			gpu.opened(info);
		}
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
		crate::render_options(self)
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

	fn lent(&mut self) -> Lent<'_> {
		Lent::new(self)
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
/// showing it idle would: waits for what worker threads are producing by
/// running the registered settlers ([`stencil_ui::settle`]) phase by phase
/// (ticking the app at `now_ms`, app time, while [`Phase::Tick`] settlers
/// have work to pull), paints again while layers settle, renders again when
/// the glyph atlas ran out of room.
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
		if !settle(Phase::Tick) {
			break;
		}
		pane.tick(now_ms);
		let now = pane.doc().now;
		pane.update(now);
	}
	if settle(Phase::Update) {
		let now = pane.doc().now;
		pane.update(now);
	}
	// Updates show what workers built when the app's callbacks run; a round
	// that brings nothing ends it.
	while settle(Phase::Updates) {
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
	while settle(Phase::Scene) {
		doc.scene(gpu, renderer);
	}
	if doc.paint().animating {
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

/// Most tick rounds [`capture`] spends on [`Phase::Tick`] settlers (tracked
/// highlighting: one normally does; a viewport lexed while it moved takes a
/// second).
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
