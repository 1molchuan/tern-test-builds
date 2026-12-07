use std::sync::Arc;

use stencil_color::{PremulRgba8, Rgb8, Rgba8};
use stencil_math::{Affine2, Rect, Size, Vec2};
use stencil_svg::{
	ClipPath, Color, Filter, FilterKind, FilterPrimitive, Group, Mask, MaskType, Options, Pixels,
	Tree,
};

use super::{
	Canvas, Limits, RasterError, RasterOptions, Region, Space, Target, draw_node, rasterize,
};

/// A 10×8 SVG: red left half, blue right half.
const HALVES: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="8">
	<rect width="5" height="8" fill="#f00"/><rect x="5" width="5" height="8" fill="#00f"/></svg>"##;

const RED: PremulRgba8 = PremulRgba8([255, 0, 0, 255]);
const BLUE: PremulRgba8 = PremulRgba8([0, 0, 255, 255]);

fn scale(scale: f32, clip: Option<Region>, limits: Limits) -> RasterOptions {
	RasterOptions { target: Target::Scale(scale), clip, limits, ..RasterOptions::default() }
}

fn region(x: u32, y: u32, width: u32, height: u32) -> Region {
	Region { x, y, width, height }
}

fn pixel(pixels: &Pixels, x: u32, y: u32) -> PremulRgba8 {
	pixels.data[(y * pixels.width + x) as usize]
}

#[test]
fn renders_whole_at_two_scales_without_reparsing() {
	let tree = Tree::from_data(HALVES, &Options::default()).unwrap();
	assert_eq!(tree.size(), Size::new(10.0, 8.0));
	let one = rasterize(&tree, &scale(1.0, None, Limits::NONE)).unwrap();
	assert_eq!((one.width, one.height), (10, 8));
	assert_eq!((pixel(&one, 4, 3), pixel(&one, 5, 3)), (RED, BLUE));
	let three = rasterize(&tree, &scale(3.0, None, Limits::NONE)).unwrap();
	assert_eq!((three.width, three.height), (30, 24));
	assert_eq!((pixel(&three, 14, 20), pixel(&three, 15, 20)), (RED, BLUE));
	// The fractional grid puts the red/blue edge mid-pixel, covered by both.
	let odd = rasterize(&tree, &scale(1.5, None, Limits::NONE)).unwrap();
	assert_eq!((odd.width, odd.height), (15, 12));
	let edge = pixel(&odd, 7, 5).0;
	assert!(edge[0] > 30 && edge[2] > 60, "{edge:?}");
	assert_eq!((pixel(&odd, 6, 5), pixel(&odd, 8, 5)), (RED, BLUE));
}

#[test]
fn a_clip_renders_only_that_region_of_the_scaled_raster() {
	let tree = Tree::from_data(HALVES, &Options::default()).unwrap();
	let full = rasterize(&tree, &scale(4.0, None, Limits::NONE)).unwrap();
	let clip = region(16, 4, 8, 6);
	let part = rasterize(&tree, &scale(4.0, Some(clip), Limits::NONE)).unwrap();
	assert_eq!((part.width, part.height), (8, 6));
	for y in 0..clip.height {
		for x in 0..clip.width {
			assert_eq!(pixel(&part, x, y), pixel(&full, clip.x + x, clip.y + y));
		}
	}
	assert_eq!((pixel(&part, 3, 0), pixel(&part, 4, 0)), (RED, BLUE));
	// Clamped at the raster's edge, empty when it misses entirely.
	let edge = rasterize(&tree, &scale(4.0, Some(region(36, 30, 10, 10)), Limits::NONE)).unwrap();
	assert_eq!((edge.width, edge.height), (4, 2));
	let miss = rasterize(&tree, &scale(4.0, Some(region(40, 0, 5, 5)), Limits::NONE)).unwrap();
	assert_eq!((miss.width, miss.height, miss.data.len()), (0, 0, 0));
}

#[test]
fn an_element_renders_alone_under_its_ancestors_transforms() {
	// The viewBox shifts the square up 2, its parent shifts it right 10, and its
	// own group scales it 2×.
	let tree = Tree::from_data(
		br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10" viewBox="0 2 20 10">
		<g transform="translate(10 0)"><g id="a" transform="scale(2)"><rect x="1" y="2" width="2" height="2" fill="#f00"/></g>
		<rect id="b" x="-10" y="2" width="1" height="1" fill="#00f"/></g></svg>"##,
		&Options::default(),
	)
	.unwrap();
	assert!(tree.node_by_id("missing").is_none());
	let a = tree.node_by_id("a").unwrap();
	assert_eq!(a.abs_layer_bounding_box(), Some(Rect::new(12.0, 2.0, 4.0, 4.0)));
	let mut data = [PremulRgba8([0; 4]); 20 * 10];
	draw_node(a, Space::Document, Affine2::IDENTITY, Rgb8::BLACK, &mut Canvas {
		width:  20,
		height: 10,
		pixels: &mut data,
	});
	let alpha = |x: usize, y: usize| data[y * 20 + x].0[3];
	assert_eq!((alpha(12, 2), alpha(15, 5)), (255, 255));
	assert_eq!((alpha(11, 2), alpha(16, 5), alpha(12, 6)), (0, 0, 0));
	// Only that element: the blue square stays unpainted.
	assert_eq!(alpha(0, 0), 0);
	assert_eq!(tree.root().abs_layer_bounding_box, Some(Rect::new(0.0, 0.0, 16.0, 6.0)));
}

