//! `todo` (`TodoWrite`, Claude's `Task*` tools when they arrive as calls,
//! Cursor's `cursor/update_todos`) and the turn's [`plan`] block (ACP `plan`
//! updates, high-priority entries marked); both are omp's todo node: `Todo`
//! · `done/total`, an open `full` checklist, no preview. Item plans sent
//! by id (`plan_update`) share that same checklist.

use serde_json::Value;
use stencil_acp::{acp, ext};
use tern_sdk::ui::{self, ChecklistItem, ItemStatus, Node, Phase, Span};

use super::{Action, Card, Clamp, Cx, input, input_value, note_text, output_text, tool_response};
use crate::{
	model::{Block, Entry, PlanBody, PlanDoc, Tool, ToolStatus, todo_name},
	msg::Msg,
	transcript::{ChildPart, Folds, Log, Observed, Transcript},
};

/// omp's todo (`todo.ts`): `Todo` · the operations while the call runs
/// (`update 3 items`, `create Write tests`, `done #2`, `list`), `done/total`
/// once settled with a list; the list as a `full` checklist, open, no
/// preview. The list comes from `TodoWrite`'s `todos` or `TaskList`'s tasks
/// (structured, else its `#id [status] subject` lines).
pub(super) fn todo(tool: &Tool, _cx: &Cx<'_>) -> Card {
	let mut card = Card::new(stencil_i18n::tr!("view_tools_todo.todo").into_owned(), "text");
	card.preview = Some(Clamp::None);
	card.open = true;
	let given = operation(tool);
	let items = tool_items(tool, given);
	let settled = tool.status.settled();
	card.target = Some(ops(tool, given, items.as_ref().map_or_default(Vec::len)));
	if let Some(change) = tool_response(tool)
		.and_then(|r| r.get("statusChange"))
		.and_then(|c| Some((c.get("from")?.as_str()?, c.get("to")?.as_str()?)))
	{
		card
			.meta
			.push(format!("{} → {}", change.0, change.1).into());
	}
	match items {
		Some(items) if !items.is_empty() => {
			if settled {
				let done = items.iter().filter(|i| finished(i)).count();
				card.target = Some(format!("{done}/{}", items.len()));
			}
			card.body.push(checklist(items));
		},
		Some(_) if tool.status == ToolStatus::Done => card
			.body
			.push(note_text(stencil_i18n::tr!("view_tools_todo.no_todos"))),
		_ if given == "TaskGet" && tool.status == ToolStatus::Done => {
			if let Some(text) = output_text(tool) {
				card.body.push(ui::md(text.trim()).key("task").into());
			}
		},
		_ => {},
	}
	card
}

fn operation(tool: &Tool) -> &'static str {
	let name = tool.given.as_deref().unwrap_or(&tool.title);
	todo_name(&name.to_ascii_lowercase()).unwrap_or("TodoWrite")
}

/// A whole list, including an explicit clear. Single-task operations have
/// their own cards but don't replace a list.
fn tool_items(tool: &Tool, given: &str) -> Option<Vec<ChecklistItem>> {
	match given {
		"TaskList" => task_list(tool),
		"TodoWrite" => todos(tool),
		_ => None,
	}
}

/// omp's call target: what the call does to the list.
fn ops(tool: &Tool, given: &str, items: usize) -> String {
	let id = || {
		input(tool, "taskId")
			.map(str::to_owned)
			.or_else(|| {
				input_value(tool, "taskId")
					.and_then(Value::as_u64)
					.map(|n| n.to_string())
			})
			.map_or_default(|id| format!(" #{id}"))
	};
	match given {
		"TaskCreate" => input(tool, "subject").map_or_else(
			|| stencil_i18n::tr!("view_tools_todo.create").into_owned(),
			|subject| stencil_i18n::tr!("view_tools_todo.create_with_subject", subject = subject),
		),
		"TaskUpdate" => {
			let op = match input(tool, "status") {
				Some("completed") => stencil_i18n::tr!("view_tools_todo.done"),
				Some("in_progress") => stencil_i18n::tr!("view_tools_todo.start"),
				Some("deleted") => stencil_i18n::tr!("view_tools_todo.drop"),
				_ => stencil_i18n::tr!("view_tools_todo.update"),
			};
			stencil_i18n::tr!("view_tools_todo.op", op = op, id = id())
		},
		"TaskGet" => stencil_i18n::tr!("view_tools_todo.get", id = id()),
		"TaskList" => stencil_i18n::tr!("view_tools_todo.list").into_owned(),
		_ if items > 0 => stencil_i18n::tr!("view_tools_todo.update_items", count = items),
		_ => stencil_i18n::tr!("view_tools_todo.update").into_owned(),
	}
}

