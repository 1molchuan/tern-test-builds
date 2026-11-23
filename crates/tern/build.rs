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
//! With `TERN_WEB_PKG` set (release packaging: the directory wasm-pack built
//! `crates/tern-web` into) `tern web serve` serves a shell built into the
//! executable and the browser loads the wasm from build.stencil.so: this
//! copies the JS glue (`stencil_tern_web.js`) to `OUT_DIR` for
//! `include_bytes!`, sets `TERN_WEB_INTEGRITY` to the wasm's Subresource
//! Integrity (`sha384-<base64>`) the page pins it with, and sets
//! `cfg(tern_web_cdn)`. Without it `serve` serves a directory.
//!
//! On Apple targets with `TERN_NO_EXPORTS` set (macOS release packaging,
//! `tools/build/package-tern.sh`; iOS release builds, `tools/ios/build.sh`)
//! `tern` links with `-no_exported_symbols` (stencil-tern-tray's build script
//! does the same for `tern-tray`): no dyld export trie, which stripping the
//! symbol table leaves in place. It goes to this package's binary alone; as
//! a global link argument it reached dependencies' cdylibs too, where
//! ld64.lld refuses it beside rustc's export list.
//!
//! `cfg(cloud)` marks builds that offer Send to cloud: the `cloud` feature on
//! a desktop target (neither wasm nor iOS).

use std::{
	env,
	fs::{self, File},
	io::Read as _,
	path::PathBuf,
};

use embed_resource::CompilationResult;
use sha2::{Digest as _, Sha384};

/// The protocol schema: the daemon's file importing the file hub's and the
/// canvas hub's, and the network service's handshake importing the
/// daemon's.
const PROTOS: [&str; 4] =
	["proto/daemon.proto", "proto/canvas.proto", "proto/files.proto", "proto/remote.proto"];

fn main() {
	protocol();
	icon();
	exports();
	web_shell();
	desktop();
	cloud();
	hosts();
}

/// Sets `cfg(hosts)` on every target but iOS and Android, the ones where Tern
/// runs programs and hosts sessions for windows (what
/// `not(any(target_os = "ios", target_os = "android"))` spelled before).
fn hosts() {
	println!("cargo::rustc-check-cfg=cfg(hosts)");
	if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os != "ios" && os != "android") {
		println!("cargo::rustc-cfg=hosts");
	}
}

/// Whether the target is a desktop: not the web, iOS or Android.
fn is_desktop() -> bool {
	env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|arch| arch != "wasm32")
		&& env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os != "ios" && os != "android")
}

/// Sets `cfg(desktop)` on desktop targets ([`is_desktop`]), what
/// `not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))`
/// spelled before.
fn desktop() {
	println!("cargo::rustc-check-cfg=cfg(desktop)");
	if is_desktop() {
		println!("cargo::rustc-cfg=desktop");
	}
}

/// Sets `cfg(cloud)` when the `cloud` feature is on and the target is a
/// desktop, the hosts that send tabs to cloud machines.
fn cloud() {
	println!("cargo::rustc-check-cfg=cfg(cloud)");
	if is_desktop() && env::var_os("CARGO_FEATURE_CLOUD").is_some() {
		println!("cargo::rustc-cfg=cloud");
	}
}

/// Embeds the web client's glue and the wasm's integrity when
/// `TERN_WEB_PKG` names wasm-pack's output; nothing otherwise.
fn web_shell() {
	println!("cargo::rustc-check-cfg=cfg(tern_web_cdn)");
	println!("cargo::rerun-if-env-changed=TERN_WEB_PKG");
	let Some(pkg) = env::var_os("TERN_WEB_PKG").filter(|pkg| !pkg.is_empty()) else {
		return;
	};
	let pkg = PathBuf::from(pkg);
	let glue = pkg.join("stencil_tern_web.js");
	let wasm = pkg.join("stencil_tern_web_bg.wasm");
	for file in [&glue, &wasm] {
		println!("cargo::rerun-if-changed={}", file.display());
		assert!(
			file.is_file(),
			"TERN_WEB_PKG is {} but {} is not a file: build the web client there with `wasm-pack \
			 build crates/tern-web --release --target web --no-pack --out-dir DIR`",
			pkg.display(),
			file.display(),
		);
	}
	let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
	fs::copy(&glue, out.join("stencil_tern_web.js"))
		.unwrap_or_else(|error| panic!("copying {}: {error}", glue.display()));
	// Streamed: the wasm is tens of megabytes.
	let mut file =
		File::open(&wasm).unwrap_or_else(|error| panic!("opening {}: {error}", wasm.display()));
	let mut hasher = Sha384::new();
	let mut buf = vec![0; 1 << 20];
	loop {
		match file.read(&mut buf) {
			Ok(0) => break,
			Ok(n) => hasher.update(&buf[..n]),
			Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {},
			Err(error) => panic!("reading {}: {error}", wasm.display()),
		}
	}
	let integrity = data_encoding::BASE64.encode(&hasher.finalize());
	println!("cargo::rustc-env=TERN_WEB_INTEGRITY=sha384-{integrity}");
	println!("cargo::rustc-cfg=tern_web_cdn");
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
