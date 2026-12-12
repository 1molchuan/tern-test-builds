//! The native prompt of shell panes.
//!
//! The shell's own line editor edits every line ([`stencil_term::bridge`]);
//! Tern draws the header row of prompt segments above the editor's input
//! row, and answers a `?` line with Ask under it.
//!
//! The grid keeps each header and submitted command with its output. Ask is
//! the only element, anchored under the shell's input row
//! ([`stencil_termview::Grid::mount_prompt`]).

#[cfg(desktop)]
use std::hash::{Hash, Hasher};
use std::{fmt::NumBuffer, sync::Arc};

use stencil_prompt::{Context as PromptContext, Dir, Layout, Profile, Values, Vcs, icon_glyph};
use stencil_term::{Attrs, BridgeReady, Color, Pen, PromptBar, PromptPart, bridge};
use stencil_ui::{EventKind, Key, KeyPress, Modifiers, NodeId, Ui, ui};

use super::Tern;
use crate::{gitinfo::Reading, session::Session};

/// A shell pane's native prompt: the header it last drew and its Ask.
pub struct NativePrompt {
	/// `.tn-np`, under the shell's input row; hidden without an Ask.
	root:      NodeId,
	/// Fixed working rim around the scrollable Ask transcript.
	ask_frame: NodeId,
	ask_el:    NodeId,
	/// The shell runs the native prompt: a header shows or will.
	active:    bool,
	/// Startup files still load; the header shows as a preview.
	starting:  bool,
	/// Engine results are immutable. Reformat only on a new publication,
	/// command or layout, never on a cursor blink.
	values:    Option<Arc<Values>>,
	shown:     Option<(u64, u64, Option<u64>)>,
	/// The pane's Ask, from its last `?` line.
	ask:       Option<AskPanel>,
	/// The pane's command generation its Ask was asked in: a command
	/// started since ends it.
	ask_gen:   u64,
	/// Enter takes Ask's proposal: nothing went to the shell since the
	/// question it answers.
	armed:     bool,
	/// When this stretch of the shell not reading keys first held typing
	/// ([`holds`], document ms): it holds for [`HOLD_MS`] from then at most
	/// ([`STARTUP_HOLD_MS`] while startup files load: whether they did).
	waits:     Option<(f64, bool)>,
	/// The native prompt was turned off while the shell's editor did not
	/// read keys: it leaves once it does ([`exit_raw_bridges`]).
	leaving:   bool,
}

/// How long typing waits at most for the shell's editor to read it
/// ([`holds`]), in ms. A shell's hooks and prompt take a few ms; one that
/// takes longer is reading the keys some other way (a hook's `read`, a
/// nested shell's own prompt), so they go to it after this second.
const HOLD_MS: f64 = 1000.0;

/// [`HOLD_MS`] while startup files load under the preview, in ms: they
/// take seconds, and keys that reach the terminal before the editor reads
/// echo raw above the first prompt and lose their Return in some editors.
/// A shell that turns out to run no native prompt (`tbr;q`), output from
/// the files, a password read, Ctrl+C or Ctrl+D let them go at once.
const STARTUP_HOLD_MS: f64 = 10_000.0;

impl NativePrompt {
	/// Mounts the Ask anchor inside the grid's scrolling cell layer.
	pub fn mount(ui: &mut Ui<Tern>, parent: NodeId) -> (NodeId, Self) {
		let r = ui!(ui, parent =>
			<div class="tn-np" hidden>
				<div ref=ask_frame class="tn-np-ask-frame">
					<div class="tn-np-ask-bloom" aria-hidden="true"/>
					<div ref=ask class="tn-np-ask" role="status"/>
				</div>
			</div>
		);
		// The pane already claims this press in capture. The grid must
		// not turn a click in Ask into a cell selection.
		ui.on(r.root, EventKind::PointerDown, |_: &mut Tern, ev| ev.stop());
		(r.root, Self {
			root:      r.root,
			ask_frame: r.ask_frame,
			ask_el:    r.ask,
			active:    false,
			starting:  false,
			values:    None,
			shown:     None,
			ask:       None,
			ask_gen:   0,
			armed:     false,
			waits:     None,
			leaving:   false,
		})
	}
}

/// The native prompt was turned off: every shell of this process running
/// it leaves it for its own prompt (`Screen::bridge_leave_frame`).
///
/// It does now when its editor reads keys, else once it does
/// ([`leave_bridges`]: a command runs, startup files load, the next prompt
/// is on its way). A daemon's shells are its own to tell
/// (`Request::NativePrompt`), once.
pub fn exit_raw_bridges(app: &mut Tern) {
	for pane in &app.session.panes {
		if pane.term.as_ref().is_some_and(|term| !term.is_remote())
			&& let Some(np) = app.stage.native_prompt_mut(pane.id)
		{
			np.leaving = true;
		}
	}
	leave_bridges(app);
}

/// Has each shell [`exit_raw_bridges`] left waiting leave once its editor
/// reads keys; turned back on, none leaves.
fn leave_bridges(app: &mut Tern) {
	let native_on = app.session.settings.native_prompt;
	for pane in &mut app.session.panes {
		let Some(np) = app.stage.native_prompt_mut(pane.id).filter(|np| np.leaving) else {
			continue;
		};
		let Some(term) = pane.term.as_mut().filter(|_| !native_on) else {
			np.leaving = false;
			continue;
		};
		if term.screen().bridge_ready() {
			np.leaving = false;
			let frame = term.screen().bridge_leave_frame();
			term.write(&frame);
		}
	}
}

/// Whether grid `id` holds typing for its shell.
///
/// It does while startup files load under the preview, or while the shell
/// prepares its next prompt (hooks run, the editor draws): keys typed then
/// would echo before the prompt or reach a hook. They go once the editor
/// reads ([`stencil_termview::release_ready`]), or [`HOLD_MS`] after the
/// first was held ([`STARTUP_HOLD_MS`] while startup files load): the
/// shell is waiting for them some other way. A password read is never
/// held.
pub fn holds(app: &mut Tern, id: u64) -> bool {
	let term = app.session.pane(id).and_then(|p| p.term.as_ref());
	let waiting = app.session.settings.native_prompt && term.is_some_and(waits_for_editor);
	// Until the first report: then the files ran, its prompt is on its way.
	let starting = term.is_some_and(|term| {
		let screen = term.screen();
		screen.bridge_starting().is_some() && !screen.bridge_active()
	});
	let now = app.ui.now;
	let Some(np) = app.stage.native_prompt_mut(id) else {
		return false;
	};
	if !waiting {
		np.waits = None;
		return false;
	}
	// The startup files ran: the first prompt gets its own wait.
	if np.waits.is_some_and(|(_, during)| during != starting) {
		np.waits = None;
	}
	let (since, _) = *np.waits.get_or_insert((now, starting));
	let until = since + if starting { STARTUP_HOLD_MS } else { HOLD_MS };
	if now >= until {
		return false;
	}
	// The held keys go then even if nothing else draws a frame.
	app.ui.wake_at(until);
	true
}

