//! The compositor: rasterizes a pose for a [`RenderState`] into a crisp
//! frame, and caches frames so steady states reuse their pixels.
//!
//! This is the Swift `PixelCompositor`'s monolithic path on tiny-skia:
//! anti-aliased fills, strokes and clips like Core Graphics' defaults (the
//! pixel-art rects sit on the integer grid, so they stay crisp; rotated and
//! sub-pixel parts get smooth edges), fill then stroke, CSS-variable
//! colors from the pattern, clip paths, procedural ear/tail components,
//! pattern spots stamped through the cell mappings, heat tint and every
//! dynamic transform. The sticker outline is not in the frame: the painters
//! draw it on the GPU ([`Frame::outline`]).

use std::{f64::consts::PI, sync::Arc};

use stencil_color::Rgb8;
use stencil_ui::gfx;
use tiny_skia::{
	FillRule, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform,
};

use crate::{
	assets,
	motion::{ScrollReaction, StretchChain},
	pattern::{PatternModel, PatternPart, model::parse_hex_rgb},
	render::{
		PetSkin,
		cache::GenerationalCache,
		cells::{CellMappings, CellPixelMapping},
		dynamic::{dynamic_transform, hunting_amount, stretch_pose_peak},
		path::numbers,
		rhythm::{KNEAD_PERIOD, blinking, breathe_phase, ear_angles, idle_tail_angle, phase},
		scene::{ColorRef, NodeStyle, Pose, PoseLibrary, RectGeometry, SceneNode, ViewBox},
		stretch::StretchMorph,
	},
	state::{PetPose, RenderState},
};

/// Largest supersampled frame dimension, device pixels.
pub const MAX_RENDER_DIMENSION: f64 = 768.0;
/// Hot-generation budget of the frame cache, bytes.
const FRAME_CACHE_BUDGET: usize = 16 << 20;
/// Cursor-tracking buckets per pose unit in the frame keys.
const TRACKING_BUCKETS_PER_UNIT: f64 = 4.0;

/// The supersample scale for a pet drawn at `on_screen` points per pose unit
/// on a `backing_scale` display: at least 1, capped so the frame's longer
/// side stays within [`MAX_RENDER_DIMENSION`].
pub fn render_scale(on_screen: f64, backing_scale: f64, view_box: ViewBox) -> f64 {
	if view_box.width <= 0.0 || view_box.height <= 0.0 {
		return backing_scale;
	}
	let cap = MAX_RENDER_DIMENSION / view_box.width.max(view_box.height);
	(on_screen * backing_scale).min(cap).max(1.0)
}

/// A rendered pet frame: premultiplied RGBA, rows top-down, the fill only
/// (the sticker outline is drawn around it by the painter).
#[derive(Clone, Debug)]
pub struct Frame {
	pixmap:        Pixmap,
	view_box:      ViewBox,
	outline_color: Rgb8,
	scale:         f64,
}

impl Frame {
	/// Width in device pixels.
	pub fn width(&self) -> u32 {
		self.pixmap.width()
	}

	/// Height in device pixels.
	pub fn height(&self) -> u32 {
		self.pixmap.height()
	}

	/// Premultiplied RGBA bytes, `width * 4` per row, top row first.
	pub fn pixels(&self) -> &[u8] {
		self.pixmap.data()
	}

	/// The pose rectangle the frame covers, in pose units.
	pub const fn view_box(&self) -> ViewBox {
		self.view_box
	}

	/// Device pixels per pose unit.
	pub const fn scale(&self) -> f64 {
		self.scale
	}

	/// The frame as a tiny-skia pixmap.
	pub const fn pixmap(&self) -> &Pixmap {
		&self.pixmap
	}

	/// The sticker outline to draw around the frame.
	pub fn outline(&self) -> Outline {
		Outline {
			// One pose unit, `scale.rounded()` like Swift's dilation.
			radius:      (self.scale.round() as u32).max(1),
			frame_width: self.width(),
			color:       self.outline_color,
		}
	}
}

/// A frame's sticker outline: its silhouette dilated by about one pose unit.
///
/// It is the pattern's outline color, under the fill. The painters draw it
/// as a [`gfx::Filter::Outline`] on the layer holding the frame image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outline {
	/// Thickness in frame pixels.
	pub radius:      u32,
	/// The frame's width in pixels, relating the radius to the drawn size.
	pub frame_width: u32,
	/// The pattern's resolved outline color.
	pub color:       Rgb8,
}

impl Outline {
	/// The filter for the frame drawn `width` logical px wide: the radius
	/// scales with the frame's pixels.
	pub fn filter(self, width: f32) -> gfx::Filter {
		gfx::Filter::Outline {
			radius: self.radius as f32 * width / self.frame_width.max(1) as f32,
			color:  self.color.into(),
		}
	}
}

/// Hit/miss counters of the compositor's frame cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
	/// Frames served from the frame cache.
	pub frame_hits:   u64,
	/// Frames rasterized.
	pub frame_misses: u64,
}

/// Everything that distinguishes one frame's pixels from another's.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FrameKey {
	pose:              PetPose,
	scale_bucket:      i64,
	width:             u32,
	height:            u32,
	pattern_signature: Arc<str>,
	visual_signature:  VisualSignature,
}

/// Rasterizes poses of one skin, with a frame cache.
pub struct Compositor {
	skin:              PetSkin,
	library:           Arc<PoseLibrary>,
	mappings:          Arc<CellMappings>,
	skip_user_patches: bool,
	frame_cache:       GenerationalCache<FrameKey, Arc<Frame>>,
	pattern_signature: Option<(PatternModel, Arc<str>)>,
	stretch_morph:     Option<StretchMorph>,
	stats:             CacheStats,
}

impl Compositor {
	/// A compositor for `skin`'s bundled pose library. Fixed-palette skins
	/// ignore the user's pattern spots.
	pub fn new(skin: PetSkin) -> Self {
		let mut compositor = Self::with_library(assets::pose_library(skin), assets::cell_mappings());
		compositor.skin = skin;
		compositor.skip_user_patches = !skin.uses_procedural_rig();
		compositor
	}

