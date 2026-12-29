//! The permission sheet for `session/request_permission` (← Hermes
//! `prompts.tsx` approval), docked over the composer: the tool's title, all it
//! asks for ([`Asked`]: why, the command, the changes, every other input), and
//! the agent's options as the buttons of the action row under them, so a long
//! command never scrolls them away: rejects first, then allows, the default
//! last. Enter picks the default (the first `allow_once`, else
//! `allow_always`), Esc the first `reject_once` (else cancels), digits a button
//! left to right.
//!
//! The menu at the row's start holds the answers ACP has no option for: reject
//! and say why (R), and change the command (E). Both turn the request down and
//! send what was typed as a message ([`Effect::Refuse`]).
//!
//! Its node also says what is asked in full ([`Told`]), for whoever answers it
//! without the sheet in view.

use std::{borrow::Cow, path::Path};

use serde::Serialize;
use serde_json::Value;
use stencil_acp::acp;
use tern_sdk::{Key, Node, ui};

use crate::{
	composer::{Composer, KeyResult},
	history::History,
	model::Tool,
	msg::Msg,
	overlay::{
		Action, Button, Effect, Overlay, Step, actions_after, actions_row, digit, key_once, msg,
	},
	preview,
	view::tools::{diff_text, lang_of},
};

/// What a permission sheet's key starts with (one shows at a time; the rest
/// queue).
const KEY: &str = "permission";

/// The lines of a command shown before the rest folds.
const COMMAND_LINES: u32 = 8;

/// The most bytes [`Told`] tells of a request.
const TOLD_MAX: usize = 64 << 10;

/// What a request asks for, in full: the sheet's `request` prop. Tern reads it
/// (`tern::attention::request`) to show an approval outside the chat, and lets
/// nobody allow there what it is not told completely.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Told {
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
	/// The agent's name of what the one button that approves a plan picks,
	/// where that lasts longer than the plan.
	#[serde(skip_serializing_if = "Option::is_none")]
	lasting:  Option<String>,
	/// Its text in one line without Markdown, where that is Markdown: for a
	/// card that has no room for all of it.
	#[serde(skip_serializing_if = "Option::is_none")]
	gist:     Option<String>,
	/// The sheet takes a refusal that says why ([`Action::Refuse`]).
	#[serde(skip_serializing_if = "std::ops::Not::not")]
	refuse:   bool,
}

impl Told {
	/// What the sheet `key` with `options` asks for: `title` and `text`, which
	/// is all of it when `complete`.
	pub(super) fn of(
		key: &str,
		title: &str,
		text: String,
		complete: bool,
		options: &[acp::PermissionOption],
	) -> Self {
		let (mut text, mut complete) = (text, complete);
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
				.zip(options)
				.filter(|(_, option)| option.kind == acp::PermissionOptionKind::AllowOnce)
				.map(|(at, _): (usize, _)| at.to_string())
				.collect(),
			lasting: None,
			gist: None,
			refuse: false,
		}
	}

	/// Told of a text that opens with Markdown `source`.
	pub(super) fn in_short(mut self, source: &str) -> Self {
		self.gist = preview::gist(source);
		self
	}

	/// Told of a plan that the option `lasting` approves for longer.
	pub(super) fn lasting(&mut self, lasting: Option<&acp::PermissionOption>) {
		self.lasting = lasting.map(|option| option.name.clone());
	}
}

/// Everything a call says it does: what the sheet shows and what [`Told`]
/// tells. Only what a change or an input shows word for word is not repeated.
struct Asked<'a> {
	/// The command, as a shell takes it.
	command: Option<String>,
	/// Every other input, in the agent's order; one without a name is the
	/// whole input.
	inputs:  Vec<(Option<&'a str>, &'a Value)>,
	/// The changes, a file each.
	changes: Vec<&'a acp::Diff>,
	/// What the agent says about it.
	notes:   Vec<&'a str>,
	/// Files it touches that nothing above names.
	paths:   Vec<String>,
	/// It has images, audio or embedded resources, which don't show.
	unshown: bool,
	/// Whether that is all of it.
	whole:   bool,
}

