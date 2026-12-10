//! [`ImageView`]: the image block's viewer.
//!
//! DOM: `.ed-img` holds the stage `.ed-img-stage` (`role=img`, named
//! "photo.jpg, 1920 by 1080", focusable; painted by `paint`, never laid out
//! per frame), the loading placeholder `.ed-img-ph` (after 50 ms, at the
//! fitted rectangle), the SVG error chip `.ed-img-err`, the animation strip
//! `.ed-anim` (on hover, focus, pause or a tap) and the `ⓘ` popover
//! `.ed-info` when open. Its toolbar controls (`.ed-img-tools`: the zoom
//! menu and `ⓘ`) sit in the file view's tools slot. Driven by a finger
//! ([`ImageView::set_touch`]) it adds `.ed-img-pill` there (`ⓘ` for the
//! host's facts sheet and the zoom chip `.ed-zchip`, Fit ⇄ 100%) and the
//! zoom HUD `.ed-img-hud` over the stage.
//!
//! Keys, while the image has focus (plain letters never reach it from a
//! text field, which holds the focus instead):
//!
//! | Keys | Action |
//! |---|---|
//! | ⌘+ / ⌘= / `=` , ⌘− / `-` | zoom one step (25 · 33 · 50 · 67 · 100 · 150 · 200 · 300 · 400 · 800 · 1600 · 3200%) about the center |
//! | ⌘0 / `0` | fit |
//! | `f` | fit ↔ 100% at the center (as smart magnify and double-click at the pointer) |
//! | `i` | the metadata popover |
//! | Space | play/pause an animation; held, the image pans with the pointer |
//! | ← / → | previous/next frame of a paused animation, or page of an unpanned multi-page TIFF; else pan |
//! | `[` / `]` | previous/next page of a multi-page TIFF |
//! | ↑ / ↓, `PageUp` / `PageDown`, Home / End | pan (`PageUp`/`PageDown` switch pages of an unpanned multi-page TIFF) |
//! | ⌘C | copy the image; ⇧⌘C the color under the pointer |
//! | Esc | close the popover |
//!
//! Pointer: pinch zooms about the fingers (past the range with resistance,
//! settling back), smart magnify and double-click show the picture large
//! where the host has a larger view ([`EditorHost::view_image`]), else
//! toggle fit ↔ 100% at the point on a spring, two-finger scroll pans
//! (rubber band, settling after the fingers rest), a mouse wheel pans too
//! or, where the host asks ([`ImageView::set_wheel_zoom`]), zooms about the
//! pointer, dragging pans with a fling; a touch pinches and pans the same,
//! and a tap shows the animation strip. Secondary click asks the host for
//! the context menu with the pixel under the pointer.

use std::{any::Any, borrow::Cow, path::Path, sync::Arc};

use stencil_code::{
	MenuContext, within,
	work::{self, Handle},
};
use stencil_color::Rgba8;
use stencil_icons::Icon;
use stencil_image::{Bitmap, Format, Info};
use stencil_kit::{
	IconButton, MenuItem, ToastLevel, motion::fling::VelocityTracker, toast, toast_level,
};
use stencil_math::{Rect, Size, Vec2};
use stencil_media::SvgFonts;
use stencil_thread::Wake;
use stencil_ui::{
	ClipboardData, Component, Event, EventKind, HasUi, InlineStyle, Key, NodeId, PointerButton,
	PointerType, ScrollPhase, Ui, css::Property as P, picture::Picture, ui,
};

use super::{
	anim::Player,
	camera::{Camera, STEPS},
	link::{Link, Member},
	meta::{self, Subject},
	paint::{self, Shared},
	pyramid::{Decode, Decoded, Live, Pyramid},
	vector::{self, Measure, Vector},
};
use crate::{
	EditorHost, ImageMut,
	file::{Failure, FailureKind},
};

/// How long a load may run before its placeholder shows (ms).
const PLACEHOLDER_MS: f64 = 50.0;
/// Arrow-key pan (CSS px); PageUp/PageDown pan 90% of the view.
const NUDGE: f32 = 48.0;
/// How long a tap keeps the animation strip up on touch screens (ms).
const STRIP_MS: f64 = 3_000.0;
/// Wait after the last edit before a live SVG preview re-renders (ms).
const LIVE_MS: f64 = 150.0;
/// How long the zoom HUD stays after a zoom chip's zoom lands (ms).
const HUD_MS: f64 = 1_000.0;

/// A zoom the view can be asked for ([`ImageView::zoom`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom {
	/// Contain in the view, never past 100%.
	Fit,
	/// One image pixel per point (dense images: two per point).
	Hundred,
	/// One image pixel per device pixel.
	Actual,
	/// A percentage (100 = [`Zoom::Hundred`]).
	Percent(f32),
}

/// What the status facts show for an image.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageFacts {
	/// Width in image px (SVG: CSS px).
	pub width:   u32,
	/// Height.
	pub height:  u32,
	/// `PNG`, `JPEG`, `GIF`, `WebP`, `SVG`.
	pub format:  &'static str,
	/// Bits per sample (0 for SVG).
	pub depth:   u8,
	/// The color type (`RGBA`, …; empty for SVG).
	pub color:   &'static str,
	/// The file's size.
	pub bytes:   u64,
	/// The zoom, in percent.
	pub zoom:    f32,
	/// The pixel under the pointer and its color.
	pub pointer: Option<(u32, u32, Rgba8)>,
	/// The shown frame (1-based) and the frame count, for animations.
	pub frame:   Option<(u32, u32)>,
	/// The shown page (1-based) and the page count, for multi-page images.
	pub page:    Option<(u32, u32)>,
}

impl ImageFacts {
	/// `PNG · 8-bit RGBA` (`SVG` for drawings).
	pub fn kind(&self) -> String {
		if self.depth == 0 {
			return self.format.to_owned();
		}
		stencil_i18n::tr!(
			"media_image.kind",
			format = self.format,
			depth = self.depth,
			color = meta::color_label(self.color)
		)
	}

	/// `812, 330  #3B6CFFFF` for the pixel under the pointer.
	pub fn readout(&self) -> Option<String> {
		self.pointer.map(|(x, y, c)| {
			stencil_i18n::tr!("media_image.pixel_readout", x = x, y = y, color = hex(c))
		})
	}
}

/// `#RRGGBBAA`.
pub fn hex(c: Rgba8) -> String {
	c.to_string().to_ascii_uppercase()
}

/// Image px per point for a file named `name` with headers `info`: an
/// `@2x`-style name (2–4×) wins; else a PNG's `pHYs` at a whole multiple
/// of 72 dpi (144 dpi → 2); else 1. Other formats' densities are print
/// metadata (a 300 dpi photo still shows at one pixel per point).
pub fn density(name: &str, info: &Info) -> f32 {
	let stem = Path::new(name)
		.file_stem()
		.and_then(|s| s.to_str())
		.unwrap_or("");
	if let Some(at) = stem.rfind('@')
		&& let Some(n) = stem[at + 1..]
			.strip_suffix('x')
			.and_then(|n| n.parse::<u8>().ok())
		&& (2..=4).contains(&n)
	{
		return f32::from(n);
	}
	if info.format == Format::Png
		&& let Some(dpi) = info.density
	{
		let r = dpi / 72.0;
		let n = r.round();
		if (2.0..=4.0).contains(&n) && (r - n).abs() < 0.05 {
			return n;
		}
	}
	1.0
}

/// The phone's parts ([`ImageView::set_touch`]): in the tools slot, which
/// is the pill there, `ⓘ` and the zoom chip; over the stage, the zoom HUD.
#[derive(Clone, Copy, Debug)]
struct TouchParts {
	/// `.ed-zchip`: the zoom chip, Fit ⇄ 100% (the pinch's visible twin).
	chip:   NodeId,
	/// The chip's label (`Fit`, `100%`).
	chip_t: NodeId,
	/// `.ed-img-hud`: the zoom shown for a moment after a chip's zoom.
	hud:    NodeId,
}

/// A zoom on a touch screen waiting to land: it ticks then (the chip's
/// shows its HUD a moment too).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Landing {
	/// A double tap's toggle.
	Tap,
	/// The zoom chip's.
	Chip,
}

/// What the view shows.
enum Content {
	/// Nothing yet.
	None,
	/// A still.
	Raster(Box<Pyramid>),
	/// An animation.
	Anim(Box<Player>),
	/// A drawing.
	Vector(Box<Vector>),
}

/// When the image appeared (every field: ms since [`ImageView::load`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timings {
	/// Full decode time on the worker.
	pub decode:      Option<f64>,
	/// Reduced (preview) decode time on the worker.
	pub preview:     Option<f64>,
	/// From `load` to the whole pyramid built.
	pub pyramid:     Option<f64>,
	/// From `load` to the EXIF thumbnail on screen.
	pub placeholder: Option<f64>,
	/// From `load` to the fitted picture (the cover level) on screen.
	pub visible:     Option<f64>,
	/// From `load` to the level the zoom needs on screen wherever the view
	/// looks.
	pub sharp:       Option<f64>,
}

