//! Compare: the disk version of a file beside the unsaved buffer, hunk by
//! hunk, opened from the conflict bar (and "Compare" when a save would
//! overwrite an unseen disk change).
//!
//! DOM: `<div class="ed-compare" role="region">` over the block's body: a
//! head (`Disk` · `Yours`, the change count, *Use disk version* and
//! *Done*), then one `.ed-cmp-hunk` per difference with two mono columns
//! (disk lines in `--bad` tint, buffer lines in `--ok` tint, context
//! plain) and the hunk's own *Take disk* / *Keep mine*. Taking a hunk is
//! one undoable edit of the buffer (the host forwards it like typing);
//! keeping one hides it. The diff runs on the work pool over rope
//! snapshots and re-runs whenever the buffer changes, so the list always
//! shows what is left to decide.
//!
//! While a finger drives it ([`CompareView::set_touch`], a phone's child
//! page) the hunks stack full width: a lead line, then per difference a
//! `.ed-cmp-card` (`Line 120 · your edit` · `2 of 2`, the `On disk` lines
//! above `Yours`, then Take disk · Keep mine); a decided difference folds
//! into one `.ed-cmp-done` line (`✓ Line 26 · took the disk's · Undo`), and
//! `.ed-cmp-foot` at the foot holds Keep all mine · **Use disk version**.

use std::ops::Range;

use stencil_code::{
	Document, Feel,
	work::{self, Budget, Handle, Task},
};
use stencil_diff::layout::{self, Kind, Row, Vis};
use stencil_icons::Icon;
use stencil_kit::motion::{Frame, OUT, fling::SpringParams, flip_spring, frames, timing};
use stencil_textbuf::{ChangeSet, EditKind, Rope};
use stencil_thread::Wake;
use stencil_ui::{NodeId, Ui, anim::Fill, css::Property, gfx::Rect, ui};

use crate::{FileAction, host::EditorHost};

/// Context lines shown around each difference.
const CONTEXT: usize = 2;
/// Lines a hunk side shows before it folds the rest into a count.
const SIDE_MAX: usize = 400;
/// Edit distance past which the diff gives up and shows one hunk.
const MAX_EDIT: usize = 50_000;
/// Lines a decided difference shows under its line.
const DONE_LINES: usize = 3;
/// Rows after a folding card that slide up with it.
const FOLD_NODES: usize = 40;

/// A card folded into `node` under `parent`, `delta` px shorter: `node`
/// fades in and the rows after it slide up into place on the smooth spring
/// (.5, 0).
pub(crate) fn fold_motion<A: 'static>(ui: &mut Ui<A>, parent: NodeId, node: NodeId, delta: f32) {
	let fade =
		frames([Frame::new().set(Property::Opacity, "0"), Frame::new().set(Property::Opacity, "1")]);
	ui.animate(node, fade, timing(250.0, OUT, Fill::Backwards));
	if delta.abs() < 0.5 {
		return;
	}
	let spring = SpringParams::from_duration(0.5, 0.0);
	let after: Vec<NodeId> = ui
		.children(parent)
		.iter()
		.copied()
		.skip_while(|&n| n != node)
		.skip(1)
		.take(FOLD_NODES)
		.collect();
	for n in after {
		let to = Rect::new(0.0, 0.0, 1.0, 1.0);
		let from = Rect::new(0.0, delta, 1.0, 1.0);
		flip_spring(ui, n, from, to, (spring.k, spring.c), Fill::Backwards);
	}
}

/// The diff of `disk` against `mine` on the work pool.
pub(crate) fn diff(disk: Rope, mine: Rope, waker: &Wake) -> Handle<Vec<Hunk>> {
	work::spawn(Diff { disk, mine }, waker.clone())
}

/// A difference decided on a phone ([`CompareView::set_touch`]): folded
/// into one line with Undo.
#[derive(Clone, Debug)]
struct Decided {
	/// Its disk lines (the disk never changes: its key).
	disk:   Range<usize>,
	/// Where it starts in the buffer now.
	line:   usize,
	/// The disk's lines were taken (else yours were kept).
	took:   bool,
	/// The disk's text of it.
	theirs: String,
	/// Your text of it.
	mine:   String,
}

