//! `cargo run -p stencil-clawdi --example goldens -- shot [SCENARIO…]`: the
//! pet's goldens (`crates/clawdi/goldens/*.txt`) rendered headless, and
//! `serve` / `ctl` for a headless session (`#[stencil_window::app]` on
//! [`stencil_clawdi::boot`]). The windowed pet opens in Tern.

use stencil_clawdi::main;