/// The image view (see the module docs).
pub struct ImageView {
	/// `.ed-img`.
	root:          NodeId,
	/// `.ed-img-stage`.
	stage:         NodeId,
	/// `.ed-img-ph`.
	ph:            NodeId,
	/// `.ed-img-err`.
	err:           NodeId,
	/// `.ed-anim`.
	strip:         NodeId,
	/// The strip's counter.
	count:         NodeId,
	/// The strip's loop toggle.
	loop_btn:      NodeId,
	/// `.ed-img-tools`.
	tools:         NodeId,
	/// `.ed-page-nav` (shown when a multi-page image has more than one page).
	page_nav:      NodeId,
	/// Previous page button.
	page_prev:     NodeId,
	/// Next page button.
	page_next:     NodeId,
	/// Page counter (`1 / N`).
	page_count:    NodeId,
	/// The zoom menu's label.
	zoom_t:        NodeId,
	/// The `ⓘ` button.
	info_btn:      NodeId,
	/// The open popover.
	popover:       Option<NodeId>,
	/// What the painter draws.
	scene:         Shared,
	/// The camera, once the size is known.
	camera:        Option<Camera>,
	/// What is shown.
	content:       Content,
	/// The still decoder.
	decode:        Option<Handle<Decoded>>,
	/// The SVG parser and retained drawing builder.
	parse:         Option<Handle<Result<vector::Parsed, String>>>,
	/// A parsed SVG whose backdrop is being measured, shown once it is.
	measure:       Option<Measure>,
	/// The headers (rasters).
	info:          Option<Box<Info>>,
	/// Current 0-based page index (multi-page TIFFs).
	page:          u32,
	/// Total pages in the image (1 for single-page images).
	pages:         u32,
	/// The file's name.
	name:          String,
	/// The file.
	bytes:         Arc<[u8]>,
	/// Image px per point.
	density:       f32,
	/// Why it cannot be shown.
	failure:       Option<Failure>,
	/// A live SVG source waiting for the typing to pause, and when it may
	/// render.
	pending:       Option<(Arc<[u8]>, f64)>,
	/// The window's waker (from the last load).
	wake:          Wake,
	/// When the load started (ms), until something shows.
	opened:        Option<f64>,
	/// When the load started (ms).
	loaded:        Option<f64>,
	/// The shown still is the previous load's: the next pixels replace it.
	stale:         bool,
	/// Load timings.
	timings:       Timings,
	/// The pointer over the stage (stage px).
	pointer:       Option<Vec2>,
	/// The pixel under it.
	readout:       Option<(u32, u32, Rgba8)>,
	/// A copy waiting for the still's exact pixels to be decoded again: a
	/// [`Deferred`] for the host's type, run once they land.
	copy:          Option<Box<dyn Any>>,
	/// Facts changed since the host last looked.
	facts_dirty:   bool,
	/// Drag velocity.
	velocity:      VelocityTracker,
	/// Space is held (pan mode).
	space:         bool,
	/// The image panned while Space was held.
	space_moved:   bool,
	/// Shown zoom label (percent ×10).
	shown_zoom:    i32,
	/// Shown frame counter.
	shown_frame:   Option<(u32, u32)>,
	/// Shown page counter (`(page, pages)`).
	shown_page:    Option<(u32, u32)>,
	/// Hovered (the strip shows).
	hover:         bool,
	/// A tap raised the strip until then (ms).
	strip_until:   Option<f64>,
	/// The view's size last tick.
	view:          Size,
	/// A mouse wheel zooms about the pointer instead of panning.
	wheel_zoom:    bool,
	/// The host shows the color under the pointer ([`ImageView::set_readout`]).
	readout_shown: bool,
	/// Copy color asked for a color not read yet: it copies once read
	/// ([`copy_color`]).
	color_copy:    bool,
	/// In a picture-in-picture glance: fitted, no input.
	glance:        bool,
	/// Parked: hidden, only the cover resident.
	parked:        bool,
	/// The link whose views this one moves with (compare mode).
	link:          Option<Member>,
	/// A finger drives the view (a phone): see [`ImageView::set_touch`].
	touch:         bool,
	/// The phone's parts, mounted the first time a finger drives it.
	touch_parts:   Option<TouchParts>,
	/// A touch zoom in flight, ticking when it lands.
	landing:       Option<Landing>,
	/// A touch zoom crossed or landed on Fit or 100% since the host last
	/// looked: it plays a light tick ([`ImageView::take_detent`]).
	detent:        bool,
	/// The HUD shows until then (ms).
	hud_until:     Option<f64>,
	/// The chip's shown label: Fit, or the zoom (percent ×10).
	shown_chip:    Option<(bool, i32)>,
	/// Whether the stage's `pan` class is on, as [`Self::sync_chrome`]
	/// last wrote it (nothing else writes it); `None` before the first.
	shown_pan:     Option<bool>,
	/// The root's `strip` and `paused` classes as [`Self::sync_chrome`]
	/// last wrote them for an animation (nothing else writes them).
	shown_strip:   Option<(bool, bool)>,
	/// The draw list being built (swapped with the scene's on change).
	scratch:       Vec<paint::Draw>,
	/// Keeps the view's share of the GPU budget.
	_live:         Live,
}

/// Image view `id`, through the host.
fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut Ui<A>, &mut ImageView) -> R,
) -> Option<R> {
	let ImageMut { ui, view } = app.image(id)?;
	Some(f(ui, view))
}