/// One difference: the disk's lines against the buffer's (half-open line
/// ranges, context excluded).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
	/// Lines of the disk version.
	pub disk: Range<usize>,
	/// Lines of the buffer.
	pub mine: Range<usize>,
}

/// The hunks between `disk` and `mine`, by lines (Myers, bounded: past
/// [`MAX_EDIT`] the whole text is one hunk).
pub fn hunks(disk: &Rope, mine: &Rope) -> Vec<Hunk> {
	let a: Vec<std::borrow::Cow<'_, str>> = (0..disk.len_lines()).map(|i| disk.line(i)).collect();
	let b: Vec<std::borrow::Cow<'_, str>> = (0..mine.len_lines()).map(|i| mine.line(i)).collect();
	let a: Vec<&str> = a.iter().map(AsRef::as_ref).collect();
	let b: Vec<&str> = b.iter().map(AsRef::as_ref).collect();
	let (ia, ib) = stencil_diff::intern(&a, &b);
	let Some(runs) = stencil_diff::myers_diff_bounded(&ia, &ib, MAX_EDIT) else {
		return if a == b {
			Vec::new()
		} else {
			vec![Hunk { disk: 0..a.len(), mine: 0..b.len() }]
		};
	};
	let mut out: Vec<Hunk> = Vec::new();
	let (mut i, mut j) = (0usize, 0usize);
	for run in runs {
		let n = run.count as usize;
		if run.removed || run.added {
			let (disk, mine) = if run.removed {
				(i..i + n, j..j)
			} else {
				(i..i, j..j + n)
			};
			// A removal followed by an addition is one replacement.
			match out.last_mut() {
				Some(last) if last.disk.end == disk.start && last.mine.end == mine.start => {
					last.disk.end = disk.end;
					last.mine.end = mine.end;
				},
				_ => out.push(Hunk { disk, mine }),
			}
		}
		if !run.added {
			i += n;
		}
		if !run.removed {
			j += n;
		}
	}
	out
}

/// The diff, on the work pool.
struct Diff {
	/// The disk version.
	disk: Rope,
	/// The buffer.
	mine: Rope,
}

impl Task for Diff {
	type Out = Vec<Hunk>;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let _span = tracing::debug_span!("compare_diff").entered();
		out.push(hunks(&self.disk, &self.mine));
		true
	}
}

/// The compare panel of one file block (see the module docs).
pub struct CompareView {
	/// Block id.
	id:      u64,
	/// `.ed-compare`.
	root:    NodeId,
	/// The change count in the head.
	count:   NodeId,
	/// `.ed-cmp-list`.
	list:    NodeId,
	/// The disk version.
	disk:    Rope,
	/// The buffer version the hunks were computed on.
	version: Option<u64>,
	/// The buffer text they were computed on.
	mine:    Rope,
	/// The diff running.
	diff:    Option<Handle<Vec<Hunk>>>,
	/// The hunks shown.
	hunks:   Vec<Hunk>,
	/// Hunks kept as they are (by their buffer text), hidden.
	kept:    Vec<String>,
	/// A finger drives it: hunks stack ([`Self::set_touch`]).
	touch:   bool,
	/// The touch foot (Keep all mine · Use disk version), while touch.
	foot:    Option<NodeId>,
	/// The caret's line in the buffer when it opened (`your edit`).
	caret:   Option<usize>,
	/// The differences decided in touch, by disk line.
	decided: Vec<Decided>,
	/// A card folding: its disk line and height, for the motion once the
	/// list shows it decided.
	fold:    Option<(usize, f32)>,
	/// The touch cards shown, by their disk line.
	cards:   Vec<(usize, NodeId)>,
}

