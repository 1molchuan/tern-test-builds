//! Which syntax a file is written in ([`Format`]), from its name.

use std::path::Path;

/// A structured data syntax.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
	/// JSON (RFC 8259). The parser also reads comments and trailing commas,
	/// but edits never write them.
	Json,
	/// JSON with comments and trailing commas (`tsconfig.json`, `bun.lock`,
	/// VS Code settings).
	Jsonc,
	/// JSON5: comments, trailing commas, unquoted keys, single quotes, hex,
	/// `Infinity` and `NaN`.
	Json5,
	/// JSON Lines / NDJSON: one JSON value per line; the root lists them.
	Jsonl,
	/// TOML 1.0.
	Toml,
	/// YAML 1.2; several documents make the root a list
	/// ([`crate::Tree::stream`]).
	Yaml,
	/// INI and its relatives (`.cfg`, `.editorconfig`, `.gitconfig`,
	/// `.npmrc`, `.desktop`): sections of `key = value` lines.
	Ini,
	/// Java `.properties`: `key = value`, `key: value` or `key value` lines.
	Properties,
	/// dotenv (`.env`): `KEY=value` lines, `export` allowed.
	Env,
	/// BSON (MongoDB's binary JSON).
	Bson,
	/// `MessagePack`.
	MsgPack,
	/// CBOR (RFC 8949).
	Cbor,
}

/// JSON files that carry comments though named `.json`.
const JSONC_NAMES: &[&str] = &[
	"tsconfig.json",
	"jsconfig.json",
	"devcontainer.json",
	".devcontainer.json",
	"bun.lock",
	".babelrc",
	".eslintrc",
	".eslintrc.json",
	".swcrc",
	"settings.json",
	"keybindings.json",
	"launch.json",
	"tasks.json",
	"extensions.json",
	"deno.json",
	"biome.json",
];

/// INI-style files named without an extension.
const INI_NAMES: &[&str] =
	&[".editorconfig", ".gitconfig", ".gitmodules", ".npmrc", ".yarnrc", ".pypirc"];

impl Format {
	/// The format a file's name says (`None`: not structured data this crate
	/// reads).
	pub fn from_path(path: &Path) -> Option<Self> {
		let name = path.file_name()?.to_str()?.to_ascii_lowercase();
		let name = name.as_str();
		if JSONC_NAMES.contains(&name)
			|| (name.starts_with("tsconfig.") && Path::new(name).extension() == Some("json".as_ref()))
			|| name.ends_with(".code-workspace")
		{
			return Some(Self::Jsonc);
		}
		if INI_NAMES.contains(&name) {
			return Some(Self::Ini);
		}
		if name == ".env" || name.starts_with(".env.") {
			return Some(Self::Env);
		}
		match name {
			".prettierrc" => return Some(Self::Json),
			"cargo.lock" => return Some(Self::Toml),
			_ => {},
		}
		let ext = name.rsplit_once('.')?.1;
		Some(match ext {
			"json" | "geojson" | "webmanifest" | "har" => Self::Json,
			"jsonc" => Self::Jsonc,
			"json5" => Self::Json5,
			"jsonl" | "ndjson" => Self::Jsonl,
			"toml" => Self::Toml,
			"yaml" | "yml" => Self::Yaml,
			"ini" | "cfg" | "editorconfig" | "gitconfig" | "gitmodules" | "npmrc" | "desktop" => {
				Self::Ini
			},
			"properties" => Self::Properties,
			"env" => Self::Env,
			"bson" => Self::Bson,
			"msgpack" => Self::MsgPack,
			"cbor" => Self::Cbor,
			_ => return None,
		})
	}

	/// Whether files of this format are binary (decoded read-only).
	pub const fn is_binary(self) -> bool {
		matches!(self, Self::Bson | Self::MsgPack | Self::Cbor)
	}

	/// The format's name (the file view's chip, messages).
	pub const fn name(self) -> &'static str {
		match self {
			Self::Json => "JSON",
			Self::Jsonc => "JSONC",
			Self::Json5 => "JSON5",
			Self::Jsonl => "JSON Lines",
			Self::Toml => "TOML",
			Self::Yaml => "YAML",
			Self::Ini => "INI",
			Self::Properties => "Properties",
			Self::Env => ".env",
			Self::Bson => "BSON",
			Self::MsgPack => "MessagePack",
			Self::Cbor => "CBOR",
		}
	}

	/// The marker new comments are written with (`None`: the format has no
	/// comments, so comment edits are unsupported).
	pub const fn comment(self) -> Option<&'static str> {
		match self {
			Self::Jsonc | Self::Json5 => Some("//"),
			Self::Toml | Self::Yaml | Self::Properties | Self::Env => Some("#"),
			Self::Ini => Some(";"),
			Self::Json | Self::Jsonl | Self::Bson | Self::MsgPack | Self::Cbor => None,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_and_extensions() {
		for (name, format) in [
			("a/package.json", Some(Format::Json)),
			("tsconfig.build.json", Some(Format::Jsonc)),
			("bun.lock", Some(Format::Jsonc)),
			("Cargo.lock", Some(Format::Toml)),
			("yarn.lock", None),
			("x.JSONL", Some(Format::Jsonl)),
			(".env.local", Some(Format::Env)),
			(".editorconfig", Some(Format::Ini)),
			("settings.yml", Some(Format::Yaml)),
			("data.msgpack", Some(Format::MsgPack)),
			("notes.txt", None),
		] {
			assert_eq!(Format::from_path(Path::new(name)), format, "{name}");
		}
	}
}