/// Whether `term`'s shell is about to read keys with its editor but does
/// not yet: its startup files load, or it prepares its next prompt. Not
/// while a program reads a password.
fn waits_for_editor(term: &stencil_term::Terminal) -> bool {
	let screen = term.screen();
	(screen.bridge_starting().is_some() || screen.bridge_pending()) && !term.password_input()
}

/// Draws every shell pane's header: the segments for its prompt (the startup
/// preview while its files load), and drops an Ask whose prompt is gone.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("native_prompt_sync").entered();
	// A command ran since the question: its Ask is over, before any
	// question asked at the new prompt (the poll dropped those asked
	// before the command).
	let ran: Vec<u64> = app
		.session
		.panes
		.iter()
		.filter(|pane| {
			app.stage
				.native_prompt(pane.id)
				.is_some_and(|np| np.ask.is_some() && np.ask_gen != pane.commands.generation)
		})
		.map(|pane| pane.id)
		.collect();
	for pane in ran {
		dismiss_ask(app, pane);
	}
	for (pane, line) in app.session.out.take_asks() {
		asked(app, pane, &line);
	}
	leave_bridges(app);
	let native_on = app.session.settings.native_prompt;
	let layout = &app.session.settings.prompt_layout;
	let mut layout_key = None;
	let mut gone = Vec::new();
	let profile = crate::settings::prompt_profile();
	for pane in &mut app.session.panes {
		let Some(np) = app.stage.native_prompt_mut(pane.id) else {
			continue;
		};
		let term = pane.term.as_ref().filter(|_| native_on && pane.alive());
		let starting = term.is_some_and(|term| term.screen().bridge_starting().is_some());
		let framed = term.is_some_and(|term| {
			let screen = term.screen();
			screen.prompt_bar().is_some() && !screen.alt_screen()
		});
		if np.starting && !starting {
			np.shown = None;
		}
		// The editor reads (or no editor will): the next wait holds afresh.
		if !term.is_some_and(waits_for_editor) {
			np.waits = None;
		}
		np.starting = starting;
		let active = framed || starting;
		if np.active != active {
			np.active = active;
			if !active {
				np.shown = None;
				np.values = None;
				if np.ask.is_some() {
					gone.push(pane.id);
				}
			}
		}
		if !active {
			continue;
		}

		// The widget, sidebar and omp composer already follow this checkout.
		// Do not wait for the host's next prompt publication to show it.
		let git = if Session::reads_here(pane) {
			app.session.git.reading(&pane.dir.path)
		} else {
			None
		};
		let Some(term) = &mut pane.term else { continue };
		let key = (
			pane.commands.generation,
			*layout_key.get_or_insert_with(|| stencil_hash::hash(layout)),
			git.map(|reading| reading.revision),
		);
		let current = match (&np.values, &pane.prompt_values) {
			(Some(a), Some(b)) => Arc::ptr_eq(a, b),
			(None, None) => true,
			_ => false,
		};
		if np.shown == Some(key) && current {
			continue;
		}
		let ready = pane.bridge.ready();
		let cwd = ready
			.filter(|r| !r.cwd.is_empty())
			.map_or_else(|| pane.dir.path.to_string_lossy(), |r| r.cwd.as_str().into());
		let (left, right) = format_segments(layout, pane.prompt_values.as_deref(), ready, &cwd, git);
		let side = |segments: Vec<RenderedSegment>| {
			segments
				.into_iter()
				.map(|segment| segment.into_part(profile))
				.collect()
		};
		let bar = PromptBar { left: side(left), right: side(right) };
		np.shown = Some(key);
		np.values.clone_from(&pane.prompt_values);
		if np.starting {
			if let Some(grid) = app.stage.grid_mut(pane.id) {
				grid.preview_prompt(bar);
			}
		} else {
			term.screen_mut().set_prompt_bar(bar);
		}
	}
	// A command ran from that prompt: its Ask is done.
	for pane in gone {
		dismiss_ask(app, pane);
	}
	poll(app);
}

/// Polls every pane's active Ask session and re-renders it whenever it
/// received new frames or changed phase.
pub fn poll(app: &mut Tern) {
	#[cfg(desktop)]
	{
		let panes: Vec<u64> = app.stage.native_prompt_panes().collect();
		for pane in panes {
			let changed = app
				.stage
				.native_prompt_mut(pane)
				.and_then(|np| np.ask.as_mut())
				.is_some_and(|panel| match panel {
					AskPanel::Live { session, .. } => session.poll(),
					AskPanel::Error(_) => false,
				});
			if changed {
				render_ask(app, pane);
			}
		}
	}
	#[cfg(not(desktop))]
	{
		let _ = app;
	}
}

// ---------------------------------------------------------------------------
// `?` Ask
// ---------------------------------------------------------------------------

/// The shell's editor accepted `line` in `pane`. A `?` question (the shell
/// runs nothing for it, [`bridge::answer`]) starts Ask, or continues the one
/// still open there.
fn asked(app: &mut Tern, pane: u64, line: &str) {
	let Some(question) = bridge::ask(line).filter(|q| !q.is_empty()) else {
		return;
	};
	let generation = app.session.pane(pane).map_or(0, |p| p.commands.generation);
	if let Some(np) = app.stage.native_prompt_mut(pane) {
		np.ask_gen = generation;
		// Enter takes what answers this question, until anything else
		// goes to the shell ([`sending`]).
		np.armed = true;
	}
	#[cfg(desktop)]
	if app
		.stage
		.native_prompt_mut(pane)
		.and_then(|np| np.ask.as_mut())
		.is_some_and(|panel| match panel {
			AskPanel::Live { session, .. } if !session.is_done() => {
				session.submit(question);
				true
			},
			_ => false,
		}) {
		render_ask(app, pane);
		return;
	}
	start_ask(app, pane, question);
}

/// The focused pane, when it shows an Ask.
fn asking_pane(app: &Tern) -> Option<u64> {
	let pane = app.session.focus_id()?;
	app.stage
		.native_prompt(pane)
		.is_some_and(|np| np.ask.is_some())
		.then_some(pane)
}

/// Whether the focused pane shows an Ask, which Escape dismisses.
pub fn asking(app: &Tern) -> bool {
	asking_pane(app).is_some()
}

/// Escape over the focused pane's Ask dismisses it (stopping its work).
pub fn escape(app: &mut Tern) -> bool {
	let Some(pane) = asking_pane(app) else {
		return false;
	};
	dismiss_ask(app, pane);
	true
}

/// Whether the window takes `press` from the focused grid: Enter while its
/// Ask proposes a command and nothing was typed since.
pub fn takes(app: &Tern, press: &KeyPress) -> bool {
	press.key == Key::Enter && press.mods == Modifiers::default() && proposing(app).is_some()
}

/// Enter over an open proposal puts its command on the shell's line, to run
/// or edit. True when it did.
pub fn enter(app: &mut Tern, press: &KeyPress) -> bool {
	if !takes(app, press) {
		return false;
	}
	#[cfg(desktop)]
	if let Some(pane) = proposing(app) {
		accept_open_proposal(app, pane);
		return true;
	}
	false
}

