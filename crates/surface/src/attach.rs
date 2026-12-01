//! omp's attachment chips, drawn in omp's own palette.
//!
//! omp picks a composer attachment's chip color by kind and number
//! (`ui/composer/attachments.ts`: `PALETTE`, `chipColor`), keeping it in its
//! own terminal: it travels as a `term` prop, which omp's wire never sends
//! (`tui/src/native/reconcile.ts`). Until it does, Tern reads the same
//! palette off the chip card's `kind` and the `#N` in its `head`, and hands
//! it to the sheets as `--chip` (`omp-chat-console.css`). Every chip in the
//! composer is tinted, whatever the chat style: only Console's sheets read
//! the token.
//!
//! Delete this module, and the CSS fallback it beats, once omp sends the
//! color.

use stencil_term::{Document, Kind, Node};
use stencil_ui::InlineStyle;

use crate::props::Props;

/// omp's palette, in its order.
const PALETTE: [&str; 6] = ["#ffb366", "#7dcfff", "#bd93f9", "#69dc9e", "#ff8dbc", "#f0df78"];

/// The color of omp's attachment chip `n` of `kind`: [`PALETTE`] at the
/// chip's number shifted by the kind's offset (image −1, video +1, paste
/// +2), wrapped. The offsets are written as their positive residues.
const fn color(kind: &str, n: usize) -> &'static str {
	let offset = match kind.as_bytes() {
		b"image" => PALETTE.len() - 1,
		b"video" => 1,
		_ => 2,
	};
	PALETTE[(n % PALETTE.len() + offset) % PALETTE.len()]
}

/// The chip ink `node` takes, or `None` for every other node.
///
/// Only a card with omp's chip role has one: its `kind` prop names the
/// attachment, else an image child makes it a picture and none a paste (as
/// [`crate::view::editing`] reads them), and the last `#N` of its `head` is
/// the chip's number.
pub fn ink(doc: &Document, node: &Node) -> Option<&'static str> {
	let p = Props(node.props());
	if p.str("role") != Some("omp.composer.chip") {
		return None;
	}
	let kind = p.str("kind").unwrap_or_else(|| {
		if doc.children(node).any(|c| c.kind() == Kind::Image) {
			"image"
		} else {
			"paste"
		}
	});
	let head: String = p.text("head").into_iter().map(|s| s.t).collect();
	let n: usize = head
		.rsplit_once('#')?
		.1
		.chars()
		.take_while(|c| c.is_ascii_digit())
		.collect::<String>()
		.parse()
		.ok()?;
	Some(color(kind, n))
}

/// `style` carrying the chip ink ([`ink`]) as `--chip`.
#[must_use]
pub fn tint(doc: &Document, node: &Node, style: InlineStyle) -> InlineStyle {
	match ink(doc, node) {
		Some(ink) => style.with_var("--chip", ink),
		None => style,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_palette_shifts_by_kind_and_wraps() {
		assert_eq!(color("image", 1), "#ffb366", "the palette's first");
		assert_eq!(color("video", 2), "#69dc9e");
		assert_eq!(color("paste", 3), "#f0df78");
		assert_eq!(color("image", 7), "#ffb366", "wrapped");
	}
}
