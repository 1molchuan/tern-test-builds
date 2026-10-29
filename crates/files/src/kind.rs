//! What an entry is, for its icon: [`FileKind::of`] classifies by name
//! (and the executable bit), never by reading the file.

/// The icon family of an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
	/// A folder.
	Folder,
	/// Source code (`rs`, `ts`, `go`, `py`, `c`, `swift`, …).
	Code,
	/// Markdown (`md`, `mdx`, `markdown`).
	Markdown,
	/// Data or configuration (`json`, `yaml`, `toml`, `ini`, `env`, …).
	Data,
	/// A lock file (`*.lock`, `package-lock.json`).
	Lock,
	/// An image (`png`, `jpg`, `gif`, `webp`, `svg`, `ico`, …).
	Image,
	/// A 3D model (`obj`, `ply`, `wrl`, `vrml`, `x3dv`, `stl`, `gltf`, `glb`,
	/// `fbx`, `usd`, `usda`, `usdc`, `usdz`, `3ds`).
	Model,
	/// An archive (`zip`, `tar`, `gz`, `xz`, `zst`, …).
	Archive,
	/// A shell script or an executable.
	Script,
	/// A Dockerfile or compose file.
	Docker,
	/// A Makefile or justfile.
	Build,
	/// `package.json`.
	Node,
	/// `.gitignore`, `.gitattributes`, `.gitmodules`.
	Git,
	/// README, LICENSE and plain text.
	Text,
	/// Anything else.
	Other,
}

impl FileKind {
	/// Classifies an entry named `name` (a folder with `dir`; `exec` when a
	/// file has an executable bit).
	pub fn of(name: &[u8], dir: bool, exec: bool) -> Self {
		if dir {
			return Self::Folder;
		}
		let mut lower = [0_u8; 32];
		let Some(name) = lowercase(name, &mut lower) else {
			return if exec { Self::Script } else { Self::Other };
		};
		if let Some(kind) = by_name(name) {
			return kind;
		}
		let ext = name
			.rsplit_once('.')
			.map_or_default(|(stem, ext)| if stem.is_empty() { "" } else { ext });
		by_ext(ext).unwrap_or(if exec { Self::Script } else { Self::Other })
	}
}

/// `name` lowercased into `buf`, when it is short ASCII-compatible UTF-8
/// (every name that decides a kind is).
fn lowercase<'a>(name: &[u8], buf: &'a mut [u8; 32]) -> Option<&'a str> {
	let tail = name.len().saturating_sub(buf.len());
	// Long names classify by their last 32 bytes (the extension), cut at a
	// character boundary.
	let start = (tail..name.len()).find(|&i| name[i] & 0xc0 != 0x80)?;
	let part = &name[start..];
	let out = &mut buf[..part.len()];
	out.copy_from_slice(part);
	out.make_ascii_lowercase();
	std::str::from_utf8(out).ok()
}

/// Kinds decided by the whole name.
fn by_name(name: &str) -> Option<FileKind> {
	Some(match name {
		"dockerfile"
		| "containerfile"
		| "compose.yaml"
		| "compose.yml"
		| "docker-compose.yml"
		| "docker-compose.yaml"
		| ".dockerignore" => FileKind::Docker,
		"makefile" | "gnumakefile" | "justfile" | ".justfile" | "cmakelists.txt" | "rakefile" => {
			FileKind::Build
		},
		"package.json" => FileKind::Node,
		"package-lock.json" | "cargo.lock" | "yarn.lock" | "pnpm-lock.yaml" | "bun.lockb"
		| "bun.lock" | "gemfile.lock" | "poetry.lock" | "flake.lock" | "go.sum" => FileKind::Lock,
		".gitignore" | ".gitattributes" | ".gitmodules" | ".git-blame-ignore-revs" | ".mailmap" => {
			FileKind::Git
		},
		"readme" | "license" | "licence" | "copying" | "authors" | "notice" | "changelog"
		| "contributing" => FileKind::Text,
		".env" | ".editorconfig" | ".npmrc" | ".prettierrc" | ".eslintrc" | "rust-toolchain" => {
			FileKind::Data
		},
		_ if name.starts_with("dockerfile.") || name.ends_with(".dockerfile") => FileKind::Docker,
		_ if name.starts_with(".env.") => FileKind::Data,
		_ if name.starts_with("readme.") || name.starts_with("license.") => {
			if std::path::Path::new(name)
				.extension()
				.is_some_and(|e| e.eq_ignore_ascii_case("md"))
			{
				FileKind::Markdown
			} else {
				FileKind::Text
			}
		},
		_ => return None,
	})
}

