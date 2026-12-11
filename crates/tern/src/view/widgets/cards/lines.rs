//! The Scrollback widget's card: everything the focused terminal keeps
//! behind its screen, and the ways through it.
//!
//! - The headline: the lines kept, against the scrollback limit (Settings ›
//!   Terminal, a click on it opens there) as a gauge that warns once the oldest
//!   lines start going.
//! - A map of the whole scrollback, oldest on the left: a tick per command the
//!   shell marked (`OSC 133` prompt bars; failed ones red, a running one live)
//!   and the window the view shows. A press or a drag on it scrolls there; its
//!   heading says where the view is.
//! - The commands it holds (a click on the failed ones goes to the last one),
//!   the memory it takes in this window, and how many lines the limit let go.
//! - Find, Top, End and Clear, the scrollback's own commands.
//!
//! Everything comes off the terminal the window already holds: the bars'
//! index and a walk over the packed pages' sizes, none unpacked, so a read
//! stays cheap on the UI thread.

use std::{
	cell::Cell,
	fmt::Write as _,
	rc::{Rc, Weak},
};

use stencil_i18n::tr;
use stencil_term::Screen;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId, Ui,
	css::{Length, Property},
	ui,
};

use super::{Card, Cx, Tern, glyph_into};
use crate::view::{
	commands::Command,
	prefs::{self, Page},
	widgets::draw::Glyph,
};

/// The map's width in its viewBox units: the card's inner width (px).
const MAP_W: u16 = 272;
/// The map's height in its viewBox units (px).
const MAP_H: u16 = 24;
/// How often (ms) the card looks whether the view moved: scrolling redraws
/// the grid alone, without the render that reads the card.
const WATCH_MS: f64 = 200.0;

/// The focused pane and how far back its view is, as the card last read
/// them.
type Seen = Option<(u64, usize)>;

/// The Scrollback widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(Lines::default())
}

/// What a command's tick on the map says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tick {
	/// It finished with status 0.
	Ok,
	/// It failed.
	Failed,
	/// It runs.
	Running,
}

/// The commands the scrollback holds, as the shell marked them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Commands {
	/// Commands run (the prompt waiting for one is none yet).
	run:     usize,
	/// Those that failed.
	failed:  usize,
	/// One runs now.
	running: bool,
}

/// What the card shows of the focused terminal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Kept {
	/// The pane's name.
	name:     String,
	/// Lines in the scrollback.
	lines:    usize,
	/// The screen's rows.
	rows:     usize,
	/// The most lines it keeps.
	limit:    usize,
	/// Lines the view is scrolled back.
	offset:   usize,
	/// A full-screen program has the screen.
	alt:      bool,
	/// Lines the limit let go, once it is reached.
	dropped:  u64,
	/// The commands marked; `None` when the shell marks none.
	commands: Option<Commands>,
	/// The map's ticks: the column of each, the strongest tick per column,
	/// left to right.
	ticks:    Vec<(u16, Tick)>,
	/// The memory it takes, as shown (`1.4 MB`).
	memory:   String,
}

/// The card's mounted parts.
#[derive(Clone, Copy)]
struct Parts {
	/// `.wgc-meta`: the pane's name.
	meta:    NodeId,
	/// Everything shown for a terminal.
	main:    NodeId,
	/// What shows for a pane without one.
	empty:   NodeId,
	/// `.wgc-num`.
	num:     NodeId,
	/// `.wgc-unit`.
	unit:    NodeId,
	/// The share of the limit, a button opening Settings.
	cap:     NodeId,
	/// `.wgc-meter`.
	meter:   NodeId,
	/// `.wgc-fill`.
	fill:    NodeId,
	/// The view's place, beside the map's heading.
	pos:     NodeId,
	/// The map.
	map:     NodeId,
	/// The map's captions.
	ends:    NodeId,
	/// The finished commands' ticks.
	ok:      NodeId,
	/// The failed commands' ticks.
	failed:  NodeId,
	/// The running command's tick.
	running: NodeId,
	/// The view's window on the map.
	win:     NodeId,
	/// The note shown over the map while a full-screen program runs.
	alt:     NodeId,
	/// The Commands row's count.
	count:   NodeId,
	/// The failed commands, a button going to the last one.
	bad:     NodeId,
	/// The running one.
	live:    NodeId,
	/// The Memory row's value.
	memory:  NodeId,
	/// The Dropped row.
	drop:    NodeId,
	/// Its value.
	dropped: NodeId,
	/// Top.
	top:     NodeId,
	/// End.
	end:     NodeId,
}

