//! Headless renders of `Scene::model`, checked pixel by pixel.

use std::sync::Arc;

use glam::{Mat4, Vec3};
use stencil_color::{Rgba, Rgba8};
use stencil_gfx::{
	GlyphImage, GlyphKey, GlyphSource, Gpu, Image, ImageData, ImageFormat, Model, ModelMaterial,
	ModelPart, ModelVertex, ModelView, ModelWrap, Radii, Rect, Renderer, Scene, Topology,
};

struct NoGlyphs;

impl GlyphSource for NoGlyphs {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		None
	}
}

const SIZE: u32 = 64;

/// Camera 2 units in front of the origin looking down −Z, orthographic over
/// x, y ∈ −1..=1.
fn view() -> ModelView {
	let view = Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0));
	let clip = glam::camera::rh::proj::directx::orthographic(-1.0, 1.0, -1.0, 1.0, 0.1, 10.0) * view;
	ModelView { clip, view, base: Rgba::new(0.5, 0.5, 0.5, 1.0), point_size: 1.0 }
}

const fn vertex(position: [f32; 3], normal: [f32; 3]) -> ModelVertex {
	ModelVertex { position, normal, uv: [0.0; 2], color: Rgba8::new(255, 255, 255, 255) }
}

const fn material(diffuse: Rgba, opacity: f32) -> ModelMaterial {
	ModelMaterial {
		diffuse: Some(diffuse),
		specular: Rgba::TRANSPARENT,
		shininess: 32.0,
		opacity,
		texture: None,
		wrap: [ModelWrap::Repeat; 2],
		vertex_colors: true,
		one_sided: false,
		emissive: Rgba::TRANSPARENT,
		unlit: false,
	}
}

/// One part per `(topology, vertices, material)`, indexing its own vertices.
fn model(parts: &[(Topology, Vec<ModelVertex>, ModelMaterial)]) -> Arc<Model> {
	textured(parts, Vec::new())
}

/// [`model`] with `textures` for the materials to name.
fn textured(
	parts: &[(Topology, Vec<ModelVertex>, ModelMaterial)],
	textures: Vec<ImageData>,
) -> Arc<Model> {
	let (mut vertices, mut indices, mut out, mut materials) =
		(Vec::new(), Vec::new(), Vec::new(), Vec::new());
	for (topology, verts, material) in parts {
		let start = indices.len() as u32;
		for v in verts {
			indices.push(vertices.len() as u32);
			vertices.push(*v);
		}
		out.push(ModelPart {
			topology: *topology,
			range:    start..indices.len() as u32,
			material: materials.len() as u32,
		});
		materials.push(material.clone());
	}
	Arc::new(Model::new(vertices, indices, out, materials, textures))
}

/// Premultiplied texels in a row.
fn row(texels: &[[u8; 4]]) -> ImageData {
	ImageData {
		width:  texels.len() as u32,
		height: 1,
		format: ImageFormat::Rgba8Premul,
		bytes:  texels.concat(),
	}
}

/// A quad over the whole render at depth `z`, its texture coordinates from
/// `uv(x, y)` at each corner.
fn quad(z: f32, uv: impl Fn(f32, f32) -> [f32; 2]) -> Vec<ModelVertex> {
	[[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]]
		.into_iter()
		.map(|[x, y]| ModelVertex { uv: uv(x, y), ..vertex([x, y, z], [0.0, 0.0, 1.0]) })
		.collect()
}

/// A triangle covering the center but not the corners, at depth `z`.
fn triangle(z: f32, normal: [f32; 3]) -> Vec<ModelVertex> {
	vec![
		vertex([-0.6, -0.6, z], normal),
		vertex([0.6, -0.6, z], normal),
		vertex([0.0, 0.7, z], normal),
	]
}

fn scene(model: &Arc<Model>, view: &ModelView, rect: Rect) -> Scene {
	let mut scene = Scene::new();
	scene.model(rect, Radii::ZERO, model, view);
	scene
}

