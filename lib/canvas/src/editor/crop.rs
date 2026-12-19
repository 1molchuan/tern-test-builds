//! Image crop mode, as in tldraw's select tool's crop state.
//!
//! A double click (or tap) on an image, Enter with one image selected or
//! the object menu's Crop enters it ([`begin`]); Escape, Enter, a double
//! click, a click off the image, another tool or a change of selection
//! leaves it ([`end`]). The whole session is one undo step: [`Core::mark`]
//! holds the step open while [`Core::cropping`] is set.
//!
//! In crop mode the image's whole picture shows dimmed around its crop box
//! ([`sync`]). The box's corner and edge handles resize the crop while the
//! picture stays where it is on the page: the shape's box becomes the crop
//! box. A drag on the picture moves it under the box. ⇧ keeps the crop's
//! proportions (and a move to one axis), ⌥ resizes about its center. The
//! crop never leaves the picture and is never smaller than [`MIN_CROP`].
//! Everything happens in the image's own (rotated) coordinates.
//!
//! [`reset`] shows the whole picture again about the same center at the
//! same scale.

use stencil_math::{DAffine2, DVec2};
use stencil_ui::{Cursor, Modifiers};

use super::{Core, tools::select::HANDLE_UV};
use crate::{
	geom::{self, DRect},
	model::{Change, Crop, Id, Image, Kind, Op, Shape},
	overlay::{CropBox, InPlace},
	render::crop_leg,
};

/// The smallest crop box side (page units), as tldraw's `MIN_CROP_SIZE`;
/// smaller pictures crop no smaller than they are.
pub const MIN_CROP: f64 = 8.0;
/// How strongly the picture outside the crop box shows.
pub const DIM: f32 = 0.3;
/// Extra reach around the drawn crop handles (view px), mouse and touch.
const SLOP: f64 = 4.0;
const SLOP_TOUCH: f64 = 10.0;

/// What a press in crop mode took hold of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
	/// A crop handle, by [`HANDLE_UV`] index (corners, then edges).
	Handle(usize),
	/// The picture, to move under the crop box.
	Pan,
}

/// Image shape `id`, its image and its picture's pixel size, when the
/// document holds its pixels.
fn picture(core: &Core, id: Id) -> Option<(&Shape, &Image, DVec2)> {
	let shape = core.doc.shape(id)?;
	let Kind::Image(image) = &shape.kind else {
		return None;
	};
	let asset = core.doc.asset(image.asset)?;
	let natural = DVec2::new(f64::from(asset.width), f64::from(asset.height));
	(natural.x > 0.0 && natural.y > 0.0 && image.w > 0.0 && image.h > 0.0)
		.then_some((shape, image, natural))
}

/// Image shape `id` can be cropped: an unlocked [`picture`], or the locked
/// one the host holds in crop mode ([`begin_held`]).
fn croppable(core: &Core, id: Id) -> Option<(&Shape, &Image, DVec2)> {
	let held = core.crop_held && core.cropping == Some(id);
	picture(core, id).filter(|_| held || !core.locked(id))
}

/// The lone selected image crop mode or [`Command::Crop`](super::Command)
/// works on.
#[must_use]
pub fn selected(core: &Core) -> Option<Id> {
	let [id] = core.selection[..] else {
		return None;
	};
	croppable(core, id).map(|_| id)
}

/// The lone selected image when it is cropped ([`reset`] applies).
#[must_use]
pub fn cropped(core: &Core) -> Option<Id> {
	let id = selected(core)?;
	croppable(core, id)
		.is_some_and(|(_, image, natural)| shown(image, natural) != whole(natural))
		.then_some(id)
}

/// The whole picture as a crop.
const fn whole(natural: DVec2) -> Crop {
	Crop { x: 0.0, y: 0.0, w: natural.x, h: natural.y }
}

/// The part of the picture `image` shows (all of it without a usable crop).
fn shown(image: &Image, natural: DVec2) -> Crop {
	image
		.crop
		.filter(|c| c.w > 0.0 && c.h > 0.0)
		.unwrap_or_else(|| whole(natural))
}