impl ImageView {
	/// Mounts an empty view of block `id` into `parent`, its toolbar
	/// controls into `tools` (the file view's tools slot).
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, tools: NodeId, id: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-img"
				on:keydown={move |app: &mut A, ev| key(app, id, ev)}
				on:keyup={move |app: &mut A, ev| key_up(app, id, ev)}>
				<div ref=stage class="ed-img-stage" role="img" aria-label={stencil_i18n::tr!("media_image.image")} tabindex="0"
					on:pointerdown={move |app: &mut A, ev| down(app, id, ev)}
					on:pointermove={move |app: &mut A, ev| moved(app, id, ev)}
					on:pointerup={move |app: &mut A, ev| up(app, id, ev)}
					on:lostpointercapture={move |app: &mut A, _| lost(app, id)}
					on:pointerenter={move |app: &mut A, _| hover(app, id, true)}
					on:pointerleave={move |app: &mut A, _| hover(app, id, false)}
					on:dblclick={move |app: &mut A, ev| toggle_at(app, id, ev)}
					on:wheel={move |app: &mut A, ev| wheel(app, id, ev)}/>
				<div ref=ph class="ed-img-ph" aria-hidden="true"/>
				<div ref=err class="ed-img-err" role="status"/>
				<div ref=strip class="ed-anim" role="toolbar" aria-label={stencil_i18n::tr!("media_image.animation")}
					on:pointerdown={|_app: &mut A, ev| ev.stop()}>
					<span ref=previous_slot/>
					<span ref=play_slot/>
					<span ref=next_slot/>
					<span ref=count class="ed-anim-n"/>
					<span ref=repeat_slot/>
				</div>
			</div>
		);
		let previous = IconButton::default()
			.icon(Icon::FramePrev)
			.title(stencil_i18n::tr!("media_image.previous_frame"))
			.mount(ui, r.previous_slot);
		ui.on(previous, EventKind::Click, move |app: &mut A, _| step(app, id, false));
		let play_btn = IconButton::default()
			.icon(Icon::Pause)
			.title(stencil_i18n::tr!("media_image.play_pause"))
			.mount(ui, r.play_slot);
		ui.add_class(play_btn, "ed-play");
		let play_icon = Component::<A>::mount(Icon::Play, ui, play_btn).root;
		ui.add_class(play_icon, "ed-resume");
		ui.set_attr(play_icon, "aria-hidden", "true");
		ui.on(play_btn, EventKind::Click, move |app: &mut A, ev| play(app, id, ev.time));
		let next = IconButton::default()
			.icon(Icon::FrameNext)
			.title(stencil_i18n::tr!("media_image.next_frame"))
			.mount(ui, r.next_slot);
		ui.on(next, EventKind::Click, move |app: &mut A, _| step(app, id, true));
		let repeat_btn = IconButton::default()
			.icon(Icon::Repeat)
			.label(stencil_i18n::tr!("media_image.loop"))
			.mount(ui, r.repeat_slot);
		ui.add_class(repeat_btn, "ed-loop");
		ui.set_attr(repeat_btn, "aria-pressed", "false");
		ui.on(repeat_btn, EventKind::Click, move |app: &mut A, _| repeat(app, id));
		ui.on(r.stage, EventKind::Magnify, move |app: &mut A, ev: &mut Event| magnify(app, id, ev));
		ui.on(r.stage, EventKind::SmartMagnify, move |app: &mut A, ev: &mut Event| {
			toggle_at(app, id, ev);
		});
		let t = ui!(ui, tools =>
			<span class="ed-img-tools">
				<span ref=page_nav class="ed-page-nav" role="group" aria-label={stencil_i18n::tr!("media_image.pages")}
					on:pointerdown={|_app: &mut A, ev| ev.stop()}>
					<span ref=page_prev_slot/>
					<span ref=page_count class="ed-page-n"/>
					<span ref=page_next_slot/>
				</span>
				<button ref=zoom class="ed-zoom" title={stencil_i18n::tr!("media_image.zoom_hint")} aria-label={stencil_i18n::tr!("media_image.zoom")} aria-haspopup="menu"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}
					on:click={move |app: &mut A, ev| zoom_menu(app, id, ev)}>
					<span ref=zoom_t class="ed-zoom-t"/><i:chev/>
				</button>
				<span ref=info_slot/>
			</span>
		);
		let page_prev = IconButton::default()
			.icon(Icon::ArrowLeft)
			.title(stencil_i18n::tr!("media_image.previous_page"))
			.mount(ui, t.page_prev_slot);
		ui.set_attr(page_prev, "disabled", true);
		ui.on(page_prev, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(page_prev, EventKind::Click, move |app: &mut A, _| {
			with(app, id, |ui, v| v.step_page(ui, -1));
		});
		let page_next = IconButton::default()
			.icon(Icon::ArrowRight)
			.title(stencil_i18n::tr!("media_image.next_page"))
			.mount(ui, t.page_next_slot);
		ui.set_attr(page_next, "disabled", true);
		ui.on(page_next, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(page_next, EventKind::Click, move |app: &mut A, _| {
			with(app, id, |ui, v| v.step_page(ui, 1));
		});
		let info_btn = IconButton::default()
			.icon(Icon::Info)
			.title(stencil_i18n::tr!("media_common.info_hint"))
			.mount(ui, t.info_slot);
		ui.add_class(info_btn, "ed-info-btn");
		ui.set_attr(info_btn, "aria-expanded", "false");
		ui.on(info_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(info_btn, EventKind::Click, move |app: &mut A, _| {
			info(app, id);
		});
		// Until the size is known the image will open fitted.
		ui.set_text(t.zoom_t, &stencil_i18n::tr!("media_image.fit"));
		let scene = Shared::default();
		ui.set_painted(r.stage, paint::StagePainted::new(&scene));
		Self {
			root: r.root,
			stage: r.stage,
			ph: r.ph,
			err: r.err,
			strip: r.strip,
			count: r.count,
			loop_btn: repeat_btn,
			tools: t.root,
			page_nav: t.page_nav,
			page_prev,
			page_next,
			page_count: t.page_count,
			zoom_t: t.zoom_t,
			info_btn,
			popover: None,
			scene,
			camera: None,
			content: Content::None,
			decode: None,
			parse: None,
			measure: None,
			info: None,
			page: 0,
			pages: 1,
			name: String::new(),
			bytes: Arc::from(&[][..]),
			density: 1.0,
			failure: None,
			pending: None,
			wake: Wake::Noop,
			opened: None,
			loaded: None,
			stale: false,
			timings: Timings::default(),
			pointer: None,
			readout: None,
			copy: None,
			facts_dirty: false,
			velocity: VelocityTracker::default(),
			space: false,
			space_moved: false,
			shown_zoom: i32::MIN,
			shown_frame: None,
			shown_page: None,
			hover: false,
			strip_until: None,
			view: Size::new(0.0, 0.0),
			wheel_zoom: false,
			readout_shown: false,
			color_copy: false,
			glance: false,
			parked: false,
			link: None,
			touch: false,
			touch_parts: None,
			landing: None,
			detent: false,
			hud_until: None,
			shown_chip: None,
			shown_pan: None,
			shown_strip: None,
			scratch: Vec::new(),
			_live: Live::new(),
		}
	}

	/// `.ed-img`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// `.ed-img-tools`: its toolbar controls (the viewer hides them with
	/// the view).
	pub(super) const fn tools(&self) -> NodeId {
		self.tools
	}

	/// Removes the view and its toolbar controls, releasing its textures.
	pub fn unmount<A: 'static>(mut self, ui: &mut Ui<A>) {
		self.release(ui);
		for node in [self.root, self.tools].into_iter().chain(self.popover) {
			if ui.contains(node) {
				ui.remove(node);
			}
		}
	}

	/// Gives the image keyboard focus.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.stage);
	}

	/// Whether a finger drives the view (a phone, `.ed.touch`): the tools
	/// slot (the pill there) shows `ⓘ` (the host's [`FileAction::Info`]
	/// sheet) and the zoom chip in place of the zoom menu and the popover's
	/// `ⓘ`; zooms settle on the smooth spring (.5, 0); pinches tick crossing
	/// Fit and 100%, double taps and the chip on landing
	/// ([`Self::take_detent`]).
	///
	/// [`FileAction::Info`]: crate::FileAction::Info
	pub fn set_touch<A: EditorHost>(&mut self, ui: &mut Ui<A>, on: bool, id: u64) {
		self.touch = on;
		if on && self.touch_parts.is_none() {
			self.touch_parts = Some(mount_touch(ui, self.root, self.tools, id));
			self.shown_chip = None;
			self.shown_zoom = i32::MIN;
		}
	}

	/// Whether a touch zoom crossed or landed on Fit or 100% since the last
	/// call: the host plays a light tick (`Feel::Light`).
	pub const fn take_detent(&mut self) -> bool {
		std::mem::replace(&mut self.detent, false)
	}

	/// The zoom chip: Fit ⇄ 100% (or the other level) about the center on
	/// the smooth spring, the HUD showing the zoom until a second after it
	/// lands.
	fn chip<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let Some(cam) = &mut self.camera else {
			return;
		};
		cam.stop();
		cam.toggle(cam.center());
		self.landing = Some(Landing::Chip);
		self.hud_until = None;
		if let Some(p) = self.touch_parts {
			ui.add_class(p.hud, "on");
		}
		ui.mark_paint(self.stage);
	}

	/// Makes a mouse wheel zoom about the pointer instead of panning, for
	/// hosts where the image is the whole view (Tern's lightbox); trackpad
	/// scrolls still pan. Off at first.
	pub const fn set_wheel_zoom(&mut self, on: bool) {
		self.wheel_zoom = on;
	}

	/// Keeps the color under the pointer current ([`ImageFacts::pointer`])
	/// for a host that shows it. An SVG's is drawn off screen and read back
	/// from the GPU each time a zoom or pan settles, waiting for the frames
	/// before it, so without this an SVG reads its color only for Copy
	/// color. Off at first.
	pub const fn set_readout(&mut self, on: bool) {
		self.readout_shown = on;
	}

	/// Moves this view's zoom and pan with every other view on `link` (or
	/// on its own again with `None`): whichever view the user zooms or pans
	/// leads, the others follow in the same frame (see [`super::link`]).
	/// A view joining a link that already shows something takes that view.
	/// Tick linked views together with [`super::link::tick`].
	pub fn link(&mut self, link: Option<&Link>) {
		self.link = link.map(|l| Member::new(l.clone()));
	}

	/// Whether another view on this one's link moved since it last ticked.
	pub(super) fn link_behind(&self) -> bool {
		self.link.as_ref().is_some_and(Member::behind)
	}

	/// Shows `bytes`, the file `name` (fetched by the host): a raster
	/// decodes on the worker, anything else parses as SVG. `waker` wakes
	/// the window as results land.
	pub fn load<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: Arc<[u8]>, name: &str, waker: &Wake) {
		let _span = tracing::debug_span!("image_load", name, bytes = bytes.len()).entered();
		self.wake = waker.clone();
		name.clone_into(&mut self.name);
		self.failure = None;
		self.pending = None;
		self.opened = Some(ui.now);
		self.loaded = Some(ui.now);
		self.stale = true;
		self.timings = Timings::default();
		self.readout = None;
		self.color_copy = false;
		self.copy = None;
		self.bytes = Arc::clone(&bytes);
		self.measure = None;
		self.page = 0;
		self.pages = 1;
		self.shown_page = None;
		ui.remove_class(self.page_nav, "on");
		let format = Format::sniff(&bytes).or_else(|| {
			Path::new(name)
				.extension()
				.and_then(|e| e.to_str())
				.and_then(Format::from_extension)
		});
		if let Some(format) = format {
			self.parse = None;
			// The fitted size in device px (the window's until laid out),
			// for the preview's scale.
			let stencil_ui::gfx::Size { w, h } = match ui.box_size(self.stage) {
				s if s.w > 0.0 && s.h > 0.0 => s,
				_ => ui.viewport,
			};
			let target = Size::new(w * ui.scale, h * ui.scale);
			self.decode = Some(work::spawn(Decode::new(bytes, format, target), waker.clone()));
		} else {
			self.decode = None;
			let fonts = SvgFonts::of(&mut ui.fonts);
			self.parse = Some(work::spawn(vector::Parse { bytes, fonts }, waker.clone()));
		}
		ui.add_class(self.root, "loading");
		self.facts_dirty = true;
	}

	/// The SVG's source changed in the Source buffer: the preview renders it
	/// once typing pauses for 150 ms, keeping the last good drawing on a
	/// parse error (the error shows in a chip).
	pub fn set_svg_source<A: 'static>(&mut self, ui: &mut Ui<A>, text: &str, waker: &Wake) {
		self.wake = waker.clone();
		let due = ui.now + LIVE_MS;
		self.pending = Some((Arc::from(text.as_bytes()), due));
		ui.wake_at(due);
	}

	/// Current 0-based page index (`0` for single-page images).
	pub const fn page(&self) -> u32 {
		self.page
	}

	/// Total pages in the image (`1` for single-page images; `> 1` for
	/// multi-page TIFFs).
	pub const fn pages(&self) -> u32 {
		self.pages
	}

	/// Switches a multi-page image (such as a multi-page TIFF) to 0-based
	/// `page`, reloading its pixels on the worker.
	pub fn set_page<A: 'static>(&mut self, ui: &mut Ui<A>, page: u32) {
		if self.pages <= 1 {
			return;
		}
		let next = page.min(self.pages - 1);
		if next == self.page {
			return;
		}
		let Some(format) = self.info.as_ref().map(|i| i.format) else {
			return;
		};
		self.page = next;
		self.failure = None;
		self.opened = Some(ui.now);
		self.loaded = Some(ui.now);
		self.stale = true;
		self.timings = Timings::default();
		self.readout = None;
		self.color_copy = false;
		self.copy = None;
		let stencil_ui::gfx::Size { w, h } = match ui.box_size(self.stage) {
			s if s.w > 0.0 && s.h > 0.0 => s,
			_ => ui.viewport,
		};
		let target = Size::new(w * ui.scale, h * ui.scale);
		self.decode = Some(work::spawn(
			Decode::for_page(Arc::clone(&self.bytes), format, target, next),
			self.wake.clone(),
		));
		ui.add_class(self.root, "loading");
		self.facts_dirty = true;
	}

	/// Advances or rewinds a multi-page image by `delta` pages.
	pub fn step_page<A: 'static>(&mut self, ui: &mut Ui<A>, delta: i32) {
		if self.pages <= 1 {
			return;
		}
		let next = self.page.saturating_add_signed(delta).min(self.pages - 1);
		self.set_page(ui, next);
	}

	/// The image's size at 100% (CSS px), for picture-in-picture's aspect.
	pub fn intrinsic(&self) -> Option<Size> {
		let cam = self.camera.as_ref()?;
		let size = cam.size();
		Some(size * cam.unit())
	}

	/// Where the image is in the view, in stage CSS px (for overlays and
	/// compare checks); `None` before its size is known.
	pub fn image_rect(&self) -> Option<Rect> {
		self.camera.as_ref().map(Camera::rect)
	}

	/// Whether a press at viewport (`x`, `y`) with event `target` landed on the
	/// bare stage, off the picture (a lightbox closes on it).
	pub fn bare_at<A: 'static>(&self, ui: &Ui<A>, target: NodeId, x: f32, y: f32) -> bool {
		if target != self.stage {
			return false;
		}
		let (Some(cam), Some(p)) = (self.camera.as_ref(), self.local(ui, x, y)) else {
			return true;
		};
		let r = cam.rect();
		p.x < r.x || p.y < r.y || p.x > r.right() || p.y > r.bottom()
	}

	/// Why the image cannot be shown (for the file view's error card).
	pub const fn failure(&self) -> Option<&Failure> {
		self.failure.as_ref()
	}

	/// Whether the load finished its background work: nothing decoding,
	/// parsing or waiting for typing to pause, and the picture on screen
	/// at the zoom's level (a still sharp, an animation's first frame with
	/// the frames ahead of it decoded, a retained drawing) or its failure
	/// card up. Hidden (parked), there is nothing to wait for, unless an
	/// animation waits for a box to show its first frame in
	/// ([`Self::unshown`]). Scenarios settle on it.
	pub fn settled(&self) -> bool {
		self.decode.is_none()
			&& self.parse.is_none()
			&& self.measure.is_none()
			&& self.pending.is_none()
			&& ((self.parked && !self.unshown())
				|| self.failure.is_some()
				|| match &self.content {
					Content::Raster(p) => p.sharp(),
					Content::Anim(p) => p.visible() && p.decoded(),
					Content::Vector(_) => true,
					Content::None => false,
				})
	}

	/// Whether an animation waits for a box to show its first frame in: the
	/// view had none (parked, as in a split still opening) before any frame
	/// showed. Its playback starts once one does, so a scenario waits for it
	/// on the document clock rather than letting it start mid-shot.
	pub fn unshown(&self) -> bool {
		self.parked && matches!(&self.content, Content::Anim(p) if !p.visible())
	}

	/// Whether a live SVG source waits for the typing to pause before it
	/// renders (on the document clock).
	pub const fn debouncing(&self) -> bool {
		self.pending.is_some()
	}

	/// Load timings (perf checks).
	pub const fn timings(&self) -> Timings {
		self.timings
	}

	/// Decoded animation frames held (perf checks: at most 8).
	pub fn resident_frames(&self) -> usize {
		match &self.content {
			Content::Anim(p) => p.resident(),
			_ => 0,
		}
	}

	/// Texture bytes a still keeps on the GPU.
	pub fn gpu_bytes(&self) -> usize {
		match &self.content {
			Content::Raster(p) => p.gpu_bytes(),
			_ => 0,
		}
	}

	/// The header's `1920 × 1080` summary.
	pub fn summary(&self) -> String {
		let f = self.facts();
		if f.width == 0 {
			String::new()
		} else {
			stencil_i18n::tr!("media_common.dimensions", width = f.width, height = f.height)
		}
	}

	/// Whether the facts changed since the last call (zoom, frame, a
	/// pointer readout moved by a pan): the host re-reads [`Self::facts`].
	pub const fn take_facts_changed(&mut self) -> bool {
		std::mem::replace(&mut self.facts_dirty, false)
	}

	/// The status facts.
	pub fn facts(&self) -> ImageFacts {
		let bytes = self.bytes.len() as u64;
		let zoom = self.camera.as_ref().map_or(100.0, |c| c.zoom() * 100.0);
		match (&self.content, &self.info) {
			(Content::Vector(v), _) => {
				let Size { w, h } = v.size();
				ImageFacts {
					width: w.round() as u32,
					height: h.round() as u32,
					format: "SVG",
					bytes,
					zoom,
					pointer: self.readout,
					..ImageFacts::default()
				}
			},
			(_, Some(info)) => ImageFacts {
				width: info.width,
				height: info.height,
				format: info.format.label(),
				depth: info.depth,
				color: info.color.label(),
				bytes,
				zoom,
				pointer: self.readout,
				frame: match &self.content {
					Content::Anim(p) => Some((p.index() + 1, p.count)),
					_ => None,
				},
				page: (self.pages > 1).then_some((self.page + 1, self.pages)),
			},
			_ => ImageFacts { bytes, ..ImageFacts::default() },
		}
	}

	/// Zooms to `zoom` about `anchor` (stage px; the center when `None`).
	pub fn zoom<A: 'static>(&mut self, ui: &mut Ui<A>, zoom: Zoom, anchor: Option<Vec2>) {
		let dpr = ui.scale;
		let Some(cam) = &mut self.camera else {
			return;
		};
		let at = anchor.unwrap_or_else(|| cam.center());
		match zoom {
			Zoom::Fit => cam.fit(false),
			Zoom::Hundred => cam.zoom_to(1.0, at, false),
			Zoom::Actual => cam.zoom_to(1.0 / (dpr.max(0.1) * cam.unit()), at, false),
			Zoom::Percent(p) => cam.zoom_to(p / 100.0, at, false),
		}
		ui.mark_paint(self.stage);
	}

	/// Whether the picture is fitted to the view (it opens so; Fit and a
	/// pinch or double-tap settling there return to it).
	pub fn fitted(&self) -> bool {
		self.camera.as_ref().is_none_or(Camera::is_fit)
	}

	/// Whether the picture is larger than the view on some axis, so a drag
	/// or two-finger scroll pans it (the lightbox pulls one that is not).
	pub fn pannable(&self) -> bool {
		self.camera.as_ref().is_some_and(Camera::pannable)
	}

	/// Whether a pinch reached the end of the zoom range since the last
	/// call ([`Camera::take_limit`]).
	pub fn take_zoom_limit(&mut self) -> bool {
		self.camera.as_mut().is_some_and(Camera::take_limit)
	}

	/// Zooms one step in or out about the center (⌘+, ⌘−).
	pub fn step_zoom<A: 'static>(&mut self, ui: &mut Ui<A>, up: bool) {
		let Some(next) = self.camera.as_ref().and_then(|c| c.step(up)) else {
			return;
		};
		self.zoom(ui, Zoom::Percent(next * 100.0), None);
	}

	/// The pixel under stage point `at`, with its color when known now: a
	/// still's from its exact pixels, decoded again when released; an SVG's
	/// from a block read back from the GPU, only where the host shows the
	/// readout or Copy color waits for it.
	fn read<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		at: Option<Vec2>,
		dpr: f32,
	) -> Option<(u32, u32, Rgba8)> {
		let at = at?;
		let cam = self.camera.as_ref()?;
		let (x, y) = cam.pixel_at(at)?;
		let pixel = |b: &Bitmap| (x < b.width && y < b.height).then(|| (x, y, b.pixel(x, y)));
		let probe = self.readout_shown || self.color_copy;
		match &mut self.content {
			Content::Vector(v) if probe => {
				let settled = !cam.moving() && !cam.dragging();
				let (p, k) = (cam.to_image(at), cam.pose().k);
				v.probe(ui, p, k * dpr, settled, &self.wake)
					.map(|c| (x, y, c))
			},
			Content::Raster(p) => pixel(&*p.exact(&self.wake)?),
			Content::Anim(p) => pixel(&**p.bitmap()?),
			Content::Vector(_) | Content::None => None,
		}
	}

	/// The hovered color for Copy color; one not read yet (an SVG's, a
	/// still's released pixels) is asked for and copied once it lands
	/// ([`Self::tick`]).
	fn color_to_copy<A: 'static>(&mut self, ui: &mut Ui<A>) -> Option<String> {
		if self.readout.is_none() && self.pointer.is_some() {
			self.color_copy = true;
			self.readout = self.read(ui, self.pointer, ui.scale);
			self.facts_dirty |= self.readout.is_some();
		}
		let hex = self.hovered_hex();
		self.color_copy &= hex.is_none();
		hex
	}

	/// Advances the view to `now` (ms): lands worker results, moves the
	/// camera, keeps the GPU and the painter in step, plays animations.
	/// Returns whether frames are needed (motion, uploads in progress).
	pub fn tick<A: HasUi>(&mut self, ui: &mut Ui<A>, now: f64) -> bool {
		work::drive(ui);
		let mut more = false;
		self.land(ui, now);
		if let Some((_, due)) = self.pending {
			if now >= due {
				if let Some((bytes, _)) = self.pending.take() {
					let fonts = SvgFonts::of(&mut ui.fonts);
					self.parse = Some(work::spawn(vector::Parse { bytes, fonts }, self.wake.clone()));
				}
			} else {
				ui.wake_at(due);
			}
		}
		let Some(cam) = &mut self.camera else {
			return more;
		};
		let size = ui.box_size(self.stage);
		if size.is_empty() {
			// Hidden (another tab, another mode): only the cover stays.
			if !self.parked {
				self.parked = true;
				if let Content::Raster(p) = &mut self.content {
					p.park(ui);
				}
			}
			return false;
		}
		self.parked = false;
		if size != self.view {
			self.view = size;
			self.glance = within(ui, self.root, "pip-glance");
			if self.glance {
				cam.fit(true);
			}
		}
		cam.set_view(size);
		cam.set_elastic(ui.host_config().prefs.rubber_band);
		cam.set_smooth(self.touch);
		more |= cam.tick(now);
		if !cam.moving()
			&& let Some(landing) = self.landing.take()
		{
			self.detent = true;
			if landing == Landing::Chip {
				self.hud_until = Some(now + HUD_MS);
			}
		}
		if let Some(until) = self.hud_until {
			if now >= until {
				self.hud_until = None;
				if let Some(p) = self.touch_parts {
					ui.remove_class(p.hud, "on");
				}
			} else {
				ui.wake_at(until);
			}
		}
		if let Some(member) = &mut self.link {
			member.sync(cam);
		}
		let dpr = ui.scale.max(0.1);
		// A picture-in-picture move defers work that repaints.
		let moving = within(ui, self.root, "pip-moving");
		let cam = &*cam;
		let mut scene = self.scene.borrow_mut();
		let mut changed = false;
		let mut probed = false;
		let mut backdrop = scene.backdrop;
		if let Content::Vector(v) = &mut self.content {
			changed = scene
				.svg
				.as_ref()
				.is_none_or(|svg| !svg.ptr_eq(&v.parsed.svg));
			if changed {
				scene.svg = Some(v.parsed.svg.clone());
				scene.draws.clear();
			}
			probed = v.probed();
			backdrop = v.backdrop;
		} else if !moving {
			// Built into the spare list, swapped in when it differs: no
			// allocation per frame.
			let next = &mut self.scratch;
			match &mut self.content {
				Content::Raster(p) => {
					// An update that changed nothing leaves the spare list
					// as it was: there is nothing to compare.
					let update = p.update(ui, cam, dpr, &self.wake, next);
					more |= update.pending;
					probed = p.take_landed();
					backdrop = p.backdrop;
					changed = update.drawn && *next != scene.draws;
				},
				Content::Anim(p) => {
					let level = if cam.zoom() >= 1.0 {
						0
					} else {
						super::camera::level(cam.pose().k * dpr, 8)
					};
					changed = p.update(ui, now, level, &self.wake, next);
					// A frame overdue waits for its decode, whose wake brings
					// the tick that shows it: no frames until then.
					if let Some(due) = p.due().filter(|&due| due > now) {
						ui.wake_at(due);
					}
					backdrop = p.backdrop();
				},
				Content::Vector(_) | Content::None => {},
			}
			if changed {
				std::mem::swap(&mut scene.draws, next);
			}
		}
		let pose = cam.pose();
		let zoom = cam.zoom();
		let nearest = zoom >= 1.0 - 1e-4 && !matches!(self.content, Content::Vector(_));
		let repaint = scene.pose != Some(pose)
			|| scene.nearest != nearest
			|| scene.backdrop != backdrop
			|| changed;
		if repaint {
			scene.pose = Some(pose);
			scene.backdrop = backdrop;
			scene.size = cam.size();
			scene.zoom = zoom;
			scene.nearest = nearest;
			scene.cell = if matches!(self.content, Content::Vector(_)) {
				0.0
			} else {
				1.0
			};
		}
		drop(scene);
		if repaint {
			ui.mark_paint(self.stage);
		}
		// The pixel under a still pointer moves with the image; an SVG
		// answers asynchronously at the current camera scale, a still once
		// its exact pixels land.
		if self.pointer.is_some() && (repaint || probed) {
			let readout = self.read(ui, self.pointer, dpr);
			if readout != self.readout {
				self.readout = readout;
				self.facts_dirty = true;
			}
		}
		if self.color_copy
			&& let Some(hex) = self.hovered_hex()
		{
			self.color_copy = false;
			copied_color(ui, &hex);
		}
		if let Content::Raster(p) = &self.content
			&& p.held()
			&& let Some(copy) = self.copy.take()
			&& let Ok(copy) = copy.downcast::<Deferred<A>>()
		{
			ui.after(0.0, *copy);
		}
		let visible = match &self.content {
			Content::Raster(p) => p.visible(),
			Content::Anim(p) => p.visible(),
			Content::Vector(_) => true,
			Content::None => false,
		};
		if let Content::Raster(p) = &self.content
			&& let Some(at) = self.loaded
		{
			if self.timings.placeholder.is_none() && p.placeholder() {
				self.timings.placeholder = Some(now - at);
				// The thumbnail stands in for the loading placeholder.
				ui.remove_class(self.ph, "on");
			}
			if self.timings.sharp.is_none() && p.sharp() {
				self.timings.sharp = Some(now - at);
			}
		}
		if visible && let Some(at) = self.opened.take() {
			self.timings.visible = Some(now - at);
			ui.remove_class(self.root, "loading");
			ui.remove_class(self.ph, "on");
		} else if let Some(at) = self.opened {
			if self.timings.placeholder.is_some() {
				// The thumbnail shows meanwhile.
			} else if now - at >= PLACEHOLDER_MS {
				self.place_placeholder(ui);
			} else {
				ui.wake_at(at + PLACEHOLDER_MS);
			}
		}
		self.sync_chrome(ui, now);
		more
	}

	/// Shows the placeholder at the fitted rectangle.
	fn place_placeholder<A: 'static>(&self, ui: &mut Ui<A>) {
		let Some(cam) = &self.camera else {
			return;
		};
		if ui.has_class(self.ph, "on") {
			return;
		}
		let r = cam.rect();
		ui.set_style(
			self.ph,
			InlineStyle::new()
				.with(P::Left, r.x)
				.with(P::Top, r.y)
				.with(P::Width, r.w)
				.with(P::Height, r.h),
		);
		ui.add_class(self.ph, "on");
	}

	/// The zoom label, the frame counter and the strip.
	fn sync_chrome<A: 'static>(&mut self, ui: &mut Ui<A>, now: f64) {
		if let Some(cam) = &self.camera {
			let pct = (cam.zoom() * 1000.0).round() as i32;
			let zoom_text = if pct == self.shown_zoom {
				None
			} else {
				self.shown_zoom = pct;
				let text = percent(cam.zoom());
				ui.set_text(self.zoom_t, &text);
				if let Some(p) = self.touch_parts {
					ui.set_text(p.hud, &text);
				}
				self.facts_dirty = true;
				Some(text)
			};
			// The chip reads Fit while fitted, else the zoom.
			let chip = (cam.is_fit(), if cam.is_fit() { 0 } else { pct });
			if let Some(p) = self.touch_parts
				&& self.shown_chip != Some(chip)
			{
				self.shown_chip = Some(chip);
				let text = if chip.0 {
					stencil_i18n::tr!("media_image.fit")
				} else {
					Cow::Owned(zoom_text.unwrap_or_else(|| percent(cam.zoom())))
				};
				ui.set_attr(
					p.chip,
					"aria-label",
					stencil_i18n::tr!("media_image.zoom_value", text = &text),
				);
				ui.set_text(p.chip_t, &text);
			}
			// Written when it changes: an idle tick interns no class name.
			let pan = cam.pannable();
			if self.shown_pan != Some(pan) {
				self.shown_pan = Some(pan);
				ui.toggle_class(self.stage, "pan", pan);
			}
		}
		let page_state = (self.page, self.pages);
		if self.shown_page != Some(page_state) {
			self.shown_page = Some(page_state);
			let multi = self.pages > 1;
			ui.toggle_class(self.page_nav, "on", multi);
			if multi {
				let label =
					stencil_i18n::tr!("media_image.page_of", page = self.page + 1, total = self.pages);
				ui.set_text(self.page_count, &label);
				ui.set_attr(self.page_prev, "disabled", self.page == 0);
				ui.set_attr(self.page_next, "disabled", self.page + 1 >= self.pages);
			}
		}
		if let Content::Anim(p) = &self.content {
			let tapped = self.strip_until.is_some_and(|until| now < until);
			if !tapped {
				self.strip_until = None;
			}
			let up = self.hover || !p.playing || tapped;
			let strip = (up, !p.playing);
			if self.shown_strip != Some(strip) {
				self.shown_strip = Some(strip);
				ui.toggle_class(self.root, "strip", up);
				ui.toggle_class(self.root, "paused", !p.playing);
			}
			if up {
				let frame = Some((p.index() + 1, p.count));
				if frame != self.shown_frame {
					self.shown_frame = frame;
					let label = stencil_i18n::tr!(
						"media_image.frame_counter",
						frame = p.index() + 1,
						total = p.count
					);
					ui.set_text(self.count, &label);
					self.facts_dirty = true;
				}
			} else if p.playing {
				// The counter is hidden; the facts still follow the frame.
				self.facts_dirty = true;
			}
			if let Some(until) = self.strip_until {
				ui.wake_at(until);
			}
		}
	}

	/// Lands worker results: headers, pixels, levels, drawings.
	fn land<A: HasUi>(&mut self, ui: &mut Ui<A>, now: f64) {
		let mut got = Vec::new();
		let done = self
			.decode
			.as_ref()
			.is_some_and(|d| d.drain(|out| got.push(out)));
		if done {
			self.decode = None;
		}
		for out in got {
			match out {
				Decoded::Info(info) => {
					self.density = density(&self.name, &info);
					let size = Size::new(info.width as f32, info.height as f32);
					let unit = 1.0 / self.density;
					// A reload of the same picture keeps the zoom.
					if let Some(cam) = self.camera.as_mut().filter(|c| c.size() == size) {
						cam.set_image(size, unit);
					} else {
						self.release(ui);
						self.camera = Some(Camera::new(size, unit));
					}
					ui.set_attr(
						self.stage,
						"aria-label",
						if info.frames > 1 {
							stencil_i18n::tr!(
								"media_image.animated_stage",
								name = &self.name,
								width = info.width,
								height = info.height
							)
						} else {
							stencil_i18n::tr!(
								"media_image.stage",
								name = &self.name,
								width = info.width,
								height = info.height
							)
						},
					);
					self.pages = info.pages.max(1);
					self.info = Some(info);
					self.facts_dirty = true;
				},
				Decoded::Animated => {
					let Some((format, size, frames, plays)) = self
						.info
						.as_ref()
						.map(|i| (i.format, [i.width, i.height], i.frames, i.plays))
					else {
						continue;
					};
					self.release(ui);
					let player = Player::new(Arc::clone(&self.bytes), format, size, frames, plays);
					let repeat = player.repeat;
					self.content = Content::Anim(Box::new(player));
					ui.add_class(self.root, "anim");
					ui.set_attr(self.loop_btn, "aria-pressed", if repeat { "true" } else { "false" });
					ui.toggle_class(self.loop_btn, "on", repeat);
					ui.set_attr(self.strip, "aria-hidden", false);
				},
				Decoded::Thumb(thumb) => {
					if let Some(p) = self.raster(ui) {
						p.set_thumb(thumb);
					}
				},
				Decoded::Preview { ms } => {
					self.raster(ui);
					self.timings.preview = Some(ms);
				},
				Decoded::Full { full, backdrop, ms } => {
					if let Some(p) = self.raster(ui) {
						p.set_full(ui, full, backdrop);
					}
					self.timings.decode = Some(ms);
				},
				Decoded::Level { n, tiles } => {
					if let Some(p) = self.raster(ui) {
						p.level(n, tiles);
					}
				},
				Decoded::Done { ms } => {
					tracing::debug!(name = %self.name, ms, "image pyramid built");
					self.timings.pyramid = Some(ms);
				},
				Decoded::Failed(failure) => self.fail(ui, failure),
			}
		}
		let mut parsed = None;
		if let Some(parse) = &self.parse
			&& parse.drain(|out| parsed = Some(out))
		{
			self.parse = None;
		}
		match parsed {
			Some(Ok(svg)) => self.measure = Some(Measure::new(ui, svg, &self.wake)),
			Some(Err(err)) if matches!(self.content, Content::Vector(_)) || self.measure.is_some() => {
				// A live edit that does not parse: the last drawing stays.
				ui.set_text(self.err, &stencil_i18n::tr!("media_image.svg_error", error = &err));
				ui.add_class(self.err, "on");
			},
			Some(Err(err)) => self.fail(ui, Failure { kind: FailureKind::Unsupported, detail: err }),
			None => {},
		}
		if let Some(vector) = self.measure.as_mut().and_then(Measure::landed) {
			self.measure = None;
			let size = vector.size();
			if !matches!(self.content, Content::Vector(_)) {
				self.release(ui);
			}
			self.content = Content::Vector(Box::new(vector));
			self.readout = None;
			match &mut self.camera {
				Some(cam) => cam.set_image(size, 1.0),
				None => self.camera = Some(Camera::new(size, 1.0)),
			}
			ui.set_attr(
				self.stage,
				"aria-label",
				stencil_i18n::tr!(
					"media_image.stage",
					name = &self.name,
					width = size.w.round().to_string(),
					height = size.h.round().to_string(),
				),
			);
			ui.set_text(self.err, "");
			ui.remove_class(self.err, "on");
			self.facts_dirty = true;
		}
		if let Content::Anim(p) = &self.content
			&& let Some(err) = &p.error
			&& self.failure.is_none()
			&& !p.visible()
		{
			let failure = Failure { kind: FailureKind::Unsupported, detail: err.clone() };
			self.fail(ui, failure);
		}
		let _ = now;
	}

	/// The still's pyramid, created at the header's size by the decode's
	/// first pixels (`None` before the headers).
	fn raster<A: 'static>(&mut self, ui: &mut Ui<A>) -> Option<&mut Pyramid> {
		if self.stale || !matches!(self.content, Content::Raster(_)) {
			let pyramid = Pyramid::new_page(
				self.info.as_deref()?,
				Arc::clone(&self.bytes),
				self.stage,
				self.page,
			);
			self.release(ui);
			self.content = Content::Raster(Box::new(pyramid));
			self.stale = false;
			ui.remove_class(self.root, "anim");
		}
		match &mut self.content {
			Content::Raster(p) => Some(p),
			_ => None,
		}
	}

	/// The image cannot be shown: the file view's card takes over.
	fn fail<A: 'static>(&mut self, ui: &mut Ui<A>, failure: Failure) {
		tracing::warn!(
			name = %self.name,
			kind = ?failure.kind,
			detail = %failure.detail,
			"cannot show an image"
		);
		self.failure = Some(failure);
		self.opened = None;
		ui.remove_class(self.root, "loading");
		ui.remove_class(self.ph, "on");
		self.facts_dirty = true;
	}

	/// Releases the shown content's textures and retained drawing.
	fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		match &mut self.content {
			Content::Raster(p) => p.release(ui),
			Content::Anim(p) => p.release(ui),
			Content::Vector(_) | Content::None => {},
		}
		self.content = Content::None;
		let mut scene = self.scene.borrow_mut();
		scene.draws.clear();
		scene.svg = None;
		drop(scene);
		ui.mark_paint(self.stage);
	}

	/// Opens or closes the metadata popover.
	fn toggle_info<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(pop) = self.popover.take() {
			if ui.contains(pop) {
				ui.remove(pop);
			}
			ui.set_attr(self.info_btn, "aria-expanded", "false");
			ui.remove_class(self.info_btn, "on");
			return;
		}
		let bytes = self.bytes.len() as u64;
		let rows = match (&self.content, &self.info) {
			(Content::Vector(v), _) => meta::rows(&Subject::Vector { size: v.size() }, bytes),
			(_, Some(info)) => meta::rows(&Subject::Raster { info, density: self.density }, bytes),
			_ => return,
		};
		self.popover = Some(meta::mount(ui, self.root, &self.name, &rows));
		ui.set_attr(self.info_btn, "aria-expanded", "true");
		ui.add_class(self.info_btn, "on");
	}

	/// Closes the popover; true when it was open.
	fn close_info<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		if self.popover.is_some() {
			self.toggle_info(ui);
			true
		} else {
			false
		}
	}

	/// Stage px of viewport point (`x`, `y`).
	fn local<A: 'static>(&self, ui: &Ui<A>, x: f32, y: f32) -> Option<Vec2> {
		ui.to_local(self.stage, x, y)
	}

	/// The hovered color as `#RRGGBBAA`, when the pointer is over a pixel.
	pub fn hovered_hex(&self) -> Option<String> {
		self.readout.map(|(_, _, c)| hex(c))
	}
}

