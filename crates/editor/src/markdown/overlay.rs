//! The caret and selection, painted over the column (`div.mde-over`): no
//! DOM changes per caret move or selection drag, so a keystroke that only
//! moves the caret restyles and lays out nothing. The IME's candidate
//! window follows the caret ([`stencil_ui::Document::set_edit_caret`]).
//!
//! The caret takes the host's caret style ([`MarkdownEditor::set_cursor`]):
//! its shape (a block or underline as wide as the character after it), its
//! blink, and, while the editor has focus and motion is not reduced, a
//! glide to each new place with `stencil_kit::caret`'s trails and pulses
//! drawn under it, all in the column's px.
//!
//! It also paints the git change marks in the column's left margin: a bar
//! beside each added or modified block, a wedge above a block where lines
//! were deleted ([`update_marks`]).
//!
//! Colors come from custom properties (`--mde-caret`, `--mde-sel`,
//! `--mde-sel-blur`, `--ed-git-add`, `--ed-git-mod`, `--ed-git-del`), so
//! themes restyle it with no rebuild.

use std::{cell::RefCell, rc::Rc};

use stencil_kit::caret::{self, CaretShape, CursorStyle};
use stencil_ui::{NodeKind, PaintCx, Painter, TextPos, Ui, VarColor, color::Rgba, gfx};

use super::MarkdownEditor;
use crate::code::git::{self, Kind};

/// A block or underline caret's width as a share of its line's height,
/// where the character after it gives none (a line's end, an image).
const CELL_W: f32 = 0.55;
/// Selection corner radius (px).
const SEL_RADIUS: f32 = 3.0;
/// A change mark's width (px).
const MARK_W: f32 = 3.0;
/// How far left of the text a change mark sits (px).
const MARK_GAP: f32 = 18.0;
/// A deletion wedge's height (px).
const WEDGE_H: f32 = 6.0;

/// What the overlay painter draws, in the column's coordinates.
#[derive(Default)]
pub struct Overlay {
	/// Selection rects.
	pub sel:    Vec<gfx::Rect>,
	/// The caret's cell: x at the caret, as wide as the character after it
	/// (set only for a block or underline), its line's height.
	pub caret:  Option<gfx::Rect>,
	/// The caret's shape (`None`: the editor's bar).
	pub shape:  Option<CaretShape>,
	/// How far the blink has hidden the caret (0 shown, 1 hidden; between
	/// while a smooth blink fades).
	pub blink:  f32,
	/// The caret's box mid-glide, in place of its shaped cell.
	pub glide:  Option<gfx::Rect>,
	/// The caret's trails and pulses this frame.
	pub fx:     Vec<caret::Shape>,
	/// The editor is not focused: the caret shows hollow, the selection
	/// dimmed.
	pub hollow: bool,
	/// Git change marks: a block's rect and what changed in it
	/// ([`Kind::Deleted`]: lines deleted above it).
	pub marks:  Vec<(gfx::Rect, Kind)>,
	/// Colors: caret, selection, unfocused selection, added, modified,
	/// deleted, read from their properties when they change.
	vars:       [VarColor; 6],
	/// The colors as last read ([`VARS`]' order).
	colors:     [Rgba; 6],
}

/// The custom properties of the colors.
const VARS: [&str; 6] =
	["--mde-caret", "--mde-sel", "--mde-sel-blur", "--ed-git-add", "--ed-git-mod", "--ed-git-del"];