	/// A compositor over an explicit library and mappings (drawing pattern
	/// spots).
	pub fn with_library(library: Arc<PoseLibrary>, mappings: Arc<CellMappings>) -> Self {
		Self {
			skin: PetSkin::Cat,
			stretch_morph: StretchMorph::build(&library),
			library,
			mappings,
			skip_user_patches: false,
			frame_cache: GenerationalCache::new(FRAME_CACHE_BUDGET, |frame| frame.pixels().len()),
			pattern_signature: None,
			stats: CacheStats::default(),
		}
	}

	/// The skin this compositor was made for.
	pub const fn skin(&self) -> PetSkin {
		self.skin
	}

	/// Whether the user's pattern spots are skipped.
	pub const fn skips_user_patches(&self) -> bool {
		self.skip_user_patches
	}

	/// Skip (or draw) the user's pattern spots; fixed-palette skins own
	/// their colors.
	pub fn set_skip_user_patches(&mut self, skip: bool) {
		if self.skip_user_patches != skip {
			self.skip_user_patches = skip;
			self.frame_cache.clear();
		}
	}

	/// Frame-cache hit/miss counters.
	pub const fn cache_stats(&self) -> CacheStats {
		self.stats
	}

	/// The pose library.
	pub fn library(&self) -> &PoseLibrary {
		&self.library
	}

	/// The rectangle `pose` is drawn in.
	pub fn view_box(&self, pose: PetPose) -> ViewBox {
		self.library.pose(pose.name()).view_box_rect()
	}

	/// The frame-cache key of `state` at `scale`: equal keys render
	/// identical pixels, so a host can skip work while the key is stable.
	pub fn frame_key(&mut self, state: &RenderState, scale: f64) -> FrameKey {
		let (scale, width, height) = self.canvas(state.pose, scale);
		self.frame_key_for(state, scale, width, height)
	}

	fn canvas(&self, pose: PetPose, scale: f64) -> (f64, u32, u32) {
		let view_box = self.view_box(pose);
		let scale = scale.max(1.0);
		let width = ((view_box.width * scale).ceil() as u32).max(1);
		let height = ((view_box.height * scale).ceil() as u32).max(1);
		(scale, width, height)
	}

	fn frame_key_for(
		&mut self,
		state: &RenderState,
		scale: f64,
		width: u32,
		height: u32,
	) -> FrameKey {
		FrameKey {
			pose: state.pose,
			scale_bucket: scale_bucket(scale),
			width,
			height,
			pattern_signature: self.cached_pattern_signature(&state.pattern),
			visual_signature: visual_signature(state, scale),
		}
	}

	fn cached_pattern_signature(&mut self, pattern: &PatternModel) -> Arc<str> {
		if let Some((cached, signature)) = &self.pattern_signature
			&& cached == pattern
		{
			return Arc::clone(signature);
		}
		let signature: Arc<str> = pattern.signature().into();
		self.pattern_signature = Some((pattern.clone(), Arc::clone(&signature)));
		signature
	}

	/// Renders `state` supersampled at `scale` (at least 1): the frame is
	/// `ceil(view_box * scale)` pixels, carrying the sticker outline the
	/// painter draws around it.
	pub fn render(&mut self, state: &RenderState, scale: f64) -> Arc<Frame> {
		let (scale, width, height) = self.canvas(state.pose, scale);
		let key = self.frame_key_for(state, scale, width, height);
		if let Some(frame) = self.frame_cache.get(&key) {
			self.stats.frame_hits += 1;
			return Arc::clone(frame);
		}
		self.stats.frame_misses += 1;
		let _span =
			tracing::trace_span!("clawdi_rasterize", pose = state.pose.name(), scale).entered();

		let library = Arc::clone(&self.library);
		let pose = library.pose(state.pose.name());
		let mut pixmap = Pixmap::new(width, height).expect("frame size is non-zero");
		Raster {
			library: &library,
			mappings: &self.mappings,
			pose,
			state,
			skip_user_patches: self.skip_user_patches,
			morph: self.stretch_morph.as_ref(),
			colors: Colors::new(&state.pattern, state),
			pixmap: &mut pixmap,
		}
		.draw_pose(scale);
		let outline_color =
			parse_hex_rgb(&state.pattern.resolved_outline_color()).unwrap_or(Rgb8([255, 255, 255]));
		let frame = Arc::new(Frame { pixmap, view_box: pose.view_box_rect(), scale, outline_color });
		self.frame_cache.insert(key, Arc::clone(&frame));
		frame
	}

	/// Drops every cached frame.
	pub fn clear_caches(&mut self) {
		self.frame_cache.clear();
	}
}

fn scale_bucket(scale: f64) -> i64 {
	(scale * 1000.0).round() as i64
}

fn quantized(value: f64, scale: f64) -> i64 {
	(value * scale).round() as i64
}

/// A point quantized at some resolution.
type QPoint = (i64, i64);

fn point_signature(point: stencil_platform::Point, scale: f64) -> QPoint {
	(quantized(point.x, scale), quantized(point.y, scale))
}

fn heat_bucket(state: &RenderState) -> i64 {
	let heat = quantized(state.heat.clamp(0.0, 1.0), 15.0);
	let stretching = quantized(state.stretching_heat.clamp(0.0, 1.0), 15.0);
	(heat << 8) | stretching
}

/// Hunting, returning from a hunt, and the quantized hunt amount.
fn hunting_signature(state: &RenderState) -> (bool, bool, i64) {
	(state.hunting, state.hunting_return, quantized(hunting_amount(state), 128.0))
}

/// The quantized pose inputs that decide a frame's pixels. Fixed-size and
/// allocation-free so a cache hit costs no heap work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct VisualSignature {
	/// Body, face, eyes and pupils tracking (idle only).
	tracking:  Option<[QPoint; 4]>,
	purring:   bool,
	sleeping:  bool,
	hunting:   (bool, bool, i64),
	heat:      i64,
	purr_face: QPoint,
	animation: AnimationSignature,
}

fn visual_signature(state: &RenderState, scale: f64) -> VisualSignature {
	let tracking = (state.pose == PetPose::Idle).then(|| {
		let t = &state.tracking;
		[t.body, t.face, t.eyes, t.pupils].map(|p| point_signature(p, TRACKING_BUCKETS_PER_UNIT))
	});
	VisualSignature {
		tracking,
		purring: state.purring,
		sleeping: state.sleeping,
		hunting: hunting_signature(state),
		heat: heat_bucket(state),
		purr_face: point_signature(state.purr_face_offset, scale),
		animation: animation_signature(state),
	}
}

