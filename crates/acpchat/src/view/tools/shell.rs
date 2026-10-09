//! Shell shapes in omp's vocabulary: `bash` (Claude `Bash` / `PowerShell`,
//! Codex terminal `commandExecution`, user shell commands; omp's `bash.ts`)
//! and `proc` (Claude `BashOutput` / `TaskOutput` / `KillShell` /
//! `KillBash`, Codex `write_stdin`; omp's `proc-render.ts`).
//!
//! Output comes from a client terminal when the agent made one, else the
//! terminal channel the agents stream in `_meta` (`terminal_output` /
//! `terminal_exit`), else Claude's structured `toolResponse` (`stdout`,
//! `stderr`, …), else the result text.

use std::path::Path;

use serde_json::Value;
use stencil_acp::acp;
use tern_sdk::ui::{self, BadgeSpec, Node, Span};

use super::{
	Card, Clamp, Cx, absolute, content_body, display_path, error_message, input, input_bool,
	input_value, note_text, output_text, plain_title, stats_text, texts, tool_response,
};
use crate::{
	model::{Tool, ToolStatus},
	msg::Msg,
};

/// Titles agents give a shell call before its command is known (Claude's
/// stub, Codex's permission title).
const STUB_TITLES: [&str; 2] = ["Terminal", "Run command"];

/// omp's bash (`createShellRenderer`): head `Bash` · the command (`cd <dir>
/// &&` when it runs outside the session's directory, `lang bash`), the
/// description as `intent`, `exit` when non-zero, `timed out` note, a
/// `background` badge; body the output as `ansi` (`omp.tool.bash.output`,
/// following while it runs) and one quiet footnote; tail-clamped to 10
/// lines.
pub(super) fn bash(tool: &Tool, cx: &Cx<'_>) -> Card {
	let powershell = tool
		.given
		.as_deref()
		.is_some_and(|g| g.eq_ignore_ascii_case("powershell"));
	let mut card = Card::new(if powershell { "PowerShell" } else { "Bash" }, "command");
	card.target = Some(command_line(tool, cx));
	card.lang = (!powershell).then_some("bash");
	card.intent = input(tool, "description").map(str::to_owned);
	card.preview = Some(Clamp::Tail(10));
	let response = tool_response(tool);
	let field = |key: &str| response.and_then(|r| r.get(key));
	if let Some(job) = field("backgroundTaskId").and_then(Value::as_str) {
		card.badges.push(BadgeSpec {
			text:  "background".into(),
			tone:  None,
			title: Some(format!("Backgrounded as job {job}")),
		});
	} else if input_bool(tool, "run_in_background") == Some(true) {
		card.badges.push(BadgeSpec {
			text:  "background".into(),
			tone:  None,
			title: Some("Runs in the background".into()),
		});
	}
	let settled = tool.status.settled();
	if settled && field("timedOutAfterMs").is_some_and(|v| !v.is_null()) {
		card.note = Some("timed out".into());
		if tool.status == ToolStatus::Error {
			card.tone = Some("warning");
		}
	}
	let run = run(tool, cx);
	card.exit = run.exit;
	let mut output = run.output.as_str();
	// Claude leads a failure's output with `Exit code N`; the head chip says it.
	if let Some(code) = run.exit.filter(|&c| c != 0)
		&& let Some(rest) = output.strip_prefix(&format!("Exit code {code}"))
	{
		output = rest.trim_start_matches(['\r', '\n']);
	}
	// Claude's persisted-output notice moves to the footnote.
	let mut notice = None;
	let trimmed = output.trim_end();
	let (head, last) = trimmed.rsplit_once('\n').unwrap_or(("", trimmed));
	if let Some(inner) = last
		.strip_prefix("[Output truncated")
		.and_then(|s| s.strip_suffix(']'))
	{
		notice = Some(format!("Output truncated{inner}"));
		output = head;
	}
	let output = output.trim_end();
	if !output.trim().is_empty() {
		card.body.push(
			ui::ansi(output)
				.key("output")
				.role("omp.tool.bash.output")
				.follow(run.running)
				.into(),
		);
	} else if run.images {
		card.body = content_body(tool);
	} else if settled
		&& tool.status != ToolStatus::Cancelled
		&& !(tool.status == ToolStatus::Error && error_message(tool).is_some())
	{
		card.body.push(note_text("(no output)"));
	}
	let truncated = notice.is_some();
	let parts: Vec<String> = field("returnCodeInterpretation")
		.and_then(Value::as_str)
		.map(str::to_owned)
		.into_iter()
		.chain(notice)
		.collect();
	if let Some(foot) = footnote(&parts, truncated) {
		card.body.push(foot);
	}
	card
}

