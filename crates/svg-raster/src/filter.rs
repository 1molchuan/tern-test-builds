//! CPU execution of resolved SVG filter primitives.

use std::{
	cell::OnceCell,
	collections::{BTreeMap, VecDeque},
	rc::Rc,
	sync::{Arc, LazyLock},
};

use bytemuck::cast_slice;
use stencil_color::Rgb8;
use stencil_math::{Rect, Vec2, Vec3, Vec4};
use stencil_svg::{
	Align, ColorChannel,
	ColorInterpolation::{self, LinearRGB, SRGB},
	ColorMatrixKind, CompositeOperator, EdgeMode, Filter, FilterImageKind, FilterInput, FilterKind,
	FilterPrimitive, Group, ImageKind, ImageRendering, LightSource, MorphologyOperator,
	PreserveAspectRatio, TransferFunction, TurbulenceKind,
};
use tiny_skia::{
	BlendMode, Color as SkiaColor, FilterQuality, Pixmap, PixmapMut, PixmapPaint, PixmapRef,
	Transform,
};

use super::draw::to_skia_blend;

const MAX_SIDE: i32 = 4096;
type Pixel = [u8; 4];
type GroupRenderer<'a> = dyn Fn(&Group, Transform, &mut PixmapMut<'_>) + 'a;

/// Executes the filters in order, returning sRGB pixels and their offset in the
/// source frame. The frame's axes are scaled group-local coordinates; the
/// caller handles the group translation. If supplied, `visible` limits the
/// pixels evaluated by a terminal blur or drop shadow.
pub fn apply_filters(
	filters: &[Arc<Filter>],
	source: &Pixmap,
	origin: [i32; 2],
	scale: Vec2,
	visible: Option<Rect>,
	current_color: Rgb8,
	render_group: &GroupRenderer<'_>,
) -> Option<(Pixmap, [i32; 2])> {
	let scale = scale.abs();
	let canvas = Bounds::with_size(origin, source.width(), source.height());
	let mut source_bounds = canvas;
	let mut result: Option<Pixmap> = None;
	for (i, filter) in filters.iter().enumerate() {
		let bounds = Bounds::scaled(filter.rect, scale).limited(source_bounds);
		let output = if i + 1 == filters.len()
			&& filter.primitives.last().is_some_and(|primitive| {
				matches!(
					primitive.kind,
					FilterKind::GaussianBlur { .. } | FilterKind::DropShadow { .. }
				)
			}) {
			visible.map_or(bounds, |visible| bounds.intersect(Bounds::scaled(visible, Vec2::ONE)))
		} else {
			bounds
		};
		result = if output.is_empty() {
			None
		} else {
			let previous = if i == 0 {
				Some(source)
			} else {
				result.as_ref()
			};
			let source_view = previous.map_or_else(
				|| View { region: bounds, ..View::default() },
				|pixmap| View::new(pixmap.as_ref(), source_bounds, bounds),
			);
			Some(apply_filter(
				filter,
				source_view,
				canvas,
				output,
				scale,
				current_color,
				render_group,
			)?)
		};
		source_bounds = output;
	}
	result.map(|pixels| (pixels, [source_bounds.x0, source_bounds.y0]))
}

fn apply_filter(
	filter: &Filter,
	source: View<'_>,
	canvas: Bounds,
	output: Bounds,
	scale: Vec2,
	current_color: Rgb8,
	render_group: &GroupRenderer<'_>,
) -> Option<Pixmap> {
	let mut engine = Engine {
		scale,
		source,
		canvas,
		linear_source: OnceCell::new(),
		last: Cached::Unset,
		named: BTreeMap::new(),
		current_color,
		render_group,
	};
	// Named rasters can be large. Keep only results a later input can still
	// reach, in addition to the implicit previous result.
	for primitive in &filter.primitives {
		for_each_reference(&primitive.kind, |name| {
			engine.named.entry(name).or_default().remaining += 1;
		});
	}
	for (i, primitive) in filter.primitives.iter().enumerate() {
		let clip = if i + 1 == filter.primitives.len() {
			output
		} else {
			source.region
		};
		let bounds = Bounds::scaled(primitive.rect, scale).intersect(clip);
		let image = if bounds.is_empty() {
			Cached::Empty
		} else {
			let (pixmap, space) = engine.execute(primitive, bounds)?;
			Cached::Ready(Rc::new(Raster { pixmap, bounds, space, converted: OnceCell::new() }))
		};
		for_each_reference(&primitive.kind, |name| {
			if let Some(entry) = engine.named.get_mut(name) {
				entry.remaining -= 1;
				if entry.remaining == 0 {
					engine.named.remove(name);
				}
			}
		});
		if let Some(entry) = engine.named.get_mut(primitive.result.as_str()) {
			entry.current = image.clone();
		}
		engine.last = image;
	}
	engine.named.clear();
	match engine.last {
		Cached::Unset | Cached::Empty => output.pixmap(),
		Cached::Ready(image) => {
			let mut image = Rc::into_inner(image)?;
			if image.space != SRGB {
				if let Some(converted) = image.converted.into_inner() {
					image.pixmap = converted;
				} else {
					convert(&mut image.pixmap, SRGB);
				}
			}
			if image.bounds == output {
				Some(image.pixmap)
			} else {
				copy_view(output, View::new(image.pixmap.as_ref(), image.bounds, image.bounds), [0; 2])
			}
		},
	}
}

fn for_each_reference<'a>(kind: &'a FilterKind, mut visit: impl FnMut(&'a str)) {
	use FilterKind::*;
	let mut input = |input: &'a FilterInput| {
		if let FilterInput::Reference(name) = input
			&& !name.is_empty()
		{
			visit(name);
		}
	};
	match kind {
		Blend { input1, input2, .. }
		| Composite { input1, input2, .. }
		| DisplacementMap { input1, input2, .. } => {
			input(input1);
			input(input2);
		},
		ColorMatrix { input: source, .. }
		| ComponentTransfer { input: source, .. }
		| ConvolveMatrix { input: source, .. }
		| DiffuseLighting { input: source, .. }
		| SpecularLighting { input: source, .. }
		| DropShadow { input: source, .. }
		| GaussianBlur { input: source, .. }
		| Morphology { input: source, .. }
		| Offset { input: source, .. }
		| Tile { input: source } => input(source),
		Merge { inputs } => inputs.iter().for_each(input),
		Flood { .. } | Image { .. } | Turbulence { .. } => {},
	}
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Bounds {
	x0: i32,
	y0: i32,
	x1: i32,
	y1: i32,
}

impl Bounds {
	fn scaled(rect: Rect, scale: Vec2) -> Self {
		if !(rect.w > 0.0
			&& rect.h > 0.0
			&& scale.x > 0.0
			&& scale.y > 0.0
			&& [rect.x, rect.y, rect.w, rect.h, scale.x, scale.y]
				.into_iter()
				.all(f32::is_finite))
		{
			return Self::default();
		}
		let (x, y, w, h) =
			(f64::from(rect.x), f64::from(rect.y), f64::from(rect.w), f64::from(rect.h));
		let (sx, sy) = (f64::from(scale.x), f64::from(scale.y));
		Self {
			x0: (x * sx).floor() as i32,
			y0: (y * sy).floor() as i32,
			x1: ((x + w) * sx).ceil() as i32,
			y1: ((y + h) * sy).ceil() as i32,
		}
	}

	fn with_size([x0, y0]: [i32; 2], width: u32, height: u32) -> Self {
		Self {
			x0,
			y0,
			x1: (i64::from(x0) + i64::from(width)).min(i64::from(i32::MAX)) as i32,
			y1: (i64::from(y0) + i64::from(height)).min(i64::from(i32::MAX)) as i32,
		}
	}

	fn limited(self, source: Self) -> Self {
		let crop = |a: i32, b: i32, s0: i32, s1: i32| {
			let (a, b, max) = (i64::from(a), i64::from(b), i64::from(MAX_SIDE));
			if b - a <= max {
				return (a as i32, b as i32);
			}
			let center = i64::midpoint(i64::from(s0), i64::from(s1));
			let start = (center - max / 2).clamp(a, b - max);
			(start as i32, (start + max) as i32)
		};
		// Prefer the portion of a huge filter region around the source crop.
		let (x0, x1) = crop(self.x0, self.x1, source.x0, source.x1);
		let (y0, y1) = crop(self.y0, self.y1, source.y0, source.y1);
		Self { x0, y0, x1, y1 }
	}

	fn intersect(self, rhs: Self) -> Self {
		Self {
			x0: self.x0.max(rhs.x0),
			y0: self.y0.max(rhs.y0),
			x1: self.x1.min(rhs.x1),
			y1: self.y1.min(rhs.y1),
		}
	}

	fn translated(self, [dx, dy]: [i64; 2]) -> Self {
		let shift = |v, d| {
			i64::from(v)
				.saturating_add(d)
				.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
		};
		Self {
			x0: shift(self.x0, dx),
			y0: shift(self.y0, dy),
			x1: shift(self.x1, dx),
			y1: shift(self.y1, dy),
		}
	}

	const fn contains(self, x: i32, y: i32) -> bool {
		x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
	}

	const fn is_empty(self) -> bool {
		self.x1 <= self.x0 || self.y1 <= self.y0
	}

	fn pixmap(self) -> Option<Pixmap> {
		Pixmap::new(
			u32::try_from(i64::from(self.x1) - i64::from(self.x0)).ok()?,
			u32::try_from(i64::from(self.y1) - i64::from(self.y0)).ok()?,
		)
	}
}

#[derive(Clone, Copy, Default)]
struct View<'a> {
	pixels:     Option<PixmapRef<'a>>,
	bitmap:     Bounds,
	region:     Bounds,
	available:  Bounds,
	alpha_only: bool,
}

impl<'a> View<'a> {
	fn new(pixels: PixmapRef<'a>, bitmap: Bounds, region: Bounds) -> Self {
		Self {
			pixels: Some(pixels),
			bitmap,
			region,
			available: bitmap.intersect(region),
			alpha_only: false,
		}
	}

	fn get(self, x: i32, y: i32) -> Pixel {
		if !self.available.contains(x, y) {
			return [0; 4];
		}
		let Some(pixels) = self.pixels else {
			return [0; 4];
		};
		let index = pixel_index(self.bitmap, pixels.width(), x, y);
		let p = &pixels.data()[index..index + 4];
		if self.alpha_only {
			[0, 0, 0, p[3]]
		} else {
			[p[0], p[1], p[2], p[3]]
		}
	}

	fn sample(self, x: f64, y: f64) -> Pixel {
		if !(x > f64::from(self.available.x0) - 1.0
			&& y > f64::from(self.available.y0) - 1.0
			&& x < f64::from(self.available.x1)
			&& y < f64::from(self.available.y1))
		{
			return [0; 4];
		}
		let (ix, iy) = (x.floor() as i64, y.floor() as i64);
		let (tx, ty) = ((x - ix as f64) as f32, (y - iy as f64) as f32);
		let a = self.get_wide(ix, iy);
		if tx == 0.0 && ty == 0.0 {
			return a;
		}
		let b = self.get_wide(ix + 1, iy);
		let c = self.get_wide(ix, iy + 1);
		let d = self.get_wide(ix + 1, iy + 1);
		std::array::from_fn(|i| {
			let top = lerp(f32::from(a[i]), f32::from(b[i]), tx);
			let bottom = lerp(f32::from(c[i]), f32::from(d[i]), tx);
			lerp(top, bottom, ty).round() as u8
		})
	}

	fn get_wide(self, x: i64, y: i64) -> Pixel {
		match (i32::try_from(x), i32::try_from(y)) {
			(Ok(x), Ok(y)) => self.get(x, y),
			_ => [0; 4],
		}
	}

	const fn alpha_only(self) -> Self {
		Self { alpha_only: true, ..self }
	}
}

struct Raster {
	pixmap:    Pixmap,
	bounds:    Bounds,
	space:     ColorInterpolation,
	converted: OnceCell<Pixmap>,
}

impl Raster {
	fn view(&self, space: ColorInterpolation) -> View<'_> {
		let pixels = if space == self.space {
			&self.pixmap
		} else {
			self.converted.get_or_init(|| {
				let mut pixels = self.pixmap.clone();
				convert(&mut pixels, space);
				pixels
			})
		};
		View::new(pixels.as_ref(), self.bounds, self.bounds)
	}
}

#[derive(Clone, Default)]
enum Cached {
	#[default]
	Unset,
	Empty,
	Ready(Rc<Raster>),
}

#[derive(Default)]
struct NamedResult {
	remaining: usize,
	current:   Cached,
}

struct Engine<'a> {
	scale:         Vec2,
	source:        View<'a>,
	canvas:        Bounds,
	linear_source: OnceCell<Option<Pixmap>>,
	last:          Cached,
	named:         BTreeMap<&'a str, NamedResult>,
	current_color: Rgb8,
	render_group:  &'a GroupRenderer<'a>,
}

