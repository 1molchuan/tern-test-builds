//! File contents: the buffers of the files file blocks show, where they
//! live, and how windows edit them together.
//!
//! The [`hub`] of the host that owns a file (in its daemon, or in process
//! when a window has none) holds the authoritative buffer, reads, writes
//! and watches the file, sequences every window's changes and journals
//! unsaved work for hot exit ([`journal`]). Each window keeps a replica it
//! edits at once and syncs through [`client::Files`]: typing never waits on
//! the hub, a network or a disk. They speak the [`wire`] messages inside
//! the daemon protocol. [`diff`] turns two texts into one change (a reload
//! from disk, a conflict after a hub lost a buffer). The hub's `git` side
//! reads a file's stored versions (index, `HEAD`) for the inline diff and
//! stages hunks.
//!
//! Directory listings and file-system operations belong to the file tree
//! (`crate::filetree`, `stencil_files`); this module owns file *contents*.

pub mod client;
pub mod diff;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod disk;
#[cfg(not(target_arch = "wasm32"))]
mod git;
#[cfg(not(target_arch = "wasm32"))]
pub mod hub;
#[cfg(not(target_arch = "wasm32"))]
mod journal;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
pub mod wire;
