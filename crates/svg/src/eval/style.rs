//! Used SVG style values shared by static and live document hosts.

use std::{f32::consts::SQRT_2, slice, sync::Arc};

use stencil_color::Rgba;
use stencil_css::{
	FilterFn, FilterFnId, FontFamily as CssFamily, GenericFamily, Image, Keyword as K, Length,
	LengthContext, PaintFallback, Property as P, Value, transform_matrix,
};
use stencil_math::{Affine2, Rect, Size, Vec2};

use crate::{
	FillRule, LineCap, LineJoin, StrokeStyle,
	options::{Font, FontFamily, FontStretch, FontStyle, FontWeight},
	text::{AlignmentBaseline, DominantBaseline, TextAnchor, TextDirection},
	tree::{
		BlendMode, Color, ColorInterpolation, ImageRendering, MaskType, PaintOrder, ShapeRendering,
		TextRendering,
	},
	units::{around, parse_href_id},
};

/// The computed CSS values and coordinate context of one element, including an
/// instanced element.
pub trait Style {
	/// Returns the computed value of an SVG-relevant longhand, after cascade and
	/// inheritance.
	fn get(&self, property: P) -> &Value;

	/// Returns a local resource identifier from a host-specific presentation
	/// hint.
	fn local_reference(&self, _property: P) -> Option<&str> {
		None
	}

	/// Returns the viewport dimensions in local user units for viewport and
	/// percentage lengths.
	fn viewport(&self) -> Size;

	/// Returns the computed font size, in local user units.
	fn font_size(&self) -> f32 {
		match self.get(P::FontSize) {
			Value::Length(Length::Px(size)) | Value::Number(size) => *size,
			_ => 16.0,
		}
	}

	/// Returns the element's computed color, retaining a drawing-context color
	/// when required.
	fn current_color(&self) -> StyleColor {
		match self.get(P::Color) {
			Value::Color(color) => StyleColor::Concrete(*color),
			Value::Keyword(K::CurrentColor) => StyleColor::Context,
			_ => StyleColor::Concrete(Rgba::BLACK),
		}
	}

	/// Supplies the font and viewport bases to resolve a used length against
	/// `percent_base`.
	fn length_context(&self, percent_base: f32) -> LengthContext {
		let viewport = self.viewport();
		LengthContext {
			em: self.font_size(),
			percent_base,
			viewport_width: viewport.w,
			viewport_height: viewport.h,
		}
	}
}

/// A style color before the sink selects the drawing context or its pixel
/// representation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StyleColor {
	/// A concrete CSS color, including its intrinsic alpha.
	Concrete(Rgba),
	/// The drawing context's current color.
	Context,
}

impl StyleColor {
	/// Returns the intrinsic alpha before applying any paint or group opacity.
	pub const fn alpha(self) -> f32 {
		match self {
			Self::Concrete(color) => color.a(),
			Self::Context => 1.0,
		}
	}

	/// Converts a style color to the static tree's color representation and
	/// separate alpha.
	pub fn tree_color(self) -> (Color, f32) {
		match self {
			Self::Concrete(color) => (Color::Rgb(color.to_rgba8().rgb()), color.a()),
			Self::Context => (Color::Current, 1.0),
		}
	}
}

/// Fill or stroke before the evaluator resolves the referenced paint server or
/// instance paint.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PaintSpec<'a> {
	/// Paint nothing.
	#[default]
	None,
	/// Paint a solid color.
	Color(StyleColor),
	/// Try the local paint server, then the optional solid fallback.
	Url(&'a str, Option<StyleColor>),
	/// Use the referring element's fill.
	ContextFill,
	/// Use the referring element's stroke.
	ContextStroke,
}

/// One CSS filter operation, in the element's user coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FilterSpec<'a> {
	/// A filter URL with the local SVG ID, if it can be resolved in this
	/// document.
	Url(Option<&'a str>),
	/// A Gaussian blur with this standard deviation.
	Blur(f32),
	/// A colored shadow behind the source.
	DropShadow {
		/// Horizontal translation.
		dx:      f32,
		/// Vertical translation.
		dy:      f32,
		/// Standard deviation of the shadow blur.
		std_dev: f32,
		/// Shadow color, including intrinsic alpha.
		color:   StyleColor,
	},
	/// Brightness multiplier.
	Brightness(f32),
	/// Contrast multiplier.
	Contrast(f32),
	/// Strength of the grayscale conversion.
	Grayscale(f32),
	/// Hue rotation in degrees.
	HueRotate(f32),
	/// Strength of the color inversion.
	Invert(f32),
	/// Opacity multiplier.
	Opacity(f32),
	/// Saturation multiplier.
	Saturate(f32),
	/// Strength of the sepia conversion.
	Sepia(f32),
	/// A filter provided by the host rather than the SVG tree.
	Registered {
		/// The registered filter function.
		id:   FilterFnId,
		/// The function's computed arguments.
		args: &'a [Value],
	},
}

