//! Merge conflicts on a phone: a text file holding git's conflict markers
//! (`<<<<<<<` / `|||||||` / `=======` / `>>>>>>>`) shows, while a finger
//! drives the view ([`FileView::set_touch`]), as the file read top to bottom
//! with each conflict a card in place of its marker lines.
//!
//! DOM: `<div class="ed-merge" role="region">` over the block's body: the
//! file's lines (`.ed-mg-ln`, unchanged runs far from a conflict folded into
//! `.ed-mg-fold`), each conflict a `.ed-mg-card` (head `Conflict 2 of 2 ·
//! HEAD ⇔ feature/phone`, the `Ours (main)` and `Theirs (feature/phone)`
//! blocks, then Keep Ours · Take Theirs · Keep Both), each conflict decided
//! here a `.ed-mg-res` (its kept lines tinted, `✓ Resolved (Ours)`). The
//! pill at the foot (`.ed-mg-pill`) counts what is left with ‹ › steppers
//! and ends in `✓ Stage Resolved`, lit once nothing is left
//! ([`FileAction::StageResolved`]).
//!
//! A choice replaces the marker block in the text as one undoable edit
//! ([`crate::apply_edit`]); the view parses the text again whenever it
//! changes, so an undo brings the card back. `Edit raw`
//! ([`FileView::set_raw_conflicts`]) shows the markers in the code view.

use std::{borrow::Cow, ops::Range};

use stencil_code::{Document, Feel, Mode};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_textbuf::{ChangeSet, EditKind, Rope};
use stencil_ui::{NodeId, ScrollBlock, Ui, ui};

use super::FileView;
use crate::{FileAction, host::EditorHost};

/// Files past this size are never scanned for markers (bytes).
const SCAN_MAX: usize = 4 << 20;
/// Unchanged lines kept around a conflict before the rest folds.
const CONTEXT: usize = 10;
/// A run folds only when it would hide at least this many lines.
const FOLD_MIN: usize = 4;
/// Lines a side of a card shows before it folds the rest into a count.
const SIDE_MAX: usize = 200;

/// One conflict: line ranges (0-based, half-open) in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
	/// The whole block, its marker lines included.
	pub lines:        Range<usize>,
	/// Our side's lines (between `<<<<<<<` and `|||||||` or `=======`).
	pub ours:         Range<usize>,
	/// Their side's lines (between `=======` and `>>>>>>>`).
	pub theirs:       Range<usize>,
	/// What `<<<<<<<` names (`HEAD`).
	pub ours_label:   String,
	/// What `>>>>>>>` names (`feature/phone`).
	pub theirs_label: String,
}

/// How a conflict is resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
	/// Our side's lines.
	Ours,
	/// Their side's lines.
	Theirs,
	/// Ours, then theirs.
	Both,
}

impl Choice {
	/// How a resolved block says what it kept.
	fn kept(self) -> Cow<'static, str> {
		match self {
			Self::Ours => tr!("file_merge.resolved_ours"),
			Self::Theirs => tr!("file_merge.resolved_theirs"),
			Self::Both => tr!("file_merge.resolved_both"),
		}
	}
}

/// A conflict marker line.
#[derive(Debug, PartialEq, Eq)]
enum Marker<'a> {
	/// `<<<<<<< label`.
	Ours(&'a str),
	/// `||||||| label` (diff3's base).
	Base,
	/// `=======`.
	Mid,
	/// `>>>>>>> label`.
	Theirs(&'a str),
}

/// What marker `line` (without its break) is, if any: seven of the
/// character, then the end of the line or a space and a label.
fn marker(line: &str) -> Option<Marker<'_>> {
	let line = line.strip_suffix('\r').unwrap_or(line);
	let labelled = |prefix: &str| {
		line
			.strip_prefix(prefix)
			.filter(|rest| rest.is_empty() || rest.starts_with(' '))
			.map(str::trim)
	};
	if line == "=======" {
		return Some(Marker::Mid);
	}
	if let Some(label) = labelled("<<<<<<<") {
		return Some(Marker::Ours(label));
	}
	if let Some(label) = labelled(">>>>>>>") {
		return Some(Marker::Theirs(label));
	}
	labelled("|||||||").map(|_| Marker::Base)
}

