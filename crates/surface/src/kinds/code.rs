//! `code` (`docs/src/elements/text.md`): a code block with Tern's
//! highlighter, line numbers and gutter marks.
//!
//! Props: `text`, `lang` (a language name) or `path` (its grammar by file
//! name), `numbers` (a gutter counting from `start`, default 1), `marks`
//! (`[{line, tone, ranges}]`: `line` in the gutter's numbering; the row gets
//! a tone bar and its number in the tone, any tone but `accent` a row tint,
//! and the optional byte `ranges` (`[[start, end]…]`, e.g. search matches) a
//! stronger tint; `accent` marks, search matches, make the block `.matches`,
//! which dims its unmarked lines), `wrap` (soft-wrap instead of scrolling
//! sideways), `preview` (`{lines:N}`: clamp to the first N drawn lines).
//!
//! DOM: `div.sf-code[.numbers][.wrap][.clamped][.matches] > div.sf-code-head (file
//! icon + dim directory + file name; hidden without `path`) +
//! div.sf-code-body (scrolls sideways unless wrapping) > div.sf-code-lines >
//! div.sf-ln[.mk][data-tone] > (span.sf-gut + span.sf-lt[> span.sf-elided])…,
//! then button.sf-code-more[.open][.sf-hidden]`.
//!
//! A preview clamps the body to N drawn lines (a wrapped line counts as
//! many) under a bottom fade when the code is taller, decided in [`clamp`]
//! from the engine's line extents: the clamped body is the line container's
//! clip, so the engine mounts only the rows it reaches, and mounts the rest
//! once the clamp lifts. "N more lines" expands the block locally ("Show
//! less" folds it again); inside a folded disclosure (card, section or tool)
//! it opens that instead, and inside an open one the preview gives way
//! ([`Cx::opened`]).
//!
//! Highlighting runs on kit's background [`Job`] over the whole text (so
//! multi-line constructs color right) and lands per line: every line keeps
//! its highlighted spans, so rows mounted later, rows re-shown after
//! scrolling, and unchanged lines of a streaming text paint at once without
//! waiting for the next job.
//!
//! A row draws at most [`LINE_BYTES`] of its line ([`drawn`]); a longer
//! line ends in `span.sf-elided` counting the characters left out, and is
//! highlighted only as far as it is drawn.
//!
//! Every code block is virtual: `div.sf-code-lines` is an engine virtual
//! container keyed by line index and stamped with the line's drawn text,
//! what its height depends on. A remounted block resumes its retained line
//! measurements ([`stencil_ui::Extents::resume`]). The engine picks the
//! lines its clip viewport wants and places them at their canonical offsets;
//! [`fit`] mounts exactly those rows. Unwrapped rows are
//! one line tall (`var(--sf-lh)`); wrapped lines are estimated from their
//! characters until the engine measures them.
//!
//! The line painter and the highlight poller ([`paint_line`], [`Hl`],
//! [`Lit`], [`poll`]) are shared with the `diff` kind; the highlight poller
//! also colors `editor` code. A block that unmounts (virtualized away, or
//! its view gone) leaves its finished spans in the app-wide [`Memo`] (as a
//! `diff` does), and any view mounting the same text paints them at once
//! instead of highlighting anew.

