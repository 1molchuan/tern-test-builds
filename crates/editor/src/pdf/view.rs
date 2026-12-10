//! [`PdfView`]: the native GPU PDF viewer (`Mode::Pdf`).
//!
//! Opens PDF bytes off the UI thread via `stencil_code::work`, lays out a
//! continuous vertical stack of pages inside a native scroll container, renders
//! visible pages (+ 1-page lookahead) into `stencil_pdf_gfx::PdfDrawing`s with
//! an LRU [`PageCache`], and supports zoom, rotation, outline navigation,
//! encrypted PDF password unlock, text selection & copy, cross-page search, and
//! interactive link annotations.

use std::{
	cell::RefCell,
	rc::Rc,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use stencil_code::{
	OpenTarget,
	find::{FindBar, FindDirection, FindOption, FindSkin, FindTarget, Mode as FindMode},
	keys::Chord,
	work::{self, Budget, Handle, Task},
};
use stencil_hash::{HashMap, HashSet};
use stencil_icons::Icon;
use stencil_kit::IconButton;
use stencil_math::{Rect, Size};
use stencil_pdf::{
	Annotation, AnnotationAction, AnnotationType, Destination, DestinationFit, DocumentOptions,
	OutlineItem, PdfDocument, PdfError, PdfMetadata, TextContent,
};
use stencil_pdf_gfx::{PageCache, PdfDrawing, PdfFonts};
use stencil_thread::Wake;
use stencil_ui::{
	BeforeInput, Component as _, Cursor, EditCommand, EditContext, Event, EventKind, Key, Modifiers,
	NodeId, PointerButton, ScrollBehavior, Ui,
	css::{Length, Property as P},
	ui,
};

use super::paint::{PageHighlight, PageSlot, PdfScene, PdfStagePainted, Shared};
use crate::{EditorHost, PdfMut};

/// Vertical gap between consecutive PDF pages (CSS px).
const PAGE_GAP: f32 = 16.0;
/// Horizontal padding around the page stack (CSS px).
const STAGE_PAD_X: f32 = 24.0;
/// Vertical padding above the first and below the last page (CSS px).
const STAGE_PAD_Y: f32 = 20.0;
/// Minimum zoom percentage.
const MIN_ZOOM_PCT: f32 = 25.0;
/// Maximum zoom percentage.
const MAX_ZOOM_PCT: f32 = 400.0;
/// Stepped zoom levels (percent).
const ZOOM_STEPS: &[f32] = &[
	25.0, 33.0, 50.0, 67.0, 75.0, 90.0, 100.0, 110.0, 125.0, 150.0, 175.0, 200.0, 250.0, 300.0,
	400.0,
];
/// Memory budget for the LRU rendered-page cache (64 MiB).
const CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Maximum concurrent background page render tasks.
const MAX_IN_FLIGHT_PAGES: usize = 4;
/// Keyboard arrow scroll step (CSS px).
const ARROW_SCROLL_PX: f32 = 48.0;
/// Maximum drag distance (CSS px) that still counts as a click on a link.
const CLICK_SLOP_PX: f32 = 4.0;

/// Monotonic document id counter so retained GPU fragments never collide across
/// files.
static NEXT_DOC_ID: AtomicU64 = AtomicU64::new(1);

/// Zoom mode of a [`PdfView`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PdfZoom {
	/// Fit the widest page inside the viewport width.
	#[default]
	FitWidth,
	/// Fit the current page completely inside the viewport.
	FitPage,
	/// Explicit zoom percentage (`25.0..=400.0`).
	Percent(f32),
}

/// Status facts exposed for the toolbar and status bar.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PdfFacts {
	/// Total number of pages in the document.
	pub num_pages:    usize,
	/// Current 1-based page number (`0` when empty).
	pub current_page: usize,
	/// Size of the current (or first) page in PDF points.
	pub page_size:    Option<Size>,
	/// PDF header version (for example `"1.7"`).
	pub version:      String,
	/// Document title from metadata, if present.
	pub title:        Option<String>,
	/// Whether the document is encrypted.
	pub encrypted:    bool,
	/// Raw file size in bytes.
	pub bytes:        u64,
	/// Current effective zoom percentage.
	pub zoom:         f32,
}

/// Lightweight per-page metadata extracted immediately when a PDF opens.
#[derive(Clone, Copy, Debug)]
struct PageMeta {
	view_box: Rect,
	rotate:   i32,
	size:     Size,
}

/// Output of [`OpenTask`] when a PDF opens successfully.
struct OpenedDoc {
	doc:          PdfDocument,
	pages:        Vec<PageMeta>,
	metadata:     PdfMetadata,
	outline:      Vec<OutlineItem>,
	page_labels:  Option<Vec<String>>,
	version:      String,
	is_encrypted: bool,
}

/// Failure modes of [`OpenTask`].
enum OpenError {
	PasswordRequired,
	InvalidPassword,
	Other(String),
}

/// Background worker task opening a PDF document from bytes.
struct OpenTask {
	bytes:    Arc<[u8]>,
	password: Option<String>,
	done:     bool,
}

impl Task for OpenTask {
	type Out = Result<OpenedDoc, OpenError>;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			let opts = DocumentOptions { password: self.password.clone() };
			let res = match stencil_pdf::get_document(Arc::clone(&self.bytes), opts) {
				Ok(doc) => {
					let num = doc.num_pages();
					let mut pages = Vec::with_capacity(num);
					for i in 0..num {
						if let Ok(page) = doc.page(i) {
							let view_box = page.view();
							let rotate = page.rotate();
							let size = doc
								.page_size(i)
								.unwrap_or_else(|_| Size::new(view_box.w, view_box.h));
							pages.push(PageMeta { view_box, rotate, size });
						}
					}
					let metadata = doc.metadata();
					let outline = doc.outline();
					let page_labels = doc.page_labels();
					let version = doc.version().to_owned();
					let is_encrypted = doc.is_encrypted();
					Ok(OpenedDoc { doc, pages, metadata, outline, page_labels, version, is_encrypted })
				},
				Err(PdfError::PasswordRequired) => Err(OpenError::PasswordRequired),
				Err(PdfError::InvalidPassword) => Err(OpenError::InvalidPassword),
				Err(e) => Err(OpenError::Other(e.to_string())),
			};
			out.push(res);
		}
		true
	}
}

/// Output of [`RenderPageTask`].
struct PageRendered {
	page_index:  usize,
	drawing:     Result<Arc<PdfDrawing>, String>,
	text:        Option<Arc<TextContent>>,
	annotations: Option<Arc<[Annotation]>>,
}

/// Background worker task rendering one page to a GPU [`PdfDrawing`] and
/// extracting its searchable text and annotations.
struct RenderPageTask {
	doc:        PdfDocument,
	page_index: usize,
	fonts:      PdfFonts,
	done:       bool,
}

impl Task for RenderPageTask {
	type Out = PageRendered;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			let rendered = match self.doc.page(self.page_index) {
				Ok(page) => {
					let drawing = PdfDrawing::new(&page, Some(&self.fonts))
						.map(Arc::new)
						.map_err(|e| e.to_string());
					let text = page.text_content().ok();
					let annotations = page.annotations().ok();
					PageRendered { page_index: self.page_index, drawing, text, annotations }
				},
				Err(e) => PageRendered {
					page_index:  self.page_index,
					drawing:     Err(e.to_string()),
					text:        None,
					annotations: None,
				},
			};
			out.push(rendered);
		}
		true
	}
}

/// One search hit in PDF page coordinates.
#[derive(Clone, Debug)]
struct PdfSearchHit {
	page:  usize,
	rects: Vec<Rect>,
}

/// Background worker task searching extracted text across every page of a PDF.
struct SearchTask {
	doc:            PdfDocument,
	query:          String,
	case_sensitive: bool,
	next_page:      usize,
}

impl Task for SearchTask {
	type Out = Vec<PdfSearchHit>;

	fn run(&mut self, budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let total = self.doc.num_pages();
		let mut batch = Vec::new();
		while self.next_page < total {
			let idx = self.next_page;
			self.next_page += 1;
			if let Ok(page) = self.doc.page(idx)
				&& let Ok(tc) = page.text_content()
			{
				for m in tc.search(&self.query, self.case_sensitive) {
					batch.push(PdfSearchHit { page: idx, rects: m.rects });
				}
			}
			if budget.over() {
				if !batch.is_empty() {
					out.push(batch);
				}
				return false;
			}
		}
		if !batch.is_empty() {
			out.push(batch);
		}
		true
	}
}

/// Character-level position inside a PDF document's extracted text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TextPos {
	page: usize,
	item: usize,
	ch:   usize,
}

/// Active pointer drag state on the PDF canvas.
#[derive(Clone, Copy, Debug)]
struct DragState {
	start_x: f32,
	start_y: f32,
	moved:   bool,
	link:    bool,
}

/// Native GPU PDF viewer (see the module docs).
pub struct PdfView {
	/// Owning file block id.
	id:              u64,
	/// `.ed-pdf` root container.
	root:            NodeId,
	/// `.ed-pdf-outline` collapsible sidebar.
	sidebar:         NodeId,
	/// `.ed-pdf-outline-list` tree container.
	outline_list:    NodeId,
	/// `.ed-pdf-scroll` native scroll viewport.
	scroll:          NodeId,
	/// `.ed-pdf-canvas` painted multi-page surface.
	canvas:          NodeId,
	/// `.ed-pdf-overlay` password prompt or error card.
	overlay:         NodeId,
	/// Active password `<input>` when prompting to unlock an encrypted PDF.
	pw_input:        Option<NodeId>,
	/// `.ed-pdf-tools` toolbar controls mounted into `FileView::head.tools`.
	tools:           NodeId,
	/// Outline toggle button (hidden when document has no bookmarks).
	outline_btn:     NodeId,
	/// Separator after outline toggle (hidden with outline button).
	outline_sep:     NodeId,
	/// Previous-page button.
	prev_btn:        NodeId,
	/// `"1 / 12"` page readout label.
	page_readout:    NodeId,
	/// Next-page button.
	next_btn:        NodeId,
	/// Zoom readout label (`"Fit"`, `"125%"`).
	zoom_readout:    NodeId,
	/// Shared scene read by [`PdfStagePainted`].
	scene:           Shared,
	/// Shared font handle for `PdfDrawing::new`.
	fonts:           PdfFonts,
	/// LRU cache of rendered page drawings.
	cache:           PageCache,
	/// Waker used for background worker tasks.
	waker:           Wake,
	/// Raw PDF bytes currently shown or being opened.
	bytes:           Option<Arc<[u8]>>,
	/// Unique id of the currently loaded document.
	doc_id:          u64,
	/// Open document handle, once loaded.
	doc:             Option<PdfDocument>,
	/// Document metadata.
	metadata:        Option<PdfMetadata>,
	/// Document outline tree.
	outline:         Vec<OutlineItem>,
	/// Optional custom `/PageLabels`.
	page_labels:     Option<Vec<String>>,
	/// PDF header version string.
	version:         String,
	/// Whether the PDF is encrypted.
	encrypted:       bool,
	/// Whether an encrypted PDF is waiting for a password.
	locked:          bool,
	/// Fatal open error message, if any.
	error:           Option<String>,
	/// Whether the outline sidebar is open.
	outline_open:    bool,
	/// Active zoom mode.
	zoom:            PdfZoom,
	/// Effective scale factor (CSS px per PDF pt).
	scale:           f32,
	/// User clockwise rotation (`0`, `90`, `180`, `270`).
	rotation:        i32,
	/// Last observed viewport size of `.ed-pdf-scroll` (CSS px).
	viewport:        Size,
	/// Last observed scroll position of `.ed-pdf-scroll` (CSS px).
	last_scroll:     (f32, f32),
	/// Current 0-based page index.
	current_page:    usize,
	/// Document open task currently running.
	opening:         Option<Handle<Result<OpenedDoc, OpenError>>>,
	/// Per-page background render tasks currently running.
	in_flight:       HashMap<usize, Handle<PageRendered>>,
	/// Pages whose rendering failed (avoid re-spawning forever).
	failed_pages:    HashSet<usize>,
	/// Cached extracted text per page.
	text_cache:      HashMap<usize, Arc<TextContent>>,
	/// Cached annotations per page.
	annot_cache:     HashMap<usize, Arc<[Annotation]>>,
	/// Active text selection `(anchor, head)`.
	selection:       Option<(TextPos, TextPos)>,
	/// Pointer drag state while mouse button is held on the canvas.
	drag:            Option<DragState>,
	/// Floating find bar (`Cmd/Ctrl+F` & `Ctrl+G`).
	find:            FindBar,
	/// Active cross-page search worker.
	searching:       Option<Handle<Vec<PdfSearchHit>>>,
	/// All hits found for the active query in document order.
	search_hits:     Vec<PdfSearchHit>,
	/// Index of the active hit in `search_hits`.
	current_hit:     Option<usize>,
	/// Whether the next arriving search batch should auto-jump to a hit.
	seek_hit:        bool,
	/// Cached toolbar text so we avoid redundant DOM writes.
	shown_page_text: String,
	/// Cached zoom readout text.
	shown_zoom_text: String,
}