/// The animation inputs of a pose, quantized so steady motion maps onto a
/// bounded set of frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum AnimationSignature {
	Idle {
		tail:     i64,
		/// `-1` when it does not count (hunting).
		breathe:  i64,
		whiskers: u8,
		ears:     QPoint,
		bob:      u8,
		/// Knead phase and cycle, while kneading.
		knead:    Option<QPoint>,
		/// 0 open, 1 blinking, 2 closed.
		blink:    u8,
	},
	Jump(QPoint),
	Static,
	StretchDefault {
		progress: i64,
		jitter:   i64,
	},
	Scroll {
		scroll:        i64,
		stretch:       i64,
		/// Missing segments read as zero, as the renderer does.
		segments:      [i64; StretchChain::SEGMENT_COUNT],
		pose_progress: i64,
		jump:          i64,
		bubble_jump:   i64,
	},
}

/// The animation inputs of the pose.
fn animation_signature(state: &RenderState) -> AnimationSignature {
	match state.pose {
		PetPose::Idle | PetPose::SleepCurl => idle_animation_signature(state),
		PetPose::JumpIng => AnimationSignature::Jump((
			quantized(phase(state.time, 0.32), 64.0),
			quantized(phase(state.time, 0.42), 64.0),
		)),
		PetPose::PressLeft | PetPose::PressRight | PetPose::JumpStart => AnimationSignature::Static,
		PetPose::StretchDefault => {
			let jitter = if state.stretch_pose_progress > 0.95 {
				(state.time / 0.09).floor() as i64
			} else {
				0
			};
			AnimationSignature::StretchDefault {
				progress: quantized(state.stretch_pose_progress, 1000.0),
				jitter,
			}
		},
		PetPose::Scroll | PetPose::StretchStart | PetPose::StretchEnd => {
			let mut segments = [0; StretchChain::SEGMENT_COUNT];
			for (slot, dx) in segments.iter_mut().zip(&state.stretch_segment_dx) {
				*slot = quantized(*dx, 1000.0);
			}
			AnimationSignature::Scroll {
				scroll: quantized(state.scroll_progress, 1000.0),
				stretch: quantized(state.stretch_t, 1000.0),
				segments,
				pose_progress: quantized(state.stretch_pose_progress, 1000.0),
				jump: quantized(state.jump_y, 1000.0),
				bubble_jump: quantized(state.bubble_jump_y, 1000.0),
			}
		},
	}
}

fn idle_animation_signature(state: &RenderState) -> AnimationSignature {
	let time = state.time;
	let tail = idle_tail_angle(
		time,
		state.hunting,
		state.purring,
		state.sleeping,
		state.thinking,
		state.flourish,
		state.flourish_phase,
	);
	let breathe = if !state.hunting && !state.hunting_return {
		quantized(breathe_phase(time), 12.0)
	} else {
		-1
	};
	let whiskers = if state.purring {
		u8::from((time / 0.42 * 2.0 * PI).sin() > 0.0)
	} else {
		u8::from(phase(time, 8.0) > 0.90)
	};
	let (left, right) = ear_angles(time, state.flourish, state.flourish_phase);
	let blink = if state.eyes_closed() {
		2
	} else {
		u8::from(blinking(time))
	};
	let bob = u8::from(state.purring && phase(time, 1.1) >= 0.5);
	let knead = (state.knead_phase > 0.0)
		.then(|| (quantized(state.knead_phase, 32.0), quantized(phase(time, KNEAD_PERIOD), 32.0)));
	AnimationSignature::Idle {
		tail: quantized(tail, 1.0),
		breathe,
		whiskers,
		ears: (quantized(left, 1.0), quantized(right, 1.0)),
		bob,
		knead,
		blink,
	}
}

/// Pattern colors resolved once per frame.
struct Colors {
	fur:          Rgb8,
	fur_overlay:  Rgb8,
	outline:      Rgb8,
	eye_bg:       Rgb8,
	eye_left:     Rgb8,
	eye_right:    Rgb8,
	eye:          Rgb8,
	visible_tint: Option<Tint>,
	pattern_tint: Option<Tint>,
}

#[derive(Clone, Copy)]
struct Tint {
	target:  [f64; 3],
	opacity: f64,
}

impl Tint {
	/// Typing heat (red) and resting stretch (green). Fur and pattern colors
	/// (`pattern_region`) take both; others (eyes) only during the mochi
	/// stretch.
	fn for_state(state: &RenderState, pattern_region: bool) -> Option<Self> {
		let hot =
			Self { target: [220.0, 40.0, 40.0], opacity: (state.heat.max(0.0) * 0.7).min(0.7) };
		if state.mochi_stretch_active && hot.opacity > 0.005 {
			return Some(hot);
		}
		if !pattern_region {
			return None;
		}
		let cool = Self {
			target:  [60.0, 180.0, 90.0],
			opacity: (state.stretching_heat.max(0.0) * 0.42).min(0.42),
		};
		if cool.opacity > 0.005 {
			Some(cool)
		} else if hot.opacity > 0.005 {
			Some(hot)
		} else {
			None
		}
	}

	fn apply(tint: Option<Self>, color: Rgb8) -> Rgb8 {
		let Some(tint) = tint else { return color };
		let mix = |c: u8, target: f64| {
			let c = f64::from(c) / 255.0;
			let mixed = c + (target / 255.0 - c) * tint.opacity;
			(mixed * 255.0).round().clamp(0.0, 255.0) as u8
		};
		let [r, g, b] = color.0;
		Rgb8([mix(r, tint.target[0]), mix(g, tint.target[1]), mix(b, tint.target[2])])
	}
}

/// `#RRGGBB` to a color; anything else is black (Swift's `NSColor(hex:)`).
fn hex_color(raw: &str) -> Rgb8 {
	parse_hex_rgb(raw)
		.or_else(|| parse_hex_rgb(raw.trim()))
		.unwrap_or(Rgb8([0, 0, 0]))
}

