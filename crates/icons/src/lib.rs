//! Stencil's icon set, shared by every app.
//!
//! Each icon is a standalone SVG file in `svg/`: 16×16 stroke icons drawn
//! with `stroke="currentColor"`, a few filled marks, and the `mi-*` file and
//! folder glyphs, filled, one per language, tool and well-known name
//! ([`Icon::for_entry`] picks one for a name). `build.rs` generates [`Icon`]
//! from the directory, embedding every file. Mounted as a `stencil-ui`
//! component, an icon is an `<svg>` element whose painter draws retained
//! geometry at the element's size with its computed `stroke` and
//! `stroke-width` (kit's `.ico` rule) or `color`. [`Icon::mask`] rasterizes
//! one outside a document (native menu and tray icons).
//!
//! ```ignore
//! use stencil_icons::Icon;
//! // In markup, `<i:chev-r/>` lowers to `::stencil_icons::Icon::ChevR`.
//! let svg = Component::mount(Icon::Check, ui, button).root;
//! ```
//!
//! Adding an icon: drop `svg/<kebab-name>.svg` in (root `viewBox`; a root
//! `stroke` attribute for stroke icons) and rebuild.

mod files;
mod paint;

pub use files::Entry;
pub use paint::IconHandle;

/// How an icon paints: CSS stroke (`.ico`) or fill (`currentColor`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconStyle {
	/// Stroked with the element's `stroke` and `stroke-width`.
	Stroke,
	/// Filled with the element's `color`.
	Fill,
}

include!(concat!(env!("OUT_DIR"), "/icons.rs"));
