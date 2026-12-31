//! What a pane's program asks of its user, read from its terminal alone.
//!
//! A window turns it into its needs-attention inbox
//! ([`crate::session::Session`], [`Alert`]) and the session daemon into
//! what it tells the clients following it ([`crate::daemon`]), so both
//! read a program the same way: its status reports (OSC 7501), a
//! notification (OSC 9/99/777) from a program that reports none, and the
//! structured approval it waits on (an omp tool asking), with the event
//! that answers it from outside its own buttons ([`Approval::event`]): a
//! notification's, or a phone's Lock Screen through the daemon.

use std::{fmt::Write as _, ops::ControlFlow};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use stencil_hash::stable_hash;
use stencil_term::{
	Notification, Screen, SurfaceId,
	status::{Blocker, Record, Records, State, invisible},
	surface::{Document, EpochId, Kind, Node},
};

use crate::{
	agent_snapshot::{edit_stat, find_node, node_text, role, short_question, summarize_question},
	session::Alert,
};

/// Maximum number of answer options offered directly on a Lock Screen or
/// Live Update.
pub const MAX_OPTIONS: usize = 3;

/// What a pane's program is doing, as far as its user is concerned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AttentionState {
	/// At rest, or it never said.
	#[default]
	Idle,
	/// It says it works (OSC 7501 `working`).
	Working,
	/// It waits on the user: it says it is blocked (OSC 7501 `blocked`),
	/// or, not reporting its status, sent a notification (OSC 9/99/777).
	Waiting,
	/// It says it finished a piece of work (OSC 7501 `done`).
	Finished,
	/// It says it failed and stopped (OSC 7501 `error`).
	Failed,
}

impl AttentionState {
	/// The state of a program whose terminal's current status record
	/// (`stencil_term::Event::Status`) says `state`; `None`: no record.
	pub const fn of(state: Option<State>) -> Self {
		match state {
			Some(State::Blocked) => Self::Waiting,
			Some(State::Done) => Self::Finished,
			Some(State::Error) => Self::Failed,
			Some(state) if state.under_way() => Self::Working,
			_ => Self::Idle,
		}
	}

	/// Its name to scripts, one of those `tern agents` and
	/// `cx.agents:list()` give an agent: a program that finished or failed is
	/// idle again.
	pub const fn agent_state(self) -> &'static str {
		match self {
			Self::Working => "working",
			Self::Waiting => "waiting_input",
			Self::Idle | Self::Finished | Self::Failed => "idle",
		}
	}

	/// How the work of a program idle again ended, when it said so.
	pub const fn outcome(self) -> Option<&'static str> {
		match self {
			Self::Finished => Some("done"),
			Self::Failed => Some("error"),
			Self::Idle | Self::Working | Self::Waiting => None,
		}
	}

	/// The state a notification from the program of `screen` puts it in:
	/// waiting, unless the program reports its status, which then says when
	/// it waits or finished (its notices only repeat it).
	pub fn of_notice(screen: &Screen) -> Option<Self> {
		(!screen.status().reported()).then_some(Self::Waiting)
	}

	/// The inbox alert a program entering it raises; `None` when it does
	/// not call for its user.
	pub const fn alert(self) -> Option<Alert> {
		match self {
			Self::Waiting => Some(Alert::Waiting),
			Self::Finished => Some(Alert::Finished),
			Self::Failed => Some(Alert::Failed),
			Self::Idle | Self::Working => None,
		}
	}
}

/// What a status record says, as the Agents widget and the tab lists show
/// it: its message, else its title (a background job's child record carries
/// only a title); `None` when both are blank.
pub fn record_text(record: &Record) -> Option<&str> {
	record
		.msg
		.as_deref()
		.or(record.title.as_deref())
		.map(str::trim)
		.filter(|text| !text.is_empty())
}

/// What `read` takes from `records` in `state`: from the root record (the
/// program itself), else from the most recently updated child that has it.
pub fn read_first<'a, T>(
	records: &'a Records,
	state: State,
	read: impl Fn(&'a Record) -> Option<T>,
) -> Option<T> {
	let mut first = First::NONE;
	for record in records.iter().filter(|r| r.state == state) {
		first.offer(record, read(record));
	}
	first.value
}

/// What [`read_first`] holds of the records seen so far, least recently
/// updated first.
struct First<T> {
	value: Option<T>,
	/// It is the root record's, which no child's replaces.
	root:  bool,
}

impl<T> First<T> {
	const NONE: Self = Self { value: None, root: false };

	/// Takes what `record` has, when it has any and comes first.
	fn offer(&mut self, record: &Record, value: Option<T>) {
		if value.is_some() && !self.root {
			*self = Self { value, root: record.id.is_empty() };
		}
	}
}

/// Whether a program of `records` works without saying at what itself, so
/// that the step its chat shows speaks for it. A job's text is not its own.
pub fn works_silently(records: &Records) -> bool {
	records.current().is_some_and(|r| r.state == State::Working)
		&& records
			.get("")
			.is_none_or(|root| root.state == State::Working && record_text(root).is_none())
}

/// A hash of all a tab's line and mark can read of `records` ([`read_first`],
/// [`works_silently`], [`Records::reported`]), 0 without any: what else a
/// report updates (progress, tokens) leaves it be.
pub fn line_hash(records: &Records) -> u64 {
	if records.is_empty() {
		return 0;
	}
	let mut states = [State::Blocked, State::Error, State::Working, State::Done]
		.map(|state| (state, false, First::NONE, First::NONE));
	for record in records.iter() {
		let held = states.iter_mut().find(|(state, ..)| *state == record.state);
		if let Some((_, any, text, blocker)) = held {
			*any = true;
			text.offer(record, record_text(record));
			blocker.offer(record, record.blocker);
		}
	}
	let read = states.map(|(_, any, text, blocker)| (any, text.value, blocker.value));
	stencil_hash::hash((records.reported(), works_silently(records), read))
}

/// Most bytes of a [`OneLine`], as of a status report's message: a notice and
/// a chat's text have no such limit of their own.
pub(crate) const LINE_LIMIT: usize = 2048;

/// Text on one line, taken piece by piece: whitespace and control characters
/// collapsed to single spaces, invisible formatting dropped, as status reports
/// arrive, and cut with `…` at [`LINE_LIMIT`].
#[derive(Default)]
pub struct OneLine {
	text: String,
	/// A space goes before the next character.
	gap:  bool,
}

impl OneLine {
	/// Adds `text`; breaks once the line is full, after which it takes no
	/// more.
	pub fn push(&mut self, text: &str) -> ControlFlow<()> {
		self
			.text
			.reserve(text.len().min(LINE_LIMIT - self.text.len()));
		for c in text.chars().filter(|&c| !invisible(c)) {
			if c.is_whitespace() || c.is_control() {
				self.gap = !self.text.is_empty();
				continue;
			}
			let gap = std::mem::take(&mut self.gap);
			if self.text.len() + usize::from(gap) + c.len_utf8() > LINE_LIMIT - '…'.len_utf8() {
				self.text.push('…');
				return ControlFlow::Break(());
			}
			if gap {
				self.text.push(' ');
			}
			self.text.push(c);
		}
		ControlFlow::Continue(())
	}

	/// The line.
	pub fn finish(self) -> String {
		self.text
	}
}

/// `text` as [`OneLine`].
pub fn one_line(text: &str) -> String {
	let mut line = OneLine::default();
	let _ = line.push(text);
	line.finish()
}

/// A status report's task label and message for inboxes and notifications;
/// an unlabeled child uses its id so its work can be distinguished.
pub fn status_text(record: Record) -> String {
	let label = record
		.title
		.or_else(|| (!record.id.is_empty()).then_some(record.id));
	match (label, record.msg) {
		(Some(mut label), Some(message)) => {
			label.push_str(": ");
			label.push_str(&message);
			label
		},
		(Some(label), None) => label,
		(None, message) => message.unwrap_or_default(),
	}
}

/// A notification's headline and what stands under it: its title and body,
/// or the body alone when it has no title.
pub fn notice_text(notification: Notification) -> (String, String) {
	if notification.title.is_empty() {
		(notification.body, String::new())
	} else {
		(notification.title, notification.body)
	}
}

/// A notification's headline `text` and what stands under it (`sub`,
/// [`notice_text`]) as the one line said of a pane waiting on it.
pub fn notice_line(text: &str, sub: &str) -> String {
	if sub.is_empty() {
		text.to_owned()
	} else {
		format!("{text}: {sub}")
	}
}

/// A structured tool approval carried on the daemon attention wire protocol
/// (`PaneSummary.approval`): an omp tool node with `status:"ask"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
	/// Its surface.
	pub surface: String,
	/// The asking node.
	pub node:    String,
	/// It offers scopes (once, this session, always).
	pub scopes:  bool,
}

impl Approval {
	/// The action event `answer` sends, as the approval's own buttons do.
	#[must_use]
	pub fn event(&self, answer: Answer) -> Value {
		let (act, value) = match (answer, self.scopes) {
			(Answer::Deny, _) => ("deny", None),
			(Answer::Once | Answer::Option(_), true) => ("allow", Some("once")),
			(Answer::Session, true) => ("allow", Some("session")),
			(Answer::Once | Answer::Session | Answer::Option(_), false) => ("allow", None),
		};
		let mut ev = json!({ "ev": "action", "sf": self.surface, "id": self.node, "act": act });
		if let Some(value) = value {
			ev["value"] = json!(value);
		}
		ev
	}
}

/// What kind of user prompt an agent is waiting on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskKind {
	/// Tool execution / file edit / command approval.
	#[default]
	Permission,
	/// A question with options or free text.
	Question,
	/// Approval of an implementation plan.
	Plan,
}

impl AskKind {
	/// Wire string representation.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Permission => "permission",
			Self::Question => "question",
			Self::Plan => "plan",
		}
	}
}

