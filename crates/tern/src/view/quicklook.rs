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
//! pointer rests on it ([`open_row`], timed by `files::flyout`): right of
//! the pane, its top at the row's and a notch pointing at it, clamped
//! inside the stage. It holds no focus and has no Open button (a click on
//! the row glimpses the file); its header names the file, its `+adds
//! −dels` against git once known and a Peek chip. Its text comes from the
//! document the window holds open for it ([`file::hold_peek`]), with its
//! stored git versions, so the card marks the changes and, like a block
//! opened afresh, centers the first one ([`file::FirstChange`]).

use stencil_code::{DocMut, Document, FileMeta, Kind, OpenTarget};
use stencil_editor::{EditorMut, Failure, FileView, Load, Status, human_size as human};
use stencil_kit::browser::{BrowserMut, BrowserView, Page};
use stencil_textbuf::encoding;
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Key, NodeId, css::Property as P, gfx::Rect, ui,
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

/// The open peek, if any.
#[derive(Default)]
pub struct QuickLook {
	/// The card.
	pop: Option<Pop>,
	/// Peeks opened so far (a fetch answers the one that asked).
	seq: u64,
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
	n:      u64,
	/// `.pop.tn-ql`.
	root:   NodeId,
	/// Registration of an interactive card in the overlay stack.
	layer:  Option<stencil_kit::AttachedPopover>,
	/// The note under the body (a cut text), hidden when empty.
	note:   NodeId,
	/// The block peeked from (`None`: a Files pane row's card).
	owner:  Option<u64>,
	/// A Files pane row's card's own state.
	row:    Option<Row>,
	/// What it shows.
	target: Target,
	/// The file's view.
	view:   Option<FileView>,
	/// The file's text (read-only), once read.
	doc:    Option<Document>,
	/// The page's view.
	web:    Option<BrowserView>,
	/// The file's kind (settled by its bytes).
	kind:   Kind,
	/// The file loaded or failed.
	loaded: bool,
	/// The line (and column) to center, once the view has a size (0-based).
	goto:   Option<(u32, u32)>,
}