/// The zoom menu's label: `25%`, `33%`, `1600%`.
fn percent(zoom: f32) -> String {
	let p = zoom * 100.0;
	if p < 10.0 {
		stencil_i18n::tr!("media_image.percent", value = format!("{p:.1}"))
	} else {
		stencil_i18n::tr!("media_image.percent", value = p.round())
	}
}

/// A host callback put off until worker results land.
type Deferred<A> = Box<dyn FnOnce(&mut A)>;

/// Copies the image `id` shows (⌘C, Copy image): through
/// [`EditorHost::copy_image`]. A still copies its exact pixels, once they
/// are decoded again when released; an SVG keeps its source alongside a
/// bitmap at the displayed pixel density, never below intrinsic size × device
/// scale unless capped.
pub fn copy_image<A: EditorHost>(app: &mut A, id: u64) {
	let Some(Some(copy)) = with(app, id, |ui, v| match &mut v.content {
		Content::Raster(p) => {
			let full = p.exact(&v.wake);
			if full.is_none() {
				let copy: Deferred<A> = Box::new(move |app: &mut A| copy_image(app, id));
				v.copy = Some(Box::new(copy));
			}
			full.map(Clip::Pixels)
		},
		Content::Anim(p) => p.bitmap().cloned().map(Clip::Pixels),
		Content::Vector(vec) => {
			let zoom = v.camera.as_ref()?.pose().k.max(1.0);
			let picture = Picture::for_copy(vec.parsed.svg.clone(), zoom * ui.scale.max(1.0))?;
			Some(Clip::Picture(picture, vec.parsed.clipboard_bytes()))
		},
		Content::None => None,
	}) else {
		return;
	};
	match copy {
		Clip::Pixels(bitmap) => {
			let image = stencil_input::Image {
				width:    bitmap.width,
				height:   bitmap.height,
				scale:    1.0,
				pixels:   Arc::from(bitmap.pixels.as_slice()),
				template: false,
			};
			let data = ClipboardData { image: Some(image), ..ClipboardData::default() };
			copied(app, id, data, [bitmap.width, bitmap.height]);
		},
		Clip::Picture(picture, source) => {
			let data = ClipboardData {
				custom: vec![(stencil_input::SVG_FLAVOR.into(), source)],
				..ClipboardData::default()
			};
			copy_picture(app, id, picture, data);
		},
	}
}

