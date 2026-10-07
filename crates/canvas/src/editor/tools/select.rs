//! Select, move, resize, rotate, marquee and lasso, edit on double click.
//!
//! A press decides what a drag past the threshold will do, in this order:
//! an arrow end or bend handle, a resize or rotate handle, a shape (locked
//! ones are skipped; an unentered group's children select the group), the
//! inside of the selection box (moves the whole selection), empty canvas
//! (marquee, or a lasso with ⌥). A click that never drags selects:
//! Shift toggles, a click on empty canvas clears the selection and leaves
//! the entered group.

use std::f64::consts::PI;

use glam::{DAffine2, DVec2};
use stencil_ui::{Cursor, Modifiers};

use super::{Gesture, Input};
use crate::{
	editor::{
		Core, clipboard,
		snap::{self, Snap},
		transform::{self, MIN_EXTENT},
	},
	geom::{self, Rect},
	model::{Bind, Change, Id, Kind, Op, Shape},
	overlay::Pill,
	render::{BEND_RADIUS, END_RADIUS, HANDLE, ROTATE_RADIUS, resize_handles, rotate_handle},
};

/// How far a press moves before it drags, view px.
const DRAG: f64 = 4.0;
/// Rotation snap step with Shift.
const ROTATE_STEP: f64 = PI / 12.0;
/// Edge scrolling: the band along the view's edges, view px.
const EDGE_BAND: f64 = 32.0;
/// Edge scrolling engages after the pointer rests in the band this long.
const EDGE_DELAY: f64 = 120.0;
/// …and ramps to full speed over this long.
const EDGE_EASE: f64 = 200.0;
/// Full edge-scroll speed, view px per second.
const EDGE_SPEED: f64 = 960.0;
/// Extra reach around drawn handles, view px.
const SLOP: f64 = 4.0;
/// The resize handles' positions in the box (corners clockwise from the
/// top-left, then the top, right, bottom and left edges' middles).
const HANDLE_UV: [DVec2; 8] = [
	DVec2::new(0.0, 0.0),
	DVec2::new(1.0, 0.0),
	DVec2::new(1.0, 1.0),
	DVec2::new(0.0, 1.0),
	DVec2::new(0.5, 0.0),
	DVec2::new(1.0, 0.5),
	DVec2::new(0.5, 1.0),
	DVec2::new(0.0, 0.5),
];

/// A selection handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
	/// Resize handle `0..8` ([`HANDLE_UV`]).
	Resize(usize),
	/// The rotate handle.
	Rotate,
	/// An arrow or line end: 0 start, 1 end.
	End(usize),
	/// An arrow's bend.
	Bend,
}

/// What a press landed on.
#[derive(Clone, Copy, Debug)]
enum Press {
	/// A handle of the selection.
	Handle(Handle),
	/// A shape; `toggle` removes it on a click (Shift on a selected one),
	/// `narrow` selects it alone on a click (it was one of several).
	Shape { id: Id, toggle: bool, narrow: bool },
	/// Inside the selection's box, off its shapes.
	Area,
	/// Empty canvas; ⌥ draws a lasso.
	Empty { lasso: bool },
}

/// Translating the selection.
#[derive(Debug)]
struct Translate {
	start:     DVec2,
	originals: Vec<Shape>,
	/// Arrow ends to detach: bound to shapes that stay.
	detach:    Vec<(Id, [bool; 2])>,
	frame:     Option<Rect>,
	targets:   Vec<Rect>,
}

/// Resizing the selection by a handle.
#[derive(Debug)]
struct Resize {
	handle:    usize,
	corners:   [DVec2; 4],
	/// The leaves with their page transforms at the start.
	originals: Vec<(Shape, DAffine2)>,
	fonts:     bool,
	/// Handle point minus the press point, page.
	grab:      DVec2,
	/// Boxes the moving edges snap to (none when the box is rotated).
	targets:   Vec<Rect>,
}