/// The focused pane whose Ask has a proposal Enter would take.
fn proposing(app: &Tern) -> Option<u64> {
	let pane = asking_pane(app)?;
	let np = app.stage.native_prompt(pane)?;
	#[cfg(desktop)]
	if np.armed
		&& let Some(AskPanel::Live { session, .. }) = &np.ask
		&& matches!(session.phase(), stencil_ask::Phase::Deciding { .. })
	{
		return Some(pane);
	}
	let _ = np;
	None
}

/// Something went to pane `id`'s shell: Enter belongs to it again, even
/// over an open proposal.
pub fn sending(app: &mut Tern, id: u64) {
	if let Some(np) = app.stage.native_prompt_mut(id) {
		np.armed = false;
	}
}

fn start_ask(app: &mut Tern, pane: u64, question: &str) {
	#[cfg(desktop)]
	{
		let question = question.to_owned();
		let (dialect, last, status, cwd) = {
			let Some(p) = app.session.pane(pane) else {
				return;
			};
			let last = p.commands.last.as_ref().map(|f| f.line.clone());
			let status = p
				.bridge
				.ready()
				.map(|r| r.status)
				.or_else(|| p.commands.last.as_ref().map(|f| f.status));
			(p.bridge.dialect(), last, status, p.bridge.cwd(&p.dir.path).to_owned())
		};
		let model = std::env::var("TERN_ASK_MODEL")
			.ok()
			.filter(|s| !s.is_empty())
			.unwrap_or_else(|| stencil_ask::MODEL.to_owned());
		let thinking = std::env::var("TERN_ASK_THINKING")
			.ok()
			.filter(|s| !s.is_empty())
			.unwrap_or_else(|| stencil_ask::THINKING.to_owned());
		let request = stencil_ask::Request {
			question,
			omp: crate::omp::command(),
			model,
			thinking,
			shell: Some(dialect.name().to_owned()),
			last,
			status,
			cwd,
			out: None,
		};
		let wake = app.source_wake(super::woken::Source::Session);
		let panel = match stencil_ask::AskSession::start(request, move || wake.wake()) {
			Ok(session) => {
				AskPanel::Live { session: Box::new(session), rendered_key: 0, spindle: None }
			},
			Err(err) => AskPanel::Error(err.to_string()),
		};
		if let Some(np) = app.stage.native_prompt_mut(pane) {
			np.ask = Some(panel);
		}
	}
	#[cfg(not(desktop))]
	{
		let _ = question;
		if let Some(np) = app.stage.native_prompt_mut(pane) {
			np.ask = Some(AskPanel { error: String::from("Ask is only available on desktop.") });
		}
	}
	render_ask(app, pane);
}

fn dismiss_ask(app: &mut Tern, pane: u64) {
	let Some(np) = app.stage.native_prompt_mut(pane) else {
		return;
	};
	#[cfg(desktop)]
	if let Some(AskPanel::Live { mut session, .. }) = np.ask.take() {
		session.dismiss();
	}
	np.ask = None;
	np.armed = false;
	app.ui.clear_children(np.ask_el);
	app.ui.remove_class(np.ask_frame, "working");
	app.ui.remove_class(np.ask_frame, "compact");
	app.ui.set_attr(np.root, "hidden", true);
}

#[cfg(desktop)]
fn accept_open_proposal(app: &mut Tern, pane: u64) {
	let cmd = app
		.stage
		.native_prompt_mut(pane)
		.and_then(|np| match np.ask.as_mut() {
			Some(AskPanel::Live { session, .. }) => session.accept(),
			_ => None,
		});
	dismiss_ask(app, pane);
	if let Some(cmd) = cmd {
		app.paste_into(pane, &cmd, Vec::new());
	}
}

/// Active in-pane `?` Ask state on desktop targets.
#[cfg(desktop)]
enum AskPanel {
	Live {
		session:      Box<stencil_ask::AskSession>,
		rendered_key: u64,
		/// Keep the same animation clock while the stream changes the text.
		spindle:      Option<NodeId>,
	},
	Error(String),
}

/// Active in-pane `?` Ask state on non-desktop targets.
#[cfg(not(desktop))]
struct AskPanel {
	error: String,
}

