//! The Deck icon: a tab's icon as a small stack of app-icon cards, one per
//! pane.
//!
//! Each card is its program's full-color app icon, or a blank tile wearing
//! its session's icon when the program titles it in the card form (an omp
//! session's `🧪 FLAKY: …`, [`crate::session::mark`]); text set beside a
//! deck leaves that icon out ([`Deck::beside`]).
//!
//! Reusable: the tab bar, the vertical tab list, the palette's pane rows (one
//! tile each, [`Deck::pane`]), the peek thumbnails and parked panes' cards
//! all mount decks through [`mount`]; a text-only tab leads its title with
//! its other blocks' icons, flat ([`face`]).
//!
//! **Catalog.** [`Program::icon`] gives every program its app icon: an
//! Apple-style squircle with its own colors, artwork and lighting
//! (`crates/icons/svg/tile-*`, made by `tools/icons/tiles.ts`); the card
//! adds the shadow it sits on and its state badges (`styles/deck.css`).
//!
//! **Composition.** One pane: a single centered tile. Two or more: the
//! focused leaf's tile ([`Tab::focused_leaf`]) in front and up to two more
//! behind it, stepping
//! away and shrinking ([`MAX_CARDS`] show). The stack follows the tab's
//! top split: side-by-side panes peek out to the right (`.row`), stacked
//! panes peek out above (`.col`).
//!
//! **Motion and state.** Callers pass the deck they showed before for the
//! same tab: a card for a new pane (a split) slides in from the split's
//! side, a closed pane's card slides out, and cards whose depth changed
//! glide to their new place. A busy program's card breathes a live dot on
//! its corner; an unseen alert badges it in the attention color. Reduced
//! motion shows every state without the movement (`kit/styles/motion.css`).

use stencil_icons::Icon;
use stencil_ui::{
	NodeId, Ui,
	css::{Length, Property},
	ui,
};

use super::Tern;
use crate::{
	layout::{Axis, Node},
	program::Program,
	session::{Pane, Session, Tab, mark::Glyph},
};

/// Cards drawn; a tab with more panes shows its first three.
pub const MAX_CARDS: usize = 3;

/// One card: a pane and what runs in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
	/// The pane.
	pub pane:    u64,
	/// Its program, whose app icon the card is.
	pub program: Program,
	/// Its session's icon ([`Pane::mark`]), worn in place of its program's.
	pub glyph:   Option<Glyph>,
	/// It is [busy](crate::session::Pane::busy).
	pub busy:    bool,
	/// It has an unseen alert.
	pub alert:   bool,
}

impl Card {
	/// Pane `p`'s card.
	pub fn of(p: &Pane) -> Self {
		Self {
			pane:    p.id,
			program: Program::of(p),
			glyph:   p.mark().map(|m| m.icon),
			busy:    p.busy(),
			alert:   p.alert.is_some(),
		}
	}

	/// `text` set beside this card: without the session icon heading it,
	/// which the card already wears (`🧪 FLAKY: …` reads `FLAKY: …`).
	pub fn beside(&self, mut text: String) -> String {
		let rest = self
			.glyph
			.and_then(|g| text.strip_prefix(g.as_str())?.strip_prefix(' '))
			.map(str::len);
		if let Some(rest) = rest {
			text.drain(..text.len() - rest);
		}
		text
	}
}

/// A tab's cards, the focused pane first, and how its panes are split.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Deck {
	/// Cards front to back.
	pub cards: Vec<Card>,
	/// The axis of the tab's top split (`None`: a single pane).
	pub axis:  Option<Axis>,
	/// How many pictures in picture float over it (a corner mark).
	pub pips:  usize,
}

impl Deck {
	/// Tab `tab`'s deck: its [focused leaf](Tab::focused_leaf), then the
	/// other leaves in reading order (its `PiPs` are the corner mark).
	pub fn of(s: &Session, tab: &Tab) -> Self {
		let lead = tab.focused_leaf();
		let rest = tab.root.leaves().into_iter().filter(|&id| id != lead);
		let cards = std::iter::once(lead)
			.chain(rest)
			.filter_map(|id| s.pane(id))
			.map(Card::of)
			.collect();
		let axis = match &tab.root {
			Node::Split(split) => Some(split.axis),
			Node::Leaf(_) => None,
		};
		Self { cards, axis, pips: tab.pips.len() }
	}

	/// Pane `p` alone: one centered tile (the palette's pane rows).
	pub fn pane(p: &Pane) -> Self {
		Self { cards: vec![Card::of(p)], axis: None, pips: 0 }
	}

