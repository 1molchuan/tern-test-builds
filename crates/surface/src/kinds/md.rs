//! `md` (`docs/src/elements/text.md`): markdown in omp's dialect through
//! kit's [`MarkdownView`], set in the terminal's mono face unless a chat style
//! sets prose in its own.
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
//! stream ends, so no half-written diagram is laid out per append. An SVG
//! fence instead draws as it arrives ([`stencil_kit::figure`]), in the
//! program palette (`--fig-*` from `--sf-p-*`, `content.css`).
//!
//! Prose draws through [`crate::text::append`], so Nerd codepoints are icon
//! spans, and each literal run of a `marks` span (`[{t, s}]`, omp's chip,
//! skill and mention tokens in a sent prompt) is drawn as that span wherever
//! it occurs in prose ([`marked`]).
//!
//! File paths written in prose or as a whole code span (`src/a.rs:12`,
//! `crates/x/y.rs:10-20`, `src/a.rs#L4`, the forms
//! [`stencil_termview::pathlink`] reads) are drawn as linked `path` spans
//! ([`with_files`], [`code_file`]): the same file badge a `path` span with an
//! `href` is (`span.sf-t-path.sf-link[data-href]`, directory dim, position
//! quiet), opening the file at its line as any surface link does
//! ([`Output::Open`]; the host resolves a relative path against the pane's
//! directory). Without the disk to ask, only what reads as a file is linked
//! ([`stencil_termview::pathlink::names_file`]); text inside a markdown link
//! keeps to that link.
//!
//! DOM: `div.sf-md > div.md[.streaming]…` (kit's markdown DOM per chunk).
//! A code block's or figure's Copy button puts its code on the clipboard
//! through the host ([`Output::Copy`]); a mermaid figure's Open or a click
//! on its drawing shows it large ([`Output::Diagram`]), as a click on an SVG
//! figure's drawing does ([`Output::Figure`]). Shell code blocks offer Run
//! ([`super::run`]):
//! each chunk render hands its code blocks to it ([`run::decorate`]),
//! which keeps their runs by chunk as chunks change and move.

use std::{
	borrow::Cow,
	cell::RefCell,
	fmt::Write as _,
	hash::BuildHasher,
	ops::Range,
	rc::{Rc, Weak},
};

use rustc_hash::FxBuildHasher;
use stencil_kit::{MarkdownHandle, MarkdownView, Measures, figure};
use stencil_markdown::{Block, Definitions, Options};
use stencil_term::Node;
use stencil_termview::pathlink::{self, Found};
use stencil_ui::{Component, Extents, HasUi, NodeId, Tag, Ui, css::Property};

use crate::{
	kinds::run,
	props::Props,
	text::{self, Span},
	view::{
		CopiedTable, Cx, FitWhen, MarkdownAt, Mounted, Output, Pass, Retained, State, text_rows,
	},
};

impl Kept {
	/// The node's content extent as its chunks last laid out.
	pub(crate) fn total(&self) -> f32 {
		self.extents.total()
	}
}

/// The `marks` spans a view's prose draws, shared with its chunks' views.
pub type Marks = Rc<RefCell<Vec<Span>>>;

/// One mounted chunk.
struct Chunk<A: 'static> {
	/// Its source.
	src:      String,
	/// Byte position in the complete Markdown source.
	start:    usize,
	/// Its view, only while near the viewport.
	view:     Option<MarkdownHandle<A>>,
	/// Tokens or definitions changed while it was outside the window.
	dirty:    bool,
	/// Its view was last rendered as the provisional tail of a stream.
	live:     bool,
	/// What its view measured inside, kept while it is unmounted: mounted
	/// again, the view lays out from it, not from estimates.
	measures: Option<Measures>,
}

/// A drawn `md` node.
struct MdState<A: 'static> {
	/// Mounted chunks, in order.
	chunks:      Vec<Chunk<A>>,
	/// The source drawn.
	source:      String,
	/// `stream` drawn.
	stream:      bool,
	/// [`crate::Env::run_code`] drawn.
	run_code:    bool,
	/// `marks` drawn.
	marks:       Marks,
	/// The source's link reference definitions, shared by the chunks.
	defs:        Rc<Definitions>,
	/// Each chunk's extent by index, stamped with its source's hash: laid
	/// out whenever its view is drawn as tall as its content ([`measure`]),
	/// else estimated, and kept while the node is unmounted ([`Kept`]).
	extents:     Extents<usize>,
	mounted:     Range<usize>,
	pads:        Option<[NodeId; 2]>,
	first_paint: Option<u64>,
	/// An explicit source occurrence materialized for find.
	hit:         Option<usize>,
}

