//! Agent blocks as Carly's `inspect agents` and `cx.agents:list()` see them.
//!
//! Also the prompts Carly and plugins give them: an agent started with
//! its first prompt (`cx.agents:start`, Carly's `agents` tool), a prompt for
//! one running (`cx.agents:ask`), each delivered once the program is ready
//! for it.

use std::path::PathBuf;

use serde_json::{Value as Json, json};
use stencil_term::{
	Screen, SurfaceId,
	surface::{Document, Kind, Node, Surface, part},
};

use crate::{
	session::{
		Pane, Session, hosts,
		shell_events::{ACP_SESSION_VAR, OMP_SESSION_VAR, SessionHandle},
	},
	settings::AgentPlacement,
	view::{Tern, read::Caps},
};

/// A surface node's `role` prop (`omp.tool.edit`, …), empty without one.
pub fn role(node: &Node) -> &str {
	node.role().unwrap_or_default()
}

/// The role of what a chat writes under a reply its user stopped.
const ABORT: &str = "omp.assistant.abort";

/// Plain message content, without what a chat says about a turn.
///
/// That leaves out UI chrome, finished thoughts, notices, tool output, the
/// extras of a prompt (`omp.user.tool…`, `omp.user.time`), and a turn's
/// source, status and usage (`omp.turn.…`, `omp.usage.turn`), the time and
/// tokens its last reply ends with, or that its user stopped it ([`ABORT`]).
pub fn text(doc: &Document, node: &Node, out: &mut String) {
	let r = role(node);
	let part = part::chat(node);
	if (part == Some(part::Chat::Thought) && !part::live(node))
		|| part == Some(part::Chat::Notice)
		|| r.starts_with("omp.turn.")
		|| r == "omp.usage.turn"
		|| r == ABORT
		|| r.starts_with("omp.user.tool")
		|| r == "omp.user.time"
		|| node.kind() == Kind::Tool
	{
		return;
	}
	if let Some(value) = node.props().get("text").and_then(Json::as_str) {
		out.push_str(value);
		out.push('\n');
	} else if let Some(spans) = node.props().get("spans").and_then(Json::as_array) {
		for span in spans {
			if let Some(value) = span.get("t").and_then(Json::as_str) {
				out.push_str(value);
			}
		}
		out.push('\n');
	}
	for child in doc.children(node) {
		text(doc, child, out);
	}
}

/// The plain text of `node`'s subtree, without UI chrome, finished thoughts
/// and tool output.
pub fn content(doc: &Document, node: &Node) -> String {
	let mut value = String::new();
	text(doc, node, &mut value);
	value.truncate(value.trim_end().len());
	value
}

/// The first shown node at or below `node` (depth first) that passes `test`.
pub fn find<'a>(
	doc: &'a Document,
	node: &'a Node,
	test: &impl Fn(&Node) -> bool,
) -> Option<&'a Node> {
	if node.is_hidden() {
		return None;
	}
	if test(node) {
		return Some(node);
	}
	doc.children(node).find_map(|child| find(doc, child, test))
}

/// The chat surface ([`Surface::chat`]) of agent `pane`, live or ended.
pub fn chat(pane: &Pane) -> Option<&Surface> {
	pane
		.term
		.as_ref()
		.or(pane.ended.as_ref())?
		.screen()
		.surfaces()
		.iter()
		.rev()
		.find(|surface| surface.chat())
}

#[cfg(native)]
pub(crate) fn last_reply(pane: &Pane) -> Option<&Node> {
	let doc = chat(pane)?.doc();
	fn last<'a>(doc: &'a Document, node: &'a Node) -> Option<&'a Node> {
		for child in node.children().iter().rev().filter_map(|id| doc.get(id)) {
			if let Some(reply) = last(doc, child) {
				return Some(reply);
			}
		}
		(part::chat(node) == Some(part::Chat::Reply)).then_some(node)
	}
	last(doc, doc.get("main")?)
}

/// A prompt or reply in a chat transcript, in the order it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Turn {
	Prompt {
		id:    String,
		text:  String,
		/// A message inserted into the preceding turn.
		steer: bool,
	},
	/// `aborted`: its user stopped it, whatever it had said by then.
	Reply { id: String, text: String, aborted: bool },
}

