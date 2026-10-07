//! Command lenses for Tern: native views of common shell commands' output.
//!
//! When a shell reports the command it is about to run (OSC 133;C),
//! `stencil-term` asks the host's [`Lenses`] registry for a [`Lens`]; Tern
//! installs this crate's [`Registry`]. With a lens, the command's output is
//! diverted into a block surface that keeps the raw bytes and shows the
//! lens's native view beside them.
//!
//! A lens works in three steps:
//!
//! 1. **Recognize.** [`command::Command::parse`] reads the line as a simple
//!    command (pipelines, lists and stdout redirections decline), and each
//!    family module (`git_tree`, `files`, `rust`, …) decides whether the
//!    program and its arguments are one it reads.
//! 2. **Collect.** The terminal hands the lens finished output lines
//!    ([`OutputLine`]: text, styles, links); most lenses keep them all with
//!    [`collect()`].
//! 3. **View.** The lens parses the lines ([`parse`]) and builds TSP wire nodes
//!    ([`build`]); `None` leaves the output as a plain terminal shows it.
//!
//! ```
//! use stencil_lens::{Invocation, command::Command};
//!
//! let run = Invocation { line: "git -C repo log --oneline", typed: "gl", cwd: None };
//! let cmd = Command::parse(&run).unwrap();
//! assert_eq!(cmd.program, "git");
//! assert_eq!(cmd.sub(&["-C"]), Some("log"));
//! assert!(cmd.flag(&["--oneline"]));
//! ```

use std::sync::Arc;

// Listed only for its features ("One build" in the workspace manifest).
use regex_automata as _;
pub use stencil_term::{Invocation, Lens, Lenses, OutputLine};

pub use self::collect::{Ctx, collect};
use self::command::Command;

pub mod build;
mod collect;
pub mod command;
pub mod parse;
pub mod testing;

mod cloud;
mod docs;
mod files;
mod forge;
mod git_history;
mod git_tree;
mod js;
mod net;
mod py_go;
mod rust;
mod search;
mod system;
mod view;

/// A family's `open`: its lens for the command, or `None`.
type Open = fn(&Command<'_>) -> Option<Box<dyn Lens>>;

/// Every family's `open`, in the order they are asked.
const FAMILIES: &[Open] = &[
	git_tree::open,
	git_history::open,
	forge::open,
	files::open,
	view::open,
	search::open,
	rust::open,
	js::open,
	py_go::open,
	system::open,
	net::open,
	cloud::open,
	docs::open,
];

/// The lens registry Tern installs in `stencil_term::Config::lenses`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Registry;

impl Lenses for Registry {
	fn open(&self, run: &Invocation<'_>) -> Option<Box<dyn Lens>> {
		let Some(cmd) = Command::parse(run) else {
			tracing::debug!(
				program = command::program_name(run.line).as_deref(),
				reason = "not a simple command",
				"no lens",
			);
			return None;
		};
		if let Some(lens) = FAMILIES.iter().find_map(|open| open(&cmd)) {
			tracing::debug!(lens = lens.id(), program = cmd.program, "lens recognized");
			Some(lens)
		} else {
			tracing::debug!(program = cmd.program, reason = "no family recognizes it", "no lens",);
			None
		}
	}
}

/// The registry, shared.
#[must_use]
pub fn registry() -> Arc<Registry> {
	Arc::new(Registry)
}