/// `TodoWrite`'s `todos` (`{content, status, activeForm}`; the active one
/// reads as its `activeForm`, like the plan Claude sends), or the steps in
/// an `update_plan` call.
fn todos(tool: &Tool) -> Option<Vec<ChecklistItem>> {
	let todos = input_value(tool, "todos")
		.or_else(|| input_value(tool, "plan"))?
		.as_array()?;
	Some(
		todos
			.iter()
			.enumerate()
			.filter_map(|(i, t)| {
				let status = task_status(t.get("status").and_then(Value::as_str));
				let text = (status == ItemStatus::Active)
					.then(|| t.get("activeForm").and_then(Value::as_str))
					.flatten()
					.or_else(|| t.get("content").and_then(Value::as_str))
					.or_else(|| t.get("step").and_then(Value::as_str))?;
				Some(item(i, text, status))
			})
			.collect(),
	)
}

/// `TaskList`'s tasks: structured `{tasks: [{id, subject, status, owner,
/// blockedBy}]}`, else the result's `#<id> [<status>] <subject> (<owner>)
/// [blocked by #a, #b]` lines (`No tasks found`: empty).
fn task_list(tool: &Tool) -> Option<Vec<ChecklistItem>> {
	let structured = |result: &Value| {
		let tasks = result.get("tasks").unwrap_or(result).as_array()?;
		let field = |t: &Value, key: &str| t.get(key).and_then(Value::as_str).map(str::to_owned);
		let list: Vec<_> = tasks
			.iter()
			.filter_map(|t| {
				let blockers = t.get("blockedBy").and_then(Value::as_array);
				Some(Task {
					id:      field(t, "id").unwrap_or_default(),
					subject: field(t, "subject")?,
					status:  task_status(t.get("status").and_then(Value::as_str)),
					owner:   field(t, "owner").filter(|o| !o.is_empty()),
					blocked: blockers
						.into_iter()
						.flatten()
						.filter_map(Value::as_str)
						.map(str::to_owned)
						.collect(),
				})
			})
			.collect();
		(tasks.is_empty() || !list.is_empty()).then(|| tasks_items(list))
	};
	if let Some(items) = tool_response(tool)
		.and_then(structured)
		.or_else(|| tool.raw_output.as_ref().and_then(structured))
	{
		return Some(items);
	}
	let text = output_text(tool)?;
	if let Ok(value) = serde_json::from_str(&text)
		&& let Some(items) = structured(&value)
	{
		return Some(items);
	}
	let tasks: Vec<Task> = text
		.lines()
		.filter_map(|line| {
			let rest = line.trim().strip_prefix('#')?;
			let (id, rest) = rest.split_once(' ')?;
			let (status, subject) = rest.strip_prefix('[')?.split_once("] ")?;
			let (subject, blockers) = subject.split_once(" [blocked by ").unwrap_or((subject, ""));
			let (subject, owner) = match subject.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) {
				Some((s, owner)) => (s, Some(owner)),
				None => (subject, None),
			};
			Some(Task {
				id:      id.to_owned(),
				subject: subject.to_owned(),
				status:  task_status(Some(status)),
				owner:   owner.map(str::to_owned),
				blocked: blockers
					.trim_end_matches(']')
					.split(", ")
					.filter_map(|id| id.strip_prefix('#'))
					.map(str::to_owned)
					.collect(),
			})
		})
		.collect();
	(!tasks.is_empty() || text.contains("No tasks")).then(|| tasks_items(tasks))
}

/// A task of `TaskList`'s.
struct Task {
	id:      String,
	subject: String,
	status:  ItemStatus,
	owner:   Option<String>,
	/// The ids of the tasks it waits for.
	blocked: Vec<String>,
}

