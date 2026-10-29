//! Filter lists and the analytic layer shape in painting: registered filter
//! functions ([`super::functions::register_filter_fn`]) convert in
//! declaration order between the built-in ones, with the element's size,
//! layer bounds and the GPU resources they keep for it; the registered
//! layer shape ([`super::functions::register_layer_shape`]) clips an
//! element's content and backdrop.
//!
//! Coordinates are the border box's. Shapes and filter textures are owned by
//! the node and retained by recorded scenes; a style without them, or the
//! node's removal, releases them.

use std::{any::Any, rc::Rc};

use super::{
	convert,
	emit::Emitter,
	functions::{self, FilterCx},
	look::Look,
};
use crate::{
	ComputedStyle, Document, Node, NodeId,
	css::{self, FilterFnId, Property},
	gfx,
};

/// Native resources one node's filters and shape keep across paints.
/// Ordinary styles allocate nothing.
#[derive(Clone, Debug, Default)]
pub struct FilterCache {
	/// The shape built last: for the style and size it was built for.
	shape:    Option<(Rc<ComputedStyle>, [f32; 2], gfx::ShapeSet)>,
	/// Textures registered filters keep ([`FilterCx::texture`]).
	textures: Vec<Kept>,
}

/// A texture a registered filter keeps for the node.
#[derive(Clone)]
struct Kept {
	/// The filter list it belongs to.
	property: Property,
	/// The filter's index in it.
	index:    usize,
	/// The function at that index.
	function: FilterFnId,
	/// What it was rendered for.
	key:      Rc<dyn Any>,
	/// The texture.
	lease:    gfx::ImageLease,
}

impl std::fmt::Debug for Kept {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Kept")
			.field("property", &self.property)
			.field("index", &self.index)
			.field("function", &self.function)
			.field("lease", &self.lease)
			.finish_non_exhaustive()
	}
}

impl FilterCache {
	/// Retires resources as soon as a class/style stops selecting them.
	pub(crate) fn refresh(&mut self, style: &ComputedStyle) {
		if self.shape.is_some() && !has_shape(style) && !has_registered(style) {
			self.shape = None;
		}
		self.textures.retain(|kept| {
			matches!(
				convert::filter_list(style, kept.property).get(kept.index),
				Some(css::FilterFn::Registered { id, .. }) if *id == kept.function
			)
		});
	}

	/// The texture kept for filter `index` of `property` when it was
	/// rendered for `key`, retained by `scene`; else drops what is kept
	/// there.
	pub(super) fn texture<K: PartialEq + 'static>(
		&mut self,
		property: Property,
		index: usize,
		key: &K,
		scene: &mut gfx::Scene,
	) -> Option<gfx::ImageId> {
		let at = self
			.textures
			.iter()
			.position(|k| k.property == property && k.index == index)?;
		let kept = &self.textures[at];
		if kept.key.downcast_ref::<K>() == Some(key) {
			scene.retain_image(&kept.lease);
			return Some(kept.lease.id());
		}
		self.textures.swap_remove(at);
		None
	}

	/// Keeps `lease`, rendered for `key`, for filter `index` (function
	/// `function`) of `property`.
	pub(super) fn keep(
		&mut self,
		property: Property,
		index: usize,
		function: FilterFnId,
		key: Rc<dyn Any>,
		lease: gfx::ImageLease,
	) {
		self
			.textures
			.push(Kept { property, index, function, key, lease });
	}
}

/// Whether `style` has a registered filter function in either filter list.
fn has_registered(style: &ComputedStyle) -> bool {
	[Property::Filter, Property::BackdropFilter]
		.into_iter()
		.any(|p| {
			convert::filter_list(style, p)
				.iter()
				.any(|f| matches!(f, css::FilterFn::Registered { .. }))
		})
}

/// Whether this style clips its element to the registered layer shape.
pub fn has_shape(style: &ComputedStyle) -> bool {
	functions::layer_shape().is_some_and(|shape| (shape.has)(style))
}

/// Whether an active registered filter of `style` works in border-box
/// coordinates, or its shape does: the element's layer then draws in local
/// space even without a transform.
pub fn local_space(style: &ComputedStyle) -> bool {
	has_shape(style)
		|| [Property::Filter, Property::BackdropFilter]
			.into_iter()
			.any(|p| {
				convert::filter_list(style, p).iter().any(|f| match f {
					css::FilterFn::Registered { id, args } => functions::filter(*id)
						.is_some_and(|paint| paint.spatial && paint.active(style, args)),
					_ => false,
				})
			})
}

/// Whether restyling `n` to `new` changes what the paint order reads of it
/// ([`Look::order`]). Registered hooks (a filter's activity, the layer
/// shape) may read registered paint-only longhands, so animating
/// `-stencil-time` can turn a spatial filter on and the element's layer
/// into local space.
pub(crate) fn reorders(n: &Node, new: &ComputedStyle) -> bool {
	Look::of_node(n).order() != Look::of(new).order()
}

