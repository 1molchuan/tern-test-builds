//! Icons of every set as a component: an `<svg>` element whose painter
//! retains the icon's geometry at every scale, tinted with the computed
//! `stroke` (stroke icons) or `color` (fill icons); color icons keep their
//! own paint, mixed ones with their `currentColor` parts in `color`.
//! `url(#ag)` uses the page's accent gradient. Explicit [`IconSet::mask`]
//! exports remain rasterized.

use std::sync::{Arc, LazyLock, OnceLock};

use bytemuck::allocation::cast_vec;
use parking_lot::Mutex;
use stencil_color::{Rgb8, Rgba, Rgba8};
use stencil_hash::HashMap;
use stencil_media::{Look, Options, RasterOptions, Svg, Target, Tint, TintPaints};
use stencil_svg::eval::{positive_size, rect_transform};
use stencil_ui::{
	ComputedStyle, Handle, NodeId, PaintCx, Painted, Tag, Ui,
	css::{Property, Value},
	gfx,
};

use crate::{AnyIcon, IconSet, IconStyle};

/// The page's `#ag` gradient goes from top-left to bottom-right.
static AG_STOPS: LazyLock<Arc<[gfx::Stop]>> = LazyLock::new(|| {
	Arc::from([gfx::Stop { offset: 0.0, color: Rgba::from_u32(0x44cfff) }, gfx::Stop {
		offset: 1.0,
		color:  Rgba::from_u32(0x3b6cff),
	}])
});

/// A stroke icon's base paint and the kit's `.ico` width for raster exports.
const STROKE_STYLE: &str = "svg { stroke: currentColor; stroke-width: 1.45px }";

/// A mounted icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconHandle {
	/// The `<svg>` element.
	pub root: NodeId,
}

impl Handle for IconHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl IconHandle {
	/// Mounts `icon` as a new `<svg>` under `parent`: every set's
	/// `Component::mount` (`icon_component!`).
	pub fn mount<A: 'static>(icon: impl IconSet, ui: &mut Ui<A>, parent: NodeId) -> Self {
		let handle = Self { root: ui.create(Tag::Svg) };
		handle.show(ui, icon);
		ui.append(parent, handle.root);
		handle
	}

	/// Shows `icon` in the mounted `<svg>`: a repaint, no element replaced
	/// (pooled rows swap icons as they scroll). Icons on the 16-unit grid
	/// carry kit's `.ico` (16 px unless their context sizes it); other marks
	/// (the logo) take their viewBox size.
	pub fn show<A: 'static>(self, ui: &mut Ui<A>, icon: impl IconSet) {
		let icon = icon.any();
		let root = self.root;
		let size = icon.size();
		let (w, h) = (size.w, size.h);
		if icon.style() == IconStyle::Stroke || [w, h] == [16.0, 16.0] {
			ui.add_class(root, "ico");
			ui.style(root)
				.clear(Property::Width)
				.clear(Property::Height);
		} else {
			ui.remove_class(root, "ico");
			ui.style(root)
				.set(Property::Width, w)
				.set(Property::Height, h);
		}
		ui.set_painted(root, IconPainted::new(icon));
	}
}

/// An icon's painted content; never culled, as strokes reach past the box.
struct IconPainted {
	icon:   AnyIcon,
	parsed: OnceLock<Option<Arc<ParsedIcon>>>,
}

impl IconPainted {
	const fn new(icon: AnyIcon) -> Self {
		Self { icon, parsed: OnceLock::new() }
	}

	fn parsed(&self) -> Option<&ParsedIcon> {
		self.parsed.get_or_init(|| parsed(self.icon)).as_deref()
	}

