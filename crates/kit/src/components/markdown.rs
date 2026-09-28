//! Markdown documents as DOM (`.md`): headings, prose, lists, callouts,
//! tables, highlighted code, mermaid figures and typeset math.
//!
//! The tree is built from [`stencil_markdown::parse`]. For the constructs the
//! agent-canvas prototype renders it mirrors `renderMarkdown(src, opt).html`
//! (index.html L1065-1201) element for element, inside the `<div
//! class="md">` the page puts it in; the page's `hydrate` (L3306-3321)
//! behavior comes along: the code blocks' Copy buttons and the mermaid
//! figures' Open buttons. The rest is kit's own markup, styled by
//! `markdown.css`:
//!
//! - Headings 5 and 6 (stencil-ui has no `h5` / `h6`): `h4.h5` / `h4.h6`.
//! - Lists: `ol[start]` when an ordered list does not start at 1 (its items'
//!   markers numbered by an inline `list-style-type` string, as stencil-ui
//!   counts from 1); each item is `li > span.li-t`, where a tight item's
//!   leading paragraph is inline text and every other block (a loose item's
//!   paragraphs too) renders as a block.
//! - Hard breaks (stencil-ui has no `br`): an empty block `span.br` (a direct
//!   child of the block holding the text: breaks nested in emphasis or links
//!   split that element in two); soft breaks are a space.
//! - Code blocks: one `span` per line, highlighted in the background by
//!   [`highlight::fill`] (`span.tk-*` runs land after mount; plain text on
//!   wasm32), labeled with the lowercased fence language.
//! - Code spans: newlines shown as spaces; `code.ref[data-go]` for artifact
//!   paths; a `span.chip` color chip before a hex color.
//! - Swatches: `span.swatch > span.chip + text`.
//! - Links carry their `title`; images (stencil-ui cannot load arbitrary URLs)
//!   render as `span.md-img`: an image icon and the alt text, titled with the
//!   image's title or source.
//! - Raw HTML stays literal text; blocks are `div.md-html`.
//! - Math: `span.math` (`.display` for display spans) or `div.math-display`
//!   around an `svg` typeset by [`stencil_math::render`], painted in
//!   `currentColor` unless the TeX colors it; a formula that does not typeset
//!   shows its source as `code.math-err`, titled with the error.

use std::rc::Rc;

use stencil_color::Rgba8;
use stencil_icons::Icon;
use stencil_markdown::{Align, Block, Cell, Inline, ListItem, Options, mermaid_kind};
use stencil_math::{Paint, Style};
use stencil_ui::{Component, EventKind, Handle, HasUi, NodeId, Tag, Ui};

use crate::{
	Button, DiagramFit, DiagramHandle, DiagramView,
	highlight::{self, Grammar},
};

/// Copy callback: receives the code block's text.
type OnCopy<A> = Rc<dyn Fn(&mut A, &str)>;

/// Open callback: receives the figure's mermaid index, source and `<figure>`.
type OnOpen<A> = Rc<dyn Fn(&mut A, usize, &str, NodeId)>;

/// How long a Copy button reads "Copied" (L3320).
const COPIED_MS: f64 = 1400.0;

/// A rendered markdown document: `<div class="md">…</div>`.
pub struct MarkdownView<A: 'static> {
	/// Markdown source.
	source:     String,
	/// Drop a leading `# ` title (the doc view shows it separately).
	skip_title: bool,
	/// Called with the code when a code block's Copy button is clicked (the
	/// page writes it to the clipboard).
	on_copy:    Option<OnCopy<A>>,
	/// Called when a mermaid figure's Open button is clicked.
	on_open:    Option<OnOpen<A>>,
}

impl<A: 'static> Default for MarkdownView<A> {
	fn default() -> Self {
		Self { source: String::new(), skip_title: false, on_copy: None, on_open: None }
	}
}

impl<A: 'static> MarkdownView<A> {
	/// Sets the markdown source.
	#[must_use]
	pub fn source(mut self, source: impl Into<String>) -> Self {
		self.source = source.into();
		self
	}

	/// Drops a leading `# ` title (`renderMarkdown(src, { skipTitle })`).
	#[must_use]
	pub const fn skip_title(mut self, skip_title: bool) -> Self {
		self.skip_title = skip_title;
		self
	}

	/// Sets the Copy callback (receives the code block's text).
	#[must_use]
	pub fn on_copy(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_copy = Some(Rc::new(f));
		self
	}

	/// Sets the Open callback (receives the mermaid index, source and the
	/// `<figure>`).
	#[must_use]
	pub fn on_open(mut self, f: impl Fn(&mut A, usize, &str, NodeId) + 'static) -> Self {
		self.on_open = Some(Rc::new(f));
		self
	}
}

