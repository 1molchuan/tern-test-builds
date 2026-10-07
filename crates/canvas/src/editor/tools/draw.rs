//! Pressure ink and the highlighter, with hold-to-snap recognition.
//!
//! A stroke draws wet (cached chunks plus a live tail) and commits as one
//! ink shape on release. Holding the pen still at the end of an ink stroke
//! shows a progress arc and, once the stroke reads as a figure, a faint
//! ghost of it; after [`recognize::HOLD_MS`] the stroke becomes the figure,
//! and until the pen lifts, moving it scales and turns the figure about its
//! center (a line or arrow about its start), like Procreate's `QuickShape`.
//! A figure may join the stroke drawn just before (two L strokes make a
//! rectangle), replacing that stroke too.

use glam::DVec2;
use stencil_ui::{Cursor, Key, Modifiers, PointerType};

use super::{
	Gesture, Input,
	geo::{Draft, stroke},
};
use crate::{
	editor::{Core, Pointer},
	ink::{self, Drawing, Sample},
	model::{Arrow, Change, Geo, Head, Heads, Id, Kind, Label, Line, Op, Pen, Route, Terminal},
	recognize::{self, HoldState, MOVE_EPSILON_PX, MULTI_STROKE_MS},
};

/// Opacity of the figure a held stroke would become.
const GHOST_ALPHA: f32 = 0.35;

/// Pressure ink and the highlighter, with hold-to-snap recognition.
#[derive(Debug)]
pub struct Draw {
	pen:      Pen,
	stroke:   Option<Stroke>,
	/// The ink stroke committed last, which the next one may join.
	previous: Option<Previous>,
}

/// The stroke being drawn.
#[derive(Debug)]
struct Stroke {
	drawing: Drawing,
	/// What the current hold recognized (`Some(None)`: nothing).
	#[expect(clippy::option_option, reason = "not yet recognized vs recognized nothing")]
	ghost:   Option<Option<Figure>>,
	/// The figure the stroke became, following the pen until it lifts.
	snapped: Option<Snap>,
}

/// A recognized figure, ready to create.
#[derive(Debug)]
struct Figure {
	draft:    Draft,
	/// The previous stroke it joins and replaces.
	replaces: Option<Id>,
	/// The page point it scales and turns about.
	anchor:   DVec2,
}

/// A figure following the pen.
#[derive(Debug)]
struct Snap {
	figure:   Figure,
	/// The figure as recognized.
	kind:     Kind,
	origin:   DVec2,
	rotation: f64,
	/// The pen when it snapped, page.
	grab:     DVec2,
	/// The pen has left the grab point, so the figure follows it.
	free:     bool,
}

/// An ink stroke just committed.
#[derive(Debug)]
struct Previous {
	id:     Id,
	/// Its samples, page.
	points: Vec<DVec2>,
	/// When it was released, ms.
	at:     f64,
}

impl Draw {
	/// The tool.
	pub const fn new(pen: crate::model::Pen) -> Self {
		Self { pen, stroke: None, previous: None }
	}

	/// Feeds a real sample and the platform's predictions after it.
	fn feed(core: &mut Core, drawing: &mut Drawing, p: &Pointer, page: DVec2) {
		let zoom = core.camera.zoom;
		let sample = Sample { pos: page, pressure: p.pressure, time_ms: p.time };
		if p.mods.shift {
			drawing.push_straight(sample, p.mods.ctrl, zoom);
		} else {
			drawing.push(sample, zoom);
		}
		for predicted in &p.predicted {
			let pos = core.page(predicted.pos);
			drawing.predict(Sample { pos, pressure: predicted.pressure, time_ms: p.time });
		}
		core.overlay.wet = drawing.wet();
	}

