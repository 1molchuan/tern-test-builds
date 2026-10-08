//! AppKit host: windows (native traffic lights integrated into the app's
//! topbar or hidden for the app's own, or frameless, optionally
//! vibrancy-backed and floating), each with a `CAMetalLayer`-backed view, a
//! display-link frame clock and its own app,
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
//! `IOKit` power assertions keep the system awake. Secure Keyboard Entry
//! (Carbon `EnableSecureEventInput`) hides keystrokes from other processes
//! while the app is active and a window asks. Sharing goes through
//! `NSSharingServicePicker` (popover and standard Share menu row); URL
//! schemes and file types register with Launch Services, through a
//! generated launcher bundle for unbundled binaries. A listen-only
//! `CGEventTap` reports key downs and scrolls anywhere (the global input
//! monitor); privacy permissions are read and asked for through
//! `AXIsProcessTrusted` and Quartz's access checks; sounds play through
//! `AVAudioPlayer`; the main app's login item is `SMAppService.mainApp`.
//!
//! Input: the mouse and trackpad are [`Pointer::MOUSE`](crate::Pointer::MOUSE)
//! (trackpad clicks and two-finger scrolls, with finger and momentum
//! phases, are mouse events); tablet pens report
//! [`PointerKind::Pen`](crate::PointerKind::Pen) with their pressure, tilt
//! and device id (mouse events carrying tablet points, `tabletPoint:`), and
//! a pen leaving proximity is a `PointerLeave`. Trackpad gestures arrive
//! as AppKit recognizes them: pinch (`Magnify`) and rotation (`Rotate`)
//! with their phases, two-finger double tap (`SmartMagnify`), discrete
//! swipes (`Swipe`, when "swipe between pages" uses three fingers; the
//! two-finger kind is a phased horizontal `Scroll`) and Force Touch
//! pressure stages (`Pressure`, during a press). Macs have no touch
//! screens: `PointerKind::Touch` and `PointerCancel` never arrive.

mod a11y;
pub mod agent;
mod app_events;
pub mod associations;
mod clipboard;
mod cursor;
mod dialog;
mod dock;
mod drag;
mod global_input;
mod host;
mod input;
mod keyboard;
mod keys;
mod menu;
mod notify;
pub mod permission;
pub mod secrets;
mod secure_input;
mod share;
mod shell;
mod shortcuts;
mod sound;
pub mod spelling;
mod system;
mod view;
mod webcall;
mod webcapture;
mod webinput;
mod webstore;
mod webview;
mod window;

pub use host::{Host, Proxy, Window};
pub use keyboard::keyboard_layout;
pub use window::run;
