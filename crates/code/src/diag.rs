//! Diagnostics: ranges of a code view's text a host marks with a severity
//! and a message (a SQL error, invalid JSON), drawn as squiggles under the
//! text ([`super::paint`]) and explained in a small note under the range
//! while the primary caret is inside it or the pointer rests over it.
//!
//! The host sets them ([`super::CodeView::set_diagnostics`]); they follow
//! later edits (their ranges map through each change) until the host sets
//! new ones.

use std::ops::Range;

use stencil_textbuf::{Bias, ChangeSet};

/// How bad a diagnostic is: its squiggle's and note's tone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Severity {
	/// Something is wrong (`--ed-diag-error`).
	Error,
	/// Something may be wrong (`--ed-diag-warn`).
	Warning,
	/// A remark (`--ed-diag-info`).
	Info,
}

impl Severity {
	/// Its paint code in [`super::paint::Row::diags`].
	pub const fn code(self) -> u8 {
		match self {
			Self::Error => 0,
			Self::Warning => 1,
			Self::Info => 2,
		}
	}

	/// Its class on the note.
	const fn class(self) -> &'static str {
		match self {
			Self::Error => "error",
			Self::Warning => "warn",
			Self::Info => "info",
		}
	}
}

/// One marked range of the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
	/// Document bytes it covers (an empty range marks the character at its
	/// start).
	pub range:    Range<usize>,
	/// How bad it is.
	pub severity: Severity,
	/// What is wrong, shown in the note.
	pub message:  String,
}

impl Diagnostic {
	/// An error over `range`.
	pub fn error(range: Range<usize>, message: impl Into<String>) -> Self {
		Self { range, severity: Severity::Error, message: message.into() }
	}

	/// Whether byte `at` falls in it (its end included, so a caret right
	/// after the marked text still names it).
	pub fn touches(&self, at: usize) -> bool {
		self.range.start <= at && at <= self.range.end.max(self.range.start + 1)
	}
}

/// A view's diagnostics and the note explaining one.
#[derive(Debug, Default)]
pub struct Diagnostics {
	/// The diagnostics, by start.
	pub list:  Vec<Diagnostic>,
	/// The one under the pointer.
	pub hover: Option<usize>,
	/// The note: which diagnostic it explains and its element.
	pub note:  Option<(usize, stencil_ui::NodeId)>,
}

impl Diagnostics {
	/// Replaces the list (sorted by start; ranges clamped to `len`).
	pub fn set(&mut self, mut list: Vec<Diagnostic>, len: usize) {
		for d in &mut list {
			d.range.start = d.range.start.min(len);
			d.range.end = d.range.end.clamp(d.range.start, len);
		}
		list.sort_by_key(|d| d.range.start);
		self.list = list;
		self.hover = None;
	}

	/// Maps the ranges through an edit.
	pub fn map(&mut self, changes: &ChangeSet) {
		for d in &mut self.list {
			let start = changes.map(d.range.start, Bias::After);
			let end = changes.map(d.range.end, Bias::Before).max(start);
			d.range = start..end;
		}
	}

	/// The diagnostic the note explains: the hovered one, else the first
	/// one the caret at `caret` touches.
	pub fn shown(&self, caret: usize) -> Option<usize> {
		self
			.hover
			.or_else(|| self.list.iter().position(|d| d.touches(caret)))
	}

	/// The diagnostic covering byte `at` (the pointer), if any.
	pub fn at(&self, at: usize) -> Option<usize> {
		self
			.list
			.iter()
			.position(|d| d.range.start <= at && at < d.range.end.max(d.range.start + 1))
	}

	/// The note element's class for diagnostic `i`.
	pub fn note_class(&self, i: usize) -> &'static str {
		self.list.get(i).map_or("error", |d| d.severity.class())
	}
}

#[cfg(test)]
mod tests {
	use stencil_textbuf::ChangeSet;

	use super::*;

	#[test]
	fn ranges_follow_edits_before_and_inside_them() {
		let text = "SELECT * FROM nope;";
		let mut d = Diagnostics::default();
		d.set(vec![Diagnostic::error(14..18, "no such table: nope")], text.len());
		// Insert two bytes at the start: the range shifts.
		let cs = ChangeSet::insert(text.len(), 0, "  ");
		d.map(&cs);
		assert_eq!(d.list[0].range, 16..20);
		// Delete the whole marked word: the range collapses, not inverts.
		let cs = ChangeSet::delete(text.len() + 2, 16..20);
		d.map(&cs);
		assert_eq!(d.list[0].range, 16..16);
	}

	#[test]
	fn the_caret_names_the_diagnostic_it_touches_and_hover_wins() {
		let mut d = Diagnostics::default();
		d.set(vec![Diagnostic::error(10..12, "b"), Diagnostic::error(0..4, "a")], 20);
		assert_eq!(d.list[0].message, "a", "sorted by start");
		assert_eq!(d.shown(4), Some(0), "the end touches");
		assert_eq!(d.shown(6), None);
		assert_eq!(d.at(4), None, "the pointer needs to be over the text");
		d.hover = Some(1);
		assert_eq!(d.shown(2), Some(1));
	}

	#[test]
	fn ranges_clamp_to_the_text() {
		let mut d = Diagnostics::default();
		d.set(vec![Diagnostic::error(30..40, "x")], 20);
		assert_eq!(d.list[0].range, 20..20);
	}
}