/// omp's proc views (`describeProcRead` / `describeProcWrite`): Codex
/// `write_stdin` is `Proc stdin` over the process's command and log; Claude's
/// `KillShell` / `KillBash` is `Proc kill` · the shell id; `BashOutput` /
/// `TaskOutput` is `Proc` · the job id with its state, the job row and its
/// log (`omp.tool.proc.log`, following while the job runs).
pub(super) fn proc(tool: &Tool, cx: &Cx<'_>) -> Card {
	match tool
		.given
		.as_deref()
		.map(str::to_ascii_lowercase)
		.as_deref()
	{
		Some("write_stdin") => stdin(tool, cx),
		Some("killshell" | "killbash") => kill(tool),
		_ => job(tool),
	}
}

/// Codex `write_stdin`: input to a running unified-exec process (its stdin
/// echoes into the output).
fn stdin(tool: &Tool, cx: &Cx<'_>) -> Card {
	let mut card = Card::new("Proc stdin", "command");
	card.target = Some(command_line(tool, cx));
	card.lang = Some("bash");
	let run = run(tool, cx);
	card.exit = run.exit;
	let output = run.output.trim_end();
	if !output.trim().is_empty() {
		card.body.push(
			ui::ansi(output)
				.key("log")
				.role("omp.tool.proc.log")
				.follow(run.running)
				.into(),
		);
	}
	card
}

/// Claude `KillShell` / `KillBash`.
fn kill(tool: &Tool) -> Card {
	let mut card = Card::new("Proc kill", "text");
	card.target = job_id(tool);
	if tool.status == ToolStatus::Done {
		card.tone = Some("warning");
		let said = texts(tool).collect::<Vec<_>>().join("\n");
		let message = tool_response(tool)
			.and_then(|r| r.get("message"))
			.and_then(Value::as_str)
			.map(str::to_owned)
			.or_else(|| (!said.trim().is_empty()).then_some(said))
			.or_else(|| output_text(tool));
		if let Some(message) = message.filter(|m| !m.trim().is_empty()) {
			card.body.push(preview(message.trim()));
		}
	}
	card
}

/// Claude `BashOutput` / `TaskOutput`: a background job's state and log.
fn job(tool: &Tool) -> Card {
	let mut card = Card::new("Proc", "text");
	card.target = job_id(tool);
	if tool.status == ToolStatus::Error {
		return card;
	}
	let Some(job) = JobState::of(tool) else {
		return card;
	};
	if let Some(status) = &job.status {
		card.meta.push(status.clone().into());
	}
	if let Some(retrieval) = job.retrieval.as_ref().filter(|r| *r != "success") {
		card.meta.push(retrieval.clone().into());
	}
	card.exit = job.exit;
	if job.kind.is_some() || job.label.is_some() {
		let id = card.target.clone().unwrap_or_default();
		let mut label = Vec::new();
		if let Some(kind) = &job.kind {
			label.push(Span::new(kind.clone()).style("accent"));
			label.push(Span::new(" "));
		}
		label.push(Span::new(id.clone()).style("toolOutput"));
		let mut item = ui::item(label).key(id);
		if let Some(text) = &job.label {
			item = item.detail(Span::new(text.clone()).style("muted"));
		}
		if let Some(tone) = job.status.as_deref().map(job_tone) {
			item = item.tone(tone);
		}
		card.body.push(ui::list().key("job").child(item).into());
	}
	let running = job.status.as_deref() == Some("running") || !tool.status.settled();
	let log = job.log.trim_end();
	if !log.trim().is_empty() {
		card.body.push(
			ui::ansi(log)
				.key("log")
				.role("omp.tool.proc.log")
				.follow(running)
				.into(),
		);
	} else if tool.status.settled() && tool.status != ToolStatus::Cancelled {
		card.body.push(note_text("(no output)"));
	}
	card
}

