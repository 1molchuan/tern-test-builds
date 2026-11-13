//! `tern open` from the programs this window runs itself (a headless session, a
//! window without its daemon), and from its daemons' panes, relayed by the
//! daemon; see [`crate::daemon::open`].
//!
//! The window opens the files as its own open would, plugins' routes first
//! ([`file::open_from`]) and, for
//! `--wait`, answers again once every block closed, telling the command about
//! unsaved changes on the way (so a window closing mid-wait still says whether
//! they were discarded).
//!
//! `tern download` and `tern upload` in a remote host's pane come the same
//! way and go to [`super::transfer`], which answers once the files are in
//! place; the files of this machine's own panes are here already.

use super::{Tern, file};
use crate::{
	daemon::open::{Incoming, Place, Replier, Reply, Request, Transfer, Watch},
	plugins::Origin,
	session::{
		Pane,
		file::{FileRef, Open, Where},
		hosts::{self, HostId},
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
/// wake): through this window's socket, then relayed by its daemons.
pub fn poll(app: &mut Tern) {
	let own = app
		.session
		.take_opens()
		.into_iter()
		.map(|i| (hosts::LOCAL, i));
	let relayed = app.session.take_relayed_opens();
	for (host, Incoming { request, mut reply }) in own.chain(relayed).collect::<Vec<_>>() {
		if let Some(transfer) = request.transfer {
			start_transfer(app, host, transfer, reply);
			continue;
		}
		let blocks = match open(app, &request, host) {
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

/// Starts `tern download` or `tern upload` from a pane of host `host`;
/// `reply` hears where the files went, or why not.
fn start_transfer(app: &mut Tern, host: HostId, transfer: Transfer, mut reply: Replier) {
	if hosts::on_this_machine(host) {
		let error = format!("the pane's files are on {} already", hosts::THIS_MACHINE);
		reply.send(&Reply::Failed { error });
		return;
	}
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	match transfer {
		Transfer::Download { files } => super::transfer::download(app, host, files, Some(reply)),
		Transfer::Upload { dir } => super::transfer::pick_upload(app, host, dir, Some(reply)),
	}
	#[cfg(any(target_os = "ios", target_os = "android"))]
	{
		let _ = (app, transfer);
		let error = String::from("Tern on a phone or tablet can't transfer files");
		reply.send(&Reply::Failed { error });
	}
}

/// Opens `request`'s files on host `host`: the first beside the pane that
/// asked (a file already open is focused instead, unless a split or tab is
/// asked for), the rest stacked after it; the first takes focus unless it
/// is a preview. A plugin route may open a plugin block instead.
fn open(app: &mut Tern, request: &Request, host: HostId) -> Result<Vec<u64>, String> {
	let _span = tracing::debug_span!("open_request", count = request.files.len()).entered();
	if let Some(why) = &request.crash {
		let pane = request
			.pane
			.ok_or_else(|| String::from("crash-pane needs a pane"))?;
		super::stage::crash_pane(app, pane, why)?;
		return Ok(vec![pane]);
	}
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
		let file = FileRef { host, path: target.path.clone().into() };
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
		let Some(id) = file::open_from(app, open, Origin::Cli) else {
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
			let pane = session.pane(w.block);
			// A plugin block a route opened instead is waited on until it
			// closes.
			if pane.is_some_and(|p| p.plugin.is_some()) {
				return true;
			}
			let shown = pane.and_then(Pane::file).filter(|b| w.shows(&b.file.path));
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
