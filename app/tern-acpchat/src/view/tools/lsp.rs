//! Diagnostics in omp's look (`lsp.tsx`, `file-diagnostics.tsx`): what an
//! IDE's MCP server lists (Claude's `mcp__ide__getDiagnostics` and any call
//! answering in its shape) as an `lsp` card, and what a language server found
//! in the files a call edited as a section of that call's card.

use std::{
	collections::HashSet,
	path::{Path, PathBuf},
};

use serde_json::Value;
use tern_sdk::ui::{self, BadgeSpec, Node, Span};

use super::{
	Card, Clamp, Cx, display_path, edited, file_href, generic, input, line_href, note_text,
};
use crate::{
	model::{Tool, ToolStatus},
	msg::Msg,
	transcript::local_path,
};

/// Most problems a card lists.
const LISTED: usize = 20;
/// The lines a folded diagnostics card shows (omp's `PREVIEW_LINES`).
const PREVIEW_LINES: u32 = 8;

/// How bad a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Severity {
	Error,
	Warning,
	Info,
	Hint,
}

impl Severity {
	/// The severity of an LSP `severity`: 1 to 4, or its name.
	fn parse(value: Option<&Value>) -> Self {
		match value {
			Some(Value::Number(n)) => match n.as_u64() {
				Some(1) => Self::Error,
				Some(2) => Self::Warning,
				Some(4) => Self::Hint,
				_ => Self::Info,
			},
			Some(Value::String(s)) => match s.to_ascii_lowercase().as_str() {
				"error" => Self::Error,
				"warning" | "warn" => Self::Warning,
				"hint" => Self::Hint,
				_ => Self::Info,
			},
			_ => Self::Info,
		}
	}

	/// Its icon and tone, as omp's.
	const fn look(self) -> (&'static str, &'static str) {
		match self {
			Self::Error => ("x-circle", "error"),
			Self::Warning => ("warn", "warning"),
			Self::Info => ("info", "info"),
			Self::Hint => ("info", "muted"),
		}
	}
}

/// A line of a diagnostics list.
struct Row<'a> {
	severity: Severity,
	/// The file, when the row names it.
	path:     Option<&'a Path>,
	/// Where the location links to.
	file:     &'a Path,
	line:     u64,
	col:      u64,
	message:  &'a str,
	/// What found it and its code for it.
	finder:   [Option<&'a str>; 2],
}

impl Row<'_> {
	/// omp's row: icon · location, linked when it names the file · message
	/// and its finder.
	fn node(&self, key: String, cx: &Cx<'_>) -> Node<Msg> {
		let (icon, tone) = self.severity.look();
		let place = format!("{}:{}", self.line, self.col);
		// Tern puts a file's icon before its link: a bare `9:14` takes none.
		let at = match self.path {
			// The link's tooltip has the whole path, which would leave a phone
			// no room for the message.
			Some(path) => {
				let href = line_href(file_href(self.file, cx.cwd), Some(self.line));
				let name = path.file_name().unwrap_or(path.as_os_str());
				Span::new(format!("{}:{place}", name.display())).href(href)
			},
			None => Span::new(place),
		};
		let message = self
			.message
			.split_whitespace()
			.collect::<Vec<_>>()
			.join(" ");
		let mut message = vec![Span::new(message)];
		let finder: Vec<&str> = self.finder.into_iter().flatten().collect();
		if !finder.is_empty() {
			message.push(Span::new(format!(" ({})", finder.join(" "))).style("muted"));
		}
		ui::row()
			.key(key)
			.role("omp.tool.diagnostic")
			.child(ui::icon(icon).key("icon").tone(tone))
			.child(
				ui::text(at.style("muted"))
					.key("at")
					.lines(1_u32)
					.shrink(0.0),
			)
			.child(ui::text(message).key("message").wrap("word").shrink(1.0))
			.into()
	}
}

/// The line under a list of `total` that shows only the first [`LISTED`].
fn more(total: usize) -> Option<Node<Msg>> {
	(total > LISTED)
		.then(|| note_text(stencil_i18n::tr!("counts.more_problems", count = total - LISTED)))
}

/// The head's chips: how many errors and warnings.
fn badges(card: &mut Card, errors: usize, warnings: usize) {
	let mut chip = |text: String, tone: &str| {
		card
			.badges
			.push(BadgeSpec { text, tone: Some(tone.into()), title: None });
	};
	if errors > 0 {
		chip(stencil_i18n::tr!("counts.errors", count = errors), "error");
	}
	if warnings > 0 {
		chip(stencil_i18n::tr!("counts.warnings", count = warnings), "warning");
	}
}

