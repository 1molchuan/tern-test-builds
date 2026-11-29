//! The work fold ([`Env::fold_work`]).
//!
//! Consecutive `main` blocks that are the agent's work — tool calls and
//! thinking-only replies, with the notes that follow a tool (chat part
//! `note`, omp's Spotlight notices and usage lines) and the empty replies of
//! requests that only called tools — under one
//! "Worked for 12.3s · Web search ×2 · Read · 2 thoughts" disclosure, so the
//! answer reads as a conversation. The duration sums the blocks' `took` (a
//! tool's, or a thought's on its thinking section), none when no block has
//! one.
//!
//! The view owns the heads: a `div.sf-deco.sf-work-head` in `main` right
//! before a run's first block (`place` leaves `.sf-deco` children alone). A
//! run of fewer than two blocks gets none. A finished run (another block
//! follows it) starts folded, one still growing at the tail starts open, and
//! a click or ⏎ remembers the user's choice by the run's first block id.
//! A run's blocks carry `sf-work`, folded ones `sf-folded`
//! (`omp-transcript.css` hides the second, each chat sheet may group the
//! first). A folded block has no box, so `main`'s virtual container takes
//! it as no room ([`stencil_ui::Extents::record_none`]); a head is no item
//! of it, and the engine counts it toward the item it precedes, the run's
//! first block, as it does every child between two items.
//!
//! [`Env::fold_work`]: crate::Env::fold_work

use std::fmt::Write as _;

use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_term::{
	Document, Kind, Node,
	surface::part::{self, Chat},
};
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, HasUi, Key, NodeId, Tag, Ui};

use crate::{
	clock::{self, Format},
	kinds::chips,
	props::Props,
	view::{self, Cx, State},
};

/// A run's head, keyed in [`Transcript::folds`](crate::view::Transcript::folds)
/// by the run's first block id.
pub struct Head {
	/// The head element.
	pub el:  NodeId,
	/// Its label.
	label:   NodeId,
	/// The run's blocks, first to last.
	pub ids: Vec<String>,
	/// Another block follows the run.
	done:    bool,
	/// The user's choice, once they made one.
	open:    Option<bool>,
}

impl Head {
	/// Whether the run shows its blocks.
	fn open(&self) -> bool {
		self.open.unwrap_or(!self.done)
	}
}

/// One run of work blocks, from the document.
struct Run {
	/// Its blocks.
	ids:   Vec<String>,
	/// "Worked for 12.3s · …".
	label: String,
	/// Another block follows it.
	done:  bool,
}

/// What a work block adds to its run's label.
struct Work {
	/// What it is.
	what: What,
	/// How long it took (ms), when the program says.
	took: Option<f64>,
}

/// A work block's kind, for its run's label.
enum What {
	/// A tool call titled so.
	Tool(String),
	/// This many thoughts.
	Thoughts(usize),
	/// A note on the block before it (a Spotlight notice, a usage line) or a
	/// reply holding nothing ([`empty_reply`]): it goes with its run, adding
	/// nothing to the label or the count.
	Note,
}

/// Heads, folds and places the runs of `main`'s blocks in `region`.
///
/// A sweep removes every head and mark when folding is off; runs after
/// `main`'s blocks are placed. Without `rescan` (only the blocks mounted
/// changed, not what a run reads of them) the runs drawn stand: their marks
/// and heads follow the blocks mounted now.
pub fn sync<A: HasUi>(cx: &mut Cx<'_, A>, main: &Node, region: NodeId, rescan: bool) {
	if !rescan {
		let st = &*cx.st;
		for key in st.transcript.folds.keys() {
			apply(cx.ui, st, key);
			place(cx.ui, st, key, region);
		}
		return;
	}
	let runs = if cx.env.fold_work {
		runs(cx.doc(), main)
	} else {
		Vec::new()
	};
	let keep: HashSet<&str> = runs.iter().map(|r| r.ids[0].as_str()).collect();
	let ui = &mut *cx.ui;
	cx.st.transcript.folds.retain(|key, head| {
		let kept = keep.contains(key.as_str());
		if !kept && ui.contains(head.el) {
			ui.remove(head.el);
		}
		kept
	});
	// Blocks outside every run lose the marks (toggling, not remove + add,
	// so a mark that stays never restarts its arrival).
	let work: HashSet<&str> = runs
		.iter()
		.flat_map(|r| r.ids.iter().map(String::as_str))
		.collect();
	for id in main.children() {
		if work.contains(&**id) {
			continue;
		}
		if let Some(m) = cx.st.nodes.get(&**id) {
			cx.ui.toggle_class(m.el, "sf-folded", false);
			cx.ui.toggle_class(m.el, "sf-work", false);
		}
	}
	for run in runs {
		let key = run.ids[0].clone();
		if !cx.st.transcript.folds.contains_key(&key) {
			let head = build(cx, &key);
			cx.st.transcript.folds.insert(key.clone(), head);
		}
		if let Some(head) = cx.st.transcript.folds.get_mut(&key) {
			head.ids = run.ids;
			head.done = run.done;
			cx.ui.set_text(head.label, &run.label);
			cx.ui.set_attr(head.el, "aria-label", run.label);
		}
		apply(cx.ui, cx.st, &key);
		place(cx.ui, cx.st, &key, region);
	}
}

