//! `code` (`docs/src/elements/text.md`): a code block with Tern's
//! highlighter, line numbers and gutter marks.
//!
//! Props: `text`, `lang` (a language name) or `path` (its grammar by file
//! name), `numbers` (a gutter counting from `start`, default 1), `marks`
//! (`[{line, tone, ranges}]`: `line` in the gutter's numbering; the row gets
//! a tone bar and tint, and the optional byte `ranges` (`[[start, end]…]`,
//! e.g. search matches) a stronger tint), `wrap` (soft-wrap instead of
//! scrolling sideways).
//!
//! DOM: `div.sf-code[.numbers][.wrap][.virtual] > div.sf-code-head (file
//! icon + dim directory + file name; hidden without `path`) +
//! div.sf-code-body (scrolls sideways unless wrapping) > div.sf-code-lines >
//! [div.sf-pad, div.sf-ln[.mk][data-tone] > (span.sf-gut + span.sf-lt)…,
//! div.sf-pad]`.
//!
//! Highlighting runs on kit's background [`Job`] over the whole text (so
//! multi-line constructs color right) and lands per line: every line keeps
//! its highlighted spans, so rows mounted later, rows re-shown after
//! scrolling, and unchanged lines of a streaming text paint at once without
//! waiting for the next job.
//!
//! Past [`VIRTUAL_LINES`] lines the block virtualizes: rows are one line
//! tall (`var(--sf-lh)`, no wrapping), only the lines in the host viewport
//! (plus [`OVERSCAN`]) are mounted between two spacers, and [`fit`] moves
//! the window as the viewport scrolls.
//!
//! The line painter and the highlight poller ([`paint_line`], [`Hl`],
//! [`Lit`], [`poll`]) are shared with the `diff` kind; the highlight poller
//! also colors `editor` code.