/// How an answer from a notification or Lock Screen is delivered back into a
/// waiting surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptAction {
	/// Display-only prompt (no safe single-tap Lock Screen action).
	DisplayOnly,
	/// Tool node with `status: "ask"` (`confirm: "scopes"` when scoped).
	ToolApproval {
		/// Surface id carrying the asking node.
		surface: String,
		/// Node id of the asking tool.
		node:    String,
		/// Whether the tool accepts `once` / `session` scopes.
		scopes:  bool,
	},
	/// `omp.overlay.permission`, whose options are the buttons of its action
	/// row (clicking one picks it).
	PermissionOverlay {
		/// Surface id carrying the permission overlay.
		surface:      String,
		/// Node ids of its option buttons, trailing first (the default answer
		/// first; up to [`MAX_OPTIONS`] from [`prompt`]).
		option_ids:   Vec<String>,
		/// Node id of the default (accent) button, an allow.
		allow_btn_id: Option<String>,
		/// Node id of the button Esc picks (`deny`), a reject.
		deny_btn_id:  Option<String>,
	},
	/// Single-choice `omp.overlay.ask` (`select` picks a radio row, then
	/// clicking submit finishes the sheet).
	AskOverlay {
		/// Surface id carrying the ask overlay.
		surface:       String,
		/// Node id of the `omp.ask.options` list.
		list_id:       String,
		/// Node ids of its selectable option rows (up to [`MAX_OPTIONS`] from
		/// [`prompt`]).
		option_ids:    Vec<String>,
		/// Node id of the submit action button.
		submit_btn_id: String,
		/// Optional node id of the cancel/decline action button.
		cancel_btn_id: Option<String>,
	},
	/// Single-choice `Kind::Questions` step (`change` picks the value, then
	/// `submit` or `next`).
	Questions {
		/// Surface id carrying the questionnaire node.
		surface:       String,
		/// Node id of the `Kind::Questions` node.
		node_id:       String,
		/// Question item id at the active step.
		item_id:       String,
		/// Wire values of its choices (up to [`MAX_OPTIONS`] from [`prompt`]).
		choice_values: Vec<String>,
		/// Answers already recorded on the questionnaire.
		answers:       Map<String, Value>,
		/// Whether this is the final step (send `submit` instead of `next`).
		is_last:       bool,
	},
	/// `omp.overlay.planReview` with explicit approve/deny button nodes.
	PlanReview {
		/// Surface id carrying the plan review overlay.
		surface:        String,
		/// Optional node id of the approve action button.
		approve_btn_id: Option<String>,
		/// Optional node id of the deny/reject action button.
		deny_btn_id:    Option<String>,
	},
}

/// A structured prompt a program waits on (tool approval, permission sheet,
/// question overlay, questionnaire, or plan review), carrying its summarized
/// headline, compact chip text, optional choice labels, and how to deliver an
/// answer back to its surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
	/// Permission, question, or plan review.
	pub kind:    AskKind,
	/// Summarized single-line question or approval headline.
	pub text:    String,
	/// Ultra-short (≤13 char) label for the Dynamic Island and status chip.
	pub short:   String,
	/// Optional subtitle (context description or `+a −r` diff stat).
	pub detail:  Option<String>,
	/// Choice button labels for option-based prompts; empty for classic
	/// Allow / Deny tool approvals.
	pub options: Vec<String>,
	/// Whether a classic tool approval offers session scope.
	pub scopes:  bool,
	/// How to deliver an answer into the program's TSP surface.
	pub action:  PromptAction,
}

impl Prompt {
	/// Whether `other` asks the same: the answers it recorded and what it
	/// says beside the question may differ.
	pub fn asks_same(&self, other: &Self) -> bool {
		self.text == other.text
			&& self.options == other.options
			&& match (&self.action, &other.action) {
				(
					PromptAction::Questions { surface, node_id, item_id, .. },
					PromptAction::Questions {
						surface: other_surface,
						node_id: other_node,
						item_id: other_item,
						..
					},
				) => (surface, node_id, item_id) == (other_surface, other_node, other_item),
				(action, other) => action == other,
			}
	}
}

/// An answer to a [`Prompt`] given outside its own buttons: on a
/// notification, or on a phone's Lock Screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
	/// Allow only this time.
	Once,
	/// Allow for this session.
	Session,
	/// Deny / cancel.
	Deny,
	/// Pick choice N (from 0) of a question or permission overlay; a Lock
	/// Screen's or notification's are `opt:0`..`opt:3`.
	Option(u8),
}

impl Answer {
	/// The answer button `action` gives (`allow-once`, `allow-session`,
	/// `deny`, `opt:0`..`opt:3`); `None` for any other, which answers nothing.
	#[must_use]
	pub fn of(action: &str) -> Option<Self> {
		match action {
			"allow-once" => Some(Self::Once),
			"allow-session" => Some(Self::Session),
			"deny" => Some(Self::Deny),
			"opt:0" => Some(Self::Option(0)),
			"opt:1" => Some(Self::Option(1)),
			"opt:2" => Some(Self::Option(2)),
			"opt:3" => Some(Self::Option(3)),
			_ => None,
		}
	}

	/// Its button's action, as [`Answer::of`] reads it and an answer from a
	/// phone says it.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Once => "allow-once",
			Self::Session => "allow-session",
			Self::Deny => "deny",
			Self::Option(0) => "opt:0",
			Self::Option(1) => "opt:1",
			Self::Option(2) => "opt:2",
			Self::Option(_) => "opt:3",
		}
	}
}

/// What an [`Answer`] does to what a [`Prompt`] asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
	/// Turns it down.
	Deny,
	/// Allows this one request.
	Once,
	/// Allows more than this one, or nobody says for how long: the user's to
	/// give.
	Lasting,
	/// Answers a question.
	Reply,
}

impl Prompt {
	/// What `answer` does to what this asks. A sheet's buttons do not show how
	/// long they last (its default may well be a lasting one), so one allows
	/// just once only where its chat says so ([`Request::once`]).
	#[must_use]
	pub fn effect(&self, request: &Request, answer: Answer) -> Effect {
		match (&self.action, answer) {
			(_, Answer::Deny) => Effect::Deny,
			(PromptAction::ToolApproval { .. }, Answer::Once) => Effect::Once,
			(PromptAction::PermissionOverlay { option_ids, deny_btn_id, .. }, Answer::Option(at)) => {
				let at = usize::from(at);
				if deny_btn_id.is_some() && option_ids.get(at) == deny_btn_id.as_ref() {
					Effect::Deny
				} else if request.once.get(at) == Some(&true) {
					Effect::Once
				} else {
					Effect::Lasting
				}
			},
			// Its Approve picks an option that allows once where there is one.
			(PromptAction::PlanReview { .. }, _) if request.once.contains(&true) => Effect::Once,
			_ if self.kind != AskKind::Question => Effect::Lasting,
			_ => Effect::Reply,
		}
	}

	/// Whether `answer` lets the program do what it asks leave for: only
	/// whoever saw all of that may give it. A question asks for none.
	#[must_use]
	pub fn allows(&self, request: &Request, answer: Answer) -> bool {
		self.kind != AskKind::Question && self.effect(request, answer) != Effect::Deny
	}

	/// Whether this prompt can be answered directly from a Lock Screen or
	/// notification.
	#[must_use]
	pub const fn answerable(&self) -> bool {
		!matches!(self.action, PromptAction::DisplayOnly)
	}

	/// Whether this prompt is a classic tool approval (`allow-once` / `deny`
	/// with optional session scope) suitable for OS notification buttons.
	#[must_use]
	pub const fn is_tool_approval(&self) -> bool {
		matches!(self.action, PromptAction::ToolApproval { .. })
	}

	/// Extracts the wire [`Approval`] when this prompt is a classic tool
	/// approval.
	#[must_use]
	pub fn tool_approval(&self) -> Option<Approval> {
		match &self.action {
			PromptAction::ToolApproval { surface, node, scopes } => {
				Some(Approval { surface: surface.clone(), node: node.clone(), scopes: *scopes })
			},
			_ => None,
		}
	}

	/// The TSP surface event(s) that deliver `answer` into the waiting
	/// surface. Empty when `answer` does not apply to this prompt.
	#[must_use]
	pub fn events(&self, answer: Answer) -> Vec<Value> {
		match &self.action {
			PromptAction::DisplayOnly => Vec::new(),
			PromptAction::ToolApproval { surface, node, scopes } => {
				let (act, value) = match (answer, *scopes) {
					(Answer::Deny, _) => ("deny", None),
					(Answer::Once, true) => ("allow", Some("once")),
					(Answer::Session, true) => ("allow", Some("session")),
					(Answer::Once | Answer::Session, false) => ("allow", None),
					(Answer::Option(_), _) => return Vec::new(),
				};
				let mut ev = json!({ "ev": "action", "sf": surface, "id": node, "act": act });
				if let Some(value) = value {
					ev["value"] = json!(value);
				}
				vec![ev]
			},
			PromptAction::PermissionOverlay { surface, option_ids, allow_btn_id, deny_btn_id } => {
				let button = match answer {
					Answer::Option(i) => option_ids.get(usize::from(i)),
					Answer::Once | Answer::Session => allow_btn_id.as_ref(),
					Answer::Deny => deny_btn_id.as_ref(),
				};
				button.map_or_default(|btn| vec![pressed(surface, btn)])
			},
			PromptAction::AskOverlay {
				surface,
				list_id,
				option_ids,
				submit_btn_id,
				cancel_btn_id,
			} => match answer {
				Answer::Option(i) => option_ids.get(usize::from(i)).map_or_default(|item| {
					let select = json!({
						"ev": "select", "sf": surface, "id": list_id, "item": item, "elsewhere": true,
					});
					vec![select, pressed(surface, submit_btn_id)]
				}),
				Answer::Deny => cancel_btn_id
					.as_ref()
					.map_or_default(|btn| vec![pressed(surface, btn)]),
				Answer::Once | Answer::Session => Vec::new(),
			},
			PromptAction::Questions { surface, node_id, item_id, choice_values, answers, is_last } => {
				let Answer::Option(i) = answer else {
					return Vec::new();
				};
				let Some(val) = choice_values.get(usize::from(i)) else {
					return Vec::new();
				};
				let change = json!({
					"ev": "change",
					"sf": surface,
					"id": node_id,
					"item": item_id,
					"value": val,
				});
				let step = if *is_last {
					let mut merged = answers.clone();
					merged.insert(item_id.clone(), Value::String(val.clone()));
					json!({
						"ev": "action",
						"sf": surface,
						"id": node_id,
						"act": "submit",
						"value": merged,
					})
				} else {
					json!({
						"ev": "action",
						"sf": surface,
						"id": node_id,
						"act": "next",
						"item": item_id,
					})
				};
				vec![change, step]
			},
			PromptAction::PlanReview { surface, approve_btn_id, deny_btn_id } => match answer {
				Answer::Once | Answer::Session => approve_btn_id
					.as_ref()
					.map_or_default(|btn| vec![pressed(surface, btn)]),
				Answer::Deny => deny_btn_id
					.as_ref()
					.map_or_default(|btn| vec![pressed(surface, btn)]),
				Answer::Option(_) => Vec::new(),
			},
		}
	}
}

/// The click on button `id` of surface `sf` that an [`Answer`] stands for. It
/// says it was given `elsewhere`: a chat drops a click of its own on a sheet
/// that has only just come up, and whoever answers from here read the request.
fn pressed(sf: &str, id: &str) -> Value {
	json!({ "ev": "action", "sf": sf, "id": id, "act": "click", "elsewhere": true })
}

/// The structured prompt the program of `screen` waits on, if any: a tool
/// approval (`status:"ask"`), a permission overlay (`omp.overlay.permission`),
/// a question overlay (`omp.overlay.ask`), a questionnaire (`Kind::Questions`),
/// or a plan review (`omp.overlay.planReview`). `fallback_msg` supplies text
/// when the asking node itself carries none.
///
/// At most [`MAX_OPTIONS`] options, as a Lock Screen or notification offers
/// them; [`prompt_all`] reads every one.
#[must_use]
pub fn prompt(screen: &Screen, fallback_msg: &str) -> Option<Prompt> {
	read_prompt(screen, fallback_msg, MAX_OPTIONS).map(|(prompt, _)| prompt)
}