impl Engine<'_> {
	fn input(
		&self,
		input: &FilterInput,
		space: Option<ColorInterpolation>,
	) -> (View<'_>, ColorInterpolation) {
		if let FilterInput::Reference(name) = input {
			let cached = match self.named.get(name.as_str()).map(|entry| &entry.current) {
				None | Some(Cached::Unset) => &self.last,
				Some(cached) => cached,
			};
			match cached {
				Cached::Unset => {},
				Cached::Empty => return (View::default(), space.unwrap_or(SRGB)),
				Cached::Ready(image) => {
					let space = space.unwrap_or(image.space);
					return (image.view(space), space);
				},
			}
		}
		let space = space.unwrap_or(SRGB);
		if matches!(input, FilterInput::SourceAlpha) {
			return (self.source.alpha_only(), space);
		}
		if space == SRGB {
			return (self.source, space);
		}
		let linear = self.linear_source.get_or_init(|| {
			let mut pixels = copy_view(self.source.available, self.source, [0; 2])?;
			convert(&mut pixels, LinearRGB);
			Some(pixels)
		});
		let view = linear.as_ref().map_or_else(
			|| View { region: self.source.region, ..View::default() },
			|pixels| View::new(pixels.as_ref(), self.source.available, self.source.region),
		);
		(view, space)
	}

	fn blur_region(&self, sigma: [f32; 2]) -> Bounds {
		let region = self.source.region;
		if uses_box_blur(sigma) {
			region
		} else {
			// The recursive passes have infinite support. Keep the actual
			// filter/canvas boundary rather than approximating their tails.
			region.intersect(self.canvas)
		}
	}

	fn execute(
		&self,
		primitive: &FilterPrimitive,
		bounds: Bounds,
	) -> Option<(Pixmap, ColorInterpolation)> {
		let space = primitive.color_interpolation;
		let input = |source| self.input(source, Some(space)).0;
		let scale = self.scale;
		let pixels = match &primitive.kind {
			FilterKind::GaussianBlur { input: source, std_dev_x, std_dev_y } => {
				if *std_dev_x == 0.0 && *std_dev_y == 0.0 {
					let (source, space) = self.input(source, None);
					return Some((copy_view(bounds, source, [0; 2])?, space));
				}
				let sigma = [std_dev_x * scale.x, std_dev_y * scale.y];
				gaussian(bounds, self.blur_region(sigma), input(source), sigma)
			},
			FilterKind::DropShadow { input: source, dx, dy, std_dev_x, std_dev_y, color, opacity } => {
				let sigma = [std_dev_x * scale.x, std_dev_y * scale.y];
				drop_shadow(
					bounds,
					self.blur_region(sigma),
					input(source),
					scaled_pair(*dx, *dy, scale),
					sigma,
					in_space(color.resolve(self.current_color), space),
					*opacity,
				)
			},
			FilterKind::Offset { input: source, dx, dy } => {
				let (source, space) = self.input(source, None);
				return Some((offset(bounds, source, scaled_pair(*dx, *dy, scale))?, space));
			},
			FilterKind::Flood { color, opacity } => {
				let mut pixels = bounds.pixmap()?;
				let alpha = byte(*opacity);
				if alpha != 0 {
					let [r, g, b] = color.resolve(self.current_color).0;
					pixels.fill(SkiaColor::from_rgba8(r, g, b, alpha));
				}
				return Some((pixels, SRGB));
			},
			FilterKind::ColorMatrix { input: source, kind } => {
				color_matrix(bounds, input(source), kind)
			},
			FilterKind::ComponentTransfer { input: source, func_r, func_g, func_b, func_a } => {
				transfer(bounds, input(source), [func_r, func_g, func_b, func_a])
			},
			FilterKind::Composite { operator, input1, input2 } => {
				composite(bounds, input(input1), input(input2), *operator)
			},
			FilterKind::Blend { mode, input1, input2 } => {
				let mut pixels = copy_view(bounds, input(input2), [0; 2])?;
				paint(&mut pixels, bounds, input(input1), to_skia_blend(*mode))?;
				Some(pixels)
			},
			FilterKind::Merge { inputs } => {
				let mut pixels = bounds.pixmap()?;
				for source in inputs {
					paint(&mut pixels, bounds, input(source), BlendMode::SourceOver)?;
				}
				Some(pixels)
			},
			FilterKind::Morphology { input: source, operator, radius_x, radius_y } => {
				if (*radius_x == 0.0 && *radius_y == 0.0) || *radius_x < 0.0 || *radius_y < 0.0 {
					let (source, space) = self.input(source, None);
					return Some((copy_view(bounds, source, [0; 2])?, space));
				}
				morphology(bounds, input(source), *operator, scaled_pair(*radius_x, *radius_y, scale))
			},
			FilterKind::ConvolveMatrix {
				input: source,
				order_x,
				order_y,
				kernel,
				divisor,
				bias,
				target_x,
				target_y,
				edge_mode,
				preserve_alpha,
			} => convolve(
				bounds,
				input(source),
				kernel,
				[*order_x, *order_y],
				[*target_x, *target_y],
				*divisor,
				*bias,
				*edge_mode,
				*preserve_alpha,
			),
			FilterKind::DisplacementMap { input1, input2, scale: amount, x_channel, y_channel } => {
				// The working color space only applies to the map, not the
				// displaced image.
				let (source, source_space) = self.input(input1, None);
				let map = input(input2);
				let [sx, sy] = scaled_pair(*amount, *amount, scale);
				let pixels = generate(bounds, |x, y| {
					let pixel = map.get(x, y);
					let dx = (f64::from(channel(pixel, *x_channel)) - 0.5) * sx;
					let dy = (f64::from(channel(pixel, *y_channel)) - 0.5) * sy;
					source.sample(f64::from(x) + dx, f64::from(y) + dy)
				})?;
				return Some((pixels, source_space));
			},
			FilterKind::Turbulence {
				base_frequency_x,
				base_frequency_y,
				num_octaves,
				seed,
				stitch_tiles,
				kind,
			} => turbulence(
				bounds,
				primitive.rect,
				scale,
				[*base_frequency_x, *base_frequency_y],
				*num_octaves,
				*seed,
				*stitch_tiles,
				*kind,
			),
			FilterKind::Tile { input: source } => {
				let (source, space) = self.input(source, None);
				return Some((tile(bounds, source)?, space));
			},
			FilterKind::Image { aspect, rendering_mode, data } => {
				let pixels = render_image(
					bounds,
					primitive.rect,
					scale,
					*aspect,
					*rendering_mode,
					data,
					self.render_group,
				)?;
				return Some((pixels, SRGB));
			},
			FilterKind::DiffuseLighting {
				input: source,
				surface_scale,
				diffuse_constant,
				lighting_color,
				light_source,
			} => lighting(
				bounds,
				self.source.region,
				self.input(source, None).0,
				scale,
				*surface_scale,
				*diffuse_constant,
				None,
				in_space(lighting_color.resolve(self.current_color), space),
				*light_source,
			),
			FilterKind::SpecularLighting {
				input: source,
				surface_scale,
				specular_constant,
				specular_exponent,
				lighting_color,
				light_source,
			} => lighting(
				bounds,
				self.source.region,
				self.input(source, None).0,
				scale,
				*surface_scale,
				*specular_constant,
				Some(*specular_exponent),
				in_space(lighting_color.resolve(self.current_color), space),
				*light_source,
			),
		}?;
		Some((pixels, space))
	}
}

fn scaled_pair(x: f32, y: f32, scale: Vec2) -> [f64; 2] {
	[f64::from(x) * f64::from(scale.x), f64::from(y) * f64::from(scale.y)]
}

fn pixel_index(bounds: Bounds, width: u32, x: i32, y: i32) -> usize {
	let col = (i64::from(x) - i64::from(bounds.x0)) as usize;
	let row = (i64::from(y) - i64::from(bounds.y0)) as usize;
	(row * width as usize + col) * 4
}

fn generate(bounds: Bounds, mut f: impl FnMut(i32, i32) -> Pixel) -> Option<Pixmap> {
	let mut pixels = bounds.pixmap()?;
	let coords = (bounds.y0..bounds.y1).flat_map(|y| (bounds.x0..bounds.x1).map(move |x| (x, y)));
	for (output, (x, y)) in pixels
		.data_mut()
		.as_chunks_mut::<4>()
		.0
		.iter_mut()
		.zip(coords)
	{
		output.copy_from_slice(&f(x, y));
	}
	Some(pixels)
}

fn copy_view(bounds: Bounds, source: View<'_>, shift: [i64; 2]) -> Option<Pixmap> {
	let mut output = bounds.pixmap()?;
	let overlap = bounds.intersect(source.available.translated(shift));
	if let Some(pixels) = source.pixels.filter(|_| !overlap.is_empty()) {
		let out_width = output.width();
		let len = (overlap.x1 - overlap.x0) as usize * 4;
		let sx = (i64::from(overlap.x0) - shift[0]) as i32;
		for y in overlap.y0..overlap.y1 {
			let sy = (i64::from(y) - shift[1]) as i32;
			let src = pixel_index(source.bitmap, pixels.width(), sx, sy);
			let dst = pixel_index(bounds, out_width, overlap.x0, y);
			let out = &mut output.data_mut()[dst..dst + len];
			let src = &pixels.data()[src..src + len];
			if source.alpha_only {
				for (dst, src) in out
					.as_chunks_mut::<4>()
					.0
					.iter_mut()
					.zip(src.as_chunks::<4>().0)
				{
					dst[3] = src[3];
				}
			} else {
				out.copy_from_slice(src);
			}
		}
	}
	Some(output)
}

fn paint(
	output: &mut Pixmap,
	bounds: Bounds,
	source: View<'_>,
	blend_mode: BlendMode,
) -> Option<()> {
	let overlap = bounds.intersect(source.available);
	if overlap.is_empty() {
		return Some(());
	}
	// PixmapRef has no row-strided views. Only materialize a cropped copy when
	// the destination would expose clipped source pixels or needs alpha alone.
	let cropped;
	let (pixels, bitmap) = if source.alpha_only || bounds.intersect(source.bitmap) != overlap {
		cropped = copy_view(overlap, source, [0; 2])?;
		(cropped.as_ref(), overlap)
	} else {
		(source.pixels?, source.bitmap)
	};
	let paint = PixmapPaint { blend_mode, ..PixmapPaint::default() };
	output.draw_pixmap(
		bitmap.x0 - bounds.x0,
		bitmap.y0 - bounds.y0,
		pixels,
		&paint,
		Transform::identity(),
		None,
	);
	Some(())
}

struct TransferTables {
	srgb_to_linear: [u8; 256],
	linear_to_srgb: [u8; 256],
}

static TABLES: LazyLock<TransferTables> = LazyLock::new(|| TransferTables {
	srgb_to_linear: std::array::from_fn(|i| {
		let x = i as f32 / 255.0;
		byte(if x <= 0.04045 {
			x / 12.92
		} else {
			((x + 0.055) / 1.055).powf(2.4)
		})
	}),
	linear_to_srgb: std::array::from_fn(|i| {
		let x = i as f32 / 255.0;
		byte(if x <= 0.003_130_8 {
			x * 12.92
		} else {
			1.055 * x.powf(1.0 / 2.4) - 0.055
		})
	}),
});

