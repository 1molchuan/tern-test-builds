//! The compositor: records a pose for a [`RenderState`] as a vector display
//! list the renderer rasterizes on the GPU, and keeps the recording while the
//! frame's look holds.
//!
//! This is the Swift `PixelCompositor`'s monolithic path as GPU geometry:
//! anti-aliased fills, strokes and clips rasterized at the final device
//! scale, fill then stroke, CSS-variable colors from the pattern, clip paths,
//! procedural ear/tail components, pattern spots stamped through the cell
//! mappings, heat tint and every dynamic transform. A [`Frame`] is a retained
//! [`gfx::Fragment`]: the renderer draws it into a canvas once per recorded
//! version and composites that canvas every frame, under the sticker outline
//! ([`Frame::draw`]).

use std::{
	collections::{HashMap, VecDeque},
	f64::consts::PI,
	sync::Arc,
};

use stencil_color::Rgb8;
use stencil_math::{Affine2, DVec2, DVec3, Mat4, Size};
use stencil_ui::gfx::{self, FillRule, LineCap, LineJoin, PathBuilder, StrokeStyle};
use tiny_skia::Transform;

use crate::{
	assets,
	motion::StretchChain,
	pattern::{PatternModel, PatternPart, model::parse_hex_rgb},
	render::{
		PetSkin,
		cells::{CellMappings, CellPixelMapping},
		dynamic::{dynamic_transform, hunting_amount, stretch_pose_peak},
		path::numbers,
		rhythm::{
			BREATHE_STEPS, KNEAD_PERIOD, KNEAD_STEPS, TAIL_STEPS, blinking, breathe_phase, ear_angles,
			idle_tail_angle, phase,
		},
		scene::{ColorRef, NodeStyle, Pose, PoseLibrary, RectGeometry, SceneNode, ViewBox},
		stretch::StretchMorph,
	},
	state::{PetPose, RenderState},
};

/// Cursor-tracking buckets per pose unit in the frame keys.
const TRACKING_BUCKETS_PER_UNIT: f64 = 4.0;
/// Purr face-offset buckets per pose unit in the frame keys: under a device
/// pixel at the default pet size.
const PURR_FACE_BUCKETS_PER_UNIT: f64 = 16.0;

/// A recorded pose: the fill only, in logical px, which the renderer
/// rasterizes into a retained canvas ([`Self::draw`] adds the outline).
#[derive(Debug)]
pub struct Frame {
	fragment: Arc<gfx::Fragment>,
	view_box: ViewBox,
	outline:  Rgb8,
}

impl Frame {
	/// The recorded size, logical px.
	pub fn size(&self) -> Size {
		self.fragment.size
	}

	/// The pose rectangle the frame covers, in pose units.
	pub const fn view_box(&self) -> ViewBox {
		self.view_box
	}

	/// The pattern's resolved outline color.
	pub const fn outline_color(&self) -> Rgb8 {
		self.outline
	}

	/// Draws the frame onto `rect` over its sticker outline (the silhouette
	/// dilated by one pose unit), in a layer `transform` maps into the
	/// parent. The renderer reuses the frame's canvas and draws it again only
	/// for a new recording.
	pub fn draw(&self, scene: &mut gfx::Scene, rect: gfx::Rect, transform: Mat4) {
		let mut layer = gfx::Layer::new(rect);
		layer.transform = transform;
		layer.filters = vec![super::outline::outline(
			rect.w / self.view_box.width.max(f64::EPSILON) as f32,
			self.outline.into(),
		)];
		scene.push_layer(layer);
		scene.fragment(rect, &self.fragment);
		scene.pop_layer();
	}
}

/// One version of one recording: equal versions of a fragment promise
/// identical content.
impl PartialEq for Frame {
	fn eq(&self, other: &Self) -> bool {
		self.fragment.id == other.fragment.id && self.fragment.version == other.fragment.version
	}
}

/// Counters of [`Compositor::frame`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
	/// Frames that reused the last recording.
	pub reused:   u64,
	/// Frames recorded anew.
	pub recorded: u64,
}

/// Everything that distinguishes one frame's look from another's: equal keys
/// draw identical frames (the pose draws the snapped values,
/// [`crate::render::rhythm::snap`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameKey {
	pose:              PetPose,
	pattern_signature: Arc<str>,
	visual_signature:  VisualSignature,
}

