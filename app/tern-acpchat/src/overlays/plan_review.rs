//! The plan sheet, omp's (`omp.overlay.planReview`): the plan as a document to
//! read, edit in place and comment on, its Contents beside it, and under it
//! one row of decisions: approve (each way the agent offers, or compact
//! first), the model that executes it, copy, and keep planning.
//!
//! An agent asks for a plan's approval with `session/request_permission`
//! ([`Proposal::of`]): Claude Code's `ExitPlanMode`, Codex's `plan-review:`
//! call. ACP lets the answer be one of the agent's options and no more, so
//! what the user adds travels as a message: with comments, edits or a
//! compaction first, the request is turned down, plan mode left when the plan
//! is to be executed, and the plan sent as it reads now ([`Decision`]).
//!
//! A plan without a request (`/plan-review`) is decided the same way.

use std::{ops::Range, path::Path};

use serde_json::Value;
use stencil_acp::acp;
use stencil_i18n::tr;
use tern_sdk::{Key, Node, ui};

use super::permission::Told;
use crate::{
	model::Tool,
	msg::Msg,
	overlay::{
		Action, Button, Effect, ModelChoice, Overlay, Step, digit, hide_button, key_once, moved, msg,
		parked_node,
	},
};

/// What a plan sheet's key starts with.
const KEY: &str = "plan-review";

/// The agent's own command that compacts the conversation.
pub const COMPACT: &str = "compact";

/// A plan to decide on.
pub struct Proposal {
	/// The request it answers; `None` when the user opened the plan.
	pub id:      Option<Value>,
	/// The plan, in Markdown.
	pub plan:    String,
	/// The agent's options.
	pub options: Vec<acp::PermissionOption>,
	/// Whether turning the request down ends the agent's turn.
	pub ends:    bool,
}

impl Proposal {
	/// The plan `request` asks to approve; `known` is the transcript's tool
	/// with the same id. `None` when it asks for something else, or for
	/// anything besides, which this sheet would not show: a change of mode is a
	/// plan only when it carries one and nothing more.
	pub fn of(
		id: &Value,
		request: &acp::RequestPermissionRequest,
		known: Option<&Tool>,
	) -> Option<Self> {
		let call = &request.tool_call;
		let kind = call.fields.kind.or_else(|| known.map(|tool| tool.kind));
		if kind != Some(acp::ToolKind::SwitchMode) {
			return None;
		}
		let input = call
			.fields
			.raw_input
			.as_ref()
			.or_else(|| known?.raw_input.as_ref());
		let title = call
			.fields
			.title
			.as_deref()
			.or_else(|| known.map(|tool| tool.title.as_str()))
			.unwrap_or_default();
		let content = call
			.fields
			.content
			.as_deref()
			.or_else(|| known.map(|tool| tool.content.as_slice()))
			.unwrap_or_default();
		// Anything but text is no part of a plan.
		let texts: Vec<&str> = content
			.iter()
			.map(|content| match content {
				acp::ToolCallContent::Content(content) => match &content.content {
					acp::ContentBlock::Text(text) => Some(text.text.as_str()),
					_ => None,
				},
				_ => None,
			})
			.collect::<Option<_>>()?;
		let field = |name: &str| input.and_then(|input| input.get(name)?.as_str());
		let plan = match field("plan") {
			Some(plan) => {
				let same = |text: &&str| text.trim() == plan.trim();
				texts.iter().all(same).then(|| plan.to_owned())
			},
			None => title
				.to_ascii_lowercase()
				.contains("plan")
				.then(|| texts.join("\n\n")),
		}
		.filter(|plan| !plan.trim().is_empty())?;
		let file = field("planFilePath");
		let only_plan = match input {
			None | Some(Value::Null) => true,
			Some(Value::Object(fields)) => fields.iter().all(|(name, value)| {
				matches!(name.as_str(), "plan" | "planFilePath") && value.is_string()
			}),
			Some(_) => false,
		};
		let mut locations = call
			.fields
			.locations
			.as_deref()
			.or_else(|| known.map(|tool| tool.locations.as_slice()))
			.unwrap_or_default()
			.iter();
		let is_file =
			|at: &acp::ToolCallLocation| file.is_some_and(|file| at.path == Path::new(file));
		if !only_plan || !locations.all(is_file) {
			return None;
		}
		let theirs = |option: &acp::PermissionOption| {
			option.option_id.0.starts_with("exit-plan-") || &*option.option_id.0 == "revise_plan"
		};
		Some(Self {
			id: Some(id.clone()),
			plan,
			ends: request.options.iter().any(theirs),
			options: request.options.clone(),
		})
	}
}

