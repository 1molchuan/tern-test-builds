//! What a file block shows: its [`Kind`] (from the extension, then from the
//! first bytes) and the [`Mode`]s it can be viewed in.
//!
//! The extension gives a first guess before any byte arrives
//! ([`Kind::guess`]), so the block can mount the right view and skeleton at
//! once; the host's content sniffing settles it from the content.

use std::path::Path;

/// What a file is, and so which view shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
	/// Any text: code, config, logs, prose.
	Code,
	/// Markdown (`.md`, `.markdown`, `.mdown`, `.mkd`).
	Markdown,
	/// A raster image stencil-image decodes (PNG, JPEG, GIF, WebP).
	Image,
	/// An SVG drawing.
	Vector,
	/// A 3D model: OBJ, PLY, VRML97, X3D Classic, STL, glTF, FBX, USD,
	/// USDZ or 3DS, plain or gzip-compressed.
	Model,
	/// Binary content: the read-only hex view.
	Hex,
	/// Video or audio: the platform web view plays it.
	External,
	/// A format no view here reads (HEIC, AVIF, TIFF, …): a metadata card.
	Unsupported,
	/// A Word document (`.docx`): its text, tables and pictures, read-only.
	Document,
	/// A PDF document (`.pdf`): rendered natively on the GPU.
	Pdf,
	/// An audio track (MP3, WAV, FLAC, Ogg, Opus, AAC, M4A, AIFF): native
	/// waveform and playback.
	Audio,
	/// A video file (MP4, MOV, `WebM`, MKV, AVI): native GPU playback.
	Video,
}

/// How a file block shows its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
	/// The code view (text, code, Markdown source in a code block).
	Text,
	/// Markdown as an editorial document.
	Rendered,
	/// Markdown or SVG source in the code view.
	Source,
	/// A raster or vector image.
	Image,
	/// A 3D model in the orbiting viewer.
	Model,
	/// Bytes in the hex view.
	Hex,
	/// The platform's own player or reader.
	External,
	/// The metadata card.
	Card,
	/// Delimited text (CSV) as a table: the host's own view, which a file
	/// block's mode control offers when the host says it has one
	/// (by a file editor's table view) but never shows itself (the host
	/// puts a database view in its place).
	Table,
	/// A Word document laid out as formatted text (read-only).
	Document,
	/// A PDF document rendered natively on the GPU.
	Pdf,
	/// An audio file in the native waveform player.
	Audio,
	/// A video file in the native GPU player.
	Video,
}

impl Mode {
	/// The mode's persisted name.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Text => "text",
			Self::Rendered => "rendered",
			Self::Source => "source",
			Self::Image => "image",
			Self::Model => "model",
			Self::Hex => "hex",
			Self::External => "external",
			Self::Card => "card",
			Self::Table => "table",
			Self::Document => "document",
			Self::Pdf => "pdf",
			Self::Audio => "audio",
			Self::Video => "video",
		}
	}

	/// The mode a persisted name names.
	pub fn parse(name: &str) -> Option<Self> {
		Some(match name {
			"text" => Self::Text,
			"rendered" => Self::Rendered,
			"source" => Self::Source,
			"image" => Self::Image,
			"model" => Self::Model,
			"hex" => Self::Hex,
			"external" => Self::External,
			"card" => Self::Card,
			"table" => Self::Table,
			"document" => Self::Document,
			"pdf" => Self::Pdf,
			"audio" => Self::Audio,
			"video" => Self::Video,
			_ => return None,
		})
	}

	/// Whether the mode shows the text in the code view.
	pub const fn is_code(self) -> bool {
		matches!(self, Self::Text | Self::Source)
	}

	/// Whether the mode shows editable text (the code view or rendered
	/// Markdown).
	pub const fn is_text(self) -> bool {
		matches!(self, Self::Text | Self::Source | Self::Rendered)
	}
}

/// Markdown extensions.
const MARKDOWN: &[&str] = &["md", "markdown", "mdown", "mkd", "mkdn", "mdwn"];
/// Raster formats stencil-image decodes.
const IMAGE: &[&str] = &["png", "apng", "jpg", "jpeg", "jpe", "jfif", "gif", "webp"];
/// 3D model formats the model viewer reads (`wrz`, `x3dvz`: gzip-compressed
/// VRML and X3D Classic).
const MODEL: &[&str] = &[
	"obj", "ply", "wrl", "vrml", "wrz", "x3dv", "x3dvz", "stl", "gltf", "glb", "fbx", "usd", "usda",
	"usdc", "usdz", "3ds",
];
/// Model formats the viewer also reads gzip-compressed, named with a
/// trailing `.gz` (`scan.ply.gz`).
const MODEL_GZ: &[&str] = &[
	"obj", "ply", "wrl", "vrml", "x3dv", "stl", "gltf", "glb", "fbx", "usd", "usda", "usdc", "3ds",
];
/// Audio formats the native audio player reads.
const AUDIO: &[&str] =
	&["mp3", "m4a", "wav", "aac", "flac", "ogg", "oga", "opus", "aiff", "aif", "caf"];
/// Video formats the native video player reads.
const VIDEO: &[&str] = &["mp4", "m4v", "mov", "webm", "mkv", "avi"];
/// Formats the platform web view reads or plays.
const EXTERNAL: &[&str] = &["wmv"];
/// Known binary formats no view here reads.
const UNSUPPORTED: &[&str] = &[
	"heic", "heif", "avif", "tif", "tiff", "bmp", "ico", "icns", "psd", "raw", "cr2", "nef", "dng",
];

