//! Carly, the personal assistant (⇧⌘Space, palette Ask Carly…).
//!
//! A liquid glass pill at the window's top right in Siri's shape (her small
//! glyph, "Ask Carly…", the microphone, which turns into a spinner while
//! she thinks; a close button on the corner while the pointer is over her)
//! over a card holding her last answer. Like Siri the pill keeps the question
//! (what she heard, for the voice) and the card only the answer, no thread:
//! each question replaces it, while omp keeps the conversation. She stays
//! above web pages: the pill, the card and the × cut holes in the native
//! views under them (`data-web-hole`).
//!
//! She runs on the user's omp ([`stencil_carly`]: `omp --mode rpc` on the
//! model Settings › Carly picks, `@smol` by default) with Tern's tools
//! ([`tools`]): she looks around, reads blocks, types into terminals,
//! switches tabs and blocks, opens things and runs Tern's commands. Each
//! request carries the block the user was looking at when they opened her
//! ([`tools::context`]); the pill's placeholder names it. The microphone
//! starts omp's realtime voice, which talks and hands the work to the same
//! agent. Her memory is a folder of Markdown (Settings › Carly › Open
//! memory); the first window runs her heartbeat, whose alerts open the card
//! without taking the keys (and post a notification while the window is in
//! the background).
//!
//! Esc anywhere in her, the corner's ×, or ⇧⌘Space again closes her (the
//! voice stops; a turn under way goes on and its answer comes back as a
//! toast); a press outside closes her when she is idle. A press on her card
//! keeps the keys with her. ↵ asks (the question stays in the field,
//! selected, so typing replaces it), ↑/↓ walk the questions asked, `/new`
//! starts a new conversation, a click on the glyph stops her mid-turn.
//!
//! Headless windows never start omp: the `carly …` world commands play her
//! states ([`world`]).

pub mod tools;
pub mod world;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stencil_carly::{Agent, Answer, Call, Event, Origin, ToolState, Voice};
use stencil_icons::Icon;
use stencil_kit::{MarkdownHandle, MarkdownView, ToastLevel, lens::Lenses};
use stencil_ui::{
	Component as _, Event as UiEvent, EventKind, Key, NodeId, Tag,
	css::{Property as P, TransformFn},
	ui,
};
use stencil_window::Wake;

use super::Tern;

/// The notification a heartbeat alert posts (its click opens Carly).
pub const NOTIFICATION: &str = "carly";

/// The pill's `backdrop-filter: url(#carly-lens)`.
const LENS: &str = "carly-lens";

/// The pill's size in CSS px (`.cy-pill`), the lens map's shape.
const PILL: [u32; 2] = [440, 48];

/// The lens's displacement per channel (R, G, B): the edge bends what is
/// behind it, splitting colors a little.
const LENS_SCALE: [f32; 3] = [-44.0, -50.0, -56.0];

/// Ticks in the thinking spinner (`.cy-spin`).
const SPIN_TICKS: u8 = 12;

/// How often a `send_input` wait is looked at between output.
const WAIT_TICK: Duration = Duration::from_millis(150);

/// Carly in the window (a [`Tern`] field).
#[derive(Default)]
pub struct Carly {
	/// The mounted DOM.
	nodes:       Nodes,
	/// She shows.
	open:        bool,
	/// What held focus when she opened.
	restore:     Option<NodeId>,
	/// The block the user was on when she opened.
	target:      Option<u64>,
	/// The agent (desktop windows; none headless).
	agent:       Option<Agent>,
	/// The turns events can still reach, oldest first: the card shows the
	/// last; earlier ones stay while under way.
	turns:       Vec<Turn>,
	/// `send_input` calls waiting for output, by call id.
	waits:       Vec<(String, tools::Wait)>,
	/// When the poll timer fires.
	timer:       Option<Instant>,
	/// The realtime voice.
	voice:       VoiceView,
	/// Questions asked, oldest first (↑ recalls them).
	history:     Vec<String>,
	/// The question ↑ shows.
	recall:      Option<usize>,
	/// A problem shown under the pill (omp missing, the voice failed).
	notice:      Option<String>,
	/// The field's placeholder (it names the block she knows).
	placeholder: String,
	/// The last `carly tool` world command's answer.
	last:        Option<Answer>,
	/// A `carly tool` world command's `send_input` waiting for output.
	world:       Option<tools::Wait>,
	/// What the root's attributes last showed.
	shown:       Option<(String, bool)>,
	/// The pill's refraction map.
	lenses:      Lenses,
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
	/// A heartbeat alert.
	Alert,
}

