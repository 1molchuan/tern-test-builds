//! What a file block shows: its [`Kind`] (from the extension, then from the
//! first bytes) and the [`Mode`]s it can be viewed in.
//!
//! The extension gives a first guess before any byte arrives, so the block
//! can mount the right view and skeleton at once; [`Kind::sniff`] settles it
//! from the content (magic numbers and git's binary heuristic: a NUL in the
//! first 8,000 bytes), which wins where they disagree — a `.txt` holding a
//! PNG is an image, a `.rs` full of NULs is hex.

use std::path::Path;

/// How many leading bytes [`Kind::sniff`] looks at (git's heuristic).
pub const SNIFF_LEN: usize = 8_000;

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
	/// A 3D model: OBJ, PLY, VRML97 or X3D Classic, plain or
	/// gzip-compressed.
	Model,
	/// Binary content: the read-only hex view.
	Hex,
	/// PDF, video or audio: the platform web view plays it.
	External,
	/// A format no view here reads (HEIC, AVIF, TIFF, …): a metadata card.
	Unsupported,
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
const MODEL: &[&str] = &["obj", "ply", "wrl", "vrml", "wrz", "x3dv", "x3dvz"];
/// Model formats the viewer also reads gzip-compressed, named with a
/// trailing `.gz` (`scan.ply.gz`).
const MODEL_GZ: &[&str] = &["obj", "ply", "wrl", "vrml", "x3dv"];
/// The gzip signature.
const GZIP: &[u8] = b"\x1f\x8b";
/// Formats the platform web view reads or plays.
const EXTERNAL: &[&str] =
	&["pdf", "mp4", "m4v", "mov", "webm", "mp3", "m4a", "wav", "aac", "flac", "ogg", "oga", "opus"];
/// Known binary formats no view here reads.
const UNSUPPORTED: &[&str] = &[
	"heic", "heif", "avif", "tif", "tiff", "bmp", "ico", "icns", "psd", "raw", "cr2", "nef", "dng",
	"mkv", "avi", "wmv",
];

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
		} else if EXTERNAL.contains(&ext) {
			Self::External
		} else if UNSUPPORTED.contains(&ext) {
			Self::Unsupported
		} else {
			Self::Code
		}
	}

	/// The kind of the file at `path` whose first bytes are `head` (at most
	/// [`SNIFF_LEN`] are read): magic numbers first, then the extension for
	/// text, and hex for anything else binary.
	pub fn sniff(path: &Path, head: &[u8]) -> Self {
		if let Some(kind) = magic(head) {
			return kind;
		}
		// A compressed model (`scene.wrl.gz`, `.wrz`): the viewer inflates
		// it and tells what is inside. Other gzip files stay binary.
		if head.starts_with(GZIP) && model_name(path) {
			return Self::Model;
		}
		let guess = Self::guess(path);
		let binary = memchr_nul(&head[..head.len().min(SNIFF_LEN)]);
		match guess {
			// An SVG is text; a `.svg` with NULs is not one.
			Self::Code | Self::Markdown | Self::Vector if binary => Self::Hex,
			Self::Code | Self::Markdown | Self::Vector => guess,
			// A known binary extension without its magic: trust the
			// extension for external and unsupported formats (containers
			// with many signatures), but an "image" that is text is text.
			Self::Image if !binary => Self::Code,
			Self::Image => Self::Hex,
			// An `.obj` with NULs (and no gzip signature, above) is a
			// compiler's object file (COFF); a PLY or VRML file without its
			// header (the magic above) is not a model. OBJ has no header.
			Self::Model if binary => Self::Hex,
			Self::Model if extension(path).as_deref() != Some("obj") => Self::Code,
			Self::Model => guess,
			Self::External | Self::Unsupported | Self::Hex => guess,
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
	pub const fn label(self) -> &'static str {
		match self {
			Self::Code => "Text",
			Self::Markdown => "Markdown",
			Self::Image => "Image",
			Self::Vector => "SVG",
			Self::Model => "3D model",
			Self::Hex => "Binary",
			Self::External => "Media",
			Self::Unsupported => "File",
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
			Self::Hex | Self::External | Self::Unsupported => Icon::File,
		}
	}
}

/// The kind a content signature names, if any.
fn magic(head: &[u8]) -> Option<Kind> {
	const SIGS: &[(&[u8], Kind)] = &[
		(b"\x89PNG\r\n\x1a\n", Kind::Image),
		(b"\xff\xd8\xff", Kind::Image),
		(b"GIF87a", Kind::Image),
		(b"GIF89a", Kind::Image),
		(b"%PDF-", Kind::External),
		(b"II*\0", Kind::Unsupported),
		(b"MM\0*", Kind::Unsupported),
		(b"BM", Kind::Unsupported),
	];
	for (sig, kind) in SIGS {
		// "BM" is too short to trust alone: only with a NUL nearby.
		if head.starts_with(sig) && (*sig != b"BM" || memchr_nul(&head[..head.len().min(64)])) {
			return Some(*kind);
		}
	}
	// PLY and VRML headers (OBJ has none).
	if stencil_mesh::Format::sniff(head).is_some() {
		return Some(Kind::Model);
	}
	if head.len() >= 12 && &head[..4] == b"RIFF" {
		return match &head[8..12] {
			b"WEBP" => Some(Kind::Image),
			b"WAVE" => Some(Kind::External),
			_ => None,
		};
	}
	if head.len() >= 12 && &head[4..8] == b"ftyp" {
		// ISO media: HEIC/AVIF stills vs MP4/MOV/M4A.
		return match &head[8..12] {
			b"heic" | b"heix" | b"mif1" | b"msf1" | b"avif" | b"avis" => Some(Kind::Unsupported),
			_ => Some(Kind::External),
		};
	}
	None
}

