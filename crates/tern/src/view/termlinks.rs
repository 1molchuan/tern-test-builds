//! ⌘-click on file paths in terminal output (Ctrl elsewhere), as iTerm and
//! VS Code's terminal do.
//!
//! `path`, `path:line`, `path:line:col`, `path:10-20`, `path#L10` and the
//! other forms [`stencil_termview::pathlink`] reads link (a range opens at
//! its first line).
//!
//! While the link modifier is held over a pane's cells, the path under the
//! pointer is underlined in the accent color with the native arrow once
//! the path is known to exist, and resting on it shows the resolved path
//! (with its line and column) as the body's tooltip; the underline follows
//! modifier presses and releases without the pointer moving (the document's key
//! listeners report them), follows the link when the pane's layout or
//! output changes under the pointer (a file opening beside it, a reflow;
//! [`fit`]), and goes when the pointer leaves the pane.
//! ⌘-click opens a file in a file block at the line and column (⌘⌥: in a
//! split beside), a directory in the Files pane. URLs are the grid's own.
//!
//! Paths resolve against the pane's directory (OSC 7) and `~` on the
//! pane's host: a remote host's pane links that host's files, asking its
//! file hub whether they exist and opening them there. A pane whose shell
//! reports a directory on yet another machine (ssh from the pane) links
//! nothing, since nothing here can reach its files. Existence is asked of
//! [`crate::pathlink::Exists`] (this machine's worker, else the host's
//! hub): until it answers there is no underline, and a click made
//! meanwhile opens when the answer comes (within [`ARM_MS`]).
//!
//! A pointer move with the modifier held reuses the row it read (the row's
//! characters and columns, read again only when the row, the scroll or the
//! screen changed) and the resolved path of the link it is still on: the
//! steady state allocates nothing. Rows the terminal autowrapped are read
//! as one line (at most [`MAX_ROWS`] of them), so a path wrapped across
//! rows links whole and is underlined on each row it covers.
//!
//! The phone has no ⌘: there every path that exists and every URL in the
//! visible rows of a pane's grid is marked with a dotted accent underline
//! ([`fit`], after each frame's layout; a pane's rows are read again only
//! when its screen, scroll or directory changed, and its paths are asked
//! about once, through the same [`crate::pathlink::Exists`]). A finger on a
//! mark brightens its underline; a tap opens it as ⌘-click does, a URL as
//! the grid opens it. Holding one previews it ([`held`],
//! [`super::path_preview`]). Full-screen programs and programs that take
//! the mouse get no marks, nor do rows a surface stands over (a chat).

use std::{
	fmt::Write as _,
	ops::Range,
	path::{Path, PathBuf},
};

use serde_json::{Value, json};
use stencil_math::Vec2;
use stencil_term::{Screen, SurfaceMode, SurfaceState};
use stencil_termview::{Grid, TermHost};
use stencil_ui::{
	Event, EventKind, InlineStyle, Modifiers, NodeId, PointerButton, Ui, css::Property as P,
	gfx::Rect, ui,
};

use super::{
	Tern,
	file::{self, FileRef, Open, Where},
	phone,
};
use crate::{
	files::wire::EntryKind,
	pathlink::{self, Kind},
	session::hosts::{self, HostId},
};

/// How long a click on a path whose existence is still being checked waits
/// to open it (ms).
const ARM_MS: f64 = 800.0;
/// The underline's distance above the cell's bottom edge, in cell heights
/// (just under the baseline at any font size).
const UNDERLINE_LIFT: f32 = 0.18;
/// The most visible rows one autowrapped line is read across: a path
/// longer than this many rows links only in part.
const MAX_ROWS: u16 = 8;
/// The most links one pane's visible rows are marked with on the phone
/// (each path among them is asked about once).
const MAX_MARKS: usize = 96;
/// How far around a mark's cells a finger still lands on it (px).
const SLOP: f32 = 6.0;

/// The terminal links' state.
#[derive(Default)]
pub struct TermLinks {
	/// The link modifier is held, as last reported.
	held:               bool,
	/// The pane body under the pointer.
	over:               Option<Over>,
	/// Bumped when screens may have changed (a stage sync): rows read
	/// before are read again.
	epoch:              u64,
	/// The row last read.
	row:                Row,
	/// The link under the pointer.
	target:             Target,
	/// The underline showing: its pane body, node and place.
	shown:              Option<Shown>,
	/// What the link under the pointer was last looked for in, while the
	/// modifier is held ([`follow`]).
	placed:             Option<Placed>,
	/// A click waiting for its path's existence: until when, and whether
	/// ⌥ was held.
	armed:              Option<(f64, bool)>,
	/// Existence answers and the worker.
	exists:             pathlink::Exists,
	/// This machine's home directory (`~`), once needed.
	home:               Option<PathBuf>,
	/// Scratch: the path as written.
	written:            String,
	/// The phone's marks, a pane each ([`fit`]).
	marks:              Vec<PaneMarks>,
	/// Bumped as existence answers arrive: marks waiting on them are placed
	/// again.
	answers:            u64,
	/// Scratch: a line the marks read.
	line:               Row,
	/// Scratch: the panes with grids, and their roots.
	grids:              Vec<(u64, NodeId)>,
	/// The phone's link preview ([`super::path_preview`]).
	pub(super) preview: super::path_preview::Preview,
}

/// A link the phone marks: a path that exists or a URL ([`held`]).
#[derive(Clone, Debug)]
pub enum Link {
	/// A path, resolved for its pane.
	Path {
		/// Where it points.
		file:    FileRef,
		/// The path as the output wrote it.
		written: String,
		/// Line (1-based).
		line:    Option<u32>,
		/// Column (1-based).
		col:     Option<u32>,
	},
	/// A URL.
	Url {
		/// The URL.
		url:       String,
		/// An OSC 8 hyperlink, whose text need not show where it goes.
		hyperlink: bool,
	},
}

/// A link in a pane's visible rows.
#[derive(Debug)]
struct Mark {
	/// First visible row of its line.
	row:   u16,
	/// The screen's width in columns.
	width: u16,
	/// First cell ([`RowKey::cell`]).
	start: u32,
	/// Cell after the last.
	end:   u32,
	/// What it is.
	link:  Link,
}

/// What a pane's marks were read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScanKey {
	/// [`Screen::version`].
	version: u64,
	/// The scroll offset.
	offset:  usize,
	/// The history length.
	history: usize,
	/// Columns.
	cols:    u16,
	/// Rows.
	rows:    u16,
}

