//! Carly, the personal assistant (⌘ tapped twice, palette Ask Carly…).
//!
//! A liquid glass pill at the window's top right in Siri's shape (her small
//! glyph, "Ask Carly…", the microphone, which turns into a spinner around a
//! stop button while she thinks and the field says so; a close button on the
//! corner while the pointer is over her)
//! over a card holding her last answer, no thread: each question replaces
//! it, while omp keeps the conversation. She stays
//! above web pages: the pill, the card and the × cut holes in the native
//! views under them (native-view holes, `Document::set_native_hole`).
//!
//! She runs on the user's omp ([`stencil_carly`]: `omp --mode rpc` on the
//! model Settings › Carly picks, `@smol` by default): in a desktop window's
//! process, or on her host's daemon for a browser tab or an iOS window
//! ([`brain`], whose notices say when she is out of reach), with Tern's tools
//! ([`tools`]): she looks around, reads blocks, types into terminals,
//! switches tabs and blocks, opens things, runs Tern's commands and draws
//! on canvas blocks ([`canvas`]). Each
//! request carries the block the user was looking at when they opened her
//! ([`tools::context`]); the pill's placeholder names it. The microphone
//! (in-process only) starts omp's realtime voice, which talks and hands the
//! work to the same agent; with Settings › Carly › Start with voice, opening
//! her does too. While it talks the pill folds into a glass orb that moves
//! with the sound (a click on it stops the voice), the card under it
//! holding what she heard and what she says. Her memory is a folder of
//! Markdown on her host (Settings ›
//! Carly › Open memory); the window holding her key's lease runs her
//! heartbeat, whose alerts open the card without taking the keys (and post a
//! notification while the window is in the background; a browser tab asks
//! for that permission at her first summon).
//!
//! Esc anywhere in her, the corner's ×, or ⌘ twice again closes her (the
//! voice stops; a turn under way goes on and its answer comes back as a
//! toast); input outside her ([`dismissed`]) closes her when she is idle or
//! only peeking. A press on her card keeps the keys with her. ↵ asks (the
//! field empties) with the attachments whose tokens the field holds
//! ([`attach`]: what a paste of files, an image or a long text becomes), ↵
//! on an empty field is a click on the microphone, Space held dictates into
//! the field with omp's speech-to-text and sends on release ([`dictate`]),
//! ↑/↓ walk the questions asked, `/new` starts a new conversation, a click on
//! the glyph or the spinner's stop stops her mid-turn (as omp does when it
//! stops answering for a while).
//!
//! The card shows one exchange; the window keeps the whole conversation
//! (`turns`), which a Carly block shows as a chat ([`block`], palette New
//! Carly block): what omp kept from before this window ([`Brain::history`]),
//! then every question asked here, in the block or the pill, with what Tern
//! sent along and her steps folded away.
//!
//! Headless windows never start omp: the `carly …` world commands play her
//! states (`world`).

pub mod attach;
pub mod block;
pub mod brain;
pub mod canvas;
pub mod dictate;
#[cfg(native)]
pub mod lua;
pub mod tasks;
pub mod tools;
#[cfg(desktop)]
pub mod world;

use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Value, json};
use stencil_carly::{
	Answer, Attachment, Call, Event, Origin, ToolState, Voice,
	history::Exchange,
	prompt::{Asked, Mention, MentionKind},
};
use stencil_kit::{Button, ToastLevel};
use stencil_markdown_view::{Fence, MarkdownHandle, MarkdownView};
use stencil_surface::clock::{self, Format};
use stencil_termview::TermHost as _;
use stencil_tern_icons::Icon;
use stencil_thread::Wake;
use stencil_ui::{
	Component as _, Event as UiEvent, EventKind, Key, NodeId, PointerButton, Tag, Ui,
	css::{Property as P, TransformFn},
	ui,
};
use web_time::Instant;

use self::brain::{Brain, HostBrain};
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
	/// What the phone's Attention sheet lists, told her with each question
	/// asked from its foot ([`super::attention`]).
	pub(super) aside: Option<String>,
	/// Where she thinks: in this process or on her host (none headless).
	brain: Option<Brain>,
	/// The first summon asked for permission to post notifications.
	asked_permission: bool,
	/// The conversation's turns, oldest first: the card shows the last one
	/// this window had, Carly blocks every one ([`block`]); one under way
	/// keeps taking its events when a later one shows.
	turns: Vec<Turn>,
	/// The next turn's id.
	next_turn: u64,
	/// Counts changes to which turns there are (one added, earlier ones
	/// loaded, the conversation reset): Carly blocks lay them out again.
	epoch: u64,
	/// Where the conversation omp kept before this window stands.
	past: Past,
	/// `send_input` calls waiting for output, by call id.
	waits: Vec<(String, tools::Pending)>,
	/// Scratch VM shared by this conversation's Lua calls.
	#[cfg(native)]
	lua: Option<lua::State>,
	/// The first pre-mutation arrangement in the current Carly turn.
	pub(crate) arrangement: Option<(u64, Origin, crate::session::Arrangement)>,
	/// Window operations awaiting terminal output, held by their Lua VM.
	#[cfg(native)]
	pub(crate) pending: Vec<crate::plugins::pending::Pending>,
	/// The one timer re-polling window-kind awaits.
	#[cfg(native)]
	pub(crate) pending_timer: Option<Instant>,
	/// Wakes this window when Carly's VM workers complete.
	#[cfg(native)]
	wake: Wake,
	/// When the poll timer fires.
	timer: Option<Instant>,
	/// The realtime voice.
	voice: VoiceView,
	/// Space held in a field and the dictation it started.
	dictation: dictate::State,
	/// Questions asked, oldest first (↑ recalls them).
	pub(crate) history: Vec<String>,
	/// The question ↑ shows.
	recall: Option<usize>,
	/// Draft saved when browsing history.
	recall_draft: String,
	/// What the user pasted as attachments, their tokens in the field.
	attached: Vec<attach::Attached>,
	/// A problem shown under the pill (omp missing, the voice failed).
	notice: Option<String>,
	/// The field's placeholder (it names the block she knows).
	placeholder: String,
	/// The last `carly tool` world command's answer.
	pub(crate) last: Option<Answer>,
	/// A `carly tool` world command's `send_input` waiting for output.
	#[cfg(desktop)]
	world: Option<tools::Pending>,
	/// What the root's attributes last showed: the phase, the voice, the
	/// field held by a notice.
	shown: Option<(String, bool, bool)>,
}

/// Where the conversation omp kept before this window stands for Carly
/// blocks ([`Brain::history`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Past {
	/// Not asked for yet: the first Carly block shown asks omp.
	#[default]
	Unasked,
	/// omp is asked.
	Loading,
	/// Its turns are in the thread (or it had none).
	Loaded,
	/// omp could not say, and why.
	Failed(String),
}

/// The pill's and card's nodes.
#[derive(Clone, Copy, Debug, Default)]
struct Nodes {
	/// `#carly`.
	root:   NodeId,
	/// The orb button.
	orb:    NodeId,
	/// The glass sphere the pill folds into while the voice talks.
	sphere: NodeId,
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
	/// Why a hosted Carly is out of reach, its text and **Use here**.
	link:   NodeId,
	link_t: NodeId,
	take:   NodeId,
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

/// Where a turn came from, as the card and Carly blocks show it.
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
	/// The silent memory save before a new conversation (only in the
	/// conversation omp keeps: the window never shows it under way).
	Flush,
}

/// One exchange of the conversation: the card shows the last, Carly blocks
/// all of them.
struct Turn {
	/// Stable in the window: Carly blocks key their DOM by it.
	id:       u64,
	/// Where it came from.
	kind:     Kind,
	/// When it was asked (or arrived).
	at:       Option<Timestamp>,
	/// It came from the conversation omp keeps ([`Event::History`]), not
	/// from this window: the card never shows it.
	past:     bool,
	/// Its agent has actually started (queued questions cannot take events).
	started:  bool,
	/// The scheduled task, including heartbeat zero.
	task:     Option<stencil_carly::schedule::TaskId>,
	/// The question (typed, or what the voice heard).
	asked:    String,
	/// What Tern sent with it that the question doesn't say (the window's
	/// context, a canvas action's data, a task's prompt): Carly blocks show
	/// it on request.
	context:  String,
	/// Its attachments, as Carly blocks list them.
	mentions: Vec<Mention>,
	/// The heard transcript is final.
	heard:    bool,
	/// Its tool calls, in order.
	steps:    Vec<Step>,
	/// When its steps ran, as this window saw them: the first one's start
	/// and the latest step's news (none for a past turn).
	worked:   Option<(Timestamp, Timestamp)>,
	/// The user unfolded its steps (a quiet turn heading a run in a Carly
	/// block: the run).
	unfolded: bool,
	/// The user showed what Tern sent with it, in Carly blocks.
	revealed: bool,
	/// The agent's reply (Markdown).
	reply:    String,
	/// What the voice said.
	said:     String,
	/// Why it failed.
	error:    Option<String>,
	/// It ended.
	done:     bool,
	/// Its DOM in the card, once drawn.
	dom:      Option<TurnDom>,
	/// Counts its changes: a view whose drawing is of an older one redraws
	/// it.
	rev:      u64,
}

