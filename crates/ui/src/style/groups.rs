//! Storage of computed values: longhands in groups, each group an `Rc`
//! shared between styles until one of its values differs.
//!
//! An element declares few longhands. The others take the parent's value
//! (inherited longhands) or what an element declaring nothing computes
//! (reset longhands), so the cascade starts every group from the parent's or
//! the undeclared style's, and copies only the groups it writes. Cloning,
//! comparing and dropping a style then touch the shared groups by pointer.
//! A group holds only inherited or only reset longhands, so its source is
//! one style.

use std::rc::Rc;

use crate::css::{Property, Value};

/// Number of longhands.
const LONGHANDS: usize = Property::LONGHANDS.len();

/// The groups, longhands that are usually declared together apart from the
/// rarely declared (and list-valued) ones.
const GROUPS: [&[Property]; 32] = {
	use Property as P;
	[
		// Reset.
		&[
			P::Display,
			P::Position,
			P::Top,
			P::Right,
			P::Bottom,
			P::Left,
			P::ZIndex,
			P::BoxSizing,
			P::Order,
		],
		&[P::Width, P::Height, P::MinWidth, P::MinHeight, P::MaxWidth, P::MaxHeight],
		&[P::MarginTop, P::MarginRight, P::MarginBottom, P::MarginLeft],
		&[P::PaddingTop, P::PaddingRight, P::PaddingBottom, P::PaddingLeft],
		&[
			P::FlexDirection,
			P::FlexWrap,
			P::FlexGrow,
			P::FlexShrink,
			P::FlexBasis,
			P::AlignItems,
			P::AlignSelf,
			P::AlignContent,
			P::JustifyContent,
			P::JustifyItems,
			P::JustifySelf,
			P::RowGap,
			P::ColumnGap,
		],
		&[P::GridTemplateColumns, P::GridTemplateRows, P::GridColumn, P::GridRow],
		&[
			P::BackgroundColor,
			P::Opacity,
			P::OverflowX,
			P::OverflowY,
			P::VerticalAlign,
			P::UserSelect,
			P::MixBlendMode,
			P::Isolation,
			P::ObjectFit,
		],
		&[
			P::BackgroundImage,
			P::BackgroundPosition,
			P::BackgroundSize,
			P::BackgroundRepeat,
			P::BackgroundOrigin,
			P::BackgroundClip,
		],
		&[
			P::BorderTopWidth,
			P::BorderRightWidth,
			P::BorderBottomWidth,
			P::BorderLeftWidth,
			P::BorderTopStyle,
			P::BorderRightStyle,
			P::BorderBottomStyle,
			P::BorderLeftStyle,
		],
		&[P::BorderTopColor, P::BorderRightColor, P::BorderBottomColor, P::BorderLeftColor],
		&[
			P::BorderTopLeftRadius,
			P::BorderTopRightRadius,
			P::BorderBottomRightRadius,
			P::BorderBottomLeftRadius,
		],
		&[P::BoxShadow, P::Filter, P::BackdropFilter, P::ClipPath, P::WillChange],
		&[
			P::Transform,
			P::TransformOrigin,
			P::Translate,
			P::Rotate,
			P::Scale,
			P::Perspective,
			P::PerspectiveOrigin,
		],
		&[
			P::MaskImage,
			P::MaskPosition,
			P::MaskSize,
			P::MaskRepeat,
			P::MaskOrigin,
			P::MaskClip,
			P::MaskComposite,
			P::MaskMode,
		],
		&[
			P::TextDecorationLine,
			P::TextDecorationStyle,
			P::TextDecorationColor,
			P::TextOverflow,
			P::LineClamp,
		],
		&[
			P::TransitionProperty,
			P::TransitionDuration,
			P::TransitionTimingFunction,
			P::TransitionDelay,
		],
		&[
			P::AnimationName,
			P::AnimationDuration,
			P::AnimationTimingFunction,
			P::AnimationDelay,
			P::AnimationIterationCount,
			P::AnimationDirection,
			P::AnimationFillMode,
			P::AnimationPlayState,
			P::StencilDescendantAnimationDelay,
		],
		&[
			P::ScrollbarWidth,
			P::OverscrollBehavior,
			P::ScrollPaddingTop,
			P::ScrollPaddingRight,
			P::ScrollPaddingBottom,
			P::ScrollPaddingLeft,
			P::TouchAction,
			P::ScrollBehavior,
			P::OverflowAnchor,
			P::ContentVisibility,
			P::ContainIntrinsicWidth,
			P::ContainIntrinsicHeight,
			P::ScrollSnapType,
			P::ScrollSnapAlign,
			P::ScrollSnapStop,
			P::AppRegion,
		],
		&[P::OutlineWidth, P::OutlineStyle, P::OutlineColor, P::OutlineOffset],
		&[P::Content, P::StopColor, P::StopOpacity, P::Rx, P::Ry, P::All],
		// Keep animated clocks separate from retained shape and emitter payloads.
		&[P::StencilProgress, P::StencilTime],
		&[P::StencilShape],
		&[
			P::StencilTextEffect,
			P::StencilTextStagger,
			P::StencilTextOffset,
			P::StencilTextScale,
			P::StencilTextBlur,
			P::StencilTextDuration,
		],
		&[P::StencilSnapshotTransition, P::StencilSnapshotDuration, P::StencilSnapshotTarget],
		&[P::StencilBackgroundExtension, P::StencilParticles],
		&[P::StencilFollow, P::StencilFollowTarget, P::StencilSquash],
		// Inherited.
		&[
			P::Zoom,
			P::FontFamily,
			P::FontSize,
			P::FontWeight,
			P::FontStyle,
			P::LineHeight,
			P::LetterSpacing,
			P::FontVariantNumeric,
			P::WebkitFontSmoothing,
			P::StencilTextSnap,
			P::StencilFontThicken,
		],
		&[P::Color, P::ColorScheme, P::CaretColor, P::ScrollbarColor, P::StencilCaretAnimation],
		&[P::Cursor, P::PointerEvents, P::Visibility, P::ImageRendering],
		&[
			P::TextAlign,
			P::WhiteSpace,
			P::WordBreak,
			P::OverflowWrap,
			P::TextWrap,
			P::TextFit,
			P::TextTransform,
			P::TabSize,
			P::BorderCollapse,
		],
		&[P::ListStyleType, P::ListStylePosition, P::ListStyleImage],
		&[
			P::Stroke,
			P::StrokeWidth,
			P::StrokeLinecap,
			P::StrokeLinejoin,
			P::StrokeMiterlimit,
			P::StrokeDasharray,
			P::StrokeDashoffset,
			P::StrokeOpacity,
			P::Fill,
			P::FillOpacity,
		],
	]
};

