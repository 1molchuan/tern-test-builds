//! Kraken: a native git client on the Stencil engine and design system.
//!
//! [`git`] is the UI-independent git core (snapshots, diffs, operations, the
//! background worker) and `stencil-term` the terminal core; the rest is the
//! app: persisted settings, the AI provider, author avatars, syntax
//! highlighting and the views.

pub mod ai;
pub mod ai_stage;
pub mod avatars;
pub mod git;
pub mod highlight;
pub mod session;
pub mod settings;
pub mod view;
