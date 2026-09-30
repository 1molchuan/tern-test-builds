//! Embeds Tern's icon (`assets/icon/tern.ico`) in the Windows executable as
//! icon resource 1: the icon Explorer, pinned taskbar buttons, shortcuts and
//! file-type `DefaultIcon`s (`"<exe>",0`) show. `rc.exe` compiles it on
//! Windows, `llvm-rc` when cross-compiling (cargo-xwin sets it up; `RC` or
//! `RC_<target>` pick another). Without a resource compiler the executable
//! builds without the icon and Cargo prints a warning. Other targets build
//! nothing.

use std::{env, fs, path::PathBuf};

use embed_resource::CompilationResult;

fn main() {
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