impl CompareView {
	/// Mounts the panel of block `id` under `parent`, comparing `disk`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, disk: Rope) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-compare" role="region" aria-label={stencil_i18n::tr!("data_compare.region")}>
				<div class="ed-cmp-head">
					<span class="ed-cmp-side-t disk">{stencil_i18n::tr!("data_compare.disk")}</span>
					<span class="ed-cmp-side-t mine">{stencil_i18n::tr!("data_compare.yours")}</span>
					<span ref=count class="ed-cmp-count"/>
					<span class="ed-sp"/>
					<button class="btn sm quiet" title={stencil_i18n::tr!("data_compare.use_disk_hint")}
						on:click={move |app: &mut A, _| use_disk(app, id)}>{stencil_i18n::tr!("data_compare.use_disk")}</button>
					<button class="btn sm" title={stencil_i18n::tr!("data_compare.done_hint")}
						on:click={move |app: &mut A, _| done(app, id)}>{stencil_i18n::tr!("data_compare.done")}</button>
				</div>
				<div ref=list class="ed-cmp-list"/>
			</div>
		);
		Self {
			id,
			root: r.root,
			count: r.count,
			list: r.list,
			disk,
			version: None,
			mine: Rope::new(),
			diff: None,
			hunks: Vec::new(),
			kept: Vec::new(),
			touch: false,
			foot: None,
			caret: None,
			decided: Vec::new(),
			fold: None,
			cards: Vec::new(),
		}
	}

	/// Whether a finger drives it: the hunks stack full width with their
	/// choices under them, decided ones fold to a line with Undo, and the
	/// foot holds Keep all mine · Use disk version.
	pub fn set_touch<A: EditorHost>(&mut self, ui: &mut Ui<A>, on: bool) {
		if self.touch == on {
			return;
		}
		self.touch = on;
		ui.toggle_class(self.root, "touch", on);
		if let Some(foot) = self.foot.take() {
			ui.remove(foot);
		}
		if on {
			let id = self.id;
			let r = ui!(ui, self.root =>
				<div class="ed-cmp-foot">
					<button class="ed-cmp-all tp-press tp-btn"
						on:click={move |app: &mut A, _| done(app, id)}>{stencil_i18n::tr!("data_compare.keep_all")}</button>
					<button class="ed-cmp-use tp-press tp-btn"
						on:click={move |app: &mut A, _| use_disk(app, id)}>{stencil_i18n::tr!("data_compare.use_disk")}</button>
				</div>
			);
			self.foot = Some(r.root);
		}
		self.render(ui);
	}

	/// The buffer's line the caret was on (a hunk there reads `your edit`).
	pub const fn set_caret(&mut self, line: Option<usize>) {
		self.caret = line;
	}

	/// What the page's subtitle says: `disk ≠ yours · 2 differences`.
	pub fn summary(&self) -> String {
		let open = (0..self.hunks.len())
			.filter(|&i| !self.kept.contains(&self.mine_text(i)))
			.count();
		stencil_i18n::tr!(
			"data_compare.summary",
			count = open + if self.touch { self.decided.len() } else { 0 },
		)
	}

	/// `.ed-compare`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Follows the buffer: re-diffs when it changed since the hunks shown.
	pub fn show(&mut self, doc: &Document, waker: &Wake) {
		if self.version == Some(doc.version) {
			return;
		}
		self.version = Some(doc.version);
		self.mine = doc.text.snapshot();
		self.diff = Some(work::spawn(
			Diff { disk: self.disk.snapshot(), mine: self.mine.snapshot() },
			waker.clone(),
		));
	}

	/// Whether the hunks shown are the diff of the buffer's text as last
	/// shown (no diff running on a worker).
	pub const fn settled(&self) -> bool {
		self.diff.is_none()
	}

	/// Pulls a finished diff into the list; whether frames are needed.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let Some(diff) = &self.diff else {
			return false;
		};
		let mut got = None;
		let done = diff.drain(|h| got = Some(h));
		if let Some(hunks) = got {
			self.hunks = hunks;
			self.render(ui);
		}
		if done {
			self.diff = None;
		}
		!done
	}

	/// The buffer text of hunk `i` (what "Keep mine" remembers).
	fn mine_text(&self, i: usize) -> String {
		self.hunks.get(i).map_or_default(|h| {
			let range = byte_range(&self.mine, h.mine.clone());
			self.mine.text(range).into_owned()
		})
	}

	/// Rebuilds the hunk list.
	fn render<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if self.touch {
			self.render_touch(ui);
			return;
		}
		ui.clear_children(self.list);
		let id = self.id;
		let open: Vec<usize> = (0..self.hunks.len())
			.filter(|&i| !self.kept.contains(&self.mine_text(i)))
			.collect();
		let label = stencil_i18n::tr!("data_compare.differences", count = open.len());
		ui.set_text(self.count, &label);
		for i in open {
			let h = &self.hunks[i];
			let first = h.mine.start + 1;
			let title = if h.mine.is_empty() {
				stencil_i18n::tr!("data_compare.removed", line = h.mine.start)
			} else if h.mine.len() == 1 {
				stencil_i18n::tr!("data_compare.line", line = first)
			} else {
				stencil_i18n::tr!("data_compare.lines", first = first, last = h.mine.end)
			};
			let mut rows = vec![Row { kind: Kind::Hunk, old: false, new: false }];
			let mut lines = vec![(None, None)];
			let mut add = |changed, disk: Range<usize>, mine: Range<usize>| {
				for offset in 0..disk.len().max(mine.len()) {
					let old = (offset < disk.len()).then(|| disk.start + offset);
					let new = (offset < mine.len()).then(|| mine.start + offset);
					let kind = if changed { Kind::Change } else { Kind::Context };
					rows.push(Row { kind, old: old.is_some(), new: new.is_some() });
					lines.push((old, new));
				}
			};
			add(
				false,
				h.disk.start.saturating_sub(CONTEXT)..h.disk.start,
				h.mine.start.saturating_sub(CONTEXT)..h.mine.start,
			);
			add(
				true,
				h.disk.start..h.disk.end.min(h.disk.start.saturating_add(SIDE_MAX)),
				h.mine.start..h.mine.end.min(h.mine.start.saturating_add(SIDE_MAX)),
			);
			add(
				false,
				h.disk.end
					..h.disk
						.end
						.saturating_add(CONTEXT)
						.min(self.disk.len_lines()),
				h.mine.end
					..h.mine
						.end
						.saturating_add(CONTEXT)
						.min(self.mine.len_lines()),
			);
			let mut sides = None;
			for vis in layout::split(&rows).vis {
				match vis {
					Vis::Hunk { .. } => {
						let r = ui!(ui, self.list =>
							<div class="ed-cmp-hunk">
								<div class="ed-cmp-hh">
									<span class="ed-cmp-where">{title.clone()}</span>
									<span class="ed-sp"/>
									<button class="btn sm quiet" on:click={move |app: &mut A, _| take_disk(app, id, i)}>{stencil_i18n::tr!("data_compare.take_disk")}</button>
									<button class="btn sm quiet" on:click={move |app: &mut A, _| keep_mine(app, id, i)}>{stencil_i18n::tr!("data_compare.keep_mine")}</button>
								</div>
								<div class="ed-cmp-cols">
									<div ref=left class="ed-cmp-side disk" aria-label={stencil_i18n::tr!("data_compare.disk")}/>
									<div ref=right class="ed-cmp-side mine" aria-label={stencil_i18n::tr!("data_compare.yours")}/>
								</div>
							</div>
						);
						sides = Some((r.left, r.right));
					},
					Vis::Pair { row } => {
						let (left, right) = sides.expect("split rows follow their hunk");
						let (old, new) = lines[row];
						let changed = matches!(&rows[row].kind, Kind::Change);
						if let Some(line) = old {
							side_line(ui, left, &self.disk, line, changed.then_some("del"));
						}
						if let Some(line) = new {
							side_line(ui, right, &self.mine, line, changed.then_some("add"));
						}
					},
					_ => unreachable!("split layout contains only hunks and pairs"),
				}
			}
			let (left, right) = sides.expect("split layout contains the hunk");
			side_end(ui, left, &h.disk);
			side_end(ui, right, &h.mine);
		}
	}

	/// Rebuilds the list stacked, for a finger (see the module docs).
	fn render_touch<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		ui.clear_children(self.list);
		let id = self.id;
		ui!(ui, self.list =>
			<div class="ed-cmp-lead">{stencil_i18n::tr!("data_compare.lead")}</div>
		);
		// Open hunks and decided ones, by their disk lines.
		let mut items: Vec<(usize, Option<usize>, Option<usize>)> = (0..self.hunks.len())
			.filter(|&i| !self.kept.contains(&self.mine_text(i)))
			.map(|i| (self.hunks[i].disk.start, Some(i), None))
			.chain(
				self
					.decided
					.iter()
					.enumerate()
					.map(|(d, x)| (x.disk.start, None, Some(d))),
			)
			.collect();
		items.sort_by_key(|&(at, ..)| at);
		let total = items.len();
		ui.set_text(self.count, &self.summary());
		let mut folded = None;
		self.cards.clear();
		for (n, (at, open, decided)) in items.into_iter().enumerate() {
			if let Some(i) = open {
				let card = self.card(ui, i, n + 1, total);
				self.cards.push((at, card));
			} else if let Some(d) = decided {
				let x = &self.decided[d];
				let title = if x.took {
					stencil_i18n::tr!("data_compare.took", line = x.line + 1)
				} else {
					stencil_i18n::tr!("data_compare.kept", line = x.line + 1)
				};
				let r = ui!(ui, self.list =>
					<div class="ed-cmp-done">
						<div class="ed-cmp-dh">
							<i:check/>
							<span class="ed-cmp-where">{title}</span>
							<button class="ed-cmp-undo tp-press"
								on:click={move |app: &mut A, _| undo(app, id, d)}>{stencil_i18n::tr!("data_compare.undo")}</button>
						</div>
						<div ref=rows class="ed-cmp-side"/>
					</div>
				);
				let text = if x.took { &x.theirs } else { &x.mine };
				for (k, line) in xutf::lines_str(text, xutf::LineEnds::Lf)
					.take(DONE_LINES)
					.enumerate()
				{
					let line = line.text();
					ui!(ui, r.rows =>
						<div class="ed-cmp-row">
							<span class="ed-cmp-ln">{(x.line + k + 1).to_string()}</span>
							<span class="ed-cmp-tx">{line.to_owned()}</span>
						</div>
					);
				}
				if self.fold.is_some_and(|(at, _)| at == x.disk.start) {
					folded = Some(r.root);
				}
			}
		}
		if let (Some(node), Some((_, was))) = (folded, self.fold.take()) {
			let now = ui.rect(node).h;
			fold_motion(ui, self.list, node, was - now);
		}
	}

	/// Open hunk `i`'s card, the `n`th of `total`.
	fn card<A: EditorHost>(&self, ui: &mut Ui<A>, i: usize, n: usize, total: usize) -> NodeId {
		let id = self.id;
		let h = &self.hunks[i];
		let yours = self
			.caret
			.is_some_and(|c| h.mine.contains(&c) || h.mine.start == c || h.mine.end == c);
		let title = match (h.mine.len(), yours) {
			(0, true) => stencil_i18n::tr!("data_compare.after_yours", line = h.mine.start),
			(0, false) => stencil_i18n::tr!("data_compare.after_disk", line = h.mine.start),
			(1, true) => stencil_i18n::tr!("data_compare.line_yours", line = h.mine.start + 1),
			(1, false) => stencil_i18n::tr!("data_compare.line_disk", line = h.mine.start + 1),
			(_, true) => stencil_i18n::tr!(
				"data_compare.lines_yours",
				first = h.mine.start + 1,
				last = h.mine.end,
			),
			(_, false) => stencil_i18n::tr!(
				"data_compare.lines_disk",
				first = h.mine.start + 1,
				last = h.mine.end,
			),
		};
		let r = ui!(ui, self.list =>
			<div class="ed-cmp-card">
				<div class="ed-cmp-ch">
					<span class="ed-cmp-where">{title}</span>
					<span class="ed-cmp-of">{stencil_i18n::tr!("data_compare.position", n = n, total = total)}</span>
				</div>
				<div class="ed-cmp-sl disk">{stencil_i18n::tr!("data_compare.on_disk")}</div>
				<div ref=disk class="ed-cmp-side disk"/>
				<div class="ed-cmp-sl mine">{stencil_i18n::tr!("data_compare.yours")}</div>
				<div ref=mine class="ed-cmp-side mine"/>
				<div class="ed-cmp-acts">
					<button class="ed-cmp-take tp-press tp-btn"
						on:click={move |app: &mut A, _| take_disk(app, id, i)}>{stencil_i18n::tr!("data_compare.take_disk")}</button>
					<button class="ed-cmp-keep tp-press tp-btn"
						on:click={move |app: &mut A, _| keep_mine(app, id, i)}>{stencil_i18n::tr!("data_compare.keep_mine")}</button>
				</div>
			</div>
		);
		for line in h.disk.start..h.disk.end.min(h.disk.start.saturating_add(SIDE_MAX)) {
			side_line(ui, r.disk, &self.disk, line, Some("del"));
		}
		for line in h.mine.start..h.mine.end.min(h.mine.start.saturating_add(SIDE_MAX)) {
			side_line(ui, r.mine, &self.mine, line, Some("add"));
		}
		side_end(ui, r.disk, &h.disk);
		side_end(ui, r.mine, &h.mine);
		r.root
	}

	/// The open hunks left (touch: what the next decision leaves).
	fn open(&self) -> usize {
		(0..self.hunks.len())
			.filter(|&i| !self.kept.contains(&self.mine_text(i)))
			.count()
	}

	/// Card `i`'s height, by its disk line (the fold's start).
	fn card_height<A: 'static>(&self, ui: &mut Ui<A>, i: usize) -> Option<f32> {
		let key = self.hunks.get(i)?.disk.start;
		let &(_, card) = self.cards.iter().find(|(at, _)| *at == key)?;
		ui.contains(card).then(|| ui.rect(card).h)
	}

	/// Moves decided differences after buffer line `line` by `by` lines.
	fn shift(&mut self, line: usize, by: isize) {
		for x in &mut self.decided {
			if x.line > line {
				x.line = x.line.saturating_add_signed(by);
			}
		}
	}
}

