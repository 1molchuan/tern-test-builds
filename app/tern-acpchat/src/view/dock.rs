//! The `dock` region (← Hermes `view/dock.tsx`), top to bottom as omp's:
//! the running-subagents pill, the steering and queued prompts, the working
//! row while a turn runs, and the composer (`omp.editor`) with its
//! context meter, attachment chips, the model chip (the thought level's
//! ring folded in) and mode chip, the session cost, and Send / Stop.
//! Roles match omp's so
//! Tern's composer styles apply.

use std::{
	ops::Range,
	path::{Path, PathBuf},
	time::Instant,
};

use serde_json::{Value, json};
use stencil_acp::{
	acp,
	ext::{AuthKind, AuthStatus, LimitStatus, RateLimit},
};
use tern_sdk::{
	Node,
	ui::{self, Actions},
	wire::Edit,
};

use crate::{
	BarFact,
	composer::{Attachment, Composer, Folded, Preview, image_label, media_kind},
	config::{self, Kind},
	model::Try,
	msg::Msg,
	transcript::{Cost, Limits, Observed, Transcript},
	view::{
		self, TerminalLookup, compact,
		tray::{Act, Job, Reach, Tray},
	},
};

/// A prompt waiting to be sent, with the images pasted for it.
#[derive(Clone, Debug)]
pub struct Queued {
	/// What the user wrote.
	pub text:        String,
	/// The images it carries.
	pub attachments: Vec<Attachment>,
	/// When it reaches the agent.
	pub delivery:    Delivery,
	/// An interrupt waiting for a command to run, or the command itself.
	pub held:        bool,
	/// What the chat sends of its own with it; `None`: the user's words alone.
	pub own:         Option<Own>,
}

/// What the chat itself sends the agent: with a prompt of the user's, or as a
/// turn of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Own {
	/// What the model alone reads ahead of the text.
	pub note:  Option<String>,
	/// The turn it starts has no card of the user's and is labelled this:
	/// the chat, not the user, asked for it.
	pub label: Option<String>,
}

impl Queued {
	/// A prompt of `text` that interrupts, with what the chat sends of its
	/// `own`.
	pub const fn own(text: String, own: Own) -> Self {
		Self {
			text,
			attachments: Vec::new(),
			delivery: Delivery::Interrupt,
			held: false,
			own: Some(own),
		}
	}

	/// What the model alone reads ahead of its text.
	pub fn note(&self) -> Option<&str> {
		self.own.as_ref()?.note.as_deref()
	}

	/// Whether it is the user's to see waiting and to take back: neither a
	/// wake nor a turn the chat asks for itself.
	pub fn users(&self) -> bool {
		tern_mentions::wake(&self.text).is_none()
			&& self.own.as_ref().is_none_or(|own| own.label.is_none())
	}
}

/// When a prompt submitted while a turn runs reaches the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
	/// Ctrl+Enter: now. The agent takes it into the turn as a steer when it can,
	/// else the turn stops and the prompt goes next. A command the agent
	/// can't run from a steer waits for the turn to end instead, as does what
	/// follows it.
	Interrupt,
	/// Enter, Send or Ctrl+Q: once the turn ends, behind every prompt that
	/// interrupts it.
	FollowUp,
}

/// What a dock node asks of the app.
#[derive(Clone, Debug)]
pub enum Action {
	/// Native editing replaced a range of the composer's text.
	Edit(Edit),
	/// Undo in the composer.
	Undo,
	/// Tern submitted this text through the composer (`send`).
	Send(String),
	/// The Send button.
	Submit,
	/// Stop the turn.
	Stop,
	/// Open the model switcher.
	Model,
	/// Step the thought level.
	Effort,
	/// Set the thought level to this one, by omp's name (`thinking.set`).
	SetEffort(String),
	/// Open the mode picker.
	Mode,
	/// Open the agent's session settings.
	Config,
	/// Open `/context`.
	Context,
	/// Open `/usage`.
	Usage,
	/// Open `/session`.
	Session,
	/// Pull the last queued prompt back into the composer.
	Unqueue,
	/// Remove attachment `.0`.
	Detach(u64),
	/// Attachment `.0` was drawn on: its new picture.
	Redraw(u64, Value),
	/// The text of folded paste `.0` was edited.
	Paste(usize, String),
	/// Remove the image file the draft names.
	Unname(PathBuf),
	/// The image file the draft names was drawn on: the picture goes in its
	/// place.
	Draw(PathBuf, Value),
	/// Open the subagent roster.
	Agents,
	/// Show the Work Tape.
	Tape,
	/// Show the next pair of running commands.
	NextJobs,
	/// Open the transcript of this launch call.
	View(String),
	/// Reveal the launch in the main transcript.
	Task(String),
	/// Something on the tray, or a subagent's card: what the user does with
	/// the subagent of this name, or the command of this call.
	Tray(Act, String),
	/// Return to the parent's draft.
	Back,
	/// Move the chat to this folder, picked from Tern's folder chip
	/// (`session.move`).
	Move(PathBuf),
	/// Write the conversation to this file: the tab goes to another machine
	/// (`session.hand_over`).
	HandOver(PathBuf),
}

/// The encoded image and MIME type of a picture as Tern's annotator hands it
/// back (`{mime, data}`).
pub fn drawn(value: &Value) -> Option<(Vec<u8>, String)> {
	let field = |key: &str| value.get(key).and_then(Value::as_str);
	let data = stencil_encoding::base64::decode_forgiving(field("data")?.as_bytes()).ok()?;
	Some((data, field("mime")?.to_owned()))
}

/// The working row's state.
pub struct Busy<'a> {
	/// What the agent is doing.
	pub label: &'a str,
	/// When the turn started.
	pub since: Instant,
	/// Ms the model has kept the turn waiting, once something came of it.
	pub wait:  Option<i64>,
	/// The failure the agent waits after to try again, in place of the rest.
	pub retry: Option<&'a Try>,
}

/// What the dock shows.
pub struct Dock<'a> {
	/// The composer.
	pub composer:    &'a Composer,
	/// The placeholder (the session's title when named, else the ask hint).
	pub placeholder: ui::Text,
	/// Whether Tern may submit through the composer.
	pub sendable:    bool,
	/// Why it can take none until the user does something
	/// (`startError` on the editor).
	pub failure:     Option<&'a str>,
	/// The working row, while a turn runs.
	pub busy:        Option<Busy<'a>>,
	/// Prompts waiting for the turn to end.
	pub queued:      &'a [Queued],
	/// The steer sent into the running turn, not yet answered.
	pub steering:    Option<&'a str>,
	/// Who the agent is signed in as, when it said.
	pub account:     Option<&'a AuthStatus>,
	/// The parent, whose subagents stay accessible in a child.
	pub transcript:  &'a Transcript,
	/// The account's usage limits the dock shows.
	pub limits:      &'a Limits,
	/// The host can display a live tray above the composer.
	pub tray:        bool,
	/// The output of a terminal Tern runs for the agent.
	pub terminal:    TerminalLookup<'a>,
	/// The subagent being viewed, if any.
	pub child:       Option<Observed<'a>>,
	/// The message being written to that subagent.
	pub aside:       Option<&'a Composer>,
	/// How a message reaches a subagent.
	pub reach:       Reach,
	/// The tray card the user looks closer at, by its `ref`.
	pub peek:        Option<&'a str>,
	/// The background commands the tray shows.
	pub jobs:        &'a [Job<'a>],
	/// The chat's folder.
	pub cwd:         &'a Path,
	/// Wall-clock time for the tray's elapsed clocks.
	pub now:         u64,
	/// The model chip's text.
	pub model:       &'a str,
	/// The thought level, when the agent has one: the ring draws its value,
	/// the tooltip says its name.
	pub effort:      Option<&'a acp::SessionConfigSelectOption>,
	/// The mode's name, when there are two or more.
	pub mode:        Option<&'a str>,
	/// Context tokens used and the window, when known.
	pub context:     Option<(u64, u64)>,
	/// What the session cost so far, in its currency.
	pub cost:        Option<&'a Cost>,
	/// The completion's ghost text.
	pub ghost:       &'a str,
	/// The composer folds to its one row: a docked question over it holds
	/// the keys.
	pub folded:      bool,
	/// The draft is a shell command; whether its output stays the user's.
	pub shell:       Option<bool>,
	/// The facts the bar shows, in order.
	pub facts:       &'a [BarFact],
	/// What the draft mentions, in bytes: files, folders and agents.
	pub mentions:    &'a [Range<usize>],
	/// The image files the draft names, with their thumbnails.
	pub typed:       &'a [(PathBuf, Preview)],
}

