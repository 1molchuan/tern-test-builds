//! The agents of Claude's `Workflow` tool. They have no session and no call of
//! their own: the call that starts the workflow ends at once, and only the
//! snapshots in Claude's own messages ([`claude::WorkflowAgent`]) tell of them.
//! Each gets a subagent's card under that call.

use stencil_acp::ext::claude::{AgentState, Outcome, Task, TaskEnd, WorkflowAgent};

use super::{subagents::Stream, *};
use crate::model::Receipt;

/// How an [`Outcome`] shows on a card.
const fn settled(outcome: Outcome) -> ToolStatus {
	match outcome {
		Outcome::Completed => ToolStatus::Done,
		Outcome::Failed => ToolStatus::Error,
		Outcome::Stopped => ToolStatus::Cancelled,
	}
}

/// The input a call of `tool` on `subject` has, as far as a snapshot tells: it
/// cuts a long subject short, and a path cut short names no file.
fn step_input(tool: &str, subject: &str) -> Value {
	let cut = subject.ends_with('…');
	let key = match tool {
		"Bash" | "PowerShell" => "command",
		"Read" | "Edit" | "Write" if !cut => "file_path",
		"NotebookEdit" if !cut => "notebook_path",
		"Grep" | "Glob" => "pattern",
		"WebSearch" => "query",
		"WebFetch" if !cut => "url",
		_ => return Value::Null,
	};
	json!({ key: subject })
}

impl Transcript {
	/// More came of the workflow that call `call` started.
	pub(super) fn workflow(&mut self, call: &str, task: &Task<'_>, now: u64) {
		for agent in &task.agents {
			self.workflow_agent(call, agent, now);
		}
		if let Some(end) = &task.end {
			self.workflow_ended(call, end, now);
		}
	}

	/// Brings the card of `agent` up to date, or adds it.
	fn workflow_agent(&mut self, call: &str, agent: &WorkflowAgent<'_>, now: u64) {
		let id = format!("{call}/{}", agent.index);
		if !self.tools.contains_key(&id) {
			self.add_workflow_agent(call, &id, agent, now);
		}
		if let Some((tool, subject)) = agent.step {
			self.workflow_step(&id, tool, subject.unwrap_or_default(), now);
		}
		self.subagent_spent(&id, Spent {
			tokens:  agent.usage.tokens,
			context: None,
			tools:   agent.usage.tools,
			took:    agent.usage.took,
		});
		let status = match agent.state {
			AgentState::Queued => ToolStatus::Pending,
			AgentState::Running => ToolStatus::Running,
			AgentState::Ended(outcome) => settled(outcome),
		};
		if self.tool(&id).is_some_and(|tool| tool.status == status) {
			return;
		}
		if let Some(row) = self.agents.iter_mut().find(|row| row.call == id) {
			row.why = agent.error.map(str::to_owned);
		}
		let said = self.with_tool(&id, |tool| {
			tool.status = status;
			tool.started = agent.started.unwrap_or(tool.started);
			tool.took = status.settled().then(|| {
				let took = agent.usage.took;
				took.unwrap_or_else(|| now.saturating_sub(tool.started))
			});
			if let Some(model) = agent.model {
				set_input(tool, "model", model);
			}
			let start = tool.said.len();
			if let Some(result) = agent.result.filter(|_| status == ToolStatus::Done) {
				tool.said.push_str(result);
			}
			start..tool.said.len()
		});
		if status.settled() {
			self.end_child_calls(&id, status, now);
		}
		if let Some(range) = said.filter(|range| !range.is_empty())
			&& let Some(stream) = self.stream_mut(&id)
		{
			stream.chunk(range, false, now);
		}
	}

	/// The first word of `agent`: its card, waiting for its turn.
	fn add_workflow_agent(&mut self, call: &str, id: &str, agent: &WorkflowAgent<'_>, now: u64) {
		// The subagent whose call this is runs it.
		let owner = self
			.tool(call)
			.and_then(|tool| tool.parent.as_ref())
			.and_then(|parent| self.agents.iter().find(|agent| agent.call == *parent));
		let depth = owner.map_or_default(|owner| owner.depth + 1);
		let owner = owner.map(|owner| owner.call.clone());
		let mut tool = Tool::new(id.to_owned(), agent.started.unwrap_or(now));
		tool.given = Some("Agent".to_owned());
		agent.label.clone_into(&mut tool.title);
		tool.kind = acp::ToolKind::Think;
		tool.raw_input = Some(json!({ "name": agent.label }));
		for (key, value) in [
			("prompt", agent.prompt),
			("phase", agent.phase),
			("subagent_type", agent.kind),
			("model", agent.model),
		] {
			if let Some(value) = value {
				set_input(&mut tool, key, value);
			}
		}
		tool.resolve();
		self.place(tool, Some(call.to_owned()), now);
		let alias = self.alias(agent.label, id);
		let task = agent.prompt.unwrap_or_default().to_owned();
		let log = Log::Native(Stream::default());
		self.agents.push(Agent {
			alias,
			// It goes on past the turn, as one with a session does.
			id: id.to_owned(),
			owner,
			depth,
			..Agent::new(log, id.to_owned(), agent.label.to_owned(), task, false)
		});
	}

	/// Agent `id` is at a call of `tool` on `subject`. A snapshot has only the
	/// latest one, so those between two snapshots are missing.
	fn workflow_step(&mut self, id: &str, tool: &str, subject: &str, now: u64) {
		let Some(agent) = self.tool(id) else {
			return;
		};
		let count = agent.children.len();
		let last = agent.children.last().cloned();
		if let Some(last) = last {
			let same = |call: &Tool| call.given.as_deref() == Some(tool) && call.title == subject;
			if self.tool(&last).is_some_and(same) {
				return;
			}
			self.with_tool(&last, |call| {
				if !call.status.settled() {
					finish_call(call, ToolStatus::Done, now);
				}
			});
		}
		let mut call = Tool::new(format!("{id}/{count}"), now);
		call.given = Some(tool.to_owned());
		subject.clone_into(&mut call.title);
		call.status = ToolStatus::Running;
		call.raw_input = Some(step_input(tool, subject)).filter(|input| !input.is_null());
		call.resolve();
		self.place(call, Some(id.to_owned()), now);
	}

	/// The workflow of call `call` ended, and with it what still ran.
	fn workflow_ended(&mut self, call: &str, end: &TaskEnd<'_>, now: u64) {
		let Some(tool) = self.tool(call) else {
			return;
		};
		let name = tool.workflow_name().unwrap_or("Workflow").to_owned();
		let started = tool.started;
		let left: Vec<String> = tool
			.children
			.iter()
			.filter(|id| self.tool(id).is_some_and(|agent| !agent.status.settled()))
			.cloned()
			.collect();
		for id in left {
			self.with_tool(&id, |agent| finish_call(agent, ToolStatus::Cancelled, now));
			self.end_child_calls(&id, ToolStatus::Cancelled, now);
		}
		let ended = settled(end.outcome);
		let took = now.saturating_sub(started);
		self.with_tool(call, |tool| {
			tool.took = Some(took);
			if ended != ToolStatus::Done {
				tool.status = ended;
				end.summary.unwrap_or_default().clone_into(&mut tool.said);
			}
		});
		if self.outlived(call) {
			self.receipt(Receipt { call: call.to_owned(), agent: false, name, ended, took }, now);
		}
	}
}
