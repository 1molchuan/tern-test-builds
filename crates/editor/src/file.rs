//! The file view: one file block's body (`.ed`).
//!
//! It hosts whichever view
//! shows its file — the code view for text and source, the hex view for
//! binaries, the image view, the editorial Markdown editor — under a slim
//! toolbar, with the block's bars, chips and cards.
//!
//! DOM: `<div class="ed" data-kind data-mode>` holding `.ed-bar`
//! (`role=toolbar`: back and forward through the files the block showed,
//! hidden until there is history; the location, `nav.ed-loc`: the folders
//! as crumbs separated by chevrons, giving way in the middle, and the
//! strong name that never does, with the dirty dot — a click on a crumb asks
//! the host to browse beside it ([`EditorHost::crumb`]), a secondary press on
//! a folder crumb for that folder's menu, anywhere else on the bar for the
//! block's ([`bar_press`]); the location field,
//! an `input` while editing (⌘L, ⌃G); the chips; a spacer; the view's own
//! tools slot; the facts; the mode control and its folded toggle; `⋯`),
//! `.ed-bars` (the conflict or
//! deleted bar), `.ed-body` (the view, or a card: loading skeleton,
//! failure, metadata) and `.ed-prog` (the load hairline).
//!
//! The toolbar's controls follow one spec per kind and mode ([`Chrome`]),
//! applied whenever the view shows, changes kind or changes mode: nothing
//! of a previous file's controls survives a switch. On a narrow block the
//! toolbar gives way in steps ([`fit`]): the facts, then back/forward, then
//! the mode control folds into one toggle; the mode control and `⋯` stay.
//!
//! The app owns everything the view shows about the file's life
//! ([`Status`]: loading, failures, disk conflicts, read-only reasons,
//! history) and pushes it with [`FileView::status`]; the view renders only
//! what changed. Buttons the app must carry out come back as
//! [`FileAction`]s through [`EditorHost::action`]; mode switches through
//! [`EditorHost::mode`], the crumbs through [`EditorHost::crumb`], the
//! location field through [`stencil_code::CodeHost::open`].

mod disk;
mod fit;
mod merge;

use std::{path::Path, sync::Arc};

use stencil_code::{
	Anchor, CodeView, Document, Kind, Layout as CodeLayout, MenuContext, Mode, OpenTarget, WrapMode,
	git,
};
use stencil_icons::Icon;
use stencil_kit::{
	Breadcrumb, Breadcrumbs, Chip, ChipTone, IconButton, Kbds, Segmented, SegmentedHandle, Toolbar,
	caret::CursorStyle, cell::CellAdjust,
};
use stencil_textbuf::Rope;
use stencil_thread::Wake;
use stencil_ui::{
	Component, Event, EventKind, Key, Keymap, NodeId, PointerButton, Ui,
	css::{Length, Property as P},
	ui,
};
use stencil_webview::WebDocument as _;

use crate::{
	FileAction,
	compare::CompareView,
	docx::DocxView,
	hex::HexView,
	host::{Crumb, EditorHost, EditorMut, MenuEntry, encoding_entries, line_ending_entries},
	media::{self, ExternalView, ImageView, Media, MediaView, ModelView, Shown},
};

/// How long a load may take before the skeleton shows (ms): quick loads
/// never flash it.
const SKELETON_MS: f64 = 50.0;
/// How long the "Updated from disk" chip stays (ms) before it fades.
const UPDATED_MS: f64 = 2_000.0;
/// How long SVG source edits rest before the preview beside them redraws
/// (ms).
const SVG_REDRAW_MS: f64 = 150.0;
/// Markdown source reads as prose: a taller line than code.
const PROSE_LINE_HEIGHT: f32 = 1.55;

/// What the host's settings say about text views ([`FileView::set_prefs`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prefs {
	/// The shared text size (CSS px; the terminal's).
	pub font:         u16,
	/// The code view's row height as a multiple of `font` (the terminal's
	/// row, so terminals and files read alike); Markdown source keeps the
	/// prose line height.
	pub line_height:  f32,
	/// The code view's cells' width over the face's advance (the
	/// terminal's Cell width, so terminals and files share a grid).
	pub cell_width:   CellAdjust,
	/// Soft wrap for this block's kind (code or prose).
	pub wrap:         bool,
	/// Line numbers in the gutter.
	pub line_numbers: bool,
	/// How carets look and move in the code view and the Markdown editor
	/// (shape, blink, glide, trails and pulses).
	pub cursor:       CursorStyle,
	/// Input methods (IME) compose in the code view and the Markdown
	/// editor; off, keys type what the keyboard layout has on them.
	pub ime:          bool,
}

/// The phone's parts of the toolbar ([`FileView::set_touch`]): there the
/// toolbar floats at the foot as one pill, its Find leading and Edit (or
/// Save, with auto-save off) the white pill at its end.
#[derive(Clone, Copy, Debug)]
struct TouchParts {
	/// `.ed-ph-find`: opens the find bar.
	find:  NodeId,
	/// `.ed-ph-save`: saves (unsaved text, auto-save off).
	save:  NodeId,
	/// `.ed-ph-edit`: puts the caret in the text and raises the keyboard.
	edit:  NodeId,
	/// `.ed-ph-info`: the model's facts sheet ([`FileAction::Info`]).
	info:  NodeId,
	/// `.ed-ph-share`: the picture to the system's share sheet
	/// ([`FileAction::Share`]).
	share: NodeId,
}

/// A save that failed, shown inline with its fix ([`Status::save_failed`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveFailed {
	/// The system's message.
	pub message:        String,
	/// The folder to save into is missing (the fix is Create folders).
	pub missing_parent: bool,
}

/// Where a file's load stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Load {
	/// Asked for; nothing arrived yet.
	#[default]
	Opening,
	/// Arriving: `done` of `total` bytes.
	Loading {
		/// Bytes received.
		done:  u64,
		/// The file's size.
		total: u64,
	},
	/// All of it arrived.
	Ready,
	/// It could not be read.
	Failed(Failure),
}

/// Why a file could not be shown, with the one action that fixes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
	/// What went wrong.
	pub kind:   FailureKind,
	/// The system's own message (mono in the card).
	pub detail: String,
}

/// The kinds of [`Failure`] the error card knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
	/// No such file (a new file opens a buffer instead; this is a missing
	/// file the block showed before).
	NotFound,
	/// No permission to read it.
	Denied,
	/// The path names a directory.
	IsDirectory,
	/// Larger than any view shows (bytes).
	TooLarge(u64),
	/// An image format no decoder here reads.
	Unsupported,
	/// Its host is unreachable.
	Disconnected,
	/// Anything else (I/O errors).
	Other,
}

/// The bar under the toolbar, when the disk disagrees with the buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bar {
	/// None.
	#[default]
	None,
	/// Changed on disk while the buffer has unsaved edits.
	Conflict,
	/// Deleted on disk (`dirty`: the buffer keeps unsaved text).
	Deleted {
		/// The buffer has unsaved text Save would recreate.
		dirty: bool,
	},
}

/// Where a text view stands, in source offsets.
///
/// Offsets hold across Rendered ↔ Source and across windows: its primary
/// selection, and the scroll anchor, an offset shown `y` px below the
/// viewport's top (the caret when it is on screen, else the top of the first
/// visible line or block). [`FileView::position`] reads it,
/// [`FileView::restore`] puts the view back there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
	/// The primary selection (`anchor == head`: a caret).
	pub selection: stencil_textbuf::Selection,
	/// The scroll anchor's source offset.
	pub top:       usize,
	/// Its distance below the viewport's top, px.
	pub y:         f32,
}

/// Everything the app knows about a block's file that the view shows
/// ([`FileView::status`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
	/// The file's path (the location's tooltip, the location field).
	pub path:        String,
	/// The folders the location names before the file's name, outermost
	/// first, each a crumb ([`EditorHost::crumb`]): where they start is the
	/// app's choice (Tern: below the file's checkout, else from `~` or the
	/// root).
	pub crumbs:      Vec<String>,
	/// The load.
	pub load:        Load,
	/// The disk bar.
	pub bar:         Bar,
	/// The path did not exist: the first save creates it.
	pub new_file:    bool,
	/// Why the file can't be edited (`None`: it can).
	pub read_only:   Option<String>,
	/// Unsaved text restored after a quit.
	pub restored:    bool,
	/// Reloaded from disk just now (the quiet chip; the app clears it).
	pub updated:     bool,
	/// The text was decoded with this fallback encoding's name.
	pub fallback:    Option<String>,
	/// Why some features are off for a large file.
	pub large:       Option<String>,
	/// There are files to go back to.
	pub back:        bool,
	/// There are files to go forward to.
	pub forward:     bool,
	/// The file's size (bytes; metadata cards).
	pub size:        Option<u64>,
	/// When it was last modified (the app's own wording; metadata cards).
	pub modified:    Option<String>,
	/// It is the tab's preview block (italic name).
	pub preview:     bool,
	/// The buffer differs from the file on disk (the location's dot).
	pub dirty:       bool,
	/// A save has run longer than a moment (the dirty dot turns into a
	/// ring).
	pub saving:      bool,
	/// The last save failed.
	pub save_failed: Option<SaveFailed>,
	/// A note: `path` is its title, it has no directory, and its `⋯` menu
	/// offers Save As… and Copy as Markdown.
	pub note:        bool,
	/// The host saves edits by itself (auto-save): a finger's toolbar
	/// offers Save only without it.
	pub auto_save:   bool,
}

/// A file block's view (see the module docs).
pub struct FileView {
	/// Block id (the host's key).
	id:             u64,
	/// `.ed`.
	root:           NodeId,
	/// `.ed-bar`.
	bar:            NodeId,
	/// Back button.
	back:           NodeId,
	/// Forward button.
	forward:        NodeId,
	/// `nav.ed-loc`: the location as crumbs.
	loc:            NodeId,
	/// `.ed-trail`: the folder crumbs (`.ed-step`s, [`fit::Parts::steps`])
	/// and the `…` standing in for those the room leaves out
	/// ([`fit::shorten`]).
	trail:          NodeId,
	/// The folder crumbs' buttons, outermost first.
	crumbs:         Vec<NodeId>,
	/// `button.ed-crumb.ed-loc-name`: the file's own crumb.
	loc_name:       NodeId,
	/// `.ed-dirty`: the unsaved dot (a ring while saving).
	loc_dot:        NodeId,
	/// `input.ed-loc-in`: the location being edited.
	loc_in:         NodeId,
	/// `.ed-chips`.
	chips:          NodeId,
	/// `.ed-chip.git`: the git baseline and change count.
	git_chip:       NodeId,
	/// The pill's ‹ › hunk steppers beside the git chip (a phone).
	git_steps:      NodeId,
	/// The git bases, for the text views (and views mounted later).
	git:            Option<git::Bases>,
	/// What the git chip shows: baseline and change count.
	git_shown:      Option<(git::Baseline, usize)>,
	/// `.ed-tools`: the shown view's own controls (image zoom).
	tools:          NodeId,
	/// `.ed-modes`: the mode control's slot.
	modes:          NodeId,
	/// The mode control, when the kind has several shown modes.
	seg:            Option<SegmentedHandle>,
	/// `.ed-mode-t`: the mode control folded into one toggle button (a
	/// narrow block).
	mode_t:         NodeId,
	/// `.ed-facts`: the host's facts (`Ln 12, Col 4`, `1920 × 1080`).
	facts:          NodeId,
	/// How the toolbar fits its room.
	fitting:        Fitting,
	/// The toolbar spec last applied.
	chrome:         Option<Chrome>,
	/// The host's mode-toggle keys label last shown on the toolbar
	/// ([`EditorHost::mode_keys`]); a change re-applies the chrome.
	mode_keys:      String,
	/// `.ed-bars`.
	bars:           NodeId,
	/// `.ed-body`.
	body:           NodeId,
	/// `.ed-card`: loading skeleton, failure and metadata cards.
	card:           NodeId,
	/// `.ed-prog`.
	prog:           NodeId,
	/// What the file is.
	kind:           Kind,
	/// How it is shown.
	mode:           Mode,
	/// The status last shown.
	shown:          Option<Status>,
	/// When the load started (for the skeleton's delay); `None` once
	/// shown or done.
	opening:        Option<f64>,
	/// When the "Updated from disk" chip appeared, and the chip.
	updated:        Option<(f64, NodeId)>,
	/// Markdown opens rendered (the mode control lists that first).
	rendered:       bool,
	/// The host shows the file as a table too ([`Self::set_table`]).
	table:          bool,
	/// The media viewer: the image view (images; SVG in Image mode, and its
	/// live preview beside the source in Source mode), the 3D model viewer
	/// (Model mode) and the platform reader/player of PDFs, video and audio
	/// (External mode), each mounted on first need.
	media:          MediaView,
	/// The code view (text, Markdown and SVG source), mounted on first
	/// need.
	code:           Option<CodeView>,
	/// The rendered Markdown editor.
	markdown:       Option<crate::markdown::MarkdownEditor>,
	/// The hex view (binaries, "View as hex"), mounted on first need.
	hex:            Option<HexView>,
	/// The Word document view (Document mode), mounted on first need.
	docx:           Option<DocxView>,
	/// The phone's table (CSV in Table mode under a finger), mounted on
	/// first need.
	csv:            Option<crate::table::TableView>,
	/// Compare with the disk version, while open.
	compare:        Option<CompareView>,
	/// The window's waker, for the views' background work.
	waker:          Wake,
	/// The host's text settings (applied to text views as they mount).
	prefs:          Option<Prefs>,
	/// The document version the model view shows (a text model).
	model_seen:     Option<u64>,
	/// The file came as bytes, not text: a binary model offers no Text
	/// mode.
	binary:         bool,
	/// The bytes the hex view shows.
	hex_bytes:      Option<Arc<[u8]>>,
	/// The source the hex view pages.
	hex_source:     Option<Arc<dyn crate::hex::ByteSource>>,
	/// The document version the hex view shows (text viewed as hex).
	hex_seen:       Option<u64>,
	/// The document version the SVG drawing shows, and since when a newer
	/// one waits (Source mode redraws once edits rest).
	svg_seen:       Option<u64>,
	/// When the SVG source last changed without a redraw.
	svg_since:      Option<f64>,
	/// A mode switch's anchor and selection for the view shown next:
	/// source offset, its y below the viewport's top, the selection.
	pending_anchor: Option<(usize, f32, Option<stencil_textbuf::Selection>)>,
	/// A finger drives the view (a phone): the toolbar is the foot's pill
	/// ([`Self::set_touch`]).
	touch:          bool,
	/// The pill's own parts.
	touch_parts:    TouchParts,
	/// The phone's disk card ([`disk`]).
	disk_card:      disk::DiskCard,
	/// The phone's merge view, while the file holds conflicts ([`merge`]).
	merge:          Option<merge::MergeView>,
	/// The document version last scanned for conflict markers.
	merge_seen:     Option<u64>,
	/// What `HEAD` is called in the conflict cards.
	merge_head:     Option<String>,
	/// The raw conflict markers show instead of the cards
	/// ([`Self::set_raw_conflicts`]).
	raw_conflicts:  bool,
}