fn draw(renderer: &mut Renderer, gpu: &Gpu, scene: &Scene, scale: f32) -> Image {
	let size = (SIZE as f32 * scale) as u32;
	renderer.render_to_image(gpu, scene, &mut NoGlyphs, size, size, scale, Rgba::TRANSPARENT)
}

fn render(model: &Arc<Model>, view: &ModelView) -> Image {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	let full = Rect::new(0.0, 0.0, SIZE as f32, SIZE as f32);
	draw(&mut renderer, &gpu, &scene(model, view, full), 1.0)
}

fn center(image: &Image) -> Rgba8 {
	image.pixel(image.width / 2, image.height / 2)
}

fn close(a: Rgba8, b: Rgba8, tolerance: u8) -> bool {
	a.0.iter().zip(b.0).all(|(x, y)| x.abs_diff(y) <= tolerance)
}

const RED: Rgba = Rgba::new(1.0, 0.0, 0.0, 1.0);
const GREEN: Rgba = Rgba::new(0.0, 1.0, 0.0, 1.0);
const BLUE: Rgba = Rgba::new(0.0, 0.0, 1.0, 1.0);

#[test]
fn a_lit_triangle_facing_the_camera_covers_the_center_only() {
	let image = render(
		&model(&[(Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0))]),
		&view(),
	);
	let Rgba8([r, g, b, a]) = center(&image);
	assert_eq!(a, 255);
	assert!(r > 150 && g < 30 && b < 30, "lit red, got {:?}", center(&image));
	assert!(r < 255 || g > 0, "shaded, not the raw diffuse alone");
	assert_eq!(image.pixel(0, 0).0[3], 0, "corner stays transparent");
	assert_eq!(image.pixel(SIZE - 1, 0).0[3], 0);
}

/// A normal facing the eye (at the center) but away from the key and fill
/// lights: only the ambient light reaches it.
const AWAY: [f32; 3] = [-0.4, -0.5, 0.1];

#[test]
fn unlit_triangles_show_their_exact_albedo() {
	let color = Rgba8::new(200, 120, 40, 255);
	let [r, g, b, _] = color.0.map(|c| f32::from(c) / 255.0);
	let diffuse = Rgba::new(r, g, b, 1.0);
	let normal = Vec3::from(AWAY).normalize().to_array();
	let with = |unlit: bool| {
		let mut m = material(diffuse, 1.0);
		m.unlit = unlit;
		center(&render(&model(&[(Topology::Triangles, triangle(0.0, normal), m)]), &view()))
	};
	let unlit = with(true);
	assert!(close(unlit, color, 1), "unlit shows {color:?} as is, got {unlit:?}");
	let lit = with(false);
	assert!(lit.0[0] < 150, "lit, the same triangle is in the shade, got {lit:?}");
}

#[test]
fn emissive_materials_brighten_ambient_only_triangles() {
	let normal = Vec3::from(AWAY).normalize().to_array();
	let with = |emissive: Rgba| {
		let mut m = material(Rgba::new(0.4, 0.4, 0.4, 1.0), 1.0);
		m.emissive = emissive;
		center(&render(&model(&[(Topology::Triangles, triangle(0.0, normal), m)]), &view()))
	};
	let dark = with(Rgba::TRANSPARENT);
	let glowing = with(Rgba::new(0.5, 0.25, 0.0, 1.0));
	assert_eq!(glowing.0[3], 255);
	assert!(glowing.0[0] > dark.0[0] + 60, "red glows: {dark:?} → {glowing:?}");
	assert!(glowing.0[1] > dark.0[1] + 20, "green glows less: {dark:?} → {glowing:?}");
	assert!(close(Rgba8([glowing.0[2], 0, 0, 0]), Rgba8([dark.0[2], 0, 0, 0]), 1), "no blue added");
}

#[test]
fn the_nearer_triangle_wins_regardless_of_order() {
	let near = (Topology::Triangles, triangle(0.5, [0.0, 0.0, 1.0]), material(GREEN, 1.0));
	let far = (Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0));
	for parts in [[near.clone(), far.clone()], [far, near]] {
		let Rgba8([r, g, _, a]) = center(&render(&model(&parts), &view()));
		assert_eq!(a, 255);
		assert!(g > 150 && r < 30, "near green over far red, got r {r} g {g}");
	}
}

