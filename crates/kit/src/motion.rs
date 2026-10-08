//! Motion helpers shared by every animated surface.
//!
//! Analytic springs, interruptible follow, shape-correct FLIP, and
//! document-time completion. [`SpringAnimation`] supplies modern
//! duration/bounce presets; [`Follow`] drives trailing motion and bounded
//! acceleration squash without layout.
//!
//! # Example
//! ```ignore
//! use stencil_kit::motion::{Frame, spring_animate};
//! use stencil_ui::{anim::Fill, css::Property as P};
//!
//! // The glass bar's opening squash (`openBar`).
//! spring_animate(ui, bar, 190.0, 15.5, Fill::Both, |a, _v, t| {
//! 	Frame::new()
//! 		.set(P::Transform, format!("scale({:.4})", 0.45 + 0.55 * a))
//! 		.set(P::Opacity, format!("{}", (t / 0.09).min(1.0)))
//! });
//! ```

use stencil_ui::{
	NodeId, TimerId, Ui,
	anim::{AnimId, Fill, KeyframeSpec, Timing},
	css::{Property, TimingFunction},
	gfx::Rect,
};

use crate::js::{clamp, fixed, js_num, js_round};

pub mod fling;
mod follow;
mod run;
mod shape;

pub use follow::{Follow, FollowParams, FollowSample, SquashStretch};
pub use run::{SpringAnimation, SpringCallbacks, SpringRun};
pub use shape::{FlipGeometry, FlipRect, flip_morph_spring};

/// One WAAPI keyframe under construction; converts into [`KeyframeSpec`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame(KeyframeSpec);

impl Frame {
	/// An empty keyframe at an evenly spaced offset with linear easing.
	pub fn new() -> Self {
		Self::default()
	}

	/// Places the keyframe at `offset` in `0..=1`.
	#[must_use]
	pub const fn at(mut self, offset: f32) -> Self {
		self.0.offset = Some(offset);
		self
	}

	/// Easing of the segment from this keyframe to the next.
	#[must_use]
	pub const fn ease(mut self, easing: TimingFunction) -> Self {
		self.0.easing = Some(easing);
		self
	}

	/// Sets `property` to CSS text `value` (shorthands expand; `var()` allowed).
	#[must_use]
	pub fn set(mut self, property: Property, value: impl Into<String>) -> Self {
		self.0.props.push((property, value.into()));
		self
	}
}

impl From<Frame> for KeyframeSpec {
	fn from(frame: Frame) -> Self {
		frame.0
	}
}

/// Collects frames for [`Ui::animate`].
pub fn frames(frames: impl IntoIterator<Item = Frame>) -> Vec<KeyframeSpec> {
	frames.into_iter().map(KeyframeSpec::from).collect()
}

/// Timing for a single iteration of `duration` ms with `easing` and `fill`.
pub fn timing(duration: f64, easing: TimingFunction, fill: Fill) -> Timing {
	Timing { duration, easing, fill, ..Timing::default() }
}

/// A damped spring's position and velocity (the page's `{ x, v }`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spring {
	/// Position.
	pub x: f64,
	/// Velocity per second.
	pub v: f64,
}

impl Spring {
	/// A spring at rest at `x`.
	pub const fn at(x: f64) -> Self {
		Self { x, v: 0.0 }
	}

	/// Advances `dt` seconds toward `target` using [`fling::SpringParams`]'s
	/// analytic solution. Retargeting preserves position and velocity; long
	/// frames do not require integration substeps.
	pub fn step(&mut self, target: f64, k: f64, c: f64, dt: f64) {
		if !dt.is_finite() || dt <= 0.0 {
			return;
		}
		let (x, v) = (fling::SpringParams { k, c }).eval(self.x - target, self.v, dt);
		self.x = target + x;
		self.v = v;
	}
}

/// Rate (Hz) spring curves are pre-sampled into keyframes at: one sample
/// per frame of a 120 Hz display, so a `ProMotion` panel sees the curve
/// itself rather than straight lines between 60 Hz samples.
pub const SAMPLE_HZ: f64 = 120.0;

