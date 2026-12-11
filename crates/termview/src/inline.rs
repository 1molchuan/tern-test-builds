//! Touch controls over the cells, for a host on a touch screen
//! ([`Grid::set_touch`], `.tv.touch`): what a mouse finds by hovering or
//! clicking a row, a finger finds drawn on the row it belongs to. The cells
//! never change; the controls lie over them.
//!
//! - A failed shell command's prompt row carries a quiet pill on its right, `✕
//!   101 · 1.4s · ⋯` (`.tv-chip.fail`): the exit status and wall-clock duration
//!   its command mark kept (`OSC 133;C` / `OSC 133;D`,
//!   [`stencil_term::CommandMark`]). Tapping it opens the grid's menu there
//!   ([`TermHost::grid_menu`]). A command whose output a lens block shows has
//!   its own (the block's header).
//! - A fold of long output carries a pill over its marker row
//!   (`.tv-chip.fold`): `248 lines folded · Unfold`, or `248 lines · Fold` once
//!   open. Tapping it unfolds or folds the output, as a click on the marker
//!   does ([`stencil_term::Screen::click_marker`]).
//! - Away from the live end, a capsule floats bottom right (`.tv-step`):
//!   previous prompt, next prompt and back to the live end, which counts the
//!   lines that arrived below meanwhile (`⤓ 38 new`). It stands in for the
//!   back-to-live pill (`.tv-back`), which `.tv.touch` hides.
//!
//! Each tells the host what it did ([`TermHost::grid_control`]) for its
//! feedback. Surface content may ask for the grid's menu too: a tap on an
//! element marked `data-grid-menu` opens it ([`click`]).
//!
//! DOM: `.tv-grid > div.tv-chips > button.tv-chip(.fail|.fold)[data-row] >
//! span.tv-chip-pill > …` and `.tv > div.tv-step > button.tv-step-btn × 3`.

use stencil_icons::Icon;
use stencil_term::{CommandMark, MarkerClick, Screen, Terminal};
use stencil_ui::{Event, InlineStyle, NodeId, Tag, Ui, css::Property as P, ui};

use crate::{Grid, GridMenu, GridMut, Metrics, TermHost, px};

/// What a touch control did ([`TermHost::grid_control`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
	/// The stepper moved the view to the previous or next prompt.
	Step,
	/// The stepper took the view back to the live end.
	Live,
	/// A fold's pill unfolded or folded its output.
	Fold,
}

/// A finished shell command that failed, by the range row of its prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Failed {
	/// The prompt's range row.
	row:    i64,
	/// The next command's range row, if any: this command's output lies between.
	next:   Option<i64>,
	/// The exit status.
	status: i32,
	/// How long it ran (ms), when measured between `OSC 133;C` and `OSC 133;D`.
	ms:     Option<u64>,
}

/// What a pill shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
	/// A failed command's status.
	Fail,
	/// A fold's marker.
	Fold,
}

/// One pill element, shown or kept for reuse.
struct Chip {
	/// `button.tv-chip`.
	el:   NodeId,
	/// `span.lbl`, its text.
	lbl:  NodeId,
	/// What it is built as.
	kind: Kind,
	/// The text shown.
	text: String,
	/// The range row it sits on, as written to `data-row`.
	row:  Option<i64>,
	/// Its top as placed (px), `None` while hidden.
	top:  Option<f32>,
}

/// A pill a draw wants: its kind, range row, top (px) and text.
struct Want {
	/// What it is.
	kind: Kind,
	/// Its range row.
	row:  i64,
	/// The top of its row (px, viewport).
	top:  f32,
	/// Its text.
	text: String,
}