/// The whole picture of `image` in its shape's local coordinates (its box
/// is `(0, 0)`–`(w, h)`).
fn full(image: &Image, natural: DVec2) -> DRect {
	let c = shown(image, natural);
	let s = DVec2::new(image.w / c.w, image.h / c.h);
	DRect::from_origin_size(-DVec2::new(c.x, c.y) * s, (natural * s).into())
}

/// `shape` (an image of `natural` pixels whose whole picture lies at local
/// rect `full`) cropped to local box `b`: the picture stays where it is,
/// the shape's box becomes `b`. A crop of the whole picture is none.
fn framed(shape: &Shape, natural: DVec2, full: DRect, b: DRect) -> Shape {
	let mut out = shape.clone();
	if let Kind::Image(image) = &mut out.kind {
		let s = DVec2::from(full.size()) / natural;
		let at = (b.origin() - full.origin()) / s;
		let size = DVec2::from(b.size()) / s;
		let crop = Crop { x: at.x, y: at.y, w: size.x, h: size.y };
		// Within a thousandth of a pixel of the whole picture: no crop.
		let all = [crop.x, crop.y, crop.w - natural.x, crop.h - natural.y]
			.iter()
			.all(|d| d.abs() < 1e-3);
		image.crop = (!all).then_some(crop);
		image.w = b.w;
		image.h = b.h;
	}
	let shift = DVec2::from_angle(shape.rotation).rotate(b.origin());
	out.x += shift.x;
	out.y += shift.y;
	out
}

/// Enters crop mode on image `id` (selected alone), opening its undo step;
/// whether it could.
pub fn begin(core: &mut Core, id: Id) -> bool {
	croppable(core, id).is_some() && enter(core, id, false)
}

/// [`begin`] for the host, on a picture it may keep locked against the
/// pointer ([`super::Editor::crop`]).
pub fn begin_held(core: &mut Core, id: Id) -> bool {
	picture(core, id).is_some() && enter(core, id, true)
}

/// Enters crop mode on image `id`, `held` by the host.
fn enter(core: &mut Core, id: Id, held: bool) -> bool {
	end(core);
	core.mark();
	core.set_selection(vec![id]);
	core.cropping = Some(id);
	core.crop_held = held;
	true
}

/// Leaves crop mode, sealing its undo step; whether it was on.
pub fn end(core: &mut Core) -> bool {
	if core.cropping.take().is_none() {
		return false;
	}
	core.mark();
	true
}

/// Shows the lone selected image's whole picture about the same center at
/// the same scale, as one undo step; whether it was cropped.
pub fn reset(core: &mut Core) -> bool {
	let Some(id) = cropped(core) else {
		return false;
	};
	let Some((shape, image, natural)) = croppable(core, id) else {
		return false;
	};
	let f = full(image, natural);
	let center = DVec2::new(image.w, image.h) * 0.5;
	let b = DRect::from_center_size(center, f.size());
	let next = framed(shape, natural, b, b);
	core.mark();
	core.commit(Change::from(Op::Put(next)));
	core.mark();
	true
}

/// Moves the cropped image's picture by `delta` page units under its crop
/// box (arrow keys in crop mode); whether crop mode is on.
pub fn nudge(core: &mut Core, delta: DVec2) -> bool {
	let Some(id) = core.cropping else {
		return false;
	};
	let Some((shape, image, natural)) = croppable(core, id) else {
		return false;
	};
	let local = core.doc.transform(id).inverse().transform_vector2(delta);
	let b = DRect::new(0.0, 0.0, image.w, image.h);
	let next = framed(shape, natural, panned(full(image, natural), b, local), b);
	if next != *shape {
		core.commit(Change::from(Op::Put(next)));
	}
	true
}

/// The picture at `full` moved by `d` and held around box `b`.
fn panned(full: DRect, b: DRect, d: DVec2) -> DRect {
	let at = (full.origin() + d)
		.max(b.max() - DVec2::from(full.size()))
		.min(b.origin());
	DRect::from_origin_size(at, full.size())
}

