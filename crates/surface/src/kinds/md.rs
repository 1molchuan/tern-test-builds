//! `md` (spec §8.2): markdown in omp's dialect through kit's
//! [`MarkdownView`], set in the terminal's mono face (prose stays mono:
//! spec §19).
//!
//! Streaming: the source is split into top-level block chunks
//! ([`stencil_markdown::chunks`]) and each chunk is its own [`MarkdownView`],
//! resolving reference links against the whole source's
//! [`Definitions`]. An update re-parses only the chunks whose source changed
//! (all of them when the definitions changed), so an `append` re-renders
//! from the last open block on, never the whole document. With `stream:true`
//! the tail chunk is
//! provisional (`.streaming`): it may still be an unclosed fence or list. A
//! mermaid fence it leaves open shows as code
//! ([`MarkdownView::streaming`]) and becomes a diagram once it closes or the
//! stream ends, so no half-written diagram is laid out per append.
//!
//! Prose draws through [`crate::text::append`], so Nerd codepoints are icon
//! spans, and each literal run of a `marks` span (`[{t, s}]`, omp's chip,
//! skill and mention tokens in a sent prompt) is drawn as that span wherever
//! it occurs in prose ([`marked`]).
//!
//! DOM: `div.sf-md > div.md[.streaming]…` (kit's markdown DOM per chunk).
//! A code block's Copy button puts its code on the clipboard through the
//! host ([`Output::Copy`]); a mermaid figure's Open shows it large
//! ([`Output::Diagram`]).

use std::{
	borrow::Cow,
	cell::RefCell,
	ops::Range,
	rc::{Rc, Weak},
};

use stencil_kit::{MarkdownHandle, MarkdownView};
use stencil_markdown::{Block, Definitions, Options};
use stencil_term::Node;
use stencil_ui::{Component, HasUi, NodeId, Tag, Ui, css::Property};

use crate::{
	props::Props,
	text::{self, Span},
	view::{CopiedTable, Cx, FitWhen, MarkdownAt, Mounted, Output, Pass, State},
	virtualize::Window,
};

/// The `marks` spans a view's prose draws, shared with its chunks' views.
pub type Marks = Rc<RefCell<Vec<Span>>>;

/// One mounted chunk.
struct Chunk<A: 'static> {
	/// Its source.
	src:  String,
	/// Byte position in the complete Markdown source.
	start: usize,
	/// Its view, only while near the viewport.
	view: Option<MarkdownHandle<A>>,
	/// Tokens or definitions changed while it was outside the window.
	dirty: bool,
}

/// A drawn `md` node.
struct MdState<A: 'static> {
	/// Mounted chunks, in order.
	chunks: Vec<Chunk<A>>,
	/// The source drawn.
	source: String,
	/// `stream` drawn.
	stream: bool,
	/// `marks` drawn.
	marks:  Marks,
	/// The source's link reference definitions, shared by the chunks.
	defs:   Rc<Definitions>,
	/// Chunk extents and their finite viewport.
	window: Window,
	pads: Option<[NodeId; 2]>,
	first_paint: Option<u64>,
	/// An explicit source occurrence materialized for find.
	hit: Option<usize>,
	/// Geometry used by unmounted estimates.
	geometry: (f32, f32),
}

impl<A: 'static> Default for MdState<A> {
	fn default() -> Self {
		Self {
			chunks: Vec::new(),
			source: String::new(),
			stream: false,
			marks:  Marks::default(),
			defs:   Rc::default(),
			window: Window::default(),
			pads: None,
			first_paint: None,
			hit: None,
			geometry: (0.0, 0.0),
		}
	}
}

/// Source and host context for one retained Markdown chunk.
pub(crate) struct Content<'a> {
	/// The complete source chunk.
	pub source: &'a str,
	/// An unfinished streamed chunk.
	pub streaming: bool,
	/// Source-backed prose marks.
	pub marks: Marks,
	/// The whole document's reference links.
	pub definitions: Rc<Definitions>,
	/// The owning surface view.
	pub state: Weak<RefCell<State>>,
	/// Finite content bounds; `None` requests a full capture.
	pub window: Option<Range<f32>>,
}

