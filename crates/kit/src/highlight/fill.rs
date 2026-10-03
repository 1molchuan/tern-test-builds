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
	state:  Rc<RefCell<State>>,
	#[cfg(not(target_arch = "wasm32"))]
	window: Rc<RefCell<WindowState>>,
}

impl Fill {
	/// Highlights `lines` as one text, restoring cached colors immediately.
	/// Each target already shows its plain text; removed targets are skipped.
	/// Changing the grammar discards the cache. On wasm32 lines stay plain.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn set<A: HasUi>(&mut self, ui: &mut Ui<A>, grammar: Grammar, lines: Vec<(NodeId, String)>) {
		{
			let mut window = self.window.borrow_mut();
			window.job = None;
			window.finished = false;
			window.next = 0;
			window.epoch = window.epoch.wrapping_add(1);
		}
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
			let job = Job::start(grammar, || {});
			job.push(0, Arc::clone(&s.lines));
			s.job = Some(job);
			s.next = 0;
			s.epoch = s.epoch.wrapping_add(1);
			schedule(ui, Rc::clone(&self.state), s.epoch);
		}
	}

	/// Highlights mounted rows of `source[range]`, while the bounded worker
	/// retains the full fence's multiline context. The source snapshot is
	/// shared with its view, without copying the source or unseen line strings.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn set_window<A: HasUi>(
		&mut self,
		ui: &mut Ui<A>,
		grammar: Grammar,
		source: std::sync::Arc<str>,
		range: std::ops::Range<usize>,
		targets: Vec<(usize, NodeId)>,
	) {
		{
			let mut full = self.state.borrow_mut();
			full.job = None;
			full.epoch = full.epoch.wrapping_add(1);
		}
		let mut s = self.window.borrow_mut();
		if s.grammar.as_ref() != Some(&grammar)
			|| !Arc::ptr_eq(&s.source, &source)
			|| s.range != range
		{
			let same_grammar = s.grammar.as_ref() == Some(&grammar);
			let old_source = Arc::clone(&s.source);
			let old_rows = Arc::clone(&s.rows);
			s.job = None;
			s.grammar = Some(grammar.clone());
			s.source = source;
			s.range = range.clone();
			let mut at = range.start;
			s.rows = s.source[range]
				.split('\n')
				.map(|line| {
					let row = at..at + line.len();
					at += line.len() + 1;
					row
				})
				.collect::<Vec<_>>()
				.into();
			let source = Arc::clone(&s.source);
			let rows = Arc::clone(&s.rows);
			s.spans.retain(|&row, spans| {
				if !same_grammar {
					return false;
				}
				let Some((old, new)) = old_rows.get(row).zip(rows.get(row)) else {
					return false;
				};
				let prefix: usize = old_source[old.clone()]
					.chars()
					.zip(source[new.clone()].chars())
					.take_while(|(a, b)| a == b)
					.map(|(ch, _)| ch.len_utf8())
					.sum();
				spans.retain(|(_, range)| range.end <= prefix);
				!spans.is_empty()
			});
			s.next = 0;
			s.finished = false;
			s.epoch = s.epoch.wrapping_add(1);
		}
		s.targets = targets;
		let visible: Vec<_> = s.targets.iter().map(|&(row, _)| row).collect();
		s.spans.retain(|row, _| visible.contains(row));
		for &(row, node) in &s.targets {
			if let Some(spans) = s.spans.get(&row) {
				apply(ui, node, &s.source[s.rows[row].clone()], spans);
			}
		}
		// A completed job still owns its source-context spans, so scrolling
		// backwards does not need a new lex or a wrong fresh parser state.
		if let Some(job) = &s.job {
			let fetched: Vec<_> = s
				.targets
				.iter()
				.filter(|&&(row, _)| !s.spans.contains_key(&row))
				.filter_map(|&(row, node)| job.spans(0, row).map(|spans| (row, node, spans.clone())))
				.collect();
			for (row, node, spans) in fetched {
				apply(ui, node, &s.source[s.rows[row].clone()], &spans);
				s.spans.insert(row, spans);
			}
		}
		if s.job.is_none() && !s.finished && !s.targets.is_empty() {
			s.next = 0;
			let job = Job::start(grammar, || {});
			job.push_source(0, Arc::clone(&s.source), Arc::clone(&s.rows));
			s.job = Some(job);
			schedule_window(ui, Rc::clone(&self.window), s.epoch);
		}
	}

	/// Leaves source-window lines plain on wasm32.
	#[cfg(target_arch = "wasm32")]
	pub fn set_window<A: HasUi>(
		&mut self,
		_ui: &mut Ui<A>,
		_grammar: Grammar,
		_source: std::sync::Arc<str>,
		_range: std::ops::Range<usize>,
		_targets: Vec<(usize, NodeId)>,
	) {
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

/// A source snapshot and the currently mounted subset of its lines.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct WindowState {
	grammar:  Option<Grammar>,
	source:   Arc<str>,
	range:    std::ops::Range<usize>,
	rows:     Arc<[std::ops::Range<usize>]>,
	targets:  Vec<(usize, NodeId)>,
	spans:    std::collections::BTreeMap<usize, Spans>,
	job:      Option<Job>,
	next:     usize,
	epoch:    u64,
	finished: bool,
}

/// Applies published batches on the UI thread; disappeared targets cancel.
#[cfg(not(target_arch = "wasm32"))]
fn schedule_window<A: HasUi>(ui: &mut Ui<A>, state: Rc<RefCell<WindowState>>, epoch: u64) {
	let state = Rc::downgrade(&state);
	ui.after(0.0, move |app: &mut A| {
		let Some(state) = state.upgrade() else {
			return;
		};
		let mut s = state.borrow_mut();
		if s.epoch != epoch {
			return;
		}
		let ui = app.ui();
		if !s.targets.iter().any(|&(_, node)| ui.contains(node)) {
			s.job = None;
			return;
		}
		let Some(job) = s.job.as_mut() else {
			return;
		};
		let pending = job.pending();
		job.sync();
		// One UI callback consumes at most one worker batch.
		for _ in 0..400 {
			let row = s.next;
			if s.job.as_ref().and_then(|j| j.spans(0, row)).is_none() {
				break;
			}
			if s.targets.iter().any(|&(i, _)| i == row) {
				let spans = s
					.job
					.as_ref()
					.and_then(|j| j.spans(0, row))
					.expect("published row")
					.clone();
				for &(i, node) in &s.targets {
					if i == row {
						apply(ui, node, &s.source[s.rows[row].clone()], &spans);
					}
				}
				s.spans.insert(row, spans);
			}
			s.next += 1;
		}
		// Rows requested after their batch passed can still read the job's cache.
		let fetched: Vec<_> = s
			.targets
			.iter()
			.filter(|&&(row, _)| row < s.next && !s.spans.contains_key(&row))
			.filter_map(|&(row, node)| {
				s.job
					.as_ref()
					.and_then(|j| j.spans(0, row))
					.map(|spans| (row, node, spans.clone()))
			})
			.collect();
		for (row, node, spans) in fetched {
			apply(ui, node, &s.source[s.rows[row].clone()], &spans);
			s.spans.insert(row, spans);
		}
		let stopped_plain = s
			.job
			.as_ref()
			.is_some_and(|job| job.spans(0, s.next).is_none());
		s.finished = !pending && (s.next >= s.rows.len() || stopped_plain);
		if !s.finished {
			drop(s);
			schedule_window(ui, state, epoch);
		}
	});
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
