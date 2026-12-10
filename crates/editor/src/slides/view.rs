//! [`SlidesView`]: the file view's read-only Slides mode (`Mode::Slides`).
//!
//! Parses `.pptx` bytes on a background worker ([`super::parse`]), decodes
//! embedded slide pictures off the UI thread via [`Pictures`], and renders:
//! - A collapsible left slide navigator (numbered slide list with titles; click
//!   jumps directly to any slide).
//! - An aspect-ratio-preserving slide stage drawing the active slide's
//!   background, basic shapes (CSS boxes and crisp vector SVGs), embedded
//!   pictures, formatted text frames and tables at relative percentage
//!   coordinates.
//! - A collapsible speaker notes drawer beneath the stage when notes exist or
//!   are toggled on.
//! - Toolbar controls in `.ed-tools` (navigator toggle, prev/next slide
//!   buttons, `"1 / N"` readout, speaker notes toggle) plus keyboard navigation
//!   (`←`/`→`, `PageUp`/`PageDown`, `Home`/`End`, `Space`).

use std::{cell::RefCell, rc::Rc, sync::Arc};

use stencil_code::work;
use stencil_color::{Rgba, Rgba8};
use stencil_hash::HashSet;
use stencil_icons::Icon;
use stencil_kit::IconButton;
use stencil_markdown_view::Picture;
use stencil_math::Size;
use stencil_media::{Look, Svg};
use stencil_thread::Wake;
use stencil_ui::{
	Component as _, Event, EventKind, ImageKey, Key, NodeId, PaintCx, Painted, Ui,
	css::{Keyword as K, Length, Property as P},
	gfx, ui,
};

use super::{
	BoxPct, Bullet, Paragraph, PictureElement, Presentation, ShapeElement, ShapeKind, Slide,
	SlideElement, TableElement, TextAlign, VerticalAlign, parse,
};
use crate::{EditorHost, SlidesMut, pictures::Pictures};

/// Padding around the aspect-fitted slide stage inside its viewport wrapper
/// (CSS px).
const STAGE_PAD: f32 = 24.0;
/// Minimum fitted slide width in CSS px.
const MIN_STAGE_PX: f32 = 120.0;
/// Default body text font size in slide points when runs omit `sz`.
const DEFAULT_BODY_PT: f32 = 16.0;
/// Default title text font size in slide points when title runs omit `sz`.
const DEFAULT_TITLE_PT: f32 = 32.0;

/// Painter for a raster or vector embedded slide picture inside
/// `.ed-slides-pic`.
struct SlidePicPaint {
	/// What to draw.
	art: SlidePicArt,
}

/// Decoded picture backing [`SlidePicPaint`].
enum SlidePicArt {
	/// Uploaded premultiplied raster image with natural size.
	Raster(ImageKey, Size),
	/// Parsed vector SVG drawing.
	Vector(Svg),
}

impl Painted for SlidePicPaint {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		match &self.art {
			SlidePicArt::Raster(key, size) => {
				let rect = cx.object_rect(*size);
				if let Some(image) = cx.image(*key) {
					cx.scene
						.image(rect, gfx::Radii::ZERO, image, 1.0, cx.image_sampling());
				}
			},
			SlidePicArt::Vector(svg) => {
				svg.drawing().draw(cx.scene, cx.content, &Look::default());
			},
		}
	}
}

/// Painter for preset vector shapes (triangle, arrow, diamond, line, star, …).
struct SvgShapePaint {
	/// Parsed standalone SVG scaled to the shape's bounds.
	svg: Svg,
}

impl Painted for SvgShapePaint {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		self
			.svg
			.drawing()
			.draw(cx.scene, cx.content, &Look::default());
	}
}

/// A presentation shown slide by slide in Slides mode (see the module docs).
pub struct SlidesView {
	/// Block id for [`EditorHost::slides`] callbacks.
	id:           u64,
	/// `div.ed-slides`: focusable root container.
	root:         NodeId,
	/// `.ed-slides-tools`: toolbar controls mounted in `.ed-tools`.
	tools:        NodeId,
	/// Navigator toggle button.
	nav_btn:      NodeId,
	/// Previous slide button.
	prev_btn:     NodeId,
	/// Slide counter readout (`"1 / N"`).
	readout:      NodeId,
	/// Next slide button.
	next_btn:     NodeId,
	/// Speaker notes toggle button.
	notes_btn:    NodeId,
	/// Left slide navigator sidebar (`aside.ed-slides-nav`).
	nav:          NodeId,
	/// Scrollable list of slide buttons inside [`Self::nav`].
	nav_list:     NodeId,
	/// Mounted slide thumbnail buttons, one per slide.
	thumbs:       Vec<NodeId>,
	/// Stage wrapper measuring available room for aspect fitting.
	stage_wrap:   NodeId,
	/// Aspect-fitted slide canvas (`.ed-slides-page`).
	page:         NodeId,
	/// Collapsible speaker notes panel (`.ed-slides-notes`).
	notes_panel:  NodeId,
	/// Body container for the current slide's speaker notes.
	notes_body:   NodeId,
	/// Raw `.pptx` bytes last handed to [`Self::show`].
	bytes:        Option<Arc<[u8]>>,
	/// In-flight background parse task.
	reading:      Option<work::Handle<Result<Presentation, String>>>,
	/// Parsed presentation once ready.
	presentation: Option<Presentation>,
	/// Zero-based active slide index.
	current:      usize,
	/// Whether the slide navigator sidebar is visible.
	nav_open:     bool,
	/// Whether the speaker notes drawer is visible.
	notes_open:   bool,
	/// Whether the user explicitly toggled notes (suppresses auto-open).
	notes_pinned: bool,
	/// Last fitted `(width_px, height_px)` applied to [`Self::page`].
	fitted_size:  Option<(f32, f32)>,
	/// Last font scale factor (`page_w / width_pt`) used when drawing the
	/// current slide.
	drawn_scale:  f32,
	/// Background image decoder shared across slides.
	pictures:     Rc<RefCell<Pictures>>,
	/// Picture sources currently decoding for the active slide.
	pending_pics: HashSet<String>,
	/// Mounted picture nodes on the active slide (`(node, src)`).
	pic_nodes:    Vec<(NodeId, String)>,
}