/// The Scrollback card.
#[derive(Default)]
struct Lines {
	/// A read took what the card shows ([`Lines::kept`]).
	read:  bool,
	/// What the last read took; `None` with no terminal focused.
	kept:  Option<Kept>,
	/// What the last paint drew; `None` before it or with no terminal.
	drawn: Option<Kept>,
	/// The mounted parts.
	parts: Option<Parts>,
	/// A press on the map is held: moves scroll too.
	scrub: Rc<Cell<bool>>,
	/// What the last read saw of the view, for the watch ([`watch`]), which
	/// ends with the card.
	seen:  Rc<Cell<Seen>>,
}

impl Card for Lines {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let kept = read(cx.app);
		self.seen.set(seen(cx.app));
		let changed = !self.read || self.kept != kept;
		self.read = true;
		self.kept = kept;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let parts = if let Some(parts) = self.parts {
			parts
		} else {
			let parts = mount(ui, body, &self.scrub);
			self.parts = Some(parts);
			watch(ui, Rc::downgrade(&self.seen));
			parts
		};
		if !self.read {
			return;
		}
		fill(ui, parts, self.drawn.as_ref(), self.kept.as_ref());
		self.drawn.clone_from(&self.kept);
	}
}

/// The focused pane and how far back its view is now.
fn seen(app: &Tern) -> Seen {
	let pane = app.session.focused()?;
	Some((pane.id, pane.term.as_ref()?.screen().display_offset()))
}

/// Has the card read again whenever the view moved since its last read,
/// every [`WATCH_MS`] while the card lives (`seen` is its).
fn watch(ui: &mut Ui<Tern>, seen: Weak<Cell<Seen>>) {
	ui.after(WATCH_MS, move |app: &mut Tern| {
		let Some(was) = seen.upgrade().map(|s| s.get()) else {
			return;
		};
		if self::seen(app) != was {
			crate::view::widgets::sync(app);
		}
		watch(&mut app.ui, seen);
	});
}

/// What the focused terminal keeps now; `None` for a pane without one.
fn read(app: &Tern) -> Option<Kept> {
	let pane = app.session.focused()?;
	let screen = pane.term.as_ref()?.screen();
	let lines = screen.history_len();
	let rows = usize::from(screen.rows());
	let limit = app.session.settings.scrollback_lines.max(rows);
	let total = lines + rows;
	let mut commands = Commands::default();
	let mut marked = false;
	let mut ticks: Vec<(u16, Tick)> = Vec::new();
	let at_prompt = screen.at_shell_prompt();
	let marks: Vec<_> = screen
		.history_command_marks()
		.chain(screen.grid_command_marks())
		.collect();
	let newest = marks.len().saturating_sub(1);
	for (i, (row, mark)) in marks.into_iter().enumerate() {
		marked = true;
		let tick = match mark.status {
			Some(0) => Tick::Ok,
			Some(_) => Tick::Failed,
			// The newest mark's command runs unless its prompt waits; an
			// older one without a status never ran one.
			None if i == newest && !at_prompt => Tick::Running,
			None => continue,
		};
		match tick {
			Tick::Failed => commands.failed += 1,
			Tick::Running => commands.running = true,
			Tick::Ok => {},
		}
		commands.run += 1;
		let at = (lines as i64 + row).clamp(0, total as i64) as usize;
		let x = column(at, total);
		match ticks.last_mut() {
			Some((last, was)) if *last == x => *was = (*was).max(tick),
			_ => ticks.push((x, tick)),
		}
	}
	let dropped = screen.lines_pushed().saturating_sub(lines as u64);
	Some(Kept {
		name: pane.label(),
		lines,
		rows,
		limit,
		offset: screen.display_offset(),
		alt: screen.alt_screen(),
		dropped: if lines >= limit { dropped } else { 0 },
		commands: marked.then_some(commands),
		ticks,
		memory: stencil_editor::human_size(screen.history_bytes() as u64),
	})
}

/// The map column of line `at` (from the oldest) of `total`.
fn column(at: usize, total: usize) -> u16 {
	if total == 0 {
		return 0;
	}
	let x = at as u64 * u64::from(MAP_W - 1) / total as u64;
	u16::try_from(x).unwrap_or(MAP_W - 1)
}