/// An SVG fill, stroke or marker painting phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintPart {
	/// Shape interior.
	Fill,
	/// Shape outline.
	Stroke,
	/// Shape markers.
	Markers,
}

const DEFAULT_PAINT_ORDER: [PaintPart; 3] =
	[PaintPart::Fill, PaintPart::Stroke, PaintPart::Markers];

/// A compositing blend, including CSS additive blending used by live hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
	/// A blend represented by the standalone SVG tree.
	Standard(BlendMode),
	/// Add premultiplied source and backdrop channels.
	PlusLighter,
}

impl Blend {
	/// Returns the blend used by the resolved SVG tree.
	pub const fn tree_mode(self) -> BlendMode {
		match self {
			Self::Standard(blend) => blend,
			Self::PlusLighter => BlendMode::PlusLighter,
		}
	}
}

/// How the text establishes a bidirectional embedding or isolation context.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnicodeBidi {
	/// Use the surrounding directional context.
	#[default]
	Normal,
	/// Establish a directional embedding.
	Embed,
	/// Isolate the text from surrounding bidirectional text.
	Isolate,
	/// Override the direction of the text.
	Override,
	/// Isolate the text and override its direction.
	IsolateOverride,
	/// Determine direction from the content's Unicode bidi classes.
	Plaintext,
}

/// The orientation and block progression of SVG text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WritingMode {
	/// Horizontal lines progressing downwards.
	#[default]
	HorizontalTb,
	/// Vertical lines progressing leftwards.
	VerticalRl,
	/// Vertical lines progressing rightwards.
	VerticalLr,
}

/// Lines drawn to decorate a text run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecorationLines {
	/// Draw a line under the text.
	pub underline:    bool,
	/// Draw a line over the text.
	pub overline:     bool,
	/// Draw a line through the text.
	pub line_through: bool,
}

/// The keyword of an SVG longhand, if it is a keyword.
pub fn keyword(style: &impl Style, property: P) -> Option<K> {
	match style.get(property) {
		Value::Keyword(keyword) => Some(*keyword),
		_ => None,
	}
}

fn keywords(value: &Value) -> &[K] {
	match value {
		Value::Keyword(keyword) => slice::from_ref(keyword),
		Value::Keywords(list) => list,
		_ => &[],
	}
}

fn number(style: &impl Style, property: P) -> Option<f32> {
	let number = match style.get(property) {
		Value::Number(n) => *n,
		Value::Integer(i) => *i as f32,
		Value::Percentage(p) => *p * 0.01,
		_ => return None,
	};
	number.is_finite().then_some(number)
}

fn length_value(
	style: &impl Style,
	length: &Length,
	percent_base: impl FnOnce() -> f32,
) -> Option<f32> {
	let length = length
		.as_px()
		.unwrap_or_else(|| length.resolve(&style.length_context(percent_base())));
	length.is_finite().then_some(length)
}

/// Resolves an SVG style length, using the supplied basis for percentages.
pub fn length(style: &impl Style, property: P, percent_base: f32) -> Option<f32> {
	read_length(style, property, || percent_base)
}

fn read_length(style: &impl Style, property: P, percent_base: impl FnOnce() -> f32) -> Option<f32> {
	match style.get(property) {
		Value::Length(l) => length_value(style, l, percent_base),
		Value::Number(n) => n.is_finite().then_some(*n),
		_ => None,
	}
}

fn diagonal(viewport: Size) -> f32 {
	viewport.w.hypot(viewport.h) / SQRT_2
}

/// Returns the explicit, nonnegative width and height in user units, or `None`
/// for automatic values.
pub fn dimensions(style: &impl Style) -> [Option<f32>; 2] {
	let viewport = style.viewport();
	[(P::Width, viewport.w), (P::Height, viewport.h)]
		.map(|(property, basis)| length(style, property, basis).filter(|n| *n >= 0.0))
}

/// Returns the two explicit, nonnegative corner radii, or `None` for automatic
/// values.
pub fn radii(style: &impl Style) -> [Option<f32>; 2] {
	let viewport = style.viewport();
	[(P::Rx, viewport.w), (P::Ry, viewport.h)]
		.map(|(property, basis)| length(style, property, basis).filter(|n| *n >= 0.0))
}