impl FileView {
	/// Mounts a view of block `id` showing a `kind` file in `mode` under
	/// `parent` (`rendered`: Markdown's default mode is Rendered).
	pub fn mount<A: EditorHost>(
		ui: &mut Ui<A>,
		parent: NodeId,
		id: u64,
		kind: Kind,
		mode: Mode,
		rendered: bool,
		waker: Wake,
	) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed"
				on:focusin={move |app: &mut A, _| app.activate(id)}
				on:focusout={move |app: &mut A, _| app.focus_left(id)}
				on:pointerdown={move |app: &mut A, _| app.activate(id)}>
				<div ref=bar class="ed-bar" role="toolbar" aria-label="File">
					<span ref=nav/>
					<nav ref=loc class="ed-loc" aria-label="Location">
						<span ref=trail class="ed-trail">
							<span ref=gap class="ed-step ed-gap" aria-hidden="true">"…"<i:chev-r class="ed-sep"/></span>
						</span>
						<button ref=loc_name class="ed-crumb ed-loc-name" aria-haspopup="tree" aria-expanded="false"
							on:pointerdown={|_app: &mut A, ev| ev.stop()}
							on:click={move |app: &mut A, ev| app.crumb(id, Crumb::File, ev.current)}/>
						<span ref=loc_dot class="ed-dirty" aria-hidden="true"/>
					</nav>
					<input ref=loc_in class="ed-loc-in" autocomplete="off" spellcheck="false"
						aria-label="Open a path, or :line to go to a line"
						placeholder="Path, or :line[:column]"
						on:keydown={move |app: &mut A, ev| location_key(app, id, ev)}
						on:blur={move |app: &mut A, _| close_location(app, id)}/>
					<span ref=chips class="ed-chips"/>
					<button ref=git_chip class="ed-chip git"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| step_change(app, id, false)}/>
					<span ref=spacer class="ed-sp"/>
					<span ref=tools class="ed-tools"/>
					<span ref=facts class="ed-facts"/>
					<span ref=modes class="ed-modes"/>
					<span ref=mode_t class="ed-mode-t"/>
					<span ref=menu/>
				</div>
				<div ref=bars class="ed-bars"/>
				<div ref=body class="ed-body">
					<div ref=card class="ed-card"/>
				</div>
				<div ref=prog class="ed-prog"/>
			</div>
		);
		let toolbar = Toolbar::default()
			.class("ed-bar")
			.label("File")
			.mount(ui, r.root);
		ui.insert_before(r.root, toolbar.root, Some(r.bar));
		ui.append(toolbar.lead, r.nav);
		for node in [r.loc, r.loc_in, r.chips, r.git_chip, r.spacer] {
			ui.append(toolbar.title, node);
		}
		for node in [r.tools, r.facts, r.modes, r.mode_t] {
			ui.append(toolbar.actions, node);
		}
		ui.append(toolbar.menu, r.menu);
		ui.remove(r.bar);
		let git_steps = crate::touch_git::mount_steps(ui, id, toolbar.title, r.spacer);
		let touch_parts = mount_touch_parts(ui, id, toolbar.lead, toolbar.root);
		let back = IconButton::default()
			.icon(Icon::Back)
			.label("Back")
			.mount(ui, r.nav);
		let forward = IconButton::default()
			.icon(Icon::ChevR)
			.label("Forward")
			.mount(ui, r.nav);
		for button in [back, forward] {
			ui.add_class(button, "ed-nav");
			ui.on(button, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		}
		ui.on(back, EventKind::Click, move |app: &mut A, _| {
			app.history(id, false);
		});
		ui.on(forward, EventKind::Click, move |app: &mut A, _| {
			app.history(id, true);
		});
		let more = IconButton::default()
			.icon(Icon::More)
			.label("More")
			.mount(ui, r.menu);
		ui.add_class(more, "ed-more");
		ui.set_attr(more, "aria-haspopup", "menu");
		ui.on(more, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.on(more, EventKind::Click, move |app: &mut A, ev| more_menu(app, id, ev));
		Chip::<A>::default().mount_into(ui, r.git_chip);
		ui.on_capture(toolbar.root, EventKind::PointerDown, move |app: &mut A, ev| {
			bar_press(app, id, ev);
		});
		let mut view = Self {
			id,
			root: r.root,
			bar: toolbar.root,
			back,
			forward,
			loc: r.loc,
			trail: r.trail,
			crumbs: Vec::new(),
			loc_name: r.loc_name,
			loc_dot: r.loc_dot,
			loc_in: r.loc_in,
			chips: r.chips,
			git_chip: r.git_chip,
			git_steps,
			git: None,
			git_shown: None,
			tools: r.tools,
			modes: r.modes,
			seg: None,
			mode_t: r.mode_t,
			facts: r.facts,
			fitting: Fitting {
				parts:  fit::Parts {
					bar: toolbar.root,
					back,
					loc: r.loc,
					steps: Vec::new(),
					gap: r.gap,
					facts: r.facts,
					modes: r.modes,
					toggle: r.mode_t,
					more,
				},
				widths: None,
				seen:   None,
				step:   fit::Step::Whole,
				facts:  0,
				trail:  fit::Trail::default(),
			},
			chrome: None,
			mode_keys: String::new(),
			bars: r.bars,
			body: r.body,
			card: r.card,
			prog: r.prog,
			kind,
			mode,
			shown: None,
			opening: None,
			updated: None,
			rendered,
			table: false,
			media: MediaView::new(r.body, r.tools, id).without_external_card(),
			code: None,
			markdown: None,
			hex: None,
			docx: None,
			csv: None,
			compare: None,
			waker,
			prefs: None,
			model_seen: None,
			binary: false,
			hex_bytes: None,
			hex_source: None,
			hex_seen: None,
			svg_seen: None,
			svg_since: None,
			pending_anchor: None,
			touch: false,
			touch_parts,
			disk_card: disk::DiskCard::default(),
			merge: None,
			merge_seen: None,
			merge_head: None,
			raw_conflicts: false,
		};
		view.apply_chrome(ui);
		// Views mounted on first need show as the mode says.
		view.media.reveal(ui, view.media_shown());
		view
	}

	/// `.ed`, the view's root.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// `.ed-body`, where the shown view mounts.
	pub const fn body(&self) -> NodeId {
		self.body
	}

	/// The media viewer (the image, model and external views).
	pub const fn media_mut(&mut self) -> &mut MediaView {
		&mut self.media
	}

	/// The image view, when mounted.
	pub const fn image_mut(&mut self) -> Option<&mut ImageView> {
		self.media.image_mut()
	}

	/// Mounts the image view into the body (and its controls into the
	/// tools slot) unless it is there.
	pub fn ensure_image<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut ImageView {
		if self.media.image().is_none() {
			// Its controls join the bar.
			self.fitting.widths = None;
		}
		self.media.ensure_image(ui)
	}

	/// The model view, when mounted.
	pub const fn model_mut(&mut self) -> Option<&mut ModelView> {
		self.media.model_mut()
	}

	/// Mounts the model view into the body (and its controls into the
	/// tools slot) unless it is there.
	fn ensure_model<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if self.media.model().is_none() {
			// Its controls join the bar.
			self.fitting.widths = None;
		}
		self.media.ensure_model(ui);
	}

	/// Shows a text model's `doc` in the model view once it loaded, unless
	/// that version shows already (a reload parses again; the camera
	/// stays).
	fn show_model_text<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.ensure_model(ui);
		let loaded = self.shown.as_ref().is_none_or(|s| s.load == Load::Ready);
		if !loaded || self.model_seen == Some(doc.version) {
			return;
		}
		let _span = tracing::trace_span!("model_text", bytes = doc.text.len()).entered();
		self.model_seen = Some(doc.version);
		let bytes: Arc<[u8]> = Arc::from(doc.text.text(0..doc.text.len()).as_bytes());
		let name = self.shown_path();
		self
			.media
			.show(ui, Media::Model(&bytes), &name, &self.waker);
	}

	/// The shown file's path (empty before its status).
	fn shown_path(&self) -> String {
		self.shown.as_ref().map_or_default(|s| s.path.clone())
	}

	/// The external view, when mounted.
	pub const fn external_mut(&mut self) -> Option<&mut ExternalView> {
		self.media.external_mut()
	}

	/// The external view, when mounted (the app's covering and focus policy
	/// for its page).
	pub const fn external(&self) -> Option<&ExternalView> {
		self.media.external()
	}

	/// Shows the file in External mode from its local copy `local` (the file
	/// itself on this machine, or the host's copy of a remote one; `None`:
	/// none to hand over, and the External card says `reason`). Cheap when
	/// nothing changed.
	pub fn show_external<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		local: Option<&Path>,
		reason: &str,
	) {
		self.sync_views(ui);
		if self.mode != Mode::External {
			return;
		}
		let name = self.shown.as_ref().map_or_default(|s| {
			Path::new(&s.path)
				.file_name()
				.map_or_else(|| s.path.clone(), |n| n.to_string_lossy().into_owned())
		});
		let fresh = self.media.external().is_none();
		let external = self.media.ensure_external(ui);
		let url = local.and_then(stencil_os::path::file_url);
		let same = !fresh
			&& url
				.as_deref()
				.is_some_and(|u| ui.web_slot(external.page()).is_some_and(|s| s.url == u))
			|| url.is_none() && external.unavailable() == Some(reason)
			|| url.as_deref().is_some_and(|u| external.failed_on(u));
		if !same {
			external.show(ui, local, &name, reason);
		}
		self.sync_external(ui);
	}

	/// Swaps the External card in or out when the external view's
	/// availability changed (the engine failed, or a local copy arrived).
	fn sync_external<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let Some(external) = self.media.external_mut() else {
			return;
		};
		if !external.take_changed() {
			return;
		}
		let reason = external.unavailable().map(str::to_owned);
		// The view hides while unavailable.
		self.sync_views(ui);
		if let Some(status) = self.shown.clone()
			&& status.load == Load::Ready
		{
			ui.clear_children(self.card);
			if let Some(reason) = reason {
				self.metadata_card(ui, &status, Some(&reason));
			}
			let shown = !ui.children(self.card).is_empty();
			ui.toggle_class(self.card, "on", shown);
		}
	}

	/// Mounts the external view into the body unless it is there.
	pub fn ensure_external<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut ExternalView {
		self.media.ensure_external(ui)
	}

	/// The block's code view, when mounted.
	pub const fn code(&self) -> Option<&CodeView> {
		self.code.as_ref()
	}

	/// The block's code view, when mounted.
	pub const fn code_mut(&mut self) -> Option<&mut CodeView> {
		self.code.as_mut()
	}

	/// The rendered Markdown editor, when mounted.
	pub const fn markdown_mut(&mut self) -> Option<&mut crate::markdown::MarkdownEditor> {
		self.markdown.as_mut()
	}

	/// Mounts the block's code view into the body unless it is there, its
	/// rail a column beside the text (the git block's: changes, matches).
	pub fn ensure_code<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut CodeView {
		let (body, id, touch) = (self.body, self.id, self.touch);
		self.code.get_or_insert_with(|| {
			let mut code = CodeView::mount(ui, body, id, 0, CodeLayout::Block);
			code.set_railed(ui, true);
			code.set_touch(ui, touch);
			code
		})
	}

	/// Sets the stored versions of the file its host read from the
	/// repository (the index and `HEAD`; `None`: not in one, no git
	/// changes): the code view shows the changes inline and rendered
	/// Markdown marks changed blocks in its margin, against the baseline
	/// [`stencil_code::git::pick_first`] picks, named by the toolbar's chip.
	pub fn set_git_bases<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: Option<&Document>,
		bases: Option<git::Bases>,
	) {
		self.git = bases;
		let Some(doc) = doc else {
			return;
		};
		if let Some(code) = self.code.as_mut() {
			code.set_git_bases(ui, doc, self.git.clone());
		}
		if let Some(md) = self.markdown.as_mut() {
			md.set_git_bases(ui, doc, self.git.clone());
		}
	}

	/// Moves to the next git change (`back`: the previous one), wrapping;
	/// false without changes.
	pub fn step_change<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		back: bool,
	) -> bool {
		match self.mode {
			Mode::Text | Mode::Source => self
				.code
				.as_mut()
				.is_some_and(|c| c.step_change(ui, doc, back)),
			Mode::Rendered => self
				.markdown
				.as_mut()
				.is_some_and(|md| md.step_change(ui, doc, back)),
			_ => false,
		}
	}

	/// Whether the shown view's git changes are current for `doc` (its diff
	/// ran on this version and landed; trivially without bases).
	pub fn git_settled(&self, doc: &Document) -> bool {
		match self.mode {
			Mode::Text | Mode::Source => self.code.as_ref().is_none_or(|c| c.changes().settled(doc)),
			Mode::Rendered => self
				.markdown
				.as_ref()
				.is_none_or(|m| m.changes().settled(doc)),
			_ => true,
		}
	}

	/// The shown view's git changes against its baseline, in text order
	/// (empty in views that mark none: images, hex, a table).
	pub fn git_hunks(&self) -> &[git::Hunk] {
		let changes = match self.mode {
			Mode::Text | Mode::Source => self.code.as_ref().map(CodeView::changes),
			Mode::Rendered => self
				.markdown
				.as_ref()
				.map(crate::markdown::MarkdownEditor::changes),
			_ => None,
		};
		match changes {
			Some(changes) => changes.hunks(),
			None => &[],
		}
	}

	/// The 0-based line the shown view's first git change starts on in
	/// `doc` (a deletion at the end: the last line); `None` without changes.
	pub fn first_change(&self, doc: &Document) -> Option<u32> {
		let last = doc.text.len_lines().saturating_sub(1);
		let line = self.git_hunks().first()?.new.start.min(last);
		u32::try_from(line).ok()
	}

	/// Whether the shown binary views finished their background work: the
	/// image decoded and on screen (or failed), the SVG drawing redrawn
	/// after edits, the hex view's pages read and its find counted, Compare's
	/// diff landed.
	pub fn media_settled(&self) -> bool {
		let image =
			self.mode == Mode::Image || (self.kind == Kind::Vector && self.mode == Mode::Source);
		let image =
			!image || (self.svg_since.is_none() && self.media.image().is_some_and(ImageView::settled));
		let hex = self.mode != Mode::Hex || self.hex.as_ref().is_none_or(HexView::settled);
		let model = self.mode != Mode::Model || self.media.model().is_some_and(ModelView::settled);
		let docx = self.mode != Mode::Document || self.docx.as_ref().is_some_and(DocxView::settled);
		let compare = self.compare.as_ref().is_none_or(CompareView::settled);
		image && hex && model && docx && compare
	}

	/// Whether the shown code view knows every wrapped line's rows
	/// ([`CodeView::measured`]); true in other views.
	pub fn measured(&self) -> bool {
		!matches!(self.mode, Mode::Text | Mode::Source)
			|| self.code.as_ref().is_none_or(CodeView::measured)
	}

	/// Whether the shown view waits on the document clock: an edit's re-diff
	/// or the SVG drawing's redraw for the typing to pause, a live SVG source
	/// to render once it does, wrapping for a new width to hold.
	pub fn clock_due(&self) -> bool {
		let changes = match self.mode {
			Mode::Text | Mode::Source => self.code.as_ref().map(CodeView::changes),
			Mode::Rendered => self
				.markdown
				.as_ref()
				.map(crate::markdown::MarkdownEditor::changes),
			_ => None,
		};
		changes.is_some_and(git::Changes::debouncing)
			|| self.svg_since.is_some()
			|| self.media.image().is_some_and(ImageView::debouncing)
			|| (matches!(self.mode, Mode::Text | Mode::Source)
				&& self.code.as_ref().is_some_and(CodeView::resizing))
			|| (self.mode == Mode::Image && self.media.image().is_some_and(ImageView::unshown))
	}

	/// The shown view's git baseline and change count, as the chip shows
	/// them (`None`: no changes).
	pub const fn git_changes(&self) -> Option<(git::Baseline, usize)> {
		self.git_shown
	}

	/// Syncs the git chip with the shown view's changes: "vs index" or
	/// "vs HEAD" and how many changes; hidden without any.
	fn sync_git_chip<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let changes = match self.mode {
			Mode::Text | Mode::Source => self.code.as_ref().map(CodeView::changes),
			Mode::Rendered => self
				.markdown
				.as_ref()
				.map(crate::markdown::MarkdownEditor::changes),
			_ => None,
		};
		let now = changes
			.and_then(|c| Some((c.baseline()?, c.hunks().len())))
			.filter(|(_, n)| *n > 0);
		if now == self.git_shown {
			return;
		}
		self.git_shown = now;
		self.fitting.widths = None;
		ui.toggle_class(self.git_chip, "on", now.is_some());
		ui.clear_children(self.git_chip);
		ui.set_attr(self.git_steps, "hidden", !(self.touch && now.is_some()));
		let Some((baseline, n)) = now else {
			return;
		};
		if self.touch {
			crate::touch_git::fill_chip(ui, self.git_chip, n);
			return;
		}
		let (what, against) = match baseline {
			git::Baseline::Index => ("unstaged", "the index"),
			git::Baseline::Head => ("staged", "HEAD"),
		};
		let plural = if n == 1 { "change" } else { "changes" };
		ui.set_attr(
			self.git_chip,
			"title",
			format!("{n} {what} {plural} against {against} · next change  ⌥F5"),
		);
		ui!(ui, self.git_chip => <span class="ed-chip-n">{n.to_string()}</span>);
		ui!(ui, self.git_chip => <span>{baseline.label()}</span>);
	}

	/// The hex view, when mounted.
	pub const fn hex_mut(&mut self) -> Option<&mut HexView> {
		self.hex.as_mut()
	}

	/// The hex view, when mounted.
	pub const fn hex(&self) -> Option<&HexView> {
		self.hex.as_ref()
	}

	/// The phone's table view, when mounted.
	pub const fn table(&self) -> Option<&crate::table::TableView> {
		self.csv.as_ref()
	}

	/// The phone's table view, when mounted.
	pub const fn table_mut(&mut self) -> Option<&mut crate::table::TableView> {
		self.csv.as_mut()
	}

	/// Mounts the Word document view into the body unless it is there.
	fn ensure_docx<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut DocxView {
		let (body, id, waker) = (self.body, self.id, &self.waker);
		self
			.docx
			.get_or_insert_with(|| DocxView::mount(ui, body, id, waker))
	}

	/// Mounts the hex view into the body unless it is there.
	pub fn ensure_hex<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut HexView {
		let (body, id, touch) = (self.body, self.id, self.touch);
		self.hex.get_or_insert_with(|| {
			let mut hex = HexView::mount(ui, body, id);
			hex.set_touch(ui, touch);
			hex
		})
	}

	/// Jumps the hex view to byte `offset` (the phone's Jump sheet); false
	/// while hex is not shown.
	pub fn hex_goto<A: EditorHost>(&mut self, ui: &mut Ui<A>, offset: u64) -> bool {
		match self.hex.as_mut().filter(|_| self.mode == Mode::Hex) {
			Some(hex) => {
				hex.goto_offset(ui, offset);
				true
			},
			None => false,
		}
	}

	/// `.ed-tools`, where the shown view puts its toolbar controls.
	pub const fn tools(&self) -> NodeId {
		self.tools
	}

	/// Shows the host's facts about the file in the toolbar (`Ln 12, Col
	/// 4`, `1920 × 1080`; empty for none), between the view's tools and
	/// the mode control. The first to give way to a narrow block.
	pub fn set_facts<A: 'static>(&mut self, ui: &mut Ui<A>, facts: &str) {
		let n = cells(facts);
		// The slot has no box while empty: its showing or going changes
		// the gaps around it, so the bar is measured again.
		if (n == 0) != (self.fitting.facts == 0) {
			self.fitting.widths = None;
		}
		self.fitting.facts = n;
		ui.set_text(self.facts, facts);
	}

	/// Fits the toolbar to its room ([`fit`]): measures its parts after a
	/// content change, then applies the least giving way that fits and
	/// drops folder crumbs from the middle to the room left. Reads the
	/// layout as it stands: [`Self::fit`] calls it on the frame's own, so a
	/// resize or a pane's new size is fitted in the frame that shows it,
	/// at no forced layout.
	fn fit_bar<A: 'static>(&mut self, ui: &mut Ui<A>) {
		// The pill shows what it has: nothing folds.
		if self.touch {
			return;
		}
		let f = &mut self.fitting;
		let bar = f.parts.bar;
		// Hidden (a PiP strip, another tab), or the location being typed
		// (the field stands in for the location until it closes).
		if !ui.node(bar).layout().has_box || ui.has_class(bar, "loc-edit") {
			return;
		}
		if f.widths.is_none() {
			fit::Step::Whole.apply(ui, bar);
			f.widths = fit::measure(ui, &f.parts).map(|w| fit::Widths { cells: f.facts, ..w });
			f.seen = None;
			f.step = fit::Step::Whole;
		}
		let Some(widths) = &f.widths else {
			return;
		};
		// The room in the bar's CSS px, as the widths are.
		let seen = (ui.box_size(bar).w / ui.node(bar).style().computed.zoom(), f.facts);
		if f.seen == Some(seen) {
			return;
		}
		f.seen = Some(seen);
		let fit = widths.fit(seen.0, seen.1);
		if fit.step != f.step {
			f.step = fit.step;
			fit.step.apply(ui, bar);
		}
		f.show_trail(ui, fit.trail);
	}

	/// The toolbar (`.ed-bar`): hosts open the block's menus (⋯, encoding,
	/// line endings) under its right end.
	pub const fn toolbar(&self) -> NodeId {
		self.bar
	}

	/// The block id.
	pub const fn id(&self) -> u64 {
		self.id
	}

	/// What the file is.
	pub const fn kind(&self) -> Kind {
		self.kind
	}

	/// Whether a save is running (from the last [`Status`]).
	pub fn saving(&self) -> bool {
		self.shown.as_ref().is_some_and(|s| s.saving)
	}

	/// The shown text editor's primary source selection and number of
	/// selections.
	///
	/// Unlike [`Self::position`], this does not measure or move the scroll
	/// anchor.
	pub fn text_selection(&self) -> Option<(stencil_textbuf::Selection, usize)> {
		match self.mode {
			Mode::Text | Mode::Source => self
				.code
				.as_ref()
				.map(|code| (code.selections().primary(), code.selections().len())),
			Mode::Rendered => self.markdown.as_ref().map(|md| (md.selection(), 1)),
			_ => None,
		}
	}

	/// The shown code editor's display tab width, when a code editor is active.
	pub fn text_tab_width(&self) -> Option<u32> {
		match self.mode {
			Mode::Text | Mode::Source => self.code.as_ref().map(CodeView::tab_width),
			_ => None,
		}
	}

	/// The selected byte range while the hex editor is shown.
	pub fn hex_selection(&self) -> Option<std::ops::Range<usize>> {
		(self.mode == Mode::Hex)
			.then(|| self.hex.as_ref().map(HexView::selection))
			.flatten()
	}

	/// The shown view's one-line summary for the toolbar's facts: where the
	/// caret is (`Ln 12, Col 4`), the image's size (`1920 × 1080`), the
	/// hex offset; empty while nothing is shown.
	pub fn summary(&self) -> String {
		match self.mode {
			Mode::Text | Mode::Source => self.code.as_ref().map(CodeView::summary),
			Mode::Rendered => self.markdown.as_ref().map(|md| md.summary().to_owned()),
			Mode::Image => self.media.image().map(ImageView::summary),
			Mode::Model => self.media.model().map(ModelView::summary),
			Mode::Hex => self.hex.as_ref().map(HexView::summary),
			Mode::External | Mode::Card | Mode::Table | Mode::Document => None,
		}
		.unwrap_or_default()
	}

	/// The image's status facts while the image is shown (the status bar's
	/// file variant for images: `1920 × 1080` · `PNG · 8-bit RGBA` ·
	/// `2.4 MB` · `150%` · `812, 330  #3B6CFFFF`); `None` in other modes.
	pub fn image_facts(&self) -> Option<crate::ImageFacts> {
		(self.mode == Mode::Image)
			.then(|| self.media.image().map(ImageView::facts))
			.flatten()
	}

	/// The model's status facts while the model is shown (the status bar's
	/// file variant for models: `OBJ · 245 KB` · `12,345 vertices` ·
	/// `24,576 triangles`); `None` in other modes.
	pub fn model_facts(&self) -> Option<crate::ModelFacts> {
		(self.mode == Mode::Model)
			.then(|| self.media.model().map(ModelView::facts))
			.flatten()
	}

	/// The model's size and materials while the model is shown (the phone's
	/// `ⓘ` sheet); `None` in other modes.
	pub fn model_details(&self) -> Option<crate::ModelDetails> {
		(self.mode == Mode::Model)
			.then(|| self.media.model().map(ModelView::details))
			.flatten()
	}

	/// The image's size at 100% in CSS px (images and SVG drawings), so a
	/// picture-in-picture keeps its aspect; `None` for other kinds.
	pub fn intrinsic(&self) -> Option<(f32, f32)> {
		if self.mode == Mode::Image || self.kind == Kind::Image {
			self.media.image().and_then(ImageView::intrinsic)
		} else {
			None
		}
	}

	/// Says whether the host shows the file as a table too (CSV): its text
	/// then offers Table before Text in the mode control, which the host
	/// carries out itself ([`Mode::Table`] through [`EditorHost::mode`]).
	pub fn set_table<A: EditorHost>(&mut self, ui: &mut Ui<A>, table: bool) {
		if self.table == table {
			return;
		}
		self.table = table;
		self.chrome = None;
		self.apply_chrome(ui);
	}

	/// Puts the mode control back on the mode shown, after a choice the
	/// host did not carry out (yet): Table asks about unsaved text first.
	pub fn reset_mode_control<A: 'static>(&self, ui: &mut Ui<A>) {
		if let Some(seg) = self.seg {
			seg.set_value(ui, self.mode.name());
		}
	}

	/// Whether a finger drives the view (a phone's shell; `.ed.touch`): the
	/// toolbar becomes the pill at the foot (Find, the views' tools, the
	/// mode switch with words for its options, the changes chip, and Edit or
	/// Save), it never folds its controls to fit, and the views take taps
	/// and long presses for hover and force click.
	pub fn set_touch<A: EditorHost>(&mut self, ui: &mut Ui<A>, on: bool) {
		if self.touch == on {
			return;
		}
		self.touch = on;
		ui.toggle_class(self.root, "touch", on);
		if let Some(code) = self.code.as_mut() {
			code.set_touch(ui, on);
		}
		if let Some(hex) = self.hex.as_mut() {
			hex.set_touch(ui, on);
		}
		if let Some(md) = self.markdown.as_mut() {
			md.set_touch(ui, on);
		}
		self.media.set_touch(ui, on);
		// SVG source shows full width, without the drawing beside it.
		self.sync_views(ui);
		if let Some(compare) = self.compare.as_mut() {
			compare.set_touch(ui, on);
		}
		if !on {
			self.drop_merge(ui);
		}
		self.merge_seen = None;
		// The disk bar becomes a card, or back.
		if let Some(status) = self.shown.clone() {
			self.sync_bar(ui, status.bar, status.save_failed.as_ref());
		}
		// The mode control's options change from icons to words.
		self.chrome = None;
		self.apply_chrome(ui);
		self.fitting.widths = None;
		// The git chip changes its words (`● 3 changes` on a phone).
		self.git_shown = None;
		if on {
			fit::Step::Whole.apply(ui, self.bar);
		}
		self.sync_touch(ui);
	}

	/// Whether a finger drives the view ([`Self::set_touch`]).
	pub const fn touch(&self) -> bool {
		self.touch
	}

	/// Whether Compare with the disk version shows.
	pub const fn comparing(&self) -> bool {
		self.compare.is_some()
	}

	/// Shows the pill's Find, Save and Edit for the file as it stands: Find
	/// while a view that searches shows, Edit while its text can be edited
	/// and the keyboard isn't in it, Save in Edit's place while there is
	/// unsaved text the host won't save by itself.
	fn sync_touch<A: 'static>(&self, ui: &mut Ui<A>) {
		let p = self.touch_parts;
		let status = self.shown.as_ref();
		let ready = status.is_none_or(|s| s.load == Load::Ready);
		let text = matches!(self.mode, Mode::Text | Mode::Source | Mode::Rendered);
		let finds =
			text || self.mode == Mode::Hex || (self.mode == Mode::Table && self.csv.is_some());
		let editable = self.touch
			&& ready
			&& text
			&& status.is_none_or(|s| s.read_only.is_none())
			&& !self.editing(ui);
		let editing = self.touch && self.editing(ui);
		ui.toggle_class(self.root, "editing", editing);
		// The Markdown key strip rides the keyboard while it is in the text.
		if let Some(md) = self.markdown.as_ref()
			&& let Some(keys) = md.keys()
		{
			let typing = editing && self.mode == Mode::Rendered && md.editable();
			ui.set_attr(keys, "hidden", !typing);
		}
		let save = editable && status.is_some_and(|s| s.dirty && !s.auto_save);
		ui.set_attr(p.find, "hidden", !(self.touch && ready && finds));
		ui.set_attr(p.save, "hidden", !save);
		ui.set_attr(p.edit, "hidden", !editable || save);
		ui.set_attr(p.info, "hidden", !(self.touch && self.mode == Mode::Model));
		ui.set_attr(p.share, "hidden", !(self.touch && self.mode == Mode::Image));
	}

	/// Puts the caret at the start of the text view's top line and gives
	/// it the keyboard: the pill's Edit.
	pub fn begin_edit<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		if let Some(at) = self.position(ui, doc) {
			let caret = stencil_textbuf::Selection::caret(at.top);
			self.restore(ui, Some(doc), Position { selection: caret, ..at });
		}
		self.focus(ui);
		self.sync_touch(ui);
	}

	/// Opens the shown view's find bar (the pill's Find): with its replace
	/// row in an editable text.
	pub fn open_find<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: Option<&Document>) {
		match self.mode {
			Mode::Rendered => {
				if let (Some(md), Some(doc)) = (self.markdown.as_mut(), doc) {
					md.open_find(ui, doc);
				}
			},
			Mode::Hex => {
				if let Some(hex) = self.hex.as_mut() {
					hex.open_find(ui);
				}
			},
			Mode::Table => {
				if let Some(table) = self.csv.as_ref() {
					table.open_find(ui);
				}
			},
			_ => {},
		}
	}

	/// Applies the host's text settings to the text views (now, and to
	/// views mounted later).
	pub fn set_prefs<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: Option<&Document>,
		prefs: Prefs,
	) {
		if self.prefs == Some(prefs) {
			return;
		}
		self.prefs = Some(prefs);
		if let (Some(code), Some(doc)) = (self.code.as_mut(), doc) {
			apply_prefs(ui, code, doc, prefs, self.kind);
		}
		if let Some(md) = self.markdown.as_mut() {
			md.set_cursor(ui, prefs.cursor);
			md.set_ime(ui, prefs.ime);
		}
		if let Some(hex) = self.hex.as_mut() {
			hex.set_font(ui, prefs.font);
		}
	}

	/// Shows `doc` (text kinds; `None` until its metadata arrived) in the
	/// current mode. Cheap when nothing changed: views replay only the
	/// document's changes since the version they show.
	pub fn show<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: Option<&Document>) {
		self.show_as(ui, doc, None);
	}

	/// [`Self::show`] with `doc`'s Markdown read ahead
	/// ([`crate::markdown::Parsed`], parsed off the UI thread from the text
	/// `doc` holds): a rendered view showing for the first time takes the
	/// parsed tree instead of parsing the text here. Any other mode, and a
	/// view already showing, ignore it.
	pub fn show_parsed<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		parsed: crate::markdown::Parsed,
	) {
		self.show_as(ui, Some(doc), Some(parsed));
	}

	/// [`Self::show`], a rendered view's first text taken from `parsed`
	/// when the host read it ahead.
	fn show_as<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: Option<&Document>,
		parsed: Option<crate::markdown::Parsed>,
	) {
		let _span = tracing::trace_span!("file_show", mode = ?self.mode).entered();
		self.apply_chrome(ui);
		self.sync_views(ui);
		let Some(doc) = doc else {
			return;
		};
		if self.binary {
			self.binary = false;
			self.chrome = None;
			self.apply_chrome(ui);
		}
		match self.mode {
			Mode::Model => self.show_model_text(ui, doc),
			Mode::Rendered => {
				let (body, id, waker) = (self.body, self.id, self.waker.clone());
				let fresh = self.markdown.is_none();
				let md = self
					.markdown
					.get_or_insert_with(|| crate::markdown::MarkdownEditor::mount(ui, body, id, waker));
				if fresh && self.git.is_some() {
					md.set_git_bases(ui, doc, self.git.clone());
				}
				if fresh && let Some(prefs) = self.prefs {
					md.set_cursor(ui, prefs.cursor);
					md.set_ime(ui, prefs.ime);
				}
				if fresh {
					md.set_touch(ui, self.touch);
				}
				md.set_editable(ui, !doc.read_only());
				match parsed {
					Some(parsed) => md.show_parsed(ui, doc, parsed),
					None => md.show(ui, doc),
				}
				if let Some((at, y, sel)) = self.pending_anchor.take() {
					if let Some(sel) = sel {
						md.take_selection(sel);
					}
					md.set_anchor(ui, doc, crate::markdown::Anchor { offset: at, y });
				}
			},
			Mode::Text | Mode::Source => {
				let fresh = self.code.is_none();
				let (id, kind, prefs) = (self.id, self.kind, self.prefs);
				let pending = self.pending_anchor.take();
				let git = if fresh { self.git.clone() } else { None };
				let code = self.ensure_code(ui);
				if fresh && let Some(prefs) = prefs {
					apply_prefs(ui, code, doc, prefs, kind);
				}
				if git.is_some() {
					code.set_git_bases(ui, doc, git);
				}
				code.show(ui, doc);
				match pending {
					// A view that has not laid out yet cannot scroll: the
					// place waits for its first tick after layout.
					Some(pending) if !code.laid_out() => self.pending_anchor = Some(pending),
					Some((at, y, sel)) => {
						if let Some(sel) = sel {
							code.set_selections(ui, doc, stencil_textbuf::Selections::single(sel));
							// The toolbar's facts follow the caret carried over,
							// placed here or at the view's first tick.
							ui.after(0.0, move |app: &mut A| app.selection_changed(id));
						}
						code.place(ui, doc, at, y);
					},
					None => {},
				}
				if self.kind == Kind::Vector && self.mode == Mode::Source {
					// The drawing beside the source follows once edits rest.
					let first = self.media.image().is_none();
					self.ensure_image(ui);
					if first {
						self.redraw_svg(ui, doc);
					} else if self.svg_seen != Some(doc.version) && self.svg_since.is_none() {
						self.svg_since = Some(ui.now);
					}
				}
			},
			Mode::Image if self.kind == Kind::Vector => {
				self.ensure_image(ui);
				if self.svg_seen != Some(doc.version) {
					self.redraw_svg(ui, doc);
				}
			},
			Mode::Hex if self.hex_seen != Some(doc.version) => {
				// Text viewed as hex: its bytes as they would be saved.
				let span = tracing::debug_span!("encode_for_hex", bytes = doc.text.len()).entered();
				let bytes: Vec<u8> = stencil_textbuf::encoding::encode(&doc.text, &doc.meta.stored)
					.flat_map(|chunk| chunk.into_owned())
					.collect();
				drop(span);
				self.hex_seen = Some(doc.version);
				self.hex_source = None;
				let waker = self.waker.clone();
				let font = self.prefs.map(|p| p.font);
				let hex = self.ensure_hex(ui);
				if let Some(font) = font {
					hex.set_font(ui, font);
				}
				hex.set_bytes(ui, Arc::from(bytes), waker);
			},
			Mode::Table if self.touch => {
				let sep = crate::table::separator(self.shown.as_ref().map_or("", |s| s.path.as_str()));
				let (body, id) = (self.body, self.id);
				let end = ui.parent(self.touch_parts.save).unwrap_or(self.bar);
				let fresh = self.csv.is_none();
				let table = self
					.csv
					.get_or_insert_with(|| crate::table::TableView::mount(ui, body, id, end));
				if fresh {
					table.reveal(ui, true);
				}
				table.show(ui, doc, sep);
				if fresh {
					// The pill's Find now has a view to search.
					self.sync_touch(ui);
				}
			},
			_ => {},
		}
		if let Some(compare) = self.compare.as_mut() {
			compare.show(doc, &self.waker);
		}
		self.sync_merge(ui, doc);
	}

	/// Shows a binary file's `bytes` (images, hex); cheap when they are the
	/// bytes already shown.
	pub fn show_bytes<A: EditorHost>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>) {
		if !self.binary {
			self.binary = true;
			self.chrome = None;
		}
		self.apply_chrome(ui);
		self.sync_views(ui);
		let same = |shown: &Option<Arc<[u8]>>| shown.as_ref().is_some_and(|s| Arc::ptr_eq(s, bytes));
		match self.mode {
			Mode::Model => {
				self.ensure_model(ui);
				self.model_seen = None;
				let name = self.shown_path();
				self.media.show(ui, Media::Model(bytes), &name, &self.waker);
			},
			Mode::Image => {
				self.ensure_image(ui);
				let name = self.shown_path();
				self
					.media
					.show(ui, Media::Picture(bytes), &name, &self.waker);
			},
			Mode::Document => {
				let waker = self.waker.clone();
				self.ensure_docx(ui).show(ui, bytes, &waker);
			},
			Mode::Hex if !same(&self.hex_bytes) => {
				self.hex_bytes = Some(Arc::clone(bytes));
				self.hex_source = None;
				let waker = self.waker.clone();
				let font = self.prefs.map(|p| p.font);
				let hex = self.ensure_hex(ui);
				if let Some(font) = font {
					hex.set_font(ui, font);
				}
				hex.set_bytes(ui, Arc::clone(bytes), waker);
			},
			_ => {},
		}
	}

	/// Shows a file paged from `source` in the hex view (a binary or a text
	/// past the text limit on this machine); cheap when it is the source
	/// already shown.
	pub fn show_pages<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		source: &Arc<dyn crate::hex::ByteSource>,
	) {
		self.apply_chrome(ui);
		self.sync_views(ui);
		if self.mode != Mode::Hex
			|| self
				.hex_source
				.as_ref()
				.is_some_and(|s| Arc::ptr_eq(s, source))
		{
			return;
		}
		self.hex_source = Some(Arc::clone(source));
		self.hex_bytes = None;
		let waker = self.waker.clone();
		let font = self.prefs.map(|p| p.font);
		let hex = self.ensure_hex(ui);
		if let Some(font) = font {
			hex.set_font(ui, font);
		}
		hex.set_source(ui, Arc::clone(source), waker);
	}

	/// Redraws the SVG drawing from `doc`'s source.
	fn redraw_svg<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let _span = tracing::trace_span!("redraw_svg", bytes = doc.text.len()).entered();
		self.svg_seen = Some(doc.version);
		self.svg_since = None;
		let text = doc.text.text(0..doc.text.len());
		let waker = self.waker.clone();
		self.ensure_image(ui).set_svg_source(ui, &text, &waker);
	}

	/// Shows the mounted view the mode shows and hides the others (they
	/// keep their state for the way back).
	fn sync_views<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let text = matches!(self.mode, Mode::Text | Mode::Source);
		let svg_split = self.kind == Kind::Vector && self.mode == Mode::Source && !self.touch;
		if let Some(code) = &self.code {
			ui.toggle_class(code.root(), "ed-off", !text);
		}
		if let Some(md) = &self.markdown {
			let off = self.mode != Mode::Rendered;
			ui.toggle_class(md.root(), "ed-off", off);
			ui.toggle_class(md.find_host(), "ed-off", off);
		}
		if let Some(hex) = &self.hex {
			ui.toggle_class(hex.root(), "ed-off", self.mode != Mode::Hex);
		}
		if let Some(docx) = &self.docx {
			ui.toggle_class(docx.root(), "ed-off", self.mode != Mode::Document);
		}
		if let Some(table) = &self.csv {
			table.reveal(ui, self.mode == Mode::Table && self.touch);
		}
		self.media.reveal(ui, self.media_shown());
		ui.toggle_class(self.root, "split", svg_split);
	}

	/// The media viewer's view the mode shows.
	fn media_shown(&self) -> Shown {
		match self.mode {
			Mode::Image => Shown::Picture,
			Mode::Source if self.kind == Kind::Vector && !self.touch => Shown::Picture,
			Mode::Model => Shown::Model,
			Mode::External => Shown::External,
			Mode::Text
			| Mode::Source
			| Mode::Rendered
			| Mode::Hex
			| Mode::Card
			| Mode::Table
			| Mode::Document => Shown::None,
		}
	}

	/// Moves the caret to 0-based `line`, `col` and shows it (flashing the
	/// line); binaries in hex go to that byte offset of `line` rows; a
	/// rendered Markdown document puts its caret on the nearest stop.
	pub fn goto<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, line: u32, col: u32) {
		if self.mode == Mode::Rendered && self.markdown.is_none() {
			// Not shown yet (the goto came with the open): mount it first.
			self.show(ui, Some(doc));
		}
		if self.mode == Mode::Rendered
			&& let Some(md) = self.markdown.as_mut()
		{
			let line = (line as usize).min(doc.text.len_lines().saturating_sub(1));
			let text = doc.text.line(line);
			let text = text.trim_end_matches(['\n', '\r']);
			let at = text
				.char_indices()
				.nth(col as usize)
				.map_or(text.len(), |(i, _)| i);
			md.goto(ui, doc, doc.text.line_to_byte(line) + at);
			return;
		}
		if let Some(code) = self.code.as_mut().filter(|_| self.mode.is_text()) {
			// Saturating: a saved caret target (`tern open FILE:LINE:COL`,
			// a structure) may name any number.
			code.goto(ui, doc, (line as usize).saturating_add(1), Some(col.saturating_add(1)));
		}
	}

	/// Where the text view stands ([`Position`]); `None` without a text
	/// view in the current mode (images, hex) or before it showed.
	pub fn position<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) -> Option<Position> {
		match self.mode {
			Mode::Rendered => self.markdown.as_mut().map(|md| {
				let anchor = md.anchor(ui);
				Position { selection: md.selection(), top: anchor.offset, y: anchor.y }
			}),
			Mode::Text | Mode::Source => self.code.as_mut().map(|code| {
				let (top, y) = code.source_anchor(doc);
				Position { selection: code.selections().primary(), top, y }
			}),
			_ => None,
		}
	}

	/// Puts the text view where `position` says: now when `doc` is given
	/// (and the view can show it), else at the next [`FileView::show`]; a
	/// code view that has not laid out yet places it at its first tick
	/// after layout. Offsets past the text are clamped.
	pub fn restore<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: Option<&Document>,
		position: Position,
	) {
		if !matches!(self.mode, Mode::Rendered | Mode::Text | Mode::Source) {
			return;
		}
		self.pending_anchor = Some((position.top, position.y, Some(position.selection)));
		if let Some(doc) = doc {
			self.show(ui, Some(doc));
		}
	}

	/// Scrolls to the heading `#slug` names (Markdown).
	pub fn goto_anchor<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, slug: &str) {
		let slug = slug.trim_start_matches('#');
		if self.mode == Mode::Rendered
			&& let Some(md) = self.markdown.as_mut()
		{
			md.goto_anchor(ui, doc, slug);
			return;
		}
		// The headings anchored as the renderer anchors them.
		let want = stencil_markdown::anchor::fragment(slug);
		let line = stencil_markdown::anchor::headings(&doc.text.to_string())
			.into_iter()
			.find(|(anchor, _)| *anchor == want)
			.map(|(_, at)| doc.text.byte_to_line(at));
		if let (Some(line), Some(code)) = (line, self.code.as_mut()) {
			code.goto(ui, doc, line + 1, None);
		}
	}

	/// The block now shows another file: drops the views and what they
	/// showed (the status follows from the host).
	pub fn reset<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if let Some(code) = self.code.take() {
			ui.remove(code.root());
		}
		if let Some(mut md) = self.markdown.take() {
			md.release(ui);
			ui.remove(md.root());
		}
		self.pending_anchor = None;
		if let Some(hex) = self.hex.take() {
			ui.remove(hex.root());
		}
		if let Some(mut docx) = self.docx.take() {
			docx.release(ui);
			ui.remove(docx.root());
		}
		if let Some(table) = self.csv.take() {
			table.unmount(ui);
		}
		let media = MediaView::new(self.body, self.tools, self.id).without_external_card();
		std::mem::replace(&mut self.media, media).unmount(ui);
		// Views mounted next show as the mode says.
		self.media.reveal(ui, self.media_shown());
		self.close_compare(ui);
		ui.clear_children(self.tools);
		self.shown = None;
		self.opening = None;
		self.updated = None;
		self.model_seen = None;
		self.binary = false;
		self.hex_bytes = None;
		self.hex_source = None;
		self.hex_seen = None;
		self.svg_seen = None;
		self.svg_since = None;
		self.git = None;
		self.git_shown = None;
		ui.remove_class(self.git_chip, "on");
	}

	/// Starts over as a view just mounted ([`Self::mount`]) for a `kind`
	/// file in `mode` stands, on the nodes it has: what [`Self::reset`]
	/// drops, and the host's text settings and the table and conflict state
	/// with it (the status follows from the host, as after `reset`). A host
	/// showing one file after another in the same view (a hover card
	/// following the pointer) calls it between them instead of mounting a
	/// view per file.
	pub fn restart<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		kind: Kind,
		mode: Mode,
		rendered: bool,
	) {
		self.reset(ui);
		self.drop_merge(ui);
		self.merge_seen = None;
		self.merge_head = None;
		self.raw_conflicts = false;
		self.prefs = None;
		self.table = false;
		self.kind = kind;
		self.mode = mode;
		self.rendered = rendered;
		self.apply_chrome(ui);
		// Views mounted on first need show as the mode says.
		self.media.reveal(ui, self.media_shown());
		ui.remove_class(self.root, "split");
	}

	/// The load the status shows starts at `at` (document ms): the
	/// skeleton's delay counts from then. For a host that holds a read back
	/// (a hover card reads its file once the pointer rests on the row); a
	/// no-op unless a skeleton waits to show.
	pub const fn loading_from(&mut self, at: f64) {
		if self.opening.is_some() {
			self.opening = Some(at);
		}
	}

	/// Whether keyboard focus is anywhere in this block: its toolbar,
	/// views, bars and fields.
	pub fn contains_focus<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Whether the keyboard is in the text: the code view or the rendered
	/// Markdown editor has focus (a phone is editing).
	pub fn editing<A: 'static>(&self, ui: &Ui<A>) -> bool {
		let Some(f) = ui.focused() else {
			return false;
		};
		let text = match self.mode {
			Mode::Rendered => self
				.markdown
				.as_ref()
				.map(crate::markdown::MarkdownEditor::root),
			Mode::Text | Mode::Source => self.code.as_ref().map(CodeView::root),
			_ => None,
		};
		text.is_some_and(|root| f == root || ui.ancestors(f).any(|a| a == root))
	}

	/// Whether keyboard focus is where typing goes in this block: the shown
	/// view (or Compare), or a field of the block (location, find). A
	/// toolbar button that took focus with a click does not count: the
	/// keys go back to the text.
	pub fn holds_focus<A: 'static>(&self, ui: &Ui<A>) -> bool {
		let Some(f) = ui.focused() else {
			return false;
		};
		let within = |root: NodeId| f == root || ui.ancestors(f).any(|a| a == root);
		// The toolbar's fields hold focus; its buttons do not.
		if within(self.bar) {
			return ui.closest(f, "input,textarea").is_some();
		}
		if !within(self.root) {
			return false;
		}
		if ui.closest(f, "input,textarea").is_some() {
			return true;
		}
		let shown = match self.mode {
			Mode::Rendered => self
				.markdown
				.as_ref()
				.map(crate::markdown::MarkdownEditor::root),
			Mode::Text | Mode::Source => self.code.as_ref().map(CodeView::root),
			Mode::Image => self.media.image().map(ImageView::root),
			Mode::Model => self.media.model().map(ModelView::root),
			Mode::Hex => self.hex.as_ref().map(HexView::root),
			Mode::Document => self.docx.as_ref().map(DocxView::root),
			Mode::External | Mode::Card | Mode::Table => Some(self.root),
		};
		shown.is_some_and(within) || self.compare.as_ref().is_some_and(|c| within(c.root()))
	}

	/// Gives the shown view keyboard focus.
	pub fn focus<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		match self.mode {
			Mode::Rendered => {
				if let Some(md) = self.markdown.as_mut() {
					md.focus(ui);
				}
			},
			Mode::Text | Mode::Source => {
				if let Some(code) = self.code.as_mut() {
					code.focus(ui);
				}
			},
			Mode::Image => {
				if let Some(image) = self.media.image() {
					image.focus(ui);
				}
			},
			Mode::Model => {
				if let Some(model) = self.media.model() {
					model.focus(ui);
				}
			},
			Mode::Hex => {
				if let Some(hex) = self.hex.as_mut() {
					hex.focus(ui);
				}
			},
			Mode::Document => {
				if let Some(docx) = self.docx.as_ref() {
					ui.focus(docx.root());
				}
			},
			Mode::External | Mode::Card | Mode::Table => ui.focus(self.root),
		}
	}

	/// An asset the document referenced arrived (`Err`: why it could not
	/// be read): rendered Markdown shows it in place; a model applies its
	/// material library or texture.
	pub fn asset<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		path: &str,
		bytes: Result<Arc<[u8]>, String>,
	) {
		if self.media.model().is_some() {
			self.media.asset(ui, path, bytes);
		} else if let Some(md) = self.markdown.as_mut() {
			md.asset(ui, path, bytes);
		}
	}

	/// The text view's scroll anchor (kept across mode switches).
	pub fn anchor(&self) -> Option<Anchor> {
		self.code.as_ref().map(CodeView::anchor)
	}

	/// Opens Compare: `disk` (decoded like the buffer) beside `doc`.
	pub fn compare<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document, disk: &Rope) {
		self.close_compare(ui);
		let mut view = CompareView::mount(ui, self.body, self.id, disk.snapshot());
		view.set_caret(self.caret_line(doc));
		view.set_touch(ui, self.touch);
		view.show(doc, &self.waker);
		ui.add_class(self.root, "comparing");
		self.compare = Some(view);
	}

	/// Closes Compare.
	pub fn close_compare<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if let Some(view) = self.compare.take() {
			ui.remove(view.root());
		}
		ui.remove_class(self.root, "comparing");
	}

	/// The Compare panel, mutably, when open.
	pub(crate) const fn compare_mut(&mut self) -> Option<&mut CompareView> {
		self.compare.as_mut()
	}

	/// How it is shown.
	pub const fn mode(&self) -> Mode {
		self.mode
	}

	/// The file's kind turned out different (its first bytes): shows it in
	/// `mode`.
	pub fn set_kind<A: EditorHost>(&mut self, ui: &mut Ui<A>, kind: Kind, mode: Mode) {
		if self.kind == kind && self.mode == mode {
			return;
		}
		tracing::debug!(?kind, ?mode, "file kind changed");
		self.kind = kind;
		self.mode = mode;
		self.apply_chrome(ui);
	}

	/// Shows the file in `mode` (the host calls it after
	/// [`EditorHost::mode`] persisted the choice). Rendered ↔ Source keeps
	/// the caret and selection (both are source offsets) and holds the
	/// anchor line at the same viewport y; the next [`FileView::show`]
	/// applies it once the other view laid out.
	pub fn set_mode<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: Option<&Document>, mode: Mode) {
		if self.mode == mode {
			return;
		}
		tracing::debug!(from = ?self.mode, to = ?mode, "view mode changed");
		self.pending_anchor = match (self.mode, doc) {
			(Mode::Rendered, Some(_)) => self.markdown.as_mut().map(|md| {
				let a = md.anchor(ui);
				(a.offset, a.y, Some(md.selection()))
			}),
			(Mode::Source | Mode::Text, Some(doc)) => self.code.as_mut().map(|code| {
				let (at, y) = code.source_anchor(doc);
				(at, y, Some(code.selections().primary()))
			}),
			_ => None,
		};
		let carded = |m: Mode| matches!(m, Mode::External | Mode::Card);
		let card = carded(self.mode) || carded(mode);
		// A finger's keyboard is the user's to raise: the new view takes it
		// only if the old one had it.
		let takes_keys = !self.touch || self.editing(ui);
		self.mode = mode;
		self.apply_chrome(ui);
		self.sync_views(ui);
		// The metadata card belongs to the External and Card modes only.
		if card && let Some(status) = self.shown.clone().filter(|s| s.load == Load::Ready) {
			let now = ui.now;
			self.sync_load(ui, &status, now);
		}
		if let Some(doc) = doc {
			self.show(ui, Some(doc));
			if takes_keys {
				self.focus(ui);
			}
		}
	}

	/// Crumb `at` of the location (`button.ed-crumb`): what the host's
	/// browser opens under ([`EditorHost::crumb`]); `None` past the folders.
	pub fn crumb(&self, at: Crumb) -> Option<NodeId> {
		match at {
			Crumb::File => Some(self.loc_name),
			Crumb::Folder(i) => self.crumbs.get(i).copied(),
		}
	}

	/// Puts `crumbs` in the location as folder crumbs (`.ed-step`: the
	/// button and its chevron), all shown until the bar is fitted again.
	fn mount_crumbs<A: EditorHost>(&mut self, ui: &mut Ui<A>, crumbs: &[String]) {
		let id = self.id;
		let f = &mut self.fitting;
		f.parts.steps.clear();
		self.crumbs.clear();
		let items = crumbs
			.iter()
			.map(|label| Breadcrumb {
				label:      label.clone(),
				selectable: true,
				current:    false,
				arrive:     false,
			})
			.collect();
		Breadcrumbs::<A>::default().items(items).render_with(
			ui,
			self.trail,
			|ui, parent, i, item| {
				let r = ui!(ui, parent =>
					<span class="ed-step">
						<button ref=crumb class="ed-crumb" aria-haspopup="tree" aria-expanded="false"
							on:pointerdown={|_app: &mut A, ev| ev.stop()}
							on:click={move |app: &mut A, ev| app.crumb(id, Crumb::Folder(i), ev.current)}>
							{item.label.clone()}
						</button>
						<i:chev-r class="ed-sep"/>
					</span>
				);
				f.parts.steps.push(r.root);
				self.crumbs.push(r.crumb);
			},
		);
		let gap = ui!(ui, self.trail =>
			<span class="ed-step ed-gap" aria-hidden="true">"…"<i:chev-r class="ed-sep"/></span>
		)
		.root;
		ui.insert_before(self.trail, gap, f.parts.steps.first().copied());
		f.parts.gap = gap;
		f.trail = fit::Trail::all(crumbs.len());
	}

	/// Whether the location field is being edited.
	pub fn editing_location<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.focused() == Some(self.loc_in)
	}

	/// Gives the location field keyboard focus with its text selected (the
	/// app's ⌘L).
	pub fn focus_location<A: 'static>(&self, ui: &mut Ui<A>) {
		let path = self.shown.as_ref().map_or_default(|s| s.path.clone());
		ui.add_class(self.bar, "loc-edit");
		ui.set_input_value(self.loc_in, &path);
		ui.focus(self.loc_in);
		ui.select_input(self.loc_in);
	}

	/// Gives the location field focus holding `:` (⌃G: type a line, or
	/// `line:col`).
	pub fn focus_goto<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.add_class(self.bar, "loc-edit");
		ui.set_input_value(self.loc_in, ":");
		ui.focus(self.loc_in);
		ui.select_input_range(self.loc_in, 1, 1);
	}

	/// Flashes the read-only lock (typing into a read-only file).
	pub fn flash_lock<A: stencil_ui::HasUi>(&self, ui: &mut Ui<A>) {
		let chips: Vec<NodeId> = ui.children(self.chips).to_vec();
		let lock = chips.into_iter().find(|&c| ui.has_class(c, "lock"));
		if let Some(lock) = lock {
			ui.add_class(lock, "flash");
			ui.after(500.0, move |app: &mut A| {
				let ui = app.ui();
				if ui.contains(lock) {
					ui.remove_class(lock, "flash");
				}
			});
		}
	}

	/// Shows `status`: toolbar, chips, bars, cards and the load hairline
	/// (only what changed since the last call). `now` is the app's clock
	/// (ms) for the skeleton delay and the chip's fade.
	pub fn status<A: EditorHost>(&mut self, ui: &mut Ui<A>, status: &Status, now: f64) {
		if self.shown.as_ref() == Some(status) {
			// The keyboard may have come or gone.
			self.sync_touch(ui);
			return;
		}
		let first = self.shown.is_none();
		let old = self.shown.take().unwrap_or_default();
		if first || old.crumbs != status.crumbs {
			self.mount_crumbs(ui, &status.crumbs);
		}
		if first
			|| old.path != status.path
			|| old.preview != status.preview
			|| old.note != status.note
		{
			let name = if status.note {
				status.path.as_str()
			} else {
				Path::new(&status.path)
					.file_name()
					.and_then(|n| n.to_str())
					.unwrap_or(&status.path)
			};
			set_text(ui, self.loc_name, name);
			ui.set_attr(self.loc, "title", format!("{}  ⌘L", status.path));
			ui.set_attr(self.loc, "aria-label", format!("Location: {}", status.path));
			ui.toggle_class(self.loc, "preview", status.preview);
			ui.toggle_class(self.loc, "note", status.note);
			// A note's title names no file to browse beside.
			ui.set_attr(self.loc_name, "disabled", status.note);
		}
		if first || old.dirty != status.dirty || old.saving != status.saving {
			let on = status.dirty || status.saving;
			ui.toggle_class(self.loc_dot, "on", on);
			ui.toggle_class(self.loc_dot, "saving", status.saving);
			if on {
				ui.remove_attr(self.loc_dot, "aria-hidden");
				ui.set_attr(self.loc_dot, "role", "img");
				ui.set_attr(
					self.loc_dot,
					"aria-label",
					if status.saving { "Saving" } else { "Edited" },
				);
				ui.set_attr(
					self.loc_dot,
					"title",
					if status.saving {
						"Saving…"
					} else {
						"Unsaved changes  ⌘S"
					},
				);
			} else {
				ui.set_attr(self.loc_dot, "aria-hidden", "true");
			}
		}
		let chips = |s: &Status| {
			(
				s.new_file,
				s.restored,
				s.updated,
				(s.read_only.is_some(), s.fallback.clone(), s.large.is_some()),
			)
		};
		if first
			|| old.path != status.path
			|| old.crumbs != status.crumbs
			|| old.note != status.note
			|| old.dirty != status.dirty
			|| old.saving != status.saving
			|| chips(&old) != chips(status)
		{
			// Something in the bar changed width: measure it again.
			self.fitting.widths = None;
		}
		ui.toggle_class(self.back, "on", status.back);
		ui.toggle_class(self.forward, "on", status.forward);
		ui.set_attr(self.back, "disabled", !status.back);
		ui.set_attr(self.forward, "disabled", !status.forward);
		if first
			|| old.load != status.load
			|| old.size != status.size
			|| old.modified != status.modified
		{
			self.sync_load(ui, status, now);
		}
		if first || old.bar != status.bar || old.save_failed != status.save_failed {
			self.sync_bar(ui, status.bar, status.save_failed.as_ref());
		}
		if let Some(chip) = self.sync_chips(ui, status, (!first).then_some(&old))
			&& !old.updated
		{
			self.updated = Some((now, chip));
		}
		ui.toggle_class(self.root, "read-only", status.read_only.is_some());
		log_status(&old, status);
		self.shown = Some(status.clone());
		self.sync_touch(ui);
	}

	/// Advances the shown view (caret blink, highlight batches, decoded
	/// frames, background measurements) and the block's own timers (the
	/// skeleton's delay, the updated chip's fade, the SVG redraw); returns
	/// whether frames are needed. `window`: the window has focus.
	pub fn tick<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: Option<&mut Document>,
		now: f64,
		window: bool,
	) -> bool {
		let _span = tracing::trace_span!("file_tick").entered();
		let mut more = false;
		let text = matches!(self.mode, Mode::Text | Mode::Source);
		if let Some(doc) = doc {
			// A place waiting for the code view's first layout.
			if self.pending_anchor.is_some() && text {
				self.show(ui, Some(doc));
				more |= self.pending_anchor.is_some();
			}
			if let Some(code) = self.code.as_mut().filter(|_| text) {
				more |= code.tick(ui, doc, now, window);
			}
			if let Some(md) = self
				.markdown
				.as_mut()
				.filter(|_| self.mode == Mode::Rendered)
			{
				more |= md.tick(ui, doc, now);
			}
			self.sync_git_chip(ui);
			if let Some(since) = self.svg_since {
				if now - since >= SVG_REDRAW_MS {
					self.redraw_svg(ui, doc);
				} else {
					more = true;
				}
			}
			// A text model shows once its text loaded (a peek's status
			// follows its text).
			if self.mode == Mode::Model && self.model_seen != Some(doc.version) {
				self.show_model_text(ui, doc);
			}
		}
		more |= media::tick(ui, &mut [&mut self.media], now);
		if let Some(hex) = self.hex.as_mut().filter(|_| self.mode == Mode::Hex) {
			more |= hex.tick(ui, now, window);
		}
		if let Some(docx) = self.docx.as_mut().filter(|_| self.mode == Mode::Document) {
			more |= docx.tick(ui);
		}
		self.sync_external(ui);
		if let Some(compare) = self.compare.as_mut() {
			more |= compare.tick(ui);
		}
		more |= self.tick_disk_card(ui);
		if let Some(at) = self.opening {
			if now - at >= SKELETON_MS {
				self.opening = None;
				ui.add_class(self.card, "skeleton-on");
			} else {
				more = true;
			}
		}
		if let Some((at, chip)) = self.updated {
			if now - at >= UPDATED_MS {
				self.updated = None;
				if ui.contains(chip) {
					ui.add_class(chip, "gone");
				}
			} else {
				more = true;
			}
		}
		more
	}

	/// Once the frame is laid out (the host's post-layout pass, `Doc::fit`):
	/// the rendered Markdown view lays its caret, selection and change
	/// marks over the text as this frame draws it
	/// ([`crate::markdown::MarkdownEditor::fit`]), and the toolbar gives
	/// way to the room this frame leaves it. Every host calls it each
	/// frame it calls [`Self::tick`], which forces no layout of its own.
	pub fn fit<A: 'static>(&mut self, ui: &mut Ui<A>, doc: Option<&Document>) {
		if let (Some(md), Some(doc)) = (
			self
				.markdown
				.as_mut()
				.filter(|_| self.mode == Mode::Rendered),
			doc,
		) {
			md.fit(ui, doc);
		}
		self.fit_bar(ui);
	}

	/// Relabels the mode control's tooltips from the host's current
	/// [`EditorHost::mode_keys`]. The app calls this after its keymap
	/// changes, so a rebind shows at once instead of at the next mount.
	pub fn refresh_keys<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		self.apply_chrome(ui);
	}

	/// Applies the toolbar spec of the current kind and mode ([`chrome`]):
	/// the root's `data-kind`/`data-mode`, the view tools' visibility and
	/// the mode control (rebuilt when its options or the host's mode keys
	/// differ; else only its selection moves). A no-op while the spec and
	/// keys are the ones applied.
	fn apply_chrome<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let mut spec = chrome(self.kind, self.mode, self.rendered);
		if self.kind == Kind::Model && self.binary {
			// A binary model has no text to show.
			spec.modes = &[];
		}
		if self.touch && self.mode == Mode::Hex && !self.binary && self.hex_source.is_none() {
			// A text viewed as hex: the pill switches back to its text.
			spec.modes = match self.kind {
				Kind::Code => &[Mode::Hex, Mode::Text],
				Kind::Markdown | Kind::Vector => &[Mode::Hex, Mode::Source],
				_ => &[],
			};
		}
		if self.table && self.kind == Kind::Code && matches!(self.mode, Mode::Text | Mode::Table) {
			// The table leads: the view the file opens in.
			spec.modes = &[Mode::Table, Mode::Text];
		}
		// The host's mode keys switch the view's own modes, not to its table.
		let keys = if spec.modes.contains(&Mode::Table) {
			String::new()
		} else {
			A::mode_keys()
		};
		let old = self.chrome.replace(spec);
		let keys_old = std::mem::replace(&mut self.mode_keys, keys.clone());
		if old == Some(spec) && keys_old == keys {
			return;
		}
		ui.set_attr(self.root, "data-kind", kind_name(spec.kind));
		ui.set_attr(self.root, "data-mode", spec.mode.name());
		ui.toggle_class(self.tools, "ed-off", !spec.tools);
		self.fitting.widths = None;
		self.sync_mode_toggle(ui, spec, &keys);
		if let (Some(old), Some(seg)) = (old, self.seg)
			&& old.modes == spec.modes
			&& keys_old == keys
		{
			seg.set_value(ui, spec.mode.name());
			return;
		}
		self.seg = None;
		ui.clear_children(self.modes);
		if spec.modes.is_empty() {
			return;
		}
		let id = self.id;
		let mut seg = Segmented::<A>::default().value(spec.mode.name()).on_change(
			move |app: &mut A, value: &str| {
				if let Some(mode) = Mode::parse(value) {
					app.mode(id, mode);
				}
			},
		);
		for &mode in spec.modes {
			seg = if self.touch {
				// A thumb reads words: Preview | Source, Picture | Source.
				seg.option(mode.name(), touch_label(spec.kind, mode))
			} else {
				seg.icon_option(mode.name(), mode_icon(mode), mode_title(mode_label(mode), &keys))
			};
		}
		let handle = seg.mount(ui, self.modes);
		ui.add_class(handle.root, "mode-seg");
		ui.set_attr(handle.root, "aria-label", "View");
		self.seg = Some(handle);
	}

	/// Syncs the folded mode control: one button switching to the mode
	/// not shown (`Show Source`, with the host's keys appended by
	/// [`mode_title`]), shown instead of the control when the block is
	/// narrow ([`fit::Step::Compact`]).
	fn sync_mode_toggle<A: EditorHost>(&self, ui: &mut Ui<A>, spec: Chrome, keys: &str) {
		ui.clear_children(self.mode_t);
		let Some(&next) = spec.modes.iter().find(|&&m| m != spec.mode) else {
			return;
		};
		let id = self.id;
		let label = format!("Show {}", mode_label(next));
		let title = mode_title(&label, keys);
		let r = ui!(ui, self.mode_t =>
			<button class="icon-btn" title={title} aria-label={label}
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| app.mode(id, next)}/>
		);
		Component::<A>::mount(mode_icon(next), ui, r.root);
	}

	/// Syncs the card (skeleton, failure, metadata) and the load hairline.
	fn sync_load<A: EditorHost>(&mut self, ui: &mut Ui<A>, status: &Status, now: f64) {
		ui.clear_children(self.card);
		ui.remove_class(self.card, "skeleton-on");
		ui.remove_class(self.card, "skeleton");
		let id = self.id;
		let (width, busy) = match status.load {
			Load::Opening => (0.0, true),
			Load::Loading { done, total } if total > 0 => {
				#[expect(clippy::cast_precision_loss, reason = "a percentage")]
				let pct = (done as f64 / total as f64 * 100.0).clamp(4.0, 100.0);
				(pct, true)
			},
			Load::Loading { .. } => (4.0, true),
			Load::Ready | Load::Failed(_) => (0.0, false),
		};
		ui.toggle_class(self.prog, "on", busy);
		#[expect(clippy::cast_possible_truncation, reason = "a percentage")]
		let width = Length::Percent(width as f32);
		ui.style(self.prog).set(P::Width, width);
		ui.toggle_class(self.root, "loading", busy && self.shows_skeleton());
		match &status.load {
			Load::Opening | Load::Loading { .. } if self.shows_skeleton() => {
				// Skeleton rows at the text's rhythm, shown only past the
				// delay so quick loads never flash it.
				ui.add_class(self.card, "skeleton");
				self.opening = Some(now);
				let widths = [62.0, 48.0, 71.0, 35.0, 0.0, 58.0, 44.0, 66.0, 27.0, 53.0, 0.0, 40.0];
				for w in widths {
					let row = ui!(ui, self.card => <div class="ed-skel"/>).root;
					ui.style(row).var("--w", Length::Percent(w));
				}
			},
			Load::Failed(failure) => {
				self.opening = None;
				let (title, action) = failure_text(failure);
				let r = ui!(ui, self.card =>
					<div class="ed-err" role="alert">
						<span class="ed-err-ic"><i:warn/></span>
						<div class="ed-err-t">{title}</div>
						<div class="ed-err-s">{failure.detail.clone()}</div>
						<div ref=row class="ed-err-row"/>
					</div>
				);
				for (label, action, quiet) in action {
					// A phone opens elsewhere through the share sheet, and has no
					// Finder to reveal in.
					let (label, action) = match action {
						FileAction::OpenOutside if self.touch => ("Open in…", FileAction::Share),
						action => (label, action),
					};
					if self.touch && action == FileAction::Reveal {
						continue;
					}
					let b = ui!(ui, r.row =>
						<button class="btn sm" class:quiet={quiet} on:click={move |app: &mut A, _| app.action(id, action)}>{label}</button>
					)
					.root;
					let _ = b;
				}
			},
			Load::Ready
				if matches!(self.kind, Kind::External | Kind::Unsupported)
					&& self.mode == Mode::Card =>
			{
				self.opening = None;
				self.metadata_card(ui, status, None);
			},
			Load::Ready if self.mode == Mode::External => {
				self.opening = None;
				if let Some(reason) = self.media.external().and_then(ExternalView::unavailable) {
					let reason = reason.to_owned();
					self.metadata_card(ui, status, Some(&reason));
				}
			},
			_ => self.opening = None,
		}
		let shown = !ui.children(self.card).is_empty();
		ui.toggle_class(self.card, "on", shown);
	}

	/// Whether the loading state shows skeleton rows (text) rather than a
	/// quiet card (images show their own placeholder).
	const fn shows_skeleton(&self) -> bool {
		self.mode.is_text() || matches!(self.mode, Mode::Hex)
	}

	/// The metadata card of a file no view here shows (`reason`: why the
	/// platform's reader or player cannot show it here).
	fn metadata_card<A: EditorHost>(&self, ui: &mut Ui<A>, status: &Status, reason: Option<&str>) {
		let id = self.id;
		let name = Path::new(&status.path)
			.file_name()
			.map_or_else(|| status.path.clone(), |n| n.to_string_lossy().into_owned());
		let kind = Path::new(&status.path).extension().map_or_else(
			|| String::from("File"),
			|e| format!("{} file", e.to_string_lossy().to_uppercase()),
		);
		let size = status.size.map_or_default(human_size);
		let modified = status.modified.clone().unwrap_or_default();
		let note = match reason {
			Some(reason) if !reason.is_empty() && self.touch => {
				format!("{}. Open it in another app, or read its bytes.", reason.trim_end_matches('.'))
			},
			Some(reason) if !reason.is_empty() => {
				format!("{}. Plays in the default app.", reason.trim_end_matches('.'))
			},
			_ if self.touch => {
				String::from("Tern can't draw this. Open it in another app, or read its bytes.")
			},
			_ if self.kind == Kind::External => String::from("Plays in the default app."),
			_ => String::from("No preview for this format."),
		};
		if self.touch {
			// A phone has no default app or Finder: the share sheet's Open in…
			// and the bytes.
			ui!(ui, self.card =>
				<div class="ed-meta">
					<span class="ed-meta-ic"><i:file/></span>
					<div class="ed-meta-t">{name}</div>
					<dl class="ed-meta-dl">
						<dt>"Kind"</dt><dd>{kind}</dd>
						<dt>"Size"</dt><dd>{size}</dd>
						<dt>"Modified"</dt><dd>{modified}</dd>
					</dl>
					<div class="ed-meta-note">{note}</div>
					<div class="ed-err-row">
						<button class="btn ed-ph-open tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::Share)}>"Open in…"</button>
						<button class="btn quiet tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::ViewAsHex)}>"View as hex"</button>
					</div>
				</div>
			);
			return;
		}
		ui!(ui, self.card =>
			<div class="ed-meta">
				<span class="ed-meta-ic"><i:file/></span>
				<div class="ed-meta-t">{name}</div>
				<dl class="ed-meta-dl">
					<dt>"Kind"</dt><dd>{kind}</dd>
					<dt>"Size"</dt><dd>{size}</dd>
					<dt>"Modified"</dt><dd>{modified}</dd>
				</dl>
				<div class="ed-meta-note">{note}</div>
				<div class="ed-err-row">
					<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::OpenOutside)}>"Open in default app"</button>
					<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::Reveal)}>"Reveal"</button>
					<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::ViewAsHex)}>"View as hex"</button>
				</div>
			</div>
		);
	}

	/// Syncs the conflict, deleted and save-failed bars.
	fn sync_bar<A: EditorHost>(&mut self, ui: &mut Ui<A>, bar: Bar, failed: Option<&SaveFailed>) {
		ui.clear_children(self.bars);
		ui.toggle_class(self.root, "barred", bar != Bar::None || failed.is_some());
		let id = self.id;
		if let Some(failed) = failed {
			let r = ui!(ui, self.bars =>
				<div class="ed-conflict failed" role="alert">
					<span class="ed-bar-ic"><i:warn/></span>
					<span class="ed-bar-t">"Couldn't save."</span>
					<span class="ed-bar-d">{failed.message.clone()}</span>
					<span class="ed-sp"/>
					<span ref=fix/>
					<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::SaveAs)}>"Save As…"</button>
				</div>
			);
			if failed.missing_parent {
				ui!(ui, r.fix =>
					<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::CreateFolders)}>"Create folders"</button>
				);
			} else {
				ui!(ui, r.fix =>
					<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::Retry)}>"Retry"</button>
				);
			}
		}
		// A finger's card (or none): the strip only on the desktop.
		if self.disk_card(ui, if self.touch { bar } else { Bar::None }) {
			return;
		}
		match bar {
			Bar::None => {},
			Bar::Conflict => {
				ui!(ui, self.bars =>
					<div class="ed-conflict" role="alert">
						<span class="ed-bar-ic"><i:warn/></span>
						<span class="ed-bar-t">"Changed on disk since you edited it."</span>
						<span class="ed-sp"/>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::Compare)}>"Compare"</button>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::KeepMine)}>"Keep mine"</button>
						<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::UseDisk)}>"Use disk version"</button>
					</div>
				);
			},
			Bar::Deleted { dirty } => {
				let r = ui!(ui, self.bars =>
					<div class="ed-conflict deleted" role="alert">
						<span class="ed-bar-ic"><i:trash/></span>
						<span class="ed-bar-t">"Deleted on disk."</span>
						<span class="ed-sp"/>
						<span ref=keep/>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::Close)}>"Close"</button>
					</div>
				);
				if dirty {
					ui!(ui, r.keep =>
						<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::Recreate)}>"Save to recreate"<Kbds keys={&["⌘", "S"]}/></button>
					);
				}
			},
		}
	}

	/// Syncs the toolbar chips; returns the "Updated from disk" chip when
	/// it was mounted now.
	fn sync_chips<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		status: &Status,
		old: Option<&Status>,
	) -> Option<NodeId> {
		let same = old.is_some_and(|o| {
			o.new_file == status.new_file
				&& o.read_only == status.read_only
				&& o.restored == status.restored
				&& o.updated == status.updated
				&& o.fallback == status.fallback
				&& o.large == status.large
		});
		if same {
			return None;
		}
		ui.clear_children(self.chips);
		let id = self.id;
		if let Some(reason) = &status.read_only {
			let chip = Chip::default()
				.class("ed-chip")
				.icon(Icon::Lock)
				.title(reason.clone())
				.mount(ui, self.chips)
				.root;
			ui.add_class(chip, "lock");
			ui.set_attr(chip, "role", "img");
			ui.set_attr(chip, "aria-label", "Read-only");
		}
		if status.new_file {
			Chip::default()
				.class("ed-chip")
				.label("New file")
				.title("Saving creates it  ⌘S")
				.mount(ui, self.chips);
		}
		if let Some(name) = &status.fallback {
			let chip = ui!(ui, self.chips =>
				<button class="ed-chip warn" on:click={move |app: &mut A, ev| encoding_menu(app, id, ev)}/>
			)
			.root;
			Chip::<A>::default()
				.tone(ChipTone::Warning)
				.label(format!("Opened as {name}"))
				.title("Not valid UTF-8: reopen with another encoding")
				.mount_into(ui, chip);
			Component::<A>::mount(Icon::Chev, ui, chip);
		}
		if let Some(reason) = &status.large {
			Chip::default()
				.class("ed-chip")
				.label("Large file — some features off")
				.title(reason.clone())
				.mount(ui, self.chips);
		}
		if status.restored {
			let chip = Chip::default()
				.class("ed-chip")
				.tone(ChipTone::Accent)
				.label("Restored unsaved changes")
				.title("Unsaved changes kept from your last session · Discard in ⋯")
				.mount(ui, self.chips)
				.root;
			ui.add_class(chip, "accent");
		}
		status.updated.then(|| {
			let chip = Chip::default()
				.class("ed-chip")
				.label("Updated from disk")
				.mount(ui, self.chips)
				.root;
			ui.add_class(chip, "updated");
			chip
		})
	}
}