/// Where a pane's marks were placed from.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PlaceKey {
	/// [`TermLinks::answers`].
	answers: u64,
	/// The body's viewport rect.
	body:    Rect,
	/// The first visible cell's viewport rect (the grid's scroll).
	first:   Rect,
}

/// One pane's marks on the phone.
struct PaneMarks {
	/// The pane.
	pane:    u64,
	/// Its `.tn-body`.
	body:    NodeId,
	/// The underlines' layer in it.
	layer:   NodeId,
	/// What the marks were read from (`None`: none read).
	scan:    Option<ScanKey>,
	/// The directory paths resolved against.
	cwd:     PathBuf,
	/// Where they were placed from.
	place:   Option<PlaceKey>,
	/// The links found, shown or not.
	marks:   Vec<Mark>,
	/// The underline segments shown: the mark each is under, and its cells'
	/// viewport rect.
	segs:    Vec<(usize, Rect)>,
	/// Some path is still being checked.
	waiting: bool,
	/// The mark a finger is on.
	pressed: Option<usize>,
}

/// The pointer over a pane's body.
#[derive(Clone, Copy, Debug)]
struct Over {
	/// The pane.
	pane:  u64,
	/// Its `.tn-body`.
	body:  NodeId,
	/// Its underline.
	line:  NodeId,
	/// Viewport point.
	x:     f32,
	/// Viewport point.
	y:     f32,
	/// Over the grid's cells (not a surface block, the scrollbar, the pill).
	cells: bool,
}

/// What a line read depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RowKey {
	/// The pane.
	pane:    u64,
	/// First visible row of the line.
	row:     u16,
	/// Visible rows it spans (autowrapped ones joined).
	rows:    u16,
	/// The screen's width in columns.
	width:   u16,
	/// The screen's scroll offset.
	offset:  usize,
	/// The screen's history length (output scrolled it).
	history: usize,
	/// [`TermLinks::epoch`] when read.
	epoch:   u64,
}

/// A visible line's text, across the rows it autowrapped over.
#[derive(Default)]
struct Row {
	/// What it was read for.
	key:   Option<RowKey>,
	/// Its characters.
	chars: Vec<char>,
	/// The first cell of each character ([`RowKey::cell`]), then where the
	/// last one ends.
	cells: Vec<u32>,
}

/// The link under the pointer.
#[derive(Default)]
struct Target {
	/// There is one.
	on:    bool,
	/// The line it was found in.
	key:   Option<RowKey>,
	/// Its characters in the line.
	span:  Range<usize>,
	/// First cell ([`RowKey::cell`]).
	start: u32,
	/// Cell after the last.
	end:   u32,
	/// The machine it is on (its pane's host).
	host:  HostId,
	/// Where it points.
	path:  PathBuf,
	/// Line (1-based).
	line:  Option<u32>,
	/// Column (1-based).
	col:   Option<u32>,
}

/// The layout and screen the link under the pointer was looked for in: when
/// either changes, it is looked for again ([`follow`]).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placed {
	/// The pane.
	pane:    u64,
	/// Its body's viewport rect.
	body:    Rect,
	/// The first visible cell's viewport rect (the grid's scroll, its
	/// columns' width).
	first:   Rect,
	/// [`Screen::version`].
	version: u64,
	/// The screen's scroll offset.
	offset:  usize,
	/// The screen's width in columns.
	cols:    u16,
}

/// One row's stretch of a link's underline: where it sits in the pane body
/// (px) and how wide it is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Seg {
	/// Its left and top in the body (px).
	at:    Vec2,
	/// Its width (px).
	width: f32,
}

/// The underline on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
	/// Its pane's `.tn-body`.
	body: NodeId,
	/// The underline.
	line: NodeId,
	/// The underline's stretch on each row of the path (body's px).
	segs: [Seg; MAX_ROWS as usize],
	/// Segments in use.
	n:    u8,
}

/// Whether `mods` hold the link modifier (the grid's own for URLs): the
/// platform's shortcut key, ⌘ on Apple systems, else Ctrl (which PC hosts
/// report as `primary`).
const fn link_mod(mods: Modifiers) -> bool {
	mods.primary
}

/// Mounts pane `pane`'s underline into its body and listens there (the
/// phone's marks mount theirs once [`fit`] places some).
pub fn attach(ui: &mut Ui<Tern>, body: NodeId, pane: u64) {
	let line = ui!(ui, body => <div class="tn-link" aria-hidden="true"/>).root;
	ui.on(body, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
		let cells = on_cells(&app.ui, ev.target);
		app.links.over = Some(Over { pane, body, line, x: ev.x, y: ev.y, cells });
		let held = link_mod(ev.mods);
		if held != app.links.held {
			set_held(app, held);
		} else if held {
			update(app);
		}
	});
	ui.on(body, EventKind::PointerLeave, move |app: &mut Tern, _: &mut Event| {
		if app.links.over.is_some_and(|o| o.pane == pane) {
			app.links.over = None;
			update(app);
		}
	});
	ui.on(body, EventKind::Wheel, |app: &mut Tern, _: &mut Event| {
		if app.links.held {
			update(app);
		}
	});
	ui.on(body, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Primary && app.ui.direct(ev.pointer) {
			touch_down(app, pane, ev.x, ev.y);
		}
		press(
			app,
			Over { pane, body, line, x: ev.x, y: ev.y, cells: on_cells(&app.ui, ev.target) },
			ev,
		);
	});
	ui.on(body, EventKind::PointerUp, move |app: &mut Tern, _: &mut Event| lift(app, pane, true));
	ui.on(body, EventKind::PointerCancel, move |app: &mut Tern, _: &mut Event| {
		lift(app, pane, false);
	});
	ui.on(body, EventKind::Click, move |app: &mut Tern, ev: &mut Event| tap(app, pane, ev));
}

/// Whether `target` is the grid's cells rather than surface content, the
/// scrollbar, the back-to-live pill or a touch control over the cells.
fn on_cells(ui: &Ui<Tern>, target: NodeId) -> bool {
	for node in ui.inclusive_ancestors(target) {
		if ["tv-block", "tv-dock", "tv-layer", "tv-cover", "tv-bar", "tv-back", "tv-chip", "tv-step"]
			.iter()
			.any(|c| ui.has_class(node, c))
		{
			return false;
		}
		if ui.has_class(node, "tv") {
			return true;
		}
	}
	false
}

