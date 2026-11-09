//! The rich Markdown editor's node views, drawn by kit
//! ([`stencil_markdown::edit::view`] cannot depend on `stencil-kit`), the
//! way kit's read-only renderer draws the same Markdown.
//!
//! [`KitViews`] holds their state (non-generic, owned by the file view);
//! [`KitViews::views`] makes its [`NodeViews`] ([`KitNodeViews`]) with the
//! host's hooks for each call into the [`DocView`]:
//!
//! - **Units** (one caret stop each, built by kit's [`Builder`]): math blocks
//!   (`div.math-display`) and inline math (`span.math`) typeset; mermaid fences
//!   as `figure.mfig`, SVG fences as `figure.mfig.sfig`, 3D model fences as
//!   `figure.mfig.m3d`; images as `span.md-img`. An SVG or model fence that
//!   draws no figure (its source does not parse) is its code block, edited in
//!   place; it becomes the figure once it parses.
//! - **Code** is highlighted by kit's highlighter (the grammar the info string
//!   names; front matter as YAML) on background jobs, as [`Highlight`] ranges.
//!   A block whose text has no highlighting yet shows the colors of the lines
//!   it shares with texts highlighted before (the lines a keystroke did not
//!   touch) and draws again ([`DocView::redraw`]) once its own land
//!   ([`KitViews::tick`]). A block without a language is labeled `text`, as kit
//!   labels it; front matter is the properties card (`.mde-meta`).
//! - **Decorations**: callouts get kit's icon (`svg.co-ic`: warning and caution
//!   warn, the others inform); a task's box gets kit's check when done, its
//!   item's text as its name and the toggle look (`.toggle`): the controller
//!   toggles it on a click (`DocView::node_from_dom`).
//! - Raw HTML is text in the view's own DOM (an HTML block's `div.md-html`,
//!   inline HTML's `span.md-ihtml`, its markup colored), edited as the text
//!   around it.
//!
//! **Images** come from the host. A source seen for the first time is a
//! request ([`KitViews::take_requests`], answered with
//! [`KitViews::asset`]); a worker decodes the bytes (rasters premultiplied
//! at their natural CSS size, `@2x`/`@3x` names and PNG densities counting
//! as dense, and halved until at most [`IMAGE_MAX_PX`] wide; SVGs parsed
//! once into retained vector commands) and [`KitViews::tick`] uploads them
//! and draws their images again ([`Picture::Loading`] → [`Picture::Ready`],
//! [`Picture::Vector`] or [`Picture::Missing`]). [`KitViews::release`]
//! frees the uploads.

#[cfg(test)]
mod tests;

use std::{
	borrow::Cow,
	cell::RefCell,
	hash::{Hash, Hasher},
	ops::Range,
	rc::Rc,
	sync::Arc,
};

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use stencil_code::work;
use stencil_highlight::{Fill, Grammar, Job, Token};
use stencil_icons::Icon;
use stencil_markdown::edit::{
	Attrs, Image, Node, NodeType,
	view::{DocView, Highlight, NodeView, NodeViews},
};
use stencil_markdown_view::{Builder, Hooks, Picture, is_embed};
use stencil_thread::Wake;
use stencil_ui::{HasUi, ImageKey, NodeId, Tag, Ui, gfx};

/// Raster images wider than this (device px) are scaled down on decode:
/// the column never shows more. SVGs remain vector images.
const IMAGE_MAX_PX: u32 = 2048;

/// Highlighted lines kept as stand-ins for texts still being highlighted;
/// the current generation rotates into the previous one at half of it.
const LINES_KEEP: usize = 4096;

/// What the view shows of an image source.
enum Asset {
	/// Asked from the host.
	Requested,
	/// Being decoded.
	Decoding(work::Handle<Result<Decoded, String>>),
	/// Uploaded raster.
	Ready(ImageKey, [f32; 2]),
	/// Retained SVG commands.
	Vector(Arc<gfx::Svg>),
	/// Missing or undecodable.
	Missing,
}

/// A worker's decoded image, ready for upload or retained painting.
enum Decoded {
	/// Premultiplied pixels with their natural size in CSS px.
	Raster(stencil_image::PremulBitmap, [f32; 2]),
	/// Parsed SVG commands, independent of the device scale.
	Vector(Arc<gfx::Svg>),
}

