//! research/reel shader.wgsl (research/lumen's is byte-identical): the
//! instanced SDF rect and atlas glyph draws of `Painter::render`, with the
//! pipelines, bindings, globals and instance layouts built as
//! research/reel/src/gpu.rs does (one pass, straight-alpha blending into a
//! non-sRGB target, one scissored batch per clip) over display lists shaped
//! like lumen's dark-theme frames at scale 2, and an R8 glyph atlas of
//! synthetic anti-aliased glyphs.

use std::ops::Range;

use stencil_color::{PremulRgba, Rgba};
use stencil_gfx::{
	Gpu,
	gpu::{
		self, Address, Attribute, Bind, Blend, BufferDesc, BufferUses, Cull, Entry, EntryKind,
		Factor, Filter, Format, LayoutDesc, Load, PassDesc, PipelineDesc, SamplerDesc, Stages, Step,
		TextureDesc, TextureWrite, Topology, Uses, VertexFormat, VertexLayout,
	},
};
use stencil_math::{Rect, Size, Vec2};

use crate::harness::{Case, Frame, RawFrame, Stamps, read_texture, uniform_buffer};

const SHADER: &str = include_str!("../../../../research/reel/src/shader.wgsl");
/// `text::ATLAS_SIZE`.
const ATLAS: u32 = 2048;
/// A 1280x800 window at scale 2.
const SIZE: [u32; 2] = [2560, 1600];
/// Device px per logical px.
const S: f32 = 2.0;

/// This module's cases.
pub fn cases() -> Vec<Case> {
	vec![
		Case::raw("research_reel.frame", |gpu| Reel::boxed(gpu, &frame())),
		Case::raw("research_reel.rects", |gpu| Reel::boxed(gpu, &rects())),
		Case::raw("research_reel.shadows", |gpu| Reel::boxed(gpu, &shadows())),
		Case::raw("research_reel.text", |gpu| Reel::boxed(gpu, &text())),
	]
}

/// `RectInst`: pos, size, color, params (radius, softness, border width,
/// rotation), border color.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct RectInst {
	/// Top-left, device px.
	pos:    Vec2,
	/// Size, device px.
	size:   Size,
	/// Fill color.
	color:  Rgba,
	/// `(radius, softness, border width, rotation)`.
	params: [f32; 4],
	/// Border color.
	border: Rgba,
}

/// `GlyphInst`: pos, size, uv (atlas texels), color, slant.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GlyphInst {
	/// Top-left, device px.
	pos:   Vec2,
	/// Size, device px.
	size:  Vec2,
	/// Atlas texel origin.
	uv:    Vec2,
	/// Glyph color.
	color: Rgba,
	/// Slant.
	slant: f32,
}

/// `RectIn`'s attributes, as `rect_attrs`.
const RECT_ATTRS: [Attribute; 5] = [
	Attribute { location: 0, offset: 0, format: VertexFormat::F32x2 },
	Attribute { location: 1, offset: 8, format: VertexFormat::F32x2 },
	Attribute { location: 2, offset: 16, format: VertexFormat::F32x4 },
	Attribute { location: 3, offset: 32, format: VertexFormat::F32x4 },
	Attribute { location: 4, offset: 48, format: VertexFormat::F32x4 },
];

/// `GlyphIn`'s attributes, as `glyph_attrs`.
const GLYPH_ATTRS: [Attribute; 5] = [
	Attribute { location: 0, offset: 0, format: VertexFormat::F32x2 },
	Attribute { location: 1, offset: 8, format: VertexFormat::F32x2 },
	Attribute { location: 2, offset: 16, format: VertexFormat::F32x2 },
	Attribute { location: 3, offset: 24, format: VertexFormat::F32x4 },
	Attribute { location: 4, offset: 40, format: VertexFormat::F32 },
];

/// `wgpu::BlendState::ALPHA_BLENDING`.
const ALPHA: Blend = Blend {
	color: [Factor::SrcAlpha, Factor::OneMinusSrcAlpha],
	alpha: [Factor::One, Factor::OneMinusSrcAlpha],
};

struct Reel {
	target:  gpu::Texture,
	_atlas:  gpu::Texture,
	globals: gpu::Bindings,
	atlas:   gpu::Bindings,
	rect:    gpu::Pipeline,
	glyph:   gpu::Pipeline,
	rects:   gpu::Buffer,
	glyphs:  gpu::Buffer,
	batches: Vec<Batch>,
}