/// Returns whether the element participates in drawing at all, regardless of
/// inherited visibility.
pub fn display(style: &impl Style) -> bool {
	keyword(style, P::Display) != Some(K::None)
}

/// Returns whether the element's own geometry is visible.
pub fn visible(style: &impl Style) -> bool {
	!matches!(keyword(style, P::Visibility), Some(K::Hidden | K::Collapse))
}

/// Returns horizontal and vertical SVG viewport clipping, in that order.
pub fn overflow_clip(style: &impl Style) -> [bool; 2] {
	[P::OverflowX, P::OverflowY]
		.map(|property| keyword(style, property).is_some_and(|k| !matches!(k, K::Visible | K::Auto)))
}

/// Returns the used element, fill, stroke, stop or flood opacity.
pub fn opacity(style: &impl Style, property: P) -> f32 {
	number(style, property).unwrap_or(1.0).clamp(0.0, 1.0)
}

/// Resolves a solid color property's `currentColor` against this element, if it
/// has a color.
pub fn color(style: &impl Style, property: P) -> Option<StyleColor> {
	match style.get(property) {
		Value::Color(color) => Some(StyleColor::Concrete(*color)),
		Value::Keyword(K::CurrentColor) => Some(style.current_color()),
		_ => None,
	}
}

/// Returns a colored gradient stop and its independent stop opacity.
pub fn stop_color(style: &impl Style) -> (StyleColor, f32) {
	(
		color(style, P::StopColor).unwrap_or(StyleColor::Concrete(Rgba::BLACK)),
		opacity(style, P::StopOpacity),
	)
}

/// Returns a filter primitive's flood color and its independent opacity.
pub fn flood_color(style: &impl Style) -> (StyleColor, f32) {
	(
		color(style, P::FloodColor).unwrap_or(StyleColor::Concrete(Rgba::BLACK)),
		opacity(style, P::FloodOpacity),
	)
}

/// Returns the color for an SVG lighting primitive.
pub fn lighting_color(style: &impl Style) -> StyleColor {
	color(style, P::LightingColor).unwrap_or(StyleColor::Concrete(Rgba::WHITE))
}

/// Resolves a fill or stroke value while retaining links and instance paints
/// for the evaluator.
pub fn paint(style: &impl Style, property: P) -> PaintSpec<'_> {
	match style.get(property) {
		Value::Keyword(K::None) => PaintSpec::None,
		Value::Keyword(K::ContextFill) => PaintSpec::ContextFill,
		Value::Keyword(K::ContextStroke) => PaintSpec::ContextStroke,
		Value::Keyword(K::CurrentColor) => PaintSpec::Color(style.current_color()),
		Value::Color(c) => PaintSpec::Color(StyleColor::Concrete(*c)),
		Value::Url(url) => parse_href_id(url).map_or(PaintSpec::None, |id| PaintSpec::Url(id, None)),
		Value::PaintUrl(reference) => {
			let (url, fallback) = reference.as_ref();
			let fallback = match fallback {
				PaintFallback::None => None,
				PaintFallback::CurrentColor => Some(style.current_color()),
				PaintFallback::Color(c) => Some(StyleColor::Concrete(*c)),
			};
			parse_href_id(url).map_or_else(
				|| fallback.map_or(PaintSpec::None, PaintSpec::Color),
				|id| PaintSpec::Url(id, fallback),
			)
		},
		_ if property == P::Fill => PaintSpec::Color(StyleColor::Concrete(Rgba::BLACK)),
		_ => PaintSpec::None,
	}
}

/// Returns the winding rule for `fill-rule` or `clip-rule`.
pub fn fill_rule(style: &impl Style, property: P) -> FillRule {
	if keyword(style, property) == Some(K::Evenodd) {
		FillRule::EvenOdd
	} else {
		FillRule::NonZero
	}
}

/// Returns the used stroke width in user units.
pub fn stroke_width(style: &impl Style) -> f32 {
	read_length(style, P::StrokeWidth, || diagonal(style.viewport()))
		.filter(|width| *width >= 0.0)
		.unwrap_or(1.0)
}

/// Returns the shape of an open stroke end.
pub fn line_cap(style: &impl Style) -> LineCap {
	match keyword(style, P::StrokeLinecap) {
		Some(K::Round) => LineCap::Round,
		Some(K::Square) => LineCap::Square,
		_ => LineCap::Butt,
	}
}

/// Returns the shape at a stroke join.
pub fn line_join(style: &impl Style) -> LineJoin {
	match keyword(style, P::StrokeLinejoin) {
		Some(K::Round) => LineJoin::Round,
		Some(K::Bevel) => LineJoin::Bevel,
		Some(K::MiterClip) => LineJoin::MiterClip,
		_ => LineJoin::Miter,
	}
}

