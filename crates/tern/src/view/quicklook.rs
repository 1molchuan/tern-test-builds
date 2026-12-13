//! Force-click peek.
//!
//! Force Touch on a path or a link in a file block's code view shows what it
//! names in a glass card anchored under its text, Quick Look style, without
//! leaving the block.
//!
//! A path peeks at its file, resolved as ⌘-click resolves it (against the
//! block's folder, on the block's host): text in a read-only code view with
//! the named line centered and flashed, Markdown rendered, images fitted,
//! PDF and media in the platform's reader on this machine, anything else
//! as its card. A file the window has open shows as the window has it
//! (unsaved text included); any other is read through its host's file hub,
//! at most [`TEXT_BYTES`] of text (to the last whole line, with a note).
//! Missing files and folders show the error card. A URL peeks at its page
//! in a web view (headless: the page's card).
//!
//! ⏎ or the header's Open opens the target as ⌘-click would (⌥: beside,
//! or a URL in a browser block); Esc, input outside it
//! (the kit popover layer) or opening closes the card. The card
//! holds keyboard focus while open (Tab cycles its Open button and text); a
//! click in its text selects for copying. Its view and page are hosted
//! under [`BLOCK`].
//!
//! The same card flies out of a file row of the Files pane while the
//! pointer rests on it ([`hover_row`], timed by `files::flyout`): right of
//! the pane, its top at the row's and a notch pointing at it, clamped
//! inside the stage. It holds no focus and has no Open button (a click on
//! the row glimpses the file); its header names the file, its `+adds
//! −dels` against git once known and a Peek chip. Its text comes from the
//! document the window holds open for it ([`file::hold_peek`]), with its
//! stored git versions, so the card marks the changes and, like a block
//! opened afresh, centers the first one ([`file::FirstChange`]).
//!
//! The Files pane's own card ([`hover_row`]) is one card for every row: it
//! moves from row to row as the pointer does, starting over on each
//! ([`FileView::restart`]) and reading a row's file only once the pointer
//! rested [`ROW_REST_MS`] on it, and when it hides ([`hide_row`]) its
//! shell leaves the document but is kept for the next row ([`Shell`]). A
//! card shown for another caller ([`open_row`]) is that caller's to
//! restyle, so it is mounted for it and removed when it closes.
//!
//! Bytes read through the hub are decoded off the UI thread ([`Prepare`]),
//! and Markdown is parsed there before it shows rendered ([`Preparse`]);
//! what a peek no longer open asked for is dropped.

use std::sync::Arc;

use stencil_code::{DocMut, Document, FileMeta, Kind, Mode, OpenTarget, work};
use stencil_editor::{
	EditorMut, Failure, FileView, Load, Status, human_size as human, markdown::Parsed,
};
use stencil_i18n::tr;
use stencil_kit::browser::{BrowserMut, BrowserView, Page, Tabs};
use stencil_textbuf::{Rope, encoding};
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Key, NodeId, TimerId, Ui, css::Property as P,
	gfx::Rect, ui,
};

use super::{
	Tern,
	file::{self, FileRef, Open, Where},
};

/// The id the peek's file view and web page are hosted under (no block
/// has it).
pub const BLOCK: u64 = u64::MAX - 1;
/// Most text a peek reads (bytes, cut back to the last whole line).
const TEXT_BYTES: u64 = 1 << 20;
/// Most bytes of an image a peek decodes; larger ones show their card.
const MEDIA_BYTES: u64 = 64 << 20;
/// Bytes of a binary the peek's hex view shows.
const HEX_BYTES: u64 = 64 << 10;
/// Shared shell and slot classes for both peek variants.
const CARD_SKIN: super::card::Skin<'static> =
	super::card::Skin { root: &["pop", "tn-ql"], body: "tn-ql-body", foot: "tn-ql-note" };

/// The card's size (px), before the viewport clamps it.
const WIDTH: f32 = 680.0;
/// See [`WIDTH`].
const HEIGHT: f32 = 420.0;
/// Gap between the card and the text it peeks from (px).
const GAP: f32 = 6.0;
/// Least gap between the card and the viewport's edges (px).
const EDGE: f32 = 8.0;
/// A row's card's size (CSS px, at the default font), before the stage
/// clamps it.
const ROW_WIDTH: f32 = 440.0;
/// See [`ROW_WIDTH`].
const ROW_HEIGHT: f32 = 300.0;
/// The narrowest a row's card gets before it does not open (CSS px).
const ROW_MIN_WIDTH: f32 = 240.0;
/// Gap between the Files pane and a row's card, the notch inside it (px).
const ROW_GAP: f32 = 10.0;
/// Least distance between the notch and the card's top or bottom (px).
const NOTCH_INSET: f32 = 16.0;
/// How long (ms) the pointer rests on a row its card moved to from another
/// row before the row's file is read ([`hover_row`]): too short to read as
/// a wait, longer than a pointer crossing the row stays on it.
const ROW_REST_MS: f64 = 80.0;

/// The open peek, if any.
#[derive(Default)]
pub struct QuickLook {
	/// The card.
	pop:     Option<Pop>,
	/// Peeks opened so far (a fetch answers the one that asked).
	seq:     u64,
	/// The Files pane's hover card between rows ([`Shell`]).
	spare:   Option<Shell>,
	/// A hidden card's tidying up waits for the next frame's timers
	/// ([`hide_row`]).
	tidying: bool,
}

/// What a peek shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
	/// A file, at a 1-based line and column.
	File(FileRef, Option<u32>, Option<u32>),
	/// A web page.
	Url(String),
}

/// The open card.
struct Pop {
	/// Which peek (see [`QuickLook::seq`]).
	n:       u64,
	/// `.pop.tn-ql`.
	root:    NodeId,
	/// Registration of an interactive card in the overlay stack.
	layer:   Option<stencil_kit::AttachedPopover>,
	/// The note under the body (a cut text), hidden when empty.
	note:    NodeId,
	/// The block peeked from (`None`: a Files pane row's card).
	owner:   Option<u64>,
	/// A Files pane row's card's own state.
	row:     Option<Row>,
	/// What it shows.
	target:  Target,
	/// The file's view.
	view:    Option<FileView>,
	/// The file's text (read-only), once read.
	doc:     Option<Document>,
	/// The page's view.
	web:     Option<BrowserView>,
	/// The file's kind (settled by its bytes).
	kind:    Kind,
	/// The file loaded or failed.
	loaded:  bool,
	/// The line (and column) to center, once the view has a size (0-based).
	goto:    Option<(u32, u32)>,
	/// The bytes read for it being made ready off the UI thread
	/// ([`fetched`]); dropping it calls the work off.
	ready:   Option<work::Handle<Ready>>,
	/// Its Markdown text being parsed off the UI thread before it shows
	/// rendered ([`show_text`]).
	reading: Option<Reading>,
}

/// A Markdown text waiting for its tree ([`Preparse`]) to show rendered.
struct Reading {
	/// The parse; dropping it calls the work off.
	handle: work::Handle<Parsed>,
	/// The text.
	text:   Rope,
	/// What the file is.
	meta:   FileMeta,
	/// The whole file's size in bytes.
	size:   u64,
	/// Only the file's first part was read.
	cut:    bool,
}

