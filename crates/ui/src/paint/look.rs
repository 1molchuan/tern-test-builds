//! What painting reads of a computed style, derived once per style: the
//! paint order's decisions (stacking contexts, layers, clips, scrollbars)
//! and whether a box paints anything of its own.
//!
//! [`Look::of_node`] reads the look cached in the node's [`NodePaint`]
//! while its computed style is still the one the look was derived from
//! (the cache holds that style, so its address cannot be reused), and
//! derives it afresh otherwise, memoized beside the cache for that newer
//! style until [`refresh`] brings the cache up to date.

use std::rc::Rc;

use super::{NodePaint, background, convert, functions::LayerShapeId, geometry};
use crate::{
	ComputedStyle, Node,
	css::{Image, Keyword, Property, Value},
	gfx,
};

/// The paint-relevant facts of one computed style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
	/// `display: none`.
	pub none:         bool,
	/// Establishes a stacking context by its own style. A flex or grid item
	/// with an integer `z-index` does too (see
	/// [`super::order::is_stacking_context`]).
	pub stacking:     bool,
	/// `z-index` is an integer (not `auto`).
	pub z_set:        bool,
	/// `z-index` as an integer (`auto` is 0).
	pub z:            i32,
	/// A flex or grid container: its items with an integer `z-index`
	/// establish stacking contexts.
	pub items_stack:  bool,
	/// Needs an offscreen layer for effects (transforms are decided
	/// separately), unless its opacity folds into its paint ([`Self::fadable`]).
	pub layer:        bool,
	/// Opacity < 1 is its only layer effect and it paints at most a
	/// background color: while nothing inside it paints either, faded color
	/// equals the layer ([`super::order::folds`]).
	pub fadable:      bool,
	/// CSS spatial effects require border-box coordinates.
	pub local_space:  bool,
	/// The element extensions painting content ([`crate::extension`]), by
	/// [`crate::extension::ExtensionId::bit`].
	pub extensions:   u64,
	/// The element extensions transforming the box
	/// ([`crate::extension::ElementExtension::transform`]), by
	/// [`crate::extension::ExtensionId::bit`].
	pub transforms:   u64,
	/// The registered layer shape the element clips to: the first whose
	/// [`super::functions::LayerShape::has`] accepts the style.
	pub shape:        Option<LayerShapeId>,
	/// Any of `translate`, `rotate`, `scale` or `transform` is set, or an
	/// element extension transforms the box.
	pub transform:    bool,
	/// `position` other than `static`.
	pub positioned:   bool,
	/// `position: fixed`.
	pub fixed:        bool,
	/// `position: sticky`.
	pub sticky:       bool,
	/// Overflow clipping per axis `[x, y]`.
	pub clip:         [bool; 2],
	/// Scrollable axes `[x, y]`.
	pub scroll:       [bool; 2],
	/// `scrollbar-width: none`.
	pub no_scrollbar: bool,
	/// `clip-path` is an `inset()` shape, the one the paint order clips to
	/// ([`geometry::clip_path`]).
	pub clip_inset:   bool,
	/// `perspective` is set: transformed children see it.
	pub perspective:  bool,
	/// `visibility: hidden | collapse`.
	pub hidden:       bool,
	/// Paints a box shadow, background, gradient rim or border.
	pub decorated:    bool,
	/// Paints an outline.
	pub outline:      bool,
	/// Some corner radius is not a literal zero.
	pub rounded:      bool,
	/// How far outside the border box outer box shadows and the outline may
	/// paint, CSS px rounded up (`u32::MAX` when unbounded).
	pub spill:        u32,
}

