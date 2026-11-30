//! research/slate glyphon shader.wgsl: slate's text draws, with the
//! pipeline, bindings, viewport uniform and packed `GlyphToRender` instances
//! built as research/slate/src/glyphon does (cache.rs, `text_render.rs`,
//! viewport.rs): one instanced strip draw per text layer into slate's Rgba8
//! target, no MSAA or depth, straight-alpha blending, glyphs read from a
//! square R8 mask atlas and a square Rgba8 color atlas (`ColorMode::Web`)
//! filled with synthetic glyphs packed edge to edge.

use std::ops::Range;

use stencil_color::PremulRgba;
use stencil_gfx::{
	Gpu,
	gpu::{
		self, Address, Attribute, Bind, Blend, BufferDesc, BufferUses, Cull, Entry, EntryKind,
		Factor, Filter, Format, LayoutDesc, Load, PassDesc, PipelineDesc, SamplerDesc, Stages, Step,
		TextureDesc, TextureWrite, Topology, Uses, VertexFormat, VertexLayout,
	},
};

use crate::harness::{Case, Frame, RawFrame, Stamps, read_texture, uniform_buffer};

const SHADER: &str = include_str!("../../../../research/slate/src/glyphon/shader.wgsl");
/// A 1280x800 window at scale 2.
const SIZE: [u32; 2] = [2560, 1600];
/// The mask atlas, grown from 256 to fit every face below.
const MASK_ATLAS: u32 = 1024;
/// The color atlas.
const COLOR_ATLAS: u32 = 512;

/// This module's cases.
pub fn cases() -> Vec<Case> {
	vec![
		Case::raw("research_slate.page", |gpu| Slate::boxed(gpu, &page())),
		Case::raw("research_slate.small", |gpu| Slate::boxed(gpu, &small(WEB))),
		Case::raw("research_slate.small_linear", |gpu| Slate::boxed(gpu, &small(LINEAR))),
		Case::raw("research_slate.large", |gpu| Slate::boxed(gpu, &large(LINEAR))),
		Case::raw("research_slate.color", |gpu| Slate::boxed(gpu, &color())),
	]
}

/// `GlyphToRender`: pos (2 x i32), dim (2 x u16), uv (2 x u16), color
/// (ARGB), content type and color conversion (2 x u16), depth (f32).
type Glyph = [u32; 7];

/// `content_type_with_srgb`'s high half: `TextColorConversion::None`
/// (slate's `ColorMode::Web`) and `ConvertToLinear` (`ColorMode::Accurate`).
const WEB: u32 = 0;
const LINEAR: u32 = 1;

/// `ContentType::Color` and `ContentType::Mask`.
const COLOR: u32 = 0;
const MASK: u32 = 1;

/// The vertex buffer layout of `Cache::new`.
const ATTRS: [Attribute; 6] = [
	Attribute { location: 0, offset: 0, format: VertexFormat::I32x2 },
	Attribute { location: 1, offset: 8, format: VertexFormat::U32 },
	Attribute { location: 2, offset: 12, format: VertexFormat::U32 },
	Attribute { location: 3, offset: 16, format: VertexFormat::U32 },
	Attribute { location: 4, offset: 20, format: VertexFormat::U32 },
	Attribute { location: 5, offset: 24, format: VertexFormat::F32 },
];

/// `wgpu::BlendState::ALPHA_BLENDING`.
const ALPHA: Blend = Blend {
	color: [Factor::SrcAlpha, Factor::OneMinusSrcAlpha],
	alpha: [Factor::One, Factor::OneMinusSrcAlpha],
};

/// A case's glyph instances, one range per `TextRenderer::render`, and the
/// atlases they read.
struct Text {
	glyphs: Vec<Glyph>,
	layers: Vec<Range<u32>>,
	atlas:  Atlas,
}

struct Slate {
	target:   gpu::Texture,
	_atlases: [gpu::Texture; 2],
	atlas:    gpu::Bindings,
	params:   gpu::Bindings,
	pipeline: gpu::Pipeline,
	glyphs:   gpu::Buffer,
	layers:   Vec<Range<u32>>,
}