impl Reel {
	fn boxed(gpu: &Gpu, list: &(List, Vec<u8>)) -> Box<dyn RawFrame> {
		let (list, texels) = list;
		let device = &gpu.device;
		let format = Format::Rgba8;
		let target = device.texture(&TextureDesc::new(
			"research reel",
			format,
			SIZE,
			Uses::TARGET | Uses::COPY_SRC,
		));
		let atlas = device.texture(&TextureDesc::new(
			"research reel atlas",
			Format::R8,
			[ATLAS, ATLAS],
			Uses::SAMPLED | Uses::COPY_DST,
		));
		device.write_texture(
			&atlas,
			&TextureWrite {
				at:     [0, 0],
				size:   [ATLAS, ATLAS],
				layer:  0,
				mip:    0,
				stride: ATLAS,
			},
			texels,
		);
		let sampler = device.sampler(&SamplerDesc {
			label:      "research reel atlas",
			address:    [Address::Clamp; 2],
			filter:     Filter::Linear,
			mips:       Filter::Nearest,
			anisotropy: 1,
		});
		let globals: [Size; 2] =
			[Size::new(SIZE[0] as f32, SIZE[1] as f32), Size::new(ATLAS as f32, ATLAS as f32)];
		let buffer = uniform_buffer(gpu, "research reel globals", bytemuck::cast_slice(&globals));
		let globals_entry = [Entry {
			binding: 0,
			stages:  Stages::Vertex,
			kind:    EntryKind::Uniform { size: 16, dynamic: false },
		}];
		let atlas_entries = [
			Entry {
				binding: 0,
				stages:  Stages::Fragment,
				kind:    EntryKind::Texture { array: false, filterable: true },
			},
			Entry { binding: 1, stages: Stages::Fragment, kind: EntryKind::Sampler },
		];
		let rect_layout =
			device.layout(&LayoutDesc { label: "research reel rect", groups: &[&globals_entry] });
		let glyph_layout = device.layout(&LayoutDesc {
			label:  "research reel glyph",
			groups: &[&globals_entry, &atlas_entries],
		});
		let globals = device.bindings(&rect_layout, 0, &[Bind::buffer(&buffer, 0, 16)]);
		let atlas_bindings =
			device.bindings(&glyph_layout, 1, &[Bind::Texture(&atlas), Bind::Sampler(&sampler)]);
		let shader = device.shader("research reel", &stencil_gfx::patch_wgsl(SHADER));
		let pipeline = |layout, vertex, fragment, stride, attributes: &[Attribute]| {
			device.pipeline(&PipelineDesc {
				label: "research reel",
				layout,
				shader: &shader,
				vertex,
				fragment,
				constants: &[],
				buffers: &[VertexLayout { stride, step: Step::Instance, attributes }],
				topology: Topology::TriangleStrip,
				cull: Cull::None,
				format,
				blend: Some(ALPHA),
				depth: None,
				samples: 1,
				alpha_to_coverage: false,
			})
		};
		let rect = pipeline(&rect_layout, "vs_rect", "fs_rect", 64, &RECT_ATTRS);
		let glyph = pipeline(&glyph_layout, "vs_glyph", "fs_glyph", 44, &GLYPH_ATTRS);
		// Never empty: the rects case has no glyphs.
		let vertices = |label, bytes: &[u8]| {
			let size = bytes.len().max(4) as u64;
			let desc = BufferDesc { label, size, uses: BufferUses::VERTEX };
			device.buffer(&desc, (!bytes.is_empty()).then_some(bytes))
		};
		let rects = vertices("research reel rects", bytemuck::cast_slice(&list.rects));
		let glyphs = vertices("research reel glyphs", bytemuck::cast_slice(&list.glyphs));
		Box::new(Self {
			target,
			_atlas: atlas,
			globals,
			atlas: atlas_bindings,
			rect,
			glyph,
			rects,
			glyphs,
			batches: list.batches.clone(),
		})
	}
}

impl RawFrame for Reel {
	fn encode(&mut self, _: &Gpu, commands: &mut gpu::Commands, stamps: &Stamps) {
		let Rgba([r, g, b, _]) = BG_BASE;
		let mut pass = commands.pass(&PassDesc {
			stamp: stamps.only(),
			..PassDesc::new("research reel", &self.target, Load::Clear(PremulRgba([r, g, b, 1.0])))
		});
		pass.bind(0, &self.globals, &[]);
		for batch in &self.batches {
			if batch.clip[2] == 0 || batch.clip[3] == 0 {
				continue;
			}
			pass.scissor(batch.clip);
			if !batch.rects.is_empty() {
				pass.pipeline(&self.rect);
				pass.vertices(0, &self.rects, 0);
				pass.draw(0..4, batch.rects.clone());
			}
			if !batch.glyphs.is_empty() {
				pass.pipeline(&self.glyph);
				pass.bind(1, &self.atlas, &[]);
				pass.vertices(0, &self.glyphs, 0);
				pass.draw(0..4, batch.glyphs.clone());
			}
		}
	}