impl Turn {
	fn new(kind: Kind, asked: String) -> Self {
		Self {
			id: 0,
			kind,
			at: None,
			past: false,
			started: false,
			task: None,
			asked,
			context: String::new(),
			mentions: Vec::new(),
			heard: kind != Kind::Spoken,
			steps: Vec::new(),
			worked: None,
			unfolded: false,
			revealed: false,
			reply: String::new(),
			said: String::new(),
			error: None,
			done: false,
			dom: None,
			rev: 1,
		}
	}

	/// Marks a change for the views to draw.
	const fn touch(&mut self) {
		self.rev += 1;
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

	/// Whether the card has something of it to show: what the voice heard,
	/// work, an answer or a failure (until then the pill's spinner is all
	/// she shows).
	fn shows(&self) -> bool {
		matches!(self.kind, Kind::Alert | Kind::Task)
			|| (self.kind == Kind::Spoken && !self.asked.is_empty())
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
	/// The head's label ("Worked for 31.0s"), the steps it holds while
	/// others show ("+3") and the failure count.
	label:  NodeId,
	more:   NodeId,
	failed: NodeId,
	/// The rows' parent.
	list:   NodeId,
	/// The rows drawn, in step order: row, icon slot, the state shown.
	rows:   Vec<(NodeId, NodeId, ToolState)>,
}

/// A turn's nodes.
struct TurnDom {
	/// `.cy-turn`.
	root:    NodeId,
	/// What the voice heard (`.cy-heard`), over a spoken turn's answer.
	heard:   NodeId,
	content: TurnContent,
	/// The turn's [`Turn::rev`] drawn.
	rev:     u64,
}

/// Shared steps, streamed answer and error, with surface-specific chrome.
struct TurnContent {
	steps:  StepsDom,
	reply:  MarkdownHandle<Tern>,
	shown:  String,
	answer: Option<NodeId>,
	error:  NodeId,
	warn:   bool,
}

impl TurnContent {
	/// The chrome supplies the reply and error slots after the steps, plus
	/// any surface-specific nodes it needs to retain; `fences`: the reply
	/// records its code blocks for controls of the chrome's own
	/// ([`MarkdownHandle::take_fences`]).
	fn mount<C>(
		ui: &mut Ui<Tern>,
		parent: NodeId,
		fences: bool,
		chrome: impl FnOnce(&mut Ui<Tern>, NodeId) -> (NodeId, NodeId, bool, Option<NodeId>, C),
	) -> (Self, C) {
		let steps = StepsDom::mount(ui, parent);
		let (body, error, warn, answer, extra) = chrome(ui, parent);
		let reply = super::lightbox::hooked(
			MarkdownView::<Tern>::default()
				.streaming(true)
				.fences(fences),
		)
		.mount(ui, body);
		(Self { steps, reply, shown: String::new(), answer, error, warn }, extra)
	}

	fn draw(
		&mut self,
		ui: &mut Ui<Tern>,
		turn: &Turn,
		unfolded: bool,
		quiet: bool,
		error: Option<&str>,
	) {
		draw_steps(ui, &mut self.steps, turn, unfolded);
		let answer = turn.answer();
		if let Some(slot) = self.answer {
			ui.set_attr(slot, "hidden", answer.is_empty() || quiet);
		}
		if self.shown != answer {
			self.reply.set_streaming(!turn.done);
			self.reply.set_source(ui, answer);
			answer.clone_into(&mut self.shown);
		}
		ui.set_attr(self.error, "hidden", error.is_none());
		if let Some(error) = error {
			if self.warn {
				ui.clear_children(self.error);
				Icon::Warn.mount(ui, self.error);
				ui.append_text(self.error, error);
			} else {
				ui.set_text(self.error, error);
			}
		}
	}
}

/// Mounts the hidden pill and card into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	// The root takes focus from a press on her card, so Esc and ⌘C stay hers.
	let r = ui!(ui, body =>
		<div id="carly" class="tn-carly" role="dialog" aria-label={stencil_i18n::tr!("files_carly.carly_mod.carly")} tabindex="-1" hidden
			data-phase="idle" on:keydown={escape}>
			<div ref=pill class="cy-pill"
				on:pointerenter={|app: &mut Tern, _| hover(app, true)}
				on:pointerleave={|app: &mut Tern, _| hover(app, false)}>
				<span class="cy-glow" aria-hidden="true"></span>
				<div class="cy-face">
					<button ref=orb class="cy-orb" title={stencil_i18n::tr!("files_carly.carly_mod.carly")} aria-label={stencil_i18n::tr!("files_carly.carly_mod.carly")}
						on:click={|app: &mut Tern, _| orb(app)}>
						<span class="cy-blob a" aria-hidden="true"></span>
						<span class="cy-blob b" aria-hidden="true"></span>
						<span class="cy-blob c" aria-hidden="true"></span>
					</button>
					<div ref=editor class="cy-editor"/>
					<button ref=mic class="cy-mic" title={stencil_i18n::tr!("files_carly.carly_mod.talk_to_carly")} aria-label={stencil_i18n::tr!("files_carly.carly_mod.talk_to_carly")} aria-pressed="false"
						on:click={|app: &mut Tern, _| toggle_voice(app)}>
						<i:mic/>
					</button>
					<button ref=spin class="cy-spin" title={stencil_i18n::tr!("files_carly.carly_mod.stop_carly")} aria-label={stencil_i18n::tr!("files_carly.carly_mod.stop_carly")}
						on:click={|app: &mut Tern, _| stop(app)}>
						<span class="cy-stop" aria-hidden="true"><span class="cb-square"/></span>
					</button>
				</div>
				<button ref=sphere class="cy-sphere" title={stencil_i18n::tr!("files_carly.carly_mod.stop_talking")} aria-label={stencil_i18n::tr!("files_carly.carly_mod.stop_talking")}
					on:click={|app: &mut Tern, _| toggle_voice(app)}>
					<span class="cy-horizon" aria-hidden="true"></span>
				</button>
			</div>
			<button ref=close class="cy-close" title={stencil_i18n::tr!("files_carly.carly_mod.close_esc")} aria-label={stencil_i18n::tr!("files_carly.carly_mod.close_carly")}
				on:pointerenter={|app: &mut Tern, _| hover(app, true)}
				on:pointerleave={|app: &mut Tern, _| hover(app, false)}
				on:click={|app: &mut Tern, _| close(app)}>
				<i:x/>
			</button>
			<div ref=card class="cy-card" hidden>
				<div ref=link class="cy-link" role="status" hidden>
					<span ref=link_t class="cy-link-t"></span>
					<button ref=take class="btn sm cy-take" hidden
						on:click={|app: &mut Tern, _| use_here(app)}>{stencil_i18n::tr!("files_carly.carly_mod.use_here")}</button>
				</div>
				<div ref=log class="cy-log" role="log" aria-live="polite"></div>
				<div ref=notice class="cy-notice" hidden></div>
			</div>
		</div>
	);
	let input = composer(ui, r.editor, None);
	ui.set_native_hole(r.pill, true);
	ui.set_native_hole(r.card, true);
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
	links(ui, r.log, None);
	app.carly.nodes = Nodes {
		root: r.root,
		orb: r.orb,
		sphere: r.sphere,
		input,
		mic: r.mic,
		close: r.close,
		card: r.card,
		log: r.log,
		notice: r.notice,
		link: r.link,
		link_t: r.link_t,
		take: r.take,
	};
	// Before whatever in her takes the press: a press on her while she
	// peeks gives her the keys.
	ui.on_capture(r.root, EventKind::PointerDown, |app: &mut Tern, _| {
		if app.carly.open && app.carly.peek {
			app.carly.peek = false;
			app.carly.peek_epoch = app.carly.peek_epoch.wrapping_add(1);
			open(app);
		}
	});
}

/// Input outside Carly (and the menus opened over her, a link's) closes her
/// when she only peeks or is idle; while she works she stays, waiting for
/// the next.
fn dismissed(app: &mut Tern) {
	if !app.carly.open {
		return;
	}
	if app.carly.peek || !working(app) {
		close(app);
	} else {
		let root = app.carly.nodes.root;
		app.ui.light_dismiss(root, None, dismissed);
	}
}

/// Makes the links in Carly's replies under `root` work as a pane's do: a
/// click opens one ([`stencil_termview::TermHost::open_url`]: a web page
/// where Settings › General › Links says, a path in a file block), unless
/// it ended a text selection; a secondary press (⌃-click on macOS) opens
/// its menu, to open or copy it. A path resolves against `pane` (the Carly
/// block's), else the focused pane.
fn links(ui: &mut Ui<Tern>, root: NodeId, pane: Option<u64>) {
	ui.on(root, EventKind::Click, move |app: &mut Tern, ev| {
		let Some(url) = stencil_termview::link_at(&app.ui, ev.target) else {
			return;
		};
		if !stencil_ui::input::selection_text(&app.ui).is_empty() {
			return;
		}
		ev.prevent();
		ev.stop();
		let id = pane.or_else(|| app.session.focus_id()).unwrap_or_default();
		app.open_url(id, &url, ev.mods);
	});
	ui.on(root, EventKind::PointerDown, move |app: &mut Tern, ev| {
		let ctrl_click = cfg!(target_os = "macos") && ev.mods.secondary;
		if ev.button != PointerButton::Secondary && !ctrl_click {
			return;
		}
		let Some(url) = stencil_termview::link_at(&app.ui, ev.target) else {
			return;
		};
		// The pane's own menu would open over it.
		ev.prevent();
		ev.stop();
		let id = pane.or_else(|| app.session.focus_id()).unwrap_or_default();
		let target = app.session.settings.link_target;
		let mut items = super::menus::link_items(app, id, url, false, target);
		// Its closing separator.
		items.pop();
		let menu = super::menus::open_at(app, ev.x, ev.y, items);
		// Over Carly, who sits above the other menus.
		app.ui.add_class(menu.root, "cy-menu");
	});
}

/// Gives Carly her brain once the window can be woken, unless it keeps no
/// state (headless runs never start omp).
pub fn set_wake(app: &mut Tern, wake: Wake) {
	#[cfg(native)]
	{
		app.carly.wake = wake.clone();
	}
	if app.session.ephemeral() || app.carly.brain.is_some() {
		return;
	}
	#[cfg(desktop)]
	let brain = brain(app, wake);
	#[cfg(not(desktop))]
	let brain = Some(brain(app, wake));
	app.carly.brain = brain;
	tasks::reload(app);
	configure(app);
}

/// This window's Carly host: this machine for a desktop window and a
/// browser tab (the machine serving it), an iOS window's first remote host
/// (`None`: none yet).
fn home(app: &Tern) -> Option<crate::session::hosts::HostId> {
	use crate::session::hosts;

	if cfg!(not(hosts)) {
		app.session
			.hosts()
			.iter()
			.find(|h| h.id != hosts::LOCAL)
			.map(|h| h.id)
	} else {
		Some(hosts::LOCAL)
	}
}

/// Where Carly thinks: in this process when her host is this machine,
/// else on her host's daemon; `None` without the folders an in-process
/// Carly keeps her state in.
#[cfg(desktop)]
fn brain(app: &Tern, wake: Wake) -> Option<Brain> {
	let home = home(app);
	if home.is_some_and(crate::session::hosts::on_this_machine) {
		let mut agent = agent(app)?;
		agent.set_wake(wake);
		return Some(Brain::Local(Box::new(agent)));
	}
	drop(wake);
	Some(Brain::Host(HostBrain::new(home, opening(app))))
}

/// Without an in-process Carly every window is hosted, so there is always a
/// brain.
#[cfg(not(desktop))]
fn brain(app: &Tern, wake: Wake) -> Brain {
	drop(wake);
	Brain::Host(HostBrain::new(home(app), opening(app)))
}

/// How this window opens a hosted Carly: its model, its build's guide and
/// tools, and the heartbeat's interval.
fn opening(app: &Tern) -> stencil_carly::remote::Open {
	stencil_carly::remote::Open {
		take:      false,
		seen:      None,
		model:     app.session.settings.carly.model().to_owned(),
		host:      host(),
		tools:     tools::definitions(),
		heartbeat: tasks::heartbeat(app),
	}
}

/// What Carly is told about the window she works in.
fn host() -> stencil_carly::prompt::Host {
	stencil_carly::prompt::Host { name: String::from("Tern"), guide: String::from(tools::GUIDE) }
}

/// Carly's memory folder: `carly` in Tern's configuration directory.
pub fn workspace() -> Option<std::path::PathBuf> {
	crate::settings::config_dir().map(|dir| dir.join("carly"))
}

/// The agent over this window's paths and Tern's tools; `None` without a
/// configuration or cache directory.
#[cfg(desktop)]
fn agent(app: &Tern) -> Option<stencil_carly::Agent> {
	let workspace = workspace()?;
	let key = app.session.window_key();
	let window = if key.is_empty() { "main" } else { key };
	let state = stencil_sys::user::Env::current()
		.cache_dir("Tern")?
		.join("carly")
		.join(window);
	Some(stencil_carly::Agent::new(stencil_carly::Config {
		launcher: std::sync::Arc::new(crate::omp::carly_command),
		model: app.session.settings.carly.model().to_owned(),
		workspace,
		state,
		host: host(),
		tools: tools::definitions(),
		idle: stencil_carly::IDLE,
	}))
}

/// Applies Settings › Carly: the model, and the heartbeat where this
/// window fires it.
pub fn configure(app: &mut Tern) {
	let settings = &app.session.settings.carly;
	let model = settings.model().to_owned();
	let heartbeat = tasks::heartbeat(app);
	if let Some(brain) = &mut app.carly.brain {
		brain.set_model(&model);
		if let Some(host) = brain.host_mut() {
			host.set_heartbeat(heartbeat);
		}
	}
	tasks::configure(app);
	schedule(app);
}

/// Whether Carly thinks on this machine (in this process, or headless):
/// she reaches its files by their paths and has the realtime voice.
pub fn thinks_here(app: &Tern) -> bool {
	app.carly.brain.as_ref().is_none_or(Brain::is_local)
}

/// Her memory folder: on this machine, or on her host once she opened
/// (`None` before).
pub fn memory(app: &Tern) -> Option<crate::session::file::FileRef> {
	use crate::session::{file::FileRef, hosts};

	match app.carly.brain.as_ref().and_then(Brain::host) {
		Some(hosted) => hosted
			.workspace()
			.map(|(host, path)| FileRef { host, path: std::path::PathBuf::from(path) }),
		None => workspace().map(|path| FileRef { host: hosts::LOCAL, path }),
	}
}

/// Takes a hosted Carly from another window holding her (a summon).
fn take(app: &mut Tern) {
	if let Some(host) = app.carly.brain.as_mut().and_then(Brain::host_mut) {
		host.take();
	}
}

/// **Use here**: takes her from the window holding her.
fn use_here(app: &mut Tern) {
	take(app);
	open(app);
}

/// Whether Carly shows.
pub const fn is_open(app: &Tern) -> bool {
	app.carly.open
}

/// Carly's bottom edge from the current layout (window px), for post-layout
/// banner placement.
pub fn bottom(app: &Tern) -> Option<f32> {
	let r = app.ui.rect_now(app.carly.nodes.root);
	(r.h > 0.0).then_some(r.y + r.h)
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

/// Opens Carly with the keys at the user's call (⌘ twice, the palette).
///
/// A hosted Carly another window holds comes here, the first summon asks for
/// permission to post her alerts (a browser asks only from a user
/// gesture), and when that shows her (she was closed or only peeking),
/// Settings › Carly › Start with voice turns the microphone on.
pub fn summon(app: &mut Tern) {
	// On the phone she lives at the Attention sheet's foot.
	if super::phone::on(app) && !super::attention::holds_carly(app) {
		super::attention::open(app, true);
		return;
	}
	if !app.carly.asked_permission {
		app.carly.asked_permission = true;
		app.system.request_notifications();
	}
	take(app);
	let shows = !app.carly.open || app.carly.peek;
	open(app);
	let voice = app.session.settings.carly.voice_on_open && thinks_here(app);
	if shows && voice && !app.carly.voice.on {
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
		app.carly.restore = app
			.ui
			.focused()
			.or_else(|| app.palette.handle.and_then(|handle| handle.opener(&app.ui)));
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
	let placeholder = c
		.target
		.and_then(|id| app.session.pane(id))
		.filter(|p| !p.is_carly())
		.map_or_else(
			|| stencil_i18n::tr!("files_carly.carly_mod.ask_carly").into_owned(),
			|p| format!("Ask Carly about “{}”", clip(&p.label(), 32)),
		);
	let (root, input) = (c.nodes.root, c.nodes.input);
	// While she thinks the field says so ([`sync`]).
	if app.ui.attr(input, "disabled").is_none() {
		app.ui.set_attr(input, "placeholder", placeholder.clone());
	}
	c.placeholder = placeholder;
	app.ui.remove_attr(root, "hidden");
	// In the phone's Attention sheet she goes with it.
	if !super::attention::holds_carly(app) {
		app.ui.light_dismiss(root, None, dismissed);
	}
	sync(app);
}

/// Shows Carly in the phone's Attention sheet, without the keys
/// ([`super::attention`] docks her at its foot first).
pub(super) fn reveal(app: &mut Tern) {
	if !app.carly.open {
		show(app);
	}
}

/// Carly's root, for the phone's Attention sheet to dock her at its foot.
pub(super) const fn root(app: &Tern) -> NodeId {
	app.carly.nodes.root
}

/// How many turns her conversation holds (one more: she was just asked).
pub(super) const fn turns(app: &Tern) -> usize {
	app.carly.turns.len()
}

/// Asks Carly `text` about pane `pane` from the phone's Attention sheet.
pub(super) fn ask_about(app: &mut Tern, pane: u64, text: &str) {
	reveal(app);
	app.carly.target = Some(pane);
	app.ui.set_input_value(app.carly.nodes.input, text);
	submit(app);
}

/// Closes Carly (the voice stops); the keys go back to the block.
pub fn close(app: &mut Tern) {
	if !app.carly.open {
		return;
	}
	#[cfg(desktop)]
	if app.carly.voice.on
		&& let Some(agent) = app.carly.brain.as_mut().and_then(Brain::local)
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
	if super::phone::on(app) && !super::attention::holds_carly(app) {
		super::attention::open(app, false);
	}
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
	let (text, attached) = attach::take(app, input);
	let text = text.trim().to_owned();
	if text.is_empty() {
		toggle_voice(app);
		return;
	}
	app.ui.set_input_value(input, "");
	if text == "/new" {
		new_conversation(app);
		return;
	}
	app.carly.history.push(text.clone());
	// The field is empty: ↑ recalls the question just asked.
	app.carly.recall = None;
	let target = app.carly.target.or_else(|| app.session.focus_id());
	send(app, text, attached, target);
}

/// Asks Carly `text` with what the user `attached`, about block `target`
/// (`None`: the window alone, as from a Carly block): the question shows at
/// once in her card and Carly blocks, before omp says anything.
fn send(app: &mut Tern, text: String, attached: Vec<(u32, Attachment)>, target: Option<u64>) {
	app.carly.notice = None;
	let mut context = tools::context(app, target);
	if let Some(aside) = &app.carly.aside {
		context.push_str(aside);
	}
	let mut turn = Turn::new(Kind::Asked, text.clone());
	turn.mentions = attached.iter().map(|(n, body)| mention(*n, body)).collect();
	turn.context.clone_from(&context);
	push(app, turn);
	match &mut app.carly.brain {
		Some(brain) => brain.ask(&text, attached, &context),
		// Headless windows play her side with `carly …`; a desktop window
		// without one had no folder to keep her state in.
		None if !app.session.ephemeral() => {
			let why = stencil_i18n::tr!(
				"files_carly.carly_mod.carly_needs_tern_s_configuration_and_cache_folders"
			)
			.into_owned();
			apply(app, Event::Failed(why));
		},
		None => {},
	}
	// The spinner turns at once, before omp says anything.
	sync(app);
	// Asked from the phone's Attention sheet: her answer is a page there.
	if super::attention::holds_carly(app) {
		super::attention::sync(app);
	}
	poll(app);
}

/// What a tool call omp gave no intent for is called: its tool's label
/// (Tern's, or her memory's), else its name.
#[cfg(desktop)]
fn tool_label(name: &str) -> String {
	tools::BUILTINS
		.iter()
		.map(|b| &b.tool)
		.find(|t| t.name == name)
		.map(|t| t.label.clone())
		.or_else(|| stencil_carly::agent::memory_tool_label(name))
		.map_or_else(|| name.to_owned(), std::borrow::Cow::into_owned)
}

/// How a Carly block lists attachment `body`, numbered `n`.
fn mention(n: u32, body: &Attachment) -> Mention {
	let (kind, body) = match body {
		Attachment::Text(text) => (MentionKind::Text, text.clone()),
		Attachment::Image(_) => (MentionKind::Image, String::new()),
		Attachment::File(path) => (MentionKind::File, path.display().to_string()),
	};
	Mention { n, kind, body }
}

/// Queues a clicked canvas action without taking the keys from its pane.
pub fn act(app: &mut Tern, pane: u64, payload: &str) {
	let context = tools::context(app, Some(pane));
	app.carly.target = Some(pane);
	app.carly.notice = None;
	let mut turn =
		Turn::new(Kind::Asked, stencil_i18n::tr!("files_carly.carly_mod.canvas_action").into_owned());
	turn.context = format!("{context}\n\n{payload}");
	push(app, turn);
	match &mut app.carly.brain {
		Some(brain) => brain.act(payload, &context),
		None if app.session.ephemeral() => {
			app.carly.last = Some(Answer::ok(stencil_carly::prompt::action(&context, payload)));
		},
		None => apply(
			app,
			Event::Failed(
				stencil_i18n::tr!(
					"files_carly.carly_mod.carly_needs_tern_s_configuration_and_cache_folders"
				)
				.into_owned(),
			),
		),
	}
	sync(app);
	poll(app);
}

/// The pointer over the pill (or the ×) shows the corner's × (CSS
/// `:hover`); over a web page it cuts through the page then, as the pill
/// and the card always do.
fn hover(app: &mut Tern, on: bool) {
	app.ui.set_native_hole(app.carly.nodes.close, on);
}

/// Starts a new conversation: Carly saves what matters first.
pub fn new_conversation(app: &mut Tern) {
	// Settle host calls before the engine queues its reset. Dropping a wait
	// alone leaves omp's host-tool promise unresolved.
	for (id, _) in app.carly.waits.drain(..) {
		if let Some(brain) = &mut app.carly.brain {
			brain.answer(&id, Answer::err("Conversation reset"));
		}
	}
	if let Some(brain) = &mut app.carly.brain {
		brain.new_conversation();
	}
	for turn in std::mem::take(&mut app.carly.turns) {
		if let Some(dom) = turn.dom {
			app.ui.remove(dom.root);
		}
	}
	// A new conversation has nothing before it: history omp may still send
	// for the old one is dropped.
	app.carly.past = Past::Loaded;
	app.carly.epoch += 1;
	app.carly.notice = None;
	#[cfg(native)]
	if let Some(state) = app.carly.lua.take() {
		crate::plugins::pending::cancel(app, state.vm().lua());
	}
	#[cfg(desktop)]
	{
		app.carly.world = None;
	}
	app.carly.arrangement = None;
	sync(app);
}

/// Applies what the agent said, answers its tool calls and finished waits,
/// and schedules the next look.
pub fn poll(app: &mut Tern) {
	poll_news(app);
	poll_shared(app);
}

/// Applies agent traffic and due tasks without checking cross-domain waits.
pub(super) fn poll_news(app: &mut Tern) {
	let now = Instant::now();
	let Tern { carly, session, .. } = app;
	let hosted = carly.brain.as_mut().and_then(Brain::host_mut);
	let reached = hosted.map(|host| {
		let before = host.notice().cloned();
		host.connect(session);
		before
	});
	let events = app.carly.brain.as_mut().map_or_default(|b| b.poll(now));
	let reached = reached.is_some_and(|before| before.as_ref() != link(app));
	let changed = !events.is_empty() || reached;
	for event in events {
		apply(app, event);
	}
	#[cfg(native)]
	lua::poll(app);
	tasks::poll(app);
	if changed {
		sync(app);
	}
}

/// Settles tools and tasks that depend on other producers' window state.
pub(super) fn poll_shared(app: &mut Tern) {
	let now = Instant::now();
	tasks::adopt(app);
	let waits = std::mem::take(&mut app.carly.waits);
	let before = waits.len();
	let mut left = Vec::with_capacity(before);
	for (id, mut wait) in waits {
		match wait.step(app, now) {
			Some(answer) => {
				if let Some(brain) = &mut app.carly.brain {
					brain.answer(&id, answer);
				}
			},
			None => left.push((id, wait)),
		}
	}
	let answered = left.len() != before;
	app.carly.waits = left;
	if answered {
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
				turn.touch();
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
			// A Carly block in sight shows it already.
			if !app.carly.open && !block::shows(app) {
				show(app);
				app.carly.peek = true;
				app.carly.peek_epoch = app.carly.peek_epoch.wrapping_add(1);
			}
		},
		Event::Started(Origin::User | Origin::Action) => {
			let turn = app
				.carly
				.turns
				.iter_mut()
				.find(|t| t.kind == Kind::Asked && !t.started && !t.done);
			if let Some(turn) = turn {
				turn.started = true;
				turn.touch();
			}
		},
		Event::Started(Origin::Flush) => {},
		Event::Reply(text) => {
			if let Some(turn) = current(app) {
				turn.reply = text;
				turn.touch();
			}
		},
		Event::Tool(id, label, state) => record(app, Step { id, label, state, command: false }),
		Event::Call(call) => run_call(app, &call),
		Event::Cancel(id) => {
			#[cfg(native)]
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
			let at = app
				.carly
				.turns
				.iter()
				.rposition(|t| t.kind == Kind::Asked && !t.started && !t.done);
			if let Some(at) = at {
				end(app, at, true, String::new(), Some(why));
			}
		},
		Event::Skipped(id) => tasks::skipped(app, id),
		Event::Voice(voice) => apply_voice(app, voice),
		Event::Dictation(news) => dictate::apply(app, news),
		Event::Failed(why) => {
			if let Some(turn) = settling(app, true).and_then(|at| app.carly.turns.get_mut(at)) {
				turn.error = Some(why.clone());
				turn.done = true;
				turn.touch();
			}
			app.carly.notice = Some(why);
		},
		// History asked for before a new conversation started is the old
		// one's.
		Event::History(_) if app.carly.past != Past::Loading => {},
		Event::History(Ok(exchanges)) => remember(app, exchanges),
		Event::History(Err(why)) => {
			tracing::warn!(error = %why, "carly's earlier messages did not load");
			app.carly.past = Past::Failed(why);
			app.carly.epoch += 1;
		},
	}
}

/// Puts what omp kept from before this window ahead of the turns this
/// window had: the exchanges asked before its first one (the later ones are
/// its own turns already).
fn remember(app: &mut Tern, exchanges: Vec<Exchange>) {
	let first = app.carly.turns.iter().filter_map(|t| t.at).min();
	let mut past: Vec<Turn> = exchanges
		.into_iter()
		.filter(|e| first.is_none_or(|first| e.at.is_none_or(|at| at < first)))
		.map(remembered)
		.collect();
	for turn in &mut past {
		turn.id = app.carly.next_turn;
		app.carly.next_turn += 1;
	}
	app.carly.turns.splice(0..0, past);
	app.carly.past = Past::Loaded;
	app.carly.epoch += 1;
}

/// Exchange `e` of the conversation omp kept, as a turn: a scheduled run
/// that found nothing for the user is quiet, as the card has it.
fn remembered(e: Exchange) -> Turn {
	let request = e.asked;
	let (kind, asked, context, task) = match request.kind {
		Asked::User => (Kind::Asked, request.text, request.context, None),
		Asked::Action => (
			Kind::Asked,
			stencil_i18n::tr!("files_carly.carly_mod.canvas_action").into_owned(),
			format!("{}\n\n{}", request.context, request.text),
			None,
		),
		Asked::Task { id, title } => {
			let quiet = e.error.is_none() && stencil_carly::heartbeat::is_ack(&e.reply);
			let kind = if quiet { Kind::Task } else { Kind::Alert };
			(kind, title, format!("{}\n\n{}", request.context, request.text), Some(id))
		},
		Asked::Flush => (
			Kind::Flush,
			stencil_i18n::tr!("files_carly.carly_mod.memory_saved").into_owned(),
			request.text,
			None,
		),
	};
	let quiet = matches!(kind, Kind::Task | Kind::Flush);
	let mut turn = Turn::new(kind, asked);
	turn.at = e.at;
	turn.past = true;
	turn.started = true;
	turn.done = true;
	turn.task = task;
	context.trim().clone_into(&mut turn.context);
	turn.mentions = request.attachments;
	turn.steps = e
		.steps
		.into_iter()
		.map(|s| Step { id: s.id, label: s.label, state: s.state, command: false })
		.collect();
	turn.reply = if quiet { String::new() } else { e.reply };
	turn.error = e.error;
	turn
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
		&stencil_i18n::tr!("files_carly.carly_mod.carly_rearranged_your_workspace"),
		&sub,
		"Undo",
		"",
		move |app: &mut Tern| {
			if let Err(why) = app.session.restore(&before) {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Info,
					&stencil_i18n::tr!("files_carly.carly_mod.could_not_undo_rearrangement"),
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
			if let Some(brain) = &mut app.carly.brain {
				brain.answer(&call.id, answer);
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
			let level = (input.max(output) * 4.0).sqrt().min(1.0);
			app.carly.voice.level = level;
			show_level(app, level);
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
			if let Some(turn) = app.carly.turns.last_mut() {
				turn.asked = text;
				turn.heard = last;
				turn.touch();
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
				turn.touch();
			}
		},
		Voice::Ended(error) => {
			app.carly.voice = VoiceView::default();
			show_level(app, 0.0);
			app.carly.notice = error;
			for turn in &mut app.carly.turns {
				if turn.kind == Kind::Spoken && !turn.done {
					turn.done = true;
					turn.touch();
				}
			}
		},
	}
}

/// Shows the voice's loudness `level` (0–1): the pill's orb and glow
/// (`--cy-level` on `#carly`) and Carly blocks' waveforms breathe with it.
fn show_level(app: &mut Tern, level: f32) {
	app.ui.style(app.carly.nodes.root).var("--cy-level", level);
	block::show_level(app, level);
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
	let turn = app
		.carly
		.turns
		.iter_mut()
		.find(|t| t.task == Some(id) && !t.done);
	if let Some(turn) = turn {
		turn.reply = if quiet {
			String::new()
		} else {
			text.to_owned()
		};
		turn.error.clone_from(&error);
		turn.done = true;
		turn.touch();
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
		if !app.carly.open && !block::shows(app) {
			show(app);
		}
		notify_task(app, error.as_deref().unwrap_or(text));
	}
}

/// Shows a check's direct alert without starting a model turn.
fn task_alert(app: &mut Tern, id: stencil_carly::schedule::TaskId, title: &str, text: &str) {
	let mut turn = Turn::new(Kind::Alert, title.to_owned());
	turn.task = Some(id);
	text.clone_into(&mut turn.reply);
	turn.started = true;
	turn.done = true;
	push(app, turn);
	if !app.carly.open && !block::shows(app) {
		show(app);
	}
	notify_task(app, text);
	sync(app);
}

fn notify_task(app: &mut Tern, text: &str) {
	if super::windows::any_focused(app) {
		return;
	}
	if let Some(notification) = task_notification(text) {
		app.system.notify(notification);
	}
}

/// The notification for a scheduled task's `text`; `None` when it said
/// nothing.
fn task_notification(text: &str) -> Option<stencil_system::Notification> {
	(!text.trim().is_empty()).then(|| stencil_system::Notification {
		id: String::from(NOTIFICATION),
		title: stencil_i18n::tr!("files_carly.carly_mod.carly").into_owned(),
		body: clip(text, 240),
		..stencil_system::Notification::default()
	})
}

/// Adds `turn` to the conversation, now: the card shows it in place of the
/// last one (one still under way keeps taking its events, unseen), Carly
/// blocks after the others.
fn push(app: &mut Tern, mut turn: Turn) {
	let Tern { ui, carly, .. } = app;
	for t in &mut carly.turns {
		if let Some(dom) = t.dom.take() {
			ui.remove(dom.root);
		}
	}
	turn.id = carly.next_turn;
	carly.next_turn += 1;
	turn.at.get_or_insert_with(stencil_time::clock::now);
	carly.turns.push(turn);
	carly.epoch += 1;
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
	let now = stencil_time::clock::now();
	turn.worked = Some((turn.worked.map_or(now, |(start, _)| start), now));
	turn.touch();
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
/// action (`asked`) that ends while Carly is closed and no Carly block is in
/// sight says so in a toast.
fn end(app: &mut Tern, at: usize, asked: bool, text: String, error: Option<String>) {
	let shown = app.carly.open || block::shows(app);
	let Some(turn) = app.carly.turns.get_mut(at) else {
		return;
	};
	if !text.is_empty() {
		turn.reply = text;
	}
	turn.error = error;
	turn.done = true;
	turn.touch();
	if !shown && asked {
		let sub = summary(turn);
		stencil_kit::toast_click(
			&mut app.ui,
			ToastLevel::Info,
			&stencil_i18n::tr!("files_carly.carly_mod.carly"),
			&sub,
			|app: &mut Tern| {
				open(app);
			},
		);
	}
}

/// Whether Carly works: a turn under way, the voice on, or a wait.
fn working(app: &Tern) -> bool {
	app.carly.voice.on
		|| !app.carly.waits.is_empty()
		|| app.carly.brain.as_ref().is_some_and(Brain::busy)
		|| app
			.carly
			.turns
			.iter()
			.any(|t| !t.done && t.kind == Kind::Asked && app.carly.brain.is_some())
}

/// The orb: stops a turn under way, else gives the field the keys.
fn orb(app: &mut Tern) {
	if app.carly.brain.as_ref().is_some_and(Brain::busy) {
		stop(app);
	} else {
		app.ui.focus(app.carly.nodes.input);
	}
}

/// Stops the turn under way and the questions waiting behind it.
fn stop(app: &mut Tern) {
	if let Some(brain) = &mut app.carly.brain {
		brain.abort();
	}
	// The waiting questions end now; a turn omp does not stop is timed.
	poll(app);
}

/// The microphone: starts or stops the realtime voice (in-process only: a
/// hosted Carly's would listen on her host, so she has none).
fn toggle_voice(app: &mut Tern) {
	if app.carly.brain.is_some() && !thinks_here(app) {
		return;
	}
	#[cfg(desktop)]
	{
		let voice = app.session.settings.carly.voice.clone();
		if let Some(agent) = app.carly.brain.as_mut().and_then(Brain::local) {
			if app.carly.voice.on {
				agent.voice_stop();
			} else {
				app.carly.notice = None;
				app.carly.voice =
					VoiceView { on: true, phase: String::from("connecting"), level: 0.0 };
				agent.voice_start(&voice);
			}
			poll(app);
			return;
		}
	}
	app.carly.notice = Some(
		stencil_i18n::tr!("files_carly.carly_mod.carly_s_voice_needs_a_desktop_window").into_owned(),
	);
	sync(app);
}

/// Esc anywhere in Carly (her field, a button, the card) closes her.
fn escape(app: &mut Tern, ev: &mut UiEvent) {
	if ev.key == Some(Key::Escape) {
		close(app);
		ev.prevent();
		ev.stop();
	}
}

/// Mounts the shared composer used by the pill and conversation blocks.
fn composer(ui: &mut Ui<Tern>, parent: NodeId, block: Option<u64>) -> NodeId {
	use stencil_kit::{Composer, HistoryDirection, SubmitPolicy};

	let (label, rows, spellcheck, class) = if block.is_some() {
		(stencil_i18n::tr!("files_carly.carly_mod.message_carly"), 8, true, "cb-input")
	} else {
		(stencil_i18n::tr!("files_carly.carly_mod.ask_carly"), 1, false, "cy-input")
	};
	let handle = Composer::<Tern>::default()
		.placeholder(label.clone())
		.label(label)
		.max_rows(rows)
		.spellcheck(spellcheck)
		.submit_policy(SubmitPolicy::Enter)
		.on_key(move |app, ev| dictate::key(app, ev, block))
		.on_submit(move |app, _| {
			if let Some(id) = block {
				block::submit(app, id);
			} else {
				submit(app);
			}
		})
		.on_input(move |app, _| {
			if let Some(id) = block {
				block::refresh(app, id);
			}
		})
		.history(|app, direction, current| {
			if app
				.carly
				.recall
				.is_some_and(|at| app.carly.history.get(at).is_none_or(|text| text != current))
			{
				app.carly.recall = None;
			}
			match direction {
				HistoryDirection::Older if !app.carly.history.is_empty() => {
					if app.carly.recall.is_none() {
						current.clone_into(&mut app.carly.recall_draft);
					}
					let at = app
						.carly
						.recall
						.map_or(app.carly.history.len() - 1, |n| n.saturating_sub(1));
					app.carly.recall = Some(at);
					Some(app.carly.history[at].clone())
				},
				HistoryDirection::Newer if app.carly.recall.is_some() => {
					let next = app.carly.recall? + 1;
					app.carly.recall = (next < app.carly.history.len()).then_some(next);
					Some(
						app.carly
							.history
							.get(next)
							.cloned()
							.unwrap_or_else(|| app.carly.recall_draft.clone()),
					)
				},
				_ => None,
			}
		})
		.mount(ui, parent);
	let input = handle.area.input;
	ui.add_class(input, class);
	ui.on(input, EventKind::KeyUp, |app: &mut Tern, ev: &mut UiEvent| {
		dictate::key_up(app, ev);
	});
	ui.on(input, EventKind::FocusOut, move |app: &mut Tern, _| dictate::blurred(app, input));
	input
}

/// Why a hosted Carly can't take questions now (a desktop window's never
/// says).
fn link(app: &Tern) -> Option<&brain::Notice> {
	app.carly
		.brain
		.as_ref()
		.and_then(Brain::host)
		.and_then(HostBrain::notice)
}

/// Draws what changed: the phase, the microphone, the last turn, the
/// notices and a hosted Carly's link.
pub fn sync(app: &mut Tern) {
	let phase = phase(app);
	let link = link(app).cloned();
	let shown = (phase.clone(), app.carly.voice.on, link.is_some());
	let n = app.carly.nodes;
	if app.carly.shown.as_ref() != Some(&shown) {
		let busy = shown.0 == "thinking";
		let was = app
			.carly
			.shown
			.as_ref()
			.map_or_default(|(p, _, held)| (p == "thinking", *held));
		// While the voice talks the pill is the orb: the keys go from the
		// folded field to it and back (before a held field takes them).
		app.ui.toggle_class(n.root, "live", shown.1);
		let focused = app.ui.focused();
		if shown.1 && focused == Some(n.input) {
			app.ui.focus(n.sphere);
		} else if !shown.1 && focused == Some(n.sphere) {
			app.ui.focus(n.input);
		}
		if (busy, shown.2) != was {
			// A notice holds the field as thinking does.
			hold_field(app, busy || shown.2);
			// The dimmed field tells thinking from waiting for a question.
			let placeholder = if busy {
				stencil_i18n::tr!("files_carly.carly_mod.thinking").into_owned()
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
				stencil_i18n::tr!("files_carly.carly_mod.stop_talking")
			} else {
				stencil_i18n::tr!("files_carly.carly_mod.talk_to_carly")
			},
		);
		let orb = if working(app) {
			stencil_i18n::tr!("files_carly.carly_mod.stop_carly")
		} else {
			stencil_i18n::tr!("files_carly.carly_mod.carly")
		};
		app.ui.set_attr(n.orb, "title", orb);
		app.carly.shown = Some(shown);
	}
	let notice = app.carly.notice.clone();
	app.ui.set_attr(n.notice, "hidden", notice.is_none());
	if let Some(notice) = &notice {
		app.ui.set_text(n.notice, notice);
	}
	app.ui.set_attr(n.link, "hidden", link.is_none());
	app.ui
		.set_attr(n.take, "hidden", !link.as_ref().is_some_and(brain::Notice::offers_take));
	if let Some(link) = &link {
		app.ui.set_text(n.link_t, &link.text());
	}
	// Only an in-process Carly has the realtime voice.
	let hidden = !thinks_here(app);
	app.ui.set_attr(n.mic, "hidden", hidden);
	// Space held in the field: the microphone shows the dictation.
	match app.carly.dictation.phase(n.input).map(str::to_owned) {
		Some(phase) => app.ui.set_attr(n.mic, "data-dictation", phase),
		None => app.ui.remove_attr(n.mic, "data-dictation"),
	}
	// The card shows the last turn this window had, never one omp kept from
	// before.
	let last = app.carly.turns.len().checked_sub(1).filter(|&i| {
		let turn = &app.carly.turns[i];
		!turn.past && turn.dom.as_ref().is_none_or(|d| d.rev != turn.rev)
	});
	if let Some(i) = last {
		draw(app, i);
	}
	// The log's padding would leave a gap over a notice or link shown alone.
	let answers = app.carly.turns.last().is_some_and(|t| !t.past && t.shows());
	app.ui.set_attr(n.log, "hidden", !answers);
	let shows = answers || notice.is_some() || link.is_some();
	app.ui.set_attr(n.card, "hidden", !shows);
	block::sync(app);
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
			</div>
		);
		let heard = ui!(ui, r.root => <div class="cy-heard" hidden></div>).root;
		let (content, ()) = TurnContent::mount(ui, r.root, true, |ui, parent| {
			let body = ui!(ui, parent => <div class="cy-reply"></div>).root;
			let error = ui!(ui, parent => <div class="cy-error" hidden></div>).root;
			(body, error, false, None, ())
		});
		ui.on(content.steps.head, EventKind::Click, fold);
		app.carly.turns[i].dom = Some(TurnDom { root: r.root, heard, content, rev: 0 });
	}
	let Tern { ui, carly, .. } = app;
	let turn = &mut carly.turns[i];
	let Some(mut dom) = turn.dom.take() else {
		return;
	};
	dom.rev = turn.rev;
	ui.toggle_class(dom.root, "done", turn.done);
	ui.toggle_class(dom.root, "alert", turn.kind == Kind::Alert);
	ui.toggle_class(dom.root, "spoken", turn.kind == Kind::Spoken);
	// Her words under the orb follow what she heard as it firms up.
	let heard = turn.kind == Kind::Spoken && !turn.asked.is_empty();
	ui.set_attr(dom.heard, "hidden", !heard);
	if heard {
		ui.set_text(dom.heard, &turn.asked);
		ui.toggle_class(dom.heard, "partial", !turn.heard);
	}
	dom.content
		.draw(ui, turn, turn.unfolded, false, turn.error.as_deref());
	// Her code cards take their controls once she is done: a card she is
	// still writing may not hold the whole command yet.
	let fences = if turn.done {
		dom.content.reply.take_fences()
	} else {
		Vec::new()
	};
	turn.dom = Some(dom);
	run_in(app, fences);
}

/// Fence languages whose code a shell runs: her code cards in them offer
/// Run in a pane.
const SHELLS: [&str; 5] = ["sh", "bash", "zsh", "shell", "fish"];

/// On the phone, where her answer is a page of the Attention sheet, puts
/// **Run in** the pane she was asked about (a shell at its prompt) on her
/// answer's shell code cards, before Copy: named, so a Run from the sheet
/// never lands in the wrong terminal ([`super::attention::run_in`]).
fn run_in(app: &mut Tern, fences: Vec<Fence>) {
	if fences.is_empty() || !super::phone::on(app) {
		return;
	}
	let Some((pane, name)) = app
		.carly
		.target
		.and_then(|id| app.session.pane(id))
		.filter(|p| p.term.is_some() && !p.is_carly() && !p.is_agent() && !p.busy())
		.map(|p| (p.id, p.label()))
	else {
		return;
	};
	for fence in fences {
		let code = fence.code().trim_end();
		if code.is_empty() || !SHELLS.contains(&fence.lang.as_str()) {
			continue;
		}
		let code = code.to_owned();
		let ui = &mut app.ui;
		let run = stencil_ui::Component::<Tern>::mount(
			Button::default()
				.label(format!("Run in {}", clip(&name, 16)))
				.icon(Some(Icon::Play))
				.title(stencil_i18n::tr!(
					"files_carly.carly_mod.run_in_name",
					name = stencil_i18n::Arg::display(&name)
				))
				.sm(true)
				.quiet(true),
			ui,
			fence.head,
		)
		.root;
		ui.add_class(run, "cy-run");
		ui.insert_before(fence.head, run, Some(fence.copy));
		ui.on(run, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::attention::run_in(app, pane, &code);
		});
	}
}

impl StepsDom {
	/// Mounts empty, hidden steps (`.cy-steps`) into `parent`; the caller
	/// listens for clicks on the head, which fold and unfold them.
	fn mount(ui: &mut Ui<Tern>, parent: NodeId) -> Self {
		let r = ui!(ui, parent =>
			<div class="cy-steps" hidden>
				<button ref=head class="cy-steps-head" aria-expanded="false" hidden>
					<span ref=label class="lbl"/>
					<span ref=more class="meta more"/>
					<span ref=failed class="meta failed"/>
					<span class="chev" aria-hidden="true"><i:chev/></span>
				</button>
				<div ref=list class="cy-steps-list"></div>
			</div>
		);
		Self {
			root:   r.root,
			head:   r.head,
			label:  r.label,
			more:   r.more,
			failed: r.failed,
			list:   r.list,
			rows:   Vec::new(),
		}
	}
}

/// The steps shown under the head while she works: the latest, the one
/// under way last.
const RECENT: usize = 5;

/// Draws `turn`'s steps as omp's work fold draws a run: a row arrives once
/// and changes state in place. Two or more go under a head saying how long
/// she worked: while she works it shows the [`RECENT`] last rows and counts
/// the ones it holds ("+3"), once she is done it holds them all; `unfolded`
/// shows every row. One step stands alone.
fn draw_steps(ui: &mut Ui<Tern>, dom: &mut StepsDom, turn: &Turn, unfolded: bool) {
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
	let folds = steps.len() > 1;
	ui.toggle_class(dom.root, "single", !folds);
	ui.set_attr(dom.head, "hidden", !folds);
	let held = match (folds && !unfolded, turn.done) {
		(false, _) => 0,
		(true, true) => steps.len(),
		(true, false) => steps.len().saturating_sub(RECENT),
	};
	ui.set_attr(dom.list, "hidden", held > 0 && held == steps.len());
	// Held while others show, a row leaves; all held, the list folds whole.
	for (at, (row, ..)) in dom.rows.iter().enumerate() {
		ui.set_attr(*row, "hidden", at < held && held < steps.len());
	}
	if !folds {
		return;
	}
	let label = if !turn.done {
		stencil_i18n::tr!("files_carly.carly_mod.working").into_owned()
	} else if let Some((start, end)) = turn.worked {
		// Steps a few ms apart read "0.1s", never "0.0s", as omp's work fold.
		let ms = (end.duration_since(start).as_secs_f64() * 1000.0).max(100.0);
		stencil_i18n::tr!(
			"files_carly.carly_mod.worked_for",
			duration = clock::format(ms, Format::Short)
		)
	} else {
		stencil_i18n::tr!("files_carly.carly_mod.worked").into_owned()
	};
	ui.set_text(dom.label, &label);
	let shows = held > 0 && held < steps.len();
	ui.set_attr(dom.more, "hidden", !shows);
	ui.set_text(dom.more, &format!("+{held}"));
	let failed = steps
		.iter()
		.filter(|s| s.state == ToolState::Failed)
		.count();
	ui.set_attr(dom.failed, "hidden", failed == 0);
	ui.set_text(
		dom.failed,
		&stencil_i18n::tr!("files_carly.carly_mod.failed_failed", failed = failed),
	);
	let (expanded, title) = if unfolded {
		("true", stencil_i18n::tr!("files_carly.carly_mod.hide_the_steps"))
	} else {
		("false", stencil_i18n::tr!("files_carly.carly_mod.show_the_steps"))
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
		.position(|t| t.dom.as_ref().is_some_and(|d| d.content.steps.head == head))
	else {
		return;
	};
	let turn = &mut app.carly.turns[i];
	turn.unfolded = !turn.unfolded;
	turn.touch();
	draw(app, i);
}

/// Sends a hosted Carly the schedule's changes, and schedules a poll for
/// when the agent next has something to do on its own, or soon while a
/// wait runs.
fn schedule(app: &mut Tern) {
	tasks::flush(app);
	let now = Instant::now();
	#[cfg(native)]
	let lua = lua::deadline(app);
	#[cfg(wasm)]
	let lua: Option<Instant> = None;
	let waits = app
		.carly
		.waits
		.iter()
		.map(|(_, w)| w.deadline().min(now + WAIT_TICK))
		.chain(lua)
		.min();
	let background = tasks::due(app);
	let waits = waits.into_iter().chain(background).min();
	let due = match (app.carly.brain.as_ref().and_then(Brain::due), waits) {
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
/// the turns (with where omp's earlier ones stand) and the voice.
pub fn state(app: &Tern) -> Value {
	let c = &app.carly;
	json!({
		"past": match &c.past {
			Past::Unasked => json!("unasked"),
			Past::Loading => json!("loading"),
			Past::Loaded => json!("loaded"),
			Past::Failed(why) => json!({ "failed": why }),
		},
		"open": c.open,
		"peek": c.peek,
		"tasks": tasks::info(app),
		"phase": phase(app),
		"target": c.target,
		"field": app.ui.input_value(c.nodes.input),
		"attachments": attach::state(app, c.nodes.input),
		"placeholder": c.placeholder,
		"notice": c.notice,
		"voice": c.voice.on.then(|| json!({ "phase": c.voice.phase, "level": c.voice.level })),
		"turns": c.turns.iter().map(|t| json!({
			"kind": match t.kind { Kind::Asked => "asked", Kind::Spoken => "spoken",
				Kind::Task => "task", Kind::Alert => "alert", Kind::Flush => "flush" },
			"past": t.past,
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

#[cfg(all(test, unix, hosts))]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::{session::Session, settings::Settings};

	#[test]
	fn a_task_that_said_nothing_posts_nothing() {
		assert_eq!(task_notification(""), None);
		assert_eq!(task_notification(" \n\t"), None);
		let posted = task_notification("Disk is 91% full").expect("posts");
		assert_eq!(posted.body, "Disk is 91% full");
		assert_eq!(posted.id, NOTIFICATION);
	}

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

	#[test]
	fn earlier_messages_go_ahead_of_this_windows_without_repeating_them() {
		use jiff::SignedDuration;
		use stencil_carly::{prompt, schedule::TaskId};

		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		world::Script::Ask(String::from("now"))
			.run(&mut app)
			.unwrap();
		world::Script::Reply(String::from("Here"))
			.run(&mut app)
			.unwrap();
		let asked = app.carly.turns[0].at.expect("asked now");
		let exchange = |message: String, reply: &str, at: Timestamp| Exchange {
			asked: prompt::parse(&message),
			steps: Vec::new(),
			reply: reply.to_owned(),
			error: None,
			at:    Some(at),
		};
		let earlier = asked - SignedDuration::from_hours(1);
		app.carly.past = Past::Loading;
		apply(
			&mut app,
			Event::History(Ok(vec![
				exchange(prompt::request("Time: 09:00", "earlier"), "Hi", earlier),
				exchange(
					prompt::task(TaskId(0), "Heartbeat", "check", ""),
					stencil_carly::heartbeat::ACK,
					earlier,
				),
				// omp holds this window's own question too.
				exchange(prompt::request("", "now"), "Here", asked + SignedDuration::from_secs(1)),
			])),
		);
		let shown: Vec<_> = app
			.carly
			.turns
			.iter()
			.map(|t| {
				(t.kind, t.asked.as_str(), t.reply.as_str(), t.past.then_some(t.context.as_str()))
			})
			.collect();
		assert_eq!(shown, [
			(Kind::Asked, "earlier", "Hi", Some("Time: 09:00")),
			// A run that found nothing is quiet: its all-clear never shows.
			(Kind::Task, "Heartbeat", "", Some("check")),
			(Kind::Asked, "now", "Here", None),
		]);
		let mut ids: Vec<_> = app.carly.turns.iter().map(|t| t.id).collect();
		ids.sort_unstable();
		ids.dedup();
		assert_eq!(ids.len(), 3, "every turn keeps its own id");
		assert_eq!(app.carly.past, Past::Loaded);

		// History omp sends for the conversation a reset left behind is dropped.
		new_conversation(&mut app);
		apply(&mut app, Event::History(Ok(vec![exchange(String::from("old"), "", earlier)])));
		assert!(app.carly.turns.is_empty());
	}

	/// Polls Carly until `done` holds.
	fn until(app: &mut Tern, what: &str, done: impl Fn(&Tern) -> bool) {
		let deadline = Instant::now() + Duration::from_secs(10);
		while !done(&*app) {
			assert!(Instant::now() < deadline, "timed out waiting for {what}");
			std::thread::sleep(Duration::from_millis(10));
			poll(app);
		}
	}

	/// An omp for hosted Carlys: a prompt saying `use-tool` calls
	/// `read_block` on the window and then replies "Read"; any other gets
	/// "Hello there".
	const HOSTED_OMP: &str = r#"
echo '{"type":"ready"}'
reply() {
	echo '{"type":"agent_start"}'
	echo "{\"type\":\"message_update\",\"messageId\":\"m-$1\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"delta\":\"$2\"}}"
	echo "{\"type\":\"message_end\",\"messageId\":\"m-$1\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"$2$3\"}],\"stopReason\":\"stop\"}}"
	echo '{"type":"agent_end"}'
	echo "{\"type\":\"prompt_result\",\"id\":\"$1\",\"status\":\"completed\",\"agentInvoked\":true,\"sessionSettled\":true}"
}
call() {
	echo "{\"type\":\"host_tool_call\",\"id\":\"h-$1\",\"toolCallId\":\"t-$1\",\"toolName\":\"$1\",\"arguments\":$2}"
	while IFS= read -r line; do
		case $line in
		*'"type":"host_tool_result"'*) return ;;
		*'"type":"abort"'*) return 1 ;;
		esac
	done
}
while IFS= read -r line; do
	id=$(printf '%s' "$line" | sed -n 's/^{"id":"\([^"]*\)".*/\1/p')
	case $line in
	*'"type":"prompt"'*)
		echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"prompt\",\"success\":true}"
		case $line in
		*use-tool*)
			echo '{"type":"agent_start"}'
			echo '{"type":"tool_execution_start","toolCallId":"t-read_block","toolName":"read_block"}'
			if call read_block '{}'; then
				echo '{"type":"tool_execution_end","toolCallId":"t-read_block","toolName":"read_block","isError":false}'
				reply "$id" "Read"
			else
				echo '{"type":"agent_end"}'
				echo "{\"type\":\"prompt_result\",\"id\":\"$id\",\"status\":\"aborted\"}"
			fi ;;
		*) reply "$id" "Hello" " there" ;;
		esac ;;
	*'"type":"get_messages"'*)
		echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"get_messages\",\"success\":true,\"data\":{\"messages\":[]}}" ;;
	*'"type":"new_session"'*)
		echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"new_session\",\"success\":true,\"data\":{\"cancelled\":false}}" ;;
	esac
done
"#;

	/// A headless window on the in-process daemon serving `socket`, its
	/// Carly hosted there.
	fn hosted_window(socket: &std::path::Path, home: &std::path::Path) -> Tern {
		use crate::daemon::client::Client;

		let deadline = Instant::now() + Duration::from_secs(10);
		let (client, welcome) = loop {
			match Client::connect_to(socket) {
				Ok(attached) => break attached,
				Err(error) => {
					assert!(Instant::now() < deadline, "no daemon: {error}");
					std::thread::sleep(Duration::from_millis(5));
				},
			}
		};
		let mut app = Tern::new(Session::new(Settings::default(), home.to_owned(), true));
		let host = app
			.session
			.attach_client("box", client, welcome)
			.expect("the host attaches");
		app.carly.brain = Some(Brain::Host(HostBrain::new(Some(host), opening(&app))));
		tasks::reload(&mut app);
		app
	}

	/// The hosted Carly of `app`.
	fn hosted(app: &Tern) -> &HostBrain {
		app.carly
			.brain
			.as_ref()
			.and_then(Brain::host)
			.expect("a hosted Carly")
	}

	/// A window asks its daemon's Carly; her tool call runs in the window,
	/// whose answer lets her reply on the card. A scheduled task fires only
	/// in the window holding her lease: not in one she is open elsewhere
	/// for, until **Use here** moves her.
	#[test]
	fn a_hosted_carly_runs_tools_in_the_window_and_fires_tasks_only_with_the_lease() {
		use stencil_carly::schedule::By;

		let dir = tempfile::tempdir().expect("a temporary directory");
		let script = dir.path().join("omp.sh");
		std::fs::write(&script, HOSTED_OMP).unwrap();
		let socket = crate::daemon::private_socket(dir.path());
		crate::daemon::carly_for_tests(
			&socket,
			Arc::new(move || {
				let mut command = std::process::Command::new("/bin/sh");
				command.arg(&script);
				Ok(command)
			}),
			dir.path().join("carly"),
			dir.path().join("cache"),
		);
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");

		let mut first = hosted_window(&socket, dir.path());
		until(&mut first, "her session to open", |app| hosted(app).held());
		assert!(link(&first).is_none(), "{:?}", link(&first));
		assert!(memory(&first).is_some_and(|m| m.path.ends_with("carly")));

		ask(&mut first, "use-tool on what I see");
		until(&mut first, "the reply", |app| app.carly.turns.first().is_some_and(|t| t.done));
		// The omp replies only once the window answered her `read_block`.
		let turn = &first.carly.turns[0];
		assert_eq!((turn.reply.as_str(), turn.error.as_deref()), ("Read", None));

		// A second window of the same key: she is open in the first.
		let mut second = hosted_window(&socket, dir.path());
		until(&mut second, "the notice", |app| {
			hosted(app).notice() == Some(&brain::Notice::Elsewhere)
		});
		assert!(!hosted(&second).leased());

		// A task due shortly, scheduled by the first, which then waits.
		let stretch = tasks::add(
			&mut first,
			json!({ "title": "Stretch", "when": "in PT0.05S", "prompt": "Time to stretch." }),
			By::Carly,
		)
		.expect("the task is scheduled");
		std::thread::sleep(Duration::from_millis(60));
		poll(&mut second);
		assert!(
			second.carly.turns.iter().all(|t| t.task.is_none()),
			"a window without her lease fires nothing"
		);

		// Use here: the second window takes her, adopts her host's schedule
		// and fires the due task; the first lets go without firing it.
		take(&mut second);
		// Her reply ("Hello there") turns the task's turn into an alert.
		until(&mut second, "the task to run", |app| {
			app.carly
				.turns
				.iter()
				.any(|t| t.task == Some(stretch) && t.asked == "Stretch" && t.done)
		});
		assert!(hosted(&second).leased());
		let deadline = Instant::now() + Duration::from_secs(10);
		while hosted(&first).notice() != Some(&brain::Notice::Elsewhere) {
			assert!(Instant::now() < deadline, "the first window never heard she moved");
			std::thread::sleep(Duration::from_millis(10));
			let events = first
				.carly
				.brain
				.as_mut()
				.expect("her brain")
				.poll(Instant::now());
			assert!(
				events
					.iter()
					.all(|e| !matches!(e, Event::Started(Origin::Task(_)))),
				"{events:?}"
			);
		}
		poll(&mut first);
		assert!(!hosted(&first).leased());
		assert!(first.carly.turns.iter().all(|t| t.task.is_none()));
	}

	/// A headless window in `dir` whose Carly runs the script `omp` in
	/// process.
	fn with_local_carly(dir: &std::path::Path, omp: &str) -> Tern {
		let script = dir.join("omp.sh");
		std::fs::write(&script, omp).unwrap();
		let mut app = Tern::new(Session::new(Settings::default(), dir.to_owned(), true));
		let mut agent = stencil_carly::Agent::new(stencil_carly::Config {
			launcher:  Arc::new(move || {
				let mut command = std::process::Command::new("/bin/sh");
				command.arg(&script);
				Ok(command)
			}),
			model:     String::from("@smol"),
			workspace: dir.join("workspace"),
			state:     dir.join("state"),
			host:      stencil_carly::prompt::Host {
				name:  String::from("Tern"),
				guide: String::new(),
			},
			tools:     Vec::new(),
			idle:      stencil_carly::IDLE,
		});
		agent.set_wake(Wake::Noop);
		app.carly.brain = Some(Brain::Local(Box::new(agent)));
		app
	}

	/// An omp that hears "open the", then "open the logs" once its
	/// dictation stops, and settles every prompt at once.
	const DICTATING_OMP: &str = r#"
echo '{"type":"ready"}'
while IFS= read -r line; do
	id=$(printf '%s' "$line" | sed -n 's/^{"id":"\([^"]*\)".*/\1/p')
	case $line in
	*'"type":"dictation_start"'*)
		capture=$id
		echo "{\"type\":\"dictation_state\",\"captureId\":\"$id\",\"state\":\"recording\"}"
		echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"dictation_start\",\"success\":true}"
		echo "{\"type\":\"dictation_transcript\",\"captureId\":\"$id\",\"text\":\"open the\"}" ;;
	*'"type":"dictation_stop"'*)
		echo "{\"type\":\"dictation_end\",\"captureId\":\"$capture\",\"text\":\"open the logs\"}" ;;
	*'"type":"new_session"'*)
		echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"new_session\",\"success\":true,\"data\":{\"cancelled\":false}}" ;;
	*'"type":"prompt"'*)
		echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"prompt\",\"success\":true}"
		echo '{"type":"agent_start"}'
		echo '{"type":"agent_end"}'
		echo "{\"type\":\"prompt_result\",\"id\":\"$id\",\"status\":\"completed\",\"agentInvoked\":true,\"sessionSettled\":true}" ;;
	esac
