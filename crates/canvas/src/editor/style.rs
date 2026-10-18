//! The current style: defaults, what the inspector shows for a selection,
//! and style edits applied to shapes.

use super::{Core, EraseMode, Has, Inspect, Measure, Style, StyleEdit, Tool, edit};
use crate::{
	ink::{self, Brush},
	model::{Change, Color, Dash, Head, Heads, Kind, Op, Pen, Route, Shape, Swatch, TextStyle},
};

impl Default for Style {
	fn default() -> Self {
		Self {
			color:       Color::Swatch(Swatch::INK),
			fill:        None,
			width:       2.0,
			dash:        Dash::Solid,
			opacity:     1.0,
			text:        TextStyle::default(),
			ink:         4.0,
			brush:       Brush::Pen,
			highlighter: 8.0,
			marker:      Color::Swatch(Swatch::YELLOW),
			heads:       Heads { start: Head::None, end: Head::Open, size: None },
			route:       Route::Straight,
			eraser:      24.0,
			erase:       EraseMode::Object,
		}
	}
}

impl Inspect {
	/// The style fields one shape has, as the inspector shows it selected
	/// alone.
	#[must_use]
	pub fn of(shape: &Shape) -> Self {
		let mut out = Self { opacity: Some(shape.opacity), ..Self::default() };
		let text = |out: &mut Self, t: &TextStyle| {
			out.size = Some(t.size);
			out.align = Some(t.align);
			out.valign = Some(t.valign);
			out.has.text = true;
		};
		match &shape.kind {
			Kind::Geo(g) => {
				out.color = Some(g.stroke.color);
				out.width = Some(g.stroke.width);
				out.dash = Some(g.stroke.dash);
				out.has.stroke = true;
				// A bracket or brace is a stroke: nothing to fill or label.
				if !g.form.is_open() {
					out.fill = Some(g.fill);
					out.has.fill = true;
					text(&mut out, &g.label.style);
				}
			},
			Kind::Polygon(p) => {
				out.color = Some(p.stroke.color);
				out.fill = Some(p.fill);
				out.width = Some(p.stroke.width);
				out.dash = Some(p.stroke.dash);
				out.has.stroke = true;
				out.has.fill = true;
				text(&mut out, &p.label.style);
			},
			Kind::Curve(c) => {
				out.color = Some(c.stroke.color);
				out.width = Some(c.stroke.width);
				out.dash = Some(c.stroke.dash);
				out.has.stroke = true;
				if c.closed {
					out.fill = Some(c.fill);
					out.has.fill = true;
				}
			},
			Kind::Line(l) => {
				out.color = Some(l.stroke.color);
				out.width = Some(l.stroke.width);
				out.dash = Some(l.stroke.dash);
				out.heads = Some(l.heads);
				out.has.stroke = true;
				out.has.heads = true;
			},
			Kind::Arrow(a) => {
				out.color = Some(a.stroke.color);
				out.width = Some(a.stroke.width);
				out.dash = Some(a.stroke.dash);
				out.heads = Some(a.heads);
				out.route = Some(a.route);
				out.has.stroke = true;
				out.has.heads = true;
				out.has.route = true;
			},
			Kind::Ink(i) => {
				out.color = Some(i.color);
				out.ink = Some(i.size);
				out.has.ink = true;
				out.brush = Brush::of(i);
				out.has.brush = out.brush.is_some();
			},
			Kind::Text(t) => {
				out.color = Some(t.style.color);
				text(&mut out, &t.style);
			},
			Kind::Image(_) | Kind::Group => {},
		}
		out
	}
}

