//! Code that ran, in omp's eval shape (`eval.tsx`): `eval` (`OpenCode`'s
//! `execute`, a script calling its tools) and the cells of a notebook a call
//! read. Both are run boxes (`omp.run`): the code, what it printed under it.

use serde_json::Value;
use tern_sdk::ui::{self, BadgeSpec, Node, Span};

use super::{Card, Clamp, Cx, args_summary, content_body, files, input, output_text, reported};
use crate::{
	model::{Tool, ToolStatus},
	msg::Msg,
};

/// The collapsed clamps of a box's code and of its output, as omp's.
const INPUT_LINES: u32 = 6;
const OUTPUT_LINES: u32 = 10;

/// Characters of a nested call's arguments.
const ARGS_CHARS: usize = 80;

/// omp's eval card: a JavaScript run box of the script, its output, a line
/// for each tool it called and the foot; the files those changed after it.
pub(super) fn eval(tool: &Tool, cx: &Cx<'_>) -> Card {
	let mut card = Card::new(stencil_i18n::tr!("view_tools_eval.run_code").into_owned(), "text");
	card
		.badges
		.push(BadgeSpec { text: "js".into(), tone: None, title: None });
	card.preview = Some(Clamp::Children);
	let Some(source) = input(tool, "code") else {
		return card;
	};
	let mut parts = vec![code(source, "javascript").into()];
	let output = (tool.status != ToolStatus::Error)
		.then(|| output_text(tool))
		.flatten();
	if let Some(output) = &output {
		card.copies = true;
		parts.push(printed(output, "output".to_owned()));
	}
	let calls = reported(tool, "toolCalls").and_then(Value::as_array);
	let calls: Vec<Node<Msg>> = calls
		.into_iter()
		.flatten()
		.enumerate()
		.filter_map(|(i, call)| nested(i, call))
		.collect();
	if !calls.is_empty() {
		parts.push(
			ui::col()
				.key("calls")
				.role("omp.run.status")
				.gap("none")
				.children(calls)
				.into(),
		);
	}
	parts.push(foot(tool, cx));
	card
		.body
		.push(run_box("run".to_owned(), tool.status == ToolStatus::Error, parts));
	if !tool.images.is_empty() {
		card.body.extend(content_body(tool));
	}
	card.body.extend(files::reported_diffs(tool, cx));
	card
}

/// A tool the script called: its name, its arguments, a failure in red.
fn nested(index: usize, call: &Value) -> Option<Node<Msg>> {
	let name = call.get("tool")?.as_str()?;
	let failed = call.get("status").and_then(Value::as_str) == Some("error");
	let mut row = ui::row()
		.key(format!("call{index}"))
		.role("omp.tool.eval.status")
		.child(
			ui::icon(if failed { "x-circle" } else { "check" })
				.key("icon")
				.role("omp.tool.eval.status.icon"),
		)
		.child(ui::text(name).key("verb").role("omp.tool.eval.status.verb"));
	if failed {
		row = row.tone("error");
	}
	if let Some(args) = call.get("input").and_then(|i| args_summary(i, ARGS_CHARS)) {
		row = row.child(
			ui::text(Span::new(args))
				.key("target")
				.role("omp.tool.eval.status.target")
				.lines(1_u32)
				.truncate("end"),
		);
	}
	Some(row.into())
}

/// The box's foot: how the script ended and how long it ran.
fn foot(tool: &Tool, cx: &Cx<'_>) -> Node<Msg> {
	let (word, tone) = match tool.status {
		ToolStatus::Pending | ToolStatus::Running => {
			(stencil_i18n::tr!("view_tools_shell.running"), "pending")
		},
		ToolStatus::Done => (stencil_i18n::tr!("view_tools_shell.done"), "success"),
		ToolStatus::Error => (stencil_i18n::tr!("view_tools_shell.failed"), "error"),
		ToolStatus::Cancelled => (stencil_i18n::tr!("view_tools_shell.cancelled"), "muted"),
	};
	let ms = |ms: u64| i64::try_from(ms).unwrap_or(i64::MAX);
	let time = ui::elapsed().role("omp.run.time");
	let time = match tool.took {
		Some(took) if tool.status.settled() => time.age(ms(took)).stopped(took),
		_ => time.age(ms(cx.now.saturating_sub(tool.started))),
	};
	ui::row()
		.key("foot")
		.role("omp.run.foot")
		.gap("sm")
		.align("center")
		.child(
			ui::text(Span::new(word.into_owned()))
				.role("omp.run.state")
				.tone(tone),
		)
		.child(time)
		.into()
}

/// A run box.
fn run_box(key: String, failed: bool, parts: Vec<Node<Msg>>) -> Node<Msg> {
	let mut run = ui::col()
		.key(key)
		.role("omp.run")
		.gap("none")
		.children(parts);
	if failed {
		run = run.tone("error");
	}
	run.into()
}

