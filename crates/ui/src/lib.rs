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
//! Native views (a web page the host draws) are the extensions' that own
//! them: the document keeps a slot per element showing one
//! ([`Document::native_slots`]), where it shows in paint order
//! ([`Document::native_layers`]), and what a view reports arrives at its
//! element as [`EventKind::Native`] ([`Ui::native_event`]).
//!
//! Stateful components keep what their DOM does not show in typed per-node
//! state ([`Document::set_state`], [`Document::state`],
//! [`Document::state_mut`]): read by their handlers per event, freed with the
//! node, never touched by style, layout or paint.
//!
//! Content an app draws itself (a terminal grid, a canvas, an icon) is a
//! node's [`Painted`] value ([`Document::set_painted`]): one object that
//! paints, may size the node as a leaf, bounds its ink for culling and
//! reports its text to assistive technologies, reached typed through
//! [`Document::update_painted`] and [`Document::painted`].

extern crate self as stencil_ui;

pub mod a11y;
mod anchor;
pub mod anim;
mod atom;
pub mod callbacks;
mod component;
pub mod extension;
mod extents;
mod font_metrics;
mod frame;
pub mod glyphs;
pub mod headless;
mod host;
/// The compiled translations for the UI engine.
pub mod i18n;
pub mod input;
mod items;
pub mod layout;
mod memo;
mod native_view;
pub mod paint;
mod painted;
mod painter_animation;
pub mod picture;
pub mod placement;
mod plugin;
pub mod retention;
#[cfg(feature = "capture")]
pub mod screenshot;
mod scroll_glide;
pub mod sense;
pub mod snapshot;
mod state;
pub mod style;
pub mod svg_mount;
mod tree;
mod visibility;
mod wheel_scroll;

pub use atom::Atom;
pub use callbacks::{HasUi, TimerId, run_callbacks};
pub use component::{Child, Component, Fragment, Handle, IntoChild};
pub use extension::{
	CreateExtension, ElementExtension, ExtensionDesc, ExtensionId, FinishExtension, Interest,
	PrepareExtension, ReplaceText, SpanMemo, register_extension,
};
pub use extents::{Extents, Slice};
pub use font_metrics::ResolvedFont;
#[cfg(feature = "inspect")]
pub use frame::WorkTrace;
pub use frame::{FlushTimes, Preferences, Zoom, finish_layout};
pub use host::{
	HostCaps, HostConfig, HostPrefs, HostRequest, InputTuning, ScrollbarPolicy, SelectionHandles,
	SwipeTuning,
};
pub use input::{
	AccessibleText, BeforeInput, Blob, CARET_BLINK_TIMEOUT_MS, CaretAnimation, Code, Cursor,
	DragData, DragEvent, DragKinds, DragOps, DropOp, EditCommand, EditContext, Event, EventKind,
	FieldBehavior, FieldHighlight, FieldLine, FieldMetrics, Held, HostText, InputEvent, Key,
	KeyEvent, KeyPress, Keymap, Modifiers, Pencil, PencilAction, PencilGesture, Physical, Pointer,
	PointerButton, PointerEvent, PointerSample, PointerType, ScrollBehavior, ScrollBlock,
	ScrollPhase, SelectionSerializer, Shortcut, ShortcutError, SourceCopy, SwipeDirection,
	SwipeKind, TextPos, WheelEvent,
	spelling::{Misspelling, SpellChecker, SpellRequest},
};
pub use items::{
	ItemExtent, ItemPositions, ItemSelection, Items, ItemsRevision, MAX_EXTENT, Mount, Unmount,
	settle_items,
};
pub use layout::AvailableSpace;
pub use native_view::{NativeHole, NativeLayer, NativeSlot, NativeView};
pub use paint::{
	ImageLimits, InlinePaintCx, PaintCounts, PaintCx, UrlLoader, UrlResource, WindowCorners,
	decode_image_url,
	functions::{
		FilterActive, FilterCx, FilterFnDesc, FilterReach, FilterToGfx, ImageToGfx, LayerShape,
		LayerShapeId, MAX_LAYER_SHAPES, PaintSource, Texture, register_filter_fn, register_image_fn,
		register_layer_shape, register_paint_source,
	},
};
pub use painted::Painted;
pub use painter_animation::PainterTimeline;
pub use plugin::Plugin;
pub use retention::Retention;
pub use scroll_glide::ScrollGlide;
pub use stencil_color as color;
pub use stencil_css as css;
pub use stencil_css::{FilterFnId, ImageFnId, PaintSourceId};
pub use stencil_gfx as gfx;
/// The clipboard a paste reads (`stencil-input`'s), which hosts hand
/// documents and widgets (`stencil_window::Doc::paste`).
pub use stencil_input::{Clipboard, ClipboardData, MARKDOWN_FLAVOR};
/// Custom cursors a view registers once and shows as [`Cursor::Custom`]
/// (`stencil-input`'s registry, which hosts draw from).
pub use stencil_input::{CursorId, CursorImage, register_cursor};
pub use stencil_macros::Props;
/// The SVG evaluator's element vocabulary, used by [`Tag::SvgElement`].
pub use stencil_svg::eval::Element as SvgElement;
pub use stencil_text as text;
#[cfg(feature = "inspect")]
pub use style::{Cascade, DeclStatus, InheritedTrace, TracedBlock, TracedDeclaration, TracedRule};
pub use style::{
	ComputedStyle, InlineStyle, Reload, SCOPE_ATTR, Sheet, SheetInfo, SheetOrigin, Style, VarColor,
	VarValue,
};
pub use tree::{
	AttrValue, Dirty, Document, ElementState, ImageKey, Node, NodeId, NodeKind, Nodes, Tag, Ui,
};
pub use wheel_scroll::WheelScroll;

/// What `ui!`'s expansion reaches through `$crate`; not public API.
#[doc(hidden)]
pub mod __private {
	pub use stencil_macros::ui_impl;
}

/// Builds retained UI from markup (the grammar is `stencil_macros`' crate
/// docs).
///
/// `ui!(ui_expr, parent_expr => <root …/>)` mounts the tree under
/// `parent_expr` now and evaluates to the refs value; `ui!(<root …/>)`
/// evaluates to a deferred [`Fragment`] holding the same mount. The
/// expansion names this crate through `$crate`, so it works under any name.
#[macro_export]
macro_rules! ui {
	($($markup:tt)*) => {
		$crate::__private::ui_impl!($crate; $($markup)*)
	};
}
