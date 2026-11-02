//! Screen transitions: a one-shot effect played over a captured frame.
//!
//! [`play`] (or [`play_then`] with the change to reveal) asks for one. At
//! the next paint ([`Document::scene`]) this module's extension renders the
//! finished display list into a GPU texture
//! ([`gfx::Renderer::render_to_texture`], its [`ExtensionDesc::finish`]
//! hook); from then on every scene ends with two full-viewport layers over
//! that texture until the effect's duration has passed on the document
//! clock, so drivers need nothing new, headless shots are deterministic and
//! `freeze-anims` stops an effect mid-way like any animation.
//!
//! The captured frame replaces what lies under it rather than blending over
//! it (a translucent window would otherwise double its glass): a
//! [`gfx::BlendMode::DestinationOut`] layer erases the new frame where the
//! old one still is, and a [`gfx::BlendMode::Plus`] layer adds the old
//! frame there. For a [`ScreenTransition::Filter`] both carry the same
//! registered filter ([`gfx::Filter::Custom`]), a pass over the layer's
//! texture on the GPU (the renderer's filter pipeline, the only place a
//! whole captured frame can be displaced per pixel); the fade gives both the
//! fading opacity, which makes the pair an exact crossfade. Both clip to the
//! document's rounded viewport ([`Document::window_corners`]).
//!
//! Under `prefers-reduced-motion` every effect plays as
//! [`ScreenTransition::Fade`].
//!
//! This remains a whole-viewport operation. For independently retained
//! subtree pixels, use [`stencil_ui::snapshot`] instead ([`crate::snapshot`]
//! plays CSS-described transitions of them).

use std::sync::OnceLock;

use smallvec::SmallVec;
use stencil_ui::{
	Document, ElementExtension, ExtensionDesc, ExtensionId, HasUi, Ui, color::Rgba, gfx,
	register_extension,
};

/// A screen transition.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ScreenTransition {
	/// The old frame fades out over the new one.
	#[default]
	Fade,
	/// The old frame goes through an app's registered filter.
	Filter(FilterTransition),
}

impl ScreenTransition {
	/// How long it plays, in ms of document time.
	pub const fn duration(self) -> f64 {
		match self {
			Self::Fade => 260.0,
			Self::Filter(filter) => filter.duration,
		}
	}
}

/// A screen transition an app defines: a registered filter
/// ([`gfx::register_filter`]) over the captured frame, which replaces the
/// new frame wherever the filter leaves the old one's pixels.
#[derive(Clone, Copy, Debug)]
pub struct FilterTransition {
	/// The registered filter pass.
	pub kind:     gfx::FilterKind,
	/// How long it plays, in ms of document time.
	pub duration: f64,
	/// The filter's params ([`gfx::Filter::Custom`]) at a progress from 0
	/// to 1, for a seed that differs from one play to the next.
	pub params:   fn(f32, u32) -> SmallVec<[[f32; 4]; 4]>,
}

impl PartialEq for FilterTransition {
	fn eq(&self, other: &Self) -> bool {
		self.kind == other.kind
			&& self.duration == other.duration
			&& std::ptr::fn_addr_eq(self.params, other.params)
	}
}

/// Plays `effect` over what `doc` shows now.
///
/// The next paint captures the frame, later ones composite the effect over
/// whatever the document shows then. Change the document only after that
/// capture ([`play_then`] runs
/// the change at the right time), or the capture shows the change already.
/// A request while another effect plays captures that one mid-way and takes
/// over. Does nothing in a document created before [`crate::Effects`]
/// registered.
pub fn play(doc: &mut Document, effect: ScreenTransition) {
	if let Some(id) = EXTENSION.get().copied() {
		doc.with_extension::<Screen, _>(id, |screen, _| screen.pending = Some(effect));
	}
}

/// [`play`]s `effect` and runs `then`, the change the effect uncovers, once
/// the next paint has captured the frame (in the following
/// [`stencil_ui::run_callbacks`], [`Ui::after_capture`]).
pub fn play_then<A: HasUi>(
	ui: &mut Ui<A>,
	effect: ScreenTransition,
	then: impl FnOnce(&mut A) + 'static,
) {
	play(ui, effect);
	ui.after_capture(then);
}

/// Whether a [`play`] request still waits for the paint that captures the
/// frame.
pub fn capture_pending(doc: &Document) -> bool {
	screen(doc).is_some_and(|screen| screen.pending.is_some())
}

/// The playing effect (as played: [`ScreenTransition::Fade`] under reduced
/// motion) and its progress from 0 to 1.
pub fn playing(doc: &Document) -> Option<(ScreenTransition, f32)> {
	screen(doc)?
		.playing
		.as_ref()
		.map(|p| (p.effect, progress(p, doc.now)))
}

/// The extension's id, set once by [`register`].
static EXTENSION: OnceLock<ExtensionId> = OnceLock::new();

/// Registers the screen transitions extension.
pub(crate) fn register() {
	let id = register_extension(ExtensionDesc {
		name:       "screen-transitions",
		properties: Vec::new(),
		paints:     None,
		transforms: None,
		prepare:    None,
		finish:     Some(finish),
		create:     |_| -> Box<dyn ElementExtension> { Box::new(Screen::default()) },
	});
	if EXTENSION.set(id).is_err() {
		unreachable!("`Effects` registers once");
	}
}

