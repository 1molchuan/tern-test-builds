//! File views on `stencil-ui`, built on `stencil-code`'s code view: the file
//! view that hosts them, the hex view, the image and 3D model views, the
//! editorial Markdown editor, the Word document view, the compare view and
//! the phone's CSV table.

pub mod av;
pub mod compare;
pub mod docx;
pub mod file;
pub mod hex;
mod host;
mod i18n;
pub mod markdown;
pub mod media;
pub mod pdf;
mod pictures;
mod sniff;
pub mod table;
mod touch_git;

pub use av::{AudioView, VideoView};
pub use docx::DocxView;
pub use file::{
	Bar, Failure, FailureKind, FileView, Load, Position, Prefs, SaveFailed, Status, human_size,
};
pub use hex::{ByteSource, DiskBytes, HexView};
pub use host::{
	AudioMut, ContextCommand, Crumb, EditorHost, EditorMut, FileAction, HexMut, ImageMut, MediaMut,
	MenuEntry, PdfMut, SaveRequest, VideoMut, apply_edit, context_command, encoding_entries,
	file_code, line_ending_entries,
};
pub use media::{
	ImageFacts, ImageView, Media, MediaFacts, MediaView, ModelDetails, ModelFacts, ModelMaterial,
	ModelView, Zoom,
};
pub use pdf::{PdfFacts, PdfView, PdfZoom};
pub use sniff::{SNIFF_LEN, sniff};
use stencil_ui::{Sheet, sheet};

/// The views' stylesheets in cascade order, the code view's last; hosts add
/// them after kit's (Tern: after its own).
pub const SHEETS: &[Sheet] = &[
	sheet!("file.css", "../styles/file.css"),
	sheet!("media.css", "../styles/media.css"),
	sheet!("mdedit.css", "../styles/mdedit.css"),
	sheet!("pdf.css", "../styles/pdf.css"),
	sheet!("av.css", "../styles/av.css"),
	stencil_code::SHEET,
];
