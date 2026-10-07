//! The editorial Markdown editor: Markdown rendered as a document you edit
//! in place.
//!
//! The source text is the only truth. The view renders it through kit's one
//! Markdown builder ([`stencil_kit::markdown::Builder`]) with a source-map
//! sink, and every intent (typing, ⌫, ⏎, ⌘B, a slash-menu choice, a block
//! drag) becomes a source [`Transaction`] from [`ops`], applied to the
//! shared [`Document`] (one history with Source mode) and reported through
//! [`EditorHost::edited`]. Nothing is ever serialized from a tree, so bytes
//! the user did not touch never change.
//!
//! **DOM.** `div.mde` (the scroller, the focus node with an
//! [`stencil_ui::EditContext`]) holds `div.mde-col`, the reading column:
//! `div.mde-pad` (top spacer), one `section.mde-chunk` per mounted chunk,
//! `div.mde-pad` (bottom spacer), and the overlays — `div.mde-over` (a
//! painter drawing the selection and the caret in the host's caret style,
//! with its glide, trails and pulses; no DOM per caret move),
//! the block handle, the drop line, popovers. Past [`VIRTUAL_MIN`] chunks
//! only the chunks near the viewport are mounted; the spacers stand for the
//! rest with measured heights, or estimates learned from measurements
//! ([`chunks`]), and a scroll anchor keeps what the viewport shows still
//! while estimates are replaced.
//!
//! **Updates.** [`MarkdownEditor::show`] replays [`Document::since`]:
//! each change re-chunks only around itself, re-parses only the chunks it
//! touched and rebuilds only their DOM (an edit inside a code block's body
//! rebuilds nothing: the inline code view shows it).
//!
//! **Positions.** A caret is a source offset. The builder's sink records
//! which text node draws which run, so an offset maps to a DOM text
//! position ([`stencil_ui::TextPos`]) and back through the chunk's
//! [`stencil_markdown::SourceMap`]; caret and selection rects come from
//! [`stencil_ui::Document::caret_rect`] / [`stencil_ui::Document::text_rects`].
//! Hidden syntax is never a caret stop ([`ops::nav`]).
//!
//! **Code blocks** are inline [`CodeView`]s over the fence body (slots from
//! 1; slot 0 is the block's own code view): the caret moves into them and
//! back through [`EditorHost::code_exit`].
//!
//! **Images** decode on workers: raster pixels upload once, preserving their
//! source size and density, while parsed SVG commands stay retained and
//! paint at the current size without device-scale raster jobs.
//!
//! Keys: see [`keys`]. `PiP`: `.pip-glance` hides the handles and ignores
//! the pointer; `.pip-moving` defers measuring and window updates until
//! the morph ends (the pane is laid out once at its final size).

mod chunks;
mod input;
pub mod keys;
mod menus;
pub mod ops;
mod overlay;
#[cfg(test)]
mod tests;
mod view;

use std::{cell::RefCell, fmt::Write as _, ops::Range, rc::Rc, sync::Arc};

pub use input::run_chord;
pub(crate) use input::{menu_command, menu_diagram};
use rustc_hash::FxHashMap;
use stencil_kit::{
	caret::{self, CursorStyle},
	markdown::Picture,
};
use stencil_textbuf::{Bias, Selection, Transaction};
use stencil_ui::{EditContext, ImageKey, NodeId, Ui, gfx, ui};

use self::{
	chunks::Chunks,
	menus::Menus,
	ops::Pending,
	overlay::Overlay,
	view::{Dom, FreshCode, InlineCode},
};
use crate::{
	CodeView, Document, EditorHost, Waker,
	code::Exit,
	document::{Change, Since},
	work,
};

/// Chunks mounted without virtualizing.
pub const VIRTUAL_MIN: usize = 64;
/// Pixels mounted beyond each viewport edge.
const OVERSCAN_PX: f64 = 900.0;
/// Raster images wider than this (device px) are scaled down on decode:
/// the column never shows more. SVGs remain vector images.
const IMAGE_MAX_PX: u32 = 2048;
/// The column's left margin that selects whole blocks and holds the
/// handles (px, `mdedit.css` `.mde-col` padding).
pub const MARGIN_PX: f32 = 56.0;
/// Auto-scroll speed while a drag holds the pointer past an edge (px per
/// frame at 120 Hz, per px beyond the edge).
const AUTOSCROLL: f32 = 0.35;

