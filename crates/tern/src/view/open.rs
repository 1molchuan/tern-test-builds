//! `tern open` from the programs this window runs itself (a headless session, a
//! window without its daemon; see [`crate::daemon::open`]).
//!
//! The window opens the files as its own open would ([`file::open`]) and, for
//! `--wait`, answers again once every block closed, telling the command about
//! unsaved changes on the way (so a window closing mid-wait still says whether
//! they were discarded).

use super::{Tern, file};
use crate::{
	daemon::open::{Incoming, Place, Replier, Reply, Request, Watch},
	session::{
		Pane,
		file::{FileRef, Open, Where},
	},
};

/// The `tern open --wait` commands waiting on this window.
#[derive(Default)]
pub struct Opens {
	/// Each command's blocks.
	waits: Vec<Wait>,
}

/// One `tern open --wait`.
struct Wait {
	/// Its connection.
	reply:     Replier,
	/// The blocks still open.
	watches:   Vec<Watch>,
	/// One had unsaved changes, as last told.
	dirty:     bool,
	/// One closed with its changes discarded.
	discarded: bool,
}

/// Opens what `tern open` asked since the last call (on the window's
/// wake).
pub fn poll(app: &mut Tern) {
	for Incoming { request, mut reply } in app.session.take_opens() {
		let blocks = match open(app, &request) {
			Ok(blocks) => blocks,
			Err(error) => {
				tracing::warn!(error = %error, "cannot open requested files");
				reply.send(&Reply::Failed { error });
				continue;
			},
		};
		if !reply.send(&Reply::Opened { blocks: blocks.clone() }) || !request.wait {
			continue;
		}
		let watches = blocks
			.iter()
			.zip(&request.files)
			.map(|(&block, target)| Watch::new(block, &target.path))
			.collect();
		app.opens
			.waits
			.push(Wait { reply, watches, dirty: false, discarded: false });
	}
}

/// Opens `request`'s files: the first beside the pane that asked (a file
/// already open is focused instead, unless a split or tab is asked for),
/// the rest stacked after it; the first takes focus unless it is a
/// preview.
fn open(app: &mut Tern, request: &Request) -> Result<Vec<u64>, String> {
	let _span = tracing::debug_span!("open_request", count = request.files.len()).entered();
	// `tern db`: a database with its command-line startup.
	if let Some(db) = &request.database {
		if let Some(beside) = request.pane.filter(|&p| app.session.pane(p).is_some()) {
			app.session.focus(beside);
		}
		let how = match request.place {
			Place::Tab => Where::Tab,
			Place::Down => Where::Below,
			Place::Right => Where::Beside,
			Place::Default | Place::Preview => Where::Default,
		};
		return super::sqlite::open_with(
			app,
			std::path::Path::new(&db.path),
			db.read_only,
			Some(db.startup.clone()),
			how,
		)
		.map(|id| vec![id])
		.ok_or_else(|| format!("{} cannot open in a SQLite block", db.path));
	}
	if request.place == Place::Preview && request.files.len() > 1 {
		return Err(String::from("a preview shows one file"));
	}
	let near = request.pane.filter(|&p| app.session.pane(p).is_some());
	let mut blocks: Vec<u64> = Vec::with_capacity(request.files.len());
	for (n, target) in request.files.iter().enumerate() {
		let file = FileRef::local(&target.path);
		let how = match (request.place, n) {
			(Place::Preview, _) => Where::Preview,
			(Place::Default, _) if !app.session.blocks_showing(&file).is_empty() => Where::Default,
			(Place::Tab, 0) => Where::Tab,
			(Place::Down, 0) => Where::Below,
			(Place::Default | Place::Right, 0) | (Place::Down, _) => Where::Beside,
			_ => Where::Below,
		};
		// Beside the pane that asked, then after the block before.
		if let Some(beside) = blocks.last().copied().or(near) {
			app.session.focus(beside);
		}
		let open = Open { file, line: target.line, col: target.col, how };
		let Some(id) = file::open(app, open) else {
			return Err(format!("{} cannot open in a file block", target.path));
		};
		blocks.push(id);
	}
	if request.place != Place::Preview
		&& let Some(&first) = blocks.first()
	{
		app.session.focus(first);
		app.render();
	}
	Ok(blocks)
}

/// Follows the blocks waited on (each render): says when one turns dirty
/// or clean, and answers once all closed. A command that went away is
/// forgotten.
pub fn sync(app: &mut Tern) {
	let Tern { opens, session, .. } = app;
	opens.waits.retain_mut(|wait| {
		let discarded = &mut wait.discarded;
		wait.watches.retain_mut(|w| {
			let shown = session
				.pane(w.block)
				.and_then(Pane::file)
				.filter(|b| w.shows(&b.file.path));
			if let Some(block) = shown {
				w.saw(block.dirty);
				true
			} else {
				*discarded |= w.discarded();
				false
			}
		});
		if wait.watches.is_empty() {
			wait
				.reply
				.send(&Reply::Closed { discarded: wait.discarded });
			return false;
		}
		let dirty = wait.watches.iter().any(Watch::dirty);
		if dirty == wait.dirty {
			return true;
		}
		wait.dirty = dirty;
		wait.reply.send(&Reply::Dirty { dirty })
	});
}