/// The chat transcript's prompts and replies, in document order.
pub(crate) fn transcript(pane: &Pane) -> Vec<Turn> {
	let Some(surface) = chat(pane) else {
		return Vec::new();
	};
	let doc = surface.doc();
	let Some(main) = doc.get("main") else {
		return Vec::new();
	};
	fn walk(doc: &Document, node: &Node, out: &mut Vec<Turn>) {
		match part::chat(node) {
			Some(part::Chat::Prompt) => {
				out.push(Turn::Prompt {
					id:    node.id().to_owned(),
					text:  content(doc, node),
					steer: node.prop("steer").and_then(Json::as_bool) == Some(true),
				});
				return;
			},
			Some(part::Chat::Reply) => {
				out.push(Turn::Reply {
					id:      node.id().to_owned(),
					text:    content(doc, node),
					aborted: doc.children(node).any(|child| role(child) == ABORT),
				});
				return;
			},
			_ => {},
		}
		for child in doc.children(node) {
			walk(doc, child, out);
		}
	}
	let mut out = Vec::new();
	walk(doc, main, &mut out);
	out
}

/// Whether chat reply `reply` ends its turn: the turn's usage hangs under
/// it, or that its user stopped it, though it may say nothing (a turn whose
/// last act was a tool).
#[cfg(native)]
pub(crate) fn ends_turn(pane: &Pane, reply: &Node) -> bool {
	chat(pane).is_some_and(|surface| {
		surface
			.doc()
			.children(reply)
			.any(|child| matches!(role(child), "omp.turn.usage" | ABORT))
	})
}

/// The text of the last reply in `pane`'s chat that says something; with
/// `turn`, only one to its last prompt.
#[cfg(native)]
pub(crate) fn last_answer(pane: &Pane, turn: bool) -> Option<String> {
	use std::ops::ControlFlow::{self, Break, Continue};

	fn walk(doc: &Document, node: &Node, turn: bool) -> ControlFlow<Option<String>> {
		match part::chat(node) {
			Some(part::Chat::Reply) => {
				let text = content(doc, node);
				return if text.is_empty() {
					Continue(())
				} else {
					Break(Some(text))
				};
			},
			Some(part::Chat::Prompt) => {
				return if turn { Break(None) } else { Continue(()) };
			},
			_ => {},
		}
		for child in node.children().iter().rev().filter_map(|id| doc.get(id)) {
			walk(doc, child, turn)?;
		}
		Continue(())
	}
	let doc = chat(pane)?.doc();
	walk(doc, doc.get("main")?, turn).break_value().flatten()
}

/// Whether the agent's program is gone: its state's `exited`, without the
/// walk of the chat for open prompts.
pub const fn exited(pane: &Pane) -> bool {
	pane.exited.is_some() || pane.error.is_some() || pane.ended.is_some()
}

/// Where a new agent block opens, by name (`split`/`beside`, `tab`/
/// `new_tab`, `replace_if_alone`).
///
/// # Errors
///
/// Another name.
pub fn placement(how: &str) -> Result<AgentPlacement, String> {
	match how {
		"split" | "beside" => Ok(AgentPlacement::Split),
		"tab" | "new_tab" => Ok(AgentPlacement::NewTab),
		"replace_if_alone" => Ok(AgentPlacement::ReplaceIfAlone),
		_ => Err(
			stencil_i18n::tr!("cli.plugins_ops_agents.how_must_be_split_tab_or_replace").into_owned(),
		),
	}
}

/// Starts an agent block running `command` in `cwd` on the current host.
///
/// `command` is Settings' agent command when `None`; the block is placed as
/// `placement` says (Settings' when `None`), its first prompt `prompt`
/// delivered once it is ready; `carly` marks Carly's turn
/// ([`Pane::carly_turn`]). Its pane id.
///
/// # Errors
///
/// A blank command, directory or prompt.
pub fn start(
	app: &mut Tern,
	cwd: PathBuf,
	command: Option<String>,
	prompt: String,
	placement: Option<AgentPlacement>,
	carly: bool,
) -> Result<u64, String> {
	start_task(app, cwd, command, prompt, placement, carly, Task::default())
}