/// Word-processing documents the document view reads (Office Open XML).
const DOCUMENT: &[&str] = &["docx"];

/// A path's extension, lowercased (`None`: none, or not UTF-8).
fn extension(path: &Path) -> Option<String> {
	path.extension()?.to_str().map(str::to_ascii_lowercase)
}

/// Whether `path`'s name says 3D model: a model extension, or one
/// gzip-compressed (`scene.wrl.gz`).
fn model_name(path: &Path) -> bool {
	let Some(ext) = extension(path) else {
		return false;
	};
	MODEL.contains(&ext.as_str())
		|| (ext == "gz"
			&& path
				.file_stem()
				.map(Path::new)
				.and_then(extension)
				.is_some_and(|inner| MODEL_GZ.contains(&inner.as_str())))
}

impl Kind {
	/// The kind a path's extension suggests, before any byte is read.
	pub fn guess(path: &Path) -> Self {
		let Some(ext) = extension(path) else {
			return Self::Code;
		};
		let ext = ext.as_str();
		if MARKDOWN.contains(&ext) {
			Self::Markdown
		} else if IMAGE.contains(&ext) {
			Self::Image
		} else if ext == "svg" {
			Self::Vector
		} else if model_name(path) {
			Self::Model
		} else if AUDIO.contains(&ext) {
			Self::Audio
		} else if VIDEO.contains(&ext) {
			Self::Video
		} else if EXTERNAL.contains(&ext) {
			Self::External
		} else if UNSUPPORTED.contains(&ext) {
			Self::Unsupported
		} else if ext == "pdf" {
			Self::Pdf
		} else if DOCUMENT.contains(&ext) {
			Self::Document
		} else {
			Self::Code
		}
	}

	/// The modes the kind can be viewed in, the default first (`rendered`:
	/// Markdown opens rendered).
	pub const fn modes(self, rendered: bool) -> &'static [Mode] {
		match self {
			Self::Code => &[Mode::Text, Mode::Hex],
			Self::Markdown if rendered => &[Mode::Rendered, Mode::Source, Mode::Hex],
			Self::Markdown => &[Mode::Source, Mode::Rendered, Mode::Hex],
			Self::Image => &[Mode::Image, Mode::Hex],
			Self::Vector => &[Mode::Image, Mode::Source, Mode::Hex],
			Self::Model => &[Mode::Model, Mode::Text, Mode::Hex],
			Self::Hex => &[Mode::Hex, Mode::Text],
			Self::External => &[Mode::External, Mode::Hex],
			Self::Unsupported => &[Mode::Card, Mode::Hex],
			Self::Document => &[Mode::Document, Mode::Hex],
			Self::Pdf => &[Mode::Pdf, Mode::Hex],
			Self::Audio => &[Mode::Audio, Mode::Hex],
			Self::Video => &[Mode::Video, Mode::Hex],
		}
	}

	/// The mode a block of this kind opens in.
	pub const fn default_mode(self, rendered: bool) -> Mode {
		self.modes(rendered)[0]
	}

	/// Whether its content is text the hub keeps a buffer for (as opposed
	/// to bytes fetched on demand).
	pub const fn is_text(self) -> bool {
		matches!(self, Self::Code | Self::Markdown | Self::Vector)
	}

	/// The kind's name in status facts and accessible labels.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Code => stencil_i18n::tr!("kind.code"),
			Self::Markdown => stencil_i18n::tr!("kind.markdown"),
			Self::Image => stencil_i18n::tr!("kind.image"),
			Self::Vector => stencil_i18n::tr!("kind.vector"),
			Self::Model => stencil_i18n::tr!("kind.model"),
			Self::Hex => stencil_i18n::tr!("kind.hex"),
			Self::External => stencil_i18n::tr!("kind.external"),
			Self::Unsupported => stencil_i18n::tr!("kind.unsupported"),
			Self::Document => stencil_i18n::tr!("kind.document"),
			Self::Pdf => stencil_i18n::tr!("kind.pdf"),
			Self::Audio => stencil_i18n::tr!("kind.audio"),
			Self::Video => stencil_i18n::tr!("kind.video"),
		}
	}

	/// The icon naming the kind (headers, tabs, rows).
	pub const fn icon(self) -> stencil_icons::Icon {
		use stencil_icons::Icon;
		match self {
			Self::Code => Icon::FileCode,
			Self::Markdown => Icon::Markdown,
			Self::Image | Self::Vector => Icon::FileImage,
			Self::Model => Icon::Cube,
			Self::Document | Self::Pdf => Icon::Doc,
			Self::Audio | Self::Video | Self::Hex | Self::External | Self::Unsupported => Icon::File,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_guess_models() {
		assert_eq!(Kind::guess(Path::new("HOUSE.OBJ")), Kind::Model);
		assert_eq!(Kind::guess(Path::new("world.vrml")), Kind::Model);
		assert_eq!(Kind::guess(Path::new("scene.wrl.gz")), Kind::Model);
		assert_eq!(Kind::guess(Path::new("archive.gz")), Kind::Code);
		assert_eq!(Kind::modes(Kind::Model, false), &[Mode::Model, Mode::Text, Mode::Hex]);
		assert_eq!(Mode::parse(Mode::Model.name()), Some(Mode::Model));
	}
}
