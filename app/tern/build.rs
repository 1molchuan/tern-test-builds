//! Generates the daemon protocol's messages from `proto/*.proto` into
//! `OUT_DIR` (`src/pb.rs` includes them): protox compiles the schema in pure
//! Rust, so no `protoc` is needed, and prost-build writes the Rust with
//! every `bytes` field as a `bytes::Bytes` (a payload decodes as a slice of
//! the frame it came in, not a copy) and every map as a `BTreeMap`.
//!
//! On Windows targets it also embeds Tern's icon (`assets/icon/tern.ico`)
//! in the executable as icon resource 1: the icon Explorer, pinned taskbar
//! buttons, shortcuts and file-type `DefaultIcon`s (`"<exe>",0`) show.
//! `rc.exe` compiles it on Windows, `llvm-rc` when cross-compiling
//! (cargo-xwin sets it up; `RC` or `RC_<target>` pick another). Without a
//! resource compiler the executable builds without the icon and Cargo
//! prints a warning.
//!
//! Nothing of the web client (`app/tern-web`) goes into the executable: a
//! release's `tern web serve` takes its JS glue and the wasm's digest from
//! the release's signed manifest on the build service at run time
//! (`src/daemon/web.rs`), so building `tern` never waits for the web build.
//!
//! On Apple targets with `TERN_NO_EXPORTS` set (macOS release packaging,
//! `tools/build/package-tern.sh`; iOS release builds, `tools/ios/build.sh`)
//! `tern` links with `-no_exported_symbols` (tern-tray's build script
//! does the same for `tern-tray`): no dyld export trie, which stripping the
//! symbol table leaves in place. It goes to this package's binary alone; as
//! a global link argument it reached dependencies' cdylibs too, where
//! ld64.lld refuses it beside rustc's export list.
//!
//! `cfg(cloud)` marks builds that offer Send to cloud: the `cloud` feature on
//! a desktop target (neither wasm nor iOS).
//!
//! `cfg(workplane)` marks builds that offer the Workplane: the `workplane`
//! feature on a native target. Never the web client: wasm-pack builds
//! tern-web, and workspace feature unification (.cargo/config.toml)
//! gives a workspace crate the build doesn't select, as this one there, its
//! default features.

use std::env;

use embed_resource::CompilationResult;

/// The protocol schema: the daemon's file importing the file hub's and the
/// canvas hub's, and the network service's handshake importing the
/// daemon's.
const PROTOS: [&str; 4] =
	["proto/daemon.proto", "proto/canvas.proto", "proto/files.proto", "proto/remote.proto"];

fn main() {
	distribution();
	protocol();
	icon();
	exports();
	stencil_cfg::emit();
	cloud();
	workplane();
}

/// Refuses half a distribution of one's own (`src/dist.rs`): its origin and
/// its key come together, each in the form the program takes, and the version
/// carries the marker its builds are told by.
fn distribution() {
	for name in ["TERN_DIST_ORIGIN", "TERN_DIST_KEY", "TERN_DIST_MARKER", "TERN_VERSION"] {
		println!("cargo::rerun-if-env-changed={name}");
	}
	let marker = env::var("TERN_DIST_MARKER").unwrap_or_else(|_| String::from("orch"));
	assert!(
		!marker.is_empty()
			&& marker
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b == b'-'),
		"TERN_DIST_MARKER is one pre-release identifier, such as orch"
	);
	let (origin, key) = match (env::var("TERN_DIST_ORIGIN"), env::var("TERN_DIST_KEY")) {
		(Err(_), Err(_)) => return,
		(Ok(origin), Ok(key)) => (origin, key),
		_ => panic!("TERN_DIST_ORIGIN and TERN_DIST_KEY are set together or not at all"),
	};
	let host = origin.strip_prefix("https://").unwrap_or_default();
	assert!(
		!host.is_empty()
			&& !host.starts_with('/')
			&& !host.ends_with('/')
			&& host
				.bytes()
				.all(|b| b.is_ascii_graphic() && !matches!(b, b'?' | b'#' | b'"' | b'<' | b'>')),
		"TERN_DIST_ORIGIN is an https origin without a trailing slash, query or fragment"
	);
	// The DER of a public key is a sequence longer than 127 bytes: 0x30 0x81
	// or 0x30 0x82.
	assert!(
		(key.starts_with("MI"))
			&& key.len().is_multiple_of(4)
			&& key
				.trim_end_matches('=')
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')),
		"TERN_DIST_KEY is the base64 of an RSA public key's SPKI DER, on one line"
	);
	if let Ok(version) = env::var("TERN_VERSION")
		&& !version.is_empty()
	{
		let pre = version.split_once('-').map_or("", |(_, pre)| pre);
		assert!(
			pre.split(['.', '+']).next() == Some(&marker),
			"TERN_VERSION {version} doesn't say it is this distribution's, as 1.0.3-{marker}.1 does"
		);
	}
}

/// Sets `cfg(cloud)` when the `cloud` feature is on and the target is a
/// desktop, the hosts that send tabs to cloud machines.
fn cloud() {
	println!("cargo::rustc-check-cfg=cfg(cloud)");
	if stencil_cfg::is_desktop() && env::var_os("CARGO_FEATURE_CLOUD").is_some() {
		println!("cargo::rustc-cfg=cloud");
	}
}

/// Sets `cfg(workplane)` when the `workplane` feature is on and the target
/// is native (the web's build can't leave the feature out: module docs).
fn workplane() {
	println!("cargo::rustc-check-cfg=cfg(workplane)");
	if !stencil_cfg::is_wasm() && env::var_os("CARGO_FEATURE_WORKPLANE").is_some() {
		println!("cargo::rustc-cfg=workplane");
	}
}

/// Links `tern` without dyld exports when packaging for Apple
/// targets asks (`TERN_NO_EXPORTS`); nothing otherwise.
fn exports() {
	println!("cargo::rerun-if-env-changed=TERN_NO_EXPORTS");
	if env::var("CARGO_CFG_TARGET_VENDOR").as_deref() != Ok("apple") {
		return;
	}
	if env::var_os("TERN_NO_EXPORTS").is_some_and(|value| !value.is_empty() && value != "0") {
		println!("cargo::rustc-link-arg-bins=-Wl,-no_exported_symbols");
	}
}

/// Writes `tern.daemon.rs`, `tern.canvas.rs`, `tern.files.rs` and
/// `tern.remote.rs` to `OUT_DIR`.
fn protocol() {
	for proto in PROTOS {
		println!("cargo::rerun-if-changed={proto}");
	}
	let descriptors = protox::compile(PROTOS, ["proto"])
		.unwrap_or_else(|error| panic!("the daemon protocol schema does not compile:\n{error:?}"));
	prost_build::Config::new()
		.bytes(["."])
		.btree_map(["."])
		.compile_fds(descriptors)
		.expect("writing the daemon protocol's messages");
}

/// Embeds the Windows icon resource; nothing on other targets.
fn icon() {
	println!("cargo::rerun-if-changed=assets/icon/tern.ico");
	println!("cargo::rerun-if-changed=tern.rc");
	if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
		return;
	}
	match embed_resource::compile_for("tern.rc", ["tern"], embed_resource::NONE) {
		CompilationResult::Ok => {},
		result => println!("cargo::warning=tern.exe is built without its icon ({result})"),
	}
}