impl SlidesView {
	/// Mounts a Slides viewer of block `id` into `parent` and its toolbar
	/// controls into `tools`.
	pub fn mount<A: EditorHost>(
		ui: &mut Ui<A>,
		parent: NodeId,
		tools: NodeId,
		id: u64,
		waker: &Wake,
	) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-slides" tabindex="0" role="document" aria-label={stencil_i18n::tr!("data_slides.presentation")}>
				<div class="ed-slides-shell">
					<aside ref=nav class="ed-slides-nav" aria-label={stencil_i18n::tr!("data_slides.slides")}>
						<div class="ed-slides-nav-head">
							<span class="ed-slides-nav-title">{stencil_i18n::tr!("data_slides.slides")}</span>
						</div>
						<div ref=nav_list class="ed-slides-nav-list" role="listbox"/>
					</aside>
					<div class="ed-slides-main">
						<div ref=stage_wrap class="ed-slides-stage-wrap">
							<div ref=page class="ed-slides-page"/>
						</div>
						<section ref=notes_panel class="ed-slides-notes ed-off" aria-label={stencil_i18n::tr!("data_slides.speaker_notes")}>
							<div class="ed-slides-notes-head">
								<span class="ed-slides-notes-title">{stencil_i18n::tr!("data_slides.speaker_notes")}</span>
							</div>
							<div ref=notes_body class="ed-slides-notes-body"/>
						</section>
					</div>
				</div>
			</div>
		);

		let t = ui!(ui, tools =>
			<span class="ed-slides-tools">
				<span ref=nav_slot/>
				<span class="ed-slides-sep" aria-hidden="true"/>
				<span ref=prev_slot/>
				<span ref=readout class="ed-slides-count">"—"</span>
				<span ref=next_slot/>
				<span class="ed-slides-sep" aria-hidden="true"/>
				<span ref=notes_slot/>
			</span>
		);

		let nav_btn = IconButton::default()
			.icon(Icon::Sidebar)
			.title(stencil_i18n::tr!("data_slides.toggle_slides"))
			.mount(ui, t.nav_slot);
		ui.add_class(nav_btn, "ed-slides-btn");
		ui.add_class(nav_btn, "on");
		ui.set_attr(nav_btn, "aria-pressed", "true");
		ui.on(nav_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(nav_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(SlidesMut { ui, view }) = app.slides(id) {
				view.toggle_nav(ui);
			}
		});

		let prev_btn = IconButton::default()
			.icon(Icon::Back)
			.title(stencil_i18n::tr!("data_slides.previous_slide"))
			.mount(ui, t.prev_slot);
		ui.add_class(prev_btn, "ed-slides-btn");
		ui.set_attr(prev_btn, "disabled", true);
		ui.on(prev_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(prev_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(SlidesMut { ui, view }) = app.slides(id) {
				view.prev_slide(ui);
			}
		});

		let next_btn = IconButton::default()
			.icon(Icon::ChevR)
			.title(stencil_i18n::tr!("data_slides.next_slide"))
			.mount(ui, t.next_slot);
		ui.add_class(next_btn, "ed-slides-btn");
		ui.set_attr(next_btn, "disabled", true);
		ui.on(next_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(next_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(SlidesMut { ui, view }) = app.slides(id) {
				view.next_slide(ui);
			}
		});

		let notes_btn = IconButton::default()
			.icon(Icon::StickyNote)
			.title(stencil_i18n::tr!("data_slides.toggle_notes"))
			.mount(ui, t.notes_slot);
		ui.add_class(notes_btn, "ed-slides-btn");
		ui.set_attr(notes_btn, "aria-pressed", "false");
		ui.on(notes_btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(notes_btn, EventKind::Click, move |app: &mut A, _| {
			if let Some(SlidesMut { ui, view }) = app.slides(id) {
				view.toggle_notes(ui);
			}
		});

		ui.on(r.root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));

		Self {
			id,
			root: r.root,
			tools: t.root,
			nav_btn,
			prev_btn,
			readout: t.readout,
			next_btn,
			notes_btn,
			nav: r.nav,
			nav_list: r.nav_list,
			thumbs: Vec::new(),
			stage_wrap: r.stage_wrap,
			page: r.page,
			notes_panel: r.notes_panel,
			notes_body: r.notes_body,
			bytes: None,
			reading: None,
			presentation: None,
			current: 0,
			nav_open: true,
			notes_open: false,
			notes_pinned: false,
			fitted_size: None,
			drawn_scale: 1.0,
			pictures: Rc::new(RefCell::new(Pictures::new(waker.clone(), &mut ui.fonts))),
			pending_pics: HashSet::default(),
			pic_nodes: Vec::new(),
		}
	}

	/// `.ed-slides` root node.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// `.ed-slides-tools` toolbar node mounted in `.ed-tools`.
	pub const fn tools(&self) -> NodeId {
		self.tools
	}

	/// Gives the slides view keyboard focus.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.root);
	}

	/// Starts parsing `bytes` on a background worker; cheap when `bytes` is
	/// already shown (`Arc::ptr_eq`).
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>, waker: &Wake) {
		if self.bytes.as_ref().is_some_and(|b| Arc::ptr_eq(b, bytes)) {
			return;
		}
		self.clear(ui);
		self.bytes = Some(Arc::clone(bytes));
		self.reading = Some(work::spawn(
			ReadTask {
				bytes:  Arc::clone(bytes),
				locale: stencil_i18n::active_locale(),
				done:   false,
			},
			waker.clone(),
		));
		ui.add_class(self.root, "loading");
	}

	/// Whether background parsing and embedded slide picture decodes have all
	/// finished.
	pub fn settled(&self) -> bool {
		self.reading.is_none() && self.pending_pics.is_empty()
	}

	/// Number of slides in the loaded presentation (`0` before load or on
	/// error).
	pub fn slide_count(&self) -> usize {
		self.presentation.as_ref().map_or(0, |p| p.slides.len())
	}

	/// Zero-based index of the currently shown slide.
	pub const fn current_slide(&self) -> usize {
		self.current
	}

	/// Loaded [`Presentation`], once parsed.
	pub const fn presentation(&self) -> Option<&Presentation> {
		self.presentation.as_ref()
	}

	/// Whether the slide navigator sidebar is currently shown.
	pub const fn nav_open(&self) -> bool {
		self.nav_open
	}

	/// Whether the speaker notes panel is currently shown.
	pub const fn notes_open(&self) -> bool {
		self.notes_open
	}

	/// Short status summary for the toolbar's facts slot (`"1 / 12"`).
	pub fn summary(&self) -> String {
		let total = self.slide_count();
		if total == 0 {
			String::new()
		} else {
			format!("{} / {total}", self.current + 1)
		}
	}

	/// Jumps to zero-based slide `index` (clamped to the deck's range).
	pub fn go_to_slide<A: 'static>(&mut self, ui: &mut Ui<A>, index: usize) {
		let total = self.slide_count();
		if total == 0 {
			return;
		}
		let next = index.min(total - 1);
		if next == self.current && !ui.children(self.page).is_empty() {
			return;
		}
		self.current = next;
		self.render_current_slide(ui);
	}

	/// Advances to the next slide, if any.
	pub fn next_slide<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let total = self.slide_count();
		if self.current + 1 < total {
			self.go_to_slide(ui, self.current + 1);
		}
	}

	/// Moves to the previous slide, if any.
	pub fn prev_slide<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.current > 0 {
			self.go_to_slide(ui, self.current - 1);
		}
	}

	/// Toggles the slide navigator sidebar.
	pub fn toggle_nav<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.nav_open = !self.nav_open;
		ui.toggle_class(self.nav, "ed-off", !self.nav_open);
		ui.toggle_class(self.nav_btn, "on", self.nav_open);
		ui.set_attr(self.nav_btn, "aria-pressed", if self.nav_open { "true" } else { "false" });
		self.fitted_size = None;
	}

	/// Toggles the speaker notes drawer.
	pub fn toggle_notes<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.notes_pinned = true;
		self.notes_open = !self.notes_open;
		self.sync_notes_visibility(ui);
		self.fitted_size = None;
	}

	/// Per-frame tick: lands background parse results and decodes/paints
	/// embedded slide pictures. Returns `true` while background work is active.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut busy = false;
		if let Some(reading) = &self.reading {
			let mut out = None;
			let done = reading.drain(|item| out = Some(item));
			match out {
				Some(Ok(pres)) => {
					self.reading = None;
					self.apply_presentation(ui, pres);
				},
				Some(Err(err)) => {
					self.reading = None;
					self.fail(ui, &err);
				},
				None if done => {
					self.reading = None;
					self.fail(ui, &stencil_i18n::tr!("data_slides.read_stopped"));
				},
				None => {
					#[cfg(wasm)]
					work::drive(ui);
					busy = true;
				},
			}
		}

		let requests = self.pictures.borrow_mut().take_requests();
		busy |= !requests.is_empty();
		for src in requests {
			let bytes = self
				.presentation
				.as_ref()
				.and_then(|p| p.media.get(&src))
				.cloned()
				.ok_or_else(|| stencil_i18n::tr!("data_slides.picture_missing").into_owned());
			self.pictures.borrow_mut().answer(&src, bytes);
		}
		busy |= self.pictures.borrow_mut().land(ui);
		let landed = self.pictures.borrow_mut().take_landed();
		if !landed.is_empty() {
			for src in &landed {
				self.pending_pics.remove(src);
			}
			self.refresh_pictures(ui, &landed);
		}
		busy
	}

	/// Post-layout pass: resizes `.ed-slides-page` to preserve the
	/// presentation's exact aspect ratio inside `.ed-slides-stage-wrap`.
	pub fn fit<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let Some(pres) = &self.presentation else {
			return;
		};
		if pres.slides.is_empty() || !ui.node(self.stage_wrap).layout().has_box {
			return;
		}
		let zoom = ui.node(self.stage_wrap).style().computed.zoom().max(0.01);
		let box_sz = ui.box_size(self.stage_wrap);
		let avail_w = (box_sz.w / zoom - STAGE_PAD * 2.0).max(MIN_STAGE_PX);
		let avail_h = (box_sz.h / zoom - STAGE_PAD * 2.0).max(MIN_STAGE_PX * 0.5);
		let aspect = (pres.width_pt / pres.height_pt).clamp(0.25, 4.0);
		let (w, h) = if avail_w / avail_h > aspect {
			(avail_h * aspect, avail_h)
		} else {
			(avail_w, avail_w / aspect)
		};
		let w = w.round().max(MIN_STAGE_PX);
		let h = h.round().max(MIN_STAGE_PX * 0.5);
		if self
			.fitted_size
			.is_some_and(|(pw, ph)| (pw - w).abs() < 1.0 && (ph - h).abs() < 1.0)
		{
			return;
		}
		self.fitted_size = Some((w, h));
		ui.style(self.page).set(P::Width, w).set(P::Height, h);
		let new_scale = (w / pres.width_pt).clamp(0.2, 4.0);
		if (new_scale - self.drawn_scale).abs() > 0.04 {
			self.drawn_scale = new_scale;
			self.render_current_slide(ui);
		}
	}

	/// Releases uploaded GPU picture textures before unmounting.
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.pictures.borrow_mut().release(ui);
		self.pending_pics.clear();
		self.pic_nodes.clear();
	}

	/// Resets DOM and state before loading new bytes.
	fn clear<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.release(ui);
		self.reading = None;
		self.presentation = None;
		self.current = 0;
		self.notes_open = false;
		self.notes_pinned = false;
		self.fitted_size = None;
		self.thumbs.clear();
		ui.clear_children(self.nav_list);
		ui.clear_children(self.page);
		ui.clear_children(self.notes_body);
		ui.remove_class(self.root, "loading");
		ui.remove_class(self.root, "failed");
		ui.remove_class(self.root, "empty");
		ui.set_text(self.readout, "—");
		ui.set_attr(self.prev_btn, "disabled", true);
		ui.set_attr(self.next_btn, "disabled", true);
		self.sync_notes_visibility(ui);
	}

	/// Installs a parsed [`Presentation`], builds the slide navigator and draws
	/// slide 0.
	fn apply_presentation<A: EditorHost>(&mut self, ui: &mut Ui<A>, pres: Presentation) {
		ui.remove_class(self.root, "loading");
		let total = pres.slides.len();
		if total == 0 {
			self.presentation = Some(pres);
			ui.add_class(self.root, "empty");
			ui.clear_children(self.page);
			ui!(ui, self.page =>
				<div class="ed-slides-empty" role="status">
					{stencil_i18n::tr!("data_slides.no_slides")}
				</div>
			);
			self.sync_toolbar(ui);
			return;
		}
		self.build_navigator(ui, &pres);
		self.presentation = Some(pres);
		self.current = 0;
		self.fitted_size = None;
		self.render_current_slide(ui);
	}

	/// Populates the left slide navigator thumbnails.
	fn build_navigator<A: EditorHost>(&mut self, ui: &mut Ui<A>, pres: &Presentation) {
		ui.clear_children(self.nav_list);
		self.thumbs.clear();
		let id = self.id;
		for (idx, slide) in pres.slides.iter().enumerate() {
			let num = (idx + 1).to_string();
			let title = slide.title.clone();
			let preview = slide.title.clone();
			let r = ui!(ui, self.nav_list =>
				<button class="ed-slides-thumb" role="option" aria-selected="false"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}
					on:click={move |app: &mut A, _| {
						if let Some(SlidesMut { ui, view }) = app.slides(id) {
							view.go_to_slide(ui, idx);
						}
					}}>
					<span class="ed-slides-thumb-num">{num}</span>
					<div ref=card class="ed-slides-thumb-card">
						<span class="ed-slides-thumb-preview">{preview}</span>
					</div>
					<span class="ed-slides-thumb-title">{title}</span>
				</button>
			);
			if let Some(bg) = slide.background {
				ui.style(r.card).set(P::BackgroundColor, Rgba::from(bg));
			}
			self.thumbs.push(r.root);
		}
	}

	/// Renders the active slide into [`Self::page`], updates speaker notes,
	/// active thumbnail highlight and toolbar controls.
	fn render_current_slide<A: 'static>(&mut self, ui: &mut Ui<A>) {
		ui.clear_children(self.page);
		self.pic_nodes.clear();
		self.pending_pics.clear();

		let Some(pres) = self.presentation.as_ref() else {
			return;
		};
		let Some(slide) = pres.slides.get(self.current).cloned() else {
			return;
		};

		if let Some(bg) = slide.background {
			ui.style(self.page).set(P::BackgroundColor, Rgba::from(bg));
		} else {
			ui.style(self.page).clear(P::BackgroundColor);
		}

		let scale = self.drawn_scale;
		for element in &slide.elements {
			match element {
				SlideElement::Shape(shape) => self.mount_shape(ui, shape, scale),
				SlideElement::Picture(pic) => self.mount_picture(ui, pic),
				SlideElement::Table(tbl) => self.mount_table(ui, tbl, scale),
			}
		}

		self.render_notes(ui, &slide);
		self.sync_toolbar(ui);
		self.sync_active_thumb(ui);
	}

	/// Mounts one [`ShapeElement`] onto [`Self::page`].
	fn mount_shape<A: 'static>(&self, ui: &mut Ui<A>, shape: &ShapeElement, scale: f32) {
		let r = ui!(ui, self.page => <div class="ed-slides-shape"/>);
		place_box(ui, r.root, shape.bounds);

		let is_vector_shape =
			!matches!(shape.kind, ShapeKind::Rect | ShapeKind::RoundRect | ShapeKind::Ellipse);
		if is_vector_shape {
			if let Some(svg) = build_shape_svg(shape) {
				let bg = ui!(ui, r.root => <div class="ed-slides-shape-svg"/>).root;
				ui.set_painted(bg, SvgShapePaint { svg });
			}
		} else {
			if let Some(fill) = shape.fill {
				ui.style(r.root).set(P::BackgroundColor, Rgba::from(fill));
			}
			if let Some(stroke) = shape.stroke {
				let w = (stroke.width_pt * scale).clamp(1.0, 12.0);
				ui.style(r.root)
					.text(P::Border, &format!("{w:.1}px solid {}", stroke.color));
			}
			match shape.kind {
				ShapeKind::RoundRect => {
					let rad = (8.0 * scale).clamp(3.0, 20.0);
					ui.style(r.root)
						.text(P::BorderRadius, &format!("{rad:.1}px"));
				},
				ShapeKind::Ellipse => {
					ui.style(r.root).text(P::BorderRadius, "50%");
				},
				_ => {},
			}
		}

		let has_text = shape
			.text
			.iter()
			.any(|p| p.runs.iter().any(|run| !run.text.is_empty()));
		if !has_text {
			return;
		}
		let body = ui!(ui, r.root => <div class="ed-slides-txbody"/>).root;
		let justify = match shape.v_align {
			VerticalAlign::Top => K::FlexStart,
			VerticalAlign::Middle => K::Center,
			VerticalAlign::Bottom => K::FlexEnd,
		};
		ui.style(body).set(P::JustifyContent, justify);
		let default_pt = if shape.is_title {
			DEFAULT_TITLE_PT
		} else {
			DEFAULT_BODY_PT
		};
		for para in &shape.text {
			mount_paragraph(ui, body, para, default_pt, scale);
		}
	}

	/// Mounts one [`PictureElement`] onto [`Self::page`] and requests async
	/// decode through [`Self::pictures`].
	fn mount_picture<A: 'static>(&mut self, ui: &mut Ui<A>, pic: &PictureElement) {
		let r = ui!(ui, self.page => <div class="ed-slides-pic" role="img"/>);
		place_box(ui, r.root, pic.bounds);
		if !pic.alt.is_empty() {
			ui.set_attr(r.root, "aria-label", pic.alt.clone());
			ui.set_attr(r.root, "title", pic.alt.clone());
		}
		let state = self.pictures.borrow_mut().picture(&pic.src);
		let loading = matches!(state, Picture::Loading { .. });
		apply_picture_state(ui, r.root, state);
		if loading {
			self.pending_pics.insert(pic.src.clone());
		}
		self.pic_nodes.push((r.root, pic.src.clone()));
	}

	/// Refreshes any mounted picture nodes whose sources just finished decoding.
	fn refresh_pictures<A: 'static>(&self, ui: &mut Ui<A>, landed: &HashSet<String>) {
		for (node, src) in &self.pic_nodes {
			if landed.contains(src) && ui.contains(*node) {
				let state = self.pictures.borrow_mut().picture(src);
				apply_picture_state(ui, *node, state);
			}
		}
	}

	/// Mounts one [`TableElement`] onto [`Self::page`] using CSS Grid.
	fn mount_table<A: 'static>(&self, ui: &mut Ui<A>, tbl: &TableElement, scale: f32) {
		let r = ui!(ui, self.page => <div class="ed-slides-tbl" role="table"/>);
		place_box(ui, r.root, tbl.bounds);

		let cols_css: String = tbl
			.col_widths
			.iter()
			.map(|&w| format!("{:.2}fr", w.max(0.1)))
			.collect::<Vec<_>>()
			.join(" ");
		ui.style(r.root).text(P::GridTemplateColumns, &cols_css);

		for row in &tbl.rows {
			for cell in &row.cells {
				if cell.h_merge {
					continue;
				}
				let cell_el = ui!(ui, r.root => <div class="ed-slides-cell" role="cell"/>).root;
				if cell.grid_span > 1 {
					ui.style(cell_el)
						.text(P::GridColumn, &format!("span {}", cell.grid_span));
				}
				if let Some(fill) = cell.fill {
					ui.style(cell_el).set(P::BackgroundColor, Rgba::from(fill));
				}
				for para in &cell.paragraphs {
					mount_paragraph(ui, cell_el, para, 13.0, scale);
				}
			}
		}
	}

	/// Updates the speaker notes drawer for `slide`.
	fn render_notes<A: 'static>(&mut self, ui: &mut Ui<A>, slide: &Slide) {
		ui.clear_children(self.notes_body);
		let has_notes = !slide.notes.is_empty();
		if !self.notes_pinned {
			self.notes_open = has_notes;
		}
		if has_notes {
			for line in &slide.notes {
				ui!(ui, self.notes_body => <p class="ed-slides-note-p">{line.clone()}</p>);
			}
		} else {
			ui!(ui, self.notes_body =>
				<p class="ed-slides-note-empty">{stencil_i18n::tr!("data_slides.no_notes")}</p>
			);
		}
		self.sync_notes_visibility(ui);
	}

	/// Applies [`Self::notes_open`] visibility to the notes panel and button.
	fn sync_notes_visibility<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.toggle_class(self.notes_panel, "ed-off", !self.notes_open);
		ui.toggle_class(self.notes_btn, "on", self.notes_open);
		ui.set_attr(self.notes_btn, "aria-pressed", if self.notes_open { "true" } else { "false" });
	}

	/// Updates the `"1 / N"` indicator and prev/next button disabled state.
	fn sync_toolbar<A: 'static>(&self, ui: &mut Ui<A>) {
		let total = self.slide_count();
		if total == 0 {
			ui.set_text(self.readout, "—");
			ui.set_attr(self.prev_btn, "disabled", true);
			ui.set_attr(self.next_btn, "disabled", true);
		} else {
			let label = format!("{} / {total}", self.current + 1);
			ui.set_text(self.readout, &label);
			ui.set_attr(self.prev_btn, "disabled", self.current == 0);
			ui.set_attr(self.next_btn, "disabled", self.current + 1 >= total);
		}
	}

	/// Highlights the active thumbnail in [`Self::thumbs`].
	fn sync_active_thumb<A: 'static>(&self, ui: &mut Ui<A>) {
		for (i, &thumb) in self.thumbs.iter().enumerate() {
			let active = i == self.current;
			ui.toggle_class(thumb, "active", active);
			ui.set_attr(thumb, "aria-selected", if active { "true" } else { "false" });
		}
	}

	/// Shows a read failure card inside `.ed-slides-page`.
	fn fail<A: 'static>(&self, ui: &mut Ui<A>, why: &str) {
		tracing::warn!(error = why, "cannot read a presentation");
		ui.remove_class(self.root, "loading");
		ui.add_class(self.root, "failed");
		ui.clear_children(self.page);
		ui!(ui, self.page =>
			<div class="ed-err" role="status">
				<span class="ed-err-ic"><i:layers/></span>
				<div class="ed-err-t">{stencil_i18n::tr!("data_slides.read_failed")}</div>
				<div class="ed-err-s">{why.to_owned()}</div>
			</div>
		);
		self.sync_toolbar(ui);
	}
}