/// The conflicts in `text`, in order. A block missing its `=======` or
/// `>>>>>>>` is no conflict; a `<<<<<<<` inside an open block starts over.
pub fn parse(text: &Rope) -> Vec<Conflict> {
	/// A block whose end is not found yet.
	struct Open {
		start: usize,
		label: String,
		ours:  Option<usize>,
		mid:   Option<usize>,
	}
	let mut out = Vec::new();
	let mut open: Option<Open> = None;
	for i in 0..text.len_lines() {
		let line = text.line(i);
		match marker(&line) {
			Some(Marker::Ours(label)) => {
				open = Some(Open { start: i, label: label.to_owned(), ours: None, mid: None });
			},
			Some(Marker::Base) => {
				if let Some(o) = open
					.as_mut()
					.filter(|o| o.mid.is_none() && o.ours.is_none())
				{
					o.ours = Some(i);
				}
			},
			Some(Marker::Mid) => {
				if let Some(o) = open.as_mut().filter(|o| o.mid.is_none()) {
					o.mid = Some(i);
				}
			},
			Some(Marker::Theirs(label)) => {
				if let Some(o) = open.take()
					&& let Some(mid) = o.mid
				{
					out.push(Conflict {
						lines:        o.start..i + 1,
						ours:         o.start + 1..o.ours.unwrap_or(mid),
						theirs:       mid + 1..i,
						ours_label:   o.label,
						theirs_label: label.to_owned(),
					});
				}
			},
			None => {},
		}
	}
	out
}

/// Whether `text` may hold a conflict: a cheap look for `<<<<<<<` at a
/// line's start before [`parse`].
fn may_conflict(text: &Rope) -> bool {
	text.len() <= SCAN_MAX && (0..text.len_lines()).any(|i| text.line(i).starts_with("<<<<<<<"))
}

/// The bytes of `lines` in `text`, their line breaks included.
fn bytes(text: &Rope, lines: Range<usize>) -> Range<usize> {
	let at = |line: usize| {
		if line >= text.len_lines() {
			text.len()
		} else {
			text.line_to_byte(line)
		}
	};
	at(lines.start)..at(lines.end)
}

/// What resolving `c` as `choice` writes: the bytes its block covers and
/// the text that replaces them (a block ending the text without a final
/// line break leaves none either).
pub fn resolve(text: &Rope, c: &Conflict, choice: Choice) -> (Range<usize>, String) {
	let range = bytes(text, c.lines.clone());
	let side = |lines: &Range<usize>| text.text(bytes(text, lines.clone())).into_owned();
	let mut out = match choice {
		Choice::Ours => side(&c.ours),
		Choice::Theirs => side(&c.theirs),
		Choice::Both => side(&c.ours) + &side(&c.theirs),
	};
	if range.end == text.len() && !text.text(range.clone()).ends_with('\n') {
		let keep = out
			.strip_suffix("\r\n")
			.or_else(|| out.strip_suffix('\n'))
			.map_or(out.len(), str::len);
		out.truncate(keep);
	}
	(range, out)
}

/// The lines `choice` keeps of `c` (how many replace its block).
const fn kept_lines(c: &Conflict, choice: Choice) -> usize {
	match choice {
		Choice::Ours => c.ours.end - c.ours.start,
		Choice::Theirs => c.theirs.end - c.theirs.start,
		Choice::Both => c.ours.end - c.ours.start + c.theirs.end - c.theirs.start,
	}
}

/// A piece of the merge view, top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seg {
	/// Plain lines.
	Lines(Range<usize>),
	/// Unchanged lines folded into a count.
	Fold(Range<usize>),
	/// Conflict `n` (index into the parsed list).
	Card(usize),
	/// Resolved block `n` (index into the resolved list).
	Done(usize),
}

