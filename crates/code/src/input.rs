//! The code view's input: `BeforeInput` intents (typing, composition,
//! editing commands, pastes), the editor chords the text system has no
//! command for, the mouse (click, word and line drags, ⌥ carets and column
//! boxes, the middle button, ⌘-click links, dragging the selection's text,
//! pointer shapes), fingers (a pan scrolls and a flick coasts, a tap
//! presses, a long press selects the word), the wheel and trackpad (pixel
//! scrolling, rubber band, notches), pinch (font size) and the scrollbar
//! (kit's rail: its marks go to a change or a match, its thumb drags).
//! The key table is [`crate::keys`].
//!
//! Every handler re-borrows the view and its document through
//! [`CodeHost::code`] and returns the borrow before calling back into the
//! host (`edited`, `selection_changed`, `refused`, `open`, `menu`).

use smallvec::SmallVec;
use stencil_kit::{
	rail::{self, Hit},
	scroll::{self, AUTO_MS, Pan, Pull, SETTLE_MS},
	scrollbar,
};
use stencil_math::{DVec2, Vec2};
use stencil_textbuf::{Selection, Selections, Transaction};
use stencil_ui::{
	BeforeInput, EditCommand, Event, EventKind, Key, KeyPress, Keymap, Modifiers, NodeId,
	PointerButton, ScrollPhase, Ui,
	css::{Property as P, TransformFn},
	gfx,
};

use super::{
	CodeView, Drag, DragMode, Exit, Layout, NOTCH_PX, NOTCH_ROWS, atom,
	edit::{self, Outcome, Reach},
	select::{self, Motion, Unit},
};
use crate::{CodeHost, CodeHover, CodeMut, MenuContext, OpenTarget, cells, find, keys::Chord};

/// Attaches the view's handlers.
pub fn wire<A: CodeHost>(
	ui: &mut Ui<A>,
	root: NodeId,
	text: NodeId,
	bar: NodeId,
	minimap: NodeId,
	id: u64,
	slot: u32,
) {
	ui.on(root, EventKind::BeforeInput, move |app: &mut A, ev| before_input(app, id, slot, ev));
	ui.on(root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, slot, ev));
	ui.on(root, EventKind::Blur, move |app: &mut A, _| {
		// Focus notifications are queued. A palette command can already have
		// returned focus to this editor and opened its completion list.
		if app.code(id, slot).is_some_and(|cx| !cx.view.focused(cx.ui)) {
			app.lsp_blur(id);
		}
	});
	ui.on(root, EventKind::KeyUp, move |app: &mut A, ev| modifiers(app, id, slot, ev.mods));
	ui.on(text, EventKind::PointerDown, move |app: &mut A, ev| pointerdown(app, id, slot, ev));
	ui.on(text, EventKind::Click, move |app: &mut A, ev| tap(app, id, slot, ev));
	ui.on(root, EventKind::PointerCancel, move |app: &mut A, _| {
		if let Some(CodeMut { view, .. }) = app.code(id, slot) {
			view.input.pan = None;
		}
	});
	ui.on(root, EventKind::PointerMove, move |app: &mut A, ev| pointermove(app, id, slot, ev));
	ui.on(root, EventKind::PointerLeave, move |app: &mut A, _| {
		let atom = {
			let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
				return;
			};
			view.close_hover(ui);
			view.hover_blame(ui, &doc, None);
			view.hover_diagnostic(ui, &doc, None);
			view.input.pointer = None;
			view.set_link(ui, &doc, None);
			ui.remove_class(view.nodes.text, "gutter");
			view.hover_gutter(ui, false);
			view.hover_sticky(ui, None);
			view.hover_runnable(ui, None);
			view.hover_atom(ui, &doc, None)
		};
		app.lsp_hover(id, None);
		if let Some(atom::Hovered(hover)) = atom {
			app.atom_hover(id, slot, hover);
		}
	});
	ui.on(root, EventKind::DragOver, move |app: &mut A, ev| drag_over(app, id, slot, ev));
	ui.on(root, EventKind::Drop, move |app: &mut A, ev| dropped(app, id, slot, ev));
	ui.on(root, EventKind::PointerUp, move |app: &mut A, ev| pointerup(app, id, slot, ev));
	ui.on(root, EventKind::Wheel, move |app: &mut A, ev| wheel(app, id, slot, ev));
	ui.on(root, EventKind::Magnify, move |app: &mut A, ev| magnify(app, id, slot, ev));
	ui.on(text, EventKind::ForceClick, move |app: &mut A, ev| force_click(app, id, slot, ev));
	ui.on(bar, EventKind::PointerDown, move |app: &mut A, ev| bar_down(app, id, slot, ev));
	ui.on(bar, EventKind::PointerMove, move |app: &mut A, ev| bar_move(app, id, slot, ev));
	ui.on(bar, EventKind::PointerUp, move |app: &mut A, ev| bar_up(app, id, slot, ev));
	ui.on(bar, EventKind::PointerLeave, move |app: &mut A, _| {
		if let Some(CodeMut { ui, view, .. }) = app.code(id, slot) {
			rail::hover(ui, view.nodes.bar, None);
		}
	});
	ui.on(minimap, EventKind::PointerDown, move |app: &mut A, ev| minimap_down(app, id, slot, ev));
	ui.on(minimap, EventKind::PointerMove, move |app: &mut A, ev| minimap_move(app, id, slot, ev));
	ui.on(minimap, EventKind::PointerUp, move |app: &mut A, ev| minimap_up(app, id, slot, ev));
	ui.on(minimap, EventKind::PointerLeave, move |app: &mut A, _| {
		if let Some(CodeMut { ui, view, .. }) = app.code(id, slot) {
			view.minimap.borrow_mut().hovered = false;
			ui.mark_paint(view.nodes.minimap);
		}
	});
}

/// A drag over the view: dragged text (a name from a schema tree, a
/// snippet) is accepted as a copy into an editable document; files and
/// other data go on to the host.
fn drag_over<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	let Some(CodeMut { doc, .. }) = app.code(id, slot) else {
		return;
	};
	let text = ev
		.data
		.as_ref()
		.is_some_and(|d| d.text.is_some() && d.files.is_empty());
	if text && !doc.read_only() {
		ev.set_drop_operation(Some(stencil_ui::DropOp::Copy));
		ev.prevent();
	}
}

/// Dropped text goes in at the point it was dropped on, selected, as one
/// undo step.
fn dropped<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	let Some(text) = ev
		.data
		.as_ref()
		.filter(|d| d.files.is_empty())
		.and_then(|d| d.text.clone())
	else {
		return;
	};
	ev.prevent();
	ev.stop();
	let did = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		if doc.read_only() {
			Did::Refused
		} else {
			let at = view
				.hit_at(ui, &doc, ev.x, ev.y)
				.map_or_else(|| view.sels.primary().head, |(at, ..)| at);
			view.set_selections(ui, &doc, Selections::caret(at));
			view.focus(ui);
			match view.insert_text(ui, &mut doc, &text) {
				Some(tx) => Did::Edited(tx),
				None => Did::Nothing,
			}
		}
	};
	report(app, id, did);
}

/// What an editing handler did, reported to the host after the borrow.
enum Did {
	/// Nothing.
	Nothing,
	/// The carets moved.
	Moved,
	/// An edit was applied.
	Edited(Transaction),
	/// Refused: the document is read-only.
	Refused,
}

/// Reports `did` to the host.
fn report<A: CodeHost>(app: &mut A, id: u64, did: Did) {
	match did {
		Did::Nothing => {},
		Did::Moved => app.selection_changed(id),
		Did::Edited(tx) => {
			app.edited(id, &tx);
			app.selection_changed(id);
		},
		Did::Refused => app.refused(id),
	}
}

/// Runs editing operation `op` on the view's selections and applies what it
/// produced.
fn run<A: CodeHost>(app: &mut A, id: u64, slot: u32, op: impl FnOnce(&edit::Ctx<'_>) -> Outcome) {
	run_edit(app, id, slot, op);
}

fn run_edit<A: CodeHost>(
	app: &mut A,
	id: u64,
	slot: u32,
	op: impl FnOnce(&edit::Ctx<'_>) -> Outcome,
) -> bool {
	let did = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return false;
		};
		view.edit(ui, &mut doc, op)
	};
	let edited = matches!(did, Did::Edited(_));
	report(app, id, did);
	edited
}

impl CodeView {
	/// Runs `op` and applies its outcome (see [`run`]).
	fn edit<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut crate::Document,
		op: impl FnOnce(&edit::Ctx<'_>) -> Outcome,
	) -> Did {
		if doc.read_only() {
			return Did::Refused;
		}
		let outcome = {
			let quoted = |at: usize| self.quoted(doc, at);
			let cx = self.ctx(doc, &quoted, ui.now);
			op(&cx)
		};
		match outcome {
			Outcome::Edit(tx) => {
				self.apply(ui, doc, &tx);
				Did::Edited(tx)
			},
			Outcome::Move(sels) => {
				self.set_selections(ui, doc, sels);
				Did::Moved
			},
			Outcome::None => Did::Nothing,
		}
	}

