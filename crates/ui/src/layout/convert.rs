//! Computed style → `taffy::Style`.

use taffy::{
	AlignContent, AlignItems, BoxSizing, Dimension, Display, FlexDirection, FlexWrap, GridPlacement,
	GridTemplateComponent, LengthPercentage, LengthPercentageAuto, Line, MaxTrackSizingFunction,
	MinMax, MinTrackSizingFunction, Overflow, Point, Position, Rect, Size, Style,
	TrackSizingFunction,
	prelude::{TaffyGridLine as _, TaffyGridSpan as _},
};

use crate::{
	ComputedStyle,
	css::{
		Calc, GridLine as CssGridLine, Keyword as K, Length, LengthContext, Property as P, TrackSize,
		Value,
	},
	gfx,
};

/// Style-independent facts about the box being converted.
#[derive(Clone, Copy, Debug)]
pub(super) struct BoxFlags {
	/// Taffy display mode.
	pub display:  Display,
	/// `position: absolute` / `fixed`.
	pub absolute: bool,
	/// Replaced element (`img`, `svg`): its auto width is intrinsic, and
	/// `normal` alignment does not stretch it (grid items, absolute boxes).
	pub replaced: bool,
	/// Form control (`input`, `textarea`): its auto width is intrinsic like
	/// replaced content's, but `normal` alignment stretches it.
	pub control:  bool,
	/// Table wrapper box (not stretched in block layout).
	pub table:    bool,
}

/// Opaque Taffy calc handle for `calc`.
const fn calc_ptr(calc: &Calc) -> *const () {
	std::ptr::from_ref(calc).cast()
}

/// Resolves a calc handle produced by [`calc_ptr`] against `basis`.
pub(super) fn resolve_calc(ptr: *const (), basis: f32, viewport: gfx::Size) -> f32 {
	// SAFETY: every calc handle points at a `Calc` boxed inside a
	// `ComputedStyle` that the node's `BoxData::computed` keeps alive for as
	// long as the converted Taffy style holding the handle exists.
	let calc = unsafe { &*ptr.cast::<Calc>() };
	calc.resolve(&context(basis, viewport))
}

/// A length context for used values (`em` is already px in computed values).
const fn context(basis: f32, viewport: gfx::Size) -> LengthContext {
	LengthContext {
		em:              16.0,
		percent_base:    basis,
		viewport_width:  viewport.w,
		viewport_height: viewport.h,
	}
}

/// A `<length-percentage>`.
fn lp(l: &Length, vp: gfx::Size) -> LengthPercentage {
	match l {
		Length::Px(v) => LengthPercentage::length(*v),
		Length::Percent(p) => LengthPercentage::percent(p / 100.0),
		Length::Calc(c) => LengthPercentage::calc(calc_ptr(c)),
		other => LengthPercentage::length(other.resolve(&context(0.0, vp))),
	}
}

/// A `<length-percentage> | auto`.
fn lpa(v: &Value, vp: gfx::Size) -> LengthPercentageAuto {
	match v {
		Value::Length(Length::Px(v)) => LengthPercentageAuto::length(*v),
		Value::Length(Length::Percent(p)) => LengthPercentageAuto::percent(p / 100.0),
		Value::Length(Length::Calc(c)) => LengthPercentageAuto::calc(calc_ptr(c)),
		Value::Length(other) => LengthPercentageAuto::length(other.resolve(&context(0.0, vp))),
		Value::Number(n) => LengthPercentageAuto::length(*n),
		_ => LengthPercentageAuto::auto(),
	}
}

/// A `<length-percentage>` with keywords as zero.
fn lp_or_zero(v: &Value, vp: gfx::Size) -> LengthPercentage {
	match v {
		Value::Length(l) => lp(l, vp),
		Value::Number(n) => LengthPercentage::length(*n),
		_ => LengthPercentage::length(0.0),
	}
}

