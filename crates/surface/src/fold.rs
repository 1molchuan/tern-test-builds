//! The work fold ([`Env::fold_work`]).
//!
//! Consecutive `main` blocks that are the agent's work read as steps under
//! one "Worked for 12.3s" head, so the answer reads as a conversation and
//! the work stays legible while it runs. A step is a tool call or a reply
//! holding only thoughts, with the blocks after it that add nothing of their
//! own: notes (chat part `note`, omp's Spotlight notices and usage lines),
//! hidden blocks, the empty replies of requests that only called tools, and
//! thought-only replies right after a thought-only reply (the chain
//! [`crate::thoughts`] draws as one thought). A run of fewer than two steps
//! gets no head. The head's duration sums the steps' `took` (a tool's, or a
//! thought's on its thinking section), none when no step has one.
//!
//! A step reads as one line: the tool's icon and intent (else its title, the
//! command beside it), the command and the time on hover; thoughts read
//! "Thought for 3s" by a brain. A Spotlight note on the step (role
//! `omp.tool.spotlight`) reads as its star and figure ("★ 1.2k",
//! [`spotlight`]) at the line's right end, always shown; a click on the
//! figure runs the note's click action. Which steps show ([`Head::show`]):
//! - a run still growing at the end of `main` shows its last step whole
//!   (`sf-work-now`) under the lines of the [`RECENT`] steps before it;
//! - a finished run (another block follows it) folds to its head;
//! - a click on the head lines up every step, and folds them back;
//! - a click on a line shows its step whole (`sf-work-open`), its disclosure (a
//!   tool's body, a thought) opened: a tool's own head takes the line's place,
//!   a thought reads under its line, whose head it hides; a click on that head
//!   (or line) folds it back, closing what it opened.
//!
//! The view owns the head and the lines: `div.sf-deco` elements in `main`
//! right before the first block of the step they stand for (`place` leaves
//! `.sf-deco` children alone), taken out while that block isn't mounted
//! (virtualized away). A run's blocks carry `sf-work`,
//! those not shown `sf-folded` (`omp-transcript.css` hides them). A folded
//! block has no box, so `main`'s virtual container takes it as no room
//! ([`stencil_ui::Extents::record_none`]); the decorations are no items of
//! it, and the engine counts them toward the item they precede, as it does
//! every child between two items, so a line is its step's extent.
//!
//! [`Env::fold_work`]: crate::Env::fold_work

use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_term::{
	Document, Kind, Node,
	surface::part::{self, Chat},
};
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, HasUi, Key, NodeId, Tag, Ui};

use crate::{
	clock::{self, Format},
	icons,
	kinds::{self, chips},
	props::Props,
	text::{self, Span},
	thoughts,
	view::{self, Cx, State},
};

/// Steps a run still growing shows as lines above its last.
const RECENT: usize = 4;

/// A run's head, keyed in [`Transcript::folds`](crate::view::Transcript::folds)
/// by the run's first block id, with the run as last found and the lines
/// drawn for it.
pub struct Head {
	/// The head element.
	el:     NodeId,
	/// Its label.
	label:  NodeId,
	/// The run's steps, first to last (two or more).
	steps:  Vec<Step>,
	/// Another block follows the run.
	done:   bool,
	/// The user shows every step.
	all:    bool,
	/// The steps the user opened from their lines, by first block id.
	opened: HashSet<String>,
	/// The disclosures opening a step opened, by the step's first block id,
	/// to close again when it folds back.
	opens:  HashMap<String, String>,
	/// The block elements whose heads fold their step back.
	hooked: HashSet<NodeId>,
	/// The lines drawn (for the steps mounted), by their step's first block
	/// id.
	lines:  HashMap<String, Line>,
}

impl Head {
	/// Takes the head and its lines out of the DOM.
	pub fn remove<A: 'static>(self, ui: &mut Ui<A>) {
		let lines = self.lines.into_values().map(|l| l.el);
		for el in std::iter::once(self.el).chain(lines) {
			if ui.contains(el) {
				ui.remove(el);
			}
		}
	}

	/// What step `i` shows.
	fn show(&self, i: usize) -> Show {
		let last = self.steps.len() - 1;
		if !self.done && i == last {
			Show::Now
		} else if !self.all && (self.done || i + RECENT < last) {
			Show::Gone
		} else if self.opened.contains(&self.steps[i].ids[0]) {
			Show::Open
		} else {
			Show::Line
		}
	}
}

