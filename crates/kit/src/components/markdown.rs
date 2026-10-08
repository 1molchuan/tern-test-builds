//! Markdown documents as DOM (`.md`): headings, prose, lists, callouts,
//! tables, highlighted code, mermaid figures, typeset math and images.
//!
//! [`Builder`] turns a parsed [`Document`] into DOM; [`MarkdownView`] (the
//! read-only view: transcripts, docs) and the file editor render through it.
//! For the constructs the agent-canvas prototype renders it mirrors
//! `renderMarkdown(src, opt).html` (index.html L1065-1201) element for
//! element, inside the `<div class="md">` the page puts it in; the page's
//! `hydrate` (L3306-3321) behavior comes along: the code blocks' Copy buttons
//! and, when [`MarkdownView::on_open`] handles them, the mermaid figures' Open
//! buttons. The rest is kit's own markup, styled by `markdown.css`:
//!
//! - Headings 5 and 6 (stencil-ui has no `h5` / `h6`): `h4.h5` / `h4.h6`.
//! - Lists: `ol[start]` when an ordered list does not start at 1 (its items'
//!   markers numbered by an inline `list-style-type` string, as stencil-ui
//!   counts from 1); each item is `li > span.li-t`, where a tight item's
//!   leading paragraph is inline text and every other block (a loose item's
//!   paragraphs too) renders as a block. Task boxes are read-only checkboxes
//!   unless [`Hooks::on_task`] is set: then they are focusable toggles (click,
//!   Space) reporting a [`TaskToggle`].
//! - Hard breaks (stencil-ui has no `br`): an empty block `span.br` (a direct
//!   child of the block holding the text: breaks nested in emphasis or links
//!   split that element in two); soft breaks are a space.
//! - Code blocks: one `span` per line, highlighted in the background by
//!   [`highlight::Fill`], labeled with the lowercased fence language. Cached
//!   colors survive streaming updates and remounts while new spans arrive;
//!   wasm32 stays plain. [`Hooks::on_code`] may mount its own view instead;
//!   with [`MarkdownView::fences`] each render records the blocks it drew
//!   ([`MarkdownHandle::take_fences`]) for a host adding its own controls.
//! - Code spans: newlines shown as spaces; `code.ref[data-go]` for artifact
//!   paths; a `span.chip` color chip before a hex color. Their text is a text
//!   node unless [`MarkdownView::on_code_span`] draws it.
//! - Swatches: `span.swatch > span.chip + text`.
//! - Links carry their `title`.
//! - Images: `span.md-img[role=img]` named by the alt text and titled with the
//!   title or source. The host resolves and decodes them ([`Hooks::on_image`];
//!   kit does no I/O): a ready image is painted into `img.md-img-frame` at its
//!   natural size (never wider than the column), one still loading holds its
//!   size (when known) in a calm placeholder frame, and one without a host,
//!   unknown size or failing shows a chip: an image icon and the alt text.
//!   [`Images::refresh`] fills in what arrived later, in place. Raster images
//!   use the host's uploads; SVGs retain vector commands at every scale.
//! - Raw HTML stays literal text; blocks are `div.md-html`.
//! - Prose text is a text node unless [`MarkdownView::on_prose`] draws it.
//! - Math: `span.math` (`.display` for display spans) or `div.math-display`
//!   around an `svg` typeset by [`stencil_math::render`], painted in
//!   `currentColor` unless the TeX colors it; a formula that does not typeset
//!   shows its source as `code.math-err`, titled with the error. The wrapper
//!   holds the TeX in `data-tex`; the svg copies as `$tex$` / `$$tex$$` in a
//!   text selection (`data-copy`).
//! - Streaming ([`MarkdownView::streaming`]): a mermaid fence the source ends
//!   inside is a `mermaid` code block, so a half-written diagram is not laid
//!   out on every append; it becomes a figure once its closing fence arrives or
//!   streaming stops.
//!
//! Read-only transcript windows opt in with [`MarkdownView::window`] and
//! [`MarkdownHandle::set_window`]: code lines, list items and table rows near
//! the interval mount with estimated spacers for the rest. Source byte ranges
//! stay authoritative for copy/find, and [`MarkdownHandle::reveal_source`]
//! materializes a source match before a host maps its rendered glyphs. Full
//! standalone views and mapped editors keep every row.
//!
//! With a [`Sink`] (an editor), the builder walks the parse's
//! [`SourceMap`] alongside the tree and records which element renders each
//! block and which DOM node renders each run, so positions map between the
//! DOM and the source.

use std::{collections::BTreeMap, ops::Range, rc::Rc, sync::Arc};

mod figure;
mod model;
mod window;

use stencil_color::Rgba8;
use stencil_icons::Icon;
use stencil_markdown::{
	Align, Block, Cell, Definitions, Document, Inline, ListItem, Options, RunKind, SourceMap,
	mermaid_kind,
};
use stencil_math::{Paint, Style};
use stencil_ui::{
	Component, EventKind, Handle, HasUi, ImageKey, InlineStyle, Key, NodeId, PaintCx, Tag, Ui,
	css::{Length, Property as P, Value},
	gfx,
};
pub use window::Measures;

use crate::{
	Button, ButtonHandle, DiagramFit, DiagramHandle, DiagramView,
	highlight::{self, Grammar},
};

/// Copy callback: receives the code block's text.
pub type OnCopy<A> = Rc<dyn Fn(&mut A, &str)>;

/// Open callback: receives the figure's mermaid index, source and `<figure>`.
pub type OnOpen<A> = Rc<dyn Fn(&mut A, usize, &str, NodeId)>;

/// Zoom callback: an SVG figure's drawing was clicked; receives its
/// `<figure>`, which [`crate::figure::source_at`] and
/// [`crate::figure::palette_at`] read.
pub type OnZoom<A> = Rc<dyn Fn(&mut A, NodeId)>;

/// Prose callback: appends a run of prose text to its parent element.
pub type OnProse<A> = Rc<dyn Fn(&mut Ui<A>, NodeId, &str)>;

/// Code span callback: appends a code span's text to its `code` element.
pub type OnCodeSpan<A> = Rc<dyn Fn(&mut Ui<A>, NodeId, &str)>;

/// Image callback: what the host has for an image source.
///
/// The source is as written in the markdown. It resolves relative paths and
/// decodes off the UI thread,
/// answering [`Picture::Loading`] until raster pixels are uploaded or an
/// SVG's retained commands are ready.
pub type OnImage<A> = Rc<dyn Fn(&mut Ui<A>, &str) -> Picture>;

/// Task callback: a task box asked to change state.
pub type OnTask<A> = Rc<dyn Fn(&mut A, TaskToggle)>;

