//! harfrust shaping with a result cache keyed by (text, instance, size,
//! features).

use std::{
	hash::{Hash, Hasher},
	ops::Range,
};

use harfrust::{
	Direction, Feature, ShapeOptions, ShapePlan, Tag, UnicodeBuffer, font::FontFuncs, script,
};
use smallvec::SmallVec;
use stencil_css::values::Ligatures;
use stencil_hash::HashMap;
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};
use unicode_vo::{Orientation, char_orientation};

use crate::{
	backend::Advances,
	fonts::{FontSystem, Kerning, TextStyle},
};

/// Enable `tnum` (`font-variant-numeric: tabular-nums`).
const TABULAR_NUMS: u8 = 1;
/// Shape right to left; glyphs come out in visual order with clusters
/// descending.
const RIGHT_TO_LEFT: u8 = 2;
/// Enable `smcp` (`font-variant-caps: small-caps`).
const SMALL_CAPS: u8 = 4;
/// Use the font's vertical advances, origins and substitutions.
const TOP_TO_BOTTOM: u8 = 8;
/// Read advances and positioning from font tables rather than a platform
/// scaler.
const FONT_UNITS: u8 = 16;
/// Turn off optional pair kerning (`font-kerning: none`).
const NO_KERNING: u8 = 32;
/// Explicitly enable vertical pair kerning (`vkrn`).
const VERTICAL_KERNING: u8 = 64;

/// Resolved OpenType settings and shaper mode, shared by both cache keys.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Shaping {
	flags:     u8,
	ligatures: Ligatures,
}

impl Shaping {
	pub(crate) fn new(style: &TextStyle) -> Self {
		let mut flags = 0;
		if style.tabular_nums {
			flags |= TABULAR_NUMS;
		}
		if style.small_caps {
			flags |= SMALL_CAPS;
		}
		// Nonzero letter-spacing suppresses optional ligatures unless the
		// author explicitly enables the group. Required shaping is untouched.
		let ligatures = if style.letter_spacing == 0.0 {
			style.ligatures
		} else {
			style.ligatures.with_defaults(Ligatures::NONE)
		};
		Self { flags, ligatures }
	}

	pub(crate) fn for_run(mut self, kerning: Kerning, upright: bool, rtl: bool) -> Self {
		self.flags |= match (kerning, upright) {
			(Kerning::None, _) => NO_KERNING,
			(Kerning::Normal, true) => VERTICAL_KERNING,
			_ => 0,
		};
		if rtl {
			self.flags |= RIGHT_TO_LEFT;
		}
		self
	}