impl Colors {
	fn new(pattern: &PatternModel, state: &RenderState) -> Self {
		let visible_tint = Tint::for_state(state, false);
		let pattern_tint = Tint::for_state(state, true);
		let base = hex_color(&pattern.base_color);
		Self {
			fur: Tint::apply(visible_tint, base),
			fur_overlay: Tint::apply(pattern_tint, base),
			outline: hex_color(&pattern.resolved_outline_color()),
			eye_bg: Tint::apply(visible_tint, hex_color(&pattern.resolved_eye_bg_color())),
			eye_left: Tint::apply(visible_tint, hex_color(&pattern.resolved_eye_color_left())),
			eye_right: Tint::apply(visible_tint, hex_color(&pattern.resolved_eye_color_right())),
			eye: Tint::apply(visible_tint, hex_color(&pattern.resolved_eye_color())),
			visible_tint,
			pattern_tint,
		}
	}

	/// The paint for an attribute (`None` = absent, which paints fur).
	fn resolve(&self, color: Option<ColorRef>, heat_overlay: bool) -> Option<Rgb8> {
		let fur = if heat_overlay {
			self.fur_overlay
		} else {
			self.fur
		};
		Some(match color {
			None | Some(ColorRef::Fur) => fur,
			Some(ColorRef::None) => return None,
			Some(ColorRef::Black) => Rgb8([0, 0, 0]),
			Some(ColorRef::White) => Rgb8([255, 255, 255]),
			Some(ColorRef::Outline) => self.outline,
			Some(ColorRef::EyeBg) => self.eye_bg,
			Some(ColorRef::EyeLeft) => self.eye_left,
			Some(ColorRef::EyeRight) => self.eye_right,
			Some(ColorRef::Eye) => self.eye,
			Some(ColorRef::Hex(rgb)) => Tint::apply(
				if heat_overlay {
					self.pattern_tint
				} else {
					self.visible_tint
				},
				rgb,
			),
		})
	}

	fn spot(&self, raw: &str) -> Rgb8 {
		Tint::apply(self.pattern_tint, hex_color(raw))
	}
}

fn paint(color: Rgb8) -> Paint<'static> {
	let [r, g, b] = color.0;
	let mut paint = Paint::default();
	paint.set_color_rgba8(r, g, b, 255);
	paint.anti_alias = true;
	paint
}

fn rect(geometry: &RectGeometry) -> Option<Rect> {
	Rect::from_xywh(
		geometry.x as f32,
		geometry.y as f32,
		geometry.width as f32,
		geometry.height as f32,
	)
}

/// Drawing attributes in effect at a node.
#[derive(Clone, Copy, Default)]
struct Inherited {
	fill:         Option<ColorRef>,
	stroke:       Option<ColorRef>,
	stroke_width: Option<f32>,
	line_cap:     Option<LineCap>,
	line_join:    Option<LineJoin>,
	heat_overlay: bool,
}

impl Inherited {
	fn merge(self, style: &NodeStyle) -> Self {
		Self {
			fill:         style.fill.or(self.fill),
			stroke:       style.stroke.or(self.stroke),
			stroke_width: style.stroke_width.or(self.stroke_width),
			line_cap:     style.line_cap.or(self.line_cap),
			line_join:    style.line_join.or(self.line_join),
			heat_overlay: self.heat_overlay || style.heat_overlay,
		}
	}
}

/// One frame's rasterization.
struct Raster<'a> {
	library:           &'a PoseLibrary,
	mappings:          &'a CellMappings,
	pose:              &'a Pose,
	state:             &'a RenderState,
	skip_user_patches: bool,
	morph:             Option<&'a StretchMorph>,
	colors:            Colors,
	pixmap:            &'a mut Pixmap,
}

