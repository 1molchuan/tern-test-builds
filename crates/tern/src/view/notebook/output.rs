//! A code cell's outputs, laid out like Jupyter's output area: a prompt
//! column (`Out[n]:` on execute results, as wide as the input prompt:
//! `--nb-prompt`) beside each output's body.
//!
//! Every output is its own row keyed by its [`Item::rev`], so a sync
//! rebuilds only the outputs that changed; a growing stream re-renders only
//! its tail ([`stream`]). Bodies:
//!
//! - Streams (stderr tinted), errors (`ename: evalue` and the ANSI traceback)
//!   and `text/plain`: ANSI-colored mono text, web addresses as links.
//! - Rich data: the representation [`MimeBundle::choose`] picks. HTML as native
//!   DOM ([`html`]), or in a web view ([`web`]) when it carries scripts and
//!   interactive HTML is on (`application/javascript` too); Markdown and LaTeX
//!   through the kit's markdown view; raster images decoded and SVG commands
//!   retained off the UI thread ([`Images`]), sized by the output's metadata
//!   (`width`, `height`, `unconfined`, `needs_background`); JSON as a
//!   collapsible tree ([`json`]); PDFs as a chip with Save…; widget views a
//!   notice over their fallback.
//!
//! Output text is selectable. A secondary press on an output opens its
//! menu: Copy output, and Copy image / Save image as… on images, Save PDF
//! as… on PDFs, Open in browser block on web views; a Save dialog's answer
//! toasts how it went. Links open as Tern opens terminal links.
//!
//! Classes are `nbo-*`; `notebook-output.css` styles them.

mod html;
pub(crate) mod images;
mod json;
mod stream;
pub(super) mod text;
mod web;

use std::{
	cell::RefCell,
	path::{Path, PathBuf},
	rc::{Rc, Weak},
	sync::Arc,
};

use serde_json::{Map, Value};
use stencil_encoding::base64::decode_forgiving;
use stencil_filetype::FileType;
use stencil_i18n::tr;
use stencil_kit::{MenuItem, ToastLevel};
use stencil_markdown_view::{Hold, MarkdownHandle, MarkdownView, Picture};
use stencil_media::{Look, Svg, SvgFonts};
use stencil_notebook::{
	MimeBundle, Output, Stream, ansi,
	media::{Destination, Kind},
	outputs::Outputs,
};
use stencil_system::{DialogResult, FileFilter, SaveDialog};
use stencil_termview::TermHost as _;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component as _, EventKind, InlineStyle, NodeId, PaintCx, Painted, PointerButton, Tag, Ui, gfx,
};

pub use self::images::Images;
use self::{
	images::{Key, Src},
	stream::StreamView,
	web::Content,
};
use crate::view::{Tern, lightbox};

/// Lines an output area shows before it scrolls when scrolling is on.
const SCROLL_ON_LINES: u32 = 24;

/// Rendering context for [`OutputArea::sync`].
pub struct Context<'a> {
	/// The notebook block (its host holds the image files).
	pub block:            u64,
	/// The notebook's folder (relative image paths).
	pub dir:              &'a Path,
	/// Whether the area scrolls.
	pub scroll:           Scroll,
	/// HTML with scripts and JavaScript run in web views.
	pub interactive_html: bool,
	/// The image cache.
	pub images:           &'a Images,
	/// A writable directory (web view pages).
	pub runtime:          &'a Path,
}

/// Whether an output area scrolls inside itself (cell metadata
/// `scrolled`: true → `On`, false → `Off`, absent → `Auto` with the
/// setting's line count).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
	/// Past this many lines (0: never).
	Auto(u32),
	/// Always past a short height.
	On,
	/// Never.
	Off,
}

impl Scroll {
	/// The lines shown before scrolling; `None`: it never scrolls.
	const fn lines(self) -> Option<u32> {
		match self {
			Self::Auto(0) | Self::Off => None,
			Self::Auto(n) => Some(n),
			Self::On => Some(SCROLL_ON_LINES),
		}
	}
}

/// A ready picture drawn over an `img`'s content box.
struct ShownPicture(Picture);

impl Painted for ShownPicture {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		match &self.0 {
			Picture::Ready { key, .. } => {
				if let Some(image) = cx.image(*key) {
					cx.scene
						.image(cx.content, gfx::Radii::all(0.0), image, 1.0, gfx::Sampling::Linear);
				}
			},
			Picture::Vector { svg } => svg.drawing().draw(cx.scene, cx.content, &Look::default()),
			_ => {},
		}
	}
}

/// An `img` element showing a cached picture.
struct ImageSlot {
	/// The `img`.
	el:   NodeId,
	/// Its cache key (`None`: nothing to show).
	key:  Option<Key>,
	/// The width and height asked for (attributes, metadata), in CSS px.
	want: [Option<f32>; 2],
	/// Keeps the cache entry while shown.
	#[expect(dead_code, reason = "held for its reference count")]
	hold: Option<Hold>,
}

