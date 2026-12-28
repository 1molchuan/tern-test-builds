//! `tern agents mcp`: the operations of `tern agents` as the tools of an MCP
//! server, for agents that call tools more readily than programs.
//!
//! It speaks JSON-RPC 2.0 over stdio, a message a line, and ends with its
//! input. A tool is only another spelling of an [`Operation`]: who asks, what
//! they may do and every limit is decided where the command line's
//! operations are ([`super::operate`]), and the answer is what the command
//! prints with `--json`.

use std::io::{self, BufRead, Write};

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{Answer, Operation, SendMode};

/// The protocol revisions it speaks, the newest first: what it uses of them
/// is the same in each.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

/// What a client may tell its model about the tools as a whole.
const INSTRUCTIONS: &str = "Delegate work to agents in Tern, on this machine or another. A ref is \
                            a task ID or chat reference, or an unambiguous start of one. After \
                            dispatching with watch, end your turn and do not poll: you will be \
                            woken when the task finishes. Then use read for the result, and \
                            archive once you need nothing more of the task.";

/// Answers the messages of `input` on `output` until `input` ends or nobody
/// reads `output` any more. `run` carries out an operation, or says why not.
///
/// # Errors
/// When `input` cannot be read or `output` written.
pub(crate) fn serve(
	mut input: impl BufRead,
	mut output: impl Write,
	mut run: impl FnMut(&Operation) -> Result<Value, String>,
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
		let reply = match serde_json::from_slice(&line) {
			Ok(Value::Array(batch)) if !batch.is_empty() => {
				let replies: Vec<_> = batch
					.into_iter()
					.filter_map(|message| answer(message, &mut run))
					.collect();
				(!replies.is_empty()).then_some(Value::Array(replies))
			},
			Ok(message) => answer(message, &mut run),
			Err(error) => Some(failure(&Value::Null, PARSE_ERROR, &format!("Parse error: {error}"))),
		};
		let Some(reply) = reply else {
			continue;
		};
		match writeln!(output, "{reply}").and_then(|()| output.flush()) {
			Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
			written => written?,
		}
	}
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
	json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The reply to `message`; none to a notification, which asks for nothing,
/// nor to a reply, as the server asks nothing.
fn answer(
	mut message: Value,
	run: &mut impl FnMut(&Operation) -> Result<Value, String>,
) -> Option<Value> {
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
fn call(
	mut params: Value,
	run: &mut impl FnMut(&Operation) -> Result<Value, String>,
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
	let result = op.and_then(|op| {
		op.check()?;
		run(&op)
	});
	let (text, failed) = match result {
		Ok(value) => (value.to_string(), false),
		Err(why) => (why, true),
	};
	Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": failed }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
	agent:  String,
	host:   Option<String>,
	cwd:    Option<String>,
	title:  Option<String>,
	prompt: String,
	#[serde(default)]
	watch:  bool,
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
		"start" => read(arguments).map(|Start { agent, host, cwd, title, prompt, watch }| {
			Operation::Start { agent, host, cwd, title, prompt, watch }
		}),
		"tasks" => read(arguments).map(|Tasks { parent }| Operation::Tasks { parent }),
		"read" => read(arguments).map(|Read { spec, turns }| match turns {
			Some(turns) => Operation::History { spec, turns },
			None => Operation::Read(spec),
		}),
		"send" => read(arguments).map(|Send { spec, prompt, delivery, interrupt, watch }| {
			Operation::Send { spec, prompt, delivery, interrupt, watch }
		}),
		"answer" => read(arguments).and_then(|Reply { spec, request, option, text }| {
			let reply = Answer::one_of(option, text)
				.ok_or("Invalid arguments: expected exactly one of option and text")?;
			Ok(Operation::Answer { spec, request, reply })
		}),
		"watch" => named(arguments).map(|spec| Operation::Watch { spec, on: true }),
		"unwatch" => named(arguments).map(|spec| Operation::Watch { spec, on: false }),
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
			"annotations": { "readOnlyHint": matches!(name, "hosts" | "tasks" | "read") },
		})
	};
	let task = || text("Task ID or chat reference");
	let watch = || flag("Wake you when the turn ends; end your turn rather than poll");
	json!([
		tool(
			"hosts",
			"List the machines, whether each is connected and keeps tasks, and the agents each can \
			 run",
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
				"cwd": text("Working directory on that machine"),
				"title": text("Short name of the task"),
				"watch": watch(),
			}),
			&["agent", "prompt"],
		),
		tool(
			"tasks",
			"List the delegated tasks and their states",
			json!({ "parent": text("Only those of the chat with this reference") }),
			&[],
		),
		tool(
			"read",
			"Read a task's state, last reply and open question, or the last reply of a chat. With \
			 turns, read the prompts and replies of its last turns instead",
			json!({
				"ref": task(),
				"turns": {
					"type": "integer",
					"minimum": 1,
					"maximum": u16::MAX,
					"description": "How many of the latest turns to read, oldest first",
				},
			}),
			&["ref"],
		),
		tool(
			"send",
			"Queue a follow-up or steer a running task or chat. Its user keeps any pending approvals.",
			json!({
				"ref": task(),
				"prompt": text("The follow-up prompt"),
				"delivery": {
					"type": "string", "enum": ["queue", "steer"],
					"description": "queue (default) waits for the turn to finish. steer sends into the current turn."
				},
				"interrupt": flag("Stop the current turn first. Omit delivery when using this option."),
				"watch": watch(),
			}),
			&["ref", "prompt"],
		),
		tool(
			"answer",
			"Answer the approval or question a task waits for, with either option or text. Read all \
			 of the request first; one whose `complete` is false can only be denied, and an option \
			 whose `effect` is lasting is only the user's to give",
			json!({
				"ref": task(),
				"request": text("The question's `request`, as read shows it; the answer goes to no other"),
				"option": text("ID of one of the options read shows"),
				"text": text("Answer in your own words"),
			}),
			&["ref", "request"],
		),
		tool("watch", "Be woken when the task's turn ends", json!({ "ref": task() }), &["ref"]),
		tool("unwatch", "Stop watching a task", json!({ "ref": task() }), &["ref"]),
		tool("cancel", "Cancel a task and stop its agent's turn", json!({ "ref": task() }), &["ref"]),
		tool(
			"model",
			"Change the model of a task's agent; a turn under way may finish on the old one",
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
			 chat opened for it closes",
			json!({ "ref": task() }),
			&["ref"],
		),
	])
}

#[cfg(test)]
mod tests {
	use super::*;

	/// What the server writes to `input`, each operation answered with `run`.
	fn replies(input: &str, run: impl FnMut(&Operation) -> Result<Value, String>) -> Vec<Value> {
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
			"hosts", "start", "tasks", "read", "send", "answer", "watch", "unwatch", "cancel",
			"model", "archive"
		]);
		for tool in listed {
			let name = tool["name"].as_str().unwrap();
			let schema = &tool["inputSchema"];
			let mut whole = json!({});
			for (key, property) in schema["properties"].as_object().unwrap() {
				// Alternate ways to answer or send are mutually exclusive.
				if !matches!((name, key.as_str()), ("answer", "text") | ("send", "interrupt")) {
					whole[key] = match property["type"].as_str() {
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
			("answer", json!({"ref": "t", "request": "r"})),
			("answer", json!({"ref": "t", "request": "r", "option": "a", "text": "b"})),
			("watch", json!({"ref": 7})),
			("hosts", json!([])),
			("read", json!(["t"])),
		] {
			let why = call(name, arguments.clone());
			assert_ne!(why, "no such task", "{name} {arguments}");
		}
	}
}