/// Parses a Markdown text for the rendered view off the UI thread: it
/// reads the text alone (a snapshot), never the document.
struct Preparse {
	/// The text.
	text: Rope,
}

impl work::Task for Preparse {
	type Out = Parsed;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Parsed>) -> bool {
		let text = std::mem::take(&mut self.text);
		out.push(Parsed::of(text.text(0..text.len()).into_owned()));
		true
	}
}

/// Whether a row's card outlives the row it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lease {
	/// The Files pane's own hover card ([`hover_row`]): its shell is kept
	/// for the next row.
	Kept,
	/// A caller's ([`open_row`]), who may restyle it: removed when it
	/// closes.
	Lent,
}

/// What a Files pane row's card ([`open_row`]) waits for and shows.
struct Row {
	/// `.tn-ql-notch`.
	notch:  NodeId,
	/// `.tn-ql-head`.
	head:   NodeId,
	/// `.tn-ql-body`.
	body:   NodeId,
	/// Whether its shell is kept when it closes.
	lease:  Lease,
	/// The rest that starts its read ([`ROW_REST_MS`]), while it runs.
	rest:   Option<TimerId>,
	/// `.tn-ql-stat`, the file's `+adds −dels`.
	stat:   NodeId,
	/// The counts it shows.
	counts: Option<(usize, usize)>,
	/// The held document's text is shown (else it is still loading).
	text:   bool,
	/// Its stored git versions were given to the view.
	git:    bool,
	/// The view waits to center the first change.
	first:  file::FirstChange,
}

/// The Files pane's hover card between rows: its nodes, off the document,
/// and its file view, which the next row's card takes over ([`hover_row`])
/// instead of mounting its own.
///
/// Nothing in it is read while it waits: the next row starts the view over
/// ([`FileView::restart`]), refills the header and sets every class, style
/// and attribute a new card gets, and its re-insertion plays the entrance
/// as a new node's does. A shell whose nodes are gone is not taken.
struct Shell {
	/// Its nodes, detached.
	frame: Frame,
	/// The file view.
	view:  FileView,
	/// The text it last showed, dropped by [`trim`].
	doc:   Option<Document>,
	/// The view still holds what it last showed: [`trim`] has it to drop.
	full:  bool,
}

/// A row's card's own nodes ([`mount_frame`]).
#[derive(Clone, Copy)]
struct Frame {
	/// `.pop.tn-ql.row`.
	root:  NodeId,
	/// `.tn-ql-notch`.
	notch: NodeId,
	/// `.tn-ql-head`.
	head:  NodeId,
	/// `.tn-ql-body`, where the file view mounts.
	body:  NodeId,
	/// `.tn-ql-note`, the note under the body.
	note:  NodeId,
}

/// A read's bytes made ready for the view ([`Prepare`]).
enum Ready {
	/// Text, decoded.
	Text {
		/// The text.
		text: Rope,
		/// What the file is.
		meta: FileMeta,
		/// The whole file's size in bytes.
		size: u64,
		/// Only the file's first part was read.
		cut:  bool,
	},
	/// A binary's bytes, shared for its view, and the note under them.
	Bytes(Arc<[u8]>, Option<String>),
}

/// Makes a peek's read ready off the UI thread: decodes text, shares a
/// binary's bytes ([`ready`]).
struct Prepare {
	/// The bytes read (the file's first part when it is larger).
	bytes: Vec<u8>,
	/// The file's path, as its metadata names it.
	path:  String,
	/// What the bytes say the file is.
	kind:  Kind,
	/// The whole file's size in bytes.
	size:  u64,
}

impl work::Task for Prepare {
	type Out = Ready;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Ready>) -> bool {
		let bytes = std::mem::take(&mut self.bytes);
		out.push(ready(bytes, std::mem::take(&mut self.path), self.kind, self.size));
		true
	}
}

/// What `bytes`, read from the start of a `kind` file of `size` bytes at
/// `path`, show as: text decoded (a cut text ends at its last whole line),
/// a binary's bytes shared.
fn ready(bytes: Vec<u8>, path: String, kind: Kind, size: u64) -> Ready {
	let cut = (bytes.len() as u64) < size;
	let text_bytes =
		kind != Kind::Markup || !bytes[..bytes.len().min(stencil_editor::SNIFF_LEN)].contains(&0);
	if kind.is_text() && text_bytes {
		// A cut text ends at its last whole line: never inside a
		// character, so the encoding reads as the file's.
		let end = if cut {
			memchr_last_newline(&bytes).map_or(bytes.len(), |i| i + 1)
		} else {
			bytes.len()
		};
		let decoded = encoding::decode(&bytes[..end]);
		let meta = FileMeta::new(path, kind, size, decoded.meta, decoded.lossy);
		Ready::Text { text: decoded.rope, meta, size, cut }
	} else {
		let note = cut.then(|| {
			tr!(
				"stage.quicklook.the_first_of",
				human_hex_bytes = human(HEX_BYTES),
				human_size = human(size),
			)
		});
		Ready::Bytes(Arc::from(bytes), note)
	}
}

/// Whether a peek shows.
pub const fn is_open(app: &Tern) -> bool {
	app.quicklook.pop.is_some()
}

/// The block the open peek peeks from.
pub fn owner(app: &Tern) -> Option<u64> {
	app.quicklook.pop.as_ref().and_then(|p| p.owner)
}

/// The open card's root (`.pop.tn-ql`), while one shows.
pub fn card(app: &Tern) -> Option<NodeId> {
	app.quicklook.pop.as_ref().map(|p| p.root)
}

/// The Files pane row's card ([`open_row`]) and the file it shows, while
/// one shows.
pub fn row_card(app: &Tern) -> Option<(NodeId, &FileRef)> {
	let pop = app.quicklook.pop.as_ref().filter(|p| p.row.is_some())?;
	match &pop.target {
		Target::File(file, ..) => Some((pop.root, file)),
		Target::Url(_) => None,
	}
}

/// The peek's file view and text, for [`stencil_editor::EditorHost`].
pub fn editor(app: &mut Tern) -> Option<EditorMut<'_, Tern>> {
	let Tern { ui, quicklook, .. } = app;
	let pop = quicklook.pop.as_mut()?;
	let view = pop.view.as_mut()?;
	Some(EditorMut { ui, view, doc: pop.doc.as_mut().map(DocMut::from) })
}

/// The file the open peek shows (its assets, a model's materials, resolve
/// against its folder).
pub fn file(app: &Tern) -> Option<FileRef> {
	match &app.quicklook.pop.as_ref()?.target {
		Target::File(file, ..) => Some(file.clone()),
		Target::Url(_) => None,
	}
}

/// The peek's web view, for [`stencil_kit::browser::BrowserHost`].
pub fn browser(app: &mut Tern) -> Option<BrowserMut<'_, Tern>> {
	let Tern { ui, quicklook, .. } = app;
	let view = quicklook.pop.as_mut()?.web.as_mut()?;
	Some(BrowserMut { ui, view })
}