/// The images, shared with kit's image hook.
#[derive(Default)]
struct Assets {
	/// Images by source as written.
	by_src:   FxHashMap<String, Asset>,
	/// Sources to ask the host for.
	requests: Vec<String>,
	/// Sources whose state changed since the last [`KitViews::tick`].
	landed:   FxHashSet<String>,
}

impl Assets {
	/// What an image shows now; a first sight asks the host for it.
	fn picture(&mut self, src: &str) -> Picture {
		match self.by_src.get(src) {
			Some(Asset::Ready(key, size)) => Picture::Ready { key: *key, size: *size },
			Some(Asset::Vector(svg)) => Picture::Vector { svg: Arc::clone(svg) },
			Some(Asset::Missing) => Picture::Missing,
			Some(Asset::Requested | Asset::Decoding(_)) => Picture::Loading { size: None },
			None => {
				self.by_src.insert(src.to_owned(), Asset::Requested);
				self.requests.push(src.to_owned());
				Picture::Loading { size: None }
			},
		}
	}
}

/// What a node view drew, by its element.
enum Drawn {
	/// A typeset formula of this TeX (block or inline).
	Math(Arc<str>),
	/// An image.
	Image(Arc<Image>),
	/// A mermaid, SVG or model fence of language `lang` and source `text`:
	/// its figure, or (`code`) its code block, the node's text in it.
	Fence {
		/// The fence language as written.
		lang: Box<str>,
		/// The source drawn.
		text: Box<str>,
		/// Drawn as its code block (no figure).
		code: bool,
	},
	/// A code block or front matter in the view's own DOM.
	Code,
}

/// Which figure a code block draws as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Figure {
	/// ```` ```mermaid ````.
	Mermaid,
	/// ```` ```svg ````.
	Svg,
	/// A language a registered renderer draws (`stencil-model`'s
	/// ```` ```obj ```` and the other model languages).
	Embed,
}

/// The figure code block `node` draws as, with its language.
fn figure_of(node: &Node) -> Option<(Figure, &str)> {
	if node.kind() != NodeType::CodeBlock {
		return None;
	}
	let lang = node.attrs().language()?;
	let figure = if lang.eq_ignore_ascii_case("mermaid") {
		Figure::Mermaid
	} else if lang.eq_ignore_ascii_case("svg") {
		Figure::Svg
	} else if is_embed(lang) {
		Figure::Embed
	} else {
		return None;
	};
	Some((figure, lang))
}

/// The text of code block `node` (borrowed from its one text node).
fn code_text(node: &Node) -> Cow<'_, str> {
	match node.child_count() {
		0 => Cow::Borrowed(""),
		1 => Cow::Borrowed(node.child(0).text_str()),
		_ => Cow::Owned(node.text_content()),
	}
}

/// The grammar name highlighting `node`: a code block's lowercased
/// language (none without one, as kit), YAML for front matter.
fn grammar_of(node: &Node) -> Option<Cow<'_, str>> {
	match node.kind() {
		NodeType::FrontMatter => Some(Cow::Borrowed("yaml")),
		NodeType::CodeBlock => {
			let lang = node.attrs().language()?;
			Some(if lang.bytes().any(|b| b.is_ascii_uppercase()) {
				Cow::Owned(lang.to_ascii_lowercase())
			} else {
				Cow::Borrowed(lang)
			})
		},
		_ => None,
	}
}

/// The key of `text` highlighted as `lang`.
fn key(lang: &str, text: &str) -> u64 {
	let mut h = FxHasher::default();
	lang.hash(&mut h);
	text.hash(&mut h);
	h.finish()
}

/// The byte ranges of `text`'s lines (without their `\n`).
fn rows(text: &str) -> Arc<[Range<usize>]> {
	let mut at = 0;
	text
		.split('\n')
		.map(|line| {
			let row = at..at + line.len();
			at = row.end + 1;
			row
		})
		.collect()
}

/// A code text's highlighting.
enum State {
	/// Being highlighted.
	Pending(Job),
	/// Highlighted.
	Done(Vec<Highlight>),
}

/// A code text being or done highlighted.
struct Block {
	/// The grammar name.
	lang:  Box<str>,
	/// The text.
	text:  Arc<str>,
	/// Its lines.
	rows:  Arc<[Range<usize>]>,
	/// Its highlighting.
	state: State,
}