	fn look(&self, style: &ComputedStyle) -> Look<'_> {
		match self.icon.style() {
			IconStyle::Stroke => {
				let stroke_width = Some(stroke_width(style));
				if let Value::Url(url) = style.get(Property::Stroke)
					&& url.trim_start_matches('#') == "ag"
					&& let Some(parsed) = self.parsed()
				{
					// The paint server replaces the stroke, not any authored fill.
					return Look { current: Rgba::BLACK, tint: Some(parsed.accent()), stroke_width };
				}
				Look { current: style.color(Property::Stroke), stroke_width, tint: None }
			},
			IconStyle::Fill | IconStyle::Mixed => {
				Look { current: style.color(Property::Color), ..Look::default() }
			},
			IconStyle::Color => Look::default(),
		}
	}

	/// Maps the shared drawing onto `rect` without changing the parsed document.
	fn draw(&self, scene: &mut gfx::Scene, rect: gfx::Rect, look: &Look<'_>) {
		if look.tint.is_none()
			&& look.current.a() <= 0.0
			&& matches!(self.icon.style(), IconStyle::Stroke | IconStyle::Fill)
		{
			return;
		}
		let Some(parsed) = self.parsed() else {
			return;
		};
		// A box off the icon's aspect fits it centered, as SVG's default
		// `xMidYMid meet` does (a wide logo in a square mark).
		let gfx::Size { w, h } = parsed.svg.size();
		let scale = (rect.w / w).min(rect.h / h);
		let fit = gfx::Rect::new(
			rect.x + (rect.w - w * scale) / 2.0,
			rect.y + (rect.h - h * scale) / 2.0,
			w * scale,
			h * scale,
		);
		parsed.svg.drawing().draw(scene, fit, look);
	}
}

impl Painted for IconPainted {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let rect = cx.content;
		if rect.w <= 0.0 || rect.h <= 0.0 {
			return;
		}
		self.draw(cx.scene, rect, &self.look(cx.style));
	}

	fn ink(&self, _border_box: gfx::Rect) -> Option<gfx::Rect> {
		None
	}
}

/// A stroke icon's `stroke-width` in viewBox units. The `<svg>` element is
/// a CSS box, so its computed lengths carry its `zoom`; the viewBox → box
/// mapping scales the drawing by that zoom already (the box is zoomed), so
/// the width is taken back to user units here, as SVG content's own lengths
/// are (`stroke-width: 1.45` under `zoom: 2` strokes 2 × 1.45 css px per
/// unit of box scale, not 4 ×).
fn stroke_width(style: &ComputedStyle) -> f32 {
	let width = match style.get(Property::StrokeWidth) {
		// A bare number is user units already.
		Value::Number(n) => *n,
		_ => style
			.px_opt(Property::StrokeWidth, 0.0)
			.map_or(1.0, |w| w / style.zoom()),
	};
	width.max(0.0)
}

/// One icon's shared document and lazily prepared object-bounding-box accent.
pub struct ParsedIcon {
	/// The parsed document shared by painting and mask exports.
	pub(super) svg: Svg,
	accent:         OnceLock<Vec<gfx::Paint>>,
}

impl ParsedIcon {
	fn accent(&self) -> Tint<'_> {
		let paints = self.accent.get_or_init(|| {
			self
				.svg
				.drawing()
				.shape_boxes()
				.iter()
				.map(|&bounds| {
					// An object-relative paint server has no paint on a zero-area
					// box.
					if !positive_size(bounds.size()) {
						return gfx::Paint::Solid(Rgba::TRANSPARENT);
					}
					accent_gradient(rect_transform(bounds))
				})
				.collect()
		});
		Tint { paints: TintPaints::PerShape(paints), strokes_only: true }
	}
}

fn accent_gradient(transform: stencil_math::Affine2) -> gfx::Paint {
	gfx::Paint::Gradient(
		gfx::Gradient::new(
			gfx::GradientGeometry::Linear { start: gfx::Vec2::ZERO, end: gfx::Vec2::ONE },
			Arc::clone(&AG_STOPS),
		)
		.with_transform(transform)
		.with_interpolation(gfx::AlphaInterpolation::Straight, gfx::GradientColorSpace::Srgb)
		.with_later_hard_stops(),
	)
}

/// One entry per icon across all sets and threads; `None` caches a parse
/// failure.
type Icons = HashMap<AnyIcon, Option<Arc<ParsedIcon>>>;
static ICONS: LazyLock<Mutex<Icons>> = LazyLock::new(Mutex::default);

/// Parses the original source once, sharing it between painting and export.
pub fn parsed(icon: AnyIcon) -> Option<Arc<ParsedIcon>> {
	ICONS
		.lock()
		.entry(icon)
		.or_insert_with(|| {
			let source = icon.source().as_bytes();
			let svg = match icon.style() {
				IconStyle::Stroke => Svg::parse_with(source, Options {
					style_sheet: Some(STROKE_STYLE.into()),
					..Options::default()
				}),
				_ => Svg::parse(source, None),
			}
			.ok()?;
			Some(Arc::new(ParsedIcon { svg, accent: OnceLock::new() }))
		})
		.clone()
}

