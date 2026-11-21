//! research/canvas editor-wgpu shaders.wgsl: the paper pattern pass
//! (`vs_grid`/`fs_grid`) of the canvas renderer and, in one case, the scene
//! draws after it, with the pipelines, uniform block and 4x MSAA scene pass
//! built as research/canvas/editor-wgpu/crate/src/render/gpu.rs does
//! (straight-alpha blending, multiply for highlighter ink, resolve into the
//! non-sRGB surface), and its grid uniform (fade, dot extent, theme ink)
//! derived from the camera as `render` does, at dpr 2. The scene is a
//! synthetic tessellated board: filled and outlined shapes, ink strokes,
//! highlighter strokes and a selection overlay.

use std::ops::Range;

use stencil_gfx::{
	Gpu,
	gpu::{
		self, Attribute, Bind, Blend, BufferDesc, BufferUses, Cull, Entry, EntryKind, Factor, Format,
		LayoutDesc, Load, PassDesc, PipelineDesc, Stages, Step, Store, TextureDesc, Topology, Uses,
		VertexFormat, VertexLayout,
	},
};

use crate::harness::{Case, Frame, RawFrame, Stamps, read_texture, uniform_buffer};

const SHADER: &str =
	include_str!("../../../../research/canvas/editor-wgpu/crate/src/render/shaders.wgsl");
/// A 1280x800 window at dpr 2.
const SIZE: [u32; 2] = [2560, 1600];
const DPR: f32 = 2.0;
/// `MSAA_SAMPLES`.
const SAMPLES: u32 = 4;
/// `GRID_SIZE`: page units between grid cells.
const GRID_SIZE: f32 = 64.0;
/// `GRID_FADE_FULL_STEP` and `GRID_FADE_HIDDEN_STEP`: on-screen cell px.
const FADE_FULL: f64 = 24.0;
const FADE_HIDDEN: f64 = 8.0;
/// `camera::MAX_ZOOM`.
const MAX_ZOOM: f32 = 16.0;

/// `PatternKind`, as `id` passes it to `fs_grid`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pattern {
	Dots  = 0,
	Lines = 1,
	Grid  = 2,
}

/// Theme: `canvas_bg` (the clear) and `GRID_INK_*`.
#[derive(Clone, Copy)]
struct Theme {
	bg:  [u8; 3],
	ink: [u8; 3],
}

const LIGHT: Theme = Theme { bg: [0xfa, 0xfa, 0xfa], ink: [0xcf, 0xd3, 0xdd] };
const DARK: Theme = Theme { bg: [0x09, 0x0a, 0x0c], ink: [0x30, 0x36, 0x40] };

/// A camera panned off the cell grid, so lines and dots fall between
/// device px.
const PAN: [f32; 2] = [-381.25, 217.6];

/// This module's cases.
pub fn cases() -> Vec<Case> {
	let case = |name: &str, pattern: Pattern, zoom: f32, theme: Theme, scene: bool| {
		Case::raw(name, move |gpu| Paper::new(gpu, pattern, zoom, theme, scene))
	};
	vec![
		// 128 device px cells: dots cover a few px of each.
		case("research_canvas.dots", Pattern::Dots, 1.0, LIGHT, false),
		// Zoomed out to a 38 px lattice, partly faded.
		case("research_canvas.dots_far", Pattern::Dots, 0.3, LIGHT, false),
		// Zoomed in to 512 px cells: nearly every fragment is outside a dot.
		case("research_canvas.dots_near", Pattern::Dots, 4.0, DARK, false),
		case("research_canvas.lines", Pattern::Lines, 1.0, LIGHT, false),
		case("research_canvas.grid", Pattern::Grid, 1.0, DARK, false),
		// A dense, half-faded squared grid.
		case("research_canvas.grid_far", Pattern::Grid, 0.2, LIGHT, false),
		// A board: the dot grid, then shapes and ink, highlighter strokes
		// (multiply) and the selection overlay.
		case("research_canvas.scene", Pattern::Dots, 1.0, LIGHT, true),
	]
}