/// Crop box `b` resized inside the picture at `full` by handle `uv` (box
/// coordinates of [`HANDLE_UV`]) dragged to local point `q`: the opposite
/// side stays (with `alt` the center), `shift` keeps the proportions, and
/// no side gets shorter than [`MIN_CROP`] (or the picture).
fn resized(b: DRect, full: DRect, uv: DVec2, q: DVec2, shift: bool, alt: bool) -> DRect {
	let size = DVec2::from(b.size());
	let (lo, hi, c) = (full.origin(), full.max(), b.center());
	let moves = [uv.x != 0.5, uv.y != 0.5];
	let mut want = size;
	let mut room = size;
	let mut floor = size;
	for (i, &moving) in moves.iter().enumerate() {
		floor[i] = MIN_CROP.min(hi[i] - lo[i]);
		let centered = 2.0 * (c[i] - lo[i]).min(hi[i] - c[i]);
		(want[i], room[i]) = match (moving, alt, uv[i] == 1.0) {
			(false, ..) => (size[i], centered),
			(true, true, end) => (2.0 * if end { q[i] - c[i] } else { c[i] - q[i] }, centered),
			(true, false, true) => (q[i] - b.origin()[i], hi[i] - b.origin()[i]),
			(true, false, false) => (b.max()[i] - q[i], b.max()[i] - lo[i]),
		};
	}
	let ext = if shift {
		let k = match moves {
			[true, true] => (want.x / size.x).max(want.y / size.y),
			[true, false] => want.x / size.x,
			_ => want.y / size.y,
		};
		let most = (room.x / size.x).min(room.y / size.y);
		let least = (floor.x / size.x).max(floor.y / size.y);
		size * k.max(least).min(most)
	} else {
		DVec2::new(
			if moves[0] {
				want.x.max(floor.x).min(room.x)
			} else {
				size.x
			},
			if moves[1] {
				want.y.max(floor.y).min(room.y)
			} else {
				size.y
			},
		)
	};
	let mut min = c - ext * 0.5;
	for (i, &moving) in moves.iter().enumerate() {
		if moving && !alt {
			min[i] = if uv[i] == 1.0 {
				b.origin()[i]
			} else {
				b.max()[i] - ext[i]
			};
		}
	}
	// Rounding never takes it past the picture.
	let min = min.max(lo).min(hi - ext);
	DRect::from_origin_size(min, ext.into())
}

/// One drag in crop mode: a handle resizing the crop, or the picture
/// moving under it.
#[derive(Debug)]
pub struct Drag {
	grip:     Grip,
	/// The image as the drag found it.
	original: Shape,
	natural:  DVec2,
	/// Its whole picture, local.
	full:     DRect,
	/// Page → its local coordinates.
	to_local: DAffine2,
	/// The press, local.
	start:    DVec2,
	/// The handle's point minus the press, local.
	grab:     DVec2,
}

impl Drag {
	/// A drag of `grip` pressed at page point `start` on the cropped image.
	#[must_use]
	pub fn new(core: &Core, grip: Grip, start: DVec2) -> Option<Self> {
		let (shape, image, natural) = croppable(core, core.cropping?)?;
		let to_local = core.doc.transform(shape.id).inverse();
		let start = to_local.transform_point2(start);
		let grab = match grip {
			Grip::Handle(i) => HANDLE_UV[i] * DVec2::new(image.w, image.h) - start,
			Grip::Pan => DVec2::ZERO,
		};
		Some(Self {
			grip,
			original: shape.clone(),
			natural,
			full: full(image, natural),
			to_local,
			start,
			grab,
		})
	}

	/// What the drag holds.
	#[must_use]
	pub const fn grip(&self) -> Grip {
		self.grip
	}

