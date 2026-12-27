//! Generates the sharing protocol's messages from `proto/screen.proto` into
//! `OUT_DIR` (`src/pb.rs` includes them): protox compiles the schema in pure
//! Rust, so no `protoc` is needed.

/// The protocol schema.
const PROTO: &str = "proto/screen.proto";

fn main() {
	stencil_cfg::emit();
	if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
		println!("cargo:rerun-if-changed=src/mac/video.c");
		cc::Build::new()
			.file("src/mac/video.c")
			.flag("-fblocks")
			.compile("screen_video");
		println!("cargo:rustc-link-lib=framework=VideoToolbox");
	}
	println!("cargo::rerun-if-changed={PROTO}");
	let descriptors = protox::compile([PROTO], ["proto"])
		.unwrap_or_else(|error| panic!("the screen protocol schema does not compile:\n{error:?}"));
	prost_build::Config::new()
		.compile_fds(descriptors)
		.expect("writing the screen protocol's messages");
}
