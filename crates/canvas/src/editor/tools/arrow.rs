//! Arrows that attach to shapes, and plain lines.

use glam::DVec2;
use stencil_ui::{Cursor, Key, Modifiers};

use super::{
	Gesture, Input,
	geo::{Draft, stroke},
};
use crate::{
	editor::Core,
	geom,
	model::{Arrow, Bind, Heads, Id, Kind, Line, Terminal},
};

/// A release closer than this (view px) to the press is a click: no shape.
const CLICK_PX: f64 = 2.0;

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
				let start = terminal(core, drag.target, drag.start, end, drag.start, false);
				let tip = terminal(core, target, end, drag.start, drag.start, same);
				(Kind::Arrow(Arrow { start, end: tip, ..arrow.clone() }), target)
			},
			other => (other.clone(), None),
		};
		core.overlay.target = target;
		if let Some(drag) = &mut self.drag {
			*drag.draft.kind_mut() = kind;
			core.overlay.previews = vec![drag.draft.preview(1.0)];
		}
	}

	fn clear(core: &mut Core) {
		core.overlay.previews.clear();
		core.overlay.target = None;
	}
}

/// The terminal of an end dropped at page point `at`, attached to
/// `target` (aimed at `toward`, page), local to a shape at page `origin`.
/// `pin` attaches exactly at the drop point.
fn terminal(
	core: &Core,
	target: Option<Id>,
	at: DVec2,
	toward: DVec2,
	origin: DVec2,
	pin: bool,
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
	let point = geom::bind_point(shape, &bind, to_local.transform_point2(toward));
	Terminal { point: to_page.transform_point2(point) - origin, bind: Some(bind) }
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
		assert_eq!(core.overlay.target, None, "empty space highlights nothing");
		feed(&mut tool, &mut core, 'm', &mouse(350.0, 50.0, 20.0));
		assert_eq!(core.overlay.target, Some(b), "the prospective end target");
		feed(&mut tool, &mut core, 'u', &mouse(350.0, 50.0, 30.0));
		let [(shape, arrow)] = arrows(&core).try_into().expect("one arrow");
		assert_eq!(arrow.start.bind.map(|b| b.target), Some(a));
		assert_eq!(arrow.end.bind.map(|b| b.target), Some(b));
		// Center drops aim at the outlines: the ends sit on the facing edges.
		let start = DVec2::new(shape.x, shape.y) + arrow.start.point;
		let end = DVec2::new(shape.x, shape.y) + arrow.end.point;
		assert!((start - DVec2::new(100.0, 50.0)).length() < 1e-6, "{start}");
		assert!((end - DVec2::new(300.0, 50.0)).length() < 1e-6, "{end}");
		assert_eq!(core.selection, vec![shape.id]);
		assert!(tool.created());
		assert_eq!(core.overlay.target, None);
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
		assert_eq!(core.overlay.target, None);

		let mut core = super::super::geo::tests::core();
		let mut arrow = Connector::new(false);
		drag(&mut arrow, &mut core, &[mouse(10.0, 10.0, 0.0), mouse(11.0, 10.0, 10.0)]);
		assert!(core.doc.snapshot().shapes.is_empty(), "a degenerate click deletes the draft");
		assert!(!arrow.created() && core.outbox.is_empty());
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
