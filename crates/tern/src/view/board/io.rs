//! A board block's file: reading it, writing every change at once (through
//! `files::disk::save`: symlinks followed, the file replaced atomically), the
//! watch that reloads what other programs write, and Open board….
//!
//! The view keeps the text it last read or wrote ([`BoardView::disk`]): a
//! watch event whose file still reads the same is the view's own write and
//! changes nothing. Another program's write replaces the board and starts a
//! new undo history (undoing past it would silently drop that write); one
//! that lands during an inline edit or a drag waits for it to end.

use std::{
	io,
	path::{Path, PathBuf},
	sync::atomic::Ordering,
};

use stencil_board::Board;
use stencil_kit::ToastLevel;
use stencil_window::{DialogId, DialogResult, FileFilter, OpenDialog};

use super::{BoardView, Phase};
use crate::{
	session::{Pane, Toast, file::Where},
	view::Tern,
};

/// A UTF-8 byte order mark.
const BOM: &str = "\u{feff}";

/// How long the watch gathers changes before it reports.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const WATCH_LATENCY: std::time::Duration = std::time::Duration::from_millis(120);

/// Block `id`'s file.
fn path_of(app: &Tern, id: u64) -> Option<PathBuf> {
	app.session
		.pane(id)
		.and_then(Pane::board)
		.map(|b| b.path.clone())
}

/// Reads `path`: its text (without a byte order mark) and whether it had
/// one; `None` when there is no such file.
fn read(path: &Path) -> io::Result<Option<(String, bool)>> {
	match std::fs::read(path) {
		Ok(bytes) => {
			let text = String::from_utf8(bytes)
				.map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the file isn't UTF-8 text"))?;
			Ok(Some(match text.strip_prefix(BOM) {
				Some(rest) => (rest.to_owned(), true),
				None => (text, false),
			}))
		},
		Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
		Err(e) => Err(e),
	}
}

/// Reads block `id`'s file for the first time (the web client can't: it
/// says so).
pub(super) fn load(app: &mut Tern, id: u64) {
	let _span = tracing::debug_span!("board_load", id).entered();
	if cfg!(target_arch = "wasm32") {
		if let Some(view) = app.stage.board_mut(id) {
			view.phase = Phase::Away;
		}
		return;
	}
	let Some(path) = path_of(app, id) else {
		return;
	};
	let read = read(&path);
	if let Some(view) = app.stage.board_mut(id) {
		apply(view, read);
	}
}

/// Replaces `view`'s board with what was read (the template for a missing
/// file), keeping the selection on the same card when it is still there
/// (by its text, else its place) and starting a new history.
fn apply(view: &mut BoardView, read: io::Result<Option<(String, bool)>>) {
	let (text, bom) = match read {
		Ok(Some((text, bom))) => (Some(text), bom),
		Ok(None) => (None, false),
		Err(e) => {
			tracing::warn!(id = view.id, error = %e, "cannot read the board");
			view.phase = Phase::Failed(e.to_string());
			view.rev += 1;
			return;
		},
	};
	let near = |id: Option<stencil_board::CardId>| {
		let id = id?;
		let text = view.board.card(id)?.text.clone();
		Some((text, view.board.find(id)?))
	};
	let cursor = near(view.cursor);
	let details = near(view.details);
	view.board = text.as_deref().map_or_else(Board::template, Board::parse);
	view.epoch = super::api::epoch();
	view.disk = text;
	view.bom = bom;
	view.phase = Phase::Ready;
	view.history.clear();
	view.rev += 1;
	let board = &view.board;
	let find = |near: Option<(String, (usize, usize))>| {
		let (text, (lane, at)) = near?;
		board
			.lanes
			.iter()
			.flat_map(|l| &l.cards)
			.find(|c| c.text == text)
			.or_else(|| {
				let lane = board.lanes.get(lane)?;
				lane.cards.get(at.min(lane.cards.len().checked_sub(1)?))
			})
			.map(|c| c.id)
	};
	view.cursor = find(cursor);
	view.details = find(details);
	view.lane = view.lane.min(board.lanes.len().saturating_sub(1));
}

/// Writes block `id`'s board to its file when it differs from what is
/// there; a failure says so in a toast (the board keeps the change, and
/// the next one tries again).
pub(super) fn save(app: &mut Tern, id: u64) {
	let _ = save_result(app, id);
}

/// Saves through the UI's autosave path, also reporting failures to API
/// callers.
pub(super) fn save_result(app: &mut Tern, id: u64) -> Result<(), String> {
	let path = path_of(app, id).ok_or("board pane disappeared")?;
	let view = app.stage.board_mut(id).ok_or("board view disappeared")?;
	if view.phase != Phase::Ready {
		return Err("board has not loaded".into());
	}
	let text = view.board.to_markdown();
	if view.disk.as_deref() == Some(text.as_str()) {
		return Ok(());
	}
	let _span = tracing::debug_span!("board_save", id, bytes = text.len()).entered();
	let created = view.disk.is_none();
	let bytes = if view.bom {
		format!("{BOM}{text}")
	} else {
		text.clone()
	};
	match write(&path, bytes.as_bytes()) {
		Ok(()) => {
			view.disk = Some(text);
			if created {
				app.session.toasts.push(Toast {
					level: ToastLevel::Success,
					text:  format!("Created {}", file_name(&path)),
					sub:   crate::session::display_path(&path),
					pane:  None,
				});
			}
			Ok(())
		},
		Err(e) => {
			tracing::warn!(id, error = %e, "cannot save the board");
			app.session.toasts.push(Toast {
				level: ToastLevel::Error,
				text:  format!("Couldn't save {}", file_name(&path)),
				sub:   e.to_string(),
				pane:  Some(id),
			});
			Err(e.to_string())
		},
	}
}

