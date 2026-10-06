//! Terminal output kinds (`docs/sdk/src/elements/text.md`): `ansi` and the
//! `rows` migration fallback, both drawn by a [`Mini`] terminal.
//!
//! - `ansi`: raw program output (SGR, OSC 8, `\r`, `\b`) parsed by a
//!   `stencil-term` screen that wraps at the block's width and reflows when it
//!   changes (the `cols` prop caps the width). Text that only grew (a `text
//!   append`) feeds just its tail; any other change starts over. Bare `\n`
//!   moves to the next line's start, as a pty's `onlcr` would.
//!   `preview:{lines:N}` clamps the block to N lines under a fade (the last N
//!   when `follow`, else the first N) with an "N more lines" button that
//!   expands it locally. With its own max height (`max.h`) the block scrolls,
//!   and `follow` keeps the tail in view until the user scrolls away from it.
//!   ⌘-click on an OSC 8 link opens it.
//! - `rows`: pre-rendered rows at exactly `cols` columns (no rewrap), every
//!   line shown, with a dim `fallback` marker for debugging.
//!
//! Either way the block is as tall as its output, but only the lines inside
//! the host viewport (plus an overscan) are extracted and painted; [`fit`]
//! re-picks the window when the viewport, the width or the output moves.
//!
//! DOM: `div.sf-ansi|sf-rows > [span.sf-rows-mark (rows)] +
//! div.sf-term-clip(.clamped.fade-top|fade-bottom) > div.tv-mini (the mini
//! terminal) + button.sf-ansi-more (ansi)`.

use std::borrow::Cow;

use stencil_icons::Icon;
use stencil_term::{Kind, Node};
use stencil_termview::mini::Mini;
use stencil_ui::{
	EventKind, HasUi, NodeId, Tag, Ui,
	css::{Length, Property as P},
};

use crate::{
	kinds::chips,
	props::Props,
	view::{self, Cx, FitWhen, Mounted, Output, Pass, State},
};

/// Lines painted above and below the visible part.
const OVERSCAN: usize = 24;
/// How close (px) to the bottom a scrolled block still counts as following.
const PIN_SLACK: f32 = 2.0;

/// A drawn `ansi` or `rows` block.
#[derive(Default)]
struct Term {
	/// The mini terminal.
	mini:     Option<Mini>,
	/// `.sf-term-clip`: clamps the mini terminal to the preview.
	clip:     Option<NodeId>,
	/// "N more lines" (ansi).
	more:     Option<NodeId>,
	/// The `fallback` marker (rows).
	mark:     Option<NodeId>,
	/// The text fed so far (ansi text, or rows lines joined).
	fed:      String,
	/// `preview` lines.
	preview:  Option<usize>,
	/// `follow`: keep the tail in view.
	follow:   bool,
	/// Columns: the most (`ansi` `cols` hint) or exactly (`rows`).
	cols:     Option<u16>,
	/// Whether the user expanded a clamped preview.
	expanded: bool,
	/// Whether the user scrolled away from the tail of a following block.
	unpinned: bool,
	/// The "N more lines" label drawn (hidden lines, or 0 for "Show less").
	more_at:  Option<usize>,
	/// The line count the `rows` marker names.
	marked:   usize,
	/// Clip height, full height and tail offset last written by the fit.
	geometry: Option<[f32; 3]>,
}