#[test]
fn zero_normals_shade_like_the_explicit_face_normal() {
	// A tilted triangle: its face normal is not the view axis.
	let p = [[-0.7, -0.7, 0.0], [0.7, -0.6, 0.5], [0.0, 0.8, -0.2]];
	let face = (Vec3::from(p[1]) - Vec3::from(p[0]))
		.cross(Vec3::from(p[2]) - Vec3::from(p[0]))
		.normalize()
		.to_array();
	let with = |normal: [f32; 3]| {
		let verts = p.iter().map(|&q| vertex(q, normal)).collect();
		center(&render(&model(&[(Topology::Triangles, verts, material(Rgba::WHITE, 1.0))]), &view()))
	};
	let flat = with([0.0; 3]);
	let explicit = with(face);
	let flipped = with(face.map(|v| -v));
	assert_eq!(flat.0[3], 255);
	assert!(close(flat, explicit, 3), "flat {flat:?} vs explicit {explicit:?}");
	assert!(close(flipped, explicit, 3), "two-sided: {flipped:?} vs {explicit:?}");
	let facing = with([0.0, 0.0, 1.0]);
	assert!(!close(facing, explicit, 3), "the tilt shows in the lighting");
}

#[test]
fn points_splat_point_size_css_px_at_the_device_scale() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	let model =
		model(&[(Topology::Points, vec![vertex([0.0, 0.0, 0.0], [0.0; 3])], material(BLUE, 1.0))]);
	let mut view = view();
	view.point_size = 10.0;
	let rect = Rect::new(0.0, 0.0, SIZE as f32, SIZE as f32);
	let image = draw(&mut renderer, &gpu, &scene(&model, &view, rect), 2.0);
	let row = image.height / 2;
	let covered = (0..image.width)
		.filter(|&x| image.pixel(x, row).0[3] > 127)
		.count();
	assert!((18..=22).contains(&covered), "a 20 device px splat, got {covered}");
	let Rgba8([r, _, b, a]) = image.pixel(image.width / 2, row);
	assert_eq!((r, b, a), (0, 255, 255), "points are unlit");
}

#[test]
fn lines_draw_unlit_across_the_render() {
	let line = vec![vertex([-0.9, 0.0, 0.0], [0.0; 3]), vertex([0.9, 0.0, 0.0], [0.0; 3])];
	let image = render(&model(&[(Topology::Lines, line, material(GREEN, 1.0))]), &view());
	let lit = (0..SIZE)
		.filter(|&y| image.pixel(SIZE / 2, y).0[1] > 0)
		.count();
	assert!((1..=2).contains(&lit), "about one device px wide, got {lit}");
	assert_eq!(image.pixel(0, SIZE / 2).0[3], 0, "the segment ends inside");
}

#[test]
fn translucent_parts_blend_over_opaque_ones() {
	// Listed first: still drawn after the opaque part, over it.
	let glass = (Topology::Triangles, triangle(0.5, [0.0, 0.0, 1.0]), material(BLUE, 0.5));
	let solid = (Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0));
	let Rgba8([r, _, b, a]) = center(&render(&model(&[glass.clone(), solid]), &view()));
	assert_eq!(a, 255);
	assert!(r > 60 && b > 60, "both show through, got r {r} b {b}");
	let Rgba8([_, _, _, a]) = center(&render(&model(&[glass]), &view()));
	assert!((110..=145).contains(&a), "half opacity alone, got {a}");
}

