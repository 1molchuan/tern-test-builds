//! The documents kept in step with the session's file blocks: hosts' hubs
//! linked, blocks bound to documents.

use super::*;
use crate::settings::FileSettings;

/// The file editor's grid, shared by drafts and read-only previews.
pub(in crate::view) fn text_prefs(files: &FileSettings) -> stencil_editor::Prefs {
	stencil_editor::Prefs {
		font: files.font_size,
		line_height: f32::from(files.line_height) / 100.0,
		line_numbers: files.line_numbers,
		font_ligatures: files.font_ligatures,
		..stencil_editor::Prefs::default()
	}
}

/// Keeps a mounted Files or Quick Look preview in step with editor preferences.
pub(in crate::view) fn sync_preview(
	ui: &mut Ui<Tern>,
	view: &mut FileView,
	doc: &Document,
	files: &FileSettings,
) {
	let meta = &doc.meta;
	let prose = matches!(meta.kind, Kind::Markdown | Kind::Markup)
		|| meta
			.path
			.rsplit_once('.')
			.is_none_or(|(_, e)| e.eq_ignore_ascii_case("txt"));
	let prefs = stencil_editor::Prefs {
		wrap: if prose {
			files.wrap_prose
		} else {
			files.wrap_code
		},
		..text_prefs(files)
	};
	view.set_prefs(ui, Some(doc), prefs);
}

