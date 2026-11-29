//! The Deck icon: a tab's icon as a small stack of app-icon cards, one per
//! pane.
//!
//! Each card is its program's full-color app icon, or a blank tile wearing
//! its session's icon when the program titles it in the card form (an omp
//! session's `🧪 FLAKY: …`, [`crate::session::mark`]); text set beside a
//! deck leaves that icon out ([`Deck::beside`]).
//!
//! Reusable: the tab bar, the vertical tab list, the palette's pane rows (one
//! tile each, [`Deck::pane`]), the peek thumbnails and a parked pane's card
//! with no picture all mount decks through [`mount`]; a text-only tab leads
//! its title with one icon per block, flat ([`face`]), as a parked pane's
//! card heads its index.
//!
//! **Catalog.** [`Program::icon`] gives every program its app icon: an
//! Apple-style squircle with its own colors, artwork and lighting
//! (`crates/tern-icons/svg/tile-*`, made by `tools/icons/tiles.ts`); the card
//! adds the shadow it sits on and its state badges (`styles/deck.css`). A
//! plugin (`tern.chrome.program_icon`) or the `program_icons` setting may
//! choose another icon for a program ([`Card::icon`]); every icon carries
//! its program's key as `data-program` for plugin CSS ([`marked`]).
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
//! glide to their new place. Every tile and face carries its own pane's
//! [`Mark`], one state at a time: what its program says it is doing, else
//! what happened there out of sight. A flat face is a monochrome symbol
//! that a mark recolors (a color emoji drawn in one ink by CSS `filter:
//! monochrome()`, which Tern registers ([`super::monochrome`]), as a
//! monochrome font would); a full-color tile wears the
//! mark as a pip on its corner. A mark that changes on a mounted icon
//! ([`remark`]) eases in; icons mounted again show theirs at rest.

use stencil_i18n::tr;
use stencil_term::status::{Records, State};
use stencil_tern_icons::Icon;
use stencil_ui::{
	AttrValue, NodeId, Ui,
	css::{Keyword, Length, Property},
	ui,
};

use super::Tern;
use crate::{
	layout::{Axis, Node},
	program::Program,
	session::{Alert, Pane, Session, Tab, mark::Glyph},
};

/// Cards drawn; a tab with more panes shows its first three.
pub const MAX_CARDS: usize = 3;

/// How much of a text face its session icon's ink spans (the longer side;
/// [`fit_faces`]): what a program's symbol inks of its face, so every icon
/// in a tab stands as large as the others.
const FACE_INK: f32 = 0.78;

/// What a pane's icon says about it, most pressing first: an icon shows
/// one at a time ([`Mark::of`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
	/// It waits on you: its program says it is blocked, or asked for input
	/// out of sight.
	Waiting,
	/// Its program says it failed, or something failed out of sight: a
	/// command, an exit.
	Failed,
	/// It works: its program says so (OSC 7501, or `OSC 9;4` progress
	/// standing in), or runs a command that reports neither
	/// ([`Pane::busy`]).
	Working,
	/// Its program says it finished a piece of work, or something finished
	/// out of sight: a long command.
	Done,
	/// It rang the bell out of sight.
	Bell,
}

impl Mark {
	/// Pane `p`'s mark: what it is doing now (what its program says, else
	/// whether a command runs), and what happened there that nobody has seen
	/// yet ([`Pane::alert`]), the more pressing of the two. A finish or a
	/// failure its program reports holds while it says so, in sight or not;
	/// one left from before the last shell prompt is old news, which the
	/// alert carries until seen.
	pub fn of(p: &Pane) -> Option<Self> {
		let current = p.statuses().is_some_and(Records::reported);
		let said = match p.state() {
			Some(State::Blocked) => Some(Self::Waiting),
			Some(State::Error) if current => Some(Self::Failed),
			Some(State::Done) if current => Some(Self::Done),
			_ => p.busy().then_some(Self::Working),
		};
		let seen = p.signals.alert.map(|alert| match alert {
			Alert::Waiting => Self::Waiting,
			Alert::Failed | Alert::Exited(_) => Self::Failed,
			Alert::Done(status) if status != 0 => Self::Failed,
			Alert::Done(_) | Alert::Finished => Self::Done,
			Alert::Bell => Self::Bell,
		});
		said.into_iter().chain(seen).min()
	}

