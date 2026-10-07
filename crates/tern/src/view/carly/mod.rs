//! Carly, the personal assistant (⌘ tapped twice, palette Ask Carly…).
//!
//! A liquid glass pill at the window's top right in Siri's shape (her small
//! glyph, "Ask Carly…", the microphone, which turns into a spinner around a
//! stop button while she thinks and the field says so; a close button on the
//! corner while the pointer is over her)
//! over a card holding her last answer, no thread: each question replaces
//! it, while omp keeps the conversation. She stays
//! above web pages: the pill, the card and the × cut holes in the native
//! views under them (`data-web-hole`).
//!
//! She runs on the user's omp ([`stencil_carly`]: `omp --mode rpc` on the
//! model Settings › Carly picks, `@smol` by default) with Tern's tools
//! ([`tools`]): she looks around, reads blocks, types into terminals,
//! switches tabs and blocks, opens things, runs Tern's commands and draws
//! on canvas blocks ([`canvas`]). Each
//! request carries the block the user was looking at when they opened her
//! ([`tools::context`]); the pill's placeholder names it. The microphone
//! starts omp's realtime voice, which talks and hands the work to the same
//! agent; with Settings › Carly › Start with voice, opening her does too. Her
//! memory is a folder of Markdown (Settings › Carly › Open
//! memory); the first window runs her heartbeat, whose alerts open the card
//! without taking the keys (and post a notification while the window is in
//! the background).
//!
//! Esc anywhere in her, the corner's ×, or ⌘ twice again closes her (the
//! voice stops; a turn under way goes on and its answer comes back as a
//! toast); a press outside closes her when she is idle. A press on her card
//! keeps the keys with her. ↵ asks (the field empties) with the attachments
//! whose tokens the field holds ([`attach`]: what a paste of files, an image
//! or a long text becomes), ↵ on an empty field is a click on the microphone,
//! ↑/↓ walk the questions asked, `/new` starts a new conversation, a click on
//! the glyph or the spinner's stop stops her mid-turn (as omp does when it
//! stops answering for a while).
//!
//! Headless windows never start omp: the `carly …` world commands play her
//! states ([`world`]).

pub mod attach;
pub mod canvas;
pub mod lua;
pub mod tasks;
pub mod tools;
pub mod world;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stencil_carly::{Agent, Answer, Call, Event, Origin, ToolState, Voice};
use stencil_icons::Icon;
use stencil_kit::{MarkdownHandle, MarkdownView, ToastLevel};
use stencil_ui::{
	Component as _, Event as UiEvent, EventKind, Key, NodeId, Tag, Ui,
	css::{Property as P, TransformFn},
	ui,
};
use stencil_window::Wake;

use super::Tern;

/// The notification a heartbeat alert posts (its click opens Carly).
pub const NOTIFICATION: &str = "carly";

/// Ticks in the thinking spinner (`.cy-spin`).
const SPIN_TICKS: u8 = 12;

/// How often a `send_input` wait is looked at between output.
const WAIT_TICK: Duration = Duration::from_millis(150);

/// Carly in the window (a [`Tern`] field).
#[derive(Default)]
pub struct Carly {
	/// The mounted DOM.
	nodes: Nodes,
	/// She shows.
	open: bool,
	/// An unsolicited task peek, without keyboard focus.
	peek: bool,
	/// Invalidates delayed quiet-peek dismissal after interaction.
	peek_epoch: u64,
	/// Window-owned scheduled tasks.
	tasks: tasks::State,
	/// What held focus when she opened.
	restore: Option<NodeId>,
	/// The block the user was on when she opened.
	target: Option<u64>,
	/// The agent (desktop windows; none headless).
	agent: Option<Agent>,
	/// The turns events can still reach, oldest first: the card shows the
	/// last; earlier ones stay while under way.
	turns: Vec<Turn>,
	/// `send_input` calls waiting for output, by call id.
	waits: Vec<(String, tools::Pending)>,
	/// Scratch VM shared by this conversation's Lua calls.
	lua: Option<lua::State>,
	/// The first pre-mutation arrangement in the current Carly turn.
	pub(crate) arrangement: Option<(u64, Origin, crate::session::Arrangement)>,
	/// Window operations awaiting terminal output, held by their Lua VM.
	pub(crate) pending: Vec<crate::plugins::pending::Pending>,
	/// The one timer re-polling window-kind awaits.
	pub(crate) pending_timer: Option<Instant>,
	/// Wakes this window when Carly's VM workers complete.
	wake: Option<Wake>,
	/// When the poll timer fires.
	timer: Option<Instant>,
	/// The realtime voice.
	voice: VoiceView,
	/// Questions asked, oldest first (↑ recalls them).
	pub(crate) history: Vec<String>,
	/// The question ↑ shows.
	recall: Option<usize>,
	/// What the user pasted as attachments, their tokens in the field.
	attached: Vec<attach::Attached>,
	/// A problem shown under the pill (omp missing, the voice failed).
	notice: Option<String>,
	/// The field's placeholder (it names the block she knows).
	placeholder: String,
	/// The last `carly tool` world command's answer.
	pub(crate) last: Option<Answer>,
	/// A `carly tool` world command's `send_input` waiting for output.
	world: Option<tools::Pending>,
	/// What the root's attributes last showed.
	shown: Option<(String, bool)>,
}

/// The pill's and card's nodes.
#[derive(Clone, Copy, Debug, Default)]
struct Nodes {
	/// `#carly`.
	root:   NodeId,
	/// The orb button.
	orb:    NodeId,
	/// The question field.
	input:  NodeId,
	/// The microphone button.
	mic:    NodeId,
	/// The × on the pill's corner.
	close:  NodeId,
	/// The card under the pill.
	card:   NodeId,
	/// The turns.
	log:    NodeId,
	/// The notice line.
	notice: NodeId,
}

/// The realtime voice as the pill shows it.
#[derive(Clone, Debug, Default)]
struct VoiceView {
	/// It is on (or starting).
	on:    bool,
	/// omp's phase (`listening`, `speaking`, …).
	phase: String,
	/// The louder of microphone and speaker (0–1).
	level: f32,
}

/// Where a turn came from, as the card shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
	/// Typed.
	Asked,
	/// Spoken.
	Spoken,
	/// A scheduled background turn.
	Task,
	/// A background result needing attention.
	Alert,
}