/// What an `md` node measured, kept while a window has it unmounted
/// ([`Retained::Md`]): mounted again, its chunks and their views start
/// from it rather than from estimates, so its height does not depend on
/// how often it was virtualized.
pub(crate) struct Kept {
	/// Each chunk's extent ([`MdState::extents`]).
	extents: Extents<usize>,
	/// Each chunk's source, place and what its view measured inside.
	chunks:  Vec<(String, usize, Option<Measures>)>,
}

impl<A: 'static> Default for MdState<A> {
	fn default() -> Self {
		Self {
			chunks:      Vec::new(),
			source:      String::new(),
			stream:      false,
			run_code:    false,
			marks:       Marks::default(),
			defs:        Rc::default(),
			extents:     Extents::default(),
			mounted:     0..0,
			pads:        None,
			first_paint: None,
			hit:         None,
		}
	}
}

/// Source and host context for one retained Markdown chunk.
pub(crate) struct Content<'a> {
	/// The complete source chunk.
	pub source:      &'a str,
	/// An unfinished streamed chunk.
	pub streaming:   bool,
	/// Source-backed prose marks.
	pub marks:       Marks,
	/// The whole document's reference links.
	pub definitions: Rc<Definitions>,
	/// The owning surface view.
	pub state:       Weak<RefCell<State>>,
	/// Finite content bounds; `None` requests a full capture.
	pub window:      Option<Range<f32>>,
	/// What an earlier view of this chunk measured inside.
	pub measures:    Option<Measures>,
}

/// Mounts a markdown view of `src` into `parent`.
///
/// `src` is a chunk of a document with `defs`, its prose drawn with `marks`,
/// `streaming` while `src` is still arriving; its Copy buttons queue
/// [`Output::Copy`], its mermaid figures' Open buttons and drawings
/// [`Output::Diagram`] and its SVG figures' drawings [`Output::Figure`] on
/// the view state.
pub(crate) fn mount_view<A: HasUi>(
	ui: &mut Ui<A>,
	parent: NodeId,
	content: Content<'_>,
) -> MarkdownHandle<A> {
	let Content { source, streaming, marks, definitions, state: st, window, measures } = content;
	let mut view = MarkdownView::<A>::default()
		.source(source)
		.streaming(streaming)
		.definitions(definitions)
		.fences(true)
		.sources(true)
		.on_prose(move |ui, el, prose| {
			let spans = marked(prose, &marks.borrow());
			if ui.closest(el, "a,.ilink").is_some() {
				text::append(ui, el, &spans);
			} else {
				text::append(ui, el, &with_files(spans));
			}
		})
		.on_code_span(|ui, el, code| match code_file(code) {
			Some(file) if ui.closest(el, "a,.ilink").is_none() => text::append(ui, el, &[file]),
			_ => {
				ui.append_text(el, code);
			},
		})
		.on_copy({
			let st = st.clone();
			move |_app: &mut A, text: &str| {
				push(&st, Output::Copy { text: text.to_owned(), node: None });
			}
		})
		.on_zoom({
			let st = st.clone();
			move |app: &mut A, fig| {
				if let Some(svg) = standalone_figure(app.ui(), fig) {
					push(&st, Output::Figure(svg));
				}
			}
		})
		.on_open(move |_app: &mut A, _, source: &str, _| {
			push(&st, Output::Diagram(source.to_owned()));
		});
	if let Some(window) = window {
		view = view.window(window);
	}
	if let Some(measures) = measures {
		view = view.measures(measures);
	}
	Component::<A>::mount(view, ui, parent)
}