/// Returns the miter limit in multiples of the stroke width.
pub fn miter_limit(style: &impl Style) -> f32 {
	number(style, P::StrokeMiterlimit)
		.filter(|n| *n >= 1.0)
		.unwrap_or(4.0)
}

/// Resolves an even, nonempty dash pattern and its offset, requesting the scale
/// only for dashes.
pub fn dashes(style: &impl Style, scale: impl FnOnce() -> f32) -> Option<(Arc<[f32]>, f32)> {
	let Value::Dashes(list) = style.get(P::StrokeDasharray) else {
		return None;
	};
	if list.is_empty()
		|| list
			.iter()
			.all(|length| length.split().is_some_and(|(_, n)| n == 0.0))
	{
		return None;
	}
	let basis = diagonal(style.viewport());
	let cx = style.length_context(basis);
	let scale = scale();
	let pattern: Arc<[f32]> = (0..list.len() * (1 + list.len() % 2))
		.map(|i| list[i % list.len()].resolve(&cx) * scale)
		.collect();
	if pattern.iter().any(|v| !v.is_finite() || *v < 0.0) || !pattern.iter().any(|v| *v > 0.0) {
		return None;
	}
	let offset = length(style, P::StrokeDashoffset, basis).unwrap_or(0.0) * scale;
	Some((pattern, if offset.is_finite() { offset } else { 0.0 }))
}

/// Builds stroke geometry with the caller's path-length normalization, if any.
pub(super) fn stroke_pen(
	style: &impl Style,
	width: f32,
	scale: impl FnOnce() -> f32,
) -> StrokeStyle {
	StrokeStyle {
		width,
		cap: line_cap(style),
		join: line_join(style),
		miter_limit: miter_limit(style),
		dash: dashes(style, scale),
	}
}

/// Returns whether stroke geometry is measured in viewport space.
pub fn non_scaling_stroke(style: &impl Style) -> bool {
	keyword(style, P::VectorEffect) == Some(K::NonScalingStroke)
}

/// Returns a local clip-path, mask or marker ID, skipping unsupported non-URL
/// values.
pub fn reference(style: &impl Style, property: P) -> Option<&str> {
	(match style.get(property) {
		Value::Url(url) => parse_href_id(url),
		Value::Images(images) if property == P::MaskImage => images.iter().find_map(|image| {
			if let Image::Url(url) = image {
				parse_href_id(url)
			} else {
				None
			}
		}),
		_ => None,
	})
	.or_else(|| style.local_reference(property))
}

/// Returns the marker IDs for the starting, intermediate and ending vertices.
pub fn markers(style: &impl Style) -> [Option<&str>; 3] {
	[P::MarkerStart, P::MarkerMid, P::MarkerEnd].map(|property| reference(style, property))
}

/// Returns whether the mask uses alpha coverage or luminance.
pub fn mask_type(style: &impl Style) -> MaskType {
	if keyword(style, P::MaskType) == Some(K::Alpha) {
		MaskType::Alpha
	} else {
		MaskType::Luminance
	}
}

/// Iterates usable CSS filters with their original list indices, for `filter`
/// or `backdrop-filter`.
pub fn filters(style: &impl Style, property: P) -> impl Iterator<Item = (usize, FilterSpec<'_>)> {
	let list = match style.get(property) {
		Value::Filters(list) => list.as_slice(),
		_ => &[],
	};
	list.iter().enumerate().filter_map(move |(index, filter)| {
		Some((index, match filter {
			FilterFn::Url(url) => FilterSpec::Url(parse_href_id(url)),
			FilterFn::Blur(l) => FilterSpec::Blur(
				length_value(style, l, || diagonal(style.viewport())).filter(|n| *n >= 0.0)?,
			),
			FilterFn::Brightness(n) => FilterSpec::Brightness(*n),
			FilterFn::Contrast(n) => FilterSpec::Contrast(*n),
			FilterFn::Grayscale(n) => FilterSpec::Grayscale(n.min(1.0)),
			FilterFn::HueRotate(n) => FilterSpec::HueRotate(*n),
			FilterFn::Invert(n) => FilterSpec::Invert(n.min(1.0)),
			FilterFn::Opacity(n) => FilterSpec::Opacity(n.min(1.0)),
			FilterFn::Saturate(n) => FilterSpec::Saturate(*n),
			FilterFn::Sepia(n) => FilterSpec::Sepia(n.min(1.0)),
			FilterFn::DropShadow(shadow) => {
				let viewport = style.viewport();
				FilterSpec::DropShadow {
					dx:      length_value(style, &shadow.x, || viewport.w)?,
					dy:      length_value(style, &shadow.y, || viewport.h)?,
					std_dev: length_value(style, &shadow.blur, || diagonal(viewport))
						.filter(|n| *n >= 0.0)?,
					color:   shadow
						.color
						.map_or_else(|| style.current_color(), StyleColor::Concrete),
				}
			},
			FilterFn::Registered { id, args } => FilterSpec::Registered { id: *id, args },
		}))
	})
}