/// Mounts the card's parts into `body`, wiring its controls.
fn mount(ui: &mut Ui<Tern>, body: NodeId, scrub: &Rc<Cell<bool>>) -> Parts {
	let viewbox = format!("0 0 {MAP_W} {MAP_H}");
	let find = tr!(
		"widgets.cards_lines.find_in_scrollback",
		value = stencil_i18n::Arg::display(&(Command::Find.shortcut())),
	);
	let clear = tr!(
		"widgets.cards_lines.clear_screen_and_scrollback",
		value = stencil_i18n::Arg::display(&(Command::Clear.shortcut())),
	);
	let top = Command::ScrollTop.title();
	let end = Command::ScrollBottom.title();
	let keys = Command::Find.shortcut();
	let h = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<span class="wgc-title">{tr!("widgets.cards_lines.scrollback")}</span>
			<span ref=meta class="wgc-meta"/>
		</div>
	);
	glyph_into(ui, h.ico, &Glyph::Icon(Icon::List));
	let m = ui!(ui, body =>
		<div class="wgc-lines">
			<div class="wgc-hero">
				<span ref=num class="wgc-num"/>
				<span ref=unit class="wgc-unit"/>
				<button ref=cap class="wgc-cap wgc-lines-limit" title={tr!("widgets.cards_lines.change_the_scrollback_limit_in_settings")}/>
			</div>
			<div class="wgc-lines-gauge">
				<div ref=meter class="wgc-meter"><div ref=fill class="wgc-fill"/></div>
			</div>
			<div class="wgc-sec">
				<div class="wgc-sh"><span>{tr!("widgets.cards_lines.view")}</span><span ref=pos class="wgc-lines-pos"/></div>
				<div ref=map class="wgc-lines-map" role="scrollbar" aria-label={tr!("widgets.cards_lines.scrollback_map")} title={tr!("widgets.cards_lines.press_or_drag_to_scroll_there")}>
					<svg class="wgc-lines-ticks" viewBox={viewbox} preserveAspectRatio="none" aria-hidden="true">
						<path ref=ok class="wgc-lines-ok" fill="none" stroke="currentColor" stroke-width="1"/>
						<path ref=failed class="wgc-lines-failed" fill="none" stroke="currentColor" stroke-width="1"/>
						<path ref=running class="wgc-lines-running" fill="none" stroke="currentColor" stroke-width="1.5"/>
					</svg>
					<div ref=win class="wgc-lines-win"/>
				</div>
				<div ref=ends class="wgc-lines-ends"><span>{tr!("widgets.cards_lines.oldest")}</span><span>{tr!("widgets.cards_lines.newest")}</span></div>
				<div ref=alt class="wgc-lines-note">{tr!("widgets.cards_lines.a_full_screen_program_has_the_screen_the_scrollback_wai")}</div>
			</div>
			<div class="wgc-sec">
				<div class="wgc-row">
					<span class="wgc-k">{tr!("widgets.cards_lines.commands")}</span>
					<span class="wgc-v">
						<span ref=count/>
						<button ref=bad class="wgc-lines-bad" title={tr!("widgets.cards_lines.go_to_the_last_failed_command")}/>
						<span ref=live class="wgc-lines-live">{tr!("widgets.cards_lines.label_1_running")}</span>
					</span>
				</div>
				<div class="wgc-row" title={tr!("widgets.cards_lines.the_scrollback_in_this_window_s_memory_compressed_past")}>
					<span class="wgc-k">{tr!("widgets.cards_lines.memory")}</span>
					<span ref=memory class="wgc-v"/>
				</div>
				<div ref=drop class="wgc-row" title={tr!("widgets.cards_lines.the_oldest_lines_the_scrollback_limit_let_go")}>
					<span class="wgc-k">{tr!("widgets.cards_lines.dropped")}</span>
					<span ref=dropped class="wgc-v"/>
				</div>
			</div>
			<div class="wgc-foot wgc-lines-acts">
				<button ref=find class="wgc-btn wgc-lines-find" title={find}><i:search/><span>{tr!("widgets.cards_lines.find")}</span><span class="wgc-lines-key">{keys}</span></button>
				<button ref=top class="wgc-btn" title={top}><i:arrow-up/><span>{tr!("widgets.cards_lines.top")}</span></button>
				<button ref=end class="wgc-btn" title={end}><i:arrow-down/><span>{tr!("widgets.cards_lines.end")}</span></button>
				<button ref=clear class="wgc-btn danger wgc-lines-clear" aria-label={tr!("widgets.cards_lines.clear_scrollback")} title={clear}><i:eraser/></button>
			</div>
		</div>
	);
	let empty = ui!(ui, body =>
		<div class="wgc-empty wgc-lines-gone">{tr!("widgets.cards_lines.the_focused_pane_keeps_no_scrollback")}</div>
	)
	.root;
	ui.on(m.find, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		super::close(app);
		Command::Find.run(app);
	});
	for (button, command) in
		[(m.top, Command::ScrollTop), (m.end, Command::ScrollBottom), (m.clear, Command::Clear)]
	{
		ui.on(button, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			command.run(app);
			crate::view::widgets::sync(app);
		});
	}
	ui.on(m.cap, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		super::close(app);
		prefs::open(app, Some(Page::Terminal));
	});
	ui.on(m.bad, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		last_failed(app);
	});
	let map = m.map;
	let held = Rc::clone(scrub);
	ui.on(map, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		ev.keep_focus();
		held.set(true);
		app.ui.set_pointer_capture(map);
		scrub_to(app, map, ev.x);
	});
	let held = Rc::clone(scrub);
	ui.on(map, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
		if held.get() {
			scrub_to(app, map, ev.x);
		}
	});
	for kind in [EventKind::PointerUp, EventKind::PointerCancel] {
		let held = Rc::clone(scrub);
		ui.on(map, kind, move |app: &mut Tern, _: &mut Event| {
			if held.replace(false) {
				app.ui.release_pointer_capture();
			}
		});
	}
	Parts {
		meta: h.meta,
		main: m.root,
		empty,
		num: m.num,
		unit: m.unit,
		cap: m.cap,
		meter: m.meter,
		fill: m.fill,
		pos: m.pos,
		map: m.map,
		ends: m.ends,
		ok: m.ok,
		failed: m.failed,
		running: m.running,
		win: m.win,
		alt: m.alt,
		count: m.count,
		bad: m.bad,
		live: m.live,
		memory: m.memory,
		drop: m.drop,
		dropped: m.dropped,
		top: m.top,
		end: m.end,
	}
}

