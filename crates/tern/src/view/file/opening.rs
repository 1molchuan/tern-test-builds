//! Opening files ([`open`], [`open_from`]) and following files the tree moved
//! or trashed.

use super::*;

/// Opens `open` for `origin`: what became of it.
///
/// `origin` is where a person asked: the palette, the Files pane, a
/// drop, a link, the system, `tern open`, a menu): the plugins'
/// `tern.route.open` handlers decide first (a plugin block, a URL, another
/// path, or nothing more), else [`open`].
pub fn open_from(app: &mut Tern, mut open: Open, origin: plugins::Origin) -> Opened {
	open.file.path = resolve(app, &open.file);
	let request = OpenRequest {
		path: open.file.path.to_string_lossy().into_owned(),
		line: open.line,
		col: open.col,
		host: app
			.session
			.host(open.file.host)
			.map_or_default(|h| h.name.clone()),
		how: String::from(how_name(open.how)),
		origin,
	};
	match plugins::route_open(app, &request) {
		None => {},
		Some(Decision::Block { kind, args }) => {
			let dir = open.file.path.parent().map(Path::to_path_buf);
			let id = app
				.session
				.routed_plugin_block(open.file.host, &kind, args, dir, open.how);
			app.render();
			return id.into();
		},
		Some(Decision::Url(url)) => {
			let focus = app.session.focus_id().unwrap_or_default();
			if !crate::view::routed_link(app, focus, &url, Modifiers::default()) {
				crate::view::follow_link(app, focus, &url, Modifiers::default(), false);
			}
			return Opened::Routed;
		},
		Some(Decision::Path { path, how }) => {
			open.file.path = PathBuf::from(path);
			if let Some(how) = how.and_then(|h| plugins::how(&h, app.session.focus_id())) {
				open.how = how;
			}
		},
		Some(Decision::Handled) => return Opened::Routed,
	}
	// A glimpse from the Files pane, the palette or the like keeps showing
	// the source; a link's shows the page as it always did.
	if (origin == plugins::Origin::Link || open.how != Where::Glimpse)
		&& let Some(id) = open_web_page(app, &open)
	{
		return Opened::Block(id);
	}
	self::open(app, open).into()
}

/// Shows a web page on this machine in a browser block; `None`, opening
/// nothing, for any other file.
///
/// A page is a `.html`, `.htm` or `.xhtml` file opened without a line (a
/// line asks for the source); it loads as a browser opening its `file://`
/// address would, stylesheets, scripts and images beside it included.
/// Where an editor would reuse a block (`Default`, `Preview`, `Replace`)
/// the browser block already showing the page reloads it; otherwise a new
/// one goes where `open.how` says.
pub fn open_web_page(app: &mut Tern, open: &Open) -> Option<u64> {
	let path = &open.file.path;
	let page = path.extension().is_some_and(|ext| {
		["html", "htm", "xhtml"]
			.iter()
			.any(|e| ext.eq_ignore_ascii_case(e))
	});
	if !page
		|| open.line.is_some()
		|| open.file.host != crate::session::hosts::LOCAL
		|| !path.is_file()
	{
		return None;
	}
	let url = stencil_os::path::file_url(path)?;
	let reuse = matches!(open.how, Where::Default | Where::Preview | Where::Replace(_));
	let id = if let Some(id) = app.session.browser_showing(&url).filter(|_| reuse) {
		app.session.focus(id);
		crate::view::browser::load(app, id, &url);
		id
	} else {
		app.session.new_browser(&url, open.how)
	};
	tracing::debug!(id, "web page opened");
	app.render();
	Some(id)
}

/// The `how` name (`req.how` of `tern.route.open`) of `how`.
pub(super) const fn how_name(how: Where) -> &'static str {
	match how {
		Where::Default => "default",
		Where::Preview => "preview",
		Where::Beside => "beside",
		Where::Below => "below",
		Where::Pip => "pip",
		Where::Split(..) => "split",
		Where::Tab => "tab",
		Where::Replace(_) => "replace",
		Where::Over(_) => "over",
		Where::Glimpse => "glimpse",
	}
}