/// Records poses of one skin into one retained canvas.
pub struct Compositor {
	skin:              PetSkin,
	library:           Arc<PoseLibrary>,
	mappings:          Arc<CellMappings>,
	skip_user_patches: bool,
	pattern_signature: Option<(PatternModel, Arc<str>)>,
	paths:             GeometryCache,
	stretch_morph:     Option<StretchMorph>,
	/// The canvas [`Self::frame`] records into.
	canvas:            gfx::FragmentId,
	/// The last frame and the key and size it was recorded for.
	last:              Option<(FrameKey, Size, Arc<Frame>)>,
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
			pattern_signature: None,
			paths: GeometryCache::default(),
			canvas: gfx::FragmentId::next(),
			last: None,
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
			self.last = None;
		}
	}

	/// [`Self::frame`]'s counters.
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

	/// The key of `state`'s look: equal keys draw identical frames, so a
	/// host can skip work while the key is stable.
	pub fn frame_key(&mut self, state: &RenderState) -> FrameKey {
		FrameKey {
			pose:              state.pose,
			pattern_signature: self.cached_pattern_signature(&state.pattern),
			visual_signature:  visual_signature(state),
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
		self.paths.spots.clear();
		signature
	}

	/// `state` drawn `size` logical px: the last frame while its key and size
	/// hold, else a new version of the compositor's canvas.
	pub fn frame(&mut self, state: &RenderState, size: Size) -> Arc<Frame> {
		let key = self.frame_key(state);
		if let Some((last_key, last_size, frame)) = &self.last
			&& *last_key == key
			&& *last_size == size
		{
			self.stats.reused += 1;
			return Arc::clone(frame);
		}
		self.stats.recorded += 1;
		let version = self
			.last
			.as_ref()
			.map_or(1, |(_, _, frame)| frame.fragment.version + 1);
		let mut paths = std::mem::take(&mut self.paths);
		let frame = Arc::new(self.record_with_paths(state, size, self.canvas, version, &mut paths));
		self.paths = paths;
		self.last = Some((key, size, Arc::clone(&frame)));
		frame
	}

	/// The first sample that would draw a different quiet idle pose, in
	/// document ms. Breathing, tail sway, ear flicks and whiskers are all
	/// stepped; don't wake a window to rediscover an identical frame. Use
	/// the recording's own key rather than a second model of those rhythms.
	pub(crate) fn next_idle_change(&self, state: &RenderState, fps: f64) -> f64 {
		let blink = super::rhythm::next_blink(state.time) * 1000.0;
		let mut at = stencil_ui::anim::grid_after(state.time * 1000.0, fps);
		if let Some((key, _, _)) = &self.last {
			while at < blink
				&& idle_animation_signature(state, at / 1000.0) == key.visual_signature.animation
			{
				at = stencil_ui::anim::grid_after(at, fps);
			}
		}
		at.min(blink)
	}

	/// `state` drawn `size` logical px, recorded as `version` of `canvas`.
	pub(crate) fn record(
		&self,
		state: &RenderState,
		size: Size,
		canvas: gfx::FragmentId,
		version: u64,
	) -> Frame {
		self.record_with_paths(state, size, canvas, version, &mut GeometryCache::default())
	}

	fn record_with_paths(
		&self,
		state: &RenderState,
		size: Size,
		canvas: gfx::FragmentId,
		version: u64,
		paths: &mut GeometryCache,
	) -> Frame {
		let _span = tracing::trace_span!("clawdi_record", pose = state.pose.name()).entered();
		let pose = self.library.pose(state.pose.name());
		let mut scene = gfx::Scene::new();
		Recorder {
			library: &self.library,
			mappings: &self.mappings,
			pose,
			state,
			skip_user_patches: self.skip_user_patches,
			morph: self.stretch_morph.as_ref(),
			colors: Colors::new(&state.pattern, state),
			paths,
			scene: &mut scene,
		}
		.draw_pose(size);
		let outline =
			parse_hex_rgb(&state.pattern.resolved_outline_color()).unwrap_or(Rgb8([255, 255, 255]));
		Frame {
			fragment: Arc::new(gfx::Fragment { id: canvas, version, size, scene }),
			view_box: pose.view_box_rect(),
			outline,
		}
	}
}

fn quantized(value: f64, scale: f64) -> i64 {
	(value * scale).round() as i64
}

/// A point quantized at some resolution.
type QPoint = (i64, i64);

fn point_signature(point: DVec2, scale: f64) -> QPoint {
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
/// allocation-free so a reused frame costs no heap work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

fn visual_signature(state: &RenderState) -> VisualSignature {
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
		purr_face: point_signature(state.purr_face_offset, PURR_FACE_BUCKETS_PER_UNIT),
		animation: animation_signature(state),
	}
}

/// The animation inputs of a pose, quantized so steady motion maps onto a
/// bounded set of frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
		PetPose::Idle | PetPose::SleepCurl => idle_animation_signature(state, state.time),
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

