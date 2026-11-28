//! Icons of every set as a component: an `<svg>` element whose painter
//! retains the icon's geometry at every scale, tinted with the computed
//! `stroke` (stroke icons) or `color` (fill icons); color icons keep their
//! own paint, mixed ones with their `currentColor` parts in `color`.
//! `url(#ag)` keeps its SVG gradient. Explicit [`IconSet::mask`] exports
//! remain rasterized.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use stencil_color::{Rgb8, Rgba8};
use stencil_hash::HashMap;
use stencil_ui::{
	ComputedStyle, Handle, NodeId, PaintCx, Painted, Tag, Ui,
	css::{Property, Value},
	gfx,
};

use crate::{AnyIcon, IconSet, IconStyle};

/// The page's `<linearGradient id="ag">` (index.html L748): `#44cfff → #3b6cff`
/// along the bounding box diagonal.
const AG_STOPS: [Rgb8; 2] = [Rgb8([0x44, 0xcf, 0xff]), Rgb8([0x3b, 0x6c, 0xff])];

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
	icon:  AnyIcon,
	/// How it paints: the icon's own, kept here so that a paint reads it
	/// beside the rest of its state.
	style: IconStyle,
	/// The drawing of the last paint under its [`tree`] key: a repaint in
	/// the same look takes it from here, without a lookup in the shared
	/// cache. The key names all a drawing depends on and every paint
	/// compares it, so nothing else invalidates it.
	last:  Option<(TreeKey, Option<Rc<ParsedIcon>>)>,
}

/// What an icon's computed style asks of its drawing ([`IconPainted::draw`]).
struct Look {
	/// The stroke width in viewBox units; 0 unless a stroke icon.
	stroke_width: f32,
	/// Whether it strokes with the page's `#ag` gradient.
	gradient:     bool,
	/// A mixed icon's `currentColor`.
	current:      Option<Rgba8>,
	/// The tint; `None` draws the file's own paint (a color icon, or a
	/// stroke icon keeping its `#ag` gradient stroke).
	tint:         Option<gfx::Paint>,
}

impl IconPainted {
	fn new(icon: AnyIcon) -> Self {
		Self { icon, style: icon.style(), last: None }
	}

	/// Draws the icon as `look` says, fitted into `rect`: its retained
	/// drawing mapped onto the box and tinted, nothing parsed or looked up
	/// while the look's stroke width, gradient and current color stay.
	fn draw(&mut self, scene: &mut gfx::Scene, rect: gfx::Rect, look: &Look) {
		if let Some(gfx::Paint::Solid(c)) = &look.tint
			&& c.a() <= 0.0
		{
			return;
		}
		let key = (self.icon, look.stroke_width.to_bits(), look.gradient, look.current);
		if !matches!(&self.last, Some((last, _)) if *last == key) {
			let parsed = tree(self.icon, look.stroke_width, look.gradient, look.current);
			self.last = Some((key, parsed));
		}
		let Some((_, Some(parsed))) = &self.last else {
			return;
		};
		// A box off the icon's aspect fits it centered, as SVG's default
		// `xMidYMid meet` does (a wide logo in a square mark).
		let gfx::Size { w, h } = parsed.drawing.size();
		let scale = (rect.w / w).min(rect.h / h);
		let fit = gfx::Rect::new(
			rect.x + (rect.w - w * scale) / 2.0,
			rect.y + (rect.h - h * scale) / 2.0,
			w * scale,
			h * scale,
		);
		parsed.drawing.draw(scene, fit, look.tint.as_ref());
	}
}