done
"#;

	#[test]
	fn a_held_space_dictates_after_the_word_and_sends_on_release_while_a_tap_types() {
		use stencil_ui::{InputEvent, Modifiers, run_callbacks};

		let dir = tempfile::tempdir().expect("a temporary directory");
		let mut app = with_local_carly(dir.path(), DICTATING_OMP);
		let input = app.carly.nodes.input;
		open(&mut app);
		let press = |app: &mut Tern| {
			let mods = Modifiers::default();
			let physical = Default::default();
			Ui::handle_input(app, InputEvent::KeyDown {
				key: Key::Space,
				mods,
				repeat: false,
				physical,
			});
			Ui::handle_input(app, InputEvent::Text(String::from(" ")));
		};
		let release = |app: &mut Tern| {
			let (mods, physical) = (Modifiers::default(), Default::default());
			Ui::handle_input(app, InputEvent::KeyUp { key: Key::Space, mods, physical });
		};
		let wait = |app: &mut Tern, ms: f64| {
			let now = app.ui.now + ms;
			app.ui.update(now);
			run_callbacks(app);
		};

		app.ui.set_input_value(input, "fix");
		press(&mut app);
		release(&mut app);
		wait(&mut app, 500.0);
		assert_eq!(app.ui.input_value(input), "fix ", "a tap is a space");
		assert_eq!(app.carly.dictation.phase(input), None);

		app.ui.set_input_value(input, "fix");
		press(&mut app);
		wait(&mut app, 400.0);
		// The hold took its space back; the transcript keeps a space after the
		// word.
		until(&mut app, "the preview", |app| app.ui.input_value(input) == "fix open the");
		assert_eq!(app.carly.dictation.phase(input), Some("recording"));
		release(&mut app);
		until(&mut app, "the question", |app| app.carly.turns.iter().any(|t| t.kind == Kind::Asked));
		assert_eq!(app.carly.turns.last().map(|t| t.asked.as_str()), Some("fix open the logs"));
		assert_eq!(app.ui.input_value(input), "");
		assert_eq!(app.carly.dictation.phase(input), None);
	}

	#[test]
	fn a_stop_ends_the_waiting_action_and_the_running_question_each_in_its_own_turn() {
		let dir = tempfile::tempdir().expect("a temporary directory");
		let mut app = with_local_carly(dir.path(), SLOW_OMP);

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
