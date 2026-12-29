//! `tern agents mcp`: the operations of `tern agents` as the tools of an MCP
//! server, for agents that call tools more readily than programs.
//!
//! It speaks JSON-RPC 2.0 over stdio, a message a line, and ends with its
//! input. A tool is only another spelling of an [`Operation`]: who asks, what
//! they may do and every limit is decided where the command line's
//! operations are ([`super::operate`]), and the answer is what the command
//! prints with `--json`.

use std::{
	collections::BTreeMap,
	io::{self, BufRead, Write},
	sync::atomic::{AtomicBool, Ordering},
	time::Duration,
};

use parking_lot::Mutex;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use stencil_thread::{Builder, Qos};

use super::{Answer, Operation, SendMode, WAIT_REF, wait_for};
use crate::session::orchestration::ledger::{Setup, Worktree};

/// The protocol revisions it speaks, the newest first: what it uses of them
/// is the same in each.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

/// What a client may tell its model about the tools as a whole.
const INSTRUCTIONS: &str =
	"Delegate work to agents in Tern, on this machine or another. A ref is a task ID or chat \
	 reference, or an unambiguous start of one. After dispatching with watch, end your turn and do \
	 not poll: you will be woken when the task finishes or needs an answer, which is yours to \
	 give. Then use read for the result, and archive once you need nothing more of the task. Every \
	 open chat has a ref too (chats), and you may read, message, answer and stop any of them. Link \
	 one for the user as [title](tern://chat/REF).";

/// Answers the messages of `input` on `output` until `input` ends or nobody
/// reads `output` any more. `run` carries out an operation, or says why not.
///
/// A `wait` keeps nothing else from being answered meanwhile, and ends with the
/// input.
///
/// # Errors
/// When `input` cannot be read or `output` written.
pub(crate) fn serve(
	input: impl BufRead,
	output: impl Write + std::marker::Send,
	run: impl Fn(&Operation) -> Result<Value, String> + Sync,
) -> io::Result<()> {
	let (output, over) = (Mutex::new(output), AtomicBool::new(false));
	std::thread::scope(|scope| {
		let served = lines(input, &output, &run, |id, wait| {
			let (id, output, run, over) = (id.clone(), &output, &run, &over);
			let waiting = Builder::new("tern-mcp-wait", Qos::Utility).spawn_scoped(scope, move || {
				let reply = json!({ "jsonrpc": "2.0", "id": id, "result": waited(&wait, run, over) });
				// Nobody to tell: the client is gone, and the input ends.
				let _ = say(output, &reply);
			});
			waiting.map(|_| ())
		});
		over.store(true, Ordering::Relaxed);
		served
	})
}

/// Writes `reply` on a line of `output`.
fn say(output: &Mutex<impl Write>, reply: &Value) -> io::Result<()> {
	let mut output = output.lock();
	writeln!(output, "{reply}").and_then(|()| output.flush())
}

/// What tool `wait` answers.
fn waited(
	wait: &Wait,
	run: &impl Fn(&Operation) -> Result<Value, String>,
	over: &AtomicBool,
) -> Value {
	let timeout = wait.timeout.map_or(WAIT_REF, Duration::from_secs);
	let read = |op: &Operation| run(op).map_err(io::Error::other);
	let stop = || over.load(Ordering::Relaxed);
	outcome(wait_for(read, &wait.spec, true, timeout, stop).map_err(|error| error.to_string()))
}

