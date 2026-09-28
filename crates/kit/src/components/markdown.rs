//! Markdown documents as DOM (`.md`): the page's renderer output (headings,
//! prose, lists, callouts, tables, code, mermaid figures).
//!
//! The tree is built from [`stencil_markdown::parse`] and mirrors
//! `renderMarkdown(src, opt).html` (index.html L1065-1201) element for element
//! (see `stencil_markdown::to_html`), inside the `<div class="md">` the page
//! puts it in. The page's `hydrate` (L3306-3321) behavior comes along: the
//! code blocks' Copy buttons and the mermaid figures' Open buttons.

use std::rc::Rc;

use stencil_icons::Icon;
use stencil_markdown::{Align, Block, Cell, Inline, ListItem, Options, mermaid_kind};
use stencil_ui::{Component, EventKind, Handle, HasUi, NodeId, Tag, Ui};

use crate::{Button, DiagramFit, DiagramHandle, DiagramView};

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
				let tag = match level {
					1 => Tag::H1,
					2 => Tag::H2,
					3 => Tag::H3,
					_ => Tag::H4,
				};
				let h = self.el(parent, tag, &[]);
				self.ui.set_attr(h, "id", format!("h-{id}"));
				self.inlines(h, content);
				h
			},
			Block::Paragraph(content) => {
				let p = self.el(parent, Tag::P, &[]);
				self.inlines(p, content);
				p
			},
			Block::List { ordered, tasks, items } => self.list(parent, *ordered, *tasks, items),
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
			Block::Code { lang, tokens } => self.code(parent, lang, tokens),
			Block::Mermaid { index, source } => self.mermaid(parent, *index, source),
			Block::Rule => self.el(parent, Tag::Hr, &[]),
		}
	}

	/// `renderList`: `ul`/`ol` (`.tasks`), `li` (`.task[.done]` with a check
	/// box: a read-only `role="checkbox"`) around `span.li-t`.
	fn list(&mut self, parent: NodeId, ordered: bool, tasks: bool, items: &[ListItem]) -> NodeId {
		let tag = if ordered { Tag::Ol } else { Tag::Ul };
		let list = self.el(parent, tag, if tasks { &["tasks"] } else { &[] });
		for item in items {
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
			let t = self.el(li, Tag::Span, &["li-t"]);
			self.inlines(t, &item.content);
			if let Some(cb) = cb {
				// The box is named by its item's text.
				let name = self.ui.text_content(t);
				self.ui.set_attr(cb, "aria-label", name.trim().to_owned());
			}
			for child in &item.children {
				self.block(t, child);
			}
		}
		list
	}

	/// Makes a task's check box a read-only checkbox in `checked` state.
	fn checkbox(&mut self, cb: NodeId, checked: bool) {
		self.ui.set_attr(cb, "role", "checkbox");
		self.ui.set_attr(cb, "aria-checked", if checked { "true" } else { "false" });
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
			self.inlines(th, content);
		}
		let tbody = self.el(table, Tag::Tbody, &[]);
		for row in rows {
			let tr = self.el(tbody, Tag::Tr, &[]);
			for (k, cell) in row.iter().enumerate() {
				let td = self.cell(tr, Tag::Td, align.get(k).copied());
				match cell {
					Cell::Inline(content) => self.inlines(td, content),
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

	/// `div.code > div.code-head (lang + Copy) + pre > code` with highlight
	/// spans.
	fn code(
		&mut self,
		parent: NodeId,
		lang: &str,
		tokens: &[(stencil_markdown::TokenClass, String)],
	) -> NodeId {
		let wrap = self.el(parent, Tag::Div, &["code"]);
		let head = self.el(wrap, Tag::Div, &["code-head"]);
		let label = self.el(head, Tag::Span, &[]);
		self.text(label, if lang.is_empty() { "text" } else { lang });
		let copy =
			Component::<A>::mount(Button::default().label("Copy").sm(true).quiet(true), self.ui, head);
		self.ui.add_class(copy.root, "code-copy");
		let pre = self.el(wrap, Tag::Pre, &[]);
		let code = self.el(pre, Tag::Code, &[]);
		for (class, text) in tokens {
			match class.css_class() {
				Some(class) => {
					let span = self.el(code, Tag::Span, &[class]);
					self.text(span, text);
				},
				None => self.text(code, text),
			}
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

	/// Inline nodes.
	fn inlines(&mut self, parent: NodeId, nodes: &[Inline]) {
		for node in nodes {
			match node {
				Inline::Text(t) => self.text(parent, t),
				Inline::Code { text, path } => {
					let code = self.el(parent, Tag::Code, if path.is_some() { &["ref"] } else { &[] });
					if let Some(path) = path {
						self.ui.set_attr(code, "data-go", path.clone());
					}
					self.text(code, text);
				},
				Inline::Link { text, href, internal: true } => {
					let link = self.el(parent, Tag::Span, &["ilink"]);
					self.ui.set_attr(link, "data-go", href.clone());
					self.ui.set_attr(link, "role", "link");
					self.inlines(link, text);
				},
				Inline::Link { text, href, internal: false } => {
					let link = self.el(parent, Tag::A, &[]);
					self.ui.set_attr(link, "href", href.clone());
					self.ui.set_attr(link, "target", "_blank");
					self.ui.set_attr(link, "rel", "noreferrer");
					self.inlines(link, text);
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
			}
		}
	}
}