/// Code callback: may mount its own view of a code block into the parent
/// (after the blocks before it) and return its element; `None` keeps the
/// static code block.
pub type OnCode<A> = Rc<dyn Fn(&mut Ui<A>, &CodeBlock<'_>, NodeId) -> Option<NodeId>>;

/// How long a Copy button reads "Copied" (L3320).
const COPIED_MS: f64 = 1400.0;

/// Corner radius of a painted image, in px.
const IMAGE_RADIUS: f32 = 6.0;

/// A host's answer for an image.
///
/// Ready SVGs compare by shared identity, not by their document contents.
#[derive(Clone, Debug)]
pub enum Picture {
	/// Uploaded (the host owns `key` and releases it): shown at `size`, in
	/// CSS px, never wider than its column.
	Ready {
		/// The upload.
		key:  ImageKey,
		/// Natural size in CSS px.
		size: [f32; 2],
	},
	/// Retained SVG commands, shown at [`gfx::Svg::size`] in CSS px and
	/// fitted to the column without rasterizing at the device scale.
	Vector {
		/// Shared, parsed vector image; no host-owned upload to release.
		svg: Arc<gfx::Svg>,
	},
	/// Still loading: a placeholder holds `size` when known (no layout jump
	/// when it arrives), else a chip shows.
	Loading {
		/// Natural size in CSS px, when the header is read.
		size: Option<[f32; 2]>,
	},
	/// Not available (missing file, undecodable, remote): the chip shows.
	Missing,
}

impl PartialEq for Picture {
	fn eq(&self, other: &Self) -> bool {
		match (self, other) {
			(Self::Ready { key: a, size: sa }, Self::Ready { key: b, size: sb }) => a == b && sa == sb,
			(Self::Vector { svg: a }, Self::Vector { svg: b }) => Arc::ptr_eq(a, b),
			(Self::Loading { size: a }, Self::Loading { size: b }) => a == b,
			(Self::Missing, Self::Missing) => true,
			_ => false,
		}
	}
}

/// A task box's request to change state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskToggle {
	/// The box element.
	pub el:      NodeId,
	/// The task's position among the task items of the build, in order.
	pub index:   u32,
	/// The item's [`stencil_markdown::BlockSpan`] index, with a [`Sink`].
	pub block:   Option<u32>,
	/// The requested state (the box's current state flipped).
	pub checked: bool,
}

/// A code block offered to [`Hooks::on_code`].
#[derive(Clone, Copy, Debug)]
pub struct CodeBlock<'b> {
	/// Its [`stencil_markdown::BlockSpan`] index, with a [`Sink`].
	pub block: Option<u32>,
	/// The fence language as written (empty for none).
	pub lang:  &'b str,
	/// The code.
	pub text:  &'b str,
}

/// A code block kit drew itself (not [`Hooks::on_code`]), recorded with
/// [`Hooks::fences`]: the host may add controls to its head and content
/// under its code (stencil-surface's Run).
#[derive(Clone, Debug)]
pub struct Fence {
	/// Its position among the source's code blocks, from 0: the same in
	/// every render of the source, whatever a window mounts.
	pub index: u32,
	/// `div.code`.
	pub card:  NodeId,
	/// `div.code-head`: the language label, then Copy.
	pub head:  NodeId,
	/// The Copy button.
	pub copy:  NodeId,
	/// The fence language, lowercased (empty for none).
	pub lang:  String,
	/// The source holding the code (shared with the Copy button).
	text:      Arc<str>,
	/// The code's bytes in `text`.
	range:     Range<usize>,
}

impl Fence {
	/// The code.
	pub fn code(&self) -> &str {
		&self.text[self.range.clone()]
	}
}

/// The host's callbacks for a render.
pub struct Hooks<A: 'static> {
	/// Copy button clicked (receives the code).
	pub on_copy:      Option<OnCopy<A>>,
	/// Mermaid figure's Open button or drawing clicked (no button without
	/// it).
	pub on_open:      Option<OnOpen<A>>,
	/// A complete SVG figure's drawing clicked, to show it large (without it
	/// the drawing takes no click).
	pub on_zoom:      Option<OnZoom<A>>,
	/// Draws prose text in place of a plain text node (ignored with a
	/// [`Sink`], whose runs map to plain text nodes).
	pub on_prose:     Option<OnProse<A>>,
	/// Draws a code span's text in place of a plain text node (ignored
	/// with a [`Sink`], as [`Hooks::on_prose`]).
	pub on_code_span: Option<OnCodeSpan<A>>,
	/// Resolves images (without it every image shows its chip).
	pub on_image:     Option<OnImage<A>>,
	/// Task box toggled (with it the boxes are toggles).
	pub on_task:      Option<OnTask<A>>,
	/// Mounts a code block's view instead of the static one.
	pub on_code:      Option<OnCode<A>>,
	/// Records the code blocks kit draws itself, for a host adding its own
	/// controls to them ([`MarkdownHandle::take_fences`]).
	pub fences:       bool,
	/// Complete figures get a Source toggle showing their fence's code in
	/// place of the drawing and a Copy button ([`Builder::figure_tools`]).
	pub sources:      bool,
}

impl<A: 'static> Default for Hooks<A> {
	fn default() -> Self {
		Self {
			on_copy:      None,
			on_open:      None,
			on_zoom:      None,
			on_prose:     None,
			on_code_span: None,
			on_image:     None,
			on_task:      None,
			on_code:      None,
			fences:       false,
			sources:      false,
		}
	}
}

impl<A: 'static> Clone for Hooks<A> {
	fn clone(&self) -> Self {
		Self {
			on_copy:      self.on_copy.clone(),
			on_open:      self.on_open.clone(),
			on_zoom:      self.on_zoom.clone(),
			on_prose:     self.on_prose.clone(),
			on_code_span: self.on_code_span.clone(),
			on_image:     self.on_image.clone(),
			on_task:      self.on_task.clone(),
			on_code:      self.on_code.clone(),
			fences:       self.fences,
			sources:      self.sources,
		}
	}
}

/// Where a mapped render records its DOM (see [`Builder::sink`]).
pub struct Sink<'m> {
	/// The parsed source (runs index it).
	pub src:    &'m str,
	/// The parse's source map.
	pub map:    &'m SourceMap,
	/// Per run drawn: `(node, run, at)`. A text run is drawn by a text node,
	/// starting `at` bytes into its text (several runs may share a node); an
	/// atom or hard break by its element, `at` 0. Markers are not drawn.
	pub runs:   &'m mut Vec<(NodeId, u32, u32)>,
	/// Per block: `(element, block)` — its outermost element (a tight item's
	/// leading paragraph: the item's `span.li-t`).
	pub blocks: &'m mut Vec<(NodeId, u32)>,
}

/// What a build produced beyond the DOM.
#[derive(Default)]
pub struct Built {
	/// Top-level headings as `(slug, element)`.
	pub headings:       Vec<(String, NodeId)>,
	/// The mermaid figures, in source order.
	pub figures:        Vec<Figure>,
	/// Images still waiting for the host.
	pub images:         Images,
	/// A mermaid fence the source leaves open was drawn as code.
	pub held:           bool,
	/// Mounted code bytes within an explicitly supplied source backing.
	/// Other constructs are mapped by the read-only view's prepared rows.
	pub visible_source: Option<Range<usize>>,
	/// Mounted source rows, for precise read-only find/reveal glyph scoping.
	pub source_rows:    Vec<(Range<usize>, NodeId)>,
	/// A spacer stands in for content by an estimated height: the DOM is
	/// not yet as tall as the content.
	pub estimated:      bool,
	/// A mounted line of a windowed code block, whose height every line
	/// shares: the spacers of the lines not mounted take it once measured.
	pub code_line:      Option<NodeId>,
	/// The code blocks drawn, with [`Hooks::fences`].
	pub fences:         Vec<Fence>,
}

/// A drawn mermaid figure.
#[derive(Clone, Debug)]
pub struct Figure {
	/// Its `figure.mfig`.
	pub el:      NodeId,
	/// Its diagram.
	pub diagram: DiagramHandle,
	/// The mermaid source it draws.
	pub source:  Rc<str>,
}

/// One image element and what it shows.
struct Slot {
	/// The `span.md-img`.
	el:    NodeId,
	/// Its source as written.
	src:   Rc<str>,
	/// Its alt text (the chip's label).
	alt:   Rc<str>,
	/// The painted frame, once one is mounted.
	frame: Option<NodeId>,
}

/// The images of a build still waiting for their host.
#[derive(Default)]
pub struct Images(Vec<Slot>);

impl Images {
	/// Whether none is waiting.
	pub const fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	/// How many are waiting.
	pub const fn len(&self) -> usize {
		self.0.len()
	}