fn byte(value: f32) -> u8 {
	(value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn mul_byte(a: u8, b: u8) -> u8 {
	((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

fn straight_byte(value: u8, a: u8) -> usize {
	if a == 0 {
		0
	} else {
		((usize::from(value) * 255 + usize::from(a) / 2) / usize::from(a)).min(255)
	}
}

fn convert(pixels: &mut Pixmap, to: ColorInterpolation) {
	let lut = match to {
		LinearRGB => &TABLES.srgb_to_linear,
		SRGB => &TABLES.linear_to_srgb,
	};
	for pixel in pixels.data_mut().as_chunks_mut::<4>().0 {
		let a = pixel[3];
		if a != 0 {
			for c in &mut pixel[..3] {
				*c = mul_byte(lut[straight_byte(*c, a)], a);
			}
		}
	}
}

fn in_space(color: Rgb8, space: ColorInterpolation) -> [u8; 3] {
	match space {
		SRGB => color.0,
		LinearRGB => color.0.map(|x| TABLES.srgb_to_linear[usize::from(x)]),
	}
}

fn premul(pixel: [f32; 4]) -> Pixel {
	let [r, g, b, a] = pixel;
	let a = byte(a);
	[byte(r).min(a), byte(g).min(a), byte(b).min(a), a]
}

fn from_straight([r, g, b, a]: [f32; 4]) -> Pixel {
	let a = a.clamp(0.0, 1.0);
	premul([r.clamp(0.0, 1.0) * a, g.clamp(0.0, 1.0) * a, b.clamp(0.0, 1.0) * a, a])
}

fn straight([r, g, b, a]: Pixel) -> [f32; 4] {
	let a_float = f32::from(a);
	if a == 0 {
		[0.0; 4]
	} else {
		[f32::from(r) / a_float, f32::from(g) / a_float, f32::from(b) / a_float, a_float / 255.0]
	}
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
	a + (b - a) * t
}

fn channel([r, g, b, a]: Pixel, channel: ColorChannel) -> f32 {
	let c = match channel {
		ColorChannel::R => r,
		ColorChannel::G => g,
		ColorChannel::B => b,
		ColorChannel::A => return f32::from(a) / 255.0,
	};
	if a == 0 {
		0.0
	} else {
		f32::from(c) / f32::from(a)
	}
}

fn offset(bounds: Bounds, source: View<'_>, [dx, dy]: [f64; 2]) -> Option<Pixmap> {
	if dx.fract() == 0.0 && dy.fract() == 0.0 {
		copy_view(bounds, source, [dx as i64, dy as i64])
	} else {
		generate(bounds, |x, y| source.sample(f64::from(x) - dx, f64::from(y) - dy))
	}
}

fn drop_shadow(
	bounds: Bounds,
	region: Bounds,
	source: View<'_>,
	[dx, dy]: [f64; 2],
	sigma: [f32; 2],
	[r, g, b]: [u8; 3],
	opacity: f32,
) -> Option<Pixmap> {
	let opacity = byte(opacity);
	if opacity == 0 || !dx.is_finite() || !dy.is_finite() {
		return copy_view(bounds, source, [0; 2]);
	}
	let shadow_bounds = Bounds {
		x0: (f64::from(bounds.x0) - dx).floor() as i32,
		y0: (f64::from(bounds.y0) - dy).floor() as i32,
		x1: (f64::from(bounds.x1) - dx).ceil() as i32,
		y1: (f64::from(bounds.y1) - dy).ceil() as i32,
	}
	.intersect(region);
	let no_blur = blur_sigma(sigma) == [0.0; 2];
	let blurred = if no_blur || source.available.is_empty() || shadow_bounds.is_empty() {
		None
	} else {
		Some(gaussian(shadow_bounds, region, source.alpha_only(), sigma)?)
	};
	let shadow = if no_blur {
		source.alpha_only()
	} else if let Some(pixels) = &blurred {
		View::new(pixels.as_ref(), shadow_bounds, shadow_bounds)
	} else {
		View::default()
	};
	generate(bounds, |x, y| {
		let fg = source.get(x, y);
		let a = mul_byte(shadow.sample(f64::from(x) - dx, f64::from(y) - dy)[3], opacity);
		let bg = [mul_byte(r, a), mul_byte(g, a), mul_byte(b, a), a];
		std::array::from_fn(|i| fg[i].saturating_add(mul_byte(bg[i], 255 - fg[3])))
	})
}

fn color_matrix(bounds: Bounds, source: View<'_>, kind: &ColorMatrixKind) -> Option<Pixmap> {
	let m = match *kind {
		ColorMatrixKind::Matrix(m) => m,
		ColorMatrixKind::Saturate(s) => [
			0.213 + 0.787 * s,
			0.715 - 0.715 * s,
			0.072 - 0.072 * s,
			0.0,
			0.0,
			0.213 - 0.213 * s,
			0.715 + 0.285 * s,
			0.072 - 0.072 * s,
			0.0,
			0.0,
			0.213 - 0.213 * s,
			0.715 - 0.715 * s,
			0.072 + 0.928 * s,
			0.0,
			0.0,
			0.0,
			0.0,
			0.0,
			1.0,
			0.0,
		],
		ColorMatrixKind::HueRotate(degrees) => {
			let (s, c) = degrees.to_radians().sin_cos();
			[
				0.213 + 0.787 * c - 0.213 * s,
				0.715 - 0.715 * c - 0.715 * s,
				0.072 - 0.072 * c + 0.928 * s,
				0.0,
				0.0,
				0.213 - 0.213 * c + 0.143 * s,
				0.715 + 0.285 * c + 0.140 * s,
				0.072 - 0.072 * c - 0.283 * s,
				0.0,
				0.0,
				0.213 - 0.213 * c - 0.787 * s,
				0.715 - 0.715 * c + 0.715 * s,
				0.072 + 0.928 * c + 0.072 * s,
				0.0,
				0.0,
				0.0,
				0.0,
				0.0,
				1.0,
				0.0,
			]
		},
		ColorMatrixKind::LuminanceToAlpha => [
			0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.2125, 0.7154,
			0.0721, 0.0, 0.0,
		],
	};
	generate(bounds, |x, y| {
		let [r, g, b, a] = straight(source.get(x, y));
		from_straight(std::array::from_fn(|i| {
			let j = 5 * i;
			m[j] * r + m[j + 1] * g + m[j + 2] * b + m[j + 3] * a + m[j + 4]
		}))
	})
}

fn transfer(bounds: Bounds, source: View<'_>, functions: [&TransferFunction; 4]) -> Option<Pixmap> {
	let luts = functions.map(|func| {
		std::array::from_fn::<u8, 256, _>(|i| {
			let x = i as f32 / 255.0;
			byte(match func {
				TransferFunction::Identity => x,
				TransferFunction::Table(table) => match table.as_slice() {
					[] => x,
					[v] => *v,
					_ => {
						let position = f64::from(x) * (table.len() - 1) as f64;
						let index = (position as usize).min(table.len() - 2);
						lerp(table[index], table[index + 1], (position - index as f64) as f32)
					},
				},
				TransferFunction::Discrete(table) => {
					if table.is_empty() {
						x
					} else {
						table[((i as u128 * table.len() as u128 / 255) as usize).min(table.len() - 1)]
					}
				},
				TransferFunction::Linear { slope, intercept } => slope * x + intercept,
				TransferFunction::Gamma { amplitude, exponent, offset } => {
					amplitude * x.powf(*exponent) + offset
				},
			})
		})
	});
	generate(bounds, |x, y| {
		let [r, g, b, a] = source.get(x, y);
		let alpha = luts[3][usize::from(a)];
		[
			mul_byte(luts[0][straight_byte(r, a)], alpha),
			mul_byte(luts[1][straight_byte(g, a)], alpha),
			mul_byte(luts[2][straight_byte(b, a)], alpha),
			alpha,
		]
	})
}

fn composite(
	bounds: Bounds,
	foreground: View<'_>,
	backdrop: View<'_>,
	operator: CompositeOperator,
) -> Option<Pixmap> {
	generate(bounds, |x, y| {
		let src = foreground.get(x, y).map(|p| f32::from(p) / 255.0);
		let dst = backdrop.get(x, y).map(|p| f32::from(p) / 255.0);
		let (sa, da) = (src[3], dst[3]);
		let (s, d) = match operator {
			CompositeOperator::Over => (1.0, 1.0 - sa),
			CompositeOperator::In => (da, 0.0),
			CompositeOperator::Out => (1.0 - da, 0.0),
			CompositeOperator::Atop => (da, 1.0 - sa),
			CompositeOperator::Xor => (1.0 - da, 1.0 - sa),
			CompositeOperator::Lighter => (1.0, 1.0),
			CompositeOperator::Arithmetic { k1, k2, k3, k4 } => {
				return premul(std::array::from_fn(|i| {
					k1 * src[i] * dst[i] + k2 * src[i] + k3 * dst[i] + k4
				}));
			},
		};
		premul(std::array::from_fn(|i| s * src[i] + d * dst[i]))
	})
}

fn tile(bounds: Bounds, input: View<'_>) -> Option<Pixmap> {
	let Bounds { x0, y0, x1, y1 } = input.region;
	if input.available.is_empty() {
		return bounds.pixmap();
	}
	generate(bounds, |x, y| {
		let wrap = |v, lo, hi| {
			(i64::from(lo) + (i64::from(v) - i64::from(lo)).rem_euclid(i64::from(hi) - i64::from(lo)))
				as i32
		};
		input.get(wrap(x, x0, x1), wrap(y, y0, y1))
	})
}

#[derive(Clone, Copy)]
enum Axis {
	X,
	Y,
}

impl Axis {
	const fn span(self, b: Bounds) -> std::ops::Range<i32> {
		match self {
			Self::X => b.x0..b.x1,
			Self::Y => b.y0..b.y1,
		}
	}

	fn lines(self, target: Bounds, source: Bounds) -> std::ops::Range<i32> {
		let across = match self {
			Self::X => Self::Y,
			Self::Y => Self::X,
		};
		let (target, source) = (across.span(target), across.span(source));
		target.start.max(source.start)..target.end.min(source.end)
	}

	const fn point(self, along: i32, across: i32) -> (i32, i32) {
		match self {
			Self::X => (along, across),
			Self::Y => (across, along),
		}
	}

	fn read(self, source: View<'_>, along: i32, across: i32) -> Pixel {
		let (x, y) = self.point(along, across);
		source.get(x, y)
	}

	fn write(self, bounds: Bounds, output: &mut Pixmap, along: i32, across: i32, pixel: Pixel) {
		let (x, y) = self.point(along, across);
		let i = pixel_index(bounds, output.width(), x, y);
		output.data_mut()[i..i + 4].copy_from_slice(&pixel);
	}
}

const fn horizontal_bounds(bounds: Bounds, source: View<'_>) -> Bounds {
	Bounds { y0: source.available.y0, y1: source.available.y1, ..bounds }
}

fn blur_sigma(sigma: [f32; 2]) -> [f32; 2] {
	sigma.map(|s| if s >= 0.05 { s } else { 0.0 })
}

fn gaussian(bounds: Bounds, region: Bounds, source: View<'_>, sigma: [f32; 2]) -> Option<Pixmap> {
	let sigma = blur_sigma(sigma);
	if source.available.is_empty() || sigma == [0.0; 2] {
		return copy_view(bounds, source, [0; 2]);
	}
	let radii = uses_box_blur(sigma).then(|| sigma.map(box_radii));
	let work = if let Some(radii) = radii {
		box_working_bounds(bounds, region, source.available, radii)
	} else {
		// IIR has no finite reach on active axes but never crosses rows or
		// columns on inactive axes.
		let mut work = region;
		if sigma[0] == 0.0 {
			work.x0 = work.x0.max(bounds.x0).max(source.available.x0);
			work.x1 = work.x1.min(bounds.x1).min(source.available.x1);
		}
		if sigma[1] == 0.0 {
			work.y0 = work.y0.max(bounds.y0).max(source.available.y0);
			work.y1 = work.y1.min(bounds.y1).min(source.available.y1);
		}
		work
	};
	if work.intersect(bounds).is_empty() || work.intersect(source.available).is_empty() {
		return bounds.pixmap();
	}
	let mut pixels = copy_view(work, source, [0; 2])?;
	if let Some([horizontal, vertical]) = radii {
		if horizontal != [0; 5] || vertical != [0; 5] {
			let mut scratch = work.pixmap()?;
			let stride = pixels.width() as usize;
			let mut column_sums = if vertical == [0; 5] {
				Vec::new()
			} else {
				vec![[0; 4]; stride]
			};
			for (rx, ry) in horizontal.into_iter().zip(vertical) {
				if ry != 0 {
					let input = pixels.data().as_chunks::<4>().0;
					let output = scratch.data_mut().as_chunks_mut::<4>().0;
					box_columns(input, output, &mut column_sums, ry);
					std::mem::swap(&mut pixels, &mut scratch);
				}
				if rx != 0 {
					let input = pixels.data().as_chunks::<4>().0;
					let output = scratch.data_mut().as_chunks_mut::<4>().0;
					for (input, output) in input
						.chunks_exact(stride)
						.zip(output.chunks_exact_mut(stride))
					{
						box_row(input, output, rx);
					}
					std::mem::swap(&mut pixels, &mut scratch);
				}
			}
		}
	} else {
		iir_blur(&mut pixels, sigma, source.alpha_only);
	}
	if work == bounds {
		Some(pixels)
	} else {
		copy_view(bounds, View::new(pixels.as_ref(), work, work), [0; 2])
	}
}

fn box_working_bounds(
	output: Bounds,
	region: Bounds,
	available: Bounds,
	radii: [[usize; 5]; 2],
) -> Bounds {
	let [x, y] = radii.map(|r| i32::try_from(r.into_iter().sum::<usize>()).unwrap_or(i32::MAX));
	let outset = |b: Bounds| Bounds {
		x0: b.x0.saturating_sub(x),
		y0: b.y0.saturating_sub(y),
		x1: b.x1.saturating_add(x),
		y1: b.y1.saturating_add(y),
	};
	// Keep the full transparent halo through which intermediate passes can
	// propagate, but omit pixels unreachable from either input or output.
	region
		.intersect(outset(output))
		.intersect(outset(available.intersect(region)))
}

fn uses_box_blur([sx, sy]: [f32; 2]) -> bool {
	sx >= 2.0 || sy >= 2.0
}

// resvg uses five centered boxes, distributing the variance between the two
// odd widths nearest the ideal width.
fn box_radii(sigma: f32) -> [usize; 5] {
	if sigma == 0.0 {
		return [0; 5];
	}
	let variance = 12.0 * sigma * sigma;
	let lower = ((variance / 5.0).sqrt() + 1.0).floor() as i32;
	let lower = (lower - 1) | 1;
	let w = lower as f32;
	let lower_count =
		((variance - 5.0 * w * w - 20.0 * w - 15.0) / (-4.0 * w - 4.0)).round() as usize;
	let radius = (lower as usize - 1) / 2;
	std::array::from_fn(|i| radius + usize::from(i >= lower_count))
}

#[inline]
fn box_pixel(sum: [i32; 4], reciprocal: f32) -> Pixel {
	// The bias has ULP 1 and zero low mantissa bits. Adding it rounds
	// ties to even; the low byte then holds the rounded value (0..=255).
	let sum = Vec4::from_array(sum.map(|v| v as f32));
	(sum * reciprocal + Vec4::splat(12_582_912.0))
		.to_array()
		.map(|v| v.to_bits() as u8)
}

#[inline]
fn box_row(input: &[Pixel], output: &mut [Pixel], radius: usize) {
	let reciprocal = 1.0 / (2 * radius + 1) as f32;
	let mut sum = [0; 4];
	for pixel in input.iter().take(radius) {
		for (sum, byte) in sum.iter_mut().zip(pixel) {
			*sum += i32::from(*byte);
		}
	}
	let transparent = [0; 4];
	let incoming = input
		.iter()
		.skip(radius)
		.chain(std::iter::repeat(&transparent));
	let outgoing = std::iter::repeat_n(&transparent, radius + 1).chain(input);
	for ((dst, add), sub) in output.iter_mut().zip(incoming).zip(outgoing) {
		for i in 0..4 {
			sum[i] += i32::from(add[i]) - i32::from(sub[i]);
		}
		*dst = box_pixel(sum, reciprocal);
	}
}

fn box_columns(input: &[Pixel], output: &mut [Pixel], sums: &mut [[i32; 4]], radius: usize) {
	let stride = sums.len();
	let reciprocal = 1.0 / (2 * radius + 1) as f32;
	sums.fill([0; 4]);
	for row in input.chunks_exact(stride).take(radius) {
		for (sum, pixel) in sums.iter_mut().zip(row) {
			for i in 0..4 {
				sum[i] += i32::from(pixel[i]);
			}
		}
	}
	let height = input.len() / stride;
	for (y, output) in output.chunks_exact_mut(stride).enumerate() {
		let add = y + radius;
		let sub = y.checked_sub(radius + 1);
		let incoming = (add < height).then(|| &input[add * stride..][..stride]);
		let outgoing = sub.map(|sub| &input[sub * stride..][..stride]);
		for (x, (dst, sum)) in output.iter_mut().zip(sums.iter_mut()).enumerate() {
			let add = incoming.map_or([0; 4], |row| row[x]);
			let sub = outgoing.map_or([0; 4], |row| row[x]);
			for i in 0..4 {
				sum[i] += i32::from(add[i]) - i32::from(sub[i]);
			}
			*dst = box_pixel(*sum, reciprocal);
		}
	}
}

const IIR_STEPS: i32 = 4;

fn iir_coefficients(sigma: f32) -> (f64, f64) {
	if sigma == 0.0 {
		return (1.0, 1.0);
	}
	let sigma = f64::from(sigma);
	let lambda = sigma * sigma / (2.0 * f64::from(IIR_STEPS));
	let nu = (1.0 + 2.0 * lambda - (1.0 + 4.0 * lambda).sqrt()) / (2.0 * lambda);
	(lambda, nu)
}

fn iir_blur(pixels: &mut Pixmap, [sx, sy]: [f32; 2], alpha_only: bool) {
	let width = pixels.width() as usize;
	let (lx, nx) = iir_coefficients(sx);
	let (ly, ny) = iir_coefficients(sy);
	let scale = ((nx * ny).sqrt() / (lx * ly).sqrt()).powi(2 * IIR_STEPS);
	let pixels = pixels.data_mut().as_chunks_mut::<4>().0;
	let mut plane = vec![0.0; pixels.len()];
	for channel in (if alpha_only { 3 } else { 0 })..4 {
		for (value, pixel) in plane.iter_mut().zip(pixels.iter()) {
			*value = f64::from(pixel[channel]) / 255.0;
		}
		if sx > 0.0 {
			for row in plane.chunks_exact_mut(width) {
				for _ in 0..IIR_STEPS {
					for x in 1..width {
						row[x] += nx * row[x - 1];
					}
					for x in (1..width).rev() {
						row[x - 1] += nx * row[x];
					}
				}
			}
		}
		if sy > 0.0 {
			let height = plane.len() / width;
			for _ in 0..IIR_STEPS {
				for y in 1..height {
					let (prev, row) = plane.split_at_mut(y * width);
					for (dst, src) in row[..width].iter_mut().zip(&prev[prev.len() - width..]) {
						*dst += ny * src;
					}
				}
				for y in (1..height).rev() {
					let (row, next) = plane.split_at_mut(y * width);
					let start = row.len() - width;
					for (dst, src) in row[start..].iter_mut().zip(&next[..width]) {
						*dst += ny * src;
					}
				}
			}
		}
		for (pixel, value) in pixels.iter_mut().zip(&plane) {
			pixel[channel] = ((*value * scale) * 255.0) as u8;
		}
	}
}

fn morphology(
	bounds: Bounds,
	source: View<'_>,
	operator: MorphologyOperator,
	radius: [f64; 2],
) -> Option<Pixmap> {
	let [rx, ry] = radius.map(|r| r.round().min(f64::from(u32::MAX)) as i64);
	match (rx, ry) {
		(0, 0) => copy_view(bounds, source, [0; 2]),
		(_, 0) => morphology_axis(bounds, source, Axis::X, rx, operator),
		(0, _) => morphology_axis(bounds, source, Axis::Y, ry, operator),
		(..) => {
			let rows = horizontal_bounds(bounds, source);
			let horizontal = morphology_axis(rows, source, Axis::X, rx, operator)?;
			morphology_axis(bounds, View::new(horizontal.as_ref(), rows, rows), Axis::Y, ry, operator)
		},
	}
}

fn morphology_axis(
	bounds: Bounds,
	source: View<'_>,
	axis: Axis,
	radius: i64,
	operator: MorphologyOperator,
) -> Option<Pixmap> {
	let mut output = bounds.pixmap()?;
	let input = axis.span(source.available);
	let output_span = axis.span(bounds);
	let lines = axis.lines(bounds, source.available);
	let (start, end) = (i64::from(input.start), i64::from(input.end));
	let erode = operator == MorphologyOperator::Erode;
	let mut queues: [VecDeque<(i64, u8)>; 4] = std::array::from_fn(|_| VecDeque::new());
	for line in lines {
		queues.iter_mut().for_each(VecDeque::clear);
		let mut next = start.max(i64::from(output_span.start) - radius);
		for pos in output_span.clone() {
			let lo = i64::from(pos) - radius;
			let hi = i64::from(pos) + radius + 1;
			if erode && (lo < start || hi > end) {
				continue;
			}
			for queue in &mut queues {
				while queue.front().is_some_and(|&(i, _)| i < lo) {
					queue.pop_front();
				}
			}
			next = next.max(lo);
			while next < hi.min(end) {
				let p = axis.read(source, next as i32, line);
				for (queue, value) in queues.iter_mut().zip(p) {
					while queue
						.back()
						.is_some_and(|&(_, v)| if erode { v >= value } else { v <= value })
					{
						queue.pop_back();
					}
					queue.push_back((next, value));
				}
				next += 1;
			}
			let pixel = std::array::from_fn(|i| queues[i].front().map_or(0, |&(_, value)| value));
			axis.write(bounds, &mut output, pos, line, pixel);
		}
	}
	Some(output)
}

fn convolve(
	bounds: Bounds,
	source: View<'_>,
	kernel: &[f32],
	[cols, rows]: [u32; 2],
	[target_x, target_y]: [u32; 2],
	divisor: f32,
	bias: f32,
	edge_mode: EdgeMode,
	preserve_alpha: bool,
) -> Option<Pixmap> {
	let (cols, rows) = (cols as usize, rows as usize);
	if cols == 0
		|| rows == 0
		|| cols.checked_mul(rows) != Some(kernel.len())
		|| target_x as usize >= cols
		|| target_y as usize >= rows
	{
		return bounds.pixmap();
	}
	let divisor = if divisor == 0.0 {
		let sum = kernel.iter().copied().map(f64::from).sum::<f64>() as f32;
		if sum == 0.0 || !sum.is_finite() {
			1.0
		} else {
			sum
		}
	} else {
		divisor
	};
	let edge = |v: i64, lo: i32, hi: i32| {
		let (lo, hi) = (i64::from(lo), i64::from(hi));
		if hi <= lo {
			return None;
		}
		match edge_mode {
			EdgeMode::None => (lo..hi).contains(&v).then_some(v as i32),
			EdgeMode::Duplicate => Some(v.clamp(lo, hi - 1) as i32),
			EdgeMode::Wrap => Some((lo + (v - lo).rem_euclid(hi - lo)) as i32),
			EdgeMode::Mirror => {
				let width = hi - lo;
				let pos = (v - lo).rem_euclid(2 * width);
				Some((lo + pos.min(2 * width - 1 - pos)) as i32)
			},
		}
	};
	let region = source.region;
	generate(bounds, |x, y| {
		let (x0, y0) = (i64::from(x) - i64::from(target_x), i64::from(y) - i64::from(target_y));
		let mut sum = [0.0; 4];
		for (j, row) in kernel.rchunks_exact(cols).enumerate() {
			let Some(y) = edge(y0 + j as i64, region.y0, region.y1) else {
				continue;
			};
			for (i, &weight) in row.iter().rev().enumerate() {
				if weight == 0.0 {
					continue;
				}
				let Some(x) = edge(x0 + i as i64, region.x0, region.x1) else {
					continue;
				};
				let p = source.get(x, y);
				let p = if preserve_alpha {
					straight(p)
				} else {
					p.map(|v| f32::from(v) / 255.0)
				};
				for (out, v) in sum.iter_mut().zip(p) {
					*out += v * weight;
				}
			}
		}
		let alpha = if preserve_alpha {
			f32::from(source.get(x, y)[3]) / 255.0
		} else {
			sum[3] / divisor + bias
		};
		let [r, g, b, _] = sum.map(|v| v / divisor + bias * alpha);
		if preserve_alpha {
			from_straight([r, g, b, alpha])
		} else {
			premul([r, g, b, alpha])
		}
	})
}

fn render_image(
	bounds: Bounds,
	viewport: Rect,
	scale: Vec2,
	aspect: PreserveAspectRatio,
	rendering: ImageRendering,
	data: &FilterImageKind,
	render_group: &GroupRenderer<'_>,
) -> Option<Pixmap> {
	let mut pixels = bounds.pixmap()?;
	let (device_x, device_y) = (f64::from(scale.x), f64::from(scale.y));
	let (x, y, w, h) =
		(f64::from(viewport.x), f64::from(viewport.y), f64::from(viewport.w), f64::from(viewport.h));
	let image = match data {
		FilterImageKind::Image(image) => image,
		FilterImageKind::Use(group) => {
			// A referenced SVG element is rendered like <use>, not stretched to
			// the image viewport according to its ink bounds.
			let transform = Transform::from_row(
				scale.x,
				0.0,
				0.0,
				scale.y,
				(x * device_x - f64::from(bounds.x0)) as f32,
				(y * device_y - f64::from(bounds.y0)) as f32,
			);
			render_group(group, transform, &mut pixels.as_mut());
			return Some(pixels);
		},
	};
	let [width, height] = match image {
		ImageKind::Raster(image) => image.size().map(f64::from),
		ImageKind::Svg(tree) => {
			let size = tree.size();
			[f64::from(size.w), f64::from(size.h)]
		},
	};
	if !(width > 0.0 && height > 0.0) {
		return Some(pixels);
	}
	let mut sx = w / width;
	let mut sy = h / height;
	let (mut tx, mut ty) = (x, y);
	if aspect.align != Align::None {
		let s = if aspect.slice { sx.max(sy) } else { sx.min(sy) };
		let ax = match aspect.align {
			Align::XMinYMin | Align::XMinYMid | Align::XMinYMax => 0.0,
			Align::XMaxYMin | Align::XMaxYMid | Align::XMaxYMax => 1.0,
			_ => 0.5,
		};
		let ay = match aspect.align {
			Align::XMinYMin | Align::XMidYMin | Align::XMaxYMin => 0.0,
			Align::XMinYMax | Align::XMidYMax | Align::XMaxYMax => 1.0,
			_ => 0.5,
		};
		tx += (w - width * s) * ax;
		ty += (h - height * s) * ay;
		sx = s;
		sy = s;
	}
	let transform = Transform::from_row(
		(sx * device_x) as f32,
		0.0,
		0.0,
		(sy * device_y) as f32,
		(tx * device_x - f64::from(bounds.x0)) as f32,
		(ty * device_y - f64::from(bounds.y0)) as f32,
	);
	if ![transform.sx, transform.sy, transform.tx, transform.ty]
		.into_iter()
		.all(f32::is_finite)
	{
		return Some(pixels);
	}
	match image {
		ImageKind::Raster(raster) => {
			if let Some(bitmap) = raster.pixels()
				&& let Some(image) =
					PixmapRef::from_bytes(cast_slice(&bitmap.data), bitmap.width, bitmap.height)
			{
				let quality = match rendering {
					ImageRendering::OptimizeQuality | ImageRendering::Smooth => FilterQuality::Bilinear,
					ImageRendering::HighQuality => FilterQuality::Bicubic,
					ImageRendering::OptimizeSpeed
					| ImageRendering::CrispEdges
					| ImageRendering::Pixelated => FilterQuality::Nearest,
				};
				let paint = PixmapPaint { quality, ..PixmapPaint::default() };
				pixels.draw_pixmap(0, 0, image, &paint, transform, None);
			}
		},
		ImageKind::Svg(tree) => {
			render_group(tree.root(), transform, &mut pixels.as_mut());
		},
	}
	Some(pixels)
}

fn lighting(
	bounds: Bounds,
	filter_region: Bounds,
	source: View<'_>,
	scale: Vec2,
	surface: f32,
	constant: f32,
	exponent: Option<f32>,
	color: [u8; 3],
	light: LightSource,
) -> Option<Pixmap> {
	let kernel = Lighting {
		surface,
		constant,
		color: color.map(lighting_alpha),
		flat: lighting_normal(surface, [0.0; 2]),
	};
	if constant == 0.0 || color == [0; 3] {
		return fill_lighting(
			bounds,
			if exponent.is_some() {
				[0; 4]
			} else {
				[0, 0, 0, 255]
			},
		);
	}
	if exponent == Some(0.0) && !matches!(light, LightSource::Spot { .. }) {
		return fill_lighting(bounds, kernel.unfocused(1.0));
	}

	// Positions are in absolute coordinates in the scaled local raster. The
	// filter region's origin cancels when subtracting the surface position.
	match light {
		LightSource::Distant { azimuth, elevation } => {
			let (sa, ca) = azimuth.to_radians().sin_cos();
			let (se, ce) = elevation.to_radians().sin_cos();
			let light = Vec3::new(ca * ce, sa * ce, se);
			let flat = surface == 0.0 || source.available.is_empty();
			match exponent {
				None => {
					let shade = |normal: Vec3| kernel.diffuse(normal.dot(light).max(0.0), 1.0);
					if flat {
						return fill_lighting(bounds, shade(kernel.flat));
					}
					render_lighting(bounds, filter_region, source, |_, _, _, gradient| {
						shade(kernel.normal(gradient))
					})
				},
				Some(exponent) => {
					let half = (light + Vec3::Z).normalize_or_zero();
					let cutoff = kernel.specular_cutoff(exponent);
					let shade = |normal: Vec3| kernel.specular(normal.dot(half), exponent, cutoff, 1.0);
					if flat {
						return fill_lighting(bounds, shade(kernel.flat));
					}
					render_lighting(bounds, filter_region, source, |_, _, _, gradient| {
						shade(kernel.normal(gradient))
					})
				},
			}
		},
		LightSource::Point { x, y, z } => {
			let sz = scale.x.hypot(scale.y) / std::f32::consts::SQRT_2;
			let origin = Vec3::new(x * scale.x, y * scale.y, z * sz);
			kernel.positional(bounds, filter_region, source, origin, exponent, |_| 1.0)
		},
		LightSource::Spot {
			x,
			y,
			z,
			points_at_x,
			points_at_y,
			points_at_z,
			specular_exponent,
			limiting_cone_angle,
		} => {
			let sz = scale.x.hypot(scale.y) / std::f32::consts::SQRT_2;
			let origin = Vec3::new(x * scale.x, y * scale.y, z * sz);
			let target = Vec3::new(points_at_x * scale.x, points_at_y * scale.y, points_at_z * sz);
			let direction = (target - origin).normalize_or_zero();
			let cutoff = limiting_cone_angle.map_or(0.0, |a| a.to_radians().cos());
			kernel.positional(bounds, filter_region, source, origin, exponent, |light| {
				let cos = -light.dot(direction);
				if cos > 0.0 && cos >= cutoff {
					lighting_pow(cos.min(1.0), specular_exponent)
				} else {
					0.0
				}
			})
		},
	}
}

// Use the original rounded division, not a multiply by the rounded reciprocal.
const LIGHTING_ALPHA: [f32; 256] = {
	let mut values = [0.0; 256];
	let mut i = 0;
	while i < values.len() {
		values[i] = i as f32 / 255.0;
		i += 1;
	}
	values
};

#[inline]
fn lighting_alpha(alpha: u8) -> f32 {
	LIGHTING_ALPHA[usize::from(alpha)]
}

#[inline]
fn lighting_pow(base: f32, exponent: f32) -> f32 {
	// Other integer powers can round differently from a chain of products.
	if exponent == 1.0 {
		base
	} else {
		base.powf(exponent)
	}
}

#[inline]
fn lighting_normal(surface: f32, [dx, dy]: [f32; 2]) -> Vec3 {
	let (nx, ny) = (-surface * dx, -surface * dy);
	// The last term of the squared length is 1, so a positive reciprocal
	// is necessarily finite. Keep Vec3's add order and reciprocal scaling.
	let reciprocal = 1.0 / (nx * nx + ny * ny + 1.0).sqrt();
	if reciprocal > 0.0 {
		Vec3::new(nx * reciprocal, ny * reciprocal, reciprocal)
	} else {
		Vec3::ZERO
	}
}

fn lighting_pixel<const SPECULAR: bool>([r, g, b]: [u8; 3]) -> Pixel {
	[r, g, b, if SPECULAR { r.max(g).max(b) } else { 255 }]
}

fn fill_lighting(bounds: Bounds, pixel: Pixel) -> Option<Pixmap> {
	let mut pixels = bounds.pixmap()?;
	if pixel != [0; 4] {
		pixels.data_mut().as_chunks_mut::<4>().0.fill(pixel);
	}
	Some(pixels)
}

struct Lighting {
	surface:  f32,
	constant: f32,
	color:    [f32; 3],
	flat:     Vec3,
}

impl Lighting {
	#[inline]
	fn normal(&self, gradient: [f32; 2]) -> Vec3 {
		if gradient == [0.0; 2] {
			self.flat
		} else {
			lighting_normal(self.surface, gradient)
		}
	}

	#[inline]
	fn diffuse(&self, factor: f32, attenuation: f32) -> Pixel {
		lighting_pixel::<false>(
			self
				.color
				.map(|v| byte(v * factor * self.constant * attenuation)),
		)
	}

	const fn specular_cutoff(&self, exponent: f32) -> f32 {
		// (15/16)^16 < 1/2, so the sharp highlight below this dot
		// cuts off below a quarter byte even at constant 64.
		if exponent >= 256.0 && self.constant <= 64.0 {
			0.9375
		} else {
			0.0
		}
	}

	#[inline]
	fn specular(&self, dot: f32, exponent: f32, cutoff: f32, attenuation: f32) -> Pixel {
		let cutoff = if attenuation > 1.0 { 0.0 } else { cutoff };
		if dot > cutoff {
			let factor = lighting_pow(dot.min(1.0), exponent);
			lighting_pixel::<true>(
				self
					.color
					.map(|v| byte(v * factor * self.constant * attenuation)),
			)
		} else {
			[0; 4]
		}
	}

	#[inline]
	fn unfocused(&self, attenuation: f32) -> Pixel {
		// pow(x, 0) is 1 even when the surface faces away from the light.
		// Limit the intensity before tinting to preserve the light's hue.
		lighting_pixel::<true>(
			self
				.color
				.map(|v| byte(v * self.constant.min(1.0) * attenuation)),
		)
	}

	fn positional(
		&self,
		bounds: Bounds,
		filter_region: Bounds,
		source: View<'_>,
		origin: Vec3,
		exponent: Option<f32>,
		attenuation: impl Fn(Vec3) -> f32,
	) -> Option<Pixmap> {
		let direction = |x: i32, y: i32, alpha: f32| {
			let position = Vec3::new(x as f32, y as f32, alpha * self.surface);
			(origin - position).normalize_or_zero()
		};
		match exponent {
			None => render_lighting(bounds, filter_region, source, |x, y, alpha, gradient| {
				let light = direction(x, y, alpha);
				let attenuation = attenuation(light);
				if attenuation == 0.0 {
					return [0, 0, 0, 255];
				}
				self.diffuse(self.normal(gradient).dot(light).max(0.0), attenuation)
			}),
			Some(0.0) => generate(bounds, |x, y| {
				let light = direction(x, y, lighting_alpha(source.get(x, y)[3]));
				self.unfocused(attenuation(light))
			}),
			Some(exponent) => {
				let cutoff = self.specular_cutoff(exponent);
				render_lighting(bounds, filter_region, source, |x, y, alpha, gradient| {
					let light = direction(x, y, alpha);
					let attenuation = attenuation(light);
					if attenuation == 0.0 || light == Vec3::ZERO {
						return [0; 4];
					}
					let half = (light + Vec3::Z).normalize_or_zero();
					self.specular(self.normal(gradient).dot(half), exponent, cutoff, attenuation)
				})
			},
		}
	}
}

const fn lighting_inset(bounds: Bounds) -> Bounds {
	Bounds {
		x0: bounds.x0.saturating_add(1),
		y0: bounds.y0.saturating_add(1),
		x1: bounds.x1.saturating_sub(1),
		y1: bounds.y1.saturating_sub(1),
	}
}

struct LightingColumn {
	alpha: [f32; 3],
	dy:    f32,
}

impl LightingColumn {
	#[inline]
	fn new(top: Pixel, middle: Pixel, bottom: Pixel) -> Self {
		let alpha = [top[3], middle[3], bottom[3]].map(lighting_alpha);
		Self { dy: alpha[2] - alpha[0], alpha }
	}
}

fn render_lighting<F: FnMut(i32, i32, f32, [f32; 2]) -> Pixel>(
	bounds: Bounds,
	filter_region: Bounds,
	source: View<'_>,
	mut shade: F,
) -> Option<Pixmap> {
	let mut pixels = bounds.pixmap()?;
	let width = pixels.width() as usize;
	let interior = bounds
		.intersect(lighting_inset(filter_region))
		.intersect(lighting_inset(source.available));
	let rows = pixels
		.data_mut()
		.as_chunks_mut::<4>()
		.0
		.chunks_exact_mut(width);
	let alpha = |x, y| lighting_alpha(source.get(x, y)[3]);
	let border = |shade: &mut F, row: &mut [Pixel], x0, y| {
		for (i, pixel) in row.iter_mut().enumerate() {
			let x = x0 + i as i32;
			*pixel = shade(x, y, alpha(x, y), lighting_edge(filter_region, x, y, alpha));
		}
	};
	if let Some(input) = source.pixels.filter(|_| !interior.is_empty()) {
		let stride = input.width() as usize;
		let input = input.data().as_chunks::<4>().0;
		let start = pixel_index(source.bitmap, stride as u32, interior.x0 - 1, interior.y0 - 1) / 4;
		let col = (interior.x0 - bounds.x0) as usize;
		let len = (interior.x1 - interior.x0) as usize;
		for (y, row) in (bounds.y0..bounds.y1).zip(rows) {
			if !(interior.y0..interior.y1).contains(&y) {
				border(&mut shade, row, bounds.x0, y);
				continue;
			}
			let (left, row) = row.split_at_mut(col);
			let (middle, right) = row.split_at_mut(len);
			border(&mut shade, left, bounds.x0, y);
			border(&mut shade, right, interior.x1, y);

			let first = start + (y - interior.y0) as usize * stride;
			let [top, center, bottom] =
				[first, first + stride, first + 2 * stride].map(|i| &input[i..i + len + 2]);
			let mut left = LightingColumn::new(top[0], center[0], bottom[0]);
			let mut mid = LightingColumn::new(top[1], center[1], bottom[1]);
			let incoming = top[2..].iter().zip(&center[2..]).zip(&bottom[2..]);
			for ((x, out), ((t, c), b)) in (interior.x0..interior.x1).zip(middle).zip(incoming) {
				let right = LightingColumn::new(*t, *c, *b);
				let [tl, ml, bl] = left.alpha;
				let [tr, mr, br] = right.alpha;
				// Don't combine the Sobel sums in integer space: each
				// difference was taken after rounding alpha to f32.
				let gx = (tr - tl) + 2.0 * (mr - ml) + (br - bl);
				let gy = left.dy + 2.0 * mid.dy + right.dy;
				*out = shade(x, y, mid.alpha[1], [2.0 * gx / 8.0, 2.0 * gy / 8.0]);
				left = mid;
				mid = right;
			}
		}
	} else {
		for (y, row) in (bounds.y0..bounds.y1).zip(rows) {
			border(&mut shade, row, bounds.x0, y);
		}
	}
	Some(pixels)
}

fn lighting_edge(region: Bounds, x: i32, y: i32, alpha: impl Fn(i32, i32) -> f32) -> [f32; 2] {
	let left = if x > region.x0 { x - 1 } else { x };
	let right = if x < region.x1 - 1 { x + 1 } else { x };
	let top = if y > region.y0 { y - 1 } else { y };
	let bottom = if y < region.y1 - 1 { y + 1 } else { y };
	// At an edge, SVG's Sobel kernels omit the missing smoothing
	// taps and use a one-sided difference along the affected axis.
	let mut gx = 0.0;
	let mut gy = 0.0;
	for row in top..=bottom {
		gx += (if row == y { 2.0 } else { 1.0 }) * (alpha(right, row) - alpha(left, row));
	}
	for col in left..=right {
		gy += (if col == x { 2.0 } else { 1.0 }) * (alpha(col, bottom) - alpha(col, top));
	}
	[
		2.0 * gx / ((bottom - top + 2) * (right - left).max(1)) as f32,
		2.0 * gy / ((right - left + 2) * (bottom - top).max(1)) as f32,
	]
}

const LATTICE: usize = 256;
const TABLE_SIZE: usize = 2 * LATTICE + 2;
const PERLIN_OFFSET: i64 = 4096;

struct Noise {
	lattice:   [usize; TABLE_SIZE],
	/// One table per channel, on the heap: together they are 32 KiB.
	gradients: Box<[[[f64; 2]; TABLE_SIZE]]>,
}

impl Noise {
	fn new(seed: i32) -> Self {
		let mut state = Self::setup_seed(seed);
		let mut next = || {
			state = Self::random(state);
			state as usize
		};

		// Generate every channel's gradients before shuffling the shared
		// selector.
		let mut gradients = vec![[[0.0; 2]; TABLE_SIZE]; 4].into_boxed_slice();
		for channel in &mut gradients {
			for gradient in &mut channel[..LATTICE] {
				let mut coord = || ((next() % (2 * LATTICE)) as f64 - LATTICE as f64) / LATTICE as f64;
				let (x, y) = (coord(), coord());
				let length = (x * x + y * y).sqrt();
				*gradient = [x / length, y / length];
			}
		}
		let mut lattice = std::array::from_fn(|i| i & (LATTICE - 1));
		for i in (1..LATTICE).rev() {
			lattice.swap(i, next() % LATTICE);
		}
		for i in 0..LATTICE + 2 {
			lattice[LATTICE + i] = lattice[i];
			for channel in &mut gradients {
				channel[LATTICE + i] = channel[i];
			}
		}
		Self { lattice, gradients }
	}

	const fn setup_seed(seed: i32) -> i32 {
		const MAX_SEED: i32 = 2_147_483_646;
		if seed <= 0 {
			-(seed % MAX_SEED) + 1
		} else if seed > MAX_SEED {
			MAX_SEED
		} else {
			seed
		}
	}

	const fn random(seed: i32) -> i32 {
		let next = 16_807 * (seed % 127_773) - 2_836 * (seed / 127_773);
		if next <= 0 {
			next + 2_147_483_647
		} else {
			next
		}
	}

	fn sum(
		&self,
		mut axes: [NoiseAxis; 2],
		point: [f64; 2],
		octaves: u32,
		fractal: bool,
	) -> [f64; 4] {
		for (axis, coordinate) in axes.iter_mut().zip(point) {
			axis.value *= coordinate;
		}
		let mut sum = [0.0; 4];
		let mut amplitude = 1.0;
		for _ in 0..octaves {
			for (out, sample) in sum.iter_mut().zip(self.at(axes[0], axes[1])) {
				*out += amplitude * if fractal { sample } else { sample.abs() };
			}
			amplitude *= 0.5;
			for axis in &mut axes {
				axis.next_octave();
			}
		}
		sum
	}

	fn at(&self, x: NoiseAxis, y: NoiseAxis) -> [f64; 4] {
		let (x0, x1, dx) = x.lattice();
		let (y0, y1, dy) = y.lattice();
		let ix0 = self.lattice[x0];
		let ix1 = self.lattice[x1];
		let index = |x, y| self.lattice[x + y];
		let indices = [index(ix0, y0), index(ix1, y0), index(ix0, y1), index(ix1, y1)];
		let fade = |t| t * t * (3.0 - 2.0 * t);
		let tx = fade(dx);
		let ty = fade(dy);
		std::array::from_fn(|channel| {
			let g = &self.gradients[channel];
			let dot = |i: usize, x, y| {
				let [gx, gy] = g[i];
				gx * x + gy * y
			};
			let a = dot(indices[0], dx, dy);
			let b = dot(indices[1], dx - 1.0, dy);
			let c = dot(indices[2], dx, dy - 1.0);
			let d = dot(indices[3], dx - 1.0, dy - 1.0);
			let top = a + (b - a) * tx;
			let bottom = c + (d - c) * tx;
			top + (bottom - top) * ty
		})
	}
}

#[derive(Clone, Copy)]
struct NoiseAxis {
	value:  f64,
	period: i64,
	wrap:   i64,
}

impl NoiseAxis {
	fn for_primitive(frequency: [f32; 2], size: [f32; 2], stitch: bool) -> [Self; 2] {
		// As on the GPU, stitch in whole user units, or not at all if an axis is
		// empty.
		let tile = stitch
			.then(|| size.map(|extent| extent as u32))
			.filter(|tile| !tile.contains(&0));
		std::array::from_fn(|i| {
			Self::new(f64::from(frequency[i]), tile.map(|size| f64::from(size[i])))
		})
	}

	fn new(mut frequency: f64, tile: Option<f64>) -> Self {
		let Some(extent) = tile else {
			return Self { value: frequency, period: 0, wrap: 0 };
		};
		if frequency != 0.0 {
			let low = (extent * frequency).floor() / extent;
			let high = (extent * frequency).ceil() / extent;
			frequency = if low != 0.0 && frequency / low < high / frequency {
				low
			} else {
				high
			};
		}
		let period = (extent * frequency + 0.5) as i64;
		let wrap = PERLIN_OFFSET.wrapping_add(period);
		Self { value: frequency, period, wrap }
	}

	fn lattice(self) -> (usize, usize, f64) {
		const MASK: i64 = LATTICE as i64 - 1;
		let p = self.value + PERLIN_OFFSET as f64;
		let cell = p.trunc();
		let low = cell as i64;
		let high = low.wrapping_add(1);
		let index = |i: i64| {
			// Compare before masking so the stitched seam uses the first cell
			// again.
			let i = if self.period != 0 && i >= self.wrap {
				i.wrapping_sub(self.period)
			} else {
				i
			};
			(i & MASK) as usize
		};
		(index(low), index(high), p - cell)
	}

	fn next_octave(&mut self) {
		self.value *= 2.0;
		self.period = self.period.wrapping_mul(2);
		self.wrap = self.wrap.wrapping_mul(2).wrapping_sub(PERLIN_OFFSET);
	}
}

fn turbulence(
	bounds: Bounds,
	rect: Rect,
	device_scale: Vec2,
	frequency: [f32; 2],
	octaves: u32,
	seed: i32,
	stitch: bool,
	kind: TurbulenceKind,
) -> Option<Pixmap> {
	let template = NoiseAxis::for_primitive(frequency, [rect.w, rect.h], stitch);
	let fractal = kind == TurbulenceKind::FractalNoise;
	if octaves == 0 || template.iter().all(|axis| axis.value == 0.0) {
		return if fractal {
			generate(bounds, |_, _| [64, 64, 64, 128])
		} else {
			bounds.pixmap()
		};
	}
	let noise = Noise::new(seed);
	let [inv_x, inv_y] = [f64::from(device_scale.x).recip(), f64::from(device_scale.y).recip()];
	// Later octaves are below f64 precision even before quantization.
	let octaves = octaves.min(54);
	generate(bounds, |x, y| {
		let point = [f64::from(x) * inv_x, f64::from(y) * inv_y];
		let [r, g, b, a] = noise.sum(template, point, octaves, fractal).map(|s| {
			let scaled = s * 255.0;
			let straight = if fractal {
				f64::midpoint(scaled, 255.0)
			} else {
				scaled
			};
			((straight as f32).clamp(0.0, 255.0) + 0.5) as u8
		});
		[mul_byte(r, a), mul_byte(g, a), mul_byte(b, a), a]
	})
}

#[cfg(test)]
mod tests {
	use stencil_svg::{Color, ImageHrefResolver, Options, Pixels, Tree};

	use super::*;
	use crate::{RasterOptions, rasterize};

	fn svg_pixels(source: &str, options: &Options<'_>) -> Pixels {
		let tree = Tree::from_str(source, options).unwrap();
		rasterize(&tree, &RasterOptions::default()).unwrap()
	}

	fn pixel(pixels: &Pixels, x: u32, y: u32) -> Pixel {
		pixels.data[(y * pixels.width + x) as usize].0
	}

	#[test]
	fn valid_empty_and_missing_url_filters_have_different_results() {
		for url in ["#missing", "other.svg#f"] {
			let pixels = svg_pixels(
				&format!(
					r#"<svg width="12" height="4">
						<defs><filter id="empty"/></defs>
						<rect x="1" y="1" width="3" height="2" fill="red"
							filter="url(#empty)"/>
						<rect x="7" y="1" width="3" height="2" fill="red"
							filter="grayscale(1) url({url})"/>
					</svg>"#
				),
				&Options::default(),
			);
			assert_eq!(pixel(&pixels, 2, 1), [0; 4]);
			assert_eq!(pixel(&pixels, 8, 1), [255, 0, 0, 255], "{url}");
		}
	}

	#[test]
	fn local_fe_image_uses_authored_geometry_without_fitting_its_bounds() {
		let pixels = svg_pixels(
			r##"<svg width="12" height="8">
				<defs>
					<rect id="stamp" width="4" height="4" fill="red"/>
					<filter id="f" filterUnits="userSpaceOnUse" x="4" y="2" width="6" height="4">
						<feImage href="#stamp" x="2" y="1" width="10" height="6"
							preserveAspectRatio="none"/>
					</filter>
				</defs>
				<rect width="12" height="8" filter="url(#f)"/>
			</svg>"##,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 4, 2), [255, 0, 0, 255]);
		assert_eq!(pixel(&pixels, 5, 4), [255, 0, 0, 255]);
		for (x, y) in [(3, 2), (4, 1), (6, 2), (5, 5)] {
			assert_eq!(pixel(&pixels, x, y), [0; 4], "{x}, {y}");
		}
	}

	#[test]
	fn local_fe_image_uses_primitive_bounding_box_units() {
		let pixels = svg_pixels(
			r##"<svg width="12" height="8">
				<defs><rect id="stamp" width=".25" height=".5" fill="red"/></defs>
				<filter id="f" filterUnits="userSpaceOnUse" primitiveUnits="objectBoundingBox"
					x="0" y="0" width="12" height="8">
					<feImage href="#stamp" x=".25" y=".25" width=".75" height=".75"/>
				</filter>
				<rect x="4" width="8" height="8" filter="url(#f)"/>
			</svg>"##,
			&Options::default(),
		);
		for (x, y) in [(6, 2), (7, 5)] {
			assert_eq!(pixel(&pixels, x, y), [255, 0, 0, 255], "{x}, {y}");
		}
		for (x, y) in [(5, 2), (8, 2), (6, 6)] {
			assert_eq!(pixel(&pixels, x, y), [0; 4], "{x}, {y}");
		}
	}

	#[test]
	fn external_fe_image_fits_its_intrinsic_size_before_clipping() {
		let options = Options {
			image_href_resolver: ImageHrefResolver {
				resolve_string: Box::new(|href, options| {
					(href == "art.svg").then(|| {
						ImageKind::Svg(Box::new(
							Tree::from_str(
								r#"<svg width="2" height="1"><rect width="2" height="1" fill="red"/></svg>"#,
								options,
							)
							.unwrap(),
						))
					})
				}),
				..ImageHrefResolver::default()
			},
			..Options::default()
		};
		let pixels = svg_pixels(
			r#"<svg width="8" height="8">
				<filter id="f" filterUnits="userSpaceOnUse" x="2" y="0" width="6" height="8">
					<feImage href="art.svg" x="0" y="0" width="8" height="8"/>
				</filter>
				<rect width="8" height="8" filter="url(#f)"/>
			</svg>"#,
			&options,
		);
		assert_eq!(pixel(&pixels, 2, 2), [255, 0, 0, 255]);
		assert_eq!(pixel(&pixels, 7, 5), [255, 0, 0, 255]);
		for (x, y) in [(1, 2), (2, 1), (2, 6)] {
			assert_eq!(pixel(&pixels, x, y), [0; 4], "{x}, {y}");
		}
	}

	#[test]
	fn unavailable_and_self_referenced_images_produce_transparent_named_results() {
		for href in ["#target", "#missing", "unavailable.svg"] {
			let pixels = svg_pixels(
				&format!(
					r#"<svg width="8" height="8">
						<filter id="f">
							<feImage href="{href}" result="image"/>
							<feOffset in="image"/>
						</filter>
						<rect id="target" width="8" height="8" fill="red" filter="url(#f)"/>
					</svg>"#
				),
				&Options::default(),
			);
			assert_eq!(pixel(&pixels, 4, 4), [0; 4], "{href}");
		}
	}

	fn primitive(rect: Rect, kind: FilterKind) -> FilterPrimitive {
		FilterPrimitive { rect, color_interpolation: SRGB, result: String::new(), kind }
	}

	fn filter(rect: Rect, primitives: Vec<FilterPrimitive>) -> Arc<Filter> {
		Arc::new(Filter { id: String::new(), rect, primitives })
	}

	fn row(pixels: &[Pixel]) -> Pixmap {
		let mut row = Pixmap::new(pixels.len() as u32, 1).unwrap();
		for (out, pixel) in row.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
			out.copy_from_slice(pixel);
		}
		row
	}

	fn execute(source: &Pixmap, kind: FilterKind) -> Pixmap {
		let rect = Rect::new(0.0, 0.0, source.width() as f32, source.height() as f32);
		apply_filters(
			&[filter(rect, vec![primitive(rect, kind)])],
			source,
			[0; 2],
			Vec2::ONE,
			None,
			Rgb8::BLACK,
			&|_, _, _| {},
		)
		.unwrap()
		.0
	}

	#[test]
	fn iir_impulse_is_symmetric_and_preserves_energy_within_rounding() {
		let mut source = [[0; 4]; 31];
		source[15] = [255; 4];
		let result = execute(&row(&source), FilterKind::GaussianBlur {
			input:     FilterInput::SourceGraphic,
			std_dev_x: 1.0,
			std_dev_y: 0.0,
		});
		let alpha: Vec<_> = result.data().iter().skip(3).step_by(4).copied().collect();
		assert!(alpha[..15].iter().eq(alpha[16..].iter().rev()));
		let energy: u32 = alpha.iter().copied().map(u32::from).sum();
		assert!((248..=255).contains(&energy));
	}

	#[test]
	fn reference_box_blur_starts_at_two_on_either_axis() {
		let below = f32::from_bits(2.0_f32.to_bits() - 1);
		let above = f32::from_bits(2.0_f32.to_bits() + 1);
		assert!(!uses_box_blur([below, below]));
		assert!(uses_box_blur([2.0, 0.0]));
		assert!(uses_box_blur([0.0, above]));
		assert_eq!(box_radii(2.0), [1; 5]);
	}

	#[test]
	fn box_pass_spreads_an_impulse_evenly_across_its_width() {
		let clear = [0; 4];
		let mut input = [clear; 7];
		input[3] = [255, 0, 0, 255];
		for (radius, value) in [(1, 85), (2, 51)] {
			let mut horizontal = [clear; 7];
			let mut vertical = [clear; 7];
			box_row(&input, &mut horizontal, radius);
			box_columns(&input, &mut vertical, &mut [[0; 4]], radius);
			let mut expected = [clear; 7];
			expected[3 - radius..=3 + radius].fill([value, 0, 0, value]);
			assert_eq!(horizontal, expected);
			assert_eq!(vertical, expected);
			assert_eq!(horizontal.iter().map(|p| u32::from(p[3])).sum::<u32>(), 255);
		}
	}

	#[test]
	fn zero_deviation_does_not_spread_impulse_on_that_axis() {
		let mut source = Pixmap::new(13, 13).unwrap();
		source.data_mut()[(6 * 13 + 6) * 4..][..4].fill(255);
		for sigma in [1.0, 2.0] {
			for [sx, sy] in [[sigma, 0.0], [0.0, sigma]] {
				let result = execute(&source, FilterKind::GaussianBlur {
					input:     FilterInput::SourceGraphic,
					std_dev_x: sx,
					std_dev_y: sy,
				});
				let alpha = |x: usize, y: usize| result.data()[(y * 13 + x) * 4 + 3];
				assert_eq!(alpha(5, 6) > 0, sx > 0.0);
				assert_eq!(alpha(6, 5) > 0, sy > 0.0);
				for y in 0..13 {
					for x in 0..13 {
						if (sx == 0.0 && x != 6) || (sy == 0.0 && y != 6) {
							assert_eq!(alpha(x, y), 0);
						}
					}
				}
			}
		}
	}

	#[test]
	fn box_working_area_keeps_only_the_five_pass_halo() {
		let output = Bounds::with_size([5, 5], 200, 200);
		let huge = Bounds::with_size([-500, -500], 1000, 1000);
		let work = box_working_bounds(output, huge, huge, [box_radii(2.0); 2]);
		assert_eq!([work.x0, work.y0, work.x1, work.y1], [0, 0, 210, 210]);
	}

	#[test]
	fn huge_filter_region_blurs_like_a_canvas_sized_region() {
		let mut source = Pixmap::new(21, 21).unwrap();
		source.data_mut()[(10 * 21 + 10) * 4..][..4].fill(255);
		let canvas = Rect::new(0.0, 0.0, 21.0, 21.0);
		let visible = Rect::new(5.0, 5.0, 11.0, 11.0);
		for sigma in [1.0, 2.0] {
			let run = |region| {
				let blur = primitive(region, FilterKind::GaussianBlur {
					input:     FilterInput::SourceGraphic,
					std_dev_x: sigma,
					std_dev_y: sigma,
				});
				let (result, origin) = apply_filters(
					&[filter(region, vec![blur])],
					&source,
					[0; 2],
					Vec2::ONE,
					Some(visible),
					Rgb8::BLACK,
					&|_, _, _| {},
				)
				.unwrap();
				assert_eq!(origin, [5, 5]);
				assert_eq!((result.width(), result.height()), (11, 11));
				assert!(result.data()[(5 * 11 + 5) * 4 + 3] > 0);
				result
			};
			assert_eq!(run(Rect::new(-5000.0, -5000.0, 10000.0, 10000.0)).data(), run(canvas).data(),);
		}
	}

	#[test]
	fn matrix_operations_use_straight_color_and_premultiply_the_result() {
		let source = row(&[[128, 0, 0, 128], [64, 0, 0, 128]]);
		let run = |kind| {
			execute(&source, FilterKind::ColorMatrix { input: FilterInput::SourceGraphic, kind })
		};
		assert_eq!(run(ColorMatrixKind::LuminanceToAlpha).data(), &[0, 0, 0, 54, 0, 0, 0, 27]);
		assert_eq!(run(ColorMatrixKind::Saturate(0.0)).data(), &[27, 27, 27, 128, 14, 14, 14, 128]);
		let swap_and_fade = [
			0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
			0.5, 0.0,
		];
		assert_eq!(run(ColorMatrixKind::Matrix(swap_and_fade)).data(), &[0, 0, 64, 64, 0, 0, 32, 64]);
	}

	#[test]
	fn flood_and_scaled_offsets_preserve_clipping_and_chained_origin() {
		let rect = Rect::new(-2.0, 1.0, 6.0, 2.0);
		let flood = primitive(Rect::new(-1.0, 1.0, 1.0, 1.0), FilterKind::Flood {
			color:   Color::Rgb(Rgb8::new(200, 100, 0)),
			opacity: 0.5,
		});
		let shift = |input, dx| primitive(rect, FilterKind::Offset { input, dx, dy: 0.0 });
		let filters = [
			filter(rect, vec![flood, shift(FilterInput::Reference(String::new()), 1.0)]),
			filter(rect, vec![shift(FilterInput::SourceGraphic, -0.5)]),
		];
		let (result, origin) = apply_filters(
			&filters,
			&row(&[[0; 4]]),
			[0; 2],
			Vec2::new(2.0, 1.0),
			None,
			Rgb8::BLACK,
			&|_, _, _| {},
		)
		.unwrap();
		assert_eq!(origin, [-4, 1]);
		let mut expected = [[0; 4]; 24];
		expected[3..5].fill([100, 50, 0, 128]);
		assert_eq!(result.data(), expected.as_flattened());
	}

	#[test]
	fn color_interpolation_converts_named_inputs_and_the_final_output() {
		let rect = Rect::new(0.0, 0.0, 1.0, 1.0);
		let mut flood = primitive(rect, FilterKind::Flood {
			color:   Color::Rgb(Rgb8::new(128, 0, 0)),
			opacity: 1.0,
		});
		flood.result = "red".to_owned();
		let mut linear = primitive(rect, FilterKind::ColorMatrix {
			input: FilterInput::Reference("red".to_owned()),
			kind:  ColorMatrixKind::Matrix([
				0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
				0.0, 1.0, 0.0,
			]),
		});
		linear.color_interpolation = LinearRGB;
		let result = apply_filters(
			&[filter(rect, vec![flood, linear])],
			&row(&[[0; 4]]),
			[0; 2],
			Vec2::ONE,
			None,
			Rgb8::BLACK,
			&|_, _, _| {},
		)
		.unwrap()
		.0;
		assert_eq!(result.data(), &[93, 0, 0, 255]);
	}

	#[test]
	fn drop_shadow_uses_alpha_opacity_and_stays_behind_the_input() {
		let result =
			execute(&row(&[[128, 0, 0, 128], [0, 128, 0, 128], [0; 4]]), FilterKind::DropShadow {
				input:     FilterInput::SourceGraphic,
				dx:        1.0,
				dy:        0.0,
				std_dev_x: 0.0,
				std_dev_y: 0.0,
				color:     Color::Rgb(Rgb8::new(0, 0, 255)),
				opacity:   0.5,
			});
		assert_eq!(result.data(), &[128, 0, 0, 128, 0, 128, 32, 160, 0, 0, 64, 64]);
	}

	#[test]
	fn composite_in_and_arithmetic_operate_on_premultiplied_channels() {
		let rect = Rect::new(0.0, 0.0, 1.0, 1.0);
		let source = row(&[[128, 0, 0, 128]]);
		let run = |operator| {
			let flood = primitive(rect, FilterKind::Flood {
				color:   Color::Rgb(Rgb8::new(0, 0, 255)),
				opacity: 64.0 / 255.0,
			});
			let composite = primitive(rect, FilterKind::Composite {
				operator,
				input1: FilterInput::SourceGraphic,
				input2: FilterInput::Reference(String::new()),
			});
			apply_filters(
				&[filter(rect, vec![flood, composite])],
				&source,
				[0; 2],
				Vec2::ONE,
				None,
				Rgb8::BLACK,
				&|_, _, _| {},
			)
			.unwrap()
			.0
		};
		assert_eq!(run(CompositeOperator::In).data(), &[32, 0, 0, 32]);
		assert_eq!(run(CompositeOperator::Lighter).data(), &[128, 0, 64, 192]);
		assert_eq!(
			run(CompositeOperator::Arithmetic { k1: 0.5, k2: 0.5, k3: 0.5, k4: 16.0 / 255.0 }).data(),
			&[80, 16, 48, 128]
		);
	}

	#[test]
	fn component_transfer_interpolates_straight_rgb_and_updates_alpha() {
		let result = execute(&row(&[[64, 32, 16, 128]]), FilterKind::ComponentTransfer {
			input:  FilterInput::SourceGraphic,
			func_r: TransferFunction::Table(vec![1.0, 0.0]),
			func_g: TransferFunction::Discrete(vec![0.1, 0.9]),
			func_b: TransferFunction::Linear { slope: 2.0, intercept: 0.0 },
			func_a: TransferFunction::Gamma { amplitude: 0.5, exponent: 1.0, offset: 0.0 },
		});
		assert_eq!(result.data(), &[32, 7, 16, 64]);
	}

	#[test]
	fn morphology_grows_and_shrinks_a_two_axis_neighborhood() {
		let mut source = Pixmap::new(5, 5).unwrap();
		source.data_mut()[48..52].copy_from_slice(&[80, 40, 0, 160]);
		let run = |image, operator| {
			execute(image, FilterKind::Morphology {
				input: FilterInput::SourceGraphic,
				operator,
				radius_x: 1.0,
				radius_y: 1.0,
			})
		};
		let grown = run(&source, MorphologyOperator::Dilate);
		let mut expected = [[0; 4]; 25];
		for start in [6, 11, 16] {
			expected[start..start + 3].fill([80, 40, 0, 160]);
		}
		assert_eq!(grown.data(), expected.as_flattened());
		assert_eq!(run(&grown, MorphologyOperator::Erode).data(), source.data());
	}

	#[test]
	fn fractional_morphology_radius_rounds_to_the_nearest_pixel() {
		let clear = [0; 4];
		let red = [255, 0, 0, 255];
		let original = [clear, clear, red, clear, clear];
		let source = row(&original);
		let expanded = [clear, red, red, red, clear];
		for (radius, expected) in [(0.25, original), (0.5, expanded), (1.25, expanded)] {
			let pixels = execute(&source, FilterKind::Morphology {
				input:    FilterInput::SourceGraphic,
				operator: MorphologyOperator::Dilate,
				radius_x: radius,
				radius_y: 0.0,
			});
			assert_eq!(pixels.data(), expected.as_flattened(), "radius {radius}");
		}
	}

	#[test]
	fn zero_or_invalid_morphology_radius_preserves_even_low_intensity_input() {
		for radius in ["0", "", "-2 2", "1 2 3"] {
			let pixels = svg_pixels(
				&format!(
					r##"<svg width="8" height="8">
						<filter id="f"><feMorphology radius="{radius}"/></filter>
						<rect width="8" height="8" fill="#010203" filter="url(#f)"/>
					</svg>"##
				),
				&Options::default(),
			);
			assert_eq!(pixel(&pixels, 4, 4), [1, 2, 3, 255], "{radius}");
		}
	}

	#[test]
	fn flood_and_offsets_do_not_quantize_low_intensity_srgb_via_linear_rgb() {
		let pixels = svg_pixels(
			r##"<svg width="8" height="8">
				<filter id="f" color-interpolation-filters="linearRGB">
					<feFlood flood-color="#010203"/>
					<feOffset dx="1"/>
				</filter>
				<rect width="8" height="8" filter="url(#f)"/>
			</svg>"##,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 4, 4), [1, 2, 3, 255]);
	}

	#[test]
	fn invalid_convolve_result_is_transparent_and_can_feed_later_primitives() {
		let pixels = svg_pixels(
			r#"<svg width="12" height="4">
				<filter id="invalid">
					<feConvolveMatrix order="2" kernelMatrix="1"/>
				</filter>
				<filter id="chain">
					<feConvolveMatrix order="2" kernelMatrix="1" result="invalid"/>
					<feFlood flood-color="lime" result="paint"/>
					<feComposite in="paint" in2="invalid" operator="out"/>
				</filter>
				<rect x="1" y="1" width="3" height="2" fill="red" filter="url(#invalid)"/>
				<rect x="7" y="1" width="3" height="2" fill="red" filter="url(#chain)"/>
			</svg>"#,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 2, 1), [0; 4]);
		assert_eq!(pixel(&pixels, 8, 1), [0, 255, 0, 255]);
	}

	#[test]
	fn convolve_mirrors_pixels_beyond_the_edge_for_large_kernels() {
		let colors = [[100, 0, 0, 255], [0, 150, 0, 255], [0, 0, 200, 255]];
		let pixels = execute(&row(&colors), FilterKind::ConvolveMatrix {
			input:          FilterInput::SourceGraphic,
			order_x:        3,
			order_y:        1,
			kernel:         vec![1.0, 0.0, 0.0],
			divisor:        1.0,
			bias:           0.0,
			target_x:       0,
			target_y:       0,
			edge_mode:      EdgeMode::Mirror,
			preserve_alpha: false,
		});
		assert_eq!(pixels.data(), [colors[2], colors[2], colors[1]].as_flattened());
	}

	#[test]
	fn convolve_preserve_alpha_uses_straight_neighborhood_colors() {
		let source = row(&[[32, 0, 0, 64], [0, 128, 0, 128]]);
		let run = |preserve_alpha| {
			execute(&source, FilterKind::ConvolveMatrix {
				input: FilterInput::SourceGraphic,
				order_x: 2,
				order_y: 1,
				kernel: vec![0.0, 1.0],
				divisor: 1.0,
				bias: 0.0,
				target_x: 1,
				target_y: 0,
				edge_mode: EdgeMode::None,
				preserve_alpha,
			})
		};
		assert_eq!(&run(true).data()[4..8], &[64, 0, 0, 128]);
		assert_eq!(&run(false).data()[4..8], &[32, 0, 0, 64]);
	}

	#[test]
	fn spot_falloff_uses_one_for_a_negative_exponent() {
		let pixels = svg_pixels(
			r#"<svg width="2" height="1">
				<filter id="f" color-interpolation-filters="sRGB">
					<feDiffuseLighting surfaceScale="0">
						<feSpotLight z="1" specularExponent="-1"/>
					</feDiffuseLighting>
				</filter>
				<rect width="2" height="1" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		let [r, g, b, a] = pixel(&pixels, 1, 0);
		assert_eq!((r, g, a), (g, b, 255));
		assert!(r.abs_diff(128) <= 1);
	}

	#[test]
	fn missing_light_is_transparent_not_the_unfiltered_source() {
		let pixels = svg_pixels(
			r#"<svg width="2" height="2">
				<filter id="f"><feDiffuseLighting/></filter>
				<rect width="2" height="2" fill="red" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 1, 1), [0; 4]);
	}

	#[test]
	fn zero_specular_exponent_preserves_the_tint_at_full_strength() {
		let pixels = svg_pixels(
			r#"<svg width="3" height="3">
				<filter id="f" color-interpolation-filters="sRGB">
					<feSpecularLighting lighting-color="seagreen" specularConstant="5" specularExponent="0">
						<feDistantLight elevation="-90"/>
					</feSpecularLighting>
				</filter>
				<rect width="3" height="3" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 1, 1), [46, 139, 87, 139]);
	}

	#[test]
	fn lighting_at_scale_two_matches_the_same_scene_in_raster_coordinates() {
		let tree = Tree::from_str(
			r#"<svg width="12" height="10">
				<filter id="f" filterUnits="userSpaceOnUse" x="1" y="1" width="10" height="8"
					color-interpolation-filters="sRGB">
					<feDiffuseLighting surfaceScale="3">
						<feSpotLight x="5" y="4" z="6" pointsAtX="7" pointsAtY="6" pointsAtZ="1"/>
					</feDiffuseLighting>
				</filter>
				<rect x="3" y="3" width="6" height="4" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		)
		.unwrap();
		let actual = rasterize(&tree, &RasterOptions {
			target: crate::Target::Scale(2.0),
			..RasterOptions::default()
		})
		.unwrap();
		let expected = svg_pixels(
			r#"<svg width="24" height="20">
				<filter id="f" filterUnits="userSpaceOnUse" x="2" y="2" width="20" height="16"
					color-interpolation-filters="sRGB">
					<feDiffuseLighting surfaceScale="3">
						<feSpotLight x="10" y="8" z="12" pointsAtX="14" pointsAtY="12" pointsAtZ="2"/>
					</feDiffuseLighting>
				</filter>
				<rect x="6" y="6" width="12" height="8" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		assert!(pixel(&expected, 10, 8)[0] > 0);
		assert_eq!(actual.data, expected.data);
	}

	#[test]
	fn specialized_lighting_matches_per_pixel_formulas() {
		fn reference(
			bounds: Bounds,
			region: Bounds,
			source: View<'_>,
			scale: Vec2,
			surface: f32,
			constant: f32,
			exponent: Option<f32>,
			color: [u8; 3],
			light: LightSource,
		) -> Pixmap {
			let alpha = |x, y| f32::from(source.get(x, y)[3]) / 255.0;
			let color = color.map(|v| f32::from(v) / 255.0);
			generate(bounds, |x, y| {
				let sz = scale.x.hypot(scale.y) / std::f32::consts::SQRT_2;
				let position = Vec3::new(x as f32, y as f32, alpha(x, y) * surface);
				let (l, attenuation) = match light {
					LightSource::Distant { azimuth, elevation } => {
						let (sa, ca) = azimuth.to_radians().sin_cos();
						let (se, ce) = elevation.to_radians().sin_cos();
						(Vec3::new(ca * ce, sa * ce, se), 1.0)
					},
					LightSource::Point { x, y, z } => {
						let origin = Vec3::new(x * scale.x, y * scale.y, z * sz);
						((origin - position).normalize_or_zero(), 1.0)
					},
					LightSource::Spot {
						x,
						y,
						z,
						points_at_x,
						points_at_y,
						points_at_z,
						specular_exponent,
						limiting_cone_angle,
					} => {
						let origin = Vec3::new(x * scale.x, y * scale.y, z * sz);
						let target =
							Vec3::new(points_at_x * scale.x, points_at_y * scale.y, points_at_z * sz);
						let l = (origin - position).normalize_or_zero();
						let cos = -l.dot((target - origin).normalize_or_zero());
						let cutoff = limiting_cone_angle.map_or(0.0, |a| a.to_radians().cos());
						let attenuation = if cos > 0.0 && cos >= cutoff {
							cos.min(1.0).powf(specular_exponent)
						} else {
							0.0
						};
						(l, attenuation)
					},
				};
				let [r, g, b] = if exponent == Some(0.0) {
					color.map(|v| byte(v * constant.min(1.0) * attenuation))
				} else {
					let left = if x > region.x0 { x - 1 } else { x };
					let right = if x < region.x1 - 1 { x + 1 } else { x };
					let top = if y > region.y0 { y - 1 } else { y };
					let bottom = if y < region.y1 - 1 { y + 1 } else { y };
					let mut gx = 0.0;
					let mut gy = 0.0;
					for row in top..=bottom {
						gx += (if row == y { 2.0 } else { 1.0 }) * (alpha(right, row) - alpha(left, row));
					}
					for col in left..=right {
						gy += (if col == x { 2.0 } else { 1.0 }) * (alpha(col, bottom) - alpha(col, top));
					}
					let dx = 2.0 * gx / ((bottom - top + 2) * (right - left).max(1)) as f32;
					let dy = 2.0 * gy / ((right - left + 2) * (bottom - top).max(1)) as f32;
					let normal = Vec3::new(-surface * dx, -surface * dy, 1.0).normalize_or_zero();
					let factor = if let Some(exponent) = exponent {
						let dot = normal.dot((l + Vec3::Z).normalize_or_zero());
						if dot > 0.0 && l != Vec3::ZERO {
							dot.min(1.0).powf(exponent)
						} else {
							0.0
						}
					} else {
						normal.dot(l).max(0.0)
					};
					color.map(|v| byte(v * factor * constant * attenuation))
				};
				[
					r,
					g,
					b,
					if exponent.is_some() {
						r.max(g).max(b)
					} else {
						255
					},
				]
			})
			.unwrap()
		}

		let lights = [
			LightSource::Distant { azimuth: 125.0, elevation: 25.0 },
			LightSource::Point { x: 0.0, y: 8.0, z: 2.5 },
			LightSource::Spot {
				x:                   -0.5,
				y:                   8.0,
				z:                   4.0,
				points_at_x:         1.0,
				points_at_y:         6.0,
				points_at_z:         0.0,
				specular_exponent:   2.25,
				limiting_cone_angle: Some(36.0),
			},
		];
		let scale = Vec2::new(1.25, 0.75);
		let color = [211, 73, 137];
		for (width, height) in [(7, 6), (2, 5), (5, 1), (1, 1)] {
			let region = Bounds::with_size([-3, 3], width, height);
			let mut pixmap = region.pixmap().unwrap();
			for (i, pixel) in pixmap
				.data_mut()
				.as_chunks_mut::<4>()
				.0
				.iter_mut()
				.enumerate()
			{
				let (x, y) = (i % width as usize, i / width as usize);
				pixel[3] = if (2..=4).contains(&x) && (2..=4).contains(&y) {
					71
				} else {
					(37 * i + 19 * y) as u8
				};
			}
			let clipped = Bounds { x0: region.x0 + 1, y1: region.y1 - 1, ..region };
			for (bounds, source) in [
				(region, View::new(pixmap.as_ref(), region, region)),
				(region, View::new(pixmap.as_ref(), region, clipped).alpha_only()),
				(clipped, View::new(pixmap.as_ref(), region, region)),
			] {
				if bounds.is_empty() {
					continue;
				}
				for light in lights {
					for exponent in [None, Some(0.0), Some(1.0), Some(10.0), Some(256.0)] {
						for surface in [-2.75, 0.0, 3.25] {
							let constant = 5.0;
							let actual = lighting(
								bounds, region, source, scale, surface, constant, exponent, color, light,
							)
							.unwrap();
							let expected = reference(
								bounds, region, source, scale, surface, constant, exponent, color, light,
							);
							assert_eq!(
								actual.data(),
								expected.data(),
								"{width}×{height}, {light:?}, exponent {exponent:?}, surface {surface}",
							);
						}
					}
				}
			}
		}
	}

	#[test]
	fn rotated_diffuse_lighting_covers_the_rect_in_its_local_frame() {
		let pixels = svg_pixels(
			r#"<svg width="36" height="36">
				<filter id="f">
					<feDiffuseLighting><feDistantLight elevation="45"/></feDiffuseLighting>
				</filter>
				<rect x="10" y="12" width="16" height="12"
					transform="rotate(45 18 18)" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		for y in 0..36 {
			for x in 0..36 {
				let (dx, dy) = (x as f32 + 0.5 - 18.0, y as f32 + 0.5 - 18.0);
				let (u, v) = (
					(dx + dy) * std::f32::consts::FRAC_1_SQRT_2,
					(dy - dx) * std::f32::consts::FRAC_1_SQRT_2,
				);
				if u.abs() < 8.0 && v.abs() < 6.0 {
					assert_ne!(pixel(&pixels, x, y)[3], 0, "missing light at ({x}, {y})");
				}
			}
		}
	}

	#[test]
	fn perlin_seed_and_random_sequence_match_svg_reference() {
		for (seed, expected) in [
			(0, 1),
			(1, 1),
			(-1, 2),
			(-20, 21),
			(20, 20),
			(i32::MAX, i32::MAX - 1),
			(i32::MAX - 1, i32::MAX - 1),
			(-i32::MAX, 2),
		] {
			assert_eq!(Noise::setup_seed(seed), expected);
		}
		let mut seed = 1;
		for expected in [16_807, 282_475_249, 1_622_650_073, 984_943_658, 1_144_108_930] {
			seed = Noise::random(seed);
			assert_eq!(seed, expected);
		}
	}

	#[test]
	fn perlin_tables_match_svg_reference() {
		let cases = [
			(0, [190, 142, 200, 122, 63, 159, 188, 173], [240, 190, 142], [
				[0.9959903964832638, -0.08946021525298777],
				[0.18226100971715328, -0.9832501840004322],
				[-0.8298136384319196, -0.5580406127446097],
			]),
			(20, [0, 96, 157, 7, 237, 138, 81, 28], [16, 0, 96], [
				[0.27472112789737807, -0.9615239476408232],
				[0.003921538473484071, 0.9999923107384381],
				[-0.6559562201683535, -0.7547989382759137],
			]),
			(-20, [0, 172, 231, 49, 221, 101, 114, 177], [190, 0, 172], [
				[-0.3608626217264398, 0.932618983422877],
				[-0.7252497186667073, -0.6884859080430493],
				[-0.7884622658209867, -0.6150831288341728],
			]),
		];
		for (seed, head, tail, gradients) in cases {
			let noise = Noise::new(seed);
			assert_eq!(noise.lattice[..8], head);
			assert_eq!([noise.lattice[255], noise.lattice[256], noise.lattice[513]], tail);
			for (actual, expected) in
				[noise.gradients[0][0], noise.gradients[3][255], noise.gradients[1][256]]
					.into_iter()
					.zip(gradients)
			{
				for (a, b) in actual.into_iter().zip(expected) {
					assert!((a - b).abs() < 1e-15, "seed {seed}: {a} != {b}");
				}
			}
		}
	}

	#[test]
	fn perlin_selects_gradients_with_two_lattice_lookups() {
		let mut noise = Noise {
			lattice:   std::array::from_fn(|i| i),
			gradients: vec![[[0.0, 1.0]; TABLE_SIZE]; 4].into_boxed_slice(),
		};
		noise.lattice.swap(1, 3);
		for gradients in &mut noise.gradients {
			gradients[1] = [-1.0, 0.0];
		}
		let x = NoiseAxis::new(0.25, None);
		let y = NoiseAxis::new(0.0, None);
		assert_eq!(noise.at(x, y), [0.1171875; 4]);
	}

	#[test]
	fn turbulence_sums_match_reference_values() {
		let tile = Some([120.0, 120.0]);
		let cases = [
			(0, [75.0, 120.0], [0.05, 0.05], 1, false, None, [
				0.139281561812,
				0.0323145895032,
				0.0172355822885,
				0.105386300493,
			]),
			(0, [130.25, 70.5], [0.05, 0.05], 1, false, None, [
				0.175368852457,
				0.0588252207322,
				0.0357696043706,
				0.0671541387014,
			]),
			(0, [75.0, 120.0], [0.1, 0.1], 1, true, None, [
				-0.0308332875369,
				0.18795011745,
				-0.108484453973,
				0.392661465615,
			]),
			(0, [75.0, 120.0], [0.05, 0.01], 3, false, None, [
				0.297984148813,
				0.276848425672,
				0.332867368351,
				0.365584098324,
			]),
			(20, [75.0, 120.0], [0.05, 0.05], 1, false, None, [
				0.127520780551,
				0.296033333474,
				0.137208637634,
				0.275120267929,
			]),
			(-20, [75.0, 120.0], [0.05, 0.05], 2, true, None, [
				-0.0839579603025,
				0.142476505255,
				-0.028972442287,
				0.276914403214,
			]),
			(0, [75.0, 120.0], [0.03, 0.03], 2, false, tile, [
				0.0154785218173,
				0.017999496937,
				0.195838677605,
				0.309870967251,
			]),
			(0, [159.0, 45.0], [0.03, 0.03], 2, true, tile, [
				0.000762851728914,
				0.218416852003,
				-0.216139409556,
				0.454469699289,
			]),
			(0, [125.0, 155.0], [0.03, 0.03], 1, false, tile, [
				0.0824376261781,
				0.0660270804804,
				0.153674297534,
				0.0408914042614,
			]),
			(0, [41.0, 41.0], [0.03, 0.03], 3, true, tile, [
				-0.0152501486852,
				0.240193416691,
				0.00494548899226,
				0.302056386548,
			]),
			(20, [150.5, 60.25], [0.07, 0.07], 2, false, Some([100.0, 50.0]), [
				0.386990049907,
				0.311080581255,
				0.428641719395,
				0.445261886035,
			]),
			(0, [0.0, 0.0], [0.05, 0.05], 1, false, None, [0.0; 4]),
			(0, [-12.5, 3.75], [0.05, 0.05], 2, true, None, [
				0.0428625035603,
				0.479952172192,
				-0.178538687263,
				-0.278472020199,
			]),
		];
		for (seed, point, frequencies, octaves, fractal, tile, expected) in cases {
			let axes =
				std::array::from_fn(|i| NoiseAxis::new(frequencies[i], tile.map(|size| size[i])));
			let sum = Noise::new(seed).sum(axes, point, octaves, fractal);
			for (a, b) in sum.into_iter().zip(expected) {
				assert!((a - b).abs() < 1e-9, "seed {seed}, point {point:?}: {a} != {b}");
			}
		}
	}

	#[test]
	fn perlin_truncates_negative_cells_and_adjusts_subcell_tiles() {
		assert_eq!(NoiseAxis::new(-4096.25, None).lattice(), (0, 1, -0.25));
		let adjusted = NoiseAxis::new(0.1, Some(8.0));
		assert_eq!((adjusted.value, adjusted.period, adjusted.wrap), (0.125, 1, 4097));

		let mut stitched = NoiseAxis::new(0.03, Some(120.0));
		assert_eq!((stitched.value, stitched.period, stitched.wrap), (1.0 / 30.0, 4, 4100));
		stitched.value = 3.75;
		assert_eq!(stitched.lattice(), (3, 0, 0.75));
		stitched.next_octave();
		assert_eq!((stitched.period, stitched.wrap), (8, 4104));
		assert_eq!(stitched.lattice(), (7, 0, 0.5));
	}

	#[test]
	fn stitch_tile_uses_whole_user_units() {
		let frequency = 0.03_f32;
		let setup = |size| {
			NoiseAxis::for_primitive([frequency; 2], size, true)
				.map(|axis| (axis.value, axis.period, axis.wrap))
		};
		assert_eq!(setup([120.7, 120.2]), setup([120.0, 120.0]));
		assert_eq!(setup([120.7, 0.2]), [(f64::from(frequency), 0, 0); 2]);
	}

	#[test]
	fn stitched_turbulence_repeats_one_tile_later() {
		let noise = Noise::new(0);
		let axes = [NoiseAxis::new(0.03, Some(120.0)); 2];
		assert_eq!(noise.sum(axes, [45.0, 70.0], 3, true), noise.sum(axes, [165.0, 190.0], 3, true));
	}

	#[test]
	fn turbulence_with_no_octaves_or_frequency_returns_the_zero_sum() {
		let bounds = Bounds::with_size([1, 2], 1, 1);
		let rect = Rect::new(1.0, 2.0, 1.0, 1.0);
		for (frequency, octaves) in [([0.25, 0.25], 0), ([0.0, 0.0], 3)] {
			for (kind, expected) in [
				(TurbulenceKind::Turbulence, [0; 4]),
				(TurbulenceKind::FractalNoise, [64, 64, 64, 128]),
			] {
				let pixels =
					turbulence(bounds, rect, Vec2::ONE, frequency, octaves, 0, true, kind).unwrap();
				assert_eq!(pixels.data(), &expected);
			}
		}
	}

	#[test]
	fn turbulence_quantizes_straight_channels_before_premultiplying() {
		let pixels = turbulence(
			Bounds::with_size([75, 120], 1, 1),
			Rect::new(0.0, 0.0, 200.0, 200.0),
			Vec2::ONE,
			[0.1, 0.1],
			1,
			0,
			false,
			TurbulenceKind::FractalNoise,
		)
		.unwrap();
		assert_eq!(pixels.data(), &[87, 105, 80, 178]);
	}

	#[test]
	fn turbulence_samples_integer_device_pixels() {
		let pixels = svg_pixels(
			r#"<svg width="200" height="200">
				<filter id="f"><feTurbulence baseFrequency="0.05 0.05"/></filter>
				<rect x="50" y="50" width="100" height="100" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		for (x, y, alpha) in [(75, 120, 27), (130, 70, 17), (50, 50, 12), (149, 149, 8)] {
			assert_eq!(pixel(&pixels, x, y)[3], alpha, "pixel ({x}, {y})");
		}
		for (x, y) in [(60, 60), (100, 100), (140, 140), (160, 41), (41, 160)] {
			assert_eq!(pixel(&pixels, x, y), [0; 4], "pixel ({x}, {y})");
		}
	}
}
