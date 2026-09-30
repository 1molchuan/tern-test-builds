//! The client-side frame of a window that draws its own decorations (the
//! compositor granted no server-side ones and its chrome is not
//! [`Chrome::None`](crate::Chrome::None)), after GTK and libadwaita.
//!
//! While the window floats (not maximized, full screen or tiled) its
//! corners are rounded by [`RADIUS`] (the app clips its content to them,
//! `Host::window_radius`) and a drop shadow surrounds it: libadwaita's
//! window shadow, lighter while the window is inactive, drawn on the CPU
//! into shared-memory buffers on four subsurfaces placed below the window.
//! The strips (top and bottom across the full width, left and right
//! between them) keep the buffers proportional to the perimeter; they are
//! redrawn only when the size, scale or activation changes. Their input
//! regions are GTK's resize handles: a [`HANDLE`]-wide band outside the
//! edges whose ends ([`CORNER`] along each edge) resize diagonally. The
//! shadow lies outside the window geometry (`xdg_surface.set_window_geometry`
//! covers the content only), so the compositor snaps and tiles the content.

use std::cell::{Cell, RefCell};

use stencil_color::Rgba8;
use wayland_client::{
	QueueHandle,
	protocol::{
		wl_buffer::WlBuffer, wl_region::WlRegion, wl_subsurface::WlSubsurface, wl_surface::WlSurface,
	},
};
use wayland_protocols::{
	wp::viewporter::client::wp_viewport::WpViewport, xdg::shell::client::xdg_toplevel::ResizeEdge,
};

use super::{dispatch::State, shared::Shared};
use crate::{Point, Size};

/// Corner radius of a floating window in points: libadwaita's
/// `--window-radius`.
pub const RADIUS: f64 = 15.0;
/// How far the shadow reaches past the window's edges in points: the
/// spread plus the blur of libadwaita's largest window shadow.
const EXTENT: i32 = 19;
/// Width of the resize band outside the window's edges in points (GTK's
/// `RESIZE_HANDLE_SIZE`).
const HANDLE: f64 = 12.0;
/// How far a corner's diagonal resize reaches along each edge in points
/// (GTK's `RESIZE_HANDLE_CORNER_SIZE`).
const CORNER: f64 = 24.0;

/// One CSS `box-shadow` of the window (black, no offset), in points.
struct Layer {
	/// Blur radius (a Gaussian of half this deviation).
	blur:   f64,
	/// Spread.
	spread: f64,
	/// Opacity of the black.
	alpha:  f64,
}

/// libadwaita's `window.csd` shadows.
const ACTIVE: [Layer; 3] = [
	Layer { blur: 14.0, spread: 5.0, alpha: 0.15 },
	Layer { blur: 5.0, spread: 2.0, alpha: 0.10 },
	Layer { blur: 0.0, spread: 1.0, alpha: 0.05 },
];
/// libadwaita's `window.csd:backdrop` shadows (an inactive window).
const BACKDROP: [Layer; 2] = [Layer { blur: 10.0, spread: 5.0, alpha: 0.08 }, Layer {
	blur:   0.0,
	spread: 1.0,
	alpha:  0.05,
}];

/// The user data of a strip's surface: its window and which strip.
#[derive(Clone, Copy, Debug)]
pub struct StripOf {
	/// The window's id.
	pub window: u64,
	/// Index into the frame's strips.
	pub strip:  usize,
}

/// What the frame shows: redrawn when it changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
	/// Content size in whole points.
	pub size:      (i32, i32),
	/// Device pixels per point.
	pub scale:     f64,
	/// The window is active (the compositor's `activated` state).
	pub active:    bool,
	/// The window can be resized (its resize handles take input).
	pub resizable: bool,
}

/// One subsurface of the frame.
struct Strip {
	/// Its surface.
	surface:    WlSurface,
	/// Its role, below the window.
	subsurface: WlSubsurface,
	/// Buffer-to-surface scaling for fractional scales.
	viewport:   Option<WpViewport>,
}