/// Applies percentage coordinates from `bounds` onto an absolutely positioned
/// slide child element.
fn place_box<A: 'static>(ui: &mut Ui<A>, node: NodeId, bounds: BoxPct) {
	ui.style(node)
		.set(P::Left, Length::Percent(bounds.x))
		.set(P::Top, Length::Percent(bounds.y))
		.set(P::Width, Length::Percent(bounds.w))
		.set(P::Height, Length::Percent(bounds.h));
}

/// Mounts one [`Paragraph`] inside a text body or table cell.
fn mount_paragraph<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	para: &Paragraph,
	default_pt: f32,
	scale: f32,
) {
	let p = ui!(ui, parent => <div class="ed-slides-p"/>).root;
	let align = match para.align {
		TextAlign::Left => K::Left,
		TextAlign::Center => K::Center,
		TextAlign::Right => K::Right,
		TextAlign::Justify => K::Justify,
	};
	ui.style(p).set(P::TextAlign, align);
	if para.level > 0 {
		let indent = f32::from(para.level) * 16.0 * scale;
		ui.style(p).set(P::PaddingLeft, indent);
	}
	if let Some(bullet) = &para.bullet {
		let marker = match bullet {
			Bullet::Char(ch) => format!("{ch} "),
			Bullet::Number(n) => format!("{n}. "),
		};
		let b_el = ui!(ui, p => <span class="ed-slides-bullet">{marker}</span>).root;
		let px = (default_pt * scale).clamp(8.0, 96.0);
		ui.style(b_el).set(P::FontSize, px);
	}
	if para.runs.is_empty() {
		let sp = ui!(ui, p => <span class="ed-slides-run">"\u{a0}"</span>).root;
		let px = (default_pt * scale).clamp(8.0, 96.0);
		ui.style(sp).set(P::FontSize, px);
		return;
	}
	for run in &para.runs {
		let span = ui!(ui, p => <span class="ed-slides-run">{run.text.clone()}</span>).root;
		let pt = run.font_size_pt.unwrap_or(default_pt);
		let px = (pt * scale).clamp(7.0, 120.0);
		let mut st = ui.style(span);
		st.set(P::FontSize, px);
		if run.bold {
			st.set(P::FontWeight, 700.0_f32);
		}
		if run.italic {
			st.set(P::FontStyle, K::Italic);
		}
		if let Some(color) = run.color {
			st.set(P::Color, Rgba::from(color));
		}
		match (run.underline, run.strike) {
			(true, true) => {
				st.text(P::TextDecorationLine, "underline line-through");
			},
			(true, false) => {
				st.text(P::TextDecorationLine, "underline");
			},
			(false, true) => {
				st.text(P::TextDecorationLine, "line-through");
			},
			(false, false) => {},
		}
	}
}

