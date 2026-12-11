//! omp's rewind page (`o` role `omp.rewind`, Esc Esc) on a phone
//! ([`Env::phone`]): the keyboard's bar becomes a panel for the thumb, and a
//! fork's stack of branch cards becomes pills over the active branch.
//!
//! omp drives the page by keys: ↑/↓ step every target, ←/→ step user turns
//! (at a fork they only slide between branches), Enter rewinds, Escape
//! cancels. A turn where the conversation branches carries omp's mark
//! (`omp.rewind.fork`, [`is_fork`]), drawn in the gutter beside it.
//! The phone presses those keys for it ([`Output::Press`]) from two decos:
//!
//! - The pad, `div.sf-deco.sf-rw-pad` leading the dock's `omp.rewind.bar`: ⌃ ⌄
//!   steppers (`.sf-rw-step`), the position omp shows (`.sf-rw-at`, `turn
//!   4/10`) and a Prompts | Every step segmented control (`.sf-rw-seg`,
//!   `.sf-rw-every` on it for Every step). The choice is the view's own
//!   ([`Rewind::every`], Prompts by default); the steppers press the arrow it
//!   names ([`step`]). omp's title, position and key hints give way to the pad
//!   (`omp-chat-rewind.css`); its Cancel and Rewind here stay its buttons,
//!   Rewind here (`.sf-rw-primary`) led by a ↺ deco.
//! - The pills, `div.sf-deco.sf-rw-pills` leading a fork's `omp.rewind.strip`:
//!   one `.sf-rw-pill` per branch column, `⑂ i/n` and the branch's first
//!   prompt, the active one `.sf-on`. A tap presses the ←/→ that slide omp to
//!   that branch ([`slide`]); the sheet hides the other columns.
//!
//! A tap on a turn picks it: omp gives each target's blocks a
//! `rewind-pick` click action, which moves its pick there as the steppers
//! would (a selection tick, [`crate::hold::feel`]); Rewind here then rewinds
//! there, and omp's toast after it carries Undo (`toast`'s `action`).
//!
//! omp's `f` filter has no control here: Prompts already steps prompt by
//! prompt, which is what a filter is mostly for, and typing a word would put
//! the keyboard over the transcript being scanned. A hardware keyboard's `f`
//! still filters.
//!
//! Each step and branch switch plays a selection haptic, Rewind here a
//! success. Neither deco exists off the phone or on another page.
//!
//! On every platform a fork's branch columns stack in depth as a deck
//! ([`stencil_kit::card_stack`]), the active branch in front; a click on a
//! card behind slides omp to it as the pills do ([`Deck`]).
//!
//! [`Env::phone`]: crate::Env::phone

use stencil_i18n::tr;
use stencil_kit::card_stack;
use stencil_term::{
	Document, Key, Kind, Node, Surface,
	surface::part::{self, Chat},
};
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, HasUi, Modifiers, NodeId, Tag, Ui};

use crate::{
	Haptic, Output, fold,
	kinds::chips,
	props::Props,
	text,
	view::{Cx, State, queue_act},
};

/// The page's `o` role.
const PAGE: &str = "omp.rewind";
/// The dock's bar.
const BAR: &str = "omp.rewind.bar";
/// A fork's row of branch columns, in `main`.
const STRIP: &str = "omp.rewind.strip";
/// One branch column of the strip.
const BRANCH: &str = "omp.rewind.branch";
/// A branch column's caption: `⑂ i/n · label`.
const HEAD: &str = "omp.rewind.branch.head";
/// The caption over the turn the page continues from ("Continue from
/// here · …"), in `main`.
const HERE: &str = "omp.rewind.here";
/// The mark beside a turn where the conversation branches (`⑂₃`), in
/// `main` right before the turn's first block.
const FORK: &str = "omp.rewind.fork";
/// The click action omp gives the page's items and the blocks around them:
/// it moves the pick to the item, or to the item before a block that is
/// none (a reply's `col`: its last part).
pub const PICK: &str = "rewind-pick";

