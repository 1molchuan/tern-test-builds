//! The pose compositor: pose libraries recorded as vector frames the GPU
//! rasterizes into retained canvases (the painters draw the sticker outline
//! around them with a registered filter, [`outline`]).

pub mod cells;
pub mod compositor;
pub mod dynamic;
pub mod outline;
pub mod path;
pub mod preview;
pub mod rhythm;
pub mod scene;
pub mod skin;
mod stretch;

pub use compositor::{CacheStats, Compositor, Frame, FrameKey};
pub use preview::PresetPreview;
pub use scene::ViewBox;
pub use skin::PetSkin;
