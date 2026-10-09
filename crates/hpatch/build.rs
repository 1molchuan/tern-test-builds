//! Compiles `HDiffPatch`'s patch core (`vendor/HDiffPatch`, v5.1.3) and the
//! glue `src/lib.rs` calls (`src/glue.c`), single-threaded, against the zstd
//! zstd-sys builds (its headers come as `DEP_ZSTD_INCLUDE`).

use std::{env, path::PathBuf};

fn main() {
	let vendor = PathBuf::from("vendor/HDiffPatch");
	let zstd = env::var_os("DEP_ZSTD_INCLUDE").expect("zstd-sys names its headers");
	println!("cargo:rerun-if-changed=src/glue.c");
	println!("cargo:rerun-if-changed=vendor/HDiffPatch");
	cc::Build::new()
		.file(vendor.join("libHDiffPatch/HPatch/patch.c"))
		.file("src/glue.c")
		.include(&vendor)
		.include(zstd)
		// Patching runs on the caller's thread: no thread pool, no pthreads.
		.define("_IS_USED_MULTITHREAD", "0")
		// Vendored code as published; its warnings are not ours to fix.
		.warnings(false)
		.compile("stencil_hpatch");
}
