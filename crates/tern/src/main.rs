//! `tern [DIR]`: the terminal, one tab starting in `DIR` (default: the
//! current directory). On the generic runtime (`stencil_window::cli`):
//!
//! - `tern --control EP [DIR]` also serves the automation endpoint (a socket
//!   path or a TCP port; 0 = any, printed as `{"control":{"host":…,"port":N}}`).
//! - `tern shot [SCENARIO…] [--dir DIR] [--size WxH] [--theme
//!   light|dark|both] [--out DIR]` renders scenarios (`goldens/<name>.txt`)
//!   offscreen to PNGs instead.
//! - `tern serve` runs a headless session behind the control endpoint;
//!   `tern ctl` talks to one.

use stencil_tern::view::world::main;