	fn readback(&mut self, gpu: &Gpu) -> Frame {
		read_texture(gpu, &self.target)
	}
}

// ------------------------------------------------------------ display list

/// One scissored slice of the instances (the painter's scissor rect).
#[derive(Clone)]
struct Batch {
	clip:   [u32; 4],
	rects:  Range<u32>,
	glyphs: Range<u32>,
}

/// `RectStyle`.
#[derive(Clone, Copy, Default)]
struct Style {
	color:        Rgba,
	radius:       f32,
	softness:     f32,
	border:       f32,
	border_color: Rgba,
	rotation:     f32,
}

/// `DisplayList`, in device px: instances plus clip batches.
#[derive(Default)]
struct List {
	rects:       Vec<RectInst>,
	glyphs:      Vec<GlyphInst>,
	batches:     Vec<Batch>,
	clip:        Option<Rect>,
	rect_start:  u32,
	glyph_start: u32,
}

/// A rect in logical px, as device px.
fn lr(x: f32, y: f32, w: f32, h: f32) -> Rect {
	Rect::new(x * S, y * S, w * S, h * S)
}

impl List {
	/// Switches the scissor rect; splits the batch when it changes.
	fn set_clip(&mut self, clip: Option<Rect>) {
		if self.clip != clip {
			self.close();
			self.clip = clip;
		}
	}

	/// Closes the batch, resolving its clip as `Painter::render` does.
	fn close(&mut self) {
		let rects = self.rect_start..self.rects.len() as u32;
		let glyphs = self.glyph_start..self.glyphs.len() as u32;
		if !rects.is_empty() || !glyphs.is_empty() {
			let [w, h] = SIZE;
			let clip = self
				.clip
				.unwrap_or_else(|| Rect::new(0.0, 0.0, w as f32, h as f32));
			let x = (clip.x.max(0.0) as u32).min(w);
			let y = (clip.y.max(0.0) as u32).min(h);
			let right = ((clip.x + clip.w).max(0.0) as u32).min(w);
			let bottom = ((clip.y + clip.h).max(0.0) as u32).min(h);
			self.batches.push(Batch {
				clip: [x, y, right.saturating_sub(x), bottom.saturating_sub(y)],
				rects,
				glyphs,
			});
		}
		self.rect_start = self.rects.len() as u32;
		self.glyph_start = self.glyphs.len() as u32;
	}

	/// `rect_ex`.
	fn rect(&mut self, r: Rect, s: Style) {
		if (r.w <= 0.0 || r.h <= 0.0) && s.softness <= 0.0 {
			return;
		}
		self.rects.push(RectInst {
			pos:    r.origin(),
			size:   r.size(),
			color:  s.color,
			params: [s.radius, s.softness, s.border, s.rotation],
			border: s.border_color,
		});
	}

	fn fill(&mut self, r: Rect, color: Rgba) {
		self.rect(r, Style { color, ..Style::default() });
	}

	fn rrect(&mut self, r: Rect, color: Rgba, radius: f32) {
		self.rect(r, Style { color, radius, ..Style::default() });
	}

	fn border(&mut self, r: Rect, radius: f32, width: f32, color: Rgba) {
		self.rect(r, Style { radius, border: width, border_color: color, ..Style::default() });
	}

	/// Soft drop shadow behind a panel of radius `radius`.
	fn shadow(&mut self, r: Rect, radius: f32, softness: f32, color: Rgba, dy: f32) {
		self.rect(r.translate(0.0, dy), Style {
			color,
			radius: radius + softness * 0.5,
			softness,
			..Style::default()
		});
	}

	/// A stroke from `a` to `b`: a rotated rounded rect.
	fn line(&mut self, a: Vec2, b: Vec2, width: f32, color: Rgba) {
		let d = b - a;
		let len = d.length();
		if len < 0.01 {
			return;
		}
		let mid = (a + b) * 0.5;
		self.rect(Rect::from_center_size(mid, Size::new(len, width)), Style {
			color,
			radius: width * 0.5,
			rotation: d.to_angle(),
			..Style::default()
		});
	}

	fn circle(&mut self, cx: f32, cy: f32, d: f32, color: Rgba) {
		self.rrect(Rect::from_center_size(Vec2::new(cx, cy), Size::new(d, d)), color, d * 0.5);
	}