/// Whether a filter of `style` can put its output anywhere relative to the
/// box ([`functions::FilterFnDesc::escapes`]).
pub fn escapes(style: &ComputedStyle) -> bool {
	convert::filter_list(style, Property::Filter)
		.iter()
		.any(|f| match f {
			css::FilterFn::Registered { id, .. } => functions::filter(*id).is_some_and(|p| p.escapes),
			_ => false,
		})
}

/// The node's layer shape over a `w` × `h` border box, when its style has
/// one; clones only its Arc on unchanged frames.
pub fn layer_shape(
	doc: &Document,
	node: NodeId,
	style: &ComputedStyle,
	w: f32,
	h: f32,
) -> Option<gfx::ShapeSet> {
	if !has_shape(style) {
		return None;
	}
	Some(cached_shape(doc, node, style, w, h))
}

/// The node's layer shape, else its rounded border box as one, cached for
/// its style and size.
pub(super) fn cached_shape(
	doc: &Document,
	node: NodeId,
	style: &ComputedStyle,
	w: f32,
	h: f32,
) -> gfx::ShapeSet {
	let n = doc.node(node);
	let registered = functions::layer_shape();
	let mut cache = n.paint.native.borrow_mut();
	if let Some((old, size, shape)) = &cache.shape
		&& *size == [w, h]
		&& (Rc::ptr_eq(old, &n.style.computed)
			|| (registered.is_none_or(|r| (r.same)(old, style))
				&& old.length_context(w) == style.length_context(w)
				&& (has_shape(style) || convert::radii(old, w, h) == convert::radii(style, w, h))))
	{
		return shape.clone();
	}
	let shape = registered
		.filter(|r| (r.has)(style))
		.and_then(|r| (r.shape)(style, [w, h]))
		.unwrap_or_else(|| {
			gfx::ShapeSet::new(
				vec![gfx::Shape {
					rect:     gfx::Rect::new(0.0, 0.0, w, h),
					radii:    convert::radii(style, w, h),
					exponent: 2.0,
				}],
				0.0,
			)
		});
	cache.shape = Some((Rc::clone(&n.style.computed), [w, h], shape.clone()));
	shape
}

/// The layer shape's extent over a `w` × `h` border box, without building
/// geometry.
pub fn source_bounds(style: &ComputedStyle, w: f32, h: f32) -> Option<gfx::Rect> {
	let shape = functions::layer_shape()?;
	if !(shape.has)(style) {
		return None;
	}
	(shape.bounds)(style, [w, h])
}

/// Foreground output extent: `bounds` grown by what `filter`'s functions
/// reach past their input.
pub fn filter_bounds(style: &ComputedStyle, w: f32, h: f32, mut bounds: gfx::Rect) -> gfx::Rect {
	let filters = convert::filter_list(style, Property::Filter);
	if filters.is_empty() {
		return bounds;
	}
	let cx = style.length_context(w.min(h));
	for f in filters {
		let margin = match f {
			css::FilterFn::Blur(r) => r.resolve(&cx).max(0.0) * 3.0,
			css::FilterFn::DropShadow(s) => {
				let s = convert::shadow(style, s);
				s.blur * 3.0 + s.offset[0].abs().max(s.offset[1].abs())
			},
			css::FilterFn::Registered { id, args } => {
				if let Some(reach) = functions::filter(*id).and_then(|p| p.reach) {
					bounds = reach(style, args, [w, h], bounds);
				}
				0.0
			},
			_ => 0.0,
		};
		if margin > 0.0 {
			bounds = bounds.outset(margin);
		}
	}
	bounds
}

/// Converts every filter of `property` in declaration order, preserving
/// intermediate clamps.
#[expect(clippy::too_many_arguments, reason = "node-local CSS filter conversion")]
pub fn filters(
	e: &mut Emitter<'_>,
	node: NodeId,
	style: &ComputedStyle,
	property: Property,
	w: f32,
	h: f32,
	bounds: gfx::Rect,
	out: &mut Vec<gfx::Filter>,
) {
	let filters = convert::filter_list(style, property);
	if filters.is_empty() {
		return;
	}
	for (index, f) in filters.iter().enumerate() {
		let css::FilterFn::Registered { id, args } = f else {
			out.extend(convert::filter(e.doc, style, f));
			continue;
		};
		let Some(paint) = functions::filter(*id) else {
			continue;
		};
		let mut cx = FilterCx {
			doc: e.doc,
			node,
			style,
			property,
			index,
			size: [w, h],
			bounds,
			scale: e.scale,
			function: *id,
			scene: &mut *e.scene,
			fonts: &mut *e.fonts,
			gpu: e.gpu,
			renderer: &mut *e.renderer,
			urls: &mut *e.urls,
			frame: e.frame,
		};
		(paint.to_gfx)(&mut cx, args, out);
	}
}