/// Applies `prefs` to `code` (Markdown source gets the prose line height
/// and wraps with prose).
fn apply_prefs<A: 'static>(
	ui: &mut Ui<A>,
	code: &mut CodeView,
	doc: &Document,
	prefs: Prefs,
	kind: Kind,
) {
	code.set_font(ui, prefs.font);
	code.set_cell_width(ui, prefs.cell_width);
	code.set_line_numbers(ui, prefs.line_numbers);
	code.set_cursor(ui, prefs.cursor);
	ui.set_ime(code.root(), prefs.ime);
	code.set_line_height(
		ui,
		if kind == Kind::Markdown {
			PROSE_LINE_HEIGHT
		} else {
			prefs.line_height
		},
	);
	code.set_wrap(
		ui,
		doc,
		if prefs.wrap {
			WrapMode::Whitespace
		} else {
			WrapMode::Never
		},
	);
}

/// How the toolbar fits its room ([`FileView::fit_bar`]).
struct Fitting {
	/// The parts it measures.
	parts:  fit::Parts,
	/// Their natural widths; `None` once the content changed (measured
	/// again at the next tick).
	widths: Option<fit::Widths>,
	/// The room and the facts' length last fitted.
	seen:   Option<(f32, usize)>,
	/// The step applied.
	step:   fit::Step,
	/// The facts' length (mono cells).
	facts:  usize,
	/// The folder crumbs shown.
	trail:  fit::Trail,
}

