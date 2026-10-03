//! The Wayland host: toplevel windows on any compositor that speaks
//! `xdg-shell`, driven from one event loop on the main thread.
//!
//! The connection goes through the system libwayland (loaded at run time),
//! so the GPU presents to it directly: [`wayland_display`] hands its
//! `wl_display` to the renderer, and each window's `wl_surface` backs a
//! Vulkan or EGL swapchain. Frames follow the compositor's frame callbacks;
//! sizes and scales follow `xdg_toplevel` configures, fractional scales
//! (`wp_fractional_scale_v1` with `wp_viewporter`) or integer buffer
//! scales. Decorations are negotiated through `zxdg_decoration_manager_v1`
//! where the compositor offers it: integrated chrome asks for server-side
//! ones, `Chrome::Client` for client-side ones (`Host::request_decorations`
//! switches at run time), and the compositor decides (client-side where it
//! lacks the protocol). Client-side windows are the app's to
//! title (its `app-region: drag` areas move them, its controls minimize,
//! maximize and close them); unless frameless they get a GTK-like frame
//! while they float (see `frame`): libadwaita's shadow on subsurfaces below
//! the window, drawn into shared memory, resize handles in a band outside
//! the edges, and rounded corners the app clips its content to, all kept
//! out of the window geometry. Frameless and tiled windows resize from a
//! thin band inside their edges. Windows with a material are translucent;
//! compositors with `ext_background_effect_v1` blur behind them (the blur
//! region carves out the rounded corners). Keys go through xkbcommon (keymap,
//! compose sequences, client-side repeat); text input through
//! `zwp_text_input_v3`; cursors through `wp_cursor_shape_v1` or the cursor
//! theme; the clipboard and drag and drop through the data device. Windows
//! carry the app icon through `xdg_toplevel_icon_v1` where the compositor
//! has it; elsewhere docks find it through the app id, the desktop entry's
//! `StartupWMClass` and the `hicolor` theme icon registration installs.
//!
//! Host services beyond the compositor go through the desktop's command
//! line tools: `xdg-open` and the file manager's D-Bus interface (`gdbus`),
//! `gio trash`, `notify-send`, `zenity` or `kdialog`, `secret-tool`,
//! `xdg-mime`; the appearance, reduced motion and the accent color come from
//! the settings portal (`gdbus`). Web views (see `web`) are pages of WPE
//! WebKit, else WebKitGTK 4.1, loaded at run time when installed, drawn on
//! subsurfaces of the window; the engine's GLib main context runs inside
//! this loop, and both engines' pages are driven
//! ([`Host::webview_call`](crate::Host::webview_call): scripts, captures,
//! PDFs, trusted input, cookies, dialogs, downloads, policies) like the
//! macOS host's. What Wayland and the desktop have no equivalent for (Dock and
//! tray menus, badges, progress, global shortcuts, idle time, the cursor's
//! screen position, sharing, accessibility through AT-SPI) is a documented
//! no-op or [`HostError::Unsupported`](crate::HostError::Unsupported).

pub mod associations;
mod conn;
mod cursor;
mod data;
mod desktop;
mod dialog;
mod dispatch;
mod frame;
mod host;
mod keyboard;
pub mod secrets;
mod shared;
pub mod spelling;
mod web;
mod window;

pub use conn::wayland_display;
pub use host::{Host, Proxy, Window};
pub use shared::run;

/// Seconds on `CLOCK_MONOTONIC`, the clock of the compositor's timestamps.
pub fn now() -> f64 {
	let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
	// SAFETY: `time` is writable; `CLOCK_MONOTONIC` always exists.
	unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
	time.tv_sec as f64 + time.tv_nsec as f64 / 1e9
}

/// The host time ([`now`]) of a compositor timestamp `ms` (`CLOCK_MONOTONIC`
/// in wrapping 32-bit milliseconds), or `None` when it is not within 10 s
/// of now (a compositor on another clock).
pub fn event_time(ms: u32) -> Option<f64> {
	let now = now();
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "the compositor's wrapping milliseconds"
	)]
	let low = (now * 1000.0) as u64 as u32;
	#[expect(clippy::cast_possible_wrap, reason = "signed distance on the wrapping clock")]
	let behind = low.wrapping_sub(ms) as i32;
	(behind.abs() <= 10_000).then(|| now - f64::from(behind) / 1000.0)
}