/// The phone's rewind controls while drawn ([`crate::view::State`]).
#[derive(Default)]
pub struct Rewind {
	/// The steppers step every target (Every step) rather than prompts.
	every:             bool,
	/// The active branch at a fork, while the page shows one: from the
	/// document, or the pill last tapped until omp redraws.
	fork:              Option<usize>,
	/// The outlined wire node, whether its block is mounted or not.
	pub(crate) picked: Option<String>,
	/// The document version the pick and fork were read at.
	seen:              u64,
	/// A stepper pressed since the last sync, which presses its key there
	/// unless [`skip_held`] steps instead.
	stepped:           Option<Dir>,
	/// The pad in the bar.
	pad:               Option<Pad>,
	/// The pills over the strip.
	pills:             Option<Pills>,
	/// The strip stacked as a deck.
	deck:              Option<Deck>,
}

/// A fork's strip stacked as a deck of its branch columns.
#[derive(Clone, Copy)]
struct Deck {
	/// The strip's element.
	el:    NodeId,
	/// The column in front: omp's active branch.
	front: usize,
}

/// The drawn pad.
struct Pad {
	/// `div.sf-deco.sf-rw-pad`.
	el:      NodeId,
	/// The position's label.
	at:      NodeId,
	/// What [`Self::at`] shows.
	shown:   String,
	/// The segmented control and its two options (Prompts, Every step).
	seg:     [NodeId; 3],
	/// omp's Rewind here button and the ↺ deco leading it.
	primary: Option<(NodeId, NodeId)>,
}

/// The drawn pills.
struct Pills {
	/// `div.sf-deco.sf-rw-pills`.
	el:    NodeId,
	/// The branches they show.
	drawn: Vec<Branch>,
	/// One `.sf-rw-pill` per branch.
	nodes: Vec<NodeId>,
}

/// One branch column, as its pill names it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Branch {
	/// Its place among the branches, `i/n`.
	n:     String,
	/// Its first prompt (else omp's label for it).
	label: String,
}

/// A stepper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
	/// ⌃: an earlier target.
	Up,
	/// ⌄: a later target.
	Down,
}

/// The arrow a stepper presses. Every step: ↑/↓. Prompts: ←/→, omp's
/// user-turn steps, except at a fork (`fork`, the active branch), where
/// ←/→ only slide between branches: there both step ↑/↓.
pub const fn step(dir: Dir, every: bool, fork: Option<usize>) -> Key {
	match (dir, every || fork.is_some()) {
		(Dir::Up, true) => Key::Up,
		(Dir::Down, true) => Key::Down,
		(Dir::Up, false) => Key::Left,
		(Dir::Down, false) => Key::Right,
	}
}

/// The presses that slide omp from branch `from` to branch `to` at a fork:
/// ← and → move one branch each.
pub fn slide(from: usize, to: usize) -> Vec<Key> {
	if to >= from {
		vec![Key::Right; to - from]
	} else {
		vec![Key::Left; from - to]
	}
}

/// Keeps the pad and the pills in step with the page; true when the DOM
/// changed.
pub fn sync<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let page = cx.surface.role() == Some(PAGE);
	let on = cx.env.phone && page;
	let doc = cx.doc();
	let fork = doc
		.get("main")
		.filter(|_| page)
		.and_then(|main| doc.children(main).find(|n| role(n) == Some(STRIP)));
	let strip = fork.filter(|_| on);
	if doc.version() != cx.st.chrome.rewind.seen
		|| cx.st.chrome.rewind.fork.is_some() != strip.is_some()
	{
		let rewind = &mut cx.st.chrome.rewind;
		if page
			&& !rewind
				.picked
				.as_deref()
				.and_then(|id| doc.get(id))
				.is_some_and(picked)
		{
			let next = doc
				.get("main")
				.and_then(|main| moved_pick(doc, main, rewind.seen));
			if rewind.picked.is_some() || next.is_some() {
				rewind.picked = next.map(|node| node.id().to_owned());
				cx.st.scrolling.follow_pick();
			}
		}
		cx.st.chrome.rewind.seen = doc.version();
		cx.st.chrome.rewind.fork = strip.map(|s| {
			doc.children(s)
				.filter(|n| role(n) == Some(BRANCH))
				.position(|n| Props(n.props()).tone() == Some("accent"))
				.unwrap_or_default()
		});
	}
	let bar = doc
		.get("dock")
		.filter(|_| on)
		.and_then(|dock| find(doc, dock, &|n: &Node| role(n) == Some(BAR)));
	if let Some(dir) = cx.st.chrome.rewind.stepped.take() {
		let key = step(dir, cx.st.chrome.rewind.every, cx.st.chrome.rewind.fork);
		// A skip's pick plays its own tick ([`crate::hold::feel`]).
		if !(matches!(key, Key::Up | Key::Down) && skip_held(cx.st, cx.surface, key == Key::Up)) {
			cx.st.out.push(Output::Press(vec![key]));
			cx.st.out.push(Output::Haptic(Haptic::Selection));
		}
	}
	sync_forks(cx, page);
	sync_pad(cx, bar) | sync_pills(cx, strip) | sync_deck(cx, fork)
}