/// Where the rendered and source views line up across the ⌘E toggle.
///
/// A source offset and its distance from the viewport's top (px). Both views
/// address the text by source offset, so the caret maps exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Anchor {
	/// Source offset (the caret, or the top visible block's start).
	pub offset: usize,
	/// Its top's distance below the viewport's top (negative: above).
	pub y:      f32,
}

/// What the view shows of an asset (a Markdown image).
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

/// A worker's decoded asset, ready for upload or retained painting.
enum Decoded {
	/// Premultiplied pixels with their natural size in CSS px.
	Raster(stencil_image::PremulBitmap, [f32; 2]),
	/// Parsed SVG commands, independent of the device scale.
	Vector(Arc<gfx::Svg>),
}

/// State the builder's hooks share with the view.
#[derive(Default)]
pub(crate) struct Shared {
	/// Images by source as written.
	assets:   FxHashMap<String, Asset>,
	/// Sources to ask the host for.
	requests: Vec<String>,
	/// Code blocks the last build asked a view for: (block, host element).
	codes:    Vec<(u32, NodeId)>,
}

impl Shared {
	/// What an image shows now; a first sight asks the host for it.
	fn picture(&mut self, src: &str) -> Picture {
		match self.assets.get(src) {
			Some(Asset::Ready(key, size)) => Picture::Ready { key: *key, size: *size },
			Some(Asset::Vector(svg)) => Picture::Vector { svg: Arc::clone(svg) },
			Some(Asset::Missing) => Picture::Missing,
			Some(_) => Picture::Loading { size: None },
			None => {
				self.assets.insert(src.to_owned(), Asset::Requested);
				self.requests.push(src.to_owned());
				Picture::Loading { size: None }
			},
		}
	}
}

/// An IME composition shown at the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Preedit {
	/// The marked text.
	text: String,
}

/// The editorial Markdown editor of one file block (see the module docs).
pub struct MarkdownEditor {
	/// The host's block id.
	id:            u64,
	/// `div.mde`.
	root:          NodeId,
	/// `div.mde-col`.
	col:           NodeId,
	/// Top spacer.
	top:           NodeId,
	/// Bottom spacer.
	bottom:        NodeId,
	/// `div.mde-over`.
	over:          NodeId,
	/// What the overlay painter draws.
	overlay:       Rc<RefCell<Overlay>>,
	/// The document as chunks.
	chunks:        Chunks,
	/// The DOM of mounted chunks, by chunk key.
	doms:          FxHashMap<u64, Dom>,
	/// Chunks mounted, in order (indices into `chunks.list`).
	mounted:       Range<usize>,
	/// The document version shown (`None`: never shown).
	version:       Option<u64>,
	/// The selection (document offsets).
	sel:           Selection,
	/// Marks the next typed text takes (collapsed ⌘B/⌘I).
	pending:       Pending,
	/// The x vertical motion aims for (viewport px).
	goal:          Option<f32>,
	/// Whether edits are allowed (phase 1c shows the document read-only).
	editable:      bool,
	/// When the caret blink phase started.
	epoch:         f64,
	/// The host's caret style ([`MarkdownEditor::set_cursor`]).
	cursor:        CursorStyle,
	/// Where the caret shows mid-glide and the boxes its effects run
	/// between (column px).
	travel:        caret::Motion,
	/// The selection head when `travel` was last fed: the caret's box
	/// changing under the same head is a re-layout, which jumps.
	travel_head:   Option<usize>,
	/// The IME composition.
	preedit:       Option<Preedit>,
	/// Block selection: selected units' document ranges.
	picked:        Vec<Range<usize>>,
	/// The unit under the last context-menu press (the menu's Copy takes it
	/// when nothing is selected).
	menu_unit:     Option<Range<usize>>,
	/// The mermaid source of the diagram under the last context-menu press
	/// (Copy Image, Copy Mermaid Source).
	menu_diagram:  Option<String>,
	/// Hooks' shared state.
	shared:        Rc<RefCell<Shared>>,
	/// Inline code views (fence bodies).
	codes:         Vec<InlineCode>,
	/// The next inline code slot.
	next_slot:     u32,
	/// The scroll anchor: (chunk key, px into it) at the viewport's top.
	anchor:        Option<(u64, f64)>,
	/// The viewport's size, as last laid out.
	size:          [f32; 2],
	/// Menus, popovers, handles.
	menus:         Menus,
	/// The window's waker (decodes).
	waker:         Waker,
	/// Needs a window update / overlay refresh on the next tick.
	dirty:         bool,
	/// The mode toggle's cross-fade started here.
	fade:          Option<f64>,
	/// Chunks rebuilt so far (tests and perf reports).
	rebuilt:       u64,
	/// Code blocks built but not yet given a view.
	fresh_codes:   Vec<FreshCode>,
	/// A pointer drag in progress.
	drag:          Option<input::Drag>,
	/// The pointer's y while a drag holds it (auto-scroll near edges).
	autoscroll:    Option<f32>,
	/// The composition's inline element while composing.
	preedit_el:    Option<NodeId>,
	/// Where the composition started (its chunk rebuilds after it).
	preedit_chunk: Option<usize>,
	/// The empty block of an empty document.
	empty:         Option<NodeId>,
	/// The git changes against the host's bases (margin marks).
	git:           crate::code::git::Changes,
	/// The status summary ([`Self::summary`]).
	summary:       String,
	/// What the summary was made for: (selection, blocks picked, version).
	summary_of:    Option<(Selection, usize, Option<u64>)>,
}