/// The shadow and resize handles around a client-decorated window.
pub struct Frame {
	/// Top, bottom, left and right.
	strips:  [Strip; 4],
	/// The buffers attached, one per strip (the compositor may read them
	/// until replaced).
	buffers: RefCell<[Option<WlBuffer>; 4]>,
	/// What was drawn last (`None`: hidden).
	drawn:   Cell<Option<Look>>,
}

impl Frame {
	/// The frame of window `window` (`parent` its surface); `None` without
	/// `wl_subcompositor` or `wl_shm`.
	pub fn new(shared: &Shared, parent: &WlSurface, window: u64) -> Option<Self> {
		let globals = &shared.globals;
		let subcompositor = globals.subcompositor.as_ref()?;
		globals.shm.as_ref()?;
		let qh: &QueueHandle<State> = &shared.qh;
		let strips = std::array::from_fn(|strip| {
			let surface = globals
				.compositor
				.create_surface(qh, StripOf { window, strip });
			let subsurface = subcompositor.get_subsurface(&surface, parent, qh, ());
			subsurface.place_below(parent);
			let viewport = globals
				.viewporter
				.as_ref()
				.map(|viewporter| viewporter.get_viewport(&surface, qh, ()));
			Strip { surface, subsurface, viewport }
		});
		Some(Self { strips, buffers: RefCell::new([None, None, None, None]), drawn: Cell::new(None) })
	}

	/// Shows the frame as `look`, or hides it (`None`). Returns whether
	/// anything changed; the change applies with the window's next commit
	/// (the strips are synchronized subsurfaces).
	pub fn sync(&self, shared: &Shared, look: Option<Look>) -> bool {
		if self.drawn.replace(look) == look {
			return false;
		}
		let mut buffers = self.buffers.borrow_mut();
		let Some(look) = look else {
			for (strip, buffer) in self.strips.iter().zip(buffers.iter_mut()) {
				strip.surface.attach(None, 0, 0);
				strip.surface.commit();
				if let Some(buffer) = buffer.take() {
					buffer.destroy();
				}
			}
			return true;
		};
		let (width, height) = look.size;
		let rects = strips(width, height);
		for ((strip, buffer), (index, rect)) in self
			.strips
			.iter()
			.zip(buffers.iter_mut())
			.zip(rects.into_iter().enumerate())
		{
			let [x, y, w, h] = rect;
			let drawn = (w > 0 && h > 0).then(|| draw(shared, look, rect)).flatten();
			let Some((new, px)) = drawn else {
				strip.surface.attach(None, 0, 0);
				strip.surface.commit();
				if let Some(old) = buffer.take() {
					old.destroy();
				}
				continue;
			};
			strip.subsurface.set_position(x, y);
			match &strip.viewport {
				Some(viewport) => viewport.set_destination(w, h),
				None => strip
					.surface
					.set_buffer_scale(look.scale.round().max(1.0) as i32),
			}
			strip.surface.attach(Some(&new), 0, 0);
			strip.surface.damage_buffer(0, 0, px.0, px.1);
			let region = shared.globals.compositor.create_region(&shared.qh, ());
			if look.resizable {
				handles(&region, index, width, height, [x, y]);
			}
			strip.surface.set_input_region(Some(&region));
			region.destroy();
			strip.surface.commit();
			if let Some(old) = buffer.replace(new) {
				old.destroy();
			}
		}
		true
	}

	/// Where strip `index` sits relative to the window's content (points),
	/// for the pointer over it.
	pub fn origin(&self, index: usize) -> Option<Point> {
		let look = self.drawn.get()?;
		let [x, y, ..] = strips(look.size.0, look.size.1).get(index).copied()?;
		Some(Point { x: f64::from(x), y: f64::from(y) })
	}

	/// Destroys the strips (before the window's surface).
	pub fn destroy(&self) {
		for buffer in self.buffers.borrow_mut().iter_mut() {
			if let Some(buffer) = buffer.take() {
				buffer.destroy();
			}
		}
		for strip in &self.strips {
			if let Some(viewport) = &strip.viewport {
				viewport.destroy();
			}
			strip.subsurface.destroy();
			strip.surface.destroy();
		}
	}
}