/// SVG figure element `fig` as [`Output::Figure`] shows it: its source in its
/// palette over the page color, made opaque (a glass window's page is
/// translucent); `None` when it is no drawn figure.
fn standalone_figure<A: 'static>(ui: &Ui<A>, fig: NodeId) -> Option<String> {
	let source = figure::source_at(ui, fig)?;
	let palette = figure::palette_at(ui, fig)?;
	let page = ui
		.node(fig)
		.style
		.computed
		.var_color("--page")?
		.to_rgba8()
		.rgb()
		.opaque();
	figure::to_svg(&source, &palette, page)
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
	let marks = pass.props.then(|| p.text("marks"));
	let remark = marks
		.as_ref()
		.is_some_and(|marks| *s.marks.borrow() != *marks);
	if remark {
		*s.marks.borrow_mut() = marks.expect("changed marks were read");
	}
	let changed = pass.props && s.source != source;
	if pass.first
		&& let Some(Retained::Md(kept)) = cx.st.retained.remove(node.id())
	{
		// Mounted again: from what it measured before.
		s.extents = kept.extents;
		s.chunks.clear();
		s.chunks
			.extend(kept.chunks.into_iter().map(|(src, start, measures)| Chunk {
				src,
				start,
				view: None,
				dirty: true,
				live: false,
				measures,
			}));
	}
	let width = cx.ui.box_size(el)[0];
	// A new width or line keeps every extent until layout measures it.
	let reflow = s.extents.constrain(width, cx.st.line);
	// The chunks are flex items `gap` apart: a spacer standing in for some
	// of them stands in for the gaps between them too.
	s.extents
		.set_gap(cx.ui.node(el).style.computed.px(Property::RowGap, 0.0));
	let (line, cols) = (cx.st.line, cx.cols(width));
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
		// Runs follow their chunks: forgotten with the code they ran, moved
		// with chunks the text before them moved (all at once, from the old
		// starts, so no run moves twice).
		let mut moves = Vec::new();
		for (index, range) in parts.iter().enumerate() {
			let part = &source[range.clone()];
			match s.chunks.get_mut(index) {
				Some(chunk) if chunk.src == part => {
					if chunk.start != range.start {
						moves.push((chunk.start, range.start));
					}
					chunk.start = range.start;
				},
				Some(chunk) => {
					run::lose(cx.st, node.id(), chunk.start, |code| part.contains(code));
					if chunk.start != range.start {
						moves.push((chunk.start, range.start));
					}
					part.clone_into(&mut chunk.src);
					chunk.start = range.start;
					chunk.dirty = true;
				},
				None => {
					s.chunks.push(Chunk {
						src:      part.to_owned(),
						start:    range.start,
						view:     None,
						dirty:    true,
						live:     false,
						measures: None,
					});
				},
			}
		}
		// A chunk keeps its extent by place: rewritten, it keeps its last
		// laid-out height until it is laid out again.
		s.extents.sync(
			parts
				.iter()
				.enumerate()
				.map(|(index, range)| (index, FxBuildHasher.hash_one(&source[range.clone()]))),
			|index, _| estimate(&source[parts[index].clone()], line, cols),
		);
		for gone in s.chunks.drain(parts.len()..) {
			run::lose(cx.st, node.id(), gone.start, |_| false);
			if let Some(view) = gone.view {
				cx.ui.remove(view.root);
			}
		}
		if !moves.is_empty() {
			cx.st.runs.relocate(node.id(), &moves);
		}
		source.clone_into(&mut s.source);
	}
	let run_code = cx.env.run_code;
	if remark || redefined || reflow || s.stream != stream || s.run_code != run_code {
		for chunk in &mut s.chunks {
			chunk.dirty = true;
		}
	}
	if reflow {
		// Rewrapped: what was never laid out is counted at the new width.
		for (index, chunk) in s.chunks.iter().enumerate() {
			if !s.extents.measured(index) {
				s.extents
					.set_estimate_at(index, estimate(&chunk.src, line, cols));
			}
		}
	}
	s.stream = stream;
	s.run_code = run_code;
	let pending = draw(cx, node.id(), el, s, bounds);
	m.fit = Some(FitWhen { resize: true, scroll: true, always: pending, ..FitWhen::default() });
	if pending {
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
}

/// A chunk's extent before it is measured: its source wrapped at `cols`
/// columns, `line` px a row ([`text_rows`]); fitting replaces it once the
/// chunk mounts.
fn estimate(source: &str, line: f32, cols: usize) -> f32 {
	text_rows(source, cols).max(1.0) * line
}

