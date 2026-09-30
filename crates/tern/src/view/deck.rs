//! The Deck icon: a tab's icon as a small stack of app-icon cards, one per
//! pane, each wearing its program's icon on its own tile. Reusable: the tab
//! bar, the vertical tab list, the collapsed sidebar's rail, the palette's
//! pane rows (one tile each, [`Deck::pane`]) and the peek thumbnails all
//! mount decks through [`mount`].
//!
//! **Catalogue.** [`glyph`] and [`finish`] give every [`Program`] its icon
//! (`crates/icons/svg`, `app-*` for the tools with a mark of their own) and
//! its tile: a two-tone cel-shaded fill with a lit top edge and an inked
//! outline, in a light and a dark finish (`styles/deck.css`, `.a-*`).
//!
//! **Composition.** One pane: a single centred tile. Two or more: the
//! focused pane's tile in front and up to two more behind it, stepping
//! away and shrinking ([`MAX_CARDS`] show). The stack follows the tab's
//! top split: side-by-side panes peek out to the right (`.row`), stacked
//! panes peek out above (`.col`).
//!
//! **Motion and state.** Callers pass the deck they showed before for the
//! same tab: a card for a new pane (a split) slides in from the split's
//! side, a closed pane's card slides out, and cards whose depth changed
//! glide to their new place. A busy program's card breathes a live ring;
//! an unseen alert rings it in the attention colour. Reduced motion shows
//! every state without the movement (`kit/styles/motion.css`).

use stencil_icons::Icon;
use stencil_ui::{NodeId, Ui, ui};

use super::Tern;
use crate::{
	layout::{Axis, Node},
	program::Program,
	session::{Pane, Session, Tab, file::FileGlyph},
};

/// Cards drawn; a tab with more panes shows its first three.
pub const MAX_CARDS: usize = 3;

/// One card: a pane and what runs in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
	/// The pane.
	pub pane:    u64,
	/// Its program.
	pub program: Program,
	/// A command runs in it.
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
			busy:    p.running.is_some(),
			alert:   p.alert.is_some(),
		}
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
	/// Tab `tab`'s deck: its focused pane, then the others in reading
	/// order.
	pub fn of(s: &Session, tab: &Tab) -> Self {
		let rest = tab.root.leaves().into_iter().filter(|&id| id != tab.focus);
		let cards = std::iter::once(tab.focus)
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

	/// Pane `p` alone: one centred tile (the palette's pane rows).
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

	/// The programs, front to back, for tooltips (`Vim, Shell`).
	pub fn describe(&self) -> String {
		let labels: Vec<&str> = self.cards.iter().map(|c| c.program.label()).collect();
		labels.join(", ")
	}
}

/// Program `program`'s icon.
pub const fn glyph(program: Program) -> Icon {
	match program {
		Program::Shell => Icon::Prompt,
		Program::Vim => Icon::AppVim,
		Program::Helix => Icon::AppHelix,
		Program::Editor => Icon::Code,
		Program::Btop => Icon::AppBtop,
		Program::Htop => Icon::AppHtop,
		Program::Top | Program::Monitor => Icon::Activity,
		Program::Git => Icon::Commit,
		Program::Lazygit => Icon::Merge,
		Program::Claude => Icon::AppClaude,
		Program::Codex => Icon::AppCodex,
		Program::Omp => Icon::AppOmp,
		Program::Agent => Icon::Sparkle,
		Program::Cargo => Icon::Box,
		Program::Node => Icon::AppNode,
		Program::Python => Icon::AppPython,
		Program::Docker => Icon::AppDocker,
		Program::Go => Icon::AppGo,
		Program::Make => Icon::AppHammer,
		Program::Build => Icon::Bolt,
		Program::Ssh => Icon::Key,
		Program::Pager => Icon::Doc,
		Program::Database => Icon::Database,
		Program::Other => Icon::Terminal,
		Program::File(glyph) => glyph.icon(),
	}
}

/// Program `program`'s tile finish: the `.a-*` class `deck.css` colours in
/// both themes.
pub const fn finish(program: Program) -> &'static str {
	match program {
		Program::Shell => "a-shell",
		Program::Vim => "a-vim",
		Program::Helix => "a-helix",
		Program::Editor => "a-editor",
		Program::Btop => "a-btop",
		Program::Htop => "a-htop",
		Program::Top => "a-top",
		Program::Monitor => "a-monitor",
		Program::Git => "a-git",
		Program::Lazygit => "a-lazygit",
		Program::Claude => "a-claude",
		Program::Codex => "a-codex",
		Program::Omp => "a-omp",
		Program::Agent => "a-agent",
		Program::Cargo => "a-cargo",
		Program::Node => "a-node",
		Program::Python => "a-python",
		Program::Docker => "a-docker",
		Program::Go => "a-go",
		Program::Make => "a-make",
		Program::Build => "a-build",
		Program::Ssh => "a-ssh",
		Program::Pager => "a-pager",
		Program::Database => "a-database",
		Program::Other => "a-other",
		Program::File(glyph) => file_finish(glyph),
	}
}

/// A file block's tile finish: code in its language's colours, the rest
/// by what the file is (paper for text).
const fn file_finish(glyph: FileGlyph) -> &'static str {
	match glyph {
		FileGlyph::Note => "a-note",
		FileGlyph::Markdown => "a-md",
		FileGlyph::Image | FileGlyph::Vector => "a-image",
		FileGlyph::Pdf => "a-pdf",
		FileGlyph::Video | FileGlyph::Audio => "a-media",
		FileGlyph::Binary => "a-bin",
		FileGlyph::Python => "a-python",
		FileGlyph::Go => "a-go",
		FileGlyph::Node => "a-node",
		FileGlyph::Docker => "a-docker",
		FileGlyph::Build => "a-make",
		FileGlyph::Git => "a-git",
		FileGlyph::Code
		| FileGlyph::Script
		| FileGlyph::Data
		| FileGlyph::Lock
		| FileGlyph::Text
		| FileGlyph::Archive
		| FileGlyph::Other => "a-file",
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

/// Appends one `.tn-dk-c` tile for `card` at `depth` to deck `root`.
fn tile(ui: &mut Ui<Tern>, root: NodeId, card: &Card, depth: usize) -> NodeId {
	let node = ui!(ui, root => <span class="tn-dk-c">{glyph(card.program)}</span>).root;
	ui.add_class(node, depth_class(depth));
	ui.add_class(node, finish(card.program));
	ui.toggle_class(node, "busy", card.busy);
	ui.toggle_class(node, "alert", card.alert);
	node
}

/// Appends deck `deck` to `parent` as a decorative `span.tn-dk` (18 px; CSS
/// `--dk` resizes it) and returns it. With `before`, the deck last shown
/// for the same tab, new cards slide in, gone ones slide out and moved ones
/// glide.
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
