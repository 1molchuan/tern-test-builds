//! `tern`: Tern's command line and window ([`stencil_tern::entry`] says what
//! each `tern …` runs). A macOS bundle carries Tern as a library its loader
//! runs instead (`crates/tern-loader`).
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(not(target_arch = "wasm32"))]
use mimalloc::MiMalloc;

/// Every allocation Tern's Rust code makes (window, daemon and every
/// command-line mode); `lib.rs` declares the same for the libraries.
#[cfg(not(target_arch = "wasm32"))]
#[global_allocator]
static ALLOC: MiMalloc = MiMalloc;

/// [`stencil_tern::tag_mimalloc_memory`] as a Mach-O static initializer of
/// the executable.
#[cfg(target_vendor = "apple")]
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static TAG_MIMALLOC_MEMORY: extern "C" fn() = stencil_tern::tag_mimalloc_memory;

fn main() -> ExitCode {
	stencil_tern::entry::main()
}