/// Mounts a markdown view of `src` into `parent`.
///
/// `src` is a chunk of a document with `defs`, its prose drawn with `marks`,
/// `streaming` while `src` is still arriving; its Copy buttons queue
/// [`Output::Copy`] and its figures' Open buttons [`Output::Diagram`] on the
/// view state.
pub(crate) fn mount_view<A: HasUi>(
	ui: &mut Ui<A>,
	parent: NodeId,
	content: Content<'_>,
) -> MarkdownHandle<A> {
	let Content { source, streaming, marks, definitions, state: st, window } = content;
	let mut view = MarkdownView::<A>::default()
		.source(source)
		.streaming(streaming)
		.definitions(definitions)
		.on_prose(move |ui, el, prose| text::append(ui, el, &marked(prose, &marks.borrow())))
		.on_copy({
			let st = st.clone();
			move |_app: &mut A, text: &str| push(&st, Output::Copy(text.to_owned()))
		})
		.on_open(move |_app: &mut A, _, source: &str, _| {
			push(&st, Output::Diagram(source.to_owned()));
		});
	if let Some(window) = window {
		view = view.window(window);
	}
	Component::<A>::mount(view, ui, parent)
}

/// Queues `out` on the view state, when it is still there.
fn push(st: &Weak<RefCell<State>>, out: Output) {
	if let Some(st) = st.upgrade()
		&& let Ok(mut st) = st.try_borrow_mut()
	{
		st.out.push(out);
		st.dirty = true;
	}
}

/// Patches chunk metadata, mounting only the visible source window.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let p = Props(node.props());
	let source = p.str("text").unwrap_or_default();
	let stream = p.flag("stream");
	let bounds = cx.visible_part(m.el);
	let el = m.el;
	let s = m.state::<MdState<A>>();
	let remark = *s.marks.borrow() != p.text("marks");
	if remark {
		*s.marks.borrow_mut() = p.text("marks");
	}
	let changed = s.source != source;
	let geometry = (cx.ui.box_size(el)[0], cx.st.line);
	let reflow = geometry != s.geometry;
	s.geometry = geometry;
	let redefined = if changed {
		let definitions = stencil_markdown::definitions(source);
		if *s.defs != definitions {
			s.defs = Rc::new(definitions);
			true
		} else {
			false
		}
	} else {
		false
	};
	if changed || pass.first {
		let parts = stencil_markdown::chunks(source);
		s.window.resize(parts.len());
		for (index, range) in parts.iter().enumerate() {
			let part = &source[range.clone()];
			match s.chunks.get_mut(index) {
				Some(chunk) if chunk.src == part => {
					chunk.start = range.start;
				},
				Some(chunk) => {
					part.clone_into(&mut chunk.src);
					chunk.start = range.start;
					chunk.dirty = true;
					s.window.set(index, estimate(part, cx.st.line));
				},
				None => {
					s.chunks.push(Chunk { src: part.to_owned(), start: range.start, view: None, dirty: true });
					s.window.set(index, estimate(part, cx.st.line));
				},
			}
		}
		for gone in s.chunks.drain(parts.len()..) {
			if let Some(view) = gone.view {
				cx.ui.remove(view.root);
			}
		}
		source.clone_into(&mut s.source);
	}
	if remark || redefined || reflow || s.stream != stream {
		for (index, chunk) in s.chunks.iter_mut().enumerate() {
			chunk.dirty = true;
			if reflow {
				s.window.set(index, estimate(&chunk.src, cx.st.line));
			}
		}
	}
	s.stream = stream;
	let pending = draw(cx, el, s, bounds);
	m.fit = Some(FitWhen { resize: true, scroll: true, always: pending });
	if pending {
		cx.st.dirty = true;
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
}

/// A conservative source extent; fitting replaces visible chunk estimates.
fn estimate(source: &str, line: f32) -> f32 {
	let rows = source.split('\n').filter(|part| !part.trim().is_empty()).count().max(1);
	#[expect(clippy::cast_precision_loss, reason = "Markdown source row counts")]
	let height = rows as f32 * line;
	height
}