/// The modifiers changed (a key press or release, the window losing
/// focus): the underline follows without the pointer moving.
pub fn modifiers(app: &mut Tern, mods: Modifiers) {
	let held = link_mod(mods);
	if held != app.links.held {
		set_held(app, held);
	}
}

/// The link modifier went down (a new hover: existence is asked afresh) or
/// up.
fn set_held(app: &mut Tern, held: bool) {
	if held {
		app.links.exists.forget();
	}
	app.links.held = held;
	update(app);
}

/// Screens may have changed (the stage synced): rows are read again, and a
/// showing underline follows.
pub fn sync(app: &mut Tern) {
	app.links.epoch += 1;
	if app.links.held || app.links.shown.is_some() {
		update(app);
	}
}

/// The worker answered: the underline shows (or not), a click that waited
/// opens and the phone's marks follow; the link preview takes the lines it
/// read.
pub fn poll(app: &mut Tern) {
	if app.links.exists.poll() {
		answered(app);
	}
	super::path_preview::poll(app);
}

/// Another machine's file hub answered stat request `ticket` (`kind`:
/// what the path is, `None` when there is nothing readable): as
/// [`poll`]. False when the request was not a link's.
pub fn answer(app: &mut Tern, ticket: u64, kind: Option<EntryKind>) -> bool {
	let kind = match kind {
		Some(EntryKind::Dir) => Kind::Dir,
		Some(EntryKind::File | EntryKind::Other) => Kind::File,
		None => Kind::Missing,
	};
	if !app.links.exists.answer(ticket, kind) {
		return false;
	}
	answered(app);
	true
}

/// An existence answer arrived: a click that waited opens, and the
/// underline follows.
fn answered(app: &mut Tern) {
	app.links.answers += 1;
	place_waiting(app);
	let t = &app.links.target;
	if let Some((until, alt)) = app.links.armed
		&& t.on
		&& let Some(kind) = app.links.exists.get(t.host, &t.path)
	{
		app.links.armed = None;
		if app.ui.now <= until {
			open(app, kind, alt);
		}
	}
	update(app);
}

/// A press on pane `over.pane`'s body: with the link modifier, on a path
/// that exists, opens it.
fn press(app: &mut Tern, over: Over, ev: &Event) {
	if ev.button != PointerButton::Primary || !link_mod(ev.mods) || ev.clicks > 1 {
		return;
	}
	app.links.over = Some(over);
	if app.links.held {
		update(app);
	} else {
		set_held(app, true);
	}
	let links = &app.links;
	let t = &links.target;
	if !t.on || t.key.is_none_or(|k| k.pane != over.pane) {
		return;
	}
	match links.exists.get(t.host, &t.path) {
		Some(kind) => open(app, kind, ev.mods.alt),
		None => app.links.armed = Some((app.ui.now + ARM_MS, ev.mods.alt)),
	}
}

/// Opens the target: a file in a file block (`beside`: a split beside the
/// pane), a directory in the Files pane.
fn open(app: &mut Tern, kind: Kind, beside: bool) {
	let t = &app.links.target;
	let Some(pane) = t.key.map(|k| k.pane) else {
		return;
	};
	let file = FileRef { host: t.host, path: t.path.clone() };
	let (line, col) = (t.line, t.col);
	open_path(app, pane, file, (line, col), kind, beside);
}

/// Opens `file`, linked in pane `pane`, as ⌘-click does: a file in a file
/// block at the line and column given (`beside`: a split beside the pane),
/// a directory in the Files pane.
pub(super) fn open_path(
	app: &mut Tern,
	pane: u64,
	file: FileRef,
	(line, col): (Option<u32>, Option<u32>),
	kind: Kind,
	beside: bool,
) {
	match kind {
		Kind::File => {
			app.session.focus(pane);
			let how = if beside {
				Where::Beside
			} else {
				Where::Default
			};
			let open = Open { file, line, col, how };
			file::open_from(app, open, crate::plugins::Origin::Link);
		},
		Kind::Dir => super::files::open_dir(app, &file),
		Kind::Missing => {},
	}
}

/// Finds the link under the pointer and shows its underline when its path
/// exists (asking the worker when unknown); hides it otherwise.
fn update(app: &mut Tern) {
	let shown = find(app).and_then(|over| {
		let Tern { ui, stage, links, session, files, .. } = app;
		match links.exists.get(links.target.host, &links.target.path) {
			Some(Kind::File | Kind::Dir) => {
				let grid = stage.grid(over.pane)?;
				let t = &links.target;
				let key = t.key?;
				let width = u32::from(key.width);
				let b = ui.rect(over.body);
				let mut shown = Shown {
					body: over.body,
					line: over.line,
					segs: [Seg { at: Vec2::ZERO, width: 0.0 }; MAX_ROWS as usize],
					n:    0,
				};
				// One segment per row the path covers.
				let mut at = t.start;
				while at < t.end {
					let (row, col) = (at / width, at % width);
					let stop = t.end.min((row + 1) * width);
					let r = grid.cell_rect(
						ui,
						key.row + u16::try_from(row).ok()?,
						u16::try_from(col).ok()?,
						u16::try_from(stop - at).ok()?,
					)?;
					shown.segs[usize::from(shown.n)] = Seg {
						at:    (r.origin() - b.origin()) + Vec2::Y * (r.h * (1.0 - UNDERLINE_LIFT)),
						width: r.w,
					};
					shown.n += 1;
					at = stop;
				}
				Some(shown)
			},
			Some(Kind::Missing) => None,
			None => {
				#[cfg(native)]
				if !links.exists.started() {
					let wake = session.waker_for(super::woken::Source::Termlinks);
					links.exists.start(wake);
				}
				let _ = session;
				let host = links.target.host;
				links.exists.ask(host, &links.target.path, |path| {
					files.stat(&FileRef { host, path: path.to_path_buf() })
				});
				None
			},
		}
	});
	show(app, shown);
}