use std::{
	cell::RefCell,
	ops::Range,
	rc::{Rc, Weak},
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use rustc_hash::FxHashMap;
use stencil_icons::Icon;
use stencil_kit::highlight::{Grammar, Job, Spans};
use stencil_term::Node;
use stencil_ui::{
	Extents, HasUi, InlineStyle, NodeId, Tag, Ui,
	css::{Length, Property as P},
};

use crate::{
	kinds::chips,
	props::Props,
	tokens::TONES,
	view::{Cx, FitWhen, Mounted, Pass, Retained, State},
};

/// Lines past which a code block virtualizes.
pub const VIRTUAL_LINES: usize = 400;
/// Lines mounted beyond each edge of the viewport.
pub const OVERSCAN: usize = 40;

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
		let job = Job::start(grammar, || {});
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
		let job = Job::start(grammar, || {});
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

/// Replaces `el`'s children with `line`: highlighted runs (`span.tk-*`)
/// from `spans`, the byte ranges `emph` wrapped in `span.sf-em` (word-level
/// diff emphasis). Ranges off char boundaries are skipped.
pub fn paint_line<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	line: &str,
	spans: Option<&Spans>,
	emph: &[Range<usize>],
) {
	ui.clear_children(el);
	let mut at = 0;
	for r in emph {
		if r.start < at || line.get(r.clone()).is_none_or(str::is_empty) {
			continue;
		}
		runs(ui, el, line, at..r.start, spans);
		let em = ui.create(Tag::Span);
		ui.add_class(em, "sf-em");
		ui.append(el, em);
		runs(ui, em, line, r.clone(), spans);
		at = r.end;
	}
	runs(ui, el, line, at..line.len(), spans);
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
	let mut at = range.start;
	for (token, r) in spans.into_iter().flatten() {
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
	/// The row container.
	lines: NodeId,
	/// Spacers above and below the mounted rows.
	pads:  [NodeId; 2],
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
	dom:         Option<Dom>,
	/// The complete source, shared with the highlight workers.
	text:        Arc<str>,
	/// Byte ranges of its lines, without newline terminators.
	ranges:      Arc<[Range<usize>]>,
	/// Its lines.
	lines:       Vec<Line>,
	/// Revision counter.
	rev:         u64,
	/// The grammar of the running or last highlight.
	grammar:     Option<Grammar>,
	/// The running highlight.
	hl:          Option<Hl>,
	/// The path shown in the header.
	path:        Option<String>,
	/// Numbered gutter.
	numbers:     bool,
	/// The first line's number.
	start:       usize,
	/// Marked lines (by index): tone and emphasized byte ranges.
	marks:       FxHashMap<usize, (String, Vec<Range<usize>>)>,
	/// Virtualized.
	virt:        bool,
	/// The mounted lines.
	window:      Range<usize>,
	/// Mounted rows, in line order (`window`).
	rows:        Vec<Row>,
	/// Paint count of the first visible window; overscan waits for it to
	/// advance.
	first_paint: Option<u64>,
	/// An explicit find target kept materialized until the match is cleared.
	hit_line:    Option<usize>,
	/// Wrapped source lines' extents by index, stamped with each line's
	/// revision: laid out whenever mounted ([`measure`]), else estimated
	/// from its characters, and kept while the node is unmounted
	/// ([`Retained::Code`]).
	heights:     Extents<usize>,
	/// Wrapping and geometry used by the estimates.
	wrap:        bool,
	geometry:    (f32, f32, f32),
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

	/// Records the mounted lines as laid out; true when an extent moved.
	fn measure<A: 'static>(&mut self, ui: &Ui<A>) -> bool {
		let mut moved = false;
		for row in &self.rows {
			if ui.contains(row.el) && ui.node(row.el).layout.has_box {
				moved |= self
					.heights
					.record_at(row.index, ui.box_size(row.el)[1], 0.0);
			}
		}
		moved
	}

	/// Brings the wrapped lines' extents up to the text and `width`: a line
	/// keeps its laid-out extent until laid out again; one never laid out is
	/// estimated from its characters at the width.
	fn reflow(&mut self, width: f32, cell: f32, line: f32, changed: bool) {
		let geometry = (width, cell, line);
		if !changed && self.geometry == geometry {
			return;
		}
		let rewrapped = self.geometry != geometry;
		self.geometry = geometry;
		if rewrapped {
			self.heights.invalidate();
		}
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "columns")]
		let cols = (width / cell.max(1.0)).floor().max(1.0) as usize;
		let (text, ranges) = (&self.text, &self.ranges);
		let estimate = |index: usize| {
			let rows = text[ranges[index].clone()]
				.chars()
				.count()
				.div_ceil(cols)
				.max(1);
			#[expect(clippy::cast_precision_loss, reason = "wrapped row counts")]
			let px = rows as f32 * line;
			px
		};
		self.heights.sync(
			self
				.lines
				.iter()
				.enumerate()
				.map(|(index, l)| (index, l.rev)),
			|index, _| estimate(index),
		);
		if rewrapped {
			for index in 0..self.lines.len() {
				if !self.heights.measured(index) {
					self.heights.set_estimate_at(index, estimate(index));
				}
			}
		}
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
				let num = gutter.num.map(|n| n.to_string()).unwrap_or_default();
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
		let mut order = Vec::with_capacity(rows.len() + 2);
		order.push(dom.pads[0]);
		order.extend(rows.iter().map(|r| r.el));
		order.push(dom.pads[1]);
		place(ui, dom.lines, &order);
		if self.wrap {
			let zoom = ui.node(dom.lines).style.computed.zoom().max(1.0);
			let above = self.heights.top(window.start);
			let below = self.heights.total() - self.heights.top(window.end);
			ui.style(dom.pads[0]).set(P::Height, above / zoom);
			ui.style(dom.pads[1]).set(P::Height, below / zoom);
		} else {
			let below = self.lines.len().saturating_sub(window.end);
			ui.set_style(
				dom.pads[0],
				InlineStyle::new()
					.with_text(P::Height, &format!("calc({} * var(--sf-lh))", window.start)),
			);
			ui.set_style(
				dom.pads[1],
				InlineStyle::new().with_text(P::Height, &format!("calc({below} * var(--sf-lh))")),
			);
		}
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
	let pads = [ui.create(Tag::Div), ui.create(Tag::Div)];
	for pad in pads {
		ui.add_class(pad, "sf-pad");
		ui.set_attr(pad, "aria-hidden", "true");
		ui.append(lines, pad);
	}
	ui.append(body, lines);
	ui.append(el, head);
	ui.append(el, body);
	Dom { head, path, lines, pads }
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
	let bounds = cx.visible_part(el);
	let kept = match pass
		.first
		.then(|| cx.st.retained.remove(node.id()))
		.flatten()
	{
		Some(Retained::Code(heights)) => Some(heights),
		_ => None,
	};
	let ui = &mut *cx.ui;
	let s = m.state::<CodeState>();
	if let Some(heights) = kept {
		// Mounted again: from what its lines measured before.
		s.heights = heights;
	}
	let dom = *s.dom.get_or_insert_with(|| build(ui, el));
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
			let hl = Hl::source(g.clone(), Arc::clone(&s.text), Arc::clone(&s.ranges));
			started = Some(hl.generation());
			s.hl = Some(hl);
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
	s.virt = bounds.is_some() || n > VIRTUAL_LINES;
	ui.toggle_class(el, "numbers", s.numbers);
	ui.toggle_class(el, "wrap", wrap);
	ui.toggle_class(el, "virtual", s.virt);
	#[expect(clippy::cast_precision_loss, reason = "a digit count")]
	let gutter = digits(s.start + n.saturating_sub(1)) as f32 * cx.env.cell.0;
	ui.style(el).var("--sf-gw", Length::Px(cx.st.css(gutter)));
	if wrap {
		let width = ui.client_size(dom.lines)[0];
		let width = if width > 0.0 { width } else { ui.viewport[0] };
		s.reflow(width - gutter, cx.env.cell.0, cx.st.line, changed || rewrapped);
	}
	let first = ui.painted_frames();
	let window = if wrap {
		bounds.map_or(0..n, |bounds| s.heights.slice(bounds, 0.0).range)
	} else {
		code_window(bounds, cx.st.line, 0.0, n, 0)
	};
	if bounds.is_some() && !window.is_empty() && s.first_paint.is_none() {
		s.first_paint = Some(first);
	}
	s.sync_rows(ui, dom, if s.virt { window } else { 0..n });
	m.fit = s.virt.then_some(FitWhen {
		resize: true,
		scroll: true,
		always: s.first_paint.is_some_and(|paint| first <= paint),
		..FitWhen::default()
	});
	if let Some(epoch) = started {
		poll::<A, CodeState>(cx.ui, Rc::downgrade(cx.rc), node.id().to_owned(), epoch);
	}
}