/// Gives each fork mark in `main` its branch count (its last span) as
/// `data-count`, which the sheet draws on the mark's badge.
fn sync_forks<A: HasUi>(cx: &mut Cx<'_, A>, page: bool) {
	let doc = cx.doc();
	let Some(main) = doc.get("main").filter(|_| page) else {
		return;
	};
	for mark in doc.children(main).filter(|n| is_fork(n)) {
		let Some(el) = cx.st.nodes.get(mark.id()).map(|m| m.el) else {
			continue;
		};
		let spans = Props(mark.props()).spans_or_text();
		let count = spans.last().map_or_default(|s| s.t.trim().to_owned());
		cx.ui.set_attr(el, "data-count", count);
	}
}

/// Stacks `strip`'s branch columns as a deck, omp's active branch in front
/// (`None`: forgets the deck); a click on a card behind presses the ←/→
/// that slide omp to it.
fn sync_deck<A: HasUi>(cx: &mut Cx<'_, A>, strip: Option<&Node>) -> bool {
	let el = strip.and_then(|n| cx.st.nodes.get(n.id())).map(|m| m.el);
	let (Some(strip), Some(el)) = (strip, el) else {
		cx.st.chrome.rewind.deck = None;
		return false;
	};
	let doc = cx.doc();
	let columns: Vec<&Node> = doc
		.children(strip)
		.filter(|n| role(n) == Some(BRANCH))
		.collect();
	let front = columns
		.iter()
		.position(|n| Props(n.props()).tone() == Some("accent"))
		.unwrap_or_default();
	let cards: Vec<NodeId> = columns
		.iter()
		.filter_map(|n| cx.st.nodes.get(n.id()))
		.map(|m| m.el)
		.collect();
	if cards.len() != columns.len() {
		return false;
	}
	card_stack::arrange(cx.ui, el, &cards, front);
	// Once per element: it may stack again after omp drops the strip.
	if !cx.ui.has_class(el, "sf-rw-deck") {
		cx.ui.add_class(el, "sf-rw-deck");
		cx.on(el, EventKind::Click, move |st: &mut State, ui, ev| {
			let Some(deck) = st.chrome.rewind.deck.filter(|d| d.el == el) else {
				return;
			};
			let Some(to) = card_stack::card_at(ui, el, ev.target).filter(|&i| i != deck.front) else {
				return;
			};
			ev.stop();
			st.out.push(Output::Press(slide(deck.front, to)));
		});
	}
	let changed = cx
		.st
		.chrome
		.rewind
		.deck
		.is_none_or(|d| d.el != el || d.front != front);
	cx.st.chrome.rewind.deck = Some(Deck { el, front });
	changed
}

