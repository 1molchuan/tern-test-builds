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

use std::ops::Range;

use stencil_code::{
	Document,
	work::{self, Budget, Handle, Task},
};
use stencil_diff::layout::{self, Kind, Row, Vis};
use stencil_textbuf::{ChangeSet, EditKind, Rope};
use stencil_thread::Wake;
use stencil_ui::{NodeId, Ui, ui};

use crate::{FileAction, host::EditorHost};

/// Context lines shown around each difference.
const CONTEXT: usize = 2;
/// Lines a hunk side shows before it folds the rest into a count.
const SIDE_MAX: usize = 400;
/// Edit distance past which the diff gives up and shows one hunk.
const MAX_EDIT: usize = 50_000;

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
}

impl CompareView {
	/// Mounts the panel of block `id` under `parent`, comparing `disk`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, disk: Rope) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-compare" role="region" aria-label="Compare with disk">
				<div class="ed-cmp-head">
					<span class="ed-cmp-side-t disk">"Disk"</span>
					<span class="ed-cmp-side-t mine">"Yours"</span>
					<span ref=count class="ed-cmp-count"/>
					<span class="ed-sp"/>
					<button class="btn sm quiet" title="Replace your text with the disk version (undoable)"
						on:click={move |app: &mut A, _| use_disk(app, id)}>"Use disk version"</button>
					<button class="btn sm" title="Keep your text; the next save overwrites the disk"
						on:click={move |app: &mut A, _| done(app, id)}>"Done"</button>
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
		}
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
	fn render<A: EditorHost>(&self, ui: &mut Ui<A>) {
		ui.clear_children(self.list);
		let id = self.id;
		let open: Vec<usize> = (0..self.hunks.len())
			.filter(|&i| !self.kept.contains(&self.mine_text(i)))
			.collect();
		let label = match open.len() {
			0 => String::from("No differences left"),
			1 => String::from("1 difference"),
			n => format!("{n} differences"),
		};
		ui.set_text(self.count, &label);
		for i in open {
			let h = &self.hunks[i];
			let first = h.mine.start + 1;
			let title = if h.mine.is_empty() {
				format!("Removed after line {}", h.mine.start)
			} else if h.mine.len() == 1 {
				format!("Line {first}")
			} else {
				format!("Lines {first}–{}", h.mine.end)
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
									<button class="btn sm quiet" on:click={move |app: &mut A, _| take_disk(app, id, i)}>"Take disk"</button>
									<button class="btn sm quiet" on:click={move |app: &mut A, _| keep_mine(app, id, i)}>"Keep mine"</button>
								</div>
								<div class="ed-cmp-cols">
									<div ref=left class="ed-cmp-side disk" aria-label="Disk"/>
									<div ref=right class="ed-cmp-side mine" aria-label="Yours"/>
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
		ui!(ui, parent => <div class="ed-cmp-more">{format!("… {} more lines", lines.len() - SIDE_MAX)}</div>);
	}
	if lines.is_empty() {
		ui!(ui, parent => <div class="ed-cmp-none">"(none)"</div>);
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
	let Some(view) = e.view.compare_ref() else {
		return;
	};
	let Some(h) = view.hunks.get(i).cloned() else {
		return;
	};
	let Some(doc) = e.doc.as_ref() else {
		return;
	};
	// The hunks were computed on this text: a newer buffer re-diffs first.
	if Some(doc.version) != view.version {
		return;
	}
	let theirs = view.disk.text(byte_range(&view.disk, h.disk)).into_owned();
	let mine = byte_range(&view.mine, h.mine);
	let changes = ChangeSet::replace(view.mine.len(), mine, theirs.as_str());
	drop(e);
	crate::apply_edit(app, id, changes, EditKind::Other);
}

/// Hides hunk `i`, keeping the buffer's lines.
fn keep_mine<A: EditorHost>(app: &mut A, id: u64, i: usize) {
	let Some(e) = app.editor(id) else {
		return;
	};
	let ui = e.ui;
	let Some(view) = e.view.compare_mut() else {
		return;
	};
	let text = view.mine_text(i);
	view.kept.push(text);
	view.render(ui);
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