/// What a `BashOutput` / `TaskOutput` result says about the job.
#[derive(Default)]
struct JobState {
	/// Its state (`running`, `completed`, `failed`, `killed`).
	status:    Option<String>,
	/// Whether the read got the output (`success`, `timeout`, `not_ready`).
	retrieval: Option<String>,
	/// Its exit code.
	exit:      Option<i32>,
	/// Its type (`local_bash`, `local_agent`, …).
	kind:      Option<String>,
	/// Its description.
	label:     Option<String>,
	/// What it printed.
	log:       String,
}

impl JobState {
	/// The job from Claude's structured result (`TaskOutput`'s
	/// `{retrieval_status, task}` or `BashOutput`'s `{status, exitCode,
	/// stdout, stderr}`), else from the result text's tags (`<status>`,
	/// `<exit_code>`, `<stdout>`, …), else the text as the log.
	fn of(tool: &Tool) -> Option<Self> {
		if let Some(response) = tool_response(tool).filter(|r| r.is_object()) {
			let task = response.get("task").filter(|t| t.is_object());
			let src = task.unwrap_or(response);
			let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
			let log = match text(src, "output") {
				Some(out) => out,
				None => [text(src, "stdout"), text(src, "stderr")]
					.into_iter()
					.flatten()
					.filter(|s| !s.is_empty())
					.collect::<Vec<_>>()
					.join("\n"),
			};
			return Some(Self {
				status: text(src, "status"),
				retrieval: text(response, "retrieval_status"),
				exit: ["exitCode", "exit_code"]
					.into_iter()
					.find_map(|k| src.get(k)?.as_i64())
					.and_then(|c| i32::try_from(c).ok()),
				kind: text(src, "task_type"),
				label: text(src, "description").or_else(|| text(src, "command")),
				log,
			});
		}
		let out = output_text(tool)?;
		let status = tag(&out, "status").map(str::to_owned);
		if status.is_none() && tag(&out, "output").is_none() && tag(&out, "stdout").is_none() {
			return Some(Self { log: out, ..Self::default() });
		}
		let log = match tag(&out, "output") {
			Some(log) => log.to_owned(),
			None => [tag(&out, "stdout"), tag(&out, "stderr")]
				.into_iter()
				.flatten()
				.filter(|s| !s.is_empty())
				.collect::<Vec<_>>()
				.join("\n"),
		};
		Some(Self {
			status,
			retrieval: tag(&out, "retrieval_status").map(str::to_owned),
			exit: tag(&out, "exit_code").and_then(|c| c.trim().parse().ok()),
			kind: tag(&out, "task_type").map(str::to_owned),
			label: tag(&out, "description").map(str::to_owned),
			log,
		})
	}
}

/// The trimmed text inside `<name>…</name>` in `text`.
fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
	let open = format!("<{name}>");
	let close = format!("</{name}>");
	let start = text.find(&open)? + open.len();
	let end = start + text[start..].find(&close)?;
	Some(text[start..end].trim_matches(['\r', '\n']))
}

/// omp's `jobTone`.
fn job_tone(status: &str) -> &'static str {
	match status {
		"failed" => "error",
		"killed" | "cancelled" => "warning",
		"running" => "info",
		_ => "success",
	}
}

/// The job or shell id a proc call names.
fn job_id(tool: &Tool) -> Option<String> {
	["bash_id", "shell_id", "task_id", "id"]
		.into_iter()
		.find_map(|k| input(tool, k))
		.map(str::to_owned)
}

/// omp's `quotedPreview`: a muted wrapped line (role `omp.tool.proc.preview`).
fn preview(text: &str) -> Node<Msg> {
	ui::text(Span::new(text).style("muted"))
		.key("preview")
		.wrap("word")
		.role("omp.tool.proc.preview")
		.into()
}

