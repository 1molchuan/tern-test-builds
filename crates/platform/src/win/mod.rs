//! Win32 host: one per-monitor-DPI-aware window with the native title bar
//! (dark when apps use the dark theme), a DXGI swapchain on its client area,
//! and a frame clock that ticks on display refreshes (`DwmFlush`) while
//! frames are requested. Input comes from window messages, typing and IME
//! composition from `WM_CHAR` and IMM32, tooltips from a common-controls
//! tooltip.
//!
//! Where AppKit supplies behavior the macOS host relies on, this host
//! follows Windows and Chrome-on-Windows conventions instead: Ctrl is the
//! shortcut key ([`Modifiers::cmd`](crate::Modifiers::cmd)), the text-field
//! key bindings and Edit-menu equivalents come from
//! [`conventions`](crate::conventions), wheel notches scroll the system's
//! lines at Chrome's 100/3 px per line, F11 toggles full screen, and the
//! app's topbar drags the window like a caption.

mod clipboard;
mod clock;
mod host;
mod ime;
mod input;
mod tooltip;
mod window;

pub use host::{Host, Proxy};
pub use window::run;
