//! The subagent roster (← omp's Agent Hub picker): the open session's
//! subagents with their task, state, tools and time, each with its details
//! beside the list, and on a second page what all of them did, in order.
//! Enter opens the subagent's transcript; `x` stops a running subagent whose
//! agent can cancel it and puts a finished one away; Tab turns the page.

use std::path::Path;

use jiff::Timestamp;
use serde_json::{Value, json};
use tern_sdk::{
	Key, Node,
	ui::{self, Span},
};

use crate::{
	model::ToolStatus,
	msg::Msg,
	overlay::{Action, Effect, Feed, Overlay, Step},
	search,
	transcript::{ChildPart, Log, Observed, SubagentRow, Transcript, now_ms},
	view::{
		compact,
		tools::agents::{step, unsaid_report, why},
		tray,
	},
};

/// How many of a subagent's latest steps its details list.
const RECENT: usize = 6;

/// How many steps the activity page lists, the latest ones.
const LISTED: usize = 400;

/// A subagent with what the roster tells of it.
#[derive(Clone, Debug)]
pub struct Row {
	/// Its place among the others, task and state.
	of:      SubagentRow,
	/// The subagent that started it.
	under:   Option<String>,
	/// Its model and what it used, in words.
	facts:   Vec<String>,
	/// Tokens in its context and the window.
	context: Option<(u64, u64)>,
	/// Tokens over its whole run.
	tokens:  Option<u64>,
	/// What it does now, or why it failed.
	doing:   String,
	/// It waits for the user.
	waits:   bool,
	/// What it did, oldest first.
	did:     Vec<Deed>,
}

/// One thing a subagent did.
#[derive(Clone, Debug)]
struct Deed {
	/// The tool, or the kind of thing it is.
	label:  String,
	/// What it acted on, or its words.
	detail: String,
	/// What kind it is.
	kind:   Kind,
	/// It failed.
	failed: bool,
	/// It goes on.
	runs:   bool,
	/// When (wall-clock ms); `None` where no one says.
	at:     Option<u64>,
	/// Its place in time: its own, else right after what came before it.
	order:  u64,
}

/// The kinds of [`Deed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
	/// It was started.
	Start,
	/// It called a tool.
	Tool,
	/// It said something.
	Reply,
}

/// What the activity page is narrowed to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Scope {
	/// Everything.
	#[default]
	All,
	/// What failed.
	Errors,
	/// What was said.
	Replies,
	/// The calls.
	Tools,
}

impl Scope {
	/// Every scope, in the order shown.
	const ALL: [Self; 4] = [Self::All, Self::Errors, Self::Replies, Self::Tools];

	/// Its wire id.
	const fn id(self) -> &'static str {
		match self {
			Self::All => "all",
			Self::Errors => "errors",
			Self::Replies => "responses",
			Self::Tools => "tools",
		}
	}

	/// Its icon and name.
	fn face(self) -> (&'static str, std::borrow::Cow<'static, str>) {
		match self {
			Self::All => ("list", stencil_i18n::tr!("subagents.all")),
			Self::Errors => ("x-circle", stencil_i18n::tr!("subagents.errors")),
			Self::Replies => ("message", stencil_i18n::tr!("subagents.replies")),
			Self::Tools => ("wrench", stencil_i18n::tr!("subagents.tools")),
		}
	}

	/// Whether `deed` shows.
	const fn takes(self, deed: &Deed) -> bool {
		match self {
			Self::All => true,
			Self::Errors => deed.failed,
			Self::Replies => matches!(deed.kind, Kind::Reply),
			Self::Tools => matches!(deed.kind, Kind::Tool),
		}
	}
}