/// Renders a line on one side of a split row.
fn side_line<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	text: &Rope,
	line: usize,
	class: Option<&str>,
) {
	let row = ui!(ui, parent =>
		<div class="ed-cmp-row">
			<span class="ed-cmp-ln">{(line + 1).to_string()}</span>
			<span class="ed-cmp-tx">{text.line(line).into_owned()}</span>
		</div>
	)
	.root;
	if let Some(class) = class {
		ui.add_class(row, class);
	}
}

/// Appends the fold count or empty-side indicator after the side's lines.
fn side_end<A: 'static>(ui: &mut Ui<A>, parent: NodeId, lines: &Range<usize>) {
	if lines.len() > SIDE_MAX {
		ui!(ui, parent => <div class="ed-cmp-more">{stencil_i18n::tr!("data_compare.more", count = lines.len() - SIDE_MAX)}</div>);
	}
	if lines.is_empty() {
		ui!(ui, parent => <div class="ed-cmp-none">{stencil_i18n::tr!("data_compare.empty")}</div>);
	}
}

/// The bytes of `lines` in `text`, their line breaks included.
fn byte_range(text: &Rope, lines: Range<usize>) -> Range<usize> {
	let at = |line: usize| {
		if line >= text.len_lines() {
			text.len()
		} else {
			text.line_to_byte(line)
		}
	};
	at(lines.start)..at(lines.end)
}

