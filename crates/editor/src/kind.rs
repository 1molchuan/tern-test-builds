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
/// Formats the platform web view reads or plays.
const EXTERNAL: &[&str] = &[
	"pdf", "mp4", "m4v", "mov", "webm", "mp3", "m4a", "wav", "aac", "flac", "ogg", "oga", "opus",
];
/// Known binary formats no view here reads.
const UNSUPPORTED: &[&str] = &[
	"heic", "heif", "avif", "tif", "tiff", "bmp", "ico", "icns", "psd", "raw", "cr2", "nef", "dng",
	"mkv", "avi", "wmv",
];

/// A path's extension, lowercased (`None`: none, or not UTF-8).
fn extension(path: &Path) -> Option<String> {
	path.extension()?.to_str().map(str::to_ascii_lowercase)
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
	fn nul_past_the_sniff_window_is_text() {
		let mut text = vec![b'a'; SNIFF_LEN];
		text.push(0);
		assert_eq!(Kind::sniff(Path::new("log.txt"), &text), Kind::Code);
	}
}