/// The view's pieces for a text of `count` lines holding `regions`
/// (sorted, disjoint line ranges with the piece each is): the unchanged
/// runs between them, keeping [`CONTEXT`] lines next to each region and
/// folding the rest.
fn segments(count: usize, regions: &[(Range<usize>, Seg)]) -> Vec<Seg> {
	let mut out = Vec::new();
	let mut at = 0;
	let plain = |out: &mut Vec<Seg>, run: Range<usize>, before: bool, after: bool| {
		if run.is_empty() {
			return;
		}
		let head = if before { CONTEXT } else { 0 };
		let tail = if after { CONTEXT } else { 0 };
		if run.len() < head + tail + FOLD_MIN {
			out.push(Seg::Lines(run));
			return;
		}
		if head > 0 {
			out.push(Seg::Lines(run.start..run.start + head));
		}
		out.push(Seg::Fold(run.start + head..run.end - tail));
		if tail > 0 {
			out.push(Seg::Lines(run.end - tail..run.end));
		}
	};
	for (i, (lines, seg)) in regions.iter().enumerate() {
		plain(&mut out, at..lines.start.max(at), i > 0, true);
		out.push(seg.clone());
		at = lines.end;
	}
	plain(&mut out, at..count.max(at), !regions.is_empty(), false);
	out
}

/// A conflict resolved in this view: where its kept lines are and what
/// they say (an edit or undo that changes them drops it).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Resolved {
	/// Its kept lines.
	lines: Range<usize>,
	/// Their text, breaks included.
	text:  String,
	/// What was kept.
	how:   Choice,
}

/// The merge view of one file block (see the module docs).
pub(super) struct MergeView {
	/// `.ed-merge`.
	root:      NodeId,
	/// `.ed-mg-pill`, in the toolbar.
	pill:      NodeId,
	/// `1 left`.
	left:      NodeId,
	/// ‹.
	prev:      NodeId,
	/// ›.
	next:      NodeId,
	/// `✓ Stage Resolved`.
	stage:     NodeId,
	/// The document version shown.
	version:   u64,
	/// The conflicts left.
	conflicts: Vec<Conflict>,
	/// The conflicts resolved here.
	resolved:  Vec<Resolved>,
	/// The cards, by conflict.
	cards:     Vec<Card>,
	/// The conflict the steppers stand on.
	at:        usize,
	/// A card folding: the line its kept text starts at and the card's
	/// height, for the motion once the text shows.
	fold:      Option<(usize, f32)>,
	/// What `HEAD` is called (`main`), when the host knows.
	head:      Option<String>,
}

/// The retained controls for one unresolved conflict.
struct Card {
	root:       NodeId,
	/// The Ours label if it names `HEAD` rather than an explicit side.
	head_label: Option<NodeId>,
}

/// Names the Ours side, even for a marker without a label.
fn ours_label(name: &str) -> String {
	let name = if name.is_empty() {
		tr!("file_merge.ours_fallback")
	} else {
		Cow::Borrowed(name)
	};
	tr!("file_merge.ours", name = name)
}

impl MergeView {
	/// Mounts the view of block `id` over `body`, its pill into the
	/// toolbar `bar`.
	fn mount<A: EditorHost>(ui: &mut Ui<A>, body: NodeId, bar: NodeId, id: u64) -> Self {
		let r = ui!(ui, body =>
			<div class="ed-merge" role="region" aria-label={tr!("file_merge.region")}/>
		);
		let p = ui!(ui, bar =>
			<span class="ed-ph ed-mg-pill">
				<span ref=left class="ed-mg-left"/>
				<button ref=prev class="ed-mg-step prev tp-press tp-btn" aria-label={tr!("file_merge.previous")}
					on:click={move |app: &mut A, _| step(app, id, false)}><i:chev-r/></button>
				<button ref=next class="ed-mg-step tp-press tp-btn" aria-label={tr!("file_merge.next")}
					on:click={move |app: &mut A, _| step(app, id, true)}><i:chev-r/></button>
				<button ref=stage class="ed-mg-stage tp-press tp-btn"
					title={tr!("file_merge.stage_hint")}
					on:click={move |app: &mut A, _| stage_resolved(app, id)}><i:check/>{tr!("file_merge.stage")}</button>
			</span>
		);
		Self {
			root:      r.root,
			pill:      p.root,
			left:      p.left,
			prev:      p.prev,
			next:      p.next,
			stage:     p.stage,
			version:   u64::MAX,
			conflicts: Vec::new(),
			resolved:  Vec::new(),
			cards:     Vec::new(),
			at:        0,
			fold:      None,
			head:      None,
		}
	}

