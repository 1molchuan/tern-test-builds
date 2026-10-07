//! File views on `stencil-ui`.

pub mod code;
pub mod compare;
mod cursor;
pub mod document;
pub mod file;
pub mod find;
pub mod hex;
mod host;
pub mod keys;
mod kind;
pub mod limits;
pub mod markdown;
pub mod media;
pub mod work;

pub use code::{Anchor, CodeView, Diagnostic, Exit, Facts, Layout, Severity, WrapMode, apply_edit};
pub use document::{Document, FileMeta};
pub use file::{
	Bar, Failure, FailureKind, FileView, Load, Position, Prefs, SaveFailed, Status, human_size,
};
pub use hex::{ByteSource, DiskBytes, HexView};
pub use host::{
	CodeMut, ContextCommand, DocMut, EditorHost, EditorMut, FileAction, HexMut, ImageMut,
	MenuContext, MenuEntry, OpenTarget, SaveRequest, Waker, context_command, encoding_entries,
	line_ending_entries,
};
pub use kind::{Kind, Mode, SNIFF_LEN};
pub use media::{ImageFacts, ImageView, ModelFacts, ModelView, Zoom};

/// The views' stylesheets `(name, css)`, in cascade order; hosts add them
/// after kit's (Tern: after its own).
pub const SHEETS: &[(&str, &str)] = &[
	("file.css", include_str!("../styles/file.css")),
	("media.css", include_str!("../styles/media.css")),
	("mdedit.css", include_str!("../styles/mdedit.css")),
	("editor.css", include_str!("../styles/editor.css")),
];