/// A highlighted line, standing in for the same line of a text still being
/// highlighted.
struct Line {
	/// The grammar name.
	lang:  Box<str>,
	/// The line.
	text:  Box<str>,
	/// Its classed byte ranges.
	spans: Vec<(Rc<str>, Range<usize>)>,
}

/// Code highlighting by text: kit's highlighter on background jobs.
struct Highlighter {
	/// Wakes the window as batches land.
	waker:     Wake,
	/// Texts by [`key`]: those the view draws (and those it drew since the
	/// last [`KitViews::tick`]).
	blocks:    FxHashMap<u64, Block>,
	/// Highlighted lines by [`key`] of grammar and line.
	lines:     FxHashMap<u64, Line>,
	/// The previous generation of `lines`; hits move back into `lines`.
	old_lines: FxHashMap<u64, Line>,
	/// The class of each token, shared by every highlight.
	classes:   FxHashMap<Token, Rc<str>>,
	/// A job started since the last [`KitViews::tick`] (texts no longer
	/// drawn are dropped then).
	started:   bool,
}

impl Highlighter {
	/// The highlighting of code node `node`: its own once landed, else the
	/// stand-ins of the lines it shares with highlighted texts (its job
	/// started).
	fn highlights(&mut self, node: &Node) -> Vec<Highlight> {
		let Some(lang) = grammar_of(node) else {
			return Vec::new();
		};
		let text = code_text(node);
		if text.is_empty() {
			return Vec::new();
		}
		let key = key(&lang, &text);
		match self.blocks.get(&key) {
			Some(block) if *block.lang == *lang && *block.text == *text => {
				if let State::Done(highlights) = &block.state {
					return highlights.clone();
				}
			},
			_ => {
				let rows = rows(&text);
				let shared: Arc<str> = Arc::from(&*text);
				let job = Job::start(Grammar::Name(lang.clone().into_owned()), self.waker.clone());
				job.push_source(0, Arc::clone(&shared), Arc::clone(&rows));
				self.blocks.insert(key, Block {
					lang: Box::from(&*lang),
					text: shared,
					rows,
					state: State::Pending(job),
				});
				self.started = true;
			},
		}
		self.stand_in(&lang, &text)
	}

	/// The highlighting of the lines of `text` highlighted before as `lang`.
	fn stand_in(&mut self, lang: &str, text: &str) -> Vec<Highlight> {
		let mut out = Vec::new();
		let mut at = 0;
		for line in text.split('\n') {
			let k = key(lang, line);
			if !self.lines.contains_key(&k)
				&& self
					.old_lines
					.get(&k)
					.is_some_and(|l| *l.lang == *lang && *l.text == *line)
				&& let Some(l) = self.old_lines.remove(&k)
			{
				self.lines.insert(k, l);
			}
			if let Some(l) = self.lines.get(&k)
				&& *l.lang == *lang
				&& *l.text == *line
			{
				out.extend(l.spans.iter().map(|(class, r)| Highlight {
					range: at + r.start..at + r.end,
					class: Rc::clone(class),
				}));
			}
			at += line.len() + 1;
		}
		out
	}

	/// Takes the jobs' published highlighting: whether some are still
	/// running, and the keys of the texts whose highlighting landed.
	fn land(&mut self) -> (bool, Vec<u64>) {
		let Self { blocks, lines, old_lines, classes, .. } = self;
		let mut busy = false;
		let mut landed = Vec::new();
		for (&k, block) in blocks.iter_mut() {
			let State::Pending(job) = &mut block.state else {
				continue;
			};
			// Read before syncing: batches published before a `false` are
			// pulled by the sync.
			let pending = job.pending();
			job.sync();
			if pending && (0..block.rows.len()).any(|i| job.spans(0, i).is_none()) {
				busy = true;
				continue;
			}
			if lines.len() + block.rows.len() > LINES_KEEP / 2 {
				*old_lines = std::mem::take(lines);
			}
			let mut out = Vec::new();
			for (i, row) in block.rows.iter().enumerate() {
				let Some(spans) = job.spans(0, i).filter(|s| !s.is_empty()) else {
					continue;
				};
				let mut kept = Vec::with_capacity(spans.len());
				for (token, r) in spans {
					let class = Rc::clone(
						classes
							.entry(*token)
							.or_insert_with(|| Rc::from(token.class())),
					);
					out.push(Highlight {
						range: row.start + r.start..row.start + r.end,
						class: Rc::clone(&class),
					});
					kept.push((class, r.clone()));
				}
				let line = &block.text[row.clone()];
				lines.insert(key(&block.lang, line), Line {
					lang:  block.lang.clone(),
					text:  Box::from(line),
					spans: kept,
				});
			}
			if !out.is_empty() {
				landed.push(k);
			}
			block.state = State::Done(out);
		}
		(busy, landed)
	}
}