/// Rotating the selection.
#[derive(Debug)]
struct Rotate {
	pivot:     DVec2,
	from:      f64,
	/// The single shape's page rotation at the start (0 for several).
	base:      f64,
	single:    bool,
	originals: Vec<Shape>,
}

/// Dragging an arrow or line end, or an arrow's bend.
#[derive(Debug)]
struct EndDrag {
	original: Shape,
	handle:   Handle,
}

/// The gesture's state.
#[derive(Debug, Default)]
enum State {
	#[default]
	Idle,
	/// Pressed, not yet dragging.
	Pointing {
		at:    DVec2,
		page:  DVec2,
		press: Press,
	},
	Translate(Translate),
	Resize(Resize),
	Rotate(Rotate),
	Marquee {
		start: DVec2,
		base:  Vec<Id>,
	},
	Lasso {
		points: Vec<DVec2>,
		base:   Vec<Id>,
	},
	End(EndDrag),
}

/// Select, move, resize, rotate, marquee and lasso, edit on double click.
#[derive(Debug, Default)]
pub struct Select {
	state:  State,
	/// The latest pointer position (view) and modifiers.
	at:     DVec2,
	mods:   Modifiers,
	/// The handle under the hovering pointer.
	hover:  Option<Handle>,
	/// Edge scrolling: time in the band, and the last tick.
	edge:   f64,
	ticked: Option<f64>,
}

impl Select {
	/// The handle of the selection under view point `v`.
	fn handle_at(core: &Core, v: DVec2) -> Option<Handle> {
		let sel = core.selection_chrome()?;
		let view = |p: DVec2| core.camera.to_view(p);
		if let Some(ends) = sel.ends {
			for (i, e) in ends.into_iter().enumerate() {
				if view(e).distance(v) <= END_RADIUS + SLOP {
					return Some(Handle::End(i));
				}
			}
		}
		if let Some(bend) = sel.bend
			&& view(bend).distance(v) <= BEND_RADIUS + SLOP
		{
			return Some(Handle::Bend);
		}
		let corners = sel.corners.map(view);
		if sel.rotate && rotate_handle(&corners).distance(v) <= ROTATE_RADIUS + SLOP {
			return Some(Handle::Rotate);
		}
		if !sel.resize {
			return None;
		}
		let reach = HANDLE * 0.5 + SLOP;
		let handles = resize_handles(&corners);
		let near = |i: usize| {
			let d = (handles[i] - v).abs();
			d.x <= reach && d.y <= reach
		};
		if let Some(i) = (0..8).filter(|&i| near(i)).min_by(|&a, &b| {
			handles[a]
				.distance_squared(v)
				.total_cmp(&handles[b].distance_squared(v))
		}) {
			return Some(Handle::Resize(i));
		}
		// The edges themselves, on boxes big enough to tell them apart.
		let edges = [(0, 1, 4), (1, 2, 5), (2, 3, 6), (3, 0, 7)];
		for (a, b, h) in edges {
			let (pa, pb) = (corners[a], corners[b]);
			if pa.distance(pb) > HANDLE * 3.0 && geom::flatten::segment_distance(v, pa, pb) <= SLOP {
				return Some(Handle::Resize(h));
			}
		}
		None
	}

	/// Whether page point `p` is inside the selection box.
	fn in_box(core: &Core, p: DVec2) -> bool {
		core
			.selection_chrome()
			.filter(|s| s.ends.is_none())
			.is_some_and(|s| geom::flatten::polygon_contains(&s.corners, p))
	}

	/// The selection's movable top-level shapes.
	fn movable(core: &Core) -> Vec<Id> {
		core
			.roots(&core.selection)
			.into_iter()
			.filter(|&id| !core.locked(id))
			.collect()
	}