/// Draws the pad leading `bar` (`None`: drops it).
fn sync_pad<A: HasUi>(cx: &mut Cx<'_, A>, bar: Option<&Node>) -> bool {
	let host = bar.and_then(|n| cx.st.nodes.get(n.id())).map(|m| m.el);
	let old = match cx.st.chrome.rewind.pad.take() {
		Some(p) if cx.ui.contains(p.el) => Some(p),
		Some(p) => {
			unprime(cx.ui, p.primary);
			None
		},
		None => None,
	};
	let (Some(bar), Some(host)) = (bar, host) else {
		return old.is_some_and(|p| {
			unprime(cx.ui, p.primary);
			cx.ui.remove(p.el);
			true
		});
	};
	let mut changed = old.is_none();
	let mut pad = old.unwrap_or_else(|| mount_pad(cx));
	draw_mode(cx.ui, pad.seg, cx.st.chrome.rewind.every);
	if cx.ui.children(host).first() != Some(&pad.el) {
		let first = cx.ui.children(host).first().copied();
		cx.ui.insert_before(host, pad.el, first);
		changed = true;
	}
	let at = position(cx.doc(), bar);
	if pad.shown != at {
		cx.ui.set_text(pad.at, &at);
		pad.shown = at;
		changed = true;
	}
	let primary = find(cx.doc(), bar, &|n: &Node| {
		Props(n.props()).obj("actions").and_then(|a| a.str("click")) == Some("rewind")
	})
	.and_then(|n| cx.st.nodes.get(n.id()))
	.map(|m| m.el);
	if primary != pad.primary.map(|(el, _)| el) {
		unprime(cx.ui, pad.primary.take());
		if let Some(el) = primary {
			cx.ui.add_class(el, "sf-rw-primary");
			let glyph = cx.ui.create(Tag::Span);
			cx.ui.add_class(glyph, "sf-deco");
			cx.ui.add_class(glyph, "sf-rw-glyph");
			cx.ui.set_attr(glyph, "aria-hidden", "true");
			chips::append_icon(cx.ui, glyph, Icon::Rewind);
			let first = cx.ui.children(el).first().copied();
			cx.ui.insert_before(el, glyph, first);
			// Once per button: it stays when the phone lets go of it, and
			// plays only while it is the phone's primary.
			if !cx.ui.has_class(el, "sf-rw-felt") {
				cx.ui.add_class(el, "sf-rw-felt");
				cx.on(el, EventKind::Click, move |st, ui, _| {
					if ui.has_class(el, "sf-rw-primary") {
						st.out.push(Output::Haptic(Haptic::Success));
					}
				});
			}
			pad.primary = Some((el, glyph));
		}
		changed = true;
	}
	cx.st.chrome.rewind.pad = Some(pad);
	changed
}

/// Gives omp's Rewind here button back as omp draws it: no ↺, no white.
fn unprime<A: 'static>(ui: &mut Ui<A>, primary: Option<(NodeId, NodeId)>) {
	if let Some((el, glyph)) = primary.filter(|&(el, _)| ui.contains(el)) {
		ui.remove_class(el, "sf-rw-primary");
		if ui.contains(glyph) {
			ui.remove(glyph);
		}
	}
}

/// Creates the pad (unplaced): steppers, position, segmented control.
fn mount_pad<A: HasUi>(cx: &mut Cx<'_, A>) -> Pad {
	let ui = &mut *cx.ui;
	let el = ui.create(Tag::Div);
	ui.add_class(el, "sf-deco");
	ui.add_class(el, "sf-rw-pad");
	let steps = ui.create(Tag::Div);
	ui.add_class(steps, "sf-rw-steps");
	ui.set_attr(steps, "role", "group");
	ui.set_attr(steps, "aria-label", tr!("rewind.step"));
	ui.append(el, steps);
	let mut steppers = Vec::with_capacity(2);
	for (dir, icon, label) in
		[(Dir::Up, Icon::ChevUp, tr!("rewind.earlier")), (Dir::Down, Icon::Chev, tr!("rewind.later"))]
	{
		let b = ui.create(Tag::Button);
		ui.add_class(b, "sf-rw-step");
		ui.add_class(b, "tp-press");
		ui.add_class(b, "tp-btn");
		ui.set_attr(b, "aria-label", label.clone());
		ui.set_attr(b, "title", label);
		chips::append_icon(ui, b, icon);
		ui.append(steps, b);
		steppers.push((b, dir));
	}
	let at = ui.create(Tag::Span);
	ui.add_class(at, "sf-rw-at");
	ui.append(el, at);
	let seg = ui.create(Tag::Div);
	ui.add_class(seg, "sf-rw-seg");
	ui.set_attr(seg, "role", "radiogroup");
	ui.set_attr(seg, "aria-label", tr!("rewind.step_by"));
	ui.append(el, seg);
	let thumb = ui.create(Tag::Span);
	ui.add_class(thumb, "sf-rw-thumb");
	ui.set_attr(thumb, "aria-hidden", "true");
	ui.append(seg, thumb);
	let option = |ui: &mut Ui<A>, label: &str| {
		let b = ui.create(Tag::Button);
		ui.add_class(b, "sf-rw-opt");
		ui.add_class(b, "tp-press");
		ui.set_attr(b, "role", "radio");
		ui.append_text(b, label);
		ui.append(seg, b);
		b
	};
	let prompts = option(ui, &tr!("rewind.prompts"));
	let every = option(ui, &tr!("rewind.every_step"));
	let seg = [seg, prompts, every];
	for (b, dir) in steppers {
		cx.on(b, EventKind::Click, move |st, _, ev| {
			ev.stop();
			st.chrome.rewind.stepped = Some(dir);
			st.dirty = true;
		});
	}
	for (b, on) in [(prompts, false), (every, true)] {
		cx.on(b, EventKind::Click, move |st, ui, ev| {
			ev.stop();
			if st.chrome.rewind.every != on {
				st.chrome.rewind.every = on;
				draw_mode(ui, seg, on);
				st.out.push(Output::Haptic(Haptic::Selection));
			}
		});
	}
	Pad { el, at, shown: String::new(), seg, primary: None }
}