	fn upright(mut self) -> Self {
		self.flags = (self.flags & !RIGHT_TO_LEFT) | TOP_TO_BOTTOM | FONT_UNITS;
		self
	}
}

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
	/// OpenType settings and shaper mode.
	mode:   Shaping,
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
	/// Shape plans by (instance, script, shaping mode).
	plans:    HashMap<(u32, Option<harfrust::Script>, Shaping), ShapePlan>,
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
	pub(crate) fn shape(
		&mut self,
		font: u32,
		size: f32,
		mode: Shaping,
		text: &str,
		out: &mut Vec<ShapedGlyph>,
	) {
		if size.is_nan() || size <= 0.0 {
			// A 0px font (`font-size: 0` hiding a label) is 0 wide. CoreText
			// reads size 0 as "keep the font's own size" (12pt), so shape at
			// 1px for the glyphs and clusters, and take every advance away.
			let start = out.len();
			self.shape(font, 1.0, mode, text, out);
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
			mode.hash(&mut hasher);
			hasher.finish()
		};
		let matches = |e: &Entry| {
			e.font == font && e.size == size.to_bits() && e.mode == mode && &*e.text == text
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
		self.shape_with_context(font, size, mode, text, ("", ""), out);
		self.shaping.insert(hash, Entry {
			text: text.into(),
			font,
			size: size.to_bits(),
			mode,
			glyphs: out[start..].into(),
		});
	}

	/// Shapes each range of a single unbroken vector line, in bidi visual
	/// order. The callback receives the style index, font instance, upright
	/// orientation and each glyph, whose cluster indexes the original text.
	/// Rotation and authored positioning can then be applied to entire clusters.
	pub fn shape_vector_line(
		&mut self,
		text: &str,
		spans: &[(Range<usize>, TextStyle)],
		rtl: bool,
		vertical: bool,
		mut glyph: impl FnMut(usize, u32, bool, ShapedGlyph),
	) {
		let mut chain = Vec::new();
		let mut units = Vec::<(Range<usize>, u32, bool)>::new();
		let mut shaped = Vec::new();
		let mut shape_visual_run = |visual: Range<usize>, rtl: bool| {
			let first = spans.partition_point(|(range, ..)| range.end <= visual.start);
			let end = first + spans[first..].partition_point(|(range, ..)| range.start < visual.end);
			let mut shape_span = |group: Range<usize>| {
				let (range, style) = &spans[group.start];
				let start = range.start.max(visual.start);
				let end = spans[group.end - 1].0.end.min(visual.end);
				if start >= end || style.size <= 0.0 || !style.size.is_finite() {
					return;
				}
				self.resolve_chain(style, &mut chain);
				units.clear();
				let mut last = None;
				for (offset, cluster) in xutf::grapheme_indices_str(&text[start..end]) {
					let at = start + offset;
					let end = at + cluster.len();
					let upright = vertical && upright_cluster(cluster, &text[visual.start..at]);
					let matched = self.face_for_cluster(&chain, cluster, style, true);
					let font = match last {
						Some((previous, font)) if previous == matched => font,
						_ => {
							let font = self.instance(matched, style);
							last = Some((matched, font));
							font
						},
					};
					if let Some((range, previous, orientation)) = units.last_mut()
						&& *previous == font
						&& *orientation == upright
					{
						range.end = end;
					} else {
						units.push((at..end, font, upright));
					}
				}
				let shaping = Shaping::new(style);
				let mut shape_unit = |(range, font, upright): &(Range<usize>, u32, bool)| {
					let mut mode = shaping.for_run(style.kerning, *upright, rtl);
					if *upright {
						mode = mode.upright();
					} else {
						mode.flags |= FONT_UNITS;
					}
					shaped.clear();
					let context = (&text[visual.start..range.start], &text[range.end..visual.end]);
					if context.0.is_empty() && context.1.is_empty() {
						self.shape(*font, style.size, mode, &text[range.clone()], &mut shaped);
					} else {
						self.shape_with_context(
							*font,
							style.size,
							mode,
							&text[range.clone()],
							context,
							&mut shaped,
						);
					}
					if *upright && rtl {
						shaped.reverse();
						for cluster in shaped.chunk_by_mut(|a, b| a.cluster == b.cluster) {
							cluster.reverse();
						}
					}
					for &g in &shaped {
						let cluster = range.start + g.cluster as usize;
						let index = group.start
							+ spans[group.clone()].partition_point(|(range, ..)| range.end <= cluster);
						glyph(index, *font, *upright, ShapedGlyph { cluster: cluster as u32, ..g });
					}
				};
				if rtl {
					units.iter().rev().for_each(&mut shape_unit);
				} else {
					units.iter().for_each(&mut shape_unit);
				}
			};
			// A paint-only tspan boundary does not break kerning, ligatures, or
			// grapheme fallback. Paint still comes from the cluster's first
			// scalar.
			let same_face = |a: usize, b: usize| spans[a].1 == spans[b].1;
			if rtl {
				let mut next = end;
				while next > first {
					let mut start = next - 1;
					while start > first && same_face(start - 1, start) {
						start -= 1;
					}
					shape_span(start..next);
					next = start;
				}
			} else {
				let mut start = first;
				while start < end {
					let mut next = start + 1;
					while next < end && same_face(start, next) {
						next += 1;
					}
					shape_span(start..next);
					start = next;
				}
			}
		};
		if text.is_ascii() && (!rtl || text.bytes().all(|b| b.is_ascii_alphanumeric())) {
			shape_visual_run(0..text.len(), false);
		} else {
			let bidi = BidiInfo::new(text, Some(if rtl { Level::rtl() } else { Level::ltr() }));
			for para in &bidi.paragraphs {
				let (levels, runs) = bidi.visual_runs(para, para.range.clone());
				for range in runs {
					let rtl = levels[range.start].is_rtl();
					shape_visual_run(range, rtl);
				}
			}
		}
	}

	/// Shapes with OpenType vertical advances and origins. Keep glyphs of
	/// each cluster together when its surrounding bidi run reads backward.
	pub(crate) fn shape_upright(
		&mut self,
		font: u32,
		size: f32,
		mode: Shaping,
		text: &str,
		out: &mut Vec<ShapedGlyph>,
	) {
		let start = out.len();
		self.shape(font, size, mode.upright(), text, out);
		if mode.flags & RIGHT_TO_LEFT != 0 {
			out[start..].reverse();
			for cluster in out[start..].chunk_by_mut(|a, b| a.cluster == b.cluster) {
				cluster.reverse();
			}
		}
	}

	fn shape_with_context(
		&mut self,
		font: u32,
		size: f32,
		mode: Shaping,
		text: &str,
		context: (&str, &str),
		out: &mut Vec<ShapedGlyph>,
	) {
		let _span = tracing::trace_span!("shape", id = font, bytes = text.len()).entered();
		let key = (font, size.to_bits());
		let Shaping { flags, ligatures } = mode;
		let vertical = flags & TOP_TO_BOTTOM != 0;
		let mut advances = if flags & FONT_UNITS != 0 {
			None
		} else {
			self.shaping.advances.remove(&key).or_else(|| {
				let instance = &self.fonts[font as usize];
				Advances::new(&mut self.faces[instance.face as usize], instance, size)
			})
		};
		let instance = &self.fonts[font as usize];
		let face = &self.faces[instance.face as usize];
		let mut funcs = advances
			.as_mut()
			.map(|advances| advances.funcs(face, instance));
		let font_ref = match harfrust::FontRef::from_index(&face.data, face.index) {
			Ok(font_ref) => font_ref,
			Err(error) => {
				tracing::debug!(id = font, error = %error, "cannot parse font for shaping");
				return;
			},
		};
		let shaper = face
			.shaper
			.shaper(&font_ref)
			.instance(Some(&instance.shaper))
			.build();
		let direction = if vertical {
			Direction::TopToBottom
		} else if flags & RIGHT_TO_LEFT != 0 {
			Direction::RightToLeft
		} else {
			Direction::LeftToRight
		};
		let mut buffer = self.shaping.buffer.take().unwrap_or_default();
		buffer.push_str(text);
		if !context.0.is_empty() {
			buffer.set_pre_context(context.0);
		}
		if !context.1.is_empty() {
			buffer.set_post_context(context.1);
		}
		buffer.set_direction(direction);
		buffer.guess_segment_properties();
		let script = Some(buffer.script()).filter(|&s| s != script::UNKNOWN);
		// Two variant flags, five optional ligature tags and at most one
		// kerning setting fit inline.
		let mut features: SmallVec<[Feature; 8]> = SmallVec::new();
		if flags & TABULAR_NUMS != 0 {
			features.push(Feature::new(Tag::new(b"tnum"), 1, ..));
		}
		if flags & SMALL_CAPS != 0 {
			features.push(Feature::new(Tag::new(b"smcp"), 1, ..));
		}
		if ligatures.bits() != 0 {
			features.extend(
				ligatures
					.features()
					.map(|(tag, value)| Feature::new(Tag::new(&tag), value, ..)),
			);
		}
		if flags & NO_KERNING != 0 {
			// Required script shaping (such as Arabic joining and mark placement)
			// uses other features, not optional pair kerning.
			let tag = if vertical { b"vkrn" } else { b"kern" };
			features.push(Feature::new(Tag::new(tag), 0, ..));
		} else if flags & VERTICAL_KERNING != 0 {
			features.push(Feature::new(Tag::new(b"vkrn"), 1, ..));
		}
		let plan = self
			.shaping
			.plans
			.entry((font, script, mode))
			.or_insert_with(|| ShapePlan::new(&shaper, direction, script, None, &features));
		// Blink shapes at 16.16 fixed-point scale with backend advances.
		// For vertical text HarfRust reads the font's vmtx and vertical origin.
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
					advance:  if vertical {
						-px(pos.y_advance)
					} else {
						px(pos.x_advance)
					},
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

pub fn upright_cluster(cluster: &str, before: &str) -> bool {
	let base = |ch: &char| {
		!matches!(*ch, '\u{200c}' | '\u{200d}')
			&& (ch.is_ascii() || bidi_class(*ch) != BidiClass::NSM)
	};
	cluster
		.chars()
		.find(base)
		.or_else(|| before.chars().rev().find(base))
		.is_some_and(|ch| {
			// CSS `text-orientation: mixed`: U and Tu stay upright, R and Tr turn.
			matches!(char_orientation(ch), Orientation::Upright | Orientation::TransformedOrUpright)
		})
}
