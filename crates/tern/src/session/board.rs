//! Board blocks: panes holding a Markdown task file (a repo's `TODO.md`, an
//! Obsidian Kanban board, any `.md` with `- [ ]` items) as a kanban board or
//! a todo list, among the terminals.
//!
//! The session keeps only what a block is and how it is shown
//! ([`BoardBlock`]: the file, the view and whether done cards hide), which
//! every window shows the same and the published structure restores. The
//! loaded board, selection, filter, undo history and file watch are each
//! window's (`crate::view::board`). The file is the source of truth: every
//! edit rewrites it at once.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use stencil_window::grammar::Grammar;

use super::{Body, Pane, Session, file::Where, hosts};

/// Whether this build can open boards (the web client has no local files).
pub const SUPPORTED: bool = cfg!(not(target_arch = "wasm32"));

/// What a board block whose path has no file name calls itself.
pub const TITLE: &str = "Board";

/// How a board block shows its file (`board view list`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Grammar)]
#[serde(rename_all = "lowercase")]
pub enum View {
	/// Lanes as columns of cards.
	#[default]
	#[op("board")]
	Board,
	/// A checklist grouped by lane.
	#[op("list")]
	List,
}

impl View {
	/// Every view, in the switch's order.
	pub const ALL: [Self; 2] = [Self::Board, Self::List];

	/// Its label.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Board => "Board",
			Self::List => "List",
		}
	}

	/// Its name in world commands and `state`.
	pub const fn code(self) -> &'static str {
		match self {
			Self::Board => "board",
			Self::List => "list",
		}
	}

	/// The view [`View::code`] names.
	pub fn from_code(code: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|v| v.code() == code)
	}
}

/// A board block: its Markdown file and how it is shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardBlock {
	/// The Markdown file.
	pub path:      PathBuf,
	/// Board or list.
	#[serde(default)]
	pub view:      View,
	/// Whether done cards are hidden.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub hide_done: bool,
}

impl BoardBlock {
	/// A block showing the board at `path`.
	pub const fn new(path: PathBuf) -> Self {
		Self { path, view: View::Board, hide_done: false }
	}

	/// What it calls itself: the file's name.
	pub fn name(&self) -> &str {
		self
			.path
			.file_name()
			.and_then(|n| n.to_str())
			.unwrap_or(TITLE)
	}
}

impl Pane {
	/// A board block in `cwd` (the file's folder).
	pub(super) fn board_block(id: u64, cwd: PathBuf, block: BoardBlock) -> Self {
		Self { body: Body::Board(Box::new(block)), ..Self::new(id, cwd, None) }
	}

	/// A board block's file and view.
	pub fn board(&self) -> Option<&BoardBlock> {
		match &self.body {
			Body::Board(block) => Some(block),
			_ => None,
		}
	}

	/// A board block's file and view, mutably.
	pub fn board_mut(&mut self) -> Option<&mut BoardBlock> {
		match &mut self.body {
			Body::Board(block) => Some(block),
			_ => None,
		}
	}
}

impl Session {
	/// Opens a board block showing `path` where `how` says (on this machine:
	/// boards open locally); it takes focus. A board already open in a block
	/// of this host is focused instead ([`Where::Default`]). Returns the
	/// block's id.
	pub fn new_board(&mut self, path: PathBuf, how: Where) -> u64 {
		if self.current_host() != hosts::LOCAL {
			self.switch_host(hosts::LOCAL);
		}
		if how == Where::Default
			&& let Some(id) = self.board_showing(&path)
		{
			self.focus(id);
			return id;
		}
		let cwd = path
			.parent()
			.filter(|p| !p.as_os_str().is_empty())
			.map_or_else(|| self.start_dir(), Path::to_path_buf);
		let focus = self.focus_id();
		let id = self.id();
		self
			.panes
			.push(Pane::board_block(id, cwd, BoardBlock::new(path)));
		match how {
			Where::Tab => self.open_beside(None, id),
			Where::Below => self.open_split(focus, id, super::Axis::Column),
			Where::Pip => {
				if self.open_pip(id).is_none() {
					self.open_beside(None, id);
				}
			},
			Where::Split(target, dir) => self.split_file(target, id, dir),
			Where::Default | Where::Preview | Where::Beside | Where::Replace(_) => {
				self.open_beside(focus, id);
			},
		}
		id
	}

	/// The local board block in a tab showing `path`.
	fn board_showing(&self, path: &Path) -> Option<u64> {
		self
			.tabs
			.iter()
			.flat_map(super::Tab::blocks)
			.filter(|&id| hosts::host_of(id) == hosts::LOCAL)
			.find(|&id| {
				self
					.pane(id)
					.and_then(Pane::board)
					.is_some_and(|b| b.path == path)
			})
	}

	/// Changes board block `id` with `f`, then marks the session changed
	/// when it did.
	fn edit_board(&mut self, id: u64, f: impl FnOnce(&mut BoardBlock)) {
		let Some(block) = self.pane_mut(id).and_then(Pane::board_mut) else {
			return;
		};
		let before = block.clone();
		f(block);
		if *block != before {
			self.touch();
		}
	}

	/// Shows board block `id` as `view`.
	pub fn set_board_view(&mut self, id: u64, view: View) {
		self.edit_board(id, |b| b.view = view);
	}

	/// Hides (or shows) board block `id`'s done cards.
	pub fn set_board_hide_done(&mut self, id: u64, hide: bool) {
		self.edit_board(id, |b| b.hide_done = hide);
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::{BoardBlock, TITLE, View};
	use crate::session::{Pane, Session, file::Where};

	#[test]
	fn blocks_round_trip_and_minimal_ones_take_defaults() {
		let block = BoardBlock {
			view: View::List,
			hide_done: true,
			..BoardBlock::new(PathBuf::from("/work/TODO.md"))
		};
		assert_eq!(block.name(), "TODO.md");
		let back: BoardBlock =
			serde_json::from_str(&serde_json::to_string(&block).expect("save")).expect("load");
		assert_eq!(back, block);
		let old: BoardBlock = serde_json::from_str(r#"{"path":"/a.md"}"#).expect("minimal");
		assert_eq!(old, BoardBlock::new(PathBuf::from("/a.md")));
		assert_eq!(BoardBlock::new(PathBuf::from("/")).name(), TITLE);
		for view in View::ALL {
			assert_eq!(View::from_code(view.code()), Some(view));
		}
	}

	#[test]
	fn opening_a_board_again_focuses_its_block_unless_asked_for_another() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let path = PathBuf::from("/work/TODO.md");
		let first = s.new_board(path.clone(), Where::Default);
		assert_eq!(s.pane(first).map(|p| p.cwd.clone()), Some(PathBuf::from("/work")));
		let other = s.new_board(PathBuf::from("/work/b.md"), Where::Default);
		assert_ne!(other, first);
		assert_eq!(s.new_board(path.clone(), Where::Default), first);
		assert_eq!(s.focus_id(), Some(first));
		let second = s.new_board(path, Where::Beside);
		assert_ne!(second, first, "an explicit placement opens another block");
		assert!(s.pane(second).and_then(Pane::board).is_some());
	}

	#[test]
	fn setters_change_the_block() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let id = s.new_board(PathBuf::from("/work/TODO.md"), Where::Default);
		s.set_board_view(id, View::List);
		s.set_board_hide_done(id, true);
		let block = s.pane(id).and_then(Pane::board).expect("block");
		assert_eq!((block.view, block.hide_done), (View::List, true));
	}
}
