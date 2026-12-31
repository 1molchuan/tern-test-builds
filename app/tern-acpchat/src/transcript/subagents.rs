//! Subagent rows and fold lookups: tracking spawned agents and revealing their
//! cards.

use std::{
	borrow::Cow,
	iter,
	ops::{Deref, Range},
};

use super::*;
use crate::agy;

/// The note of a subagent waiting for the user.
pub const NEEDS_INPUT: &str = "needs input";

/// About how many bytes of pictures [`Transcript::show_pictures`] reads at a
/// time. Most subagents looked at less in all, some at over 30 MB.
const PICTURES_AT_ONCE: usize = 2 << 20;

/// Local logs have their own tools. Native sessions share their tools and
/// message payloads with the parent card and only index the event order.
#[derive(Debug)]
pub enum Log {
	/// Antigravity's separately recorded conversation.
	Local(Box<LocalLog>),
	/// ACP updates in the parent transcript.
	Native(Stream),
}

impl Log {
	/// Fold a call only in this child's view.
	pub fn toggle(&mut self, key: &str, collapsed: bool) {
		match self {
			Self::Local(t) => t.transcript.toggle(key, collapsed),
			Self::Native(s) => {
				s.folds.overrides.insert(key.to_owned(), collapsed);
				s.rev += 1;
			},
		}
	}

	/// Expand all calls in this conversation or restore their default folds.
	pub fn expand_all(&mut self) {
		match self {
			Self::Local(t) => {
				t.transcript.expand_all();
			},
			Self::Native(s) => {
				s.folds.expand_all();
				s.rev += 1;
			},
		}
	}
}

/// An agy transcript with the positions of receipts for its parent's messages.
#[derive(Debug, Default)]
pub struct LocalLog {
	transcript: Transcript,
	deliveries: Vec<Delivery>,
	/// Invalidates the view for messages after the last entry.
	tail_rev:   u64,
}

#[derive(Debug)]
struct Delivery {
	entry: usize,
	block: usize,
	step:  u64,
	call:  String,
	text:  String,
}

impl Deref for LocalLog {
	type Target = Transcript;

	fn deref(&self) -> &Transcript {
		&self.transcript
	}
}

impl LocalLog {
	fn step(&mut self, step: agy::Step, parent: &str, child: &str) {
		let Some((index, call, text)) = step.delivered(parent) else {
			let last_delivery = self.deliveries.last().map(|d| (d.entry, d.block));
			self
				.transcript
				.apply_step(step, parent, child, last_delivery);
			return;
		};
		if self
			.deliveries
			.iter()
			.any(|d| d.step == index || d.call == call)
		{
			return;
		}
		// Keep the boundary outside the turn's blocks: reports, tools and their
		// results must still use the original turn.
		let end = self.items.len();
		let (entry, block) = match self.items.last().map(|item| &item.entry) {
			Some(Entry::Turn(turn)) => (end - 1, turn.blocks.len()),
			_ => (end, 0),
		};
		self.deliveries.push(Delivery {
			entry,
			block,
			step: index,
			call: call.to_owned(),
			text: text.to_owned(),
		});
		self.invalidate(entry);
	}

	fn invalidate(&mut self, entry: usize) {
		if let Some(item) = self.transcript.items.get_mut(entry) {
			item.rev += 1;
		} else {
			self.tail_rev += 1;
		}
	}
}

fn agy_name(tool: &Tool) -> Option<&str> {
	tool
		.given
		.as_deref()
		.or_else(|| tool.title.strip_prefix("Run "))
}

/// The native view's references into its parent card, plus local fold choices.
#[derive(Debug, Default)]
pub struct Stream {
	parts:     Vec<Part>,
	/// Fold choices independent of the enclosing task card.
	pub folds: Folds,
	/// Fold changes invalidate the child without rebuilding the parent.
	pub rev:   u64,
}

#[derive(Debug)]
enum Part {
	Call(usize),
	Plan {
		key:     String,
		entries: Vec<acp::PlanEntry>,
	},
	Said(Range<usize>),
	Thought {
		text:    Range<usize>,
		started: u64,
		/// How long it lasted, once a call or a reply followed (ms).
		took:    Option<u64>,
	},
	Relay((String, String)),
}

impl Stream {
	/// A child owns its plan ids. Replace the checklist where it first
	/// appeared, invalidating only this conversation's cached nodes.
	pub(super) fn plan(&mut self, id: Option<&str>, entries: Vec<acp::PlanEntry>, now: u64) {
		let key = id.map_or_else(|| "plan".to_owned(), |id| format!("{id}/plan"));
		let at = self
			.parts
			.iter()
			.position(|part| matches!(part, Part::Plan { key: old, .. } if *old == key));
		match (at, entries.is_empty()) {
			(Some(i), true) => {
				self.parts.remove(i);
			},
			(Some(i), false) => self.parts[i] = Part::Plan { key, entries },
			(None, false) => {
				self.end_thought(now);
				self.parts.push(Part::Plan { key, entries });
			},
			(None, true) => return,
		}
		self.rev += 1;
	}

	pub(super) fn call(&mut self, index: usize, now: u64) {
		self.end_thought(now);
		self.parts.push(Part::Call(index));
	}