	fn ring(&mut self, cx: f32, cy: f32, d: f32, width: f32, color: Rgba) {
		self.border(
			Rect::from_center_size(Vec2::new(cx, cy), Size::new(d, d)),
			d * 0.5,
			width,
			color,
		);
	}

	/// Seals the last batch.
	fn finish(mut self) -> Self {
		self.close();
		self
	}
}

// ------------------------------------------------------------------ colors

const fn hex(rgb: u32, a: f32) -> Rgba {
	Rgba::new(
		((rgb >> 16) & 0xff) as f32 / 255.0,
		((rgb >> 8) & 0xff) as f32 / 255.0,
		(rgb & 0xff) as f32 / 255.0,
		a,
	)
}

const BG_BASE: Rgba = hex(0x0a0c12, 1.0);
const BG_EDITOR: Rgba = hex(0x0d1017, 1.0);
const BG_PANEL: Rgba = hex(0x0b0e15, 1.0);
const BG_FLOAT: Rgba = hex(0x141926, 1.0);
const BG_HOVER: Rgba = hex(0xffffff, 0.045);
const BG_ACTIVE: Rgba = hex(0x7aa2f7, 0.12);
const BORDER: Rgba = hex(0xffffff, 0.07);
const BORDER_FOCUS: Rgba = hex(0x7aa2f7, 0.55);
const SHADOW: Rgba = hex(0x000000, 0.44);
const FG: Rgba = hex(0xc9d1e3, 1.0);
const FG_MUTED: Rgba = hex(0x8a93a8, 1.0);
const FG_FAINT: Rgba = hex(0x596079, 1.0);
const ACCENT: Rgba = hex(0x7aa2f7, 1.0);
const CYAN: Rgba = hex(0x7dcfff, 1.0);
const GREEN: Rgba = hex(0x9ece6a, 1.0);
const YELLOW: Rgba = hex(0xe0af68, 1.0);
const ORANGE: Rgba = hex(0xff9e64, 1.0);
const RED: Rgba = hex(0xf7768e, 1.0);
const PURPLE: Rgba = hex(0xbb9af7, 1.0);
const TEAL: Rgba = hex(0x73daca, 1.0);
const SELECTION: Rgba = hex(0x7aa2f7, 0.24);
const LINE_HIGHLIGHT: Rgba = hex(0xffffff, 0.032);
const CARET: Rgba = hex(0x82aaff, 1.0);
const INDENT_GUIDE: Rgba = hex(0xffffff, 0.05);
const SCROLLBAR: Rgba = hex(0xaab6d8, 0.28);
const COMMENT: Rgba = hex(0x565f89, 1.0);
const PUNCT: Rgba = hex(0x7480a8, 1.0);
const PALETTE: [Rgba; 8] = [ACCENT, CYAN, GREEN, YELLOW, ORANGE, RED, PURPLE, TEAL];

/// The oblique shear of comments (`editor_view`).
const OBLIQUE: f32 = 0.21;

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

/// A rasterized glyph: its atlas texel, size and placement.
#[derive(Clone, Copy, Default)]
struct Cached {
	uv:   Vec2,
	size: Size,
	left: f32,
	top:  f32,
}

/// One font at one size: printable ASCII glyphs.
struct Face {
	px:     f32,
	mono:   bool,
	glyphs: [Cached; 94],
}

/// The faces lumen draws with at scale 2: the editor's mono 14 px, the UI's
/// 13 px and the palette's keybinding mono 11 px.
const MONO: usize = 0;
const UI: usize = 1;
const SMALL: usize = 2;

/// The atlas's texels and the faces packed into it.
struct Atlas {
	texels: Vec<u8>,
	faces:  [Face; 3],
}

impl Atlas {
	fn new() -> Self {
		let mut texels = vec![0u8; (ATLAS * ATLAS) as usize];
		let (mut x, mut y, mut row) = (1u32, 1u32, 0u32);
		let mut face = |px: f32, mono: bool, seed: u32| {
			let mut glyphs = [Cached::default(); 94];
			for (slot, ch) in glyphs.iter_mut().zip(33u8..=126) {
				let (w, h, top, data) = raster(px, ch, seed);
				if x + w + 1 > ATLAS {
					(x, y, row) = (1, y + row + 1, 0);
				}
				for gy in 0..h {
					let at = ((y + gy) * ATLAS + x) as usize;
					texels[at..at + w as usize]
						.copy_from_slice(&data[(gy * w) as usize..((gy + 1) * w) as usize]);
				}
				*slot = Cached {
					uv:   Vec2::new(x as f32, y as f32),
					size: Size::new(w as f32, h as f32),
					left: (px * 0.06).round(),
					top:  top as f32,
				};
				x += w + 1;
				row = row.max(h);
			}
			Face { px, mono, glyphs }
		};
		let faces =
			[face(14.0 * S, true, 0x11), face(13.0 * S, false, 0x22), face(11.0 * S, true, 0x33)];
		Self { texels, faces }
	}

