//! 3D models without a UI: OBJ (with MTL materials), PLY and VRML97 parsing
//! into triangles, lines and points over shared vertex arrays, and the
//! [`Orbit`] camera that frames them.
//!
//! Tern's file viewer and the markdown ```` ```obj ````/```` ```ply ````/
//! ```` ```wrl ```` fences parse with [`parse`]; a fence still streaming passes
//! [`Input::Partial`] so the unfinished last line or record is ignored and the
//! model grows as the reply arrives. Parsing is lenient: unknown statements,
//! malformed lines and faces naming missing vertices are skipped and counted
//! in [`Stats::skipped`]; an [`Error`] means nothing could be read at all.
//! The file viewer unwraps gzip-compressed files (`.wrl.gz`, `.wrz`,
//! `.ply.gz`) with [`inflate`] first.
//! ```
//! use stencil_mesh::{Format, Input, Orbit, Primitive, parse};
//!
//! let obj = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3 4\n";
//! let mesh = parse(Format::Obj, obj, Input::Complete).unwrap();
//! assert_eq!(mesh.stats.triangles, 2);
//! assert_eq!(mesh.parts[0].primitive, Primitive::Triangles);
//!
//! let mut orbit = Orbit::new();
//! orbit.frame(mesh.bounds().unwrap(), mesh.viewpoint.as_ref());
//! let matrices = orbit.matrices(16.0 / 9.0);
//! assert!(matrices.clip.is_finite());
//! ```

mod gzip;
mod mesh;
mod obj;
pub mod orbit;
mod ply;
mod polygon;
mod vrml;

pub use gzip::{MAX_INFLATED, inflate};
pub use mesh::{
	Blend, Bounds, Inline, Map, MapSource, Material, Mesh, Part, Pixels, Primitive, Stats,
	Viewpoint, Wrap,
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
}

impl Format {
	/// The format a fence language or file extension names ("obj", "ply",
	/// "wrl", "vrml", "x3dv"; ASCII case-insensitive); markdown fences and the
	/// file viewer pick the parser with it.
	pub const fn from_name(name: &str) -> Option<Self> {
		if name.eq_ignore_ascii_case("obj") {
			Some(Self::Obj)
		} else if name.eq_ignore_ascii_case("ply") {
			Some(Self::Ply)
		} else if name.eq_ignore_ascii_case("wrl")
			|| name.eq_ignore_ascii_case("vrml")
			|| name.eq_ignore_ascii_case("x3dv")
		{
			Some(Self::Vrml)
		} else {
			None
		}
	}

	/// The format first bytes prove: `ply` then `\n` or `\r\n` → Ply; a
	/// `#VRML V2.0` or `#X3D V3.x`/`V4.x` (ClassicVRML) header line → Vrml
	/// (`#VRML V1.0` too, which [`parse`] then rejects as
	/// [`Error::Unsupported`]). OBJ has no signature:
	/// None. The file viewer uses it for files whose extension says nothing.
	pub fn sniff(head: &[u8]) -> Option<Self> {
		if head.starts_with(b"ply\n") || head.starts_with(b"ply\r\n") {
			Some(Self::Ply)
		} else if vrml::header(head).is_some() {
			Some(Self::Vrml)
		} else {
			None
		}
	}

	/// "OBJ" / "PLY" / "VRML": the name the viewer shows for the format.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Obj => "OBJ",
			Self::Ply => "PLY",
			Self::Vrml => "VRML",
		}
	}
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
	#[error("the model has no geometry")]
	Empty,
	/// The bytes do not start with the PLY signature.
	#[error("not a ply file")]
	NotPly,
	/// The PLY header is malformed or unsupported.
	#[error("invalid ply header: {0}")]
	Header(String),
	/// A complete binary PLY ends before any of its declared records could be
	/// read.
	#[error("the ply data ends early")]
	Truncated,
	/// A format version this crate does not read (`"VRML 1.0"`).
	#[error("{0} is not supported")]
	Unsupported(String),
	/// Gzip-compressed bytes ([`inflate`]) that are corrupt, end early or
	/// inflate past [`MAX_INFLATED`]: why.
	#[error("cannot decompress the model: {0}")]
	Gzip(&'static str),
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
/// its counts), [`Error::Unsupported`] (VRML 1.0).
pub fn parse(format: Format, bytes: &[u8], input: Input) -> Result<Mesh, Error> {
	let _parse =
		tracing::debug_span!("mesh_parse", format = format.label(), bytes = bytes.len()).entered();
	let mesh = match format {
		Format::Obj => obj::parse(bytes, input),
		Format::Ply => ply::parse(bytes, input)?,
		Format::Vrml => vrml::parse(bytes, input)?,
	};
	if input == Input::Complete && mesh.is_empty() && mesh.inlines.is_empty() {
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
		let err = parse(Format::Obj, b"# nothing\n# here\n", Input::Complete).unwrap_err();
		assert!(matches!(err, Error::Empty));
		let mesh = parse(Format::Obj, b"# nothing\n# here\n", Input::Partial).unwrap();
		assert!(mesh.is_empty());
	}
}