impl ImageSlot {
	/// Shows `picture`: painted at the size asked for (one side given keeps
	/// the ratio), a placeholder of that size while loading, a chip when
	/// missing.
	fn show(&self, ui: &mut Ui<Tern>, picture: Picture) {
		let natural = match &picture {
			Picture::Ready { size, .. } => Some(*size).filter(|s| s.w > 0.0 && s.h > 0.0),
			Picture::Vector { svg } => Some(svg.size()),
			Picture::Loading { size } => *size,
			Picture::Missing => None,
		};
		let size = match (self.want, natural) {
			([Some(w), Some(h)], _) => Some(gfx::Size::new(w, h)),
			([Some(w), None], Some(n)) => Some(gfx::Size::new(w, w * n.h / n.w)),
			([None, Some(h)], Some(n)) => Some(gfx::Size::new(h * n.w / n.h, h)),
			(_, natural) => natural,
		};
		ui.toggle_class(self.el, "loading", matches!(picture, Picture::Loading { .. }));
		ui.toggle_class(self.el, "missing", picture == Picture::Missing);
		ui.toggle_class(self.el, "sized", size.is_some());
		ui.set_intrinsic(self.el, size);
		match picture {
			Picture::Ready { .. } | Picture::Vector { .. } => {
				ui.set_painted(self.el, ShownPicture(picture));
			},
			_ => ui.clear_painted(self.el),
		}
	}

	/// Asks the cache again after an image landed.
	fn refresh(&self, ui: &mut Ui<Tern>, images: &Images) {
		if let Some(key) = &self.key {
			let (picture, _) = images.show(ui, key);
			self.show(ui, picture);
		}
	}
}

/// What an output's Copy writes.
enum CopyText {
	/// Fixed text (ANSI escapes already stripped).
	Fixed(String),
	/// A stream's or text output's growing text (ANSI colored).
	Ansi(Rc<RefCell<String>>),
}

/// What an output's menu acts on.
struct Copyable {
	/// Its text.
	text: CopyText,
	/// Its HTML, for Copy's rich flavor.
	html: Option<String>,
	/// Its image or PDF: payload and format.
	file: Option<(Payload, FileType)>,
	/// The address of its web view page.
	url:  Option<String>,
}

impl Copyable {
	/// The plain text Copy writes.
	fn plain(&self) -> String {
		match &self.text {
			CopyText::Fixed(t) => t.clone(),
			CopyText::Ansi(t) => ansi::strip(&t.borrow()),
		}
	}
}

/// An image's or PDF's bytes as the output holds them.
#[derive(Clone)]
enum Payload {
	/// Base64 (raster images, PDFs).
	Base64(Rc<str>),
	/// Markup (SVG).
	Text(Rc<str>),
}

impl Payload {
	/// The file's bytes.
	fn bytes(&self) -> Option<Vec<u8>> {
		match self {
			Self::Base64(data) => decode_forgiving(data.as_bytes()).ok(),
			Self::Text(text) => Some(text.as_bytes().to_vec()),
		}
	}
}

