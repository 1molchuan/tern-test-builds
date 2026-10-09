//! Nested columns in a transcript lay their children out only near the
//! viewport.
//!
//! A child of a `col` below `main` (not one of `main`'s own blocks,
//! the items of its virtual container) is a `content-visibility: auto`
//! box: while far from its clip viewport its contents are skipped and it
//! stands in at its last laid-out height, else at an estimate from its
//! content rows ([`view::content_rows`]). A column of thousands of rows so
//! costs the layout of the few on screen, with every child mounted in
//! order. A `row`'s children stay laid out: skipped, they would lose their
//! widths and a wrapping row its lines.

use stencil_term::{Kind, Node};
use stencil_ui::{
	HasUi, InlineStyle,
	css::{Keyword, Property},
};

use crate::view::{self, Cx};

/// Adds to `style` (node `node`'s inline style) the skipping of its
/// contents while far from view, when its parent is a column below `main`:
/// `content-visibility: auto` with its content rows as the intrinsic height
/// until laid out.
pub fn skippable<A: HasUi>(cx: &Cx<'_, A>, node: &Node, style: InlineStyle) -> InlineStyle {
	let doc = cx.doc();
	let Some(parent) = node
		.parent()
		.filter(|&p| p != "main")
		.and_then(|p| doc.get(p))
	else {
		return style;
	};
	if !matches!(parent.kind(), Kind::Col) {
		return style;
	}
	let mut at = parent.parent();
	while let Some(id) = at.filter(|&id| id != "main") {
		at = doc.get(id).and_then(Node::parent);
	}
	if at.is_none() {
		return style;
	}
	let main = cx.st.regions[0];
	let cols = cx.cols(cx.ui.node(main).layout.width);
	let px = cx
		.st
		.css(view::content_rows(doc, node, cols).max(1.0) * cx.st.line);
	style
		.with(Property::ContentVisibility, Keyword::Auto)
		.with_text(Property::ContainIntrinsicHeight, &format!("auto {px}px"))
}
