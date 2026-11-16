//! Thought chains ([`sync`]): finished thoughts that follow one another read as
//! one.
//!
//! In `main`, a chat sends every thinking block as its own thought section
//! (chat part `thought`), so a model that thinks, calls a quiet tool (a
//! `todo` whose card a later one displaces) and thinks again leaves two
//! "Thought for 1s" disclosures in a row. Sections chain when they are
//! siblings in one reply (a `col` or `message` shaped as one,
//! [`part::reply_shaped`]), or one ends a message and the next opens the
//! message right after it. Anything else between them ends the chain, and a
//! live thought ([`part::live`]) joins once it finishes.
//!
//! The program keeps one section per thought; the view draws the chain:
//! - the lead (`sf-thought-lead`) keeps its disclosure, its head reading the
//!   chain's summed `took` from a `span.sf-deco.sf-thought-sum`;
//! - the rest (`sf-thought-more`) lose their heads and open and close with the
//!   lead ([`follow`]), each flip reaching the program as that section's own
//!   `toggle`, so omp's collapse state stays in step;
//! - a message whose first child follows the lead (`sf-thought-tail`) closes
//!   the gap to it while the chain is open; one holding nothing else hides
//!   while it is folded (`sf-thought-gone`).
//!
//! Under Tern's "Expand thoughts" ([`crate::Env::expand_thoughts`]) no
//! thought folds, so every chain stays open: its messages sit against one
//! another and its heads hide.

use rustc_hash::FxHashSet;
use stencil_term::{
	Document, Kind, Node,
	surface::part::{self, Chat},
};
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	clock::{self, Format},
	kinds::layout,
	props::Props,
	view::{Cx, State},
};

/// A chain drawn, keyed in [`State::thoughts`] by its lead section's id.
pub struct Chain {
	/// The sections after the lead, in order.
	more:  Vec<String>,
	/// Messages whose first child follows the lead.
	tails: Vec<String>,
	/// Messages holding only followers.
	gone:  Vec<String>,
	/// "Thought for 3s".
	label: String,
	/// The label's element in the lead's head, once drawn.
	sum:   Option<NodeId>,
}

impl Chain {
	/// Whether the lead or any section or message of the chain is drawn.
	fn drawn(&self, lead: &str, st: &State) -> bool {
		std::iter::once(lead)
			.chain(
				self
					.more
					.iter()
					.chain(&self.tails)
					.chain(&self.gone)
					.map(String::as_str),
			)
			.any(|id| st.nodes.contains_key(id))
	}
}

/// Finds, marks and labels the chains among `main`'s blocks.
///
/// Runs after the blocks are drawn, and opens or folds every follower with
/// its lead. Without `rescan` (only the blocks mounted changed, not what a
/// chain reads of them) the chains found stand and only take their marks and
/// labels again.
pub fn sync<A: HasUi>(cx: &mut Cx<'_, A>, main: &Node, rescan: bool) {
	let mut found: Vec<(String, Chain)> = if rescan {
		rescan_chains(cx, main)
	} else {
		cx.st.thoughts.drain().collect()
	};
	// A chain virtualized away has no label or marks to draw and no
	// follower to open or fold: the sync mounting one of its blocks does.
	let doc = cx.doc();
	let mut open = Vec::new();
	for (lead, chain) in &mut found {
		if !chain.drawn(lead, cx.st) {
			chain.sum = None;
			continue;
		}
		draw_sum(cx.ui, cx.st, lead, chain);
		open.push((lead.clone(), doc.get(lead).is_some_and(|n| !cx.collapsed(n))));
	}
	cx.st.thoughts.extend(found);
	for (lead, open) in open {
		follow(cx.ui, cx.st, &lead, !open);
	}
}

/// The chains among `main`'s blocks, found again: the marks of the chains
/// drawn before that no chain wants any more go, and a lead kept keeps its
/// drawn label.
fn rescan_chains<A: HasUi>(cx: &mut Cx<'_, A>, main: &Node) -> Vec<(String, Chain)> {
	let mut found = chains(cx.doc(), main);
	let old = std::mem::take(&mut cx.st.thoughts);
	let leads: FxHashSet<&str> = found.iter().map(|(lead, _)| lead.as_str()).collect();
	let more: FxHashSet<&str> = found
		.iter()
		.flat_map(|(_, c)| c.more.iter().map(String::as_str))
		.collect();
	let tails: FxHashSet<&str> = found
		.iter()
		.flat_map(|(_, c)| c.tails.iter().map(String::as_str))
		.collect();
	let gone: FxHashSet<&str> = found
		.iter()
		.flat_map(|(_, c)| c.gone.iter().map(String::as_str))
		.collect();
	// Marks no chain wants any more go (toggled off, not removed and added
	// again, so a mark that stays never restarts a transition).
	let mut sums = Vec::new();
	for (lead, chain) in old {
		let el = |id: &str| cx.st.nodes.get(id).map(|m| m.el);
		if leads.contains(lead.as_str()) {
			sums.push((lead, chain.sum));
		} else {
			if let Some(e) = el(&lead) {
				cx.ui.toggle_class(e, "sf-thought-lead", false);
			}
			if let Some(sum) = chain.sum.filter(|&s| cx.ui.contains(s)) {
				cx.ui.remove(sum);
			}
		}
		let unmark = |ids: &[String], keep: &FxHashSet<&str>, class: &str, ui: &mut Ui<A>| {
			for id in ids.iter().filter(|id| !keep.contains(id.as_str())) {
				if let Some(e) = el(id) {
					ui.toggle_class(e, class, false);
				}
			}
		};
		unmark(&chain.more, &more, "sf-thought-more", cx.ui);
		unmark(&chain.tails, &tails, "sf-thought-tail", cx.ui);
		unmark(&chain.gone, &gone, "sf-thought-gone", cx.ui);
	}
	for (lead, chain) in &mut found {
		chain.sum = sums.iter().find(|(l, _)| l == lead).and_then(|(_, s)| *s);
	}
	found
}