/// `file`'s path as the header shows it: the home directory as `~`, matched
/// also in its canonical form (a resolved link lands under `/private/var`
/// while `$HOME` reads `/var`).
fn shown_path(file: &FileRef) -> String {
	if file.host != crate::session::hosts::LOCAL {
		return file.path.to_string_lossy().into_owned();
	}
	let home = crate::session::home_dir();
	let tilde = |home: &std::path::Path| {
		file.path.strip_prefix(home).ok().map(|rest| {
			if rest.as_os_str().is_empty() {
				String::from("~")
			} else {
				format!("~/{}", rest.display())
			}
		})
	};
	tilde(&home)
		.or_else(|| std::fs::canonicalize(&home).ok().and_then(|h| tilde(&h)))
		.unwrap_or_else(|| file.path.to_string_lossy().into_owned())
}

/// Force click on `target` in file block `owner`, whose text sits at
/// viewport box `at`: opens the peek (replacing any); false for what has
/// nothing to peek at (a link within the document).
pub fn open(app: &mut Tern, owner: u64, target: &OpenTarget, at: Rect) -> bool {
	let target = match target {
		OpenTarget::Path { path, line, col, .. } if !path.is_empty() => {
			let Some(file) = file::linked_file(app, owner, path) else {
				return false;
			};
			Target::File(file, *line, *col)
		},
		OpenTarget::Url(url) => {
			let doc = app
				.session
				.pane(owner)
				.and_then(|p| p.file())
				.map(|b| &b.file);
			let host = doc.map_or(crate::session::hosts::LOCAL, |f| f.host);
			let dir = doc.map_or_default(FileRef::dir);
			match file::file_url(url, host, &dir) {
				Some((path, line, col)) => Target::File(FileRef { host, path }, line, col),
				None => Target::Url(url.clone()),
			}
		},
		OpenTarget::Path { .. } | OpenTarget::Anchor(_) => return false,
	};
	close(app);
	super::menus::close(app);
	app.quicklook.seq += 1;
	let n = app.quicklook.seq;
	let (icon, dir, name, at_text, kind) = match &target {
		Target::File(file, line, col) => {
			let path = shown_path(file);
			let (dir, name) = path.rsplit_once('/').map_or_else(
				|| (String::new(), path.clone()),
				|(d, n)| (format!("{d}/"), n.to_owned()),
			);
			let at_text = match (line, col) {
				(Some(l), Some(c)) => format!(":{l}:{c}"),
				(Some(l), None) => format!(":{l}"),
				_ => String::new(),
			};
			let kind = Kind::guess(&file.path);
			(kind.icon(), dir, name, at_text, kind)
		},
		Target::Url(url) => {
			let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
			let (host, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
			let path = if path.is_empty() {
				String::new()
			} else {
				format!("/{path}")
			};
			(stencil_icons::Icon::Globe, String::new(), host.to_owned(), path, Kind::External)
		},
	};
	let body = app.ui.body();
	let label = tr!("stage.quicklook.quick_look", name = AsRef::<str>::as_ref(&name));
	let title = format!("{dir}{name}{at_text}");
	let open_title = match target {
		Target::File(..) => tr!("stage.quicklook.open_file_shortcuts"),
		Target::Url(_) => tr!("stage.quicklook.open_url_shortcuts"),
	};
	let ui = &mut app.ui;
	let r = super::card::mount(ui, body, "dialog", &label, CARD_SKIN, |ui, root| {
		let head = ui!(ui, root =>
			<div class="tn-ql-head" title={title}>
				<span ref=icon class="tn-ql-ico" aria-hidden="true"/>
				<span class="tn-ql-path"><span class="tn-ql-dir">{dir}</span><span class="tn-ql-name">{name}</span><span class="tn-ql-at">{at_text}</span></span>
				<button class="btn sm tn-ql-open" title={open_title}
					on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
					on:click={|app: &mut Tern, ev: &mut Event| go(app, ev.mods.alt)}>{tr!("stage.quicklook.open")}<span class="kbd">"⏎"</span></button>
			</div>
		);
		head.icon
	});
	Component::<Tern>::mount(icon, ui, r.header);
	ui.set_attr(r.root, "tabindex", "-1");
	ui.on(r.root, EventKind::KeyDown, key);
	stencil_kit::focus::contain(ui, r.root);
	let (card_body, note) = (r.body, r.foot);
	let layer = super::card::dismissible(
		ui,
		r.root,
		None,
		|app| {
			close(app);
		},
		|app| {
			close(app);
			super::stage::focus_grid(app);
		},
	);
	place(app, r.root, at, matches!(target, Target::Url(_)));
	app.quicklook.pop = Some(Pop {
		n,
		root: r.root,
		layer: Some(layer),
		note,
		owner: Some(owner),
		row: None,
		target: target.clone(),
		view: None,
		doc: None,
		web: None,
		kind,
		loaded: false,
		goto: None,
		ready: None,
		reading: None,
	});
	match &target {
		Target::Url(url) => {
			// The store a browser block opened there would start in.
			let cwd = app
				.session
				.pane(owner)
				.map_or_else(|| app.session.start_dir(), |p| p.dir.path.clone());
			let profile = app
				.session
				.new_page_profile(&cwd, crate::session::hosts::host_of(owner));
			let page = Page { profile, ..Page::new(url.clone()) };
			let view = BrowserView::mount(&mut app.ui, card_body, BLOCK, Tabs::new(page));
			if let Some(pop) = app.quicklook.pop.as_mut() {
				pop.web = Some(view);
			}
		},
		Target::File(file, ..) => {
			mount_view(app, card_body, kind);
			status(app, Load::Opening, None);
			load(app, n, file);
		},
	}
	app.ui.focus(r.root);
	app.render();
	true
}

/// Mounts the peek's file view, for a file of `kind`, into `body`.
fn mount_view(app: &mut Tern, body: NodeId, kind: Kind) {
	let rendered = app.session.settings.files.markdown_rendered;
	let headless = app.session.ephemeral();
	let waker = stencil_editor::EditorHost::waker(app);
	let mut view =
		FileView::mount(&mut app.ui, body, BLOCK, kind, kind.default_mode(rendered), rendered, waker);
	view.set_headless(headless);
	if let Some(pop) = app.quicklook.pop.as_mut() {
		pop.view = Some(view);
	}
}

/// Shows `file` in a card flown out of a Files pane row.
///
/// `row` is the viewport box, and `side` is the pane to its left (replacing
/// any peek; see the module docs). `warm` takes over from another row's card
/// without an entrance. False when the stage has no room for it. The card
/// is the caller's to restyle ([`row_card`]): it is mounted for this call
/// and removed when it closes, and its file is read at once.
pub fn open_row(app: &mut Tern, file: &FileRef, row: Rect, side: Rect, warm: bool) -> bool {
	show_row(app, file, row, side, warm, Lease::Lent)
}

/// [`open_row`] for the Files pane's own hover card.
///
/// The card is one for every row: an open one moves over, a hidden one's
/// kept shell ([`hide_row`]) comes back, and only the first is mounted.
/// `warm` (the pointer came from another row's card) also holds the file's
/// read back until the pointer rested [`ROW_REST_MS`] on the row: rows it
/// only crosses name their file in the card and read nothing.
pub fn hover_row(app: &mut Tern, file: &FileRef, row: Rect, side: Rect, warm: bool) -> bool {
	show_row(app, file, row, side, warm, Lease::Kept)
}

/// Fills a row's card's header: the path as the pane names it (`full`,
/// whole, in its tooltip) and the Peek chip. Returns the slots of the
/// file's icon and of its `+adds −dels`.
fn fill_head(
	ui: &mut Ui<Tern>,
	head: NodeId,
	full: String,
	dir: String,
	name: String,
) -> (NodeId, NodeId) {
	ui.clear_children(head);
	ui.set_attr(head, "title", full);
	let icon = ui!(ui, head => <span class="tn-ql-ico" aria-hidden="true"/>).root;
	ui!(ui, head =>
		<span class="tn-ql-path"><span class="tn-ql-dir">{dir}</span><span class="tn-ql-name">{name}</span></span>
	);
	let stat = ui!(ui, head => <span class="tn-ql-stat"/>).root;
	ui!(ui, head => <span class="tn-ql-chip">{tr!("stage.quicklook.peek")}</span>);
	(icon, stat)
}

/// Mounts a row's card's own nodes on the body (`.pop.tn-ql.row`, named
/// `label`), its header left to [`fill_head`].
fn mount_frame(ui: &mut Ui<Tern>, label: &str) -> Frame {
	let body = ui.body();
	let r = super::card::mount(ui, body, "tooltip", label, CARD_SKIN, |ui, root| {
		let notch = ui!(ui, root => <span class="tn-ql-notch" aria-hidden="true"/>).root;
		let head = ui!(ui, root => <div class="tn-ql-head"/>).root;
		(notch, head)
	});
	ui.add_class(r.root, "row");
	let (notch, head) = r.header;
	Frame { root: r.root, notch, head, body: r.body, note: r.foot }
}

/// A row's card for [`open_row`] and [`hover_row`] (`lease`: whose it is).
fn show_row(
	app: &mut Tern,
	file: &FileRef,
	row: Rect,
	side: Rect,
	warm: bool,
	lease: Lease,
) -> bool {
	let stage = app.ui.rect(app.stage.root());
	let zoom = super::zoom::factor(app);
	let left = side.max().x + ROW_GAP;
	let w = (ROW_WIDTH * zoom).min(stage.max().x - EDGE - left);
	let h = (ROW_HEIGHT * zoom).min(stage.h - 2.0 * EDGE);
	if w < ROW_MIN_WIDTH * zoom || h < ROW_MIN_WIDTH * zoom * 0.5 {
		return false;
	}
	// The pane's own card moves over from the row it shows: no peek closed
	// or opened, so nothing renders for it.
	let moved = lease == Lease::Kept
		&& app
			.quicklook
			.pop
			.as_ref()
			.and_then(|p| p.row.as_ref())
			.is_some_and(|r| r.lease == Lease::Kept);
	if moved {
		shut(app);
	} else {
		close(app);
	}
	let spare = match lease {
		Lease::Kept => app.quicklook.spare.take(),
		Lease::Lent => None,
	}
	.filter(|shell| app.ui.contains(shell.frame.root));
	app.quicklook.seq += 1;
	let n = app.quicklook.seq;
	// The path as the pane names it (from its root), whole in the tooltip.
	let full = file.path.to_string_lossy().into_owned();
	let path = app
		.session
		.files
		.root()
		.filter(|r| r.key.host == file.host)
		.and_then(|r| file.path.strip_prefix(&r.key.path).ok())
		.map_or_else(|| full.clone(), |rel| rel.to_string_lossy().into_owned());
	let (dir, name) = path
		.rsplit_once('/')
		.map_or_else(|| (String::new(), path.clone()), |(d, n)| (format!("{d}/"), n.to_owned()));
	let kind = file::shown_kind(&app.session.settings, Kind::guess(&file.path));
	let label = tr!("stage.quicklook.peek_2", name = AsRef::<str>::as_ref(&name));
	let rendered = app.session.settings.files.markdown_rendered;
	let mode = kind.default_mode(rendered);
	let ui = &mut app.ui;
	// The card's own nodes: the kept shell's, back on the document where a
	// new card is put, else mounted.
	let (frame, old_view) = match spare {
		Some(Shell { frame, view, doc, .. }) => {
			drop(doc);
			let body = ui.body();
			ui.append(body, frame.root);
			ui.set_attr(frame.root, "aria-label", label);
			(frame, Some(view))
		},
		None => (mount_frame(ui, &label), None),
	};
	let (icon, stat) = fill_head(ui, frame.head, full, dir, name);
	ui.toggle_class(frame.root, "warm", warm);
	Component::<Tern>::mount(kind.icon(), ui, icon);
	// Transpose the stage to clamp the vertical position of this side-opening
	// card with the same fixed-box placement used by the anchored card.
	let top = stencil_ui::placement::place_fixed(
		Rect::new(row.y, row.x, 0.0, 0.0),
		[h, w].into(),
		Rect::new(stage.y, stage.x, stage.h, stage.w),
		0.0,
		EDGE,
		stencil_ui::placement::Side::Below,
		stencil_ui::placement::Overflow::Prefer,
	)
	.x;
	let notch = (row.center().y - top).clamp(NOTCH_INSET * zoom, h - NOTCH_INSET * zoom);
	app.ui.toggle_class(frame.root, "up", top < row.y);
	app.ui.set_style(
		frame.root,
		InlineStyle::new()
			.with(P::Left, left)
			.with(P::Top, top)
			.with(P::Width, w)
			.with(P::Height, h),
	);
	app.ui.style(frame.notch).set(P::Top, notch);
	// Its file view: the kept one starts over as one mounted for this file.
	let headless = app.session.ephemeral();
	let mut view = if let Some(mut view) = old_view {
		view.restart(&mut app.ui, kind, mode, rendered);
		view
	} else {
		let waker = stencil_editor::EditorHost::waker(app);
		FileView::mount(&mut app.ui, frame.body, BLOCK, kind, mode, rendered, waker)
	};
	view.set_headless(headless);
	app.quicklook.pop = Some(Pop {
		n,
		root: frame.root,
		layer: None,
		note: frame.note,
		owner: None,
		row: Some(Row {
			notch: frame.notch,
			head: frame.head,
			body: frame.body,
			lease,
			rest: None,
			stat,
			counts: None,
			text: false,
			git: false,
			first: file::FirstChange::arm(),
		}),
		target: Target::File(file.clone(), None, None),
		view: Some(view),
		doc: None,
		web: None,
		kind,
		loaded: false,
		goto: None,
		ready: None,
		reading: None,
	});
	status(app, Load::Opening, None);
	// The pane's card coming from another row reads this one's file once
	// the pointer rested on it; any other card reads at once.
	let rests = warm && lease == Lease::Kept;
	if rests {
		let due = app.ui.now + ROW_REST_MS;
		let rest = app
			.ui
			.after(ROW_REST_MS, move |app: &mut Tern| rested(app, n));
		if let Some(pop) = app.quicklook.pop.as_mut() {
			if let Some(view) = pop.view.as_mut() {
				view.loading_from(due);
			}
			if let Some(row) = pop.row.as_mut() {
				row.rest = Some(rest);
			}
		}
	} else {
		load_row(app, n, file, kind);
	}
	// A card moved over closed and opened no peek, and reads nothing yet:
	// its render comes with its read ([`rested`]).
	if !(moved && rests) {
		app.render();
	}
	true
}

/// Starts reading a row's card's file: text comes from the document the
/// window holds for it, with its git versions; anything else as the
/// force-click peek reads it.
fn load_row(app: &mut Tern, n: u64, file: &FileRef, kind: Kind) {
	if !(kind.is_text() && file::hold_peek(app, Some(file))) {
		load(app, n, file);
	}
}

/// The pointer rested on the row peek `n`'s card moved to ([`hover_row`]):
/// its file is read now, the skeleton's delay counting from here.
fn rested(app: &mut Tern, n: u64) {
	let now = app.ui.now;
	let Some(pop) = app.quicklook.pop.as_mut().filter(|p| p.n == n) else {
		return;
	};
	let (Some(row), Target::File(file, ..)) = (pop.row.as_mut(), &pop.target) else {
		return;
	};
	row.rest = None;
	let (file, kind) = (file.clone(), pop.kind);
	if let Some(view) = pop.view.as_mut() {
		view.loading_from(now);
	}
	load_row(app, n, &file, kind);
	app.render();
}

/// Brings a row's card up to its held document ([`file::peeked`]): the
/// text once it loaded, then its stored git versions; a document the hub
/// holds no text for is read as the force-click peek reads it.
fn follow_held(app: &mut Tern) {
	let Some(pop) = app.quicklook.pop.as_ref() else {
		return;
	};
	let (Some(row), Target::File(target, ..)) = (&pop.row, &pop.target) else {
		return;
	};
	if row.text && row.git {
		return;
	}
	if row.text {
		// Its text shows: only the stored versions are still to come, and
		// asking for them copies no text.
		if let Some(file::PeekGit::Ready(bases)) = file::peeked_git(app) {
			take_git(app, *bases);
		}
		return;
	}
	let (n, target) = (pop.n, target.clone());
	match file::peeked(app) {
		None | Some(file::Peeked::Loading) => {},
		Some(file::Peeked::Other) => {
			file::hold_peek(app, None);
			if let Some(row) = app.quicklook.pop.as_mut().and_then(|p| p.row.as_mut()) {
				(row.text, row.git) = (true, true);
			}
			load(app, n, &target);
		},
		Some(file::Peeked::Text(text, meta, git)) => {
			let size = meta.size;
			show_text(app, text, meta, size, false);
			if let Some(row) = app.quicklook.pop.as_mut().and_then(|p| p.row.as_mut()) {
				row.text = true;
			}
			if let file::PeekGit::Ready(bases) = git {
				take_git(app, *bases);
			}
		},
	}
}

/// Gives a row's card's view its file's stored git versions, once.
fn take_git(app: &mut Tern, bases: Option<stencil_code::git::Bases>) {
	let Tern { ui, quicklook, .. } = app;
	let Some(pop) = quicklook.pop.as_mut() else {
		return;
	};
	let Some(row) = pop.row.as_mut().filter(|r| !r.git) else {
		return;
	};
	row.git = true;
	if let Some(view) = pop.view.as_mut() {
		view.set_git_bases(ui, pop.doc.as_ref(), bases);
	}
}

/// A row's card's view centers the first change once its diff landed, and
/// the header counts the lines added and removed.
fn follow_changes(app: &mut Tern) -> bool {
	let Tern { ui, quicklook, .. } = app;
	let Some(pop) = quicklook.pop.as_mut() else {
		return false;
	};
	let (Some(row), Some(view), Some(doc)) = (pop.row.as_mut(), pop.view.as_mut(), pop.doc.as_ref())
	else {
		return false;
	};
	if !row.git {
		return false;
	}
	let moved = row.first.advance(ui, view, doc, true);
	if !view.git_settled(doc) {
		return moved;
	}
	let hunks = view.git_hunks();
	let counts = (!hunks.is_empty()).then(|| {
		hunks
			.iter()
			.fold((0, 0), |(a, d), h| (a + h.new.len(), d + h.old.len()))
	});
	if counts != row.counts {
		row.counts = counts;
		ui.clear_children(row.stat);
		if let Some((adds, dels)) = counts {
			if adds > 0 {
				ui!(ui, row.stat => <span class="a">{format!("+{adds}")}</span>);
			}
			if dels > 0 {
				ui!(ui, row.stat => <span class="d">{format!("−{dels}")}</span>);
			}
		}
	}
	moved
}

/// Puts the card under the text at `at` (above it when there is no room
/// below), its left edge at the text's, on screen; a page gets more
/// height. The card itself is not zoomed (its text takes the font size),
/// so its box is window px: the size grows with the font size, as its
/// text and chrome do.
fn place(app: &mut Tern, pop: NodeId, at: Rect, page: bool) {
	let stencil_ui::gfx::Size { w: vw, h: vh } = app.ui.viewport;
	let zoom = super::zoom::factor(app);
	let w = (WIDTH * zoom).min(vw - 2.0 * EDGE);
	let h = ((if page { HEIGHT + 60.0 } else { HEIGHT }) * zoom).min(vh - 2.0 * EDGE);
	let placed = stencil_ui::placement::place_fixed(
		at,
		[w, h].into(),
		Rect::new(0.0, 0.0, vw, vh),
		GAP,
		EDGE,
		stencil_ui::placement::Side::Below,
		stencil_ui::placement::Overflow::Prefer,
	);
	app.ui
		.toggle_class(pop, "above", placed.side == stencil_ui::placement::Side::Above);
	app.ui.set_style(
		pop,
		InlineStyle::new()
			.with(P::Left, placed.x)
			.with(P::Top, placed.y)
			.with(P::Width, w)
			.with(P::Height, h),
	);
}

/// Reads the peek's file: the window's own text when it has the file open,
/// else its bytes through the host's hub.
fn load(app: &mut Tern, n: u64, file: &FileRef) {
	let _span = tracing::debug_span!("quicklook_load", path = %file.path.display()).entered();
	if let Some((text, meta)) = file::open_text(app, file) {
		let size = meta.size;
		show_text(app, text, meta, size, false);
		return;
	}
	let kind = app.quicklook.pop.as_ref().map_or(Kind::Code, |p| p.kind);
	let local = crate::session::hosts::on_this_machine(file.host);
	match kind {
		// The platform's reader plays it from disk; another host's file
		// would have to be copied here first: its card says so.
		Kind::External => {
			let reason = &tr!("stage.quicklook.remote_media");
			let path = file.path.clone();
			let Tern { ui, quicklook, .. } = app;
			if let Some(view) = quicklook.pop.as_mut().and_then(|p| p.view.as_mut()) {
				view.show_external(ui, local.then_some(path.as_path()), reason);
			}
			status(app, Load::Ready, None);
		},
		Kind::Audio | Kind::Video if local => {
			let path = file.path.clone();
			let headless = app.session.ephemeral();
			let Tern { ui, quicklook, .. } = app;
			if let Some(view) = quicklook.pop.as_mut().and_then(|p| p.view.as_mut()) {
				view.set_headless(headless);
				view.show_media_path(ui, &path);
			}
			status(app, Load::Ready, None);
		},
		Kind::Audio
		| Kind::Video
		| Kind::Image
		| Kind::Model
		| Kind::Unsupported
		| Kind::Document
		| Kind::Pdf
		| Kind::Archive
		| Kind::Slides
		| Kind::Font
		| Kind::BinaryData => {
			file::fetch_peek(app, n, file, 0..MEDIA_BYTES);
		},
		Kind::Hex => file::fetch_peek(app, n, file, 0..HEX_BYTES),
		Kind::Code
		| Kind::Markdown
		| Kind::Vector
		| Kind::Markup
		| Kind::Diagram
		| Kind::Data
		| Kind::Manifest
		| Kind::Lockfile
		| Kind::Tasks
		| Kind::Rules => file::fetch_peek(app, n, file, 0..TEXT_BYTES),
	}
}

/// Peek `n`'s bytes arrived (`size`: the whole file's).
///
/// Their head says at once what the file is; decoding them, or sharing a
/// binary's with its view, is left to the workers ([`Prepare`]), and
/// [`tick`] shows what comes back unless the peek closed meanwhile.
pub fn fetched(app: &mut Tern, n: u64, bytes: Vec<u8>, size: u64) {
	let Some(pop) = app.quicklook.pop.as_ref().filter(|p| p.n == n) else {
		return;
	};
	let Target::File(file, ..) = &pop.target else {
		return;
	};
	let local = crate::session::hosts::on_this_machine(file.host);
	let path = file.path.clone();
	let kind = stencil_editor::sniff(&path, &bytes[..bytes.len().min(stencil_editor::SNIFF_LEN)]);
	set_kind(app, kind);
	if local && matches!(kind, Kind::Audio | Kind::Video) {
		let headless = app.session.ephemeral();
		let Tern { ui, quicklook, .. } = app;
		if let Some(view) = quicklook.pop.as_mut().and_then(|p| p.view.as_mut()) {
			view.set_headless(headless);
			view.show_media_path(ui, &path);
		}
		status(app, Load::Ready, None);
		return;
	}
	let cut = (bytes.len() as u64) < size;
	if cut
		&& matches!(
			kind,
			Kind::Audio
				| Kind::Video
				| Kind::Image
				| Kind::Model
				| Kind::Unsupported
				| Kind::Document
				| Kind::Pdf
				| Kind::Archive
				| Kind::Slides
				| Kind::Font
				| Kind::BinaryData
		) {
		let reason = tr!("stage.quicklook.is_too_large_to_peek_at", human_size = human(size));
		status(app, Load::Ready, Some(reason));
		return;
	}
	let task = Prepare { bytes, path: path.to_string_lossy().into_owned(), kind, size };
	let handle = work::spawn(task, stencil_editor::EditorHost::waker(app));
	// Where workers are the UI thread's own turns, the first is asked for.
	work::drive(&mut app.ui);
	if let Some(pop) = app.quicklook.pop.as_mut() {
		pop.ready = Some(handle);
	}
}

/// Shows what peek's read came to once the workers made it ready
/// ([`fetched`]).
fn take_ready(app: &mut Tern) {
	let Some(pop) = app.quicklook.pop.as_mut() else {
		return;
	};
	let Some(handle) = pop.ready.as_ref() else {
		return;
	};
	let mut got = None;
	if handle.drain(|ready| got = Some(ready)) {
		pop.ready = None;
	}
	match got {
		Some(Ready::Text { text, meta, size, cut }) => show_text(app, text, meta, size, cut),
		Some(Ready::Bytes(bytes, note)) => {
			status(app, Load::Ready, note);
			let Tern { ui, quicklook, .. } = app;
			if let Some(view) = quicklook.pop.as_mut().and_then(|p| p.view.as_mut()) {
				view.show_bytes(ui, &bytes);
			}
		},
		None => {},
	}
}

/// Peek `n`'s file could not be read: the error card says why.
pub fn failed(app: &mut Tern, n: u64, failure: Failure) {
	if app.quicklook.pop.as_ref().is_some_and(|p| p.n == n) {
		status(app, Load::Failed(failure), None);
	}
}

/// The file turned out to be `kind` (its bytes say): the view follows.
fn set_kind(app: &mut Tern, kind: Kind) {
	let kind = file::shown_kind(&app.session.settings, kind);
	let rendered = app.session.settings.files.markdown_rendered;
	let Tern { ui, quicklook, .. } = app;
	let Some(pop) = quicklook.pop.as_mut() else {
		return;
	};
	if pop.kind != kind {
		pop.kind = kind;
		if let Some(view) = pop.view.as_mut() {
			view.set_kind(ui, kind, kind.default_mode(rendered));
		}
	}
}

/// Shows `text` read-only (`cut`: the first part of a larger file) at the
/// target's line. Markdown shown rendered is parsed on a worker first
/// ([`Preparse`]): [`tick`] shows it once its tree is back, unless the
/// peek closed or took another text meanwhile.
fn show_text(app: &mut Tern, text: Rope, meta: FileMeta, size: u64, cut: bool) {
	let kind = meta.kind;
	set_kind(app, kind);
	let Some(pop) = app.quicklook.pop.as_mut() else {
		return;
	};
	pop.reading = None;
	let rendered = kind == Kind::Markdown
		&& pop
			.view
			.as_ref()
			.is_some_and(|v| v.mode() == Mode::Rendered);
	if !rendered {
		present_text(app, text, meta, size, cut, None);
		return;
	}
	let waker = stencil_editor::EditorHost::waker(app);
	let handle = work::spawn(Preparse { text: text.clone() }, waker);
	// Where workers are the UI thread's own turns, the first is asked for.
	work::drive(&mut app.ui);
	if let Some(pop) = app.quicklook.pop.as_mut() {
		pop.reading = Some(Reading { handle, text, meta, size, cut });
	}
}

/// Shows the Markdown text whose tree came back from its worker
/// ([`show_text`]).
fn take_read(app: &mut Tern) {
	let Some(pop) = app.quicklook.pop.as_mut() else {
		return;
	};
	let Some(reading) = pop.reading.as_ref() else {
		return;
	};
	let mut parsed = None;
	let done = reading.handle.drain(|tree| parsed = Some(tree));
	if parsed.is_none() && !done {
		return;
	}
	if let Some(Reading { text, meta, size, cut, .. }) = pop.reading.take() {
		present_text(app, text, meta, size, cut, parsed);
	}
}

/// Puts `text` in the peek's view at the target's line ([`show_text`]);
/// `parsed` is its Markdown tree when it was read ahead.
fn present_text(
	app: &mut Tern,
	text: Rope,
	mut meta: FileMeta,
	size: u64,
	cut: bool,
	parsed: Option<Parsed>,
) {
	let kind = meta.kind;
	meta.read_only = Some(tr!("stage.quicklook.a_peek_is_read_only_open_it").into_owned());
	let waker = stencil_editor::EditorHost::waker(app);
	let settings = &app.session.settings;
	let scale = app.ui.scale;
	let row = crate::profile::row_height(&mut app.ui.fonts, settings, settings.font_size, scale);
	let prose = matches!(kind, Kind::Markdown | Kind::Markup)
		|| meta
			.path
			.rsplit_once('.')
			.is_none_or(|(_, e)| e.eq_ignore_ascii_case("txt"));
	let prefs = stencil_editor::Prefs {
		font: settings.font_size,
		line_height: row / f32::from(settings.font_size),
		cell_width: settings.adjust_cell_width,
		wrap: if prose {
			settings.files.wrap_prose
		} else {
			settings.files.wrap_code
		},
		line_numbers: settings.files.line_numbers,
		font_ligatures: settings.files.font_ligatures,
		// A preview, never edited: the plain caret, the default input method.
		cursor: stencil_kit::caret::CursorStyle::PLAIN,
		ime: true,
		vim_mode: false,
		..stencil_editor::Prefs::default()
	};
	{
		let Tern { ui, quicklook, .. } = app;
		let Some(pop) = quicklook.pop.as_mut() else {
			return;
		};
		let doc = pop.doc.insert(Document::new(text, meta, &waker));
		let Some(view) = pop.view.as_mut() else {
			return;
		};
		view.set_prefs(ui, Some(doc), prefs);
		match parsed {
			Some(parsed) => view.show_parsed(ui, doc, parsed),
			None => view.show(ui, Some(doc)),
		}
		if let Target::File(_, Some(line), col) = pop.target {
			pop.goto = Some((line.saturating_sub(1), col.unwrap_or(1).saturating_sub(1)));
		}
	}
	// The view centers a line once it knows its height.
	let now = app.ui.now;
	app.ui.wake_at(now);
	let note = cut.then(|| {
		tr!(
			"stage.quicklook.the_first_of_open_it_for_the",
			human_text_bytes = human(TEXT_BYTES),
			human_size = human(size),
		)
	});
	status(app, Load::Ready, note);
}

/// Shows where the peek's load stands, and `note` under the body.
fn status(app: &mut Tern, load: Load, note: Option<String>) {
	let now = app.ui.now;
	let Tern { ui, quicklook, .. } = app;
	let Some(pop) = quicklook.pop.as_mut() else {
		return;
	};
	pop.loaded = !matches!(load, Load::Opening | Load::Loading { .. });
	if let (Some(view), Target::File(file, ..)) = (pop.view.as_mut(), &pop.target) {
		let status = Status {
			path: file.path.to_string_lossy().into_owned(),
			load,
			read_only: Some(tr!("stage.quicklook.peek").into_owned()),
			..Status::default()
		};
		view.status(ui, &status, now);
	}
	let note = note.unwrap_or_default();
	ui.toggle_class(pop.note, "on", !note.is_empty());
	ui.set_text(pop.note, &note);
}

/// Advances the peek's view (highlighting, the line flash, decoded
/// frames) and takes in what its read came to; whether frames are needed.
/// Nothing to do without a peek.
pub fn tick(app: &mut Tern, window: bool) -> bool {
	if app.quicklook.pop.is_none() {
		return false;
	}
	let _span = tracing::trace_span!("quicklook_tick").entered();
	take_ready(app);
	take_read(app);
	follow_held(app);
	let now = app.ui.now;
	let Tern { ui, quicklook, .. } = app;
	let Some(pop) = quicklook.pop.as_mut() else {
		return false;
	};
	let Some(view) = pop.view.as_mut() else {
		return false;
	};
	let ticked = view.tick(ui, pop.doc.as_mut(), now, window);
	let frames = if let (Some((line, col)), Some(doc)) = (pop.goto, pop.doc.as_ref())
		&& ui.rect(view.body()).h > 0.0
	{
		pop.goto = None;
		view.goto(ui, doc, line, col);
		true
	} else {
		ticked
	};
	let waiting = pop.goto.is_some();
	follow_changes(app) || frames || waiting
}

/// Fits the peek's view to the frame's layout
/// ([`stencil_editor::FileView::fit`]).
pub fn fit(app: &mut Tern) {
	let Tern { ui, quicklook, .. } = app;
	if let Some(pop) = quicklook.pop.as_mut()
		&& let Some(view) = pop.view.as_mut()
	{
		view.fit(ui, pop.doc.as_ref());
	}
}

/// Keys on the card: Esc closes, ⏎ opens (⌥⏎ beside); ⌘C and the rest
/// go to the text.
fn key(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Escape) => {
			stencil_kit::dismiss_top_layer(app);
		},
		Some(Key::Enter) if !ev.mods.primary && !ev.mods.secondary => go(app, ev.mods.alt),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Opens what the peek shows, as ⌘-click would (`beside`: ⌥), and closes
/// it.
fn go(app: &mut Tern, beside: bool) {
	let Some(pop) = app.quicklook.pop.as_ref() else {
		return;
	};
	let (owner, target) = (pop.owner, pop.target.clone());
	close(app);
	match target {
		Target::File(file, line, col) => {
			let how = match owner {
				_ if beside => Where::Beside,
				Some(owner) => Where::Replace(owner),
				None => Where::Default,
			};
			file::open_from(app, Open { file, line, col, how }, crate::plugins::Origin::Link);
		},
		Target::Url(url) if beside => {
			if let Some(owner) = owner {
				app.session.focus(owner);
			}
			super::browser::open(app, &url);
		},
		Target::Url(url) => {
			app.system.open_url(url);
			super::stage::focus_grid(app);
		},
	}
}

/// A button of the peek's card (the error card's).
///
/// Close closes the peek,
/// Open in default app hands the file to the system (another host's as a
/// copy brought here: `super::transfer::open_copy`), Try again reads it
/// again.
pub fn action(app: &mut Tern, what: stencil_editor::FileAction) {
	use stencil_editor::FileAction;
	let Some(pop) = app.quicklook.pop.as_ref() else {
		return;
	};
	let (n, target) = (pop.n, pop.target.clone());
	match (what, target) {
		(FileAction::Close, _) => {
			close(app);
			super::stage::focus_grid(app);
		},
		(FileAction::Retry, Target::File(file, ..)) => {
			status(app, Load::Opening, None);
			load(app, n, &file);
		},
		(FileAction::OpenInDisassembler, Target::File(file, ..)) => {
			close(app);
			super::disasm::open_file(app, file, crate::session::file::Where::Default);
		},
		(FileAction::OpenOutside, Target::File(file, ..))
			if crate::session::hosts::on_this_machine(file.host) =>
		{
			close(app);
			app.system.open_path(&file.path);
		},
		#[cfg(desktop)]
		(FileAction::OpenOutside, Target::File(file, ..)) => {
			close(app);
			super::transfer::open_copy(app, &file);
		},
		_ => {},
	}
}

/// Closes the peek; whether one was open.
pub fn close(app: &mut Tern) -> bool {
	if !shut(app) {
		return false;
	}
	trim(app);
	app.render();
	true
}

/// Hides a Files pane row's card from a pointer, wheel or key handler;
/// whether one showed.
///
/// The card leaves the document at once ([`shut`]: the pane's own keeps
/// its shell for the next row). What a closed peek leaves to do, dropping
/// what the card showed ([`trim`]) and the render that follows, runs once
/// in the next frame's timers, before anything is drawn, however many
/// cards hid until then.
pub fn hide_row(app: &mut Tern) -> bool {
	if app.quicklook.pop.as_ref().is_none_or(|p| p.row.is_none()) {
		return false;
	}
	shut(app);
	if !std::mem::replace(&mut app.quicklook.tidying, true) {
		app.ui.after(0.0, |app: &mut Tern| {
			app.quicklook.tidying = false;
			trim(app);
			app.render();
		});
	}
	true
}

/// Closes the peek, short of the render a closed peek needs ([`close`],
/// [`hide_row`]); whether one was open.
///
/// The Files pane's own hover card is parked: its nodes leave the document
/// in one piece and wait, with its file view, for the next row
/// ([`Shell`]). With keyboard focus inside it, or for any other card,
/// everything is removed.
fn shut(app: &mut Tern) -> bool {
	let Some(mut pop) = app.quicklook.pop.take() else {
		return false;
	};
	let row = pop.row.take();
	if let Some(rest) = row.as_ref().and_then(|r| r.rest) {
		app.ui.cancel_timer(rest);
	}
	let root = pop.root;
	// Focus would stay on a node off the document: such a card goes whole.
	let focused = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.inclusive_ancestors(f).any(|a| a == root));
	let kept = row
		.as_ref()
		.filter(|r| r.lease == Lease::Kept && !focused && app.ui.contains(root));
	match (kept, pop.view.take()) {
		(Some(row), Some(view)) => {
			app.ui.detach(root);
			let frame =
				Frame { root, notch: row.notch, head: row.head, body: row.body, note: pop.note };
			let shell = Shell { frame, view, doc: pop.doc.take(), full: true };
			// One shell is kept: an earlier one's nodes go with it.
			if let Some(old) = app.quicklook.spare.replace(shell)
				&& app.ui.contains(old.frame.root)
			{
				app.ui.remove(old.frame.root);
			}
		},
		(_, view) => {
			if let Some(mut view) = view {
				view.reset(&mut app.ui);
			}
			if let Some(layer) = pop.layer.take() {
				layer.close(&mut app.ui);
			}
			if app.ui.contains(root) {
				app.ui.remove(root);
			}
		},
	}
	if row.is_some() {
		super::files::flyout::release_host(app);
		file::hold_peek(app, None);
	}
	true
}