/// Opens `open.file` per `open.how`; returns the block showing it (`None`
/// when its host is not attached, or it is a directory, which the file
/// tree shows instead).
pub fn open(app: &mut Tern, mut open: Open) -> Option<u64> {
	let _span = tracing::debug_span!("file_open", path = %open.file.path.display()).entered();
	open.file.path = resolve(app, &open.file);
	// On the phone a file opens as a page over where it was asked for.
	open.how = phone::how(app, open.how);
	// Profiles open in the profiler on their own host.
	if crate::view::profiler::opens_file(&open.file, open.line.is_some()) {
		return crate::view::profiler::open_file(app, open.file, open.how);
	}
	// Executables and IDA/Binja/Ghidra databases open in a disassembler block
	// (quick glimpses stay on the fast metadata card).
	if crate::view::disasm::opens_file(app, &open.file, open.how, open.line.is_some()) {
		return crate::view::disasm::open_file(app, open.file, open.how);
	}
	// Databases, data files and DB4S projects open in a SQLite block on the
	// file's host (every route lands here: Finder, `tern open`, the Files
	// pane, drops, the palette); a line of a CSV file is in its text.
	let line = open.line.is_some() && is_text_table(&open.file.path);
	// On the phone CSV opens as a file page in its Table mode instead;
	// JSON Lines still opens as its outline.
	let phone_table = !line && crate::view::phone::on(app) && record::opens(&open.file.path);
	if !line && !phone_table && crate::view::sqlite::opens_on(app, &open.file) {
		let how = match open.how {
			// A preview never takes over a database.
			Where::Preview | Where::Replace(_) => Where::Default,
			how => how,
		};
		// The block goes in the file's host.
		app.session.switch_host(open.file.host);
		return crate::view::sqlite::open_path(app, &open.file.path, false, how);
	}
	// Jupyter notebooks open in a notebook block on every host.
	if crate::view::notebook::opens(&open.file.path) {
		let how = match open.how {
			Where::Preview | Where::Replace(_) => Where::Default,
			how => how,
		};
		return crate::view::notebook::open_file(app, open.file, how);
	}
	// Record departure location in global jump history before opening/switching
	// files.
	nav::record_current(app);
	let opened = app.session.open_file(&open)?;
	tracing::debug!(id = opened.id, path = %open.file.path.display(), "file block opened");
	if let Where::Over(under) = open.how {
		phone::cover(app, under);
	}
	if phone_table && opened.fresh {
		record::table_mode(app, opened.id);
	}
	// Other structured data defaults to its outline on the phone only.
	// JSON Lines already chose Outline (or Source for a line link).
	if opened.fresh
		&& app.session.settings.files.structured
		&& crate::view::phone::on(app)
		&& !stencil_db::format::JSONL.names(&open.file.path)
		&& app
			.session
			.pane(opened.id)
			.and_then(Pane::file)
			.map(|b| b.kind)
			== Some(Kind::Data)
	{
		app.session.set_file_mode(opened.id, Mode::Outline);
	}
	app.files.note_recent(&open.file);
	app.render();
	if let Some((line, col)) = open.line.map(|l| (l, open.col.unwrap_or(1))) {
		goto(app, opened.id, line.saturating_sub(1), col.saturating_sub(1));
	}
	Some(opened.id)
}

/// Opens a file's source directly, bypassing specialized viewers.
pub(in crate::view) fn open_source(app: &mut Tern, open: Open) -> Option<u64> {
	let opened = app.session.open_file(&open)?;
	app.session.set_file_mode(opened.id, Mode::Source);
	app.files.note_recent(&open.file);
	app.render();
	Some(opened.id)
}

