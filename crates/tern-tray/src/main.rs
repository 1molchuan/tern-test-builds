//! `tern-tray`: the session daemon's menu bar icon as an app of its own,
//! the executable of a macOS bundle's helper app
//! `Tern.app/Contents/Helpers/Tern Tray.app` (`tern bundle --helper`).
//!
//! It is `tern tray` ([`stencil_tern::tray`]) and nothing else of Tern: it
//! talks to the daemon over its socket and starts Tern.app for windows and
//! daemons. The tray uses `AppKit`, and macOS takes an `AppKit` process for
//! the app whose bundle holds its executable: run from Tern.app it would
//! check in as Tern, and opening Tern would activate it instead of opening
//! a window. Elsewhere (Windows, Linux, a development build) the daemon
//! runs `tern tray`.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn main() -> ExitCode {
	use stencil_window::App as _;
	stencil_platform::set_app_identity(stencil_tern::view::Tern::identity());
	stencil_trace::init(stencil_tern::trace(stencil_trace::Config::new(
		"Tern",
		stencil_tern::tray::LOG,
	)));
	stencil_tern::i18n::init_locale(&stencil_tern::settings::Settings::saved_language());
	let outcome = stencil_tern::tray::main();
	stencil_trace::flush();
	outcome
}

/// Phones show no tray icon.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn main() -> ExitCode {
	ExitCode::FAILURE
}