/// The state of the rich Markdown editor's kit-drawn node views.
///
/// One per [`DocView`] (see the module docs): images, decodes,
/// highlighting and what was drawn. Its [`NodeViews`] are [`Self::views`],
/// made for each call with the host's hooks.
pub struct KitViews {
	/// The images, shared with kit's image hook.
	assets: Rc<RefCell<Assets>>,
	/// Wakes the window when an image decode or a highlight lands.
	waker:  Wake,
	/// What the views drew, by element (code blocks: those the view drew
	/// itself, decorated).
	drawn:  FxHashMap<NodeId, Drawn>,
	/// Code highlighting.
	code:   Highlighter,
	/// The builder's code highlight cache (unused: no code block is built).
	fills:  Vec<Fill>,
}

impl KitViews {
	/// The views' state; `waker` wakes the window when an image decode or a
	/// code highlight lands (then call [`Self::tick`]).
	pub fn new(waker: Wake) -> Self {
		Self {
			assets: Rc::new(RefCell::new(Assets::default())),
			code: Highlighter {
				waker:     waker.clone(),
				blocks:    FxHashMap::default(),
				lines:     FxHashMap::default(),
				old_lines: FxHashMap::default(),
				classes:   FxHashMap::default(),
				started:   false,
			},
			waker,
			drawn: FxHashMap::default(),
			fills: Vec::new(),
		}
	}

	/// The image sources seen for the first time since the last call: ask
	/// the host for each (`EditorHost::asset`), whose answer goes to
	/// [`Self::asset`].
	pub fn take_requests(&mut self) -> Vec<String> {
		std::mem::take(&mut self.assets.borrow_mut().requests)
	}

	/// The host's answer for image `path` (as written in the document): its
	/// bytes, decoded on a worker (shown by [`Self::tick`] once ready), or
	/// why there are none (the image shows its chip from the next tick).
	pub fn asset(&mut self, path: &str, bytes: Result<Arc<[u8]>, String>) {
		let state = match bytes {
			Ok(bytes) => Asset::Decoding(work::spawn(
				DecodeTask { bytes, name: path.to_owned(), done: false },
				self.waker.clone(),
			)),
			Err(error) => {
				tracing::debug!(path, %error, "a Markdown image is unavailable");
				Asset::Missing
			},
		};
		let missing = matches!(state, Asset::Missing);
		let mut assets = self.assets.borrow_mut();
		assets.by_src.insert(path.to_owned(), state);
		if missing {
			assets.landed.insert(path.to_owned());
			drop(assets);
			self.waker.wake();
		}
	}

