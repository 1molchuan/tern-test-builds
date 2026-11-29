//! The Last command widget's card: what the focused shell runs, or how its
//! last command ended, and what it ran before, with the next step at hand.
//!
//! - Running: a live dot (gray while its program rests between turns), the
//!   elapsed time ticking in the head, the command line; when it started, how
//!   long it runs and whether it works or the progress it reports (also a
//!   gauge). The foot interrupts it (^C) or shows where its output starts.
//! - Ended: a check, or a cross naming how it ended (`Failed`, `Interrupted`,
//!   `Killed`, `Command not found` …), and how long ago; the command line; its
//!   exit status (with the signal's name), its duration and the time it
//!   finished. The foot runs it again, scrolls the pane to its output, and
//!   copies the command or its output.
//! - Earlier: the commands before it (a pane keeps its last
//!   [`RAN`](crate::session::RAN), [`Pane::ran`]), newest first: how each
//!   ended, how long it took and how long ago. A click scrolls the pane to its
//!   output while the scrollback keeps it; on hover a row offers to run it
//!   again or copy it.
//!
//! A block that is not a terminal (an image, whose pixel readout the widget
//! shows) gets the plain card. Nothing ran yet, the widget is blank and
//! hidden, so no card shows.
//!
//! While it shows, a tick has the bar read again every second as a command
//! runs (its elapsed time), else every [`IDLE_TICK_MS`] (the ages).
//!
//! Its look: `styles/cards/run.css` (`.wgc-run-*`).

use std::{cell::Cell, rc::Rc, time::Duration};

use jiff::Timestamp;
use stencil_i18n::tr;
use stencil_kit::{DotState, StatusDot};
use stencil_term::ProgressState;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, EventKind, NodeId, Ui, ui};

use super::{Card, Plain, Tern};
use crate::{
	session::{Pane, Ran, duration},
	view::widgets::face::Cx,
	widgets::{Builtin, Placed},
};

/// How often (ms) the card reads again while a command runs.
const RUN_TICK_MS: u32 = 1_000;
/// How often (ms) the card reads again otherwise: the ages it tells.
const IDLE_TICK_MS: u32 = 15_000;
/// Readline's end of line then kill to its start: clears what is typed on
/// the prompt before a command runs again (zsh's ZLE and bash's readline
/// alike).
const CLEAR_LINE: &[u8] = b"\x05\x15";

/// The Last command widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(RunCard {
		plain:  Plain::new(Placed::new(Builtin::Run.id())),
		model:  None,
		parts:  None,
		shown:  None,
		ticker: Ticker::default(),
	})
}

/// The card: the model it last read, and the parts it drew it into.
struct RunCard {
	/// The plain card, for a block that is not a terminal.
	plain:  Plain,
	/// What it read last.
	model:  Option<Model>,
	/// The skeleton, once mounted (not while the plain card shows).
	parts:  Option<Parts>,
	/// What the head's badge shows (its glyph remounts only on a change).
	shown:  Option<Badge>,
	/// Has the bar read again while the card shows.
	ticker: Ticker,
}

/// What the card shows.
#[derive(Clone, Debug, PartialEq)]
enum Model {
	/// Not a terminal (an image's readout), or nothing ran yet: the plain
	/// card.
	Other,
	/// A shell: what it runs or ran last, and before.
	Shell(Shell),
}

/// A shell pane's commands.
#[derive(Clone, Debug, PartialEq)]
struct Shell {
	/// What it runs now, or ran last.
	now:     Now,
	/// The commands before the last, newest first.
	earlier: Vec<Past>,
	/// The shell waits at its prompt: a command may run again.
	ready:   bool,
}

/// The head of a shell's card.
#[derive(Clone, Debug, PartialEq)]
enum Now {
	/// A command runs.
	Running(Live),
	/// The last command ended.
	Ended(Past),
}