	/// A press past the threshold becomes a drag.
	fn begin(&mut self, core: &mut Core, start: DVec2, press: Press) {
		self.state = match press {
			Press::Handle(Handle::Resize(handle)) => match Self::resize(core, handle, start) {
				Some(r) => State::Resize(r),
				None => State::Idle,
			},
			Press::Handle(Handle::Rotate) => match Self::rotate(core, start) {
				Some(r) => State::Rotate(r),
				None => State::Idle,
			},
			Press::Handle(handle @ (Handle::End(_) | Handle::Bend)) => {
				match core.selection.first().and_then(|&id| core.doc.shape(id)) {
					Some(s) => State::End(EndDrag { original: s.clone(), handle }),
					None => State::Idle,
				}
			},
			Press::Shape { .. } | Press::Area => {
				if self.mods.alt
					&& let Some(copied) = clipboard::gather(core, &core.selection)
				{
					// ⌥-drag moves copies, left where the originals were.
					clipboard::place(core, &copied.shapes, &copied.assets, DVec2::ZERO);
				}
				match Self::translate(core, start) {
					Some(t) => {
						core.handles_hidden = true;
						State::Translate(t)
					},
					None => State::Idle,
				}
			},
			Press::Empty { lasso } => {
				let base = if self.mods.shift {
					core.selection.clone()
				} else {
					Vec::new()
				};
				if lasso {
					State::Lasso { points: vec![start], base }
				} else {
					State::Marquee { start, base }
				}
			},
		};
	}

	fn translate(core: &Core, start: DVec2) -> Option<Translate> {
		let ids = Self::movable(core);
		if ids.is_empty() {
			return None;
		}
		let moving: Vec<Id> = ids.iter().flat_map(|&id| core.subtree(id)).collect();
		let originals: Vec<Shape> = ids
			.iter()
			.filter_map(|&id| core.doc.shape(id).cloned())
			.collect();
		let detach = moving
			.iter()
			.filter_map(|&id| match &core.doc.shape(id)?.kind {
				Kind::Arrow(a) => {
					let stays = |b: Option<Bind>| b.is_some_and(|b| !moving.contains(&b.target));
					let ends = [stays(a.start.bind), stays(a.end.bind)];
					(ends[0] || ends[1]).then_some((id, ends))
				},
				_ => None,
			})
			.collect();
		let frame = core.union_frame(&ids);
		let leaves = core.leaves(&ids);
		let all_ink = leaves
			.iter()
			.all(|&id| matches!(core.doc.shape(id).map(|s| &s.kind), Some(Kind::Ink(_))));
		let targets = match frame {
			Some(f) if !all_ink => Self::targets(core, f, &moving),
			_ => Vec::new(),
		};
		Some(Translate { start, originals, detach, frame, targets })
	}

	/// The frames of the shapes nearest `frame` in view (selectable at the
	/// current level), ink and the moving shapes excepted.
	fn targets(core: &Core, frame: Rect, moving: &[Id]) -> Vec<Rect> {
		let area = core.camera.visible(core.view).union(&frame);
		let mut found = Vec::new();
		core.doc.query(area, &mut found);
		let mut items: Vec<Id> = found
			.into_iter()
			.filter(|id| !moving.contains(id))
			.filter(|&id| !matches!(core.doc.shape(id).map(|s| &s.kind), Some(Kind::Ink(_))))
			.map(|id| core.selectable(id))
			.filter(|id| !moving.contains(id))
			.collect();
		items.sort_unstable();
		items.dedup();
		let mut rects: Vec<Rect> = items
			.into_iter()
			.filter_map(|id| core.page_frame(id))
			.collect();
		let c = frame.center();
		rects.sort_by(|a, b| a.center().distance(c).total_cmp(&b.center().distance(c)));
		rects.truncate(snap::TARGETS);
		rects
	}

	fn resize(core: &Core, handle: usize, start: DVec2) -> Option<Resize> {
		let ids = Self::movable(core);
		let corners = core.box_corners(&ids)?;
		let originals = core
			.leaves(&ids)
			.into_iter()
			.filter_map(|id| Some((core.doc.shape(id)?.clone(), core.doc.transform(id))))
			.collect();
		let at = box_point(&corners, HANDLE_UV[handle]);
		let single =
			ids.len() == 1 && !matches!(core.doc.shape(ids[0]).map(|s| &s.kind), Some(Kind::Group));
		let (u, v) = (corners[1] - corners[0], corners[3] - corners[0]);
		let upright = u.x > 0.0 && v.y > 0.0 && u.y.abs() < 1e-9 && v.x.abs() < 1e-9;
		let targets = match Rect::from_points(corners) {
			Some(frame) if upright => Self::targets(core, frame, &ids),
			_ => Vec::new(),
		};
		Some(Resize { handle, corners, originals, fonts: !single, grab: at - start, targets })
	}

