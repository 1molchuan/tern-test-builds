//! Retained UI toolkit: a DOM-shaped document styled by real CSS.
//!
//! A [`Document`] is a tree of element and text nodes (`html > body > …`) built
//! once with the [`ui!`] macro and then mutated in place, like a browser DOM:
//! classes, attributes and inline styles change, nodes move, animations run.
//! Every frame [`Document::update`] runs the pipeline
//!
//! ```text
//! anim::tick ─▶ style::restyle ─▶ layout::layout ─▶ paint::build ─▶ gfx::Scene
//! ```
//!
//! and only redoes the work that dirty flags require. [`Ui`] wraps a document
//! with the event handlers of an app type `A`, so handlers receive the whole
//! app mutably.
//!
//! # Example
//!
//! ```ignore
//! let mut ui = Ui::<App>::new();
//! ui.add_sheet("nav.css", NAV_CSS, 156);
//! let r = ui!(ui, ui.body() =>
//!     <nav class="nav-group">
//!         <button ref=canvas class="nav-row on" on:click={|app: &mut App, _| app.show_canvas()}>"Canvas"</button>
//!     </nav>
//! );
//! ui.toggle_class(r.canvas, "on", false);
//! ```
//!
//! # Architecture
//!
//! Each pipeline stage is a module that owns two state types: a per-node one
//! stored on [`Node`] and a per-document one stored on [`Document`]:
//!
//! | module | per node | per document | job |
//! |---|---|---|---|
//! | [`style`] | [`style::NodeStyle`] | [`style::Styles`] | cascade, `var()`, inheritance, computed values |
//! | [`anim`] | [`anim::NodeAnim`] | [`anim::AnimState`] | transitions, `@keyframes`, `animate()` |
//! | [`layout`] | [`layout::NodeLayout`] | [`layout::LayoutState`] | block/flex/grid/inline/table geometry |
//! | [`paint`] | [`paint::NodePaint`] | [`paint::PaintState`] | display list, layers, transforms, hit testing |
//! | [`input`] | [`input::NodeInput`] | [`input::InputState`] | dispatch, hover/focus, scrolling, text fields |

extern crate self as stencil_ui;

pub mod anim;
mod atom;
pub mod callbacks;
mod component;
mod frame;
pub mod input;
pub mod layout;
pub mod paint;
pub mod style;
mod tree;

pub use atom::Atom;
pub use callbacks::{HasUi, TimerId, run_callbacks};
pub use component::{Child, Component, Fragment, Handle, IntoChild};
pub use frame::FlushTimes;
pub use input::{
	Cursor, Event, EventKind, InputEvent, Key, Modifiers, PointerButton, ScrollBehavior, ScrollBlock,
};
pub use paint::{PaintCx, Painter};
pub use stencil_css as css;
pub use stencil_gfx as gfx;
pub use stencil_macros::ui;
pub use stencil_text as text;
pub use style::ComputedStyle;
pub use tree::{
	AttrValue, Dirty, Document, ElementState, ImageKey, InlineStyle, Node, NodeId, NodeKind, Tag, Ui,
};
