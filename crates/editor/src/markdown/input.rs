//! The editor's input: text intents from the edit context (typing, IME
//! composition, editing commands, paste), the Markdown chords
//! ([`super::keys`]), the pointer (caret, word and block selection, atoms,
//! links, the margin), drops of files, and the clipboard with its HTML flavor.
//!
//! Every handler re-borrows the editor and its document through
//! [`EditorHost::editor`] and gives the borrow back before telling the host
//! what happened (`edited`, `selection_changed`, `refused`, `open`, `menu`).

use std::ops::Range;

use stencil_kit::markdown::TaskToggle;
use stencil_markdown::{AtomKind, Marks, RunKind};
use stencil_textbuf::{Selection, Transaction};
use stencil_ui::{
	BeforeInput, DropOp, EditCommand, Event, EventKind, Key, NodeId, PointerButton, Ui,
};

use super::{
	MarkdownEditor, Preedit,
	keys::Chord,
	ops::{
		self, Ctx, Pending,
		block::{self, Unit},
		nav, table,
	},
};
use crate::{Document, EditorHost, EditorMut, MenuContext, OpenTarget};

/// What a handler did, reported to the host after the borrow.
pub enum Did {
	/// Nothing.
	Nothing,
	/// The selection moved.
	Moved,
	/// An edit was applied.
	Edited(Transaction),
	/// Refused: read-only.
	Refused,
	/// Open a link.
	Open(OpenTarget),
	/// Put text (and its HTML) on the clipboard.
	Copy(String, String),
	/// Ask the host for a clipboard image.
	PasteImage,
	/// Ask the host for an image file.
	PickImage,
}

/// Runs `f` on block `id`'s editor and document, the editor caught up with
/// the document first: its inline code views edit the document without
/// it, and an op on the text it showed before would not apply.
pub fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut MarkdownEditor, &mut Ui<A>, &mut Document) -> R,
) -> Option<R> {
	let EditorMut { ui, view, doc } = app.editor(id)?;
	let mut doc = doc?;
	let ed = view.markdown_mut()?;
	ed.show(ui, &doc);
	Some(f(ed, ui, &mut doc))
}

/// Tells the host what a handler did.
pub fn report<A: EditorHost>(app: &mut A, id: u64, did: Did) {
	match did {
		Did::Nothing => {},
		Did::Moved => app.selection_changed(id),
		Did::Edited(tx) => {
			app.edited(id, &tx);
			app.selection_changed(id);
		},
		Did::Refused => app.refused(id),
		Did::Open(target) => app.open(id, &target, stencil_ui::Modifiers::default()),
		Did::Copy(text, html) => {
			let input = &mut app.ui().input;
			input.copied = Some(text);
			input.copied_html = Some(html);
		},
		Did::PasteImage => {
			app.paste_image(id);
		},
		Did::PickImage => {
			if !app.pick_image(id) {
				// No picker: an image with its path to type.
				let did = with(app, id, |ed, ui, doc| {
					ed.edit(ui, doc, |ctx, sel| {
						let q = sel.head..sel.head;
						block::insert_block(ctx, sel, q, &block::Insert::Image(String::new()))
					})
				});
				report(app, id, did.unwrap_or(Did::Nothing));
			}
		},
	}
}

/// The context menu's Copy Image (`source` false) or Copy Mermaid Source
/// on block `id`: the diagram the menu was opened on.
pub fn menu_diagram<A: EditorHost>(app: &mut A, id: u64, source: bool) {
	let Some(Some(diagram)) = with(app, id, |ed, _, _| ed.menu_diagram.clone()) else {
		return;
	};
	if source {
		app.ui().input.copied = Some(diagram);
	} else {
		crate::media::copy_diagram(app, id, &diagram);
	}
}

/// The context menu's Cut, Copy and Select all on block `id`: the editing
/// commands, except that Copy with nothing selected copies the block the
/// menu was opened on.
pub fn menu_command<A: EditorHost>(app: &mut A, id: u64, cmd: EditCommand) {
	let did = with(app, id, |ed, ui, doc| {
		if matches!(cmd, EditCommand::Copy) && ed.sel.is_empty() && ed.picked.is_empty() {
			let unit = ed.menu_unit.clone()?;
			return ed.units_copied(&[unit]).map(|(t, h)| Did::Copy(t, h));
		}
		Some(command(ed, ui, doc, cmd))
	});
	report(app, id, did.flatten().unwrap_or(Did::Nothing));
}

/// Attaches the editor's handlers.
pub fn wire<A: EditorHost>(ui: &mut Ui<A>, root: NodeId, id: u64) {
	ui.on(root, EventKind::BeforeInput, move |app: &mut A, ev| before_input(app, id, ev));
	ui.on(root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));
	// The whole scroller: a press beside the column lands on its line.
	ui.on(root, EventKind::PointerDown, move |app: &mut A, ev| pointerdown(app, id, ev));
	ui.on(root, EventKind::PointerMove, move |app: &mut A, ev| pointermove(app, id, ev));
	ui.on(root, EventKind::PointerUp, move |app: &mut A, ev| pointerup(app, id, ev));
	ui.on(root, EventKind::PointerLeave, move |app: &mut A, _ev| {
		let _ = with(app, id, |ed, ui, _| ed.menus.leave(ui));
	});
	ui.on(root, EventKind::Scroll, move |app: &mut A, _ev| {
		let _ = with(app, id, |ed, ui, _| {
			ed.dirty = true;
			ed.menus.scrolled(ui);
			// The IME window follows the caret.
			super::overlay::update(ed, ui);
		});
	});
	ui.on(root, EventKind::Focus, move |app: &mut A, _ev| {
		let _ = with(app, id, |ed, ui, _| {
			ed.epoch = ui.now;
			super::overlay::update(ed, ui);
		});
	});
	ui.on(root, EventKind::Blur, move |app: &mut A, _ev| {
		let _ = with(app, id, |ed, ui, _| {
			ed.preedit = None;
			super::overlay::update(ed, ui);
		});
	});
	ui.on(root, EventKind::DragOver, move |_app: &mut A, ev| {
		if ev
			.data
			.as_ref()
			.is_some_and(|d| !d.files.is_empty() || d.text.is_some() || !d.urls.is_empty())
		{
			ev.set_drop_operation(Some(DropOp::Copy));
			ev.prevent();
		}
	});
	ui.on(root, EventKind::Drop, move |app: &mut A, ev| dropped(app, id, ev));
}