/// What Tern opens for the system: files in file blocks, folders in a tab.
///
/// An alternate handler ("Open With"), never the default, for text, source
/// code, Markdown, images and SVG; folders get "Open in Tern"
/// ([`open_files`]); file managers start the terminal emulator in a folder
/// (`crate::view::world::BUNDLE`'s desktop entry,
/// `crate::view::world::boot`'s launch directory). The `tern:`
/// scheme carries "Connect from mobile" codes (`tern://pair?…`,
/// [`crate::view::pair`]) and links to omp sessions (`tern://omp?…`,
/// `crate::view::session_link`).
pub fn associations() -> stencil_window::Associations {
	use stencil_window::{FileRole, FileType, UrlScheme};
	/// The OS's owned description for one kind of file.
	fn kind(
		name: impl Into<String>,
		role: FileRole,
		extensions: &[&str],
		mime: &[&str],
	) -> FileType {
		FileType {
			name: name.into(),
			extensions: extensions.iter().map(|&e| e.to_owned()).collect(),
			mime_types: mime.iter().map(|&m| m.to_owned()).collect(),
			role,
			uti: None,
			icon: None,
		}
	}
	stencil_window::Associations {
		schemes:    vec![UrlScheme {
			scheme: String::from("tern"),
			name:   stencil_i18n::tr!("files_carly.file_opening.tern_link").into_owned(),
		}],
		file_types: vec![
			kind(
				stencil_i18n::tr!("files_carly.file_opening.plain_text"),
				FileRole::Editor,
				&["txt", "text", "log"],
				&["text/plain"],
			),
			kind(
				stencil_i18n::tr!("files_carly.file_opening.markdown"),
				FileRole::Editor,
				&["md", "markdown", "mdown", "mkd"],
				&["text/markdown"],
			),
			kind(
				stencil_i18n::tr!("files_carly.file_opening.source_code"),
				FileRole::Editor,
				&[
					"rs", "js", "mjs", "ts", "tsx", "jsx", "py", "rb", "go", "c", "h", "cc", "cpp",
					"hpp", "swift", "kt", "java", "sh", "zsh", "fish", "css", "html", "xml", "sql",
					"lua", "zig", "nix",
				],
				&["text/x-source"],
			),
			kind(
				stencil_code::Kind::Data.label(),
				FileRole::Editor,
				&[
					"json",
					"jsonc",
					"json5",
					"jsonl",
					"ndjson",
					"toml",
					"yaml",
					"yml",
					"ini",
					"cfg",
					"properties",
					"env",
				],
				&[
					"application/json",
					"application/jsonc",
					"application/json5",
					"application/jsonl",
					"application/x-ndjson",
					"application/toml",
					"application/yaml",
					"application/x-yaml",
					"text/yaml",
					"text/x-ini",
					"text/x-java-properties",
				],
			),
			kind(stencil_code::Kind::Tasks.label(), FileRole::Editor, &["just"], &["text/x-just"]),
			kind(
				stencil_code::Kind::BinaryData.label(),
				FileRole::Viewer,
				&["bson", "msgpack", "cbor"],
				&[
					"application/bson",
					"application/msgpack",
					"application/x-msgpack",
					"application/cbor",
				],
			),
			{
				let extensions: Vec<&str> = stencil_image::Format::all_extensions()
					.chain(["svgz"])
					.collect();
				let mime: Vec<&str> = stencil_image::Format::ALL
					.iter()
					.map(|f| f.mime())
					.collect();
				kind(
					stencil_i18n::tr!("files_carly.file_opening.image"),
					FileRole::Viewer,
					&extensions,
					&mime,
				)
			},
			kind(
				stencil_i18n::tr!("files_carly.file_opening.svg_drawing"),
				FileRole::Editor,
				&["svg"],
				&["image/svg+xml"],
			),
			kind(
				stencil_code::Kind::Diagram.label(),
				FileRole::Editor,
				&["mmd", "mermaid", "dot", "gv"],
				&["text/vnd.mermaid", "text/vnd.graphviz"],
			),
			kind(stencil_code::Kind::Pdf.label(), FileRole::Viewer, &["pdf", "ai"], &[
				"application/pdf"
			]),
			kind(
				stencil_code::Kind::Audio.label(),
				FileRole::Viewer,
				&[
					"mp3", "m4a", "m4b", "wav", "aac", "flac", "ogg", "oga", "opus", "aiff", "aif",
					"aifc", "caf", "wma",
				],
				&[
					"audio/mpeg",
					"audio/mp4",
					"audio/wav",
					"audio/aac",
					"audio/flac",
					"audio/ogg",
					"audio/opus",
					"audio/aiff",
					"audio/x-ms-wma",
				],
			),
			kind(
				stencil_code::Kind::Video.label(),
				FileRole::Viewer,
				&["mp4", "m4v", "mov", "webm", "mkv", "avi"],
				&["video/mp4", "video/quicktime", "video/webm", "video/x-matroska", "video/x-msvideo"],
			),
			kind(stencil_code::Kind::Slides.label(), FileRole::Viewer, &["pptx"], &[
				"application/vnd.openxmlformats-officedocument.presentationml.presentation",
			]),
			kind(
				stencil_code::Kind::Font.label(),
				FileRole::Viewer,
				&["ttf", "otf", "ttc", "otc", "woff", "woff2"],
				&["font/ttf", "font/otf", "font/collection", "font/woff", "font/woff2"],
			),
			kind(stencil_code::Kind::Document.label(), FileRole::Viewer, &["rtf"], &[
				"application/rtf",
				"text/rtf",
			]),
			kind(stencil_code::Kind::Document.label(), FileRole::Viewer, &["odt"], &[
				"application/vnd.oasis.opendocument.text",
			]),
			kind(stencil_code::Kind::Document.label(), FileRole::Viewer, &["epub"], &[
				"application/epub+zip"
			]),
			kind("Email", FileRole::Viewer, &["eml", "mbox"], &["message/rfc822", "application/mbox"]),
			kind("Calendar", FileRole::Viewer, &["ics"], &["text/calendar"]),
			kind("Contact", FileRole::Viewer, &["vcf"], &["text/vcard"]),
			kind(
				"Certificate or Key",
				FileRole::Viewer,
				&["pem", "crt", "cer", "der", "csr", "p12", "pfx", "pub", "gpg", "pgp", "rsa"],
				&[
					"application/x-pem-file",
					"application/pkix-cert",
					"application/pkcs10",
					"application/x-pkcs12",
					"application/pgp-keys",
					"application/pgp-encrypted",
				],
			),
			kind("Property List", FileRole::Editor, &["plist", "entitlements"], &[
				"application/x-plist"
			]),
			kind("Provisioning Profile", FileRole::Viewer, &["mobileprovision"], &[
				"application/x-apple-aspen-config",
			]),
			kind("BitTorrent", FileRole::Viewer, &["torrent"], &["application/x-bittorrent"]),
			kind("MIDI Audio", FileRole::Viewer, &["mid", "midi"], &["audio/midi"]),
			kind("Windows Shortcut", FileRole::Viewer, &["lnk"], &["application/x-ms-shortcut"]),
			kind(
				"ML Model or Tensor Data",
				FileRole::Viewer,
				&["safetensors", "npy", "npz", "onnx", "gguf", "pt", "pth", "pkl", "pickle"],
				&["application/octet-stream"],
			),
			kind(
				stencil_code::Kind::Archive.label(),
				FileRole::Viewer,
				&[
					"zip", "tar", "tgz", "gz", "bz2", "xz", "zst", "7z", "rar", "iso", "pkg", "xar",
					"car", "crx", "aar", "egg", "kmz", "cab", "cpio", "rpm", "deb", "asar", "lzh",
					"arj",
				],
				&[
					"application/zip",
					"application/x-tar",
					"application/gzip",
					"application/x-7z-compressed",
					"application/x-xar",
				],
			),
			kind(
				stencil_code::Kind::Markup.label(),
				FileRole::Editor,
				&["org", "rst", "rest", "mediawiki", "wiki"],
				&["text/org", "text/x-org", "text/x-rst"],
			),
			kind(stencil_code::Kind::Markup.label(), FileRole::Editor, &["adoc", "asciidoc"], &[
				"text/asciidoc",
			]),
			kind(
				stencil_code::Kind::Markup.label(),
				FileRole::Editor,
				&["1", "2", "3", "4", "5", "6", "7", "8", "9", "1p", "3p", "3pm", "man", "mdoc"],
				&["text/troff", "application/x-troff-man"],
			),
			kind(stencil_code::Kind::Model.label(), FileRole::Viewer, &["dae"], &[
				"model/vnd.collada+xml",
			]),
			kind(stencil_code::Kind::Model.label(), FileRole::Viewer, &["3mf", "amf"], &[
				"model/3mf",
				"application/x-amf",
			]),
			kind(
				stencil_code::Kind::Model.label(),
				FileRole::Viewer,
				&["x3d", "x3dz", "off", "xyz", "pts", "pcd", "las"],
				&["model/x3d+xml"],
			),
			kind(
				stencil_i18n::tr!("files_carly.file_opening.sqlite_project"),
				FileRole::Editor,
				&["sqbpro"],
				&["application/x-sqbpro"],
			),
			kind(
				stencil_i18n::tr!("files_carly.file_opening.jupyter_notebook"),
				FileRole::Editor,
				&["ipynb"],
				&["application/x-ipynb+json"],
			),
			kind(
				stencil_i18n::tr!("files_carly.file_opening.cpu_profile"),
				FileRole::Viewer,
				&["cpuprofile", "pprof", "folded", "perf"],
				&[],
			),
		]
		.into_iter()
		// JSON and JSON Lines already have a structured-data association;
		// the fact SQLite can also show them as a table is not another type.
		.chain(stencil_db::format::FORMATS.iter().filter_map(|f| {
			if f.extensions == stencil_db::format::JSONL.extensions
				|| f.extensions == stencil_db::format::JSON_ARRAY.extensions
			{
				return None;
			}
			let role = if f.table().is_some() {
				FileRole::Viewer
			} else {
				FileRole::Editor
			};
			Some(kind(f.name(), role, f.extensions, f.mime))
		}))
		.collect(),
		folders:    true,
	}
}