/// Answers the messages of `input` one by one, but the waits, which `wait`
/// takes with the id to answer them under.
fn lines(
	mut input: impl BufRead,
	output: &Mutex<impl Write>,
	run: &impl Fn(&Operation) -> Result<Value, String>,
	wait: impl Fn(&Value, Wait) -> io::Result<()>,
) -> io::Result<()> {
	let mut line = Vec::new();
	loop {
		line.clear();
		if input.read_until(b'\n', &mut line)? == 0 {
			return Ok(());
		}
		if line.trim_ascii().is_empty() {
			continue;
		}
		if let Ok(message) = serde_json::from_slice::<Value>(&line)
			&& let Some((id, waits)) = waits(&message)
		{
			wait(&id, waits)?;
			continue;
		}
		let reply = match serde_json::from_slice(&line) {
			Ok(Value::Array(batch)) if !batch.is_empty() => {
				let replies: Vec<_> = batch
					.into_iter()
					.filter_map(|message| answer(message, run))
					.collect();
				(!replies.is_empty()).then_some(Value::Array(replies))
			},
			Ok(message) => answer(message, run),
			Err(error) => Some(failure(&Value::Null, PARSE_ERROR, &format!("Parse error: {error}"))),
		};
		let Some(reply) = reply else {
			continue;
		};
		match say(output, &reply) {
			Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
			written => written?,
		}
	}
}

