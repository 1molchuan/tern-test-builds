//! Embedded live `FileView` preview & Inspector panel for the Files block.
//!
//! Uses Tern's full `stencil_editor::FileView` so selecting *any* file in the
//! Files block shows a rich, live preview immediately: syntax-highlighted code,
//! rendered Markdown, images, interactive 3D models, PDFs, audio, video, Word
//! DOCX / ODT / RTF / EPUB / Slides, archives, fonts, diagrams, structured
//! data (JSON/YAML/TOML/CSV/Parquet), binary facts (ELF/Mach-O/PE, certs, ML
//! models, torrents, MIDI), and hex dumps.
//!
//! One mounted `FileView` per Explorer block is reparented seamlessly between:
//! - The right-hand Inspector preview slot (List & Grid modes)
//! - The rightmost Miller Column preview slot (Columns mode)
//! - The main Gallery preview stage (Gallery mode)
//! - The full-pane Quick Look overlay (Space key)

use std::sync::Arc;

use stencil_code::{DocMut, Document, FileMeta, Kind, Mode, work};
use stencil_editor::{EditorMut, Failure, FileView, Load, Status, human_size, markdown::Parsed};
use stencil_textbuf::{Rope, encoding};
use stencil_ui::{NodeId, Ui, ui};

use crate::{
	session::{file::FileRef, hosts},
	view::{Tern, file},
};

/// Max text bytes read for an embedded preview (cut at last newline).
const TEXT_BYTES: u64 = 1 << 20;
/// Max binary/media bytes read for an embedded preview.
const MEDIA_BYTES: u64 = 64 << 20;
/// Max bytes read for a hex preview.
const HEX_BYTES: u64 = 64 << 10;
/// Prefix for `file::fetch_range` keys belonging to Explorer previews.
pub const FETCH_PREFIX: &str = "exp-prev:";

/// Decoded result ready for the preview `FileView`.
enum Ready {
	Text { text: Rope, meta: FileMeta, size: u64, cut: bool },
	Bytes(Arc<[u8]>, Option<String>),
}

/// Off-thread text decoding / binary wrapping.
struct Prepare {
	bytes: Vec<u8>,
	path:  String,
	kind:  Kind,
	size:  u64,
}

impl work::Task for Prepare {
	type Out = Ready;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Ready>) -> bool {
		let bytes = std::mem::take(&mut self.bytes);
		let path = std::mem::take(&mut self.path);
		out.push(prepare_bytes(bytes, path, self.kind, self.size));
		true
	}
}

/// Off-thread Markdown pre-parsing.
struct Preparse {
	text: Rope,
}

impl work::Task for Preparse {
	type Out = Parsed;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Parsed>) -> bool {
		let text = std::mem::take(&mut self.text);
		out.push(Parsed::of(text.text(0..text.len()).into_owned()));
		true
	}
}

struct Reading {
	handle: work::Handle<Parsed>,
	text:   Rope,
	meta:   FileMeta,
	size:   u64,
	cut:    bool,
}

/// One Explorer block's live `FileView` preview host.
pub struct EmbeddedPreview {
	/// Container `.ex-pv-host` reparented into whichever slot currently hosts
	/// the live preview.
	pub host:   NodeId,
	/// Container for `FileView` inside `host`.
	body:       NodeId,
	/// Optional note strip below the preview (e.g. truncated large file).
	note:       NodeId,
	/// The mounted `FileView` (created lazily on first file preview).
	pub view:   Option<FileView>,
	/// Read-only document for text-based previews.
	pub doc:    Option<Document>,
	/// The file currently shown (`None` when showing a folder or empty state).
	pub target: Option<FileRef>,
	/// Detected `stencil_code::Kind`.
	pub kind:   Kind,
	/// Sequence number guarding async fetches.
	seq:        u64,
	/// Whether loading has finished.
	pub loaded: bool,
	/// Off-thread decode job.
	ready:      Option<work::Handle<Ready>>,
	/// Off-thread Markdown parse job.
	reading:    Option<Reading>,
}

impl EmbeddedPreview {
	/// Mounts the preview shell under `parent`.
	pub fn mount(ui: &mut Ui<Tern>, parent: NodeId) -> Self {
		let r = ui!(ui, parent =>
			<div class="ex-pv-host">
				<div ref=body class="ex-pv-body"/>
				<div ref=note class="ex-pv-note"/>
			</div>
		);
		Self {
			host:    r.root,
			body:    r.body,
			note:    r.note,
			view:    None,
			doc:     None,
			target:  None,
			kind:    Kind::Code,
			seq:     0,
			loaded:  true,
			ready:   None,
			reading: None,
		}
	}

	/// Moves the preview host into `slot` if it isn't already there.
	pub fn attach_to(&self, ui: &mut Ui<Tern>, slot: NodeId) {
		if ui.parent(self.host) != Some(slot) {
			ui.append(slot, self.host);
		}
	}