/// Drops what a parked shell's file view still holds (its views, its
/// text): the teardown [`shut`] left for later. The shell itself stays.
fn trim(app: &mut Tern) {
	let Tern { ui, quicklook, .. } = app;
	if let Some(shell) = quicklook.spare.as_mut().filter(|shell| shell.full) {
		shell.view.reset(ui);
		shell.doc = None;
		shell.full = false;
	}
}

/// Whether the peek settled (what `file peek` and `file wait peek` wait
/// for); true without a peek.
///
/// It finished loading and its text is highlighted or its image decoded,
/// and a row's card has its file's stored git versions and their diff.
pub fn settled(app: &Tern) -> bool {
	let Some(pop) = app.quicklook.pop.as_ref() else {
		return true;
	};
	matches!(pop.target, Target::Url(_))
		|| pop.loaded
			&& pop.goto.is_none()
			&& pop.view.as_ref().is_none_or(FileView::media_settled)
			&& pop.row.as_ref().is_none_or(|row| row.git)
			&& pop
				.view
				.as_ref()
				.zip(pop.doc.as_ref())
				.is_none_or(|(view, doc)| view.git_settled(doc))
			&& pop
				.doc
				.as_ref()
				.and_then(Document::highlighter)
				.is_none_or(|h| {
					let (known, lines) = h.progress();
					known >= lines
				})
}

