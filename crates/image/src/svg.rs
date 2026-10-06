//! Parsed SVG documents shared by retained rendering and explicit pixel export.
//!
//! [`Svg::shared_tree`] shares geometry with the GPU renderer without
//! reparsing. [`Svg::rasterize`] maps the SVG's intrinsic box
//! onto a whole-pixel grid of `⌈size × scale⌉` px (stretching the content by
//! the sub-pixel remainder, so the raster fills exactly the box it is drawn
//! over) and renders either all of it or one clip rectangle of it: a viewer
//! zoomed to 3200% renders only the visible region, and only that region is
//! allocated and checked against the [`Limits`].
//!
//! Text renders only with fonts: [`Svg::parse_with`] takes `usvg::Options`
//! carrying a font database (such as [`system_fonts`]); [`Svg::parse`] uses
//! none.
//!
//! [`Svg::element`] and [`Svg::root`] render one element (or the whole
//! document) under any transform onto a caller's pixmap, for content placed
//! by its own coordinates rather than fitted to a box (OpenType SVG glyphs).

use std::sync::{Arc, LazyLock};

use stencil_color::PremulRgba8;
pub use usvg;

use crate::{Bitmap, Error, Limits, PixelRect, PremulBitmap, malformed};

/// A parsed SVG (or gzip-compressed SVGZ) document.
#[derive(Debug)]
pub struct Svg {
	tree: Arc<usvg::Tree>,
}

impl Svg {
	/// Parses `bytes` without fonts (text is not drawn) or external
	/// resources.
	pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
		Self::parse_with(bytes, &usvg::Options::default())
	}

	/// Parses `bytes` with `options` (fonts, resource directory, DPI).
	pub fn parse_with(bytes: &[u8], options: &usvg::Options<'_>) -> Result<Self, Error> {
		let _span = tracing::debug_span!("svg_parse", bytes = bytes.len()).entered();
		let tree = usvg::Tree::from_data(bytes, options).map_err(malformed)?;
		Ok(Self { tree: Arc::new(tree) })
	}

	/// Converts an XML document already read with [`usvg::roxmltree`], for
	/// callers that inspect the markup first.
	pub fn from_xml(
		document: &usvg::roxmltree::Document<'_>,
		options: &usvg::Options<'_>,
	) -> Result<Self, Error> {
		let _span = tracing::debug_span!("svg_from_xml").entered();
		let tree = usvg::Tree::from_xmltree(document, options).map_err(malformed)?;
		Ok(Self { tree: Arc::new(tree) })
	}

	/// The rendered element (`g`, `use`, shape, image or text) with id `id`;
	/// `None` when there is none (the root `svg` element and elements under
	/// `defs` are not rendered elements).
	pub fn element(&self, id: &str) -> Option<Element<'_>> {
		self
			.tree
			.node_by_id(id)
			.map(|node| Element { tree: &self.tree, node: Some(node) })
	}

	/// The whole document as one element.
	pub fn root(&self) -> Element<'_> {
		Element { tree: &self.tree, node: None }
	}

	/// The intrinsic size in CSS px.
	pub fn size(&self) -> [f32; 2] {
		let size = self.tree.size();
		[size.width(), size.height()]
	}

	/// The whole raster's size at `scale` device px per CSS px:
	/// `⌈size × scale⌉`, at least 1 px; `None` for a non-positive or
	/// non-finite scale or a side beyond `u32`.
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "range-checked above"
	)]
	pub fn pixel_size(&self, scale: f32) -> Option<[u32; 2]> {
		if !(scale.is_finite() && scale > 0.0) {
			return None;
		}
		let side = |css: f32| {
			let px = f64::from(css) * f64::from(scale);
			(px.is_finite() && px <= f64::from(u32::MAX)).then(|| (px.ceil() as u32).max(1))
		};
		let [w, h] = self.size();
		Some([side(w)?, side(h)?])
	}

	/// The parsed tree, for callers that inspect or special-case content.
	pub fn tree(&self) -> &usvg::Tree {
		&self.tree
	}

	/// Shares the parsed geometry with retained renderers without reparsing.
	pub fn shared_tree(&self) -> Arc<usvg::Tree> {
		Arc::clone(&self.tree)
	}

	/// Renders at `scale` device px per CSS px: the whole raster
	/// ([`Self::pixel_size`]), or only the pixels of it inside `clip` (a
	/// rectangle of that raster, clamped to it). The result is premultiplied;
	/// it is empty (`0 × 0`) when `clip` misses the raster.
	///
	/// Fails with [`Error::TooLarge`] when the region to allocate exceeds
	/// `limits` (checked first), and with [`Error::Malformed`] for an
	/// invalid scale.
	#[expect(clippy::cast_precision_loss, reason = "pixel coordinates far below 2^24 in practice")]
	pub fn rasterize(
		&self,
		scale: f32,
		clip: Option<PixelRect>,
		limits: Limits,
	) -> Result<PremulBitmap, Error> {
		let [pw, ph] = self
			.pixel_size(scale)
			.ok_or_else(|| malformed("invalid SVG raster scale"))?;
		let whole = PixelRect::new(0, 0, pw, ph);
		let region = clip.map_or(whole, |clip| clip.intersect(whole));
		if region.is_empty() {
			return Ok(Bitmap::default());
		}
		let _span =
			tracing::debug_span!("svg_rasterize", scale, width = region.width, height = region.height)
				.entered();
		if !limits.allow(region.width, region.height) {
			return Err(Error::TooLarge);
		}
		let mut pixmap =
			resvg::tiny_skia::Pixmap::new(region.width, region.height).ok_or(Error::TooLarge)?;
		let [w, h] = self.size();
		let transform = resvg::tiny_skia::Transform::from_row(
			pw as f32 / w,
			0.0,
			0.0,
			ph as f32 / h,
			-(region.x as f32),
			-(region.y as f32),
		);
		resvg::render(&self.tree, transform, &mut pixmap.as_mut());
		Ok(Bitmap {
			width:  region.width,
			height: region.height,
			pixels: PremulRgba8::vec_from_bytes(pixmap.take()),
		})
	}
}

