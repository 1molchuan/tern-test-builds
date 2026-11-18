//! The pet window: the borderless, click-through document the pet lives in
//! (port of `ClawdiController`, `PetPanel`/`PetView` and
//! `ClickThroughController`).
//!
//! [`Pet`] is the window's [`Doc`]: Tern opens it when the palette turns the
//! pet on and closes it when it is turned off (or hides itself from its
//! menu, [`Pet::on_hide`]); closing drops it, which saves where it sat.
//! Tern also sends it news of the agents in its panes ([`Pet::feed`]).
//! Every frame [`Doc::tick`] folds input, time and that news into the
//! [`RenderState`] ([`tick`]), records it with the [`Compositor`] (only when
//! its look changes; the GPU keeps the last recording rasterized), places the
//! DOM chrome ([`chrome`]) and the painted layers ([`paint`]), and picks how
//! soon the next frame is needed (the [`FrameRateTier`]). [`Doc::sync`] follows
//! the system cursor and moves the window; clicks pass through everywhere
//! but the cat's hit shapes, the document's input region (the whole window
//! while a drag runs).
//!
//! Features: [`menu`] (the context menu, [`Pet::run_menu_action`]),
//! [`stretch`] (the stretch interval), [`guides`] (the permission guide)
//! and [`windows`] (the pattern editor window). Menu handlers have no host:
//! window opens and hiding are queued and run in [`Doc::sync`].

mod agents;
mod chrome;
mod guides;
mod input;
pub mod menu;
mod paint;
pub mod place;
mod sound;
mod stretch;
mod tick;
pub mod windows;
pub mod world;

use std::{cell::Cell, rc::Rc};

use serde_json::json;
use stencil_color::Rgba;
use stencil_system::{GlobalInput, HasSystem, System, SystemEvent};
use stencil_ui::{HasUi, Sheet, Ui, gfx::RenderOptions, sheet, text::FontSystem};
use stencil_window::{
	Chrome as WindowChrome, Doc, GpuPolicy, Level, Menus, Mode, Shared, WindowOptions,
};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use stencil_window::{Display, Host};

pub use self::{agents::Agents, chrome::Chrome, sound::SoundPlayer, tick::Motion, world::World};
use self::{
	input::Drag,
	paint::{BadgeDraw, BadgePaint, CHROME_FPS, CatDraw, CatPaint, Effects},
	windows::Windows,
};
use crate::{
	geom::{Point, Rect, Size},
	motion::{FrameRateTier, layout::CatLayout},
	render::Compositor,
	shared::Data,
	state::{PetPose, RenderState},
};

/// The pet's style sheet.
const SHEET: Sheet = sheet!("clawdi.css", "../../styles/clawdi.css");
/// Edit-pop randomness of headless sessions (deterministic goldens).
const HEADLESS_SEED: u64 = 0x00c1_a7d1;
/// The window frame is read back from the system at least this often, ms.
/// It moves only when the pet moves it (read back while that settles) or the
/// displays change (read at once), so this catches only moves by others; a
/// read costs an AppKit screen query on macOS, too much for every frame.
const FRAME_REFRESH_MS: f64 = 500.0;
/// After the pet moves its window, every sync reads the frame back for this
/// long, ms: a window manager may apply the move a few frames late.
const FRAME_SETTLE_MS: f64 = 250.0;

/// The pet window's options.
///
/// A borderless, transparent, non-activating panel at the status level on
/// every Space that lets clicks through until the cursor is over the cat.
/// Hidden until [`Doc::attached`] places it.
pub fn options() -> WindowOptions {
	WindowOptions {
		title: "Clawdi".to_owned(),
		size: place::window_size(crate::features::settings::Settings::default().pet_size).into(),
		min_size: stencil_platform::Size::new(1.0, 1.0),
		background: Rgba::TRANSPARENT,
		chrome: WindowChrome::Bare,
		resizable: false,
		level: Level::Status,
		non_activating: true,
		all_spaces: true,
		click_through: true,
		visible: false,
		..WindowOptions::default()
	}
}

/// What the settings looked like when the pet last applied them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Applied {
	/// [`Shared::revision`].
	revision: u64,
	/// The pet size the window was laid out for.
	pet_size: i64,
}