	pub(super) fn chunk(&mut self, range: Range<usize>, thought: bool, now: u64) {
		match (self.parts.last_mut(), thought) {
			(Some(Part::Thought { text: last, took: None, .. }), true)
			| (Some(Part::Said(last)), false)
				if last.end == range.start =>
			{
				last.end = range.end;
			},
			(_, true) => {
				self
					.parts
					.push(Part::Thought { text: range, started: now, took: None });
			},
			(_, false) => {
				self.end_thought(now);
				self.parts.push(Part::Said(range));
			},
		}
	}

	/// Ends the thought the child was at, if any, at `now`.
	fn end_thought(&mut self, now: u64) {
		if let Some(Part::Thought { started, took, .. }) = self.parts.last_mut() {
			took.get_or_insert_with(|| now.saturating_sub(*started));
		}
	}

	pub(super) fn relay(&mut self, key: (String, String)) {
		if !self
			.parts
			.iter()
			.any(|p| matches!(p, Part::Relay(k) if k == &key))
		{
			self.parts.push(Part::Relay(key));
		}
	}
}

/// What a subagent used, as far as its agent says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spent {
	/// Tokens over its whole run.
	pub tokens:  Option<u64>,
	/// Tokens in its context and the window.
	pub context: Option<(u64, u64)>,
	/// Calls it made.
	pub tools:   Option<u64>,
	/// How long it worked (ms).
	pub took:    Option<u64>,
}

impl Spent {
	/// `self`, and where it says nothing what `other` says.
	fn or(self, other: Self) -> Self {
		Self {
			tokens:  self.tokens.or(other.tokens),
			context: self.context.or(other.context),
			tools:   self.tools.or(other.tools),
			took:    self.took.or(other.took),
		}
	}
}

/// The state a Codex collab call gives a thread
/// (`agentsStates[thread].status`).
pub fn thread_status(status: &str) -> Option<ToolStatus> {
	Some(match status {
		"pendingInit" => ToolStatus::Pending,
		"running" => ToolStatus::Running,
		"completed" | "shutdown" => ToolStatus::Done,
		"errored" | "notFound" => ToolStatus::Error,
		"interrupted" => ToolStatus::Cancelled,
		_ => return None,
	})
}

/// A thread id short enough to name an agent by.
pub fn short_id(id: &str) -> String {
	if id.chars().count() <= 12 {
		id.to_owned()
	} else {
		id.chars().take(8).collect()
	}
}

