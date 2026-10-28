//! The device's back camera as a stream of square frames, for reading codes
//! held up to it (the in-app QR scanner).
//!
//! [`open`] starts the camera and hands each frame it keeps up with to a
//! [`Sink`] on a thread of the camera's: the center square of the sensor's
//! picture turned upright, as luma (to decode) and premultiplied RGBA (to
//! show). Frames the sink is too slow for are skipped, never queued.
//! Dropping the [`Camera`] stops it.
//!
//! Android (`camera2`) and iOS (`AVFoundation`) ask the user first
//! ([`access`], [`request_access`]). Elsewhere [`SUPPORTED`] is false and
//! [`open`] fails with [`CameraError::Unsupported`].

use std::fmt;

/// Whether this target has a camera [`open`] can start.
pub const SUPPORTED: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// The longest side a frame is given at: enough for a code across a
/// third of the picture, little enough to convert every frame.
pub const MAX_SIDE: u32 = 720;

/// One upright, square frame.
pub struct Frame {
	/// Its width and height, in pixels.
	pub side: u32,
	/// One byte of luma per pixel, rows `side` bytes apart.
	pub luma: Vec<u8>,
	/// Four bytes of premultiplied, opaque RGBA per pixel, rows `side * 4`
	/// bytes apart.
	pub rgba: Vec<u8>,
}

impl fmt::Debug for Frame {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Frame")
			.field("side", &self.side)
			.finish_non_exhaustive()
	}
}

/// What takes the frames, on a thread of the camera's.
pub type Sink = Box<dyn FnMut(Frame) + Send>;

/// Why the camera did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraError {
	/// This target has no camera support ([`SUPPORTED`]).
	Unsupported,
	/// The user has not let the app use the camera ([`access`]).
	Denied,
	/// The device has no camera.
	NoCamera,
	/// The system failed to start it.
	Failed(String),
}

impl fmt::Display for CameraError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Unsupported => f.write_str("this device's camera is not supported yet"),
			Self::Denied => f.write_str("Tern isn't allowed to use the camera"),
			Self::NoCamera => f.write_str("this device has no camera"),
			Self::Failed(why) => write!(f, "the camera didn't start: {why}"),
		}
	}
}

impl std::error::Error for CameraError {}

/// A running camera; dropping it stops the camera, after which the sink
/// hears no more frames.
pub struct Camera {
	#[allow(dead_code, reason = "held for its Drop")]
	inner: imp::Camera,
}

impl fmt::Debug for Camera {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("Camera")
	}
}

/// Starts the back camera (else the first one), handing its frames to
/// `sink`.
///
/// # Errors
/// [`CameraError::Denied`] without the permission, else when the target has
/// no support, the device no camera, or the system fails to start it.
pub fn open(sink: Sink) -> Result<Camera, CameraError> {
	imp::open(sink).map(|inner| Camera { inner })
}

/// Whether the app may use the camera (never prompts). True where no
/// permission gates it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub const fn access() -> bool {
	imp::access()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn access() -> bool {
	imp::access()
}

/// Asks the user to let the app use the camera; `done` hears the answer on
/// some thread. Answers at once when the app already may, or the system
/// will not ask again.
pub fn request_access(done: Box<dyn FnOnce(bool) + Send>) {
	imp::request_access(done);
}

/// A YUV 4:2:0 picture's planes, as cameras hand them over: chroma at half
/// the resolution in both directions, interleaved or not (`uv_pixel`).
#[cfg_attr(
	not(any(target_os = "android", target_os = "ios")),
	allow(dead_code, reason = "only mobile cameras convert; tested everywhere")
)]
pub(crate) struct Planes<'a> {
	/// The picture's width, in pixels.
	pub width:    u32,
	/// Its height.
	pub height:   u32,
	/// Luma.
	pub y:        &'a [u8],
	/// Bytes between luma rows.
	pub y_row:    usize,
	/// Cb.
	pub u:        &'a [u8],
	/// Cr.
	pub v:        &'a [u8],
	/// Bytes between chroma rows.
	pub uv_row:   usize,
	/// Bytes between chroma samples in a row.
	pub uv_pixel: usize,
}