/// What Copy Image copies.
enum Clip {
	/// A still's or an animation frame's pixels.
	Pixels(Arc<Bitmap>),
	/// An SVG, drawn for the copy.
	Picture(Picture, Vec<u8>),
}

/// Copies `picture` of block `id` ([`stencil_ui::picture::copy`]): once
/// drawn natively, at once in the browser.
fn copy_picture<A: EditorHost>(app: &mut A, id: u64, picture: Picture, data: ClipboardData) {
	let size = picture.size;
	stencil_ui::picture::copy(app, picture, 1.0, data, move |app, data| {
		let Some(data) = data else {
			let [width, height] = size;
			toast_level(
				app.ui(),
				ToastLevel::Error,
				&stencil_i18n::tr!("media_image.copy_failed"),
				&stencil_i18n::tr!("media_image.pixel_dimensions", width = width, height = height),
			);
			return;
		};
		copied(app, id, data, size);
	});
}

/// Hands `data`, an image of `size` pixels from block `id`, to
/// [`EditorHost::copy_image`] and says so.
fn copied<A: EditorHost>(app: &mut A, id: u64, data: ClipboardData, [width, height]: [u32; 2]) {
	app.copy_image(id, data);
	toast(
		app.ui(),
		&stencil_i18n::tr!("media_image.copied_image"),
		&stencil_i18n::tr!("media_common.dimensions", width = width, height = height),
	);
}

