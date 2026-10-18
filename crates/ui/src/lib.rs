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
//! Profiling uses trace-level spans for style (with a restyled count),
//! layout (with a laid-out count), display-list building, paint order,
//! emission, hit testing, animation ticks, events and accessibility.
//! Drivers provide the enclosing frame spans and install the subscriber.
//!
//! # Example
//!
//! ```ignore
//! let mut ui = Ui::<App>::new();
//! ui.add_sheet("nav.css", NAV_CSS);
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
//! | [`input`] | [`input::NodeInput`] | [`input::InputState`] | dispatch, hover/focus, scrolling, gestures and touch, text fields, edit contexts, spell checking, drag and drop |
//! | [`a11y`] | — | [`a11y::A11yState`] | the AccessKit tree, assistive-technology actions |
//!
//! [`a11y`] turns the laid-out document into an AccessKit tree the way a
//! browser maps HTML and WAI-ARIA to platform accessibility APIs, updated
//! incrementally from the nodes that changed; drivers push the updates to the
//! window while an assistive technology is active and route its actions back
//! through [`Ui::accessibility_action`].
//!
//! Web views are a document concept too: [`Document::embed_web`] makes an
//! element's box show a web page, drivers keep native web views in step with
//! [`Document::web_slots`], and what a page reports arrives at its element
//! as [`EventKind::WebView`] ([`Ui::web_event`]).

extern crate self as stencil_ui;

pub mod a11y;
mod anchor;
pub mod anim;
mod atom;
pub mod callbacks;
mod component;
pub mod effect;
mod extents;
pub mod follow;
mod frame;
pub mod glyph_effect;
pub mod input;
mod items;
pub mod layout;
mod memo;
pub mod paint;
mod painter_animation;
pub mod particles;
pub mod screenshot;
pub mod snapshot;
pub mod style;
mod tree;
mod visibility;
mod webview;
mod wheel_scroll;

pub use atom::Atom;
pub use callbacks::{HasUi, TimerId, run_callbacks};
pub use component::{Child, Component, Fragment, Handle, IntoChild};
pub use effect::Effect;
pub use extents::{Extents, Slice};
pub use frame::{FlushTimes, WorkTrace, finish_layout};
pub use input::{
	AccessibleText, BeforeInput, CaretAnimation, Cursor, DragData, DragOps, DropOp, EditCommand,
	EditContext, Event, EventKind, FieldLine, InputEvent, Key, KeyPress, Modifiers, Pencil,
	PencilAction, PencilGesture, Physical, Pointer, PointerButton, PointerSample, PointerType,
	ScrollBehavior, ScrollBlock, ScrollPhase, Shortcut, ShortcutError, SwipeDirection, SwipeKind,
	TextPos,
	spelling::{Misspelling, SpellChecker, SpellRequest},
};
pub use items::{ItemExtent, Items, ItemsRevision, MAX_EXTENT, Mount, Unmount, settle_items};
pub use paint::{PaintCounts, PaintCx, Painter, WindowCorners};
pub use painter_animation::PainterTimeline;
pub use screenshot::Framing;
pub use stencil_color as color;
pub use stencil_css as css;
pub use stencil_gfx as gfx;
pub use stencil_macros::ui;
pub use stencil_text as text;
pub use style::{
	Cascade, ComputedStyle, DeclStatus, HiddenStyles, InheritedTrace, InlineStyle, Reload,
	SCOPE_ATTR, Sheet, SheetInfo, Style, TracedBlock, TracedDeclaration, TracedRule, VarColor,
	VarValue,
};
pub use tree::{
	AttrValue, Dirty, Document, ElementState, ImageKey, Node, NodeId, NodeKind, Nodes, Tag, Ui,
};
pub use webview::{
	WebEvent, WebHole, WebInspector, WebLayer, WebNav, WebProfile, WebRequests, WebSlot,
};
pub use wheel_scroll::WheelScroll;
