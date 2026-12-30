//! The agent's subagents on the host's tray (omp's `omp.tray`): a card for
//! each one working or failed, one for all that finished, the closer look at
//! a card, and the header over a subagent's own conversation.
//!
//! What a card offers is what its agent can do: each card sends its menu
//! (`menus`), and the tray is `readonly` otherwise, so the host leaves out
//! the actions of omp's own agents.

use std::{borrow::Cow, cmp::Reverse, fmt::Write as _, path::Path};

use serde_json::{Value, json};
use stencil_acp::ext::vibe::ChildRun;
use stencil_i18n::tr;
use tern_sdk::ui::{self, Actions, Node, Span};

use super::{compact, dock::Action, duration, tools::agents};
use crate::{
	model::{Tool, ToolStatus},
	msg::Msg,
	transcript::{NEEDS_INPUT, Observed, Transcript},
};

/// The `ref` of the card standing for the finished subagents.
pub const DONE: &str = "done";
/// How many of its latest steps the closer look at a subagent lists.
const STEPS: usize = 5;
/// How many finished subagents the closer look at them lists.
const LISTED: usize = 12;
/// The most bytes of a card's line.
const LINE_MAX: usize = 240;

/// What the user does with a subagent, named by its tray `ref`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
	/// Show its conversation.
	Open,
	/// Look closer at its card; without a name, close the look.
	Peek,
	/// Stop its work.
	Stop,
	/// Write to it.
	Message,
	/// Pick another model for it.
	Model,
	/// Put it away.
	Dismiss,
	/// Put every finished one away.
	DismissAll,
}

impl Act {
	/// The host's actions on the tray, by name.
	const HOST: [(&str, Self); 8] = [
		("tray.open", Self::Open),
		("tray.thread", Self::Open),
		("tray.peek", Self::Peek),
		("tray.stop", Self::Stop),
		("agent.steer", Self::Message),
		("tray.model", Self::Model),
		("tray.dismiss", Self::Dismiss),
		("tray.dismiss_all", Self::DismissAll),
	];
}

/// How a message from the user reaches a running subagent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reach {
	/// It doesn't.
	#[default]
	None,
	/// Its session takes it.
	Direct,
}

impl Reach {
	/// Whether a message can reach `agent`.
	pub fn reaches(self, agent: Observed<'_>) -> bool {
		self != Self::None && agent.session().is_some()
	}
}

/// A command running in the background, or one that ended there.
#[derive(Clone, Debug)]
pub struct Job<'a> {
	/// Its call: the card's `ref`.
	pub call:      &'a str,
	/// What it is for, else the command.
	pub name:      Cow<'a, str>,
	/// The command itself, when `name` is something else.
	pub command:   &'a str,
	/// The last lines it printed.
	pub output:    Cow<'a, str>,
	/// When it started (wall-clock ms).
	pub started:   u64,
	/// How long it ran, once it ended (ms).
	pub took:      Option<u64>,
	/// Where it stands.
	pub status:    ToolStatus,
	/// The user can stop it.
	pub stoppable: bool,
}

/// What the tray shows.
pub(super) struct Tray<'a> {
	/// The chat whose subagents these are.
	pub(super) transcript: &'a Transcript,
	/// The chat's folder.
	pub(super) cwd:        &'a Path,
	/// Wall-clock ms.
	pub(super) now:        u64,
	/// The card the user looks closer at.
	pub(super) peek:       Option<&'a str>,
	/// The subagent whose conversation shows.
	pub(super) viewing:    Option<&'a str>,
	/// How a message reaches one.
	pub(super) reach:      Reach,
	/// The background commands.
	pub(super) jobs:       &'a [Job<'a>],
}

/// The message for `act` on the subagent `name`.
fn act(act: Act, name: &str) -> Msg {
	Msg::Dock(Action::Tray(act, name.to_owned()))
}

/// Whether the subagent joins the card for the finished ones: those that
/// failed stay until they are put away.
const fn finished(agent: &Observed<'_>) -> bool {
	matches!(agent.tool.status, ToolStatus::Done | ToolStatus::Cancelled)
}