/// omp's `footnoteText`: one quiet final line (key `foot`), role
/// `omp.tool.notice` when it carries a truncation notice, else
/// `omp.tool.stats`.
fn footnote(parts: &[String], notice: bool) -> Option<Node<Msg>> {
	let foot = stats_text(parts)?.key("foot");
	Some(if notice {
		foot.role("omp.tool.notice")
	} else {
		foot
	})
}

/// What a shell call printed, how it exited, whether it still runs, and
/// whether its result is images instead (Claude's image output).
struct Run {
	/// The output.
	output:  String,
	/// The exit code, once it exited.
	exit:    Option<i32>,
	/// Still running (the output follows its tail).
	running: bool,
	/// The result is image content.
	images:  bool,
}

/// The call's output: a client terminal's, else the `_meta` terminal
/// channel's, else Claude's `stdout` / `stderr` (joined like its terminal
/// channel joins them), else the result text unless it failed (a failure's
/// text is the error `node` shows).
fn run(tool: &Tool, cx: &Cx<'_>) -> Run {
	let running = !tool.status.settled();
	let client = tool.content.iter().find_map(|c| match c {
		acp::ToolCallContent::Terminal(t) => (cx.terminal)(&t.terminal_id.0),
		_ => None,
	});
	if let Some((output, exit, running)) = client {
		return Run { output, exit, running, images: false };
	}
	let exit = tool.term.as_ref().and_then(|t| t.exit);
	if let Some(buf) = tool.term.as_ref().filter(|t| !t.output.is_empty()) {
		return Run { output: buf.output.clone(), exit, running, images: false };
	}
	if let Some(response) = tool_response(tool) {
		let part = |key: &str| {
			response
				.get(key)
				.and_then(Value::as_str)
				.filter(|s| !s.is_empty())
		};
		let output = [part("stdout"), part("stderr")]
			.into_iter()
			.flatten()
			.collect::<Vec<_>>()
			.join("\n");
		if !output.is_empty() {
			return Run { output, exit, running, images: false };
		}
	}
	if !tool.images.is_empty() {
		return Run { output: String::new(), exit, running, images: true };
	}
	let output = if tool.term.is_none() && tool.status != ToolStatus::Error {
		output_text(tool).unwrap_or_default()
	} else {
		String::new()
	};
	Run { output, exit, running, images: false }
}

/// omp's `formatBashCommandText`: `cd <dir> && <command>` when the call runs
/// outside the session's directory (Codex `rawInput.cwd` /
/// `terminal_info.cwd`), the command with Codex's `bash -lc` wrapper
/// removed; `…` before the command is known.
fn command_line(tool: &Tool, cx: &Cx<'_>) -> String {
	let command = match input_value(tool, "command") {
		Some(Value::String(s)) if !s.trim().is_empty() => Some(unwrap_shell(s).to_owned()),
		Some(Value::Array(argv)) => {
			let argv: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
			match argv.as_slice() {
				[shell, flag, script] if is_shell(shell) && matches!(*flag, "-lc" | "-c") => {
					Some((*script).to_owned())
				},
				_ if !argv.is_empty() => Some(argv.join(" ")),
				_ => None,
			}
		},
		_ => None,
	}
	.or_else(|| plain_title(tool).filter(|t| !STUB_TITLES.contains(&t.as_str())))
	.unwrap_or_else(|| "…".to_owned());
	let cwd = input(tool, "cwd").or_else(|| {
		tool
			.meta
			.get("terminal_info")
			.and_then(|i| i.get("cwd"))
			.and_then(Value::as_str)
			.filter(|s| !s.is_empty())
	});
	match cwd.map(Path::new) {
		Some(dir) if absolute(dir, cx.cwd) != cx.cwd => {
			format!("cd {} && {command}", display_path(dir, cx.cwd))
		},
		_ => command,
	}
}

/// Whether `program` is a POSIX shell (`bash`, `/bin/zsh`, …).
fn is_shell(program: &str) -> bool {
	matches!(program.rsplit('/').next(), Some("bash" | "zsh" | "sh"))
}