/// `tasks` as checklist items, each noting its owner; one that waits for
/// others is blocked and names them. A finished task blocks nothing.
fn tasks_items(tasks: Vec<Task>) -> Vec<ChecklistItem> {
	tasks
		.iter()
		.enumerate()
		.map(|(i, t)| {
			let blockers: Vec<String> = t
				.blocked
				.iter()
				.filter_map(|id| match tasks.iter().find(|t| t.id == *id) {
					Some(other) => (other.status != ItemStatus::Done).then(|| other.subject.clone()),
					None => Some(format!("#{id}")),
				})
				.collect();
			let mut it = item(i, &t.subject, t.status.clone());
			it.note = t.owner.as_deref().map(Into::into);
			if t.status == ItemStatus::Pending {
				block(&mut it, &blockers);
			}
			it
		})
		.collect()
}

/// Marks `it` as waiting for `blockers`, named in its note.
fn block<S: AsRef<str>>(it: &mut ChecklistItem, blockers: &[S]) {
	if blockers.is_empty() {
		return;
	}
	let names = blockers
		.iter()
		.map(AsRef::as_ref)
		.collect::<Vec<_>>()
		.join(", ");
	it.status = Some(ItemStatus::Blocked);
	it.note = Some(stencil_i18n::tr!("view_tools_todo.waits_for", names = names).into());
}

/// A todo or task status as a checklist state.
fn task_status(status: Option<&str>) -> ItemStatus {
	match status {
		Some("completed" | "done") => ItemStatus::Done,
		Some("in_progress" | "inProgress" | "active") => ItemStatus::Active,
		Some("blocked") => ItemStatus::Blocked,
		Some("cancelled" | "canceled" | "deleted" | "skipped") => ItemStatus::Dropped,
		_ => ItemStatus::Pending,
	}
}

/// The HUD counts dropped tasks as finished.
const fn finished(item: &ChecklistItem) -> bool {
	matches!(item.status, Some(ItemStatus::Done | ItemStatus::Dropped))
}

/// The checklist of a turn or an item plan kept by id.
pub fn plan(entries: &[acp::PlanEntry], key: String, live: bool, folds: &Folds) -> Node<Msg> {
	let items = plan_items(entries);
	let done = entries
		.iter()
		.filter(|e| e.status == acp::PlanEntryStatus::Completed)
		.count();
	let running = live && !items.iter().all(finished);
	let toggle_key = key.clone();
	ui::tool("todo")
		.key(key)
		.role("omp.tool.todo")
		.title(stencil_i18n::tr!("view_tools_todo.todo").into_owned())
		.target(format!("{done}/{}", entries.len()))
		.target_kind("text")
		.status(if running { "running" } else { "done" })
		.frame("card")
		.collapsible(!items.is_empty())
		.collapsed(folds.get(&toggle_key).unwrap_or(false))
		.prop("preview", "none")
		.on_toggle(move |collapsed| {
			Msg::Transcript(Action::Toggle { key: toggle_key.clone(), collapsed })
		})
		.child(checklist(items))
		.into()
}

/// The list and the fold key of its card, shared by the HUD and shortcut.
struct List {
	key:   String,
	items: Vec<ChecklistItem>,
}

impl List {
	fn tool(tool: &Tool) -> Option<Self> {
		if tool.name != "todo" || matches!(tool.status, ToolStatus::Error | ToolStatus::Cancelled) {
			return None;
		}
		let items = tool_items(tool, operation(tool))?;
		Some(Self { key: tool.id.clone(), items })
	}

	fn plan(key: String, entries: &[acp::PlanEntry]) -> Self {
		Self { key, items: plan_items(entries) }
	}
}

/// Choose the list before testing for unfinished items so completing it
/// never revives an older one. Each child has its own lists.
fn latest(transcript: &Transcript, child: Option<Observed<'_>>) -> Option<List> {
	let log = match child {
		Some(agent) => match agent.log {
			Log::Local(log) => log,
			Log::Native(_) => {
				return agent.parts().rev().find_map(|part| match part {
					ChildPart::Call(tool) => List::tool(tool),
					ChildPart::Plan { key, entries } => Some(List::plan(key.to_owned(), entries)),
					_ => None,
				});
			},
		},
		None => transcript,
	};
	log.items().iter().rev().find_map(|item| {
		let Entry::Turn(turn) = &item.entry else {
			return None;
		};
		turn.blocks.iter().rev().find_map(|block| match block {
			Block::Plan(entries) => Some(List::plan(format!("plan-{}", item.id), entries)),
			Block::PlanDoc(PlanDoc { id, body: PlanBody::Items(entries), removed: false }) => {
				Some(List::plan(format!("{id}/plan"), entries))
			},
			Block::Tool(tool) => List::tool(tool),
			_ => None,
		})
	})
}