	/// Moves the carets by `motion` (⇧: `extend`).
	fn motion<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		motion: Motion,
		extend: bool,
	) {
		let sels = select::motion(&doc.text, &mut self.text.map, &self.sels, motion, extend);
		self.set_selections(ui, doc, sels);
	}

	/// ⇞/⇟ (`down`): moves the carets a viewport of rows less one of overlap
	/// and scrolls a block view by the rows the primary caret moved, so it
	/// keeps its screen row.
	fn page<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document, down: bool, extend: bool) {
		let h = self.row_h();
		let rows = ((f64::from(self.text.size[1]) / h).floor() as i64 - 1).max(1);
		let motion = Motion::Page(if down { rows } else { -rows });
		let (_, before, _) = self.text.map.point(&doc.text, self.sels.primary().head);
		let sels = select::motion(&doc.text, &mut self.text.map, &self.sels, motion, extend);
		let (_, after, _) = self.text.map.point(&doc.text, sels.primary().head);
		if self.layout == Layout::Block {
			self.clear_wheel();
			self.set_offset((after as f64 - before as f64).mul_add(h, self.offset()));
		}
		self.set_selections(ui, doc, sels);
	}

	/// The link or path at byte `at` ([`link_at`]) with the viewport box of
	/// its text on the row where it starts (to anchor a peek); `None` when
	/// there is none or the cell is not measured yet.
	pub fn link_box<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		at: usize,
	) -> Option<(OpenTarget, stencil_ui::gfx::Rect)> {
		let (range, target) = link_at(&doc.text, at)?;
		Some((target, self.range_box(ui, doc, range)?))
	}

	/// The viewport box of document bytes `range` on the row where it
	/// starts (to the row's end when it wraps); `None` before the cell is
	/// measured.
	pub(crate) fn range_box<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		range: std::ops::Range<usize>,
	) -> Option<stencil_ui::gfx::Rect> {
		let (_, row, mut start) = self.text.map.point(&doc.text, range.start);
		let (_, end_row, mut end) = self.text.map.point(&doc.text, range.end);
		let frame = self.rows.frame.borrow();
		if let Some(r) = row
			.checked_sub(frame.first)
			.and_then(|i| frame.rows.get(i as usize))
		{
			start = r.visual_col_glyph(start);
			end = r.visual_col_caret(end);
		}
		let cells = if end_row == row {
			end.saturating_sub(start).max(1)
		} else {
			1
		};
		self.cell_rect(ui, doc, row, start, cells)
	}

	/// The viewport box of the primary caret (a popover anchored to it: a
	/// completion list); `None` before the cell is measured.
	pub fn caret_box<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
	) -> Option<stencil_ui::gfx::Rect> {
		let mut rect = self.caret_rect(ui, doc)?;
		rect.w = 2.0;
		Some(rect)
	}

	/// The document byte under viewport point (`x`, `y`) (a drop's
	/// target); `None` before the cell is measured.
	pub fn offset_at<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		x: f32,
		y: f32,
	) -> Option<usize> {
		self.hit_at(ui, doc, x, y).map(|(at, ..)| at)
	}

	/// The document byte under viewport point (`x`, `y`) and its visual
	/// row and display column (fractional, mapped back to logical column when
	/// inline inlay hints are present); `None` before the cell is measured.
	pub(crate) fn hit_at<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		x: f32,
		y: f32,
	) -> Option<(usize, u64, f64)> {
		let row = self.row_at(ui, y)?;
		let vis_col = self.visual_column(ui, doc, x)?.max(0.0);
		let col = {
			let frame = self.rows.frame.borrow();
			let idx = row
				.checked_sub(frame.first)
				.and_then(|d| usize::try_from(d).ok());
			match idx.and_then(|i| frame.rows.get(i)) {
				Some(r) => r.logical_col(vis_col),
				None => vis_col,
			}
		};
		Some((self.text.map.hit(&doc.text, row, col), row, col))
	}

	fn visual_column<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		x: f32,
	) -> Option<f64> {
		let w = self.font.metrics?.w;
		Some((f64::from(x - self.text_left(ui, doc)) + self.scroll.x) / f64::from(w))
	}

	/// The inlay part or identifier actually painted under `point`. Unlike a
	/// caret hit, the right half of a glyph still belongs to that glyph.
	pub fn hover_target<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		point: Vec2,
	) -> Option<CodeHover<'_>> {
		let vis = self.row_at(ui, point.y)?;
		let frame = self.rows.frame.borrow();
		let row = frame.rows.get(vis.checked_sub(frame.first)? as usize)?;
		if row.ghost.is_some() || row.line == usize::MAX {
			return None;
		}
		let x = self.visual_column(ui, doc, point.x)?;
		let mut target = |byte, start, cells, markdown| {
			let rect = self.cell_rect(ui, doc, vis, start, cells)?;
			rect
				.contains(point)
				.then_some(CodeHover { byte, rect, markdown })
		};
		for (start, label) in row.inlay_positions() {
			if x < f64::from(start) {
				break;
			}
			if x < f64::from(start + label.width) {
				let hint = &self.inlays.list[label.index];
				let (span, markdown) = hint.tooltip(x as u32 - start, label.width);
				return target(hint.byte, start + span.start, span.end - span.start, markdown);
			}
		}
		let tab = self.text.map.tab();
		let col = (row.logical_col(x) as u32).checked_sub(row.x0)? + row.col0;
		let from = (0, row.col0);
		let (at, _) = cells::cluster_at(&row.text, from, col, tab);
		let word = stencil_textbuf::segment::identifier_at(row.text.as_str(), at)?;
		if !word.contains(&at) {
			return None;
		}
		let mut byte = doc.text.line_to_byte(row.line) + row.byte0 + at;
		if let Some((a, b)) = row.preedit.or(row.ghost_inline) {
			if (a..b).contains(&(at as u32)) {
				return None;
			}
			if at as u32 >= b {
				byte -= (b - a) as usize;
			}
		}
		let logical = |i| cells::col_from(&row.text, from, i, tab) - row.col0 + row.x0;
		// A hint can split a token; its cells have their own hover target.
		super::paint::source_cells(
			&row.inlays,
			row.inlay_prefix,
			logical(word.start),
			logical(word.end),
		)
		.find_map(|(start, end)| target(byte, start, end - start, None))
	}

	/// Viewport rectangle of document byte `byte` (one cell wide, one row tall),
	/// accounting for inline inlay hints, for anchoring popups (autocomplete,
	/// hover, signature help, inline rename).
	pub fn byte_rect<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		byte: usize,
	) -> Option<stencil_ui::gfx::Rect> {
		let byte = byte.min(doc.text.len());
		let (_, vis_row, logical_col) = self.text.map.point(&doc.text, byte);
		let col = {
			let frame = self.rows.frame.borrow();
			let idx = vis_row
				.checked_sub(frame.first)
				.and_then(|d| usize::try_from(d).ok());
			match idx.and_then(|i| frame.rows.get(i)) {
				Some(r) => r.visual_col_caret(logical_col),
				None => logical_col,
			}
		};
		self.cell_rect(ui, doc, vis_row, col, 1)
	}

	fn cell_rect<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		row: u64,
		col: u32,
		cells: u32,
	) -> Option<gfx::Rect> {
		let m = self.font.metrics?;
		let x = f64::from(self.text_left(ui, doc)) + f64::from(col) * f64::from(m.w) - self.scroll.x;
		let y = f64::from(ui.rect(self.nodes.text).y)
			+ (row as f64).mul_add(f64::from(m.h), -self.offset())
			+ f64::from(self.scroll.band.over);
		Some(gfx::Rect::new(x as f32, y as f32, cells as f32 * m.w, m.h))
	}

	/// Viewport rectangle of the primary caret.
	pub fn caret_rect<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
	) -> Option<stencil_ui::gfx::Rect> {
		let head = self.sels.primary().head;
		self.byte_rect(ui, doc, head)
	}

	/// Document byte range currently covered by the filled visual rows.
	#[must_use]
	pub fn visible_byte_range(&self, doc: &crate::Document) -> std::ops::Range<usize> {
		let frame = self.rows.frame.borrow();
		let first = frame
			.rows
			.iter()
			.find(|r| r.line != usize::MAX)
			.map(|r| r.line);
		let last = frame
			.rows
			.iter()
			.rev()
			.find(|r| r.line != usize::MAX)
			.map(|r| r.line);
		match first.zip(last) {
			Some((a, b)) => doc.text.line_to_byte(a)..doc.text.line_range(b).end,
			None => 0..doc.text.len(),
		}
	}

	/// The primary caret's current UTF-8 byte offset.
	#[must_use]
	pub fn primary_head(&self) -> usize {
		self.sels.primary().head
	}

	/// The view's root DOM node (`.ed-code`), for anchoring overlays.
	#[must_use]
	pub const fn root_node(&self) -> NodeId {
		self.nodes.root
	}

	/// The visual row under viewport y `y` (clamped to the rows); `None`
	/// before the cell is measured.
	fn row_at<A: 'static>(&self, ui: &mut Ui<A>, y: f32) -> Option<u64> {
		let m = self.font.metrics?;
		let dy = f64::from(y - ui.rect(self.nodes.text).y) + self.offset()
			- f64::from(self.scroll.band.over);
		Some(
			(dy / f64::from(m.h))
				.floor()
				.clamp(0.0, (self.text.map.rows().max(1) - 1) as f64) as u64,
		)
	}

	/// Scrolls by `dx`/`dy` px (a host's scroll request); the scrollbar
	/// shows.
	pub fn scroll_by<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		dx: f64,
		dy: f64,
	) {
		self.clear_wheel();
		self.scroll_px(ui, doc, dx, dy);
	}

	/// Scrolls to the document's start or `end`.
	pub fn scroll_to_edge<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document, end: bool) {
		self.clear_wheel();
		let to = if end { self.max_offset() } else { 0.0 };
		let dy = to - self.offset();
		self.scroll_px(ui, doc, 0.0, dy);
	}

	/// Stops every scroll under way when something else takes the view
	/// (the user's scrolling, a reveal, an edit): the wheel's travel and a
	/// jump's glide ([`Self::drop_travel`]).
	pub(super) const fn clear_wheel(&mut self) {
		self.drop_travel();
		self.scroll.glide.clear();
	}

	/// Drops the wheel's glides, a finger's flick and any fraction of a
	/// wheel notch, which rows moving under them (a rewrap, rows measured,
	/// phantom rows) would carry elsewhere. A jump's glide finds its place
	/// again every frame and goes on.
	pub(super) const fn drop_travel(&mut self) {
		self.scroll.wheel_x.clear();
		self.scroll.wheel_y.clear();
		self.scroll.wheel = 0.0;
		self.input.flick = None;
	}

	/// One frame of a jump's glide ([`CodeView::glide_from`]), toward its
	/// byte's centered place as the rows stand now.
	pub(super) fn step_glide<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		now: f64,
	) {
		if !self.scroll.glide.active() {
			return;
		}
		let place = self.centered(doc, self.scroll.glide_at);
		let Some(to) = self.scroll.glide.step(now, place) else {
			return;
		};
		self.set_offset(to);
		self.show_bar(ui);
		self.layout(ui, doc);
		self.work.a11y_due = ui.now + super::A11Y_MS;
		if self.scroll.glide.active() {
			ui.wake_at(now);
		}
	}

	/// One frame of a finger's flick: it scrolls on as the finger did until
	/// it stops or meets an end, where the band takes the rest.
	pub(super) fn step_flick<A: CodeHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		now: f64,
	) {
		let Some(mut flick) = self.input.flick.take() else {
			return;
		};
		let (travel, on) = flick.step(now);
		let moved = pan(ui, self, doc, travel, ScrollPhase::Changed);
		if moved && on && self.scroll.band.over == 0.0 {
			self.input.flick = Some(flick);
			ui.wake_at(now);
		}
	}

	/// Applies one frame without canceling the wheel's own remaining travel.
	pub(super) fn step_wheel<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		now: f64,
	) {
		let animate = ui.host_config().prefs.smooth_scroll;
		let dx = self.scroll.wheel_x.step(now, animate);
		let mut dy = self.scroll.wheel_y.step(now, animate);
		if dy != 0.0 && !self.scroll.wheel_y.active() {
			// The anchor stores fractional pixels in f32: finish on the
			// requested absolute position, not accumulated rounding error.
			dy = self.scroll.wheel_target_y.clamp(0.0, self.max_offset()) - self.offset();
		}
		if dx != 0.0 || dy != 0.0 {
			self.scroll_px(ui, doc, dx, dy);
		}
		if self.scroll.wheel_x.active() || self.scroll.wheel_y.active() {
			ui.wake_at(now);
		}
	}

	/// Scrolls by `dy`/`dx` px; returns whether the vertical travel hit an
	/// end (for the rubber band).
	fn scroll_px<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		dx: f64,
		dy: f64,
	) -> bool {
		let before = self.offset();
		let target = before + dy;
		self.set_offset(target);
		let hit_end = (dy < 0.0 && target < 0.0) || (dy > 0.0 && target > self.max_offset());
		if dx != 0.0 {
			let max_x = self.max_x(doc);
			let x = (self.scroll.x + dx).clamp(0.0, max_x);
			if x != self.scroll.x {
				self.scroll.x = x;
				self.invalidate_windows();
			}
		}
		self.show_bar(ui);
		self.layout(ui, doc);
		self.work.a11y_due = ui.now + super::A11Y_MS;
		hit_end
	}

	/// Selects from the drag's origin to `at` (visual `row`, display column
	/// `col`) by the drag's mode.
	fn drag_to<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		at: usize,
		row: u64,
		col: f64,
	) {
		let Some((mode, origin)) = self.input.drag.as_ref().map(|d| (d.mode, d.origin)) else {
			return;
		};
		let sels = match mode {
			DragMode::Pick(unit) => {
				let sel = select::pick(&doc.text, unit, origin, at);
				let sel = if matches!(unit, Unit::Line) {
					let past = |at| self.text.map.past_folds(&doc.text, at);
					Selection::new(past(sel.anchor), past(sel.head))
				} else {
					sel
				};
				Selections::single(sel)
			},
			DragMode::Box(row0, col0) => {
				select::column(&doc.text, &mut self.text.map, (row0, col0), (row, col))
			},
			DragMode::Hold(_) | DragMode::Move(_) => return,
		};
		self.set_selections(ui, doc, sels);
	}

	/// A primary press `p` (or the click a press inside the selection turned
	/// out to be): ⇧⌥ starts a column box from the primary selection's
	/// anchor, ⌥ adds a caret (a drag makes a column box), ⇧ extends the
	/// primary selection by the larger of the click's unit and the last
	/// pick's, else the click's unit (one to four clicks: caret, word, line,
	/// everything; the gutter picks lines) is picked. The drag that follows
	/// extends it.
	fn press<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document, p: Press) {
		let text = &doc.text;
		let clicks = if p.gutter { 3 } else { p.clicks.max(1) };
		let (shift, alt) = (p.mods.shift, p.mods.alt && !p.gutter);
		let (mode, origin) = if alt && shift {
			let (_, row0, col0) = self.text.map.point(text, self.sels.primary().anchor);
			(DragMode::Box(row0, f64::from(col0)), Selection::caret(p.at))
		} else if alt && clicks == 1 {
			(DragMode::Box(p.row, p.col), Selection::caret(p.at))
		} else if shift {
			let last = self
				.input
				.pick
				.as_ref()
				.filter(|(.., sels)| sels.same_ranges(&self.sels))
				.map(|&(unit, origin, _)| (unit, origin));
			let unit = Unit::of_clicks(clicks.max(last.map_or(1, |(u, _)| u.clicks())));
			let origin = match last {
				Some((Unit::Word | Unit::Line, origin)) => origin,
				_ => Selection::caret(self.sels.primary().anchor),
			};
			(DragMode::Pick(unit), origin)
		} else {
			let unit = Unit::of_clicks(clicks);
			let r = select::unit_at(text, unit, p.at);
			(DragMode::Pick(unit), Selection::new(r.start, r.end))
		};
		self.input.drag = Some(Drag::new(mode, origin, p.xy, p.mods, PointerButton::Primary));
		if matches!(mode, DragMode::Box(..)) && !shift {
			// ⌥-click: one more caret; a drag replaces them with the box.
			let mut sels = self.sels.clone();
			sels.push(origin);
			self.set_selections(ui, doc, sels);
		} else {
			self.drag_to(ui, doc, p.at, p.row, p.col);
		}
	}

	/// Follows the dragging pointer at viewport (`x`, `y`): extends the
	/// selection, or moves the drop caret of dragged text.
	fn drag_over<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document, x: f32, y: f32) {
		let Some(mode) = self.input.drag.as_ref().map(|d| d.mode) else {
			return;
		};
		match mode {
			DragMode::Hold(_) => {},
			DragMode::Move(was) => {
				let to = self.drop_at(ui, doc, x, y);
				if to != was
					&& let Some(drag) = &mut self.input.drag
				{
					drag.mode = DragMode::Move(to);
					self.marks(doc);
					ui.mark_paint(self.nodes.text);
				}
			},
			DragMode::Pick(_) | DragMode::Box(..) => {
				if let Some((at, row, col)) = self.hit_at(ui, doc, x, y) {
					self.drag_to(ui, doc, at, row, col);
				}
			},
		}
	}

	/// Keeps released `drag`'s pick (word, line, everything) and the
	/// selections it left for ⇧-click.
	fn keep_pick(&mut self, drag: &Drag) {
		if let DragMode::Pick(unit) = drag.mode {
			self.input.pick = (unit != Unit::Char).then(|| (unit, drag.origin, self.sels.clone()));
		}
	}

	/// Ends the drag in progress (released, or Esc): its timer stops, the
	/// drop caret and the drag cursor go. Returns it.
	fn end_drag<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &crate::Document) -> Option<Drag> {
		let drag = self.input.drag.take()?;
		if let Some(t) = drag.timer {
			ui.cancel_timer(t);
		}
		if matches!(drag.mode, DragMode::Move(_)) {
			ui.remove_class(self.nodes.text, "moving");
			ui.remove_class(self.nodes.text, "copy");
			self.marks(doc);
			ui.mark_paint(self.nodes.text);
		}
		Some(drag)
	}

	/// Where dragged text would drop under viewport (`x`, `y`): `None` off
	/// the text or on the dragged selection, where a release does nothing.
	fn drop_at<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		x: f32,
		y: f32,
	) -> Option<usize> {
		let r = ui.rect(self.nodes.text);
		let inside = x >= self.text_left(ui, doc) && x <= r.x + r.w && (r.y..=r.y + r.h).contains(&y);
		let (at, ..) = self.hit_at(ui, doc, x, y).filter(|_| inside)?;
		let sel = self.sels.primary().range();
		(!(sel.start..=sel.end).contains(&at)).then_some(at)
	}

	/// The viewport x where the text starts (the gutter's right edge).
	fn text_left<A: 'static>(&self, ui: &mut Ui<A>, doc: &crate::Document) -> f32 {
		let gutter = self
			.font
			.metrics
			.map_or_default(|m| self.gutter_cols(doc) as f32 * m.w);
		ui.rect(self.nodes.text).x + gutter
	}

	/// The link or path under viewport (`x`, `y`): its text and target; none
	/// past the line's end.
	fn link_under<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		x: f32,
		y: f32,
	) -> Option<(std::ops::Range<usize>, OpenTarget)> {
		let (at, _, col) = self.hit_at(ui, doc, x, y)?;
		let (_, _, shown) = self.text.map.point(&doc.text, at);
		if col - f64::from(shown) >= 1.0 {
			return None;
		}
		link_at(&doc.text, at)
	}

	/// Enables pointer affordances only for capabilities the file's server
	/// advertises.
	pub fn set_language_pointer(&mut self, language: crate::LanguagePointer) {
		self.input.language = language;
	}

	/// Pointer feedback at rest over viewport (`x`, `y`) with `mods` held:
	/// the arrow over the gutter, and with ⌘ (PC: Ctrl) the link under the
	/// pointer underlined with the pointing hand.
	/// Returns whether the pointer is over the gutter.
	fn point_at<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		x: f32,
		y: f32,
		mods: Modifiers,
	) -> bool {
		if let Some((idx, _)) = self.sticky_hit(ui, y) {
			self.hover_sticky(ui, Some(idx));
			self.hover_runnable(ui, None);
			ui.remove_class(self.nodes.text, "gutter");
			ui.add_class(self.nodes.text, "chip");
			self.set_link(ui, doc, None);
			return false;
		}
		self.hover_sticky(ui, None);
		let gutter = x < self.text_left(ui, doc);
		let origin_x = ui.rect(self.nodes.text).x;
		let runnable_line = if gutter {
			self
				.row_at(ui, y)
				.and_then(|row| self.runnable_at(doc, row, x - origin_x))
				.map(|r| r.line)
		} else {
			None
		};
		self.hover_runnable(ui, runnable_line);
		ui.toggle_class(self.nodes.text, "gutter", gutter && runnable_line.is_none());
		let chip = runnable_line.is_some()
			|| (!gutter
				&& self
					.hit_at(ui, doc, x, y)
					.is_some_and(|(_, row, col)| self.chip_at(doc, row, col).is_some()));
		ui.toggle_class(self.nodes.text, "chip", chip);
		let link = if mods.primary && !gutter {
			self.link_under(ui, doc, x, y).map(|(r, _)| r).or_else(|| {
				let available = if mods.shift {
					self.input.language.type_definition
				} else {
					self.input.language.definition
				};
				if !available {
					return None;
				}
				let (byte, _, col) = self.hit_at(ui, doc, x, y)?;
				let (_, _, shown) = self.text.map.point(&doc.text, byte);
				if col - f64::from(shown) >= 1.0 {
					return None;
				}
				stencil_textbuf::segment::identifier_at(&doc.text, byte)
			})
		} else {
			None
		};
		self.set_link(ui, doc, link);
		gutter
	}

	/// Shows `link` as the ⌘-hovered link (`None`: none).
	fn set_link<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &crate::Document,
		link: Option<std::ops::Range<usize>>,
	) {
		if self.input.link == link {
			return;
		}
		ui.toggle_class(self.nodes.text, "link", link.is_some());
		self.input.link = link;
		self.marks(doc);
		ui.mark_paint(self.nodes.text);
	}

	/// Whether the last ⌘D run expanded a caret to a word and the
	/// selections are still the ones it left (whole-word matching lasts
	/// while the run does).
	fn word_run(&self) -> bool {
		self
			.search
			.word_find
			.as_ref()
			.is_some_and(|(sels, word)| *word && sels.same_ranges(&self.sels))
	}

	/// How far viewport point (`x`, `y`) is past the text's edges, toward
	/// where it can still scroll (negative: left / above): the drag
	/// auto-scroll's direction and speed. Sideways it counts from the
	/// gutter's edge, and only while the text scrolls that way (never with
	/// soft wrap).
	fn beyond<A: 'static>(&self, ui: &mut Ui<A>, doc: &crate::Document, x: f32, y: f32) -> Vec2 {
		let r = ui.rect(self.nodes.text);
		let dy = if y < r.y {
			y - r.y
		} else if y > r.y + r.h {
			y - (r.y + r.h)
		} else {
			0.0
		};
		let left = self.text_left(ui, doc);
		let dx = if x < left && self.scroll.x > 0.0 {
			x - left
		} else if x > r.x + r.w && self.scroll.x < self.max_x(doc) {
			x - (r.x + r.w)
		} else {
			0.0
		};
		Vec2::new(dx, dy)
	}
}