struct Paper {
	msaa:     gpu::Texture,
	target:   gpu::Texture,
	bindings: gpu::Bindings,
	grid:     gpu::Pipeline,
	scene:    Option<Board>,
	clear:    [f32; 4],
}

/// The scene draws after the grid: one mesh, drawn by range with the
/// scene, highlight (multiply) and overlay pipelines.
struct Board {
	vertices: gpu::Buffer,
	indices:  gpu::Buffer,
	normal:   gpu::Pipeline,
	multiply: gpu::Pipeline,
	overlay:  gpu::Pipeline,
	ranges:   [Range<u32>; 3],
}

/// `wgpu::BlendState::ALPHA_BLENDING`.
const ALPHA: Blend = Blend {
	color: [Factor::SrcAlpha, Factor::OneMinusSrcAlpha],
	alpha: [Factor::One, Factor::OneMinusSrcAlpha],
};

/// `multiply_blend`: highlighter pigment multiplied into the light board;
/// alpha keeps the destination.
const MULTIPLY: Blend =
	Blend { color: [Factor::Dst, Factor::OneMinusSrcAlpha], alpha: [Factor::Zero, Factor::One] };

/// `vertex_layout`: `tess::Vertex` (page-space position, straight RGBA8).
const VERTEX_ATTRS: [Attribute; 2] =
	[Attribute { location: 0, offset: 0, format: VertexFormat::F32x2 }, Attribute {
		location: 1,
		offset:   8,
		format:   VertexFormat::Unorm8x4,
	}];

impl Paper {
	fn new(gpu: &Gpu, pattern: Pattern, zoom: f32, theme: Theme, scene: bool) -> Box<dyn RawFrame> {
		let device = &gpu.device;
		let format = Format::Bgra8;
		let target = device.texture(&TextureDesc::new(
			"research canvas",
			format,
			SIZE,
			Uses::TARGET | Uses::COPY_SRC,
		));
		let msaa = device.texture(&TextureDesc {
			samples: SAMPLES,
			..TextureDesc::new("research canvas msaa", format, SIZE, Uses::TARGET | Uses::TRANSIENT)
		});
		let block = uniforms(pattern, zoom, theme);
		let size = std::mem::size_of_val(&block) as u64;
		let buffer = uniform_buffer(gpu, "research canvas uniforms", bytemuck::cast_slice(&block));
		let layout = device.layout(&LayoutDesc {
			label:  "research canvas",
			groups: &[&[Entry {
				binding: 0,
				stages:  Stages::Both,
				kind:    EntryKind::Uniform { size, dynamic: false },
			}]],
		});
		let bindings = device.bindings(&layout, 0, &[Bind::buffer(&buffer, 0, size)]);
		let shader = device.shader("research canvas", &stencil_gfx::patch_wgsl(SHADER));
		// `make_pipeline`.
		let pipeline = |vertex, fragment, with_verts: bool, blend| {
			let buffers =
				[VertexLayout { stride: 12, step: Step::Vertex, attributes: &VERTEX_ATTRS }];
			device.pipeline(&PipelineDesc {
				label: "research canvas",
				layout: &layout,
				shader: &shader,
				vertex,
				fragment,
				constants: &[],
				buffers: if with_verts { &buffers } else { &[] },
				topology: Topology::Triangles,
				cull: Cull::None,
				format,
				blend: Some(blend),
				depth: None,
				samples: SAMPLES,
				alpha_to_coverage: false,
			})
		};
		let grid = pipeline("vs_grid", "fs_grid", false, ALPHA);
		let scene = scene.then(|| {
			let (mesh, ranges) = board();
			let buffer = |label, bytes: &[u8], uses| {
				let desc = BufferDesc { label, size: bytes.len() as u64, uses };
				device.buffer(&desc, Some(bytes))
			};
			Board {
				vertices: buffer(
					"research canvas vertices",
					bytemuck::cast_slice(&mesh.vertices),
					BufferUses::VERTEX,
				),
				indices: buffer(
					"research canvas indices",
					bytemuck::cast_slice(&mesh.indices),
					BufferUses::INDEX,
				),
				normal: pipeline("vs_scene", "fs_color", true, ALPHA),
				multiply: pipeline("vs_scene", "fs_color_premul", true, MULTIPLY),
				overlay: pipeline("vs_overlay", "fs_color", true, ALPHA),
				ranges,
			}
		});
		// A non-sRGB surface clears to the theme's encoded background.
		let [r, g, b] = theme.bg.map(|c| f32::from(c) / 255.0);
		Box::new(Self { msaa, target, bindings, grid, scene, clear: [r, g, b, 1.0] })
	}
}