/// What one shown output's body holds onto.
enum Body {
	/// Text (stream, error, plain): its chunks.
	Text(Rc<RefCell<StreamView>>),
	/// Static DOM (a web view's element too: the stage hides it under
	/// overlays with the rest).
	Static,
	/// A markdown view (Markdown, LaTeX).
	Markdown(Box<MarkdownHandle<Tern>>),
	/// A web view on a `blob:` page, revoked with the output (a browser
	/// tab).
	#[cfg(wasm)]
	Web(#[expect(dead_code, reason = "held to revoke its URL on drop")] web::Blob),
}

/// One shown output.
struct Shown {
	/// The item revision it shows.
	rev:    u64,
	/// The stream it shows, when it is one (it grows in place).
	stream: Option<Stream>,
	/// Its `div.nbo-row`.
	row:    NodeId,
	/// Its body's state.
	body:   Body,
	/// Its images.
	images: Vec<ImageSlot>,
	/// What its menu acts on.
	copy:   Rc<Copyable>,
	/// The theme a web view page was written for.
	dark:   Option<bool>,
}

/// One code cell's outputs (prompt column + items).
pub struct OutputArea {
	/// The `div.nbo`.
	root:   NodeId,
	/// The shown outputs, in order.
	shown:  Vec<Shown>,
	/// The scrolling applied.
	scroll: Option<Scroll>,
	/// The cache the last sync used.
	images: Option<Images>,
	/// The notebook's folder.
	dir:    PathBuf,
	/// Text bodies, for the area's own scrolling to reveal lazy chunks.
	texts:  Rc<RefCell<Vec<Weak<RefCell<StreamView>>>>>,
}

impl OutputArea {
	/// Mounts an empty area under `parent` for cell `cell` of notebook block
	/// `block`.
	pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, block: u64, cell: u32) -> Self {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "nbo");
		ui.add_class(root, "empty");
		ui.set_attr(root, "role", "group");
		ui.set_attr(root, "aria-label", tr!("blocks.notebook.output"));
		ui.set_attr(root, "data-cell", cell);
		ui.append(parent, root);
		ui.on(root, EventKind::Click, move |app: &mut Tern, ev| {
			let Some(a) = app.ui.closest(ev.target, "a[href]") else {
				return;
			};
			let Some(href) = app
				.ui
				.attr(a, "href")
				.and_then(|v| v.text())
				.map(|v| v.into_owned())
			else {
				return;
			};
			ev.prevent();
			ev.stop();
			app.open_url(block, &href, ev.mods);
		});
		let texts: Rc<RefCell<Vec<Weak<RefCell<StreamView>>>>> = Rc::default();
		let shared = Rc::clone(&texts);
		ui.on(root, EventKind::Scroll, move |app: &mut Tern, ev| {
			if ev.target != root {
				return;
			}
			let view = visible(&mut app.ui, root, true);
			for text in shared.borrow().iter().filter_map(Weak::upgrade) {
				text.borrow_mut().reveal(&mut app.ui, view);
			}
		});
		Self { root, shown: Vec::new(), scroll: None, images: None, dir: PathBuf::new(), texts }
	}

	/// The `div.nbo`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Shows `outputs`, rebuilding only the items whose revision changed.
	pub fn sync(&mut self, ui: &mut Ui<Tern>, outputs: &Outputs, cx: &mut Context<'_>) {
		let _span = tracing::trace_span!("notebook_outputs_sync").entered();
		self.images = Some(cx.images.clone());
		cx.dir.clone_into(&mut self.dir);
		if self.scroll != Some(cx.scroll) {
			self.scroll = Some(cx.scroll);
			let lines = cx.scroll.lines();
			ui.toggle_class(self.root, "scrolled", lines.is_some());
			let style =
				lines.map_or_else(InlineStyle::new, |n| InlineStyle::new().with_var("--nbo-max", n));
			ui.set_style(self.root, style);
		}
		let dark = dark(ui);
		let items = outputs.items();
		let mut texts_changed = false;
		for (i, item) in items.iter().enumerate() {
			if let Some(shown) = self.shown.get_mut(i) {
				if shown.rev == item.rev && shown.dark.is_none_or(|d| d == dark) {
					continue;
				}
				// A stream that grew: only its tail re-renders.
				if let (Some(name), Output::Stream { name: now, text }) = (shown.stream, &item.output)
					&& name == *now
					&& let Body::Text(view) = &shown.body
				{
					view.borrow_mut().set(ui, text);
					shown.rev = item.rev;
					continue;
				}
			}
			let fresh = Self::build(ui, item.rev, &item.output, cx, dark);
			texts_changed |= matches!(fresh.body, Body::Text(_));
			if let Some(old) = self.shown.get(i) {
				ui.insert_before(self.root, fresh.row, Some(old.row));
				ui.remove(old.row);
				self.shown[i] = fresh;
			} else {
				ui.append(self.root, fresh.row);
				self.shown.push(fresh);
			}
		}
		if self.shown.len() > items.len() {
			for gone in self.shown.drain(items.len()..) {
				ui.remove(gone.row);
			}
			texts_changed = true;
		}
		if texts_changed {
			*self.texts.borrow_mut() = self
				.shown
				.iter()
				.filter_map(|s| match &s.body {
					Body::Text(view) => Some(Rc::downgrade(view)),
					_ => None,
				})
				.collect();
		}
		ui.toggle_class(self.root, "empty", self.shown.is_empty());
	}

	/// Shows images that landed since they were drawn (after
	/// [`Images::poll`] said some did).
	pub fn refresh_images(&mut self, ui: &mut Ui<Tern>) {
		let Some(images) = self.images.clone() else {
			return;
		};
		for shown in &mut self.shown {
			for slot in &shown.images {
				slot.refresh(ui, &images);
			}
			if let Body::Markdown(md) = &mut shown.body {
				md.refresh_images(ui);
			}
		}
	}

	/// The notebook scrolled: long text outputs mount the chunks that came
	/// near the viewport.
	pub fn page_scrolled(&mut self, ui: &mut Ui<Tern>) {
		let scrolled = self.scroll.and_then(Scroll::lines).is_some();
		let mut view = None;
		for shown in &self.shown {
			if let Body::Text(text) = &shown.body {
				let view = *view.get_or_insert_with(|| visible(ui, self.root, scrolled));
				text.borrow_mut().reveal(ui, view);
			}
		}
	}

	/// The plain text of every output (ANSI escapes stripped), one after the
	/// other.
	pub fn text(&self) -> String {
		let mut out = String::new();
		for shown in &self.shown {
			let text = shown.copy.plain();
			if text.is_empty() {
				continue;
			}
			if !out.is_empty() && !out.ends_with('\n') {
				out.push('\n');
			}
			out.push_str(&text);
		}
		out
	}

	/// Builds the row for one output.
	fn build(ui: &mut Ui<Tern>, rev: u64, output: &Output, cx: &Context<'_>, dark: bool) -> Shown {
		let row = ui.create(Tag::Div);
		ui.add_class(row, "nbo-row");
		let prompt = ui.create(Tag::Div);
		ui.add_class(prompt, "nbo-prompt");
		ui.set_attr(prompt, "aria-hidden", "true");
		ui.append(row, prompt);
		let body = ui.create(Tag::Div);
		ui.add_class(body, "nbo-body");
		ui.append(row, body);
		let mut images = Vec::new();
		let mut web_dark = None;
		let (state, copy) = match output {
			Output::Stream { name, text } => {
				ui.add_class(row, "stream");
				if *name == Stream::Stderr {
					ui.add_class(row, "stderr");
				}
				let (view, shared) = text_body(ui, body, text);
				let copy =
					Copyable { text: CopyText::Ansi(shared), html: None, file: None, url: None };
				(Body::Text(view), copy)
			},
			Output::Error { ename, evalue, traceback } => {
				ui.add_class(row, "error");
				let text = if traceback.is_empty() {
					format!("\x1b[31m{ename}\x1b[0m: {evalue}")
				} else {
					traceback.join("\n")
				};
				let (view, shared) = text_body(ui, body, &text);
				let copy =
					Copyable { text: CopyText::Ansi(shared), html: None, file: None, url: None };
				(Body::Text(view), copy)
			},
			Output::ExecuteResult { count, data, metadata } => {
				ui.add_class(row, "result");
				if let Some(n) = count {
					ui.append_text(prompt, &tr!("blocks.notebook.out_n", n = *n));
				}
				rich(ui, row, body, data, metadata, cx, dark, &mut images, &mut web_dark)
			},
			Output::DisplayData { data, metadata, .. } => {
				ui.add_class(row, "display");
				rich(ui, row, body, data, metadata, cx, dark, &mut images, &mut web_dark)
			},
		};
		let copy = Rc::new(copy);
		let menu = Rc::clone(&copy);
		let dir = cx.dir.to_owned();
		let block = cx.block;
		ui.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
			let secondary = ev.button == PointerButton::Secondary
				|| (cfg!(target_os = "macos") && ev.mods.secondary);
			if !secondary {
				return;
			}
			ev.prevent();
			ev.stop();
			// On the phone a long press on a cell's output is the cell's.
			if super::phone::held(app, block, ev) {
				return;
			}
			let items = menu_items(&menu, &dir);
			crate::view::menus::open_at(app, ev.x, ev.y, items);
		});
		let stream = match output {
			Output::Stream { name, .. } => Some(*name),
			_ => None,
		};
		Shown { rev, stream, row, body: state, images, copy, dark: web_dark }
	}
}