impl Drag {
	/// A drag by `mode` from `origin`, pressed at viewport `xy` with `mods`
	/// by `button`.
	const fn new(
		mode: DragMode,
		origin: Selection,
		xy: Vec2,
		mods: Modifiers,
		button: PointerButton,
	) -> Self {
		Self { mode, origin, at: xy, timer: None, from: xy, far: false, mods, button }
	}
}

/// A primary press, as [`CodeView::press`] picks from it.
#[derive(Clone, Copy, Debug)]
struct Press {
	/// The byte under the pointer.
	at:     usize,
	/// Its visual row.
	row:    u64,
	/// The pointer's display column (fractional).
	col:    f64,
	/// The click count.
	clicks: u32,
	/// Over the gutter (picks lines).
	gutter: bool,
	/// Held modifiers.
	mods:   Modifiers,
	/// The pointer (viewport px).
	xy:     Vec2,
}

/// How far (px) the pointer moves before a press becomes a drag (a press
/// inside the selection moving its text, a middle press a column box).
const SLOP: f32 = 4.0;

/// Whether a drop copies rather than moves: ⌥ under Apple's conventions,
/// Ctrl elsewhere (`meta`: the shortcut key).
const fn copies(mods: Modifiers) -> bool {
	match Keymap::HOST {
		Keymap::Apple => mods.alt,
		Keymap::Pc => mods.primary,
	}
}