impl MarkdownEditor {
	/// The context of the chunks holding `range` (and, `wide`, one chunk
	/// on each side: block ops reach the neighboring block) for an op.
	pub(super) fn ctx<R>(
		&mut self,
		range: Range<usize>,
		wide: bool,
		f: impl FnOnce(&Ctx) -> R,
	) -> R {
		if self.chunks.list.is_empty() {
			let map = stencil_markdown::SourceMap::default();
			let ctx = Ctx {
				src:   "",
				map:   &map,
				base:  0,
				len:   0,
				style: &self.chunks.style,
				defs:  &self.chunks.defs,
			};
			return f(&ctx);
		}
		let a = self.chunks.index_of(range.start);
		let b = self.chunks.index_of(range.end);
		let r = if wide {
			a.saturating_sub(1)..(b + 2).min(self.chunks.list.len())
		} else {
			a..b + 1
		};
		let span = self.chunks.span(r.clone());
		let (base, map) = self.chunks.region(r);
		let src = &self.chunks.src[span];
		let ctx = Ctx {
			src,
			map: &map,
			base,
			len: self.chunks.src.len(),
			style: &self.chunks.style,
			defs: &self.chunks.defs,
		};
		f(&ctx)
	}

	/// Runs op `op` on the selection (over the chunks around it) and
	/// applies its transaction.
	pub(super) fn edit<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		op: impl FnOnce(&Ctx, Selection) -> Option<Transaction>,
	) -> Did {
		if !self.editable || doc.read_only() {
			return Did::Refused;
		}
		let sel = self.sel;
		let tx = self.ctx(sel.range(), true, |ctx| op(ctx, sel));
		match tx {
			Some(tx) => self.commit(ui, doc, tx),
			None => Did::Nothing,
		}
	}

	/// Applies `tx` (built from this view's selection) to the document and
	/// shows it; the caret goes where the op put it.
	pub(super) fn commit<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		mut tx: Transaction,
	) -> Did {
		if tx.changes.is_empty() {
			self.set_selection(ui, tx.after.primary());
			return Did::Moved;
		}
		tx.at_ms = ui.now;
		doc.apply(&tx);
		self.show(ui, doc);
		// The op placed the caret: a space typed at a table cell's end (or
		// before a heading's closing `#`s) parses as hidden padding until
		// the next character, and snapping would put that character before
		// it (the space would be lost).
		self.sel = tx.after.primary();
		self.picked.clear();
		self.goal = None;
		self.epoch = ui.now;
		self.reveal(ui, doc, self.sel.head, false);
		super::overlay::update(self, ui);
		Did::Edited(tx)
	}

	/// Moves the selection's head to `to` (`extend`: keeping the anchor).
	fn move_to<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		to: usize,
		extend: bool,
	) -> Did {
		let sel = if extend {
			Selection::new(self.sel.anchor, to)
		} else {
			Selection::caret(to)
		};
		self.set_selection(ui, sel);
		self.reveal(ui, doc, to, false);
		Did::Moved
	}

	/// Types `text` at the selection: wraps a selection for `` ` `` `*` `_`
	/// `~`, escapes it in a table cell, opens the slash menu for `/`, and
	/// keeps marks pending when Markdown could not give the typed text the
	/// marks it should have (a space at a bold run's end).
	pub(super) fn type_text<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		text: &str,
	) -> Did {
		if !self.editable || doc.read_only() {
			return Did::Refused;
		}
		if !self.picked.is_empty() {
			// Typing over a block selection starts at its first block's end.
			let first = self.picked[0].clone();
			self.picked.clear();
			self.remark_picked(ui);
			let at = self.snap(first.end);
			self.sel = Selection::caret(at);
		}
		let sel = self.sel;
		if !sel.is_empty() {
			let mark = match text {
				"`" => Some(Marks::CODE),
				"*" | "_" => Some(Marks::EM),
				"~" => Some(Marks::DEL),
				_ => None,
			};
			if let Some(mark) = mark {
				self.chunks.settle_style();
				return self.edit(ui, doc, |ctx, sel| ops::toggle(ctx, sel, mark));
			}
		}
		let in_table = self.ctx(sel.range(), false, |ctx| {
			ctx.local(sel.head)
				.and_then(|l| table::cell_at(ctx, l))
				.is_some()
		});
		let pending = self.pending;
		if !pending.is_empty() {
			self.chunks.settle_style();
		}
		let (intended, _) =
			self.ctx(sel.range(), false, |ctx| ops::marks_at(ctx, Selection::caret(sel.start())));
		let intended = apply_pending(intended, pending);
		let did = if in_table {
			self.edit(ui, doc, |ctx, sel| table::typed(ctx, sel, text, pending))
		} else {
			self.edit(ui, doc, |ctx, sel| ops::insert(ctx, sel, text, pending))
		};
		if let Did::Edited(_) = &did {
			let caret = self.sel.head;
			let (actual, _) =
				self.ctx(caret..caret, false, |ctx| ops::marks_at(ctx, Selection::caret(caret)));
			let (on, off) = (diff(intended, actual), diff(actual, intended));
			self.pending = Pending { on, off };
			if text == "/" {
				self.open_slash(ui, caret - 1);
			} else if self.menus.slash.is_some() {
				self.update_slash(ui);
			}
		}
		did
	}

	/// Whether `target` is inside an attached inline code view: the input
	/// it gets (bubbling up to the editor from there) is the view's alone.
	fn in_code<A: 'static>(&self, ui: &Ui<A>, target: NodeId) -> bool {
		self
			.codes
			.iter()
			.any(|c| c.attached && super::view::is_inside(ui, target, c.view.root()))
	}

	/// A collapsed ⌘B/⌘I/⇧⌘X: the next typed text toggles `mark`.
	fn toggle_pending(&mut self, mark: Marks) {
		let head = self.sel.head;
		let (marks, _) =
			self.ctx(head..head, false, |ctx| ops::marks_at(ctx, Selection::caret(head)));
		let has = apply_pending(marks, self.pending).contains(mark);
		self.pending = self.pending.toggle(mark, has);
	}

	/// ⌘B/⌘I/⇧⌘X: wraps or unwraps the selection, or toggles a pending
	/// mark at a caret.
	fn format<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, mark: Marks) -> Did {
		if !self.editable || doc.read_only() {
			return Did::Refused;
		}
		self.chunks.settle_style();
		if self.sel.is_empty() {
			self.toggle_pending(mark);
			return Did::Nothing;
		}
		self.edit(ui, doc, |ctx, sel| ops::toggle(ctx, sel, mark))
	}

	/// The visual line's start or end at the caret (⌘← / ⌘→).
	fn line_edge<A: EditorHost>(&self, ui: &mut Ui<A>, end: bool) -> Option<usize> {
		let rect = self.caret_rect(ui, self.sel.head)?;
		let col = ui.rect(self.col);
		let x = if end {
			col.x + col.w - 1.0
		} else {
			col.x + 1.0
		};
		self.offset_at(ui, x, rect.y + rect.h / 2.0)
	}

	/// ↑/↓: the stop on the line above or below at the goal x; into an
	/// inline code block when the line is one.
	fn vertical<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		down: bool,
		extend: bool,
	) -> Did {
		let Some(rect) = self.caret_rect(ui, self.sel.head) else {
			return Did::Nothing;
		};
		let x = *self.goal.get_or_insert(rect.x);
		let step = rect.h.max(8.0);
		let mut y = if down {
			rect.y + rect.h + step * 0.5
		} else {
			rect.y - step * 0.5
		};
		let view = ui.rect(self.root);
		// Keep the target on screen (the page scrolls with the caret).
		if y < view.y || y > view.y + view.h {
			let now = ui.node(self.root).scroll;
			let dy = if down { step * 2.0 } else { -step * 2.0 };
			ui.set_scroll(self.root, now[0], (now[1] + dy).max(0.0));
			self.sync_chunks(ui, doc);
			y += -dy;
		}
		// Into an inline code block?
		if !extend
			&& let Some(k) = self.codes.iter().position(|c| {
				c.attached && {
					let r = ui.rect(c.view.root());
					r.y <= y && y <= r.y + r.h
				}
			}) {
			let body = self.codes[k].body.clone();
			let at = if down {
				body.start
			} else {
				doc.text.line_to_byte(doc.text.byte_to_line(body.end))
			};
			let code = &mut self.codes[k].view;
			code.focus(ui);
			code.set_caret(ui, doc, at);
			return Did::Moved;
		}
		let target = self.offset_at(ui, x, y);
		let head = self.sel.head;
		let to = match target {
			Some(t) if t != head => t,
			_ if down => self.snap(self.chunks.src.len()),
			_ => self.snap(0),
		};
		let goal = self.goal;
		let did = self.move_to(ui, doc, to, extend);
		self.goal = goal;
		did
	}

	/// ⌫ (and ⌥⌫, ⌘⌫): block selection, selection, or the unit before the
	/// caret; at a block's start after a non-text block, that block gets
	/// selected.
	fn backspace<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, unit: Unit) -> Did {
		if !self.picked.is_empty() {
			return self.delete_picked(ui, doc);
		}
		if unit == Unit::Line && self.sel.is_empty() {
			let Some(start) = self.line_edge(ui, false) else {
				return Did::Nothing;
			};
			let head = self.sel.head;
			if start >= head {
				return self.backspace(ui, doc, Unit::Char);
			}
			return self.edit(ui, doc, |ctx, sel| {
				ops::delete(ctx, Selection::new(start, head)).map(|mut t| {
					t.before = stencil_textbuf::Selections::single(sel);
					t
				})
			});
		}
		let head = self.sel.head;
		let in_table = self.sel.is_empty()
			&& self.ctx(head..head, false, |ctx| {
				ctx.local(head)
					.and_then(|l| table::cell_at(ctx, l))
					.is_some()
			});
		if in_table {
			let head = self.sel.head;
			let from = self.ctx(head..head, false, |ctx| {
				ctx.local(head)
					.and_then(|l| nav::left(ctx, l, unit))
					.map(|l| l + ctx.base)
			});
			if let Some(from) = from
				&& self
					.ctx(from..from, false, |ctx| ctx.local(from).and_then(|l| table::cell_at(ctx, l)))
					== self.ctx(head..head, false, |ctx| {
						ctx.local(head).and_then(|l| table::cell_at(ctx, l))
					}) {
				return self.edit(ui, doc, |ctx, _| {
					table::typed(ctx, Selection::new(from, head), "", Pending::default())
				});
			}
			return Did::Nothing;
		}
		let did = self.edit(ui, doc, |ctx, sel| block::backspace(ctx, sel, unit));
		if matches!(did, Did::Nothing) && self.sel.is_empty() {
			// The block before is not text: select it.
			let head = self.sel.head;
			if let Some(prev) = self.stop_before(head)
				&& let Some(r) = self.unit_range(prev)
			{
				self.picked = vec![r];
				self.remark_picked(ui);
				super::overlay::update(self, ui);
				return Did::Moved;
			}
		}
		did
	}

	/// ⌘⌦: block selection, selection, or to the visual line's end (at the
	/// end: the character after, as ⌦).
	fn delete_to_line_end<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document) -> Did {
		if !self.picked.is_empty() {
			return self.delete_picked(ui, doc);
		}
		let head = self.sel.head;
		let end = self
			.line_edge(ui, true)
			.filter(|&end| self.sel.is_empty() && end > head);
		match end {
			Some(end) => self.edit(ui, doc, |ctx, sel| {
				ops::delete(ctx, Selection::new(head, end)).map(|mut t| {
					t.before = stencil_textbuf::Selections::single(sel);
					t
				})
			}),
			None => self.edit(ui, doc, |ctx, sel| block::delete_forward(ctx, sel, Unit::Char)),
		}
	}

	/// Deletes the selected blocks.
	fn delete_picked<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document) -> Did {
		let picked = std::mem::take(&mut self.picked);
		let did = self.edit(ui, doc, |ctx, sel| {
			let units: Vec<u32> = picked
				.iter()
				.filter_map(|r| Some(block::unit_of(ctx, ctx.block_at(ctx.local(r.start)?)?)))
				.collect();
			block::delete_blocks(ctx, sel, &units)
		});
		self.remark_picked(ui);
		did
	}

	/// The Markdown (and HTML) of the selection or the picked blocks.
	fn copied(&mut self) -> Option<(String, String)> {
		if !self.picked.is_empty() {
			return self.units_copied(&self.picked);
		}
		let sel = self.sel;
		if sel.is_empty() {
			return None;
		}
		let text = self.ctx(sel.range(), false, |ctx| ops::copy(ctx, sel));
		let html = stencil_markdown::html::render(&text);
		Some((text, html))
	}

	/// The Markdown (and HTML) of units `units` as written, a blank line
	/// between them; `None` when one is no longer in the document.
	pub(super) fn units_copied(&self, units: &[Range<usize>]) -> Option<(String, String)> {
		let eol = self.chunks.style.eol;
		let parts = units
			.iter()
			.map(|r| self.chunks.src.get(r.clone()))
			.collect::<Option<Vec<&str>>>()?;
		let text = parts.join(&format!("{eol}{eol}"));
		let html = stencil_markdown::html::render(&text);
		Some((text, html))
	}

	/// Moves the unit at the caret (or the picked units) up or down (⌥↑/↓).
	fn move_block<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, down: bool) -> Did {
		let at = self.picked.first().map_or(self.sel.head, |r| r.start);
		let picked = !self.picked.is_empty();
		let did = self.edit(ui, doc, |ctx, sel| {
			let unit = block::unit_of(ctx, ctx.block_at(ctx.local(at)?)?);
			block::move_by(ctx, sel, unit, down)
		});
		if picked && let Did::Edited(_) = &did {
			let head = self.sel.head;
			self.pick_at(ui, head);
		}
		did
	}

	/// Enter: the slash menu's choice, a table step, an atom's popover, or
	/// a split.
	fn enter<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document) -> Did {
		if self.menus.slash.is_some() {
			return self.choose_slash(ui, doc);
		}
		if !self.picked.is_empty() {
			// Into the picked block.
			let r = self.picked[0].clone();
			self.picked.clear();
			self.remark_picked(ui);
			let at = self.snap(r.end);
			return self.move_to(ui, doc, at, false);
		}
		if let Some(atom) = self.atom_selected() {
			self.open_atom(ui, doc, atom);
			return Did::Nothing;
		}
		let head = self.sel.head;
		let step = self.ctx(head..head, false, |ctx| {
			ctx.local(head)
				.and_then(|l| table::cell_at(ctx, l))
				.map(|_| table::step(ctx, Selection::caret(head), false, true))
		});
		match step {
			Some(Some(table::Move::To(l))) => {
				let at = self.ctx(head..head, false, |ctx| ctx.base) + l;
				return self.move_to(ui, doc, at, false);
			},
			Some(Some(table::Move::Edit(tx))) => {
				if !self.editable || doc.read_only() {
					return Did::Refused;
				}
				return self.commit(ui, doc, tx);
			},
			Some(None) => return Did::Nothing,
			None => {},
		}
		self.edit(ui, doc, block::split)
	}

	/// Tab / ⇧Tab: table cells, list nesting.
	fn tab<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, back: bool) -> Did {
		let head = self.sel.head;
		let step = self.ctx(head..head, false, |ctx| {
			ctx.local(head)
				.and_then(|l| table::cell_at(ctx, l))
				.map(|_| table::step(ctx, Selection::caret(head), back, false))
		});
		match step {
			Some(Some(table::Move::To(l))) => {
				let at = self.ctx(head..head, false, |ctx| ctx.base) + l;
				self.move_to(ui, doc, at, false)
			},
			Some(Some(table::Move::Edit(tx))) => {
				if !self.editable || doc.read_only() {
					return Did::Refused;
				}
				self.commit(ui, doc, tx)
			},
			Some(None) => Did::Nothing,
			None => self.edit(ui, doc, |ctx, sel| block::indent(ctx, sel, back)),
		}
	}

	/// The selection is exactly one atom: its range.
	pub(super) fn atom_selected(&mut self) -> Option<Range<usize>> {
		let sel = self.sel;
		if sel.is_empty() {
			return None;
		}
		self.ctx(sel.range(), false, |ctx| {
			let (a, b) = (ctx.local(sel.start())?, ctx.local(sel.end())?);
			nav::atom_between(ctx, a, b)
				.filter(|r| r.start == a && r.end == b)
				.map(|r| r.start + ctx.base..r.end + ctx.base)
		})
	}

	/// Esc: one layer (menus and popovers, the slash menu, then block
	/// selection, the selection, and finally the block: Notion's Esc).
	fn escape<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> Did {
		if self.menus.close_top(ui) {
			return Did::Nothing;
		}
		if !self.picked.is_empty() {
			let r = self.picked[0].clone();
			self.picked.clear();
			self.remark_picked(ui);
			let at = self.snap(r.end);
			self.set_selection(ui, Selection::caret(at));
			return Did::Moved;
		}
		if !self.sel.is_empty() {
			let head = self.sel.head;
			self.set_selection(ui, Selection::caret(head));
			return Did::Moved;
		}
		let head = self.sel.head;
		self.pick_at(ui, head);
		Did::Moved
	}

	/// ⇧↑/⇧↓ in block selection: extends it by the unit above or below.
	fn extend_picked<A: EditorHost>(&mut self, ui: &mut Ui<A>, down: bool) -> Did {
		let (Some(first), Some(last)) = (self.picked.first().cloned(), self.picked.last().cloned())
		else {
			return Did::Nothing;
		};
		let next = if down {
			self.stop_after(last.end).and_then(|a| self.unit_range(a))
		} else {
			self
				.stop_before(first.start)
				.and_then(|a| self.unit_range(a))
		};
		if let Some(r) = next
			&& !self.picked.contains(&r)
		{
			if down {
				self.picked.push(r);
			} else {
				self.picked.insert(0, r);
			}
			self.remark_picked(ui);
			super::overlay::update(self, ui);
		}
		Did::Moved
	}

	/// Undo (`redo` false) or redo.
	fn history<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, redo: bool) -> Did {
		if !self.editable || doc.read_only() {
			return Did::Refused;
		}
		let tx = if redo { doc.redo() } else { doc.undo() };
		let Some(tx) = tx else {
			return Did::Nothing;
		};
		self.show(ui, doc);
		self.sel = tx.after.primary();
		self.picked.clear();
		self.epoch = ui.now;
		self.reveal(ui, doc, self.sel.head, false);
		super::overlay::update(self, ui);
		Did::Edited(tx)
	}
}

