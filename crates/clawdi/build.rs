//! Generates the bundled-asset messages from `proto/assets.proto` into
//! `OUT_DIR` (`src/assets.rs` includes them): protox compiles the schema in
//! pure Rust, so no `protoc` is needed.

// Listed only for their features ("One build" in the workspace manifest).
use either as _;
use errno as _;
use foldhash as _;
use getrandom as _;
use hashbrown as _;
use indexmap as _;
use lazy_static as _;
use libc as _;
use log as _;
use regex as _;
use tempfile as _;

/// The assets schema.
const PROTO: &str = "proto/assets.proto";

fn main() {
	println!("cargo::rerun-if-changed={PROTO}");
	let descriptors = protox::compile([PROTO], ["proto"])
		.unwrap_or_else(|error| panic!("the assets schema does not compile:\n{error:?}"));
	prost_build::Config::new()
		.compile_fds(descriptors)
		.expect("writing the assets messages");
}