/// Links hubs, binds blocks to documents and shows each block's state.
/// Runs at the end of every stage sync.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("file_sync").entered();
	phone::follow_shell(app);
	phone::sweep(app);
	phone::follow_saving(app);
	link_hosts(app);
	opening::inspect_routes(app);
	lsp::sync_config(app);
	bind_blocks(app);
	grammars::maybe_auto_download(app);
	follow_kinds(app);
	name_notes(app);
	let now = app.ui.now;
	let phone_on = crate::view::phone::on(app);
	if !phone_on {
		record::leave_tables(app);
	}
	let Tern { ui, stage, files, session, system, crumbs, .. } = app;
	let auto_save = matches!(session.settings.files.auto_save, AutoSave::AfterDelay(_));
	let mut placed = Vec::new();
	let mut viewed = Vec::new();
	let mut want_hex = Vec::new();
	for shown in &files.blocks {
		let Some(block) = session.pane(shown.id).and_then(Pane::file) else {
			continue;
		};
		let Some(doc) = files.doc(shown.doc) else {
			continue;
		};
		let Some(view) = stage.file_mut(shown.id) else {
			continue;
		};
		view.set_headless(session.ephemeral());
		if view.kind() != block.kind {
			view.set_kind(ui, block.kind, block.mode);
		} else if view.mode() != block.mode {
			view.set_mode(ui, doc.text.as_ref().map(|t| t.borrow()).as_deref(), block.mode);
		}
		let table = if block.kind == Kind::Data {
			stencil_db::format::JSONL.names(&block.file.path)
		} else {
			record::offers_table(doc)
		};
		view.set_table(ui, table);
		let trail = if block.is_note() {
			Vec::new()
		} else {
			crumbs
				.trail(&block.file)
				.into_iter()
				.map(|s| s.label)
				.collect()
		};
		let mut status = status(doc, block, trail, now);
		status.auto_save = auto_save;
		view.set_touch(ui, phone_on);
		view.status(ui, &status, now);
		let settings = &session.settings;
		let ext = block.file.path.extension().and_then(|e| e.to_str());
		let lang_name = doc.text.as_ref().and_then(|t| {
			let t = t.borrow();
			t.meta.language.clone().or_else(|| {
				#[cfg(native)]
				{
					stencil_highlight::language(&t.meta.path).map(|l| l.name().to_owned())
				}
				#[cfg(not(native))]
				{
					None
				}
			})
		});
		let prose =
			matches!(block.kind, Kind::Markdown | Kind::Markup) || is_prose(Some(&block.file.path));
		let ec = files.editorconfigs.get(&shown.doc).and_then(Option::as_ref);
		let resolved = settings
			.files
			.resolve_for(lang_name.as_deref(), ext, prose, ec);
		if let Some(text) = &doc.text {
			let mut text = text.borrow_mut();
			text.meta.tab_width = resolved.tab_width;
			if let Some(indent) = resolved.indent {
				text.meta.indent = indent;
			}
		}
		let prefs = stencil_editor::Prefs {
			wrap: resolved.wrap,
			line_numbers: resolved.line_numbers.shows_gutter(),
			sticky_scroll: settings.files.sticky_scroll,
			line_number_mode: Some(resolved.line_numbers),
			tab_width: Some(resolved.tab_width),
			font_ligatures: resolved.font_ligatures,
			minimap: settings.files.minimap,
			rulers: resolved.rulers,
			render_whitespace: resolved.render_whitespace,
			blame_inline: settings.files.git_blame_inline,
			blame_gutter: settings.files.git_blame_gutter,
			cursor: settings.cursor.style(settings.cursor.editors),
			ime: settings.editor_ime,
			vim_mode: settings.files.vim_mode,
			..text_prefs(&settings.files)
		};
		view.set_prefs(ui, doc.text.as_ref().map(|t| t.borrow()).as_deref(), prefs);
		match (&doc.text, &doc.bytes, &doc.pages) {
			(Some(text), ..) => view.show(ui, Some(&text.borrow())),
			(None, Some(bytes), _) => view.show_bytes(ui, bytes),
			(None, None, Some(pages)) => view.show_pages(ui, pages),
			(None, None, None) => {},
		}
		if let Some(code) = view.code_mut() {
			let caps = files.lsp.capabilities(doc.id);
			code.set_language_pointer(stencil_code::LanguagePointer {
				definition:      settings.lsp.enabled && caps.is_some_and(|c| c.definition),
				type_definition: settings.lsp.enabled && caps.is_some_and(|c| c.type_definition),
				hover:           settings.lsp.enabled
					&& settings.lsp.hover
					&& caps.is_some_and(|c| c.hover || (settings.lsp.inlay_hints && c.inlay_hint)),
			});
		}
		// Once the text is in: back where the block stood (a reopen, a
		// restart, a note's Undo), on a caret target, or a new look waits
		// for the file's first change.
		if !shown.placed
			&& doc.load == Load::Ready
			&& let Some(text) = &doc.text
		{
			use crate::session::file::Start;
			let first = match block.start() {
				Start::Saved if block.view != crate::session::file::ViewState::default() => {
					let text = text.borrow();
					view.restore(ui, Some(&text), position_of(&text.text, &block.view));
					FirstChange::Off
				},
				Start::Saved | Start::Goto(..) => FirstChange::Off,
				Start::FirstChange => FirstChange::arm(),
			};
			placed.push((shown.id, first));
		}
		if doc.load == Load::Ready && doc.text.is_none() {
			match block.mode {
				Mode::Audio | Mode::Video => {
					if let Some(bytes) = &doc.bytes {
						view.show_bytes(ui, bytes);
					} else if crate::session::hosts::on_this_machine(doc.file.host) {
						view.show_media_path(ui, &doc.file.path);
					} else if let Some(copy) = &doc.local {
						view.show_media_path(ui, copy.path());
					}
				},
				Mode::External => {
					let local = if crate::session::hosts::on_this_machine(doc.file.host) {
						Some(doc.file.path.as_path())
					} else {
						doc.local.as_ref().map(|c| c.0.as_path())
					};
					view.show_external(
						ui,
						local,
						&stencil_i18n::tr!(
							"files_carly.file_bind.files_on_the_host_don_t_open_in_the_browser"
						),
					);
				},
				Mode::Hex if doc.bytes.is_none() && doc.pages.is_none() && doc.fetch.is_none() => {
					want_hex.push(doc.id);
				},
				_ => {},
			}
		}
		if let (Some(text), Some((line, col))) = (&doc.text, block.goto)
			&& doc.load == Load::Ready
		{
			view.goto(ui, &text.borrow(), line, col);
		}
		if let (Some(text), Some(heading)) = (&doc.text, &block.heading)
			&& doc.load == Load::Ready
		{
			view.goto_anchor(ui, &text.borrow(), heading);
		}
		if let (Some(name), Some(model)) = (&block.viewpoint, view.model_mut()) {
			model.show_viewpoint(ui, name);
			viewed.push(shown.id);
		}
	}
	for (id, first) in placed {
		if let Some(shown) = files.block_mut(id) {
			shown.placed = true;
			shown.first = first;
		}
	}
	// Viewpoint targets went to their model views, which bind them once
	// their scene parsed.
	for id in viewed {
		if let Some(block) = session.pane_mut(id).and_then(Pane::file_mut) {
			block.viewpoint = None;
		}
	}
	// Pending caret targets were applied once their text arrived.
	for shown in &files.blocks {
		let ready = files
			.doc(shown.doc)
			.is_some_and(|d| d.text.is_some() && d.load == Load::Ready);
		if ready && let Some(block) = session.pane_mut(shown.id).and_then(Pane::file_mut) {
			block.goto = None;
			block.heading = None;
		}
	}
	// The window's proxy icon and edited dot follow the focused file block.
	let focused = session
		.focus_id()
		.and_then(|id| session.pane(id))
		.and_then(Pane::file);
	system.set_represented_path(focused.map(|b| b.file.path.as_path()).filter(|_| {
		focused.is_some_and(|b| crate::session::hosts::on_this_machine(b.file.host) && !b.is_note())
	}));
	system.set_edited(focused.is_some_and(|b| b.dirty));
	session.note_file_focus();
	for doc in want_hex {
		fetch_hex(app, doc);
	}
	// A mode switch or a newly shown file changed what the toolbar's facts
	// say (`Ln 12, Col 4` in Source, nothing in Rendered).
	crate::view::stage::sync_heads(app);
	disk::sync(app);
	data::sync(app);
	lsp::sync(app);
}