/// The message dock nodes send.
const fn msg(action: Action) -> Msg {
	Msg::Dock(action)
}

/// The `dock` region's nodes: the agents pill, the queue, the working row
/// and the composer's column: the `dialog` (a docked question) over the
/// composer. The status line under the pill stays (empty) while subagents
/// outlive the turn, so the pill never sits on the composer's top edge,
/// where the context meter's labels are.
pub fn nodes(cx: &Dock<'_>, dialog: Option<Node<Msg>>) -> Vec<Node<Msg>> {
	let mut nodes = Vec::new();
	let observed = cx.transcript.observed().next().is_some();
	let tray = cx.tray && (observed || !cx.jobs.is_empty());
	let running = cx.transcript.running_subagents();
	// Those with a card of their own on the tray need no row, nor does what a
	// subagent waits for, which its card tells.
	let on_tray = |job: &crate::model::Tool| {
		cx.jobs.iter().any(|card| card.call == job.id)
			|| job.parent.as_ref().is_some_and(|parent| {
				cx.transcript
					.observed()
					.any(|agent| agent.tool.id == *parent)
			})
	};
	let mut jobs = cx.transcript.jobs().filter(|job| !tray || !on_tray(job));
	let first = jobs.next();
	let second = jobs.next();
	let count = usize::from(first.is_some()) + usize::from(second.is_some()) + jobs.count();
	let carded = if tray {
		cx.jobs.iter().filter(|job| !job.status.settled()).count()
	} else {
		0
	};
	let show_agents = !tray && (running > 0 || observed);
	if show_agents || first.is_some() {
		nodes.push(counters(show_agents.then_some(running), first, count));
	}
	if cx.child.is_none() && (!cx.queued.is_empty() || cx.steering.is_some()) {
		nodes.push(queue(cx.steering, cx.queued));
	}
	let plan = super::tools::todo::hud(cx.transcript, cx.child);
	if cx.busy.is_some()
		|| running > 0
		|| observed
		|| first.is_some()
		|| carded > 0
		|| plan.is_some()
	{
		let mut status = ui::col().key("hud").role("omp.hud.status");
		if cx.child.is_none()
			&& let Some(busy) = &cx.busy
		{
			status = status.child(working(busy, cx.now));
		} else if cx.child.is_none() && (running > 0 || count + carded > 0) {
			status = status.child(background(running, count + carded));
		}
		if tray || first.is_some() || plan.is_some() {
			let mut activity = ui::row()
				.key("activity")
				.role("omp.hud.activity")
				.align("center")
				.child(status);
			if let Some(plan) = plan {
				activity = activity.child(plan);
			}
			nodes.push(activity.into());
		} else {
			nodes.push(status.into());
		}
	}
	if let Some(first) = first {
		let mut list = ui::col().key("jobs").role("omp.hud.jobs");
		let hook = cx.child.is_none() && cx.busy.is_some();
		for job in [Some(first), second].into_iter().flatten() {
			list = list.child(job_row(job, cx, hook));
		}
		if count > 2 {
			let mut more = ui::row()
				.key("more")
				.role("omp.hud.job.more")
				.align("center");
			if hook {
				more = more.child(ui::row().key("hook").role("omp.hud.job.hook"));
			}
			list = list.child(
				more
					.on_click(msg(Action::NextJobs))
					.child(ui::text(format!("+{}", count - 2)).key("count"))
					.child(ui::icon("chevron-right").key("next")),
			);
		}
		nodes.push(list.into());
	}
	if tray {
		nodes.push(super::tray::node(&Tray {
			transcript: cx.transcript,
			cwd:        cx.cwd,
			now:        cx.now,
			peek:       cx.peek,
			viewing:    cx.child.map(|child| child.name),
			reach:      cx.reach,
			jobs:       cx.jobs,
		}));
	}
	nodes.push(column(cx, dialog));
	nodes
}

/// The composer's column (a layout transition, so the dialog fades in over
/// the composer and, answered, sinks back into it): the question the agent
/// waits on in `omp.dock.dialog`, then the composer. A question is put aside
/// with its own Hide ([`crate::overlay::hide_button`]), which gives the
/// composer the keys, so the view's collapse of docked questions stays off.
fn column(cx: &Dock<'_>, dialog: Option<Node<Msg>>) -> Node<Msg> {
	let mut col = ui::col().key("composer").transition(ui::Transition::Layout);
	if let Some(dialog) = dialog {
		col = col.child(
			ui::col()
				.key("dialog")
				.role("omp.dock.dialog")
				.motion_key("dialog")
				.prop("collapses", false)
				.child(dialog),
		);
	}
	col.child(composer(cx)).into()
}

/// The agents segment opens the roster; the terminal opens the first
/// command or pages through the jobs when more than two are running.
fn counters(agents: Option<usize>, job: Option<&crate::model::Tool>, jobs: usize) -> Node<Msg> {
	let mut pill = ui::row()
		.align("center")
		.key("running")
		.role("omp.hud.pill");
	if let Some(count) = agents {
		let label = if count == 0 {
			stencil_i18n::tr!("overlays_roster.agents").into_owned()
		} else {
			stencil_i18n::tr!("view_dock.running_agents", count = count)
		};
		pill = pill.child(
			ui::row()
				.align("center")
				.gap("xs")
				.key("agents")
				.role("omp.hud.seg")
				.title(label.clone())
				.aria(label)
				.actions(Actions::new().click("agents.open"))
				.on_click(msg(Action::Agents))
				.child(ui::icon("users").key("icon").tone("accent"))
				.child(
					ui::text(count.to_string())
						.key("count")
						.hidden(count == 0)
						.wrap("none"),
				),
		);
	}
	if let Some(job) = job {
		let action = if jobs > 2 {
			Action::NextJobs
		} else {
			Action::Task(job.id.clone())
		};
		let label = format!("{} · {jobs}", stencil_i18n::tr!("view_tools_shell.running"));
		pill = pill.child(
			ui::row()
				.align("center")
				.key("processes")
				.role("omp.hud.seg")
				.aria(label.clone())
				.title(label)
				.on_click(msg(action))
				.child(ui::icon("terminal").key("icon").tone("accent"))
				.child(ui::text(jobs.to_string()).key("count").wrap("none")),
		);
	}
	ui::row()
		.justify("end")
		.key("agents-hud")
		.role("omp.hud")
		.child(pill)
		.into()
}

/// The last `count` lines command `tool` wrote, without empty ones; of a line
/// written over (a progress bar), what it shows now.
pub fn last_lines(tool: &crate::model::Tool, terminal: TerminalLookup<'_>, count: usize) -> String {
	let last = |output: &str| {
		let mut lines: Vec<String> = output
			.rsplit('\n')
			.filter_map(|line| line.trim_end().rsplit('\r').next())
			.map(|line| plain(&line[..line.floor_char_boundary(400)]))
			.filter(|line| !line.trim().is_empty())
			.take(count)
			.collect();
		lines.reverse();
		lines.join("\n")
	};
	if let Some((output, ..)) = tool.terminals().find_map(terminal) {
		return last(&output);
	}
	match &tool.term {
		Some(term) if let Some(tail) = &term.tail => last(tail),
		// What streams of a command that writes to a file only says where.
		Some(term) if tool.output_path().is_none() => last(&term.output),
		_ => String::new(),
	}
}

/// `text` without terminal control sequences.
fn plain(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut chars = text.chars();
	while let Some(c) = chars.next() {
		if c != '\u{1b}' {
			if !c.is_control() {
				out.push(c);
			}
			continue;
		}
		match chars.next() {
			Some('[') => {
				chars.find(|c| matches!(c, '@'..='~'));
			},
			Some(']') => {
				chars.find(|c| matches!(c, '\u{7}' | '\u{1b}'));
			},
			_ => {},
		}
	}
	out
}

