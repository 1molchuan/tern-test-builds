//! OS primitives for the apps (remote hosting, terminals, file watching) that
//! the UI toolkit does not need: async I/O in a `stencil-thread` quality of
//! service class (a shared tokio runtime per class, [`io`], with [`unblock`],
//! [`block_on`] and [`lookup`]; child [`mod@process`]es; [`bounded`] helper
//! output), Unix [`signal`]s as events and the terminal
//! going away ([`hangup`]), [`errno`], descriptor flags and passing
//! descriptors to another process ([`fd`]), program
//! lookup, raw path bytes and `file://` URLs ([`path`]), interface addresses
//! ([`net`]), the process's open-file limit on Unix ([`open_files`]), the
//! process macOS holds responsible for a program's privacy permissions
//! ([`responsibility`]), sshd's `StrictModes` rule for who could have
//! written a file ([`strict`]) and file system [`watch`]es.
//!
//! None needs a main thread or an event loop: every call runs on any thread,
//! and watches deliver on threads of their own. The toolkit's share of OS
//! primitives lives in `stencil-sys`, so its threads pull in no tokio.

#[cfg(not(any(
	target_os = "macos",
	target_os = "ios",
	target_os = "android",
	windows,
	target_os = "linux",
	wasm
)))]
compile_error!("stencil-os supports macOS, iOS, Android, Windows, Linux and wasm32 only");

#[cfg(native)]
pub mod bounded;
#[cfg(unix)]
pub mod errno;
#[cfg(unix)]
pub mod fd;
#[cfg(native)]
pub mod hangup;
/// Translations for OS errors and permission warnings.
pub mod i18n;
#[cfg(native)]
pub mod net;
#[cfg(unix)]
pub mod open_files;
pub mod path;
#[cfg(native)]
pub mod process;
#[cfg(target_os = "macos")]
pub mod responsibility;
#[cfg(native)]
mod runtime;
#[cfg(unix)]
pub mod signal;
#[cfg(all(unix, hosts))]
pub mod strict;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod watch;

#[cfg(native)]
pub use runtime::{block_on, io, lookup, unblock, unblock_long};
