//! FXC's output kept on disk between launches ([`Key`]): FXC takes seconds
//! for the renderer's large shaders, which every launch paid before its
//! first frame.
//!
//! An entry is a file named by a hash of everything FXC's output depends
//! on (the HLSL, entry point, profile, flags and the compiler itself),
//! holding a second hash of the same, which tells a collision, and then
//! the DXBC container. It depends on std alone.

use std::{
	hash::{DefaultHasher, Hash, Hasher},
	path::{Path, PathBuf},
};

/// Bumped when the entry layout changes.
const LAYOUT: u32 = 1;

/// One compiled shader's place in the cache and in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
	/// Names its file.
	name:  u64,
	/// Starts its file.
	check: u64,
}

impl Key {
	/// The key of `source`'s `entry` compiled for `profile` with `flags` by
	/// `compiler` (what tells one FXC from another: its path, size and
	/// date).
	pub fn new(source: &str, entry: &str, profile: &str, flags: u32, compiler: &str) -> Self {
		let hash = |seed: u8| {
			// `DefaultHasher::new` hashes alike in every process of a build.
			let mut hasher = DefaultHasher::new();
			(seed, LAYOUT, source, entry, profile, flags, compiler).hash(&mut hasher);
			hasher.finish()
		};
		Self { name: hash(0), check: hash(1) }
	}

	/// Its file in `dir`.
	pub fn path(self, dir: &Path) -> PathBuf {
		dir.join(format!("{:016x}.dxbc", self.name))
	}

	/// The bytecode cached in `dir`: a whole DXBC container (its tag and the
	/// size it records match) behind the expected check; `None` otherwise.
	pub fn load(self, dir: &Path) -> Option<Vec<u8>> {
		let path = self.path(dir);
		let mut bytes = std::fs::read(&path).ok()?;
		let check = u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
		if check != self.check {
			tracing::warn!(path = %path.display(), "FXC cache entry belongs to another shader");
			return None;
		}
		let dxbc = &bytes[8..];
		let size = dxbc
			.get(24..28)
			.and_then(|size| size.try_into().ok())
			.map(u32::from_le_bytes);
		if !dxbc.starts_with(b"DXBC") || size != Some(dxbc.len() as u32) {
			tracing::warn!(path = %path.display(), "FXC cache entry is damaged");
			return None;
		}
		bytes.drain(..8);
		Some(bytes)
	}

	/// Writes `bytecode` to its entry in `dir` through a temporary file
	/// renamed over it, so a reader never sees half of one. A failure is
	/// logged: the shader compiles again next time.
	pub fn store(self, dir: &Path, bytecode: &[u8]) {
		let path = self.path(dir);
		let write = || -> std::io::Result<()> {
			std::fs::create_dir_all(dir)?;
			let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
			let mut bytes = Vec::with_capacity(8 + bytecode.len());
			bytes.extend_from_slice(&self.check.to_le_bytes());
			bytes.extend_from_slice(bytecode);
			std::fs::write(&tmp, &bytes)?;
			std::fs::rename(&tmp, &path).inspect_err(|_| {
				let _ = std::fs::remove_file(&tmp);
			})
		};
		if let Err(error) = write() {
			tracing::warn!(path = %path.display(), %error, "cannot cache FXC output");
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Key;

	/// A DXBC container of `len` bytes: its tag, and its size at 24.
	fn dxbc(len: u32) -> Vec<u8> {
		let mut bytes = vec![0; len as usize];
		bytes[..4].copy_from_slice(b"DXBC");
		bytes[24..28].copy_from_slice(&len.to_le_bytes());
		bytes
	}

	#[test]
	fn every_input_of_fxc_changes_the_key() {
		let key = Key::new("float4 main() : SV_Target { return 0; }", "main", "ps_5_0", 0, "fxc");
		assert_eq!(
			key,
			Key::new("float4 main() : SV_Target { return 0; }", "main", "ps_5_0", 0, "fxc")
		);
		for other in [
			Key::new("float4 main() : SV_Target { return 1; }", "main", "ps_5_0", 0, "fxc"),
			Key::new("float4 main() : SV_Target { return 0; }", "other", "ps_5_0", 0, "fxc"),
			Key::new("float4 main() : SV_Target { return 0; }", "main", "vs_5_0", 0, "fxc"),
			Key::new("float4 main() : SV_Target { return 0; }", "main", "ps_5_0", 1, "fxc"),
			Key::new("float4 main() : SV_Target { return 0; }", "main", "ps_5_0", 0, "fxc 2"),
		] {
			assert_ne!(key, other);
		}
	}

	#[test]
	fn entries_round_trip_and_damage_is_a_miss() {
		let dir = std::env::temp_dir().join(format!("stencil-fxc-cache-{}", std::process::id()));
		let key = Key::new("source", "main", "vs_5_0", 0, "fxc");
		assert_eq!(key.load(&dir), None);
		let code = dxbc(64);
		key.store(&dir, &code);
		assert_eq!(key.load(&dir), Some(code));
		// Another key whose file name collides reads the check and misses.
		let other = Key::new("other", "main", "vs_5_0", 0, "fxc");
		std::fs::copy(key.path(&dir), other.path(&dir)).unwrap();
		assert_eq!(other.load(&dir), None);
		// A truncated container misses.
		let mut short = std::fs::read(key.path(&dir)).unwrap();
		short.truncate(40);
		std::fs::write(key.path(&dir), short).unwrap();
		assert_eq!(key.load(&dir), None);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