	/// Asks the host again for every waiting image (after it reported a
	/// decode landing) and updates those that changed in place; element ids
	/// stay. Images whose element was removed are forgotten.
	pub fn refresh<A: HasUi>(&mut self, ui: &mut Ui<A>, hooks: &Hooks<A>) {
		let Some(on_image) = &hooks.on_image else {
			return;
		};
		self.0.retain_mut(|slot| {
			if !ui.contains(slot.el) {
				return false;
			}
			let picture = on_image(ui, &slot.src);
			let loading = matches!(picture, Picture::Loading { .. });
			show(ui, slot, picture);
			loading
		});
	}
}

/// Shows `picture` in an image slot.
fn show<A: 'static>(ui: &mut Ui<A>, slot: &mut Slot, picture: Picture) {
	let size = match &picture {
		Picture::Ready { size, .. } | Picture::Loading { size: Some(size) } => Some(*size),
		Picture::Vector { svg } => Some(svg.size()),
		Picture::Loading { size: None } | Picture::Missing => None,
	};
	let loading = matches!(picture, Picture::Loading { .. });
	ui.toggle_class(slot.el, "loading", loading);
	ui.toggle_class(slot.el, "missing", picture == Picture::Missing);
	let Some(size) = size else {
		if slot.frame.take().is_some() || ui.children(slot.el).is_empty() {
			ui.clear_children(slot.el);
			ui.toggle_class(slot.el, "framed", false);
			let svg = super::decorative_icon(ui, Icon::Image, slot.el);
			ui.add_class(svg, "ico");
			let label = ui.create(Tag::Span);
			ui.add_class(label, "md-img-alt");
			ui.append_text(label, &slot.alt);
			ui.append(slot.el, label);
		}
		return;
	};
	let frame = if let Some(frame) = slot.frame {
		frame
	} else {
		ui.clear_children(slot.el);
		ui.toggle_class(slot.el, "framed", true);
		// An `img` is replaced content: its intrinsic size keeps the ratio as
		// the column narrows it.
		let frame = ui.create(Tag::Img);
		ui.add_class(frame, "md-img-frame");
		ui.set_attr(frame, "aria-hidden", "true");
		ui.append(slot.el, frame);
		slot.frame = Some(frame);
		frame
	};
	ui.set_intrinsic(frame, Some(size));
	let painter = match picture {
		Picture::Ready { key, .. } => Some(Rc::new(move |cx: &mut PaintCx<'_>| {
			if let Some(image) = cx.image(key) {
				cx.scene.image(
					cx.content,
					gfx::Radii::all(IMAGE_RADIUS * cx.style.zoom()),
					image,
					1.0,
					cx.image_sampling(),
				);
			}
		}) as stencil_ui::Painter),
		Picture::Vector { svg } => Some(Rc::new(move |cx: &mut PaintCx<'_>| {
			cx.scene
				.push_clip(cx.content, gfx::Radii::all(IMAGE_RADIUS * cx.style.zoom()));
			svg.draw(cx.scene, cx.content, None);
			cx.scene.pop_clip();
		}) as stencil_ui::Painter),
		_ => None,
	};
	ui.set_painter(frame, painter);
}

/// A rendered markdown document: `<div class="md">…</div>`.
pub struct MarkdownView<A: 'static> {
	/// Markdown source.
	source:     String,
	/// Drop a leading `# ` title (the doc view shows it separately).
	skip_title: bool,
	/// Host callbacks.
	hooks:      Hooks<A>,
	/// The source is still arriving.
	streaming:  bool,
	/// The whole document's definitions (the source is a chunk of it).
	defs:       Rc<Definitions>,
	/// A finite interval in document-local CSS px; absent for full captures.
	window:     Option<Range<f32>>,
	/// What an earlier view of the same source measured.
	measures:   Option<Measures>,
}

impl<A: 'static> Default for MarkdownView<A> {
	fn default() -> Self {
		Self {
			source:     String::new(),
			skip_title: false,
			hooks:      Hooks::default(),
			streaming:  false,
			defs:       Rc::default(),
			window:     None,
			measures:   None,
		}
	}
}

impl<A: 'static> MarkdownView<A> {
	/// Mounts only content near this document-local CSS-pixel interval.
	/// Omit this for standalone documents and full headless captures.
	#[must_use]
	pub const fn window(mut self, window: Range<f32>) -> Self {
		self.window = Some(window);
		self
	}

	/// Starts a windowed view from what an earlier one measured
	/// ([`MarkdownHandle::measures`]): its sections keep the extents they
	/// were laid out at instead of standing in by estimates, so a view
	/// mounted again is as tall, and its content where it was.
	#[must_use]
	pub fn measures(mut self, measures: Measures) -> Self {
		self.measures = Some(measures);
		self
	}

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
		self.hooks.on_copy = Some(Rc::new(f));
		self
	}

	/// Sets the Open callback (receives the mermaid index, source and the
	/// `<figure>`); the figures have an Open button only with one.
	#[must_use]
	pub fn on_open(mut self, f: impl Fn(&mut A, usize, &str, NodeId) + 'static) -> Self {
		self.hooks.on_open = Some(Rc::new(f));
		self
	}

	/// Sets the callback a click on a complete SVG figure's drawing calls
	/// with its `<figure>` ([`OnZoom`]), for the host to show it large.
	#[must_use]
	pub fn on_zoom(mut self, f: impl Fn(&mut A, NodeId) + 'static) -> Self {
		self.hooks.on_zoom = Some(Rc::new(f));
		self
	}

	/// Draws prose text (paragraphs, headings, list items, emphasis and link
	/// text; not code, math or raw HTML) through `f`, which appends it to the
	/// given element: stencil-surface styles omp's inline tokens and Nerd
	/// icons this way.
	#[must_use]
	pub fn on_prose(mut self, f: impl Fn(&mut Ui<A>, NodeId, &str) + 'static) -> Self {
		self.hooks.on_prose = Some(Rc::new(f));
		self
	}

	/// Draws code span text through `f`, which appends it to the span's
	/// `code` element (after a color chip): stencil-surface turns file
	/// paths into links this way.
	#[must_use]
	pub fn on_code_span(mut self, f: impl Fn(&mut Ui<A>, NodeId, &str) + 'static) -> Self {
		self.hooks.on_code_span = Some(Rc::new(f));
		self
	}

	/// Resolves images through `f` (see [`OnImage`]); the handle's
	/// [`MarkdownHandle::refresh_images`] shows those that arrive later.
	#[must_use]
	pub fn on_image(mut self, f: impl Fn(&mut Ui<A>, &str) -> Picture + 'static) -> Self {
		self.hooks.on_image = Some(Rc::new(f));
		self
	}

	/// Makes task boxes toggles reporting to `f`.
	#[must_use]
	pub fn on_task(mut self, f: impl Fn(&mut A, TaskToggle) + 'static) -> Self {
		self.hooks.on_task = Some(Rc::new(f));
		self
	}

	/// Resolves reference links against the whole document's definitions
	/// too (the source is one chunk of it).
	#[must_use]
	pub fn definitions(mut self, defs: Rc<Definitions>) -> Self {
		self.defs = defs;
		self
	}

	/// Marks the source as still arriving: a mermaid fence it ends inside
	/// renders as a `mermaid` code block instead of a figure.
	#[must_use]
	pub const fn streaming(mut self, streaming: bool) -> Self {
		self.streaming = streaming;
		self
	}

	/// Records the code blocks each render draws ([`Hooks::fences`]), for
	/// [`MarkdownHandle::take_fences`].
	#[must_use]
	pub const fn fences(mut self, fences: bool) -> Self {
		self.hooks.fences = fences;
		self
	}

	/// Gives complete SVG, 3D and mermaid figures a Source toggle and a Copy
	/// button ([`Hooks::sources`]).
	#[must_use]
	pub const fn sources(mut self, sources: bool) -> Self {
		self.hooks.sources = sources;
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
	/// The mermaid figures, in source order.
	pub figures:  Vec<Figure>,
	/// Code highlights retained across source updates, in fence order.
	highlights:   Vec<highlight::Fill>,
	/// Images still waiting for the host.
	images:       Images,
	/// Parse options of the current source.
	skip_title:   bool,
	/// Host callbacks.
	hooks:        Hooks<A>,
	/// The source is still arriving.
	streaming:    bool,
	/// The last render drew an open mermaid fence as code.
	held:         bool,
	/// The whole document's definitions.
	defs:         Rc<Definitions>,
	/// Source retained for scrolling without asking the host to resend it.
	source:       Arc<str>,
	/// The current finite content interval (absent means full rendering).
	window:       Option<Range<f32>>,
	/// Source-row preparation and measured heights retained across scrolls.
	prepared:     window::Prepared,
	/// Source-byte intervals of the mounted rich-content rows.
	source_rows:  Vec<(Range<usize>, NodeId)>,
	/// The code blocks the last render drew, until taken.
	fences:       Vec<Fence>,
}

