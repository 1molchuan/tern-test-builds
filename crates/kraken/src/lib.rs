//! Kraken: a native git client on the Stencil engine and design system.
//!
//! The git core lives in `stencil-git` (snapshots, diffs, operations, the
//! background worker) and the terminal core in `stencil-term`; this crate
//! is the app: persisted settings, the AI provider, author avatars, syntax
//! highlighting and the views.

pub mod ai;
pub mod ai_stage;
pub mod avatars;
pub mod highlight;
pub mod session;
pub mod settings;
pub mod view;