/// `BeforeInput`: typing, composition, the text system's commands, pastes,
/// assistive-technology selections.
fn before_input<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	let Some(input) = ev.before_input.clone() else {
		return;
	};
	ev.prevent();
	// Typing and the key bindings' commands hide the pointer; pastes and the
	// Edit menu's commands (a mouse may choose them) do not.
	let typing = match &input {
		BeforeInput::Insert(_) | BeforeInput::Preedit { .. } => true,
		BeforeInput::Command(cmd) => !matches!(
			cmd,
			EditCommand::SelectAll
				| EditCommand::Copy
				| EditCommand::Cut
				| EditCommand::Paste
				| EditCommand::Undo
				| EditCommand::Redo
		),
		BeforeInput::Paste(_) | BeforeInput::Select { .. } => false,
	};
	if typing {
		hide_pointer(app, id, slot);
	}
	match input {
		BeforeInput::Insert(s) => {
			let (allow, vim_on, overwrite) = match app.code(id, slot) {
				Some(CodeMut { view, .. }) => {
					(view.vim_allows_text_input(), view.vim_mode(), view.carets.overwrite)
				},
				None => return,
			};
			if !allow {
				return;
			}
			clear_preedit(app, id, slot);
			// Preserve active ghost text across prefix-matching typing so it
			// shrinks smoothly without flickering.
			let saved_ghost =
				match app.code(id, slot) {
					Some(CodeMut { view, .. }) => {
						if !overwrite
							&& view.sels.len() == 1
							&& view.sels.primary().is_empty()
							&& view.ghost.active.as_ref().is_some_and(|g| {
								g.anchor == view.sels.primary().head && g.matches_prefix(&s)
							}) {
							view.ghost.active.take()
						} else {
							None
						}
					},
					None => None,
				};
			if vim_on && let Some(CodeMut { view, .. }) = app.code(id, slot) {
				if s == "\n" || s == "\r" {
					view
						.vim
						.state
						.record_insert_special(stencil_vim::VimKey::Enter);
				} else {
					view.vim.state.record_insert_text(&s);
				}
			}
			let edited = if s == "\n" || s == "\r" {
				run_edit(app, id, slot, edit::newline)
			} else if overwrite {
				run_edit(app, id, slot, |cx| edit::overwrite(cx, &s))
			} else {
				run_edit(app, id, slot, |cx| edit::insert(cx, &s))
			};
			if edited {
				app.lsp_typed(id, &s);
			}
			if let Some(mut ghost) = saved_ghost
				&& let Some(CodeMut { ui, view, doc }) = app.code(id, slot)
				&& view.sels.len() == 1
				&& view.sels.primary().is_empty()
			{
				let head = view.sels.primary().head;
				if head >= ghost.anchor && head <= doc.text.len() {
					let inserted = doc.text.text(ghost.anchor..head);
					let new_line = doc.text.byte_to_line(head);
					match ghost.advance_prefix(&inserted, head, new_line, doc.version) {
						crate::GhostAdvance::Shrank => {
							view.ghost.active = Some(ghost);
							view.refresh_ghost(ui, &doc, Some(head));
						},
						crate::GhostAdvance::Consumed | crate::GhostAdvance::Mismatch => {},
					}
				}
			}
		},
		BeforeInput::Preedit { text, cursor } => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				if doc.read_only() || !view.vim_allows_text_input() {
					return;
				}
				let head = view.sels.primary().head;
				view.input.preedit = (!text.is_empty()).then_some((text, cursor));
				let line = doc.text.byte_to_line(head);
				for row in &mut view.rows.frame.borrow_mut().rows {
					if row.line == line {
						row.line = usize::MAX;
					}
				}
				view.carets.epoch = ui.now;
				// Composing brings the caret into view, as typing does.
				view.reveal(ui, &doc, head, false);
			}
		},
		BeforeInput::Command(cmd) => command(app, id, slot, cmd),
		BeforeInput::Paste(s) => run(app, id, slot, |cx| edit::paste(cx, &s)),
		BeforeInput::Select { anchor, focus } => {
			let did = {
				let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
					return;
				};
				let first = {
					let frame = view.rows.frame.borrow();
					frame
						.rows
						.iter()
						.find(|r| r.line != usize::MAX)
						.map_or_default(|r| r.line)
				};
				let base = doc.text.line_to_byte(first);
				let len = doc.text.len();
				view.set_selections(
					ui,
					&doc,
					Selections::single(Selection::new(
						(base + anchor).min(len),
						(base + focus).min(len),
					)),
				);
				Did::Moved
			};
			report(app, id, did);
		},
	}
}

/// Typing: the host hides the pointer until the mouse moves.
fn hide_pointer<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	if let Some(CodeMut { ui, .. }) = app.code(id, slot) {
		ui.hide_pointer();
	}
}

/// Drops a composition in progress (a commit replaces it).
fn clear_preedit<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	if let Some(CodeMut { view, .. }) = app.code(id, slot)
		&& view.input.preedit.take().is_some()
	{
		for row in &mut view.rows.frame.borrow_mut().rows {
			if row.preedit.is_some() {
				row.line = usize::MAX;
			}
		}
	}
}

/// The text system's editing commands (also the context menu's Cut, Copy
/// and Select all).
pub fn command<A: CodeHost>(app: &mut A, id: u64, slot: u32, cmd: EditCommand) {
	match cmd {
		EditCommand::MoveLeft { extend } => motion(app, id, slot, Motion::Left, extend),
		EditCommand::MoveRight { extend } => motion(app, id, slot, Motion::Right, extend),
		EditCommand::MoveWordLeft { extend } => motion(app, id, slot, Motion::WordLeft, extend),
		EditCommand::MoveWordRight { extend } => {
			if !extend && accept_ghost(app, id, slot, true) {
				return;
			}
			motion(app, id, slot, Motion::WordRight, extend);
		},
		EditCommand::MoveLineStart { extend } | EditCommand::MoveParagraphBackward { extend } => {
			motion(app, id, slot, Motion::RowStart, extend);
		},
		EditCommand::MoveLineEnd { extend } | EditCommand::MoveParagraphForward { extend } => {
			if !extend && accept_ghost(app, id, slot, true) {
				return;
			}
			motion(app, id, slot, Motion::RowEnd, extend);
		},
		EditCommand::MoveUp { extend } => vertical_or_exit(app, id, slot, false, extend),
		EditCommand::MoveDown { extend } => vertical_or_exit(app, id, slot, true, extend),
		EditCommand::MoveDocStart { extend } => motion(app, id, slot, Motion::DocStart, extend),
		EditCommand::MoveDocEnd { extend } => motion(app, id, slot, Motion::DocEnd, extend),
		EditCommand::PageUp { extend } => page(app, id, slot, false, extend),
		EditCommand::PageDown { extend } => page(app, id, slot, true, extend),
		// Home / End: the code-editor convention (smart line start, line end)
		// over AppKit's scroll to the document's ends.
		EditCommand::ScrollToStart => motion(app, id, slot, Motion::RowStart, false),
		EditCommand::ScrollToEnd => motion(app, id, slot, Motion::RowEnd, false),
		EditCommand::DeleteBackward => delete(app, id, slot, false, Reach::Grapheme),
		EditCommand::DeleteForward => delete(app, id, slot, true, Reach::Grapheme),
		EditCommand::DeleteWordBackward => delete(app, id, slot, false, Reach::Word),
		EditCommand::DeleteWordForward => delete(app, id, slot, true, Reach::Word),
		EditCommand::DeleteToLineStart => delete(app, id, slot, false, Reach::LineStart),
		EditCommand::DeleteToLineEnd => delete_to_row_end(app, id, slot),
		EditCommand::InsertNewline => run(app, id, slot, edit::newline),
		EditCommand::InsertTab => {
			if accept_ghost(app, id, slot, false) {
				return;
			}
			run(app, id, slot, |cx| edit::indent(cx, false));
		},
		EditCommand::Cancel => {
			escape(app, id, slot);
		},
		EditCommand::SelectAll => {
			let did = {
				let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
					return;
				};
				let whole = view.whole(&doc);
				view.sels = Selections::single(Selection::new(whole.start, whole.end));
				view.layout(ui, &doc);
				Did::Moved
			};
			report(app, id, did);
		},
		EditCommand::Copy => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.copy(ui, &doc);
			}
		},
		EditCommand::Cut => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				if doc.read_only() {
					view.copy(ui, &doc);
					return;
				}
				view.copy(ui, &doc);
			}
			run(app, id, slot, edit::cut);
		},
		EditCommand::Paste => {},
		EditCommand::Yank => yank(app, id, slot),
		EditCommand::Undo => history(app, id, slot, false),
		EditCommand::Redo => history(app, id, slot, true),
	}
}

/// Deletes from every caret by `reach` (selections delete themselves).
fn delete<A: CodeHost>(app: &mut A, id: u64, slot: u32, forward: bool, reach: Reach) {
	run(app, id, slot, |cx| {
		let text = cx.text;
		edit::delete(cx, forward, reach, &|at, fwd, reach| step(text, at, fwd, reach))
	});
}

/// ⌘⌦: deletes from every caret to its visual row's end; at the end, on as
/// ⌃K does (the rest of a wrapped line, else the line break).
fn delete_to_row_end<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	// Each caret's row end, by caret (ascending).
	let ends: SmallVec<[(usize, usize); 1]> = {
		let Some(CodeMut { view, doc, .. }) = app.code(id, slot) else {
			return;
		};
		let carets = view.sels.iter().filter(|s| s.is_empty());
		carets
			.map(|s| (s.head, select::row_end(&doc.text, &mut view.text.map, s.head)))
			.collect()
	};
	run(app, id, slot, |cx| {
		let text = cx.text;
		edit::delete(cx, true, Reach::LineEnd, &|at, fwd, reach| match ends
			.binary_search_by_key(&at, |&(head, _)| head)
		{
			Ok(i) if ends[i].1 > at => ends[i].1,
			_ => step(text, at, fwd, reach),
		})
	});
}

/// ⌃K: deletes to every caret's line end, keeping what went in the kill
/// buffer ([`kill`](super::kill)).
fn kill<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	let did = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		let spot = |version: u64, sels: &Selections| super::kill::Spot {
			id,
			slot,
			version,
			sels: sels.clone(),
		};
		let before = spot(doc.version, &view.sels);
		let mut killed = SmallVec::new();
		let did = view.edit(ui, &mut doc, |cx| {
			let text = cx.text;
			let (outcome, pieces) = edit::kill(cx, &|at, fwd, reach| step(text, at, fwd, reach));
			killed = pieces;
			outcome
		});
		if matches!(did, Did::Edited(_)) {
			super::kill::store(&before, killed, spot(doc.version, &view.sels));
		}
		did
	};
	report(app, id, did);
}

/// ⌃Y: inserts the kill buffer at every caret.
fn yank<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	let pieces = super::kill::pieces();
	run(app, id, slot, |cx| edit::yank(cx, &pieces));
}

/// The boundary a deletion from `at` reaches.
fn step(text: &stencil_textbuf::Rope, at: usize, forward: bool, reach: Reach) -> usize {
	use stencil_textbuf::segment;
	match (reach, forward) {
		(Reach::Grapheme, false) => segment::prev_grapheme(text, at),
		(Reach::Grapheme, true) => segment::next_grapheme(text, at),
		(Reach::Word, false) => segment::word_left(text, at),
		(Reach::Word, true) => segment::word_right(text, at),
		(Reach::Subword, false) => segment::subword_left(text, at),
		(Reach::Subword, true) => segment::subword_right(text, at),
		(Reach::LineStart, _) => {
			let line = text.byte_to_line(at);
			let start = text.line_to_byte(line);
			// At a line's start: the break before it.
			if at == start && line > 0 {
				text.line_range(line - 1).end
			} else {
				start
			}
		},
		(Reach::LineEnd, _) => {
			let line = text.byte_to_line(at);
			let end = text.line_range(line).end;
			if at == end {
				end + text.line_end_len(line)
			} else {
				end
			}
		},
	}
}

/// Moves the carets.
fn motion<A: CodeHost>(app: &mut A, id: u64, slot: u32, m: Motion, extend: bool) {
	let did = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		view.motion(ui, &doc, m, extend);
		Did::Moved
	};
	report(app, id, did);
}

/// ⇞/⇟ (`down`): the carets and the view move a page.
fn page<A: CodeHost>(app: &mut A, id: u64, slot: u32, down: bool, extend: bool) {
	let did = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		view.page(ui, &doc, down, extend);
		Did::Moved
	};
	report(app, id, did);
}

/// ↑/↓, handing the caret back to the host at an inline view's edges.
fn vertical_or_exit<A: CodeHost>(app: &mut A, id: u64, slot: u32, down: bool, extend: bool) {
	let exit = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		let (_, row, _) = view.text.map.point(&doc.text, view.sels.primary().head);
		let first_row = view.text.map.row_of(view.text.map.lines().start);
		let edge = if down {
			row + 1 >= first_row + view.text.map.rows()
		} else {
			row == first_row
		};
		if view.layout == Layout::Inline && edge && !extend && view.sels.len() == 1 {
			true
		} else {
			view.motion(ui, &doc, if down { Motion::Down } else { Motion::Up }, extend);
			false
		}
	};
	if exit {
		app.code_exit(id, slot, if down { Exit::Down } else { Exit::Up });
	} else {
		app.selection_changed(id);
	}
}