/// Optional routing for both native Carly calls and window plugins.
#[derive(Default)]
pub(crate) struct Task {
	pub host:   Option<hosts::HostId>,
	pub parent: Option<u64>,
	pub title:  Option<String>,
}

pub(crate) fn start_task(
	app: &mut Tern,
	cwd: PathBuf,
	command: Option<String>,
	prompt: String,
	placement: Option<AgentPlacement>,
	carly: bool,
	task: Task,
) -> Result<u64, String> {
	let command = command.unwrap_or_else(|| app.session.settings.agent_command.clone());
	launchable(&command, &cwd, &prompt)?;
	if let Some(host) = task.host {
		super::places::connected(app, host)?;
		app.session.switch_host(host);
	}
	let id = app.session.new_agent(cwd, command, placement);
	let title = task
		.title
		.and_then(|s| Some(s.trim().lines().next()?.chars().take(160).collect()));
	if task.parent.is_some() || title.is_some() {
		app.session.register_task(id, task.parent, title);
	}
	queue(app, id, prompt, carly);
	Ok(id)
}

/// Dispatches an agent from Workplane `plane` and returns its pane id.
///
/// It runs Settings' agent command in the Workplane's directory, as a new
/// sheet at the free place nearest plane point `at`, and gets its first
/// prompt `prompt` once it is ready.
///
/// # Errors
///
/// A blank command or prompt, or `plane` is no Workplane in a tab.
pub fn dispatch(
	app: &mut Tern,
	plane: u64,
	at: stencil_math::Vec2,
	prompt: String,
) -> Result<u64, String> {
	let command = app.session.settings.agent_command.clone();
	let cwd = app
		.session
		.pane(plane)
		.map_or_default(|p| p.dir.path.clone());
	launchable(&command, &cwd, &prompt)?;
	let id = app
		.session
		.dispatch(plane, Some(at), cwd, Some(command))
		.ok_or_else(|| {
			stencil_i18n::tr!(
				"cli.plugins_ops_agents.block_is_no_workplane",
				id = stencil_i18n::Arg::display(&plane),
			)
		})?;
	queue(app, id, prompt, false);
	Ok(id)
}

/// Whether an agent can start as `command` in `cwd` on `prompt`: none of
/// them blank.
fn launchable(command: &str, cwd: &std::path::Path, prompt: &str) -> Result<(), String> {
	if command.trim().is_empty() || cwd.is_empty() || prompt.trim().is_empty() {
		return Err(
			stencil_i18n::tr!("cli.plugins_ops_agents.agent_command_cwd_and_prompt_must_not")
				.into_owned(),
		);
	}
	Ok(())
}

/// Queues `prompt` as new agent block `id`'s first, delivered once its
/// program is ready ([`poll`]); `carly` marks Carly's turn.
fn queue(app: &mut Tern, id: u64, prompt: String, carly: bool) {
	let pane = app.session.pane_mut(id).expect("new agent");
	pane.agent.prompt = Some(QueuedPrompt::new(prompt));
	pane.agent.pending = true;
	pane.agent.carly_turn = carly;
	app.session.wake_pane(id);
	poll(&mut app.session);
}

/// A window-owned prompt and the chat allowed to receive it, if identified.
pub(crate) struct QueuedPrompt {
	text:   String,
	chat:   Option<ChatTarget>,
	launch: Option<(u64, u64)>,
}

impl QueuedPrompt {
	/// Holds the first prompt of a newly launched agent until it identifies
	/// itself.
	pub(crate) const fn new(text: String) -> Self {
		Self { text, chat: None, launch: None }
	}

	fn delivery(&mut self, pane: &Pane) -> Result<Option<Delivery>, DeliveryError> {
		if self.chat.is_none() {
			if pane.agent.command.is_none()
				&& (self.launch != Some((pane.terminal_instance(), pane.commands.generation))
					|| !pane.is_agent())
			{
				return Err(DeliveryError::ChatGone);
			}
			self.chat = ChatTarget::capture(pane);
		}
		ready(pane, &self.text, self.chat.as_mut())
	}