/// A mounted [`MarkdownView`].
pub struct MarkdownHandle<A: 'static> {
	/// The `.md` container.
	pub root:     NodeId,
	/// Top-level headings as `(slug, element)`; the element's `id` is
	/// `h-{slug}` (the outline is the `h2` subset).
	pub headings: Vec<(String, NodeId)>,
	/// The mermaid figures' diagrams, in source order.
	pub figures:  Vec<DiagramHandle>,
	/// Parse options of the current source.
	skip_title:   bool,
	/// Copy callback.
	on_copy:      Option<OnCopy<A>>,
	/// Open callback.
	on_open:      Option<OnOpen<A>>,
}

impl<A: 'static> Handle for MarkdownHandle<A> {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: HasUi> MarkdownHandle<A> {
	/// Re-renders the document from `source`.
	pub fn set_source(&mut self, ui: &mut Ui<A>, source: &str) {
		ui.clear_children(self.root);
		let doc = stencil_markdown::parse(source, &Options { skip_title: self.skip_title });
		let mut cx = Build {
			ui,
			headings: Vec::new(),
			figures: Vec::new(),
			on_copy: self.on_copy.clone(),
			on_open: self.on_open.clone(),
		};
		for block in &doc.blocks {
			if let Block::Heading { id, .. } = block {
				let el = cx.block(self.root, block);
				cx.headings.push((id.clone(), el));
			} else {
				cx.block(self.root, block);
			}
		}
		self.headings = cx.headings;
		self.figures = cx.figures;
	}
}

impl<A: HasUi> Component<A> for MarkdownView<A> {
	type Handle = MarkdownHandle<A>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> MarkdownHandle<A> {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "md");
		ui.append(parent, root);
		let mut handle = MarkdownHandle {
			root,
			headings: Vec::new(),
			figures: Vec::new(),
			skip_title: self.skip_title,
			on_copy: self.on_copy,
			on_open: self.on_open,
		};
		handle.set_source(ui, &self.source);
		handle
	}
}

/// DOM builder for one render.
struct Build<'a, A: 'static> {
	/// Target UI.
	ui:       &'a mut Ui<A>,
	/// Top-level headings collected so far.
	headings: Vec<(String, NodeId)>,
	/// Mounted diagrams.
	figures:  Vec<DiagramHandle>,
	/// Copy callback.
	on_copy:  Option<OnCopy<A>>,
	/// Open callback.
	on_open:  Option<OnOpen<A>>,
}