/// Marks an in-app file target with its underline and native arrow, or
/// takes the mark away. URLs retain the grid's own link pointer.
fn show(app: &mut Tern, shown: Option<Shown>) {
	let ui = &mut app.ui;
	if let Some(old) = app.links.shown
		&& shown.is_none_or(|s| s.line != old.line)
		&& ui.contains(old.line)
	{
		ui.remove_class(old.line, "on");
		ui.remove_class(old.body, "link");
		ui.remove_attr(old.body, "title");
	}
	if let Some(s) = shown
		&& app.links.shown != shown
	{
		// A segment per row the path covers; spares from a longer path hide.
		while ui.children(s.line).len() < usize::from(s.n) {
			ui!(ui, s.line => <span/>);
		}
		for k in 0..ui.children(s.line).len() {
			let seg = ui.children(s.line)[k];
			if k < usize::from(s.n) {
				let Seg { at, width } = s.segs[k];
				ui.set_style(
					seg,
					InlineStyle::new()
						.with(P::Left, at.x)
						.with(P::Top, at.y)
						.with(P::Width, width),
				);
			} else {
				ui.set_style(seg, "display:none");
			}
		}
		ui.add_class(s.line, "on");
		ui.add_class(s.body, "link");
		// Resting on it shows where it leads: the path as resolved.
		let t = &app.links.target;
		let mut title = t.path.display().to_string();
		if let Some(line) = t.line {
			let _ = write!(title, ":{line}");
			if let Some(col) = t.col {
				let _ = write!(title, ":{col}");
			}
		}
		ui.set_attr(s.body, "title", title);
	}
	app.links.shown = shown;
}

/// Finds the link under the pointer into [`TermLinks::target`] (kept
/// while the pointer stays on it); the pane it is in, or `None` when there
/// is none.
fn find(app: &mut Tern) -> Option<Over> {
	let Tern { ui, stage, session, links, .. } = app;
	let over = links.over.filter(|o| links.held && o.cells);
	let Some(over) = over else {
		links.target.on = false;
		return None;
	};
	let found = (|| {
		let grid = stage.grid(over.pane)?;
		let pane = session.pane(over.pane)?;
		// A directory on yet another machine (ssh from the pane): nothing
		// here can reach its files.
		if pane.dir.host.is_some() {
			return None;
		}
		let host = hosts::host_of(pane.id);
		let screen = pane.term.as_ref().or(pane.ended.as_ref())?.screen();
		let (row, col) = cell_at(ui, grid, screen, over.x, over.y)?;
		let (first, rows) = wrapped_span(screen, row);
		let key = RowKey {
			pane: over.pane,
			row: first,
			rows,
			width: screen.cols(),
			offset: screen.display_offset(),
			history: screen.history_len(),
			epoch: links.epoch,
		};
		if links.row.key != Some(key) {
			links.row.read(screen, key);
		}
		let i = links.row.index(key.cell(row, col))?;
		let t = &mut links.target;
		if t.on && t.key == Some(key) && t.span.contains(&i) {
			return Some(());
		}
		t.on = false;
		let link = stencil_termview::pathlink::at(&links.row.chars, i)?;
		// A URL (plain or OSC 8) is the grid's to open.
		if screen.url_at(row, col).is_some() {
			return None;
		}
		links.written.clear();
		links.written.extend(&links.row.chars[link.path.clone()]);
		// Another machine's `~` stays as written: its hub expands it.
		let home = if hosts::on_this_machine(host) {
			links
				.home
				.get_or_insert_with(crate::session::home_dir)
				.as_path()
		} else {
			Path::new("~")
		};
		pathlink::resolve_in(&mut t.path, host, &links.written, &pane.dir.path, home);
		let cells = &links.row.cells;
		*t = Target {
			on: true,
			key: Some(key),
			start: cells[link.span.start],
			end: cells[link.span.end],
			span: link.span,
			host,
			path: std::mem::take(&mut t.path),
			line: link.line,
			col: link.col,
		};
		Some(())
	})();
	if found.is_none() {
		links.target.on = false;
	}
	found.map(|()| over)
}

/// The visible rows of the line visible row `row` is on, joining rows the
/// terminal autowrapped: the first and how many (at most [`MAX_ROWS`]).
fn wrapped_span(screen: &Screen, row: u16) -> (u16, u16) {
	let mut first = row;
	while first > 0 && row - first + 1 < MAX_ROWS && screen.wrapped(first - 1) {
		first -= 1;
	}
	let mut last = row;
	while last + 1 < screen.rows() && last - first + 1 < MAX_ROWS && screen.wrapped(last) {
		last += 1;
	}
	(first, last - first + 1)
}

impl RowKey {
	/// Visible cell (`row`, `col`) of the line as one offset: rows run on
	/// from each other's ends.
	fn cell(self, row: u16, col: u16) -> u32 {
		u32::from(row - self.row) * u32::from(self.width) + u32::from(col)
	}
}

/// The visible cell under viewport point (`x`, `y`) of `grid`.
fn cell_at(ui: &mut Ui<Tern>, grid: &Grid, screen: &Screen, x: f32, y: f32) -> Option<(u16, u16)> {
	let (rows, cols) = (screen.rows(), screen.cols());
	let first = grid.cell_rect(ui, 0, 0, 1)?;
	if first.w <= 0.0 || first.h <= 0.0 || rows == 0 {
		return None;
	}
	let col = ((x - first.x) / first.w).floor();
	if col < 0.0 || col >= f32::from(cols) {
		return None;
	}
	let on = |ui: &mut Ui<Tern>, row: u16| {
		grid
			.cell_rect(ui, row, 0, 1)
			.map(|r| (r.y <= y, y < r.y + r.h))
	};
	// Rows of one height: the row is a division away; surface blocks
	// between rows make it a search.
	let guess = ((y - first.y) / first.h)
		.floor()
		.clamp(0.0, f32::from(rows - 1)) as u16;
	let row = if on(ui, guess)? == (true, true) {
		guess
	} else {
		let (mut lo, mut hi) = (0, rows);
		while lo + 1 < hi {
			let mid = lo.midpoint(hi);
			if on(ui, mid)?.0 {
				lo = mid;
			} else {
				hi = mid;
			}
		}
		(on(ui, lo)? == (true, true)).then_some(lo)?
	};
	Some((row, col as u16))
}

