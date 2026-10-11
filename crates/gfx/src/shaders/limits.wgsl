// Caps on data-driven loops, supplied by `crates/gfx/src/limits.rs`
// (`CONSTANTS`) when each pipeline is built. No defaults: a value missing on
// the Rust side fails pipeline creation instead of drifting.

override MAX_CLIP_DEPTH: u32;
override MAX_BIN_EDGES: u32;
override MAX_TILE_SEGMENTS: u32;
override MAX_SHAPES: u32;
override MAX_MESH_TRIANGLES: u32;
override MAX_FIELD_ANCHORS: u32;
override MAX_PAINT_BIN_DEPTH: u32;
override MAX_DILATE: u32;
override MAX_TAPS: u32;