/// The pet document.
pub struct Pet {
	/// The document.
	pub ui:             Ui<Self>,
	/// Settings, pattern and presets shared with the other windows.
	pub shared:         Shared<Data>,
	/// The host's Rendering settings, shared with the pattern editor.
	options:            Rc<Cell<RenderOptions>>,
	/// The driver.
	pub mode:           Mode,
	/// Sounds, the input monitor and other system calls.
	pub system:         System,
	/// The context menu.
	pub menus:          Menus,
	/// Records the pet's frames.
	compositor:         Compositor,
	/// Behavior models.
	pub motion:         Motion,
	/// What the frame draws.
	pub state:          RenderState,
	/// Seconds on the document clock at the last frame.
	pub now:            f64,
	/// The window frame (screen points, top-left; headless: the viewport).
	pub frame:          Rect,
	/// Height of the resting cat region.
	pub resting_height: f64,
	/// Sky band above the resting cat square.
	pub sky_room:       f64,
	/// Height of the window's display (jump offsets scale with it).
	screen_height:      f64,
	/// The window's display's work area.
	work_area:          Rect,
	/// Height of the primary display (AppKit coordinate conversion).
	primary_height:     f64,
	/// A frame the window moves to at the next sync.
	pending_frame:      Option<Rect>,
	/// Document ms until which every sync reads the window frame back (a
	/// move settling).
	frame_settle_until: f64,
	/// Document ms of the next periodic window frame read.
	frame_due:          f64,
	/// The frame to restore after the stretch sequence.
	restore_frame:      Option<Rect>,
	/// The cursor (screen points).
	pub mouse:          Point,
	/// Headless petting circles the cursor over the head until then.
	pub stroke_until:   f64,
	/// A press on the cat.
	drag:               Option<Drag>,
	/// When the last drag ended.
	last_drag_ended_at: f64,
	/// The agent news Tern sends.
	agents:             Agents,
	/// The DOM chrome.
	pub chrome:         Chrome,
	/// Sound state.
	pub sound:          SoundPlayer,
	/// Settings applied so far.
	applied:            Applied,
	/// Close the window at the next sync (Hide Clawdi).
	pub hide_requested: bool,
	/// Tells the host the user hid the pet ([`Pet::on_hide`]).
	on_hide:            Option<Box<dyn Fn()>>,
	/// Sets up the fonts of the pet's documents ([`Pet::with_fonts`]).
	fonts:              Option<fn(&mut FontSystem)>,
	/// The document runs in a window.
	windowed:           bool,
	/// The window's display may have changed.
	displays_dirty:     bool,
	/// The pattern editor window.
	windows:            Windows,
	/// When the next scheduled stretch runs, document seconds; `None` off.
	stretch_due:        Option<f64>,
	/// The stretch interval scheduled, minutes.
	stretch_interval:   u64,
}