/// One exchange in the card.
struct Turn {
	/// Where it came from.
	kind:  Kind,
	/// The question (typed, or what the voice heard).
	asked: String,
	/// The heard transcript is final.
	heard: bool,
	/// Tool chips: call id, label, state.
	chips: Vec<(String, String, ToolState)>,
	/// The agent's reply (Markdown).
	reply: String,
	/// What the voice said.
	said:  String,
	/// Why it failed.
	error: Option<String>,
	/// It ended.
	done:  bool,
	/// Its DOM, once drawn.
	dom:   Option<TurnDom>,
	/// It changed since it was drawn.
	dirty: bool,
}

impl Turn {
	fn new(kind: Kind, asked: String) -> Self {
		Self {
			kind,
			asked,
			heard: kind != Kind::Spoken,
			chips: Vec::new(),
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
		self.kind == Kind::Alert
			|| !self.chips.is_empty()
			|| !self.answer().is_empty()
			|| self.error.is_some()
	}
}

/// A turn's nodes.
struct TurnDom {
	/// `.cy-turn`.
	root:  NodeId,
	/// The chips row.
	chips: NodeId,
	/// The answer.
	reply: MarkdownHandle<Tern>,
	/// The answer it shows.
	shown: String,
	/// The error line.
	error: NodeId,
}

/// Mounts the hidden pill and card into `<body>` and registers the pill's
/// lens.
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
				<span ref=spin class="cy-spin" aria-hidden="true"></span>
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
		if app.carly.open && app.ui.closest(ev.target, "#carly").is_none() && !working(app) {
			close(app);
		}
	});
	let h = f64::from(PILL[1]);
	app.carly
		.lenses
		.set(&mut app.ui, LENS, PILL, h / 2.0, h * 0.42, LENS_SCALE, 0.25);
}

/// Gives Carly her agent once the window can be woken: desktop windows
/// that keep state; headless runs never start omp.
pub fn set_wake(app: &mut Tern, wake: Wake) {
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
		host: stencil_carly::prompt::Host { name: String::from("Tern"), guide: tools::guide() },
		tools: tools::definitions(),
		idle: stencil_carly::IDLE,
	}))
}

/// The omp command: `$TERN_CARLY_OMP` (a development build), else the omp
/// on the login shell's `PATH` or in its install directories, in the login
/// shell's environment.
fn launch_omp() -> Result<std::process::Command, String> {
	let env = crate::login_env::pane("omp", &[]);
	let program = match std::env::var_os("TERN_CARLY_OMP").filter(|p| !p.is_empty()) {
		Some(program) => std::path::PathBuf::from(program),
		None => stencil_git::omp::find_omp(env)
			.ok_or_else(|| String::from("omp not found: Carly runs on omp, install it from omp.sh"))?,
	};
	let mut command = std::process::Command::new(program);
	if let Some(env) = env {
		command.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
	}
	stencil_platform::console::windowless(&mut command);
	Ok(command)
}

/// Applies Settings › Carly: the model, and the heartbeat in the first
/// window.
pub fn configure(app: &mut Tern) {
	let settings = &app.session.settings.carly;
	let first = app.session.window_key().is_empty();
	let every = (first && settings.heartbeat > 0)
		.then(|| Duration::from_secs(u64::from(settings.heartbeat) * 60));
	let model = settings.model().to_owned();
	if let Some(agent) = &mut app.carly.agent {
		agent.set_model(&model);
		agent.set_heartbeat(every);
	}
	schedule(app);
}

/// Whether Carly shows.
pub const fn is_open(app: &Tern) -> bool {
	app.carly.open
}

/// Opens Carly with the keys, or closes her when she has them (⇧⌘Space).
pub fn toggle(app: &mut Tern) {
	let held = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, "#carly").is_some());
	if app.carly.open && held {
		close(app);
	} else {
		open(app);
	}
}