/// `marks` with `pending` applied.
const fn apply_pending(marks: Marks, p: Pending) -> Marks {
	let bits = (marks.bits() | p.on.bits()) & !p.off.bits();
	ops::inline::marks_from(bits & !Marks::LINK.bits())
}

/// The marks in `a` and not in `b`.
const fn diff(a: Marks, b: Marks) -> Marks {
	ops::inline::marks_from(a.bits() & !b.bits() & !Marks::LINK.bits())
}

/// `BeforeInput`: typing, composition, commands, paste.
fn before_input<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(input) = ev.before_input.take() else {
		return;
	};
	let target = ev.target;
	let did = with(app, id, |ed, ui, doc| {
		if ed.in_code(ui, target) {
			return None;
		}
		let did = match input {
			BeforeInput::Insert(text) => {
				let was = ed.preedit.take().is_some();
				if was {
					ed.end_preedit(ui);
				}
				ed.type_text(ui, doc, &text)
			},
			BeforeInput::Preedit { text, .. } => {
				ed.preedit(ui, doc, text);
				Did::Nothing
			},
			BeforeInput::Paste(text) => {
				if text.is_empty() {
					Did::PasteImage
				} else {
					ed.edit(ui, doc, |ctx, sel| ops::paste(ctx, sel, &text))
				}
			},
			BeforeInput::Command(cmd) => command(ed, ui, doc, cmd),
			BeforeInput::Select { .. } => return None,
		};
		Some(did)
	});
	if let Some(Some(did)) = did {
		ev.prevent();
		report(app, id, did);
	}
}