/// Pre-samples a 0→1 spring into [`SAMPLE_HZ`] keyframes (`springAnimate`).
///
/// `frame_at(x, v, t)` builds the frame for position `x`, velocity `v` at `t`
/// seconds under stiffness `k` and damping `c`. Sampling stops once settled
/// (after 0.12 s) or at 2.4 s; the last frame is `frame_at(1, 0, t)`. Returns
/// the frames and the duration in ms.
pub fn spring_frames(
	k: f64,
	c: f64,
	mut frame_at: impl FnMut(f64, f64, f64) -> Frame,
) -> (Vec<KeyframeSpec>, f64) {
	let mut out = Vec::new();
	let duration = sample_spring(k, c, |x, v, t| out.push(frame_at(x, v, t).into()));
	(out, duration)
}

/// Visits the shared legacy spring curve without allocating. The final
/// sample replaces the last physical sample, so stateful frame builders
/// advance on the same timeline even when only the reduced-motion endpoint
/// is retained.
fn sample_spring(k: f64, c: f64, mut sample: impl FnMut(f64, f64, f64)) -> f64 {
	const DT: f64 = 1.0 / SAMPLE_HZ;
	let mut spring = Spring::default();
	let mut t = 0.0_f64;
	loop {
		if t > 2.4 || (t > 0.12 && (spring.x - 1.0).abs() < 0.0015 && spring.v.abs() < 0.02) {
			sample(1.0, 0.0, t);
			break;
		}
		sample(spring.x, spring.v, t);
		spring.step(1.0, k, c, DT);
		t += DT;
	}
	(t * 1000.0).max(16.0)
}

/// Runs [`spring_frames`] on `node` as a linear WAAPI animation with `fill`
/// (the page's default is [`Fill::Both`]).
pub fn spring_animate<A>(
	ui: &mut Ui<A>,
	node: NodeId,
	k: f64,
	c: f64,
	fill: Fill,
	mut frame_at: impl FnMut(f64, f64, f64) -> Frame,
) -> AnimId {
	let (frames, duration) = if ui.reduced_motion {
		let mut last = Frame::new();
		sample_spring(k, c, |x, v, t| last = frame_at(x, v, t));
		(vec![last.into()], 0.0)
	} else {
		spring_frames(k, c, frame_at)
	};
	ui.animate(node, frames, timing(duration, TimingFunction::Linear, fill))
}

/// A rounded rectangle in CSS px: the droplet's shape (`left`, `top`,
/// `width`, `height` and corner radius).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DropRect {
	/// `left`.
	pub left:   f64,
	/// `top`.
	pub top:    f64,
	/// `width`.
	pub width:  f64,
	/// `height`.
	pub height: f64,
	/// Corner radius.
	pub r:      f64,
}

/// Stiffness/damping of the top edge, bottom edge and sides.
type DropKs = [(f64, f64); 3];

/// Droplet springs (`dropFrames`'s `K`): opening, the leading edge races
/// ahead and the trailing edge lags; closing is stiffer and damped.
const fn drop_ks(open: bool) -> DropKs {
	if open {
		[(240.0, 18.5), (105.0, 12.2), (88.0, 13.0)]
	} else {
		[(240.0, 27.0), (300.0, 30.0), (210.0, 26.0)]
	}
}

