//! `/jobs`: the commands that run and the session's subagents, in omp's jobs
//! sheet (`omp.overlay.jobs`): a tab each, its command or task and output
//! under it. Enter shows a command where it was started and opens a
//! subagent's transcript; `x` stops one the chat or its agent can stop.

use serde_json::json;
use tern_sdk::{Key, Node, ui};

use super::panel::frame;
use crate::{
	model::ToolStatus,
	msg::Msg,
	overlay::{Action, Button, Effect, Feed, Overlay, Step, actions_row, item_key, moved, msg},
	view::duration,
};

/// The sheet's key.
pub const KEY: &str = "jobs";

/// What stops a job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
	/// Ending the command of this call.
	Command(String),
	/// The subagent's session.
	Agent(String),
}

/// A background command or a subagent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
	/// Its call.
	pub id:     String,
	/// Its command, or the subagent's task.
	pub title:  String,
	/// A subagent's name; `None` for a command.
	pub agent:  Option<String>,
	/// Where it stands.
	pub status: ToolStatus,
	/// How long it has run, or ran (ms).
	pub took:   u64,
	/// What it printed or said.
	pub output: String,
	/// How to stop it, when that is possible.
	pub stop:   Option<Stop>,
}

/// The jobs sheet.
pub struct Jobs {
	jobs:   Vec<Job>,
	/// The shown job's id.
	active: Option<String>,
}

impl Jobs {
	/// The sheet over `jobs`, the first shown.
	pub fn new(jobs: Vec<Job>) -> Self {
		let active = jobs.first().map(|job| job.id.clone());
		Self { jobs, active }
	}

	fn at(&self) -> Option<usize> {
		let id = self.active.as_deref()?;
		self.jobs.iter().position(|job| job.id == id)
	}

	fn shown(&self) -> Option<&Job> {
		self.at().map(|at| &self.jobs[at])
	}

	fn view(&self) -> Step {
		match self.shown() {
			Some(job) if job.agent.is_some() => Step::Finish(Effect::ViewChild(job.id.clone())),
			Some(job) => Step::Finish(Effect::Reveal(job.id.clone())),
			None => Step::Close,
		}
	}

	fn stop(&self) -> Step {
		match self.shown().and_then(|job| job.stop.clone()) {
			Some(Stop::Command(id)) => Step::Run(Effect::StopJob(id)),
			Some(Stop::Agent(session)) => Step::Run(Effect::StopSubagent(session)),
			None => Step::Stay,
		}
	}

	/// The strip: a tab per job, its icon in its state's tone.
	fn tabs(&self) -> Node<Msg> {
		let items: Vec<_> = self
			.jobs
			.iter()
			.enumerate()
			.map(|(i, job)| {
				let (tone, state) = state(job.status);
				let title = job.title.lines().next().unwrap_or_default();
				json!({
					"id": i.to_string(),
					"label": title,
					"icon": if job.agent.is_some() { "agent" } else { "bash" },
					"tone": tone,
					"badge": duration(job.took),
					"aria": format!("{title}, {state}, {}", duration(job.took)),
				})
			})
			.collect();
		ui::row()
			.key("bar")
			.role("omp.jobs.bar")
			.align("center")
			.child(
				ui::icon("jobs")
					.key("icon")
					.role("omp.jobs.prefix")
					.aria(stencil_i18n::tr!("overlays_jobs.title").into_owned()),
			)
			.child(
				ui::tabs()
					.key("tabs")
					.role("omp.jobs.tabs")
					.prop("items", items)
					.active(self.at().unwrap_or(0).to_string())
					.on_select(|tab| msg(KEY, Action::Select(tab.to_owned()))),
			)
			.into()
	}

	/// The shown job: what it is, then its output.
	fn detail(job: &Job) -> Node<Msg> {
		let mut col = ui::col()
			.key(format!("job-{}", job.id))
			.role("omp.jobs.detail");
		if let Some(name) = &job.agent {
			col = col
				.child(
					ui::kv()
						.key("facts")
						.layout("inline")
						.role("omp.jobs.facts")
						.item(
							stencil_i18n::tr!("overlays_info.agent").into_owned(),
							ui::span(name.as_str()).style("mono"),
						),
				)
				.child(
					ui::col()
						.key("about")
						.role("omp.jobs.about")
						.gap("xs")
						.child(
							ui::text(job.title.as_str())
								.key("task")
								.role("omp.jobs.title")
								.wrap("word"),
						),
				);
		}
		let mut run = ui::col().key("run").role("omp.jobs.run");
		if job.agent.is_none() {
			run = run.child(
				ui::code(job.title.as_str())
					.key("command")
					.lang("bash")
					.wrap(true)
					.role("omp.jobs.command"),
			);
		}
		let mut out = ui::col().key("out").role("omp.jobs.out").gap("sm").child(
			ui::row()
				.key("source")
				.role("omp.jobs.source")
				.gap("sm")
				.align("center")
				.child(
					ui::text(stencil_i18n::tr!("overlays_jobs.output").into_owned())
						.key("label")
						.role("omp.jobs.label"),
				),
		);
		out = if job.output.trim().is_empty() {
			out.child(
				ui::text(stencil_i18n::tr!("overlays_roster.no_output_yet").into_owned())
					.key("none")
					.role("omp.jobs.nooutput"),
			)
		} else if job.agent.is_some() {
			out.child(ui::md(job.output.as_str()).key("said"))
		} else {
			out.child(
				ui::ansi(job.output.as_str())
					.key("text")
					.follow(!job.status.settled())
					.role("omp.jobs.output")
					.prop("max", json!({"h": "16lines"})),
			)
		};
		run = run.child(out);
		col.child(run).into()
	}
}