/// Undo (`redo` false) or redo.
fn history<A: CodeHost>(app: &mut A, id: u64, slot: u32, redo: bool) {
	let did = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		if doc.read_only() {
			Did::Refused
		} else {
			let tx = if redo { doc.redo() } else { doc.undo() };
			match tx {
				Some(tx) => {
					view.follow(&doc);
					view.sels = tx.after.clone();
					// History keeps the selections of its time; edits since (another
					// window's, a remote's) may have moved the text under them.
					view.sels.clamp(&doc.text);
					view.snap_selections(None);
					view.after_edit(ui, &doc);
					Did::Edited(tx)
				},
				None => Did::Nothing,
			}
		}
	};
	report(app, id, did);
}

/// Types `s` at every selection, as the keyboard would (a phone's key
/// strip).
pub fn type_text<A: CodeHost>(app: &mut A, id: u64, slot: u32, s: &str) {
	if run_edit(app, id, slot, |cx| edit::insert(cx, s)) {
		app.lsp_typed(id, s);
	}
}

/// "Revert change" in the hunk peek: one undoable edit back to the base.
pub fn revert<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	let did = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		if doc.read_only() {
			Did::Refused
		} else {
			view
				.revert_hunk(ui, &mut doc)
				.map_or(Did::Nothing, Did::Edited)
		}
	};
	report(app, id, did);
}

/// The hunk hover bar's Revert: hunk `key` back to its base lines as one
/// undoable edit.
pub fn revert_key<A: CodeHost>(app: &mut A, id: u64, slot: u32, key: (usize, usize)) {
	let changes = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		view.close_hover(ui);
		if doc.read_only() {
			None
		} else {
			Some(
				view
					.hunk_by_key(key)
					.and_then(|i| view.revert_change(&doc, i)),
			)
		}
	};
	match changes {
		None => app.refused(id),
		Some(Some(changes)) => {
			super::apply_changes(app, id, slot, changes, stencil_textbuf::EditKind::Replace);
		},
		Some(None) => {},
	}
}

/// The hunk hover bar's Stage: the host applies hunk `key`'s patch to the
/// index ([`CodeHost::stage`]).
pub fn stage_key<A: CodeHost>(app: &mut A, id: u64, slot: u32, key: (usize, usize)) {
	let staged = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		view.close_hover(ui);
		view
			.hunk_by_key(key)
			.and_then(|i| view.stage_change(&doc, i))
	};
	if let Some(hunk) = staged {
		app.stage(id, hunk);
	}
}

/// The hunk hover bar's Show old / Hide old: hunk `key`'s base lines
/// inline.
pub fn toggle_key<A: CodeHost>(app: &mut A, id: u64, slot: u32, key: (usize, usize)) {
	let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
		return;
	};
	if let Some(i) = view.hunk_by_key(key) {
		view.toggle_old_lines(ui, &doc, i);
	}
}

/// Esc: one layer — a selection being dragged, the peek, the find bar,
/// then several carets, then a selection, then (inline views) back to the
/// host. False when there was no layer to close (the key goes on to the
/// app).
fn escape<A: CodeHost>(app: &mut A, id: u64, slot: u32) -> bool {
	let exit = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return false;
		};
		if view
			.input
			.drag
			.as_ref()
			.is_some_and(|d| matches!(d.mode, DragMode::Hold(_) | DragMode::Move(_)))
		{
			view.end_drag(ui, &doc);
			return true;
		}
		if view.inline_ai.is_some() {
			let streaming = view
				.inline_ai
				.as_ref()
				.is_some_and(|s| matches!(s.status, crate::InlineAiStatus::Streaming));
			view.close_inline_ai(ui, &doc);
			drop(doc);
			if streaming {
				app.inline_ai_cancel(id, slot);
			}
			return true;
		}
		if view.clear_ghost_text(ui, &doc) {
			return true;
		}
		if view.git.peek.is_some() {
			view.close_peek(ui);
			return true;
		}
		if view.search.find.is_open() {
			view.close_find(ui, &doc);
			return true;
		}
		if view.cancel_snippet(ui, &doc) {
			return true;
		}
		match select::collapse(&view.sels) {
			Some(sels) => {
				view.set_selections(ui, &doc, sels);
				false
			},
			None if view.layout == Layout::Inline => true,
			None => return false,
		}
	};
	if exit {
		app.code_exit(id, slot, Exit::Escape);
	} else {
		app.selection_changed(id);
	}
	true
}

/// Accepts active ghost text (`word`: next word only, else full completion).
/// Returns `true` when ghost text was active and handled.
fn accept_ghost<A: CodeHost>(app: &mut A, id: u64, slot: u32, word: bool) -> bool {
	let did = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return false;
		};
		if !view.has_ghost() {
			return false;
		}
		if doc.read_only() {
			return false;
		}
		let tx = if word {
			view.accept_ghost_word(ui, &mut doc)
		} else {
			view.accept_ghost_text(ui, &mut doc)
		};
		tx.map_or(Did::Nothing, Did::Edited)
	};
	report(app, id, did);
	true
}

/// Handles ghost-text-only keybindings when ghost text is visible:
/// - `Tab`: accept full ghost text
/// - `⌥→` / `⌘→`: accept next word
/// - `⌥]` / `⌥[`: cycle alternative candidates
/// - `Esc`: dismiss ghost text
fn handle_ghost_key<A: CodeHost>(app: &mut A, id: u64, slot: u32, press: &KeyPress) -> bool {
	let active = app
		.code(id, slot)
		.is_some_and(|c| c.view.has_ghost() && !c.view.has_inline_ai());
	if !active {
		return false;
	}
	let m = press.mods;
	let plain = !m.shift && !m.primary && !m.secondary && !m.alt;
	match press.key {
		Key::Tab if plain => accept_ghost(app, id, slot, false),
		Key::Escape if plain => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.clear_ghost_text(ui, &doc)
			} else {
				false
			}
		},
		Key::Right
			if !m.shift && !m.secondary && ((m.alt && !m.primary) || (m.primary && !m.alt)) =>
		{
			accept_ghost(app, id, slot, true)
		},
		_ if m.alt && !m.shift && !m.primary && !m.secondary => {
			let ch = match press.key {
				Key::Char(c) => Some(c),
				_ => None,
			}
			.or_else(|| press.physical.us());
			let forward = match ch {
				Some(']' | '‘' | '’') => Some(true),
				Some('[' | '“' | '”') => Some(false),
				_ => match press.physical.us() {
					Some(']') => Some(true),
					Some('[') => Some(false),
					_ => None,
				},
			};
			let Some(forward) = forward else {
				return false;
			};
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				let _ = view.cycle_ghost_text(ui, &doc, forward);
				true
			} else {
				false
			}
		},
		_ => false,
	}
}

/// Handles Inline AI shortcuts while the session is open and editor has focus:
/// - `⌘⏎`: accept all pending hunks
/// - `Esc`: cancel/reject all and close
fn handle_inline_ai_key<A: CodeHost>(app: &mut A, id: u64, slot: u32, press: &KeyPress) -> bool {
	let active = app.code(id, slot).is_some_and(|c| c.view.has_inline_ai());
	if !active {
		return false;
	}
	let m = press.mods;
	match press.key {
		Key::Enter if m.primary && !m.alt && !m.secondary => {
			let tx = {
				let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
					return false;
				};
				view.accept_all_inline_ai(ui, &mut doc)
			};
			if let Some(tx) = tx {
				report(app, id, Did::Edited(tx));
			}
			true
		},
		Key::Escape if !m.shift && !m.primary && !m.secondary && !m.alt => {
			let streaming = app
				.code(id, slot)
				.and_then(|c| c.view.inline_ai())
				.is_some_and(|s| matches!(s.status, crate::InlineAiStatus::Streaming));
			if streaming {
				app.inline_ai_cancel(id, slot);
			}
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.close_inline_ai(ui, &doc);
			}
			true
		},
		_ => false,
	}
}

/// Keys the text system has no command for: the editor chords of
/// [`crate::keys`].
fn keydown<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	modifiers(app, id, slot, ev.mods);
	// A field inside the view took the key (the find bar's ⏎, ⌥⌘⏎, ⌘G).
	if ev.is_prevented() {
		return;
	}
	let Some(press) = ev.key_press() else {
		return;
	};
	if app.lsp_key(id, &press) {
		ev.prevent();
		ev.stop();
		return;
	}
	// Active inline AI review takes ⌘⏎ (Accept All) and Esc (Cancel/Reject).
	if handle_inline_ai_key(app, id, slot, &press) {
		ev.prevent();
		ev.stop();
		return;
	}
	// Active ghost text takes Tab, ⌥→ / ⌘→, ⌥] / ⌥[, and Esc without ever
	// interfering when no ghost text is visible.
	if handle_ghost_key(app, id, slot, &press) {
		ev.prevent();
		ev.stop();
		return;
	}
	if app.keeps(&press) {
		return;
	}
	// Active snippet session takes Tab / ⇧Tab / Esc (and ⌥Space to cycle
	// choices) before default indentation or Vim commands.
	let snippet_active = app.code(id, slot).is_some_and(|c| c.view.snippet_active());
	if snippet_active && !press.mods.primary && !press.mods.secondary {
		match press.key {
			stencil_ui::Key::Tab if !press.mods.alt => {
				let stepped = app.code(id, slot).is_some_and(|CodeMut { ui, view, doc }| {
					view.snippet_step(ui, &doc, press.mods.shift)
				});
				if stepped {
					ev.prevent();
					ev.stop();
					app.selection_changed(id);
					return;
				}
			},
			stencil_ui::Key::Escape if !press.mods.alt && !press.mods.shift => {
				let cancelled = app
					.code(id, slot)
					.is_some_and(|CodeMut { ui, view, doc }| view.cancel_snippet(ui, &doc));
				if cancelled {
					ev.prevent();
					ev.stop();
					app.selection_changed(id);
					return;
				}
			},
			stencil_ui::Key::Space if press.mods.alt => {
				let tx = app
					.code(id, slot)
					.and_then(|CodeMut { ui, view, mut doc }| view.snippet_cycle_choice(ui, &mut doc));
				if let Some(tx) = tx {
					ev.prevent();
					ev.stop();
					app.edited(id, &tx);
					app.selection_changed(id);
					return;
				}
			},
			_ => {},
		}
	}
	// Vim modal editing intercepts keys before default editor chords.
	if crate::vim::handle_keydown(app, id, slot, &press) {
		ev.prevent();
		ev.stop();
		hide_pointer(app, id, slot);
		return;
	}
	let Some(c) = app.chord(&press) else {
		return;
	};
	if c == Chord::Escape {
		if escape(app, id, slot) {
			ev.prevent();
			ev.stop();
		}
		return;
	}
	// ⌘⏎ leaves an inline view; a block view opens a line below.
	let inline = app.code(id, slot).map(|v| v.view.layout == Layout::Inline);
	let c = match (c, inline) {
		(Chord::Leave, None) => return,
		(Chord::Leave, Some(false)) => Chord::NewLine(false),
		_ => c,
	};
	ev.prevent();
	ev.stop();
	// Editing keys hide the pointer as typing does (not the menus' chords).
	if matches!(
		c,
		Chord::MoveLines(_)
			| Chord::DuplicateLines(_)
			| Chord::Comment
			| Chord::Indent(_)
			| Chord::KillLine
			| Chord::Yank
			| Chord::JoinLines
			| Chord::NewLine(_)
			| Chord::SubwordMove(_)
			| Chord::SubwordSelect(_)
			| Chord::SubwordDelete(_)
	) {
		hide_pointer(app, id, slot);
	}
	run_chord(app, id, slot, c);
}

