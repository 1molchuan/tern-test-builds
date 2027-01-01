//! A question the chat itself puts to the agent, in a session of its own.
//!
//! The session is opened for the question and deleted after (an agent that
//! can't delete keeps it, out of Tern's lists, as a side question's copy is).
//! It runs on the model asked for, else on the cheapest one the agent offers
//! ([`small_model`]), in a mode that changes nothing, with instructions of its
//! own in place of the agent's where the agent takes them. Nothing of it
//! enters the conversation or its usage.
//!
//! One question of each [`What`] is out at a time. Its answer, or why there
//! is none, goes to whoever asked: the session's name ([`super::titles`]),
//! precise mode's look at a reply ([`super::precise`]), the Git page's commit
//! message ([`super::git`]).

use std::{borrow::Cow, collections::VecDeque};

use serde_json::Value;
use stencil_acp::{
	RpcError, acp,
	ext::legacy,
	models::{Catalog, Listed, ModelInfo},
};

use super::{
	App, Ui, params,
	requests::{Pending, Request},
	session::{config_pick, legacy_find},
	side::read_only,
};
use crate::config::{choices, select_of};

/// The most a question nobody asked for may cost at list price, in US
/// dollars, where the model's price is known and nobody chose the model: past
/// it the question isn't asked ([`Ask::capped`]).
const DEAREST: f64 = 0.02;

/// About how many tokens an agent sends ahead of the question: its own
/// instructions and its tools.
const AHEAD: f64 = 15_000.0;

/// What one of a Copilot plan's premium requests is worth, in US dollars.
const PREMIUM: f64 = 0.04;

/// How many sessions asked in are remembered, for what they still send.
const SPENT: usize = 32;

/// Words in a model's name that say it is its maker's small one, the
/// smallest first.
const SMALL: [&str; 6] = ["haiku", "nano", "mini", "lite", "flash", "small"];

/// What a question is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum What {
	/// The session's name.
	Title,
	/// Whether the turn that just ended left work undone.
	Precise,
	/// The message for the changes staged on the Git page.
	Commit,
}

/// A question to put.
pub(super) struct Ask {
	/// What is asked.
	pub(super) question: String,
	/// The agent's instructions for the session asked in, where it takes
	/// them. The model reads them, so they aren't translated.
	pub(super) system:   Cow<'static, str>,
	/// The model to ask, by what it may be listed as (its id, its name): the
	/// first the agent offers. None, or none it offers: its cheapest.
	pub(super) model:    Vec<String>,
	/// Whether it goes unasked when the agent's cheapest model costs more
	/// than [`DEAREST`]: so for what the chat does unasked, not for what the
	/// user turned on.
	pub(super) capped:   bool,
}

/// A question out.
struct Errand {
	/// What it is about.
	what:     What,
	/// What is asked.
	question: String,
	/// The model to ask, by what it may be listed as.
	model:    Vec<String>,
	/// Whether a model too dear isn't asked ([`Ask::capped`]).
	capped:   bool,
	/// The session asked in, once it opened.
	session:  Option<acp::SessionId>,
	/// What it is set to before it is asked.
	steps:    VecDeque<Step>,
	/// What it said so far.
	answer:   String,
}

/// A setting of the session asked in.
struct Step {
	method: &'static str,
	params: Value,
	/// Whether the question is dropped when the agent refuses it.
	needed: bool,
}

/// The questions out and the sessions they were asked in.
#[derive(Default)]
pub(super) struct Errands {
	/// The questions out, one of a kind at most.
	out:   Vec<Errand>,
	/// The sessions asked in before, the oldest first: what they still send
	/// is nobody's.
	spent: VecDeque<acp::SessionId>,
}

impl Errands {
	/// Whether a question about `what` is out.
	pub(super) fn out(&self, what: What) -> bool {
		self.out.iter().any(|errand| errand.what == what)
	}

	/// Whether a question is, or was, asked in `session`.
	pub(super) fn asked_in(&self, session: &acp::SessionId) -> bool {
		let asked = |errand: &Errand| errand.session.as_ref() == Some(session);
		self.out.iter().any(asked) || self.spent.contains(session)
	}

	/// The question about `what`, taken.
	fn take(&mut self, what: What) -> Option<Errand> {
		let at = self.out.iter().position(|errand| errand.what == what)?;
		Some(self.out.swap_remove(at))
	}

	/// `session` was asked in and is done with.
	pub(super) fn spend(&mut self, session: acp::SessionId) {
		if self.spent.len() == SPENT {
			self.spent.pop_front();
		}
		self.spent.push_back(session);
	}
}