impl<A: 'static> Handle for MarkdownHandle<A> {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: 'static> MarkdownHandle<A> {
	/// What the view has measured of its content, for the view that mounts
	/// it again after a host lets this one go ([`MarkdownView::measures`]).
	#[must_use]
	pub fn measures(&self) -> Measures {
		self.prepared.measures(&self.source)
	}
}

impl<A: HasUi> MarkdownHandle<A> {
	/// Sets whether the source is still arriving (see
	/// [`MarkdownView::streaming`]) for the next [`Self::set_source`].
	pub const fn set_streaming(&mut self, streaming: bool) {
		self.streaming = streaming;
	}

	/// Sets the whole document's definitions (see
	/// [`MarkdownView::definitions`]) for the next [`Self::set_source`].
	pub fn set_definitions(&mut self, defs: Rc<Definitions>) {
		self.defs = defs;
	}

	/// The code blocks drawn since the last call, with
	/// [`MarkdownView::fences`]: every render draws them anew (a source
	/// change, a window that mounts other rows), and the elements of those
	/// before it are gone.
	pub fn take_fences(&mut self) -> Vec<Fence> {
		std::mem::take(&mut self.fences)
	}

	/// Whether the last render drew a mermaid fence the source leaves open
	/// as code: rendering it again with streaming off draws the figure.
	#[must_use]
	pub const fn holds_diagram(&self) -> bool {
		self.held
	}

	/// Shows the images whose pixels arrived since they were drawn (call it
	/// when the host's decodes land).
	pub fn refresh_images(&mut self, ui: &mut Ui<A>) {
		self.images.refresh(ui, &self.hooks);
	}

	/// Changes the finite content interval without changing the source.
	/// `None` restores full rendering, including every source row.
	pub fn set_window(&mut self, ui: &mut Ui<A>, window: Option<Range<f32>>) {
		let measured = self.prepared.measure(ui, self.root);
		let painted = self.prepared.allow_overscan(ui);
		if self.window == window && !measured && !painted {
			return;
		}
		// A build that would mount the rows already mounted keeps their DOM:
		// a move within them, or measurements and overscan that bring no row
		// in or out (a streaming block measured after each append).
		let held = self.window.is_some() && window.as_ref().is_some_and(|w| self.prepared.holds(w));
		self.window = window;
		if held {
			return;
		}
		if self.window.is_some() && self.prepared.is_empty() {
			self.prepared = window::Prepared::new(&self.source, self.streaming);
		}
		self.render(ui);
	}

	/// Whether the DOM is as tall as the content: drawn whole, or windowed
	/// with every spacer standing in by measured extents. A host recording
	/// the view's height as the content's should only take it then.
	#[must_use]
	pub const fn exact(&self) -> bool {
		self.window.is_none() || self.prepared.exact()
	}

	/// The host should schedule another render after the first visible paint
	/// so the next `set_window` can mount overscan without blocking activation.
	#[must_use]
	pub fn window_pending(&self) -> bool {
		self.window.as_ref().is_some_and(|r| r.end > r.start) && self.prepared.pending()
	}

	/// Estimated document-local y of a source byte. The host can scroll to
	/// this position, then call `set_window` to materialize a find match.
	#[must_use]
	pub fn source_y(&self, offset: usize) -> f32 {
		self.prepared.source_y(offset)
	}

	/// Materializes an offscreen source position and returns the local scroll
	/// origin. Corrects an estimated jump against the mounted byte interval,
	/// rather than highlighting an unrelated visible occurrence.
	pub fn reveal_source(&mut self, ui: &mut Ui<A>, offset: usize, height: f32) -> f32 {
		if self.window.is_none() {
			if self.prepared.is_empty() {
				self.prepared = window::Prepared::new(&self.source, self.streaming);
			}
			return self.source_y(offset);
		}
		self.prepared.measure(ui, self.root);
		let target = offset.min(self.source.len().saturating_sub(1));
		let height = height.max(1.0);
		let mut low = 0.0;
		let mut high = self.prepared.height().max(height);
		let mut y = (self.source_y(target) - height * 0.25).max(0.0).min(high);
		loop {
			self.set_window(ui, Some(y..y + height));
			let visible = self.visible_source();
			if visible.contains(&target) || high - low <= 1.0 {
				return y;
			}
			if !visible.is_empty() && target < visible.start {
				high = y;
			} else {
				low = y;
			}
			let next = f32::midpoint(low, high);
			if next == y {
				return y;
			}
			y = next;
		}
	}

	/// Source bytes represented by the mounted body window. Full captures
	/// return the whole source; an empty finite window returns an empty range.
	#[must_use]
	pub fn visible_source(&self) -> Range<usize> {
		if self.window.is_none() {
			0..self.source.len()
		} else {
			self.prepared.visible_source()
		}
	}

	/// The mounted code/list/table row drawing this source byte. Scope a
	/// find highlight to this element, excluding Copy buttons and headers;
	/// the returned range lets the host count occurrences within that row.
	#[must_use]
	pub fn source_row(&self, offset: usize) -> Option<(Range<usize>, NodeId)> {
		self
			.source_rows
			.iter()
			.find(|(range, _)| range.contains(&offset))
			.cloned()
	}

	/// The complete source, never the mounted subset.
	#[must_use]
	pub fn source(&self) -> &str {
		&self.source
	}

	/// Re-renders the document from `source`, retaining the content window
	/// and the measured heights of what the old and new source share.
	pub fn set_source(&mut self, ui: &mut Ui<A>, source: &str) {
		let _span = tracing::trace_span!("markdown_set_source", bytes = source.len()).entered();
		if self.source.as_ref() != source {
			if self.window.is_some() {
				self.prepared.revise(&self.source, source, self.streaming);
			} else {
				self.prepared = window::Prepared::default();
			}
			self.source = Arc::from(source);
		}
		self.render(ui);
	}