impl Look {
	/// Derives the look of `style`.
	pub fn of(style: &ComputedStyle) -> Self {
		let position = style.keyword(Property::Position);
		let z = match style.get(Property::ZIndex) {
			Value::Integer(z) => Some(*z),
			_ => None,
		};
		let positioned = !matches!(position, Some(Keyword::Static) | None);
		let fixed = position == Some(Keyword::Fixed);
		let sticky = position == Some(Keyword::Sticky);
		let transforms = crate::extension::Extensions::transforming(style);
		let transform = transforms != 0 || geometry::has_authored_transform(style);
		let clip_path = !style.is(Property::ClipPath, Keyword::None);
		let perspective = style.px_opt(Property::Perspective, 0.0).is_some();
		let translucent = convert::opacity(style) < 1.0;
		let mask = has_mask(style);
		let shape_id = super::functions::shape_of(style);
		let shape = shape_id.is_some();
		// `will-change` of what composites in a layer, and of `filter`.
		let composites =
			convert::will_change(style, &["transform", "translate", "rotate", "scale", "opacity"]);
		let stacking = (positioned && z.is_some())
			|| fixed
			|| sticky
			|| translucent
			|| transform
			|| !convert::filter_list(style, Property::Filter).is_empty()
			|| !convert::filter_list(style, Property::BackdropFilter).is_empty()
			|| mask
			|| shape
			|| style
				.keyword(Property::MixBlendMode)
				.is_some_and(|k| k != Keyword::Normal)
			|| style.is(Property::Isolation, Keyword::Isolate)
			|| composites
			|| convert::will_change(style, &["filter"])
			|| clip_path
			|| perspective;
		let filters = convert::has_filters(style, Property::Filter);
		let backdrop = convert::has_filters(style, Property::BackdropFilter);
		let blend = convert::blend(style) != gfx::BlendMode::Normal;
		let layer = shape
			|| translucent
			|| filters
			|| backdrop
			|| (mask && !background::is_ring_mask(style))
			|| blend
			|| composites;
		let local_space = super::filters::local_space(style, shape);
		let extensions = crate::extension::Extensions::painting(style);
		let outline = super::emit::outline(style).is_some();
		let fadable = translucent
			&& !(shape || filters || backdrop || mask || blend || composites || clip_path)
			&& !(local_space || extensions != 0 || outline)
			&& convert::shadows(style).is_empty()
			&& !super::has_background_image(style)
			&& !background::clips_to_text(style)
			&& !bordered(style);
		Self {
			none: convert::display_none(style),
			stacking,
			z_set: z.is_some(),
			z: z.unwrap_or(0),
			items_stack: matches!(
				style.keyword(Property::Display),
				Some(Keyword::Flex | Keyword::InlineFlex | Keyword::Grid | Keyword::InlineGrid)
			),
			layer,
			fadable,
			local_space,
			extensions,
			transforms,
			shape: shape_id,
			transform,
			positioned,
			fixed,
			sticky,
			clip: convert::overflow_clip(style),
			scroll: convert::overflow_scroll(style),
			no_scrollbar: style.is(Property::ScrollbarWidth, Keyword::None),
			clip_inset: matches!(style.get(Property::ClipPath), Value::ClipInset(_)),
			perspective,
			hidden: convert::hidden(style),
			decorated: extensions != 0 || decorated(style),
			outline,
			rounded: rounded(style),
			spill: if extensions != 0 {
				u32::MAX
			} else {
				spill(style, shape)
			},
		}
	}

	/// The part the paint order decides by ([`super::order`]), without what
	/// only painting a box reads: boxes whose looks have equal order parts
	/// are ordered alike.
	pub const fn order(self) -> Self {
		Self {
			hidden: false,
			decorated: false,
			outline: false,
			rounded: false,
			extensions: 0,
			shape: None,
			spill: 0,
			..self
		}
	}

	/// The look of `n`'s computed style (see the [module](self) docs).
	pub fn of_node(n: &Node) -> Self {
		Self::cached(n).unwrap_or_else(|| {
			let look = Self::of(&n.style.computed);
			let memo = (Rc::clone(&n.style.computed), look);
			let mut slot = n.paint.memo.borrow_mut();
			if let Some(held) = slot.as_deref_mut() {
				*held = memo;
			} else {
				*slot = Some(Box::new(memo));
			}
			look
		})
	}

	/// The look cached for `n`'s computed style, if it is up to date.
	pub fn cached(n: &Node) -> Option<Self> {
		if n
			.paint
			.style
			.as_ref()
			.is_some_and(|style| Rc::ptr_eq(style, &n.style.computed))
		{
			return Some(n.paint.look);
		}
		n.paint
			.memo
			.borrow()
			.as_deref()
			.filter(|(style, _)| Rc::ptr_eq(style, &n.style.computed))
			.map(|&(_, look)| look)
	}
}

/// Brings the look cached in `n`'s [`NodePaint`] up to date with its
/// computed style: the one a read already memoized for that style
/// ([`Look::of_node`]), else derived now. Text nodes, which share their
/// parent's style and paint through it, keep none.
pub fn refresh(n: &mut Node) {
	if n.is_text() {
		return;
	}
	let NodePaint { style, look, native, memo, radii, gradients, .. } = &mut n.paint;
	if !style
		.as_ref()
		.is_some_and(|s| Rc::ptr_eq(s, &n.style.computed))
	{
		*look = memo
			.get_mut()
			.as_deref()
			.filter(|(held, _)| Rc::ptr_eq(held, &n.style.computed))
			.map_or_else(|| Look::of(&n.style.computed), |&(_, memoized)| memoized);
		if let Some(native) = native.get_mut() {
			native
				.get_mut()
				.refresh(&n.style.computed, look.shape.is_some());
		}
		*style = Some(Rc::clone(&n.style.computed));
		if let Some(radii) = radii.get_mut() {
			radii.set(None);
		}
		if let Some(gradients) = gradients.get_mut() {
			gradients.get_mut().clear();
		}
	}
	*memo.get_mut() = None;
}

