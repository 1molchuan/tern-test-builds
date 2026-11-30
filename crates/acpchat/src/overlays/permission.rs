//! The permission sheet for `session/request_permission` (← Hermes
//! `prompts.tsx` approval): the tool's title, its command or diff, and the
//! agent's options in order, with Deny and Choose in the sheet's foot so a
//! long command never scrolls them away. Digits pick an option; Esc picks
//! the first `reject_once`, else cancels.

use std::path::Path;

use serde_json::Value;
use stencil_acp::acp;
use tern_sdk::{Key, Node, ui};

use crate::{
	msg::Msg,
	overlay::{
		Action, Button, Choice, Effect, Overlay, Step, actions_row, digit, item_key, moved,
		option_list,
	},
	view::tools::{diff_text, lang_of},
};

/// The permission sheet's key (one shows at a time; the rest queue).
pub const KEY: &str = "permission";

/// One permission request on screen.
pub struct Permission {
	/// The JSON-RPC id to answer.
	id:       Value,
	/// The request.
	request:  acp::RequestPermissionRequest,
	/// The question: the tool's title.
	question: String,
	/// The highlighted option.
	selected: usize,
}

impl Permission {
	/// The sheet for request `id`; `known` is the title of the transcript's
	/// tool with the same id, for requests that carry none.
	pub fn new(id: Value, request: acp::RequestPermissionRequest, known: Option<&str>) -> Self {
		let question = request
			.tool_call
			.fields
			.title
			.clone()
			.filter(|t| !t.trim().is_empty())
			.or_else(|| known.map(str::to_owned))
			.unwrap_or_else(|| {
				stencil_i18n::tr!("overlays_permission.allow_this_tool_call").into_owned()
			});
		Self { id, request, question, selected: 0 }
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
		match self
			.request
			.options
			.iter()
			.position(|o| o.kind == acp::PermissionOptionKind::RejectOnce)
		{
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
			.and_then(|input| input.get("command"))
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
		KEY
	}

	fn node(&self, id: &str) -> Node<Msg> {
		let choices: Vec<Choice> = self
			.request
			.options
			.iter()
			.enumerate()
			.map(|(i, o)| {
				let mut choice = Choice::new(i.to_string(), o.name.clone());
				choice.icon = Some(match o.kind {
					acp::PermissionOptionKind::AllowOnce | acp::PermissionOptionKind::AllowAlways => {
						"check"
					},
					_ => "x",
				});
				choice
			})
			.collect();
		ui::overlay()
			.anchor(ui::Anchor::Bottom)
			.size("md")
			.modal(true)
			.key(KEY)
			.role("omp.overlay.permission")
			.child(
				ui::col()
					.gap("md")
					.key("body")
					.child(
						ui::md(self.question.as_str())
							.key("question")
							.role("omp.ask.question"),
					)
					.children(self.detail())
					.child(option_list(
						KEY,
						"options",
						&format!("{id}.body.options"),
						&choices,
						self.selected,
					)),
			)
			.foot(actions_row(KEY, &[
				Button {
					act:     "deny",
					label:   &stencil_i18n::tr!("overlays_permission.deny"),
					keys:    &["escape"],
					hint:    "escape",
					primary: false,
				},
				Button {
					act:     "choose",
					label:   &stencil_i18n::tr!("overlays_permission.choose"),
					keys:    &["enter"],
					hint:    &stencil_i18n::tr!("overlays_permission.enter_1_9_pick_up_down_move"),
					primary: true,
				},
			]))
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		let count = self.request.options.len();
		if let Some(to) = moved(key, self.selected, count) {
			self.selected = to;
			Step::Stay
		} else if let Some(index) = digit(key, count) {
			self.pick(index)
		} else if key.is("enter") {
			self.pick(self.selected)
		} else if key.is("escape") {
			self.reject()
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Select(item) => {
				if let Ok(i) = item_key(&item).parse::<usize>() {
					self.selected = i;
				}
				Step::Stay
			},
			Action::Activate(item) if let Ok(i) = item_key(&item).parse::<usize>() => self.pick(i),
			Action::Act(act) if act == "deny" => self.reject(),
			Action::Act(act) if act == "choose" => self.pick(self.selected),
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
	fn escape_rejects_once_and_digits_pick_in_order() {
		let mut sheet = Permission::new(Value::from(7), request(), None);
		assert_eq!(chosen(sheet.key_press(&Key::named("escape"))).as_deref(), Some("reject"));
		let mut sheet = Permission::new(Value::from(8), request(), None);
		assert_eq!(chosen(sheet.key_press(&Key::named("2"))).as_deref(), Some("never"));
	}

	#[test]
	fn deny_and_choose_sit_in_the_foot_not_the_scrolling_body() {
		let sheet = Permission::new(Value::from(9), request(), None);
		let node = sheet.node("layer.permission");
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
		let foot = child("foot");
		assert_eq!(prop(foot, "role").as_deref(), Some("omp.actions"));
		let buttons: Vec<String> = foot
			.child_nodes()
			.iter()
			.filter(|&b| prop(b, "role").as_deref() == Some("omp.btn"))
			.filter_map(|b| prop(b, "key"))
			.collect();
		assert_eq!(buttons, ["deny", "choose"]);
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
