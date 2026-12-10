//! What a file's first bytes say it is: [`sniff`] settles the [`Kind`] the
//! extension guessed ([`Kind::guess`]) from the content (magic numbers, 3D
//! model signatures and git's binary heuristic: a NUL in the first 8,000
//! bytes), which wins where they disagree — a `.txt` holding a PNG is an
//! image, a `.rs` full of NULs is hex.

use std::path::Path;

use stencil_code::Kind;

/// How many leading bytes [`sniff`] looks at (git's heuristic).
pub const SNIFF_LEN: usize = 8_000;

/// The gzip signature.
const GZIP: &[u8] = b"\x1f\x8b";
/// The ZIP local file header signature (USDZ packages, Word documents).
const ZIP: &[u8] = b"PK\x03\x04";

/// A path's extension, lowercased (`None`: none, or not UTF-8).
fn extension(path: &Path) -> Option<String> {
	path.extension()?.to_str().map(str::to_ascii_lowercase)
}

/// Whether `path`'s name says 3D model: a model extension, or one
/// gzip-compressed (`scene.wrl.gz`).
fn model_name(path: &Path) -> bool {
	Kind::guess(path) == Kind::Model
}

/// The kind of the file at `path` whose first bytes are `head` (at most
/// [`SNIFF_LEN`] are read): magic numbers first, then the extension for
/// text, and hex for anything else binary.
pub fn sniff(path: &Path, head: &[u8]) -> Kind {
	if let Some(kind) = magic(path, head) {
		return kind;
	}
	if model_content(path, head) {
		return Kind::Model;
	}
	// A compressed model (`scene.wrl.gz`, `.wrz`): the viewer inflates
	// it and tells what is inside. Other gzip files stay binary.
	if head.starts_with(GZIP) && model_name(path) {
		return Kind::Model;
	}
	let guess = Kind::guess(path);
	let binary = memchr_nul(&head[..head.len().min(SNIFF_LEN)]);
	match guess {
		// An SVG is text; a `.svg` with NULs is not one.
		Kind::Code | Kind::Markdown | Kind::Vector if binary => Kind::Hex,
		Kind::Code | Kind::Markdown | Kind::Vector => guess,
		// A known binary extension without its magic: trust the
		// extension for external and unsupported formats (containers
		// with many signatures), but an "image" that is text is text.
		Kind::Image if !binary => Kind::Code,
		Kind::Image => Kind::Hex,
		// An `.obj` with NULs (and no gzip signature, above) is a
		// compiler's object file (COFF); a PLY, VRML, USD … file
		// without its header ([`model_content`]) is not a model. OBJ
		// has no header.
		Kind::Model if binary => Kind::Hex,
		Kind::Model if extension(path).as_deref() != Some("obj") => Kind::Code,
		Kind::Model => guess,
		// A Word document is a ZIP package; a `.docx` that is not one is
		// text or bytes.
		Kind::Document if head.starts_with(ZIP) => guess,
		Kind::Document if binary => Kind::Hex,
		Kind::Document => Kind::Code,
		// A PDF starts with `%PDF-` (possibly after a short header preamble);
		// a `.pdf` without one is text or bytes.
		Kind::Pdf
			if head[..head.len().min(1024)]
				.windows(5)
				.any(|w| w == b"%PDF-") =>
		{
			Kind::Pdf
		},
		Kind::Pdf if binary => Kind::Hex,
		Kind::Pdf => Kind::Code,
		Kind::Audio if !binary => Kind::Code,
		Kind::Audio => Kind::Audio,
		Kind::Video if !binary => Kind::Code,
		Kind::Video => Kind::Video,
		Kind::External | Kind::Unsupported | Kind::Hex => guess,
	}
}