impl PdfView {
	/// Mounts a PDF viewer of block `id` into `parent` and its toolbar controls
	/// into `tools`.
	pub fn mount<A: EditorHost>(
		ui: &mut Ui<A>,
		parent: NodeId,
		tools: NodeId,
		id: u64,
		waker: &Wake,
	) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-pdf" tabindex="0" role="document" aria-label="PDF document">
				<div class="ed-pdf-shell">
					<aside ref=sidebar class="ed-pdf-outline ed-off" aria-label="Document outline">
						<div class="ed-pdf-outline-head">
							<span class="ed-pdf-outline-title">"Outline"</span>
						</div>
						<div ref=outline_list class="ed-pdf-outline-list" role="tree"/>
					</aside>
					<div ref=scroll class="ed-pdf-scroll">
						<div ref=canvas class="ed-pdf-canvas"/>
					</div>
				</div>
				<div ref=overlay class="ed-pdf-overlay ed-off"/>
				<div ref=find_host class="ed-findhost"/>
			</div>
		);

		let t = ui!(ui, tools =>
			<span class="ed-pdf-tools">
				<span ref=outline_slot/>
				<span ref=outline_sep class="ed-pdf-sep ed-off" aria-hidden="true"/>
				<span ref=prev_slot/>
				<span ref=page_readout class="ed-pdf-page">"—"</span>
				<span ref=next_slot/>
				<span class="ed-pdf-sep" aria-hidden="true"/>
				<span ref=zoom_out_slot/>
				<button ref=zoom_btn class="ed-pdf-zoom-btn" title="Cycle Fit Width / Fit Page / 100%" aria-label="Zoom"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}
					on:click={move |app: &mut A, _| {
						if let Some(PdfMut { ui, view }) = app.pdf(id) {
							view.cycle_zoom(ui);
						}
					}}>
					<span ref=zoom_readout class="ed-pdf-zoom-t">"Fit"</span>
				</button>
				<span ref=zoom_in_slot/>
				<span class="ed-pdf-sep" aria-hidden="true"/>
				<span ref=rotate_slot/>
			</span>
		);

		let outline_btn = IconButton::default()
			.icon(Icon::Sidebar)
			.title("Toggle outline")
			.mount(ui, t.outline_slot);
		ui.add_class(outline_btn, "ed-pdf-btn");
		ui.add_class(outline_btn, "ed-off");
		ui.set_attr(outline_btn, "aria-pressed", "false");
		ui.on(outline_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(outline_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				view.toggle_outline(ui);
			}
		});

		let prev_btn = IconButton::default()
			.icon(Icon::ChevUp)
			.title("Previous page")
			.mount(ui, t.prev_slot);
		ui.add_class(prev_btn, "ed-pdf-btn");
		ui.set_attr(prev_btn, "disabled", true);
		ui.on(prev_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(prev_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				let target = view.current_page.saturating_sub(1);
				view.go_to_page(ui, target);
			}
		});

		let next_btn = IconButton::default()
			.icon(Icon::Chev)
			.title("Next page")
			.mount(ui, t.next_slot);
		ui.add_class(next_btn, "ed-pdf-btn");
		ui.set_attr(next_btn, "disabled", true);
		ui.on(next_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(next_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				let target = view.current_page.saturating_add(1);
				view.go_to_page(ui, target);
			}
		});

		let zoom_out_btn = IconButton::default()
			.icon(Icon::ZoomOut)
			.title("Zoom out")
			.mount(ui, t.zoom_out_slot);
		ui.add_class(zoom_out_btn, "ed-pdf-btn");
		ui.on(zoom_out_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(zoom_out_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				view.zoom_out(ui);
			}
		});

		let zoom_in_btn = IconButton::default()
			.icon(Icon::ZoomIn)
			.title("Zoom in")
			.mount(ui, t.zoom_in_slot);
		ui.add_class(zoom_in_btn, "ed-pdf-btn");
		ui.on(zoom_in_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(zoom_in_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				view.zoom_in(ui);
			}
		});

		let rotate_btn = IconButton::default()
			.icon(Icon::Refresh)
			.title("Rotate clockwise")
			.mount(ui, t.rotate_slot);
		ui.add_class(rotate_btn, "ed-pdf-btn");
		ui.on(rotate_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(rotate_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				view.rotate_cw(ui);
			}
		});

		// Read-only edit context so standard Copy / SelectAll commands reach the
		// view.
		ui.set_edit_context(r.root, Some(EditContext { multiline: true, read_only: true }));
		ui.on(r.root, EventKind::BeforeInput, move |app: &mut A, ev| before_input(app, id, ev));
		ui.on(r.root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));
		ui.on(r.scroll, EventKind::Wheel, move |app: &mut A, ev| wheel(app, id, ev));
		ui.on(r.scroll, EventKind::Magnify, move |app: &mut A, ev| magnify(app, id, ev));
		ui.on(r.canvas, EventKind::PointerDown, move |app: &mut A, ev| pointer_down(app, id, ev));
		ui.on(r.canvas, EventKind::PointerMove, move |app: &mut A, ev| pointer_move(app, id, ev));
		ui.on(r.canvas, EventKind::PointerUp, move |app: &mut A, ev| pointer_up(app, id, ev));
		ui.on(r.canvas, EventKind::PointerLeave, move |app: &mut A, _| {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				ui.set_cursor(view.canvas, None);
			}
		});

		let scene: Shared = Rc::new(RefCell::new(PdfScene { scale: 1.0, ..PdfScene::default() }));
		ui.set_painted(r.canvas, PdfStagePainted::new(&scene));

		let find = FindBar::mount(ui, r.find_host, id, PdfFind, FindSkin::EDITOR);
		let nodes = find.nodes();
		ui.set_attr(nodes.word, "hidden", true);
		ui.set_attr(nodes.regex, "hidden", true);
		ui.set_attr(nodes.within, "hidden", true);

		let fonts = PdfFonts::of(&mut ui.fonts);

		Self {
			id,
			root: r.root,
			sidebar: r.sidebar,
			outline_list: r.outline_list,
			scroll: r.scroll,
			canvas: r.canvas,
			overlay: r.overlay,
			pw_input: None,
			tools: t.root,
			outline_btn,
			outline_sep: t.outline_sep,
			prev_btn,
			page_readout: t.page_readout,
			next_btn,
			zoom_readout: t.zoom_readout,
			scene,
			fonts,
			cache: PageCache::new(CACHE_BUDGET_BYTES),
			waker: waker.clone(),
			bytes: None,
			doc_id: 0,
			doc: None,
			metadata: None,
			outline: Vec::new(),
			page_labels: None,
			version: String::new(),
			encrypted: false,
			locked: false,
			error: None,
			outline_open: false,
			zoom: PdfZoom::FitWidth,
			scale: 1.0,
			rotation: 0,
			viewport: Size::ZERO,
			last_scroll: (0.0, 0.0),
			current_page: 0,
			opening: None,
			in_flight: HashMap::default(),
			failed_pages: HashSet::default(),
			text_cache: HashMap::default(),
			annot_cache: HashMap::default(),
			selection: None,
			drag: None,
			find,
			searching: None,
			search_hits: Vec::new(),
			current_hit: None,
			seek_hit: false,
			shown_page_text: String::from("—"),
			shown_zoom_text: String::from("Fit"),
		}
	}

	/// `.ed-pdf` root node.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// `.ed-pdf-tools` toolbar controls node.
	pub const fn tools(&self) -> NodeId {
		self.tools
	}

	/// Gives the PDF view keyboard focus.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		if let Some(pw) = self.pw_input {
			ui.focus(pw);
		} else if ui.focused() != Some(self.root) {
			ui.focus(self.root);
		}
	}

	/// Shows PDF `bytes`, opening asynchronously on a worker thread. Cheap when
	/// `bytes` is the same buffer already shown.
	pub fn show<A: EditorHost>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>, waker: &Wake) {
		if self.bytes.as_ref().is_some_and(|b| Arc::ptr_eq(b, bytes)) {
			return;
		}
		self.waker = waker.clone();
		self.clear(ui);
		self.bytes = Some(Arc::clone(bytes));
		self.doc_id = NEXT_DOC_ID.fetch_add(1, Ordering::Relaxed);
		self.spawn_open(None);
		ui.add_class(self.root, "loading");
	}

	/// Releases cached drawings and background tasks before unmounting.
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.opening = None;
		self.in_flight.clear();
		self.searching = None;
		self.cache.clear();
		self.text_cache.clear();
		self.annot_cache.clear();
		self.scene.borrow_mut().pages.clear();
		ui.clear_painted(self.canvas);
	}

	/// Whether initial document open, visible page renders, and any active
	/// search have all finished.
	pub fn settled(&self) -> bool {
		if self.opening.is_some() || !self.in_flight.is_empty() || self.searching.is_some() {
			return false;
		}
		if self.locked || self.error.is_some() || self.doc.is_none() {
			return true;
		}
		let scene = self.scene.borrow();
		if scene.pages.is_empty() {
			return true;
		}
		let (first, last) = self.visible_page_range_in(&scene);
		(first..=last).all(|idx| {
			scene
				.pages
				.get(idx)
				.is_none_or(|p| p.drawing.is_some() || self.failed_pages.contains(&idx))
		})
	}

	/// Total number of pages in the open document.
	pub fn num_pages(&self) -> usize {
		self.scene.borrow().pages.len()
	}

	/// Current 1-based page number (`0` when no document is loaded).
	pub fn current_page(&self) -> usize {
		if self.num_pages() == 0 {
			0
		} else {
			self.current_page + 1
		}
	}

	/// Status facts for the toolbar and status bar.
	pub fn facts(&self) -> Option<PdfFacts> {
		let scene = self.scene.borrow();
		let num_pages = scene.pages.len();
		if self.doc.is_none() || num_pages == 0 {
			return None;
		}
		let page_size = scene
			.pages
			.get(self.current_page)
			.or_else(|| scene.pages.first())
			.map(|p| p.base_size);
		Some(PdfFacts {
			num_pages,
			current_page: self.current_page + 1,
			page_size,
			version: self.version.clone(),
			title: self.metadata.as_ref().and_then(|m| m.title.clone()),
			encrypted: self.encrypted,
			bytes: self.bytes.as_ref().map_or(0, |b| b.len() as u64),
			zoom: self.scale * 100.0,
		})
	}

	/// One-line summary for the file toolbar's `.ed-facts` slot
	/// (e.g. `"12 pages · 612 × 792 pt · PDF 1.7"`).
	pub fn summary(&self) -> String {
		if self.locked {
			return String::from("Encrypted PDF");
		}
		let Some(f) = self.facts() else {
			return String::new();
		};
		let pages = if f.num_pages == 1 {
			String::from("1 page")
		} else {
			format!("{} pages", f.num_pages)
		};
		let mut parts = vec![pages];
		if let Some(sz) = f.page_size {
			parts.push(format!("{} × {} pt", sz.w.round() as i32, sz.h.round() as i32));
		}
		if !f.version.is_empty() {
			parts.push(format!("PDF {}", f.version));
		}
		parts.join(" · ")
	}

	/// Per-frame update: drains document open, page renders, and cross-page
	/// search results, tracks viewport/scroll changes, and queues visible pages.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>, now: f64) -> bool {
		let mut busy = false;

		// 1. Drain document open task.
		if let Some(opening) = &self.opening {
			let mut result = None;
			let done = opening.drain(|item| result = Some(item));
			match result {
				Some(Ok(opened)) => {
					self.opening = None;
					self.finish_open(ui, opened);
				},
				Some(Err(OpenError::PasswordRequired)) => {
					self.opening = None;
					self.show_password_prompt(ui, false);
				},
				Some(Err(OpenError::InvalidPassword)) => {
					self.opening = None;
					self.show_password_prompt(ui, true);
				},
				Some(Err(OpenError::Other(msg))) => {
					self.opening = None;
					self.show_error(ui, &msg);
				},
				None if done => {
					self.opening = None;
					self.show_error(ui, "PDF open was cancelled.");
				},
				None => busy = true,
			}
		}

		// 2. Drain completed page renders.
		if !self.in_flight.is_empty() {
			let mut finished = Vec::new();
			let mut results = Vec::new();
			for (&idx, handle) in &self.in_flight {
				let mut landed = None;
				let done = handle.drain(|r| landed = Some(r));
				if let Some(r) = landed {
					results.push(r);
					finished.push(idx);
				} else if done {
					finished.push(idx);
				}
			}
			for idx in finished {
				self.in_flight.remove(&idx);
			}
			let mut painted = false;
			for res in results {
				if let Some(tc) = res.text {
					self.text_cache.insert(res.page_index, Arc::clone(&tc));
					let mut scene = self.scene.borrow_mut();
					if let Some(slot) = scene.pages.get_mut(res.page_index) {
						slot.text = Some(tc);
						scene.a11y_gen = scene.a11y_gen.wrapping_add(1);
					}
				}
				if let Some(annots) = res.annotations {
					self.annot_cache.insert(res.page_index, annots);
				}
				match res.drawing {
					Ok(drawing) => {
						self
							.cache
							.insert(self.doc_id, res.page_index, Arc::clone(&drawing));
						let mut scene = self.scene.borrow_mut();
						if let Some(slot) = scene.pages.get_mut(res.page_index) {
							slot.drawing = Some(drawing);
							slot.drawing_gen = slot.drawing_gen.wrapping_add(1);
							painted = true;
						}
					},
					Err(err) => {
						tracing::warn!(page = res.page_index, error = %err, "failed to render PDF page");
						self.failed_pages.insert(res.page_index);
					},
				}
			}
			if painted {
				ui.mark_paint(self.canvas);
			}
			if !self.in_flight.is_empty() {
				busy = true;
			}
		}

		// 3. Drain cross-page search results.
		if let Some(searching) = &self.searching {
			let mut added = false;
			let done = searching.drain(|batch| {
				if !batch.is_empty() {
					self.search_hits.extend(batch);
					added = true;
				}
			});
			if done {
				self.searching = None;
			} else {
				busy = true;
			}
			if added || done {
				self.sync_find_hits(ui, added);
			}
		}

		// 4. Advance find-bar fade & count label.
		let faded = self.find.tick(ui, now);
		let find_alpha = self.compute_find_alpha(now);
		{
			let mut scene = self.scene.borrow_mut();
			if (scene.find_alpha - find_alpha).abs() > 1e-4 {
				scene.find_alpha = find_alpha;
				ui.mark_paint(self.canvas);
			}
		}
		if self.find.fade() > now {
			busy = true;
		}
		if faded {
			self.scene.borrow_mut().match_rects.clear();
			ui.mark_paint(self.canvas);
		}

		// 5. Sync viewport size, scroll position, and queue visible pages.
		if self.doc.is_some() {
			self.sync_viewport_and_pages(ui);
			if !self.in_flight.is_empty() {
				busy = true;
			}
		}

		work::drive(ui);
		busy
	}

	/// Post-layout hook called by `FileView::fit`: keeps `FitWidth` / `FitPage`
	/// layout synchronized with the pane's laid-out viewport size.
	pub fn fit<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.doc.is_some() {
			self.sync_viewport_and_pages(ui);
		}
	}

	/// Scrolls smoothly to 0-based `page_index`.
	pub fn go_to_page<A: 'static>(&mut self, ui: &mut Ui<A>, page_index: usize) {
		let count = self.num_pages();
		if count == 0 {
			return;
		}
		let idx = page_index.min(count - 1);
		let target_y = {
			let scene = self.scene.borrow();
			scene
				.pages
				.get(idx)
				.map_or(0.0, |p| (p.rect.y - STAGE_PAD_Y * 0.5).max(0.0))
		};
		let sx = ui.node(self.scroll).scroll.x;
		ui.scroll_to(self.scroll, sx, target_y, ScrollBehavior::Smooth);
		self.set_current_page(ui, idx);
		self.queue_visible_pages();
	}

	/// Navigates to an internal PDF [`Destination`].
	pub fn go_to_destination<A: 'static>(&mut self, ui: &mut Ui<A>, dest: &Destination) {
		let resolved_page = dest.page_index.or_else(|| {
			let name = dest.named.as_deref()?;
			let doc = self.doc.as_ref()?;
			doc.destinations().get(name).and_then(|d| d.page_index)
		});
		let Some(page_idx) = resolved_page else {
			return;
		};
		let count = self.num_pages();
		if page_idx >= count {
			return;
		}

		// Apply destination zoom if specified.
		if let DestinationFit::Xyz { zoom: Some(z), .. } = dest.fit
			&& z.is_finite()
			&& z > 0.0
		{
			self.set_zoom(ui, PdfZoom::Percent((z * 100.0).clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT)));
		} else if matches!(dest.fit, DestinationFit::Fit | DestinationFit::FitB) {
			// Keep user's current zoom rather than jarring them unless they are at
			// default.
		}

		let (target_x, target_y) = {
			let scene = self.scene.borrow();
			let slot = &scene.pages[page_idx];
			let vp = slot.viewport(self.scale, self.rotation);
			let sx = ui.node(self.scroll).scroll.x;
			match dest.fit {
				DestinationFit::Xyz { left, top, .. } => {
					let px = left.unwrap_or(slot.view_box.x);
					let py = top.unwrap_or_else(|| slot.view_box.bottom());
					let pt = vp.convert_to_viewport_point(px, py);
					(if left.is_some() { pt[0].max(0.0) } else { sx }, pt[1].max(0.0))
				},
				DestinationFit::FitH { top: Some(top) } | DestinationFit::FitBH { top: Some(top) } => {
					let pt = vp.convert_to_viewport_point(slot.view_box.x, top);
					(sx, pt[1].max(0.0))
				},
				DestinationFit::FitR(rect) => {
					let r = vp.convert_to_viewport_rect(rect);
					(r.x.max(0.0), r.y.max(0.0))
				},
				_ => (sx, (slot.rect.y - STAGE_PAD_Y * 0.5).max(0.0)),
			}
		};
		ui.scroll_to(self.scroll, target_x, target_y, ScrollBehavior::Smooth);
		self.set_current_page(ui, page_idx);
		self.queue_visible_pages();
	}

	/// Sets the zoom mode and re-lays out the page stack while preserving the
	/// current reading position.
	pub fn set_zoom<A: 'static>(&mut self, ui: &mut Ui<A>, zoom: PdfZoom) {
		let zoom = match zoom {
			PdfZoom::Percent(p) => PdfZoom::Percent(p.clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT)),
			other => other,
		};
		if self.zoom == zoom {
			return;
		}
		let anchor = self.capture_scroll_anchor(ui);
		self.zoom = zoom;
		self.relayout_pages(ui);
		self.restore_scroll_anchor(ui, anchor);
		self.sync_toolbar_readouts(ui);
		self.rebuild_selection_rects();
		self.rebuild_match_rects();
		self.queue_visible_pages();
		ui.mark_paint(self.canvas);
	}

	/// Steps zoom up to the next discrete percentage.
	pub fn zoom_in<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let cur = self.scale * 100.0;
		let next = ZOOM_STEPS
			.iter()
			.copied()
			.find(|&step| step > cur + 1.0)
			.unwrap_or(MAX_ZOOM_PCT);
		self.set_zoom(ui, PdfZoom::Percent(next));
	}

	/// Steps zoom down to the previous discrete percentage.
	pub fn zoom_out<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let cur = self.scale * 100.0;
		let prev = ZOOM_STEPS
			.iter()
			.rev()
			.copied()
			.find(|&step| step < cur - 1.0)
			.unwrap_or(MIN_ZOOM_PCT);
		self.set_zoom(ui, PdfZoom::Percent(prev));
	}

	/// Cycles zoom readout button: `FitWidth -> FitPage -> 100% -> FitWidth`.
	pub fn cycle_zoom<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let next = match self.zoom {
			PdfZoom::FitWidth => PdfZoom::FitPage,
			PdfZoom::FitPage => PdfZoom::Percent(100.0),
			PdfZoom::Percent(_) => PdfZoom::FitWidth,
		};
		self.set_zoom(ui, next);
	}

	/// Rotates all pages 90° clockwise.
	pub fn rotate_cw<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let anchor = self.capture_scroll_anchor(ui);
		self.rotation = (self.rotation + 90).rem_euclid(360);
		self.relayout_pages(ui);
		self.restore_scroll_anchor(ui, anchor);
		self.rebuild_selection_rects();
		self.rebuild_match_rects();
		self.queue_visible_pages();
		ui.mark_paint(self.canvas);
	}

	/// Toggles the document outline / bookmarks sidebar.
	pub fn toggle_outline<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.outline.is_empty() {
			return;
		}
		self.outline_open = !self.outline_open;
		ui.toggle_class(self.sidebar, "ed-off", !self.outline_open);
		ui.toggle_class(self.outline_btn, "on", self.outline_open);
		ui.set_attr(
			self.outline_btn,
			"aria-pressed",
			if self.outline_open { "true" } else { "false" },
		);
	}

	/// Opens the cross-page find bar (`Cmd/Ctrl+F`).
	pub fn open_find<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let seed = self
			.copy_selection()
			.filter(|s| !s.is_empty() && !s.contains('\n') && s.len() <= 200);
		self.find.show(ui, FindMode::Find, false, seed.as_deref());
		self.find_changed(ui);
	}

	/// Seeds the find bar from the current text selection and opens it.
	pub fn use_selection_for_find<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.open_find(ui);
	}

	/// Opens the go-to-page bar (`Ctrl+G`).
	pub fn open_goto<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.find.show(ui, FindMode::Goto, false, None);
		let hint = format!("Go to page (1–{})", self.num_pages().max(1));
		self.find.set_goto_hint(ui, hint);
	}

	/// Closes the find bar and returns focus to the PDF view.
	pub fn close_find<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.searching = None;
		self.find.hide(ui);
		self.focus(ui);
		ui.mark_paint(self.canvas);
	}

	/// Extracts the currently selected text across pages, if any.
	pub fn copy_selection(&self) -> Option<String> {
		let (a, b) = self.selection?;
		let (start, end) = if a <= b { (a, b) } else { (b, a) };
		let mut out = String::new();
		for page_idx in start.page..=end.page {
			let Some(tc) = self.text_cache.get(&page_idx) else {
				continue;
			};
			if !out.is_empty() {
				out.push('\n');
			}
			let first_item = if page_idx == start.page {
				start.item
			} else {
				0
			};
			let last_item = if page_idx == end.page {
				end.item.min(tc.items.len().saturating_sub(1))
			} else {
				tc.items.len().saturating_sub(1)
			};
			for item_idx in first_item..=last_item {
				let Some(item) = tc.items.get(item_idx) else {
					continue;
				};
				if item.chars.is_empty() {
					continue;
				}
				let c0 = if page_idx == start.page && item_idx == start.item {
					start.ch.min(item.chars.len().saturating_sub(1))
				} else {
					0
				};
				let c1 = if page_idx == end.page && item_idx == end.item {
					end.ch.min(item.chars.len().saturating_sub(1))
				} else {
					item.chars.len().saturating_sub(1)
				};
				for c in &item.chars[c0..=c1] {
					out.push(c.ch);
				}
				if item.has_eol && item_idx < last_item {
					out.push('\n');
				}
			}
		}
		(!out.is_empty()).then_some(out)
	}

	/// Copies the current text selection to the system clipboard.
	pub fn copy<A: 'static>(&self, ui: &mut Ui<A>) {
		if let Some(text) = self.copy_selection() {
			ui.copy(text);
		}
	}

	/// Selects all extracted text in the document.
	pub fn select_all<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let count = self.num_pages();
		if count == 0 {
			return;
		}
		// Ensure text is available for small/medium documents so Select All works
		// immediately.
		if let Some(doc) = &self.doc
			&& count <= 200
		{
			for i in 0..count {
				if !self.text_cache.contains_key(&i)
					&& let Ok(page) = doc.page(i)
					&& let Ok(tc) = page.text_content()
				{
					self.text_cache.insert(i, tc);
				}
			}
		}
		let mut first: Option<TextPos> = None;
		let mut last: Option<TextPos> = None;
		for page_idx in 0..count {
			let Some(tc) = self.text_cache.get(&page_idx) else {
				continue;
			};
			for (item_idx, item) in tc.items.iter().enumerate() {
				if item.chars.is_empty() {
					continue;
				}
				if first.is_none() {
					first = Some(TextPos { page: page_idx, item: item_idx, ch: 0 });
				}
				last = Some(TextPos { page: page_idx, item: item_idx, ch: item.chars.len() - 1 });
			}
		}
		if let (Some(a), Some(b)) = (first, last) {
			self.selection = Some((a, b));
			self.rebuild_selection_rects();
			ui.mark_paint(self.canvas);
		}
	}

	/// Clears the active text selection.
	pub fn clear_selection<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.selection.take().is_some() {
			self.scene.borrow_mut().selection_rects.clear();
			ui.mark_paint(self.canvas);
		}
	}

	/// Restarts the cross-page search from the current query and options.
	fn find_changed<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.find.mode() != FindMode::Find {
			return;
		}
		let query = self.find.query(ui).to_owned();
		self.searching = None;
		self.search_hits.clear();
		self.current_hit = None;
		self.seek_hit = true;
		self.find.hits.starts.clear();
		self.find.hits.visible.clear();
		self.find.hits.current = None;
		self.find.hits.capped = false;
		self.find.hits.done = false;

		if query.is_empty() {
			self.find.hits.done = true;
			self.find.set_count(ui, "");
			self.scene.borrow_mut().match_rects.clear();
			ui.mark_paint(self.canvas);
			return;
		}

		let Some(doc) = self.doc.clone() else {
			self.find.hits.done = true;
			self.find.set_count(ui, "No results");
			return;
		};

		let task = SearchTask { doc, query, case_sensitive: self.find.opts.case, next_page: 0 };
		self.searching = Some(work::spawn(task, self.waker.clone()));
	}

	/// Advances (`back`: retreats) to the next search hit with wraparound.
	fn find_step<A: 'static>(&mut self, ui: &mut Ui<A>, back: bool) {
		let total = self.search_hits.len();
		if total == 0 {
			return;
		}
		let next = match self.current_hit {
			Some(i) if back => (i + total - 1) % total,
			Some(i) => (i + 1) % total,
			None if back => total - 1,
			None => 0,
		};
		self.select_search_hit(ui, next);
	}

	/// Syncs `FindBar`'s `Hits` metadata after a search batch lands.
	fn sync_find_hits<A: 'static>(&mut self, ui: &mut Ui<A>, added: bool) {
		let total = self.search_hits.len();
		self.find.hits.starts = (0..total).collect();
		self.find.hits.done = self.searching.is_none();
		self.find.hits.visible.clear();
		if total > 0 {
			self.find.hits.visible.push(0..1);
		}

		if self.seek_hit && added && total > 0 {
			let pick = self
				.search_hits
				.iter()
				.position(|h| h.page >= self.current_page)
				.unwrap_or(0);
			self.seek_hit = false;
			self.select_search_hit(ui, pick);
			return;
		}
		if self.searching.is_none() && self.seek_hit {
			self.seek_hit = false;
		}
		self.find.hits.current = self.current_hit.map(|i| i..i + 1);
		self.rebuild_match_rects();
		ui.mark_paint(self.canvas);
	}

	/// Makes `hit_index` the active search match and smoothly scrolls to it.
	fn select_search_hit<A: 'static>(&mut self, ui: &mut Ui<A>, hit_index: usize) {
		if hit_index >= self.search_hits.len() {
			return;
		}
		self.current_hit = Some(hit_index);
		self.find.hits.current = Some(hit_index..hit_index + 1);
		self.rebuild_match_rects();

		let hit = &self.search_hits[hit_index];
		let page_idx = hit.page;
		let scroll_y = {
			let scene = self.scene.borrow();
			scene.pages.get(page_idx).map(|slot| {
				let vp = slot.viewport(self.scale, self.rotation);
				let target = hit
					.rects
					.first()
					.map_or(slot.rect.y, |r| vp.convert_to_viewport_rect(*r).y);
				(target - self.viewport.h * 0.35).max(0.0)
			})
		};
		if let Some(y) = scroll_y {
			let sx = ui.node(self.scroll).scroll.x;
			ui.scroll_to(self.scroll, sx, y, ScrollBehavior::Smooth);
		}
		self.set_current_page(ui, page_idx);
		self.queue_visible_pages();
		ui.mark_paint(self.canvas);
	}

	/// Computes the current opacity multiplier for find highlights (handles
	/// fade-out).
	fn compute_find_alpha(&self, now: f64) -> f32 {
		if self.find.is_open() {
			return 1.0;
		}
		let end = self.find.fade();
		if end > now {
			((end - now) / stencil_code::find::FADE_MS).clamp(0.0, 1.0) as f32
		} else {
			0.0
		}
	}

	/// Resets state for a new document.
	fn clear<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.opening = None;
		self.in_flight.clear();
		self.failed_pages.clear();
		self.searching = None;
		self.search_hits.clear();
		self.current_hit = None;
		self.seek_hit = false;
		self.cache.clear();
		self.text_cache.clear();
		self.annot_cache.clear();
		self.doc = None;
		self.metadata = None;
		self.outline.clear();
		self.page_labels = None;
		self.version.clear();
		self.encrypted = false;
		self.locked = false;
		self.error = None;
		self.selection = None;
		self.drag = None;
		self.current_page = 0;
		self.pw_input = None;
		self.outline_open = false;

		{
			let mut scene = self.scene.borrow_mut();
			scene.pages.clear();
			scene.selection_rects.clear();
			scene.match_rects.clear();
			scene.current_page = 0;
			scene.a11y_gen = scene.a11y_gen.wrapping_add(1);
		}

		ui.clear_children(self.outline_list);
		ui.clear_children(self.overlay);
		ui.add_class(self.overlay, "ed-off");
		ui.add_class(self.sidebar, "ed-off");
		ui.add_class(self.outline_btn, "ed-off");
		ui.add_class(self.outline_sep, "ed-off");
		ui.remove_class(self.outline_btn, "on");
		ui.remove_class(self.root, "loading");
		ui.set_scroll(self.scroll, 0.0, 0.0);
		self.sync_toolbar_readouts(ui);
		ui.mark_paint(self.canvas);
	}

	/// Spawns an [`OpenTask`] for `self.bytes` with an optional password.
	fn spawn_open(&mut self, password: Option<String>) {
		let Some(bytes) = self.bytes.clone() else {
			return;
		};
		self.opening =
			Some(work::spawn(OpenTask { bytes, password, done: false }, self.waker.clone()));
	}

	/// Installs a successfully opened document, builds its page stack and
	/// outline sidebar, and queues the initial visible pages.
	fn finish_open<A: EditorHost>(&mut self, ui: &mut Ui<A>, opened: OpenedDoc) {
		ui.remove_class(self.root, "loading");
		ui.clear_children(self.overlay);
		ui.add_class(self.overlay, "ed-off");
		self.pw_input = None;
		self.locked = false;
		self.error = None;

		self.doc = Some(opened.doc);
		self.metadata = Some(opened.metadata);
		self.outline = opened.outline;
		self.page_labels = opened.page_labels;
		self.version = opened.version;
		self.encrypted = opened.is_encrypted;
		self.current_page = 0;

		{
			let mut scene = self.scene.borrow_mut();
			scene.doc_id = self.doc_id;
			scene.rotation = self.rotation;
			scene.pages = opened
				.pages
				.into_iter()
				.map(|pm| PageSlot {
					rect:             Rect::ZERO,
					view_box:         pm.view_box,
					intrinsic_rotate: pm.rotate,
					base_size:        pm.size,
					drawing:          None,
					drawing_gen:      0,
					text:             None,
				})
				.collect();
			scene.a11y_gen = scene.a11y_gen.wrapping_add(1);
		}

		// Populate outline tree if the PDF has bookmarks.
		let has_outline = !self.outline.is_empty();
		ui.toggle_class(self.outline_btn, "ed-off", !has_outline);
		ui.toggle_class(self.outline_sep, "ed-off", !has_outline);
		if has_outline {
			self.populate_outline(ui);
		}

		// Measure viewport & lay out pages immediately.
		self.viewport = self.read_viewport_size(ui);
		self.relayout_pages(ui);
		self.sync_toolbar_readouts(ui);
		self.queue_visible_pages();
		ui.mark_paint(self.canvas);
	}

	/// Renders the outline items into `.ed-pdf-outline-list`.
	fn populate_outline<A: EditorHost>(&self, ui: &mut Ui<A>) {
		ui.clear_children(self.outline_list);
		let id = self.id;
		let items = self.outline.clone();
		mount_outline_items(ui, self.outline_list, id, &items, 0);
	}

	/// Shows an inline password unlock form inside `.ed-pdf-overlay`.
	fn show_password_prompt<A: EditorHost>(&mut self, ui: &mut Ui<A>, invalid: bool) {
		ui.remove_class(self.root, "loading");
		self.locked = true;
		self.error = None;
		ui.clear_children(self.overlay);
		ui.remove_class(self.overlay, "ed-off");

		let id = self.id;
		let r = ui!(ui, self.overlay =>
			<div class="ed-pdf-lock" role="dialog" aria-label="Unlock encrypted PDF">
				<span class="ed-pdf-lock-ic"><i:lock/></span>
				<div class="ed-pdf-lock-t">"This PDF is password protected"</div>
				<div class="ed-pdf-lock-s">"Enter the password to view this document."</div>
				<div class="ed-pdf-lock-row">
					<input ref=pw class="ed-pdf-pw" type="password" placeholder="Password" autocomplete="off"
						aria-label="PDF password"
						on:keydown={move |app: &mut A, ev| {
							if ev.key == Some(Key::Enter) {
								ev.prevent();
								ev.stop();
								submit_password(app, id);
							}
						}}/>
					<button class="btn sm" on:click={move |app: &mut A, _| submit_password(app, id)}>"Unlock"</button>
				</div>
				<div ref=err class="ed-pdf-lock-err" role="alert"/>
			</div>
		);
		if invalid {
			ui.set_text(r.err, "Incorrect password. Please try again.");
		}
		self.pw_input = Some(r.pw);
		ui.focus(r.pw);
	}

	/// Shows an error card inside `.ed-pdf-overlay`.
	fn show_error<A: 'static>(&mut self, ui: &mut Ui<A>, message: &str) {
		tracing::warn!(error = message, "failed to open PDF");
		ui.remove_class(self.root, "loading");
		self.locked = false;
		self.error = Some(message.to_owned());
		self.pw_input = None;
		ui.clear_children(self.overlay);
		ui.remove_class(self.overlay, "ed-off");
		ui!(ui, self.overlay =>
			<div class="ed-err" role="alert">
				<span class="ed-err-ic"><i:file-pdf/></span>
				<div class="ed-err-t">"Unable to open PDF"</div>
				<div class="ed-err-s">{message.to_owned()}</div>
			</div>
		);
	}

	/// Reads the CSS px viewport size of `.ed-pdf-scroll`.
	fn read_viewport_size<A: 'static>(&self, ui: &Ui<A>) -> Size {
		let z = ui.node(self.scroll).style().computed.zoom().max(0.01);
		let raw = ui.box_size(self.scroll);
		Size::new(raw.w / z, raw.h / z)
	}

	/// Computes the effective scale factor and positions every page in the
	/// continuous vertical stack, updating `.ed-pdf-canvas`'s CSS size.
	fn relayout_pages<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let mut scene = self.scene.borrow_mut();
		if scene.pages.is_empty() {
			return;
		}
		let vp_w = if self.viewport.w > 1.0 {
			self.viewport.w
		} else {
			800.0
		};
		let vp_h = if self.viewport.h > 1.0 {
			self.viewport.h
		} else {
			600.0
		};
		let swap_axes = self.rotation.rem_euclid(180) == 90;

		let eff_size = |base: Size| -> Size {
			if swap_axes {
				Size::new(base.h, base.w)
			} else {
				base
			}
		};

		let max_pt_w = scene
			.pages
			.iter()
			.map(|p| eff_size(p.base_size).w)
			.fold(1.0f32, f32::max);

		let scale = match self.zoom {
			PdfZoom::FitWidth => {
				let avail_w = (vp_w - STAGE_PAD_X * 2.0).max(64.0);
				(avail_w / max_pt_w).clamp(MIN_ZOOM_PCT / 100.0, MAX_ZOOM_PCT / 100.0)
			},
			PdfZoom::FitPage => {
				let cur = scene
					.pages
					.get(self.current_page)
					.unwrap_or(&scene.pages[0]);
				let sz = eff_size(cur.base_size);
				let avail_w = (vp_w - STAGE_PAD_X * 2.0).max(64.0);
				let avail_h = (vp_h - STAGE_PAD_Y * 2.0).max(64.0);
				(avail_w / sz.w.max(1.0))
					.min(avail_h / sz.h.max(1.0))
					.clamp(MIN_ZOOM_PCT / 100.0, MAX_ZOOM_PCT / 100.0)
			},
			PdfZoom::Percent(pct) => (pct / 100.0).clamp(MIN_ZOOM_PCT / 100.0, MAX_ZOOM_PCT / 100.0),
		};

		self.scale = scale;
		scene.scale = scale;
		scene.rotation = self.rotation;

		let canvas_w = vp_w.max(max_pt_w * scale + STAGE_PAD_X * 2.0).ceil();
		let mut y = STAGE_PAD_Y;
		for page in &mut scene.pages {
			let sz = eff_size(page.base_size);
			let w = (sz.w * scale).max(1.0).round();
			let h = (sz.h * scale).max(1.0).round();
			let x = ((canvas_w - w) * 0.5).max(STAGE_PAD_X).round();
			page.rect = Rect::new(x, y, w, h);
			y += h + PAGE_GAP;
		}
		let canvas_h = (y - PAGE_GAP + STAGE_PAD_Y).max(vp_h).ceil();
		drop(scene);

		ui.style(self.canvas)
			.set(P::Width, Length::Px(canvas_w))
			.set(P::Height, Length::Px(canvas_h));
	}

	/// Checks for viewport resize or scroll movement, updates `current_page`,
	/// and queues visible + lookahead pages for background rendering.
	fn sync_viewport_and_pages<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let vp = self.read_viewport_size(ui);
		let resized = (vp.w - self.viewport.w).abs() > 0.5 || (vp.h - self.viewport.h).abs() > 0.5;
		if resized && vp.w > 1.0 && vp.h > 1.0 {
			let anchor = self.capture_scroll_anchor(ui);
			self.viewport = vp;
			self.relayout_pages(ui);
			if matches!(self.zoom, PdfZoom::FitWidth | PdfZoom::FitPage) {
				self.restore_scroll_anchor(ui, anchor);
				self.rebuild_selection_rects();
				self.rebuild_match_rects();
			}
			self.sync_toolbar_readouts(ui);
			ui.mark_paint(self.canvas);
		}

		let scroll = ui.node(self.scroll).scroll;
		let scrolled =
			(scroll.x - self.last_scroll.0).abs() > 0.5 || (scroll.y - self.last_scroll.1).abs() > 0.5;
		if scrolled {
			self.last_scroll = (scroll.x, scroll.y);
			self.update_current_page_from_scroll(ui, scroll.y);
		}

		self.queue_visible_pages();
	}

	/// Updates `current_page` to the page intersecting the vertical midpoint of
	/// the scroll viewport.
	fn update_current_page_from_scroll<A: 'static>(&mut self, ui: &mut Ui<A>, scroll_y: f32) {
		let mid_y = scroll_y + self.viewport.h * 0.4;
		let idx = {
			let scene = self.scene.borrow();
			if scene.pages.is_empty() {
				return;
			}
			// Binary search for the first page whose bottom is below `mid_y`.
			let pos = scene
				.pages
				.partition_point(|p| p.rect.bottom() + PAGE_GAP * 0.5 < mid_y);
			pos.min(scene.pages.len() - 1)
		};
		self.set_current_page(ui, idx);
	}

	/// Updates `current_page` and synchronizes toolbar readouts & accessibility.
	fn set_current_page<A: 'static>(&mut self, ui: &mut Ui<A>, idx: usize) {
		if idx != self.current_page {
			self.current_page = idx;
			let mut scene = self.scene.borrow_mut();
			scene.current_page = idx;
			scene.a11y_gen = scene.a11y_gen.wrapping_add(1);
		}
		self.sync_toolbar_readouts(ui);
	}

	/// Computes the inclusive `[first, last]` 0-based page range intersecting
	/// the scroll viewport.
	fn visible_page_range_in(&self, scene: &PdfScene) -> (usize, usize) {
		let n = scene.pages.len();
		if n == 0 {
			return (0, 0);
		}
		let top = self.last_scroll.1;
		let bottom = top
			+ if self.viewport.h > 1.0 {
				self.viewport.h
			} else {
				800.0
			};
		let first = scene
			.pages
			.partition_point(|p| p.rect.bottom() < top)
			.min(n - 1);
		let mut last = first;
		while last + 1 < n && scene.pages[last + 1].rect.y <= bottom {
			last += 1;
		}
		(first, last)
	}

	/// Populates visible pages from [`PageCache`] and spawns background render
	/// workers for any missing visible + 1-page lookahead pages.
	fn queue_visible_pages(&mut self) {
		let Some(doc) = self.doc.clone() else {
			return;
		};
		let mut missing = Vec::new();
		{
			let mut scene = self.scene.borrow_mut();
			let n = scene.pages.len();
			if n == 0 {
				return;
			}
			let (first, last) = self.visible_page_range_in(&scene);
			let lo = first.saturating_sub(1);
			let hi = (last + 1).min(n - 1);

			// Prioritize visible pages first, then 1-page lookahead before/after.
			for idx in (first..=last).chain(lo..first).chain((last + 1)..=hi) {
				let slot = &mut scene.pages[idx];
				if slot.drawing.is_some() {
					continue;
				}
				if let Some(cached) = self.cache.get(self.doc_id, idx) {
					slot.drawing = Some(cached);
					slot.drawing_gen = slot.drawing_gen.wrapping_add(1);
					continue;
				}
				if !self.in_flight.contains_key(&idx) && !self.failed_pages.contains(&idx) {
					missing.push(idx);
				}
			}

			// Drop drawings from far-away pages in the scene struct (they stay
			// inside the bounded `PageCache` until LRU-evicted).
			for (idx, slot) in scene.pages.iter_mut().enumerate() {
				if idx + 3 < lo || idx > hi + 3 {
					slot.drawing = None;
				}
			}
		}

		for idx in missing {
			if self.in_flight.len() >= MAX_IN_FLIGHT_PAGES {
				break;
			}
			let task = RenderPageTask {
				doc:        doc.clone(),
				page_index: idx,
				fonts:      self.fonts.clone(),
				done:       false,
			};
			let handle = work::spawn(task, self.waker.clone());
			self.in_flight.insert(idx, handle);
		}
	}

	/// Captures `(page_index, fractional_y_within_page)` before zoom/rotation.
	fn capture_scroll_anchor<A: 'static>(&self, ui: &Ui<A>) -> Option<(usize, f32)> {
		let scene = self.scene.borrow();
		if scene.pages.is_empty() {
			return None;
		}
		let sy = ui.node(self.scroll).scroll.y;
		let idx = self.current_page.min(scene.pages.len() - 1);
		let rect = scene.pages[idx].rect;
		let frac = if rect.h > 1.0 {
			((sy - rect.y) / rect.h).clamp(-0.5, 1.5)
		} else {
			0.0
		};
		Some((idx, frac))
	}

	/// Restores the scroll position captured by [`Self::capture_scroll_anchor`].
	fn restore_scroll_anchor<A: 'static>(&mut self, ui: &mut Ui<A>, anchor: Option<(usize, f32)>) {
		let Some((idx, frac)) = anchor else {
			return;
		};
		let target_y = {
			let scene = self.scene.borrow();
			scene
				.pages
				.get(idx)
				.map(|p| (p.rect.y + frac * p.rect.h).max(0.0))
		};
		if let Some(y) = target_y {
			ui.set_scroll(self.scroll, 0.0, y);
			self.last_scroll = (0.0, y);
		}
	}

	/// Updates the toolbar page readout, prev/next disabled flags, and zoom
	/// label.
	fn sync_toolbar_readouts<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let count = self.num_pages();
		let page_text = if count == 0 {
			String::from("—")
		} else {
			let num = self.current_page + 1;
			match self
				.page_labels
				.as_ref()
				.and_then(|labels| labels.get(self.current_page))
				.filter(|lbl| !lbl.is_empty() && lbl.as_str() != num.to_string())
			{
				Some(label) => format!("{label} ({num} / {count})"),
				None => format!("{num} / {count}"),
			}
		};
		if page_text != self.shown_page_text {
			ui.set_text(self.page_readout, &page_text);
			self.shown_page_text = page_text;
		}
		ui.set_attr(self.prev_btn, "disabled", count == 0 || self.current_page == 0);
		ui.set_attr(self.next_btn, "disabled", count == 0 || self.current_page + 1 >= count);

		let zoom_text = match self.zoom {
			PdfZoom::FitWidth => String::from("Fit"),
			PdfZoom::FitPage => String::from("Page"),
			PdfZoom::Percent(_) => format!("{}%", (self.scale * 100.0).round() as i32),
		};
		if zoom_text != self.shown_zoom_text {
			ui.set_text(self.zoom_readout, &zoom_text);
			self.shown_zoom_text = zoom_text;
		}
	}

	/// Converts viewport pointer coordinates `(vx, vy)` to `.ed-pdf-canvas`
	/// local CSS px.
	fn canvas_point<A: 'static>(&self, ui: &Ui<A>, vx: f32, vy: f32) -> (f32, f32) {
		let z = ui.node(self.canvas).style().computed.zoom().max(0.01);
		let rect = ui.rect_now(self.canvas);
		((vx - rect.x) / z, (vy - rect.y) / z)
	}

	/// Finds the page and PDF-space point under canvas coordinates `(cx, cy)`.
	fn hit_page(&self, cx: f32, cy: f32) -> Option<(usize, [f32; 2])> {
		let scene = self.scene.borrow();
		for (idx, slot) in scene.pages.iter().enumerate() {
			if slot.rect.contains(stencil_math::Vec2::new(cx, cy)) {
				let vp = slot.viewport(self.scale, self.rotation);
				return Some((idx, vp.convert_to_pdf_point(cx, cy)));
			}
		}
		None
	}

	/// Finds a non-hidden link annotation under canvas coordinates `(cx, cy)`.
	fn hit_link(&self, cx: f32, cy: f32) -> Option<AnnotationAction> {
		let (page_idx, [px, py]) = self.hit_page(cx, cy)?;
		let annots = self.annot_cache.get(&page_idx)?;
		let pt = stencil_math::Vec2::new(px, py);
		annots.iter().find_map(|a| {
			if !a.hidden && a.subtype == AnnotationType::Link && a.rect.contains(pt) {
				a.action.clone()
			} else {
				None
			}
		})
	}

	/// Hit-tests the closest [`TextPos`] under canvas coordinates `(cx, cy)`.
	fn hit_text(&self, cx: f32, cy: f32, strict: bool) -> Option<TextPos> {
		let (page_idx, [px, py]) = self.hit_page(cx, cy)?;
		let tc = self.text_cache.get(&page_idx)?;
		let pt = stencil_math::Vec2::new(px, py);

		let mut best: Option<(f32, TextPos)> = None;
		for (item_idx, item) in tc.items.iter().enumerate() {
			// Fast bbox rejection for strict hit tests.
			if strict {
				let pad = (item.height * 0.35).max(3.0);
				let expanded = Rect::new(
					item.bbox.x - pad,
					item.bbox.y - pad,
					item.bbox.w + pad * 2.0,
					item.bbox.h + pad * 2.0,
				);
				if !expanded.contains(pt) {
					continue;
				}
			}
			for (ch_idx, tc_ch) in item.chars.iter().enumerate() {
				if tc_ch.rect.contains(pt) {
					return Some(TextPos { page: page_idx, item: item_idx, ch: ch_idx });
				}
				let dx = if pt.x < tc_ch.rect.x {
					tc_ch.rect.x - pt.x
				} else if pt.x > tc_ch.rect.right() {
					pt.x - tc_ch.rect.right()
				} else {
					0.0
				};
				let dy = if pt.y < tc_ch.rect.y {
					tc_ch.rect.y - pt.y
				} else if pt.y > tc_ch.rect.bottom() {
					pt.y - tc_ch.rect.bottom()
				} else {
					0.0
				};
				// Weight vertical distance heavier so dragging snaps cleanly to the
				// line.
				let dist = dx + dy * 4.0;
				if strict && dist > item.height.max(12.0) {
					continue;
				}
				if best.is_none_or(|(d, _)| dist < d) {
					best = Some((dist, TextPos { page: page_idx, item: item_idx, ch: ch_idx }));
				}
			}
		}
		best.map(|(_, pos)| pos)
	}

	/// Expands a [`TextPos`] to the enclosing word boundaries (for
	/// double-click).
	fn expand_word(&self, pos: TextPos) -> (TextPos, TextPos) {
		let Some(tc) = self.text_cache.get(&pos.page) else {
			return (pos, pos);
		};
		let Some(item) = tc.items.get(pos.item) else {
			return (pos, pos);
		};
		let is_word = |c: char| c.is_alphanumeric() || c == '_';
		let target_word = item.chars.get(pos.ch).is_some_and(|c| is_word(c.ch));
		let mut start = pos.ch;
		while start > 0 && is_word(item.chars[start - 1].ch) == target_word {
			start -= 1;
		}
		let mut end = pos.ch;
		while end + 1 < item.chars.len() && is_word(item.chars[end + 1].ch) == target_word {
			end += 1;
		}
		(TextPos { ch: start, ..pos }, TextPos { ch: end, ..pos })
	}

	/// Expands a [`TextPos`] to the enclosing visual line (for triple-click).
	fn expand_line(&self, pos: TextPos) -> (TextPos, TextPos) {
		let Some(tc) = self.text_cache.get(&pos.page) else {
			return (pos, pos);
		};
		if pos.item >= tc.items.len() {
			return (pos, pos);
		}
		let mut first = pos.item;
		while first > 0 && !tc.items[first - 1].has_eol {
			first -= 1;
		}
		let mut last = pos.item;
		while last + 1 < tc.items.len() && !tc.items[last].has_eol {
			last += 1;
		}
		let last_ch = tc.items[last].chars.len().saturating_sub(1);
		(TextPos { page: pos.page, item: first, ch: 0 }, TextPos {
			page: pos.page,
			item: last,
			ch:   last_ch,
		})
	}

	/// Recomputes canvas-space selection highlight rectangles from
	/// `self.selection`.
	fn rebuild_selection_rects(&self) {
		let mut scene = self.scene.borrow_mut();
		scene.selection_rects.clear();
		let Some((a, b)) = self.selection else {
			return;
		};
		let (start, end) = if a <= b { (a, b) } else { (b, a) };

		for page_idx in start.page..=end.page {
			let Some(tc) = self.text_cache.get(&page_idx) else {
				continue;
			};
			let Some(slot) = scene.pages.get(page_idx) else {
				continue;
			};
			let vp = slot.viewport(self.scale, self.rotation);
			let first_item = if page_idx == start.page {
				start.item
			} else {
				0
			};
			let last_item = if page_idx == end.page {
				end.item.min(tc.items.len().saturating_sub(1))
			} else {
				tc.items.len().saturating_sub(1)
			};
			for item_idx in first_item..=last_item {
				let Some(item) = tc.items.get(item_idx) else {
					continue;
				};
				if item.chars.is_empty() {
					continue;
				}
				let c0 = if page_idx == start.page && item_idx == start.item {
					start.ch.min(item.chars.len().saturating_sub(1))
				} else {
					0
				};
				let c1 = if page_idx == end.page && item_idx == end.item {
					end.ch.min(item.chars.len().saturating_sub(1))
				} else {
					item.chars.len().saturating_sub(1)
				};
				let mut merged = item.chars[c0].rect;
				for c in &item.chars[c0 + 1..=c1] {
					merged = merged.union(&c.rect);
				}
				let rect = vp.convert_to_viewport_rect(merged);
				if rect.w > 0.0 && rect.h > 0.0 {
					scene
						.selection_rects
						.push(PageHighlight { page: page_idx, rect, current: false });
				}
			}
		}
	}

	/// Recomputes canvas-space search highlight rectangles from
	/// `self.search_hits`.
	fn rebuild_match_rects(&self) {
		let mut scene = self.scene.borrow_mut();
		scene.match_rects.clear();
		for (hit_idx, hit) in self.search_hits.iter().enumerate() {
			let Some(slot) = scene.pages.get(hit.page) else {
				continue;
			};
			let vp = slot.viewport(self.scale, self.rotation);
			let current = self.current_hit == Some(hit_idx);
			for pdf_rect in &hit.rects {
				let rect = vp.convert_to_viewport_rect(*pdf_rect);
				if rect.w > 0.0 && rect.h > 0.0 {
					scene
						.match_rects
						.push(PageHighlight { page: hit.page, rect, current });
				}
			}
		}
	}
}

