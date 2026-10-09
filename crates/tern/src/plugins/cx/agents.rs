//! Agent blocks at conversation level, shared by Carly and window plugins.

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use std::time::{Duration, Instant};
use std::{path::Path, rc::Rc};

use mlua::{Table, UserData, UserDataMethods, Value};
use serde_json::{Value as Json, json};
use stencil_plugins::api::json as wire;
use stencil_term::{
	status::State,
	surface::{Document, Kind, Node, Surface},
};

use super::{Caller, Shared, app_id, borrow, lua_id};
use crate::{
	session::{Pane, Session, hosts},
	settings::AgentPlacement,
	view::{Tern, read::Caps},
};

/// A scoped conversation-level agent API.
pub(super) struct AgentsCx<'a> {
	/// The scoped window.
	pub(super) app:    Shared<'a>,
	/// Who prompts: Carly's prompts mark the agent's turn
	/// ([`Pane::carly_turn`]).
	pub(super) caller: Rc<Caller>,
}

/// Which sessions an agent inspection includes.
#[derive(Clone, Copy)]
pub struct AgentScope {
	/// Includes other sessions as well as the current one.
	pub all_sessions: bool,
}

/// Agent panes in the selected session scope, never ordinary terminals.
fn agents(session: &Session, scope: AgentScope) -> impl Iterator<Item = &Pane> {
	session.panes.iter().filter(move |pane| {
		crate::view::read::kind(pane) == "agent"
			&& session
				.pane_space(pane.id)
				.is_some_and(|space| scope.all_sessions || space == session.space)
	})
}

/// The existing inspect pane record, shared without changing its fields.
pub fn pane_info(app: &Tern, pane: &Pane) -> Json {
	let mut value = crate::view::read::info(app, pane);
	value["host"] = json!(hosts::host_of(pane.id));
	value["session"] = json!(app.session.pane_space(pane.id));
	value["alive"] = json!(pane.alive());
	value["agent_command"] = json!(pane.command);
	value["progress"] = pane.progress.as_ref().map_or(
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

/// A surface node's `role` prop (`omp.tool.edit`, …), empty without one.
pub fn role(node: &Node) -> &str {
	node
		.props()
		.get("role")
		.and_then(Json::as_str)
		.unwrap_or("")
}

/// The first shown node at or below `node` (depth first) that passes `test`.
pub fn find<'a>(
	doc: &'a Document,
	node: &'a Node,
	test: &impl Fn(&Node) -> bool,
) -> Option<&'a Node> {
	if node.props().get("hidden").and_then(Json::as_bool) == Some(true) {
		return None;
	}
	if test(node) {
		return Some(node);
	}
	doc.children(node).find_map(|child| find(doc, child, test))
}

/// The `omp.session` chat surface of agent `pane`, live or ended.
pub fn chat(pane: &Pane) -> Option<&Surface> {
	pane
		.term
		.as_ref()
		.or(pane.ended.as_ref())?
		.screen()
		.surfaces()
		.iter()
		.rev()
		.find(|surface| surface.role() == Some("omp.session"))
}

/// Plain message content, excluding UI chrome, thinking and tool output.
fn text(doc: &Document, node: &Node, out: &mut String) {
	let r = role(node);
	if r == "omp.thinking"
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

/// The plain text of `node`'s subtree, without UI chrome, thinking and tool
/// output.
pub fn content(doc: &Document, node: &Node) -> String {
	let mut value = String::new();
	text(doc, node, &mut value);
	value.trim_end().to_owned()
}

fn messages(doc: &Document, node: &Node, out: &mut Vec<Json>, skip: &mut usize) {
	let r = role(node);
	if r == "omp.user" || r == "omp.assistant" {
		if *skip > 0 {
			*skip -= 1;
		} else {
			out.push(json!({ "role": r.trim_start_matches("omp."),
				"text": content(doc, node), "tools": [] }));
		}
		fn tools(doc: &Document, node: &Node, out: &mut Vec<Json>, skip: &mut usize) {
			if node.kind() == Kind::Tool {
				messages(doc, node, out, skip);
			} else {
				for child in doc.children(node) {
					tools(doc, child, out, skip);
				}
			}
		}
		for child in doc.children(node) {
			tools(doc, child, out, skip);
		}
		return;
	}
	if node.kind() == Kind::Tool {
		if let Some(message) = out
			.last_mut()
			.filter(|message| message["role"] == "assistant")
		{
			let mut tool = Json::Object(node.props().clone());
			let mut body = String::new();
			for child in doc.children(node) {
				text(doc, child, &mut body);
			}
			tool["text"] = body.trim_end().into();
			message["tools"]
				.as_array_mut()
				.expect("message tools array")
				.push(tool);
		}
		return;
	}
	for child in doc.children(node) {
		messages(doc, child, out, skip);
	}
}

fn transcript(pane: &Pane, last: usize) -> Vec<Json> {
	let Some(surface) = chat(pane) else {
		return Vec::new();
	};
	let doc = surface.doc();
	let mut out = Vec::new();
	fn count(doc: &Document, node: &Node) -> usize {
		if matches!(role(node), "omp.user" | "omp.assistant") {
			1
		} else if node.kind() == Kind::Tool {
			0
		} else {
			doc.children(node).map(|child| count(doc, child)).sum()
		}
	}
	if last != 0
		&& let Some(main) = doc.get("main")
	{
		let mut skip = count(doc, main).saturating_sub(last);
		messages(doc, main, &mut out, &mut skip);
	}
	out
}

fn last_reply(pane: &Pane) -> Option<&Node> {
	let doc = chat(pane)?.doc();
	fn last<'a>(doc: &'a Document, node: &'a Node) -> Option<&'a Node> {
		for child in node.children().iter().rev().filter_map(|id| doc.get(id)) {
			if let Some(reply) = last(doc, child) {
				return Some(reply);
			}
		}
		(role(node) == "omp.assistant").then_some(node)
	}
	last(doc, doc.get("main")?)
}

fn last_message(pane: &Pane) -> Option<String> {
	let reply = last_reply(pane)?;
	let value = content(chat(pane)?.doc(), reply);
	(!value.is_empty()).then_some(value)
}

/// Whether the agent's program is gone: [`state`]'s `exited`, without its
/// walk of the chat for open prompts.
const fn exited(pane: &Pane) -> bool {
	pane.exited.is_some() || pane.error.is_some() || pane.ended.is_some()
}

fn state(pane: &Pane) -> &'static str {
	if exited(pane) {
		return "exited";
	}
	if pane.agent_error.is_some()
		|| pane.state() == Some(State::Blocked)
		|| chat(pane).is_some_and(|surface| {
			let doc = surface.doc();
			find(doc, doc.root(), &|node| {
				role(node).starts_with("omp.overlay.ask")
					|| role(node).starts_with("omp.overlay.permission")
			})
			.is_some()
		}) {
		return "waiting_input";
	}
	if pane.agent_prompt.is_some()
		|| pane.agent_pending
		|| pane.working()
		|| (!pane.reports
			&& chat(pane).is_none()
			&& pane.command.as_deref().is_some_and(|command| {
				crate::program::Program::of_line(command) != crate::program::Program::Omp
			})
			&& pane.busy())
	{
		"working"
	} else {
		"idle"
	}
}