impl Fitting {
	/// Shows the folder crumbs `trail` says, `…` in place of the rest.
	fn show_trail<A: 'static>(&mut self, ui: &mut Ui<A>, trail: fit::Trail) {
		if self.trail == trail {
			return;
		}
		self.trail = trail;
		let (steps, gap) = (&self.parts.steps, self.parts.gap);
		let n = steps.len();
		for (i, &step) in steps.iter().enumerate() {
			ui.toggle_class(step, "cut", !trail.shows(i, n));
		}
		if trail.gap
			&& let Some(parent) = ui.parent(gap)
		{
			ui.insert_before(parent, gap, steps.get(n - trail.tail).copied());
		}
		ui.toggle_class(gap, "on", trail.gap);
	}
}

/// What a file block's toolbar shows for a kind in a mode: the one place
/// that decides it ([`FileView::apply_chrome`]). The `⋯` menu is built from
/// the same kind and mode when it opens ([`FileView::more_entries`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chrome {
	/// What the file is.
	kind:  Kind,
	/// How it is shown.
	mode:  Mode,
	/// The mode control's options, in order (empty: no control).
	modes: &'static [Mode],
	/// The shown view's own tools (the image's zoom menu and `ⓘ`) show.
	tools: bool,
}

/// The toolbar spec for `kind` shown in `mode` (`rendered`: Markdown lists
/// Rendered first). The mode control offers only the kind's everyday
/// views; hex and the metadata card are `⋯` choices, and while one of them
/// shows the control steps aside. Its tooltips carry the host's mode-toggle
/// keys ([`mode_title`]).
const fn chrome(kind: Kind, mode: Mode, rendered: bool) -> Chrome {
	let modes: &'static [Mode] = match kind {
		Kind::Markdown if rendered => &[Mode::Rendered, Mode::Source],
		Kind::Markdown => &[Mode::Source, Mode::Rendered],
		Kind::Vector => &[Mode::Image, Mode::Source],
		Kind::Model => &[Mode::Model, Mode::Text],
		_ => &[],
	};
	// Each kind's modes are its everyday views: one of them shows.
	let offered =
		matches!(mode, Mode::Rendered | Mode::Source | Mode::Image | Mode::Model | Mode::Text)
			&& !modes.is_empty();
	Chrome {
		kind,
		mode,
		modes: if offered { modes } else { &[] },
		tools: matches!(mode, Mode::Image | Mode::Model),
	}
}

