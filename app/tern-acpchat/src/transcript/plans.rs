//! Compactions and plans: reducer handling for compaction progress and plan
//! documents.

use super::*;

impl Transcript {
	/// A `compaction_update`: the first one places the compaction, later
	/// ones patch it (an omitted `summary` / `error` keeps its value, `null`
	/// or `[]` clears it; an unknown status keeps the old one).
	pub(super) fn compaction_update(&mut self, update: acp::CompactionUpdate, now: u64) {
		let id = update.compaction_id.0.to_string();
		let status = match update.status {
			acp::CompactionStatus::InProgress => Some(CompactionStatus::Running),
			acp::CompactionStatus::Completed => Some(CompactionStatus::Done),
			acp::CompactionStatus::Failed => Some(CompactionStatus::Failed),
			acp::CompactionStatus::Cancelled => Some(CompactionStatus::Cancelled),
			_ => None,
		};
		let summary = update
			.summary
			.as_opt_ref()
			.map(|blocks| blocks.map_or_default(|blocks| summary_text(blocks)));
		let error = update.error.as_opt_ref().map(Option::<&String>::cloned);
		if status == Some(CompactionStatus::Done) {
			self.measuring = Some(id.clone());
			self.session.outdated = true;
		}
		self.with_compaction(&id, now, |c| {
			if let Some(status) = status {
				c.status = status;
			}
			if let Some(summary) = summary {
				c.summary = summary;
			}
			if let Some(error) = error {
				c.error = error;
			}
			c.took = match c.status {
				CompactionStatus::Running => None,
				_ => c.took.or_else(|| Some(now.saturating_sub(c.started))),
			};
		});
	}

	/// Runs `f` on compaction `id`, placing a running one in the turn
	/// updates land in first when it is new.
	pub(super) fn with_compaction(&mut self, id: &str, now: u64, f: impl FnOnce(&mut Compaction)) {
		if !self.compactions.contains_key(id) {
			let counts = self.compacted.take();
			let exact = counts.is_some();
			let (before, after) = counts.unwrap_or_else(|| {
				let used = self.session.usage.as_ref().map(|usage| usage.used);
				(used.filter(|&used| used > 0), None)
			});
			let compaction = Compaction {
				id: id.to_owned(),
				status: CompactionStatus::Running,
				summary: String::new(),
				before,
				after,
				exact,
				error: None,
				started: now,
				took: None,
				window: None,
			};
			let at = self.with_turn(now, |turn, index| {
				end_thinking(turn, now);
				turn.blocks.push(Block::Compaction(compaction));
				Loc { entry: index, slot: Slot::Block(turn.blocks.len() - 1) }
			});
			self.compactions.insert(id.to_owned(), at);
		}
		let Some(&Loc { entry, slot: Slot::Block(i) }) = self.compactions.get(id) else {
			return;
		};
		let Some(item) = self.items.get_mut(entry) else {
			return;
		};
		if let Entry::Turn(turn) = &mut item.entry
			&& let Some(Block::Compaction(c)) = turn.blocks.get_mut(i)
		{
			f(c);
			item.rev += 1;
		}
	}

	/// Puts on each waiting entry which unfinished ones it waits for
	/// ([`ext::BLOCKED_BY`]), as Copilot recorded it.
	fn mark_blocked(&self, entries: &mut [acp::PlanEntry]) {
		let open: Vec<String> = entries
			.iter()
			.filter(|e| e.status != acp::PlanEntryStatus::Completed)
			.map(|e| e.content.clone())
			.collect();
		for entry in entries
			.iter_mut()
			.filter(|e| e.status == acp::PlanEntryStatus::Pending)
		{
			let blockers: Vec<Value> = self
				.todo_graph
				.blockers(&entry.content)
				.filter(|title| open.iter().any(|t| t == title))
				.map(Value::from)
				.collect();
			if !blockers.is_empty() {
				entry
					.meta
					.get_or_insert_default()
					.insert(ext::BLOCKED_BY.to_owned(), blockers.into());
			}
		}
	}

	/// The first smaller context reported after a compaction is what it left;
	/// counts the agent gave with it stand.
	pub(super) fn measure_compaction(&mut self, used: u64, window: u64) {
		let Some(id) = self.measuring.take() else {
			return;
		};
		let mut told = false;
		if let Some(Loc { entry, slot: Slot::Block(at) }) = self.compactions.get(&id).copied()
			&& let Some(Item { entry: Entry::Turn(turn), rev, .. }) = self.items.get_mut(entry)
			&& let Some(Block::Compaction(c)) = turn.blocks.get_mut(at)
		{
			told = c.after.is_some() || c.before.is_none_or(|before| used < before);
			if told {
				c.after.get_or_insert(used);
				c.window = Some(window).filter(|&size| size > 0);
				*rev += 1;
			}
		}
		if !told {
			self.measuring = Some(id);
		}
	}