use std::{
	cell::RefCell,
	collections::VecDeque,
	hash::{DefaultHasher, Hash, Hasher},
	ops::Range,
	rc::{Rc, Weak},
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use rustc_hash::FxHashMap;
use stencil_highlight::{Grammar, Job, Spans};
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_thread::Wake;
use stencil_ui::{EventKind, HasUi, NodeId, Tag, Ui, css::Length};

use crate::{
	kinds::{chips, layout},
	props::Props,
	tokens::TONES,
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// Most bytes of a line a row draws.
///
/// Past it the line is cut at a character boundary. A row is a DOM run per
/// token and match, so a megabyte on one line (minified JSON in search
/// results) would otherwise stall the UI thread styling and laying it out.
pub const LINE_BYTES: usize = 4_096;

/// The part of `line` a row draws (see [`LINE_BYTES`]).
pub fn drawn(line: &str) -> &str {
	&line[..line.floor_char_boundary(LINE_BYTES)]
}

/// Lines of spans the [`Memo`] keeps.
const MEMO_LINES: usize = 128 * 1024;

/// Finished highlights by [`memo_key`], shared by every view on the UI
/// thread.
///
/// A `code` or `diff` block leaves its spans here as it unmounts
/// (virtualized away, or its view gone) and any block mounting the same
/// text with the same grammar paints a copy at once. Past [`MEMO_LINES`]
/// lines the least recently used go.
#[derive(Default)]
pub struct Memo {
	/// The use stamp and one spans per line, by key.
	kept:  FxHashMap<u64, (u64, Vec<Spans>)>,
	/// Uses as `(stamp, key)`, oldest first. A use is stale once its key's
	/// stamp moved on; stale uses are skipped and, past twice the kept keys,
	/// swept, so a use costs O(1) amortized.
	order: VecDeque<(u64, u64)>,
	/// The next use stamp.
	stamp: u64,
	/// Lines kept.
	lines: usize,
}

thread_local! {
	/// The UI thread's [`Memo`], outliving the views.
	static MEMO: RefCell<Memo> = RefCell::default();
}

impl Memo {
	/// Keeps `spans` (one per line) under `key`, replacing what it held.
	fn put(&mut self, key: u64, spans: Vec<Spans>) {
		if spans.is_empty() || spans.len() > MEMO_LINES {
			return;
		}
		let stamp = self.stamp;
		self.stamp += 1;
		self.order.push_back((stamp, key));
		self.lines += spans.len();
		if let Some((_, old)) = self.kept.insert(key, (stamp, spans)) {
			self.lines -= old.len();
		}
		while self.lines > MEMO_LINES {
			let Some((stamp, old)) = self.order.pop_front() else {
				break;
			};
			if self.kept.get(&old).is_some_and(|&(s, _)| s == stamp)
				&& let Some((_, gone)) = self.kept.remove(&old)
			{
				self.lines -= gone.len();
			}
		}
		self.sweep();
	}

	/// A copy of the spans kept under `key`, now the most recently used.
	fn get(&mut self, key: u64) -> Option<Vec<Spans>> {
		let (stamp, spans) = self.kept.get_mut(&key)?;
		*stamp = self.stamp;
		let spans = spans.clone();
		self.order.push_back((self.stamp, key));
		self.stamp += 1;
		self.sweep();
		Some(spans)
	}

	/// Drops the stale uses once they outnumber the kept keys.
	fn sweep(&mut self) {
		if self.order.len() > 2 * self.kept.len() + 64 {
			let kept = &self.kept;
			self
				.order
				.retain(|(stamp, key)| kept.get(key).is_some_and(|(s, _)| s == stamp));
		}
	}
}

/// Leaves `spans` (one per line) under `key` in the app-wide [`Memo`];
/// nothing while the thread exits.
pub fn remember(key: u64, spans: Vec<Spans>) {
	let _ = MEMO.try_with(|m| m.borrow_mut().put(key, spans));
}

/// A copy of the spans the app-wide [`Memo`] keeps under `key`.
pub fn recall(key: u64) -> Option<Vec<Spans>> {
	MEMO.try_with(|m| m.borrow_mut().get(key)).ok().flatten()
}

/// The key a [`Memo`] keeps a highlight of `content` with `grammar` under.
pub fn memo_key(grammar: &Grammar, content: impl Hash) -> u64 {
	let mut h = DefaultHasher::new();
	grammar.hash(&mut h);
	content.hash(&mut h);
	h.finish()
}

/// Job generations: a poll only drives the job it was started for.
static GENERATION: AtomicU64 = AtomicU64::new(1);

/// A background highlight of up to two streams of lines (a file uses
/// stream 0; a diff its old and new side), pulled by [`poll`].
pub struct Hl {
	/// The job.
	job:   Job,
	/// Its generation.
	epoch: u64,
	/// Per stream, the next line whose spans have not landed.
	next:  [usize; 2],
	/// Per stream, the lines pushed.
	total: [usize; 2],
}

impl Hl {
	/// Starts highlighting `streams` with `grammar`: each stream is a list
	/// of runs, parsed from scratch at every run boundary (diff hunks).
	pub fn start(grammar: Grammar, streams: [Vec<Vec<String>>; 2]) -> Self {
		let job = Job::start(grammar, Wake::Noop);
		let mut total = [0; 2];
		for (stream, runs) in streams.into_iter().enumerate() {
			for (k, run) in runs.into_iter().enumerate() {
				if k > 0 {
					job.reset(stream);
				}
				total[stream] += run.len();
				job.push(stream, Arc::from(run));
			}
		}
		Self { job, epoch: GENERATION.fetch_add(1, Ordering::Relaxed), next: [0; 2], total }
	}

	/// Highlights shared source ranges without per-line UI-thread source copies.
	pub fn source(grammar: Grammar, source: Arc<str>, rows: Arc<[Range<usize>]>) -> Self {
		let total = [rows.len(), 0];
		let job = Job::start(grammar, Wake::Noop);
		job.push_source(0, source, rows);
		Self { job, epoch: GENERATION.fetch_add(1, Ordering::Relaxed), next: [0; 2], total }
	}

	/// The generation [`poll`] is started with.
	pub const fn generation(&self) -> u64 {
		self.epoch
	}
}

/// Kind state that receives highlighted lines from its [`Hl`].
pub trait Lit: 'static {
	/// The running highlight, if any.
	fn hl(&mut self) -> &mut Option<Hl>;
	/// The spans of line `line` of `stream` landed.
	fn land<A: 'static>(&mut self, ui: &mut Ui<A>, stream: usize, line: usize, spans: Spans);
	/// One poll's lines all landed: for kinds that repaint the whole text
	/// once per batch rather than a row per line.
	fn settle<A: 'static>(&mut self, _ui: &mut Ui<A>) {}
}

/// Pulls the landed spans of node `id`'s highlight (generation `epoch`) into
/// its state `S` once per frame until the job is done, the node is gone or
/// a newer job replaced it.
pub fn poll<A: HasUi, S: Lit>(ui: &mut Ui<A>, rc: Weak<RefCell<State>>, id: String, epoch: u64) {
	ui.after(0.0, move |app: &mut A| {
		let Some(strong) = rc.upgrade() else { return };
		let ui = app.ui();
		let again = match strong.try_borrow_mut() {
			// A sync holds the state: try again next frame.
			Err(_) => true,
			Ok(mut st) => st
				.nodes
				.get_mut(&id)
				.and_then(|m| m.state.as_mut())
				.and_then(|s| s.downcast_mut::<S>())
				.is_some_and(|s| step(ui, s, epoch)),
		};
		if again {
			poll::<A, S>(ui, rc, id, epoch);
		}
	});
}

/// Applies what landed; whether to poll again.
fn step<A: 'static, S: Lit>(ui: &mut Ui<A>, s: &mut S, epoch: u64) -> bool {
	let Some(hl) = s.hl().as_mut().filter(|h| h.epoch == epoch) else {
		return false;
	};
	// Read before syncing: batches published before a `false` are pulled.
	let pending = hl.job.pending();
	hl.job.sync();
	let mut landed = Vec::new();
	for stream in 0..2 {
		while hl.next[stream] < hl.total[stream] {
			let Some(spans) = hl.job.spans(stream, hl.next[stream]) else {
				break;
			};
			landed.push((stream, hl.next[stream], spans.clone()));
			hl.next[stream] += 1;
		}
	}
	let done = hl.next == hl.total;
	let any = !landed.is_empty();
	for (stream, line, spans) in landed {
		s.land(ui, stream, line, spans);
	}
	if any {
		s.settle(ui);
	}
	if done || !pending {
		// Finished (or no grammar): release the thread.
		*s.hl() = None;
		return false;
	}
	true
}