/// The center square of `planes`, turned clockwise by `rotation` degrees
/// (0, 90, 180 or 270; others count as 0) and scaled to at most `max_side`.
/// Full-range BT.601, as camera YUV is; bytes missing from a plane read as
/// black luma and neutral chroma.
#[cfg_attr(
	not(any(target_os = "android", target_os = "ios")),
	allow(dead_code, reason = "only mobile cameras convert; tested everywhere")
)]
pub(crate) fn square(planes: &Planes<'_>, rotation: u32, max_side: u32) -> Frame {
	let n = planes.width.min(planes.height) as usize;
	let side = n.min(max_side as usize);
	if side == 0 {
		return Frame { side: 0, luma: Vec::new(), rgba: Vec::new() };
	}
	let x0 = (planes.width as usize - n) / 2;
	let y0 = (planes.height as usize - n) / 2;
	let mut luma = Vec::with_capacity(side * side);
	let mut rgba = Vec::with_capacity(side * side * 4);
	for oy in 0..side {
		let b = oy * n / side;
		for ox in 0..side {
			let a = ox * n / side;
			let (u, v) = match rotation {
				90 => (b, n - 1 - a),
				180 => (n - 1 - a, n - 1 - b),
				270 => (n - 1 - b, a),
				_ => (a, b),
			};
			let (sx, sy) = (x0 + u, y0 + v);
			let y = planes.y.get(sy * planes.y_row + sx).copied().unwrap_or(0);
			let c = (sy / 2) * planes.uv_row + (sx / 2) * planes.uv_pixel;
			let cb = planes.u.get(c).copied().unwrap_or(128);
			let cr = planes.v.get(c).copied().unwrap_or(128);
			luma.push(y);
			rgba.extend_from_slice(&rgb(y, cb, cr));
		}
	}
	Frame { side: side as u32, luma, rgba }
}

/// Full-range BT.601 `y`, `cb`, `cr` as opaque RGBA (16.16 fixed point).
fn rgb(y: u8, cb: u8, cr: u8) -> [u8; 4] {
	let y = i32::from(y) << 16;
	let cb = i32::from(cb) - 128;
	let cr = i32::from(cr) - 128;
	let clamp = |v: i32| ((v + (1 << 15)) >> 16).clamp(0, 255) as u8;
	[clamp(y + 91_881 * cr), clamp(y - 22_554 * cb - 46_802 * cr), clamp(y + 116_130 * cb), 255]
}

#[cfg(target_os = "android")]
use crate::android::camera as imp;
#[cfg(target_os = "ios")]
use crate::ios::camera as imp;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod imp {
	use super::{CameraError, Sink};

	/// No camera here.
	pub struct Camera;

	pub fn open(_sink: Sink) -> Result<Camera, CameraError> {
		Err(CameraError::Unsupported)
	}

	pub const fn access() -> bool {
		false
	}

	pub fn request_access(done: Box<dyn FnOnce(bool) + Send>) {
		done(false);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A 4×2 picture whose luma counts up row by row, chroma neutral.
	fn picture(y: &[u8]) -> Planes<'_> {
		Planes {
			width: 4,
			height: 2,
			y,
			y_row: 4,
			u: &[128; 2],
			v: &[128; 2],
			uv_row: 2,
			uv_pixel: 1,
		}
	}

	/// The center square is cropped and turned the way the sensor says,
	/// clockwise: what was the crop's bottom-left ends up top-left at 90°.
	#[test]
	fn the_center_square_turns_clockwise() {
		let y = [0, 1, 2, 3, 4, 5, 6, 7];
		let p = picture(&y);
		assert_eq!(square(&p, 0, 720).luma, [1, 2, 5, 6]);
		assert_eq!(square(&p, 90, 720).luma, [5, 1, 6, 2]);
		assert_eq!(square(&p, 180, 720).luma, [6, 5, 2, 1]);
		assert_eq!(square(&p, 270, 720).luma, [2, 6, 1, 5]);
	}

	/// Big pictures come down to the longest side asked for.
	#[test]
	fn frames_scale_down_to_the_side_asked_for() {
		let y = [0, 1, 2, 3, 4, 5, 6, 7];
		let frame = square(&picture(&y), 0, 1);
		assert_eq!((frame.side, frame.luma.as_slice(), frame.rgba.len()), (1, &[1][..], 4));
	}

	/// Neutral chroma is gray; full-range red and blue land where BT.601
	/// puts them; every pixel is opaque.
	#[test]
	fn yuv_converts_as_full_range_bt601() {
		assert_eq!(rgb(128, 128, 128), [128, 128, 128, 255]);
		assert_eq!(rgb(0, 128, 128), [0, 0, 0, 255]);
		assert_eq!(rgb(255, 128, 128), [255, 255, 255, 255]);
		assert_eq!(rgb(76, 85, 255), [254, 0, 0, 255]);
		assert_eq!(rgb(29, 255, 107), [0, 0, 254, 255]);
	}

	/// Short planes read as black and neutral instead of panicking.
	#[test]
	fn short_planes_read_as_black() {
		let p = Planes {
			width:    2,
			height:   2,
			y:        &[],
			y_row:    2,
			u:        &[],
			v:        &[],
			uv_row:   1,
			uv_pixel: 1,
		};
		assert_eq!(square(&p, 0, 720).rgba, [0, 0, 0, 255].repeat(4));
	}
}