/// Recursively mounts outline items into the bookmarks sidebar.
fn mount_outline_items<A: EditorHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	id: u64,
	items: &[OutlineItem],
	depth: usize,
) {
	for item in items {
		let title = item.title.clone();
		let dest = item.dest.clone();
		let url = item.url.clone();
		let btn = ui!(ui, parent =>
			<button class="ed-pdf-ol-item" role="treeitem" title={title.clone()}
				on:click={move |app: &mut A, ev| {
					if let Some(dest) = &dest {
						if let Some(PdfMut { ui, view }) = app.pdf(id) {
							view.go_to_destination(ui, dest);
						}
					} else if let Some(url) = &url {
						app.open(id, &OpenTarget::Url(url.clone()), ev.mods);
					}
				}}>
				<span class="ed-pdf-ol-t">{title}</span>
			</button>
		)
		.root;
		if item.bold {
			ui.add_class(btn, "bold");
		}
		if item.italic {
			ui.add_class(btn, "italic");
		}
		let indent = (10 + depth.min(8) * 14) as f32;
		ui.style(btn).set(P::PaddingLeft, Length::Px(indent));
		if !item.items.is_empty() {
			mount_outline_items(ui, parent, id, &item.items, depth + 1);
		}
	}
}

/// Submits the password typed in the inline unlock prompt.
fn submit_password<A: EditorHost>(app: &mut A, id: u64) {
	let Some(PdfMut { ui, view }) = app.pdf(id) else {
		return;
	};
	let Some(pw_node) = view.pw_input else {
		return;
	};
	let pw = ui.input_value(pw_node).to_owned();
	ui.add_class(view.root, "loading");
	view.spawn_open(Some(pw));
}