/// Replaces hunk `i`'s buffer lines with the disk's (one undoable edit).
fn take_disk<A: EditorHost>(app: &mut A, id: u64, i: usize) {
	let Some(e) = app.editor(id) else {
		return;
	};
	let Some(doc) = e.doc.as_ref() else {
		return;
	};
	let version = doc.version;
	let Some(view) = e.view.compare_mut() else {
		return;
	};
	let Some(h) = view.hunks.get(i).cloned() else {
		return;
	};
	// The hunks were computed on this text: a newer buffer re-diffs first.
	if Some(version) != view.version {
		return;
	}
	let theirs = view
		.disk
		.text(byte_range(&view.disk, h.disk.clone()))
		.into_owned();
	let mine = byte_range(&view.mine, h.mine.clone());
	let last = view.open() == 1;
	if view.touch {
		let height = view.card_height(e.ui, i);
		view.fold = height.map(|px| (h.disk.start, px));
		view.shift(h.mine.start, h.disk.len().cast_signed() - h.mine.len().cast_signed());
		view.decided.push(Decided {
			disk:   h.disk.clone(),
			line:   h.mine.start,
			took:   true,
			theirs: theirs.clone(),
			mine:   view.mine.text(mine.clone()).into_owned(),
		});
	}
	let touch = view.touch;
	let changes = ChangeSet::replace(view.mine.len(), mine, theirs.as_str());
	drop(e);
	crate::apply_edit(app, id, changes, EditKind::Other);
	if touch {
		app.feel(if last { Feel::Success } else { Feel::Light });
	}
}