// ---------------------------------------------------------------------------
// A listed result
// ---------------------------------------------------------------------------

/// The files of a diagnostics result: `[{uri, diagnostics: [{message,
/// severity, range, source?, code?}]}]`, bare or as an object's
/// `diagnostics`; `None` for anything else.
fn files(tool: &Tool) -> Option<Value> {
	let listed = |value: &Value| {
		let files = value.as_array()?;
		files
			.iter()
			.all(|f| {
				f.get("uri").is_some_and(Value::is_string)
					&& f.get("diagnostics").is_some_and(Value::is_array)
			})
			.then(|| value.clone())
	};
	let find = |value: &Value| listed(value).or_else(|| listed(value.get("diagnostics")?));
	if let Some(text) = generic::text(tool) {
		return find(&serde_json::from_str(text.trim()).ok()?);
	}
	find(generic::structured(tool)?)
}

/// Whether `tool` is one whose job is listing diagnostics.
fn named(tool: &Tool) -> bool {
	let name = tool.name.rsplit("__").next().unwrap_or(&tool.name);
	matches!(name, "getDiagnostics" | "get_diagnostics" | "diagnostics")
}

/// Whether [`diagnostics`] draws `tool`: it answered with some, or is called
/// for them and hasn't failed or answered otherwise.
pub(super) fn reports(tool: &Tool) -> bool {
	match tool.status {
		ToolStatus::Done => {
			files(tool).is_some_and(|f| named(tool) || f.as_array().is_some_and(|f| !f.is_empty()))
		},
		_ => named(tool),
	}
}

/// omp's `lsp` card: `Diagnostics` · the file asked about, how many errors
/// and warnings, a row for each worst first. Rows name their files when there
/// are several or the head doesn't.
pub(super) fn diagnostics(tool: &Tool, cx: &Cx<'_>) -> Card {
	let mut card = Card::new(stencil_i18n::tr!("view_tools_files.diagnostics").into_owned(), "path");
	card.inline = true;
	card.preview = Some(Clamp::Lines(PREVIEW_LINES));
	let args = super::args(tool);
	let asked = ["uri", "path", "file_path"]
		.into_iter()
		.find_map(|key| args?.get(key)?.as_str())
		.or_else(|| input(tool, "uri"))
		.map(path_of);
	if let Some(path) = &asked {
		card.target = Some(display_path(path, cx.cwd));
		card.href = Some(file_href(path, cx.cwd));
	}
	if tool.status != ToolStatus::Done {
		return card;
	}
	let listed = files(tool).unwrap_or(Value::Null);
	let paths: Vec<(PathBuf, &[Value])> = listed
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|f| {
			let found = f.get("diagnostics")?.as_array()?;
			Some((path_of(f.get("uri")?.as_str()?), found.as_slice()))
		})
		.collect();
	let several = asked.is_none()
		|| paths
			.iter()
			.filter(|(_, found)| !found.is_empty())
			.map(|(path, _)| path)
			.collect::<HashSet<_>>()
			.len()
			> 1;
	let mut rows: Vec<Row<'_>> = paths
		.iter()
		.flat_map(|(path, found)| {
			found.iter().filter_map(move |d| {
				let start = d.pointer("/range/start");
				// LSP counts from 0.
				let place = |key: &str| start.and_then(|s| s.get(key)?.as_u64()).unwrap_or(0) + 1;
				Some(Row {
					severity: Severity::parse(d.get("severity")),
					path:     several.then_some(path.as_path()),
					file:     path,
					line:     place("line"),
					col:      place("character"),
					message:  d.get("message")?.as_str()?,
					finder:   ["source", "code"].map(|key| d.get(key).and_then(Value::as_str)),
				})
			})
		})
		.collect();
	rows.sort_by_key(|row| row.severity);
	let count = |severity| rows.iter().filter(|row| row.severity == severity).count();
	let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
	badges(&mut card, errors, warnings);
	if errors > 0 {
		card.tone = Some("error");
	} else if warnings > 0 {
		card.tone = Some("warning");
	}
	if rows.is_empty() {
		card.meta.push(
			stencil_i18n::tr!("view_tools_lsp.no_problems")
				.into_owned()
				.into(),
		);
		return card;
	}
	card.body = rows
		.iter()
		.take(LISTED)
		.enumerate()
		.map(|(i, row)| row.node(format!("problem{i}"), cx))
		.collect();
	card.body.extend(more(rows.len()));
	card
}

/// The path of a `file://` URI, or the path it already is.
fn path_of(uri: &str) -> PathBuf {
	local_path(uri).map_or_else(|| PathBuf::from(uri), PathBuf::from)
}