/// `script` of `bash -lc 'script'` (Codex's command wrapper), else
/// `command`.
fn unwrap_shell(command: &str) -> &str {
	let t = command.trim();
	let Some((program, rest)) = t.split_once(' ') else {
		return t;
	};
	if !is_shell(program) {
		return t;
	}
	let Some(script) = rest
		.trim_start()
		.strip_prefix("-lc ")
		.or_else(|| rest.trim_start().strip_prefix("-c "))
	else {
		return t;
	};
	let script = script.trim();
	for q in ['\'', '"'] {
		if let Some(inner) = script.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
			return inner;
		}
	}
	script
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};

	use super::super::testkit::{CWD, all, apply, live, render, tool};

	/// One shell case: updates, the call id, and what its node must show.
	struct Case {
		name:    &'static str,
		updates: Vec<Value>,
		id:      &'static str,
		props:   Vec<(&'static str, Value)>,
		absent:  Vec<&'static str>,
		/// `(kind, role, follow)` of the body's first node.
		body:    Option<(&'static str, &'static str, Option<bool>)>,
		/// Text the first `ansi` must equal.
		output:  Option<&'static str>,
	}

	fn claude_bash() -> Vec<Value> {
		vec![
			json!({"_meta":{"claudeCode":{"toolName":"Bash"},"terminal_info":{"terminal_id":"toolu_01B"}},
				"toolCallId":"toolu_01B","sessionUpdate":"tool_call","name":"Bash",
				"rawInput":{},"status":"pending","title":"Terminal","kind":"execute",
				"content":[{"type":"terminal","terminalId":"toolu_01B"}]}),
			json!({"_meta":{"claudeCode":{"toolName":"Bash"}},"toolCallId":"toolu_01B","sessionUpdate":"tool_call_update",
				"rawInput":{"command":"npm test","description":"Run unit tests","timeout":120000},
				"title":"npm test","kind":"execute","content":[{"type":"terminal","terminalId":"toolu_01B"}]}),
			json!({"_meta":{"terminal_output":{"terminal_id":"toolu_01B","data":"PASS src/a.test.ts\nTests: 3 passed"}},
				"toolCallId":"toolu_01B","sessionUpdate":"tool_call_update"}),
			json!({"_meta":{"claudeCode":{"toolName":"Bash"},"terminal_exit":{"terminal_id":"toolu_01B","exit_code":0,"signal":null}},
				"toolCallId":"toolu_01B","sessionUpdate":"tool_call_update","status":"completed",
				"content":[{"type":"terminal","terminalId":"toolu_01B"}]}),
			json!({"_meta":{"claudeCode":{"toolName":"Bash","toolResponse":{"stdout":"PASS src/a.test.ts\nTests: 3 passed","stderr":"","interrupted":false,"isImage":false,"noOutputExpected":false}}},
				"toolCallId":"toolu_01B","sessionUpdate":"tool_call_update"}),
		]
	}

	fn codex_exec() -> Vec<Value> {
		vec![
			json!({"sessionUpdate":"tool_call","toolCallId":"item_0001","name":"exec_command","kind":"execute","title":"npm test","status":"in_progress","content":[{"type":"terminal","terminalId":"item_0001"}],"rawInput":{"command":"npm test","cwd":"/work/repo"},"_meta":{"terminal_info":{"cwd":"/work/repo","terminal_id":"item_0001"}}}),
			json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0001","_meta":{"terminal_output":{"data":"> repo@1.0.0 test\n> vitest\n\n","terminal_id":"item_0001"}}}),
			json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0001","name":"exec_command","status":"completed","_meta":{"terminal_output":{"data":"PASS  src/a.test.ts\n","terminal_id":"item_0001"},"terminal_exit":{"exit_code":0,"signal":null,"terminal_id":"item_0001"}}}),
		]
	}

	fn cases() -> Vec<Case> {
		let bash = claude_bash();
		let codex = codex_exec();
		vec![
			Case {
				name:    "claude bash settled (8.1)",
				updates: bash.clone(),
				id:      "toolu_01B",
				props:   vec![
					("role", json!("omp.tool.bash")),
					("name", json!("bash")),
					("title", json!("Bash")),
					("target", json!("npm test")),
					("targetKind", json!("command")),
					("lang", json!("bash")),
					("intent", json!("Run unit tests")),
					("status", json!("done")),
					("frame", json!("card")),
					("collapsed", json!(true)),
					("preview", json!({"tail": 10})),
				],
				absent:  vec!["exit", "note", "badges", "age"],
				body:    Some(("ansi", "omp.tool.bash.output", Some(false))),
				output:  Some("PASS src/a.test.ts\nTests: 3 passed"),
			},
			Case {
				name:    "claude bash running follows",
				updates: bash[..3].to_vec(),
				id:      "toolu_01B",
				props:   vec![("status", json!("pending")), ("target", json!("npm test"))],
				absent:  vec!["took"],
				body:    Some(("ansi", "omp.tool.bash.output", Some(true))),
				output:  None,
			},
			Case {
				name:    "claude bash stub before input",
				updates: bash[..1].to_vec(),
				id:      "toolu_01B",
				props:   vec![("target", json!("…")), ("collapsible", json!(false))],
				absent:  vec!["intent"],
				body:    None,
				output:  None,
			},
			Case {
				name:    "claude bash failure: exit chip, output without the exit line",
				updates: vec![
					bash[0].clone(),
					bash[1].clone(),
					json!({"_meta":{"terminal_output":{"terminal_id":"toolu_01B","data":"Exit code 1\nFAIL src/a.test.ts"}},
						"toolCallId":"toolu_01B","sessionUpdate":"tool_call_update"}),
					json!({"_meta":{"claudeCode":{"toolName":"Bash"},"terminal_exit":{"terminal_id":"toolu_01B","exit_code":1,"signal":null}},
						"toolCallId":"toolu_01B","sessionUpdate":"tool_call_update","status":"failed",
						"content":[{"type":"terminal","terminalId":"toolu_01B"}]}),
				],
				id:      "toolu_01B",
				props:   vec![("status", json!("error")), ("exit", json!(1))],
				absent:  vec!["tone"],
				body:    Some(("ansi", "omp.tool.bash.output", Some(false))),
				output:  Some("FAIL src/a.test.ts"),
			},
			Case {
				name:    "claude bash timed out, backgrounded",
				updates: vec![
					bash[0].clone(),
					bash[1].clone(),
					json!({"_meta":{"claudeCode":{"toolName":"Bash","toolResponse":{"stdout":"","stderr":"","interrupted":false,"backgroundTaskId":"b7x","timedOutAfterMs":120000}},"terminal_exit":{"terminal_id":"toolu_01B","exit_code":null,"signal":null}},
						"toolCallId":"toolu_01B","sessionUpdate":"tool_call_update","status":"failed"}),
				],
				id:      "toolu_01B",
				props:   vec![
					("note", json!("timed out")),
					("tone", json!("warning")),
					("badges", json!([{"text":"background","title":"Backgrounded as job b7x"}])),
				],
				absent:  vec!["exit"],
				body:    Some(("text", "", None)),
				output:  None,
			},
			Case {
				name:    "claude bash permission denied (8.18 call, 8.17 result)",
				updates: vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"toolu_17D","name":"Bash","status":"pending",
						"rawInput":{"command":"rm -rf *","description":"Clean"},"title":"rm -rf *","kind":"execute",
						"content":[{"type":"terminal","terminalId":"toolu_17D"}]}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"toolu_17D","status":"failed",
						"content":[{"type":"content","content":{"type":"text","text":"Permission denied: Blocked by rule: Bash(rm -rf *)"}}],
						"_meta":{"claudeCode":{"toolName":"Bash","toolResponse":{"decisionReasonType":"rule","decisionReason":"Blocked by rule: Bash(rm -rf *)","message":"Blocked by rule: Bash(rm -rf *)"}}}}),
				],
				id:      "toolu_17D",
				props:   vec![
					("status", json!("error")),
					("tone", json!("error")),
					("target", json!("rm -rf *")),
				],
				absent:  vec!["exit"],
				body:    Some(("text", "omp.tool.error", None)),
				output:  None,
			},
			Case {
				name:    "codex exec_command (13.1): cwd prefix, streamed output",
				updates: codex,
				id:      "item_0001",
				props:   vec![
					("role", json!("omp.tool.bash")),
					("title", json!("Bash")),
					("target", json!("cd /work/repo && npm test")),
					("lang", json!("bash")),
					("status", json!("done")),
					("preview", json!({"tail": 10})),
				],
				absent:  vec!["exit", "intent"],
				body:    Some(("ansi", "omp.tool.bash.output", Some(false))),
				output:  Some("> repo@1.0.0 test\n> vitest\n\nPASS  src/a.test.ts"),
			},
			Case {
				name:    "codex exec_command running in the session cwd",
				updates: vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_0009","name":"exec_command","kind":"execute","title":"cargo build","status":"in_progress","content":[{"type":"terminal","terminalId":"item_0009"}],"rawInput":{"command":"/bin/zsh -lc 'cargo build'","cwd":CWD},"_meta":{"terminal_info":{"cwd":CWD,"terminal_id":"item_0009"}}}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0009","_meta":{"terminal_output":{"data":"Compiling app\n","terminal_id":"item_0009"}}}),
				],
				id:      "item_0009",
				props:   vec![("target", json!("cargo build")), ("status", json!("running"))],
				absent:  vec!["took"],
				body:    Some(("ansi", "omp.tool.bash.output", Some(true))),
				output:  Some("Compiling app"),
			},
			Case {
				name:    "codex user shell failing: exit chip, no output note",
				updates: vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_0010","kind":"execute","title":"false","status":"in_progress","content":[{"type":"terminal","terminalId":"item_0010"}],"rawInput":{"command":"false","cwd":CWD},"_meta":{"terminal_info":{"cwd":CWD,"terminal_id":"item_0010"}}}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0010","status":"failed","_meta":{"terminal_exit":{"exit_code":2,"signal":null,"terminal_id":"item_0010"}}}),
				],
				id:      "item_0010",
				props:   vec![
					("role", json!("omp.tool.bash")),
					("exit", json!(2)),
					("status", json!("error")),
				],
				absent:  vec!["tone"],
				body:    Some(("text", "", None)),
				output:  None,
			},
			Case {
				name:    "codex write_stdin is a proc stdin",
				updates: vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_0011","name":"write_stdin","kind":"execute","title":"python3","status":"in_progress","content":[{"type":"terminal","terminalId":"item_0011"}],"rawInput":{"command":"python3","cwd":CWD},"_meta":{"terminal_info":{"cwd":CWD,"terminal_id":"item_0011"}}}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0011","_meta":{"terminal_output":{"data":"\nprint(1)\n","terminal_id":"item_0011"}}}),
					json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0011","_meta":{"terminal_output":{"data":"1\n","terminal_id":"item_0011"}}}),
				],
				id:      "item_0011",
				props:   vec![
					("role", json!("omp.tool.proc")),
					("title", json!("Proc stdin")),
					("target", json!("python3")),
					("targetKind", json!("command")),
					("status", json!("running")),
				],
				absent:  vec![],
				body:    Some(("ansi", "omp.tool.proc.log", Some(true))),
				output:  Some("\nprint(1)\n1"),
			},
			Case {
				name:    "claude BashOutput (tagged text)",
				updates: vec![
					json!({"_meta":{"claudeCode":{"toolName":"BashOutput"}},"toolCallId":"toolu_20O","sessionUpdate":"tool_call","name":"BashOutput",
						"rawInput":{"bash_id":"bash_1"},"status":"pending","title":"BashOutput","kind":"other"}),
					json!({"_meta":{"claudeCode":{"toolName":"BashOutput"}},"toolCallId":"toolu_20O","sessionUpdate":"tool_call_update","status":"completed",
						"rawOutput":"<status>running</status>\n\n<stdout>\nwatching…\nbuilt in 3ms\n</stdout>\n\n<timestamp>2026-10-09T02:00:00Z</timestamp>",
						"content":[{"type":"content","content":{"type":"text","text":"<status>running</status>"}}]}),
				],
				id:      "toolu_20O",
				props:   vec![
					("role", json!("omp.tool.proc")),
					("title", json!("Proc")),
					("target", json!("bash_1")),
					("meta", json!(["running"])),
					("status", json!("done")),
				],
				absent:  vec!["exit"],
				body:    Some(("ansi", "omp.tool.proc.log", Some(true))),
				output:  Some("watching…\nbuilt in 3ms"),
			},
			Case {
				name:    "claude TaskOutput (structured): job row, exit, log",
				updates: vec![
					json!({"_meta":{"claudeCode":{"toolName":"TaskOutput"}},"toolCallId":"toolu_21T","sessionUpdate":"tool_call","name":"TaskOutput",
						"rawInput":{"task_id":"b7x","block":true},"status":"pending","title":"TaskOutput","kind":"other"}),
					json!({"_meta":{"claudeCode":{"toolName":"TaskOutput","toolResponse":{"retrieval_status":"success","task":{"task_id":"b7x","task_type":"local_bash","status":"failed","description":"npm run e2e","output":"1 failing\n","exitCode":1}}}},
						"toolCallId":"toolu_21T","sessionUpdate":"tool_call_update","status":"completed"}),
				],
				id:      "toolu_21T",
				props:   vec![
					("target", json!("b7x")),
					("meta", json!(["failed"])),
					("exit", json!(1)),
				],
				absent:  vec![],
				body:    Some(("list", "", None)),
				output:  Some("1 failing"),
			},
			Case {
				name:    "claude KillShell",
				updates: vec![
					json!({"_meta":{"claudeCode":{"toolName":"KillShell"}},"toolCallId":"toolu_22K","sessionUpdate":"tool_call","name":"KillShell",
						"rawInput":{"shell_id":"bash_1"},"status":"pending","title":"KillShell","kind":"other"}),
					json!({"_meta":{"claudeCode":{"toolName":"KillShell"}},"toolCallId":"toolu_22K","sessionUpdate":"tool_call_update","status":"completed",
						"rawOutput":"{\"message\":\"Successfully killed shell: bash_1 (npm run dev)\",\"shell_id\":\"bash_1\"}",
						"content":[{"type":"content","content":{"type":"text","text":"Successfully killed shell: bash_1 (npm run dev)"}}]}),
				],
				id:      "toolu_22K",
				props:   vec![
					("role", json!("omp.tool.proc")),
					("title", json!("Proc kill")),
					("target", json!("bash_1")),
					("tone", json!("warning")),
				],
				absent:  vec![],
				body:    Some(("text", "omp.tool.proc.preview", None)),
				output:  None,
			},
		]
	}

	#[test]
	fn shell_shapes() {
		for case in cases() {
			let mut t = live();
			apply(&mut t, &case.updates);
			let nodes = render(&t);
			let n = tool(&nodes, case.id);
			let props = n.props();
			for (key, want) in &case.props {
				assert_eq!(props.get(*key), Some(want), "{}: prop {key} in {props:?}", case.name);
			}
			for key in &case.absent {
				assert!(!props.contains_key(*key), "{}: unexpected {key} in {props:?}", case.name);
			}
			let first = n.child_nodes().first();
			match case.body {
				None => assert!(first.is_none(), "{}: unexpected body", case.name),
				Some((kind, role, follow)) => {
					let first = first.unwrap_or_else(|| panic!("{}: no body", case.name));
					assert_eq!(first.kind(), kind, "{}", case.name);
					let got = first
						.props()
						.get("role")
						.and_then(Value::as_str)
						.unwrap_or("");
					assert_eq!(got, role, "{}", case.name);
					if let Some(follow) = follow {
						assert_eq!(first.props().get("follow"), Some(&json!(follow)), "{}", case.name);
					}
				},
			}
			if let Some(output) = case.output {
				let ansi = all(n, "ansi");
				let text = ansi
					.first()
					.and_then(|a| a.props().get("text"))
					.and_then(Value::as_str);
				assert_eq!(text, Some(output), "{}", case.name);
			}
		}
	}
}