/// The system asked to open `paths`: each file in a tab of its own, in its
/// directory; a directory in a tab there.
///
/// Finder's "Open With", the Dock icon, `--open-file` and second launches
/// ask. A directory a window launched for takes its fresh tab
/// ([`Session::launch_in`](crate::session::Session::launch_in)).
pub fn open_files(app: &mut Tern, paths: &[PathBuf]) {
	for path in paths {
		#[cfg(native)]
		if path.is_dir() {
			app.session.launch_in(path.clone(), None);
			continue;
		}
		open_from(app, Open::new(FileRef::local(path.clone()), Where::Tab), plugins::Origin::System);
	}
	app.render();
}

/// A file the tree renamed or moved (or a directory holding open files):
/// blocks showing it follow to `to`, keeping their text, dirty state and
/// view; the hub learns the new path at the next save.
pub fn moved(app: &mut Tern, from: &FileRef, to: &FileRef) {
	if follow(app, from, to) {
		app.render();
	}
}

/// [`moved`] without the render: whether any block followed.
pub(super) fn follow(app: &mut Tern, from: &FileRef, to: &FileRef) -> bool {
	app.files.jumps.follow_rename(from, to);
	let moved = app.session.file_moved(from, to);
	if moved.is_empty() {
		return false;
	}
	for doc in &mut app.files.docs {
		if doc.file.host != from.host {
			continue;
		}
		if doc.file.path == from.path {
			doc.file = to.clone();
		} else if let Ok(rest) = doc.file.path.strip_prefix(&from.path) {
			doc.file = FileRef { host: to.host, path: to.path.join(rest) };
		}
	}
	// The hub keys buffers by path: rebinding keeps the text (the moved
	// file's contents are identical) and the edits stay local until a
	// save writes them at the new path.
	for id in moved {
		if let Some(shown) = app.files.block_mut(id)
			&& let Some(block) = app.session.pane(id).and_then(Pane::file)
		{
			shown.epoch = block.epoch;
		}
	}
	true
}