/// Resolves the transform origin against the element's view-box dimensions.
pub fn transform_origin(style: &impl Style) -> Vec2 {
	transform_origin_in(style, Rect::from_origin_size(Vec2::ZERO, style.viewport()))
}

fn transform_origin_in(style: &impl Style, reference: Rect) -> Vec2 {
	let Value::Position(position) = style.get(P::TransformOrigin) else {
		return reference.origin();
	};
	reference.origin()
		+ Vec2::new(
			length_value(style, &position.x, || reference.w).unwrap_or(0.0),
			length_value(style, &position.y, || reference.h).unwrap_or(0.0),
		)
}

/// Returns the element's affine transform, accepting a winning SVG attribute
/// matrix and whether it uses the declared origin.
pub fn transform(style: &impl Style, attribute: Option<(Affine2, bool)>) -> Option<Affine2> {
	transform_in(style, attribute, Rect::from_origin_size(Vec2::ZERO, style.viewport()))
}

pub(super) fn transform_in(
	style: &impl Style,
	attribute: Option<(Affine2, bool)>,
	reference: Rect,
) -> Option<Affine2> {
	if let Some((matrix, uses_origin)) = attribute {
		let matrix = if uses_origin {
			around(matrix, transform_origin_in(style, reference))
		} else {
			matrix
		};
		return matrix.is_finite().then_some(matrix);
	}
	let Value::Transforms(transforms) = style.get(P::Transform) else {
		return None;
	};
	if transforms.is_empty() {
		return None;
	}
	let m = transform_matrix(transforms, &style.length_context(0.0), reference.w, reference.h);
	// The SVG scene supports affine maps of z=0, not a varying projective
	// denominator.
	let w = m.w_axis.w;
	if m.x_axis.w != 0.0 || m.y_axis.w != 0.0 || w == 0.0 {
		return None;
	}
	let t = Affine2::from_cols(
		Vec2::new(m.x_axis.x, m.x_axis.y) / w,
		Vec2::new(m.y_axis.x, m.y_axis.y) / w,
		Vec2::new(m.w_axis.x, m.w_axis.y) / w,
	);
	let t = around(t, transform_origin_in(style, reference));
	t.is_finite().then_some(t)
}

/// Returns all three painting phases, appending omitted phases in default
/// order.
pub fn paint_sequence(style: &impl Style) -> [PaintPart; 3] {
	let mut out = DEFAULT_PAINT_ORDER;
	let mut len = 0;
	let mut push = |part| {
		if !out[..len].contains(&part) {
			out[len] = part;
			len += 1;
		}
	};
	for keyword in keywords(style.get(P::PaintOrder)) {
		push(match keyword {
			K::Fill => PaintPart::Fill,
			K::Stroke => PaintPart::Stroke,
			K::Markers => PaintPart::Markers,
			_ => return DEFAULT_PAINT_ORDER,
		});
	}
	for part in DEFAULT_PAINT_ORDER {
		push(part);
	}
	out
}

/// Projects the three-phase order to the relative ordering of fill and stroke.
pub fn paint_order(sequence: [PaintPart; 3]) -> PaintOrder {
	if sequence.into_iter().find(|p| *p != PaintPart::Markers) == Some(PaintPart::Stroke) {
		PaintOrder::StrokeAndFill
	} else {
		PaintOrder::FillAndStroke
	}
}

/// Returns the blend mode for compositing the element with its backdrop.
pub fn blend_mode(style: &impl Style) -> Blend {
	Blend::Standard(match keyword(style, P::MixBlendMode) {
		Some(K::PlusLighter) => return Blend::PlusLighter,
		Some(K::Multiply) => BlendMode::Multiply,
		Some(K::Screen) => BlendMode::Screen,
		Some(K::Overlay) => BlendMode::Overlay,
		Some(K::Darken) => BlendMode::Darken,
		Some(K::Lighten) => BlendMode::Lighten,
		Some(K::ColorDodge) => BlendMode::ColorDodge,
		Some(K::ColorBurn) => BlendMode::ColorBurn,
		Some(K::HardLight) => BlendMode::HardLight,
		Some(K::SoftLight) => BlendMode::SoftLight,
		Some(K::Difference) => BlendMode::Difference,
		Some(K::Exclusion) => BlendMode::Exclusion,
		Some(K::Hue) => BlendMode::Hue,
		Some(K::Saturation) => BlendMode::Saturation,
		Some(K::Color) => BlendMode::Color,
		Some(K::Luminosity) => BlendMode::Luminosity,
		_ => BlendMode::Normal,
	})
}