/// What a step shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Show {
	/// Nothing: the head holds it.
	Gone,
	/// Its line.
	Line,
	/// Its blocks: the user opened it.
	Open,
	/// Its blocks: a growing run's last step.
	Now,
}

impl Show {
	/// Whether the step's blocks show.
	const fn blocks(self) -> bool {
		matches!(self, Self::Open | Self::Now)
	}

	/// Whether `step`'s line shows: as itself, and as an opened thought's
	/// head (a tool's own head takes its place).
	fn line(self, step: &Step) -> bool {
		self == Self::Line || (self == Self::Open && step.call.is_none())
	}
}

/// One run of steps, from the document.
struct Run {
	/// Its steps (two or more).
	steps: Vec<Step>,
	/// "Worked for 12.3s".
	label: String,
	/// Another block follows it.
	done:  bool,
}

/// A work block with the blocks it carries.
struct Step {
	/// Its blocks, the work block first.
	ids:  Vec<String>,
	/// How long it took (ms), when the program says.
	took: Option<f64>,
	/// The tool call it is; `None`: thoughts.
	call: Option<Call>,
	/// The Spotlight note on it, as its line shows it.
	spot: Option<Spot>,
}

/// A Spotlight note as a line shows it: its star and figure.
struct Spot {
	/// The note's node id: its block stays folded, its click action runs
	/// from the figure.
	id:    String,
	/// The star (the note's icon spans) and the figure ("1.2k").
	spans: Vec<Span>,
	/// The note's `tone` (`accent` applied, `muted` held back).
	tone:  Option<String>,
	/// The note's words, for the tooltip.
	title: String,
}

/// What a tool call's line reads.
struct Call {
	/// The tool's icon.
	icon:   Option<Icon>,
	/// The verb ("Bash"), else the tool's name.
	title:  String,
	/// The model's intent line, when it gave one.
	intent: Option<String>,
	/// The command or target, on one line.
	cmd:    String,
	/// Its `status` (the line's `data-state`).
	status: String,
}

/// What a block is as work.
enum Work {
	/// A tool call and how long it took.
	Call(Call, Option<f64>),
	/// A reply holding only thoughts, how long they took, and whether one
	/// still streams ([`part::live`]).
	Thoughts(Option<f64>, bool),
}

/// A step's line: `div.sf-deco.sf-work-line > div.sf-work-row >
/// [span.sf-work-ic, span.sf-work-text, span.sf-work-cmd, span.sf-work-time,
/// span.sf-work-spot, span.sf-chev]`, `.thought` for thoughts, `.bare`
/// without an intent, `.open` while its step shows.
struct Line {
	el:    NodeId,
	ic:    NodeId,
	text:  NodeId,
	cmd:   NodeId,
	time:  NodeId,
	spot:  NodeId,
	/// The icon drawn.
	icon:  Option<Icon>,
	/// The Spotlight spans drawn.
	spans: Vec<Span>,
}

/// Heads, lines, folds and places the runs of `main`'s blocks in `region`.
///
/// A sweep removes every head and mark when folding is off; runs after
/// `main`'s blocks are placed. Without `rescan` (only the blocks mounted
/// changed, not what a run reads of them) the runs drawn stand: their marks,
/// heads and lines follow the blocks mounted now.
pub fn sync<A: HasUi>(cx: &mut Cx<'_, A>, main: &Node, region: NodeId, rescan: bool) {
	if rescan {
		rescan_runs(cx, main);
	}
	let keys: Vec<String> = cx.st.transcript.folds.keys().cloned().collect();
	for key in &keys {
		mount_lines(cx, key, region);
		hook(cx, key);
		apply(cx.ui, cx.st, key);
		place(cx.ui, cx.st, key, region);
	}
}