/// Samples the droplet stretch from `from` to `to` at [`SAMPLE_HZ`]
/// (`dropFrames`) and returns the samples and the duration in ms.
///
/// Per-edge springs (top, bottom, sides) move the edges, the waist pinches
/// with vertical speed and the corners bulge; `open` picks the opening
/// constants (the leading edge races ahead) over the stiffer, damped closing
/// ones. Width and height never drop below 8 px, and the last sample is
/// exactly `to`.
pub fn droplet(from: DropRect, to: DropRect, open: bool) -> (Vec<DropRect>, f64) {
	const DT: f64 = 1.0 / SAMPLE_HZ;
	let [kt, kb, ks] = drop_ks(open);
	let (mut st, mut sb, mut ss) = (Spring::default(), Spring::default(), Spring::default());
	let mut t = 0.0;
	let lerp = |a: f64, b: f64, k: f64| a + (b - a) * k;
	let rest = |s: &Spring| (s.x - 1.0).abs() < 0.002 && s.v.abs() < 0.03;
	let mut out = Vec::new();
	loop {
		let vy = (st.v * (to.top - from.top)).abs()
			+ (sb.v * ((to.top + to.height) - (from.top + from.height))).abs();
		let pinch = if open {
			(vy * 0.018).min(80.0)
		} else {
			(vy * 0.008).min(34.0)
		};
		let top = lerp(from.top, to.top, st.x);
		let bottom = lerp(from.top + from.height, to.top + to.height, sb.x);
		let left = lerp(from.left, to.left, ss.x) + pinch;
		let right = lerp(from.left + from.width, to.left + to.width, ss.x) - pinch;
		// The page's operation order, so the formatted strings match.
		let r = lerp(from.r, to.r, clamp(ss.x, 0.0, 1.0)) + pinch * 0.7;
		out.push(DropRect {
			left,
			top,
			width: (right - left).max(8.0),
			height: (bottom - top).max(8.0),
			r,
		});
		if t > 2.0 || (t > 0.15 && rest(&st) && rest(&sb) && rest(&ss)) {
			break;
		}
		st.step(1.0, kt.0, kt.1, DT);
		sb.step(1.0, kb.0, kb.1, DT);
		ss.step(1.0, ks.0, ks.1, DT);
		t += DT;
	}
	if let Some(last) = out.last_mut() {
		*last = to;
	}
	(out, js_round(t * 1000.0))
}

/// [`droplet`] samples as evenly spaced `left/top/width/height/border-radius`
/// keyframes, formatted like the page: `toFixed(1)` px, the last frame via
/// `String(x)` so it lands exactly on the target.
pub fn droplet_frames(samples: &[DropRect]) -> Vec<Frame> {
	let frame = |d: &DropRect, fmt: fn(f64) -> String| {
		Frame::new()
			.set(Property::Left, fmt(d.left))
			.set(Property::Top, fmt(d.top))
			.set(Property::Width, fmt(d.width))
			.set(Property::Height, fmt(d.height))
			.set(Property::BorderRadius, fmt(d.r))
	};
	let n = samples.len();
	samples
		.iter()
		.enumerate()
		.map(|(i, d)| {
			if i + 1 == n {
				frame(d, |x| format!("{}px", js_num(x)))
			} else {
				frame(d, |x| format!("{}px", fixed(x, 1)))
			}
		})
		.collect()
}

// ------------------------------------------------------------- rail morph

/// Rail morph spring stiffness: a calm, nearly critically damped glide.
const RAIL_STIFFNESS: f64 = 230.0;
/// Rail morph spring damping.
const RAIL_DAMPING: f64 = 29.0;
/// Keyframe rate of the rail morph (Hz). The spring's curve is smooth, so
/// linear interpolation between 30 Hz samples is indistinguishable from
/// [`SAMPLE_HZ`] ones and cuts the keyframes the animated parts parse on the
/// key press to a quarter.
const RAIL_HZ: f64 = 30.0;
/// How far a sidebar's body slides toward the rail while fading (px).
const RAIL_SLIDE: f64 = 16.0;

/// The rail spring's positions (0 → 1, a hair of overshoot) at [`RAIL_HZ`]
/// and its duration in ms; the last sample is exactly 1.
fn rail_curve() -> (Vec<f64>, f64) {
	let dt = 1.0 / RAIL_HZ;
	let (mut s, mut t, mut xs) = (Spring::default(), 0.0, vec![0.0]);
	while t < 2.0 && !(t > 0.1 && (s.x - 1.0).abs() < 0.002 && s.v.abs() < 0.03) {
		s.step(1.0, RAIL_STIFFNESS, RAIL_DAMPING, dt);
		t += dt;
		xs.push(s.x);
	}
	if let Some(last) = xs.last_mut() {
		*last = 1.0;
	}
	(xs, t * 1000.0)
}

/// `x` mapped from `from..to` onto `0..1`, clamped.
pub fn ramp(x: f64, from: f64, to: f64) -> f64 {
	((x - from) / (to - from)).clamp(0.0, 1.0)
}

/// `a → b` at `x`.
pub fn lerp(a: f32, b: f32, x: f64) -> f64 {
	f64::from(a) + (f64::from(b) - f64::from(a)) * x
}

/// CSS px with two decimals.
pub fn px(v: f64) -> String {
	format!("{v:.2}px")
}