impl<'a> Asked<'a> {
	/// What `call` says.
	fn of(call: &'a acp::ToolCallUpdateFields) -> Self {
		let input = call.raw_input.as_ref().filter(|input| !says_nothing(input));
		// Without either, the title is all there is: only what the agent calls
		// it.
		let mut given = input.is_some();
		let mut whole = true;
		let mut unshown = false;
		let command = input.and_then(command);
		// The paths and texts the changes show.
		let mut drawn: Vec<Cow<'_, str>> = Vec::new();
		let mut changes = Vec::new();
		let mut texts = Vec::new();
		for content in call.content.iter().flatten() {
			match content {
				acp::ToolCallContent::Diff(diff) => {
					given = true;
					drawn.push(path_text(&diff.path).into());
					drawn.extend(diff.old_text.as_deref().map(Cow::Borrowed));
					drawn.push(diff.new_text.as_str().into());
					changes.push(diff);
				},
				acp::ToolCallContent::Content(content) => match &content.content {
					acp::ContentBlock::Text(text) => texts.push(text.text.as_str()),
					acp::ContentBlock::ResourceLink(link) => texts.push(link.uri.as_str()),
					_ => unshown = true,
				},
				// Where its output will go.
				acp::ToolCallContent::Terminal(_) => {},
				_ => whole = false,
			}
		}
		let mut inputs = Vec::new();
		let mut said = drawn.clone();
		said.extend(command.map(|(_, value)| command_text(value).into()));
		match input {
			Some(Value::Object(fields)) => {
				// A change shows the one field it was made from; of two with the
				// same words neither is known to be that.
				let is_drawn = |value: &Value| {
					value.as_str().is_some_and(|text| {
						drawn.iter().any(|drawn| drawn == text)
							&& fields.values().filter(|other| *other == value).count() == 1
					})
				};
				for (name, value) in fields {
					if command.is_some_and(|(key, _)| key == name) || is_drawn(value) {
						continue;
					}
					inputs.push((Some(name.as_str()), value));
					said.extend(value.as_str().map(Cow::Borrowed));
				}
			},
			Some(value) => {
				said.push(plain(value));
				inputs.push((None, value));
			},
			None => {},
		}
		let mut notes: Vec<&str> = Vec::new();
		for text in texts {
			if !said.iter().any(|said| said == text) {
				notes.push(text);
			}
		}
		let mut paths: Vec<String> = Vec::new();
		for location in call.locations.iter().flatten() {
			let path = path_text(&location.path);
			let named = said.iter().any(|said| *said == path)
				|| notes.contains(&path.as_str())
				|| paths.contains(&path);
			if !named {
				paths.push(path);
			}
		}
		Self {
			command: command.map(|(_, value)| command_text(value)),
			inputs,
			changes,
			notes,
			paths,
			unshown,
			whole: given && whole && !unshown,
		}
	}

	/// All of it as text.
	fn text(&self) -> String {
		let inputs = self.inputs.iter().map(|(name, value)| match name {
			// Indented, so no line of it passes for another field.
			Some(name) => format!("{name}: {}", plain(value).replace('\n', "\n  ")),
			None => plain(value).into_owned(),
		});
		let changes = self.changes.iter().map(|diff| {
			let changed = diff_text(diff.old_text.as_deref(), &diff.new_text);
			format!("{}\n{changed}", path_text(&diff.path))
		});
		let parts: Vec<String> = self
			.command
			.iter()
			.cloned()
			.chain(inputs)
			.chain(changes)
			.chain(self.notes.iter().map(|note| (*note).to_owned()))
			.chain(self.paths.iter().cloned())
			.collect();
		parts.join("\n")
	}

	/// The agent's words, when they are what the request opens with: a
	/// command, an input or a change is no Markdown.
	fn only_note(&self) -> Option<&'a str> {
		let bare = self.command.is_none() && self.inputs.is_empty() && self.changes.is_empty();
		self.notes.first().copied().filter(|_| bare)
	}

	/// What the agent says it is for: its notes, and the input it explains
	/// itself in.
	fn reasons(&self) -> impl Iterator<Item = &str> {
		let explained = self
			.inputs
			.iter()
			.filter(|(name, _)| name.is_some_and(explains))
			.filter_map(|(_, value)| value.as_str());
		explained.chain(self.notes.iter().copied())
	}
}