	/// Text displayed for an agent whose first prompt is still queued.
	pub(crate) fn text(&self) -> &str {
		&self.text
	}

	/// Delivery error when the pane replaces the recipient of a queued prompt.
	pub(crate) fn recipient_gone(self) -> String {
		DeliveryError::ChatGone.message()
	}
}

/// A running surface is unique within a terminal instance. Across wake, only
/// a matching session report can establish which new surface owns the prompt.
struct ChatTarget {
	surface: Option<(u64, SurfaceId)>,
	session: Option<SessionHandle>,
}

impl ChatTarget {
	fn capture(pane: &Pane) -> Option<Self> {
		if pane.hibernated || pane.waking {
			let session = pane.wake_target();
			if session.is_none()
				&& let Some(command) = &pane.agent.command
				&& !crate::program::Program::launches_chat(command)
				&& pane
					.hibernate_meta
					.as_ref()
					.is_some_and(|m| m.header.is_empty())
			{
				return None;
			}
			return Some(Self { surface: None, session });
		}
		let screen = pane.term.as_ref()?.screen();
		let surface = screen
			.surfaces()
			.live()
			.filter(|s| is_chat(pane, screen, s))?;
		Some(Self {
			surface: Some((pane.terminal_instance(), surface.key())),
			session: pane.wake_target(),
		})
	}

	/// Rejects a departed or replaced chat; a different surface temporarily
	/// covering the original chat just delays submission.
	fn check(
		&mut self,
		pane: &Pane,
		screen: &Screen,
		live: Option<&Surface>,
	) -> Result<bool, DeliveryError> {
		let instance = pane.terminal_instance();
		if let Some((_, key)) = self.surface.filter(|(bound, _)| *bound == instance) {
			if screen.surfaces().get(key).is_none_or(|s| !s.listens()) {
				return Err(DeliveryError::ChatGone);
			}
			if !live.is_some_and(|s| s.key() == key) {
				return Ok(false);
			}
		} else if self.session.is_none() {
			return Err(DeliveryError::ChatGone);
		}
		let surface = live
			.filter(|s| s.listens() && is_chat(pane, screen, s))
			.ok_or(DeliveryError::ChatGone)?;
		if self.session.is_none() {
			self.session = pane.wake_target();
		}
		if let Some(session) = &self.session {
			let (name, expected) = match session {
				SessionHandle::Omp(file) => (OMP_SESSION_VAR, file),
				SessionHandle::Acp(id) => (ACP_SESSION_VAR, id),
			};
			let current = screen.user_vars().iter().find(|(key, _)| key == name);
			if current.is_none()
				&& (screen.surfaces().composer_unready()
					|| (surface.speaks_omp() && surface.doc().focus().is_none()))
			{
				return Ok(false);
			}
			if current.is_none_or(|(_, value)| value != expected) {
				return Err(DeliveryError::ChatGone);
			}
		}
		self.surface = Some((instance, surface.key()));
		Ok(true)
	}
}

fn is_omp(pane: &Pane, screen: &Screen) -> bool {
	screen.surfaces().app() == Some("omp")
		|| pane.agent.command.as_deref().is_some_and(|command| {
			crate::program::Program::of_line(command) == crate::program::Program::Omp
		})
}

fn is_chat(pane: &Pane, screen: &Screen, surface: &Surface) -> bool {
	surface.chat() || is_omp(pane, screen)
}

/// An atomic native submission or a PTY fallback once the program is ready.
enum Delivery {
	Native(Json),
	Pty,
}

/// Why `pane`'s chat can take no prompt until its user does something about
/// it: the agent couldn't be installed or started, exited or opened no
/// session. `tern acp` says so on its composer (`startError`); while it
/// installs, starts or signs in it says nothing.
pub(crate) fn start_error(pane: &Pane) -> Option<String> {
	let doc = chat(pane)?.doc();
	let mut stack = vec![doc.get("dock")?];
	while let Some(node) = stack.pop() {
		if let Some(error) = node.prop("startError").and_then(Json::as_str) {
			let error: String = error
				.trim()
				.chars()
				.filter(|&c| c == '\n' || !c.is_control())
				.collect();
			return Some(error);
		}
		stack.extend(doc.children(node));
	}
	None
}