/// The structured prompt the program of `screen` waits on, with every option.
///
/// The desktop's needs-you cards ([`crate::needs`]) answer any of them, where
/// a Lock Screen offers the first [`MAX_OPTIONS`] ([`prompt`]).
#[must_use]
pub fn prompt_all(screen: &Screen, fallback_msg: &str) -> Option<Prompt> {
	read_prompt(screen, fallback_msg, usize::MAX).map(|(prompt, _)| prompt)
}

/// The most bytes [`request`] reads of what is asked.
const REQUEST_MAX: usize = 64 << 10;

/// What a [`Prompt`] asks in full, where the prompt itself has the few words
/// that fit a notification: for whoever answers without its chat in view.
///
/// Its texts show every character: those that draw nothing or turn the text
/// around them are spelled out ([`visible`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
	/// Which request this is: another has another, and so does one whose words
	/// changed.
	pub id:             String,
	/// The question, or what is to be allowed.
	pub text:           String,
	/// The command, the changes and whatever else comes with it.
	pub detail:         Option<String>,
	/// The labels of [`Prompt::options`].
	pub options:        Vec<String>,
	/// Which of them allow a permission this once and no longer; of a plan,
	/// which has no options here, whether approving it does. Only the chat
	/// knows: a label is its agent's own words.
	pub once:           Vec<bool>,
	/// The agent's own name of what approving a plan gives, where that lasts
	/// longer than the plan: what a button that approves it says.
	pub lasting:        Option<String>,
	/// Whether this is all of it. Only a program that says so itself is taken
	/// to have told all that a permission or plan covers.
	pub complete:       bool,
	/// Whether this is all there is to go by: it is [`Self::complete`], or its
	/// program (omp) has no way to say so and this is all its own chat shows.
	pub known:          bool,
	/// [`Self::detail`] in one line without its Markdown, as its chat puts it.
	pub gist:           Option<String>,
	/// Every question of it, where all can be answered at once.
	pub form:           Option<Form>,
	/// The surface and node that take a refusal with its reason.
	pub(crate) refuses: Option<(String, String)>,
}

/// The questions of a [`Request`] and how its program takes the answers to
/// all of them together: those of a sheet that shows one at a time, takes
/// several answers or one in other words too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
	/// The questions, in order.
	pub questions: Vec<Asked>,
	/// The surface that asks.
	surface:       String,
	/// Its node that does.
	node:          String,
	/// For a [`Kind::Questions`], what each question and its choices are
	/// called; empty for a sheet, which takes what they say.
	names:         Vec<(String, Vec<String>)>,
}

/// One question of a [`Form`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Asked {
	/// The question.
	pub question: String,
	/// What stands with it.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub note:     Option<String>,
	/// The answers to pick from.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub choices:  Vec<Pick>,
	/// Several of them may be picked.
	pub multi:    bool,
	/// It takes an answer in other words.
	pub own:      bool,
	/// It needs an answer.
	pub required: bool,
	/// The answer is a secret.
	#[serde(skip_serializing_if = "std::ops::Not::not")]
	pub secret:   bool,
}

/// An answer to pick of an [`Asked`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Pick {
	/// What it says.
	pub label:  String,
	/// What stands under it.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub detail: Option<String>,
	/// [`Self::label`] as its program wrote it.
	#[serde(skip)]
	raw:        String,
}

impl Pick {
	fn of(label: &str, detail: Option<&str>) -> Self {
		Self { label: visible(label), detail: detail.map(visible), raw: label.to_owned() }
	}
}

impl Form {
	/// The form in the `request` prop `told` of `node`, or that of a
	/// questionnaire.
	fn of(surface: &str, node: &Node, told: Option<&Value>) -> Option<Self> {
		let text = |item: &Value, key: &str| {
			item
				.get(key)
				.and_then(Value::as_str)
				.filter(|text| !text.is_empty())
				.map(visible)
		};
		let flag = |item: &Value, key: &str| item.get(key).and_then(Value::as_bool) == Some(true);
		let list = |item: &Value| {
			item
				.get("choices")
				.and_then(Value::as_array)
				.cloned()
				.unwrap_or_default()
		};
		let pick = |choice: &Value| {
			let said = |key: &str| choice.get(key).and_then(Value::as_str);
			Some(Pick::of(said("label").or_else(|| said("value"))?, said("detail")))
		};
		let (items, names) = if node.kind() == Kind::Questions {
			let items = node.prop("items")?.as_array()?;
			let name = |v: &Value| Some(v.get("value")?.as_str()?.to_owned());
			let names = items
				.iter()
				.map(|item| {
					let id = item.get("id")?.as_str()?.to_owned();
					Some((id, list(item).iter().filter_map(name).collect()))
				})
				.collect::<Option<Vec<(String, Vec<String>)>>>()?;
			(items, names)
		} else {
			(told?.get("form")?.as_array()?, Vec::new())
		};
		let questions: Vec<Asked> = items
			.iter()
			.map(|item| Asked {
				question: text(item, "question")
					.or_else(|| text(item, "prompt"))
					.unwrap_or_default(),
				note:     text(item, "note").or_else(|| text(item, "description")),
				choices:  list(item).iter().filter_map(pick).collect(),
				multi:    flag(item, "multi"),
				own:      flag(item, "own")
					|| item
						.get("other")
						.is_some_and(|other| !matches!(other, Value::Null | Value::Bool(false))),
				required: flag(item, "required"),
				secret:   flag(item, "secret"),
			})
			.collect();
		let whole = names.is_empty()
			|| questions
				.iter()
				.zip(&names)
				.all(|(asked, (_, values))| asked.choices.len() == values.len());
		(!questions.is_empty() && whole).then(|| Self {
			questions,
			surface: surface.to_owned(),
			node: node.id().to_owned(),
			names,
		})
	}

	/// The event that answers all of it with `answers`, for each question in
	/// turn the labels picked or the answer in other words.
	///
	/// # Errors
	/// The answer that is none of its question's, or what of them is missing.
	pub fn fill(&self, answers: &[Vec<String>]) -> Result<Value, String> {
		if answers.len() != self.questions.len() {
			return Err(format!("{} / {}", answers.len(), self.questions.len()));
		}
		let mut filled = Vec::new();
		for (asked, given) in self.questions.iter().zip(answers) {
			let mut said: Vec<(Option<usize>, String)> = Vec::new();
			for answer in given.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
				let is = |pick: &Pick| pick.raw == answer || pick.label == answer;
				let like = |pick: &Pick| pick.label.to_lowercase() == answer.to_lowercase();
				let at = asked.choices.iter().position(is);
				let at = at.or_else(|| asked.choices.iter().position(like));
				match at {
					Some(at) => said.push((Some(at), asked.choices[at].raw.clone())),
					None if asked.own => said.push((None, answer.to_owned())),
					None => return Err(answer.to_owned()),
				}
			}
			if said.is_empty() && asked.required || said.len() > 1 && !asked.multi {
				return Err(asked.question.clone());
			}
			filled.push(said);
		}
		let (act, value) = if self.names.is_empty() {
			let labels = |said: Vec<(_, String)>| said.into_iter().map(|(_, text)| text).collect();
			let all: Vec<Vec<String>> = filled.into_iter().map(labels).collect();
			("answer", json!(all))
		} else {
			let mut all = Map::new();
			for ((asked, (id, values)), said) in self.questions.iter().zip(&self.names).zip(filled) {
				let mut said = said
					.into_iter()
					.map(|(at, text)| at.map_or(text, |at| values[at].clone()));
				let value = if asked.multi {
					Some(json!(said.collect::<Vec<_>>())).filter(|v| *v != json!([]))
				} else {
					said.next().map(Value::String)
				};
				if let Some(value) = value {
					all.insert(id.clone(), value);
				}
			}
			("submit", Value::Object(all))
		};
		Ok(json!({ "ev": "action", "sf": self.surface, "id": self.node, "act": act, "value": value }))
	}
}

/// The most a card says of a [`Request`] at a glance: its first two lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Brief {
	/// The first line, word for word.
	pub title: String,
	/// The second, or nothing; unless these are all, the request's
	/// [`Request::gist`] where it has one.
	pub more:  String,
	/// Whether these are all that is known of the request, word for word.
	pub whole: bool,
}

impl Request {
	/// The event that turns it down and tells the agent `why`; `None` where its
	/// chat takes no reason with a refusal.
	#[must_use]
	pub fn refusal(&self, why: &str) -> Option<Value> {
		let (surface, node) = self.refuses.as_ref()?;
		Some(json!({ "ev": "action", "sf": surface, "id": node, "act": "refuse", "value": why }))
	}

	/// What it asks, unless its detail opens with the same words: many agents
	/// call a command by the command.
	#[must_use]
	pub fn headline(&self) -> Option<&str> {
		headline(&self.text, self.detail.as_deref())
	}

	/// All of it, each line break marked ([`broken`]).
	#[must_use]
	pub fn body(&self) -> String {
		let parts = [self.headline(), self.detail.as_deref()];
		let parts: Vec<_> = parts.into_iter().flatten().map(broken).collect();
		parts.join("\n")
	}

	/// The most a card says of it at a glance.
	#[must_use]
	pub fn brief(&self) -> Brief {
		let parts = [self.headline(), self.detail.as_deref()];
		let mut lines = parts
			.into_iter()
			.flatten()
			.flat_map(|part| part.trim_end_matches('\n').split('\n'));
		let [title, more] =
			[lines.next(), lines.next()].map(|line| line.unwrap_or_default().to_owned());
		// A line of a card draws several blanks as one, and none at its ends.
		let drawn = |line: &str| line.trim() == line && !line.contains("  ") && !line.contains('\t');
		let whole = self.known && lines.next().is_none() && drawn(&title) && drawn(&more);
		// What may be allowed at a glance stays word for word.
		let gist = self
			.gist
			.as_ref()
			.filter(|_| !whole && self.headline().is_some());
		let more = gist.cloned().unwrap_or(more);
		Brief { title, more, whole }
	}
}

/// `text`, what is asked, unless `detail` opens with the same words.
#[must_use]
pub fn headline<'a>(text: &'a str, detail: Option<&str>) -> Option<&'a str> {
	let text = text.trim();
	let bare = text.trim_matches('`').trim();
	if bare.is_empty() {
		return None;
	}
	let rest = detail.unwrap_or_default().trim_start().strip_prefix(bare);
	let said = rest.is_some_and(|rest| !rest.starts_with(|c: char| !c.is_whitespace()));
	(!said).then_some(text)
}

/// `text` with each line break marked: a line that only wraps, or one that
/// ends in blanks, looks no different otherwise.
#[must_use]
pub fn broken(text: &str) -> String {
	text.trim_end_matches('\n').replace('\n', "↵\n")
}

