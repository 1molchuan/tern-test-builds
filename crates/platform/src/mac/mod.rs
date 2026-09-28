//! AppKit host: windows (native traffic lights integrated into the app's
//! topbar, or frameless, optionally vibrancy-backed and floating), each with
//! a `CAMetalLayer`-backed view, a display-link frame clock and its own app,
//! native menus (per-window menu bar, context menus, Dock menu, status
//! items), an AccessKit adapter per window exposing the app's
//! accessibility tree to `VoiceOver` and other `NSAccessibility` clients,
//! and system drag and drop: each view is an `NSDraggingDestination` for
//! file URLs, URLs and plain text, and the `NSDraggingSource` of the app's
//! own drags out. Dialogs are sheets on the window (`NSOpenPanel`,
//! `NSSavePanel`, `NSAlert`); `NSWorkspace` opens and reveals files and URLs;
//! bundled apps post `UNUserNotificationCenter` notifications; the clipboard
//! is the general `NSPasteboard` (text, HTML, image, file URLs). The Dock
//! tile carries a badge, attention bounces and a progress bar; global
//! shortcuts are Carbon hot keys; power, lock, accent-color and display
//! changes come from `NSWorkspace` and distributed notifications, and
//! `IOKit` power assertions keep the system awake.

mod a11y;
mod app_events;
mod clipboard;
mod dialog;
mod dock;
mod drag;
mod host;
mod input;
mod menu;
mod notify;
mod shell;
mod shortcuts;
mod system;
mod view;
mod window;

pub use host::{Host, Proxy, Window};
pub use window::run;
