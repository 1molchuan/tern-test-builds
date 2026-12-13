//! File views on `stencil-ui`, built on `stencil-code`'s code view: the file
//! view that hosts them, the hex view, the image and 3D model views, the
//! editorial Markdown editor, the Word document view, the compare view and
//! the phone's CSV table.

pub mod archive_view;
pub mod av;
pub mod compare;
pub mod data;
pub mod diagram_file;
pub mod doc_import;
pub mod docx;
pub mod epub;
pub mod facts;
mod facts_audio;
mod facts_calendar_contact;
mod facts_crypto_plist;
mod facts_exec;
mod facts_lnk;
mod facts_midi;
mod facts_ml;
mod facts_openpgp;
mod facts_torrent;
mod facts_video;
pub mod file;
pub mod font_file;
pub mod hex;
mod host;
mod i18n;
pub mod mail;
pub mod markdown;
pub mod markup;
mod markup_adoc;
mod markup_man;
mod markup_mediawiki;
mod markup_org_rst;
pub mod media;
pub mod odt;
pub mod pdf;
mod pictures;
pub mod rtf;
pub mod slides;
mod sniff;
pub mod table;
mod touch_git;

pub use archive_view::ArchiveView;
pub use av::{AudioView, VideoView};
pub use diagram_file::DiagramFileView;
pub use docx::DocxView;
pub use file::{
	Bar, Failure, FailureKind, FileView, Load, LspChip, LspChipTone, Position, Prefs, SaveFailed,
	Status, human_size,
};
pub use font_file::FontView;
pub use hex::{ByteSource, DiskBytes, HexView};
pub use host::{
	AudioMut, ContextCommand, Crumb, EditorHost, EditorMut, FileAction, GitOp, HexMut, ImageMut,
	MediaMut, MenuEntry, PdfMut, SaveRequest, SlidesMut, VideoMut, apply_edit, context_command,
	encoding_entries, file_code, line_ending_entries,
};
pub use markup::MarkupView;
pub use media::{
	ImageFacts, ImageView, Media, MediaFacts, MediaView, ModelDetails, ModelFacts, ModelMaterial,
	ModelView, Zoom,
};
pub use pdf::{PdfFacts, PdfView, PdfZoom};
pub use slides::SlidesView;
pub use sniff::{MAGIC_RULES, MagicRule, SNIFF_LEN, sniff};
use stencil_ui::{Sheet, sheet};

/// The views' stylesheets in cascade order, the code view's last; hosts add
/// them after kit's (Tern: after its own).
pub const SHEETS: &[Sheet] = &[
	sheet!("file.css", "../styles/file.css"),
	sheet!("media.css", "../styles/media.css"),
	sheet!("mdedit.css", "../styles/mdedit.css"),
	sheet!("pdf.css", "../styles/pdf.css"),
	sheet!("slides.css", "../styles/slides.css"),
	sheet!("archive.css", "../styles/archive.css"),
	sheet!("font.css", "../styles/font.css"),
	sheet!("av.css", "../styles/av.css"),
	sheet!("data.css", "../styles/data.css"),
	sheet!("data-form.css", "../styles/data-form.css"),
	sheet!("data-just.css", "../styles/data-just.css"),
	sheet!("data-rules.css", "../styles/data-rules.css"),
	sheet!("data-workflow.css", "../styles/data-workflow.css"),
	stencil_code::SHEET,
];