impl Raster<'_> {
	fn draw_pose(&mut self, scale: f64) {
		let view_box = self.pose.view_box_rect();
		let mut ctm = Transform::from_scale(scale as f32, scale as f32)
			.pre_translate(-view_box.x as f32, -view_box.y as f32);
		if matches!(self.state.pose, PetPose::JumpStart | PetPose::JumpIng) {
			let (mx, my) = (view_box.mid_x() as f32, view_box.mid_y() as f32);
			ctm = ctm
				.pre_translate(mx, my)
				.pre_scale(1.12, 1.12)
				.pre_translate(-mx, -my);
		}
		let root = &self.pose.root;
		self.draw(root, ctm, None, Inherited::default());
	}

	fn draw(&mut self, node: &SceneNode, ctm: Transform, clip: Option<&Mask>, inherited: Inherited) {
		let state = self.state;
		if node.tag == "defs" || node.tag == "clipPath" {
			return;
		}
		if node.has_class("closed-eye-line") && !state.eyes_closed() {
			return;
		}
		if state.eyes_closed() && (node.is("eye-left") || node.is("eye-right")) {
			return;
		}
		if state.pose == PetPose::StretchDefault {
			let peak = stretch_pose_peak(state);
			if (node.is("eyes-open") && peak > 0.95) || (node.is("eyes-closed") && peak <= 0.95) {
				return;
			}
		}
		let ctm = ctm
			.pre_concat(node.transform)
			.pre_concat(dynamic_transform(node, state, self.morph));
		let own_clip = self.clip_mask(node, ctm, clip);
		let clip = own_clip.as_ref().or(clip);
		let style = inherited.merge(&node.style);
		if node.tag == "path"
			&& let Some(path) = &node.geometry
		{
			self.draw_path(path, ctm, clip, style);
		}
		if node.tag == "rect" {
			self.draw_rect(node, ctm, clip, style);
		}
		self.draw_generated_component(node, ctm, clip, style);
		let draws_mochi_body =
			state.mochi_stretch_active && self.pose.name == "stretch-end" && node.is("cat-content");
		let mut drew_mochi_body = false;
		for child in &node.children {
			if draws_mochi_body && !drew_mochi_body && child.is("head") {
				self.draw_mochi_body_and_pattern(ctm, clip);
				drew_mochi_body = true;
			}
			self.draw(child, ctm, clip, style);
		}
		if draws_mochi_body && !drew_mochi_body {
			self.draw_mochi_body_and_pattern(ctm, clip);
		}
		self.draw_pattern(node, ctm, clip);
	}

	/// The clip `node`'s `clip-path` adds, intersected with the current one.
	fn clip_mask(&self, node: &SceneNode, ctm: Transform, clip: Option<&Mask>) -> Option<Mask> {
		let clip_node = self.pose.clip_paths.get(node.clip_id.as_deref()?)?;
		let mut builder = PathBuilder::new();
		for child in &clip_node.children {
			self.add_clip_shape(child, &mut builder, Transform::identity());
		}
		let mut mask = if let Some(current) = clip {
			current.clone()
		} else {
			let mut mask = Mask::new(self.pixmap.width(), self.pixmap.height())?;
			mask.invert();
			mask
		};
		match builder.finish() {
			Some(path) => mask.intersect_path(&path, FillRule::Winding, true, ctm),
			None => mask.clear(),
		}
		Some(mask)
	}

	fn add_clip_shape(&self, node: &SceneNode, builder: &mut PathBuilder, transform: Transform) {
		// Swift composes `transform.concatenating(node.transform)`.
		let transform = transform.post_concat(node.transform);
		if node.tag == "path" {
			if let Some(path) = node
				.geometry
				.clone()
				.and_then(|path| path.transform(transform))
			{
				builder.push_path(&path);
			}
		} else if node.tag == "rect"
			&& let Some(mut geometry) = node.rect(false)
		{
			if node.is("paper-strip-mask") {
				geometry.height = ScrollReaction::paper_height(self.state.scroll_progress);
			}
			if let Some(path) = rect(&geometry)
				.map(PathBuilder::from_rect)
				.and_then(|path| path.transform(transform))
			{
				builder.push_path(&path);
			}
		}
		for child in &node.children {
			self.add_clip_shape(child, builder, transform);
		}
	}

	fn fill(&mut self, path: &Path, color: Rgb8, ctm: Transform, clip: Option<&Mask>) {
		self
			.pixmap
			.fill_path(path, &paint(color), FillRule::Winding, ctm, clip);
	}

	fn stroke(&mut self, path: &Path, style: Inherited, ctm: Transform, clip: Option<&Mask>) {
		let Some(color) = style
			.stroke
			.and_then(|s| self.colors.resolve(Some(s), style.heat_overlay))
		else {
			return;
		};
		let width = style.stroke_width.unwrap_or(1.0).max(0.0);
		if width <= 0.0 {
			return;
		}
		let stroke = Stroke {
			width,
			line_cap: style.line_cap.unwrap_or(LineCap::Butt),
			line_join: style.line_join.unwrap_or(LineJoin::Miter),
			// Core Graphics' default miter limit.
			miter_limit: 10.0,
			dash: None,
		};
		self
			.pixmap
			.stroke_path(path, &paint(color), &stroke, ctm, clip);
	}

	fn draw_path(&mut self, path: &Path, ctm: Transform, clip: Option<&Mask>, style: Inherited) {
		if let Some(color) = self.colors.resolve(style.fill, style.heat_overlay) {
			self.fill(path, color, ctm, clip);
		}
		self.stroke(path, style, ctm, clip);
	}

	fn draw_rect(
		&mut self,
		node: &SceneNode,
		ctm: Transform,
		clip: Option<&Mask>,
		style: Inherited,
	) {
		let Some(geometry) = node.rect(false) else {
			return;
		};
		if self.state.mochi_stretch_active
			&& self.pose.name == "stretch-end"
			&& self
				.morph
				.is_some_and(|morph| morph.is_body_rect(&geometry))
		{
			return;
		}
		let Some(bounds) = rect(&geometry) else {
			return;
		};
		if let Some(color) = self.colors.resolve(style.fill, style.heat_overlay) {
			self.pixmap.fill_rect(bounds, &paint(color), ctm, clip);
		}
		self.stroke(&PathBuilder::from_rect(bounds), style, ctm, clip);
	}

	fn draw_generated_component(
		&mut self,
		node: &SceneNode,
		ctm: Transform,
		clip: Option<&Mask>,
		style: Inherited,
	) {
		if !node.children.is_empty() {
			return;
		}
		let paths = &self.library.component_paths;
		match node.id.as_deref() {
			Some("tail") => {
				let (Some(frame), Some(path)) = (node.patch_frame(), &paths.tail) else {
					return;
				};
				let ctm = ctm
					.pre_translate(frame.x as f32, frame.y as f32)
					.pre_scale(frame.width as f32, frame.height as f32);
				if let Some(color) = self
					.colors
					.resolve(style.fill.or(Some(ColorRef::Fur)), style.heat_overlay)
				{
					self.fill(path, color, ctm, clip);
				}
			},
			Some(id @ ("ear-left" | "ear-right")) => {
				let Some(position) = node.attr("data-ear-position") else {
					return;
				};
				let nums = numbers(position);
				let [x, y, ..] = nums[..] else { return };
				let path = if id == "ear-left" {
					&paths.ear_left
				} else {
					&paths.ear_right
				};
				let Some(path) = path else { return };
				if let Some(color) = self.colors.resolve(Some(ColorRef::Fur), style.heat_overlay) {
					self.fill(path, color, ctm.pre_translate(x, y), clip);
				}
			},
			_ => {},
		}
	}

	fn draw_pattern(&mut self, node: &SceneNode, ctm: Transform, clip: Option<&Mask>) {
		let Some(element) = node.id.as_deref() else {
			return;
		};
		let Some(part) = PatternPart::for_element(element) else {
			return;
		};
		if self.skip_user_patches {
			return;
		}
		let stretch_end = self.pose.name == "stretch-end";
		if self.state.mochi_stretch_active && stretch_end && element == "body" {
			return;
		}
		let spots = self.state.pattern.spots(part);
		if spots.is_empty() {
			return;
		}
		let frame = node.patch_frame();
		let mirror_x_cells = node.number("data-patch-mirror-x") as i32;
		let is_stretch_body = stretch_end && element == "body";
		let mapping = if is_stretch_body {
			self.mappings.mapping("stretch-chain", "body")
		} else {
			self.mappings.mapping(&self.pose.name, element)
		};
		let stamp_missing = matches!(self.pose.name.as_str(), "jump-ing" | "jump-start")
			&& matches!(element, "leg-fl" | "leg-fr");
		let target = SpotTarget { mapping, is_stretch_body, stamp_missing, frame };
		let pattern = &self.state.pattern;
		let mut builder = PathBuilder::new();
		let mut color = None;
		for spot in pattern.spots(part) {
			let spot_color = self.colors.spot(&spot.color);
			// Consecutive spots of one color fill as one path; paint order
			// across colors is kept.
			if color.is_some_and(|c| c != spot_color) {
				self.flush_spots(&mut builder, color, ctm, clip);
			}
			color = Some(spot_color);
			let cell_x = if mirror_x_cells > 0 {
				mirror_x_cells - 1 - spot.x
			} else {
				spot.x
			};
			self.add_spot(&target, cell_x, spot.y, &mut builder);
		}
		self.flush_spots(&mut builder, color, ctm, clip);
	}

	fn flush_spots(
		&mut self,
		builder: &mut PathBuilder,
		color: Option<Rgb8>,
		ctm: Transform,
		clip: Option<&Mask>,
	) {
		let path = std::mem::take(builder).finish();
		if let (Some(path), Some(color)) = (path, color) {
			self.fill(&path, color, ctm, clip);
		}
	}

	fn add_spot(
		&self,
		target: &SpotTarget<'_>,
		cell_x: i32,
		cell_y: i32,
		builder: &mut PathBuilder,
	) {
		let push = |builder: &mut PathBuilder, geometry: RectGeometry| {
			if let Some(r) = rect(&geometry) {
				builder.push_rect(r);
			}
		};
		if target.is_stretch_body {
			match target
				.mapping
				.and_then(|m| m.points(cell_x, cell_y))
				.filter(|b| !b.is_empty())
			{
				Some(blocks) => {
					for (x, y) in blocks {
						self.add_stretch_block(*x as i32, *y as i32, builder);
					}
				},
				None => self.add_stretch_block(cell_x, cell_y, builder),
			}
			return;
		}
		let stamp = |builder: &mut PathBuilder| {
			if let Some(frame) = target.frame {
				push(builder, RectGeometry {
					x:      frame.x + f64::from(cell_x) * frame.width,
					y:      frame.y + f64::from(cell_y) * frame.height,
					width:  frame.width,
					height: frame.height,
				});
			}
		};
		let Some(mapping) = target.mapping else {
			stamp(builder);
			return;
		};
		match mapping
			.points(cell_x, cell_y)
			.filter(|points| !points.is_empty())
		{
			Some(points) => {
				for (x, y) in points {
					push(builder, RectGeometry { x: *x, y: *y, width: 1.0, height: 1.0 });
				}
			},
			None if target.stamp_missing => stamp(builder),
			None => {},
		}
	}

	fn add_stretch_block(&self, block_x: i32, block_y: i32, builder: &mut PathBuilder) {
		let Some(morph) = self.morph else { return };
		let Some(block) = morph.block(block_x, block_y) else {
			return;
		};
		if let Some(r) = rect(&block.morphed(self.state)) {
			builder.push_rect(r);
		}
	}

	fn draw_mochi_body_and_pattern(&mut self, ctm: Transform, clip: Option<&Mask>) {
		let Some(morph) = self.morph else { return };
		let Some(body) = self.colors.resolve(Some(ColorRef::Fur), false) else {
			return;
		};
		let mut builder = PathBuilder::new();
		for stretch_rect in &morph.paint_order {
			if let Some(r) = rect(&stretch_rect.morphed(self.state)) {
				builder.push_rect(r);
			}
		}
		self.flush_spots(&mut builder, Some(body), ctm, clip);
		if self.skip_user_patches {
			return;
		}
		let target = SpotTarget {
			mapping:         self.mappings.mapping("stretch-chain", "body"),
			is_stretch_body: true,
			stamp_missing:   false,
			frame:           None,
		};
		let mut color = None;
		for spot in &self.state.pattern.body {
			let spot_color = self.colors.spot(&spot.color);
			if color.is_some_and(|c| c != spot_color) {
				self.flush_spots(&mut builder, color, ctm, clip);
			}
			color = Some(spot_color);
			self.add_spot(&target, spot.x, spot.y, &mut builder);
		}
		self.flush_spots(&mut builder, color, ctm, clip);
	}
}

