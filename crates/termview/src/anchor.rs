//! Scroll anchoring inside a surface block. The [`crate::Ruler`] holds the
//! viewport's top on a child of the block's view, but content settling
//! inside that child above the viewport (a nested window measuring the
//! estimates it mounted, an image decoding) moves what shows without moving
//! the ruler. An [`Anchor`] is the laid-out element at the viewport's top,
//! which the viewport keeps to as that content settles, as CSS scroll
//! anchoring does. Anchors stay below `main`: the transcript container has
//! no stable content offset when virtualized children change height, so
//! an unmounted child is placed by the ruler instead.

use stencil_ui::{
	NodeId, Ui,
	css::{Keyword, Property},
};

use crate::Spot;

/// Elements an [`Anchor`] keeps: the one at the viewport's top and its
/// nearest ancestors.
const DEPTH: usize = 8;
/// The classes of the spacers windows stand in for unmounted content with:
/// `stencil-surface`'s transcript, code block, Markdown and column windows
/// (`sf-pad`), its kv, table and tree windows (`sf-data-pad`) and the kit's
/// Markdown windows (`md-window-space`).
const SPACERS: [&str; 3] = ["sf-pad", "sf-data-pad", "md-window-space"];

/// The element at a viewport's top and its nearest ancestors inside the
/// block, each with how far below that top its own top sat (px; negative
/// above it): when a view rebuilt the element's subtree, the nearest
/// ancestor still in the block holds the viewport instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
	/// The element first, then its ancestors, nearest first.
	chain: [(NodeId, f64); DEPTH],
	/// How many of `chain` are set.
	len:   usize,
}

