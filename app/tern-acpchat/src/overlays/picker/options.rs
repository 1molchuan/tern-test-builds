//! The pickers of a config option's values, the session modes, every config
//! option (`/config`) and the agents to switch to.

use serde_json::{Value, json};
use stencil_acp::acp;

use super::{CONFIG, Pick, Picker, Row};
use crate::{
	Launch, Target,
	config::{Kind, Toggle, current_name},
};

/// The displayed state of a boolean setting.
pub(super) fn toggle(on: bool) -> String {
	if on {
		stencil_i18n::tr!("overlays_picker.on").into_owned()
	} else {
		stencil_i18n::tr!("overlays_picker.off").into_owned()
	}
}

impl Picker {
	/// Lists `select`'s values (under their groups), each picked as `pick`
	/// says, the current one marked.
	pub(super) fn listing(
		mut self,
		select: &acp::SessionConfigSelect,
		pick: impl Fn(&acp::SessionConfigSelectOption) -> Pick,
	) -> Self {
		let mut push = |o: &acp::SessionConfigSelectOption, group: Option<&str>| {
			let mut row =
				Row::new(&*o.value.0, o.name.as_str(), pick(o)).detail(o.description.clone());
			row.group = group.map(str::to_owned);
			row.meta.clone_from(&o.meta);
			self.rows.push(row);
		};
		match &select.options {
			acp::SessionConfigSelectOptions::Ungrouped(list) => {
				for o in list {
					push(o, None);
				}
			},
			acp::SessionConfigSelectOptions::Grouped(groups) => {
				for g in groups {
					for o in &g.options {
						push(o, Some(&g.name));
					}
				}
			},
			_ => {},
		}
		self.mark_current(select.current_value.0.to_string());
		self
	}

	/// The values of select option `option`.
	pub fn values(option: &acp::SessionConfigOption) -> Option<Self> {
		let acp::SessionConfigKind::Select(select) = &option.kind else {
			return None;
		};
		let (key, icon, noun) = match option.category {
			Some(acp::SessionConfigOptionCategory::Mode) => {
				("modes", "list", "overlays_picker.noun_modes")
			},
			_ => ("values", "settings", "overlays_picker.noun_values"),
		};
		let id = &option.id;
		let mut picker = Self::new(key, option.name.clone(), icon, noun);
		picker.size = "md";
		Some(picker.listing(select, |o| {
			Pick::Value(id.clone(), acp::SessionConfigOptionValue::value_id(o.value.clone()))
		}))
	}

	/// The thinking levels of `option` and, under them, those of `toggles`
	/// that go with any level (Claude Code's Ultracode).
	pub fn levels(option: &acp::SessionConfigOption, toggles: &[Toggle]) -> Option<Self> {
		let mut picker = Self::values(option)?;
		let modes = toggles.iter().filter(|t| t.kind == Kind::Mode && !t.plain);
		for switch in modes {
			let pick = if switch.one_of && switch.on {
				Pick::Nothing
			} else {
				Pick::Value(switch.option.clone(), switch.press.clone())
			};
			let mut row =
				Row::new(switch.id(), switch.name.as_str(), pick).detail(switch.about.clone());
			row.group = Some(stencil_i18n::tr!("overlays_picker.with_any_level").into_owned());
			row.facts
				.insert("value".into(), Value::String(toggle(switch.on)));
			picker.rows.push(row);
			picker.columns = vec![json!({"format": "dim", "id": "value"})];
		}
		Some(picker)
	}

	/// The session modes.
	pub fn modes(modes: &acp::SessionModeState) -> Self {
		let mut picker = Self::new(
			"modes",
			stencil_i18n::tr!("overlays_picker.title_modes").into_owned(),
			"list",
			"overlays_picker.noun_modes",
		);
		picker.size = "md";
		picker.rows = modes
			.available_modes
			.iter()
			.map(|m| {
				Row::new(&*m.id.0, m.name.as_str(), Pick::Mode(m.id.clone()))
					.detail(m.description.clone())
			})
			.collect();
		picker.mark_current(modes.current_mode_id.0.to_string());
		picker
	}