/// A box's code.
fn code(source: &str, lang: &str) -> ui::Code<Msg> {
	ui::code(source.trim_end())
		.key("input")
		.role("omp.tool.eval.input")
		.lang(lang)
		.prop("preview", serde_json::json!({ "lines": INPUT_LINES }))
}

/// What a box's code printed.
fn printed(text: &str, key: String) -> Node<Msg> {
	ui::ansi(text.trim_end())
		.key(key)
		.role("omp.tool.eval.output")
		.follow(true)
		.preview(OUTPUT_LINES)
		.into()
}

/// A cell of a notebook.
#[derive(Default)]
pub(super) struct Cell {
	/// Its id.
	id:       Option<String>,
	/// It is Markdown, not code.
	markdown: bool,
	/// Its language.
	lang:     Option<String>,
	/// Its text.
	source:   String,
	/// What running it left, each with whether it is an error.
	outputs:  Vec<(String, bool)>,
}

impl Cell {
	/// A cell of Claude's `NotebookCellSource`s or of a notebook's own JSON:
	/// `source` and an output's `text` are a string or its lines.
	pub(super) fn of(cell: &Value) -> Option<Self> {
		let lines = |v: &Value| match v {
			Value::String(s) => Some(s.clone()),
			Value::Array(parts) => Some(parts.iter().filter_map(Value::as_str).collect()),
			_ => None,
		};
		let field = |keys: [&str; 2]| {
			keys
				.into_iter()
				.find_map(|key| cell.get(key)?.as_str())
				.map(str::to_owned)
		};
		let outputs = cell.get("outputs").and_then(Value::as_array);
		Some(Self {
			id:       field(["cell_id", "id"]),
			markdown: field(["cellType", "cell_type"]).as_deref() == Some("markdown"),
			lang:     field(["language", "language"]),
			source:   lines(cell.get("source")?)?,
			outputs:  outputs
				.into_iter()
				.flatten()
				.filter_map(|o| {
					let text = o
						.get("text")
						.or_else(|| o.pointer("/data/text~1plain"))
						.and_then(lines)?;
					let error = o.get("output_type").and_then(Value::as_str) == Some("error");
					(!text.trim().is_empty()).then_some((text, error))
				})
				.collect(),
		})
	}

	/// The cells of the text Claude gives its model, which is all a replayed
	/// read has: `<cell id="a"><cell_type>markdown</cell_type>…</cell id="a">`,
	/// a cell's outputs after it.
	pub(super) fn of_text(text: &str) -> Option<Vec<Self>> {
		let mut rest = text.trim_start();
		let mut cells: Vec<Self> = Vec::new();
		rest.starts_with("<cell id=\"").then_some(())?;
		while let Some((before, after)) = rest.split_once("<cell id=\"") {
			if let Some(last) = cells.last_mut() {
				last.printed(before);
			}
			let (id, after) = after.split_once("\">")?;
			let (mut source, after) = after.split_once(&format!("</cell id=\"{id}\">"))?;
			let mut cell = Self { id: Some(id.to_owned()), ..Self::default() };
			for (open, close) in [("<cell_type>", "</cell_type>"), ("<language>", "</language>")] {
				let Some((value, body)) = source.strip_prefix(open).and_then(|s| s.split_once(close))
				else {
					continue;
				};
				if open == "<cell_type>" {
					cell.markdown = value == "markdown";
				} else {
					cell.lang = Some(value.to_owned());
				}
				source = body;
			}
			source.clone_into(&mut cell.source);
			cells.push(cell);
			rest = after;
		}
		if let Some(last) = cells.last_mut() {
			last.printed(rest);
		}
		Some(cells)
	}

	/// Adds what the text form has after a cell; it doesn't mark errors.
	fn printed(&mut self, text: &str) {
		let text = text.trim_matches('\n');
		if !text.trim().is_empty() {
			self.outputs.push((text.to_owned(), false));
		}
	}