/// Whether `text` is one line of at most `columns` columns, a wide character
/// taking two.
#[must_use]
pub fn fits(text: &str, columns: usize) -> bool {
	let width = |c: char| if c.is_ascii() { 1 } else { 2 };
	!text.contains('\n') && text.chars().map(width).sum::<usize>() <= columns
}

/// The most columns of a question a Lock Screen shows: an Android
/// notification's title is one line.
const GLANCE_TITLE: usize = 32;
/// The most columns of the line under it.
const GLANCE_MORE: usize = 40;
/// The most columns of a button's label, by how many buttons share the row.
const GLANCE_LABEL: [usize; MAX_OPTIONS] = [40, 20, 13];
/// A refusal's label where the chat's own is not offered; the phones' views
/// say it in English too.
const GLANCE_DENY: &str = "Deny";

/// What a Lock Screen shows of a prompt, and the answers it may give: the
/// host decides, as a phone sees only this. It lets the program go on only
/// where it shows all that is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glance {
	/// The question.
	pub text:    String,
	/// The line under it.
	pub detail:  Option<String>,
	/// The buttons are Allow for this once or the session, and Deny.
	pub scopes:  bool,
	/// The buttons' labels; none for the plain Allow and Deny, or where
	/// nothing can be answered.
	pub options: Vec<String>,
	/// What the buttons give: `opt:N` the Nth, where [`Self::options`] has
	/// labels.
	answers:     Vec<Answer>,
}

impl Glance {
	/// What a Lock Screen shows of `prompt`, which asks `request`.
	#[must_use]
	pub fn of(prompt: &Prompt, request: &Request) -> Self {
		let brief = request.brief();
		let whole = brief.whole
			&& !brief.title.is_empty()
			&& fits(&brief.title, GLANCE_TITLE)
			&& fits(&brief.more, GLANCE_MORE);
		let asks_leave = prompt.kind != AskKind::Question;
		let (text, detail) = if asks_leave && whole {
			(brief.title, Some(brief.more).filter(|more| !more.is_empty()))
		} else {
			(visible(&prompt.text), prompt.detail.as_deref().map(visible))
		};
		let mut glance =
			Self { text, detail, scopes: false, options: Vec::new(), answers: Vec::new() };
		// A plain Allow does not say that it lasts; omp's plans cannot tell.
		let lasts = request.complete && prompt.effect(request, Answer::Once) == Effect::Lasting;
		let may = |answer: Answer| {
			!prompt.events(answer).is_empty() && (whole || !prompt.allows(request, answer))
		};
		match &prompt.action {
			PromptAction::DisplayOnly => {},
			PromptAction::ToolApproval { .. } | PromptAction::PlanReview { .. } if whole && !lasts => {
				glance.scopes = prompt.scopes;
				glance.answers = [Answer::Once, Answer::Session, Answer::Deny]
					.into_iter()
					.filter(|&answer| may(answer))
					.collect();
			},
			PromptAction::ToolApproval { .. } | PromptAction::PlanReview { .. } => glance.deny(may),
			PromptAction::PermissionOverlay { .. }
			| PromptAction::AskOverlay { .. }
			| PromptAction::Questions { .. } => {
				let shown = request.options.len().min(MAX_OPTIONS);
				let picks: Vec<_> = (0..)
					.map(Answer::Option)
					.zip(&request.options[..shown])
					.filter(|&(answer, _)| may(answer))
					.collect();
				let room = GLANCE_LABEL[picks.len().clamp(1, MAX_OPTIONS) - 1];
				let cut = picks.iter().any(|(_, label)| !fits(label, room));
				if asks_leave && cut {
					// Those whose words show; what allows for longer mostly has
					// many.
					let room = GLANCE_LABEL[MAX_OPTIONS - 1];
					glance.offer(picks.into_iter().filter(|(_, label)| fits(label, room)));
				} else if !cut {
					glance.offer(picks.into_iter());
				}
				if asks_leave && glance.answers.is_empty() {
					glance.deny(may);
				}
			},
		}
		glance
	}

	/// Offers `picks`, by their labels.
	fn offer<'a>(&mut self, picks: impl Iterator<Item = (Answer, &'a String)>) {
		(self.answers, self.options) = picks.map(|(answer, label)| (answer, label.clone())).unzip();
	}

	/// Offers only to turn it down, if `may`. A phone draws Allow beside the
	/// plain Deny, so this one is a labelled button.
	fn deny(&mut self, may: impl Fn(Answer) -> bool) {
		if may(Answer::Deny) {
			self.answers = vec![Answer::Deny];
			self.options = vec![GLANCE_DENY.to_owned()];
		}
	}

	/// Whether it has any button.
	#[must_use]
	pub const fn answerable(&self) -> bool {
		!self.answers.is_empty()
	}

	/// The answer a phone that says `said` gives; `None` for one that was not
	/// offered, such as a phone too old to draw the labelled buttons sends.
	#[must_use]
	pub fn answer(&self, said: Answer) -> Option<Answer> {
		match said {
			Answer::Option(at) if !self.options.is_empty() => {
				self.answers.get(usize::from(at)).copied()
			},
			said => self.answers.contains(&said).then_some(said),
		}
	}
}

/// The prompt of [`prompt_all`] with all that it asks.
#[must_use]
pub fn request(screen: &Screen) -> Option<(Prompt, Request)> {
	let live = screen.surfaces().live()?;
	let doc = live.doc();
	let (prompt, node) = read_prompt(screen, "", usize::MAX)?;
	let told = node.prop("request").filter(|told| !told.is_null());
	// omp's own approvals do not say whether they tell all: what they show is
	// all their user goes by in the chat too. A sheet of another chat says so,
	// unless it is of a Tern from before it could.
	let silent = told.is_none()
		&& (!matches!(prompt.action, PromptAction::PermissionOverlay { .. })
			|| screen.surfaces().app() == Some("omp"));
	let said = |key: &str| told?.get(key)?.as_str();
	let (text, detail, whole) = if let (Some(title), Some(text)) = (said("title"), said("text")) {
		let whole = told.and_then(|told| told.get("complete")) == Some(&Value::Bool(true));
		(title.to_owned(), text.to_owned(), whole)
	} else {
		let (text, detail) = shown(doc, node, &prompt);
		(text, detail, prompt.kind == AskKind::Question)
	};
	let mut request = Request {
		id:       String::new(),
		text:     visible(&text),
		detail:   Some(visible(&detail)).filter(|detail| !detail.trim().is_empty()),
		options:  labels(doc, node, &prompt.action)
			.iter()
			.map(|label| visible(label))
			.collect(),
		once:     once(told, &prompt.action),
		lasting:  said("lasting")
			.filter(|name| {
				matches!(prompt.action, PromptAction::PlanReview { .. }) && !name.trim().is_empty()
			})
			.map(visible),
		complete: whole,
		known:    whole || silent,
		gist:     said("gist").map(|gist| visible(&gist.replace('\n', " "))),
		form:     Some(prompt.kind)
			.filter(|kind| *kind == AskKind::Question)
			.and_then(|_| Form::of(live.id(), node, told)),
		refuses:  told
			.and_then(|told| told.get("refuse")?.as_bool())
			.filter(|refuse| *refuse)
			.map(|_| (live.id().to_owned(), node.id().to_owned())),
	};
	let mut left = REQUEST_MAX;
	let texts = std::iter::once(&mut request.text)
		.chain(&mut request.options)
		.chain(&mut request.lasting)
		.chain(&mut request.detail);
	for text in texts {
		if text.len() > left {
			text.truncate(text.floor_char_boundary(left));
			request.complete = false;
			request.known = false;
		}
		left -= text.len();
	}
	// Which question of a sheet shows is no matter of what it asks.
	let sheet = request.form.as_ref().filter(|form| form.names.is_empty());
	let said_there = (&request.text, &request.detail, &request.options, &request.lasting);
	let asked = (sheet.is_none().then_some(said_there), sheet.map(|form| &form.questions));
	let deny = sheet.is_none().then(|| prompt.events(Answer::Deny));
	let own = json!([deny, (node.id(), said("id"), asked)]).to_string();
	request.id = format!("{:016x}", stable_hash(own.as_bytes()));
	Some((prompt, request))
}

/// The sheet a program's chat asks something in, to draw it elsewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asking {
	/// The surface it is in.
	pub surface: SurfaceId,
	/// Its node: the dialog docked over the composer, or what asks where
	/// there is none (a tool in the transcript).
	pub node:    String,
	/// The node that asks and when it came: another request has another,
	/// while the steps of one share it.
	sheet:       (String, EpochId),
	/// [`Request::known`].
	pub known:   bool,
}

/// Where the program of `screen` asks what [`request`] tells.
#[must_use]
pub fn asking(screen: &Screen) -> Option<Asking> {
	let (_, asked) = request(screen)?;
	let live = screen.surfaces().live()?;
	let doc = live.doc();
	let (_, node) = read_prompt(screen, "", usize::MAX)?;
	let above = |node: &Node| node.parent().and_then(|id| doc.get(id));
	let dialog = std::iter::successors(Some(node), |node| above(node))
		.find(|node| role(node) == "omp.dock.dialog");
	Some(Asking {
		surface: live.key(),
		node:    dialog.unwrap_or(node).id().to_owned(),
		sheet:   (node.id().to_owned(), doc.birth_epoch(node)),
		known:   asked.known,
	})
}

impl Asking {
	/// Whether `other` is the same request, however far its sheet got.
	#[must_use]
	pub fn is(&self, other: &Self) -> bool {
		self.surface == other.surface && self.sheet == other.sheet
	}
}

/// What the asking `node` itself shows of `prompt`: its question, and what
/// stands with it.
fn shown(doc: &Document, node: &Node, prompt: &Prompt) -> (String, String) {
	if node.kind() == Kind::Questions {
		let field = |key: &str| {
			step(node)
				.and_then(|item| item.get(key)?.as_str())
				.unwrap_or_default()
				.to_owned()
		};
		return (field("prompt"), field("description"));
	}
	let mut detail = Vec::new();
	let text = if matches!(prompt.action, PromptAction::ToolApproval { .. }) {
		let words = ["title", "target"].map(|key| node.prop(key).and_then(Value::as_str));
		let words = words.into_iter().flatten().collect::<Vec<_>>().join(" ");
		if words.is_empty() {
			node_text(doc, node)
		} else {
			let meta = node.prop("meta").and_then(Value::as_array);
			let meta = meta.into_iter().flatten().filter_map(Value::as_str);
			detail.extend(meta.map(str::to_owned));
			detail.extend(doc.children(node).map(|child| node_text(doc, child)));
			words
		}
	} else {
		beside(doc, node, &mut detail);
		find_node(doc, node, &|n| role(n) == "omp.ask.question").map_or_default(|n| node_text(doc, n))
	};
	if let PromptAction::AskOverlay { option_ids, .. } = &prompt.action {
		for option in option_ids.iter().filter_map(|id| doc.get(id)) {
			let more = option.prop("detail");
			if let Some(more) = more.and_then(|d| d.as_str().or_else(|| d.get("t")?.as_str())) {
				detail.push(format!("{}: {more}", node_text(doc, option)));
			}
		}
	}
	detail.retain(|part| !part.is_empty());
	(
		if text.is_empty() {
			prompt.text.clone()
		} else {
			text
		},
		detail.join("\n"),
	)
}