/// One exchange in the card.
struct Turn {
	/// Where it came from.
	kind:     Kind,
	/// Its agent has actually started (queued questions cannot take events).
	started:  bool,
	/// The scheduled task, including heartbeat zero.
	task:     Option<stencil_carly::schedule::TaskId>,
	/// The question (typed, or what the voice heard).
	asked:    String,
	/// The heard transcript is final.
	heard:    bool,
	/// Its tool calls, in order.
	steps:    Vec<Step>,
	/// The user unfolded its steps.
	unfolded: bool,
	/// The agent's reply (Markdown).
	reply:    String,
	/// What the voice said.
	said:     String,
	/// Why it failed.
	error:    Option<String>,
	/// It ended.
	done:     bool,
	/// Its DOM, once drawn.
	dom:      Option<TurnDom>,
	/// It changed since it was drawn.
	dirty:    bool,
}

impl Turn {
	fn new(kind: Kind, asked: String) -> Self {
		Self {
			kind,
			started: false,
			task: None,
			asked,
			heard: kind != Kind::Spoken,
			steps: Vec::new(),
			unfolded: false,
			reply: String::new(),
			said: String::new(),
			error: None,
			done: false,
			dom: None,
			dirty: true,
		}
	}

	/// What the card shows as the answer: the voice's words, else the
	/// agent's reply.
	fn answer(&self) -> &str {
		if self.said.is_empty() {
			&self.reply
		} else {
			&self.said
		}
	}

	/// Whether the card has something of it to show: work, an answer or a
	/// failure (until then the pill's spinner is all she shows).
	fn shows(&self) -> bool {
		matches!(self.kind, Kind::Alert | Kind::Task)
			|| !self.steps.is_empty()
			|| !self.answer().is_empty()
			|| self.error.is_some()
	}
}

/// One tool call of a turn: a row in its steps.
struct Step {
	/// The call's id.
	id:      String,
	/// What it does: omp's intent, the host tool's label or a command line.
	label:   String,
	state:   ToolState,
	/// The label is a command line (mono).
	command: bool,
}

/// A turn's steps (`.cy-steps`).
struct StepsDom {
	root:   NodeId,
	/// The head folding two or more.
	head:   NodeId,
	/// The head's icon slot, label, step count and failure count.
	icon:   NodeId,
	label:  NodeId,
	count:  NodeId,
	failed: NodeId,
	/// The state the head's icon shows.
	tone:   Option<ToolState>,
	/// The rows' parent.
	list:   NodeId,
	/// The rows drawn, in step order: row, icon slot, the state shown.
	rows:   Vec<(NodeId, NodeId, ToolState)>,
}

/// A turn's nodes.
struct TurnDom {
	/// `.cy-turn`.
	root:  NodeId,
	/// Its steps.
	steps: StepsDom,
	/// The answer.
	reply: MarkdownHandle<Tern>,
	/// The answer it shows.
	shown: String,
	/// The error line.
	error: NodeId,
}

/// Mounts the hidden pill and card into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	// The root takes focus from a press on her card, so Esc and ⌘C stay hers.
	let r = ui!(ui, body =>
		<div id="carly" class="tn-carly" role="dialog" aria-label="Carly" tabindex="-1" hidden
			data-phase="idle" on:keydown={escape}>
			<div class="cy-pill" data-web-hole
				on:pointerenter={|app: &mut Tern, _| hover(app, true)}
				on:pointerleave={|app: &mut Tern, _| hover(app, false)}>
				<span class="cy-glow" aria-hidden="true"></span>
				<button ref=orb class="cy-orb" title="Carly" aria-label="Carly"
					on:click={|app: &mut Tern, _| orb(app)}>
					<span class="cy-blob a" aria-hidden="true"></span>
					<span class="cy-blob b" aria-hidden="true"></span>
					<span class="cy-blob c" aria-hidden="true"></span>
				</button>
				<input ref=input class="cy-input" autocomplete="off" spellcheck="false" placeholder="Ask Carly"
					aria-label="Ask Carly" on:keydown={keydown}
					on:input={|app: &mut Tern, _| app.carly.recall = None}/>
				<button ref=mic class="cy-mic" title="Talk to Carly" aria-label="Talk to Carly" aria-pressed="false"
					on:click={|app: &mut Tern, _| toggle_voice(app)}>
					<i:mic/>
				</button>
				<button ref=spin class="cy-spin" title="Stop" aria-label="Stop Carly"
					on:click={|app: &mut Tern, _| stop(app)}>
					<i:stop/>
				</button>
			</div>
			<button ref=close class="cy-close" title="Close  Esc" aria-label="Close Carly"
				on:pointerenter={|app: &mut Tern, _| hover(app, true)}
				on:pointerleave={|app: &mut Tern, _| hover(app, false)}
				on:click={|app: &mut Tern, _| close(app)}>
				<i:x/>
			</button>
			<div ref=card class="cy-card" data-web-hole hidden>
				<div ref=log class="cy-log" role="log" aria-live="polite"></div>
				<div ref=notice class="cy-notice" hidden></div>
			</div>
		</div>
	);
	// The ticks go round the ring; `--i` staggers their fade (carly.css).
	for i in 0..SPIN_TICKS {
		let tick = ui.create(Tag::Span);
		ui.add_class(tick, "cy-tick");
		let angle = f32::from(i) * 360.0 / f32::from(SPIN_TICKS);
		ui.style(tick)
			.set(P::Transform, TransformFn::rotate(angle))
			.var("--i", f32::from(i));
		ui.append(r.spin, tick);
	}
	app.carly.nodes = Nodes {
		root:   r.root,
		orb:    r.orb,
		input:  r.input,
		mic:    r.mic,
		close:  r.close,
		card:   r.card,
		log:    r.log,
		notice: r.notice,
	};
	ui.on_capture(body, EventKind::PointerDown, |app: &mut Tern, ev| {
		if !app.carly.open {
			return;
		}
		if app.ui.closest(ev.target, "#carly").is_some() {
			if app.carly.peek {
				app.carly.peek = false;
				app.carly.peek_epoch = app.carly.peek_epoch.wrapping_add(1);
				open(app);
			}
		} else if app.carly.peek || !working(app) {
			close(app);
		}
	});
}

/// Gives Carly her agent once the window can be woken: desktop windows
/// that keep state; headless runs never start omp.
pub fn set_wake(app: &mut Tern, wake: Wake) {
	app.carly.wake = Some(wake.clone());
	if app.session.ephemeral() || app.carly.agent.is_some() {
		return;
	}
	let Some(mut agent) = agent(app) else {
		return;
	};
	agent.set_wake(wake);
	app.carly.agent = Some(agent);
	configure(app);
}

