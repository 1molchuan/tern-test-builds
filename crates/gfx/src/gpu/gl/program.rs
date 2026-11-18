//! Linked programs kept on disk between launches: the driver's own binary
//! (`glGetProgramBinary`) of each pipeline's program, in the shared cache
//! ([`crate::gpu::cache`]), read back with `glProgramBinary` instead of
//! compiling and linking its GLSL again.
//!
//! An entry is the binary's format (4 bytes, little-endian) and then the
//! binary. Its key is everything the link depends on: the GLSL of both
//! stages (which states every binding point, attribute location and
//! extension the program has, so nothing is set on a program between its
//! link and its use but labels) and the driver that made it (its vendor,
//! renderer and version strings, which a driver update changes). The driver
//! may still refuse a binary (a format it no longer reads, a cache it
//! dropped): the program is then compiled and linked as without an entry,
//! and its binary replaces the refused one.

use crate::gpu::cache::Key;

/// The extension of program binary entries.
pub const KIND: &str = "glpb";

/// The key of the program linked from `vertex` and `fragment` (their GLSL)
/// by `driver` (its `GL_VENDOR`, `GL_RENDERER` and `GL_VERSION`).
#[must_use]
pub fn key(driver: &[String; 3], vertex: &str, fragment: &str) -> Key {
	Key::new(KIND, &(driver, vertex, fragment))
}

/// An entry of `binary` in `format`.
#[must_use]
pub fn encode(format: u32, binary: &[u8]) -> Vec<u8> {
	let mut entry = Vec::with_capacity(4 + binary.len());
	entry.extend_from_slice(&format.to_le_bytes());
	entry.extend_from_slice(binary);
	entry
}

/// The format and binary of `entry`; `None` when it holds no binary.
#[must_use]
pub fn decode(mut entry: Vec<u8>) -> Option<(u32, Vec<u8>)> {
	let format = u32::from_le_bytes(*entry.first_chunk::<4>()?);
	entry.drain(..4);
	(!entry.is_empty()).then_some((format, entry))
}

#[cfg(test)]
mod tests {
	use super::{decode, encode, key};

	fn driver(version: &str) -> [String; 3] {
		["Mesa".to_owned(), "llvmpipe (LLVM 19.1.7, 256 bits)".to_owned(), version.to_owned()]
	}

	#[test]
	fn every_stage_and_the_driver_change_the_key() {
		let one = key(&driver("4.5 (Core Profile) Mesa 25.0.7"), "vs", "fs");
		assert_eq!(one, key(&driver("4.5 (Core Profile) Mesa 25.0.7"), "vs", "fs"));
		for other in [
			key(&driver("4.5 (Core Profile) Mesa 25.0.8"), "vs", "fs"),
			key(&driver("4.5 (Core Profile) Mesa 25.0.7"), "vs 2", "fs"),
			key(&driver("4.5 (Core Profile) Mesa 25.0.7"), "vs", "fs 2"),
			// The stages do not trade places.
			key(&driver("4.5 (Core Profile) Mesa 25.0.7"), "fs", "vs"),
		] {
			assert_ne!(one, other);
		}
	}

	#[test]
	fn entries_round_trip_and_empty_ones_hold_nothing() {
		assert_eq!(decode(encode(0x8740, &[1, 2, 3])), Some((0x8740, vec![1, 2, 3])));
		assert_eq!(decode(encode(1, &[])), None);
		assert_eq!(decode(vec![1, 2]), None);
	}
}
