//! The view's host-facing accessors and settings: elements, selections,
//! focus, the caret style, font, line height, cell width, line numbers,
//! touch, wrap, tab stops and an inline view's range.

use std::{ops::Range, rc::Rc};

use stencil_kit::{caret::CursorStyle, cell::CellAdjust};
use stencil_textbuf::Selections;
use stencil_ui::{NodeId, Ui};

use crate::{Anchor, CodeHost, CodeView, Document, FONT_RANGE, Layout, WrapMode, paint};

impl CodeView {
	/// The root element (focus, measurement).
	pub const fn root(&self) -> NodeId {
		self.nodes.root
	}

	/// The painted text element (its painter draws rows, gutter and carets).
	pub const fn text_node(&self) -> NodeId {
		self.nodes.text
	}

	/// Another painter over the view's rows (a live mirror or thumbnail:
	/// it shares the rows and their placed glyphs, so it costs one more
	/// paint of rows already laid out).
	pub fn painted(&self) -> paint::TextPainted {
		paint::TextPainted(Rc::clone(&self.rows.frame))
	}

	/// The host's block id and slot.
	pub const fn key(&self) -> (u64, u32) {
		(self.id, self.slot)
	}

	/// The selections.
	pub const fn selections(&self) -> &Selections {
		&self.sels
	}

	/// The scroll anchor.
	pub const fn anchor(&self) -> Anchor {
		self.scroll.anchor
	}

	/// Whether soft wrap is on.
	pub const fn wraps(&self) -> bool {
		self.text.wrap.wraps()
	}

	/// Where soft wrap breaks lines.
	pub const fn wrap_mode(&self) -> WrapMode {
		self.text.wrap
	}

	/// The font size (px).
	pub const fn font(&self) -> u16 {
		self.font.size
	}