/// Carly's memory folder: `carly` in Tern's configuration directory.
pub fn workspace() -> Option<std::path::PathBuf> {
	crate::settings::config_dir().map(|dir| dir.join("carly"))
}

/// The agent over this window's paths and Tern's tools; `None` without a
/// configuration or cache directory.
fn agent(app: &Tern) -> Option<Agent> {
	let workspace = workspace()?;
	let key = app.session.window_key();
	let window = if key.is_empty() { "main" } else { key };
	let state = stencil_platform::user::Env::current()
		.cache_dir("Tern")?
		.join("carly")
		.join(window);
	Some(Agent::new(stencil_carly::Config {
		launcher: std::sync::Arc::new(launch_omp),
		model: app.session.settings.carly.model().to_owned(),
		workspace,
		state,
		host: stencil_carly::prompt::Host {
			name:  String::from("Tern"),
			guide: String::from(tools::GUIDE),
		},
		tools: tools::definitions(),
		idle: stencil_carly::IDLE,
	}))
}

/// The omp command: `$TERN_CARLY_OMP` (a development build), else the
/// user's omp ([`crate::omp`]).
fn launch_omp() -> Result<std::process::Command, String> {
	match std::env::var_os("TERN_CARLY_OMP").filter(|p| !p.is_empty()) {
		Some(program) => Ok(crate::omp::command_at(program.as_ref())),
		None => crate::omp::command()
			.ok_or_else(|| String::from("omp not found: Carly runs on omp, install it from omp.sh")),
	}
}

/// Applies Settings › Carly: the model, and the heartbeat in the first
/// window.
pub fn configure(app: &mut Tern) {
	let settings = &app.session.settings.carly;
	let model = settings.model().to_owned();
	if let Some(agent) = &mut app.carly.agent {
		agent.set_model(&model);
	}
	tasks::configure(app);
	schedule(app);
}

/// Whether Carly shows.
pub const fn is_open(app: &Tern) -> bool {
	app.carly.open
}

/// Opens Carly with the keys, or closes her when she has them (⌘ twice).
pub fn toggle(app: &mut Tern) {
	let held = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, "#carly").is_some());
	if app.carly.open && held {
		close(app);
	} else {
		summon(app);
	}
}

/// Opens Carly with the keys at the user's call (⌘ twice, the palette): when
/// that shows her (she was closed or only peeking), Settings › Carly › Start
/// with voice turns the microphone on.
pub fn summon(app: &mut Tern) {
	let shows = !app.carly.open || app.carly.peek;
	open(app);
	if shows && app.session.settings.carly.voice_on_open && !app.carly.voice.on {
		toggle_voice(app);
	}
}

/// Opens Carly with the keys in her field, knowing the block the user is
/// on.
pub fn open(app: &mut Tern) {
	app.carly.peek = false;
	app.carly.peek_epoch = app.carly.peek_epoch.wrapping_add(1);
	super::menus::close(app);
	super::palette::close(app);
	if !app.carly.open {
		app.carly.restore = super::palette::opener(app);
		show(app);
	}
	let Nodes { root, input, .. } = app.carly.nodes;
	// While she works the field is disabled: her root takes the keys (Esc).
	if app.ui.attr(input, "disabled").is_some() {
		app.ui.focus(root);
	} else {
		app.ui.focus(input);
		app.ui.select_input(input);
	}
}

/// Shows Carly without moving the keys (an alert).
fn show(app: &mut Tern) {
	let c = &mut app.carly;
	c.open = true;
	c.target = app.session.focus_id();
	let placeholder = c.target.and_then(|id| app.session.pane(id)).map_or_else(
		|| String::from("Ask Carly"),
		|p| format!("Ask Carly about “{}”", clip(&p.label(), 32)),
	);
	let (root, input) = (c.nodes.root, c.nodes.input);
	// While she thinks the field says so ([`sync`]).
	if app.ui.attr(input, "disabled").is_none() {
		app.ui.set_attr(input, "placeholder", placeholder.clone());
	}
	c.placeholder = placeholder;
	app.ui.remove_attr(root, "hidden");
	sync(app);
}

/// Closes Carly (the voice stops); the keys go back to the block.
pub fn close(app: &mut Tern) {
	if !app.carly.open {
		return;
	}
	if app.carly.voice.on
		&& let Some(agent) = &mut app.carly.agent
	{
		agent.voice_stop();
	}
	hover(app, false);
	let c = &mut app.carly;
	c.open = false;
	c.peek = false;
	c.peek_epoch = c.peek_epoch.wrapping_add(1);
	c.recall = None;
	let root = c.nodes.root;
	let moved = c.target != app.session.focus_id();
	let restore = c.restore.take();
	app.ui.set_attr(root, "hidden", true);
	if app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, "#carly").is_some())
	{
		app.ui.blur();
		super::stage::return_focus(app, if moved { None } else { restore });
	}
}

/// Opens Carly and submits a question from a plugin's user-initiated handler.
pub fn ask(app: &mut Tern, text: &str) {
	open(app);
	app.ui.set_input_value(app.carly.nodes.input, text);
	submit(app);
}

/// Asks what her field holds, with the attachments of its tokens, about what
/// the user is looking at and empties it, so the next opening starts blank
/// (↑ recalls the question); `/new` starts a new conversation instead, and
/// an empty field is a click on the microphone.
fn submit(app: &mut Tern) {
	let input = app.carly.nodes.input;
	let (text, attached) = attach::take(app);
	let text = text.trim().to_owned();
	if text.is_empty() {
		toggle_voice(app);
		return;
	}
	if text == "/new" {
		app.ui.set_input_value(input, "");
		new_conversation(app);
		return;
	}
	app.ui.set_input_value(input, "");
	app.carly.history.push(text.clone());
	// The field is empty: ↑ recalls the question just asked.
	app.carly.recall = None;
	app.carly.notice = None;
	push(app, Turn::new(Kind::Asked, text.clone()));
	let target = app.carly.target.or_else(|| app.session.focus_id());
	let context = tools::context(app, target);
	match &mut app.carly.agent {
		Some(agent) => agent.ask(&text, attached, &context),
		// Headless windows play her side with `carly …`; a desktop window
		// without one had no folder to keep her state in.
		None if !app.session.ephemeral() => {
			let why = String::from("Carly needs Tern's configuration and cache folders");
			apply(app, Event::Failed(why));
		},
		None => {},
	}
	// The spinner turns at once, before omp says anything.
	sync(app);
	poll(app);
}