/// The overlay's painter.
pub fn painter(overlay: Rc<RefCell<Overlay>>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let mut o = overlay.borrow_mut();
		for (k, name) in VARS.iter().enumerate() {
			if o.vars[k].sync(cx.style, name) {
				let fallback = Rgba::new(0.23, 0.42, 1.0, if k == 0 { 1.0 } else { 0.2 });
				o.colors[k] = o.vars[k].get(fallback);
			}
		}
		let (x0, y0) = (cx.content.x, cx.content.y);
		for (r, kind) in &o.marks {
			let (ink, rect, radii) = match kind {
				Kind::Added => (
					o.colors[3],
					gfx::Rect::new(x0 + r.x, y0 + r.y, MARK_W, r.h),
					gfx::Radii::all(MARK_W * 0.5),
				),
				Kind::Modified => (
					o.colors[4],
					gfx::Rect::new(x0 + r.x, y0 + r.y, MARK_W, r.h),
					gfx::Radii::all(MARK_W * 0.5),
				),
				Kind::Deleted => (
					o.colors[5],
					gfx::Rect::new(x0 + r.x, y0 + r.y - WEDGE_H * 0.5, MARK_W + 2.0, WEDGE_H),
					gfx::Radii::all(WEDGE_H * 0.5),
				),
			};
			cx.scene.fill(rect, radii, &gfx::Paint::Solid(ink));
		}
		let sel = if o.hollow { o.colors[2] } else { o.colors[1] };
		for r in &o.sel {
			cx.scene.fill(
				gfx::Rect::new(x0 + r.x, y0 + r.y, r.w, r.h),
				gfx::Radii::all(SEL_RADIUS),
				&gfx::Paint::Solid(sel),
			);
		}
		if !o.fx.is_empty() {
			caret::draw(cx.scene, &o.fx, o.colors[0], [x0, y0]);
		}
		if let Some(c) = o.caret
			&& o.blink < 1.0
		{
			let rect = o.glide.map_or_else(
				|| crate::cursor::shaped(o.shape, c.translate(x0, y0)),
				|g| g.translate(x0, y0),
			);
			if o.hollow {
				let ink = gfx::Paint::Solid(o.colors[0]);
				// Unfocused: a 1 px outline.
				let one = 1.0 / cx.scale.max(1.0);
				cx.scene
					.fill(gfx::Rect::new(rect.x, rect.y, one, rect.h), gfx::Radii::ZERO, &ink);
				cx.scene.fill(
					gfx::Rect::new(rect.x + rect.w - one, rect.y, one, rect.h),
					gfx::Radii::ZERO,
					&ink,
				);
				cx.scene
					.fill(gfx::Rect::new(rect.x, rect.y, rect.w, one), gfx::Radii::ZERO, &ink);
				cx.scene.fill(
					gfx::Rect::new(rect.x, rect.y + rect.h - one, rect.w, one),
					gfx::Radii::ZERO,
					&ink,
				);
			} else {
				let a = (1.0 - o.blink) * crate::cursor::fill_alpha(o.shape);
				let ink = if a < 1.0 {
					o.colors[0].fade(a)
				} else {
					o.colors[0]
				};
				let radii = crate::cursor::radii(o.shape, rect);
				cx.scene.fill(rect, radii, &gfx::Paint::Solid(ink));
			}
		}
	})
}

/// Recomputes the caret and selection rects (after layout, scroll or a
/// selection change), reports the caret to the IME and repaints.
pub fn update<A: 'static>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	ed.note_summary();
	let col = ui.rect(ed.col);
	let mut sel = std::mem::take(&mut ed.overlay.borrow_mut().sel);
	sel.clear();
	if !ed.sel.is_empty() && ed.picked.is_empty() {
		ed.selection_rects(ui, ed.sel.range(), &mut sel);
	}
	for r in &mut sel {
		r.x -= col.x;
		r.y -= col.y;
	}
	let caret = if ed.picked.is_empty() && (ed.editable || !ed.sel.is_empty()) {
		ed.preedit_caret(ui)
			.or_else(|| ed.caret_rect(ui, ed.sel.head))
	} else {
		None
	};
	if let Some(c) = caret {
		ui.set_edit_caret(ed.root, gfx::Rect::new(c.x, c.y, crate::cursor::THIN, c.h));
	}
	let shape = ed.cursor.shape;
	let caret = caret.filter(|_| ed.editable && ed.sel.is_empty()).map(|c| {
		let w = match shape {
			Some(CaretShape::Block | CaretShape::Soft | CaretShape::Underline) => {
				ed.next_width(ui, c).unwrap_or(c.h * CELL_W)
			},
			_ => 0.0,
		};
		gfx::Rect::new(c.x - col.x, c.y - col.y, w, c.h)
	});
	follow_caret(ed, ui, caret);
	let mut o = ed.overlay.borrow_mut();
	o.sel = sel;
	o.caret = caret;
	drop(o);
	ui.mark_paint(ed.over);
}