/// Applies a [`Picture`] decode state to a mounted `.ed-slides-pic` node.
fn apply_picture_state<A: 'static>(ui: &mut Ui<A>, node: NodeId, state: Picture) {
	match state {
		Picture::Ready { key, size } => {
			ui.remove_class(node, "loading");
			ui.remove_class(node, "missing");
			ui.set_painted(node, SlidePicPaint { art: SlidePicArt::Raster(key, size) });
		},
		Picture::Vector { svg } => {
			ui.remove_class(node, "loading");
			ui.remove_class(node, "missing");
			ui.set_painted(node, SlidePicPaint { art: SlidePicArt::Vector(svg) });
		},
		Picture::Loading { .. } => {
			ui.add_class(node, "loading");
			ui.remove_class(node, "missing");
		},
		Picture::Missing => {
			ui.remove_class(node, "loading");
			ui.add_class(node, "missing");
		},
	}
}

/// Generates an inline vector [`Svg`] for non-rectangular preset shapes.
fn build_shape_svg(shape: &ShapeElement) -> Option<Svg> {
	let fill = shape
		.fill
		.map_or_else(|| String::from("none"), rgba_svg_hex);
	let (stroke, sw) = shape.stroke.map_or_else(
		|| (String::from("none"), 0.0_f32),
		|s| (rgba_svg_hex(s.color), (s.width_pt * 1.2).clamp(1.0, 10.0)),
	);
	let body = match shape.kind {
		ShapeKind::Triangle => format!(
			r#"<polygon points="50,2 98,98 2,98" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::Diamond => format!(
			r#"<polygon points="50,2 98,50 50,98 2,50" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::RightArrow => format!(
			r#"<polygon points="2,28 62,28 62,6 98,50 62,94 62,72 2,72" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::LeftArrow => format!(
			r#"<polygon points="98,28 38,28 38,6 2,50 38,94 38,72 98,72" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::UpArrow => format!(
			r#"<polygon points="28,98 28,38 6,38 50,2 94,38 72,38 72,98" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::DownArrow => format!(
			r#"<polygon points="28,2 28,62 6,62 50,98 94,62 72,62 72,2" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::Pentagon => format!(
			r#"<polygon points="50,2 98,38 80,98 20,98 2,38" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::Hexagon => format!(
			r#"<polygon points="25,4 75,4 98,50 75,96 25,96 2,50" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::Star => format!(
			r#"<polygon points="50,2 63,36 98,38 70,60 80,96 50,75 20,96 30,60 2,38 37,36" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>"#
		),
		ShapeKind::Line => {
			let line_stroke = if stroke == "none" {
				if fill == "none" {
					String::from("#334155")
				} else {
					fill
				}
			} else {
				stroke
			};
			let line_w = sw.max(2.0);
			let (x1, y1, x2, y2) = match (shape.flip_h, shape.flip_v) {
				(false, false) => (2, 50, 98, 50),
				(true, false) => (98, 50, 2, 50),
				(false, true) => (2, 98, 98, 2),
				(true, true) => (98, 98, 2, 2),
			};
			format!(
				r#"<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" stroke="{line_stroke}" stroke-width="{line_w}" stroke-linecap="round"/>"#
			)
		},
		ShapeKind::Rect | ShapeKind::RoundRect | ShapeKind::Ellipse => return None,
	};
	let svg_doc = format!(
		r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="100" height="100" preserveAspectRatio="none">{body}</svg>"#
	);
	Svg::parse(svg_doc.as_bytes(), None).ok()
}