/// The lead of the chain section `id` follows, whose disclosure opens it;
/// `None` when it follows none ([`crate::find`] opens a match's section).
pub fn lead_of<'a>(st: &'a State, id: &str) -> Option<&'a str> {
	st.thoughts
		.iter()
		.find(|(_, chain)| chain.more.iter().any(|m| m == id))
		.map(|(lead, _)| lead.as_str())
}

/// Opens or folds the followers of the chain led by `lead` with it (now
/// `collapsed`), and shows the chain's messages accordingly. A no-op for
/// sections that lead no chain.
pub fn follow<A: 'static>(ui: &mut Ui<A>, st: &mut State, lead: &str, collapsed: bool) {
	let Some(chain) = st.thoughts.get(lead) else {
		return;
	};
	let more = chain.more.clone();
	for id in &more {
		if st.nodes.get(id).and_then(layout::collapsed) == Some(!collapsed) {
			st.toggle(ui, id);
		}
	}
	let Some(chain) = st.thoughts.get(lead) else {
		return;
	};
	let el = |id: &str| st.nodes.get(id).map(|m| m.el);
	if let Some(e) = el(lead) {
		ui.toggle_class(e, "sf-thought-lead", true);
	}
	for (ids, class, on) in [
		(&chain.more, "sf-thought-more", true),
		(&chain.tails, "sf-thought-tail", !collapsed),
		(&chain.gone, "sf-thought-gone", collapsed),
	] {
		for id in ids {
			if let Some(e) = el(id) {
				ui.toggle_class(e, class, on);
			}
		}
	}
}

/// Puts the chain's label into its lead's head (the lead may have been
/// drawn again, or virtualized away: then it waits for the next sync).
fn draw_sum<A: 'static>(ui: &mut Ui<A>, st: &State, lead: &str, chain: &mut Chain) {
	let Some(title) = st.nodes.get(lead).and_then(layout::title) else {
		chain.sum = None;
		return;
	};
	let sum = if let Some(sum) = chain
		.sum
		.filter(|&s| ui.contains(s) && ui.parent(s) == Some(title))
	{
		sum
	} else {
		let sum = ui.create(Tag::Span);
		ui.add_class(sum, "sf-deco");
		ui.add_class(sum, "sf-thought-sum");
		ui.append(title, sum);
		sum
	};
	ui.set_text(sum, &chain.label);
	chain.sum = Some(sum);
}

/// The chains among `main`'s blocks (two sections or more), by lead id.
fn chains(doc: &Document, main: &Node) -> Vec<(String, Chain)> {
	let mut out = Vec::new();
	// The chain growing: its sections with their messages and `took`.
	let mut cur: Vec<(&str, &str, Option<f64>)> = Vec::new();
	for id in main.children() {
		let Some(block) = doc.get(id).filter(|b| message(b)) else {
			close(doc, &mut out, &mut cur);
			continue;
		};
		let mut empty = true;
		for kid in doc.children(block) {
			empty = false;
			let p = Props(kid.props());
			if kid.kind() == Kind::Section
				&& part::chat(kid) == Some(Chat::Thought)
				&& !part::live(kid)
			{
				cur.push((kid.id(), block.id(), p.num("took")));
			} else {
				close(doc, &mut out, &mut cur);
			}
		}
		if empty {
			close(doc, &mut out, &mut cur);
		}
	}
	close(doc, &mut out, &mut cur);
	out
}

/// Whether `block` is a reply-shaped message ([`part::reply_shaped`]).
fn message(block: &Node) -> bool {
	matches!(block.kind(), Kind::Col | Kind::Message) && part::reply_shaped(block)
}

/// Ends the chain in `cur`, keeping it when it has two sections or more.
fn close(doc: &Document, out: &mut Vec<(String, Chain)>, cur: &mut Vec<(&str, &str, Option<f64>)>) {
	let links = std::mem::take(cur);
	let [(lead, lead_block, _), rest @ ..] = links.as_slice() else {
		return;
	};
	if rest.is_empty() {
		return;
	}
	let mut tails = Vec::new();
	let mut gone = Vec::new();
	let mut prev = *lead_block;
	for &(_, block, _) in rest {
		if block == prev {
			continue;
		}
		prev = block;
		// A section opening another message is its first child.
		tails.push(block.to_owned());
		let all = rest.iter().filter(|(_, b, _)| *b == block).count();
		if doc.get(block).is_some_and(|b| b.children().len() == all) {
			gone.push(block.to_owned());
		}
	}
	let took = links.iter().filter_map(|&(_, _, t)| t).reduce(|a, b| a + b);
	let chain = Chain {
		more: rest.iter().map(|&(id, ..)| id.to_owned()).collect(),
		tails,
		gone,
		label: label(took),
		sum: None,
	};
	out.push(((*lead).to_owned(), chain));
}

/// "Thought for 3s" as omp words a single thought (whole seconds, at least
/// one, under a minute), or "Thought" when no section says how long.
fn label(took: Option<f64>) -> String {
	match took {
		None => String::from("Thought"),
		Some(ms) if ms < 60_000.0 => format!("Thought for {}s", (ms / 1000.0).round().max(1.0)),
		Some(ms) => format!("Thought for {}", clock::format(ms, Format::Short)),
	}
}