/// Queues a clicked canvas action without taking the keys from its pane.
pub fn act(app: &mut Tern, pane: u64, payload: &str) {
	let context = tools::context(app, Some(pane));
	app.carly.target = Some(pane);
	app.carly.notice = None;
	push(app, Turn::new(Kind::Asked, String::from("Canvas action")));
	match &mut app.carly.agent {
		Some(agent) => agent.act(payload, &context),
		None if app.session.ephemeral() => {
			app.carly.last = Some(Answer::ok(stencil_carly::prompt::action(&context, payload)));
		},
		None => apply(
			app,
			Event::Failed(String::from("Carly needs Tern's configuration and cache folders")),
		),
	}
	sync(app);
	poll(app);
}

/// The pointer over the pill (or the ×) shows the corner's × (CSS
/// `:hover`); over a web page it cuts through the page then, as the pill
/// and the card always do.
fn hover(app: &mut Tern, on: bool) {
	app.ui.set_attr(app.carly.nodes.close, "data-web-hole", on);
}

/// Starts a new conversation: Carly saves what matters first.
pub fn new_conversation(app: &mut Tern) {
	// Settle host calls before the engine queues its reset. Dropping a wait
	// alone leaves omp's host-tool promise unresolved.
	for (id, _) in app.carly.waits.drain(..) {
		if let Some(agent) = &mut app.carly.agent {
			agent.answer(&id, Answer::err("Conversation reset"));
		}
	}
	if let Some(agent) = &mut app.carly.agent {
		agent.new_conversation();
	}
	for turn in std::mem::take(&mut app.carly.turns) {
		if let Some(dom) = turn.dom {
			app.ui.remove(dom.root);
		}
	}
	app.carly.notice = None;
	if let Some(state) = app.carly.lua.take() {
		crate::plugins::pending::cancel(app, state.vm().lua());
	}
	app.carly.world = None;
	app.carly.arrangement = None;
	sync(app);
}

/// Applies what the agent said, answers its tool calls and finished waits,
/// and schedules the next look.
pub fn poll(app: &mut Tern) {
	let now = Instant::now();
	let events = app
		.carly
		.agent
		.as_mut()
		.map(|a| a.poll(now))
		.unwrap_or_default();
	let changed = !events.is_empty();
	for event in events {
		apply(app, event);
	}
	lua::poll(app);
	tasks::poll(app);
	let waits = std::mem::take(&mut app.carly.waits);
	let before = waits.len();
	let mut left = Vec::with_capacity(before);
	for (id, mut wait) in waits {
		match wait.step(app, now) {
			Some(answer) => {
				if let Some(agent) = &mut app.carly.agent {
					agent.answer(&id, answer);
				}
			},
			None => left.push((id, wait)),
		}
	}
	let answered = left.len() != before;
	app.carly.waits = left;
	if changed || answered {
		sync(app);
	}
	schedule(app);
}

/// Applies one event from the agent.
fn apply(app: &mut Tern, event: Event) {
	match event {
		Event::Started(Origin::Voice) => {
			if !app
				.carly
				.turns
				.last()
				.is_some_and(|t| t.kind == Kind::Spoken && !t.done)
			{
				push(app, Turn::new(Kind::Spoken, String::new()));
			}
			if let Some(turn) = app.carly.turns.last_mut() {
				turn.started = true;
			}
		},
		Event::Started(Origin::Task(id)) => {
			let title = tasks::rows(app)
				.into_iter()
				.find(|row| row.id == id)
				.map_or_else(|| format!("Task #{}", id.0), |row| row.title);
			let mut turn = Turn::new(Kind::Task, title);
			turn.started = true;
			turn.task = Some(id);
			push(app, turn);
			if !app.carly.open {
				show(app);
				app.carly.peek = true;
				app.carly.peek_epoch = app.carly.peek_epoch.wrapping_add(1);
			}
		},
		Event::Started(Origin::User | Origin::Action) => {
			if let Some(turn) = app
				.carly
				.turns
				.iter_mut()
				.find(|t| t.kind == Kind::Asked && !t.started && !t.done)
			{
				turn.started = true;
			}
		},
		Event::Started(Origin::Flush) => {},
		Event::Reply(text) => {
			if let Some(turn) = current(app) {
				turn.reply = text;
				turn.dirty = true;
			}
		},
		Event::Tool(id, label, state) => record(app, Step { id, label, state, command: false }),
		Event::Call(call) => run_call(app, &call),
		Event::Cancel(id) => {
			if let Some((_, tools::Pending::Lua(call))) =
				app.carly.waits.iter().find(|(w, _)| *w == id)
			{
				call.cancel(app);
			}
			app.carly.waits.retain(|(w, _)| *w != id);
		},
		Event::Done(origin, text, error) => {
			if let Origin::Task(id) = origin {
				settle_task(app, id, &text, error);
				finish_arrangement(app, origin);
				return;
			}
			let asked = matches!(origin, Origin::User | Origin::Action);
			if let Some(at) = settling(app, asked) {
				end(app, at, asked, text, error);
			}
			finish_arrangement(app, origin);
		},
		// Never sent, so it captured no arrangement.
		Event::Dropped(Origin::Task(id), why) => settle_task(app, id, "", Some(why)),
		Event::Dropped(_, why) => {
			// Dropped prompts come newest first: each is the newest question
			// still waiting, never the one under way.
			if let Some(at) = app
				.carly
				.turns
				.iter()
				.rposition(|t| t.kind == Kind::Asked && !t.started && !t.done)
			{
				end(app, at, true, String::new(), Some(why));
			}
		},
		Event::Voice(voice) => apply_voice(app, voice),
		Event::Failed(why) => {
			if let Some(turn) = settling(app, true).and_then(|at| app.carly.turns.get_mut(at)) {
				turn.error = Some(why.clone());
				turn.done = true;
				turn.dirty = true;
			}
			app.carly.notice = Some(why);
		},
	}
}

