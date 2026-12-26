//! The chat's name, asked of the agent itself.
//!
//! An agent names a session once, from its first prompt (Claude Code, Codex,
//! `OpenCode` from 2.5), or not at all, and the conversation moves on from
//! there. So the chat asks: once the first turn is answered and the session
//! has no name but its first prompt's, and again every [`EVERY`] prompts,
//! whether the name still fits. `/rename` asks at once.
//!
//! The question goes to a session of its own, opened for it and deleted
//! after (an agent that can't delete keeps it, out of Tern's lists, as a side
//! question's copy is): what the user asked for, quoted, and the name so
//! far. It runs on the cheapest model the agent offers ([`small_model`]),
//! in a mode that changes nothing, with instructions of its own in place of
//! the agent's where the agent takes them. Nothing of it enters the
//! conversation or its usage.
//!
//! The name is stored where the sessions list reads it: at the agent
//! (`session/set_title`), else in Tern's marks. A session the user named
//! themselves is left alone.

use std::{collections::VecDeque, fmt::Write as _};

use serde_json::Value;
use stencil_acp::{
	RpcError, acp,
	ext::legacy,
	models::{Catalog, Listed, ModelInfo},
};

use super::{
	App, params,
	requests::{Pending, Request},
	side::read_only,
};
use crate::{
	config::{choices, select_of},
	sessions::marks::Change,
};

/// How many prompts go by before the name is looked at again.
pub(super) const EVERY: usize = 5;

/// The most a question may cost at list price, in US dollars, where the
/// model's price is known: past it the session keeps the name it has.
const DEAREST: f64 = 0.02;

/// About how many tokens an agent sends ahead of the question: its own
/// instructions and its tools.
const AHEAD: f64 = 15_000.0;

/// What one of a Copilot plan's premium requests is worth, in US dollars.
const PREMIUM: f64 = 0.04;

/// The most of one request quoted, in characters.
const QUOTED: usize = 240;

/// How many of the latest requests are quoted after the first.
const LATEST: usize = 6;

/// The longest name taken, in characters.
const NAME_MAX: usize = 60;

/// How many sessions asked in are remembered, for what they still send.
const SPENT: usize = 32;

/// The agent's instructions for the session asked in, where it takes them.
/// The model reads them, so they aren't translated.
const SYSTEM: &str =
	"You name conversations. You reply with a short title and nothing else. You never use tools.";

/// What goes ahead of the requests. The model reads it, so it isn't
/// translated.
const ASK: &str = "This is not a task: use no tools, read no files and run no commands.\nName the \
                   conversation below for a list of chats. Reply with the title alone: at most 6 \
                   words (16 characters in Chinese, Japanese or Korean), in the language of the \
                   requests, without quotes or a full stop.";

/// The reply that leaves the name as it is.
const KEEP: &str = "KEEP";

/// Words in a model's name that say it is its maker's small one, the
/// smallest first.
const SMALL: [&str; 6] = ["haiku", "nano", "mini", "lite", "flash", "small"];

/// The chat's name for its session.
#[derive(Default)]
pub(super) struct Titles {
	/// The session `since` and `asked` count for.
	of:     Option<acp::SessionId>,
	/// The prompts sent since its name was last asked about.
	since:  usize,
	/// It was asked about once.
	asked:  bool,
	/// The question out.
	asking: Option<Asking>,
	/// The sessions asked in before, the oldest first: what they still send
	/// is nobody's.
	spent:  VecDeque<acp::SessionId>,
}

/// A question about a session's name.
struct Asking {
	/// The session being named.
	of:       acp::SessionId,
	/// Its name when asked; `None` when it had none of its own.
	current:  Option<String>,
	/// What is asked.
	question: String,
	/// The session asked in, once it opened.
	session:  Option<acp::SessionId>,
	/// What it is set to before it is asked.
	steps:    VecDeque<Step>,
	/// What it said so far.
	answer:   String,
	/// The user asked (`/rename`) and hears how it went.
	told:     bool,
}

/// A setting of the session asked in.
struct Step {
	method: &'static str,
	params: Value,
	/// Whether the question is dropped when the agent refuses it.
	needed: bool,
}

impl Titles {
	/// Whether the name is, or was, asked in `session`.
	pub(super) fn asked_in(&self, session: &acp::SessionId) -> bool {
		let asking = self.asking.as_ref().and_then(|a| a.session.as_ref());
		asking == Some(session) || self.spent.contains(session)
	}

