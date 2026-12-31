//! The model switcher, as omp's: a sheet rising from the composer, the
//! search leading the list, the models used last ahead of the others, and
//! the thought level on a slider at its foot (←/→). A level moved there is
//! set after the picked model, once the agent agreed to it
//! ([`Effect::SwitchModel`]); on the current model (Enter, or Esc) it is set
//! alone. The slider offers the highlighted model's own levels when they are
//! known.
//!
//! Beside the slider are the agent's switches that go with any model
//! ([`Toggle`]): its speeds, Claude Code's Ultracode. A press sets one at
//! once and leaves the sheet open, whatever model is highlighted. Tab comes
//! to them after the providers.
//!
//! What the models cost and can do ([`Picker::inform`]) shows in columns and
//! on a card beside the sheet, and each row leads with its maker's logo
//! ([`maker`]). A list of several makers' models has them on a rail beside
//! it, as omp's has its providers: a press, or Tab, shows one's alone.

use std::sync::Arc;

use serde_json::{Value, json};
use stencil_acp::{
	acp,
	ext::legacy,
	models::{Catalog, Listed, ModelInfo, Price},
};
use tern_icons::Icon;
use tern_sdk::{Node, ui};

use super::{Kind, MODELS, Pick, Picker, Row, fact};
use crate::{
	config::{PERSISTENT, Toggle, choices, select_of, toggles},
	msg::Msg,
	overlay::{Effect, ModelChoice, Step},
	view::grouped,
};

/// The thinking levels agents name, low to high.
const LADDER: [&str; 10] =
	["off", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "persistent"];

/// What is known about the agent's models.
#[derive(Clone, Debug, Default)]
pub struct Known {
	/// The agent's id.
	pub agent:   String,
	/// The public directory; empty until it is read.
	pub catalog: Arc<Catalog>,
	/// The account pays by the token, so list prices apply to it.
	pub billed:  bool,
}

/// A thinking level: its value and its name.
type Level = (String, String);

/// The model switcher's state.
#[derive(Default)]
pub(super) struct Models {
	/// The thought level option, when the session has one.
	option:           Option<acp::SessionConfigId>,
	/// Its name.
	label:            String,
	/// Its values, low to high as the agent lists them.
	levels:           Vec<Level>,
	/// The session's.
	current:          Option<String>,
	/// Where the user moved the slider.
	moved:            Option<String>,
	/// What is known of each model, by row id.
	about:            Vec<(String, About)>,
	/// Levels by model value from the agent's legacy `models` list
	/// (Antigravity), low to high; an empty list for a model without levels.
	per_model:        Vec<(String, Vec<Level>)>,
	/// The provider whose models show alone, when the list has several's.
	pub(super) scope: Option<String>,
	/// The agent's switches beside the slider.
	toggles:          Vec<Toggle>,
	/// The one of them (its id) that holds the keys.
	pub(super) held:  Option<String>,
}

/// What is known of a model.
struct About {
	info:   ModelInfo,
	/// Its levels, when they are known: none for one that doesn't reason.
	levels: Option<Vec<Level>>,
	/// What it costs here, when that is known.
	price:  Option<Price>,
}

impl Models {
	/// The switcher's state with `effort`'s values on its slider.
	fn new(effort: Option<&acp::SessionConfigOption>) -> Self {
		let mut models = Self::default();
		models.set_effort(effort);
		models
	}

	/// The session's options are `config` now.
	pub(super) fn refresh(&mut self, config: &[acp::SessionConfigOption]) {
		let effort = select_of(config, &acp::SessionConfigOptionCategory::ThoughtLevel);
		self.set_effort(effort.map(|(option, _)| option));
		self.set_toggles(toggles(config));
	}

	/// Puts `effort`'s values on the slider. A move of it is off once the
	/// session is at another level than it was made from.
	fn set_effort(&mut self, effort: Option<&acp::SessionConfigOption>) {
		let before = self.current.take();
		self.option = None;
		self.levels.clear();
		if let Some(option) = effort
			&& let acp::SessionConfigKind::Select(select) = &option.kind
		{
			let current = select.current_value.0.to_string();
			let levels = choices(select).into_iter();
			self.levels = levels
				.map(|v| (v.value.0.to_string(), v.name.clone()))
				.collect();
			let known = self.levels.iter().any(|(id, _)| *id == current);
			self.current = Some(current);
			if self.sliding(&self.levels).len() > 1 && known {
				self.option = Some(option.id.clone());
				self.label.clone_from(&option.name);
			} else {
				self.levels.clear();
				self.current = None;
			}
		}
		if self.current != before {
			self.moved = None;
		}
	}

