use std::convert::Infallible;

use smallvec::SmallVec;
use stencil_math::{Affine2, Rect, Size};
use stencil_svg::eval::{FilterOperation, FilterSpec, ResolvedFilter};
use stencil_svg_gfx::emit;

use super::{Content, Emitter};
use crate::{
	ComputedStyle, NodeId,
	css::{FilterFnId, Property, Value},
	gfx,
	paint::functions::{self, FilterCx},
};

/// A native effect or registered CSS filter used by the live SVG sink.
#[derive(Clone)]
pub struct Filter {
	kind: Kind,
}

#[derive(Clone)]
enum Kind {
	Native(Option<gfx::Filter>),
	Registered {
		id:       FilterFnId,
		property: Property,
		index:    usize,
		args:     SmallVec<[Value; 4]>,
	},
}

impl Filter {
	/// Wraps an effect supported directly by the scene.
	pub(super) const fn native(filter: gfx::Filter) -> Self {
		Self { kind: Kind::Native(Some(filter)) }
	}

	/// Resolves a registered CSS filter call.
	pub(super) fn registered(
		property: Property,
		index: usize,
		spec: FilterSpec<'_>,
	) -> Option<Self> {
		let FilterSpec::Registered { id, args } = spec else {
			return None;
		};
		functions::filter(id)?;
		Some(Self {
			kind: Kind::Registered { id, property, index, args: args.iter().cloned().collect() },
		})
	}

	/// Reports whether the effect applies to this style.
	pub(super) fn active(&self, style: &ComputedStyle) -> bool {
		match &self.kind {
			Kind::Native(filter) => filter.is_some(),
			Kind::Registered { id, args, .. } => {
				functions::filter(*id).is_some_and(|f| f.active(style, args))
			},
		}
	}

	/// Measures the output bounds in local coordinates.
	pub(super) fn output(&self, style: &ComputedStyle, viewport: Size, source: Rect) -> Rect {
		match &self.kind {
			Kind::Native(Some(gfx::Filter::Blur(sigma))) => source.outset(3.0 * sigma),
			Kind::Native(Some(gfx::Filter::DropShadow { offset, sigma, .. })) => {
				source.union(&source.outset(3.0 * sigma).translate(offset.x, offset.y))
			},
			Kind::Registered { id, args, .. } => functions::filter(*id)
				.and_then(|f| f.reach)
				.map_or(source, |reach| reach(style, args, viewport, source)),
			_ => source,
		}
	}

	/// Appends the effect in the scene's coordinate space.
	pub(super) fn emit(
		&self,
		e: &mut Emitter<'_>,
		node: NodeId,
		size: Size,
		bounds: Rect,
		map: Affine2,
		out: &mut Vec<gfx::Filter>,
	) {
		match &self.kind {
			Kind::Native(Some(filter)) => {
				let scale = map.matrix2.determinant().abs().sqrt();
				out.push(emit::scale_filter(filter, scale, |offset| map.transform_vector2(offset)));
			},
			Kind::Native(None) => {},
			Kind::Registered { id, property, index, args } => {
				let f = functions::filter(*id).expect("registered filter");
				let style = &*e.doc.node(node).style.computed;
				let mut cx = FilterCx {
					doc: e.doc,
					node,
					style,
					property: *property,
					index: *index,
					size,
					bounds,
					scale: e.scale,
					function: *id,
					scene: e.scene,
					fonts: e.fonts,
					gpu: e.gpu,
					renderer: e.renderer,
					urls: e.urls,
					frame: e.frame,
				};
				(f.to_gfx)(&mut cx, args, out);
			},
		}
	}
}

/// Lowers the evaluator's single primitive for a built-in CSS filter function.
/// The live DOM does not expose SVG filter primitive elements.
pub(super) fn lower(filter: ResolvedFilter<NodeId, Infallible, Content>) -> Filter {
	let kind = filter.primitives.into_iter().next().and_then(|primitive| {
		let FilterOperation::Svg(kind) = primitive.operation else {
			return None;
		};
		emit::css_filter(&kind)
	});
	Filter { kind: Kind::Native(kind) }
}