/// Runs editor chord `c` in code view `slot` of `id`, as its keys would
/// (hosts' menus: Undo, Redo, Toggle comment, Find…).
pub fn run_chord<A: CodeHost>(app: &mut A, id: u64, slot: u32, c: Chord) {
	match c {
		Chord::MoveLines(down) => run(app, id, slot, |cx| edit::move_lines(cx, down)),
		Chord::DuplicateLines(down) => run(app, id, slot, |cx| edit::duplicate_lines(cx, down)),
		Chord::AddCaret(down) => {
			let did = {
				let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
					return;
				};
				let sels = select::add_caret(&doc.text, &mut view.text.map, &view.sels, down);
				view.set_selections(ui, &doc, sels);
				Did::Moved
			};
			report(app, id, did);
		},
		Chord::AddNext | Chord::SkipNext | Chord::SelectAllMatches | Chord::LineEnds => {
			let did = {
				let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
					return;
				};
				let sels = match c {
					Chord::AddNext => {
						let (s, word) = select::add_next(&doc.text, &view.sels, view.word_run());
						view.search.word_find = Some((s.clone(), word));
						s
					},
					Chord::SkipNext => {
						let (s, word) = select::skip_next(&doc.text, &view.sels, view.word_run());
						view.search.word_find = Some((s.clone(), word));
						s
					},
					Chord::SelectAllMatches => select::select_all(&doc.text, &view.sels),
					_ => select::line_ends(&doc.text, &view.sels),
				};
				view.set_selections(ui, &doc, sels);
				Did::Moved
			};
			report(app, id, did);
		},
		Chord::Comment => run(app, id, slot, edit::toggle_comment),
		Chord::Indent(outdent) => run(app, id, slot, |cx| edit::indent(cx, outdent)),
		Chord::Undo => history(app, id, slot, false),
		Chord::Redo => history(app, id, slot, true),
		Chord::Escape => {},
		Chord::Leave => app.code_exit(id, slot, Exit::Leave),
		Chord::Wrap => app.toggle_wrap(id),
		Chord::Find(replace) => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.open_find(ui, &doc, find::Mode::Find, replace);
			}
		},
		Chord::Goto => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.open_find(ui, &doc, find::Mode::Goto, false);
			}
		},
		Chord::FindStep(back) => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.find_step(ui, &doc, back);
			}
			app.selection_changed(id);
		},
		Chord::UseSelection => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.use_selection_for_find(ui, &doc);
			}
		},
		Chord::StepChange(back) => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.step_change(ui, &doc, back);
			}
			app.selection_changed(id);
		},
		Chord::KillLine => kill(app, id, slot),
		Chord::Yank => yank(app, id, slot),
		Chord::SelectLine => {
			let did = {
				let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
					return;
				};
				let sels = select::select_lines(&doc.text, &view.sels);
				view.set_selections(ui, &doc, sels);
				Did::Moved
			};
			report(app, id, did);
		},
		Chord::JoinLines => run(app, id, slot, edit::join_lines),
		Chord::NewLine(above) => run(app, id, slot, |cx| edit::open_line(cx, above)),
		Chord::SubwordMove(right) | Chord::SubwordSelect(right) => {
			let m = if right {
				Motion::SubwordRight
			} else {
				Motion::SubwordLeft
			};
			motion(app, id, slot, m, matches!(c, Chord::SubwordSelect(_)));
		},
		Chord::SubwordDelete(forward) => delete(app, id, slot, forward, Reach::Subword),
		Chord::Expand | Chord::Shrink => {
			let did = {
				let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
					return;
				};
				view.expand_selection(ui, &doc, c == Chord::Shrink);
				Did::Moved
			};
			report(app, id, did);
		},
		Chord::Fold | Chord::Unfold | Chord::ToggleFold | Chord::FoldAll | Chord::UnfoldAll => {
			if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
				view.fold_chord(ui, &doc, c);
			}
			app.selection_changed(id);
		},
	}
}

/// A press ([`press`]), taken unless a finger's: its primary press waits
/// for the tap ([`tap`]), so a pan from it scrolls the view
/// ([`pointermove`]) and a long press opens the menu instead of selecting
/// as it goes. A finger touching down stops a flick.
fn pointerdown<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	if app.ui().direct(ev.pointer) && ev.button == PointerButton::Primary {
		// Focus stays where it is: panning brings up no keyboard.
		ev.keep_focus();
		if let Some(CodeMut { view, .. }) = app.code(id, slot) {
			view.input.caught = view.input.flick.is_some();
			view.clear_wheel();
			view.input.pan = Some(Pan::new(ev.x, ev.y, ev.time));
		}
		return;
	}
	if press(app, id, slot, ev) {
		ev.prevent();
	}
}

/// A finger's tap: the primary press it held back ([`pointerdown`]), unless
/// it touched down to catch a flick.
fn tap<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	if !app.ui().direct(ev.pointer) {
		return;
	}
	let caught = app
		.code(id, slot)
		.is_some_and(|CodeMut { view, .. }| std::mem::take(&mut view.input.caught));
	if !caught && press(app, id, slot, ev) {
		ev.prevent();
	}
}

/// Press: focus; the secondary button opens the menu (after a finger's long
/// press selected the word under it); ⌘-click opens a link or path; the
/// middle button makes a column box (a click pastes the primary selection);
/// a primary press on a git marker shows its change, inside the primary
/// selection holds it for a drag-and-drop, else picks ([`CodeView::press`]).
/// A finger's tap is released at once: no drag follows it. Whether the view
/// took the press.
fn press<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &Event) -> bool {
	enum Then {
		Nothing,
		Menu(MenuContext),
		Peek(OpenTarget, stencil_ui::gfx::Rect, MenuContext),
		LspClick(usize, Option<OpenTarget>),
		Run(stencil_ast::Runnable),
		Moved,
	}
	let touch = app.ui().direct(ev.pointer);
	let (then, x, y, mods) = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return false;
		};
		view.clear_wheel();
		view.focus(ui);
		// Primary click on a pinned Sticky Scroll scope header jumps directly
		// to that scope's header line.
		let then = if ev.button == PointerButton::Primary
			&& let Some((_, sticky_line)) = view.sticky_hit(ui, ev.y)
		{
			view.goto(ui, &doc, sticky_line + 1, None);
			Then::Moved
		} else {
			let Some((at, row, col)) = view.hit_at(ui, &doc, ev.x, ev.y) else {
				return false;
			};
			let in_gutter = ev.x < view.text_left(ui, &doc);
			let secondary = ev.button == PointerButton::Secondary
				|| (Keymap::HOST.ctrl_click_is_secondary()
					&& ev.mods.secondary
					&& ev.button == PointerButton::Primary);
			// A finger's long press on a link or path: its Quick Look.
			let peek = if secondary && touch && !in_gutter {
				view.link_box(ui, &doc, at)
			} else {
				None
			};
			if let Some((target, rect)) = peek {
				view.input.pan = None;
				Then::Peek(target.clone(), rect, MenuContext::Text {
					selection: view.sels.iter().any(|s| !s.is_empty()),
					target:    Some(target),
					read_only: doc.read_only(),
					block:     false,
					diagram:   false,
				})
			} else if secondary {
				let inside = view.sels.iter().any(|s| s.range().contains(&at));
				if touch {
					// A long press: the finger is done panning; outside the
					// selection it selects the word under it, as iOS does.
					view.input.pan = None;
					if !inside {
						let cell = view.text.map.hit(&doc.text, row, col.floor());
						let r = select::unit_at(&doc.text, Unit::Word, cell);
						let word = Selections::single(Selection::new(r.start, r.end));
						view.set_selections(ui, &doc, word);
					}
				} else if !inside {
					view.set_caret(ui, &doc, at);
				}
				Then::Menu(MenuContext::Text {
					selection: view.sels.iter().any(|s| !s.is_empty()),
					target:    link_at(&doc.text, at).map(|(_, t)| t),
					read_only: doc.read_only(),
					block:     false,
					diagram:   false,
				})
			} else if ev.button == PointerButton::Primary && ev.mods.primary && !in_gutter {
				let link_target = view.link_under(ui, &doc, ev.x, ev.y).map(|(_, t)| t);
				Then::LspClick(at, link_target)
			} else if ev.button == PointerButton::Auxiliary {
				// The middle button: a drag makes a column box; a click leaves
				// the caret here and pastes the primary selection at release.
				let mode = DragMode::Box(row, col);
				let drag = Drag::new(
					mode,
					Selection::caret(at),
					stencil_math::Vec2::new(ev.x, ev.y),
					ev.mods,
					ev.button,
				);
				view.input.drag = Some(drag);
				view.set_caret(ui, &doc, at);
				Then::Moved
			} else if ev.button == PointerButton::Primary {
				let origin = ui.rect(view.nodes.text);
				let cols = view.gutter_cols(&doc);
				// The git lane, widened to a comfortable target.
				let on_lane = view.font.metrics.is_some_and(|m| {
					let lane = super::paint::git_lane_x(cols, m.w);
					(ev.x - origin.x - lane).abs() <= super::paint::GIT_LANE + 3.0
				});
				let line = doc.text.byte_to_line(at);
				// A press on a gutter runnable `▶` button runs that target.
				if in_gutter && let Some(runnable) = view.runnable_at(&doc, row, ev.x - origin.x) {
					Then::Run(runnable)
				} else {
					// A press on a fold chevron folds or unfolds its line.
					if in_gutter && view.fold_press(ui, &doc, row, ev.x - origin.x) {
						return true;
					}
					// A finger's tap on a change's gutter bar (the whole gutter is
					// its target): the hunk bar unfolds under it, or folds.
					if touch
						&& in_gutter
						&& let Some(i) = view.hunk_on_row(row)
					{
						if view.tap_hunk(ui, &doc, i) {
							ui.after(0.0, |app: &mut A| app.feel(crate::Feel::Selection));
						}
						return true;
					}
					// A press on a git marker: inline, it shows or hides the
					// change's old lines; in the gutter lane alone (or for added
					// lines), it opens the peek.
					if in_gutter
						&& on_lane
						&& let Some(i) = view.hunk_on_row(row)
					{
						if view.folds_old(i) {
							view.toggle_old_lines(ui, &doc, i);
						} else {
							view.open_peek(ui, &doc, line);
						}
						return true;
					}
					// A press on a folded line's `⋯` chip unfolds it.
					if !in_gutter && view.placeholder_press(ui, &doc, row, col) {
						return true;
					}
					// Drag-and-drop: a press inside the primary selection (one
					// click, no ⇧, no ⌘ on Apple systems, an editable document; not
					// a finger's tap, which only clicks) holds it; past the slop
					// after `HOLD_MS` it drags the text, sooner it selects from the
					// press; a release clicks.
					let sel = view.sels.primary();
					let cell = view.text.map.hit(&doc.text, row, col.floor());
					let opens = Keymap::HOST == Keymap::Apple && ev.mods.primary;
					let hold = !touch
						&& !in_gutter
						&& ev.clicks <= 1
						&& !ev.mods.shift
						&& !opens
						&& !doc.read_only()
						&& sel.start() <= cell
						&& cell < sel.end();
					if hold {
						let mode = DragMode::Hold(ui.now);
						let drag = Drag::new(mode, sel, Vec2::new(ev.x, ev.y), ev.mods, ev.button);
						view.input.drag = Some(drag);
						Then::Nothing
					} else {
						let press = Press {
							at,
							row,
							col,
							clicks: ev.clicks,
							gutter: in_gutter,
							mods: ev.mods,
							xy: Vec2::new(ev.x, ev.y),
						};
						view.press(ui, &doc, press);
						if touch && let Some(drag) = view.end_drag(ui, &doc) {
							view.keep_pick(&drag);
						}
						Then::Moved
					}
				}
			} else {
				Then::Nothing
			}
		};
		(then, ev.x, ev.y, ev.mods)
	};
	match then {
		Then::Nothing => {},
		Then::Menu(ctx) => app.menu(id, x, y, ctx),
		Then::Peek(target, rect, ctx) => {
			if !app.peek(id, &target, rect) {
				app.menu(id, x, y, ctx);
			}
		},
		Then::Run(runnable) => app.run_target(id, &runnable),
		Then::LspClick(at, fallback) => {
			// A dotted member can look like a filename. Give the server first
			// refusal there, but never intercept explicit URLs or directory paths.
			let explicit_link = match &fallback {
				Some(OpenTarget::Url(_)) => true,
				Some(OpenTarget::Path { path, .. }) => path.contains(['/', '\\']),
				_ => false,
			};
			if !explicit_link && app.lsp_click(id, at, mods, fallback.as_ref()) {
				return true;
			}
			if let Some(target) = fallback {
				app.open(id, &target, mods);
			} else {
				let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
					return false;
				};
				view.set_caret(ui, &doc, at);
				drop(doc);
				app.selection_changed(id);
			}
		},
		Then::Moved => app.selection_changed(id),
	}
	true
}