/// Feeds the caret's glide and effects its cell `caret` (column px; `None`:
/// no caret shows): a new place it glides to while the editor has focus
/// and motion is not reduced, else (or its head unchanged since the last
/// place: a re-layout) it jumps there. The head is compared when the box
/// changes, which may land a layout after the selection moved.
fn follow_caret<A: 'static>(ed: &mut MarkdownEditor, ui: &mut Ui<A>, caret: Option<gfx::Rect>) {
	let Some(cell) = caret else {
		ed.travel.hide();
		return;
	};
	let to = crate::cursor::shaped(ed.cursor.shape, cell);
	if ed.travel.target() == Some(to) {
		return;
	}
	let style = ed.caret_style(ui);
	let moved = ed.travel_head.replace(ed.sel.head) != Some(ed.sel.head);
	if (style.glide_ms > 0 || style.effects()) && moved {
		let now = ui.now;
		ed.travel.moved(to, now);
		// The glide and effects step on the frames that follow.
		ui.wake_at(now);
	} else {
		ed.travel.jump(to);
	}
}

/// A frame of the caret's glide and of its trails and pulses: hands the
/// painter the box the caret shows at mid-glide and the effects' shapes,
/// repainting while either changes; true while either goes on.
pub fn step_caret<A: 'static>(ed: &mut MarkdownEditor, ui: &mut Ui<A>, now: f64) -> bool {
	let style = ed.caret_style(ui);
	let mut o = ed.overlay.borrow_mut();
	let drew = o.glide.is_some() || !o.fx.is_empty();
	o.glide = None;
	if let (Some(_), Some(to)) = (o.caret, ed.travel.target())
		&& ed.travel.gliding()
	{
		let at = ed.travel.place(to, now, style.glide_ms);
		if at != to {
			o.glide = Some(at);
		}
	}
	let row = o.caret.map_or(0.0, |c| c.h);
	ed.travel.effects(now, style, row, &mut o.fx);
	let draws = o.glide.is_some() || !o.fx.is_empty();
	drop(o);
	if drew || draws {
		ui.mark_paint(ed.over);
	}
	ed.travel.gliding() || draws
}

/// Recomputes the git change marks of the mounted blocks (after layout,
/// or when a diff landed) and repaints: each top-level block and list item
/// whose lines a hunk touches gets a bar (added, or modified when any of
/// its lines changed or lost lines), and one with lines deleted just above
/// it (in the gap before it, or at its first line) a wedge.
pub fn update_marks<A: 'static>(ed: &MarkdownEditor, ui: &mut Ui<A>, text: &stencil_textbuf::Rope) {
	let mut marks = std::mem::take(&mut ed.overlay.borrow_mut().marks);
	let had = !marks.is_empty();
	marks.clear();
	let hunks = ed.git.hunks();
	if !hunks.is_empty() {
		let col = ui.rect(ed.col);
		let mark_gap = MARK_GAP * ui.current_zoom(ed.col);
		let mut gap = 0;
		let end = ed.mounted.end.min(ed.chunks.list.len());
		for c in &ed.chunks.list[ed.mounted.start.min(end)..end] {
			let Some(dom) = ed.doms.get(&c.key) else {
				continue;
			};
			let x = ui.rect(dom.section).x - col.x - mark_gap;
			for &(el, b) in &dom.blocks {
				let span = &dom.map.blocks[b as usize];
				let unit = span.parent == stencil_markdown::BlockSpan::ROOT
					|| matches!(span.kind, stencil_markdown::BlockKind::ListItem { .. });
				if !unit || matches!(span.kind, stencil_markdown::BlockKind::List { .. }) {
					continue;
				}
				let start = (c.start + span.span.start as usize).min(text.len());
				let stop = (c.start + span.span.end as usize).min(text.len());
				let first = text.byte_to_line(start);
				let last = text.byte_to_line(stop.saturating_sub(1).max(start));
				let kind = block_change(hunks, gap.min(first), first, last);
				gap = gap.max(last + 1);
				if let Some(kind) = kind {
					let r = ui.rect(el);
					marks.push((gfx::Rect::new(x, r.y - col.y, 0.0, r.h), kind));
				}
			}
		}
	}
	let changed = had || !marks.is_empty();
	ed.overlay.borrow_mut().marks = marks;
	if changed {
		ui.mark_paint(ed.over);
	}
}

