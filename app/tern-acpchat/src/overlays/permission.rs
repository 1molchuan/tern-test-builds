//! The permission sheet for `session/request_permission` (← Hermes
//! `prompts.tsx` approval), docked over the composer: the tool's title, its
//! command or diff, and the agent's options as the buttons of the action row
//! under them, so a long command never scrolls them away: rejects first,
//! then allows, the default last. Enter
//! picks the default (the first `allow_once`, else `allow_always`), Esc the
//! first `reject_once` (else cancels), digits a button left to right.
//!
//! Its node also says what is asked in full ([`Told`]), for whoever answers it
//! without the sheet in view.

use std::{borrow::Cow, path::Path};

use serde::Serialize;
use serde_json::Value;
use stencil_acp::acp;
use tern_sdk::{Key, Node, ui};

use crate::{
	model::Tool,
	msg::Msg,
	overlay::{Action, Button, Effect, Overlay, Step, actions_row, digit, key_once},
	view::tools::{diff_text, lang_of},
};

/// What a permission sheet's key starts with (one shows at a time; the rest
/// queue).
const KEY: &str = "permission";

/// The most bytes [`Told`] tells of a request.
const TOLD_MAX: usize = 64 << 10;

/// What a request asks for, in full: the sheet's `request` prop. Tern reads it
/// (`tern::attention::request`) to show an approval outside the chat, and lets
/// nobody allow there what it is not told completely.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct Told {
	/// Which request, unlike any other of this chat.
	id:       String,
	/// The tool's title.
	title:    String,
	/// The command, the changes and every other input of the tool.
	text:     String,
	/// Whether that is all of it: none was left out, cut or never given.
	complete: bool,
	/// Which of the sheet's buttons allow this one request and no more, by the
	/// last part of their ids: their labels are the agent's own words.
	once:     Vec<String>,
}

impl Told {
	/// What `request`, of the sheet `key`, asks for under `title`.
	fn of(key: &str, title: &str, request: &acp::RequestPermissionRequest) -> Self {
		let (mut text, mut complete) = told(&request.tool_call.fields);
		if title.len() + text.len() > TOLD_MAX {
			complete = false;
			text.truncate(text.floor_char_boundary(TOLD_MAX));
		}
		Self {
			id: format!("{:x}-{key}", std::process::id()),
			title: title[..title.floor_char_boundary(TOLD_MAX)].to_owned(),
			text,
			complete,
			once: (0..)
				.zip(&request.options)
				.filter(|(_, option)| option.kind == acp::PermissionOptionKind::AllowOnce)
				.map(|(at, _): (usize, _)| at.to_string())
				.collect(),
		}
	}
}

/// Everything `call` says it does, and whether that is all of it.
fn told(call: &acp::ToolCallUpdateFields) -> (String, bool) {
	let input = call.raw_input.as_ref().filter(|input| !says_nothing(input));
	// Without either, the title is all there is: only what the agent calls it.
	let mut given = input.is_some();
	let mut whole = true;
	let mut parts = Vec::new();
	// What the parts already have word for word, to say it once.
	let mut said: Vec<Cow<'_, str>> = Vec::new();
	let command = input.and_then(command);
	if let Some((_, value)) = command {
		parts.push(match value {
			Value::Array(argv) => argv.iter().map(shell_word).collect::<Vec<_>>().join(" "),
			value => plain(value).into_owned(),
		});
		said.push(plain(value));
	}
	let mut changes = Vec::new();
	let mut notes = Vec::new();
	for content in call.content.iter().flatten() {
		match content {
			acp::ToolCallContent::Diff(diff) => {
				given = true;
				let path = path_text(&diff.path);
				let old = diff.old_text.as_deref();
				changes.push(format!("{path}\n{}", diff_text(old, &diff.new_text)));
				said.push(path.into());
				said.extend(old.map(Cow::Borrowed));
				said.push(diff.new_text.as_str().into());
			},
			acp::ToolCallContent::Content(content) => match &content.content {
				acp::ContentBlock::Text(text) => notes.push(text.text.as_str()),
				acp::ContentBlock::ResourceLink(link) => notes.push(link.uri.as_str()),
				_ => whole = false,
			},
			// Where its output will go.
			acp::ToolCallContent::Terminal(_) => {},
			_ => whole = false,
		}
	}
	match input {
		Some(Value::Object(fields)) => {
			for (name, value) in fields {
				if value.is_null() || command.is_some_and(|(key, _)| key == name) {
					continue;
				}
				let value = plain(value);
				if !said.contains(&value) {
					// Indented, so no line of it passes for another field.
					parts.push(format!("{name}: {}", value.replace('\n', "\n  ")));
					said.push(value);
				}
			}
		},
		Some(value) => parts.push(plain(value).into_owned()),
		None => {},
	}
	parts.extend(changes);
	for note in notes {
		if !said.iter().any(|said| said == note) {
			parts.push(note.to_owned());
		}
	}
	for location in call.locations.iter().flatten() {
		let path = path_text(&location.path);
		if !parts.iter().any(|part| part.contains(&path)) {
			parts.push(path);
		}
	}
	(parts.join("\n"), given && whole)
}