/// Shows the segmented control's choice: `.sf-rw-every` slides its thumb.
fn draw_mode<A: 'static>(ui: &mut Ui<A>, [seg, prompts, every]: [NodeId; 3], on: bool) {
	ui.toggle_class(seg, "sf-rw-every", on);
	ui.set_attr(prompts, "aria-checked", if on { "false" } else { "true" });
	ui.set_attr(every, "aria-checked", if on { "true" } else { "false" });
}

/// Draws the pills leading `strip` (`None`: drops them).
fn sync_pills<A: HasUi>(cx: &mut Cx<'_, A>, strip: Option<&Node>) -> bool {
	let host = strip.and_then(|n| cx.st.nodes.get(n.id())).map(|m| m.el);
	let old = cx
		.st
		.chrome
		.rewind
		.pills
		.take()
		.filter(|p| cx.ui.contains(p.el));
	let (Some(strip), Some(host)) = (strip, host) else {
		return old.is_some_and(|p| {
			cx.ui.remove(p.el);
			true
		});
	};
	let doc = cx.doc();
	let branches: Vec<Branch> = doc
		.children(strip)
		.filter(|n| role(n) == Some(BRANCH))
		.map(|col| branch(doc, col))
		.collect();
	let mut changed = old.is_none();
	let mut pills = old.unwrap_or_else(|| {
		let el = cx.ui.create(Tag::Div);
		cx.ui.add_class(el, "sf-deco");
		cx.ui.add_class(el, "sf-rw-pills");
		cx.ui.set_attr(el, "role", "tablist");
		cx.ui.set_attr(el, "aria-label", tr!("rewind.branches"));
		Pills { el, drawn: Vec::new(), nodes: Vec::new() }
	});
	if pills.drawn != branches {
		cx.ui.clear_children(pills.el);
		pills.nodes = branches
			.iter()
			.enumerate()
			.map(|(i, b)| mount_pill(cx, pills.el, i, b))
			.collect();
		pills.drawn = branches;
		changed = true;
	}
	if cx.ui.children(host).first() != Some(&pills.el) {
		let first = cx.ui.children(host).first().copied();
		cx.ui.insert_before(host, pills.el, first);
		changed = true;
	}
	draw_active(cx.ui, &pills.nodes, cx.st.chrome.rewind.fork);
	cx.st.chrome.rewind.pills = Some(pills);
	changed
}

/// Creates pill `i` for `branch` in `parent`; a tap slides omp to it.
fn mount_pill<A: HasUi>(cx: &mut Cx<'_, A>, parent: NodeId, i: usize, branch: &Branch) -> NodeId {
	let ui = &mut *cx.ui;
	let b = ui.create(Tag::Button);
	ui.add_class(b, "sf-rw-pill");
	ui.add_class(b, "tp-press");
	ui.set_attr(b, "role", "tab");
	ui.set_attr(b, "title", branch.label.clone());
	chips::append_icon(ui, b, Icon::Branch);
	for (class, text) in [("sf-rw-pill-n", &branch.n), ("sf-rw-pill-label", &branch.label)] {
		let s = ui.create(Tag::Span);
		ui.add_class(s, class);
		ui.append_text(s, text);
		ui.append(b, s);
	}
	ui.append(parent, b);
	cx.on(b, EventKind::Click, move |st: &mut State, ui, ev| {
		ev.stop();
		let Some(from) = st.chrome.rewind.fork.filter(|&from| from != i) else {
			return;
		};
		st.out.push(Output::Press(slide(from, i)));
		st.out.push(Output::Haptic(Haptic::Selection));
		// Tinted at once; omp's redraw confirms it.
		st.chrome.rewind.fork = Some(i);
		if let Some(pills) = &st.chrome.rewind.pills {
			draw_active(ui, &pills.nodes, Some(i));
		}
	});
	b
}

