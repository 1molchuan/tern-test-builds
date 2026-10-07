//! Precompiles kit's grammar set: syntect's bundled defaults plus every
//! vendored `src/highlight/syntaxes/*.sublime-syntax`, linked once here and
//! dumped to `$OUT_DIR/syntaxes.packdump`. At run time the set then loads as
//! fast as syntect's own defaults dump (each grammar's contexts decompress
//! on its first use) instead of parsing YAML and relinking every grammar on
//! the first highlight. A vendored grammar that fails to load fails the
//! build. wasm32 has no grammar engine and skips this.

use std::{env, fs, path::PathBuf};

use syntect::parsing::{SyntaxDefinition, SyntaxSet};
// Listed only for their features ("One build" in the workspace manifest).
use {crc32fast as _, phf as _, phf_shared as _, serde as _, serde_json as _, simd_adler32 as _};

fn main() {
	let dir = PathBuf::from("src/highlight/syntaxes");
	println!("cargo::rerun-if-changed={}", dir.display());
	if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
		return;
	}
	let mut files: Vec<PathBuf> = fs::read_dir(&dir)
		.expect("the vendored syntaxes")
		.map(|entry| entry.expect("a directory entry").path())
		.filter(|path| path.extension().is_some_and(|ext| ext == "sublime-syntax"))
		.collect();
	// A stable order keeps the dump reproducible.
	files.sort();
	let mut builder = SyntaxSet::load_defaults_newlines().into_builder();
	for path in &files {
		println!("cargo::rerun-if-changed={}", path.display());
		let src = fs::read_to_string(path).expect("a readable syntax");
		let def = SyntaxDefinition::load_from_str(&src, true, None)
			.unwrap_or_else(|e| panic!("{}: {e}", path.display()));
		builder.add(def);
	}
	let set = builder.build();
	let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("syntaxes.packdump");
	syntect::dumps::dump_to_uncompressed_file(&set, &out).expect("writing the grammar dump");
}
