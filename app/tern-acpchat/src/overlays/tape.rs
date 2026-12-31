//! `/hub`: the chat supplies the lanes it owns. The window adds the chats
//! started through Tern, and owns the cursor, zoom and lane selection.

use std::path::Path;

use serde_json::{Value, json};
use tern_sdk::{Key, Node, ui};

use crate::{
	model::{Tool, ToolStatus},
	msg::Msg,
	overlay::{Action, Effect, Feed, Overlay, Step, msg},
	transcript::{Transcript, now_ms},
	view::{
		tools::{self, agents},
		tray,
	},
};

pub const KEY: &str = "tape";

pub struct Tape(Node<Msg>);

impl Tape {
	pub fn new(transcript: &Transcript, cwd: &Path) -> Self {
		let mut tape = ui::col()
			.key("tracks")
			.role("omp.tape")
			.prop("live", true)
			.prop("retry", false)
			.on_action("fleet.tape", msg(KEY, Action::Act("close".into())))
			.on_action_with("tray.thread", |a| {
				let id = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
				msg(KEY, Action::Activate(id.to_owned()))
			});
		let mut start = now_ms();
		for agent in transcript.observed() {
			let call = agent.tool;
			start = start.min(call.started);
			let mut lane = lane(call, "agent", agent.name, call.status).prop("t0", call.started);
			if let Some(took) = call.took.filter(|_| call.status.settled()) {
				lane = lane.prop("t1", call.started.saturating_add(took));
			}
			// Calls without their times would read as moments in an idle lane:
			// the run shows whole instead, as what it does or came to.
			let calls = if agent.sampled() {
				Vec::new()
			} else {
				agent.latest(agent.tools())
			};
			if calls.is_empty() {
				let doing = tray::doing(agent, cwd).text();
				lane = lane.child(span(call, call.status, call.took, &doing));
			}
			for step in calls {
				start = start.min(step.started);
				let (name, subject) = agents::step(step, cwd);
				let label = format!("{name} {subject}");
				let mut block = span(step, step.status, step.took, label.trim_end());
				if matches!(step.name.as_str(), "read" | "edit" | "write" | "notebook")
					&& let Some(path) = tools::path_of(step)
				{
					block =
						block.prop("target", json!({"kind": "file", "value": path.to_string_lossy()}));
				}
				lane = lane.child(block);
			}
			tape = tape.child(lane);
		}
		for (job, took) in transcript.tray_jobs() {
			start = start.min(job.started);
			let status = if took.is_some() {
				ToolStatus::Error
			} else {
				ToolStatus::Running
			};
			let command = job.command().unwrap_or_else(|| job.command_name());
			tape = tape.child(
				lane(job, "job", job.command_name(), status).child(span(job, status, took, command)),
			);
		}
		Self(tape.prop("start", start).into())
	}
}

fn lane(call: &Tool, kind: &str, name: &str, status: ToolStatus) -> ui::Col<Msg> {
	let id = format!("{kind}:{}", call.id);
	ui::col()
		.key(id.as_str())
		.role("omp.tape.lane")
		.prop("ref", id)
		.prop("kind", kind)
		.prop("name", name)
		.prop("status", tray::state(status).0)
}

fn span(call: &Tool, status: ToolStatus, took: Option<u64>, label: &str) -> ui::Row<Msg> {
	let mut span = ui::row()
		.key(tools::key(&call.id))
		.role("omp.tape.span")
		.prop("tool", &call.name)
		.prop("label", label)
		.prop("state", agents::step_state(status))
		.prop("t0", call.started);
	if status.settled() {
		span = span.prop("t1", call.started.saturating_add(took.unwrap_or_default()));
	}
	span
}

impl Overlay for Tape {
	fn key(&self) -> &'static str {
		KEY
	}

	fn node(&self, _: &str) -> Node<Msg> {
		ui::overlay()
			.key(KEY)
			.role("omp.overlay.tape")
			.anchor(ui::Anchor::Center)
			.size("full")
			.modal(true)
			.child(self.0.clone().prop("now", now_ms()))
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") {
			Step::Close
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Activate(id) => match id.split_once(':') {
				Some(("agent", call)) => Step::Finish(Effect::ViewChild(call.to_owned())),
				Some(("job", call)) => Step::Finish(Effect::Reveal(call.to_owned())),
				_ => Step::Stay,
			},
			Action::Act(act) if act == "close" => Step::Close,
			_ => Step::Stay,
		}
	}

	fn feed(&mut self, feed: Feed) {
		if let Feed::Tape(tape) = feed {
			*self = tape;
		}
	}
}