/// Formats `color` as an SVG-compatible `#rrggbb` or `#rrggbbaa` string.
fn rgba_svg_hex(color: Rgba8) -> String {
	if color.a() == 255 {
		color.rgb().to_string()
	} else {
		color.to_string()
	}
}

/// Handles slide keyboard navigation on `.ed-slides`.
fn keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	let Some(key) = ev.key else {
		return;
	};
	let Some(SlidesMut { ui, view }) = app.slides(id) else {
		return;
	};
	match key {
		Key::Right | Key::PageDown | Key::Char(' ') => {
			view.next_slide(ui);
			ev.stop();
			ev.prevent();
		},
		Key::Left | Key::PageUp => {
			view.prev_slide(ui);
			ev.stop();
			ev.prevent();
		},
		Key::Home => {
			view.go_to_slide(ui, 0);
			ev.stop();
			ev.prevent();
		},
		Key::End => {
			let last = view.slide_count().saturating_sub(1);
			view.go_to_slide(ui, last);
			ev.stop();
			ev.prevent();
		},
		_ => {},
	}
}

/// Background worker task parsing `.pptx` bytes into a [`Presentation`].
struct ReadTask {
	bytes:  Arc<[u8]>,
	locale: stencil_i18n::Locale,
	done:   bool,
}