/// Undoes decided difference `d` (touch): a taken one gets your lines
/// back (one undoable edit), a kept one shows again.
fn undo<A: EditorHost>(app: &mut A, id: u64, d: usize) {
	let Some(e) = app.editor(id) else {
		return;
	};
	let Some(doc) = e.doc.as_ref() else {
		return;
	};
	let text = doc.text.snapshot();
	let Some(view) = e.view.compare_mut() else {
		return;
	};
	if d >= view.decided.len() {
		return;
	}
	let x = view.decided.remove(d);
	if !x.took {
		if let Some(at) = view.kept.iter().position(|k| *k == x.mine) {
			view.kept.remove(at);
		}
		view.render(e.ui);
		drop(e);
		app.feel(Feel::Light);
		return;
	}
	let lines = xutf::lines_str(&x.theirs, xutf::LineEnds::Lf).count();
	let range = byte_range(&text, x.line..x.line + lines);
	// Changed since: nothing to give back, the line just goes.
	if text.text(range.clone()) != x.theirs {
		view.render(e.ui);
		return;
	}
	view.shift(
		x.line,
		xutf::lines_str(&x.mine, xutf::LineEnds::Lf)
			.count()
			.cast_signed()
			- lines.cast_signed(),
	);
	let changes = ChangeSet::replace(text.len(), range, x.mine.as_str());
	drop(e);
	crate::apply_edit(app, id, changes, EditKind::Other);
	app.feel(Feel::Light);
}