/// What changed in the block of lines `first..=last` (`gap..first`: the
/// blank lines before it): [`Kind::Modified`] when any line changed or
/// lost lines inside it, [`Kind::Added`] when all its changed lines are
/// new, [`Kind::Deleted`] when lines were deleted just above it only.
fn block_change(hunks: &[git::Hunk], gap: usize, first: usize, last: usize) -> Option<Kind> {
	let lo = hunks.partition_point(|h| h.new.end.max(h.new.start + 1) <= gap);
	let (mut added, mut modified, mut deleted) = (false, false, false);
	for h in hunks[lo..].iter().take_while(|h| h.new.start <= last) {
		match h.kind {
			Kind::Deleted if h.new.start <= first => deleted = true,
			Kind::Deleted => modified = true,
			Kind::Added if h.new.end > first => added = true,
			Kind::Modified if h.new.end > first => modified = true,
			Kind::Added | Kind::Modified => {},
		}
	}
	if modified || (added && deleted) {
		Some(Kind::Modified)
	} else if added {
		Some(Kind::Added)
	} else {
		deleted.then_some(Kind::Deleted)
	}
}

/// Shows the IME composition inline at the caret: the caret's text node is
/// split and the marked text sits between its halves, underlined, until the
/// composition ends (the chunk is then rebuilt from the document).
pub fn show_preedit<A: 'static>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	let Some(text) = ed.preedit.as_ref().map(|p| p.text.clone()) else {
		return;
	};
	if let Some(span) = ed.preedit_el
		&& ui.contains(span)
	{
		ui.set_text(span, &text);
		update(ed, ui);
		return;
	}
	let Some((node, offset)) = ed.caret_text(ui) else {
		return;
	};
	let Some(parent) = ui.parent(node) else {
		return;
	};
	let whole = ui.text_content(node);
	let offset = offset.min(whole.len());
	let (head, tail) = whole.split_at(offset);
	ui.set_text(node, head);
	let span = ui.create(stencil_ui::Tag::Span);
	ui.add_class(span, "mde-preedit");
	ui.append_text(span, &text);
	let after = {
		let kids = ui.children(parent);
		kids
			.iter()
			.position(|&n| n == node)
			.and_then(|k| kids.get(k + 1).copied())
	};
	ui.insert_before(parent, span, after);
	if !tail.is_empty() {
		let rest = ui.create_text(tail);
		let after = {
			let kids = ui.children(parent);
			kids
				.iter()
				.position(|&n| n == span)
				.and_then(|k| kids.get(k + 1).copied())
		};
		ui.insert_before(parent, rest, after);
	}
	ed.preedit_el = Some(span);
	ed.preedit_chunk = Some(ed.sel.head);
	update(ed, ui);
}

/// Ends the composition display: the chunk that showed it rebuilds.
pub fn hide_preedit<A: 'static>(ed: &mut MarkdownEditor, ui: &Ui<A>) {
	ed.preedit_el = None;
	if let Some(at) = ed.preedit_chunk.take() {
		ed.restale(at);
	}
	ed.dirty = true;
	let _ = ui;
}

impl MarkdownEditor {
	/// The caret's rect while composing: after the marked text.
	fn preedit_caret<A: 'static>(&self, ui: &mut Ui<A>) -> Option<gfx::Rect> {
		let span = self.preedit_el.filter(|&s| ui.contains(s))?;
		let r = ui.rect(span);
		Some(gfx::Rect::new(r.x + r.w, r.y, 0.0, r.h))
	}

	/// The width of the character after the caret at `caret` (viewport px),
	/// when text draws one on the caret's line (not while composing).
	fn next_width<A: 'static>(&self, ui: &Ui<A>, caret: gfx::Rect) -> Option<f32> {
		if self.preedit_el.is_some() {
			return None;
		}
		let (node, offset) = self.caret_text(ui)?;
		let NodeKind::Text(text) = &ui.node(node).kind else {
			return None;
		};
		let ch = text.get(offset..)?.chars().next().filter(|&c| c != '\n')?;
		let next = ui.caret_rect(TextPos::new(node, offset + ch.len_utf8()))?;
		let w = next.x - caret.x;
		((next.y - caret.y).abs() < 0.5 && w > 0.0).then_some(w)
	}

	/// The caret style as it applies now: still (no glide or effects)
	/// unless the editor has focus and motion is not reduced.
	fn caret_style<A: 'static>(&self, ui: &Ui<A>) -> CursorStyle {
		if ui.focused() == Some(self.root) && !ui.reduced_motion {
			self.cursor
		} else {
			self.cursor.still()
		}
	}
}