/// A model the plan can be executed with.
pub struct Model {
	/// How to switch to it.
	pub choice:  ModelChoice,
	/// Its name.
	pub name:    String,
	/// The session's model now.
	pub current: bool,
}

/// What the user decided.
#[derive(Debug)]
pub struct Decision {
	/// The request to answer.
	pub id:      Option<Value>,
	/// Its answer.
	pub outcome: acp::RequestPermissionOutcome,
	/// The model to switch to first.
	pub model:   Option<ModelChoice>,
	/// Leave plan mode, as the messages ask to execute the plan; into the mode
	/// with this id when the agent has it.
	#[expect(clippy::option_option, reason = "outer: leave plan mode; inner: into a known mode")]
	pub leave:   Option<Option<&'static str>>,
	/// The messages that follow, in order.
	pub says:    Vec<String>,
	/// The answer ends the turn by itself.
	pub ends:    bool,
}

/// A heading of the plan.
struct Heading {
	/// Its level, 1 to 6.
	level:   usize,
	/// Its text.
	text:    String,
	/// Its section in the plan: to the next heading of its level or above.
	section: Range<usize>,
}

/// The headings of `plan` in order, fenced code left out.
fn headings(plan: &str) -> Vec<Heading> {
	let mut found: Vec<Heading> = Vec::new();
	let mut fence: Option<(u8, usize)> = None;
	let mut at = 0;
	for line in plan.split_inclusive('\n') {
		let start = at;
		at += line.len();
		let text = line.trim_end();
		let body = text.trim_start_matches(' ');
		if text.len() - body.len() > 3 {
			continue;
		}
		let mark = body.as_bytes().first().copied().unwrap_or(0);
		let run = body.bytes().take_while(|&b| b == mark).count();
		if matches!(mark, b'`' | b'~') && run >= 3 {
			fence = match fence {
				None => Some((mark, run)),
				Some((open, len)) if open == mark && run >= len && body.len() == run => None,
				open => open,
			};
			continue;
		}
		let rest = &body[run..];
		if fence.is_some() || mark != b'#' || run > 6 || !(rest.is_empty() || rest.starts_with(' ')) {
			continue;
		}
		for open in found
			.iter_mut()
			.filter(|open| open.section.end == usize::MAX && open.level >= run)
		{
			open.section.end = start;
		}
		found.push(Heading {
			level:   run,
			text:    plain(rest.trim().trim_end_matches('#').trim()),
			section: start..usize::MAX,
		});
	}
	for open in &mut found {
		open.section.end = open.section.end.min(plan.len());
	}
	found
}

/// A heading's text without its Markdown marks.
fn plain(text: &str) -> String {
	text.replace("**", "").replace("__", "").replace('`', "")
}

/// The plan's title and what is under it: a first-level heading that opens it
/// is the sheet's head, not the document's.
fn split_title(plan: &str) -> (&str, &str) {
	let start = plan.len() - plan.trim_start().len();
	let Some(rest) = plan[start..].strip_prefix("# ") else {
		return ("", plan);
	};
	let end = rest.find('\n').map_or(plan.len(), |i| start + 2 + i + 1);
	(&plan[..end], plan[end..].trim_start_matches('\n'))
}