	/// Its `data-st` value (`deck.css`).
	pub const fn key(self) -> &'static str {
		match self {
			Self::Waiting => "waiting",
			Self::Failed => "failed",
			Self::Working => "working",
			Self::Done => "done",
			Self::Bell => "bell",
		}
	}

	/// Its words with a capital, for a line of its own (a tooltip, a card).
	pub fn sentence(self) -> String {
		let label = self.label();
		let mut chars = label.chars();
		chars
			.next()
			.map_or_default(|c| c.to_uppercase().chain(chars).collect())
	}

	/// Its words, as an accessible name adds them.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Waiting => tr!("stage.deck.waiting_for_you"),
			Self::Failed => tr!("stage.deck.failed"),
			Self::Working => tr!("stage.deck.working"),
			Self::Done => tr!("stage.deck.finished"),
			Self::Bell => tr!("stage.deck.rang_the_bell"),
		}
	}
}

/// One card: a pane and what runs in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
	/// The pane.
	pub pane:    u64,
	/// Its program, whose app icon the card is.
	pub program: Program,
	/// The icon a plugin or the `program_icons` setting chose for its
	/// program ([`Session::program_icon`]), worn in place of the program's
	/// own.
	pub icon:    Option<Icon>,
	/// Its session's icon ([`Pane::mark`]), worn in place of its program's
	/// (and of [`Self::icon`]).
	pub glyph:   Option<Glyph>,
	/// What its icon says about the pane ([`Mark::of`]), a finish aside:
	/// that is old news on a tab, which the inbox keeps. `None` where the
	/// surface around it says that already.
	pub mark:    Option<Mark>,
}

impl Card {
	/// Pane `p`'s card in session `s`.
	pub fn of(s: &Session, p: &Pane) -> Self {
		let program = Program::of(p);
		Self {
			pane: p.id,
			program,
			icon: s.program_icon(p, program),
			glyph: p.mark().map(|m| m.icon),
			mark: Mark::of(p).filter(|&m| m != Mark::Done),
		}
	}

	/// Whether `other` draws the same icon, whatever either's mark.
	fn same_icon(&self, other: &Self) -> bool {
		(self.pane, self.program, self.icon, self.glyph)
			== (other.pane, other.program, other.icon, other.glyph)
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
			.map(|p| Card::of(s, p))
			.collect();
		let axis = match &tab.root {
			Node::Split(split) => Some(split.axis),
			Node::Leaf(_) => None,
		};
		Self { cards, axis, pips: tab.pips.len() }
	}

	/// The most pressing mark among its cards ([`Mark::of`]), when any.
	pub fn mark(&self) -> Option<Mark> {
		self.cards.iter().filter_map(|c| c.mark).min()
	}

	/// Pane `p` of session `s` alone: one centered tile (the palette's pane
	/// rows).
	pub fn pane(s: &Session, p: &Pane) -> Self {
		Self { cards: vec![Card::of(s, p)], axis: None, pips: 0 }
	}

	/// Where pane `pane`'s card sits (0: in front), when it shows.
	fn depth(&self, pane: u64) -> Option<usize> {
		self
			.cards
			.iter()
			.take(MAX_CARDS)
			.position(|c| c.pane == pane)
	}

	/// Whether its front card's pane works ([`Mark::Working`]): the focused
	/// leaf, which a tab's title names, so the tab lists shimmer the title
	/// (`.working`, tabs.css).
	pub fn working(&self) -> bool {
		self
			.cards
			.first()
			.is_some_and(|c| c.mark == Some(Mark::Working))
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

	/// Whether `other` draws the same tiles, whatever their marks: only
	/// marks changed, which [`remark`] shows in place.
	pub fn same_icons(&self, other: &Self) -> bool {
		(self.axis, self.pips) == (other.axis, other.pips) && same_icons(&self.cards, &other.cards)
	}
}

/// Whether `a` and `b` are the same icons in the same order, whatever their
/// marks.
pub fn same_icons(a: &[Card], b: &[Card]) -> bool {
	a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.same_icon(y))
}