/// [`IconSet::mask`]: `icon` rasterized to `size` pixels as a black,
/// straight-alpha RGBA mask.
pub fn mask(icon: AnyIcon, [width, height]: [u32; 2]) -> Vec<Rgba8> {
	if width == 0 || height == 0 {
		return Vec::new();
	}
	let Some(parsed) = parsed(icon) else {
		return Vec::new();
	};
	let Ok(bitmap) = parsed.svg.rasterize(&RasterOptions {
		target: Target::Size { width, height },
		current_color: Rgb8::BLACK,
		..RasterOptions::default()
	}) else {
		return Vec::new();
	};
	// Black keeps premultiplied and straight alpha identical; zero the
	// color so antialiased edges stay black too.
	let mut pixels: Vec<Rgba8> = cast_vec(bitmap.pixels);
	for px in &mut pixels {
		*px = Rgb8::BLACK.with_alpha(px.a());
	}
	pixels
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use stencil_math::Affine2;
	use stencil_svg::{Color, Node, Paint};
	use stencil_ui::{
		ComputedStyle,
		css::{Length, Property, Value},
	};

	use super::{AG_STOPS, IconPainted, Look, Rgb8, Rgba, Rgba8, gfx, parsed};
	use crate::{AnyIcon, Icon, IconData, IconSet, IconStyle};

	#[test]
	fn every_icon_parses_plain_and_with_the_gradient() {
		let mut style = ComputedStyle::initial();
		style.set(Property::Stroke, Value::Url("#ag".into()));
		style.set(Property::StrokeWidth, Value::Number(1.45));
		for &icon in Icon::ALL {
			let painted = IconPainted::new(icon.any());
			let parsed = painted
				.parsed()
				.unwrap_or_else(|| panic!("{} does not parse", icon.name()));
			let rect = gfx::Rect::from_origin_size(gfx::Vec2::ZERO, parsed.svg.size());
			let mut scene = gfx::Scene::new();
			painted.draw(&mut scene, rect, &Look::default());
			if icon.style() == IconStyle::Stroke {
				painted.draw(&mut scene, rect, &Look { stroke_width: Some(2.0), ..Look::default() });
				painted.draw(&mut scene, rect, &painted.look(&style));
			}
		}
	}

	#[test]
	fn masks_are_black_with_coverage_in_alpha() {
		let mask = Icon::Check.mask([32, 32]);
		assert_eq!(mask.len(), 32 * 32);
		assert!(mask.iter().any(|px| px.a() == 255));
		assert!(mask.iter().any(|px| px.a() == 0));
		assert!(mask.iter().all(|px| px.rgb() == Rgb8::BLACK));
		assert!(Icon::Check.mask([0, 16]).is_empty());
	}

	#[test]
	fn the_stroke_width_is_in_view_box_units_under_zoom() {
		let mut style = ComputedStyle::initial();
		style.set(Property::StrokeWidth, Value::Length(Length::Px(1.45)));
		assert_eq!(super::stroke_width(&style), 1.45);
		// `stroke-width: 1.45` under `zoom: 2` computes to 2.9px on the
		// zoomed `<svg>`; the zoomed box scales the drawing once already.
		style.set(Property::Zoom, Value::Number(2.0));
		style.set(Property::StrokeWidth, Value::Length(Length::Px(2.9)));
		assert_eq!(super::stroke_width(&style), 1.45);
		style.set(Property::StrokeWidth, Value::Number(1.45));
		assert_eq!(super::stroke_width(&style), 1.45);
	}

	#[test]
	fn the_element_stroke_overrides_the_file() {
		// This file is authored at 1.25; a raster mask uses the kit's 1.45.
		let icon = Icon::BrushMonoline.any();
		let svg = icon.svg().expect("brush-monoline parses");
		let path = svg
			.tree()
			.root
			.children
			.iter()
			.find_map(|node| match node {
				Node::Path(path) if path.stroke.is_some() => Some(path),
				_ => None,
			})
			.expect("brush-monoline has a stroke");
		let stroke = path.stroke.as_ref().unwrap();
		assert_eq!(stroke.style.width, 1.45);
		assert!(matches!(&stroke.paint, Paint::Color(Color::Current)));

		let painted = IconPainted::new(icon);
		let rect = gfx::Rect::from_origin_size(gfx::Vec2::ZERO, svg.size());
		let mut style = ComputedStyle::initial();
		style.set(Property::StrokeWidth, Value::Number(3.0));
		let current = Rgba::from_u32(0xc70007);
		style.set(Property::Stroke, Value::Color(current));
		let look = painted.look(&style);
		assert_eq!(look.current, current);
		assert_eq!(look.stroke_width, Some(3.0));
		assert!(look.tint.is_none());
		let mut scene = gfx::Scene::new();
		painted.draw(&mut scene, rect, &look);
		let stroke_style = gfx::StrokeStyle { width: 3.0, ..stroke.style.clone() };
		let thick = gfx::prepare_stroke(&path.data, &stroke_style);
		assert!((0..scene.command_count()).any(|i| scene.inspect_command(i, |cmd| {
			matches!(cmd, gfx::RecordedCommand::StrokePath {
				stroke, paint: gfx::Paint::Solid(color), ..
			} if stroke.key() == thick.key() && *color == current)
		})));

		style.set(Property::Stroke, Value::Url("#ag".into()));
		let look = painted.look(&style);
		let mut scene = gfx::Scene::new();
		painted.draw(&mut scene, rect, &look);
		assert!((0..scene.command_count()).any(|i| scene.inspect_command(i, |cmd| {
			let gfx::RecordedCommand::StrokePath {
				stroke, paint: gfx::Paint::Gradient(gradient), ..
			} = cmd
			else {
				return false;
			};
			assert_eq!(gradient.stops(), [
				gfx::Stop { offset: 0.0, color: Rgba::from_u32(0x44cfff) },
				gfx::Stop { offset: 1.0, color: Rgba::from_u32(0x3b6cff) },
			]);
			stroke.key() == thick.key()
		})));
	}

	#[test]
	fn the_accent_uses_the_strokes_object_box_and_leaves_the_fill_alone() {
		let mut style = ComputedStyle::initial();
		style.set(Property::Stroke, Value::Url("#ag".into()));
		style.set(Property::StrokeWidth, Value::Number(3.0));
		let rect = gfx::Rect::new(0.0, 0.0, 16.0, 16.0);
		for (icon, transform, filled) in [
			(Icon::Check, Some([9.0, 0.0, 0.0, 7.0, 3.5, 4.5]), false),
			(Icon::FillSolid, Some([10.5, 0.0, 0.0, 10.5, 2.75, 2.75]), true),
			(Icon::Minus, None, false),
		] {
			let expected = transform.map(|m| accent_gradient(Affine2::from_cols_array(&m)));
			let painted = IconPainted::new(icon.any());
			let mut scene = gfx::Scene::new();
			painted.draw(&mut scene, rect, &painted.look(&style));
			let (mut saw_gradient, mut saw_fill) = (false, false);
			for i in 0..scene.command_count() {
				scene.inspect_command(i, |cmd| match cmd {
					gfx::RecordedCommand::FillPath { paint, .. } => {
						assert_eq!(paint, &gfx::Paint::Solid(Rgba::BLACK));
						saw_fill = true;
					},
					gfx::RecordedCommand::StrokePath { paint, .. } => {
						if let Some(expected) = &expected {
							assert_eq!(paint, expected, "{icon:?}");
							saw_gradient = true;
						} else {
							assert_eq!(paint, &gfx::Paint::Solid(Rgba::TRANSPARENT));
						}
					},
					_ => {},
				});
			}
			assert_eq!(saw_gradient, expected.is_some(), "{icon:?}");
			assert_eq!(saw_fill, filled, "{icon:?}");
		}
	}

	/// A mixed mark: a square in `currentColor` beside one in brand red.
	static MIXED: IconData = IconData {
		name:   "mixed",
		source: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path fill="currentColor" d="M0 0h8v8H0z"/><path fill="#c70007" d="M8 8h8v8H8z"/></svg>"##,
		size:   stencil_math::Size::new(16.0, 16.0),
		style:  IconStyle::Mixed,
	};

	#[test]
	fn a_mixed_icon_paints_current_color_and_keeps_its_own() {
		let icon = AnyIcon(&MIXED);
		let svg = icon.svg().expect("the mixed mark parses");
		let colors: Vec<_> = svg
			.tree()
			.root
			.children
			.iter()
			.filter_map(|node| {
				let Node::Path(path) = node else {
					return None;
				};
				match &path.fill.as_ref()?.paint {
					Paint::Color(color) => Some(*color),
					_ => None,
				}
			})
			.collect();
		assert_eq!(colors, [Color::Current, Color::Rgb(Rgb8([0xc7, 0, 7]))]);

		let painted = IconPainted::new(icon);
		let rect = gfx::Rect::from_origin_size(gfx::Vec2::ZERO, svg.size());
		for current in [Rgba::from_u32(0xeeeef0), Rgba::from_u32(0x111112)] {
			let mut scene = gfx::Scene::new();
			painted.draw(&mut scene, rect, &Look { current, ..Look::default() });
			let fills: Vec<_> = (0..scene.command_count())
				.filter_map(|i| {
					scene.inspect_command(i, |cmd| match cmd {
						gfx::RecordedCommand::FillPath { paint: gfx::Paint::Solid(color), .. } => {
							Some(*color)
						},
						_ => None,
					})
				})
				.collect();
			assert_eq!(fills, [current, Rgba::from_u32(0xc70007)]);
		}
	}

	/// A mark with nested groups: a translucent `currentColor` square under
	/// a stroke in brand red.
	static NESTED: IconData = IconData {
		name:   "nested",
		source: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><g transform="matrix(0.5 0 0 0.5 0 0)"><path fill="currentColor" fill-opacity="0.45" d="M2 2h12v12H2z"/><g transform="translate(4 4)"><path fill="none" stroke="#c70007" stroke-width="2" d="M4 4h20v20"/></g></g></svg>"##,
		size:   stencil_math::Size::new(16.0, 16.0),
		style:  IconStyle::Mixed,
	};

	/// What `painted` draws into `rect` as `look`, as the scene's debug text.
	fn drawn(painted: &IconPainted, rect: gfx::Rect, look: &Look<'_>) -> String {
		let mut scene = gfx::Scene::new();
		painted.draw(&mut scene, rect, look);
		format!("{scene:?}")
	}

	/// Paints `looks` one after another with one painter: each draws what a
	/// painter new to it draws, and not what the look before it drew.
	fn repaints(icon: AnyIcon, looks: &[(gfx::Rect, Look<'_>)]) {
		let reused = IconPainted::new(icon);
		let mut before = String::new();
		for (rect, look) in looks {
			let now = drawn(&reused, *rect, look);
			assert_eq!(now, drawn(&IconPainted::new(icon), *rect, look), "{icon:?}");
			assert_ne!(now, before, "{icon:?} drew the look before again");
			before = now;
		}
	}

	#[test]
	fn a_repaint_in_another_look_or_box_draws_what_a_first_paint_does() {
		let small = gfx::Rect::new(4.0, 6.0, 16.0, 16.0);
		let large = gfx::Rect::new(4.0, 6.0, 24.0, 20.0);
		let icon = Icon::Check.any();
		let parsed = parsed(icon).expect("check parses");
		let accent = parsed.accent();
		let stroke = |width: f32, red: f32, tint| Look {
			stroke_width: Some(width),
			current: Rgba::new(red, 0.5, 0.5, 1.0),
			tint,
		};
		repaints(icon, &[
			(small, stroke(1.45, 0.0, None)),
			(small, stroke(3.0, 0.0, None)),
			(small, stroke(3.0, 1.0, None)),
			(large, stroke(3.0, 1.0, None)),
			(large, stroke(3.0, 1.0, Some(accent))),
			(small, stroke(1.45, 0.0, None)),
		]);
		let mixed = |current: Rgba8| Look { current: current.into(), ..Look::default() };
		repaints(AnyIcon(&NESTED), &[
			(small, mixed(Rgba8([0xee, 0xee, 0xf0, 0xff]))),
			(small, mixed(Rgba8([0x11, 0x11, 0x12, 0xff]))),
			(large, mixed(Rgba8([0x11, 0x11, 0x12, 0xff]))),
		]);
	}
}