impl Row {
	/// Reads the line `key` names: its visible rows, one after another.
	fn read(&mut self, screen: &Screen, key: RowKey) {
		self.key = Some(key);
		self.chars.clear();
		self.cells.clear();
		let mut next = 0u32;
		for r in 0..key.rows {
			// A row's unreported tail (the blank a wide character left when it
			// wrapped) is not text: the next row's text follows on directly.
			let base = u32::from(r) * u32::from(key.width);
			next = next.max(base);
			for run in screen.runs(key.row + r) {
				let col = base + u32::from(run.col);
				// Cells no run reports (a wide block's others) read as blanks.
				while next < col {
					self.chars.push(' ');
					self.cells.push(next);
					next += 1;
				}
				next = col + u32::from(run.cols);
				if run.multicell.is_some() {
					self.chars.push(' ');
					self.cells.push(col);
					continue;
				}
				// Wide characters take two columns: where the run is wider than
				// its characters, non-ASCII ones are taken as the wide ones.
				let count = run.text.chars().count();
				let mut wide = usize::from(run.cols).saturating_sub(count);
				let mut at = col;
				for c in run.text.chars() {
					self.chars.push(c);
					self.cells.push(at);
					at += if zero_width(c) {
						0
					} else if wide > 0 && !c.is_ascii() {
						wide -= 1;
						2
					} else {
						1
					};
				}
			}
		}
		self.cells.push(next);
	}

	/// The character at `cell` ([`RowKey::cell`]).
	fn index(&self, cell: u32) -> Option<usize> {
		let starts = &self.cells[..self.chars.len()];
		let i = starts.partition_point(|&c| c <= cell).checked_sub(1)?;
		(cell < self.cells[i + 1].max(starts[i] + 1)).then_some(i)
	}
}

/// Whether `c` takes no column of its own (combining marks, joiners,
/// variation selectors).
const fn zero_width(c: char) -> bool {
	matches!(c, '\u{0300}'..='\u{036F}' | '\u{200B}'..='\u{200F}' | '\u{20D0}'..='\u{20FF}' | '\u{FE00}'..='\u{FE0F}' | '\u{FE20}'..='\u{FE2F}')
}

/// Whether a check is under way for the link under the pointer, or for a
/// path the phone would mark (scenarios wait for the answers).
pub fn pending(app: &Tern) -> bool {
	let links = &app.links;
	let t = &links.target;
	(links.held && t.on && links.exists.get(t.host, &t.path).is_none())
		|| links.marks.iter().any(|m| m.waiting)
}

/// The link under the pointer for the `state` JSON: its pane, path,
/// position, what it names and whether it is underlined.
pub fn state(app: &Tern) -> Value {
	let links = &app.links;
	let t = &links.target;
	if !links.held || !t.on {
		return Value::Null;
	}
	let width = t.key.map_or(1, |k| u32::from(k.width).max(1));
	json!({
		"pane": t.key.map(|k| k.pane),
		"row": t.key.map(|k| u32::from(k.row) + t.start / width),
		"from": t.start % width,
		"cols": t.end - t.start,
		"rows": (t.end.max(t.start + 1) - 1) / width - t.start / width + 1,
		"path": t.path.to_string_lossy(),
		"line": t.line,
		"col": t.col,
		"host": t.host,
		"kind": links.exists.get(t.host, &t.path).map(|k| format!("{k:?}").to_lowercase()),
		"underlined": links.shown.is_some(),
	})
}

impl PaneMarks {
	/// No marks yet for pane `pane`, its body and underline layer.
	const fn new(pane: u64, body: NodeId, layer: NodeId) -> Self {
		Self {
			pane,
			body,
			layer,
			scan: None,
			cwd: PathBuf::new(),
			place: None,
			marks: Vec::new(),
			segs: Vec::new(),
			waiting: false,
			pressed: None,
		}
	}

	/// Takes every mark away (the pane hid, or its program took the screen
	/// or the mouse).
	fn clear(&mut self, ui: &mut Ui<Tern>) {
		if self.scan.is_none() && self.segs.is_empty() {
			return;
		}
		ui.clear_children(self.layer);
		self.scan = None;
		self.place = None;
		self.marks.clear();
		self.segs.clear();
		self.waiting = false;
		self.pressed = None;
	}

	/// The mark under viewport point (`x`, `y`), give or take [`SLOP`].
	fn at(&self, x: f32, y: f32) -> Option<usize> {
		self
			.segs
			.iter()
			.find(|(_, r)| {
				r.x - SLOP <= x && x < r.x + r.w + SLOP && r.y - SLOP <= y && y < r.y + r.h + SLOP
			})
			.map(|&(k, _)| k)
	}

	/// The viewport rect around mark `k`'s cells, all rows of it.
	fn rect(&self, k: usize) -> Option<Rect> {
		self
			.segs
			.iter()
			.filter(|(m, _)| *m == k)
			.map(|&(_, r)| r)
			.reduce(|a, b| a.union(&b))
	}

	/// Marks mark `k` (or none) as the one a finger is on: its underline
	/// brightens.
	fn press(&mut self, ui: &mut Ui<Tern>, k: Option<usize>) {
		self.pressed = k;
		for (i, &(m, _)) in self.segs.iter().enumerate() {
			let seg = ui.children(self.layer).get(i).copied();
			if let Some(seg) = seg {
				ui.toggle_class(seg, "down", k == Some(m));
			}
		}
	}

	/// Places an underline under every mark whose path exists and every
	/// URL, a segment per row it covers; notes whether a path is still
	/// being checked.
	fn place(&mut self, ui: &mut Ui<Tern>, grid: &Grid, exists: &pathlink::Exists) {
		self.segs.clear();
		self.waiting = false;
		let offset = self.scan.map_or(0, |key| key.offset);
		for (k, mark) in self.marks.iter().enumerate() {
			if let Link::Path { file, .. } = &mark.link {
				match exists.get(file.host, &file.path) {
					Some(Kind::File | Kind::Dir) => {},
					Some(Kind::Missing) => continue,
					None => {
						self.waiting = true;
						continue;
					},
				}
			}
			let width = u32::from(mark.width.max(1));
			let mut at = mark.start;
			while at < mark.end {
				let (row, col) = (at / width, at % width);
				let stop = mark.end.min((row + 1) * width);
				let Some(row) = u16::try_from(row)
					.ok()
					.and_then(|r| mark.row.checked_add(r))
				else {
					break;
				};
				// A row a chat, a block or the dock stands over gets no mark:
				// its text doesn't show.
				if grid.row_shows(ui, row, offset)
					&& let Some(r) = cells(ui, grid, row, col, stop - at)
				{
					self.segs.push((k, r));
				}
				at = stop;
			}
		}
		let b = ui.rect(self.body);
		while ui.children(self.layer).len() < self.segs.len() {
			ui!(ui, self.layer => <span/>);
		}
		for i in 0..ui.children(self.layer).len() {
			let seg = ui.children(self.layer)[i];
			let Some(&(k, r)) = self.segs.get(i) else {
				ui.set_style(seg, "display:none");
				continue;
			};
			ui.set_style(
				seg,
				InlineStyle::new()
					.with(P::Left, r.x - b.x)
					.with(P::Top, r.y - b.y + r.h * (1.0 - UNDERLINE_LIFT))
					.with(P::Width, r.w),
			);
			ui.toggle_class(seg, "url", matches!(self.marks[k].link, Link::Url { .. }));
			ui.toggle_class(seg, "down", self.pressed == Some(k));
		}
		if self.pressed.is_some_and(|k| k >= self.marks.len()) {
			self.pressed = None;
		}
	}
}