/// Mounts the chunk window and passes finite local bounds into rich inner
/// blocks.
///
/// A mounted chunk's local window is the whole band the chunk window mounts
/// by (the viewport and its overscan), not the viewport alone: a chunk the
/// window holds draws its content, never just its estimate, so what [`fit`]
/// measures is its real height, the one it keeps unmounted. Measured as an
/// estimate placeholder, its height would depend on where the viewport is;
/// at a followed tail that moved the tail, which brought the chunk back into
/// view at its real height, which moved the tail back, every frame.
fn draw<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	el: NodeId,
	s: &mut MdState<A>,
	bounds: Option<(f32, f32)>,
) -> bool {
	let frames = cx.ui.painted_frames();
	let prefetch = s.first_paint.is_some_and(|first| frames > first);
	let requested = s
		.hit
		.map(|byte| {
			let index = s
				.chunks
				.partition_point(|chunk| chunk.start <= byte)
				.saturating_sub(1);
			let top = s.extents.top(index);
			(top, top + cx.ui.viewport[1])
		})
		.or(bounds);
	let over = requested
		.filter(|_| prefetch)
		.map_or(0.0, |(lo, hi)| (hi - lo).max(cx.st.line * 20.0));
	let selected = requested.map(|bounds| s.extents.slice_holding(bounds, over, s.mounted.clone()));
	let range = selected
		.as_ref()
		.map_or(0..s.chunks.len(), |slice| slice.range.clone());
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
			cx.ui
				.style(pads[0])
				.set(Property::Height, cx.st.css(slice.above));
			order.push(pads[0]);
		}
	}
	let tail = s.chunks.len().saturating_sub(1);
	let mut pending = bounds.is_some() && s.first_paint.is_some_and(|first| frames <= first);
	for index in s.mounted.clone().filter(|index| !range.contains(index)) {
		if let Some(chunk) = s.chunks.get_mut(index)
			&& let Some(view) = chunk.view.take()
		{
			chunk.measures = Some(view.measures());
			cx.ui.remove(view.root);
			cx.st.runs.hide(id, Some(chunk.start));
		}
	}
	s.mounted = range.clone();
	for index in range {
		let top = s.extents.top(index);
		let local = requested.map(|(lo, hi)| (lo - over - top).max(0.0)..(hi + over - top).max(0.0));
		let chunk = &mut s.chunks[index];
		let live = s.stream && index == tail;
		// A fence the stream has moved on from is complete: drawn again, its
		// shell code offers Run ([`run::decorate`]).
		if chunk.live != live && (chunk.src.contains("```") || chunk.src.contains("~~~")) {
			chunk.dirty = true;
		}
		if chunk.view.is_none() {
			chunk.view = Some(mount_view(cx.ui, el, Content {
				source:      &chunk.src,
				streaming:   live,
				marks:       Rc::clone(&s.marks),
				definitions: Rc::clone(&s.defs),
				state:       Rc::downgrade(cx.rc),
				window:      local.clone(),
				measures:    chunk.measures.take(),
			}));
			chunk.dirty = false;
			chunk.live = live;
		}
		let view = chunk.view.as_mut().expect("a selected chunk is mounted");
		if chunk.dirty {
			view.set_streaming(live);
			view.set_definitions(Rc::clone(&s.defs));
			view.set_source(cx.ui, &chunk.src);
			chunk.dirty = false;
			chunk.live = live;
		}
		if let Some(byte) = s
			.hit
			.filter(|&byte| byte >= chunk.start && byte < chunk.start + chunk.src.len())
		{
			let height = cx.ui.viewport[1];
			view.reveal_source(cx.ui, byte - chunk.start, height);
		} else {
			view.set_window(cx.ui, local);
		}
		cx.ui.toggle_class(view.root, "streaming", live);
		pending |= view.window_pending();
		order.push(view.root);
		let fences = view.take_fences();
		if !fences.is_empty() {
			run::decorate(cx, id, chunk.start, live, fences);
		}
	}
	if let Some(slice) = &selected {
		if slice.below > 0.0 {
			cx.ui
				.style(pads[1])
				.set(Property::Height, cx.st.css(slice.below));
			order.push(pads[1]);
		}
	}
	crate::view::place(cx.ui, el, &order);
	pending
}