/// The border-box radii of `n` at `w`×`h` ([`convert::radii`]): none for
/// a box whose cached look is square, else cached in its [`NodePaint`] per
/// size while its computed style is the one its look was derived from
/// ([`refresh`] drops them with that style).
pub fn radii(n: &Node, w: f32, h: f32) -> gfx::Radii {
	let p = &n.paint;
	if !p
		.style
		.as_ref()
		.is_some_and(|style| Rc::ptr_eq(style, &n.style.computed))
	{
		return if Look::cached(n).is_none_or(|look| look.rounded) {
			convert::radii(&n.style.computed, w, h)
		} else {
			gfx::Radii::ZERO
		};
	}
	if !p.look.rounded {
		return gfx::Radii::ZERO;
	}
	let cached = p.radii.get_or_init(Box::default);
	if let Some((size, radii)) = cached.get()
		&& size == [w, h]
	{
		return radii;
	}
	let radii = convert::radii(&n.style.computed, w, h);
	cached.set(Some(([w, h], radii)));
	radii
}

/// Whether any `mask-image` layer is set.
pub fn has_mask(style: &ComputedStyle) -> bool {
	matches!(style.get(Property::MaskImage), Value::Images(list) if list.iter().any(|i| *i != Image::None))
}

/// Whether `style` may paint box decorations
/// ([`super::emit::paint_decorations`]): a box shadow, a background color
/// or image, the gradient rim, or a visible border side with a color.
fn decorated(style: &ComputedStyle) -> bool {
	!convert::shadows(style).is_empty()
		|| super::has_background(style)
		|| background::is_ring_mask(style)
		|| bordered(style)
}

/// Whether some border side of `style` is visible with a color.
fn bordered(style: &ComputedStyle) -> bool {
	const SIDES: [(Property, Property); 4] = [
		(Property::BorderTopStyle, Property::BorderTopColor),
		(Property::BorderRightStyle, Property::BorderRightColor),
		(Property::BorderBottomStyle, Property::BorderBottomColor),
		(Property::BorderLeftStyle, Property::BorderLeftColor),
	];
	SIDES.iter().any(|&(sp, cp)| {
		!matches!(style.keyword(sp), Some(Keyword::None | Keyword::Hidden) | None)
			&& style.color(cp).a() > 0.0
	})
}

/// How far outside the border box the outer box shadows
/// ([`super::emit::paint_decorations`]) and the outline of `style` may
/// paint, in whole CSS px: each shadow's offset plus its blur's reach
/// (`1.5 × blur`, three sigmas) and spread, the outline's width and offset;
/// `shaped`: it takes a layer shape.
fn spill(style: &ComputedStyle, shaped: bool) -> u32 {
	// These declarations can place content arbitrarily far from the box.
	// Exact geometry is resolved by the emitter once layout dimensions exist.
	if shaped || super::filters::escapes(style) {
		return u32::MAX;
	}
	let mut spill = super::emit::outline(style).map_or_default(|(outset, ..)| outset.max(0.0));
	for s in convert::shadows(style).iter().filter(|s| !s.inset) {
		let s = convert::shadow(style, s);
		if s.color.a() > 0.0 {
			spill = spill
				.max(s.offset[0].abs().max(s.offset[1].abs()) + s.blur.mul_add(1.5, s.spread).max(0.0));
		}
	}
	if spill.is_finite() {
		spill.ceil() as u32
	} else {
		u32::MAX
	}
}

/// Whether some corner radius of `style` is not a literal zero (so
/// [`convert::radii`] may round a corner).
fn rounded(style: &ComputedStyle) -> bool {
	[
		Property::BorderTopLeftRadius,
		Property::BorderTopRightRadius,
		Property::BorderBottomRightRadius,
		Property::BorderBottomLeftRadius,
	]
	.into_iter()
	.any(|p| match style.get(p) {
		Value::Radius(rx, ry) => !rx.is_zero() || !ry.is_zero(),
		Value::Length(l) => !l.is_zero(),
		_ => false,
	})
}
