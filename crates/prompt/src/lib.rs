//! Tern's native prompt segments: every element of the prompt bar (the
//! directory, git, tool versions, cloud contexts, battery, …) computed by
//! Tern off the UI thread.
//!
//! Each element is a [`Segment`]: it says when its value goes stale
//! ([`Watch`]) and computes it on a worker thread through a [`Cx`], which
//! caches file reads and program runs. The [`Engine`] runs the segments a
//! pane's prompt shows, each on its own cadence, and hands out the pane's
//! [`Values`] whenever they change: a prompt never waits for them. Shells
//! only report what only they know ([`ShellState`]); stencil-term draws the
//! bar from both.
//!
//! The catalog ([`Engine::catalog`]) is every element p10k draws, grouped by
//! [`Family`] for the segment designer.

#![allow(clippy::redundant_pub_crate, reason = "pub(crate) marks crate-internal API")]

mod cx;
mod engine;
mod host;
mod i18n;
pub mod model;
mod profile;
mod run;
mod segment;
mod segments;
#[cfg(test)]
mod testing;

pub use cx::Cx;
pub use engine::Engine;
pub use host::Host;
pub use model::{Context, Core, Dir, Generic, Layout, ShellState, Values, Vcs, icon_glyph, sample};
pub use profile::Profile;
pub use segment::{CoreFact, Family, Out, Segment, Watch};

/// Values for previews: every segment of `elements` (unknown names skipped)
/// at its [`Segment::sample`], computed for directory `cwd`.
#[must_use]
pub fn sample_values(elements: &[String], cwd: &str) -> Values {
	let mut values = Values { cwd: cwd.to_owned(), ..Values::default() };
	for name in elements {
		if let Some(segment) = Engine::catalog().iter().find(|s| s.name() == name) {
			segment.sample().apply(segment.name(), &mut values);
			if segment.watch().cwd_dependent() {
				values.cwd_dependent.insert(segment.name().to_owned());
			}
		}
	}
	values
}