/// `doc`'s instance of the extension.
fn screen(doc: &Document) -> Option<&Screen> {
	doc.extension::<Screen>(*EXTENSION.get()?)
}

/// A playing effect.
#[derive(Clone, Debug)]
struct Playing {
	effect: ScreenTransition,
	/// The captured frame.
	image:  gfx::ImageLease,
	/// Document time it was captured at.
	start:  f64,
	/// [`FilterTransition::params`]'s seed.
	seed:   u32,
}

/// A document's screen transition: requested, playing, and how many played.
#[derive(Debug, Default)]
struct Screen {
	/// Requested; captured at the next paint.
	pending: Option<ScreenTransition>,
	playing: Option<Playing>,
	/// Effects captured so far (seeds [`FilterTransition::params`]).
	plays:   u32,
}

impl ElementExtension for Screen {
	fn tick(&mut self, doc: &mut Document) {
		self.retire(doc);
		// Each frame draws the next step.
		if self.playing.is_some() {
			doc.request_scene();
		}
	}

	fn seek(&mut self, doc: &mut Document, ms: f64) {
		if let Some(playing) = &mut self.playing {
			playing.start = doc.now - ms;
		}
		self.retire(doc);
	}

	fn active(&self, _doc: &Document) -> bool {
		self.pending.is_some() || self.playing.is_some()
	}

	fn capture_pending(&self) -> bool {
		self.pending.is_some()
	}
}

impl Screen {
	/// Retires a completed effect on the document clock, independently of
	/// painting.
	fn retire(&mut self, doc: &mut Document) {
		let finished = self
			.playing
			.as_ref()
			.is_some_and(|playing| progress(playing, doc.now) >= 1.0);
		if finished {
			self.playing = None;
			doc.request_scene();
		}
	}

	/// Appends the playing effect to the freshly built `scene`, or ends it
	/// when its time is up; then honors a pending request by capturing that
	/// scene.
	fn finish(
		&mut self,
		doc: &mut Document,
		scene: &mut gfx::Scene,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
	) {
		self.retire(doc);
		let _span = tracing::trace_span!("screen_effect").entered();
		if let Some(playing) = &self.playing {
			let t = progress(playing, doc.now);
			let clip = doc.window_corners().map(|c| c.shape(doc.viewport));
			if let Some((rect, radii)) = clip {
				scene.push_clip(rect, radii);
			}
			compose(scene, playing, t, doc.viewport);
			if clip.is_some() {
				scene.pop_clip();
			}
		}
		let Some(effect) = self.pending.take() else {
			return;
		};
		let px = |v: f32| (v * doc.scale).round() as u32;
		let gfx::Size { w, h } = doc.viewport;
		let clear = doc.canvas_color();
		let image =
			renderer.render_to_texture(gpu, scene, &mut doc.fonts, px(w), px(h), doc.scale, clear);
		// The current scene retains the replaced effect through its last draw.
		let image = renderer.retire_image_on_drop(image);
		self.plays = self.plays.wrapping_add(1);
		let effect = if doc.reduced_motion {
			ScreenTransition::Fade
		} else {
			effect
		};
		self.playing = Some(Playing { effect, image, start: doc.now, seed: self.plays });
	}
}

/// The extension's [`ExtensionDesc::finish`]: nothing while no effect is
/// requested or playing.
fn finish(
	id: ExtensionId,
	doc: &mut Document,
	scene: &mut gfx::Scene,
	gpu: &gfx::Gpu,
	renderer: &mut gfx::Renderer,
) {
	let idle = doc
		.extension::<Screen>(id)
		.is_none_or(|screen| screen.pending.is_none() && screen.playing.is_none());
	if !idle {
		doc.with_extension::<Screen, _>(id, |screen, doc| screen.finish(doc, scene, gpu, renderer));
	}
}

/// Share of `playing`'s duration elapsed at `now`.
fn progress(playing: &Playing, now: f64) -> f32 {
	((now - playing.start) / playing.effect.duration()).clamp(0.0, 1.0) as f32
}

/// The knockout and the captured frame over the whole `viewport` at
/// progress `t`.
fn compose(scene: &mut gfx::Scene, playing: &Playing, t: f32, gfx::Size { w, h }: gfx::Size) {
	let bounds = gfx::Rect::new(0.0, 0.0, w, h);
	let (filters, opacity) = match playing.effect {
		ScreenTransition::Filter(filter) => {
			let params = (filter.params)(t, playing.seed);
			(vec![gfx::Filter::Custom { kind: filter.kind, params, aux: None, shape: None }], 1.0)
		},
		ScreenTransition::Fade => (Vec::new(), 1.0 - t),
	};
	let mut knockout = gfx::Layer::new(bounds);
	knockout.filters.clone_from(&filters);
	knockout.opacity = opacity;
	knockout.blend = gfx::BlendMode::DestinationOut;
	scene.push_layer(knockout);
	scene.fill(bounds, gfx::Radii::ZERO, &gfx::Paint::Solid(Rgba::BLACK));
	scene.pop_layer();
	let mut frame = gfx::Layer::new(bounds);
	frame.filters = filters;
	frame.opacity = opacity;
	frame.blend = gfx::BlendMode::Plus;
	scene.push_layer(frame);
	scene.retain_image(&playing.image);
	scene.image(bounds, gfx::Radii::ZERO, playing.image.id(), 1.0, gfx::Sampling::Linear);
	scene.pop_layer();
}
