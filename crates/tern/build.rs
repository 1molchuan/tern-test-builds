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
//! On Apple targets with `TERN_NO_EXPORTS` set (release packaging,
//! `tools/build/package-tern.sh`) Tern's executables link with
//! `-no_exported_symbols`: no dyld export trie, which stripping the symbol
//! table leaves in place. It goes to this package's binaries alone; as a
//! global link argument it reached dependencies' cdylibs too, where ld64.lld
//! refuses it beside rustc's export list.
//!
//! `cfg(clawdi)` marks builds with the desktop pet: the `clawdi` feature on a
//! macOS, Linux or Windows target, the hosts that open its window.

use std::{env, fs, path::PathBuf};

// Listed only for its features ("One build" in the workspace manifest).
use data_encoding as _;
use embed_resource::CompilationResult;

/// The protocol schema: the daemon's file importing the file hub's and the
/// canvas hub's, and the network service's handshake importing the
/// daemon's.
const PROTOS: [&str; 4] =
	["proto/daemon.proto", "proto/canvas.proto", "proto/files.proto", "proto/remote.proto"];

fn main() {
	protocol();
	icon();
	exports();
	pet();
}

/// Sets `cfg(clawdi)` when the `clawdi` feature is on and the target's host
/// opens the pet's window (macOS, Linux, Windows).
fn pet() {
	println!("cargo::rustc-check-cfg=cfg(clawdi)");
	let host = env::var("CARGO_CFG_TARGET_OS")
		.is_ok_and(|os| matches!(os.as_str(), "macos" | "linux" | "windows"));
	if host && env::var_os("CARGO_FEATURE_CLAWDI").is_some() {
		println!("cargo::rustc-cfg=clawdi");
	}
}

/// Links Tern's executables without dyld exports when packaging for Apple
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
	let icon = "assets/icon/tern.ico";
	println!("cargo::rerun-if-changed={icon}");
	if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
		return;
	}
	let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
	let path = manifest.join(icon);
	// A resource script string: backslashes (Windows paths) escaped.
	let quoted = path
		.to_str()
		.expect("a UTF-8 icon path")
		.replace('\\', "\\\\");
	let script = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("tern.rc");
	fs::write(&script, format!("1 ICON \"{quoted}\"\n")).expect("writing tern.rc");
	match embed_resource::compile_for(&script, ["tern"], embed_resource::NONE) {
		CompilationResult::Ok => {},
		result => println!("cargo::warning=tern.exe is built without its icon ({result})"),
	}
}