/// A running command.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Live {
	/// Its command line (empty when the shell sent none).
	line:     String,
	/// When it started (`14:02:11`).
	started:  String,
	/// How long it runs (`1:05`).
	elapsed:  String,
	/// Its program works (rather than resting between turns).
	busy:     bool,
	/// The progress it reports.
	progress: Option<(ProgressState, u8)>,
	/// Its output's start is in the scrollback.
	output:   bool,
}

/// A command that ended.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Past {
	/// Its command line.
	line:   String,
	/// Its exit status.
	status: i32,
	/// How long it ran (`412ms`).
	took:   String,
	/// When it finished (`14:02:11`).
	at:     String,
	/// How long ago (`3m`, `now`).
	ago:    String,
	/// Where its output starts ([`Finished::row`]), while the scrollback
	/// keeps it.
	row:    Option<u64>,
}

/// How a command's ending reads: its color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
	/// It succeeded.
	Ok,
	/// Someone stopped it (^C, a closed pipe, a hangup).
	Warn,
	/// It failed or crashed.
	Bad,
}

impl Tone {
	/// The `data-tone` value.
	const fn attr(self) -> &'static str {
		match self {
			Self::Ok => "ok",
			Self::Warn => "warn",
			Self::Bad => "bad",
		}
	}

	/// The mark it wears.
	const fn icon(self) -> Icon {
		match self {
			Self::Ok => Icon::Check,
			Self::Warn => Icon::Stop,
			Self::Bad => Icon::X,
		}
	}
}

/// What the head's badge shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Badge {
	/// A dot: a command runs (`live`: and works).
	Dot(bool),
	/// How the last command ended.
	End(Tone),
}

/// The card's nodes.
#[derive(Clone, Copy, Debug)]
struct Parts {
	/// The head's badge.
	badge:    NodeId,
	/// The head's title.
	title:    NodeId,
	/// The head's meta (the age, the elapsed time).
	meta:     NodeId,
	/// The command line.
	line:     NodeId,
	/// The facts under it, three label/value cells: their labels.
	keys:     [NodeId; 3],
	/// The cells' values.
	vals:     [NodeId; 3],
	/// The progress gauge.
	meter:    NodeId,
	/// Its fill.
	fill:     NodeId,
	/// The earlier commands' section.
	sec:      NodeId,
	/// Its count.
	count:    NodeId,
	/// Its rows.
	list:     NodeId,
	/// Run again.
	again:    NodeId,
	/// Interrupt.
	stop:     NodeId,
	/// Show output.
	output:   NodeId,
	/// Copy the output.
	copy_out: NodeId,
}