/// Offers one layout undo when the turn that captured it finishes.
fn finish_arrangement(app: &mut Tern, origin: Origin) {
	let Some((_, captured, _)) = &app.carly.arrangement else {
		return;
	};
	if *captured != origin {
		return;
	}
	let (_, _, before) = app.carly.arrangement.take().expect("captured arrangement");
	if before == app.session.snapshot() {
		return;
	}
	let sub = format!("{} tabs · restores splits, names, colors and order", app.session.tabs.len());
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		"Carly rearranged your workspace",
		&sub,
		"Undo",
		"",
		move |app: &mut Tern| {
			if let Err(why) = app.session.restore(&before) {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Info,
					"Could not undo rearrangement",
					why,
				);
			}
			app.render();
			// Restored tabs are not newly opened tabs: show their titles and
			// selected fill now.
			super::tabbar::end_motion(app);
		},
	);
}

/// Runs a host tool call, answering at once or once its wait is over.
fn run_call(app: &mut Tern, call: &Call) {
	let held = app
		.ui
		.focused()
		.filter(|&f| app.carly.open && app.ui.closest(f, "#carly").is_some());
	match tools::run(app, call) {
		tools::Outcome::Now(answer) => {
			if let Some(agent) = &mut app.carly.agent {
				agent.answer(&call.id, answer);
			}
		},
		tools::Outcome::Wait(wait) => app.carly.waits.push((call.id.clone(), wait)),
	}
	// A focus Carly moved leaves her the keys while she shows.
	if let Some(node) = held
		&& app.carly.open
	{
		app.ui.focus(node);
	}
}

/// Applies the voice's news.
fn apply_voice(app: &mut Tern, voice: Voice) {
	match voice {
		Voice::Phase(phase) => app.carly.voice.phase = phase,
		Voice::Levels(input, output) => {
			// Speech's RMS sits around 0.01–0.2: a square root spreads it over
			// the orb's range.
			app.carly.voice.level = (input.max(output) * 4.0).sqrt().min(1.0);
			let root = app.carly.nodes.root;
			app.ui.style(root).var("--cy-level", app.carly.voice.level);
		},
		Voice::Heard(text, last) => {
			if !app
				.carly
				.turns
				.last()
				.is_some_and(|t| t.kind == Kind::Spoken && !t.heard)
			{
				push(app, Turn::new(Kind::Spoken, String::new()));
			}
			// The pill shows what she heard.
			app.ui.set_input_value(app.carly.nodes.input, &text);
			if let Some(turn) = app.carly.turns.last_mut() {
				turn.asked = text;
				turn.heard = last;
				turn.dirty = true;
			}
		},
		Voice::Said(text, last) => {
			if !app
				.carly
				.turns
				.last()
				.is_some_and(|t| t.kind == Kind::Spoken)
			{
				push(app, Turn::new(Kind::Spoken, String::new()));
			}
			if let Some(turn) = app.carly.turns.last_mut() {
				turn.said = text;
				turn.done |= last;
				turn.dirty = true;
			}
		},
		Voice::Ended(error) => {
			app.carly.voice = VoiceView::default();
			app.carly.notice = error;
			for turn in &mut app.carly.turns {
				if turn.kind == Kind::Spoken && !turn.done {
					turn.done = true;
					turn.dirty = true;
				}
			}
		},
	}
}

/// Settles a task in its own turn even when a user's question is queued.
fn settle_task(
	app: &mut Tern,
	id: stencil_carly::schedule::TaskId,
	text: &str,
	error: Option<String>,
) {
	if !app
		.carly
		.turns
		.iter()
		.any(|t| t.task == Some(id) && !t.done)
	{
		apply(app, Event::Started(Origin::Task(id)));
	}
	tasks::finished(app, id, text, error.as_deref());
	let quiet = error.is_none() && stencil_carly::heartbeat::is_ack(text);
	if let Some(turn) = app
		.carly
		.turns
		.iter_mut()
		.find(|t| t.task == Some(id) && !t.done)
	{
		turn.reply = if quiet {
			String::new()
		} else {
			text.to_owned()
		};
		turn.error = error.clone();
		turn.done = true;
		turn.dirty = true;
		if !quiet {
			turn.kind = Kind::Alert;
		}
	}
	if quiet {
		let epoch = app.carly.peek_epoch;
		app.ui.after(1200.0, move |app: &mut Tern| {
			if app.carly.peek && app.carly.peek_epoch == epoch {
				close(app);
			}
		});
	} else {
		if !app.carly.open {
			show(app);
		}
		notify_task(app, error.as_deref().unwrap_or(text));
	}
}

/// Shows a check's direct alert without starting a model turn.
fn task_alert(app: &mut Tern, id: stencil_carly::schedule::TaskId, title: &str, text: &str) {
	let mut turn = Turn::new(Kind::Alert, title.to_owned());
	turn.task = Some(id);
	turn.reply = text.to_owned();
	turn.started = true;
	turn.done = true;
	push(app, turn);
	if !app.carly.open {
		show(app);
	}
	notify_task(app, text);
	sync(app);
}

fn notify_task(app: &mut Tern, text: &str) {
	if !app.session.window_focused {
		app.system.notify(stencil_window::Notification {
			id: String::from(NOTIFICATION),
			title: String::from("Carly"),
			body: clip(text, 240),
			..stencil_window::Notification::default()
		});
	}
}

/// Shows `turn` in the card in place of the last one, dropping the turns
/// that ended (one still under way keeps taking its events, unseen).
fn push(app: &mut Tern, turn: Turn) {
	let Tern { ui, carly, .. } = app;
	carly.turns.retain_mut(|t| {
		if let Some(dom) = t.dom.take() {
			ui.remove(dom.root);
		}
		!t.done
	});
	carly.turns.push(turn);
	// The new answer reads from its top.
	ui.set_scroll(carly.nodes.log, 0.0, 0.0);
}

/// The running turn, never a user's not-yet-started queued question.
fn current(app: &mut Tern) -> Option<&mut Turn> {
	app.carly.turns.iter_mut().find(|t| t.started && !t.done)
}

/// Adds `step` to the running turn, or moves its step with the same id to
/// `step`'s state.
fn record(app: &mut Tern, step: Step) {
	let Some(turn) = current(app) else {
		return;
	};
	match turn.steps.iter_mut().find(|s| s.id == step.id) {
		Some(known) => known.state = step.state,
		None => turn.steps.push(step),
	}
	turn.dirty = true;
}

