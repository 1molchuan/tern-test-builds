use std::{
	cell::{Cell, RefCell},
	ops::Range,
	sync::Arc,
};

use stencil_hash::HashMap;
use stencil_math::Affine2;
use stencil_media::SvgFonts;
use stencil_path::PathSink;
use stencil_svg::{Font, Shaper, TextFlow, TypesetGlyph, TypesetMetrics, TypesetSpan};

use crate::{NodeId, text::FontSystem};

/// The text subtree currently being shaped by the evaluator.
#[derive(Default)]
pub(super) struct Cursor(Cell<NodeId>);

impl Cursor {
	/// Selects the text subtree for subsequent shaping and metrics lookups.
	pub(super) fn begin(&self, node: NodeId) {
		self.0.set(node);
	}

	const fn node(&self) -> NodeId {
		self.0.get()
	}
}

/// Retains the font work produced at paint for geometry queries and later
/// frames.
#[derive(Default)]
pub struct Cache {
	registry: Option<Arc<Registry>>,
	nodes:    RefCell<HashMap<NodeId, NodeText>>,
}

struct Registry;

impl Cache {
	/// Drops cached text for a node removed from the document.
	pub(crate) fn remove(&mut self, node: NodeId) {
		self.nodes.get_mut().remove(&node);
	}

	/// Invalidates cached text when the font registry changes.
	pub(super) fn prepare(&mut self, fonts: &mut FontSystem) {
		// `derived` drops its token whenever a registration changes, including
		// replacements.
		let registry = fonts.derived(|_| Arc::new(Registry));
		if self
			.registry
			.as_ref()
			.is_none_or(|old| !Arc::ptr_eq(old, &registry))
		{
			self.nodes.get_mut().clear();
			self.registry = Some(registry);
		}
	}
}

#[derive(Default)]
struct NodeText {
	shapes:  Vec<Chunk>,
	metrics: Vec<Metric>,
}

struct Chunk {
	text:   String,
	spans:  Vec<Span>,
	flow:   TextFlow,
	glyphs: Vec<TypesetGlyph>,
	used:   u64,
}

impl Chunk {
	fn matches(&self, text: &str, spans: &[TypesetSpan<'_>], flow: TextFlow) -> bool {
		self.flow.rtl == flow.rtl
			&& self.flow.vertical == flow.vertical
			&& self.text == text
			&& self.spans.len() == spans.len()
			&& self
				.spans
				.iter()
				.zip(spans)
				.all(|(stored, span)| stored.matches(span))
	}
}

struct Span {
	range:      Range<usize>,
	font:       Font,
	size:       f32,
	spaced:     bool,
	small_caps: bool,
}

impl Span {
	fn matches(&self, span: &TypesetSpan<'_>) -> bool {
		self.range == span.range
			&& self.font == *span.font
			&& self.size == span.size
			&& self.spaced == (span.letter_spacing != 0.0)
			&& self.small_caps == span.small_caps
	}
}

impl From<&TypesetSpan<'_>> for Span {
	fn from(span: &TypesetSpan<'_>) -> Self {
		Self {
			range:      span.range.clone(),
			font:       span.font.clone(),
			size:       span.size,
			spaced:     span.letter_spacing != 0.0,
			small_caps: span.small_caps,
		}
	}
}

struct Metric {
	face:    Option<u32>,
	font:    Option<Font>,
	size:    f32,
	metrics: TypesetMetrics,
	used:    u64,
}

/// Shapes live SVG text during paint and reuses cached shaping for queries.
pub(super) struct LiveShaper<'a> {
	/// Text subtree currently being evaluated.
	pub(super) cursor: &'a Cursor,
	/// Per-node shaping and metrics.
	pub(super) cache:  &'a Cache,
	/// Font access during paint, absent for read-only queries.
	pub(super) fonts:  Option<&'a mut FontSystem>,
	/// Frame used to age cache entries written during paint.
	pub(super) frame:  u64,
}