/// The viewport rect of `cols` cells from column `col` of visible row `row`.
fn cells(ui: &mut Ui<Tern>, grid: &Grid, row: u16, col: u32, cols: u32) -> Option<Rect> {
	grid.cell_rect(ui, row, u16::try_from(col).ok()?, u16::try_from(cols).ok()?)
}

/// Marks the links in the visible rows of each pane's grid on the phone.
///
/// None elsewhere: the marks go when the phone shell does, and the link
/// under the pointer is looked for again when the layout or its screen
/// changed ([`follow`]). Runs after
/// every frame's layout: a pane's rows are read again when its screen,
/// scroll or directory changed, its marks placed again when the grid
/// moved or existence answers arrived; otherwise it reads two rects.
pub fn fit(app: &mut Tern) {
	if !phone::on(app) {
		for m in std::mem::take(&mut app.links.marks) {
			if app.ui.contains(m.layer) {
				app.ui.remove(m.layer);
			}
		}
		follow(app);
		return;
	}
	let mut grids = std::mem::take(&mut app.links.grids);
	grids.clear();
	grids.extend(app.stage.grids_mut().map(|(id, root, _)| (id, root)));
	let Tern { ui, links, .. } = app;
	links.marks.retain(|m| {
		let keep = grids.iter().any(|&(id, _)| id == m.pane) && ui.contains(m.body);
		if !keep && ui.contains(m.layer) {
			ui.remove(m.layer);
		}
		keep
	});
	for &(id, root) in &grids {
		fit_pane(app, id, root);
	}
	app.links.grids = grids;
}

/// While the link modifier is held over a pane (or an underline shows),
/// looks for the link under the pointer again once the frame's layout or
/// the pane's screen changed since it was last looked for: a pane resized
/// or moved (a file opening beside it), output reflowed or scrolled. The
/// underline then follows the link to its new cells, or goes, and is not
/// left where the link was; otherwise this reads two rects.
fn follow(app: &mut Tern) {
	let links = &app.links;
	let over = links.over.filter(|_| links.held || links.shown.is_some());
	let placed = over.and_then(|over| {
		let Tern { ui, stage, session, .. } = &mut *app;
		let pane = session.pane(over.pane)?;
		let screen = pane.term.as_ref().or(pane.ended.as_ref())?.screen();
		let grid = stage.grid(over.pane)?;
		Some(Placed {
			pane:    over.pane,
			body:    ui.rect(over.body),
			first:   grid.cell_rect(ui, 0, 0, 1)?,
			version: screen.version(),
			offset:  screen.display_offset(),
			cols:    screen.cols(),
		})
	});
	if placed == app.links.placed {
		return;
	}
	app.links.placed = placed;
	if placed.is_some() || app.links.shown.is_some() {
		// The rows read before may be stale.
		app.links.epoch += 1;
		update(app);
	}
}

/// Places again the phone's marks that waited on existence answers (one
/// arrived): the paths found to exist get their underlines now, not at the
/// next frame something else causes.
fn place_waiting(app: &mut Tern) {
	let Tern { ui, stage, links, .. } = app;
	let TermLinks { marks, exists, answers, .. } = links;
	for m in marks.iter_mut().filter(|m| m.waiting) {
		let Some(grid) = stage.grid(m.pane) else {
			continue;
		};
		m.place(ui, grid, exists);
		if let Some(place) = &mut m.place {
			place.answers = *answers;
		}
	}
}

/// [`fit`] for pane `id` (its `.tn-pane` is `root`).
fn fit_pane(app: &mut Tern, id: u64, root: NodeId) {
	let at = if let Some(at) = app.links.marks.iter().position(|m| m.pane == id) {
		at
	} else {
		let ui = &mut app.ui;
		let Some(body) = ui
			.children(root)
			.iter()
			.copied()
			.find(|&n| ui.has_class(n, "tn-body"))
		else {
			return;
		};
		let layer = ui!(ui, body => <div class="tn-marks" aria-hidden="true"/>).root;
		app.links.marks.push(PaneMarks::new(id, body, layer));
		app.links.marks.len() - 1
	};
	let Tern { ui, stage, session, links, files, .. } = app;
	let TermLinks { marks, exists, home, line, written, answers, .. } = links;
	let m = &mut marks[at];
	let b = ui.rect(m.body);
	let vp = ui.viewport;
	let visible =
		b.w > 0.0 && b.h > 0.0 && b.x < vp.w && b.y < vp.h && b.x + b.w > 0.0 && b.y + b.h > 0.0;
	let pane = session.pane(id);
	let term = pane.and_then(|p| p.term.as_ref().or(p.ended.as_ref()));
	let (Some(pane), Some(term), Some(grid), true) = (pane, term, stage.grid(id), visible) else {
		m.clear(ui);
		return;
	};
	let screen = term.screen();
	if !marked(screen) {
		m.clear(ui);
		return;
	}
	let key = ScanKey {
		version: screen.version(),
		offset:  screen.display_offset(),
		history: screen.history_len(),
		cols:    screen.cols(),
		rows:    screen.rows(),
	};
	if m.scan != Some(key) || m.cwd != pane.dir.path {
		let host = hosts::host_of(id);
		// Another machine's `~` stays as written: its hub expands it.
		let home = if hosts::on_this_machine(host) {
			home.get_or_insert_with(crate::session::home_dir).as_path()
		} else {
			Path::new("~")
		};
		// A directory on yet another machine (ssh from the pane): its paths
		// link nothing; URLs still do.
		let cwd = pane.dir.host.is_none().then_some(pane.dir.path.as_path());
		scan(&mut m.marks, line, written, screen, key, host, cwd, home);
		m.cwd.clone_from(&pane.dir.path);
		m.scan = Some(key);
		m.place = None;
		#[cfg(native)]
		if !exists.started() && m.marks.iter().any(|k| matches!(k.link, Link::Path { .. })) {
			exists.start(session.waker_for(super::woken::Source::Termlinks));
		}
		for mark in &m.marks {
			if let Link::Path { file, .. } = &mark.link {
				let host = file.host;
				exists.ask(host, &file.path, |path| {
					files.stat(&FileRef { host, path: path.to_path_buf() })
				});
			}
		}
	}
	let Some(first) = grid.cell_rect(ui, 0, 0, 1) else {
		return;
	};
	let place = PlaceKey { answers: *answers, body: b, first };
	if m.place != Some(place) {
		m.place(ui, grid, exists);
		m.place = Some(place);
	}
}

