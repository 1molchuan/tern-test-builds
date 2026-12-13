//! Touch selection ([`crate::TermPolicy::touch_select`]): a finger's long press
//! selects the word under it, iOS's way.
//!
//! The selection is the terminal's own (cells, the selection tint). Over it
//! `.tv-tsel` holds a teardrop handle at each end, whose touch targets are at
//! least [`TARGET`] px, a loupe and `.tv-tsel-anchor`, a band across the
//! pane spanning the selected rows that the host mounts its edit menu in
//! ([`Grid::selection_anchor`]), above the band (`.below`: under it, when
//! there is no room above; `.inside`: at its top, when it fills the view).
//! [`place`] moves them with every draw, so they follow scrolling.
//!
//! Dragging a handle moves that end cell by cell under the finger 1:1 (the
//! grab's offset kept), the other end staying on its text; the loupe shows
//! the cells around the moving end magnified [`LOUPE_SCALE`]×, above the
//! finger. A one-finger drag elsewhere still scrolls; a tap off the
//! selection clears it, a tap on it asks the host for its menu again.

use stencil_math::{Size, Vec2};
use stencil_term::{Prompt, Screen, SelectionMode, Terminal};
use stencil_ui::{Document, Event, InlineStyle, NodeId, PointerButton, css::Property as P, ui};

use super::{Grid, GridMenu, Pressed, TermAction, TouchSelect, lend, policy};

/// The smallest side of a handle's touch target (px): Apple's least target.
const TARGET: f32 = 44.0;
/// Room a handle's knob takes past its row (px).
const KNOB: f32 = 28.0;
/// The loupe's size (px), as `termview.css` draws it.
const LOUPE: Size = Size::new(124.0, 48.0);
/// How far above the finger the loupe's bottom floats (px).
const LOUPE_LIFT: f32 = 40.0;
/// The loupe's magnification (`termview.css`' `.tv-loupe .tv-mirror`).
const LOUPE_SCALE: f32 = 1.4;
/// Room the host's menu needs above the selected rows (px); with less, it
/// goes below them.
const MENU_ROOM: f32 = 72.0;

/// A grid's touch selection chrome and gesture state.
#[derive(Debug)]
pub struct TouchSel {
	/// `.tv-tsel`, over the cells.
	layer:   NodeId,
	/// `.tv-tsel-anchor`: the band of the selected rows the host's menu
	/// hangs from.
	anchor:  NodeId,
	/// The start and end handles (`.tv-handle.start`, `.tv-handle.end`).
	handles: [NodeId; 2],
	/// `.tv-loupe`.
	loupe:   NodeId,
	/// The loupe's mirror of the cells while a handle is dragged.
	lens:    Option<NodeId>,
	/// The chrome shows over a selection.
	on:      bool,
	/// The long press that made it is still down: its moves and lift do
	/// nothing more.
	held:    bool,
	/// The handle being dragged.
	drag:    Option<Drag>,
}

/// A handle's drag.
#[derive(Clone, Copy, Debug)]
struct Drag {
	/// It moves the selection's first cell (else its last).
	start: bool,
	/// The finger's offset from the middle of the cell it moves (px).
	off:   Vec2,
	/// The visible row that cell is on.
	row:   u16,
}

impl Grid {
	/// Whether a touch selection shows its handles.
	pub fn touch_selection(&self) -> bool {
		self.fingers.tsel.as_ref().is_some_and(|t| t.on)
	}

	/// `.tv-tsel-anchor` while a touch selection shows: a band across the
	/// pane over the selected rows (the shown part), following them as they
	/// scroll; hosts mount their edit menu in it (above it, or under it with
	/// `.below`, or at its top with `.inside`).
	pub fn selection_anchor(&self) -> Option<NodeId> {
		self
			.fingers
			.tsel
			.as_ref()
			.filter(|t| t.on)
			.map(|t| t.anchor)
	}

	/// Widens the touch selection to the whole logical lines it touches.
	/// False without one.
	pub fn touch_select_line(&mut self, ui: &mut Document, term: &mut Terminal) -> bool {
		let Some(((r0, _), (r1, _))) = term.screen().selection_ends() else {
			return false;
		};
		let last = i64::from(term.screen().rows()) - 1;
		let screen = term.screen_mut();
		screen.select_line(visible(r0, last));
		screen.extend_selection((visible(r1, last), 0), SelectionMode::Line);
		self.mouse.mode = SelectionMode::Line;
		self.draw(ui, term);
		true
	}