/// The host owns selection and folds the finished tray down to dots.
pub(super) fn node(cx: &Tray<'_>) -> Node<Msg> {
	let mut agents: Vec<_> = cx.transcript.observed().collect();
	let quiet = agents.iter().all(finished)
		&& cx
			.jobs
			.iter()
			.all(|job| matches!(job.status, ToolStatus::Done | ToolStatus::Cancelled));
	// The one on screen keeps its card, which the host marks. A single
	// finished one says more than a count of one.
	let grouped = |a: &Observed<'_>| finished(a) && cx.viewing != Some(a.name);
	let mut done: Vec<_> = agents.iter().copied().filter(grouped).collect();
	if done.len() > 1 {
		agents.retain(|a| !grouped(a));
	} else {
		done.clear();
	}
	agents.sort_by_key(|a| match a.tool.status {
		ToolStatus::Error => 0,
		ToolStatus::Running | ToolStatus::Pending => 1,
		ToolStatus::Done => 2,
		ToolStatus::Cancelled => 3,
	});
	done.sort_by_key(|a| Reverse(a.acted()));
	let peek = cx.peek.and_then(|name| {
		if name == DONE {
			(!done.is_empty()).then(|| look_done(cx, &done))
		} else {
			agents
				.iter()
				.find(|a| a.name == name)
				.map(|a| look(cx, *a))
				.or_else(|| {
					let job = cx.jobs.iter().find(|job| job.call == name)?;
					Some(look_job(job, cx.now))
				})
		}
	});
	let mut tray = ui::col()
		.key("tray")
		.role("omp.tray")
		.prop("quiet", quiet)
		.prop("hub", true)
		.prop("tape", true)
		.prop("readonly", true)
		.prop("menus", true)
		.on_action("fleet.tape", Msg::Dock(Action::Tape))
		.on_action("agents.open", Msg::Dock(Action::Agents));
	for (name, what) in Act::HOST {
		tray = tray.on_action_with(name, move |a| {
			act(what, a.value.as_ref().and_then(Value::as_str).unwrap_or_default())
		});
	}
	tray
		.children(agents.into_iter().map(|a| card(cx, a)))
		.children(cx.jobs.iter().map(|job| job_card(job, cx.now)))
		.children((!done.is_empty()).then(|| done_card(&done)))
		.children(peek)
		.into()
}

/// The host's word for a status, and its tone.
pub(crate) const fn state(status: ToolStatus) -> (&'static str, &'static str) {
	match status {
		ToolStatus::Running => ("running", "accent"),
		ToolStatus::Pending => ("queued", "muted"),
		ToolStatus::Done => ("done", "success"),
		ToolStatus::Error => ("failed", "error"),
		ToolStatus::Cancelled => ("stopped", "warning"),
	}
}

/// The model a subagent runs on, with its thinking level when it is known.
pub(crate) fn model(tool: &Tool) -> Option<String> {
	let input = |key: &str| {
		let value = tool.raw_input.as_ref()?.get(key)?.as_str()?;
		(!value.is_empty()).then_some(value)
	};
	let model = input("Model").or_else(|| input("model"))?;
	Some(match input("effort") {
		Some(effort) => format!("{model} · {effort}"),
		None => model.to_owned(),
	})
}

/// How full a subagent's context is, else the tokens it used.
fn used(agent: Observed<'_>) -> Option<String> {
	let spent = agent.spent();
	match (spent.context, spent.tokens) {
		(Some((used, size)), _) => {
			Some(format!("{:.0}%", (used as f64 / size as f64 * 100.0).min(100.0)))
		},
		(None, Some(tokens)) => Some(tr!("subagents.tokens", count = compact(tokens))),
		(None, None) => None,
	}
}

/// `text`'s first line, cut to a card's length.
fn line(text: &str) -> &str {
	let line = text.trim().lines().next().unwrap_or_default().trim_end();
	&line[..line.floor_char_boundary(LINE_MAX)]
}

/// What a subagent does or did, in one line.
pub(crate) enum Doing<'a> {
	/// A call: its tool, and what it acts on.
	Call(String, String),
	/// Its words, or the state that says more than they would.
	Text(Cow<'a, str>),
}