impl work::Task for ReadTask {
	type Out = Result<Presentation, String>;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			let res = stencil_i18n::with_locale(self.locale.clone(), || {
				parse(&self.bytes).map_err(|e| e.to_string())
			});
			out.push(res);
		}
		true
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use stencil_code::{CodeHost, CodeMut, Kind, MenuContext, Mode};
	use stencil_textbuf::Transaction;
	use stencil_ui::HasUi;

	use super::{super::tests::synthetic_pptx, *};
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

		fn menu(&mut self, _id: u64, _x: f32, _y: f32, _at: MenuContext) {}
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

	fn mount_slides(bytes: Arc<[u8]>) -> App {
		let mut ui = Ui::new();
		stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST]);
		stencil_kit::add_sheets(&mut ui, crate::SHEETS);
		ui.set_viewport(1000.0, 700.0, 1.0);
		let body = ui.body();
		ui.style(body)
			.set(P::Display, K::Flex)
			.set(P::Height, 700.0);
		let mut file =
			FileView::mount(&mut ui, body, 1, Kind::Slides, Mode::Slides, false, Wake::Noop);
		file.show_bytes(&mut ui, &bytes);
		let mut app = App { ui, file: Some(file) };
		settle(&mut app);
		app
	}

	fn settle(app: &mut App) {
		let base = app.ui.now;
		for step in 0..400 {
			let now = base + f64::from(step) * 16.0;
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
		panic!("SlidesView did not settle within timeout");
	}

	#[test]
	fn slides_view_renders_navigates_and_toggles_notes() {
		let bytes: Arc<[u8]> = Arc::from(synthetic_pptx());
		let mut app = mount_slides(bytes);
		let file = app.file.as_ref().expect("file");
		assert!(file.media_settled());
		assert_eq!(file.summary(), "1 / 3");
		let slides = file.slides().expect("slides view");
		assert_eq!(slides.slide_count(), 3);
		assert_eq!(slides.current_slide(), 0);
		// Slide 1 has speaker notes so the drawer auto-opens.
		assert!(slides.notes_open());
		assert!(slides.nav_open());

		// Next slide advances to slide 2 (no notes -> auto-hides).
		{
			let slides = app.file.as_mut().unwrap().slides_mut().unwrap();
			slides.next_slide(&mut app.ui);
			assert_eq!(slides.current_slide(), 1);
			assert!(!slides.notes_open());
		}
		assert_eq!(app.file.as_ref().unwrap().summary(), "2 / 3");

		// Jump to last slide (slide 3) and back via prev_slide.
		{
			let slides = app.file.as_mut().unwrap().slides_mut().unwrap();
			slides.go_to_slide(&mut app.ui, 2);
			assert_eq!(slides.current_slide(), 2);
			// Past end stays clamped.
			slides.next_slide(&mut app.ui);
			assert_eq!(slides.current_slide(), 2);
			slides.prev_slide(&mut app.ui);
			assert_eq!(slides.current_slide(), 1);
			slides.go_to_slide(&mut app.ui, 0);
			assert_eq!(slides.current_slide(), 0);
			// Before start stays clamped.
			slides.prev_slide(&mut app.ui);
			assert_eq!(slides.current_slide(), 0);
		}

		// Manual notes & navigator toggles.
		{
			let slides = app.file.as_mut().unwrap().slides_mut().unwrap();
			slides.toggle_notes(&mut app.ui);
			assert!(!slides.notes_open());
			slides.toggle_notes(&mut app.ui);
			assert!(slides.notes_open());
			slides.toggle_nav(&mut app.ui);
			assert!(!slides.nav_open());
		}
	}

	#[test]
	fn slides_view_handles_corrupt_bytes_gracefully() {
		let bytes: Arc<[u8]> = Arc::from(b"PK\x03\x04not-a-valid-pptx".as_slice());
		let app = mount_slides(bytes);
		let file = app.file.as_ref().expect("file");
		assert!(file.media_settled());
		let slides = file.slides().expect("slides view");
		assert_eq!(slides.slide_count(), 0);
		assert!(app.ui.has_class(slides.root(), "failed"));
	}
}