/// Marks pill `active` as the branch shown.
fn draw_active<A: 'static>(ui: &mut Ui<A>, pills: &[NodeId], active: Option<usize>) {
	for (i, &el) in pills.iter().enumerate() {
		let on = active == Some(i);
		ui.toggle_class(el, "sf-on", on);
		ui.set_attr(el, "aria-selected", if on { "true" } else { "false" });
	}
}

/// Branch column `col`'s pill: its head's `i/n`, and its first prompt, else
/// what the head calls it (`current`).
fn branch(doc: &Document, col: &Node) -> Branch {
	let head = doc
		.children(col)
		.find(|n| role(n) == Some(HEAD))
		.map_or_default(|n| Props(n.props()).spans_or_text());
	let n = head
		.iter()
		.map(|s| s.t.trim())
		.find(|t| is_position(t))
		.unwrap_or_default()
		.to_owned();
	let named = head
		.last()
		.map_or_default(|s| s.t.trim_start_matches([' ', '·']).trim().to_owned());
	let prompt = find(doc, col, &|n: &Node| part::chat(n) == Some(Chat::Prompt))
		.and_then(|user| find(doc, user, &|n: &Node| n.kind() == Kind::Md))
		.and_then(|md| md.text().lines().map(str::trim).find(|l| !l.is_empty()))
		.map(str::to_owned);
	Branch { n, label: prompt.unwrap_or(named) }
}

/// What the pad's position shows: omp's (`4/10`, the text after the bar's
/// title) as `turn 4/10`, or its own words (`no matches`) as they are.
fn position(doc: &Document, bar: &Node) -> String {
	let at = doc
		.children(bar)
		.filter(|n| n.kind() == Kind::Text)
		.nth(1)
		.map_or_default(|n| text::plain(&Props(n.props()).spans_or_text()));
	let at = at.trim();
	if is_position(at) {
		tr!("rewind.rewind_turn", number = at)
	} else {
		at.to_owned()
	}
}

/// `4/10`, or `-/3` while the filter's matches leave the selection out.
fn is_position(t: &str) -> bool {
	t.split_once('/').is_some_and(|(a, b)| {
		(a == "-" || (!a.is_empty() && a.bytes().all(|c| c.is_ascii_digit())))
			&& !b.is_empty()
			&& b.bytes().all(|c| c.is_ascii_digit())
	})
}

/// A node's `role` prop.
fn role(n: &Node) -> Option<&str> {
	Props(n.props()).str("role")
}

/// Whether `block` is the page's caption over the turn it continues from
/// ([`HERE`]): it annotates the block after it, which the work fold
/// ([`crate::fold`]) reads through to when that block answers a run.
pub fn is_caption(block: &Node) -> bool {
	role(block) == Some(HERE)
}

/// Whether `block` is the page's mark beside a turn where the conversation
/// branches ([`FORK`]): it draws in the gutter, so the work fold
/// ([`crate::fold`]) passes over it.
pub fn is_fork(block: &Node) -> bool {
	role(block) == Some(FORK)
}

/// Where ↑ (`up`) or ↓ takes the page while its pick is among the steps a
/// work fold holds in one line (`+58`): the node whose click picks the item
/// past the line ([`fold::past_held`]), where omp would step through every
/// step it holds, a press each. `None` off the page or elsewhere on it: the
/// key is omp's.
pub fn past_held<'d>(st: &State, surface: &'d Surface, up: bool) -> Option<&'d Node> {
	if surface.role() != Some(PAGE) {
		return None;
	}
	fold::past_held(st, surface.doc(), up)
}

