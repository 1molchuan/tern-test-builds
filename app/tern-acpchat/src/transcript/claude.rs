//! What Claude's own messages add to the cards its usual updates made
//! ([`ext::claude`]). Either may come first.

use stencil_acp::ext::claude::{self, Outcome, SdkMessage, Task, TaskEnd};

use super::*;

/// The plan the task tools' to-dos show as.
const TODO_PLAN: &str = "plan";

/// A to-do of Claude's task tools.
#[derive(Debug)]
pub(super) struct Todo {
	id:         String,
	subject:    String,
	/// The ids of those it waits for.
	blocked_by: Vec<String>,
}

impl From<claude::Todo<'_>> for Todo {
	fn from(todo: claude::Todo<'_>) -> Self {
		Self {
			id:         todo.id.to_owned(),
			subject:    todo.subject.to_owned(),
			blocked_by: todo.blocked_by.into_iter().map(str::to_owned).collect(),
		}
	}
}

/// Which of `todos` each of `entries` shows. An entry has its to-do's title;
/// one in progress may say what is being done instead, and is then known only
/// when no other to-do is left for it.
fn shown(todos: &[Todo], entries: &[acp::PlanEntry]) -> Vec<Option<usize>> {
	let mut left: Vec<usize> = (0..todos.len()).collect();
	let mut shown: Vec<Option<usize>> = entries
		.iter()
		.map(|entry| {
			let at = left
				.iter()
				.position(|&i| todos[i].subject == entry.content)?;
			Some(left.remove(at))
		})
		.collect();
	let doing = |(entry, todo): &(&acp::PlanEntry, &mut Option<usize>)| {
		todo.is_none() && entry.status == acp::PlanEntryStatus::InProgress
	};
	if entries.iter().zip(&mut shown).filter(doing).count() == left.len() {
		for ((_, todo), i) in entries.iter().zip(&mut shown).filter(doing).zip(left) {
			*todo = Some(i);
		}
	}
	shown
}

/// Puts on each waiting entry which unfinished ones it waits for
/// ([`ext::BLOCKED_BY`]).
fn mark_blocked(todos: &[Todo], entries: &mut [acp::PlanEntry]) {
	let shown = shown(todos, entries);
	for i in 0..entries.len() {
		let waits: &[String] = match shown[i] {
			Some(todo) if entries[i].status == acp::PlanEntryStatus::Pending => {
				&todos[todo].blocked_by
			},
			_ => &[],
		};
		let blockers: Vec<Value> = entries
			.iter()
			.zip(&shown)
			.filter(|(entry, _)| entry.status != acp::PlanEntryStatus::Completed)
			.filter(|(_, todo)| todo.is_some_and(|todo| waits.contains(&todos[todo].id)))
			.map(|(entry, _)| Value::from(entry.content.as_str()))
			.collect();
		let meta = &mut entries[i].meta;
		if !blockers.is_empty() {
			meta
				.get_or_insert_default()
				.insert(ext::BLOCKED_BY.to_owned(), blockers.into());
		} else if let Some(meta) = meta {
			meta.remove(ext::BLOCKED_BY);
		}
	}
}

/// Why a request to the API failed: `HTTP 529 (overloaded)`, or what is known
/// of it.
fn failure(status: Option<u64>, error: Option<&str>) -> String {
	let error = error.map(|error| error.replace('_', " "));
	match (status, error) {
		(Some(status), Some(error)) => format!("HTTP {status} ({error})"),
		(Some(status), None) => format!("HTTP {status}"),
		(None, Some(error)) => error,
		(None, None) => stencil_i18n::tr!("transcript.connection_error").into_owned(),
	}
}

/// A prompt Claude took in before its card was there.
#[derive(Debug)]
pub(super) struct Taken {
	/// Its message id.
	id:    String,
	/// Its text blocks.
	texts: Vec<String>,
}

/// Whether the prompt Claude took in as `texts` is `user`'s. One without text
/// (only images) goes by its turn.
fn is_prompt<'a>(user: &User, mut texts: impl Iterator<Item = &'a str>) -> bool {
	let typed = user.text.trim();
	if user.message.is_some() {
		return false;
	}
	if user.images > 0 {
		// Claude sees separate text runs around inline image blocks.
		let mut start = 0;
		for (range, _) in composer::image_labels(typed) {
			let run = typed[start..range.start].trim();
			if !run.is_empty() && !texts.any(|text| text.trim() == run) {
				return false;
			}
			start = range.end;
		}
		let tail = typed[start..].trim();
		return tail.is_empty() || texts.any(|text| text.trim() == tail);
	}
	typed.is_empty() || texts.any(|text| text.trim() == typed)
}

impl Transcript {
	/// Folds one of Claude's own messages in. None of it counts towards a
	/// turn's or the session's usage, which has the subagents' in it already.
	pub fn claude(&mut self, message: SdkMessage<'_>, now: u64) {
		match message {
			SdkMessage::Task(task) => self.claude_task(&task, now),
			SdkMessage::Compacted { before, after } => self.compacted(before, after),
			SdkMessage::Retry { attempt, of, wait, status, error } => {
				let failure = Try {
					attempt: Some(attempt),
					of,
					reason: failure(status, error),
					at: now,
					until: wait.map(|wait| now.saturating_add(wait)),
				};
				self.retry(failure, now);
			},
			SdkMessage::Prompt { id, texts } => self.prompt_taken(id, &texts),
			SdkMessage::Todos(todos) => {
				self.todos = todos.into_iter().map(Todo::from).collect();
				self.todos_changed();
			},
			SdkMessage::Todo(todo) => {
				let todo = Todo::from(todo);
				match self.todos.iter_mut().find(|old| old.id == todo.id) {
					Some(old) => *old = todo,
					None => self.todos.push(todo),
				}
				self.todos_changed();
			},
		}
	}