/// Returns whether an isolated compositing group establishes its own backdrop.
pub fn isolate(style: &impl Style) -> bool {
	keyword(style, P::Isolation) == Some(K::Isolate)
}

/// SVG pointer interaction, independent of how a host stores its CSS values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PointerEvents {
	/// The default: visible, painted parts of the geometry.
	#[default]
	VisiblePainted,
	/// The interior of visible geometry.
	VisibleFill,
	/// The outline of visible geometry.
	VisibleStroke,
	/// Visible interior and outline.
	Visible,
	/// Painted interior and outline regardless of visibility.
	Painted,
	/// The interior regardless of paint or visibility.
	Fill,
	/// The outline regardless of paint or visibility.
	Stroke,
	/// The interior and outline regardless of paint or visibility.
	All,
	/// The bounding rectangle regardless of paint or visibility.
	BoundingBox,
	/// The node is not a pointer target.
	None,
}

impl PointerEvents {
	pub(super) const fn visible_only(self) -> bool {
		matches!(self, Self::VisiblePainted | Self::VisibleFill | Self::VisibleStroke | Self::Visible)
	}

	pub(super) const fn unpainted_stroke(self) -> bool {
		matches!(self, Self::VisibleStroke | Self::Visible | Self::Stroke | Self::All)
	}
}

/// Returns how SVG geometry participates in pointer hit testing.
pub fn pointer_events(style: &impl Style) -> PointerEvents {
	match style.get(P::PointerEvents) {
		Value::Keyword(K::None | K::StencilWheel) => PointerEvents::None,
		Value::Keyword(K::Visible) => PointerEvents::Visible,
		Value::Keyword(K::All) => PointerEvents::All,
		Value::Keyword(K::Fill) | Value::Ident("fill") => PointerEvents::Fill,
		Value::Keyword(K::Stroke) | Value::Ident("stroke") => PointerEvents::Stroke,
		Value::Ident("visiblefill") => PointerEvents::VisibleFill,
		Value::Ident("visiblestroke") => PointerEvents::VisibleStroke,
		Value::Ident("painted") => PointerEvents::Painted,
		Value::Ident("bounding-box") => PointerEvents::BoundingBox,
		_ => PointerEvents::VisiblePainted,
	}
}

/// Returns the pointer icon hint used by interactive SVG consumers.
pub fn cursor(style: &impl Style) -> K {
	keyword(style, P::Cursor).unwrap_or(K::Auto)
}

/// Returns the preference for rendering shapes.
pub fn shape_rendering(style: &impl Style) -> ShapeRendering {
	match keyword(style, P::ShapeRendering) {
		Some(K::OptimizeSpeed) => ShapeRendering::OptimizeSpeed,
		Some(K::CrispEdges) => ShapeRendering::CrispEdges,
		_ => ShapeRendering::GeometricPrecision,
	}
}

/// Returns the preference for rendering text.
pub fn text_rendering(style: &impl Style) -> TextRendering {
	match keyword(style, P::TextRendering) {
		Some(K::OptimizeSpeed) => TextRendering::OptimizeSpeed,
		Some(K::GeometricPrecision) => TextRendering::GeometricPrecision,
		_ => TextRendering::OptimizeLegibility,
	}
}

/// Returns the sampling preference for SVG images.
pub fn image_rendering(style: &impl Style) -> ImageRendering {
	match keyword(style, P::ImageRendering) {
		Some(K::OptimizeSpeed) => ImageRendering::OptimizeSpeed,
		Some(K::Smooth) => ImageRendering::Smooth,
		Some(K::HighQuality) => ImageRendering::HighQuality,
		Some(K::CrispEdges) => ImageRendering::CrispEdges,
		Some(K::Pixelated) => ImageRendering::Pixelated,
		_ => ImageRendering::OptimizeQuality,
	}
}

