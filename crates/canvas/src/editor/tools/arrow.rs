//! Arrows that attach to shapes, and plain lines.

use glam::{DAffine2, DVec2};
use stencil_ui::{Cursor, Key, Modifiers};

use super::{
	Gesture, Input,
	geo::{Draft, stroke},
};
use crate::{
	editor::Core,
	geom,
	model::{Arrow, Bind, Heads, Id, Kind, Line, Route, Terminal},
};

/// A release closer than this (view px) to the press is a click: no shape.
const CLICK_PX: f64 = 2.0;
/// How far past a drawn connector's end a shape still catches it, view px
/// (a stroke that stops just short of a box).
const REACH_PX: f64 = 12.0;

/// Arrows that attach to shapes, and plain lines.
#[derive(Debug)]
pub struct Connector {
	line:    bool,
	drag:    Option<Drag>,
	created: bool,
}

/// A connector being dragged out.
#[derive(Debug)]
struct Drag {
	draft:  Draft,
	/// The press, page.
	start:  DVec2,
	/// The shape the start attaches to.
	target: Option<Id>,
}

impl Connector {
	/// The tool.
	pub const fn new(line: bool) -> Self {
		Self { line, drag: None, created: false }
	}

	/// Points the draft from its start to page point `end`, attaching an
	/// arrow's end to the shape under it.
	fn aim(&mut self, core: &mut Core, end: DVec2) {
		let Some(drag) = &self.drag else {
			return;
		};
		let local = end - drag.start;
		let (kind, target) = match drag.draft.kind() {
			Kind::Line(line) => (Kind::Line(Line { end: local, ..line.clone() }), None),
			Kind::Arrow(arrow) => {
				let target = core.bindable_at(end, &[]);
				// Both ends on one shape: the end pins where it was dropped
				// so the arrow never collapses onto the outline (B2).
				let same = target.is_some() && target == drag.target;
				let width = arrow.stroke.width;
				let start = terminal(core, drag.target, drag.start, end, drag.start, false, width);
				let tip = terminal(core, target, end, drag.start, drag.start, same, width);
				(Kind::Arrow(Arrow { start, end: tip, ..arrow.clone() }), target)
			},
			other => (other.clone(), None),
		};
		core.overlay.targets = target.into_iter().collect();
		if let Some(drag) = &mut self.drag {
			*drag.draft.kind_mut() = kind;
			core.overlay.previews = vec![drag.draft.preview(1.0)];
		}
	}

	fn clear(core: &mut Core) {
		core.overlay.previews.clear();
		core.overlay.targets.clear();
	}
}

/// The terminal of an end dropped at page point `at`, attached to
/// `target` (aimed at `toward`, page), local to a shape at page `origin`,
/// for an arrow `width` wide. `pin` attaches exactly at the drop point.
fn terminal(
	core: &Core,
	target: Option<Id>,
	at: DVec2,
	toward: DVec2,
	origin: DVec2,
	pin: bool,
	width: f32,
) -> Terminal {
	let unbound = Terminal { point: at - origin, bind: None };
	let Some((id, shape)) = target.and_then(|id| Some((id, core.doc.shape(id)?))) else {
		return unbound;
	};
	let to_page = core.doc.transform(id);
	let to_local = to_page.inverse();
	let local = to_local.transform_point2(at);
	let (anchor, precise) = if pin {
		let frame = geom::frame(shape);
		let size = DVec2::new(frame.w, frame.h).max(DVec2::splat(f64::MIN_POSITIVE));
		(((local - frame.min()) / size).clamp(DVec2::ZERO, DVec2::ONE), true)
	} else {
		geom::bind_at(shape, local, core.camera.zoom)
	};
	let bind = Bind { target: id, anchor, precise };
	let gap = geom::bind_gap(shape, width);
	let point = geom::bind_point(shape, &bind, to_local.transform_point2(toward), gap);
	Terminal { point: to_page.transform_point2(point) - origin, bind: Some(bind) }
}