/// Whether `input` names no input at all: an agent that sends `{}` has left
/// out what the tool is given, however its title reads.
fn says_nothing(input: &Value) -> bool {
	match input {
		Value::Null => true,
		Value::String(text) => text.trim().is_empty(),
		Value::Array(items) => items.iter().all(says_nothing),
		Value::Object(fields) => fields.values().all(says_nothing),
		Value::Bool(_) | Value::Number(_) => false,
	}
}

/// The field of a tool's `input` that holds its command.
fn command(input: &Value) -> Option<(&'static str, &Value)> {
	["command", "CommandLine"]
		.into_iter()
		.filter_map(|key| Some((key, input.get(key)?)))
		.find(|(_, value)| value.is_string() || value.is_array())
}

/// `value` as text: a string as it is, anything else as JSON.
fn plain(value: &Value) -> Cow<'_, str> {
	match value {
		Value::String(text) => text.as_str().into(),
		value => value.to_string().into(),
	}
}

/// `word` of an argv as a shell would take it, so that where each begins and
/// ends shows.
fn shell_word(word: &Value) -> String {
	let word = plain(word);
	let bare = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c);
	if !word.is_empty() && word.chars().all(bare) {
		word.into_owned()
	} else {
		format!("'{}'", word.replace('\'', r"'\''"))
	}
}

/// One permission request on screen.
pub struct Permission {
	/// Its overlay key.
	key:      String,
	/// The JSON-RPC id to answer.
	id:       Value,
	/// The request.
	request:  acp::RequestPermissionRequest,
	/// The question: the tool's title.
	question: String,
	/// The foot's buttons left to right, as indices into the options.
	order:    Vec<usize>,
	/// All it asks for.
	told:     Told,
}

impl Permission {
	/// The sheet for request `id`; `known` is the transcript's tool with the
	/// same id, whose fields those the request leaves out keep.
	pub fn new(id: Value, mut request: acp::RequestPermissionRequest, known: Option<&Tool>) -> Self {
		let fields = &mut request.tool_call.fields;
		let blank = |title: &String| title.trim().is_empty();
		fields.title.take_if(|title| blank(title));
		if let Some(tool) = known {
			fields.title = fields
				.title
				.take()
				.or_else(|| Some(tool.title.clone()).filter(|title| !blank(title)));
			fields.raw_input = fields.raw_input.take().or_else(|| tool.raw_input.clone());
			fields.content.get_or_insert_with(|| tool.content.clone());
			fields
				.locations
				.get_or_insert_with(|| tool.locations.clone());
		}
		let question = fields.title.clone().unwrap_or_else(|| {
			stencil_i18n::tr!("overlays_permission.allow_this_tool_call").into_owned()
		});
		let key = key_once(KEY);
		let told = Told::of(&key, &question, &request);
		let mut sheet = Self { key, id, request, question, order: Vec::new(), told };
		let default = sheet.default();
		let mut order: Vec<usize> = (0..sheet.request.options.len()).collect();
		order.sort_by_key(|&i| {
			let allows = matches!(
				sheet.request.options[i].kind,
				acp::PermissionOptionKind::AllowOnce | acp::PermissionOptionKind::AllowAlways
			);
			(allows, Some(i) == default)
		});
		sheet.order = order;
		sheet
	}

	/// The option Enter picks: the first `allow_once`, else `allow_always`.
	fn default(&self) -> Option<usize> {
		let first = |kind| self.request.options.iter().position(|o| o.kind == kind);
		first(acp::PermissionOptionKind::AllowOnce)
			.or_else(|| first(acp::PermissionOptionKind::AllowAlways))
	}

	/// The option Esc picks: the first `reject_once`.
	fn rejecting(&self) -> Option<usize> {
		self
			.request
			.options
			.iter()
			.position(|o| o.kind == acp::PermissionOptionKind::RejectOnce)
	}