	/// A subagent used more, a workflow went on, or a background command ended.
	fn claude_task(&mut self, task: &Task<'_>, now: u64) {
		if let Some(call) = task.call
			&& self.tool(call).is_some_and(Tool::runs_workflow)
		{
			return self.workflow(call, task, now);
		}
		if let Some(call) = task.call
			&& self.tool(call).is_some_and(Tool::backgrounded)
		{
			if let Some(end) = &task.end {
				self.command_ended(call, end, now);
			}
			return;
		}
		let Some(usage) = task.usage else {
			return;
		};
		let spent =
			Spent { tokens: usage.tokens, tools: usage.tools, took: usage.took, ..Spent::default() };
		if self.agents.iter().any(|agent| agent.id == task.id) {
			self.subagent_spent(task.id, spent);
		} else {
			self.spent_early.insert(task.id.to_owned(), spent);
		}
	}

	/// Subagent `id` has its card now: what it used before goes on it.
	pub(super) fn spent_before(&mut self, id: &str) {
		if let Some(spent) = self.spent_early.remove(id) {
			self.subagent_spent(id, spent);
		}
	}

	/// The background command of call `call` ended; its terminal closes
	/// without saying how.
	fn command_ended(&mut self, call: &str, end: &TaskEnd<'_>, now: u64) {
		self.with_tool(call, |tool| {
			let term = tool.term.get_or_insert_default();
			term.ended = true;
			term.exit = end.exit().or(term.exit);
			term.stopped |= end.outcome == Outcome::Stopped;
			if end.outcome == Outcome::Failed && term.exit.is_none() {
				// It couldn't even start.
				tool.status = ToolStatus::Error;
			}
			term.took = end.took.or(term.took);
			if let Some(summary) = end.summary {
				term.summary = Some(summary.to_owned());
			}
		});
		self.track_job(call, now);
		self.correct_receipt(call);
	}

	/// The context went from `before` to `after` tokens: on the compaction of
	/// the current turn, else on the one about to be announced.
	fn compacted(&mut self, before: Option<u64>, after: Option<u64>) {
		let from = self
			.submission
			.or(self.live)
			.unwrap_or_else(|| self.items.len().saturating_sub(1));
		for item in self.items[from..].iter_mut().rev() {
			let Entry::Turn(turn) = &mut item.entry else {
				continue;
			};
			let last = turn.blocks.iter_mut().rev().find_map(|block| match block {
				Block::Compaction(compaction) => Some(compaction),
				_ => None,
			});
			let Some(compaction) = last else { continue };
			let open = matches!(compaction.status, CompactionStatus::Running | CompactionStatus::Done);
			if open && !compaction.exact {
				compaction.before = before.or(compaction.before);
				compaction.after = after.or(compaction.after);
				compaction.exact = true;
				item.rev += 1;
				return;
			}
			break;
		}
		self.compacted = Some((before, after));
	}

	/// The to-dos' dependencies are known anew: the plan that shows them says
	/// so.
	fn todos_changed(&mut self) {
		let todos = std::mem::take(&mut self.todos);
		self.with_plan(TODO_PLAN, |doc| {
			if let PlanBody::Items(entries) = &mut doc.body {
				mark_blocked(&todos, entries);
			}
		});
		self.todos = todos;
	}

	/// Marks the `entries` plan `id` is about to show.
	pub(super) fn mark_todos(&self, id: &str, entries: &mut [acp::PlanEntry]) {
		if id == TODO_PLAN && !self.todos.is_empty() {
			mark_blocked(&self.todos, entries);
		}
	}

	/// Claude took in a prompt as message `id`.
	fn prompt_taken(&mut self, id: &str, texts: &[&str]) {
		let from = self
			.submission
			.or_else(|| {
				self
					.items
					.iter()
					.rposition(|item| matches!(item.entry, Entry::User(_)))
			})
			.unwrap_or(self.items.len());
		let user = self.items[from..]
			.iter_mut()
			.find_map(|item| match &mut item.entry {
				Entry::User(user) if is_prompt(user, texts.iter().copied()) => Some(user),
				_ => None,
			});
		if let Some(user) = user {
			user.message = Some(id.to_owned());
		} else {
			// A steer gets its card once it is answered.
			self.taken = Some(Taken {
				id:    id.to_owned(),
				texts: texts.iter().copied().map(str::to_owned).collect(),
			});
		}
	}

	/// Gives `user`, which joins the turn now, the id Claude took it in
	/// under, if it did already.
	pub(super) fn name_taken(&mut self, user: &mut User) {
		if let Some(taken) = self
			.taken
			.take_if(|taken| is_prompt(user, taken.texts.iter().map(String::as_str)))
		{
			user.message = Some(taken.id);
		}
	}
}
