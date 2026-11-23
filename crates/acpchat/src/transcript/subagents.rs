//! Subagent rows and fold lookups: tracking spawned agents and revealing their
//! cards.

use super::*;

impl Transcript {
	/// A subagent spawned or settled. `owner`: `None` = the open session,
	/// `Some(child id)` = a subagent's session.
	///
	/// A spawn draws as a running `task` call keyed by the child's session id
	/// (`<id>#<n>` when that key is taken, a re-spawn) in the turn updates
	/// land in, or under the owner's card; it claims the child's thread for
	/// [`Transcript::apply_thread`]. A repeated spawn of a running child is
	/// ignored. A state settles the card (a disconnected child is done with a
	/// `disconnected` note) and drops the child's later updates.
	pub fn subagent(&mut self, owner: Option<&str>, update: Subagent, now: u64) {
		match update {
			Subagent::Spawned { id, name, task, prompt } => {
				if self
					.agents
					.iter()
					.any(|agent| agent.id == id && agent.state.is_none())
				{
					tracing::debug!(id, "subagent announced again while running; ignored");
					return;
				}
				let mut call = id.clone();
				let mut n = 1;
				while self.tools.contains_key(&call) {
					n += 1;
					call = format!("{id}#{n}");
				}
				let owner = owner.and_then(|owner| self.agents.iter().rev().find(|a| a.id == owner));
				let depth = owner.map_or_default(|owner| owner.depth + 1);
				let parent = owner.map(|owner| owner.call.clone());
				let mut tool = Tool::new(call.clone(), now);
				tool.given = Some("Agent".to_owned());
				tool.title.clone_from(&name);
				tool.kind = acp::ToolKind::Think;
				tool.status = ToolStatus::Running;
				let prompt = prompt.unwrap_or_else(|| task.clone());
				tool.raw_input = Some(json!({"name": name, "prompt": prompt}));
				tool.resolve();
				self.place(tool, parent.clone(), now);
				self.threads.insert(id.clone(), call.clone());
				self.agents.push(Agent {
					id,
					call,
					owner: parent,
					name,
					task,
					depth,
					state: None,
					cancellable: false,
					prompted: false,
				});
			},
			Subagent::State { id, state } => {
				let Some(agent) = self
					.agents
					.iter_mut()
					.rev()
					.find(|agent| agent.id == id && agent.state.is_none())
				else {
					tracing::debug!(id, ?state, "state of an unknown or settled subagent; dropped");
					return;
				};
				agent.state = Some(state);
				let call = agent.call.clone();
				let (status, note) = match state {
					SubagentState::Completed => (ToolStatus::Done, None),
					SubagentState::Failed => (ToolStatus::Error, None),
					SubagentState::Cancelled => (ToolStatus::Cancelled, None),
					SubagentState::Disconnected => (ToolStatus::Done, Some("disconnected")),
				};
				self.with_tool(&call, |tool| {
					tool.status = status;
					tool.note = note;
					tool.took = Some(now.saturating_sub(tool.started));
				});
			},
		}
	}

	/// The subagents of the open session (roster), depth-first: each one
	/// right after its owner, siblings in spawn order.
	pub fn subagents(&self) -> Vec<SubagentRow> {
		let known = |call: &str| self.agents.iter().any(|a| a.call == call);
		let mut stack: Vec<&Agent> = self
			.agents
			.iter()
			.filter(|agent| agent.owner.as_deref().is_none_or(|owner| !known(owner)))
			.rev()
			.collect();
		let mut rows = Vec::with_capacity(self.agents.len());
		while let Some(agent) = stack.pop() {
			rows.push(self.subagent_row(agent));
			stack.extend(
				self
					.agents
					.iter()
					.filter(|child| child.owner.as_deref() == Some(agent.call.as_str()))
					.rev(),
			);
		}
		rows
	}

	/// The roster row of `agent`.
	pub(super) fn subagent_row(&self, agent: &Agent) -> SubagentRow {
		let tool = self.tool(&agent.call);
		let tools = tool.map_or_default(|tool| {
			tool
				.children
				.iter()
				.filter(|child| !self.agents.iter().any(|a| &a.call == *child))
				.count()
		});
		let status = tool.map_or(ToolStatus::Pending, |tool| tool.status);
		SubagentRow {
			id: agent.call.clone(),
			name: agent.name.clone(),
			task: agent.task.clone(),
			status,
			started: tool.map_or_default(|tool| tool.started),
			took: tool.and_then(|tool| tool.took),
			tools,
			depth: agent.depth,
			output: tool.map_or_default(|tool| tool.said.clone()),
			session: agent.id.clone(),
			cancellable: agent.cancellable && !status.settled(),
		}
	}

	/// The fold keys to open, outermost first, so call `id`'s card and its
	/// contents show: for the call and each call enclosing it, its card's key
	/// (the first read's id for a grouped read) and its agent nodes' keys
	/// (`<id>/agent`, or `<id>/<thread>` for a Codex collab call). Empty for
	/// an unknown call.
	pub fn reveal_folds(&self, id: &str) -> Vec<String> {
		let mut chain = Vec::new();
		let mut at = self.tool(id);
		while let Some(tool) = at
			&& chain.len() < 16
		{
			chain.push(tool);
			at = tool.parent.as_deref().and_then(|parent| self.tool(parent));
		}
		let mut keys = Vec::with_capacity(chain.len() * 2);
		for tool in chain.into_iter().rev() {
			keys.push(self.card_key(&tool.id).unwrap_or_else(|| tool.id.clone()));
			let threads = receiver_threads(tool);
			if threads.is_empty() {
				keys.push(format!("{}/agent", tool.id));
			} else {
				keys.extend(threads.iter().map(|thread| format!("{}/{thread}", tool.id)));
			}
		}
		keys
	}

	/// The fold key of the card drawing call `id`: a top-level read in a run
	/// of two or more draws in the run's card, keyed by its first read (see
	/// `view::transcript::tool_node`); any other call is its own card.
	pub(super) fn card_key(&self, id: &str) -> Option<String> {
		let loc = self.tools.get(id)?;
		let Slot::Block(i) = loc.slot else {
			return Some(id.to_owned());
		};
		let Entry::Turn(turn) = &self.items.get(loc.entry)?.entry else {
			return None;
		};
		let read = |b: &Block| matches!(b, Block::Tool(tool) if tool.groups_as_read());
		if !turn.blocks.get(i).is_some_and(read) {
			return Some(id.to_owned());
		}
		let start = turn.blocks[..i]
			.iter()
			.rposition(|b| !read(b))
			.map_or_default(|p| p + 1);
		let len = turn.blocks[start..].iter().take_while(|&b| read(b)).count();
		match &turn.blocks[start] {
			Block::Tool(first) if len > 1 => Some(first.id.clone()),
			_ => Some(id.to_owned()),
		}
	}

	/// How many subagents are running.
	pub fn running_subagents(&self) -> usize {
		self
			.agents
			.iter()
			.filter(|agent| {
				self
					.tool(&agent.call)
					.is_some_and(|tool| !tool.status.settled())
			})
			.count()
	}
}