/// `translate(x, y)` in px.
pub fn translate(x: f64, y: f64) -> String {
	format!("translate({},{})", px(x), px(y))
}

/// A rect's center.
pub fn center(r: Rect) -> (f64, f64) {
	(f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0))
}

// ---------------------------------------------------------- layout motion

/// `--out` (.16, 1, .3, 1), the house curve for arrivals and for things
/// settling into a new place: most of the way in the first third, no
/// overshoot.
pub const OUT: TimingFunction = TimingFunction::CubicBezier(0.16, 1.0, 0.3, 1.0);

/// FLIP: `node`, already laid out at `to`, travels from `from` back into place.
///
/// Only `transform` animates, starting at opacity `fade` (1: no fade). Its box
/// keeps its new size throughout. `None` (nothing started) when it neither
/// moved nor fades.
pub fn flip<A: 'static>(
	ui: &mut Ui<A>,
	node: NodeId,
	from: Rect,
	to: Rect,
	fade: f32,
	timing: Timing,
) -> Option<AnimId> {
	if ui.reduced_motion {
		return None;
	}
	let (dx, dy) = (f64::from(from.x - to.x), f64::from(from.y - to.y));
	if dx.abs() < 0.5 && dy.abs() < 0.5 && fade >= 1.0 {
		return None;
	}
	let keys = frames([
		Frame::new()
			.set(Property::Transform, translate(dx, dy))
			.set(Property::Opacity, format!("{fade}")),
		Frame::new()
			.set(Property::Transform, translate(0.0, 0.0))
			.set(Property::Opacity, "1"),
	]);
	Some(ui.animate(node, keys, timing))
}

/// [`flip`] on a spring (stiffness `k`, damping `c`, [`spring_frames`]):
/// `node`, laid out at `to`, travels from `from` on `transform` alone.
/// Returns the animation and its duration in ms; `None` when it didn't
/// move.
pub fn flip_spring<A: 'static>(
	ui: &mut Ui<A>,
	node: NodeId,
	from: Rect,
	to: Rect,
	(k, c): (f64, f64),
	fill: Fill,
) -> Option<(AnimId, f64)> {
	if ui.reduced_motion {
		return None;
	}
	let (dx, dy) = (f64::from(from.x - to.x), f64::from(from.y - to.y));
	if dx.abs() < 0.5 && dy.abs() < 0.5 {
		return None;
	}
	let (keys, ms) = spring_frames(k, c, |x, _, _| {
		Frame::new().set(Property::Transform, translate(dx * (1.0 - x), dy * (1.0 - x)))
	});
	Some((ui.animate(node, keys, timing(ms, TimingFunction::Linear, fill)), ms))
}

/// Which edge of a moving rectangle a node's content keeps to along one
/// axis ([`reveal`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pin {
	/// The left (top) edge.
	#[default]
	Start,
	/// The right (bottom) edge.
	End,
}

/// Shows `node` as exactly the rectangle `from`, moving to `to`.
///
/// Its box stays laid out at `layout`: a `transform` places the content and a
/// `clip-path: inset()` crops it to the rectangle. All three rectangles are
/// in one coordinate space (CSS px; only differences matter).
///
/// Along each axis the content keeps to one edge of the moving rectangle
/// (`pin`: x, y). A pane sliding in from the right pins [`Pin::Start`], so
/// its content rides the moving left edge; a pane giving way pins the edge
/// that stays put, so it is cropped rather than moved.
///
/// Nothing about the box changes while this plays, so a terminal grid
/// inside keeps its columns and rows mid-motion; lay the node out at its
/// new size once the motion ends (one resize, no reflow on the way). Both
/// properties are linear in the rectangle, so the two keyframes on
/// `timing`'s easing trace the rectangle's eased path exactly. A rectangle
/// larger than `layout` along an axis shows the box uncropped there.
///
/// `radius` rounds the crop's corners (px; 0: square, as for panes). A
/// pill that slides and changes width at once is this with the pill laid
/// out over both places and its own radius: the crop is the pill.
pub fn reveal<A: 'static>(
	ui: &mut Ui<A>,
	node: NodeId,
	layout: Rect,
	from: Rect,
	to: Rect,
	pin: (Pin, Pin),
	radius: f32,
	timing: Timing,
) -> AnimId {
	let (keys, timing) = if ui.reduced_motion {
		(vec![reveal_frame(layout, to, pin, radius).into()], Timing {
			duration: 0.0,
			delay: 0.0,
			..timing
		})
	} else {
		(
			frames([reveal_frame(layout, from, pin, radius), reveal_frame(layout, to, pin, radius)]),
			timing,
		)
	};
	ui.animate(node, keys, timing)
}