/// A file the tree trashed (or a directory holding open files): clean
/// blocks show the deleted bar with Close, dirty ones keep their text as
/// unsaved work at the old path (Save recreates it).
pub fn removed(app: &mut Tern, file: &FileRef) {
	let mut any = false;
	for doc in &mut app.files.docs {
		let inside = doc.file.host == file.host
			&& (doc.file.path == file.path || doc.file.path.starts_with(&file.path));
		if inside {
			doc.disk = None;
			doc.bar = Bar::Deleted { dirty: app.files.client.dirty(doc.id) };
			any = true;
		}
	}
	if any {
		app.render();
	}
}

/// Moves file block `id`'s caret to `line`, `col` (0-based) and shows it.
pub fn goto(app: &mut Tern, id: u64, line: u32, col: u32) {
	nav::record_current(app);
	let Tern { ui, stage, files, session, .. } = app;
	let Some(view) = stage.file_mut(id) else {
		return;
	};
	// A text still loading may not hold the line yet: the target waits
	// for the whole text (sync applies it).
	let doc = session
		.pane(id)
		.and_then(Pane::file)
		.and_then(|b| files.doc_of(&b.file))
		.filter(|d| d.load == Load::Ready)
		.and_then(|d| d.text.clone());
	match doc {
		Some(doc) => view.goto(ui, &doc.borrow(), line, col),
		None => {
			if let Some(block) = session.pane_mut(id).and_then(Pane::file_mut) {
				block.goto = Some((line, col));
			}
		},
	}
}
