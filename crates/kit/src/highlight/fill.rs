//! Highlighting code already shown in DOM elements, in the background.
//!
//! [`fill`] starts a [`super::Job`] over the lines and polls it from a
//! zero-delay document timer (once per frame) while it runs: each line whose
//! spans landed has its element's text swapped for plain and `span.tk-*`
//! runs. [`settle`] lets offscreen captures wait for every fill to apply.

#[cfg(not(target_arch = "wasm32"))]
use std::{cell::Cell, sync::Arc};

#[cfg(not(target_arch = "wasm32"))]
use stencil_ui::Tag;
use stencil_ui::{HasUi, NodeId, Ui};

use super::Grammar;
#[cfg(not(target_arch = "wasm32"))]
use super::{Job, Spans, job};

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
	/// Live [`Fill`]s of this thread (dropped with their timer when done or
	/// when their document goes away).
	static UNAPPLIED: Cell<usize> = const { Cell::new(0) };
}

/// Highlights `lines` with `grammar` in the background.
///
/// Each `(element, text)` already shows `text` (plain, as the caller
/// mounted it; an empty line may show a placeholder); once the line's spans
/// land, the element's children become its plain and `span.tk-*` runs. The
/// lines parse as one text in order, so constructs spanning lines (block
/// comments, template strings) color correctly. Elements removed in the
/// meantime are skipped. On wasm32 (no highlighter) the lines stay plain.
///
/// # Example
/// ```ignore
/// let line = ui!(ui, pre => <code>{text.clone()}</code>).root;
/// highlight::fill(ui, Grammar::Path(path), vec![(line, text)]);
/// ```
#[cfg(not(target_arch = "wasm32"))]
pub fn fill<A: HasUi>(ui: &mut Ui<A>, grammar: Grammar, lines: Vec<(NodeId, String)>) {
	if lines.is_empty() {
		return;
	}
	let (targets, texts): (Vec<NodeId>, Vec<String>) = lines.into_iter().unzip();
	let lines: Arc<[String]> = Arc::from(texts);
	let job = Job::start(grammar, || {});
	job.push(0, Arc::clone(&lines));
	schedule(ui, Fill::new(job, targets, lines));
}

/// Leaves `lines` plain: wasm32 has no highlighter.
#[cfg(target_arch = "wasm32")]
pub fn fill<A: HasUi>(_ui: &mut Ui<A>, _grammar: Grammar, _lines: Vec<(NodeId, String)>) {}

/// Blocks until this thread's highlight jobs are done; returns whether
/// [`fill`]s still wait to apply their spans.
///
/// A fill applies everything at its first poll after its job is done, and
/// its poll is due at once: an offscreen capture calls this, then (when it
/// returns `true`) runs its document's due callbacks once, so highlighted
/// code is in the frame.
#[cfg(not(target_arch = "wasm32"))]
pub fn settle() -> bool {
	job::wait_all();
	UNAPPLIED.with(Cell::get) > 0
}

/// Nothing to wait for: wasm32 has no highlighter.
#[cfg(target_arch = "wasm32")]
pub const fn settle() -> bool {
	false
}

/// A running [`fill`], counted in [`UNAPPLIED`] while it lives.
#[cfg(not(target_arch = "wasm32"))]
struct Fill {
	/// The highlighting job (stream 0 holds [`Self::lines`]).
	job:     Job,
	/// Each line's element.
	targets: Vec<NodeId>,
	/// The lines' text.
	lines:   Arc<[String]>,
	/// The first line whose spans are not applied yet.
	next:    usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl Fill {
	/// A fill of `targets` with `lines`, highlighted by `job`.
	fn new(job: Job, targets: Vec<NodeId>, lines: Arc<[String]>) -> Self {
		UNAPPLIED.with(|n| n.set(n.get() + 1));
		Self { job, targets, lines, next: 0 }
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Fill {
	fn drop(&mut self) {
		UNAPPLIED.with(|n| n.set(n.get().saturating_sub(1)));
	}
}

/// Polls `fill` on the next callback run.
#[cfg(not(target_arch = "wasm32"))]
fn schedule<A: HasUi>(ui: &mut Ui<A>, fill: Fill) {
	ui.after(0.0, move |app: &mut A| step(app.ui(), fill));
}

/// Applies the lines that gained spans; polls again while the job runs and
/// some element is still in the document.
#[cfg(not(target_arch = "wasm32"))]
fn step<A: HasUi>(ui: &mut Ui<A>, mut fill: Fill) {
	// Read before syncing: batches published before a `false` are pulled.
	let pending = fill.job.pending();
	fill.job.sync();
	while let Some(spans) = fill.job.spans(0, fill.next) {
		apply(ui, fill.targets[fill.next], &fill.lines[fill.next], spans);
		fill.next += 1;
	}
	let rest = &fill.targets[fill.next..];
	if pending && rest.iter().any(|&node| ui.contains(node)) {
		schedule(ui, fill);
	}
}

/// Replaces `node`'s children with `line` split into plain and token runs
/// (nothing to do for a line without tokens or a removed element).
#[cfg(not(target_arch = "wasm32"))]
fn apply<A: HasUi>(ui: &mut Ui<A>, node: NodeId, line: &str, spans: &Spans) {
	if spans.is_empty() || !ui.contains(node) {
		return;
	}
	ui.clear_children(node);
	let mut at = 0;
	for (token, range) in spans {
		if range.start > at {
			ui.append_text(node, &line[at..range.start]);
		}
		let span = ui.create(Tag::Span);
		ui.add_class(span, token.class());
		ui.append_text(span, &line[range.clone()]);
		ui.append(node, span);
		at = range.end;
	}
	if at < line.len() {
		ui.append_text(node, &line[at..]);
	}
}
