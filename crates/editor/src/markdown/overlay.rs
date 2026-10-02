//! The caret and selection, painted over the column (`div.mde-over`): no
//! DOM changes per caret move or selection drag, so a keystroke that only
//! moves the caret restyles and lays out nothing. The IME's candidate
//! window follows the caret ([`stencil_ui::Document::set_edit_caret`]).
//!
//! It also paints the git change marks in the column's left margin: a bar
//! beside each added or modified block, a wedge above a block where lines
//! were deleted ([`update_marks`]).
//!
//! Colors come from custom properties (`--mde-caret`, `--mde-sel`,
//! `--mde-sel-blur`, `--ed-git-add`, `--ed-git-mod`, `--ed-git-del`), so
//! themes restyle it with no rebuild.

use std::{cell::RefCell, rc::Rc};

use stencil_ui::{
	PaintCx, Painter, Ui,
	color::Rgba,
	css::{self, Property, Value},
	gfx,
};

use super::MarkdownEditor;
use crate::code::git::{self, Kind};

/// The caret's width (px).
const CARET_W: f32 = 2.0;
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
	pub sel:       Vec<gfx::Rect>,
	/// The caret.
	pub caret:     Option<gfx::Rect>,
	/// The blink's off phase.
	pub blink_off: bool,
	/// The editor is not focused: the caret shows hollow, the selection
	/// dimmed.
	pub hollow:    bool,
	/// Git change marks: a block's rect and what changed in it
	/// ([`Kind::Deleted`]: lines deleted above it).
	pub marks:     Vec<(gfx::Rect, Kind)>,
	/// Colors: caret, selection, unfocused selection, added, modified,
	/// deleted, and the raw texts they were parsed from.
	colors:        [(Option<Box<str>>, Rgba); 6],
}

/// The custom properties of the colors.
const VARS: [&str; 6] =
	["--mde-caret", "--mde-sel", "--mde-sel-blur", "--ed-git-add", "--ed-git-mod", "--ed-git-del"];

/// A custom property's text as a color.
fn parse(raw: &str) -> Option<Rgba> {
	match css::parse_value(Property::Color, raw.trim()).ok()? {
		Value::Color(c) => Some(c),
		_ => None,
	}
}

/// The overlay's painter.
pub fn painter(overlay: Rc<RefCell<Overlay>>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let mut o = overlay.borrow_mut();
		for (k, name) in VARS.iter().enumerate() {
			let now = cx.style.var(name);
			if o.colors[k].0.as_deref() != now {
				let c = now
					.and_then(parse)
					.unwrap_or_else(|| Rgba::new(0.23, 0.42, 1.0, if k == 0 { 1.0 } else { 0.2 }));
				o.colors[k] = (now.map(Box::from), c);
			}
		}
		let (x0, y0) = (cx.content.x, cx.content.y);
		for (r, kind) in &o.marks {
			let (ink, rect, radii) = match kind {
				Kind::Added => (
					o.colors[3].1,
					gfx::Rect::new(x0 + r.x, y0 + r.y, MARK_W, r.h),
					gfx::Radii::all(MARK_W * 0.5),
				),
				Kind::Modified => (
					o.colors[4].1,
					gfx::Rect::new(x0 + r.x, y0 + r.y, MARK_W, r.h),
					gfx::Radii::all(MARK_W * 0.5),
				),
				Kind::Deleted => (
					o.colors[5].1,
					gfx::Rect::new(x0 + r.x, y0 + r.y - WEDGE_H * 0.5, MARK_W + 2.0, WEDGE_H),
					gfx::Radii::all(WEDGE_H * 0.5),
				),
			};
			cx.scene.fill(rect, radii, &gfx::Paint::Solid(ink));
		}
		let sel = if o.hollow {
			o.colors[2].1
		} else {
			o.colors[1].1
		};
		for r in &o.sel {
			cx.scene.fill(
				gfx::Rect::new(x0 + r.x, y0 + r.y, r.w, r.h),
				gfx::Radii::all(SEL_RADIUS),
				&gfx::Paint::Solid(sel),
			);
		}
		if let Some(c) = o.caret
			&& !o.blink_off
		{
			let rect = gfx::Rect::new(x0 + c.x - CARET_W / 2.0, y0 + c.y, CARET_W, c.h);
			let ink = gfx::Paint::Solid(o.colors[0].1);
			if o.hollow {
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
				cx.scene.fill(rect, gfx::Radii::all(1.0), &ink);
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
		ui.set_edit_caret(ed.root, gfx::Rect::new(c.x, c.y, CARET_W, c.h));
	}
	let caret = caret
		.filter(|_| ed.editable && ed.sel.is_empty())
		.map(|c| gfx::Rect::new(c.x - col.x, c.y - col.y, 0.0, c.h));
	let mut o = ed.overlay.borrow_mut();
	o.sel = sel;
	o.caret = caret;
	drop(o);
	ui.mark_paint(ed.over);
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
}