	/// Those of `levels` the slider has: [`PERSISTENT`] only while the session
	/// is at it.
	fn sliding<'l>(&self, levels: &'l [Level]) -> Vec<&'l Level> {
		let on = self.current.as_deref() == Some(PERSISTENT);
		let slides = |level: &&Level| on || level.0 != PERSISTENT;
		levels.iter().filter(slides).collect()
	}

	/// The switches are `toggles` now; the one with the keys keeps them.
	pub(super) fn set_toggles(&mut self, toggles: Vec<Toggle>) {
		self.toggles = toggles;
		let held = self.held.take();
		self.held = held.filter(|id| self.toggles.iter().any(|toggle| toggle.id() == *id));
	}

	/// The ids of the switches.
	pub(super) fn toggle_ids(&self) -> Vec<String> {
		self.toggles.iter().map(Toggle::id).collect()
	}

	/// Presses switch `id`; the one of several that is on stays so.
	pub(super) fn press(&self, id: &str) -> Step {
		let toggle = self.toggles.iter().find(|toggle| toggle.id() == id);
		match toggle.filter(|toggle| !(toggle.one_of && toggle.on)) {
			Some(toggle) => Step::Run(Effect::SetConfig {
				id:    toggle.option.clone(),
				value: toggle.press.clone(),
			}),
			None => Step::Stay,
		}
	}

	/// The picker's `toggles` prop.
	pub(super) fn switches(&self) -> Vec<Value> {
		self
			.toggles
			.iter()
			.map(|toggle| {
				let mut item = json!({
					"id": toggle.id(),
					"label": toggle.name,
					"on": toggle.on,
				});
				if let Some(icon) = toggle.icon() {
					item["icon"] = json!(icon);
				}
				if toggle.one_of {
					item["set"] = json!(toggle.option);
				}
				item
			})
			.collect()
	}

	/// What the agent says of its switches, for the card of the model they are
	/// set on: a line each, the plain ones left out.
	fn notes(&self) -> Vec<Value> {
		self
			.toggles
			.iter()
			.filter(|toggle| !toggle.plain)
			.filter_map(|toggle| {
				let about = toggle
					.about
					.as_deref()
					.filter(|about| !about.trim().is_empty())?;
				Some(json!({"k": [{"t": toggle.name, "s": "muted"}], "v": about}))
			})
			.collect()
	}

	/// What is known of the model in `row`.
	fn known(&self, row: Option<&Row>) -> Option<&About> {
		let row = row?;
		self
			.about
			.iter()
			.find(|(id, _)| *id == row.id)
			.map(|(_, about)| about)
	}

	/// Adds the levels Antigravity's legacy `models` list tells each model
	/// has, by the model option `select`'s values: it lists a model once per
	/// level (`gemini-4-neon-xhigh`), and one without levels once.
	fn per_model(&mut self, select: &acp::SessionConfigSelect, legacy: &legacy::Models) {
		let values = choices(select);
		let rank = |id: &str| LADDER.iter().position(|step| *step == id);
		for listed in &legacy.available {
			if let Some(model) = values
				.iter()
				.find(|v| *v.value.0 == *listed.id || v.name.eq_ignore_ascii_case(&listed.name))
			{
				if !self.per_model.iter().any(|(id, _)| id == &*model.value.0) {
					self.per_model.push((model.value.0.to_string(), Vec::new()));
				}
				continue;
			}
			let Some((model, id)) = listed
				.id
				.rsplit_once('-')
				.filter(|(model, _)| values.iter().any(|v| *v.value.0 == **model))
			else {
				continue;
			};
			let known = self.levels.iter().find(|(value, _)| value == id);
			let name = match known {
				Some((_, name)) => name.clone(),
				None if rank(id).is_some() => listed
					.name
					.strip_suffix(')')
					.and_then(|name| name.rsplit_once(" ("))
					.map_or(id, |(_, name)| name)
					.to_owned(),
				None => continue,
			};
			let steps = match self.per_model.iter_mut().find(|(id, _)| id == model) {
				Some((_, steps)) => steps,
				None => {
					self.per_model.push((model.to_owned(), Vec::new()));
					&mut self.per_model.last_mut().expect("just pushed").1
				},
			};
			if !steps.iter().any(|(value, _)| value == id) {
				steps.push((id.to_owned(), name));
			}
		}
		// The session's own option is the word on its model.
		let current = select.current_value.0.to_string();
		self.per_model.retain(|(model, _)| *model != current);
		for (_, steps) in &mut self.per_model {
			steps.sort_by_key(|(id, _)| rank(id).unwrap_or(LADDER.len()));
		}
	}

	/// Whether `row` is one the legacy `models` list told of.
	fn listed(&self, row: Option<&Row>) -> bool {
		let Some(id) = row.map(|row| row.id.as_str()) else {
			return false;
		};
		self.per_model.iter().any(|(model, _)| model == id)
	}

	/// The levels of the model in `row`.
	fn steps(&self, row: Option<&Row>) -> Vec<&Level> {
		let known = self.known(row).and_then(|about| about.levels.as_deref());
		let listed = || {
			let id = row.map(|row| row.id.as_str());
			let mut models = self.per_model.iter();
			let (_, levels) = models.find(|(model, _)| Some(model.as_str()) == id)?;
			Some(levels.as_slice())
		};
		self.sliding(known.or_else(listed).unwrap_or(&self.levels))
	}

	/// The slider's step among `steps`: the level it was moved to, else the
	/// session's, else the closest one below.
	fn at(&self, steps: &[&Level]) -> usize {
		let wanted = self
			.moved
			.as_deref()
			.or(self.current.as_deref())
			.unwrap_or("high");
		let rank = |id: &str| LADDER.iter().position(|step| *step == id);
		steps
			.iter()
			.position(|(id, _)| id == wanted)
			.or_else(|| {
				let wanted = rank(wanted)?;
				steps
					.iter()
					.rposition(|(id, _)| rank(id).is_some_and(|rank| rank < wanted))
			})
			.unwrap_or(0)
	}

	/// The level to set for the model in `row`: where the slider stands, once
	/// it left the session's.
	pub(super) fn moved(&self, row: Option<&Row>) -> Option<acp::SessionConfigValueId> {
		self.moved.as_ref()?;
		let steps = self.steps(row);
		let (id, _) = steps.get(self.at(&steps))?;
		(self.current.as_ref() != Some(id)).then(|| acp::SessionConfigValueId::new(id.as_str()))
	}

	/// The slider released on step `id`.
	pub(super) fn set_level(&mut self, id: String) {
		let known = |levels: &[Level]| self.sliding(levels).iter().any(|(step, _)| *step == id);
		if known(&self.levels)
			|| self
				.about
				.iter()
				.filter_map(|(_, about)| about.levels.as_deref())
				.any(known)
			|| self.per_model.iter().any(|(_, levels)| known(levels))
		{
			self.moved = Some(id).filter(|id| self.current.as_deref() != Some(id.as_str()));
		}
	}

	/// The picker's `level` prop for the model in `row`; dimmed for a model
	/// without levels. `None` when no model has any.
	pub(super) fn level(&self, row: Option<&Row>) -> Option<Value> {
		let own = self.steps(row);
		let has = own.len() > 1;
		let steps = if has {
			own
		} else if self.listed(row) {
			return None;
		} else {
			self.sliding(&self.levels)
		};
		if steps.len() < 2 {
			return None;
		}
		let label = if self.label.is_empty() {
			stencil_i18n::tr!("overlays_picker.thinking").into_owned()
		} else {
			self.label.clone()
		};
		let mut level = json!({
			"label": label,
			"icon": "brain",
			"keys": ["left", "right"],
			"steps": steps
				.iter()
				.map(|(id, name)| json!({"id": id, "label": name}))
				.collect::<Vec<_>>(),
			"value": steps[self.at(&steps)].0,
		});
		if !has {
			level["disabled"] = json!(true);
		}
		Some(level)
	}

	/// The card beside the sheet: what is known of the model in `row`, and on
	/// the `current` one what the switches do.
	pub(super) fn about(&self, row: &Row, current: bool) -> Vec<Node<Msg>> {
		let notes = if current { self.notes() } else { Vec::new() };
		let mut nodes = self.facts(row, current);
		if notes.is_empty() {
			return nodes;
		}
		if nodes.is_empty() {
			nodes.push(name(row));
		}
		nodes.push(ui::kv().key("switches").prop("items", notes).into());
		nodes
	}

	/// What is known of the model in `row`, for its card.
	fn facts(&self, row: &Row, current: bool) -> Vec<Node<Msg>> {
		let Some(About { info, levels, price }) = self.known(Some(row)) else {
			return Vec::new();
		};
		let mut badges = Vec::new();
		if current {
			badges.push(
				ui::badge(stencil_i18n::tr!("overlays_picker.current"))
					.key("current")
					.tone("success"),
			);
		}
		if info.reasons == Some(true) {
			badges.push(ui::badge(stencil_i18n::tr!("overlays_picker.reasoning")).key("reasoning"));
		}
		if info.images == Some(true) {
			badges.push(ui::badge(stencil_i18n::tr!("overlays_picker.images")).key("images"));
		}
		let mut facts: Vec<Value> = Vec::new();
		let mut fact = |name, value: String| facts.push(fact(name, value));
		if let Some(context) = info.context {
			fact("overlays_picker.context", grouped(context));
		}
		if let Some(output) = info.output {
			fact("overlays_picker.max_output", grouped(output));
		}
		if let Some(price) = price {
			if free(price) {
				fact("overlays_picker.price", stencil_i18n::tr!("overlays_picker.free").into_owned());
			} else {
				fact("overlays_picker.input_price", dollars(price.input));
				fact("overlays_picker.output_price", dollars(price.output));
				if let Some(cached) = price.cached {
					fact("overlays_picker.cached_price", dollars(cached));
				}
			}
		}
		if let Some(multiplier) = info.multiplier {
			fact("overlays_picker.premium_requests", format!("{multiplier}×"));
		}
		if let Some(levels) = levels.as_ref().filter(|levels| !levels.is_empty()) {
			let names: Vec<&str> = levels.iter().map(|(_, name)| name.as_str()).collect();
			fact("overlays_picker.thinking", names.join(", "));
		}
		if facts.is_empty() && badges.iter().len() == usize::from(current) {
			return Vec::new();
		}
		let mut nodes = vec![name(row)];
		if !badges.is_empty() {
			nodes.push(
				ui::row()
					.key("badges")
					.gap("xs")
					.wrap(true)
					.children(badges)
					.into(),
			);
		}
		if !facts.is_empty() {
			nodes.push(ui::kv().key("facts").prop("items", facts).into());
		}
		nodes
	}
}