fn job_row(tool: &crate::model::Tool, cx: &Dock<'_>, hook: bool) -> Node<Msg> {
	let mut row = ui::row()
		.key(super::tools::key(&tool.id))
		.role("omp.hud.job")
		.align("center")
		.on_click(msg(Action::Task(tool.id.clone())));
	if hook {
		row = row.child(ui::row().key("hook").role("omp.hud.job.hook"));
	}
	row.child(ui::row().key("dot").role("omp.hud.job.dot"))
		.child(
			ui::text(tool.command_name())
				.key("name")
				.role("omp.hud.job.name")
				.shrink(1.0)
				.truncate("end")
				.wrap("none"),
		)
		.child(
			ui::text(ui::span(last_lines(tool, cx.terminal, 1).trim_start()).style("dim"))
				.key("tail")
				.role("omp.hud.job.tail")
				.grow(1.0)
				.shrink(1.0)
				.truncate("end")
				.wrap("none"),
		)
		.child(
			ui::elapsed()
				.key("time")
				.role("omp.hud.job.time")
				.age(age(cx.now, tool.started))
				.format("short"),
		)
		.into()
}

/// Ms from `then` to `now` (or, when `then` is ahead, back to it) as an
/// `elapsed` takes them: negative counts down.
fn age(now: u64, then: u64) -> i64 {
	let ms = i128::from(now) - i128::from(then);
	i64::try_from(ms).unwrap_or(i64::MAX)
}

/// What shimmers in the working row.
fn shimmer(label: &str) -> ui::Shimmer<Msg> {
	ui::shimmer(ui::span(label).style("muted"))
		.key("label")
		.mode("classic")
		.prop("palette", serde_json::json!({"high": "accent", "low": "dim", "mid": "muted"}))
		.role("omp.working.label")
}

/// The working row's place while the agent rests and subagents or commands
/// run on: how many.
fn background(agents: usize, commands: usize) -> Node<Msg> {
	let said = match (agents, commands) {
		(agents, 0) => stencil_i18n::tr!("view_dock.agents_in_background", count = agents),
		(0, commands) => stencil_i18n::tr!("view_dock.commands_in_background", count = commands),
		_ => stencil_i18n::tr!("view_dock.both_in_background", agents = agents, commands = commands),
	};
	ui::row()
		.align("center")
		.gap("sm")
		.key("background")
		.role("omp.working")
		.child(ui::spinner().key("spinner").style("dots").tone("accent"))
		.child(
			ui::text(ui::span(said).style("muted"))
				.key("label")
				.role("omp.working.label")
				.wrap("none")
				.truncate("end"),
		)
		.into()
}

/// The working row: spinner, elapsed time, label and Stop. While the agent
/// waits to try a failed request again, omp's countdown: a ring running out
/// in the spinner's place, the time left, which try comes and Cancel.
fn working(busy: &Busy<'_>, now: u64) -> Node<Msg> {
	let mut row = ui::row()
		.align("center")
		.gap("sm")
		.key("working")
		.role("omp.working");
	let left = busy
		.retry
		.and_then(|retry| Some((retry, retry.until.filter(|&until| until > now)?)));
	row = match left {
		Some((retry, until)) => {
			let whole = until.saturating_sub(retry.at).max(1);
			row.child(
				ui::meter()
					.key("ring")
					.style("ring")
					.prop("size", "sm")
					.prop("value", (until - now) as f64 / whole as f64),
			)
			.child(
				ui::elapsed()
					.key("left")
					.age(age(now, until))
					.format("short"),
			)
		},
		None => row
			.child(
				ui::spinner()
					.key("spinner")
					.style("starburst")
					.tone("accent"),
			)
			.child(
				ui::elapsed()
					.key("elapsed")
					.since(busy.since)
					.format("short"),
			),
	};
	row = row
		.child(ui::text("·").key("sep").role("omp.working.sep"))
		.child(shimmer(busy.label));
	if let Some(wait) = busy.wait.filter(|_| busy.retry.is_none()) {
		row = row.child(ui::elapsed().key("wait").age(wait).format("short"));
	}
	let (stop, stop_title) = if busy.retry.is_some() {
		(stencil_i18n::tr!("overlays_auth.cancel"), stencil_i18n::tr!("view_dock.cancel_esc"))
	} else {
		(stencil_i18n::tr!("view_dock.stop"), stencil_i18n::tr!("view_dock.stop_esc"))
	};
	row.child(ui::row().grow(1.0).key("fill"))
		.child(
			ui::row()
				.align("center")
				.gap("xs")
				.key("stop")
				.role("omp.working.stop")
				.title(stop_title.into_owned())
				.on_click(msg(Action::Stop))
				.child(ui::kbd(["esc"]).key("k"))
				.child(ui::text(stop.into_owned()).key("t")),
		)
		.into()
}

/// The steer in flight then the queued prompts; once a prompt is queued, the
/// first pill holds Edit, which takes the last queued prompt back.
fn queue(steering: Option<&str>, queued: &[Queued]) -> Node<Msg> {
	let editable = queued.iter().any(Queued::users);
	let pills = steering
		.into_iter()
		.map(|t| (t, stencil_i18n::tr!("view_dock.steering").into_owned()))
		.chain(
			queued
				.iter()
				.filter(|q| q.users())
				.map(|q| (q.text.as_str(), stencil_i18n::tr!("view_dock.queued").into_owned())),
		)
		.filter(|(text, _)| tern_mentions::wake(text).is_none());
	ui::col()
		.gap("xs")
		.key("queue")
		.role("omp.queue")
		.children(pills.enumerate().map(|(i, (text, group))| {
			let flat = tern_mentions::visible(text)
				.split('\n')
				.map(str::trim)
				.collect::<Vec<_>>()
				.join(" ↵ ");
			let mut row = ui::row()
				.align("center")
				.gap("sm")
				.key(format!("q{i}"))
				.role("omp.queue.item")
				.title(group)
				.child(ui::icon("corner-down-right").key("icon"))
				.child(
					ui::text(flat)
						.grow(1.0)
						.key("text")
						.truncate("end")
						.wrap("none"),
				);
			if i == 0 && editable {
				row = row.child(
					ui::row()
						.align("center")
						.gap("xs")
						.key("edit")
						.role("omp.queue.edit")
						.title(stencil_i18n::tr!("view_dock.edit").into_owned())
						.on_click(msg(Action::Unqueue))
						.child(ui::kbd(["alt", "up"]).key("k"))
						.child(ui::text(stencil_i18n::tr!("view_dock.edit").into_owned()).key("t")),
				);
			}
			row
		}))
		.into()
}