/// Whether input `name` is the agent's own explanation of a call.
fn explains(name: &str) -> bool {
	matches!(name, "description" | "reason" | "justification" | "explanation" | "toolSummary")
}

/// A command as a shell takes it: a string as it is, an argv word by word.
fn command_text(value: &Value) -> String {
	match value {
		Value::Array(argv) => argv.iter().map(shell_word).collect::<Vec<_>>().join(" "),
		value => plain(value).into_owned(),
	}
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
	/// Which subagent asks, in words; `None` for the main agent.
	asker:    Option<String>,
	/// The question: the tool's title.
	question: String,
	/// The foot's buttons left to right, as indices into the options.
	order:    Vec<usize>,
	/// All it asks for.
	told:     Told,
	/// The agent says the command only reads.
	reads:    bool,
	/// What the user is typing instead of an answer.
	reply:    Option<Reply>,
	/// The menu of other answers shows.
	menu:     bool,
}

/// What a typed text does to the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplyKind {
	/// Says why it is rejected.
	Reason,
	/// Is the command to run instead.
	Command,
}

/// A text being typed in place of an answer.
struct Reply {
	/// What it is for.
	kind: ReplyKind,
	/// The text.
	text: Composer,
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
		let reads = stencil_acp::ext::copilot::read_only(request.meta.as_ref());
		let asked = Asked::of(&request.tool_call.fields);
		let mut told = Told::of(&key, &question, asked.text(), asked.whole, &request.options);
		if let Some(note) = asked.only_note() {
			told = told.in_short(note);
		}
		told.refuse = true;
		let mut sheet = Self {
			key,
			id,
			request,
			asker: None,
			question,
			order: Vec::new(),
			told,
			reads,
			reply: None,
			menu: false,
		};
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

	/// The sheet saying which subagent asks (`asker`).
	pub fn asked_by(mut self, asker: Option<String>) -> Self {
		self.asker = asker;
		self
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
		Step::Finish(Effect::Permission { id: self.id.clone(), outcome: self.rejection() })
	}