/// What `agent` did, oldest first.
fn deeds(agent: Observed<'_>, cwd: &Path) -> Vec<Deed> {
	let tool = agent.tool;
	let mut order = tool.started;
	let mut did = vec![Deed {
		label: stencil_i18n::tr!("subagents.started").into_owned(),
		detail: one_line(agent.task()),
		kind: Kind::Start,
		failed: false,
		runs: false,
		at: Some(tool.started),
		order,
	}];
	let call = |call: &crate::model::Tool, order: &mut u64| {
		let (label, detail) = step(call, cwd);
		*order = (*order).max(call.started);
		let deed = Deed {
			label: label.into_owned(),
			detail,
			kind: Kind::Tool,
			failed: call.status == ToolStatus::Error,
			runs: !call.status.settled(),
			at: Some(call.started),
			order: *order,
		};
		*order += call.took.unwrap_or(0);
		deed
	};
	let reply = |text: &str, failed: bool, at: Option<u64>, order: u64| Deed {
		label: stencil_i18n::tr!("subagents.said").into_owned(),
		detail: one_line(text),
		kind: Kind::Reply,
		failed,
		runs: false,
		at,
		order,
	};
	match agent.log {
		Log::Native(_) => {
			for part in agent.parts() {
				match part {
					ChildPart::Call(tool) => did.push(call(tool, &mut order)),
					ChildPart::Reply(text) if !text.trim().is_empty() => {
						did.push(reply(text, false, None, order));
					},
					_ => {},
				}
			}
		},
		Log::Local(_) => {
			did.extend(
				agent
					.latest(usize::MAX)
					.into_iter()
					.map(|tool| call(tool, &mut order)),
			);
			if let Some(text) = agent.said() {
				did.push(reply(&text, false, None, order));
			}
		},
	}
	let ended = tool.took.map(|took| tool.started + took);
	let last = ended.unwrap_or(order).max(order);
	if tool.status == ToolStatus::Error {
		if let Some(why) = why(tool, Some(agent)) {
			let label = stencil_i18n::tr!("overlays_roster.failed").into_owned();
			did.push(Deed { label, ..reply(&why, true, ended, last) });
		}
	} else if let Some(report) = unsaid_report(tool) {
		did.push(reply(&report, false, ended, last));
	}
	did
}

/// The first line of `text` with words on it, short enough for a row.
fn one_line(text: &str) -> String {
	let line = text
		.lines()
		.map(str::trim)
		.find(|line| !line.is_empty())
		.unwrap_or_default();
	line[..line.floor_char_boundary(240)].to_owned()
}

/// `21:39:04`, where the user is.
fn clock(at: u64) -> String {
	i64::try_from(at)
		.ok()
		.and_then(|at| Timestamp::from_millisecond(at).ok())
		.map_or_default(|at| {
			at.to_zoned(jiff::tz::TimeZone::system())
				.strftime("%H:%M:%S")
				.to_string()
		})
}

/// The roster's rows: the subagents of `transcript`, each right after the
/// one that started it.
pub fn rows(transcript: &Transcript, cwd: &Path) -> Vec<Row> {
	transcript
		.subagents()
		.into_iter()
		.filter_map(|mut of| {
			let agent = transcript.observed().find(|a| a.tool.id == of.id)?;
			of.task = one_line(agent.task());
			let spent = agent.spent();
			let doing = match of.status {
				ToolStatus::Done | ToolStatus::Cancelled => String::new(),
				_ => tray::doing(agent, cwd).text(),
			};
			Some(Row {
				under: agent.above().last().map(|name| (*name).to_owned()),
				facts: tray::facts(agent),
				context: spent.context,
				tokens: spent.tokens,
				doing,
				waits: agent.waits(),
				did: deeds(agent, cwd),
				of,
			})
		})
		.collect()
}

/// The subagent roster.
pub struct Roster {
	/// The subagents, depth-first (each child right after its parent).
	rows:     Vec<Row>,
	/// The highlighted row's id.
	selected: Option<String>,
	/// The activity page shows.
	activity: bool,
	/// What it is narrowed to.
	scope:    Scope,
	/// Its highlighted row (`<subagent>/<n>`); `None` follows the latest.
	at:       Option<String>,
}

impl Roster {
	/// The roster's overlay key.
	pub const KEY: &str = "roster";

	/// The roster over `rows`, the first one highlighted.
	pub fn new(rows: Vec<Row>) -> Self {
		let selected = rows.first().map(|r| r.of.id.clone());
		Self { rows, selected, activity: false, scope: Scope::default(), at: None }
	}