/// Where a part's spots land.
struct SpotTarget<'a> {
	mapping:         Option<&'a CellPixelMapping>,
	is_stretch_body: bool,
	stamp_missing:   bool,
	frame:           Option<RectGeometry>,
}

#[cfg(test)]
mod tests {
	use std::collections::HashMap;

	use stencil_color::Rgba;
	use stencil_platform::Point;

	use super::*;
	use crate::{
		pattern::{PresetStore, Spot},
		render::{
			rhythm::KNEAD_PERIOD,
			scene::{PoseComponents, SceneNode},
		},
	};

	fn cat() -> Compositor {
		Compositor::new(PetSkin::Cat)
	}

	fn flower() -> Compositor {
		Compositor::new(PetSkin::FlowerClaude)
	}

	fn at(time: f64) -> RenderState {
		RenderState { time, ..RenderState::default() }
	}

	fn count(frame: &Frame, predicate: impl Fn([u8; 4]) -> bool) -> usize {
		frame
			.pixels()
			.as_chunks::<4>()
			.0
			.iter()
			.filter(|p| predicate(**p))
			.count()
	}

	fn count_rgb(frame: &Frame, rgb: [u8; 3]) -> usize {
		count(frame, |p| p[..3] == rgb && p[3] > 0)
	}

	fn inline_compositor(root: SceneNode) -> Compositor {
		let library = PoseLibrary::new(PoseComponents::default(), vec![Pose::new(
			"cat-idle-follow-v2".into(),
			"inline.svg".into(),
			"0 0 8 8".into(),
			root,
		)])
		.unwrap();
		Compositor::with_library(Arc::new(library), Arc::new(CellMappings::default()))
	}

	fn node(tag: &str, attrs: &[(&str, &str)], children: Vec<SceneNode>) -> SceneNode {
		let attrs: HashMap<String, String> = attrs
			.iter()
			.map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
			.collect();
		SceneNode::new(tag.to_owned(), attrs, children)
	}

	#[test]
	fn frame_cache_reuses_stable_images() {
		let mut compositor = cat();
		let mut state = at(0.2);
		let first = compositor.render(&state, 8.0);
		let second = compositor.render(&state, 8.0);
		assert!(Arc::ptr_eq(&first, &second));
		assert_eq!(compositor.cache_stats().frame_hits, 1);
		state.pattern.eye_color = "#333333".into();
		assert!(!Arc::ptr_eq(&first, &compositor.render(&state, 8.0)), "a new look redraws");
		assert_eq!(compositor.cache_stats().frame_misses, 2);
	}