fn render_ask(app: &mut Tern, pane: u64) {
	#[cfg(desktop)]
	{
		use stencil_ask::{Entry, Phase, StepState, Verdict, tail};

		let Some(np) = app.stage.native_prompt_mut(pane) else {
			return;
		};
		let ask_el = np.ask_el;
		let working = matches!(&np.ask, Some(AskPanel::Live {session, ..}) if matches!(session.phase(), Phase::Working));
		app.ui.toggle_class(np.ask_frame, "working", working);
		let Some(panel) = np.ask.as_mut() else {
			app.ui.clear_children(ask_el);
			app.ui.set_attr(np.root, "hidden", true);
			return;
		};
		app.ui.remove_attr(np.root, "hidden");
		match panel {
			AskPanel::Error(msg) => {
				let msg = msg.clone();
				app.ui.clear_children(ask_el);
				let ui = &mut app.ui;
				ui!(ui, ask_el =>
					<div class="tn-np-ask-row">
						<span class="tn-np-ask-mark err">"✕"</span>
						<span class="tn-np-ask-body err">{msg}</span>
					</div>
				);
			},
			AskPanel::Live { session, rendered_key, spindle } => {
				// Compute a quick fingerprint to skip redundant DOM rebuilds.
				let mut h = stencil_hash::hasher();
				session.entries().len().hash(&mut h);
				format!("{:?}", session.phase()).hash(&mut h);
				session.live().thought.len().hash(&mut h);
				session.live().text.len().hash(&mut h);
				session.live().steps.len().hash(&mut h);
				for step in &session.live().steps {
					step.name.hash(&mut h);
					step.target.hash(&mut h);
					(step.state as u8).hash(&mut h);
				}
				let key = h.finish();
				if *rendered_key == key {
					return;
				}
				*rendered_key = key;

				let ui = &mut app.ui;
				let follow = ui.max_scroll(ask_el).y <= ui.node(ask_el).scroll.y + 1.0;
				if let Some(mark) = *spindle
					&& working
				{
					ui.detach(mark);
				} else {
					*spindle = None;
				}
				ui.clear_children(ask_el);
				for (idx, entry) in session.entries().iter().enumerate() {
					match entry {
						Entry::Prompt(q) => {
							ui!(ui, ask_el =>
								<div class="tn-np-ask-row">
									<span class="tn-np-ask-mark">"?"</span>
									<span class="tn-np-ask-body strong">{q.clone()}</span>
								</div>
							);
						},
						Entry::Asked(q) => {
							ui!(ui, ask_el =>
								<div class="tn-np-ask-row">
									<span class="tn-np-ask-mark">"?"</span>
									<span class="tn-np-ask-body strong">{q.clone()}</span>
								</div>
							);
						},
						Entry::Answer(a) => {
							ui!(ui, ask_el =>
								<div class="tn-np-ask-row">
									<span class="tn-np-ask-mark muted">"↳"</span>
									<span class="tn-np-ask-body">{a.clone()}</span>
								</div>
							);
						},
						Entry::Change(c) => {
							ui!(ui, ask_el =>
								<div class="tn-np-ask-row">
									<span class="tn-np-ask-mark muted">"✎"</span>
									<span class="tn-np-ask-body muted">{c.clone()}</span>
								</div>
							);
						},
						Entry::Reply(r) => {
							ui!(ui, ask_el =>
								<div class="tn-np-ask-row">
									<span class="tn-np-ask-mark">"✻"</span>
									<span class="tn-np-ask-body">{r.clone()}</span>
								</div>
							);
						},
						Entry::Proposal(p) => {
							let open = matches!(session.phase(), Phase::Deciding { at, .. } if *at == idx);
							let prop = ui!(ui, ask_el =>
								<div class="tn-np-ask-prop">
									<div ref=why class="tn-np-ask-why">{p.why.clone()}</div>
									<div class="tn-np-ask-cmd">{p.command.clone()}</div>
									<div ref=actions class="tn-np-ask-actions"/>
								</div>
							);
							if p.why.is_empty() {
								ui.set_attr(prop.why, "hidden", true);
							}
							if open {
								let act_host = prop.actions;
								ui!(ui, act_host =>
									<button class="tn-np-ask-btn primary"
										on:click={move |app: &mut Tern, _| accept_open_proposal(app, pane)}>"Use ↵"</button>
								);
							} else {
								ui.add_class(prop.root, "past");
								let badge = match p.state {
									Verdict::Used => "Used",
									Verdict::Revised => "Revised",
									Verdict::Dismissed => "Dismissed",
									Verdict::Open => "",
								};
								if badge.is_empty() {
									ui.set_attr(prop.actions, "hidden", true);
								} else {
									let act_host = prop.actions;
									ui!(ui, act_host => <span class="tn-np-ask-hint">{badge}</span>);
								}
							}
						},
						Entry::Failed(why) => {
							ui!(ui, ask_el =>
								<div class="tn-np-ask-row">
									<span class="tn-np-ask-mark err">"✕"</span>
									<span class="tn-np-ask-body err">{why.clone()}</span>
								</div>
							);
						},
						Entry::Stopped => {
							ui!(ui, ask_el =>
								<div class="tn-np-ask-row">
									<span class="tn-np-ask-mark muted">"✕"</span>
									<span class="tn-np-ask-body muted">"Stopped"</span>
								</div>
							);
						},
					}
				}

				let live = session.live();
				let compact = working
					&& session.entries().is_empty()
					&& live.thought.trim().is_empty()
					&& live.text.trim().is_empty()
					&& live.steps.is_empty();
				ui.toggle_class(np.ask_frame, "compact", compact);
				if working {
					let status = session.status();
					let live_row = ui!(ui, ask_el =>
						<div class="tn-np-ask-live" aria-label={status.verb.into_owned()}/>
					)
					.root;
					if let Some(mark) = *spindle {
						ui.append(live_row, mark);
					} else {
						*spindle = Some(stencil_surface::kinds::motion::spindle(ui, live_row));
					}
					if compact {
						return;
					}
					let live_said = tail(status.said);
					let tail_text = match status.target {
						Some(target) if live_said.is_empty() => target.to_owned(),
						Some(target) => format!("{target} — {live_said}"),
						None => live_said,
					};
					if !tail_text.is_empty() {
						let label =
							ui!(ui, live_row => <span class="tn-np-ask-tail">{tail_text}</span>).root;
						ui.toggle_class(label, "thought", status.thought);
					}
					for step in live.steps.iter().rev().take(6).rev() {
						let label = if step.target.is_empty() {
							step.name.clone()
						} else {
							format!("{}: {}", step.name, step.target)
						};
						let chip = ui!(ui, live_row => <span class="tn-np-ask-step">{label}</span>).root;
						match step.state {
							StepState::Running => ui.add_class(chip, "run"),
							StepState::Failed => ui.add_class(chip, "fail"),
							StepState::Done => {},
						}
					}
				}
				if follow {
					ui.scroll_to(ask_el, 0.0, f32::MAX, stencil_ui::ScrollBehavior::Instant);
				}
			},
		}
	}
	#[cfg(not(desktop))]
	{
		let Some(np) = app.stage.native_prompt(pane) else {
			return;
		};
		let ask_el = np.ask_el;
		let Some(panel) = &np.ask else {
			app.ui.clear_children(ask_el);
			app.ui.set_attr(np.root, "hidden", true);
			return;
		};
		let msg = panel.error.clone();
		app.ui.remove_attr(np.root, "hidden");
		app.ui.clear_children(ask_el);
		let ui = &mut app.ui;
		ui!(ui, ask_el =>
			<div class="tn-np-ask-row">
				<span class="tn-np-ask-mark err">"✕"</span>
				<span class="tn-np-ask-body err">{msg}</span>
			</div>
		);
	}
}

// ---------------------------------------------------------------------------
// Segments
// ---------------------------------------------------------------------------

/// Visual tone of a rendered prompt segment chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum SegmentTone {
	#[default]
	Default,
	Accent,
	Info,
	Success,
	Warning,
	Error,
	Muted,
}

impl SegmentTone {
	const fn ink(self) -> Color {
		Color::Indexed(match self {
			Self::Default => 255,
			Self::Accent => 141,
			Self::Info => 45,
			Self::Success => 112,
			Self::Warning => 220,
			Self::Error => 203,
			Self::Muted => 248,
		})
	}

	fn parse(name: &str) -> Self {
		match name.trim() {
			"accent" => Self::Accent,
			"info" => Self::Info,
			"success" => Self::Success,
			"warning" => Self::Warning,
			"error" => Self::Error,
			"muted" => Self::Muted,
			_ => Self::Default,
		}
	}
}

/// Text and semantic tone of one segment before fitting to the terminal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RenderedSegment {
	pub name: String,
	pub icon: Option<String>,
	pub text: String,
	pub tone: SegmentTone,
}

impl RenderedSegment {
	fn into_part(mut self, profile: Option<&Profile>) -> PromptPart {
		let mut pen = Pen {
			fg: if self.name == "os_icon" {
				Color::Indexed(255)
			} else {
				self.tone.ink()
			},
			bg: Color::Indexed(235),
			attrs: if self.name == "dir" {
				Attrs::BOLD
			} else {
				Attrs::EMPTY
			},
			..Pen::default()
		};
		let mut icon = self.icon.as_deref();
		if let Some(profile) = profile {
			let kind = self.name.as_str();
			let state = match (kind, self.tone) {
				("dir", _) => "dir_anchor",
				("status", SegmentTone::Error) => "status_error",
				("status", _) => "status_ok",
				("vcs", SegmentTone::Success) => "vcs_clean",
				("vcs", _) => "vcs_modified",
				("load", SegmentTone::Error) => "load_critical",
				("load", SegmentTone::Warning) => "load_warning",
				("load", _) => "load_normal",
				_ => kind,
			};
			pen.fg = profile
				.foreground(kind, state)
				.and_then(prompt_color)
				.unwrap_or(pen.fg);
			pen.bg = profile
				.background(kind, state)
				.and_then(prompt_color)
				.unwrap_or(pen.bg);
			icon = profile.icon(state).or_else(|| profile.icon(kind)).or(icon);
			if kind == "time"
				&& let Some(format) = &profile.time_format
				&& let Ok(time) = self.text.parse::<jiff::civil::Time>()
				&& let Ok(clock) = jiff::fmt::strtime::format(format, time)
				&& !clock.chars().any(char::is_control)
			{
				self.text = clock;
			}
		}
		let mut text = String::with_capacity(self.text.len() + 8);
		text.push(' ');
		if let Some(icon) = icon.filter(|s| !s.is_empty()) {
			text.push_str(icon);
			text.push(' ');
		}
		if !self.text.is_empty() {
			text.push_str(&self.text);
			text.push(' ');
		}
		PromptPart { text, pen }
	}
}