#[test]
fn limits_apply_to_the_region_not_the_zoomed_whole() {
	let tree = Tree::from_data(HALVES, &Options::default()).unwrap();
	let limits = Limits { pixels: 100, ..Limits::NONE };
	assert_eq!(rasterize(&tree, &scale(100.0, None, limits)).err(), Some(RasterError::TooLarge));
	let tile = rasterize(&tree, &scale(100.0, Some(region(495, 0, 10, 10)), limits)).unwrap();
	assert_eq!((pixel(&tile, 9, 0), pixel(&tile, 0, 0)), (BLUE, RED));
	assert!(rasterize(&tree, &scale(0.0, None, Limits::NONE)).is_err());
	assert!(rasterize(&tree, &scale(f32::NAN, None, Limits::NONE)).is_err());
	assert!(Tree::from_data(b"<svg", &Options::default()).is_err());
}

#[test]
fn a_translucent_background_shows_through_and_is_applied_once_with_a_clip() {
	let tree = Tree::from_data(
		br##"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="1"><rect x="1" width="1" height="1" fill="#f00"/></svg>"##,
		&Options::default(),
	)
	.unwrap();
	let mut options =
		RasterOptions { background: Some(Rgba8([0, 0, 200, 128])), ..RasterOptions::default() };
	let full = rasterize(&tree, &options).unwrap();
	let backdrop = PremulRgba8([0, 0, 100, 128]);
	assert_eq!(full.data, [backdrop, RED, backdrop]);
	options.clip = Some(region(1, 0, 2, 1));
	let clipped = rasterize(&tree, &options).unwrap();
	assert_eq!(clipped.data, [RED, backdrop]);
}

#[test]
fn empty_effect_layers_leave_the_backdrop_untouched() {
	let tree = Tree::from_data(HALVES, &Options::default()).unwrap();
	let mut hidden = tree.root.clone();
	hidden.opacity = 0.0;
	let mut outside = tree.root.clone();
	outside.transform = Affine2::from_translation(Vec2::new(20.0, 0.0));
	let mut off_canvas = outside.clone();
	off_canvas.isolate = true;
	let clip = |root| {
		Some(Arc::new(ClipPath {
			id: String::new(),
			transform: Affine2::IDENTITY,
			clip_path: None,
			root,
		}))
	};
	let mask = |rect, root| {
		Some(Arc::new(Mask { id: String::new(), rect, kind: MaskType::Alpha, mask: None, root }))
	};
	let canvas = Rect::new(0.0, 0.0, 10.0, 8.0);
	let empty_filter = |rect, subregion| {
		vec![Arc::new(Filter {
			id: String::new(),
			rect,
			primitives: vec![FilterPrimitive {
				rect:                subregion,
				color_interpolation: Default::default(),
				result:              String::new(),
				kind:                FilterKind::Flood {
					color:   Color::Rgb(Rgb8::BLACK),
					opacity: 1.0,
				},
			}],
		})]
	};

	for root in [
		hidden.clone(),
		off_canvas,
		Group { clip_path: clip(Group::default()), ..tree.root.clone() },
		Group { clip_path: clip(outside.clone()), ..tree.root.clone() },
		Group { mask: mask(canvas, Group::default()), ..tree.root.clone() },
		Group { mask: mask(canvas, hidden), ..tree.root.clone() },
		Group { mask: mask(canvas, outside), ..tree.root.clone() },
		Group { mask: mask(canvas.translate(20.0, 0.0), tree.root.clone()), ..tree.root.clone() },
		Group { filters: empty_filter(Rect::ZERO, canvas), ..tree.root.clone() },
		Group { filters: empty_filter(canvas, Rect::ZERO), ..tree.root },
	] {
		// Keep the original layer bounds to exercise raster culling rather than
		// relying on the tree builder to discard the group.
		let tree = Tree { size: tree.size, root };
		let options =
			RasterOptions { background: Some(Rgba8([0, 0, 200, 128])), ..Default::default() };
		let pixels = rasterize(&tree, &options).unwrap();
		assert_eq!(pixels.data, [PremulRgba8([0, 0, 100, 128]); 80]);
	}
}