/// Builds or patches an `ansi` or `rows` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let rows = node.kind() == Kind::Rows;
	if pass.first {
		build(cx, node.id(), m, rows);
	}
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let (font, (w, h)) = (font_px(cx.env.font), cx.env.cell);
	let el = m.el;
	let t = m.state::<Term>();
	let Some(mini) = t.mini.as_mut() else { return };
	mini.set_cell(cx.ui, font, w, h);
	// The grid is the terminal's, in window px: it undoes the region's zoom.
	cx.ui.style(mini.root()).set(P::Zoom, cx.st.zoom.recip());
	if rows {
		let lines: Vec<&str> = p.arr("lines").iter().filter_map(|v| v.as_str()).collect();
		let cols = p
			.count("cols")
			.map_or(80, |c| u16::try_from(c.max(1)).unwrap_or(u16::MAX));
		mini.set_cols(cols);
		t.cols = Some(cols);
		refeed(mini, &mut t.fed, &lines.join("\r\n"), false);
		if let Some(mark) = t.mark
			&& t.marked != lines.len()
		{
			t.marked = lines.len();
			cx.ui
				.set_attr(mark, "title", format!("Fallback rows ({})", lines.len()));
			cx.ui
				.set_attr(mark, "aria-label", format!("Fallback rows ({})", lines.len()));
		}
	} else {
		refeed(mini, &mut t.fed, node.text(), true);
		t.cols = p
			.count("cols")
			.map(|c| u16::try_from(c.max(1)).unwrap_or(u16::MAX));
		t.follow = p.flag("follow");
		let preview = p
			.obj("preview")
			.and_then(|v| v.count("lines"))
			.filter(|&n| n > 0);
		if preview != t.preview {
			t.preview = preview;
			t.expanded = false;
		}
		let scrolls = p.obj("max").is_some_and(|max| max.get("h").is_some());
		cx.ui.toggle_class(el, "scroll", scrolls);
	}
}

/// Mounts the clip, the mini terminal and the affordances, and hooks the
/// pointer.
fn build<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, m: &mut Mounted, rows: bool) {
	let el = m.el;
	let ui = &mut *cx.ui;
	let mut t = Term::default();
	if rows {
		let mark = ui.create(Tag::Span);
		ui.add_class(mark, "sf-rows-mark");
		ui.append_text(mark, "fallback");
		ui.append(el, mark);
		t.mark = Some(mark);
	}
	let clip = ui.create(Tag::Div);
	ui.add_class(clip, "sf-term-clip");
	ui.append(el, clip);
	t.mini = Some(Mini::mount(ui, clip));
	t.clip = Some(clip);
	if !rows {
		let more = ui.create(Tag::Button);
		ui.add_class(more, "sf-ansi-more");
		ui.add_class(more, "sf-hidden");
		ui.append(el, more);
		t.more = Some(more);
		let key = id.to_owned();
		cx.on(more, EventKind::Click, move |st: &mut State, _ui, ev| {
			ev.stop();
			let Some(m) = st.nodes.get_mut(&key) else {
				return;
			};
			let t = m.state::<Term>();
			t.expanded = !t.expanded;
			st.refit.push(key.clone());
			st.dirty = true;
		});
		// The user scrolling a following block away from its tail stops
		// following; scrolling back to the bottom resumes. Any scroll
		// re-picks the painted window.
		let key = id.to_owned();
		cx.on(el, EventKind::Scroll, move |st: &mut State, ui, _ev| {
			let Some(m) = st.nodes.get_mut(&key) else {
				return;
			};
			let t = m.state::<Term>();
			let (top, [_, client], [_, total]) =
				(ui.node(el).scroll[1], ui.client_size(el), ui.scroll_size(el));
			t.unpinned = top + client < total - PIN_SLACK;
			st.refit.push(key.clone());
			st.dirty = true;
		});
	}
	let key = id.to_owned();
	cx.on(el, EventKind::Click, move |st: &mut State, ui, ev| {
		if !st.link_mods(ev.mods) || view::click_selected(ui) {
			return;
		}
		let Some(m) = st.nodes.get_mut(&key) else {
			return;
		};
		let Some(mini) = m.state::<Term>().mini.as_mut() else {
			return;
		};
		let r = ui.rect(mini.root());
		if let Some(url) = mini.link_at(ev.x - r.x, ev.y - r.y) {
			ev.stop();
			st.out.push(Output::Open { target: url, mods: ev.mods });
		}
	});
	m.state = Some(Box::new(t));
	m.fit = Some(FitWhen { resize: true, scroll: true, ..FitWhen::default() });
}