/// The heading of the card of the model in `row`.
fn name(row: &Row) -> Node<Msg> {
	ui::text(row.label.as_str())
		.key("name")
		.role("omp.picker.title")
		.into()
}

/// Whether `price` is none at all.
fn free(price: &Price) -> bool {
	price.input <= 0.0 && price.output <= 0.0
}

/// A price per million tokens: `$4`, `$0.25`, `$0.028`.
fn dollars(amount: f64) -> String {
	let text = format!("{amount:.3}");
	let text = text.trim_end_matches('0').trim_end_matches('.');
	match text.split_once('.') {
		// Cents come in twos.
		Some((_, cents)) if cents.len() == 1 => format!("${text}0"),
		_ => format!("${text}"),
	}
}

/// The provider whose logo leads `row`, a model of `agent`'s list, and whose
/// scope lists it, by the id the model directory and Tern's logos know it by.
///
/// `OpenCode` and Pi say it in the id (`anthropic/claude-…`). Elsewhere it is
/// the vendor the model's id, name or description tells ([`Icon::of_model`]):
/// Copilot and Antigravity run several vendors' models, and so does a Claude
/// Code pointed at another vendor's API. A model that tells none is its
/// agent's own: a built-in agent's vendor, and for the user's own agent the
/// agent itself, whose id may name a logo (`gemini`) and else gives the
/// letters. So every row of a list has a mark.
fn maker(agent: &str, row: &Row) -> Option<String> {
	if matches!(agent, "opencode" | "pi")
		&& let Some((provider, _)) = row.id.split_once('/')
	{
		return Some(provider.to_owned());
	}
	let told = [Some(row.id.as_str()), Some(row.label.as_str()), row.detail.as_deref()];
	let vendor = told.into_iter().flatten().find_map(Icon::of_model);
	if let Some(vendor) = vendor.and_then(|logo| logo.name().strip_prefix("provider-")) {
		return Some(vendor.to_owned());
	}
	let own = match agent {
		"" => return None,
		"claude" => "anthropic",
		"codex" => "openai",
		"vibe" => "mistral",
		"copilot" => "github-copilot",
		"agy" => "google-antigravity",
		agent => agent,
	};
	Some(own.to_owned())
}