/// The inspector over shapes `all`: each field the value every shape that
/// has it agrees on, else `None` (once two differ it stays mixed, whatever
/// follows); capabilities add up.
fn merge(all: &[Inspect]) -> Inspect {
	fn agree<T: PartialEq + Copy>(values: impl Iterator<Item = Option<T>>) -> Option<T> {
		let mut out = None;
		for value in values.flatten() {
			match out {
				None => out = Some(value),
				Some(seen) if seen != value => return None,
				Some(_) => {},
			}
		}
		out
	}
	let any = |f: fn(&Has) -> bool| all.iter().any(|i| f(&i.has));
	Inspect {
		color:   agree(all.iter().map(|i| i.color)),
		fill:    agree(all.iter().map(|i| i.fill)),
		width:   agree(all.iter().map(|i| i.width)),
		dash:    agree(all.iter().map(|i| i.dash)),
		opacity: agree(all.iter().map(|i| i.opacity)),
		size:    agree(all.iter().map(|i| i.size)),
		align:   agree(all.iter().map(|i| i.align)),
		valign:  agree(all.iter().map(|i| i.valign)),
		ink:     agree(all.iter().map(|i| i.ink)),
		brush:   agree(all.iter().map(|i| i.brush)),
		heads:   agree(all.iter().map(|i| i.heads)),
		route:   agree(all.iter().map(|i| i.route)),
		has:     Has {
			stroke: any(|h| h.stroke),
			fill:   any(|h| h.fill),
			text:   any(|h| h.text),
			ink:    any(|h| h.ink),
			brush:  any(|h| h.brush),
			heads:  any(|h| h.heads),
			route:  any(|h| h.route),
		},
	}
}

/// The inspector over the selection's shapes, or over `tool`'s defaults
/// when nothing is selected.
#[must_use]
pub fn inspect(core: &Core, tool: Tool) -> Inspect {
	let leaves = core.leaves(&core.selection);
	if !leaves.is_empty() {
		let all: Vec<Inspect> = leaves
			.iter()
			.filter_map(|&id| core.doc.shape(id))
			.map(Inspect::of)
			.collect();
		return merge(&all);
	}
	let s = &core.style;
	let has = match tool {
		Tool::Draw => Has { ink: true, brush: true, ..Has::default() },
		Tool::Highlight => Has { ink: true, ..Has::default() },
		Tool::Arrow => Has { stroke: true, heads: true, route: true, ..Has::default() },
		Tool::Line => Has { stroke: true, heads: true, ..Has::default() },
		Tool::Geo(form) if form.is_open() => Has { stroke: true, ..Has::default() },
		Tool::Geo(_) | Tool::Polygon => {
			Has { stroke: true, fill: true, text: true, ..Has::default() }
		},
		Tool::Curve => Has { stroke: true, fill: true, ..Has::default() },
		Tool::Text => Has { text: true, ..Has::default() },
		Tool::Laser | Tool::Eraser => Has::default(),
		Tool::Select | Tool::Lasso | Tool::Hand => Has {
			stroke: true,
			fill:   true,
			text:   true,
			ink:    true,
			brush:  true,
			heads:  true,
			route:  true,
		},
	};
	Inspect {
		color: Some(if tool == Tool::Highlight {
			s.marker
		} else {
			s.color
		}),
		fill: Some(s.fill),
		width: Some(s.width),
		dash: Some(s.dash),
		opacity: Some(s.opacity),
		size: Some(s.text.size),
		align: Some(s.text.align),
		valign: Some(s.text.valign),
		ink: Some(if tool == Tool::Highlight {
			s.highlighter
		} else {
			s.ink
		}),
		brush: (tool != Tool::Highlight).then_some(s.brush),
		heads: Some(s.heads),
		route: Some(s.route),
		has,
	}
}

