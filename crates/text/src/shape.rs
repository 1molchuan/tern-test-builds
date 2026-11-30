//! harfrust shaping with a result cache keyed by (text, instance, size,
//! features).

use std::hash::{Hash, Hasher};

use harfrust::{
	Direction, Feature, ShapeOptions, ShapePlan, Tag, UnicodeBuffer, font::FontFuncs, script,
};
use smallvec::SmallVec;
use stencil_hash::HashMap;

use crate::{backend::Advances, fonts::FontSystem};

/// Shaping flag: enable `tnum` (`font-variant-numeric: tabular-nums`).
pub const TABULAR_NUMS: u8 = 1;
/// Shaping flag: disable optional ligatures (non-zero letter-spacing, like
/// Blink).
pub const NO_LIGATURES: u8 = 2;
/// Shaping flag: shape right to left (an odd bidi level's run); glyphs come
/// out in visual order, their clusters descending.
pub const RIGHT_TO_LEFT: u8 = 4;

/// Entries kept across both cache generations; the current one rotates at half.
const MAX_ENTRIES: usize = 16_384;

/// One shaped glyph in CSS px.
#[derive(Clone, Copy, Debug)]
pub struct ShapedGlyph {
	/// Glyph id.
	pub glyph:    u16,
	/// Byte offset of the glyph's cluster in the shaped text.
	pub cluster:  u32,
	/// Horizontal advance.
	pub advance:  f32,
	/// Horizontal offset from the pen.
	pub x_offset: f32,
	/// Vertical offset from the baseline, y down.
	pub y_offset: f32,
}

/// A cached shaping result.
struct Entry {
	/// Shaped text.
	text:   Box<str>,
	/// Font instance id.
	font:   u32,
	/// Size bits.
	size:   u32,
	/// Feature flags.
	flags:  u8,
	/// Result.
	glyphs: Box<[ShapedGlyph]>,
}

/// Shaping results plus reusable harfrust state.
#[derive(Default)]
pub struct ShapeCache {
	/// Current generation by hash of the key; collisions resolved by comparing
	/// keys.
	entries:  HashMap<u64, SmallVec<[Entry; 1]>>,
	/// Number of entries in `entries`.
	len:      usize,
	/// Previous generation; hits move back into `entries`.
	previous: HashMap<u64, SmallVec<[Entry; 1]>>,
	/// Reused input buffer.
	buffer:   Option<UnicodeBuffer>,
	/// Backend advances by (instance, size bits).
	advances: HashMap<(u32, u32), Advances>,
	/// Shape plans by (instance, script, flags).
	plans:    HashMap<(u32, Option<harfrust::Script>, u8), ShapePlan>,
}

impl ShapeCache {
	/// Adds `entry` to the current generation, retiring it to `previous` at half
	/// capacity.
	fn insert(&mut self, hash: u64, entry: Entry) {
		if self.len >= MAX_ENTRIES / 2 {
			self.previous = std::mem::take(&mut self.entries);
			self.len = 0;
		}
		self.entries.entry(hash).or_default().push(entry);
		self.len += 1;
	}
}

impl FontSystem {
	/// Appends the glyphs of `text` shaped with instance `font` at `size` CSS
	/// px; clusters are byte offsets into `text`.
	pub fn shape(
		&mut self,
		font: u32,
		size: f32,
		flags: u8,
		text: &str,
		out: &mut Vec<ShapedGlyph>,
	) {
		if size.is_nan() || size <= 0.0 {
			// A 0px font (`font-size: 0` hiding a label) is 0 wide. CoreText
			// reads size 0 as "keep the font's own size" (12pt), so shape at
			// 1px for the glyphs and clusters, and take every advance away.
			let start = out.len();
			self.shape(font, 1.0, flags, text, out);
			for glyph in &mut out[start..] {
				glyph.advance = 0.0;
				glyph.x_offset = 0.0;
				glyph.y_offset = 0.0;
			}
			return;
		}
		let hash = {
			let mut hasher = stencil_hash::hasher();
			text.hash(&mut hasher);
			font.hash(&mut hasher);
			size.to_bits().hash(&mut hasher);
			flags.hash(&mut hasher);
			hasher.finish()
		};
		let matches = |e: &Entry| {
			e.font == font && e.size == size.to_bits() && e.flags == flags && &*e.text == text
		};
		if let Some(entry) = self
			.shaping
			.entries
			.get(&hash)
			.and_then(|entries| entries.iter().find(|e| matches(e)))
		{
			out.extend_from_slice(&entry.glyphs);
			return;
		}
		if let Some(entries) = self.shaping.previous.get_mut(&hash)
			&& let Some(at) = entries.iter().position(matches)
		{
			let entry = entries.swap_remove(at);
			if entries.is_empty() {
				self.shaping.previous.remove(&hash);
			}
			out.extend_from_slice(&entry.glyphs);
			self.shaping.insert(hash, entry);
			return;
		}
		let start = out.len();
		self.shape_uncached(font, size, flags, text, out);
		self.shaping.insert(hash, Entry {
			text: text.into(),
			font,
			size: size.to_bits(),
			flags,
			glyphs: out[start..].into(),
		});
	}