/// Force click (Force Touch) on a link or path: the host's peek of it
/// (Quick Look style), anchored at its text; the press's drag ends there
/// and, once the host showed one, the release does not click. Elsewhere the
/// press goes on as a click.
fn force_click<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	let found = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		let Some((at, ..)) = view.hit_at(ui, &doc, ev.x, ev.y) else {
			return;
		};
		let found = view.link_box(ui, &doc, at);
		if found.is_some()
			&& let Some(drag) = view.input.drag.take()
			&& let Some(t) = drag.timer
		{
			ui.cancel_timer(t);
		}
		found
	};
	if let Some((target, at)) = found
		&& app.peek(id, &target, at)
	{
		ev.prevent();
	}
}

/// The link or path under byte `at` and the byte range of its text: the
/// whitespace-delimited token around it, trimmed of quotes and brackets;
/// `scheme://…` is a URL, a token with a slash or an extension is a path
/// (`path:line:col` accepted).
pub fn link_at(
	text: &stencil_textbuf::Rope,
	at: usize,
) -> Option<(std::ops::Range<usize>, OpenTarget)> {
	let line = text.byte_to_line(at);
	let range = text.line_range(line);
	if range.len() > 4096 {
		return None;
	}
	let s = text.text(range.clone());
	let local = at - range.start;
	// Past the whitespace char itself: NBSP and the ideographic space are
	// wider than one byte.
	let start = s[..local]
		.char_indices()
		.rfind(|&(_, c)| c.is_whitespace())
		.map_or_default(|(i, c)| i + c.len_utf8());
	let end = s[local..]
		.find(char::is_whitespace)
		.map_or(s.len(), |i| local + i);
	let word = &s[start..end];
	let token = word.trim_matches(|c: char| {
		matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';')
	});
	if token.is_empty() {
		return None;
	}
	let from = range.start
		+ start
		+ (word.len()
			- word
				.trim_start_matches(|c: char| {
					matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';')
				})
				.len());
	if let Some(i) = token.find("://")
		&& i > 0
		&& token[..i]
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
	{
		let url = token.trim_end_matches(['.', ':']);
		return Some((from..from + url.len(), OpenTarget::Url(url.to_owned())));
	}
	// path[:line[:col]]
	let mut parts = token.splitn(3, ':');
	let path = parts.next()?;
	let line = parts.next().and_then(|n| n.parse().ok());
	let col = parts
		.next()
		.and_then(|n| n.trim_end_matches(':').parse().ok());
	let looks = path.contains('/')
		|| path.rsplit_once('.').is_some_and(|(stem, ext)| {
			!stem.is_empty()
				&& !ext.is_empty()
				&& ext.len() <= 8
				&& ext.chars().all(char::is_alphanumeric)
		});
	looks.then(|| {
		let target = OpenTarget::Path { path: path.to_owned(), line, col, fragment: None };
		(from..from + token.len(), target)
	})
}

/// Motion: a finger past the slop pans the view; pointer feedback (the
/// gutter's arrow, a ⌘-link) and, over a git change, its hover bar. A drag
/// extends; a held selection's text goes with the pointer past the slop;
/// past the text's edges it auto-scrolls.
fn pointermove<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &Event) {
	let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
		return;
	};
	if ui.direct(ev.pointer)
		&& let Some(finger) = view.input.pan.as_mut()
	{
		if let Some(travel) = finger.to(ui, ev.x, ev.y, ev.time) {
			pan(ui, view, &doc, travel, ScrollPhase::None);
		}
		return;
	}
	view.input.pointer = Some(Vec2::new(ev.x, ev.y));
	if view.input.drag.is_none() {
		let gutter = view.point_at(ui, &doc, ev.x, ev.y, ev.mods);
		view.hover_gutter(ui, gutter);
		if view.blame.gutter
			&& let Some(m) = view.font.metrics
		{
			let origin = ui.rect(view.nodes.text);
			let lane_w = view.blame_gutter_cols() as f32 * m.w;
			let over_blame = ev.x >= origin.x && ev.x < origin.x + lane_w;
			let blame_line = if over_blame {
				view.row_at(ui, ev.y).map(|r| view.text.map.line_of(r).0)
			} else {
				None
			};
			view.hover_blame(ui, &doc, blame_line);
		}
		if view.layout == Layout::Block && !view.git.changes.hunks().is_empty() {
			let hunk = view.row_at(ui, ev.y).and_then(|row| view.hunk_on_row(row));
			view.hover_hunk(ui, &doc, hunk);
		}
		if !view.diags.list.is_empty() {
			let over = view
				.hit_at(ui, &doc, ev.x, ev.y)
				.and_then(|(at, ..)| view.diags.at(at));
			view.hover_diagnostic(ui, &doc, over);
		}
		let atom = view.hover_atom(ui, &doc, Some((ev.x, ev.y)));
		let track = view.input.language.hover;
		let point =
			(!gutter && !ev.mods.primary && !ui.direct(ev.pointer)).then_some(Vec2::new(ev.x, ev.y));
		drop(doc);
		if track {
			app.lsp_hover(id, point);
		}
		if let Some(atom::Hovered(hover)) = atom {
			app.atom_hover(id, slot, hover);
		}
		return;
	}
	let Some(drag) = view.input.drag.as_mut() else {
		return;
	};
	drag.at = Vec2::new(ev.x, ev.y);
	drag.far |= drag.at.distance(drag.from) > SLOP;
	if let DragMode::Hold(since) = drag.mode
		&& drag.far
	{
		if ui.now - since >= super::HOLD_MS {
			// Past the slop after the rest: the drop caret follows.
			drag.mode = DragMode::Move(None);
			ui.add_class(view.nodes.text, "moving");
		} else {
			// Too quick to mean the text: a character selection from the
			// press, as a press outside the selection makes.
			let (from, mods) = (drag.from, drag.mods);
			view.input.drag = None;
			let Some((at, row, col)) = view.hit_at(ui, &doc, from.x, from.y) else {
				return;
			};
			let press = Press { at, row, col, clicks: 1, gutter: false, mods, xy: from };
			view.press(ui, &doc, press);
			let Some(drag) = view.input.drag.as_mut() else {
				return;
			};
			drag.at = Vec2::new(ev.x, ev.y);
			drag.far = true;
		}
	}
	let Some(drag) = view.input.drag.as_ref() else {
		return;
	};
	let (mode, far, button) = (drag.mode, drag.far, drag.button);
	if matches!(mode, DragMode::Move(_)) {
		ui.toggle_class(view.nodes.text, "copy", copies(ev.mods));
	}
	if !far && (matches!(mode, DragMode::Hold(_)) || button == PointerButton::Auxiliary) {
		return;
	}
	view.drag_over(ui, &doc, ev.x, ev.y);
	let beyond = view.beyond(ui, &doc, ev.x, ev.y);
	let timer = view.input.drag.as_ref().and_then(|d| d.timer);
	if beyond != Vec2::ZERO && timer.is_none() {
		let t = ui.after(AUTO_MS, move |app: &mut A| autoscroll(app, id, slot));
		if let Some(drag) = &mut view.input.drag {
			drag.timer = Some(t);
		}
	}
}

/// One auto-scroll tick of a drag held past an edge: rows vertically, cells
/// sideways, faster the farther out.
fn autoscroll<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
		return;
	};
	let Some(at) = view.input.drag.as_ref().map(|d| d.at) else {
		return;
	};
	let beyond = view.beyond(ui, &doc, at.x, at.y);
	if let Some(drag) = &mut view.input.drag {
		drag.timer = None;
	}
	if beyond == Vec2::ZERO {
		return;
	}
	let h = view.row_h();
	let w = view.font.metrics.map_or_default(|m| m.w);
	let rows = scrollbar::auto_lines(beyond.y.abs(), h as f32) as f64 * f64::from(beyond.y.signum());
	let cells = scrollbar::auto_lines(beyond.x.abs(), w) as f64 * f64::from(beyond.x.signum());
	view.scroll_px(ui, &doc, cells * f64::from(w), rows * h);
	view.drag_over(ui, &doc, at.x, at.y);
	let t = ui.after(AUTO_MS, move |app: &mut A| autoscroll(app, id, slot));
	if let Some(drag) = &mut view.input.drag {
		drag.timer = Some(t);
	}
}

/// A finger lifting off its pan: a stretched band springs back, a flick
/// coasts on ([`CodeView::step_flick`]); its tap comes as a click ([`tap`]).
/// Release of the drag's button: a held selection never dragged clicks
/// where it was pressed; dragged text drops where the drop caret shows,
/// moved, or copied with ⌥ (PC: Ctrl), as one undo step; a middle click
/// pastes the primary selection at its caret (the host reads it); a word,
/// line or everything pick is kept for ⇧-click.
fn pointerup<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &Event) {
	let did = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		if ui.direct(ev.pointer)
			&& let Some(finger) = view.input.pan.take()
		{
			// A stretched band springs back; else a flick coasts on.
			if view.scroll.band.over != 0.0 {
				let (phase, momentum) = (ScrollPhase::Ended, ScrollPhase::None);
				overscroll(ui, view, (id, slot), phase, momentum, 0.0, false);
			} else if let Some(flick) = finger.lift(ui, ev.time) {
				view.input.flick = Some(flick);
				let now = ui.now;
				ui.wake_at(now);
			}
			return;
		}
		if view
			.input
			.drag
			.as_ref()
			.is_none_or(|d| d.button != ev.button)
		{
			return;
		}
		let Some(drag) = view.end_drag(ui, &doc) else {
			return;
		};
		match drag.mode {
			DragMode::Hold(_) => {
				let at = drag.from;
				if let Some((at, row, col)) = view.hit_at(ui, &doc, at.x, at.y) {
					let press =
						Press { at, row, col, clicks: 1, gutter: false, mods: drag.mods, xy: drag.from };
					view.press(ui, &doc, press);
					view.input.drag = None;
				}
				Did::Moved
			},
			DragMode::Move(Some(to)) => {
				let copy = copies(ev.mods);
				view.edit(ui, &mut doc, |cx| edit::drop_text(cx, to, copy))
			},
			DragMode::Move(None) => Did::Nothing,
			DragMode::Box(..) if drag.button == PointerButton::Auxiliary && !drag.far => {
				view.set_caret(ui, &doc, drag.origin.head);
				if !doc.read_only() {
					ui.paste_primary();
				}
				Did::Moved
			},
			DragMode::Pick(_) => {
				view.keep_pick(&drag);
				Did::Moved
			},
			DragMode::Box(..) => Did::Moved,
		}
	};
	report(app, id, did);
}