	/// Takes the text as `doc` has it: parses it again, drops resolved
	/// blocks whose text changed, and renders.
	fn update<A: EditorHost>(&mut self, ui: &mut Ui<A>, id: u64, doc: &Document) {
		if self.version == doc.version {
			return;
		}
		let _span = tracing::trace_span!("merge_update", bytes = doc.text.len()).entered();
		self.version = doc.version;
		let text = &doc.text;
		self.conflicts = if text.len() <= SCAN_MAX {
			parse(text)
		} else {
			Vec::new()
		};
		let conflicts = &self.conflicts;
		self.resolved.retain(|r| {
			r.lines.end <= text.len_lines()
				&& text.text(bytes(text, r.lines.clone())) == r.text
				&& !conflicts
					.iter()
					.any(|c| c.lines.start < r.lines.end && r.lines.start < c.lines.end)
		});
		self.at = self.at.min(self.conflicts.len().saturating_sub(1));
		self.render(ui, id, text);
	}

	/// Whether there is nothing to show: no conflict, none resolved here.
	const fn idle(&self) -> bool {
		self.conflicts.is_empty() && self.resolved.is_empty()
	}

	/// Rebuilds the list and the pill.
	fn render<A: EditorHost>(&mut self, ui: &mut Ui<A>, id: u64, text: &Rope) {
		ui.clear_children(self.root);
		self.cards.clear();
		let mut regions: Vec<(Range<usize>, Seg)> = self
			.conflicts
			.iter()
			.enumerate()
			.map(|(i, c)| (c.lines.clone(), Seg::Card(i)))
			.chain(
				self
					.resolved
					.iter()
					.enumerate()
					.map(|(i, r)| (r.lines.clone(), Seg::Done(i))),
			)
			.collect();
		regions.sort_by_key(|(lines, _)| lines.start);
		let total = regions.len();
		let mut folded = None;
		let mut ordinal = 0;
		for seg in segments(text.len_lines(), &regions) {
			match seg {
				Seg::Lines(lines) => {
					for line in lines {
						Self::line(ui, self.root, text, line);
					}
				},
				Seg::Fold(lines) => {
					let n = lines.len();
					ui!(ui, self.root =>
						<div class="ed-mg-fold" title={tr!("file_merge.unchanged_range", start = lines.start + 1, end = lines.end)}>
							{tr!("file_merge.unchanged", count = n)}
						</div>
					);
				},
				Seg::Card(i) => {
					ordinal += 1;
					let card = self.card(ui, id, text, i, ordinal, total);
					self.cards.push(card);
				},
				Seg::Done(i) => {
					ordinal += 1;
					let r = &self.resolved[i];
					let node = ui!(ui, self.root =>
						<div class="ed-mg-res">
							<div class="ed-mg-res-t">{r.how.kept()}</div>
						</div>
					)
					.root;
					for line in r.lines.clone() {
						Self::line(ui, node, text, line);
					}
					if self.fold.is_some_and(|(at, _)| at == r.lines.start) {
						folded = Some(node);
					}
				},
			}
		}
		if let (Some(node), Some((_, was))) = (folded, self.fold.take()) {
			let now = ui.rect(node).h;
			crate::compare::fold_motion(ui, self.root, node, was - now);
		}
		self.sync_pill(ui);
	}