impl Pet {
	/// The pet over `shared`'s settings and coat, for `mode`.
	pub fn new(shared: Shared<Data>, mode: Mode) -> Self {
		let mut ui = Ui::<Self>::new();
		stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST]);
		stencil_kit::add_sheets(&mut ui, &[SHEET]);
		let chrome = Chrome::mount(&mut ui);
		ui.set_painted(chrome.cat_canvas, CatPaint::default());
		ui.set_painted(chrome.badge_canvas, BadgePaint::default());
		Self::install_input(&mut ui);
		ui.set_input_region(Some(chrome.hits.to_vec()));

		// The coat names its preset when it matches one (Swift's launch).
		let matching = {
			let data = shared.borrow();
			let pattern = data.pattern();
			data
				.presets()
				.matching_preset(pattern)
				.filter(|preset| pattern.selected_preset_id.as_deref() != Some(preset.id.as_str()))
				.map(|preset| preset.id.clone())
		};
		if let Some(id) = matching {
			let mut pattern = shared.borrow().pattern().clone();
			pattern.selected_preset_id = Some(id);
			shared.update(|data| data.preview_pattern(pattern));
		}

		let (settings, pattern) = {
			let data = shared.borrow();
			(data.settings().clone(), data.pattern().clone())
		};
		let state = RenderState { pattern, ..RenderState::default() };
		let seed = match mode {
			Mode::Headless => HEADLESS_SEED,
			Mode::Window => {
				let mut bytes = [0; 8];
				getrandom::fill(&mut bytes).map_or(HEADLESS_SEED, |()| u64::from_le_bytes(bytes))
			},
		};
		let size = place::window_size(settings.pet_size);
		let mut system = System::default();
		// Typing paws and the scroll roll (headless: `global-input`).
		system.set_input_monitor(true);
		let mut pet = Self {
			ui,
			compositor: Compositor::new(settings.skin),
			motion: Motion::new(seed),
			state,
			now: 0.0,
			frame: Rect { x: 0.0, y: 0.0, width: size.width, height: size.height },
			resting_height: 0.0,
			sky_room: 0.0,
			screen_height: place::FALLBACK_WORK_AREA.height,
			work_area: place::FALLBACK_WORK_AREA,
			primary_height: place::FALLBACK_WORK_AREA.height,
			pending_frame: None,
			frame_settle_until: f64::NEG_INFINITY,
			frame_due: f64::NEG_INFINITY,
			restore_frame: None,
			mouse: Point { x: size.width / 2.0, y: size.height / 2.0 },
			stroke_until: 0.0,
			drag: None,
			last_drag_ended_at: f64::NEG_INFINITY,
			agents: Agents::default(),
			chrome,
			sound: SoundPlayer::default(),
			applied: Applied { revision: shared.revision(), pet_size: settings.pet_size },
			hide_requested: false,
			on_hide: None,
			fonts: None,
			options: Rc::default(),
			windowed: false,
			displays_dirty: false,
			windows: Windows::default(),
			stretch_due: None,
			stretch_interval: 0,
			system,
			menus: Menus::default(),
			shared,
			mode,
		};
		pet.apply_resting_layout();
		pet.schedule_stretch();
		pet
	}

	/// Calls `hide` when the user hides the pet from its menu (Hide Clawdi),
	/// just before its window closes: the host turns the pet off for good.
	pub fn on_hide(mut self, hide: impl Fn() + 'static) -> Self {
		self.on_hide = Some(Box::new(hide));
		self
	}

	/// Uses the host's live rendering settings in the pet and its pattern
	/// editor.
	pub fn render_options(mut self, options: Rc<Cell<RenderOptions>>) -> Self {
		self.options = options;
		self
	}

	/// Has `fonts` set up the font system of the pet's document and of the
	/// pattern editors it opens, after the design system's: the host's own
	/// faces (Tern registers the Nerd Fonts symbols for the icons its
	/// sessions' titles may carry).
	pub fn with_fonts(mut self, fonts: fn(&mut FontSystem)) -> Self {
		fonts(&mut self.ui.fonts);
		self.fonts = Some(fonts);
		self
	}

	/// The view's size (points).
	pub fn view_size(&self) -> Size {
		let viewport = self.ui.viewport;
		if viewport.w > 0.0 && viewport.h > 0.0 {
			viewport.into()
		} else {
			Size { width: self.frame.width, height: self.frame.height }
		}
	}

	/// A screen point in view points.
	pub fn to_view(&self, point: Point) -> Point {
		Point { x: point.x - self.frame.x, y: point.y - self.frame.y }
	}

	/// A view point in screen points.
	pub fn to_screen(&self, point: Point) -> Point {
		Point { x: point.x + self.frame.x, y: point.y + self.frame.y }
	}

	/// Moves the window to `frame` at the next sync (windows only; a
	/// headless viewport stays put).
	const fn request_frame(&mut self, frame: Rect) {
		if self.windowed {
			self.pending_frame = Some(frame);
		}
	}

	/// Edits and saves the settings; the pet applies them on its next frame.
	pub fn edit_settings(&mut self, edit: impl FnOnce(&mut crate::features::settings::Settings)) {
		if let Err(err) = self.shared.update(|data| data.update_settings(edit)) {
			tracing::warn!(%err, "settings not saved");
		}
	}

	/// Applies what changed in the shared settings and coat since the last
	/// frame (Swift's `applySettingsToVisibleState` and the menu handlers'
	/// side effects).
	fn sync_shared(&mut self) {
		let revision = self.shared.revision();
		if revision == self.applied.revision {
			return;
		}
		self.applied.revision = revision;
		let (skin, pet_size, stretch_min) = {
			let data = self.shared.borrow();
			let settings = data.settings();
			(settings.skin, settings.pet_size, settings.stretch_interval_min.max(0) as u64)
		};
		if stretch_min != self.stretch_interval {
			self.schedule_stretch();
		}
		{
			let data = self.shared.borrow();
			if self.state.pattern != *data.pattern() {
				self.state.pattern = data.pattern().clone();
			}
		}
		if skin != self.compositor.skin() {
			self.compositor = Compositor::new(skin);
		}
		if pet_size != self.applied.pet_size {
			self.applied.pet_size = pet_size;
			self.resize_for_pet_size();
		}
	}

	/// Resizes the window for the pet size, keeping the cat's top edge in
	/// place: the sky band absorbs its own growth above, the dangle room
	/// grows below.
	fn resize_for_pet_size(&mut self) {
		let old_sky = self.sky_room;
		self.apply_resting_layout();
		let size = place::window_size(self.applied.pet_size);
		let y = self.frame.y + old_sky - self.sky_room;
		self.request_frame(Rect { x: self.frame.x, y, width: size.width, height: size.height });
	}

	/// Moves the pet's clock to the document's: events, menus and wakes
	/// arrive with the document clock caught up, possibly long after the
	/// last frame (hidden or covered windows run no frames).
	fn stamp_now(&mut self) {
		self.now = self.ui.now / 1000.0;
	}

	/// Whether the lifted (dangling) placement draws the cat.
	fn lifting(&self) -> bool {
		self.state.mochi_stretch_active
			&& self.state.pose == PetPose::StretchEnd
			&& self.compositor.skin().uses_procedural_rig()
	}

	/// Records the frame (only when its look or size changed) and places the
	/// painted layers and DOM chrome.
	fn render(&mut self) {
		let cat = self.cat_rect();
		let lifting = self.lifting();
		let view_box = self.compositor.view_box(self.state.pose);
		let (pose_w, pose_h) = (view_box.width.round() as u32, view_box.height.round() as u32);
		let s = &self.state;
		let draw = if lifting {
			let rect = CatLayout::lifted_rect(pose_w, pose_h, cat);
			let frame = self.compositor.frame(s, size2(rect));
			CatDraw { frame, rect: rect4(rect), tilt: 0.0, pivot: [0.0; 2] }
		} else {
			// Whole-body effects: shake and jump offset the resting square,
			// pop inflates it about its center, tilt turns it about the feet.
			let body =
				Rect { x: cat.x + s.shake_x * cat.width, y: cat.y - s.jump_y * cat.height, ..cat };
			let pop = s.pop_scale;
			let inflated = Rect {
				x:      body.x - body.width * pop / 2.0,
				y:      body.y - body.height * pop / 2.0,
				width:  body.width * (1.0 + pop),
				height: body.height * (1.0 + pop),
			};
			// Recorded at the resting size, so shake, jump, pop and tilt only
			// move, scale and turn the GPU's raster of it.
			let frame = self
				.compositor
				.frame(s, size2(CatLayout::fitted_rect(pose_w, pose_h, cat)));
			CatDraw {
				frame,
				rect: rect4(CatLayout::fitted_rect(pose_w, pose_h, inflated)),
				tilt: s.tilt_angle as f32,
				pivot: [(body.x + body.width / 2.0) as f32, (body.y + body.height) as f32],
			}
		};
		let stretching = s.mochi_stretch_active
			|| matches!(s.pose, PetPose::StretchDefault | PetPose::StretchStart | PetPose::StretchEnd);
		let steam = if stretching {
			0.0
		} else {
			((s.heat - 0.5) * 2.0).clamp(0.0, 1.0) as f32
		};
		let animating = steam > 0.0 || s.purring || s.sleeping;
		let next_cat = CatPaint {
			cat:     Some(draw),
			effects: Effects {
				cat: rect4(cat),
				time: if animating {
					((s.time * CHROME_FPS).round() / CHROME_FPS) as f32
				} else {
					0.0
				},
				steam,
				hearts: s.purring,
				zs: s.sleeping,
				jump_phase: s.jump_phase as f32,
				jump_lift: (s.jump_y * cat.height) as f32,
			},
		};
		let next_badge =
			BadgePaint((s.reaction_badge != crate::state::ReactionBadge::None).then_some(BadgeDraw {
				kind:  s.reaction_badge,
				phase: s.reaction_badge_phase as f32,
				cat:   rect4(cat),
			}));
		let cat_changed = self
			.ui
			.painted_mut::<CatPaint>(self.chrome.cat_canvas)
			.is_some_and(|mut current| {
				let changed = *current != next_cat;
				if changed {
					*current = next_cat;
				}
				changed
			});
		let badge_changed = self
			.ui
			.painted_mut::<BadgePaint>(self.chrome.badge_canvas)
			.is_some_and(|mut current| std::mem::replace(&mut *current, next_badge) != next_badge);
		if cat_changed {
			self.ui.mark_paint(self.chrome.cat_canvas);
		}
		if badge_changed {
			self.ui.mark_paint(self.chrome.badge_canvas);
		}
		let view = self.view_size();
		self.chrome.update(&mut self.ui, &self.state, cat, view);
	}

	/// Re-reads the window's display: work area, height, primary height.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	fn update_displays(&mut self, displays: &[Display]) {
		if let Some(primary) = place::primary(displays) {
			self.primary_height = f64::from(primary.frame.h);
		}
		if let Some(display) = place::display_of(self.frame, displays) {
			self.screen_height = f64::from(display.frame.h);
			self.work_area = display.work_area.into();
		}
	}

	/// Takes clicks only over the cat's hit shapes (the window runtime lets
	/// the rest pass through), or over the whole window while a drag runs,
	/// so it keeps hearing the pointer.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	fn sync_input_region(&mut self) {
		let dragging = self.drag.is_some();
		if dragging == self.ui.input_region().is_none() {
			return;
		}
		let region = (!dragging).then(|| self.chrome.hits.to_vec());
		self.ui.set_input_region(region);
	}

	/// The pet's state for `ctl state` (assertions and live inspection).
	pub fn state_json(&self) -> serde_json::Value {
		let s = &self.state;
		let cat = self.cat_rect();
		let stats = self.compositor.cache_stats();
		let at = self.to_view(self.mouse);
		let click_through = !self.ui.in_input_region(at.x as f32, at.y as f32);
		json!({
			"pose": s.pose.name(),
			"thinking": s.thinking,
			"sessions": self.working_sessions(),
			"openaiCount": s.openai_count,
			"anthropicCount": s.anthropic_count,
			"speech": s.speech,
			"speechKind": format!("{:?}", s.speech_kind),
			"purring": s.purring,
			"sleeping": s.sleeping,
			"hunting": s.hunting,
			"heat": s.heat,
			"jumpPhase": s.jump_phase,
			"reactionBadge": format!("{:?}", s.reaction_badge),
			"editPops": s.edit_pops.len(),
			"mochiStretch": s.mochi_stretch_active,
			"tier": format!("{:?}", self.motion.tier),
			"frame": [self.frame.x, self.frame.y, self.frame.width, self.frame.height],
			"catRect": [cat.x, cat.y, cat.width, cat.height],
			"mouse": [self.mouse.x, self.mouse.y],
			"clickThrough": click_through,
			"dragging": self.drag.is_some(),
			"skin": crate::pet::menu::skin_key(self.compositor.skin()),
			"petSize": self.applied.pet_size,
			"stretchIntervalMin": self.stretch_interval,
			"frames": { "reused": stats.reused, "recorded": stats.recorded },
		})
	}
}

