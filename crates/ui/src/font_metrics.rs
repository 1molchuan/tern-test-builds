//! A node's resolved font: the metrics of its computed font and the CSS `ch`
//! unit, for content measured in character cells (a terminal grid) without
//! laying out a probe ([`Document::font_metrics`],
//! [`crate::PaintCx::font_metrics`]).

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;

use crate::{ComputedStyle, Document, NodeId, text};

/// The font a node's computed style resolves to, in CSS px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedFont {
	/// The primary font's metrics at the computed size.
	pub metrics:     text::FontMetrics,
	/// The computed `font-size`.
	pub size:        f32,
	/// The computed `line-height` resolved against the metrics.
	pub line_height: f32,
	/// The advance of `0` as the node's text shapes it (CSS `ch`, without
	/// `letter-spacing`).
	pub ch:          f32,
}

/// A node's [`ResolvedFont`] with what it was resolved from: the computed
/// style (held, so its address cannot name another style while cached) and
/// the fonts' [`text::FontSystem::cascade_generation`].
pub(crate) struct Memo {
	/// The style it was resolved for.
	style:   Rc<ComputedStyle>,
	/// The cascade generation it was resolved at.
	cascade: u64,
	/// The answer.
	font:    ResolvedFont,
}

/// Per-node [`Memo`]s, dropped with their nodes.
pub(crate) type Memos = RefCell<FxHashMap<NodeId, Memo>>;

/// `node`'s font for computed `style`: the memo while it holds (no
/// allocation), else resolved through [`text::FontSystem::metrics`] (cached
/// per face and size) and a shaping of `0`.
pub(crate) fn resolve(
	fonts: &mut text::FontSystem,
	memos: &Memos,
	node: NodeId,
	style: &Rc<ComputedStyle>,
) -> ResolvedFont {
	let cascade = fonts.cascade_generation();
	if let Some(memo) = memos.borrow().get(&node)
		&& memo.cascade == cascade
		&& Rc::ptr_eq(&memo.style, style)
	{
		return memo.font;
	}
	let mut face = crate::style::text_style(style);
	let metrics = fonts.metrics(&face);
	let line_height = metrics.line_height(face.line_height, face.size);
	face.letter_spacing = 0.0;
	let size = face.size;
	let item = text::InlineItem::Text { text: "0".to_owned(), style: face, span: 0 };
	let shaped = text::layout(fonts, &[item], None, &text::ParagraphStyle::default());
	let ch = shaped.lines.first().map_or(0.0, |line| line.width);
	let font = ResolvedFont { metrics, size, line_height, ch };
	memos
		.borrow_mut()
		.insert(node, Memo { style: Rc::clone(style), cascade, font });
	font
}

impl Document {
	/// The font `node`'s computed style resolves to (resolving pending
	/// styles that reach it, without layout); `None` for a removed node.
	/// Cached per node until its computed style or the font cascade
	/// changes.
	pub fn font_metrics(&mut self, node: NodeId) -> Option<ResolvedFont> {
		if !self.contains(node) {
			return None;
		}
		self.resolve_pending_styles(node);
		let style = Rc::clone(&self.nodes[node].style.computed);
		Some(resolve(&mut self.fonts, &self.paint.font_memos, node, &style))
	}
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use crate::{Document, Tag};

	/// `ch` is the advance a run of `0`s lays out at, per `0`, and follows
	/// the node's computed font as it changes.
	#[test]
	fn ch_is_the_laid_out_advance_of_zero_in_the_computed_font() {
		let mut doc = Document::new();
		let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../text/tests/fixtures");
		doc.fonts
			.add_face(
				"Ioskeley Mono Term",
				&fonts.join("IoskeleyMonoTerm-Regular.ttf"),
				(400.0, 400.0),
				false,
			)
			.expect("the fixture face");
		let css = "body{margin:0;font:13px/18px 'Ioskeley Mono \
		           Term'}.zeros{position:absolute;white-space:pre}.big{font-size:26px}";
		assert!(doc.add_sheet("t.css", css).is_empty());
		let zeros = doc.create(Tag::Span);
		doc.add_class(zeros, "zeros");
		doc.append_text(zeros, &"0".repeat(64));
		let body = doc.body();
		doc.append(body, zeros);
		for (class, size) in [(false, 13.0), (true, 26.0)] {
			doc.toggle_class(zeros, "big", class);
			let font = doc.font_metrics(zeros).expect("a live node");
			doc.flush();
			let laid_out = doc.box_size(zeros).w / 64.0;
			assert_eq!(font.size, size);
			assert!(font.ch > 0.0, "{font:?}");
			assert!((font.ch - laid_out).abs() < 1.0 / 64.0, "{font:?} against {laid_out}");
		}
	}
}