/// Records a wrapped block's mounted lines as laid out; true when an extent
/// moved.
pub fn measure<A: HasUi>(cx: &mut Cx<'_, A>, m: &mut Mounted) -> bool {
	let s = m.state::<CodeState>();
	s.virt && s.wrap && s.measure(cx.ui)
}

/// Keeps the wrapped lines' extents of node `id` (still in the document)
/// for its next mount.
pub fn unmount(st: &mut State, id: Option<&str>, m: &mut Mounted) {
	if let Some(id) = id
		&& let Some(s) = m
			.state
			.as_mut()
			.and_then(|state| state.downcast_mut::<CodeState>())
		&& s.wrap
	{
		let heights = std::mem::take(&mut s.heights);
		st.retained.insert(id.to_owned(), Retained::Code(heights));
	}
}

/// Moves a virtual block's window to the viewport (plus [`OVERSCAN`]).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let el = m.el;
	let s = m.state::<CodeState>();
	let (true, Some(dom)) = (s.virt, s.dom) else {
		return;
	};
	let n = s.lines.len();
	let first = cx.ui.painted_frames();
	let prefetch = s.first_paint.is_some_and(|paint| first > paint);
	let off = cx.ui.scrolled_offset_in(dom.lines, el)[1];
	let bounds = cx.visible_part(el);
	let window = if s.wrap {
		s.reflow(cx.ui.client_size(dom.lines)[0], cx.env.cell.0, cx.st.line, false);
		s.measure(cx.ui);
		bounds.map_or(0..n, |(top, bottom)| {
			s.heights
				.slice((top - off, bottom - off), if prefetch { cx.st.line * 40.0 } else { 0.0 })
				.range
		})
	} else {
		code_window(bounds, cx.st.line, off, n, if prefetch { OVERSCAN } else { 0 })
	};
	if !window.is_empty() && s.first_paint.is_none() {
		s.first_paint = Some(first);
	}
	let window = s.hit_line.map_or(window, |line| {
		let first = line.saturating_sub(3);
		first..(line + 48).min(n)
	});
	if window != s.window {
		s.sync_rows(cx.ui, dom, window);
	}
	let pending = s.first_paint.is_some_and(|paint| first <= paint);
	m.fit = Some(FitWhen { resize: true, scroll: true, always: pending, ..FitWhen::default() });
	if pending {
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

/// A code body's visible line interval; an empty viewport mounts nothing.
fn code_window(
	bounds: Option<(f32, f32)>,
	line: f32,
	offset: f32,
	len: usize,
	over: usize,
) -> Range<usize> {
	let Some((top, bottom)) = bounds else {
		return 0..len;
	};
	if bottom <= top {
		return 0..0;
	}
	let line = line.max(1.0);
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "visible rows")]
	let start = ((top - offset).max(0.0) / line).floor() as usize;
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "visible rows")]
	let end = ((bottom - offset).max(0.0) / line).ceil() as usize;
	let end = end.saturating_add(over).min(len);
	start.saturating_sub(over).min(end)..end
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