/// Replaces `el`'s children with the [`drawn`] part of `line`.
///
/// Highlighted runs (`span.tk-*`) from `spans`, the byte ranges `emph`
/// (sorted) wrapped in `span.sf-em` (word-level diff emphasis, search
/// matches), then for a cut line a `span.sf-elided` counting the characters
/// left out. Ranges off char boundaries are skipped.
pub fn paint_line<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	line: &str,
	spans: Option<&Spans>,
	emph: &[Range<usize>],
) {
	ui.clear_children(el);
	let shown = drawn(line);
	let mut at = 0;
	for r in emph {
		let r = r.start..r.end.min(shown.len());
		if r.start < at || shown.get(r.clone()).is_none_or(str::is_empty) {
			continue;
		}
		runs(ui, el, shown, at..r.start, spans);
		let em = ui.create(Tag::Span);
		ui.add_class(em, "sf-em");
		ui.append(el, em);
		runs(ui, em, shown, r.clone(), spans);
		at = r.end;
	}
	runs(ui, el, shown, at..shown.len(), spans);
	if shown.len() < line.len() {
		let left = line[shown.len()..].chars().count();
		let cut = ui.create(Tag::Span);
		ui.add_class(cut, "sf-elided");
		let s = if left == 1 { "" } else { "s" };
		ui.append_text(cut, &format!("… {left} more character{s}"));
		ui.append(el, cut);
	}
}

/// Appends `line[range]` to `parent`, split into plain text and token runs.
fn runs<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	line: &str,
	range: Range<usize>,
	spans: Option<&Spans>,
) {
	if range.is_empty() {
		return;
	}
	let spans = spans.map_or_default(Vec::as_slice);
	// Spans are sorted and disjoint: start at the first one reaching into
	// `range`, so painting a line's many `emph` ranges stays linear.
	let first = spans.partition_point(|(_, r)| r.end <= range.start);
	let mut at = range.start;
	for (token, r) in &spans[first..] {
		if r.start >= range.end {
			break;
		}
		let (start, end) = (r.start.max(at), r.end.min(range.end));
		if start >= end {
			continue;
		}
		let (Some(before), Some(text)) = (line.get(at..start), line.get(start..end)) else {
			continue;
		};
		if !before.is_empty() {
			ui.append_text(parent, before);
		}
		let span = ui.create(Tag::Span);
		ui.add_class(span, token.class());
		ui.append_text(span, text);
		ui.append(parent, span);
		at = end;
	}
	if let Some(rest) = line.get(at..range.end)
		&& !rest.is_empty()
	{
		ui.append_text(parent, rest);
	}
}