/// Kinds decided by the extension.
fn by_ext(ext: &str) -> Option<FileKind> {
	Some(match ext {
		"rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "go" | "py" | "pyi" | "c" | "h"
		| "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" | "swift" | "zig" | "java" | "kt"
		| "kts" | "scala" | "rb" | "php" | "cs" | "fs" | "lua" | "luau" | "dart" | "ex" | "exs"
		| "erl" | "hs" | "ml" | "mli" | "clj" | "elm" | "vue" | "svelte" | "astro" | "css"
		| "scss" | "sass" | "less" | "html" | "htm" | "xml" | "sql" | "wgsl" | "glsl" | "hlsl"
		| "metal" | "cu" | "cuh" | "proto" | "graphql" | "gql" | "nix" | "r" | "jl" | "v" | "sv"
		| "vhd" | "tf" | "wat" | "asm" | "s" | "ll" | "d" | "nim" | "cr" | "gleam" | "odin"
		| "pl" | "pm" | "ptx" => FileKind::Code,
		"md" | "mdx" | "markdown" => FileKind::Markdown,
		"json" | "jsonc" | "json5" | "yaml" | "yml" | "toml" | "ini" | "cfg" | "conf" | "env"
		| "properties" | "plist" | "csv" | "tsv" | "ron" | "kdl" | "editorconfig" | "mtl" => {
			FileKind::Data
		},
		"lock" | "lockb" => FileKind::Lock,
		"png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "icns" | "bmp" | "tif" | "tiff"
		| "avif" | "heic" | "psd" => FileKind::Image,
		"obj" | "ply" | "wrl" | "vrml" | "wrz" | "x3dv" | "x3dvz" | "stl" | "gltf" | "glb"
		| "fbx" | "usd" | "usda" | "usdc" | "usdz" | "3ds" => FileKind::Model,
		"zip" | "tar" | "gz" | "tgz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "jar" | "dmg"
		| "iso" | "whl" | "crate" => FileKind::Archive,
		"sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "cmd" | "command" => FileKind::Script,
		"txt" | "text" | "log" | "rst" | "adoc" | "org" | "tex" => FileKind::Text,
		_ => return None,
	})
}

#[cfg(test)]
mod tests {
	use super::FileKind;

	#[test]
	fn names_beat_extensions_and_exec_marks_unknown_files() {
		assert_eq!(FileKind::of(b"package.json", false, false), FileKind::Node);
		assert_eq!(FileKind::of(b"tsconfig.json", false, false), FileKind::Data);
		assert_eq!(FileKind::of(b"Cargo.lock", false, false), FileKind::Lock);
		assert_eq!(FileKind::of(b"README.md", false, false), FileKind::Markdown);
		assert_eq!(FileKind::of(b"Dockerfile.dev", false, false), FileKind::Docker);
		assert_eq!(FileKind::of(b"build", false, true), FileKind::Script);
		assert_eq!(FileKind::of(b"build", false, false), FileKind::Other);
		assert_eq!(FileKind::of(b".bashrc", false, false), FileKind::Other);
		assert_eq!(FileKind::of(b"src", true, false), FileKind::Folder);
		assert_eq!(FileKind::of(b"house.OBJ", false, false), FileKind::Model);
		assert_eq!(FileKind::of(b"scan.ply", false, false), FileKind::Model);
		assert_eq!(FileKind::of(b"scene.wrl", false, false), FileKind::Model);
		for name in [
			"part.STL",
			"duck.gltf",
			"duck.glb",
			"rig.FBX",
			"stage.usd",
			"stage.usda",
			"stage.usdc",
			"toy.usdz",
			"ship.3ds",
			"world.x3dv",
		] {
			assert_eq!(FileKind::of(name.as_bytes(), false, false), FileKind::Model, "{name}");
		}
		assert_eq!(FileKind::of(b"house.mtl", false, false), FileKind::Data);
		assert_eq!(
			FileKind::of(
				"a-very-long-name-with-ünïcode-that-goes-on-and-on.rs".as_bytes(),
				false,
				false
			),
			FileKind::Code
		);
	}
}