/// Copies mermaid diagram `source` as an image (Copy Image on a figure):
/// through [`EditorHost::copy_image`], drawn for the document's theme at
/// the device scale (at least 2×) over the theme's background.
pub fn copy_diagram<A: EditorHost>(app: &mut A, id: u64, source: &str) {
	let ui = app.ui();
	let theme = stencil_kit::Theme::current(ui.document());
	if let Some(picture) = stencil_diagram_view::diagram_picture(source, theme, ui.scale.max(2.0)) {
		copy_picture(app, id, picture, ClipboardData::default());
	}
}

/// Copies the color under the pointer as `#RRGGBBAA` (⇧⌘C, Copy color):
/// at once when it is known, else once it is read.
pub fn copy_color<A: EditorHost>(app: &mut A, id: u64) {
	let Some(Some(hex)) = with(app, id, |ui, v| v.color_to_copy(ui)) else {
		return;
	};
	copied_color(app.ui(), &hex);
}

/// Puts color `hex` on the clipboard and says so.
fn copied_color<A: HasUi>(ui: &mut Ui<A>, hex: &str) {
	ui.copy(hex.to_owned());
	toast(ui, &stencil_i18n::tr!("media_image.copied_color"), hex);
}

/// The image's keys (see the module docs).
fn key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	if app.keeps(&press) || app.ui().closest(ev.target, "input,textarea").is_some() {
		return;
	}
	// Letter keys on any layout: a non-Latin letter reads as its US key.
	let (key, mods) = (press.latin_key(), press.mods);
	let chord = mods.primary || mods.secondary;
	let plain = !mods.primary && !mods.secondary && !mods.alt;
	let handled = match key {
		Key::Char('=' | '+') if chord || plain => {
			with(app, id, |ui, v| v.step_zoom(ui, true)).is_some()
		},
		Key::Char('-') if chord || plain => with(app, id, |ui, v| v.step_zoom(ui, false)).is_some(),
		Key::Char('0') if chord || plain => {
			with(app, id, |ui, v| v.zoom(ui, Zoom::Fit, None)).is_some()
		},
		Key::Char('c') if chord && mods.shift => {
			copy_color(app, id);
			true
		},
		Key::Char('c') if chord => {
			copy_image(app, id);
			true
		},
		Key::Char('f') if plain => with(app, id, |ui, v| {
			if let Some(cam) = &mut v.camera {
				cam.toggle(cam.center());
				ui.mark_paint(v.stage);
			}
		})
		.is_some(),
		Key::Char('i') if plain => info(app, id),
		Key::Escape if plain => with(app, id, |ui, v| v.close_info(ui)).unwrap_or(false),
		Key::Space if plain => with(app, id, |ui, v| {
			if !v.space {
				v.space = true;
				v.space_moved = false;
				ui.add_class(v.stage, "space");
			}
		})
		.is_some(),
		Key::Char('[') if plain => with(app, id, |ui, v| {
			if v.pages > 1 {
				v.step_page(ui, -1);
				true
			} else {
				false
			}
		})
		.unwrap_or(false),
		Key::Char(']') if plain => with(app, id, |ui, v| {
			if v.pages > 1 {
				v.step_page(ui, 1);
				true
			} else {
				false
			}
		})
		.unwrap_or(false),
		Key::Left | Key::Right if plain => {
			let forward = key == Key::Right;
			with(app, id, |ui, v| {
				if let Content::Anim(p) = &mut v.content
					&& !p.playing
				{
					p.step(forward);
				} else if v.pages > 1 && !v.pannable() {
					v.step_page(ui, if forward { 1 } else { -1 });
				} else {
					nudge(ui, v, Vec2::new(if forward { -NUDGE } else { NUDGE }, 0.0));
				}
				ui.mark_paint(v.stage);
			})
			.is_some()
		},
		Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End if plain => {
			with(app, id, |ui, v| {
				if matches!(key, Key::PageUp | Key::PageDown) && v.pages > 1 && !v.pannable() {
					v.step_page(ui, if key == Key::PageDown { 1 } else { -1 });
					return;
				}
				let h = v.camera.as_ref().map_or_default(|c| c.view().h);
				let dy = match key {
					Key::Up => NUDGE,
					Key::Down => -NUDGE,
					Key::PageUp => h * 0.9,
					Key::PageDown => -h * 0.9,
					Key::Home => f32::MAX / 4.0,
					_ => -f32::MAX / 4.0,
				};
				nudge(ui, v, Vec2::new(0.0, dy));
			})
			.is_some()
		},
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Pans the image by `delta` within bounds.
fn nudge<A: 'static>(ui: &mut Ui<A>, v: &mut ImageView, delta: Vec2) {
	if let Some(cam) = &mut v.camera {
		cam.nudge(delta);
		ui.mark_paint(v.stage);
	}
}