/// Whether `bytes` holds a NUL.
fn memchr_nul(bytes: &[u8]) -> bool {
	bytes.contains(&0)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn content_beats_extension() {
		let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
		assert_eq!(Kind::sniff(Path::new("notes.txt"), png), Kind::Image);
		assert_eq!(Kind::sniff(Path::new("lib.rs"), b"fn main() {}\n"), Kind::Code);
		assert_eq!(Kind::sniff(Path::new("lib.rs"), b"fn\0main"), Kind::Hex);
		assert_eq!(Kind::sniff(Path::new("a.png"), b"not really a png\n"), Kind::Code);
		assert_eq!(Kind::sniff(Path::new("README"), b"# Title\n"), Kind::Code);
		assert_eq!(Kind::sniff(Path::new("README.md"), b"# Title\n"), Kind::Markdown);
		assert_eq!(Kind::sniff(Path::new("x.svg"), b"<svg/>"), Kind::Vector);
		assert_eq!(Kind::sniff(Path::new("clip"), b"\0\0\0\x18ftypmp42"), Kind::External);
		assert_eq!(Kind::sniff(Path::new("p.heic"), b"\0\0\0\x18ftypheic"), Kind::Unsupported);
	}

	#[test]
	fn models_by_content() {
		let ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 1\n\0\0";
		assert_eq!(Kind::sniff(Path::new("cloud.txt"), ply), Kind::Model);
		assert_eq!(Kind::sniff(Path::new("scan.ply"), ply), Kind::Model);
		assert_eq!(Kind::sniff(Path::new("house.obj"), b"v 0 0 0\nv 1 0 0\n"), Kind::Model);
		let coff = b"\x64\x86\x03\0\0\0\0\0.text\0\0\0";
		assert_eq!(Kind::sniff(Path::new("main.obj"), coff), Kind::Hex);
		assert_eq!(Kind::sniff(Path::new("notes.ply"), b"not a model\n"), Kind::Code);
		assert_eq!(Kind::sniff(Path::new("blob.ply"), b"\0\x01\x02"), Kind::Hex);
		assert_eq!(Kind::guess(Path::new("HOUSE.OBJ")), Kind::Model);
		let wrl = b"#VRML V2.0 utf8\nShape { geometry Box {} }\n";
		assert_eq!(Kind::sniff(Path::new("scene.wrl"), wrl), Kind::Model);
		assert_eq!(Kind::sniff(Path::new("scene.txt"), wrl), Kind::Model);
		assert_eq!(Kind::guess(Path::new("world.vrml")), Kind::Model);
		assert_eq!(Kind::sniff(Path::new("scene.wrl"), b"Shape {}\n"), Kind::Code);
		assert_eq!(Kind::modes(Kind::Model, false), &[Mode::Model, Mode::Text, Mode::Hex]);
		assert_eq!(Mode::parse(Mode::Model.name()), Some(Mode::Model));
	}

	#[test]
	fn compressed_models_by_name_and_signature() {
		let gz = b"\x1f\x8b\x08\0\0\0\0\0\0\x03";
		for name in ["scene.wrl.gz", "scene.wrz", "SCAN.PLY.GZ", "house.obj.gz", "world.x3dvz"] {
			assert_eq!(Kind::guess(Path::new(name)), Kind::Model, "{name}");
			assert_eq!(Kind::sniff(Path::new(name), gz), Kind::Model, "{name}");
		}
		// A gzipped `.wrl` is a compressed model too.
		assert_eq!(Kind::sniff(Path::new("scene.wrl"), gz), Kind::Model);
		assert_eq!(Kind::guess(Path::new("world.x3dv")), Kind::Model);
		// Unrelated gzip stays binary; a bare `.gz` names no model.
		assert_eq!(Kind::sniff(Path::new("logs.tar.gz"), gz), Kind::Hex);
		assert_eq!(Kind::sniff(Path::new("notes.gz"), gz), Kind::Hex);
		assert_eq!(Kind::guess(Path::new("archive.gz")), Kind::Code);
		// A `.wrz` holding plain VRML is still one.
		let wrl = b"#VRML V2.0 utf8\nGroup {}\n";
		assert_eq!(Kind::sniff(Path::new("scene.wrz"), wrl), Kind::Model);
	}

	#[test]
	fn nul_past_the_sniff_window_is_text() {
		let mut text = vec![b'a'; SNIFF_LEN];
		text.push(0);
		assert_eq!(Kind::sniff(Path::new("log.txt"), &text), Kind::Code);
	}
}
