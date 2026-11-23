//! OS primitives for the apps (remote hosting, terminals, file watching) that
//! the UI toolkit does not need: Unix [`signal`]s as events and the terminal
//! going away ([`hangup`]), [`errno`], descriptor flags ([`fd`]), program
//! lookup, raw path bytes and `file://` URLs ([`path`]), interface addresses
//! ([`net`]), the process's open-file limit on Unix ([`open_files`]), the
//! process macOS holds responsible for a program's privacy permissions
//! ([`responsibility`]), sshd's `StrictModes` rule for who could have
//! written a file ([`strict`]) and file system [`watch`]es.
//!
//! None needs a main thread or an event loop: every call runs on any thread,
//! and watches deliver on threads of their own. The toolkit's share of OS
//! primitives lives in `stencil-sys`.

#[cfg(not(any(
	target_os = "macos",
	target_os = "ios",
	target_os = "android",
	windows,
	target_os = "linux",
	target_arch = "wasm32"
)))]
compile_error!("stencil-os supports macOS, iOS, Android, Windows, Linux and wasm32 only");

#[cfg(unix)]
pub mod errno;
#[cfg(unix)]
pub mod fd;
#[cfg(not(target_arch = "wasm32"))]
pub mod hangup;
#[cfg(not(target_arch = "wasm32"))]
pub mod net;
#[cfg(unix)]
pub mod open_files;
pub mod path;
#[cfg(target_os = "macos")]
pub mod responsibility;
#[cfg(unix)]
pub mod signal;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub mod strict;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod watch;