/// Space released: a tap (no pan) plays or pauses an animation.
fn key_up<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	if ev.key != Some(Key::Space) {
		return;
	}
	let time = ev.time;
	with(app, id, |ui, v| {
		if !v.space {
			return;
		}
		v.space = false;
		ui.remove_class(v.stage, "space");
		if !v.space_moved
			&& let Content::Anim(p) = &mut v.content
		{
			p.toggle(time);
			ui.mark_paint(v.stage);
		}
	});
}

/// A press on the image: focus, the context menu, or a pan.
fn down<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let (x, y, time) = (ev.x, ev.y, ev.time);
	if ev.button == PointerButton::Secondary {
		let pixel = with(app, id, |ui, v| {
			v.local(ui, x, y)
				.and_then(|at| v.camera.as_ref()?.pixel_at(at))
		})
		.flatten();
		ev.prevent();
		app.menu(id, x, y, MenuContext::Image { pixel });
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.prevent();
	let target = ev.current;
	with(app, id, |ui, v| {
		ui.focus(v.stage);
		if v.glance {
			return;
		}
		let Some(at) = v.local(ui, x, y) else {
			return;
		};
		if let Some(cam) = &mut v.camera {
			cam.drag_start(at);
			v.velocity.reset();
			v.velocity.add(time, f64::from(at.x), f64::from(at.y));
			ui.set_pointer_capture(target);
			ui.add_class(v.stage, "dragging");
		}
	});
}

