//! The rendered document: chunk DOM (built through kit's one Markdown
//! builder with a source-map sink), the virtualized window of mounted
//! chunks, inline code views, empty blocks, and the mapping between source
//! offsets and screen positions.

use std::{ops::Range, rc::Rc};

use stencil_kit::{
	highlight::{Fill, Grammar},
	markdown::{Builder, CodeBlock, Hooks, Images, Sink, TaskToggle},
};
use stencil_markdown::{Block, BlockKind, BlockSpan, RunKind, SourceMap, parse_mapped};
use stencil_ui::{NodeId, Tag, TextPos, Ui, css::Property as P, gfx};

use super::{
	MarkdownEditor, OVERSCAN_PX, Shared, VIRTUAL_MIN,
	chunks::{Chunks, Replaced},
	ops::{self, Ctx},
};
use crate::{
	CodeView, Document, EditorHost,
	code::{Layout, WrapMode},
};

/// A mounted chunk's DOM and what its build recorded.
pub struct Dom {
	/// `section.mde-chunk`.
	pub section:    NodeId,
	/// `(node, run, at)` per drawn run (the builder's sink).
	pub runs:       Vec<(NodeId, u32, u32)>,
	/// `(element, block)` per block.
	pub blocks:     Vec<(NodeId, u32)>,
	/// Empty blocks: (chunk-local offset, element).
	pub gaps:       Vec<(usize, NodeId)>,
	/// Images waiting for the host.
	pub images:     Images,
	/// Code highlights (none: code blocks are inline code views).
	pub highlights: Vec<Fill>,
	/// The chunk's parse the DOM was built from.
	pub map:        Rc<SourceMap>,
}

/// An inline code view over a fence body.
pub struct InlineCode {
	/// Its slot (≥ 1).
	pub slot:     u32,
	/// The view.
	pub view:     CodeView,
	/// The fence body (document offsets), mapped through edits.
	pub body:     Range<usize>,
	/// The language chip's text (the info string's first word).
	pub lang:     String,
	/// Whether it is in the document (parked views are detached).
	pub attached: bool,
	/// `div.mde-code`, the host it sits in.
	pub host:     Option<NodeId>,
}

/// A code block a build asked a view for.
pub struct FreshCode {
	/// Its host element.
	host: NodeId,
	/// The fence body (document offsets).
	body: Range<usize>,
	/// Its language.
	lang: String,
	/// It is the document's front matter (YAML, no language chip).
	meta: bool,
}

/// The builder's hooks for block `id`'s editor.
pub fn hooks<A: EditorHost>(
	id: u64,
	shared: &Rc<std::cell::RefCell<Shared>>,
	editable: bool,
) -> Hooks<A> {
	let images = Rc::clone(shared);
	let codes = Rc::clone(shared);
	Hooks {
		on_image: Some(Rc::new(move |_ui: &mut Ui<A>, src: &str| images.borrow_mut().picture(src))),
		on_task: editable.then(|| {
			Rc::new(move |app: &mut A, t: TaskToggle| super::input::task(app, id, t))
				as stencil_kit::markdown::OnTask<A>
		}),
		on_open: A::VIEWS_DIAGRAMS.then(|| {
			Rc::new(move |app: &mut A, _: usize, source: &str, _: NodeId| app.view_diagram(id, source))
				as stencil_kit::markdown::OnOpen<A>
		}),
		on_code: Some(Rc::new(move |ui: &mut Ui<A>, block: &CodeBlock<'_>, parent: NodeId| {
			let b = block.block?;
			let host = ui.create(Tag::Div);
			ui.add_class(host, "mde-code");
			ui.append(parent, host);
			codes.borrow_mut().codes.push((b, host));
			Some(host)
		})),
		..Hooks::default()
	}
}

/// A leaf's or hollow block's kind name (status summary, block menu).
pub fn kind_name(ctx: &Ctx, block: u32) -> &'static str {
	let b = ctx.block(block);
	let parent = (b.parent != BlockSpan::ROOT).then(|| &ctx.block(b.parent).kind);
	match &b.kind {
		BlockKind::ListItem { task: Some(_), .. } => "To-do",
		BlockKind::ListItem { .. } => "List item",
		BlockKind::Quote => "Quote",
		BlockKind::Heading { level: 1, .. } => "Heading 1",
		BlockKind::Heading { level: 2, .. } => "Heading 2",
		BlockKind::Heading { level: 3, .. } => "Heading 3",
		BlockKind::Heading { .. } => "Heading",
		BlockKind::Paragraph => match parent {
			Some(BlockKind::ListItem { task: Some(_), .. }) => "To-do",
			Some(BlockKind::ListItem { .. }) => "List item",
			Some(BlockKind::Quote) => "Quote",
			Some(BlockKind::Callout) => "Callout",
			_ => "Text",
		},
		BlockKind::Code { .. } => "Code",
		BlockKind::Table { .. } => "Table",
		BlockKind::Math => "Math",
		BlockKind::Mermaid => "Diagram",
		BlockKind::Html => "HTML",
		BlockKind::Rule => "Divider",
		_ => "Text",
	}
}

/// The document offset of the heading whose slug is `slug`.
pub fn find_heading(chunks: &Chunks, slug: &str) -> Option<usize> {
	for i in 0..chunks.list.len() {
		let range = chunks.list[i].range();
		let src = &chunks.src[range.clone()];
		if !src.contains('#') && !src.contains("\n==") && !src.contains("\n--") {
			continue;
		}
		let text = super::chunks::parsed_text(src, range.start);
		let (doc, map) = parse_mapped(&text, &super::ops::PARSE, &chunks.defs);
		let mut ids = Vec::new();
		collect_headings(&doc.blocks, &mut ids);
		let spans = map
			.blocks
			.iter()
			.filter(|b| matches!(b.kind, BlockKind::Heading { .. }));
		for (id, span) in ids.into_iter().zip(spans) {
			if id == slug {
				return Some(range.start + span.span.start as usize);
			}
		}
	}
	None
}