	/// Counts for `open` from here on: another session starts over.
	fn follow(&mut self, open: &acp::SessionId) {
		if self.of.as_ref() != Some(open) {
			self.of = Some(open.clone());
			self.since = 0;
			self.asked = false;
		}
	}

	/// `session` was asked in and is done with.
	fn spend(&mut self, session: acp::SessionId) {
		if self.spent.len() == SPENT {
			self.spent.pop_front();
		}
		self.spent.push_back(session);
	}
}

/// What a model said about the name.
#[derive(Debug, PartialEq, Eq)]
enum Said {
	/// The name still fits.
	Keep,
	/// A name.
	Name(String),
	/// Nothing to take for one.
	Nothing,
}

/// Reads a model's `reply`: its first line, without the quotes, marks and
/// labels models put around a title.
fn said(reply: &str) -> Said {
	let Some(line) = reply.lines().map(str::trim).find(|line| !line.is_empty()) else {
		return Said::Nothing;
	};
	let marks = |c: char| {
		c.is_whitespace()
			|| matches!(c, '"' | '\'' | '`' | '*' | '#' | '“' | '”' | '‘' | '’' | '「' | '」')
	};
	let ends = |c: char| marks(c) || matches!(c, '.' | '。');
	let mut name = line.trim_start_matches(marks).trim_end_matches(ends);
	for label in ["Title:", "title:", "标题：", "标题:"] {
		name = name
			.strip_prefix(label)
			.unwrap_or(name)
			.trim_start_matches(marks);
	}
	if name.eq_ignore_ascii_case(KEEP) {
		return Said::Keep;
	}
	if name.is_empty() || name.chars().count() > NAME_MAX || name.chars().any(char::is_control) {
		return Said::Nothing;
	}
	Said::Name(name.to_owned())
}

/// The question about a conversation in which the user asked for `prompts`
/// (oldest first), named `current` so far; `None` when nothing was asked
/// for yet.
fn question<'a>(
	prompts: impl DoubleEndedIterator<Item = &'a str>,
	current: Option<&str>,
) -> Option<String> {
	let quote = |text: &str| {
		let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
		match line.char_indices().nth(QUOTED) {
			Some((cut, _)) => format!("- {}…\n", &line[..cut]),
			None => format!("- {line}\n"),
		}
	};
	let all: Vec<&str> = prompts.collect();
	let (first, rest) = all.split_first()?;
	let mut text = format!("{}{ASK}", crate::model::OURS);
	if let Some(current) = current {
		let _ = write!(
			text,
			"\nIts title is now: {current}\nIf that still says what the conversation is about, reply \
			 with exactly: {KEEP}"
		);
	}
	text.push_str("\n\nWhat the user asked for, oldest first:\n");
	text.push_str(&quote(first));
	let skipped = rest.len().saturating_sub(LATEST);
	if skipped > 0 {
		let _ = writeln!(text, "- (… {skipped} more …)");
	}
	for prompt in &rest[skipped..] {
		text.push_str(&quote(prompt));
	}
	Some(text)
}

/// The model a name is asked of.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Small {
	/// The one the session opened with.
	Opened,
	/// This value of the model option.
	Config(acp::SessionConfigId, acp::SessionConfigValueId),
	/// This one of the legacy `models`.
	Legacy(String),
	/// None: every one the agent offers costs too much to ask.
	TooDear,
}

/// What asking a model about a name costs at list price, in US dollars, as
/// far as `info` tells.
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
/// session opened with.
pub(super) fn small_model(
	catalog: &Catalog,
	agent: &str,
	config: &[acp::SessionConfigOption],
	models: Option<&legacy::Models>,
	using: Option<&str>,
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
		(None, Some(_)) => Small::TooDear,
		(None, None) => Small::Opened,
	}
}

impl App {
	/// A prompt of the user's went to the agent.
	pub(super) fn title_prompted(&mut self) {
		if let Some(open) = &self.session.id {
			self.titles.follow(open);
			self.titles.since += 1;
		}
	}