/// Where the turn an end settles is: for a question or action (`asked`),
/// the running one, else the oldest still waiting, as omp can refuse a
/// request before starting it; otherwise the running turn ([`current`]).
/// Questions dropped before omp got them end apart ([`Event::Dropped`]).
fn settling(app: &Tern, asked: bool) -> Option<usize> {
	let turns = &app.carly.turns;
	if !asked {
		return turns.iter().position(|t| t.started && !t.done);
	}
	let waiting = |t: &Turn| t.kind == Kind::Asked && !t.done;
	turns
		.iter()
		.position(|t| waiting(t) && t.started)
		.or_else(|| turns.iter().position(waiting))
}

/// Ends turn `at` with `text` (kept when empty) and `error`; a question or
/// action (`asked`) that ends while Carly is closed says so in a toast.
fn end(app: &mut Tern, at: usize, asked: bool, text: String, error: Option<String>) {
	let shown = app.carly.open;
	let Some(turn) = app.carly.turns.get_mut(at) else {
		return;
	};
	if !text.is_empty() {
		turn.reply = text;
	}
	turn.error = error;
	turn.done = true;
	turn.dirty = true;
	if !shown && asked {
		let sub = summary(turn);
		stencil_kit::toast_click(&mut app.ui, ToastLevel::Info, "Carly", &sub, |app: &mut Tern| {
			open(app);
		});
	}
}

/// Whether Carly works: a turn under way, the voice on, or a wait.
fn working(app: &Tern) -> bool {
	app.carly.voice.on
		|| !app.carly.waits.is_empty()
		|| app.carly.agent.as_ref().is_some_and(Agent::busy)
		|| app
			.carly
			.turns
			.iter()
			.any(|t| !t.done && t.kind == Kind::Asked && app.carly.agent.is_some())
}

/// The orb: stops a turn under way, else gives the field the keys.
fn orb(app: &mut Tern) {
	if app.carly.agent.as_ref().is_some_and(Agent::busy) {
		stop(app);
	} else {
		app.ui.focus(app.carly.nodes.input);
	}
}

/// Stops the turn under way and the questions waiting behind it.
fn stop(app: &mut Tern) {
	if let Some(agent) = &mut app.carly.agent {
		agent.abort();
	}
	// The waiting questions end now; a turn omp does not stop is timed.
	poll(app);
}

/// The microphone: starts or stops the realtime voice.
fn toggle_voice(app: &mut Tern) {
	let voice = app.session.settings.carly.voice.clone();
	let Some(agent) = &mut app.carly.agent else {
		app.carly.notice = Some(String::from("Carly's voice needs a desktop window"));
		sync(app);
		return;
	};
	if app.carly.voice.on {
		agent.voice_stop();
	} else {
		app.carly.notice = None;
		app.carly.voice = VoiceView { on: true, phase: String::from("connecting"), level: 0.0 };
		agent.voice_start(&voice);
	}
	poll(app);
}

/// Esc anywhere in Carly (her field, a button, the card) closes her.
fn escape(app: &mut Tern, ev: &mut UiEvent) {
	if ev.key == Some(Key::Escape) {
		close(app);
		ev.prevent();
		ev.stop();
	}
}