	/// The turn's plan: replaced where it is (an earlier segment of the live
	/// turn too), else a new block.
	pub(super) fn plan(&mut self, mut entries: Vec<acp::PlanEntry>, now: u64) {
		self.mark_blocked(&mut entries);
		let earlier = self.segments.iter().rev().copied().find(|&index| {
			matches!(
				self.items.get(index).map(|item| &item.entry),
				Some(Entry::Turn(turn)) if turn.blocks.iter().any(|b| matches!(b, Block::Plan(_)))
			)
		});
		if let Some(item) = earlier.and_then(|index| self.items.get_mut(index))
			&& let Entry::Turn(turn) = &mut item.entry
			&& let Some(Block::Plan(old)) =
				turn.blocks.iter_mut().find(|b| matches!(b, Block::Plan(_)))
		{
			*old = entries;
			item.rev += 1;
			return;
		}
		self.with_turn(now, |turn, _| {
			if let Some(Block::Plan(old)) =
				turn.blocks.iter_mut().find(|b| matches!(b, Block::Plan(_)))
			{
				*old = entries;
			} else {
				end_thinking(turn, now);
				turn.blocks.push(Block::Plan(entries));
			}
		});
	}

	/// A `plan_update`: the plan document of its `planId` is placed in the
	/// turn updates land in the first time and replaced in place after
	/// (shown again when it was removed).
	pub(super) fn plan_update(&mut self, content: acp::PlanUpdateContent, now: u64) {
		let (id, body) = match content {
			acp::PlanUpdateContent::Items(mut plan) => {
				self.mark_blocked(&mut plan.entries);
				self.mark_todos(&plan.plan_id.0, &mut plan.entries);
				(plan.plan_id, PlanBody::Items(plan.entries))
			},
			acp::PlanUpdateContent::Markdown(plan) => (plan.plan_id, PlanBody::Markdown(plan.content)),
			_ => {
				tracing::debug!("plan update of an unknown kind; dropped");
				return;
			},
		};
		self.plan_doc(id.0.to_string(), body, now);
	}

	/// A `plan_update` naming a file, placed as the other plan documents are;
	/// a local file is read now ([`read_plan`]).
	pub fn plan_file(&mut self, plan: ext::PlanFile, now: u64) {
		let text = read_plan(&plan.uri);
		self.plan_doc(plan.id, PlanBody::File { uri: plan.uri, text }, now);
	}

	/// Places or replaces plan document `id`.
	fn plan_doc(&mut self, id: String, body: PlanBody, now: u64) {
		if self.plans.contains_key(&id) {
			self.with_plan(&id, |doc| {
				doc.body = body;
				doc.removed = false;
			});
			return;
		}
		let doc = PlanDoc { id: id.clone(), body, removed: false };
		let at = self.with_turn(now, |turn, index| {
			end_thinking(turn, now);
			turn.blocks.push(Block::PlanDoc(doc));
			Loc { entry: index, slot: Slot::Block(turn.blocks.len() - 1) }
		});
		self.plans.insert(id, at);
	}

	/// The last plan in the conversation, in Markdown: one an agent asked to
	/// approve, else a plan document.
	pub fn last_plan(&self) -> Option<String> {
		let of = |block: &Block| match block {
			Block::Tool(tool) if tool.name == "plan_mode" => {
				let plan = tool.raw_input.as_ref()?.get("plan")?.as_str()?;
				Some(plan.to_owned())
			},
			Block::PlanDoc(doc) if !doc.removed => match &doc.body {
				PlanBody::Markdown(text) => Some(text.clone()),
				PlanBody::File { text, .. } => text.clone(),
				PlanBody::Items(_) => None,
			},
			_ => None,
		};
		self
			.items
			.iter()
			.rev()
			.filter_map(|item| match &item.entry {
				Entry::Turn(turn) => Some(turn),
				_ => None,
			})
			.flat_map(|turn| turn.blocks.iter().rev())
			.filter_map(of)
			.find(|plan| !plan.trim().is_empty())
	}

	/// Records what the user answered to questions the agent asked without a
	/// call of its own: `asked` has them as Claude Code's ask call does
	/// (`{questions, answers, annotations}`).
	pub fn asked(&mut self, asked: serde_json::Value, now: u64) {
		// Several questions can be answered within a single turn, without
		// another transcript entry between their cards.
		let mut tool = Tool::new(format!("asked:{}", self.next_id()), now);
		"ask".clone_into(&mut tool.name);
		tool.status = ToolStatus::Done;
		tool.took = Some(0);
		tool.raw_input = Some(asked.clone());
		tool
			.meta
			.insert("claudeCode".to_owned(), serde_json::json!({ "toolResponse": asked }));
		self.push_block(Block::Tool(Box::new(tool)), now);
	}

	/// Runs `f` on plan document `id`, bumping its entry's revision; `false`
	/// when the plan is unknown.
	pub(super) fn with_plan(&mut self, id: &str, f: impl FnOnce(&mut PlanDoc)) -> bool {
		let Some(&Loc { entry, slot: Slot::Block(i) }) = self.plans.get(id) else {
			return false;
		};
		let Some(item) = self.items.get_mut(entry) else {
			return false;
		};
		let Entry::Turn(turn) = &mut item.entry else {
			return false;
		};
		let Some(Block::PlanDoc(doc)) = turn.blocks.get_mut(i) else {
			return false;
		};
		f(doc);
		item.rev += 1;
		true
	}
}
