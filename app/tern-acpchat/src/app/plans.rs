//! Plans the user decides on: the sheet over a plan an agent asks to approve
//! or the last one in the conversation, and what a decision does.

use stencil_acp::{acp, ext::legacy};

use super::{App, Ui, params, prompts::enqueue, session::By};
use crate::{
	config::{choices, select_of},
	model::Tone,
	overlay::{ModelChoice, Overlay as _},
	overlays::plan_review::{COMPACT, Decision, Model, PlanReview, Proposal},
	view::dock::{Delivery, Queued},
};

/// The modes a plan is executed in, by id, the first an agent has.
const WORKING_MODES: [&str; 5] = ["default", "agent", "build", "code", "interactive"];

/// Codex' option that switches plan mode, which has no category.
const CODEX_PLAN: &str = "collaboration_mode";

/// What a mode's id calls it: Copilot's are URLs ending in `#plan`.
fn mode_name(id: &str) -> &str {
	id.rsplit('#').next().unwrap_or(id)
}

/// Whether mode `id` only plans.
pub(super) fn plans(id: &str) -> bool {
	mode_name(id).eq_ignore_ascii_case("plan")
}

/// The mode among `modes` that executes a plan: `wanted`, else the first of
/// [`WORKING_MODES`], else the first that does more than plan.
fn working_mode<'a>(modes: &[&'a str], wanted: Option<&str>) -> Option<&'a str> {
	let named = |name: &str| modes.iter().copied().find(|id| mode_name(id) == name);
	wanted
		.and_then(named)
		.or_else(|| WORKING_MODES.into_iter().find_map(named))
		.or_else(|| modes.iter().copied().find(|id| !plans(id)))
}

impl App {
	/// The sheet for `proposal`; its overlay key and title.
	pub(super) fn open_plan(&mut self, proposal: Proposal) -> (String, String) {
		let compacts = self
			.transcript
			.session
			.commands
			.iter()
			.any(|command| command.name == COMPACT);
		let asked = proposal.id.is_some();
		let sheet = PlanReview::new(self.name(), proposal, self.executors(), compacts);
		let opened = (sheet.key().to_owned(), sheet.title().to_owned());
		if asked {
			self.overlays.raise(sheet);
		} else {
			self.overlays.open(sheet);
		}
		opened
	}

	/// Opens the last plan of the conversation to read, comment on or execute
	/// (`/plan-review`). An agent without plans of its own (opencode) plans in
	/// its reply while its plan mode is on.
	pub(super) fn review_plan(&mut self) {
		let plan = self.transcript.last_plan().or_else(|| {
			self
				.transcript
				.last_assistant_text()
				.filter(|_| self.planning())
		});
		match plan {
			Some(plan) => {
				self.open_plan(Proposal { id: None, plan, options: Vec::new(), ends: false });
			},
			None => {
				self
					.transcript
					.notice(Tone::Info, stencil_i18n::tr!("app_plans.no_plan_yet").into_owned());
			},
		}
	}

	/// The models a plan can be executed with.
	fn executors(&self) -> Vec<Model> {
		let category = acp::SessionConfigOptionCategory::Model;
		if let Some((option, select)) = select_of(&self.transcript.session.config, &category) {
			return choices(select)
				.into_iter()
				.map(|value| Model {
					choice:  ModelChoice::Config(option.id.clone(), value.value.clone()),
					name:    value.name.clone(),
					current: value.value == select.current_value,
				})
				.collect();
		}
		let listed = |models: &legacy::Models| {
			models
				.available
				.iter()
				.map(|model| Model {
					choice:  ModelChoice::Legacy(model.id.clone()),
					name:    model.name.clone(),
					current: model.id == models.current,
				})
				.collect()
		};
		self.session.legacy.as_ref().map_or_default(listed)
	}

	/// Whether the session is in a mode that only plans.
	pub(super) fn planning(&self) -> bool {
		self.transcript.session.mode.as_deref().is_some_and(plans) || self.plan_option().is_some()
	}

	/// The option that holds the session in plan mode, and its values.
	fn plan_option(&self) -> Option<(acp::SessionConfigId, Vec<acp::SessionConfigValueId>)> {
		self.transcript.session.config.iter().find_map(|option| {
			let acp::SessionConfigKind::Select(select) = &option.kind else {
				return None;
			};
			let switches = &*option.id.0 == CODEX_PLAN
				|| option.category == Some(acp::SessionConfigOptionCategory::Mode);
			(switches && plans(&select.current_value.0)).then(|| {
				let values = choices(select)
					.into_iter()
					.map(|v| v.value.clone())
					.collect();
				(option.id.clone(), values)
			})
		})
	}

	/// Leaves plan mode for `wanted` or the agent's usual working mode.
	fn leave_plan_mode(&mut self, wanted: Option<&str>) {
		if self.transcript.session.mode.as_deref().is_some_and(plans)
			&& let Some(modes) = &self.session.modes
		{
			let ids: Vec<&str> = modes.available_modes.iter().map(|m| &*m.id.0).collect();
			if let Some(mode) = working_mode(&ids, wanted) {
				return self.set_mode(acp::SessionModeId::new(mode.to_owned()));
			}
		}
		if let Some((option, values)) = self.plan_option() {
			let ids: Vec<&str> = values.iter().map(|value| &*value.0).collect();
			if let Some(mode) = working_mode(&ids, wanted) {
				let value = acp::SessionConfigValueId::new(mode.to_owned());
				self.set_config(option, acp::SessionConfigOptionValue::value_id(value), By::User);
			}
		}
	}

	/// Carries out what the user decided about a plan: the model first, then
	/// the answer, then the messages, ahead of what waits in the queue. They
	/// go once the turn ends, which turning a plan down does at Claude Code and
	/// Codex; another agent's turn is stopped for them.
	pub(super) fn decide_plan(&mut self, ui: &mut Ui, decision: Decision) {
		let Decision { id, outcome, model, leave, says, ends } = decision;
		if let Some(model) = model {
			self.switch_model(model, None, By::User);
		}
		if let Some(id) = id {
			self.requests.close_sheet(&id);
			if let Some(client) = &self.agent.client {
				client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
			}
		}
		if let Some(mode) = leave {
			self.leave_plan_mode(mode);
		}
		if says.is_empty() {
			return;
		}
		// Behind one another, ahead of the prompts that waited before.
		let waiting = std::mem::take(&mut self.prompts.queue);
		for text in says {
			let prompt = Queued {
				text,
				attachments: Vec::new(),
				delivery: Delivery::Interrupt,
				held: false,
				own: None,
			};
			enqueue(&mut self.prompts.queue, prompt);
		}
		self.prompts.queue.extend(waiting);
		if !ends {
			self.preempt_turn(ui);
		}
		self.drain_queue(ui);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_plan_is_executed_in_the_mode_picked_or_the_agents_working_one() {
		let claude = ["auto", "default", "plan", "bypassPermissions"];
		assert_eq!(working_mode(&claude, Some("auto")), Some("auto"));
		assert_eq!(working_mode(&claude, Some("acceptEdits")), Some("default"));
		assert_eq!(working_mode(&["build", "plan"], None), Some("build"));
		let copilot = ["https://x/modes#plan", "https://x/modes#autopilot", "https://x/modes#agent"];
		assert!(plans(copilot[0]));
		assert_eq!(working_mode(&copilot, None), Some(copilot[2]));
		assert_eq!(working_mode(&["plan", "yolo"], None), Some("yolo"));
		assert_eq!(working_mode(&["plan"], None), None);
	}
}