/// The model a question is asked of.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Small {
	/// The one the session opened with.
	Opened,
	/// This value of the model option.
	Config(acp::SessionConfigId, acp::SessionConfigValueId),
	/// This one of the legacy `models`.
	Legacy(String),
	/// None: every one the agent offers costs too much to ask unasked.
	TooDear,
}

/// What asking a model a question costs at list price, in US dollars, as far
/// as `info` tells.
fn cost(info: &ModelInfo) -> Option<f64> {
	if let Some(requests) = info.multiplier {
		return Some(requests * PREMIUM);
	}
	let price = info.price?;
	Some(price.input.mul_add(AHEAD, price.output * 100.0) / 1_000_000.0)
}

/// Whether `name` says a model is its maker's small one, and how small:
/// the place of its word in [`SMALL`].
fn smallness(name: &str) -> Option<usize> {
	let name = name.to_ascii_lowercase();
	let words: Vec<&str> = name.split(|c: char| !c.is_ascii_alphanumeric()).collect();
	SMALL.iter().position(|small| words.contains(small))
}

/// The cheapest of the models a session opened with `config` or the legacy
/// `models` offers, among those of the provider the chat is `using` (the
/// `provider/` its model's id starts with), so that it is one the user is
/// signed in for.
///
/// By list price where `catalog` or the agent knows one for `agent`'s
/// models; else the one named as its maker's small one; else the one the
/// session opened with. `capped`: none of them when the cheapest costs more
/// than [`DEAREST`] and none is named as small.
pub(super) fn small_model(
	catalog: &Catalog,
	agent: &str,
	config: &[acp::SessionConfigOption],
	models: Option<&legacy::Models>,
	using: Option<&str>,
	capped: bool,
) -> Small {
	struct Offer<'a> {
		listed: Listed<'a>,
		pick:   Small,
		opened: bool,
	}
	let category = acp::SessionConfigOptionCategory::Model;
	let mut offers: Vec<Offer<'_>> = Vec::new();
	if let Some((option, select)) = select_of(config, &category) {
		offers.extend(choices(select).into_iter().map(|choice| Offer {
			listed: Listed::from(choice),
			pick:   Small::Config(option.id.clone(), choice.value.clone()),
			opened: choice.value == select.current_value,
		}));
	} else if let Some(models) = models {
		offers.extend(models.available.iter().map(|model| Offer {
			listed: Listed::from(model),
			pick:   Small::Legacy(model.id.clone()),
			opened: model.id == models.current,
		}));
	}
	let provider = using
		.and_then(|id| id.split_once('/'))
		.map(|(provider, _)| provider);
	if let Some(provider) = provider {
		let theirs = |offer: &Offer<'_>| {
			offer
				.listed
				.id
				.strip_prefix(provider)
				.is_some_and(|rest| rest.starts_with('/'))
		};
		if offers.iter().any(theirs) {
			offers.retain(theirs);
		}
	}
	let taken = |offer: Offer<'_>| {
		if offer.opened {
			Small::Opened
		} else {
			offer.pick
		}
	};
	let costs: Vec<Option<f64>> = offers
		.iter()
		.map(|offer| catalog.get(agent, offer.listed).as_ref().and_then(cost))
		.collect();
	let cheapest = costs
		.iter()
		.enumerate()
		.filter_map(|(at, cost)| Some((at, (*cost)?)))
		.min_by(|a, b| a.1.total_cmp(&b.1));
	if let Some((at, cost)) = cheapest
		&& cost <= DEAREST
	{
		return taken(offers.swap_remove(at));
	}
	let named = offers
		.iter()
		.enumerate()
		.filter(|(at, _)| costs[*at].is_none())
		.filter_map(|(at, offer)| {
			let by_id = smallness(offer.listed.id);
			let by_name = offer.listed.name.and_then(smallness);
			Some((at, by_id.into_iter().chain(by_name).min()?))
		})
		.min_by_key(|(_, small)| *small);
	match (named, cheapest) {
		(Some((at, _)), _) => taken(offers.swap_remove(at)),
		(None, Some(_)) if capped => Small::TooDear,
		(None, Some((at, _))) => taken(offers.swap_remove(at)),
		(None, None) => Small::Opened,
	}
}