/// The strips' rects `[x, y, width, height]` around a `width` × `height`
/// window (points, relative to its content): top and bottom span the
/// shadow's full width and reach into the rounded corners, left and right
/// fill between them.
fn strips(width: i32, height: i32) -> [[i32; 4]; 4] {
	let r = corner_radius(width, height).ceil() as i32;
	let side = (height - 2 * r).max(0);
	[
		[-EXTENT, -EXTENT, width + 2 * EXTENT, EXTENT + r],
		[-EXTENT, height - r, width + 2 * EXTENT, EXTENT + r],
		[-EXTENT, r, EXTENT, side],
		[width, r, EXTENT, side],
	]
}

/// [`RADIUS`], limited to half the window's smaller side.
fn corner_radius(width: i32, height: i32) -> f64 {
	RADIUS.min(f64::from(width.min(height).max(0)) / 2.0)
}

/// Adds strip `index`'s share of the resize handles to `region`: the band
/// [`HANDLE`] wide around the window, less the window, in the strip's
/// coordinates (the strip at `origin`).
fn handles(region: &WlRegion, index: usize, width: i32, height: i32, [x, y]: [i32; 2]) {
	let band = HANDLE as i32;
	let [_, _, w, h] = strips(width, height)[index];
	let (left, top) = ((-band).max(x), (-band).max(y));
	let (right, bottom) = ((width + band).min(x + w), (height + band).min(y + h));
	if right <= left || bottom <= top {
		return;
	}
	region.add(left - x, top - y, right - left, bottom - top);
	region.subtract(-x, -y, width, height);
}

/// Strip `rect` of the frame drawn for `look` into a new buffer, with its
/// size in pixels; `None` when the buffer cannot be made.
fn draw(shared: &Shared, look: Look, rect: [i32; 4]) -> Option<(WlBuffer, (i32, i32))> {
	let [x, y, w, h] = rect;
	let scale = if shared.globals.viewporter.is_some() {
		look.scale
	} else {
		look.scale.round().max(1.0)
	};
	let (pw, ph) = ((f64::from(w) * scale).ceil() as u32, (f64::from(h) * scale).ceil() as u32);
	let (sx, sy) = (f64::from(w) / f64::from(pw), f64::from(h) / f64::from(ph));
	let (width, height) = (f64::from(look.size.0), f64::from(look.size.1));
	let radius = corner_radius(look.size.0, look.size.1);
	let layers: &[Layer] = if look.active { &ACTIVE } else { &BACKDROP };
	let pixel = sx.max(sy);
	let mut pixels = Vec::with_capacity(pw as usize * ph as usize);
	for row in 0..ph {
		let py = f64::from(y) + (f64::from(row) + 0.5) * sy;
		for col in 0..pw {
			let px = f64::from(x) + (f64::from(col) + 0.5) * sx;
			let d = rounded_distance(Point { x: px, y: py }, width, height, radius);
			let alpha = shadow(layers, d, pixel);
			pixels.push(Rgba8([0, 0, 0, (alpha * 255.0).round() as u8]));
		}
	}
	let buffer = shared.shm_buffer(pw, ph, &pixels)?;
	Some((buffer, (pw as i32, ph as i32)))
}

/// Signed distance from `p` to the `width` × `height` rect at the origin
/// with corners rounded by `radius` (negative inside).
fn rounded_distance(p: Point, width: f64, height: f64, radius: f64) -> f64 {
	let (hw, hh) = (width / 2.0, height / 2.0);
	let qx = (p.x - hw).abs() - (hw - radius);
	let qy = (p.y - hh).abs() - (hh - radius);
	let outside = qx.max(0.0).hypot(qy.max(0.0));
	outside + qx.max(qy).min(0.0) - radius
}