/// Adds to `out` what `node` of a sheet says apart from its question, its
/// buttons and the options they choose from.
fn beside(doc: &Document, node: &Node, out: &mut Vec<String>) {
	let own = |n: &Node| {
		matches!(role(n), "omp.ask.question" | "omp.actions")
			|| role(n) == "omp.ask.options" && doc.children(n).all(|c| role(c) == "omp.ask.option")
	};
	for child in doc.children(node).filter(|child| !own(child)) {
		if find_node(doc, child, &own).is_some() {
			beside(doc, child, out);
		} else {
			out.push(node_text(doc, child));
		}
	}
}

/// The whole labels of the options `action` picks from, in their order.
fn labels(doc: &Document, node: &Node, action: &PromptAction) -> Vec<String> {
	match action {
		PromptAction::PermissionOverlay { option_ids, .. }
		| PromptAction::AskOverlay { option_ids, .. } => option_ids
			.iter()
			.map(|id| doc.get(id).map_or_default(|option| node_text(doc, option)))
			.collect(),
		PromptAction::Questions { choice_values, .. } => {
			let choices = step(node)
				.and_then(|item| item.get("choices")?.as_array())
				.map_or(&[][..], Vec::as_slice);
			let label = |value: &String| {
				let choice = choices
					.iter()
					.find(|c| c.get("value").and_then(Value::as_str) == Some(value));
				let label = choice.and_then(|c| c.get("label")?.as_str());
				label.unwrap_or(value).to_owned()
			};
			choice_values.iter().map(label).collect()
		},
		_ => Vec::new(),
	}
}

/// Which of the options of `action` allow just this once, as the sheet's
/// `request` prop `told` names its buttons ([`Request::once`]).
fn once(told: Option<&Value>, action: &PromptAction) -> Vec<bool> {
	let named = told.and_then(|told| told.get("once")?.as_array());
	let named = named.map_or(&[][..], Vec::as_slice);
	let option_ids = match action {
		PromptAction::PermissionOverlay { option_ids, .. } => option_ids,
		PromptAction::PlanReview { .. } => return vec![!named.is_empty()],
		_ => return Vec::new(),
	};
	let is_named = |id: &String| {
		let key = id.rsplit('.').next();
		named.iter().any(|name| name.as_str() == key)
	};
	option_ids.iter().map(is_named).collect()
}

/// `text` with every character that shows as nothing, or changes how those
/// around it show, spelled out as `⟨U+202E⟩`. Line breaks and tabs stay.
fn visible(text: &str) -> String {
	let hidden = |c: char| {
		(c.is_control() && !matches!(c, '\n' | '\t'))
			|| matches!(c,
				'\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
				| '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
				| '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
				| '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1d173}'..='\u{1d17a}'
				| '\u{e0000}'..='\u{e0fff}')
	};
	let mut out = String::with_capacity(text.len());
	for c in text.chars() {
		if hidden(c) {
			let _ = write!(out, "⟨U+{:04X}⟩", u32::from(c));
		} else {
			out.push(c);
		}
	}
	out
}

/// [`prompt`] offering at most `cap` options, with the node that asks.
fn read_prompt<'s>(
	screen: &'s Screen,
	fallback_msg: &str,
	cap: usize,
) -> Option<(Prompt, &'s Node)> {
	// A sign-in is done on the screen that asks for it; its sheet, laid out as
	// a question's, is none to answer from elsewhere.
	let blocker = screen.status().current().and_then(|record| record.blocker);
	if blocker == Some(Blocker::Auth) {
		return None;
	}
	let surface = screen.surfaces().live()?;
	let doc = surface.doc();
	let sf = surface.id();

	// 1. Classic tool approval (`status: "ask"`).
	if let Some(p) = find_tool_approval(doc, sf, fallback_msg) {
		return Some(p);
	}
	// 2. Asking sheets: the modal overlays in `layer`, then the questions
	// docked over the composer in `dock` (the whole doc without regions).
	let regions: Vec<&Node> = ["layer", "dock"]
		.into_iter()
		.filter_map(|id| doc.get(id))
		.collect();
	let scopes = if regions.is_empty() {
		vec![doc.root()]
	} else {
		regions
	};
	for scope in scopes {
		if let Some(p) = find_overlay_prompt(doc, scope, sf, fallback_msg, cap) {
			return Some(p);
		}
	}
	// 3. Inline `Kind::Questions` questionnaire anywhere in the live surface.
	find_questions_prompt(doc, doc.root(), sf, cap)
}

fn find_tool_approval<'d>(
	doc: &'d Document,
	sf: &str,
	fallback_msg: &str,
) -> Option<(Prompt, &'d Node)> {
	let mut stack = vec![doc.root()];
	while let Some(node) = stack.pop() {
		if node.prop("status").and_then(Value::as_str) == Some("ask") {
			let scopes = node.prop("confirm").and_then(Value::as_str) == Some("scopes");
			let props = node.props();
			let title = props.get("title").and_then(Value::as_str).unwrap_or("");
			let target = props.get("target").and_then(Value::as_str).unwrap_or("");
			let raw = if !fallback_msg.is_empty() {
				fallback_msg.to_owned()
			} else if !title.is_empty() && !target.is_empty() {
				format!("{title} {target}?")
			} else if !title.is_empty() {
				format!("{title}?")
			} else {
				node_text(doc, node)
			};
			let text = summarize_question(&raw, 96);
			let detail = props
				.get("meta")
				.and_then(Value::as_array)
				.and_then(|meta| {
					meta.iter().find_map(|m| {
						let s = m.as_str()?;
						edit_stat(s).map(|(a, r)| format!("+{a} −{r}"))
					})
				});
			let short = short_question(AskKind::Permission.as_str(), &text);
			let action = PromptAction::ToolApproval {
				surface: sf.to_owned(),
				node: node.id().to_owned(),
				scopes,
			};
			let kind = AskKind::Permission;
			let options = Vec::new();
			return Some((Prompt { kind, text, short, detail, options, scopes, action }, node));
		}
		stack.extend(doc.children(node));
	}
	None
}

fn find_overlay_prompt<'d>(
	doc: &'d Document,
	scope: &'d Node,
	sf: &str,
	fallback_msg: &str,
	cap: usize,
) -> Option<(Prompt, &'d Node)> {
	// Permission overlay (`omp.overlay.permission`).
	if let Some(overlay) = find_node(doc, scope, &|n| role(n).starts_with("omp.overlay.permission"))
	{
		// The sheet may head a command it shows under it with a plain question.
		let raw_q = told_title(overlay)
			.or_else(|| {
				find_node(doc, overlay, &|n| role(n) == "omp.ask.question").map(|n| node_text(doc, n))
			})
			.filter(|s| !s.is_empty())
			.unwrap_or_else(|| fallback_msg.to_owned());
		let text = summarize_question(&raw_q, 96);
		let short = short_question(AskKind::Permission.as_str(), &text);
		// Trailing first: the default answer leads, the rarest drop past the cap.
		let buttons: Vec<&Node> = action_buttons(doc, overlay).collect();
		let mut labels = Vec::new();
		let mut option_ids = Vec::new();
		for button in buttons.iter().rev().take(cap) {
			let label = summarize_question(&node_text(doc, button), 28);
			if !label.is_empty() {
				labels.push(label);
				option_ids.push(button.id().to_owned());
			}
		}
		let allow_btn_id = buttons
			.iter()
			.find(|b| b.props().get("tone").and_then(Value::as_str) == Some("accent"))
			.map(|b| b.id().to_owned());
		let deny_btn_id = find_action_button(doc, overlay, &["deny"]);
		let action = if option_ids.is_empty() {
			PromptAction::DisplayOnly
		} else {
			PromptAction::PermissionOverlay {
				surface: sf.to_owned(),
				option_ids,
				allow_btn_id,
				deny_btn_id,
			}
		};
		let prompt = Prompt {
			kind: AskKind::Permission,
			text,
			short,
			detail: None,
			options: labels,
			scopes: false,
			action,
		};
		return Some((prompt, overlay));
	}

	// Ask overlay (`omp.overlay.ask`).
	if let Some(overlay) = find_node(doc, scope, &|n| role(n).starts_with("omp.overlay.ask")) {
		let raw_q = find_node(doc, overlay, &|n| role(n) == "omp.ask.question")
			.map(|n| node_text(doc, n))
			.filter(|s| !s.is_empty())
			.unwrap_or_else(|| fallback_msg.to_owned());
		let text = summarize_question(&raw_q, 96);
		let short = short_question(AskKind::Question.as_str(), &text);
		// Only expose direct single-tap buttons when the sheet is a single radio
		// option list (no typed inputs, no multi-select checkboxes, only 1 list).
		let has_input = find_node(doc, overlay, &|n| role(n) == "omp.ask.input").is_some();
		let has_check = find_node(doc, overlay, &|n| role(n) == "omp.ask.check").is_some();
		let list_count = count_nodes(doc, overlay, &|n| role(n) == "omp.ask.options");
		let submit_btn_id = find_action_button(doc, overlay, &["submit", "choose", "confirm"]);
		let cancel_btn_id = find_action_button(doc, overlay, &["cancel", "decline", "skip"]);
		let (list_id, labels, item_ids, first_detail) = if !has_input && !has_check && list_count == 1
		{
			extract_option_list(doc, overlay, cap)
		} else {
			(None, Vec::new(), Vec::new(), None)
		};
		let action = match (list_id, submit_btn_id) {
			(Some(list_id), Some(submit_btn_id)) if !item_ids.is_empty() => PromptAction::AskOverlay {
				surface: sf.to_owned(),
				list_id,
				option_ids: item_ids,
				submit_btn_id,
				cancel_btn_id,
			},
			_ => PromptAction::DisplayOnly,
		};
		let prompt = Prompt {
			kind: AskKind::Question,
			text,
			short,
			detail: first_detail,
			options: labels,
			scopes: false,
			action,
		};
		return Some((prompt, overlay));
	}

	// Plan review overlay (`omp.overlay.planReview`).
	if let Some(overlay) = find_node(doc, scope, &|n| role(n).starts_with("omp.overlay.planReview"))
	{
		let raw = find_node(doc, overlay, &|n| role(n) == "omp.ask.question")
			.map(|n| node_text(doc, n))
			.or_else(|| told_title(overlay))
			.filter(|s| !s.is_empty())
			.or_else(|| (!fallback_msg.is_empty()).then(|| fallback_msg.to_owned()))
			.unwrap_or_else(|| String::from("Approve plan?"));
		let text = summarize_question(&raw, 96);
		let approve_btn_id = find_plan_button(doc, overlay, &["approve", "submit", "accept"]);
		let deny_btn_id = find_plan_button(doc, overlay, &["deny", "reject", "cancel"]);
		let action = if approve_btn_id.is_some() || deny_btn_id.is_some() {
			PromptAction::PlanReview { surface: sf.to_owned(), approve_btn_id, deny_btn_id }
		} else {
			PromptAction::DisplayOnly
		};
		let prompt = Prompt {
			kind: AskKind::Plan,
			text,
			short: String::from("Plan?"),
			detail: None,
			options: Vec::new(),
			scopes: false,
			action,
		};
		return Some((prompt, overlay));
	}

	None
}