/// The plan sheet.
pub struct PlanReview {
	/// Its overlay key.
	key:      String,
	/// What it decides on.
	proposal: Proposal,
	/// The title: the plan's own, else that the agent proposes one.
	title:    String,
	/// The heading line the plan opened with, back over the text when it is
	/// sent or copied.
	lead:     String,
	/// The plan under its title, as the user edited it.
	text:     String,
	/// Its headings.
	headings: Vec<Heading>,
	/// Earlier texts, for undoing a deleted section.
	undo:     Vec<String>,
	/// The user edited it.
	edited:   bool,
	/// The user's comments.
	comments: Vec<ui::DocComment>,
	/// Numbers the comments.
	next:     u64,
	/// The Contents row selected.
	at:       usize,
	/// The heading to scroll to, a new number each time.
	jump:     Option<ui::DocJump>,
	/// The models it can be executed with.
	models:   Vec<Model>,
	/// The one picked.
	model:    Option<usize>,
	/// The agent has a command that compacts the conversation.
	compacts: bool,
	/// Put aside to decide later.
	aside:    bool,
	/// The request as Tern shows it outside the chat.
	told:     Option<Told>,
}

/// UTF-16 units of `text`, as the document counts offsets.
fn len16(text: &str) -> usize {
	text.encode_utf16().count()
}

impl PlanReview {
	/// The sheet for `proposal` by `agent`, which can be executed with
	/// `models`.
	pub fn new(agent: &str, proposal: Proposal, models: Vec<Model>, compacts: bool) -> Self {
		let key = key_once(KEY);
		let (lead, text) = split_title(&proposal.plan);
		let own = plain(lead.trim().trim_start_matches('#').trim());
		let title = if own.is_empty() {
			tr!("overlays_plan.proposes_a_plan", agent = agent)
		} else {
			own
		};
		let told = proposal
			.id
			.as_ref()
			.map(|_| Told::of(&key, &title, text.to_owned(), true, &proposal.options).in_short(text));
		let (lead, text) = (lead.to_owned(), text.to_owned());
		let mut sheet = Self {
			key,
			title,
			lead,
			headings: headings(&text),
			text,
			undo: Vec::new(),
			edited: false,
			comments: Vec::new(),
			next: 0,
			at: 0,
			jump: None,
			model: models.iter().position(|model| model.current),
			models,
			compacts,
			aside: false,
			told: None,
			proposal,
		};
		if let Some(mut told) = told {
			told.lasting(sheet.lasting());
			sheet.told = Some(told);
		}
		sheet
	}

	/// What the sheet asks, for the program status.
	pub fn title(&self) -> &str {
		&self.title
	}

	/// The whole plan as it reads now.
	fn plan(&self) -> String {
		let lead = self.lead.trim_end();
		if lead.is_empty() {
			self.text.clone()
		} else {
			format!("{lead}\n\n{}", self.text)
		}
	}

	/// The options that approve, by their index.
	fn approvals(&self) -> impl Iterator<Item = (usize, &acp::PermissionOption)> {
		self
			.proposal
			.options
			.iter()
			.enumerate()
			.filter(|(_, option)| {
				matches!(
					option.kind,
					acp::PermissionOptionKind::AllowOnce | acp::PermissionOptionKind::AllowAlways
				)
			})
	}

	/// The option Approve picks: the first that allows once, else the first
	/// that allows.
	fn default(&self) -> Option<usize> {
		let once = |(_, option): &(usize, &acp::PermissionOption)| {
			option.kind == acp::PermissionOptionKind::AllowOnce
		};
		self
			.approvals()
			.find(once)
			.or_else(|| self.approvals().next())
			.map(|(at, _)| at)
	}

	/// The option Approve picks, where it lasts longer than this plan.
	fn lasting(&self) -> Option<&acp::PermissionOption> {
		let option = self.proposal.options.get(self.default()?)?;
		(option.kind == acp::PermissionOptionKind::AllowAlways).then_some(option)
	}