/// Binds a snapped straight connector (a held stroke recognized as an
/// arrow or a line) to the shapes its ends start and end on, as the arrow
/// tool would: an arrow binds every end on a shape; a line joining two
/// shapes becomes a head-less bound arrow, a line touching at most one
/// stays a line. Ends both on one shape bind nothing. A bound end aims
/// from its shape's center at the outline, so the connector stays tidy as
/// the shapes move. The shapes it bound to.
pub(super) fn bind_figure(core: &Core, draft: &mut Draft) -> Vec<Id> {
	let (from, to, line, width) = match draft.kind() {
		Kind::Arrow(a) => (a.start.point, a.end.point, None, a.stroke.width),
		Kind::Line(l) => (l.start, l.end, Some((l.stroke, l.heads)), l.stroke.width),
		_ => return Vec::new(),
	};
	let m = DAffine2::from_angle_translation(draft.rotation, draft.origin);
	let ends = [m.transform_point2(from), m.transform_point2(to)];
	let out = (ends[1] - ends[0]).normalize_or_zero();
	let reach = REACH_PX / core.camera.zoom;
	let catch = |at: DVec2, out: DVec2| {
		core
			.bindable_at(at, &[])
			.or_else(|| core.bindable_at(at + out * reach, &[]))
	};
	let targets = [catch(ends[0], -out), catch(ends[1], out)];
	let bound = targets.iter().flatten().count();
	if bound == 0 || targets[0] == targets[1] || (line.is_some() && bound < 2) {
		return Vec::new();
	}
	let center = |id: Id| {
		let shape = core.doc.shape(id)?;
		Some(
			core
				.doc
				.transform(id)
				.transform_point2(geom::frame(shape).center()),
		)
	};
	let aims = [0, 1].map(|i| targets[i].and_then(center).unwrap_or(ends[i]));
	let terminal = |i: usize| -> (DVec2, Option<Bind>) {
		let Some((id, shape)) = targets[i].and_then(|id| Some((id, core.doc.shape(id)?))) else {
			return (ends[i], None);
		};
		let bind = Bind { target: id, anchor: DVec2::splat(0.5), precise: false };
		let to_page = core.doc.transform(id);
		let toward = to_page.inverse().transform_point2(aims[1 - i]);
		let gap = geom::bind_gap(shape, width);
		(to_page.transform_point2(geom::bind_point(shape, &bind, toward, gap)), Some(bind))
	};
	let (start, end) = (terminal(0), terminal(1));
	let mut arrow = match (draft.kind(), line) {
		(Kind::Arrow(a), _) => a.clone(),
		(_, Some((stroke, heads))) => Arrow {
			start: Terminal { point: DVec2::ZERO, bind: None },
			end: Terminal { point: DVec2::ZERO, bind: None },
			route: Route::Straight,
			bend: None,
			waypoints: Vec::new(),
			stroke,
			heads,
			label: String::new(),
		},
		_ => return Vec::new(),
	};
	arrow.start = Terminal { point: DVec2::ZERO, bind: start.1 };
	arrow.end = Terminal { point: end.0 - start.0, bind: end.1 };
	draft.origin = start.0;
	draft.rotation = 0.0;
	*draft.kind_mut() = Kind::Arrow(arrow);
	targets.into_iter().flatten().collect()
}

/// Shows the snapped `draft` as it would be created: a straight connector
/// with its ends already bound ([`bind_figure`]) and the shapes they bind
/// to highlighted, so the pen sees what it gets.
pub(super) fn show_bound(core: &mut Core, draft: &Draft) {
	let mut bound = draft.clone();
	core.overlay.targets = bind_figure(core, &mut bound);
	core.overlay.previews = vec![bound.preview(1.0)];
}