	/// Rebuilds only the prepared visible rows; all DOM work stays on the UI
	/// thread.
	fn render(&mut self, ui: &mut Ui<A>) {
		ui.clear_children(self.root);
		let opts = Options { skip_title: self.skip_title, ..Options::default() };
		let built = if let Some(range) = self.window.clone() {
			self.prepared.build(
				ui,
				self.root,
				&self.source,
				opts,
				&self.defs,
				&self.hooks,
				&mut self.highlights,
				self.streaming,
				range,
			)
		} else {
			let doc = stencil_markdown::parse_with(&self.source, &opts, &self.defs);
			let mut builder =
				Builder::new(ui, &self.hooks, &mut self.highlights).streaming(self.streaming);
			builder.backing = Some(Arc::clone(&self.source));
			builder.build(self.root, &doc)
		};
		self.headings = built.headings;
		self.figures = built.figures;
		self.images = built.images;
		self.held = built.held;
		self.source_rows = built.source_rows;
		self.fences = built.fences;
	}
}

impl<A: HasUi> Component<A> for MarkdownView<A> {
	type Handle = MarkdownHandle<A>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> MarkdownHandle<A> {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "md");
		ui.append(parent, root);
		let source: Arc<str> = Arc::from(self.source);
		let prepared = if self.window.is_some() {
			let mut prepared = window::Prepared::new(&source, self.streaming);
			if let Some(measures) = &self.measures {
				prepared.restore(&source, measures);
			}
			prepared
		} else {
			window::Prepared::default()
		};
		let mut handle = MarkdownHandle {
			root,
			headings: Vec::new(),
			figures: Vec::new(),
			highlights: Vec::new(),
			images: Images::default(),
			skip_title: self.skip_title,
			hooks: self.hooks,
			streaming: self.streaming,
			held: false,
			defs: self.defs,
			source,
			window: self.window,
			prepared,
			source_rows: Vec::new(),
			fences: Vec::new(),
		};
		handle.render(ui);
		handle
	}
}

/// Builds a parsed document's DOM (the one renderer of kit markdown).
pub struct Builder<'b, A: 'static> {
	/// Target UI.
	ui:          &'b mut Ui<A>,
	/// Host callbacks.
	hooks:       &'b Hooks<A>,
	/// Cached highlights in code-block order.
	highlights:  &'b mut Vec<highlight::Fill>,
	/// The source is still arriving.
	streaming:   bool,
	/// Where a mapped render records its DOM.
	sink:        Option<Sink<'b>>,
	/// What the build produced.
	out:         Built,
	/// The next highlighted code block.
	code_index:  usize,
	/// The next source table, including tables with no mounted DOM.
	table_index: usize,
	/// The next block of the source map.
	block:       u32,
	/// The next run of the current leaf.
	run:         usize,
	/// The next task item.
	task:        u32,
	/// The next source code block ([`Fence::index`]).
	fence:       u32,
	/// Finite bounds within the document.
	window:      Option<Range<f32>>,
	/// A code line's measured height (px); `None`: estimated.
	code_line:   Option<f32>,
	/// Estimated vertical position of the current block.
	y:           f32,
	/// Owned source backing borrowed fence text and Copy callbacks.
	backing:     Option<Arc<str>>,
}

impl<'b, A: HasUi> Builder<'b, A> {
	/// A builder into `ui` with the host's `hooks`, keeping code highlights
	/// in `highlights` (reused by the next build of the same view).
	pub fn new(
		ui: &'b mut Ui<A>,
		hooks: &'b Hooks<A>,
		highlights: &'b mut Vec<highlight::Fill>,
	) -> Self {
		Self {
			ui,
			hooks,
			highlights,
			streaming: false,
			sink: None,
			out: Built::default(),
			code_index: 0,
			table_index: 0,
			block: 0,
			run: 0,
			task: 0,
			fence: 0,
			window: None,
			code_line: None,
			y: 0.0,
			backing: None,
		}
	}

	/// Windows code lines at a measured line height (px) rather than the
	/// estimate.
	#[must_use]
	const fn code_line(mut self, height: Option<f32>) -> Self {
		self.code_line = height;
		self
	}

	/// Marks the source as still arriving (see [`MarkdownView::streaming`]).
	#[must_use]
	pub const fn streaming(mut self, streaming: bool) -> Self {
		self.streaming = streaming;
		self
	}

	/// Bounds mounting within document-local CSS-pixel coordinates.
	/// A mapped editor render remains full: its sink owns every caret stop.
	#[must_use]
	pub const fn window(mut self, window: Range<f32>) -> Self {
		self.window = Some(window);
		self
	}

	/// Records the DOM of every block and run of the document's source map
	/// (the document must be the map's parse).
	#[must_use]
	pub const fn sink(mut self, sink: Sink<'b>) -> Self {
		self.sink = Some(sink);
		self
	}

	/// Appends `doc`'s blocks to `parent`.
	pub fn build(mut self, parent: NodeId, doc: &Document<'_>) -> Built {
		let _span = tracing::trace_span!("markdown_build", blocks = doc.blocks.len()).entered();
		for block in &doc.blocks {
			let el = self.block(parent, block);
			if let Block::Heading { id, .. } = block {
				self.out.headings.push((id.clone(), el));
			}
		}
		self.highlights.truncate(self.code_index);
		debug_assert!(
			self
				.sink
				.as_ref()
				.is_none_or(|s| self.block as usize == s.map.blocks.len()),
			"the document is the source map's parse"
		);
		self.out
	}

	/// Takes the next block of the source map (a leaf's runs start being
	/// consumed); `None` without a sink.
	fn enter(&mut self) -> Option<u32> {
		let index = self.block;
		self.block += 1;
		let sink = self.sink.as_ref()?;
		let span = sink.map.blocks.get(index as usize)?;
		if span.kind.is_leaf() {
			self.run = span.runs.start as usize;
		}
		Some(index)
	}

	/// Records `el` as the element of block `index`.
	fn record(&mut self, el: NodeId, index: Option<u32>) {
		if let (Some(sink), Some(index)) = (&mut self.sink, index) {
			sink.blocks.push((el, index));
		}
	}

	/// Appends a `tag` element with `classes` to `parent`.
	fn el(&mut self, parent: NodeId, tag: Tag, classes: &[&str]) -> NodeId {
		let node = self.ui.create(tag);
		for class in classes {
			self.ui.add_class(node, class);
		}
		self.ui.append(parent, node);
		node
	}

	/// Appends a text node that is not source text (skipping empty text, as
	/// `innerHTML` creates none).
	fn text(&mut self, parent: NodeId, text: &str) {
		if !text.is_empty() {
			self.ui.append_text(parent, text);
		}
	}

	/// Records borrowed source bytes without allocating a source-map tree.
	fn visible_text(&mut self, text: &str) {
		if text.is_empty() {
			return;
		}
		let Some(source) = &self.backing else {
			return;
		};
		let Some(start) = (text.as_ptr() as usize).checked_sub(source.as_ptr() as usize) else {
			return;
		};
		let end = start.saturating_add(text.len());
		if end > source.len() {
			return;
		}
		match &mut self.out.visible_source {
			Some(range) => {
				range.start = range.start.min(start);
				range.end = range.end.max(end);
			},
			None => self.out.visible_source = Some(start..end),
		}
	}

	/// Appends a text node drawing source text: with a sink, it records the
	/// text runs it draws (skipping the markers between them).
	fn source_text(&mut self, parent: NodeId, text: &str) {
		self.visible_text(text);
		if text.is_empty() {
			return;
		}
		let node = self.ui.append_text(parent, text);
		let Some(sink) = &mut self.sink else {
			return;
		};
		let len = u32::try_from(text.len()).unwrap_or(u32::MAX);
		let mut at = 0;
		while at < len {
			let Some(run) = sink.map.runs.get(self.run) else {
				debug_assert!(false, "text past the source map's runs");
				return;
			};
			if run.is_text() {
				sink
					.runs
					.push((node, u32::try_from(self.run).unwrap_or(u32::MAX), at));
				at += run.width(sink.src);
			} else {
				debug_assert!(run.kind == RunKind::Marker, "text drawn over {:?}", run.kind);
			}
			self.run += 1;
		}
	}