	fn rotate(core: &Core, start: DVec2) -> Option<Rotate> {
		let ids = Self::movable(core);
		let corners = core.box_corners(&ids)?;
		let pivot = (corners[0] + corners[2]) * 0.5;
		let single = ids.len() == 1;
		let base = if single {
			core.page_rotation(Some(ids[0]))
		} else {
			0.0
		};
		let d = start - pivot;
		Some(Rotate {
			pivot,
			from: d.y.atan2(d.x),
			base,
			single,
			originals: ids
				.iter()
				.filter_map(|&id| core.doc.shape(id).cloned())
				.collect(),
		})
	}

	/// Applies the drag in progress at page point `page`.
	fn drag(&mut self, core: &mut Core, page: DVec2) {
		let mods = self.mods;
		let zoom = core.camera.zoom;
		match &mut self.state {
			State::Idle | State::Pointing { .. } => {},
			State::Translate(t) => {
				let mut delta = page - t.start;
				let mut axes = [true, true];
				if mods.shift {
					if delta.x.abs() >= delta.y.abs() {
						delta.y = 0.0;
						axes[1] = false;
					} else {
						delta.x = 0.0;
						axes[0] = false;
					}
				}
				let snapped = match t.frame {
					Some(f) if !mods.meta && !mods.ctrl => {
						let moved = Rect { x: f.x + delta.x, y: f.y + delta.y, ..f };
						snap::snap(moved, &t.targets, snap::THRESHOLD / zoom, axes)
					},
					_ => Snap::default(),
				};
				delta += snapped.delta;
				core.overlay.guides = snapped.guides;
				let mut ops: Vec<Op> = t
					.originals
					.iter()
					.map(|s| Op::Put(transform::translate(core, s, delta)))
					.collect();
				// Arrow ends bound to shapes that stay let go and travel.
				for &(id, ends) in &t.detach {
					let at = ops
						.iter()
						.position(|op| matches!(op, Op::Put(s) if s.id == id));
					let mut shape = match at {
						Some(i) => match ops.remove(i) {
							Op::Put(s) => s,
							_ => continue,
						},
						None => match core.doc.shape(id) {
							Some(s) => s.clone(),
							None => continue,
						},
					};
					if let Kind::Arrow(a) = &mut shape.kind {
						if ends[0] {
							a.start.bind = None;
						}
						if ends[1] {
							a.end.bind = None;
						}
					}
					ops.push(Op::Put(shape));
				}
				core.commit(Change { ops });
			},
			State::Resize(r) => {
				let snapped = if mods.meta || mods.ctrl {
					Snap::default()
				} else {
					r.snap(page, mods, zoom)
				};
				core.overlay.guides = snapped.guides;
				let (m, size) = r.transform(page + snapped.delta, mods);
				let ops = r
					.originals
					.iter()
					.map(|(s, t)| Op::Put(transform::scale(core, s, *t, &m, r.fonts)))
					.collect();
				core.commit(Change { ops });
				core.overlay.pill = Some(Pill {
					text: format!("{} × {}", size.x.round(), size.y.round()),
					at:   core.camera.to_view(page) + DVec2::new(0.0, 32.0),
				});
			},
			State::Rotate(r) => {
				let d = page - r.pivot;
				let mut angle = d.y.atan2(d.x) - r.from;
				if mods.shift {
					let total = r.base + angle;
					angle = (total / ROTATE_STEP).round() * ROTATE_STEP - r.base;
				}
				let ops = r
					.originals
					.iter()
					.map(|s| Op::Put(transform::rotate(core, s, r.pivot, angle)))
					.collect();
				core.commit(Change { ops });
				let shown = if r.single {
					(r.base + angle).to_degrees().rem_euclid(360.0)
				} else {
					let a = angle.to_degrees().rem_euclid(360.0);
					if a > 180.0 { a - 360.0 } else { a }
				};
				let shown = if shown.round() >= 360.0 {
					0.0
				} else {
					shown.round()
				};
				core.overlay.pill = Some(Pill {
					text: format!("{shown}°"),
					at:   core.camera.to_view(page) + DVec2::new(0.0, 32.0),
				});
			},
			State::Marquee { start, base } => {
				let rect = Rect::from_points([*start, page]).unwrap_or_default();
				core.overlay.marquee = Some(rect);
				let hits = brushed(core, &rect.corners(), rect);
				let selection = union(base, hits);
				core.set_selection(selection);
			},
			State::Lasso { points, base } => {
				if points.last().is_none_or(|l| l.distance(page) * zoom >= 2.0) {
					points.push(page);
				}
				core.overlay.lasso.clone_from(points);
				if let Some(area) = Rect::from_points(points.iter().copied())
					&& points.len() >= 3
				{
					let hits = brushed(core, points, area);
					core.set_selection(union(base, hits));
				}
			},
			State::End(e) => {
				let change = e.apply(core, page, mods);
				core.commit(change);
			},
		}
	}