impl Doing<'_> {
	/// The whole line.
	pub(crate) fn text(&self) -> String {
		match self {
			Self::Call(name, subject) if subject.is_empty() => name.clone(),
			Self::Call(name, subject) => format!("{name} {subject}"),
			Self::Text(text) => text.to_string(),
		}
	}
}

/// What `agent` does, with paths as seen from `cwd`.
pub(crate) fn doing<'a>(agent: Observed<'a>, cwd: &Path) -> Doing<'a> {
	match agent.tool.note {
		Some("disconnected") => return Doing::Text(tr!("transcript.disconnected")),
		Some(NEEDS_INPUT) => return Doing::Text(tr!("transcript.needs_input")),
		_ => {},
	}
	if agent.tool.status == ToolStatus::Error {
		let why = agents::why(agent.tool, Some(agent)).unwrap_or_default();
		if !why.is_empty() {
			return Doing::Text(line(&why).to_owned().into());
		}
	}
	if agent.tool.status.settled() {
		let said = agents::unsaid_report(agent.tool)
			.map(Cow::Owned)
			.or_else(|| agent.said());
		if let Some(said) = said {
			return Doing::Text(line(&said).to_owned().into());
		}
	} else if let Some(call) = agent.latest(1).first()
		&& !call.status.settled()
	{
		let (mut name, subject) = agents::step(call, cwd);
		// The host tells a tool by its name's letters; a verb starts large.
		if !name.contains('/')
			&& let Some(first) = name.to_mut().get_mut(..1)
		{
			first.make_ascii_uppercase();
		}
		return Doing::Call(name.into_owned(), subject);
	}
	Doing::Text(line(agent.activity()).into())
}

/// The state's dot, for a reader without the host's shapes.
fn dot(tone: &'static str) -> Node<Msg> {
	ui::text(Span::new("●").style(tone))
		.key("dot")
		.role("omp.tray.dot")
		.wrap("none")
		.into()
}

/// Its clock: running since `started`, or stopped at what it `took`.
fn clock(started: u64, took: Option<u64>, now: u64) -> Node<Msg> {
	let age = took.unwrap_or_else(|| now.saturating_sub(started));
	let mut time = ui::elapsed()
		.key("time")
		.role("omp.tray.time")
		.format("short")
		.age(i64::try_from(age).unwrap_or(i64::MAX));
	if let Some(took) = took {
		time = time.stopped(took);
	}
	time.into()
}

/// The badge of `count` subagents that finished unseen.
fn unread(count: usize) -> Node<Msg> {
	ui::badge(count.to_string())
		.key("unread")
		.role("omp.tray.unread")
		.tone("accent")
		.aria(tr!("subagents.unread", count = count))
		.into()
}

/// One row of a card's menu.
fn item(act: &str, name: &str, label: &str, icon: &str, danger: bool) -> Value {
	json!({ "id": format!("{act}={name}"), "label": label, "icon": icon, "danger": danger })
}

/// What `agent`'s menu offers.
fn menu(cx: &Tray<'_>, agent: Observed<'_>) -> Vec<Value> {
	let name = agent.name;
	let mut items = Vec::with_capacity(4);
	if cx.reach.reaches(agent) {
		items.push(item("agent.steer", name, &tr!("subagents.message"), "message", false));
		items.push(item("tray.model", name, &tr!("subagents.model"), "asterisk", false));
	}
	if agent.stoppable() {
		items.push(item("tray.stop", name, &tr!("overlays_roster.stop"), "stop", true));
	}
	if agent.tool.status.settled() {
		items.push(item("tray.dismiss", name, &tr!("subagents.dismiss"), "x", false));
		let settled = cx
			.transcript
			.observed()
			.filter(|a| a.tool.status.settled())
			.count();
		if settled > 1 {
			items.push(item("tray.dismiss_all", "", &tr!("subagents.dismiss_all"), "x", false));
		}
	}
	items
}