	/// Records `el` as drawing the next atom or hard break (skipping
	/// markers).
	fn unit(&mut self, el: NodeId) {
		let Some(sink) = &mut self.sink else {
			return;
		};
		while let Some(run) = sink.map.runs.get(self.run) {
			self.run += 1;
			if run.kind != RunKind::Marker {
				debug_assert!(!run.is_text(), "an element drawn over text");
				sink
					.runs
					.push((el, u32::try_from(self.run - 1).unwrap_or(u32::MAX), 0));
				return;
			}
		}
		debug_assert!(false, "an element past the source map's runs");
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
		let top = self.y;
		let height = window::block_height(block, self.streaming);
		if self.sink.is_none() && !window::intersects(self.window.as_ref(), top, height) {
			self.skip(block);
			self.y += height;
			self.out.estimated = true;
			return self.spacer(parent, Tag::Div, height);
		}
		let index = self.enter();
		let el = match block {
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
			Block::Code { lang, text } => {
				let hooked = self
					.hooks
					.on_code
					.clone()
					.and_then(|f| f(self.ui, &CodeBlock { block: index, lang, text }, parent));
				let el = hooked.unwrap_or_else(|| self.code(parent, lang, text, true));
				self.fence += 1;
				el
			},
			Block::Svg { source, closed } => self.svg(parent, index, source, *closed),
			Block::Model { lang, source, closed } => self.model(parent, index, lang, source, *closed),
			Block::Mermaid { source, closed: false, .. } if self.streaming => {
				self.out.held = true;
				let wrap = self.code(parent, "mermaid", source, false);
				self.unit(wrap);
				wrap
			},
			Block::Mermaid { index: m, source, .. } => {
				let fig = self.mermaid(parent, *m, source);
				self.unit(fig);
				fig
			},
			Block::Math { tex } => {
				let wrap = self.el(parent, Tag::Div, &["math-display"]);
				self.formula(wrap, tex, Style::Display);
				self.unit(wrap);
				wrap
			},
			Block::Html(html) => {
				let div = self.el(parent, Tag::Div, &["md-html"]);
				self.text(div, html);
				self.unit(div);
				div
			},
			Block::Rule => self.el(parent, Tag::Hr, &[]),
		};
		self.record(el, index);
		self.y = top + height;
		el
	}

	/// Advances stable block/task/fence ordinals without preparing invisible
	/// DOM.
	fn skip(&mut self, block: &Block) {
		self.block += 1;
		match block {
			Block::Code { .. } => self.fence += 1,
			Block::List { items, .. } => {
				for item in items {
					self.block += 1;
					self.task += u32::from(item.task.is_some());
					for block in &item.blocks {
						self.skip(block);
					}
				}
			},
			Block::Quote(blocks) | Block::Callout { blocks, .. } => {
				for block in blocks {
					self.skip(block);
				}
			},
			Block::Table { .. } => self.table_index += 1,
			_ => {},
		}
	}

	/// A non-selectable estimate for rows that have no mounted body.
	fn spacer(&mut self, parent: NodeId, tag: Tag, height: f32) -> NodeId {
		let el = self.el(parent, tag, &["md-window-space"]);
		self.ui.set_attr(el, "aria-hidden", "true");
		self.ui.set_style(
			el,
			format!(
				"display:block;height:{height}px;margin:0;padding:0;pointer-events:none;user-select:\
				 none"
			),
		);
		el
	}