/// `id` as a name when the agent gave none.
fn title_case(id: &str) -> String {
	let mut chars = id.chars();
	chars
		.next()
		.map_or_default(|first| first.to_uppercase().chain(chars).collect())
}

impl Picker {
	/// An empty model switcher, `effort`'s values on its slider.
	fn switcher(title: impl Into<String>, effort: Option<&acp::SessionConfigOption>) -> Self {
		let mut picker = Self::new(MODELS, title, "cpu", "overlays_picker.noun_models");
		picker.size = "md";
		picker.kind = Kind::Models(Box::new(Models::new(effort)));
		picker
	}

	/// The model switcher for Antigravity: [`Self::models`], every model's
	/// slider offering the levels its legacy `models` list tells.
	pub fn antigravity_models(
		option: &acp::SessionConfigOption,
		effort: Option<&acp::SessionConfigOption>,
		legacy: &legacy::Models,
	) -> Option<Self> {
		let acp::SessionConfigKind::Select(select) = &option.kind else {
			return None;
		};
		let mut picker = Self::models(option, effort)?;
		if let Kind::Models(models) = &mut picker.kind {
			models.per_model(select, legacy);
		}
		Some(picker)
	}

	/// The model switcher over model option `option`'s values, thought level
	/// option `effort`'s on its slider.
	pub fn models(
		option: &acp::SessionConfigOption,
		effort: Option<&acp::SessionConfigOption>,
	) -> Option<Self> {
		let acp::SessionConfigKind::Select(select) = &option.kind else {
			return None;
		};
		let id = &option.id;
		Some(Self::switcher(option.name.clone(), effort).listing(select, |o| {
			if o.value == select.current_value {
				Pick::Nothing
			} else {
				Pick::Model(ModelChoice::Config(id.clone(), o.value.clone()))
			}
		}))
	}

