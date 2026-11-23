//! On Apple targets with `TERN_NO_EXPORTS` set (macOS release packaging,
//! `tools/build/package-tern.sh`) `tern-tray` links with
//! `-no_exported_symbols`, as stencil-tern's build script links `tern`: no
//! dyld export trie, which stripping the symbol table leaves in place.

use std::env;

fn main() {
	println!("cargo::rerun-if-env-changed=TERN_NO_EXPORTS");
	if env::var("CARGO_CFG_TARGET_VENDOR").as_deref() != Ok("apple") {
		return;
	}
	if env::var_os("TERN_NO_EXPORTS").is_some_and(|value| !value.is_empty() && value != "0") {
		println!("cargo::rustc-link-arg-bins=-Wl,-no_exported_symbols");
	}
}
