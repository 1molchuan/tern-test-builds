//! Tern: a native multiplexing terminal on the Stencil engine and design
//! system.
//!
//! Tabs of split panes, each a shell on a pseudoterminal parsed by
//! `stencil-term` and drawn by `stencil-termview`, the window the terminal
//! under a tab bar (four layouts: rail, float, tiles, studio), the focused
//! pane's directory, running command, the machine's meters and AI usage in
//! a widget bar on request ([`widgets`], [`usage`]), a
//! ⌘K palette over every command, find in
//! scrollback, shell-integration alerts (bells and long commands finishing
//! out of sight), a native zsh prompt (the user's powerlevel10k config or a
//! built-in style, drawn as a bar that never wraps on resize) and keyboard
//! control of splits, focus and zoom.
//!
//! [`daemon`] keeps the programs running between windows; [`device`] is the
//! key a client without `~/.ssh` (iOS) signs in to remote hosts with
//! (`stencil-sshkey` reads and checks the OpenSSH keys and signatures);
//! `account` is the Stencil account a desktop window may sign in with
//! (OAuth with PKCE, the session in the secret store; `view::account`
//! shows it), and `update` keeps a packaged desktop
//! Tern on the newest build.stencil.so build (`view::update` shows it),
//! and `cloud` sends a checkout to a cloud.stencil.so machine and
//! connects to it (`view::cloud` shows it);
//! `managed` installs omp, ovnfs and ABKit, keeps them updated and puts
//! them on `PATH` (ABKit where omp and Tern look for it) once the user asks
//! (`view::managed` shows them), and `omp` runs omp for Tern's programs;
//! `acp` is `tern acp`, the native chat with an ACP agent in a pane;
//! `firstrun` moves a downloaded macOS bundle to Applications
//! (`view::relocate` asks) and integrates a Linux tarball with the desktop;
//! `crashlog` writes a Windows panic where the user can find it;
//! `crash` fills and sends crash reports (Settings › Advanced › Send crash
//! reports);
//! `tray` is `tern tray`, the daemon's icon in the menu bar or system tray
//! with no window open;
//! [`changelog`] the release notes a launch shows after an update.
//! [`layout`] is the split tree, [`session`] the tabs, panes and their
//! programs, [`profile`] the baked-in setup (font, glass, shell),
//! [`themes`] omp's themes that tint the terminal and the chrome,
//! [`settings`] what persists, [`paste`] what a paste sends (kitty's
//! `paste_actions`), [`inbox`] what panes did out of
//! sight (the needs-attention inbox), [`gitinfo`] the branch and changes of
//! each visible pane's directory (read off the UI thread), [`view`] the
//! document; `web` boots it in a browser tab (wasm32), its panes in the
//! daemon `tern web serve` fronts.

// The phone shell's `state` JSON (`view/world.rs`) nests deeper than
// `json!`'s default limit.
#![recursion_limit = "256"]

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod account;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod acp;
#[cfg(not(target_arch = "wasm32"))]
pub mod activity;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod agents;
pub mod attention;
pub mod browse;
pub mod canvas;
pub mod changelog;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod cloud;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod completion;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod crash;
#[cfg(windows)]
pub mod crashlog;
pub mod daemon;
#[cfg(not(target_arch = "wasm32"))]
pub mod device;
#[cfg(not(target_arch = "wasm32"))]
pub mod entry;
pub mod files;
pub mod filetree;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod firstrun;
pub mod gitinfo;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpu;
pub mod inbox;
pub mod layout;
pub mod limits;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod managed;
pub mod notebook;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod omp;
pub mod paste;
pub mod pathlink;
mod pb;
pub mod plugins;
pub mod profile;
pub mod profiling;
pub mod program;
pub mod pulls;
#[cfg(not(target_arch = "wasm32"))]
pub mod push;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod sandbox;
#[cfg(not(target_arch = "wasm32"))]
pub mod sealed;
pub mod session;
pub mod settings;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub mod snippet;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub mod ssh;
#[cfg(not(target_arch = "wasm32"))]
pub mod syntaxes;
pub mod themes;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod tray;
pub mod unwind;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod update;
pub mod usage;
pub mod view;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod widgets;

/// The release this build is, else the crate's version.
///
/// `TERN_VERSION` is baked in by
/// `tools/build/package-tern.sh` from the release tag. It is what Preferences,
/// the update toast, `TERM_PROGRAM_VERSION` and the `User-Agent` name.
pub const VERSION: &str = match option_env!("TERN_VERSION") {
	Some(version) if !version.is_empty() => version,
	_ => env!("CARGO_PKG_VERSION"),
};

/// The commit this build was made from (`TERN_BUILD_COMMIT`); `None` for a
/// development build.
///
/// Baked in by
/// `tools/build/package-tern.sh`. The
/// updater asks for other commits' builds, and the session daemon tells
/// windows its own ([`daemon::wire::Reply::Welcome`]).
pub fn commit() -> Option<&'static str> {
	option_env!("TERN_BUILD_COMMIT").filter(|c| !c.is_empty())
}

/// A commit's first seven characters.
pub fn short_commit(commit: &str) -> &str {
	commit.get(..7).unwrap_or(commit)
}