fn prompt_color(value: &str) -> Option<Color> {
	if value == "default" {
		Some(Color::Default)
	} else if let Ok(index) = value.parse::<u8>() {
		Some(Color::Indexed(index))
	} else {
		stencil_color::kitty::parse(value).map(Color::Rgb)
	}
}

// ---------------------------------------------------------------------------
// Native prompt bar formatting
// ---------------------------------------------------------------------------

/// Formats the header from the shell, worker results and live local checkout.
fn format_segments(
	layout: &Layout,
	values: Option<&Values>,
	ready: Option<&BridgeReady>,
	cwd: &str,
	git: Option<Reading<'_>>,
) -> (Vec<RenderedSegment>, Vec<RenderedSegment>) {
	let fresh = values.is_some_and(|v| v.cwd == cwd);
	let mut left = Vec::with_capacity(layout.left.len());
	let mut right = Vec::with_capacity(layout.right.len());
	for name in &layout.left {
		format_one_segment(name, values, ready, cwd, fresh, git, &mut left);
	}
	for name in &layout.right {
		format_one_segment(name, values, ready, cwd, fresh, git, &mut right);
	}
	(left, right)
}

fn format_one_segment(
	name: &str,
	values: Option<&Values>,
	ready: Option<&BridgeReady>,
	cwd: &str,
	fresh: bool,
	git: Option<Reading<'_>>,
	out: &mut Vec<RenderedSegment>,
) {
	let core = values.map(|v| &v.core);
	match name {
		"os_icon" => {
			if let Some(os) = core.map(|c| c.os.as_str()).filter(|s| !s.is_empty())
				&& let Some(glyph) = os_icon_glyph(os)
			{
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: Some(glyph.to_owned()),
					text: String::new(),
					tone: SegmentTone::Muted,
				});
			}
		},
		"dir" => {
			let (icon_name, text) = if fresh && let Some(dir) = core.and_then(|c| c.dir.as_ref()) {
				format_dir(dir)
			} else if !cwd.is_empty() {
				let home = ready.and_then(|r| r.env.get("HOME").map(String::as_str));
				let display = shorten_home(cwd, home);
				let icon = if display == "~" {
					"HOME_ICON"
				} else if display.starts_with("~/") {
					"HOME_SUB_ICON"
				} else {
					"FOLDER_ICON"
				};
				(icon, display)
			} else {
				return;
			};
			out.push(RenderedSegment {
				name: name.to_owned(),
				icon: icon_glyph(icon_name).map(str::to_owned),
				text,
				tone: SegmentTone::Info,
			});
		},
		"vcs" => {
			let details = core
				.and_then(|c| c.vcs.as_ref())
				.filter(|v| fresh && !v.unknown());
			if let Some((icon_name, text, tone)) = format_vcs(git, details)
				&& !text.is_empty()
			{
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph(icon_name).map(str::to_owned),
					text,
					tone,
				});
			}
		},
		"status" => {
			if let Some(r) = ready {
				let failed = r.status != 0 || r.pipestatus.iter().any(|&s| s != 0);
				if failed {
					let text = if r.pipestatus.len() > 1 {
						r.pipestatus
							.iter()
							.map(i32::to_string)
							.collect::<Vec<_>>()
							.join("|")
					} else {
						r.status.to_string()
					};
					out.push(RenderedSegment {
						name: name.to_owned(),
						icon: icon_glyph("FAIL_ICON").map(str::to_owned),
						text,
						tone: SegmentTone::Error,
					});
				} else {
					out.push(RenderedSegment {
						name: name.to_owned(),
						icon: icon_glyph("OK_ICON").map(str::to_owned),
						text: String::new(),
						tone: SegmentTone::Success,
					});
				}
			}
		},
		"command_execution_time" => {
			if let Some(ms) = ready.map(|r| r.duration_ms).filter(|&ms| ms >= 1000) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("EXECUTION_TIME_ICON").map(str::to_owned),
					text: format_duration_ms(ms),
					tone: SegmentTone::Warning,
				});
			}
		},
		"background_jobs" => {
			if let Some(jobs) = ready.map(|r| r.jobs).filter(|&j| j > 0) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("BACKGROUND_JOBS_ICON").map(str::to_owned),
					text: jobs.to_string(),
					tone: SegmentTone::Info,
				});
			}
		},
		"direnv" => {
			if core.is_some_and(|c| c.direnv) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("DIRENV_ICON").map(str::to_owned),
					text: String::from("direnv"),
					tone: SegmentTone::Warning,
				});
			}
		},
		"virtualenv" => {
			if let Some(venv) = core.map(|c| c.venv.as_str()).filter(|s| !s.is_empty()) {
				let label = venv
					.trim_end_matches(['/', '\\'])
					.rsplit(['/', '\\'])
					.next()
					.filter(|s| !s.is_empty())
					.unwrap_or(venv);
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("PYTHON_ICON").map(str::to_owned),
					text: label.to_owned(),
					tone: SegmentTone::Info,
				});
			}
		},
		"anaconda" => {
			if let Some(conda) = core.map(|c| c.conda.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("PYTHON_ICON").map(str::to_owned),
					text: conda.to_owned(),
					tone: SegmentTone::Info,
				});
			}
		},
		"node_version" => {
			if let Some(v) = core.map(|c| c.node.as_str()).filter(|s| !s.is_empty())
				&& !values.is_some_and(|v| fresh && v.extra.contains_key("bun_version"))
			{
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("NODE_ICON").map(str::to_owned),
					text: v.to_owned(),
					tone: SegmentTone::Success,
				});
			}
		},
		"go_version" => {
			if let Some(v) = core.map(|c| c.go.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("GO_ICON").map(str::to_owned),
					text: v.to_owned(),
					tone: SegmentTone::Info,
				});
			}
		},
		"rust_version" => {
			if let Some(v) = core.map(|c| c.rust.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("RUST_ICON").map(str::to_owned),
					text: v.to_owned(),
					tone: SegmentTone::Warning,
				});
			}
		},
		"context" => {
			if let Some(ctx) = core.map(|c| &c.context)
				&& let Some(seg) = format_context(name, ctx)
			{
				out.push(seg);
			}
		},
		"time" => {
			if let Some(t) = core.map(|c| c.time.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("TIME_ICON").map(str::to_owned),
					text: t.to_owned(),
					tone: SegmentTone::Muted,
				});
			}
		},
		_ => {
			if let Some(v) = values
				&& let Some(generics) = v.extra.get(name)
				&& (fresh || !v.cwd_dependent.contains(name))
			{
				for g in generics {
					let icon = icon_glyph(&g.icon)
						.filter(|s| !s.is_empty())
						.map(str::to_owned);
					let text = g.content.trim().to_owned();
					if icon.is_none() && text.is_empty() {
						continue;
					}
					out.push(RenderedSegment {
						name: name.to_owned(),
						icon,
						text,
						tone: SegmentTone::parse(&g.tone),
					});
				}
			}
		},
	}
}