/// Heading slugs in pre-order.
fn collect_headings(blocks: &[Block], out: &mut Vec<String>) {
	for b in blocks {
		match b {
			Block::Heading { id, .. } => out.push(id.clone()),
			Block::List { items, .. } => {
				for item in items {
					collect_headings(&item.blocks, out);
				}
			},
			Block::Quote(inner) | Block::Callout { blocks: inner, .. } => collect_headings(inner, out),
			_ => {},
		}
	}
}

impl MarkdownEditor {
	/// Invalidates what an update replaced (their DOM goes; the window
	/// rebuilds them), keeping the DOM of a chunk whose only change was
	/// inside a code block (its inline view shows it).
	pub(super) fn replaced<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		replaced: Option<Replaced>,
		defs: bool,
		code_only: bool,
	) {
		let Some(r) = replaced else {
			return;
		};
		if code_only && r.removed.len() == 1 && r.new.len() == 1 {
			let old = r.removed[0];
			if let Some(dom) = self.doms.remove(&old) {
				let c = &mut self.chunks.list[r.new.start];
				c.stale = false;
				self.doms.insert(c.key, dom);
				let map = self.chunks.map(r.new.start);
				if let Some(dom) = self.doms.get_mut(&self.chunks.list[r.new.start].key) {
					dom.map = map;
				}
				return;
			}
		}
		for key in &r.removed {
			if let Some(dom) = self.doms.remove(key) {
				self.drop_dom(ui, dom);
			}
		}
		if defs {
			// Chunks whose references resolve differently rebuild.
			let stale: Vec<u64> = self
				.chunks
				.list
				.iter()
				.filter(|c| c.stale)
				.map(|c| c.key)
				.collect();
			for key in stale {
				if let Some(dom) = self.doms.remove(&key) {
					self.drop_dom(ui, dom);
				}
			}
		}
		self.dirty = true;
	}

	/// Removes a chunk's DOM, parking its code views.
	fn drop_dom<A: 'static>(&mut self, ui: &mut Ui<A>, dom: Dom) {
		for code in &mut self.codes {
			if let Some(host) = code.host
				&& ui.contains(host)
				&& is_inside(ui, host, dom.section)
			{
				ui.detach(code.view.root());
				code.attached = false;
				code.host = None;
			}
		}
		ui.remove(dom.section);
	}

	/// Detaches every inline code view (a reset).
	pub(super) fn park_codes<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for code in &mut self.codes {
			if ui.contains(code.view.root()) {
				ui.detach(code.view.root());
			}
			code.attached = false;
			code.host = None;
		}
	}

	/// Attaches an inline code view to every code block built since the
	/// last call: a parked view of the same body first (it keeps its
	/// highlighting), else any parked one, else a new one.
	pub(super) fn sync_codes<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let fresh = std::mem::take(&mut self.fresh_codes);
		for f in fresh {
			if !ui.contains(f.host) {
				continue;
			}
			let k = self
				.codes
				.iter()
				.position(|c| !c.attached && c.body.start == f.body.start)
				.or_else(|| self.codes.iter().position(|c| !c.attached));
			let k = if let Some(k) = k {
				ui.append(f.host, self.codes[k].view.root());
				k
			} else {
				let slot = self.next_slot;
				self.next_slot += 1;
				let mut view = CodeView::mount(ui, f.host, self.id, slot, Layout::Inline);
				view.set_cursor(ui, self.cursor);
				let ime = ui.ime(self.root);
				ui.set_ime(view.root(), ime);
				self.codes.push(InlineCode {
					slot,
					view,
					body: f.body.clone(),
					lang: String::new(),
					attached: false,
					host: None,
				});
				self.codes.len() - 1
			};
			let code = &mut self.codes[k];
			code.attached = true;
			code.host = Some(f.host);
			code.body = f.body.clone();
			if code.lang != f.lang {
				code.view.set_grammar(doc, Grammar::Name(f.lang.clone()));
				code.lang.clone_from(&f.lang);
			}
			code.view.set_range(ui, doc, f.body);
			// Properties wrap, long values hanging under their value column
			// (a narrow block never clips them); code keeps its lines.
			code.view.set_hang(ui, doc, f.meta);
			code.view.set_wrap(
				ui,
				doc,
				if f.meta {
					WrapMode::Whitespace
				} else {
					WrapMode::Never
				},
			);
			code.view.show(ui, doc);
			if !f.meta {
				super::menus::lang_chip(ui, f.host, self.id, code.slot, &code.lang, self.editable);
			}
		}
		// Parked views beyond a few spares go.
		let mut spare = 0;
		self.codes.retain(|c| {
			if c.attached {
				return true;
			}
			spare += 1;
			spare <= 4
		});
	}

	/// Builds chunk `i`'s DOM before `before`.
	fn build<A: EditorHost>(&mut self, ui: &mut Ui<A>, i: usize, before: NodeId) {
		let _span = tracing::trace_span!("md_mount_chunk", chunk = i).entered();
		let key = self.chunks.list[i].key;
		let mut highlights = Vec::new();
		if let Some(mut old) = self.doms.remove(&key) {
			highlights = std::mem::take(&mut old.highlights);
			self.drop_dom(ui, old);
		}
		let range = self.chunks.list[i].range();
		let section = ui.create(Tag::Section);
		ui.add_class(section, "mde-chunk");
		ui.insert_before(self.col, section, Some(before));
		let hooks = hooks::<A>(self.id, &self.shared, self.editable);
		self.shared.borrow_mut().codes.clear();
		let mut runs = Vec::new();
		let mut blocks = Vec::new();
		let (built, map) = {
			let src = &self.chunks.src[range.clone()];
			let text = super::chunks::parsed_text(src, range.start);
			let (doc, map) = parse_mapped(&text, &super::ops::PARSE, &self.chunks.defs);
			let built = Builder::new(ui, &hooks, &mut highlights)
				.sink(Sink { src, map: &map, runs: &mut runs, blocks: &mut blocks })
				.build(section, &doc);
			(built, Rc::new(map))
		};
		self.rebuilt += 1;
		// Empty blocks (runs of blank lines) show as empty paragraphs.
		let mut gaps = Vec::new();
		{
			let src = &self.chunks.src[range.clone()];
			let ctx = Ctx {
				src,
				map: &map,
				base: range.start,
				len: self.chunks.src.len(),
				style: &self.chunks.style,
				defs: &self.chunks.defs,
			};
			// Hollow list items and quotes hold a line for the caret.
			for &(el, b) in &blocks {
				if ops::is_hollow(&ctx, b) {
					ui.add_class(el, "mde-hollow");
				}
			}
			for g in ops::gaps(&ctx) {
				let el = ui.create(Tag::P);
				ui.add_class(el, "mde-gap");
				if self.chunks.src.is_empty() {
					ui.add_class(el, "mde-empty");
					let hint = ui.create(Tag::Span);
					ui.add_class(hint, "mde-hint");
					ui.set_attr(hint, "aria-hidden", "true");
					ui.append_text(hint, "Type / for blocks");
					ui.append(el, hint);
				}
				// Before the first top-level block starting after it, so a
				// run of gaps keeps its source order; else at the end.
				let next = blocks
					.iter()
					.filter(|(_, b)| {
						let s = &map.blocks[*b as usize];
						s.parent == BlockSpan::ROOT && s.span.start as usize > g
					})
					.min_by_key(|(_, b)| map.blocks[*b as usize].span.start)
					.and_then(|&(el, _)| child_under(ui, section, el));
				ui.insert_before(section, el, next);
				gaps.push((g, el));
			}
			// So do the empty lines inside list items, quotes and callouts:
			// in the block's content, before its first block below the line.
			// A zero-width space gives each a line box, so an item's marker
			// stays on its empty marker line above the blocks it holds.
			for (g, owner) in ops::empty_lines(&ctx) {
				let Some(&(host, _)) = blocks.iter().find(|b| b.1 == owner) else {
					continue;
				};
				let content = match map.blocks[owner as usize].kind {
					BlockKind::ListItem { .. } => Some("li-t"),
					BlockKind::Callout => Some("co-body"),
					_ => None,
				};
				let body = match content {
					Some(class) => {
						let Some(body) = ui
							.children(host)
							.iter()
							.copied()
							.find(|&n| ui.has_class(n, class))
						else {
							continue;
						};
						body
					},
					None => host,
				};
				let el = ui.create(Tag::P);
				ui.add_class(el, "mde-gap");
				ui.append_text(el, "\u{200b}");
				let next = blocks
					.iter()
					.find(|&&(e, b)| {
						let s = &map.blocks[b as usize];
						s.parent == owner && s.span.start as usize > g && ui.parent(e) == Some(body)
					})
					.map(|&(e, _)| e);
				ui.insert_before(body, el, next);
				gaps.push((g, el));
			}
		}
		// Code blocks get inline code views (attached by `sync_codes`).
		let codes = std::mem::take(&mut self.shared.borrow_mut().codes);
		for (b, host) in codes {
			if let BlockKind::Code { open, body, info } = &map.blocks[b as usize].kind {
				// Only the front matter parses as a code block opened by `---`.
				let meta = range.start == 0 && open.start == 0 && self.chunks.src.starts_with("---");
				let lang = if meta {
					String::from("yaml")
				} else {
					self.chunks.src[range.start + info.start as usize..range.start + info.end as usize]
						.split_whitespace()
						.next()
						.unwrap_or("")
						.to_owned()
				};
				if meta {
					ui.add_class(host, "mde-meta");
					ui.set_attr(host, "aria-label", "Front matter");
				}
				self.fresh_codes.push(FreshCode {
					host,
					body: range.start + body.start as usize..range.start + body.end as usize,
					lang,
					meta,
				});
			}
		}
		// Ask the host for images it has not seen.
		let requests = std::mem::take(&mut self.shared.borrow_mut().requests);
		if !requests.is_empty() {
			let id = self.id;
			ui.after(0.0, move |app: &mut A| {
				for path in requests {
					app.asset(id, &path);
				}
			});
		}
		self.mark_picked(ui, &blocks, &map, range.start);
		self.chunks.list[i].map = Some(Rc::clone(&map));
		self.chunks.list[i].stale = false;
		self.doms.insert(key, Dom {
			section,
			runs,
			blocks,
			gaps,
			images: built.images,
			highlights,
			map,
		});
	}

	/// Toggles the block-selection class on picked units of a fresh build.
	fn mark_picked<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		blocks: &[(NodeId, u32)],
		map: &SourceMap,
		base: usize,
	) {
		for &(el, b) in blocks {
			let span = &map.blocks[b as usize].span;
			let r = base + span.start as usize..base + span.end as usize;
			let on = self
				.picked
				.iter()
				.any(|p| p.start <= r.start && r.end <= p.end);
			ui.toggle_class(el, "mde-picked", on);
		}
	}

	/// Re-marks block selection in every mounted chunk.
	pub(super) fn remark_picked<A: 'static>(&self, ui: &mut Ui<A>) {
		for (key, dom) in &self.doms {
			let Some(c) = self.chunks.list.iter().find(|c| c.key == *key) else {
				continue;
			};
			self.mark_picked(ui, &dom.blocks, &dom.map, c.start);
		}
	}

	/// The column's effective CSS `zoom`. The chunks' heights and the
	/// spacers are the column's CSS px; rects, offsets and scroll offsets
	/// are window px, those times the zoom.
	pub(super) fn zoom<A: 'static>(&self, ui: &Ui<A>) -> f64 {
		f64::from(ui.node(self.col).style.computed.zoom())
	}

	/// The window-px y of the chunk list's origin below the scroller's box:
	/// the column's offset plus its top padding (the top spacer is the
	/// column's first child). Chunk heights and the spacers are measured
	/// from there, so `scroll - origin` is the viewport's top in their
	/// coordinate (the column's CSS px once over the zoom). Reading it from
	/// the DOM keeps it exact when the padding differs (the `PiP` glance's
	/// 16px) and over a zoom.
	fn origin<A: 'static>(&self, ui: &Ui<A>) -> f64 {
		f64::from(ui.offset_in(self.top, self.root)[1])
	}

	/// The document y of the viewport's top, and the viewport height (the
	/// column's CSS px).
	fn viewport<A: 'static>(&self, ui: &Ui<A>) -> (f64, f64) {
		let z = self.zoom(ui);
		let scroll = f64::from(ui.node(self.root).scroll[1]);
		((scroll - self.origin(ui)) / z, f64::from(ui.box_size(self.root)[1]) / z)
	}

	/// Keeps the mounted window (see the module docs of the editor):
	/// mounts what is near the viewport, unmounts the rest, sizes the
	/// spacers, measures, and holds the scroll anchor still.
	pub(super) fn update_window<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let n = self.chunks.list.len();
		let _span = tracing::trace_span!("md_window", chunks = n).entered();
		// An empty document is one empty block.
		if n == 0 {
			if self.empty.is_none() {
				let el = ui.create(Tag::P);
				ui.add_class(el, "mde-gap");
				ui.add_class(el, "mde-empty");
				let hint = ui.create(Tag::Span);
				ui.add_class(hint, "mde-hint");
				ui.set_attr(hint, "aria-hidden", "true");
				ui.append_text(hint, "Type / for blocks");
				ui.append(el, hint);
				ui.insert_before(self.col, el, Some(self.bottom));
				self.empty = Some(el);
			}
			let gone: Vec<u64> = self.doms.keys().copied().collect();
			for key in gone {
				if let Some(dom) = self.doms.remove(&key) {
					self.drop_dom(ui, dom);
				}
			}
			self.mounted = 0..0;
			self.size_spacers(ui, &(0..0));
			return;
		}
		if let Some(el) = self.empty.take() {
			ui.remove(el);
		}
		let virtualize = n > VIRTUAL_MIN;
		// The anchor before anything moves: the mounted chunk at the top.
		let (top, height) = self.viewport(ui);
		if virtualize {
			self.anchor = self.anchor_at(ui, top);
		}
		let want = if virtualize {
			let (a, _) = self.chunks.at_y(top - OVERSCAN_PX);
			let (b, _) = self.chunks.at_y(top + height + OVERSCAN_PX);
			// Around the anchored chunk even when the estimates are off.
			let anchored = self
				.anchor
				.and_then(|(k, _)| self.chunks.list.iter().position(|c| c.key == k));
			let a = anchored.map_or(a, |k| a.min(k));
			let b = anchored.map_or(b, |k| b.max(k));
			a..(b + 1).min(n)
		} else {
			0..n
		};
		// Unmount what left the window.
		let keep: rustc_hash::FxHashSet<u64> = self.chunks.list[want.clone()]
			.iter()
			.map(|c| c.key)
			.collect();
		let gone: Vec<u64> = self
			.doms
			.keys()
			.copied()
			.filter(|k| !keep.contains(k))
			.collect();
		for key in gone {
			if let Some(dom) = self.doms.remove(&key) {
				self.drop_dom(ui, dom);
			}
		}
		// Mount (or rebuild) what is in it, in order, back to front so each
		// goes before the next.
		let mut next = self.bottom;
		for i in want.clone().rev() {
			let c = &self.chunks.list[i];
			let key = c.key;
			match self.doms.get(&key) {
				Some(dom) if !c.stale => {
					// Keep order: a surviving section must precede `next`.
					if next_sibling(ui, self.col, dom.section) != Some(next) {
						ui.insert_before(self.col, dom.section, Some(next));
					}
					next = dom.section;
				},
				_ => {
					self.build(ui, i, next);
					next = self.doms[&key].section;
				},
			}
		}
		self.mounted = want.clone();
		self.sync_codes(ui, doc);
		self.size_spacers(ui, &want);
		if !virtualize {
			return;
		}
		// Measure the mounted chunks: the gap from one section to the next
		// (collapsed margins included).
		ui.flush();
		#[expect(clippy::cast_possible_truncation, reason = "a zoom")]
		let z = self.zoom(ui) as f32;
		let mut changed = false;
		for i in want.clone() {
			let key = self.chunks.list[i].key;
			let top_i = ui.offset_in(self.doms[&key].section, self.col)[1];
			let next = if i + 1 < want.end {
				self.doms[&self.chunks.list[i + 1].key].section
			} else {
				self.bottom
			};
			let bottom_i = ui.offset_in(next, self.col)[1];
			changed |= self.chunks.measure(i, ((bottom_i - top_i) / z).max(0.0));
		}
		if changed {
			self.size_spacers(ui, &want);
			ui.flush();
		}
		// Hold the anchored chunk where it was.
		if let Some((key, px)) = self.anchor
			&& let Some(dom) = self.doms.get(&key)
		{
			let want_scroll = (f64::from(ui.offset_in(dom.section, self.root)[1]) + px * self.zoom(ui))
				.max(0.0) as f32;
			let now = ui.node(self.root).scroll;
			if (now[1] - want_scroll).abs() > 0.5 {
				ui.set_scroll(self.root, now[0], want_scroll);
			}
		}
	}

	/// The chunk at document y `top` and how far into it (the column's CSS
	/// px): from the DOM when it is mounted, else from the heights.
	fn anchor_at<A: 'static>(&mut self, ui: &Ui<A>, top: f64) -> Option<(u64, f64)> {
		let z = self.zoom(ui);
		let origin = self.origin(ui);
		for i in self.mounted.clone() {
			let Some(c) = self.chunks.list.get(i) else {
				break;
			};
			let Some(dom) = self.doms.get(&c.key) else {
				continue;
			};
			let y = (f64::from(ui.offset_in(dom.section, self.root)[1]) - origin) / z;
			let h = f64::from(c.height);
			if y <= top && top < y + h {
				return Some((c.key, top - y));
			}
		}
		if self.chunks.list.is_empty() {
			return None;
		}
		let (i, dy) = self.chunks.at_y(top);
		Some((self.chunks.list[i].key, dy))
	}

	/// Sizes the spacers for window `want`.
	fn size_spacers<A: 'static>(&mut self, ui: &mut Ui<A>, want: &Range<usize>) {
		let above = self.chunks.y_of(want.start);
		let below = self.chunks.total() - self.chunks.y_of(want.end);
		ui.style(self.top).set(P::Height, above.round());
		ui.style(self.bottom).set(P::Height, below.max(0.0).round());
	}

	/// The chunk-local context of chunk `i` (its cached parse).
	fn ctx_of(&mut self, i: usize) -> (Rc<SourceMap>, usize, Range<usize>) {
		let map = self.chunks.map(i);
		let c = &self.chunks.list[i];
		(map, c.start, c.range())
	}

	/// The DOM text position of document offset `at` (a caret stop), if its
	/// chunk is mounted and it is drawn by text.
	fn text_pos<A: 'static>(&self, ui: &Ui<A>, at: usize) -> Option<Placed> {
		if self.chunks.list.is_empty() {
			return self.empty.map(|e| Placed::Element(e, false));
		}
		let i = self.chunks.index_of(at);
		let c = self.chunks.list.get(i)?;
		let dom = self.doms.get(&c.key)?;
		let local = at - c.start;
		if let Some(&(_, el)) = dom.gaps.iter().find(|g| g.0 == local) {
			return Some(Placed::Element(el, false));
		}
		let src = &self.chunks.src[c.range()];
		let map = &dom.map;
		let ctx = Ctx {
			src,
			map,
			base: c.start,
			len: self.chunks.src.len(),
			style: &self.chunks.style,
			defs: &self.chunks.defs,
		};
		let Some(leaf) = ctx.leaf_at(local) else {
			// An empty list item, quote or callout: its element (an empty
			// to-do: after its box).
			let item = ops::hollow_at(&ctx, local)?;
			let el = dom.blocks.iter().find(|b| b.1 == item)?.0;
			let kids = ui.children(el);
			let cb = kids.iter().copied().find(|&n| ui.has_class(n, "cb"));
			// An empty callout: at its body's start, beside its icon.
			let body = kids.iter().copied().find(|&n| ui.has_class(n, "co-body"));
			return Some(match (cb, body) {
				(Some(cb), _) => Placed::Element(cb, true),
				(None, Some(body)) => Placed::Element(body, false),
				(None, None) => Placed::Element(el, false),
			});
		};
		let local = match in_cell(ui, &ctx, dom, leaf, local) {
			Ok(local) => local,
			Err(p) => return Some(p),
		};
		let has_stop = map.runs[map.blocks[leaf as usize].runs.start as usize
			..map.blocks[leaf as usize].runs.end as usize]
			.iter()
			.any(stencil_markdown::Run::is_stop);
		if !has_stop {
			return dom
				.blocks
				.iter()
				.find(|b| b.1 == leaf)
				.map(|b| Placed::Element(b.0, false));
		}
		let pos = map.locate(src, u32::try_from(local).ok()?)?;
		let k = dom.runs.partition_point(|r| r.1 < pos.run);
		let &(node, run, at0) = dom.runs.get(k).filter(|r| r.1 == pos.run)?;
		let r = &map.runs[run as usize];
		match r.kind {
			RunKind::Atom(_) => Some(Placed::Element(node, pos.at > 0)),
			RunKind::Break => Some(Placed::Element(node, false)),
			_ => Some(Placed::Text(TextPos::new(node, (at0 + pos.at) as usize))),
		}
	}

	/// The text node and byte drawing document offset `at`, if text does.
	pub(super) fn text_node_at<A: 'static>(&self, ui: &Ui<A>, at: usize) -> Option<(NodeId, usize)> {
		match self.text_pos(ui, at)? {
			Placed::Text(tp) => Some((tp.node, tp.offset)),
			Placed::Element(..) => None,
		}
	}

	/// The caret rect of document offset `at` (viewport px), if mounted.
	pub(super) fn caret_rect<A: 'static>(&self, ui: &mut Ui<A>, at: usize) -> Option<gfx::Rect> {
		match self.text_pos(ui, at)? {
			Placed::Text(tp) => {
				ui.flush();
				ui.caret_rect(tp)
			},
			Placed::Element(el, after) => {
				let r = ui.rect(el);
				let h = line_height(ui, el).min(r.h.max(1.0));
				let x = if after { r.x + r.w } else { r.x };
				Some(gfx::Rect::new(x, r.y, 0.0, h))
			},
		}
	}

	/// The selection's rects (viewport px) in mounted chunks.
	pub(super) fn selection_rects<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		range: Range<usize>,
		out: &mut Vec<gfx::Rect>,
	) {
		if range.is_empty() {
			return;
		}
		ui.flush();
		for c in &self.chunks.list[self.mounted.start.min(self.chunks.list.len())
			..self.mounted.end.min(self.chunks.list.len())]
		{
			let (s, e) = (c.start, c.start + c.len);
			if e <= range.start || s >= range.end {
				continue;
			}
			let Some(dom) = self.doms.get(&c.key) else {
				continue;
			};
			let (a, b) = (range.start.max(s) - s, range.end.min(e) - s);
			for &(g, el) in &dom.gaps {
				if a <= g && g < b {
					let r = ui.rect(el);
					out.push(gfx::Rect::new(r.x, r.y, 6.0, r.h));
				}
			}
			let map = &dom.map;
			// Per text node: the covered part of the runs it draws.
			let mut k = 0;
			while k < dom.runs.len() {
				let (node, run, at0) = dom.runs[k];
				let r = &map.runs[run as usize];
				let (rs, re) = (r.src.start as usize, r.src.end as usize);
				if re <= a || rs >= b {
					k += 1;
					continue;
				}
				match r.kind {
					RunKind::Atom(_) | RunKind::Break => {
						if rs >= a && re <= b {
							out.push(ui.rect(node));
						}
						k += 1;
					},
					_ => {
						// Extend over the following runs of the same node.
						let from = at0 + visible_offset(r, a.max(rs) - rs);
						let mut to = at0 + visible_offset(r, b.min(re) - rs);
						let mut j = k + 1;
						while let Some(&(n2, run2, at2)) = dom.runs.get(j) {
							if n2 != node {
								break;
							}
							let r2 = &map.runs[run2 as usize];
							let (s2, e2) = (r2.src.start as usize, r2.src.end as usize);
							if s2 >= b {
								break;
							}
							to = at2 + visible_offset(r2, b.min(e2) - s2);
							j += 1;
						}
						for rect in ui
							.text_rects(TextPos::new(node, from as usize), TextPos::new(node, to as usize))
						{
							out.push(rect);
						}
						k = j;
					},
				}
			}
		}
	}

	/// The document offset under viewport point (`x`, `y`): the nearest
	/// caret stop in the text there; an atom's start.
	///
	/// The point resolves in the leaf block on its line — the smallest one
	/// whose box spans `y` (a nested item inside its parent's), else the
	/// vertically nearest — clamped into that block. A pointer past a
	/// line's end, beside the column or between blocks lands on that line,
	/// never in a block whose box merely reaches there.
	pub(super) fn offset_at<A: 'static>(&self, ui: &mut Ui<A>, x: f32, y: f32) -> Option<usize> {
		/// What the line at `y` belongs to.
		enum Line {
			/// A leaf block's box.
			Leaf(gfx::Rect),
			/// An empty block or hollow list item or quote (its stop's
			/// document offset).
			Gap(usize),
		}
		if self.chunks.list.is_empty() {
			return Some(0);
		}
		ui.flush();
		// (distance, height, line)
		let mut best: Option<(f32, f32, Line)> = None;
		let mut consider = |r: gfx::Rect, line: Line| {
			if r.w <= 0.0 || r.h <= 0.0 {
				return;
			}
			let d = if y < r.y {
				r.y - y
			} else if y > r.y + r.h {
				y - r.y - r.h
			} else {
				0.0
			};
			if best
				.as_ref()
				.is_none_or(|b| d < b.0 || (d == b.0 && r.h < b.1))
			{
				best = Some((d, r.h, line));
			}
		};
		for c in &self.chunks.list[self.mounted.start.min(self.chunks.list.len())
			..self.mounted.end.min(self.chunks.list.len())]
		{
			let Some(dom) = self.doms.get(&c.key) else {
				continue;
			};
			let ctx = Ctx {
				src:   &self.chunks.src[c.range()],
				map:   &dom.map,
				base:  c.start,
				len:   self.chunks.src.len(),
				style: &self.chunks.style,
				defs:  &self.chunks.defs,
			};
			for &(el, b) in &dom.blocks {
				if dom.map.blocks[b as usize].kind.is_leaf() {
					let r = ui.rect(el);
					consider(r, Line::Leaf(r));
				} else if ops::is_hollow(&ctx, b) {
					consider(ui.rect(el), Line::Gap(c.start + ops::hollow_stop(&ctx, b)));
				}
			}
			for &(g, el) in &dom.gaps {
				consider(ui.rect(el), Line::Gap(c.start + g));
			}
		}
		match best?.2 {
			Line::Gap(at) => Some(at),
			Line::Leaf(r) => {
				let px = x.clamp(r.x + 0.5, (r.x + r.w - 0.5).max(r.x + 0.5));
				let py = y.clamp(r.y + 0.5, (r.y + r.h - 0.5).max(r.y + 0.5));
				let tp = ui.text_position_at([px, py])?;
				self.source_of(ui, tp)
			},
		}
	}

	/// The document offset of DOM text position `tp`.
	pub(super) fn source_of<A: 'static>(&self, ui: &Ui<A>, tp: TextPos) -> Option<usize> {
		for c in &self.chunks.list[self.mounted.start.min(self.chunks.list.len())
			..self.mounted.end.min(self.chunks.list.len())]
		{
			let Some(dom) = self.doms.get(&c.key) else {
				continue;
			};
			if !is_inside(ui, tp.node, dom.section) {
				continue;
			}
			if let Some(&(g, _)) = dom
				.gaps
				.iter()
				.find(|g| g.1 == tp.node || is_inside(ui, tp.node, g.1))
			{
				return Some(c.start + g);
			}
			let src = &self.chunks.src[c.range()];
			let map = &dom.map;
			let at = u32::try_from(tp.offset).ok()?;
			if let Some(&(_, run, at0)) = dom
				.runs
				.iter()
				.filter(|r| r.0 == tp.node && r.2 <= at)
				.max_by_key(|r| r.2)
			{
				let pos = map.walk(src, run, at - at0);
				return Some(c.start + map.offset(pos) as usize);
			}
			// A node the sink does not know (a list marker, a label): the
			// block around it.
			let (_, b) = dom
				.blocks
				.iter()
				.rev()
				.find(|(el, _)| is_inside(ui, tp.node, *el))?;
			let ctx = Ctx {
				src,
				map,
				base: c.start,
				len: self.chunks.src.len(),
				style: &self.chunks.style,
				defs: &self.chunks.defs,
			};
			if ops::is_hollow(&ctx, *b) {
				return Some(c.start + ops::hollow_stop(&ctx, *b));
			}
			let leaf = (*b..u32::try_from(map.blocks.len()).ok()?)
				.find(|&l| map.blocks[l as usize].kind.is_leaf())?;
			return Some(c.start + ctx.first_stop(leaf));
		}
		None
	}

	/// The atom run drawn by element `el` (or an ancestor up to a chunk):
	/// its document range.
	pub(super) fn atom_of<A: 'static>(&self, ui: &Ui<A>, el: NodeId) -> Option<Range<usize>> {
		for c in &self.chunks.list[self.mounted.start.min(self.chunks.list.len())
			..self.mounted.end.min(self.chunks.list.len())]
		{
			let Some(dom) = self.doms.get(&c.key) else {
				continue;
			};
			if !is_inside(ui, el, dom.section) {
				continue;
			}
			for &(node, run, _) in &dom.runs {
				let r = &dom.map.runs[run as usize];
				if matches!(r.kind, RunKind::Atom(_)) && is_inside(ui, el, node) {
					return Some(c.start + r.src.start as usize..c.start + r.src.end as usize);
				}
			}
		}
		None
	}

	/// The handle units on screen: (element, document range, unit block
	/// is a list item), top-level blocks and list items of mounted chunks.
	pub(super) fn units<A: 'static>(
		&self,
		ui: &mut Ui<A>,
	) -> Vec<(NodeId, Range<usize>, gfx::Rect)> {
		let mut out = Vec::new();
		for c in &self.chunks.list[self.mounted.start.min(self.chunks.list.len())
			..self.mounted.end.min(self.chunks.list.len())]
		{
			let Some(dom) = self.doms.get(&c.key) else {
				continue;
			};
			for &(el, b) in &dom.blocks {
				let span = &dom.map.blocks[b as usize];
				let unit =
					span.parent == BlockSpan::ROOT || matches!(span.kind, BlockKind::ListItem { .. });
				if !unit || matches!(span.kind, BlockKind::List { .. }) {
					continue;
				}
				let range = c.start + span.span.start as usize..c.start + span.span.end as usize;
				let rect = ui.rect(el);
				out.push((el, range, rect));
			}
		}
		out
	}

	/// The top visible block: its start and its top's distance below the
	/// viewport's top.
	pub(super) fn top_block<A: 'static>(&mut self, ui: &mut Ui<A>) -> (usize, f32) {
		ui.flush();
		let top = ui.rect(self.root).y;
		let mut best: Option<(usize, f32)> = None;
		for (_, range, rect) in self.units(ui) {
			if rect.y + rect.h > top {
				best = Some((range.start, rect.y - top));
				break;
			}
		}
		match best {
			Some((at, y)) => (self.snap(at), y),
			None => (self.sel.head, 0.0),
		}
	}

	/// Scrolls so document offset `at` sits `y` px below the viewport's
	/// top (mounting its chunk first).
	pub(super) fn place<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		at: usize,
		y: f32,
	) {
		self.bring(ui, doc, at);
		let top = ui.rect(self.root).y;
		let Some(rect) = self.caret_rect(ui, at).or_else(|| self.block_rect(ui, at)) else {
			return;
		};
		let now = ui.node(self.root).scroll;
		let want = (now[1] + (rect.y - top) - y).max(0.0);
		ui.set_scroll(self.root, now[0], want);
		self.anchor = None;
		self.dirty = true;
	}

	/// Where a caret with no text position at `at` stands: the first line of
	/// the innermost block holding it, as a caret drawn at an element is
	/// ([`Self::caret_rect`]). Never the whole block: revealing a tall list
	/// or quote whole would scroll to its far end.
	fn block_rect<A: 'static>(&self, ui: &mut Ui<A>, at: usize) -> Option<gfx::Rect> {
		let i = self.chunks.index_of(at);
		let c = self.chunks.list.get(i)?;
		let dom = self.doms.get(&c.key)?;
		let local = at - c.start;
		let (el, _) = dom.blocks.iter().rfind(|(_, b)| {
			let s = &dom.map.blocks[*b as usize].span;
			s.start as usize <= local && local <= s.end as usize
		})?;
		let r = ui.rect(*el);
		let h = line_height(ui, *el).min(r.h.max(1.0));
		Some(gfx::Rect::new(r.x, r.y, 0.0, h))
	}

	/// Mounts the chunk holding `at` (scrolling near it by the heights if
	/// it is outside the window).
	fn bring<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, at: usize) {
		if self.chunks.list.is_empty() {
			return;
		}
		let i = self.chunks.index_of(at);
		let key = self.chunks.list[i].key;
		if self.doms.contains_key(&key) && !self.chunks.list[i].stale {
			return;
		}
		let y = self.chunks.y_of(i) * self.zoom(ui);
		let origin = self.origin(ui);
		let x = ui.node(self.root).scroll[0];
		ui.set_scroll(self.root, x, (y + origin) as f32);
		self.anchor = Some((key, 0.0));
		self.update_window(ui, doc);
	}

	/// Brings `at` into view (`center`: in the middle).
	pub(super) fn reveal<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		at: usize,
		center: bool,
	) {
		self.bring(ui, doc, at);
		let Some(rect) = self.caret_rect(ui, at).or_else(|| self.block_rect(ui, at)) else {
			return;
		};
		let view = ui.rect(self.root);
		let margin = 24.0;
		let now = ui.node(self.root).scroll;
		let dy = if center {
			rect.y + rect.h / 2.0 - (view.y + view.h / 2.0)
		} else if rect.y < view.y + margin {
			rect.y - view.y - margin
		} else if rect.y + rect.h > view.y + view.h - margin {
			rect.y + rect.h - (view.y + view.h - margin)
		} else {
			0.0
		};
		if dy != 0.0 {
			ui.set_scroll(self.root, now[0], (now[1] + dy).max(0.0));
			self.anchor = None;
			self.dirty = true;
		}
	}

	/// Scrolls `at`'s block to the viewport's top (a `#slug` link).
	pub(super) fn reveal_top<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, at: usize) {
		self.place(ui, doc, at, 16.0);
	}

	/// Selects the unit (block) holding `at` (Esc).
	pub(super) fn pick_at<A: EditorHost>(&mut self, ui: &mut Ui<A>, at: usize) {
		if let Some(r) = self.unit_range(at) {
			self.picked = vec![r];
			self.remark_picked(ui);
			super::overlay::update(self, ui);
		}
	}

	/// The document range of the unit (top-level block or list item)
	/// holding `at`; none in an empty document.
	pub(super) fn unit_range(&mut self, at: usize) -> Option<Range<usize>> {
		if self.chunks.list.is_empty() {
			return None;
		}
		let i = self.chunks.index_of(at);
		let (map, base, range) = self.ctx_of(i);
		let src = &self.chunks.src[range];
		let ctx = Ctx {
			src,
			map: &map,
			base,
			len: self.chunks.src.len(),
			style: &self.chunks.style,
			defs: &self.chunks.defs,
		};
		let unit = ops::block::unit_of(&ctx, ctx.block_at(at - base)?);
		let s = &map.blocks[unit as usize].span;
		Some(base + s.start as usize..base + s.end as usize)
	}
}

