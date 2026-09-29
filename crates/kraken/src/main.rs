//! `kraken [DIR]`: the git client, opening the repository containing `DIR`
//! (default: the current directory; the welcome screen outside any
//! repository). On the generic runtime (`stencil_window::cli`):
//!
//! - `kraken --control EP [DIR]` also serves the automation endpoint (a socket
//!   path or a TCP port; 0 = any, printed as
//!   `{"control":{"host":…,"port":N}}`).
//! - `kraken shot [VIEW…] [--repo DIR] [--size WxH] [--scale S] [--theme
//!   light|dark|both] [--out DIR]` renders views (the `goldens/<view>.txt`
//!   scenarios) offscreen to PNGs instead, over `DIR` or else a built-in
//!   fixture repository.
//! - `kraken serve` runs a headless session (the same repository) behind the
//!   control endpoint; `kraken ctl` talks to one.

use stencil_kraken::view::world::main;
