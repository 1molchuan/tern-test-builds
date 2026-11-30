//! 3D models without a UI: OBJ (with MTL materials), PLY, VRML97/X3D
//! Classic, STL, glTF 2.0 (`.gltf`, `.glb`), FBX, USD (`.usda`, `.usdc`,
//! `.usdz`) and 3DS parsing into triangles, lines and points over shared
//! vertex arrays, and the [`Orbit`] camera that frames them.
//!
//! Tern's file viewer and the markdown model fences parse with [`parse`]; a
//! fence still streaming passes [`Input::Partial`] so the unfinished last
//! line or record is ignored and the model grows as the reply arrives.
//! Parsing is lenient: unknown statements, malformed lines and faces naming
//! missing vertices are skipped and counted in [`Stats::skipped`]; an
//! [`Error`] means nothing could be read at all. The file viewer unwraps
//! gzip-compressed files (`.wrl.gz`, `.wrz`, `.ply.gz`) with [`inflate`]
//! first, and hands the files a model names beside itself (glTF buffers, USD
//! layers) in [`Files`], parsing again when [`Mesh::requires`] lists more.
//! ```
//! use stencil_mesh::{Files, Format, Input, Orbit, Primitive, parse};
//!
//! let obj = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3 4\n";
//! let mesh = parse(Format::Obj, obj, Input::Complete, &Files::default()).unwrap();
//! assert_eq!(mesh.stats.triangles, 2);
//! assert_eq!(mesh.parts[0].primitive, Primitive::Triangles);
//!
//! let mut orbit = Orbit::new();
//! orbit.frame(mesh.bounds().unwrap(), mesh.viewpoint.as_ref());
//! let matrices = orbit.matrices(16.0 / 9.0);
//! assert!(matrices.clip.is_finite());
//! ```

mod fbx;
mod gltf;
mod gzip;
mod i18n;
mod mesh;
mod obj;
pub mod orbit;
mod ply;
mod polygon;
mod stl;
mod tds;
mod usd;
mod usdz;
pub mod vrml;
pub mod zip;

pub use gzip::{MAX_INFLATED, inflate};
pub use mesh::{
	AlphaMode, Background, Blend, Bounds, Channel, Environment, Face, Files, Fog, FontFamily,
	FontQuery, FontSource, Inline, Light, LightKind, Lighting, Lookup, Map, MapSource, Material,
	Mesh, Navigation, Part, Pbr, Pixels, Primitive, Resource, RigNode, Slot, Stats, Unsupported,
	Viewpoint, WorldInfo, Wrap, resolve,
};
pub use orbit::{Matrices, Orbit};

/// A 3D model file format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
	/// Wavefront OBJ text, materials in MTL libraries or inline `newmtl`
	/// blocks.
	Obj,
	/// Stanford PLY, ASCII or binary.
	Ply,
	/// VRML97 (VRML 2.0) UTF-8 text, or X3D's ClassicVRML encoding of the
	/// same nodes: a scene graph of shapes, primitives and indexed sets under
	/// transforms.
	Vrml,
	/// STL (stereolithography), ASCII or binary.
	Stl,
	/// glTF 2.0: `.gltf` JSON or the `.glb` binary container.
	Gltf,
	/// Autodesk FBX, binary or ASCII.
	Fbx,
	/// Pixar USD layers: `.usda` text or `.usdc` crate binary (`.usd` either).
	Usd,
	/// A USDZ package: an uncompressed ZIP of USD layers and textures.
	Usdz,
	/// Autodesk 3D Studio `.3ds` chunks.
	ThreeDs,
}

impl Format {
	/// The format a fence language or file extension names ("obj", "ply",
	/// "wrl", "vrml", "x3dv", "stl", "gltf", "glb", "fbx", "usd", "usda",
	/// "usdc", "usdz", "3ds"; ASCII case-insensitive); markdown fences and
	/// the file viewer pick the parser with it.
	pub fn from_name(name: &str) -> Option<Self> {
		const NAMES: [(&str, Format); 14] = [
			("obj", Format::Obj),
			("ply", Format::Ply),
			("wrl", Format::Vrml),
			("vrml", Format::Vrml),
			("x3dv", Format::Vrml),
			("stl", Format::Stl),
			("gltf", Format::Gltf),
			("glb", Format::Gltf),
			("fbx", Format::Fbx),
			("usd", Format::Usd),
			("usda", Format::Usd),
			("usdc", Format::Usd),
			("usdz", Format::Usdz),
			("3ds", Format::ThreeDs),
		];
		NAMES
			.iter()
			.find(|(n, _)| n.eq_ignore_ascii_case(name))
			.map(|&(_, format)| format)
	}