impl Parts {
	/// Mounts the skeleton into `body`, wiring the foot's buttons.
	fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Self {
		let r = ui!(ui, body =>
			<div class="wgc-head">
				<span ref=badge class="wgc-ico wgc-run-badge" aria-hidden="true"/>
				<span ref=title class="wgc-title"/>
				<span ref=meta class="wgc-meta"/>
			</div>
		);
		let c = ui!(ui, body =>
			<div class="wgc-run-cmd">
				<span class="wgc-run-ps" aria-hidden="true">{"❯"}</span>
				<span ref=line class="wgc-run-line"/>
			</div>
		);
		let s = ui!(ui, body =>
			<div class="wgc-run-stats">
				<div class="wgc-run-stat"><span ref=k0 class="wgc-run-sk"/><span ref=v0 class="wgc-run-sv"/></div>
				<div class="wgc-run-stat"><span ref=k1 class="wgc-run-sk"/><span ref=v1 class="wgc-run-sv"/></div>
				<div class="wgc-run-stat"><span ref=k2 class="wgc-run-sk"/><span ref=v2 class="wgc-run-sv"/></div>
			</div>
		);
		let m = ui!(ui, body =>
			<div class="wgc-meter wgc-run-meter" aria-hidden="true"><span ref=fill class="wgc-fill"/></div>
		);
		let e = ui!(ui, body =>
			<div class="wgc-sec wgc-run-earlier">
				<div class="wgc-sh"><span>{"Earlier in this pane"}</span><span ref=count class="wgc-run-count"/></div>
				<div ref=list class="wgc-run-list" role="list"/>
			</div>
		);
		let f = ui!(ui, body =>
			<div class="wgc-foot">
				<button ref=copy class="wgc-act" aria-label={tr!("widgets.cards_run.copy_command")} title={tr!("widgets.cards_run.copy_command")}><i:copy/></button>
				<button ref=copy_out class="wgc-act" aria-label={tr!("widgets.cards_run.copy_output")} title={tr!("widgets.cards_run.copy_output")}><i:clipboard/></button>
				<span class="wgc-hint"/>
				<button ref=output class="wgc-btn" title={tr!("widgets.cards_run.scroll_the_pane_to_where_its_output_starts")}><i:corner-down-right/><span>{"Show output"}</span></button>
				<button ref=again class="wgc-btn" title={tr!("widgets.cards_run.type_the_command_on_the_prompt_again_and_run_it")}><i:repeat/><span>{"Run again"}</span></button>
				<button ref=stop class="wgc-btn danger" title={tr!("widgets.cards_run.send_c_to_the_program")}><i:stop/><span>{"Interrupt"}</span><span class="wgc-run-kbd">{"⌃C"}</span></button>
			</div>
		);
		ui.on(f.again, EventKind::Click, |app: &mut Tern, _: &mut Event| {
			let last = app
				.session
				.focused()
				.and_then(|p| last_line(p).map(|l| (p.id, l)));
			if let Some((pane, line)) = last {
				run_again(app, pane, &line);
			}
		});
		ui.on(f.stop, EventKind::Click, |app: &mut Tern, _: &mut Event| interrupt(app));
		ui.on(f.output, EventKind::Click, |app: &mut Tern, _: &mut Event| {
			let at = app.session.focused().and_then(|p| {
				let row = if p.commands.running.is_some() {
					p.commands.run_mark.and_then(|(_, row)| row)
				} else {
					p.commands.ran.front().and_then(|r| r.row)
				};
				row.map(|row| (p.id, row))
			});
			if let Some((pane, row)) = at {
				show_output(app, pane, row);
			}
		});
		ui.on(f.copy, EventKind::Click, |app: &mut Tern, _: &mut Event| {
			let line = app.session.focused().and_then(|p| {
				p.commands
					.running
					.as_ref()
					.map(|r| r.line.clone())
					.filter(|l| !l.trim().is_empty())
					.or_else(|| last_line(p))
			});
			if let Some(line) = line {
				copy_command(app, &line);
			}
		});
		ui.on(f.copy_out, EventKind::Click, |app: &mut Tern, _: &mut Event| copy_output(app));
		Self {
			badge:    r.badge,
			title:    r.title,
			meta:     r.meta,
			line:     c.line,
			keys:     [s.k0, s.k1, s.k2],
			vals:     [s.v0, s.v1, s.v2],
			meter:    m.root,
			fill:     m.fill,
			sec:      e.root,
			count:    e.count,
			list:     e.list,
			again:    f.again,
			stop:     f.stop,
			output:   f.output,
			copy_out: f.copy_out,
		}
	}
}