	/// Advances the hold-to-snap clock to `time`; whether it still runs.
	fn hold(&mut self, core: &mut Core, time: f64) -> bool {
		let Self { stroke: Some(stroke), previous, .. } = self else {
			return false;
		};
		if stroke.snapped.is_some() {
			return false;
		}
		match stroke.drawing.hold(time, core.camera.zoom) {
			HoldState::Idle => {
				if stroke.ghost.take().is_some() {
					core.overlay.previews.clear();
				}
				core.overlay.progress = None;
			},
			HoldState::Arc(progress) => {
				core.overlay.progress = stroke.drawing.tip().map(|tip| (tip, progress));
				let ghost = stroke
					.ghost
					.get_or_insert_with(|| figure(core, &stroke.drawing, previous.as_ref(), time));
				if let Some(figure) = ghost {
					core.overlay.previews = vec![figure.draft.preview(GHOST_ALPHA)];
				}
			},
			HoldState::Fire => {
				let ghost = stroke
					.ghost
					.get_or_insert_with(|| figure(core, &stroke.drawing, previous.as_ref(), time));
				if let Some(figure) = ghost.take() {
					let grab = stroke.drawing.tip().unwrap_or(figure.anchor);
					core.overlay.wet = None;
					core.overlay.progress = None;
					core.overlay.previews = vec![figure.draft.preview(1.0)];
					core.overlay.hidden.extend(figure.replaces);
					stroke.snapped = Some(Snap {
						kind: figure.draft.kind().clone(),
						origin: figure.draft.origin,
						rotation: figure.draft.rotation,
						grab,
						free: false,
						figure,
					});
					return false;
				}
			},
		}
		self.pen == Pen::Ink
	}

	/// Commits the stroke (or the figure it became) as one undo step.
	fn commit(&mut self, core: &mut Core, time: f64) {
		let Some(stroke) = self.stroke.take() else {
			return;
		};
		Self::clear(core, stroke.snapped.as_ref());
		if let Some(snap) = stroke.snapped {
			snap.figure.draft.create(core, snap.figure.replaces, false);
			self.previous = None;
			return;
		}
		let points: Vec<DVec2> = stroke.drawing.points().collect();
		let Some((corner, ink)) = stroke.drawing.finish() else {
			return;
		};
		let shape = core.new_shape(Kind::Ink(ink), corner);
		let id = shape.id;
		core.mark();
		core.commit(Change::from(Op::Put(shape)));
		core.mark();
		self.previous = (self.pen == Pen::Ink).then_some(Previous { id, points, at: time });
	}

	/// Clears what the stroke drew over the document.
	fn clear(core: &mut Core, snapped: Option<&Snap>) {
		core.overlay.wet = None;
		core.overlay.progress = None;
		core.overlay.previews.clear();
		if let Some(replaced) = snapped.and_then(|s| s.figure.replaces) {
			core.overlay.hidden.retain(|&id| id != replaced);
		}
	}
}

/// The ink drawing input of a device.
const fn input(device: PointerType) -> ink::Input {
	match device {
		PointerType::Mouse => ink::Input::Mouse,
		PointerType::Pen => ink::Input::Pen,
		PointerType::Touch => ink::Input::Touch,
	}
}

