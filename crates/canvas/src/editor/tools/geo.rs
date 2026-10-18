//! Drag (or click) out a box shape, and the draft every creation tool
//! draws from the overlay until it commits.

use glam::DVec2;
use stencil_ui::{Cursor, Modifiers};

use super::{Gesture, Input};
use crate::{
	editor::Core,
	geom::Rect,
	model::{Change, Form, Geo, Id, Kind, Label, Op, Shape, Stroke},
	overlay::{Pill, Preview},
};

/// A click (no drag past this many view px) places a default box.
const CLICK_PX: f64 = 4.0;
/// The box a click places, centered on it.
const DEFAULT_SIZE: DVec2 = DVec2::new(160.0, 100.0);
/// The size readout sits this far (view px) below the box.
const PILL_GAP_PX: f64 = 20.0;

/// A shape being created: drawn from the overlay in page space while the
/// gesture runs, committed once when it ends.
#[derive(Clone, Debug)]
pub(super) struct Draft {
	/// Identity, parent, paint order and opacity from [`Core::new_shape`];
	/// its kind is the draft's.
	base:         Shape,
	/// Page position of the local origin.
	pub origin:   DVec2,
	/// Page rotation, radians.
	pub rotation: f64,
}

impl Draft {
	/// A draft of `kind` with its local origin at page point `origin`.
	pub fn new(core: &mut Core, kind: Kind, origin: DVec2) -> Self {
		Self { base: core.new_shape(kind, origin), origin, rotation: 0.0 }
	}

	/// The shape's kind.
	pub const fn kind(&self) -> &Kind {
		&self.base.kind
	}

	/// The shape's kind, to change.
	pub const fn kind_mut(&mut self) -> &mut Kind {
		&mut self.base.kind
	}

	/// The draft as the overlay draws it (on the page).
	pub fn preview(&self, alpha: f32) -> Preview {
		let shape = Shape {
			parent: None,
			x: self.origin.x,
			y: self.origin.y,
			rotation: self.rotation,
			..self.base.clone()
		};
		Preview { shape, alpha }
	}

	/// The shape as it goes into the document (local to its group).
	pub fn shape(&self, core: &Core) -> Shape {
		let local = core
			.parent_transform(self.base.parent)
			.inverse()
			.transform_point2(self.origin);
		Shape {
			x: local.x,
			y: local.y,
			rotation: self.base.rotation + self.rotation,
			..self.base.clone()
		}
	}

	/// Commits the shape as one undo step with `remove` gone, selecting it
	/// when `select`.
	pub fn create(&self, core: &mut Core, remove: Option<Id>, select: bool) -> Id {
		let shape = self.shape(core);
		let id = shape.id;
		let mut ops: Vec<Op> = remove.into_iter().map(Op::Remove).collect();
		ops.push(Op::Put(shape));
		core.mark();
		core.commit(Change { ops });
		if select {
			core.set_selection(vec![id]);
		}
		core.mark();
		id
	}
}

/// The outline stroke new shapes take.
pub(super) const fn stroke(core: &Core) -> Stroke {
	Stroke { color: core.style.color, width: core.style.width, dash: core.style.dash }
}

/// Drag (or click) out a box shape.
#[derive(Debug)]
pub struct GeoTool {
	form:    Form,
	/// The box being dragged and where the drag began (page).
	drag:    Option<(Draft, DVec2)>,
	created: bool,
}

impl GeoTool {
	/// The tool.
	pub const fn new(form: crate::model::Form) -> Self {
		Self { form, drag: None, created: false }
	}

	/// Sizes the draft to the drag from `start` to `p`: shift makes it
	/// square, ⌥ grows it from `start` as its center.
	fn update(core: &mut Core, draft: &mut Draft, start: DVec2, p: DVec2, mods: Modifiers) {
		let b = drag_box(start, p, mods);
		draft.origin = b.min();
		if let Kind::Geo(geo) = draft.kind_mut() {
			geo.w = b.w.max(1.0);
			geo.h = b.h.max(1.0);
		}
		core.overlay.previews = vec![draft.preview(1.0)];
		let below = core.camera.to_view(DVec2::new(b.center().x, b.max().y));
		core.overlay.pill = Some(Pill {
			text: format!("{} × {}", b.w.max(1.0).round(), b.h.max(1.0).round()),
			at:   below + DVec2::new(0.0, PILL_GAP_PX),
		});
	}

