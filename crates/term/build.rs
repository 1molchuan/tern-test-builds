//! Generates the snapshot messages from `proto/term.proto` into `OUT_DIR`
//! (`src/pb.rs` includes them): protox compiles the schema in pure Rust, so
//! no `protoc` is needed, and prost-build writes the Rust with every `bytes`
//! field as a `Vec<u8>` (snapshots are decoded from a slice and kept).

/// The snapshot schema.
const PROTO: &str = "proto/term.proto";

fn main() {
	println!("cargo::rerun-if-changed={PROTO}");
	let descriptors = protox::compile([PROTO], ["proto"])
		.unwrap_or_else(|error| panic!("the snapshot schema does not compile:\n{error:?}"));
	prost_build::Config::new()
		.compile_fds(descriptors)
		.expect("writing the snapshot messages");
}
