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
//! "Thought for 3s". Which steps show ([`Head::show`]):
//! - a run still growing at the end of `main` shows its last step whole
//!   (`sf-work-now`) under the lines of the [`RECENT`] steps before it;
//! - a finished run (another block follows it) shows the line of its last step,
//!   with the last line of that tool's command output;
//! - the steps neither shows sit under "+N earlier steps", which shows every
//!   step as a line, as the head does ("Show fewer" folds them back);
//! - a click on a line shows its step's blocks under it.
//!
//! The view owns the head, the more-line and the lines: `div.sf-deco`
//! elements in `main` right before the first block of the step they stand
//! for (`place` leaves `.sf-deco` children alone), taken out while that
//! block isn't mounted (virtualized away). A run's blocks carry `sf-work`,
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
	kinds::chips,
	props::Props,
	text, thoughts,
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
	/// "+N earlier steps", or "Show fewer" while every step shows.
	more:   NodeId,
	/// The run's steps, first to last (two or more).
	steps:  Vec<Step>,
	/// Another block follows the run.
	done:   bool,
	/// The user shows every step.
	all:    bool,
	/// The steps the user opened from their lines, by first block id.
	opened: HashSet<String>,
	/// The lines drawn (for the steps mounted), by their step's first block
	/// id.
	lines:  HashMap<String, Line>,
}

impl Head {
	/// Takes the head, its more-line and its lines out of the DOM.
	pub fn remove<A: 'static>(self, ui: &mut Ui<A>) {
		let lines = self.lines.into_values().map(|l| l.el);
		for el in [self.el, self.more].into_iter().chain(lines) {
			if ui.contains(el) {
				ui.remove(el);
			}
		}
	}

	/// What step `i` shows.
	fn show(&self, i: usize) -> Show {
		let last = self.steps.len() - 1;
		if !self.done && i == last {
			return Show::Now;
		}
		let kept = if self.done {
			i == last
		} else {
			i + RECENT >= last
		};
		if !self.all && !kept {
			Show::Gone
		} else if self.opened.contains(&self.steps[i].ids[0]) {
			Show::Open
		} else if self.done && i == last {
			Show::Outcome
		} else {
			Show::Line
		}
	}

	/// How many steps sit under "+N earlier steps" while not every step
	/// shows.
	const fn earlier(&self) -> usize {
		let n = self.steps.len();
		if self.done {
			n - 1
		} else {
			n.saturating_sub(RECENT + 1)
		}
	}
}

/// What a step shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Show {
	/// Nothing: it sits under "+N earlier steps".
	Gone,
	/// Its line.
	Line,
	/// Its line and the last line of its command's output: a finished run's
	/// last step.
	Outcome,
	/// Its line and its blocks: the user opened it.
	Open,
	/// Its blocks: a growing run's last step.
	Now,
}

impl Show {
	/// Whether the step's blocks show.
	const fn blocks(self) -> bool {
		matches!(self, Self::Open | Self::Now)
	}