	/// The cell as `Markdown`, or a run box of its code (titled `cell <id>`)
	/// and outputs; the code alone when it left none.
	pub(super) fn node(&self, index: usize) -> Node<Msg> {
		let key = format!("cell{index}");
		if self.markdown {
			return ui::md(self.source.as_str()).key(key).into();
		}
		let mut code = code(&self.source, self.lang.as_deref().unwrap_or("python"));
		if let Some(id) = &self.id {
			code = code.title(stencil_i18n::tr!("view_tools_files.cell", id = id.as_str()));
		}
		if self.outputs.is_empty() {
			return code.key(key).into();
		}
		let mut parts = vec![code.into()];
		parts.extend(
			self
				.outputs
				.iter()
				.enumerate()
				.map(|(i, (text, _))| printed(text, format!("output{i}"))),
		);
		run_box(key, self.outputs.iter().any(|(_, error)| *error), parts)
	}
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};
	use tern_sdk::ui::Node;

	use super::super::testkit::{all, apply, live, render, tool};
	use crate::msg::Msg;

	/// Each run box's `(code, outputs, tone)` under `n`.
	fn runs(n: &Node<Msg>) -> Vec<(String, Vec<String>, Value)> {
		let text = |n: &Node<Msg>| n.props()["text"].as_str().unwrap_or("").to_owned();
		all(n, "col")
			.into_iter()
			.filter(|c| c.props()["role"] == "omp.run")
			.map(|c| {
				let outputs = all(c, "ansi").into_iter().map(text).collect();
				let tone = c.props().get("tone").cloned().unwrap_or_default();
				(text(all(c, "code")[0]), outputs, tone)
			})
			.collect()
	}

	/// claude-agent-acp's read of a run notebook, live and as it replays.
	#[test]
	fn a_notebooks_cells_show_what_they_printed_live_and_on_replay() {
		let call = |id: &str, meta: Value, status: &str| {
			json!({"sessionUpdate": "tool_call", "toolCallId": id, "name": "Read", "kind": "read",
				"title": "Read demo.ipynb", "status": status, "_meta": {"claudeCode": meta},
				"rawInput": {"file_path": "/work/app/demo.ipynb"}})
		};
		let text = "```\n<cell id=\"intro\"><cell_type>markdown</cell_type># Demo</cell \
		            id=\"intro\">\n<cell id=\"sum\">1 + 1</cell id=\"sum\">\n\n2\n<cell \
		            id=\"err\">print('hi')\n1/0</cell id=\"err\">\n\nhi\n\n\nZeroDivisionError: \
		            division by zero\n```";
		let response = json!({"type": "notebook", "file": {"filePath": "/work/app/demo.ipynb", "cells": [
			{"cellType": "markdown", "source": "# Demo", "cell_id": "intro"},
			{"cellType": "code", "source": "1 + 1", "cell_id": "sum", "language": "python",
				"outputs": [{"output_type": "execute_result", "text": "2"}]},
			{"cellType": "code", "source": "print('hi')\n1/0", "cell_id": "err", "language": "python",
				"outputs": [{"output_type": "stream", "text": "hi\n"},
					{"output_type": "error", "text": "ZeroDivisionError: division by zero"}]}]}});
		let mut t = live();
		apply(&mut t, &[
			call("live", json!({"toolName": "Read", "toolResponse": response}), "completed"),
			json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "and"}}),
			call("replay", json!({"toolName": "Read"}), "pending"),
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "replay", "status": "completed",
				"content": [{"type": "content", "content": {"type": "text", "text": text}}]}),
		]);
		let nodes = render(&t);
		let live = tool(&nodes, "live");
		assert_eq!(runs(live), [
			("1 + 1".to_owned(), vec!["2".to_owned()], Value::Null),
			(
				"print('hi')\n1/0".to_owned(),
				vec!["hi".to_owned(), "ZeroDivisionError: division by zero".to_owned()],
				json!("error")
			),
		]);
		let replay = tool(&nodes, "replay");
		assert_eq!(all(replay, "md").len(), 1);
		let shown = runs(replay);
		assert_eq!(shown.len(), 2);
		assert_eq!((shown[0].0.as_str(), shown[0].1[0].as_str()), ("1 + 1", "2"));
		assert!(shown[1].1[0].ends_with("ZeroDivisionError: division by zero"));
	}

	/// opencode 2.4.0's code mode.
	#[test]
	fn a_script_shows_its_code_result_and_the_tools_it_called() {
		let mut t = live();
		apply(&mut t, &[
			json!({"sessionUpdate": "tool_call", "toolCallId": "x", "name": "execute", "title": "execute",
				"kind": "other", "status": "pending", "rawInput": {}}),
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "x", "status": "in_progress", "kind": "other",
				"title": "execute", "rawInput": {"code": "return search(\"todo\")"}}),
			json!({"sessionUpdate": "tool_call_update", "toolCallId": "x", "status": "completed",
				"content": [{"type": "content", "content": {"type": "text", "text": "[]"}}],
				"rawOutput": {"metadata": {"toolCalls": [{"tool": "search", "status": "completed",
					"input": {"query": "todo"}}], "truncated": false}}}),
		]);
		let nodes = render(&t);
		let card = tool(&nodes, "x");
		assert_eq!(card.props()["role"], "omp.tool.eval");
		assert_eq!(runs(card), [(
			"return search(\"todo\")".to_owned(),
			vec!["[]".to_owned()],
			Value::Null
		)]);
		let calls = all(card, "row")
			.into_iter()
			.filter(|r| r.props()["role"] == "omp.tool.eval.status")
			.count();
		assert_eq!(calls, 1);
		assert!(all(card, "json").is_empty());
	}
}