/// The model agent `pane`'s chat shows (its composer's or status bar's
/// model chip), as it reads there.
pub fn model(pane: &Pane) -> Option<String> {
	let doc = chat(pane)?.doc();
	find(doc, doc.root(), &|node| {
		role(node) == "omp.composer.model" || role(node) == "omp.status.model"
	})
	.map(|node| content(doc, node))
}

fn resolve(app: &Tern, spec: Value) -> mlua::Result<u64> {
	let id = match spec {
		Value::Integer(id) if id >= 0 => Some(app_id(id)),
		Value::Number(id)
			if id.is_finite() && id >= 0.0 && id.fract() == 0.0 && id <= (1u64 << 53) as f64 =>
		{
			Some(app_id(id as i64))
		},
		Value::String(spec) => app.session.resolve(&spec.to_str()?),
		_ => return Err(mlua::Error::runtime("agent must be a pane id or resolve spec")),
	}
	.ok_or_else(|| mlua::Error::runtime("agent not found"))?;
	if app
		.session
		.pane(id)
		.is_none_or(|pane| crate::view::read::kind(pane) != "agent")
	{
		return Err(mlua::Error::runtime("pane runs no agent"));
	}
	Ok(id)
}

/// An atomic native submission or a PTY fallback once the program is ready.
enum Delivery {
	Native(Json),
	Pty,
}

/// Whether the program can accept this prompt, not merely edit its composer.
fn ready(pane: &Pane, prompt: &str) -> Result<Option<Delivery>, String> {
	let Some(term) = pane.term.as_ref().filter(|_| pane.alive()) else {
		return Ok(None);
	};
	let surfaces = term.screen().surfaces();
	let omp = surfaces.app() == Some("omp")
		|| pane.command.as_deref().is_some_and(|command| {
			crate::program::Program::of_line(command) == crate::program::Program::Omp
		});
	if let Some(surface) = surfaces.live() {
		if surface.state() != stencil_term::SurfaceState::Live {
			return Ok(None);
		}
		let omp = omp || surface.role() == Some("omp.session");
		if omp && !surfaces.features().send {
			return Err(String::from(
				"native omp does not support prompt send; update omp to a version advertising the TSP \
				 send feature",
			));
		}
		let doc = surface.doc();
		let target_ready = |node: &Node| {
			matches!(node.kind(), Kind::Editor | Kind::Input)
				&& node.props().get("readonly").and_then(Json::as_bool) != Some(true)
				&& node.props().get("disabled").and_then(Json::as_bool) != Some(true)
				&& (!surfaces.features().send
					|| node.props().get("sendable").and_then(Json::as_bool) == Some(true))
		};
		let target = if omp {
			find(doc, doc.root(), &|node| {
				if !target_ready(node) || doc.focus() != Some(node.id()) {
					return false;
				}
				let mut ancestor = Some(node);
				while let Some(node) = ancestor {
					if role(node) == "omp.editor" || role(node).starts_with("omp.composer") {
						return true;
					}
					ancestor = node.parent().and_then(|id| doc.get(id));
				}
				false
			})
		} else {
			find(doc, doc.root(), &target_ready)
		};
		return Ok(target.map(|node| {
			if surfaces.features().send {
				Delivery::Native(json!({ "ev": "send", "sf": surface.id(),
					"id": node.id(), "text": prompt }))
			} else {
				Delivery::Pty
			}
		}));
	}
	Ok((!omp && pane.at_prompt()).then_some(Delivery::Pty))
}