impl Card for RunCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let model = read(cx);
		// The plain card reads only while it stands in.
		let plain = matches!(model, Model::Other) && self.plain.read(cx);
		let changed = self.model.as_ref() != Some(&model) || plain;
		self.model = Some(model);
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let Some(Model::Shell(shell)) = &self.model else {
			// The plain card draws afresh into the emptied card.
			self.parts = None;
			self.shown = None;
			self.ticker.pace(ui, None);
			ui.remove_attr(body, "data-state");
			self.plain.paint(ui, body);
			return;
		};
		let p = *self.parts.get_or_insert_with(|| {
			ui.clear_children(body);
			Parts::mount(ui, body)
		});
		let state = match &shell.now {
			Now::Running(_) => "running",
			Now::Ended(_) => "ended",
		};
		ui.set_attr(body, "data-state", state);
		match &shell.now {
			Now::Running(live) => {
				badge(ui, p.badge, &mut self.shown, Badge::Dot(live.busy));
				ui.set_text(p.title, &tr!("widgets.cards_run.running"));
				ui.set_text(p.meta, &live.elapsed);
				line_into(ui, p.line, &live.line);
				let state = match live.progress {
					Some((ProgressState::Set | ProgressState::Error | ProgressState::Paused, pct)) => {
						format!("{pct}%")
					},
					_ if live.busy => String::from(tr!("widgets.cards_run.working")),
					_ => String::from(tr!("widgets.cards_run.waiting")),
				};
				let cells = [
					(tr!("widgets.cards_run.started"), live.started.as_str()),
					(tr!("widgets.cards_run.elapsed"), live.elapsed.as_str()),
					(
						if live.progress.is_some() {
							tr!("widgets.cards_run.progress")
						} else {
							tr!("widgets.cards_run.state")
						},
						state.as_str(),
					),
				];
				stats_into(ui, &p, &cells, None);
				progress_into(ui, &p, live.progress);
			},
			Now::Ended(past) => {
				let (word, tone) = verdict(past.status);
				badge(ui, p.badge, &mut self.shown, Badge::End(tone));
				ui.set_text(p.title, &word);
				let ago = if past.ago == "now" {
					tr!("widgets.cards_run.just_now").into_owned()
				} else {
					tr!("widgets.cards_run.ago", value = stencil_i18n::Arg::display(&past.ago))
				};
				ui.set_text(p.meta, &ago);
				line_into(ui, p.line, &past.line);
				let exit = exit_text(past.status);
				let cells = [
					(tr!("widgets.cards_run.exit_status"), exit.as_str()),
					(tr!("widgets.cards_run.duration"), past.took.as_str()),
					(tr!("widgets.cards_run.finished"), past.at.as_str()),
				];
				stats_into(ui, &p, &cells, Some(tone));
				progress_into(ui, &p, None);
			},
		}
		let running = matches!(shell.now, Now::Running(_));
		let output = match &shell.now {
			Now::Running(live) => live.output,
			Now::Ended(past) => past.row.is_some(),
		};
		let again =
			matches!(&shell.now, Now::Ended(past) if shell.ready && !past.line.trim().is_empty());
		for (node, hidden) in
			[(p.again, !again), (p.stop, !running), (p.output, !output), (p.copy_out, running)]
		{
			ui.set_attr(node, "hidden", hidden);
		}
		earlier_into(ui, &p, &shell.earlier, shell.ready);
		self
			.ticker
			.pace(ui, Some(if running { RUN_TICK_MS } else { IDLE_TICK_MS }));
	}
}