/// Renders rich data into `body`.
#[expect(clippy::too_many_arguments, reason = "one render's context")]
fn rich(
	ui: &mut Ui<Tern>,
	row: NodeId,
	body: NodeId,
	data: &MimeBundle,
	metadata: &Map<String, Value>,
	cx: &Context<'_>,
	dark: bool,
	images: &mut Vec<ImageSlot>,
	web_dark: &mut Option<bool>,
) -> (Body, Copyable) {
	let plain = data
		.get(stencil_filetype::mime::TEXT_PLAIN)
		.and_then(Value::as_str)
		.map(ansi::strip);
	let fixed = |text: Option<String>| Copyable {
		text: CopyText::Fixed(text.unwrap_or_default()),
		html: None,
		file: None,
		url:  None,
	};
	let choice = data.choose(Destination::Display { interactive: cx.interactive_html });
	let Some((mime, kind)) = choice.show else {
		let note = if choice.widget {
			tr!("blocks.notebook.widgets_need_ipython_s_widget_comms").into_owned()
		} else {
			let formats = data
				.0
				.keys()
				.map(String::as_str)
				.collect::<Vec<_>>()
				.join(", ");
			tr!("blocks.notebook.no_renderer_for_formats", formats = formats)
		};
		notice(ui, body, &note);
		return (Body::Static, fixed(plain));
	};
	if choice.widget {
		notice(ui, body, &tr!("blocks.notebook.widgets_need_ipython_s_widget_comms_showing_text"));
	}
	ui.add_class(row, kind_class(kind));
	let value = data.0.get(mime);
	let text = value.and_then(Value::as_str).unwrap_or_default();
	let meta = metadata.get(mime).and_then(Value::as_object);
	match kind {
		Kind::Plain => {
			let (view, shared) = text_body(ui, body, text);
			(Body::Text(view), Copyable {
				text: CopyText::Ansi(shared),
				html: None,
				file: None,
				url:  None,
			})
		},
		Kind::Html => {
			let nodes = stencil_notebook::html::parse(text);
			if cx.interactive_html && stencil_notebook::html::has_script(&nodes) {
				*web_dark = Some(dark);
				return web_body(ui, body, Content::Html(text), cx.runtime, dark, plain, Some(text));
			}
			let wrap = ui.create(Tag::Div);
			ui.add_class(wrap, "nbo-html");
			ui.append(body, wrap);
			let built = html::mount(ui, wrap, &nodes, &html::Cx {
				images: cx.images,
				block:  cx.block,
				dir:    cx.dir,
			});
			if built.cut {
				notice(ui, body, &tr!("blocks.notebook.output_cut_short_too_many_elements_to_show"));
			}
			images.extend(built.images);
			let copy = Copyable {
				text: CopyText::Fixed(plain.unwrap_or_else(|| ui.text_content(wrap))),
				html: Some(text.to_owned()),
				file: None,
				url:  None,
			};
			(Body::Static, copy)
		},
		Kind::Javascript => {
			*web_dark = Some(dark);
			web_body(ui, body, Content::Script(text), cx.runtime, dark, plain, None)
		},
		Kind::Markdown | Kind::Latex => {
			let source = if kind == Kind::Latex {
				latex(text)
			} else {
				text.to_owned()
			};
			let view = MarkdownView::<Tern>::default().source(source);
			let view = cx.images.wire(view, cx.block, cx.dir.to_owned(), None);
			let handle = lightbox::hooked(view).mount(ui, body);
			ui.add_class(handle.root, "nbo-md");
			(Body::Markdown(Box::new(handle)), fixed(Some(text.to_owned())))
		},
		Kind::Image(file) => {
			let el = ui.create(Tag::Img);
			ui.add_class(el, "nbo-img");
			let unconfined = meta
				.and_then(|m| m.get("unconfined"))
				.and_then(Value::as_bool)
				.unwrap_or(false);
			ui.toggle_class(el, "unconfined", unconfined);
			ui.toggle_class(body, "unconfined", unconfined);
			match metadata.get("needs_background").and_then(Value::as_str) {
				Some("light") => ui.add_class(el, "plate-light"),
				Some("dark") => ui.add_class(el, "plate-dark"),
				_ => {},
			}
			if let Some(alt) = plain.as_deref().filter(|t| !t.is_empty()) {
				ui.set_attr(el, "alt", alt.to_owned());
			}
			ui.append(body, el);
			let want = ["width", "height"].map(|k| {
				meta
					.and_then(|m| m.get(k))
					.and_then(Value::as_f64)
					.filter(|v| v.is_finite() && *v > 0.0)
					.map(|v| v as f32)
			});
			let src = if file == FileType::Svg {
				Src::Bytes(text.as_bytes())
			} else {
				Src::Base64(text)
			};
			let (key, picture, hold) = cx.images.picture(ui, src, images::header_size(src));
			let slot = ImageSlot { el, key, want, hold };
			slot.show(ui, picture);
			images.push(slot);
			let payload = if file == FileType::Svg {
				Payload::Text(Rc::from(text))
			} else {
				Payload::Base64(Rc::from(text))
			};
			let copy = Copyable {
				text: CopyText::Fixed(plain.unwrap_or_default()),
				html: None,
				file: Some((payload, file)),
				url:  None,
			};
			(Body::Static, copy)
		},
		Kind::Json => {
			let value = value.cloned().unwrap_or(Value::Null);
			let pretty = serde_json::to_string_pretty(&value).unwrap_or_default();
			json::mount(ui, body, value);
			(Body::Static, fixed(Some(pretty)))
		},
		Kind::Pdf => {
			pdf_chip(ui, body, text, cx.dir);
			let copy = Copyable {
				text: CopyText::Fixed(plain.unwrap_or_default()),
				html: None,
				file: Some((Payload::Base64(Rc::from(text)), FileType::Pdf)),
				url:  None,
			};
			(Body::Static, copy)
		},
	}
}