	/// The ids of the rows shown, in order.
	fn ids(&self) -> Vec<String> {
		if self.activity {
			self
				.did()
				.into_iter()
				.map(|(row, n, _)| format!("{}/{n}", row.of.id))
				.collect()
		} else {
			self.rows.iter().map(|r| r.of.id.clone()).collect()
		}
	}

	/// What the activity page lists, oldest first: each thing with its
	/// subagent and its number there.
	fn did(&self) -> Vec<(&Row, usize, &Deed)> {
		let mut did: Vec<_> = self
			.rows
			.iter()
			.flat_map(|row| {
				row.did
					.iter()
					.enumerate()
					.map(move |(n, deed)| (row, n, deed))
			})
			.filter(|(_, _, deed)| self.scope.takes(deed))
			.collect();
		did.sort_by_key(|(_, _, deed)| deed.order);
		did.split_off(did.len().saturating_sub(LISTED))
	}

	/// The picker items at `now` (ms): tree rows indented by `depth`.
	fn items(&self, now: u64) -> Vec<Value> {
		self
			.rows
			.iter()
			.map(|Row { of: r, context, tokens, waits, .. }| {
				let (text, tone) = badge(r.status, *waits);
				let took = r.took.unwrap_or_else(|| now.saturating_sub(r.started));
				let mut facts = json!({"tools": r.tools, "time": elapsed(took)});
				if let Some(tokens) = tokens {
					facts["tok"] = (*tokens).into();
				}
				if let Some((used, size)) = context.filter(|(_, size)| *size > 0) {
					facts["ctx"] = (used as f64 / size as f64).into();
				}
				json!({
					"id": r.id,
					"label": r.name,
					"detail": r.task,
					"depth": r.depth,
					"badges": [{"text": text, "tone": tone}],
					"facts": facts,
				})
			})
			.collect()
	}

	/// The columns: tokens and context only once an agent tells of them.
	fn columns(&self) -> Value {
		let mut columns = vec![
			json!({"id": "time", "head": stencil_i18n::tr!("subagents.time"), "format": "elapsed", "priority": 4}),
			json!({"id": "tools", "head": stencil_i18n::tr!("subagents.tools"), "format": "num", "priority": 3}),
		];
		if self.rows.iter().any(|row| row.tokens.is_some()) {
			columns.push(
				json!({"id": "tok", "head": stencil_i18n::tr!("subagents.token_head"), "format": "num", "priority": 2}),
			);
		}
		if self.rows.iter().any(|row| row.context.is_some()) {
			columns.push(
				json!({"id": "ctx", "head": stencil_i18n::tr!("subagents.context"), "format": "bar", "priority": 1}),
			);
		}
		Value::Array(columns)
	}

	/// The activity page's items.
	fn events(&self) -> Vec<Value> {
		self
			.did()
			.into_iter()
			.map(|(row, n, deed)| {
				let mut item = json!({
					"id": format!("{}/{n}", row.of.id),
					"label": deed.label,
					"mono": deed.kind == Kind::Tool,
					"detail": deed.detail,
					"icon": deed.kind.icon(),
					"facts": {
						"agent": row.of.name,
						"at": deed.at.map_or_default(clock),
					},
				});
				if deed.failed {
					item["tone"] = "error".into();
				} else if deed.runs {
					item["dot"] = "pending".into();
				}
				item
			})
			.collect()
	}

	/// The highlighted row of the page shown.
	fn current(&self) -> Option<String> {
		if self.activity {
			self.at.clone().or_else(|| self.ids().pop())
		} else {
			self.selected.clone()
		}
	}

	/// The highlighted subagent: on the activity page, whose doing is.
	fn selected_row(&self) -> Option<&Row> {
		let current = self.current()?;
		let id = if self.activity {
			current.rsplit_once('/')?.0
		} else {
			&current
		};
		self.rows.iter().find(|r| r.of.id == id)
	}

	/// Opens the transcript of the subagent of row `id`.
	fn view_child(&self, id: Option<&str>) -> Step {
		let id = if self.activity {
			id.and_then(|id| Some(id.rsplit_once('/')?.0))
		} else {
			id
		};
		match id.filter(|id| self.rows.iter().any(|r| r.of.id == *id)) {
			Some(id) => Step::Finish(Effect::ViewChild(id.to_owned())),
			None => Step::Stay,
		}
	}