/// What the card shows now.
fn read(cx: &Cx<'_>) -> Model {
	let app = cx.app;
	// No pane, or nothing ran yet: the widget is blank and its card goes;
	// till then the plain card stands in.
	let Some(pane) = cx.facts.and_then(|f| app.session.pane(f.pane)) else {
		return Model::Other;
	};
	let Some(term) = pane.term.as_ref() else {
		return Model::Other;
	};
	let screen = term.screen();
	// A row is in reach while the scrollback still holds it.
	let kept = screen
		.lines_pushed()
		.saturating_sub(screen.history_len() as u64);
	let reach = |row: Option<u64>| row.filter(|&r| r >= kept);
	let past = |f: &Ran| Past {
		line:   f.line.trim().to_owned(),
		status: f.status,
		took:   duration(f.took),
		at:     clock_time(f.at),
		ago:    ago(f.at, cx.now),
		row:    reach(f.row),
	};
	// The pane's history, else (a last command set outside the shell's
	// reports) that one, its time unknown: now.
	let last = pane.commands.ran.front().map(past).or_else(|| {
		pane.commands.last.as_ref().map(|l| {
			past(&Ran {
				line:   l.line.clone(),
				status: l.status,
				took:   l.took,
				at:     cx.now,
				row:    None,
			})
		})
	});
	let (now, skip) = match (&pane.commands.running, last) {
		(Some(run), _) => {
			let (at, row) = pane.commands.run_mark.unwrap_or((cx.now, None));
			let live = Live {
				line:     run.line.trim().to_owned(),
				started:  clock_time(at),
				elapsed:  elapsed(stencil_time::clock::since(run.started)),
				busy:     pane.busy(),
				progress: pane.progress(),
				output:   reach(row).is_some(),
			};
			// While a command runs, the last one is history too.
			(Now::Running(live), 0)
		},
		(None, Some(last)) => (Now::Ended(last), 1),
		(None, None) => return Model::Other,
	};
	let earlier = pane
		.commands
		.ran
		.iter()
		.skip(skip)
		.filter(|f| !f.line.trim().is_empty())
		.take(crate::session::RAN - 1)
		.map(past)
		.collect();
	let ready = pane.commands.running.is_none() && pane.exited.is_none();
	Model::Shell(Shell { now, earlier, ready })
}

/// Shows `kind` in the head's badge `node`, remounting its glyph only when
/// it differs from what it `shown`.
fn badge(ui: &mut Ui<Tern>, node: NodeId, shown: &mut Option<Badge>, kind: Badge) {
	if *shown == Some(kind) {
		return;
	}
	*shown = Some(kind);
	let key = match kind {
		Badge::Dot(true) => "live",
		Badge::Dot(false) => "rest",
		Badge::End(tone) => tone.attr(),
	};
	ui.set_attr(node, "data-tone", key);
	ui.clear_children(node);
	match kind {
		Badge::Dot(live) => {
			let state = if live { DotState::Live } else { DotState::Idle };
			StatusDot::new(state).mount(ui, node);
		},
		Badge::End(tone) => {
			Component::<Tern>::mount(tone.icon(), ui, node);
		},
	}
}

/// Shows command line `line` in `node`; an empty one says the shell sent
/// none.
fn line_into(ui: &mut Ui<Tern>, node: NodeId, line: &str) {
	let none = line.is_empty();
	ui.toggle_class(node, "none", none);
	ui.set_text(
		node,
		&if none {
			tr!("widgets.cards_run.the_shell_did_not_report_the_command_line")
		} else {
			std::borrow::Cow::Borrowed(line)
		},
	);
	ui.set_attr(node, "title", line.to_owned());
}