/// An editing command.
fn command<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	doc: &mut Document,
	cmd: EditCommand,
) -> Did {
	let sel = ed.sel;
	if !matches!(cmd, EditCommand::MoveUp { .. } | EditCommand::MoveDown { .. }) {
		ed.goal = None;
	}
	let head = sel.head;
	match cmd {
		EditCommand::MoveLeft { extend } | EditCommand::MoveRight { extend } => {
			let right = matches!(cmd, EditCommand::MoveRight { .. });
			if !sel.is_empty() && !extend {
				let at = if right { sel.end() } else { sel.start() };
				ed.picked.clear();
				return ed.move_to(ui, doc, at, false);
			}
			let to = if right {
				ed.stop_after(head)
			} else {
				ed.stop_before(head)
			};
			let Some(to) = to else {
				return Did::Nothing;
			};
			// → onto an atom selects it.
			if !extend {
				let atom = ed.ctx(head.min(to)..head.max(to), false, |ctx| {
					let (a, b) = (ctx.local(head.min(to))?, ctx.local(head.max(to))?);
					nav::atom_between(ctx, a, b).map(|r| r.start + ctx.base..r.end + ctx.base)
				});
				if let Some(atom) = atom {
					let sel = if right {
						Selection::new(atom.start, atom.end)
					} else {
						Selection::new(atom.end, atom.start)
					};
					ed.set_selection(ui, sel);
					return Did::Moved;
				}
			}
			ed.move_to(ui, doc, to, extend)
		},
		EditCommand::MoveWordLeft { extend } | EditCommand::MoveWordRight { extend } => {
			let right = matches!(cmd, EditCommand::MoveWordRight { .. });
			let to = ed.ctx(head..head, true, |ctx| {
				let l = ctx.local(head)?;
				let to = if right {
					nav::right(ctx, l, Unit::Word)
				} else {
					nav::left(ctx, l, Unit::Word)
				}?;
				Some(to + ctx.base)
			});
			to.map_or(Did::Nothing, |to| ed.move_to(ui, doc, to, extend))
		},
		EditCommand::MoveLineStart { extend } | EditCommand::MoveLineEnd { extend } => {
			let end = matches!(cmd, EditCommand::MoveLineEnd { .. });
			ed.line_edge(ui, end)
				.map_or(Did::Nothing, |to| ed.move_to(ui, doc, to, extend))
		},
		EditCommand::MoveUp { extend } | EditCommand::MoveDown { extend } => {
			let down = matches!(cmd, EditCommand::MoveDown { .. });
			if extend && !ed.picked.is_empty() {
				return ed.extend_picked(ui, down);
			}
			ed.vertical(ui, doc, down, extend)
		},
		EditCommand::MoveDocStart { extend } => {
			let to = ed.snap(0);
			ed.move_to(ui, doc, to, extend)
		},
		EditCommand::MoveDocEnd { extend } => {
			let to = ed.snap(ed.chunks.src.len());
			ed.move_to(ui, doc, to, extend)
		},
		EditCommand::DeleteBackward => ed.backspace(ui, doc, Unit::Char),
		EditCommand::DeleteWordBackward => ed.backspace(ui, doc, Unit::Word),
		EditCommand::DeleteToLineStart => ed.backspace(ui, doc, Unit::Line),
		EditCommand::DeleteToLineEnd => ed.delete_to_line_end(ui, doc),
		EditCommand::DeleteForward | EditCommand::DeleteWordForward => {
			if !ed.picked.is_empty() {
				return ed.delete_picked(ui, doc);
			}
			let unit = if matches!(cmd, EditCommand::DeleteWordForward) {
				Unit::Word
			} else {
				Unit::Char
			};
			ed.edit(ui, doc, |ctx, sel| block::delete_forward(ctx, sel, unit))
		},
		EditCommand::InsertNewline => ed.enter(ui, doc),
		EditCommand::InsertTab => ed.tab(ui, doc, false),
		EditCommand::Cancel => ed.escape(ui),
		EditCommand::SelectAll => {
			ed.picked.clear();
			let len = ed.chunks.src.len();
			ed.set_selection(ui, Selection::new(0, len));
			Did::Moved
		},
		EditCommand::Copy => ed.copied().map_or(Did::Nothing, |(t, h)| Did::Copy(t, h)),
		EditCommand::Cut => {
			let Some((text, html)) = ed.copied() else {
				return Did::Nothing;
			};
			let did = if ed.picked.is_empty() {
				ed.edit(ui, doc, ops::delete)
			} else {
				ed.delete_picked(ui, doc)
			};
			match did {
				Did::Edited(tx) => {
					// The clipboard gets the text; the host the edit.
					ui.input.copied = Some(text);
					let _ = html;
					Did::Edited(tx)
				},
				other => other,
			}
		},
		// Paste arrives as its text; the host's page scrolls the document,
		// which has no page of its own; the kill buffer is the code view's.
		EditCommand::Paste
		| EditCommand::Yank
		| EditCommand::PageUp { .. }
		| EditCommand::PageDown { .. }
		| EditCommand::ScrollToStart
		| EditCommand::ScrollToEnd => Did::Nothing,
		EditCommand::Undo => ed.history(ui, doc, false),
		EditCommand::Redo => ed.history(ui, doc, true),
	}
}