	/// Selects the output of the command block the touch selection starts
	/// in (shell integration's `OSC 133` marks). False without one.
	pub fn touch_select_block(&mut self, ui: &mut Document, term: &mut Terminal) -> bool {
		let Some(((r0, _), _)) = term.screen().selection_ends() else {
			return false;
		};
		let last = i64::from(term.screen().rows()) - 1;
		if !term.screen_mut().select_command_output(visible(r0, last)) {
			return false;
		}
		self.mouse.mode = SelectionMode::Line;
		self.draw(ui, term);
		true
	}

	/// Selects the output of the latest finished command block showing
	/// (the one before the lowest prompt mark in the view) and shows the
	/// touch selection's handles. False when no block's marks show.
	pub fn touch_select_output(&mut self, ui: &mut Document, term: &mut Terminal) -> bool {
		let screen = term.screen_mut();
		let found = (1..screen.rows()).rev().any(|row| {
			screen.prompt_mark(row) == Prompt::Start
				&& screen.select_command_output(row - 1)
				&& screen
					.selection_text()
					.is_some_and(|t| !t.trim().is_empty())
		});
		if !found {
			screen.clear_selection();
			return false;
		}
		self.mouse.mode = SelectionMode::Line;
		show(ui, self);
		self.draw(ui, term);
		true
	}

	/// Drops the touch selection: the cells' selection and its chrome.
	pub fn end_touch_select(&mut self, ui: &mut Document, term: Option<&mut Terminal>) {
		hide(ui, self);
		if let Some(term) = term {
			term.screen_mut().clear_selection();
			self.draw(ui, term);
		}
	}
}

/// Visible row `row` clamped into the view (`0..=last`).
fn visible(row: i64, last: i64) -> u16 {
	u16::try_from(row.clamp(0, last.max(0))).unwrap_or(0)
}

/// Shows the chrome over the selection, made on first use.
fn show(ui: &mut Document, grid: &mut Grid) {
	let body = grid.body;
	let ts = grid.fingers.tsel.get_or_insert_with(|| {
		let (mut anchor, mut start, mut end, mut loupe) =
			(NodeId::default(), NodeId::default(), NodeId::default(), NodeId::default());
		let layer = ui!(retain ui, body =>
			<div class="tv-tsel">
				<div ref={&mut anchor} class="tv-tsel-anchor"/>
				<div ref={&mut start} class="tv-handle start" aria-hidden="true">
					<span class="knob"/><span class="stem"/>
				</div>
				<div ref={&mut end} class="tv-handle end" aria-hidden="true">
					<span class="stem"/><span class="knob"/>
				</div>
				<div ref={&mut loupe} class="tv-loupe" aria-hidden="true"/>
			</div>
		);
		TouchSel {
			layer,
			anchor,
			handles: [start, end],
			loupe,
			lens: None,
			on: false,
			held: false,
			drag: None,
		}
	});
	ts.on = true;
	ui.toggle_class(ts.layer, "on", true);
}

/// Hides the chrome and ends a handle's drag.
fn hide(ui: &mut Document, grid: &mut Grid) {
	let lens = grid.fingers.tsel.as_mut().and_then(|ts| {
		ts.on = false;
		ts.held = false;
		ts.drag = None;
		ui.toggle_class(ts.layer, "on", false);
		ui.toggle_class(ts.layer, "dragging", false);
		ts.lens.take()
	});
	if let Some(lens) = lens {
		grid.unmirror(ui, lens);
	}
}

/// Places the handles and the menu's band over the selection as drawn;
/// hides them once nothing is selected (output overwrote it).
pub fn place(grid: &mut Grid, ui: &mut Document, screen: &Screen) {
	if !grid.touch_selection() {
		return;
	}
	let Some(m) = grid.sizing.metrics else {
		return;
	};
	let Some(((r0, c0), (r1, c1))) = screen.selection_ends() else {
		hide(ui, grid);
		return;
	};
	let Some(ts) = grid.fingers.tsel.as_ref() else {
		return;
	};
	let rows = i64::from(screen.rows());
	let shown = |r: i64| (0..rows).contains(&r);
	let (first, last) = (r0.max(0), r1.min(rows - 1));
	let top = |r: i64| grid.row_top(ui, u16::try_from(r.max(0)).unwrap_or(0));
	let (top0, top1, y0, y1) = (top(r0), top(r1), top(first), top(last) + m.h);
	let view_h = super::px(grid.view.view_h);
	let tall = (m.h + KNOB).max(TARGET);
	let handle = |ui: &mut Document, node: NodeId, at: Option<Vec2>| {
		ui.toggle_class(node, "gone", at.is_none());
		if let Some(at) = at {
			ui.set_style(
				node,
				InlineStyle::new()
					.with(P::Left, at.x - TARGET / 2.0)
					.with(P::Top, at.y)
					.with(P::Height, tall),
			);
		}
	};
	let start = shown(r0).then(|| Vec2::new(f32::from(c0) * m.w, top0 + m.h - tall));
	let end = shown(r1).then(|| Vec2::new(f32::from(c1 + 1) * m.w, top1));
	let ([a, b], anchor) = (ts.handles, ts.anchor);
	handle(ui, a, start);
	handle(ui, b, end);
	ui.toggle_class(anchor, "gone", first > last);
	if first > last {
		return;
	}
	let below = y0 < MENU_ROOM;
	let inside = below && y1 > view_h - MENU_ROOM;
	ui.toggle_class(anchor, "below", below && !inside);
	ui.toggle_class(anchor, "inside", inside);
	ui.set_style(anchor, InlineStyle::new().with(P::Top, y0).with(P::Height, y1 - y0));
}

