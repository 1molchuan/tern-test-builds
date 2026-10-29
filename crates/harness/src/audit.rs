//! Accessibility audit: unnamed controls and untitled icon-only buttons.
//!
//! Findings come from the accessibility tree
//! ([`stencil_ui::Document::accessibility_tree`]) the platform adapters get.
//!
//! [`audit`] checks one document; [`check_goldens`] plays every golden of an
//! app headlessly and audits each document at every `shot` and at the end,
//! so an app's test fails on the first unnamed control. An app with many
//! goldens splits them into [`Shard`]s, one test each, so the shards run in
//! parallel and each stays under the test runners' per-test time limit.
//! Boot arguments reach the app for every golden (a start directory away
//! from the developer's checkout, say):
//!
//! ```ignore
//! use stencil_harness::audit::{Shard, check_goldens};
//!
//! #[test]
//! fn goldens_name_every_control() {
//! 	check_goldens::<MyApp>(Shard::ALL, &[]);
//! }
//!
//! #[test]
//! fn goldens_name_every_control_1_of_2() {
//! 	check_goldens::<BigApp>(Shard { index: 0, count: 2 }, &["--dir".into(), "/tmp/empty".into()]);
//! }
//! ```

use std::{fmt, fs, path::PathBuf};

pub use stencil_ui::a11y::audit::Problem;
use stencil_ui::{Document, a11y};
use stencil_window::MAIN;

use crate::{
	Harness, Session, dump,
	session::{SizeOverride, run_file_observed},
};

/// One control the audit flagged.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Finding {
	/// What is missing.
	pub problem: Problem,
	/// The AccessKit role (`Button`, `Tab`, …).
	pub role:    String,
	/// The element's class path from `<body>` (`div#topbar>button.tb-btn`).
	pub path:    String,
}

impl fmt::Display for Finding {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{} {}: {}", self.role, self.path, self.problem.describe())
	}
}

/// The findings of `doc`'s current accessibility tree, in document order
/// ([`stencil_ui::a11y::audit::audit`] with each element's class path).
pub fn audit(doc: &mut Document) -> Vec<Finding> {
	a11y::audit::audit(doc)
		.into_iter()
		.map(|f| Finding {
			problem: f.problem,
			role:    format!("{:?}", f.role),
			path:    dump::paths(doc, f.node).0,
		})
		.collect()
}

/// A slice of an app's goldens: every `count`th scenario in name order,
/// starting at `index`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shard {
	/// Which slice, below `count`.
	pub index: usize,
	/// How many slices the goldens are split into.
	pub count: usize,
}

impl Shard {
	/// Every golden.
	pub const ALL: Self = Self { index: 0, count: 1 };

	/// Whether the `i`th scenario in name order belongs to this slice.
	const fn has(self, i: usize) -> bool {
		i % self.count == self.index
	}
}

/// Audits the app's goldens in `shard`; returns sorted
/// `scenario[/doc]: finding` lines.
///
/// Each `*.txt` in [`Harness::goldens`] plays headlessly in the light theme on
/// an app booted with `args` (shots to `$TMPDIR/stencil-audit/<app>`);
/// every document is audited at each `shot` and at the end, and findings
/// are deduplicated per scenario.
/// A scenario that fails to run adds a `scenario: did not run: …` line (and
/// is audited up to the failure).
///
/// # Errors
/// No GPU, no goldens directory, or `shard.index` not below `shard.count`.
pub fn audit_goldens<A: Harness>(shard: Shard, args: &[String]) -> Result<Vec<String>, String> {
	if shard.index >= shard.count {
		return Err(format!("shard {} of {} does not exist", shard.index, shard.count));
	}
	let dir = A::goldens()
		.map_err(|e| e.to_string())?
		.ok_or("the app has no goldens")?;
	let mut files: Vec<PathBuf> = fs::read_dir(&dir)
		.map_err(|e| format!("{}: {e}", dir.display()))?
		.filter_map(|e| e.ok().map(|e| e.path()))
		.filter(|p| p.extension().is_some_and(|x| x == "txt"))
		.collect();
	files.sort();
	let files: Vec<PathBuf> = files
		.into_iter()
		.enumerate()
		.filter(|&(i, _)| shard.has(i))
		.map(|(_, f)| f)
		.collect();
	let out_dir = std::env::temp_dir().join("stencil-audit").join(A::NAME);
	let mut session = Session::<A>::new(args.to_vec())?;
	let mut lines = std::collections::BTreeSet::new();
	for file in &files {
		let scenario = file
			.file_stem()
			.map_or_default(|s| s.to_string_lossy().into_owned());
		let mut seen = |session: &mut Session<A>, _: &str| {
			for (name, doc) in session.documents() {
				for finding in audit(doc) {
					let at = if name == MAIN {
						scenario.clone()
					} else {
						format!("{scenario}/{name}")
					};
					lines.insert(format!("{at}: {finding}"));
				}
			}
		};
		let run = run_file_observed(
			&mut session,
			file,
			out_dir.clone(),
			SizeOverride::default(),
			false,
			"",
			&mut seen,
		);
		if let Err(e) = run {
			lines.insert(format!("{scenario}: did not run: {e}"));
		}
	}
	Ok(lines.into_iter().collect())
}

/// [`audit_goldens`] for a test: panics listing every finding in `shard`.
///
/// # Panics
/// A golden did not run or a control is unnamed or untitled.
pub fn check_goldens<A: Harness>(shard: Shard, args: &[String]) {
	let findings = audit_goldens::<A>(shard, args).unwrap_or_else(|e| panic!("{}: {e}", A::NAME));
	assert!(
		findings.is_empty(),
		"{}: {} accessibility finding(s):\n{}",
		A::NAME,
		findings.len(),
		findings.join("\n")
	);
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Document, Tag};

	use super::audit;

	#[test]
	fn audit_reports_unnamed_and_untitled_controls_by_class_path() {
		let mut doc = Document::new();
		let body = doc.body();
		let bar = doc.create(Tag::Div);
		doc.set_attr(bar, "id", "topbar");
		doc.append(body, bar);
		let bare = doc.create(Tag::Button);
		doc.add_class(bare, "tb-btn");
		doc.append(bar, bare);
		let named = doc.create(Tag::Button);
		doc.append_text(named, "Save");
		doc.append(bar, named);
		let lines: Vec<String> = audit(&mut doc).iter().map(ToString::to_string).collect();
		assert_eq!(lines, [
			"Button div#topbar>button.tb-btn: no accessible name",
			"Button div#topbar>button.tb-btn: icon-only, no title",
		]);
	}
}