	/// One plain line of the text.
	fn line<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, text: &Rope, line: usize) {
		ui!(ui, parent =>
			<div class="ed-mg-ln">
				<span class="ed-mg-no">{(line + 1).to_string()}</span>
				<span class="ed-mg-tx">{text.line(line).into_owned()}</span>
			</div>
		);
	}

	/// Conflict `i`'s card, the `ordinal`th of `total` conflicts.
	fn card<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		id: u64,
		text: &Rope,
		i: usize,
		ordinal: usize,
		total: usize,
	) -> Card {
		let c = &self.conflicts[i];
		let uses_head = c.ours_label == "HEAD";
		let ours_name = if uses_head {
			self.head.as_deref().unwrap_or("HEAD")
		} else {
			&c.ours_label
		};
		let theirs_name = if c.theirs_label.is_empty() {
			tr!("file_merge.theirs_fallback")
		} else {
			Cow::Borrowed(c.theirs_label.as_str())
		};
		let ours_head = if c.ours_label.is_empty() {
			tr!("file_merge.ours_fallback")
		} else {
			Cow::Borrowed(c.ours_label.as_str())
		};
		let head = tr!(
			"file_merge.conflict",
			ordinal = ordinal,
			total = total,
			ours = ours_head,
			theirs = &theirs_name
		);
		let r = ui!(ui, self.root =>
			<div class="ed-mg-card" role="group" aria-label={head.clone()}>
				<div class="ed-mg-head">{head}</div>
				<div class="ed-mg-side ours">
					<div ref=ours_label_node class="ed-mg-label">{ours_label(ours_name)}</div>
					<div ref=ours class="ed-mg-code"/>
				</div>
				<div class="ed-mg-side theirs">
					<div class="ed-mg-label">{tr!("file_merge.theirs", name = theirs_name)}</div>
					<div ref=theirs class="ed-mg-code"/>
				</div>
				<div class="ed-mg-acts">
					<button class="ed-mg-ours tp-press tp-btn"
						on:click={move |app: &mut A, _| choose(app, id, i, Choice::Ours)}>{tr!("file_merge.keep_ours")}</button>
					<button class="ed-mg-theirs tp-press tp-btn"
						on:click={move |app: &mut A, _| choose(app, id, i, Choice::Theirs)}>{tr!("file_merge.take_theirs")}</button>
					<button class="ed-mg-both tp-press tp-btn"
						on:click={move |app: &mut A, _| choose(app, id, i, Choice::Both)}>{tr!("file_merge.keep_both")}</button>
				</div>
			</div>
		);
		for (side, lines) in [(r.ours, &c.ours), (r.theirs, &c.theirs)] {
			for line in lines.start..lines.end.min(lines.start + SIDE_MAX) {
				ui!(ui, side => <div class="ed-mg-cl">{text.line(line).into_owned()}</div>);
			}
			if lines.len() > SIDE_MAX {
				ui!(ui, side => <div class="ed-mg-none">{tr!("file_merge.more_lines", count = lines.len() - SIDE_MAX)}</div>);
			}
			if lines.is_empty() {
				ui!(ui, side => <div class="ed-mg-none">{tr!("file_merge.nothing")}</div>);
			}
		}
		Card { root: r.root, head_label: uses_head.then_some(r.ours_label_node) }
	}

	/// The pill: what is left, the steppers, and Stage Resolved lit once
	/// nothing is.
	fn sync_pill<A: 'static>(&self, ui: &mut Ui<A>) {
		let left = self.conflicts.len();
		ui.set_text(self.left, &tr!("file_merge.left", count = left));
		ui.toggle_class(self.left, "done", left == 0);
		for b in [self.prev, self.next] {
			ui.set_attr(b, "disabled", left < 2);
		}
		ui.toggle_class(self.stage, "on", left == 0);
		ui.set_attr(self.stage, "aria-disabled", if left == 0 { "false" } else { "true" });
	}
}

