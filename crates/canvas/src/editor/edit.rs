//! Ending in-place text edits: committing typed text (sizing text boxes
//! through the host's measurer) or reverting.

use glam::DVec2;

use super::{Core, Measure};
use crate::model::{Align, Change, Kind, Look, Meta, Op, Shape};

/// Ends the edit with `text`: a text box takes it (autosized boxes grow to
/// the text without wrapping, keeping their alignment edge; fixed-width
/// boxes wrap and take the text's height; an emptied box is deleted, a
/// fresh one without a trace), a labelled shape keeps its box, an arrow's
/// label is trimmed (empty clears it). One undo step.
pub fn commit(core: &mut Core, text: &str, measure: &mut dyn Measure) {
	let Some(editing) = core.editing.take() else {
		return;
	};
	let Some(shape) = core.doc.shape(editing.id).cloned() else {
		core.mark();
		return;
	};
	if matches!(shape.kind, Kind::Text(_)) && text.trim().is_empty() {
		if editing.fresh {
			core.bail();
		} else {
			core.delete(&[shape.id]);
		}
		core.mark();
		return;
	}
	if let Some(next) = retexted(&shape, text, core.doc.meta().look, measure)
		&& next != shape
	{
		core.commit(Change::from(Op::Put(next)));
	}
	core.mark();
}

/// `shape` showing `text`: a text box takes it and refits ([`fit`]), a
/// labelled shape keeps its box, an arrow's label is trimmed; `None` for
/// kinds without text (and the open forms).
pub fn retexted(shape: &Shape, text: &str, look: Look, measure: &mut dyn Measure) -> Option<Shape> {
	let mut next = shape.clone();
	match &mut next.kind {
		Kind::Text(t) => {
			text.clone_into(&mut t.text);
			fit(&mut next, look, measure);
		},
		Kind::Geo(g) if g.form.is_open() => return None,
		Kind::Geo(g) => text.clone_into(&mut g.label.text),
		Kind::Polygon(p) => text.clone_into(&mut p.label.text),
		Kind::Arrow(a) => text.trim().clone_into(&mut a.label),
		Kind::Line(_) | Kind::Curve(_) | Kind::Ink(_) | Kind::Image(_) | Kind::Group => return None,
	}
	Some(next)
}

/// Ends the edit without changing the text; a fresh text box made for it
/// goes away without a trace (Escape reverts, never commits).
pub fn cancel(core: &mut Core) {
	let Some(editing) = core.editing.take() else {
		return;
	};
	if editing.fresh {
		core.bail();
	}
	core.mark();
}

/// Sizes text box `shape` to its text: an autosized box takes the text's
/// unwrapped size, keeping its alignment edge; a fixed-width box wraps and
/// takes the text's height. Other shapes are left alone.
pub fn fit(shape: &mut Shape, look: Look, measure: &mut dyn Measure) {
	let Kind::Text(t) = &mut shape.kind else {
		return;
	};
	if t.autosize {
		let size = measure.measure(&t.text, &t.style, look, None);
		let (w, h) = (size.x.max(1.0), size.y.max(1.0));
		let dx = match t.style.align {
			Align::Start => 0.0,
			Align::Center => (t.w - w) * 0.5,
			Align::End => t.w - w,
		};
		let shift = DVec2::from_angle(shape.rotation).rotate(DVec2::new(dx, 0.0));
		shape.x += shift.x;
		shape.y += shift.y;
		t.w = w;
		t.h = h;
	} else {
		let size = measure.measure(&t.text, &t.style, look, Some(t.w));
		t.h = size.y.max(1.0);
	}
}

/// Sets the document look with every text box refitted to it, in the open
/// undo step.
pub fn set_look(core: &mut Core, look: Look, measure: &mut dyn Measure) {
	core.commit(Change::from(Op::Meta(Meta { look, ..*core.doc.meta() })));
	let ops = refit_all(core, look, measure);
	core.commit(Change { ops });
}

/// Every text box refitted under `look` (after a look change), as ops.
pub fn refit_all(core: &Core, look: Look, measure: &mut dyn Measure) -> Vec<Op> {
	core
		.doc
		.paint_order()
		.iter()
		.filter_map(|&id| core.doc.shape(id))
		.filter(|s| matches!(s.kind, Kind::Text(_)))
		.filter_map(|s| {
			let mut next = s.clone();
			fit(&mut next, look, measure);
			(next != *s).then_some(Op::Put(next))
		})
		.collect()
}
