//! What a document shows as it loads and follows its file: local paging,
//! binaries reread from disk, reopened text, status.

use std::borrow::Cow;

use stencil_editor::file::encoding_name;

use super::*;

/// Opens local `file` for paging, with its first [`stencil_editor::SNIFF_LEN`]
/// bytes (to tell what it is).
pub(super) fn open_pages(
	file: &FileRef,
) -> std::io::Result<(Arc<dyn stencil_editor::ByteSource>, Vec<u8>)> {
	let pages = stencil_editor::DiskBytes::open(&file.path)?;
	let mut head = vec![0; stencil_editor::SNIFF_LEN];
	let n = stencil_editor::ByteSource::read_at(&pages, 0, &mut head)?;
	head.truncate(n);
	Ok((Arc::new(pages), head))
}

/// Fetches `file`'s `size` bytes whole (an image to decode, a remote
/// binary).
pub(super) fn fetch_whole(app: &mut Tern, file: &FileRef, size: u64) {
	let ticket = app.files.client.bytes(file, 0..size);
	if let Some(d) = app.files.doc_mut(ticket_owner(&app.files.docs, file)) {
		d.fetch = Some((ticket, Vec::new()));
		d.load = Load::Loading { done: 0, total: size };
	}
}

/// The id of the document showing `file`.
pub(super) fn ticket_owner(docs: &[Doc], file: &FileRef) -> u64 {
	docs
		.iter()
		.find(|d| &d.file == file)
		.map_or_default(|d| d.id)
}

/// The hub's watch told what binary document `doc`'s file is now
/// ([`client::Files::watch`]): its first word is what the blocks show; a
/// change from there is read again once the file rests ([`SETTLE_MS`]),
/// in place, the way a clean text follows the disk.
pub(super) fn watched(app: &mut Tern, doc: u64, stat: Result<wire::Stat, wire::Error>) {
	let Some(d) = app.files.doc_mut(doc) else {
		return;
	};
	if d.seen.as_ref() == Some(&stat) {
		return;
	}
	let first = d.seen.is_none();
	d.seen = Some(stat.clone());
	if let Ok(s) = &stat {
		d.mtime = Some(s.mtime);
	}
	if !first {
		app.ui
			.after(SETTLE_MS, move |app: &mut Tern| reread(app, doc, &stat));
	}
}

/// Binary document `doc`'s file rested at `stat` after a change: every
/// block showing it shows the file as it is now, keeping its mode and
/// place, with the "Updated from disk" chip; a file gone shows the deleted
/// bar until it is back. A later change has a timer of its own.
pub(super) fn reread(app: &mut Tern, doc: u64, stat: &Result<wire::Stat, wire::Error>) {
	let now = app.ui.now;
	let Some(d) = app
		.files
		.doc_mut(doc)
		.filter(|d| d.seen.as_ref() == Some(stat))
	else {
		return;
	};
	let stat = match stat {
		Ok(stat) => stat,
		Err(wire::Error::NotFound) => {
			d.bar = Bar::Deleted { dirty: false };
			app.render();
			return;
		},
		Err(error) => {
			tracing::debug!(id = doc, path = %d.file.path.display(), error = %error,
				"cannot follow binary file");
			return;
		},
	};
	tracing::debug!(id = doc, path = %d.file.path.display(), "binary file changed on disk");
	d.bar = Bar::None;
	d.size = stat.size;
	d.updated = Some(now);
	let file = d.file.clone();
	let local = crate::session::hosts::on_this_machine(file.host);
	if d.pages.is_some() {
		match open_pages(&file) {
			Ok((pages, _)) => d.pages = Some(pages),
			Err(error) => {
				tracing::warn!(path = %file.path.display(), error = %error, "cannot open file pages");
			},
		}
	}
	let (bytes, copy, external, media) = (
		d.bytes.is_some(),
		d.local.is_some(),
		d.kind == Kind::External,
		matches!(d.kind, Kind::Audio | Kind::Video),
	);
	if bytes {
		fetch_whole(app, &file, stat.size);
	}
	if copy {
		// A fresh copy at a new address: the reader loads it there.
		copy_external(app, doc, &file);
	} else if external && local {
		// The reader shows the file itself: it loads it again.
		let Tern { ui, stage, files, .. } = app;
		for shown in files.blocks.iter().filter(|s| s.doc == doc) {
			if let Some(page) = stage.file_mut(shown.id).and_then(FileView::external_mut) {
				page.reload(ui);
			}
		}
	} else if media && local {
		// Reset the view so the next sync reopens the updated media file from
		// disk.
		let Tern { ui, stage, files, .. } = app;
		for shown in files.blocks.iter().filter(|s| s.doc == doc) {
			if let Some(view) = stage.file_mut(shown.id) {
				view.reset(ui);
			}
		}
	}
	app.render();
}