/// Shows `path` in `el` as a dim directory and a strong file name.
pub fn path_label<A: 'static>(ui: &mut Ui<A>, el: NodeId, path: &str) {
	ui.clear_children(el);
	let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
	if !dir.is_empty() {
		let d = ui.create(Tag::Span);
		ui.add_class(d, "dir");
		ui.append_text(d, &format!("{dir}/"));
		ui.append(el, d);
	}
	let n = ui.create(Tag::Span);
	ui.add_class(n, "name");
	ui.append_text(n, name);
	ui.append(el, n);
	ui.set_attr(el, "title", path.to_owned());
}

/// Puts `els` under `parent` in order, moving only what is out of place;
/// anything after them is detached.
pub fn place<A: 'static>(ui: &mut Ui<A>, parent: NodeId, els: &[NodeId]) {
	for (i, &el) in els.iter().enumerate() {
		let at = ui.children(parent).get(i).copied();
		if at != Some(el) {
			ui.insert_before(parent, el, at);
		}
	}
	while let Some(&extra) = ui.children(parent).get(els.len()) {
		ui.detach(extra);
	}
}

/// Decimal digits of `n` (at least 1).
pub const fn digits(mut n: usize) -> usize {
	let mut d = 1;
	while n >= 10 {
		n /= 10;
		d += 1;
	}
	d
}

/// The block's fixed elements.
#[derive(Clone, Copy)]
struct Dom {
	/// The path header.
	head:  NodeId,
	/// The path label in it.
	path:  NodeId,
	/// The body: the rows' clip, clamped by a preview.
	body:  NodeId,
	/// The row container (the engine virtual container).
	lines: NodeId,
	/// The preview's "N more lines" button.
	more:  NodeId,
}

/// One source line.
struct Line {
	/// Its highlighted spans, once landed.
	spans: Option<Spans>,
	/// Bumped when text or spans change (rows compare it).
	rev:   u64,
}

/// What a row's gutter shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Gutter {
	/// The line number (`numbers`).
	num:  Option<usize>,
	/// The mark's tone.
	tone: Option<String>,
	/// The mark's emphasized byte ranges.
	emph: Vec<Range<usize>>,
}

/// A mounted row.
struct Row {
	/// Its line.
	index:  usize,
	/// `div.sf-ln`.
	el:     NodeId,
	/// `span.sf-gut`.
	gut:    NodeId,
	/// `span.sf-lt`.
	txt:    NodeId,
	/// The line revision painted.
	rev:    u64,
	/// The gutter drawn.
	gutter: Gutter,
}

/// A drawn code block.
#[derive(Default)]
struct CodeState {
	/// Fixed elements (after the first render).
	dom:      Option<Dom>,
	/// The complete source, shared with the highlight workers.
	text:     Arc<str>,
	/// Byte ranges of its lines, without newline terminators.
	ranges:   Arc<[Range<usize>]>,
	/// Its lines.
	lines:    Vec<Line>,
	/// Revision counter.
	rev:      u64,
	/// The grammar of the running or last highlight.
	grammar:  Option<Grammar>,
	/// The running highlight.
	hl:       Option<Hl>,
	/// The path shown in the header.
	path:     Option<String>,
	/// Numbered gutter.
	numbers:  bool,
	/// The first line's number.
	start:    usize,
	/// Marked lines (by index): tone and emphasized byte ranges.
	marks:    FxHashMap<usize, (String, Vec<Range<usize>>)>,
	/// The mounted lines.
	window:   Range<usize>,
	/// Mounted rows, in line order (`window`).
	rows:     Vec<Row>,
	/// An explicit find target kept materialized until the match is cleared.
	hit_line: Option<usize>,
	/// Wrapping and geometry (wrap width or 0, cell, line) used by the
	/// estimates.
	wrap:     bool,
	geometry: (f32, f32, f32),
	/// Drawn lines a clamped preview shows; `None`: every line.
	preview:  Option<usize>,
	/// The user expanded a clamped preview.
	expanded: bool,
	/// The folded disclosure the preview's button opens (last fit).
	fold:     Option<String>,
	/// The button drawn: hidden lines, 0 for "Show less", `None` hidden.
	note:     Option<usize>,
	/// The clamp height (CSS px) last written on the body.
	clamp_px: Option<f32>,
}

impl Lit for CodeState {
	fn hl(&mut self) -> &mut Option<Hl> {
		&mut self.hl
	}

	fn land<A: 'static>(&mut self, ui: &mut Ui<A>, stream: usize, line: usize, spans: Spans) {
		if stream != 0 {
			return;
		}
		let Some(l) = self.lines.get_mut(line) else {
			return;
		};
		if l.spans.as_ref() == Some(&spans) {
			return;
		}
		self.rev += 1;
		l.spans = Some(spans);
		l.rev = self.rev;
		let at = line.wrapping_sub(self.window.start);
		if let Some(row) = self.rows.get_mut(at).filter(|r| r.index == line) {
			paint_line(
				ui,
				row.txt,
				&self.text[self.ranges[line].clone()],
				l.spans.as_ref(),
				&row.gutter.emph,
			);
			row.rev = l.rev;
		}
	}
}