impl<A: HasUi> Build<'_, A> {
	/// Appends a `tag` element with `classes` to `parent`.
	fn el(&mut self, parent: NodeId, tag: Tag, classes: &[&str]) -> NodeId {
		let node = self.ui.create(tag);
		for class in classes {
			self.ui.add_class(node, class);
		}
		self.ui.append(parent, node);
		node
	}

	/// Appends a text node (skipping empty text, as `innerHTML` creates none).
	fn text(&mut self, parent: NodeId, text: &str) {
		if !text.is_empty() {
			self.ui.append_text(parent, text);
		}
	}

	/// Appends a decorative icon with extra `classes` after `ico`.
	fn icon(&mut self, parent: NodeId, icon: Icon, classes: &[&str]) {
		let svg = super::decorative_icon(self.ui, icon, parent);
		for class in classes {
			self.ui.add_class(svg, class);
		}
	}

	/// Appends one block; returns its outermost element.
	fn block(&mut self, parent: NodeId, block: &Block) -> NodeId {
		match block {
			Block::Heading { level, id, content } => {
				let (tag, class): (Tag, &[&str]) = match level {
					1 => (Tag::H1, &[]),
					2 => (Tag::H2, &[]),
					3 => (Tag::H3, &[]),
					4 => (Tag::H4, &[]),
					5 => (Tag::H4, &["h5"]),
					_ => (Tag::H4, &["h6"]),
				};
				let h = self.el(parent, tag, class);
				self.ui.set_attr(h, "id", format!("h-{id}"));
				self.content(h, content);
				h
			},
			Block::Paragraph(content) => {
				let p = self.el(parent, Tag::P, &[]);
				self.content(p, content);
				p
			},
			Block::List { start, tight, tasks, items } => {
				self.list(parent, *start, ListShape { tight: *tight, tasks: *tasks }, items)
			},
			Block::Callout { kind, blocks } => {
				let callout = self.el(parent, Tag::Div, &["callout", kind.class()]);
				let icon = if kind.icon() == "warn" {
					Icon::Warn
				} else {
					Icon::Info
				};
				self.icon(callout, icon, &["co-ic"]);
				let body = self.el(callout, Tag::Div, &["co-body"]);
				for b in blocks {
					self.block(body, b);
				}
				callout
			},
			Block::Quote(blocks) => {
				let quote = self.el(parent, Tag::Blockquote, &[]);
				for b in blocks {
					self.block(quote, b);
				}
				quote
			},
			Block::Table { align, head, rows } => self.table(parent, align, head, rows),
			Block::Code { lang, text } => self.code(parent, lang, text),
			Block::Mermaid { index, source } => self.mermaid(parent, *index, source),
			Block::Math { tex } => {
				let wrap = self.el(parent, Tag::Div, &["math-display"]);
				self.formula(wrap, tex, Style::Display);
				wrap
			},
			Block::Html(html) => {
				let div = self.el(parent, Tag::Div, &["md-html"]);
				self.text(div, html);
				div
			},
			Block::Rule => self.el(parent, Tag::Hr, &[]),
		}
	}

	/// `renderList`: `ul`/`ol[start]` (`.tasks`), `li` (`.task[.done]` with a
	/// check box: a read-only `role="checkbox"`) around `span.li-t`.
	fn list(
		&mut self,
		parent: NodeId,
		start: Option<u64>,
		shape: ListShape,
		items: &[ListItem],
	) -> NodeId {
		let tag = if start.is_some() { Tag::Ol } else { Tag::Ul };
		let list = self.el(parent, tag, if shape.tasks { &["tasks"] } else { &[] });
		let first = start.filter(|&n| n != 1);
		if let Some(n) = first {
			self.ui.set_attr(list, "start", n.to_string());
		}
		for (k, item) in (0_u64..).zip(items) {
			let (li, cb) = match item.task {
				Some(true) => {
					let li = self.el(list, Tag::Li, &["task", "done"]);
					let cb = self.el(li, Tag::Span, &["cb", "on"]);
					self.icon(cb, Icon::Check, &[]);
					self.checkbox(cb, true);
					(li, Some(cb))
				},
				Some(false) => {
					let li = self.el(list, Tag::Li, &["task"]);
					let cb = self.el(li, Tag::Span, &["cb"]);
					self.checkbox(cb, false);
					(li, Some(cb))
				},
				None => (self.el(list, Tag::Li, &[]), None),
			};
			if let Some(n) = first {
				// stencil-ui numbers markers from 1 and ignores `start`: the
				// marker text is the item's own `list-style-type` string.
				self
					.ui
					.set_style(li, format!("list-style-type:\"{}. \"", n.saturating_add(k)));
			}
			let t = self.el(li, Tag::Span, &["li-t"]);
			let mut blocks = item.blocks.iter();
			match item.blocks.first() {
				Some(Block::Paragraph(content)) if shape.tight => {
					blocks.next();
					self.content(t, content);
				},
				Some(first) => {
					blocks.next();
					self.block(t, first);
				},
				None => {},
			}
			if let Some(cb) = cb {
				// The box is named by its item's leading text.
				let name = self.ui.text_content(t);
				self.ui.set_attr(cb, "aria-label", name.trim().to_owned());
			}
			for b in blocks {
				self.block(t, b);
			}
		}
		list
	}

	/// Makes a task's check box a read-only checkbox in `checked` state.
	fn checkbox(&mut self, cb: NodeId, checked: bool) {
		self.ui.set_attr(cb, "role", "checkbox");
		self
			.ui
			.set_attr(cb, "aria-checked", if checked { "true" } else { "false" });
		self.ui.set_attr(cb, "aria-readonly", "true");
	}

	/// `div.tbl > table > thead + tbody`, cells aligned per column.
	fn table(
		&mut self,
		parent: NodeId,
		align: &[Align],
		head: &[Vec<Inline>],
		rows: &[Vec<Cell>],
	) -> NodeId {
		let wrap = self.el(parent, Tag::Div, &["tbl"]);
		let table = self.el(wrap, Tag::Table, &[]);
		let thead = self.el(table, Tag::Thead, &[]);
		let tr = self.el(thead, Tag::Tr, &[]);
		for (k, content) in head.iter().enumerate() {
			let th = self.cell(tr, Tag::Th, align.get(k).copied());
			self.content(th, content);
		}
		let tbody = self.el(table, Tag::Tbody, &[]);
		for row in rows {
			let tr = self.el(tbody, Tag::Tr, &[]);
			for (k, cell) in row.iter().enumerate() {
				let td = self.cell(tr, Tag::Td, align.get(k).copied());
				match cell {
					Cell::Inline(content) => self.content(td, content),
					Cell::Severity { level, text } => {
						let pill = self.el(td, Tag::Span, &["sev", level.class()]);
						// The colored dot repeats the level the text names.
						let dot = self.el(pill, Tag::I, &[]);
						self.ui.set_attr(dot, "aria-hidden", "true");
						self.text(pill, text);
					},
				}
			}
		}
		wrap
	}

	/// A `th`/`td` with the column's `text-align` inline style.
	fn cell(&mut self, tr: NodeId, tag: Tag, align: Option<Align>) -> NodeId {
		let cell = self.el(tr, tag, &[]);
		match align {
			Some(Align::Center) => self.ui.set_style(cell, "text-align:center"),
			Some(Align::Right) => self.ui.set_style(cell, "text-align:right"),
			Some(Align::Left) | None => {},
		}
		cell
	}

	/// `div.code > div.code-head (lang + Copy) + pre > code`, one `span` per
	/// line (newlines between them), highlighted in the background.
	fn code(&mut self, parent: NodeId, lang: &str, text: &str) -> NodeId {
		let wrap = self.el(parent, Tag::Div, &["code"]);
		let head = self.el(wrap, Tag::Div, &["code-head"]);
		let label = self.el(head, Tag::Span, &[]);
		let lang = lang.to_ascii_lowercase();
		self.text(label, if lang.is_empty() { "text" } else { &lang });
		let copy =
			Component::<A>::mount(Button::default().label("Copy").sm(true).quiet(true), self.ui, head);
		self.ui.add_class(copy.root, "code-copy");
		let pre = self.el(wrap, Tag::Pre, &[]);
		let code = self.el(pre, Tag::Code, &[]);
		let mut lines = Vec::new();
		for (i, line) in text.split('\n').enumerate() {
			if i > 0 {
				self.ui.append_text(code, "\n");
			}
			let span = self.el(code, Tag::Span, &[]);
			self.text(span, line);
			lines.push((span, line.to_owned()));
		}
		if !lang.is_empty() {
			highlight::fill(self.ui, Grammar::Name(lang), lines);
		}
		let on_copy = self.on_copy.clone();
		self
			.ui
			.on(copy.root, EventKind::Click, move |app: &mut A, _| {
				let ui = app.ui();
				let text = ui.text_content(pre);
				copy.set_label(ui, "Copied");
				ui.after(COPIED_MS, move |app: &mut A| {
					let ui = app.ui();
					if ui.contains(copy.label) {
						copy.set_label(ui, "Copy");
					}
				});
				if let Some(f) = &on_copy {
					f(app, &text);
				}
			});
		wrap
	}

	/// `figure.mfig[data-m]`: header (icon, kind, Open) and a natural-size
	/// diagram body (`div.mfig-body.mmd`, an image named by the kind).
	fn mermaid(&mut self, parent: NodeId, index: usize, source: &str) -> NodeId {
		let fig = self.el(parent, Tag::Figure, &["mfig"]);
		self.ui.set_attr(fig, "data-m", index.to_string());
		let head = self.el(fig, Tag::Div, &["mfig-head"]);
		self.icon(head, Icon::Diagram, &[]);
		let kind = self.el(head, Tag::Span, &[]);
		let kind_name = mermaid_kind(source);
		self.text(kind, &format!("mermaid · {kind_name}"));
		self.el(head, Tag::Span, &["grow"]);
		let open = Component::<A>::mount(
			Button::default()
				.label("Open")
				.icon(Some(Icon::Open))
				.sm(true)
				.quiet(true),
			self.ui,
			head,
		);
		self.ui.add_class(open.root, "mfig-open");
		let body = self.el(fig, Tag::Div, &["mfig-body"]);
		let diagram = DiagramView::default()
			.source(source)
			.fit(DiagramFit::Natural)
			.label(format!("Mermaid {kind_name}"))
			.attach(self.ui, body);
		self.figures.push(diagram);
		if let Some(f) = self.on_open.clone() {
			let source: Rc<str> = Rc::from(source);
			self
				.ui
				.on(open.root, EventKind::Click, move |app: &mut A, _| f(app, index, &source, fig));
		}
		fig
	}

	/// Typesets `tex` into `host`: an `svg` sized in em (returned with the
	/// formula's depth), or on failure `code.math-err` showing the source.
	fn formula(&mut self, host: NodeId, tex: &str, style: Style) -> Option<(NodeId, f32)> {
		let math = match stencil_math::render(tex, style) {
			Ok(math) => math,
			Err(err) => {
				let code = self.el(host, Tag::Code, &["math-err"]);
				self.ui.set_attr(code, "title", err.to_string());
				self.text(code, tex);
				return None;
			},
		};
		let total = math.height + math.depth;
		let svg = self.el(host, Tag::Svg, &[]);
		self
			.ui
			.set_attr(svg, "viewBox", format!("0 {} {} {total}", -math.height, math.width));
		self
			.ui
			.set_style(svg, format!("width:{}em;height:{total}em", math.width));
		self.ui.set_attr(svg, "role", "img");
		self.ui.set_attr(svg, "aria-label", tex.to_owned());
		for shape in &math.shapes {
			let path = self.el(svg, Tag::Path, &[]);
			self.ui.set_attr(path, "d", shape.d.clone());
			let color = shape
				.color
				.map_or_else(|| "currentColor".to_owned(), |c| c.to_string());
			match shape.paint {
				Paint::Fill => self.ui.set_attr(path, "fill", color),
				Paint::Stroke(width) => {
					self.ui.set_attr(path, "fill", "none");
					self.ui.set_attr(path, "stroke", color);
					self.ui.set_attr(path, "stroke-width", width.to_string());
				},
			}
		}
		Some((svg, math.depth))
	}

	/// Appends a color chip (`span.chip` painted `color`).
	fn chip(&mut self, parent: NodeId, color: Rgba8) {
		let chip = self.el(parent, Tag::Span, &["chip"]);
		self.ui.set_attr(chip, "aria-hidden", "true");
		self.ui.set_style(chip, format!("background:{color}"));
	}

	/// The inline content of a block (paragraph, heading, cell, tight item):
	/// hard breaks nested in emphasis or links are hoisted to this level (the
	/// element split around them) so each becomes a block-level `span.br`.
	fn content(&mut self, parent: NodeId, nodes: &[Inline]) {
		if nodes.iter().any(nested_break) {
			self.inlines(parent, &hoist_breaks(nodes));
		} else {
			self.inlines(parent, nodes);
		}
	}

	/// Inline nodes.
	fn inlines(&mut self, parent: NodeId, nodes: &[Inline]) {
		for node in nodes {
			match node {
				Inline::Text(t) | Inline::Html(t) => self.text(parent, t),
				Inline::SoftBreak => self.text(parent, " "),
				Inline::Break => {
					let br = self.el(parent, Tag::Span, &["br"]);
					self.ui.set_attr(br, "aria-hidden", "true");
				},
				Inline::Code { text, path, swatch } => {
					let code = self.el(parent, Tag::Code, if *path { &["ref"] } else { &[] });
					if *path {
						self.ui.set_attr(code, "data-go", text.clone().into_owned());
					}
					if let Some(color) = swatch {
						self.chip(code, *color);
					}
					self.text(code, &text.replace('\n', " "));
				},
				Inline::Swatch { color, text } => {
					let swatch = self.el(parent, Tag::Span, &["swatch"]);
					self.chip(swatch, *color);
					self.text(swatch, text);
				},
				Inline::Link { content, href, title, internal: true } => {
					let link = self.el(parent, Tag::Span, &["ilink"]);
					self.ui.set_attr(link, "data-go", href.clone().into_owned());
					self.ui.set_attr(link, "role", "link");
					if let Some(title) = title {
						self.ui.set_attr(link, "title", title.clone().into_owned());
					}
					self.inlines(link, content);
				},
				Inline::Link { content, href, title, internal: false } => {
					let link = self.el(parent, Tag::A, &[]);
					self.ui.set_attr(link, "href", href.clone().into_owned());
					self.ui.set_attr(link, "target", "_blank");
					self.ui.set_attr(link, "rel", "noreferrer");
					if let Some(title) = title {
						self.ui.set_attr(link, "title", title.clone().into_owned());
					}
					self.inlines(link, content);
				},
				Inline::Image { alt, src, title } => {
					let img = self.el(parent, Tag::Span, &["md-img"]);
					self
						.ui
						.set_attr(img, "title", title.as_ref().unwrap_or(src).clone().into_owned());
					self.icon(img, Icon::Image, &[]);
					self.text(img, if alt.is_empty() { src } else { alt });
				},
				Inline::Strong(c) => {
					let el = self.el(parent, Tag::Strong, &[]);
					self.inlines(el, c);
				},
				Inline::Em(c) => {
					let el = self.el(parent, Tag::Em, &[]);
					self.inlines(el, c);
				},
				Inline::Del(c) => {
					let el = self.el(parent, Tag::Del, &[]);
					self.inlines(el, c);
				},
				Inline::Math { tex, display } => {
					let (classes, style): (&[&str], _) = if *display {
						(&["math", "display"], Style::Display)
					} else {
						(&["math"], Style::Inline)
					};
					let span = self.el(parent, Tag::Span, classes);
					if let Some((svg, depth)) = self.formula(span, tex, style) {
						// An atomic inline's baseline is its bottom margin edge:
						// pull that edge up by the depth onto the formula's
						// baseline.
						self
							.ui
							.set_style_prop(svg, "margin-bottom", &format!("{}em", -depth));
					}
				},
			}
		}
	}
}

