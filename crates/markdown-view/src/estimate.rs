//! Extents the read-only view's lazy boxes stand in by before they are laid
//! out (`contain-intrinsic-height: auto <estimate>`): once laid out, a box
//! keeps the height it had, so these only place what was never shown.

use stencil_markdown::{Block, ListItem};

use super::{Drawing, EmbedFence, detail_columns, drawing::picture, embed::embed};

/// A code line's height (px).
pub const CODE_LINE: f32 = 21.25;
/// A code block's or figure's header (px).
const CODE_HEAD: f32 = 48.0;
/// A table's header row (px).
const TABLE_HEAD: f32 = 38.0;
/// A tight list item's line (px).
const LIST_LINE: f32 = 31.66;
/// A table row (px).
const TABLE_LINE: f32 = 39.25;
/// A display formula, or any other block of one line (px).
const BLOCK: f32 = 42.0;
/// A list item's estimated extent (app type `A`'s embed fences sized by
/// their renderers).
pub fn item_height<A: 'static>(item: &ListItem<'_>, tight: bool, streaming: bool) -> f32 {
	item
		.blocks
		.iter()
		.enumerate()
		.map(|(i, b)| {
			if tight && i == 0 && matches!(b, Block::Paragraph(_)) {
				LIST_LINE - 5.0
			} else {
				block_height::<A>(b, streaming)
			}
		})
		.sum::<f32>()
		+ 5.0
}

/// A block's estimated extent before it is laid out; `streaming` while the
/// source is still arriving (an open embed fence is a figure then). An
/// embed fence takes its figure's extent from app type `A`'s renderer of
/// its language ([`super::Embed::height`]).
pub fn block_height<A: 'static>(block: &Block<'_>, streaming: bool) -> f32 {
	match block {
		Block::List { items, tight, .. } => {
			items
				.iter()
				.map(|i| item_height::<A>(i, *tight, streaming))
				.sum::<f32>()
				+ 16.0
		},
		Block::Table { head, rows, .. } => {
			// A record's details: a line per column under its row.
			let under = detail_columns(head, rows).map_or(0, |d| d.iter().filter(|&&p| p).count());
			TABLE_HEAD + (rows.len() * (1 + under)) as f32 * TABLE_LINE + 26.0
		},
		Block::Code { lang, text, closed }
			if (!streaming || *closed)
				&& let Some(drawing) = Drawing::of(lang, text) =>
		{
			match drawing {
				Drawing::Math => BLOCK,
				Drawing::Tikz => picture(text)
					.and_then(|svg| stencil_diagram_view::figure::root_size(&svg))
					.map_or_else(|| code_height(text), |size| CODE_HEAD + size.h + 24.0),
			}
		},
		Block::Code { lang, text, closed } => {
			let fence = EmbedFence { index: None, lang, source: text, partial: streaming && !closed };
			embed::<A>(lang)
				.and_then(|e| (e.height)(&fence))
				.map_or_else(|| code_height(text), |h| CODE_HEAD + h + 24.0)
		},
		Block::Mermaid { source, .. } => code_height(source),
		Block::Svg { source, .. } => {
			CODE_HEAD
				+ stencil_diagram_view::figure::root_size(source).map_or_default(|size| size.h)
				+ 24.0
		},
		Block::Quote(blocks) | Block::Callout { blocks, .. } => {
			blocks
				.iter()
				.map(|b| block_height::<A>(b, streaming))
				.sum::<f32>()
				+ 20.0
		},
		Block::Heading { .. } => 56.0,
		Block::Rule => 20.0,
		_ => BLOCK,
	}
}

/// A code block's estimated extent: its header and `text`'s lines.
fn code_height(text: &str) -> f32 {
	CODE_HEAD
		+ (xutf::UnitSet::new(b"\n").count::<xutf::Utf8>(text.as_bytes()) + 1) as f32 * CODE_LINE
		+ 38.0
}