/// The model `wanted` (an id or a name) among those a session opened with
/// `config` or the legacy `models` offers; `None` when it isn't offered.
fn chosen_model(
	config: &[acp::SessionConfigOption],
	models: Option<&legacy::Models>,
	wanted: &str,
) -> Option<Small> {
	let category = acp::SessionConfigOptionCategory::Model;
	if select_of(config, &category).is_some() {
		let (id, value, current) = config_pick(config, &category, wanted)?;
		return Some(if current {
			Small::Opened
		} else {
			Small::Config(id, value)
		});
	}
	let models = models?;
	let hit = legacy_find(models, wanted)?;
	Some(if hit.id == models.current {
		Small::Opened
	} else {
		Small::Legacy(hit.id.clone())
	})
}

impl App {
	/// Puts `ask` to the agent as the question about `what`, unless one is
	/// out already or no agent runs; whether it was asked.
	pub(super) fn errand(&mut self, what: What, ask: Ask) -> bool {
		if self.agent.client.is_none() || self.errands.out(what) {
			return false;
		}
		// Read by the time the session opens, where it is on the disk.
		self.catalog();
		let own = self
			.agent
			.caps()
			.and_then(|caps| caps.session_capabilities.system_prompt.as_ref())
			.and_then(|prompt| prompt.mode.as_ref())
			.is_some_and(|mode| mode.override_.is_some());
		let own = own.then(|| {
			acp::SystemPrompt::new(vec![ask.system.into_owned().into()])
				.mode(acp::SystemPromptMode::Override)
		});
		let request = acp::NewSessionRequest::new(self.launch.cwd.clone())
			.system_prompt(own)
			.meta(self.session_meta());
		self.errands.out.push(Errand {
			what,
			question: ask.question,
			model: ask.model,
			capped: ask.capped,
			session: None,
			steps: VecDeque::new(),
			answer: String::new(),
		});
		self.request(acp::AGENT_METHOD_NAMES.session_new, &request, Pending::ErrandNew(what));
		true
	}

	/// The session to ask about `what` in opened as `result` says: it is set
	/// to the model asked for, else the agent's cheapest, and to change
	/// nothing, then asked.
	pub(super) fn errand_opened(&mut self, what: What, result: Value) {
		let models = legacy::Models::from_response(&result);
		let opened = match serde_json::from_value::<acp::NewSessionResponse>(result) {
			Ok(opened) => opened,
			Err(err) => return self.errand_failed(what, &err.to_string()),
		};
		let session = opened.session_id;
		self.keep_out(&session);
		// The question was given up while the session opened, or has another
		// one already.
		let waits = |errand: &&mut Errand| errand.what == what && errand.session.is_none();
		let Some((wanted, capped)) = self
			.errands
			.out
			.iter_mut()
			.find(waits)
			.map(|errand| (errand.model.clone(), errand.capped))
		else {
			self.errands.spend(session.clone());
			return self.errand_over(session);
		};
		let config = opened.config_options.unwrap_or_default();
		let chosen = wanted
			.iter()
			.find_map(|wanted| chosen_model(&config, models.as_ref(), wanted));
		let model = chosen.unwrap_or_else(|| {
			let catalog = self.catalog();
			let using = self.models().map(|(current, _)| current.to_owned());
			let agent = &self.launch.agent.id;
			small_model(&catalog, agent, &config, models.as_ref(), using.as_deref(), capped)
		});
		let mut steps = VecDeque::new();
		match model {
			Small::Opened => {},
			Small::Config(id, value) => {
				let value = acp::SessionConfigOptionValue::value_id(value);
				let request = acp::SetSessionConfigOptionRequest::new(session.clone(), id, value);
				steps.push_back(Step {
					method: acp::AGENT_METHOD_NAMES.session_set_config_option,
					params: params(&request),
					needed: true,
				});
			},
			Small::Legacy(model) => steps.push_back(Step {
				method: legacy::SET_MODEL,
				params: legacy::set_model_params(&session, &model),
				needed: true,
			}),
			Small::TooDear => {
				self.errands.take(what);
				self.errands.spend(session.clone());
				self.errand_over(session);
				let why = stencil_i18n::tr!("app_titles.too_dear", agent = self.name());
				return self.errand_unanswered(what, &why);
			},
		}
		if let Some((method, params)) = read_only(&session, opened.modes.as_ref(), &config) {
			steps.push_back(Step { method, params, needed: false });
		}
		if let Some(errand) = self.errands.out.iter_mut().find(waits) {
			errand.session = Some(session);
			errand.steps = steps;
		}
		self.errand_step(what);
	}