impl CodeState {
	/// The gutter of line `i`.
	fn gutter(&self, i: usize) -> Gutter {
		let (tone, emph) = self.marks.get(&i).cloned().unzip();
		Gutter { num: self.numbers.then(|| self.start + i), tone, emph: emph.unwrap_or_default() }
	}

	/// Takes `text`: changed lines lose their spans; whether it changed.
	fn set_text(&mut self, text: &str) -> bool {
		if &*self.text == text {
			return false;
		}
		let n = text.split('\n').count();
		let mut ranges = Arc::<[Range<usize>]>::new_uninit_slice(n);
		let slots = Arc::get_mut(&mut ranges).expect("fresh source ranges are unique");
		let mut start = 0;
		for (slot, line) in slots.iter_mut().zip(text.split('\n')) {
			let end = start + line.len();
			slot.write(start..end);
			start = end + 1;
		}
		// SAFETY: both identical split iterators have n items, initializing every
		// range.
		let ranges = unsafe { ranges.assume_init() };
		for (i, range) in ranges.iter().enumerate() {
			let unchanged = self
				.ranges
				.get(i)
				.is_some_and(|old| self.text[old.clone()] == text[range.clone()]);
			match self.lines.get_mut(i) {
				Some(_) if unchanged => {},
				Some(line) => {
					self.rev += 1;
					line.spans = None;
					line.rev = self.rev;
				},
				None => {
					self.rev += 1;
					self.lines.push(Line { spans: None, rev: self.rev });
				},
			}
		}
		self.lines.truncate(n);
		self.text = Arc::from(text);
		self.ranges = ranges;
		true
	}

	/// Brings the engine's line items in `lines` up to the text and the
	/// geometry: a line keeps its laid-out extent until its revision moves
	/// or the wrap width changes; one never laid out is estimated from its
	/// characters at the wrap `width` (one `line` when not wrapping).
	fn reflow<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		lines: NodeId,
		width: f32,
		cell: f32,
		line: f32,
		changed: bool,
	) {
		let geometry = (if self.wrap { width } else { 0.0 }, cell, line);
		let rewrapped = self.geometry != geometry;
		if !changed && !rewrapped {
			return;
		}
		self.geometry = geometry;
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "columns")]
		let cols = (width / cell.max(1.0)).floor().max(1.0) as usize;
		let (text, ranges, wrap) = (&self.text, &self.ranges, self.wrap);
		let stamp = |index: usize| {
			let mut h = rustc_hash::FxHasher::default();
			drawn(&text[ranges[index].clone()]).hash(&mut h);
			h.finish()
		};
		let estimate = |index: usize| {
			if !wrap {
				return line;
			}
			let rows = drawn(&text[ranges[index].clone()])
				.chars()
				.count()
				.div_ceil(cols)
				.max(1);
			#[expect(clippy::cast_precision_loss, reason = "wrapped row counts")]
			let px = rows as f32 * line;
			px
		};
		ui.sync_items(
			lines,
			(0..self.lines.len()).map(|index| (index as u64, stamp(index))),
			|index, _| estimate(index),
		);
		if rewrapped {
			ui.constrain_items(lines, geometry.0, line);
			for index in 0..self.lines.len() {
				ui.set_item_estimate(lines, index as u64, estimate(index));
			}
		}
	}

	/// The line ranges cut to what rows draw ([`drawn`]), all the highlighter
	/// needs; shared as they are when no line is cut.
	fn drawn_ranges(&self) -> Arc<[Range<usize>]> {
		if self.ranges.iter().all(|r| r.len() <= LINE_BYTES) {
			return Arc::clone(&self.ranges);
		}
		self
			.ranges
			.iter()
			.map(|r| r.start..r.start + drawn(&self.text[r.clone()]).len())
			.collect()
	}

	/// The lines to mount: a held find target's, else the engine's wanted
	/// ones for `lines`.
	fn window_wanted<A: 'static>(&self, ui: &Ui<A>, lines: NodeId) -> Range<usize> {
		let n = self.lines.len();
		self.hit_line.map_or_else(
			|| {
				let wanted = ui.wanted_items(lines);
				wanted.start.min(n)..wanted.end.min(n)
			},
			|line| line.saturating_sub(3)..(line + 48).min(n),
		)
	}

	/// Mounts exactly the rows of `window` (reusing mounted ones) and
	/// refreshes the stale ones.
	fn sync_rows<A: 'static>(&mut self, ui: &mut Ui<A>, dom: Dom, window: Range<usize>) {
		let mut kept = Vec::with_capacity(self.rows.len());
		for row in std::mem::take(&mut self.rows) {
			if window.contains(&row.index) {
				kept.push(row);
			} else {
				ui.remove(row.el);
			}
		}
		let mut old = kept.into_iter();
		let mut next = old.next();
		let mut rows = Vec::with_capacity(window.len());
		for i in window.clone() {
			let mut row = match next.take() {
				Some(row) if row.index == i => {
					next = old.next();
					row
				},
				other => {
					next = other;
					new_row(ui, i)
				},
			};
			let line = &self.lines[i];
			let gutter = self.gutter(i);
			if row.rev != line.rev || row.gutter.emph != gutter.emph {
				paint_line(
					ui,
					row.txt,
					&self.text[self.ranges[i].clone()],
					line.spans.as_ref(),
					&gutter.emph,
				);
				row.rev = line.rev;
			}
			if row.gutter != gutter {
				let num = gutter.num.map_or_default(|n| n.to_string());
				ui.set_text(row.gut, &num);
				match &gutter.tone {
					Some(tone) => ui.set_attr(row.el, "data-tone", tone.clone()),
					None => ui.remove_attr(row.el, "data-tone"),
				}
				ui.toggle_class(row.el, "mk", gutter.tone.is_some());
				row.gutter = gutter;
			}
			rows.push(row);
		}
		let order: Vec<NodeId> = rows.iter().map(|r| r.el).collect();
		place(ui, dom.lines, &order);
		ui.set_mounted_items(dom.lines, window.start, &order);
		self.rows = rows;
		self.window = window;
	}
}

