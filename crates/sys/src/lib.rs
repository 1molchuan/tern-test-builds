//! OS primitives the workspace's crates share rather than each spelling them,
//! with no windowing host attached: other [`process`]es (signals, exits,
//! sessions), Unix [`signal`]s as events and the terminal going away
//! ([`hangup`]), [`errno`], owner-only files, unfollowed opens and symlinks
//! ([`fs`]), descriptor flags ([`fd`]), program lookup, raw path bytes and
//! `file://` URLs ([`path`]), interface addresses ([`net`]), the [`user`]'s
//! ids, account, name, host and directories, the Windows [`console`] of a
//! GUI-subsystem program, the process's open-file limit on Unix
//! ([`open_files`]), the user's [`trash`] and file system [`watch`]es.
//!
//! None needs a main thread or an event loop: every call runs on any thread,
//! and watches deliver on threads of their own.

#[cfg(not(any(
	target_os = "macos",
	target_os = "ios",
	target_os = "android",
	windows,
	target_os = "linux",
	target_arch = "wasm32"
)))]
compile_error!("stencil-sys supports macOS, iOS, Android, Windows, Linux and wasm32 only");

pub mod console;
#[cfg(unix)]
pub mod errno;
#[cfg(unix)]
pub mod fd;
pub mod fs;
#[cfg(not(target_arch = "wasm32"))]
pub mod hangup;
#[cfg(not(target_arch = "wasm32"))]
pub mod net;
#[cfg(unix)]
pub mod open_files;
pub mod path;
pub mod process;
#[cfg(unix)]
pub mod signal;
#[cfg(windows)]
pub mod sid;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub mod strict;
pub mod trash;
pub mod user;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod watch;
