//! [`Icon`] as a component: an `<svg>` element whose painter retains the
//! icon's geometry at every scale, tinted with the computed `stroke`
//! (stroke icons) or `color` (fill icons); color icons keep their own paint,
//! mixed ones with their `currentColor` parts in `color`.
//! `url(#ag)` keeps its SVG gradient. Explicit [`Icon::mask`] exports remain
//! rasterized.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use rustc_hash::FxHashMap;
use stencil_color::{Rgb8, Rgba8};
use stencil_ui::{
	Component, Handle, IntoChild, NodeId, PaintCx, Tag, Ui,
	css::{Property, Value},
	gfx,
};

use crate::{Icon, IconStyle};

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

/// Dynamic icons as markup children: `<button
/// class="nav-row">{icon}…</button>`.
impl<A: 'static> IntoChild<A> for Icon {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		Component::mount(self, ui, parent);
	}
}

impl<A: 'static> Component<A> for Icon {
	type Handle = IconHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> IconHandle {
		let handle = IconHandle { root: ui.create(Tag::Svg) };
		handle.show(ui, self);
		ui.append(parent, handle.root);
		handle
	}
}

impl IconHandle {
	/// Shows `icon` in the mounted `<svg>`: a repaint, no element replaced
	/// (pooled rows swap icons as they scroll). Icons on the 16-unit grid
	/// carry kit's `.ico` (16 px unless their context sizes it); other marks
	/// (the logo) take their viewBox size.
	pub fn show<A: 'static>(self, ui: &mut Ui<A>, icon: Icon) {
		let root = self.root;
		let [w, h] = icon.size();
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
		ui.set_painter(root, Some(Rc::new(move |cx: &mut PaintCx<'_>| paint(icon, cx))));
	}
}

/// The source to parse for `icon`: its file with `currentColor` as `current`
/// when given (a mixed icon), plus the page's `#ag` gradient definition when
/// stroking with it (objectBoundingBox units, so each shape gets its own
/// diagonal, as in Chrome).
fn document(icon: Icon, gradient: bool, current: Option<Rgba8>) -> String {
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
fn style_sheet(icon: Icon, stroke_width: f32, gradient: bool) -> Option<String> {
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

/// Parsed drawings per (icon, stroke-width bits, gradient, a mixed icon's
/// current color); independent of rendered size. `None` caches a parse
/// failure.
type TreeCache = FxHashMap<(Icon, u32, bool, Option<Rgba8>), Option<Rc<ParsedIcon>>>;

/// Mixed icons parsed in this many colors at most; a color past them starts
/// the cache over (a `color` transition must not grow it without bound).
const MIXED_COLORS: usize = 64;

thread_local! {
	/// Parsed trees of every icon but the mixed ones.
	static TREES: RefCell<TreeCache> = RefCell::new(FxHashMap::default());
	/// Parsed trees of mixed icons, one per current color.
	static MIXED: RefCell<TreeCache> = RefCell::new(FxHashMap::default());
}

/// The parsed tree for `icon` at `stroke_width`, a mixed icon's
/// `currentColor` as `current`, cached.
fn tree(
	icon: Icon,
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

impl Icon {
	/// The icon rasterized to `size` pixels as a straight-alpha RGBA mask:
	/// black, with coverage in alpha, stroked at the kit's `.ico` weight
	/// (1.45 at 16 px, scaled with the size). `width * height` pixels,
	/// row-major from the top-left; empty for an empty size.
	pub fn mask(self, size: [u32; 2]) -> Vec<Rgba8> {
		let Some(mut pixmap) = tiny_skia::Pixmap::new(size[0], size[1]) else {
			return Vec::new();
		};
		let stroke_width = match self.style() {
			IconStyle::Stroke => ICO_STROKE,
			IconStyle::Fill | IconStyle::Mixed | IconStyle::Color => 0.0,
		};
		if let Some(tree) = tree(self, stroke_width, false, None) {
			let [vw, vh] = self.size();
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
}

/// The icon painter.
fn paint(icon: Icon, cx: &mut PaintCx<'_>) {
	let rect = cx.content;
	if rect.w <= 0.0 || rect.h <= 0.0 {
		return;
	}
	let stroke_width = match icon.style() {
		IconStyle::Stroke => cx
			.style
			.px_opt(Property::StrokeWidth, 0.0)
			.or_else(|| cx.style.number(Property::StrokeWidth))
			.unwrap_or(1.0),
		IconStyle::Fill | IconStyle::Mixed | IconStyle::Color => 0.0,
	};
	// The tint; `None` draws the file's own paint (a color icon, or a
	// stroke icon keeping its `#ag` gradient stroke).
	let (paint, gradient) = match icon.style() {
		IconStyle::Stroke => match cx.style.get(Property::Stroke) {
			Value::Url(url) if url.trim_start_matches('#') == "ag" => (None, true),
			_ => (Some(gfx::Paint::Solid(cx.style.color(Property::Stroke))), false),
		},
		IconStyle::Fill => (Some(gfx::Paint::Solid(cx.style.color(Property::Color))), false),
		IconStyle::Mixed | IconStyle::Color => (None, false),
	};
	let current =
		(icon.style() == IconStyle::Mixed).then(|| cx.style.color(Property::Color).to_rgba8());
	if let Some(gfx::Paint::Solid(c)) = &paint
		&& c.a() <= 0.0
	{
		return;
	}
	let Some(tree) = tree(icon, stroke_width, gradient, current) else {
		return;
	};
	// A box off the icon's aspect fits it centered, as SVG's default
	// `xMidYMid meet` does (a wide logo in a square mark).
	let [w, h] = tree.drawing.size();
	let scale = (rect.w / w).min(rect.h / h);
	let fit = gfx::Rect::new(
		rect.x + (rect.w - w * scale) / 2.0,
		rect.y + (rect.h - h * scale) / 2.0,
		w * scale,
		h * scale,
	);
	tree.drawing.draw(cx.scene, fit, paint.as_ref());
}

#[cfg(test)]
mod tests {
	use super::{Icon, Rgb8, Rgba8, document, tree};
	use crate::IconStyle;

	#[test]
	fn every_icon_parses_plain_and_with_the_gradient() {
		for &icon in Icon::ALL {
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
	fn the_element_stroke_overrides_the_file() {
		let thick = tree(Icon::Check, 3.0, false, None).expect("check parses");
		assert_eq!(first_stroke(&thick.tree), Some((3.0, false)));
		let accent = tree(Icon::Check, 1.45, true, None).expect("check parses");
		assert_eq!(first_stroke(&accent.tree), Some((1.45, true)));
	}

	#[test]
	fn a_mixed_icon_paints_current_color_and_keeps_its_own() {
		// aiand: its chevron in `currentColor`, its stripe in brand red.
		assert_eq!(Icon::ProviderAiand.style(), IconStyle::Mixed);
		let fills = |current: Rgba8| {
			let parsed = tree(Icon::ProviderAiand, 0.0, false, Some(current)).expect("aiand parses");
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
}