/// The composer: meter, chips, editor and bar.
fn composer(cx: &Dock<'_>) -> Node<Msg> {
	let mut col = ui::col()
		.key("editor")
		.role(if cx.shell.is_some() {
			"omp.editor.bash"
		} else {
			"omp.editor"
		})
		.prop("composerPart", "composer")
		.prop("markdown", true)
		.prop("foldUnfocused", true)
		.on_action_with("session.move", |a| {
			let dir = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
			msg(Action::Move(PathBuf::from(dir)))
		})
		.on_action_with("session.hand_over", |a| {
			let file = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
			msg(Action::HandOver(PathBuf::from(file)))
		})
		.on_action("interrupt", msg(Action::Stop));
	if cx.folded {
		col = col.prop("folded", true);
	}
	for agent in cx.transcript.observed() {
		col =
			col.on_action(format!("focus:{}", agent.name), msg(Action::View(agent.tool.id.clone())));
	}
	if let Some(child) = cx.child {
		col = col.child(super::tray::header(child, cx.reach));
		if let Some(aside) = cx.aside.filter(|_| cx.reach.reaches(child)) {
			col = col.child(message_line(child.name, aside)).child(
				ui::row()
					.align("center")
					.justify("end")
					.key("bar")
					.role("omp.composer.bar")
					.prop("composerPart", "bar")
					.child(send()),
			);
		}
		return col.into();
	}
	if let Some((used, size)) = cx.context.filter(|(_, size)| *size > 0) {
		let share = used as f64 / size as f64;
		let percent = (share * 100.0).round();
		let mut title = stencil_i18n::tr!(
			"view_dock.context_used",
			percent = percent,
			used = compact(used),
			total = compact(size)
		);
		let mut meter = ui::meter()
			.key("context")
			.role("omp.composer.context")
			.style("bar")
			.prop("value", share)
			.label(format!("{percent}%"))
			.total(compact(size))
			.prop("thresholds", serde_json::json!({"warn": 0.6, "bad": 0.85}));
		let compacts = cx.transcript.session.compacts;
		if let Some(at) = compacts.and_then(|compacts| compacts.share(size)) {
			let what =
				stencil_i18n::tr!("view_dock.compacts_at", percent = (at * 100.0).round() as u64);
			title.push('\n');
			title.push_str(&what);
			meter = meter.prop(
				"marks",
				serde_json::json!([{"at": at, "icon": "context.compaction", "title": what}]),
			);
		}
		col = col.child(
			meter
				.prop("title", title)
				.actions(ui::Actions::new().click("status.context"))
				.on_click(msg(Action::Context)),
		);
	}
	// Pasted images keep their labels through edits. Paths follow them.
	let mut chips = Vec::new();
	let mut images = 0;
	let mut shown = Vec::new();
	for (_, number, id, image) in cx.composer.pictures() {
		// Copying an inline label can refer to one chip more than once.
		if shown.contains(&id) {
			continue;
		}
		shown.push(id);
		chips.push(attachment_chip(id, number - 1, image));
		images = images.max(number);
	}
	for (path, preview) in cx.typed {
		chips.push(named_chip(images, path, preview));
		images += 1;
	}
	for (id, attachment) in cx.composer.attachments() {
		chips.push(attachment_chip(*id, images, attachment));
		images += usize::from(matches!(attachment, Attachment::Image { .. }));
	}
	let mut pasted = Vec::new();
	for (_, paste) in cx.composer.pastes() {
		if !pasted.contains(&paste.id) {
			pasted.push(paste.id);
			chips.push(paste_chip(paste));
		}
	}
	col = col.child(
		ui::row()
			.gap("sm")
			.hidden(chips.is_empty())
			.key("chips")
			.role("omp.composer.chips")
			.prop("composerPart", "attachments")
			.wrap(true)
			.children(chips),
	);
	let mut editor = ui::editor()
		.key("input")
		.text(cx.composer.text.as_str())
		.cursor(cx.composer.cursor)
		.placeholder(cx.placeholder.clone())
		.sendable(cx.sendable)
		.prop("maxLines", 18)
		.prop("compose", true)
		.on_edit(|e| msg(Action::Edit(e.clone())))
		.on_undo(msg(Action::Undo))
		.on_send(|text| msg(Action::Send(text.to_owned())));
	if !cx.ghost.is_empty() {
		editor = editor.ghost(cx.ghost);
	}
	if let Some(failure) = cx.failure {
		editor = editor.prop("startError", failure);
	}
	let decor = decor(cx);
	if !decor.is_empty() {
		editor = editor.prop("decor", decor);
	}
	let mut line = ui::row()
		.align("start")
		.gap("sm")
		.key("line")
		.role("omp.composer.line")
		.prop("composerPart", "fold-row");
	if let Some(private) = cx.shell {
		editor = editor.lang("bash");
		let mut chip = ui::row()
			.key("mode")
			.role("omp.composer.mode")
			.gap("xs")
			.align("center")
			.child(
				ui::text(ui::span("bash").style("bashMode"))
					.key("t")
					.wrap("none"),
			);
		if private {
			chip = chip.child(ui::icon("eye-off").key("private"));
		}
		line = line.child(chip.title(if private {
			stencil_i18n::tr!("view_dock.shell_private").into_owned()
		} else {
			stencil_i18n::tr!("view_dock.shell").into_owned()
		}));
	}
	if let Some(vim) = cx.composer.vim() {
		editor = editor.mode(vim.label());
		if let Some(anchor) = vim.anchor() {
			editor = editor.anchor(utf16(&cx.composer.text, anchor));
		}
	}
	col = col.child(line.child(editor));
	col.child(bar(cx)).into()
}

/// The line a message to subagent `name` is written on.
fn message_line(name: &str, draft: &Composer) -> Node<Msg> {
	ui::row()
		.align("start")
		.gap("sm")
		.key("line")
		.role("omp.composer.line")
		.prop("composerPart", "fold-row")
		.child(
			ui::editor()
				.key("input")
				.text(draft.text.as_str())
				.cursor(draft.cursor)
				.placeholder(stencil_i18n::tr!("subagents.write_to", name = name))
				.sendable(true)
				.prop("maxLines", 18)
				.prop("compose", true)
				.on_edit(|e| msg(Action::Edit(e.clone())))
				.on_undo(msg(Action::Undo))
				.on_send(|text| msg(Action::Send(text.to_owned()))),
		)
		.into()
}

/// The Send button.
fn send() -> Node<Msg> {
	ui::kbd(["enter"])
		.key("send")
		.role("omp.composer.send")
		.title(stencil_i18n::tr!("view_dock.send").into_owned())
		.on_click(msg(Action::Submit))
		.into()
}

/// Byte offset `at` of `text` in UTF-16 units.
fn utf16(text: &str, at: usize) -> usize {
	text[..text.floor_char_boundary(at)]
		.chars()
		.map(char::len_utf16)
		.sum()
}

/// The draft's styled ranges: a command's hidden `!`, what it mentions, and
/// the labels of folded pastes, each one thing to the caret.
fn decor(cx: &Dock<'_>) -> Vec<Value> {
	let text = cx.composer.text.as_str();
	let at = |byte: usize| utf16(text, byte);
	let mut decor = Vec::new();
	if let Some(private) = cx.shell {
		let from = text.len() - text.trim_start().len();
		let marks = from + 1 + usize::from(private);
		let to = marks + usize::from(text[marks..].starts_with(' '));
		decor.push(json!({"from": at(from), "to": at(to), "s": "hide"}));
	} else {
		decor.extend(cx.mentions.iter().map(|r| {
			let mut mark = json!({"from": at(r.start), "to": at(r.end), "s": "accent strong"});
			let token = &text[r.clone()];
			if token.starts_with(['#', '＃']) && !token.ends_with(']') {
				mark["s"] = json!("accent strong agent");
				mark["atom"] = json!(true);
			}
			mark
		}));
	}
	decor.extend(cx.composer.pictures().map(|(r, _, _, image)| {
		let mut mark = json!({
			"from": at(r.start), "to": at(r.end), "s": "accent strong", "atom": true,
		});
		if let Attachment::Image { preview: Some(preview), .. } = image {
			mark["blob"] = json!(preview.blob);
		}
		mark
	}));
	decor.extend(cx.composer.pastes().map(|(r, paste)| {
		json!({
			"from": at(r.start), "to": at(r.end), "s": "accent strong", "atom": true,
			"plain": paste.text, "richAtom": {"type": "paste"},
		})
	}));
	decor
}

/// A folded paste: its first lines and how long it is. A click opens its
/// text in Tern's editor, which hands back what it was changed to.
fn paste_chip(paste: &Folded) -> Node<Msg> {
	let id = paste.id;
	let lines = paste.text.lines().count();
	let first: Vec<&str> = paste
		.text
		.lines()
		.take(4)
		.map(|line| &line[..line.floor_char_boundary(80)])
		.collect();
	ui::card()
		.key(format!("paste{id}"))
		.role("omp.composer.chip")
		.tone("accent")
		.prop("kind", "paste")
		.actions(Actions::new().click("edit"))
		.head(ui::span(paste.label()).style("strong"))
		.on_change(move |change| {
			let text = change.value.as_str().unwrap_or_default();
			msg(Action::Paste(id, text.to_owned()))
		})
		.child(
			ui::text(ui::span(first.join("\n")).style("muted"))
				.key("text")
				.wrap("none")
				.prop("lines", 4),
		)
		.child(
			ui::text(
				ui::span(stencil_i18n::tr!("view_dock.pasted_lines", count = lines)).style("dim"),
			)
			.key("size")
			.wrap("none"),
		)
		.into()
}

/// An image file the draft names: its thumbnail, as a pasted image's.
fn named_chip(index: usize, path: &Path, preview: &Preview) -> Node<Msg> {
	let (remove, draw) = (path.to_owned(), path.to_owned());
	let picture = picture(index, preview)
		.on_change(move |change| msg(Action::Draw(draw.clone(), change.value.clone())));
	let name = path.file_name().unwrap_or_default().to_string_lossy();
	image_card(format!("named:{}", path.display()), index, picture, &name)
		.end(remove_image(Action::Unname(remove)))
		.into()
}