	#[test]
	fn frame_cache_tracks_flower_face_movement() {
		let mut compositor = flower();
		let mut state = at(0.2);
		let still = compositor.render(&state, 8.0);
		state.tracking.face = Point { x: 2.0, y: 0.0 };
		let moved = compositor.render(&state, 8.0);
		assert_eq!(compositor.cache_stats().frame_misses, 2);
		assert_ne!(still.pixels(), moved.pixels(), "the face moved");
	}

	#[test]
	fn frame_cache_coalesces_subpixel_cursor_tracking() {
		let mut compositor = flower();
		let mut state = at(0.2);
		compositor.render(&state, 8.0);
		state.tracking.face = Point { x: 0.1, y: 0.0 };
		state.tracking.body = Point { x: 0.05, y: 0.1 };
		compositor.render(&state, 8.0);
		assert_eq!(compositor.cache_stats().frame_hits, 1);
	}

	#[test]
	fn scroll_unroll_reuses_cached_frames_without_freezing_the_animation() {
		let mut compositor = cat();
		let mut state = RenderState {
			pose: PetPose::Scroll,
			time: 0.1,
			scroll_progress: ScrollReaction::progress(Some(0.0), 0.05),
			..RenderState::default()
		};
		let early = compositor.render(&state, 8.0);
		state.time = 7.3;
		assert!(Arc::ptr_eq(&early, &compositor.render(&state, 8.0)));
		state.scroll_progress = ScrollReaction::progress(Some(0.0), 0.2);
		let late = compositor.render(&state, 8.0);
		assert_ne!(early.pixels(), late.pixels(), "the paper must keep unrolling");
	}

	#[test]
	fn stretch_default_frame_cache_ignores_cursor_tracking() {
		let mut compositor = flower();
		let mut state = RenderState {
			pose: PetPose::StretchDefault,
			time: 0.5,
			stretch_pose_progress: 0.6,
			..RenderState::default()
		};
		compositor.render(&state, 8.0);
		state.tracking.face = Point { x: 2.0, y: 1.0 };
		state.tracking.eyes = Point { x: 1.0, y: 0.5 };
		state.tracking.pupils = Point { x: 1.5, y: 1.0 };
		compositor.render(&state, 8.0);
		assert_eq!(compositor.cache_stats().frame_hits, 1);
	}

	#[test]
	fn idle_frame_key_is_plain_data_and_repeats_hit_the_cache() {
		// The key is fixed-size data (plus the shared pattern `Arc`), so
		// building it for a cache hit allocates nothing.
		const { assert!(!std::mem::needs_drop::<VisualSignature>()) };
		let mut compositor = cat();
		let mut state = at(0.25);
		state.tracking.eyes = Point { x: 1.0, y: 0.5 };
		state.knead_phase = 0.3;
		let first = compositor.render(&state, 8.0);
		let second = compositor.render(&state, 8.0);
		assert!(Arc::ptr_eq(&first, &second));
		assert_eq!(compositor.cache_stats().frame_hits, 1);
		assert_eq!(compositor.frame_key(&state, 8.0), compositor.frame_key(&state, 8.0));
		state.tracking.eyes = Point { x: -1.0, y: 0.5 };
		assert_ne!(compositor.frame_key(&state, 8.0), compositor.frame_key(&at(0.25), 8.0));
	}

	#[test]
	fn idle_animation_frame_cache_quantizes_120hz_ticks() {
		let mut compositor = cat();
		for index in 0..120 {
			compositor.render(&at(f64::from(index) / 120.0), 8.0);
		}
		assert!(compositor.cache_stats().frame_hits > 80, "{:?}", compositor.cache_stats());
	}

	#[test]
	fn idle_compositor_renders_pixels() {
		let mut state = RenderState::default();
		state.pattern.head = vec![Spot { x: 1, y: 1, color: "#FF0000".into() }];
		let frame = cat().render(&state, 1.0);
		assert_eq!((frame.width(), frame.height()), (50, 50));
		assert!(count(&frame, |p| p[3] > 0) > 80);
	}

	#[test]
	fn flower_rig_renders_every_pose() {
		let mut compositor = flower();
		for pose in PetPose::ALL {
			let state = RenderState { pose, ..RenderState::default() };
			let view_box = compositor.view_box(pose);
			let frame = compositor.render(&state, 6.0);
			assert_eq!(frame.width(), (view_box.width * 6.0).ceil() as u32, "{pose:?}");
			assert!(count(&frame, |p| p[3] > 0) > 500, "{pose:?} drew too few pixels");
		}
	}

	#[test]
	fn flower_skin_ignores_user_cat_pattern() {
		let state = RenderState {
			pattern: PatternModel {
				base_color: "#b35a2a".into(),
				eye_color: "#ff8800".into(),
				outline_color: "#552200".into(),
				head: vec![Spot { x: 5, y: 6, color: "#000000".into() }],
				body: vec![Spot { x: 4, y: 22, color: "#000000".into() }],
				..PatternModel::default()
			},
			..RenderState::default()
		};
		let frame = flower().render(&state, 6.0);
		let near = |p: [u8; 4], rgb: [i32; 3]| {
			p[3] > 200 && (0..3).all(|i| (i32::from(p[i]) - rgb[i]).abs() < 18)
		};
		assert!(count(&frame, |p| near(p, [0x9b, 0x7c, 0xb8])) > 200, "purple shirt");
		assert!(count(&frame, |p| near(p, [0xc8, 0x55, 0x2f])) > 200, "terracotta petals and tail");
	}

	#[test]
	fn render_scale_supersamples_and_caps() {
		let view_box = cat().view_box(PetPose::Idle);
		assert!((render_scale(5.0, 2.0, view_box) - 10.0).abs() < 1e-3);
		assert!(render_scale(20.0, 2.0, view_box) * 50.0 <= 768.1);
		assert_eq!(render_scale(0.1, 1.0, view_box), 1.0);
	}

	#[test]
	fn render_supersamples_bitmap_to_requested_scale() {
		let mut compositor = cat();
		let base = compositor.render(&RenderState::default(), 1.0);
		let hi = compositor.render(&RenderState::default(), 4.0);
		assert_eq!((hi.width(), hi.height()), (base.width() * 4, base.height() * 4));
	}

	#[test]
	fn renders_stroke_only_svg_paths() {
		let root = node("svg", &[("fill", "none")], vec![node(
			"path",
			&[("d", "M1 4H7"), ("fill", "none"), ("stroke", "#FF0000"), ("stroke-width", "1")],
			vec![],
		)]);
		let frame = inline_compositor(root).render(&RenderState::default(), 1.0);
		assert!(count(&frame, |p| p[3] > 0 && p[0] > p[1] && p[0] > p[2]) > 0);
	}