/// The figure the stroke (with the previous one, when it is recent enough
/// to join) reads as, in the current style without a fill.
fn figure(
	core: &mut Core,
	drawing: &Drawing,
	previous: Option<&Previous>,
	now: f64,
) -> Option<Figure> {
	let points: Vec<DVec2> = drawing.points().collect();
	let previous =
		previous.filter(|p| now - p.at <= MULTI_STROKE_MS && core.doc.shape(p.id).is_some());
	let found = match previous {
		Some(prev) => recognize::recognize(&[&prev.points, &points]),
		None => recognize::recognize(&[&points]),
	}?;
	let replaces = previous.filter(|_| found.strokes == 2).map(|p| p.id);
	let line = stroke(core);
	let (kind, center) = match found.kind {
		recognize::Kind::Geo { form, w, h } => {
			let label = Label { text: String::new(), style: core.style.text };
			let geo = Geo { form, w, h, stroke: line, fill: None, label };
			(Kind::Geo(geo), DVec2::new(w, h) * 0.5)
		},
		recognize::Kind::Line { end } => (
			Kind::Line(Line { start: DVec2::ZERO, end, stroke: line, heads: Heads::default() }),
			DVec2::ZERO,
		),
		recognize::Kind::Arrow { end } => {
			let heads = core.style.heads;
			let heads = Heads {
				end: if heads.end == Head::None {
					Head::Open
				} else {
					heads.end
				},
				..heads
			};
			let arrow = Arrow {
				start: Terminal { point: DVec2::ZERO, bind: None },
				end: Terminal { point: end, bind: None },
				route: Route::Straight,
				bend: None,
				waypoints: Vec::new(),
				stroke: line,
				heads,
				label: String::new(),
			};
			(Kind::Arrow(arrow), DVec2::ZERO)
		},
	};
	let mut draft = Draft::new(core, kind, found.origin);
	draft.rotation = found.rotation;
	let anchor = found.origin + DVec2::from_angle(found.rotation).rotate(center);
	Some(Figure { draft, replaces, anchor })
}

/// `kind` scaled by `s` about its local origin.
fn scaled(kind: &Kind, s: f64) -> Kind {
	let mut kind = kind.clone();
	match &mut kind {
		Kind::Geo(geo) => {
			geo.w *= s;
			geo.h *= s;
		},
		Kind::Line(line) => {
			line.start *= s;
			line.end *= s;
		},
		Kind::Arrow(arrow) => {
			arrow.start.point *= s;
			arrow.end.point *= s;
		},
		_ => {},
	}
	kind
}

impl Snap {
	/// Scales and turns the figure about its anchor so the point the pen
	/// held follows it to `page`.
	fn follow(&mut self, core: &Core, page: DVec2) {
		let anchor = self.figure.anchor;
		let (from, to) = (self.grab - anchor, page - anchor);
		self.free |= core
			.camera
			.to_view(page)
			.distance(core.camera.to_view(self.grab))
			> MOVE_EPSILON_PX;
		if !self.free || from.length() < 1e-9 || to.length() < 1e-9 {
			return;
		}
		let scale = to.length() / from.length();
		let turn = DVec2::from_angle(to.to_angle() - from.to_angle());
		let draft = &mut self.figure.draft;
		draft.origin = anchor + turn.rotate(self.origin - anchor) * scale;
		draft.rotation = self.rotation + turn.to_angle();
		*draft.kind_mut() = scaled(&self.kind, scale);
	}
}

impl Gesture for Draw {
	fn down(&mut self, core: &mut Core, input: Input<'_>) {
		self.cancel_stroke(core);
		let size = match self.pen {
			Pen::Ink => core.style.ink,
			Pen::Highlighter => core.style.highlighter,
		};
		let p = input.pointer;
		let color = match self.pen {
			Pen::Ink => core.style.color,
			Pen::Highlighter => core.style.marker,
		};
		let mut drawing = Drawing::new(self::input(p.device), self.pen, size, color);
		Self::feed(core, &mut drawing, p, input.page);
		self.stroke = Some(Stroke { drawing, ghost: None, snapped: None });
		self.hold(core, p.time);
	}

	fn moved(&mut self, core: &mut Core, input: Input<'_>) {
		let Some(stroke) = &mut self.stroke else {
			return;
		};
		if let Some(snap) = &mut stroke.snapped {
			snap.follow(core, input.page);
			core.overlay.previews = vec![snap.figure.draft.preview(1.0)];
			return;
		}
		Self::feed(core, &mut stroke.drawing, input.pointer, input.page);
		self.hold(core, input.pointer.time);
	}