/// Hides hunk `i`, keeping the buffer's lines.
fn keep_mine<A: EditorHost>(app: &mut A, id: u64, i: usize) {
	let Some(e) = app.editor(id) else {
		return;
	};
	let Some(view) = e.view.compare_mut() else {
		return;
	};
	let text = view.mine_text(i);
	let last = view.open() == 1;
	if view.touch
		&& let Some(h) = view.hunks.get(i).cloned()
	{
		let height = view.card_height(e.ui, i);
		view.fold = height.map(|px| (h.disk.start, px));
		view.decided.push(Decided {
			disk:   h.disk.clone(),
			line:   h.mine.start,
			took:   false,
			theirs: view.disk.text(byte_range(&view.disk, h.disk)).into_owned(),
			mine:   text.clone(),
		});
	}
	let touch = view.touch;
	view.kept.push(text);
	view.render(e.ui);
	drop(e);
	if touch {
		app.feel(if last { Feel::Success } else { Feel::Light });
	}
}

/// Replaces the whole buffer with the disk version and closes the panel.
fn use_disk<A: EditorHost>(app: &mut A, id: u64) {
	if let Some(e) = app.editor(id) {
		e.view.close_compare(e.ui);
	}
	app.action(id, FileAction::UseDisk);
}

/// Closes the panel: the disk version is seen, so the next save
/// overwrites it without asking.
fn done<A: EditorHost>(app: &mut A, id: u64) {
	if let Some(e) = app.editor(id) {
		e.view.close_compare(e.ui);
	}
	app.action(id, FileAction::KeepMine);
}

#[cfg(test)]
mod tests {
	use super::*;

	fn rope(s: &str) -> Rope {
		Rope::from(s)
	}

	#[test]
	fn hunks_pair_removals_with_additions_and_skip_equal_lines() {
		let disk = rope("a\nb\nc\nd\ne\n");
		let mine = rope("a\nB\nc\nd\ne\nf\n");
		assert_eq!(hunks(&disk, &mine), vec![Hunk { disk: 1..2, mine: 1..2 }, Hunk {
			disk: 5..5,
			mine: 5..6,
		},]);
		assert!(hunks(&disk, &disk.snapshot()).is_empty());
	}

	#[test]
	fn taking_every_hunk_yields_the_disk_text() {
		let disk = rope("one\ntwo\nthree\nfour\n");
		let mut mine = rope("zero\none\n2\nthree\n");
		// Apply from the last hunk back, so earlier line numbers hold.
		for h in hunks(&disk, &mine).into_iter().rev() {
			let theirs = disk.text(byte_range(&disk, h.disk)).into_owned();
			let range = byte_range(&mine, h.mine);
			mine.replace(range, &theirs);
		}
		assert_eq!(mine.text(0..mine.len()), disk.text(0..disk.len()));
	}
}
