//! Win32 host: one per-monitor-DPI-aware window with the native title bar
//! (dark when apps use the dark theme), a DXGI swapchain on its client area,
//! and a frame clock that ticks on display refreshes (`DwmFlush`) while
//! frames are requested. Input comes from window messages, typing and IME
//! composition from `WM_CHAR` and IMM32, tooltips from a common-controls
//! tooltip. Menus are native `HMENU`s: the window's menu bar (with its
//! accelerators matched against unconsumed key-downs), context menus from
//! `TrackPopupMenuEx`, and the menu of a notification-area (tray) icon
//! added with `Shell_NotifyIconW`; there is no Dock menu. Accessibility is
//! a UI Automation provider (AccessKit's Windows adapter) answering
//! `WM_GETOBJECT`: Narrator and other screen readers read the app's
//! accessibility tree and drive it with UI Automation actions. Drag and
//! drop goes through OLE on the window's thread (a single-threaded
//! apartment): the window is an `IDropTarget` reporting files (`CF_HDROP`),
//! text and URLs dragged onto it, with the shell drawing the source's drag
//! image, and `Host::start_drag` runs `DoDragDrop` with a shell data object
//! and drag image. File dialogs are the shell's common item dialogs and
//! message boxes task dialogs, run modally after the app callback; shell
//! services go through `ShellExecuteW`, `SHOpenFolderAndSelectItems` and
//! `IFileOperation`; notifications are `WinRT` toasts under an
//! `AppUserModelID` of the app's id; the clipboard carries
//! text, HTML (`CF_HTML`), images (PNG and DIBs) and files (`CF_HDROP`).
//! The taskbar button takes progress and a GDI-drawn badge overlay from
//! `ITaskbarList3` once `TaskbarButtonCreated` arrives, and flashes with
//! `FlashWindowEx`; recent documents go through `SHAddToRecentDocs` and
//! `IApplicationDestinations`; global shortcuts are the window's hot keys
//! (`WM_HOTKEY`); second launches, sleep and wake (`WM_POWERBROADCAST`),
//! session lock (`WM_WTSSESSION_CHANGE`), accent-color and display changes
//! arrive as window messages. Spell checking is `ISpellChecker` on its own
//! thread (see `spelling`); secrets live in Credential Manager and encryption
//! uses DPAPI (see `secrets`). Sharing opens the share sheet through
//! `IDataTransferManagerInterop` (see `share`); URL schemes and file types
//! register per user under `HKCU\Software\Classes`, opens arriving on the
//! command line (see `associations`).
//!
//! Where AppKit supplies behavior the macOS host relies on, this host
//! follows Windows and Chrome-on-Windows conventions instead: Ctrl is the
//! shortcut key ([`Modifiers::cmd`](crate::Modifiers::cmd)), the text-field
//! key bindings and Edit-menu equivalents come from
//! [`conventions`](crate::conventions), wheel notches scroll the system's
//! lines at Chrome's 100/3 px per line, F11 toggles full screen, and the
//! app's topbar drags the window like a caption.

mod a11y;
mod app_events;
pub mod associations;
mod clipboard;
mod clock;
mod dialog;
mod drag;
mod host;
mod ime;
mod input;
mod menu;
mod notify;
pub mod secrets;
mod share;
mod shell;
mod shortcuts;
pub mod spelling;
mod system;
mod taskbar;
mod tooltip;
mod tray;
mod window;

pub use host::{Host, Proxy};
pub use window::run;