	/// What turns the request down.
	fn rejection(&self) -> acp::RequestPermissionOutcome {
		self
			.proposal
			.options
			.iter()
			.find(|option| option.kind == acp::PermissionOptionKind::RejectOnce)
			.map_or(acp::RequestPermissionOutcome::Cancelled, |option| {
				acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
					option.option_id.clone(),
				))
			})
	}

	/// The model picked, unless it is the session's.
	fn picked_model(&self) -> Option<ModelChoice> {
		let model = self.models.get(self.model?)?;
		(!model.current).then(|| model.choice.clone())
	}

	/// Whether the plan is still the agent's, word for word and without a
	/// comment.
	const fn untouched(&self) -> bool {
		!self.edited && self.comments.is_empty()
	}

	/// The comments as a message has them: each under what it is about.
	fn notes(&self) -> String {
		let note = |comment: &ui::DocComment| {
			let quote: Vec<String> = comment
				.quote
				.lines()
				.map(|line| format!("> {line}"))
				.collect();
			format!("{}\n\n{}", quote.join("\n"), comment.note.trim())
		};
		self
			.comments
			.iter()
			.map(note)
			.collect::<Vec<_>>()
			.join("\n\n")
	}

	/// `intro`, then the plan when `whole`, then the comments.
	fn message(&self, intro: &str, whole: bool) -> String {
		let mut parts = vec![intro.to_owned()];
		if whole {
			parts.push(self.plan().trim().to_owned());
		}
		if !self.comments.is_empty() {
			if whole {
				parts.push(tr!("overlays_plan_review.my_comments").into_owned());
			}
			parts.push(self.notes());
		}
		parts.join("\n\n")
	}

	/// Closes the sheet with a decision that turns the request down and says
	/// `says`.
	#[expect(clippy::option_option, reason = "as `Decision::leave`")]
	fn decline(&self, leave: Option<Option<&'static str>>, says: Vec<String>) -> Decision {
		Decision {
			id: self.proposal.id.clone(),
			outcome: self.rejection(),
			model: leave.and_then(|_| self.picked_model()),
			leave,
			says,
			ends: self.proposal.ends,
		}
	}

	/// Executes the plan as option `at` allows it: the option itself when the
	/// plan is untouched, else a message with the plan as it is now.
	fn execute(&self, at: Option<usize>, compact: bool) -> Step {
		let option = at.and_then(|at| self.proposal.options.get(at));
		if let Some(option) = option.filter(|_| self.untouched() && !compact) {
			return Step::Finish(Effect::Plan(Box::new(Decision {
				id:      self.proposal.id.clone(),
				outcome: acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
					option.option_id.clone(),
				)),
				model:   self.picked_model(),
				leave:   None,
				says:    Vec::new(),
				ends:    false,
			})));
		}
		let whole = compact || self.edited;
		let intro = if whole {
			tr!("overlays_plan_review.execute_this_plan")
		} else {
			tr!("overlays_plan_review.execute_your_plan")
		};
		let mut says = Vec::new();
		if compact {
			says.push(format!("/{COMPACT}"));
		}
		says.push(self.message(&intro, whole));
		let mode = option.and_then(|option| match &*option.option_id.0 {
			"exit-plan-default" => Some("default"),
			"exit-plan-auto" => Some("auto"),
			"exit-plan-bypass" => Some("bypassPermissions"),
			"exit-plan-accept-edits" => Some("acceptEdits"),
			_ => None,
		});
		Step::Finish(Effect::Plan(Box::new(self.decline(Some(mode), says))))
	}

	/// Sends the comments and edits back; the agent goes on planning.
	fn refine(&self) -> Step {
		let intro = if self.edited {
			tr!("overlays_plan_review.go_on_from_my_version")
		} else {
			tr!("overlays_plan_review.change_the_plan")
		};
		let says = vec![self.message(&intro, self.edited)];
		Step::Finish(Effect::Plan(Box::new(self.decline(None, says))))
	}

	/// Turns the request down, or closes a plan nobody asks about.
	fn keep_planning(&self) -> Step {
		if self.proposal.id.is_none() {
			return Step::Close;
		}
		Step::Finish(Effect::Plan(Box::new(self.decline(None, Vec::new()))))
	}

	/// Enter: refines when there are comments, else approves.
	fn decide(&self) -> Step {
		if self.comments.is_empty() {
			self.execute(self.default(), false)
		} else {
			self.refine()
		}
	}

	/// The text is `text` now.
	fn rewrite(&mut self, text: String) {
		if text == self.text {
			return;
		}
		self.moved_comments(&text);
		self.headings = headings(&text);
		self.at = self.at.min(self.headings.len().saturating_sub(1));
		self.undo.push(std::mem::replace(&mut self.text, text));
		self.edited = true;
	}

	/// Keeps the comments at their words when the text becomes `text`: those
	/// after the change move with it.
	fn moved_comments(&mut self, text: &str) {
		let same = self
			.text
			.char_indices()
			.zip(text.chars())
			.find(|((_, old), new)| old != new)
			.map_or_else(|| self.text.len().min(text.len()), |((at, _), _)| at);
		let from = len16(&self.text[..self.text.floor_char_boundary(same)]);
		let (old, new) = (len16(&self.text), len16(text));
		for comment in &mut self.comments {
			if let Some(at) = &mut comment.at
				&& *at > from
			{
				*at = (*at + new).saturating_sub(old);
			}
		}
	}

	/// Deletes the section selected in Contents, its comments with it.
	fn delete_section(&mut self) {
		let Some(heading) = self.headings.get(self.at) else {
			return;
		};
		let section = heading.section.clone();
		let (from, to) = (len16(&self.text[..section.start]), len16(&self.text[..section.end]));
		self
			.comments
			.retain(|comment| comment.at.is_none_or(|at| !(from..to).contains(&at)));
		let text = format!("{}{}", &self.text[..section.start], &self.text[section.end..]);
		self.rewrite(text);
	}

	/// Selects heading `at` and scrolls the plan to it.
	fn go_to(&mut self, at: usize) {
		self.at = at;
		let n = self.jump.map_or(1, |jump| jump.n + 1);
		self.jump = Some(ui::DocJump::new(u32::try_from(at).unwrap_or(0), n));
	}

	/// The Contents: a row per heading, how many comments its section has.
	fn contents(&self) -> Node<Msg> {
		let sheet = self.key.clone();
		let top = self.headings.iter().map(|h| h.level).min().unwrap_or(1);
		let id = |at: usize| format!("h{at}");
		let mut list = ui::list()
			.key("toc")
			.role("omp.plan.toc")
			.selected(format!("layer.{}.page.split.sidebar.toc.{}", self.key, id(self.at)))
			.on_select(move |item| msg(&sheet, Action::Select(item.to_owned())));
		for (at, heading) in self.headings.iter().enumerate() {
			let next = self
				.headings
				.get(at + 1)
				.map_or(self.text.len(), |h| h.section.start);
			let own = len16(&self.text[..heading.section.start])..len16(&self.text[..next]);
			let notes = self
				.comments
				.iter()
				.filter(|comment| comment.at.is_some_and(|at| own.contains(&at)))
				.count();
			let mut item = ui::item(heading.text.as_str())
				.key(id(at))
				.role(format!("omp.plan.toc.depth{}", (heading.level - top).min(3)));
			if notes > 0 {
				item = item.value(ui::span(format!("✎{notes}")).style("warning"));
			}
			list = list.child(item);
		}
		ui::col()
			.key("sidebar")
			.prop("max", serde_json::json!({ "w": "32ch" }))
			.shrink(0.0)
			.child(list)
			.into()
	}

	/// The plan, to read, edit and comment on.
	fn document(&self) -> Node<Msg> {
		let [change, comment, uncomment] = [&self.key; 3].map(Clone::clone);
		let mut doc = ui::doc(self.text.as_str())
			.key("doc")
			.role("omp.plan.doc")
			.edit(true)
			.comment(true)
			.on_change(move |c| msg(&change, Action::Change(c.text.clone().unwrap_or_default())))
			.on_comment(move |c| msg(&comment, Action::Comment(c.clone())))
			.on_uncomment(move |id| msg(&uncomment, Action::Uncomment(id.to_owned())));
		if !self.comments.is_empty() {
			doc = doc.comments(self.comments.clone());
		}
		if let Some(jump) = self.jump {
			doc = doc.jump(jump);
		}
		doc.into()
	}

	/// The button of the decision Enter takes.
	fn decision(&self) -> ui::Button<Msg> {
		// What lasts longer than this plan says so in the agent's own words.
		let (name, label) = match self.lasting() {
			_ if !self.comments.is_empty() => {
				("refine", tr!("overlays_plan_review.refine").into_owned())
			},
			Some(option) => ("approve", option.name.clone()),
			None => ("approve", tr!("overlays_plan_review.approve_and_execute").into_owned()),
		};
		ui::button(label)
			.key(name)
			.on_click(msg(&self.key, Action::Act(name.to_owned())))
	}

	/// The decision Enter takes and, behind its chevron, the others.
	fn decisions(&self) -> Node<Msg> {
		let act = |name: &str| msg(&self.key, Action::Act(name.to_owned()));
		let changed =
			(!self.untouched()).then(|| tr!("overlays_plan_review.sent_as_a_message").into_owned());
		let refines = !self.comments.is_empty();
		let main = self
			.decision()
			.variant(ui::ButtonVariant::Primary)
			.keys(["enter"]);
		let mut items: Vec<ui::MenuItem> = Vec::new();
		// One way to approve needs no list of them, unless Enter refines.
		if refines || self.approvals().count() > 1 {
			for (at, option) in self.approvals() {
				let mut item = ui::MenuItem::new(format!("option{at}"), option.name.as_str());
				item.detail.clone_from(&changed);
				items.push(item);
			}
			if self.proposal.id.is_none() {
				let label = tr!("overlays_plan_review.approve_and_execute").into_owned();
				items.push(ui::MenuItem::new("approve", label));
			}
		}
		if self.compacts {
			items.push(
				ui::MenuItem::new("compact", tr!("overlays_plan_review.compact_then_execute"))
					.detail(tr!("overlays_plan_review.compact_is_two_steps").into_owned()),
			);
		}
		let mut group = ui::buttons()
			.key("decide")
			.variant(ui::ButtonsVariant::Split)
			.role("omp.plan.approve")
			.child(main);
		if !items.is_empty() {
			let mut menu = ui::menu()
				.key("more")
				.trigger(ui::ButtonVariant::Primary)
				.icon("chev")
				.align(ui::MenuAlign::Start)
				.title(tr!("overlays_plan_review.other_decisions").into_owned());
			for item in items {
				menu = menu.on_action(item.id.clone(), act(&item.id)).item(item);
			}
			group = group.child(menu);
		}
		group.into()
	}

	/// The model that executes the plan.
	fn model_menu(&self) -> Option<Node<Msg>> {
		if self.models.len() < 2 {
			return None;
		}
		let name = self
			.model
			.and_then(|at| self.models.get(at))
			.map_or_else(|| tr!("overlays_plan_review.model").into_owned(), |m| m.name.clone());
		let mut menu = ui::menu()
			.key("model")
			.role("omp.plan.model")
			.text(name)
			.caret(true)
			.title(tr!("overlays_plan_review.model_that_executes").into_owned());
		for (at, model) in self.models.iter().enumerate() {
			let id = format!("model{at}");
			let mut item = ui::MenuItem::new(id.as_str(), model.name.as_str());
			item.radio = Some("model".to_owned());
			item.checked = Some(self.model == Some(at));
			menu = menu
				.on_action(id.as_str(), msg(&self.key, Action::Act(id.clone())))
				.item(item);
		}
		Some(menu.into())
	}

	/// The label of the button that ends the sheet without executing.
	fn leave_label(&self) -> String {
		if self.proposal.id.is_some() {
			tr!("overlays_plan_review.keep_planning").into_owned()
		} else {
			tr!("overlays_plan_review.close").into_owned()
		}
	}
}