/// `rect` as `[x, y, w, h]` in `f32`.
const fn rect4(rect: Rect) -> [f32; 4] {
	[rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32]
}

/// `rect`'s size as `[w, h]` in `f32`.
const fn size2(rect: Rect) -> [f32; 2] {
	[rect.width as f32, rect.height as f32]
}

/// Closing the window (Hide Clawdi, or Tern turning the pet off or quitting)
/// drops the pet, which saves where it sat (port of
/// `ClawdiController.shutdown`).
impl Drop for Pet {
	fn drop(&mut self) {
		if self.windowed {
			let frame = self.restore_frame.unwrap_or(self.frame);
			let stored = place::stored_from_frame(frame, self.primary_height);
			self.edit_settings(|s| s.pet_position = Some(stored));
		}
	}
}

impl HasUi for Pet {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl GpuPolicy for Pet {
	fn render_options(&mut self) -> RenderOptions {
		self.options.get()
	}
}

impl Doc for Pet {
	const SERVICES: &'static [stencil_window::Service] = &[stencil_system::service::<Self>()];

	fn gpu(&mut self) -> Option<&mut dyn GpuPolicy> {
		Some(self)
	}

	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	fn attached(&mut self, host: &mut Host) {
		self.windowed = true;
		let displays = host.displays();
		let frame = place::initial_frame(self.shared.borrow().settings(), &displays);
		let window = host.window();
		window.set_frame(frame.into());
		window.show(false);
		self.frame = frame;
		self.frame_settle_until = self.ui.now + FRAME_SETTLE_MS;
		self.update_displays(&displays);
		if let Some(mouse) = host.cursor_position() {
			self.mouse = mouse.into();
		}
		#[cfg(target_os = "macos")]
		self.check_permissions();
	}

