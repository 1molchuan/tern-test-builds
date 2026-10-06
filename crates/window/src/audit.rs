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
//! use stencil_window::audit::{Shard, check_goldens};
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

use std::{collections::HashMap, fmt, fs, path::PathBuf};

use stencil_ui::{
	Document,
	a11y::{
		self,
		accesskit::{Node, NodeId, Role},
	},
};

use crate::{
	App, Session, dump,
	session::{SizeOverride, run_file_observed},
};

/// What is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Problem {
	/// An interactive element with no accessible name.
	Unnamed,
	/// A button, tab or link with no visible text and no `title` (no
	/// tooltip says what it does).
	Untitled,
}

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
		let what = match self.problem {
			Problem::Unnamed => "no accessible name",
			Problem::Untitled => "icon-only, no title",
		};
		write!(f, "{} {}: {what}", self.role, self.path)
	}
}

/// Whether `role` is an interactive control that needs a name.
const fn interactive(role: Role) -> bool {
	matches!(
		role,
		Role::Button
			| Role::DefaultButton
			| Role::Link
			| Role::TextInput
			| Role::MultilineTextInput
			| Role::SearchInput
			| Role::PasswordInput
			| Role::EmailInput
			| Role::NumberInput
			| Role::PhoneNumberInput
			| Role::UrlInput
			| Role::ComboBox
			| Role::CheckBox
			| Role::RadioButton
			| Role::Switch
			| Role::Tab
			| Role::MenuItem
			| Role::MenuItemCheckBox
			| Role::MenuItemRadio
			| Role::Slider
			| Role::SpinButton
	)
}

/// Whether `role` is a control that shows only an icon when it has no text,
/// and so needs a `title` tooltip.
const fn titled(role: Role) -> bool {
	matches!(role, Role::Button | Role::DefaultButton | Role::Link | Role::Tab)
}

/// The findings of `doc`'s current accessibility tree, in document order.
pub fn audit(doc: &mut Document) -> Vec<Finding> {
	doc.flush();
	let tree = doc.accessibility_tree(None);
	let root = tree.tree.as_ref().map_or(a11y::WINDOW, |info| info.root);
	let nodes: HashMap<NodeId, &Node> = tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
	let mut out = Vec::new();
	let mut stack = vec![root];
	while let Some(id) = stack.pop() {
		let Some(node) = nodes.get(&id) else { continue };
		stack.extend(node.children().iter().rev());
		let role = node.role();
		if !interactive(role) {
			continue;
		}
		let Some(el) = a11y::element(doc, id) else {
			continue;
		};
		let finding =
			|problem| Finding { problem, role: format!("{role:?}"), path: dump::paths(doc, el).0 };
		if node.label().is_none_or(|l| l.trim().is_empty()) {
			out.push(finding(Problem::Unnamed));
		}
		let untitled = doc
			.attr(el, "title")
			.and_then(|t| t.text())
			.is_none_or(|t| t.trim().is_empty());
		if titled(role) && untitled && doc.text_content(el).trim().is_empty() {
			out.push(finding(Problem::Untitled));
		}
	}
	out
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
/// Each `*.txt` in [`App::goldens`] plays headlessly in the light theme on
/// an app booted with `args` (shots to `$TMPDIR/stencil-audit/<app>`);
/// every document is audited at each `shot` and at the end, and findings
/// are deduplicated per scenario.
/// A scenario that fails to run adds a `scenario: did not run: …` line (and
/// is audited up to the failure).
///
/// # Errors
/// No GPU, no goldens directory, or `shard.index` not below `shard.count`.
pub fn audit_goldens<A: App>(shard: Shard, args: &[String]) -> Result<Vec<String>, String> {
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
			.map_or_else(String::new, |s| s.to_string_lossy().into_owned());
		let mut seen = |session: &mut Session<A>, _: &str| {
			for (name, doc) in session.documents() {
				for finding in audit(doc) {
					let at = if name == crate::MAIN {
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
pub fn check_goldens<A: App>(shard: Shard, args: &[String]) {
	let findings = audit_goldens::<A>(shard, args).unwrap_or_else(|e| panic!("{}: {e}", A::NAME));
	assert!(
		findings.is_empty(),
		"{}: {} accessibility finding(s):\n{}",
		A::NAME,
		findings.len(),
		findings.join("\n")
	);
}