/// Records the mounted chunks as laid out; true when an extent moved.
///
/// A view standing in estimates for part of its content is not as tall as
/// the content: its height is only an estimate for a chunk never laid out
/// whole, or the chunk's extent would depend on which of its rows are
/// mounted.
pub fn measure<A: HasUi>(cx: &mut Cx<'_, A>, m: &mut Mounted) -> bool {
	let Some(s) = m
		.state
		.as_mut()
		.and_then(|state| state.downcast_mut::<MdState<A>>())
	else {
		return false;
	};
	let mut moved = false;
	for index in s.mounted.clone() {
		let Some(view) = s.chunks.get(index).and_then(|chunk| chunk.view.as_ref()) else {
			continue;
		};
		if !cx.ui.contains(view.root) || !cx.ui.node(view.root).layout.has_box {
			continue;
		}
		let px = cx.ui.box_size(view.root)[1];
		if view.exact() {
			moved |= s.extents.record_at(index, px, 0.0);
		} else if !s.extents.measured(index) {
			moved |= s.extents.set_estimate_at(index, px);
		}
	}
	moved
}

/// Measures mounted chunk extents and refills the finite window after layout.
///
/// Run output panels fit first: one that moved has the node (and `main`)
/// measure again once that is laid out.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	if run::fit(cx, node.id()) {
		cx.st.refit.push(node.id().to_owned());
		cx.st.refit.push(String::from("main"));
	}
	measure(cx, m);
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
	let byte = query
		.find_in(Props(node.props()).str("text")?)
		.nth(nth)?
		.start;
	m.state::<MdState<A>>().hit = Some(byte);
	render(cx, node, m, Pass { first: false, props: false });
	let state = m.get::<MdState<A>>()?;
	let chunk = state
		.chunks
		.iter()
		.find(|chunk| byte >= chunk.start && byte < chunk.start + chunk.src.len())?;
	let view = chunk.view.as_ref()?;
	let local = byte - chunk.start;
	let (range, target) = view
		.source_row(local)
		.unwrap_or_else(|| (view.visible_source(), view.root));
	let skipped = query
		.find_in(&state.source[..chunk.start + range.start])
		.count();
	Some((target, nth.saturating_sub(skipped)))
}

/// Releases find-only chunk materialization.
pub(crate) fn clear_hit<A: 'static>(m: &mut Mounted) {
	if let Some(state) = m
		.state
		.as_mut()
		.and_then(|state| state.downcast_mut::<MdState<A>>())
	{
		state.hit = None;
	}
}

/// Releases retained spacers that may not be attached to the Markdown node,
/// and keeps what node `id` (still in the document) measured for its next
/// mount ([`Kept`]).
pub fn unmount<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: Option<&str>, m: &mut Mounted) {
	let Some(s) = m
		.state
		.as_mut()
		.and_then(|state| state.downcast_mut::<MdState<A>>())
	else {
		return;
	};
	for pad in s.pads.into_iter().flatten() {
		if ui.contains(pad) {
			ui.remove(pad);
		}
	}
	if let Some(id) = id {
		st.runs.hide(id, None);
		let chunks = s
			.chunks
			.drain(..)
			.map(|chunk| {
				let measures = chunk
					.view
					.as_ref()
					.map(MarkdownHandle::measures)
					.or(chunk.measures);
				(chunk.src, chunk.start, measures)
			})
			.collect();
		let extents = std::mem::take(&mut s.extents);
		st.retained
			.insert(id.to_owned(), Retained::Md(Kept { extents, chunks }));
	}
}

/// The markdown of the block (top-level chunk) of drawn `md` node `m` that
/// element `el` is in, with the mermaid or SVG figure, table and formula
/// (kit's `data-tex`) `el` is in; `None` when `el` is in none of them.
pub fn block_of<A: 'static>(ui: &Ui<A>, m: &Mounted, el: NodeId) -> Option<MarkdownAt> {
	let inside = |root: NodeId| ui.inclusive_ancestors(el).any(|n| n == root);
	let state = m.get::<MdState<A>>()?;
	let chunk = state
		.chunks
		.iter()
		.find(|c| c.view.as_ref().is_some_and(|view| inside(view.root)))?;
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
	let figure = stencil_kit::figure::source_at(ui, el)
		.zip(stencil_kit::figure::palette_at(ui, el))
		.filter(|_| inside(view.root));
	Some(MarkdownAt { markdown: chunk.src.trim_end().to_owned(), diagram, figure, table, tex })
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
	let index = ui
		.attr(table, "data-md-table")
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

/// Whether `text` may hold a path [`pathlink::names_file`] takes: one has an
/// extension and a separator or a position. Spares reading the characters
/// of prose that has neither.
fn may_name_file(text: &str) -> bool {
	text.contains('.') && text.contains(['/', '\\', ':', '#', '(', '"'])
}

