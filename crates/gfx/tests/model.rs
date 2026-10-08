//! Headless renders of `Scene::model`, checked pixel by pixel.

use std::sync::Arc;

use glam::{Mat4, Vec3};
use stencil_color::{Rgba, Rgba8};
use stencil_gfx::{
	GlyphImage, GlyphKey, GlyphSource, Gpu, Image, ImageData, ImageFormat, Model, ModelAlpha,
	ModelChannel, ModelMap, ModelMaterial, ModelPart, ModelPbr, ModelSlot, ModelVertex, ModelView,
	ModelWrap, Radii, Rect, Renderer, Scene, Topology,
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

fn vertex(position: [f32; 3], normal: [f32; 3]) -> ModelVertex {
	ModelVertex { position, normal, color: Rgba8::new(255, 255, 255, 255), ..Default::default() }
}

fn material(diffuse: Rgba, opacity: f32) -> ModelMaterial {
	ModelMaterial { diffuse: Some(diffuse), shininess: 32.0, opacity, ..ModelMaterial::default() }
}

/// `m` with `map` in `slot`.
const fn mapped(mut m: ModelMaterial, slot: ModelSlot, map: ModelMap) -> ModelMaterial {
	*m.map_mut(slot) = Some(map);
	m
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
	Arc::new(Model::new(
		vertices,
		indices,
		out,
		materials,
		textures.into_iter().map(Arc::new).collect(),
	))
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
	// Column 4 is at u ≈ −0.79.
	let at = |wrap: ModelWrap| {
		let mut m = material(Rgba::WHITE, 1.0);
		m.unlit = true;
		let addressed = ModelMap { wrap: [wrap, ModelWrap::Repeat], ..ModelMap::new(0) };
		let m = mapped(m, ModelSlot::Diffuse, addressed);
		let verts = quad(0.0, |x, _| [1.5 * x + 0.5, 0.5]);
		let image = render(&textured(&[(Topology::Triangles, verts, m)], vec![map.clone()]), &view());
		(image.pixel(16, SIZE / 2), image.pixel(48, SIZE / 2), image.pixel(4, SIZE / 2))
	};
	let red = |p: Rgba8| p.0[0] > 200 && p.0[2] < 60;
	let blue = |p: Rgba8| p.0[2] > 200 && p.0[0] < 60;
	let (left, right, far) = at(ModelWrap::Repeat);
	assert!(blue(left) && red(right) && red(far), "tiles: {left:?} {right:?} {far:?}");
	let (left, right, far) = at(ModelWrap::Clamp);
	assert!(red(left) && blue(right) && red(far), "edges stretch: {left:?} {right:?} {far:?}");
	let (left, right, far) = at(ModelWrap::Mirror);
	assert!(
		red(left) && blue(right) && blue(far),
		"every other copy flips: {left:?} {right:?} {far:?}"
	);
	let (left, right, _) = at(ModelWrap::Once);
	let white = Rgba8::new(255, 255, 255, 255);
	assert!(close(left, white, 1) && close(right, white, 1), "no map: {left:?} {right:?}");
}

#[test]
fn texture_and_vertex_alpha_blend_the_part_over_what_is_behind() {
	let far = (Topology::Triangles, triangle(0.0, [0.0, 0.0, 1.0]), material(RED, 1.0));
	// A cutout map: a transparent texel everywhere this quad samples.
	let cutout = mapped(material(GREEN, 1.0), ModelSlot::Diffuse, ModelMap::new(0));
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

/// The key light's direction (eye space; the test view only translates).
const KEY: [f32; 3] = [-0.4558, 0.6838, 0.5698];

/// Halfway between the key light and the eye at the center: a normal there
/// shows the key's highlight.
fn highlight_normal() -> [f32; 3] {
	(Vec3::from(KEY) + Vec3::Z).normalize().to_array()
}

fn pbr(base: Rgba, pbr: ModelPbr) -> ModelMaterial {
	ModelMaterial { pbr: Some(pbr), ..material(base, 1.0) }
}

fn unlit(diffuse: Rgba) -> ModelMaterial {
	ModelMaterial { unlit: true, ..material(diffuse, 1.0) }
}

/// A map of texture 0 clamped at its edges.
const fn clamped() -> ModelMap {
	ModelMap { wrap: [ModelWrap::Clamp; 2], ..ModelMap::new(0) }
}

/// A quad over the render at depth `z` whose first texture coordinates run
/// with the image: u right, v down (identity map transforms).
fn image_quad(z: f32) -> Vec<ModelVertex> {
	quad(z, |x, y| [f32::midpoint(x, 1.0), (1.0 - y) / 2.0])
}

/// Sum of a pixel's color channels.
fn brightness(p: Rgba8) -> u32 {
	p.0[..3].iter().map(|&c| u32::from(c)).sum()
}

const fn tri(
	verts: Vec<ModelVertex>,
	m: ModelMaterial,
) -> (Topology, Vec<ModelVertex>, ModelMaterial) {
	(Topology::Triangles, verts, m)
}

#[test]
fn normal_maps_turn_the_shading_normal_in_the_surface_frame() {
	let shade = |texel: [u8; 4], tangent: [f32; 4]| {
		let m = mapped(material(Rgba::WHITE, 1.0), ModelSlot::Normal, ModelMap::new(0));
		let verts = image_quad(0.0)
			.into_iter()
			.map(|v| ModelVertex { tangent, ..v })
			.collect();
		center(&render(&textured(&[tri(verts, m)], vec![row(&[texel])]), &view()))
	};
	let derived = [0.0; 4];
	let flat = shade([128, 128, 255, 255], derived);
	let plain =
		center(&render(&model(&[tri(image_quad(0.0), material(Rgba::WHITE, 1.0))]), &view()));
	assert!(close(flat, plain, 2), "a flat normal map changes nothing: {flat:?} vs {plain:?}");
	// Up and left in the image: toward the key light. Down and right: away.
	let toward = shade([64, 192, 200, 255], derived);
	let away = shade([192, 64, 200, 255], derived);
	assert!(brightness(toward) > brightness(flat) + 20, "{toward:?} vs flat {flat:?}");
	assert!(brightness(away) + 60 < brightness(toward), "{away:?} vs {toward:?}");
	// The same frame from vertex tangents: +u along +x; v runs down the
	// image, so the bitangent (w · n × t = w · +y) points down: w = −1.
	let given = shade([64, 192, 200, 255], [1.0, 0.0, 0.0, -1.0]);
	assert!(close(given, toward, 3), "given {given:?} vs derived {toward:?}");
}

#[test]
fn a_negative_normal_scale_axis_flips_that_axis_of_the_map() {
	let shade = |texel: [u8; 4], normal_scale: [f32; 2]| {
		let mut m = mapped(material(Rgba::WHITE, 1.0), ModelSlot::Normal, ModelMap::new(0));
		m.normal_scale = normal_scale;
		center(&render(&textured(&[tri(image_quad(0.0), m)], vec![row(&[texel])]), &view()))
	};
	// Tilted left and up: toward the key light. The same tilt with y down
	// (a DirectX-style map) read through a y scale of −1 lights alike.
	let toward = shade([64, 192, 200, 255], [1.0, 1.0]);
	let flipped_map = shade([64, 64, 200, 255], [1.0, 1.0]);
	let flipped_back = shade([64, 64, 200, 255], [1.0, -1.0]);
	assert!(brightness(flipped_map) + 20 < brightness(toward), "{flipped_map:?} vs {toward:?}");
	assert!(close(flipped_back, toward, 2), "{flipped_back:?} vs {toward:?}");
	// Flipping y of the original map lights it like the y-flipped map.
	let flipped_scale = shade([64, 192, 200, 255], [1.0, -1.0]);
	assert!(close(flipped_scale, flipped_map, 2), "{flipped_scale:?} vs {flipped_map:?}");
}

#[test]
fn mirrored_texture_coordinates_mirror_the_normal_map() {
	// Left half u 0 → 1 along x, right half 1 → 0: a mirror seam at x = 0.
	let half = |x0: f32, mirrored: bool, tangent: [f32; 4]| -> Vec<ModelVertex> {
		[[0.0, -1.0], [1.0, -1.0], [1.0, 1.0], [0.0, -1.0], [1.0, 1.0], [0.0, 1.0]]
			.into_iter()
			.map(|[t, y]| {
				let u = if mirrored { 1.0 - t } else { t };
				let position = [x0 + t, y, 0.0];
				ModelVertex { uv: [u, (1.0 - y) / 2.0], tangent, ..vertex(position, [0.0, 0.0, 1.0]) }
			})
			.collect()
	};
	// A normal map tilting toward the image's right.
	let shade = |left: [f32; 4], right: [f32; 4]| {
		let m = mapped(material(Rgba::WHITE, 1.0), ModelSlot::Normal, ModelMap::new(0));
		let parts = [tri(half(-1.0, false, left), m.clone()), tri(half(0.0, true, right), m)];
		let image = render(&textured(&parts, vec![row(&[[192, 128, 200, 255]])]), &view());
		(image.pixel(16, SIZE / 2), image.pixel(48, SIZE / 2))
	};
	let (left, right) = shade([0.0; 4], [0.0; 4]);
	// Left tilts toward +x (the fill), right toward −x (the key).
	assert!(brightness(right) > brightness(left) + 40, "mirrored: {left:?} {right:?}");
	// Generated-style tangents: +u is +x on the left (w −1, v runs down)
	// and −x on the right, where the frame's handedness flips (w +1).
	let (given_left, given_right) = shade([1.0, 0.0, 0.0, -1.0], [-1.0, 0.0, 0.0, 1.0]);
	assert!(
		close(given_left, left, 3) && close(given_right, right, 3),
		"{given_left:?} {given_right:?}"
	);
}

#[test]
fn bump_maps_tilt_the_normal_down_their_slope() {
	let shade = |texels: &[[u8; 4]]| {
		let map = ModelMap { channel: Some(ModelChannel::R), ..clamped() };
		let mut m = mapped(material(Rgba::WHITE, 1.0), ModelSlot::Bump, map);
		// The ramp rises the full range over half the quad (1 world unit
		// here, 2 per texture coordinate unit): a slope of 2.
		m.bump_scale = 1.0;
		center(&render(&textured(&[tri(image_quad(0.0), m)], vec![row(texels)]), &view()))
	};
	let plain =
		center(&render(&model(&[tri(image_quad(0.0), material(Rgba::WHITE, 1.0))]), &view()));
	let level = shade(&[[128, 128, 128, 255], [128, 128, 128, 255]]);
	assert!(close(level, plain, 2), "no slope, no change: {level:?} vs {plain:?}");
	// Rising toward +x tilts the normal toward −x (the key light).
	let rising = shade(&[[0, 0, 0, 255], [255, 255, 255, 255]]);
	let falling = shade(&[[255, 255, 255, 255], [0, 0, 0, 255]]);
	assert!(brightness(rising) > brightness(falling) + 60, "{rising:?} vs {falling:?}");
	assert!(brightness(level).abs_diff(brightness(rising)) > 20, "{rising:?} vs {level:?}");
	assert!(brightness(level).abs_diff(brightness(falling)) > 20, "{falling:?} vs {level:?}");
}

#[test]
fn occlusion_maps_darken_ambient_light_only() {
	let black = row(&[[0, 0, 0, 255]]);
	let with = |normal: [f32; 3], strength: Option<f32>| {
		let mut m = material(Rgba::WHITE, 1.0);
		if let Some(strength) = strength {
			m = mapped(m, ModelSlot::Occlusion, ModelMap::new(0));
			m.occlusion_strength = strength;
		}
		center(&render(&textured(&[tri(triangle(0.0, normal), m)], vec![black.clone()]), &view()))
	};
	let shade = Vec3::from(AWAY).normalize().to_array();
	let open = with(shade, None);
	let occluded = with(shade, Some(1.0));
	let half = with(shade, Some(0.5));
	assert!(open.0[0] > 60, "ambient light reaches the shade: {open:?}");
	assert!(occluded.0[0] < 10, "fully occluded, the shade goes black: {occluded:?}");
	assert!(occluded.0[0] < half.0[0] && half.0[0] < open.0[0], "{occluded:?} {half:?} {open:?}");
	assert!(close(with(shade, Some(0.0)), open, 1), "strength 0 applies none of it");
	let lit = with([0.0, 0.0, 1.0], Some(1.0));
	assert!(lit.0[0] > 190, "direct light is not occluded: {lit:?}");
}

#[test]
fn metals_tint_their_highlights_and_dielectrics_keep_them_white() {
	let with = |metallic: f32| {
		let m = pbr(RED, ModelPbr { metallic, roughness: 0.3, ..ModelPbr::default() });
		center(&render(&model(&[tri(triangle(0.0, highlight_normal()), m)]), &view()))
	};
	let metal = with(1.0);
	let dielectric = with(0.0);
	assert!(metal.0[0] > 200 && metal.0[1] < 100 && metal.0[2] < 100, "red metal: {metal:?}");
	assert!(dielectric.0[1] > 200 && dielectric.0[2] > 200, "white on red plastic: {dielectric:?}");
	// A metal facing away from the lights still reflects the studio.
	let reflecting =
		pbr(Rgba::WHITE, ModelPbr { metallic: 1.0, roughness: 0.2, ..ModelPbr::default() });
	let shade = Vec3::from(AWAY).normalize().to_array();
	let mirror = center(&render(&model(&[tri(triangle(0.0, shade), reflecting)]), &view()));
	assert!(mirror.0[0] > 40, "metals are never black: {mirror:?}");
}

#[test]
fn rougher_surfaces_spread_dimmer_highlights() {
	let h = Vec3::from(highlight_normal());
	// Normals sweep about the highlight's across the quad.
	let verts: Vec<ModelVertex> = quad(0.0, |_, _| [0.0; 2])
		.into_iter()
		.map(|v| {
			let [x, y, _] = v.position;
			ModelVertex { normal: (h + Vec3::new(x, y, 0.0)).normalize().to_array(), ..v }
		})
		.collect();
	let spread = |roughness: f32| {
		let black = Rgba::new(0.0, 0.0, 0.0, 1.0);
		let m = pbr(black, ModelPbr { metallic: 0.0, roughness, ..ModelPbr::default() });
		let image = render(&model(&[tri(verts.clone(), m)]), &view());
		let line: Vec<u32> = (0..SIZE)
			.map(|x| brightness(image.pixel(x, SIZE / 2)))
			.collect();
		// The highlight's width: the run around the peak brighter than half
		// way up from the darkest pixel (grazing reflections brighten the
		// line's ends, outside the run).
		let (peak, hi) = line
			.iter()
			.copied()
			.enumerate()
			.max_by_key(|&(_, b)| b)
			.unwrap_or_default();
		let half = u32::midpoint(line.iter().copied().min().unwrap_or(0), hi);
		let left = line[..peak].iter().rev().take_while(|&&b| b > half).count();
		let right = line[peak..].iter().take_while(|&&b| b > half).count();
		(left + right, hi)
	};
	let (sharp, sharp_peak) = spread(0.15);
	let (broad, broad_peak) = spread(0.6);
	assert!(broad > sharp + 4, "rough {broad} px wide vs smooth {sharp} px");
	assert!(sharp_peak > broad_peak, "smooth peak {sharp_peak} vs rough {broad_peak}");
}

#[test]
fn clear_coats_add_a_sharp_highlight_over_a_rough_base() {
	let with = |clearcoat: f32| {
		let m = pbr(Rgba::new(0.2, 0.2, 0.2, 1.0), ModelPbr {
			metallic: 0.0,
			roughness: 1.0,
			clearcoat,
			clearcoat_roughness: 0.1,
			..ModelPbr::default()
		});
		center(&render(&model(&[tri(triangle(0.0, highlight_normal()), m)]), &view()))
	};
	let (bare, coated) = (with(0.0), with(1.0));
	assert!(brightness(coated) > brightness(bare) + 150, "{bare:?} → {coated:?}");
}

#[test]
fn emissive_maps_color_the_glow_per_texel() {
	let mut m = material(Rgba::new(0.0, 0.0, 0.0, 1.0), 1.0);
	m.emissive = Rgba::WHITE;
	let m = mapped(m, ModelSlot::Emissive, clamped());
	let map = row(&[[255, 0, 0, 255], [0, 0, 255, 255]]);
	let image = render(&textured(&[tri(image_quad(0.0), m)], vec![map]), &view());
	let (left, right) = (image.pixel(12, SIZE / 2), image.pixel(52, SIZE / 2));
	assert!(left.0[0] > 230 && left.0[2] < 30, "red glow: {left:?}");
	assert!(right.0[2] > 230 && right.0[0] < 30, "blue glow: {right:?}");
}

#[test]
fn masked_parts_cut_at_the_cutoff_and_hide_what_is_behind() {
	// Left texel alpha 0.3, right 0.7 (premultiplied green).
	let map = row(&[[0, 77, 0, 77], [0, 179, 0, 179]]);
	let mut cut = mapped(unlit(Rgba::WHITE), ModelSlot::Diffuse, clamped());
	cut.alpha = ModelAlpha::Mask(0.5);
	// Listed first: the far part drawn after it loses the depth test where
	// the mask shows.
	let model = textured(&[tri(image_quad(0.5), cut), tri(image_quad(0.0), unlit(RED))], vec![map]);
	assert!(!model.translucent(0), "masked parts draw with the opaque ones");
	let image = render(&model, &view());
	let (left, right) = (image.pixel(8, SIZE / 2), image.pixel(56, SIZE / 2));
	assert!(close(left, Rgba8::new(255, 0, 0, 255), 2), "below the cutoff: discarded, {left:?}");
	assert!(close(right, Rgba8::new(0, 255, 0, 255), 2), "above: opaque, unblended, {right:?}");
}

#[test]
fn opaque_parts_ignore_every_alpha() {
	let mut clear = triangle(0.5, [0.0, 0.0, 1.0]);
	for v in &mut clear {
		v.color = Rgba8::new(0, 255, 0, 0);
	}
	let mut m = unlit(Rgba::new(0.0, 1.0, 0.0, 0.0));
	m.opacity = 0.2;
	m.alpha = ModelAlpha::Opaque;
	let model = model(&[tri(triangle(0.0, [0.0, 0.0, 1.0]), unlit(RED)), tri(clear, m)]);
	assert!(!model.translucent(1));
	let c = center(&render(&model, &view()));
	assert!(close(c, Rgba8::new(0, 255, 0, 255), 2), "opaque green over red, got {c:?}");
}

#[test]
fn opacity_maps_multiply_alpha_by_their_channel() {
	// Red: opaque on the left, clear on the right; green clear throughout.
	let map = row(&[[255, 0, 0, 255], [0, 0, 0, 255]]);
	let at = |channel: Option<ModelChannel>| {
		let m = mapped(unlit(GREEN), ModelSlot::Opacity, ModelMap { channel, ..clamped() });
		let parts = [tri(image_quad(0.5), m), tri(image_quad(0.0), unlit(RED))];
		let model = textured(&parts, vec![map.clone()]);
		assert!(model.translucent(0));
		let image = render(&model, &view());
		(image.pixel(8, SIZE / 2), image.pixel(56, SIZE / 2))
	};
	let green = Rgba8::new(0, 255, 0, 255);
	let red = Rgba8::new(255, 0, 0, 255);
	for channel in [Some(ModelChannel::R), None] {
		let (left, right) = at(channel);
		assert!(close(left, green, 2) && close(right, red, 2), "{channel:?}: {left:?} {right:?}");
	}
	let (left, right) = at(Some(ModelChannel::G));
	assert!(close(left, red, 2) && close(right, red, 2), "green reads clear: {left:?} {right:?}");
}

#[test]
fn maps_read_the_coordinate_set_they_name() {
	let map = row(&[[255, 0, 0, 255], [0, 0, 255, 255]]);
	let verts: Vec<ModelVertex> = quad(0.0, |_, _| [0.1, 0.5])
		.into_iter()
		.map(|v| ModelVertex { uv1: [0.9, 0.5], ..v })
		.collect();
	let at = |uv_set: u8| {
		let m = mapped(unlit(Rgba::WHITE), ModelSlot::Diffuse, ModelMap { uv_set, ..clamped() });
		center(&render(&textured(&[tri(verts.clone(), m)], vec![map.clone()]), &view()))
	};
	assert!(close(at(0), Rgba8::new(255, 0, 0, 255), 2), "first set: red, {:?}", at(0));
	assert!(close(at(1), Rgba8::new(0, 0, 255, 255), 2), "second set: blue, {:?}", at(1));
}

#[test]
fn each_map_applies_its_own_transform() {
	let colors = row(&[[255, 0, 0, 255], [0, 0, 255, 255]]);
	// Opaque on the left, clear on the right.
	let cover = row(&[[255; 4], [0; 4]]);
	let flipped = ModelMap { transform: [[-1.0, 0.0, 1.0], [0.0, 1.0, 0.0]], ..clamped() };
	let m = mapped(unlit(Rgba::WHITE), ModelSlot::Diffuse, flipped);
	let opacity = ModelMap { texture: 1, channel: Some(ModelChannel::A), ..clamped() };
	let m = mapped(m, ModelSlot::Opacity, opacity);
	let image = render(&textured(&[tri(image_quad(0.0), m)], vec![colors, cover]), &view());
	let (left, right) = (image.pixel(8, SIZE / 2), image.pixel(56, SIZE / 2));
	assert!(
		close(left, Rgba8::new(0, 0, 255, 255), 2),
		"colors flipped: blue on the left, {left:?}"
	);
	assert_eq!(right.0[3], 0, "the opacity map is not flipped: clear on the right");
}

#[test]
fn mirroring_views_keep_one_sided_fronts_and_their_lighting() {
	let mirror = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
	let mut mirrored = view();
	mirrored.view *= mirror;
	mirrored.clip *= mirror;
	let facing = triangle(0.0, [0.0, 0.0, 1.0]);
	let mut away = facing.clone();
	away.swap(1, 2);
	let with = |verts: Vec<ModelVertex>| {
		let m = ModelMaterial { one_sided: true, ..material(RED, 1.0) };
		center(&render(&model(&[tri(verts, m)]), &mirrored))
	};
	let front = with(facing.clone());
	assert_eq!(front.0[3], 255, "the front still shows");
	assert_eq!(with(away).0[3], 0, "the back is still culled");
	let flat: Vec<ModelVertex> = facing
		.iter()
		.map(|v| ModelVertex { normal: [0.0; 3], ..*v })
		.collect();
	let lit = with(flat);
	assert!(close(lit, front, 3), "a flat front is lit from its side: {lit:?} vs {front:?}");
}