/// What a Files pane row's card ([`open_row`]) waits for and shows.
struct Row {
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
			let host = app
				.session
				.pane(owner)
				.and_then(|p| p.file())
				.map_or(crate::session::hosts::LOCAL, |b| b.file.host);
			match file::file_url(url, host) {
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
			let path = file.path.to_string_lossy();
			let (dir, name) = path.rsplit_once('/').map_or_else(
				|| (String::new(), path.to_string()),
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
	let label = format!("Quick Look: {name}");
	let title = format!("{dir}{name}{at_text}");
	let open_title = match target {
		Target::File(..) => "Open  ⏎ · Beside  ⌥⏎",
		Target::Url(_) => "Open in your browser  ⏎ · In a browser block  ⌥⏎",
	};
	let ui = &mut app.ui;
	let r = super::card::mount(ui, body, "dialog", &label, CARD_SKIN, |ui, root| {
		let head = ui!(ui, root =>
			<div class="tn-ql-head" title={title}>
				<span ref=icon class="tn-ql-ico" aria-hidden="true"/>
				<span class="tn-ql-path"><span class="tn-ql-dir">{dir}</span><span class="tn-ql-name">{name}</span><span class="tn-ql-at">{at_text}</span></span>
				<button class="btn sm tn-ql-open" title={open_title}
					on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
					on:click={|app: &mut Tern, ev: &mut Event| go(app, ev.mods.alt)}>"Open"<span class="kbd">"⏎"</span></button>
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
	});
	match &target {
		Target::Url(url) => {
			// The store a browser block opened there would start in.
			let cwd = app
				.session
				.pane(owner)
				.map_or_else(|| app.session.start_dir(), |p| p.cwd.clone());
			let profile = app
				.session
				.new_page_profile(&cwd, crate::session::hosts::host_of(owner));
			let page = Page { profile, ..Page::new(url.clone()) };
			let view = BrowserView::mount(&mut app.ui, card_body, BLOCK, page);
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
	let waker = stencil_editor::EditorHost::waker(app);
	let view =
		FileView::mount(&mut app.ui, body, BLOCK, kind, kind.default_mode(rendered), rendered, waker);
	if let Some(pop) = app.quicklook.pop.as_mut() {
		pop.view = Some(view);
	}
}

/// Shows `file` in a card flown out of a Files pane row.
///
/// `row` is the viewport box, and `side` is the pane to its left (replacing
/// any peek; see the module docs). `warm` takes over from another row's card
/// without an entrance. False when the stage has no room for it.
pub fn open_row(app: &mut Tern, file: &FileRef, row: Rect, side: Rect, warm: bool) -> bool {
	let stage = app.ui.rect(app.stage.root());
	let zoom = super::zoom::factor(app);
	let left = side.x + side.w + ROW_GAP;
	let w = (ROW_WIDTH * zoom).min(stage.x + stage.w - EDGE - left);
	let h = (ROW_HEIGHT * zoom).min(stage.h - 2.0 * EDGE);
	if w < ROW_MIN_WIDTH * zoom || h < ROW_MIN_WIDTH * zoom * 0.5 {
		return false;
	}
	close(app);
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
	let kind = Kind::guess(&file.path);
	let label = format!("Peek: {name}");
	let body = app.ui.body();
	let ui = &mut app.ui;
	let r = super::card::mount(ui, body, "tooltip", &label, CARD_SKIN, |ui, root| {
		let notch = ui!(ui, root => <span class="tn-ql-notch" aria-hidden="true"/>).root;
		let head = ui!(ui, root =>
			<div class="tn-ql-head" title={full}>
				<span ref=icon class="tn-ql-ico" aria-hidden="true"/>
				<span class="tn-ql-path"><span class="tn-ql-dir">{dir}</span><span class="tn-ql-name">{name}</span></span>
				<span ref=stat class="tn-ql-stat"/>
				<span class="tn-ql-chip">"Peek"</span>
			</div>
		);
		(notch, head.icon, head.stat)
	});
	ui.add_class(r.root, "row");
	ui.toggle_class(r.root, "warm", warm);
	Component::<Tern>::mount(kind.icon(), ui, r.header.1);
	let (card_body, note) = (r.body, r.foot);
	// Transpose the stage to clamp the vertical position of this side-opening
	// card with the same fixed-box placement used by the anchored card.
	let top = stencil_ui::placement::place_fixed(
		Rect::new(row.y, row.x, 0.0, 0.0),
		[h, w],
		Rect::new(stage.y, stage.x, stage.h, stage.w),
		0.0,
		EDGE,
		stencil_ui::placement::Side::Below,
		stencil_ui::placement::Overflow::Prefer,
	)
	.x;
	let notch = (row.y + row.h * 0.5 - top).clamp(NOTCH_INSET * zoom, h - NOTCH_INSET * zoom);
	app.ui.toggle_class(r.root, "up", top < row.y);
	app.ui.set_style(
		r.root,
		InlineStyle::new()
			.with(P::Left, left)
			.with(P::Top, top)
			.with(P::Width, w)
			.with(P::Height, h),
	);
	app.ui.style(r.header.0).set(P::Top, notch);
	app.quicklook.pop = Some(Pop {
		n,
		root: r.root,
		layer: None,
		note,
		owner: None,
		row: Some(Row {
			stat:   r.header.2,
			counts: None,
			text:   false,
			git:    false,
			first:  file::FirstChange::arm(),
		}),
		target: Target::File(file.clone(), None, None),
		view: None,
		doc: None,
		web: None,
		kind,
		loaded: false,
		goto: None,
	});
	mount_view(app, card_body, kind);
	status(app, Load::Opening, None);
	// Text comes from the document the window holds for it, with its git
	// versions; anything else as the force-click peek reads it.
	let text = matches!(kind, Kind::Code | Kind::Markdown | Kind::Vector);
	if !(text && file::hold_peek(app, Some(file))) {
		load(app, n, file);
	}
	app.render();
	true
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
	let (n, target, shown) = (pop.n, target.clone(), row.text);
	match file::peeked(app) {
		None | Some(file::Peeked::Loading) => {},
		Some(file::Peeked::Other) if !shown => {
			file::hold_peek(app, None);
			if let Some(row) = app.quicklook.pop.as_mut().and_then(|p| p.row.as_mut()) {
				(row.text, row.git) = (true, true);
			}
			load(app, n, &target);
		},
		Some(file::Peeked::Other) => {},
		Some(file::Peeked::Text(text, meta, git)) => {
			if !shown {
				let size = meta.size;
				show_text(app, text, meta, size, false);
			}
			let Tern { ui, quicklook, .. } = app;
			let Some(pop) = quicklook.pop.as_mut() else {
				return;
			};
			let Some(row) = pop.row.as_mut() else {
				return;
			};
			row.text = true;
			if let (file::PeekGit::Ready(bases), false) = (git, row.git) {
				row.git = true;
				if let Some(view) = pop.view.as_mut() {
					view.set_git_bases(ui, pop.doc.as_ref(), *bases);
				}
			}
		},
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
		[w, h],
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
			let reason = "Files on another host play when opened";
			let path = file.path.clone();
			let Tern { ui, quicklook, .. } = app;
			if let Some(view) = quicklook.pop.as_mut().and_then(|p| p.view.as_mut()) {
				view.show_external(ui, local.then_some(path.as_path()), reason);
			}
			status(app, Load::Ready, None);
		},
		Kind::Image | Kind::Model | Kind::Unsupported => {
			file::fetch_peek(app, n, file, 0..MEDIA_BYTES);
		},
		Kind::Hex => file::fetch_peek(app, n, file, 0..HEX_BYTES),
		Kind::Code | Kind::Markdown | Kind::Vector => file::fetch_peek(app, n, file, 0..TEXT_BYTES),
	}
}

/// Peek `n`'s bytes arrived (`size`: the whole file's).
pub fn fetched(app: &mut Tern, n: u64, bytes: Vec<u8>, size: u64) {
	let Some(pop) = app.quicklook.pop.as_ref().filter(|p| p.n == n) else {
		return;
	};
	let Target::File(file, ..) = &pop.target else {
		return;
	};
	let path = file.path.clone();
	let kind = stencil_editor::sniff(&path, &bytes[..bytes.len().min(stencil_editor::SNIFF_LEN)]);
	set_kind(app, kind);
	let cut = (bytes.len() as u64) < size;
	match kind {
		Kind::Code | Kind::Markdown | Kind::Vector => {
			// A cut text ends at its last whole line: never inside a
			// character, so the encoding reads as the file's.
			let end = if cut {
				memchr_last_newline(&bytes).map_or(bytes.len(), |i| i + 1)
			} else {
				bytes.len()
			};
			let decoded = encoding::decode(&bytes[..end]);
			let meta = FileMeta::new(
				path.to_string_lossy().into_owned(),
				kind,
				size,
				decoded.meta,
				decoded.lossy,
			);
			show_text(app, decoded.rope, meta, size, cut);
		},
		Kind::Image | Kind::Model | Kind::Unsupported if cut => {
			let reason = format!("{} is too large to peek at", human(size));
			status(app, Load::Ready, Some(reason));
		},
		_ => {
			let bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(bytes);
			let note = cut.then(|| format!("The first {} of {}", human(HEX_BYTES), human(size)));
			status(app, Load::Ready, note);
			{
				let Tern { ui, quicklook, .. } = app;
				if let Some(view) = quicklook.pop.as_mut().and_then(|p| p.view.as_mut()) {
					view.show_bytes(ui, &bytes);
				}
			}
		},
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
/// target's line.
fn show_text(
	app: &mut Tern,
	text: stencil_textbuf::Rope,
	mut meta: FileMeta,
	size: u64,
	cut: bool,
) {
	let kind = meta.kind;
	set_kind(app, kind);
	meta.read_only = Some(String::from("A peek is read-only: open it to edit  ⏎"));
	let waker = stencil_editor::EditorHost::waker(app);
	let settings = &app.session.settings;
	let scale = app.ui.scale;
	let row = crate::profile::row_height(&mut app.ui.fonts, settings, settings.font_size, scale);
	let prose = kind == Kind::Markdown
		|| meta
			.path
			.rsplit_once('.')
			.is_none_or(|(_, e)| e.eq_ignore_ascii_case("txt"));
	let prefs = stencil_editor::Prefs {
		font:         settings.font_size,
		line_height:  row / f32::from(settings.font_size),
		wrap:         if prose {
			settings.files.wrap_prose
		} else {
			settings.files.wrap_code
		},
		line_numbers: settings.files.line_numbers,
		// A preview, never edited: the plain caret, the default input method.
		cursor:       stencil_kit::caret::CursorStyle::PLAIN,
		ime:          true,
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
		view.show(ui, Some(doc));
		if let Target::File(_, Some(line), col) = pop.target {
			pop.goto = Some((line.saturating_sub(1), col.unwrap_or(1).saturating_sub(1)));
		}
	}
	// The view centers a line once it knows its height.
	let now = app.ui.now;
	app.ui.wake_at(now);
	let note = cut
		.then(|| format!("The first {} of {}: open it for the rest", human(TEXT_BYTES), human(size)));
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
			read_only: Some(String::from("Peek")),
			..Status::default()
		};
		view.status(ui, &status, now);
	}
	let note = note.unwrap_or_default();
	ui.toggle_class(pop.note, "on", !note.is_empty());
	ui.set_text(pop.note, &note);
}

/// Advances the peek's view (highlighting, the line flash, decoded
/// frames); whether frames are needed.
pub fn tick(app: &mut Tern, window: bool) -> bool {
	let _span = tracing::trace_span!("quicklook_tick").entered();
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

/// A button of the peek's card (the error card's): Close closes the peek,
/// Open in default app hands the file to the system, Try again reads it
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
		(FileAction::OpenOutside, Target::File(file, ..))
			if crate::session::hosts::on_this_machine(file.host) =>
		{
			close(app);
			app.system.open_path(&file.path);
		},
		_ => {},
	}
}

/// Closes the peek; whether one was open.
pub fn close(app: &mut Tern) -> bool {
	let Some(mut pop) = app.quicklook.pop.take() else {
		return false;
	};
	if let Some(view) = pop.view.as_mut() {
		view.reset(&mut app.ui);
	}
	if let Some(layer) = pop.layer {
		layer.close(&mut app.ui);
	}
	if app.ui.contains(pop.root) {
		app.ui.remove(pop.root);
	}
	if pop.row.is_some() {
		super::files::flyout::release_host(app);
		file::hold_peek(app, None);
	}
	app.render();
	true
}

/// Whether the peek finished loading and its text is highlighted or its
/// image decoded (what `file peek` waits for); true without a peek.
pub fn settled(app: &Tern) -> bool {
	let Some(pop) = app.quicklook.pop.as_ref() else {
		return true;
	};
	matches!(pop.target, Target::Url(_))
		|| pop.loaded
			&& pop.goto.is_none()
			&& pop.view.as_ref().is_none_or(FileView::media_settled)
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
		"kind": pop.kind.label(),
		"lines": text,
		"mode": pop.view.as_ref().map(|v| v.mode().name()),
	})
}

/// The last `\n` in `bytes`.
fn memchr_last_newline(bytes: &[u8]) -> Option<usize> {
	bytes.iter().rposition(|&b| b == b'\n')
}