	/// What rejects the request once.
	fn rejection(&self) -> acp::RequestPermissionOutcome {
		self
			.rejecting()
			.map_or(acp::RequestPermissionOutcome::Cancelled, |index| {
				acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
					self.request.options[index].option_id.clone(),
				))
			})
	}

	/// The question, unless the agent calls the command by the command: that
	/// is shown under it.
	fn heading(&self, command: Option<&str>) -> Cow<'_, str> {
		let bare = self.question.trim().trim_matches('`').trim();
		if command.is_some_and(|command| command.trim() == bare) {
			stencil_i18n::tr!("overlays_permission.run_this_command")
		} else if let Some((server, tool)) = bare
			.strip_prefix("mcp__")
			.and_then(|name| name.split_once("__"))
		{
			// As its call in the conversation names it.
			format!("{server}/{tool}").into()
		} else {
			self.question.as_str().into()
		}
	}

	/// All that is asked, under the question: why, the command, each file's
	/// changes, then every other input.
	fn details(&self, asked: &Asked<'_>) -> Vec<Node<Msg>> {
		let mut nodes = Vec::new();
		let mut reasons: Vec<Cow<'_, str>> = asked.reasons().map(Cow::Borrowed).collect();
		if self.reads {
			reasons.push(stencil_i18n::tr!("overlays_permission.only_reads"));
		}
		if !reasons.is_empty() {
			nodes.push(
				ui::text(ui::span(reasons.join("\n")).style("muted"))
					.key("reasons")
					.role("omp.ask.note")
					.wrap("word")
					.into(),
			);
		}
		// Being changed, it is in the field.
		let changing = self
			.reply
			.as_ref()
			.is_some_and(|reply| reply.kind == ReplyKind::Command);
		if let Some(command) = asked.command.as_ref().filter(|_| !changing) {
			nodes.push(
				ui::code(in_parts(command.trim_end()))
					.key("detail")
					.lang("bash")
					.wrap(true)
					.prop("preview", serde_json::json!({ "lines": COMMAND_LINES }))
					.into(),
			);
		}
		let heading = self.heading(asked.command.as_deref());
		for (at, change) in asked.changes.iter().enumerate() {
			// The question may name a single file; of several, each names its
			// own.
			let path = path_text(&change.path);
			if asked.changes.len() > 1 || !names(&heading, &path) {
				nodes.push(
					ui::text(ui::span(path.as_str()).style("muted"))
						.key(format!("file{at}"))
						.role("omp.ask.note")
						.wrap("word")
						.into(),
				);
			}
			let mut node = ui::diff()
				.key(format!("change{at}"))
				.text(diff_text(change.old_text.as_deref(), &change.new_text))
				.path(path);
			if let Some(lang) = lang_of(&change.path) {
				node = node.lang(lang);
			}
			nodes.push(node.into());
		}
		// The short ones as one table, then those that take lines of their own.
		let mut table = ui::kv().key("inputs").role("omp.approval.inputs");
		let mut short = false;
		let mut long: Vec<Node<Msg>> = Vec::new();
		for (at, (name, value)) in asked.inputs.iter().enumerate() {
			if name.is_some_and(explains) && value.is_string() {
				continue;
			}
			let text = match value {
				Value::String(text) if !text.contains('\n') => Some(Cow::Borrowed(text.as_str())),
				Value::Null | Value::Bool(_) | Value::Number(_) => Some(plain(value)),
				_ => None,
			};
			if let (Some(name), Some(text)) = (name, &text) {
				table = table.item(*name, text.as_ref());
				short = true;
				continue;
			}
			let shown: Node<Msg> = match value {
				Value::String(text) => ui::code(text.as_str()).key("value").wrap(true).into(),
				value => ui::json((*value).clone()).key("value").open(2_u32).into(),
			};
			long.push(
				ui::col()
					.gap("xs")
					.key(format!("input{at}"))
					.children(name.map(|name| ui::text(ui::span(name).style("muted")).key("name")))
					.child(shown)
					.into(),
			);
		}
		for path in &asked.paths {
			table =
				table.item(stencil_i18n::tr!("overlays_permission.file").into_owned(), path.as_str());
			short = true;
		}
		if short {
			nodes.push(table.into());
		}
		nodes.extend(long);
		if asked.unshown {
			nodes.push(
				ui::text(ui::span(stencil_i18n::tr!("overlays_permission.not_shown")).style("muted"))
					.key("unshown")
					.role("omp.ask.note")
					.wrap("word")
					.into(),
			);
		}
		nodes
	}

	/// The sheet with its body: the question and all that is asked.
	fn sheet(&self, asked: &Asked<'_>) -> ui::Col<Msg> {
		ui::col()
			.key(self.key.as_str())
			.role("omp.overlay.permission")
			.child(
				ui::col()
					.gap("md")
					.key("body")
					.children(self.asker.as_deref().map(|asker| {
						ui::text(asker)
							.key("asker")
							.role("omp.ask.from")
							.tone("muted")
					}))
					.child(
						ui::md(self.heading(asked.command.as_deref()))
							.key("question")
							.role("omp.ask.question"),
					)
					.children(self.details(asked)),
			)
	}

	/// The sheet while a reason or a changed command is typed. Its buttons are
	/// no answers to the request, so it tells no `request` to answer elsewhere.
	fn replying(&self, reply: &Reply) -> Node<Msg> {
		let back = stencil_i18n::tr!("overlays_permission.back");
		let send = match reply.kind {
			ReplyKind::Reason => stencil_i18n::tr!("overlays_permission.reject_and_send"),
			ReplyKind::Command => stencil_i18n::tr!("overlays_permission.send_changed_command"),
		};
		let asked = Asked::of(&self.request.tool_call.fields);
		self
			.sheet(&asked)
			.child(self.reply_node(reply))
			.child(actions_row(&self.key, &[
				Button {
					act:     "back",
					label:   &back,
					keys:    &["escape"],
					hint:    "escape",
					primary: false,
				},
				Button {
					act:     "send",
					label:   &send,
					keys:    &["enter"],
					hint:    "enter",
					primary: true,
				},
			]))
			.into()
	}

	/// The field a reason or a changed command is typed in, and what sending it
	/// does.
	fn reply_node(&self, reply: &Reply) -> Node<Msg> {
		let (hint, placeholder) = match reply.kind {
			ReplyKind::Reason => (None, stencil_i18n::tr!("overlays_permission.what_to_do_instead")),
			ReplyKind::Command => {
				(Some(stencil_i18n::tr!("overlays_permission.change_is_a_new_request")), "".into())
			},
		};
		let sheet = self.key.clone();
		let mut input = ui::editor()
			.key("input")
			.role("omp.ask.input")
			.variant(ui::InputVariant::Field)
			.text(reply.text.text.as_str())
			.cursor(reply.text.cursor)
			.placeholder(placeholder.into_owned())
			.max_lines(8_u32)
			.on_edit(move |e| msg(&sheet, Action::Edit(e.clone())))
			.on_undo(msg(&self.key, Action::Undo));
		if reply.kind == ReplyKind::Command {
			input = input.lang("bash").prop("mono", true);
		}
		ui::col()
			.gap("sm")
			.key("reply")
			.child(input)
			.children(hint.map(|hint| {
				ui::text(ui::span(hint.into_owned()).style("muted"))
					.key("hint")
					.role("omp.ask.note")
					.wrap("word")
			}))
			.into()
	}

	/// Opens the field for `kind`, with `text` in it.
	fn write(&mut self, kind: ReplyKind, text: &str) -> Step {
		let mut field = Composer::new(History::default());
		if !text.is_empty() {
			field.set(text, None);
		}
		self.menu = false;
		self.reply = Some(Reply { kind, text: field });
		Step::Stay
	}

	/// The command asked for, when there is one to change.
	fn command(&self) -> Option<String> {
		let input = self.request.tool_call.fields.raw_input.as_ref()?;
		Some(command_text(command(input)?.1)).filter(|command| !command.trim().is_empty())
	}

	/// Opens the field `act` is for; `None` when it is none of these.
	fn open(&mut self, act: &str) -> Option<Step> {
		match act {
			"reason" => Some(self.write(ReplyKind::Reason, "")),
			"change" => {
				let command = self.command()?;
				Some(self.write(ReplyKind::Command, &command))
			},
			_ => None,
		}
	}

	/// Sends the typed reason or command: the request is turned down and the
	/// text follows. Nothing typed, or the command unchanged, sends nothing.
	fn send(&self) -> Step {
		let Some(reply) = &self.reply else {
			return Step::Stay;
		};
		let text = reply.text.text.trim();
		if text.is_empty() {
			return Step::Stay;
		}
		let say = match reply.kind {
			ReplyKind::Reason => text.to_owned(),
			ReplyKind::Command if self.command().is_some_and(|old| old.trim() == text) => {
				return Step::Stay;
			},
			ReplyKind::Command => {
				stencil_i18n::tr!("overlays_permission.run_this_instead", command = fenced(text))
			},
		};
		Step::Finish(Effect::Refuse { id: self.id.clone(), outcome: self.rejection(), say })
	}
}