fn os_icon_glyph(os: &str) -> Option<&'static str> {
	let icon_name = match os.to_ascii_lowercase().as_str() {
		"macos" | "darwin" => "APPLE_ICON",
		"windows" => "WINDOWS_ICON",
		"android" => "ANDROID_ICON",
		"freebsd" => "FREEBSD_ICON",
		"ubuntu" => "LINUX_UBUNTU_ICON",
		"arch" => "LINUX_ARCH_ICON",
		"debian" => "LINUX_DEBIAN_ICON",
		"fedora" => "LINUX_FEDORA_ICON",
		"nixos" => "LINUX_NIXOS_ICON",
		"alpine" => "LINUX_ALPINE_ICON",
		"gentoo" => "LINUX_GENTOO_ICON",
		"opensuse" => "LINUX_OPENSUSE_ICON",
		"centos" => "LINUX_CENTOS_ICON",
		"rhel" => "LINUX_RHEL_ICON",
		"rocky" => "LINUX_ROCKY_ICON",
		"manjaro" => "LINUX_MANJARO_ICON",
		"void" => "LINUX_VOID_ICON",
		_ => "LINUX_ICON",
	};
	icon_glyph(icon_name)
}

fn format_dir(dir: &Dir) -> (&'static str, String) {
	let mut text = dir.root.clone();
	for part in &dir.parts {
		if !text.is_empty() && !text.ends_with(dir.sep.as_str()) {
			text.push_str(&dir.sep);
		}
		text.push_str(part);
	}
	let icon = if !dir.writable {
		"LOCK_ICON"
	} else if dir.root == "~" && dir.parts.is_empty() {
		"HOME_ICON"
	} else if dir.root == "~" {
		"HOME_SUB_ICON"
	} else {
		"FOLDER_ICON"
	};
	(icon, text)
}

fn shorten_home(cwd: &str, home: Option<&str>) -> String {
	if let Some(home) = home.filter(|h| !h.is_empty() && *h != "/") {
		let home = home.trim_end_matches('/');
		if cwd == home {
			return String::from("~");
		}
		if let Some(rest) = cwd.strip_prefix(home)
			&& rest.starts_with('/')
		{
			return format!("~{rest}");
		}
	}
	cwd.to_owned()
}

/// A daemon can know the tag, remote, operation and stashes before or
/// after the window's read. Don't attach them to a different HEAD.
fn format_vcs(
	git: Option<Reading<'_>>,
	details: Option<&Vcs>,
) -> Option<(&'static str, String, SegmentTone)> {
	let (branch, commit, ahead, behind, staged, unstaged, untracked, conflicted) =
		if let Some(reading) = git {
			let s = reading.summary?;
			(
				s.branch.as_deref().unwrap_or_default(),
				s.commit.as_deref().unwrap_or_default(),
				s.ahead,
				s.behind,
				s.staged,
				s.modified,
				s.untracked,
				s.conflicted,
			)
		} else {
			let v = details?;
			(
				v.branch.as_str(),
				v.commit.as_str(),
				v.ahead,
				v.behind,
				v.staged,
				v.unstaged,
				v.untracked,
				v.conflicted,
			)
		};
	let details = details.filter(|v| v.branch == branch && v.commit == commit);
	let remote = details.map_or("", |v| v.remote_url.as_str());
	let action = details.map_or("", |v| v.action.as_str());
	let stashes = details.map_or(0, |v| v.stashes);
	let icon = if remote.contains("github") {
		"VCS_GIT_GITHUB_ICON"
	} else if remote.contains("gitlab") {
		"VCS_GIT_GITLAB_ICON"
	} else if remote.contains("bitbucket") {
		"VCS_GIT_BITBUCKET_ICON"
	} else {
		"VCS_GIT_ICON"
	};
	let mut text = if !branch.is_empty() {
		branch.to_owned()
	} else if let Some(v) = details.filter(|v| !v.tag.is_empty()) {
		format!("#{}", v.tag)
	} else if !commit.is_empty() {
		format!("@{commit:.8}")
	} else {
		String::new()
	};
	if !action.is_empty() {
		text.push(' ');
		text.push_str(action);
	}
	for (symbol, count) in [
		('⇣', behind),
		('⇡', ahead),
		('*', stashes),
		('~', conflicted),
		('+', staged),
		('!', unstaged),
		('?', untracked),
	] {
		if count > 0 {
			text.push(' ');
			text.push(symbol);
			text.push_str(count.format_into(&mut NumBuffer::new()));
		}
	}
	let tone = if conflicted > 0 {
		SegmentTone::Error
	} else if staged > 0 || unstaged > 0 || untracked > 0 || !action.is_empty() {
		SegmentTone::Warning
	} else {
		SegmentTone::Success
	};
	Some((icon, text, tone))
}

fn format_context(name: &str, ctx: &PromptContext) -> Option<RenderedSegment> {
	if !(ctx.root || ctx.ssh || ctx.sudo) {
		return None;
	}
	let text = if ctx.host.is_empty() {
		ctx.user.clone()
	} else if ctx.user.is_empty() {
		ctx.host.clone()
	} else {
		format!("{}@{}", ctx.user, ctx.host)
	};
	if text.is_empty() {
		return None;
	}
	let (icon, tone) = if ctx.root {
		("ROOT_ICON", SegmentTone::Error)
	} else if ctx.sudo {
		("SUDO_ICON", SegmentTone::Warning)
	} else {
		("SSH_ICON", SegmentTone::Muted)
	};
	Some(RenderedSegment {
		name: name.to_owned(),
		icon: icon_glyph(icon).map(str::to_owned),
		text,
		tone,
	})
}

fn format_duration_ms(ms: u64) -> String {
	if ms < 60_000 {
		format!("{:.1}s", ms as f64 / 1000.0)
	} else if ms < 3_600_000 {
		let secs = ms / 1000;
		format!("{}m {}s", secs / 60, secs % 60)
	} else {
		let mins = ms / 60_000;
		format!("{}h {}m", mins / 60, mins % 60)
	}
}

#[cfg(test)]
mod tests {
	use std::collections::{BTreeMap, BTreeSet};

	use stencil_prompt::{Context, Core, Dir, Generic, Layout, Values, Vcs};
	use stencil_term::BridgeReady;

	use super::*;