	/// Clears what a drag showed.
	fn clear(core: &mut Core) {
		core.handles_hidden = false;
		core.overlay.guides.clear();
		core.overlay.pill = None;
		core.overlay.marquee = None;
		core.overlay.lasso.clear();
		core.overlay.target = None;
	}

	/// A double click: enters a group, edits text, or starts a text box.
	fn double(core: &mut Core, page: DVec2) {
		let Some(id) = core.shape_at(page) else {
			let text = core.new_text(page);
			let id = text.id;
			core.mark();
			core.commit(Change::from(Op::Put(text)));
			core.set_selection(vec![id]);
			core.begin_edit(id, true);
			return;
		};
		match core.doc.shape(id).map(|s| &s.kind) {
			Some(Kind::Group) => {
				core.focus = Some(id);
				let child = core.shape_at(page).filter(|&c| c != id);
				core.set_selection(child.into_iter().collect());
			},
			Some(Kind::Text(_) | Kind::Geo(_) | Kind::Polygon(_) | Kind::Arrow(_))
				if !core.locked(id) =>
			{
				core.set_selection(vec![id]);
				core.begin_edit(id, false);
			},
			_ => {},
		}
	}

	/// Edge scrolling while a drag holds the pointer near the view's edge.
	fn edge_scroll(&mut self, core: &mut Core) -> bool {
		let dragging = matches!(
			self.state,
			State::Translate(_)
				| State::Resize(_)
				| State::Marquee { .. }
				| State::Lasso { .. }
				| State::End(_)
		);
		let now = core.now;
		let dt = self.ticked.map_or(0.0, |t| (now - t).clamp(0.0, 100.0));
		self.ticked = Some(now);
		let factor = DVec2::new(proximity(self.at.x, core.view.x), proximity(self.at.y, core.view.y));
		if !dragging || factor == DVec2::ZERO {
			self.edge = 0.0;
			return false;
		}
		self.edge += dt;
		if self.edge < EDGE_DELAY {
			return true;
		}
		let t = ((self.edge - EDGE_DELAY) / EDGE_EASE).min(1.0);
		let speed = EDGE_SPEED * t * t * t * dt / 1000.0;
		if speed > 0.0 {
			core.camera.origin += factor * speed / core.camera.zoom;
			let page = core.page(self.at);
			self.drag(core, page);
		}
		true
	}
}