/// Alt+Shift+T folds the card that supplies the composer's checklist.
pub fn toggle(transcript: &mut Transcript, call: Option<&str>) -> bool {
	let list = match call {
		Some(id) => transcript
			.observed()
			.find(|a| a.tool.id == id)
			.and_then(|child| latest(transcript, Some(child))),
		None => latest(transcript, None),
	};
	let Some(List { key, .. }) = list.filter(|list| !list.items.is_empty()) else {
		return false;
	};
	if let Some(call) = call {
		let Some(log) = transcript.observed_mut(call) else {
			return false;
		};
		let folded = match log {
			Log::Local(t) => t.fold(&key),
			Log::Native(stream) => stream.folds.get(&key),
		};
		log.toggle(&key, !folded.unwrap_or(false));
	} else {
		transcript.toggle(&key, !transcript.fold(&key).unwrap_or(false));
	}
	true
}

/// The step under way and how many are done, the whole list on a click.
pub fn hud(transcript: &Transcript, child: Option<Observed<'_>>) -> Option<Node<Msg>> {
	let List { items, .. } = latest(transcript, child)?;
	if items.iter().all(finished) {
		return None;
	}
	Some(
		ui::checklist()
			.key("todo")
			.role("omp.hud.todo")
			.mode("hud")
			.phases(vec![Phase {
				id: "plan".into(),
				title: Some(
					stencil_i18n::tr!("view_tools_todo.todo")
						.into_owned()
						.into(),
				),
				items,
				collapsed: None,
			}])
			.into(),
	)
}

/// Item plans use the todo card. Markdown and files use the plan card,
/// folded after the turn unless the user chose otherwise.
pub fn plan_doc(doc: &PlanDoc, live: bool, folds: &Folds) -> Node<Msg> {
	let key = format!("{}/plan", doc.id);
	let (target, body): (Option<String>, Node<Msg>) = match &doc.body {
		PlanBody::Items(entries) => return plan(entries, key, live, folds),
		PlanBody::Markdown(text) => (None, ui::md(text.trim()).key("body").stream(live).into()),
		PlanBody::File { uri, text } => {
			let name = uri
				.split(['?', '#'])
				.next()
				.and_then(|path| path.rsplit('/').find(|s| !s.is_empty()))
				.unwrap_or(uri);
			let body = match text {
				Some(text) => ui::md(text.trim()).key("body").into(),
				None => ui::text(Span::new(uri.as_str()).href(uri.as_str()))
					.key("link")
					.wrap("word")
					.into(),
			};
			(Some(name.to_owned()), body)
		},
	};
	let toggle_key = key.clone();
	let mut node = ui::tool("plan_mode")
		.key(key)
		.role("omp.tool.plan_mode")
		.title(stencil_i18n::tr!("view_tools_todo.plan").into_owned())
		.status(if live { "running" } else { "done" })
		.frame("card")
		.collapsible(true)
		.collapsed(folds.get(&toggle_key).unwrap_or(!live))
		.prop("preview", "none")
		.on_toggle(move |collapsed| {
			Msg::Transcript(Action::Toggle { key: toggle_key.clone(), collapsed })
		});
	if let Some(target) = target {
		node = node.target(target).target_kind("text");
	}
	node.child(body).into()
}

/// Plan entries as checklist items, high-priority ones marked; Antigravity's
/// skipped steps dropped, its failed ones blocked with a `failed` note.
fn plan_items(entries: &[acp::PlanEntry]) -> Vec<ChecklistItem> {
	entries
		.iter()
		.enumerate()
		.map(|(i, e)| {
			let step = e
				.meta
				.as_ref()
				.and_then(|m| m.get(ext::STEP_STATUS)?.as_str());
			let status = match step {
				Some("skipped") => ItemStatus::Dropped,
				Some("failed") => ItemStatus::Blocked,
				_ => plan_status(&e.status),
			};
			let mut it = item(i, &e.content, status);
			let blockers: Vec<&str> = e
				.meta
				.as_ref()
				.and_then(|m| m.get(ext::BLOCKED_BY)?.as_array())
				.into_iter()
				.flatten()
				.filter_map(Value::as_str)
				.collect();
			if !blockers.is_empty() {
				block(&mut it, &blockers);
			} else if step == Some("failed") {
				it.note = Some(
					Span::new(stencil_i18n::tr!("view_tools_todo.failed").into_owned())
						.style("error")
						.into(),
				);
			} else if matches!(e.priority, acp::PlanEntryPriority::High) {
				it.note = Some(
					Span::new(stencil_i18n::tr!("view_tools_todo.high_priority").into_owned())
						.style("warning")
						.into(),
				);
			}
			it
		})
		.collect()
}

