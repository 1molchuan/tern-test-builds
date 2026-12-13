//! Setting the selections and editing through them: expand and shrink,
//! goto, the status facts, copy, applying transactions and inserting text.

use std::ops::Range;

use stencil_textbuf::{Selections, Transaction};
use stencil_ui::Ui;

use crate::{
	A11Y_MS, BRACKET_SCAN, COPIED_MS, CodeView, Document, Facts, Layout, comments, edit, eol_str,
	expand, language_name,
};

impl CodeView {
	/// The bytes the view shows: the document, or an inline view's lines.
	pub(crate) fn whole(&self, doc: &Document) -> Range<usize> {
		if self.layout == Layout::Inline {
			let lines = self.text.map.lines();
			doc.text.line_to_byte(lines.start)..doc.text.line_range(lines.end - 1).end
		} else {
			0..doc.text.len()
		}
	}

	/// Expand selection (`shrink` false: every selection grows to the next
	/// larger enclosing range, [`expand`]) or shrink selection (back to the
	/// selections the last expand replaced).
	pub(crate) fn expand_selection<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		shrink: bool,
	) {
		let sels = if shrink {
			let Some(sels) = self.search.expansion.shrink(&self.sels, doc.version) else {
				return;
			};
			sels
		} else {
			let grown = {
				let quoted = |at: usize| self.quoted(doc, at);
				let string = |at: usize| self.string_at(doc, at);
				let ast_grow = |r: Range<usize>| doc.ast_expand(r);
				let scope = expand::Scope {
					text:     &doc.text,
					quoted:   &quoted,
					string:   &string,
					doc:      self.whole(doc),
					limit:    BRACKET_SCAN,
					ast_grow: Some(&ast_grow),
				};
				expand::expand(&scope, &self.sels)
			};
			self
				.search
				.expansion
				.expanded(&self.sels, &grown, doc.version);
			grown
		};
		self.set_selections(ui, doc, sels);
	}

	/// Replaces the selections (a motion, a click, find), keeping the carets
	/// on screen and restarting the blink.
	pub fn set_selections<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, sels: Selections) {
		self.catch_up(doc);
		let prev = std::mem::replace(&mut self.sels, sels);
		self.sels.clamp(&doc.text);
		self.snap_selections(Some(&prev));
		if self.ghost.active.as_ref().is_some_and(|g| {
			self.sels.len() != 1
				|| !self.sels.primary().is_empty()
				|| self.sels.primary().head != g.anchor
		}) {
			self.drop_ghost_quiet();
		}
		self.carets.epoch = ui.now;
		let head = self.sels.primary().head;
		self.reveal(ui, doc, head, false);
		self.work.a11y_due = ui.now + A11Y_MS;
	}

	/// Places a single caret at byte `at`.
	pub fn set_caret<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, at: usize) {
		self.set_selections(ui, doc, Selections::caret(at));
	}

	/// Goes to 1-based `line` and `col` (display column; `None`: the first
	/// non-blank), centers it and flashes it for [`FLASH_MS`](crate::FLASH_MS).
	pub fn goto<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		line: usize,
		col: Option<u32>,
	) {
		self.catch_up(doc);
		let line = line.clamp(1, doc.text.len_lines()) - 1;
		self.unfold_hiding(line);
		let row = self.text.map.row_of(line);
		let at = if let Some(c) = col {
			self
				.text
				.map
				.hit(&doc.text, row, f64::from(c.saturating_sub(1)))
		} else {
			let range = doc.text.line_range(line);
			let blanks = doc
				.text
				.chars_at(range.start)
				.take_while(|c| *c == ' ' || *c == '\t')
				.count();
			range.start + blanks.min(range.len())
		};
		self.sels = Selections::caret(at);
		self.snap_selections(None);
		self.carets.epoch = ui.now;
		self.rows.frame.borrow_mut().flash = Some((line, ui.now));
		self.reveal(ui, doc, at, true);
		self.work.a11y_due = ui.now + A11Y_MS;
	}

	/// `Ln 12, Col 4`, or `3 selections` with several.
	pub fn summary(&self) -> String {
		let frame = self.rows.frame.borrow();
		if self.sels.len() > 1 {
			return stencil_i18n::tr!("editor.selections", count = self.sels.len());
		}
		let (line, col) = frame
			.carets
			.first()
			.and_then(|c| frame.index(c.row).map(|i| (frame.rows[i].line, c.col)))
			// A row an edit re-marked has no line until it is painted again.
			.filter(|&(line, _)| line != usize::MAX)
			.unwrap_or((0, 0));
		stencil_i18n::tr!("editor.position", line = line + 1, column = col + 1)
	}

	/// The status facts.
	pub fn facts(&mut self, doc: &Document) -> Facts {
		self.catch_up(doc);
		let p = self.sels.primary();
		let (line, _, col) = self.text.map.point(&doc.text, p.head);
		let selected = self
			.sels
			.iter()
			.map(|s| doc.text.byte_to_char(s.end()) - doc.text.byte_to_char(s.start()))
			.sum();
		Facts {
			line: line + 1,
			col: col + 1,
			selections: self.sels.len(),
			selected,
			eol: doc.meta.stored.eol,
			encoding: doc.meta.stored.encoding.name(),
			indent: doc.meta.indent,
			language: language_name(&doc.meta.grammar()),
		}
	}

	/// Copies the selections (or the carets' lines) to the clipboard with a
	/// copy flash; false when there is nothing to copy.
	pub fn copy<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) -> bool {
		self.catch_up(doc);
		let text = edit::copied(&doc.text, &self.sels);
		if text.is_empty() {
			return false;
		}
		ui.copy(text);
		self.rows.frame.borrow_mut().copied = ui.now + COPIED_MS;
		ui.mark_paint(self.nodes.text);
		true
	}

	/// Applies a local transaction built from this view's selections: the
	/// document changes, the view follows (its own carets become the
	/// transaction's `after`), the caret stays visible. The caller tells
	/// the host ([`CodeHost::edited`](crate::CodeHost::edited)).
	pub fn apply<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &mut Document, tx: &Transaction) {
		let _span = tracing::trace_span!("code_edit").entered();
		doc.apply(tx);
		self.follow(doc);
		self.sels = tx.after.clone();
		self.sels.clamp(&doc.text);
		self.snap_selections(None);
		self.after_edit(ui, doc);
	}

	/// After a change the view made: blink restarts, the caret shows, the
	/// accessibility window refreshes soon.
	pub(crate) fn after_edit<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.carets.epoch = ui.now;
		self.search.find.edited();
		let head = self.sels.primary().head;
		self.reveal(ui, doc, head, false);
		self.work.a11y_due = ui.now + A11Y_MS;
	}

	/// Inserts `s` at every selection (an app's insert path, host actions);
	/// returns the transaction for
	/// [`CodeHost::edited`](crate::CodeHost::edited), `None` when read-only.
	pub fn insert_text<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		s: &str,
	) -> Option<Transaction> {
		if doc.read_only() {
			return None;
		}
		self.catch_up(doc);
		let tx = {
			let quoted = |_: usize| false;
			let cx = self.ctx(doc, &quoted, ui.now);
			match edit::paste(&cx, s) {
				edit::Outcome::Edit(tx) => tx,
				_ => return None,
			}
		};
		self.apply(ui, doc, &tx);
		Some(tx)
	}

	/// The editing context over `doc` and the selections.
	pub(crate) fn ctx<'a>(
		&'a self,
		doc: &'a Document,
		quoted: &'a dyn Fn(usize) -> bool,
		now: f64,
	) -> edit::Ctx<'a> {
		let grammar = doc.meta.grammar();
		let comments = comments(&grammar);
		edit::Ctx {
			text: &doc.text,
			sels: &self.sels,
			unit: crate::document::indent_unit(doc.meta.indent),
			tab: self.text.map.tab(),
			eol: eol_str(doc.meta.stored.newline),
			line_cmt: comments.0,
			block: comments.1,
			tags: stencil_highlight::tags(&grammar),
			quoted,
			now,
			atoms: self.edit_atoms(),
		}
	}
}