impl Resize {
	/// The snap of the moving edges for the handle at `page`.
	fn snap(&self, page: DVec2, mods: Modifiers, zoom: f64) -> Snap {
		if self.targets.is_empty() {
			return Snap::default();
		}
		let (m, _) = self.transform(page, mods);
		let Some(proposed) = Rect::from_points(self.corners.map(|c| m.transform_point2(c))) else {
			return Snap::default();
		};
		let uv = HANDLE_UV[self.handle];
		// The box is upright, so `m` is a scale: a negative one has flipped
		// the box past its anchor, swapping which edge follows the handle.
		let flip = [m.matrix2.x_axis.x < 0.0, m.matrix2.y_axis.y < 0.0];
		let follow = |i: usize| -> snap::Follow {
			let end = (uv[i] == 1.0) != flip[i];
			(uv[i] != 0.5).then_some(match (mods.alt, end) {
				(false, true) => (0.0, 1.0),
				(false, false) => (1.0, 0.0),
				(true, true) => (-1.0, 1.0),
				(true, false) => (1.0, -1.0),
			})
		};
		snap::snap_edges(proposed, &self.targets, snap::THRESHOLD / zoom, [follow(0), follow(1)])
	}

	/// The page transform the handle at `page` asks for, and the new box
	/// size.
	fn transform(&self, page: DVec2, mods: Modifiers) -> (DAffine2, DVec2) {
		let [a, b, _, d] = self.corners;
		let (w, h) = (a.distance(b), a.distance(d));
		let u = (b - a).try_normalize().unwrap_or(DVec2::X);
		let v = (d - a).try_normalize().unwrap_or_else(|| u.perp());
		let to_page = DAffine2::from_cols(u, v, a);
		let local = to_page.inverse().transform_point2(page + self.grab);
		let uv = HANDLE_UV[self.handle];
		let size = DVec2::new(w, h);
		let corner = uv.x != 0.5 && uv.y != 0.5;
		let mut anchor = if mods.alt {
			size * 0.5
		} else {
			(DVec2::ONE - uv) * size
		};
		let at = uv * size;
		let axis = |i: usize, affects: bool, anchor: DVec2| -> f64 {
			let span = at[i] - anchor[i];
			if !affects || span.abs() < 1e-9 {
				1.0
			} else {
				(local[i] - anchor[i]) / span
			}
		};
		let mut s = DVec2::new(axis(0, uv.x != 0.5, anchor), axis(1, uv.y != 0.5, anchor));
		if mods.shift {
			if corner {
				let m = s.x.abs().max(s.y.abs());
				s = DVec2::new(m.copysign(s.x), m.copysign(s.y));
			} else if uv.x == 0.5 {
				s.x = s.y.abs();
				anchor.x = size.x * 0.5;
			} else {
				s.y = s.x.abs();
				anchor.y = size.y * 0.5;
			}
		}
		for i in 0..2 {
			if size[i] > 0.0 && (s[i] * size[i]).abs() < MIN_EXTENT {
				s[i] = (MIN_EXTENT / size[i]).copysign(if s[i] == 0.0 { 1.0 } else { s[i] });
			}
		}
		let scale = DAffine2::from_translation(anchor)
			* DAffine2::from_scale(s)
			* DAffine2::from_translation(-anchor);
		(to_page * scale * to_page.inverse(), (s * size).abs())
	}
}

impl EndDrag {
	/// The arrow or line with the dragged handle at page point `page`.
	fn apply(&self, core: &mut Core, page: DVec2, mods: Modifiers) -> Change {
		let s = &self.original;
		let local = core.doc.transform(s.id).inverse().transform_point2(page);
		let mut out = s.clone();
		core.overlay.target = None;
		match (&mut out.kind, self.handle) {
			(Kind::Line(l), Handle::End(i)) => {
				if i == 0 {
					l.start = local;
				} else {
					l.end = local;
				}
			},
			(Kind::Arrow(a), Handle::Bend) => a.bend = Some(local),
			(Kind::Arrow(a), Handle::End(i)) => {
				let other = if i == 0 { a.end.bind } else { a.start.bind };
				let target = if mods.meta || mods.ctrl {
					None
				} else {
					core.bindable_at(page, &[s.id])
				};
				let bind = target.and_then(|t| {
					let shape = core.doc.shape(t)?;
					let at = core.doc.transform(t).inverse().transform_point2(page);
					let (mut anchor, mut precise) = geom::bind_at(shape, at, core.camera.zoom);
					// Both ends on one shape: pin this one where it landed so
					// the arrow never collapses onto itself.
					if other.is_some_and(|o| o.target == t) && !precise {
						let f = geom::frame(shape);
						let size = DVec2::new(f.w, f.h).max(DVec2::splat(f64::MIN_POSITIVE));
						anchor = ((at - f.min()) / size).clamp(DVec2::ZERO, DVec2::ONE);
						precise = true;
					}
					Some(Bind { target: t, anchor, precise })
				});
				core.overlay.target = target;
				let end = if i == 0 { &mut a.start } else { &mut a.end };
				end.point = local;
				end.bind = bind;
			},
			_ => {},
		}
		Change::from(Op::Put(out))
	}
}