/// How a caret stop is drawn.
enum Placed {
	/// In a text node.
	Text(TextPos),
	/// At an element's start (`false`) or end (`true`): atoms, breaks, empty
	/// blocks.
	Element(NodeId, bool),
}

/// Where local `at` in leaf `leaf` draws when that is a table: an empty
/// cell as its cell element (`Err`), else `at` clamped into its cell's text
/// (`Ok`): a caret in a cell's padding (a space typed at its end, which
/// the cell drops) sits at that end of the cell's text, never in the next
/// cell. Any other leaf: `Ok(at)`.
fn in_cell<A: 'static>(
	ui: &Ui<A>,
	ctx: &Ctx,
	dom: &Dom,
	leaf: u32,
	at: usize,
) -> Result<usize, Placed> {
	if !matches!(ctx.block(leaf).kind, BlockKind::Table { .. }) {
		return Ok(at);
	}
	let Some((_, r, c)) = ops::table::cell_at(ctx, at) else {
		return Ok(at);
	};
	let Some(cell) = ops::table::grid(ctx, leaf).and_then(|g| g.rows.get(r)?.cells.get(c).cloned())
	else {
		return Ok(at);
	};
	if !cell.content.is_empty() {
		return Ok(at.clamp(cell.content.start, cell.content.end));
	}
	dom.blocks
		.iter()
		.find(|b| b.1 == leaf)
		.and_then(|&(wrap, _)| cell_element(ui, wrap, r, c))
		.map_or(Ok(at), |el| Err(Placed::Element(el, false)))
}