/// Tooltip `base` (the mode control's wording) with the host's mode-toggle
/// keys `keys` appended ([`EditorHost::mode_keys`]): `Rendered or source
/// Ctrl+E`, or `base` alone when no key runs the toggle.
fn mode_title(base: &str, keys: &str) -> String {
	if keys.is_empty() {
		base.to_owned()
	} else {
		format!("{base}  {keys}")
	}
}

/// How many monospace cells `text` takes (wide characters take two).
fn cells(text: &str) -> usize {
	xutf::width_str(text)
}

/// The kind's `data-kind` value (styles).
const fn kind_name(kind: Kind) -> &'static str {
	match kind {
		Kind::Code => "code",
		Kind::Markdown => "markdown",
		Kind::Image => "image",
		Kind::Vector => "svg",
		Kind::Model => "model",
		Kind::Hex => "hex",
		Kind::External => "external",
		Kind::Unsupported => "unsupported",
		Kind::Document => "document",
	}
}

/// A mode's icon on the mode control and its folded toggle.
const fn mode_icon(mode: Mode) -> stencil_icons::Icon {
	match mode {
		Mode::Rendered => stencil_icons::Icon::Eye,
		Mode::Image => stencil_icons::Icon::Image,
		Mode::Model => stencil_icons::Icon::Cube,
		Mode::Table => stencil_icons::Icon::Table,
		Mode::Document => stencil_icons::Icon::Doc,
		_ => stencil_icons::Icon::Code,
	}
}