/// [`reveal`] on a spring rather than an eased curve.
///
/// Stiffness `k`, damping `c`, sampled by [`spring_frames`], for a shape the
/// eye follows as it settles: a tab's fill gliding to a new tab (critically
/// damped, `c = 2√k`, lands without overshoot). Returns the animation and
/// its duration in ms.
pub fn reveal_spring<A: 'static>(
	ui: &mut Ui<A>,
	node: NodeId,
	layout: Rect,
	(from, to): (Rect, Rect),
	pin: (Pin, Pin),
	radius: f32,
	(k, c): (f64, f64),
	fill: Fill,
) -> (AnimId, f64) {
	#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
	let at = |x: f64| {
		Rect::new(
			lerp(from.x, to.x, x) as f32,
			lerp(from.y, to.y, x) as f32,
			lerp(from.w, to.w, x) as f32,
			lerp(from.h, to.h, x) as f32,
		)
	};
	let (keys, ms) = if ui.reduced_motion {
		(vec![reveal_frame(layout, to, pin, radius).into()], 0.0)
	} else {
		spring_frames(k, c, |x, _, _| reveal_frame(layout, at(x), pin, radius))
	};
	(ui.animate(node, keys, timing(ms, TimingFunction::Linear, fill)), ms)
}

/// How [`reveal`] shows rectangle `v` of a box laid out at `l`.
///
/// The content's offset (`dx`, `dy`) and the crop `[top, right, bottom, left]`
/// in the box's own px, the content keeping to the `pin` edges. For
/// callers composing the reveal with more of their own transform.
pub fn reveal_geometry(l: Rect, v: Rect, (pin_x, pin_y): (Pin, Pin)) -> ((f64, f64), [f64; 4]) {
	// Per axis: where the content box starts, and the crop before and
	// after the visible span (in the box's own coordinates).
	let axis = |l0: f32, lw: f32, v0: f32, vw: f32, pin: Pin| {
		let a = if pin == Pin::End { 1.0 } else { 0.0 };
		let at = v0 + a * (vw - lw);
		let before = (v0 - at).max(0.0);
		let after = (lw - (v0 - at) - vw).max(0.0);
		(f64::from(at - l0), f64::from(before), f64::from(after))
	};
	let (dx, left, right) = axis(l.x, l.w, v.x, v.w, pin_x);
	let (dy, top, bottom) = axis(l.y, l.h, v.y, v.h, pin_y);
	((dx, dy), [top, right, bottom, left])
}

/// [`reveal`]'s keyframe showing rectangle `v` of a box laid out at `l`.
fn reveal_frame(l: Rect, v: Rect, pin: (Pin, Pin), radius: f32) -> Frame {
	let ((dx, dy), [top, right, bottom, left]) = reveal_geometry(l, v, pin);
	Frame::new()
		.set(Property::Transform, translate(dx, dy))
		.set(
			Property::ClipPath,
			format!(
				"inset({} {} {} {} round {})",
				px(top),
				px(right),
				px(bottom),
				px(left),
				px(f64::from(radius))
			),
		)
}

/// The progress math of a sidebar ⇄ rail morph.
///
/// It is written against `r`, how far along the way to the rail things
/// are, so expanding replays collapsing backwards: the sidebar's list,
/// filter and labels leave over r 0 → .3, the rail's pips arrive over
/// r .3 → .8.
///
/// Every function takes `x`, the spring's position from the old shape (0)
/// to the new one (1, overshooting a hair).
#[derive(Clone, Copy, Debug)]
pub struct RailPath {
	/// Morphing toward the rail (else back to the sidebar).
	collapsed: bool,
}

impl RailPath {
	/// How far toward the rail at `x`.
	pub const fn r(self, x: f64) -> f64 {
		if self.collapsed { x } else { 1.0 - x }
	}

