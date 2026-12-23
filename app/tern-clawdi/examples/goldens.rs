//! `cargo run -p tern-clawdi --example goldens -- shot [SCENARIO…]`: the
//! pet's goldens (`app/tern-clawdi/goldens/*.txt`) rendered headless, and
//! `serve` / `ctl` for a headless session (`#[stencil_window::app]` on
//! [`tern_clawdi::boot`]). The windowed pet opens in Tern.

use tern_clawdi::main;