/// A list's rendering flags.
#[derive(Clone, Copy)]
struct ListShape {
	/// Tight list: an item's leading paragraph renders as inline text.
	tight: bool,
	/// Some item is a task: `ul.tasks`.
	tasks: bool,
}

/// The inline children of a container node.
const fn children<'n, 'a>(node: &'n Inline<'a>) -> Option<&'n [Inline<'a>]> {
	match node {
		Inline::Strong(c) | Inline::Em(c) | Inline::Del(c) | Inline::Link { content: c, .. } => {
			Some(c.as_slice())
		},
		_ => None,
	}
}

/// Whether `node` is a container holding a hard break at any depth.
fn nested_break(node: &Inline) -> bool {
	children(node).is_some_and(|c| {
		c.iter()
			.any(|n| matches!(n, Inline::Break) || nested_break(n))
	})
}

/// `nodes` with every hard break at the top level: a container holding
/// breaks becomes one copy per line (`**a⏎b**` → `**a**`, break, `**b**`).
fn hoist_breaks<'a>(nodes: &[Inline<'a>]) -> Vec<Inline<'a>> {
	let mut out = Vec::with_capacity(nodes.len());
	for node in nodes {
		let Some(inner) = children(node).filter(|_| nested_break(node)) else {
			out.push(node.clone());
			continue;
		};
		for (k, line) in hoist_breaks(inner)
			.split(|n| matches!(n, Inline::Break))
			.enumerate()
		{
			if k > 0 {
				out.push(Inline::Break);
			}
			out.push(with_children(node, line.to_vec()));
		}
	}
	out
}