/// A Cursor plan's todos (`todos`, then each of `phases[{name, todos}]` as a
/// titled phase, todos as `{content, status}`) as a full checklist; `None`
/// without any.
pub(super) fn plan_checklist(input: &Value) -> Option<Node<Msg>> {
	let items = |todos: Option<&Value>| -> Vec<ChecklistItem> {
		todos
			.and_then(Value::as_array)
			.into_iter()
			.flatten()
			.enumerate()
			.filter_map(|(i, t)| {
				let text = t.get("content").and_then(Value::as_str)?;
				Some(item(i, text, task_status(t.get("status").and_then(Value::as_str))))
			})
			.collect()
	};
	let mut phases = Vec::new();
	let top = items(input.get("todos"));
	if !top.is_empty() {
		phases.push(Phase {
			id:        "plan".into(),
			title:     None,
			items:     top,
			collapsed: None,
		});
	}
	for (i, phase) in input
		.get("phases")
		.and_then(Value::as_array)
		.into_iter()
		.flatten()
		.enumerate()
	{
		let todos = items(phase.get("todos"));
		if todos.is_empty() {
			continue;
		}
		phases.push(Phase {
			id:        format!("p{i}"),
			title:     phase
				.get("name")
				.and_then(Value::as_str)
				.filter(|n| !n.is_empty())
				.map(Into::into),
			items:     todos,
			collapsed: None,
		});
	}
	// Beside named phases the plan's own todos need a header too.
	if phases.len() > 1
		&& let Some(first) = phases.first_mut()
		&& first.title.is_none()
	{
		first.title = Some(
			stencil_i18n::tr!("view_tools_todo.to_do")
				.into_owned()
				.into(),
		);
	}
	(!phases.is_empty()).then(|| {
		ui::checklist()
			.key("todos")
			.mode("full")
			.phases(phases)
			.into()
	})
}

/// A checklist item.
fn item(index: usize, text: &str, status: ItemStatus) -> ChecklistItem {
	ChecklistItem {
		id:     format!("i{index}"),
		text:   text.into(),
		status: Some(status),
		note:   None,
	}
}

/// The full checklist of one untitled phase (Hermes `checklistNode`).
fn checklist(items: Vec<ChecklistItem>) -> Node<Msg> {
	ui::checklist()
		.key("list")
		.mode("full")
		.phases(vec![Phase { id: "plan".into(), title: None, items, collapsed: None }])
		.into()
}