/// Shows the three facts `cells` under the command line, the first value in
/// `tone` (the exit status).
fn stats_into(
	ui: &mut Ui<Tern>,
	p: &Parts,
	cells: &[(std::borrow::Cow<'static, str>, &str); 3],
	tone: Option<Tone>,
) {
	for (i, (k, v)) in cells.iter().enumerate() {
		ui.set_text(p.keys[i], k);
		ui.set_text(p.vals[i], v);
	}
	match tone {
		Some(tone) => ui.set_attr(p.vals[0], "data-tone", tone.attr()),
		None => ui.remove_attr(p.vals[0], "data-tone"),
	}
}

/// Shows the progress a running program reports in the gauge, hidden
/// without one; an indeterminate one sweeps.
fn progress_into(ui: &mut Ui<Tern>, p: &Parts, progress: Option<(ProgressState, u8)>) {
	ui.set_attr(p.meter, "hidden", progress.is_none());
	let Some((state, pct)) = progress else {
		return;
	};
	let indeterminate = state == ProgressState::Indeterminate;
	ui.toggle_class(p.meter, "sweep", indeterminate);
	match state {
		ProgressState::Error => ui.set_attr(p.meter, "data-level", "bad"),
		ProgressState::Paused => ui.set_attr(p.meter, "data-level", "warn"),
		_ => ui.remove_attr(p.meter, "data-level"),
	}
	let width = if indeterminate {
		32.0
	} else {
		f32::from(pct.min(100))
	};
	ui.style(p.fill).var("--v", width / 100.0);
}

/// Fills the earlier commands' list with `earlier` (hidden when there are
/// none); `ready`: the shell waits at its prompt, so a row may run again.
fn earlier_into(ui: &mut Ui<Tern>, p: &Parts, earlier: &[Past], ready: bool) {
	ui.set_attr(p.sec, "hidden", earlier.is_empty());
	ui.set_text(p.count, &earlier.len().to_string());
	let list = p.list;
	ui.clear_children(list);
	for past in earlier {
		let (word, tone) = verdict(past.status);
		let code = if past.status == 0 {
			String::new()
		} else {
			past.status.to_string()
		};
		let title = format!("{} · {word} · {} · {}", past.line, past.took, past.at);
		let r = ui!(ui, list =>
			<div class="wgc-run-row" role="listitem" data-tone={tone.attr()} title={title}>
				<span ref=mark class="wgc-run-mark" aria-hidden="true"/>
				<span class="wgc-run-rl">{past.line.clone()}</span>
				<span ref=code class="wgc-run-code">{code}</span>
				<span class="wgc-run-took">{past.took.clone()}</span>
				<span class="wgc-run-ago">{past.ago.clone()}</span>
				<span class="wgc-run-tools">
					<button ref=again class="wgc-act" aria-label={tr!("widgets.cards_run.run_again")} title={tr!("widgets.cards_run.run_again")}><i:repeat/></button>
					<button ref=copy class="wgc-act" aria-label={tr!("widgets.cards_run.copy_command")} title={tr!("widgets.cards_run.copy_command")}><i:copy/></button>
				</span>
			</div>
		);
		Component::<Tern>::mount(tone.icon(), ui, r.mark);
		ui.set_attr(r.code, "hidden", past.status == 0);
		ui.set_attr(r.again, "hidden", !ready);
		if let Some(row) = past.row {
			ui.add_class(r.root, "jumps");
			ui.on(r.root, EventKind::Click, move |app: &mut Tern, _: &mut Event| {
				if let Some(pane) = app.session.focus_id() {
					show_output(app, pane, row);
				}
			});
		}
		let line = past.line.clone();
		ui.on(r.again, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			if let Some(pane) = app.session.focus_id() {
				run_again(app, pane, &line);
			}
		});
		let line = past.line.clone();
		ui.on(r.copy, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			copy_command(app, &line);
		});
	}
}

/// Pane `p`'s last command line, unless empty.
fn last_line(p: &Pane) -> Option<String> {
	p.commands
		.last
		.as_ref()
		.map(|l| l.line.trim().to_owned())
		.filter(|l| !l.is_empty())
}

/// Puts `line` on pane `pane`'s prompt in place of what is typed there and
/// runs it, when its shell waits at the prompt.
fn run_again(app: &mut Tern, pane: u64, line: &str) {
	let Some(p) = app.session.pane_mut(pane) else {
		return;
	};
	if p.commands.running.is_some() || p.exited.is_some() {
		return;
	}
	let Some(term) = p.term.as_mut() else {
		return;
	};
	tracing::debug!(pane, "run card runs a command again");
	term.write(CLEAR_LINE);
	// Pasted, so a command of several lines arrives whole.
	term.paste(line, Vec::new());
	term.write(b"\r");
	crate::view::widgets::sync(app);
}

/// Sends ^C to the focused pane's program.
fn interrupt(app: &mut Tern) {
	let Some(pane) = app.session.focus_id() else {
		return;
	};
	if let Some(term) = app.session.pane_mut(pane).and_then(|p| p.term.as_mut()) {
		tracing::debug!(pane, "run card interrupts the command");
		term.write(b"\x03");
	}
	crate::view::widgets::sync(app);
}