	/// The highlighted subagent when it can be stopped.
	fn stoppable(&self) -> Option<&SubagentRow> {
		self.selected_row().map(|r| &r.of).filter(|r| can_stop(r))
	}

	/// Stops the highlighted subagent, when it can be stopped.
	fn stop(&self) -> Step {
		match self.stoppable() {
			Some(row) => Step::Run(Effect::StopSubagent(row.session.clone())),
			None => Step::Stay,
		}
	}

	/// Puts the highlighted subagent away, when it has finished.
	fn dismiss(&self) -> Step {
		match self.selected_row().filter(|r| r.of.status.settled()) {
			Some(row) => Step::Run(Effect::DismissSubagent(row.of.id.clone())),
			None => Step::Stay,
		}
	}

	/// Shows the activity page, or the subagents.
	fn turn(&mut self, activity: bool) -> Step {
		self.activity = activity;
		self.at = None;
		Step::Stay
	}

	/// The action bar: Open, Stop for a stoppable selection or Archive for a
	/// finished one, Close.
	fn actions(&self) -> Value {
		let mut actions = vec![
			json!({"id": "open", "keys": ["enter"], "label": stencil_i18n::tr!("overlays_roster.open_transcript").into_owned(), "primary": true}),
		];
		if self.stoppable().is_some() {
			actions.push(json!({"id": "stop", "keys": ["x"], "label": stencil_i18n::tr!("overlays_roster.stop").into_owned()}));
		} else if self.selected_row().is_some_and(|r| r.of.status.settled()) {
			actions.push(json!({"id": "dismiss", "keys": ["x"], "label": stencil_i18n::tr!("overlays_roster.archive").into_owned()}));
		}
		actions.push(json!({"end": true, "id": "close", "keys": ["esc"], "label": stencil_i18n::tr!("overlays_roster.close").into_owned()}));
		Value::Array(actions)
	}
}

impl Kind {
	/// Its icon.
	const fn icon(self) -> &'static str {
		match self {
			Self::Start => "activity",
			Self::Tool => "wrench",
			Self::Reply => "message",
		}
	}
}

/// Whether `row` runs and its agent can cancel it.
const fn can_stop(row: &SubagentRow) -> bool {
	row.cancellable && matches!(row.status, ToolStatus::Pending | ToolStatus::Running)
}

/// A status badge: its text and tone; `waits` for the user.
fn badge(status: ToolStatus, waits: bool) -> (std::borrow::Cow<'static, str>, &'static str) {
	match status {
		ToolStatus::Pending | ToolStatus::Running if waits => {
			(stencil_i18n::tr!("transcript.needs_input"), "warning")
		},
		ToolStatus::Pending | ToolStatus::Running => {
			(stencil_i18n::tr!("overlays_roster.running"), "accent")
		},
		ToolStatus::Done => (stencil_i18n::tr!("overlays_roster.done"), "success"),
		ToolStatus::Error => (stencil_i18n::tr!("overlays_roster.failed"), "error"),
		ToolStatus::Cancelled => (stencil_i18n::tr!("overlays_roster.cancelled"), "warning"),
	}
}

