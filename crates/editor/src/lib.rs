//! File views on `stencil-ui`.

pub mod code;
pub mod compare;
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

pub use code::{Anchor, CodeView, Exit, Facts, Layout, apply_edit};
pub use document::{Document, FileMeta};
pub use hex::{ByteSource, DiskBytes, HexView};
pub use file::{
	Bar, Failure, FailureKind, FileView, Load, Position, Prefs, SaveFailed, Status, human_size,
};
pub use host::{
	CodeMut, ContextCommand, DocMut, EditorHost, EditorMut, FileAction, HexMut, ImageMut, MenuContext,
	MenuEntry, OpenTarget, context_command, encoding_entries, line_ending_entries,
	SaveRequest, Waker,
};
pub use kind::{Kind, Mode, SNIFF_LEN};
pub use media::{ImageFacts, ImageView, Zoom};

/// The views' stylesheets `(name, css)`, in cascade order; hosts load them
/// after the kit's (Tern: with its own sheets).
pub const SHEETS: &[(&str, &str)] = &[
	("file.css", include_str!("../styles/file.css")),
	("media.css", include_str!("../styles/media.css")),
	("mdedit.css", include_str!("../styles/mdedit.css")),
	("editor.css", include_str!("../styles/editor.css")),
];
