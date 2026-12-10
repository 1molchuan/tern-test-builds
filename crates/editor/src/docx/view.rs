//! [`DocxView`]: the file view's Document mode. A document's bytes are imported
//! on a worker ([`crate::doc_import::import`]) and drawn read-only by kit's
//! Markdown renderer in a reading column (`div.ed-docx > .ed-docx-col > .md`);
//! its pictures decode on workers ([`Pictures`]), filling in as they land. When
//! an importer returns a table of contents or attachments, they render above
//! the body (TOC items scroll to heading anchors; attachment buttons call
//! [`EditorHost::open_attachment`]). Links open through the host
//! ([`stencil_code::CodeHost::open`]); a document that does not read shows why
//! in a card.

use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc};

use stencil_code::{OpenTarget, work};
use stencil_hash::HashMap;
use stencil_highlight::Fill;
use stencil_icons::Icon;
use stencil_markdown_view::{Builder, Hooks, Images};
use stencil_thread::Wake;
use stencil_ui::{EventKind, Modifiers, NodeId, Ui, ui};

use crate::{EditorHost, doc_import::ImportedDoc, pictures::Pictures};

/// A document shown read-only in Document mode (see the module docs).
pub struct DocxView {
	/// Block id (for host callbacks such as [`EditorHost::open_attachment`]).
	id:         u64,
	/// `div.ed-docx`: the scroller, focusable.
	root:       NodeId,
	/// `.ed-docx-col`: the reading column.
	col:        NodeId,
	/// The bytes shown (or being read).
	bytes:      Option<Arc<[u8]>>,
	/// The file path/name for importer dispatch.
	name:       String,
	/// The read under way.
	reading:    Option<work::Handle<Result<ImportedDoc, String>>>,
	/// The document's pictures by the source its Markdown names them with.
	media:      HashMap<String, Arc<[u8]>>,
	/// Their decodes, shared with the renderer's image hook.
	pictures:   Rc<RefCell<Pictures>>,
	/// The drawn images still waiting for their pictures.
	images:     Images,
	/// Kit's code highlight cache.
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
		let scroller = r.root;
		let col = r.col;
		ui.on(r.root, EventKind::Click, move |app: &mut A, ev| {
			let ui = app.ui();
			let Some(href) = ui
				.closest(ev.target, "a[href]")
				.and_then(|a| ui.attr(a, "href")?.text().map(|t| t.into_owned()))
			else {
				return;
			};
			if let Some(slug) = href.strip_prefix('#') {
				ev.stop();
				crate::markup::scroll_to_anchor(ui, scroller, col, slug);
			} else if crate::file::has_scheme(&href) {
				ev.stop();
				app.open(id, &OpenTarget::Url(href), Modifiers::default());
			}
		});
		Self {
			id,
			root: r.root,
			col: r.col,
			bytes: None,
			name: String::new(),
			reading: None,
			media: HashMap::default(),
			pictures: Rc::new(RefCell::new(Pictures::new(waker.clone(), &mut ui.fonts))),
			images: Images::default(),
			highlights: Vec::new(),
		}
	}

	/// `.ed-docx`.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Shows the document `bytes` at `name`: imported on a worker via
	/// [`crate::doc_import::import`], drawn by [`Self::tick`] once read. Cheap
	/// when they are the bytes and name already shown.
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>, name: &str, waker: &Wake) {
		if self.bytes.as_ref().is_some_and(|b| Arc::ptr_eq(b, bytes)) && self.name == name {
			return;
		}
		self.clear(ui);
		self.bytes = Some(Arc::clone(bytes));
		name.clone_into(&mut self.name);
		self.reading = Some(work::spawn(
			Read {
				path:   PathBuf::from(name),
				bytes:  Arc::clone(bytes),
				locale: stencil_i18n::active_locale(),
				done:   false,
			},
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
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut busy = false;
		if let Some(reading) = &self.reading {
			let mut out = None;
			let done = reading.drain(|read| out = Some(read));
			match out {
				Some(Ok(doc)) => {
					self.reading = None;
					self.draw(ui, doc);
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

	/// Draws the imported document (optional TOC, optional attachments, body).
	fn draw<A: EditorHost>(&mut self, ui: &mut Ui<A>, imported: ImportedDoc) {
		let _span = tracing::debug_span!("docx_draw", bytes = imported.markdown.len()).entered();
		ui.remove_class(self.root, "loading");
		self.media = imported.media;
		let md = ui.create(stencil_ui::Tag::Div);
		ui.add_class(md, "md");
		if !imported.toc.is_empty() {
			let scroller = self.root;
			let nav = ui!(ui, self.col =>
				<nav class="ed-docx-toc" aria-label={stencil_i18n::tr!("data_docx.contents")}>
					<div class="ed-docx-toc-h">{stencil_i18n::tr!("data_docx.contents")}</div>
					<div ref=list class="ed-docx-toc-list"/>
				</nav>
			);
			for entry in imported.toc {
				let anchor = entry.anchor;
				let level = entry.level.clamp(1, 6).to_string();
				ui!(ui, nav.list =>
					<button class="ed-docx-toc-item" data-level={level}
						on:click={move |app: &mut A, _| {
							crate::markup::scroll_to_anchor(app.ui(), scroller, md, &anchor);
						}}>
						{entry.title}
					</button>
				);
			}
		}
		if !imported.attachments.is_empty() {
			let id = self.id;
			let bar = ui!(ui, self.col =>
				<div class="ed-docx-att-bar" role="region" aria-label={stencil_i18n::tr!("data_docx.attachments")}>
					<div class="ed-docx-att-h">{stencil_i18n::tr!("data_docx.attachments")}</div>
					<div ref=list class="ed-docx-att-list"/>
				</div>
			);
			for att in imported.attachments {
				let size = crate::human_size(att.bytes.len() as u64);
				let name = att.name;
				let bytes = att.bytes;
				let label = name.clone();
				ui!(ui, bar.list =>
					<button class="ed-docx-att"
						on:click={move |app: &mut A, _| {
							app.open_attachment(id, &name, Arc::clone(&bytes));
						}}>
						<i:file class="ed-docx-att-ic"/>
						<span class="ed-docx-att-name">{label}</span>
						<span class="ed-docx-att-size">{size}</span>
					</button>
				);
			}
		}
		ui.append(self.col, md);
		let opts = stencil_markdown::Options {
			math: stencil_markdown::Math::Off,
			..stencil_markdown::Options::default()
		};
		let doc = stencil_markdown::parse(&imported.markdown, &opts);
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
		tracing::warn!(error = why, "cannot read a document");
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

/// Imports a document on a worker.
struct Read {
	/// File path for importer dispatch.
	path:   PathBuf,
	/// The file's bytes.
	bytes:  Arc<[u8]>,
	/// Locale of the view that started this read.
	locale: stencil_i18n::Locale,
	/// Published.
	done:   bool,
}

impl work::Task for Read {
	type Out = Result<ImportedDoc, String>;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			out.push(stencil_i18n::with_locale(self.locale.clone(), || {
				crate::doc_import::import(&self.path, &self.bytes)
			}));
		}
		true
	}
}
