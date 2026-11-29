//! File reads a surface view asks of the window ([`Output::ReadFile`]).
//!
//! They are a full-screen diff's unchanged lines (`stencil_surface::page`), a
//! peek at a file's text. Each read takes the file whole through its machine's
//! hub ([`file::fetch_bytes`]), resolved against the pane's working directory
//! as a `media` node's path is ([`surface_media::place`]), and goes back to
//! the view that asked as UTF-8 text, or why not ([`View::file_read`]).
//!
//! [`Output::ReadFile`]: stencil_surface::Output::ReadFile
//! [`View::file_read`]: stencil_surface::View::file_read

use std::path::Path;

use stencil_i18n::tr;
use stencil_surface::ReadId;
use stencil_term::SurfaceId;

use super::{Tern, file, surface_media};
use crate::session::file::FileRef;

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

/// A read under way: the fetch's key, and surface `surface` of pane `pane`
/// that asked under `id`.
struct Asked {
	key:     String,
	pane:    u64,
	surface: SurfaceId,
	id:      ReadId,
}

/// Reads file `path` for read `id` of surface `surface` of pane `pane`.
pub fn ask(app: &mut Tern, pane: u64, surface: SurfaceId, id: ReadId, path: &str) {
	let path = path.strip_prefix("file://").unwrap_or(path);
	let (host, cwd) = match surface_media::place(app, pane) {
		Ok(place) => place,
		Err(why) => {
			give(app, pane, surface, id, Err(why));
			return;
		},
	};
	let file = FileRef { host, path: file::resolve_at(host, Path::new(path), || cwd) };
	let reads = &mut app.surface_reads;
	reads.last += 1;
	let key = format!("{KEY}{}", reads.last);
	reads
		.asked
		.push(Asked { key: key.clone(), pane, surface, id });
	tracing::debug!(pane, path = %file.path.display(), "surface file read asked");
	file::fetch_bytes(app, pane, &file, key);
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
	let arrived: Vec<_> = panes
		.into_iter()
		.flat_map(|pane| file::fetched_bytes_under(app, pane, KEY))
		.collect();
	for (key, fetched) in arrived {
		let Some(at) = app.surface_reads.asked.iter().position(|a| a.key == key) else {
			continue;
		};
		let Asked { pane, surface, id, .. } = app.surface_reads.asked.swap_remove(at);
		tracing::debug!(pane, read = fetched.is_ok(), "surface file read ended");
		let text = fetched.and_then(|bytes| {
			String::from_utf8(bytes.to_vec())
				.map_err(|_| tr!("stage.surface_read.it_is_not_text").into_owned())
		});
		give(app, pane, surface, id, text);
	}
}

/// Hands read `id`'s answer to surface `surface` of pane `pane`, when its
/// view is still there.
fn give(app: &mut Tern, pane: u64, surface: SurfaceId, id: ReadId, text: Result<String, String>) {
	let given = app
		.stage
		.surfaces_mut(pane)
		.is_some_and(|(_, views)| views.file_read(surface, id, text));
	if given {
		app.render();
	}
}