/// One element of an [`Svg`] (or all of it), drawn in the document's canvas
/// space: user units after the root `viewBox` maps onto [`Svg::size`].
#[derive(Clone, Copy, Debug)]
pub struct Element<'a> {
	/// The document.
	tree: &'a usvg::Tree,
	/// The element; `None` for the whole document.
	node: Option<&'a usvg::Node>,
}

impl Element<'_> {
	/// The canvas-space bounds of what the element paints, strokes and
	/// filter regions included; `None` when it paints nothing.
	pub fn bounds(&self) -> Option<usvg::Rect> {
		let rect = match self.node {
			None => self.tree.root().abs_layer_bounding_box().to_rect(),
			Some(usvg::Node::Group(group)) => group.abs_layer_bounding_box().to_rect(),
			Some(node) => node.abs_stroke_bounding_box(),
		};
		(rect.width() > 0.0 && rect.height() > 0.0).then_some(rect)
	}

	/// Paints the element over `pixmap` (premultiplied RGBA), `transform`
	/// mapping the canvas space to pixmap px. An element keeps its
	/// ancestors' transforms but not their opacity, clips, masks or filters.
	pub fn render(&self, transform: usvg::Transform, pixmap: &mut resvg::tiny_skia::PixmapMut<'_>) {
		let Some(node) = self.node else {
			resvg::render(self.tree, transform, pixmap);
			return;
		};
		// resvg draws a node under its own group transform only, shifted so
		// its canvas bounds start at the origin: hand it the ancestors'
		// transform with that shift undone.
		let parent = match node {
			usvg::Node::Group(group) => match group.transform().invert() {
				Some(inverse) => group.abs_transform().pre_concat(inverse),
				None => return,
			},
			_ => node.abs_transform(),
		};
		let Some(bounds) = node.abs_layer_bounding_box() else {
			return;
		};
		let transform = transform
			.pre_concat(parent)
			.pre_translate(bounds.x(), bounds.y());
		resvg::render_node(node, transform, pixmap);
	}
}

/// The installed fonts, indexed once on first use (files memory-mapped,
/// read only for faces text uses): the database a viewer hands
/// [`Svg::parse_with`] so `<text>` draws in the families the SVG names.
pub fn system_fonts() -> Arc<usvg::fontdb::Database> {
	static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
		let _span = tracing::debug_span!("svg_system_fonts").entered();
		let mut db = usvg::fontdb::Database::new();
		db.load_system_fonts();
		Arc::new(db)
	});
	Arc::clone(&FONTS)
}