#[test]
fn maps_repeat_clamp_or_show_once_outside_their_coordinates() {
	// Left texel red, right blue; u runs −1..=2 across the render, v stays
	// inside. Column 16 is at u ≈ −0.23, column 48 at u ≈ 1.27.
	let map = row(&[[255, 0, 0, 255], [0, 0, 255, 255]]);
	let at = |wrap: ModelWrap| {
		let mut m = material(Rgba::WHITE, 1.0);
		m.unlit = true;
		m.texture = Some(0);
		m.wrap = [wrap, ModelWrap::Repeat];
		let verts = quad(0.0, |x, _| [1.5 * x + 0.5, 0.5]);
		let image = render(&textured(&[(Topology::Triangles, verts, m)], vec![map.clone()]), &view());
		(image.pixel(16, SIZE / 2), image.pixel(48, SIZE / 2))
	};
	let red = |p: Rgba8| p.0[0] > 200 && p.0[2] < 60;
	let blue = |p: Rgba8| p.0[2] > 200 && p.0[0] < 60;
	let (left, right) = at(ModelWrap::Repeat);
	assert!(blue(left) && red(right), "tiles: {left:?} {right:?}");
	let (left, right) = at(ModelWrap::Clamp);
	assert!(red(left) && blue(right), "edges stretch: {left:?} {right:?}");
	let (left, right) = at(ModelWrap::Once);
	let white = Rgba8::new(255, 255, 255, 255);
	assert!(close(left, white, 1) && close(right, white, 1), "no map: {left:?} {right:?}");
}

#[test]
fn texture_and_vertex_alpha_blend_the_part_over_what_is_behind() {
	let far = (Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0));
	// A cutout map: a transparent texel everywhere this quad samples.
	let mut cutout = material(GREEN, 1.0);
	cutout.texture = Some(0);
	let near = (Topology::Triangles, quad(0.5, |_, _| [0.25, 0.5]), cutout);
	let map = row(&[[0, 0, 0, 0], [0, 255, 0, 255]]);
	for parts in [[near.clone(), far.clone()], [far.clone(), near.clone()]] {
		let Rgba8([r, g, _, a]) = center(&render(&textured(&parts, vec![map.clone()]), &view()));
		assert!(a == 255 && r > 150 && g < 30, "red through the cutout, got r {r} g {g} a {a}");
	}
	// Half-transparent texels: listed first, the part still blends over the
	// far one rather than hiding it.
	let half = row(&[[0, 128, 0, 128], [0, 255, 0, 255]]);
	let Rgba8([r, g, _, a]) = center(&render(&textured(&[near, far.clone()], vec![half]), &view()));
	assert!(a == 255 && r > 60 && g > 60, "green over red, got r {r} g {g} a {a}");
	let mut clear = triangle(0.5, [0.0, 0.0, 1.0]);
	for v in &mut clear {
		v.color = Rgba8::new(0, 255, 0, 0);
	}
	let invisible = (Topology::Triangles, clear, material(GREEN, 1.0));
	let Rgba8([r, g, _, a]) = center(&render(&model(&[invisible, far]), &view()));
	assert!(a == 255 && r > 150 && g < 30, "red through zero vertex alpha, got r {r} g {g}");
}

#[test]
fn fragments_with_zero_alpha_never_hide_what_is_behind() {
	// Opaque by opacity (drawn first, with depth writes) yet its diffuse
	// alpha is zero: discarded, so the far triangle still shows.
	let ghost = (
		Topology::Triangles,
		triangle(0.5, [0.0, 0.0, 1.0]),
		material(Rgba::new(0.0, 1.0, 0.0, 0.0), 1.0),
	);
	let far = (Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0));
	let Rgba8([r, g, _, a]) = center(&render(&model(&[ghost, far]), &view()));
	assert!(a == 255 && r > 150 && g < 30, "red behind the ghost, got r {r} g {g}");
}

#[test]
fn one_sided_triangles_show_their_front_only_lit_as_authored() {
	let facing = triangle(0.0, [0.0, 0.0, 1.0]);
	let mut away = facing.clone();
	away.swap(1, 2);
	let with = |verts: Vec<ModelVertex>, one_sided: bool| {
		let mut m = material(RED, 1.0);
		m.one_sided = one_sided;
		center(&render(&model(&[(Topology::Triangles, verts, m)]), &view()))
	};
	assert_eq!(with(facing.clone(), true).0[3], 255, "the front shows");
	assert_eq!(with(away.clone(), true).0[3], 0, "the back is culled");
	assert_eq!(with(away, false).0[3], 255, "two-sided shows the back");
	// A front face whose normal points away from the eye: two-sided lights
	// the side facing the eye, one-sided keeps the normal (ambient only).
	let inward: Vec<ModelVertex> = facing
		.iter()
		.map(|v| ModelVertex { normal: [0.0, 0.0, -1.0], ..*v })
		.collect();
	let (one, two) = (with(inward.clone(), true), with(inward, false));
	assert!(
		u16::from(one.0[0]) + 40 < u16::from(two.0[0]),
		"one-sided {one:?} darker than two-sided {two:?}"
	);
}