impl Slate {
	fn boxed(gpu: &Gpu, text: &Text) -> Box<dyn RawFrame> {
		let device = &gpu.device;
		let format = Format::Rgba8;
		let target = device.texture(&TextureDesc::new(
			"research slate",
			format,
			SIZE,
			Uses::TARGET | Uses::COPY_SRC,
		));
		let atlas_texture = |label, format, side: u32, texels: &[u8], texel: u32| {
			let texture = device.texture(&TextureDesc::new(
				label,
				format,
				[side, side],
				Uses::SAMPLED | Uses::COPY_DST,
			));
			let stride = side * texel;
			let to = TextureWrite { at: [0, 0], size: [side, side], layer: 0, mip: 0, stride };
			device.write_texture(&texture, &to, texels);
			texture
		};
		let (color, mask) = (&text.atlas.color, &text.atlas.mask);
		let color_atlas =
			atlas_texture("research slate color atlas", Format::Rgba8, COLOR_ATLAS, color, 4);
		let mask_atlas = atlas_texture("research slate mask atlas", Format::R8, MASK_ATLAS, mask, 1);
		let sampler = device.sampler(&SamplerDesc {
			label:      "research slate atlas",
			address:    [Address::Clamp; 2],
			filter:     Filter::Nearest,
			mips:       Filter::Nearest,
			anisotropy: 1,
		});
		let params: [u32; 4] = [SIZE[0], SIZE[1], 0, 0];
		let buffer = uniform_buffer(gpu, "research slate params", bytemuck::cast_slice(&params));
		let texture = EntryKind::Texture { array: false, filterable: true };
		let atlas_entries = [
			Entry { binding: 0, stages: Stages::Both, kind: texture },
			Entry { binding: 1, stages: Stages::Both, kind: texture },
			Entry { binding: 2, stages: Stages::Fragment, kind: EntryKind::Sampler },
		];
		let params_entry = [Entry {
			binding: 0,
			stages:  Stages::Vertex,
			kind:    EntryKind::Uniform { size: 16, dynamic: false },
		}];
		let layout = device.layout(&LayoutDesc {
			label:  "research slate",
			groups: &[&atlas_entries, &params_entry],
		});
		let atlas = device.bindings(&layout, 0, &[
			Bind::Texture(&color_atlas),
			Bind::Texture(&mask_atlas),
			Bind::Sampler(&sampler),
		]);
		let params = device.bindings(&layout, 1, &[Bind::buffer(&buffer, 0, 16)]);
		let shader = device.shader("research slate", &stencil_gfx::patch_wgsl(SHADER));
		let pipeline = device.pipeline(&PipelineDesc {
			label: "research slate",
			layout: &layout,
			shader: &shader,
			vertex: "vs_main",
			fragment: "fs_main",
			constants: &[],
			buffers: &[VertexLayout {
				stride:     28,
				step:       Step::Instance,
				attributes: &ATTRS,
			}],
			topology: Topology::TriangleStrip,
			cull: Cull::None,
			format,
			blend: Some(ALPHA),
			depth: None,
			samples: 1,
			alpha_to_coverage: false,
		});
		let bytes: &[u8] = bytemuck::cast_slice(&text.glyphs);
		let glyphs = device.buffer(
			&BufferDesc {
				label: "research slate glyphs",
				size:  bytes.len() as u64,
				uses:  BufferUses::VERTEX,
			},
			Some(bytes),
		);
		Box::new(Self {
			target,
			_atlases: [color_atlas, mask_atlas],
			atlas,
			params,
			pipeline,
			glyphs,
			layers: text.layers.clone(),
		})
	}
}

impl RawFrame for Slate {
	fn encode(&mut self, _: &Gpu, commands: &mut gpu::Commands, stamps: &Stamps) {
		let mut pass = commands.pass(&PassDesc {
			stamp: stamps.only(),
			..PassDesc::new(
				"research slate",
				&self.target,
				Load::Clear(PremulRgba([0.0, 0.0, 0.0, 1.0])),
			)
		});
		// `TextRenderer::render`, once per layer.
		for layer in &self.layers {
			pass.scissor([0, 0, SIZE[0], SIZE[1]]);
			pass.pipeline(&self.pipeline);
			pass.bind(0, &self.atlas, &[]);
			pass.bind(1, &self.params, &[]);
			pass.vertices(0, &self.glyphs, 0);
			pass.draw(0..4, layer.clone());
		}
	}