/// Returns the interpolation color space, using the appropriate SVG default for
/// each longhand.
pub fn color_interpolation(style: &impl Style, property: P) -> ColorInterpolation {
	match keyword(style, property) {
		Some(K::LinearRgb) => ColorInterpolation::LinearRGB,
		Some(K::Srgb) => ColorInterpolation::SRGB,
		_ if property == P::ColorInterpolationFilters => ColorInterpolation::LinearRGB,
		_ => ColorInterpolation::SRGB,
	}
}

/// Returns the font matching request for an SVG text run.
pub fn font(style: &impl Style) -> Font {
	let families = match style.get(P::FontFamily) {
		Value::FontFamilies(list) => list
			.iter()
			.map(|family| match family {
				CssFamily::Named(name) => FontFamily::Named(name.clone()),
				CssFamily::Generic(GenericFamily::Serif | GenericFamily::UiSerif) => FontFamily::Serif,
				CssFamily::Generic(GenericFamily::Monospace | GenericFamily::UiMonospace) => {
					FontFamily::Monospace
				},
				CssFamily::Generic(GenericFamily::Cursive) => FontFamily::Cursive,
				CssFamily::Generic(GenericFamily::Fantasy) => FontFamily::Fantasy,
				CssFamily::Generic(_) => FontFamily::SansSerif,
			})
			.collect(),
		_ => Vec::new(),
	};
	let face = match keyword(style, P::FontStyle) {
		Some(K::Italic) => FontStyle::Italic,
		Some(K::Oblique) => FontStyle::Oblique,
		_ => FontStyle::Normal,
	};
	let weight = number(style, P::FontWeight)
		.map_or_else(FontWeight::default, |n| FontWeight(n.round().clamp(1.0, 1000.0) as u16));
	let variations = match style.get(P::FontVariationSettings) {
		Value::FontVariations(settings) => Some(Arc::clone(settings)),
		_ => None,
	};
	let (stretch, stretch_percent) = match requested_stretch(style) {
		Stretch::Named(_, width) => (width, None),
		Stretch::Percentage(percent) => {
			let width = WIDTHS
				.iter()
				.min_by(|(_, a, _), (_, b, _)| (a - percent).abs().total_cmp(&(b - percent).abs()))
				.map_or(FontStretch::Normal, |(_, _, width)| *width);
			(width, Some(percent))
		},
	};
	Font { families, style: face, weight, stretch, stretch_percent, variations }
}

/// Returns the requested width ratio, without rounding it to a font matching
/// width class.
pub fn font_stretch_ratio(style: &impl Style) -> f32 {
	match requested_stretch(style) {
		Stretch::Named(percent, _) | Stretch::Percentage(percent) => percent * 0.01,
	}
}

enum Stretch {
	Named(f32, FontStretch),
	Percentage(f32),
}

const WIDTHS: [(K, f32, FontStretch); 9] = [
	(K::UltraCondensed, 50.0, FontStretch::UltraCondensed),
	(K::ExtraCondensed, 62.5, FontStretch::ExtraCondensed),
	(K::Condensed, 75.0, FontStretch::Condensed),
	(K::SemiCondensed, 87.5, FontStretch::SemiCondensed),
	(K::Normal, 100.0, FontStretch::Normal),
	(K::SemiExpanded, 112.5, FontStretch::SemiExpanded),
	(K::Expanded, 125.0, FontStretch::Expanded),
	(K::ExtraExpanded, 150.0, FontStretch::ExtraExpanded),
	(K::UltraExpanded, 200.0, FontStretch::UltraExpanded),
];

fn requested_stretch(style: &impl Style) -> Stretch {
	match style.get(P::FontStretch) {
		Value::Length(Length::Percent(p)) | Value::Percentage(p) => Stretch::Percentage(*p),
		Value::Keyword(k) if *k != K::Normal => WIDTHS
			.iter()
			.find(|(keyword, ..)| keyword == k)
			.map_or(Stretch::Named(100.0, FontStretch::Normal), |&(_, percent, width)| {
				Stretch::Named(percent, width)
			}),
		_ => Stretch::Named(100.0, FontStretch::Normal),
	}
}

/// Returns whether SVG text should retain authored spaces rather than
/// collapsing them.
pub fn preserves_spaces(style: &impl Style) -> bool {
	matches!(keyword(style, P::WhiteSpace), Some(K::Pre | K::PreWrap | K::BreakSpaces))
}

/// Returns letter or word spacing in user units.
pub fn spacing(style: &impl Style, property: P) -> f32 {
	length(style, property, style.font_size()).unwrap_or(0.0)
}

/// Returns the explicit line height in user units, or `None` for `normal`.
pub fn line_height(style: &impl Style) -> Option<f32> {
	let size = style.font_size();
	match style.get(P::LineHeight) {
		Value::Number(n) => Some(*n * size),
		Value::Length(l) => length_value(style, l, || size),
		_ => None,
	}
}