#[test]
fn unchanged_views_reuse_the_render_and_new_views_redraw_it() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	let model = model(&[(Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0))]);
	let rect = Rect::new(0.0, 0.0, SIZE as f32, SIZE as f32);
	let first = draw(&mut renderer, &gpu, &scene(&model, &view(), rect), 1.0);
	let again = draw(&mut renderer, &gpu, &scene(&model, &view(), rect), 1.0);
	assert_eq!(first, again);
	assert_eq!(renderer.frame_timings().passes, 0, "nothing changed: no GPU pass at all");
	let mut turned = view();
	let spin = Mat4::from_rotation_z(1.0);
	turned.view *= spin;
	turned.clip *= spin;
	let moved = draw(&mut renderer, &gpu, &scene(&model, &turned, rect), 1.0);
	assert_ne!(moved, first, "a new view shows new pixels");
	assert_eq!(moved, render(&model, &turned), "redrawn in place like a fresh render");
}

#[test]
fn one_model_drawn_twice_in_a_frame_keeps_both_views() {
	let gpu = Gpu::new().expect("GPU");
	let model = model(&[(Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0))]);
	let mut flipped = view();
	let flip = Mat4::from_rotation_z(std::f32::consts::PI);
	flipped.view *= flip;
	flipped.clip *= flip;
	let (left, right) = (Rect::new(0.0, 0.0, 32.0, 32.0), Rect::new(32.0, 0.0, 32.0, 32.0));
	let mut both = Scene::new();
	both.model(left, Radii::ZERO, &model, &view());
	both.model(right, Radii::ZERO, &model, &flipped);
	let mut renderer = Renderer::new(&gpu);
	let together = draw(&mut renderer, &gpu, &both, 1.0);
	for (rect, view) in [(left, view()), (right, flipped)] {
		let alone = draw(&mut Renderer::new(&gpu), &gpu, &scene(&model, &view, rect), 1.0);
		for y in 0..32 {
			for x in rect.x as u32..rect.x as u32 + 32 {
				assert_eq!(together.pixel(x, y), alone.pixel(x, y), "at {x},{y}");
			}
		}
	}
	// Apex up on the left (narrow near the top), down on the right (its
	// base near the top).
	assert_eq!(together.pixel(22, 8).0[3], 0);
	assert_eq!(together.pixel(54, 8).0[3], 255);
}