/// A mode's word on a finger's mode switch (the pill's `Preview | Source`).
const fn touch_label(kind: Kind, mode: Mode) -> &'static str {
	match mode {
		Mode::Rendered => "Preview",
		Mode::Image if matches!(kind, Kind::Vector) => "Picture",
		_ => mode_label(mode),
	}
}

/// Mounts the phone's parts of the toolbar ([`TouchParts`], hidden until
/// [`FileView::set_touch`]): Find into its lead `lead`, Save and Edit at
/// the end of `bar`.
fn mount_touch_parts<A: EditorHost>(
	ui: &mut Ui<A>,
	id: u64,
	lead: NodeId,
	bar: NodeId,
) -> TouchParts {
	let find = IconButton::default()
		.icon(Icon::Search)
		.label("Find")
		.mount(ui, lead);
	ui.add_class(find, "ed-ph");
	ui.add_class(find, "ed-ph-find");
	ui.set_attr(find, "hidden", true);
	if let Some(&first) = ui.children(lead).first()
		&& first != find
	{
		ui.insert_before(lead, find, Some(first));
	}
	ui.on(find, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
	ui.on(find, EventKind::Click, move |app: &mut A, _| touch_find(app, id));
	let r = ui!(ui, bar =>
		<span class="ed-ph ed-ph-end">
			<button ref=share class="ed-ph-share" hidden aria-label="Share"
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| app.action(id, FileAction::Share)}><i:share/></button>
			<button ref=info class="ed-ph-info" hidden aria-label="Info"
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| app.action(id, FileAction::Info)}><i:info/></button>
			<button ref=save class="ed-ph-save" hidden aria-label="Save"
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| app.action(id, FileAction::Save)}>"Save"</button>
			<button ref=edit class="ed-ph-edit" hidden aria-label="Edit"
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| touch_edit(app, id)}><i:pen/>"Edit"</button>
		</span>
	);
	TouchParts { find, save: r.save, edit: r.edit, info: r.info, share: r.share }
}