impl Gesture for Connector {
	fn down(&mut self, core: &mut Core, input: Input<'_>) {
		let stroke = stroke(core);
		let (kind, target) = if self.line {
			let line = Line { start: DVec2::ZERO, end: DVec2::ZERO, stroke, heads: Heads::default() };
			(Kind::Line(line), None)
		} else {
			let open = Terminal { point: DVec2::ZERO, bind: None };
			let arrow = Arrow {
				start: open,
				end: open,
				route: core.style.route,
				bend: None,
				waypoints: Vec::new(),
				stroke,
				heads: core.style.heads,
				label: String::new(),
			};
			(Kind::Arrow(arrow), core.bindable_at(input.page, &[]))
		};
		let draft = Draft::new(core, kind, input.page);
		self.drag = Some(Drag { draft, start: input.page, target });
		self.aim(core, input.page);
	}

	fn moved(&mut self, core: &mut Core, input: Input<'_>) {
		self.aim(core, input.page);
	}

	fn up(&mut self, core: &mut Core, input: Input<'_>) {
		let Some(start) = self.drag.as_ref().map(|d| d.start) else {
			return;
		};
		if start.distance(input.page) * core.camera.zoom < CLICK_PX {
			self.cancel(core);
			return;
		}
		self.aim(core, input.page);
		self.finish(core);
	}

	fn cancel(&mut self, core: &mut Core) {
		if self.drag.take().is_some() {
			Self::clear(core);
		}
	}

	fn finish(&mut self, core: &mut Core) {
		let Some(drag) = self.drag.take() else {
			return;
		};
		Self::clear(core);
		drag.draft.create(core, None, true);
		self.created = true;
	}

	fn key(&mut self, core: &mut Core, key: &Key, _mods: Modifiers, down: bool) -> bool {
		if down && *key == Key::Escape && self.busy() {
			self.cancel(core);
			return true;
		}
		false
	}

	fn busy(&self) -> bool {
		self.drag.is_some()
	}

	fn created(&mut self) -> bool {
		std::mem::take(&mut self.created)
	}

	fn cursor(&self, _core: &Core) -> Cursor {
		Cursor::Crosshair
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		editor::tools::geo::tests::{core, drag, feed, mouse, only},
		model::{Change, Form, Geo, Label, Op, Shape, Stroke},
	};

	fn rect(core: &mut Core, x: f64, y: f64) -> Id {
		let geo = Geo {
			form:   Form::Rect,
			w:      100.0,
			h:      100.0,
			stroke: Stroke::default(),
			fill:   None,
			label:  Label::default(),
		};
		let shape = core.new_shape(Kind::Geo(geo), DVec2::new(x, y));
		let id = shape.id;
		core.commit(Change::from(Op::Put(shape)));
		core.mark();
		core.outbox.clear();
		id
	}

