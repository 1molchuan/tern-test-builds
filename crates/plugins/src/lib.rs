//! Tern plugins: Luau packages that add block types and command lenses and
//! change Tern's commands, keys, routing, chrome, styling and layout.
//!
//! A plugin is a directory with a `plugin.toml` (schema 1, [`manifest`])
//! under `<config_dir>/plugins/` (or linked there by a `<name>.path` file).
//! It has up to two halves, each an optional Luau entry with its own VM
//! ([`vm::Vm`]):
//!
//! - **host** (`host = "host.luau"`) runs where the machine's panes run (the
//!   session daemon, or a window without one), one worker thread per plugin:
//!   plugin blocks (panes whose program is Lua), command lenses and pane hooks.
//! - **window** (`window = "window.luau"`) runs on each window's UI thread:
//!   commands, key binds, routing of opens and links, chrome formatters, CSS
//!   and layout scripting.
//!
//! Either half may offer the widget bar widgets ([`widget`]): a host half's
//! render where its state lives and reach every window attached there.
//!
//! Every replica of a host's panes (other windows, iOS, the web tab) shares
//! the host's [`catalog::Catalog`]: lens claims are manifest globs, so each
//! replica opens the same lens on the same bytes ([`lens::Lenses`]) without
//! running Lua; the host's views arrive out of band.
//!
//! Installing a plugin means trusting it: the VM sandbox (read-only
//! libraries, a `require` confined to the plugin, time and memory budgets)
//! is for robustness, and the `tern` API ([`api`]) reaches files, processes
//! and the network. Its Luau type definitions are [`TYPES`].
//!
//! # Targets
//!
//! | modules | targets |
//! |---|---|
//! | [`catalog`], [`glob`], [`effect`], [`lens`], [`widget`]'s types, [`TYPES`] | all, including `wasm32` (the web tab has no Lua) |
//! | [`manifest`], [`vm`], [`api`], [`clock`], [`watch`] | not `wasm32`: desktop and iOS (window halves, interpreted) |
//! | [`host`], [`block`], `lens::HostLens` | not `wasm32`, not iOS (Luau native code on desktop) |
//!
//! # Example
//!
//! ```
//! use stencil_lens::{Invocation, command::Command};
//! use stencil_plugins::catalog::{Catalog, Entry, LensRule};
//!
//! let catalog = Catalog {
//! 	plugins: vec![Entry {
//! 		id: "k8s".into(),
//! 		lenses: vec![LensRule { id: "get".into(), patterns: vec!["kubectl get *".into()] }],
//! 		..Entry::default()
//! 	}],
//! 	..Catalog::default()
//! };
//! let run = Invocation { line: "kubectl get pods", typed: "kubectl get pods", cwd: None };
//! let cmd = Command::parse(&run).unwrap();
//! assert_eq!(catalog.claim(&cmd).as_deref(), Some("k8s.get"));
//! ```

pub mod catalog;
pub mod effect;
pub mod glob;
pub mod lens;
pub mod widget;

#[cfg(not(target_arch = "wasm32"))]
pub mod api;
// iOS reads and updates canvases its hosts run; only a host runs blocks.
#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(
	any(target_os = "ios", target_os = "android"),
	allow(dead_code, reason = "block output is written by hosts")
)]
pub mod block;
#[cfg(not(target_arch = "wasm32"))]
pub mod clock;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod host;
#[cfg(not(target_arch = "wasm32"))]
pub mod manifest;
#[cfg(not(target_arch = "wasm32"))]
pub mod vm;
#[cfg(not(target_arch = "wasm32"))]
pub mod watch;

// Listed only for their features ("One build" in the workspace manifest).
#[cfg(not(target_arch = "wasm32"))]
use {either as _, toml_datetime as _, toml_parser as _, winnow as _};

/// Luau type definitions of the `tern` module for luau-lsp (`tern plugin
/// types DIR` writes them out).
pub const TYPES: &str = include_str!("../types/tern.d.luau");