/// Hooks the mounted first blocks of the run at `key`'s steps: a click (or
/// ⏎) on such a block's head folds its step back to its line while the
/// user has it open ([`fold_back`]), before the head's own toggle runs.
fn hook<A: HasUi>(cx: &mut Cx<'_, A>, key: &str) {
	let Some(head) = cx.st.transcript.folds.get_mut(key) else {
		return;
	};
	let ui = &*cx.ui;
	head.hooked.retain(|&el| ui.contains(el));
	let nodes = &cx.st.nodes;
	let fresh: Vec<(NodeId, String)> = head
		.steps
		.iter()
		.filter_map(|s| Some((nodes.get(&s.ids[0])?.el, s.ids[0].clone())))
		.filter(|(el, _)| head.hooked.insert(*el))
		.collect();
	for (el, step) in fresh {
		for kind in [EventKind::Click, EventKind::KeyDown] {
			let (key, step) = (key.to_owned(), step.clone());
			cx.on_capture(el, kind, move |st: &mut State, ui, ev| {
				let press = match ev.kind {
					EventKind::Click => !view::click_selected(ui),
					_ => matches!(ev.key, Some(Key::Enter | Key::Space)),
				};
				if press && on_head(ui, ev.target, ev.current) && fold_back(ui, st, &key, &step) {
					ev.stop();
					ev.prevent();
				}
			});
		}
	}
}

/// Whether `target` lies in the head of block `block`: a tool's, card's or
/// section's head between them.
fn on_head<A: 'static>(ui: &Ui<A>, target: NodeId, block: NodeId) -> bool {
	let mut at = Some(target);
	while let Some(el) = at.filter(|&el| el != block) {
		if ["sf-tool-head", "sf-card-head", "sf-section-head"]
			.iter()
			.any(|c| ui.has_class(el, c))
		{
			return true;
		}
		at = ui.parent(el);
	}
	false
}

/// Finds the runs again: the heads and lines no run wants go, blocks outside
/// every run lose the marks, and each head reads its run.
fn rescan_runs<A: HasUi>(cx: &mut Cx<'_, A>, main: &Node) {
	let runs = if cx.env.fold_work {
		runs(cx.doc(), main)
	} else {
		Vec::new()
	};
	let keep: HashSet<&str> = runs.iter().map(|r| r.steps[0].ids[0].as_str()).collect();
	for (_, head) in cx
		.st
		.transcript
		.folds
		.extract_if(|key, _| !keep.contains(key.as_str()))
	{
		head.remove(cx.ui);
	}
	// A new look (chat style, width) restyles what is attached; a head or line
	// out of the DOM then would come back in the old look's styles. Every one
	// is drawn anew, keeping what the user chose.
	if cx.st.look.force {
		let keys: Vec<String> = cx.st.transcript.folds.keys().cloned().collect();
		for key in keys {
			let Some(mut old) = cx.st.transcript.folds.remove(&key) else {
				continue;
			};
			let mut head = build(cx, &key);
			head.all = old.all;
			head.opened = std::mem::take(&mut old.opened);
			head.opens = std::mem::take(&mut old.opens);
			head.hooked = std::mem::take(&mut old.hooked);
			old.remove(cx.ui);
			cx.st.transcript.folds.insert(key, head);
		}
	}
	// Blocks outside every run lose the marks (toggling, not remove + add,
	// so a mark that stays never restarts its arrival).
	let work: HashSet<&str> = runs
		.iter()
		.flat_map(|r| {
			r.steps
				.iter()
				.flat_map(|s| s.ids.iter().map(String::as_str))
		})
		.collect();
	for id in main.children() {
		if work.contains(&**id) {
			continue;
		}
		if let Some(m) = cx.st.nodes.get(&**id) {
			for mark in ["sf-folded", "sf-work", "sf-work-now", "sf-work-open"] {
				cx.ui.toggle_class(m.el, mark, false);
			}
		}
	}
	for run in runs {
		let key = run.steps[0].ids[0].clone();
		if !cx.st.transcript.folds.contains_key(&key) {
			let head = build(cx, &key);
			cx.st.transcript.folds.insert(key.clone(), head);
		}
		let Some(head) = cx.st.transcript.folds.get_mut(&key) else {
			continue;
		};
		let firsts: HashSet<&str> = run.steps.iter().map(|s| s.ids[0].as_str()).collect();
		for (_, line) in head.lines.extract_if(|id, _| !firsts.contains(id.as_str())) {
			cx.ui.remove(line.el);
		}
		head.opened.retain(|id| firsts.contains(id.as_str()));
		head.opens.retain(|id, _| firsts.contains(id.as_str()));
		cx.ui.set_text(head.label, &run.label);
		cx.ui.set_attr(head.el, "aria-label", run.label);
		head.steps = run.steps;
		head.done = run.done;
		for step in &head.steps {
			if let Some(line) = head.lines.get_mut(&step.ids[0]) {
				draw(cx.ui, line, step);
			}
		}
	}
}