/// Whether a chat can take a delegated prompt now.
pub(crate) enum SendState {
	/// The send event is ready to deliver.
	Ready(Json),
	/// The composer is not ready yet; retrying later may succeed.
	Waiting,
	/// The chat cannot take a delegated prompt at all.
	Unsupported,
}

/// Collaboration only targets idle chat composers. In particular, a
/// command returning to its shell must never receive a task as keystrokes.
/// Keeps "not ready yet" apart from "cannot send", so a caller can wait for
/// the former and fail the latter.
pub(crate) fn chat_send_state(pane: &Pane, prompt: &str) -> SendState {
	chat_input(pane, prompt, false)
}

/// An explicit steer can enter a running chat. Both paths wait for
/// approvals and require a native prompt composer.
pub(crate) fn chat_input(pane: &Pane, prompt: &str, steer: bool) -> SendState {
	if exited(pane) {
		return SendState::Unsupported;
	}
	if (!steer && pane.working())
		|| pane.agent.pending
		|| pane.agent.prompt.is_some()
		|| pane.state() == Some(stencil_term::status::State::Blocked)
	{
		return SendState::Waiting;
	}
	let Some(surface) = pane
		.term
		.as_ref()
		.and_then(|t| t.screen().surfaces().live())
	else {
		return SendState::Waiting;
	};
	if !surface.chat() {
		return SendState::Waiting;
	}
	if !surface.listens()
		|| surface.doc().has_blocking_overlay()
		|| tern_surface::View::viewing(surface).is_some()
	{
		return SendState::Waiting;
	}
	match ready(pane, prompt, None) {
		Ok(Some(Delivery::Native(event))) => SendState::Ready(event),
		Ok(Some(Delivery::Pty)) | Err(_) => SendState::Unsupported,
		Ok(None) => SendState::Waiting,
	}
}

pub(crate) fn user_message(pane: &Pane, prompt: &str) -> Option<Json> {
	match chat_input(pane, prompt, true) {
		SendState::Ready(event) => Some(event),
		_ => None,
	}
}

pub(crate) fn deliver_chat(pane: &mut Pane, event: Json) {
	type_prompt(pane, "", Delivery::Native(event));
}

/// Has `pane`'s chat run slash command `line` of its own, in the middle of a
/// turn too, which it neither starts nor joins; false when it takes none now.
#[cfg(native)]
pub(crate) fn run_command(pane: &mut Pane, line: &str) -> bool {
	let Ok(Some(Delivery::Native(event))) = ready(pane, line, None) else {
		return false;
	};
	let Some(term) = pane.term.as_mut() else {
		return false;
	};
	term.respond(|screen| screen.surface_event(&event));
	true
}

/// Whether anything was said to `pane`'s agent.
pub(crate) fn spoken(pane: &Pane) -> bool {
	chat(pane).is_some_and(|surface| {
		let doc = surface.doc();
		let prompt = |node: &Node| part::chat(node) == Some(part::Chat::Prompt);
		doc.get("main")
			.is_some_and(|main| find(doc, main, &prompt).is_some())
	})
}