/// The kind a content signature names, if any.
fn magic(path: &Path, head: &[u8]) -> Option<Kind> {
	const SIGS: &[(&[u8], Kind)] = &[
		(b"\x89PNG\r\n\x1a\n", Kind::Image),
		(b"\xff\xd8\xff", Kind::Image),
		(b"GIF87a", Kind::Image),
		(b"GIF89a", Kind::Image),
		(b"%PDF-", Kind::Pdf),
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
			b"WAVE" => Some(Kind::Audio),
			b"AVI " => Some(Kind::Video),
			_ => None,
		};
	}
	if head.len() >= 12 && &head[4..8] == b"ftyp" {
		// ISO media: HEIC/AVIF stills vs M4A/M4B audio vs MP4/MOV/M4V video.
		let brand = &head[8..12];
		if matches!(brand, b"heic" | b"heix" | b"mif1" | b"msf1" | b"avif" | b"avis") {
			return Some(Kind::Unsupported);
		}
		if matches!(brand, b"M4A " | b"M4B " | b"M4P ") {
			return Some(Kind::Audio);
		}
		if brand.starts_with(b"mp4")
			|| brand.starts_with(b"3gp")
			|| brand.starts_with(b"3g2")
			|| matches!(
				brand,
				b"isom"
					| b"iso2"
					| b"iso3"
					| b"iso4"
					| b"iso5"
					| b"iso6"
					| b"qt  "
					| b"M4V "
					| b"M4VH"
					| b"M4VP"
					| b"av01"
					| b"avc1"
					| b"dash"
					| b"f4v "
			) {
			if matches!(extension(path).as_deref(), Some("m4a" | "m4b" | "aac")) {
				return Some(Kind::Audio);
			}
			return Some(Kind::Video);
		}
		return Some(Kind::External);
	}
	if head.starts_with(b"\x1a\x45\xdf\xa3") {
		return Some(Kind::Video);
	}
	if head.starts_with(b"fLaC") || head.starts_with(b"OggS") {
		return Some(Kind::Audio);
	}
	if head.starts_with(b"ID3")
		&& head.get(3).is_some_and(|&v| matches!(v, 2..=4))
		&& head.get(4).is_some_and(|&r| r != 0xff)
	{
		return Some(Kind::Audio);
	}
	if head.len() >= 12 && &head[..4] == b"FORM" && matches!(&head[8..12], b"AIFF" | b"AIFC") {
		return Some(Kind::Audio);
	}
	if head.len() >= 8 && &head[..4] == b"caff" && head[4] == 0 && head[5] == 1 {
		return Some(Kind::Audio);
	}
	if head.len() >= 4
		&& head[0] == 0xff
		&& matches!(head[1], 0xfb | 0xf3 | 0xf2 | 0xfa)
		&& (head[2] & 0xf0) != 0xf0
		&& (head[2] & 0x0c) != 0x0c
	{
		return Some(Kind::Audio);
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
	use stencil_code::Mode;

	use super::*;

	#[test]
	fn content_beats_extension() {
		let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
		assert_eq!(sniff(Path::new("notes.txt"), png), Kind::Image);
		assert_eq!(sniff(Path::new("lib.rs"), b"fn main() {}\n"), Kind::Code);
		assert_eq!(sniff(Path::new("lib.rs"), b"fn\0main"), Kind::Hex);
		assert_eq!(sniff(Path::new("a.png"), b"not really a png\n"), Kind::Code);
		assert_eq!(sniff(Path::new("README"), b"# Title\n"), Kind::Code);
		assert_eq!(sniff(Path::new("README.md"), b"# Title\n"), Kind::Markdown);
		assert_eq!(sniff(Path::new("x.svg"), b"<svg/>"), Kind::Vector);
		assert_eq!(sniff(Path::new("clip"), b"\0\0\0\x18ftypmp42"), Kind::Video);
		assert_eq!(sniff(Path::new("p.heic"), b"\0\0\0\x18ftypheic"), Kind::Unsupported);
		assert_eq!(sniff(Path::new("doc.pdf"), b"%PDF-1.7\n"), Kind::Pdf);
		assert_eq!(sniff(Path::new("notes.txt"), b"%PDF-1.4\n"), Kind::Pdf);
		assert_eq!(sniff(Path::new("fake.pdf"), b"plain text\n"), Kind::Code);
		assert_eq!(sniff(Path::new("bad.pdf"), b"\0\x01\x02"), Kind::Hex);
	}

	#[test]
	fn models_by_content() {
		let ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 1\n\0\0";
		assert_eq!(sniff(Path::new("cloud.txt"), ply), Kind::Model);
		assert_eq!(sniff(Path::new("scan.ply"), ply), Kind::Model);
		assert_eq!(sniff(Path::new("house.obj"), b"v 0 0 0\nv 1 0 0\n"), Kind::Model);
		let coff = b"\x64\x86\x03\0\0\0\0\0.text\0\0\0";
		assert_eq!(sniff(Path::new("main.obj"), coff), Kind::Hex);
		assert_eq!(sniff(Path::new("notes.ply"), b"not a model\n"), Kind::Code);
		assert_eq!(sniff(Path::new("blob.ply"), b"\0\x01\x02"), Kind::Hex);
		assert_eq!(Kind::guess(Path::new("HOUSE.OBJ")), Kind::Model);
		let wrl = b"#VRML V2.0 utf8\nShape { geometry Box {} }\n";
		assert_eq!(sniff(Path::new("scene.wrl"), wrl), Kind::Model);
		assert_eq!(sniff(Path::new("scene.txt"), wrl), Kind::Model);
		assert_eq!(Kind::guess(Path::new("world.vrml")), Kind::Model);
		assert_eq!(sniff(Path::new("scene.wrl"), b"Shape {}\n"), Kind::Code);
		assert_eq!(Kind::modes(Kind::Model, false), &[Mode::Model, Mode::Text, Mode::Hex]);
		assert_eq!(Mode::parse(Mode::Model.name()), Some(Mode::Model));
	}

	#[test]
	fn compressed_models_by_name_and_signature() {
		let gz = b"\x1f\x8b\x08\0\0\0\0\0\0\x03";
		for name in ["scene.wrl.gz", "scene.wrz", "SCAN.PLY.GZ", "house.obj.gz", "world.x3dvz"] {
			assert_eq!(Kind::guess(Path::new(name)), Kind::Model, "{name}");
			assert_eq!(sniff(Path::new(name), gz), Kind::Model, "{name}");
		}
		// A gzipped `.wrl` is a compressed model too.
		assert_eq!(sniff(Path::new("scene.wrl"), gz), Kind::Model);
		assert_eq!(Kind::guess(Path::new("world.x3dv")), Kind::Model);
		// Unrelated gzip stays binary; a bare `.gz` names no model.
		assert_eq!(sniff(Path::new("logs.tar.gz"), gz), Kind::Hex);
		assert_eq!(sniff(Path::new("notes.gz"), gz), Kind::Hex);
		assert_eq!(Kind::guess(Path::new("archive.gz")), Kind::Code);
		// A `.wrz` holding plain VRML is still one.
		let wrl = b"#VRML V2.0 utf8\nGroup {}\n";
		assert_eq!(sniff(Path::new("scene.wrz"), wrl), Kind::Model);
	}

	#[test]
	fn every_new_model_format_routes_by_name_and_content() {
		let sniff = |name: &str, head: &[u8]| super::sniff(Path::new(name), head);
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
		assert_eq!(sniff("Report.DOCX", &zip), Kind::Document, "a Word package");
		assert_eq!(sniff("notes.docx", b"plain words"), Kind::Code, "a .docx that is text");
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
		assert_eq!(sniff(Path::new("log.txt"), &text), Kind::Code);
	}

	#[test]
	fn audio_and_video_formats_sniff_by_magic() {
		let sniff = |name: &str, head: &[u8]| super::sniff(Path::new(name), head);

		// Audio magic headers -> Kind::Audio.
		assert_eq!(sniff("blob.bin", b"RIFF\x24\0\0\0WAVEfmt "), Kind::Audio);
		assert_eq!(sniff("blob.bin", b"fLaC\0\0\0\x22"), Kind::Audio);
		assert_eq!(sniff("blob.bin", b"OggS\0\x02\0\0"), Kind::Audio);
		assert_eq!(sniff("blob.bin", b"ID3\x03\0\0\0\0\0\x10"), Kind::Audio);
		assert_eq!(sniff("blob.bin", &[0xff, 0xfb, 0x90, 0x00]), Kind::Audio);
		assert_eq!(sniff("blob.bin", &[0xff, 0xf3, 0x48, 0x00]), Kind::Audio);
		assert_eq!(sniff("blob.bin", &[0xff, 0xf2, 0x48, 0x00]), Kind::Audio);
		assert_eq!(sniff("blob.bin", &[0xff, 0xfa, 0x90, 0x00]), Kind::Audio);
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftypM4A \0\0\0\0"), Kind::Audio);
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftypM4B \0\0\0\0"), Kind::Audio);
		assert_eq!(sniff("song.m4a", b"\0\0\0\x18ftypisom\0\0\0\0"), Kind::Audio);
		assert_eq!(sniff("blob.bin", b"FORM\0\0\0\x20AIFFCOMM"), Kind::Audio);
		assert_eq!(sniff("blob.bin", b"caff\0\x01\0\0desc"), Kind::Audio);

		// Video magic headers -> Kind::Video.
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftypmp42\0\0\0\0"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftypisom\0\0\0\0"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftypiso2\0\0\0\0"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftypqt  \0\0\0\0"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftypM4V \0\0\0\0"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftypav01\0\0\0\0"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"\0\0\0\x18ftyp3gp5\0\0\0\0"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"\x1a\x45\xdf\xa3\x93\x42\x82\x84webm"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"\x1a\x45\xdf\xa3\x9f\x42\x82\x88matroska"), Kind::Video);
		assert_eq!(sniff("blob.bin", b"RIFF\x24\0\0\0AVI LIST"), Kind::Video);

		// Plain text must not false-positive as audio or video.
		assert_eq!(sniff("notes.txt", b"caffeine log\n"), Kind::Code);
		assert_eq!(sniff("notes.txt", b"ID3 is a tag format.\n"), Kind::Code);
		assert_eq!(sniff("fake.mp3", b"not an mp3\n"), Kind::Code);
		assert_eq!(sniff("fake.mp4", b"not an mp4\n"), Kind::Code);
	}
}