/// `FindTarget` adapter connecting [`FindBar`] to [`PdfView`].
#[derive(Clone, Copy, Debug)]
struct PdfFind;

impl<A: EditorHost> FindTarget<A> for PdfFind {
	type Id = u64;

	fn changed(self, app: &mut A, id: u64) {
		if let Some(PdfMut { ui, view }) = app.pdf(id) {
			view.find_changed(ui);
		}
	}

	fn toggle(self, app: &mut A, id: u64, option: FindOption) {
		if let Some(PdfMut { ui, view }) = app.pdf(id) {
			view.find.flip(ui, option);
			view.find_changed(ui);
		}
	}

	fn step(self, app: &mut A, id: u64, direction: FindDirection) {
		if let Some(PdfMut { ui, view }) = app.pdf(id) {
			view.find_step(ui, direction == FindDirection::Previous);
		}
	}

	fn close(self, app: &mut A, id: u64) {
		if let Some(PdfMut { ui, view }) = app.pdf(id) {
			view.close_find(ui);
		}
	}

	fn is_goto(self, app: &mut A, id: u64) -> bool {
		app.pdf(id)
			.is_some_and(|p| p.view.find.mode() == FindMode::Goto)
	}

	fn submit_goto(self, app: &mut A, id: u64) {
		if let Some(PdfMut { ui, view }) = app.pdf(id) {
			let raw = view.find.query(ui).trim().to_owned();
			if let Ok(page_num) = raw.parse::<usize>()
				&& page_num >= 1
			{
				view.close_find(ui);
				view.go_to_page(ui, page_num - 1);
			} else if let Some(labels) = &view.page_labels
				&& let Some(idx) = labels.iter().position(|l| l.eq_ignore_ascii_case(&raw))
			{
				view.close_find(ui);
				view.go_to_page(ui, idx);
			}
		}
	}
}