/// Mounts a head for the run starting at `key`, with its toggle handlers.
fn build<A: HasUi>(cx: &mut Cx<'_, A>, key: &str) -> Head {
	let ui = &mut *cx.ui;
	let el = deco(ui, "sf-work-head");
	let label = el_in(ui, el, Tag::Span, "sf-work-label");
	let chev = el_in(ui, el, Tag::Span, "sf-chev");
	ui.set_attr(chev, "aria-hidden", "true");
	chips::set_icon(ui, chev, Some(Icon::Chev));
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
	Head {
		el,
		label,
		steps: Vec::new(),
		done: false,
		all: false,
		opened: HashSet::default(),
		opens: HashMap::default(),
		hooked: HashSet::default(),
		lines: HashMap::default(),
	}
}

/// Draws a line for each step of the run at `key` whose first block is
/// mounted and has none, so a flip ([`flip`], [`toggle`]) finds the lines
/// it shows.
fn mount_lines<A: HasUi>(cx: &mut Cx<'_, A>, key: &str, region: NodeId) {
	let Some(head) = cx.st.transcript.folds.get(key) else {
		return;
	};
	let missing: Vec<usize> = (0..head.steps.len())
		.filter(|&i| {
			let first = &head.steps[i].ids[0];
			!head.lines.contains_key(first)
				&& cx
					.st
					.nodes
					.get(first)
					.is_some_and(|m| cx.ui.parent(m.el) == Some(region))
		})
		.collect();
	for i in missing {
		let first = cx.st.transcript.folds[key].steps[i].ids[0].clone();
		let mut line = line(cx, key, &first);
		let Some(head) = cx.st.transcript.folds.get_mut(key) else {
			return;
		};
		draw(cx.ui, &mut line, &head.steps[i]);
		head.lines.insert(first, line);
	}
}

/// Mounts the line of step `step` (its first block id) of the run at `run`,
/// with its open handlers.
fn line<A: HasUi>(cx: &mut Cx<'_, A>, run: &str, step: &str) -> Line {
	let ui = &mut *cx.ui;
	let el = deco(ui, "sf-work-line");
	let row = el_in(ui, el, Tag::Div, "sf-work-row");
	let ic = el_in(ui, row, Tag::Span, "sf-work-ic");
	ui.set_attr(ic, "aria-hidden", "true");
	let text = el_in(ui, row, Tag::Span, "sf-work-text");
	let cmd = el_in(ui, row, Tag::Span, "sf-work-cmd");
	let time = el_in(ui, row, Tag::Span, "sf-work-time");
	let spot = el_in(ui, row, Tag::Span, "sf-work-spot");
	ui.add_class(spot, "sf-hidden");
	let chev = el_in(ui, row, Tag::Span, "sf-chev");
	ui.set_attr(chev, "aria-hidden", "true");
	chips::set_icon(ui, chev, Some(Icon::Chev));
	let (key, id) = (run.to_owned(), step.to_owned());
	cx.on(spot, EventKind::Click, move |st: &mut State, ui, ev| {
		let note = st
			.transcript
			.folds
			.get(&key)
			.and_then(|h| h.steps.iter().find(|s| s.ids[0] == id))
			.and_then(|s| s.spot.as_ref())
			.map(|s| s.id.clone());
		if let Some(note) = note
			&& !view::click_selected(ui)
			&& st.click(ui, &note, ev)
		{
			ev.stop();
		}
	});
	let (key, id) = (run.to_owned(), step.to_owned());
	cx.on(el, EventKind::Click, move |st: &mut State, ui, ev| {
		ev.stop();
		if !view::click_selected(ui) {
			toggle(ui, st, &key, &id);
		}
	});
	let (key, id) = (run.to_owned(), step.to_owned());
	cx.on(el, EventKind::KeyDown, move |st: &mut State, ui, ev| {
		if matches!(ev.key, Some(Key::Enter | Key::Space)) {
			ev.prevent();
			toggle(ui, st, &key, &id);
		}
	});
	Line { el, ic, text, cmd, time, spot, icon: None, spans: Vec::new() }
}

