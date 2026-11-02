//! A screen block's canvas: the shared display's frame and its pointer,
//! drawn by a painter from what the view last received ([`Scene`]).

use std::{cell::RefCell, rc::Rc};

use stencil_ui::{
	ImageKey, PaintCx, Painted,
	gfx::{Radii, Rect, Sampling},
};

/// The pointer's shape, uploaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
	/// Its image (premultiplied RGBA).
	pub key:     ImageKey,
	/// Its size in display px.
	pub size:    [u32; 2],
	/// The point of it at the pointer's position, in its own px.
	pub hotspot: [u32; 2],
}

/// What the canvas draws: kept by the view, read by its painter.
#[derive(Clone, Debug, Default)]
pub struct Scene {
	/// The frame (premultiplied RGBA), once one arrived.
	pub image:   Option<ImageKey>,
	/// The frame's size in its own px.
	pub frame:   [u32; 2],
	/// The shared display's size in px (what pointer positions speak).
	pub display: [u32; 2],
	/// One frame px per device px (in a scroller), else fitted.
	pub actual:  bool,
	/// The pointer's shape; `None`: the frames draw it, or it is hidden.
	pub shape:   Option<Shape>,
	/// Where the host's pointer is, in display px.
	pub at:      Option<[f32; 2]>,
	/// Where the local pointer is over the frame while it drives the host's
	/// (control on), in canvas px: the pointer draws there, without the
	/// link's delay.
	pub local:   Option<[f32; 2]>,
}

/// Where the frame goes in a `size` (CSS px) canvas: 1:1 device px at the
/// top left (`actual`, `scale` device px per CSS px), else the largest
/// rectangle of the frame's aspect, centered (letterboxed). Empty without a
/// frame or a canvas.
pub fn placement(size: [f32; 2], frame: [u32; 2], actual: bool, scale: f32) -> Rect {
	#[expect(clippy::cast_precision_loss, reason = "display sizes are far below 2^24")]
	let (fw, fh) = (frame[0] as f32, frame[1] as f32);
	if fw <= 0.0 || fh <= 0.0 || size[0] <= 0.0 || size[1] <= 0.0 {
		return Rect::default();
	}
	if actual {
		let scale = scale.max(f32::EPSILON);
		return Rect::new(0.0, 0.0, fw / scale, fh / scale);
	}
	let k = (size[0] / fw).min(size[1] / fh);
	let (w, h) = (fw * k, fh * k);
	Rect::new((size[0] - w) / 2.0, (size[1] - h) / 2.0, w, h)
}

/// A canvas showing the scene its view shares.
pub struct Canvas(pub Rc<RefCell<Scene>>);

impl Painted for Canvas {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let s = self.0.borrow();
		let Some(image) = s.image.and_then(|key| cx.image(key)) else {
			return;
		};
		let place = placement([cx.content.w, cx.content.h], s.frame, s.actual, cx.scale);
		let rect = place.translate(cx.content.x, cx.content.y);
		let sampling = if s.actual {
			Sampling::Nearest
		} else {
			Sampling::Linear
		};
		cx.scene.image(rect, Radii::ZERO, image, 1.0, sampling);
		let Some(shape) = s.shape else {
			return;
		};
		let Some(cursor) = cx.image(shape.key) else {
			return;
		};
		if s.display[0] == 0 {
			return;
		}
		// Canvas px per display px.
		#[expect(clippy::cast_precision_loss, reason = "display sizes are far below 2^24")]
		let per = rect.w / s.display[0] as f32;
		let at = match (s.local, s.at) {
			(Some([x, y]), _) => [cx.content.x + x, cx.content.y + y],
			(None, Some([x, y])) => [rect.x + x * per, rect.y + y * per],
			(None, None) => return,
		};
		#[expect(clippy::cast_precision_loss, reason = "cursor images are small")]
		let [w, h, hx, hy] =
			[shape.size[0], shape.size[1], shape.hotspot[0], shape.hotspot[1]].map(|v| v as f32 * per);
		let pointer = Rect::new(at[0] - hx, at[1] - hy, w, h);
		cx.scene
			.image(pointer, Radii::ZERO, cursor, 1.0, Sampling::Linear);
	}

	/// The pointer may hang past the canvas's edges.
	fn ink(&self, _border_box: Rect) -> Option<Rect> {
		None
	}
}

#[cfg(test)]
mod tests {
	use super::placement;

	#[test]
	fn a_fitted_frame_is_letterboxed_and_an_actual_one_keeps_device_pixels() {
		// A 16:10 frame in a wide canvas: full height, centered.
		let fit = placement([1000.0, 400.0], [1280, 800], false, 2.0);
		assert_eq!((fit.x, fit.y, fit.w, fit.h), (180.0, 0.0, 640.0, 400.0));
		// …and in a tall one: full width, centered, scaled up when smaller.
		let tall = placement([640.0, 1000.0], [320, 200], false, 1.0);
		assert_eq!((tall.x, tall.y, tall.w, tall.h), (0.0, 300.0, 640.0, 400.0));
		// At actual size one frame px is one device px, from the top left.
		let actual = placement([100.0, 100.0], [1280, 800], true, 2.0);
		assert_eq!((actual.x, actual.y, actual.w, actual.h), (0.0, 0.0, 640.0, 400.0));
		assert_eq!(placement([0.0, 100.0], [1280, 800], false, 1.0).w, 0.0, "no canvas yet");
	}
}