	/// Clears the current file target (e.g. when a folder or nothing is
	/// selected).
	pub fn clear(&mut self, ui: &mut Ui<Tern>) {
		self.seq += 1;
		self.target = None;
		self.ready = None;
		self.reading = None;
		self.doc = None;
		self.loaded = true;
		if let Some(view) = self.view.as_mut() {
			view.reset(ui);
		}
		ui.set_text(self.note, "");
		ui.remove_class(self.note, "on");
	}

	/// Returns an `EditorMut` for `EditorHost::editor`.
	pub fn editor_mut<'a>(&'a mut self, ui: &'a mut Ui<Tern>) -> Option<EditorMut<'a, Tern>> {
		let view = self.view.as_mut()?;
		let doc = self.doc.as_mut().map(DocMut::from);
		Some(EditorMut { ui, view, doc })
	}

	/// Fits the mounted `FileView` to its laid-out box.
	pub fn fit(&mut self, ui: &mut Ui<Tern>) {
		if let Some(view) = self.view.as_mut() {
			view.fit(ui, self.doc.as_ref());
		}
	}
}

/// Starts previewing `file` inside Explorer block `pane_id`.
pub fn show_file(app: &mut Tern, pane_id: u64, target: &FileRef) {
	let same = app
		.stage
		.explorer(pane_id)
		.and_then(|v| v.preview.target.as_ref())
		== Some(target);
	if same {
		return;
	}

	let kind = file::shown_kind(&app.session.settings, Kind::guess(&target.path));
	let rendered = app.session.settings.files.markdown_rendered;
	let mode = kind.default_mode(rendered);
	let headless = app.session.ephemeral();
	let waker = stencil_editor::EditorHost::waker(app);

	let seq = {
		let Tern { ui, stage, .. } = app;
		let Some(view) = stage.explorer_mut(pane_id) else {
			return;
		};
		let pv = &mut view.preview;
		pv.seq += 1;
		pv.target = Some(target.clone());
		pv.kind = kind;
		pv.doc = None;
		pv.ready = None;
		pv.reading = None;
		pv.loaded = false;
		ui.set_text(pv.note, "");
		ui.remove_class(pv.note, "on");

		if let Some(fv) = pv.view.as_mut() {
			fv.restart(ui, kind, mode, rendered);
			fv.set_headless(headless);
		} else {
			let mut fv = FileView::mount(ui, pv.body, pane_id, kind, mode, rendered, waker);
			fv.set_headless(headless);
			pv.view = Some(fv);
		}
		pv.seq
	};

	set_status(app, pane_id, Load::Opening, None);

	// Reuse the window's open document text if this file is already open!
	if let Some((text, meta)) = file::open_text(app, target) {
		let size = meta.size;
		show_text(app, pane_id, text, meta, size, false);
		return;
	}

	let local = hosts::on_this_machine(target.host);
	let fetch_key = format!("{FETCH_PREFIX}{seq}");
	match kind {
		Kind::External => {
			let path = target.path.clone();
			let Tern { ui, stage, .. } = app;
			if let Some(fv) = stage
				.explorer_mut(pane_id)
				.and_then(|v| v.preview.view.as_mut())
			{
				fv.show_external(
					ui,
					local.then_some(path.as_path()),
					"Remote media can be opened in a File block",
				);
			}
			set_status(app, pane_id, Load::Ready, None);
		},
		Kind::Audio | Kind::Video if local => {
			let path = target.path.clone();
			let headless = app.session.ephemeral();
			let Tern { ui, stage, .. } = app;
			if let Some(fv) = stage
				.explorer_mut(pane_id)
				.and_then(|v| v.preview.view.as_mut())
			{
				fv.set_headless(headless);
				fv.show_media_path(ui, &path);
			}
			set_status(app, pane_id, Load::Ready, None);
		},
		Kind::Audio
		| Kind::Video
		| Kind::Image
		| Kind::Model
		| Kind::Unsupported
		| Kind::Document
		| Kind::Pdf
		| Kind::Archive
		| Kind::Slides
		| Kind::Font
		| Kind::BinaryData => {
			file::fetch_range(app, pane_id, target, 0..MEDIA_BYTES, fetch_key);
		},
		Kind::Hex => {
			file::fetch_range(app, pane_id, target, 0..HEX_BYTES, fetch_key);
		},
		Kind::Code
		| Kind::Markdown
		| Kind::Vector
		| Kind::Markup
		| Kind::Diagram
		| Kind::Data
		| Kind::Manifest
		| Kind::Lockfile
		| Kind::Tasks
		| Kind::Rules => {
			file::fetch_range(app, pane_id, target, 0..TEXT_BYTES, fetch_key);
		},
	}
}