/// The class a row gets for what it shows.
const fn kind_class(kind: Kind) -> &'static str {
	match kind {
		Kind::Javascript => "k-web",
		Kind::Html => "k-html",
		Kind::Markdown => "k-md",
		Kind::Latex => "k-latex",
		Kind::Image(_) => "k-img",
		Kind::Json => "k-json",
		Kind::Pdf => "k-pdf",
		Kind::Plain => "k-text",
	}
}

/// Mounts a text body showing `text`.
fn text_body(
	ui: &mut Ui<Tern>,
	body: NodeId,
	text: &str,
) -> (Rc<RefCell<StreamView>>, Rc<RefCell<String>>) {
	let mut view = StreamView::mount(ui, body);
	view.set(ui, text);
	let shared = view.text();
	(Rc::new(RefCell::new(view)), shared)
}

/// Mounts a web view body showing `content`; `html`: the fragment, for
/// Copy's rich flavor. In a browser tab the page is a `blob:` URL in a
/// sandboxed frame. Without a page, a notice and the plain text.
#[cfg(wasm)]
fn web_body(
	ui: &mut Ui<Tern>,
	body: NodeId,
	content: Content<'_>,
	_runtime: &Path,
	dark: bool,
	plain: Option<String>,
	html: Option<&str>,
) -> (Body, Copyable) {
	let copy = Copyable {
		text: CopyText::Fixed(plain.clone().unwrap_or_default()),
		html: html.map(str::to_owned),
		file: None,
		url:  None,
	};
	match web::Blob::new(content, dark) {
		Ok(blob) => {
			web::mount(ui, body, blob.url(), true);
			(Body::Web(blob), copy)
		},
		Err(e) => {
			tracing::warn!(error = %e, "cannot make a notebook web page");
			notice(ui, body, &tr!("blocks.notebook.interactive_output_couldn_t_load"));
			if let Some(text) = &plain {
				let (view, _) = text_body(ui, body, text);
				return (Body::Text(view), copy);
			}
			(Body::Static, copy)
		},
	}
}