impl Painted for IconPainted {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let rect = cx.content;
		if rect.w <= 0.0 || rect.h <= 0.0 {
			return;
		}
		let stroke_width = match self.style {
			IconStyle::Stroke => stroke_width(cx.style),
			IconStyle::Fill | IconStyle::Mixed | IconStyle::Color => 0.0,
		};
		let (tint, gradient) = match self.style {
			IconStyle::Stroke => match cx.style.get(Property::Stroke) {
				Value::Url(url) if url.trim_start_matches('#') == "ag" => (None, true),
				_ => (Some(gfx::Paint::Solid(cx.style.color(Property::Stroke))), false),
			},
			IconStyle::Fill => (Some(gfx::Paint::Solid(cx.style.color(Property::Color))), false),
			IconStyle::Mixed | IconStyle::Color => (None, false),
		};
		let current =
			(self.style == IconStyle::Mixed).then(|| cx.style.color(Property::Color).to_rgba8());
		self.draw(cx.scene, rect, &Look { stroke_width, gradient, current, tint });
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

/// The source to parse for `icon`: its file with `currentColor` as `current`
/// when given (a mixed icon), plus the page's `#ag` gradient definition when
/// stroking with it (objectBoundingBox units, so each shape gets its own
/// diagonal, as in Chrome).
fn document(icon: AnyIcon, gradient: bool, current: Option<Rgba8>) -> String {
	let source = match current {
		Some(color) => icon.source().replace("currentColor", &color.to_string()),
		None => icon.source().to_owned(),
	};
	if !gradient {
		return source;
	}
	let defs = format!(
		r#"<defs><linearGradient id="ag" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{}"/><stop offset="1" stop-color="{}"/></linearGradient></defs>"#,
		AG_STOPS[0], AG_STOPS[1]
	);
	// After the root start tag (build.rs checked there is one).
	let root_end = source
		.find("<svg")
		.and_then(|at| source[at..].find('>').map(|end| at + end + 1));
	let mut doc = source;
	doc.insert_str(root_end.unwrap_or(0), &defs);
	doc
}

/// The user stylesheet that paints a stroke icon at `stroke_width` (in
/// viewBox units), black (tinted when drawn) or with the `#ag` gradient; CSS
/// beats the file's presentation attributes. Fill icons keep their
/// `currentColor` fill, also tinted when drawn; color icons keep their file
/// as it is.
fn style_sheet(icon: AnyIcon, stroke_width: f32, gradient: bool) -> Option<String> {
	match icon.style() {
		IconStyle::Stroke => {
			let stroke = if gradient { "url(#ag)" } else { "#000" };
			Some(format!("svg{{stroke:{stroke};stroke-width:{stroke_width}}}"))
		},
		IconStyle::Fill | IconStyle::Mixed | IconStyle::Color => None,
	}
}

/// An icon's shared parsed geometry for live drawing and explicit export.
struct ParsedIcon {
	/// Parsed source, also used by explicit raster export.
	tree:    Arc<usvg::Tree>,
	/// Retained commands, shared across rendered sizes and colors.
	drawing: gfx::Svg,
}

/// What a parsed drawing depends on: the icon, its stroke-width bits,
/// whether it strokes with the `#ag` gradient and a mixed icon's current
/// color.
type TreeKey = (AnyIcon, u32, bool, Option<Rgba8>);

/// Parsed drawings by key; independent of rendered size. `None` caches a
/// parse failure.
type TreeCache = HashMap<TreeKey, Option<Rc<ParsedIcon>>>;

/// Mixed icons parsed in this many colors at most; a color past them starts
/// the cache over (a `color` transition must not grow it without bound).
const MIXED_COLORS: usize = 64;

thread_local! {
	/// Parsed trees of every icon but the mixed ones.
	static TREES: RefCell<TreeCache> = RefCell::new(HashMap::default());
	/// Parsed trees of mixed icons, one per current color.
	static MIXED: RefCell<TreeCache> = RefCell::new(HashMap::default());
}

/// The parsed tree for `icon` at `stroke_width`, a mixed icon's
/// `currentColor` as `current`, cached.
fn tree(
	icon: AnyIcon,
	stroke_width: f32,
	gradient: bool,
	current: Option<Rgba8>,
) -> Option<Rc<ParsedIcon>> {
	let key = (icon, stroke_width.to_bits(), gradient, current);
	let cache = if current.is_some() { &MIXED } else { &TREES };
	cache.with_borrow_mut(|trees| {
		if current.is_some() && trees.len() >= MIXED_COLORS && !trees.contains_key(&key) {
			trees.clear();
		}
		trees
			.entry(key)
			.or_insert_with(|| {
				let options = usvg::Options {
					style_sheet: style_sheet(icon, stroke_width, gradient),
					..usvg::Options::default()
				};
				usvg::Tree::from_str(&document(icon, gradient, current), &options)
					.ok()
					.map(|tree| {
						let tree = Arc::new(tree);
						Rc::new(ParsedIcon { drawing: gfx::Svg::new(Arc::clone(&tree)), tree })
					})
			})
			.clone()
	})
}

/// The kit's `.ico` stroke width (viewBox units, so it scales with the
/// icon).
const ICO_STROKE: f32 = 1.45;

/// [`IconSet::mask`]: `icon` rasterized to `size` pixels as a black,
/// straight-alpha RGBA mask.
pub fn mask(icon: AnyIcon, size: [u32; 2]) -> Vec<Rgba8> {
	let Some(mut pixmap) = tiny_skia::Pixmap::new(size[0], size[1]) else {
		return Vec::new();
	};
	let stroke_width = match icon.style() {
		IconStyle::Stroke => ICO_STROKE,
		IconStyle::Fill | IconStyle::Mixed | IconStyle::Color => 0.0,
	};
	if let Some(tree) = tree(icon, stroke_width, false, None) {
		let (vw, vh) = {
			let size = icon.size();
			(size.w, size.h)
		};
		#[expect(clippy::cast_precision_loss, reason = "pixel sizes are far below 2^24")]
		let transform = tiny_skia::Transform::from_scale(size[0] as f32 / vw, size[1] as f32 / vh);
		resvg::render(&tree.tree, transform, &mut pixmap.as_mut());
	}
	// Black keeps premultiplied and straight alpha identical; zero the
	// color so antialiased edges stay black too.
	let mut pixels = Rgba8::vec_from_bytes(pixmap.take());
	for px in &mut pixels {
		*px = Rgb8::BLACK.with_alpha(px.a());
	}
	pixels
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba;

	use super::{IconPainted, Look, Rgb8, Rgba8, document, gfx, tree};
	use crate::{AnyIcon, Icon, IconData, IconSet, IconStyle};

	#[test]
	fn every_icon_parses_plain_and_with_the_gradient() {
		for icon in Icon::ALL.iter().map(|icon| icon.any()) {
			for (sw, gradient) in [(1.45, false), (2.0, false), (1.45, true)] {
				assert!(
					tree(icon, sw, gradient, None).is_some(),
					"{} does not parse: {}",
					icon.name(),
					document(icon, gradient, None)
				);
			}
		}
	}

	/// The first path's stroke width and whether it strokes with a gradient.
	fn first_stroke(tree: &usvg::Tree) -> Option<(f32, bool)> {
		tree.root().children().iter().find_map(|node| match node {
			usvg::Node::Path(path) => path
				.stroke()
				.map(|s| (s.width().get(), matches!(s.paint(), usvg::Paint::LinearGradient(_)))),
			_ => None,
		})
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
		use stencil_ui::{
			ComputedStyle,
			css::{Length, Property, Value},
		};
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
		let thick = tree(Icon::Check.any(), 3.0, false, None).expect("check parses");
		assert_eq!(first_stroke(&thick.tree), Some((3.0, false)));
		let accent = tree(Icon::Check.any(), 1.45, true, None).expect("check parses");
		assert_eq!(first_stroke(&accent.tree), Some((1.45, true)));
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
		let mixed = AnyIcon(&MIXED);
		let fills = |current: Rgba8| {
			let parsed = tree(mixed, 0.0, false, Some(current)).expect("the mixed mark parses");
			let mut fills = Vec::new();
			parsed.tree.root().children().iter().for_each(|node| {
				if let usvg::Node::Path(path) = node
					&& let Some(usvg::Paint::Color(c)) = path.fill().map(usvg::Fill::paint)
				{
					fills.push([c.red, c.green, c.blue]);
				}
			});
			fills
		};
		assert_eq!(fills(Rgba8([0xee, 0xee, 0xf0, 0xff])), [[0xee, 0xee, 0xf0], [0xc7, 0, 7]]);
		assert_eq!(fills(Rgba8([0x11, 0x11, 0x12, 0xff])), [[0x11, 0x11, 0x12], [0xc7, 0, 7]]);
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
	fn drawn(painted: &mut IconPainted, rect: gfx::Rect, look: &Look) -> String {
		let mut scene = gfx::Scene::new();
		painted.draw(&mut scene, rect, look);
		format!("{scene:?}")
	}

	/// Paints `looks` one after another with one painter: each draws what a
	/// painter new to it draws, and not what the look before it drew.
	fn repaints(icon: AnyIcon, looks: &[(gfx::Rect, Look)]) {
		let mut reused = IconPainted::new(icon);
		let mut before = String::new();
		for (rect, look) in looks {
			let now = drawn(&mut reused, *rect, look);
			assert_eq!(now, drawn(&mut IconPainted::new(icon), *rect, look), "{icon:?}");
			assert_ne!(now, before, "{icon:?} drew the look before again");
			before = now;
		}
	}

	#[test]
	fn a_repaint_in_another_look_or_box_draws_what_a_first_paint_does() {
		let small = gfx::Rect::new(4.0, 6.0, 16.0, 16.0);
		let large = gfx::Rect::new(4.0, 6.0, 24.0, 20.0);
		let tint = |red: f32| Some(gfx::Paint::Solid(Rgba::new(red, 0.5, 0.5, 1.0)));
		let stroke = |stroke_width: f32, tint: Option<gfx::Paint>| Look {
			stroke_width,
			gradient: tint.is_none(),
			current: None,
			tint,
		};
		repaints(Icon::Check.any(), &[
			(small, stroke(1.45, tint(0.0))),
			(small, stroke(3.0, tint(0.0))),
			(small, stroke(3.0, tint(1.0))),
			(large, stroke(3.0, tint(1.0))),
			(large, stroke(3.0, None)),
			(small, stroke(1.45, tint(0.0))),
		]);
		let mixed = |current: Rgba8| Look {
			stroke_width: 0.0,
			gradient:     false,
			current:      Some(current),
			tint:         None,
		};
		repaints(AnyIcon(&NESTED), &[
			(small, mixed(Rgba8([0xee, 0xee, 0xf0, 0xff]))),
			(small, mixed(Rgba8([0x11, 0x11, 0x12, 0xff]))),
			(large, mixed(Rgba8([0x11, 0x11, 0x12, 0xff]))),
		]);
	}
}