/// Number of groups.
const GROUP_COUNT: usize = GROUPS.len();

/// Each longhand's group and index in it (by `Property as usize`), checked
/// at compile time: every longhand is in exactly one group, and no group
/// mixes inherited and reset longhands.
#[expect(clippy::cast_possible_truncation, reason = "32 groups of at most 13 longhands fit `u8`")]
const PLACE: [(u8, u8); LONGHANDS] = {
	let mut place = [(u8::MAX, u8::MAX); LONGHANDS];
	let mut g = 0;
	while g < GROUP_COUNT {
		let group = GROUPS[g];
		let mut i = 0;
		while i < group.len() {
			let p = group[i];
			assert!(!p.is_shorthand(), "groups hold longhands");
			assert!(place[p as usize].0 == u8::MAX, "a longhand is in two groups");
			assert!(p.inherited() == group[0].inherited(), "a group mixes inherited and reset");
			place[p as usize] = (g as u8, i as u8);
			i += 1;
		}
		g += 1;
	}
	let mut p = 0;
	while p < LONGHANDS {
		assert!(place[p].0 != u8::MAX, "a longhand is in no group");
		p += 1;
	}
	place
};

/// Computed values of every longhand, grouped ([`GROUPS`]).
#[derive(Clone, Debug)]
pub(super) struct Values([Rc<[Value]>; GROUP_COUNT]);

impl Values {
	/// Values with `value(p)` for every longhand `p`.
	pub(super) fn from_fn(mut value: impl FnMut(Property) -> Value) -> Self {
		Self(std::array::from_fn(|g| GROUPS[g].iter().map(|&p| value(p)).collect()))
	}

	/// Values sharing every inherited group with `inherited` and every reset
	/// group with `reset`.
	pub(super) fn sharing(inherited: &Self, reset: &Self) -> Self {
		Self(std::array::from_fn(|g| {
			let source = if GROUPS[g][0].inherited() {
				inherited
			} else {
				reset
			};
			Rc::clone(&source.0[g])
		}))
	}

	/// The value of longhand `p`.
	pub(super) fn get(&self, p: Property) -> &Value {
		let (g, i) = PLACE[p as usize];
		&self.0[usize::from(g)][usize::from(i)]
	}

	/// The value of longhand `p`, its group unshared first.
	pub(super) fn get_mut(&mut self, p: Property) -> &mut Value {
		let (g, i) = PLACE[p as usize];
		&mut Rc::make_mut(&mut self.0[usize::from(g)])[usize::from(i)]
	}

	/// Sets longhand `p` to `value`, unsharing its group unless it holds
	/// that value already.
	pub(super) fn set(&mut self, p: Property, value: Value) {
		if *self.get(p) != value {
			*self.get_mut(p) = value;
		}
	}

	/// [`Self::set`] with a copy of `value`, made only when it differs.
	pub(super) fn copy(&mut self, p: Property, value: &Value) {
		if self.get(p) != value {
			*self.get_mut(p) = value.clone();
		}
	}

	/// Calls `f` with every longhand whose value differs between `self`
	/// and `other`, skipping the groups they share.
	pub(super) fn for_each_difference(&self, other: &Self, mut f: impl FnMut(Property)) {
		for (g, (a, b)) in self.0.iter().zip(&other.0).enumerate() {
			if Rc::ptr_eq(a, b) {
				continue;
			}
			for (&p, (x, y)) in GROUPS[g].iter().zip(a.iter().zip(b.iter())) {
				if x != y {
					f(p);
				}
			}
		}
	}
}

impl PartialEq for Values {
	fn eq(&self, other: &Self) -> bool {
		self
			.0
			.iter()
			.zip(&other.0)
			.all(|(a, b)| Rc::ptr_eq(a, b) || a == b)
	}
}
