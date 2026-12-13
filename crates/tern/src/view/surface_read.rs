//! File reads and stats a surface view asks of the window
//! ([`Output::ReadFile`], [`Output::StatFile`]).
//!
//! Reads are a full-screen diff's unchanged lines (`stencil_surface::page`),
//! a peek at a file's text, a link's hover preview (its first bytes alone).
//! Each takes the file through its machine's hub ([`file::fetch_range`]),
//! resolved against the pane's working directory as a `media` node's path is
//! ([`surface_media::place`]; a `file://` URL as ⌘-click reads it), and goes
//! back to the view that asked as UTF-8 text, or why not
//! ([`View::file_read`]). A stat asks the hub what a link's path is, for the
//! icon the link wears ([`View::file_stat`]).
//!
//! [`Output::ReadFile`]: stencil_surface::Output::ReadFile
//! [`Output::StatFile`]: stencil_surface::Output::StatFile
//! [`View::file_read`]: stencil_surface::View::file_read
//! [`View::file_stat`]: stencil_surface::View::file_stat

use std::path::PathBuf;

use stencil_i18n::tr;
use stencil_surface::{FileKind, ReadId};
use stencil_term::SurfaceId;

use super::{Tern, file, surface_media};
use crate::{files::wire::EntryKind, session::file::FileRef};

/// What a read's fetch key starts with. A read goes under the pane that
/// asked ([`file::fetch_bytes`] keeps answers only for blocks that are
/// panes), beside the pane's other reads (its images), so it takes back
/// only the keys it gave ([`file::fetched_bytes_under`]).
const KEY: &str = "surface-read:";

/// The reads under way.
#[derive(Default)]
pub struct SurfaceReads {
	/// Each read: its fetch key and who asked.
	asked: Vec<Asked>,
	/// The last fetch key given.
	last:  u64,
}

/// A read under way: the fetch's key, surface `surface` of pane `pane` that
/// asked under `id`, and the most bytes it reads.
struct Asked {
	key:     String,
	pane:    u64,
	surface: SurfaceId,
	id:      ReadId,
	limit:   Option<u64>,
}

/// The file `path` names for pane `pane`: a `file://` URL decoded, any other
/// path from the pane's working directory, on the pane's machine.
fn file_of(app: &Tern, pane: u64, path: &str) -> Result<FileRef, String> {
	let (host, cwd) = surface_media::place(app, pane)?;
	let path =
		file::file_url(path, host, &cwd).map_or_else(|| PathBuf::from(path), |(path, ..)| path);
	Ok(FileRef { host, path: file::resolve_at(host, &path, || cwd) })
}

/// Reads file `path` (at most `limit` bytes of it) for read `id` of surface
/// `surface` of pane `pane`.
pub fn ask(
	app: &mut Tern,
	pane: u64,
	surface: SurfaceId,
	id: ReadId,
	path: &str,
	limit: Option<u64>,
) {
	let file = match file_of(app, pane, path) {
		Ok(file) => file,
		Err(why) => {
			if give(app, pane, surface, id, Err(why)) {
				app.render();
			}
			return;
		},
	};
	let reads = &mut app.surface_reads;
	reads.last += 1;
	let key = format!("{KEY}{}", reads.last);
	reads
		.asked
		.push(Asked { key: key.clone(), pane, surface, id, limit });
	tracing::debug!(pane, path = %file.path.display(), "surface file read asked");
	file::fetch_range(app, pane, &file, 0..limit.unwrap_or(u64::MAX), key);
}

/// Asks what `path` is for stat `id` of surface `surface` of pane `pane`.
pub fn stat(app: &mut Tern, pane: u64, surface: SurfaceId, id: ReadId, path: &str) {
	let Ok(file) = file_of(app, pane, path) else {
		give_stat(app, pane, surface, id, FileKind::Missing, true);
		return;
	};
	// `file::poll` already runs one coalesced `app.render()` after draining all
	// stat replies in the batch; avoid triggering a full `view_render` per
	// reply.
	file::stat(app, &file, move |app, stat| {
		let kind = match stat.map(|s| s.kind) {
			Ok(EntryKind::Dir) => FileKind::Dir,
			Ok(EntryKind::File | EntryKind::Other) => FileKind::File,
			Err(_) => FileKind::Missing,
		};
		give_stat(app, pane, surface, id, kind, false);
	});
}

/// Hands stat `id`'s answer to surface `surface` of pane `pane`, when its
/// view is still there.
fn give_stat(
	app: &mut Tern,
	pane: u64,
	surface: SurfaceId,
	id: ReadId,
	kind: FileKind,
	render_now: bool,
) {
	let given = app
		.stage
		.surfaces_only_mut(pane)
		.is_some_and(|views| views.file_stat(surface, id, kind));
	if given && render_now {
		app.render();
	}
}

/// Whether every read asked came back (`media wait` waits for it).
pub const fn settled(app: &Tern) -> bool {
	app.surface_reads.asked.is_empty()
}

/// Gives the views the reads that ended.
pub fn poll(app: &mut Tern) {
	// A closed pane's reads end unanswered: their views went with it.
	let Tern { session, surface_reads, .. } = &mut *app;
	surface_reads
		.asked
		.retain(|a| session.pane(a.pane).is_some());
	let mut panes: Vec<u64> = surface_reads.asked.iter().map(|a| a.pane).collect();
	panes.sort_unstable();
	panes.dedup();
	let mut changed = false;
	for pane in panes {
		for (key, fetched) in file::fetched_bytes_under(app, pane, KEY) {
			let Some(at) = app.surface_reads.asked.iter().position(|a| a.key == key) else {
				continue;
			};
			let Asked { surface, id, limit, .. } = app.surface_reads.asked.swap_remove(at);
			tracing::debug!(pane, read = fetched.is_ok(), "surface file read ended");
			let text = fetched.and_then(|bytes| {
				// A read cut short ends at its last whole line.
				let whole = match limit {
					Some(limit) if u64::try_from(bytes.len()).is_ok_and(|n| n >= limit) => bytes
						.iter()
						.rposition(|&b| b == b'\n')
						.map_or(&bytes[..0], |end| &bytes[..=end]),
					_ => &bytes[..],
				};
				String::from_utf8(whole.to_vec())
					.map_err(|_| tr!("stage.surface_read.it_is_not_text").into_owned())
			});
			changed |= give(app, pane, surface, id, text);
		}
	}
	if changed {
		app.render();
	}
}

/// Hands read `id`'s answer to surface `surface` of pane `pane`, when its
/// view is still there.
fn give(
	app: &mut Tern,
	pane: u64,
	surface: SurfaceId,
	id: ReadId,
	text: Result<String, String>,
) -> bool {
	app.stage
		.surfaces_only_mut(pane)
		.is_some_and(|views| views.file_read(surface, id, text))
}