	/// A turn was answered: the session's name is asked about when it has
	/// none of its own yet, or when enough was asked for since.
	pub(super) fn title_due(&mut self) {
		if !self.launch.titles || self.titles.asking.is_some() {
			return;
		}
		let Some(open) = self.session.id.clone() else {
			return;
		};
		self.titles.follow(&open);
		let unnamed = self.transcript.makeshift_title() && !self.titles.asked;
		if !unnamed && self.titles.since < EVERY {
			return;
		}
		if self.named_by_user(&open) {
			self.titles.since = 0;
			self.titles.asked = true;
			return;
		}
		self.ask_title(false);
	}

	/// Asks the agent about the open session's name; `told`: the user asked
	/// and hears how it went. Whether it was asked.
	pub(super) fn ask_title(&mut self, told: bool) -> bool {
		let ready = self.agent.client.is_some() && self.titles.asking.is_none();
		let Some(of) = self.session.id.clone().filter(|_| ready) else {
			return false;
		};
		let named = !self.transcript.makeshift_title();
		let current = self.transcript.session.title.clone().filter(|_| named);
		let Some(question) = question(self.transcript.prompts(), current.as_deref()) else {
			return false;
		};
		self.titles.follow(&of);
		self.titles.since = 0;
		self.titles.asked = true;
		// Read by the time the session opens, where it is on the disk.
		self.catalog();
		let own = self
			.agent
			.caps()
			.and_then(|caps| caps.session_capabilities.system_prompt.as_ref())
			.and_then(|prompt| prompt.mode.as_ref())
			.is_some_and(|mode| mode.override_.is_some());
		let own = own.then(|| {
			acp::SystemPrompt::new(vec![SYSTEM.into()]).mode(acp::SystemPromptMode::Override)
		});
		let request = acp::NewSessionRequest::new(self.launch.cwd.clone())
			.system_prompt(own)
			.meta(self.session_meta());
		self.titles.asking = Some(Asking {
			of,
			current,
			question,
			session: None,
			steps: VecDeque::new(),
			answer: String::new(),
			told,
		});
		self.request(acp::AGENT_METHOD_NAMES.session_new, &request, Pending::TitleNew);
		true
	}