/// Delivers window-owned prompts once, independently of their launching VM.
pub fn poll(session: &mut Session) -> bool {
	let mut changed = false;
	for pane in &mut session.panes {
		if exited(pane) {
			changed |= pane.agent_prompt.is_some()
				|| pane.agent_pending
				|| pane.agent_error.is_some()
				|| pane.carly_turn;
			pane.agent_prompt = None;
			pane.agent_pending = false;
			pane.agent_error = None;
			pane.carly_turn = false;
			continue;
		}
		let Some(prompt) = pane
			.agent_prompt
			.as_deref()
			.filter(|_| pane.agent_error.is_none())
		else {
			continue;
		};
		match ready(pane, prompt) {
			Ok(Some(delivery)) => {
				let prompt = pane.agent_prompt.take().expect("queued prompt");
				type_prompt(pane, &prompt, delivery);
				changed = true;
			},
			Err(error) => {
				pane.agent_error = Some(error);
				pane.agent_pending = false;
				pane.carly_turn = false;
				changed = true;
			},
			Ok(None) => {},
		}
	}
	changed
}

/// Queues or submits exactly once; concurrent pending prompts never overwrite.
fn submit(app: &mut Tern, id: u64, prompt: &str) -> Result<(), String> {
	if prompt.trim().is_empty() {
		return Err(String::from("agent prompt must not be blank"));
	}
	let pane = app.session.pane_mut(id).ok_or("agent is gone")?;
	if exited(pane) {
		return Err(String::from("agent has exited"));
	}
	if let Some(error) = &pane.agent_error {
		return Err(error.clone());
	}
	if pane.agent_prompt.is_some() || pane.agent_pending {
		return Err(String::from("agent already has a pending prompt"));
	}
	if let Some(delivery) = ready(pane, prompt)? {
		type_prompt(pane, prompt, delivery);
	} else {
		pane.agent_prompt = Some(prompt.to_owned());
		pane.agent_pending = true;
	}
	Ok(())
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
	pane.agent_pending = true;
}

impl UserData for AgentsCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("list", |lua, cx, ()| {
			let app = borrow(&cx.app)?;
			let list = lua.create_table()?;
			for pane in agents(&app.session, AgentScope { all_sessions: true }) {
				let model = model(pane);
				let mut value = pane_info(&app, pane);
				value["pane"] = lua_id(pane.id).into();
				if let Some(id) = value["tab"].as_u64() {
					value["tab"] = lua_id(id).into();
				}
				if let Some(id) = value["session"].as_u64() {
					value["session"] = lua_id(id).into();
				}
				value["command"] = json!(pane.command);
				value["model"] = json!(model);
				value["state"] = state(pane).into();
				value["delivery_error"] = json!(pane.agent_error);
				value["last_message"] = json!(last_message(pane));
				list.push(wire::from_json(lua, &value)?)?;
			}
			Ok(list)
		});
		methods.add_method("transcript", |lua, cx, (spec, opts): (Value, Option<Table>)| {
			let last = opts
				.map(|opts| opts.get::<Option<usize>>("last"))
				.transpose()?
				.flatten()
				.unwrap_or(50)
				.min(1000);
			let app = borrow(&cx.app)?;
			let id = resolve(&app, spec)?;
			wire::from_json(
				lua,
				&json!(transcript(app.session.pane(id).expect("resolved agent"), last)),
			)
		});
		methods.add_method("ask", |_, cx, (spec, text): (Value, String)| {
			let mut app = borrow(&cx.app)?;
			let id = resolve(&app, spec)?;
			submit(&mut app, id, &text).map_err(mlua::Error::runtime)?;
			if cx.caller.is_carly() {
				app.session.pane_mut(id).expect("resolved agent").carly_turn = true;
			}
			Ok(())
		});
		methods.add_method("interrupt", |_, cx, spec: Value| {
			let mut app = borrow(&cx.app)?;
			let id = resolve(&app, spec)?;
			let term = app
				.session
				.pane_mut(id)
				.filter(|pane| pane.alive())
				.and_then(|pane| pane.term.as_mut())
				.ok_or_else(|| mlua::Error::runtime("agent runs no program"))?;
			term.write(b"\x03");
			Ok(())
		});
		methods.add_method("stop", |_, cx, spec: Value| {
			let mut app = borrow(&cx.app)?;
			let id = resolve(&app, spec)?;
			app.session.close_pane(id);
			Ok(())
		});
		start_method(methods);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		wait_method(methods);
	}
}