/// A size (`width`, `height`, `flex-basis`).
fn dimension(v: &Value, vp: gfx::Size) -> Dimension {
	match v {
		Value::Length(Length::Px(v)) => Dimension::length(*v),
		Value::Length(Length::Percent(p)) => Dimension::percent(p / 100.0),
		Value::Length(Length::Calc(c)) => Dimension::calc(calc_ptr(c)),
		Value::Length(other) => Dimension::length(other.resolve(&context(0.0, vp))),
		Value::Number(n) => Dimension::length(*n),
		Value::Keyword(K::MinContent) => Dimension::min_content(),
		Value::Keyword(K::MaxContent) => Dimension::max_content(),
		Value::Keyword(K::Content) => Dimension::content(),
		_ => Dimension::auto(),
	}
}

/// An `overflow-*` value.
const fn overflow(k: Option<K>) -> Overflow {
	match k {
		Some(K::Hidden) => Overflow::Hidden,
		Some(K::Clip) => Overflow::Clip,
		Some(K::Scroll | K::Auto) => Overflow::Scroll,
		_ => Overflow::Visible,
	}
}

/// `align-items` / `align-self` / `justify-items` / `justify-self`; `None`
/// for `normal`, `auto` and `legacy`.
fn align_items(k: Option<K>) -> Option<AlignItems> {
	Some(match k? {
		K::Start | K::SelfStart | K::Left => AlignItems::START,
		K::End | K::SelfEnd | K::Right => AlignItems::END,
		K::FlexStart => AlignItems::FLEX_START,
		K::FlexEnd => AlignItems::FLEX_END,
		K::Center => AlignItems::CENTER,
		K::Baseline => AlignItems::BASELINE,
		K::Stretch => AlignItems::STRETCH,
		_ => return None,
	})
}

/// `align-content` / `justify-content`; `None` for `normal`.
fn align_content(k: Option<K>) -> Option<AlignContent> {
	Some(match k? {
		K::Start | K::Left => AlignContent::START,
		K::End | K::Right => AlignContent::END,
		K::FlexStart => AlignContent::FLEX_START,
		K::FlexEnd => AlignContent::FLEX_END,
		K::Center => AlignContent::CENTER,
		K::Stretch => AlignContent::STRETCH,
		K::SpaceBetween => AlignContent::SPACE_BETWEEN,
		K::SpaceAround => AlignContent::SPACE_AROUND,
		K::SpaceEvenly => AlignContent::SPACE_EVENLY,
		_ => return None,
	})
}

/// Minimum track sizing function.
fn min_track(t: &TrackSize, vp: gfx::Size) -> MinTrackSizingFunction {
	match t {
		TrackSize::Length(Length::Px(v)) => MinTrackSizingFunction::length(*v),
		TrackSize::Length(Length::Percent(p)) => MinTrackSizingFunction::percent(p / 100.0),
		TrackSize::Length(Length::Calc(c)) => MinTrackSizingFunction::calc(calc_ptr(c)),
		TrackSize::Length(other) => MinTrackSizingFunction::length(other.resolve(&context(0.0, vp))),
		TrackSize::Fr(_) | TrackSize::Auto => MinTrackSizingFunction::auto(),
		TrackSize::MinContent => MinTrackSizingFunction::min_content(),
		TrackSize::MaxContent => MinTrackSizingFunction::max_content(),
		TrackSize::MinMax(min, _) => min_track(min, vp),
	}
}

/// Maximum track sizing function.
fn max_track(t: &TrackSize, vp: gfx::Size) -> MaxTrackSizingFunction {
	match t {
		TrackSize::Length(Length::Px(v)) => MaxTrackSizingFunction::length(*v),
		TrackSize::Length(Length::Percent(p)) => MaxTrackSizingFunction::percent(p / 100.0),
		TrackSize::Length(Length::Calc(c)) => MaxTrackSizingFunction::calc(calc_ptr(c)),
		TrackSize::Length(other) => MaxTrackSizingFunction::length(other.resolve(&context(0.0, vp))),
		TrackSize::Fr(f) => MaxTrackSizingFunction::fr(*f),
		TrackSize::Auto => MaxTrackSizingFunction::auto(),
		TrackSize::MinContent => MaxTrackSizingFunction::min_content(),
		TrackSize::MaxContent => MaxTrackSizingFunction::max_content(),
		TrackSize::MinMax(_, max) => max_track(max, vp),
	}
}

