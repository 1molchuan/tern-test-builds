//! Background highlighting for mounted code lines. [`Fill`] retains the
//! visible spans across edits and remounts; [`fill`] is the one-shot form.
//! [`settle`] lets offscreen captures wait for pending spans to land.

#[cfg(not(target_arch = "wasm32"))]
use std::{cell::RefCell, rc::Rc, sync::Arc};

#[cfg(not(target_arch = "wasm32"))]
use stencil_ui::Tag;
use stencil_ui::{HasUi, NodeId, Ui};

use super::Grammar;
#[cfg(not(target_arch = "wasm32"))]
use super::{Job, Spans, job};

/// Retained highlighting for a code block whose text or mounted rows change.
/// Unchanged text keeps its colors while new spans are computed off-thread.
#[derive(Default)]
pub struct Fill {
	#[cfg(not(target_arch = "wasm32"))]
	state: Rc<RefCell<State>>,
}

impl Fill {
	/// Highlights `lines` as one text, restoring cached colors immediately.
	/// Each target already shows its plain text; removed targets are skipped.
	/// Changing the grammar discards the cache. On wasm32 lines stay plain.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn set<A: HasUi>(&mut self, ui: &mut Ui<A>, grammar: Grammar, lines: Vec<(NodeId, String)>) {
		let mut s = self.state.borrow_mut();
		let same_grammar = s.grammar.as_ref() == Some(&grammar);
		let changed = !same_grammar
			|| s.lines.len() != lines.len()
			|| s
				.lines
				.iter()
				.zip(&lines)
				.any(|(old, (_, text))| old != text);
		if changed {
			s.job = None;
			s.finished = false;
			if !same_grammar {
				s.spans.clear();
			}
			s.spans.resize_with(lines.len(), Vec::new);
		}
		for (i, (target, text)) in lines.iter().enumerate() {
			let old = s.lines.get(i);
			let same_text = old == Some(text);
			if changed && same_grammar && !same_text {
				// Only the unchanged prefix has meaningful old byte ranges.
				let prefix = old.map_or(0, |old| {
					old.chars()
						.zip(text.chars())
						.take_while(|(a, b)| a == b)
						.map(|(ch, _)| ch.len_utf8())
						.sum()
				});
				s.spans[i].retain(|(_, range)| range.end <= prefix);
			}
			let same_target = s.targets.get(i) == Some(target);
			if !same_target || !same_text || !same_grammar {
				if !s.spans[i].is_empty() {
					apply(ui, *target, text, &s.spans[i]);
				} else if same_target && ui.contains(*target) {
					ui.set_text(*target, text);
				}
			}
		}
		s.targets.clear();
		s.targets.extend(lines.iter().map(|(target, _)| *target));
		if changed {
			s.lines = lines.into_iter().map(|(_, text)| text).collect();
			s.grammar = Some(grammar.clone());
		}
		if s.job.is_none() && !s.finished && !s.lines.is_empty() {
			let job = Job::start(grammar, stencil_thread::Wake::Noop);
			job.push(0, Arc::clone(&s.lines));
			s.job = Some(job);
			s.next = 0;
			s.epoch = s.epoch.wrapping_add(1);
			schedule(ui, Rc::clone(&self.state), s.epoch);
		}
	}

	/// Leaves mounted lines plain on wasm32, which has no highlighter.
	#[cfg(target_arch = "wasm32")]
	pub fn set<A: HasUi>(
		&mut self,
		_ui: &mut Ui<A>,
		_grammar: Grammar,
		_lines: Vec<(NodeId, String)>,
	) {
	}
}

/// Highlights mounted plain `lines` in the background (one-shot [`Fill`]).
/// Lines share parser state, so multiline constructs color correctly.
/// Removed elements are skipped; on wasm32 the lines stay plain.
///
/// # Example
/// ```ignore
/// let line = ui!(ui, pre => <code>{text.clone()}</code>).root;
/// highlight::fill(ui, Grammar::Path(path), vec![(line, text)]);
/// ```
pub fn fill<A: HasUi>(ui: &mut Ui<A>, grammar: Grammar, lines: Vec<(NodeId, String)>) {
	Fill::default().set(ui, grammar, lines);
}

/// Waits for this thread's highlight jobs; whether owners still need to
/// apply spans. Run the document's due callbacks once when this is `true`.
#[cfg(not(target_arch = "wasm32"))]
pub fn settle() -> bool {
	job::wait_all()
}

/// Nothing to wait for: wasm32 has no highlighter.
#[cfg(target_arch = "wasm32")]
pub const fn settle() -> bool {
	false
}

/// Waits until this thread's trackers have their viewport's lines exact.
///
/// Whether a view still has to pull them ([`Tracker`](super::Tracker)s). The
/// views sync in their frame: tick and update the document, then call again
/// until this is `false` (a sync can ask for lines the worker passed
/// unpublished).
#[cfg(not(target_arch = "wasm32"))]
pub fn settle_trackers() -> bool {
	super::tracker::settle()
}

/// Nothing to wait for: wasm32 has no highlighter.
#[cfg(target_arch = "wasm32")]
pub const fn settle_trackers() -> bool {
	false
}

/// Current source, its cached colors and the job replacing them.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct State {
	grammar:  Option<Grammar>,
	targets:  Vec<NodeId>,
	lines:    Arc<[String]>,
	spans:    Vec<Spans>,
	job:      Option<Job>,
	next:     usize,
	epoch:    u64,
	finished: bool,
}

/// Polls only the generation this callback was scheduled for.
#[cfg(not(target_arch = "wasm32"))]
fn schedule<A: HasUi>(ui: &mut Ui<A>, state: Rc<RefCell<State>>, epoch: u64) {
	ui.after(0.0, move |app: &mut A| {
		if step(app.ui(), &mut state.borrow_mut(), epoch) {
			schedule(app.ui(), state, epoch);
		}
	});
}

/// Applies new colors without repainting unchanged spans; drops finished
/// jobs and jobs whose targets disappeared.
#[cfg(not(target_arch = "wasm32"))]
fn step<A: HasUi>(ui: &mut Ui<A>, s: &mut State, epoch: u64) -> bool {
	if s.epoch != epoch {
		return false;
	}
	let Some(job) = s.job.as_mut() else {
		return false;
	};
	let _span = tracing::trace_span!("fill_step", lines = s.lines.len()).entered();
	// Read before syncing: batches published before a `false` are pulled.
	let pending = job.pending();
	job.sync();
	while let Some(spans) = job.spans(0, s.next) {
		if s.spans[s.next] != *spans {
			apply(ui, s.targets[s.next], &s.lines[s.next], spans);
			s.spans[s.next].clone_from(spans);
		}
		s.next += 1;
	}
	s.finished = !pending || s.next == s.lines.len();
	if s.finished || !s.targets[s.next..].iter().any(|&node| ui.contains(node)) {
		s.job = None;
		return false;
	}
	true
}

/// Replaces a line with plain and token runs, including a return to plain
/// text when a grammar or an earlier line changed its syntax context.
#[cfg(not(target_arch = "wasm32"))]
fn apply<A: HasUi>(ui: &mut Ui<A>, node: NodeId, line: &str, spans: &Spans) {
	if !ui.contains(node) {
		return;
	}
	if spans.is_empty() {
		ui.set_text(node, line);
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