/// The most pressing of `cards`' marks in words, as a list's accessible name
/// adds it (` · working`), or nothing.
pub fn spoken(cards: &[Card]) -> String {
	cards
		.iter()
		.filter_map(|c| c.mark)
		.min()
		.map_or_default(|mark| tr!("stage.deck.mark_suffix", mark = mark.label()))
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
/// session's icon (`.tn-dk-g`) on a blank tile, else the icon chosen for its
/// program ([`Card::icon`]: an app tile as it is, any other icon on a blank
/// tile), else its program's app icon, and its mark ([`marked`]).
fn tile(ui: &mut Ui<Tern>, root: NodeId, card: &Card, depth: usize) -> NodeId {
	let node = match (&card.glyph, card.icon) {
		(Some(glyph), _) => {
			ui!(ui, root =>
				<span class="tn-dk-c">{Icon::TileBlank}<span class="tn-dk-g">{glyph.as_str()}</span></span>
			)
			.root
		},
		(None, Some(icon)) if icon.name().starts_with("tile-") => {
			ui!(ui, root => <span class="tn-dk-c">{icon}</span>).root
		},
		(None, Some(icon)) => {
			let r = ui!(ui, root =>
				<span class="tn-dk-c">{Icon::TileBlank}<span ref=g class="tn-dk-g">{icon}</span></span>
			);
			// A brand logo (`provider-*`) comes sized to its viewBox inline:
			// deck.css sizes every chosen icon instead.
			if let Some(&svg) = ui.children(r.g).first() {
				ui.style(svg).clear(Property::Width).clear(Property::Height);
			}
			r.root
		},
		(None, None) => ui!(ui, root => <span class="tn-dk-c">{card.program.icon()}</span>).root,
	};
	fit(ui, node);
	ui.add_class(node, depth_class(depth));
	marked(ui, node, card);
	node
}

/// Gives icon `node` (a tile or a face) `card`'s mark: its pane
/// (`data-pane`, [`remark`] finds it by), its program's key
/// (`data-program`, [`Program::key`]: a stable hook for plugin CSS), the
/// name of the icon chosen for it (`data-icon`, only when one was) and
/// `data-st`, which inks it (deck.css).
fn marked(ui: &mut Ui<Tern>, node: NodeId, card: &Card) {
	ui.set_attr(node, "data-pane", card.pane.to_string());
	ui.set_attr(node, "data-program", card.program.key());
	if let Some(icon) = card.icon {
		ui.set_attr(node, "data-icon", icon.name());
	}
	set_mark(ui, node, card.mark);
}

/// Shows `mark` on icon `node`, or none.
fn set_mark(ui: &mut Ui<Tern>, node: NodeId, mark: Option<Mark>) {
	match mark {
		Some(mark) => ui.set_attr(node, "data-st", mark.key()),
		None => ui.remove_attr(node, "data-st"),
	}
}

/// Shows each of `cards`' marks on its icon among `parent`'s children (a
/// deck's tiles, a tab's faces) in place, so a changed one eases in
/// (deck.css) where mounting the icons again would show it at rest.
pub fn remark(ui: &mut Ui<Tern>, parent: NodeId, cards: &[Card]) {
	for node in ui.children(parent).to_vec() {
		let pane = ui
			.attr(node, "data-pane")
			.and_then(|v| v.text().and_then(|t| t.parse::<u64>().ok()));
		if let Some(card) = pane.and_then(|pane| cards.iter().find(|c| c.pane == pane)) {
			set_mark(ui, node, card.mark);
		}
	}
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

/// The text faces ([`face`]) waiting for [`fit_faces`].
///
/// Each face's size observer queues it once it lays out and again whenever its
/// box changes (a new zoom resizes it: a park pile's; the interface's tells
/// every observer again, `zoom::sync`).
#[derive(Default)]
pub struct Faces {
	/// The faces told, in order (one may come more than once).
	due: Vec<NodeId>,
}

/// Text face `node`'s size observer ([`Ui::observe_size`]): queues it for
/// [`fit_faces`].
fn face_resized(app: &mut Tern, node: NodeId, _: stencil_ui::gfx::Size) {
	app.faces.due.push(node);
}

/// A text face [`fit_faces`] fits this frame.
struct Due {
	/// The face (`span.tn-face.g`).
	node:   NodeId,
	/// The span holding its glyph, which the fit sizes and moves.
	glyph:  NodeId,
	/// The face's box (window px).
	size:   stencil_ui::gfx::Size,
	/// The face's zoom
	/// ([`Document::zoom_of`](stencil_ui::Document::zoom_of)).
	zoom:   stencil_ui::Zoom,
	/// The glyph's size (em of the face's).
	scale:  f32,
	/// The glyph's offset from where it lays out (the face's px).
	offset: stencil_ui::gfx::Vec2,
}

/// Sizes and centers the session icon of each text face ([`face`]) its size
/// observer queued ([`Faces`]) by its ink.
///
/// Fits a face once it lays out, and again whenever its zoom changes (the
/// interface's size, a park pile's): a fit made at one zoom sits off center
/// at another. Whatever its font draws (a Nerd Fonts glyph small or large in
/// its cell, an emoji with a margin), its ink's longer side spans
/// [`FACE_INK`] of the face, centered on it. Reads the frame's layout, and
/// lays it out twice more when some face needs a fit: the window's
/// post-layout pass (`Doc::fit`) runs it every frame, once for every queued
/// face (nothing to do while none is).
pub fn fit_faces(app: &mut Tern) {
	let Tern { ui, faces, .. } = app;
	if faces.due.is_empty() {
		return;
	}
	let mut due: Vec<Due> = Vec::new();
	for node in faces.due.drain(..) {
		if !ui.contains(node) || due.iter().any(|d| d.node == node) {
			continue;
		}
		let Some(&glyph) = ui.children(node).first() else {
			continue;
		};
		let zoom = ui.zoom_of(node);
		let fitted = matches!(
			ui.attr(node, "data-fit"),
			Some(&AttrValue::Num(at)) if at == f64::from(zoom.factor())
		);
		let size = ui.box_size(node);
		// Laid out at no size (a hidden strip): fitted once it shows.
		if fitted || size.w <= 0.0 || size.h <= 0.0 {
			continue;
		}
		due.push(Due { node, glyph, size, zoom, scale: 1.0, offset: stencil_ui::gfx::Vec2::ZERO });
	}
	if due.is_empty() {
		return;
	}
	// Measured at its own size and place, without another zoom's fit.
	for d in &due {
		ui.set_attr(d.node, "data-fit", d.zoom.factor());
		ui.style(d.glyph)
			.clear(Property::FontSize)
			.clear(Property::Left)
			.clear(Property::Top);
	}
	// Each pass measures every face before it writes, so the document lays
	// out once per pass. Boxes and ink are window px; offsets written into a
	// style are multiplied by its zoom.
	due.retain_mut(|d| {
		let Some(ink) = ui
			.glyph_ink(d.node)
			.filter(|ink| ink.w > 0.0 && ink.h > 0.0)
		else {
			return false;
		};
		d.scale = FACE_INK * d.size.w.min(d.size.h) / ink.w.max(ink.h);
		true
	});
	for d in &due {
		ui.style(d.glyph)
			.set(Property::FontSize, Length::Em(d.scale));
	}
	// The ink scales with the glyph's size; centering waits for the size to
	// land, the line box moving with it.
	due.retain_mut(|d| {
		let Some(ink) = ui.glyph_ink(d.node) else {
			return false;
		};
		let (w, h) = (d.size.w, d.size.h);
		d.offset = stencil_ui::gfx::Vec2::new(
			d.zoom.local((w - ink.w) / 2.0 - ink.x),
			d.zoom.local((h - ink.h) / 2.0 - ink.y),
		);
		true
	});
	for d in &due {
		ui.style(d.glyph)
			.set(Property::Position, Keyword::Relative)
			.set(Property::Left, d.offset.x)
			.set(Property::Top, d.offset.y);
	}
}

/// Appends `card`'s icon to `parent` flat, outside any deck, as a monochrome
/// symbol in the face's color, with its mark ([`marked`]), and returns it.
///
/// Its session's icon as text (`span.tn-face.g`, the glyph in a span of its
/// own: CSS draws a color emoji in one ink, as a monochrome font would),
/// else the icon chosen for its program ([`Card::icon`]) or its program's
/// symbol ([`Program::glyph`]) filling a `span.tn-face` (CSS sizes it).
pub fn face(ui: &mut Ui<Tern>, parent: NodeId, card: &Card) -> NodeId {
	let node = if let Some(glyph) = &card.glyph {
		let node =
			ui!(ui, parent => <span class="tn-face g"><span>{glyph.as_str()}</span></span>).root;
		ui.observe_size(node, face_resized);
		node
	} else {
		let icon = card.icon.unwrap_or_else(|| card.program.glyph());
		let node = ui!(ui, parent => <span class="tn-face">{icon}</span>).root;
		fit(ui, node);
		node
	};
	marked(ui, node, card);
	node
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

#[cfg(all(test, native))]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::{session::tests::Played, settings::Settings};

	/// A finish or a failure its program reports marks the focused pane,
	/// which no alert does, while the program says so; one left from before
	/// the next shell prompt marks nothing.
	#[test]
	fn a_reported_finish_marks_the_focused_pane_until_the_next_prompt() {
		let mark = |output: &[u8]| {
			let mut s = Session::new(Settings::default(), PathBuf::from("/tmp"), true);
			let id = s.focus_id().expect("a pane");
			let mut screen = stencil_term::Screen::new(80, 24);
			screen.feed(output);
			let inbox = stencil_term::Inbox::new();
			let pane = s.pane_mut(id).expect("the pane");
			pane.term = Some(stencil_term::Terminal::remote(screen, Played, &inbox));
			Mark::of(pane)
		};
		let done = b"\x1b]7501;state=done:app=omp\x07";
		assert_eq!(mark(done), Some(Mark::Done));
		assert_eq!(mark(b"\x1b]7501;state=error:app=omp\x07"), Some(Mark::Failed));
		assert_eq!(mark(&[&done[..], b"\x1b]133;A\x07$ "].concat()), None);
	}

	/// The `data-icon` of every icon of the shell's pane on screen, after
	/// checking that some carry `data-program`.
	fn shell_icons(app: &mut Tern) -> Vec<Option<String>> {
		app.render();
		let icons = app.ui.query_all("[data-program='shell']").unwrap();
		assert!(!icons.is_empty(), "the tab's icons name their program");
		icons
			.into_iter()
			.map(|node| {
				app.ui
					.attr(node, "data-icon")
					.and_then(|v| v.text().map(std::borrow::Cow::into_owned))
			})
			.collect()
	}

	/// A tab's icons carry their program's key for plugin CSS, and wear the
	/// icon a plugin chose over the `program_icons` setting's, the setting's
	/// over their program's own.
	#[test]
	fn tab_icons_name_their_program_and_wear_the_chosen_icon() {
		let mut settings = Settings::default();
		settings
			.program_icons
			.insert(String::from("shell"), String::from("provider-openai"));
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let openai = Some(String::from("provider-openai"));
		assert!(shell_icons(&mut app).iter().all(|i| *i == openai), "the setting's icon");

		app.session
			.set_plugin_icons(vec![(String::from("shell"), Icon::Sparkle)]);
		let sparkle = Some(String::from("sparkle"));
		assert!(shell_icons(&mut app).iter().all(|i| *i == sparkle), "a plugin's beats it");

		app.session.set_plugin_icons(Vec::new());
		assert!(shell_icons(&mut app).iter().all(|i| *i == openai), "the setting's again");

		app.session.settings.program_icons.clear();
		assert!(shell_icons(&mut app).iter().all(Option::is_none), "its own icon");
	}
}