impl RawFrame for Paper {
	fn encode(&mut self, _: &Gpu, commands: &mut gpu::Commands, stamps: &Stamps) {
		let mut pass = commands.pass(&PassDesc {
			resolve: Some(&self.target),
			store: Store::Discard,
			stamp: stamps.only(),
			..PassDesc::new("research canvas", &self.msaa, Load::Clear(self.clear))
		});
		pass.bind(0, &self.bindings, &[]);
		pass.pipeline(&self.grid);
		pass.draw(0..3, 0..1);
		if let Some(board) = &self.scene {
			let [normal, highlight, overlay] = &board.ranges;
			for (pipeline, range) in
				[(&board.normal, normal), (&board.multiply, highlight), (&board.overlay, overlay)]
			{
				pass.pipeline(pipeline);
				pass.vertices(0, &board.vertices, 0);
				pass.indices(&board.indices, 0);
				pass.draw_indexed(range.clone(), 0, 0..1);
			}
		}
	}

	fn readback(&mut self, gpu: &Gpu) -> Frame {
		read_texture(gpu, &self.target)
	}
}

/// `render`'s viewport `Uniforms` (cam, viewport, grid_color, pattern) for
/// the grid pass.
fn uniforms(pattern: Pattern, zoom: f32, theme: Theme) -> [f32; 16] {
	let step = f64::from(GRID_SIZE) * f64::from(zoom);
	let fade = ((step - FADE_HIDDEN) / (FADE_FULL - FADE_HIDDEN)).clamp(0.0, 1.0) as f32;
	assert!(fade > 0.001, "the renderer skips the grid pass at zoom {zoom}");
	// Each dot's bound, AA fringe included, in cells.
	let dot_extent = if pattern == Pattern::Dots && zoom <= MAX_ZOOM {
		let outer = f64::from(DPR.max(1.0)) + 1.0;
		let cell_dev = f64::from(GRID_SIZE) * f64::from(zoom) * f64::from(DPR);
		(2.0 * outer / cell_dev).min(0.5) as f32
	} else {
		0.5
	};
	let [r, g, b] = theme.ink.map(|c| f32::from(c) / 255.0);
	[
		PAN[0],
		PAN[1],
		zoom,
		DPR,
		SIZE[0] as f32,
		SIZE[1] as f32,
		GRID_SIZE,
		fade,
		r,
		g,
		b,
		1.0,
		pattern as u8 as f32,
		dot_extent,
		0.0,
		0.0,
	]
}

// ------------------------------------------------------------------- board

/// A deterministic 32-bit generator.
struct Rng(u64);

impl Rng {
	fn next_u32(&mut self) -> u32 {
		self.0 = self
			.0
			.wrapping_mul(6_364_136_223_846_793_005)
			.wrapping_add(1_442_695_040_888_963_407);
		(self.0 >> 33) as u32
	}

	/// Uniform in `lo..hi`.
	fn range(&mut self, lo: f32, hi: f32) -> f32 {
		lo + (hi - lo) * (self.next_u32() % 65_536) as f32 / 65_536.0
	}
}