/// Remembers `edit` in `style` (for new shapes); `pen` picks which ink
/// size an [`StyleEdit::InkSize`] sets.
pub const fn remember(style: &mut Style, edit: StyleEdit, pen: Pen) {
	match edit {
		StyleEdit::Color(c) => match pen {
			Pen::Ink => {
				style.color = c;
				style.text.color = c;
			},
			Pen::Highlighter => style.marker = c,
		},
		StyleEdit::Fill(f) => style.fill = f,
		StyleEdit::Width(w) => style.width = w.clamp(0.5, 32.0),
		StyleEdit::Dash(d) => style.dash = d,
		StyleEdit::Opacity(o) => style.opacity = o.clamp(0.0, 1.0),
		StyleEdit::FontSize(s) => style.text.size = s.max(1.0),
		StyleEdit::Align(a) => style.text.align = a,
		StyleEdit::VAlign(v) => style.text.valign = v,
		StyleEdit::Bold(b) => style.text.bold = b,
		StyleEdit::Italic(i) => style.text.italic = i,
		StyleEdit::Underline(u) => style.text.underline = u,
		StyleEdit::InkSize(s) => match pen {
			Pen::Ink => style.ink = s.max(0.5),
			Pen::Highlighter => style.highlighter = s.max(0.5),
		},
		StyleEdit::Brush(b) => style.brush = b,
		StyleEdit::StartHead(h) => style.heads.start = h,
		StyleEdit::EndHead(h) => style.heads.end = h,
		StyleEdit::Route(r) => style.route = r,
		StyleEdit::Eraser(d) => style.eraser = d.clamp(4.0, 96.0),
		StyleEdit::EraseMode(m) => style.erase = m,
	}
}

/// `shape` with `edit` applied where it has the field; `None` when it has
/// none of it (or already matches).
#[must_use]
pub fn apply(shape: &Shape, edit: StyleEdit) -> Option<Shape> {
	let mut s = shape.clone();
	let text = |t: &mut TextStyle| match edit {
		StyleEdit::Color(c) => t.color = c,
		StyleEdit::FontSize(v) => t.size = v.max(1.0),
		StyleEdit::Align(a) => t.align = a,
		StyleEdit::VAlign(v) => t.valign = v,
		StyleEdit::Bold(b) => t.bold = b,
		StyleEdit::Italic(i) => t.italic = i,
		StyleEdit::Underline(u) => t.underline = u,
		_ => {},
	};
	let stroke = |st: &mut crate::model::Stroke| match edit {
		StyleEdit::Color(c) => st.color = c,
		StyleEdit::Width(w) => st.width = w.clamp(0.5, 32.0),
		StyleEdit::Dash(d) => st.dash = d,
		_ => {},
	};
	let heads = |h: &mut Heads| match edit {
		StyleEdit::StartHead(v) => h.start = v,
		StyleEdit::EndHead(v) => h.end = v,
		_ => {},
	};
	if let StyleEdit::Opacity(o) = edit {
		s.opacity = o.clamp(0.0, 1.0);
	}
	match &mut s.kind {
		Kind::Geo(g) => {
			stroke(&mut g.stroke);
			text(&mut g.label.style);
			if let StyleEdit::Fill(f) = edit
				&& !g.form.is_open()
			{
				g.fill = f;
			}
		},
		Kind::Polygon(p) => {
			stroke(&mut p.stroke);
			text(&mut p.label.style);
			if let StyleEdit::Fill(f) = edit {
				p.fill = f;
			}
		},
		Kind::Curve(c) => {
			stroke(&mut c.stroke);
			if let StyleEdit::Fill(f) = edit
				&& c.closed
			{
				c.fill = f;
			}
		},
		Kind::Line(l) => {
			stroke(&mut l.stroke);
			heads(&mut l.heads);
		},
		Kind::Arrow(a) => {
			stroke(&mut a.stroke);
			heads(&mut a.heads);
			if let StyleEdit::Route(r) = edit {
				a.route = r;
			}
		},
		Kind::Ink(i) => match edit {
			StyleEdit::Color(c) => i.color = c,
			StyleEdit::InkSize(v) => i.size = v.max(0.5),
			StyleEdit::Brush(b) => ink::rebrush(i, b),
			_ => {},
		},
		Kind::Text(t) => text(&mut t.style),
		Kind::Image(_) | Kind::Group => {},
	}
	(s != *shape).then_some(s)
}

/// Whether `edit` changes how text measures, so text boxes refit to it.
pub const fn refits(edit: StyleEdit) -> bool {
	matches!(edit, StyleEdit::FontSize(_) | StyleEdit::Bold(_) | StyleEdit::Italic(_))
}