impl Anchor {
	/// The anchor of a viewport whose top is `y` px into block element
	/// `block`: the first element in document order that starts at or
	/// below `y`, else the deepest one straddling it; elements out of flow
	/// are passed over. Where that is a spacer ([`SPACERS`]) standing in for
	/// unmounted content, a nested window holding it is the anchor: that
	/// window lays out what the spacer stands for at the same offset from its
	/// top once it mounts it, while the spacer's own top drops by every row
	/// mounted before it (a trailing spacer, or the whole of a window
	/// scrolled out of view, as the viewport comes back up into it). Nor is
	/// what follows the spacer: content mounting in its place would push
	/// that, and the viewport, by its height. A spacer directly in `main` has
	/// no DOM anchor: the ruler tracks its unmounted children as they settle.
	/// Starts inside `spot`'s measured child, never a neighboring card that
	/// temporarily overlaps its position before preview fitting finishes.
	/// Reads the layout as last flushed.
	pub fn find<A: 'static>(ui: &Ui<A>, block: NodeId, y: f64, spot: Spot) -> Option<Self> {
		let root = spot.element()?;
		if !ui.contains(root)
			|| !ui.node(root).layout.has_box
			|| !ui.ancestors(root).any(|a| a == block)
		{
			return None;
		}
		let mut anchor = Self { chain: [(NodeId::default(), 0.0); DEPTH], len: 0 };
		anchor.push(root, f64::from(ui.offset_in(root, block)[1]) - y);
		let mut at = root;
		'down: loop {
			for &el in ui.children(at) {
				let node = ui.node(el);
				let h = f64::from(node.layout.height);
				if node.pseudo.is_some()
					|| !node.layout.has_box
					|| h <= 0.0
					|| matches!(
						node.style.computed.keyword(Property::Position),
						Some(Keyword::Absolute | Keyword::Fixed)
					) {
					continue;
				}
				let top = f64::from(ui.offset_in(el, block)[1]);
				if top + h <= y {
					continue;
				}
				if SPACERS.iter().any(|&class| ui.has_class(el, class)) {
					break 'down;
				}
				anchor.push(el, top - y);
				if top >= y {
					break 'down;
				}
				at = el;
				continue 'down;
			}
			break;
		}
		(anchor.len > 0).then_some(anchor)
	}

	/// This anchor for a viewport whose top moved `by` px down the block:
	/// the same elements, each that much nearer the top.
	#[must_use]
	pub fn moved(mut self, by: f64) -> Self {
		for (_, below) in &mut self.chain[..self.len] {
			*below -= by;
		}
		self
	}

	/// Adds `el`, a descendant of those kept, as the element: the deepest
	/// [`DEPTH`] stay.
	fn push(&mut self, el: NodeId, below: f64) {
		self.chain.copy_within(0..DEPTH - 1, 1);
		self.chain[0] = (el, below);
		self.len = (self.len + 1).min(DEPTH);
	}

	/// The y inside `block` the viewport's top keeps to: by the element as
	/// laid out now, else by its nearest ancestor still in the block; `None`
	/// once none is.
	pub fn top<A: 'static>(self, ui: &Ui<A>, block: NodeId) -> Option<f64> {
		self.chain[..self.len].iter().find_map(|&(el, below)| {
			let held =
				ui.contains(el) && ui.node(el).layout.has_box && ui.ancestors(el).any(|a| a == block);
			held.then(|| f64::from(ui.offset_in(el, block)[1]) - below)
		})
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::Tag;

	use super::*;
	use crate::{Child, Ruler};

	fn transcript() -> (Ui<()>, NodeId, NodeId) {
		let mut ui = Ui::new();
		ui.set_viewport(800.0, 600.0, 1.0);
		let block = ui.create(Tag::Div);
		let main = ui.create(Tag::Div);
		ui.set_style(block, "width:800px");
		ui.set_style(main, "display:flex;flex-direction:column");
		ui.add_class(main, "sf-main");
		let body = ui.body();
		ui.append(body, block);
		ui.append(block, main);
		(ui, block, main)
	}

	fn child<A: 'static>(ui: &mut Ui<A>, parent: NodeId, height: f32) -> NodeId {
		let el = ui.create(Tag::Div);
		ui.set_style(el, format!("height:{height}px;flex:none"));
		ui.append(parent, el);
		el
	}

	fn measured(element: NodeId, top: f32, y: f64) -> Spot {
		Ruler {
			top,
			children: vec![Child {
				id: 1,
				px: 1000.0,
				measured: 1,
				element: Some(element),
				..Child::default()
			}],
		}
		.spot(y)
		.unwrap()
	}

	#[test]
	fn unmounted_transcript_content_follows_its_ruler_when_estimates_shrink() {
		let (mut ui, block, main) = transcript();
		let pad = child(&mut ui, main, 2000.0);
		ui.add_class(pad, SPACERS[0]);
		child(&mut ui, main, 1000.0);
		ui.flush();
		let mut ruler = Ruler {
			top:      0.0,
			children: vec![
				Child { id: 1, px: 1000.0, ..Child::default() },
				Child { id: 2, px: 1000.0, ..Child::default() },
				Child { id: 3, px: 1000.0, ..Child::default() },
			],
		};
		let spot = ruler.spot(1200.0).unwrap();
		let anchor = Anchor::find(&ui, block, 1200.0, spot);
		// Mounting the two omitted cards replaces their estimated spacer.
		ui.remove(pad);
		let first = child(&mut ui, main, 100.0);
		let second = child(&mut ui, main, 1000.0);
		let tail = ui.children(main)[0];
		ui.insert_before(main, first, Some(tail));
		ui.insert_before(main, second, Some(tail));
		ruler.children[0].px = 100.0;
		ui.flush();
		let top = anchor
			.and_then(|a| a.top(&ui, block))
			.or_else(|| ruler.y(spot))
			.unwrap();
		assert_eq!(top, 300.0, "the viewport stays 200 px into the second card");
	}

	#[test]
	fn an_evicted_card_does_not_fall_back_to_the_transcript_container() {
		let (mut ui, block, main) = transcript();
		let card = child(&mut ui, main, 1000.0);
		let content = child(&mut ui, card, 1000.0);
		ui.flush();
		let spot = measured(card, 0.0, 200.0);
		let anchor = Anchor::find(&ui, block, 200.0, spot).unwrap();
		ui.remove(content);
		ui.flush();
		assert_eq!(anchor.top(&ui, block), Some(200.0), "the same card survives a rebuild");
		ui.remove(card);
		child(&mut ui, main, 1000.0);
		ui.flush();
		assert_eq!(anchor.top(&ui, block), None, "an evicted card hands placement to the ruler");
		assert_eq!(Anchor::find(&ui, block, 200.0, spot), None);
	}

	#[test]
	fn a_card_waiting_for_its_preview_clamp_cannot_steal_the_next_cards_anchor() {
		let (mut ui, block, main) = transcript();
		let previous = child(&mut ui, main, 2000.0);
		let target = child(&mut ui, main, 1000.0);
		ui.flush();
		// The ruler places us in the second card; the preceding card is
		// temporarily taller in the DOM, before its preview is fitted.
		let ruler = Ruler {
			top:      1000.0,
			children: vec![Child { id: 1, px: 1000.0, ..Child::default() }],
		};
		assert_eq!(Anchor::find(&ui, block, 1200.0, ruler.spot(1200.0).unwrap()), None);
		ui.set_style(previous, "height:1000px;flex:none");
		ui.flush();
		let anchor = Anchor::find(&ui, block, 1200.0, measured(target, 1000.0, 1200.0)).unwrap();
		ui.set_style(previous, "height:100px;flex:none");
		ui.flush();
		assert_eq!(anchor.top(&ui, block), Some(300.0), "the second card stays in place");
	}

	#[test]
	fn a_nested_spacer_keeps_its_window_as_the_anchor() {
		let (mut ui, block, main) = transcript();
		let window = child(&mut ui, main, 1000.0);
		let pad = child(&mut ui, window, 1000.0);
		ui.add_class(pad, SPACERS[0]);
		ui.flush();
		let anchor = Anchor::find(&ui, block, 200.0, measured(window, 0.0, 200.0)).unwrap();
		let rows = child(&mut ui, window, 400.0);
		ui.insert_before(window, rows, Some(pad));
		ui.set_style(pad, "height:600px;flex:none");
		ui.flush();
		assert_eq!(anchor.top(&ui, block), Some(200.0), "mounting rows does not drag the viewport");
	}

	/// A table window (an `ls -l` lens): rows are `display: contents`, so the
	/// first box at or below the viewport's top is its trailing data spacer.
	#[test]
	fn a_tables_trailing_data_spacer_does_not_drag_the_viewport() {
		let (mut ui, block, main) = transcript();
		let table = child(&mut ui, main, 1000.0);
		let row = |ui: &mut Ui<()>, before: Option<NodeId>| {
			let el = ui.create(Tag::Div);
			ui.set_style(el, "display:contents");
			ui.insert_before(table, el, before);
			child(ui, el, 400.0);
		};
		row(&mut ui, None);
		let pad = child(&mut ui, table, 600.0);
		ui.add_class(pad, "sf-data-pad");
		ui.flush();
		let anchor = Anchor::find(&ui, block, 200.0, measured(table, 0.0, 200.0)).unwrap();
		// Scrolling on mounts the next row before the spacer, which shrinks by
		// as much.
		row(&mut ui, Some(pad));
		ui.set_style(pad, "height:200px;flex:none");
		ui.flush();
		assert_eq!(anchor.top(&ui, block), Some(200.0), "mounting rows does not drag the viewport");
	}
}