/// Parses `bytes` (without fonts) and renders it like [`Svg::rasterize`].
pub fn rasterize(
	bytes: &[u8],
	scale: f32,
	clip: Option<PixelRect>,
	limits: Limits,
) -> Result<PremulBitmap, Error> {
	Svg::parse(bytes)?.rasterize(scale, clip, limits)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A 10×8 SVG: red left half, blue right half.
	const HALVES: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="8">
		<rect width="5" height="8" fill="#f00"/><rect x="5" width="5" height="8" fill="#00f"/></svg>"##;

	const RED: PremulRgba8 = PremulRgba8([255, 0, 0, 255]);
	const BLUE: PremulRgba8 = PremulRgba8([0, 0, 255, 255]);

	#[test]
	fn renders_whole_at_two_scales_without_reparsing() {
		let svg = Svg::parse(HALVES).unwrap();
		assert_eq!(svg.size(), [10.0, 8.0]);
		let one = svg.rasterize(1.0, None, Limits::NONE).unwrap();
		assert_eq!((one.width, one.height), (10, 8));
		assert_eq!((one.pixel(4, 3), one.pixel(5, 3)), (RED, BLUE));
		let three = svg.rasterize(3.0, None, Limits::NONE).unwrap();
		assert_eq!((three.width, three.height), (30, 24));
		assert_eq!((three.pixel(14, 20), three.pixel(15, 20)), (RED, BLUE));
		// A fractional scale rounds the grid up and stretches onto it: the
		// red/blue edge lands mid-pixel, covered by both.
		let odd = svg.rasterize(1.5, None, Limits::NONE).unwrap();
		assert_eq!((odd.width, odd.height), (15, 12));
		let edge = odd.pixel(7, 5).0;
		assert!(edge[0] > 30 && edge[2] > 60, "{edge:?}");
		assert_eq!((odd.pixel(6, 5), odd.pixel(8, 5)), (RED, BLUE));
	}

	#[test]
	fn a_clip_renders_only_that_region_of_the_scaled_raster() {
		let svg = Svg::parse(HALVES).unwrap();
		let full = svg.rasterize(4.0, None, Limits::NONE).unwrap();
		let clip = PixelRect::new(16, 4, 8, 6);
		let part = svg.rasterize(4.0, Some(clip), Limits::NONE).unwrap();
		assert_eq!((part.width, part.height), (8, 6));
		assert_eq!(part, full.crop(clip));
		assert_eq!((part.pixel(3, 0), part.pixel(4, 0)), (RED, BLUE));
		// Clamped at the raster's edge, empty when it misses entirely.
		let edge = svg
			.rasterize(4.0, Some(PixelRect::new(36, 30, 10, 10)), Limits::NONE)
			.unwrap();
		assert_eq!((edge.width, edge.height), (4, 2));
		let miss = svg
			.rasterize(4.0, Some(PixelRect::new(40, 0, 5, 5)), Limits::NONE)
			.unwrap();
		assert_eq!((miss.width, miss.height, miss.pixels.len()), (0, 0, 0));
	}

	#[test]
	fn an_element_renders_alone_under_its_ancestors_transforms() {
		// The red square sits at canvas (12..16, 2..6): the viewBox shifts it
		// up 2, its group right 10 and the element's own group scales it 2×.
		let svg = Svg::parse(
			br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10" viewBox="0 2 20 10">
			<g transform="translate(10 0)"><g id="a" transform="scale(2)"><rect x="1" y="2" width="2" height="2" fill="#f00"/></g>
			<rect id="b" x="-10" y="2" width="1" height="1" fill="#00f"/></g></svg>"##,
		)
		.unwrap();
		assert!(svg.element("missing").is_none());
		let a = svg.element("a").unwrap();
		assert_eq!(a.bounds(), usvg::Rect::from_ltrb(12.0, 2.0, 16.0, 6.0));
		let mut pixmap = resvg::tiny_skia::Pixmap::new(20, 10).unwrap();
		a.render(usvg::Transform::identity(), &mut pixmap.as_mut());
		let alpha = |pixmap: &resvg::tiny_skia::Pixmap, x, y| pixmap.pixel(x, y).unwrap().alpha();
		assert_eq!((alpha(&pixmap, 12, 2), alpha(&pixmap, 15, 5)), (255, 255));
		assert_eq!((alpha(&pixmap, 11, 2), alpha(&pixmap, 16, 5), alpha(&pixmap, 12, 6)), (0, 0, 0));
		// Only that element: the blue square stays unpainted.
		assert_eq!(alpha(&pixmap, 0, 0), 0);
		assert_eq!(svg.root().bounds(), usvg::Rect::from_ltrb(0.0, 0.0, 16.0, 6.0));
	}

	#[test]
	fn limits_apply_to_the_region_not_the_zoomed_whole() {
		let svg = Svg::parse(HALVES).unwrap();
		let limits = Limits { pixels: 100, ..Limits::NONE };
		assert_eq!(svg.rasterize(100.0, None, limits), Err(Error::TooLarge));
		let tile = svg
			.rasterize(100.0, Some(PixelRect::new(495, 0, 10, 10)), limits)
			.unwrap();
		assert_eq!((tile.pixel(9, 0), tile.pixel(0, 0)), (BLUE, RED));
		assert!(svg.rasterize(0.0, None, Limits::NONE).is_err());
		assert!(svg.rasterize(f32::NAN, None, Limits::NONE).is_err());
		assert!(rasterize(b"<svg", 1.0, None, Limits::NONE).is_err());
	}
}
