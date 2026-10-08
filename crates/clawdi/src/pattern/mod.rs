//! Coat patterns: per-part spot grids, part silhouettes and the preset store.

pub mod model;
pub mod presets;
pub mod silhouettes;

pub use model::{PatternModel, PatternPart, Spot};
pub use presets::{PatternPreset, PresetImportError, PresetStore};
