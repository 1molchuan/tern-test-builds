//! [`Icon`] as a component: an `<svg>` element whose painter rasterizes the
//! icon's markup into a cached alpha mask and fills it with the computed
//! `stroke` (stroke icons) or `color` (fill icons); the `url(#ag)` gradient
//! stroke is rasterized in color instead.

use std::{
	cell::RefCell,
	hash::{Hash, Hasher},
	rc::Rc,
};

use rustc_hash::{FxHashMap, FxHasher};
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
	/// Shows `icon` in the mounted `<svg>`: between icons of one style a
	/// repaint only, no element replaced (pooled rows swap icons as they
	/// scroll).
	pub fn show<A: 'static>(self, ui: &mut Ui<A>, icon: Icon) {
		let root = self.root;
		match icon.style() {
			IconStyle::Stroke => {
				ui.add_class(root, "ico");
				ui.clear_style_value(root, Property::Width);
				ui.clear_style_value(root, Property::Height);
			},
			IconStyle::Fill => {
				ui.remove_class(root, "ico");
				let [w, h] = icon.size();
				ui.set_style_prop(root, "width", &format!("{w}px"));
				ui.set_style_prop(root, "height", &format!("{h}px"));
			},
		}
		ui.set_painter(root, Some(Rc::new(move |cx: &mut PaintCx<'_>| paint(icon, cx))));
	}
}

/// The source to parse for `icon`: its file, plus the page's `#ag` gradient
/// definition when stroking with it (objectBoundingBox units, so each shape
/// gets its own diagonal, as in Chrome).
fn document(icon: Icon, gradient: bool) -> String {
	let source = icon.source();
	if !gradient {
		return source.to_owned();
	}
	let defs = format!(
		r#"<defs><linearGradient id="ag" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{}"/><stop offset="1" stop-color="{}"/></linearGradient></defs>"#,
		AG_STOPS[0], AG_STOPS[1]
	);
	// After the root start tag (build.rs checked there is one).
	let root_end = source
		.find("<svg")
		.and_then(|at| source[at..].find('>').map(|end| at + end + 1));
	let mut doc = source.to_owned();
	doc.insert_str(root_end.unwrap_or(0), &defs);
	doc
}

/// The user stylesheet that paints a stroke icon at `stroke_width` (in
/// viewBox units), black (a mask) or with the `#ag` gradient; CSS beats the
/// file's presentation attributes. Fill icons keep their `currentColor`
/// fill (black, a mask).
fn style_sheet(icon: Icon, stroke_width: f32, gradient: bool) -> Option<String> {
	match icon.style() {
		IconStyle::Stroke => {
			let stroke = if gradient { "url(#ag)" } else { "#000" };
			Some(format!("svg{{stroke:{stroke};stroke-width:{stroke_width}}}"))
		},
		IconStyle::Fill => None,
	}
}

/// Parsed trees per (icon, stroke-width bits, gradient); `None` caches a
/// parse failure.
type TreeCache = FxHashMap<(Icon, u32, bool), Option<Rc<usvg::Tree>>>;

thread_local! {
	/// Parsed trees per (icon, stroke-width bits, gradient).
	static TREES: RefCell<TreeCache> = RefCell::new(FxHashMap::default());
}

/// The parsed tree for `icon` at `stroke_width`, cached.
fn tree(icon: Icon, stroke_width: f32, gradient: bool) -> Option<Rc<usvg::Tree>> {
	TREES.with_borrow_mut(|trees| {
		trees
			.entry((icon, stroke_width.to_bits(), gradient))
			.or_insert_with(|| {
				let options = usvg::Options {
					style_sheet: style_sheet(icon, stroke_width, gradient),
					..usvg::Options::default()
				};
				usvg::Tree::from_str(&document(icon, gradient), &options)
					.ok()
					.map(Rc::new)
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
			IconStyle::Fill => 0.0,
		};
		if let Some(tree) = tree(self, stroke_width, false) {
			let [vw, vh] = self.size();
			#[expect(clippy::cast_precision_loss, reason = "pixel sizes are far below 2^24")]
			let transform = tiny_skia::Transform::from_scale(size[0] as f32 / vw, size[1] as f32 / vh);
			resvg::render(&tree, transform, &mut pixmap.as_mut());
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
		IconStyle::Fill => 0.0,
	};
	// `None` = the `#ag` gradient stroke, rasterized in color.
	let paint = match icon.style() {
		IconStyle::Stroke => match cx.style.get(Property::Stroke) {
			Value::Url(url) if url.trim_start_matches('#') == "ag" => None,
			_ => Some(gfx::Paint::Solid(cx.style.color(Property::Stroke))),
		},
		IconStyle::Fill => Some(gfx::Paint::Solid(cx.style.color(Property::Color))),
	};
	if let Some(gfx::Paint::Solid(c)) = &paint
		&& c.a() <= 0.0
	{
		return;
	}
	let gradient = paint.is_none();
	let Some(tree) = tree(icon, stroke_width, gradient) else {
		return;
	};
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "positive, small pixel sizes"
	)]
	let size =
		[(rect.w * cx.scale).ceil().max(1.0) as u32, (rect.h * cx.scale).ceil().max(1.0) as u32];
	let mut hasher = FxHasher::default();
	(icon, stroke_width.to_bits(), gradient, size).hash(&mut hasher);
	let key = hasher.finish();
	let [vw, vh] = icon.size();
	#[expect(clippy::cast_precision_loss, reason = "pixel sizes are far below 2^24")]
	let transform = tiny_skia::Transform::from_scale(size[0] as f32 / vw, size[1] as f32 / vh);
	let draw = |pix: &mut tiny_skia::PixmapMut<'_>| resvg::render(&tree, transform, pix);
	match paint {
		Some(paint) => {
			if let Some(mask) = cx.vector_mask(key, size, &draw) {
				cx.scene.mask(rect, mask, &paint);
			}
		},
		None => {
			if let Some(image) = cx.raster_image(key, size, &draw) {
				cx.scene
					.image(rect, gfx::Radii::ZERO, image, 1.0, gfx::Sampling::Linear);
			}
		},
	}
}

#[cfg(test)]
mod tests {
	use super::{Icon, Rgb8, document, tree};

	#[test]
	fn every_icon_parses_plain_and_with_the_gradient() {
		for &icon in Icon::ALL {
			for (sw, gradient) in [(1.45, false), (2.0, false), (1.45, true)] {
				assert!(
					tree(icon, sw, gradient).is_some(),
					"{} does not parse: {}",
					icon.name(),
					document(icon, gradient)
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
		let thick = tree(Icon::Check, 3.0, false).expect("check parses");
		assert_eq!(first_stroke(&thick), Some((3.0, false)));
		let accent = tree(Icon::Check, 1.45, true).expect("check parses");
		assert_eq!(first_stroke(&accent), Some((1.45, true)));
	}
}
