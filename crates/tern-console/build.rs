//! On Windows targets, embeds `tern.manifest` in `tern.com` as its
//! application manifest (resource 1 of type `RT_MANIFEST`). The manifest
//! sets the `detached` console allocation policy (Windows 11 24H2 and
//! later): started outside a console (Explorer's address bar, Run, a
//! shortcut) the launcher gets no console window, while one typed in a
//! console still runs in it. Older Windows ignore it. `rc.exe` compiles the
//! resource on Windows, `llvm-rc` when cross-compiling (cargo-xwin sets it
//! up); without a resource compiler the launcher builds without it and
//! Cargo prints a warning.

use std::{env, fs, path::PathBuf};

use embed_resource::CompilationResult;

fn main() {
	let manifest = "tern.manifest";
	println!("cargo::rerun-if-changed={manifest}");
	if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
		return;
	}
	let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
	// A resource script string: backslashes (Windows paths) escaped.
	let quoted = dir
		.join(manifest)
		.to_str()
		.expect("a UTF-8 manifest path")
		.replace('\\', "\\\\");
	let script = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("tern-console.rc");
	// 1: CREATEPROCESS_MANIFEST_RESOURCE_ID; 24: RT_MANIFEST.
	fs::write(&script, format!("1 24 \"{quoted}\"\n")).expect("writing tern-console.rc");
	match embed_resource::compile_for(&script, ["tern-console"], embed_resource::NONE) {
		CompilationResult::Ok => {},
		result => println!("cargo::warning=tern.com is built without its manifest ({result})"),
	}
}