	/// The format first bytes prove: `ply` then `\n` or `\r\n` → Ply; a
	/// `#VRML V2.0` or `#X3D V3.x`/`V4.x` (ClassicVRML) header line → Vrml
	/// (`#VRML V1.0` too, which [`parse`] then rejects as
	/// [`Error::Unsupported`]). OBJ has no signature:
	/// None. The file viewer uses it for files whose extension says nothing.
	///
	/// The newer formats: `glTF` + version 2 (GLB) or a JSON object whose
	/// head names `"asset"` → Gltf; `Kaydara FBX Binary` or a `; FBX` comment
	/// line → Fbx; `PXR-USDC` or `#usda` → Usd; a ZIP whose first entry is a
	/// `.usd`/`.usda`/`.usdc` layer → Usdz; a `0x4D4D` main chunk opening
	/// with a version or editor chunk → `ThreeDs`; `solid` followed by a
	/// `facet` → Stl (binary STL has no signature).
	pub fn sniff(head: &[u8]) -> Option<Self> {
		let text = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
		let within = |needle: &[u8]| text.windows(needle.len()).any(|w| w == needle);
		if head.starts_with(b"ply\n") || head.starts_with(b"ply\r\n") {
			Some(Self::Ply)
		} else if vrml::header(head).is_some() {
			Some(Self::Vrml)
		} else if (head.starts_with(b"glTF") && head.get(4..8) == Some(&2u32.to_le_bytes()[..]))
			|| (text.trim_ascii_start().starts_with(b"{") && within(b"\"asset\""))
		{
			Some(Self::Gltf)
		} else if head.starts_with(b"Kaydara FBX Binary  \0") || text.starts_with(b"; FBX ") {
			Some(Self::Fbx)
		} else if head.starts_with(b"PXR-USDC") || text.starts_with(b"#usda ") {
			Some(Self::Usd)
		} else if head.starts_with(b"PK\x03\x04") && usdz_first_entry_is_layer(head) {
			Some(Self::Usdz)
		} else if head.starts_with(&[0x4d, 0x4d])
			&& matches!(head.get(6..8), Some([0x02, 0x00] | [0x3d, 0x3d]))
		{
			Some(Self::ThreeDs)
		} else if text.trim_ascii_start().starts_with(b"solid") && within(b"facet") {
			Some(Self::Stl)
		} else {
			None
		}
	}

	/// "OBJ" / "PLY" / "VRML" / "STL" / "glTF" / "FBX" / "USD" / "USDZ" /
	/// "3DS": the name the viewer shows for the format.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Obj => "OBJ",
			Self::Ply => "PLY",
			Self::Vrml => "VRML",
			Self::Stl => "STL",
			Self::Gltf => "glTF",
			Self::Fbx => "FBX",
			Self::Usd => "USD",
			Self::Usdz => "USDZ",
			Self::ThreeDs => "3DS",
		}
	}
}

/// Whether a ZIP's first local file header (at the start of `head`) names a
/// USD layer, as USDZ requires.
fn usdz_first_entry_is_layer(head: &[u8]) -> bool {
	let Some(len) = head
		.get(26..)
		.and_then(<[u8]>::first_chunk)
		.map(|&b| usize::from(u16::from_le_bytes(b)))
	else {
		return false;
	};
	let Some(name) = head.get(30..30 + len) else {
		return false;
	};
	let name = name.to_ascii_lowercase();
	[&b".usd"[..], b".usda", b".usdc"]
		.iter()
		.any(|ext| name.ends_with(ext))
}

/// Whether the bytes are the whole file or a prefix still growing (a streamed
/// fence); [`parse`] ignores an unfinished tail of a partial input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
	/// The whole file.
	Complete,
	/// A prefix that may end mid-line or mid-record.
	Partial,
}

/// Why [`parse`] read nothing; the viewer shows the message.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// A complete input without any triangle, line or point.
	#[error("{}", stencil_i18n::tr!("error.the_model_has_no_geometry"))]
	Empty,
	/// The bytes do not start with the PLY signature.
	#[error("{}", stencil_i18n::tr!("error.not_a_ply_file"))]
	NotPly,
	/// The PLY header is malformed or unsupported.
	#[error("{}", stencil_i18n::tr!("error.invalid_ply_header", detail = .0.as_str()))]
	Header(String),
	/// A complete binary file (PLY, STL, FBX, 3DS, glTF) ends before any of
	/// its geometry could be read.
	#[error("{}", stencil_i18n::tr!("error.the_file_ends_early"))]
	Truncated,
	/// A format version this crate does not read (`"VRML 1.0"`).
	#[error("{}", stencil_i18n::tr!("error.is_not_supported", detail = .0.as_str()))]
	Unsupported(String),
	/// Gzip-compressed bytes ([`inflate`]) that are corrupt, end early or
	/// inflate past [`MAX_INFLATED`]: why.
	#[error("{}", stencil_i18n::tr!("error.cannot_decompress_the_model", detail = gzip::detail(.0)))]
	Gzip(&'static str),
	/// A binary or structured file (glTF, FBX, USD, USDZ, 3DS, STL) whose
	/// structure is broken before any geometry could be read: why.
	#[error("{}", stencil_i18n::tr!("error.the_file_is_malformed", detail = .0.as_str()))]
	Malformed(String),
}