/// The item a `Kind::Questions` node shows.
fn step(node: &Node) -> Option<&Value> {
	let items = node.prop("items")?.as_array()?;
	let step = node.prop("step").and_then(Value::as_u64);
	let step = step.and_then(|s| usize::try_from(s).ok()).unwrap_or(0);
	items.get(step.min(items.len().checked_sub(1)?))
}

fn find_questions_prompt<'d>(
	doc: &'d Document,
	scope: &'d Node,
	sf: &str,
	cap: usize,
) -> Option<(Prompt, &'d Node)> {
	let node = find_node(doc, scope, &|n| n.kind() == Kind::Questions)?;
	let props = node.props();
	let items = props.get("items")?.as_array()?;
	if items.is_empty() {
		return None;
	}
	let step = props
		.get("step")
		.and_then(Value::as_u64)
		.and_then(|s| usize::try_from(s).ok())
		.unwrap_or(0)
		.min(items.len() - 1);
	let item = &items[step];
	let item_id = item.get("id").and_then(Value::as_str)?.to_owned();
	let prompt_raw = item.get("prompt").and_then(Value::as_str).unwrap_or("");
	let text = summarize_question(prompt_raw, 96);
	let short = short_question(AskKind::Question.as_str(), &text);
	let detail = item
		.get("description")
		.and_then(Value::as_str)
		.map(|d| summarize_question(d, 72))
		.filter(|d| !d.is_empty());
	let multi = item.get("multi").and_then(Value::as_bool).unwrap_or(false);
	let mut labels = Vec::new();
	let mut values = Vec::new();
	if !multi && let Some(choices) = item.get("choices").and_then(Value::as_array) {
		for c in choices.iter().take(cap) {
			if let (Some(val), Some(lbl)) =
				(c.get("value").and_then(Value::as_str), c.get("label").and_then(Value::as_str))
			{
				labels.push(summarize_question(lbl, 28));
				values.push(val.to_owned());
			}
		}
	}
	let answers = props
		.get("answers")
		.and_then(Value::as_object)
		.cloned()
		.unwrap_or_default();
	let action = if !values.is_empty() {
		PromptAction::Questions {
			surface: sf.to_owned(),
			node_id: node.id().to_owned(),
			item_id,
			choice_values: values,
			answers,
			is_last: step + 1 >= items.len(),
		}
	} else {
		PromptAction::DisplayOnly
	};
	let prompt = Prompt {
		kind: AskKind::Question,
		text,
		short,
		detail,
		options: labels,
		scopes: false,
		action,
	};
	Some((prompt, node))
}

/// An ask sheet's radio list: its id, then up to `cap` option labels and row
/// ids (the free-text row left out), and the first detail.
fn extract_option_list(
	doc: &Document,
	overlay: &Node,
	cap: usize,
) -> (Option<String>, Vec<String>, Vec<String>, Option<String>) {
	let Some(list) = find_node(doc, overlay, &|n| role(n) == "omp.ask.options") else {
		return (None, Vec::new(), Vec::new(), None);
	};
	let mut labels = Vec::new();
	let mut ids = Vec::new();
	let mut detail: Option<String> = None;
	for child in doc.children(list) {
		if role(child) != "omp.ask.option" {
			continue;
		}
		let lbl = summarize_question(&node_text(doc, child), 28);
		if lbl.is_empty() {
			continue;
		}
		if detail.is_none()
			&& let Some(d) = child.props().get("detail").and_then(|v| {
				v.as_str()
					.map(str::to_owned)
					.or_else(|| v.get("t").and_then(Value::as_str).map(str::to_owned))
			}) {
			let d = summarize_question(&d, 64);
			if !d.is_empty() {
				detail = Some(d);
			}
		}
		labels.push(lbl);
		ids.push(child.id().to_owned());
		if labels.len() >= cap {
			break;
		}
	}
	(Some(list.id().to_owned()), labels, ids, detail)
}

/// The buttons (`omp.btn`) of `overlay`'s action row, left to right.
fn action_buttons<'a>(doc: &'a Document, overlay: &'a Node) -> impl Iterator<Item = &'a Node> {
	find_node(doc, overlay, &|n| role(n) == "omp.actions")
		.into_iter()
		.flat_map(|actions| doc.children(actions))
		.filter(|b| role(b) == "omp.btn")
}

/// The first of `overlay`'s action buttons keyed one of `keys`.
fn find_action_button(doc: &Document, overlay: &Node, keys: &[&str]) -> Option<String> {
	action_buttons(doc, overlay)
		.find(|b| {
			let suffix = b.id().rsplit('.').next().unwrap_or(b.id());
			keys.iter().any(|k| suffix.eq_ignore_ascii_case(k))
		})
		.map(|b| b.id().to_owned())
}

/// The title a sheet's `request` prop gives what it asks for.
fn told_title(overlay: &Node) -> Option<String> {
	Some(overlay.prop("request")?.get("title")?.as_str()?.to_owned())
}

/// The first button of plan sheet `overlay` keyed one of `keys`: in its action
/// row, or in the dock under the plan, where Approve is one of a group.
fn find_plan_button(doc: &Document, overlay: &Node, keys: &[&str]) -> Option<String> {
	find_node(doc, overlay, &|n| {
		let key = n.id().rsplit('.').next().unwrap_or_else(|| n.id());
		(role(n) == "omp.btn" || n.kind() == Kind::Button)
			&& keys.iter().any(|k| key.eq_ignore_ascii_case(k))
	})
	.map(|n| n.id().to_owned())
}