/// A modifier went down or up (or a key went down with them held): a
/// dragged selection's cursor shows whether it would copy, and the ⌘-link
/// under the resting pointer follows ⌘.
fn modifiers<A: CodeHost>(app: &mut A, id: u64, slot: u32, mods: Modifiers) {
	let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
		return;
	};
	match view.input.drag.as_ref().map(|d| d.mode) {
		Some(DragMode::Move(_)) => ui.toggle_class(view.nodes.text, "copy", copies(mods)),
		Some(_) => {},
		None => {
			if let Some(at) = view.input.pointer {
				view.point_at(ui, &doc, at.x, at.y, mods);
			}
		},
	}
}

/// Wheel and trackpad: pixel-precise travel scrolls by the pixel (⇧ or a
/// horizontal gesture sideways) and rubber-bands past the ends; notches
/// scroll three rows. ⌥ multiplies the travel by
/// [`stencil_ui::InputTuning::fast_wheel`].
fn wheel<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	app.lsp_hover(id, None);
	let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
		return;
	};
	view.input.flick = None;
	if ev.precise {
		view.clear_wheel();
	}
	if view.layout == Layout::Inline {
		// Inline views scroll only sideways; vertical travel, and sideways
		// travel they have no room for (their edge, or lines that fit), goes
		// to the document around them (its scroll, a navigation swipe).
		let dx = if ev.delta[0] == 0.0 && ev.mods.shift {
			ev.delta[1]
		} else {
			ev.delta[0]
		};
		let room = if dx < 0.0 {
			view.scroll.x > 0.0
		} else {
			view.scroll.x < view.max_x(&doc)
		};
		if dx == 0.0 || !room {
			return;
		}
	}
	if super::within(ui, ev.target, "ed-find") {
		return;
	}
	ev.prevent();
	ev.stop();
	// The user's scrolling takes over from a jump's glide.
	view.scroll.glide.clear();
	let fast = if ev.mods.alt {
		ui.host_config().tuning.fast_wheel
	} else {
		1.0
	};
	let (mut dx, mut dy) = (f64::from(ev.delta[0] * fast), f64::from(ev.delta[1] * fast));
	if ev.mods.shift && dx == 0.0 {
		(dx, dy) = (dy, 0.0);
	}
	if view.layout == Layout::Inline {
		dy = 0.0;
	}
	if !ev.precise {
		view.scroll.wheel += dy;
		let notches = (view.scroll.wheel / NOTCH_PX).trunc();
		if notches == 0.0 && dx == 0.0 {
			return;
		}
		view.scroll.wheel -= notches * NOTCH_PX;
		dy = notches * NOTCH_ROWS * view.row_h();
	}
	if !ev.precise {
		if dx != 0.0 {
			view
				.scroll
				.wheel_x
				.push(dx, ui.now, view.scroll.x, view.max_x(&doc));
		}
		if dy != 0.0 {
			view
				.scroll
				.wheel_y
				.push(dy, ui.now, view.offset(), view.max_offset());
			view.scroll.wheel_target_y = view.scroll.wheel_y.target(view.offset(), view.max_offset());
		}
		view.step_wheel(ui, &doc, ui.now);
		return;
	}
	let hit_end = view.scroll_px(ui, &doc, dx, dy);
	if scroll::bounces(ui) {
		overscroll(ui, view, (id, slot), ev.phase, ev.momentum, dy as f32, hit_end);
	}
}

/// A finger's scroll `travel` (px per axis, positive toward the end), in
/// `momentum` phase for its flick's steps: an inline view takes only the
/// sideways travel (the document around it pans the rest), and past the
/// vertical ends the band stretches (a flick's once). Whether the view
/// moved.
fn pan<A: CodeHost>(
	ui: &mut Ui<A>,
	view: &mut CodeView,
	doc: &crate::Document,
	travel: DVec2,
	momentum: ScrollPhase,
) -> bool {
	let dy = if view.layout == Layout::Inline {
		0.0
	} else {
		travel.y
	};
	let before = (view.scroll.x, view.offset());
	let hit_end = view.scroll_px(ui, doc, travel.x, dy);
	if scroll::bounces(ui) {
		let ids = (view.id, view.slot);
		overscroll(ui, view, ids, ScrollPhase::None, momentum, dy as f32, hit_end);
	}
	(view.scroll.x, view.offset()) != before
}

/// Follows a precise scroll step of `delta` px (trackpad, or a finger's pan
/// and flick) in gesture `phase` and `momentum` phase on the text's rubber
/// band ([`scroll::Band`]); `past` when it hit an end. Stretches the band
/// and schedules the spring back, or springs it back when the fingers lift.
fn overscroll<A: CodeHost>(
	ui: &mut Ui<A>,
	view: &mut CodeView,
	(id, slot): (u64, u32),
	phase: ScrollPhase,
	momentum: ScrollPhase,
	delta: f32,
	past: bool,
) {
	let restart = match view.scroll.band.pull(delta, past, phase, momentum) {
		Pull::Keep => return,
		Pull::Release => {
			if let Some(t) = view.scroll.settle.take() {
				ui.cancel_timer(t);
			}
			spring_back(ui, view);
			return;
		},
		Pull::Stretch => true,
		Pull::Coast => view.scroll.settle.is_none(),
	};
	ui.remove_class(view.nodes.text, "settle");
	ui.style(view.nodes.text)
		.set(P::Transform, TransformFn::translate_y(view.scroll.band.over));
	if !restart {
		return;
	}
	if let Some(t) = view.scroll.settle.take() {
		ui.cancel_timer(t);
	}
	view.scroll.settle = Some(ui.after(SETTLE_MS, move |app: &mut A| {
		let Some(CodeMut { ui, view, .. }) = app.code(id, slot) else {
			return;
		};
		view.scroll.settle = None;
		view.scroll.band.release();
		spring_back(ui, view);
	}));
}

/// Eases the text back to rest (the band was just released).
fn spring_back<A: 'static>(ui: &mut Ui<A>, view: &CodeView) {
	ui.add_class(view.nodes.text, "settle");
	ui.style(view.nodes.text)
		.set(P::Transform, TransformFn::translate_y(0.0));
}

/// Pinch: the shared font size, through the host (the line under the
/// fingers stays put).
fn magnify<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	let px = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		ev.prevent();
		ev.stop();
		view.clear_wheel();
		view.font.pinch *= f64::from(ev.scale);
		let want = (f64::from(view.font.size) * view.font.pinch).round() as i64;
		let want = want.clamp(i64::from(super::FONT_RANGE.0), i64::from(super::FONT_RANGE.1)) as u16;
		if matches!(ev.phase, stencil_ui::ScrollPhase::Ended | stencil_ui::ScrollPhase::Canceled) {
			view.font.pinch = 1.0;
		}
		if want == view.font.size {
			return;
		}
		view.font.pinch = 1.0;
		// Keep the row under the fingers at the same y after the re-fit.
		if let Some((_, row, _)) = view.hit_at(ui, &doc, ev.x, ev.y) {
			let origin = ui.rect(view.nodes.text);
			let (line, sub) = view.text.map.line_of(row);
			view.font.zoom_anchor = Some((line, sub, ev.y - origin.y));
		}
		want
	};
	app.set_font_size(id, px);
}

/// Press on the rail: a mark goes there ([`CodeView::jump`]), the thumb is
/// held to drag, the bare track pages toward the press.
fn bar_down<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	ev.prevent();
	ev.stop();
	let moved = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		view.clear_wheel();
		view.show_bar(ui);
		match rail::press(ui, view.nodes.bar, ev) {
			Some(Hit::Mark(i)) => view.jump(ui, &doc, i),
			Some(Hit::Track(at)) => {
				let page = f64::from(view.text.size[1]) - view.row_h();
				let dy = if at < view.offset() { -page } else { page };
				view.scroll_px(ui, &doc, 0.0, dy);
				false
			},
			Some(Hit::Thumb) | None => false,
		}
	};
	if moved {
		app.selection_changed(id);
	}
}

/// The pointer over the rail: a held thumb scrolls to where it is dragged
/// (in f64); a free pointer names the mark under it.
fn bar_move<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	ev.stop();
	let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
		return;
	};
	if !rail::held(ui, view.nodes.bar) {
		rail::hover(ui, view.nodes.bar, Some(ev.y));
		return;
	}
	let Some(rail::Drag::Thumb(off)) = rail::drag(ui, view.nodes.bar, ev) else {
		return;
	};
	view.clear_wheel();
	view.set_offset(off);
	view.show_bar(ui);
	view.layout(ui, &doc);
}

/// Release of the rail: a click on a mark under the thumb goes there.
fn bar_up<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	ev.stop();
	let moved = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		view.show_bar(ui);
		rail::release(ui, view.nodes.bar).is_some_and(|i| view.jump(ui, &doc, i))
	};
	if moved {
		app.selection_changed(id);
	}
}

/// Press on the minimap: captures the pointer and scrubs to the clicked line.
fn minimap_down<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	ev.prevent();
	ev.stop();
	let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
		return;
	};
	ui.set_pointer_capture(view.nodes.minimap);
	{
		let mut mm = view.minimap.borrow_mut();
		mm.dragging = true;
		mm.hovered = true;
	}
	view.scrub_minimap(ui, &doc, ev.y);
}

/// Motion over the minimap: drags scrub smoothly; free hover highlights the
/// slider.
fn minimap_move<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	ev.stop();
	let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
		return;
	};
	let dragging = {
		let mut mm = view.minimap.borrow_mut();
		mm.hovered = true;
		mm.dragging
	};
	if dragging {
		view.scrub_minimap(ui, &doc, ev.y);
	} else {
		ui.mark_paint(view.nodes.minimap);
	}
}

/// Release on the minimap: ends the scrub drag.
fn minimap_up<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	ev.stop();
	let Some(CodeMut { ui, view, .. }) = app.code(id, slot) else {
		return;
	};
	view.minimap.borrow_mut().dragging = false;
	ui.release_pointer_capture();
	ui.mark_paint(view.nodes.minimap);
}

#[cfg(test)]
mod tests {
	use stencil_textbuf::Builder;

	use super::*;

	fn rope(s: &str) -> stencil_textbuf::Rope {
		let mut b = Builder::new();
		b.push(s);
		b.finish()
	}

	#[test]
	fn links_and_paths_under_the_pointer() {
		let text = rope("see https://stencil.so/docs, or src/lib.rs:12:4 and (x.py)\nplain words\n");
		// The range is the target's own text (a peek anchors on it): the
		// comma and the brackets around it stay out.
		assert_eq!(
			link_at(&text, 8),
			Some((4..27, OpenTarget::Url("https://stencil.so/docs".into())))
		);
		assert_eq!(
			link_at(&text, 34),
			Some((32..47, OpenTarget::Path {
				path:     "src/lib.rs".into(),
				line:     Some(12),
				col:      Some(4),
				fragment: None,
			}))
		);
		assert_eq!(
			link_at(&text, 55),
			Some((53..57, OpenTarget::Path {
				path:     "x.py".into(),
				line:     None,
				col:      None,
				fragment: None,
			}))
		);
		assert_eq!(link_at(&text, 62), None);
	}

	#[test]
	fn links_after_multibyte_whitespace() {
		let path = |path: &str| OpenTarget::Path {
			path:     path.into(),
			line:     None,
			col:      None,
			fragment: None,
		};
		// U+00A0 (2 bytes) and U+3000 (3 bytes) are whitespace: the word
		// starts after the whole char, not one byte into it.
		let text = rope("ab\u{a0}cd.rs\n");
		assert_eq!(link_at(&text, 5), Some((4..9, path("cd.rs"))));
		let text = rope("见\u{3000}src/main.rs\n");
		assert_eq!(link_at(&text, 8), Some((6..17, path("src/main.rs"))));
		let text = rope("x\u{3000}\u{a0}\n");
		assert_eq!(link_at(&text, 4), None);
	}
}