/// Opacity of the shadow `layers` at distance `d` (points) outside the
/// window, where a device pixel spans `pixel` points: the window covers
/// what lies inside (anti-aliased over one pixel), as CSS clips an outer
/// `box-shadow` to outside the border box.
fn shadow(layers: &[Layer], d: f64, pixel: f64) -> f64 {
	let outside = (d / pixel + 0.5).clamp(0.0, 1.0);
	if outside == 0.0 {
		return 0.0;
	}
	let clear = layers.iter().fold(1.0, |clear, layer| {
		let coverage = if layer.blur > 0.0 {
			let sigma = layer.blur / 2.0;
			0.5 * erfc((d - layer.spread) / (sigma * std::f64::consts::SQRT_2))
		} else {
			((layer.spread - d) / pixel + 0.5).clamp(0.0, 1.0)
		};
		clear * layer.alpha.mul_add(-coverage, 1.0)
	});
	outside * (1.0 - clear)
}

/// The complementary error function (Abramowitz and Stegun 7.1.26,
/// absolute error below 1.5e-7).
fn erfc(x: f64) -> f64 {
	let z = x.abs();
	let t = 1.0 / 0.327_591_1f64.mul_add(z, 1.0);
	let poly = t
		* (0.254_829_592
			+ t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
	let value = poly * (-z * z).exp();
	if x >= 0.0 { value } else { 2.0 - value }
}

/// The resize edge at `pos` (points relative to the content) of a framed
/// window of `size`: in the band outside its edges, where the ends near
/// the corners resize diagonally, and in the corners the rounding cuts off
/// the content.
pub fn edge(pos: Point, size: Size) -> Option<ResizeEdge> {
	let (x, y, w, h) = (pos.x, pos.y, size.width, size.height);
	if x < -HANDLE || y < -HANDLE || x > w + HANDLE || y > h + HANDLE {
		return None;
	}
	let corner = CORNER.max(RADIUS);
	let (near_left, near_right) = (x < corner, x > w - corner);
	let (near_top, near_bottom) = (y < corner, y > h - corner);
	let side = |low: bool, high: bool, before: ResizeEdge, after: ResizeEdge, plain: ResizeEdge| {
		if low {
			before
		} else if high {
			after
		} else {
			plain
		}
	};
	let edge = if x < 0.0 {
		side(near_top, near_bottom, ResizeEdge::TopLeft, ResizeEdge::BottomLeft, ResizeEdge::Left)
	} else if x > w {
		side(near_top, near_bottom, ResizeEdge::TopRight, ResizeEdge::BottomRight, ResizeEdge::Right)
	} else if y < 0.0 {
		side(near_left, near_right, ResizeEdge::TopLeft, ResizeEdge::TopRight, ResizeEdge::Top)
	} else if y > h {
		side(
			near_left,
			near_right,
			ResizeEdge::BottomLeft,
			ResizeEdge::BottomRight,
			ResizeEdge::Bottom,
		)
	} else {
		let radius = RADIUS.min(w.min(h) / 2.0);
		if rounded_distance(pos, w, h, radius) <= 0.0 {
			return None;
		}
		match (x < w / 2.0, y < h / 2.0) {
			(true, true) => ResizeEdge::TopLeft,
			(false, true) => ResizeEdge::TopRight,
			(true, false) => ResizeEdge::BottomLeft,
			(false, false) => ResizeEdge::BottomRight,
		}
	};
	Some(edge)
}

/// A `width` × `height` rect at the origin with corners rounded by
/// `radius`, as rects `[x, y, width, height]`: the middle band, then one
/// row of 1-px slices per corner row, each inset to the circle (so blur
/// does not bleed out of the rounded corners).
/// The radius is limited to half the smaller side; an empty size gives no
/// rects, a zero radius the one rect.
pub fn rounded_slices(width: i32, height: i32, radius: i32) -> Vec<[i32; 4]> {
	if width <= 0 || height <= 0 {
		return Vec::new();
	}
	let radius = radius.clamp(0, width.min(height) / 2);
	let mut slices = Vec::with_capacity(1 + 2 * radius as usize);
	if height > 2 * radius {
		slices.push([0, radius, width, height - 2 * radius]);
	}
	let r = f64::from(radius);
	for row in 0..radius {
		let dy = f64::from(radius - row) - 0.5;
		let dx = dy.mul_add(-dy, r * r).max(0.0).sqrt();
		let inset = (r - (dx + 0.5).round()).max(0.0) as i32;
		let span = width - 2 * inset;
		if span <= 0 {
			continue;
		}
		slices.push([inset, row, span, 1]);
		slices.push([inset, height - 1 - row, span, 1]);
	}
	slices
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The area the slices cover (they must not overlap).
	fn area(slices: &[[i32; 4]]) -> i32 {
		slices.iter().map(|[_, _, w, h]| w * h).sum()
	}

	#[test]
	fn square_corners_are_one_rect() {
		assert_eq!(rounded_slices(300, 200, 0), vec![[0, 0, 300, 200]]);
		assert!(rounded_slices(0, 200, 15).is_empty());
		assert!(rounded_slices(300, -1, 15).is_empty());
	}

	#[test]
	fn rounded_corners_are_carved_row_by_row() {
		let slices = rounded_slices(300, 200, 15);
		assert_eq!(slices[0], [0, 15, 300, 170], "the middle band spans the width");
		assert_eq!(slices.len(), 1 + 2 * 15);
		let top = slices[1];
		assert_eq!((top[1], top[3]), (0, 1), "the first corner row is one pixel high");
		assert!(top[0] > 0 && top[0] + top[2] == 300 - top[0], "each row is inset symmetrically");
		let last = slices[slices.len() - 2];
		assert_eq!(last[0], 0, "the row next to the band reaches the edge");
		assert!(area(&slices) < 300 * 200, "the corners are carved out");
		let bottom = slices[2];
		assert_eq!(bottom[1], 199, "bottom rows mirror the top ones");
		assert_eq!(bottom[0], top[0]);
	}

	#[test]
	fn a_radius_past_half_the_size_is_limited() {
		let slices = rounded_slices(40, 20, 50);
		assert!(
			slices
				.iter()
				.all(|&[x, y, w, h]| { x >= 0 && y >= 0 && w > 0 && h == 1 && x + w <= 40 && y < 20 })
		);
		assert_eq!(slices.len(), 20, "one slice per row: the corners meet in the middle");
		assert!(slices.iter().any(|&[_, y, ..]| y == 9) && slices.iter().any(|&[_, y, ..]| y == 10));
	}

	#[test]
	fn the_shadow_fades_out_and_stays_outside_the_window() {
		assert_eq!(shadow(&ACTIVE, -3.0, 1.0), 0.0, "nothing under the window");
		let near = shadow(&ACTIVE, 1.0, 1.0);
		let far = shadow(&ACTIVE, f64::from(EXTENT), 1.0);
		assert!(near > 0.1 && near < 0.35, "{near}");
		assert!(far < 0.01, "{far}");
		assert!(shadow(&BACKDROP, 4.0, 1.0) < shadow(&ACTIVE, 4.0, 1.0), "inactive is lighter");
	}

	#[test]
	fn handles_resize_outside_the_edges_and_in_cut_corners() {
		let size = Size { width: 800.0, height: 600.0 };
		let at = |x, y| edge(Point { x, y }, size);
		assert_eq!(at(-5.0, 300.0), Some(ResizeEdge::Left));
		assert_eq!(at(-5.0, 10.0), Some(ResizeEdge::TopLeft));
		assert_eq!(at(20.0, -5.0), Some(ResizeEdge::TopLeft), "corners reach along the edges");
		assert_eq!(at(400.0, 605.0), Some(ResizeEdge::Bottom));
		assert_eq!(at(1.0, 1.0), Some(ResizeEdge::TopLeft), "cut off by the rounding");
		assert_eq!(at(10.0, 10.0), None, "inside the rounded corner");
		assert_eq!(at(400.0, 300.0), None);
		assert_eq!(at(-13.0, 300.0), None, "past the band");
	}
}