	/// Whether the view has keyboard focus.
	pub fn focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.focused() == Some(self.nodes.root)
	}

	/// Makes typing replace the grapheme after each caret, never a line
	/// break (overwrite mode), or insert (the default).
	pub const fn set_overwrite(&mut self, on: bool) {
		self.carets.overwrite = on;
	}

	/// Whether typing overwrites ([`Self::set_overwrite`]).
	pub const fn overwrite(&self) -> bool {
		self.carets.overwrite
	}

	/// Gives the view keyboard focus.
	pub fn focus<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if ui.focused() != Some(self.nodes.root) {
			ui.focus(self.nodes.root);
		}
		self.carets.epoch = ui.now;
	}

	/// Sets the host's caret style: its shape, blink, glide and the trails
	/// and pulses the primary caret leaves (focused).
	pub fn set_cursor<A: 'static>(&mut self, ui: &mut Ui<A>, style: CursorStyle) {
		if style != self.carets.cursor {
			self.carets.cursor = style;
			self.rows.frame.borrow_mut().shape = self.effective_cursor_shape();
			ui.mark_paint(self.nodes.text);
			// The next tick re-blinks and re-places the caret.
			let now = ui.now;
			ui.wake_at(now);
		}
	}

	/// Sets the font size (the shared terminal size); the cell is
	/// re-measured on the next tick.
	pub fn set_font<A: 'static>(&mut self, ui: &mut Ui<A>, px: u16) {
		let px = px.clamp(FONT_RANGE.0, FONT_RANGE.1);
		if px != self.font.size {
			self.font.size = px;
			self.font.metrics = None;
			self.rows.stale = true;
			ui.mark_paint(self.nodes.text);
		}
	}

	/// Sets the row height as a multiple of the font size (1.42 for code,
	/// 1.55 for Markdown source).
	pub fn set_line_height<A: 'static>(&mut self, ui: &mut Ui<A>, factor: f32) {
		if (factor - self.font.line_height).abs() > f32::EPSILON {
			self.font.line_height = factor;
			self.font.metrics = None;
			self.rows.stale = true;
			ui.mark_paint(self.nodes.text);
		}
	}

	/// Sets how much wider or narrower than the face's advance the cells
	/// are (the host terminal's Cell width, so code and terminals share a
	/// grid); the cell is re-measured on the next tick.
	pub fn set_cell_width<A: 'static>(&mut self, ui: &mut Ui<A>, adjust: CellAdjust) {
		if adjust != self.font.cell_width {
			self.font.cell_width = adjust;
			self.font.metrics = None;
			self.rows.stale = true;
			ui.mark_paint(self.nodes.text);
		}
	}

	/// Turns line numbers on or off.
	pub fn set_line_numbers<A: 'static>(&mut self, ui: &mut Ui<A>, on: bool) {
		if on != self.text.numbers {
			self.text.numbers = on;
			self.rows.stale = true;
			ui.mark_paint(self.nodes.text);
		}
	}

	/// Turns Sticky Scroll enclosing scope headers on or off.
	pub fn set_sticky_scroll<A: 'static>(&mut self, ui: &mut Ui<A>, on: bool) {
		if on != self.text.sticky_scroll {
			self.text.sticky_scroll = on;
			self.rows.stale = true;
			ui.mark_paint(self.nodes.text);
		}
	}

	/// Whether Sticky Scroll is enabled.
	pub const fn sticky_scroll(&self) -> bool {
		self.text.sticky_scroll
	}

	/// Numbers the first line shown `n` and the rest on from it (a hunk's
	/// first line in its file); `None`: document line `k` is `k + 1`.
	pub fn set_first_number<A: 'static>(&mut self, ui: &mut Ui<A>, n: Option<usize>) {
		if n != self.text.first_number {
			self.text.first_number = n;
			self.rows.stale = true;
			ui.mark_paint(self.nodes.text);
		}
	}

	/// What the painter adds to `line + 1` for a line's number.
	pub(crate) fn number_offset(&self) -> isize {
		self
			.text
			.first_number
			.map_or_default(|n| n as isize - 1 - self.text.map.lines().start as isize)
	}

	/// Wraps `key: value` lines with their continuation rows under the
	/// value (front matter, properties) instead of the line's indent.
	pub fn set_hang<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, hang: bool) {
		if self.text.map.set_hang(hang) {
			self.rewrap();
			self.layout(ui, doc);
		}
	}

	/// Whether a finger drives the view (a phone's shell): the root carries
	/// `.touch`.
	pub fn set_touch<A: CodeHost>(&mut self, ui: &mut Ui<A>, on: bool) {
		if self.input.touch != on {
			self.input.touch = on;
			ui.toggle_class(self.nodes.root, "touch", on);
			ui.toggle_class(self.nodes.root, "typing", on && self.carets.focused);
			if on && self.layout == Layout::Block {
				self.mount_strip(ui);
			} else {
				self.unmount_strip(ui);
				if self.input.hunk_bar.is_some() {
					self.close_hunk_bar(ui);
					self.sync_phantoms(false);
				}
			}
		}
	}

	/// Whether a finger drives the view ([`Self::set_touch`]).
	pub const fn touch(&self) -> bool {
		self.input.touch
	}

	/// Sets where soft wrap breaks lines ([`WrapMode::Never`]: off; off past
	/// the wrap tier too); the anchor line stays at the top.
	pub fn set_wrap<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, mode: WrapMode) {
		if mode != self.text.wrap {
			tracing::debug!(?mode, "soft wrap mode");
		}
		self.text.wrap = mode;
		if self.apply_wrap(doc) {
			self.layout(ui, doc);
		}
	}

	/// The number of display columns between tab stops.
	pub const fn tab_width(&self) -> u32 {
		self.text.map.tab()
	}

	/// Puts tab stops every `cells` cells (a host's tab size setting).
	pub fn set_tab_width<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, cells: u32) {
		if self.text.map.set_tab(cells) {
			self.rewrap();
			self.layout(ui, doc);
		}
	}

	/// The wrap width for the current box, or `None` when not wrapping.
	fn wrap_width(&self, doc: &Document) -> Option<u32> {
		let m = self.font.metrics?;
		(self.text.wrap.wraps() && doc.meta.tier().wrap()).then(|| {
			let text_w = self.text.size[0] - self.gutter_cols(doc) as f32 * m.w - m.w;
			(text_w / m.w).floor().max(8.0) as u32
		})
	}

	/// Applies the wrap setting and width to the map; true when rows
	/// changed.
	pub(crate) fn apply_wrap(&mut self, doc: &Document) -> bool {
		let width = self.wrap_width(doc);
		if !self.text.map.set_wrap(width, self.text.wrap) {
			return false;
		}
		self.rewrap();
		true
	}

	/// Row starts changed (wrap width, hanging): measurements restart and
	/// every shown row is filled again (a kept row would keep its old text).
	fn rewrap(&mut self) {
		self.rail.marks_key = None;
		self.drop_travel();
		for row in &mut self.rows.frame.borrow_mut().rows {
			row.line = usize::MAX;
		}
		self.work.measuring = None;
		self.work.long_rows.clear();
		self.scroll.anchor.sub = 0;
		self.scroll.x = 0.0;
		self.rows.stale = true;
	}

	/// Shows `range` of the document (an inline view's lines: a code
	/// fence's body, starting at a line start); a no-op when unchanged.
	pub fn set_range<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, range: Range<usize>) {
		// The carets map through the edits since the version shown first:
		// clamped unmapped, they could land inside a character the edits
		// moved under them.
		self.follow(doc);
		let first = doc.text.byte_to_line(range.start.min(doc.text.len()));
		let last = doc.text.byte_to_line(range.end.min(doc.text.len()));
		let lines = first..(last + 1).max(first + 1);
		if self.text.map.lines() == lines && self.rows.seen.is_some() {
			return;
		}
		self.clear_wheel();
		self.text.map.reset(lines.clone());
		self.sync_phantoms(true);
		let (start, end) =
			(doc.text.line_to_byte(lines.start), doc.text.line_range(lines.end - 1).end);
		self.clamp_sels(&doc.text, start..end);
		self.restart_tracker(doc);
		self.rows.stale = true;
		self.layout(ui, doc);
	}

	/// Stands the rail beside the text as a column, always shown (a file's
	/// view: its changes and matches in sight), or (`false`) lays it over
	/// the text, fading in while scrolling. The text's box is the view's.
	pub fn set_railed<A: 'static>(&self, ui: &mut Ui<A>, on: bool) {
		ui.toggle_class(self.nodes.root, "railed", on);
	}
}