	/// Whether the step's line shows.
	const fn line(self) -> bool {
		matches!(self, Self::Line | Self::Outcome | Self::Open)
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
	/// The last line of its command's output: a finished run's last step
	/// only.
	out:    Option<String>,
}

/// What a block is as work.
enum Work {
	/// A tool call and how long it took.
	Call(Call, Option<f64>),
	/// A reply holding only thoughts, and how long they took.
	Thoughts(Option<f64>),
}

/// A step's line: `div.sf-deco.sf-work-line > [div.sf-work-row >
/// [span.sf-work-ic, span.sf-work-text, span.sf-work-cmd, span.sf-work-time,
/// span.sf-chev], div.sf-work-out]`, `.bare` without an intent, `.open` while
/// its step shows, `.out` with the output line.
struct Line {
	el:   NodeId,
	ic:   NodeId,
	text: NodeId,
	cmd:  NodeId,
	time: NodeId,
	out:  NodeId,
	/// The icon drawn.
	icon: Option<Icon>,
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
		apply(cx.ui, cx.st, key);
		place(cx.ui, cx.st, key, region);
	}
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
	// A new look (chat style, width) restyles what is attached; a head, line
	// or more-line out of the DOM then would come back in the old look's
	// styles. Every one is drawn anew, keeping what the user chose.
	if cx.st.look.force {
		let keys: Vec<String> = cx.st.transcript.folds.keys().cloned().collect();
		for key in keys {
			let Some(mut old) = cx.st.transcript.folds.remove(&key) else {
				continue;
			};
			let mut head = build(cx, &key);
			head.all = old.all;
			head.opened = std::mem::take(&mut old.opened);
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
			for mark in ["sf-folded", "sf-work", "sf-work-now"] {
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

/// Mounts a head for the run starting at `key`, with its more-line and the
/// handlers of both.
fn build<A: HasUi>(cx: &mut Cx<'_, A>, key: &str) -> Head {
	let ui = &mut *cx.ui;
	let el = deco(ui, "sf-work-head");
	let label = el_in(ui, el, Tag::Span, "sf-work-label");
	let chev = el_in(ui, el, Tag::Span, "sf-chev");
	ui.set_attr(chev, "aria-hidden", "true");
	chips::set_icon(ui, chev, Some(Icon::Chev));
	let more = deco(ui, "sf-work-more");
	for target in [el, more] {
		let id = key.to_owned();
		cx.on(target, EventKind::Click, move |st: &mut State, ui, ev| {
			ev.stop();
			if !view::click_selected(ui) {
				flip(ui, st, &id);
			}
		});
		let id = key.to_owned();
		cx.on(target, EventKind::KeyDown, move |st: &mut State, ui, ev| {
			if matches!(ev.key, Some(Key::Enter | Key::Space)) {
				ev.prevent();
				flip(ui, st, &id);
			}
		});
	}
	Head {
		el,
		label,
		more,
		steps: Vec::new(),
		done: false,
		all: false,
		opened: HashSet::default(),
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
	let chev = el_in(ui, row, Tag::Span, "sf-chev");
	ui.set_attr(chev, "aria-hidden", "true");
	chips::set_icon(ui, chev, Some(Icon::Chev));
	let out = el_in(ui, el, Tag::Div, "sf-work-out");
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
	Line { el, ic, text, cmd, time, out, icon: None }
}

/// Writes `step` into its line.
fn draw<A: 'static>(ui: &mut Ui<A>, line: &mut Line, step: &Step) {
	let time = step
		.took
		.map_or_default(|ms| clock::format(ms, Format::Short));
	let (icon, text) = if let Some(c) = &step.call {
		let text = c.intent.as_deref().unwrap_or(&c.title);
		ui.set_text(line.cmd, &c.cmd);
		ui.set_text(line.out, c.out.as_deref().unwrap_or_default());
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
		ui.set_text(line.out, "");
		ui.toggle_class(line.el, "bare", false);
		ui.toggle_class(line.text, "sf-fx-shimmer", false);
		ui.remove_attr(line.el, "data-state");
		ui.set_attr(line.el, "aria-label", text.clone());
		(icons::for_role("omp.thinking"), text)
	};
	ui.set_text(line.text, &text);
	ui.set_text(line.time, &time);
	if line.icon != icon {
		chips::set_icon(ui, line.ic, icon);
		line.icon = icon;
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

/// The user opens or folds step `step` (its first block id) of the run at
/// `key` from its line.
fn toggle<A: 'static>(ui: &mut Ui<A>, st: &mut State, key: &str, step: &str) {
	let Some(head) = st.transcript.folds.get_mut(key) else {
		return;
	};
	if !head.opened.remove(step) {
		head.opened.insert(step.to_owned());
	}
	refold(ui, st, key);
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
/// in it, [`crate::find`]), showing every step when it sat under "+N
/// earlier steps"; true when it was hidden.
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
/// head, more-line and lines.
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
	let earlier = head.earlier();
	if earlier > 0 {
		let more = if head.all {
			tr!("fold.fewer").into_owned()
		} else {
			tr!("fold.earlier", count = earlier)
		};
		ui.set_text(head.more, &more);
		ui.set_attr(head.more, "aria-expanded", expanded(head.all));
	}
	for (i, step) in head.steps.iter().enumerate() {
		let show = head.show(i);
		for id in &step.ids {
			if let Some(m) = st.nodes.get(id) {
				ui.toggle_class(m.el, "sf-work", true);
				ui.toggle_class(m.el, "sf-folded", !show.blocks());
				ui.toggle_class(m.el, "sf-work-now", show == Show::Now);
			}
		}
		if let Some(line) = head.lines.get(&step.ids[0]) {
			let out = step.call.as_ref().is_some_and(|c| c.out.is_some());
			ui.toggle_class(line.el, "open", show == Show::Open);
			ui.toggle_class(line.el, "out", show == Show::Outcome && out);
			ui.set_attr(line.el, "aria-expanded", expanded(show == Show::Open));
		}
	}
}

/// Seats the head, more-line and lines of the run at `key` right before the
/// first blocks of their steps in `region`, or takes them out while those
/// blocks aren't mounted (virtualized away) or they don't show.
fn place<A: 'static>(ui: &mut Ui<A>, st: &State, key: &str, region: NodeId) {
	let Some(head) = st.transcript.folds.get(key) else {
		return;
	};
	let more = head.earlier() > 0;
	if !more && ui.parent(head.more).is_some() {
		ui.detach(head.more);
	}
	for (i, step) in head.steps.iter().enumerate() {
		let block = st
			.nodes
			.get(&step.ids[0])
			.map(|m| m.el)
			.filter(|&el| ui.parent(el) == Some(region));
		let line = head.lines.get(&step.ids[0]).map(|l| l.el);
		let lined = head.show(i).line();
		let mut decos = [head.el; 3];
		let mut n = 0;
		if i == 0 {
			n = 1;
			if more {
				decos[n] = head.more;
				n += 1;
			}
		}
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
		let chains = thinking && matches!(work, Some(Work::Thoughts(_)));
		thinking = matches!(work, Some(Work::Thoughts(_)));
		match work {
			Some(Work::Thoughts(took)) if chains => {
				if let Some(step) = cur.last_mut() {
					step.ids.push((**id).to_owned());
					step.took = sum(step.took, took);
				}
			},
			Some(Work::Thoughts(took)) => {
				cur.push(Step { ids: vec![(**id).to_owned()], took, call: None });
			},
			Some(Work::Call(call, took)) => {
				cur.push(Step { ids: vec![(**id).to_owned()], took, call: Some(call) });
			},
			None => match cur.last_mut() {
				Some(step) if node.is_some_and(|n| carried(doc, n)) => {
					step.ids.push((**id).to_owned());
				},
				_ => close(doc, &mut out, &mut cur, true),
			},
		}
	}
	close(doc, &mut out, &mut cur, false);
	out
}

/// `a` plus `b`, either when the other is missing.
fn sum(a: Option<f64>, b: Option<f64>) -> Option<f64> {
	match (a, b) {
		(Some(a), Some(b)) => Some(a + b),
		(a, b) => a.or(b),
	}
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

/// Ends the run in `cur`, keeping it when it has two steps or more; a
/// finished run's last step reads the last line of its command output.
fn close(doc: &Document, out: &mut Vec<Run>, cur: &mut Vec<Step>, done: bool) {
	if cur.len() < 2 {
		cur.clear();
		return;
	}
	let mut steps = std::mem::take(cur);
	if done
		&& let Some(last) = steps.last_mut()
		&& let Some(call) = &mut last.call
	{
		call.out = doc.get(&last.ids[0]).and_then(|n| output(doc, n));
	}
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
			let mut took = None;
			for kid in kids {
				if !view::is_thought(kid) {
					return None;
				}
				// Each thought's section carries its own `took`.
				took = sum(took, Props(kid.props()).num("took"));
			}
			Some(Work::Thoughts(took))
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
		out: None,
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

/// The last line of the command output in `node` (the last non-blank line
/// of its last `ansi` block), as the terminal shows it: without escape
/// sequences, from its last carriage return on.
fn output(doc: &Document, node: &Node) -> Option<String> {
	last_ansi(doc, node)?
		.text()
		.lines()
		.rev()
		.map(unescaped)
		.find(|line| !line.is_empty())
}

/// The last `ansi` block in `node`'s subtree, `node` included.
fn last_ansi<'a>(doc: &'a Document, node: &'a Node) -> Option<&'a Node> {
	if node.kind() == Kind::Ansi {
		return Some(node);
	}
	node
		.children()
		.iter()
		.rev()
		.filter_map(|id| doc.get(id))
		.find_map(|kid| last_ansi(doc, kid))
}

/// Terminal line `line` as it reads: from its last carriage return on (a
/// progress bar rewrites the line), without CSI, OSC or two-byte escape
/// sequences and other control characters, trimmed.
fn unescaped(line: &str) -> String {
	let line = line
		.rsplit('\r')
		.find(|s| !s.is_empty())
		.unwrap_or_default();
	let mut out = String::with_capacity(line.len());
	let mut chars = line.chars();
	while let Some(c) = chars.next() {
		if c != '\u{1b}' {
			if !c.is_control() || c == '\t' {
				out.push(c);
			}
			continue;
		}
		match chars.next() {
			// CSI: parameters up to a final byte.
			Some('[') => {
				for c in chars.by_ref() {
					if ('@'..='~').contains(&c) {
						break;
					}
				}
			},
			// OSC: up to BEL or ST (ESC \).
			Some(']') => {
				while let Some(c) = chars.next() {
					if c == '\u{7}' {
						break;
					}
					if c == '\u{1b}' {
						chars.next();
						break;
					}
				}
			},
			_ => {},
		}
	}
	out.trim().to_owned()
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
	use super::unescaped;

	#[test]
	fn unescaped_drops_sgr_osc_links_and_what_a_carriage_return_rewrote() {
		assert_eq!(unescaped("\u{1b}[1;32mreal\u{1b}[0m 0m9.087s"), "real 0m9.087s");
		assert_eq!(
			unescaped("see \u{1b}]8;;https://x.dev\u{7}docs\u{1b}]8;;\u{1b}\\ here"),
			"see docs here"
		);
		assert_eq!(unescaped(" 40%\r 80%\r100% done\r"), "100% done");
		assert_eq!(unescaped("\u{1b}[2K\u{1b}[1G"), "");
	}
}