	#[test]
	fn uses_pattern_outline_color() {
		let root = node("svg", &[], vec![node(
			"rect",
			&[("x", "2"), ("y", "2"), ("width", "4"), ("height", "4"), ("fill", "var(--cat-color)")],
			vec![],
		)]);
		let mut state = RenderState::default();
		state.pattern.outline_color = "#00FF00".into();
		let mut compositor = inline_compositor(root);
		let frame = compositor.render(&state, 3.4);
		let outline = frame.outline();
		assert_eq!(outline, Outline {
			radius:      3,
			frame_width: 28,
			color:       Rgb8([0, 255, 0]),
		});
		assert_eq!(count_rgb(&frame, [0, 255, 0]), 0, "the frame is the fill only");
		// Drawn at half the frame's pixels the outline thins with it.
		assert_eq!(outline.filter(14.0), gfx::Filter::Outline {
			radius: 1.5,
			color:  Rgba::new(0.0, 1.0, 0.0, 1.0),
		});
		state.pattern.outline_color = "nope".into();
		assert_eq!(compositor.render(&state, 1.0).outline().color, Rgb8([255, 255, 255]));
	}

	#[test]
	fn renders_pattern_spot_and_odd_eye_colors() {
		let mut state = RenderState::default();
		state.pattern.odd_eye = true;
		state.pattern.eye_color_left = "#00FF00".into();
		state.pattern.eye_color_right = "#0000FF".into();
		state.pattern.head = vec![Spot { x: 1, y: 1, color: "#FF0000".into() }];
		let frame = cat().render(&state, 1.0);
		assert!(count_rgb(&frame, [255, 0, 0]) > 0);
		assert!(count_rgb(&frame, [0, 255, 0]) > 0);
		assert!(count_rgb(&frame, [0, 0, 255]) > 0);
	}

	#[test]
	fn built_in_preset_renders_from_mapped_cells() {
		let store = PresetStore::new();
		let state = RenderState {
			pattern: store.get("mackerel-tabby").unwrap().pattern.clone(),
			..RenderState::default()
		};
		assert!(count_rgb(&cat().render(&state, 1.0), [136, 105, 67]) > 0);
	}

	/// Rows are top-down here (Swift's `CGImage` bytes were bottom-up), so the
	/// Swift row bounds are mirrored: `row' = 49 - row`.
	#[test]
	fn hunting_pupil_tracking_stays_in_crouched_eyes() {
		let mut state = RenderState { hunting: true, hunting_enter: 1.0, ..RenderState::default() };
		state.pattern.base_color = "#C8A66E".into();
		state.pattern.eye_bg_color = "#FF0000".into();
		state.pattern.eye_color = "#000000".into();
		state.tracking.pupils = Point { x: 1.625, y: 1.625 };
		let frame = cat().render(&state, 1.0);
		let width = frame.width() as usize;
		let (mut min_x, mut max_x, mut min_y, mut max_y) = (usize::MAX, 0, usize::MAX, 0);
		for (i, p) in frame.pixels().as_chunks::<4>().0.iter().enumerate() {
			if *p == [0, 0, 0, 255] {
				let (x, y) = (i % width, i / width);
				(min_x, max_x, min_y, max_y) = (min_x.min(x), max_x.max(x), min_y.min(y), max_y.max(y));
			}
		}
		assert!(min_x >= 15 && max_x <= 30, "{min_x}..{max_x}");
		assert!(min_y >= 49 - 21 && max_y <= 49 - 13, "{min_y}..{max_y}");
	}

	#[test]
	fn kneading_lifts_alternating_front_paws() {
		let mut compositor = cat();
		let mut render = |time: f64, knead_phase: f64| {
			let mut state = RenderState { time, knead_phase, ..RenderState::default() };
			state.pattern.base_color = "#C8A66E".into();
			compositor.render(&state, 4.0)
		};
		let alpha = |frame: &Frame, x: usize, y: usize| {
			frame.pixels()[(y * frame.width() as usize + x) * 4 + 3]
		};
		// The paws' ground edge: the lowest row with alpha in the band.
		let mut ground = |time: f64, knead: f64, band: std::ops::RangeInclusive<usize>| {
			let frame = render(time, knead);
			(0..frame.height() as usize)
				.rev()
				.find(|&y| band.clone().any(|x| alpha(&frame, x, y) > 0))
				.unwrap() as i64
		};
		let left = 66..=86;
		let right = 94..=114;
		let lift_left = KNEAD_PERIOD * 0.25;
		let lift_right = KNEAD_PERIOD * 0.75;
		assert!(ground(lift_left, 0.0, left.clone()) - ground(lift_left, 1.0, left.clone()) >= 4);
		assert!(ground(lift_left, 1.0, right.clone()) - ground(lift_left, 0.0, right.clone()) >= 1);
		assert!(ground(lift_right, 1.0, left.clone()) - ground(lift_right, 0.0, left) >= 1);
		assert!(ground(lift_right, 0.0, right.clone()) - ground(lift_right, 1.0, right) >= 4);
		// The arch: the head's dome dips while kneading.
		let mut dome = |knead: f64| {
			let frame = render(lift_left, knead);
			(0..frame.height() as usize)
				.find(|&y| (82..=98).any(|x| alpha(&frame, x, y) > 0))
				.unwrap() as i64
		};
		assert!(dome(1.0) - dome(0.0) >= 3);
	}

	#[test]
	fn sleep_curl_pose_renders_curled_nap() {
		let mut compositor = cat();
		let nap = RenderState {
			pose: PetPose::SleepCurl,
			sleeping: true,
			time: 0.3,
			pattern: PresetStore::new().default_pattern(),
			..RenderState::default()
		};
		let nap_frame = compositor.render(&nap, 8.0);
		let idle = RenderState { pose: PetPose::Idle, sleeping: false, ..nap.clone() };
		let idle_frame = compositor.render(&idle, 8.0);
		assert_eq!(nap_frame.width(), idle_frame.width());
		assert_ne!(nap_frame.pixels(), idle_frame.pixels());
		assert_eq!(flower().render(&nap, 8.0).width(), nap_frame.width());
	}
}