/// The details of `row` beside the list: its state, task and usage, its
/// latest steps and what it said.
fn preview(row: &Row) -> Vec<Node<Msg>> {
	let (status, tone) = badge(row.of.status, row.waits);
	let title = ui::row()
		.key("title")
		.role("omp.hub.title")
		.gap("sm")
		.align("center")
		.child(
			ui::text(row.of.name.as_str())
				.key("name")
				.role("omp.picker.title")
				.truncate("end"),
		)
		.child(ui::badge(status.into_owned()).key("state").tone(tone));
	let mut facts = ui::kv()
		.key("facts")
		.role("omp.hub.kv")
		.prop("layout", "grid");
	let mut fact = |key: std::borrow::Cow<'static, str>, value: &str| {
		if !value.is_empty() {
			let kv = std::mem::replace(&mut facts, ui::kv());
			facts = kv.item(key.into_owned(), Span::new(value));
		}
	};
	fact(stencil_i18n::tr!("subagents.task"), &row.of.task);
	fact(
		if row.of.status == ToolStatus::Error {
			stencil_i18n::tr!("subagents.reason")
		} else {
			stencil_i18n::tr!("subagents.doing")
		},
		&row.doing,
	);
	fact(stencil_i18n::tr!("subagents.usage"), &row.facts.join(" · "));
	fact(stencil_i18n::tr!("subagents.started_by"), row.under.as_deref().unwrap_or_default());
	let mut nodes = vec![title.into(), facts.into()];
	if let Some((used, size)) = row.context.filter(|(_, size)| *size > 0) {
		let part = used as f64 / size as f64;
		nodes.push(
			ui::meter()
				.key("context")
				.value(part.clamp(0.0, 1.0))
				.prop("style", "bar")
				.prop("size", "md")
				.label(format!("{} / {} · {:.0}%", compact(used), compact(size), part * 100.0))
				.into(),
		);
	}
	let recent = &row.did[row.did.len().saturating_sub(RECENT)..];
	if recent.len() > 1 {
		nodes.push(
			ui::section()
				.key("recent")
				.role("omp.hub.activity")
				.head(stencil_i18n::tr!("subagents.recent").into_owned())
				.children(recent.iter().enumerate().map(|(i, deed)| {
					ui::row()
						.key(format!("did{i}"))
						.role("omp.hub.activity.row")
						.gap("sm")
						.align("baseline")
						.child(
							ui::text(Span::new(deed.at.map_or_default(clock)).style("mono dim")).key("at"),
						)
						.child(ui::icon(deed.kind.icon()).key("icon").tone(if deed.failed {
							"error"
						} else {
							"muted"
						}))
						.child(ui::text(Span::new(deed.label.as_str()).style("mono muted")).key("what"))
						.child(
							ui::text(deed.detail.as_str())
								.key("detail")
								.truncate("end")
								.grow(1.0),
						)
				}))
				.into(),
		);
	}
	if !row.of.output.trim().is_empty() {
		nodes.push(ui::md(row.of.output.trim()).key("output").into());
	}
	nodes
}

/// `42s`, `3m 05s`, `1h 02m`.
fn elapsed(ms: u64) -> String {
	let s = ms / 1000;
	match s {
		0..60 => format!("{s}s"),
		60..3600 => format!("{}m {:02}s", s / 60, s % 60),
		_ => format!("{}h {:02}m", s / 3600, s / 60 % 60),
	}
}