/// A thumbnail in the composer: a click opens it in Tern's annotator, whose
/// result comes back as the node's `change`.
fn picture(index: usize, preview: &Preview) -> ui::Image<Msg> {
	let mut picture = ui::image()
		.key("picture")
		.blob(preview.blob.as_str())
		.prop("alt", stencil_i18n::tr!("view_dock.image_number", number = index + 1))
		.title(stencil_i18n::tr!("view_dock.annotate").into_owned())
		.actions(Actions::new().click("annotate"));
	if let Some((w, h)) = preview.size {
		picture = picture.prop("w", w).prop("h", h);
	}
	picture
}

/// The card of image `index` in the composer.
fn image_card(key: String, index: usize, picture: ui::Image<Msg>, caption: &str) -> ui::Card<Msg> {
	ui::card()
		.key(key)
		.role("omp.composer.chip")
		.prop("kind", "image")
		.head(image_label(index + 1))
		.child(picture)
		.child(
			ui::text(caption)
				.key("size")
				.truncate("middle")
				.wrap("none"),
		)
}

/// The × of an image's card.
fn remove_image(action: Action) -> ui::IconNode<Msg> {
	ui::icon("x")
		.title(stencil_i18n::tr!("view_dock.remove_image").into_owned())
		.on_click(msg(action))
}

/// The chip of attachment `id`; `index` is its number among the images.
/// Removal is a separate target in the chip head, never a click on the
/// picture.
fn attachment_chip(id: u64, index: usize, attachment: &Attachment) -> Node<Msg> {
	let key = format!("a{id}");
	let (mime, preview) = match attachment {
		Attachment::Media { path, kind } => {
			return ui::attachment(
				path
					.file_name()
					.unwrap_or_default()
					.to_string_lossy()
					.into_owned(),
			)
			.key(key)
			.role("omp.composer.chip")
			.prop("variant", "pill")
			.prop("kind", media_kind(*kind))
			.prop("mime", kind.mime())
			.prop("path", path.to_string_lossy())
			.prop("removable", true)
			.on_action("remove", msg(Action::Detach(id)))
			.into();
		},
		Attachment::Image { mime, preview, .. } => (mime, preview),
		// Never a chip here: it is in the draft's text.
		Attachment::Pasted(_) => return ui::row().key(key).hidden(true).into(),
	};
	let label = stencil_i18n::tr!("view_dock.image_number", number = index + 1);
	let Some(preview) = preview else {
		return ui::attachment(label)
			.key(key)
			.role("omp.composer.chip")
			.prop("variant", "pill")
			.prop("kind", "image")
			.prop("mime", mime.as_str())
			.prop("removable", true)
			.on_action("remove", msg(Action::Detach(id)))
			.into();
	};
	let caption = match preview.size {
		Some((w, h)) => format!("{w}×{h}"),
		None => mime.clone(),
	};
	let picture = picture(index, preview)
		.on_change(move |change| msg(Action::Redraw(id, change.value.clone())));
	image_card(key, index, picture, &caption)
		.end(remove_image(Action::Detach(id)))
		.into()
}

/// The model chip (its click opens the model switcher), the thought level
/// folded in as omp's compact one: the level's ring stands in for the model
/// icon, its own target (a click steps the level). After the name stands what
/// else is on: a faster speed as its icon (omp's), a mode of the agent's
/// (Claude Code's Ultracode) by name.
fn model(cx: &Dock<'_>) -> Node<Msg> {
	let mut on = config::toggles(&cx.transcript.session.config);
	// The ring draws the level.
	on.retain(|toggle| toggle.on && !toggle.plain && toggle.kind != Kind::Level);
	let mut title = stencil_i18n::tr!("view_dock.model_title", model = cx.model);
	for toggle in &on {
		title.push_str(" · ");
		title.push_str(&toggle.name);
	}
	let chip = ui::row()
		.align("center")
		.gap("xs")
		.key("model")
		.role("omp.composer.model")
		.prop("composerPart", "model")
		.title(title)
		.on_click(msg(Action::Model));
	let lead: Node<Msg> = match cx.effort {
		Some(effort) => {
			let select = config::select_of(
				&cx.transcript.session.config,
				&acp::SessionConfigOptionCategory::ThoughtLevel,
			)
			.map(|(_, select)| select);
			let level = select.and_then(|select| {
				config::choices(select)
					.into_iter()
					.find(|choice| choice.value == select.current_value)
					.and_then(config::level)
			});
			let mut glyph =
				ui::effort(level.map_or_else(|| effort.value.0.to_ascii_lowercase(), str::to_owned))
					.key("effort")
					.role("omp.composer.model.effort")
					.title(stencil_i18n::tr!("view_dock.thinking_title", effort = effort.name.as_str()))
					.on_click(msg(Action::Effort));
			// A phone opens its menu of these rather than stepping through them.
			if let Some(levels) = select.and_then(config::levels) {
				glyph = glyph
					.prop("levels", levels)
					.on_action_with("thinking.set", |a| {
						let level = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
						msg(Action::SetEffort(level.to_owned()))
					});
			}
			glyph.into()
		},
		None => ui::icon("model").key("icon").into(),
	};
	let marks = on.iter().flat_map(|toggle| -> Vec<Node<Msg>> {
		let key = toggle.id();
		match toggle.icon().filter(|_| toggle.kind == Kind::Speed) {
			Some(icon) => vec![ui::icon(icon).key(key).tone("accent").into()],
			// The row's gap on either side of the dot.
			None => vec![
				ui::text("·").key(format!("{key}-dot")).wrap("none").into(),
				ui::text(toggle.name.as_str()).key(key).wrap("none").into(),
			],
		}
	});
	chip
		.child(lead)
		.child(ui::text(cx.model).key("name").wrap("none"))
		.children(marks)
		.child(ui::icon("chev").key("chev"))
		.into()
}

/// The composer's bottom bar.
fn bar(cx: &Dock<'_>) -> Node<Msg> {
	let mut bar = ui::row()
		.align("center")
		.gap("sm")
		.key("bar")
		.role("omp.composer.bar")
		.prop("composerPart", "bar")
		.prop("responsive", true)
		.child(model(cx));
	if let Some(mode) = cx.mode {
		bar = bar.child(
			ui::row()
				.align("center")
				.gap("xs")
				.key("mode")
				.role("omp.composer.mode")
				.title(stencil_i18n::tr!("view_dock.mode_title", mode = mode))
				.on_click(msg(Action::Mode))
				.child(ui::text(mode).key("name").wrap("none")),
		);
	}
	if crate::config::has_extra(&cx.transcript.session.config) {
		bar = bar.child(
			ui::row()
				.key("config")
				.role("omp.composer.mode")
				.align("center")
				.title(stencil_i18n::tr!("overlays_picker.title_config").into_owned())
				.on_click(msg(Action::Config))
				.child(ui::icon("gear").key("icon")),
		);
	}
	let mut facts = facts(cx);
	facts.retain(|(fact, _)| cx.facts.contains(fact));
	facts.sort_by_key(|(fact, _)| cx.facts.iter().position(|f| f == fact));
	// The rate and the cost stand at the bar's end when they come last, as in
	// omp's; put among the others they are facts like them.
	let end = facts
		.iter()
		.rposition(|(fact, _)| !matches!(fact, BarFact::Rate | BarFact::Cost))
		.map_or(0, |last| last + 1);
	let mut extras = ui::status()
		.grow(1.0)
		.key("extras")
		.role("omp.composer.extras")
		.prop("composerPart", "extras")
		.transparent(true);
	let tail = facts.split_off(end);
	for (_, fact) in facts {
		extras = extras.child(fact.in_row());
	}
	bar = bar.child(extras);
	for (_, fact) in tail {
		bar = bar.child(fact.at_end());
	}
	if cx.busy.is_some() {
		bar = bar.child(
			ui::text(stencil_i18n::tr!("view_dock.stop").into_owned())
				.key("stop")
				.role("omp.composer.stop")
				.title(stencil_i18n::tr!("view_dock.stop_esc").into_owned())
				.tone("error")
				.on_click(msg(Action::Stop)),
		);
	}
	if cx.busy.is_none()
		|| !cx.composer.text.trim().is_empty()
		|| !cx.composer.attachments().is_empty()
	{
		bar = bar.child(send());
	}
	bar.into()
}

