//! Edit Cell chords: `sqlite.cell.ID` keymap actions that run in the Edit
//! Cell sheet of the focused SQLite block (`crate::view::sqlite::cell` runs
//! them) while it shows a cell. Defaults follow DB4S's Edit Cell dock:
//!
//! | keys | action |
//! |---|---|
//! | ⌘⏎ (Ctrl+Enter) | Apply the edited value to the cell |
//! | Esc | discard the edits (reload the cell) |
//! | ⇧⌘C (Ctrl+Shift+C) | copy the hex editor's selection as hex and ASCII |
//!
//! They take their keys only while focus is in the sheet; the rest are
//! toolbar, menu and palette actions.

/// An Edit Cell action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
	/// Apply the edited value.
	Apply,
	/// Drop the edits and show the cell again.
	Discard,
	/// Empty the editor; Apply writes `NULL`.
	SetNull,
	/// Read a file into the editor.
	Import,
	/// Put a file's path in the editor (DB4S Save file reference).
	ImportReference,
	/// Write the value to a file.
	Export,
	/// Write the bytes as a readable hex dump.
	ExportDump,
	/// Edit the value in its default application.
	OpenExternal,
	/// Open the text as a URL or path.
	OpenDefault,
	/// Copy the hex editor's selection as hex and ASCII.
	CopyHexAscii,
	/// Switch every cell editor between inserting and overwriting (the
	/// sheet also takes Insert for it).
	Overwrite,
	/// Word wrap.
	WordWrap,
	/// Pretty-print JSON and XML on load, compact on Apply.
	AutoFormat,
	/// Sort JSON keys when formatting.
	SortKeys,
	/// Pick the mode by the data.
	AutoSwitch,
	/// Focus the editor.
	Focus,
	/// Text mode.
	ModeText,
	/// Right-to-left text mode.
	ModeRtl,
	/// Binary (hex) mode.
	ModeBinary,
	/// Image mode.
	ModeImage,
	/// JSON mode.
	ModeJson,
	/// XML mode.
	ModeXml,
	/// SVG mode.
	ModeSvg,
	/// Evaluation (SQL expression) mode.
	ModeEvaluation,
}

impl Key {
	/// Every action, in palette order.
	pub const ALL: [Self; 24] = [
		Self::Apply,
		Self::Discard,
		Self::SetNull,
		Self::Import,
		Self::ImportReference,
		Self::Export,
		Self::ExportDump,
		Self::OpenExternal,
		Self::OpenDefault,
		Self::CopyHexAscii,
		Self::Overwrite,
		Self::WordWrap,
		Self::AutoFormat,
		Self::SortKeys,
		Self::AutoSwitch,
		Self::Focus,
		Self::ModeText,
		Self::ModeRtl,
		Self::ModeBinary,
		Self::ModeImage,
		Self::ModeJson,
		Self::ModeXml,
		Self::ModeSvg,
		Self::ModeEvaluation,
	];

	/// Its name after `sqlite.cell.`.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Apply => "apply",
			Self::Discard => "discard",
			Self::SetNull => "set_null",
			Self::Import => "import",
			Self::ImportReference => "import_reference",
			Self::Export => "export",
			Self::ExportDump => "export_dump",
			Self::OpenExternal => "open_external",
			Self::OpenDefault => "open_default",
			Self::CopyHexAscii => "copy_hex_ascii",
			Self::Overwrite => "overwrite",
			Self::WordWrap => "word_wrap",
			Self::AutoFormat => "auto_format",
			Self::SortKeys => "sort_keys",
			Self::AutoSwitch => "auto_switch",
			Self::Focus => "focus",
			Self::ModeText => "mode.text",
			Self::ModeRtl => "mode.rtl",
			Self::ModeBinary => "mode.binary",
			Self::ModeImage => "mode.image",
			Self::ModeJson => "mode.json",
			Self::ModeXml => "mode.xml",
			Self::ModeSvg => "mode.svg",
			Self::ModeEvaluation => "mode.evaluation",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Apply => stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_apply"),
			Self::Discard => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_discard_edits")
			},
			Self::SetNull => stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_set_as_null"),
			Self::Import => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_import_from_file")
			},
			Self::ImportReference => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_save_file_reference")
			},
			Self::Export => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_export_to_file")
			},
			Self::ExportDump => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_export_hex_dump")
			},
			Self::OpenExternal => stencil_i18n::tr!(
				"files_carly.keymap_sqlite_cell.edit_cell_open_in_external_application"
			),
			Self::OpenDefault => stencil_i18n::tr!(
				"files_carly.keymap_sqlite_cell.edit_cell_open_in_default_application_or_browser"
			),
			Self::CopyHexAscii => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_copy_hex_and_ascii")
			},
			Self::Overwrite => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_overwrite_mode")
			},
			Self::WordWrap => stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_word_wrap"),
			Self::AutoFormat => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_auto_format")
			},
			Self::SortKeys => stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_sort_keys"),
			Self::AutoSwitch => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_auto_switch_mode")
			},
			Self::Focus => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_focus_the_editor")
			},
			Self::ModeText => stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_text_mode"),
			Self::ModeRtl => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_rtl_text_mode")
			},
			Self::ModeBinary => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_binary_mode")
			},
			Self::ModeImage => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_image_mode")
			},
			Self::ModeJson => stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_json_mode"),
			Self::ModeXml => stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_xml_mode"),
			Self::ModeSvg => stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_svg_mode"),
			Self::ModeEvaluation => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_cell.edit_cell_evaluation_mode")
			},
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[
	("apple:cmd+enter", Key::Apply),
	("pc:ctrl+enter", Key::Apply),
	("escape", Key::Discard),
	("apple:shift+cmd+c", Key::CopyHexAscii),
	("pc:ctrl+shift+c", Key::CopyHexAscii),
];