/// A press on the touch selection's chrome: a handle starts its drag
/// (`Grabbed`); the host's menu keeps its own press (`Done`). `None` for
/// presses elsewhere.
pub fn press(
	ui: &mut Document,
	grid: &mut Grid,
	term: Option<&Terminal>,
	ev: &mut Event,
) -> Option<Pressed> {
	let ts = grid.fingers.tsel.as_ref().filter(|t| t.on)?;
	let (layer, [a, b], loupe_el) = (ts.layer, ts.handles, ts.loupe);
	let hit = ui
		.inclusive_ancestors(ev.target)
		.find(|&n| n == a || n == b || n == layer)?;
	if hit == layer {
		return Some(Pressed::Done);
	}
	ev.prevent();
	ev.stop();
	let start = hit == a;
	let (Some(term), Some(m)) = (term, grid.sizing.metrics) else {
		return Some(Pressed::Done);
	};
	let Some(((r0, c0), (r1, c1))) = term.screen().selection_ends() else {
		return Some(Pressed::Done);
	};
	let (row, col) = if start { (r0, c0) } else { (r1, c1) };
	let row = u16::try_from(row).unwrap_or(0);
	let origin = ui.rect(grid.drawn.rows_el).raw();
	let cx = origin.x + (f32::from(col) + 0.5) * m.w;
	let cy = origin.y + grid.row_top(ui, row) + m.h / 2.0;
	let lens = grid.mirror(ui, loupe_el);
	if let Some(ts) = grid.fingers.tsel.as_mut() {
		ts.drag = Some(Drag { start, off: Vec2::new(ev.x - cx, ev.y - cy), row });
		ts.lens = Some(lens);
		ui.toggle_class(ts.layer, "dragging", true);
	}
	loupe(ui, grid, stencil_math::Vec2::new(ev.x, ev.y), (row, col));
	Some(Pressed::Grabbed)
}

/// Puts the loupe above the finger at viewport `finger`, magnifying the
/// cells around visible cell `at`.
fn loupe(ui: &mut Document, grid: &Grid, finger: Vec2, at: (u16, u16)) {
	let Some(ts) = grid.fingers.tsel.as_ref() else {
		return;
	};
	let (Some(m), Some(lens)) = (grid.sizing.metrics, ts.lens) else {
		return;
	};
	let layer = ui.rect(ts.layer).raw();
	let Size { w, h } = LOUPE;
	let x = (finger.x - layer.x - w / 2.0).clamp(4.0, (layer.w - w - 4.0).max(4.0));
	let y = (finger.y - layer.y - LOUPE_LIFT - h).max(0.0);
	ui.set_style(ts.loupe, InlineStyle::new().with(P::Left, x).with(P::Top, y));
	let px = (f32::from(at.1) + 0.5) * m.w;
	let py = grid.row_top(ui, at.0) + m.h / 2.0;
	ui.set_style(
		lens,
		InlineStyle::new()
			.with(P::Left, LOUPE_SCALE.mul_add(-px, w / 2.0))
			.with(P::Top, LOUPE_SCALE.mul_add(-py, h / 2.0)),
	);
}