	fn clear(core: &mut Core) {
		core.overlay.previews.clear();
		core.overlay.pill = None;
	}
}

/// The box a drag from `start` to `p` spans: shift squares it, ⌥ centers
/// it on `start`.
fn drag_box(start: DVec2, p: DVec2, mods: Modifiers) -> Rect {
	let mut d = p - start;
	if mods.shift {
		let side = d.x.abs().max(d.y.abs());
		d = DVec2::new(side.copysign(d.x), side.copysign(d.y));
	}
	if mods.alt {
		let half = d.abs();
		Rect::new(start.x - half.x, start.y - half.y, half.x * 2.0, half.y * 2.0)
	} else {
		Rect::new(start.x, start.y, d.x, d.y)
	}
}

impl Gesture for GeoTool {
	fn down(&mut self, core: &mut Core, input: Input<'_>) {
		let geo = Geo {
			form:   self.form,
			w:      1.0,
			h:      1.0,
			stroke: stroke(core),
			fill:   core.style.fill.filter(|_| !self.form.is_open()),
			label:  Label { text: String::new(), style: core.style.text },
		};
		let mut draft = Draft::new(core, Kind::Geo(geo), input.page);
		Self::update(core, &mut draft, input.page, input.page, input.pointer.mods);
		self.drag = Some((draft, input.page));
	}

	fn moved(&mut self, core: &mut Core, input: Input<'_>) {
		if let Some((draft, start)) = &mut self.drag {
			Self::update(core, draft, *start, input.page, input.pointer.mods);
		}
	}

	fn up(&mut self, core: &mut Core, input: Input<'_>) {
		let Some((mut draft, start)) = self.drag.take() else {
			return;
		};
		let travel = (input.page - start).abs() * core.camera.zoom;
		if travel.x < CLICK_PX && travel.y < CLICK_PX {
			draft.origin = start - DEFAULT_SIZE * 0.5;
			if let Kind::Geo(geo) = draft.kind_mut() {
				geo.w = DEFAULT_SIZE.x;
				geo.h = DEFAULT_SIZE.y;
			}
		} else {
			Self::update(core, &mut draft, start, input.page, input.pointer.mods);
		}
		Self::clear(core);
		draft.create(core, None, true);
		self.created = true;
	}

	fn cancel(&mut self, core: &mut Core) {
		if self.drag.take().is_some() {
			Self::clear(core);
		}
	}