/// The point at box coordinates `uv` of a box with page `corners`.
fn box_point(corners: &[DVec2; 4], uv: DVec2) -> DVec2 {
	let [a, b, _, d] = *corners;
	a + (b - a) * uv.x + (d - a) * uv.y
}

/// `base` plus `hits` not in it, in order.
fn union(base: &[Id], hits: Vec<Id>) -> Vec<Id> {
	let mut out = base.to_vec();
	for id in hits {
		if !out.contains(&id) {
			out.push(id);
		}
	}
	out
}

/// The shapes (selectable at the current level, unlocked, inside the
/// entered group) whose geometry touches the page polygon `area`.
fn brushed(core: &Core, area: &[DVec2], bounds: Rect) -> Vec<Id> {
	let mut found = Vec::new();
	core.doc.query(bounds, &mut found);
	found.sort_unstable_by_key(|&id| core.doc.depth(id));
	let mut out = Vec::new();
	for id in found {
		if core.locked(id)
			|| core
				.focus
				.is_some_and(|f| !core.ancestors(id).any(|a| a == f))
		{
			continue;
		}
		let Some(shape) = core.doc.shape(id) else {
			continue;
		};
		let inv = core.doc.transform(id).inverse();
		let local: Vec<DVec2> = area.iter().map(|&p| inv.transform_point2(p)).collect();
		if geom::touches(shape, &local) {
			let item = core.selectable(id);
			if !out.contains(&item) {
				out.push(item);
			}
		}
	}
	out
}

/// Edge-scroll strength on one axis: `-1..0` near the start, `0..1` near
/// the end, eased in across the band.
fn proximity(at: f64, extent: f64) -> f64 {
	if at < 0.0 {
		return -1.0;
	}
	if at > extent {
		return 1.0;
	}
	let ease = |x: f64| x * x * x;
	if at < EDGE_BAND {
		-ease((EDGE_BAND - at) / EDGE_BAND)
	} else if at > extent - EDGE_BAND {
		ease((at - (extent - EDGE_BAND)) / EDGE_BAND)
	} else {
		0.0
	}
}

/// The resize cursor for a handle at `dir` from the box center (view),
/// quantized to the nearest of the four resize axes.
fn resize_cursor(dir: DVec2) -> Cursor {
	let octant = (dir.y.atan2(dir.x) / (PI / 4.0)).round().rem_euclid(8.0) as u8;
	match octant {
		0 | 4 => Cursor::EwResize,
		2 | 6 => Cursor::NsResize,
		1 | 5 => Cursor::NwseResize,
		_ => Cursor::NeswResize,
	}
}

impl Gesture for Select {
	fn down(&mut self, core: &mut Core, input: Input<'_>) {
		let Input { pointer: p, page } = input;
		self.at = p.pos;
		self.mods = p.mods;
		self.edge = 0.0;
		self.ticked = None;
		core.overlay.hover = None;
		if p.clicks >= 2 {
			Self::double(core, page);
			self.state = State::Idle;
			return;
		}
		let press = if let Some(h) = Self::handle_at(core, p.pos) {
			Press::Handle(h)
		} else if let Some(id) = core.shape_at(page) {
			let selected = core.selection.contains(&id);
			if p.mods.shift {
				if !selected {
					let mut sel = core.selection.clone();
					sel.push(id);
					core.set_selection(sel);
				}
			} else if !selected {
				core.focus = core.parent(id);
				core.set_selection(vec![id]);
			}
			Press::Shape {
				id,
				toggle: p.mods.shift && selected,
				narrow: !p.mods.shift && selected && core.selection.len() > 1,
			}
		} else if !p.mods.alt && Self::in_box(core, page) {
			Press::Area
		} else {
			Press::Empty { lasso: p.mods.alt }
		};
		self.state = State::Pointing { at: p.pos, page, press };
	}