	/// The node views drawing with this state and the host's `hooks` (for
	/// figures: `on_open`, `on_copy`, `on_zoom`, `sources`; images resolve
	/// through [`Self::asset`] whatever `on_image` says), for one call of
	/// [`DocView::update`], [`DocView::redraw`] or [`DocView::destroy`].
	pub fn views<'a, A: HasUi>(&'a mut self, hooks: &Hooks<A>) -> KitNodeViews<'a, A> {
		let images = Rc::clone(&self.assets);
		let hooks = Hooks {
			on_image: Some(Rc::new(move |_: &mut Ui<A>, src: &str| images.borrow_mut().picture(src))),
			on_prose: None,
			on_code_span: None,
			on_task: None,
			on_code: None,
			fences: false,
			..hooks.clone()
		};
		KitNodeViews { kit: self, hooks }
	}

	/// Per frame: lands image decodes (uploading rasters) and code
	/// highlighting, and draws the nodes showing them again in `view`
	/// ([`DocView::redraw`], with the host's `hooks` as [`Self::views`]).
	/// Returns whether some are still on their way.
	pub fn tick<A: HasUi>(&mut self, ui: &mut Ui<A>, view: &mut DocView, hooks: &Hooks<A>) -> bool {
		let _span = tracing::trace_span!("md_views_tick").entered();
		let images_busy = self.land_images(ui);
		let (code_busy, landed) = self.code.land();
		let srcs = std::mem::take(&mut self.assets.borrow_mut().landed);
		let started = std::mem::take(&mut self.code.started);
		if srcs.is_empty() && landed.is_empty() && !started {
			return images_busy || code_busy;
		}
		let doc = view.doc().clone();
		let mut live = FxHashSet::default();
		let mut redraw = Vec::new();
		let shown: &Ui<A> = ui;
		self.drawn.retain(|&dom, drawn| {
			if !shown.contains(dom) {
				return false;
			}
			match drawn {
				Drawn::Image(img) => {
					if srcs.contains(img.src.as_str())
						&& let Some(pos) = view.node_from_dom(shown, dom)
					{
						redraw.push(pos);
					}
				},
				Drawn::Code | Drawn::Fence { code: true, .. } => {
					let node = view
						.node_from_dom(shown, dom)
						.and_then(|pos| Some((pos, doc.node_at(pos)?)));
					if let Some((pos, node)) = node
						&& let Some(lang) = grammar_of(&node)
					{
						let k = key(&lang, &code_text(&node));
						live.insert(k);
						if landed.contains(&k) {
							redraw.push(pos);
						}
					}
				},
				Drawn::Math(_) | Drawn::Fence { .. } => {},
			}
			true
		});
		// Texts no view draws any more (typed over) stop highlighting.
		self.code.blocks.retain(|k, _| live.contains(k));
		let mut views = self.views(hooks);
		for pos in redraw {
			view.redraw(ui, pos, &mut views);
		}
		images_busy || code_busy
	}

	/// Frees the uploaded images (the host calls it before dropping the
	/// views).
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for (_, asset) in self.assets.borrow_mut().by_src.drain() {
			if let Asset::Ready(key, _) = asset {
				ui.remove_image(key);
			}
		}
	}

	/// Lands finished image decodes; true while some are still decoding.
	fn land_images<A: HasUi>(&self, ui: &mut Ui<A>) -> bool {
		let mut busy = false;
		let mut assets = self.assets.borrow_mut();
		let Assets { by_src, landed, .. } = &mut *assets;
		for (src, asset) in by_src.iter_mut() {
			let Asset::Decoding(handle) = asset else {
				continue;
			};
			let mut out = None;
			let done = handle.drain(|d| out = Some(d));
			*asset = match out {
				Some(Ok(Decoded::Raster(bitmap, size))) => {
					let key = ui.add_image(gfx::ImageData {
						width:  bitmap.width,
						height: bitmap.height,
						format: gfx::ImageFormat::Rgba8Premul,
						bytes:  bytemuck::allocation::cast_vec(bitmap.pixels),
					});
					Asset::Ready(key, size)
				},
				Some(Ok(Decoded::Vector(svg))) => Asset::Vector(svg),
				Some(Err(error)) => {
					tracing::warn!(%error, "cannot decode a Markdown image");
					Asset::Missing
				},
				None if done => Asset::Missing,
				None => {
					busy = true;
					continue;
				},
			};
			landed.insert(src.clone());
		}
		drop(assets);
		#[cfg(target_arch = "wasm32")]
		if busy {
			work::drive(ui);
		}
		busy
	}
}

/// [`KitViews`] drawing with the host's hooks ([`KitViews::views`]): the
/// editor's [`NodeViews`].
pub struct KitNodeViews<'a, A: 'static> {
	/// The state.
	kit:   &'a mut KitViews,
	/// The builder's hooks: the host's for figures, the image hook over
	/// [`KitViews::asset`]'s images.
	hooks: Hooks<A>,
}