/// `tess::MeshData`: `tess::Vertex`es (position bits, RGBA8) and `u32`
/// indices.
#[derive(Default)]
struct Mesh {
	vertices: Vec<[u32; 3]>,
	indices:  Vec<u32>,
}

impl Mesh {
	fn vertex(&mut self, p: [f32; 2], color: [u8; 4]) {
		self
			.vertices
			.push([p[0].to_bits(), p[1].to_bits(), u32::from_le_bytes(color)]);
	}

	/// A convex fill: a fan around the centroid.
	fn fill(&mut self, points: &[[f32; 2]], color: [u8; 4]) {
		let base = self.vertices.len() as u32;
		let n = points.len() as f32;
		let center = points
			.iter()
			.fold([0.0, 0.0], |c, p| [c[0] + p[0] / n, c[1] + p[1] / n]);
		self.vertex(center, color);
		for &p in points {
			self.vertex(p, color);
		}
		let count = points.len() as u32;
		for i in 0..count {
			self
				.indices
				.extend([base, base + 1 + i, base + 1 + (i + 1) % count]);
		}
	}

	/// A stroke of `width` along `points`: a quad strip offset along the
	/// averaged normals.
	fn stroke(&mut self, points: &[[f32; 2]], width: f32, color: [u8; 4], closed: bool) {
		let base = self.vertices.len() as u32;
		let n = points.len();
		for i in 0..n {
			let prev = if i > 0 {
				points[i - 1]
			} else if closed {
				points[n - 1]
			} else {
				points[i]
			};
			let next = if i + 1 < n {
				points[i + 1]
			} else if closed {
				points[0]
			} else {
				points[i]
			};
			let (dx, dy) = (next[0] - prev[0], next[1] - prev[1]);
			let len = dx.hypot(dy).max(1e-3);
			let (nx, ny) = (-dy / len * width * 0.5, dx / len * width * 0.5);
			let p = points[i];
			self.vertex([p[0] + nx, p[1] + ny], color);
			self.vertex([p[0] - nx, p[1] - ny], color);
		}
		let segments = (if closed { n } else { n - 1 }) as u32;
		for i in 0..segments {
			let j = (i + 1) % n as u32;
			let (a, c) = (base + 2 * i, base + 2 * j);
			self.indices.extend([a, a + 1, c, a + 1, c + 1, c]);
		}
	}
}

/// A rounded rect's outline, `segments` per corner.
fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32, segments: u32) -> Vec<[f32; 2]> {
	let corners = [[x + w - r, y + r], [x + w - r, y + h - r], [x + r, y + h - r], [x + r, y + r]];
	let mut out = Vec::new();
	for (k, c) in corners.iter().enumerate() {
		for s in 0..=segments {
			let a = (k as f32 - 1.0 + s as f32 / segments as f32) * std::f32::consts::FRAC_PI_2;
			out.push([c[0] + r * a.cos(), c[1] + r * a.sin()]);
		}
	}
	out
}

/// An ellipse's outline.
fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32, segments: u32) -> Vec<[f32; 2]> {
	(0..segments)
		.map(|i| {
			let a = i as f32 / segments as f32 * std::f32::consts::TAU;
			[cx + rx * a.cos(), cy + ry * a.sin()]
		})
		.collect()
}

