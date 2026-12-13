//! Project Search & Replace blocks: persistent panes for searching and
//! replacing across a project (opened with `⇧⌘F` / `⇧⌘H`).
//!
//! The session keeps the block's query, replacement text, and search options
//! ([`SearchBlock`]); live streaming results and DOM state belong to each
//! window ([`crate::view::search`]).

use std::path::PathBuf;

use stencil_files::search::{CaseMode, SearchOptions, parse_globs};

use super::{Body, Pane, Session};

/// What a search block calls itself in headers, tabs and palette rows.
pub const TITLE: &str = "Search";

/// Persistent state of a Project Search & Replace block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchBlock {
	/// Current search pattern (literal or regex).
	pub query:           String,
	/// Current replacement string (supports `$1` capture groups in regex mode).
	pub replacement:     String,
	/// Whether the Replace bar is expanded.
	pub replace_open:    bool,
	/// Whether the Include/Exclude glob filter row is expanded.
	pub filters_open:    bool,
	/// Regular expression mode (`.*`).
	pub regex:           bool,
	/// Case sensitivity mode (`Aa`).
	pub case_mode:       CaseMode,
	/// Whole-word matching (`ab`).
	pub whole_word:      bool,
	/// Comma-separated include globs (e.g. `*.rs, crates/**`).
	pub include_globs:   String,
	/// Comma-separated exclude globs (e.g. `target/**, *.lock`).
	pub exclude_globs:   String,
	/// Include dotfiles (except `.git`).
	pub include_hidden:  bool,
	/// Include git-ignored files.
	pub include_ignored: bool,
}

impl SearchBlock {
	/// Creates a new search block, optionally with Replace expanded and an
	/// initial query.
	pub fn new(replace_open: bool, query: Option<String>) -> Self {
		Self { query: query.unwrap_or_default(), replace_open, ..Self::default() }
	}

	/// Builds [`SearchOptions`] from this block's toggles and glob fields.
	pub fn options(&self) -> SearchOptions {
		SearchOptions {
			regex: self.regex,
			case_mode: self.case_mode,
			whole_word: self.whole_word,
			include_globs: parse_globs(&self.include_globs),
			exclude_globs: parse_globs(&self.exclude_globs),
			include_hidden: self.include_hidden,
			include_ignored: self.include_ignored,
			..SearchOptions::default()
		}
	}
}

impl Pane {
	/// A Project Search & Replace block in `cwd`.
	pub(super) fn search_block(id: u64, cwd: PathBuf, block: SearchBlock) -> Self {
		Self { body: Body::Search(Box::new(block)), ..Self::new(id, cwd, None) }
	}

	/// A search block's state.
	pub fn search(&self) -> Option<&SearchBlock> {
		match &self.body {
			Body::Search(block) => Some(block),
			_ => None,
		}
	}

	/// A search block's state, mutably.
	pub fn search_mut(&mut self) -> Option<&mut SearchBlock> {
		match &mut self.body {
			Body::Search(block) => Some(block),
			_ => None,
		}
	}

	/// Whether this pane is a Project Search & Replace block.
	pub const fn is_search(&self) -> bool {
		matches!(self.body, Body::Search(_))
	}
}

impl Session {
	/// Opens or focuses a Project Search & Replace block for the active
	/// project.
	///
	/// If the active tab already holds a Search block, focuses it and updates
	/// its `replace_open` / `query` if requested. Otherwise creates one beside
	/// the focused pane in its working directory (or file's directory).
	pub fn open_search(&mut self, replace_open: bool, seed_query: Option<String>) -> u64 {
		// Reuse an existing Search block in the current tab when present.
		if let Some(tab) = self.tabs.get(self.nav.active) {
			let existing = tab
				.blocks()
				.into_iter()
				.find(|&id| self.pane(id).is_some_and(Pane::is_search));
			if let Some(id) = existing {
				if let Some(block) = self.pane_mut(id).and_then(Pane::search_mut) {
					if replace_open {
						block.replace_open = true;
					}
					if let Some(q) = seed_query.filter(|q| !q.is_empty()) {
						block.query = q;
					}
				}
				self.focus(id);
				self.touch();
				return id;
			}
		}

		let focus = self.focus_id();
		let cwd = self
			.focused()
			.map(|pane| match pane.file() {
				Some(b) if !b.is_note() => b.file.dir(),
				_ => pane.dir.path.clone(),
			})
			.unwrap_or_else(|| self.start_dir());
		let id = self.id();
		self.push_pane(Pane::search_block(id, cwd, SearchBlock::new(replace_open, seed_query)));
		self.open_beside(focus, id);
		id
	}
}