	/// The rail's parts arriving (0 → 1 over r .3 → .8).
	pub fn rail_in(self, x: f64) -> f64 {
		ramp(self.r(x), 0.3, 0.8)
	}

	/// The sidebar's parts still showing (1 → 0 over r 0 → .3).
	pub fn side_in(self, x: f64) -> f64 {
		1.0 - ramp(self.r(x), 0.0, 0.3)
	}

	/// Vertical progress toward the rail: parts moving between the two
	/// shapes cross with the width (so the panel's edge never clips them)
	/// but vertically trail it on the way to the rail and lead it on the
	/// way back, staying clear of the list while it is still visible, so
	/// the path curves instead of cutting across.
	pub fn vr(self, x: f64) -> f64 {
		let ease_out = |x: f64| {
			let c = x.min(1.0);
			1.0 - (1.0 - c).powf(1.6) + (x - c)
		};
		1.0 - ease_out(1.0 - self.r(x))
	}

	/// A point on its way from `side` (its place in the sidebar) to `rail`
	/// (its place on the rail): horizontal progress `r`, vertical `vr`.
	pub fn at(self, side: (f64, f64), rail: (f64, f64), x: f64) -> (f64, f64) {
		(side.0 + (rail.0 - side.0) * self.r(x), side.1 + (rail.1 - side.1) * self.vr(x))
	}

	/// The `translate` that puts a part resting with its center at `rest`
	/// on [`Self::at`] between centers `side` and `rail`.
	pub fn travel(self, side: (f64, f64), rail: (f64, f64), rest: (f64, f64), x: f64) -> String {
		let p = self.at(side, rail, x);
		translate(p.0 - rest.0, p.1 - rest.1)
	}
}

/// A sidebar ⇄ rail morph under construction.
///
/// One spring curve every part runs on, as linear keyframes sampled from
/// it. The shared choreography
/// (host width and followers' `left` in lockstep, the body fading and
/// sliding at a fixed width, pips popping in, the foot's icon handing over
/// to its rail button) has helpers; parts specific to one sidebar go through
/// [`Self::run`] with [`Self::path`]'s math.
///
/// Measure the parts, switch the layout, measure again, add the parts, then
/// [`Self::start`]; keep the returned [`MorphRun`] to cancel it.
pub struct RailMorph {
	/// The progress math.
	pub path: RailPath,
	/// Spring positions per keyframe.
	curve:    Vec<f64>,
	/// Duration, ms.
	ms:       f64,
	/// Animations started so far.
	anims:    Vec<AnimId>,
}

impl RailMorph {
	/// A morph toward the rail (`collapsed`) or back to the sidebar.
	pub fn new(collapsed: bool) -> Self {
		let (curve, ms) = rail_curve();
		Self { path: RailPath { collapsed }, curve, ms, anims: Vec::new() }
	}