/// Writes `step` into its line.
fn draw<A: 'static>(ui: &mut Ui<A>, line: &mut Line, step: &Step) {
	// A thought's label says how long it took.
	let time = step
		.took
		.filter(|_| step.call.is_some())
		.map_or_default(|ms| clock::format(ms, Format::Short));
	let (icon, text) = if let Some(c) = &step.call {
		let text = c.intent.as_deref().unwrap_or(&c.title);
		ui.set_text(line.cmd, &c.cmd);
		ui.toggle_class(line.el, "bare", c.intent.is_none());
		ui.toggle_class(line.text, "sf-fx-shimmer", matches!(&*c.status, "running" | "pending"));
		ui.set_attr(line.el, "data-state", c.status.clone());
		let label = if c.cmd.is_empty() {
			text.to_owned()
		} else {
			format!("{text}, {}", c.cmd)
		};
		ui.set_attr(line.el, "aria-label", label);
		(c.icon, text.to_owned())
	} else {
		let text = thoughts::label(step.took);
		ui.set_text(line.cmd, "");
		ui.toggle_class(line.el, "bare", false);
		ui.toggle_class(line.text, "sf-fx-shimmer", false);
		ui.remove_attr(line.el, "data-state");
		ui.set_attr(line.el, "aria-label", text.clone());
		(Some(Icon::Brain), text)
	};
	ui.toggle_class(line.el, "thought", step.call.is_none());
	ui.set_text(line.text, &text);
	ui.set_text(line.time, &time);
	if line.icon != icon {
		chips::set_icon(ui, line.ic, icon);
		line.icon = icon;
	}
	let spans = step.spot.as_ref().map_or_default(|s| s.spans.clone());
	if line.spans != spans {
		text::render(ui, line.spot, &spans);
		ui.toggle_class(line.spot, "sf-hidden", spans.is_empty());
		line.spans = spans;
	}
	let (title, tone) = step
		.spot
		.as_ref()
		.map_or((None, None), |s| (Some(&s.title), s.tone.as_ref()));
	match title {
		Some(title) => ui.set_attr(line.spot, "title", title.clone()),
		None => ui.remove_attr(line.spot, "title"),
	}
	match tone {
		Some(tone) => ui.set_attr(line.spot, "data-tone", tone.clone()),
		None => ui.remove_attr(line.spot, "data-tone"),
	}
}

/// The user shows every step of the run at `key`, or folds them back.
fn flip<A: 'static>(ui: &mut Ui<A>, st: &mut State, key: &str) {
	let Some(head) = st.transcript.folds.get_mut(key) else {
		return;
	};
	head.all = !head.all;
	refold(ui, st, key);
}

/// The user clicks the line of step `step` (its first block id) of the run
/// at `key`: it opens, its collapsed disclosure (the tool, card or section
/// it is, or a reply's first thought) opened, or folds back when open.
fn toggle<A: 'static>(ui: &mut Ui<A>, st: &mut State, key: &str, step: &str) {
	let Some(head) = st.transcript.folds.get_mut(key) else {
		return;
	};
	if !head.opened.insert(step.to_owned()) {
		fold_back(ui, st, key, step);
		return;
	}
	if let Some(id) = disclosure(st, step).filter(|id| {
		st.nodes
			.get(id)
			.and_then(kinds::collapsed)
			.unwrap_or_default()
	}) {
		st.toggle(ui, &id);
		if let Some(head) = st.transcript.folds.get_mut(key) {
			head.opens.insert(step.to_owned(), id);
		}
	}
	refold(ui, st, key);
}

/// Folds step `step` of the run at `key` back to its line, closing the
/// disclosure opening it opened; false when the user has it not open.
fn fold_back<A: 'static>(ui: &mut Ui<A>, st: &mut State, key: &str, step: &str) -> bool {
	let Some(head) = st.transcript.folds.get_mut(key) else {
		return false;
	};
	let Some(i) = head.steps.iter().position(|s| s.ids[0] == step) else {
		return false;
	};
	if head.show(i) != Show::Open {
		return false;
	}
	head.opened.remove(step);
	if let Some(id) = head.opens.remove(step)
		&& st.nodes.get(&id).and_then(kinds::collapsed) == Some(false)
	{
		st.toggle(ui, &id);
	}
	refold(ui, st, key);
	true
}

/// The disclosure that shows step `step` (its first block id): the block
/// when it collapses (a tool, card or section), else a reply's first
/// collapsing child (its thought).
fn disclosure(st: &State, step: &str) -> Option<String> {
	let m = st.nodes.get(step)?;
	if kinds::collapsed(m).is_some() {
		return Some(step.to_owned());
	}
	m.kids
		.iter()
		.find(|id| st.nodes.get(*id).and_then(kinds::collapsed).is_some())
		.cloned()
}

