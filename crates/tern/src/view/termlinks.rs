//! ⌘-click on file paths in terminal output (Ctrl elsewhere), as iTerm and
//! VS Code's terminal do.
//!
//! `path`, `path:line`, `path:line:col`, `path:10-20`, `path#L10` and the
//! other forms [`stencil_termview::pathlink`] reads link (a range opens at
//! its first line).
//!
//! While the link modifier is held over a pane's cells, the path under the
//! pointer is underlined in the accent color with the native arrow once
//! the path is known to exist; the underline follows modifier
//! presses and releases without the pointer moving (the document's key
//! listeners report them), and goes when the pointer leaves the pane.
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

use std::{
	ops::Range,
	path::{Path, PathBuf},
};

use serde_json::{Value, json};
use stencil_term::Screen;
use stencil_termview::Grid;
use stencil_ui::{
	Event, EventKind, InlineStyle, Modifiers, NodeId, PointerButton, Ui, css::Property as P, ui,
};

use super::{
	Tern,
	file::{self, FileRef, Open, Where},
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

/// The terminal links' state.
#[derive(Default)]
pub struct TermLinks {
	/// The link modifier is held, as last reported.
	held:    bool,
	/// The pane body under the pointer.
	over:    Option<Over>,
	/// Bumped when screens may have changed (a stage sync): rows read
	/// before are read again.
	epoch:   u64,
	/// The row last read.
	row:     Row,
	/// The link under the pointer.
	target:  Target,
	/// The underline showing: its pane body, node and place.
	shown:   Option<Shown>,
	/// A click waiting for its path's existence: until when, and whether
	/// ⌥ was held.
	armed:   Option<(f64, bool)>,
	/// Existence answers and the worker.
	exists:  pathlink::Exists,
	/// This machine's home directory (`~`), once needed.
	home:    Option<PathBuf>,
	/// Scratch: the path as written.
	written: String,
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

/// The underline on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
	/// Its pane's `.tn-body`.
	body: NodeId,
	/// The underline.
	line: NodeId,
	/// Left, top and width in the body (px) of each row's segment.
	segs: [[f32; 3]; MAX_ROWS as usize],
	/// Segments in use.
	n:    u8,
}

/// Whether `mods` hold the link modifier (the grid's own for URLs): the
/// platform's shortcut key, ⌘ on Apple systems, else Ctrl (which PC hosts
/// report as `primary`).
const fn link_mod(mods: Modifiers) -> bool {
	mods.primary
}

/// Mounts pane `pane`'s underline into its body and listens there.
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
		press(
			app,
			Over { pane, body, line, x: ev.x, y: ev.y, cells: on_cells(&app.ui, ev.target) },
			ev,
		);
	});
}

/// Whether `target` is the grid's cells rather than surface content, the
/// scrollbar or the back-to-live pill.
fn on_cells(ui: &Ui<Tern>, target: NodeId) -> bool {
	for node in ui.inclusive_ancestors(target) {
		if ["tv-block", "tv-dock", "tv-layer", "tv-cover", "tv-bar", "tv-back"]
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

/// The worker answered: the underline shows (or not), and a click that
/// waited opens.
pub fn poll(app: &mut Tern) {
	if app.links.exists.poll() {
		answered(app);
	}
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
					segs: [[0.0; 3]; MAX_ROWS as usize],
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
					shown.segs[usize::from(shown.n)] =
						[r.x - b.x, r.y - b.y + r.h * (1.0 - UNDERLINE_LIFT), r.w];
					shown.n += 1;
					at = stop;
				}
				Some(shown)
			},
			Some(Kind::Missing) => None,
			None => {
				#[cfg(not(target_arch = "wasm32"))]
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
				let [x, y, w] = s.segs[k];
				ui.set_style(
					seg,
					InlineStyle::new()
						.with(P::Left, x)
						.with(P::Top, y)
						.with(P::Width, w),
				);
			} else {
				ui.set_style(seg, "display:none");
			}
		}
		ui.add_class(s.line, "on");
		ui.add_class(s.body, "link");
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
		if pane.cwd_host.is_some() {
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
		pathlink::resolve_in(&mut t.path, host, &links.written, &pane.cwd, home);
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

/// Whether a check is under way for the link under the pointer (scenarios
/// wait for the answer).
pub fn pending(app: &Tern) -> bool {
	let links = &app.links;
	let t = &links.target;
	links.held && t.on && links.exists.get(t.host, &t.path).is_none()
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
