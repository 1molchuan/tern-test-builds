//! [`DocxView`]: the file view's Document mode. A Word document's bytes are
//! read on a worker ([`super::parse`]) and drawn read-only by kit's Markdown
//! renderer in a reading column (`div.ed-docx > .ed-docx-col > .md`); its
//! pictures come out of the package and decode on workers ([`Pictures`]),
//! filling in as they land. A link opens through the host
//! ([`stencil_code::CodeHost::open`]); a document that does not read shows
//! why in a card.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use stencil_code::{OpenTarget, work};
use stencil_hash::HashMap;
use stencil_highlight::Fill;
use stencil_icons::Icon;
use stencil_markdown_view::{Builder, Hooks, Images};
use stencil_thread::Wake;
use stencil_ui::{EventKind, HasUi, Modifiers, NodeId, Ui, ui};

use super::{Docx, parse};
use crate::{EditorHost, pictures::Pictures};

/// A Word document, read-only (see the module docs).
pub struct DocxView {
	/// `div.ed-docx`: the scroller, focusable.
	root:       NodeId,
	/// `.ed-docx-col`: the reading column.
	col:        NodeId,
	/// The bytes shown (or being read).
	bytes:      Option<Arc<[u8]>>,
	/// The read under way.
	reading:    Option<work::Handle<Result<Docx, String>>>,
	/// The document's pictures by the source its Markdown names them with.
	media:      HashMap<String, Arc<[u8]>>,
	/// Their decodes, shared with the renderer's image hook.
	pictures:   Rc<RefCell<Pictures>>,
	/// The drawn images still waiting for their pictures.
	images:     Images,
	/// Kit's code highlight cache (a document draws no code blocks).
	highlights: Vec<Fill>,
}