/// Shows the run at `key` as its head says, then measures `main` again
/// (its blocks' heights changed).
fn refold<A: 'static>(ui: &mut Ui<A>, st: &mut State, key: &str) {
	apply(ui, st, key);
	let region = st.regions[0];
	place(ui, st, key, region);
	st.refit.push(String::from("main"));
	st.dirty = true;
}

/// Shows the step holding block `id` whole (the host's find shows a match
/// in it, [`crate::find`]), lining up every step when the head held it;
/// true when it was hidden.
pub fn open<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: &str) -> bool {
	let Some((key, i)) = st.transcript.folds.iter().find_map(|(key, head)| {
		let i = head
			.steps
			.iter()
			.position(|s| s.ids.iter().any(|b| b == id))?;
		Some((key.clone(), i))
	}) else {
		return false;
	};
	let Some(head) = st.transcript.folds.get_mut(&key) else {
		return false;
	};
	let show = head.show(i);
	if show.blocks() {
		return false;
	}
	head.all |= show == Show::Gone;
	head.opened.insert(head.steps[i].ids[0].clone());
	refold(ui, st, &key);
	true
}

/// Marks the blocks of the run at `key` as its head shows them, and its
/// head and lines.
fn apply<A: 'static>(ui: &mut Ui<A>, st: &State, key: &str) {
	let Some(head) = st.transcript.folds.get(key) else {
		return;
	};
	let expanded = |all: bool| if all { "true" } else { "false" };
	ui.toggle_class(head.el, "open", head.all);
	ui.set_attr(head.el, "aria-expanded", expanded(head.all));
	ui.set_attr(
		head.el,
		"title",
		if head.all {
			tr!("fold.fold_the_work")
		} else {
			tr!("fold.show_the_work")
		},
	);
	for (i, step) in head.steps.iter().enumerate() {
		let show = head.show(i);
		for id in &step.ids {
			if let Some(m) = st.nodes.get(id) {
				ui.toggle_class(m.el, "sf-work", true);
				ui.toggle_class(m.el, "sf-folded", !show.blocks());
				ui.toggle_class(m.el, "sf-work-now", show == Show::Now);
				ui.toggle_class(m.el, "sf-work-open", show == Show::Open);
			}
		}
		if let Some(line) = head.lines.get(&step.ids[0]) {
			ui.toggle_class(line.el, "open", show == Show::Open);
			ui.set_attr(line.el, "aria-expanded", expanded(show == Show::Open));
		}
	}
}

/// Seats the head and lines of the run at `key` right before the first
/// blocks of their steps in `region`, or takes them out while those blocks
/// aren't mounted (virtualized away) or they don't show.
fn place<A: 'static>(ui: &mut Ui<A>, st: &State, key: &str, region: NodeId) {
	let Some(head) = st.transcript.folds.get(key) else {
		return;
	};
	for (i, step) in head.steps.iter().enumerate() {
		let block = st
			.nodes
			.get(&step.ids[0])
			.map(|m| m.el)
			.filter(|&el| ui.parent(el) == Some(region));
		let line = head.lines.get(&step.ids[0]).map(|l| l.el);
		let lined = head.show(i).line(step);
		let mut decos = [head.el; 2];
		let mut n = usize::from(i == 0);
		if let Some(line) = line.filter(|_| lined) {
			decos[n] = line;
			n += 1;
		}
		match block {
			Some(block) => seat(ui, region, &decos[..n], block),
			None => {
				for &d in &decos[..n] {
					if ui.parent(d).is_some() {
						ui.detach(d);
					}
				}
			},
		}
		if let Some(line) = line.filter(|_| !lined)
			&& ui.parent(line).is_some()
		{
			ui.detach(line);
		}
	}
}

/// Puts `decos`, in order, right before `block` in `region`, moving them
/// only when they aren't there already.
fn seat<A: 'static>(ui: &mut Ui<A>, region: NodeId, decos: &[NodeId], block: NodeId) {
	let kids = ui.children(region);
	let Some(at) = kids.iter().position(|&c| c == block) else {
		return;
	};
	if at
		.checked_sub(decos.len())
		.is_some_and(|from| kids[from..at] == *decos)
	{
		return;
	}
	for &d in decos {
		ui.insert_before(region, d, Some(block));
	}
}