/// The `th`/`td` of grid row `r` (0 the header; 1, the delimiter row, has
/// none) and column `c` under a table's wrapper.
fn cell_element<A: 'static>(ui: &Ui<A>, wrap: NodeId, r: usize, c: usize) -> Option<NodeId> {
	let mut rows = Vec::new();
	collect_tag(ui, wrap, Tag::Tr, &mut rows);
	let row = match r {
		0 => rows.first()?,
		1 => return None,
		_ => rows.get(r - 1)?,
	};
	ui.children(*row)
		.iter()
		.copied()
		.filter(|&n| matches!(ui.node(n).tag(), Some(Tag::Th | Tag::Td)))
		.nth(c)
}

/// Every `tag` element under `node`, in document order.
fn collect_tag<A: 'static>(ui: &Ui<A>, node: NodeId, tag: Tag, out: &mut Vec<NodeId>) {
	for &child in ui.children(node) {
		if ui.node(child).tag() == Some(tag) {
			out.push(child);
		} else {
			collect_tag(ui, child, tag, out);
		}
	}
}

/// Whether `node` is `ancestor` or inside it.
pub fn is_inside<A: 'static>(ui: &Ui<A>, node: NodeId, ancestor: NodeId) -> bool {
	let mut at = Some(node);
	while let Some(n) = at {
		if n == ancestor {
			return true;
		}
		at = ui.parent(n);
	}
	false
}