/// `command` with each part of a compound one on a line of its own: a line
/// break after every `&&`, `||`, `|` and `;` that joins commands, the rest word
/// for word. What is allowed is what runs, so nothing is reworded here, and a
/// command with a comment or a heredoc, or whose quotes do not close, stays as
/// it is.
fn in_parts(command: &str) -> Cow<'_, str> {
	if command.contains('#') || command.contains("<<") {
		return command.into();
	}
	let bytes = command.as_bytes();
	let mut out = String::with_capacity(command.len() + 16);
	let (mut quote, mut depth, mut from, mut at) = (None, 0_usize, 0, 0);
	while at < bytes.len() {
		let b = bytes[at];
		let pair = bytes.get(at + 1) == Some(&b);
		let mut width = 1;
		match (quote, b) {
			(Some(b'\''), b'\'') | (Some(b'"'), b'"') | (Some(b'`'), b'`') => quote = None,
			(Some(b'\''), _) => {},
			(_, b'\\') => width = 2,
			(Some(_), _) => {},
			(None, b'\'' | b'"' | b'`') => quote = Some(b),
			(None, b'(' | b'{' | b'[') => depth += 1,
			(None, b')' | b'}' | b']') => depth = depth.saturating_sub(1),
			(None, b'&' | b'|' | b';') if depth == 0 => {
				let end = at + if pair { 2 } else { 1 };
				let next = command[end..].trim_start();
				let word = next.split([' ', ';', '\n']).next().unwrap_or_default();
				let joins = match b {
					b'&' => pair,
					// `>|` writes a file, `|&` pipes errors too.
					b'|' => at == 0 || bytes[at - 1] != b'>',
					_ => {
						!pair && !matches!(word, "do" | "then" | "else" | "elif" | "fi" | "done" | "esac")
					},
				};
				let gap = &command[end..command.len() - next.len()];
				if joins && !next.is_empty() && !next.starts_with('&') && !gap.contains('\n') {
					out.push_str(&command[from..end]);
					out.push('\n');
					// Under the line it was on.
					let line = &command[command[..at].rfind('\n').map_or(0, |n| n + 1)..];
					out.push_str(&line[..line.len() - line.trim_start().len()]);
					from = command.len() - next.len();
					at = from;
					continue;
				}
				width = end - at;
			},
			_ => {},
		}
		at += width;
	}
	if from == 0 || quote.is_some() {
		return command.into();
	}
	out.push_str(&command[from..]);
	out.into()
}