/// A plan entry's checklist state.
const fn plan_status(status: &acp::PlanEntryStatus) -> ItemStatus {
	match status {
		acp::PlanEntryStatus::InProgress => ItemStatus::Active,
		acp::PlanEntryStatus::Completed => ItemStatus::Done,
		_ => ItemStatus::Pending,
	}
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};
	use tern_sdk::ui::Node;

	use super::super::testkit::{all, apply, end, live, render, tool};
	use crate::msg::Msg;

	/// The checklist items' `(text, status)` under `n`.
	fn items(n: &Node<Msg>) -> Vec<(String, String)> {
		let list = all(n, "checklist");
		assert_eq!(list.len(), 1);
		assert_eq!(list[0].props()["mode"], "full");
		list[0].props()["phases"][0]["items"]
			.as_array()
			.expect("items")
			.iter()
			.map(|i| {
				(
					i["text"].as_str().unwrap_or("").to_owned(),
					i["status"].as_str().unwrap_or("").to_owned(),
				)
			})
			.collect()
	}

	/// The turn's plan node.
	fn plan_node(nodes: &[Node<Msg>]) -> &Node<Msg> {
		nodes
			.iter()
			.flat_map(|n| all(n, "tool"))
			.find(|n| {
				n.props()["key"]
					.as_str()
					.is_some_and(|k| k.starts_with("plan-"))
			})
			.expect("plan node")
	}

	#[test]
	fn todos_and_plans_render_like_omp() {
		// Claude TodoWrite / Codex turn plan (8.12, 13.13): the plan block.
		for (name, update, target, expect) in [
			(
				"claude todo write (8.12)",
				json!({"sessionUpdate":"plan","entries":[
					{"content":"Writing tests","status":"in_progress","priority":"medium"},
					{"content":"Update docs","status":"pending","priority":"medium"}]}),
				"0/2",
				vec![("Writing tests", "active"), ("Update docs", "pending")],
			),
			(
				"codex plan (13.13)",
				json!({"sessionUpdate":"plan","entries":[{"content":"Read parser","status":"completed","priority":"medium"},
					{"content":"Add test","status":"in_progress","priority":"medium"},{"content":"Ship","status":"pending","priority":"medium"}]}),
				"1/3",
				vec![("Read parser", "done"), ("Add test", "active"), ("Ship", "pending")],
			),
		] {
			let mut t = live();
			apply(&mut t, &[
				update,
				json!({"sessionUpdate":"agent_message_chunk","messageId":"item_0011","content":{"type":"text","text":"## Plan\n1. Read parser\n2. Add test"}}),
			]);
			let nodes = render(&t);
			let n = plan_node(&nodes);
			let p = n.props();
			assert_eq!(p["role"], "omp.tool.todo", "{name}");
			assert_eq!(p["title"], "Todo", "{name}");
			assert_eq!(p["target"], target, "{name}");
			assert_eq!(p["status"], "running", "{name}");
			assert_eq!(p["collapsed"], false, "{name}");
			assert_eq!(p["preview"], "none", "{name}");
			let expect: Vec<(String, String)> = expect
				.into_iter()
				.map(|(a, b)| (a.to_owned(), b.to_owned()))
				.collect();
			assert_eq!(items(n), expect, "{name}");
			end(&mut t);
			assert_eq!(plan_node(&render(&t)).props()["status"], "done", "{name}");
		}

		// Todo calls (permission-raised TodoWrite, Task* tools).
		let todo_write = json!({"_meta":{"claudeCode":{"toolName":"TodoWrite"}},"toolCallId":"toolu_TW","sessionUpdate":"tool_call","name":"TodoWrite",
			"rawInput":{"todos":[{"content":"Write tests","status":"completed","activeForm":"Writing tests"},
				{"content":"Update docs","status":"in_progress","activeForm":"Updating docs"}]},"status":"pending","title":"Update Todos","kind":"think"});
		let todo_done = json!({"_meta":{"claudeCode":{"toolName":"TodoWrite"}},"toolCallId":"toolu_TW","sessionUpdate":"tool_call_update","status":"completed",
			"rawOutput":"Todos have been modified successfully."});
		let list = json!({"_meta":{"claudeCode":{"toolName":"TaskList"}},"toolCallId":"toolu_TL","sessionUpdate":"tool_call","name":"TaskList",
			"rawInput":{},"status":"pending","title":"TaskList","kind":"other"});
		let list_done = json!({"_meta":{"claudeCode":{"toolName":"TaskList"}},"toolCallId":"toolu_TL","sessionUpdate":"tool_call_update","status":"completed",
			"rawOutput":"#1 [completed] Read parser\n#2 [in_progress] Add test (me)\n#3 [pending] Ship [blocked by #2]"});
		let update = json!({"_meta":{"claudeCode":{"toolName":"TaskUpdate"}},"toolCallId":"toolu_TU","sessionUpdate":"tool_call","name":"TaskUpdate",
			"rawInput":{"taskId":"2","status":"completed"},"status":"pending","title":"TaskUpdate","kind":"other"});
		for (name, updates, key, target, expect) in [
			(
				"todo write pending",
				vec![todo_write.clone()],
				"toolu_TW",
				"update 2 items",
				Some(vec![("Write tests", "done"), ("Updating docs", "active")]),
			),
			(
				"todo write done",
				vec![todo_write, todo_done],
				"toolu_TW",
				"1/2",
				Some(vec![("Write tests", "done"), ("Updating docs", "active")]),
			),
			("task list pending", vec![list.clone()], "toolu_TL", "list", None),
			(
				"task list done",
				vec![list, list_done],
				"toolu_TL",
				"1/3",
				Some(vec![("Read parser", "done"), ("Add test", "active"), ("Ship", "blocked")]),
			),
			("task update", vec![update], "toolu_TU", "done #2", None),
			(
				"task list as JSON text",
				vec![json!({"sessionUpdate":"tool_call", "toolCallId":"list", "name":"task_list",
					"title":"List tasks", "status":"completed",
					"rawOutput":json!({"tasks":[{"id":"1", "subject":"Read parser", "status":"in_progress"}]}).to_string()})],
				"list",
				"0/1",
				Some(vec![("Read parser", "active")]),
			),
			(
				"update plan as a tool call",
				vec![json!({"sessionUpdate":"tool_call", "toolCallId":"steps", "name":"update_plan",
					"title":"Update plan", "status":"completed", "rawInput":{"plan":[
						{"step":"Read parser","status":"completed"}, {"step":"Add test","status":"in_progress"}]}})],
				"steps",
				"1/2",
				Some(vec![("Read parser", "done"), ("Add test", "active")]),
			),
		] {
			let mut t = live();
			apply(&mut t, &updates);
			let nodes = render(&t);
			let n = tool(&nodes, key);
			let p = n.props();
			assert_eq!(p["role"], "omp.tool.todo", "{name}");
			assert_eq!(p["title"], "Todo", "{name}");
			assert_eq!(p["target"], target, "{name}");
			match expect {
				Some(expect) => {
					let expect: Vec<(String, String)> = expect
						.into_iter()
						.map(|(a, b)| (a.to_owned(), b.to_owned()))
						.collect();
					assert_eq!(items(n), expect, "{name}");
					assert_eq!(p["collapsed"], false, "{name}");
					assert_eq!(p["preview"], "none", "{name}");
				},
				None => assert!(all(n, "checklist").is_empty(), "{name}"),
			}
			assert_eq!(p.get("frame").and_then(Value::as_str), Some("card"), "{name}");
		}
	}

	#[test]
	fn antigravity_steps_are_the_turns_plan() {
		let steps = |id: &str, update: &str, statuses: [&str; 4]| {
			let steps: Vec<Value> = ["Read", "Edit", "Lint", "Test"]
				.into_iter()
				.zip(statuses)
				.map(|(title, status)| json!({"title": title, "status": status}))
				.collect();
			json!({"sessionUpdate": update, "toolCallId": id, "name": "update_steps", "kind": "other",
				"title": "Run update_steps", "status": "in_progress", "rawInput": {"steps": steps}})
		};
		let mut t = live();
		apply(&mut t, &[
			steps("call_S1", "tool_call", ["in_progress", "pending", "pending", "pending"]),
			steps("call_S1", "tool_call_update", ["in_progress", "pending", "pending", "pending"]),
			json!({"sessionUpdate":"tool_call","toolCallId":"call_R","name":"read_file","status":"completed","kind":"read",
				"title":"File a.rs","rawInput":{"Path":"/work/app/a.rs"},"rawOutput":"Showing lines 1-1 of 1\n1: x"}),
			steps("call_S2", "tool_call", ["done", "in_progress", "skipped", "failed"]),
			steps("call_S2", "tool_call_update", ["done", "in_progress", "skipped", "failed"]),
		]);
		let nodes = render(&t);
		let plans: Vec<_> = nodes
			.iter()
			.flat_map(|n| all(n, "tool"))
			.filter(|n| {
				n.props()["key"]
					.as_str()
					.is_some_and(|k| k.starts_with("plan-"))
			})
			.collect();
		assert_eq!(plans.len(), 1, "one live plan, updated in place");
		assert_eq!(plans[0].props()["target"], "1/4");
		let want = [("Read", "done"), ("Edit", "active"), ("Lint", "dropped"), ("Test", "blocked")];
		let got = items(plans[0]);
		assert_eq!(got, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
		assert_eq!(t.working(), Some("Edit"));
		for id in ["call_S1", "call_S2"] {
			let key = super::super::key(id);
			assert!(
				nodes
					.iter()
					.flat_map(|n| all(n, "tool"))
					.all(|n| n.props()["key"].as_str() != Some(key.as_str())),
				"{id} draws no card of its own"
			);
		}
	}
}