/// A streamed fence: the model sits in the streaming tail's opacity layer,
/// is replaced by a fresh parse every few frames (the old `Arc` dropped),
/// while text in the layer and content outside it change, the layer's
/// content sometimes stays put (its raster reused) and snapshots at another
/// scale plan the same scene between window frames. The model never goes
/// missing from the window.
#[test]
fn a_model_streaming_inside_an_opacity_layer_never_blanks() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	renderer.set_options(&gpu, &stencil_gfx::RenderOptions { msaa: 4, ..Default::default() });
	let parse = |n: usize| {
		let mut parts =
			vec![(Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0))];
		let points = (0..n)
			.map(|i| vertex([-0.9 + 0.05 * (i % 36) as f32, 0.8, 0.0], [0.0; 3]))
			.collect();
		parts.push((Topology::Points, points, material(BLUE, 1.0)));
		model(&parts)
	};
	let figure = Rect::new(8.0, 24.0, 48.0, 48.0);
	let mut current = parse(1);
	for frame in 0..48_usize {
		if frame % 4 == 3 {
			current = parse(frame);
		}
		// Every other pair of frames the tail's text stays put.
		let text = if frame % 4 < 2 {
			frame as f32
		} else {
			(frame - frame % 4) as f32
		};
		let mut scene = Scene::new();
		let other = stencil_gfx::Paint::Solid(GREEN);
		scene.fill(Rect::new(frame as f32 % 60.0, 0.0, 4.0, 4.0), Radii::ZERO, &other);
		let mut tail = stencil_gfx::Layer::new(Rect::new(0.0, 8.0, 64.0, 72.0));
		tail.opacity = 0.86;
		scene.push_layer(tail);
		let paint = stencil_gfx::Paint::Solid(Rgba::new(0.2, 0.2, 0.2, 1.0));
		scene.fill(Rect::new(4.0, 10.0, 4.0 + text % 50.0, 8.0), Radii::ZERO, &paint);
		scene.model(figure, Radii::all(6.0), &current, &view());
		scene.pop_layer();
		if frame % 3 == 1 {
			let snapshot = renderer.render_to_texture(
				&gpu,
				&scene,
				&mut NoGlyphs,
				128,
				160,
				2.0,
				Rgba::TRANSPARENT,
			);
			renderer.remove_image(snapshot);
		}
		let image =
			renderer.render_to_image(&gpu, &scene, &mut NoGlyphs, SIZE, 80, 1.0, Rgba::TRANSPARENT);
		let Rgba8([r, g, b, a]) = image.pixel(32, 48);
		assert!(
			a > 200 && r > 120 && g < 40 && b < 40,
			"frame {frame}: the model's center shows red, got {:?}",
			image.pixel(32, 48)
		);
	}
}

/// A window and its snapshots plan the same unchanged model at two device
/// sizes in turn: after the first of each, they cost the GPU no more passes
/// than an uploaded image drawn in its place.
#[test]
fn alternating_window_and_snapshot_plans_keep_their_renders() {
	let gpu = Gpu::new().expect("GPU");
	let model = model(&[(Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0))]);
	let figure = Rect::new(8.0, 8.0, 48.0, 48.0);
	let mut image = Renderer::new(&gpu);
	let stand_in = image.upload_image(&gpu, &stencil_gfx::ImageData {
		width:  48,
		height: 48,
		format: stencil_gfx::ImageFormat::Rgba8Premul,
		bytes:  vec![255; 48 * 48 * 4],
	});
	let mut with_image = Scene::new();
	with_image.image(figure, Radii::ZERO, stand_in, 1.0, stencil_gfx::Sampling::Linear);
	let with_model = scene(&model, &view(), figure);
	let passes = |renderer: &mut Renderer, scene: &Scene| {
		let mut out = Vec::new();
		for round in 0..6 {
			let snapshot = renderer.render_to_texture(
				&gpu,
				scene,
				&mut NoGlyphs,
				2 * SIZE,
				2 * SIZE,
				2.0,
				Rgba::TRANSPARENT,
			);
			renderer.remove_image(snapshot);
			let snapshot_passes = renderer.frame_timings().passes;
			draw(renderer, &gpu, scene, 1.0);
			if round > 0 {
				out.push((snapshot_passes, renderer.frame_timings().passes));
			}
		}
		out
	};
	let expected = passes(&mut image, &with_image);
	assert_eq!(passes(&mut Renderer::new(&gpu), &with_model), expected);
}

#[test]
fn renders_clip_to_their_radii_inside_offset_rects() {
	let model = model(&[(
		Topology::Triangles,
		vec![
			vertex([-1.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
			vertex([1.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
			vertex([1.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
			vertex([-1.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
			vertex([1.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
			vertex([-1.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
		],
		material(RED, 1.0),
	)]);
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	let mut scene = Scene::new();
	scene.model(Rect::new(16.0, 16.0, 32.0, 32.0), Radii::all(12.0), &model, &view());
	let image = draw(&mut renderer, &gpu, &scene, 1.0);
	assert_eq!(image.pixel(32, 32).0[3], 255, "the rect is filled");
	assert_eq!(image.pixel(17, 17).0[3], 0, "rounded corner clipped");
	assert_eq!(image.pixel(8, 32).0[3], 0, "nothing outside the rect");
}