/// Opens Carly with the keys in her field, knowing the block the user is
/// on.
pub fn open(app: &mut Tern) {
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
	app.ui.set_attr(input, "placeholder", placeholder.clone());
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

/// Asks what her field holds about what the user is looking at. The pill
/// keeps the question, selected so typing replaces it (Siri's way); `/new`
/// starts a new conversation and empties the field.
fn submit(app: &mut Tern) {
	let input = app.carly.nodes.input;
	let text = app.ui.input_value(input).trim().to_owned();
	if text.is_empty() {
		return;
	}
	if text == "/new" {
		app.ui.set_input_value(input, "");
		new_conversation(app);
		return;
	}
	app.ui.select_input(input);
	app.carly.history.push(text.clone());
	// The field shows the last question: ↑ goes to the one before.
	app.carly.recall = Some(app.carly.history.len() - 1);
	app.carly.notice = None;
	push(app, Turn::new(Kind::Asked, text.clone()));
	let context = tools::context(app, app.carly.target.or_else(|| app.session.focus_id()));
	match &mut app.carly.agent {
		Some(agent) => agent.ask(&text, &context),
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

/// The pointer over the pill (or the ×) shows the corner's × (CSS
/// `:hover`); over a web page it cuts through the page then, as the pill
/// and the card always do.
fn hover(app: &mut Tern, on: bool) {
	app.ui.set_attr(app.carly.nodes.close, "data-web-hole", on);
}

/// Starts a new conversation: Carly saves what matters first.
pub fn new_conversation(app: &mut Tern) {
	if let Some(agent) = &mut app.carly.agent {
		agent.new_conversation();
	}
	for turn in std::mem::take(&mut app.carly.turns) {
		if let Some(dom) = turn.dom {
			app.ui.remove(dom.root);
		}
	}
	app.carly.notice = None;
	app.carly.waits.clear();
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
	let waits = std::mem::take(&mut app.carly.waits);
	let before = waits.len();
	let mut left = Vec::with_capacity(before);
	for (id, mut wait) in waits {
		match tools::step(app, &mut wait, now) {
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
		},
		Event::Started(_) => {},
		Event::Reply(text) => {
			if let Some(turn) = current(app) {
				turn.reply = text;
				turn.dirty = true;
			}
		},
		Event::Tool(id, label, state) => {
			if let Some(turn) = current(app) {
				match turn.chips.iter_mut().find(|(c, ..)| *c == id) {
					Some(chip) => chip.2 = state,
					None => turn.chips.push((id, label, state)),
				}
				turn.dirty = true;
			}
		},
		Event::Call(call) => run_call(app, &call),
		Event::Cancel(id) => app.carly.waits.retain(|(w, _)| *w != id),
		Event::Done(origin, text, error) => {
			let shown = app.carly.open;
			if let Some(turn) = current(app) {
				if !text.is_empty() {
					turn.reply = text;
				}
				turn.error = error;
				turn.done = true;
				turn.dirty = true;
				if !shown && origin == Origin::User {
					let (text, sub) = (String::from("Carly"), summary(turn));
					stencil_kit::toast_click(
						&mut app.ui,
						ToastLevel::Info,
						&text,
						&sub,
						|app: &mut Tern| open(app),
					);
				}
			}
		},
		Event::Beat => {
			let context = tools::context(app, app.session.focus_id());
			if let Some(agent) = &mut app.carly.agent {
				agent.beat(&context);
			}
		},
		Event::Alert(text) => alert(app, &text),
		Event::Voice(voice) => apply_voice(app, voice),
		Event::Failed(why) => {
			if let Some(turn) = current(app) {
				turn.error = Some(why.clone());
				turn.done = true;
				turn.dirty = true;
			}
			app.carly.notice = Some(why);
		},
	}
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
			// The pill shows what she heard, as it shows a typed question.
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

/// Shows a heartbeat alert: the card opens without taking the keys, and a
/// notification goes out while the window is in the background.
fn alert(app: &mut Tern, text: &str) {
	let mut turn = Turn::new(Kind::Alert, String::from("Heartbeat"));
	text.clone_into(&mut turn.reply);
	turn.done = true;
	push(app, turn);
	if !app.carly.open {
		show(app);
	}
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

/// The turn events apply to: the last one still under way.
fn current(app: &mut Tern) -> Option<&mut Turn> {
	app.carly
		.turns
		.iter_mut()
		.rev()
		.find(|t| !t.done && t.kind != Kind::Alert)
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
	match &mut app.carly.agent {
		Some(agent) if agent.busy() => agent.abort(),
		_ => app.ui.focus(app.carly.nodes.input),
	}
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
		if busy != app.carly.shown.as_ref().is_some_and(|(p, _)| p == "thinking") {
			hold_field(app, busy);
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
/// taking the keys meanwhile (Esc); the field takes them back, the question
/// selected, once she is done.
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
		// The question stays in the pill; an alert, which nobody asked for,
		// says where it came from.
		let turn = &app.carly.turns[i];
		let (alert, head) = (turn.kind == Kind::Alert, turn.asked.clone());
		let r = ui!(ui, log =>
			<div class="cy-turn">
				if alert {
					<div class="cy-head"><span class="cy-ic"><i:bell/></span>{head}</div>
				}
				<div ref=chips class="cy-chips" hidden></div>
				<div ref=body class="cy-reply"></div>
				<div ref=error class="cy-error" hidden></div>
			</div>
		);
		let reply = MarkdownView::<Tern>::default()
			.streaming(true)
			.mount(ui, r.body);
		app.carly.turns[i].dom = Some(TurnDom {
			root: r.root,
			chips: r.chips,
			reply,
			shown: String::new(),
			error: r.error,
		});
	}
	let Tern { ui, carly, .. } = app;
	let turn = &mut carly.turns[i];
	turn.dirty = false;
	let (kind, done) = (turn.kind, turn.done);
	let answer = turn.answer().to_owned();
	let chips = turn.chips.clone();
	let error = turn.error.clone();
	let Some(dom) = turn.dom.as_mut() else {
		return;
	};
	ui.toggle_class(dom.root, "done", done);
	ui.toggle_class(dom.root, "alert", kind == Kind::Alert);
	ui.toggle_class(dom.root, "spoken", kind == Kind::Spoken);
	ui.clear_children(dom.chips);
	ui.set_attr(dom.chips, "hidden", chips.is_empty());
	for (_, label, state) in chips {
		let (tone, icon) = match state {
			ToolState::Running => ("run", Icon::Sparkle),
			ToolState::Done => ("ok", Icon::Check),
			ToolState::Failed => ("bad", Icon::Warn),
		};
		ui!(ui, dom.chips => <span class="cy-chip" class={tone} title={label.clone()}>{icon}<span class="lbl">{label}</span></span>);
	}
	if dom.shown != answer {
		dom.reply.set_streaming(!done);
		dom.reply.set_source(ui, &answer);
		dom.shown = answer;
	}
	ui.set_attr(dom.error, "hidden", error.is_none());
	if let Some(error) = &error {
		ui.set_text(dom.error, error);
	}
}

/// Schedules a poll for when the agent next has something to do on its
/// own, or soon while a wait runs.
fn schedule(app: &mut Tern) {
	let now = Instant::now();
	let waits = app
		.carly
		.waits
		.iter()
		.map(|(_, w)| tools::deadline(w).min(now + WAIT_TICK))
		.min();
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
	turn
		.error
		.clone()
		.unwrap_or_else(|| clip(turn.answer().lines().next().unwrap_or_default(), 120))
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
		"phase": phase(app),
		"target": c.target,
		"field": app.ui.input_value(c.nodes.input),
		"placeholder": c.placeholder,
		"notice": c.notice,
		"voice": c.voice.on.then(|| json!({ "phase": c.voice.phase, "level": c.voice.level })),
		"turns": c.turns.iter().map(|t| json!({
			"kind": match t.kind { Kind::Asked => "asked", Kind::Spoken => "spoken", Kind::Alert => "alert" },
			"asked": t.asked,
			"chips": t.chips.iter().map(|(_, label, state)| json!({ "label": label, "state": format!("{state:?}").to_lowercase() })).collect::<Vec<_>>(),
			"answer": t.answer(),
			"error": t.error,
			"done": t.done,
		})).collect::<Vec<_>>(),
		"last_tool": c.last.as_ref().map(|a| json!({ "text": a.text, "error": a.error })),
	})
}