/// Parses `bytes` as `format`; the file viewer and markdown fences call it,
/// reparsing a streamed fence as it grows.
///
/// Partial: an unterminated last line/record is ignored; a PLY header not yet
/// complete gives an empty Ok mesh. Lenient: unknown statements, malformed
/// lines and faces naming missing vertices are skipped (counted in
/// `stats.skipped`). Errors only when nothing can be read: [`Error::Empty`]
/// (Complete input without any primitive or VRML `Inline`), [`Error::NotPly`],
/// [`Error::Header`], [`Error::Truncated`] (Complete binary PLY ends before
/// its counts), [`Error::Unsupported`] (VRML 1.0, format versions not
/// read), [`Error::Malformed`]. `files` holds the files the model names
/// beside itself that the viewer has read so far; those it lacks are listed
/// in [`Mesh::requires`] (a mesh that only waits on them is Ok, not Empty).
pub fn parse(format: Format, bytes: &[u8], input: Input, files: &Files) -> Result<Mesh, Error> {
	let _parse =
		tracing::debug_span!("mesh_parse", format = format.label(), bytes = bytes.len()).entered();
	let mesh = match format {
		Format::Obj => obj::parse(bytes, input),
		Format::Ply => ply::parse(bytes, input)?,
		Format::Vrml => vrml::parse(bytes, input, files)?,
		Format::Stl => stl::parse(bytes, input)?,
		Format::Gltf => gltf::parse(bytes, input, files)?,
		Format::Fbx => fbx::parse(bytes, input, files)?,
		Format::Usd => usd::parse(bytes, input, files)?,
		Format::Usdz => usdz::parse(bytes, input, files)?,
		Format::ThreeDs => tds::parse(bytes, input, files)?,
	};
	if input == Input::Complete
		&& mesh.is_empty()
		&& mesh.inlines.is_empty()
		&& mesh.requires.is_empty()
	{
		return Err(Error::Empty);
	}
	if mesh.stats.skipped > 0 {
		tracing::debug!(skipped = mesh.stats.skipped, "mesh statements skipped");
	}
	Ok(mesh)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn format_from_name() {
		assert_eq!(Format::from_name("obj"), Some(Format::Obj));
		assert_eq!(Format::from_name("OBJ"), Some(Format::Obj));
		assert_eq!(Format::from_name("Ply"), Some(Format::Ply));
		assert_eq!(Format::from_name("ob"), None);
		assert_eq!(Format::from_name(".obj"), None);
		assert_eq!(Format::from_name(""), None);
		assert_eq!(Format::from_name("objx"), None);
		assert_eq!(Format::from_name("wrl"), Some(Format::Vrml));
		assert_eq!(Format::from_name("VRML"), Some(Format::Vrml));
		assert_eq!(Format::from_name("vrml97"), None);
		assert_eq!(Format::from_name("X3DV"), Some(Format::Vrml));
		assert_eq!(Format::from_name("x3d"), None);
		assert_eq!(Format::Vrml.label(), "VRML");
		assert_eq!(Format::Obj.label(), "OBJ");
		assert_eq!(Format::Ply.label(), "PLY");
	}

	#[test]
	fn format_sniff() {
		assert_eq!(Format::sniff(b"ply\nformat ascii 1.0\n"), Some(Format::Ply));
		assert_eq!(Format::sniff(b"ply\r\nformat"), Some(Format::Ply));
		assert_eq!(Format::sniff(b"ply"), None);
		assert_eq!(Format::sniff(b"plywood\n"), None);
		assert_eq!(Format::sniff(b"PLY\n"), None);
		assert_eq!(Format::sniff(b"ply\r"), None);
		assert_eq!(Format::sniff(b"v 0 0 0\n"), None);
		assert_eq!(Format::sniff(b""), None);
		assert_eq!(Format::sniff(b"#VRML V2.0 utf8\nShape {}"), Some(Format::Vrml));
		assert_eq!(Format::sniff(b"\xef\xbb\xbf#VRML V2.0 utf8\n"), Some(Format::Vrml));
		assert_eq!(Format::sniff(b"#VRML V1.0 ascii\n"), Some(Format::Vrml));
		assert_eq!(Format::sniff(b"#VRML"), None);
		assert_eq!(Format::sniff(b"#X3D V3.0 utf8\n"), Some(Format::Vrml));
		assert_eq!(Format::sniff(b"#X3D V4.0 utf8\nPROFILE Interchange"), Some(Format::Vrml));
		assert_eq!(Format::sniff(b"#X3D V2.0 utf8\n"), None);
		assert_eq!(Format::sniff(b"<?xml version=\"1.0\"?><X3D>"), None);
	}

	#[test]
	fn complete_obj_with_only_comments_is_empty() {
		let err = parse(Format::Obj, b"# nothing\n# here\n", Input::Complete, &Files::default())
			.unwrap_err();
		assert!(matches!(err, Error::Empty));
		let mesh =
			parse(Format::Obj, b"# nothing\n# here\n", Input::Partial, &Files::default()).unwrap();
		assert!(mesh.is_empty());
	}
}