impl Overlay for Roster {
	fn key(&self) -> &str {
		Self::KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let on = |action: Action| Msg::Overlay(Self::KEY.to_owned(), action);
		let mut picker = ui::picker()
			.key(Self::KEY)
			.prop("title", stencil_i18n::tr!("overlays_roster.agents").into_owned())
			.prop("icon", "users")
			.prop("size", "lg")
			.prop("state", "ready")
			.prop("focus", "list")
			.prop(
				"tabs",
				json!([
					{"id": "agents", "label": stencil_i18n::tr!("overlays_roster.agents")},
					{"id": "activity", "label": stencil_i18n::tr!("subagents.activity")},
				]),
			)
			.prop("actions", self.actions())
			.on_select(move |item| on(Action::Select(item.to_owned())))
			.on_activate(move |item| on(Action::Activate(item.to_owned())));
		picker = if self.activity {
			let items = self.events();
			let scopes: Vec<Value> = Scope::ALL
				.into_iter()
				.map(|scope| {
					let (icon, label) = scope.face();
					json!({"id": scope.id(), "label": label, "icon": icon})
				})
				.collect();
			picker
				.prop("tab", "activity")
				.prop("noun", "events")
				.prop("layout", "rows")
				.prop("preview", "none")
				.prop("scopes", scopes)
				.prop("scope", self.scope.id())
				.prop(
					"columns",
					json!([
						{"id": "agent", "head": stencil_i18n::tr!("subagents.agent"), "format": "text", "priority": 2},
						{"id": "at", "head": stencil_i18n::tr!("subagents.time"), "format": "dim", "priority": 1},
					]),
				)
				.prop("total", items.len())
				.prop("items", items)
				.prop("empty", stencil_i18n::tr!("subagents.no_activity").into_owned())
		} else {
			picker
				.prop("tab", "agents")
				.prop("noun", "agents")
				.prop("layout", "tree")
				.prop("preview", "side")
				.prop("items", self.items(now_ms()))
				.prop("order", self.ids())
				.prop("columns", self.columns())
				.prop("empty", stencil_i18n::tr!("overlays_roster.no_subagents_yet").into_owned())
				.prop("total", self.rows.len())
		};
		for act in ["open", "close", "stop", "dismiss"] {
			picker = picker.on_action_with(act, move |a| on(Action::Act(a.act.clone())));
		}
		for act in ["tab", "scope"] {
			picker = picker.on_action_with(act, move |a| {
				let value = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
				on(Action::Act(format!("{act}={value}")))
			});
		}
		if let Some(current) = self.current() {
			picker = picker.prop("selected", current);
		}
		if !self.activity
			&& let Some(row) = self.selected_row()
		{
			picker = picker.children(preview(row));
		}
		picker.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") {
			return Step::Close;
		}
		if key.is("enter") {
			return self.view_child(self.current().as_deref());
		}
		if key.is("tab") || key.is("shift+tab") {
			return self.turn(!self.activity);
		}
		if key.is("x") {
			return if self.stoppable().is_some() {
				self.stop()
			} else {
				self.dismiss()
			};
		}
		let ids = self.ids();
		if let Some(to) = search::move_selection(key, &ids, self.current().as_deref()) {
			self.select(to, &ids);
		}
		Step::Stay
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Select(item) => {
				let ids = self.ids();
				self.select(item, &ids);
				Step::Stay
			},
			Action::Activate(item) => self.view_child(Some(&item)),
			Action::Act(act) => match act.split_once('=') {
				Some(("tab", tab)) => self.turn(tab == "activity"),
				Some(("scope", id)) => {
					self.scope = Scope::ALL
						.into_iter()
						.find(|scope| scope.id() == id)
						.unwrap_or_default();
					self.at = None;
					Step::Stay
				},
				_ => match act.as_str() {
					"open" => self.view_child(self.current().as_deref()),
					"close" => Step::Close,
					"stop" => self.stop(),
					"dismiss" => self.dismiss(),
					_ => Step::Stay,
				},
			},
			_ => Step::Stay,
		}
	}

	fn feed(&mut self, feed: Feed) {
		if let Feed::Agents(rows) = feed {
			self.rows = rows;
			let kept = self
				.selected
				.as_ref()
				.is_some_and(|s| self.rows.iter().any(|r| r.of.id == *s));
			if !kept {
				self.selected = self.rows.first().map(|r| r.of.id.clone());
			}
			if self.at.is_some() {
				let ids = self.ids();
				self.at.take_if(|at| !ids.contains(at));
			}
		}
	}
}

