//! OS primitives the UI toolkit shares rather than each crate spelling them,
//! with no windowing host attached: other [`process`]es (signals, exits,
//! sessions), owner-only files, unfollowed opens and symlinks ([`fs`]), the
//! [`user`]'s ids, account, name, host and directories, the Windows
//! [`console`] of a GUI-subsystem program, Windows user SIDs ([`sid`], which
//! [`fs`] needs), the user's [`trash`] and the heap's free [`memory`].
//!
//! None needs a main thread or an event loop: every call runs on any thread.
//! Primitives only the apps need (signals as events, hangups, errno,
//! descriptor flags, paths, network interfaces, the open-file limit, file
//! system watches) live in `stencil-os`.

#[cfg(not(any(
	target_os = "macos",
	target_os = "ios",
	target_os = "android",
	windows,
	target_os = "linux",
	wasm
)))]
compile_error!("stencil-sys supports macOS, iOS, Android, Windows, Linux and wasm32 only");

pub mod console;
pub mod fs;
/// Translations for system errors.
pub mod i18n;
pub mod memory;
pub mod process;
#[cfg(windows)]
pub mod sid;
pub mod trash;
pub mod user;