/// Mounts the chunk window and passes finite local bounds into rich inner blocks.
fn draw<A: HasUi>(
	cx: &mut Cx<'_, A>,
	el: NodeId,
	s: &mut MdState<A>,
	bounds: Option<(f32, f32)>,
) -> bool {
	let frames = cx.ui.painted_frames();
	let prefetch = s.first_paint.is_some_and(|first| frames > first);
	let requested = s.hit.map(|byte| {
		let index = s.chunks.partition_point(|chunk| chunk.start <= byte).saturating_sub(1);
		let top = s.window.top(index);
		(top, top + cx.ui.viewport[1])
	}).or(bounds);
	let selected = requested.map(|bounds| s.window.slice(
		bounds,
		if prefetch { (bounds.1 - bounds.0).max(cx.st.line * 20.0) } else { 0.0 },
	));
	let range = selected.as_ref().map_or(0..s.chunks.len(), |slice| slice.range.clone());
	if bounds.is_some() && !range.is_empty() && s.first_paint.is_none() {
		s.first_paint = Some(frames);
	}
	let pads = *s.pads.get_or_insert_with(|| {
		std::array::from_fn(|_| {
			let pad = cx.ui.create(Tag::Div);
			cx.ui.add_class(pad, "sf-pad");
			cx.ui.set_attr(pad, "aria-hidden", "true");
			pad
		})
	});
	let mut order = Vec::with_capacity(range.len() + 2);
	if let Some(slice) = &selected {
		if slice.above > 0.0 {
			cx.ui.style(pads[0]).set(Property::Height, cx.st.css(slice.above));
			order.push(pads[0]);
		}
	}
	let tail = s.chunks.len().saturating_sub(1);
	let mut pending = bounds.is_some() && s.first_paint.is_some_and(|first| frames <= first);
	for index in 0..s.chunks.len() {
		if !range.contains(&index) {
			if let Some(view) = s.chunks[index].view.take() {
				cx.ui.remove(view.root);
			}
			continue;
		}
		let top = s.window.top(index);
		let local = requested.map(|(lo, hi)| (lo - top).max(0.0)..(hi - top).max(0.0));
		let chunk = &mut s.chunks[index];
		let live = s.stream && index == tail;
		if chunk.view.is_none() {
			chunk.view = Some(mount_view(cx.ui, el, Content {
				source: &chunk.src,
				streaming: live,
				marks: Rc::clone(&s.marks),
				definitions: Rc::clone(&s.defs),
				state: Rc::downgrade(cx.rc),
				window: local.clone(),
			}));
			chunk.dirty = false;
		}
		let view = chunk.view.as_mut().expect("a selected chunk is mounted");
		if chunk.dirty {
			view.set_streaming(live);
			view.set_definitions(Rc::clone(&s.defs));
			view.set_source(cx.ui, &chunk.src);
			chunk.dirty = false;
		}
		if let Some(byte) = s.hit.filter(|&byte| byte >= chunk.start && byte < chunk.start + chunk.src.len()) {
			view.reveal_source(cx.ui, byte - chunk.start, cx.ui.viewport[1]);
		} else {
			view.set_window(cx.ui, local);
		}
		cx.ui.toggle_class(view.root, "streaming", live);
		pending |= view.window_pending();
		order.push(view.root);
	}
	if let Some(slice) = &selected {
		if slice.below > 0.0 {
			cx.ui.style(pads[1]).set(Property::Height, cx.st.css(slice.below));
			order.push(pads[1]);
		}
	}
	crate::view::place(cx.ui, el, &order);
	pending
}

/// Measures mounted chunk extents and refills the finite window after layout.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let el = m.el;
	if let Some(s) = m.state.as_mut().and_then(|state| state.downcast_mut::<MdState<A>>()) {
		for (index, chunk) in s.chunks.iter().enumerate() {
			if let Some(view) = &chunk.view {
				s.window.set(index, cx.ui.box_size(view.root)[1]);
			}
		}
	}
	render(cx, node, m, Pass { first: false, props: false });
}

/// Materializes the chunk and exact source row for a find occurrence.
pub(crate) fn reveal_hit<A: HasUi>(
	cx: &mut Cx<'_, A>,
	node: &Node,
	m: &mut Mounted,
	query: &crate::find::Query,
	nth: usize,
) -> Option<(NodeId, usize)> {
	let byte = query.find_in(Props(node.props()).str("text")?).nth(nth)?.start;
	m.state::<MdState<A>>().hit = Some(byte);
	render(cx, node, m, Pass { first: false, props: false });
	let state = m.get::<MdState<A>>()?;
	let chunk = state.chunks.iter().find(|chunk| {
		byte >= chunk.start && byte < chunk.start + chunk.src.len()
	})?;
	let view = chunk.view.as_ref()?;
	let local = byte - chunk.start;
	let (range, target) = view.source_row(local)
		.unwrap_or_else(|| (view.visible_source(), view.root));
	let skipped = query.find_in(&state.source[..chunk.start + range.start]).count();
	Some((target, nth.saturating_sub(skipped)))
}

/// Releases find-only chunk materialization.
pub(crate) fn clear_hit<A: 'static>(m: &mut Mounted) {
	if let Some(state) = m.state.as_mut().and_then(|state| state.downcast_mut::<MdState<A>>()) {
		state.hit = None;
	}
}