/// A visible part of a native child session, in arrival order.
pub enum ChildPart<'a> {
	/// A message sent to the child.
	Prompt(&'a str),
	/// A visible assistant reply or handback.
	Reply(&'a str),
	/// A public ACP thought summary.
	Thought {
		/// Its text.
		text:    &'a str,
		/// When it started (wall-clock ms).
		started: u64,
		/// How long it lasted, once a call or a reply followed (ms).
		took:    Option<u64>,
	},
	/// A call, including any nested subagent task.
	Call(&'a Tool),
	/// This child's checklist, with its own fold key.
	Plan { key: &'a str, entries: &'a [acp::PlanEntry] },
}

/// A task with its own transcript, borrowed by the tray and child view.
#[derive(Clone, Copy)]
pub struct Observed<'a> {
	/// Unique label used by the tray and the phone's agent switcher.
	pub name:   &'a str,
	/// Launch card, showing the child's lifetime rather than the spawn duration.
	pub tool:   &'a Tool,
	/// The child's assignment.
	pub prompt: &'a str,
	/// Its visible conversation, never submitted to the parent.
	pub log:    &'a Log,
	/// Where the child view looks up parent calls and messages.
	pub parent: &'a Transcript,
	/// The revision of the turn containing the launch and all nested calls.
	pub rev:    u64,
	/// What the transcript keeps of it.
	agent:      &'a Agent,
}

impl<'a> Observed<'a> {
	/// The local view's revision for deliveries after its last entry.
	pub(crate) fn tail_rev(self) -> u64 {
		match self.log {
			Log::Local(log) => log.tail_rev,
			Log::Native(_) => 0,
		}
	}

	/// Assignments within or before an entry, in delivery order. The log can
	/// be read before ACP replays the corresponding completed call.
	pub(crate) fn follow_ups(self, entry: usize) -> impl Iterator<Item = (usize, u64, &'a str)> {
		let deliveries = match self.log {
			Log::Local(log) => log.deliveries.as_slice(),
			Log::Native(_) => &[],
		};
		let start = deliveries.partition_point(|delivery| delivery.entry < entry);
		deliveries[start..]
			.iter()
			.take_while(move |delivery| delivery.entry == entry)
			.filter_map(move |delivery| {
				let loc = self.parent.tools.get(&delivery.call)?;
				if loc.entry < self.parent.session_start || !matches!(loc.slot, Slot::Block(_)) {
					return None;
				}
				let tool = self.parent.tool(&delivery.call)?;
				if tool.status != ToolStatus::Done
					|| agy_name(tool) != Some("send_message")
					|| agy::caller(&tool.id).is_some()
				{
					return None;
				}
				let input = tool.raw_input.as_ref()?;
				let text = input.get("Message")?.as_str()?;
				(Some(input.get("Recipient")?.as_str()?) == self.session()
					&& text == delivery.text
					&& !text.trim().is_empty())
				.then_some((delivery.block, delivery.step, text))
			})
	}

	/// Its session, when it has one of its own.
	pub fn session(&self) -> Option<&'a str> {
		Some(self.agent.id.as_str()).filter(|id| !id.is_empty())
	}

	/// Whether the client may stop its work now.
	pub const fn stoppable(&self) -> bool {
		self.agent.cancellable && !self.tool.status.settled()
	}

	/// Whether it is at work and its agent will hear how it ends.
	pub const fn runs(&self) -> bool {
		!self.agent.lost && !self.tool.status.settled()
	}

	/// Whether it waits for the user.
	pub fn waits(&self) -> bool {
		self.tool.note == Some(NEEDS_INPUT) && !self.tool.status.settled()
	}

	/// Whether it finished and the user hasn't looked since.
	pub const fn unread(&self) -> bool {
		self.tool.status.settled() && !self.agent.seen
	}

	/// What it was asked to do, whether or not its conversation shows it.
	pub fn task(&self) -> &'a str {
		self
			.tool
			.raw_input
			.as_ref()
			.and_then(|input| input.get("prompt"))
			.and_then(Value::as_str)
			.filter(|prompt| !prompt.trim().is_empty())
			.unwrap_or(&self.agent.task)
	}

	/// The names of the subagents it runs under, outermost first.
	pub fn above(&self) -> Vec<&'a str> {
		self.owners().into_iter().map(Agent::label).collect()
	}

	/// The calls of the subagents it runs under, outermost first, and its own.
	pub fn path(&self) -> impl Iterator<Item = &'a str> {
		self
			.owners()
			.into_iter()
			.chain([self.agent])
			.map(|agent| agent.call.as_str())
	}

	/// The subagents it runs under, outermost first.
	fn owners(&self) -> Vec<&'a Agent> {
		let mut owners = Vec::with_capacity(self.agent.depth);
		let mut at = self.agent.owner.as_deref();
		while let Some(call) = at
			&& owners.len() < 16
			&& let Some(owner) = self.parent.agents.iter().find(|a| a.call == call)
		{
			owners.push(owner);
			at = owner.owner.as_deref();
		}
		owners.reverse();
		owners
	}

	/// What it used: its result's own figures (Claude's `AgentOutput`), else
	/// what the agent said on the way.
	pub fn spent(&self) -> Spent {
		let result = self
			.tool
			.meta
			.get("claudeCode")
			.and_then(|c| c.get("toolResponse"));
		let total = |key: &str| result?.get(key)?.as_u64();
		let counted = self.tools() as u64;
		Spent {
			tokens:  total("totalTokens"),
			context: None,
			tools:   total("totalToolUseCount"),
			took:    total("totalDurationMs"),
		}
		.or(self.agent.spent)
		.or(Spent { tools: (counted > 0).then_some(counted), ..Spent::default() })
	}

	/// Why it failed, as the agent said when it ended.
	pub fn why(&self) -> Option<&'a str> {
		self.agent.why.as_deref()
	}

	/// Its latest `count` calls, oldest first.
	pub fn latest(&self, count: usize) -> Vec<&'a Tool> {
		let mut calls: Vec<&'a Tool> = match self.log {
			Log::Native(_) => self
				.tool
				.children
				.iter()
				.rev()
				.filter_map(|id| self.parent.tool(id))
				.take(count)
				.collect(),
			Log::Local(log) => log
				.items
				.iter()
				.rev()
				.filter_map(|item| match &item.entry {
					Entry::Turn(turn) => Some(turn.blocks.iter().rev()),
					_ => None,
				})
				.flatten()
				.filter_map(|block| match block {
					Block::Tool(tool) => Some(&**tool),
					_ => None,
				})
				.take(count)
				.collect(),
		};
		calls.reverse();
		calls
	}

	/// When it last did something (wall-clock ms).
	pub fn acted(&self) -> u64 {
		let end = |tool: &Tool| tool.started + tool.took.unwrap_or(0);
		self
			.latest(1)
			.first()
			.map_or(0, |call| end(call))
			.max(end(self.tool))
	}

	/// The last thing it said.
	pub fn said(&self) -> Option<Cow<'a, str>> {
		match self.log {
			Log::Local(log) => log.last_assistant_text().map(Cow::Owned),
			Log::Native(_) => self.parts().rev().find_map(|part| match part {
				ChildPart::Reply(text) if !text.trim().is_empty() => Some(Cow::Borrowed(text)),
				_ => None,
			}),
		}
	}

	/// Whether its calls are only those its agent happened to tell of, without
	/// when they ran, as for an agent of a workflow.
	pub fn sampled(&self) -> bool {
		let parent = self.tool.parent.as_deref();
		parent
			.and_then(|call| self.parent.tool(call))
			.is_some_and(Tool::runs_workflow)
	}

	/// Number of tools launched, including calls still running.
	pub fn tools(&self) -> usize {
		match self.log {
			Log::Local(log) => log.tools.len(),
			Log::Native(_) => self.tool.children.len(),
		}
	}

	/// Resolve the native event index against the current payloads. Patches to
	/// an earlier tool or message replace it in place.
	pub fn parts(self) -> impl DoubleEndedIterator<Item = ChildPart<'a>> {
		let parts = match self.log {
			Log::Native(stream) => stream.parts.as_slice(),
			Log::Local(_) => &[],
		};
		parts.iter().filter_map(move |part| {
			Some(match part {
				Part::Call(i) => ChildPart::Call(self.parent.tool(&self.tool.children[*i])?),
				Part::Plan { key, entries } => ChildPart::Plan { key, entries },
				Part::Said(range) => ChildPart::Reply(self.tool.said.get(range.clone())?),
				Part::Thought { text, started, took } => ChildPart::Thought {
					text:    self.tool.thought.get(text.clone())?,
					started: *started,
					took:    *took,
				},
				Part::Relay(key) => {
					let relay = self.parent.relays.get(key)?;
					if relay.text.is_empty() {
						return None;
					}
					if relay.to_child {
						ChildPart::Prompt(&relay.text)
					} else {
						ChildPart::Reply(&relay.text)
					}
				},
			})
		})
	}

	/// Latest activity, keeping reports in order with the calls that preceded
	/// them.
	pub fn activity(&self) -> &'a str {
		let Log::Local(log) = self.log else {
			return match self.parts().next_back() {
				Some(ChildPart::Call(tool)) => tool.title.as_str(),
				Some(ChildPart::Plan { entries, .. }) => in_progress(entries).unwrap_or(self.prompt),
				Some(
					ChildPart::Reply(text) | ChildPart::Prompt(text) | ChildPart::Thought { text, .. },
				) => text,
				None => self.prompt,
			};
		};
		for item in log.items.iter().rev() {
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

impl Agent {
	/// A subagent that just started, its card call `call`.
	pub(super) const fn new(log: Log, call: String, name: String, task: String, seen: bool) -> Self {
		Self {
			log,
			alias: None,
			id: String::new(),
			call,
			owner: None,
			name,
			task,
			depth: 0,
			state: None,
			cancellable: false,
			prompted: false,
			dismissed: false,
			spent: Spent { tokens: None, context: None, tools: None, took: None },
			why: None,
			seen,
			thread: false,
			lost: false,
		}
	}

	fn label(&self) -> &str {
		self.alias.as_deref().unwrap_or(&self.name)
	}

	/// Whether it has a session of its own, which goes on past the turn that
	/// started it. A task that is a call of its parent's ends with that call.
	pub(super) const fn outlives_its_turn(&self) -> bool {
		!self.id.is_empty() || matches!(self.log, Log::Local(_))
	}
}

impl Transcript {
	/// `focus:<label>` and the tray's `ref` use the same name. The launch
	/// id stays the selection key across title changes and re-spawns.
	pub(super) fn alias(&self, name: &str, call: &str) -> Option<String> {
		let base = match name.trim() {
			"" => call,
			label => label,
		};
		let clean;
		let base = if base.contains('>') {
			clean = base.replace('>', ".");
			clean.as_str()
		} else {
			base
		};
		let taken = |s: &str| {
			matches!(s, "Main" | "done")
				|| self.agents.iter().any(|a| a.call != call && a.label() == s)
		};
		if !taken(base) {
			return (base != name).then(|| base.to_owned());
		}
		let mut n = 2;
		loop {
			let label = format!("{base} ({n})");
			if !taken(&label) {
				return Some(label);
			}
			n += 1;
		}
	}

	pub(super) fn stream_mut(&mut self, call: &str) -> Option<&mut Stream> {
		match &mut self.agents.iter_mut().find(|a| a.call == call)?.log {
			Log::Native(s) => Some(s),
			Log::Local(_) => None,
		}
	}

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
				if let Some(agent) = self
					.agents
					.iter_mut()
					.find(|agent| agent.id == id && agent.state.is_none())
				{
					if agent.thread {
						// A collab call named it first.
						agent.thread = false;
						agent.task = task;
						let call = agent.call.clone();
						self.rename(&call, &name);
						return;
					}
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
				let alias = self.alias(&name, &call);
				let seen = self.live.is_none();
				let log = Log::Native(Stream::default());
				self.agents.push(Agent {
					alias,
					id,
					owner: parent,
					depth,
					..Agent::new(log, call, name, task, seen)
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
				self.end_child_calls(&call, status, now);
				self.agent_receipt(&call, status, now);
			},
		}
	}

	/// The subagent of call `call` is called `name` from here on.
	fn rename(&mut self, call: &str, name: &str) {
		let alias = self.alias(name, call);
		if let Some(agent) = self.agents.iter_mut().find(|agent| agent.call == call) {
			agent.alias = alias;
			name.clone_into(&mut agent.name);
		}
		self.with_tool(call, |tool| {
			set_input(tool, "name", name);
			name.clone_into(&mut tool.title);
		});
	}

	/// Observes call `call` when it is a subagent's whole life: Claude's
	/// `Task`, Cursor's and others', whose calls and messages name it as their
	/// parent. What it is asked may arrive after the call, and names it.
	pub(super) fn track_task(&mut self, call: &str) {
		let Some(tool) = self.tool(call) else {
			return;
		};
		let is_task = tool.given.as_deref().is_some_and(|given| {
			matches!(given.to_ascii_lowercase().as_str(), "task" | "agent" | "subagent")
		});
		if !is_task || !receiver_threads(tool).is_empty() {
			return;
		}
		let input = |key: &str| {
			let value = tool.raw_input.as_ref()?.get(key)?.as_str()?;
			value.lines().map(str::trim).find(|line| !line.is_empty())
		};
		// `OpenCode`'s follow-up to a subagent already here.
		if input("sessionID").is_some_and(|id| self.agents.iter().any(|agent| agent.id == id)) {
			return;
		}
		let name = input("name")
			.or_else(|| input("description"))
			.or_else(|| input("subagent_type"))
			.unwrap_or("agent")
			.to_owned();
		let task = input("description")
			.or_else(|| input("prompt"))
			.unwrap_or_default()
			.to_owned();
		if let Some(at) = self.agents.iter().position(|agent| agent.call == call) {
			if !self.agents[at].outlives_its_turn()
				&& (self.agents[at].name != name || self.agents[at].task != task)
			{
				let alias = self.alias(&name, call);
				let agent = &mut self.agents[at];
				(agent.alias, agent.name, agent.task) = (alias, name, task);
			}
			return;
		}
		// What came before it was known for a subagent's: its calls, then
		// what it said.
		let mut stream = Stream::default();
		let then = tool.started;
		(0..tool.children.len()).for_each(|index| stream.call(index, then));
		for (text, thought) in [(&tool.thought, true), (&tool.said, false)] {
			if !text.is_empty() {
				stream.chunk(0..text.len(), thought, then);
			}
		}
		let owner = tool.parent.clone();
		let depth = self
			.agents
			.iter()
			.find(|agent| Some(&agent.call) == owner.as_ref())
			.map_or_default(|agent| agent.depth + 1);
		let alias = self.alias(&name, call);
		let seen = self.live.is_none();
		self.agents.push(Agent {
			alias,
			owner,
			depth,
			..Agent::new(Log::Native(stream), call.to_owned(), name, task, seen)
		});
	}

	/// An older Codex tells of its subagents only by the threads its collab
	/// calls name (`receiverThreadIds`, `agentThreadId`): each thread is a
	/// subagent of its own, with a card under the call that first named it,
	/// and stands where the latest call says (`agentsStates`,
	/// `activityKind`). The call itself ends once it handed the work over.
	pub(super) fn claim_threads(&mut self, id: &str, threads: Vec<String>, now: u64) {
		for thread in threads {
			let Some(input) = self.tool(id).and_then(|tool| tool.raw_input.as_ref()) else {
				return;
			};
			let field = |key: &str| {
				input
					.get(key)
					.and_then(Value::as_str)
					.filter(|text| !text.trim().is_empty())
			};
			let state = input.get("agentsStates").and_then(|all| all.get(&thread));
			let status = state
				.and_then(|s| s.get("status"))
				.and_then(Value::as_str)
				.and_then(thread_status)
				.or_else(|| {
					Some(match field("activityKind")? {
						"started" | "interacted" => ToolStatus::Running,
						"completed" => ToolStatus::Done,
						"interrupted" => ToolStatus::Cancelled,
						_ => return None,
					})
				});
			let report = state
				.and_then(|s| s.get("message"))
				.and_then(Value::as_str)
				.filter(|text| !text.trim().is_empty())
				.map(str::to_owned);
			if !self.agents.iter().any(|agent| agent.id == thread) {
				let name = field("agentPath")
					.and_then(|path| path.rsplit('/').find(|part| !part.is_empty()))
					.map_or_else(|| short_id(&thread), str::to_owned);
				let prompt = field("prompt").unwrap_or_default().to_owned();
				let (model, effort) =
					(field("model").map(str::to_owned), field("reasoningEffort").map(str::to_owned));
				// The subagent whose call this is runs it.
				let owner = self
					.tool(id)
					.and_then(|tool| tool.parent.as_ref())
					.and_then(|parent| self.agents.iter().find(|agent| agent.call == *parent));
				let (owner, depth) =
					(owner.map(|a| a.call.clone()), owner.map_or_default(|a| a.depth + 1));
				let mut tool = Tool::new(thread.clone(), now);
				tool.given = Some("Agent".to_owned());
				tool.title.clone_from(&name);
				tool.kind = acp::ToolKind::Think;
				tool.status = ToolStatus::Running;
				tool.raw_input = Some(json!({ "name": name }));
				for (key, value) in
					[("prompt", Some(prompt.clone())), ("model", model), ("effort", effort)]
				{
					set_input(&mut tool, key, value.as_deref().unwrap_or_default());
				}
				tool.resolve();
				self.place(tool, Some(id.to_owned()), now);
				self.threads.insert(thread.clone(), thread.clone());
				let alias = self.alias(&name, &thread);
				let seen = self.live.is_none();
				self.agents.push(Agent {
					alias,
					id: thread.clone(),
					owner,
					depth,
					thread: true,
					..Agent::new(Log::Native(Stream::default()), thread.clone(), name, prompt, seen)
				});
			}
			let live = self.live.is_some();
			let Some(agent) = self
				.agents
				.iter_mut()
				.find(|agent| agent.id == thread && agent.thread)
			else {
				continue;
			};
			let Some(status) = status else { continue };
			agent.seen &= status.settled() || !live;
			if status == ToolStatus::Error {
				agent.why.clone_from(&report);
			}
			let call = agent.call.clone();
			let said = self.with_tool(&call, |tool| {
				if tool.status != status {
					tool.status = status;
					tool.took = status.settled().then(|| now.saturating_sub(tool.started));
				}
				let start = tool.said.len();
				if status == ToolStatus::Done
					&& let Some(report) = report.filter(|report| !tool.said.contains(report.trim()))
				{
					tool.said.push_str(&report);
				}
				start..tool.said.len()
			});
			if let Some(range) = said.filter(|range| !range.is_empty())
				&& let Some(stream) = self.stream_mut(&call)
			{
				stream.chunk(range, false, now);
			}
			if status.settled() {
				self.end_child_calls(&call, status, now);
			}
		}
	}

	/// The turn ended. An older Codex says how a subagent ended only when it
	/// waits for it: one it never waited for ended with its last message.
	pub(super) fn end_threads(&mut self, now: u64) {
		let ended: Vec<String> = self
			.agents
			.iter()
			.filter(|agent| {
				let Log::Native(stream) = &agent.log else {
					return false;
				};
				agent.thread
					&& matches!(stream.parts.last(), Some(Part::Said(_)))
					&& self
						.tool(&agent.call)
						.is_some_and(|tool| !tool.status.settled())
			})
			.map(|agent| agent.call.clone())
			.collect();
		for call in ended {
			self.with_tool(&call, |tool| finish_call(tool, ToolStatus::Done, now));
			self.end_child_calls(&call, ToolStatus::Done, now);
		}
	}

	/// Keeps what the agent said subagent `id` (its session or its card's
	/// call) used.
	pub fn subagent_spent(&mut self, id: &str, spent: Spent) {
		let Some(agent) = self
			.agents
			.iter_mut()
			.rev()
			.find(|agent| agent.id == id || agent.call == id)
		else {
			return;
		};
		let spent = spent.or(agent.spent);
		if agent.spent != spent {
			agent.spent = spent;
			let call = agent.call.clone();
			self.with_tool(&call, |_| {});
		}
	}

	/// The user looked at the subagent of call `call`: once it finished, its
	/// result isn't new any more.
	pub fn saw_subagent(&mut self, call: &str) {
		if self.tool(call).is_some_and(|tool| tool.status.settled())
			&& let Some(agent) = self.agents.iter_mut().find(|agent| agent.call == call)
		{
			agent.seen = true;
		}
	}

	/// The user saw every finished subagent's result.
	pub fn saw_finished(&mut self) {
		let finished: Vec<String> = self
			.observed()
			.filter(|agent| agent.unread())
			.map(|agent| agent.tool.id.clone())
			.collect();
		for call in finished {
			self.saw_subagent(&call);
		}
	}

	/// The user wrote `text` to the subagent of session `id`: it joins its
	/// conversation, its assignment staying what it was.
	pub fn told_subagent(&mut self, id: &str, text: String) {
		let Some(call) = self.threads.get(id).cloned() else {
			return;
		};
		// No message of the agent's has such an id.
		let key = (String::new(), format!("tern:{}", self.relays.len()));
		if let Some(stream) = self.stream_mut(&call) {
			stream.relay(key.clone());
			self
				.relays
				.insert(key, Relay { call: call.clone(), to_child: true, text });
			self.with_tool(&call, |_| {});
		}
	}

	/// Subagent `id` (its session or its card's call) runs on `model`, and
	/// failed for `why`, as far as its agent says.
	pub fn subagent_told(&mut self, id: &str, model: Option<&str>, why: Option<String>) {
		let Some(agent) = self
			.agents
			.iter_mut()
			.rev()
			.find(|agent| agent.id == id || agent.call == id)
		else {
			return;
		};
		if why.is_some() {
			agent.why = why;
		}
		let call = agent.call.clone();
		self.with_tool(&call, |tool| {
			if let Some(model) = model {
				set_input(tool, "model", model);
			}
		});
	}

	/// The subagent of session `id` asks the user something.
	pub fn asks(&mut self, id: &str) {
		if let Some(call) = self.threads.get(id).cloned() {
			self.with_tool(&call, |tool| tool.note = Some(NEEDS_INPUT));
		}
	}

	/// The first subagent waiting for the user.
	pub fn waiting_subagent(&self) -> Option<&str> {
		self
			.observed()
			.find(Observed::waits)
			.map(|agent| agent.name)
	}

	/// The user answered a request: whoever waited goes on, and one still
	/// waiting has a request of its own up next.
	pub fn answered(&mut self) {
		let waiting: Vec<String> = self
			.observed()
			.filter(Observed::waits)
			.map(|agent| agent.tool.id.clone())
			.collect();
		for call in waiting {
			self.with_tool(&call, |tool| tool.note = None);
		}
	}

	/// The adapter may omit a command's last patch when its session stops.
	/// Nested agents have lifetimes of their own, independent of this turn.
	pub(super) fn end_child_calls(&mut self, call: &str, status: ToolStatus, now: u64) {
		// The child can run again: what it thinks then is another thought. No
		// part followed to tell how long this one lasted.
		if let Some(stream) = self.stream_mut(call)
			&& let Some(Part::Thought { took, .. }) = stream.parts.last_mut()
		{
			took.get_or_insert(0);
		}
		let Some(loc) = self.tools.get(call) else {
			return;
		};
		let Entry::Turn(turn) = &mut self.items[loc.entry].entry else {
			return;
		};
		for tool in &mut turn.nested {
			if tool.parent.as_deref() == Some(call)
				&& !tool.status.settled()
				&& !self
					.agents
					.iter()
					.any(|a| a.call == tool.id && a.outlives_its_turn())
			{
				finish_call(tool, status, now);
			}
		}
	}

	/// Antigravity's `completed` refers to the launch, not its child. A
	/// successful message to an existing child can wake it again.
	pub(crate) fn agy_launch(&mut self, id: &str) -> Option<String> {
		let tool = self.tool(id)?;
		let given = agy_name(tool)?;
		let input = |key: &str| {
			tool
				.raw_input
				.as_ref()?
				.get(key)?
				.as_str()
				.filter(|s| !s.is_empty())
		};
		if given == "send_message" {
			let wake = if tool.status == ToolStatus::Done
				&& let Some(recipient) = input("Recipient")
			{
				self
					.agents
					.iter()
					.find(|a| matches!(a.log, Log::Local(_)) && a.id == recipient)
					.map(|a| a.call.clone())
			} else {
				None
			};
			// Receipts already observed during replay now see the updated card.
			for agent in &mut self.agents {
				if let Log::Local(log) = &mut agent.log
					&& let Some(delivery) = log.deliveries.iter().find(|d| d.call == id)
				{
					log.invalidate(delivery.entry);
				}
			}
			return wake;
		}
		if tool.status != ToolStatus::Done
			|| given != "invoke_subagent"
			|| self.agents.iter().any(|a| a.call == id)
		{
			return None;
		}

		let name = input("Role")
			.or_else(|| input("TypeName"))
			.unwrap_or(id)
			.to_owned();
		let task = input("Prompt").unwrap_or_default().to_owned();
		let alias = self.alias(&name, id);
		let seen = self.live.is_none();
		self.agents.push(Agent {
			alias,
			..Agent::new(Log::Local(Box::default()), id.to_owned(), name, task, seen)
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
		if !update.session.is_empty()
			&& self
				.agents
				.iter()
				.any(|a| a.call == update.call && a.id.is_empty())
		{
			self.relabel(&update.session);
		}
		let Some(agent) = self.agents.iter_mut().find(|a| a.call == update.call) else {
			return;
		};
		let Log::Local(log) = &mut agent.log else {
			return;
		};
		if !agent.id.is_empty() && agent.id != update.session {
			return;
		}
		agent.id = update.session;
		agent.seen &= update.status.settled();
		for step in update.steps {
			log.step(step, parent, &agent.id);
		}
		let disconnected = update.status == ToolStatus::Pending;
		let status = if disconnected {
			ToolStatus::Cancelled
		} else {
			update.status
		};
		if status.settled() {
			for item in &mut log.transcript.items {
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
		if status.settled() && !old_status.settled() {
			self.agent_receipt(&update.call, status, now);
		}
	}

	/// The tray's name for the subagent of call `call`.
	pub(super) fn agent_name(&self, call: &str) -> Option<&str> {
		self
			.agents
			.iter()
			.find(|agent| agent.call == call)
			.map(Agent::label)
	}

	/// The card of the Antigravity subagent that made call `id`.
	pub(super) fn agy_caller(&self, id: &str) -> Option<String> {
		let child = agy::caller(id)?;
		self
			.agents
			.iter()
			.find(|a| matches!(a.log, Log::Local(_)) && a.id == child)
			.map(|a| a.call.clone())
	}

	/// The tray's name for the subagent running session `id`.
	pub(crate) fn agent_label(&self, id: &str) -> Option<&str> {
		// A session spawned again has a card for each spawn: the last is it.
		self
			.agents
			.iter()
			.rev()
			.find(|a| a.id == id)
			.map(Agent::label)
	}

	/// Rebuilds the entries of Antigravity's messages to and stops of
	/// subagent `id`, drawn with its short id until its tray name is known.
	fn relabel(&mut self, id: &str) {
		let names = |tool: &Tool| {
			let input = |key: &str| tool.raw_input.as_ref().and_then(|i| i.get(key));
			match tool.given.as_deref() {
				Some("send_message") => input("Recipient").and_then(Value::as_str) == Some(id),
				Some("manage_subagents") => input("ConversationIds")
					.and_then(Value::as_array)
					.is_some_and(|ids| ids.iter().any(|v| v.as_str() == Some(id))),
				_ => false,
			}
		};
		let entries: Vec<usize> = self
			.tools
			.iter()
			.filter(|(call, _)| self.tool(call).is_some_and(names))
			.map(|(_, loc)| loc.entry)
			.collect();
		for entry in entries {
			if let Some(item) = self.items.get_mut(entry) {
				item.rev += 1;
			}
		}
	}

	/// The tasks that can open a dedicated transcript.
	pub(crate) fn observed(&self) -> impl Iterator<Item = Observed<'_>> {
		self.agents.iter().filter_map(|a| {
			let tool = self.tool(&a.call)?;
			if a.dismissed && tool.status.settled() {
				return None;
			}
			let prompt = match &a.log {
				Log::Local(_) => a.task.as_str(),
				Log::Native(_) if a.prompted => "",
				Log::Native(_) => tool
					.raw_input
					.as_ref()
					.and_then(|i| i.get("prompt"))
					.and_then(Value::as_str)
					.unwrap_or(&a.task),
			};
			Some(Observed {
				name: a.label(),
				tool,
				prompt,
				log: &a.log,
				parent: self,
				agent: a,
				rev: self.items[self.tools[&a.call].entry].rev,
			})
		})
	}

	/// Fold state belongs to the displayed conversation, not its parent.
	pub(crate) fn observed_mut(&mut self, call: &str) -> Option<&mut Log> {
		Some(&mut self.agents.iter_mut().find(|a| a.call == call)?.log)
	}

	/// Puts every finished subagent away.
	pub fn dismiss_finished(&mut self) {
		let finished: Vec<String> = self
			.observed()
			.filter(|agent| agent.tool.status.settled())
			.map(|agent| agent.tool.id.clone())
			.collect();
		for call in finished {
			self.dismiss_subagent(&call);
		}
	}

	/// Puts the finished subagent of call `call` away; one woken up again is
	/// back. Its card stays in the transcript.
	pub fn dismiss_subagent(&mut self, call: &str) {
		if !self.tool(call).is_some_and(|tool| tool.status.settled()) {
			return;
		}
		if let Some(agent) = self.agents.iter_mut().find(|agent| agent.call == call) {
			agent.dismissed = true;
			let entry = self.tools[call].entry;
			self.items[entry].rev += 1;
		}
	}

	/// Uploads some of the pictures the subagent launched by `call` looked at,
	/// the latest first, for its transcript on screen; whether more are left.
	pub(crate) fn show_pictures(
		&mut self,
		call: &str,
		blob: &mut dyn FnMut(Vec<u8>, &str) -> Option<String>,
	) -> bool {
		let Some(Log::Local(log)) = self.observed_mut(call) else {
			return false;
		};
		let log = &mut log.transcript;
		let mut read = 0;
		while read < PICTURES_AT_ONCE
			&& let Some((tool, path)) = log.pictures.pop()
		{
			let Some((bytes, mime)) = local_image(&path) else {
				continue;
			};
			// One that Tern doesn't draw took as long to read.
			read += bytes.len();
			if drawable(&bytes, mime)
				&& let Some(id) = blob(bytes, mime)
			{
				// In place of the text saying that agy looked at it.
				log.with_tool(&tool, |tool| tool.images.insert(0, (0, id)));
			}
		}
		!log.pictures.is_empty()
	}

	/// Stop observing when switching to a different session without a replay.
	pub(crate) fn forget_observed(&mut self) {
		self.agent_gone(now_ms());
		// The old entries remain in scrollback without their Open actions.
		self.touch_agents();
		self.agents.clear();
		self.threads.clear();
		self.relays.clear();
		self.unplaced.clear();
	}

	/// Redraws the subagents' cards: their Open actions come or go.
	pub(super) fn touch_agents(&mut self) {
		for agent in &self.agents {
			if let Some(loc) = self.tools.get(&agent.call) {
				self.items[loc.entry].rev += 1;
			}
		}
	}

	/// The subagents of the open session (roster), depth-first: each one
	/// right after its owner, siblings in spawn order.
	pub fn subagents(&self) -> Vec<SubagentRow> {
		let shown: Vec<&Agent> = self
			.agents
			.iter()
			.filter(|agent| {
				!agent.dismissed
					|| self
						.tool(&agent.call)
						.is_some_and(|tool| !tool.status.settled())
			})
			.collect();
		let known = |call: &str| shown.iter().any(|a| a.call == call);
		let mut stack: Vec<&Agent> = shown
			.iter()
			.copied()
			.filter(|agent| agent.owner.as_deref().is_none_or(|owner| !known(owner)))
			.rev()
			.collect();
		let mut rows = Vec::with_capacity(shown.len());
		while let Some(agent) = stack.pop() {
			rows.push(self.subagent_row(agent));
			stack.extend(
				shown
					.iter()
					.copied()
					.filter(|child| child.owner.as_deref() == Some(agent.call.as_str()))
					.rev(),
			);
		}
		rows
	}

	/// The roster row of `agent`.
	pub(super) fn subagent_row(&self, agent: &Agent) -> SubagentRow {
		let tool = self.tool(&agent.call);
		let tools = match &agent.log {
			Log::Local(log) => log.tools.len(),
			Log::Native(_) => tool.map_or_default(|tool| {
				tool
					.children
					.iter()
					.filter(|child| !self.agents.iter().any(|a| &a.call == *child))
					.count()
			}),
		};
		let status = tool.map_or(ToolStatus::Pending, |tool| tool.status);
		SubagentRow {
			id: agent.call.clone(),
			name: agent.label().to_owned(),
			task: agent.task.clone(),
			status,
			started: tool.map_or_default(|tool| tool.started),
			took: tool.and_then(|tool| tool.took),
			tools,
			depth: agent.depth,
			output: match &agent.log {
				Log::Local(log) if !status.settled() => log.last_assistant_text().unwrap_or_default(),
				_ => tool.map_or_default(|tool| tool.said.clone()),
			},
			session: agent.id.clone(),
			cancellable: agent.cancellable && !status.settled(),
		}
	}

	/// The calls whose cards draw around call `id`, outermost first, then the
	/// call itself: its ancestors, less those past [`MAX_NESTING`]. An agent
	/// whose row is in the card that lists it counts with that card. Empty for
	/// an unknown call.
	pub fn card_path(&self, id: &str) -> Vec<&Tool> {
		let parent = |tool: &&Tool| self.tool(tool.parent.as_deref()?);
		let mut path: Vec<&Tool> = iter::successors(self.tool(id), parent).collect();
		path.reverse();
		let mut depth = 0;
		let nests = path.iter().take_while(|tool| {
			let nests = depth < MAX_NESTING;
			depth += usize::from(!tool.lists_agents());
			nests
		});
		let nests = nests.count();
		if nests < path.len() {
			path.drain(nests..path.len() - 1);
		}
		path
	}

	/// The fold keys to open, outermost first, so call `id`'s card and its
	/// contents show: for the call and each call enclosing it, its card's key
	/// (the first read's id for a grouped read) and its agent nodes' keys
	/// (`<id>/agent`, or `<id>/<thread>` for a Codex collab call). Empty for
	/// an unknown call.
	pub fn reveal_folds(&self, id: &str) -> Vec<String> {
		let path = self.card_path(id);
		let mut keys = Vec::with_capacity(path.len() * 2);
		for tool in path {
			keys.push(self.card_key(&tool.id).unwrap_or_else(|| tool.id.clone()));
			let threads = receiver_threads(tool);
			if tool.runs_workflow() {
				// Its agents' nodes are right in its card.
			} else if threads.is_empty() {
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