impl FileView {
	/// Shows or hides the merge view for `doc` as it stands: while a
	/// finger drives a text view whose file holds conflict markers (or had
	/// some resolved here), unless raw markers were asked for.
	pub(super) fn sync_merge<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let text = matches!(self.mode, Mode::Text | Mode::Source);
		let ready = self
			.disk
			.shown
			.as_ref()
			.is_none_or(|s| s.load == super::Load::Ready);
		if !(self.touch.on && text && ready && !self.disk.raw_conflicts) {
			self.drop_merge(ui);
			return;
		}
		if self.disk.merge.is_none() {
			// A new look only once the text changed and the keyboard is out
			// of it (typing never scans).
			if self.disk.merge_seen == Some(doc.version) || self.contains_focus(ui) {
				return;
			}
			self.disk.merge_seen = Some(doc.version);
			if !may_conflict(&doc.text) {
				return;
			}
			let mut view = MergeView::mount(ui, self.frame.body, self.head.bar, self.id);
			view.head.clone_from(&self.disk.merge_head);
			view.update(ui, self.id, doc);
			if view.idle() {
				ui.remove(view.root);
				ui.remove(view.pill);
				return;
			}
			ui.add_class(self.root, "merging");
			self.disk.merge = Some(view);
			return;
		}
		if let Some(view) = self.disk.merge.as_mut() {
			view.update(ui, self.id, doc);
			if view.idle() {
				self.drop_merge(ui);
			}
		}
	}

	/// Removes the merge view.
	pub(super) fn drop_merge<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(view) = self.disk.merge.take() {
			ui.remove(view.root);
			ui.remove(view.pill);
			ui.remove_class(self.root, "merging");
		}
	}

	/// Shows the raw conflict markers in the code view (`raw`, the `⋯`
	/// sheet's Edit raw) or the conflict cards again. Cheap when unchanged.
	pub fn set_raw_conflicts<A: EditorHost>(&mut self, ui: &mut Ui<A>, raw: bool) {
		if self.disk.raw_conflicts == raw {
			return;
		}
		self.disk.raw_conflicts = raw;
		self.disk.merge_seen = None;
		if raw {
			self.drop_merge(ui);
		}
	}

	/// Whether the raw conflict markers show ([`Self::set_raw_conflicts`]).
	pub const fn raw_conflicts(&self) -> bool {
		self.disk.raw_conflicts
	}

	/// While the merge view shows: the conflicts left and those resolved
	/// in it (the page's subtitle: `! 1 conflict · 1 resolved`).
	pub fn conflicts(&self) -> Option<(usize, usize)> {
		self
			.disk
			.merge
			.as_ref()
			.map(|m| (m.conflicts.len(), m.resolved.len()))
	}

	/// Names `HEAD` in the conflict cards without replacing their controls.
	pub fn set_merge_head<A: 'static>(&mut self, ui: &mut Ui<A>, head: Option<String>) {
		if let Some(view) = self.disk.merge.as_mut() {
			let name = head.as_deref().unwrap_or("HEAD");
			if view.head.as_deref().unwrap_or("HEAD") != name {
				let label = ours_label(name);
				for node in view.cards.iter().filter_map(|card| card.head_label) {
					ui.set_text(node, &label);
				}
			}
			view.head.clone_from(&head);
		}
		self.disk.merge_head = head;
	}

	/// Whether the merge view shows without knowing what `HEAD` is called
	/// (the host then says: [`Self::set_merge_head`]).
	pub const fn wants_merge_head(&self) -> bool {
		self.disk.merge.is_some() && self.disk.merge_head.is_none()
	}

	/// The file was staged as resolved: the merge view goes.
	pub fn merge_staged<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.drop_merge(ui);
	}
}

/// Resolves conflict `i` of block `id` as `choice`: one undoable edit.
fn choose<A: EditorHost>(app: &mut A, id: u64, i: usize, choice: Choice) {
	let Some(e) = app.editor(id) else {
		return;
	};
	let Some(doc) = e.doc.as_ref() else {
		return;
	};
	let Some(view) = e.view.disk.merge.as_mut() else {
		return;
	};
	// The cards were built on this text: a newer one renders first.
	if view.version != doc.version {
		return;
	}
	let Some(c) = view.conflicts.get(i).cloned() else {
		return;
	};
	let (range, text) = resolve(&doc.text, &c, choice);
	let changes = ChangeSet::replace(doc.text.len(), range, text.as_str());
	let kept = kept_lines(&c, choice);
	let shift = kept.cast_signed() - c.lines.len().cast_signed();
	for r in &mut view.resolved {
		if r.lines.start >= c.lines.end {
			r.lines =
				r.lines.start.saturating_add_signed(shift)..r.lines.end.saturating_add_signed(shift);
		}
	}
	let start = c.lines.start;
	view
		.resolved
		.push(Resolved { lines: start..start + kept, text, how: choice });
	let height = view.cards.get(i).map(|card| e.ui.rect(card.root).h);
	view.fold = height.map(|h| (start, h));
	drop(e);
	crate::apply_edit(app, id, changes, EditKind::Other);
	app.feel(Feel::Light);
}