/// Handles read-only edit commands (`Copy`, `SelectAll`, `Cancel`).
fn before_input<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(input) = ev.before_input.clone() else {
		return;
	};
	if app.ui().closest(ev.target, "input,textarea").is_some() {
		return;
	}
	ev.prevent();
	let Some(PdfMut { ui, view }) = app.pdf(id) else {
		return;
	};
	if let BeforeInput::Command(cmd) = input {
		match cmd {
			EditCommand::Copy | EditCommand::Cut => view.copy(ui),
			EditCommand::SelectAll => view.select_all(ui),
			EditCommand::Cancel => {
				if view.find.is_open() {
					view.close_find(ui);
				} else {
					view.clear_selection(ui);
				}
			},
			_ => {},
		}
	}
}

/// Handles keyboard shortcuts for navigation, zoom, find, and copy.
fn keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	if app.keeps(&press) || app.ui().closest(ev.target, "input,textarea").is_some() {
		return;
	}
	let chord = app.chord(&press);
	let (key, mods) = (press.latin_key(), press.mods);
	let cmd = mods.primary || mods.secondary;
	let plain = !mods.primary && !mods.secondary && !mods.alt;

	let Some(PdfMut { ui, view }) = app.pdf(id) else {
		return;
	};

	match chord {
		Some(Chord::Find(_)) => {
			view.open_find(ui);
			ev.prevent();
			ev.stop();
			return;
		},
		Some(Chord::Goto) => {
			view.open_goto(ui);
			ev.prevent();
			ev.stop();
			return;
		},
		Some(Chord::FindStep(back)) => {
			view.find_step(ui, back);
			ev.prevent();
			ev.stop();
			return;
		},
		Some(Chord::Escape) => {
			if view.find.is_open() {
				view.close_find(ui);
				ev.prevent();
				ev.stop();
				return;
			}
			if view.selection.is_some() {
				view.clear_selection(ui);
				ev.prevent();
				ev.stop();
				return;
			}
		},
		_ => {},
	}

	let handled = match key {
		Key::Char('=' | '+') if cmd || plain => {
			view.zoom_in(ui);
			true
		},
		Key::Char('-') if cmd || plain => {
			view.zoom_out(ui);
			true
		},
		Key::Char('0') if cmd || plain => {
			view.set_zoom(ui, PdfZoom::FitWidth);
			true
		},
		Key::PageDown if plain => {
			if view.zoom == PdfZoom::FitPage {
				let target = view.current_page.saturating_add(1);
				view.go_to_page(ui, target);
			} else {
				let s = ui.node(view.scroll).scroll;
				let step = (view.viewport.h * 0.9).max(100.0);
				ui.scroll_to(view.scroll, s.x, s.y + step, ScrollBehavior::Smooth);
			}
			true
		},
		Key::PageUp if plain => {
			if view.zoom == PdfZoom::FitPage {
				let target = view.current_page.saturating_sub(1);
				view.go_to_page(ui, target);
			} else {
				let s = ui.node(view.scroll).scroll;
				let step = (view.viewport.h * 0.9).max(100.0);
				ui.scroll_to(view.scroll, s.x, (s.y - step).max(0.0), ScrollBehavior::Smooth);
			}
			true
		},
		Key::Home if plain => {
			view.go_to_page(ui, 0);
			true
		},
		Key::End if plain => {
			let last = view.num_pages().saturating_sub(1);
			view.go_to_page(ui, last);
			true
		},
		Key::Down if plain => {
			let s = ui.node(view.scroll).scroll;
			ui.set_scroll(view.scroll, s.x, s.y + ARROW_SCROLL_PX);
			true
		},
		Key::Up if plain => {
			let s = ui.node(view.scroll).scroll;
			ui.set_scroll(view.scroll, s.x, (s.y - ARROW_SCROLL_PX).max(0.0));
			true
		},
		Key::Right if plain => {
			let s = ui.node(view.scroll).scroll;
			let max_x = (ui.scroll_size(view.scroll).w - view.viewport.w).max(0.0);
			if max_x > 2.0 && s.x < max_x - 1.0 {
				ui.set_scroll(view.scroll, (s.x + ARROW_SCROLL_PX).min(max_x), s.y);
			} else {
				let target = view.current_page.saturating_add(1);
				view.go_to_page(ui, target);
			}
			true
		},
		Key::Left if plain => {
			let s = ui.node(view.scroll).scroll;
			if s.x > 1.0 {
				ui.set_scroll(view.scroll, (s.x - ARROW_SCROLL_PX).max(0.0), s.y);
			} else {
				let target = view.current_page.saturating_sub(1);
				view.go_to_page(ui, target);
			}
			true
		},
		_ => false,
	};

	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Handles `Ctrl/Cmd+Wheel` zoom on the scroll container; normal wheel events
