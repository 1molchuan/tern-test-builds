//! Selecting all and copying, with the copy feedback: flashes over what was
//! copied and the "Copied" chip.

use super::*;

impl Grid {
	/// Flashes the selected cells and raises the "Copied" chip from the
	/// selection's first row, starting this frame.
	fn flash_copied<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let Some(m) = self.sizing.metrics else {
			return;
		};
		let spans: Vec<(usize, u16, u16)> = ui
			.painted::<Cells>(self.drawn.rows_el)
			.iter()
			.flat_map(|cells| cells.frame.rows.iter().enumerate())
			.filter_map(|(r, row)| {
				let runs = row.runs.as_deref()?;
				let from = runs.iter().filter(|x| x.selected).map(|x| x.col).min()?;
				let to = runs
					.iter()
					.filter(|x| x.selected)
					.map(|x| x.col + x.cols)
					.max()?;
				Some((r, from, to))
			})
			.collect();
		let rects: Vec<gfx::Rect> = spans
			.iter()
			.map(|&(r, from, to)| {
				let top = u16::try_from(r).map_or_default(|r| self.row_top(ui, r));
				gfx::Rect::new(f32::from(from) * m.w, top, f32::from(to - from) * m.w, m.h)
			})
			.collect();
		let top_row = spans.first().is_some_and(|&(first, ..)| first == 0);
		self.show_copied(ui, &rects, top_row);
	}

	/// Flashes the document selection's text inside surface blocks and
	/// raises the "Copied" chip from its first line, starting this frame.
	/// Text selected in a surface overlay (a sheet in the layer) gets both
	/// over the overlays, as a surface's `copy` action does.
	fn flash_selection<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let host = ui.rect(self.flash.flashes);
		let rects: Vec<gfx::Rect> = stencil_ui::input::selection_rects(ui)
			.into_iter()
			.map(|r| r.translate(-host.x, -host.y))
			.filter(|r| r.bottom() > 0.0 && r.y < host.h && r.w > 0.0)
			.collect();
		let top_edge = rects.first().is_some_and(|r| r.y < CHIP_ROOM);
		self.show_copied(ui, &rects, top_edge);
		let layer = self.surfaces.layer;
		let in_layer = ui
			.input()
			.selection()
			.is_some_and(|sel| ui.ancestors(sel.anchor.node).any(|a| a == layer));
		if in_layer {
			for node in [self.flash.chip, self.flash.flashes] {
				ui.add_class(node, "over");
			}
		}
	}

	/// Flashes `rect` (viewport px: the node a surface's `copy` action
	/// copied) and raises the "Copied" chip from it, starting this frame.
	/// Both draw over the surface's overlays (`.over`), since the node may
	/// sit in a sheet; nothing shows when the node is out of sight.
	pub fn flash_copied_at<A: 'static>(&mut self, ui: &mut Ui<A>, rect: gfx::Rect) {
		let pane = ui.rect(self.root);
		let shown = rect.intersect(&pane);
		if shown.is_empty() {
			return;
		}
		let host = ui.rect(self.flash.flashes);
		let local = shown.translate(-host.x, -host.y);
		self.show_copied(ui, &[local], shown.y - pane.y < CHIP_ROOM);
		for node in [self.flash.chip, self.flash.flashes] {
			ui.add_class(node, "over");
		}
	}

	/// Shows the copy feedback over `rects` (grid-local px): a flash per
	/// rectangle and the chip above the first, or below it when `below`
	/// (the selection starts at the top edge), at the grid's level under
	/// the surface's overlays ([`Grid::flash_copied_at`] lifts them).
	fn show_copied<A: 'static>(&mut self, ui: &mut Ui<A>, rects: &[gfx::Rect], below: bool) {
		ui.clear_children(self.flash.flashes);
		let Some(&first) = rects.first() else {
			return;
		};
		let host = self.flash.flashes;
		for r in rects {
			let flash = ui!(ui, host => <div class="tv-flash"/>).root;
			ui.set_style(
				flash,
				InlineStyle::new()
					.with(P::Left, r.x)
					.with(P::Top, r.y)
					.with(P::Width, r.w)
					.with(P::Height, r.h),
			);
		}
		let top = if below {
			first.bottom() + 4.0
		} else {
			first.y - CHIP_ROOM
		};
		ui.set_style(self.flash.chip, InlineStyle::new().with(P::Left, first.x).with(P::Top, top));
		self.flash.copy_odd = !self.flash.copy_odd;
		ui.toggle_class(self.flash.chip, "below", below);
		for node in [self.flash.chip, self.flash.flashes] {
			ui.toggle_class(node, "a", self.flash.copy_odd);
			ui.toggle_class(node, "b", !self.flash.copy_odd);
			ui.add_class(node, "on");
			ui.remove_class(node, "over");
		}
		self.flash.copied = ui.now + COPIED_MS;
	}

	/// Selects everything `term` keeps (Edit › Select All,
	/// [`stencil_term::Screen::select_all`]) and draws it; false when no
	/// line holds text.
	pub fn select_all<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) -> bool {
		let selected = term.screen_mut().select_all();
		self.mouse.mode = SelectionMode::Char;
		self.draw(ui, term);
		selected
	}

	/// Puts `term`'s selection on the clipboard (a surface anchor inside it
	/// contributes the surface's text), flashing it and raising a "Copied"
	/// chip; without one, the text selected inside a surface block. False
	/// when nothing is selected.
	pub fn copy<A: 'static>(&mut self, ui: &mut Ui<A>, term: Option<&Terminal>) -> bool {
		let text = term
			.and_then(|t| t.screen().selection_text())
			.filter(|t| !t.is_empty());
		if let Some(text) = text {
			ui.copy(text);
			self.flash_copied(ui);
			return true;
		}
		// Text selected inside a surface block is the document's selection.
		let text = stencil_ui::input::selection_text(ui);
		if text.is_empty() {
			return false;
		}
		ui.copy(text);
		self.flash_selection(ui);
		true
	}
}
