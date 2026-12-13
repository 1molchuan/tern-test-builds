//! Subagent rows and fold lookups: tracking spawned agents and revealing their
//! cards.

use super::*;
use crate::agy;

/// A task with its own local transcript, borrowed by the tray and child view.
#[derive(Clone, Copy)]
pub struct Observed<'a> {
	/// Unique label used by the tray and the phone's agent switcher.
	pub name:   &'a str,
	/// Launch card, showing the child's lifetime rather than the spawn duration.
	pub tool:   &'a Tool,
	/// The child's assignment.
	pub prompt: &'a str,
	/// Its visible conversation, never submitted to the parent.
	pub log:    &'a Transcript,
}

impl Observed<'_> {
	/// Number of tools launched, including calls still running.
	pub fn tools(&self) -> usize {
		self.log.tools.len()
	}

	/// Latest activity, keeping reports in order with the calls that preceded
	/// them.
	pub fn activity(&self) -> &str {
		for item in self.log.items.iter().rev() {
			match &item.entry {
				Entry::Notice { text, .. } => return text,
				Entry::Turn(turn) => {
					for block in turn.blocks.iter().rev() {
						match block {
							Block::Text(text, _) => return text,
							Block::Tool(tool) => {
								let args = tool.raw_input.as_ref();
								return ["toolSummary", "CommandLine", "Path", "Query"]
									.iter()
									.find_map(|key| args?.get(*key)?.as_str())
									.unwrap_or(&tool.title);
							},
							_ => {},
						}
					}
				},
				_ => {},
			}
		}
		self.prompt
	}
}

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
					log: None,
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

	/// Antigravity's `completed` refers to the launch, not its child. A
	/// successful message to an existing child can wake it again.
	pub(crate) fn agy_launch(&mut self, id: &str) -> Option<String> {
		let tool = self.tool(id)?;
		if tool.status != ToolStatus::Done {
			return None;
		}
		let input = |key: &str| {
			tool
				.raw_input
				.as_ref()?
				.get(key)?
				.as_str()
				.filter(|s| !s.is_empty())
		};
		let given = tool
			.given
			.as_deref()
			.or_else(|| tool.title.strip_prefix("Run "))?;
		if given == "send_message" {
			let recipient = input("Recipient")?;
			return self
				.agents
				.iter()
				.find(|a| a.log.is_some() && a.id == recipient)
				.map(|a| a.call.clone());
		}
		if given != "invoke_subagent" || self.agents.iter().any(|a| a.call == id) {
			return None;
		}

		// `focus:<name>` and the tray's `ref` use the same display name.
		let role = input("Role")
			.or_else(|| input("TypeName"))
			.map(str::trim)
			.filter(|name| !name.is_empty())
			.unwrap_or(id)
			.replace('>', ".");
		let mut name = role.clone();
		let mut n = 1;
		while matches!(name.as_str(), "done" | "Main") || self.agents.iter().any(|a| a.name == name) {
			n += 1;
			name = format!("{role} ({n})");
		}
		let task = input("Prompt").unwrap_or_default().to_owned();
		self.agents.push(Agent {
			log: Some(Box::default()),
			id: String::new(),
			call: id.to_owned(),
			owner: None,
			name,
			task,
			depth: 0,
			state: None,
			cancellable: false,
			prompted: false,
		});
		self.with_tool(id, |tool| {
			tool.status = ToolStatus::Running;
			tool.took = None;
		});
		Some(id.to_owned())
	}

	/// Append only to the verified launch. A lost observation is not a
	/// successful result and must not leave the tray ticking indefinitely.
	pub(crate) fn observe(&mut self, parent: &str, update: agy::Update, now: u64) {
		let Some(tool) = self.tool(&update.call) else {
			return;
		};
		let old_status = tool.status;
		let Some(agent) = self.agents.iter_mut().find(|a| a.call == update.call) else {
			return;
		};
		let Some(log) = &mut agent.log else { return };
		if !agent.id.is_empty() && agent.id != update.session {
			return;
		}
		agent.id = update.session;
		for step in update.steps {
			log.apply_step(step, parent, &agent.id);
		}
		let disconnected = update.status == ToolStatus::Pending;
		let status = if disconnected {
			ToolStatus::Cancelled
		} else {
			update.status
		};
		if status.settled() {
			for item in &mut log.items {
				if let Entry::Turn(turn) = &mut item.entry {
					settle(turn, status, &HashSet::new(), now);
					item.rev += 1;
				}
			}
		}
		// The separate log updates the tray and the child view. Rebuild the
		// parent's whole turn only when the launch card itself changes.
		if old_status == status && !status.settled() {
			return;
		}
		let report = if status.settled() {
			log.last_assistant_text()
		} else {
			None
		};
		self.with_tool(&update.call, |tool| {
			tool.status = status;
			tool.note = disconnected.then_some("disconnected");
			tool.took = status.settled().then(|| now.saturating_sub(tool.started));
			tool.said = report.unwrap_or_default();
		});
	}

	/// The tasks that can open a dedicated transcript.
	pub(crate) fn observed(&self) -> impl Iterator<Item = Observed<'_>> {
		self.agents.iter().filter_map(|a| {
			Some(Observed {
				name:   &a.name,
				tool:   self.tool(&a.call)?,
				prompt: &a.task,
				log:    a.log.as_deref()?,
			})
		})
	}

	/// Fold state belongs to the displayed conversation, not its parent.
	pub(crate) fn observed_mut(&mut self, call: &str) -> Option<&mut Self> {
		self
			.agents
			.iter_mut()
			.find(|a| a.call == call)?
			.log
			.as_deref_mut()
	}

	/// Stop observing when switching to a different session without a replay.
	pub(crate) fn forget_observed(&mut self) {
		self.agent_gone(now_ms());
		self.agents.retain(|a| a.log.is_none());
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
		let tools = agent.log.as_ref().map_or_else(
			|| {
				tool.map_or_default(|tool| {
					tool
						.children
						.iter()
						.filter(|child| !self.agents.iter().any(|a| &a.call == *child))
						.count()
				})
			},
			|log| log.tools.len(),
		);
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
			output: match &agent.log {
				Some(log) if !status.settled() => log.last_assistant_text().unwrap_or_default(),
				_ => tool.map_or_default(|tool| tool.said.clone()),
			},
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