	/// Animates `node` through `f(x)` for each spring position `x`.
	pub fn run<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId, f: impl Fn(f64) -> Frame) {
		if ui.reduced_motion {
			return;
		}
		let keys = frames(self.curve.iter().map(|&x| f(x)));
		self
			.anims
			.push(ui.animate(node, keys, timing(self.ms, TimingFunction::Linear, Fill::None)));
	}

	/// Springs `node`'s `width` from `from` to `to` px (the sidebar's host).
	pub fn width<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId, from: f32, to: f32) {
		self.run(ui, node, |x| Frame::new().set(Property::Width, px(lerp(from, to, x))));
	}

	/// Springs `node`'s `left` from `from` to `to` px (a follower such as
	/// the panel, in lockstep with [`Self::width`]).
	pub fn left<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId, from: f32, to: f32) {
		self.run(ui, node, |x| Frame::new().set(Property::Left, px(lerp(from, to, x))));
	}

	/// The sidebar's body leaves (or arrives): fades with
	/// [`RailPath::side_in`] and slides toward the rail, offset by
	/// `(dx, dy)` from its resting place (where it was when it moved).
	pub fn body<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId, (dx, dy): (f64, f64)) {
		let p = self.path;
		self.run(ui, node, |x| {
			Frame::new()
				.set(Property::Opacity, format!("{:.3}", p.side_in(x)))
				.set(Property::Transform, translate(dx - RAIL_SLIDE * ramp(p.r(x), 0.0, 0.5), dy))
		});
	}

	/// Fades `node` out with the sidebar (in when expanding).
	pub fn fade<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId) {
		let p = self.path;
		self.run(ui, node, |x| Frame::new().set(Property::Opacity, format!("{:.3}", p.side_in(x))));
	}

	/// Pops a rail pip in (out when expanding).
	pub fn pip<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId) {
		let p = self.path;
		self.run(ui, node, |x| {
			let o = p.rail_in(x);
			Frame::new()
				.set(Property::Opacity, format!("{o:.3}"))
				.set(Property::Transform, format!("scale({:.3})", 0.6 + 0.4 * o))
		});
	}

	/// The foot's rail button takes over from the foot's leading icon: it
	/// starts `(dx, dy)` from its resting place (on the icon) and fades in
	/// as it moves home.
	pub fn handover<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId, (dx, dy): (f64, f64)) {
		let p = self.path;
		self.run(ui, node, |x| {
			let t = 1.0 - p.r(x);
			Frame::new()
				.set(Property::Opacity, format!("{:.3}", ramp(p.r(x), 0.0, 0.3)))
				.set(Property::Transform, translate(dx * t, dy * t))
		});
	}

	/// Starts the end timer (`done` runs when every part rests) and hands
	/// back the running morph.
	pub fn start<A: 'static>(self, ui: &mut Ui<A>, done: impl FnOnce(&mut A) + 'static) -> MorphRun {
		let timer = ui.after(if ui.reduced_motion { 0.0 } else { self.ms }, done);
		MorphRun { anims: self.anims, timer: Some(timer) }
	}
}

/// A started [`RailMorph`]: its animations and end timer.
#[derive(Debug, Default)]
pub struct MorphRun {
	/// The parts' animations.
	anims: Vec<AnimId>,
	/// The end timer.
	timer: Option<TimerId>,
}