/// The touch controls of one grid (see the module docs).
pub struct Inline {
	/// `.tv-chips`, the pills' host in `.tv-grid`.
	host:     NodeId,
	/// The pills.
	chips:    Vec<Chip>,
	/// `.tv-step`, the prompt stepper.
	pub step: NodeId,
	/// The stepper's live button's label.
	live:     NodeId,
	/// The live label's text as shown.
	shown:    String,
	/// The roll animation's phase (alternates so each new count restarts it).
	odd:      bool,
	/// Lines pushed into the scrollback when the view left the live end.
	away:     Option<u64>,
	/// The screen's scrollback command-mark stamp and lines pushed when
	/// failures were last read.
	stamp:    Option<(u64, u64)>,
	/// The scrollback's failed commands, oldest first.
	past:     Vec<Failed>,
	/// The host's clip height as last applied (px).
	clip:     Option<f32>,
}

impl Inline {
	/// Mounts the controls of grid `id` into its `.tv-grid` (`body`) and its
	/// root.
	fn mount<A: TermHost>(ui: &mut Ui<A>, body: NodeId, root: NodeId, id: u64) -> Self {
		let host = ui.create(Tag::Div);
		ui.add_class(host, "tv-chips");
		ui.append(body, host);
		let r = ui!(ui, root =>
			<div class="tv-step" role="toolbar" aria-label={stencil_i18n::tr!("prompt.toolbar")}
				on:pointerdown={|_app: &mut A, ev| ev.stop()}>
				<button class="tv-step-btn" title={stencil_i18n::tr!("prompt.previous")}
					aria-label={stencil_i18n::tr!("prompt.previous")}
					on:click={move |app: &mut A, _| step_prompt(app, id, -1)}>
					<i:arrow-up/>
				</button>
				<button class="tv-step-btn" title={stencil_i18n::tr!("prompt.next")}
					aria-label={stencil_i18n::tr!("prompt.next")}
					on:click={move |app: &mut A, _| step_prompt(app, id, 1)}>
					<i:arrow-down/>
				</button>
				<button class="tv-step-btn live" title={stencil_i18n::tr!("grid.back_to_live")}
					on:click={move |app: &mut A, _| to_live(app, id)}>
					<i:pull/><span ref=live class="lbl">{stencil_i18n::tr!("prompt.live")}</span>
				</button>
			</div>
		);
		Self {
			host,
			chips: Vec::new(),
			step: r.root,
			live: r.live,
			shown: stencil_i18n::tr!("prompt.live").into_owned(),
			odd: false,
			away: None,
			stamp: None,
			past: Vec::new(),
			clip: None,
		}
	}

	/// Hides every pill (a reset grid).
	pub fn hide<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for chip in &mut self.chips {
			if chip.top.take().is_some() {
				ui.add_class(chip.el, "gone");
			}
		}
		self.away = None;
	}

	/// Unmounts the controls.
	fn unmount<A: 'static>(self, ui: &mut Ui<A>) {
		ui.remove(self.host);
		ui.remove(self.step);
	}

	/// Brings the scrollback's failures up to date with `screen`'s command
	/// marks: read again only when their stamp or the scrollback's length
	/// changed.
	fn read_past(&mut self, screen: &Screen) {
		let stamp = (screen.history_command_marks_stamp(), screen.lines_pushed());
		if self.stamp == Some(stamp) {
			return;
		}
		self.stamp = Some(stamp);
		self.past.clear();
		for (row, mark) in screen.history_command_marks() {
			if let Some(last) = self.past.last_mut()
				&& last.next.is_none()
			{
				last.next = Some(row);
			}
			if let Some(f) = failed(row, mark) {
				self.past.push(f);
			}
		}
	}

	/// Shows `wants` (in any order), reusing the pills' elements.
	fn place<A: 'static>(&mut self, ui: &mut Ui<A>, wants: Vec<Want>) {
		let n = wants.len();
		for (i, want) in wants.into_iter().enumerate() {
			if i == self.chips.len() {
				let chip = build(ui, self.host, want.kind);
				self.chips.push(chip);
			}
			let chip = &mut self.chips[i];
			if chip.kind != want.kind {
				ui.remove(chip.el);
				let fresh = build(ui, self.host, want.kind);
				*chip = fresh;
			}
			if chip.text != want.text {
				ui.set_text(chip.lbl, &want.text);
				chip.text = want.text;
			}
			if chip.row != Some(want.row) {
				ui.set_attr(chip.el, "data-row", want.row.to_string());
				chip.row = Some(want.row);
			}
			if chip.top.map(f32::to_bits) != Some(want.top.to_bits()) {
				if chip.top.is_none() {
					ui.remove_class(chip.el, "gone");
				}
				ui.set_style(chip.el, InlineStyle::new().with(P::Top, want.top));
				chip.top = Some(want.top);
			}
		}
		for chip in &mut self.chips[n..] {
			if chip.top.take().is_some() {
				ui.add_class(chip.el, "gone");
			}
		}
	}

	/// Shows `new` lines arrived below on the live button (`Live` for
	/// none), rolling the count in when it changes.
	fn count<A: 'static>(&mut self, ui: &mut Ui<A>, new: u64) {
		let text = if new == 0 {
			stencil_i18n::tr!("prompt.live").into_owned()
		} else {
			stencil_i18n::tr!("prompt.new_lines", count = new)
		};
		if text == self.shown {
			return;
		}
		ui.set_text(self.live, &text);
		self.shown = text;
		if new > 0 {
			self.odd = !self.odd;
			ui.toggle_class(self.live, "roll-a", self.odd);
			ui.toggle_class(self.live, "roll-b", !self.odd);
		}
	}
}