/// A finger's long press at viewport (`x`, `y`) on grid `root`: the host's
/// first ([`crate::TermPolicy::hold_gesture`]), else the word there is
/// selected with the handles up; on no word (blank cells) the context menu
/// opens as before.
pub fn hold(doc: &mut Document, root: NodeId, x: f32, y: f32) {
	if policy(doc, root)
		.hold_gesture
		.as_ref()
		.is_some_and(|f| f(doc, root, x, y))
	{
		return;
	}
	let mut res = (false, false);
	let ran = lend(doc, root, |grid, ui, term| {
		let had = grid.touch_selection();
		let at = term
			.as_deref()
			.and_then(|term| grid.cell_at(ui, term, x, y))
			.map(|(at, _)| at);
		let word = match (term, at) {
			(Some(term), Some(at)) => {
				let screen = term.screen_mut();
				screen.select_word(at);
				let word = screen
					.selection_text()
					.is_some_and(|t| !t.trim().is_empty());
				if word {
					grid.mouse.mode = SelectionMode::Word;
					show(ui, grid);
					if let Some(ts) = grid.fingers.tsel.as_mut() {
						ts.held = true;
					}
				} else {
					screen.clear_selection();
					hide(ui, grid);
				}
				grid.draw(ui, term);
				word
			},
			_ => false,
		};
		res = (word, had && !word);
	});
	if !ran {
		return;
	}
	let (word, cleared) = res;
	if word {
		doc.emit(root, TermAction::TouchSelect(TouchSelect::Started));
		return;
	}
	if cleared {
		doc.emit(root, TermAction::TouchSelect(TouchSelect::Cleared));
	}
	doc.emit(root, TermAction::Menu(GridMenu { x, y, ..GridMenu::default() }));
}

/// A move on grid `root` the touch selection takes: a dragged handle moves
/// its end to the cell under the finger (less the grab's offset), and
/// the long press that selected ignores its own moves. False for moves it
/// leaves to the grid.
pub fn moving(doc: &mut Document, root: NodeId, ev: &Event) -> bool {
	let mut handled = false;
	let mut crossed = false;
	lend(doc, root, |grid, ui, term| {
		let Some(ts) = grid.fingers.tsel.as_ref().filter(|t| t.on) else {
			return;
		};
		handled = true;
		if ts.held {
			return;
		}
		let Some(drag) = ts.drag else {
			return;
		};
		let Some(term) = term else {
			return;
		};
		let (x, y) = (ev.x - drag.off.x, ev.y - drag.off.y);
		let Some((at, _)) = grid.cell_at(ui, term, x, y) else {
			return;
		};
		let start = term.screen_mut().move_selection_end(drag.start, at);
		if let Some(ts) = grid.fingers.tsel.as_mut() {
			ts.drag = Some(Drag { start, row: at.0, ..drag });
		}
		grid.mouse.mode = SelectionMode::Char;
		grid.draw(ui, term);
		loupe(ui, grid, stencil_math::Vec2::new(ev.x, ev.y), at);
		crossed = at.0 != drag.row;
	});
	if crossed {
		doc.emit(root, TermAction::TouchSelect(TouchSelect::Row));
	}
	handled
}

/// A lift on grid `root` the touch selection takes: a handle's drag ends
/// (the loupe goes), the selecting long press ends, and a tap lands on the
/// selection (the host's menu again) or off it (it clears). False for
/// lifts it leaves to the grid (a pan's).
pub fn lift(doc: &mut Document, root: NodeId, ev: &Event) -> bool {
	let mut handled = false;
	let mut what = None;
	lend(doc, root, |grid, ui, term| {
		let Some(ts) = grid.fingers.tsel.as_mut().filter(|t| t.on) else {
			return;
		};
		handled = true;
		if ts.drag.is_some() {
			cancel(ui, grid);
			what = Some(TouchSelect::Released);
		} else if ts.held {
			// The long press's own menu press (secondary) lifts first.
			if ev.button == PointerButton::Primary {
				ts.held = false;
			}
		} else if ev.button == PointerButton::Primary
			&& grid.fingers.touch.as_ref().is_some_and(|t| !t.panned)
		{
			grid.fingers.touch = None;
			let on = term.as_deref().is_some_and(|term| {
				let at = grid.cell_at(ui, term, ev.x, ev.y).map(|(at, _)| at);
				at.zip(term.screen().selection_ends())
					.is_some_and(|((r, c), (from, to))| {
						let at = (i64::from(r), c);
						from <= at && at <= to
					})
			});
			what = Some(if on {
				TouchSelect::Tapped
			} else {
				grid.end_touch_select(ui, term);
				TouchSelect::Cleared
			});
		} else {
			handled = false;
		}
	});
	if let Some(what) = what {
		doc.emit(root, TermAction::TouchSelect(what));
	}
	handled
}

/// A contact the system took away ends a handle's drag where it is.
pub fn cancel(ui: &mut Document, grid: &mut Grid) {
	let lens = grid.fingers.tsel.as_mut().and_then(|ts| {
		ts.held = false;
		ts.drag = None;
		ui.toggle_class(ts.layer, "dragging", false);
		ts.lens.take()
	});
	if let Some(lens) = lens {
		grid.unmirror(ui, lens);
	}
}