/// The card of `agent`.
fn card(cx: &Tray<'_>, agent: Observed<'_>) -> Node<Msg> {
	let tool = agent.tool;
	let (status, tone) = state(tool.status);
	let mut head = ui::row()
		.key("head")
		.role("omp.tray.head")
		.align("center")
		.gap("xs")
		.child(dot(tone))
		.child(
			ui::text(agent.name)
				.key("name")
				.role("omp.tray.name")
				.grow(1.0)
				.wrap("none")
				.truncate("end"),
		);
	if agent.unread() {
		head = head.child(unread(1));
	}
	head = head.child(clock(tool.started, tool.took, cx.now));
	if let Some(tools) = agent.spent().tools {
		head = head.child(
			ui::row()
				.key("tools")
				.role("omp.tray.tools")
				.align("center")
				.child(
					ui::text(vec![Span::new("/").style("dim"), Span::new(tools.to_string())])
						.key("n")
						.wrap("none"),
				)
				.child(ui::icon("gear").key("icon").tone("muted")),
		);
	}
	let doing = doing(agent, cx.cwd);
	let said = doing.text();
	let call = match &doing {
		Doing::Call(name, subject) => {
			let mut spans = vec![Span::new(name.as_str()).style("strong")];
			if !subject.is_empty() {
				spans.push(Span::new(format!(" {subject}")));
			}
			ui::text(spans)
		},
		Doing::Text(text) => ui::text(text.as_ref()),
	};
	let mut card = ui::col()
		.key(tool.id.as_str())
		.role("omp.tray.card")
		.prop("item", "agent")
		.prop("ref", agent.name)
		.prop("status", status)
		.prop("acted", agent.acted())
		.prop("actions", json!({ "menu": menu(cx, agent) }))
		.tone(tone)
		.aria(format!("{}, {status}, {said}", agent.name))
		.child(head)
		.child(
			ui::row()
				.key("doing")
				.role("omp.tray.doing")
				.gap("sm")
				.align("center")
				.child(
					call
						.key("call")
						.role("omp.tray.call")
						.grow(1.0)
						.wrap("none")
						.truncate("end"),
				),
		);
	let (model, used) = (model(tool), used(agent));
	if model.is_some() || used.is_some() {
		let mut meta = ui::row()
			.key("meta")
			.role("omp.tray.meta")
			.gap("sm")
			.align("center")
			.child(
				ui::text(model.unwrap_or_default())
					.key("model")
					.role("omp.tray.model")
					.grow(1.0)
					.wrap("none")
					.truncate("end"),
			);
		if let Some(used) = used {
			meta = meta.child(
				ui::text(used)
					.key("stats")
					.role("omp.tray.stats")
					.wrap("none"),
			);
		}
		card = card.child(meta);
	}
	if tool.status == ToolStatus::Error {
		card = card.child(
			ui::text(said)
				.key("why")
				.role("omp.tray.why")
				.tone("error")
				.wrap("none")
				.truncate("end"),
		);
	}
	// Its conversation, which ends in what it reports.
	let opens = match tool.status {
		ToolStatus::Done => Some(tr!("view_dock.agent_result")),
		ToolStatus::Error => Some(tr!("view_dock.agent_log")),
		_ => None,
	};
	if let Some(label) = opens {
		card = card.child(
			ui::row()
				.key("acts")
				.role("omp.tray.acts")
				.gap("xs")
				.align("center")
				.child(
					ui::button(label.into_owned())
						.key("thread")
						.prop("size", "sm")
						.actions(Actions::new().click(format!("tray.thread={}", agent.name)))
						.on_click(act(Act::Open, agent.name)),
				),
		);
	}
	card.into()
}

/// The card of a background command.
fn job_card(job: &Job<'_>, now: u64) -> Node<Msg> {
	let (status, tone) = state(job.status);
	let menu = if job.stoppable {
		vec![item("tray.stop", job.call, &tr!("overlays_roster.stop"), "stop", true)]
	} else if job.status.settled() {
		vec![item("tray.dismiss", job.call, &tr!("subagents.dismiss"), "x", false)]
	} else {
		Vec::new()
	};
	let last = job
		.output
		.trim_end()
		.lines()
		.next_back()
		.unwrap_or_default();
	let mut out = ui::text(line(last))
		.key("out")
		.role("omp.tray.out")
		.wrap("none");
	if job.status == ToolStatus::Error {
		out = out.tone("error");
	}
	ui::col()
		.key(format!("job:{}", job.call))
		.role("omp.tray.card")
		.prop("item", "job")
		.prop("ref", job.call)
		.prop("status", status)
		.prop("actions", json!({ "menu": menu }))
		.tone(tone)
		.aria(format!("{}, {status}, {}", job.name, line(last)))
		.child(
			ui::row()
				.key("head")
				.role("omp.tray.head")
				.gap("xs")
				.align("center")
				.child(dot(tone))
				.child(
					ui::text(line(&job.name))
						.key("name")
						.role("omp.tray.name")
						.grow(1.0)
						.wrap("none")
						.truncate("end"),
				)
				.child(clock(job.started, job.took, now)),
		)
		.child(out)
		.into()
}