/// The pill's Find: the shown view's find bar, with its replace row in an
/// editable text.
fn touch_find<A: EditorHost>(app: &mut A, id: u64) {
	let text = {
		let Some(EditorMut { ui, view, doc }) = app.editor(id) else {
			return;
		};
		if matches!(view.mode, Mode::Text | Mode::Source) {
			Some(view.shown.as_ref().is_none_or(|s| s.read_only.is_none()))
		} else {
			view.open_find(ui, doc.as_deref());
			None
		}
	};
	if let Some(replace) = text {
		app.feel(stencil_code::Feel::Light);
		stencil_code::run_chord(app, id, 0, stencil_code::keys::Chord::Find(replace));
	}
}

/// Undoes (`redo`: redoes) block `id`'s last edit in the shown text view,
/// as ⌘Z (⇧⌘Z) does: a phone's Undo and Redo in its top bar.
pub fn undo<A: EditorHost>(app: &mut A, id: u64, redo: bool) {
	let rendered = app
		.editor(id)
		.is_some_and(|e| e.view.mode == Mode::Rendered);
	if rendered {
		crate::markdown::history_step(app, id, redo);
	} else {
		let chord = if redo {
			stencil_code::keys::Chord::Redo
		} else {
			stencil_code::keys::Chord::Undo
		};
		stencil_code::run_chord(app, id, 0, chord);
	}
}

/// The pill's Edit: the caret at the top line, the keyboard up.
fn touch_edit<A: EditorHost>(app: &mut A, id: u64) {
	{
		let Some(EditorMut { ui, view, doc: Some(doc) }) = app.editor(id) else {
			return;
		};
		view.begin_edit(ui, &doc);
	}
	app.feel(stencil_code::Feel::Light);
}

/// A mode's name: the mode control's tooltips, the `⋯` menu's rows.
const fn mode_label(mode: Mode) -> &'static str {
	match mode {
		Mode::Text => "Text",
		Mode::Rendered => "Rendered",
		Mode::Source => "Source",
		Mode::Image => "Image",
		Mode::Model => "Model",
		Mode::Hex => "Hex",
		Mode::External => "Preview",
		Mode::Card => "Info",
		Mode::Table => "Table",
		Mode::Document => "Document",
	}
}

/// A failure card's title and its buttons (label, action, quiet).
fn failure_text(failure: &Failure) -> (String, Vec<(&'static str, FileAction, bool)>) {
	match failure.kind {
		FailureKind::NotFound => {
			(String::from("File not found"), vec![("Close", FileAction::Close, true)])
		},
		FailureKind::Denied => (String::from("Permission denied"), vec![
			("Try again", FileAction::Retry, false),
			("Reveal", FileAction::Reveal, true),
		]),
		FailureKind::IsDirectory => {
			(String::from("This is a folder"), vec![("Close", FileAction::Close, true)])
		},
		FailureKind::TooLarge(size) => {
			(format!("Too large to preview ({})", human_size(size)), vec![
				("Open in default app", FileAction::OpenOutside, false),
				("View as hex", FileAction::ViewAsHex, true),
			])
		},
		FailureKind::Unsupported => (String::from("Unsupported image format"), vec![
			("Open in default app", FileAction::OpenOutside, false),
			("View as hex", FileAction::ViewAsHex, true),
		]),
		FailureKind::Disconnected => {
			(String::from("Host disconnected"), vec![("Try again", FileAction::Retry, false)])
		},
		FailureKind::Other => (String::from("Couldn't open the file"), vec![
			("Try again", FileAction::Retry, false),
			("Open in default app", FileAction::OpenOutside, true),
		]),
	}
}

/// Logs what changed between two statuses of a block's file: the load
/// state, the disk bar, saves, reloads and the limits that apply.
fn log_status(old: &Status, new: &Status) {
	let path = new.path.as_str();
	if std::mem::discriminant(&old.load) != std::mem::discriminant(&new.load) {
		match &new.load {
			Load::Failed(failure) => tracing::warn!(
				path,
				kind = ?failure.kind,
				detail = %failure.detail,
				"the file cannot be shown"
			),
			load => tracing::debug!(path, ?load, "load state changed"),
		}
	}
	if old.bar != new.bar {
		tracing::debug!(path, bar = ?new.bar, "disk bar changed");
	}
	if old.saving != new.saving {
		tracing::debug!(path, saving = new.saving, "save state changed");
	}
	if let Some(failed) = &new.save_failed
		&& old.save_failed.as_ref() != Some(failed)
	{
		tracing::error!(
			path,
			error = %failed.message,
			missing_parent = failed.missing_parent,
			"save failed"
		);
	}
	if new.updated && !old.updated {
		tracing::debug!(path, "reloaded after a change on disk");
	}
	if new.fallback.is_some() && old.fallback != new.fallback {
		tracing::debug!(path, encoding = ?new.fallback, "decoded with a fallback encoding");
	}
	if new.large.is_some() && old.large != new.large {
		tracing::info!(path, reason = ?new.large, size = ?new.size, "large file limits engaged");
	}
}

/// `bytes` as people read sizes: `812 B`, `2.4 KB`, `18 MB`, `1.2 GB`
/// (decimal units, as Finder shows them).
pub fn human_size(bytes: u64) -> String {
	const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
	if bytes < 1000 {
		return format!("{bytes} B");
	}
	#[expect(clippy::cast_precision_loss, reason = "a display value")]
	let mut value = bytes as f64 / 1000.0;
	let mut unit = 0;
	while value >= 1000.0 && unit < UNITS.len() - 1 {
		value /= 1000.0;
		unit += 1;
	}
	if value < 10.0 {
		format!("{value:.1} {}", UNITS[unit])
	} else {
		format!("{value:.0} {}", UNITS[unit])
	}
}

/// Replaces element `node`'s text (no text node while empty).
fn set_text<A: 'static>(ui: &mut Ui<A>, node: NodeId, text: &str) {
	ui.clear_children(node);
	if !text.is_empty() {
		ui.append_text(node, text);
	}
}

/// Moves block `id` to its next git change (`back`: the previous one),
/// wrapping: the git chip and the host's palette commands.
pub fn step_change<A: EditorHost>(app: &mut A, id: u64, back: bool) {
	let moved = match app.editor(id) {
		Some(crate::EditorMut { ui, view, doc: Some(doc) }) => view.step_change(ui, &doc, back),
		_ => false,
	};
	if moved {
		app.selection_changed(id);
	}
}

/// Leaves the location field: the location shows as text again.
fn close_location<A: EditorHost>(app: &mut A, id: u64) {
	if let Some(e) = app.editor(id) {
		e.ui.remove_class(e.view.bar, "loc-edit");
	}
}

/// The location field's keys: ⏎ opens the typed path in this block, or
/// goes to `:line[:col]`; Esc puts the path back. Either way the text takes
/// focus again.
fn location_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let key = ev.key;
	let Some(e) = app.editor(id) else {
		return;
	};
	let field = e.view.loc_in;
	match key {
		Some(Key::Enter) => {
			ev.prevent();
			let text = e.ui.input_value(field).to_owned();
			e.ui.remove_class(e.view.bar, "loc-edit");
			e.view.focus(e.ui);
			drop(e);
			if let Some(target) = location_target(&text) {
				app.open(id, &target, stencil_ui::Modifiers::default());
			}
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			e.ui.remove_class(e.view.bar, "loc-edit");
			e.view.focus(e.ui);
		},
		_ => {},
	}
}

/// What the location field's text asks for: `:line[:col]` in this file,
/// else a path (with an optional `:line[:col]` suffix).
pub fn location_target(text: &str) -> Option<OpenTarget> {
	let text = text.trim();
	if text.is_empty() {
		return None;
	}
	let (path, line, col) = split_position(text);
	Some(OpenTarget::Path { path: path.to_owned(), line, col, fragment: None })
}

/// Splits `path[:line[:col]]` or `path:start-end` (a range names its first
/// line; a bare `:line[:col]` has an empty path).
pub fn split_position(text: &str) -> (&str, Option<u32>, Option<u32>) {
	let mut parts = text.rsplitn(3, ':');
	let last = parts.next().unwrap_or_default();
	let mid = parts.next();
	let first = parts.next();
	let number = last.parse::<u32>().ok();
	match (first, mid, number) {
		(Some(path), Some(line), Some(col)) if line.parse::<u32>().is_ok() => {
			(path, line.parse().ok(), Some(col))
		},
		(_, Some(_), _) if let Some(line) = number.or_else(|| range_start(last)) => {
			let cut = text.len() - last.len() - 1;
			(&text[..cut], Some(line), None)
		},
		_ => (text, None, None),
	}
}

/// Whether `target` starts with a URL scheme.
///
/// A scheme (RFC 3986) is a letter, then letters, digits, `+`, `-` or `.`,
/// then `:`. A single letter is a
/// Windows drive (`C:\x`, `C:/x`), so a path; so is a file name with an
/// extension and only a position after the colon (`notes.md:3`,
/// `a.rs:10:5`, `a.rs:10-20`, see [`split_position`]): it reads like a
/// scheme, but no URL is a dotted scheme followed by nothing but numbers.
pub fn has_scheme(target: &str) -> bool {
	target.split_once(':').is_some_and(|(scheme, _)| {
		scheme.len() > 1
			&& scheme.starts_with(|c: char| c.is_ascii_alphabetic())
			&& scheme
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
			&& !(scheme.contains('.') && file_position(target, scheme))
	})
}

/// Whether `target` is the file name `name` then only a `:line[:col]` or
/// `:start-end` position (and maybe a `#fragment`).
fn file_position(target: &str, name: &str) -> bool {
	let target = target.split_once('#').map_or(target, |(t, _)| t);
	let (path, line, _) = split_position(target);
	line.is_some() && path == name
}

/// The path, line and column a link `href` without a scheme names: the path
/// is `%XX`-decoded, its `:line[:col]` suffix or else the `#L12`, `#L12C4`
/// or `#12` fragment gives the position.
pub fn path_link(href: &str) -> (String, Option<u32>, Option<u32>) {
	let (path, fragment) = href
		.split_once('#')
		.map_or((href, None), |(p, f)| (p, Some(f)));
	let path = percent_decode(path).unwrap_or_else(|| path.to_owned());
	let (path, line, col) = split_position(&path);
	if line.is_some() {
		return (path.to_owned(), line, col);
	}
	let (line, col) = fragment.map_or_default(fragment_position);
	(path.to_owned(), line, col)
}

