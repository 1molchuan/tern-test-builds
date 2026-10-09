//! Scroll anchoring inside a surface block. The [`crate::Ruler`] holds the
//! viewport's top on a child of the block's view, but content settling
//! inside that child above the viewport (a nested window measuring the
//! estimates it mounted, an image decoding) moves what shows without moving
//! the ruler. An [`Anchor`] is the laid-out element at the viewport's top,
//! which the viewport keeps to as that content settles, as CSS scroll
//! anchoring does. Anchors stay below `main`'s children: `main` is a virtual
//! container whose unmounted children are padding, so a child not mounted
//! is placed by the ruler instead.

use stencil_ui::{
	NodeId, Ui,
	css::{Keyword, Property},
};

use crate::Spot;

/// Elements an [`Anchor`] keeps: the one at the viewport's top and its
/// nearest ancestors.
const DEPTH: usize = 8;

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
	/// are passed over. Where `y` falls in the padding a virtual container
	/// stands in for its unmounted items with (`stencil_ui::items`), that is
	/// its first mounted item below `y`, else the container itself: the
	/// container lays out what its padding stands for at the same offset
	/// from its top once it mounts it. Starts inside `spot`'s measured child,
	/// never a neighboring card that temporarily overlaps its position before
	/// preview fitting finishes. Reads the layout as last flushed.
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
			// Content an element clips away (a clamped preview, a scroller)
			// moves inside it without moving what the user reads: the clip
			// itself is the anchor.
			let style = &ui.node(at).style.computed;
			let clips = !(style.is(Property::OverflowX, Keyword::Visible)
				&& style.is(Property::OverflowY, Keyword::Visible));
			if clips && ui.scroll_size(at)[1] > ui.client_size(at)[1] + 0.5 {
				break;
			}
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
			version: 0,
		}
		.spot(y)
		.unwrap()
	}

	#[test]
	fn unmounted_transcript_content_follows_its_ruler_when_estimates_shrink() {
		let (mut ui, block, main) = transcript();
		ui.sync_items(main, (0..3).map(|k| (k, 0)), |_, _| 1000.0);
		let tail = child(&mut ui, main, 1000.0);
		ui.set_mounted_items(main, 2, &[tail]);
		ui.flush();
		let mut ruler = Ruler {
			top:      0.0,
			children: vec![
				Child { id: 1, px: 1000.0, ..Child::default() },
				Child { id: 2, px: 1000.0, ..Child::default() },
				Child { id: 3, px: 1000.0, ..Child::default() },
			],
			version:  0,
		};
		let spot = ruler.spot(1200.0).unwrap();
		let anchor = Anchor::find(&ui, block, 1200.0, spot);
		assert_eq!(anchor, None, "an unmounted card has no element to anchor on");
		// Mounting the two omitted cards replaces the padding standing in
		// for their estimates.
		let first = child(&mut ui, main, 100.0);
		let second = child(&mut ui, main, 1000.0);
		ui.insert_before(main, first, Some(tail));
		ui.insert_before(main, second, Some(tail));
		ui.set_mounted_items(main, 0, &[first, second, tail]);
		ruler.children[0].px = 100.0;
		ui.flush();
		let top = anchor
			.and_then(|a| a.top(&ui, block))
			.or_else(|| ruler.y(spot))
			.unwrap();
		assert_eq!(top, 300.0, "the viewport stays 200 px into the second card");
	}

	#[test]
	fn content_moving_inside_a_clamped_card_leaves_the_card_where_it_reads() {
		let (mut ui, block, main) = transcript();
		let card = child(&mut ui, main, 200.0);
		ui.set_style(card, "height:200px;flex:none;overflow:hidden");
		let body = child(&mut ui, card, 600.0);
		ui.flush();
		let anchor = Anchor::find(&ui, block, 100.0, measured(card, 0.0, 100.0)).unwrap();
		// Lines settling in the clipped preview move its content, not the card.
		ui.set_style(body, "height:600px;flex:none;margin-top:-64px");
		ui.flush();
		assert_eq!(anchor.top(&ui, block), Some(100.0));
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
			version:  0,
		};
		assert_eq!(Anchor::find(&ui, block, 1200.0, ruler.spot(1200.0).unwrap()), None);
		ui.set_style(previous, "height:1000px;flex:none");
		ui.flush();
		let anchor = Anchor::find(&ui, block, 1200.0, measured(target, 1000.0, 1200.0)).unwrap();
		ui.set_style(previous, "height:100px;flex:none");
		ui.flush();
		assert_eq!(anchor.top(&ui, block), Some(300.0), "the second card stays in place");
	}

	/// A nested virtual container in `main` holding ten items estimated
	/// 100 px tall, `rows` of them mounted (each `h` px tall).
	fn window<A: 'static>(
		ui: &mut Ui<A>,
		main: NodeId,
		rows: std::ops::Range<usize>,
		h: f32,
	) -> NodeId {
		let window = ui.create(Tag::Div);
		ui.set_style(window, "flex:none");
		ui.append(main, window);
		ui.sync_items(window, (0..10).map(|k| (k, 0)), |_, _| 100.0);
		mount(ui, window, rows, h);
		window
	}

	/// Mounts `rows` of `window` (each `h` px tall) in place of what it had.
	fn mount<A: 'static>(ui: &mut Ui<A>, window: NodeId, rows: std::ops::Range<usize>, h: f32) {
		for el in ui.children(window).to_vec() {
			ui.remove(el);
		}
		let first = rows.start;
		let els: Vec<NodeId> = rows.map(|_| child(ui, window, h)).collect();
		ui.set_mounted_items(window, first, &els);
		ui.flush();
	}

	#[test]
	fn the_trailing_padding_of_a_nested_window_keeps_the_window_as_the_anchor() {
		let (mut ui, block, main) = transcript();
		let window = window(&mut ui, main, 0..2, 100.0);
		assert_eq!(ui.box_size(window)[1], 1000.0, "padding stands in for the rest");
		let anchor = Anchor::find(&ui, block, 500.0, measured(window, 0.0, 500.0)).unwrap();
		mount(&mut ui, window, 0..6, 100.0);
		assert_eq!(anchor.top(&ui, block), Some(500.0), "mounting rows does not drag the viewport");
	}

	#[test]
	fn the_leading_padding_of_a_nested_window_anchors_on_its_first_mounted_item() {
		let (mut ui, block, main) = transcript();
		let window = window(&mut ui, main, 5..7, 100.0);
		let anchor = Anchor::find(&ui, block, 200.0, measured(window, 0.0, 200.0)).unwrap();
		// Scrolling back up mounts the rows above, laid out taller than
		// estimated: the row that showed stays where it showed.
		let row = ui.children(window)[0];
		let mut els: Vec<NodeId> = (0..5)
			.map(|_| {
				let el = child(&mut ui, window, 150.0);
				ui.insert_before(window, el, Some(row));
				el
			})
			.collect();
		els.extend_from_slice(ui.children(window).get(5..).unwrap_or_default());
		ui.set_mounted_items(window, 0, &els);
		ui.flush();
		assert_eq!(ui.offset_in(row, block)[1], 750.0);
		assert_eq!(anchor.top(&ui, block), Some(450.0));
	}

	/// A table window (an `ls -l` lens): rows are two grid cells each, the
	/// rows not mounted the grid's padding.
	#[test]
	fn a_tables_trailing_padding_does_not_drag_the_viewport() {
		let (mut ui, block, main) = transcript();
		let table = ui.create(Tag::Div);
		ui.set_style(table, "flex:none;display:grid;grid-template-columns:1fr 1fr");
		ui.append(main, table);
		ui.sync_items(table, (0..10).map(|k| (k, 0)), |_, _| 100.0);
		ui.set_item_span(table, 2);
		let cells = |ui: &mut Ui<()>, rows: std::ops::Range<usize>| {
			for el in ui.children(table).to_vec() {
				ui.remove(el);
			}
			let first = rows.start;
			let els: Vec<NodeId> = rows
				.flat_map(|_| [0, 1])
				.map(|_| child(ui, table, 100.0))
				.collect();
			ui.set_mounted_items(table, first, &els);
			ui.flush();
		};
		cells(&mut ui, 0..2);
		let anchor = Anchor::find(&ui, block, 300.0, measured(table, 0.0, 300.0)).unwrap();
		// Scrolling on mounts the next rows in place of the padding.
		cells(&mut ui, 0..4);
		assert_eq!(anchor.top(&ui, block), Some(300.0), "mounting rows does not drag the viewport");
	}
}