/// Writes `bytes` to `path` as the file hub saves (desktop).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
	crate::files::disk::save(path, [std::borrow::Cow::Borrowed(bytes)]).map(drop)
}

/// The web client writes no files (its blocks never load).
#[cfg(target_arch = "wasm32")]
pub(super) fn write(_: &Path, _: &[u8]) -> io::Result<()> {
	Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// `path`'s file name.
fn file_name(path: &Path) -> String {
	path
		.file_name()
		.map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Keeps a watch on every read board's file (a missing one is watched for
/// its creation); a block now showing another file (another window moved
/// it) reads that one.
pub(super) fn sync_watches(app: &mut Tern) {
	let wake = app.boards.wake();
	let Tern { session, stage, .. } = app;
	for view in stage.board_views() {
		let Some(path) = session
			.pane(view.id)
			.and_then(Pane::board)
			.map(|b| b.path.clone())
		else {
			continue;
		};
		if view.watched.as_ref().is_some_and(|w| *w != path) {
			#[cfg(any(target_os = "macos", target_os = "linux", windows))]
			{
				view.watch = None;
			}
			view.watched = None;
			view.phase = Phase::Loading;
		}
		if view.watched.is_some() || view.phase == Phase::Loading {
			continue;
		}
		watch(view, &path, wake.clone());
		view.watched = Some(path);
	}
	let reread: Vec<u64> = stage
		.board_views_ref()
		.filter(|v| v.phase == Phase::Loading)
		.map(|v| v.id)
		.collect();
	for id in reread {
		load(app, id);
	}
}

/// Watches `path` for `view`: a change sets [`BoardView::changed`] and wakes
/// the window.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn watch(view: &mut BoardView, path: &Path, wake: stencil_window::Wake) {
	let changed = std::sync::Arc::clone(&view.changed);
	let sink: stencil_platform::watch::Sink = Box::new(move |_events| {
		changed.store(true, Ordering::Relaxed);
		wake();
	});
	match stencil_platform::watch::files(WATCH_LATENCY, sink) {
		Ok(watch) => {
			watch.add(path);
			view.watch = Some(watch);
		},
		Err(e) => tracing::warn!(id = view.id, error = %e, "can't watch the board"),
	}
}

/// No file watching on this platform: changes on disk show once the block
/// reads its file again.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn watch(_: &mut BoardView, _: &Path, _: stencil_window::Wake) {}

/// Block `id`'s file changed on disk (the watch): it reads again unless an
/// edit or a drag is under way (then once that ends). Whether the board
/// changed.
pub(super) fn poll_file(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.board_mut(id) else {
		return false;
	};
	let readable = matches!(view.phase, Phase::Ready | Phase::Failed(_));
	if !view.changed.swap(false, Ordering::Relaxed) || !readable {
		return false;
	}
	if view.edit.is_some() || view.drag.is_some() {
		view.stale = true;
		return false;
	}
	reload(app, id)
}

/// Reads block `id`'s file again; whether it differed from what the view
/// last read or wrote (then the board is replaced).
pub(super) fn reload(app: &mut Tern, id: u64) -> bool {
	let Some(path) = path_of(app, id) else {
		return false;
	};
	let read = read(&path);
	let Some(view) = app.stage.board_mut(id) else {
		return false;
	};
	view.stale = false;
	if let Ok(found) = &read
		&& found.as_ref().map(|(text, _)| text.as_str()) == view.disk.as_deref()
	{
		return false;
	}
	tracing::debug!(id, "board changed on disk");
	apply(view, read);
	true
}

/// Reads block `id`'s file again if it changed while an edit or a drag was
/// under way.
pub(super) fn catch_up(app: &mut Tern, id: u64) {
	if app.stage.board(id).is_some_and(|v| v.stale) {
		reload(app, id);
	}
}

/// Open board…: asks which Markdown file, starting in the focused pane's
/// directory.
pub(super) fn open_dialog(app: &mut Tern) {
	let directory = app
		.session
		.focused()
		.filter(|p| crate::session::hosts::host_of(p.id) == crate::session::hosts::LOCAL)
		.map(|p| p.cwd.clone());
	let dialog = app.system.open_dialog(OpenDialog {
		title: Some(String::from("Open board")),
		button: Some(String::from("Open")),
		directory,
		filters: vec![
			FileFilter {
				name:       String::from("Markdown (*.md)"),
				extensions: vec![String::from("md"), String::from("markdown")],
			},
			FileFilter {
				name:       String::from("All files (*)"),
				extensions: vec![String::from("*")],
			},
		],
		..OpenDialog::default()
	});
	app.boards.asks.push(dialog);
}

/// A native dialog answered; whether it was Open board…'s (each chosen file
/// opens in a board block).
pub fn dialog(app: &mut Tern, id: DialogId, result: &DialogResult) -> bool {
	let Some(at) = app.boards.asks.iter().position(|d| *d == id) else {
		return false;
	};
	app.boards.asks.remove(at);
	if let DialogResult::Open { files, .. } = result {
		for path in files {
			super::open_path(app, path, Where::Default);
		}
	}
	true
}