/// Scrolls pane `pane` back to the command whose output starts at absolute
/// row `row` (its command line on the view's top row), or to the live
/// screen when that holds it.
fn show_output(app: &mut Tern, pane: u64, row: u64) {
	let Tern { ui, session, stage, .. } = app;
	let (Some(term), Some(grid)) =
		(session.pane_mut(pane).and_then(|p| p.term.as_mut()), stage.grid_mut(pane))
	else {
		return;
	};
	let screen = term.screen();
	// The command line sits on the row above its output.
	let top = row.saturating_sub(1);
	let back = screen
		.lines_pushed()
		.saturating_sub(top)
		.min(screen.history_len() as u64);
	let delta =
		i64::try_from(back).unwrap_or(i64::MAX) - i64::try_from(screen.display_offset()).unwrap_or(0);
	let delta = i32::try_from(delta).unwrap_or(if delta < 0 { i32::MIN } else { i32::MAX });
	if delta != 0 {
		grid.scroll_by(ui, term, delta);
	}
	app.render();
}

/// Puts command line `line` on the clipboard.
fn copy_command(app: &mut Tern, line: &str) {
	app.ui.copy(line.to_owned());
	stencil_kit::toast(&mut app.ui, &tr!("widgets.cards_run.copied"), line);
}

/// Puts the focused pane's last command's output on the clipboard.
fn copy_output(app: &mut Tern) {
	let text = app
		.session
		.focused()
		.and_then(|p| p.term.as_ref())
		.and_then(|t| t.screen().last_command_output())
		.filter(|t| !t.trim().is_empty());
	match text {
		Some(text) => {
			let lines = xutf::lines_str(text.trim_end(), xutf::LineEnds::Lf).count();
			let sub = tr!("widgets.cards_run.lines_of_output", lines = lines);
			app.ui.copy(text);
			stencil_kit::toast(&mut app.ui, &tr!("widgets.cards_run.copied"), &sub);
		},
		None => stencil_kit::toast(
			&mut app.ui,
			&tr!("widgets.cards_run.no_output_to_copy"),
			&tr!("widgets.cards_run.the_command_printed_nothing"),
		),
	}
}

/// How a command that ended with `status` reads: a word and its tone.
fn verdict(status: i32) -> (std::borrow::Cow<'static, str>, Tone) {
	match status {
		0 => (tr!("widgets.cards_run.succeeded"), Tone::Ok),
		126 => (tr!("widgets.cards_run.not_executable"), Tone::Bad),
		127 => (tr!("widgets.cards_run.command_not_found"), Tone::Bad),
		129 => (tr!("widgets.cards_run.hung_up"), Tone::Warn),
		130 => (tr!("widgets.cards_run.interrupted"), Tone::Warn),
		131 => (tr!("widgets.cards_run.quit"), Tone::Warn),
		134 => (tr!("widgets.cards_run.aborted"), Tone::Bad),
		137 => (tr!("widgets.cards_run.killed"), Tone::Bad),
		132 | 136 | 139 => (tr!("widgets.cards_run.crashed"), Tone::Bad),
		141 => (tr!("widgets.cards_run.broken_pipe"), Tone::Warn),
		143 => (tr!("widgets.cards_run.terminated"), Tone::Warn),
		_ => (tr!("widgets.cards_run.failed"), Tone::Bad),
	}
}

/// The signal a shell's status above 128 names (the same numbers on macOS
/// and Linux).
const fn signal(status: i32) -> Option<&'static str> {
	Some(match status.wrapping_sub(128) {
		1 => "SIGHUP",
		2 => "SIGINT",
		3 => "SIGQUIT",
		4 => "SIGILL",
		5 => "SIGTRAP",
		6 => "SIGABRT",
		8 => "SIGFPE",
		9 => "SIGKILL",
		11 => "SIGSEGV",
		13 => "SIGPIPE",
		14 => "SIGALRM",
		15 => "SIGTERM",
		_ => return None,
	})
}