	fn finish(&mut self, core: &mut Core) {
		let Some((draft, _)) = self.drag.take() else {
			return;
		};
		Self::clear(core);
		draft.create(core, None, true);
		self.created = true;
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
pub(super) mod tests {
	use stencil_ui::PointerType;

	use super::*;
	use crate::{
		editor::{Pointer, tools::route::pointer},
		model::Snapshot,
	};

	/// A core over an empty document.
	pub fn core() -> Core {
		Core::new(Snapshot::default(), 7)
	}

	/// A mouse event at view point (`x`, `y`) at `time`.
	pub fn mouse(x: f64, y: f64, time: f64) -> Pointer {
		pointer(PointerType::Mouse, 0, x, y, time)
	}

	/// Feeds `p` to `gesture` as `phase` (`d`own, `m`ove, `u`p).
	pub fn feed(gesture: &mut dyn Gesture, core: &mut Core, phase: char, p: &Pointer) {
		core.now = p.time;
		let input = Input { pointer: p, page: core.page(p.pos) };
		match phase {
			'd' => gesture.down(core, input),
			'm' => gesture.moved(core, input),
			'u' => gesture.up(core, input),
			_ => unreachable!("phase {phase}"),
		}
	}

	/// Presses at the first point, moves through the rest, releases at the
	/// last.
	pub fn drag(gesture: &mut dyn Gesture, core: &mut Core, points: &[Pointer]) {
		let (first, rest) = points.split_first().expect("a press");
		feed(gesture, core, 'd', first);
		for p in rest {
			feed(gesture, core, 'm', p);
		}
		feed(gesture, core, 'u', points.last().expect("a release"));
	}

	/// The document's only shape.
	pub fn only(core: &Core) -> Shape {
		let shapes = core.doc.snapshot().shapes;
		assert_eq!(shapes.len(), 1, "one shape: {shapes:?}");
		shapes.into_iter().next().expect("a shape")
	}

	fn geo(shape: &Shape) -> (Rect, &Geo) {
		let Kind::Geo(g) = &shape.kind else {
			panic!("a geo, got {:?}", shape.kind)
		};
		(Rect::new(shape.x, shape.y, g.w, g.h), g)
	}

	fn with(mods: Modifiers, p: Pointer) -> Pointer {
		Pointer { mods, ..p }
	}

	#[test]
	fn a_drag_creates_one_selected_box_in_one_step() {
		let mut core = core();
		let mut tool = GeoTool::new(Form::Ellipse);
		feed(&mut tool, &mut core, 'd', &mouse(100.0, 100.0, 0.0));
		feed(&mut tool, &mut core, 'm', &mouse(180.0, 140.0, 10.0));
		assert!(core.doc.snapshot().shapes.is_empty(), "nothing committed mid-drag");
		assert_eq!(core.overlay.previews.len(), 1);
		assert_eq!(core.overlay.pill.as_ref().map(|p| p.text.as_str()), Some("80 × 40"));
		feed(&mut tool, &mut core, 'm', &mouse(300.0, 50.0, 20.0));
		feed(&mut tool, &mut core, 'u', &mouse(300.0, 50.0, 30.0));
		let shape = only(&core);
		let (b, g) = geo(&shape);
		assert_eq!(b, Rect::new(100.0, 50.0, 200.0, 50.0), "dragging up-right flips the corner");
		assert_eq!(g.form, Form::Ellipse);
		assert_eq!(g.stroke, stroke(&core));
		assert_eq!(core.selection, vec![shape.id]);
		assert!(tool.created() && !tool.created(), "created reads once");
		assert!(core.overlay.previews.is_empty() && core.overlay.pill.is_none());
		assert_eq!(core.outbox.len(), 1, "one change");
		core.bail();
		assert_eq!(core.doc.snapshot().shapes.len(), 1, "sealed into its own step");
	}

	#[test]
	fn a_click_places_the_default_box_centered() {
		let mut core = core();
		core.camera.zoom = 2.0;
		let mut tool = GeoTool::new(Form::Rect);
		// 3 view px is a click at any zoom.
		drag(&mut tool, &mut core, &[mouse(200.0, 200.0, 0.0), mouse(203.0, 202.0, 10.0)]);
		let (b, _) = geo(&only(&core));
		assert_eq!(b.center(), DVec2::new(100.0, 100.0));
		assert_eq!((b.w, b.h), (160.0, 100.0));
	}

	#[test]
	fn shift_squares_and_alt_grows_from_the_center() {
		let shift = Modifiers { shift: true, ..Modifiers::default() };
		let alt = Modifiers { alt: true, ..Modifiers::default() };
		let both = Modifiers { shift: true, alt: true, ..Modifiers::default() };
		for (mods, expected) in [
			(shift, Rect::new(100.0, 40.0, 60.0, 60.0)),
			(alt, Rect::new(40.0, 80.0, 120.0, 40.0)),
			(both, Rect::new(40.0, 40.0, 120.0, 120.0)),
		] {
			let mut core = core();
			let mut tool = GeoTool::new(Form::Rect);
			drag(&mut tool, &mut core, &[
				mouse(100.0, 100.0, 0.0),
				with(mods, mouse(160.0, 80.0, 10.0)),
			]);
			assert_eq!(geo(&only(&core)).0, expected, "{mods:?}");
		}
	}

	#[test]
	fn cancel_leaves_nothing() {
		let mut core = core();
		let mut tool = GeoTool::new(Form::Rect);
		feed(&mut tool, &mut core, 'd', &mouse(10.0, 10.0, 0.0));
		feed(&mut tool, &mut core, 'm', &mouse(90.0, 90.0, 10.0));
		tool.cancel(&mut core);
		assert!(!tool.busy() && !tool.created());
		assert!(core.doc.snapshot().shapes.is_empty() && core.outbox.is_empty());
		assert!(core.overlay.previews.is_empty());
	}
}