/// Mounts pill element of `kind` in `host`.
fn build<A: 'static>(ui: &mut Ui<A>, host: NodeId, kind: Kind) -> Chip {
	let el = ui.create(Tag::Button);
	ui.add_class(el, "tv-chip");
	ui.add_class(el, "gone");
	ui.append(host, el);
	let pill = ui.create(Tag::Span);
	ui.add_class(pill, "tv-chip-pill");
	ui.append(el, pill);
	let lbl = ui.create(Tag::Span);
	ui.add_class(lbl, "lbl");
	match kind {
		Kind::Fail => {
			ui.add_class(el, "fail");
			ui.set_attr(el, "title", stencil_i18n::tr!("prompt.failed"));
			ui.set_attr(el, "aria-label", stencil_i18n::tr!("prompt.failed_actions"));
			let x = ui.create(Tag::Span);
			ui.add_class(x, "x");
			ui.append_text(x, "✕");
			ui.append(pill, x);
			ui.append(pill, lbl);
			let more = ui.create(Tag::Span);
			ui.add_class(more, "more");
			ui.append_text(more, "· ⋯");
			ui.append(pill, more);
		},
		Kind::Fold => {
			ui.add_class(el, "fold");
			ui.append(pill, lbl);
		},
	}
	Chip { el, lbl, kind, text: String::new(), row: None, top: None }
}

/// The failure of the command marked with `mark` on range row `row`: `None`
/// while still running or when it succeeded.
fn failed(row: i64, mark: CommandMark) -> Option<Failed> {
	let status = mark.status.filter(|&s| s != 0)?;
	Some(Failed { row, next: None, status, ms: mark.duration_ms })
}

/// `ms` as a command's duration: `840ms`, `1.4s`, `2m 05s`.
fn duration(ms: u64) -> String {
	if ms < 1000 {
		stencil_i18n::tr!("duration.milliseconds", ms = ms)
	} else if ms < 60_000 {
		stencil_i18n::tr!("duration.seconds", seconds = ms / 1000, tenths = ms % 1000 / 100)
	} else {
		let s = ms / 1000;
		let seconds = format!("{:02}", s % 60);
		stencil_i18n::tr!("duration.minutes_seconds", minutes = s / 60, seconds = seconds)
	}
}

/// A fold pill's text for `lines` lines, `open` or folded.
fn fold_text(lines: u64, open: bool) -> String {
	let digits = grouped(lines);
	if open {
		stencil_i18n::tr!("prompt.fold", count = lines, digits = digits)
	} else {
		stencil_i18n::tr!("prompt.unfold", count = lines, digits = digits)
	}
}

/// `n` with its thousands grouped by commas, as the fold's marker counts
/// (`100,030`).
fn grouped(n: u64) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i) % 3 == 0 {
			out.push(',');
		}
		out.push(c);
	}
	out
}