	fn tick(&mut self, _now_ms: f64) -> bool {
		self.now = self.ui.now / 1000.0;
		if !self.windowed {
			let view = self.view_size();
			self.frame = Rect { x: 0.0, y: 0.0, width: view.width, height: view.height };
		}
		self.sync_shared();
		self.tick_stretch();
		self.poll_agents();
		self.frame_tick();
		self.render();
		let doc_now = self.ui.now;
		if let Some(due) = self.stretch_due {
			self.ui.wake_at(due * 1000.0);
		}
		// Visible, every tier keeps frames coming; hidden or covered, frames
		// stop and the workers' wakes run `refresh`.
		match self.motion.tier {
			FrameRateTier::Interactive => true,
			tier => {
				let fps = f64::from(tier.range().preferred);
				self.ui.wake_at(stencil_ui::anim::grid_after(doc_now, fps));
				false
			},
		}
	}

	fn refresh(&mut self) {
		self.stamp_now();
		self.tick_stretch();
		self.poll_agents();
	}

	/// Follows the system appearance.
	fn preferences(&mut self, system: stencil_ui::Preferences) -> stencil_ui::Preferences {
		stencil_kit::Theme::follow(&mut self.ui, system)
	}

	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	fn sync(&mut self, host: &mut Host) {
		self.windows.apply_options(self.options.get());
		if std::mem::take(&mut self.hide_requested) {
			if let Some(hide) = &self.on_hide {
				hide();
			}
			host.close();
			return;
		}
		let window = host.window();
		let before = self.frame;
		let now = self.ui.now;
		if now < self.frame_settle_until || now >= self.frame_due {
			self.frame = window.frame().into();
			self.frame_due = now + FRAME_REFRESH_MS;
		}
		if let Some(mouse) = host.cursor_position() {
			self.mouse = mouse.into();
		}
		self.sync_drag();
		if let Some(frame) = self.pending_frame.take() {
			window.set_frame(frame.into());
			self.frame = frame;
			self.frame_settle_until = now + FRAME_SETTLE_MS;
		}
		if self.frame != before || std::mem::take(&mut self.displays_dirty) {
			self.update_displays(&host.displays());
		}
		self.open_pattern_editor(host);
		self.sync_input_region();
	}

	fn menus(&mut self) -> Option<&mut Menus> {
		Some(&mut self.menus)
	}

	fn menu_action(&mut self, id: &str) {
		self.stamp_now();
		self.run_menu_action(id);
	}
}

impl HasSystem for Pet {
	fn system(&mut self) -> &mut System {
		&mut self.system
	}

	fn system_event(&mut self, event: &SystemEvent) {
		self.stamp_now();
		match event {
			SystemEvent::GlobalInput(GlobalInput::KeyDown) => self.key_down(),
			SystemEvent::GlobalInput(GlobalInput::Scroll { .. }) => self.scroll(),
			SystemEvent::DisplaysChanged => {
				self.displays_dirty = true;
				self.frame_due = f64::NEG_INFINITY;
			},
			_ => {},
		}
	}
}
