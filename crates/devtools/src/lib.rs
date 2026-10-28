//! Chrome-style developer tools for [`stencil_ui`] documents.
//!
//! Every app on `stencil-window` gets them: ⌥⌘I (Ctrl+Shift+I off macOS) or
//! F12 opens a devtools window beside the inspected one (apps with their own
//! keymap bind the toggle there), `devtools` does it in a
//! scenario. The window is itself a stencil-ui document ([`Devtools`]) with
//! Chrome's panels carried over to the engine:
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
//! | Device toolbar ([`device`]) | the inspected viewport | size and scale |
//!
//! # Architecture
//!
//! The inspected document's driver owns an [`Inspector`] (the agent, like
//! Chrome's renderer-side `DevTools` agent); the devtools window owns a
//! [`Devtools`] (the front-end). Both run on the UI thread and share one
//! [`Link`]:
//!
//! ```text
//!  devtools window                         inspected window
//!  ───────────────                         ────────────────
//!  Devtools (handlers) ──Request──▶ Link ──▶ Inspector::serve(&mut dyn Target)
//!         ▲                         │                  │ applies requests to the
//!         │                         │                  │ document, publishes
//!  Devtools::refresh ◀──wake── Model ◀─────────────────┘ what the panels show
//! ```
//!
//! Handlers queue a [`Request`] and wake the inspected driver; after its next
//! update the driver calls [`Inspector::serve`], which applies the requests
//! through [`Target`] (the driver's view of the document and the app) and
//! republishes the [`Model`] parts the visible panels need, then wakes the
//! devtools window, whose [`Devtools::refresh`] renders them. The agent's own
//! writes (the highlight [`overlay`]) do not count as document changes, and
//! busy documents republish at most every few frames.
//!
//! Each domain module holds both sides: its `Model`, `Request` and agent
//! `State` (`serve`, `publish`) next to its `view` (the panel).

#![cfg(not(target_arch = "wasm32"))]

pub mod a11y;
pub mod agent;
pub mod animations;
pub mod application;
pub mod audits;
pub mod console;
pub mod device;
pub mod edits;
pub mod elements;
pub mod layers;
pub mod link;
pub mod memory;
pub mod node;
pub mod overlay;
pub mod perf;
pub mod recorder;
pub mod rendering;
pub(crate) mod rows;
pub mod sources;
pub mod styles;
pub mod target;
#[cfg(test)]
pub(crate) mod testing;
pub mod view;

pub use agent::{Core, Cx, Inspector, Level, Log};
pub use link::{DrawerTab, Link, Model, Request, SideTab, Tab, View};
pub use target::{Clock, FrameStats, GpuMemory, Media, Target};
pub use view::{Devtools, Effect};