/// This build: `0.1.0 (abc1234)`, or `0.1.0 · Development build` without a
/// baked commit ([`commit`]).
pub fn this_build() -> String {
	commit().map_or_else(
		|| format!("{VERSION} · Development build"),
		|commit| format!("{VERSION} ({})", short_commit(commit)),
	)
}

/// The path a shell runs this build of `tern` by; `None` when the system
/// can't say or it isn't UTF-8.
///
/// The `tern acp` chats Tern starts in panes run it, so they need no `tern`
/// on the pane's `PATH` (a local or development build puts none there) and
/// are this build. It is this executable, except on Windows when the
/// console launcher `tern.com` is beside it: `tern.exe` is a GUI-subsystem
/// program that cmd and PowerShell neither wait for nor hand their console
/// (`crates/tern-console`), so a chat run as `tern.exe` ends at once.
pub fn exe() -> Option<&'static str> {
	static EXE: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
		let exe = std::env::current_exe().ok()?;
		#[cfg(windows)]
		let exe = {
			let launcher = exe.with_file_name("tern.com");
			if launcher.is_file() { launcher } else { exe }
		};
		exe.into_string().ok()
	});
	EXE.as_deref()
}

/// Tern's diagnostics identity on top of `config`.
///
/// A profile records gitoxide's coarse spans too, and a desktop Tern's
/// panics leave crash reports (`crash`). Every Tern process starts its
/// diagnostics with it (`#[app(trace)]`, which the web client's shares, and
/// `entry`).
pub const fn trace(config: stencil_trace::Config<'_>) -> stencil_trace::Config<'_> {
	crash_reports(config.with_profile("gix=info"))
}

/// `config` with Tern's crash reports ([`crash::hooks`]).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const fn crash_reports(config: stencil_trace::Config<'_>) -> stencil_trace::Config<'_> {
	config.with_crash_reports(crash::hooks())
}

/// `config`: no crash reports where Tern can't send them.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
const fn crash_reports(config: stencil_trace::Config<'_>) -> stencil_trace::Config<'_> {
	config
}

/// The allocator of the libraries Tern ships as (Android's `libtern.so`, a
/// macOS bundle's `libtern.dylib`), as `main.rs` declares it for the binary.
#[cfg(any(target_os = "android", tern_dylib))]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Tags mimalloc's OS memory `VM_MEMORY_APPLICATION_SPECIFIC_1` (240).
///
/// Its default tag, 100, is `VM_MEMORY_IOACCELERATOR`, so `vmmap`,
/// `footprint` and Instruments would count the Rust heap as GPU memory.
/// mimalloc reads the tag on every mmap, so it must be set before the
/// first arena is reserved, i.e. before the first Rust allocation. That
/// can precede `main` (std runtime setup, other crates' static
/// initializers), so the image that allocates through mimalloc runs this
/// as a Mach-O static initializer: the `tern` binary (`main.rs`), or a
/// macOS bundle's `libtern.dylib` (`tern_main`); mimalloc's own
/// constructor reserves nothing by default.
#[cfg(target_vendor = "apple")]
pub extern "C" fn tag_mimalloc_memory() {
	// SAFETY: `mi_option_set` only stores an option value; it is safe to
	// call at any time, including before mimalloc's init.
	unsafe { libmimalloc_sys::mi_option_set(libmimalloc_sys::mi_option_os_tag, 240) };
}

/// [`tag_mimalloc_memory`] as a Mach-O static initializer of
/// `libtern.dylib`: dyld runs it as it loads the library, before any of its
/// code.
#[cfg(all(tern_dylib, target_vendor = "apple"))]
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static TAG_MIMALLOC_MEMORY: extern "C" fn() = tag_mimalloc_memory;

/// Tern's entry point in a macOS bundle.
///
/// Tern's code there is this library, built as `libtern.dylib` with
/// `cfg(tern_dylib)` (`tools/build/package-tern.sh`), which
/// `Tern.app/Contents/MacOS/tern` and the helper `Tern Daemon.app`'s
/// executable, both `tern-loader` (`crates/tern-loader`), load from
/// `Contents/Frameworks` and run this as their `main`: two apps of their own
/// identity share one copy of Tern.
///
/// Runs [`entry::main`] as a binary's `main` would: a panic that reaches it
/// ends the process with 101, since it cannot unwind into the loader, whose
/// standard library is another copy; this library's standard output, which
/// the loader's exit does not flush, is flushed first.
#[cfg(tern_dylib)]
#[unsafe(no_mangle)]
#[expect(
	clippy::no_mangle_with_rust_abi,
	reason = "tern-loader, built by the same compiler in the same build, calls it as `fn() -> \
	          ExitCode`"
)]
pub fn tern_main() -> std::process::ExitCode {
	let code =
		std::panic::catch_unwind(entry::main).unwrap_or_else(|_| std::process::ExitCode::from(101));
	let _ = std::io::Write::flush(&mut std::io::stdout());
	code
}

/// Tern on Android: the `NativeActivity` loads this library as `libtern.so`
/// (`tools/android/build.sh`) and calls this on a thread of its own, which
/// runs Tern's window as `tern` with no arguments does.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[expect(
	clippy::no_mangle_with_rust_abi,
	reason = "android-activity declares it `extern \"Rust\"`"
)]
fn android_main(activity: stencil_platform::android::AndroidApp) {
	stencil_platform::android::init(activity, c"tern");
	let _ = view::app::main();
}