impl DocxView {
	/// Mounts an empty view of block `id` into `parent`; `waker` wakes the
	/// window when a read or a picture lands.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: &Wake) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-docx" tabindex="0" role="document" aria-label={stencil_i18n::tr!("data_docx.document")}>
				<div ref=col class="ed-docx-col"/>
			</div>
		);
		ui.on(r.root, EventKind::Click, move |app: &mut A, ev| {
			let ui = app.ui();
			let Some(href) = ui
				.closest(ev.target, "a[href]")
				.and_then(|a| ui.attr(a, "href")?.text().map(|t| t.into_owned()))
			else {
				return;
			};
			if crate::file::has_scheme(&href) {
				ev.stop();
				app.open(id, &OpenTarget::Url(href), Modifiers::default());
			}
		});
		Self {
			root:       r.root,
			col:        r.col,
			bytes:      None,
			reading:    None,
			media:      HashMap::default(),
			pictures:   Rc::new(RefCell::new(Pictures::new(waker.clone(), &mut ui.fonts))),
			images:     Images::default(),
			highlights: Vec::new(),
		}
	}

	/// `.ed-docx`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Shows the document `bytes` (a `.docx` file): read on a worker, drawn
	/// by [`Self::tick`] once read. Cheap when they are the bytes shown.
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>, waker: &Wake) {
		if self.bytes.as_ref().is_some_and(|b| Arc::ptr_eq(b, bytes)) {
			return;
		}
		self.clear(ui);
		self.bytes = Some(Arc::clone(bytes));
		self.reading = Some(work::spawn(
			Read { bytes: Arc::clone(bytes), locale: stencil_i18n::active_locale(), done: false },
			waker.clone(),
		));
		ui.add_class(self.root, "loading");
	}

	/// Whether the document is read and drawn, its pictures in place.
	pub const fn settled(&self) -> bool {
		self.reading.is_none() && self.images.is_empty()
	}

	/// Per frame: draws the document once read, answers its pictures from
	/// the package and draws them in as they decode. Returns whether more
	/// is on its way.
	pub fn tick<A: HasUi>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut busy = false;
		if let Some(reading) = &self.reading {
			let mut out = None;
			let done = reading.drain(|read| out = Some(read));
			match out {
				Some(Ok(docx)) => {
					self.reading = None;
					self.draw(ui, docx);
				},
				Some(Err(error)) => {
					self.reading = None;
					self.fail(ui, &error);
				},
				None if done => {
					self.reading = None;
					self.fail(ui, &stencil_i18n::tr!("data_docx.read_stopped"));
				},
				None => busy = true,
			}
		}
		let requests = self.pictures.borrow_mut().take_requests();
		// Answered pictures decode from the next frame on.
		busy |= !requests.is_empty();
		for src in requests {
			let bytes = self
				.media
				.get(&src)
				.cloned()
				.ok_or_else(|| stencil_i18n::tr!("data_docx.picture_missing").into_owned());
			self.pictures.borrow_mut().answer(&src, bytes);
		}
		busy |= self.pictures.borrow_mut().land(ui);
		if !self.pictures.borrow_mut().take_landed().is_empty() {
			self.images.refresh(ui, &self.hooks());
		}
		busy
	}

	/// Frees the pictures' uploads (the host calls it before removing the
	/// view).
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.pictures.borrow_mut().release(ui);
	}

	/// The renderer's hooks: pictures from [`Self::pictures`].
	fn hooks<A: 'static>(&self) -> Hooks<A> {
		let pictures = Rc::clone(&self.pictures);
		Hooks {
			on_image: Some(Rc::new(move |_: &mut Ui<A>, src: &str| {
				pictures.borrow_mut().picture(src).into()
			})),
			..Hooks::default()
		}
	}

	/// Drops what shows.
	fn clear<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.release(ui);
		self.reading = None;
		self.media.clear();
		self.images = Images::default();
		ui.clear_children(self.col);
		ui.remove_class(self.root, "loading");
		ui.remove_class(self.root, "failed");
	}

	/// Draws the read document.
	fn draw<A: HasUi>(&mut self, ui: &mut Ui<A>, docx: Docx) {
		let _span = tracing::debug_span!("docx_draw", bytes = docx.markdown.len()).entered();
		ui.remove_class(self.root, "loading");
		self.media = docx.media;
		let md = ui.create(stencil_ui::Tag::Div);
		ui.add_class(md, "md");
		ui.append(self.col, md);
		let opts = stencil_markdown::Options {
			math: stencil_markdown::Math::Off,
			..stencil_markdown::Options::default()
		};
		let doc = stencil_markdown::parse(&docx.markdown, &opts);
		let hooks = self.hooks();
		let built = Builder::new(ui, &hooks, &mut self.highlights)
			.lazy(true)
			.build(md, &doc);
		self.images = built.images;
	}

	/// Shows why the document could not be read.
	#[expect(
		clippy::needless_pass_by_ref_mut,
		reason = "`ui!` builds the error children through `ui` mutably; clippy does not see into \
		          the macro"
	)]
	fn fail<A: 'static>(&mut self, ui: &mut Ui<A>, why: &str) {
		tracing::warn!(error = why, "cannot read a Word document");
		ui.remove_class(self.root, "loading");
		ui.add_class(self.root, "failed");
		ui!(ui, self.col =>
			<div class="ed-err" role="status">
				<span class="ed-err-ic"><i:doc/></span>
				<div class="ed-err-t">{stencil_i18n::tr!("data_docx.read_failed")}</div>
				<div class="ed-err-s">{why.to_owned()}</div>
			</div>
		);
	}
}

/// Reads a document on a worker.
struct Read {
	/// The file's bytes.
	bytes:  Arc<[u8]>,
	/// Locale of the view that started this read.
	locale: stencil_i18n::Locale,
	/// Published.
	done:   bool,
}

impl work::Task for Read {
	type Out = Result<Docx, String>;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			out.push(stencil_i18n::with_locale(self.locale.clone(), || {
				parse(&self.bytes).map_err(|error| error.to_string())
			}));
		}
		true
	}
}