/// Key presses: the Markdown chords the text system has no command for.
fn keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	if app.keeps(&press) {
		return;
	}
	let target = ev.target;
	if with(app, id, |ed, ui, _| ed.in_code(ui, target)).unwrap_or(true) {
		return;
	}
	let key = press.key.clone();
	// The slash menu steers with the arrows while it is open.
	let slash = with(app, id, |ed, ui, doc| {
		ed.menus.slash.as_ref()?;
		match key {
			Key::Up | Key::Down => {
				ed.menus
					.slash_step(ui, if key == Key::Down { 1 } else { -1 });
				Some(Did::Nothing)
			},
			Key::Escape => {
				ed.menus.close_slash(ui);
				Some(Did::Nothing)
			},
			Key::Enter | Key::Tab => Some(ed.choose_slash(ui, doc)),
			_ => None,
		}
	})
	.flatten();
	if let Some(did) = slash {
		ev.prevent();
		report(app, id, did);
		return;
	}
	let Some(chord) = app.markdown_chord(&press) else {
		return;
	};
	if run_chord(app, id, chord) {
		ev.prevent();
	}
}

/// Runs a named Markdown action, returning whether the current selection
/// accepts it.
pub fn run_chord<A: EditorHost>(app: &mut A, id: u64, chord: Chord) -> bool {
	let did = with(app, id, |ed, ui, doc| {
		Some(match chord {
			Chord::Bold => ed.format(ui, doc, Marks::STRONG),
			Chord::Italic => ed.format(ui, doc, Marks::EM),
			Chord::Strike => ed.format(ui, doc, Marks::DEL),
			Chord::Link => {
				ed.edit_link(ui, doc);
				Did::Nothing
			},
			Chord::MoveBlock(down) => ed.move_block(ui, doc, down),
			Chord::Duplicate => {
				// Only in block selection (else the key is the host's).
				let r = ed.picked.first().cloned()?;
				let did = ed.edit(ui, doc, |ctx, sel| {
					let b = ctx.block_at(ctx.local(r.start)?)?;
					block::duplicate(ctx, sel, block::unit_of(ctx, b))
				});
				let head = ed.sel.head;
				ed.pick_at(ui, head);
				did
			},
			Chord::Outdent => ed.tab(ui, doc, true),
			Chord::HardBreak => ed.edit(ui, doc, block::hard_break),
			Chord::ExtendBlocks(down) => {
				// Only in block selection (else ⇧↑/↓ extend the text).
				if ed.picked.is_empty() {
					return None;
				}
				ed.extend_picked(ui, down)
			},
		})
	})
	.flatten();
	if let Some(did) = did {
		report(app, id, did);
		true
	} else {
		false
	}
}

