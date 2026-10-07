//! Erases whole shapes the eraser passes over (faded until release).

use glam::DVec2;
use stencil_ui::{Cursor, Key, Modifiers};

use super::{Gesture, Input};
use crate::{
	editor::Core,
	geom::{self, Rect},
	model::{Id, Kind},
};

/// A long move is checked in pieces this many eraser radii long (so each
/// spatial query stays small).
const SAMPLE_RADII: f64 = 0.5;
/// At most this many pieces per move.
const MAX_PIECES: usize = 64;

/// Erases whole shapes the eraser passes over (faded until release).
#[derive(Debug, Default)]
pub struct Eraser {
	/// The eraser's last page point while pressed.
	last:    Option<DVec2>,
	/// Shapes it passed over, in order.
	victims: Vec<Id>,
	/// Scratch for spatial queries.
	near:    Vec<Id>,
}

impl Eraser {
	/// The eraser's page radius: half its view-px diameter.
	fn radius(core: &Core) -> f64 {
		f64::from(core.style.eraser) * 0.5 / core.camera.zoom
	}

	/// Marks the shapes the segment `a`–`b` passes over.
	fn sweep(&mut self, core: &mut Core, a: DVec2, b: DVec2) {
		let radius = Self::radius(core);
		let pieces = ((a.distance(b) / (radius * SAMPLE_RADII)).ceil() as usize).clamp(1, MAX_PIECES);
		let before = self.victims.len();
		for i in 0..pieces {
			let p = a.lerp(b, i as f64 / pieces as f64);
			let q = a.lerp(b, (i + 1) as f64 / pieces as f64);
			let area = Rect::from_points([p, q])
				.unwrap_or_default()
				.inflate(radius);
			self.near.clear();
			core.doc.query(area, &mut self.near);
			for &id in &self.near {
				if self.victims.contains(&id) || core.locked(id) {
					continue;
				}
				let Some(shape) = core
					.doc
					.shape(id)
					.filter(|s| !matches!(s.kind, Kind::Group))
				else {
					continue;
				};
				let to_local = core.doc.transform(id).inverse();
				let (lp, lq) = (to_local.transform_point2(p), to_local.transform_point2(q));
				if geom::crossed(shape, lp, lq, radius) {
					self.victims.push(id);
				}
			}
		}
		if self.victims.len() != before {
			core.overlay.faded.clone_from(&self.victims);
		}
	}

	fn reset(&mut self, core: &mut Core) {
		self.last = None;
		self.victims.clear();
		core.overlay.faded.clear();
	}
}

impl Gesture for Eraser {
	fn down(&mut self, core: &mut Core, input: Input<'_>) {
		self.reset(core);
		self.last = Some(input.page);
		core.overlay.eraser = Some((input.page, Self::radius(core)));
		self.sweep(core, input.page, input.page);
	}

	fn moved(&mut self, core: &mut Core, input: Input<'_>) {
		core.overlay.eraser = Some((input.page, Self::radius(core)));
		if let Some(last) = self.last {
			self.last = Some(input.page);
			self.sweep(core, last, input.page);
		}
	}

	fn up(&mut self, core: &mut Core, input: Input<'_>) {
		let Some(last) = self.last else {
			return;
		};
		self.sweep(core, last, input.page);
		self.finish(core);
	}

	fn finish(&mut self, core: &mut Core) {
		let victims = std::mem::take(&mut self.victims);
		self.reset(core);
		if !victims.is_empty() {
			core.mark();
			core.delete(&victims);
			core.mark();
		}
	}

	fn cancel(&mut self, core: &mut Core) {
		self.reset(core);
		core.overlay.eraser = None;
	}

	fn key(&mut self, core: &mut Core, key: &Key, _mods: Modifiers, down: bool) -> bool {
		if down && *key == Key::Escape && self.busy() {
			self.cancel(core);
			return true;
		}
		false
	}

	fn busy(&self) -> bool {
		self.last.is_some()
	}

	fn cursor(&self, _core: &Core) -> Cursor {
		Cursor::Crosshair
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		editor::tools::geo::tests::{core, feed, mouse},
		model::{Change, Form, Geo, Label, Op, Stroke},
	};

