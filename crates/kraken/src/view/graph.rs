//! The commit graph (placeholder until the graph view lands).

use super::Kraken;

/// The mounted graph.
#[derive(Default)]
pub struct Graph;

/// Mounts the graph.
pub const fn mount(_app: &mut Kraken) {}

/// Syncs the graph.
pub const fn sync(_app: &mut Kraken) {}

/// Repaints lanes after a theme switch.
pub const fn theme_changed(_app: &mut Kraken) {}

/// Focuses the graph search field.
pub const fn focus_search(_app: &mut Kraken) {}