/// Returns whether text should request the selected font's small-cap variant.
pub fn small_caps(style: &impl Style) -> bool {
	keyword(style, P::FontVariant) == Some(K::SmallCaps)
}

/// Returns the set of text decoration lines declared on this span.
pub fn decoration_lines(style: &impl Style) -> DecorationLines {
	let list = keywords(style.get(P::TextDecorationLine));
	DecorationLines {
		underline:    list.contains(&K::Underline),
		overline:     list.contains(&K::Overline),
		line_through: list.contains(&K::LineThrough),
	}
}

/// Returns the line style for a text decoration.
pub fn decoration_style(style: &impl Style) -> K {
	keyword(style, P::TextDecorationStyle).unwrap_or(K::Solid)
}

/// Returns how the inline advance of a text chunk is positioned at its anchor.
pub fn text_anchor(style: &impl Style) -> TextAnchor {
	match keyword(style, P::TextAnchor) {
		Some(K::Middle) => TextAnchor::Middle,
		Some(K::End) => TextAnchor::End,
		_ => TextAnchor::Start,
	}
}

/// Returns the dominant baseline established by an element.
pub fn dominant_baseline(style: &impl Style) -> DominantBaseline {
	use DominantBaseline as B;
	match keyword(style, P::DominantBaseline) {
		Some(K::Alphabetic) => B::Alphabetic,
		Some(K::Ideographic) => B::Ideographic,
		Some(K::Middle) => B::Middle,
		Some(K::Central) => B::Central,
		Some(K::Mathematical) => B::Mathematical,
		Some(K::Hanging) => B::Hanging,
		Some(K::TextTop | K::TextBeforeEdge) => B::TextTop,
		Some(K::TextBottom | K::TextAfterEdge) => B::TextBottom,
		_ => B::Auto,
	}
}

/// Returns which baseline of a text span aligns to the baseline of its parent.
pub fn alignment_baseline(style: &impl Style) -> AlignmentBaseline {
	use AlignmentBaseline as B;
	match keyword(style, P::AlignmentBaseline) {
		Some(K::Baseline) => B::Baseline,
		Some(K::BeforeEdge) => B::BeforeEdge,
		Some(K::TextBeforeEdge | K::TextTop) => B::TextBeforeEdge,
		Some(K::Middle) => B::Middle,
		Some(K::Central) => B::Central,
		Some(K::AfterEdge) => B::AfterEdge,
		Some(K::TextAfterEdge | K::TextBottom) => B::TextAfterEdge,
		Some(K::Ideographic) => B::Ideographic,
		Some(K::Alphabetic) => B::Alphabetic,
		Some(K::Hanging) => B::Hanging,
		Some(K::Mathematical) => B::Mathematical,
		_ => B::Auto,
	}
}

/// Returns a baseline displacement toward the text top, using `percent_base`
/// for percentages.
pub fn baseline_shift(style: &impl Style, percent_base: f32) -> f32 {
	match keyword(style, P::BaselineShift) {
		Some(K::Sub) => -style.font_size() * 0.2,
		Some(K::Super) => style.font_size() * 0.4,
		_ => length(style, P::BaselineShift, percent_base).unwrap_or(0.0),
	}
}

/// Returns the writing axes and block direction for SVG text.
pub fn writing_mode(style: &impl Style) -> WritingMode {
	match keyword(style, P::WritingMode) {
		Some(K::VerticalRl | K::Tb | K::TbRl) => WritingMode::VerticalRl,
		Some(K::VerticalLr) => WritingMode::VerticalLr,
		_ => WritingMode::HorizontalTb,
	}
}

/// Returns the base direction of a bidirectional text run.
pub fn direction(style: &impl Style) -> TextDirection {
	if keyword(style, P::Direction) == Some(K::Rtl) {
		TextDirection::Rtl
	} else {
		TextDirection::Ltr
	}
}

/// Returns the text's bidirectional isolation or embedding directive.
pub fn unicode_bidi(style: &impl Style) -> UnicodeBidi {
	match keyword(style, P::UnicodeBidi) {
		Some(K::Embed) => UnicodeBidi::Embed,
		Some(K::Isolate) => UnicodeBidi::Isolate,
		Some(K::BidiOverride) => UnicodeBidi::Override,
		Some(K::IsolateOverride) => UnicodeBidi::IsolateOverride,
		Some(K::Plaintext) => UnicodeBidi::Plaintext,
		_ => UnicodeBidi::Normal,
	}
}