	fn readback(&mut self, gpu: &Gpu) -> Frame {
		read_texture(gpu, &self.target)
	}
}

// ------------------------------------------------------------------- atlas

/// A deterministic 32-bit generator.
struct Rng(u64);

impl Rng {
	const fn next_u32(&mut self) -> u32 {
		self.0 = self
			.0
			.wrapping_mul(6_364_136_223_846_793_005)
			.wrapping_add(1_442_695_040_888_963_407);
		(self.0 >> 33) as u32
	}

	const fn below(&mut self, n: u32) -> u32 {
		self.next_u32() % n
	}
}

/// A glyph in an atlas: its top-left texel, size and placement.
#[derive(Clone, Copy, Default)]
struct Cached {
	uv:   [u32; 2],
	size: [u32; 2],
	left: i32,
	top:  i32,
}

/// One font at one size (device px): printable ASCII.
struct Face {
	px:     f32,
	mono:   bool,
	glyphs: [Cached; 94],
}

/// Faces in device px: slate's 11 px microlabels, 13 px UI, 14 px mono, body
/// and title text at scale 2; the same UI text at scale 1 (bitmaps under
/// 18 px, where the shader dilates); display sizes.
const FACES: [(f32, bool); 11] = [
	(22.0, false),
	(26.0, false),
	(28.0, true),
	(32.0, false),
	(56.0, false),
	(11.0, false),
	(12.0, false),
	(13.0, true),
	(14.0, false),
	(64.0, false),
	(96.0, false),
];
const MICRO: usize = 0;
const UI: usize = 1;
const MONO: usize = 2;
const BODY: usize = 3;
const TITLE: usize = 4;
const SMALL: Range<usize> = 5..9;
const LARGE: Range<usize> = 9..11;

/// Color glyph (emoji) sizes in device px, square.
const EMOJI: [u32; 2] = [32, 64];
/// Emoji per size.
const EMOJI_COUNT: usize = 12;

/// Shelf packing edge to edge, as glyphon's allocator leaves glyphs.
struct Shelf {
	side: u32,
	x:    u32,
	y:    u32,
	row:  u32,
}

impl Shelf {
	const fn new(side: u32) -> Self {
		Self { side, x: 0, y: 0, row: 0 }
	}

	fn place(&mut self, w: u32, h: u32) -> [u32; 2] {
		if self.x + w > self.side {
			(self.x, self.y, self.row) = (0, self.y + self.row, 0);
		}
		assert!(self.y + h <= self.side, "the synthetic glyphs overflow the {} atlas", self.side);
		let at = [self.x, self.y];
		self.x += w;
		self.row = self.row.max(h);
		at
	}
}

/// Both atlases' texels and what they hold.
struct Atlas {
	mask:  Vec<u8>,
	color: Vec<u8>,
	faces: Vec<Face>,
	/// `[size][index]`.
	emoji: [[Cached; EMOJI_COUNT]; 2],
}

impl Atlas {
	fn new() -> Self {
		let mut mask = vec![0u8; (MASK_ATLAS * MASK_ATLAS) as usize];
		let mut shelf = Shelf::new(MASK_ATLAS);
		let faces = FACES
			.iter()
			.enumerate()
			.map(|(seed, &(px, mono))| {
				let mut glyphs = [Cached::default(); 94];
				for (slot, ch) in glyphs.iter_mut().zip(33u8..=126) {
					let (w, h, top, data) = raster(px, ch, seed as u32);
					let [x, y] = shelf.place(w, h);
					for row in 0..h {
						let at = ((y + row) * MASK_ATLAS + x) as usize;
						mask[at..at + w as usize]
							.copy_from_slice(&data[(row * w) as usize..((row + 1) * w) as usize]);
					}
					let left = (px * 0.05).round() as i32;
					*slot = Cached { uv: [x, y], size: [w, h], left, top };
				}
				Face { px, mono, glyphs }
			})
			.collect();
		let mut color = vec![0u8; (COLOR_ATLAS * COLOR_ATLAS * 4) as usize];
		let mut shelf = Shelf::new(COLOR_ATLAS);
		let mut emoji = [[Cached::default(); EMOJI_COUNT]; 2];
		for (sizes, &side) in emoji.iter_mut().zip(&EMOJI) {
			for (index, slot) in sizes.iter_mut().enumerate() {
				let [x, y] = shelf.place(side, side);
				let data = face_emoji(side, index);
				for row in 0..side {
					let at = (((y + row) * COLOR_ATLAS + x) * 4) as usize;
					let from = (row * side * 4) as usize;
					color[at..at + (side * 4) as usize]
						.copy_from_slice(&data[from..from + (side * 4) as usize]);
				}
				let side_i = side as i32;
				*slot = Cached { uv: [x, y], size: [side, side], left: 0, top: side_i * 7 / 8 };
			}
		}
		Self { mask, color, faces, emoji }
	}