	/// The model switcher over the legacy `models` state (Gemini, Qwen,
	/// `OpenCode`, Grok's `modelState`), the current one marked; picking
	/// another sets it through `session/set_model`. Thought level option
	/// `effort`'s values sit on its slider.
	pub fn legacy_models(
		models: &legacy::Models,
		effort: Option<&acp::SessionConfigOption>,
	) -> Self {
		let mut picker =
			Self::switcher(stencil_i18n::tr!("overlays_picker.title_models").into_owned(), effort);
		picker.rows = models
			.available
			.iter()
			.map(|m| {
				let pick = if m.id == models.current {
					Pick::Nothing
				} else {
					Pick::Model(ModelChoice::Legacy(m.id.clone()))
				};
				Row::new(m.id.as_str(), m.name.as_str(), pick).detail(m.description.clone())
			})
			.collect();
		picker.mark_current(models.current.clone());
		picker
	}

	/// Puts the agent's switches `toggles` beside the slider.
	pub fn toggled(mut self, toggles: Vec<Toggle>) -> Self {
		if let Kind::Models(models) = &mut self.kind {
			models.set_toggles(toggles);
		}
		self
	}

	/// Leads the list with the models used last, `recent` (newest first), the
	/// current one ahead of them; with no other model among them the list
	/// stays as it is.
	pub fn recent(mut self, recent: &[String]) -> Self {
		let current = self.current.clone();
		let rank = |row: &Row| {
			if current.as_ref() == Some(&row.id) {
				return Some(0);
			}
			recent.iter().position(|id| *id == row.id).map(|at| at + 1)
		};
		if !self
			.rows
			.iter()
			.any(|row| rank(row).is_some_and(|at| at > 0))
		{
			return self;
		}
		for row in &mut self.rows {
			row.top = rank(row).is_some();
			if row.top {
				row.group = Some(stencil_i18n::tr!("overlays_picker.recent").into_owned());
			} else if row.group.is_none() {
				row.group = Some(stencil_i18n::tr!("overlays_picker.all_models").into_owned());
			}
		}
		self.rows.sort_by_key(|row| rank(row).unwrap_or(usize::MAX));
		self
	}