/// Mounts a web view body showing `content`; `html`: the fragment, for
/// Copy's rich flavor. Without a page (the runtime directory is not
/// writable), a notice and the plain text.
#[cfg(native)]
fn web_body(
	ui: &mut Ui<Tern>,
	body: NodeId,
	content: Content<'_>,
	runtime: &Path,
	dark: bool,
	plain: Option<String>,
	html: Option<&str>,
) -> (Body, Copyable) {
	let copy = |url| Copyable {
		text: CopyText::Fixed(plain.clone().unwrap_or_default()),
		html: html.map(str::to_owned),
		file: None,
		url,
	};
	match web::write(runtime, content, dark) {
		Ok(path) => {
			let url = web::file_url(&path);
			// A `file://` page is already apart from the app.
			web::mount(ui, body, &url, false);
			(Body::Static, copy(Some(url)))
		},
		Err(e) => {
			tracing::warn!(error = %e, "cannot write a notebook web page");
			notice(
				ui,
				body,
				&tr!("blocks.notebook.interactive_output_needs_a_writable_runtime_folder"),
			);
			if let Some(text) = &plain {
				let (view, _) = text_body(ui, body, text);
				return (Body::Text(view), copy(None));
			}
			(Body::Static, copy(None))
		},
	}
}

/// Appends a quiet notice line.
fn notice(ui: &mut Ui<Tern>, body: NodeId, text: &str) {
	let el = ui.create(Tag::Div);
	ui.add_class(el, "nbo-note");
	let icon = Icon::Info.mount(ui, el).root;
	ui.add_class(icon, "ico");
	ui.set_attr(icon, "aria-hidden", "true");
	let label = ui.create(Tag::Span);
	ui.append_text(label, text);
	ui.append(el, label);
	ui.append(body, el);
}

/// A PDF output's chip: icon, label, size and Save….
fn pdf_chip(ui: &mut Ui<Tern>, body: NodeId, data: &str, dir: &Path) {
	let chip = ui.create(Tag::Div);
	ui.add_class(chip, "nbo-file");
	let icon = Icon::FilePdf.mount(ui, chip).root;
	ui.add_class(icon, "ico");
	ui.set_attr(icon, "aria-hidden", "true");
	let label = ui.create(Tag::Span);
	ui.add_class(label, "lbl");
	ui.append_text(label, &tr!("blocks.notebook.pdf_output"));
	ui.append(chip, label);
	let bytes = data.bytes().filter(|b| !b.is_ascii_whitespace()).count() / 4 * 3;
	let size = ui.create(Tag::Span);
	ui.add_class(size, "meta");
	ui.append_text(size, &file_size(bytes));
	ui.append(chip, size);
	let save = ui.create(Tag::Button);
	ui.add_class(save, "nbo-btn");
	ui.set_attr(save, "title", tr!("blocks.notebook.save_the_pdf"));
	ui.append_text(save, &tr!("blocks.notebook.save_2"));
	ui.append(chip, save);
	let payload = Payload::Base64(Rc::from(data));
	let dir = dir.to_owned();
	ui.on(save, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		ask_save(app, &payload, FileType::Pdf, &dir);
	});
	ui.append(body, chip);
}