/// The pointer moved: pans while dragging, else reads the pixel under it.
fn moved<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let (x, y, time) = (ev.x, ev.y, ev.time);
	let changed = with(app, id, |ui, v| {
		let at = v.local(ui, x, y)?;
		if let Some(cam) = v.camera.as_mut().filter(|c| c.dragging()) {
			cam.drag_to(at);
			v.velocity.add(time, f64::from(at.x), f64::from(at.y));
			v.space_moved |= v.space;
			ui.mark_paint(v.stage);
			return None;
		}
		v.pointer = Some(at);
		let readout = v.read(ui, Some(at), ui.scale);
		(readout != v.readout).then(|| {
			v.readout = readout;
			v.facts_dirty = true;
		})
	})
	.flatten();
	if changed.is_some() {
		app.selection_changed(id);
	}
}

/// The pointer lifted: a drag flings or settles; a touch tap raises the
/// animation strip.
fn up<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let (time, touch) = (ev.time, ev.pointer.kind == PointerType::Touch);
	with(app, id, |ui, v| {
		ui.remove_class(v.stage, "dragging");
		let velocity = v.velocity.velocity(time);
		if let Some(cam) = &mut v.camera
			&& cam.dragging()
		{
			cam.drag_end(velocity.as_vec2());
			if touch && velocity.length() < 50.0 && matches!(v.content, Content::Anim(_)) {
				v.strip_until = Some(time + STRIP_MS);
			}
		}
		ui.mark_paint(v.stage);
	});
}

/// The drag lost its capture: it ends where it is.
fn lost<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, v| {
		ui.remove_class(v.stage, "dragging");
		if let Some(cam) = &mut v.camera {
			cam.drag_end(Vec2::ZERO);
		}
	});
}

/// The pointer entered or left the image.
fn hover<A: EditorHost>(app: &mut A, id: u64, inside: bool) {
	let changed = with(app, id, |_, v| {
		v.hover = inside;
		if inside {
			return false;
		}
		v.pointer = None;
		v.color_copy = false;
		let left = v.readout.take().is_some();
		v.facts_dirty |= left;
		left
	});
	if changed == Some(true) {
		app.selection_changed(id);
	}
}

/// Smart magnify or double-click: the host's larger view, else fit ↔ 100%
/// at the point.
fn toggle_at<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.kind == EventKind::DblClick && ev.button != PointerButton::Primary {
		return;
	}
	let (x, y) = (ev.x, ev.y);
	ev.prevent();
	if with(app, id, |_, v| v.glance) == Some(false) && app.view_image(id) {
		return;
	}
	with(app, id, |ui, v| {
		let Some(at) = v.local(ui, x, y) else {
			return;
		};
		if let Some(cam) = &mut v.camera {
			cam.stop();
			cam.toggle(at);
			if v.touch {
				v.landing = Some(Landing::Tap);
			}
			ui.mark_paint(v.stage);
		}
	});
}

/// Two-finger scroll or wheel: pans when the image is larger than the
/// view (otherwise the gesture stays free for back/forward swipes). With
/// [`ImageView::set_wheel_zoom`] a mouse wheel's vertical travel zooms
/// about the pointer instead; sideways travel (a tilt wheel, ⇧) still pans.
fn wheel<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let (mut delta, time, x, y) = (ev.delta, ev.time, ev.x, ev.y);
	if ev.mods.shift && !ev.precise {
		delta = Vec2::new(delta.y, delta.x);
	}
	let notch = !ev.precise && delta.y != 0.0;
	let claimed = with(app, id, |ui, v| {
		if v.glance {
			return None;
		}
		if notch && v.wheel_zoom {
			let at = v.local(ui, x, y)?;
			v.camera.as_mut()?.wheel_zoom(delta.y, at);
		} else {
			let cam = v.camera.as_mut()?;
			if !cam.pannable() {
				return None;
			}
			cam.wheel(delta, time);
		}
		ui.mark_paint(v.stage);
		Some(())
	})
	.flatten();
	if claimed.is_some() {
		ev.prevent();
	}
}

/// Pinch: zoom about the fingers.
fn magnify<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let (x, y, scale, phase) = (ev.x, ev.y, ev.scale, ev.phase);
	ev.prevent();
	with(app, id, |ui, v| {
		let Some(at) = v.local(ui, x, y) else {
			return;
		};
		if v.glance {
			return;
		}
		let Some(cam) = &mut v.camera else {
			return;
		};
		let k = cam.pose().k;
		match phase {
			ScrollPhase::Ended | ScrollPhase::Canceled => cam.pinch_end(at, false),
			ScrollPhase::None => {
				cam.pinch(scale, at);
				cam.pinch_end(at, true);
			},
			ScrollPhase::Began | ScrollPhase::Changed => cam.pinch(scale, at),
		}
		// A finger's pinch ticks as it passes Fit or 100%.
		v.detent |= v.touch && cam.crossed_detent(k);
		ui.mark_paint(v.stage);
	});
}

/// The phone's parts of view `id` ([`ImageView::set_touch`]): `ⓘ` and the
/// zoom chip in `tools`, the HUD over the stage in `root`.
fn mount_touch<A: EditorHost>(ui: &mut Ui<A>, root: NodeId, tools: NodeId, id: u64) -> TouchParts {
	let t = ui!(ui, tools =>
		<span class="ed-ph ed-img-pill">
			<button class="ed-img-info" aria-label={stencil_i18n::tr!("media_image.info")}
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| app.action(id, crate::FileAction::Info)}><i:info/></button>
			<button ref=chip class="ed-zchip" aria-label={stencil_i18n::tr!("media_image.zoom")}
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| {
					with(app, id, |ui, v| v.chip(ui));
				}}><i:fit/><span ref=chip_t class="ed-zchip-t">{stencil_i18n::tr!("media_image.fit")}</span></button>
		</span>
	);
	// Before the other tools: `ⓘ` leads the pill.
	if let Some(&first) = ui.children(tools).first()
		&& first != t.root
	{
		ui.insert_before(tools, t.root, Some(first));
	}
	let hud = ui!(ui, root => <div class="ed-img-hud" aria-hidden="true"/>).root;
	TouchParts { chip: t.chip, chip_t: t.chip_t, hud }
}

/// A strip button: previous or next frame.
fn step<A: EditorHost>(app: &mut A, id: u64, forward: bool) {
	with(app, id, |ui, v| {
		if let Content::Anim(p) = &mut v.content {
			p.step(forward);
			ui.mark_paint(v.stage);
		}
	});
}

/// The strip's play/pause.
fn play<A: EditorHost>(app: &mut A, id: u64, now: f64) {
	with(app, id, |ui, v| {
		if let Content::Anim(p) = &mut v.content {
			p.toggle(now);
			ui.mark_paint(v.stage);
		}
	});
}

/// The strip's loop toggle.
fn repeat<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, v| {
		if let Content::Anim(p) = &mut v.content {
			p.repeat = !p.repeat;
			ui.set_attr(v.loop_btn, "aria-pressed", if p.repeat { "true" } else { "false" });
			ui.toggle_class(v.loop_btn, "on", p.repeat);
		}
	});
}

/// The `ⓘ` button (and I): opens or closes the metadata popover, which
/// input outside it and the button closes too ([`Ui::light_dismiss`]).
/// Whether view `id` is there.
fn info<A: EditorHost>(app: &mut A, id: u64) -> bool {
	with(app, id, |ui, v| {
		v.toggle_info(ui);
		if let Some(pop) = v.popover {
			ui.light_dismiss(pop, Some(v.info_btn), move |app: &mut A| {
				with(app, id, |ui, v| v.close_info(ui));
			});
		}
	})
	.is_some()
}

/// The zoom menu under its button: Fit, 100%, Actual pixels, the steps.
fn zoom_menu<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let current = ev.current;
	let Some(state) = with(app, id, |ui, v| {
		let cam = v.camera.as_ref()?;
		let dpr = ui.scale.max(0.1);
		Some((cam.target_zoom(), cam.is_fit(), 1.0 / (dpr * cam.unit()), ui.rect(current)))
	})
	.flatten() else {
		return;
	};
	let (zoom, fit, actual, rect) = state;
	let near = |z: f32| (z - zoom).abs() <= 1e-3 * z;
	let item = |label: String, on: bool, z: Zoom| {
		let row = MenuItem::<A>::new(label);
		// Every row keeps the check's column, so the labels align.
		let row = if on {
			row.lead(stencil_icons::Icon::Check)
		} else {
			row.lead(ui!(<span class="ico ed-mck"/>))
		};
		row.on_click(move |a: &mut A| {
			with(a, id, |ui, v| v.zoom(ui, z, None));
		})
	};
	let mut items = vec![
		item(stencil_i18n::tr!("media_image.fit").into_owned(), fit, Zoom::Fit).keys("⌘0"),
		item(
			stencil_i18n::tr!("media_image.hundred_percent").into_owned(),
			!fit && near(1.0),
			Zoom::Hundred,
		),
		item(
			stencil_i18n::tr!("media_image.actual_pixels").into_owned(),
			!fit && near(actual) && !near(1.0),
			Zoom::Actual,
		),
		MenuItem::separator(),
	];
	items.extend(
		STEPS
			.into_iter()
			.map(|s| item(percent(s), !fit && near(s), Zoom::Percent(s * 100.0))),
	);
	app.popup(id, rect.x, rect.y + rect.h + 4.0, current, items);
}

#[cfg(test)]
mod tests;