/// pass through to native scrolling.
fn wheel<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if !(ev.mods.primary || ev.mods.secondary) {
		return;
	}
	let dy = ev.delta.y;
	if dy.abs() < 1e-4 {
		return;
	}
	let Some(PdfMut { ui, view }) = app.pdf(id) else {
		return;
	};
	ev.prevent();
	ev.stop();
	if ev.precise {
		let factor = (-dy * 0.004).exp();
		let next_pct = (view.scale * 100.0 * factor).clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT);
		view.set_zoom(ui, PdfZoom::Percent(next_pct));
	} else if dy < 0.0 {
		view.zoom_in(ui);
	} else {
		view.zoom_out(ui);
	}
}

/// Handles trackpad pinch-to-zoom gestures.
fn magnify<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if !ev.scale.is_finite() || ev.scale <= 0.0 {
		return;
	}
	let Some(PdfMut { ui, view }) = app.pdf(id) else {
		return;
	};
	ev.prevent();
	ev.stop();
	let next_pct = (view.scale * 100.0 * ev.scale).clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT);
	view.set_zoom(ui, PdfZoom::Percent(next_pct));
}

/// Handles pointer down on `.ed-pdf-canvas`: starts text selection,
/// double-click word selection, triple-click line selection, or prepares a link
/// click.
fn pointer_down<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(PdfMut { ui, view }) = app.pdf(id) else {
		return;
	};
	view.focus(ui);
	let (cx, cy) = view.canvas_point(ui, ev.x, ev.y);
	let on_link = view.hit_link(cx, cy).is_some();

	if ev.clicks >= 3 {
		if let Some(pos) = view.hit_text(cx, cy, true) {
			view.selection = Some(view.expand_line(pos));
			view.rebuild_selection_rects();
			ui.mark_paint(view.canvas);
		}
		view.drag = None;
		ev.prevent();
		return;
	}
	if ev.clicks == 2 {
		if let Some(pos) = view.hit_text(cx, cy, true) {
			view.selection = Some(view.expand_word(pos));
			view.rebuild_selection_rects();
			ui.mark_paint(view.canvas);
		}
		view.drag = None;
		ev.prevent();
		return;
	}

	if ev.mods.shift
		&& let Some((anchor, _)) = view.selection
		&& let Some(head) = view.hit_text(cx, cy, false)
	{
		view.selection = Some((anchor, head));
		view.rebuild_selection_rects();
		ui.mark_paint(view.canvas);
		view.drag = Some(DragState { start_x: cx, start_y: cy, moved: true, link: false });
		ev.prevent();
		return;
	}

	if !on_link {
		if let Some(pos) = view.hit_text(cx, cy, true) {
			view.selection = Some((pos, pos));
			view.rebuild_selection_rects();
		} else {
			view.clear_selection(ui);
		}
		ui.mark_paint(view.canvas);
	}
	view.drag = Some(DragState { start_x: cx, start_y: cy, moved: false, link: on_link });
}