	/// Lays `text` out from `x` in a line box of height `line_h` whose top is
	/// `y`, glyphs on whole px as glyphon places them; returns the pen.
	#[expect(clippy::too_many_arguments, reason = "a text area's parameters")]
	fn text(
		&self,
		out: &mut Vec<Glyph>,
		face: usize,
		x: f32,
		y: f32,
		line_h: f32,
		text: &str,
		color: u32,
		srgb: u32,
	) -> f32 {
		let face = &self.faces[face];
		let baseline = (y + (line_h - face.px) * 0.5 + face.px * 0.8).round() as i32;
		let mut pen = x;
		for ch in text.bytes() {
			let Some(g) = ch
				.checked_sub(33)
				.and_then(|i| face.glyphs.get(usize::from(i)))
			else {
				pen += face.px * if face.mono { 0.6 } else { 0.27 };
				continue;
			};
			out.push(glyph(
				[pen.round() as i32 + g.left, baseline - g.top],
				g,
				color,
				MASK | srgb << 16,
			));
			pen += if face.mono {
				face.px * 0.6
			} else {
				(g.size[0] as i32 + g.left * 2) as f32
			};
		}
		pen
	}

	/// One color glyph of size `size` (index into [`EMOJI`]) at the pen, in
	/// the line box at `y`; returns the pen.
	fn emoji(
		&self,
		out: &mut Vec<Glyph>,
		size: usize,
		index: usize,
		x: f32,
		y: f32,
		line_h: f32,
	) -> f32 {
		let g = &self.emoji[size][index % EMOJI_COUNT];
		let side = g.size[1] as f32;
		let baseline = (y + (line_h - side) * 0.5 + side * 0.875).round() as i32;
		out.push(glyph([x.round() as i32, baseline - g.top], g, 0xffff_ffff, COLOR));
		x + side * 1.1
	}

	/// The pen after `text` without laying it out.
	fn width(&self, face: usize, text: &str) -> f32 {
		let face = &self.faces[face];
		text
			.bytes()
			.map(|ch| {
				match ch
					.checked_sub(33)
					.and_then(|i| face.glyphs.get(usize::from(i)))
				{
					_ if face.mono => face.px * 0.6,
					Some(g) => (g.size[0] as i32 + g.left * 2) as f32,
					None => face.px * 0.27,
				}
			})
			.sum()
	}
}

/// A packed `GlyphToRender` at depth 0 (`zero_depth`).
const fn glyph(pos: [i32; 2], g: &Cached, color: u32, content_type_with_srgb: u32) -> Glyph {
	[
		pos[0] as u32,
		pos[1] as u32,
		g.size[0] | g.size[1] << 16,
		g.uv[0] | g.uv[1] << 16,
		color,
		content_type_with_srgb,
		0.0f32.to_bits(),
	]
}