	#[test]
	fn profile_keeps_segment_colors_and_a_clock_without_its_icon() {
		let profile = Profile::parse(concat!(
			"POWERLEVEL9K_BACKGROUND=233\n",
			"POWERLEVEL9K_DIR_FOREGROUND=31\n",
			"POWERLEVEL9K_DIR_ANCHOR_FOREGROUND=39\n",
			"POWERLEVEL9K_TIME_VISUAL_IDENTIFIER_EXPANSION= # no icon\n",
			"POWERLEVEL9K_TIME_FORMAT='%D{%H:%M}'",
		));
		let (_, values) = stencil_prompt::sample();
		let layout = Layout { left: vec!["dir".into()], right: vec!["time".into()] };
		let (left, right) = format_segments(&layout, Some(&values), None, &values.cwd, None);
		let dir = left.into_iter().next().unwrap().into_part(Some(&profile));
		assert_eq!(dir.pen.bg, Color::Indexed(233));
		assert_eq!(dir.pen.fg, Color::Indexed(39));
		let clock = right.into_iter().next().unwrap().into_part(Some(&profile));
		assert_eq!(clock.text.trim(), "10:42");
	}

	#[test]
	fn format_segments_renders_core_bridge_and_extra_segments() {
		let layout = Layout {
			left:  vec![
				String::from("os_icon"),
				String::from("dir"),
				String::from("vcs"),
				String::from("direnv"),
			],
			right: vec![
				String::from("status"),
				String::from("command_execution_time"),
				String::from("background_jobs"),
				String::from("rust_version"),
				String::from("aws"),
				String::from("context"),
				String::from("time"),
			],
		};
		let values = Values {
			cwd:           String::from("/Users/can/work/tern"),
			core:          Core {
				os: String::from("macos"),
				dir: Some(Dir {
					root: String::from("~"),
					parts: vec![String::from("work"), String::from("tern")],
					sep: String::from("/"),
					writable: true,
					..Dir::default()
				}),
				vcs: Some(Vcs {
					branch: String::from("main"),
					ahead: 2,
					staged: 1,
					unstaged: 3,
					untracked: 1,
					remote_url: String::from("git@github.com:stencil-hq/tern.git"),
					..Vcs::default()
				}),
				direnv: true,
				rust: String::from("1.86.0"),
				context: Context {
					user: String::from("can"),
					host: String::from("prod"),
					ssh: true,
					..Context::default()
				},
				time: String::from("12:34:56"),
				..Core::default()
			},
			extra:         BTreeMap::from([(String::from("aws"), vec![Generic {
				icon: String::from("AWS_ICON"),
				content: String::from("dev-us-east"),
				tone: String::from("warning"),
				..Generic::default()
			}])]),
			cwd_dependent: BTreeSet::new(),
		};
		let ready = BridgeReady {
			v:           stencil_term::bridge::PROTOCOL_VERSION,
			shell:       String::from("zsh"),
			cwd:         String::from("/Users/can/work/tern"),
			status:      2,
			pipestatus:  Vec::new(),
			duration_ms: 2300,
			jobs:        1,
			uid:         Some(501),
			env:         BTreeMap::new(),
			aliases:     None,
			wrappers:    None,
		};

		let (left, right) = format_segments(&layout, Some(&values), Some(&ready), &ready.cwd, None);
		assert_eq!(left.len(), 4);
		assert_eq!(left[0].name, "os_icon");
		assert_eq!(left[0].icon.as_deref(), icon_glyph("APPLE_ICON"));
		assert_eq!(left[1].text, "~/work/tern");
		assert_eq!(left[2].text, "main ⇡2 +1 !3 ?1");
		assert_eq!(left[2].tone, SegmentTone::Warning);
		assert_eq!(left[3].text, "direnv");

		let right_names: Vec<&str> = right.iter().map(|s| s.name.as_str()).collect();
		assert_eq!(right_names, [
			"status",
			"command_execution_time",
			"background_jobs",
			"rust_version",
			"aws",
			"context",
			"time",
		]);
		assert_eq!(right[0].text, "2");
		assert_eq!(right[0].tone, SegmentTone::Error);
		assert_eq!(right[1].text, "2.3s");
		assert_eq!(right[2].text, "1");
		assert_eq!(right[3].text, "1.86.0");
		assert_eq!(right[4].text, "dev-us-east");
		assert_eq!(right[4].icon.as_deref(), icon_glyph("AWS_ICON"));
		assert_eq!(right[5].text, "can@prod");
		assert_eq!(right[6].text, "12:34:56");
	}

	#[test]
	fn warm_git_shows_before_the_shell_and_supersedes_stale_prompt_facts() {
		let layout = Layout { left: vec!["vcs".into()], right: vec![] };
		let summary = crate::gitinfo::Summary {
			branch: Some("topic".into()),
			ahead: 3,
			modified: 2,
			..Default::default()
		};
		let live = Reading { revision: 1, summary: Some(&summary) };
		let (early, _) = format_segments(&layout, None, None, "/repo", Some(live));
		assert_eq!(early[0].text, "topic ⇡3 !2");
		let stale =
			Vcs { branch: "old".into(), stashes: 2, action: "merge".into(), ..Vcs::default() };
		assert_eq!(format_vcs(Some(live), Some(&stale)).unwrap().1, early[0].text);
		assert_eq!(format_vcs(None, Some(&stale)).unwrap().1, "old merge *2");
		assert!(format_vcs(Some(Reading { revision: 2, summary: None }), Some(&stale)).is_none());
	}

	/// What Tern sends a pane's shell; whether it reads a password.
	struct Shell(Arc<parking_lot::Mutex<Vec<u8>>>, bool);

	impl stencil_term::Link for Shell {
		fn write(&mut self, bytes: &[u8]) {
			self.0.lock().extend_from_slice(bytes);
		}

		fn resize(&mut self, _: u16, _: u16, _: u16, _: u16) {}

		fn paste(&mut self, text: &str, _: Vec<(String, Vec<u8>)>) {
			self.0.lock().extend_from_slice(text.as_bytes());
		}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}

		fn clear(&mut self) {}