fn idle_animation_signature(state: &RenderState, time: f64) -> AnimationSignature {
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
		quantized(breathe_phase(time), BREATHE_STEPS)
	} else {
		-1
	};
	let whiskers = if state.purring {
		u8::from((time / 0.42 * 2.0 * PI).sin() > 0.0)
	} else {
		u8::from(phase(time, 8.0) > 0.90)
	};
	let angles = ear_angles(time, state.flourish, state.flourish_phase);
	let blink = if state.eyes_closed() {
		2
	} else {
		u8::from(blinking(time))
	};
	let bob = u8::from(state.purring && phase(time, 1.1) >= 0.5);
	let knead = (state.knead_phase > 0.0).then(|| {
		(quantized(state.knead_phase, KNEAD_STEPS), quantized(phase(time, KNEAD_PERIOD), KNEAD_STEPS))
	});
	AnimationSignature::Idle {
		tail: quantized(tail, TAIL_STEPS),
		breathe,
		whiskers,
		ears: (quantized(angles.x, 1.0), quantized(angles.y, 1.0)),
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

#[derive(Clone, Copy, PartialEq)]
struct Tint {
	target:  DVec3,
	opacity: f64,
}

impl Tint {
	/// Typing heat (red) and resting stretch (green). Fur and pattern colors
	/// (`pattern_region`) take both; others (eyes) only during the mochi
	/// stretch.
	fn for_state(state: &RenderState, pattern_region: bool) -> Option<Self> {
		let hot = Self {
			target:  DVec3::new(220.0, 40.0, 40.0),
			opacity: (state.heat.max(0.0) * 0.7).min(0.7),
		};
		if state.mochi_stretch_active && hot.opacity > 0.005 {
			return Some(hot);
		}
		if !pattern_region {
			return None;
		}
		let cool = Self {
			target:  DVec3::new(60.0, 180.0, 90.0),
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
		Rgb8([mix(r, tint.target.x), mix(g, tint.target.y), mix(b, tint.target.z)])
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

fn solid(color: Rgb8) -> gfx::Paint {
	gfx::Paint::Solid(color.into())
}

/// `t` as the renderer's affine: tiny-skia maps `x' = sx·x + kx·y + tx` and
/// `y' = ky·x + sy·y + ty`.
fn affine(t: Transform) -> Affine2 {
	Affine2::from_cols_array(&[t.sx, t.ky, t.kx, t.sy, t.tx, t.ty])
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

/// Pose-local paths for the active coat. Keys name nodes of the immutable
/// pose library, which outlives the cache. Different poses keep their paths
/// independently; changing the coat clears only the spots.
#[derive(Default)]
struct GeometryCache {
	spots:       HashMap<usize, SpotPaths>,
	paper:       HashMap<usize, VecDeque<(u64, Option<gfx::Path>)>>,
	#[cfg(test)]
	spot_builds: usize,
}

#[derive(Default)]
struct SpotPaths {
	tint:    Option<Tint>,
	/// Untinted color changes, indexed by spot.
	palette: Vec<(usize, Rgb8)>,
	runs:    Vec<SpotRun>,
}

struct SpotRun {
	first: usize,
	color: Rgb8,
	path:  Option<gfx::Path>,
}

impl SpotPaths {
	/// Heat changes the paint, usually not the geometry. If tint merges or
	/// splits consecutive colors, the contours must instead be regrouped.
	fn update_tint(&mut self, tint: Option<Tint>) -> bool {
		if self.tint == tint {
			return true;
		}
		let mut groups = self.runs.iter().map(|run| run.first);
		let mut before = None;
		for &(first, raw) in &self.palette {
			let color = Tint::apply(tint, raw);
			if before != Some(color) && groups.next() != Some(first) {
				return false;
			}
			before = Some(color);
		}
		if groups.next().is_some() {
			return false;
		}
		let mut changes = self.palette.iter();
		for run in &mut self.runs {
			let raw = changes.find(|(first, _)| *first == run.first).unwrap().1;
			run.color = Tint::apply(tint, raw);
		}
		self.tint = tint;
		true
	}
}

impl GeometryCache {
	fn clip(&mut self, clip: &crate::render::scene::Clip, progress: f64) -> Option<gfx::Path> {
		const HEIGHTS: usize = 32;
		let Some(height) = clip.paper_height_key(progress) else {
			// Fixed clips are already retained by the immutable pose.
			return clip.path(progress);
		};
		let known = self
			.paper
			.entry(std::ptr::from_ref(clip).addr())
			.or_default();
		if let Some((_, path)) = known.iter().find(|(key, _)| *key == height) {
			return path.clone();
		}
		let path = clip.path(progress);
		if known.len() == HEIGHTS {
			known.pop_front();
		}
		known.push_back((height, path.clone()));
		path
	}
}

/// One frame's recording.
struct Recorder<'a> {
	library:           &'a PoseLibrary,
	mappings:          &'a CellMappings,
	pose:              &'a Pose,
	state:             &'a RenderState,
	skip_user_patches: bool,
	morph:             Option<&'a StretchMorph>,
	colors:            Colors,
	paths:             &'a mut GeometryCache,
	scene:             &'a mut gfx::Scene,
}

impl Recorder<'_> {
	/// Draws the pose's view box onto `[0, 0, size]`.
	fn draw_pose(&mut self, size: Size) {
		let view_box = self.pose.view_box_rect();
		let sx = size.w / view_box.width.max(f64::EPSILON) as f32;
		let sy = size.h / view_box.height.max(f64::EPSILON) as f32;
		let mut ctm =
			Transform::from_scale(sx, sy).pre_translate(-view_box.x as f32, -view_box.y as f32);
		if matches!(self.state.pose, PetPose::JumpStart | PetPose::JumpIng) {
			let (mx, my) = (view_box.mid_x() as f32, view_box.mid_y() as f32);
			ctm = ctm
				.pre_translate(mx, my)
				.pre_scale(1.12, 1.12)
				.pre_translate(-mx, -my);
		}
		let root = &self.pose.root;
		self.draw(root, ctm, Inherited::default());
	}

	fn draw(&mut self, node: &SceneNode, ctm: Transform, inherited: Inherited) {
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
		// A `clip-path` clips the node and everything under it; one with no
		// area shows nothing.
		let clipped = match node
			.clip_id
			.as_deref()
			.and_then(|id| self.pose.clips.get(id))
		{
			Some(clip) => {
				let Some(path) = self.paths.clip(clip, state.scroll_progress) else {
					return;
				};
				self
					.scene
					.push_path_clip(&path, FillRule::NonZero, affine(ctm));
				true
			},
			None => false,
		};
		let style = inherited.merge(&node.style);
		if let Some(path) = &node.geometry
			&& !self.is_morphed_body_rect(node)
		{
			self.draw_path(path, ctm, style);
		}
		self.draw_generated_component(node, ctm, style);
		let draws_mochi_body =
			state.mochi_stretch_active && self.pose.name == "stretch-end" && node.is("cat-content");
		let mut drew_mochi_body = false;
		for child in &node.children {
			if draws_mochi_body && !drew_mochi_body && child.is("head") {
				self.draw_mochi_body_and_pattern(ctm);
				drew_mochi_body = true;
			}
			self.draw(child, ctm, style);
		}
		if draws_mochi_body && !drew_mochi_body {
			self.draw_mochi_body_and_pattern(ctm);
		}
		self.draw_pattern(node, ctm);
		if clipped {
			self.scene.pop_clip();
		}
	}

	/// A `stretch-end` body rect the mochi stretch replaces with its morphed
	/// body ([`Self::draw_mochi_body_and_pattern`]).
	fn is_morphed_body_rect(&self, node: &SceneNode) -> bool {
		node.tag == "rect"
			&& self.state.mochi_stretch_active
			&& self.pose.name == "stretch-end"
			&& self
				.morph
				.zip(node.rect(false))
				.is_some_and(|(morph, geometry)| morph.is_body_rect(&geometry))
	}

	fn fill(&mut self, path: &gfx::Path, color: Rgb8, ctm: Transform) {
		self
			.scene
			.fill_path(path, FillRule::NonZero, affine(ctm), &solid(color));
	}

	fn stroke(&mut self, path: &gfx::Path, style: Inherited, ctm: Transform) {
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
		let stroke = StrokeStyle {
			width,
			cap: style.line_cap.unwrap_or(LineCap::Butt),
			join: style.line_join.unwrap_or(LineJoin::Miter),
			// Core Graphics' default miter limit.
			miter_limit: 10.0,
			dash: None,
		};
		self
			.scene
			.stroke_path(path, &stroke, affine(ctm), &solid(color));
	}

	fn draw_path(&mut self, path: &gfx::Path, ctm: Transform, style: Inherited) {
		if let Some(color) = self.colors.resolve(style.fill, style.heat_overlay) {
			self.fill(path, color, ctm);
		}
		self.stroke(path, style, ctm);
	}

	fn draw_generated_component(&mut self, node: &SceneNode, ctm: Transform, style: Inherited) {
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
					self.fill(path, color, ctm);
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
					self.fill(path, color, ctm.pre_translate(x, y));
				}
			},
			_ => {},
		}
	}

	fn draw_pattern(&mut self, node: &SceneNode, ctm: Transform) {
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
		let key = std::ptr::from_ref(node).addr();
		let tint = self.colors.pattern_tint;
		if !self
			.paths
			.spots
			.get_mut(&key)
			.is_some_and(|p| p.update_tint(tint))
		{
			let mirror_x_cells = node.number("data-patch-mirror-x") as i32;
			let is_stretch_body = stretch_end && element == "body";
			let mapping = if is_stretch_body {
				self.mappings.mapping("stretch-chain", "body")
			} else {
				self.mappings.mapping(&self.pose.name, element)
			};
			let stamp_missing = matches!(self.pose.name.as_str(), "jump-ing" | "jump-start")
				&& matches!(element, "leg-fl" | "leg-fr");
			let target =
				SpotTarget { mapping, is_stretch_body, stamp_missing, frame: node.patch_frame() };
			let mut cached = self.paths.spots.remove(&key).unwrap_or_default();
			cached.tint = tint;
			cached.runs.clear();
			cached.palette.clear();
			let mut builder = PathBuilder::new();
			let mut group = None;
			let mut flush = |builder: &mut PathBuilder, group| {
				if let Some((first, color)) = group {
					let path = std::mem::take(builder).finish();
					cached.runs.push(SpotRun { first, color, path });
				}
			};
			for (at, spot) in spots.iter().enumerate() {
				let raw = hex_color(&spot.color);
				if cached
					.palette
					.last()
					.is_none_or(|&(_, before)| before != raw)
				{
					cached.palette.push((at, raw));
				}
				let color = Tint::apply(tint, raw);
				if group.is_none_or(|(_, before)| before != color) {
					flush(&mut builder, group);
					group = Some((at, color));
				}
				let cell_x = if mirror_x_cells > 0 {
					mirror_x_cells - 1 - spot.x
				} else {
					spot.x
				};
				self.add_spot(&target, cell_x, spot.y, &mut builder);
			}
			flush(&mut builder, group);
			self.paths.spots.insert(key, cached);
			#[cfg(test)]
			{
				self.paths.spot_builds += 1;
			}
		}
		let transform = affine(ctm);
		for run in &self.paths.spots[&key].runs {
			if let Some(path) = &run.path {
				self
					.scene
					.fill_path(path, FillRule::NonZero, transform, &solid(run.color));
			}
		}
	}

	fn flush_spots(&mut self, builder: &mut PathBuilder, color: Option<Rgb8>, ctm: Transform) {
		let path = std::mem::take(builder).finish();
		if let (Some(path), Some(color)) = (path, color) {
			self.fill(&path, color, ctm);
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
			builder.push_rect(geometry.to_rect());
		};
		if target.is_stretch_body {
			match target
				.mapping
				.and_then(|m| m.points(cell_x, cell_y))
				.filter(|b| !b.is_empty())
			{
				Some(blocks) => {
					for p in blocks {
						self.add_stretch_block(p.x as i32, p.y as i32, builder);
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
				for p in points {
					push(builder, RectGeometry { x: p.x, y: p.y, width: 1.0, height: 1.0 });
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
		builder.push_rect(block.morphed(self.state).to_rect());
	}

	fn draw_mochi_body_and_pattern(&mut self, ctm: Transform) {
		let Some(morph) = self.morph else { return };
		let Some(body) = self.colors.resolve(Some(ColorRef::Fur), false) else {
			return;
		};
		let mut builder = PathBuilder::new();
		for stretch_rect in &morph.paint_order {
			builder.push_rect(stretch_rect.morphed(self.state).to_rect());
		}
		self.flush_spots(&mut builder, Some(body), ctm);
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
				self.flush_spots(&mut builder, color, ctm);
			}
			color = Some(spot_color);
			self.add_spot(&target, spot.x, spot.y, &mut builder);
		}
		self.flush_spots(&mut builder, color, ctm);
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

	use super::*;
	use crate::{
		motion::ScrollReaction,
		pattern::{PresetStore, Spot},
		render::scene::{PoseComponents, SceneNode},
	};

	struct NoGlyphs;

	impl gfx::GlyphSource for NoGlyphs {
		fn rasterize(&mut self, _key: gfx::GlyphKey) -> Option<gfx::GlyphImage> {
			None
		}
	}

	/// Renders frames on the GPU, one device px per logical px.
	struct Offscreen {
		gpu:      gfx::Gpu,
		renderer: gfx::Renderer,
	}

	impl Offscreen {
		/// `None` without a GPU, leaving the test nothing to look at.
		fn new() -> Option<Self> {
			let gpu = gfx::Gpu::new().ok()?;
			let renderer = gfx::Renderer::new(&gpu);
			Some(Self { gpu, renderer })
		}

		fn render(&mut self, scene: &gfx::Scene, [width, height]: [u32; 2]) -> gfx::Image {
			self.renderer.render_to_image(
				&self.gpu,
				scene,
				&mut NoGlyphs,
				width,
				height,
				1.0,
				Rgba::TRANSPARENT,
			)
		}

		/// `frame`'s fill at its recorded size.
		fn fill(&mut self, frame: &Frame) -> gfx::Image {
			let size = frame.size();
			let (w, h) = (size.w, size.h);
			let mut scene = gfx::Scene::new();
			scene.fragment(gfx::Rect::new(0.0, 0.0, w, h), &frame.fragment);
			self.render(&scene, [w.ceil() as u32, h.ceil() as u32])
		}
	}

	fn cat() -> Compositor {
		Compositor::new(PetSkin::Cat)
	}

	fn flower() -> Compositor {
		Compositor::new(PetSkin::FlowerClaude)
	}

	fn at(time: f64) -> RenderState {
		RenderState { time, ..RenderState::default() }
	}

	/// `state` drawn `scale` logical px per pose unit.
	fn frame_at(compositor: &mut Compositor, state: &RenderState, scale: f32) -> Arc<Frame> {
		let view_box = compositor.view_box(state.pose);
		compositor
			.frame(state, Size::new(view_box.width as f32 * scale, view_box.height as f32 * scale))
	}

	fn count(image: &gfx::Image, predicate: impl Fn([u8; 4]) -> bool) -> usize {
		image.pixels.iter().filter(|p| predicate(p.0)).count()
	}

	fn count_rgb(image: &gfx::Image, rgb: [u8; 3]) -> usize {
		count(image, |p| p[..3] == rgb && p[3] > 0)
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
	fn frame_reuses_stable_recordings() {
		let mut compositor = cat();
		let mut state = at(0.2);
		let first = compositor.frame(&state, Size::new(400.0, 400.0));
		assert!(Arc::ptr_eq(&first, &compositor.frame(&state, Size::new(400.0, 400.0))));
		assert_eq!(compositor.cache_stats().reused, 1);
		let resized = compositor.frame(&state, Size::new(200.0, 200.0));
		assert_ne!(first, resized, "a new size records anew");
		state.pattern.eye_color = "#333333".into();
		let restyled = compositor.frame(&state, Size::new(200.0, 200.0));
		assert_ne!(resized, restyled, "a new look records anew");
		assert_eq!(compositor.cache_stats().recorded, 3);
		// Each recording is a newer version of one canvas, which the renderer
		// redraws in place.
		assert_eq!(restyled.fragment.id, first.fragment.id);
		assert_eq!(restyled.fragment.version, first.fragment.version + 2);
	}

	#[test]
	fn frame_tracks_flower_face_movement() {
		let mut compositor = flower();
		let mut state = at(0.2);
		let still = frame_at(&mut compositor, &state, 8.0);
		state.tracking.face = DVec2::new(2.0, 0.0);
		let moved = frame_at(&mut compositor, &state, 8.0);
		assert_eq!(compositor.cache_stats().recorded, 2);
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		assert_ne!(gpu.fill(&still), gpu.fill(&moved), "the face moved");
	}

	#[test]
	fn frame_coalesces_subpixel_cursor_tracking() {
		let mut compositor = flower();
		let mut state = at(0.2);
		frame_at(&mut compositor, &state, 8.0);
		state.tracking.face = DVec2::new(0.1, 0.0);
		state.tracking.body = DVec2::new(0.05, 0.1);
		frame_at(&mut compositor, &state, 8.0);
		assert_eq!(compositor.cache_stats().reused, 1);
	}

	#[test]
	fn rerecorded_poses_reuse_spot_paths_until_the_coat_changes() {
		let mut compositor = cat();
		let mut state = RenderState::default();
		state.pattern.head = vec![Spot { x: 1, y: 1, color: "#FF0000".into() }];
		let first = frame_at(&mut compositor, &state, 2.0);
		let built = compositor.paths.spot_builds;
		assert!(built > 0);
		// A new frame size changes the transforms, not the pose-local paths.
		let second = frame_at(&mut compositor, &state, 3.0);
		assert_ne!(first, second);
		assert_eq!(compositor.paths.spot_builds, built);
		state.heat = 0.5;
		let heated = frame_at(&mut compositor, &state, 3.0);
		assert_ne!(second, heated);
		assert_eq!(compositor.paths.spot_builds, built, "new tint reuses the contours");
		state.pattern.head[0].color = "#00FF00".into();
		let updated = frame_at(&mut compositor, &state, 3.0);
		assert!(compositor.paths.spot_builds > built);
		if let Some(mut gpu) = Offscreen::new() {
			assert_eq!(gpu.fill(&updated), gpu.fill(&frame_at(&mut cat(), &state, 3.0)));
		}
	}

	#[test]
	fn scroll_unroll_reuses_frames_without_freezing_the_animation() {
		let mut compositor = cat();
		let mut state = RenderState {
			pose: PetPose::Scroll,
			time: 0.1,
			scroll_progress: ScrollReaction::progress(Some(0.0), 0.05),
			..RenderState::default()
		};
		let early = frame_at(&mut compositor, &state, 8.0);
		state.time = 7.3;
		assert!(Arc::ptr_eq(&early, &frame_at(&mut compositor, &state, 8.0)));
		state.scroll_progress = ScrollReaction::progress(Some(0.0), 0.2);
		let late = frame_at(&mut compositor, &state, 8.0);
		let cached = |c: &Compositor| c.paths.paper.values().map(VecDeque::len).sum::<usize>();
		let heights = cached(&compositor);
		assert!(heights >= 2, "distinct unroll heights cache distinct paths");
		frame_at(&mut compositor, &state, 6.0);
		assert_eq!(cached(&compositor), heights, "the same unroll path survives a re-recording");
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		assert_ne!(gpu.fill(&early), gpu.fill(&late), "the paper must keep unrolling");
	}

	#[test]
	fn stretch_default_frame_ignores_cursor_tracking() {
		let mut compositor = flower();
		let mut state = RenderState {
			pose: PetPose::StretchDefault,
			time: 0.5,
			stretch_pose_progress: 0.6,
			..RenderState::default()
		};
		frame_at(&mut compositor, &state, 8.0);
		state.tracking.face = DVec2::new(2.0, 1.0);
		state.tracking.eyes = DVec2::new(1.0, 0.5);
		state.tracking.pupils = DVec2::new(1.5, 1.0);
		frame_at(&mut compositor, &state, 8.0);
		assert_eq!(compositor.cache_stats().reused, 1);
	}

	#[test]
	fn times_sharing_a_frame_key_draw_the_same_motion() {
		let body = node("g", &[("id", "body"), ("class", "breathe-anim tail-sway")], Vec::new());
		let mut compositor = cat();
		let thinking = |time: f64| RenderState {
			time,
			knead_phase: 1.0,
			thinking: true,
			..RenderState::default()
		};
		let makers: [&dyn Fn(f64) -> RenderState; 2] = [&at, &thinking];
		for make in makers {
			let (a, b) = (make(0.0), make(0.01));
			let (a, b) = if compositor.frame_key(&a) == compositor.frame_key(&b) {
				(a, b)
			} else {
				(0..2000)
					.map(|i| f64::from(i) * 0.001)
					.map(|t| (make(t), make(t + 0.001)))
					.find(|(a, b)| compositor.frame_key(a) == compositor.frame_key(b))
					.expect("some adjacent times share a key")
			};
			assert_ne!(breathe_phase(a.time), breathe_phase(b.time));
			assert_eq!(dynamic_transform(&body, &a, None), dynamic_transform(&body, &b, None));
		}
	}

	#[test]
	fn idle_frame_key_is_plain_data_and_repeats_reuse_the_frame() {
		// The key is fixed-size data (plus the shared pattern `Arc`), so
		// building it for a reused frame allocates nothing.
		const { assert!(!std::mem::needs_drop::<VisualSignature>()) };
		let mut compositor = cat();
		let mut state = at(0.25);
		state.tracking.eyes = DVec2::new(1.0, 0.5);
		state.knead_phase = 0.3;
		let first = frame_at(&mut compositor, &state, 8.0);
		assert!(Arc::ptr_eq(&first, &frame_at(&mut compositor, &state, 8.0)));
		assert_eq!(compositor.cache_stats().reused, 1);
		assert_eq!(compositor.frame_key(&state), compositor.frame_key(&state));
		state.tracking.eyes = DVec2::new(-1.0, 0.5);
		assert_ne!(compositor.frame_key(&state), compositor.frame_key(&at(0.25)));
	}

	#[test]
	fn quiet_frames_skip_unchanged_beats_but_never_sleep_through_a_blink() {
		let mut compositor = cat();
		let start = at(0.0);
		frame_at(&mut compositor, &start, 8.0);
		let due = compositor.next_idle_change(&start, 30.0);
		assert!(due > 1000.0 / 30.0);
		assert_ne!(compositor.frame_key(&start), compositor.frame_key(&at(due / 1000.0)));

		let before = at(3.85);
		frame_at(&mut compositor, &before, 8.0);
		let blink = compositor.next_idle_change(&before, 12.0) / 1000.0;
		assert!(blinking(blink));
		assert!(!blinking(crate::render::rhythm::next_blink(blink)));
	}

	#[test]
	fn idle_animation_frames_quantize_120hz_ticks() {
		let mut compositor = cat();
		for index in 0..120 {
			frame_at(&mut compositor, &at(f64::from(index) / 120.0), 8.0);
		}
		assert!(compositor.cache_stats().reused > 80, "{:?}", compositor.cache_stats());
	}

	#[test]
	fn idle_compositor_renders_pixels() {
		let mut state = RenderState::default();
		state.pattern.head = vec![Spot { x: 1, y: 1, color: "#FF0000".into() }];
		let frame = frame_at(&mut cat(), &state, 1.0);
		assert_eq!(frame.size(), Size::new(50.0, 50.0));
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		assert!(count(&gpu.fill(&frame), |p| p[3] > 0) > 80);
	}

	#[test]
	fn flower_rig_renders_every_pose() {
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		let mut compositor = flower();
		for pose in PetPose::ALL {
			let state = RenderState { pose, ..RenderState::default() };
			let image = gpu.fill(&frame_at(&mut compositor, &state, 6.0));
			assert!(count(&image, |p| p[3] > 0) > 500, "{pose:?} drew too few pixels");
		}
	}

	#[test]
	fn flower_skin_ignores_user_cat_pattern() {
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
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
		let image = gpu.fill(&frame_at(&mut flower(), &state, 6.0));
		let near = |p: [u8; 4], rgb: [i32; 3]| {
			p[3] > 200 && (0..3).all(|i| (i32::from(p[i]) - rgb[i]).abs() < 18)
		};
		assert!(count(&image, |p| near(p, [0x9b, 0x7c, 0xb8])) > 200, "purple shirt");
		assert!(count(&image, |p| near(p, [0xc8, 0x55, 0x2f])) > 200, "terracotta petals and tail");
	}

	#[test]
	fn renders_stroke_only_svg_paths() {
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		let root = node("svg", &[("fill", "none")], vec![node(
			"path",
			&[("d", "M1 4H7"), ("fill", "none"), ("stroke", "#FF0000"), ("stroke-width", "1")],
			vec![],
		)]);
		let image = gpu.fill(&frame_at(&mut inline_compositor(root), &RenderState::default(), 4.0));
		assert!(count(&image, |p| p[3] > 0 && p[0] > p[1] && p[0] > p[2]) > 0);
	}

	#[test]
	fn draws_the_pattern_outline_one_pose_unit_around_the_fill() {
		let root = node("svg", &[], vec![node(
			"rect",
			&[("x", "2"), ("y", "2"), ("width", "4"), ("height", "4"), ("fill", "var(--cat-color)")],
			vec![],
		)]);
		let mut state = RenderState::default();
		state.pattern.outline_color = "#00FF00".into();
		let mut compositor = inline_compositor(root);
		// 4 px per pose unit: the fill covers 8..24 of the 32 px frame.
		let frame = compositor.frame(&state, Size::new(32.0, 32.0));
		assert_eq!(frame.outline_color(), Rgb8([0, 255, 0]));
		state.pattern.outline_color = "nope".into();
		assert_eq!(
			compositor
				.frame(&state, Size::new(32.0, 32.0))
				.outline_color(),
			Rgb8([255, 255, 255])
		);
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		assert_eq!(count_rgb(&gpu.fill(&frame), [0, 255, 0]), 0, "the fill has no outline");
		let mut scene = gfx::Scene::new();
		frame.draw(&mut scene, gfx::Rect::new(8.0, 8.0, 32.0, 32.0), Mat4::IDENTITY);
		let image = gpu.render(&scene, [48, 48]);
		let green = |x: u32| image.pixel(x, 24).0 == [0, 255, 0, 255];
		assert!(green(13) && green(14), "the outline hugs the fill");
		assert!(!green(24), "under the fill");
		assert_eq!(image.pixel(10, 24).0[3], 0, "past one pose unit");
	}

	#[test]
	fn renders_pattern_spot_and_odd_eye_colors() {
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		let mut state = RenderState::default();
		state.pattern.odd_eye = true;
		state.pattern.eye_color_left = "#00FF00".into();
		state.pattern.eye_color_right = "#0000FF".into();
		state.pattern.head = vec![Spot { x: 1, y: 1, color: "#FF0000".into() }];
		let image = gpu.fill(&frame_at(&mut cat(), &state, 1.0));
		assert!(count_rgb(&image, [255, 0, 0]) > 0);
		assert!(count_rgb(&image, [0, 255, 0]) > 0);
		assert!(count_rgb(&image, [0, 0, 255]) > 0);
	}

	#[test]
	fn built_in_preset_renders_from_mapped_cells() {
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		let store = PresetStore::new();
		let state = RenderState {
			pattern: store.get("mackerel-tabby").unwrap().pattern.clone(),
			..RenderState::default()
		};
		assert!(count_rgb(&gpu.fill(&frame_at(&mut cat(), &state, 1.0)), [136, 105, 67]) > 0);
	}

	/// Rows are top-down here (Swift's `CGImage` bytes were bottom-up), so the
	/// Swift row bounds are mirrored: `row' = 49 - row`.
	#[test]
	fn hunting_pupil_tracking_stays_in_crouched_eyes() {
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		let mut state = RenderState { hunting: true, hunting_enter: 1.0, ..RenderState::default() };
		state.pattern.base_color = "#C8A66E".into();
		state.pattern.eye_bg_color = "#FF0000".into();
		state.pattern.eye_color = "#000000".into();
		state.tracking.pupils = DVec2::new(1.625, 1.625);
		let image = gpu.fill(&frame_at(&mut cat(), &state, 1.0));
		let (mut min_x, mut max_x, mut min_y, mut max_y) = (u32::MAX, 0, u32::MAX, 0);
		for y in 0..image.height {
			for x in 0..image.width {
				if image.pixel(x, y).0 == [0, 0, 0, 255] {
					(min_x, max_x, min_y, max_y) =
						(min_x.min(x), max_x.max(x), min_y.min(y), max_y.max(y));
				}
			}
		}
		assert!(min_x >= 15 && max_x <= 30, "{min_x}..{max_x}");
		assert!(min_y >= 49 - 21 && max_y <= 49 - 13, "{min_y}..{max_y}");
	}

	#[test]
	fn kneading_lifts_alternating_front_paws() {
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		let mut compositor = cat();
		let mut render = |time: f64, knead_phase: f64| {
			let mut state = RenderState { time, knead_phase, ..RenderState::default() };
			state.pattern.base_color = "#C8A66E".into();
			gpu.fill(&frame_at(&mut compositor, &state, 4.0))
		};
		let alpha = |image: &gfx::Image, x: u32, y: u32| image.pixel(x, y).0[3];
		// The paws' ground edge: the lowest row with alpha in the band.
		let mut ground = |time: f64, knead: f64, band: std::ops::RangeInclusive<u32>| {
			let image = render(time, knead);
			(0..image.height)
				.rev()
				.find(|&y| band.clone().any(|x| alpha(&image, x, y) > 0))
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
			let image = render(lift_left, knead);
			(0..image.height)
				.find(|&y| (82..=98).any(|x| alpha(&image, x, y) > 0))
				.unwrap() as i64
		};
		assert!(dome(1.0) - dome(0.0) >= 3);
	}

	#[test]
	fn sleep_curl_pose_renders_curled_nap() {
		let Some(mut gpu) = Offscreen::new() else {
			return;
		};
		let mut compositor = cat();
		let nap = RenderState {
			pose: PetPose::SleepCurl,
			sleeping: true,
			time: 0.3,
			pattern: PresetStore::new().default_pattern(),
			..RenderState::default()
		};
		let nap_image = gpu.fill(&frame_at(&mut compositor, &nap, 8.0));
		let idle = RenderState { pose: PetPose::Idle, sleeping: false, ..nap.clone() };
		let idle_image = gpu.fill(&frame_at(&mut compositor, &idle, 8.0));
		assert_eq!(nap_image.width, idle_image.width);
		assert_ne!(nap_image, idle_image);
	}
}