/// `bytes` in binary units (`12 KB`).
fn file_size(bytes: usize) -> String {
	const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
	let mut value = bytes as f64;
	let mut unit = 0;
	while value >= 1024.0 && unit + 1 < UNITS.len() {
		value /= 1024.0;
		unit += 1;
	}
	if unit == 0 || value >= 10.0 {
		format!("{value:.0} {}", UNITS[unit])
	} else {
		format!("{value:.1} {}", UNITS[unit])
	}
}

/// TeX for the markdown view: bare TeX wrapped in `$$…$$`; `\[…\]` and
/// `\(…\)` turned into dollars; dollar-delimited text kept.
fn latex(tex: &str) -> String {
	let t = tex.trim();
	if t.starts_with('$') {
		return t.to_owned();
	}
	if let Some(inner) = t.strip_circumfix("\\[", "\\]") {
		return format!("$$\n{}\n$$", inner.trim());
	}
	if let Some(inner) = t.strip_circumfix("\\(", "\\)") {
		return format!("${}$", inner.trim());
	}
	format!("$$\n{t}\n$$")
}

/// Whether the document shows the dark theme.
fn dark(ui: &Ui<Tern>) -> bool {
	ui.attr(ui.root(), "data-theme")
		.and_then(|v| v.text())
		.is_some_and(|t| t == "dark")
}

/// The part of the viewport where `root`'s content shows (its own box when
/// it scrolls).
fn visible(ui: &mut Ui<Tern>, root: NodeId, scrolled: bool) -> gfx::Rect {
	let gfx::Size { w, h } = ui.viewport;
	let page = gfx::Rect { x: 0.0, y: 0.0, w, h };
	if !scrolled {
		return page;
	}
	let r = ui.rect(root);
	let top = r.y.max(0.0);
	let bottom = (r.y + r.h).min(h);
	gfx::Rect { x: page.x, y: top, w, h: (bottom - top).max(0.0) }
}

/// The menu of an output.
fn menu_items(copy: &Rc<Copyable>, dir: &Path) -> Vec<MenuItem<Tern>> {
	let mut items = Vec::new();
	let c = Rc::clone(copy);
	items.push(
		MenuItem::new(tr!("blocks.notebook.copy_output"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| {
				app.system.set_clipboard(stencil_window::ClipboardData {
					text: Some(c.plain()),
					html: c.html.clone(),
					..stencil_window::ClipboardData::default()
				});
			}),
	);
	if let Some((payload, file)) = &copy.file {
		let file = *file;
		let is_pdf = file == FileType::Pdf;
		if !is_pdf {
			let p = payload.clone();
			items.push(
				MenuItem::new(tr!("blocks.notebook.copy_image"))
					.lead(Icon::Image)
					.on_click(move |app: &mut Tern| copy_image(app, &p, file)),
			);
		}
		let (p, dir) = (payload.clone(), dir.to_owned());
		items.push(
			MenuItem::new(if is_pdf {
				tr!("blocks.notebook.save_pdf_as")
			} else {
				tr!("blocks.notebook.save_image_as")
			})
			.lead(Icon::Download)
			.on_click(move |app: &mut Tern| ask_save(app, &p, file, &dir)),
		);
	}
	if let Some(url) = copy.url.clone() {
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new(tr!("blocks.notebook.open_in_browser_block"))
				.lead(Icon::Globe)
				.on_click(move |app: &mut Tern| {
					app.session
						.new_browser(&url, crate::session::file::Where::Beside);
					app.render();
				}),
		);
	}
	items
}

/// Copy image: the picture on the clipboard (SVG drawn at 2× on the GPU,
/// as the screen draws it).
fn copy_image(app: &mut Tern, payload: &Payload, file: FileType) {
	let Some(bytes) = payload.bytes() else {
		return;
	};
	if file == FileType::Svg {
		let fonts = SvgFonts::of(&mut app.ui.fonts);
		let picture = Svg::parse(&bytes, Some(&fonts))
			.map_err(|e| e.to_string())
			.and_then(|svg| {
				stencil_ui::picture::Picture::at_scale(svg, 2.0)
					.filter(|p| {
						let b = p.bounds();
						u64::from(b.width) * u64::from(b.height) <= stencil_ui::picture::MAX_PIXELS
					})
					.ok_or_else(|| tr!("blocks.notebook.image_too_large").into_owned())
			});
		match picture {
			Ok(picture) => {
				let size = picture.size;
				let data = stencil_window::ClipboardData::default();
				stencil_ui::picture::copy(app, picture, 1.0, data, move |app: &mut Tern, data| {
					if let Some(data) = data {
						copied(app, data, size);
					} else {
						let [w, h] = size;
						copy_failed(app, &tr!("blocks.notebook.w_h_px", w = w, h = h));
					}
				});
			},
			Err(e) => copy_failed(app, &e),
		}
		return;
	}
	let bitmap = stencil_image::Format::sniff(&bytes)
		.ok_or_else(|| {
			stencil_image::Error::Malformed(tr!("blocks.notebook.unknown_image_format").into_owned())
		})
		.and_then(|f| stencil_image::decode(f, &bytes, stencil_image::Limits::NONE));
	match bitmap {
		Ok(b) => {
			let size = [b.width, b.height];
			let image = stencil_window::Image {
				width:    b.width,
				height:   b.height,
				scale:    1.0,
				pixels:   Arc::from(b.pixels),
				template: false,
			};
			let data = stencil_window::ClipboardData {
				image: Some(image),
				..stencil_window::ClipboardData::default()
			};
			copied(app, data, size);
		},
		Err(e) => copy_failed(app, &e.to_string()),
	}
}