	/// Draws `text` from `x` in a line box of height `line_h` whose top is
	/// `y`, as `Fonts::draw_char` does (glyphs at whole px); returns the pen.
	#[expect(clippy::too_many_arguments, reason = "`draw_char`'s parameters")]
	fn text(
		&self,
		list: &mut List,
		face: usize,
		x: f32,
		y: f32,
		line_h: f32,
		text: &str,
		color: Rgba,
		slant: f32,
	) -> f32 {
		let face = &self.faces[face];
		let baseline = y + ((line_h - face.px * 0.96) * 0.5 + face.px * 0.76).round();
		let mut pen = x;
		for ch in text.bytes() {
			let Some(g) = ch
				.checked_sub(33)
				.and_then(|i| face.glyphs.get(usize::from(i)))
			else {
				pen += if face.mono {
					face.px * 0.6
				} else {
					face.px * 0.28
				};
				continue;
			};
			list.glyphs.push(GlyphInst {
				pos: Vec2::new(pen.floor() + g.left, (baseline - g.top).round()),
				size: Vec2::from(g.size),
				uv: g.uv,
				color,
				slant,
			});
			pen += if face.mono {
				face.px * 0.6
			} else {
				g.size.w + g.left * 2.0
			};
		}
		pen
	}
}

/// A synthetic glyph of `ch` at `px`: an anti-aliased mix of a bowl, a
/// stem, a bar and a diagonal, chosen by a hash. Returns width, height, top
/// (px above the baseline) and coverage rows.
fn raster(px: f32, ch: u8, seed: u32) -> (u32, u32, u32, Vec<u8>) {
	let hash = (u32::from(ch) ^ (seed << 8)).wrapping_mul(0x9e37_79b9);
	let bits = hash >> 12;
	let tall =
		ch.is_ascii_uppercase() || ch.is_ascii_digit() || b"bdfhklt()[]{}|/\\!?#$%&@".contains(&ch);
	let low = b"gjpqy".contains(&ch);
	let small = b".,:;'`\"-_=~^*+".contains(&ch);
	let (top, h) = if small {
		((px * 0.42).round(), (px * 0.22).round())
	} else {
		let top = (px * if tall { 0.72 } else { 0.52 }).round();
		(top, top + if low { (px * 0.2).round() } else { 0.0 })
	};
	let w = (px * (0.34 + (bits % 8) as f32 * 0.025)).round();
	let half = px * 0.05;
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
	(w as u32, h as u32, top as u32, data)
}

// ------------------------------------------------------------------- code

const KEYWORDS: [&str; 12] =
	["fn", "let", "mut", "pub", "impl", "match", "if", "else", "for", "in", "return", "struct"];
const IDENTS: [&str; 24] = [
	"render",
	"batch",
	"glyph",
	"atlas",
	"rect",
	"clip",
	"scale",
	"device",
	"queue",
	"buffer",
	"texture",
	"width",
	"height",
	"color",
	"pass",
	"layout",
	"instances",
	"view",
	"encoder",
	"metrics",
	"baseline",
	"advance",
	"cursor",
	"selection",
];
const PUNCTS: [&str; 10] = ["(", ")", " {", "}", ";", "&", "::", ".", ", ", " = "];
const WORDS: [&str; 10] =
	["the", "glyph", "batch", "is", "drawn", "once", "per", "clip", "atlas", "rows"];

/// One pseudo-Rust line of up to `cols` columns: indentation and colored
/// tokens; every few lines a comment in the oblique face.
fn code_line(rng: &mut Rng, cols: u32) -> (u32, Vec<(String, Rgba, f32)>) {
	let indent = rng.below(4) * 4;
	let len = 12 + rng.below(cols.saturating_sub(indent + 12).max(1));
	let mut tokens = Vec::new();
	let mut used = indent;
	if rng.below(5) == 0 {
		let mut comment = String::from("//");
		while used + (comment.len() as u32) < len {
			comment.push(' ');
			comment.push_str(WORDS[rng.below(WORDS.len() as u32) as usize]);
		}
		tokens.push((comment, COMMENT, OBLIQUE));
		return (indent, tokens);
	}
	while used < len {
		let (token, color) = match rng.below(6) {
			0 => (KEYWORDS[rng.below(12) as usize].to_owned() + " ", PURPLE),
			1 | 2 => (IDENTS[rng.below(24) as usize].to_owned(), FG),
			3 => (format!("{}.{}", rng.below(100), rng.below(10)), ORANGE),
			4 => ("\"text\"".to_owned(), GREEN),
			_ => (PUNCTS[rng.below(10) as usize].to_owned(), PUNCT),
		};
		used += token.len() as u32;
		tokens.push((token, color, 0.0));
	}
	(indent, tokens)
}