/// The board in the visible page area at zoom 1: shapes with outlines,
/// freehand ink and arrows (normal), highlighter strokes (multiply), then
/// a selection box with handles in CSS px (overlay). Returns the mesh and
/// the three index ranges.
fn board() -> (Mesh, [Range<u32>; 3]) {
	const FILLS: [[u8; 4]; 5] = [
		[0xff, 0xd8, 0xa8, 0xff],
		[0xc3, 0xe6, 0xcb, 0xff],
		[0xbf, 0xdb, 0xfe, 0xff],
		[0xfb, 0xcf, 0xe8, 0xff],
		[0xe9, 0xd5, 0xff, 0xff],
	];
	const INK: [u8; 4] = [0x1e, 0x1e, 0x1e, 0xff];
	let mut rng = Rng(0xca17a5);
	let mut mesh = Mesh::default();
	let (x0, y0) = (PAN[0], PAN[1]);
	for i in 0..24 {
		let (x, y) = (x0 + rng.range(20.0, 1100.0), y0 + rng.range(20.0, 640.0));
		let (w, h) = (rng.range(80.0, 260.0), rng.range(60.0, 180.0));
		let outline = if i % 3 == 0 {
			ellipse(x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5, 48)
		} else {
			rounded(x, y, w, h, rng.range(4.0, 24.0), 6)
		};
		mesh.fill(&outline, FILLS[i % FILLS.len()]);
		mesh.stroke(&outline, 2.0, INK, true);
	}
	for i in 0..40 {
		let mut p = [x0 + rng.range(0.0, 1280.0), y0 + rng.range(0.0, 800.0)];
		let mut heading = rng.range(0.0, std::f32::consts::TAU);
		let points: Vec<[f32; 2]> = (0..120)
			.map(|_| {
				heading += rng.range(-0.35, 0.35);
				p = [p[0] + 5.0 * heading.cos(), p[1] + 5.0 * heading.sin()];
				p
			})
			.collect();
		let color = if i % 4 == 0 {
			[0xe0, 0x3e, 0x3e, 0xff]
		} else {
			INK
		};
		mesh.stroke(&points, rng.range(2.0, 4.0), color, false);
	}
	for _ in 0..10 {
		let a = [x0 + rng.range(40.0, 1240.0), y0 + rng.range(40.0, 760.0)];
		let b = [a[0] + rng.range(-300.0, 300.0), a[1] + rng.range(-200.0, 200.0)];
		mesh.stroke(&[a, b], 2.0, INK, false);
		let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
		let len = dx.hypot(dy).max(1.0);
		let (ux, uy) = (dx / len * 14.0, dy / len * 14.0);
		let head = [b, [b[0] - ux - uy * 0.5, b[1] - uy + ux * 0.5], [
			b[0] - ux + uy * 0.5,
			b[1] - uy - ux * 0.5,
		]];
		mesh.fill(&head, INK);
	}
	let normal = 0..mesh.indices.len() as u32;
	for _ in 0..8 {
		let (x, y) = (x0 + rng.range(40.0, 900.0), y0 + rng.range(40.0, 760.0));
		let points: Vec<[f32; 2]> = (0..60)
			.map(|i| [x + i as f32 * 5.0, y + (i as f32 * 0.2).sin() * 3.0])
			.collect();
		mesh.stroke(&points, 20.0, [0xff, 0xe0, 0x66, 0x80], false);
	}
	let highlight = normal.end..mesh.indices.len() as u32;
	// Selection overlay in CSS px.
	const SELECT: [u8; 4] = [0x3b, 0x82, 0xf6, 0xff];
	let (sx, sy, sw, sh) = (320.0, 180.0, 420.0, 260.0);
	mesh.stroke(&rounded(sx, sy, sw, sh, 0.5, 1), 1.0, SELECT, true);
	for (hx, hy) in [
		(0.0, 0.0),
		(0.5, 0.0),
		(1.0, 0.0),
		(1.0, 0.5),
		(1.0, 1.0),
		(0.5, 1.0),
		(0.0, 1.0),
		(0.0, 0.5),
	] {
		let handle = rounded(sx + sw * hx - 4.0, sy + sh * hy - 4.0, 8.0, 8.0, 1.0, 2);
		mesh.fill(&handle, [0xff, 0xff, 0xff, 0xff]);
		mesh.stroke(&handle, 1.0, SELECT, true);
	}
	let overlay = highlight.end..mesh.indices.len() as u32;
	(mesh, [normal, highlight, overlay])
}