/// Shows `kept` in `p` (`was`: what they showed).
fn fill(ui: &mut Ui<Tern>, p: Parts, was: Option<&Kept>, kept: Option<&Kept>) {
	ui.toggle_class(p.main, "wgc-lines-gone", kept.is_none());
	ui.toggle_class(p.empty, "wgc-lines-gone", kept.is_some());
	let Some(k) = kept else {
		ui.set_text(p.meta, "");
		return;
	};
	ui.set_text(p.meta, &k.name);
	ui.set_attr(p.meta, "title", k.name.clone());
	ui.set_text(p.num, &grouped(k.lines as u64));
	ui.set_text(p.unit, if k.lines == 1 { "line" } else { "lines" });
	let full = k.lines >= k.limit;
	let cap = if full {
		tr!(
			"widgets.cards_lines.full",
			value = stencil_i18n::Arg::display(&(grouped(k.limit as u64)))
		)
	} else {
		tr!(
			"widgets.cards_lines.of",
			value1 = stencil_i18n::Arg::display(&(percent(k.lines, k.limit))),
			value2 = stencil_i18n::Arg::display(&(grouped(k.limit as u64))),
		)
	};
	ui.set_text(p.cap, &cap);
	let share = (k.lines as f32 / k.limit.max(1) as f32).min(1.0);
	ui.style(p.fill).var("--v", share);
	if full {
		ui.set_attr(p.meter, "data-level", "warn");
	} else {
		ui.remove_attr(p.meter, "data-level");
	}

	ui.set_text(p.pos, &position(k));
	ui.toggle_class(p.map, "alt", k.alt);
	ui.toggle_class(p.ends, "wgc-lines-gone", k.alt);
	ui.toggle_class(p.alt, "wgc-lines-gone", !k.alt);
	if was.is_none_or(|w| w.ticks != k.ticks) {
		let path = |want: Tick| -> String {
			let (top, bottom) = if want == Tick::Ok {
				(6, MAP_H - 6)
			} else {
				(3, MAP_H - 3)
			};
			let mut d = String::new();
			for (x, _) in k.ticks.iter().filter(|(_, t)| *t == want) {
				let _ = write!(d, "M{x}.5 {top}V{bottom}");
			}
			d
		};
		ui.set_attr(p.ok, "d", path(Tick::Ok));
		ui.set_attr(p.failed, "d", path(Tick::Failed));
		ui.set_attr(p.running, "d", path(Tick::Running));
	}
	let total = (k.lines + k.rows).max(1) as f32;
	let top = k.lines.saturating_sub(k.offset) as f32 / total;
	let height = k.rows as f32 / total;
	ui.style(p.win)
		.set(Property::Left, Length::Percent(top * 100.0))
		.set(Property::Width, Length::Percent(height * 100.0));

	if let Some(c) = &k.commands {
		ui.set_text(p.count, &grouped(c.run as u64));
		ui.remove_class(p.count, "wgc-lines-dim");
		ui.set_text(
			p.bad,
			&tr!(
				"widgets.cards_lines.failed",
				value = stencil_i18n::Arg::display(&(grouped(c.failed as u64))),
			),
		);
		ui.toggle_class(p.bad, "wgc-lines-gone", c.failed == 0);
		ui.toggle_class(p.live, "wgc-lines-gone", !c.running);
	} else {
		ui.set_text(p.count, &tr!("widgets.cards_lines.not_marked"));
		ui.add_class(p.count, "wgc-lines-dim");
		ui.add_class(p.bad, "wgc-lines-gone");
		ui.add_class(p.live, "wgc-lines-gone");
	}
	ui.set_text(p.memory, &k.memory);
	ui.toggle_class(p.drop, "wgc-lines-gone", k.dropped == 0);
	ui.set_text(
		p.dropped,
		&tr!("widgets.cards_lines.lines", value = stencil_i18n::Arg::display(&(grouped(k.dropped))),),
	);
	let scrolls = k.lines > 0 && !k.alt;
	ui.toggle_class(p.top, "off", !scrolls || k.offset >= k.lines);
	ui.toggle_class(p.end, "off", !scrolls || k.offset == 0);
}