/// Switches preview mode (e.g. Rendered ↔ Source ↔ Hex) for Explorer block
/// `pane_id`.
pub fn set_mode(app: &mut Tern, pane_id: u64, mode: Mode) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.explorer_mut(pane_id) else {
		return;
	};
	let pv = &mut view.preview;
	if let Some(fv) = pv.view.as_mut() {
		fv.set_mode(ui, pv.doc.as_ref(), mode);
	}
}

/// Polls completed byte fetches, off-thread decode jobs, and `FileView::tick`
/// for Explorer block `pane_id`. Returns whether more frames are needed.
pub fn tick(app: &mut Tern, pane_id: u64, window: bool) -> bool {
	// 1. Drain arrived byte fetches from the file hub.
	let arrived = file::fetched_bytes_under(app, pane_id, FETCH_PREFIX);
	for (key, result) in arrived {
		let Some(seq) = key
			.strip_prefix(FETCH_PREFIX)
			.and_then(|s| s.parse::<u64>().ok())
		else {
			continue;
		};
		let current_target = app
			.stage
			.explorer(pane_id)
			.filter(|v| v.preview.seq == seq)
			.and_then(|v| v.preview.target.clone());
		let Some(target) = current_target else {
			continue;
		};
		match result {
			Ok(bytes) => on_fetched(app, pane_id, &target, bytes.to_vec()),
			Err(err) => {
				set_status(
					app,
					pane_id,
					Load::Failed(Failure { kind: stencil_editor::FailureKind::Other, detail: err }),
					None,
				);
			},
		}
	}

	// 2. Drain off-thread `Prepare` decode job.
	let ready = app.stage.explorer_mut(pane_id).and_then(|v| {
		let handle = v.preview.ready.as_ref()?;
		let mut got = None;
		if handle.drain(|r| got = Some(r)) {
			v.preview.ready = None;
		}
		got
	});
	match ready {
		Some(Ready::Text { text, meta, size, cut }) => {
			show_text(app, pane_id, text, meta, size, cut);
		},
		Some(Ready::Bytes(bytes, note)) => {
			set_status(app, pane_id, Load::Ready, note);
			let Tern { ui, stage, .. } = app;
			if let Some(fv) = stage
				.explorer_mut(pane_id)
				.and_then(|v| v.preview.view.as_mut())
			{
				fv.show_bytes(ui, &bytes);
			}
		},
		None => {},
	}

	// 3. Drain off-thread Markdown `Preparse` job.
	let parsed_reading = app.stage.explorer_mut(pane_id).and_then(|v| {
		let reading = v.preview.reading.as_ref()?;
		let mut parsed = None;
		let done = reading.handle.drain(|tree| parsed = Some(tree));
		if parsed.is_none() && !done {
			return None;
		}
		v.preview.reading.take().map(|r| (r, parsed))
	});
	if let Some((Reading { text, meta, size, cut, .. }, parsed)) = parsed_reading {
		present_text(app, pane_id, text, meta, size, cut, parsed);
	}

	// 4. Advance `FileView::tick` (syntax highlighting, animations, decoded
	//    frames).
	let now = app.ui.now;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.explorer_mut(pane_id) else {
		return false;
	};
	let pv = &mut view.preview;
	let Some(fv) = pv.view.as_mut() else {
		return false;
	};
	fv.tick(ui, pv.doc.as_mut(), now, window)
}

fn on_fetched(app: &mut Tern, pane_id: u64, target: &FileRef, bytes: Vec<u8>) {
	let local = hosts::on_this_machine(target.host);
	let path = target.path.clone();
	let size = bytes.len() as u64;
	let kind = stencil_editor::sniff(&path, &bytes[..bytes.len().min(stencil_editor::SNIFF_LEN)]);
	set_kind(app, pane_id, kind);
	if local && matches!(kind, Kind::Audio | Kind::Video) {
		let headless = app.session.ephemeral();
		let Tern { ui, stage, .. } = app;
		if let Some(fv) = stage
			.explorer_mut(pane_id)
			.and_then(|v| v.preview.view.as_mut())
		{
			fv.set_headless(headless);
			fv.show_media_path(ui, &path);
		}
		set_status(app, pane_id, Load::Ready, None);
		return;
	}
	let task = Prepare { bytes, path: path.to_string_lossy().into_owned(), kind, size };
	let handle = work::spawn(task, stencil_editor::EditorHost::waker(app));
	work::drive(&mut app.ui);
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		view.preview.ready = Some(handle);
	}
}

fn set_kind(app: &mut Tern, pane_id: u64, kind: Kind) {
	let kind = file::shown_kind(&app.session.settings, kind);
	let rendered = app.session.settings.files.markdown_rendered;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.explorer_mut(pane_id) else {
		return;
	};
	let pv = &mut view.preview;
	if pv.kind != kind {
		pv.kind = kind;
		if let Some(fv) = pv.view.as_mut() {
			fv.set_kind(ui, kind, kind.default_mode(rendered));
		}
	}
}