	/// The session to ask in opened as `result` says: it is set to the
	/// agent's cheapest model and to change nothing, then asked.
	pub(super) fn title_opened(&mut self, result: Value) {
		let models = legacy::Models::from_response(&result);
		let opened = match serde_json::from_value::<acp::NewSessionResponse>(result) {
			Ok(opened) => opened,
			Err(err) => return self.title_failed(&err.to_string()),
		};
		let session = opened.session_id;
		self.keep_out(&session);
		// The question was given up while the session opened.
		if self.titles.asking.is_none() {
			self.titles.spend(session.clone());
			return self.title_over(session);
		}
		let config = opened.config_options.unwrap_or_default();
		let catalog = self.catalog();
		let using = self.models().map(|(current, _)| current.to_owned());
		let agent = &self.launch.agent.id;
		let small = small_model(&catalog, agent, &config, models.as_ref(), using.as_deref());
		let mut steps = VecDeque::new();
		match small {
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
				self.titles.spend(session.clone());
				self.title_over(session);
				let why = stencil_i18n::tr!("app_titles.too_dear", agent = self.name());
				return self.title_failed(&why);
			},
		}
		if let Some((method, params)) = read_only(&session, opened.modes.as_ref(), &config) {
			steps.push_back(Step { method, params, needed: false });
		}
		if let Some(asking) = &mut self.titles.asking {
			asking.session = Some(session);
			asking.steps = steps;
		}
		self.title_step();
	}

	/// Sets the session asked in to what is next, then asks.
	pub(super) fn title_step(&mut self) {
		let Some(asking) = &mut self.titles.asking else {
			return;
		};
		let Some(session) = asking.session.clone() else {
			return;
		};
		if let Some(step) = asking.steps.pop_front() {
			let what = Pending::TitleStep { needed: step.needed };
			return self.send(Request { what, method: step.method, params: step.params });
		}
		let question = acp::ContentBlock::from(asking.question.clone());
		let request = acp::PromptRequest::new(session, vec![question]);
		self.request(acp::AGENT_METHOD_NAMES.session_prompt, &request, Pending::TitlePrompt);
	}

	/// Takes the updates of the sessions the name is asked in: what the one
	/// asked says is its answer, the rest goes nowhere.
	pub(super) fn title_update(&mut self, note: &acp::SessionNotification) -> bool {
		if !self.titles.asked_in(&note.session_id) {
			return false;
		}
		if let Some(asking) = &mut self.titles.asking
			&& asking.session.as_ref() == Some(&note.session_id)
			&& let acp::SessionUpdate::AgentMessageChunk(chunk) = &note.update
			&& let acp::ContentBlock::Text(text) = &chunk.content
		{
			asking.answer.push_str(&text.text);
		}
		true
	}

	/// The agent answered the question: the session takes the name it gave,
	/// unless it is no longer the open one or got a name meanwhile.
	pub(super) fn title_answered(&mut self) {
		let Some(asking) = self.titles.asking.take() else {
			return;
		};
		if let Some(session) = asking.session {
			self.titles.spend(session.clone());
			self.title_over(session);
		}
		// Another session is open by now, or the user named this one since.
		let named = !asking.told && self.named_by_user(&asking.of);
		if self.session.id.as_ref() != Some(&asking.of) || named {
			return;
		}
		// The agent's own name came while the first one was asked for.
		let named = asking.current.is_none() && !self.transcript.makeshift_title();
		match said(&asking.answer) {
			Said::Name(name) if !named || asking.told => {
				if asking.told {
					self.hint(stencil_i18n::tr!("app_titles.named", name = name.as_str()));
				}
				self.name_session(&asking.of, name);
			},
			Said::Name(_) => {},
			Said::Keep => {
				if asking.told {
					self.hint(stencil_i18n::tr!("app_titles.still_fits"));
				}
			},
			Said::Nothing => {
				tracing::debug!(answer = %asking.answer, "no name in the agent's answer");
				if asking.told {
					let agent = self.name();
					self.hint(stencil_i18n::tr!("app_titles.no_name", agent = agent));
				}
			},
		}
	}

	/// The question went nowhere, for `why`: the session keeps its name.
	pub(super) fn title_failed(&mut self, why: &str) {
		let Some(asking) = self.titles.asking.take() else {
			return;
		};
		tracing::debug!(why, "the session's name wasn't asked about");
		if let Some(session) = asking.session {
			self.titles.spend(session.clone());
			self.title_over(session);
		}
		if asking.told {
			self.hint(stencil_i18n::tr!("app_titles.failed", error = why));
		}
	}

	/// A request about the name was refused with `err`; `needed`: the
	/// question depended on it.
	pub(super) fn title_refused(&mut self, needed: bool, err: &RpcError) {
		if needed {
			self.title_failed(&err.message);
		} else {
			self.title_step();
		}
	}

	/// `session` was asked in and is needed no more: it is deleted, or
	/// closed and kept out of the lists when the agent can't.
	fn title_over(&mut self, session: acp::SessionId) {
		if self.agent.can_delete() {
			let request = acp::DeleteSessionRequest::new(session.clone());
			let what = Pending::TitleDelete(session);
			self.request(acp::AGENT_METHOD_NAMES.session_delete, &request, what);
		} else {
			self.send_close(&session);
		}
	}

	/// The agent exited: the question went with it.
	pub(super) fn titles_gone(&mut self) {
		self.titles.asking = None;
	}

	/// Leaving: the session still asked in is deleted with the agent's last
	/// requests.
	pub(super) fn delete_title_session(&mut self) {
		let asking = self.titles.asking.take();
		if let Some(session) = asking.and_then(|asking| asking.session) {
			self.titles.spend(session.clone());
			self.title_over(session);
		}
	}

	/// Gives session `id` the name `title`, Tern's own: on the pane, and
	/// where the sessions list reads it.
	fn name_session(&mut self, id: &acp::SessionId, title: String) {
		self.transcript.session.title = Some(title.clone());
		self.index_session(Some(&title));
		match self.title_method() {
			Some(method) => {
				let request = acp::SetSessionTitleRequest::new(id.clone(), title);
				self.request(method, &request, Pending::TitleStore);
			},
			None => self.mark_quietly(id, Change::Title(title)),
		}
	}

	/// `/rename NAME` names the open session; `/rename` alone has the agent
	/// name it again, from what the conversation is about now.
	pub(super) fn rename_command(&mut self, name: &str) {
		let Some(open) = self.session.id.clone().filter(|_| !self.opening_session()) else {
			return self.hint(stencil_i18n::tr!("app_titles.no_session"));
		};
		if !name.is_empty() {
			return self.rename_session(open, name.to_owned());
		}
		if self.titles.asking.is_some() {
			return self.hint(stencil_i18n::tr!("app_titles.naming"));
		}
		self.mark_quietly(&open, Change::Chosen(false));
		if self.ask_title(true) {
			self.hint(stencil_i18n::tr!("app_titles.naming"));
		} else {
			self.hint(stencil_i18n::tr!("app_titles.nothing_to_name"));
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn a_reply_is_read_as_a_name_without_what_models_put_around_it() {
		assert_eq!(said("侧栏用量与设置开关"), Said::Name("侧栏用量与设置开关".to_owned()));
		assert_eq!(said("\n \"Fix the build.\"\nIt names…"), Said::Name("Fix the build".to_owned()));
		assert_eq!(said("**Title:** `Sidebar usage`"), Said::Name("Sidebar usage".to_owned()));
		assert_eq!(said("标题：「留数定理」。"), Said::Name("留数定理".to_owned()));
		assert_eq!(said(" keep.\n"), Said::Keep);
		assert_eq!(said("KEEP"), Said::Keep);
		assert_eq!(said("  \n"), Said::Nothing);
		assert_eq!(said(&"word ".repeat(20)), Said::Nothing, "a sentence is no name");
	}

	#[test]
	fn the_question_quotes_the_first_request_and_the_latest_cut_to_a_line_each() {
		let long = format!("first\nline two {}", "x".repeat(400));
		let prompts: Vec<String> = std::iter::once(long)
			.chain((2..=9).map(|n| format!("request {n}")))
			.collect();
		let asked = question(prompts.iter().map(String::as_str), Some("Old name")).expect("asked");
		assert!(asked.starts_with(crate::model::OURS), "hidden where an agent replays it");
		assert!(asked.contains("Its title is now: Old name\n") && asked.contains("exactly: KEEP"));
		let quoted: Vec<&str> = asked
			.lines()
			.filter(|line| line.starts_with("- "))
			.collect();
		assert_eq!(quoted.len(), 8, "the first, what was left out, the latest six: {quoted:?}");
		assert!(quoted[0].starts_with("- first line two xxx") && quoted[0].ends_with('…'));
		assert_eq!(quoted[0].chars().count(), 2 + QUOTED + 1);
		assert_eq!(quoted[1], "- (… 2 more …)");
		assert_eq!((quoted[2], quoted[7]), ("- request 4", "- request 9"));
		let first = question(["only this"].into_iter(), None).expect("asked");
		assert!(!first.contains("KEEP") && first.ends_with("- only this\n"));
		assert_eq!(question(std::iter::empty(), None), None);
	}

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
	fn a_name_is_asked_of_the_small_model_of_the_provider_in_use() {
		let none = Catalog::default();
		let pick = |current: &str, ids: &[&str], using: Option<&str>| {
			small_model(&none, "custom", &models(current, ids), None, using)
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
		let priced = |offers: &[(&str, Option<&str>)]| {
			let options: Vec<Value> = offers
				.iter()
				.map(|(id, usage)| json!({"value": id, "name": id, "_meta": {"copilotUsage": usage}}))
				.collect();
			let option = json!({
				"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": offers[0].0, "options": options,
			});
			let config = vec![serde_json::from_value(option).expect("a model option")];
			small_model(&none, "custom", &config, None, None)
		};
		let free = [("big", Some("1x")), ("third-mini", Some("0.33x")), ("free", Some("0x"))];
		assert_eq!(priced(&free), config("free"));
		assert_eq!(priced(&[("big", Some("1x")), ("bigger", Some("3x"))]), Small::TooDear);
		assert_eq!(priced(&[("big", Some("1x")), ("x-haiku", None)]), config("x-haiku"));
		// The legacy list is read the same way.
		let legacy = legacy::Models::from_response(&json!({"models": {
			"currentModelId": "big",
			"availableModels": [{"modelId": "big", "name": "Big"}, {"modelId": "s", "name": "Small 2"}],
		}}));
		assert_eq!(
			small_model(&none, "custom", &[], legacy.as_ref(), None),
			Small::Legacy("s".to_owned())
		);
		assert_eq!(small_model(&none, "custom", &[], None, None), Small::Opened);
	}
}