/// One axis of a `grid-column` / `grid-row`: the start and end `<grid-line>`.
fn grid_placement(v: &Value) -> Line<GridPlacement> {
	let (start, end) = match v {
		Value::GridPlacement(start, end) => (grid_line(*start), grid_line(*end)),
		_ => (GridPlacement::Auto, GridPlacement::Auto),
	};
	Line { start, end }
}

/// One `<grid-line>` as a taffy placement.
fn grid_line(line: CssGridLine) -> GridPlacement {
	match line {
		CssGridLine::Auto => GridPlacement::Auto,
		CssGridLine::Line(n) => GridPlacement::from_line_index(n),
		CssGridLine::Span(n) => GridPlacement::from_span(n),
	}
}

/// A `grid-template-*` track list.
fn tracks(v: &Value, vp: gfx::Size) -> Vec<GridTemplateComponent<String>> {
	match v {
		Value::GridTracks(list) => list
			.iter()
			.map(|t| {
				let f: TrackSizingFunction = MinMax { min: min_track(t, vp), max: max_track(t, vp) };
				GridTemplateComponent::Single(f)
			})
			.collect(),
		_ => Vec::new(),
	}
}

/// Converts `cs` for a box with `flags`.
pub(super) fn taffy_style(cs: &ComputedStyle, flags: BoxFlags, vp: gfx::Size) -> Style {
	// Sticky insets apply at paint time (`paint::geometry::sticky_offset`),
	// not as relative offsets.
	let positioned = !matches!(cs.keyword(P::Position), None | Some(K::Static | K::Sticky));
	let inset = if positioned {
		Rect {
			left:   lpa(cs.get(P::Left), vp),
			right:  lpa(cs.get(P::Right), vp),
			top:    lpa(cs.get(P::Top), vp),
			bottom: lpa(cs.get(P::Bottom), vp),
		}
	} else {
		Rect::auto()
	};
	let container = matches!(flags.display, Display::Flex | Display::Grid);
	Style {
		display: flags.display,
		item_is_table: flags.table,
		item_is_replaced: flags.replaced,
		item_is_compressible_replaced: flags.control,
		box_sizing: if cs.is(P::BoxSizing, K::BorderBox) {
			BoxSizing::BorderBox
		} else {
			BoxSizing::ContentBox
		},
		overflow: Point {
			x: overflow(cs.keyword(P::OverflowX)),
			y: overflow(cs.keyword(P::OverflowY)),
		},
		scrollbar_width: 0.0,
		// In-flow boxes are `Relative` whatever their CSS `position`: Taffy
		// then lays out every absolute child it is given. A box gets absolute
		// Taffy children only when it is their containing block (positioned
		// or transformed); the others are placed after the flow
		// (`Tree::place_absolute`).
		position: if flags.absolute {
			Position::Absolute
		} else {
			Position::Relative
		},
		inset,
		size: Size {
			width:  dimension(cs.get(P::Width), vp),
			height: dimension(cs.get(P::Height), vp),
		},
		min_size: Size {
			width:  lpa(cs.get(P::MinWidth), vp),
			height: lpa(cs.get(P::MinHeight), vp),
		},
		max_size: Size {
			width:  lpa(cs.get(P::MaxWidth), vp),
			height: lpa(cs.get(P::MaxHeight), vp),
		},
		margin: Rect {
			left:   lpa(cs.get(P::MarginLeft), vp),
			right:  lpa(cs.get(P::MarginRight), vp),
			top:    lpa(cs.get(P::MarginTop), vp),
			bottom: lpa(cs.get(P::MarginBottom), vp),
		},
		padding: Rect {
			left:   lp_or_zero(cs.get(P::PaddingLeft), vp),
			right:  lp_or_zero(cs.get(P::PaddingRight), vp),
			top:    lp_or_zero(cs.get(P::PaddingTop), vp),
			bottom: lp_or_zero(cs.get(P::PaddingBottom), vp),
		},
		border: Rect {
			left:   lp_or_zero(cs.get(P::BorderLeftWidth), vp),
			right:  lp_or_zero(cs.get(P::BorderRightWidth), vp),
			top:    lp_or_zero(cs.get(P::BorderTopWidth), vp),
			bottom: lp_or_zero(cs.get(P::BorderBottomWidth), vp),
		},
		align_items: align_items(cs.keyword(P::AlignItems)).unwrap_or(AlignItems::NORMAL),
		align_self: align_items(cs.keyword(P::AlignSelf)),
		justify_items: align_items(cs.keyword(P::JustifyItems)).unwrap_or(AlignItems::NORMAL),
		justify_self: align_items(cs.keyword(P::JustifySelf)),
		// A block container with an `align-content` other than `normal` is an
		// independent formatting context in Taffy: only flex and grid
		// containers read it.
		align_content: if container {
			align_content(cs.keyword(P::AlignContent)).unwrap_or(AlignContent::NORMAL)
		} else {
			AlignContent::NORMAL
		},
		justify_content: align_content(cs.keyword(P::JustifyContent)).unwrap_or(AlignContent::NORMAL),
		gap: Size {
			width:  lp_or_zero(cs.get(P::ColumnGap), vp),
			height: lp_or_zero(cs.get(P::RowGap), vp),
		},
		flex_direction: match cs.keyword(P::FlexDirection) {
			Some(K::Column) => FlexDirection::Column,
			Some(K::RowReverse) => FlexDirection::RowReverse,
			Some(K::ColumnReverse) => FlexDirection::ColumnReverse,
			_ => FlexDirection::Row,
		},
		flex_wrap: match cs.keyword(P::FlexWrap) {
			Some(K::Wrap) => FlexWrap::Wrap,
			Some(K::WrapReverse) => FlexWrap::WrapReverse,
			_ => FlexWrap::NoWrap,
		},
		flex_basis: dimension(cs.get(P::FlexBasis), vp),
		flex_grow: cs.number(P::FlexGrow).unwrap_or(0.0),
		flex_shrink: cs.number(P::FlexShrink).unwrap_or(1.0),
		grid_template_rows: tracks(cs.get(P::GridTemplateRows), vp),
		grid_template_columns: tracks(cs.get(P::GridTemplateColumns), vp),
		grid_row: grid_placement(cs.get(P::GridRow)),
		grid_column: grid_placement(cs.get(P::GridColumn)),
		..Style::DEFAULT
	}
}

/// Style of an anonymous box (block or flex/grid item) with initial values.
pub(super) fn anonymous_style() -> Style {
	Style { display: Display::Block, ..Style::DEFAULT }
}

/// Resolved `[top, right, bottom, left]` of four longhands against `basis`.
pub(super) fn edges(cs: &ComputedStyle, props: [P; 4], basis: f32) -> [f32; 4] {
	props.map(|p| cs.px(p, basis))
}

/// Border longhands in `[top, right, bottom, left]` order.
pub(super) const BORDER: [P; 4] =
	[P::BorderTopWidth, P::BorderRightWidth, P::BorderBottomWidth, P::BorderLeftWidth];
/// Padding longhands.
pub(super) const PADDING: [P; 4] =
	[P::PaddingTop, P::PaddingRight, P::PaddingBottom, P::PaddingLeft];
/// Margin longhands.
pub(super) const MARGIN: [P; 4] = [P::MarginTop, P::MarginRight, P::MarginBottom, P::MarginLeft];