/// The closer look at a background command: the end of what it printed.
fn look_job(job: &Job<'_>, now: u64) -> Node<Msg> {
	let (_, tone) = state(job.status);
	let mut head = ui::row()
		.key("head")
		.role("omp.tray.peek.head")
		.gap("xs")
		.align("center")
		.child(dot(tone))
		.child(
			ui::text(line(&job.name))
				.key("name")
				.role("omp.tray.name")
				.wrap("none")
				.truncate("end"),
		)
		.child(
			ui::text(line(job.command))
				.key("meta")
				.role("omp.tray.peek.meta")
				.grow(1.0)
				.wrap("none")
				.truncate("end"),
		)
		.child(clock(job.started, job.took, now))
		.child(
			ui::button(tr!("subagents.open").into_owned())
				.key("open")
				.prop("size", "sm")
				.tone("accent")
				.actions(Actions::new().click(format!("tray.open={}", job.call)))
				.on_click(act(Act::Open, job.call)),
		);
	if job.stoppable {
		head = head.child(
			ui::button(tr!("overlays_roster.stop").into_owned())
				.key("stop")
				.prop("size", "sm")
				.tone("error")
				.actions(Actions::new().click(format!("tray.stop={}", job.call)))
				.on_click(act(Act::Stop, job.call)),
		);
	}
	ui::col()
		.key("peek")
		.role("omp.tray.peek")
		.prop("ref", job.call)
		.child(head.child(close()))
		.child(
			ui::text(job.output.trim_end())
				.key("out")
				.role("omp.tray.out")
				.wrap("none"),
		)
		.into()
}