		fn password_input(&self) -> bool {
			self.1
		}
	}

	const READY: &[u8] =
		b"\x1b_tbr;r;{\"v\":2,\"shell\":\"zsh\",\"cwd\":\"/tmp\",\"status\":0}\x1b\\";
	/// The prompt the shell draws: its header row, then the input row its
	/// editor reads keys at.
	const PROMPT: &[u8] = b"\x1b[K\x1b]133;A;tern_header=1\x07\r\n\x1b[K> \x1b]133;B\x07";

	/// The editor accepts `line` and the shell runs it.
	fn runs(app: &mut Tern, id: u64, line: &str) {
		shell_writes(app, id, format!("\x1b_tbr;x;{{\"line\":\"{line}\"}}\x1b\\").as_bytes());
		shell_writes(app, id, b"\r\n\x1b]133;C\x07");
	}

	/// A window showing a shell pane whose program reads a password when
	/// `password`; what Tern sends it lands in the buffer returned.
	fn window(password: bool) -> (Tern, u64, Arc<parking_lot::Mutex<Vec<u8>>>) {
		let session = crate::session::Session::new(
			crate::settings::Settings::default(),
			std::path::PathBuf::from("/tmp"),
			true,
		);
		let mut app = Tern::new(session);
		app.render();
		let id = app.session.focus_id().expect("the shell pane");
		let sent = Arc::default();
		let inbox = stencil_term::Inbox::new();
		let screen = stencil_term::Screen::new(40, 10);
		app.session.pane_mut(id).expect("the pane").term =
			Some(stencil_term::Terminal::remote(screen, Shell(Arc::clone(&sent), password), &inbox));
		(app, id, sent)
	}

	/// The pane's program writes `bytes`; the window polls.
	fn shell_writes(app: &mut Tern, id: u64, bytes: &[u8]) {
		let term = app
			.session
			.pane_mut(id)
			.and_then(|p| p.term.as_mut())
			.expect("the term");
		term.screen_mut().feed(bytes);
		app.session.poll();
	}

	#[test]
	fn typing_waits_for_the_shell_editor_a_second_at_most() {
		let (mut app, id, _) = window(false);
		// Hooks run (or a nested shell's own `133;D` ended no command of
		// this shell's): keys wait for the editor...
		shell_writes(&mut app, id, READY);
		app.ui.update(100.0);
		assert!(holds(&mut app, id));
		app.ui.update(100.0 + HOLD_MS - 1.0);
		assert!(holds(&mut app, id));
		// ...a second at most: then they go, and so does all typed after
		// while the editor still does not read.
		app.ui.update(100.0 + HOLD_MS);
		assert!(!holds(&mut app, id));
		app.ui.update(5000.0);
		assert!(!holds(&mut app, id));
		// The editor reads: the next wait holds afresh.
		shell_writes(&mut app, id, PROMPT);
		assert!(!holds(&mut app, id));
		runs(&mut app, id, "true");
		shell_writes(&mut app, id, b"\x1b]133;D;0\x07");
		shell_writes(&mut app, id, READY);
		app.ui.update(6000.0);
		assert!(holds(&mut app, id));
	}

	#[test]
	fn typing_waits_out_startup_files_that_take_seconds() {
		let (mut app, id, _) = window(false);
		let term = app
			.session
			.pane_mut(id)
			.and_then(|p| p.term.as_mut())
			.expect("the term");
		term.screen_mut().begin_shell_startup("zsh");
		// Startup files take 3 s: typing waits under the preview...
		app.ui.update(100.0);
		assert!(holds(&mut app, id));
		app.ui.update(3100.0);
		assert!(holds(&mut app, id), "a slow startup is no stuck shell");
		// ...then the first prompt gets a wait of its own.
		shell_writes(&mut app, id, READY);
		app.ui.update(3200.0);
		assert!(holds(&mut app, id));
		app.ui.update(3200.0 + HOLD_MS);
		assert!(!holds(&mut app, id));
		// A shell that turns out to run no native prompt lets go at once.
		let (mut app, id, _) = window(false);
		let term = app
			.session
			.pane_mut(id)
			.and_then(|p| p.term.as_mut())
			.expect("the term");
		term.screen_mut().begin_shell_startup("zsh");
		assert!(holds(&mut app, id));
		shell_writes(&mut app, id, b"\x1b_tbr;q\x1b\\");
		assert!(!holds(&mut app, id));
	}

	#[test]
	fn a_password_read_while_startup_files_load_is_not_held() {
		let (mut app, id, _) = window(true);
		let term = app
			.session
			.pane_mut(id)
			.and_then(|p| p.term.as_mut())
			.expect("the term");
		term.screen_mut().begin_shell_startup("zsh");
		assert!(term.screen().bridge_starting().is_some());
		assert!(!holds(&mut app, id), "a profile asks for a password");
		let (mut app, id, _) = window(false);
		let term = app
			.session
			.pane_mut(id)
			.and_then(|p| p.term.as_mut())
			.expect("the term");
		term.screen_mut().begin_shell_startup("zsh");
		assert!(holds(&mut app, id), "keys wait for the first prompt");
	}

	const ASKED: &[u8] = b"\x1b_tbr;x;{\"line\":\"? hi\"}\x1b\\";

	#[test]
	fn only_the_window_whose_return_submitted_a_question_asks() {
		let (mut app, id, _) = window(false);
		shell_writes(&mut app, id, READY);
		shell_writes(&mut app, id, PROMPT);
		// Another window showing the pane submitted it.
		shell_writes(&mut app, id, ASKED);
		assert!(app.session.out.take_asks().is_empty());
		// This one did.
		shell_writes(&mut app, id, PROMPT);
		app.session.submitting(id, b"\r");
		shell_writes(&mut app, id, ASKED);
		assert_eq!(app.session.out.take_asks(), [(id, String::from("? hi"))]);
		// Once: the next line was another window's again.
		shell_writes(&mut app, id, PROMPT);
		shell_writes(&mut app, id, ASKED);
		assert!(app.session.out.take_asks().is_empty());
		// A Return typed ahead while a command runs submits at the prompt
		// after it...
		shell_writes(&mut app, id, PROMPT);
		runs(&mut app, id, "sleep 1");
		app.session.submitting(id, b"\r");
		shell_writes(&mut app, id, b"\x1b]133;D;0\x07");
		shell_writes(&mut app, id, READY);
		shell_writes(&mut app, id, PROMPT);
		shell_writes(&mut app, id, ASKED);
		assert_eq!(app.session.out.take_asks().len(), 1);
		// ...but one no line came of by the next prompt is stale.
		shell_writes(&mut app, id, PROMPT);
		app.session.submitting(id, b"\r");
		shell_writes(&mut app, id, READY);
		shell_writes(&mut app, id, PROMPT);
		shell_writes(&mut app, id, ASKED);
		assert!(app.session.out.take_asks().is_empty());
	}

	#[cfg(desktop)]
	fn show_ask(app: &mut Tern, id: u64) {
		let generation = app.session.pane(id).expect("the pane").commands.generation;
		let np = app.stage.native_prompt_mut(id).expect("the prompt");
		np.ask = Some(AskPanel::Error(String::from("offline")));
		np.ask_gen = generation;
		np.armed = true;
	}

	#[test]
	#[cfg(desktop)]
	fn a_paste_takes_enter_back_from_asks_proposal() {
		let (mut app, id, _) = window(false);
		shell_writes(&mut app, id, READY);
		shell_writes(&mut app, id, PROMPT);
		show_ask(&mut app, id);
		app.paste_into(id, "echo mine", Vec::new());
		assert!(!app.stage.native_prompt(id).expect("the prompt").armed);
	}

	#[test]
	#[cfg(desktop)]
	fn a_command_ends_ask_even_within_one_drain() {
		let (mut app, id, _) = window(false);
		shell_writes(&mut app, id, READY);
		shell_writes(&mut app, id, PROMPT);
		show_ask(&mut app, id);
		// A short command runs and the next prompt shows before the
		// window draws again; a question asked before it is over too.
		app.session.submitting(id, b"\r");
		let term = app
			.session
			.pane_mut(id)
			.and_then(|p| p.term.as_mut())
			.expect("the term");
		term.screen_mut().feed(ASKED);
		term.screen_mut().feed(PROMPT);
		term
			.screen_mut()
			.feed(b"\x1b_tbr;x;{\"line\":\"true\"}\x1b\\\r\n\x1b]133;C\x07");
		term.screen_mut().feed(b"\x1b]133;D;0\x07");
		term.screen_mut().feed(READY);
		term.screen_mut().feed(PROMPT);
		app.session.poll();
		sync(&mut app);
		assert!(
			app.stage
				.native_prompt(id)
				.expect("the prompt")
				.ask
				.is_none()
		);
	}
}