/// Handles pointer move on `.ed-pdf-canvas`: extends drag selection or updates
/// hover cursor over links and selectable text.
fn pointer_move<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let Some(PdfMut { ui, view }) = app.pdf(id) else {
		return;
	};
	let (cx, cy) = view.canvas_point(ui, ev.x, ev.y);

	if let Some(mut drag) = view.drag {
		let dist = (cx - drag.start_x).hypot(cy - drag.start_y);
		if dist > CLICK_SLOP_PX {
			drag.moved = true;
			view.drag = Some(drag);
			if let Some(head) = view.hit_text(cx, cy, false) {
				let anchor = view.selection.map_or(head, |(a, _)| a);
				view.selection = Some((anchor, head));
				view.rebuild_selection_rects();
				ui.mark_paint(view.canvas);
			}
		}
		return;
	}

	let cursor = if view.hit_link(cx, cy).is_some() {
		Some(Cursor::Pointer)
	} else if view.hit_text(cx, cy, true).is_some() {
		Some(Cursor::Text)
	} else {
		None
	};
	ui.set_cursor(view.canvas, cursor);
}

/// Handles pointer release on `.ed-pdf-canvas`: finishes drag selection or
/// activates a clicked link annotation.
fn pointer_up<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let action = {
		let Some(PdfMut { ui, view }) = app.pdf(id) else {
			return;
		};
		let Some(drag) = view.drag.take() else {
			return;
		};
		let (cx, cy) = view.canvas_point(ui, ev.x, ev.y);
		if !drag.moved && drag.link {
			view.hit_link(cx, cy)
		} else {
			if !drag.moved
				&& let Some((a, b)) = view.selection
				&& a == b
			{
				view.clear_selection(ui);
			}
			None
		}
	};

	let Some(action) = action else {
		return;
	};
	match action {
		AnnotationAction::GoTo(dest) => {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				view.go_to_destination(ui, &dest);
			}
		},
		AnnotationAction::Uri(url) => {
			app.open(id, &OpenTarget::Url(url), ev.mods);
		},
		AnnotationAction::Named(name) => {
			if let Some(PdfMut { ui, view }) = app.pdf(id) {
				match name.as_str() {
					"NextPage" => {
						let target = view.current_page.saturating_add(1);
						view.go_to_page(ui, target);
					},
					"PrevPage" => {
						let target = view.current_page.saturating_sub(1);
						view.go_to_page(ui, target);
					},
					"FirstPage" => view.go_to_page(ui, 0),
					"LastPage" => {
						let last = view.num_pages().saturating_sub(1);
						view.go_to_page(ui, last);
					},
					_ => {},
				}
			}
		},
		AnnotationAction::GoToRemote { file, .. } => {
			if !file.is_empty() {
				app.open(
					id,
					&OpenTarget::Path { path: file, line: None, col: None, fragment: None },
					Modifiers::default(),
				);
			}
		},
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use stencil_code::{CodeHost, CodeMut, Kind, Mode};
	use stencil_textbuf::Transaction;
	use stencil_ui::{
		HasUi,
		css::{Keyword as K, Property as P},
	};

	use super::*;
	use crate::{EditorMut, FileAction, FileView, SaveRequest};

	struct App {
		ui:   Ui<Self>,
		file: Option<FileView>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl CodeHost for App {
		fn code(&mut self, _id: u64, _slot: u32) -> Option<CodeMut<'_, Self>> {
			None
		}

		fn edited(&mut self, _id: u64, _tx: &Transaction) {}

		fn set_font_size(&mut self, _id: u64, _px: u16) {}
	}

	impl EditorHost for App {
		fn editor(&mut self, _id: u64) -> Option<EditorMut<'_, Self>> {
			Some(EditorMut { ui: &mut self.ui, view: self.file.as_mut()?, doc: None })
		}

		fn save(&mut self, _id: u64, _req: SaveRequest) {}

		fn mode(&mut self, _id: u64, _mode: Mode) {}

		fn action(&mut self, _id: u64, _action: FileAction) {}

		fn waker(&self) -> Wake {
			Wake::Noop
		}
	}

	fn sample_pdf() -> Arc<[u8]> {
		let mut buf = Vec::new();
		let mut offsets = Vec::new();
		buf.extend_from_slice(b"%PDF-1.7\n");
		let mut add = |body: &[u8]| -> u32 {
			let id = (offsets.len() + 1) as u32;
			offsets.push(buf.len());
			buf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
			buf.extend_from_slice(body);
			buf.extend_from_slice(b"\nendobj\n");
			id
		};
		let font = add(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
		let s1 = b"BT /F1 18 Tf 72 720 Td (Hello PDF World) Tj ET";
		let c1 = add(
			format!(
				"<< /Length {} >>\nstream\n{}\nendstream",
				s1.len(),
				std::str::from_utf8(s1).unwrap()
			)
			.as_bytes(),
		);
		let s2 = b"BT /F1 14 Tf 72 700 Td (Second Page Text) Tj ET";
		let c2 = add(
			format!(
				"<< /Length {} >>\nstream\n{}\nendstream",
				s2.len(),
				std::str::from_utf8(s2).unwrap()
			)
			.as_bytes(),
		);
		let p1 = add(
			format!(
				"<< /Type /Page /Parent 6 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 \
				 {font} 0 R >> >> /Contents {c1} 0 R >>"
			)
			.as_bytes(),
		);
		let p2 = add(
			format!(
				"<< /Type /Page /Parent 6 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 \
				 {font} 0 R >> >> /Contents {c2} 0 R >>"
			)
			.as_bytes(),
		);
		let pages = add(format!("<< /Type /Pages /Kids [{p1} 0 R {p2} 0 R] /Count 2 >>").as_bytes());
		let ol1 =
			add(format!("<< /Title (Chapter 1) /Parent 8 0 R /Dest [{p1} 0 R /Fit] >>").as_bytes());
		let outlines =
			add(format!("<< /Type /Outlines /First {ol1} 0 R /Last {ol1} 0 R /Count 1 >>").as_bytes());
		let catalog = add(
			format!("<< /Type /Catalog /Pages {pages} 0 R /Outlines {outlines} 0 R >>").as_bytes(),
		);

		let xref = buf.len();
		let total = offsets.len() + 1;
		buf.extend_from_slice(format!("xref\n0 {total}\n0000000000 65535 f \n").as_bytes());
		for off in offsets {
			buf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
		}
		buf.extend_from_slice(
			format!("trailer\n<< /Size {total} /Root {catalog} 0 R >>\nstartxref\n{xref}\n%%EOF\n")
				.as_bytes(),
		);
		Arc::from(buf)
	}

	fn mount_pdf(bytes: Arc<[u8]>) -> App {
		let mut ui = Ui::new();
		stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST]);
		stencil_kit::add_sheets(&mut ui, crate::SHEETS);
		ui.set_viewport(900.0, 700.0, 1.0);
		let body = ui.body();
		ui.style(body)
			.set(P::Display, K::Flex)
			.set(P::Height, 700.0);
		let mut file = FileView::mount(&mut ui, body, 1, Kind::Pdf, Mode::Pdf, false, Wake::Noop);
		file.show_bytes(&mut ui, &bytes);
		let mut app = App { ui, file: Some(file) };
		settle(&mut app);
		app
	}

	fn settle(app: &mut App) {
		for step in 0..400 {
			let now = f64::from(step) * 16.0;
			app.ui.update(now);
			let file = app.file.as_mut().expect("mounted");
			let busy = file.tick(&mut app.ui, None, now, true);
			file.fit(&mut app.ui, None);
			app.ui.update(now);
			if file.media_settled() && !busy {
				return;
			}
			std::thread::sleep(Duration::from_millis(5));
		}
		panic!("PdfView did not settle within timeout");
	}

	#[test]
	fn opens_renders_navigates_selects_and_searches_pdf() {
		let mut app = mount_pdf(sample_pdf());
		let file = app.file.as_ref().expect("file");
		assert!(file.media_settled());
		let facts = file.pdf_facts().expect("pdf facts");
		assert_eq!(facts.num_pages, 2);
		assert_eq!(facts.current_page, 1);
		assert_eq!(facts.version, "1.7");
		assert_eq!(file.summary(), "2 pages · 612 × 792 pt · PDF 1.7");

		// Zoom & rotation swap dimensions cleanly.
		let (w0, h0) = {
			let pdf = app.file.as_mut().unwrap().pdf_mut().unwrap();
			pdf.set_zoom(&mut app.ui, PdfZoom::Percent(100.0));
			let r = pdf.scene.borrow().pages[0].rect;
			(r.w, r.h)
		};
		assert!((w0 - 612.0).abs() < 1.5 && (h0 - 792.0).abs() < 1.5);
		{
			let pdf = app.file.as_mut().unwrap().pdf_mut().unwrap();
			pdf.rotate_cw(&mut app.ui);
			let r = pdf.scene.borrow().pages[0].rect;
			assert!((r.w - 792.0).abs() < 1.5 && (r.h - 612.0).abs() < 1.5);
		}

		// Outline sidebar toggles.
		{
			let pdf = app.file.as_mut().unwrap().pdf_mut().unwrap();
			assert!(!pdf.outline_open);
			pdf.toggle_outline(&mut app.ui);
			assert!(pdf.outline_open);
		}

		// Select All & Copy extracts text across pages.
		{
			let pdf = app.file.as_mut().unwrap().pdf_mut().unwrap();
			pdf.select_all(&mut app.ui);
			let copied = pdf.copy_selection().expect("selection text");
			assert!(copied.contains("Hello PDF World"), "got: {copied}");
			assert!(copied.contains("Second Page Text"), "got: {copied}");
		}

		// Cross-page search finds text on page 2.
		{
			let pdf = app.file.as_mut().unwrap().pdf_mut().unwrap();
			pdf.open_find(&mut app.ui);
			pdf.find.set_query(&mut app.ui, "Second Page");
			pdf.find_changed(&mut app.ui);
		}
		settle(&mut app);
		let pdf = app.file.as_ref().unwrap().pdf().unwrap();
		assert_eq!(pdf.search_hits.len(), 1);
		assert_eq!(pdf.search_hits[0].page, 1);
		assert_eq!(pdf.current_page(), 2);
		assert!(!pdf.scene.borrow().match_rects.is_empty());
	}

	#[test]
	fn invalid_pdf_settles_with_error_card() {
		let app = mount_pdf(Arc::from(&b"%PDF-1.7\nnot a valid pdf"[..]));
		let file = app.file.as_ref().expect("file");
		assert!(file.media_settled());
		let pdf = file.pdf().expect("pdf");
		assert!(pdf.error.is_some());
		assert!(!app.ui.has_class(pdf.overlay, "ed-off"));
	}
}