/// A drag in progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drag {
	/// By characters from an anchor.
	Chars(usize),
	/// By words from the word pressed.
	Words(usize, usize),
	/// By blocks from the block pressed (triple click).
	Blocks(usize, usize),
	/// By units from the margin.
	Units(usize),
}

/// Primary press: caret, word or block selection, an atom, a link, the
/// margin; secondary: the context menu.
fn pointerdown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.button == PointerButton::Secondary {
		let (x, y) = (ev.x, ev.y);
		let at = with(app, id, |ed, ui, _| {
			let sel = !ed.sel.is_empty() || !ed.picked.is_empty();
			let target = link_target(ui, ev.target);
			// The unit under the pointer (beside the column: its line's).
			let col = ui.rect(ed.col);
			let x = x.max(super::MARGIN_PX.mul_add(ui.current_zoom(ed.col), col.x) + 2.0);
			let atom = ed.atom_of(ui, ev.target);
			ed.menu_unit = ed
				.offset_at(ui, x, y)
				.or_else(|| atom.as_ref().map(|a| a.start))
				.and_then(|at| ed.unit_range(at));
			ed.menu_diagram = atom.and_then(|atom| ed.diagram_source(atom));
			let (block, diagram) = (ed.menu_unit.is_some(), ed.menu_diagram.is_some());
			(sel, target, !ed.editable, block, diagram)
		});
		if let Some((selection, target, read_only, block, diagram)) = at {
			ev.prevent();
			let at = MenuContext::Text { selection, target, read_only, block, diagram };
			app.menu(id, x, y, at);
		}
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	let (x, y, clicks, mods, target) = (ev.x, ev.y, ev.clicks, ev.mods, ev.target);
	let did = with(app, id, |ed, ui, doc| {
		// Inline code views, task boxes, menus and handles take their own.
		if ed.in_code(ui, target)
			|| ui
				.closest(target, ".cb,.mde-handle,.mde-pop,.mde-chip,button,input,textarea")
				.is_some()
		{
			return None;
		}
		ed.menus.close_card(ui);
		// Links: ⌘-click (or any click when read-only) opens.
		if let Some(t) = link_target(ui, target)
			&& (mods.meta || !ed.editable)
		{
			return Some((Did::Open(t), Some(mods)));
		}
		ui.focus(ed.root);
		ed.epoch = ui.now;
		ed.picked.clear();
		ed.remark_picked(ui);
		// Atoms: select; math, diagrams and HTML open their source.
		if let Some(atom) = ed.atom_of(ui, target) {
			ed.set_selection(ui, Selection::new(atom.start, atom.end));
			if ed.editable && ui.closest(target, ".md-img").is_none() {
				ed.open_atom(ui, doc, atom);
			}
			return Some((Did::Moved, None));
		}
		let col = ui.rect(ed.col);
		let content_left = super::MARGIN_PX.mul_add(ui.current_zoom(ed.col), col.x);
		if x < content_left {
			// The margin: select whole blocks.
			let at = ed.offset_at(ui, content_left + 2.0, y)?;
			ed.pick_at(ui, at);
			ed.drag = Some(Drag::Units(at));
			ui.set_pointer_capture(ed.root);
			return Some((Did::Moved, None));
		}
		let at = ed.offset_at(ui, x, y)?;
		let sel = match clicks {
			2 => {
				let (a, b) = ed.ctx(at..at, false, |ctx| {
					ctx.local(at)
						.and_then(|l| nav::word(ctx, l))
						.map_or((at, at), |(a, b)| (a + ctx.base, b + ctx.base))
				});
				ed.drag = Some(Drag::Words(a, b));
				Selection::new(a, b)
			},
			n if n >= 3 => {
				let (a, b) = ed
					.ctx(at..at, false, |ctx| {
						let l = ctx.local(at)?;
						let leaf = ctx.leaf_at(l)?;
						let (a, b) = nav::block_extent(ctx, leaf);
						Some((a + ctx.base, b + ctx.base))
					})
					.unwrap_or((at, at));
				ed.drag = Some(Drag::Blocks(a, b));
				Selection::new(a, b)
			},
			_ if mods.shift => {
				ed.drag = Some(Drag::Chars(ed.sel.anchor));
				Selection::new(ed.sel.anchor, at)
			},
			_ => {
				ed.drag = Some(Drag::Chars(at));
				Selection::caret(at)
			},
		};
		ui.set_pointer_capture(ed.root);
		ed.goal = None;
		ed.set_selection(ui, sel);
		Some((Did::Moved, None))
	});
	if let Some(Some((did, mods))) = did {
		ev.prevent();
		match (did, mods) {
			(Did::Open(t), Some(mods)) => app.open(id, &t, mods),
			(did, _) => report(app, id, did),
		}
	}
}