	/// Sets the session the question about `what` is asked in to what is
	/// next, then asks.
	pub(super) fn errand_step(&mut self, what: What) {
		let Some(errand) = self.errands.out.iter_mut().find(|e| e.what == what) else {
			return;
		};
		let Some(session) = errand.session.clone() else {
			return;
		};
		if let Some(step) = errand.steps.pop_front() {
			let pending = Pending::ErrandStep { what, needed: step.needed };
			return self.send(Request { what: pending, method: step.method, params: step.params });
		}
		let question = acp::ContentBlock::from(errand.question.clone());
		let request = acp::PromptRequest::new(session, vec![question]);
		self.request(acp::AGENT_METHOD_NAMES.session_prompt, &request, Pending::ErrandPrompt(what));
	}

	/// Takes the updates of the sessions questions are asked in: what the one
	/// asked says is its answer, the rest goes nowhere.
	pub(super) fn errand_update(&mut self, note: &acp::SessionNotification) -> bool {
		if !self.errands.asked_in(&note.session_id) {
			return false;
		}
		let asked = |errand: &&mut Errand| errand.session.as_ref() == Some(&note.session_id);
		if let Some(errand) = self.errands.out.iter_mut().find(asked)
			&& let acp::SessionUpdate::AgentMessageChunk(chunk) = &note.update
			&& let acp::ContentBlock::Text(text) = &chunk.content
		{
			errand.answer.push_str(&text.text);
		}
		true
	}

	/// The agent answered the question about `what`: its session goes, and
	/// who asked reads what it said.
	pub(super) fn errand_answered(&mut self, ui: &mut Ui, what: What) {
		let Some(errand) = self.errands.take(what) else {
			return;
		};
		if let Some(session) = errand.session {
			self.errands.spend(session.clone());
			self.errand_over(session);
		}
		match what {
			What::Title => self.title_answered(&errand.answer),
			What::Precise => self.precise_judged(ui, &errand.answer),
			What::Commit => self.message_written(&errand.answer),
		}
	}

	/// The question about `what` went nowhere, for `why`.
	pub(super) fn errand_failed(&mut self, what: What, why: &str) {
		if self.errand_drop(what) {
			self.errand_unanswered(what, why);
		}
	}

	/// Tells who asked about `what` that no answer comes, for `why`.
	fn errand_unanswered(&mut self, what: What, why: &str) {
		tracing::debug!(?what, why, "a question of the chat's own went unanswered");
		match what {
			What::Title => self.title_failed(why),
			What::Precise => self.precise_unjudged(why),
			What::Commit => self.message_failed(why),
		}
	}

	/// A request about the question about `what` was refused with `err`;
	/// `needed`: the question depended on it.
	pub(super) fn errand_refused(&mut self, what: What, needed: bool, err: &RpcError) {
		if needed {
			self.errand_failed(what, &err.message);
		} else {
			self.errand_step(what);
		}
	}

	/// Gives the question about `what` up, telling nobody: its session goes
	/// once it is open. Whether one was out.
	pub(super) fn errand_drop(&mut self, what: What) -> bool {
		let Some(errand) = self.errands.take(what) else {
			return false;
		};
		if let Some(session) = errand.session {
			self.errands.spend(session.clone());
			self.errand_over(session);
		}
		true
	}

	/// `session` was asked in and is needed no more: it is deleted, or
	/// closed and kept out of the lists when the agent can't.
	fn errand_over(&mut self, session: acp::SessionId) {
		if self.agent.can_delete() {
			let request = acp::DeleteSessionRequest::new(session.clone());
			let what = Pending::ErrandDelete(session);
			self.request(acp::AGENT_METHOD_NAMES.session_delete, &request, what);
		} else {
			self.send_close(&session);
		}
	}

	/// The agent exited: the questions went with it, and nobody waits for
	/// their answers.
	pub(super) fn errands_gone(&mut self) {
		if self.errands.out(What::Commit) {
			let why = stencil_i18n::tr!("git.no_agent", agent = self.name());
			self.message_failed(&why);
		}
		self.errands.out.clear();
		self.titles_gone();
		self.precise_gone();
	}