/// The runs of steps among `main`'s children (two steps or more).
fn runs(doc: &Document, main: &Node) -> Vec<Run> {
	let mut out = Vec::new();
	let mut cur: Vec<Step> = Vec::new();
	// The block before is a reply holding only thoughts: the next one
	// chains to it, as `crate::thoughts` draws them.
	let mut thinking = false;
	for id in main.children() {
		let node = doc.get(id);
		let work = node.and_then(|n| work(doc, n));
		// A streaming thought joins no chain until it ends, as in
		// `crate::thoughts`.
		let chains = thinking && matches!(work, Some(Work::Thoughts(_, false)));
		thinking = matches!(work, Some(Work::Thoughts(..)));
		match work {
			Some(Work::Thoughts(took, _)) if chains => {
				if let Some(step) = cur.last_mut() {
					step.ids.push((**id).to_owned());
					step.took = sum(step.took, took);
				}
			},
			Some(Work::Thoughts(took, _)) => {
				cur.push(Step { ids: vec![(**id).to_owned()], took, call: None, spot: None });
			},
			Some(Work::Call(call, took)) => {
				cur.push(Step { ids: vec![(**id).to_owned()], took, call: Some(call), spot: None });
			},
			None => match (cur.last_mut(), node) {
				(Some(step), Some(node)) if carried(doc, node) => {
					step.ids.push((**id).to_owned());
					if step.spot.is_none() {
						step.spot = spot(node);
					}
				},
				_ => close(&mut out, &mut cur, true),
			},
		}
	}
	close(&mut out, &mut cur, false);
	out
}

/// `a` plus `b`, either when the other is missing.
fn sum(a: Option<f64>, b: Option<f64>) -> Option<f64> {
	match (a, b) {
		(Some(a), Some(b)) => Some(a + b),
		(a, b) => a.or(b),
	}
}

/// Spotlight note `node` (role `omp.tool.spotlight`) as a line shows it
/// ([`spotlight`]); `None` for other blocks and a note without a figure.
fn spot(node: &Node) -> Option<Spot> {
	let p = Props(node.props());
	if p.str("role") != Some("omp.tool.spotlight") {
		return None;
	}
	let spans = p.spans_or_text();
	Some(Spot {
		id:    node.id().to_owned(),
		spans: spotlight(&spans)?,
		tone:  p.tone().map(str::to_owned),
		title: text::plain(&spans)
			.trim_start_matches(text::is_icon)
			.trim()
			.to_owned(),
	})
}

/// A Spotlight note's spans as the fold shows them: its star (the icon
/// spans) and the figure in its words ("spotlight: saved 1.2K toks" →
/// "★ 1.2k"); `None` without a figure. A step's line and the note itself
/// (`text` kind, under *Fold tool calls*) read it.
pub(crate) fn spotlight(spans: &[Span]) -> Option<Vec<Span>> {
	let icon = |s: &&Span| s.has("icon") || (!s.t.is_empty() && s.t.chars().all(text::is_icon));
	let words: String = spans
		.iter()
		.filter(|s| !icon(s))
		.map(|s| s.t.as_str())
		.collect();
	let figure = figure(&words)?;
	let mut shown: Vec<Span> = spans.iter().filter(icon).cloned().collect();
	shown.push(Span::plain(&figure));
	Some(shown)
}

/// The last figure in `words` ("1.2K", "+340"), lowercased ("1.2k"): a
/// word starting with a digit, or a sign and a digit, without the
/// punctuation after it.
fn figure(words: &str) -> Option<String> {
	words
		.split_whitespace()
		.map(|w| w.trim_end_matches([',', '.', ';', ':', ')']))
		.rfind(|w| {
			let digits = w.strip_prefix(['+', '-', '−']).unwrap_or(w);
			digits.starts_with(|c: char| c.is_ascii_digit())
		})
		.map(str::to_ascii_lowercase)
}

/// Whether `block` goes with the step before it, adding nothing: a note
/// (chat part `note`), omp's usage line, a reply holding nothing or a hidden
/// block.
fn carried(doc: &Document, block: &Node) -> bool {
	part::chat(block) == Some(Chat::Note)
		|| usage(doc, block)
		|| empty_reply(block)
		|| Props(block.props()).flag("hidden")
}

