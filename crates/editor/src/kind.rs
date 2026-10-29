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
	/// A 3D model: OBJ, PLY, VRML97, X3D Classic, STL, glTF, FBX, USD,
	/// USDZ or 3DS, plain or gzip-compressed.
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
	/// Delimited text (CSV) as a table: the host's own view, which a file
	/// block's mode control offers when the host says it has one
	/// ([`crate::FileView::set_table`]) but never shows itself (Tern puts a
	/// SQLite block in its place).
	Table,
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
/// The gzip signature.
const GZIP: &[u8] = b"\x1f\x8b";
/// The ZIP local file header signature (USDZ packages).
const ZIP: &[u8] = b"PK\x03\x04";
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
		if model_content(path, head) {
			return Self::Model;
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
			// compiler's object file (COFF); a PLY, VRML, USD … file
			// without its header ([`model_content`]) is not a model. OBJ
			// has no header.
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

/// Whether the file at `path` starting with `head` is a model by its content.
///
/// Signatures that prove a model whatever the name: PLY, VRML and X3D
/// headers, GLB, binary and ASCII FBX, USD (`#usda`, `PXR-USDC`) and USDZ
/// packages. Weaker ones count only under a model's name: a JSON object
/// naming `"asset"` (glTF), `solid … facet` (ASCII STL) and a 3DS main
/// chunk. Then formats whose signature may not be in the head: binary STL
/// has none, a glTF's `"asset"` may follow kilobytes of other members, a
/// USDZ's first entry may not be its layer, an ASCII FBX may lack its
/// comment line. OBJ has no signature.
fn model_content(path: &Path, head: &[u8]) -> bool {
	use stencil_mesh::Format;
	let named = model_name(path);
	let signed = match Format::sniff(head) {
		Some(Format::Gltf) => head.starts_with(b"glTF") || named,
		Some(Format::Stl | Format::ThreeDs) => named,
		Some(_) => true,
		None => false,
	};
	if signed {
		return true;
	}
	let binary = memchr_nul(&head[..head.len().min(SNIFF_LEN)]);
	let text = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
	match extension(path).as_deref() {
		Some("stl") => binary,
		Some("gltf") => !binary && text.trim_ascii_start().starts_with(b"{"),
		Some("usdz") => head.starts_with(ZIP),
		Some("3ds") => head.starts_with(b"MM"),
		Some("fbx") => !binary && text.array_windows().any(|w| w == b"FBXHeaderExtension"),
		_ => false,
	}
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
	fn every_new_model_format_routes_by_name_and_content() {
		let sniff = |name: &str, head: &[u8]| Kind::sniff(Path::new(name), head);
		for name in [
			"part.stl",
			"PART.STL",
			"duck.gltf",
			"duck.glb",
			"rig.fbx",
			"Rig.FBX",
			"stage.usd",
			"stage.usda",
			"stage.usdc",
			"toy.usdz",
			"ship.3ds",
			"part.stl.gz",
			"duck.GLTF.GZ",
			"stage.usdc.gz",
			"ship.3ds.gz",
		] {
			assert_eq!(Kind::guess(Path::new(name)), Kind::Model, "{name}");
		}
		// Binary encodings, with and without a signature.
		let mut stl = vec![b' '; 80];
		stl.extend(1u32.to_le_bytes());
		stl.extend([0; 50]);
		assert_eq!(sniff("part.stl", &stl), Kind::Model, "binary STL has no signature");
		assert_eq!(sniff("part.bin", &stl), Kind::Hex);
		let glb = b"glTF\x02\0\0\0\x40\0\0\0";
		assert_eq!(sniff("duck.glb", glb), Kind::Model);
		assert_eq!(sniff("duck.bin", glb), Kind::Model, "GLB proves itself");
		let fbx = b"Kaydara FBX Binary  \0\x1a\0\xe8\x1c\0\0";
		assert_eq!(sniff("rig.fbx", fbx), Kind::Model);
		assert_eq!(sniff("rig.dat", fbx), Kind::Model);
		let usdc = b"PXR-USDC\0\x08\0\0\0\0\0\0";
		assert_eq!(sniff("stage.usd", usdc), Kind::Model);
		assert_eq!(sniff("stage.usdc", usdc), Kind::Model);
		// A local file header: signature, 22 bytes of version … sizes
		// (stored, so NULs), then the name's length.
		let mut usdz = b"PK\x03\x04".to_vec();
		usdz.extend([0; 22]);
		usdz.extend(8u16.to_le_bytes());
		usdz.extend([0, 0]);
		usdz.extend(b"toy.usdc");
		assert_eq!(sniff("toy.usdz", &usdz), Kind::Model);
		let mut zip = usdz[..26].to_vec();
		zip.extend(9u16.to_le_bytes());
		zip.extend([0, 0]);
		zip.extend(b"image.png");
		assert_eq!(sniff("toy.usdz", &zip), Kind::Model, "a USDZ named so");
		assert_eq!(sniff("photos.zip", &zip), Kind::Hex);
		let tds = b"MM\x20\0\0\0\x02\0\x0a\0\0\0\x03\0\0\0";
		assert_eq!(sniff("ship.3ds", tds), Kind::Model);
		assert_eq!(sniff("ship.bin", tds), Kind::Hex, "a 3DS chunk is too weak alone");
		// Text encodings.
		let ascii = b"solid cube\n facet normal 0 0 1\n  outer loop\n";
		assert_eq!(sniff("part.stl", ascii), Kind::Model);
		assert_eq!(sniff("notes.txt", ascii), Kind::Code, "too weak alone");
		let gltf = b"{\"asset\":{\"version\":\"2.0\"},\"meshes\":[]}";
		assert_eq!(sniff("duck.gltf", gltf), Kind::Model);
		assert_eq!(sniff("config.json", gltf), Kind::Code, "JSON naming an asset is not glTF");
		let late = b"{\n  \"accessors\": [\n";
		assert_eq!(sniff("duck.gltf", late), Kind::Model, "the asset may come later");
		let usda = b"#usda 1.0\n(\n    upAxis = \"Y\"\n)\n";
		assert_eq!(sniff("stage.usda", usda), Kind::Model);
		assert_eq!(sniff("stage.usd", usda), Kind::Model);
		assert_eq!(sniff("stage.txt", usda), Kind::Model);
		let fbx = b"; FBX 7.4.0 project file\nFBXHeaderExtension:  {\n";
		assert_eq!(sniff("rig.fbx", fbx), Kind::Model);
		assert_eq!(sniff("rig.fbx", b"FBXHeaderExtension:  {\n"), Kind::Model);
		// Named so, holding something else.
		assert_eq!(sniff("stage.usd", b"not a stage at all\n"), Kind::Code);
		assert_eq!(sniff("stage.usd", b"\x01\x02\0garbage"), Kind::Hex);
		assert_eq!(sniff("duck.glb", b"\x01\x02\0garbage"), Kind::Hex);
		assert_eq!(sniff("part.stl", b"hello\n"), Kind::Code);
		assert_eq!(sniff("duck.gltf", b"# not json\n"), Kind::Code);
		assert_eq!(sniff("rig.fbx", b"just text\n"), Kind::Code);
		// Compressed.
		let gz = b"\x1f\x8b\x08\0\0\0\0\0\0\x03";
		assert_eq!(sniff("part.stl.gz", gz), Kind::Model);
		assert_eq!(sniff("stage.usda.gz", gz), Kind::Model);
	}

	#[test]
	fn nul_past_the_sniff_window_is_text() {
		let mut text = vec![b'a'; SNIFF_LEN];
		text.push(0);
		assert_eq!(Kind::sniff(Path::new("log.txt"), &text), Kind::Code);
	}
}