/// Links every attached host's hub through its daemon connection, again
/// when another connection replaced the one linked (Restart session
/// daemon, a reattach: the old one is gone), and this machine's in-process
/// hub once it settled without a daemon ([`Session::files_in_process`]; that
/// link is never moved to another hub, so linking it before a daemon
/// attaches would hide the daemon's notes and buffers for the window's
/// lifetime).
///
/// [`Session::files_in_process`]: crate::session::Session::files_in_process
pub(super) fn link_hosts(app: &mut Tern) {
	let Tern { session, files, .. } = app;
	let links = session.file_links();
	for (host, client) in &links {
		let linked = files.linked.iter().find(|(h, _)| h == host);
		// The same connection, or this machine's in-process hub, stays.
		if linked.is_some_and(|(_, c)| c.as_ref().is_none_or(|c| c.same(client))) {
			continue;
		}
		files.client.connect(*host, client);
		files.linked.retain(|(h, _)| h != host);
		files.linked.push((*host, Some(client.clone())));
	}
	#[cfg(native)]
	if !files.is_linked(crate::session::hosts::LOCAL) && !files.local && session.files_in_process() {
		files.local = true;
		if let Some(hub) = local_hub(session.is_ephemeral()) {
			files.client.in_process(crate::session::hosts::LOCAL, &hub);
			files.linked.push((crate::session::hosts::LOCAL, None));
		}
	}
	// Hosts that went away drop their link (their blocks go too).
	let alive: Vec<HostId> = links.iter().map(|(h, _)| *h).collect();
	files.linked.retain(|(h, _)| {
		let keep = alive.contains(h) || (*h == crate::session::hosts::LOCAL && files.local);
		if !keep {
			files.client.disconnect(*h);
		}
		keep
	});
}

/// This process's hub for this machine's files when no daemon serves them
/// (one per process, shared by its windows, journaling into the window
/// state directory for hot exit). Ephemeral sessions (headless shots,
/// tests) get a hub of their own that journals nothing.
#[cfg(native)]
pub(super) fn local_hub(ephemeral: bool) -> Option<Arc<crate::files::hub::Hub>> {
	use std::sync::Weak;

	use parking_lot::Mutex;

	use crate::files::hub::Hub;
	static SHARED: Mutex<Weak<Hub>> = Mutex::new(Weak::new());
	if ephemeral {
		return Hub::start(None)
			.inspect_err(|error| tracing::warn!(error = %error, "cannot start ephemeral file hub"))
			.ok()
			.map(Arc::new);
	}
	let mut shared = SHARED.lock();
	if let Some(hub) = shared.upgrade() {
		return Some(hub);
	}
	let hub = Arc::new(
		Hub::start(crate::daemon::window_journals())
			.inspect_err(|error| tracing::warn!(error = %error, "cannot start local file hub"))
			.ok()?,
	);
	*shared = Arc::downgrade(&hub);
	Some(hub)
}