	fn up(&mut self, core: &mut Core, input: Input<'_>) {
		let p = input.pointer;
		// A hold that ran out just before the lift still snaps.
		self.hold(core, p.time);
		let Some(stroke) = &mut self.stroke else {
			return;
		};
		if let Some(snap) = &mut stroke.snapped {
			snap.follow(core, input.page);
		} else {
			let zoom = core.camera.zoom;
			let sample = Sample { pos: input.page, pressure: p.pressure, time_ms: p.time };
			if p.mods.shift {
				stroke.drawing.push_straight(sample, p.mods.ctrl, zoom);
			} else {
				stroke.drawing.push(sample, zoom);
			}
		}
		self.commit(core, p.time);
	}

	fn cancel(&mut self, core: &mut Core) {
		self.cancel_stroke(core);
		self.previous = None;
	}

	fn finish(&mut self, core: &mut Core) {
		self.commit(core, core.now);
	}

	fn tick(&mut self, core: &mut Core) -> bool {
		self.hold(core, core.now)
	}

	fn key(&mut self, core: &mut Core, key: &Key, _mods: Modifiers, down: bool) -> bool {
		if down && *key == Key::Escape && self.busy() {
			self.cancel(core);
			return true;
		}
		false
	}

	fn busy(&self) -> bool {
		self.stroke.is_some()
	}

	fn cursor(&self, _core: &Core) -> Cursor {
		Cursor::Crosshair
	}
}

