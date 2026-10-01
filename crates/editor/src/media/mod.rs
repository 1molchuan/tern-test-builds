//! Media views: [`ImageView`], the image block's viewer for rasters (PNG,
//! JPEG, GIF, WebP, still or animated) and SVG drawings, and
//! [`ExternalView`] for PDFs, video and audio.
//!
//! The pieces, each its own module:
//!
//! - `camera`: the pose maths — fit, the zoom steps, pinch, pans with a rubber
//!   band, flings and spring flights, pixel readout, mip level and tile
//!   coverage.
//! - `pyramid`: stills. A worker decodes the file, keeps the exact straight
//!   pixels (readout, copy) and builds a premultiplied, box-filtered mip
//!   pyramid cut into tiles; the view keeps on the GPU only the level the zoom
//!   needs (plus a one-texture cover level to draw under anything not uploaded
//!   yet) and, at the finest level, only the tiles the viewport covers,
//!   premultiplied on the worker on demand, within an LRU budget.
//! - `anim`: animations. A worker decodes frames ahead into a ring of at most
//!   [`limits::IMAGE_RING`] frames; the view shows each at its delay.
//! - `vector`: SVG. Parsed once on a worker, rasterized at the current zoom ×
//!   device scale for the visible region only, with a whole-drawing cover
//!   raster underneath; gestures scale the last raster and a sharp one follows
//!   120 ms after they settle.
//! - `paint`: the stage's painter — checkerboard, tiles with snapped seams,
//!   sampling, the pixel grid.
//! - `link`: [`Link`], views whose cameras move as one (compare mode: the view
//!   being zoomed or panned leads, the others follow in the same frame).
//! - `meta`: the `ⓘ` metadata popover.
//! - `external`: [`ExternalView`], PDFs, video and audio in the platform's web
//!   view (`file:` loads scoped to the file), or the External card where there
//!   is none.
//! - `image`: the view itself: DOM, input, toolbar controls, facts.
//!
//! [`limits::IMAGE_RING`]: crate::limits::IMAGE_RING

mod anim;
mod camera;
mod external;
mod image;
pub mod link;
mod meta;
mod paint;
mod pyramid;
mod vector;

pub use camera::STEPS as ZOOM_STEPS;
pub use external::{ExternalView, file_url};
pub use image::{ImageFacts, ImageView, Zoom, copy_color, copy_diagram, copy_image};
pub use link::Link;