	/// Where pane `pane`'s card sits (0: in front), when it shows.
	fn depth(&self, pane: u64) -> Option<usize> {
		self
			.cards
			.iter()
			.take(MAX_CARDS)
			.position(|c| c.pane == pane)
	}

	/// `text` set beside this deck: [`Card::beside`] its front card.
	pub fn beside(&self, text: String) -> String {
		match self.cards.first() {
			Some(card) => card.beside(text),
			None => text,
		}
	}

	/// The programs, front to back (`Vim, Shell`): the `decks` state.
	pub fn describe(&self) -> String {
		let labels: Vec<&str> = self.cards.iter().map(|c| c.program.label()).collect();
		labels.join(", ")
	}
}

/// The class of a card `depth` cards back.
const fn depth_class(depth: usize) -> &'static str {
	match depth {
		0 => "d0",
		1 => "d1",
		_ => "d2",
	}
}

/// The class of a card that was `depth` cards back before.
const fn from_class(depth: usize) -> &'static str {
	match depth {
		0 => "from-d0",
		1 => "from-d1",
		_ => "from-d2",
	}
}

/// Appends one `.tn-dk-c` tile for `card` at `depth` to deck `root`: its
/// session's icon (`.tn-dk-g`) on a blank tile, else its program's app icon.
fn tile(ui: &mut Ui<Tern>, root: NodeId, card: &Card, depth: usize) -> NodeId {
	let node = match &card.glyph {
		Some(glyph) => {
			ui!(ui, root =>
				<span class="tn-dk-c">{Icon::TileBlank}<span class="tn-dk-g">{glyph.as_str()}</span></span>
			)
			.root
		},
		None => ui!(ui, root => <span class="tn-dk-c">{card.program.icon()}</span>).root,
	};
	fit(ui, node);
	ui.add_class(node, depth_class(depth));
	ui.toggle_class(node, "busy", card.busy);
	ui.toggle_class(node, "alert", card.alert);
	node
}

/// Makes the icon `node` holds the whole of it, whatever size its context
/// gives icons.
fn fit(ui: &mut Ui<Tern>, node: NodeId) {
	if let Some(&icon) = ui.children(node).first() {
		ui.style(icon)
			.set(Property::Width, Length::Percent(100.0))
			.set(Property::Height, Length::Percent(100.0));
	}
}

/// Appends `card`'s icon to `parent` flat, outside any deck.
///
/// Its session's icon as text (`span.tn-face.g`, the way a text-only tab's
/// title starts with it), else its program's app icon filling a
/// `span.tn-face` (CSS sizes it).
pub fn face(ui: &mut Ui<Tern>, parent: NodeId, card: &Card) {
	if let Some(glyph) = &card.glyph {
		ui!(ui, parent => <span class="tn-face g">{glyph.as_str()}</span>);
	} else {
		let node = ui!(ui, parent => <span class="tn-face">{card.program.icon()}</span>).root;
		fit(ui, node);
	}
}

/// Appends deck `deck` to `parent` as a decorative `span.tn-dk` (18 px; CSS
/// `--dk` resizes it) and returns it.
///
/// With `before`, the deck last shown for the same tab, new cards slide in,
/// gone ones slide out and moved ones glide.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, deck: &Deck, before: Option<&Deck>) -> NodeId {
	let root = ui!(ui, parent => <span class="tn-dk" aria-hidden="true"/>).root;
	let shown = deck.cards.len().min(MAX_CARDS);
	ui.add_class(root, match shown {
		0 | 1 => "n1",
		2 => "n2",
		_ => "n3",
	});
	ui.add_class(
		root,
		if deck.axis == Some(Axis::Column) {
			"col"
		} else {
			"row"
		},
	);
	// A closed pane's card leaves from where it sat, behind the others.
	if let Some(before) = before {
		for (depth, card) in before.cards.iter().take(MAX_CARDS).enumerate().rev() {
			if !deck.cards.iter().any(|c| c.pane == card.pane) {
				let node = tile(ui, root, card, depth);
				ui.add_class(node, "out");
			}
		}
	}
	// Back to front: later siblings paint over earlier ones.
	for (depth, card) in deck.cards.iter().take(MAX_CARDS).enumerate().rev() {
		let node = tile(ui, root, card, depth);
		match before.map(|b| b.depth(card.pane)) {
			Some(None) => ui.add_class(node, "in"),
			Some(Some(was)) if was != depth => ui.add_class(node, from_class(was)),
			_ => {},
		}
	}
	// Pictures in picture: a small floating card in the corner.
	if deck.pips > 0 {
		let mark = ui!(ui, root => <span class="tn-dk-pip"/>).root;
		ui.toggle_class(mark, "in", before.is_some_and(|b| b.pips == 0));
	}
	root
}