enum DeliveryError {
	ChatGone,
	Unsupported(&'static str),
}

impl DeliveryError {
	fn message(self) -> String {
		match self {
			Self::ChatGone => {
				stencil_i18n::tr!("cli.plugins_ops_agents.queued_prompt_chat_gone").into_owned()
			},
			Self::Unsupported(message) => message.to_owned(),
		}
	}
}

/// Whether the program can accept this prompt, not merely edit its composer.
///
/// A chat ([`Surface::chat`]) and omp take it only through the TSP `send`
/// event, into a `sendable` editor of a composer that takes prompts: omp's,
/// or one of a surface that speaks omp's dialect ([`Surface::speaks_omp`]),
/// must hold the focus; another chat's first shown one takes it. Another
/// program's surface takes it in its first editable field (by `send` when it
/// has the feature, else typed); one without a surface is typed at its prompt.
/// A queued chat prompt never changes recipients.
fn ready(
	pane: &Pane,
	prompt: &str,
	target: Option<&mut ChatTarget>,
) -> Result<Option<Delivery>, DeliveryError> {
	if pane.hibernated || pane.waking || pane.handing_over() {
		return Ok(None);
	}
	let Some(term) = pane.term.as_ref().filter(|_| pane.alive()) else {
		return Ok(None);
	};
	let screen = term.screen();
	let surfaces = screen.surfaces();
	let surface = surfaces.live();
	if let Some(target) = target
		&& !target.check(pane, screen, surface)?
	{
		return Ok(None);
	}
	let omp = is_omp(pane, screen);
	if let Some(surface) = surface {
		if surface.state() != stencil_term::SurfaceState::Live {
			return Ok(None);
		}
		let chat = omp || surface.chat();
		let dialect = omp || surface.speaks_omp();
		if chat && !surfaces.features().send {
			return Err(DeliveryError::Unsupported(if dialect {
				"native omp does not support prompt send; update omp to a version advertising the TSP \
				 send feature"
			} else {
				"this chat does not support prompt send: its program does not advertise the TSP send \
				 feature"
			}));
		}
		if chat && !surface.listens() {
			return Ok(None);
		}
		let doc = surface.doc();
		let target_ready = |node: &Node| {
			matches!(node.kind(), Kind::Editor | Kind::Input)
				&& node.props().get("readonly").and_then(Json::as_bool) != Some(true)
				&& node.props().get("disabled").and_then(Json::as_bool) != Some(true)
				&& (!surfaces.features().send
					|| node.props().get("sendable").and_then(Json::as_bool) == Some(true))
		};
		let target = if chat {
			find(doc, doc.root(), &|node| {
				target_ready(node)
					&& (!dialect || doc.focus() == Some(node.id()))
					&& part::in_prompt_composer(doc, node)
			})
		} else {
			find(doc, doc.root(), &target_ready)
		};
		return Ok(target.and_then(|node| {
			if surfaces.features().send {
				Some(Delivery::Native(json!({ "ev": "send", "sf": surface.id(),
					"id": node.id(), "text": prompt })))
			} else {
				pane.plugin.is_none().then_some(Delivery::Pty)
			}
		}));
	}
	// What a starting chat has not read yet, the shell runs once it exits.
	let typed = !omp && pane.plugin.is_none() && pane.at_prompt() && !pane.starting_chat();
	Ok(typed.then_some(Delivery::Pty))
}

/// Delivers window-owned prompts once, independently of their launching VM.
pub fn poll(session: &mut Session) -> bool {
	let mut changed = false;
	for pane in &mut session.panes {
		if exited(pane) {
			changed |= pane.agent.prompt.is_some()
				|| pane.agent.pending
				|| pane.agent.error.is_some()
				|| pane.agent.carly_turn;
			pane.agent.prompt = None;
			pane.agent.pending = false;
			pane.agent.error = None;
			pane.agent.carly_turn = false;
			continue;
		}
		if pane.agent.error.is_some() {
			continue;
		}
		let Some(mut prompt) = pane.agent.prompt.take() else {
			continue;
		};
		match prompt.delivery(pane) {
			Ok(Some(delivery)) => {
				type_prompt(pane, &prompt.text, delivery);
				changed = true;
			},
			Err(error) => {
				if matches!(error, DeliveryError::Unsupported(_)) {
					pane.agent.prompt = Some(prompt);
				}
				pane.agent.error = Some(error.message());
				pane.agent.pending = false;
				pane.agent.carly_turn = false;
				changed = true;
			},
			Ok(None) => pane.agent.prompt = Some(prompt),
		}
	}
	changed
}

enum Admission {
	Accepted,
	Queued,
	Busy,
	Exited,
	Gone,
}

impl Admission {
	/// The original submit/ask contract treats declined admission as an error.
	fn into_result(self) -> Result<(), String> {
		match self {
			Self::Accepted | Self::Queued => Ok(()),
			Self::Busy => Err(
				stencil_i18n::tr!("cli.plugins_ops_agents.agent_already_has_a_pending_prompt")
					.into_owned(),
			),
			Self::Exited => {
				Err(stencil_i18n::tr!("cli.plugins_ops_agents.agent_has_exited").into_owned())
			},
			Self::Gone => Err(stencil_i18n::tr!("cli.plugins_ops_agents.agent_gone").into_owned()),
		}
	}
}

/// The one admission path for an existing conversation.
fn admit(app: &mut Tern, id: Option<u64>, prompt: &str, carly: bool) -> Result<Admission, String> {
	if prompt.trim().is_empty() {
		return Err(
			stencil_i18n::tr!("cli.plugins_ops_agents.agent_prompt_must_not_be_blank").into_owned(),
		);
	}
	let Some(id) = id else {
		return Ok(Admission::Gone);
	};
	let Some(pane) = app.session.pane_mut(id) else {
		return Ok(Admission::Gone);
	};
	if exited(pane) {
		return Ok(Admission::Exited);
	}
	if let Some(error) = &pane.agent.error {
		if pane.agent.prompt.is_some() {
			return Err(error.clone());
		}
		// A failed wake resolved the old prompt. A new prompt is a new attempt.
		pane.agent.error = None;
	}
	if pane.agent.prompt.is_some() || pane.agent.pending {
		return Ok(Admission::Busy);
	}
	let admission =
		if let Some(delivery) = ready(pane, prompt, None).map_err(DeliveryError::message)? {
			type_prompt(pane, prompt, delivery);
			Admission::Accepted
		} else {
			let mut queued = QueuedPrompt::new(prompt.to_owned());
			queued.chat = ChatTarget::capture(pane);
			if queued.chat.is_none() && pane.agent.command.is_none() {
				queued.launch = Some((pane.terminal_instance(), pane.commands.generation));
			}
			pane.agent.prompt = Some(queued);
			pane.agent.pending = true;
			app.session.wake_pane(id);
			Admission::Queued
		};
	if carly && let Some(pane) = app.session.pane_mut(id) {
		pane.agent.carly_turn = true;
	}
	Ok(admission)
}

/// Queues or submits exactly once; concurrent pending prompts never
/// overwrite.
///
/// # Errors
///
/// A blank prompt, an agent gone, exited or failing, or one with a prompt
/// pending.
pub fn submit(app: &mut Tern, id: u64, prompt: &str) -> Result<(), String> {
	admit(app, Some(id), prompt, false)?.into_result()
}

/// Prompts agent `id` ([`submit`]); `carly` marks Carly's turn
/// ([`Pane::carly_turn`]): `cx.agents:ask` and Carly's `agents` tool.
///
/// # Errors
///
/// As [`submit`].
pub fn ask(app: &mut Tern, id: u64, prompt: &str, carly: bool) -> Result<(), String> {
	admit(app, Some(id), prompt, carly)?.into_result()
}

/// Prompts as [`ask`] does, reporting admission rather than raising for a
/// pending prompt, an ended agent, or a target that no longer exists.
///
/// # Errors
///
/// A blank prompt or a delivery error.
pub fn try_ask(
	app: &mut Tern,
	id: Option<u64>,
	prompt: &str,
	carly: bool,
) -> Result<&'static str, String> {
	Ok(match admit(app, id, prompt, carly)? {
		Admission::Accepted => "accepted",
		Admission::Queued => "queued",
		Admission::Busy => "busy",
		Admission::Exited | Admission::Gone => "exited",
	})
}