/// Brings `mini` from the text in `fed` to `text`: only the tail when the
/// text grew, else from scratch. `onlcr` turns bare `\n` into `\r\n`.
fn refeed(mini: &mut Mini, fed: &mut String, text: &str, onlcr: bool) {
	fn convert(s: &str, onlcr: bool) -> Cow<'_, [u8]> {
		if onlcr {
			crlf(s)
		} else {
			Cow::Borrowed(s.as_bytes())
		}
	}
	if let Some(tail) = text.strip_prefix(fed.as_str()) {
		if !tail.is_empty() {
			mini.feed(&convert(tail, onlcr));
			fed.push_str(tail);
		}
		return;
	}
	mini.clear();
	mini.feed(&convert(text, onlcr));
	text.clone_into(fed);
}

/// `text` with every `\n` preceded by `\r` (a pty's `onlcr`), borrowed when
/// it has none. A `\r\n` becomes `\r\r\n`, which draws the same.
pub fn crlf(text: &str) -> Cow<'_, [u8]> {
	if !text.contains('\n') {
		return Cow::Borrowed(text.as_bytes());
	}
	let mut out = Vec::with_capacity(text.len() + text.len() / 16);
	for &b in text.as_bytes() {
		if b == b'\n' {
			out.push(b'\r');
		}
		out.push(b);
	}
	Cow::Owned(out)
}

/// The terminal's font size as the whole pixels the grid painter takes.
const fn font_px(font: f32) -> u16 {
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to 1..=512"
	)]
	let px = font.round().clamp(1.0, 512.0) as u16;
	px
}

/// Fits columns and preview height; [`settle`] paints the resulting viewport.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let rows = m.kind == Kind::Rows;
	let opened = cx.opened(node);
	let t = m.state::<Term>();
	let (Some(mini), Some(clip)) = (t.mini.as_mut(), t.clip) else {
		return;
	};
	if !rows {
		let width = cx.ui.box_size(clip)[0];
		if let Some(fits) = mini.cols_for(width) {
			mini.set_cols(t.cols.map_or(fits, |cap| fits.min(cap)));
		}
	}
	let (lines, h) = (mini.lines(), mini.line_height());
	if h <= 0.0 {
		return;
	}
	// The preview: which lines show and whether the note offers more.
	// Inside a disclosure the user opened, the preview gives way: a preview
	// applies while folded.
	let clamp = t.preview.filter(|&n| lines > n && !opened);
	let (offset, shown) = match clamp {
		Some(n) if !t.expanded => (if t.follow { lines - n } else { 0 }, n),
		_ => (0, lines),
	};
	let clamped = shown < lines;
	let root = mini.root();
	cx.ui.toggle_class(clip, "clamped", clamped);
	cx.ui.toggle_class(clip, "fade-top", clamped && t.follow);
	cx.ui
		.toggle_class(clip, "fade-bottom", clamped && !t.follow);
	#[expect(clippy::cast_precision_loss, reason = "line counts far below 2^24")]
	let (total_h, shown_h, offset_h) = (lines as f32 * h, shown as f32 * h, offset as f32 * h);
	let geometry = [cx.st.css(shown_h), total_h, 0.0 - offset_h];
	// Scrolling still repicks the painted window below, but does not rewrite
	// the same geometry (or parse three inline declarations) on every fit.
	if t.geometry != Some(geometry) {
		cx.ui.style(clip).var("--sf-clip", Length::Px(geometry[0]));
		cx.ui
			.style(root)
			.set(P::Height, geometry[1])
			.set(P::MarginTop, geometry[2]);
		t.geometry = Some(geometry);
	}
	if let Some(more) = t.more {
		let note = clamp.map(|n| if t.expanded { 0 } else { lines - n });
		if note != t.more_at {
			t.more_at = note;
			more_note(cx.ui, more, note);
		}
	}
}