/// Whether the phone marks the links in `screen`'s rows: not for a
/// full-screen program or one that takes the mouse, nor while a surface
/// stands over the grid (a screen surface covering the pane, a live inline
/// one owning it: a chat's transcript and composer show where the rows'
/// text would).
fn marked(screen: &Screen) -> bool {
	!screen.alt_screen()
		&& !screen.mouse_reporting()
		&& screen.surfaces().live().is_none_or(|s| {
			s.mode() != SurfaceMode::Screen
				&& !(s.mode() == SurfaceMode::Inline && s.state() == SurfaceState::Live)
		})
}

/// Reads `screen`'s visible rows (`key`) into `out`: each URL, and each
/// path (resolved against `cwd` and `home` on `host`; none without `cwd`)
/// that reads as one, a separator or a position in it. At most
/// [`MAX_MARKS`].
#[expect(clippy::too_many_arguments, reason = "the scratch buffers and the pane's facts")]
fn scan(
	out: &mut Vec<Mark>,
	line: &mut Row,
	written: &mut String,
	screen: &Screen,
	key: ScanKey,
	host: HostId,
	cwd: Option<&Path>,
	home: &Path,
) {
	out.clear();
	let rows = key.rows;
	let width = u32::from(key.cols.max(1));
	let mut r = 0;
	while r < rows && out.len() < MAX_MARKS {
		let mut last = r;
		while last + 1 < rows && last - r + 1 < MAX_ROWS && screen.wrapped(last) {
			last += 1;
		}
		let rk = RowKey {
			pane:    0,
			row:     r,
			rows:    last - r + 1,
			width:   key.cols,
			offset:  key.offset,
			history: key.history,
			epoch:   0,
		};
		line.read(screen, rk);
		let chars = &line.chars;
		let cells = &line.cells;
		let mark = |start: usize, end: usize, link: Link| Mark {
			row: r,
			width: key.cols,
			start: cells[start],
			end: cells[end],
			link,
		};
		let url_at = |at: usize| {
			let cell = cells[at];
			let row = r.checked_add(u16::try_from(cell / width).ok()?)?;
			screen.url_at(row, u16::try_from(cell % width).ok()?)
		};
		// URLs first: what they hold is no path.
		let urls = out.len();
		let mut j = 0;
		while j < chars.len() && out.len() < MAX_MARKS {
			if !chars[j..].starts_with(&[':', '/', '/']) {
				// A URL written without a scheme starts a word; the screen
				// tells which are (and opens them with the `http://` it adds).
				if (j == 0 || !chars[j - 1].is_alphanumeric())
					&& chars[j].is_ascii_alphanumeric()
					&& let Some(url) = url_at(j).filter(|u| !u.hyperlink)
					&& let Some(text) = url.url.strip_prefix("http://")
				{
					// Its cells are the text matched, not the URL's length; a
					// URL the screen continued past this line ends with it.
					let n = chars[j..]
						.iter()
						.zip(text.chars())
						.take_while(|&(&a, b)| a == b)
						.count();
					if n > 0 && (n == text.chars().count() || j + n == chars.len()) {
						out.push(mark(j, j + n, Link::Url { url: url.url, hyperlink: false }));
						j += n;
						continue;
					}
				}
				j += 1;
				continue;
			}
			let mut s = j;
			while s > 0
				&& (chars[s - 1].is_ascii_alphanumeric() || matches!(chars[s - 1], '+' | '-' | '.'))
			{
				s -= 1;
			}
			let url = (s < j).then(|| url_at(s)).flatten();
			let Some(url) = url else {
				j += 3;
				continue;
			};
			let end = (s + url.url.chars().count()).clamp(j + 3, chars.len());
			out.push(mark(s, end, Link::Url { url: url.url, hyperlink: url.hyperlink }));
			j = end;
		}
		let Some(cwd) = cwd else {
			r = last + 1;
			continue;
		};
		let mut i = 0;
		while i < chars.len() && out.len() < MAX_MARKS {
			if breaks(chars[i]) {
				i += 1;
				continue;
			}
			if let Some(url) = out[urls..].iter().find(|u| {
				let at = cells[i];
				u.start <= at && at < u.end
			}) {
				let end = url.end;
				while i < chars.len() && cells[i] < end {
					i += 1;
				}
				continue;
			}
			let found = stencil_termview::pathlink::at(chars, i).filter(|f| f.span.end > i);
			let Some(found) = found else {
				while i < chars.len() && !breaks(chars[i]) {
					i += 1;
				}
				continue;
			};
			i = found.span.end;
			let path = &chars[found.path.clone()];
			let sep = path.iter().any(|&c| matches!(c, '/' | '\\'));
			if !(sep || found.line.is_some())
				|| path.iter().all(|&c| matches!(c, '/' | '\\' | '.' | '~'))
			{
				continue;
			}
			written.clear();
			written.extend(path);
			let mut resolved = PathBuf::new();
			pathlink::resolve_in(&mut resolved, host, written, cwd, home);
			let link = Link::Path {
				file:    FileRef { host, path: resolved },
				written: written.clone(),
				line:    found.line,
				col:     found.col,
			};
			out.push(mark(found.span.start, found.span.end, link));
		}
		r = last + 1;
	}
}