/// Interrupts agent `id`'s current turn and leaves its block open.
///
/// The composers of omp and of Tern's own chats ([`Pane::native_chat`]) take
/// their Stop as the `interrupt` action, whether or not a view draws it:
/// they read Ctrl-C as "clear the draft", and Tern's chats between turns as
/// the first of two that leave. Any other agent gets Ctrl-C, chats in omp's
/// dialect included, whose composers may not know the action.
///
/// # Errors
///
/// An agent that runs no program.
pub fn interrupt(app: &mut Tern, id: u64) -> Result<(), String> {
	let pane = app
		.session
		.pane_mut(id)
		.filter(|pane| pane.alive() && pane.term.is_some())
		.ok_or_else(|| {
			stencil_i18n::tr!("cli.plugins_cx_agents.agent_runs_no_program").into_owned()
		})?;
	stop_turn(pane);
	Ok(())
}

/// Stops the turn `pane`'s agent works on, as [`interrupt`] does; nothing
/// without a program.
pub(crate) fn stop_turn(pane: &mut Pane) {
	let stop = native_stop(pane);
	let Some(term) = pane.term.as_mut() else {
		return;
	};
	match stop {
		Some(event) => term.respond(|screen| screen.surface_event(&event)),
		None => term.write(b"\x03"),
	}
}