/// `code` in a fence no line of it ends.
fn fenced(code: &str) -> String {
	let ticks = code
		.lines()
		.map(|line| line.trim_start().bytes().take_while(|&b| b == b'`').count())
		.max()
		.unwrap_or(0);
	let fence = "`".repeat(ticks.max(2) + 1);
	format!("{fence}sh\n{code}\n{fence}")
}

/// A path as text.
fn path_text(path: &Path) -> String {
	path.to_string_lossy().into_owned()
}

/// Whether `text` has `path` in full, not only inside a longer one.
fn names(text: &str, path: &str) -> bool {
	let apart = |c: char| c.is_whitespace() || "`'\"()[]<>".contains(c);
	text.match_indices(path).any(|(at, _)| {
		// What ends a sentence or a list item ends the path too.
		let after = text[at + path.len()..].trim_start_matches(['.', ',', ':', ';', '?', '!']);
		text[..at].chars().next_back().is_none_or(apart) && after.chars().next().is_none_or(apart)
	})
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
		if let Some(reply) = &self.reply {
			return self.replying(reply);
		}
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
		let asked = Asked::of(&self.request.tool_call.fields);
		let sheet = self.key.clone();
		let mut menu = ui::menu()
			.key("more")
			.open(self.menu)
			.on_toggle(move |closed| {
				let act = if closed { "menu-closed" } else { "menu-open" };
				msg(&sheet, Action::Act(act.to_owned()))
			})
			.icon("more")
			.trigger(ui::ButtonVariant::Quiet)
			.title(stencil_i18n::tr!("overlays_permission.other_answers").into_owned())
			.item(
				ui::MenuItem::new(
					"reason",
					stencil_i18n::tr!("overlays_permission.reject_and_say_why"),
				)
				.keys(["r"]),
			)
			.on_action("reason", msg(&self.key, Action::Act("reason".to_owned())));
		if asked.command.is_some() {
			menu = menu
				.item(
					ui::MenuItem::new("change", stencil_i18n::tr!("overlays_permission.change_command"))
						.keys(["e"]),
				)
				.on_action("change", msg(&self.key, Action::Act("change".to_owned())));
		}
		let sheet = self.key.clone();
		self
			.sheet(&asked)
			.prop("request", &self.told)
			.on_action_with("refuse", move |action| {
				let why = action.value.as_ref().and_then(Value::as_str);
				msg(&sheet, Action::Refuse(why.unwrap_or_default().to_owned()))
			})
			.child(actions_after(Some(menu.into()), &self.key, &buttons))
			.into()
	}

	fn focus(&self, id: &str) -> Option<String> {
		self.reply.as_ref().map(|_| format!("{id}.reply.input"))
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if let Some(reply) = &mut self.reply {
			if key.is("escape") {
				self.reply = None;
				return Step::Stay;
			}
			return match reply.text.key(key) {
				KeyResult::Submit => self.send(),
				KeyResult::Handled | KeyResult::Ignored => Step::Stay,
			};
		}
		// Over the open menu a key is the menu's: none but its own rows' acts,
		// so Escape closes it without rejecting.
		if self.menu && !key.is("r") && !key.is("e") {
			self.menu = false;
			return Step::Stay;
		}
		if let Some(at) = digit(key, self.order.len()) {
			self.pick(self.order[at])
		} else if key.is("enter")
			&& let Some(index) = self.default()
		{
			self.pick(index)
		} else if key.is("escape") {
			self.reject()
		} else if key.is("r") {
			self.open("reason").unwrap_or(Step::Stay)
		} else if key.is("e") {
			self.open("change").unwrap_or(Step::Stay)
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) if self.reply.is_some() => match act.as_str() {
				"back" => {
					self.reply = None;
					Step::Stay
				},
				"send" => self.send(),
				_ => Step::Stay,
			},
			Action::Refuse(why) if why.trim().is_empty() => self.reject(),
			Action::Refuse(why) => Step::Finish(Effect::Refuse {
				id:      self.id.clone(),
				outcome: self.rejection(),
				say:     why.trim().to_owned(),
			}),
			Action::Act(act) if act == "deny" => self.reject(),
			Action::Act(act) if act == "menu-open" || act == "menu-closed" => {
				self.menu = act == "menu-open";
				Step::Stay
			},
			Action::Act(act) => match act.parse::<usize>() {
				Ok(index) => self.pick(index),
				Err(_) => self.open(&act).unwrap_or(Step::Stay),
			},
			Action::Edit(edit) => {
				if let Some(reply) = &mut self.reply {
					reply.text.edit(&edit);
				}
				Step::Stay
			},
			Action::Undo => {
				if let Some(reply) = &mut self.reply {
					reply.text.undo();
				}
				Step::Stay
			},
			_ => Step::Stay,
		}
	}

	fn paste(&mut self, text: &str) -> bool {
		let Some(reply) = &mut self.reply else {
			return false;
		};
		reply
			.text
			.splice(reply.text.cursor, reply.text.cursor, text);
		true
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
	fn an_input_or_file_is_never_left_out_for_looking_like_another() {
		let (_, text, complete) = asked(
			serde_json::json!({
				"rawInput": {
					"command": "cat /w/ab", "run_in_background": true, "dangerouslyDisableSandbox": true,
					"note": "cat /w/ab", "limit": null
				},
				"locations": [{"path": "/w/a"}]
			}),
			None,
		);
		assert!(complete);
		for line in [
			"run_in_background: true",
			"dangerouslyDisableSandbox: true",
			"note: cat /w/ab",
			"limit: null",
			"/w/a",
		] {
			assert!(text.lines().any(|l| l == line), "{line} in {text}");
		}

		// Two fields with the words of one change: which of them it shows is
		// not known.
		let (_, text, _) = asked(
			serde_json::json!({
				"rawInput": {"file_path": "/w/a", "copy_to": "/w/a", "content": "x"},
				"content": [{"type": "diff", "path": "/w/a", "newText": "x"}]
			}),
			None,
		);
		assert!(text.contains("copy_to: /w/a") && !text.contains("content:"), "{text}");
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
	fn escape_over_the_open_menu_closes_it_and_the_next_one_rejects() {
		let mut sheet = Permission::new(Value::from(1), request(), None);
		sheet.action(Action::Act("menu-open".into()));
		assert_eq!(chosen(sheet.key_press(&Key::named("escape"))), None);
		assert_eq!(chosen(sheet.key_press(&Key::named("escape"))).as_deref(), Some("reject"));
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

	/// Everything the sheet of a request for `call` shows, as text.
	fn shown(call: Value) -> String {
		let mut request = serde_json::json!({
			"sessionId": "s1", "toolCall": call,
			"options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}]
		});
		request["toolCall"]["toolCallId"] = "t1".into();
		let request = serde_json::from_value(request).expect("a valid request");
		let sheet = Permission::new(Value::from(1), request, None).node("");
		let body = &sheet.child_nodes()[0];
		format!("{body:?}")
	}

	#[test]
	fn a_compound_command_shows_in_parts_without_a_word_changed() {
		assert_eq!(
			in_parts("cd app && bun test | tail -5; rm -rf dist || true"),
			"cd app &&\nbun test |\ntail -5;\nrm -rf dist ||\ntrue"
		);
		assert_eq!(
			in_parts("cd a && b\nfor f in x; do\n  y | z\ndone"),
			"cd a &&\nb\nfor f in x; do\n  y |\n  z\ndone"
		);
		for whole in [
			"echo 'a && b; c' \"d | e\"",
			"for i in 1 2; do echo $i; done",
			"(cd a && ls)",
			"echo $(a | b) >| out",
			"echo a\\;b 2>&1 &",
			"echo 'open && rm x",
			"a &&\n  b\nc",
			"é & ü",
		] {
			assert_eq!(in_parts(whole), whole);
		}
	}

	#[test]
	fn a_call_that_is_no_command_shows_its_arguments_and_reason() {
		let fetch = shown(serde_json::json!({
			"title": "Fetch a page",
			"rawInput": {"url": "https://x.dev/a?b=1", "headers": {"token": "abc"}, "body": "one\ntwo"},
			"content": [{"type": "content", "content": {"type": "text", "text": "Reads the install steps"}}]
		}));
		for said in ["https://x.dev/a?b=1", "abc", "one\\ntwo", "Reads the install steps"] {
			assert!(fetch.contains(said), "{said} in {fetch}");
		}
		let files = shown(serde_json::json!({
			"title": "Edit files",
			"content": [
				{"type": "diff", "path": "/w/a", "oldText": "one", "newText": "two"},
				{"type": "diff", "path": "/w/b", "newText": "new"}
			]
		}));
		assert!(files.contains("/w/a") && files.contains("/w/b"), "each file by its name");
	}

	/// The texts of the sheet's nodes keyed `file…`: the files it names.
	fn files_named(title: &str, paths: &[&str]) -> Vec<String> {
		let change = |path| serde_json::json!({"type": "diff", "path": path, "newText": "x"});
		let request = serde_json::from_value(serde_json::json!({
			"sessionId": "s1",
			"toolCall": {
				"toolCallId": "t1", "title": title,
				"rawInput": {"filePath": paths[0], "content": "x"},
				"content": paths.iter().map(change).collect::<Vec<_>>()
			},
			"options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}]
		}))
		.expect("a valid request");
		let sheet = Permission::new(Value::from(1), request, None).node("");
		let nodes = sheet.child_nodes()[0].child_nodes();
		let file = |node: &&Node<Msg>| {
			let key = node.props().get("key").and_then(Value::as_str);
			key.is_some_and(|key| key.starts_with("file"))
		};
		let named = nodes.iter().filter(file);
		named.map(|node| format!("{:?}", node.props())).collect()
	}

	#[test]
	fn a_change_names_its_file_unless_the_question_has_the_full_path() {
		let path = "/w/.ssh/config";
		for title in ["edit", "Edit config", "Edit /w/.ssh/config.bak", "Edit /home/w/.ssh/config"] {
			let named = files_named(title, &[path]);
			assert!(named.len() == 1 && named[0].contains(path), "{title}: {named:?}");
		}
		for title in ["Edit `/w/.ssh/config`", "Edit /w/.ssh/config?", "/w/.ssh/config: add x"] {
			assert_eq!(files_named(title, &[path]), [""; 0], "{title}");
		}
		let two = files_named("Edit /w/a and /w/b", &["/w/a", "/w/b"]);
		assert!(two.len() == 2 && two[0].contains("/w/a") && two[1].contains("/w/b"), "{two:?}");
	}

	#[test]
	fn content_that_cannot_be_shown_is_said_to_be_there() {
		let line = stencil_i18n::tr!("overlays_permission.not_shown");
		let text = serde_json::json!({"type": "text", "text": "Look"});
		let of = |content: &Value| {
			shown(serde_json::json!({
				"title": "Send it", "rawInput": {"to": "x"},
				"content": [{"type": "content", "content": text}, {"type": "content", "content": content}]
			}))
		};
		assert!(!of(&text).contains(&*line));
		for content in [
			serde_json::json!({"type": "image", "data": "", "mimeType": "image/png"}),
			serde_json::json!({"type": "audio", "data": "", "mimeType": "audio/wav"}),
			serde_json::json!({"type": "resource", "resource": {"uri": "file:///w/a", "text": "a"}}),
		] {
			assert_eq!(of(&content).matches(&*line).count(), 1, "{content}");
		}
	}
}