// ------------------------------------------------------------------ scenes

/// Lumen's window: title bar and tabs, file tree, editor with gutter,
/// selection and caret, status bar, the command palette with its shadow and
/// a tooltip. Clipped batches as the app splits them.
fn frame() -> (List, Vec<u8>) {
	let atlas = Atlas::new();
	let mut l = List::default();
	let mut rng = Rng(0x5eed);
	l.fill(lr(0.0, 0.0, 1280.0, 800.0), BG_BASE);
	// Title bar and tabs.
	l.fill(lr(0.0, 0.0, 1280.0, 34.0), BG_PANEL);
	l.fill(Rect::new(0.0, 34.0 * S - 1.0, 1280.0 * S, 1.0), BORDER);
	for (i, color) in [RED, YELLOW, GREEN].into_iter().enumerate() {
		l.circle((20.0 + i as f32 * 20.0) * S, 17.0 * S, 12.0 * S, color);
	}
	for i in 0..5 {
		let x = 240.0 + i as f32 * 156.0;
		let tab = lr(x, 4.0, 150.0, 30.0);
		if i == 1 {
			l.rrect(tab, BG_EDITOR, 6.0 * S);
			l.border(tab, 6.0 * S, 1.0, BORDER);
		} else {
			l.rrect(tab, BG_HOVER, 6.0 * S);
		}
		let name = format!("{}_{i}.rs", IDENTS[i * 3]);
		let color = if i == 1 { FG } else { FG_MUTED };
		atlas.text(&mut l, UI, (x + 14.0) * S, 4.0 * S, 30.0 * S, &name, color, 0.0);
		let (cx, cy, r) = ((x + 134.0) * S, 19.0 * S, 4.0 * S);
		l.line(Vec2::new(cx - r, cy - r), Vec2::new(cx + r, cy + r), 1.5 * S, FG_FAINT);
		l.line(Vec2::new(cx - r, cy + r), Vec2::new(cx + r, cy - r), 1.5 * S, FG_FAINT);
	}
	// File tree.
	l.fill(lr(0.0, 34.0, 240.0, 742.0), BG_PANEL);
	l.fill(Rect::new(240.0 * S - 1.0, 34.0 * S, 1.0, 742.0 * S), BORDER);
	l.set_clip(Some(lr(0.0, 34.0, 240.0, 742.0)));
	for row in 0..31 {
		let y = 40.0 + row as f32 * 24.0;
		let depth = rng.below(4) as f32;
		if row == 7 {
			l.rrect(lr(6.0, y, 228.0, 24.0), BG_ACTIVE, 4.0 * S);
			l.border(lr(6.0, y, 228.0, 24.0), 4.0 * S, 1.0, BORDER_FOCUS);
		}
		let x = 12.0 + depth * 12.0;
		if rng.below(3) == 0 {
			let (cx, cy, r) = ((x + 6.0) * S, (y + 12.0) * S, 3.0 * S);
			l.line(Vec2::new(cx - r, cy - r * 0.5), Vec2::new(cx, cy + r * 0.5), 1.5 * S, FG_MUTED);
			l.line(Vec2::new(cx, cy + r * 0.5), Vec2::new(cx + r, cy - r * 0.5), 1.5 * S, FG_MUTED);
		} else {
			l.circle((x + 6.0) * S, (y + 12.0) * S, 8.0 * S, PALETTE[rng.below(8) as usize]);
		}
		let (stem, ext) = (IDENTS[rng.below(24) as usize], IDENTS[rng.below(24) as usize]);
		let color = if row == 7 { FG } else { FG_MUTED };
		let name = format!("{stem}_{ext}.rs");
		atlas.text(&mut l, UI, (x + 18.0) * S, y * S, 24.0 * S, &name, color, 0.0);
	}
	// Editor.
	l.set_clip(Some(lr(240.0, 34.0, 1040.0, 742.0)));
	l.fill(lr(240.0, 34.0, 1040.0, 742.0), BG_EDITOR);
	let advance = atlas.faces[MONO].px * 0.6;
	for row in 0..36 {
		let y = (42.0 + row as f32 * 20.0) * S;
		let line_h = 20.0 * S;
		if row == 12 {
			l.fill(Rect::new(240.0 * S, y, 1040.0 * S, line_h), LINE_HIGHLIGHT);
		}
		if (15..19).contains(&row) {
			let from = if row == 15 { 380.0 * S } else { 300.0 * S };
			let to = if row == 18 { 620.0 * S } else { 1100.0 * S };
			l.rrect(Rect::new(from, y, to - from, line_h), SELECTION, 3.0 * S);
		}
		let number = format!("{:>4}", row + 101);
		let color = if row == 12 { FG_MUTED } else { FG_FAINT };
		atlas.text(&mut l, MONO, 252.0 * S, y, line_h, &number, color, 0.0);
		let (indent, tokens) = code_line(&mut rng, 64);
		let x0 = 310.0 * S;
		for level in 0..indent / 4 {
			l.fill(Rect::new(x0 + (level * 4) as f32 * advance, y, 1.0, line_h), INDENT_GUIDE);
		}
		let mut pen = x0 + indent as f32 * advance;
		for (token, color, slant) in &tokens {
			pen = atlas.text(&mut l, MONO, pen, y, line_h, token, *color, *slant);
		}
		if row == 12 {
			l.fill(Rect::new(pen + 2.0, y + 2.0 * S, 2.0 * S, line_h - 4.0 * S), CARET);
		}
	}
	l.rrect(lr(1268.0, 60.0, 8.0, 160.0), SCROLLBAR, 4.0 * S);
	// Status bar.
	l.set_clip(None);
	l.fill(lr(0.0, 776.0, 1280.0, 24.0), BG_PANEL);
	l.fill(Rect::new(0.0, 776.0 * S, 1280.0 * S, 1.0), BORDER);
	let mut pen = 12.0 * S;
	for item in ["main", "Ln 113, Col 24", "UTF-8", "Rust", "Spaces: 4"] {
		pen = atlas.text(&mut l, UI, pen, 776.0 * S, 24.0 * S, item, FG_MUTED, 0.0) + 18.0 * S;
	}
	l.ring(1250.0 * S, 788.0 * S, 10.0 * S, 1.5 * S, ACCENT);
	l.circle(1230.0 * S, 788.0 * S, 6.0 * S, GREEN);
	// Command palette.
	let card = lr(340.0, 80.0, 600.0, 380.0);
	l.shadow(card, 8.0 * S, 18.0 * S, SHADOW, 8.0 * S);
	l.rrect(card, BG_FLOAT, 8.0 * S);
	l.border(card, 8.0 * S, 1.0, BORDER);
	let input = lr(352.0, 92.0, 576.0, 32.0);
	l.rrect(input, BG_EDITOR, 6.0 * S);
	l.border(input, 6.0 * S, 1.0, BORDER_FOCUS);
	let end = atlas.text(&mut l, UI, 364.0 * S, 92.0 * S, 32.0 * S, "> render batch", FG, 0.0);
	l.fill(Rect::new(end + 2.0, 99.0 * S, 1.5 * S, 18.0 * S), CARET);
	for i in 0..10 {
		let y = 132.0 + i as f32 * 32.0;
		if i == 2 {
			l.rrect(lr(348.0, y, 584.0, 30.0), BG_ACTIVE, 5.0 * S);
		}
		l.circle(366.0 * S, (y + 15.0) * S, 10.0 * S, PALETTE[i % 8]);
		let label = format!("{} {}: {}", KEYWORDS[i], IDENTS[i * 2], IDENTS[i * 2 + 1]);
		let color = if i == 2 { FG } else { FG_MUTED };
		atlas.text(&mut l, UI, 382.0 * S, y * S, 30.0 * S, &label, color, 0.0);
		let chip = lr(860.0, y + 5.0, 62.0, 20.0);
		l.rrect(chip, BG_HOVER, 4.0 * S);
		l.border(chip, 4.0 * S, 1.0, BORDER);
		atlas.text(&mut l, SMALL, 866.0 * S, (y + 5.0) * S, 20.0 * S, "Cmd+K", FG_FAINT, 0.0);
	}
	// Tooltip.
	let tip = lr(700.0, 560.0, 300.0, 60.0);
	l.shadow(tip, 6.0 * S, 12.0 * S, SHADOW, 4.0 * S);
	l.rrect(tip, BG_FLOAT, 6.0 * S);
	l.border(tip, 6.0 * S, 1.0, BORDER);
	atlas.text(&mut l, MONO, 712.0 * S, 564.0 * S, 24.0 * S, "fn render(&mut self)", TEAL, 0.0);
	atlas.text(&mut l, UI, 712.0 * S, 590.0 * S, 24.0 * S, "// Encode one frame", COMMENT, OBLIQUE);
	(l.finish(), atlas.texels)
}