	/// Runs harfrust for [`FontSystem::shape`].
	fn shape_uncached(
		&mut self,
		font: u32,
		size: f32,
		flags: u8,
		text: &str,
		out: &mut Vec<ShapedGlyph>,
	) {
		let _span = tracing::trace_span!("shape", id = font, bytes = text.len()).entered();
		let key = (font, size.to_bits());
		let mut advances = self.shaping.advances.remove(&key).or_else(|| {
			let instance = &self.fonts[font as usize];
			Advances::new(&mut self.faces[instance.face as usize], instance, size)
		});
		let instance = &self.fonts[font as usize];
		let face = &self.faces[instance.face as usize];
		let mut funcs = advances
			.as_mut()
			.map(|advances| advances.funcs(face, instance));
		let font_ref = match harfrust::FontRef::from_index(&face.data, face.index) {
			Ok(font_ref) => font_ref,
			Err(error) => {
				// Once per run shaped (results are cached): not a warning.
				tracing::debug!(id = font, error = %error, "cannot parse font for shaping");
				return;
			},
		};
		let shaper = face
			.shaper
			.shaper(&font_ref)
			.instance(Some(&instance.shaper))
			.build();
		let direction = if flags & RIGHT_TO_LEFT != 0 {
			Direction::RightToLeft
		} else {
			Direction::LeftToRight
		};
		let mut buffer = self.shaping.buffer.take().unwrap_or_default();
		buffer.push_str(text);
		buffer.set_direction(direction);
		buffer.guess_segment_properties();
		let script = Some(buffer.script()).filter(|&s| s != script::UNKNOWN);
		let mut features: SmallVec<[Feature; 6]> = SmallVec::new();
		if flags & TABULAR_NUMS != 0 {
			features.push(Feature::new(Tag::new(b"tnum"), 1, ..));
		}
		if flags & NO_LIGATURES != 0 {
			// Blink turns off common, discretionary, historical and contextual
			// ligatures when letter-spacing is non-zero.
			for tag in [b"liga", b"clig", b"dlig", b"hlig", b"calt"] {
				features.push(Feature::new(Tag::new(tag), 0, ..));
			}
		}
		let plan = self
			.shaping
			.plans
			.entry((font, script, flags))
			.or_insert_with(|| ShapePlan::new(&shaper, direction, script, None, &features));
		// Blink shapes at a 16.16 fixed-point scale (GPOS values scale with it)
		// with advances from Skia/CoreText; harfrust's builtin advances would
		// round variation deltas to whole font units.
		let scale = (f64::from(size) * 65536.0).trunc() as i32;
		let options = ShapeOptions::new()
			.plan(Some(&*plan))
			.features(&features)
			.point_size(Some(size))
			.scale(funcs.is_some().then_some(scale))
			.font_funcs(funcs.as_mut().map(|funcs| funcs as &mut dyn FontFuncs));
		let glyphs = shaper.shape(buffer, options);
		let unit = if funcs.is_some() {
			1.0 / 65536.0
		} else {
			f64::from(size) / f64::from(face.upem)
		};
		let px = |value: i32| (f64::from(value) * unit) as f32;
		out.extend(
			glyphs
				.glyph_infos()
				.iter()
				.zip(glyphs.glyph_positions())
				.map(|(info, pos)| ShapedGlyph {
					glyph:    info.glyph_id as u16,
					cluster:  info.cluster,
					advance:  px(pos.x_advance),
					x_offset: px(pos.x_offset),
					y_offset: -px(pos.y_offset),
				}),
		);
		self.shaping.buffer = Some(glyphs.clear());
		if let Some(advances) = advances {
			self.shaping.advances.insert(key, advances);
		}
	}
}