impl Grid {
	/// Draws touch controls over the cells (`on`: the host is on a touch
	/// screen, e.g. a phone) or takes them away: pills on failed commands'
	/// prompt rows and on folds' markers, and a prompt stepper in place of
	/// the back-to-live pill (see `inline.rs`). Off by default.
	pub fn set_touch<A: TermHost>(&mut self, ui: &mut Ui<A>, on: bool) {
		if on == self.fingers.inline.is_some() {
			return;
		}
		ui.toggle_class(self.root, "touch", on);
		if on {
			self.fingers.inline = Some(Inline::mount(ui, self.body, self.root, self.id));
		} else if let Some(inline) = self.fingers.inline.take() {
			inline.unmount(ui);
		}
		let now = ui.now;
		ui.wake_at(now);
	}

	/// Glides the view to content y `to` as a smooth wheel step does, or
	/// jumps there where the view scrolls by whole rows; `end`: `to` is the
	/// live end, which output arriving on the way moves along.
	fn glide_view<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal, to: f64, end: bool) {
		let from = self.view.scroll;
		if !self.view.pixels || (to - from).abs() < 1.0 {
			if end {
				self.scroll_to_end(ui, term);
			} else {
				self.scroll_to(ui, term, to);
			}
			return;
		}
		let max = self.tail();
		self.scrolling.glide = None;
		self.scrolling.motion.clear();
		self.scrolling.motion.push(to - from, ui.now, from, max);
		self.scrolling.wheel_end = end;
		self.show_bar(ui);
	}
}

/// Places `grid`'s touch controls for the frame just drawn from `screen`
/// with cell metrics `m`.
pub fn sync<A: 'static>(grid: &mut Grid, ui: &mut Ui<A>, screen: &Screen, m: Metrics) {
	let Some(mut inline) = grid.fingers.inline.take() else {
		return;
	};
	let this = &*grid;
	{
		let view = px(this.view.view_h);
		if inline.clip.map(f32::to_bits) != Some(view.to_bits()) {
			inline.clip = Some(view);
			ui.style(inline.host).set(P::Height, view);
		}
		let mut wants = Vec::new();
		if !screen.alt_screen() {
			inline.read_past(screen);
			let mut fails = inline.past.clone();
			for (row, mark) in screen.grid_command_marks() {
				if let Some(last) = fails.last_mut()
					&& last.next.is_none()
				{
					last.next = Some(row);
				}
				if let Some(f) = failed(row, mark) {
					fails.push(f);
				}
			}
			let offset = i64::try_from(screen.display_offset()).unwrap_or(0);
			let rows = i64::from(screen.rows());
			let top_of = |range: i64| {
				let top = px(this.view.layout.y(range) - this.view.scroll);
				this.shows(range, top, m.h).then_some(top)
			};
			// A lens block shows its command's status in its header.
			let lensed = |f: &Failed| {
				this
					.surfaces
					.anchors
					.iter()
					.any(|&(row, _)| row > f.row && f.next.is_none_or(|next| row < next))
			};
			for f in &fails {
				let v = f.row + offset;
				if !(0..rows).contains(&v) || lensed(f) {
					continue;
				}
				if let Some(top) = top_of(f.row) {
					let text = match f.ms {
						Some(ms) => stencil_i18n::tr!(
							"prompt.status_duration",
							status = f.status,
							duration = duration(ms),
						),
						None => f.status.to_string(),
					};
					wants.push(Want { kind: Kind::Fail, row: f.row, top, text });
				}
			}
			for v in 0..screen.rows() {
				let Some((lines, open)) = screen.fold_at(v) else {
					continue;
				};
				let range = i64::from(v) - offset;
				if let Some(top) = top_of(range) {
					let text = fold_text(lines, open);
					wants.push(Want { kind: Kind::Fold, row: range, top, text });
				}
			}
		}
		inline.place(ui, wants);
		let new = if this.pill.up > 0 {
			let pushed = screen.lines_pushed();
			pushed - *inline.away.get_or_insert(pushed)
		} else {
			inline.away = None;
			0
		};
		inline.count(ui, new);
	}
	grid.fingers.inline = Some(inline);
}