#[test]
fn rectangular_clips_match_alpha_masks_at_pixel_and_fractional_edges() {
	for (transform, rendering, antialiased) in [
		("translate(2 1)", "auto", false),
		("translate(2.25 1.25) scale(1.5 2)", "auto", true),
		("translate(2.25 1.25) scale(1.5 2)", "crispEdges", false),
		("translate(8.75 5.75) scale(-1.5 -2)", "auto", true),
	] {
		let shape = format!(
			r#"<rect width="3" height="2" fill="white" transform="{transform}" shape-rendering="{rendering}"/>"#
		);
		let render = |resource, property| {
			let svg = format!(
				r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8">
					<defs>{resource}</defs>
					<rect width="12" height="8" fill="red" {property}="url(#effect)"/>
				</svg>"#
			);
			let tree = Tree::from_str(&svg, &Options::default()).unwrap();
			rasterize(&tree, &RasterOptions::default()).unwrap()
		};
		let clipped = render(format!(r#"<clipPath id="effect">{shape}</clipPath>"#), "clip-path");
		let masked = render(
			format!(
				r#"<mask id="effect" maskUnits="userSpaceOnUse" x="0" y="0" width="12" height="8" mask-type="alpha">{shape}</mask>"#
			),
			"mask",
		);
		assert_eq!(clipped.data, masked.data, "{transform} / {rendering}");
		assert_eq!(pixel(&clipped, 0, 0), PremulRgba8([0; 4]));
		assert!(clipped.data.contains(&RED));
		assert_eq!(
			clipped
				.data
				.iter()
				.any(|pixel| (1..255).contains(&pixel.0[3])),
			antialiased,
		);
	}
}

#[test]
fn disjoint_fractional_effects_can_cover_the_same_pixel() {
	let tree = Tree::from_data(
		br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1">
			<defs>
				<clipPath id="left"><rect x=".1" width=".3" height="1"/></clipPath>
				<mask id="right" maskUnits="userSpaceOnUse" x="0" y="0" width="2" height="1">
					<rect x=".6" width=".3" height="1" fill="white"/>
				</mask>
			</defs>
			<rect width="2" height="1" fill="red" clip-path="url(#left)" mask="url(#right)"/>
		</svg>"#,
		&Options::default(),
	)
	.unwrap();
	let pixels = rasterize(&tree, &RasterOptions::default()).unwrap();
	assert!((1..255).contains(&pixel(&pixels, 0, 0).0[3]));
	assert_eq!(pixel(&pixels, 1, 0), PremulRgba8([0; 4]));
}

#[test]
fn a_masked_layer_keeps_filter_source_pixels_outside_its_bounds() {
	let tree = Tree::from_data(
		br#"<svg xmlns="http://www.w3.org/2000/svg" width="180" height="4">
			<defs>
				<filter id="offset" filterUnits="userSpaceOnUse" x="0" y="0" width="180" height="4">
					<feOffset dx="150"/>
				</filter>
				<mask id="crop" maskUnits="userSpaceOnUse" x="151" y="0" width="1" height="4">
					<rect x="151" width="1" height="4" fill="white"/>
				</mask>
			</defs>
			<g mask="url(#crop)"><rect width="3" height="4" fill="red" filter="url(#offset)"/></g>
		</svg>"#,
		&Options::default(),
	)
	.unwrap();
	let pixels = rasterize(&tree, &RasterOptions::default()).unwrap();
	assert_eq!(pixel(&pixels, 151, 2), RED);
	assert_eq!(pixel(&pixels, 150, 2), PremulRgba8([0; 4]));
	assert_eq!(pixel(&pixels, 152, 2), PremulRgba8([0; 4]));
}

#[test]
fn an_explicit_target_stretches_to_exactly_the_requested_grid() {
	let tree = Tree::from_data(HALVES, &Options::default()).unwrap();
	let options =
		RasterOptions { target: Target::Size { width: 16, height: 3 }, ..Default::default() };
	let pixels = rasterize(&tree, &options).unwrap();
	assert_eq!((pixels.width, pixels.height), (16, 3));
	assert_eq!(pixels.data.len(), 48);
	assert_eq!((pixel(&pixels, 7, 2), pixel(&pixels, 8, 2)), (RED, BLUE));
}

#[test]
fn the_render_color_supplies_a_current_color_fill() {
	let tree = Tree::from_data(
		br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"><rect width="1" height="1" fill="currentColor"/><rect x="1" width="1" height="1" color="blue" fill="currentColor"/></svg>"#,
		&Options::default(),
	)
	.unwrap();
	let options = RasterOptions { current_color: Rgb8::new(255, 0, 0), ..Default::default() };
	let pixels = rasterize(&tree, &options).unwrap();
	assert_eq!(pixels.data, [RED, BLUE]);
}