/// Pointer moves: extends a drag; otherwise hover affordances (the block
/// handle, the link card).
fn pointermove<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let (x, y, target) = (ev.x, ev.y, ev.target);
	let did = with(app, id, |ed, ui, _doc| {
		let Some(drag) = ed.drag else {
			let link = link_target(ui, target).and_then(|t| Some((t, ed.offset_at(ui, x, y)?)));
			let units = ed.units(ui);
			ed.menus.hover(ui, ed.id, x, y, target, &units, link);
			return None;
		};
		let at = ed.offset_at(ui, x, y)?;
		match drag {
			Drag::Chars(anchor) => ed.set_selection(ui, Selection::new(anchor, at)),
			Drag::Words(a, b) => {
				let (wa, wb) = ed.ctx(at..at, false, |ctx| {
					ctx.local(at)
						.and_then(|l| nav::word(ctx, l))
						.map_or((at, at), |(p, q)| (p + ctx.base, q + ctx.base))
				});
				let sel = if at < a {
					Selection::new(b, wa)
				} else {
					Selection::new(a, wb.max(b))
				};
				ed.set_selection(ui, sel);
			},
			Drag::Blocks(a, b) => {
				let sel = if at < a {
					Selection::new(b, at)
				} else {
					Selection::new(a, at.max(b))
				};
				ed.set_selection(ui, sel);
			},
			Drag::Units(from) => {
				let (lo, hi) = (from.min(at), from.max(at));
				let mut picked = Vec::new();
				let mut p = lo;
				while let Some(r) = ed.unit_range(p) {
					if picked.last() != Some(&r) {
						picked.push(r.clone());
					}
					match ed.stop_after(r.end) {
						Some(next) if next <= hi && next > p => p = next,
						_ => break,
					}
				}
				ed.picked = picked;
				ed.remark_picked(ui);
				super::overlay::update(ed, ui);
			},
		}
		ed.autoscroll = Some(y);
		Some(Did::Moved)
	});
	if let Some(Some(did)) = did {
		report(app, id, did);
	}
}

/// Release: ends a drag.
fn pointerup<A: EditorHost>(app: &mut A, id: u64, _ev: &mut Event) {
	let _ = with(app, id, |ed, ui, _| {
		ed.drag = None;
		ed.autoscroll = None;
		ui.release_pointer_capture();
	});
}

/// The link target under `node`, if any: `#slug` in this document, a URL,
/// or a path relative to the document.
pub fn link_target<A: 'static>(ui: &Ui<A>, node: NodeId) -> Option<OpenTarget> {
	let a = ui.closest(node, "a,.ilink")?;
	let href = ui
		.attr(a, "href")
		.or_else(|| ui.attr(a, "data-go"))?
		.text()?
		.into_owned();
	Some(target_of(&href))
}

/// What a link's href asks to open.
pub fn target_of(href: &str) -> OpenTarget {
	if let Some(slug) = href.strip_prefix('#') {
		return OpenTarget::Anchor(slug.to_owned());
	}
	if crate::file::has_scheme(href) {
		return OpenTarget::Url(href.to_owned());
	}
	let (path, line, col) = crate::file::path_link(href);
	OpenTarget::Path { path, line, col, fragment: None }
}