	/// Appends Tern's synthetic Bypass mode row (Antigravity's Auto mode with
	/// client-side auto-approval), marking it current when `active`.
	pub fn with_bypass(mut self, detail: String, active: bool) -> Self {
		self.rows.push(
			Row::new(crate::app::BYPASS_MODE, crate::app::BYPASS_LABEL, Pick::Bypass)
				.detail(Some(detail)),
		);
		if active {
			self.mark_current(crate::app::BYPASS_MODE.to_owned());
		}
		self
	}

	/// Every config option: a boolean flips, a select opens its values.
	pub fn config(options: &[acp::SessionConfigOption], bypass: bool) -> Self {
		let mut picker = Self::new(
			CONFIG,
			stencil_i18n::tr!("overlays_picker.title_config").into_owned(),
			"settings",
			"overlays_picker.noun_config",
		);
		picker.size = "md";
		picker.verb = "overlays_picker.verb_change";
		picker.columns = vec![json!({"format": "dim", "id": "value"})];
		picker.rows = options
			.iter()
			.map(|o| {
				let (value, pick) = match &o.kind {
					acp::SessionConfigKind::Select(s) => {
						let pick = if o.category == Some(acp::SessionConfigOptionCategory::Model) {
							Pick::Models
						} else if o.category == Some(acp::SessionConfigOptionCategory::Mode) {
							Pick::Modes
						} else {
							Pick::Values(Box::new(o.clone()))
						};
						let label = if bypass && matches!(pick, Pick::Modes) {
							crate::app::BYPASS_LABEL
						} else {
							current_name(s).unwrap_or_default()
						};
						(label.to_owned(), pick)
					},
					acp::SessionConfigKind::Boolean(b) => {
						(toggle(b.current_value), Pick::Flip(o.id.clone(), b.current_value))
					},
					_ => (String::new(), Pick::Nothing),
				};
				let mut row = Row::new(&*o.id.0, o.name.as_str(), pick).detail(o.description.clone());
				row.facts.insert("value".into(), Value::String(value));
				row
			})
			.collect();
		picker.selected = picker.rows.first().map(|r| r.id.clone());
		picker
	}

	/// The `models` (ids and names) that can look at replies in precise mode,
	/// behind the agent's cheapest, which the chat finds itself; `picked` is
	/// the one that does now.
	pub fn judges(models: &[(String, String)], picked: Option<&str>) -> Self {
		const AUTO: &str = "\0auto";
		let mut picker = Self::new(
			"judges",
			stencil_i18n::tr!("overlays_picker.title_judges").into_owned(),
			"precise",
			"overlays_picker.noun_models",
		);
		picker.size = "md";
		let cheapest = stencil_i18n::tr!("overlays_picker.cheapest").into_owned();
		let auto = Row::new(AUTO, cheapest, Pick::Judge(None))
			.detail(Some(stencil_i18n::tr!("overlays_picker.cheapest_detail").into_owned()));
		let listed = models
			.iter()
			.map(|(id, name)| Row::new(id.as_str(), name.as_str(), Pick::Judge(Some(id.clone()))));
		picker.rows = std::iter::once(auto).chain(listed).collect();
		picker.mark_current(picked.unwrap_or(AUTO).to_owned());
		picker
	}

	/// The agents `launch` offers to switch to (omp first when found).
	pub fn agents(launch: &Launch) -> Self {
		let current = launch.agent.id.as_str();
		let mut picker = Self::new(
			"agents",
			stencil_i18n::tr!("overlays_picker.title_agents").into_owned(),
			"user",
			"overlays_picker.noun_agents",
		);
		let omp = launch.omp.then(|| {
			Row::new("omp", "omp", Pick::Agent(Target::Omp))
				.detail(Some(stencil_i18n::tr!("overlays_picker.oh_my_pi_s_own_chat").into_owned()))
		});
		let agents = launch.agents.iter().map(|a| {
			let pick = if a.id == current {
				Pick::Nothing
			} else {
				Pick::Agent(Target::Agent(a.id.clone()))
			};
			let mut row = Row::new(a.id.as_str(), a.name.as_str(), pick);
			row.title.clone_from(&a.version);
			row
		});
		picker.rows = omp.into_iter().chain(agents).collect();
		picker.mark_current(current.to_owned());
		picker
	}
}