/// The card standing for the finished subagents.
fn done_card(done: &[Observed<'_>]) -> Node<Msg> {
	let title = tr!("subagents.finished", count = done.len());
	let mut names = done
		.iter()
		.take(3)
		.map(|a| a.name)
		.collect::<Vec<_>>()
		.join(", ");
	if done.len() > 3 {
		let _ = write!(names, " +{}", done.len() - 3);
	}
	let mut head = ui::row()
		.key("head")
		.role("omp.tray.head")
		.align("center")
		.gap("xs")
		.child(dot("success"))
		.child(
			ui::text(title.as_str())
				.key("name")
				.role("omp.tray.name")
				.grow(1.0)
				.wrap("none")
				.truncate("end"),
		);
	let unseen = done.iter().filter(|a| a.unread()).count();
	if unseen > 0 {
		head = head.child(unread(unseen));
	}
	ui::col()
		.key(DONE)
		.role("omp.tray.card")
		.prop("item", "done")
		.prop("ref", DONE)
		.prop("status", "done")
		.prop("count", done.len())
		.prop(
			"actions",
			json!({ "menu": [item("tray.dismiss_all", "", &tr!("subagents.dismiss_all"), "x", false)] }),
		)
		.tone("success")
		.aria(format!("{title}: {names}"))
		.child(head)
		.child(
			ui::text(names)
				.key("doing")
				.role("omp.tray.doing")
				.wrap("none")
				.truncate("end"),
		)
		.into()
}

/// The way out of a closer look.
fn close() -> Node<Msg> {
	ui::button("")
		.key("close")
		.prop("size", "sm")
		.prop("icon", "x")
		.aria(tr!("overlays_roster.close").into_owned())
		.title(tr!("overlays_roster.close").into_owned())
		.actions(Actions::new().click("tray.peek="))
		.on_click(act(Act::Peek, ""))
		.into()
}

/// `sonnet · 12 tools · 34K tokens`: what is known of a run beside its time.
pub(crate) fn facts(agent: Observed<'_>) -> Vec<String> {
	let spent = agent.spent();
	let mut facts: Vec<String> = model(agent.tool).into_iter().collect();
	if let Some(turns) = ChildRun::from_meta(&agent.tool.meta).and_then(|run| run.turns) {
		facts.push(tr!("subagents.turns", count = turns));
	}
	if let Some(tools) = spent.tools {
		facts.push(tr!("counts.tools", count = usize::try_from(tools).unwrap_or(usize::MAX)));
	}
	if let Some(tokens) = spent.tokens {
		facts.push(tr!("subagents.tokens", count = compact(tokens)));
	}
	if let Some((used, size)) = spent.context {
		facts.push(format!("{} / {}", compact(used), compact(size)));
	}
	facts
}

/// The closer look at `agent`: its task, its latest steps and how they went.
fn look(cx: &Tray<'_>, agent: Observed<'_>) -> Node<Msg> {
	let tool = agent.tool;
	let (_, tone) = state(tool.status);
	let name = agent.name;
	let button = |key: &'static str, label: Cow<'static, str>, wire: &str, what: Act| {
		ui::button(label.into_owned())
			.key(key)
			.prop("size", "sm")
			.actions(Actions::new().click(format!("{wire}={name}")))
			.on_click(act(what, name))
	};
	let mut head = ui::row()
		.key("head")
		.role("omp.tray.peek.head")
		.gap("xs")
		.align("center")
		.child(dot(tone))
		.child(
			ui::text(name)
				.key("name")
				.role("omp.tray.name")
				.wrap("none")
				.truncate("end"),
		)
		.child(
			ui::text(facts(agent).join(" · "))
				.key("meta")
				.role("omp.tray.peek.meta")
				.grow(1.0)
				.wrap("none")
				.truncate("end"),
		)
		.child(clock(tool.started, tool.took, cx.now))
		.child(button("open", tr!("subagents.open"), "tray.open", Act::Open).tone("accent"));
	if cx.reach.reaches(agent) {
		head = head.child(button("message", tr!("subagents.message"), "agent.steer", Act::Message));
	}
	if agent.stoppable() {
		head = head
			.child(button("stop", tr!("overlays_roster.stop"), "tray.stop", Act::Stop).tone("error"));
	}
	let mut look = ui::col()
		.key("peek")
		.role("omp.tray.peek")
		.prop("ref", name)
		.child(head.child(close()));
	let task = match line(agent.task()) {
		"" => line(agent.activity()),
		task => task,
	};
	if !task.is_empty() {
		look = look.child(
			ui::text(task)
				.key("task")
				.role("omp.tray.peek.task")
				.wrap("none")
				.truncate("end"),
		);
	}
	let steps = agent.latest(STEPS);
	let mut tail = ui::col().key("tail").role("omp.tray.tail");
	for (i, call) in steps.iter().enumerate() {
		let (tool, text) = agents::step(call, cx.cwd);
		let mut row = ui::row()
			.key(format!("ev{i}"))
			.role("omp.tray.ev")
			.prop("state", agents::step_state(call.status))
			.gap("xs")
			.align("center")
			.child(
				ui::text(tool.as_ref())
					.key("tool")
					.role("omp.tray.ev.tool")
					.wrap("none"),
			)
			.child(
				ui::text(text)
					.key("text")
					.role("omp.tray.ev.text")
					.wrap("none")
					.truncate("end"),
			);
		if !call.status.settled() {
			row = row.child(clock(call.started, call.took, cx.now));
		}
		tail = tail.child(row);
	}
	// What it ended with, or says while it calls nothing.
	if tool.status.settled() || steps.last().is_none_or(|call| call.status.settled()) {
		let said = doing(agent, cx.cwd).text();
		if !said.is_empty() && said != task {
			tail = tail.child(
				ui::row()
					.key("said")
					.role("omp.tray.ev")
					.prop("state", agents::step_state(tool.status))
					.gap("xs")
					.align("center")
					.child(
						ui::text(tr!("subagents.said").into_owned())
							.key("tool")
							.role("omp.tray.ev.tool")
							.wrap("none"),
					)
					.child(
						ui::text(said)
							.key("text")
							.role("omp.tray.ev.text")
							.wrap("none")
							.truncate("end"),
					),
			);
		}
	}
	look.child(tail).into()
}

/// The closer look at the finished subagents, the latest first.
fn look_done(cx: &Tray<'_>, done: &[Observed<'_>]) -> Node<Msg> {
	let title = tr!("subagents.finished", count = done.len());
	let head = ui::row()
		.key("head")
		.role("omp.tray.peek.head")
		.gap("xs")
		.align("center")
		.child(dot("success"))
		.child(
			ui::text(title)
				.key("name")
				.role("omp.tray.name")
				.grow(1.0)
				.wrap("none")
				.truncate("end"),
		)
		.child(close());
	let mut list = ui::col().key("done").role("omp.tray.done");
	for agent in done.iter().take(LISTED) {
		let (status, tone) = state(agent.tool.status);
		let mut facts = facts(*agent);
		if let Some(took) = agent.tool.took {
			facts.push(duration(took));
		}
		let said = doing(*agent, cx.cwd).text();
		list = list.child(
			ui::row()
				.key(agent.tool.id.as_str())
				.role("omp.tray.done.item")
				.prop("ref", agent.name)
				.prop("status", status)
				.aria(format!("{}, {status}, {said}", agent.name))
				.gap("sm")
				.align("center")
				.actions(Actions::new().click(format!("tray.open={}", agent.name)))
				.on_click(act(Act::Open, agent.name))
				.child(dot(tone))
				.child(
					ui::text(agent.name)
						.key("name")
						.role("omp.tray.name")
						.wrap("none")
						.truncate("end"),
				)
				.child(
					ui::text(facts.join(" · "))
						.key("meta")
						.role("omp.tray.meta")
						.wrap("none"),
				)
				.child(
					ui::text(said)
						.key("line")
						.role("omp.tray.line")
						.wrap("none")
						.truncate("end"),
				),
		);
	}
	if done.len() > LISTED {
		list = list.child(
			ui::text(tr!("subagents.earlier", count = done.len() - LISTED))
				.key("more")
				.role("omp.tray.done.more")
				.wrap("none"),
		);
	}
	ui::col()
		.key("peek")
		.role("omp.tray.peek")
		.prop("ref", DONE)
		.child(head)
		.child(list)
		.into()
}