impl<A: HasUi> KitNodeViews<'_, A> {
	/// Builds one piece with kit's builder (`build` appends it to the
	/// parent it is given): returns it detached.
	fn build(
		&mut self,
		ui: &mut Ui<A>,
		build: impl FnOnce(&mut Builder<'_, A>, NodeId) -> NodeId,
	) -> NodeId {
		// A holder of its own per piece: kit keys a figure's state by the
		// `.md` root it is drawn under, so every figure gets a fresh one.
		let holder = ui.create(Tag::Div);
		let el = build(&mut Builder::new(ui, &self.hooks, &mut self.kit.fills), holder);
		ui.detach(el);
		ui.remove(holder);
		el
	}

	/// Code block `node` of figure language `lang`: its figure, or its code
	/// block when its source draws none.
	fn fence(&mut self, ui: &mut Ui<A>, node: &Node, figure: Figure, lang: &str) -> NodeView {
		let text = code_text(node);
		let el = self.build(ui, |b, holder| match figure {
			Figure::Mermaid => b.mermaid(holder, 0, &text),
			Figure::Svg => b.svg(holder, None, &text, true),
			Figure::Embed => b.embed(holder, None, lang, &text, true),
		});
		let view = if ui.has_class(el, "mfig") {
			NodeView { dom: el, content_dom: None }
		} else {
			// Kit drew its code block: the view's own, editable one instead.
			ui.remove(el);
			code_block(ui, lang)
		};
		self.kit.drawn.insert(view.dom, Drawn::Fence {
			lang: Box::from(lang),
			text: Box::from(&*text),
			code: view.content_dom.is_some(),
		});
		view
	}
}

/// `div.code > div.code-head > span(lang)` and `pre > code` (the content
/// element), as the view draws a code block.
fn code_block<A: 'static>(ui: &mut Ui<A>, lang: &str) -> NodeView {
	let dom = ui.create(Tag::Div);
	ui.add_class(dom, "code");
	let head = ui.create(Tag::Div);
	ui.add_class(head, "code-head");
	ui.append(dom, head);
	let label = ui.create(Tag::Span);
	ui.append(head, label);
	ui.append_text(label, &lang.to_ascii_lowercase());
	let pre = ui.create(Tag::Pre);
	ui.append(dom, pre);
	let code = ui.create(Tag::Code);
	ui.append(pre, code);
	NodeView { dom, content_dom: Some(code) }
}

/// The first child of `parent` with `class`.
fn child_with<A: 'static>(ui: &Ui<A>, parent: NodeId, class: &str) -> Option<NodeId> {
	ui.children(parent)
		.iter()
		.copied()
		.find(|&c| ui.has_class(c, class))
}