fn show_text(app: &mut Tern, pane_id: u64, text: Rope, meta: FileMeta, size: u64, cut: bool) {
	let kind = meta.kind;
	set_kind(app, pane_id, kind);
	let rendered = app.stage.explorer(pane_id).is_some_and(|v| {
		kind == Kind::Markdown
			&& v
				.preview
				.view
				.as_ref()
				.is_some_and(|fv| fv.mode() == Mode::Rendered)
	});
	if !rendered {
		present_text(app, pane_id, text, meta, size, cut, None);
		return;
	}
	let waker = stencil_editor::EditorHost::waker(app);
	let handle = work::spawn(Preparse { text: text.clone() }, waker);
	work::drive(&mut app.ui);
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		view.preview.reading = Some(Reading { handle, text, meta, size, cut });
	}
}

fn present_text(
	app: &mut Tern,
	pane_id: u64,
	text: Rope,
	mut meta: FileMeta,
	size: u64,
	cut: bool,
	parsed: Option<Parsed>,
) {
	let kind = meta.kind;
	meta.read_only = Some(String::from("Preview — double-click or press ⏎ to open"));
	let waker = stencil_editor::EditorHost::waker(app);
	let settings = &app.session.settings;
	let scale = app.ui.scale;
	let row = crate::profile::row_height(&mut app.ui.fonts, settings, settings.font_size, scale);
	let prose = matches!(kind, Kind::Markdown | Kind::Markup)
		|| meta
			.path
			.rsplit_once('.')
			.is_none_or(|(_, e)| e.eq_ignore_ascii_case("txt"));
	let prefs = stencil_editor::Prefs {
		font: settings.font_size,
		line_height: row / f32::from(settings.font_size),
		cell_width: settings.adjust_cell_width,
		wrap: if prose {
			settings.files.wrap_prose
		} else {
			settings.files.wrap_code
		},
		line_numbers: settings.files.line_numbers,
		font_ligatures: settings.files.font_ligatures,
		cursor: stencil_kit::caret::CursorStyle::PLAIN,
		ime: true,
		vim_mode: false,
		..stencil_editor::Prefs::default()
	};
	{
		let Tern { ui, stage, .. } = app;
		let Some(view) = stage.explorer_mut(pane_id) else {
			return;
		};
		let pv = &mut view.preview;
		let doc = pv.doc.insert(Document::new(text, meta, &waker));
		if let Some(fv) = pv.view.as_mut() {
			fv.set_prefs(ui, Some(doc), prefs);
			match parsed {
				Some(parsed) => fv.show_parsed(ui, doc, parsed),
				None => fv.show(ui, Some(doc)),
			}
		}
	}
	let note = cut.then(|| {
		format!(
			"Showing first {} of {} — open file to view all",
			human_size(TEXT_BYTES),
			human_size(size)
		)
	});
	set_status(app, pane_id, Load::Ready, note);
}

fn set_status(app: &mut Tern, pane_id: u64, load: Load, note: Option<String>) {
	let now = app.ui.now;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.explorer_mut(pane_id) else {
		return;
	};
	let pv = &mut view.preview;
	pv.loaded = !matches!(load, Load::Opening | Load::Loading { .. });
	if let (Some(fv), Some(target)) = (pv.view.as_mut(), &pv.target) {
		let status = Status {
			path: target.path.to_string_lossy().into_owned(),
			load,
			read_only: Some(String::from("Preview")),
			..Status::default()
		};
		fv.status(ui, &status, now);
	}
	let note = note.unwrap_or_default();
	ui.toggle_class(pv.note, "on", !note.is_empty());
	ui.set_text(pv.note, &note);
}

fn prepare_bytes(bytes: Vec<u8>, path: String, kind: Kind, size: u64) -> Ready {
	let cut = (bytes.len() as u64) < size;
	let text_bytes =
		kind != Kind::Markup || !bytes[..bytes.len().min(stencil_editor::SNIFF_LEN)].contains(&0);
	if kind.is_text() && text_bytes {
		let end = if cut {
			bytes
				.iter()
				.rposition(|&b| b == b'\n')
				.map_or(bytes.len(), |i| i + 1)
		} else {
			bytes.len()
		};
		let decoded = encoding::decode(&bytes[..end]);
		let meta = FileMeta::new(path, kind, size, decoded.meta, decoded.lossy);
		Ready::Text { text: decoded.rope, meta, size, cut }
	} else {
		let note =
			cut.then(|| format!("Showing first {} of {}", human_size(HEX_BYTES), human_size(size)));
		Ready::Bytes(Arc::from(bytes), note)
	}
}