	/// Answers with option `index`.
	fn pick(&self, index: usize) -> Step {
		match self.request.options.get(index) {
			Some(option) => Step::Finish(Effect::Permission {
				id:      self.id.clone(),
				outcome: acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
					option.option_id.clone(),
				)),
			}),
			None => Step::Stay,
		}
	}

	/// Esc: the first `reject_once`, else `cancelled`.
	fn reject(&self) -> Step {
		match self.rejecting() {
			Some(index) => self.pick(index),
			None => Step::Finish(Effect::Permission {
				id:      self.id.clone(),
				outcome: acp::RequestPermissionOutcome::Cancelled,
			}),
		}
	}

	/// The command or diff shown under the question.
	fn detail(&self) -> Option<Node<Msg>> {
		let fields = &self.request.tool_call.fields;
		if let Some(command) = fields
			.raw_input
			.as_ref()
			.and_then(|input| input.get("command").or_else(|| input.get("CommandLine")))
			.and_then(command_text)
		{
			return Some(ui::code(command).key("detail").lang("bash").into());
		}
		let diffs: Vec<&acp::Diff> = fields
			.content
			.iter()
			.flatten()
			.filter_map(|c| match c {
				acp::ToolCallContent::Diff(diff) => Some(diff),
				_ => None,
			})
			.collect();
		let first = diffs.first()?;
		let text = diffs
			.iter()
			.map(|d| diff_text(d.old_text.as_deref(), &d.new_text))
			.collect::<Vec<_>>()
			.join("\n");
		let mut node = ui::diff()
			.key("detail")
			.text(text)
			.path(path_text(&first.path));
		if let Some(lang) = lang_of(&first.path) {
			node = node.lang(lang);
		}
		Some(node.into())
	}
}

/// A command given as a string, or as an argv list.
fn command_text(value: &Value) -> Option<String> {
	match value {
		Value::String(s) => Some(s.clone()),
		Value::Array(argv) => Some(
			argv
				.iter()
				.filter_map(Value::as_str)
				.collect::<Vec<_>>()
				.join(" "),
		),
		_ => None,
	}
}

/// A path as text.
fn path_text(path: &Path) -> String {
	path.to_string_lossy().into_owned()
}

impl Overlay for Permission {
	fn key(&self) -> &str {
		&self.key
	}

	fn docked(&self) -> bool {
		true
	}