impl<A: HasUi> NodeViews<A> for KitNodeViews<'_, A> {
	fn render(&mut self, ui: &mut Ui<A>, node: &Node) -> Option<NodeView> {
		let (dom, drawn) = match (node.kind(), node.attrs()) {
			(NodeType::MathBlock, Attrs::Tex(tex)) => {
				(self.build(ui, |b, holder| b.math_block(holder, tex)), Drawn::Math(Arc::clone(tex)))
			},
			(NodeType::InlineMath, Attrs::Tex(tex)) => (
				self.build(ui, |b, holder| b.inline_math(holder, tex, false)),
				Drawn::Math(Arc::clone(tex)),
			),
			(NodeType::Image, Attrs::Image(img)) => (
				self.build(ui, |b, holder| b.image(holder, &img.alt, &img.src, img.title.as_deref())),
				Drawn::Image(Arc::clone(img)),
			),
			(NodeType::CodeBlock, _) => {
				let (figure, lang) = figure_of(node)?;
				return Some(self.fence(ui, node, figure, lang));
			},
			_ => return None,
		};
		self.kit.drawn.insert(dom, drawn);
		Some(NodeView { dom, content_dom: None })
	}

	fn update(&mut self, _ui: &mut Ui<A>, view: &NodeView, node: &Node) -> bool {
		match (self.kit.drawn.get(&view.dom), node.attrs()) {
			(Some(Drawn::Math(tex)), Attrs::Tex(now)) => tex == now,
			(Some(Drawn::Image(img)), Attrs::Image(now)) => img == now,
			(Some(Drawn::Fence { lang, text, .. }), _) => {
				node.attrs().language() == Some(&**lang) && code_text(node) == **text
			},
			_ => false,
		}
	}

	fn decorate(&mut self, ui: &mut Ui<A>, node: &Node, dom: NodeId) {
		match (node.kind(), node.attrs()) {
			(NodeType::CodeBlock, attrs) => {
				if attrs.language().is_none()
					&& let Some(head) = child_with(ui, dom, "code-head")
					&& let Some(&label) = ui.children(head).first()
				{
					ui.set_text(label, "text");
				}
				self.kit.drawn.insert(dom, Drawn::Code);
			},
			(NodeType::FrontMatter, _) => {
				ui.add_class(dom, "mde-meta");
				if self.kit.drawn.insert(dom, Drawn::Code).is_none() {
					// On a phone the properties fold into one row (`.ed.touch`,
					// file-phone.css); a finger's tap on it only unfolds them
					// (no caret, no keyboard), and one on the open card's head
					// (its label row, not its lines) folds them again. Its lines
					// take the caret as any text does.
					ui.on(dom, stencil_ui::EventKind::Click, |app: &mut A, ev| {
						let ui = app.ui();
						let open = ui.has_class(ev.current, "open");
						let folds =
							ui.direct(ev.pointer) && ui.closest(ev.current, ".ed.touch").is_some();
						if folds {
							if !open || ev.target == ev.current {
								ui.toggle_class(ev.current, "open", !open);
								ev.stop();
							}
							return;
						}
						ui.toggle_class(ev.current, "open", !open);
					});
				}
			},
			(NodeType::Callout, Attrs::Callout(kind)) => {
				if let Some(old) = child_with(ui, dom, "co-ic") {
					ui.remove(old);
				}
				let body = child_with(ui, dom, "co-body");
				let icon = Builder::new(ui, &self.hooks, &mut self.kit.fills).callout_icon(dom, *kind);
				ui.insert_before(dom, icon, body);
			},
			(NodeType::ListItem, attrs) => {
				let (Some(done), Some(cb)) = (attrs.checked(), child_with(ui, dom, "cb")) else {
					return;
				};
				if done {
					Builder::new(ui, &self.hooks, &mut self.kit.fills).icon(cb, Icon::Check, &[]);
				}
				ui.add_class(cb, "toggle");
				// The box is named by its item's leading text.
				let name = node.first_child().map_or_default(Node::text_content);
				ui.set_attr(cb, "aria-label", name.trim().to_owned());
			},
			_ => {},
		}
	}

	fn highlights(&mut self, node: &Node) -> Vec<Highlight> {
		self.kit.code.highlights(node)
	}

	fn destroy(&mut self, _ui: &mut Ui<A>, dom: NodeId) {
		self.kit.drawn.remove(&dom);
	}
}

/// Decodes an image on a worker; only rasters are scaled down.
struct DecodeTask {
	/// The file's bytes.
	bytes: Arc<[u8]>,
	/// Its name as written (`@2x` names are dense).
	name:  String,
	/// Published.
	done:  bool,
}

impl work::Task for DecodeTask {
	type Out = Result<Decoded, String>;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			out.push(decode(&self.bytes, &self.name));
		}
		true
	}
}

/// Decodes raster `bytes` premultiplied, at most [`IMAGE_MAX_PX`] wide,
/// preserving their natural CSS size (`@2x` names and PNG densities count
/// as dense). SVGs are parsed once into scale-independent retained commands.
fn decode(bytes: &[u8], name: &str) -> Result<Decoded, String> {
	let _span = tracing::debug_span!("md_decode_image", bytes = bytes.len()).entered();
	let limits = stencil_image::Limits { side: 32_768, pixels: 100_000_000 };
	if let Some(format) = stencil_image::Format::sniff(bytes) {
		let bitmap = stencil_image::decode(format, bytes, limits).map_err(|e| e.to_string())?;
		let density = if name.contains("@2x.") {
			2.0
		} else if name.contains("@3x.") {
			3.0
		} else {
			stencil_image::info(bytes)
				.ok()
				.and_then(|i| i.density)
				.unwrap_or(1.0)
		};
		let size = [bitmap.width as f32 / density, bitmap.height as f32 / density];
		let mut bitmap = bitmap.premultiply();
		while bitmap.width > IMAGE_MAX_PX {
			bitmap = stencil_image::halve(&bitmap);
		}
		return Ok(Decoded::Raster(bitmap, size));
	}
	let svg = stencil_image::svg::Svg::parse(bytes).map_err(|e| e.to_string())?;
	Ok(Decoded::Vector(Arc::new(gfx::Svg::new(svg.shared_tree()))))
}