/// Where the view is: `At the end`, `At the top`, `1,204 lines up`.
fn position(k: &Kept) -> String {
	if k.alt {
		tr!("widgets.cards_lines.full_screen_program").into_owned()
	} else if k.offset == 0 {
		tr!("widgets.cards_lines.at_the_end").into_owned()
	} else if k.offset >= k.lines {
		tr!("widgets.cards_lines.at_the_top").into_owned()
	} else if k.offset == 1 {
		tr!("widgets.cards_lines.label_1_line_up").into_owned()
	} else {
		tr!(
			"widgets.cards_lines.lines_up",
			value = stencil_i18n::Arg::display(&(grouped(k.offset as u64))),
		)
	}
}

/// `part` of `whole` as a whole percent, `<1%` for a sliver.
fn percent(part: usize, whole: usize) -> String {
	if part == 0 {
		return String::from("0%");
	}
	let share = part as f64 * 100.0 / whole.max(1) as f64;
	if share < 1.0 {
		String::from("<1%")
	} else {
		format!("{share:.0}%")
	}
}

/// `n` with thousands grouped (`2,048`).
fn grouped(n: u64) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// Scrolls the focused terminal so the place at viewport x `x` on `map`
/// centers its view.
fn scrub_to(app: &mut Tern, map: NodeId, x: f32) {
	let r = app.ui.rect(map);
	let at = ((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
	let Some(screen) = focused_screen(app) else {
		return;
	};
	if screen.alt_screen() {
		return;
	}
	let lines = screen.history_len();
	let rows = usize::from(screen.rows());
	let center = (at * (lines + rows) as f32) as usize;
	let top = center.saturating_sub(rows / 2).min(lines);
	scroll_to(app, lines - top);
}

/// Scrolls the focused terminal to its last failed command's prompt.
fn last_failed(app: &mut Tern) {
	let Some(screen) = focused_screen(app) else {
		return;
	};
	let failed = screen
		.history_command_marks()
		.chain(screen.grid_command_marks())
		.filter(|(_, mark)| mark.status.is_some_and(|s| s != 0))
		.map(|(row, _)| row)
		.last();
	if let Some(row) = failed {
		scroll_to(app, usize::try_from(-row).unwrap_or(0));
	}
}

/// The focused pane's screen.
fn focused_screen(app: &Tern) -> Option<&Screen> {
	Some(app.session.focused()?.term.as_ref()?.screen())
}

/// Scrolls the focused terminal's view to `offset` lines back.
fn scroll_to(app: &mut Tern, offset: usize) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Tern { ui, session, stage, .. } = app;
	let (Some(term), Some(grid)) =
		(session.pane_mut(id).and_then(|p| p.term.as_mut()), stage.grid_mut(id))
	else {
		return;
	};
	let now = term.screen().display_offset();
	let delta = offset as i64 - now as i64;
	if delta == 0 {
		return;
	}
	grid.scroll_by(ui, term, i32::try_from(delta).unwrap_or(i32::MAX));
	crate::view::widgets::sync(app);
}