impl Draw {
	/// Drops the stroke in progress.
	fn cancel_stroke(&mut self, core: &mut Core) {
		if let Some(stroke) = self.stroke.take() {
			Self::clear(core, stroke.snapped.as_ref());
		}
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::{
		editor::{
			Predicted,
			tools::{
				geo::tests::{core, feed, mouse, only},
				route::pointer,
			},
		},
		model::{Form, Shape},
	};

	fn pen(x: f64, y: f64, time: f64) -> Pointer {
		Pointer { pressure: 0.6, ..pointer(PointerType::Pen, 3, x, y, time) }
	}

	/// Draws through `points` (8 ms apart from `start`) without lifting;
	/// the time of the last sample.
	fn stroke(tool: &mut Draw, core: &mut Core, points: &[DVec2], start: f64) -> f64 {
		let mut time = start;
		for (i, p) in points.iter().enumerate() {
			time = start + 8.0 * i as f64;
			feed(tool, core, if i == 0 { 'd' } else { 'm' }, &pen(p.x, p.y, time));
		}
		time
	}

	/// Points every 10 units along the polyline through `corners`.
	fn path(corners: &[DVec2]) -> Vec<DVec2> {
		let mut out = vec![corners[0]];
		for w in corners.windows(2) {
			let n = (w[0].distance(w[1]) / 10.0).ceil().max(1.0) as usize;
			out.extend((1..=n).map(|i| w[0].lerp(w[1], i as f64 / n as f64)));
		}
		out
	}

	fn rect_path() -> Vec<DVec2> {
		path(&[
			DVec2::new(100.0, 100.0),
			DVec2::new(300.0, 100.0),
			DVec2::new(300.0, 220.0),
			DVec2::new(100.0, 220.0),
			DVec2::new(100.0, 102.0),
		])
	}

	fn shapes(core: &Core) -> Vec<Shape> {
		core.doc.snapshot().shapes
	}

	/// Ticks the hold clock at `time` with the pen resting.
	fn tick(tool: &mut Draw, core: &mut Core, time: f64) -> bool {
		core.now = time;
		tool.tick(core)
	}

	#[test]
	fn a_stroke_draws_wet_and_commits_one_ink_shape_in_one_step() {
		let mut core = core();
		core.style.ink = 6.0;
		let mut tool = Draw::new(Pen::Ink);
		let points = path(&[DVec2::new(10.0, 10.0), DVec2::new(400.0, 60.0)]);
		let end = stroke(&mut tool, &mut core, &points, 0.0);
		assert!(core.overlay.wet.is_some(), "drawn wet while the pen is down");
		assert!(shapes(&core).is_empty(), "nothing committed mid-stroke");
		feed(&mut tool, &mut core, 'u', &pen(400.0, 60.0, end + 8.0));
		let shape = only(&core);
		let Kind::Ink(ink) = &shape.kind else {
			panic!("ink")
		};
		assert_eq!((ink.pen, ink.size, ink.color), (Pen::Ink, 6.0, core.style.color));
		assert_eq!(ink.pressure, crate::model::Pressure::Real, "the pen preset");
		assert_eq!((shape.x, shape.y), (10.0, 10.0), "rebased to the stroke's corner");
		assert!(core.overlay.wet.is_none() && core.overlay.progress.is_none());
		assert_eq!(core.outbox.len(), 1, "one change");
		assert!(core.selection.is_empty(), "drawing selects nothing");
		assert!(!tool.busy() && !tool.created(), "the draw tool stays armed");
	}

	#[test]
	fn a_tap_commits_a_dot() {
		// A3: a tap makes a visible one-point dot, not an invisible shape.
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		feed(&mut tool, &mut core, 'd', &mouse(50.0, 50.0, 0.0));
		feed(&mut tool, &mut core, 'u', &mouse(50.0, 50.0, 40.0));
		let shape = only(&core);
		let Kind::Ink(ink) = &shape.kind else {
			panic!("ink")
		};
		assert_eq!(ink.points.len(), 1);
		assert!(!ink::outline(ink).is_empty(), "the dot paints");
	}

	#[test]
	fn long_strokes_bake_wet_chunks_that_stay_shared() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Highlighter);
		let points: Vec<DVec2> = (0..400)
			.map(|i| DVec2::new(f64::from(i) * 3.0, (f64::from(i) * 0.1).sin() * 40.0))
			.collect();
		stroke(&mut tool, &mut core, &points[..300], 0.0);
		let early = core.overlay.wet.clone().expect("wet");
		assert!(!early.chunks.is_empty(), "a long stroke is baked in chunks");
		assert_eq!(early.pen, Pen::Highlighter);
		feed(&mut tool, &mut core, 'm', &mouse(points[300].x, points[300].y, 2400.0));
		let later = core.overlay.wet.clone().expect("wet");
		assert!(Arc::ptr_eq(&early.chunks[0], &later.chunks[0]), "baked chunks are reused");
	}

	#[test]
	fn predicted_samples_draw_ahead_but_never_commit() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		let points = path(&[DVec2::ZERO, DVec2::new(100.0, 0.0)]);
		let end = stroke(&mut tool, &mut core, &points, 0.0);
		let plain = core
			.overlay
			.wet
			.clone()
			.expect("wet")
			.tail
			.bounds()
			.expect("tail");
		let mut ahead = pen(100.0, 0.0, end + 8.0);
		ahead.predicted = vec![Predicted { pos: DVec2::new(120.0, 0.0), pressure: 0.6 }];
		feed(&mut tool, &mut core, 'm', &ahead);
		let wet = core
			.overlay
			.wet
			.clone()
			.expect("wet")
			.tail
			.bounds()
			.expect("tail");
		assert!(wet.max().x > plain.max().x + 10.0, "the prediction extends the wet tip");
		feed(&mut tool, &mut core, 'u', &pen(100.0, 0.0, end + 16.0));
		let shape = only(&core);
		let Kind::Ink(ink) = &shape.kind else {
			panic!("ink")
		};
		assert!(
			ink.points
				.iter()
				.all(|p| f64::from(p.x) + shape.x <= 100.0 + 1e-3)
		);
	}

	#[test]
	fn holding_a_rect_stroke_still_snaps_it_to_a_rect() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		let end = stroke(&mut tool, &mut core, &rect_path(), 0.0);
		assert!(tick(&mut tool, &mut core, end + 60.0), "the hold clock wants ticks");
		assert!(core.overlay.progress.is_none(), "no arc before 120 ms");
		tick(&mut tool, &mut core, end + 200.0);
		let (_, progress) = core.overlay.progress.expect("the arc shows");
		assert!(progress > 0.0 && progress < 1.0);
		let ghost = core.overlay.previews.first().expect("a ghost");
		assert_eq!(ghost.alpha, GHOST_ALPHA);
		assert!(matches!(ghost.shape.kind, Kind::Geo(Geo { form: Form::Rect, .. })));
		assert!(core.overlay.wet.is_some(), "the ink stays until the snap");
		assert!(!tick(&mut tool, &mut core, end + 520.0), "snapped: no more ticks");
		assert!(core.overlay.wet.is_none());
		assert_eq!(core.overlay.previews[0].alpha, 1.0);
		assert!(shapes(&core).is_empty(), "the figure commits on release");
		feed(&mut tool, &mut core, 'u', &pen(100.0, 102.0, end + 530.0));
		let shape = only(&core);
		let Kind::Geo(geo) = &shape.kind else {
			panic!("a rect, got {:?}", shape.kind)
		};
		assert_eq!(geo.form, Form::Rect);
		assert!((geo.w - 200.0).abs() < 12.0 && (geo.h - 120.0).abs() < 12.0, "{geo:?}");
		assert_eq!(geo.fill, None);
		assert_eq!(geo.stroke, super::stroke(&core));
		assert_eq!(core.outbox.len(), 1, "one step");
		assert!(core.overlay.previews.is_empty());
	}

	#[test]
	fn moving_after_the_snap_scales_the_figure_about_its_center() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		let end = stroke(&mut tool, &mut core, &rect_path(), 0.0);
		tick(&mut tool, &mut core, end + 200.0);
		tick(&mut tool, &mut core, end + 520.0);
		let Kind::Geo(before) = core.overlay.previews[0].shape.kind.clone() else {
			panic!("a rect");
		};
		let snapped = &core.overlay.previews[0].shape;
		let center = DVec2::new(snapped.x, snapped.y) + DVec2::new(before.w, before.h) * 0.5;
		// The pen rests at (100, 102); pull it twice as far from the center.
		let pulled = center + (DVec2::new(100.0, 102.0) - center) * 2.0;
		feed(&mut tool, &mut core, 'm', &pen(pulled.x, pulled.y, end + 560.0));
		feed(&mut tool, &mut core, 'u', &pen(pulled.x, pulled.y, end + 570.0));
		let shape = only(&core);
		let Kind::Geo(after) = &shape.kind else {
			panic!("a rect")
		};
		assert!((after.w - before.w * 2.0).abs() < 1e-6 && (after.h - before.h * 2.0).abs() < 1e-6);
		assert!(shape.rotation.abs() < 1e-6, "pulled straight out: no turn");
		let middle = DVec2::new(shape.x, shape.y) + DVec2::new(after.w, after.h) * 0.5;
		assert!(middle.distance(center) < 1e-6, "scaled about its center");
	}

	#[test]
	fn two_strokes_join_into_one_figure() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		let first =
			path(&[DVec2::new(100.0, 100.0), DVec2::new(300.0, 100.0), DVec2::new(300.0, 220.0)]);
		let end = stroke(&mut tool, &mut core, &first, 0.0);
		feed(&mut tool, &mut core, 'u', &pen(300.0, 220.0, end + 8.0));
		assert_eq!(shapes(&core).len(), 1);
		let second =
			path(&[DVec2::new(300.0, 220.0), DVec2::new(100.0, 220.0), DVec2::new(100.0, 102.0)]);
		let end = stroke(&mut tool, &mut core, &second, end + 300.0);
		tick(&mut tool, &mut core, end + 200.0);
		tick(&mut tool, &mut core, end + 520.0);
		assert_eq!(core.overlay.hidden.len(), 1, "the joined stroke hides while snapped");
		feed(&mut tool, &mut core, 'u', &pen(100.0, 102.0, end + 530.0));
		let shape = only(&core);
		assert!(matches!(shape.kind, Kind::Geo(Geo { form: Form::Rect, .. })), "{shape:?}");
		assert!(core.overlay.hidden.is_empty());
	}

	#[test]
	fn a_held_scribble_stays_ink() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		let zigzag: Vec<DVec2> = (0..40)
			.map(|i| DVec2::new(100.0 + f64::from(i) * 4.0, if i % 2 == 0 { 100.0 } else { 160.0 }))
			.collect();
		let end = stroke(&mut tool, &mut core, &zigzag, 0.0);
		tick(&mut tool, &mut core, end + 200.0);
		assert!(core.overlay.previews.is_empty(), "no ghost for a scribble");
		tick(&mut tool, &mut core, end + 600.0);
		let last = zigzag[zigzag.len() - 1];
		feed(&mut tool, &mut core, 'u', &pen(last.x, last.y, end + 610.0));
		assert!(matches!(only(&core).kind, Kind::Ink(_)));
	}

	#[test]
	fn moving_again_drops_the_ghost_and_restarts_the_clock() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		let end = stroke(&mut tool, &mut core, &rect_path(), 0.0);
		tick(&mut tool, &mut core, end + 200.0);
		assert_eq!(core.overlay.previews.len(), 1);
		feed(&mut tool, &mut core, 'm', &pen(140.0, 140.0, end + 210.0));
		assert!(core.overlay.previews.is_empty() && core.overlay.progress.is_none());
		tick(&mut tool, &mut core, end + 500.0);
		assert!(core.overlay.wet.is_some(), "the clock restarted at the move");
	}

	#[test]
	fn the_highlighter_never_snaps() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Highlighter);
		let end = stroke(&mut tool, &mut core, &rect_path(), 0.0);
		assert!(!tick(&mut tool, &mut core, end + 600.0));
		feed(&mut tool, &mut core, 'u', &pen(100.0, 102.0, end + 610.0));
		let shape = only(&core);
		let Kind::Ink(ink) = &shape.kind else {
			panic!("ink")
		};
		assert_eq!(ink.pen, Pen::Highlighter);
		assert_eq!(ink.size, core.style.highlighter * ink::HIGHLIGHTER_SCALE);
	}

	#[test]
	fn shift_draws_one_straight_segment() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		let shift = Modifiers { shift: true, ..Modifiers::default() };
		feed(&mut tool, &mut core, 'd', &Pointer { mods: shift, ..mouse(0.0, 0.0, 0.0) });
		for (i, y) in [3.0, -2.0, 4.0, 1.0].into_iter().enumerate() {
			let x = 50.0 * (i + 1) as f64;
			let p = Pointer { mods: shift, ..mouse(x, y, 10.0 * (i + 1) as f64) };
			feed(&mut tool, &mut core, 'm', &p);
		}
		feed(&mut tool, &mut core, 'u', &Pointer { mods: shift, ..mouse(200.0, 1.0, 60.0) });
		let Kind::Ink(ink) = only(&core).kind else {
			panic!("ink")
		};
		assert_eq!(ink.points.len(), 2, "one segment");
		assert_eq!(ink.points[1].y, ink.points[0].y, "snapped level");
	}

	#[test]
	fn escape_cancels_the_stroke() {
		let mut core = core();
		let mut tool = Draw::new(Pen::Ink);
		stroke(&mut tool, &mut core, &rect_path(), 0.0);
		assert!(tool.key(&mut core, &Key::Escape, Modifiers::default(), true));
		assert!(!tool.busy());
		assert!(core.overlay.wet.is_none() && core.overlay.previews.is_empty());
		feed(&mut tool, &mut core, 'u', &pen(100.0, 102.0, 1000.0));
		assert!(shapes(&core).is_empty() && core.outbox.is_empty());
	}
}