/// Binds each file block and each block document handle to its file's
/// document (opening documents as needed) and closes documents none binds.
/// A block whose host has no hub linked yet waits for it; handles go with
/// their block.
pub(super) fn bind_blocks(app: &mut Tern) {
	let Tern { session, files, stage, ui, .. } = app;
	let blocks: Vec<(u64, u64, FileRef, Kind)> = session
		.panes
		.iter()
		.filter(|p| !files.routes.contains_key(&p.id))
		.filter_map(|p| p.file().map(|b| (p.id, b.epoch, b.file.clone(), b.kind)))
		.collect();
	files.retain_blocks(|s| blocks.iter().any(|(id, ..)| *id == s.id));
	files.choices.retain(|id, (epoch, _)| {
		session
			.pane(*id)
			.and_then(Pane::file)
			.is_some_and(|b| b.epoch == *epoch)
	});
	files.retain_handles(|b| session.pane(b.block).is_some());
	files.arrived.retain(|(b, ..)| session.pane(*b).is_some());
	for (id, epoch, file, kind) in blocks {
		let bound = files.block(id).copied();
		if bound.is_some_and(|s| s.epoch == epoch) || !files.is_linked(file.host) {
			continue;
		}
		let doc = if let Some(d) = files.docs.iter().find(|d| d.file == file) {
			d.id
		} else {
			let doc = files.client.open(&file, true);
			files.push_doc(Doc::new(doc, file.clone(), kind));
			doc
		};
		if let Some(view) = stage.file_mut(id) {
			view.reset(ui);
			if let Some(d) = files.doc(doc) {
				let text = d.text.as_ref().map(|t| t.borrow());
				view.set_git_bases(ui, text.as_deref(), d.git.clone());
			}
			if let Some(entries) = files.blame.entries(doc) {
				view.set_blame(ui, entries.to_vec());
			}
		}
		if !files.editorconfigs.contains_key(&doc) {
			let ec = if crate::session::hosts::on_this_machine(file.host) && !file.is_note() {
				crate::settings::EditorConfigOverrides::for_path(&file.path)
			} else {
				None
			};
			files.editorconfigs.insert(doc, ec);
		}
		let shown =
			Shown { id, epoch, doc, placed: false, first: FirstChange::Off, kind: None, net: false };
		files.upsert_block(shown);
	}
	files.bind_handles();
	files.close_unused();
}

/// How a file of `kind` shows: structured data as plain text when Settings ›
/// Files & Editor › Open data files in structured views is off.
pub const fn shown_kind(settings: &crate::settings::Settings, kind: Kind) -> Kind {
	if !settings.files.structured
		&& matches!(kind, Kind::Data | Kind::Manifest | Kind::Lockfile | Kind::Tasks | Kind::Rules)
	{
		Kind::Code
	} else {
		kind
	}
}

/// Shows every bound block as its document's kind ([`Doc::kind`]): the one
/// decision of what a file is, so every way of opening it (the palette, the
/// Files pane, a split, a restore) lands in the same view, a block bound to
/// a document another block opened included. A block takes the kind once
/// per change; between changes its own choice ("Open as Text Anyway")
/// stands.
pub(super) fn follow_kinds(app: &mut Tern) {
	let Tern { session, files, .. } = app;
	let Files { blocks, docs, doc_index, choices, .. } = files;
	for shown in blocks {
		let Some(doc) = doc_index.get(&shown.doc).and_then(|&i| docs.get(i)) else {
			continue;
		};
		let choice = choices
			.get(&shown.id)
			.filter(|(epoch, _)| *epoch == shown.epoch);
		let kind = if doc.text.is_some() && choice.is_some_and(|(_, as_text)| *as_text) {
			Kind::Code
		} else {
			shown_kind(&session.settings, doc.kind)
		};
		if shown.kind != Some(kind) {
			shown.kind = Some(kind);
			let rendered = session.settings.files.markdown_rendered;
			let default = session.pane(shown.id).and_then(Pane::file).and_then(|b| {
				let opening =
					|k| crate::session::file::opening_mode(k, &b.file.path, rendered, b.goto.is_some());
				(b.kind != kind
					&& choice.is_none()
					&& !b.saved_view
					&& b.goto.is_none()
					&& b.mode == opening(b.kind))
				.then(|| opening(kind))
			});
			session.set_file_kind(shown.id, kind);
			if let Some(mode) = default {
				session.set_file_mode(shown.id, mode);
			}
		}
	}
}

/// Mark a user selection (including Text Anyway) before content settlement.
pub(super) fn choose_mode(app: &mut Tern, id: u64, as_text: bool) {
	if let Some(b) = app.session.pane(id).and_then(Pane::file) {
		app.files.choices.insert(id, (b.epoch, as_text));
	}
}