/// The field's keys: ↵ asks, ↑/↓ walk the questions asked.
fn keydown(app: &mut Tern, ev: &mut UiEvent) {
	let input = app.carly.nodes.input;
	match ev.key {
		Some(Key::Enter) if !ev.mods.shift => submit(app),
		Some(Key::Up) if !app.carly.history.is_empty() => {
			let at = app
				.carly
				.recall
				.map_or(app.carly.history.len() - 1, |n| n.saturating_sub(1));
			app.carly.recall = Some(at);
			let text = app.carly.history[at].clone();
			app.ui.set_input_value(input, &text);
		},
		Some(Key::Down) if app.carly.recall.is_some() => {
			let next = app.carly.recall.map_or(0, |n| n + 1);
			let text = app.carly.history.get(next).cloned().unwrap_or_default();
			app.carly.recall = (next < app.carly.history.len()).then_some(next);
			app.ui.set_input_value(input, &text);
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Draws what changed: the phase, the microphone, the last turn and the
/// notice.
pub fn sync(app: &mut Tern) {
	let phase = phase(app);
	let shown = (phase.clone(), app.carly.voice.on);
	let n = app.carly.nodes;
	if app.carly.shown.as_ref() != Some(&shown) {
		let busy = shown.0 == "thinking";
		if busy
			!= app
				.carly
				.shown
				.as_ref()
				.is_some_and(|(p, _)| p == "thinking")
		{
			hold_field(app, busy);
			// The dimmed field tells thinking from waiting for a question.
			let placeholder = if busy {
				String::from("Thinking…")
			} else {
				app.carly.placeholder.clone()
			};
			app.ui.set_attr(n.input, "placeholder", placeholder);
		}
		app.ui.set_attr(n.root, "data-phase", phase);
		app.ui
			.set_attr(n.mic, "aria-pressed", if shown.1 { "true" } else { "false" });
		app.ui.set_attr(
			n.mic,
			"title",
			if shown.1 {
				"Stop talking"
			} else {
				"Talk to Carly"
			},
		);
		let orb = if working(app) { "Stop Carly" } else { "Carly" };
		app.ui.set_attr(n.orb, "title", orb);
		app.carly.shown = Some(shown);
	}
	let notice = app.carly.notice.clone();
	app.ui.set_attr(n.notice, "hidden", notice.is_none());
	if let Some(notice) = &notice {
		app.ui.set_text(n.notice, notice);
	}
	if let Some(i) = app.carly.turns.len().checked_sub(1)
		&& app.carly.turns[i].dirty
	{
		draw(app, i);
	}
	let shows = app.carly.turns.last().is_some_and(Turn::shows) || notice.is_some();
	app.ui.set_attr(n.card, "hidden", !shows);
}

/// Disables the field (dimmed) while she works on its question, her root
/// taking the keys meanwhile (Esc); the field takes them back once she is
/// done.
fn hold_field(app: &mut Tern, busy: bool) {
	let Nodes { root, input, .. } = app.carly.nodes;
	let focused = app.ui.focused();
	if busy && focused == Some(input) {
		app.ui.focus(root);
	}
	app.ui.set_attr(input, "disabled", busy);
	if !busy && focused == Some(root) {
		app.ui.focus(input);
		app.ui.select_input(input);
	}
}

/// The orb's phase: the voice's, else thinking while a turn runs, else
/// idle.
fn phase(app: &Tern) -> String {
	if app.carly.voice.on {
		return if app.carly.voice.phase.is_empty() {
			String::from("connecting")
		} else {
			app.carly.voice.phase.clone()
		};
	}
	if app.carly.turns.iter().any(|t| !t.done) {
		return String::from("thinking");
	}
	String::from("idle")
}

/// Draws turn `i` (mounting it the first time).
fn draw(app: &mut Tern, i: usize) {
	let log = app.carly.nodes.log;
	if app.carly.turns[i].dom.is_none() {
		let ui = &mut app.ui;
		// An alert, which nobody asked for, says where it came from.
		let turn = &app.carly.turns[i];
		let (alert, head) = (matches!(turn.kind, Kind::Alert | Kind::Task), turn.asked.clone());
		let r = ui!(ui, log =>
			<div class="cy-turn">
				if alert {
					<div class="cy-head"><span class="cy-ic"><i:bell/></span>{head}</div>
				}
				<div ref=steps class="cy-steps" hidden>
					<button ref=fold_head class="cy-steps-head" aria-expanded="false" hidden
						on:click={fold}>
						<span ref=fold_icon class="ic" aria-hidden="true"/>
						<span ref=fold_label class="lbl"/>
						<span ref=fold_count class="meta"/>
						<span ref=fold_failed class="meta failed"/>
						<span class="chev" aria-hidden="true"><i:chev/></span>
					</button>
					<div ref=list class="cy-steps-list"></div>
				</div>
				<div ref=body class="cy-reply"></div>
				<div ref=error class="cy-error" hidden></div>
			</div>
		);
		let reply = MarkdownView::<Tern>::default()
			.streaming(true)
			.mount(ui, r.body);
		app.carly.turns[i].dom = Some(TurnDom {
			root: r.root,
			steps: StepsDom {
				root:   r.steps,
				head:   r.fold_head,
				icon:   r.fold_icon,
				label:  r.fold_label,
				count:  r.fold_count,
				failed: r.fold_failed,
				tone:   None,
				list:   r.list,
				rows:   Vec::new(),
			},
			reply,
			shown: String::new(),
			error: r.error,
		});
	}
	let Tern { ui, carly, .. } = app;
	let turn = &mut carly.turns[i];
	turn.dirty = false;
	let Some(mut dom) = turn.dom.take() else {
		return;
	};
	ui.toggle_class(dom.root, "done", turn.done);
	ui.toggle_class(dom.root, "alert", turn.kind == Kind::Alert);
	ui.toggle_class(dom.root, "spoken", turn.kind == Kind::Spoken);
	draw_steps(ui, &mut dom.steps, turn);
	if dom.shown != turn.answer() {
		dom.reply.set_streaming(!turn.done);
		dom.reply.set_source(ui, turn.answer());
		dom.shown = turn.answer().to_owned();
	}
	ui.set_attr(dom.error, "hidden", turn.error.is_none());
	if let Some(error) = &turn.error {
		ui.set_text(dom.error, error);
	}
	turn.dom = Some(dom);
}

/// Draws `turn`'s steps: a row arrives once and changes state in place.
/// Two or more fold under a head naming the step under way while she works
/// and counting them once she is done; one stands alone.
fn draw_steps(ui: &mut Ui<Tern>, dom: &mut StepsDom, turn: &Turn) {
	let steps = &turn.steps;
	ui.set_attr(dom.root, "hidden", steps.is_empty());
	for (at, step) in steps.iter().enumerate() {
		if let Some((row, icon, shown)) = dom.rows.get_mut(at) {
			if *shown != step.state {
				*shown = step.state;
				tone(ui, *row, *icon, step.state);
			}
			continue;
		}
		let label = step.label.clone();
		let r = ui!(ui, dom.list =>
			<div class="cy-step" title={label.clone()}>
				<span ref=icon class="ic" aria-hidden="true"/>
				<span class="lbl">{label}</span>
			</div>
		);
		ui.toggle_class(r.root, "cmd", step.command);
		tone(ui, r.root, r.icon, step.state);
		dom.rows.push((r.root, r.icon, step.state));
	}
	let Some(last) = steps.last() else {
		return;
	};
	let folds = steps.len() > 1;
	ui.toggle_class(dom.root, "single", !folds);
	ui.set_attr(dom.head, "hidden", !folds);
	ui.set_attr(dom.list, "hidden", folds && !turn.unfolded);
	if !folds {
		return;
	}
	let count = format!("{} steps", steps.len());
	let (label, state, command) = if turn.done {
		(count.as_str(), ToolState::Done, false)
	} else {
		let live = steps
			.iter()
			.rfind(|s| s.state == ToolState::Running)
			.unwrap_or(last);
		(live.label.as_str(), live.state, live.command)
	};
	ui.set_text(dom.label, label);
	ui.toggle_class(dom.head, "cmd", command);
	if dom.tone != Some(state) {
		dom.tone = Some(state);
		tone(ui, dom.head, dom.icon, state);
	}
	ui.set_attr(dom.count, "hidden", turn.done);
	ui.set_text(dom.count, &count);
	let failed = steps
		.iter()
		.filter(|s| s.state == ToolState::Failed)
		.count();
	ui.set_attr(dom.failed, "hidden", failed == 0);
	ui.set_text(dom.failed, &format!("{failed} failed"));
	let (expanded, title) = if turn.unfolded {
		("true", "Hide the steps")
	} else {
		("false", "Show the steps")
	};
	ui.set_attr(dom.head, "aria-expanded", expanded);
	ui.set_attr(dom.head, "title", title);
}

/// Gives `el` `state`'s tone class and puts its icon in `slot`.
fn tone(ui: &mut Ui<Tern>, el: NodeId, slot: NodeId, state: ToolState) {
	let (class, icon) = match state {
		ToolState::Running => ("run", Icon::Sparkle),
		ToolState::Done => ("ok", Icon::Check),
		ToolState::Failed => ("bad", Icon::Warn),
	};
	for tone in ["run", "ok", "bad"] {
		ui.toggle_class(el, tone, tone == class);
	}
	ui.clear_children(slot);
	icon.mount(ui, slot);
}

/// A click (or ⏎/Space) on a turn's steps head folds or unfolds them.
fn fold(app: &mut Tern, ev: &mut UiEvent) {
	let head = ev.current;
	let Some(i) = app
		.carly
		.turns
		.iter()
		.position(|t| t.dom.as_ref().is_some_and(|d| d.steps.head == head))
	else {
		return;
	};
	let turn = &mut app.carly.turns[i];
	turn.unfolded = !turn.unfolded;
	draw(app, i);
}

/// Schedules a poll for when the agent next has something to do on its
/// own, or soon while a wait runs.
fn schedule(app: &mut Tern) {
	let now = Instant::now();
	let waits = app
		.carly
		.waits
		.iter()
		.map(|(_, w)| w.deadline().min(now + WAIT_TICK))
		.chain(lua::deadline(app))
		.min();
	let background = tasks::due(app);
	let waits = waits.into_iter().chain(background).min();
	let due = match (app.carly.agent.as_ref().and_then(Agent::due), waits) {
		(Some(a), Some(b)) => Some(a.min(b)),
		(a, b) => a.or(b),
	};
	let Some(due) = due else {
		return;
	};
	if app.carly.timer.is_some_and(|t| t > now && t <= due) {
		return;
	}
	app.carly.timer = Some(due);
	let ms = due.saturating_duration_since(now).as_secs_f64() * 1000.0 + 1.0;
	app.ui.after(ms, |app: &mut Tern| {
		app.carly.timer = None;
		poll(app);
	});
}

/// A toast's line for a finished turn: its error, else its answer's first
/// line.
fn summary(turn: &Turn) -> String {
	turn.error.clone().unwrap_or_else(|| {
		// The first line of prose or code, never a Markdown fence.
		let answer = turn.answer();
		let line = answer
			.lines()
			.find(|line| !line.trim_start().starts_with("```") && !line.trim().is_empty());
		clip(line.unwrap_or_default(), 120)
	})
}

/// `text` cut to `max` characters with an ellipsis.
fn clip(text: &str, max: usize) -> String {
	let text = text.trim();
	if text.chars().count() <= max {
		return text.to_owned();
	}
	let cut: String = text.chars().take(max.saturating_sub(1)).collect();
	format!("{}…", cut.trim_end())
}

/// Carly for `state`: whether she shows, her phase, the block she knows,
/// the turns and the voice.
pub fn state(app: &Tern) -> Value {
	let c = &app.carly;
	json!({
		"open": c.open,
		"peek": c.peek,
		"tasks": tasks::info(app),
		"phase": phase(app),
		"target": c.target,
		"field": app.ui.input_value(c.nodes.input),
		"attachments": attach::state(app),
		"placeholder": c.placeholder,
		"notice": c.notice,
		"voice": c.voice.on.then(|| json!({ "phase": c.voice.phase, "level": c.voice.level })),
		"turns": c.turns.iter().map(|t| json!({
			"kind": match t.kind { Kind::Asked => "asked", Kind::Spoken => "spoken",
				Kind::Task => "task", Kind::Alert => "alert" },
			"started": t.started,
			"task": t.task.map(|id| id.0),
			"asked": t.asked,
			"steps": t.steps.iter().map(|s| json!({ "label": s.label, "state": format!("{:?}", s.state).to_lowercase() })).collect::<Vec<_>>(),
			"unfolded": t.unfolded,
			"answer": t.answer(),
			"error": t.error,
			"done": t.done,
		})).collect::<Vec<_>>(),
		"last_tool": c.last.as_ref().map(|a| json!({ "text": a.text, "error": a.error })),
	})
}

#[cfg(all(test, unix))]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// An omp that starts each prompt, says "Partial" and settles the turn
	/// only when stopped.
	const SLOW_OMP: &str = r#"
echo '{"type":"ready"}'
while IFS= read -r line; do
	id=$(printf '%s' "$line" | sed -n 's/^{"id":"\([^"]*\)".*/\1/p')
	case $line in
	*'"type":"prompt"'*)
		running=$id
		echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"prompt\",\"success\":true}"
		echo '{"type":"agent_start"}'
		echo '{"type":"message_update","messageId":"m","assistantMessageEvent":{"type":"text_delta","delta":"Partial"}}' ;;
	*'"type":"abort"'*)
		echo '{"type":"agent_end"}'
		echo "{\"type\":\"prompt_result\",\"id\":\"$running\",\"status\":\"aborted\"}" ;;
	esac
done
"#;

	/// Polls Carly until `done` holds.
	fn until(app: &mut Tern, what: &str, done: impl Fn(&Tern) -> bool) {
		let deadline = Instant::now() + Duration::from_secs(10);
		while !done(&*app) {
			assert!(Instant::now() < deadline, "timed out waiting for {what}");
			std::thread::sleep(Duration::from_millis(10));
			poll(app);
		}
	}

	#[test]
	fn a_stop_ends_the_waiting_action_and_the_running_question_each_in_its_own_turn() {
		let dir = tempfile::tempdir().expect("a temporary directory");
		let script = dir.path().join("omp.sh");
		std::fs::write(&script, SLOW_OMP).unwrap();
		let mut app = Tern::new(Session::new(Settings::default(), dir.path().to_owned(), true));
		let mut agent = Agent::new(stencil_carly::Config {
			launcher:  Arc::new(move || {
				let mut command = std::process::Command::new("/bin/sh");
				command.arg(&script);
				Ok(command)
			}),
			model:     String::from("@smol"),
			workspace: dir.path().join("workspace"),
			state:     dir.path().join("state"),
			host:      stencil_carly::prompt::Host {
				name:  String::from("Tern"),
				guide: String::new(),
			},
			tools:     Vec::new(),
			idle:      stencil_carly::IDLE,
		});
		agent.set_wake(Arc::new(|| {}));
		app.carly.agent = Some(agent);

		app.ui
			.set_input_value(app.carly.nodes.input, "What failed?");
		submit(&mut app);
		until(&mut app, "the question to start", |app| {
			app.carly.turns[0].started && app.carly.turns[0].reply == "Partial"
		});
		let pane = app.session.focus_id().expect("a focused block");
		act(&mut app, pane, r#"{"act":"retry"}"#);
		assert_eq!(app.carly.turns.len(), 2);
		assert!(!app.carly.turns[1].started, "the action waits behind the question");

		stop(&mut app);
		// The action, never sent, ends at once.
		let action = &app.carly.turns[1];
		assert!(action.done);
		assert_eq!(action.error.as_deref(), Some("Stopped"));

		until(&mut app, "the question to settle", |app| app.carly.turns[0].done);
		let (question, action) = (&app.carly.turns[0], &app.carly.turns[1]);
		assert_eq!(
			(question.reply.as_str(), question.error.as_deref()),
			("Partial", Some("Stopped"))
		);
		assert_eq!(
			(action.reply.as_str(), action.error.as_deref()),
			("", Some("Stopped")),
			"the question's reply reached the action"
		);
	}
}