impl Shaper for LiveShaper<'_> {
	fn typeset(
		&mut self,
		text: &str,
		spans: &[TypesetSpan<'_>],
		flow: TextFlow,
		out: &mut Vec<TypesetGlyph>,
	) {
		if let Some(fonts) = self.fonts.as_deref_mut() {
			let mut nodes = self.cache.nodes.borrow_mut();
			let slots = &mut nodes.entry(self.cursor.node()).or_default().shapes;
			if let Some(chunk) = slots
				.iter_mut()
				.find(|chunk| chunk.matches(text, spans, flow))
			{
				chunk.used = self.frame;
				out.extend_from_slice(&chunk.glyphs);
				return;
			}
			let start = out.len();
			SvgFonts::shape_text(fonts, text, spans, flow, out);
			let value = Chunk {
				text: text.to_owned(),
				spans: spans.iter().map(Span::from).collect(),
				flow,
				glyphs: out[start..].to_vec(),
				used: self.frame,
			};
			retain(slots, value, self.frame, |chunk| chunk.used);
		} else if let Some(chunk) =
			self
				.cache
				.nodes
				.borrow()
				.get(&self.cursor.node())
				.and_then(|entry| {
					entry
						.shapes
						.iter()
						.find(|chunk| chunk.matches(text, spans, flow))
				}) {
			out.extend_from_slice(&chunk.glyphs);
		} else {
			estimate(text, spans, flow, out);
		}
	}

	fn metrics(&mut self, face: Option<u32>, font: &Font, size: f32) -> TypesetMetrics {
		let matches = |entry: &Metric| {
			entry.face == face
				&& entry.size == size
				&& entry.font.as_ref().is_none_or(|old| old == font)
		};
		if let Some(fonts) = self.fonts.as_deref_mut() {
			let mut nodes = self.cache.nodes.borrow_mut();
			let slots = &mut nodes.entry(self.cursor.node()).or_default().metrics;
			if let Some(entry) = slots.iter_mut().find(|entry| matches(entry)) {
				entry.used = self.frame;
				return entry.metrics;
			}
			let metrics = SvgFonts::text_metrics(fonts, face, font, size);
			let value = Metric {
				face,
				font: face.is_none().then(|| font.clone()),
				size,
				metrics,
				used: self.frame,
			};
			retain(slots, value, self.frame, |metric| metric.used);
			metrics
		} else {
			self
				.cache
				.nodes
				.borrow()
				.get(&self.cursor.node())
				.and_then(|entry| entry.metrics.iter().find(|entry| matches(entry)))
				.map_or_else(
					|| TypesetMetrics {
						ascent: size,
						descent: size * 0.3,
						x_height: size * 0.5,
						cap_height: size * 0.7,
						..TypesetMetrics::default()
					},
					|entry| entry.metrics,
				)
		}
	}

	fn outline(
		&mut self,
		face: u32,
		glyph: u16,
		size: f32,
		placement: Affine2,
		path: &mut dyn PathSink,
	) {
		if let Some(fonts) = self.fonts.as_deref_mut() {
			fonts.outline_glyph(face, glyph, size, placement, path);
		}
	}
}

// Keep last frame's inputs until we've seen all instances again. An
// animation can replace old slots without growing the cache indefinitely.
fn retain<T>(slots: &mut Vec<T>, value: T, frame: u64, used: impl Fn(&T) -> u64) {
	let cut = frame.saturating_sub(1);
	if let Some(slot) = slots.iter_mut().find(|slot| used(slot) < cut) {
		*slot = value;
	} else {
		slots.push(value);
	}
}

/// Before a paint has measured new text, query character cells use a rough em
/// advance, not a second font system. Positioning still runs in the evaluator.
fn estimate(text: &str, spans: &[TypesetSpan<'_>], flow: TextFlow, out: &mut Vec<TypesetGlyph>) {
	let start = out.len();
	for (i, span) in spans.iter().enumerate() {
		for (offset, _) in text[span.range.clone()].char_indices() {
			out.push(TypesetGlyph {
				span:    i as u32,
				cluster: (span.range.start + offset) as u32,
				face:    0,
				glyph:   0,
				x:       0.0,
				y:       0.0,
				advance: span.size * 0.5,
				upright: false,
			});
		}
	}
	if flow.rtl {
		out[start..].reverse();
	}
}