/// A fact of the status bar.
enum Shown {
	/// Drawn as it is.
	Seg(Node<Msg>),
	/// Drawn as text of its own at the bar's end, else as a segment.
	Text { key: &'static str, text: String, role: &'static str, title: Option<String> },
}

impl Shown {
	/// It among the facts.
	fn in_row(self) -> Node<Msg> {
		match self {
			Self::Seg(node) => node,
			Self::Text { key, text, title, .. } => {
				let mut seg = ui::seg(ui::span(text).style("muted"))
					.key(key)
					.prop("priority", 4)
					.role("omp.composer.fact");
				if key == "usage" {
					seg = seg
						.actions(ui::Actions::new().click("status.cost"))
						.on_click(msg(Action::Session));
				}
				if let Some(title) = title {
					seg = seg.title(title);
				}
				seg.into()
			},
		}
	}

	/// It at the bar's end.
	fn at_end(self) -> Node<Msg> {
		match self {
			Self::Seg(node) => node,
			Self::Text { key, text, role, title } => {
				let mut node = ui::text(text).key(key).role(role).wrap("none");
				if key == "usage" {
					node = node
						.prop("composerPart", "usage")
						.actions(ui::Actions::new().click("status.cost"))
						.on_click(msg(Action::Session));
				}
				if let Some(title) = title {
					node = node.title(title);
				}
				node.into()
			},
		}
	}
}

/// Every fact known now; one kind may have several.
fn facts(cx: &Dock<'_>) -> Vec<(BarFact, Shown)> {
	let mut facts = Vec::new();
	let mut push = |fact, seg: ui::Seg<Msg>| facts.push((fact, Shown::Seg(seg.into())));
	if let Some(account) = cx.account {
		let (label, style) = match account.kind {
			AuthKind::None => (stencil_i18n::tr!("view_dock.not_signed_in").into_owned(), "warning"),
			_ => (account.label.clone(), "muted"),
		};
		let known: Vec<&str> = account
			.account
			.iter()
			.flat_map(|a| [&a.email, &a.organization, &a.plan])
			.filter_map(|f| f.as_deref())
			.collect();
		let title = if known.is_empty() {
			account.detail.clone().unwrap_or_else(|| label.clone())
		} else {
			known.join(" · ")
		};
		push(
			BarFact::Account,
			ui::seg(ui::span(label).style(style))
				.icon("user")
				.key("account")
				.prop("priority", 3)
				.role("omp.composer.fact")
				.title(title),
		);
	}
	let limits = cx.limits;
	if limits.five_hour.is_some() || limits.seven_day.is_some() {
		for (key, window) in [("5h", &limits.five_hour), ("7d", &limits.seven_day)] {
			let active = window.as_ref().filter(|l| current_limit(l, cx.now));
			let (text, style) = plan_fact(key, active);
			let mut seg = ui::seg(ui::span(text).style(style))
				.key(key)
				.prop("priority", 5)
				.role("omp.composer.fact")
				.on_click(msg(Action::Usage));
			if let Some(at) = active.and_then(|l| l.resets_at).and_then(reset_time) {
				seg = seg.title(stencil_i18n::tr!("view_dock.resets_at", time = at));
			}
			push(BarFact::Limits, seg);
		}
	}
	if let Some(limit) = limits.other.as_ref().filter(|l| current_limit(l, cx.now))
		&& let Some((text, style)) = limit_fact(limit)
	{
		let mut seg = ui::seg(ui::span(text).style(style))
			.icon("gauge")
			.key("limit")
			.prop("priority", 5)
			.role("omp.composer.fact")
			.on_click(msg(Action::Usage));
		if let Some(at) = limit.resets_at.and_then(reset_time) {
			seg = seg.title(stencil_i18n::tr!("view_dock.resets_at", time = at));
		}
		push(BarFact::Limits, seg);
	}
	let totals = cx.transcript.totals();
	if totals.tokens.total > 0 {
		push(
			BarFact::Tokens,
			ui::seg(ui::span(compact(totals.tokens.total)).style("muted"))
				.icon("tokens")
				.key("tokens")
				.prop("priority", 2)
				// The number itself, for what sums sessions: its text is rounded.
				.prop("tokens", totals.tokens.total)
				.role("omp.composer.fact")
				.title(stencil_i18n::tr!(
					"view_dock.session_tokens",
					count = view::grouped(totals.tokens.total)
				)),
		);
	}
	if let Some(hit) = totals.tokens.cache_hit() {
		push(
			BarFact::Cache,
			ui::seg(ui::span(format!("{hit}%")).style("muted"))
				.icon("cache")
				.key("cache")
				.prop("priority", 1)
				.role("omp.composer.fact")
				.title(stencil_i18n::tr!(
					"view_dock.session_cache",
					count = view::grouped(totals.tokens.cache_read)
				)),
		);
	}
	if totals.worked >= 1_000 {
		push(
			BarFact::Time,
			ui::seg(ui::span(view::duration(totals.worked)).style("muted"))
				.icon("time")
				.key("worked")
				.prop("priority", 1)
				.role("omp.composer.fact")
				.title(stencil_i18n::tr!("view_dock.session_time").into_owned()),
		);
	}
	let measured = || {
		let turn = cx.transcript.last_measured()?;
		super::transcript::output_rate(turn, turn.usage?.output)
	};
	let live = || {
		// A wait to try again writes nothing.
		let writes = cx.transcript.retrying().is_none();
		writes.then(|| cx.transcript.live_rate(cx.now)).flatten()
	};
	if let Some(rate) = live().or_else(measured) {
		facts.push((BarFact::Rate, Shown::Text {
			key:   "rate",
			text:  format!("{rate:.1} tok/s"),
			role:  "omp.composer.rate",
			title: None,
		}));
	}
	if let Some(cost) = cx.cost.filter(|c| c.amount > 0.0) {
		facts.push((BarFact::Cost, Shown::Text {
			key:   "usage",
			text:  view::money(cost),
			role:  "omp.composer.usage",
			title: Some(stencil_i18n::tr!("view_dock.session_cost").into_owned()),
		}));
	}
	facts
}

fn current_limit(limit: &RateLimit, now: u64) -> bool {
	let now = i64::try_from(now / 1_000).unwrap_or(i64::MAX);
	limit.resets_at.is_none_or(|at| at > now)
}

/// Only a reported utilization is a percentage. A context window, plan
/// label or the other window's usage says nothing about this one.
fn plan_fact(window: &str, limit: Option<&RateLimit>) -> (String, &'static str) {
	let Some(limit) = limit else {
		return (format!("{window} N/A"), "muted");
	};
	if limit.status == LimitStatus::Rejected {
		return (format!("{window} {}", stencil_i18n::tr!("view_dock.limit_reached")), "error");
	}
	let style =
		if limit.status == LimitStatus::Warning || limit.utilization.is_some_and(|u| u >= 0.8) {
			"warning"
		} else {
			"muted"
		};
	let text = match limit.utilization {
		Some(u) => format!("{window} {:.0}%", u * 100.0),
		None => format!("{window} N/A"),
	};
	(text, style)
}

/// The rate-limit fact and its style, shown only near or at the limit
/// (warning, rejected, or ≥ 80% used).
fn limit_fact(limit: &RateLimit) -> Option<(String, &'static str)> {
	let window = limit.window.as_deref().map(window_name);
	let named = |what: &str| match &window {
		Some(w) => format!("{w} {what}"),
		None => what.to_owned(),
	};
	if limit.status == LimitStatus::Rejected {
		return Some((named(&stencil_i18n::tr!("view_dock.limit_reached")), "error"));
	}
	if !crate::transcript::near_limit(limit) {
		return None;
	}
	let limited = named(&stencil_i18n::tr!("view_dock.limit"));
	let text = if let Some(u) = limit.utilization {
		stencil_i18n::tr!("view_dock.limit_percent", percent = (u * 100.0).round(), limit = limited)
	} else {
		stencil_i18n::tr!("view_dock.near_limit", limit = limited)
	};
	Some((text, "warning"))
}

/// A short name for a rate-limit window (`five_hour` → `5h`).
fn window_name(window: &str) -> String {
	match window {
		"five_hour" => "5h".to_owned(),
		"seven_day" => "7d".to_owned(),
		"seven_day_opus" => "7d Opus".to_owned(),
		"seven_day_sonnet" => "7d Sonnet".to_owned(),
		other => other.replace('_', " "),
	}
}