/// Whether `block` is omp's usage line for the request before it: a `col`
/// holding its `omp.usage.turn` row, which the chat sheets set right under
/// the block before it.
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

/// Ends the run in `cur`, keeping it when it has two steps or more.
fn close(out: &mut Vec<Run>, cur: &mut Vec<Step>, done: bool) {
	if cur.len() < 2 {
		cur.clear();
		return;
	}
	let steps = std::mem::take(cur);
	let took = steps.iter().filter_map(|s| s.took).reduce(|a, b| a + b);
	out.push(Run { steps, label: label(took), done });
}

/// "Worked for 12.3s": the steps' summed `took`, or "Worked" when none has
/// one.
fn label(took: Option<f64>) -> String {
	took.map_or_else(
		|| tr!("fold.worked").into_owned(),
		|ms| tr!("fold.worked_for", duration = clock::format(ms, Format::Short)),
	)
}

/// What `node` is as work: a tool call (the `tool` kind, or an omp tool
/// card, [`part::omp_tool`]) or a reply holding only thoughts; `None` for
/// everything else (messages, answers, notices) and hidden blocks.
fn work(doc: &Document, node: &Node) -> Option<Work> {
	let p = Props(node.props());
	if p.flag("hidden") {
		return None;
	}
	match node.kind() {
		Kind::Tool => Some(call(node, p.str("title").or_else(|| p.str("name")))),
		Kind::Card => part::omp_tool(node).map(|name| call(node, Some(name))),
		Kind::Col | Kind::Message if part::chat(node) == Some(Chat::Reply) => {
			let mut kids = doc.children(node).peekable();
			kids.peek()?;
			let (mut took, mut live) = (None, false);
			for kid in kids {
				if !view::is_thought(kid) {
					return None;
				}
				// Each thought's section carries its own `took`.
				took = sum(took, Props(kid.props()).num("took"));
				live |= part::live(kid);
			}
			Some(Work::Thoughts(took, live))
		},
		_ => None,
	}
}

/// Tool call `node` titled `title` (else "Tool") as work.
fn call(node: &Node, title: Option<&str>) -> Work {
	let p = Props(node.props());
	let name = p
		.str("name")
		.or_else(|| part::omp_tool(node))
		.unwrap_or_default();
	let intent = p
		.str("intent")
		.map(str::trim)
		.filter(|s| !s.is_empty())
		.map(str::to_owned);
	let cmd = match p.str("command").filter(|c| !c.is_empty()) {
		Some(cmd) => cmd.to_owned(),
		None => text::plain(&p.text("target")),
	};
	let call = Call {
		icon: icons::for_role(&format!("omp.tool.{name}")),
		title: title
			.filter(|t| !t.is_empty())
			.map_or_else(|| tr!("fold.tool").into_owned(), str::to_owned),
		intent,
		cmd: one_line(&cmd),
		status: p.str("status").unwrap_or_default().to_owned(),
	};
	Work::Call(call, p.num("took"))
}

/// `s`'s first line, with an ellipsis when more follow.
fn one_line(s: &str) -> String {
	let mut lines = s.lines();
	let first = lines.next().unwrap_or_default().trim_end();
	if lines.next().is_some() {
		format!("{first} …")
	} else {
		first.to_owned()
	}
}

/// Creates a `div.sf-deco` with `class`, a button for the keyboard.
fn deco<A: 'static>(ui: &mut Ui<A>, class: &str) -> NodeId {
	let el = ui.create(Tag::Div);
	ui.add_class(el, "sf-deco");
	ui.add_class(el, class);
	ui.set_attr(el, "role", "button");
	ui.set_attr(el, "tabindex", "0");
	el
}

/// Creates a `tag` element with `class` under `parent`.
fn el_in<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let el = ui.create(tag);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

#[cfg(test)]
mod tests {
	use super::figure;

	#[test]
	fn figure_takes_the_last_signed_number_of_a_spotlight_note() {
		assert_eq!(figure("spotlight: saved 1.2K toks").as_deref(), Some("1.2k"));
		assert_eq!(figure("spotlight: reshaped, +340 toks").as_deref(), Some("+340"));
		assert_eq!(
			figure("spotlight: held out · would save 12,345 toks.").as_deref(),
			Some("12,345")
		);
		assert_eq!(figure("spotlight: passthrough"), None);
	}
}