impl Overlay for PlanReview {
	fn key(&self) -> &str {
		&self.key
	}

	/// Put aside, it waits in the dock.
	fn docked(&self) -> bool {
		self.aside
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let leave = self.leave_label();
		if self.aside {
			let leave =
				Button { act: "deny", label: &leave, keys: &[], hint: "", primary: false };
			let parked = parked_node(
				&self.key,
				"omp.overlay.planReview.parked",
				&tr!("overlays_plan_review.plan"),
				&self.title,
				&leave,
			);
			// It is decided from outside the chat as the whole sheet is: there
			// its request is told, and a press on this button approves it.
			return match &self.told {
				Some(told) => parked
					.prop("request", told)
					.child(self.decision().hidden(true))
					.into(),
				None => parked.into(),
			};
		}
		let act = |name: &str| msg(&self.key, Action::Act(name.to_owned()));
		let body = ui::col()
			.key("body")
			.role("omp.plan.body")
			.grow(1.0)
			.child(self.document());
		let mut split = ui::row().key("split").gap("lg").align("start");
		if self.headings.len() > 1 {
			split = split.child(self.contents());
		}
		let dock = ui::row()
			.key("dock")
			.role("omp.plan.dock")
			.gap("sm")
			.align("center")
			.child(self.decisions())
			.children(self.model_menu())
			.child(ui::spacer().grow(1.0).key("fill"))
			.child(hide_button(&self.key))
			.child(
				ui::button(tr!("overlays_plan_review.copy").into_owned())
					.key("copy")
					.role("omp.btn")
					.keys(["c"])
					.on_click(act("copy")),
			)
			.child(
				ui::button(leave)
					.key("deny")
					.role("omp.btn")
					.on_click(act("deny")),
			);
		let mut sheet = ui::overlay()
			.key(self.key.as_str())
			.role("omp.overlay.planReview")
			.anchor(ui::Anchor::Center)
			.size("lg")
			.modal(true)
			.head(self.title.as_str())
			.child(
				ui::col()
					.key("page")
					.gap("md")
					.child(split.child(body))
					.child(dock),
			);
		if let Some(told) = &self.told {
			sheet = sheet.prop("request", told);
		}
		sheet.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("enter") {
			return self.decide();
		}
		if key.is("escape") || key.is("alt+h") {
			self.aside = true;
		} else if let Some(to) = moved(key, self.at, self.headings.len()) {
			self.go_to(to);
		} else if let Some(at) = digit(key, self.headings.len()) {
			self.go_to(at);
		} else if key.is("c") {
			return Step::Run(Effect::Copy(self.plan()));
		} else if key.is("d") {
			self.delete_section();
		} else if key.is("u")
			&& let Some(text) = self.undo.pop()
		{
			self.rewrite(text);
			self.undo.pop();
			self.edited = !self.undo.is_empty();
		}
		Step::Stay
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) => match act.as_str() {
				"approve" => return self.execute(self.default(), false),
				"refine" => return self.refine(),
				"compact" => return self.execute(self.default(), true),
				"copy" => return Step::Run(Effect::Copy(self.plan())),
				"deny" => return self.keep_planning(),
				"hide" => self.aside = true,
				"show" => self.aside = false,
				act => {
					if let Some(at) = act.strip_prefix("option").and_then(|at| at.parse().ok()) {
						return self.execute(Some(at), false);
					}
					if let Some(at) = act.strip_prefix("model").and_then(|at| at.parse().ok()) {
						self.model = Some(at);
					}
				},
			},
			Action::Select(item) => {
				let at = crate::overlay::item_key(&item).strip_prefix('h');
				if let Some(at) = at.and_then(|at| at.parse().ok()) {
					self.go_to(at);
				}
			},
			Action::Change(text) => self.rewrite(text),
			Action::Comment(comment) => {
				if let Some(id) = comment.comment {
					if let Some(old) = self.comments.iter_mut().find(|old| old.id == id) {
						old.note = comment.note;
					}
				} else {
					self.next += 1;
					self.comments.push(ui::DocComment {
						id:    format!("c{}", self.next),
						quote: comment.quote.unwrap_or_default(),
						at:    comment.at,
						note:  comment.note,
					});
				}
			},
			Action::Uncomment(id) => self.comments.retain(|comment| comment.id != id),
			_ => {},
		}
		Step::Stay
	}

	fn parked(&self) -> bool {
		self.aside
	}

	fn park(&mut self) {
		self.aside = true;
	}

	fn resume(&mut self) {
		self.aside = false;
	}

	/// A message in place of a decision turns the plan down; without a request
	/// there is nothing to turn down.
	fn skip(&self) -> Option<Effect> {
		self.proposal.id.as_ref()?;
		Some(Effect::Plan(Box::new(self.decline(None, Vec::new()))))
	}
}