/// Takes ↑ (`up`) or ↓ where [`past_held`] has a node: picks it on the next
/// sync. False when the key is omp's.
pub fn skip_held(st: &mut State, surface: &Surface, up: bool) -> bool {
	let Some(node) = past_held(st, surface, up) else {
		return false;
	};
	queue_act(st, node.id(), None, PICK, Modifiers::default());
	true
}

/// The node whose click picks the item right before `node`: the nearest
/// earlier sibling taking a pick ([`item`], its last part), of `node` or of
/// its nearest ancestor under `main` that has one.
pub fn before<'d>(doc: &'d Document, mut node: &'d Node) -> Option<&'d Node> {
	while node.id() != "main" {
		let parent = doc.get(node.parent()?)?;
		let kids: Vec<&Node> = doc.children(parent).collect();
		let at = kids.iter().position(|k| k.id() == node.id())?;
		if let Some(found) = kids[..at].iter().rev().find_map(|k| item(doc, k, false)) {
			return Some(found);
		}
		node = parent;
	}
	None
}

/// The node of `node` whose click picks its first item (`first`) or its
/// last: that part of a reply taking a pick, else `node` when it takes one.
pub fn item<'d>(doc: &'d Document, node: &'d Node, first: bool) -> Option<&'d Node> {
	let mut parts = doc.children(node).filter(|k| picks(k));
	let part = if first { parts.next() } else { parts.last() };
	part.or_else(|| picks(node).then_some(node))
}

/// Whether a click on `node` moves the page's pick ([`PICK`]).
fn picks(node: &Node) -> bool {
	Props(node.props())
		.obj("actions")
		.and_then(|a| a.str("click"))
		== Some(PICK)
}

fn picked(node: &Node) -> bool {
	Props(node.props()).str("mark") == Some("pick")
}

/// Navigation changes marks, not focus. Search only branches changed since the
/// last frame.
fn moved_pick<'d>(doc: &'d Document, node: &'d Node, since: u64) -> Option<&'d Node> {
	if node.subtree() <= since {
		return None;
	}
	if picked(node) {
		return Some(node);
	}
	doc.children(node)
		.find_map(|kid| moved_pick(doc, kid, since))
}

/// The first node under `root` (itself included), depth first, that `want`s.
fn find<'d>(doc: &'d Document, root: &'d Node, want: &dyn Fn(&Node) -> bool) -> Option<&'d Node> {
	if want(root) {
		return Some(root);
	}
	doc.children(root).find_map(|kid| find(doc, kid, want))
}

#[cfg(test)]
mod tests {
	use stencil_term::Key;

	use super::{Dir, is_position, slide, step};

	#[test]
	fn rewind_steppers_step_prompts_by_default_and_every_target_on_request() {
		assert_eq!(step(Dir::Up, false, None), Key::Left, "Prompts: the previous user turn");
		assert_eq!(step(Dir::Down, false, None), Key::Right, "Prompts: the next user turn");
		assert_eq!(step(Dir::Up, true, None), Key::Up, "Every step: the previous target");
		assert_eq!(step(Dir::Down, true, None), Key::Down, "Every step: the next target");
	}

	#[test]
	fn rewind_steppers_at_a_fork_never_press_the_arrows_that_slide_branches() {
		// At a fork ←/→ only slide between branches: both steppers step.
		assert_eq!(step(Dir::Up, false, Some(0)), Key::Up);
		assert_eq!(step(Dir::Down, false, Some(0)), Key::Down);
		assert_eq!(step(Dir::Up, false, Some(1)), Key::Up);
		assert_eq!(step(Dir::Down, false, Some(2)), Key::Down);
		assert_eq!(step(Dir::Up, true, Some(1)), Key::Up);
	}

	#[test]
	fn rewind_pill_tap_presses_one_arrow_per_branch_toward_it() {
		assert_eq!(slide(0, 1), vec![Key::Right]);
		assert_eq!(slide(0, 2), vec![Key::Right, Key::Right]);
		assert_eq!(slide(2, 0), vec![Key::Left, Key::Left]);
		assert_eq!(slide(1, 1), Vec::<Key>::new(), "the active pill presses nothing");
	}

	#[test]
	fn rewind_position_reads_omps_counter_and_nothing_else() {
		assert!(is_position("4/10"));
		assert!(is_position("-/3"));
		assert!(!is_position("no matches"));
		assert!(!is_position("/3"));
		assert!(!is_position("4/"));
	}
}