/// The wait `message` asks for and its id, when it is a whole call of that
/// tool: any other mistake in it is told as every tool's is.
fn waits(message: &Value) -> Option<(Value, Wait)> {
	let id = message
		.get("id")
		.filter(|id| id.is_string() || id.is_number())?;
	let params = message.get("params")?;
	let calls =
		message["jsonrpc"] == "2.0" && message["method"] == "tools/call" && params["name"] == "wait";
	let wait: Wait =
		serde_json::from_value(params.get("arguments").filter(|_| calls)?.clone()).ok()?;
	(!wait.spec.trim().is_empty()).then(|| (id.clone(), wait))
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
	json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The reply to `message`; none to a notification, which asks for nothing,
/// nor to a reply, as the server asks nothing.
fn answer(mut message: Value, run: &impl Fn(&Operation) -> Result<Value, String>) -> Option<Value> {
	let id = message.get("id").cloned();
	let known = id.clone().filter(|id| id.is_string() || id.is_number());
	let invalid = |why| {
		let id = known.clone().unwrap_or(Value::Null);
		Some(failure(&id, INVALID_REQUEST, why))
	};
	if message["jsonrpc"] != "2.0" {
		return invalid("Invalid request: expected a JSON-RPC 2.0 message");
	}
	let Some(method) = message["method"].as_str().map(str::to_owned) else {
		if message.get("result").is_some() || message.get("error").is_some() {
			return None;
		}
		return invalid("Invalid request: expected a method");
	};
	id?;
	let Some(id) = &known else {
		return invalid("Invalid request: the id is no string or number");
	};
	let params = message.get_mut("params").map_or_default(Value::take);
	let result = match method.as_str() {
		"initialize" => Ok(hello(&params)),
		"ping" => Ok(json!({})),
		"tools/list" => Ok(json!({ "tools": tools() })),
		"tools/call" => call(params, run),
		_ => Err((METHOD_NOT_FOUND, format!("Method not found: {method}"))),
	};
	Some(match result {
		Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
		Err((code, why)) => failure(id, code, &why),
	})
}

/// The answer to `initialize`: the client's revision if spoken here, else the
/// newest, which it may decline.
fn hello(params: &Value) -> Value {
	let version = VERSIONS
		.into_iter()
		.find(|v| params["protocolVersion"] == **v)
		.unwrap_or(VERSIONS[0]);
	json!({
		"protocolVersion": version,
		"capabilities": { "tools": {} },
		"serverInfo": { "name": "tern", "version": env!("CARGO_PKG_VERSION") },
		"instructions": INSTRUCTIONS,
	})
}

/// Runs the tool `params` names. What goes wrong with it, its arguments
/// included, is the tool's result, which the model reads and can act on; only
/// a tool there is not is the client's error.
pub(crate) fn call(
	mut params: Value,
	run: &impl Fn(&Operation) -> Result<Value, String>,
) -> Result<Value, (i32, String)> {
	let arguments = params
		.get_mut("arguments")
		.map(Value::take)
		.filter(|arguments| !arguments.is_null())
		.unwrap_or_else(|| json!({}));
	let Some(name) = params["name"].as_str() else {
		return Err((INVALID_PARAMS, "Invalid params: expected a tool name".into()));
	};
	let Some(op) = operation(name, arguments) else {
		return Err((INVALID_PARAMS, format!("Unknown tool: {name}")));
	};
	Ok(outcome(op.and_then(|op| {
		op.check()?;
		run(&op)
	})))
}

/// What a tool came to, as its call is answered.
fn outcome(result: Result<Value, String>) -> Value {
	let (text, failed) = match result {
		Ok(value) => (value.to_string(), false),
		Err(why) => (why, true),
	};
	json!({ "content": [{ "type": "text", "text": text }], "isError": failed })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
	agent:    String,
	host:     Option<String>,
	cwd:      Option<String>,
	title:    Option<String>,
	prompt:   String,
	#[serde(default)]
	watch:    bool,
	model:    Option<String>,
	mode:     Option<String>,
	effort:   Option<String>,
	#[serde(default)]
	options:  BTreeMap<String, String>,
	worktree: Option<String>,
	base:     Option<String>,
	note:     Option<String>,
}

impl Start {
	/// The operation it stands for, as older windows know it while it says
	/// nothing they do not.
	fn operation(self) -> Result<Operation, String> {
		let Self { agent, host, cwd, title, prompt, watch, note, .. } = self;
		let worktree = match (self.worktree, self.base) {
			(Some(branch), base) => Some(Worktree { branch, base }),
			(None, Some(_)) => return Err("Invalid arguments: base goes with worktree".into()),
			(None, None) => None,
		};
		let setup = Setup {
			model: self.model,
			mode: self.mode,
			effort: self.effort,
			options: self.options,
			worktree,
		};
		Ok(if setup.is_empty() && note.is_none() {
			Operation::Start { agent, host, cwd, title, prompt, watch }
		} else {
			Operation::Launch { agent, host, cwd, title, prompt, watch, setup, note }
		})
	}
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chats {
	host: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wait {
	#[serde(rename = "ref")]
	spec:    String,
	timeout: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Watch {
	#[serde(rename = "ref")]
	spec: String,
	note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tasks {
	parent: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
	#[serde(rename = "ref")]
	spec: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
	#[serde(rename = "ref")]
	spec:  String,
	turns: Option<u16>,
	from:  Option<usize>,
	to:    Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
	#[serde(rename = "ref")]
	spec:      String,
	prompt:    String,
	delivery:  Option<SendMode>,
	#[serde(default)]
	interrupt: bool,
	#[serde(default)]
	watch:     bool,
	note:      Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
	#[serde(rename = "ref")]
	spec:  String,
	model: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
	#[serde(rename = "ref")]
	spec:    String,
	request: String,
	option:  Option<String>,
	text:    Option<String>,
	answers: Option<Vec<Vec<String>>>,
}

/// The operation tool `name` stands for, or what is wrong with its
/// `arguments`; none when there is no such tool.
fn operation(name: &str, arguments: Value) -> Option<Result<Operation, String>> {
	fn read<T: DeserializeOwned>(arguments: Value) -> Result<T, String> {
		// Serde would read a list as the fields in order.
		if !arguments.is_object() {
			return Err("Invalid arguments: expected an object".into());
		}
		serde_json::from_value(arguments).map_err(|error| format!("Invalid arguments: {error}"))
	}
	let named = |arguments| read(arguments).map(|Named { spec }| spec);
	Some(match name {
		"hosts" => read(arguments).map(|Nothing {}| Operation::Hosts),
		"start" => read(arguments).and_then(Start::operation),
		"chats" => read(arguments).map(|Chats { host }| Operation::Chats { host }),
		// A whole one is taken before ([`waits`]).
		"wait" => read(arguments).and_then(|Wait { spec, .. }| {
			let op = Operation::Read(spec);
			op.check().map(|()| op)
		}),
		"tasks" => read(arguments).map(|Tasks { parent }| Operation::Tasks { parent }),
		"read" => {
			read(arguments).and_then(|Read { spec, turns, from, to }| match (turns, from, to) {
				(Some(turns), None, None) => Ok(Operation::History { spec, turns }),
				(None, None, None) => Ok(Operation::Read(spec)),
				(None, from, to) => Ok(Operation::Turns { spec, from, to }),
				_ => Err("Invalid arguments: choose turns, or from and to".into()),
			})
		},
		"send" => read(arguments).map(|Send { spec, prompt, delivery, interrupt, watch, note }| {
			Operation::Send { spec, prompt, delivery, interrupt, watch, note }
		}),
		"answer" => read(arguments).and_then(|Reply { spec, request, option, text, answers }| {
			let reply = Answer::given(option, text, answers)
				.map_err(|why| format!("Invalid arguments: {why}"))?;
			Ok(Operation::Answer { spec, request, reply })
		}),
		"watch" => {
			read(arguments).map(|Watch { spec, note }| Operation::Watch { spec, on: true, note })
		},
		"unwatch" => named(arguments).map(|spec| Operation::Watch { spec, on: false, note: None }),
		"cancel" => named(arguments).map(Operation::Cancel),
		"model" => read(arguments).map(|Model { spec, model }| Operation::Model { spec, model }),
		"archive" => named(arguments).map(Operation::Archive),
		_ => return None,
	})
}

/// The tools, as `tools/list` tells them.
fn tools() -> Value {
	let text = |what: &str| json!({ "type": "string", "description": what });
	let flag = |what: &str| json!({ "type": "boolean", "default": false, "description": what });
	let tool = |name: &str, what: &str, properties: Value, required: &[&str]| {
		json!({
			"name": name,
			"description": what,
			"inputSchema": {
				"type": "object",
				"properties": properties,
				"required": required,
				"additionalProperties": false,
			},
			"annotations": { "readOnlyHint": matches!(name, "hosts" | "tasks" | "chats" | "read" | "wait") },
		})
	};
	let task = || text("Task ID or chat reference");
	let watch =
		|| flag("Wake you when the turn ends or needs an answer; end your turn rather than poll");
	let note = || text("What to remind you of when you are woken");
	let turn = |what: &str| json!({ "type": "integer", "minimum": 1, "description": what });
	json!([
		tool(
			"hosts",
			"List the machines, whether each is connected and keeps tasks, the folders in use there, \
			 and the agents each can run with the models, modes, efforts and options they take",
			json!({}),
			&[],
		),
		tool(
			"start",
			"Delegate a prompt to a new chat with an agent",
			json!({
				"agent": text("Agent ID, as hosts lists it"),
				"prompt": text("What the agent is to do; it sees nothing of your conversation"),
				"host": text("Machine to run on, as `host` in what hosts lists; yours unless given"),
				"cwd": text("Working directory on that machine; hosts lists the `folders` in use"),
				"title": text("Short name of the task"),
				"watch": watch(),
				"note": note(),
				"model": text("Model, as hosts lists it; the machine's default unless given"),
				"mode": text("Permission mode, as hosts lists it; unless given, the one that decides by \
								  itself what is safe"),
				"effort": text("Reasoning effort, as hosts lists it"),
				"options": {
					"type": "object",
					"additionalProperties": { "type": "string" },
					"description": "Other options of the agent by id, as hosts lists them",
				},
				"worktree": text("Branch to make for a checkout of its own beside the repository; for \
										agents that edit the same one at once. What you have not committed \
										is not in it"),
				"base": text("What that branch starts at; HEAD unless given"),
			}),
			&["agent", "prompt"],
		),
		tool(
			"chats",
			"List every open chat, tasks and the user's own, with its reference, state and folder",
			json!({ "host": text("Only those on this machine, as `host` in what hosts lists") }),
			&[],
		),
		tool(
			"tasks",
			"List the delegated tasks and their states",
			json!({ "parent": text("Only those of the chat with this reference") }),
			&[],
		),
		tool(
			"read",
			"Read the state of a task or chat, all its agent said in the last turn, and its open \
			 question, archived ones too. With turns, read the prompts and replies of its last turns \
			 instead; with from and to, those turns with how each ended and what was done in it",
			json!({
				"ref": task(),
				"turns": {
					"type": "integer",
					"minimum": 1,
					"maximum": u16::MAX,
					"description": "How many of the latest turns to read, oldest first",
				},
				"from": turn("First turn to read, from 1; the last ten up to `to` unless given"),
				"to": turn("Last turn to read; the latest unless given"),
			}),
			&["ref"],
		),
		tool(
			"wait",
			"Wait until the turn of a task or chat is over or needs an answer, then read it. When \
			 the time runs out first, it is read with `timed_out`. Prefer watch and ending your turn",
			json!({
				"ref": task(),
				"timeout": {
					"type": "integer", "minimum": 1, "default": WAIT_REF.as_secs(),
					"description": "Seconds to wait at most",
				},
			}),
			&["ref"],
		),
		tool(
			"send",
			"Queue a follow-up for a task or any chat, or steer it while it works. One that was \
			 closed or archived is opened again. After a turn that failed or was stopped, what was \
			 queued waits until you send again or its user goes on there. With ref `parent` it \
			 leaves a message to the agent you work for, without watch or interrupt",
			json!({
				"ref": task(),
				"prompt": text("The follow-up prompt"),
				"delivery": {
					"type": "string", "enum": ["queue", "steer"],
					"description": "queue (default) waits for the turn to finish. steer sends into the current turn."
				},
				"interrupt": flag("Stop the current turn first. Omit delivery when using this option."),
				"watch": watch(),
				"note": note(),
			}),
			&["ref", "prompt"],
		),
		tool(
			"answer",
			"Answer the approval or question a task or chat waits for. Read all of the request \
			 first, allow what the work you gave it needs and deny the rest. With option, text and \
			 answers left out it allows once. An option whose `effect` is lasting allows more than \
			 this one request; with one that denies, text says why. One whose `complete` is false \
			 may leave something out. Where more is asked right after, it comes as `next`: go on \
			 with it. Where a `note` says that only the user can answer, tell them",
			json!({
				"ref": task(),
				"request": text("The question's `request`, as read shows it; the answer goes to no other"),
				"option": text("ID of one of the options read shows"),
				"text": text("Answer to a question in your own words, or with an option that denies why"),
				"answers": {
					"type": "array",
					"items": { "type": "array", "items": { "type": "string" } },
					"description": "For each question of `form` in turn, the labels picked or your own words",
				},
			}),
			&["ref", "request"],
		),
		tool(
			"watch",
			"Be woken when the turn under way of a task or chat ends or needs an answer. Of a task \
			 that ended already it tells the state now",
			json!({ "ref": task(), "note": note() }),
			&["ref"],
		),
		tool("unwatch", "Stop watching a task or chat", json!({ "ref": task() }), &["ref"]),
		tool(
			"cancel",
			"Stop the turn of a task or chat; of your own task, its queued prompts go too",
			json!({ "ref": task() }),
			&["ref"],
		),
		tool(
			"model",
			"Change the model of a task's or chat's agent; a turn under way may finish on the old one",
			json!({
				"ref": task(),
				"model": text("ID or name of one of the agent's models; a wrong one is answered with \
									the IDs there are"),
			}),
			&["ref", "model"],
		),
		tool(
			"archive",
			"Put away a finished task you need nothing more of: it leaves the user's list and the \
			 chat opened for it closes. You can still read it",
			json!({ "ref": task() }),
			&["ref"],
		),
	])
}

#[cfg(test)]
mod tests {
	use super::*;

	/// What the server writes to `input`, each operation answered with `run`.
	fn replies(input: &str, run: impl Fn(&Operation) -> Result<Value, String> + Sync) -> Vec<Value> {
		let mut output = Vec::new();
		serve(input.as_bytes(), &mut output, run).expect("it ends with its input");
		String::from_utf8(output)
			.unwrap()
			.lines()
			.map(|line| serde_json::from_str(line).expect("a message a line"))
			.collect()
	}

	/// The same where no operation may run.
	fn idle(input: &str) -> Vec<Value> {
		replies(input, |op| panic!("ran {op:?}"))
	}

	fn request(method: &str, params: Value) -> String {
		json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string()
	}

	#[test]
	fn a_client_agrees_on_a_version_and_its_notifications_go_unanswered() {
		let hello = |version: &str| {
			let input = request(
				"initialize",
				json!({
					"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}
				}),
			);
			let started = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
			let replies = idle(&format!("{input}\n{started}\n\n"));
			assert_eq!(replies.len(), 1);
			replies[0]["result"].clone()
		};
		let old = hello("2024-11-05");
		assert_eq!(old["protocolVersion"], "2024-11-05");
		assert!(old["capabilities"]["tools"].is_object());
		assert_eq!(old["serverInfo"]["name"], "tern");
		assert_eq!(hello("1999-01-01")["protocolVersion"], VERSIONS[0]);
	}

	#[test]
	fn every_tool_listed_reads_its_own_schema() {
		let listed = idle(&request("tools/list", json!({})));
		let listed = listed[0]["result"]["tools"].as_array().unwrap();
		let names: Vec<_> = listed.iter().map(|t| t["name"].as_str().unwrap()).collect();
		assert_eq!(names, [
			"hosts", "start", "chats", "tasks", "read", "wait", "send", "answer", "watch", "unwatch",
			"cancel", "model", "archive"
		]);
		for tool in listed {
			let name = tool["name"].as_str().unwrap();
			let schema = &tool["inputSchema"];
			let mut whole = json!({});
			for (key, property) in schema["properties"].as_object().unwrap() {
				// Alternate ways to answer, read or send are mutually exclusive.
				if !matches!(
					(name, key.as_str()),
					("answer", "text" | "answers") | ("send", "interrupt") | ("read", "from" | "to")
				) {
					whole[key] = match property["type"].as_str() {
						Some("object") => json!({"a": "b"}),
						Some("string") if property["enum"].is_array() => property["enum"][0].clone(),
						Some("boolean") => true.into(),
						Some("integer") => 1.into(),
						_ => "x".into(),
					};
				}
			}
			operation(name, whole.clone()).unwrap().expect(name);
			for key in schema["required"].as_array().unwrap() {
				let mut part = whole.clone();
				part.as_object_mut().unwrap().remove(key.as_str().unwrap());
				assert!(operation(name, part).unwrap().is_err(), "{name} without {key}");
			}
			whole["more"] = true.into();
			assert!(operation(name, whole).unwrap().is_err(), "{name} with more");
		}
	}

	#[test]
	fn what_is_no_request_is_refused_and_the_next_still_answered() {
		let ping = request("ping", json!({}));
		let refused = |input: &str| {
			let replies = idle(&format!("{input}\n{ping}\n"));
			assert_eq!(replies.len(), 2, "{input}");
			assert_eq!(replies[1]["result"], json!({}), "{input}");
			(replies[0]["error"]["code"].as_i64().unwrap() as i32, replies[0]["id"].clone())
		};
		assert_eq!(refused("{not json"), (PARSE_ERROR, Value::Null));
		assert_eq!(refused("[]"), (INVALID_REQUEST, Value::Null));
		assert_eq!(refused("7"), (INVALID_REQUEST, Value::Null));
		assert_eq!(refused(r#"{"id":1,"method":"ping"}"#), (INVALID_REQUEST, 1.into()));
		assert_eq!(refused(r#"{"jsonrpc":"2.0","id":"a"}"#), (INVALID_REQUEST, "a".into()));
		assert_eq!(
			refused(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#),
			(INVALID_REQUEST, Value::Null)
		);
		assert_eq!(refused(&request("resources/list", json!({}))), (METHOD_NOT_FOUND, 1.into()));
		assert_eq!(refused(&request("tools/call", json!({}))), (INVALID_PARAMS, 1.into()));
		assert_eq!(refused(&request("tools/call", json!({"name": "x"}))), (INVALID_PARAMS, 1.into()));
	}

	#[test]
	fn a_batch_is_answered_as_one_and_a_call_nobody_waits_for_does_not_run() {
		let call = json!({"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "hosts"}});
		let ping = |id: u8| json!({"jsonrpc": "2.0", "id": id, "method": "ping"});
		let replies = idle(&format!("{}\n{call}\n[{call}]\n", json!([ping(1), call, ping(2)])));
		assert_eq!(replies.len(), 1);
		let ids: Vec<_> = replies[0]
			.as_array()
			.unwrap()
			.iter()
			.map(|r| &r["id"])
			.collect();
		assert_eq!(ids, [1, 2]);
	}

	#[test]
	fn a_wait_keeps_nothing_else_waiting_and_ends_with_the_input() {
		use std::sync::atomic::AtomicUsize;
		let call = |id: u8, name: &str| {
			json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
				"params": {"name": name, "arguments": {"ref": "t"}}})
		};
		let input = format!("{}\n{}\n", call(1, "wait"), call(2, "read"));
		// At work until the other tool was answered, then done.
		let reads = AtomicUsize::new(0);
		let answered = replies(&input, |op| {
			assert_eq!(*op, Operation::Read("t".into()));
			let state = if reads.fetch_add(1, Ordering::Relaxed) == 0 {
				"running"
			} else {
				"done"
			};
			Ok(json!({"task": {"state": state}}))
		});
		let ids: Vec<_> = answered.iter().map(|reply| reply["id"].clone()).collect();
		assert_eq!(ids.len(), 2, "{answered:?}");
		assert!(ids.contains(&1.into()) && ids.contains(&2.into()));
		// Nobody is left to tell: it gives up long before its five minutes.
		let gone =
			replies(&call(1, "wait").to_string(), |_| Ok(json!({"task": {"state": "running"}})));
		let said = gone[0]["result"]["content"][0]["text"].as_str().unwrap();
		assert_eq!(serde_json::from_str::<Value>(said).unwrap()["timed_out"], true);
	}

	#[test]
	fn a_start_asks_for_more_than_older_windows_know_only_when_told_to() {
		let start = |extra: Value| {
			let mut arguments = json!({"agent": "codex", "prompt": "go"});
			for (key, value) in extra.as_object().unwrap() {
				arguments[key] = value.clone();
			}
			operation("start", arguments).unwrap().unwrap()
		};
		assert!(matches!(start(json!({"watch": true})), Operation::Start { watch: true, .. }));
		let Operation::Launch { setup, note, .. } = start(json!({
			"model": "gpt-9", "worktree": "fix/a", "base": "main", "options": {"fast": "on"},
			"note": "then merge"
		})) else {
			panic!("a plain start")
		};
		assert_eq!(setup.model.as_deref(), Some("gpt-9"));
		let worktree = Worktree { branch: "fix/a".into(), base: Some("main".into()) };
		assert_eq!(setup.worktree, Some(worktree));
		assert_eq!((setup.options["fast"].as_str(), note.as_deref()), ("on", Some("then merge")));
	}

	#[test]
	fn a_tool_that_fails_or_is_called_wrong_tells_the_model_why() {
		let call = |name: &str, arguments: Value| {
			let input = request("tools/call", json!({"name": name, "arguments": arguments}));
			let result = replies(&input, |_| Err("no such task".into()))[0]["result"].take();
			assert_eq!(result["isError"], true);
			result["content"][0]["text"].as_str().unwrap().to_owned()
		};
		assert_eq!(call("read", json!({"ref": "t"})), "no such task");
		// Checked as the command line's are, before anything is asked.
		for (name, arguments) in [
			("read", json!({"ref": " "})),
			("send", json!({"ref": "t", "prompt": "\n"})),
			("start", json!({"agent": "", "prompt": "go"})),
			("start", json!({"agent": "a", "host": "", "prompt": "go"})),
			("send", json!({"ref":"t", "prompt":"go", "delivery":"unknown"})),
			("send", json!({"ref":"t", "prompt":"go", "delivery":"steer", "interrupt":true})),
			("answer", json!({"ref": "t"})),
			("answer", json!({"ref": "t", "request": "r", "text": "a", "answers": [["b"]]})),
			("read", json!({"ref": "t", "turns": 1, "from": 1})),
			("start", json!({"agent": "a", "prompt": "go", "base": "main"})),
			("wait", json!({"ref": ""})),
			("watch", json!({"ref": 7})),
			("hosts", json!([])),
			("read", json!(["t"])),
		] {
			let why = call(name, arguments.clone());
			assert_ne!(why, "no such task", "{name} {arguments}");
		}
	}
}