/// What the peek shows, for `state`.
pub fn state(app: &Tern) -> serde_json::Value {
	let Some(pop) = app.quicklook.pop.as_ref() else {
		return serde_json::Value::Null;
	};
	let (target, line) = match &pop.target {
		Target::File(file, line, _) => (file.path.to_string_lossy().into_owned(), *line),
		Target::Url(url) => (url.clone(), None),
	};
	let text = pop.doc.as_ref().map(|d| d.text.len_lines());
	serde_json::json!({
		"owner": pop.owner,
		"target": target,
		"line": line,
		"kind": pop.kind.label().as_ref(),
		"lines": text,
		"mode": pop.view.as_ref().map(|v| v.mode().name()),
	})
}

/// The last `\n` in `bytes`.
fn memchr_last_newline(bytes: &[u8]) -> Option<usize> {
	bytes.iter().rposition(|&b| b == b'\n')
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		session::{Session, hosts::LOCAL},
		settings::Settings,
	};

	/// A window laid out at 1280 × 800.
	fn app() -> Tern {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app.ui.update(0.0);
		app
	}

	/// The text of the open row card's header.
	fn head_text(app: &Tern) -> String {
		let row = app.quicklook.pop.as_ref().and_then(|p| p.row.as_ref());
		app.ui.text_content(row.expect("a row's card").head)
	}

	#[test]
	fn a_hidden_hover_card_comes_back_as_the_next_rows() {
		let mut app = app();
		let row = Rect::new(20.0, 120.0, 200.0, 22.0);
		let side = Rect::new(0.0, 0.0, 240.0, 800.0);
		let one = FileRef { host: LOCAL, path: "/nowhere/src/one.rs".into() };
		let two = FileRef { host: LOCAL, path: "/nowhere/docs/two.md".into() };
		// `warm`: the read waits for a rest no frame here brings.
		assert!(hover_row(&mut app, &one, row, side, true));
		let first = card(&app).expect("the card");
		assert!(hide_row(&mut app));
		assert!(!is_open(&app) && !app.ui.is_attached(first), "hidden: off the document");
		assert!(hover_row(&mut app, &two, row, side, true));
		let (again, shown) = row_card(&app).expect("the card");
		assert_eq!((again, shown), (first, &two), "the kept shell shows the next row");
		assert_eq!(app.ui.query_all(".tn-ql").unwrap().len(), 1, "one card on the document");
		let head = head_text(&app);
		assert!(head.contains("two.md") && !head.contains("one.rs"), "{head}");
		// Moving on while it shows: still that card, started over.
		assert!(hover_row(&mut app, &one, row, side, true));
		assert_eq!(card(&app), Some(first));
		assert_eq!(app.ui.query_all(".tn-ql").unwrap().len(), 1, "one card on the document");
		let head = head_text(&app);
		assert!(head.contains("one.rs") && !head.contains("two.md"), "{head}");
	}

	#[test]
	fn a_cut_text_ends_at_its_last_whole_line() {
		let part = ready(b"one\ntwo\nthr".to_vec(), String::from("a.rs"), Kind::Code, 64);
		let Ready::Text { text, cut, size, .. } = part else {
			unreachable!("text is decoded");
		};
		assert!(cut && size == 64);
		assert_eq!(&*text.text(0..text.len()), "one\ntwo\n");
		let whole = ready(b"one\ntwo".to_vec(), String::from("a.rs"), Kind::Code, 7);
		let Ready::Text { text, cut, .. } = whole else {
			unreachable!("text is decoded");
		};
		assert!(!cut);
		assert_eq!(&*text.text(0..text.len()), "one\ntwo");
		let Ready::Bytes(bytes, note) = ready(vec![0; 4], String::from("a.bin"), Kind::Hex, 4) else {
			unreachable!("a binary's bytes are shared");
		};
		assert!(bytes.len() == 4 && note.is_none());
	}
}