/// Paints the output window after all sibling blocks applied their geometry.
pub fn settle<A: HasUi>(cx: &mut Cx<'_, A>, m: &mut Mounted) {
	let el = m.el;
	let t = m.state::<Term>();
	let (Some(mini), Some(clip)) = (t.mini.as_mut(), t.clip) else {
		return;
	};
	let (lines, h) = (mini.lines(), mini.line_height());
	if h <= 0.0 {
		return;
	}
	let root = mini.root();
	if t.follow && !t.unpinned && cx.ui.has_class(el, "scroll") {
		let (client, total) = (cx.ui.client_size(el)[1], cx.ui.scroll_size(el)[1]);
		cx.ui.set_scroll(el, 0.0, (total - client).max(0.0));
	}
	// Intersect in the block's untransformed border-box space: ancestor
	// scale must not change which terminal rows are mounted.
	let root_y = cx.ui.scrolled_offset_in(root, el)[1];
	let clip_y = cx.ui.scrolled_offset_in(clip, el)[1];
	let mut lo = root_y.max(clip_y).max(0.0);
	let mut hi = (root_y + cx.ui.box_size(root)[1])
		.min(clip_y + cx.ui.box_size(clip)[1])
		.min(cx.ui.box_size(el)[1]);
	if let Some((top, bottom)) = cx.visible_part(el) {
		lo = lo.max(top);
		hi = hi.min(bottom);
	}
	let (first, count) = window(lo - root_y, hi - root_y, h, lines, OVERSCAN);
	mini.show(cx.ui, first, count, lines);
}

/// Draws the "N more lines" button: `Some(0)` offers to collapse again,
/// `None` hides it.
fn more_note<A: 'static>(ui: &mut Ui<A>, more: NodeId, note: Option<usize>) {
	ui.clear_children(more);
	let Some(hidden) = note else {
		ui.add_class(more, "sf-hidden");
		return;
	};
	ui.remove_class(more, "sf-hidden");
	let (label, title) = match hidden {
		0 => ("Show less".to_owned(), "Collapse the output"),
		1 => ("1 more line".to_owned(), "Show all output"),
		n => (format!("{n} more lines"), "Show all output"),
	};
	ui.append_text(more, &label);
	let chev = chips::append_icon(ui, more, Icon::Chev);
	ui.toggle_class(more, "open", hidden == 0);
	ui.add_class(chev, "chev");
	ui.set_attr(more, "title", title);
	ui.set_attr(more, "aria-expanded", if hidden == 0 { "true" } else { "false" });
}

/// The `(first, count)` lines to paint for visible px `lo..hi`.
///
/// The output has `lines` lines of `line` px; the window is widened by
/// `overscan` lines each way and clamped to the output (nothing when it is not
/// visible at all).
pub fn window(lo: f32, hi: f32, line: f32, lines: usize, overscan: usize) -> (usize, usize) {
	if line <= 0.0 || hi <= lo || hi <= 0.0 {
		return (0, 0);
	}
	// `as` saturates: huge offsets land on `usize::MAX`, then clamp.
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "non-negative, saturating"
	)]
	let at = |lines: f32| lines.max(0.0) as usize;
	let first = at((lo / line).floor()).saturating_sub(overscan).min(lines);
	let end = at((hi / line).ceil()).saturating_add(overscan).min(lines);
	(first, end.saturating_sub(first))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn crlf_adds_a_carriage_return_before_every_line_feed() {
		assert_eq!(&*crlf("a\nb\r\nc"), b"a\r\nb\r\r\nc");
		assert!(matches!(crlf("no newline"), Cow::Borrowed(_)));
	}

	#[test]
	fn window_covers_the_visible_lines_plus_overscan() {
		// Lines 10..20 visible (px 170..340 at 17px), 2 lines each way.
		assert_eq!(window(170.0, 340.0, 17.0, 100, 2), (8, 14));
		// A partly visible line counts.
		assert_eq!(window(175.0, 341.0, 17.0, 100, 0), (10, 11));
	}

	#[test]
	fn window_clamps_to_the_output_and_is_empty_when_hidden() {
		assert_eq!(window(-50.0, 1000.0, 10.0, 30, 5), (0, 30));
		assert_eq!(window(250.0, 400.0, 10.0, 30, 5), (20, 10));
		assert_eq!(window(100.0, 100.0, 10.0, 30, 5), (0, 0));
		assert_eq!(window(-80.0, -10.0, 10.0, 30, 5), (0, 0));
	}
}
