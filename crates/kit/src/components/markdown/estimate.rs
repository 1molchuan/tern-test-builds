//! Extents the read-only view's lazy boxes stand in by before they are laid
//! out (`contain-intrinsic-height: auto <estimate>`): once laid out, a box
//! keeps the height it had, so these only place what was never shown.

use stencil_markdown::{Block, ListItem};
use stencil_mesh::Format;

use crate::model::fence;

/// A code line's height (px).
pub(super) const CODE_LINE: f32 = 21.25;
/// A code block's or figure's header (px).
const CODE_HEAD: f32 = 48.0;
/// A table's header row (px).
const TABLE_HEAD: f32 = 38.0;
/// A tight list item's line (px).
const LIST_LINE: f32 = 31.66;
/// A table row (px).
const TABLE_LINE: f32 = 39.25;
/// A model figure's extent: its stage's fixed height under its header.
const MODEL_HEIGHT: f32 = CODE_HEAD + fence::HEIGHT + 24.0;

/// A list item's estimated extent.
pub(super) fn item_height(item: &ListItem<'_>, tight: bool, streaming: bool) -> f32 {
	item
		.blocks
		.iter()
		.enumerate()
		.map(|(i, b)| {
			if tight && i == 0 && matches!(b, Block::Paragraph(_)) {
				LIST_LINE - 5.0
			} else {
				block_height(b, streaming)
			}
		})
		.sum::<f32>()
		+ 5.0
}

/// A block's estimated extent before it is laid out; `streaming` while the
/// source is still arriving (an open model fence is a figure then).
pub(super) fn block_height(block: &Block<'_>, streaming: bool) -> f32 {
	match block {
		Block::List { items, tight, .. } => {
			items
				.iter()
				.map(|i| item_height(i, *tight, streaming))
				.sum::<f32>()
				+ 16.0
		},
		Block::Table { rows, .. } => TABLE_HEAD + rows.len() as f32 * TABLE_LINE + 26.0,
		Block::Code { text, .. } => code_height(text),
		Block::Mermaid { source, .. } => code_height(source),
		Block::Svg { source, .. } => {
			CODE_HEAD + crate::figure::root_size(source).map_or_default(|[_, h]| h) + 24.0
		},
		Block::Model { lang, source, closed }
			if Format::from_name(lang)
				.is_some_and(|f| fence::is_code(f, source, streaming && !closed)) =>
		{
			code_height(source)
		},
		Block::Model { .. } => MODEL_HEIGHT,
		Block::Quote(blocks) | Block::Callout { blocks, .. } => {
			blocks
				.iter()
				.map(|b| block_height(b, streaming))
				.sum::<f32>()
				+ 20.0
		},
		Block::Heading { .. } => 56.0,
		Block::Rule => 20.0,
		_ => 42.0,
	}
}

/// A code block's estimated extent: its header and `text`'s lines.
fn code_height(text: &str) -> f32 {
	CODE_HEAD + text.split('\n').count() as f32 * CODE_LINE + 38.0
}