/// SDF rects only: an overlapping grid of rounded, over-rounded (radius
/// clamped to the half size), bordered, rotated and slightly soft rects,
/// then rotated strokes, circles and rings over them.
fn rects() -> (List, Vec<u8>) {
	let mut l = List::default();
	let mut rng = Rng(0xec7);
	l.fill(Rect::new(0.0, 0.0, SIZE[0] as f32, SIZE[1] as f32), BG_EDITOR);
	for row in 0..20 {
		for col in 0..32 {
			let i = row * 32 + col;
			let side = 96.0 - (i % 3) as f32 * 16.0;
			let Rgba([r, g, b, _]) = PALETTE[(i % 8) as usize];
			l.rect(
				Rect::new(col as f32 * 80.0 - 8.0, row as f32 * 80.0 - 8.0, side, side * 0.8),
				Style {
					color:        Rgba::new(r, g, b, 0.8),
					radius:       [0.0, 6.0, 16.0, 30.0, 200.0][(i % 5) as usize],
					softness:     if i % 11 == 0 { 2.0 } else { 0.0 },
					border:       [0.0, 0.0, 2.0, 6.0][(i / 5 % 4) as usize],
					border_color: FG,
					rotation:     if i % 7 == 0 { i as f32 * 0.37 } else { 0.0 },
				},
			);
		}
	}
	for _ in 0..120 {
		let a = Vec2::new(rng.below(SIZE[0]) as f32, rng.below(SIZE[1]) as f32);
		let b = a + Vec2::new(rng.below(800) as f32 - 400.0, rng.below(800) as f32 - 400.0);
		l.line(a, b, 3.0 + rng.below(6) as f32, PALETTE[rng.below(8) as usize]);
	}
	for i in 0..200 {
		let (x, y) = (rng.below(SIZE[0]) as f32, rng.below(SIZE[1]) as f32);
		let d = 12.0 + rng.below(60) as f32;
		if i % 2 == 0 {
			l.circle(x, y, d, PALETTE[i % 8]);
		} else {
			l.ring(x, y, d, 3.0, PALETTE[i % 8]);
		}
	}
	(l.finish(), Atlas::new().texels)
}