/// A task box asked to change: its one-byte edit.
pub fn task<A: EditorHost>(app: &mut A, id: u64, t: TaskToggle) {
	let did = with(app, id, |ed, ui, doc| {
		let Some(item) = t.block else {
			return Did::Nothing;
		};
		let Some(at) = ed.chunk_of_node(ui, t.el) else {
			return Did::Nothing;
		};
		let sel = ed.sel;
		if !ed.editable || doc.read_only() {
			return Did::Refused;
		}
		let tx = ed.ctx(at..at, false, |ctx| block::toggle_task(ctx, sel, item));
		match tx {
			Some(tx) => {
				let did = ed.commit(ui, doc, tx);
				ed.sel = sel;
				super::overlay::update(ed, ui);
				did
			},
			None => Did::Nothing,
		}
	});
	report(app, id, did.unwrap_or(Did::Nothing));
}

/// Files dropped on the document: images become image links, other files
/// links, at the drop point, each as its own block.
fn dropped<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(data) = ev.data.take() else {
		return;
	};
	let (x, y) = (ev.x, ev.y);
	let mut lines = Vec::new();
	for path in &data.files {
		let link = app
			.link_path(id, path)
			.unwrap_or_else(|| path.to_string_lossy().into_owned());
		let name = path
			.file_stem()
			.map_or_default(|s| s.to_string_lossy().into_owned());
		let image = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
			matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg")
		});
		let dest = ops::destination_of(&link);
		lines.push(if image {
			format!("![{name}]({dest})")
		} else {
			format!("[{name}]({dest})")
		});
	}
	for url in &data.urls {
		lines.push(format!("<{url}>"));
	}
	if lines.is_empty()
		&& let Some(text) = data.text
	{
		lines.push(text);
	}
	if lines.is_empty() {
		return;
	}
	ev.prevent();
	let did = with(app, id, |ed, ui, doc| {
		let at = ed.offset_at(ui, x, y).unwrap_or(ed.sel.head);
		ed.sel = Selection::caret(at);
		let eol = ed.chunks.style.eol;
		let text = lines.join(&format!("{eol}{eol}"));
		ed.edit(ui, doc, |ctx, sel| {
			let q = sel.head..sel.head;
			block::insert_block(ctx, sel, q, &block::Insert::Raw(text.clone()))
		})
	});
	report(app, id, did.unwrap_or(Did::Nothing));
}

/// Inserts an image link to `path` as a block at the caret.
pub fn insert_image<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	doc: &mut Document,
	path: &str,
) -> Option<Transaction> {
	let did = ed.edit(ui, doc, |ctx, sel| {
		let q = sel.head..sel.head;
		block::insert_block(ctx, sel, q, &block::Insert::Image(path.to_owned()))
	});
	match did {
		Did::Edited(tx) => Some(tx),
		_ => None,
	}
}

impl MarkdownEditor {
	/// The document offset of the chunk whose DOM holds `node`.
	fn chunk_of_node<A: 'static>(&self, ui: &Ui<A>, node: NodeId) -> Option<usize> {
		let section = super::view::child_under(ui, self.col, node)?;
		self.chunks.list.iter().find_map(|c| {
			let dom = self.doms.get(&c.key)?;
			(dom.section == section).then_some(c.start)
		})
	}

	/// An IME composition: its text shows inline at the caret (in the
	/// text node there, split around it) until committed or canceled.
	fn preedit<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &mut Document, text: String) {
		if text.is_empty() {
			self.preedit = None;
			self.end_preedit(ui);
			return;
		}
		if !self.sel.is_empty() && self.editable && !doc.read_only() {
			// Composition replaces the selection: delete it first.
			if let Did::Edited(_) = self.edit(ui, doc, ops::delete) {}
		}
		self.preedit = Some(Preedit { text });
		super::overlay::show_preedit(self, ui);
	}

	/// Ends the composition display (its chunk shows the document again).
	fn end_preedit<A: EditorHost>(&mut self, ui: &Ui<A>) {
		super::overlay::hide_preedit(self, ui);
	}

	/// ⇧⌘K: the link card to edit the link at the caret, or to make the
	/// selection one.
	fn edit_link<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let head = self.sel.head;
		let url = self.ctx(head..head, false, |ctx| ops::link_at(ctx, head).map(|l| l.2));
		let at = self.caret_rect(ui, head);
		let _ = doc;
		if let Some(rect) = at {
			self
				.menus
				.open_card(ui, self.id, rect, url.unwrap_or_default(), true);
		}
	}

	/// Opens atom `atom`'s source popover (math, diagrams, HTML, images).
	pub(super) fn open_atom<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		atom: Range<usize>,
	) {
		let Some((body, kind)) = self.atom_parts(atom.clone()) else {
			return;
		};
		let rect = self
			.caret_rect(ui, atom.start)
			.unwrap_or_else(|| ui.rect(self.col));
		let _ = doc;
		let source = self.chunks.src[body.clone()].to_owned();
		self
			.menus
			.open_source(ui, self.id, rect, atom, body, source, kind);
	}

	/// Atom run `atom`'s editable body (document range) and run kind.
	fn atom_parts(&mut self, atom: Range<usize>) -> Option<(Range<usize>, Option<RunKind>)> {
		let body = self.ctx(atom.clone(), false, |ctx| {
			let l = ctx.local(atom.start)?..ctx.local(atom.end)?;
			let b = ops::atom_body(ctx, l);
			Some(b.start + ctx.base..b.end + ctx.base)
		})?;
		let kind = self.ctx(atom.clone(), false, |ctx| {
			let l = ctx.local(atom.start).unwrap_or(0);
			let i = ctx.map.runs.partition_point(|r| (r.src.end as usize) <= l);
			ctx.map.runs.get(i).map(|r| r.kind)
		});
		Some((body, kind))
	}

	/// The mermaid source of atom run `atom` when it is a diagram.
	fn diagram_source(&mut self, atom: Range<usize>) -> Option<String> {
		let (body, kind) = self.atom_parts(atom)?;
		matches!(kind, Some(RunKind::Atom(AtomKind::Mermaid)))
			.then(|| self.chunks.src.get(body).map(str::to_owned))
			.flatten()
	}
}