fn count_nodes(doc: &Document, node: &Node, test: &impl Fn(&Node) -> bool) -> usize {
	let own = usize::from(test(node));
	own + doc
		.children(node)
		.map(|c| count_nodes(doc, c, test))
		.sum::<usize>()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_status_maps_to_one_state_and_only_calling_states_alert() {
		let cases = [
			(None, AttentionState::Idle, None),
			(Some(State::Idle), AttentionState::Idle, None),
			(Some(State::Working), AttentionState::Working, None),
			(Some(State::Blocked), AttentionState::Waiting, Some(Alert::Waiting)),
			(Some(State::Done), AttentionState::Finished, Some(Alert::Finished)),
			(Some(State::Error), AttentionState::Failed, Some(Alert::Failed)),
		];
		for (status, state, alert) in cases {
			assert_eq!(AttentionState::of(status), state, "{status:?}");
			assert_eq!(state.alert(), alert, "{state:?}");
		}
	}

	#[test]
	fn a_notice_waits_only_while_its_program_reports_no_status() {
		let mut screen = Screen::new(20, 4);
		assert_eq!(AttentionState::of_notice(&screen), Some(AttentionState::Waiting));
		screen.feed(b"\x1b]7501;state=working\x1b\\");
		assert_eq!(AttentionState::of_notice(&screen), None);
	}

	/// The notification the OSC `bytes` asks a terminal for.
	fn noticed(bytes: &[u8]) -> Notification {
		let mut screen = Screen::new(20, 4);
		screen.feed(bytes);
		screen
			.take_events()
			.into_iter()
			.find_map(|event| match event {
				stencil_term::Event::Notification(notification) => Some(notification),
				_ => None,
			})
			.expect("a notification")
	}

	#[test]
	fn a_notice_reads_as_its_title_alone_or_over_its_body() {
		let (text, sub) = notice_text(noticed(b"\x1b]9;Build done\x07"));
		assert_eq!((text.as_str(), sub.as_str()), ("Build done", ""));
		assert_eq!(notice_line(&text, &sub), "Build done");
		let (text, sub) = notice_text(noticed(b"\x1b]777;notify;omp;Allow edit?\x07"));
		assert_eq!((text.as_str(), sub.as_str()), ("omp", "Allow edit?"));
		assert_eq!(notice_line(&text, &sub), "omp: Allow edit?");
	}

	#[test]
	fn an_answer_is_its_buttons_action_and_nothing_else_answers() {
		for answer in [
			Answer::Once,
			Answer::Session,
			Answer::Deny,
			Answer::Option(0),
			Answer::Option(1),
			Answer::Option(2),
			Answer::Option(3),
		] {
			assert_eq!(Answer::of(answer.as_str()), Some(answer));
		}
		for other in ["open", "allow", "Deny", "allow-always", "opt:4", "opt:", ""] {
			assert_eq!(Answer::of(other), None, "{other}");
		}
	}

	#[test]
	fn an_answer_sends_what_the_approvals_own_buttons_send() {
		let make = |scopes| Prompt {
			kind: AskKind::Permission,
			text: String::from("Allow?"),
			short: String::from("Allow?"),
			detail: None,
			options: Vec::new(),
			scopes,
			action: PromptAction::ToolApproval {
				surface: String::from("s:1"),
				node: String::from("n"),
				scopes,
			},
		};
		let scoped = make(true);
		let said = |act: &str, value: Option<&str>| {
			let mut ev = json!({ "ev": "action", "sf": "s:1", "id": "n", "act": act });
			if let Some(value) = value {
				ev["value"] = json!(value);
			}
			vec![ev]
		};
		assert_eq!(scoped.events(Answer::Once), said("allow", Some("once")));
		assert_eq!(scoped.events(Answer::Session), said("allow", Some("session")));
		assert_eq!(scoped.events(Answer::Deny), said("deny", None));
		assert!(scoped.events(Answer::Option(0)).is_empty());
		// One that offers no scopes takes no scope: either allow is its one.
		let plain = make(false);
		assert_eq!(plain.events(Answer::Once), said("allow", None));
		assert_eq!(plain.events(Answer::Session), said("allow", None));
		assert_eq!(plain.events(Answer::Deny), said("deny", None));
	}

	#[test]
	fn extracts_single_choice_ask_overlay_and_builds_select_plus_submit_events() {
		let mut screen = Screen::with_config(80, 24, stencil_term::Config {
			surfaces: true,
			..stencil_term::Config::default()
		});
		let send = |screen: &mut Screen, verb: &str, body: Value| {
			screen.feed(format!("\x1b_tsp;{verb};{body}\x1b\\").as_bytes());
		};
		send(&mut screen, "o", json!({"id": "s1", "mode": "inline", "role": "omp.session"}));
		send(
			&mut screen,
			"f",
			json!({
				"sf": "s1",
				"s": 1,
				"ops": [[
					"add", "layer", "s1", null,
					{"id": "layer", "k": "col", "c": [
						{"id": "ask", "k": "overlay", "p": {"role": "omp.overlay.ask"}, "c": [
							{"id": "ask.q", "k": "md", "p": {"role": "omp.ask.question", "md": "**Which database** should sessions use?"}},
							{"id": "ask.opts", "k": "list", "p": {"role": "omp.ask.options"}, "c": [
								{"id": "ask.opts.0", "k": "item", "p": {"role": "omp.ask.option", "spans": [{"t": "SQLite"}], "detail": {"t": "One file, no new service"}}},
								{"id": "ask.opts.1", "k": "item", "p": {"role": "omp.ask.option", "spans": [{"t": "Postgres"}]}}
							]},
							{"id": "ask.actions", "k": "row", "p": {"role": "omp.actions"}, "c": [
								{"id": "ask.actions.cancel", "k": "row", "p": {"role": "omp.btn"}},
								{"id": "ask.actions.submit", "k": "row", "p": {"role": "omp.btn"}}
							]}
						]}
					]}
				]]
			}),
		);
		let p = prompt(&screen, "").expect("ask prompt");
		assert_eq!(p.kind, AskKind::Question);
		assert_eq!(p.text, "Which database should sessions use?");
		assert_eq!(p.short, "Which DB?");
		assert_eq!(p.detail.as_deref(), Some("One file, no new service"));
		assert_eq!(p.options, ["SQLite", "Postgres"]);
		assert!(p.answerable());
		assert_eq!(p.events(Answer::Option(1)), vec![
			json!({"ev": "select", "sf": "s1", "id": "ask.opts", "item": "ask.opts.1",
				"elsewhere": true}),
			json!({"ev": "action", "sf": "s1", "id": "ask.actions.submit", "act": "click",
				"elsewhere": true}),
		]);
	}

	#[test]
	fn a_permission_sheet_docked_over_the_composer_answers_with_its_buttons_the_default_first() {
		let mut screen = Screen::with_config(80, 24, stencil_term::Config {
			surfaces: true,
			..stencil_term::Config::default()
		});
		let send = |screen: &mut Screen, verb: &str, body: Value| {
			screen.feed(format!("\x1b_tsp;{verb};{body}\x1b\\").as_bytes());
		};
		let button = |key: &str, label: &str, tone: Option<&str>| {
			let id = format!("perm.actions.{key}");
			json!({"id": id, "k": "row", "p": {"role": "omp.btn", "tone": tone}, "c": [
				{"id": format!("{id}.label"), "k": "text", "p": {"text": label}}
			]})
		};
		send(&mut screen, "o", json!({"id": "s1", "mode": "inline", "role": "omp.session"}));
		send(
			&mut screen,
			"f",
			json!({
				"sf": "s1",
				"s": 1,
				"ops": [[
					"add", "dock", "s1", null,
					{"id": "dock", "k": "col", "c": [
						{"id": "dock.composer", "k": "col", "c": [
							{"id": "dock.composer.dialog", "k": "col", "p": {"role": "omp.dock.dialog"}, "c": [
								{"id": "perm", "k": "col", "p": {"role": "omp.overlay.permission"}, "c": [
									{"id": "perm.q", "k": "md", "p": {"role": "omp.ask.question", "md": "Run `ls`"}},
									{"id": "perm.actions", "k": "row", "p": {"role": "omp.actions"}, "c": [
										button("1", "Never", None),
										button("deny", "Deny", None),
										button("2", "Always allow", None),
										button("0", "Allow", Some("accent")),
									]}
								]}
							]},
							{"id": "dock.composer.editor", "k": "col", "p": {"role": "omp.editor", "folded": true}}
						]}
					]}
				]]
			}),
		);
		let p = prompt(&screen, "").expect("permission prompt");
		assert_eq!(p.kind, AskKind::Permission);
		assert_eq!(
			p.options,
			["Allow", "Always allow", "Deny"],
			"trailing first, Never past the cap"
		);
		let click = |id: &str| {
			vec![json!({"ev": "action", "sf": "s1", "id": id, "act": "click", "elsewhere": true})]
		};
		assert_eq!(p.events(Answer::Option(0)), click("perm.actions.0"));
		assert_eq!(p.events(Answer::Option(2)), click("perm.actions.deny"));
		assert!(p.events(Answer::Option(3)).is_empty());
		assert_eq!(p.events(Answer::Once), click("perm.actions.0"));
		assert_eq!(p.events(Answer::Session), click("perm.actions.0"));
		assert_eq!(p.events(Answer::Deny), click("perm.actions.deny"));
	}

	/// A screen whose chat shows `node` in its dock.
	fn asking(node: Value) -> Screen {
		let mut screen = Screen::with_config(80, 24, stencil_term::Config {
			surfaces: true,
			..stencil_term::Config::default()
		});
		let open = json!({"id": "s1", "mode": "inline", "role": "omp.session"});
		let dock = json!({"id": "dock", "k": "col", "c": [node]});
		let frame = json!({"sf": "s1", "s": 1, "ops": [["add", "dock", "s1", null, dock]]});
		screen.feed(format!("\x1b_tsp;o;{open}\x1b\\\x1b_tsp;f;{frame}\x1b\\").as_bytes());
		screen
	}

	#[test]
	fn a_plan_sheet_of_the_agent_chat_is_a_plan_answered_with_its_buttons() {
		let button = |id: &str| json!({"id": id, "k": "button", "p": {"text": "B"}});
		let sheet = |main: &str| {
			let told = json!({"id": "1", "title": "Ship it", "text": "Build.", "complete": true});
			asking(json!({"id": "p", "k": "overlay",
				"p": {"role": "omp.overlay.planReview", "request": told}, "c": [
				{"id": "p.dock", "k": "row", "p": {"role": "omp.plan.dock"}, "c": [
					{"id": "p.dock.decide", "k": "buttons", "p": {}, "c": [button(main)]},
					button("p.dock.deny")
				]}
			]}))
		};
		let p = prompt(&sheet("p.dock.decide.approve"), "Allow?").expect("a prompt");
		assert_eq!((p.kind, p.text.as_str()), (AskKind::Plan, "Ship it"));
		assert_eq!(p.events(Answer::Once)[0]["id"], "p.dock.decide.approve");
		assert_eq!(p.events(Answer::Deny)[0]["id"], "p.dock.deny");
		// Only an option that allows once makes approving it just that.
		for (once, effect) in [(json!(["0"]), Effect::Once), (json!([]), Effect::Lasting)] {
			let mut screen = sheet("p.dock.decide.approve");
			let told = json!({"id": "1", "title": "Ship it", "text": "Build.", "complete": true, "once": once});
			let set = json!({"sf": "s1", "s": 2, "ops": [["set", "p", {"request": told}]]});
			screen.feed(format!("\x1b_tsp;f;{set}\x1b\\").as_bytes());
			let (p, request) = request(&screen).expect("a request");
			assert_eq!(p.effect(&request, Answer::Once), effect);
			assert_eq!(p.effect(&request, Answer::Deny), Effect::Deny);
		}
		// One that lasts goes by its agent's name, and by no plain Allow on a
		// Lock Screen; one that does not, and omp's own, by the plain one.
		let named = |told: Value| {
			let screen = asking(json!({"id": "p", "k": "overlay",
				"p": {"role": "omp.overlay.planReview", "request": told}, "c": [
				{"id": "p.q", "k": "md", "p": {"role": "omp.ask.question", "md": "Ship it"}},
				{"id": "p.actions", "k": "row", "p": {"role": "omp.actions"},
					"c": [button("p.actions.deny"), button("p.actions.approve")]}
			]}));
			(request(&screen).expect("a request").1, glance(&screen))
		};
		let told = json!({"id": "1", "title": "Ship it", "text": "Build.", "complete": true});
		let mut lasting = told.clone();
		lasting["once"] = json!([]);
		lasting["lasting"] = json!("Yes, allow \u{202e}all");
		let (request, glance) = named(lasting);
		assert_eq!(request.lasting.as_deref(), Some("Yes, allow ⟨U+202E⟩all"));
		assert_eq!((glance.text.as_str(), glance.detail.as_deref()), ("Ship it", Some("Build.")));
		assert_eq!(glance.options, ["Deny"]);
		assert_eq!(glance.answer(Answer::Option(0)), Some(Answer::Deny));
		for answer in ALLOWS {
			assert_eq!(glance.answer(answer), None);
		}
		let mut once = told;
		once["once"] = json!(["0"]);
		for told in [once, Value::Null] {
			let (request, glance) = named(told);
			assert_eq!((request.lasting, glance.options.len()), (None, 0));
			assert_eq!(glance.answer(Answer::Once), Some(Answer::Once));
		}
		// With comments on it Enter refines: nothing approves it from outside.
		let p = prompt(&sheet("p.dock.decide.refine"), "Allow?").expect("a prompt");
		assert!(p.events(Answer::Once).is_empty());
	}

	#[test]
	fn a_plan_put_aside_is_decided_from_outside_as_the_whole_sheet_is() {
		let told = json!({"id": "1", "title": "Ship it", "text": "Build.", "complete": true});
		let button = |id: &str| json!({"id": id, "k": "row", "p": {"role": "omp.btn"}});
		let screen = asking(json!({"id": "p", "k": "col",
			"p": {"role": "omp.overlay.planReview.parked", "request": told}, "c": [
			{"id": "p.actions", "k": "row", "p": {"role": "omp.actions"},
				"c": [button("p.actions.deny"), button("p.actions.show")]},
			{"id": "p.approve", "k": "button", "p": {"text": "Approve", "hidden": true}}
		]}));
		let (p, request) = request(&screen).expect("a request");
		assert_eq!((request.detail.as_deref(), request.complete), (Some("Build."), true));
		assert_eq!(p.events(Answer::Once)[0]["id"], "p.approve");
		assert_eq!(p.events(Answer::Deny)[0]["id"], "p.actions.deny");
	}

	#[test]
	fn a_sign_in_sheet_is_no_question_once_its_program_says_so() {
		let mut screen = asking(
			json!({"id": "auth", "k": "col", "p": {"role": "omp.overlay.ask"}, "c": [
			{"id": "q", "k": "md", "p": {"role": "omp.ask.question", "md": "Sign in to Claude Code"}}]}),
		);
		assert_eq!(prompt(&screen, "").map(|p| p.kind), Some(AskKind::Question));
		screen.feed(b"\x1b]7501;state=blocked:kind=auth:app=claude\x1b\\");
		assert_eq!(prompt(&screen, ""), None);
		screen.feed(b"\x1b]7501;state=blocked:kind=question:app=claude\x1b\\");
		assert!(prompt(&screen, "").is_some());
	}

	#[test]
	fn a_question_is_read_whole_where_a_notification_shortens_it() {
		let question = format!("Which one? {}", "It matters for the plan. ".repeat(20));
		let label = "The first one, which keeps every session where it is";
		let option = |id: &str, label: &str, detail: Option<&str>| {
			let detail = detail.map(|d| json!({"t": d}));
			json!({"id": id, "k": "item", "p": {
				"role": "omp.ask.option", "spans": [{"t": label}], "detail": detail}})
		};
		let sheet = |question: &str| {
			asking(json!({"id": "ask", "k": "col", "p": {"role": "omp.overlay.ask"}, "c": [
				{"id": "body", "k": "col", "c": [
					{"id": "q", "k": "md", "p": {"role": "omp.ask.question", "md": question}},
					{"id": "f0", "k": "col", "c": [
						{"id": "f0.label", "k": "text", "p": {"text": "Storage"}},
						{"id": "f0.options", "k": "list", "p": {"role": "omp.ask.options"}, "c": [
							option("f0.options.0", label, Some("Nothing moves")),
							option("f0.options.1", "Other", None)
						]}
					]}
				]},
				{"id": "actions", "k": "row", "p": {"role": "omp.actions"}, "c": [
					{"id": "actions.submit", "k": "row", "p": {"role": "omp.btn"}}
				]}
			]}))
		};
		let screen = sheet(&question);
		let (prompt, asked) = request(&screen).expect("a question");
		assert_eq!(asked.text, question.trim());
		assert_eq!(asked.detail.as_deref(), Some(&*format!("Storage\n{label}: Nothing moves")));
		assert_eq!(asked.options, [label, "Other"]);
		assert!(asked.complete);
		assert!(prompt.text.len() < 100 && prompt.options[0].len() < 32, "a notification's stay");
		// The same one again is itself, and another is not.
		assert_eq!(request(&sheet(&question)).unwrap().1.id, asked.id);
		assert_ne!(request(&sheet("Which two?")).unwrap().1.id, asked.id);
		// More than is read: it can only be declined.
		assert!(!request(&sheet(&"long ".repeat(20_000))).unwrap().1.complete);
	}

	#[test]
	fn a_permission_is_complete_only_where_its_program_says_so() {
		let sheet = |told: Value| {
			let button = |key: &str| {
				json!({"id": format!("p.actions.{key}"), "k": "row", "p": {"role": "omp.btn"},
					"c": [{"id": format!("p.{key}.label"), "k": "text", "p": {"text": key}}]})
			};
			let screen = asking(json!({"id": "p", "k": "col",
				"p": {"role": "omp.overlay.permission", "request": told}, "c": [
				{"id": "p.q", "k": "md", "p": {"role": "omp.ask.question", "md": "`make …`"}},
				{"id": "p.detail", "k": "code", "p": {"text": "make all"}},
				{"id": "p.actions", "k": "row", "p": {"role": "omp.actions"},
					"c": [button("deny"), button("0")]}
			]}));
			request(&screen).expect("a permission").1
		};
		let whole = sheet(json!({"id": "1", "title": "Run", "text": "make\tall", "complete": true}));
		assert_eq!((whole.text.as_str(), whole.detail.as_deref()), ("Run", Some("make\tall")));
		assert!(whole.complete);
		// An older chat shows as much, but cannot say that it is all.
		let shown = sheet(Value::Null);
		assert_eq!((shown.text.as_str(), shown.detail.as_deref()), ("`make …`", Some("make all")));
		assert!(!shown.complete && !shown.known);
		for other in [json!("true"), json!(1), Value::Null] {
			let told = json!({"id": "1", "title": "Run", "text": "make", "complete": other});
			assert!(!sheet(told).complete);
		}
	}

	/// A screen of omp's whose tool call asks to run `target`.
	fn omp_asking(target: &str, props: &Value) -> Screen {
		let mut tool = json!({"status": "ask", "title": "bash", "target": target});
		for (key, value) in props.as_object().into_iter().flatten() {
			tool[key] = value.clone();
		}
		asking(json!({"id": "t1", "k": "tool", "p": tool}))
	}

	/// A sheet asking for `told` with these buttons, the default last.
	fn sheet_asking(told: &Value, labels: &[(&str, &str)]) -> Screen {
		let buttons: Vec<_> = labels
			.iter()
			.map(|(key, label)| {
				let id = format!("p.actions.{key}");
				json!({"id": id, "k": "row", "p": {"role": "omp.btn"},
					"c": [{"id": format!("{id}.label"), "k": "text", "p": {"text": label}}]})
			})
			.collect();
		asking(json!({"id": "p", "k": "col",
			"p": {"role": "omp.overlay.permission", "request": told}, "c": [
			{"id": "p.q", "k": "md", "p": {"role": "omp.ask.question", "md": told["title"]}},
			{"id": "p.actions", "k": "row", "p": {"role": "omp.actions"}, "c": buttons}
		]}))
	}

	/// What a Lock Screen shows of `screen`, as the daemon reads it.
	fn glance(screen: &Screen) -> Glance {
		let (_, request) = request(screen).expect("a request");
		Glance::of(&prompt(screen, "Allow edit?").expect("a prompt"), &request)
	}

	const ALLOWS: [Answer; 2] = [Answer::Once, Answer::Session];

	#[test]
	fn a_brief_is_whole_only_when_it_has_every_word() {
		let brief = |text: &str, detail: &str| {
			let told = json!({"id": "1", "title": text, "text": detail, "complete": true});
			request(&sheet_asking(&told, &[]))
				.expect("a request")
				.1
				.brief()
		};
		let ls = brief("`ls -la`", "ls -la\ndescription: List files");
		assert_eq!(
			(ls.title.as_str(), ls.more.as_str(), ls.whole),
			("ls -la", "description: List files", true)
		);
		// What a summary drops without a sign: marks, and all but one sentence.
		assert_eq!(brief("rm *", "rm *").title, "rm *");
		assert!(!brief("One. Two?", "a\nb\nc").whole);
		assert!(!brief("sh", "a\nb").whole, "a title and two lines");
		// What one line would not draw as it is.
		assert!(!brief("touch", "touch a  b").whole);
		assert!(!brief("touch", "touch a\tb").whole);
	}

	#[test]
	fn a_card_too_small_for_a_plan_says_its_gist_and_never_in_place_of_what_it_allows() {
		let more = |text: &str| {
			let told = json!({"id": "1", "title": "Fix it", "text": text, "complete": true, "gist": "The cap."});
			let (_, request) = request(&sheet_asking(&told, &[])).expect("a request");
			assert_eq!(request.detail.as_deref(), Some(text), "all of it stays to be read");
			request.brief().more
		};
		assert_eq!(more("## Cause\n\nThe **cap**."), "The cap.");
		assert_eq!(more("The **cap**."), "The **cap**.");
	}

	#[test]
	fn a_lock_screen_allows_only_what_it_shows_whole() {
		let buttons = [("deny", "Reject"), ("1", "Always allow"), ("0", "Allow once")];
		let told = |text: &str, complete: bool| json!({"id": "1", "title": "Run", "text": text, "complete": complete, "once": ["0"]});
		let short = glance(&sheet_asking(&told("ls", true), &buttons));
		assert_eq!((short.text.as_str(), short.detail.as_deref()), ("Run", Some("ls")));
		assert_eq!(short.options, ["Allow once", "Always allow", "Reject"]);
		assert_eq!(short.answer(Answer::Option(0)), Some(Answer::Option(0)));

		// Too long for it, or not all: the one button turns it down, and an
		// answer to an Allow it never had is none.
		let long = format!("{}rm -rf *", "echo step; ".repeat(12));
		for screen in [
			sheet_asking(&told(&long, true), &buttons),
			sheet_asking(&told("ls", false), &buttons),
			sheet_asking(&told("one\ntwo", true), &buttons),
		] {
			let cut = glance(&screen);
			assert_eq!(cut.options, ["Reject"]);
			let (prompt, _) = request(&screen).unwrap();
			let given = cut.answer(Answer::Option(0)).expect("its button");
			assert_eq!(prompt.events(given)[0]["id"], "p.actions.deny");
			for answer in ALLOWS
				.into_iter()
				.chain([Answer::Option(1), Answer::Option(2)])
			{
				assert_eq!(cut.answer(answer), None, "{answer:?}");
			}
		}

		// A button too narrow for its words is left out: they say how long it
		// lasts.
		let wordy = [("deny", "No"), ("1", "Yes, and don't ask again"), ("0", "Yes")];
		assert_eq!(glance(&sheet_asking(&told("ls", true), &wordy)).options, ["Yes", "No"]);
	}

	#[test]
	fn omps_approval_keeps_its_buttons_on_a_lock_screen_unless_it_is_cut() {
		let short = glance(&omp_asking("ls", &json!({"confirm": "scopes"})));
		assert_eq!(short.text, "bash ls");
		assert!(short.scopes && short.options.is_empty());
		for answer in [Answer::Once, Answer::Session, Answer::Deny] {
			assert_eq!(short.answer(answer), Some(answer));
		}
		let long = "echo step; ".repeat(20);
		let told = json!({"request": {"id": "1", "title": "bash", "text": "ls", "complete": false}});
		for screen in [omp_asking(&long, &json!({})), omp_asking("ls", &told)] {
			let cut = glance(&screen);
			// A phone draws Allow beside a plain Deny, so this one is labelled.
			assert_eq!((cut.scopes, cut.options.as_slice()), (false, &["Deny".to_owned()][..]));
			assert_eq!(cut.answer(Answer::Option(0)), Some(Answer::Deny));
			assert_eq!(cut.answer(Answer::Deny), Some(Answer::Deny));
			for answer in ALLOWS {
				assert_eq!(cut.answer(answer), None);
			}
		}
	}

	#[test]
	fn a_lock_screen_asks_a_question_only_with_options_read_whole() {
		let ask = |labels: &[&str]| {
			let options: Vec<_> = labels
				.iter()
				.enumerate()
				.map(|(at, label)| {
					json!({"id": format!("o.{at}"), "k": "item",
						"p": {"role": "omp.ask.option", "spans": [{"t": label}]}})
				})
				.collect();
			glance(&asking(json!({"id": "q", "k": "col", "p": {"role": "omp.overlay.ask"}, "c": [
				{"id": "q.q", "k": "md",
					"p": {"role": "omp.ask.question", "md": "Which database should it keep?"}},
				{"id": "o", "k": "list", "p": {"role": "omp.ask.options"}, "c": options},
				{"id": "q.actions", "k": "row", "p": {"role": "omp.actions"}, "c": [
					{"id": "q.actions.submit", "k": "row", "p": {"role": "omp.btn"}}
				]}
			]})))
		};
		let short = ask(&["SQLite", "Postgres"]);
		assert_eq!(short.options, ["SQLite", "Postgres"]);
		assert_eq!(short.answer(Answer::Option(1)), Some(Answer::Option(1)));
		let long = ask(&["SQLite", "Postgres, on the machine it runs on now"]);
		assert!(!long.answerable() && long.options.is_empty());
		assert_eq!(long.text, "Which database should it keep?");
	}
}