/// Soft shadows (lumen's palette, finder and toast cards at several
/// softnesses) behind bordered cards, and a modal's wide shadow on top.
fn shadows() -> (List, Vec<u8>) {
	let mut l = List::default();
	l.fill(Rect::new(0.0, 0.0, SIZE[0] as f32, SIZE[1] as f32), BG_BASE);
	for row in 0..4 {
		for col in 0..6 {
			let card = Rect::new(60.0 + col as f32 * 420.0, 60.0 + row as f32 * 380.0, 340.0, 300.0);
			let softness = [24.0, 36.0, 48.0, 64.0][(row + col) % 4];
			l.shadow(card, 16.0, softness, SHADOW, 12.0);
			l.rrect(card, BG_FLOAT, 16.0);
			l.border(card, 16.0, 1.0, BORDER);
		}
	}
	let modal = Rect::new(580.0, 300.0, 1400.0, 900.0);
	l.shadow(modal, 20.0, 80.0, SHADOW, 24.0);
	l.rrect(modal, BG_FLOAT, 20.0);
	l.border(modal, 20.0, 2.0, BORDER_FOCUS);
	(l.finish(), Atlas::new().texels)
}

/// A full window of editor text: mono code lines with oblique comments.
fn text() -> (List, Vec<u8>) {
	let atlas = Atlas::new();
	let mut l = List::default();
	let mut rng = Rng(0x7e47);
	l.fill(Rect::new(0.0, 0.0, SIZE[0] as f32, SIZE[1] as f32), BG_EDITOR);
	let advance = atlas.faces[MONO].px * 0.6;
	let line_h = 20.0 * S;
	for row in 0..40 {
		let y = row as f32 * line_h;
		let (indent, tokens) = code_line(&mut rng, 156);
		let mut pen = 16.0 + indent as f32 * advance;
		for (token, color, slant) in &tokens {
			pen = atlas.text(&mut l, MONO, pen, y, line_h, token, *color, *slant);
		}
	}
	(l.finish(), atlas.texels)
}
