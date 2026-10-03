//! Agent blocks at conversation level, shared by Carly and window plugins.

use std::path::PathBuf;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use std::time::{Duration, Instant};

use mlua::{Table, UserData, UserDataMethods, Value};
use serde_json::{Value as Json, json};
use stencil_plugins::api::json as wire;
use stencil_term::{
	ProgressState,
	surface::{Document, Kind, Node, Surface},
};

use super::{Shared, app_id, borrow, lua_id};
use crate::{
	session::{Pane, Session, hosts},
	settings::AgentPlacement,
	view::{Tern, read::Caps},
};

/// A scoped conversation-level agent API.
pub(super) struct AgentsCx<'a> {
	/// The scoped window.
	pub(super) app: Shared<'a>,
}

/// Which sessions an agent inspection includes.
#[derive(Clone, Copy)]
pub(crate) struct AgentScope {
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
pub(crate) fn pane_info(app: &Tern, pane: &Pane) -> Json {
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
pub(crate) fn inspect(app: &Tern, caps: &Caps, scope: AgentScope) -> Json {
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

fn role(node: &Node) -> &str {
	node
		.props()
		.get("role")
		.and_then(Json::as_str)
		.unwrap_or("")
}

fn find<'a>(doc: &'a Document, node: &'a Node, test: &impl Fn(&Node) -> bool) -> Option<&'a Node> {
	if node.props().get("hidden").and_then(Json::as_bool) == Some(true) {
		return None;
	}
	if test(node) {
		return Some(node);
	}
	doc.children(node).find_map(|child| find(doc, child, test))
}

fn chat(pane: &Pane) -> Option<&Surface> {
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

fn content(doc: &Document, node: &Node) -> String {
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

fn last_message(pane: &Pane) -> Option<String> {
	let surface = chat(pane)?;
	let doc = surface.doc();
	fn last(doc: &Document, node: &Node) -> Option<String> {
		for child in node.children().iter().rev().filter_map(|id| doc.get(id)) {
			if let Some(value) = last(doc, child) {
				return Some(value);
			}
		}
		if role(node) == "omp.assistant" {
			let value = content(doc, node);
			return (!value.is_empty()).then_some(value);
		}
		None
	}
	last(doc, doc.get("main")?)
}

fn state(pane: &Pane) -> &'static str {
	if pane.exited.is_some() || pane.error.is_some() || pane.ended.is_some() {
		return "exited";
	}
	if pane
		.progress
		.is_some_and(|(state, _)| state == ProgressState::Paused)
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
		|| pane.progress.is_some()
		|| (!pane.reports
			&& chat(pane).is_none()
			&& pane.command.as_deref().is_some_and(|command| {
				crate::program::Program::of_line(command) != crate::program::Program::Omp
			}) && pane.busy())
	{
		"working"
	} else {
		"idle"
	}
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
		return Err(mlua::Error::runtime("pane is not an agent block"));
	}
	Ok(id)
}

/// Whether the program has shown its prompt, not merely opened a pty.
fn ready(pane: &Pane) -> bool {
	let Some(term) = pane.term.as_ref().filter(|_| pane.alive()) else {
		return false;
	};
	let screen = term.screen();
	if let Some(surface) = screen.surfaces().live() {
		let doc = surface.doc();
		return find(doc, doc.root(), &|node| {
			matches!(node.kind(), Kind::Editor | Kind::Input)
				&& node.props().get("readonly").and_then(Json::as_bool) != Some(true)
		})
		.is_some();
	}
	pane.at_prompt()
}

/// Submits window-owned initial prompts once, independently of their launching
/// VM.
pub(crate) fn poll(session: &mut Session) -> bool {
	let mut changed = false;
	for pane in &mut session.panes {
		if pane.agent_prompt.is_none() {
			continue;
		}
		if state(pane) == "exited" {
			pane.agent_prompt = None;
			pane.agent_pending = false;
			changed = true;
		} else if ready(pane) {
			let prompt = pane.agent_prompt.take().expect("queued prompt");
			type_prompt(pane, &prompt);
			changed = true;
		}
	}
	changed
}

/// Types and submits exactly once, preserving multiline input as one paste.
fn submit(app: &mut Tern, id: u64, prompt: &str) -> Result<(), String> {
	let pane = app.session.pane_mut(id).ok_or("agent is gone")?;
	if pane.agent_prompt.is_some() {
		return Err(String::from("agent's initial prompt is still queued"));
	}
	if !ready(pane) {
		return Err(String::from("agent has not shown an input prompt"));
	}
	type_prompt(pane, prompt);
	Ok(())
}

/// Input shared by an initial queued prompt and subsequent conversation asks.
fn type_prompt(pane: &mut Pane, prompt: &str) {
	let term = pane.term.as_mut().expect("ready agent");
	if !prompt.is_empty() {
		term.paste(prompt);
	}
	term.write(b"\r");
	pane.agent_pending = true;
}

impl UserData for AgentsCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("list", |lua, cx, ()| {
			let app = borrow(&cx.app)?;
			let list = lua.create_table()?;
			for pane in agents(&app.session, AgentScope { all_sessions: true }) {
				let model = chat(pane).and_then(|surface| {
					let doc = surface.doc();
					find(doc, doc.root(), &|node| {
						role(node) == "omp.composer.model" || role(node) == "omp.status.model"
					})
					.map(|node| content(doc, node))
				});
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
		if command.trim().is_empty() || cwd.is_empty() {
			return Err(mlua::Error::runtime("agent command and cwd must not be empty"));
		}
		let id = app
			.session
			.new_agent(PathBuf::from(cwd), command, placement);
		let pane = app.session.pane_mut(id).expect("new agent");
		pane.agent_prompt = Some(prompt);
		pane.agent_pending = true;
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
	crate::plugins::pending::hold(
		lua,
		app,
		"agent_wait",
		Some(deadline),
		Box::new(move |app, _| {
			let Some(pane) = app.session.pane(id) else {
				return Some(Err(String::from("agent is gone")));
			};
			match state(pane) {
				"idle" => Some(Ok(json!(last_message(pane)))),
				"exited" => Some(Err(String::from("agent exited before becoming idle"))),
				_ => None,
			}
		}),
	)
}

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios"))))]
mod tests {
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

		fn paste(&mut self, text: &str) {
			self.0.lock().extend_from_slice(text.as_bytes());
		}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}

		fn clear(&mut self) {}
	}

	fn fixture(session: &mut Session, id: u64) -> std::sync::Arc<parking_lot::Mutex<Vec<u8>>> {
		let input = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
		let mut screen = stencil_term::Screen::with_config(160, 48, stencil_term::Config {
			surfaces: true,
			..stencil_term::Config::default()
		});
		for line in include_str!("../../../goldens/fixtures/omp-chat.jsonl").lines() {
			let value: Json = serde_json::from_str(line).expect("fixture JSON");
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
		let input = fixture(&mut app.session, id);
		assert!(poll(&mut app.session));
		assert_eq!(&*input.lock(), b"first\nsecond\r");
		assert!(!poll(&mut app.session));
		assert_eq!(&*input.lock(), b"first\nsecond\r");
		assert!(app.session.pane(id).expect("agent").agent_prompt.is_none());
		submit(&mut app, id, "follow-up").expect("ask");
		assert!(app.session.pane(id).expect("agent").agent_pending);
		app.session
			.pane_mut(id)
			.expect("agent")
			.term
			.as_mut()
			.expect("term")
			.screen_mut()
			.feed(b"\x1b]9;4;3\x07\x1b]9;4;0\x07");
		app.session.poll();
		assert!(!app.session.pane(id).expect("agent").agent_pending);
		assert_eq!(state(app.session.pane(id).expect("agent")), "idle");
	}

	#[test]
	fn agents_wait_observes_progress_input_timeout_and_exit() {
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
			Dir(std::env::temp_dir().join(format!("tern-agents-{}-{unique}", std::process::id(),)));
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
		let block = app.session.pane_mut(pane).expect("agent");
		block.agent_pending = false;
		block.progress = Some((ProgressState::Paused, 0));
		crate::plugins::pending::poll(&mut app);
		assert!(vm.outcome(id).is_none(), "waiting for user input is not idle");
		app.session.pane_mut(pane).expect("agent").progress = None;
		crate::plugins::pending::poll(&mut app);
		let Value::String(answer) = vm.outcome(id).expect("settled").expect("idle") else {
			panic!("assistant message")
		};
		assert!(answer.to_str().expect("text").starts_with("Pick based on"));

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
	fn agents_progress_distinguishes_waiting_work_and_exit() {
		let mut session = Session::new(Settings::default(), PathBuf::from("/tmp"), true);
		let id = session.new_agent(PathBuf::from("/tmp"), String::from("omp"), None);
		let pane = session.pane_mut(id).expect("agent");
		assert_eq!(state(pane), "idle");
		pane.agent_pending = true;
		assert_eq!(state(pane), "working");
		pane.agent_pending = false;
		pane.progress = Some((ProgressState::Indeterminate, 0));
		assert_eq!(state(pane), "working");
		pane.progress = Some((ProgressState::Paused, 0));
		assert_eq!(state(pane), "waiting_input");
		pane.exited = Some(0);
		assert_eq!(state(pane), "exited");
	}
}