impl MorphRun {
	/// Cancels the morph: its parts jump to their resting layout and its end
	/// callback never runs. No-op once it finished.
	pub fn cancel<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for id in self.anims.drain(..) {
			ui.anim_cancel(id);
		}
		if let Some(t) = self.timer.take() {
			ui.cancel_timer(t);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn spring_settles_near_target_and_ends_exactly_on_it() {
		let (frames, ms) =
			spring_frames(190.0, 15.5, |x, _, _| Frame::new().set(Property::Opacity, format!("{x}")));
		// SAMPLE_HZ samples plus the forced final frame.
		#[expect(clippy::cast_precision_loss, reason = "frame counts are small")]
		let expected = (frames.len() - 1) as f64 * 1000.0 / SAMPLE_HZ;
		assert!((ms - expected).abs() < 0.5, "{ms} vs {expected}");
		assert!(ms < 2400.0, "an underdamped 190/15.5 spring settles well before the cap");
		assert_eq!(frames.last().unwrap().props[0].1, "1");
	}

	/// The (transform, clip-path) texts of [`reveal_frame`].
	fn reveal_text(l: Rect, v: Rect, pin: (Pin, Pin)) -> (String, String) {
		let spec = KeyframeSpec::from(reveal_frame(l, v, pin, 0.0));
		(spec.props[0].1.clone(), spec.props[1].1.clone())
	}

	#[test]
	fn reveal_pins_content_to_the_chosen_edge_and_crops_to_the_rectangle() {
		let box_ = Rect::new(100.0, 0.0, 400.0, 300.0);
		// Riding in from the right edge, pinned to the moving left edge: the
		// content starts one box width right, cropped to nothing.
		let entering = Rect::new(500.0, 0.0, 0.0, 300.0);
		assert_eq!(
			reveal_text(box_, entering, (Pin::Start, Pin::Start)),
			(
				String::from("translate(400.00px,0.00px)"),
				String::from("inset(0.00px 400.00px 0.00px 0.00px round 0.00px)"),
			)
		);
		// Giving way to the right, pinned to the edge that stays put: not
		// moved, cropped on the right.
		let half = Rect::new(100.0, 0.0, 200.0, 300.0);
		assert_eq!(
			reveal_text(box_, half, (Pin::Start, Pin::Start)),
			(
				String::from("translate(0.00px,0.00px)"),
				String::from("inset(0.00px 200.00px 0.00px 0.00px round 0.00px)"),
			)
		);
		// The same span pinned to its right edge: the box shifts left so its
		// right half shows.
		assert_eq!(
			reveal_text(box_, half, (Pin::End, Pin::Start)),
			(
				String::from("translate(-200.00px,0.00px)"),
				String::from("inset(0.00px 0.00px 0.00px 200.00px round 0.00px)"),
			)
		);
	}

	#[test]
	fn stiff_underdamped_spring_overshoots_before_settling() {
		let mut s = Spring::default();
		let mut peak = 0.0_f64;
		for _ in 0..120 {
			s.step(1.0, 190.0, 15.5, 1.0 / 60.0);
			peak = peak.max(s.x);
		}
		assert!(peak > 1.05, "peak {peak}");
		assert!((s.x - 1.0).abs() < 0.01);
	}

	#[test]
	fn opening_droplet_top_edge_leads_overshoots_and_lands_on_target() {
		let from =
			DropRect { left: 100.0, top: 400.0, width: 200.0, height: 160.0, r: 12.0 };
		let to = DropRect { left: 40.0, top: 14.0, width: 820.0, height: 772.0, r: 22.0 };
		let (samples, ms) = droplet(from, to, true);
		assert_eq!(samples.first(), Some(&from));
		assert_eq!(samples.last(), Some(&to));
		#[expect(clippy::cast_precision_loss, reason = "sample counts are small")]
		let expected = (samples.len() - 1) as f64 * 1000.0 / SAMPLE_HZ;
		assert!((ms - expected).abs() <= 1.0, "{ms} vs {expected}");
		// 100 ms in, the top edge (240/18.5) has covered more of its way up
		// than the bottom edge (105/12.2) of its way down.
		let s = samples[12];
		let top = (from.top - s.top) / (from.top - to.top);
		let bottom = (s.top + s.height - (from.top + from.height))
			/ (to.top + to.height - (from.top + from.height));
		assert!(top > bottom + 0.1, "top {top} vs bottom {bottom}");
		let peak = samples.iter().map(|s| s.top).fold(f64::INFINITY, f64::min);
		assert!(peak < to.top - 1.0, "the top edge overshoots past {}: {peak}", to.top);
	}

	#[test]
	fn droplet_frames_round_to_tenths_but_print_the_target_exactly() {
		let mid = DropRect { left: 0.25, top: -0.04, width: 8.0, height: 9.96, r: 1.0 };
		let to = DropRect { left: 0.25, top: 14.125, width: 820.0, height: 0.0, r: 22.0 };
		let keys: Vec<KeyframeSpec> = droplet_frames(&[mid, to])
			.into_iter()
			.map(Into::into)
			.collect();
		let values = |i: usize| {
			keys[i]
				.props
				.iter()
				.map(|(_, v)| v.clone())
				.collect::<Vec<_>>()
		};
		assert_eq!(values(0), ["0.3px", "-0.0px", "8.0px", "10.0px", "1.0px"]);
		assert_eq!(values(1), ["0.25px", "14.125px", "820px", "0px", "22px"]);
	}

	#[test]
	fn reduced_spring_evaluates_the_final_clock_and_stateful_builder() {
		let mut ui = Ui::<()>::new();
		let node = ui.create(stencil_ui::Tag::Div);
		ui.reduced_motion = true;
		let mut secondary = Spring::default();
		let mut previous = 0.0;
		let mut final_position = 0.0;
		let animation = spring_animate(&mut ui, node, 190.0, 15.5, Fill::Both, |x, _, t| {
			secondary.step(1.0, 320.0, 22.0, t - previous);
			previous = t;
			final_position = x;
			Frame::new().set(Property::Opacity, (t / 0.09).min(1.0).to_string())
		});
		assert_eq!(ui.anim_duration(animation), Some(0.0));
		assert_eq!(final_position, 1.0);
		assert!(previous > 0.09, "the final clock, not t=0, must drive dependent tracks");
		assert!((secondary.x - 1.0).abs() < 0.0015);
	}

	#[test]
	fn slow_spring_hits_the_time_cap() {
		let (_, ms) = spring_frames(1.0, 0.5, |_, _, _| Frame::new());
		assert!(ms > 2400.0 && ms < 2440.0, "{ms}");
	}
}
