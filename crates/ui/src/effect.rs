//! Screen transitions: a one-shot effect played over a captured frame.
//!
//! [`Document::play_effect`] (or
//! [`Ui::play_effect_then`](crate::Ui::play_effect_then) with the change to
//! reveal) asks for one. At the next paint ([`Document::scene`]) the document
//! renders its display list as it stands into a GPU texture
//! ([`gfx::Renderer::render_to_texture`]); from then on every scene ends with
//! two full-viewport layers over that texture until the effect's duration has
//! passed on the document clock, so drivers need nothing new, headless shots
//! are deterministic and `freeze-anims` stops an effect mid-way like any
//! animation.
//!
//! The captured frame replaces what lies under it rather than blending over
//! it (a translucent window would otherwise double its glass): a
//! [`gfx::BlendMode::DestinationOut`] layer erases the new frame where the
//! old one still is, and a [`gfx::BlendMode::Plus`] layer adds the old
//! frame there. For an [`Effect::Filter`] both carry the same registered
//! filter ([`gfx::Filter::Custom`]), a pass over the layer's texture on the
//! GPU (the renderer's filter pipeline, the only place a whole captured
//! frame can be displaced per pixel); the fade gives both the fading
//! opacity, which makes the pair an exact crossfade.
//!
//! Under `prefers-reduced-motion` every effect plays as [`Effect::Fade`].
//!
//! This remains a whole-viewport operation. For independently retained subtree
//! pixels, use [`crate::snapshot`] instead (the `stencil-effects` crate plays
//! CSS-described transitions of them).

use smallvec::SmallVec;

use crate::{Document, color::Rgba, gfx, paint};

/// A screen transition.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Effect {
	/// The old frame fades out over the new one.
	#[default]
	Fade,
	/// The old frame goes through an app's registered filter.
	Filter(FilterEffect),
}

impl Effect {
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
pub struct FilterEffect {
	/// The registered filter pass.
	pub kind:     gfx::FilterKind,
	/// How long it plays, in ms of document time.
	pub duration: f64,
	/// The filter's params ([`gfx::Filter::Custom`]) at a progress from 0
	/// to 1, for a seed that differs from one play to the next.
	pub params:   fn(f32, u32) -> SmallVec<[[f32; 4]; 4]>,
}

impl PartialEq for FilterEffect {
	fn eq(&self, other: &Self) -> bool {
		self.kind == other.kind
			&& self.duration == other.duration
			&& std::ptr::fn_addr_eq(self.params, other.params)
	}
}

/// A playing effect.
#[derive(Clone, Debug)]
struct Playing {
	effect: Effect,
	/// The captured frame.
	image:  gfx::ImageLease,
	/// Document time it was captured at.
	start:  f64,
	/// [`FilterEffect::params`]'s seed.
	seed:   u32,
}

/// A document's effect bookkeeping.
#[derive(Debug, Default)]
pub struct EffectState {
	/// Independent subtree captures.
	pub(crate) snapshots: crate::snapshot::SnapshotState,
	/// Requested; captured at the next paint.
	pending:              Option<Effect>,
	playing:              Option<Playing>,
	/// Effects captured so far (seeds [`FilterEffect::params`]).
	plays:                u32,
}

impl EffectState {
	/// Whether an effect waits for its capture or is playing (the document
	/// wants frames).
	pub const fn active(&self) -> bool {
		self.pending.is_some() || self.playing.is_some() || self.snapshots.pending()
	}
}

impl Document {
	/// Plays `effect` over what the document shows now: the next paint
	/// captures the frame, later ones composite the effect over whatever the
	/// document shows then. Change the document only after that capture
	/// ([`Ui::play_effect_then`](crate::Ui::play_effect_then) runs the change at
	/// the right time), or the capture shows the change already. A request
	/// while another effect plays captures that one mid-way and takes over.
	pub const fn play_effect(&mut self, effect: Effect) {
		self.effect.pending = Some(effect);
	}

	/// Whether a [`Self::play_effect`] request still waits for the paint that
	/// captures the frame.
	pub const fn effect_capture_pending(&self) -> bool {
		self.effect.pending.is_some()
	}

	/// The playing effect (as played: [`Effect::Fade`] under reduced motion)
	/// and its progress from 0 to 1.
	pub fn effect_playing(&self) -> Option<(Effect, f32)> {
		self
			.effect
			.playing
			.as_ref()
			.map(|p| (p.effect, progress(p, self.now)))
	}

	/// Moves the playing effect to `ms` into its play
	/// ([`Self::seek_animations`]).
	pub(crate) fn seek_effect(&mut self, ms: f64) {
		if let Some(playing) = &mut self.effect.playing {
			playing.start = self.now - ms;
		}
		tick(self);
	}
}

/// Share of `playing`'s duration elapsed at `now`.
fn progress(playing: &Playing, now: f64) -> f32 {
	((now - playing.start) / playing.effect.duration()).clamp(0.0, 1.0) as f32
}

/// Retires completed effects on the document clock, independently of painting.
pub(crate) fn tick(doc: &mut Document) {
	let finished = doc
		.effect
		.playing
		.as_ref()
		.is_some_and(|playing| progress(playing, doc.now) >= 1.0);
	if finished {
		doc.effect.playing = None;
	}
	doc.paint.dirty |= finished;
}

/// Appends the playing effect to the freshly built scene, or ends it when
/// its time is up; then honors a pending request by capturing that scene.
pub(crate) fn end_scene(doc: &mut Document, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) {
	tick(doc);
	crate::snapshot::end_scene(doc, gpu, renderer);
	crate::extension::end_scene(doc);
	let _span = tracing::trace_span!("screen_effect").entered();
	if let Some(playing) = &doc.effect.playing {
		let t = progress(playing, doc.now);
		let clip = doc.window_corners().map(|c| c.shape(doc.viewport));
		if let Some((rect, radii)) = clip {
			doc.paint.scene.push_clip(rect, radii);
		}
		compose(&mut doc.paint.scene, playing, t, doc.viewport);
		if clip.is_some() {
			doc.paint.scene.pop_clip();
		}
	}
	let Some(effect) = doc.effect.pending.take() else {
		return;
	};
	let px = |v: f32| (v * doc.scale).round() as u32;
	let gfx::Size { w, h } = doc.viewport;
	let clear = paint::canvas_color(doc);
	let mut glyphs = crate::frame::GlyphSource { fonts: &mut doc.fonts };
	let image = renderer.render_to_texture(
		gpu,
		&doc.paint.scene,
		&mut glyphs,
		px(w),
		px(h),
		doc.scale,
		clear,
	);
	// The current scene retains the replaced effect through its last draw.
	let image = renderer.retire_image_on_drop(image);
	doc.effect.plays = doc.effect.plays.wrapping_add(1);
	let effect = if doc.reduced_motion {
		Effect::Fade
	} else {
		effect
	};
	doc.effect.playing = Some(Playing { effect, image, start: doc.now, seed: doc.effect.plays });
}

/// The knockout and the captured frame over the whole `viewport` at
/// progress `t`.
fn compose(scene: &mut gfx::Scene, playing: &Playing, t: f32, gfx::Size { w, h }: gfx::Size) {
	let bounds = gfx::Rect::new(0.0, 0.0, w, h);
	let (filters, opacity) = match playing.effect {
		Effect::Filter(filter) => {
			let params = (filter.params)(t, playing.seed);
			(vec![gfx::Filter::Custom { kind: filter.kind, params, aux: None, shape: None }], 1.0)
		},
		Effect::Fade => (Vec::new(), 1.0 - t),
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
