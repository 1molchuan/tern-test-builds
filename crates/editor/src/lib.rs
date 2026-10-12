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
	CodeMut, ContextCommand, Crumb, DocMut, EditorHost, EditorMut, FileAction, HexMut, ImageMut,
	MediaMut, MenuContext, MenuEntry, OpenTarget, SaveRequest, Waker, context_command,
	encoding_entries, line_ending_entries,
};
pub use kind::{Kind, Mode, SNIFF_LEN};
pub use media::{ImageFacts, ImageView, Media, MediaFacts, MediaView, ModelFacts, ModelView, Zoom};
use stencil_ui::{Sheet, sheet};

/// The views' stylesheets in cascade order; hosts add them after kit's
/// (Tern: after its own).
pub const SHEETS: &[Sheet] = &[
	sheet!("file.css", "../styles/file.css"),
	sheet!("media.css", "../styles/media.css"),
	sheet!("mdedit.css", "../styles/mdedit.css"),
	sheet!("editor.css", "../styles/editor.css"),
];