/// A synthetic coverage bitmap of `ch` at `px`, tight to its ink: an
/// anti-aliased mix of a bowl, a stem, a bar and a diagonal chosen by a
/// hash. Returns width, height, top (px above the baseline) and rows.
fn raster(px: f32, ch: u8, seed: u32) -> (u32, u32, i32, Vec<u8>) {
	let hash = (u32::from(ch) ^ (seed << 8)).wrapping_mul(0x9e37_79b9);
	let bits = hash >> 12;
	let tall =
		ch.is_ascii_uppercase() || ch.is_ascii_digit() || b"bdfhklt()[]{}|/\\!?#$%&@".contains(&ch);
	let low = b"gjpqy".contains(&ch);
	let small = b".,:;'`\"-_=~^*+".contains(&ch);
	let (top, h) = if small {
		((px * 0.42).round(), (px * 0.22).round().max(2.0))
	} else {
		let top = (px * if tall { 0.72 } else { 0.52 }).round();
		(top, top + if low { (px * 0.2).round() } else { 0.0 })
	};
	let w = (px * (0.34 + (bits % 8) as f32 * 0.025)).round().max(2.0);
	let half = (px * 0.05).max(0.45);
	let (rx, ry) = ((w * 0.5 - half - 0.5).max(1.0), (h * 0.5 - half - 0.5).max(1.0));
	let stem = if bits & 8 == 0 {
		half + 0.5
	} else {
		w - half - 0.5
	};
	let bar = h * (0.3 + ((bits >> 4) % 4) as f32 * 0.12);
	let pick = (bits >> 6) % 7 + 1;
	let mut data = Vec::with_capacity((w * h) as usize);
	for y in 0..h as u32 {
		for x in 0..w as u32 {
			let (px_, py) = (x as f32 + 0.5, y as f32 + 0.5);
			let mut d = f32::INFINITY;
			if pick & 1 != 0 {
				let (qx, qy) = ((px_ - w * 0.5) / rx, (py - h * 0.5) / ry);
				d = d.min((qx.hypot(qy) - 1.0).abs() * rx.min(ry));
			}
			if pick & 2 != 0 {
				d = d.min((px_ - stem).abs());
			}
			if pick & 4 != 0 {
				d = d.min((py - bar).abs());
			}
			if bits & 0x400 != 0 {
				// The diagonal from bottom-left to top-right.
				d = d.min((h * px_ + w * py - w * h).abs() / w.hypot(h));
			}
			data.push(((half + 0.5 - d).clamp(0.0, 1.0) * 255.0).round() as u8);
		}
	}
	(w as u32, h as u32, top as i32, data)
}

