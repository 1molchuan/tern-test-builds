//! On Apple targets, links the loader with `-no_exported_symbols`: an
//! executable needs no dyld export trie, and the library it loads resolves
//! nothing from it.

use std::env;

fn main() {
	if env::var("CARGO_CFG_TARGET_VENDOR").as_deref() == Ok("apple") {
		println!("cargo::rustc-link-arg-bins=-Wl,-no_exported_symbols");
	}
}