/// The event a chat's Stop sends, while `pane` runs one whose composer takes
/// it ([`Pane::native_chat`]) and shows that composer.
fn native_stop(pane: &Pane) -> Option<Json> {
	pane
		.native_chat()
		.then(|| composer_action(pane, "interrupt"))?
}

/// The event that runs `act`, which it must know, on the composer of the
/// chat `pane` runs, while it shows one.
pub(crate) fn composer_action(pane: &Pane, act: &str) -> Option<Json> {
	let surface = chat(pane).filter(|surface| surface.listens())?;
	let doc = surface.doc();
	let composer = find(doc, doc.get("dock")?, &|node| part::composer(node) == Some("composer"))?;
	Some(json!({
		"ev": "action", "sf": surface.id(), "id": composer.id(), "act": act,
	}))
}

/// Shared delivery path for initial prompts and subsequent conversation asks.
fn type_prompt(pane: &mut Pane, prompt: &str, delivery: Delivery) {
	let term = pane.term.as_mut().expect("ready agent");
	match delivery {
		Delivery::Native(event) => term.respond(|screen| screen.surface_event(&event)),
		Delivery::Pty => {
			term.paste(prompt, Vec::new());
			term.write(b"\r");
		},
	}
	// Mid-turn, the agent folds the prompt into the running turn: no new
	// turn starts to take it up (poll clears `pending` only on entering
	// work), so marking it pending would leave the pane "working" forever
	// and refuse every later ask.
	pane.agent.pending = !pane.working();
}

/// Which sessions an agent inspection includes.
#[derive(Clone, Copy)]
pub struct AgentScope {
	/// Includes other sessions as well as the current one.
	pub all_sessions: bool,
}

/// Agent panes ([`Pane::is_agent`]) in the selected session scope, never
/// ordinary terminals.
pub fn agents(session: &Session, scope: AgentScope) -> impl Iterator<Item = &Pane> {
	session.panes.iter().filter(move |pane| {
		pane.is_agent()
			&& session
				.pane_space(pane.id)
				.is_some_and(|space| scope.all_sessions || space == session.space)
	})
}

/// Agent metadata shared by window plugins and Carly's pane inspection.
pub fn pane_info(app: &Tern, pane: &Pane) -> Json {
	let mut value = crate::view::read::info(app, pane);
	value["host"] = json!(hosts::host_of(pane.id));
	value["session"] = json!(app.session.pane_space(pane.id));
	value["alive"] = json!(pane.alive());
	value["pid"] = json!(app.session.local_child_pid(pane));
	value["agent_command"] = json!(pane.agent.command);
	if let Some(thread) = &pane.agent.thread {
		value["thread"] = json!(thread);
	}
	value["progress"] = pane.progress().as_ref().map_or(
		Json::Null,
		|(state, percent)| json!({ "state": format!("{state:?}").to_lowercase(), "percent": percent }),
	);
	value
}

/// The paged direct inspect agent result, with session scope independent of
/// kind.
pub fn inspect(app: &Tern, caps: &Caps, scope: AgentScope) -> Json {
	let mut values = agents(&app.session, scope).map(|pane| pane_info(app, pane));
	let skipped = values
		.by_ref()
		.take(caps.from.unwrap_or(1).saturating_sub(1))
		.count();
	let rows: Vec<_> = values.by_ref().take(caps.rows).collect();
	let more = values.count();
	json!({ "first": skipped + 1, "total": skipped + rows.len() + more,
		"rows": rows, "more": more })
}