	/// Shows what is `known` about the models: columns for their context
	/// window and price, the rest on the card beside the sheet.
	pub fn informed(mut self, known: &Known) -> Self {
		self.inform(known);
		self
	}

	/// [`Self::informed`], once more is known.
	pub(super) fn inform(&mut self, known: &Known) {
		let Kind::Models(models) = &mut self.kind else {
			return;
		};
		// Names the levels as the agent does.
		let base = &models.levels;
		let level = |id: &str| {
			base
				.iter()
				.find(|(known, _)| known == id)
				.cloned()
				.unwrap_or_else(|| (id.to_owned(), title_case(id)))
		};
		// Only what the agent itself says.
		let silent = Catalog::default();
		let mut about = Vec::with_capacity(self.rows.len());
		for row in &mut self.rows {
			row.maker = maker(&known.agent, row);
			let listed = Listed {
				id:          &row.id,
				name:        Some(&row.label),
				description: row.detail.as_deref(),
				meta:        row.meta.as_ref(),
			};
			let Some(info) = known.catalog.get(&known.agent, listed) else {
				continue;
			};
			let said = silent.get(&known.agent, listed).unwrap_or_default();
			let levels = if !said.levels.is_empty() {
				Some(said.levels.iter().map(|id| level(id)).collect())
			} else if info.reasons == Some(false) {
				Some(Vec::new())
			} else {
				// The directory's are the API's: the agent may take fewer.
				let shared: Vec<Level> = base
					.iter()
					.filter(|(id, _)| info.levels.iter().any(|known| **known == **id))
					.cloned()
					.collect();
				(shared.len() > 1).then_some(shared)
			};
			let price = said.price.or_else(|| info.price.filter(|_| known.billed));
			if let Some(context) = info.context {
				row.facts.insert("ctx".into(), json!(context));
			}
			let cost = match (&price, info.multiplier) {
				(Some(price), _) if free(price) => {
					Some(stencil_i18n::tr!("overlays_picker.free").into_owned())
				},
				(Some(price), _) => Some(format!(
					"{}·{}",
					dollars(price.input),
					dollars(price.output).trim_start_matches('$')
				)),
				(None, Some(multiplier)) => Some(format!("{multiplier}×")),
				(None, None) => None,
			};
			if let Some(cost) = cost {
				row.facts.insert("price".into(), json!(cost));
			}
			about.push((row.id.clone(), About { info, levels, price }));
		}
		models.about = about;
		let has = |fact: &str| self.rows.iter().any(|row| row.facts.contains_key(fact));
		self.columns.clear();
		if has("ctx") {
			self.columns.push(json!({
				"id": "ctx",
				"head": stencil_i18n::tr!("overlays_picker.context_head"),
				"format": "num",
				"priority": 1,
			}));
		}
		if has("price") {
			let requests = models
				.about
				.iter()
				.any(|(_, about)| about.info.multiplier.is_some());
			let head = if requests {
				stencil_i18n::tr!("overlays_picker.requests_head")
			} else {
				"$/M".into()
			};
			self
				.columns
				.push(json!({"id": "price", "head": head, "format": "price", "priority": 2}));
		}
	}

	/// Moves the thinking slider `delta` steps, stopping at either end.
	pub(super) fn step_level(&mut self, delta: isize) {
		let selected = self.selected.clone();
		let Self { kind: Kind::Models(models), rows, .. } = self else {
			return;
		};
		let row = rows.iter().find(|row| Some(&row.id) == selected.as_ref());
		let steps = models.steps(row);
		let Some(last) = steps.len().checked_sub(1) else {
			return;
		};
		let to = models.at(&steps).saturating_add_signed(delta).min(last);
		let id = steps[to].0.clone();
		models.moved = Some(id).filter(|id| models.current.as_deref() != Some(id.as_str()));
	}

	/// Closes, setting the thought level the slider moved to: the current
	/// model's, so nothing waits for a switch.
	pub(super) fn keep_level(&self) -> Step {
		let Kind::Models(models) = &self.kind else {
			return Step::Close;
		};
		match (&models.option, models.moved(self.row(self.current.as_deref()))) {
			(Some(option), Some(level)) => Step::Finish(Effect::SetConfig {
				id:    option.clone(),
				value: acp::SessionConfigOptionValue::value_id(level),
			}),
			_ => Step::Close,
		}
	}
}