	fn moved(&mut self, core: &mut Core, input: Input<'_>) {
		let Input { pointer: p, page } = input;
		self.at = p.pos;
		self.mods = p.mods;
		match self.state {
			State::Idle => {
				self.hover = Self::handle_at(core, p.pos);
				core.overlay.hover = if self.hover.is_some() {
					None
				} else {
					core
						.shape_at(page)
						.filter(|id| !core.selection.contains(id))
				};
			},
			State::Pointing { at, page: start, press } => {
				let threshold = if matches!(press, Press::Handle(_)) {
					0.5
				} else {
					DRAG
				};
				if at.distance(p.pos) >= threshold {
					self.begin(core, start, press);
					self.drag(core, page);
				}
			},
			_ => self.drag(core, page),
		}
	}

	fn up(&mut self, core: &mut Core, input: Input<'_>) {
		self.at = input.pointer.pos;
		self.mods = input.pointer.mods;
		match std::mem::take(&mut self.state) {
			State::Pointing { press, .. } => match press {
				Press::Shape { id, toggle: true, .. } => {
					let sel = core
						.selection
						.iter()
						.copied()
						.filter(|&s| s != id)
						.collect();
					core.set_selection(sel);
				},
				Press::Shape { id, narrow: true, .. } => core.set_selection(vec![id]),
				Press::Empty { .. } => {
					core.set_selection(Vec::new());
					core.focus = None;
				},
				Press::Shape { .. } | Press::Area | Press::Handle(_) => {},
			},
			State::Marquee { .. } | State::Lasso { .. } if core.selection.is_empty() => {
				core.focus = None;
			},
			_ => {},
		}
		Self::clear(core);
		core.mark();
	}

	fn cancel(&mut self, core: &mut Core) {
		let dragged = !matches!(self.state, State::Idle | State::Pointing { .. });
		let base = match &self.state {
			State::Marquee { base, .. } | State::Lasso { base, .. } => Some(base.clone()),
			_ => None,
		};
		self.state = State::Idle;
		if let Some(base) = base {
			core.set_selection(base);
		} else if dragged {
			core.bail();
		}
		Self::clear(core);
	}

	fn finish(&mut self, core: &mut Core) {
		self.state = State::Idle;
		Self::clear(core);
		core.mark();
	}

	fn tick(&mut self, core: &mut Core) -> bool {
		self.edge_scroll(core)
	}

	fn busy(&self) -> bool {
		!matches!(self.state, State::Idle)
	}

	fn cursor(&self, core: &Core) -> Cursor {
		let handle = match &self.state {
			State::Idle => self.hover,
			State::Pointing { press: Press::Handle(h), .. } => Some(*h),
			State::Resize(r) => Some(Handle::Resize(r.handle)),
			State::Rotate(_) => return Cursor::Grabbing,
			State::End(e) => Some(e.handle),
			State::Translate(_) => return Cursor::Move,
			_ => None,
		};
		match handle {
			Some(Handle::Resize(i)) => {
				let Some(sel) = core.selection_chrome() else {
					return Cursor::Default;
				};
				let corners = sel.corners.map(|p| core.camera.to_view(p));
				let center = (corners[0] + corners[2]) * 0.5;
				resize_cursor(resize_handles(&corners)[i] - center)
			},
			Some(Handle::Rotate) => Cursor::Grab,
			Some(Handle::End(_) | Handle::Bend) => Cursor::Pointer,
			None => Cursor::Default,
		}
	}
}