// ---------------------------------------------------------------------------
// After an edit
// ---------------------------------------------------------------------------

/// omp's late diagnostics: what a language server found wrong with the files
/// `tool` edited, as a count chip in `card`'s head and a `section` (role
/// `omp.tool.diagnostics`) of rows under its diff. Rows of an edit of several
/// files name theirs. Nothing found, nothing added.
pub(super) fn problems(card: &mut Card, tool: &Tool, cx: &Cx<'_>) {
	if tool.problems.is_empty() {
		return;
	}
	let files = edited(tool, cx.cwd);
	let mut found: Vec<_> = tool
		.problems
		.iter()
		.flat_map(|(path, problems)| problems.iter().map(move |problem| (path, problem)))
		.collect();
	// Files are answered for in any order; each one's come in its own.
	found
		.sort_by_key(|(path, problem)| (!problem.error, files.iter().position(|file| file == *path)));
	let total = found.len();
	let errors = found.iter().filter(|(_, problem)| problem.error).count();
	if errors > 0 {
		card.tone = Some("error");
		badges(card, errors, 0);
	} else {
		badges(card, 0, total);
	}
	let several = files.len() > 1;
	let rows = found
		.into_iter()
		.take(LISTED)
		.enumerate()
		.map(|(i, (path, problem))| {
			let row = Row {
				severity: if problem.error {
					Severity::Error
				} else {
					Severity::Warning
				},
				path:     several.then_some(path.as_path()),
				file:     path,
				line:     u64::from(problem.line),
				col:      u64::from(problem.col),
				message:  &problem.message,
				finder:   [problem.source.as_deref(), problem.code.as_deref()],
			};
			row.node(format!("problem{i}"), cx)
		});
	let section = ui::section()
		.key("problems")
		.role("omp.tool.diagnostics")
		.head(Span::new(stencil_i18n::tr!("view_tools_files.diagnostics")).style("muted"))
		.children(rows)
		.children(more(total));
	card.body.push(section.into());
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};

	use super::super::testkit::{CWD, all, apply, live, render, tool};

	fn call(id: &str, name: &str, input: Value, result: &str) -> Value {
		json!({"sessionUpdate": "tool_call", "toolCallId": id, "name": name, "title": name, "kind": "other",
			"status": "completed", "rawInput": input,
			"rawOutput": [{"type": "text", "text": result}],
			"content": [{"type": "content", "content": {"type": "text", "text": result}}],
			"_meta": {"claudeCode": {"toolName": name}}})
	}

	#[test]
	fn an_ides_diagnostics_are_rows_worst_first() {
		let uri = format!("file://{CWD}/src/a.rs");
		let at = |line: u64| json!({"start": {"line": line, "character": 4}, "end": {"line": line, "character": 9}});
		let found = json!([{"uri": uri, "diagnostics": [
			{"message": "unused import", "severity": "Warning", "range": at(11), "source": "rustc"},
			{"message": "mismatched\n types", "severity": "Error", "range": at(141), "source": "rustc", "code": "E0308"}]}]);
		let mut t = live();
		apply(&mut t, &[
			call("one", "mcp__ide__getDiagnostics", json!({"uri": uri}), &found.to_string()),
			call("none", "mcp__ide__getDiagnostics", json!({}), "[]"),
			call("other", "mcp__tasks__list", json!({}), "[]"),
		]);
		let nodes = render(&t);
		let card = tool(&nodes, "one");
		let p = card.props();
		assert_eq!((&p["role"], &p["target"]), (&json!("omp.tool.lsp"), &json!("src/a.rs")));
		assert_eq!(
			p["badges"],
			json!([{"text": "1 error", "tone": "error"}, {"text": "1 warning", "tone": "warning"}])
		);
		let rows: Vec<Vec<String>> = all(card, "row")
			.into_iter()
			.map(|row| {
				all(row, "text")
					.iter()
					.map(|t| {
						let spans = t.props()["spans"].as_array().cloned().unwrap_or_default();
						spans.iter().filter_map(|s| s["t"].as_str()).collect()
					})
					.collect()
			})
			.collect();
		assert_eq!(rows, [["142:5", "mismatched types (rustc E0308)"], [
			"12:5",
			"unused import (rustc)"
		]]);
		assert!(all(card, "json").is_empty());
		assert_eq!(tool(&nodes, "none").props()["meta"], json!(["no problems"]));
		assert_eq!(tool(&nodes, "other").props()["role"], "omp.tool.mcp__tasks__list");
	}
}