impl Roster {
	/// Highlights row `id` of the page shown (`ids`); the latest thing done
	/// stays highlighted as more comes in.
	fn select(&mut self, id: String, ids: &[String]) {
		if self.activity {
			self.at = Some(id).filter(|id| ids.last() != Some(id));
		} else {
			self.selected = Some(id);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `of` as the roster's row, with nothing more known.
	fn told(of: SubagentRow) -> Row {
		Row {
			of,
			under: None,
			facts: Vec::new(),
			context: None,
			tokens: None,
			doing: String::new(),
			waits: false,
			did: Vec::new(),
		}
	}

	/// A roster over `rows`.
	fn roster(rows: Vec<SubagentRow>) -> Roster {
		Roster::new(rows.into_iter().map(told).collect())
	}

	/// The feed of `rows`.
	fn feed(rows: Vec<SubagentRow>) -> Feed {
		Feed::Agents(rows.into_iter().map(told).collect())
	}

	/// A running subagent row `id`.
	fn row(id: &str) -> SubagentRow {
		SubagentRow {
			id:          id.into(),
			name:        id.into(),
			task:        "Explore".into(),
			status:      ToolStatus::Running,
			started:     0,
			took:        None,
			tools:       0,
			depth:       0,
			output:      String::new(),
			cancellable: false,
			session:     id.into(),
		}
	}

	/// The activity page tells what all subagents did in the order it
	/// happened, narrows to a kind, and Enter opens whose doing it was.
	#[test]
	fn the_activity_page_orders_what_every_subagent_did() {
		let update = |value: Value| serde_json::from_value(value).expect("an update");
		let mut t = Transcript::new();
		t.submit("go", 0, 1_000);
		for (id, name, at) in [("a", "Find it", 1_100), ("b", "Fix it", 1_200)] {
			let spawn = stencil_acp::ext::Subagent::Spawned {
				id:     id.into(),
				name:   name.into(),
				task:   name.into(),
				prompt: None,
			};
			t.subagent(None, spawn, at);
		}
		for (id, call, at) in [("b", "b1", 1_300), ("a", "a1", 1_400)] {
			let read = json!({"sessionUpdate": "tool_call", "toolCallId": call, "kind": "read",
				"title": call, "status": "completed"});
			t.apply_thread(id, update(read), at, &mut |_, _| None);
		}
		let said = json!({"sessionUpdate": "agent_message_chunk",
			"content": {"type": "text", "text": "Found it"}});
		t.apply_thread("a", update(said), 1_500, &mut |_, _| None);

		let mut roster = Roster::new(rows(&t, Path::new("/work")));
		roster.key_press(&Key::named("tab"));
		assert_eq!(roster.ids(), ["a/0", "b/0", "b/1", "a/1", "a/2"]);
		roster.action(Action::Act("scope=responses".into()));
		assert_eq!(roster.ids(), ["a/2"]);
		match roster.key_press(&Key::named("enter")) {
			Step::Finish(Effect::ViewChild(id)) => assert_eq!(id, "a"),
			_ => panic!("Enter opens the subagent that said it"),
		}
	}

	#[test]
	fn rows_nest_by_depth() {
		let mut child = row("child");
		child.depth = 1;
		let roster = roster(vec![row("parent"), child]);
		let items = roster.items(0);
		let depths: Vec<_> = items.iter().map(|i| i["depth"].as_u64()).collect();
		assert_eq!(depths, [Some(0), Some(1)]);
	}

	#[test]
	fn x_stops_a_cancellable_running_subagent_by_its_session() {
		let mut child = row("child#2");
		child.session = "child".into();
		child.cancellable = true;
		let mut roster = roster(vec![row("plain"), child.clone()]);
		assert!(matches!(roster.key_press(&Key::named("x")), Step::Stay), "no cancel capability");
		assert!(!roster.actions().to_string().contains("\"stop\""));
		roster.action(Action::Select("child#2".into()));
		assert!(roster.actions().to_string().contains("\"stop\""));
		match roster.key_press(&Key::named("x")) {
			Step::Run(Effect::StopSubagent(session)) => assert_eq!(session, "child"),
			_ => panic!("x stops the selected subagent"),
		}
		child.status = ToolStatus::Done;
		roster.feed(feed(vec![row("plain"), child]));
		assert!(
			matches!(roster.action(Action::Act("stop".into())), Step::Stay),
			"a settled one can't stop"
		);
		match roster.key_press(&Key::named("x")) {
			Step::Run(Effect::DismissSubagent(call)) => assert_eq!(call, "child#2"),
			_ => panic!("x puts a finished subagent away"),
		}
	}

	#[test]
	fn feed_keeps_the_selection_by_id_and_falls_back_to_the_first() {
		let mut roster = roster(vec![row("a"), row("b")]);
		roster.action(Action::Select("b".into()));
		roster.feed(feed(vec![row("c"), row("a"), row("b")]));
		assert_eq!(roster.selected.as_deref(), Some("b"));
		roster.feed(feed(vec![row("c"), row("a")]));
		assert_eq!(roster.selected.as_deref(), Some("c"));
		match roster.key_press(&Key::named("enter")) {
			Step::Finish(Effect::ViewChild(id)) => assert_eq!(id, "c"),
			_ => panic!("Enter opens the selected subagent"),
		}
	}
}