/// A state's tab tone and name.
fn state(status: ToolStatus) -> (&'static str, std::borrow::Cow<'static, str>) {
	match status {
		ToolStatus::Pending | ToolStatus::Running => {
			("pending", stencil_i18n::tr!("overlays_roster.running"))
		},
		ToolStatus::Done => ("success", stencil_i18n::tr!("overlays_roster.done")),
		ToolStatus::Error => ("error", stencil_i18n::tr!("overlays_roster.failed")),
		ToolStatus::Cancelled => ("warning", stencil_i18n::tr!("overlays_roster.cancelled")),
	}
}

impl Overlay for Jobs {
	fn key(&self) -> &str {
		KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let title = stencil_i18n::tr!("overlays_jobs.title");
		let close_label = stencil_i18n::tr!("overlays_help.close");
		let close = Button {
			act:     "close",
			label:   &close_label,
			keys:    &["escape"],
			hint:    "escape",
			primary: false,
		};
		let Some(job) = self.shown() else {
			let empty = ui::col()
				.key("empty")
				.role("omp.jobs.empty")
				.align("center")
				.child(ui::icon("jobs").key("icon"))
				.child(
					ui::text(stencil_i18n::tr!("overlays_jobs.empty").into_owned())
						.key("title")
						.role("omp.jobs.empty.title"),
				)
				.child(
					ui::text(stencil_i18n::tr!("overlays_jobs.empty_note").into_owned())
						.key("note")
						.role("omp.jobs.empty.note")
						.wrap("word"),
				);
			let body = vec![empty.into(), actions_row(KEY, &[close])];
			return frame(KEY, "omp.overlay.jobs", "lg", body)
				.aria(title.into_owned())
				.into();
		};
		let stop = stencil_i18n::tr!("overlays_roster.stop");
		let view = if job.agent.is_some() {
			stencil_i18n::tr!("overlays_roster.open_transcript")
		} else {
			stencil_i18n::tr!("overlays_jobs.show")
		};
		let mut buttons = Vec::with_capacity(3);
		if job.stop.is_some() {
			buttons.push(Button {
				act:     "stop",
				label:   &stop,
				keys:    &["x"],
				hint:    "x",
				primary: false,
			});
		}
		buttons.push(close);
		buttons.push(Button {
			act:     "view",
			label:   &view,
			keys:    &["enter"],
			hint:    "enter",
			primary: true,
		});
		let body = vec![self.tabs(), Self::detail(job), actions_row(KEY, &buttons)];
		frame(KEY, "omp.overlay.jobs", "lg", body)
			.aria(title.into_owned())
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") || key.is("q") {
			return Step::Close;
		}
		if key.is("enter") {
			return self.view();
		}
		if key.is("x") {
			return self.stop();
		}
		let step = if key.is("left") || key.is("shift+tab") {
			Key::named("up")
		} else if key.is("right") || key.is("tab") {
			Key::named("down")
		} else {
			key.clone()
		};
		if let Some(to) = moved(&step, self.at().unwrap_or(0), self.jobs.len()) {
			self.active = Some(self.jobs[to].id.clone());
		}
		Step::Stay
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Select(tab) => {
				let job = item_key(&tab)
					.parse::<usize>()
					.ok()
					.and_then(|at| self.jobs.get(at));
				if let Some(job) = job {
					self.active = Some(job.id.clone());
				}
				Step::Stay
			},
			Action::Act(act) if act == "close" => Step::Close,
			Action::Act(act) if act == "stop" => self.stop(),
			Action::Act(act) if act == "view" => self.view(),
			_ => Step::Stay,
		}
	}

	fn feed(&mut self, feed: Feed) {
		let Feed::Jobs(mut jobs) = feed else {
			return;
		};
		// A command that ended leaves the running ones; the one being read
		// stays until another is picked.
		if let Some(at) = self.at()
			&& !jobs.iter().any(|job| job.id == self.jobs[at].id)
		{
			let mut gone = self.jobs[at].clone();
			gone.stop = None;
			if !gone.status.settled() {
				gone.status = ToolStatus::Done;
			}
			jobs.insert(at.min(jobs.len()), gone);
		}
		self.jobs = jobs;
		if self.at().is_none() {
			self.active = self.jobs.first().map(|job| job.id.clone());
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn job(id: &str, stop: Option<Stop>) -> Job {
		Job {
			id: id.into(),
			title: id.into(),
			agent: None,
			status: ToolStatus::Running,
			took: 0,
			output: String::new(),
			stop,
		}
	}

	#[test]
	fn x_stops_the_shown_job_and_only_one_that_can_be_stopped() {
		let stop = Stop::Command("term-1".into());
		let mut jobs = Jobs::new(vec![job("a", None), job("b", Some(stop))]);
		assert!(matches!(jobs.key_press(&Key::named("x")), Step::Stay));
		jobs.key_press(&Key::named("right"));
		match jobs.key_press(&Key::named("x")) {
			Step::Run(Effect::StopJob(id)) => assert_eq!(id, "term-1"),
			_ => panic!("x stops the shown command"),
		}
		// It ended while being read: it stays, with nothing left to stop.
		jobs.feed(Feed::Jobs(vec![job("a", None)]));
		assert!(matches!(jobs.key_press(&Key::named("x")), Step::Stay));
		match jobs.key_press(&Key::named("enter")) {
			Step::Finish(Effect::Reveal(id)) => assert_eq!(id, "b"),
			_ => panic!("Enter shows the command read"),
		}
	}
}
