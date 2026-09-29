//! Selects the font backend: `cfg(coretext)` on macOS and iOS unless the
//! `portable` feature asks for the pure-Rust backend.

use std::env;

fn main() {
	println!("cargo::rustc-check-cfg=cfg(coretext)");
	let apple = env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos" || os == "ios");
	if apple && env::var_os("CARGO_FEATURE_PORTABLE").is_none() {
		println!("cargo::rustc-cfg=coretext");
	}
}