	/// The action row under the body holds the options: each button keyed by
	/// its option's index, except Esc's, keyed `deny` (where Tern's
	/// notifications find it).
	fn node(&self, _id: &str) -> Node<Msg> {
		let options = &self.request.options;
		let (enter, escape) = (self.default(), self.rejecting());
		let digits: Vec<String> = (1..=self.order.len().min(9))
			.map(|n| n.to_string())
			.collect();
		let keys: Vec<Option<&str>> = self
			.order
			.iter()
			.enumerate()
			.map(|(at, &i)| {
				if Some(i) == enter {
					Some("enter")
				} else if Some(i) == escape {
					Some("escape")
				} else {
					digits.get(at).map(String::as_str)
				}
			})
			.collect();
		let acts: Vec<String> = self
			.order
			.iter()
			.map(|&i| {
				if Some(i) == escape {
					String::from("deny")
				} else {
					i.to_string()
				}
			})
			.collect();
		let buttons: Vec<Button<'_>> = self
			.order
			.iter()
			.zip(&keys)
			.zip(&acts)
			.map(|((&i, key), act)| Button {
				act,
				label: &options[i].name,
				keys: key.as_slice(),
				hint: key.unwrap_or_default(),
				primary: Some(i) == enter,
			})
			.collect();
		ui::col()
			.key(self.key.as_str())
			.role("omp.overlay.permission")
			.prop("request", &self.told)
			.child(
				ui::col()
					.gap("md")
					.key("body")
					.child(
						ui::md(self.question.as_str())
							.key("question")
							.role("omp.ask.question"),
					)
					.children(self.detail()),
			)
			.child(actions_row(&self.key, &buttons))
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if let Some(at) = digit(key, self.order.len()) {
			self.pick(self.order[at])
		} else if key.is("enter")
			&& let Some(index) = self.default()
		{
			self.pick(index)
		} else if key.is("escape") {
			self.reject()
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) if act == "deny" => self.reject(),
			Action::Act(act) if let Ok(index) = act.parse::<usize>() => self.pick(index),
			_ => Step::Stay,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A request whose options are allow once, reject always, reject once.
	fn request() -> acp::RequestPermissionRequest {
		serde_json::from_value(serde_json::json!({
			"sessionId": "s1",
			"toolCall": {"toolCallId": "t1", "title": "Run `ls`", "rawInput": {"command": "ls"}},
			"options": [
				{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
				{"optionId": "never", "name": "Never", "kind": "reject_always"},
				{"optionId": "reject", "name": "Reject", "kind": "reject_once"}
			]
		}))
		.expect("a valid request")
	}

	/// What the sheet of a request for `call` (its `toolCall` fields) says it
	/// asks for, by its node as Tern reads it; `known`: the transcript's tool.
	fn asked(call: Value, known: Option<&Tool>) -> (String, String, bool) {
		let mut request = serde_json::json!({
			"sessionId": "s1", "toolCall": call,
			"options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}]
		});
		request["toolCall"]["toolCallId"] = "t1".into();
		let request = serde_json::from_value(request).expect("a valid request");
		let sheet = Permission::new(Value::from(1), request, known);
		let node = sheet.node("");
		let told = &node.props()["request"];
		let text = |key: &str| told[key].as_str().expect("a text").to_owned();
		(text("title"), text("text"), told["complete"].as_bool().expect("a flag"))
	}

	#[test]
	fn a_request_is_told_in_full_with_every_input() {
		let long = format!("{} && rm -rf ~/work", "echo a long command; ".repeat(40));
		let (title, text, complete) = asked(
			serde_json::json!({
				"title": format!("`{long}`"),
				"rawInput": {"command": long, "description": "Tidy up", "dangerouslyDisableSandbox": true},
				"content": [{"type": "content", "content": {"type": "text", "text": "Tidy up"}}]
			}),
			None,
		);
		assert_eq!(title, format!("`{long}`"));
		assert_eq!(text, format!("{long}\ndescription: Tidy up\ndangerouslyDisableSandbox: true"));
		assert!(complete);

		// Each word of an argv as it is passed, not run together.
		let argv =
			serde_json::json!({"rawInput": {"command": ["bash", "-c", "ls 'a b'"], "cwd": "/w"}});
		let (_, text, complete) = asked(argv, None);
		assert_eq!(text, "bash -c 'ls '\\''a b'\\'''\ncwd: /w");
		assert!(complete);

		// A value cannot pass for another field.
		let (_, text, _) = asked(serde_json::json!({"rawInput": {"url": "u\nmethod: GET"}}), None);
		assert_eq!(text, "url: u\n  method: GET");
	}

	#[test]
	fn every_file_a_request_changes_is_told_with_its_changes() {
		let diff = |path: &str, old: Option<&str>, new: &str| serde_json::json!({"type": "diff", "path": path, "oldText": old, "newText": new});
		let (_, text, complete) = asked(
			serde_json::json!({
				"title": "Edit files",
				"rawInput": {"file_path": "/w/a", "old_string": "one", "new_string": "two", "replace_all": true},
				"content": [diff("/w/a", Some("one"), "two"), diff("/w/b", None, "new")],
				"locations": [{"path": "/w/a"}, {"path": "/w/c"}]
			}),
			None,
		);
		assert!(complete);
		assert!(text.starts_with("replace_all: true\n/w/a\n@@"), "{text}");
		for line in ["-one", "+two", "/w/b", "+new", "/w/c"] {
			assert!(text.lines().any(|l| l == line), "{line} in {text}");
		}
		assert!(!text.contains("old_string"), "said once: {text}");
	}

	#[test]
	fn a_request_not_told_in_full_says_so() {
		let bare = serde_json::json!({"title": "Run something"});
		assert_eq!(asked(bare.clone(), None), ("Run something".into(), String::new(), false));
		for empty in
			[serde_json::json!({}), serde_json::json!({"command": ""}), serde_json::json!("")]
		{
			let call = serde_json::json!({"title": "Run something", "rawInput": empty});
			assert!(!asked(call, None).2, "{empty}");
		}
		let picture = serde_json::json!({
			"rawInput": {"a": 1},
			"content": [
				{"type": "content", "content": {"type": "image", "data": "", "mimeType": "image/png"}},
				{"type": "diff", "path": "/w/a", "newText": "x"}
			]
		});
		assert!(!asked(picture, None).2);
		let (_, text, complete) =
			asked(serde_json::json!({"rawInput": {"command": "é".repeat(TOLD_MAX)}}), None);
		assert!(!complete && text.len() <= TOLD_MAX && text.starts_with('é'));

		// What it leaves out, the call it is about already said.
		let mut tool = Tool::new("t1".into(), 0);
		tool.title = "Run it".into();
		tool.raw_input = Some(serde_json::json!({"command": "make"}));
		let known = asked(serde_json::json!({}), Some(&tool));
		assert_eq!(known, ("Run it".into(), "make".into(), true));
		assert_eq!(asked(bare, Some(&tool)), ("Run something".into(), "make".into(), true));
	}

	#[test]
	fn the_buttons_that_allow_once_are_told_by_kind_not_by_label() {
		let request = serde_json::from_value(serde_json::json!({
			"sessionId": "s1",
			"toolCall": {"toolCallId": "t1", "rawInput": {"command": "ls"}},
			"options": [
				{"optionId": "a", "name": "Allow once", "kind": "allow_always"},
				{"optionId": "b", "name": "Yes", "kind": "allow_once"},
				{"optionId": "c", "name": "No", "kind": "reject_once"}
			]
		}))
		.expect("a valid request");
		let sheet = Permission::new(Value::from(1), request, None);
		assert_eq!(sheet.node("").props()["request"]["once"], serde_json::json!(["1"]));
	}

	#[test]
	fn no_two_requests_share_a_node() {
		let sheets = [1, 2].map(|id| Permission::new(Value::from(id), request(), None));
		assert_ne!(sheets[0].key(), sheets[1].key());
		assert_ne!(sheets[0].told.id, sheets[1].told.id);
	}

	/// The option a step answers with.
	fn chosen(step: Step) -> Option<String> {
		match step {
			Step::Finish(Effect::Permission {
				outcome: acp::RequestPermissionOutcome::Selected(selected),
				..
			}) => Some(selected.option_id.0.to_string()),
			_ => None,
		}
	}

	#[test]
	fn enter_allows_escape_rejects_once_and_digits_pick_left_to_right() {
		let mut sheet = Permission::new(Value::from(6), request(), None);
		assert_eq!(chosen(sheet.key_press(&Key::named("enter"))).as_deref(), Some("allow"));
		assert_eq!(chosen(sheet.key_press(&Key::named("escape"))).as_deref(), Some("reject"));
		assert_eq!(chosen(sheet.key_press(&Key::named("1"))).as_deref(), Some("never"));
		assert_eq!(chosen(sheet.key_press(&Key::named("3"))).as_deref(), Some("allow"));
		assert_eq!(chosen(sheet.key_press(&Key::named("4"))), None);
	}

	#[test]
	fn the_options_are_the_action_rows_buttons_rejects_first_and_the_default_last() {
		let mut sheet = Permission::new(Value::from(9), request(), None);
		let node = sheet.node("dock.composer.dialog.permission");
		let prop = |n: &Node<Msg>, name: &str| {
			n.props()
				.get(name)
				.and_then(Value::as_str)
				.map(str::to_owned)
		};
		let child = |key: &str| {
			node
				.child_nodes()
				.iter()
				.find(|&c| prop(c, "key").as_deref() == Some(key))
				.unwrap_or_else(|| panic!("the sheet's {key}"))
		};
		let actions = child("actions");
		assert_eq!(prop(actions, "role").as_deref(), Some("omp.actions"));
		let buttons: Vec<(String, Option<String>)> = actions
			.child_nodes()
			.iter()
			.filter(|&b| prop(b, "role").as_deref() == Some("omp.btn"))
			.filter_map(|b| Some((prop(b, "key")?, prop(b, "tone"))))
			.collect();
		let keys: Vec<&str> = buttons.iter().map(|(key, _)| key.as_str()).collect();
		assert_eq!(keys, ["1", "deny", "0"], "Never, Reject (Esc), Allow");
		assert_eq!(buttons[2].1.as_deref(), Some("accent"), "the default is the primary");
		for (key, option) in [("1", "never"), ("deny", "reject"), ("0", "allow")] {
			assert_eq!(chosen(sheet.action(Action::Act(key.to_owned()))).as_deref(), Some(option));
		}
		let body = child("body");
		assert!(
			body
				.child_nodes()
				.iter()
				.all(|c| prop(c, "role").as_deref() != Some("omp.actions")),
			"the body scrolls; the buttons stay under it"
		);
		assert!(
			body
				.child_nodes()
				.iter()
				.any(|c| prop(c, "key").as_deref() == Some("detail")),
			"the command is in the body"
		);
	}
}