/// A fresh, unpainted row for line `index`.
fn new_row<A: 'static>(ui: &mut Ui<A>, index: usize) -> Row {
	let el = ui.create(Tag::Div);
	ui.add_class(el, "sf-ln");
	let gut = ui.create(Tag::Span);
	ui.add_class(gut, "sf-gut");
	ui.set_attr(gut, "aria-hidden", "true");
	let txt = ui.create(Tag::Span);
	ui.add_class(txt, "sf-lt");
	ui.append(el, gut);
	ui.append(el, txt);
	Row { index, el, gut, txt, rev: 0, gutter: Gutter::default() }
}

/// Mounts the fixed elements into `el`.
fn build<A: 'static>(ui: &mut Ui<A>, el: NodeId) -> Dom {
	let head = ui.create(Tag::Div);
	ui.add_class(head, "sf-code-head");
	ui.add_class(head, "sf-hidden");
	chips::append_icon(ui, head, Icon::File);
	let path = ui.create(Tag::Span);
	ui.add_class(path, "sf-code-path");
	ui.append(head, path);
	let body = ui.create(Tag::Div);
	ui.add_class(body, "sf-code-body");
	let lines = ui.create(Tag::Div);
	ui.add_class(lines, "sf-code-lines");
	ui.append(body, lines);
	let more = ui.create(Tag::Button);
	ui.add_class(more, "sf-code-more");
	ui.add_class(more, "sf-hidden");
	ui.append(el, head);
	ui.append(el, body);
	ui.append(el, more);
	Dom { head, path, body, lines, more }
}

/// Hooks the preview button of code node `id`: it opens the folded
/// disclosure around the block, else expands or folds the block.
fn hook_more<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, more: NodeId) {
	let key = id.to_owned();
	cx.on(more, EventKind::Click, move |st: &mut State, ui, ev| {
		ev.stop();
		let Some(m) = st.nodes.get_mut(&key) else {
			return;
		};
		let s = m.state::<CodeState>();
		if let Some(fold) = s.fold.clone() {
			st.toggle(ui, &fold);
			return;
		}
		s.expanded = !s.expanded;
		st.refit.push(key.clone());
		st.dirty = true;
	});
}

/// Marks by line index: `[{line, tone, ranges}]` with `line` counted from
/// `start`; ranges sorted.
fn marks(p: Props<'_>, start: usize) -> FxHashMap<usize, (String, Vec<Range<usize>>)> {
	p.arr("marks")
		.iter()
		.filter_map(|v| {
			let m = Props(v.as_object()?);
			let index = m.count("line")?.checked_sub(start)?;
			let tone = m
				.str("tone")
				.filter(|t| TONES.contains(t))
				.unwrap_or("accent");
			let mut ranges: Vec<Range<usize>> = m
				.arr("ranges")
				.iter()
				.filter_map(|r| {
					let r = r.as_array()?;
					let (s, e) = (r.first()?.as_u64()? as usize, r.get(1)?.as_u64()? as usize);
					(s < e).then_some(s..e)
				})
				.collect();
			ranges.sort_by_key(|r| r.start);
			Some((index, (tone.to_owned(), ranges)))
		})
		.collect()
}

