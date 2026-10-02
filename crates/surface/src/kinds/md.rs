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
	rc::{Rc, Weak},
};

use stencil_kit::{MarkdownHandle, MarkdownView};
use stencil_markdown::{Block, Definitions, Options};
use stencil_term::Node;
use stencil_ui::{Component, HasUi, NodeId, Tag, Ui};

use crate::{
	props::Props,
	text::{self, Span},
	view::{CopiedTable, Cx, MarkdownAt, Mounted, Output, Pass, State},
};

/// The `marks` spans a view's prose draws, shared with its chunks' views.
pub type Marks = Rc<RefCell<Vec<Span>>>;

/// One mounted chunk.
struct Chunk<A: 'static> {
	/// Its source.
	src:  String,
	/// Its view.
	view: MarkdownHandle<A>,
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
}

impl<A: 'static> Default for MdState<A> {
	fn default() -> Self {
		Self {
			chunks: Vec::new(),
			source: String::new(),
			stream: false,
			marks:  Marks::default(),
			defs:   Rc::default(),
		}
	}
}

/// Mounts a markdown view of `src` into `parent`.
///
/// `src` is a chunk of a document with `defs`, its prose drawn with `marks`,
/// `streaming` while `src` is still arriving; its Copy buttons queue
/// [`Output::Copy`] and its figures' Open buttons [`Output::Diagram`] on the
/// view state.
pub fn mount_view<A: HasUi>(
	ui: &mut Ui<A>,
	parent: NodeId,
	src: &str,
	streaming: bool,
	marks: Marks,
	defs: Rc<Definitions>,
	st: Weak<RefCell<State>>,
) -> MarkdownHandle<A> {
	let view = MarkdownView::<A>::default()
		.source(src)
		.streaming(streaming)
		.definitions(defs)
		.on_prose(move |ui, el, prose| text::append(ui, el, &marked(prose, &marks.borrow())))
		.on_copy({
			let st = st.clone();
			move |_app: &mut A, text: &str| push(&st, Output::Copy(text.to_owned()))
		})
		.on_open(move |_app: &mut A, _, source: &str, _| {
			push(&st, Output::Diagram(source.to_owned()));
		});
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

/// Builds or patches an `md` node (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let text = p.str("text").unwrap_or_default();
	let stream = p.flag("stream");
	let marks = p.text("marks");
	let el = m.el;
	let s = m.state::<MdState<A>>();
	let remark = *s.marks.borrow() != marks;
	if !pass.first && s.source == text && s.stream == stream && !remark {
		return;
	}
	if remark {
		*s.marks.borrow_mut() = marks;
	}
	let defs = stencil_markdown::definitions(text);
	// New definitions can change any chunk's links: all re-render.
	let redefined = *s.defs != defs;
	if redefined {
		s.defs = Rc::new(defs);
	}
	let parts = stencil_markdown::chunks(text);
	let tail = parts.len().saturating_sub(1);
	for (i, range) in parts.iter().enumerate() {
		let part = &text[range.clone()];
		let live = stream && i == tail;
		match s.chunks.get_mut(i) {
			// A diagram held back as code draws once the chunk is settled.
			Some(chunk)
				if chunk.src == part
					&& !remark && !redefined
					&& (live || !chunk.view.holds_diagram()) => {},
			Some(chunk) => {
				chunk.view.set_streaming(live);
				chunk.view.set_definitions(Rc::clone(&s.defs));
				chunk.view.set_source(cx.ui, part);
				part.clone_into(&mut chunk.src);
			},
			None => {
				let (marks, defs) = (Rc::clone(&s.marks), Rc::clone(&s.defs));
				let view = mount_view(cx.ui, el, part, live, marks, defs, Rc::downgrade(cx.rc));
				s.chunks.push(Chunk { src: part.to_owned(), view });
			},
		}
	}
	for gone in s.chunks.drain(parts.len()..) {
		cx.ui.remove(gone.view.root);
	}
	for (i, chunk) in s.chunks.iter().enumerate() {
		cx.ui
			.toggle_class(chunk.view.root, "streaming", stream && i == tail);
	}
	text.clone_into(&mut s.source);
	s.stream = stream;
}

/// The markdown of the block (top-level chunk) of drawn `md` node `m` that
/// element `el` is in, with the mermaid figure, table and formula (kit's
/// `data-tex`) `el` is in; `None` when `el` is in none of them.
pub fn block_of<A: 'static>(ui: &Ui<A>, m: &Mounted, el: NodeId) -> Option<MarkdownAt> {
	let inside = |root: NodeId| ui.inclusive_ancestors(el).any(|n| n == root);
	let state = m.get::<MdState<A>>()?;
	let chunk = state.chunks.iter().find(|c| inside(c.view.root))?;
	let diagram = chunk
		.view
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
		.and_then(|table| copied_table(ui, chunk.view.root, table, &chunk.src, &state.defs));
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