fn start_method<'a, M: UserDataMethods<AgentsCx<'a>>>(methods: &mut M) {
	methods.add_method("start", |_, cx, opts: Table| {
		let prompt: String = opts.get("prompt")?;
		let cwd: String = opts.get("cwd")?;
		let command: Option<String> = opts.get("command")?;
		let how: Option<String> = opts.get("how")?;
		let placement = how
			.as_deref()
			.map(|how| match how {
				"split" | "beside" => Ok(AgentPlacement::Split),
				"tab" | "new_tab" => Ok(AgentPlacement::NewTab),
				"replace_if_alone" => Ok(AgentPlacement::ReplaceIfAlone),
				_ => Err(mlua::Error::runtime("how must be split, tab or replace_if_alone")),
			})
			.transpose()?;
		let mut app = borrow(&cx.app)?;
		let command = command.unwrap_or_else(|| app.session.settings.agent_command.clone());
		if command.trim().is_empty() || cwd.is_empty() || prompt.trim().is_empty() {
			return Err(mlua::Error::runtime("agent command, cwd and prompt must not be blank"));
		}
		let cwd = super::layout::launch_dir(
			app.session.current_host(),
			Some(Path::new(&cwd)),
			Path::new(""),
		);
		let id = app.session.new_agent(cwd, command, placement);
		let pane = app.session.pane_mut(id).expect("new agent");
		pane.agent_prompt = Some(prompt);
		pane.agent_pending = true;
		pane.carly_turn = cx.caller.is_carly();
		poll(&mut app.session);
		Ok(lua_id(id))
	});
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn wait_method<'a, M: UserDataMethods<AgentsCx<'a>>>(methods: &mut M) {
	methods.add_method("wait", |lua, cx, (spec, opts): (Value, Option<Table>)| {
		let timeout = opts
			.map(|opts| opts.get::<Option<u64>>("timeout"))
			.transpose()?
			.flatten()
			.unwrap_or(30_000);
		let mut app = borrow(&cx.app)?;
		let id = resolve(&app, spec)?;
		wait_idle(lua, &mut app, id, timeout)
	});
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn wait_idle(
	lua: &mlua::Lua,
	app: &mut Tern,
	id: u64,
	timeout: u64,
) -> mlua::Result<mlua::AnyUserData> {
	let deadline = Instant::now()
		.checked_add(Duration::from_millis(timeout))
		.ok_or_else(|| mlua::Error::runtime("timeout is too large"))?;
	let awaiting_submission = app
		.session
		.pane(id)
		.is_some_and(|pane| pane.agent_pending || pane.agent_prompt.is_some());
	let previous_reply = if awaiting_submission {
		app.session
			.pane(id)
			.and_then(last_reply)
			.map(|reply| reply.id().to_owned())
	} else {
		None
	};
	crate::plugins::pending::hold(
		lua,
		app,
		"agent_wait",
		Some(deadline),
		Box::new(move |app, _| {
			let Some(pane) = app.session.pane(id) else {
				return Some(Err(String::from("agent is gone")));
			};
			if let Some(error) = &pane.agent_error {
				return Some(Err(error.clone()));
			}
			match state(pane) {
				"idle" => {
					let message = last_message(pane);
					if awaiting_submission
						&& (chat(pane).is_some()
							|| pane.command.as_deref().is_some_and(|command| {
								crate::program::Program::of_line(command) == crate::program::Program::Omp
							}))
						&& (last_reply(pane).map(Node::id) == previous_reply.as_deref()
							|| message.is_none())
					{
						return None;
					}
					Some(Ok(json!(message)))
				},
				"exited" => Some(Err(String::from("agent exited before becoming idle"))),
				_ => None,
			}
		}),
	)
}

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios"))))]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::settings::Settings;

	#[test]
	fn agents_scope_never_includes_shells() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let first = app
			.session
			.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		let current = AgentScope { all_sessions: false };
		let every = AgentScope { all_sessions: true };
		assert_eq!(inspect(&app, &Caps::default(), current)["rows"][0]["pane"], first);
		assert_eq!(inspect(&app, &Caps::default(), current)["total"], 1);
		app.session.new_space(None);
		let second = app
			.session
			.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		let here = inspect(&app, &Caps::default(), current);
		assert_eq!(here["total"], 1);
		assert_eq!(here["rows"][0]["pane"], second);
		let all = inspect(&app, &Caps::default(), every);
		assert_eq!(all["total"], 2);
		assert_eq!(all["rows"][0]["pane"], first);
		assert_eq!(all["rows"][1]["pane"], second);
		let caps = Caps { rows: 1, from: Some(2), ..Caps::default() };
		assert_eq!(inspect(&app, &caps, every)["rows"][0]["pane"], second);
	}

	/// A test program recording prompt input without a live process.
	struct Input(std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);

	impl stencil_term::Link for Input {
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
	}

	fn fixture(session: &mut Session, id: u64) -> std::sync::Arc<parking_lot::Mutex<Vec<u8>>> {
		fixture_features(session, id, &["edit", "undo", "send"], true)
	}

	fn fixture_features(
		session: &mut Session,
		id: u64,
		features: &[&str],
		sendable: bool,
	) -> std::sync::Arc<parking_lot::Mutex<Vec<u8>>> {
		let input = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
		let mut screen = stencil_term::Screen::with_config(160, 48, stencil_term::Config {
			surfaces: true,
			..stencil_term::Config::default()
		});
		screen.feed(
			format!(
				"\x1b_tsp;q;{}\x1b\\",
				json!({"q": "hello", "v": [1], "app": "omp", "features": features})
			)
			.as_bytes(),
		);
		for line in include_str!("../../../goldens/fixtures/omp-chat.jsonl").lines() {
			let mut value: Json = serde_json::from_str(line).expect("fixture JSON");
			if !sendable && value["verb"] == "f" && value["body"]["s"] == 1 {
				value["body"]["ops"]
					.as_array_mut()
					.expect("ops")
					.push(json!(["set", "k.line/input", {"sendable": false}]));
			}
			let verb = value["verb"].as_str().expect("verb");
			if value["dir"] == "out" && matches!(verb, "o" | "f") {
				screen.feed(format!("\x1b_tsp;{verb};{}\x1b\\", value["body"]).as_bytes());
			}
		}
		let inbox = stencil_term::Inbox::new();
		session.pane_mut(id).expect("agent").term = Some(stencil_term::Terminal::remote(
			screen,
			Box::new(Input(std::sync::Arc::clone(&input))),
			&inbox,
		));
		session
			.pane_mut(id)
			.expect("agent")
			.term
			.as_mut()
			.expect("term")
			.respond(|_| {});
		input.lock().clear();
		input
	}

	#[test]
	fn agents_transcript_reads_messages_not_chrome_or_thinking() {
		let mut session = Session::new(Settings::default(), PathBuf::from("/tmp"), true);
		let id = session.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		fixture(&mut session, id);
		let pane = session.pane(id).expect("agent");
		let messages = transcript(pane, 100);
		assert_eq!(messages.len(), 4);
		assert_eq!(messages[0]["role"], "user");
		assert_eq!(messages[1]["role"], "assistant");
		assert_eq!(messages[1]["text"], "");
		assert_eq!(messages[1]["tools"].as_array().expect("tools").len(), 3);
		assert_eq!(messages[1]["tools"][0]["name"], "web_search");
		assert!(
			last_message(pane)
				.expect("answer")
				.starts_with("Pick based on")
		);
		assert_eq!(transcript(pane, 1).len(), 1);
		assert!(transcript(pane, 0).is_empty());
		assert!(!messages[0]["text"].as_str().expect("user").contains("Copy"));
	}

	fn event(prompt: &str) -> Vec<u8> {
		format!(
			"\x1b_tsp;e;{}\x1b\\",
			json!({
				"ev": "send", "sf": "s:1", "id": "k.line/input", "text": prompt
			})
		)
		.into_bytes()
	}

	fn feed(session: &mut Session, id: u64, bytes: &[u8]) {
		session
			.pane_mut(id)
			.expect("agent")
			.term
			.as_mut()
			.expect("term")
			.screen_mut()
			.feed(bytes);
	}

	fn editability(session: &mut Session, id: u64, seq: u64, readonly: bool) {
		feed(
			session,
			id,
			format!(
				"\x1b_tsp;f;{}\x1b\\",
				json!({
					"sf": "s:1", "s": seq, "ops": [["set", "k.line/input", {"readonly": readonly}]]
				})
			)
			.as_bytes(),
		);
	}

	fn sendability(session: &mut Session, id: u64, seq: u64, sendable: bool) {
		feed(
			session,
			id,
			format!(
				"\x1b_tsp;f;{}\x1b\\",
				json!({
					"sf": "s:1", "s": seq, "ops": [["set", "k.line/input", {"sendable": sendable}]]
				})
			)
			.as_bytes(),
		);
	}

	#[test]
	fn agents_start_owns_prompt_and_submits_once_when_ready() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let lua = mlua::Lua::new();
		super::super::scoped(&lua, &mut app, &super::super::Caller::Plugin("test".into()), |cx| {
			lua.globals().set("cx", cx)?;
			lua.load(
				"
				agent = cx.agents:start({prompt='first\\nsecond', cwd='/tmp', how='tab'})
				assert(#cx.agents:list() == 1)
				assert(not pcall(function() cx.agents:ask(agent, 'too early') end))
				assert(not pcall(function() cx.agents:ask('missing', 'no') end))
			",
			)
			.exec()
		})
		.expect("start");
		drop(lua);
		let id = app.session.focus_id().expect("agent");
		assert_eq!(
			app.session.pane(id).expect("agent").agent_prompt.as_deref(),
			Some("first\nsecond")
		);
		assert!(!poll(&mut app.session));
		let input = fixture_features(&mut app.session, id, &["edit", "undo", "send"], false);
		assert!(!poll(&mut app.session));
		assert!(!poll(&mut app.session));
		assert!(input.lock().is_empty());
		let pane = app.session.pane(id).expect("agent");
		let doc = chat(pane).expect("chat").doc();
		let editor = doc.get("k.line/input").expect("composer");
		assert_eq!(doc.focus(), Some(editor.id()));
		assert_ne!(editor.props().get("readonly").and_then(Json::as_bool), Some(true));
		assert_ne!(editor.props().get("disabled").and_then(Json::as_bool), Some(true));
		assert_eq!(editor.props().get("sendable").and_then(Json::as_bool), Some(false));
		assert_eq!(pane.agent_prompt.as_deref(), Some("first\nsecond"));
		assert!(pane.agent_pending && pane.agent_error.is_none());
		sendability(&mut app.session, id, 100, true);
		assert!(poll(&mut app.session));
		assert_eq!(*input.lock(), event("first\nsecond"));
		assert!(!poll(&mut app.session));
		assert_eq!(*input.lock(), event("first\nsecond"));
		assert!(app.session.pane(id).expect("agent").agent_prompt.is_none());
		assert_eq!(state(app.session.pane(id).expect("agent")), "working");
		assert!(
			submit(&mut app, id, "too soon")
				.expect_err("pending")
				.contains("pending")
		);
		feed(&mut app.session, id, b"\x1b]9;4;0\x07");
		app.session.poll();
		assert!(app.session.pane(id).expect("agent").agent_pending, "idle report is not acceptance");
		feed(&mut app.session, id, b"\x1b]9;4;3\x07\x1b]9;4;0\x07");
		app.session.poll();
		assert!(!app.session.pane(id).expect("agent").agent_pending);
		assert_eq!(state(app.session.pane(id).expect("agent")), "idle");
	}

	#[test]
	fn agents_ask_queues_until_composer_is_editable_and_survives_vm_reset() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let id = app
			.session
			.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		let input = fixture(&mut app.session, id);
		editability(&mut app.session, id, 100, true);
		let lua = mlua::Lua::new();
		super::super::scoped(&lua, &mut app, &super::super::Caller::Plugin("test".into()), |cx| {
			lua.globals().set("cx", cx)?;
			lua.globals().set("agent", lua_id(id))?;
			lua.load(
				"
				cx.agents:ask(agent, 'ask first\\nask second')
				assert(not pcall(function() cx.agents:ask(agent, 'overwrite') end))
			",
			)
			.exec()
		})
		.expect("queued ask");
		drop(lua);
		assert!(!poll(&mut app.session));
		assert!(input.lock().is_empty());
		assert_eq!(
			app.session.pane(id).expect("agent").agent_prompt.as_deref(),
			Some("ask first\nask second")
		);
		feed(&mut app.session, id, b"\x1b]9;4;3\x07\x1b]9;4;0\x07");
		app.session.poll();
		assert!(app.session.pane(id).expect("agent").agent_pending);
		editability(&mut app.session, id, 101, false);
		assert!(poll(&mut app.session));
		assert_eq!(*input.lock(), event("ask first\nask second"));
		assert!(!poll(&mut app.session));
		assert_eq!(*input.lock(), event("ask first\nask second"));
		assert!(app.session.pane(id).expect("agent").agent_pending);
		assert_eq!(state(app.session.pane(id).expect("agent")), "working");
	}

	#[test]
	fn agents_ask_keeps_editable_focused_prompt_until_sendable_after_vm_reset() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let id = app
			.session
			.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		let input = fixture_features(&mut app.session, id, &["edit", "undo", "send"], false);
		let lua = mlua::Lua::new();
		super::super::scoped(&lua, &mut app, &super::super::Caller::Plugin("test".into()), |cx| {
			lua.globals().set("cx", cx)?;
			lua.globals().set("agent", lua_id(id))?;
			lua.load(
				"
				cx.agents:ask(agent, '  ask first\\nask second  ')
				assert(not pcall(function() cx.agents:ask(agent, 'overwrite') end))
			",
			)
			.exec()
		})
		.expect("queued ask");
		drop(lua);
		assert!(!poll(&mut app.session));
		assert!(!poll(&mut app.session));
		assert!(input.lock().is_empty());
		let pane = app.session.pane(id).expect("agent");
		assert_eq!(pane.agent_prompt.as_deref(), Some("  ask first\nask second  "));
		assert!(pane.agent_pending && pane.agent_error.is_none());
		sendability(&mut app.session, id, 100, true);
		assert!(poll(&mut app.session));
		assert_eq!(*input.lock(), event("  ask first\nask second  "));
		assert!(!poll(&mut app.session));
		assert_eq!(*input.lock(), event("  ask first\nask second  "));
		let pane = app.session.pane(id).expect("agent");
		assert!(pane.agent_prompt.is_none() && pane.agent_pending && pane.agent_error.is_none());
		assert_eq!(state(pane), "working");
	}

	#[test]
	fn agents_unsupported_native_send_reports_update_without_typing_or_losing_prompt() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let id = app
			.session
			.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		let input = fixture_features(&mut app.session, id, &["edit", "undo"], true);
		assert!(
			submit(&mut app, id, "ask\nprompt")
				.expect_err("unsupported")
				.contains("update omp")
		);
		let pane = app.session.pane_mut(id).expect("agent");
		pane.agent_prompt = Some(String::from("start\nprompt"));
		pane.agent_pending = true;
		assert!(poll(&mut app.session));
		let pane = app.session.pane(id).expect("agent");
		assert!(
			pane
				.agent_error
				.as_deref()
				.expect("delivery error")
				.contains("update omp")
		);
		assert_eq!(pane.agent_prompt.as_deref(), Some("start\nprompt"));
		assert_eq!(state(pane), "waiting_input");
		assert!(!poll(&mut app.session));
		assert!(input.lock().is_empty());
		app.session.pane_mut(id).expect("agent").exited = Some(1);
		assert!(poll(&mut app.session));
		let pane = app.session.pane(id).expect("agent");
		assert!(pane.agent_prompt.is_none() && pane.agent_error.is_none() && !pane.agent_pending);
	}

	#[test]
	fn agents_non_omp_keeps_prompt_driven_pty_fallback() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let id = app
			.session
			.new_agent(PathBuf::from("/tmp"), String::from("other-agent"), None);
		let input = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
		let mut screen = stencil_term::Screen::new(80, 24);
		screen.feed(b"\x1b]133;A\x07> \x1b]133;B\x07");
		let inbox = stencil_term::Inbox::new();
		app.session.pane_mut(id).expect("agent").term = Some(stencil_term::Terminal::remote(
			screen,
			Box::new(Input(std::sync::Arc::clone(&input))),
			&inbox,
		));
		submit(&mut app, id, "generic\nprompt").expect("PTY prompt");
		assert_eq!(&*input.lock(), b"generic\nprompt\r");
		assert!(app.session.pane(id).expect("agent").agent_pending);
	}

	#[test]
	fn agents_start_expands_home_relative_cwd_on_the_launch_host() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let home = crate::session::home_dir();
		let lua = mlua::Lua::new();
		super::super::scoped(&lua, &mut app, &super::super::Caller::Plugin("test".into()), |cx| {
			lua.globals().set("cx", cx)?;
			lua.load(
				"
				home_agent = cx.agents:start({prompt='home', cwd='~', how='tab'})
				child_agent = cx.agents:start({prompt='child', cwd='~/work/project', how='tab'})
			",
			)
			.exec()
		})
		.expect("home launches");
		let home_id: i64 = lua.globals().get("home_agent").expect("home id");
		let child_id: i64 = lua.globals().get("child_agent").expect("child id");
		assert_eq!(app.session.pane(app_id(home_id)).expect("home").cwd, home);
		assert_eq!(app.session.pane(app_id(child_id)).expect("child").cwd, home.join("work/project"));
		let remote: hosts::HostId = 1;
		assert_eq!(
			super::super::layout::launch_dir(remote, Some(Path::new("~/work")), Path::new("")),
			Session::shell_home(remote).join("work")
		);
	}

	#[test]
	fn agents_wait_observes_status_input_timeout_and_exit() {
		use stencil_plugins::vm::{Awaitable, Context, Owner, Profile, Setup, Vm};

		struct Dir(PathBuf);
		impl Drop for Dir {
			fn drop(&mut self) {
				let _ = std::fs::remove_dir_all(&self.0);
			}
		}
		let unique = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.expect("clock")
			.as_nanos();
		let dir =
			Dir(std::env::temp_dir().join(format!("tern-agents-{}-{unique}", std::process::id())));
		std::fs::create_dir_all(&dir.0).expect("VM dir");
		let vm = Vm::new(Setup {
			context: Context::Window,
			owner:   Owner { id: "test".into(), name: "Test".into(), dir: dir.0.clone() },
			data:    dir.0.join("data"),
			wake:    std::sync::Arc::new(|| {}),
			profile: Profile::Plugin,
		})
		.expect("VM");
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let pane = app
			.session
			.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		fixture(&mut app.session, pane);
		app.session.pane_mut(pane).expect("agent").agent_pending = true;
		let data = wait_idle(vm.lua(), &mut app, pane, 30_000).expect("wait");
		let id = data.borrow::<Awaitable>().expect("awaitable").id;
		assert!(vm.outcome(id).is_none(), "submitted input is not idle");
		app.session.pane_mut(pane).expect("agent").agent_pending = false;
		feed(&mut app.session, pane, b"\x1b]7501;state=blocked:kind=question\x07");
		crate::plugins::pending::poll(&mut app);
		assert!(vm.outcome(id).is_none(), "waiting for user input is not idle");
		feed(&mut app.session, pane, b"\x1b]7501;state=idle\x07");
		crate::plugins::pending::poll(&mut app);
		assert!(vm.outcome(id).is_none(), "an old reply is not the answer");
		let surface = app
			.session
			.pane(pane)
			.unwrap()
			.term
			.as_ref()
			.unwrap()
			.screen()
			.surfaces()
			.live()
			.unwrap();
		let frame = json!({
			"sf": surface.id(), "s": surface.seq() + 1,
			"ops": [["add", "new-reply", "main", null, {
				"id": "new-reply", "k": "card", "p": {"role": "omp.assistant"},
				"c": [{"id": "new-reply.text", "k": "md", "p": {"text": "new reply"}}]
			}]]
		});
		feed(&mut app.session, pane, format!("\x1b_tsp;f;{frame}\x1b\\").as_bytes());
		crate::plugins::pending::poll(&mut app);
		let Value::String(answer) = vm.outcome(id).expect("settled").expect("idle") else {
			panic!("assistant message")
		};
		assert_eq!(&*answer.to_str().expect("text"), "new reply");

		app.session.pane_mut(pane).expect("agent").agent_error = Some(String::from("update omp"));
		let data = wait_idle(vm.lua(), &mut app, pane, 30_000).expect("delivery wait");
		let id = data.borrow::<Awaitable>().expect("awaitable").id;
		assert!(matches!(vm.outcome(id), Some(Err(error)) if error == "update omp"));
		app.session.pane_mut(pane).expect("agent").agent_error = None;
		app.session.pane_mut(pane).expect("agent").agent_pending = true;
		let data = wait_idle(vm.lua(), &mut app, pane, 0).expect("wait");
		let id = data.borrow::<Awaitable>().expect("awaitable").id;
		assert!(matches!(vm.outcome(id), Some(Err(error)) if error == "agent_wait timed out"));
		app.session.pane_mut(pane).expect("agent").exited = Some(1);
		let data = wait_idle(vm.lua(), &mut app, pane, 30_000).expect("wait");
		let id = data.borrow::<Awaitable>().expect("awaitable").id;
		assert!(matches!(vm.outcome(id), Some(Err(error)) if error.contains("exited")));
		app.session.close_pane(pane);
		let data = wait_idle(vm.lua(), &mut app, pane, 30_000).expect("wait");
		let id = data.borrow::<Awaitable>().expect("awaitable").id;
		assert!(matches!(vm.outcome(id), Some(Err(error)) if error == "agent is gone"));
	}

	#[test]
	fn agents_status_distinguishes_waiting_work_and_exit() {
		let mut session = Session::new(Settings::default(), PathBuf::from("/tmp"), true);
		let id = session.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		fixture(&mut session, id);
		let said = |session: &mut Session, report: &[u8]| {
			feed(session, id, report);
			state(session.pane(id).expect("agent"))
		};
		assert_eq!(said(&mut session, b""), "idle");
		session.pane_mut(id).expect("agent").agent_pending = true;
		assert_eq!(said(&mut session, b""), "working");
		session.pane_mut(id).expect("agent").agent_pending = false;
		assert_eq!(said(&mut session, b"\x1b]7501;state=working:app=omp\x07"), "working");
		assert_eq!(said(&mut session, b"\x1b]7501;state=blocked:app=omp\x07"), "waiting_input");
		assert_eq!(said(&mut session, b"\x1b]7501;state=done:app=omp\x07"), "idle");
		// Without reports of its own, paused progress stands in for waiting.
		assert_eq!(said(&mut session, b"\x1bc\x1b]9;4;4\x07"), "waiting_input");
		session.pane_mut(id).expect("agent").exited = Some(0);
		assert_eq!(said(&mut session, b""), "exited");
	}

	#[test]
	fn agents_glow_only_while_working_on_carly_prompts() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let id = app
			.session
			.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		fixture(&mut app.session, id);
		let ask = |app: &mut Tern, caller: Caller| {
			let lua = mlua::Lua::new();
			super::super::scoped(&lua, app, &caller, |cx| {
				lua.globals().set("cx", cx)?;
				lua.globals().set("agent", lua_id(id))?;
				lua.load("cx.agents:ask(agent, 'go')").exec()
			})
			.expect("ask");
		};
		let report = |app: &mut Tern, progress: &[u8]| {
			feed(&mut app.session, id, progress);
			app.session.poll();
			app.session.pane(id).expect("agent").carly_working()
		};
		ask(&mut app, Caller::Plugin("test".into()));
		assert!(!report(&mut app, b"\x1b]9;4;3\x07"), "a plugin's prompt stays plain");
		assert!(!report(&mut app, b"\x1b]9;4;0\x07"));
		ask(&mut app, Caller::Carly { origin: stencil_carly::Origin::User, turn: 1 });
		assert!(!report(&mut app, b"\x1b]9;4;0\x07"), "an idle report before acceptance");
		assert!(report(&mut app, b"\x1b]9;4;3\x07"), "Carly's prompt glows while it works");
		assert!(!report(&mut app, b"\x1b]9;4;0\x07"));
		assert!(!report(&mut app, b"\x1b]9;4;3\x07"), "the user's next turn stays plain");
	}

	#[test]
	fn agents_take_in_omp_typed_into_a_shell_block_and_its_carly_prompts_glow() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.session.new_block(crate::settings::BlockKind::Shell);
		let id = app.session.focus_id().expect("shell");
		let shell = app.session.pane_mut(id).expect("shell");
		assert!(shell.command.is_none());
		// A title outlives the program that set it: it names no agent.
		shell.title = String::from("omp");
		shell.carly_prompted();
		assert!(!shell.carly_turn, "typing into a shell is no agent's turn");
		assert_eq!(crate::view::read::kind(shell), "terminal");
		// omp started at the prompt says hello over the surface protocol.
		fixture(&mut app.session, id);
		assert_eq!(crate::view::read::kind(app.session.pane(id).expect("omp")), "agent");
		let listed = inspect(&app, &Caps::default(), AgentScope { all_sessions: true });
		assert!(
			listed["rows"]
				.as_array()
				.expect("rows")
				.iter()
				.any(|row| row["pane"] == id)
		);
		let lua = mlua::Lua::new();
		let carly = Caller::Carly { origin: stencil_carly::Origin::User, turn: 1 };
		super::super::scoped(&lua, &mut app, &carly, |cx| {
			lua.globals().set("cx", cx)?;
			lua.globals().set("agent", lua_id(id))?;
			lua.load("cx.agents:ask(agent, 'go')").exec()
		})
		.expect("Carly asks the shell's omp");
		feed(&mut app.session, id, b"\x1b]9;4;3\x07");
		app.session.poll();
		assert!(app.session.pane(id).expect("omp").carly_working(), "it glows while it works");
		feed(&mut app.session, id, b"\x1b]9;4;0\x07");
		app.session.poll();
		// Carly typing her next prompt (`send_input`, `cx:run`) is her turn too.
		app.session.pane_mut(id).expect("omp").carly_prompted();
		feed(&mut app.session, id, b"\x1b]9;4;3\x07");
		app.session.poll();
		assert!(app.session.pane(id).expect("omp").carly_working());
	}
}