/// Builds or patches a `code` node (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let el = m.el;
	let ui = &mut *cx.ui;
	let s = m.state::<CodeState>();
	let fresh = s.dom.is_none();
	let dom = *s.dom.get_or_insert_with(|| build(ui, el));
	cx.st.track_items(dom.lines);
	let preview = p
		.obj("preview")
		.and_then(|v| v.count("lines"))
		.filter(|&n| n > 0);
	if preview != s.preview {
		s.preview = preview;
		s.expanded = false;
	}
	let path = p.str("path").filter(|x| !x.is_empty());
	if s.path.as_deref() != path {
		if let Some(path) = path {
			path_label(ui, dom.path, path);
		}
		ui.toggle_class(dom.head, "sf-hidden", path.is_none());
		s.path = path.map(str::to_owned);
	}
	s.numbers = p.flag("numbers");
	s.start = p.count("start").unwrap_or(1);
	s.marks = marks(p, s.start);
	ui.toggle_class(el, "matches", s.marks.values().any(|(tone, _)| tone == "accent"));
	let changed = s.set_text(p.str("text").unwrap_or_default());
	let grammar = p
		.str("lang")
		.filter(|l| !l.is_empty())
		.map(|l| Grammar::Name(l.to_owned()))
		.or_else(|| path.map(|p| Grammar::Path(p.to_owned())));
	let mut started = None;
	if changed || grammar != s.grammar {
		s.hl = None;
		if let Some(g) = &grammar {
			// Scrolled back in, or shown again: the spans a block of this
			// text left as it unmounted.
			let kept = fresh
				.then(|| recall(memo_key(g, &*s.text)))
				.flatten()
				.filter(|kept| kept.len() == s.lines.len());
			if let Some(kept) = kept {
				for (l, spans) in s.lines.iter_mut().zip(kept) {
					l.spans = Some(spans);
				}
			} else {
				let hl = Hl::source(g.clone(), Arc::clone(&s.text), s.drawn_ranges());
				started = Some(hl.generation());
				s.hl = Some(hl);
			}
		} else if grammar != s.grammar {
			// The grammar went away: back to plain lines.
			for l in &mut s.lines {
				if l.spans.take().is_some() {
					s.rev += 1;
					l.rev = s.rev;
				}
			}
		}
		s.grammar = grammar;
	}
	let n = s.lines.len();
	let wrap = p.flag("wrap");
	let rewrapped = s.wrap != wrap;
	s.wrap = wrap;
	ui.toggle_class(el, "numbers", s.numbers);
	ui.toggle_class(el, "wrap", wrap);
	#[expect(clippy::cast_precision_loss, reason = "a digit count")]
	let gutter = digits(s.start + n.saturating_sub(1)) as f32 * cx.env.cell.0;
	ui.style(dom.body)
		.var("--sf-gw", Length::Px(cx.st.css(gutter)));
	let width = ui.client_size(dom.lines)[0];
	let width = if width > 0.0 { width } else { ui.viewport[0] };
	s.reflow(ui, dom.lines, width - gutter, cx.env.cell.0, cx.st.line, changed || rewrapped);
	let window = s.window_wanted(ui, dom.lines);
	s.sync_rows(ui, dom, window);
	m.fit = Some(FitWhen {
		resize: true,
		scroll: true,
		box_size: true,
		items: Some(dom.lines),
		..FitWhen::default()
	});
	if fresh {
		hook_more(cx, node.id(), dom.more);
	}
	if let Some(epoch) = started {
		poll::<A, CodeState>(cx.ui, Rc::downgrade(cx.rc), node.id().to_owned(), epoch);
	}
}

/// Leaves a finished highlight's spans in the app-wide [`Memo`] as the
/// block unmounts or its view goes.
pub fn unmount(m: &mut Mounted) {
	let Some(s) = m
		.state
		.as_mut()
		.and_then(|state| state.downcast_mut::<CodeState>())
		.filter(|s| s.hl.is_none())
	else {
		return;
	};
	let Some(g) = &s.grammar else {
		return;
	};
	let key = memo_key(g, &*s.text);
	if let Some(spans) = s.lines.iter_mut().map(|l| l.spans.take()).collect() {
		remember(key, spans);
	}
}

/// Clamps the body to the preview (see the module docs) before [`fit`]
/// mounts the rows the clamped body reaches.
pub fn clamp<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let opened = cx.opened(node);
	let fold = cx.folded(node);
	let line = cx.st.line;
	let zoom = cx.st.zoom;
	let el = m.el;
	let s = m.state::<CodeState>();
	let Some(dom) = s.dom else {
		return;
	};
	s.fold = fold;
	// The lines' drawn height: measured rows, estimated ones unmounted; it
	// does not change with the clamp.
	let natural = cx.ui.items_total(dom.lines);
	let preview = s.preview.filter(|_| !opened).and_then(|n| {
		#[expect(clippy::cast_precision_loss, reason = "a small line count")]
		let px = n as f32 * line;
		layout::clamp_state(natural, px, line).map(|hidden| (px, hidden))
	});
	// Inside a folded disclosure the button opens it: the block stays clamped.
	let shut = preview.filter(|_| !s.expanded || s.fold.is_some());
	cx.ui.toggle_class(el, "clamped", shut.is_some());
	if let Some((px, _)) = shut {
		let css = px / zoom;
		if s.clamp_px != Some(css) {
			s.clamp_px = Some(css);
			cx.ui.style(dom.body).var("--sf-clamp", Length::Px(css));
		}
	}
	let note = preview.map(|(_, hidden)| if shut.is_some() { hidden } else { 0 });
	if note != s.note {
		s.note = note;
		more_note(cx.ui, dom.more, note);
	}
}