	fn arrows(core: &Core) -> Vec<(Shape, Arrow)> {
		core
			.doc
			.snapshot()
			.shapes
			.into_iter()
			.filter_map(|s| match &s.kind {
				Kind::Arrow(a) => Some((s.clone(), a.clone())),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn an_arrow_between_two_shapes_binds_both_ends_and_is_selected() {
		let mut core = core();
		let a = rect(&mut core, 0.0, 0.0);
		let b = rect(&mut core, 300.0, 0.0);
		let mut tool = Connector::new(false);
		feed(&mut tool, &mut core, 'd', &mouse(50.0, 50.0, 0.0));
		feed(&mut tool, &mut core, 'm', &mouse(200.0, 50.0, 10.0));
		assert!(core.overlay.targets.is_empty(), "empty space highlights nothing");
		feed(&mut tool, &mut core, 'm', &mouse(350.0, 50.0, 20.0));
		assert_eq!(core.overlay.targets, vec![b], "the prospective end target");
		feed(&mut tool, &mut core, 'u', &mouse(350.0, 50.0, 30.0));
		let [(shape, arrow)] = arrows(&core).try_into().expect("one arrow");
		assert_eq!(arrow.start.bind.map(|b| b.target), Some(a));
		assert_eq!(arrow.end.bind.map(|b| b.target), Some(b));
		// Center drops aim at the outlines: the ends sit just off the facing
		// edges, clear of the borders.
		let start = DVec2::new(shape.x, shape.y) + arrow.start.point;
		let end = DVec2::new(shape.x, shape.y) + arrow.end.point;
		let gap = geom::bind_gap(core.doc.shape(a).expect("A"), arrow.stroke.width);
		assert!(gap > 4.0);
		assert!((start - DVec2::new(100.0 + gap, 50.0)).length() < 1e-6, "{start}");
		assert!((end - DVec2::new(300.0 - gap, 50.0)).length() < 1e-6, "{end}");
		assert_eq!(core.selection, vec![shape.id]);
		assert!(tool.created());
		assert!(core.overlay.targets.is_empty());
		assert!(core.overlay.previews.is_empty());
		assert_eq!(core.outbox.len(), 1);
	}

	#[test]
	fn both_ends_on_one_shape_never_collapse() {
		// B2: both ends near one shape's center.
		let mut core = core();
		let a = rect(&mut core, 0.0, 0.0);
		let mut tool = Connector::new(false);
		drag(&mut tool, &mut core, &[mouse(50.0, 50.0, 0.0), mouse(58.0, 50.0, 10.0)]);
		let [(_, arrow)] = arrows(&core).try_into().expect("one arrow");
		let end = arrow.end.bind.expect("bound");
		assert_eq!(end.target, a);
		assert!(end.precise, "the end pins where it was dropped");
		assert!(arrow.start.point.distance(arrow.end.point) > 1.0);
	}

	#[test]
	fn lines_never_bind_and_clicks_make_nothing() {
		let mut core = core();
		rect(&mut core, 0.0, 0.0);
		let mut line = Connector::new(true);
		drag(&mut line, &mut core, &[mouse(50.0, 50.0, 0.0), mouse(250.0, 80.0, 10.0)]);
		let lines: Vec<Line> = core
			.doc
			.snapshot()
			.shapes
			.into_iter()
			.filter_map(|s| match s.kind {
				Kind::Line(l) => Some(l),
				_ => None,
			})
			.collect();
		assert_eq!(lines.len(), 1);
		assert_eq!(lines[0].end, DVec2::new(200.0, 30.0));
		assert!(core.overlay.targets.is_empty());

		let mut core = super::super::geo::tests::core();
		let mut arrow = Connector::new(false);
		drag(&mut arrow, &mut core, &[mouse(10.0, 10.0, 0.0), mouse(11.0, 10.0, 10.0)]);
		assert!(core.doc.snapshot().shapes.is_empty(), "a degenerate click deletes the draft");
		assert!(!arrow.created() && core.outbox.is_empty());
	}

	/// Draws a stroke through `corners` with the pen, holds it until it
	/// snaps to a figure and lifts.
	fn held(core: &mut Core, corners: &[DVec2]) {
		let mut tool = super::super::draw::Draw::new(crate::model::Pen::Ink);
		let mut points = vec![corners[0]];
		for w in corners.windows(2) {
			let n = (w[0].distance(w[1]) / 10.0).ceil().max(1.0) as usize;
			points.extend((1..=n).map(|i| w[0].lerp(w[1], i as f64 / n as f64)));
		}
		let pen = |p: DVec2, time: f64| crate::editor::Pointer {
			pressure: 0.6,
			..crate::editor::tools::route::pointer(stencil_ui::PointerType::Pen, 3, p.x, p.y, time)
		};
		let mut time = 0.0;
		for (i, &p) in points.iter().enumerate() {
			time = 8.0 * i as f64;
			feed(&mut tool, core, if i == 0 { 'd' } else { 'm' }, &pen(p, time));
		}
		for t in [200.0, 520.0] {
			core.now = time + t;
			tool.tick(core);
		}
		let last = *points.last().expect("points");
		feed(&mut tool, core, 'u', &pen(last, time + 530.0));
	}

	/// The arrow's ends, page.
	fn ends(shape: &Shape, arrow: &Arrow) -> [DVec2; 2] {
		let at = DVec2::new(shape.x, shape.y);
		[at + arrow.start.point, at + arrow.end.point]
	}

	#[test]
	fn a_held_arrow_stroke_from_box_to_box_binds_both_ends_and_follows() {
		let mut core = core();
		let a = rect(&mut core, 0.0, 0.0);
		let b = rect(&mut core, 300.0, 0.0);
		// From inside A to just short of B, with a hooked head.
		held(&mut core, &[
			DVec2::new(50.0, 50.0),
			DVec2::new(294.0, 50.0),
			DVec2::new(270.0, 32.0),
			DVec2::new(294.0, 50.0),
			DVec2::new(270.0, 68.0),
		]);
		let [(shape, arrow)] = arrows(&core).try_into().expect("one arrow");
		assert_eq!(arrow.start.bind.map(|b| b.target), Some(a));
		assert_eq!(arrow.end.bind.map(|b| b.target), Some(b));
		let [start, end] = ends(&shape, &arrow);
		let gap = geom::bind_gap(core.doc.shape(a).expect("A"), arrow.stroke.width);
		assert!(start.distance(DVec2::new(100.0 + gap, 50.0)) < 1e-6, "off A's edge: {start}");
		assert!(end.distance(DVec2::new(300.0 - gap, 50.0)) < 1e-6, "off B's edge: {end}");
		assert_ne!(arrow.heads.end, crate::model::Head::None);

		// A moves down: the arrow follows.
		let mut moved = core.doc.shape(a).expect("A").clone();
		moved.y = 200.0;
		core.commit(Change::from(Op::Put(moved)));
		let [(shape, arrow)] = arrows(&core).try_into().expect("one arrow");
		let [start, end] = ends(&shape, &arrow);
		assert_eq!(arrow.start.bind.map(|b| b.target), Some(a));
		assert!(start.y > 100.0 && start.x >= 50.0, "left A's old place: {start}");
		assert!(end.x < 299.0 && end.x >= 300.0 - gap, "still off B's left edge: {end}");
	}

	#[test]
	fn a_held_line_binds_only_between_two_shapes() {
		let mut core = core();
		let a = rect(&mut core, 0.0, 0.0);
		let b = rect(&mut core, 300.0, 0.0);
		held(&mut core, &[DVec2::new(50.0, 50.0), DVec2::new(350.0, 50.0)]);
		let [(_, arrow)] = arrows(&core)
			.try_into()
			.expect("a line between shapes is an arrow");
		assert_eq!(arrow.heads, Heads::default(), "head-less");
		assert_eq!(arrow.route, Route::Straight);
		assert_eq!([arrow.start.bind.map(|b| b.target), arrow.end.bind.map(|b| b.target)], [
			Some(a),
			Some(b)
		]);

		let mut core = super::super::geo::tests::core();
		rect(&mut core, 0.0, 0.0);
		held(&mut core, &[DVec2::new(50.0, 250.0), DVec2::new(50.0, 50.0)]);
		assert!(arrows(&core).is_empty(), "touching one shape: still a line");
		let snapshot = core.doc.snapshot();
		let lines = snapshot
			.shapes
			.iter()
			.filter(|s| matches!(s.kind, Kind::Line(_)));
		assert_eq!(lines.count(), 1);
	}

	#[test]
	fn an_arrow_takes_the_style() {
		let mut core = core();
		core.style.width = 5.0;
		let mut tool = Connector::new(false);
		drag(&mut tool, &mut core, &[mouse(0.0, 0.0, 0.0), mouse(100.0, 0.0, 10.0)]);
		let shape = only(&core);
		let Kind::Arrow(arrow) = shape.kind else {
			panic!("an arrow")
		};
		assert_eq!(arrow.stroke.width, 5.0);
		assert_eq!(arrow.heads, core.style.heads);
		assert_eq!(arrow.route, core.style.route);
		assert!(arrow.label.is_empty() && core.editing.is_none(), "no label editing");
	}
}