	fn rect(core: &mut Core, x: f64, y: f64, locked: bool) -> Id {
		let geo = Geo {
			form:   Form::Rect,
			w:      40.0,
			h:      40.0,
			stroke: Stroke::default(),
			fill:   None,
			label:  Label::default(),
		};
		let mut shape = core.new_shape(Kind::Geo(geo), DVec2::new(x, y));
		shape.locked = locked;
		let id = shape.id;
		core.commit(Change::from(Op::Put(shape)));
		core.mark();
		core.outbox.clear();
		id
	}

	fn ids(core: &Core) -> Vec<Id> {
		core.doc.snapshot().shapes.iter().map(|s| s.id).collect()
	}

	#[test]
	fn a_swipe_fades_what_it_crosses_and_deletes_it_on_release_as_one_step() {
		let mut core = core();
		let a = rect(&mut core, 100.0, 100.0, false);
		let b = rect(&mut core, 300.0, 100.0, false);
		let spared = rect(&mut core, 100.0, 400.0, false);
		let mut eraser = Eraser::default();
		feed(&mut eraser, &mut core, 'd', &mouse(50.0, 100.0, 0.0));
		// One fast move straight through both boxes' top edges.
		feed(&mut eraser, &mut core, 'm', &mouse(400.0, 100.0, 10.0));
		assert_eq!(core.overlay.faded, vec![a, b]);
		assert_eq!(ids(&core).len(), 3, "nothing deleted mid-swipe");
		assert_eq!(core.overlay.eraser.map(|(c, _)| c), Some(DVec2::new(400.0, 100.0)));
		feed(&mut eraser, &mut core, 'u', &mouse(400.0, 100.0, 20.0));
		assert_eq!(ids(&core), vec![spared]);
		assert!(core.overlay.faded.is_empty());
		assert_eq!(core.outbox.len(), 1, "one change");
	}

	#[test]
	fn hollow_insides_and_locked_shapes_survive() {
		let mut core = core();
		let locked = rect(&mut core, 0.0, 0.0, true);
		let hollow = rect(&mut core, 200.0, 0.0, false);
		let mut eraser = Eraser::default();
		// Across the locked box's corner.
		feed(&mut eraser, &mut core, 'd', &mouse(-10.0, -10.0, 0.0));
		feed(&mut eraser, &mut core, 'm', &mouse(20.0, 20.0, 5.0));
		feed(&mut eraser, &mut core, 'u', &mouse(20.0, 20.0, 10.0));
		// Inside the hollow box, clear of its edges (radius 12).
		feed(&mut eraser, &mut core, 'd', &mouse(215.0, 20.0, 20.0));
		feed(&mut eraser, &mut core, 'm', &mouse(225.0, 20.0, 25.0));
		feed(&mut eraser, &mut core, 'u', &mouse(225.0, 20.0, 30.0));
		let mut left = ids(&core);
		left.sort_unstable();
		let mut both = vec![locked, hollow];
		both.sort_unstable();
		assert_eq!(left, both);
		assert!(core.outbox.is_empty(), "nothing erased, nothing committed");
	}

	#[test]
	fn escape_and_cancel_restore_everything() {
		// D4: Escape mid-erase cancels instead of committing.
		let mut core = core();
		let a = rect(&mut core, 100.0, 100.0, false);
		let mut eraser = Eraser::default();
		feed(&mut eraser, &mut core, 'd', &mouse(90.0, 100.0, 0.0));
		feed(&mut eraser, &mut core, 'm', &mouse(110.0, 100.0, 5.0));
		assert_eq!(core.overlay.faded, vec![a]);
		assert!(eraser.key(&mut core, &Key::Escape, Modifiers::default(), true));
		assert!(!eraser.busy());
		assert!(core.overlay.faded.is_empty());
		feed(&mut eraser, &mut core, 'u', &mouse(110.0, 100.0, 10.0));
		assert_eq!(ids(&core), vec![a]);
		assert!(core.outbox.is_empty());
	}

	#[test]
	fn the_ring_is_screen_sized() {
		let mut core = core();
		core.camera.zoom = 4.0;
		let mut eraser = Eraser::default();
		feed(&mut eraser, &mut core, 'm', &mouse(40.0, 40.0, 0.0));
		assert_eq!(core.overlay.eraser, Some((DVec2::new(10.0, 10.0), 3.0)));
		assert!(!eraser.busy(), "hovering does not erase");
	}
}