/// The first line of a `start-end` range (`10-20`).
fn range_start(range: &str) -> Option<u32> {
	let (start, end) = range.split_once('-')?;
	end.parse::<u32>().ok()?;
	start.parse().ok()
}

/// The line and column a URL fragment names (`L12`, `L12C4`, `12`, `L12:4`;
/// a range `L10-L20` or `L10-20` names its first line); none for any other
/// fragment.
pub fn fragment_position(fragment: &str) -> (Option<u32>, Option<u32>) {
	let f = fragment.trim_start_matches(['L', 'l']);
	let f = f.split_once('-').map_or(f, |(start, _)| start);
	let (line, col) = f
		.split_once(['C', 'c', ':'])
		.map_or((f, None), |(l, c)| (l, Some(c)));
	(line.parse().ok(), col.and_then(|c| c.parse().ok()))
}

/// `s` with its `%XX` escapes decoded; `None` when that is not UTF-8.
pub fn percent_decode(s: &str) -> Option<String> {
	let bytes = s.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		let hex = |b: u8| char::from(b).to_digit(16);
		if bytes[i] == b'%'
			&& let (Some(h), Some(l)) =
				(bytes.get(i + 1).and_then(|&b| hex(b)), bytes.get(i + 2).and_then(|&b| hex(b)))
		{
			out.push(u8::try_from(h * 16 + l).unwrap_or(b'?'));
			i += 3;
		} else {
			out.push(bytes[i]);
			i += 1;
		}
	}
	String::from_utf8(out).ok()
}

/// A `file://` URL's path as a local path: on Windows `/C:/x` (or `/C:\x`)
/// names the drive's `C:/x`.
pub fn drive_path(path: &str) -> &str {
	let bytes = path.as_bytes();
	if bytes.len() >= 3
		&& bytes[0] == b'/'
		&& bytes[1].is_ascii_alphabetic()
		&& bytes[2] == b':'
		&& bytes.get(3).is_none_or(|&b| b == b'/' || b == b'\\')
	{
		&path[1..]
	} else {
		path
	}
}

/// The `⋯` button: the host shows [`FileView::more_entries`] under it, and
/// the button toggles it.
fn more_menu<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let rect = app.ui().rect(ev.current);
	app.menu(id, rect.x, rect.y + rect.h + 4.0, MenuContext::More { invoker: Some(ev.current) });
}

/// A secondary press on the toolbar (⌃-click on Apple systems) asks the
/// host for a menu where it landed: a folder crumb's ([`MenuContext::Folder`])
/// or, anywhere else, the block's ([`MenuContext::Block`]). It listens in
/// the capture phase, ahead of the controls that keep their presses, and
/// takes the press so nothing under it also acts on it; the location field
/// keeps its own.
fn bar_press<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let secondary = ev.button == PointerButton::Secondary
		|| (Keymap::HOST.ctrl_click_is_secondary()
			&& ev.button == PointerButton::Primary
			&& ev.mods.secondary);
	if !secondary {
		return;
	}
	let Some(EditorMut { ui, view, .. }) = app.editor(id) else {
		return;
	};
	if ui.closest(ev.target, "input").is_some() {
		return;
	}
	let folder = ui
		.closest(ev.target, ".ed-crumb")
		.and_then(|crumb| view.crumbs.iter().position(|&c| c == crumb));
	ev.stop();
	ev.prevent();
	ui.deny_click();
	app.menu(id, ev.x, ev.y, folder.map_or(MenuContext::Block, MenuContext::Folder));
}

impl FileView {
	/// The `⋯` menu's rows for the file's kind and mode: the mode
	/// control's choices first (radio rows; the control may be folded),
	/// then the file's actions.
	pub fn more_entries(&self, doc: Option<&Document>) -> Vec<MenuEntry> {
		let mut rows = Vec::new();
		if let Some(spec) = self.chrome.filter(|c| !c.modes.is_empty()) {
			for &mode in spec.modes {
				rows.push(
					MenuEntry::new(mode_label(mode), FileAction::Show(mode)).radio(mode == spec.mode),
				);
			}
			rows.push(MenuEntry::separator());
		}
		if self.shown.as_ref().is_some_and(|s| s.note) {
			rows.push(MenuEntry::new("Save As…", FileAction::SaveAs));
			rows.push(MenuEntry::new("Copy as Markdown", FileAction::CopyAsMarkdown));
			return rows;
		}
		// A text model's source is a buffer like any text.
		let text = (self.kind.is_text() && self.mode != Mode::Hex)
			|| (self.kind == Kind::Model && self.mode == Mode::Text);
		if text {
			rows.push(MenuEntry::new("Save", FileAction::Save));
			rows.push(MenuEntry::new("Save As…", FileAction::SaveAs));
			// Only when there is something to revert: unsaved edits, or a
			// file that changed or went on disk.
			let diverged = self
				.shown
				.as_ref()
				.is_some_and(|s| s.dirty || s.bar != Bar::None);
			rows.push(MenuEntry::new("Revert to Saved", FileAction::Revert).enabled(diverged));
			rows.push(MenuEntry::separator());
			let stored = doc.map(|d| d.meta.stored);
			rows.push(MenuEntry::submenu(
				"Reopen with Encoding",
				encoding_entries(stored.map(|m| m.encoding)),
			));
			rows.push(MenuEntry::submenu("Line Endings", line_ending_entries(stored.map(|m| m.eol))));
			let wraps = self.code.as_ref().is_some_and(CodeView::wraps);
			rows.push(MenuEntry::new("Wrap Lines", FileAction::ToggleWrap).checked(wraps));
		}
		if self.kind == Kind::Document && self.mode == Mode::Hex {
			rows.push(MenuEntry::new("Show Document", FileAction::Show(Mode::Document)));
		}
		rows.push(if self.mode == Mode::Hex {
			MenuEntry::new("Open as Text Anyway", FileAction::ViewAsText)
		} else {
			MenuEntry::new("View as Hex", FileAction::ViewAsHex)
		});
		rows.push(MenuEntry::separator());
		rows.push(MenuEntry::new(stencil_platform::REVEAL, FileAction::Reveal));
		rows.push(MenuEntry::new("Open in Default App", FileAction::OpenOutside));
		rows.push(MenuEntry::new("Copy Path", FileAction::CopyPath));
		rows.push(MenuEntry::new("Copy Relative Path", FileAction::CopyRelativePath));
		if self.shown.as_ref().is_some_and(|s| s.restored) {
			rows.push(MenuEntry::separator());
			rows.push(MenuEntry::new("Discard Restored Changes", FileAction::Discard));
		}
		rows
	}
}

/// The byte offset of 0-based `line`, `col` (characters) in `text`,
/// clamped to the text.
pub fn offset_at(text: &stencil_textbuf::Rope, line: u32, col: u32) -> usize {
	let line = (line as usize).min(text.len_lines().saturating_sub(1));
	let start = text.line_to_byte(line);
	let chars = text.line(line);
	start + xutf::unit_offset::<xutf::Utf8, xutf::Utf32>(chars.as_bytes(), col as usize)
}

/// The 0-based line and column (characters) of byte offset `at` in
/// `text` (clamped to the text).
pub fn line_col(text: &stencil_textbuf::Rope, at: usize) -> (u32, u32) {
	let at = text.floor_char(at.min(text.len()));
	let line = text.byte_to_line(at);
	let start = text.line_to_byte(line);
	let col = text.byte_to_char(at) - text.byte_to_char(start);
	(u32::try_from(line).unwrap_or(u32::MAX), u32::try_from(col).unwrap_or(u32::MAX))
}

/// Encodings a reopen offers, by `encoding_rs` label and name.
pub const ENCODINGS: &[(&str, &str)] = &[
	("utf-8", "UTF-8"),
	("utf-16le", "UTF-16 LE"),
	("utf-16be", "UTF-16 BE"),
	("windows-1252", "Western (Windows 1252)"),
	("iso-8859-1", "Western (ISO Latin 1)"),
	("iso-8859-15", "Western (ISO Latin 9)"),
	("macintosh", "Western (Mac OS Roman)"),
	("windows-1250", "Central European (Windows 1250)"),
	("windows-1251", "Cyrillic (Windows 1251)"),
	("koi8-r", "Cyrillic (KOI8-R)"),
	("windows-1253", "Greek (Windows 1253)"),
	("windows-1254", "Turkish (Windows 1254)"),
	("windows-1255", "Hebrew (Windows 1255)"),
	("windows-1256", "Arabic (Windows 1256)"),
	("shift_jis", "Japanese (Shift JIS)"),
	("euc-jp", "Japanese (EUC)"),
	("euc-kr", "Korean (EUC)"),
	("gbk", "Chinese Simplified (GBK)"),
	("gb18030", "Chinese Simplified (GB 18030)"),
	("big5", "Chinese Traditional (Big5)"),
];

/// Converts every line break of block `id`'s text to `eol` as one
/// undoable edit, and makes `eol` what Enter inserts from now on
/// ([`FileAction::LineEndings`]).
pub fn convert_eol<A: EditorHost>(app: &mut A, id: u64, eol: stencil_textbuf::encoding::Eol) {
	use stencil_textbuf::{ChangeSet, EditKind, encoding::Eol};
	let _span = tracing::debug_span!("convert_eol", id, crlf = eol == Eol::CrLf).entered();
	let Some(mut e) = app.editor(id) else {
		return;
	};
	let Some(doc) = e.doc.as_mut() else {
		return;
	};
	let want = if eol == Eol::CrLf { "\r\n" } else { "\n" };
	let text = &doc.text;
	let mut changes = ChangeSet::builder(text.len());
	for line in 0..text.len_lines() {
		let end = text.line_range(line).end;
		let len = text.line_end_len(line);
		if len == 0 {
			continue;
		}
		let is = if len == 2 {
			"\r\n"
		} else if text.byte(end) == b'\r' {
			"\r"
		} else {
			"\n"
		};
		if is != want {
			changes.replace(end..end + len, want);
		}
	}
	let changes = changes.finish();
	doc.meta.stored.eol = eol;
	if changes.is_empty() {
		return;
	}
	// One undo group; views map their carets through the document's log.
	let tx = stencil_textbuf::Transaction {
		changes,
		before: stencil_textbuf::Selections::default(),
		after: stencil_textbuf::Selections::default(),
		kind: EditKind::Other,
		at_ms: e.ui.now,
	};
	doc.apply(&tx);
	drop(e);
	app.edited(id, &tx);
}

/// The encoding chip: the host's reopen menu under it, which the chip
/// toggles.
fn encoding_menu<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let rect = app.ui().rect(ev.current);
	app.menu(id, rect.x, rect.y + rect.h + 4.0, MenuContext::Encoding { invoker: Some(ev.current) });
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mode_control_follows_kind_and_mode() {
		// Another kind's options never linger: an image offers none, a
		// Markdown file its own, and hex steps the control aside.
		assert!(chrome(Kind::Image, Mode::Image, true).modes.is_empty());
		assert!(chrome(Kind::Image, Mode::Image, true).tools);
		assert_eq!(chrome(Kind::Markdown, Mode::Rendered, true).modes, &[
			Mode::Rendered,
			Mode::Source
		]);
		assert!(!chrome(Kind::Markdown, Mode::Rendered, true).tools);
		assert_eq!(chrome(Kind::Vector, Mode::Source, true).modes, &[Mode::Image, Mode::Source]);
		assert!(!chrome(Kind::Vector, Mode::Source, true).tools);
		assert!(chrome(Kind::Markdown, Mode::Hex, true).modes.is_empty());
		assert!(chrome(Kind::Code, Mode::Text, true).modes.is_empty());
	}

	#[test]
	fn positions_split_off_paths() {
		assert_eq!(split_position("src/a.rs"), ("src/a.rs", None, None));
		assert_eq!(split_position("src/a.rs:12"), ("src/a.rs", Some(12), None));
		assert_eq!(split_position("src/a.rs:12:4"), ("src/a.rs", Some(12), Some(4)));
		assert_eq!(split_position(":120"), ("", Some(120), None));
		assert_eq!(split_position(":120:8"), ("", Some(120), Some(8)));
		// A Windows drive or a URL-ish colon stays in the path.
		assert_eq!(split_position("C:/x"), ("C:/x", None, None));
		// A range names its first line; a half range is no position.
		assert_eq!(split_position("src/a.rs:10-20"), ("src/a.rs", Some(10), None));
		assert_eq!(split_position("src/a.rs:10-"), ("src/a.rs:10-", None, None));
	}

	#[test]
	fn links_without_a_scheme_are_paths() {
		assert!(has_scheme("https://stencil.so"));
		assert!(has_scheme("mailto:a@b.c"));
		assert!(has_scheme("file:///a"));
		assert!(!has_scheme("C:/x"));
		assert!(!has_scheme("C:\\x\\y.md"));
		assert!(!has_scheme("./a.md"));
		assert!(!has_scheme("docs/x.md:12"));
		assert!(!has_scheme("~/x"));
		assert!(!has_scheme("a.md#L3"));
		// A file name with a position is a path, not a `notes.md:` scheme.
		assert!(!has_scheme("notes.md:3"));
		assert!(!has_scheme("a.rs:10:5"));
		assert!(!has_scheme("a.rs:10-20"));
		assert!(!has_scheme("a.rs:7#L9"));
		// Schemes with numbers or a dotted name with more than a position stay.
		assert!(has_scheme("tel:5551234"));
		assert!(has_scheme("com.example.app:open"));
		assert!(has_scheme("x.y:1/2"));
	}

	#[test]
	fn path_links_carry_positions_and_escapes() {
		let link = |s| path_link(s);
		assert_eq!(link("./a.md"), ("./a.md".into(), None, None));
		assert_eq!(link("../b.md#L3"), ("../b.md".into(), Some(3), None));
		assert_eq!(link("b.md#L3C4"), ("b.md".into(), Some(3), Some(4)));
		assert_eq!(link("docs/x.md:12"), ("docs/x.md".into(), Some(12), None));
		assert_eq!(link("docs/x.md:12:5"), ("docs/x.md".into(), Some(12), Some(5)));
		assert_eq!(link("my%20docs/a%2Bb.md"), ("my docs/a+b.md".into(), None, None));
		assert_eq!(link("C:/x/y.md:7"), ("C:/x/y.md".into(), Some(7), None));
		assert_eq!(link("C:\\x\\y.md"), ("C:\\x\\y.md".into(), None, None));
		// A heading slug is not a position.
		assert_eq!(link("a.md#install"), ("a.md".into(), None, None));
		// The suffix wins over the fragment.
		assert_eq!(link("a.md:2#L9"), ("a.md".into(), Some(2), None));
		// Ranges open at their first line.
		assert_eq!(link("a.rs#L10-L20"), ("a.rs".into(), Some(10), None));
		assert_eq!(link("a.rs#L10-20"), ("a.rs".into(), Some(10), None));
		assert_eq!(link("a.rs:10-20"), ("a.rs".into(), Some(10), None));
	}

	#[test]
	fn file_url_drive_paths_lose_the_leading_slash() {
		assert_eq!(drive_path("/C:/Users/me"), "C:/Users/me");
		assert_eq!(drive_path("/c:"), "c:");
		assert_eq!(drive_path("/usr/bin"), "/usr/bin");
		assert_eq!(drive_path("/C:foo"), "/C:foo");
		assert_eq!(drive_path(r"/C:\Users\me"), r"C:\Users\me");
	}

	#[test]
	fn sizes_read_like_finder() {
		assert_eq!(human_size(812), "812 B");
		assert_eq!(human_size(2_400), "2.4 KB");
		assert_eq!(human_size(18_000_000), "18 MB");
		assert_eq!(human_size(1_200_000_000), "1.2 GB");
	}
}