	/// The drag at page point `page`.
	pub fn drag(&self, core: &mut Core, page: DVec2, mods: Modifiers) {
		let Kind::Image(image) = &self.original.kind else {
			return;
		};
		let q = self.to_local.transform_point2(page);
		let b = DRect::new(0.0, 0.0, image.w, image.h);
		let next = match self.grip {
			Grip::Handle(i) => {
				let to = resized(b, self.full, HANDLE_UV[i], q + self.grab, mods.shift, mods.alt);
				framed(&self.original, self.natural, self.full, to)
			},
			Grip::Pan => {
				let mut d = q - self.start;
				if mods.shift {
					if d.x.abs() >= d.y.abs() {
						d.y = 0.0;
					} else {
						d.x = 0.0;
					}
				}
				framed(&self.original, self.natural, panned(self.full, b, d), b)
			},
		};
		if core.doc.shape(next.id) != Some(&next) {
			core.commit(Change::from(Op::Put(next)));
		}
	}

	/// Puts the image back as the drag found it (Escape mid-drag): the
	/// session's step stays open, so nothing earlier in it is lost.
	pub fn restore(&self, core: &mut Core) {
		if core.doc.shape(self.original.id) != Some(&self.original) {
			core.commit(Change::from(Op::Put(self.original.clone())));
		}
	}
}

/// The crop box's page corners and whether its handles are touch-sized.
fn crop_box(core: &Core) -> Option<CropBox> {
	let id = core.cropping?;
	let shape = core.doc.shape(id)?;
	let m = core.doc.transform(id);
	let corners = geom::frame(shape).corners().map(|c| m.transform_point2(c));
	Some(CropBox { corners, coarse: core.coarse })
}

/// What a press at view point `v` takes hold of in crop mode: a crop
/// handle (reached from further by touch), else the picture when `v` is
/// over it; `None` off it.
#[must_use]
pub fn grip_at(core: &Core, v: DVec2) -> Option<Grip> {
	let id = core.cropping?;
	let (shape, image, natural) = croppable(core, id)?;
	let crop = crop_box(core)?;
	let view = |p: DVec2| core.camera.to_view(p);
	let corners = crop.corners.map(view);
	let slop = if crop.coarse { SLOP_TOUCH } else { SLOP };
	let leg = crop_leg(crop.coarse);
	let inside = geom::flatten::polygon_contains(&corners, v);
	let short = corners[0]
		.distance(corners[1])
		.min(corners[0].distance(corners[3]));
	// Inside a small box the handles give way to moving the picture.
	let cap = |r: f64| if inside { r.min(short * 0.25) } else { r };
	let corner = (0..4)
		.map(|i| (i, corners[i].distance(v)))
		.filter(|&(_, d)| d <= cap(leg + slop))
		.min_by(|a, b| a.1.total_cmp(&b.1));
	if let Some((i, _)) = corner {
		return Some(Grip::Handle(i));
	}
	let edges = [(0, 1), (1, 2), (2, 3), (3, 0)];
	for (e, (a, b)) in edges.into_iter().enumerate() {
		if geom::flatten::segment_distance(v, corners[a], corners[b]) <= cap(slop) {
			return Some(Grip::Handle(4 + e));
		}
	}
	let m = core.doc.transform(shape.id);
	let picture = full(image, natural)
		.corners()
		.map(|c| view(m.transform_point2(c)));
	geom::flatten::polygon_contains(&picture, v).then_some(Grip::Pan)
}

/// The cursor over `grip`: a resize cursor along its handle's direction,
/// a move cursor over the picture.
#[must_use]
pub fn cursor(core: &Core, grip: Grip) -> Cursor {
	match grip {
		Grip::Pan => Cursor::Move,
		Grip::Handle(i) => {
			let Some(crop) = crop_box(core) else {
				return Cursor::Default;
			};
			let corners = crop.corners.map(|p| core.camera.to_view(p));
			let center = (corners[0] + corners[2]) * 0.5;
			let dir = crate::render::resize_handles(&corners)[i] - center;
			super::tools::select::resize_cursor(dir)
		},
	}
}

