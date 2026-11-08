//! Chrome-style developer tools for [`stencil_ui`] documents.
//!
//! An app on `stencil-window` gets them by registering the [`Devtools`]
//! extension (`#[app(extensions = [..., stencil_devtools::Devtools])]`):
//! ⌥⌘I (Ctrl+Shift+I off macOS) or F12 opens a devtools window beside the
//! inspected one (apps with their own keymap bind the toggle there,
//! [`toggle`]), `devtools` does it in a scenario. The window is itself a
//! stencil-ui document ([`Front`]) with Chrome's panels carried over to the
//! engine:
//!
//! | panel | shows | edits |
//! |---|---|---|
//! | Elements ([`elements`]) | the DOM tree, breadcrumbs, search, picker, layout overlays, listeners, node properties | attributes, text, classes, removal (undoable) |
//! | Styles / Computed ([`styles`]) | matched rules in cascade order, overridden declarations, inherited sections, box model, animated values | declarations, rules, forced states (`:hov`), classes (`.cls`) |
//! | Console ([`console`]) | the app's `tracing` log and a Luau REPL with `$0`, `$()`, `$$()` and a document API | anything the API reaches |
//! | Sources ([`sources`]) | every stylesheet and Luau snippet | sheets (applied live, saved to disk when found) |
//! | Performance ([`perf`]) | frame timings by phase, live monitor, Perfetto traces | — |
//! | Memory ([`memory`]) | node, listener, image and sheet counts; detached subtrees | — |
//! | Application ([`application`]) | the app's state, menus, system integration, web views | — |
//! | Layers ([`layers`]) | the compositing layers of the last frame | — |
//! | Accessibility ([`a11y`]) | the accessibility tree assistive technology reads | — |
//! | Audits ([`audits`]) | accessibility, contrast and performance issues | — |
//! | Recorder ([`recorder`]) | interactions recorded as scenario steps | replay, export |
//! | Animations ([`animations`], drawer) | running transitions, keyframes and `animate()` effects | pause, seek, speed |
//! | Rendering ([`rendering`], drawer) | paint and layout flashing, layer borders, a frame meter | emulated media features |
//! | Device toolbar ([`device`]) | the inspected viewport | size, scale, touch (the mouse as fingers) |
//!
//! With or without the devtools window, the extension also runs an
//! [FPS meter](fps) in the document (`fps [on|off]`, or [`fps::toggle`] from
//! an app's own commands). The meter is all this crate builds on the web
//! (wasm32), where an app drives it from its own frame tick ([`fps::tick`]).
//!
//! # Architecture
//!
//! The inspected document's [`Devtools`] extension owns an [`Inspector`]
//! (the agent, like Chrome's renderer-side `DevTools` agent); the devtools
//! window owns a [`Front`] (the front-end). Both run on the UI thread and
//! share one [`Link`]:
//!
//! ```text
//!  devtools window                         inspected window
//!  ───────────────                         ────────────────
//!  Front (handlers) ──Request──▶ Link ──▶ Inspector::serve(&mut dyn Driver)
//!         ▲                         │                  │ applies requests to the
//!         │                         │                  │ document, publishes
//!  Front::refresh ◀──wake── Model ◀────────────────────┘ what the panels show
//! ```
//!
//! Handlers queue a [`Request`] and wake the inspected driver; after its next
//! update the driver serves its extensions, and [`Devtools`] calls
//! [`Inspector::serve`], which applies the requests through the
//! [`Driver`](stencil_window::Driver) (the driver's view of the document and
//! the app) and republishes the [`Model`] parts the visible panels need,
//! then wakes the devtools window, whose [`Front::refresh`] renders them.
//! The agent's own writes (the highlight [`overlay`]) do not count as
//! document changes, and busy documents republish at most every few frames.
//!
//! Each domain module holds both sides: its `Model`, `Request` and agent
//! `State` (`serve`, `publish`) next to its `view` (the panel).
//!
//! # Features
//!
//! All on by default: `sources` builds the Sources panel and its Changes
//! drawer (code views from `stencil-code`); `console-luau` builds the
//! Console's Luau REPL (mlua), without which the Console shows the log only;
//! `webview` introspects the document's web views (`stencil-webview`: the
//! Application panel's list, the Elements tree's badge and properties row).

#[cfg(not(target_arch = "wasm32"))]
pub mod a11y;
#[cfg(not(target_arch = "wasm32"))]
pub mod agent;
#[cfg(not(target_arch = "wasm32"))]
pub mod animations;
#[cfg(not(target_arch = "wasm32"))]
pub mod application;
#[cfg(not(target_arch = "wasm32"))]
pub mod audits;
#[cfg(not(target_arch = "wasm32"))]
pub mod console;
#[cfg(not(target_arch = "wasm32"))]
pub mod device;
#[cfg(not(target_arch = "wasm32"))]
pub mod edits;
#[cfg(not(target_arch = "wasm32"))]
pub mod elements;
#[cfg(not(target_arch = "wasm32"))]
pub mod extension;
pub mod fps;
#[cfg(not(target_arch = "wasm32"))]
pub mod layers;
#[cfg(not(target_arch = "wasm32"))]
pub mod link;
#[cfg(not(target_arch = "wasm32"))]
pub mod memory;
#[cfg(not(target_arch = "wasm32"))]
pub mod node;
#[cfg(not(target_arch = "wasm32"))]
pub mod overlay;
#[cfg(not(target_arch = "wasm32"))]
pub mod perf;
#[cfg(not(target_arch = "wasm32"))]
pub mod recorder;
#[cfg(not(target_arch = "wasm32"))]
pub mod rendering;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod rows;
#[cfg(all(feature = "sources", not(target_arch = "wasm32")))]
pub mod sources;
#[cfg(not(target_arch = "wasm32"))]
pub mod styles;
#[cfg(not(target_arch = "wasm32"))]
pub mod target;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod testing;
#[cfg(not(target_arch = "wasm32"))]
pub mod view;

#[cfg(not(target_arch = "wasm32"))]
pub use agent::{Core, Cx, Inspector, Level, Log};
#[cfg(not(target_arch = "wasm32"))]
pub use extension::{Devtools, NAME, toggle};
#[cfg(not(target_arch = "wasm32"))]
pub use link::{DrawerTab, Link, Model, Request, SideTab, Tab, View};
#[cfg(not(target_arch = "wasm32"))]
pub use target::FrameStats;
#[cfg(not(target_arch = "wasm32"))]
pub use view::{Effect, Front};

/// The attribute marking the devtools' own DOM in the inspected document:
/// the [overlay](overlay)'s root (`overlay`), the [FPS meter](fps) (`fps`).
pub const ATTR: &str = "data-devtools";