/// Applies `edit` to every selected shape that has the field (one undo
/// step) and remembers it for new shapes.
pub fn set(core: &mut Core, tool: Tool, edit: StyleEdit, measure: &mut dyn Measure) {
	let leaves = core.leaves(&core.selection);
	let pen = leaves
		.iter()
		.find_map(|&id| match core.doc.shape(id).map(|s| &s.kind) {
			Some(Kind::Ink(i)) => Some(i.pen),
			_ => None,
		})
		.unwrap_or(if tool == Tool::Highlight {
			Pen::Highlighter
		} else {
			Pen::Ink
		});
	remember(&mut core.style, edit, pen);
	let look = core.doc.meta().look;
	let ops: Vec<Op> = leaves
		.iter()
		.filter(|&&id| !core.locked(id))
		.filter_map(|&id| apply(core.doc.shape(id)?, edit))
		.map(|mut s| {
			if refits(edit) {
				edit::fit(&mut s, look, measure);
			}
			Op::Put(s)
		})
		.collect();
	if ops.is_empty() {
		return;
	}
	core.mark();
	core.commit(Change { ops });
	core.mark();
}

/// The edits that reproduce `shape`'s style on others (paste style).
#[must_use]
pub fn edits(shape: &Shape) -> Vec<StyleEdit> {
	let i = Inspect::of(shape);
	let mut out = Vec::new();
	out.extend(i.color.map(StyleEdit::Color));
	out.extend(i.fill.map(StyleEdit::Fill));
	out.extend(i.width.map(StyleEdit::Width));
	out.extend(i.dash.map(StyleEdit::Dash));
	out.extend(i.opacity.map(StyleEdit::Opacity));
	out.extend(i.size.map(StyleEdit::FontSize));
	out.extend(i.align.map(StyleEdit::Align));
	out.extend(i.valign.map(StyleEdit::VAlign));
	out.extend(i.ink.map(StyleEdit::InkSize));
	out.extend(i.brush.map(StyleEdit::Brush));
	if let Some(h) = i.heads {
		out.push(StyleEdit::StartHead(h.start));
		out.push(StyleEdit::EndHead(h.end));
	}
	out.extend(i.route.map(StyleEdit::Route));
	let text = match &shape.kind {
		Kind::Geo(g) => Some(g.label.style),
		Kind::Polygon(p) => Some(p.label.style),
		Kind::Text(t) => Some(t.style),
		_ => None,
	};
	if let Some(t) = text {
		out.extend([
			StyleEdit::Bold(t.bold),
			StyleEdit::Italic(t.italic),
			StyleEdit::Underline(t.underline),
		]);
	}
	out
}

/// Applies a copied style (from [`edits`]) to the selection as one step.
pub fn paste(core: &mut Core, copied: &[StyleEdit]) {
	let leaves = core.leaves(&core.selection);
	let ops: Vec<Op> = leaves
		.iter()
		.filter(|&&id| !core.locked(id))
		.filter_map(|&id| {
			let shape = core.doc.shape(id)?;
			let styled = copied
				.iter()
				.fold(shape.clone(), |s, &e| apply(&s, e).unwrap_or(s));
			(styled != *shape).then_some(Op::Put(styled))
		})
		.collect();
	if ops.is_empty() {
		return;
	}
	core.mark();
	core.commit(Change { ops });
	core.mark();
}

#[cfg(test)]
mod tests {
	use super::*;

	fn colored(color: Option<Color>) -> Inspect {
		Inspect { color, ..Inspect::default() }
	}

	#[test]
	fn a_field_that_differs_anywhere_stays_mixed() {
		let (red, blue) = (Some(Color::Swatch(Swatch::RED)), Some(Color::Swatch(Swatch::BLUE)));
		// Two agree, a third differs: mixed, whichever comes last.
		assert_eq!(merge(&[colored(red), colored(blue), colored(red)]).color, None);
		assert_eq!(merge(&[colored(red), colored(red), colored(blue)]).color, None);
		// Shapes without the field (images) leave the others' agreement.
		assert_eq!(merge(&[colored(red), colored(None), colored(red)]).color, red);
	}
}