/// An exit status as the card says it: `1`, `130 · SIGINT`.
fn exit_text(status: i32) -> String {
	match signal(status) {
		Some(name) => format!("{status} · {name}"),
		None => status.to_string(),
	}
}

/// A running command's elapsed time, as a stopwatch: `0:07`, `12:30`,
/// `1:02:03`.
fn elapsed(d: Duration) -> String {
	let s = d.as_secs();
	if s < 3_600 {
		format!("{}:{:02}", s / 60, s % 60)
	} else {
		format!("{}:{:02}:{:02}", s / 3_600, s / 60 % 60, s % 60)
	}
}

/// How long before `now` `at` was: `now` under a minute, then `3m`, `2h`,
/// `4d`.
fn ago(at: Timestamp, now: Timestamp) -> String {
	let s = now.duration_since(at).as_secs().max(0);
	match s {
		0..60 => String::from("now"),
		60..3_600 => tr!("widgets.cards_run.m", value = stencil_i18n::Arg::display(&(s / 60))),
		3_600..86_400 => tr!("widgets.cards_run.h", value = stencil_i18n::Arg::display(&(s / 3_600))),
		_ => tr!("widgets.cards_run.d", value = stencil_i18n::Arg::display(&(s / 86_400))),
	}
}

/// `at` on the clock (`14:02:11`): in UTC while the harness pins the clock,
/// so shots match everywhere, as the Clock widget tells it.
fn clock_time(at: Timestamp) -> String {
	let tz = if stencil_time::clock::pinned().is_some() {
		jiff::tz::TimeZone::UTC
	} else {
		jiff::tz::TimeZone::system()
	};
	at.to_zoned(tz).strftime("%H:%M:%S").to_string()
}

/// Has the bar read again at a pace while the card shows: each pace a chain
/// of timers sharing a cell, which a new pace or the card going zeroes.
#[derive(Default)]
struct Ticker {
	/// The running chain's pace (ms); 0 stops it.
	pace: Option<Rc<Cell<u32>>>,
}

impl Ticker {
	/// Reads again every `ms` from now on (`None`: no more).
	fn pace(&mut self, ui: &mut Ui<Tern>, ms: Option<u32>) {
		let now = self.pace.as_ref().map(|c| c.get());
		if now == ms {
			return;
		}
		self.stop();
		let Some(ms) = ms else {
			return;
		};
		let cell = Rc::new(Cell::new(ms));
		self.pace = Some(Rc::clone(&cell));
		ui.after(f64::from(ms), move |app: &mut Tern| tick(app, cell));
	}

	/// Ends the running chain.
	fn stop(&mut self) {
		if let Some(cell) = self.pace.take() {
			cell.set(0);
		}
	}
}

impl Drop for Ticker {
	fn drop(&mut self) {
		self.stop();
	}
}

/// A tick: the bar (and so the card) reads again, and the next is due,
/// unless the chain `pace` belongs to ended.
fn tick(app: &mut Tern, pace: Rc<Cell<u32>>) {
	let ms = pace.get();
	if ms == 0 {
		return;
	}
	crate::view::widgets::sync(app);
	app.ui
		.after(f64::from(ms), move |app: &mut Tern| tick(app, pace));
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn run_card_names_how_commands_ended() {
		let (word, tone) = verdict(0);
		assert_eq!((word.as_ref(), tone), ("Succeeded", Tone::Ok));
		assert_eq!(verdict(1).0, "Failed");
		assert_eq!(exit_text(1), "1");
		assert_eq!(exit_text(130), "130 · SIGINT");
		let (word, tone) = verdict(130);
		assert_eq!((word.as_ref(), tone), ("Interrupted", Tone::Warn));
		assert_eq!(exit_text(137), "137 · SIGKILL");
		assert_eq!(exit_text(200), "200");
		assert_eq!(elapsed(Duration::from_secs(7)), "0:07");
		assert_eq!(elapsed(Duration::from_secs(3_723)), "1:02:03");
	}
}