	/// Leaving: the sessions still asked in are deleted with the agent's last
	/// requests.
	pub(super) fn delete_errand_sessions(&mut self) {
		for what in [What::Title, What::Precise, What::Commit] {
			self.errand_drop(what);
		}
		self.titles_gone();
		self.precise_gone();
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn models(current: &str, ids: &[&str]) -> Vec<acp::SessionConfigOption> {
		let options: Vec<Value> = ids
			.iter()
			.map(|id| json!({"value": id, "name": id}))
			.collect();
		let option = json!({
			"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": current, "options": options,
		});
		vec![serde_json::from_value(option).expect("a model option")]
	}

	fn config(id: &str) -> Small {
		Small::Config(acp::SessionConfigId::new("model"), acp::SessionConfigValueId::new(id))
	}

	#[test]
	fn a_question_is_asked_of_the_small_model_of_the_provider_in_use() {
		let none = Catalog::default();
		let pick = |current: &str, ids: &[&str], using: Option<&str>| {
			small_model(&none, "custom", &models(current, ids), None, using, true)
		};
		// No price known: the one named as small, the smallest of them.
		let claude = ["default", "claude-fable-5-2[1m]", "claude-haiku-5-5", "claude-sonnet-5-5"];
		assert_eq!(pick("default", &claude, None), config("claude-haiku-5-5"));
		assert_eq!(pick("claude-haiku-5-5", &claude, None), Small::Opened);
		let google = ["gemini-3-pro", "gemini-3-flash", "gemini-3-flash-lite"];
		assert_eq!(pick("gemini-3-pro", &google, None), config("gemini-3-flash-lite"));
		assert_eq!(pick("gemini-3-pro", &["gemini-3-pro", "minimax-m2"], None), Small::Opened);
		// Only the provider the chat uses: the user is signed in for it.
		let mixed = ["free/tiny-mini", "newapi/claude-fable-5-2", "newapi/claude-haiku-5-5"];
		let using = Some("newapi/claude-fable-5-2");
		assert_eq!(pick("free/tiny-mini", &mixed, using), config("newapi/claude-haiku-5-5"));
		// A price the agent states decides before a name does, and a model
		// too dear isn't asked.
		let priced_for = |offers: &[(&str, Option<&str>)], capped: bool| {
			let options: Vec<Value> = offers
				.iter()
				.map(|(id, usage)| json!({"value": id, "name": id, "_meta": {"copilotUsage": usage}}))
				.collect();
			let option = json!({
				"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": offers[0].0, "options": options,
			});
			let config = vec![serde_json::from_value(option).expect("a model option")];
			small_model(&none, "custom", &config, None, None, capped)
		};
		let priced = |offers: &[(&str, Option<&str>)]| priced_for(offers, true);
		let free = [("big", Some("1x")), ("third-mini", Some("0.33x")), ("free", Some("0x"))];
		assert_eq!(priced(&free), config("free"));
		assert_eq!(priced(&[("big", Some("1x")), ("bigger", Some("3x"))]), Small::TooDear);
		// What the user turned on is asked of the cheapest all the same.
		let dear = [("bigger", Some("3x")), ("big", Some("1x"))];
		assert_eq!(priced_for(&dear, false), config("big"));
		assert_eq!(priced_for(&free, false), config("free"));
		assert_eq!(priced(&[("big", Some("1x")), ("x-haiku", None)]), config("x-haiku"));
		// The legacy list is read the same way.
		let legacy = legacy::Models::from_response(&json!({"models": {
			"currentModelId": "big",
			"availableModels": [{"modelId": "big", "name": "Big"}, {"modelId": "s", "name": "Small 2"}],
		}}));
		assert_eq!(
			small_model(&none, "custom", &[], legacy.as_ref(), None, true),
			Small::Legacy("s".to_owned())
		);
		assert_eq!(small_model(&none, "custom", &[], None, None, true), Small::Opened);
	}

	#[test]
	fn the_model_asked_for_is_taken_by_id_or_name_whatever_it_costs() {
		let offered = models("big", &["big", "bigger", "big-mini"]);
		assert_eq!(chosen_model(&offered, None, "bigger"), Some(config("bigger")));
		assert_eq!(chosen_model(&offered, None, "BIG-MINI"), Some(config("big-mini")));
		assert_eq!(chosen_model(&offered, None, "big"), Some(Small::Opened));
		assert_eq!(chosen_model(&offered, None, "gone"), None);
		let legacy = legacy::Models::from_response(&json!({"models": {
			"currentModelId": "big",
			"availableModels": [{"modelId": "big", "name": "Big"}, {"modelId": "s", "name": "Small 2"}],
		}}));
		assert_eq!(
			chosen_model(&[], legacy.as_ref(), "small 2"),
			Some(Small::Legacy("s".to_owned()))
		);
		assert_eq!(chosen_model(&[], legacy.as_ref(), "big"), Some(Small::Opened));
		assert_eq!(chosen_model(&[], None, "big"), None);
	}
}