/// `node`'s next sibling under `parent`.
fn next_sibling<A: 'static>(ui: &Ui<A>, parent: NodeId, node: NodeId) -> Option<NodeId> {
	let kids = ui.children(parent);
	let k = kids.iter().position(|&n| n == node)?;
	kids.get(k + 1).copied()
}

/// The child of `parent` that is `node` or holds it.
fn child_under<A: 'static>(ui: &Ui<A>, parent: NodeId, node: NodeId) -> Option<NodeId> {
	let mut at = node;
	loop {
		let up = ui.parent(at)?;
		if up == parent {
			return Some(at);
		}
		at = up;
	}
}

/// The line height of `el` (px).
fn line_height<A: 'static>(ui: &Ui<A>, el: NodeId) -> f32 {
	let style = &ui.node(el).style.computed;
	style.font_size() * 1.5
}

/// The visible offset of source offset `local` inside run `r` (a text
/// run's bytes; a unit's start or end).
fn visible_offset(r: &stencil_markdown::Run, local: usize) -> u32 {
	match r.kind {
		RunKind::Text(_) => u32::try_from(local).unwrap_or(0),
		_ if local == 0 => 0,
		RunKind::Escape => r.src.end - r.src.start - 1,
		RunKind::SoftBreak => 1,
		RunKind::Pad(n) => u32::from(n),
		_ => 1,
	}
}
