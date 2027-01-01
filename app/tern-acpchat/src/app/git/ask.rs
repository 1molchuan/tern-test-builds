//! Lines picked in the Git page's diff: to stage, to discard, or to tell the
//! agent of the chat about.

use std::fmt::Write as _;

use stencil_git::{
	model::{DiffDoc, RowKind, short},
	ops::Op,
};
use stencil_i18n::tr;

use super::{App, Doomed, GitPage, Ui};
use crate::{
	composer::Composer,
	history::History,
	secrets::detect,
	view::{
		dock::{Delivery, Own, Queued},
		git::{
			Field, Focus, LineHit, Tone, patch,
			rows::{Area, File},
		},
	},
};

/// The most lines quoted to the agent; it reads more by itself.
const QUOTED: usize = 400;

/// What the agent is told about, with what it is shown of it.
struct About {
	/// `src/a.rs:3-9`.
	place: String,
	/// What the agent alone reads.
	note:  String,
}

impl GitPage {
	/// Picks the line clicked, or lets it go again; with a modifier held, every
	/// line from the last one picked to it.
	pub(super) fn pick_line(&mut self, hit: LineHit) {
		let Some(doc) = self.doc().cloned() else {
			return;
		};
		let Some(at) = patch::row_of(&doc, hit.old, hit.new) else {
			return;
		};
		let lines = |at: &usize| doc.rows[*at].kind != RowKind::Hunk;
		let run = self.anchor.filter(|_| hit.range).map(|from| {
			(from.min(at)..=from.max(at))
				.filter(lines)
				.collect::<Vec<_>>()
		});
		// What is being written is about these lines then.
		if self.focus != Focus::Field(Field::Ask) {
			self.focus = Focus::Diff;
		}
		self.doomed = None;
		match run {
			Some(run) => self.picked.extend(run),
			None if !self.picked.remove(&at) => {
				self.picked.insert(at);
				self.anchor = Some(at);
			},
			None => self.anchor = None,
		}
	}

	/// Lets every line go, and what was being written about them.
	pub(super) fn unpick(&mut self) {
		self.picked.clear();
		self.anchor = None;
		self.asking = false;
		self.doomed = None;
		if self.focus == Focus::Field(Field::Ask) {
			self.focus = Focus::Diff;
		}
	}

	/// Another file is shown: its lines are others. What is being written stays
	/// under the keys.
	pub(super) fn pass_on(&mut self) {
		let writes = self.focus == Focus::Field(Field::Ask);
		self.picked.clear();
		self.anchor = None;
		self.asking = writes;
		self.doomed = None;
	}

	/// The lines picked that staging and discarding act on.
	pub(super) fn picked_changes(&self) -> Option<(&File, &DiffDoc)> {
		let (file, doc) = self.file().zip(self.doc())?;
		let changed = self.picked.iter().any(|&at| patch::changes(doc, at));
		(changed && doc.patchable && file.area != Area::Commit).then_some((file, doc))
	}

	/// Stages the lines picked, or takes them out of the index.
	pub(super) fn stage_picked(&mut self) {
		let Some((file, doc)) = self.picked_changes() else {
			return;
		};
		let (path, lines) = (file.path.clone(), patch::picked_lines(doc, &self.picked));
		let op = if file.area == Area::Staged {
			Op::UnstageLines { path, lines }
		} else {
			Op::StageLines { path, lines }
		};
		self.picked.clear();
		self.run(op);
	}

	/// Discards the lines picked, once asked twice: that can't be undone.
	pub(super) fn discard_picked(&mut self) {
		if self.picked_changes().is_some() {
			self.discard(Doomed::Lines);
		}
	}

	/// Opens the field for the agent, on the lines picked, the hunk gone to or
	/// the file.
	pub(super) fn ask(&mut self) {
		if self.file().is_some() {
			self.asking = true;
			self.focus = Focus::Field(Field::Ask);
		}
	}

	/// What is asked about: the lines picked, else the current hunk of the
	/// hunks view, else the whole file.
	fn about(&self) -> Option<About> {
		let (file, doc) = self.file().zip(self.doc())?;
		let mut rows = self.picked.clone();
		if rows.is_empty()
			&& let Some(hunk) = self.hunk().and_then(|at| doc.hunks.get(at))
		{
			rows.extend(stencil_git::repo::hunk_rows(doc, hunk.row));
		}
		let [old, new] = patch::numbers(doc, &rows);
		// New numbers are the file's as it is; a removed line has only its old.
		let (lines, gone) = if new.is_empty() {
			(old, true)
		} else {
			(new, false)
		};
		let mut place = file.path.clone();
		if let (Some(first), Some(last)) = (lines.iter().min(), lines.iter().max()) {
			let _ = write!(place, ":{first}");
			if last > first {
				let _ = write!(place, "-{last}");
			}
		}
		let of = match file.area {
			Area::Unstaged => "its unstaged changes".to_owned(),
			Area::Staged => "its staged changes".to_owned(),
			Area::Commit => {
				let detail = self.repo.detail.as_deref()?;
				format!("commit {} ({})", short(&detail.id), detail.subject)
			},
		};
		let mut note = format!(
			"The user wrote this on the chat's Git page, looking at {} in {} ({of}).",
			file.path,
			self.repo.root.display()
		);
		if gone && !lines.is_empty() {
			note.push_str(" The line numbers are those of removed lines, in the file before.");
		}
		if !rows.is_empty() {
			let quote = patch::quote(doc, &rows);
			let whole = quote.lines().count() <= QUOTED && detect::find(&quote).is_empty();
			if whole {
				let longest = quote.split(|c| c != '`').map(str::len).max().unwrap_or(0);
				let fence = "`".repeat(longest.max(2) + 1);
				let _ = write!(note, " The lines they mean:\n\n{fence}diff\n{quote}{fence}");
			} else {
				note.push_str(" Read the lines they mean in the repository.");
			}
		}
		Some(About { place, note })
	}
}

impl App {
	/// Sends the agent what was written in the field, with what it is about.
	pub(super) fn ask_agent(&mut self, ui: &mut Ui) {
		let Some(page) = &mut self.screen.git else {
			return;
		};
		if page.ask.text.trim().is_empty() {
			return;
		}
		let Some(About { place, note }) = page.about() else {
			return;
		};
		let words = std::mem::replace(&mut page.ask, Composer::new(History::default())).text;
		page.unpick();
		let words = words.trim();
		// First, it would be a command.
		let text = if words.starts_with('/') {
			format!("`{place}`\n\n{words}")
		} else {
			format!("{words}\n\n`{place}`")
		};
		self.dispatch(ui, Queued {
			text,
			attachments: Vec::new(),
			delivery: Delivery::FollowUp,
			held: false,
			own: Some(Own { note: Some(note), label: None }),
		});
		let waits = !self.prompts.queue.is_empty();
		let agent = self.name().to_owned();
		if let Some(page) = &mut self.screen.git {
			let said = if waits {
				tr!("git.ask_queued", agent = agent)
			} else {
				tr!("git.ask_sent", agent = agent)
			};
			page.say(Tone::Success, said);
		}
	}
}