/// What the error card says for a hub error.
pub(in crate::view) fn failure(error: &wire::Error) -> Failure {
	let kind = match error {
		wire::Error::NotFound => FailureKind::NotFound,
		wire::Error::Denied => FailureKind::Denied,
		wire::Error::Directory => FailureKind::IsDirectory,
		wire::Error::TooLarge(size) => FailureKind::TooLarge(*size),
		wire::Error::NotFile
		| wire::Error::Binary(_)
		| wire::Error::MissingParent
		| wire::Error::Io(_) => FailureKind::Other,
	};
	Failure { kind, detail: error.to_string() }
}

/// Settles document `doc` once the text its hub reopened has loaded over
/// `mine` ([`FileEvent::Reopened`]). The same text changed nothing, and
/// text without unsaved changes follows the disk; unsaved text goes back on
/// top, under the conflict bar when the disk changed under it (the deleted
/// bar when the file went).
pub(super) fn reopened(app: &mut Tern, doc: u64, mine: Mine, now: f64) {
	let Some(d) = app.files.doc_mut(doc) else {
		return;
	};
	let Some(text) = d.text.clone() else {
		return;
	};
	let gone = d.disk.is_none() && mine.disk.is_some();
	if gone {
		d.bar = Bar::Deleted { dirty: mine.dirty };
	}
	let changes = {
		let mut text = text.borrow_mut();
		if text.text == mine.text {
			return;
		}
		if !mine.dirty {
			if !gone {
				d.updated = Some(now);
			}
			return;
		}
		let changes = crate::files::diff::line_changes(&text.text, &mine.text);
		text.apply_remote(&changes);
		changes
	};
	let moved = d.disk.map(|disk| disk.hash) != mine.disk.map(|disk| disk.hash);
	if !gone && (mine.conflict || moved) {
		d.bar = Bar::Conflict;
	}
	remote_edit(app, doc, &changes);
}

/// Marks every block showing document `doc` dirty or clean.
pub(super) fn mark_dirty(app: &mut Tern, doc: u64, dirty: bool) {
	let blocks: Vec<u64> = app
		.files
		.blocks
		.iter()
		.filter(|s| s.doc == doc)
		.map(|s| s.id)
		.collect();
	for id in blocks {
		app.session.set_file_dirty(id, dirty);
	}
}

/// What block `block`'s view shows about document `doc`, its location's
/// folders named `crumbs` ([`crate::view::crumbs::Crumbs::trail`]).
pub(super) fn status(
	doc: &Doc,
	block: &crate::session::FileBlock,
	crumbs: Vec<String>,
	now: f64,
) -> Status {
	let tier = doc.text.as_ref().map(|t| t.borrow().meta.tier());
	let large = tier.and_then(|t| t.reason()).map(Cow::into_owned);
	let read_only = doc.read_only.clone().or_else(|| {
		if tier.is_some_and(|t| !t.editable()) {
			large.clone()
		} else {
			None
		}
	});
	let fallback = doc.text.as_ref().and_then(|t| {
		let t = t.borrow();
		t.meta
			.lossy
			.then(|| encoding_name(t.meta.stored.encoding).into_owned())
	});
	let note = block.is_note();
	Status {
		path: if note {
			block.name().to_owned()
		} else {
			block.file.path.to_string_lossy().into_owned()
		},
		crumbs,
		note,
		load: doc.load.clone(),
		bar: doc.bar,
		new_file: doc.new_file,
		read_only,
		restored: doc.restored,
		updated: doc.updated.is_some_and(|at| now - at < UPDATED_MS),
		fallback,
		large,
		back: !block.back.is_empty(),
		forward: !block.forward.is_empty(),
		size: Some(doc.size),
		modified: doc.mtime.map(modified),
		preview: block.preview,
		dirty: block.dirty,
		saving: doc.saving.is_some_and(|at| now - at >= SAVING_MS),
		save_failed: doc.save_failed.clone(),
		auto_save: false,
		encoding: doc
			.text
			.as_ref()
			.filter(|_| !note)
			.map(|t| t.borrow().meta.stored.encoding.name().to_owned()),
		eol: doc
			.text
			.as_ref()
			.filter(|_| !note)
			.map(|t| t.borrow().meta.stored.eol.localized_label().into_owned()),
		lsp: None,
	}
}