	/// `renderList`: `ul`/`ol[start]` (`.tasks`), `li` (`.task[.done]` with a
	/// check box: a read-only `role="checkbox"`, or a toggle with
	/// [`Hooks::on_task`]) around `span.li-t`.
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
		let mut gap = 0.0;
		for (k, item) in (0_u64..).zip(items) {
			let height = window::item_height(item, shape.tight, self.streaming);
			let top = self.y;
			if self.sink.is_none() && !window::intersects(self.window.as_ref(), top, height) {
				self.block += 1;
				self.task += u32::from(item.task.is_some());
				for block in &item.blocks {
					self.skip(block);
				}
				self.y += height;
				gap += height;
				continue;
			}
			if gap > 0.0 {
				self.out.estimated = true;
				self.spacer(list, Tag::Div, gap);
				gap = 0.0;
			}
			let index = self.enter();
			let (li, cb) = match item.task {
				Some(true) => {
					let li = self.el(list, Tag::Li, &["task", "done"]);
					let cb = self.el(li, Tag::Span, &["cb", "on"]);
					self.icon(cb, Icon::Check, &[]);
					self.checkbox(cb, true, index);
					(li, Some(cb))
				},
				Some(false) => {
					let li = self.el(list, Tag::Li, &["task"]);
					let cb = self.el(li, Tag::Span, &["cb"]);
					self.checkbox(cb, false, index);
					(li, Some(cb))
				},
				None => (self.el(list, Tag::Li, &[]), None),
			};
			self.record(li, index);
			if let Some(n) = first.or_else(|| {
				(self.window.is_some() && self.sink.is_none())
					.then_some(start)
					.flatten()
			}) {
				// stencil-ui numbers markers from 1 and ignores `start`: the
				// marker text is the item's own `list-style-type` string.
				self.ui.set_style(
					li,
					InlineStyle::new()
						.with(P::ListStyleType, Value::Str(format!("{}. ", n.saturating_add(k)))),
				);
			}
			let t = self.el(li, Tag::Span, &["li-t"]);
			let mut blocks = item.blocks.iter();
			match item.blocks.first() {
				Some(Block::Paragraph(content)) if shape.tight => {
					blocks.next();
					let para = self.enter();
					self.content(t, content);
					self.record(t, para);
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
			self.y = top + height;
		}
		if gap > 0.0 {
			self.out.estimated = true;
			self.spacer(list, Tag::Div, gap);
		}
		list
	}

	/// Makes a task's check box a checkbox in `checked` state: read-only, or
	/// with [`Hooks::on_task`] a focusable toggle (click or Space) for list
	/// item `block`.
	fn checkbox(&mut self, cb: NodeId, checked: bool, block: Option<u32>) {
		self.ui.set_attr(cb, "role", "checkbox");
		self
			.ui
			.set_attr(cb, "aria-checked", if checked { "true" } else { "false" });
		let index = self.task;
		self.task += 1;
		let Some(f) = self.hooks.on_task.clone() else {
			self.ui.set_attr(cb, "aria-readonly", "true");
			return;
		};
		self.ui.set_attr(cb, "tabindex", "0");
		self.ui.add_class(cb, "toggle");
		let toggle = TaskToggle { el: cb, index, block, checked: !checked };
		let on_click = Rc::clone(&f);
		self
			.ui
			.on(cb, EventKind::Click, move |app: &mut A, _| on_click(app, toggle));
		self.ui.on(cb, EventKind::KeyDown, move |app: &mut A, ev| {
			if matches!(ev.key, Some(Key::Space)) && !(ev.mods.meta || ev.mods.ctrl || ev.mods.alt) {
				ev.prevent();
				ev.stop();
				f(app, toggle);
			}
		});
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
		if self.window.is_some() {
			self
				.ui
				.set_attr(table, "data-md-table", self.table_index.to_string());
		}
		self.table_index += 1;
		let thead = self.el(table, Tag::Thead, &[]);
		let tr = self.el(thead, Tag::Tr, &[]);
		for (k, content) in head.iter().enumerate() {
			let th = self.cell(tr, Tag::Th, align.get(k).copied());
			self.content(th, content);
		}
		let tbody = self.el(table, Tag::Tbody, &[]);
		self.y += window::TABLE_HEAD;
		let mut gap = 0.0;
		for row in rows {
			let height = window::table_row_height(row);
			let top = self.y;
			self.y += height;
			if self.sink.is_none() && !window::intersects(self.window.as_ref(), top, height) {
				gap += height;
				continue;
			}
			if gap > 0.0 {
				self.table_space(tbody, head.len(), gap);
				gap = 0.0;
			}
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
						self.source_text(pill, text);
					},
				}
			}
		}
		if gap > 0.0 {
			self.table_space(tbody, head.len(), gap);
		}
		wrap
	}

	/// One spanning empty row, not a cell for every invisible row.
	fn table_space(&mut self, parent: NodeId, columns: usize, height: f32) {
		self.out.estimated = true;
		let tr = self.el(parent, Tag::Tr, &["md-window-space"]);
		self.ui.set_attr(tr, "aria-hidden", "true");
		let td = self.el(tr, Tag::Td, &[]);
		self.ui.set_attr(td, "colspan", columns.to_string());
		self
			.ui
			.set_style(td, format!("height:{height}px;padding:0;border:0"));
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
	/// line (newlines between them), highlighted in the background; `mapped`:
	/// the lines are the block's source text (a code block, recorded as a
	/// [`Fence`] with [`Hooks::fences`]).
	fn code(&mut self, parent: NodeId, lang: &str, text: &str, mapped: bool) -> NodeId {
		let wrap = self.el(parent, Tag::Div, &["code"]);
		let head = self.el(wrap, Tag::Div, &["code-head"]);
		let label = self.el(head, Tag::Span, &[]);
		let lang = lang.to_ascii_lowercase();
		self.text(label, if lang.is_empty() { "text" } else { &lang });
		let (full, copied) = if let Some(source) = &self.backing {
			let start = (text.as_ptr() as usize).checked_sub(source.as_ptr() as usize);
			if let Some(start) = start.filter(|&start| start + text.len() <= source.len()) {
				(Arc::clone(source), start..start + text.len())
			} else {
				(Arc::from(text), 0..text.len())
			}
		} else {
			(Arc::from(text), 0..text.len())
		};
		let copy = self.copy_button(head, None, Arc::clone(&full), copied.clone());
		self.ui.add_class(copy.root, "code-copy");
		let pre = self.el(wrap, Tag::Pre, &[]);
		let code = self.el(pre, Tag::Code, &[]);
		let finite = self.window.is_some() && self.sink.is_none();
		if finite {
			// Windowed lines and their spacers are blocks: inside the inline
			// `code` they would line up side by side on one row.
			self.ui.set_style(code, "display:block");
		}
		let mut targets = Vec::new();
		let mut lines = Vec::new();
		let mut gap = 0.0;
		let mut drawn = false;
		let mut byte = copied.start;
		let line_h = self.code_line.unwrap_or(window::CODE_LINE);
		for (row, line) in text.split('\n').enumerate() {
			let source_line = byte..byte + line.len();
			byte += line.len() + 1;
			let top = self.y + window::CODE_HEAD;
			self.y += line_h;
			if self.sink.is_none() && !window::intersects(self.window.as_ref(), top, line_h) {
				gap += line_h;
				continue;
			}
			if gap > 0.0 {
				self.out.estimated |= self.code_line.is_none();
				self.spacer(code, Tag::Span, gap);
				gap = 0.0;
			}
			if drawn && !finite {
				if mapped {
					self.source_text(code, "\n");
				} else {
					self.ui.append_text(code, "\n");
				}
			}
			drawn = true;
			if self
				.backing
				.as_ref()
				.is_some_and(|source| Arc::ptr_eq(source, &full))
			{
				match &mut self.out.visible_source {
					Some(range) => range.end = source_line.end,
					None => self.out.visible_source = Some(source_line.clone()),
				}
			}
			let span = self.el(code, Tag::Span, &[]);
			if self
				.backing
				.as_ref()
				.is_some_and(|source| Arc::ptr_eq(source, &full))
			{
				self.out.source_rows.push((source_line, span));
			}
			if finite {
				if line.is_empty() {
					// An empty line keeps a line's height.
					self
						.ui
						.set_style(span, format!("display:block;min-height:{line_h}px"));
				} else {
					self.ui.set_style(span, "display:block");
					if self.out.code_line.is_none() {
						self.out.code_line = Some(span);
					}
				}
			}
			if mapped {
				self.source_text(span, line);
			} else {
				self.text(span, line);
			}
			if !lang.is_empty() {
				if finite {
					targets.push((row, span));
				} else {
					lines.push((span, line.to_owned()));
				}
			}
		}
		if gap > 0.0 {
			self.out.estimated |= self.code_line.is_none();
			self.spacer(code, Tag::Span, gap);
		}
		if mapped && self.hooks.fences {
			self.out.fences.push(Fence {
				index: self.fence,
				card: wrap,
				head,
				copy: copy.root,
				lang: lang.clone(),
				text: Arc::clone(&full),
				range: copied.clone(),
			});
		}
		if !lang.is_empty() {
			if self.code_index == self.highlights.len() {
				self.highlights.push(highlight::Fill::default());
			}
			if finite {
				self.highlights[self.code_index].set_window(
					self.ui,
					Grammar::Name(lang),
					Arc::clone(&full),
					copied,
					targets,
				);
			} else {
				self.highlights[self.code_index].set(self.ui, Grammar::Name(lang), lines);
			}
			self.code_index += 1;
		}
		wrap
	}

	/// Mounts a Copy button (led by `icon`) in `head` that hands
	/// `text[range]` to [`Hooks::on_copy`] and reads "Copied" for
	/// [`COPIED_MS`]: a code block's and a figure's.
	fn copy_button(
		&mut self,
		head: NodeId,
		icon: Option<Icon>,
		text: Arc<str>,
		range: Range<usize>,
	) -> ButtonHandle {
		let copy = Component::<A>::mount(
			Button::default()
				.label("Copy")
				.icon(icon)
				.sm(true)
				.quiet(true),
			self.ui,
			head,
		);
		let on_copy = self.hooks.on_copy.clone();
		self
			.ui
			.on(copy.root, EventKind::Click, move |app: &mut A, _| {
				let ui = app.ui();
				copy.set_label(ui, "Copied");
				ui.after(COPIED_MS, move |app: &mut A| {
					let ui = app.ui();
					if ui.contains(copy.label) {
						copy.set_label(ui, "Copy");
					}
				});
				if let Some(f) = &on_copy {
					f(app, &text[range.clone()]);
				}
			});
		copy
	}

	/// `figure.mfig[data-m]`: header (icon, kind, the Source toggle and Copy,
	/// Open when handled) and a natural-size diagram body (`div.mfig-body.mmd`,
	/// an image named by the kind, `.mfig-zoom` and opening as Open does when
	/// handled).
	fn mermaid(&mut self, parent: NodeId, index: usize, source: &str) -> NodeId {
		let fig = self.el(parent, Tag::Figure, &["mfig"]);
		self.ui.set_attr(fig, "data-m", index.to_string());
		let head = self.el(fig, Tag::Div, &["mfig-head"]);
		self.icon(head, Icon::Diagram, &[]);
		let kind = self.el(head, Tag::Span, &[]);
		let kind_name = mermaid_kind(source);
		self.text(kind, &format!("mermaid · {kind_name}"));
		self.el(head, Tag::Span, &["grow"]);
		self.figure_tools(fig, head, "mermaid", source);
		let source: Rc<str> = Rc::from(source);
		let on_open = self.hooks.on_open.clone();
		if let Some(f) = on_open.clone() {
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
			let source = Rc::clone(&source);
			self
				.ui
				.on(open.root, EventKind::Click, move |app: &mut A, _| f(app, index, &source, fig));
		}
		let body = self.el(fig, Tag::Div, &["mfig-body"]);
		if let Some(f) = on_open {
			self.ui.add_class(body, "mfig-zoom");
			let source = Rc::clone(&source);
			self
				.ui
				.on(body, EventKind::Click, move |app: &mut A, _| f(app, index, &source, fig));
		}
		let diagram = DiagramView::default()
			.source(&*source)
			.fit(DiagramFit::Natural)
			.label(format!("Mermaid {kind_name}"))
			.attach(self.ui, body);
		self.out.figures.push(Figure { el: fig, diagram, source });
		fig
	}

	/// Appends figure `fig`'s Source toggle (`button.mfig-source`) and Copy
	/// (`button.mfig-copy`) to `head` when the host asks for them
	/// ([`Hooks::sources`]). Pressed, the toggle shows the fence's `source`
	/// in place of the drawing (`figure.mfig.source`) as `pre.mfig-src`,
	/// highlighted as `lang` and built on the first press; its state lives in
	/// the DOM, so a figure drawn again (a new window mounting it, a restyle)
	/// shows its drawing. Copy hands `source` to [`Hooks::on_copy`].
	fn figure_tools(&mut self, fig: NodeId, head: NodeId, lang: &str, source: &str) {
		if !self.hooks.sources {
			return;
		}
		let toggle = Component::<A>::mount(
			Button::default()
				.label("Source")
				.icon(Some(Icon::Code))
				.sm(true)
				.quiet(true)
				.on(false)
				.title("Show the source"),
			self.ui,
			head,
		);
		self.ui.add_class(toggle.root, "mfig-source");
		let lang = lang.to_ascii_lowercase();
		let source: Arc<str> = Arc::from(source.strip_suffix('\n').unwrap_or(source));
		let copy = self.copy_button(head, Some(Icon::Copy), Arc::clone(&source), 0..source.len());
		self.ui.add_class(copy.root, "mfig-copy");
		self
			.ui
			.on(toggle.root, EventKind::Click, move |app: &mut A, _| {
				let ui = app.ui();
				let on = !ui.has_class(fig, "source");
				if on
					&& !ui
						.children(fig)
						.iter()
						.any(|&child| ui.has_class(child, "mfig-src"))
				{
					let pre = ui.create(Tag::Pre);
					ui.add_class(pre, "mfig-src");
					ui.append(fig, pre);
					let code = ui.create(Tag::Code);
					ui.append(pre, code);
					let mut lines = Vec::new();
					for (row, line) in source.split('\n').enumerate() {
						if row > 0 {
							ui.append_text(code, "\n");
						}
						let span = ui.create(Tag::Span);
						ui.append(code, span);
						ui.append_text(span, line);
						lines.push((span, line.to_owned()));
					}
					highlight::fill(ui, Grammar::Name(lang.clone()), lines);
				}
				ui.toggle_class(fig, "source", on);
				ui.toggle_class(toggle.root, "on", on);
				ui.set_attr(toggle.root, "aria-pressed", if on { "true" } else { "false" });
				ui.set_attr(
					toggle.root,
					"title",
					if on {
						"Show the drawing"
					} else {
						"Show the source"
					},
				);
			});
	}

	/// `span.md-img[role=img]` for an image, filled as the host has it (see
	/// the module docs).
	fn image(&mut self, parent: NodeId, alt: &str, src: &str, title: Option<&str>) -> NodeId {
		let el = self.el(parent, Tag::Span, &["md-img"]);
		self.ui.set_attr(el, "role", "img");
		let name = if alt.is_empty() { file_name(src) } else { alt };
		self.ui.set_attr(el, "aria-label", name.to_owned());
		self
			.ui
			.set_attr(el, "title", title.unwrap_or(src).to_owned());
		let mut slot = Slot {
			el,
			src: Rc::from(src),
			alt: Rc::from(if alt.is_empty() { src } else { alt }),
			frame: None,
		};
		let picture = match &self.hooks.on_image {
			Some(f) => f(self.ui, src),
			None => Picture::Missing,
		};
		let loading = matches!(picture, Picture::Loading { .. });
		show(self.ui, &mut slot, picture);
		if loading {
			self.out.images.0.push(slot);
		}
		el
	}

	/// Typesets `tex` into `host`: an `svg` sized in em (returned with the
	/// formula's depth), or on failure `code.math-err` showing the source.
	/// `host` keeps the TeX in `data-tex` (a context menu's Copy TeX); the
	/// svg copies as it in a text selection, delimited (`data-copy`).
	fn formula(&mut self, host: NodeId, tex: &str, style: Style) -> Option<(NodeId, f32)> {
		self.ui.set_attr(host, "data-tex", tex.to_owned());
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
		self.ui.set_style(
			svg,
			InlineStyle::new()
				.with(P::Width, Length::Em(math.width))
				.with(P::Height, Length::Em(total)),
		);
		self.ui.set_attr(svg, "role", "img");
		self.ui.set_attr(svg, "aria-label", tex.to_owned());
		let fence = if matches!(style, Style::Display) {
			"$$"
		} else {
			"$"
		};
		self
			.ui
			.set_attr(svg, "data-copy", format!("{fence}{tex}{fence}"));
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
		self
			.ui
			.set_style(chip, InlineStyle::new().with_text(P::Background, &color.to_string()));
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
				Inline::Text(t)
				| Inline::Html(t)
				| Inline::Code { text: t, .. }
				| Inline::Math { tex: t, .. } => self.visible_text(t),
				Inline::Swatch { text, .. } => self.visible_text(text),
				_ => {},
			}
			match node {
				Inline::Text(t) => match &self.hooks.on_prose {
					Some(f) if !t.is_empty() && self.sink.is_none() => f(self.ui, parent, t),
					_ => self.source_text(parent, t),
				},
				Inline::Html(t) => {
					if !t.is_empty() {
						let node = self.ui.append_text(parent, t);
						self.unit(node);
					}
				},
				Inline::SoftBreak => self.source_text(parent, " "),
				Inline::Break => {
					let br = self.el(parent, Tag::Span, &["br"]);
					self.ui.set_attr(br, "aria-hidden", "true");
					self.unit(br);
				},
				Inline::Code { text, path, swatch } => {
					let code = self.el(parent, Tag::Code, if *path { &["ref"] } else { &[] });
					if *path {
						self.ui.set_attr(code, "data-go", text.clone().into_owned());
					}
					if let Some(color) = swatch {
						self.chip(code, *color);
					}
					let text = text.replace('\n', " ");
					match &self.hooks.on_code_span {
						Some(f) if !text.is_empty() && self.sink.is_none() => f(self.ui, code, &text),
						_ => self.source_text(code, &text),
					}
				},
				Inline::Swatch { color, text } => {
					let swatch = self.el(parent, Tag::Span, &["swatch"]);
					self.chip(swatch, *color);
					self.text(swatch, text);
					self.unit(swatch);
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
					let img = self.image(parent, alt, src, title.as_deref());
					self.unit(img);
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
						// lower it by the depth so the formula's baseline sits on
						// the text's. `vertical-align` (unlike a negative margin)
						// keeps the depth inside the line box, so deep formulas
						// push the next line down instead of overlapping it.
						self.ui.style(svg).set(P::VerticalAlign, Length::Em(-depth));
					}
					self.unit(span);
				},
			}
		}
	}
}

/// The last path segment of an image source (its accessible name when it
/// has no alt text).
fn file_name(src: &str) -> &str {
	let path = src.split(['?', '#']).next().unwrap_or(src);
	path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(src)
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