/// Mounts a head for the run starting at `key`, with its toggle handlers.
fn build<A: HasUi>(cx: &mut Cx<'_, A>, key: &str) -> Head {
	let ui = &mut *cx.ui;
	let el = ui.create(Tag::Div);
	ui.add_class(el, "sf-deco");
	ui.add_class(el, "sf-work-head");
	ui.set_attr(el, "role", "button");
	ui.set_attr(el, "tabindex", "0");
	let label = ui.create(Tag::Span);
	ui.add_class(label, "sf-work-label");
	ui.append(el, label);
	let chev = ui.create(Tag::Span);
	ui.add_class(chev, "sf-chev");
	ui.set_attr(chev, "aria-hidden", "true");
	chips::set_icon(ui, chev, Some(Icon::Chev));
	ui.append(el, chev);
	let id = key.to_owned();
	cx.on(el, EventKind::Click, move |st: &mut State, ui, ev| {
		ev.stop();
		if !view::click_selected(ui) {
			flip(ui, st, &id);
		}
	});
	let id = key.to_owned();
	cx.on(el, EventKind::KeyDown, move |st: &mut State, ui, ev| {
		if matches!(ev.key, Some(Key::Enter | Key::Space)) {
			ev.prevent();
			flip(ui, st, &id);
		}
	});
	Head { el, label, ids: Vec::new(), done: false, open: None }
}

/// The user folds or unfolds the run starting at `key`.
fn flip<A: 'static>(ui: &mut Ui<A>, st: &mut State, key: &str) {
	let Some(head) = st.transcript.folds.get_mut(key) else {
		return;
	};
	head.open = Some(!head.open());
	apply(ui, st, key);
	// The blocks' heights changed: measure `main` again.
	st.refit.push(String::from("main"));
	st.dirty = true;
}

/// Opens the folded run holding block `id` (the host's find shows a match
/// in it, [`crate::find`]); true when it was folded.
pub fn open<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: &str) -> bool {
	let Some(key) = st
		.transcript
		.folds
		.iter()
		.find(|(_, head)| !head.open() && head.ids.iter().any(|b| b == id))
		.map(|(key, _)| key.clone())
	else {
		return false;
	};
	flip(ui, st, &key);
	true
}

/// Shows the run starting at `key` open or folded.
fn apply<A: 'static>(ui: &mut Ui<A>, st: &State, key: &str) {
	let Some(head) = st.transcript.folds.get(key) else {
		return;
	};
	let open = head.open();
	ui.toggle_class(head.el, "open", open);
	ui.set_attr(head.el, "aria-expanded", if open { "true" } else { "false" });
	ui.set_attr(
		head.el,
		"title",
		if open {
			tr!("fold.fold_the_work")
		} else {
			tr!("fold.show_the_work")
		},
	);
	for id in &head.ids {
		if let Some(m) = st.nodes.get(id) {
			ui.toggle_class(m.el, "sf-work", true);
			ui.toggle_class(m.el, "sf-folded", !open);
		}
	}
}

/// Puts the head right before its run's first block, or takes it out while
/// that block isn't mounted (virtualized away).
fn place<A: 'static>(ui: &mut Ui<A>, st: &State, key: &str, region: NodeId) {
	let Some(head) = st.transcript.folds.get(key) else {
		return;
	};
	match st
		.nodes
		.get(key)
		.map(|m| m.el)
		.filter(|&el| ui.parent(el) == Some(region))
	{
		Some(first) => {
			let kids = ui.children(region);
			let at = kids.iter().position(|&c| c == first);
			if at.and_then(|i| i.checked_sub(1)).map(|i| kids[i]) != Some(head.el) {
				ui.insert_before(region, head.el, Some(first));
			}
		},
		None => {
			if ui.parent(head.el).is_some() {
				ui.detach(head.el);
			}
		},
	}
}

/// The runs of work blocks among `main`'s children (two blocks or more).
fn runs(doc: &Document, main: &Node) -> Vec<Run> {
	let kids = main.children();
	let mut out = Vec::new();
	let mut cur: Vec<(String, Work)> = Vec::new();
	for (i, id) in kids.iter().enumerate() {
		let node = doc.get(id);
		let note = || {
			node.is_some_and(|n| part::chat(n) == Some(Chat::Note) || usage(doc, n) || empty_reply(n))
		};
		match node.and_then(|n| work(doc, n)) {
			Some(w) => cur.push(((**id).to_owned(), w)),
			None if !cur.is_empty() && note() => {
				cur.push(((**id).to_owned(), Work { what: What::Note, took: None }));
			},
			None => close(&mut out, &mut cur, true),
		}
		if i + 1 == kids.len() {
			close(&mut out, &mut cur, false);
		}
	}
	out
}