/// A copy of container `node` holding `children` instead.
fn with_children<'a>(node: &Inline<'a>, children: Vec<Inline<'a>>) -> Inline<'a> {
	match node {
		Inline::Strong(_) => Inline::Strong(children),
		Inline::Em(_) => Inline::Em(children),
		Inline::Del(_) => Inline::Del(children),
		Inline::Link { href, title, internal, .. } => Inline::Link {
			content:  children,
			href:     href.clone(),
			title:    title.clone(),
			internal: *internal,
		},
		other => other.clone(),
	}
}

#[cfg(test)]
mod tests {
	use std::borrow::Cow;

	use stencil_markdown::Inline;

	use super::hoist_breaks;

	/// Text node.
	fn t(s: &str) -> Inline<'_> {
		Inline::Text(Cow::Borrowed(s))
	}

	#[test]
	fn nested_breaks_split_their_containers() {
		let em = Inline::Em(vec![t("c"), Inline::Break, t("d")]);
		let nodes = [t("a "), Inline::Strong(vec![t("b"), em])];
		assert_eq!(hoist_breaks(&nodes), [
			t("a "),
			Inline::Strong(vec![t("b"), Inline::Em(vec![t("c")])]),
			Inline::Break,
			Inline::Strong(vec![Inline::Em(vec![t("d")])]),
		]);
	}
}