/// A synthetic straight-alpha RGBA emoji of `side` px: a shaded disc with
/// two eyes and a mouth, hue by `index`.
fn face_emoji(side: u32, index: usize) -> Vec<u8> {
	let hues =
		[[255, 204, 77], [255, 120, 90], [120, 200, 255], [150, 230, 120], [230, 140, 255], [
			255, 170, 200,
		]];
	let [r, g, b] = hues[index % hues.len()];
	let s = side as f32;
	let radius = s * 0.46;
	let mut out = Vec::with_capacity((side * side * 4) as usize);
	for y in 0..side {
		for x in 0..side {
			let (dx, dy) = (x as f32 + 0.5 - s * 0.5, y as f32 + 0.5 - s * 0.5);
			let disc = (radius + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
			let eye = |ex: f32| (s * 0.07 + 0.5 - (dx - ex).hypot(dy + s * 0.1)).clamp(0.0, 1.0);
			let arc = (dx.hypot(dy - s * 0.02) - s * 0.24).abs();
			let mouth = (s * 0.035 + 0.5 - arc).clamp(0.0, 1.0) * f32::from(u8::from(dy > s * 0.08));
			let dark = eye(-s * 0.15).max(eye(s * 0.15)).max(mouth);
			let shade = 1.0 - 0.35 * ((dx + dy) / (2.0 * radius)).clamp(-1.0, 1.0).max(0.0);
			let channel = |c: u8| (f32::from(c) * shade * (1.0 - dark * 0.8)).round() as u8;
			out.extend([channel(r), channel(g), channel(b), (disc * 255.0).round() as u8]);
		}
	}
	out
}

// ------------------------------------------------------------------ scenes

/// ARGB as `glyphon::Color::rgba`.
fn argb(rgb: u32, a: f32) -> u32 {
	((a * 255.0).round() as u32) << 24 | rgb
}

const TEXT: u32 = 0xf5f5f6;
const TEXT_SECONDARY: u32 = 0xa3a3ac;
const TEXT_TERTIARY: u32 = 0x63636d;
const ACCENT: u32 = 0x5ab4ff;
const CODE: u32 = 0x9fd8c9;

const WORDS: [&str; 24] = [
	"the",
	"notes",
	"slate",
	"glyph",
	"atlas",
	"renders",
	"every",
	"line",
	"with",
	"a",
	"mask",
	"and",
	"soft",
	"dilation",
	"below",
	"eighteen",
	"pixels",
	"while",
	"retina",
	"text",
	"stays",
	"sharp",
	"cyanotype",
	"margins",
];

/// A sentence of `words` words.
fn sentence(rng: &mut Rng, words: u32) -> String {
	let mut out = String::new();
	for i in 0..words {
		if i > 0 {
			out.push(' ');
		}
		out.push_str(WORDS[rng.below(WORDS.len() as u32) as usize]);
	}
	out
}

/// Words wrapped to `width` px, then laid out from `y`; returns the y
/// after the last line.
#[expect(clippy::too_many_arguments, reason = "a text area's parameters")]
fn paragraph(
	atlas: &Atlas,
	out: &mut Vec<Glyph>,
	rng: &mut Rng,
	face: usize,
	x: f32,
	mut y: f32,
	width: f32,
	line_h: f32,
	words: u32,
	color: u32,
	srgb: u32,
) -> f32 {
	let text = sentence(rng, words);
	let mut line = String::new();
	for word in text.split(' ') {
		let next = if line.is_empty() {
			word.to_owned()
		} else {
			format!("{line} {word}")
		};
		if !line.is_empty() && atlas.width(face, &next) > width {
			atlas.text(out, face, x, y, line_h, &line, color, srgb);
			y += line_h;
			word.clone_into(&mut line);
		} else {
			line = next;
		}
	}
	if !line.is_empty() {
		atlas.text(out, face, x, y, line_h, &line, color, srgb);
		y += line_h;
	}
	y
}

/// Slate's window: sidebar rows and microlabels, top bar, a note's title,
/// body paragraphs with inline emoji and a code block (content layer), and
/// an open menu (overlay layer).
fn page() -> Text {
	let atlas = Atlas::new();
	let mut rng = Rng(0x51a7e);
	let mut out = Vec::new();
	let s = 2.0;
	// Sidebar.
	for (i, label) in ["PINNED", "NOTES", "ARCHIVE"].into_iter().enumerate() {
		let y = (60.0 + i as f32 * 250.0) * s;
		atlas.text(&mut out, MICRO, 20.0 * s, y, 24.0 * s, label, argb(TEXT_TERTIARY, 1.0), WEB);
		for row in 0..7 {
			let color = if i == 1 && row == 2 {
				TEXT
			} else {
				TEXT_SECONDARY
			};
			let words = 2 + rng.below(3);
			let title = sentence(&mut rng, words);
			let row_y = y + (26.0 + row as f32 * 30.0) * s;
			atlas.text(&mut out, UI, 20.0 * s, row_y, 30.0 * s, &title, argb(color, 1.0), WEB);
		}
	}
	// Top bar.
	let mut pen = 264.0 * s;
	for crumb in ["Notes", "/", "Research", "/", "Glyph smoothing"] {
		pen = atlas.text(&mut out, UI, pen, 0.0, 46.0 * s, crumb, argb(TEXT_TERTIARY, 1.0), WEB)
			+ 8.0 * s;
	}
	// The note.
	let (x, width) = (408.0 * s, 708.0 * s);
	let mut y = 110.0 * s;
	atlas.text(&mut out, TITLE, x, y, 40.0 * s, "Glyph smoothing notes", argb(TEXT, 1.0), WEB);
	y += 64.0 * s;
	for p in 0..7 {
		if p == 3 {
			// A code block.
			for line in 0..8 {
				let indent = "    ".repeat(line % 3);
				let code = format!("{indent}let {} = {};", WORDS[line], WORDS[line + 8]);
				atlas.text(&mut out, MONO, x + 16.0 * s, y, 20.0 * s, &code, argb(CODE, 1.0), WEB);
				y += 20.0 * s;
			}
			y += 20.0 * s;
			continue;
		}
		if p % 2 == 0 {
			// A list item: emoji, then text.
			let pen = atlas.emoji(&mut out, 0, p, x, y, 26.0 * s);
			let words = sentence(&mut rng, 6);
			atlas.text(&mut out, BODY, pen + 4.0 * s, y, 26.0 * s, &words, argb(TEXT, 1.0), WEB);
			y += 26.0 * s;
		}
		let color = argb(TEXT, 0.92);
		y = paragraph(&atlas, &mut out, &mut rng, BODY, x, y, width, 26.0 * s, 40, color, WEB);
		y += 14.0 * s;
	}
	let content = 0..out.len() as u32;
	// The menu.
	let (mx, my) = (940.0 * s, 52.0 * s);
	for row in 0..8 {
		let y = my + row as f32 * 36.0 * s;
		let color = argb(if row == 1 { ACCENT } else { TEXT_SECONDARY }, 1.0);
		let item = sentence(&mut rng, 2);
		atlas.text(&mut out, UI, mx + 14.0 * s, y, 36.0 * s, &item, color, WEB);
		let key = argb(TEXT_TERTIARY, 1.0);
		atlas.text(&mut out, MICRO, mx + 240.0 * s, y, 36.0 * s, "CMD", key, WEB);
	}
	let overlay = content.end..out.len() as u32;
	Text { glyphs: out, layers: vec![content, overlay], atlas }
}

/// A window of scale-1 UI text (11-14 px): every mask bitmap is under
/// 18 px, so every glyph dilates.
#[expect(clippy::while_float, reason = "lays out by float px steps that always advance")]
fn small(srgb: u32) -> Text {
	let atlas = Atlas::new();
	let mut rng = Rng(0x5a11);
	let mut out = Vec::new();
	let colors = [TEXT, TEXT_SECONDARY, TEXT_TERTIARY, ACCENT];
	let mut y = 8.0;
	let mut p = 0;
	while y < SIZE[1] as f32 - 24.0 {
		let face = SMALL.start + p % SMALL.len();
		let line_h = (FACES[face].0 * 1.5).round();
		let color = argb(colors[p % colors.len()], 1.0);
		let width = SIZE[0] as f32 - 32.0;
		y = paragraph(&atlas, &mut out, &mut rng, face, 16.0, y, width, line_h, 120, color, srgb);
		y += line_h * 0.5;
		p += 1;
	}
	Text { layers: std::iter::once(0..out.len() as u32).collect(), glyphs: out, atlas }
}

/// Display text (64 and 96 px): large mask bitmaps, which never dilate.
#[expect(clippy::while_float, reason = "lays out by float px steps that always advance")]
fn large(srgb: u32) -> Text {
	let atlas = Atlas::new();
	let mut rng = Rng(0x1a26e);
	let mut out = Vec::new();
	let mut y = 0.0;
	let mut p = 0;
	while y < SIZE[1] as f32 - 96.0 {
		let face = LARGE.start + p % LARGE.len();
		let line_h = (FACES[face].0 * 1.2).round();
		let color = argb([TEXT, ACCENT][p % 2], 1.0);
		let width = SIZE[0] as f32 - 64.0;
		y = paragraph(&atlas, &mut out, &mut rng, face, 32.0, y, width, line_h, 10, color, srgb);
		p += 1;
	}
	Text { layers: std::iter::once(0..out.len() as u32).collect(), glyphs: out, atlas }
}

/// Rows of color glyphs (emoji) at both sizes.
#[expect(clippy::while_float, reason = "lays out by float px steps that always advance")]
fn color() -> Text {
	let atlas = Atlas::new();
	let mut out = Vec::new();
	let mut y = 0.0;
	let mut row = 0;
	while y < SIZE[1] as f32 - 72.0 {
		let size = row % 2;
		let line_h = EMOJI[size] as f32 * 1.25;
		let mut x = 16.0;
		let mut index = row;
		while x < SIZE[0] as f32 - EMOJI[size] as f32 * 1.2 {
			x = atlas.emoji(&mut out, size, index, x, y, line_h);
			index += 1;
		}
		y += line_h;
		row += 1;
	}
	Text { layers: std::iter::once(0..out.len() as u32).collect(), glyphs: out, atlas }
}