impl MarkdownEditor {
	/// Mounts the editor of block `id` into `parent`; `waker` wakes the
	/// window when an image decode lands.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: Waker) -> Self {
		let r = ui!(ui, parent =>
			<div class="mde" aria-label="Document" spellcheck="false">
				<div ref=col class="mde-col md">
					<div ref=top class="mde-pad" aria-hidden="true"/>
					<div ref=bottom class="mde-pad" aria-hidden="true"/>
					<div ref=over class="mde-over" aria-hidden="true"/>
				</div>
			</div>
		);
		ui.set_edit_context(r.root, Some(EditContext { multiline: true, read_only: true }));
		let overlay = Rc::new(RefCell::new(Overlay::default()));
		ui.set_painter(r.over, Some(overlay::painter(Rc::clone(&overlay))));
		input::wire(ui, r.root, id);
		let menus = Menus::mount(ui, r.col, id);
		Self {
			id,
			root: r.root,
			col: r.col,
			top: r.top,
			bottom: r.bottom,
			over: r.over,
			overlay,
			chunks: Chunks::new(String::new(), "\n"),
			doms: FxHashMap::default(),
			mounted: 0..0,
			version: None,
			sel: Selection::caret(0),
			pending: Pending::default(),
			goal: None,
			editable: false,
			epoch: 0.0,
			cursor: CursorStyle::PLAIN,
			travel: caret::Motion::default(),
			travel_head: None,
			preedit: None,
			picked: Vec::new(),
			menu_unit: None,
			menu_diagram: None,
			shared: Rc::new(RefCell::new(Shared::default())),
			codes: Vec::new(),
			next_slot: 1,
			anchor: None,
			size: [0.0, 0.0],
			menus,
			waker,
			dirty: true,
			fade: None,
			rebuilt: 0,
			fresh_codes: Vec::new(),
			drag: None,
			autoscroll: None,
			preedit_el: None,
			preedit_chunk: None,
			empty: None,
			summary: String::new(),
			summary_of: None,
			git: crate::code::git::Changes::default(),
		}
	}

	/// Sets the stored versions the margin's change marks compare against
	/// (see [`CodeView::set_git_bases`]); `None` removes the marks.
	pub fn set_git_bases<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		bases: Option<crate::code::git::Bases>,
	) {
		self.git.set_bases(bases);
		overlay::update_marks(self, ui, &doc.text);
	}

	/// The git changes (baseline, hunks).
	pub const fn changes(&self) -> &crate::code::git::Changes {
		&self.git
	}

	/// Moves the caret to the next git change's first line (`back`: the
	/// previous one's), wrapping; false without changes.
	pub fn step_change<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		back: bool,
	) -> bool {
		let line = doc.text.byte_to_line(self.sel.head);
		let Some(target) =
			crate::code::git::step(self.git.hunks(), line, doc.text.len_lines() - 1, back)
		else {
			return false;
		};
		self.goto(ui, doc, doc.text.line_to_byte(target));
		true
	}

	/// The root element (focus, measurement).
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The selection (document offsets).
	pub const fn selection(&self) -> Selection {
		self.sel
	}

	/// Chunks whose DOM was rebuilt so far (perf checks: a keystroke
	/// rebuilds one).
	pub const fn rebuilt(&self) -> u64 {
		self.rebuilt
	}

	/// Whether edits are allowed.
	pub const fn editable(&self) -> bool {
		self.editable
	}

	/// Allows or refuses edits (read-only documents, phase 1c); task boxes
	/// become toggles and the caret shows while editable.
	pub fn set_editable<A: EditorHost>(&mut self, ui: &mut Ui<A>, editable: bool) {
		if self.editable == editable {
			return;
		}
		self.editable = editable;
		ui.set_edit_context(self.root, Some(EditContext { multiline: true, read_only: !editable }));
		ui.toggle_class(self.root, "editable", editable);
		// Task boxes change between read-only checkboxes and toggles: the
		// mounted chunks rebuild on the next tick.
		for c in &mut self.chunks.list {
			c.stale = true;
		}
		self.dirty = true;
	}

	/// Sets the host's caret style: the caret's shape, blink, glide and the
	/// trails and pulses it leaves (focused, motion not reduced), here and
	/// in the inline code views.
	pub fn set_cursor<A: 'static>(&mut self, ui: &mut Ui<A>, style: CursorStyle) {
		if style == self.cursor {
			return;
		}
		self.cursor = style;
		self.overlay.borrow_mut().shape = style.shape;
		for code in &mut self.codes {
			code.view.set_cursor(ui, style);
		}
		// The caret's cell (a block's width) is measured anew on the next
		// tick.
		self.dirty = true;
		ui.mark_paint(self.over);
		let now = ui.now;
		ui.wake_at(now);
	}

	/// Turns input methods (IME) on or off here and in the inline code
	/// views ([`stencil_ui::Document::set_ime`]).
	pub fn set_ime<A: 'static>(&self, ui: &mut Ui<A>, on: bool) {
		ui.set_ime(self.root, on);
		for code in &self.codes {
			ui.set_ime(code.view.root(), on);
		}
	}

	/// Shows `doc`: replays its changes since the version last shown
	/// (re-chunking, re-parsing and rebuilding only what they touched),
	/// maps the selection through edits made elsewhere, and lays out.
	pub fn show<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		if self.version == Some(doc.version) {
			return;
		}
		let _span = tracing::trace_span!("md_show", version = doc.version).entered();
		let eol = doc.meta.stored.newline.as_str();
		self.chunks.style.eol = eol;
		match self.version.map(|v| doc.since(v)) {
			Some(Since::Current) => {},
			Some(Since::Changes(changes)) => {
				for (_, change) in changes {
					match change {
						Change::Edit(cs, _) => {
							self.sel = Selection::new(
								cs.map(self.sel.anchor, Bias::After),
								cs.map(self.sel.head, Bias::After),
							);
							for code in &mut self.codes {
								code.body = cs.map(code.body.start, Bias::After)
									..cs.map(code.body.end, Bias::Before);
							}
							let code_only = self.inside_code(cs);
							let (replaced, defs) = self.chunks.apply(cs);
							self.replaced(ui, replaced, defs, code_only);
						},
						Change::Append { at, len, .. } => {
							let text = doc.text.text(*at..at + len);
							let (replaced, defs) = self.chunks.append(&text);
							self.replaced(ui, replaced, defs, false);
						},
						Change::Reset => self.reset(ui, doc),
					}
				}
			},
			Some(Since::Lost) | None => self.reset(ui, doc),
		}
		if self.version.is_none() {
			// A fresh view's caret is the first caret stop, never inside
			// the syntax before it.
			self.sel = Selection::caret(self.snap(0));
		}
		self.version = Some(doc.version);
		let len = self.chunks.src.len();
		self.sel = Selection::new(self.sel.anchor.min(len), self.sel.head.min(len));
		self.picked.retain(|r| r.end <= len);
		self.refresh(ui, doc);
		for code in &mut self.codes {
			if code.attached {
				code.view.set_range(ui, doc, code.body.clone());
				code.view.show(ui, doc);
			}
		}
	}

	/// Replaces the whole shown text (a reset, or a view that fell behind
	/// the change log).
	fn reset<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		for (_, dom) in self.doms.drain() {
			ui.remove(dom.section);
		}
		self.park_codes(ui);
		self.mounted = 0..0;
		self
			.chunks
			.set_text(doc.text.text(0..doc.text.len()).into_owned());
		self.anchor = None;
	}

	/// Whether every edit of `cs` lies inside one mounted code block's body
	/// (the inline code view shows it; no rebuild needed if the parse keeps
	/// its shape).
	fn inside_code(&self, cs: &stencil_textbuf::ChangeSet) -> bool {
		cs.edits().iter().all(|e| {
			self
				.codes
				.iter()
				.any(|c| c.attached && c.body.start <= e.range.start && e.range.end <= c.body.end)
				&& !e.text.contains("```")
				&& !e.text.contains("~~~")
		})
	}

	/// Moves the caret (a collapsed selection) to `offset` and brings it
	/// into view (⌃G, a find match, a link to a heading).
	pub fn goto<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, offset: usize) {
		self.show(ui, doc);
		let at = self.snap(offset.min(self.chunks.src.len()));
		self.set_selection(ui, Selection::caret(at));
		self.reveal(ui, doc, at, true);
	}

	/// Scrolls to the heading with slug `slug` (a `#slug` link); false when
	/// the document has none.
	pub fn goto_anchor<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		slug: &str,
	) -> bool {
		self.show(ui, doc);
		let Some(at) = view::find_heading(&self.chunks, slug) else {
			return false;
		};
		let at = self.snap(at);
		self.set_selection(ui, Selection::caret(at));
		self.reveal_top(ui, doc, at);
		true
	}

	/// Gives the editor keyboard focus.
	pub fn focus<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if ui.focused() != Some(self.root) && !self.codes.iter().any(|c| c.view.focused(ui)) {
			ui.focus(self.root);
		}
		self.epoch = ui.now;
	}

	/// Takes the selection over from the other mode (source offsets,
	/// snapped off hidden syntax).
	pub fn take_selection(&mut self, sel: Selection) {
		let len = self.chunks.src.len();
		self.sel = Selection::new(self.snap(sel.anchor.min(len)), self.snap(sel.head.min(len)));
		self.dirty = true;
	}

	/// Where the view stands for the mode toggle (⌘E): the caret when it is
	/// on screen, else the top visible block.
	pub fn anchor<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> Anchor {
		let top = ui.rect(self.root).y;
		if let Some(rect) = self.caret_rect(ui, self.sel.head)
			&& rect.y >= top
			&& rect.y + rect.h <= top + self.size[1]
		{
			return Anchor { offset: self.sel.head, y: rect.y - top };
		}
		let (offset, y) = self.top_block(ui);
		Anchor { offset, y }
	}

	/// Scrolls so `anchor.offset` sits `anchor.y` below the viewport's top
	/// (±0 px for a caret that has a position on screen), with the
	/// toggle's 150 ms cross-fade (instant under reduced motion).
	pub fn set_anchor<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, anchor: Anchor) {
		self.show(ui, doc);
		let at = self.snap(anchor.offset.min(self.chunks.src.len()));
		if self.sel.is_empty() {
			self.sel = Selection::caret(at);
		}
		self.place(ui, doc, at, anchor.y);
		if !ui.reduced_motion {
			ui.remove_class(self.root, "mde-enter");
			ui.add_class(self.root, "mde-enter");
			self.fade = Some(ui.now);
		}
		self.dirty = true;
	}

	/// The status summary: the block the caret is in and its position
	/// (`Heading 2 · Ln 12, Col 4`), what a selection spans, or how many
	/// blocks are picked. Kept current as the selection and the document
	/// change.
	pub fn summary(&self) -> &str {
		&self.summary
	}

	/// Remakes the summary when the selection, the picked blocks or the
	/// document changed since it was made.
	fn note_summary(&mut self) {
		let of = (self.sel, self.picked.len(), self.version);
		if self.summary_of == Some(of) {
			return;
		}
		self.summary_of = Some(of);
		self.summary.clear();
		let n = self.picked.len();
		if n > 0 {
			let _ = write!(self.summary, "{n} block{} selected", if n == 1 { "" } else { "s" });
			return;
		}
		let at = self.sel.head.min(self.chunks.src.len());
		let kind = self.block_name(at);
		let src = &self.chunks.src;
		if self.sel.is_empty() {
			let line = src.as_bytes()[..at].split(|&b| b == b'\n').count();
			let line_start = src[..at].rfind('\n').map_or(0, |k| k + 1);
			let col = src[line_start..at].chars().count() + 1;
			let _ = write!(self.summary, "{kind} · Ln {line}, Col {col}");
		} else {
			let r = self.sel.range();
			let n = src[r.start.min(src.len())..r.end.min(src.len())]
				.chars()
				.count();
			let _ = write!(self.summary, "{kind} · {n} selected");
		}
	}

	/// The inline code view of `slot` (the host resolves slots ≥ 1 here).
	pub fn code_mut(&mut self, slot: u32) -> Option<&mut CodeView> {
		self
			.codes
			.iter_mut()
			.find(|c| c.slot == slot)
			.map(|c| &mut c.view)
	}

	/// The caret left inline code view `slot` (↑ on its first row, ↓ on its
	/// last, ⌘⏎, Esc): the editor takes it back before or after the block.
	pub fn code_exit<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		slot: u32,
		exit: Exit,
	) {
		let Some(code) = self.codes.iter().find(|c| c.slot == slot) else {
			return;
		};
		let body = code.body.clone();
		self.show(ui, doc);
		let at = match exit {
			Exit::Up => self.stop_before(body.start),
			Exit::Down | Exit::Leave => self.stop_after(body.end),
			Exit::Escape => None,
		};
		ui.focus(self.root);
		self.epoch = ui.now;
		match (exit, at) {
			(Exit::Escape, _) => {
				// Esc selects the code block (block selection).
				self.pick_at(ui, body.start);
			},
			(_, Some(at)) => self.set_selection(ui, Selection::caret(at)),
			(Exit::Up | Exit::Down | Exit::Leave, None) => {
				// Nothing before or after the block: the caret stays at its
				// edge, in the editor.
				let at = if exit == Exit::Up {
					body.start
				} else {
					body.end
				};
				self.set_selection(ui, Selection::caret(at));
			},
		}
		self.refresh(ui, doc);
	}

	/// The host's answer to [`EditorHost::asset`]: the bytes of image
	/// `path` (as written in the document), or why there are none. Decoding
	/// runs off the UI thread; the image shows once ready ([`Self::tick`]).
	pub fn asset<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		path: &str,
		bytes: Result<Arc<[u8]>, String>,
	) {
		let mut shared = self.shared.borrow_mut();
		let state = match bytes {
			Ok(bytes) => {
				let name = path.to_owned();
				Asset::Decoding(work::spawn(
					DecodeTask { bytes, name, done: false },
					Arc::clone(&self.waker),
				))
			},
			Err(_) => Asset::Missing,
		};
		let missing = matches!(state, Asset::Missing);
		shared.assets.insert(path.to_owned(), state);
		drop(shared);
		if missing {
			self.refresh_images(ui);
		}
	}

	/// Inserts an image link to `path` (relative to the document) at the
	/// caret: the host's answer to a pasted or picked image
	/// ([`EditorHost::paste_image`], [`EditorHost::pick_image`]).
	pub fn insert_image<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		path: &str,
	) -> Option<Transaction> {
		input::insert_image(self, ui, doc, path)
	}

	/// Frees the uploaded images (the host calls it before dropping the
	/// view).
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for (_, asset) in self.shared.borrow_mut().assets.drain() {
			if let Asset::Ready(key, _) = asset {
				ui.remove_image(key);
			}
		}
	}

	/// Per frame: lands decoded images, blinks the caret, keeps the mounted
	/// window, the measured heights and the scroll anchor current, ticks
	/// inline code views. Returns whether more frames are needed.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, now: f64) -> bool {
		let _span = tracing::trace_span!("md_tick").entered();
		let mut more = self.land_images(ui);
		if let Some(t) = self.fade
			&& now - t > 150.0
		{
			ui.remove_class(self.root, "mde-enter");
			self.fade = None;
		}
		more |= self.fade.is_some();
		more |= self.autoscroll(ui, doc);
		// A PiP morph lays the pane out once at its final size: no window
		// updates or measuring until it lands.
		let moving = ui.closest(self.root, ".pip-moving").is_some();
		if !moving {
			let [w, h] = ui.box_size(self.root);
			if [w, h] != self.size {
				self.size = [w, h];
				self.dirty = true;
			}
			if self.version != Some(doc.version) {
				self.show(ui, doc);
			} else if self.dirty {
				self.refresh(ui, doc);
			}
		}
		let pull = self.git.pull(doc, now);
		if let Some(at) = pull.wake_at {
			ui.wake_at(at);
		}
		if pull.landed {
			overlay::update_marks(self, ui, &doc.text);
		}
		more |= self.blink(ui, now);
		more |= overlay::step_caret(self, ui, now);
		let window = ui.focused().is_some();
		for code in &mut self.codes {
			if code.attached {
				more |= code.view.tick(ui, doc, now, window);
			}
		}
		more |= self.menus.tick(ui, now);
		self.note_summary();
		more
	}

	/// Mounts and measures the window, keeps the anchor, refreshes the
	/// overlay.
	fn refresh<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.dirty = false;
		self.update_window(ui, doc);
		overlay::update(self, ui);
		// Hunks below an edit shift with it until the next diff lands.
		self.git.follow(doc);
		overlay::update_marks(self, ui, &doc.text);
	}

	/// Scrolls while a drag holds the pointer past the viewport's edge;
	/// true while it does.
	fn autoscroll<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) -> bool {
		let Some(y) = self.autoscroll else {
			return false;
		};
		let view = ui.rect(self.root);
		let over = if y < view.y {
			y - view.y
		} else if y > view.y + view.h {
			y - view.y - view.h
		} else {
			0.0
		};
		if over == 0.0 {
			return false;
		}
		let now = ui.node(self.root).scroll;
		ui.set_scroll(self.root, now[0], (now[1] + over * AUTOSCROLL).max(0.0));
		self.update_window(ui, doc);
		true
	}

	/// The text node and byte of the caret, when text draws it.
	fn caret_text<A: 'static>(&self, ui: &Ui<A>) -> Option<(NodeId, usize)> {
		self.text_node_at(ui, self.sel.head)
	}

	/// Marks the chunk holding `at` for a rebuild (its DOM was altered
	/// in place: a composition).
	fn restale(&mut self, at: usize) {
		if self.chunks.list.is_empty() {
			return;
		}
		let i = self.chunks.index_of(at.min(self.chunks.src.len()));
		self.chunks.list[i].stale = true;
		self.dirty = true;
	}

	/// Blinks the caret, switching or fading as the caret style says; true
	/// while it blinks.
	fn blink<A: 'static>(&self, ui: &mut Ui<A>, now: f64) -> bool {
		let focused = ui.focused() == Some(self.root);
		let blinking = focused
			&& self.editable
			&& self.sel.is_empty()
			&& self.picked.is_empty()
			&& !ui.reduced_motion
			&& self.cursor.blink;
		let (hidden, _) = crate::cursor::blink(self.cursor, blinking, self.epoch, now);
		let mut o = self.overlay.borrow_mut();
		let hollow = !focused;
		if o.blink != hidden || o.hollow != hollow {
			o.blink = hidden;
			o.hollow = hollow;
			drop(o);
			ui.mark_paint(self.over);
		}
		blinking
	}

	/// Lands finished image decodes; true while some are still decoding.
	fn land_images<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut landed = false;
		let mut busy = false;
		{
			let mut shared = self.shared.borrow_mut();
			for asset in shared.assets.values_mut() {
				let Asset::Decoding(handle) = asset else {
					continue;
				};
				let mut out = None;
				let done = handle.drain(|d| out = Some(d));
				match out {
					Some(Ok(Decoded::Raster(bitmap, size))) => {
						let key = ui.add_image(stencil_ui::gfx::ImageData {
							width:  bitmap.width,
							height: bitmap.height,
							format: stencil_ui::gfx::ImageFormat::Rgba8Premul,
							bytes:  bytemuck::allocation::cast_vec(bitmap.pixels),
						});
						*asset = Asset::Ready(key, size);
						landed = true;
					},
					Some(Ok(Decoded::Vector(svg))) => {
						*asset = Asset::Vector(svg);
						landed = true;
					},
					Some(Err(e)) => {
						tracing::warn!(error = %e, "cannot decode a Markdown image");
						*asset = Asset::Missing;
						landed = true;
					},
					None if done => {
						*asset = Asset::Missing;
						landed = true;
					},
					None => busy = true,
				}
			}
		}
		if landed {
			self.refresh_images(ui);
		}
		#[cfg(target_arch = "wasm32")]
		if busy {
			work::drive(ui);
		}
		busy
	}

	/// Shows images whose state changed in every mounted chunk.
	fn refresh_images<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let hooks = view::hooks::<A>(self.id, &self.shared, self.editable);
		for dom in self.doms.values_mut() {
			dom.images.refresh(ui, &hooks);
		}
		self.dirty = true;
	}

	/// Sets the selection, restarting the blink and closing what a caret
	/// move closes.
	fn set_selection<A: EditorHost>(&mut self, ui: &mut Ui<A>, sel: Selection) {
		let len = self.chunks.src.len();
		let sel =
			Selection { anchor: sel.anchor.min(len), head: sel.head.min(len), goal: sel.goal };
		if sel.head != self.sel.head {
			self.pending = Pending::default();
		}
		self.sel = sel;
		self.picked.clear();
		self.epoch = ui.now;
		overlay::update(self, ui);
	}

	/// The block name for the status summary.
	fn block_name(&mut self, at: usize) -> &'static str {
		if self.chunks.list.is_empty() {
			return "Text";
		}
		let i = self.chunks.index_of(at);
		let map = self.chunks.map(i);
		let base = self.chunks.list[i].start;
		let src = &self.chunks.src[self.chunks.list[i].range()];
		let ctx = ops::Ctx {
			src,
			map: &map,
			base,
			len: self.chunks.src.len(),
			style: &self.chunks.style,
			defs: &self.chunks.defs,
		};
		let Some(b) = ctx
			.local(at)
			.and_then(|l| ctx.leaf_at(l).or_else(|| ops::hollow_at(&ctx, l)))
		else {
			return "Text";
		};
		view::kind_name(&ctx, b)
	}

	/// The caret stop at or after `at` (hidden syntax snaps right).
	fn snap(&mut self, at: usize) -> usize {
		if self.chunks.list.is_empty() {
			return 0;
		}
		let i = self.chunks.index_of(at);
		let map = self.chunks.map(i);
		let base = self.chunks.list[i].start;
		let src = &self.chunks.src[self.chunks.list[i].range()];
		let ctx = ops::Ctx {
			src,
			map: &map,
			base,
			len: self.chunks.src.len(),
			style: &self.chunks.style,
			defs: &self.chunks.defs,
		};
		let Some(local) = ctx.local(at) else {
			return at;
		};
		if ops::is_empty_stop(&ctx, local) {
			return at;
		}
		if ctx.leaf_at(local).is_some() {
			return u32::try_from(local)
				.ok()
				.and_then(|l| map.locate(src, l))
				.map_or(at, |p| base + map.offset(p) as usize);
		}
		// Between blocks (a blank line, a fence's syntax): the next block's
		// first stop, else the previous one's last; never a place with no
		// caret to draw.
		self
			.stop_after(at)
			.or_else(|| self.stop_before(at))
			.unwrap_or(at)
	}

	/// The last caret stop before document offset `at`.
	fn stop_before(&mut self, at: usize) -> Option<usize> {
		self.stop_beside(at, false)
	}

	/// The first caret stop after document offset `at`.
	fn stop_after(&mut self, at: usize) -> Option<usize> {
		self.stop_beside(at, true)
	}

	/// The caret stop after (`right`) or before document offset `at`: found
	/// in the chunks around it parsed together, widened that way past
	/// chunks without stops (link reference definitions).
	fn stop_beside(&mut self, at: usize, right: bool) -> Option<usize> {
		let n = self.chunks.list.len();
		let i = self.chunks.index_of(at);
		let (mut lo, mut hi) = (i.saturating_sub(1), (i + 2).min(n));
		loop {
			let end = self.chunks.span(lo..hi).end;
			let (base, map) = self.chunks.region(lo..hi);
			let ctx = ops::Ctx {
				src: &self.chunks.src[base..end],
				map: &map,
				base,
				len: self.chunks.src.len(),
				style: &self.chunks.style,
				defs: &self.chunks.defs,
			};
			let unit = ops::block::Unit::Char;
			let found = if right {
				ops::nav::right(&ctx, at - base, unit)
			} else {
				ops::nav::left(&ctx, at - base, unit)
			};
			if let Some(l) = found {
				return Some(l + base);
			}
			if right && hi < n {
				hi = (hi + 2).min(n);
			} else if !right && lo > 0 {
				lo = lo.saturating_sub(2);
			} else {
				return None;
			}
		}
	}
}

/// Decodes an image asset on a worker; only rasters are scaled down.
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