/// Puts `data`, an image of `size` pixels, on the clipboard and says so.
fn copied(app: &mut Tern, data: stencil_window::ClipboardData, [w, h]: [u32; 2]) {
	app.system.set_clipboard(data);
	stencil_kit::toast(
		&mut app.ui,
		&tr!("blocks.notebook.copied_the_image"),
		&tr!("blocks.notebook.w_h_px", w = w, h = h),
	);
}

/// Says the image could not be copied, for `reason`.
fn copy_failed(app: &mut Tern, reason: &str) {
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Error,
		&tr!("blocks.notebook.couldn_t_copy_the_image"),
		reason,
	);
}

/// The localized filter name in the Save dialog.
fn filter_name(file: FileType) -> std::borrow::Cow<'static, str> {
	match file {
		FileType::Png => tr!("blocks.notebook.png_image"),
		FileType::Jpeg => tr!("blocks.notebook.jpeg_image"),
		FileType::Gif => tr!("blocks.notebook.gif_image"),
		FileType::Webp => tr!("blocks.notebook.webp_image"),
		FileType::Bmp => tr!("blocks.notebook.bmp_image"),
		FileType::Svg => tr!("blocks.notebook.svg_image"),
		FileType::Pdf => tr!("blocks.notebook.pdf_document"),
		_ => tr!("blocks.notebook.file"),
	}
}

/// Save image as… / Save PDF as…: the system writes it where the user
/// says (a download in a browser tab, the share sheet on iOS); [`saved`]
/// reports how it went.
fn ask_save(app: &mut Tern, payload: &Payload, file: FileType, dir: &Path) {
	let Some(bytes) = payload.bytes() else {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("blocks.notebook.couldn_t_read_the_output"),
			"",
		);
		return;
	};
	let ext = file
		.extension()
		.expect("images and PDFs have file extensions");
	let pdf = file == FileType::Pdf;
	// A remote notebook's folder is no path here.
	let directory = Some(dir.to_owned()).filter(|d| d.is_dir());
	let noun = if pdf { "PDF" } else { "image" };
	app.system.save_file_then(
		SaveDialog {
			title: Some(
				(if pdf {
					tr!("blocks.notebook.save_pdf_as_2")
				} else {
					tr!("blocks.notebook.save_image_as_2")
				})
				.into_owned(),
			),
			button: Some(tr!("blocks.notebook.save").into_owned()),
			directory,
			name: Some(format!("output.{ext}")),
			filters: vec![FileFilter {
				name:       filter_name(file).into_owned(),
				extensions: vec![ext.to_owned()],
			}],
			..SaveDialog::default()
		},
		Arc::from(bytes),
		move |app: &mut Tern, result| saved(app, noun, &result),
	);
}

/// The Save dialog for an output's `noun` (`image`, `PDF`) answered.
fn saved(app: &mut Tern, noun: &str, result: &DialogResult) {
	match result {
		DialogResult::Written(Ok(true)) => {
			stencil_kit::toast(
				&mut app.ui,
				&tr!("blocks.notebook.saved_the_noun", noun = stencil_i18n::Arg::display(&noun)),
				"",
			);
		},
		DialogResult::Written(Err(e)) => {
			tracing::error!(error = %e, "cannot save a notebook output");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!(
					"blocks.notebook.couldn_t_save_the_noun",
					noun = stencil_i18n::Arg::display(&noun)
				),
				e,
			);
		},
		_ => {},
	}
}

#[cfg(test)]
mod tests {
	use super::latex;

	#[test]
	fn latex_gets_display_delimiters() {
		assert_eq!(latex("x^2"), "$$\nx^2\n$$");
		assert_eq!(latex("$x$"), "$x$");
		assert_eq!(latex("\\[ a \\]"), "$$\na\n$$");
		assert_eq!(latex("\\(a\\)"), "$a$");
	}
}