/// Whether `c` ends a path as [`stencil_termview::pathlink`] reads them:
/// whitespace, quotes, brackets, the separators tool output puts around
/// paths, box drawing and icon glyphs (where a scan for the next path may
/// start again).
fn breaks(c: char) -> bool {
	c.is_whitespace()
		|| c.is_control()
		|| matches!(c, '"' | '\'' | '`' | '(' | ')' | '{' | '}' | '<' | '>' | '|' | ',' | ';' | '=')
		|| ('\u{2500}'..='\u{259F}').contains(&c)
		|| ('\u{E000}'..='\u{F8FF}').contains(&c)
}

/// A finger landed at (`x`, `y`) on pane `pane`'s body: the mark under it
/// brightens.
fn touch_down(app: &mut Tern, pane: u64, x: f32, y: f32) {
	let Tern { ui, links, .. } = app;
	if let Some(m) = links.marks.iter_mut().find(|m| m.pane == pane) {
		let k = m.at(x, y);
		m.press(ui, k);
	}
}

/// The finger lifted (`kept`: as a tap may, the click to come opens the
/// mark) or panned away: the underline dims back.
fn lift(app: &mut Tern, pane: u64, kept: bool) {
	let Tern { ui, links, .. } = app;
	if let Some(m) = links.marks.iter_mut().find(|m| m.pane == pane)
		&& let Some(k) = m.pressed
	{
		m.press(ui, None);
		if kept {
			m.pressed = Some(k);
		}
	}
}

/// A tap on pane `pane`'s body: on the mark the finger went down on, opens
/// it.
fn tap(app: &mut Tern, pane: u64, ev: &Event) {
	let Some(m) = app.links.marks.iter_mut().find(|m| m.pane == pane) else {
		return;
	};
	let Some(k) = m.pressed.take() else {
		return;
	};
	if m.at(ev.x, ev.y) != Some(k) {
		return;
	}
	let link = m.marks[k].link.clone();
	open_link(app, pane, &link);
}

/// Opens `link`, marked in pane `pane`: a path as ⌘-click does, a URL as
/// the grid does (an OSC 8 one after [`super::ask::hyperlink`]).
pub(super) fn open_link(app: &mut Tern, pane: u64, link: &Link) {
	match link {
		Link::Path { file, line, col, .. } => {
			let kind = kind(app, file).unwrap_or(Kind::File);
			open_path(app, pane, file.clone(), (*line, *col), kind, false);
		},
		Link::Url { url, hyperlink: true } => app.open_hyperlink(pane, url, Modifiers::default()),
		Link::Url { url, hyperlink: false } => app.open_url(pane, url, Modifiers::default()),
	}
}

/// What `file` names, when known.
pub(super) fn kind(app: &Tern, file: &FileRef) -> Option<Kind> {
	app.links.exists.get(file.host, &file.path)
}

/// The middle of the first underline of the first link the phone marks in
/// pane `id` whose path (as written) or URL holds `text` (scenarios hold
/// it).
pub fn mark_point(app: &Tern, id: u64, text: &str) -> Option<Vec2> {
	let m = app.links.marks.iter().find(|m| m.pane == id)?;
	m.segs.iter().find_map(|&(k, r)| {
		let found = match &m.marks[k].link {
			Link::Path { written, .. } => written.contains(text),
			Link::Url { url, .. } => url.contains(text),
		};
		found.then_some(r.center())
	})
}

/// The link the phone marks under viewport point (`x`, `y`) of pane `id`,
/// and the viewport rect around its cells; the finger's press on it ends.
pub fn held(app: &mut Tern, id: u64, x: f32, y: f32) -> Option<(Link, Rect)> {
	let Tern { ui, links, .. } = app;
	let m = links.marks.iter_mut().find(|m| m.pane == id)?;
	m.press(ui, None);
	let k = m.at(x, y)?;
	Some((m.marks[k].link.clone(), m.rect(k)?))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The URL marks [`scan`] finds on a 30×3 screen showing `text`: their
	/// first and after-last cells and URLs.
	fn urls(text: &str) -> Vec<(u32, u32, String)> {
		let mut screen = Screen::new(30, 3);
		screen.feed(text.as_bytes());
		scanned(&screen)
			.into_iter()
			.filter_map(|m| match m.link {
				Link::Url { url, .. } => Some((m.start, m.end, url)),
				Link::Path { .. } => None,
			})
			.collect()
	}

	/// The marks the phone draws over `screen`'s rows, as [`fit_pane`]
	/// reads them.
	fn scanned(screen: &Screen) -> Vec<Mark> {
		let mut out = Vec::new();
		if !marked(screen) {
			return out;
		}
		let key = ScanKey {
			version: 0,
			offset:  0,
			history: 0,
			cols:    screen.cols(),
			rows:    screen.rows(),
		};
		let (mut line, mut written) = (Row::default(), String::new());
		scan(&mut out, &mut line, &mut written, screen, key, hosts::LOCAL, None, Path::new("/"));
		out
	}

	#[test]
	fn rows_a_chat_stands_over_get_no_marks() {
		let config = stencil_term::Config { surfaces: true, ..stencil_term::Config::default() };
		let mut screen = Screen::with_config(40, 6, config);
		let tsp = |verb: &str, body: Value| format!("\x1b_tsp;{verb};{body}\x1b\\");
		screen.feed(b"$ omp\r\n");
		screen.feed(tsp("o", json!({"id": "s1"})).as_bytes());
		// What the shell or the program left on the grid under the chat.
		screen.feed(b"\r\n/tmp/x/ovnfs.sock see https://example.com/a\r\n");
		assert_eq!(scanned(&screen).len(), 0, "the live chat owns the pane");
		screen.feed(tsp("f", json!({"sf": "s1", "s": 1, "ops": [["suspend"]]})).as_bytes());
		assert_eq!(scanned(&screen).len(), 1, "suspended, it hands the rows back");
		screen.feed(tsp("o", json!({"id": "s2", "mode": "screen"})).as_bytes());
		assert_eq!(scanned(&screen).len(), 0, "a screen surface covers them");
		screen.feed(tsp("x", json!({"id": "s2"})).as_bytes());
		assert_eq!(scanned(&screen).len(), 1, "plain terminal output keeps its marks");
	}

	#[test]
	fn a_url_without_a_scheme_marks_its_cells() {
		assert_eq!(urls("see www.example.com now"), [(4, 19, "http://www.example.com".to_owned())]);
		assert_eq!(urls("go https://www.example.com"), [(
			3,
			26,
			"https://www.example.com".to_owned()
		)]);
		assert_eq!(urls("www.conf and a.www.example.com"), []);
	}
}