/// The stepper's ↑ (`delta` -1) or ↓ (1) on grid `id`: the view moves to the
/// previous or next prompt, gliding there.
fn step_prompt<A: TermHost>(app: &mut A, id: u64, delta: i32) {
	let moved = {
		let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
			return;
		};
		let from = grid.view.scroll;
		let moved = grid.scroll_to_prompt(ui, term, delta);
		if moved && grid.view.pixels {
			// Back where it was, then on there smoothly.
			let to = grid.view.scroll;
			grid.scroll_to(ui, term, from);
			grid.glide_view(ui, term, to, false);
		}
		moved
	};
	if moved {
		app.grid_control(id, Control::Step);
	}
}

/// The stepper's live button on grid `id`: the view glides back to the live
/// end.
fn to_live<A: TermHost>(app: &mut A, id: u64) {
	{
		let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
			return;
		};
		let end = grid.tail();
		grid.glide_view(ui, term, end, true);
	}
	app.grid_control(id, Control::Live);
}

/// What a tap on a touch control asks of the host.
enum Tapped {
	/// The grid's menu, where it landed.
	Menu,
	/// Feedback for what the control did.
	Did(Control),
}

/// A click on grid `id`: a fold's pill folds or unfolds its output; a failed
/// command's pill, or surface content marked `data-grid-menu`, opens the
/// grid's menu where it landed.
pub fn click<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	let (x, y) = (ev.x, ev.y);
	let done = {
		let Some(GridMut { ui, grid, term }) = app.grid(id) else {
			return;
		};
		if ui
			.closest(ev.target, "[data-grid-menu],.tv-chip.fail")
			.is_some()
		{
			Some(Tapped::Menu)
		} else if grid.fingers.inline.is_some()
			&& let Some(el) = ui.closest(ev.target, ".tv-chip.fold")
			&& let Some(row) = ui
				.attr(el, "data-row")
				.and_then(|v| v.text())
				.and_then(|v| v.parse::<i64>().ok())
			&& let Some(term) = term
		{
			let offset = i64::try_from(term.screen().display_offset()).unwrap_or(0);
			let at = u16::try_from(row + offset).ok();
			let clicked = at.and_then(|at| term.screen_mut().click_marker(at));
			match clicked {
				Some(MarkerClick::Unfolded | MarkerClick::Folded) => {
					grid.draw(ui, term);
					Some(Tapped::Did(Control::Fold))
				},
				Some(MarkerClick::Output(_)) | None => None,
			}
		} else {
			None
		}
	};
	match done {
		Some(Tapped::Menu) => {
			ev.stop();
			app.grid_menu(id, GridMenu { x, y, ..GridMenu::default() });
		},
		Some(Tapped::Did(control)) => {
			ev.stop();
			app.grid_control(id, control);
		},
		None => {},
	}
}

#[cfg(test)]
mod tests {
	use stencil_term::CommandMark;

	use super::{Failed, duration, failed, fold_text};

	#[test]
	fn durations_read_as_a_prompt_shows_them() {
		assert_eq!(duration(3), "3ms");
		assert_eq!(duration(1_430), "1.4s");
		assert_eq!(duration(125_000), "2m 05s");
	}

	#[test]
	fn fold_pills_name_the_lines_and_what_a_tap_does() {
		assert_eq!(fold_text(248, false), "248 lines folded · Unfold");
		assert_eq!(fold_text(248, true), "248 lines · Fold");
		assert_eq!(fold_text(100_030, false), "100,030 lines folded · Unfold");
	}

	#[test]
	fn command_marks_report_nonzero_exit_status_and_duration() {
		assert_eq!(failed(0, CommandMark { status: None, duration_ms: None }), None);
		assert_eq!(failed(0, CommandMark { status: Some(0), duration_ms: Some(120) }), None);
		assert_eq!(
			failed(-3, CommandMark { status: Some(101), duration_ms: Some(1_430) }),
			Some(Failed { row: -3, next: None, status: 101, ms: Some(1_430) })
		);
	}
}