/// Moves the steppers to the next (`forward`) or previous conflict and
/// scrolls its card into view.
fn step<A: EditorHost>(app: &mut A, id: u64, forward: bool) {
	let Some(e) = app.editor(id) else {
		return;
	};
	let Some(view) = e.view.disk.merge.as_mut() else {
		return;
	};
	let n = view.conflicts.len();
	if n == 0 {
		return;
	}
	view.at = if forward {
		(view.at + 1) % n
	} else {
		(view.at + n - 1) % n
	};
	if let Some(card) = view.cards.get(view.at) {
		e.ui.scroll_into_view(card.root, ScrollBlock::Start);
	}
	drop(e);
	app.feel(Feel::Selection);
}

/// Stage Resolved: once nothing is left, the host saves and stages the
/// file.
fn stage_resolved<A: EditorHost>(app: &mut A, id: u64) {
	let done = app
		.editor(id)
		.and_then(|e| e.view.disk.merge.as_ref().map(|m| m.conflicts.is_empty()))
		.unwrap_or(false);
	if done {
		app.action(id, FileAction::StageResolved);
	} else {
		app.feel(Feel::Warning);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const TWO: &str = "fn a() {}\n<<<<<<< HEAD\nours 1\n=======\ntheirs 1\ntheirs 2\n>>>>>>> \
	                   feature/phone\nmid\n<<<<<<< HEAD\n||||||| base\nold\n=======\n>>>>>>> \
	                   feature/phone\nend\n";

	#[test]
	fn markers_parse_into_sides_and_labels() {
		let text = Rope::from(TWO);
		let got = parse(&text);
		assert_eq!(got.len(), 2);
		assert_eq!(got[0], Conflict {
			lines:        1..7,
			ours:         2..3,
			theirs:       4..6,
			ours_label:   String::from("HEAD"),
			theirs_label: String::from("feature/phone"),
		});
		// diff3: the base section belongs to neither side.
		assert_eq!(
			(got[1].lines.clone(), got[1].ours.clone(), got[1].theirs.clone()),
			(8..13, 9..9, 12..12)
		);
	}

	#[test]
	fn near_markers_and_open_blocks_are_no_conflicts() {
		let text = Rope::from("<<<<<<<< eight\n=======\n>>>>>>> x\n<<<<<<< a\nno end\n=======\n");
		assert!(parse(&text).is_empty());
		let crlf = Rope::from("<<<<<<< a\r\nx\r\n=======\r\ny\r\n>>>>>>> b\r\n");
		assert_eq!(parse(&crlf).len(), 1);
	}

	#[test]
	fn choices_replace_the_block() {
		let text = Rope::from(TWO);
		let c = &parse(&text)[0];
		let apply = |choice| {
			let (range, with) = resolve(&text, c, choice);
			let mut out = String::from(TWO);
			out.replace_range(range, &with);
			out
		};
		assert!(apply(Choice::Ours).starts_with("fn a() {}\nours 1\nmid\n"));
		assert!(apply(Choice::Theirs).starts_with("fn a() {}\ntheirs 1\ntheirs 2\nmid\n"));
		assert!(apply(Choice::Both).starts_with("fn a() {}\nours 1\ntheirs 1\ntheirs 2\nmid\n"));
		assert_eq!((kept_lines(c, Choice::Ours), kept_lines(c, Choice::Both)), (1, 3));
	}

	#[test]
	fn a_block_ending_the_text_keeps_its_missing_break() {
		let raw = "a\n<<<<<<< x\nb\n=======\nc\n>>>>>>> y";
		let text = Rope::from(raw);
		let c = &parse(&text)[0];
		let (range, with) = resolve(&text, c, Choice::Theirs);
		let mut out = String::from(raw);
		out.replace_range(range, &with);
		assert_eq!(out, "a\nc");
	}

	#[test]
	fn far_unchanged_runs_fold() {
		let card = |r: Range<usize>, i| (r, Seg::Card(i));
		// One conflict at lines 40–44 of 100: context on both sides.
		let got = segments(100, &[card(40..45, 0)]);
		assert_eq!(got, vec![
			Seg::Fold(0..30),
			Seg::Lines(30..40),
			Seg::Card(0),
			Seg::Lines(45..55),
			Seg::Fold(55..100),
		]);
		// Short runs stay whole.
		assert_eq!(segments(12, &[card(3..6, 0)]), vec![
			Seg::Lines(0..3),
			Seg::Card(0),
			Seg::Lines(6..12)
		]);
	}
}