/// Whether `block` is omp's usage line for the request before it: a `col`
/// holding its `omp.usage.turn` row, which the chat sheets hang under the
/// block before it as a hover footer.
fn usage(doc: &Document, block: &Node) -> bool {
	block.kind() == Kind::Col
		&& doc
			.children(block)
			.next()
			.is_some_and(|row| Props(row.props()).str("role") == Some("omp.usage.turn"))
}

/// Whether `block` is a reply holding nothing: omp sends one for every
/// request, and a request that only called tools leaves it empty between
/// their cards. It shows nothing, so it must not split the run around it.
fn empty_reply(block: &Node) -> bool {
	part::chat(block) == Some(Chat::Reply) && block.children().is_empty()
}

/// Ends the run in `cur`, keeping it when it has two work blocks or more
/// (notes don't count).
fn close(out: &mut Vec<Run>, cur: &mut Vec<(String, Work)>, done: bool) {
	let run = std::mem::take(cur);
	if run
		.iter()
		.filter(|(_, w)| !matches!(w.what, What::Note))
		.count()
		< 2
	{
		return;
	}
	let label = label(run.iter().map(|(_, w)| w));
	out.push(Run { ids: run.into_iter().map(|(id, _)| id).collect(), label, done });
}

/// "Worked for 12.3s · Web search ×2 · Read · 2 thoughts": the summed `took`
/// (left out when no block has one), tools by title in order of first use,
/// then the thoughts.
fn label<'a>(works: impl Iterator<Item = &'a Work>) -> String {
	let mut tools: Vec<(&str, usize)> = Vec::new();
	let mut thoughts = 0;
	let mut took: Option<f64> = None;
	for w in works {
		if let Some(t) = w.took {
			took = Some(took.unwrap_or(0.0) + t);
		}
		match &w.what {
			What::Tool(title) => match tools.iter_mut().find(|(t, _)| *t == title) {
				Some((_, n)) => *n += 1,
				None => tools.push((title, 1)),
			},
			What::Thoughts(n) => thoughts += n,
			What::Note => {},
		}
	}
	let mut s = took.map_or_else(
		|| tr!("fold.worked").into_owned(),
		|ms| tr!("fold.worked_for", duration = clock::format(ms, Format::Short)),
	);
	for (title, n) in tools {
		s.push_str(" · ");
		s.push_str(title);
		if n > 1 {
			let _ = write!(s, " ×{n}");
		}
	}
	if thoughts != 0 {
		s.push_str(&tr!("fold.thoughts", count = thoughts));
	}
	s
}

/// What `node` is as work: a tool call (the `tool` kind, or an omp tool
/// card, [`part::omp_tool`]) or a reply holding only thoughts; `None` for
/// everything else (messages, answers, notices).
fn work(doc: &Document, node: &Node) -> Option<Work> {
	let p = Props(node.props());
	let tool = |title: &str| Work { what: What::Tool(title.to_owned()), took: p.num("took") };
	match node.kind() {
		Kind::Tool => Some(
			p.str("title")
				.or_else(|| p.str("name"))
				.map_or_else(|| tool(&tr!("fold.tool")), tool),
		),
		Kind::Card => part::omp_tool(node).map(tool),
		Kind::Col | Kind::Message if part::chat(node) == Some(Chat::Reply) => {
			let kids: Vec<&Node> = doc.children(node).collect();
			if kids.is_empty() || !kids.iter().all(|n| view::is_thought(n)) {
				return None;
			}
			// Each thought's section carries its own `took`.
			let took = kids
				.iter()
				.filter_map(|n| Props(n.props()).num("took"))
				.reduce(|a, b| a + b);
			Some(Work { what: What::Thoughts(kids.len()), took })
		},
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::{What, Work, label};

	fn work(what: What, took: Option<f64>) -> Work {
		Work { what, took }
	}

	#[test]
	fn label_groups_tools_by_title_in_first_use_order_then_thoughts() {
		let works = [
			work(What::Thoughts(1), None),
			work(What::Tool("Web search".into()), None),
			work(What::Tool("Read".into()), None),
			work(What::Tool("Web search".into()), None),
			work(What::Thoughts(2), None),
		];
		assert_eq!(label(works.iter()), "Worked · Web search ×2 · Read · 3 thoughts");
	}

	#[test]
	fn label_sums_took_over_tools_and_thoughts_skipping_blocks_without_one() {
		let works = [
			work(What::Thoughts(1), Some(4_000.0)),
			work(What::Tool("Read".into()), Some(1_500.0)),
			work(What::Tool("Read".into()), None),
			work(What::Tool("Web search".into()), Some(66_500.0)),
		];
		assert_eq!(label(works.iter()), "Worked for 1m 12s · Read ×2 · Web search · 1 thought");
	}
}