/// A weekly reset needs the day as well as local time.
pub fn reset_time(at: i64) -> Option<String> {
	let at = jiff::Timestamp::from_second(at).ok()?;
	Some(
		at.to_zoned(jiff::tz::TimeZone::system())
			.strftime("%a %H:%M")
			.to_string(),
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A five-hour limit with `status` and `utilization`.
	fn limit(status: LimitStatus, utilization: Option<f64>) -> RateLimit {
		RateLimit { status, window: Some("five_hour".into()), utilization, resets_at: None }
	}

	#[test]
	fn limit_fact_shows_only_near_or_at_the_limit() {
		assert_eq!(limit_fact(&limit(LimitStatus::Allowed, Some(0.79))), None);
		assert_eq!(
			limit_fact(&limit(LimitStatus::Allowed, Some(0.82))),
			Some(("82% of 5h limit".to_owned(), "warning"))
		);
		assert_eq!(
			limit_fact(&limit(LimitStatus::Warning, Some(0.5))),
			Some(("50% of 5h limit".to_owned(), "warning"))
		);
		assert_eq!(
			limit_fact(&limit(LimitStatus::Rejected, Some(1.0))),
			Some(("5h limit reached".to_owned(), "error"))
		);
	}

	/// The nodes under `node` (itself included) with role `role`.
	fn with_role<'a>(node: &'a Node<Msg>, role: &str) -> Vec<&'a Node<Msg>> {
		let mut out = Vec::new();
		let mut stack = vec![node];
		while let Some(n) = stack.pop() {
			if n.props().get("role").and_then(serde_json::Value::as_str) == Some(role) {
				out.push(n);
			}
			stack.extend(n.child_nodes());
		}
		out
	}

	/// The dock of an idle chat over `transcript` at t=10s.
	fn dock_nodes(transcript: &Transcript, composer: &Composer) -> Vec<Node<Msg>> {
		let cx = Dock {
			composer,
			placeholder: "".into(),
			sendable: true,
			failure: None,
			busy: None,
			queued: &[],
			steering: None,
			account: None,
			transcript,
			limits: &transcript.session.limits,
			tray: false,
			terminal: &|_| None,
			child: None,
			aside: None,
			reach: Reach::None,
			peek: None,
			jobs: &[],
			cwd: Path::new("/work"),
			now: 10_000,
			model: "Model",
			effort: None,
			mode: None,
			context: None,
			cost: None,
			ghost: "",
			folded: false,
			shell: None,
			facts: &BarFact::ALL,
			mentions: &[],
			typed: &[],
		};
		nodes(&cx, None)
	}

	fn apply(t: &mut Transcript, update: serde_json::Value, now: u64) {
		let update = serde_json::from_value(update).expect("valid update");
		t.apply(update, now, &mut |_, _| None);
	}

	#[test]
	fn todo_tools_feed_one_checklist_until_the_list_is_finished_or_cleared() {
		let mut t = Transcript::new();
		t.submit("Test the parser", 0, 1_000);
		let composer = Composer::new(crate::history::History::default());
		let items = |t: &Transcript| {
			let nodes = dock_nodes(t, &composer);
			let lists: Vec<_> = nodes
				.iter()
				.flat_map(|n| with_role(n, "omp.hud.todo"))
				.collect();
			assert!(lists.len() <= 1);
			lists
				.first()
				.map(|list| list.props()["phases"][0]["items"].clone())
		};
		let write = |id: &str, todos: Value| {
			json!({
				"sessionUpdate":"tool_call", "toolCallId":id, "name":"TodoWrite", "title":"Update todos",
				"status":"completed", "rawInput":{"todos":todos}
			})
		};
		apply(
			&mut t,
			write(
				"w",
				json!([
					{"content":"Read", "status":"completed"},
					{"content":"Test", "activeForm":"Testing", "status":"in_progress"}
				]),
			),
			1_100,
		);
		let todos = items(&t).unwrap();
		assert_eq!(todos[0]["status"], "done");
		assert_eq!(todos[1]["text"], "Testing");

		apply(
			&mut t,
			json!({"sessionUpdate":"tool_call", "toolCallId":"list",
			"title":"TaskList", "status":"pending"}),
			1_200,
		);
		assert_eq!(items(&t), Some(todos), "a request alone has no new list");
		apply(
			&mut t,
			json!({"sessionUpdate":"tool_call_update","toolCallId":"list",
			"status":"completed", "rawOutput":{"tasks":[
				{"id":"1", "subject":"Fix parser", "status":"in_progress"},
				{"id":"2", "subject":"Verify", "status":"pending", "blockedBy":["1"]}
			]}}),
			1_300,
		);
		let tasks = items(&t).unwrap();
		assert_eq!(tasks[0]["status"], "active");
		assert_eq!(tasks[1]["status"], "blocked");
		assert!(view::tools::todo::toggle(&mut t, None));
		assert_eq!(t.fold("list"), Some(true));
		assert_eq!(items(&t), Some(tasks), "the fold belongs to the card only");
		apply(&mut t, write("end", json!([{"content":"Verify", "status":"cancelled"}])), 1_400);
		assert!(items(&t).is_none());
		apply(&mut t, write("next", json!([{"content":"Next", "status":"pending"}])), 1_500);
		assert_eq!(items(&t).unwrap()[0]["text"], "Next");
		apply(&mut t, write("clear", json!([])), 1_600);
		assert!(items(&t).is_none());
	}

	/// A running shell call; `background` is Claude's `run_in_background`.
	fn bash(id: &str, command: &str, background: bool) -> serde_json::Value {
		serde_json::json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "Bash",
			"kind": "execute", "status": "in_progress",
			"rawInput": {"command": command, "description": format!("Run {command}"),
				"run_in_background": background},
			"_meta": {"claudeCode": {"toolName": "Bash"}}})
	}

	#[test]
	fn a_commands_row_ends_in_the_last_line_it_wrote() {
		let mut t = Transcript::new();
		t.submit("start it", 0, 1_000);
		apply(&mut t, bash("c0", "make", true), 2_000);
		apply(
			&mut t,
			serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": "c0", "_meta": {
			"terminal_output": {"terminal_id": "c0",
				"data": "one\r\n\u{1b}[32mCompiling\u{1b}[0m tern (3/9)\r\n\n"}}}),
			2_100,
		);
		let composer = Composer::new(crate::history::History::default());
		let nodes = dock_nodes(&t, &composer);
		let tails: Vec<_> = nodes
			.iter()
			.flat_map(|n| with_role(n, "omp.hud.job.tail"))
			.collect();
		assert_eq!(tails.len(), 1);
		assert_eq!(tails[0].props()["spans"][0]["t"], "Compiling tern (3/9)");
	}

	#[test]
	fn running_commands_show_above_the_composer_and_only_background_ones_outlive_the_turn() {
		let mut t = Transcript::new();
		let composer = Composer::new(crate::history::History::default());
		t.submit("start it", 0, 1_000);
		for (i, command) in ["sleep 90", "cargo build", "ls", "make"]
			.into_iter()
			.enumerate()
		{
			apply(&mut t, bash(&format!("c{i}"), command, i == 0), 2_000);
		}
		let nodes = dock_nodes(&t, &composer);
		let jobs: Vec<_> = nodes
			.iter()
			.flat_map(|n| with_role(n, "omp.hud.job"))
			.collect();
		assert_eq!(jobs.len(), 2, "two lines, then +N");
		let more = nodes
			.iter()
			.flat_map(|n| with_role(n, "omp.hud.job.more"))
			.count();
		assert_eq!(more, 1);
		let segs: Vec<_> = nodes
			.iter()
			.flat_map(|n| with_role(n, "omp.hud.seg"))
			.collect();
		assert_eq!(segs.len(), 1, "no agents segment without subagents");
		assert_eq!(segs[0].child_nodes()[1].props()["text"], "4");
		t.next_jobs();
		let names: Vec<_> = t.jobs().map(|j| j.id.as_str()).collect();
		assert_eq!(names, ["c2", "c3", "c0", "c1"], "the next page leads");

		t.end_turn(
			crate::transcript::End::Response(serde_json::json!({"stopReason": "end_turn"})),
			3_000,
		);
		let names: Vec<_> = t.jobs().map(|j| j.id.as_str()).collect();
		assert_eq!(names, ["c0"], "only the backgrounded command outlives its turn");
		let nodes = dock_nodes(&t, &composer);
		assert_eq!(
			nodes
				.iter()
				.flat_map(|n| with_role(n, "omp.hud.job"))
				.count(),
			1
		);

		apply(
			&mut t,
			serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": "c0", "status": "completed"}),
			9_000,
		);
		assert_eq!(t.jobs().count(), 0);
		let nodes = dock_nodes(&t, &composer);
		assert!(nodes.iter().all(|n| with_role(n, "omp.hud").is_empty()), "nothing left running");
	}

	#[test]
	fn dropped_media_can_be_removed_before_sending_an_attachment_only_prompt() {
		use tern_sdk::{View, reconcile::Doc, wire::Op};

		let dir = tempfile::tempdir().unwrap();
		let paths = ["clip.mp4", "voice note.mp3"].map(|name| {
			let path = dir.path().join(name);
			std::fs::write(&path, b"clip").unwrap();
			path
				.to_string_lossy()
				.replace('\\', "\\\\")
				.replace(' ', "\\ ")
		});
		let mut composer = Composer::new(crate::history::History::default());
		composer.edit_draft(&Edit { text: paths.join(" "), ..Edit::default() });
		let render = |composer: &Composer| {
			let nodes = dock_nodes(&Transcript::new(), composer);
			let row = with_role(&nodes[0], "omp.composer.chips")[0];
			Doc::from_view(View::new().dock(row.clone())).unwrap()
		};
		let before = render(&composer);
		let chips = before.regions()[1].as_ref().unwrap().children();
		assert_eq!(chips[0].props()["name"], "clip.mp4");
		assert_eq!(chips[0].props()["removable"], true);
		composer.detach(composer.attachments()[0].0);
		let after = render(&composer);
		assert_eq!(before.ops(&after, "chat"), [Op::Del { id: chips[0].id().to_owned() }]);
		let remaining = after.regions()[1].as_ref().unwrap().children();
		assert_eq!(remaining[0].id(), chips[1].id());
		assert_eq!(remaining[0].props()["name"], "voice note.mp3");
		assert_eq!(remaining[0].props()["removable"], true);
		let prompt = crate::prompt::build(
			&composer.take(),
			dir.path(),
			&composer.take_attachments(),
			&stencil_acp::acp::PromptCapabilities::new().audio(true),
		);
		assert!(matches!(prompt.blocks.as_slice(), [stencil_acp::acp::ContentBlock::Audio(_)]));
		let sent = view::attachment(&prompt.media[0], "sent".into());
		assert_eq!(sent.kind(), "media", "a sent recording plays in place");
		let path = dir.path().join("voice note.mp3");
		assert_eq!(sent.props()["path"], path.display().to_string());
	}

	#[test]
	fn a_command_whose_terminal_stays_open_outlives_its_turn_until_the_terminal_exits() {
		let mut t = Transcript::new();
		t.submit("serve it", 0, 1_000);
		let mut call = bash("s", "bun dev", false);
		call["_meta"]["terminal_info"] = serde_json::json!({"terminal_id": "s"});
		apply(&mut t, call, 2_000);
		apply(
			&mut t,
			serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": "s", "status": "completed",
				"_meta": {"terminal_output": {"terminal_id": "s", "data": "Command running in background with ID: b1"}}}),
			2_500,
		);
		t.end_turn(
			crate::transcript::End::Response(serde_json::json!({"stopReason": "end_turn"})),
			3_000,
		);
		assert_eq!(t.jobs().map(|j| j.id.as_str()).collect::<Vec<_>>(), ["s"]);

		apply(
			&mut t,
			serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": "s",
				"_meta": {"terminal_exit": {"terminal_id": "s", "exit_code": null, "signal": null}}}),
			9_000,
		);
		assert_eq!(t.jobs().count(), 0, "an exit without a code still ends it");
	}

	#[test]
	fn a_monitor_watch_outlives_its_turn_until_the_agent_goes_away() {
		let mut t = Transcript::new();
		t.submit("watch the build", 0, 1_000);
		apply(
			&mut t,
			serde_json::json!({"sessionUpdate": "tool_call", "toolCallId": "m", "title": "Monitor",
				"kind": "other", "status": "in_progress",
				"rawInput": {"command": "tail -f build.log", "description": "build progress"},
				"_meta": {"claudeCode": {"toolName": "Monitor"}}}),
			2_000,
		);
		assert_eq!(t.jobs().count(), 0);
		apply(
			&mut t,
			serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": "m", "status": "completed",
				"_meta": {"claudeCode": {"toolName": "Monitor"}, "terminal_info": {"terminal_id": "m"}}}),
			2_100,
		);
		t.end_turn(
			crate::transcript::End::Response(serde_json::json!({"stopReason": "end_turn"})),
			3_000,
		);
		assert_eq!(t.jobs().map(|j| j.id.as_str()).collect::<Vec<_>>(), ["m"]);

		t.agent_gone(9_000);
		assert_eq!(t.jobs().count(), 0);
		assert!(!t.tool("m").is_some_and(crate::model::Tool::detached));
	}

	#[test]
	fn a_pasted_image_shows_its_thumbnail_and_size_and_removes_from_its_corner() {
		let mut image = Attachment::new(b"not decodable".to_vec(), "image/png".into());
		image.upload_preview(|_, _| Some("blob1".into()));
		let chip = attachment_chip(0, 0, &image);
		assert_eq!(chip.props()["role"], "omp.composer.chip");
		let picture = chip
			.child_nodes()
			.iter()
			.find(|n| n.kind() == "image")
			.expect("the picture");
		assert_eq!(picture.props()["blob"], "blob1");
		assert!(picture.props().get("w").is_none(), "an unreadable header has no size");
		let caption = chip
			.child_nodes()
			.iter()
			.find(|n| n.props()["key"] == "size");
		assert_eq!(caption.map(|n| n.props()["text"].clone()), Some("image/png".into()));

		let plain = attachment_chip(1, 1, &Attachment::new(Vec::new(), "image/png".into()));
		assert_eq!(plain.kind(), "attachment", "without an upload, the pill");
	}

	#[test]
	fn plan_windows_show_their_share_or_na() {
		let at = |status, utilization| RateLimit {
			status,
			window: Some("seven_day".into()),
			utilization,
			resets_at: None,
		};
		assert_eq!(plan_fact("7d", None), ("7d N/A".to_owned(), "muted"));
		assert_eq!(
			plan_fact("7d", Some(&at(LimitStatus::Allowed, Some(0.08)))),
			("7d 8%".to_owned(), "muted")
		);
		assert_eq!(
			plan_fact("7d", Some(&at(LimitStatus::Allowed, None))),
			("7d N/A".to_owned(), "muted")
		);
		assert_eq!(plan_fact("7d", Some(&at(LimitStatus::Allowed, Some(0.9)))).1, "warning");
		assert_eq!(plan_fact("7d", Some(&at(LimitStatus::Rejected, None))).1, "error");
		let mut past = at(LimitStatus::Rejected, Some(1.0));
		past.resets_at = Some(5);
		assert!(!current_limit(&past, 6_000), "a window that reset no longer counts");
		assert!(current_limit(&past, 4_000));
	}

	#[test]
	fn window_names_shorten_known_windows_and_humanize_others() {
		assert_eq!(window_name("seven_day_opus"), "7d Opus");
		assert_eq!(window_name("seven_day"), "7d");
		assert_eq!(window_name("overage_monthly"), "overage monthly");
	}

	#[test]
	fn working_row_orders_spinner_elapsed_sep_then_label() {
		let row =
			working(&Busy { label: "Working", since: Instant::now(), wait: None, retry: None }, 0);
		let children: Vec<(&str, Option<&str>)> = row
			.child_nodes()
			.iter()
			.map(|n| (n.kind(), n.props().get("role").and_then(serde_json::Value::as_str)))
			.collect();
		assert_eq!(children, [
			("spinner", None),
			("elapsed", None),
			("text", Some("omp.working.sep")),
			("shimmer", Some("omp.working.label")),
			("row", None),
			("row", Some("omp.working.stop")),
		]);
	}
}