/// The markdown of the block (top-level chunk) of drawn `md` node `m` that
/// element `el` is in, with the mermaid figure, table and formula (kit's
/// `data-tex`) `el` is in; `None` when `el` is in none of them.
pub fn block_of<A: 'static>(ui: &Ui<A>, m: &Mounted, el: NodeId) -> Option<MarkdownAt> {
	let inside = |root: NodeId| ui.inclusive_ancestors(el).any(|n| n == root);
	let state = m.get::<MdState<A>>()?;
	let chunk = state.chunks.iter().find(|c| c.view.as_ref().is_some_and(|view| inside(view.root)))?;
	let view = chunk.view.as_ref()?;
	let diagram = view
		.figures
		.iter()
		.find(|f| inside(f.el))
		.map(|f| f.source.to_string());
	let tex = ui
		.inclusive_ancestors(el)
		.find_map(|n| ui.attr(n, "data-tex")?.text().map(Cow::into_owned));
	let table = ui
		.inclusive_ancestors(el)
		.find(|&n| ui.node(n).tag() == Some(Tag::Table))
		.and_then(|table| copied_table(ui, view.root, table, &chunk.src, &state.defs));
	Some(MarkdownAt { markdown: chunk.src.trim_end().to_owned(), diagram, table, tex })
}

/// The clipboard flavors of rendered `table` in the chunk drawn from `src`
/// into `root`: the parsed table at the same place among the chunk's
/// tables (in tree order, nested ones included).
fn copied_table<A: 'static>(
	ui: &Ui<A>,
	root: NodeId,
	table: NodeId,
	src: &str,
	defs: &Definitions,
) -> Option<CopiedTable> {
	let mut index = 0;
	let mut stack = vec![root];
	loop {
		let node = stack.pop()?;
		if node == table {
			break;
		}
		if ui.node(node).tag() == Some(Tag::Table) {
			index += 1;
		}
		stack.extend(ui.children(node).iter().rev());
	}
	let index = ui.attr(table, "data-md-table")
		.and_then(|value| value.text())
		.and_then(|value| value.parse::<usize>().ok())
		.unwrap_or(index);
	let doc = stencil_markdown::parse_with(src, &Options::default(), defs);
	let mut tables = Vec::new();
	tables_in(&doc.blocks, &mut tables);
	let found = *tables.get(index)?;
	let Block::Table { head, rows, .. } = found else {
		return None;
	};
	Some(CopiedTable {
		text: stencil_markdown::tsv::table(head, rows),
		html: stencil_markdown::html::render_block(found),
	})
}

/// Appends the tables among `blocks` (nested ones included) in source
/// order.
fn tables_in<'d, 'a>(blocks: &'d [Block<'a>], out: &mut Vec<&'d Block<'a>>) {
	for b in blocks {
		match b {
			Block::Table { .. } => out.push(b),
			Block::Callout { blocks, .. } | Block::Quote(blocks) => tables_in(blocks, out),
			Block::List { items, .. } => {
				for item in items {
					tables_in(&item.blocks, out);
				}
			},
			_ => {},
		}
	}
}

/// `prose` as spans: plain runs, and each occurrence of a mark's text as a
/// copy of that mark (the earliest match wins, the longer at a tie).
pub fn marked(prose: &str, marks: &[Span]) -> Vec<Span> {
	let mut out = Vec::new();
	let mut rest = prose;
	loop {
		let next = marks
			.iter()
			.filter(|m| !m.t.is_empty())
			.filter_map(|m| rest.find(m.t.as_str()).map(|at| (at, m)))
			.min_by_key(|&(at, m)| (at, std::cmp::Reverse(m.t.len())));
		let Some((at, mark)) = next else { break };
		if at > 0 {
			out.push(Span::plain(&rest[..at]));
		}
		out.push(mark.clone());
		rest = &rest[at + mark.t.len()..];
	}
	if !rest.is_empty() {
		out.push(Span::plain(rest));
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn marks_take_the_earliest_then_longest_match() {
		let mark = |t: &str| Span { t: t.into(), s: "accent strong".into(), ..Span::default() };
		let marks = [mark("#1"), mark("#12"), mark("")];
		assert_eq!(marked("see #12 and #1.", &marks), [
			Span::plain("see "),
			mark("#12"),
			Span::plain(" and "),
			mark("#1"),
			Span::plain("."),
		]);
		assert_eq!(marked("plain", &marks), [Span::plain("plain")]);
		assert_eq!(marked("#1#1", &marks), [mark("#1"), mark("#1")]);
	}
}