/// The caption over a subagent's conversation: the subagents it runs under,
/// each a way to that one, its name, how a message reaches it, and the way
/// back. The tray's MAIN bar dispatches the same exit.
pub(super) fn header(agent: Observed<'_>, reach: Reach) -> Node<Msg> {
	let mut row = ui::row()
		.key("focus")
		.role("omp.composer.focus")
		.gap("xs")
		.align("center")
		.child(ui::icon("eye").key("eye"))
		.child(
			ui::row()
				.key("task")
				.align("center")
				.gap("xs")
				.on_click(Msg::Dock(Action::Task(agent.tool.id.clone())))
				.child(
					ui::text(tr!("view_tools_agents.task").into_owned())
						.key("label")
						.wrap("none"),
				)
				.child(ui::icon("chevron-right").key("arrow").tone("muted")),
		);
	for (depth, name) in agent.above().into_iter().enumerate() {
		row = row.child(
			ui::text(name)
				.key(format!("crumb{depth}"))
				.role("omp.composer.crumb")
				.wrap("none")
				.actions(Actions::new().click(format!("focus:{name}")))
				.on_click(act(Act::Open, name)),
		);
	}
	row = row.child(
		ui::text(agent.name)
			.key("agent")
			.role("omp.composer.agent")
			.wrap("none")
			.truncate("end"),
	);
	if !reach.reaches(agent) {
		let mode = tr!("view_dock.read_only").into_owned();
		row = row.child(ui::text(mode).key("mode").wrap("none"));
	}
	row.child(
		ui::row()
			.key("exit")
			.role("omp.composer.exit")
			.gap("xs")
			.align("center")
			.actions(Actions::new().click("focus:Main"))
			.on_click(Msg::Dock(Action::Back))
			.child(ui::kbd(["escape"]).key("key"))
			.child(ui::text(tr!("overlays_auth.back").into_owned()).key("back")),
	)
	.into()
}
