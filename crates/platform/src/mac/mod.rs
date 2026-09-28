//! AppKit host: windows (native traffic lights integrated into the app's
//! topbar, or frameless, optionally vibrancy-backed and floating), each with
//! a `CAMetalLayer`-backed view, a display-link frame clock and its own app.

mod host;
mod input;
mod view;
mod window;

pub use host::{Host, Proxy, Window};
pub use window::run;