/// Draws the preview button: `Some(0)` offers to fold again, `None` hides
/// it.
fn more_note<A: 'static>(ui: &mut Ui<A>, more: NodeId, note: Option<usize>) {
	ui.clear_children(more);
	let Some(hidden) = note else {
		ui.add_class(more, "sf-hidden");
		return;
	};
	ui.remove_class(more, "sf-hidden");
	let (label, title) = match hidden {
		0 => ("Show less".to_owned(), "Show fewer lines"),
		1 => ("1 more line".to_owned(), "Show all lines"),
		n => (format!("{n} more lines"), "Show all lines"),
	};
	ui.append_text(more, &label);
	let chev = chips::append_icon(ui, more, Icon::Chev);
	ui.add_class(chev, "chev");
	ui.toggle_class(more, "open", hidden == 0);
	ui.set_attr(more, "title", title);
	ui.set_attr(more, "aria-expanded", if hidden == 0 { "true" } else { "false" });
}

/// Mounts the lines the engine wants for the block's line container (a
/// find target's lines while one is held) after layout.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let s = m.state::<CodeState>();
	let Some(dom) = s.dom else {
		return;
	};
	let width = cx.ui.client_size(dom.lines)[0];
	if width > 0.0 {
		#[expect(clippy::cast_precision_loss, reason = "a digit count")]
		let gutter = digits(s.start + s.lines.len().saturating_sub(1)) as f32 * cx.env.cell.0;
		s.reflow(cx.ui, dom.lines, width - gutter, cx.env.cell.0, cx.st.line, false);
	}
	let window = s.window_wanted(cx.ui, dom.lines);
	if window != s.window {
		s.sync_rows(cx.ui, dom, window);
	}
	let held = s.hit_line.is_some();
	// The engine picks the wanted lines after every layout, whatever moved
	// the block's clip viewport: follow them whenever they or their extents
	// move, and the wrap width with the block's box.
	m.fit =
		Some(FitWhen { resize: true, box_size: true, items: Some(dom.lines), ..FitWhen::default() });
	if !held && cx.ui.items_pending(dom.lines) {
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
}

/// Materializes a source-backed find row without building the unseen prefix.
pub(crate) fn reveal_hit<A: HasUi>(
	cx: &mut Cx<'_, A>,
	m: &mut Mounted,
	query: &crate::find::Query,
	nth: usize,
) -> Option<(NodeId, usize)> {
	let s = m.state::<CodeState>();
	let byte = query.find_in(&s.text).nth(nth)?.start;
	let index = s
		.ranges
		.partition_point(|range| range.start <= byte)
		.saturating_sub(1);
	let dom = s.dom?;
	s.hit_line = Some(index);
	s.sync_rows(cx.ui, dom, index.saturating_sub(3)..(index + 48).min(s.lines.len()));
	let row = s.rows.iter().find(|row| row.index == index)?;
	let skipped = query.find_in(&s.text[..s.ranges[index].start]).count();
	Some((row.txt, nth.saturating_sub(skipped)))
}

/// Releases a find-only source row; normal viewport fitting resumes.
pub(crate) fn clear_hit(m: &mut Mounted) {
	if let Some(s) = m
		.state
		.as_mut()
		.and_then(|state| state.downcast_mut::<CodeState>())
	{
		s.hit_line = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn digits_count_decimal_places() {
		assert_eq!(digits(0), 1);
		assert_eq!(digits(9), 1);
		assert_eq!(digits(10), 2);
		assert_eq!(digits(12_345), 5);
	}

	#[test]
	fn text_updates_keep_unchanged_lines_and_their_revisions() {
		let mut s = CodeState::default();
		assert!(s.set_text("a\nb\nc"));
		let revs: Vec<u64> = s.lines.iter().map(|l| l.rev).collect();
		assert!(s.set_text("a\nB\nc\nd"));
		assert_eq!(s.lines[0].rev, revs[0]);
		assert_ne!(s.lines[1].rev, revs[1]);
		assert_eq!(s.lines[2].rev, revs[2]);
		assert_eq!(s.lines.len(), 4);
		assert!(s.set_text("a"));
		assert_eq!(s.lines.len(), 1);
		assert!(!s.set_text("a"));
	}
}