/// `spans` (prose) with the file paths in their plain runs
/// ([`pathlink::files`]) drawn as `path` spans linked to them.
fn with_files(spans: Vec<Span>) -> Vec<Span> {
	let plain = |s: &Span| s.s.is_empty() && s.fx.is_empty() && s.href.is_none();
	if !spans.iter().any(|s| plain(s) && may_name_file(&s.t)) {
		return spans;
	}
	let mut out = Vec::with_capacity(spans.len() + 2);
	for span in spans {
		if !plain(&span) || !may_name_file(&span.t) {
			out.push(span);
			continue;
		}
		let chars: Vec<char> = span.t.chars().collect();
		let files = pathlink::files(&chars);
		if files.is_empty() {
			out.push(span);
			continue;
		}
		let mut at = 0;
		for found in files {
			if found.span.start > at {
				out.push(Span { t: chars[at..found.span.start].iter().collect(), ..Span::default() });
			}
			at = found.span.end;
			out.push(file_span(&chars, &found));
		}
		if at < chars.len() {
			out.push(Span { t: chars[at..].iter().collect(), ..Span::default() });
		}
	}
	out
}

/// The `path` span a code span is when it is a file path as a whole.
fn code_file(code: &str) -> Option<Span> {
	if !may_name_file(code) {
		return None;
	}
	let chars: Vec<char> = code.chars().collect();
	let found = pathlink::whole(&chars).filter(|found| pathlink::names_file(&chars, found))?;
	Some(file_span(&chars, &found))
}

/// The path `found` in `chars` as written, a `path` span linked to it.
///
/// The link is the path (`%` and `#` escaped, as a link target's path is
/// `%XX`-decoded) and its position as a fragment: `#L12`, `#L12C4` or
/// `#L10-L20`, which the host opens at that line.
fn file_span(chars: &[char], found: &Found) -> Span {
	let mut href = String::with_capacity(found.path.len() + 12);
	for &c in &chars[found.path.clone()] {
		match c {
			'%' => href.push_str("%25"),
			'#' => href.push_str("%23"),
			c => href.push(c),
		}
	}
	if let Some(line) = found.line {
		let _ = write!(href, "#L{line}");
		if let Some(col) = found.col {
			let _ = write!(href, "C{col}");
		} else if let Some(end) = found.end {
			let _ = write!(href, "-L{end}");
		}
	}
	Span {
		t:    chars[found.span.clone()].iter().collect(),
		s:    String::from("path"),
		fx:   String::new(),
		href: Some(href),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// What prose draws as: plain text as written, a file as `[text →
	/// href]`.
	fn drawn(prose: &str) -> String {
		with_files(vec![Span::plain(prose)])
			.iter()
			.map(|s| match &s.href {
				Some(href) => format!("[{} → {href}]", s.t),
				None => s.t.clone(),
			})
			.collect()
	}

	#[test]
	fn prose_paths_link_to_their_file_and_line() {
		assert_eq!(
			drawn("See crates/x/y.rs:10-20, src/a.ts#L4 and ./b.md:3:7."),
			"See [crates/x/y.rs:10-20 → crates/x/y.rs#L10-L20], [src/a.ts#L4 → src/a.ts#L4] and \
			 [./b.md:3:7 → ./b.md#L3C7]."
		);
		// `%` and `#` in a path are escaped in the link, not read as a position.
		assert_eq!(drawn("open a/100%.md now"), "open [a/100%.md → a/100%25.md] now");
		// Words that are not files stay as written.
		for not in ["call ui.now or app.render", "and/or TCP/IP", "https://x.io/a.html", "v1.2/3"] {
			assert_eq!(drawn(not), not);
		}
	}

	#[test]
	fn a_code_span_links_only_when_it_is_a_file_path() {
		let href = |code: &str| code_file(code).and_then(|s| s.href);
		assert_eq!(href("src/lib.rs:30-34").as_deref(), Some("src/lib.rs#L30-L34"));
		assert_eq!(href("app/(auth)/page.tsx:4").as_deref(), Some("app/(auth)/page.tsx#L4"));
		assert_eq!(href("a#b/c.rs").as_deref(), Some("a%23b/c.rs"));
		for not in ["cargo test", "ui.now", "Vec::new", "src/*.rs", "crates/app"] {
			assert_eq!(href(not), None, "{not:?}");
		}
	}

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