/// Brings crop mode's chrome up to date: leaves crop mode when its image
/// went, got locked or is no longer the lone selection; else hides the
/// selection box for the crop box and shows the whole picture dimmed at
/// the image's paint depth. Runs after the selection chrome is set.
pub fn sync(core: &mut Core) {
	if let Some(id) = core.cropping
		&& (core.selection[..] != [id] || croppable(core, id).is_none())
	{
		end(core);
	}
	// Crop mode's own stand-in is the one that stands in for itself.
	core.overlay.inplace.retain(|p| p.of != p.shape.id);
	core.overlay.crop = crop_box(core);
	let Some(id) = core.cropping else {
		return;
	};
	let Some((shape, image, natural)) = croppable(core, id) else {
		return;
	};
	let f = full(image, natural);
	let mut dim = framed(shape, natural, f, f);
	dim.opacity = shape.opacity * DIM;
	core.overlay.selection = None;
	core.overlay.inplace.push(InPlace { of: id, shape: dim });
}

#[cfg(test)]
mod tests {
	use super::*;

	fn close(a: DRect, b: DRect) -> bool {
		[a.x - b.x, a.y - b.y, a.w - b.w, a.h - b.h]
			.iter()
			.all(|d| d.abs() < 1e-9)
	}

	#[test]
	fn a_resize_stops_at_the_picture_and_the_minimum() {
		let full = DRect::new(-50.0, -50.0, 200.0, 200.0);
		let b = DRect::new(0.0, 0.0, 100.0, 100.0);
		let br = DVec2::new(1.0, 1.0);
		let out = resized(b, full, br, DVec2::new(400.0, 120.0), false, false);
		assert!(close(out, DRect::new(0.0, 0.0, 150.0, 120.0)), "{out:?}");
		let out = resized(b, full, br, DVec2::new(-90.0, 3.0), false, false);
		assert!(close(out, DRect::new(0.0, 0.0, MIN_CROP, MIN_CROP)), "{out:?}");
		// The top edge moves only the top.
		let out = resized(b, full, DVec2::new(0.5, 0.0), DVec2::new(30.0, -80.0), false, false);
		assert!(close(out, DRect::new(0.0, -50.0, 100.0, 150.0)), "{out:?}");
	}

	#[test]
	fn shift_keeps_the_proportions_within_the_picture() {
		let full = DRect::new(-50.0, -10.0, 300.0, 70.0);
		let b = DRect::new(0.0, 0.0, 100.0, 50.0);
		let br = DVec2::new(1.0, 1.0);
		let out = resized(b, full, br, DVec2::new(150.0, 60.0), true, false);
		assert!((out.w / out.h - 2.0).abs() < 1e-9, "{out:?}");
		// Bottom room is 60: the height stops there, the width with it.
		assert!(close(out, DRect::new(0.0, 0.0, 120.0, 60.0)), "{out:?}");
		// An edge grows both ways about the box's middle.
		let out = resized(b, full, DVec2::new(1.0, 0.5), DVec2::new(140.0, 0.0), true, false);
		assert!((out.w / out.h - 2.0).abs() < 1e-9, "{out:?}");
		assert!((out.center().y - 25.0).abs() < 1e-9 && out.x.abs() < 1e-9, "{out:?}");
	}

	#[test]
	fn alt_resizes_about_the_center() {
		let full = DRect::new(-100.0, -100.0, 400.0, 400.0);
		let b = DRect::new(0.0, 0.0, 100.0, 100.0);
		let out = resized(b, full, DVec2::new(1.0, 1.0), DVec2::new(80.0, 70.0), false, true);
		assert!(close(out, DRect::new(20.0, 30.0, 60.0, 40.0)), "{out:?}");
	}

	#[test]
	fn a_pan_holds_the_picture_around_the_box() {
		let full = DRect::new(-50.0, -20.0, 200.0, 140.0);
		let b = DRect::new(0.0, 0.0, 100.0, 100.0);
		let out = panned(full, b, DVec2::new(500.0, -500.0));
		assert!(close(out, DRect::new(0.0, -40.0, 200.0, 140.0)), "{out:?}");
	}
}
