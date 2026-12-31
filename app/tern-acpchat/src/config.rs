//! The session's config options (ACP `configOptions`): the select option of a
//! category (model, thought level, mode) and its values, and the switches
//! that go with the model ([`Toggle`]).

use stencil_acp::acp;

/// The values of a select option, groups flattened.
pub fn choices(select: &acp::SessionConfigSelect) -> Vec<&acp::SessionConfigSelectOption> {
	match &select.options {
		acp::SessionConfigSelectOptions::Ungrouped(list) => list.iter().collect(),
		acp::SessionConfigSelectOptions::Grouped(groups) => {
			groups.iter().flat_map(|g| &g.options).collect()
		},
		_ => Vec::new(),
	}
}

/// A select option's current value, with its name.
pub fn current(select: &acp::SessionConfigSelect) -> Option<&acp::SessionConfigSelectOption> {
	choices(select)
		.into_iter()
		.find(|o| o.value == select.current_value)
}

/// The name of a select option's current value.
pub fn current_name(select: &acp::SessionConfigSelect) -> Option<&str> {
	current(select).map(|o| o.name.as_str())
}

/// The model, thinking level and mode already have their own controls, and
/// the model sheet has the [`toggles`]. Make additional agent settings (e.g.
/// Planner, Worker and Preset) reachable from one button rather than crowding
/// out the model name.
pub fn has_extra(options: &[acp::SessionConfigOption]) -> bool {
	use acp::SessionConfigOptionCategory::{Mode, Model, ThoughtLevel};
	options.iter().any(|o| match &o.kind {
		_ if goes_with_model(o) => false,
		acp::SessionConfigKind::Select(_) => !matches!(o.category, Some(Model | ThoughtLevel | Mode)),
		acp::SessionConfigKind::Boolean(_) => true,
		_ => false,
	})
}

/// The most values of an option the model sheet draws side by side.
const VALUES: usize = 4;

/// A switch in the model sheet beside the thinking slider: a speed, or what
/// else the agent has that goes with any model and level (Claude Code's
/// Ultracode, Copilot's long context).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toggle {
	/// The option it sets.
	pub option: acp::SessionConfigId,
	/// The value it stands for; `None` for a boolean option.
	pub value:  Option<acp::SessionConfigValueId>,
	/// The agent's name for it: the value's, else the option's.
	pub name:   String,
	/// What the agent says of it.
	pub about:  Option<String>,
	/// Whether it is on.
	pub on:     bool,
	/// What a press sets the option to.
	pub press:  acp::SessionConfigOptionValue,
	/// One of an option's several values, of which one is on: a press on that
	/// one changes nothing.
	pub one_of: bool,
	/// The value the option has while nothing was asked of it.
	pub plain:  bool,
	/// What it is of.
	pub kind:   Kind,
}

/// What a [`Toggle`] is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// How fast the model answers.
	Speed,
	/// How hard it thinks: [`PERSISTENT`].
	Level,
	/// Something else, which goes with any level.
	Mode,
}

impl Toggle {
	/// Its id among the [`toggles`].
	pub fn id(&self) -> String {
		match &self.value {
			Some(value) => format!("{}={value}", self.option),
			None => self.option.to_string(),
		}
	}

	/// Whether the agent calls it `word`: by the value's or option's id, or
	/// its name.
	pub fn is(&self, word: &str) -> bool {
		let id = match &self.value {
			Some(value) => &*value.0,
			None => &*self.option.0,
		};
		id.eq_ignore_ascii_case(word) || self.name.eq_ignore_ascii_case(word)
	}

	/// The icon it goes by; the plain value has none.
	pub fn icon(&self) -> Option<&'static str> {
		if self.plain {
			None
		} else if self.is("ultrafast") {
			Some("rocket")
		} else if self.kind == Kind::Speed {
			Some("bolt")
		} else if self.is("ultracode") {
			Some("workflow")
		} else {
			None
		}
	}

	/// What turns it `on` or off, for its option as `toggles` has it; `None`
	/// when it is so already. Turning one of several off is turning the plain
	/// one on.
	pub fn turn(&self, on: bool, toggles: &[Self]) -> Option<acp::SessionConfigOptionValue> {
		if on == self.on {
			return None;
		}
		if on || !self.one_of {
			return Some(self.press.clone());
		}
		let plain = toggles
			.iter()
			.find(|t| t.option == self.option && t.plain)?;
		Some(plain.press.clone())
	}

	/// The slash command it goes by: `ultracode`, `long-context`.
	pub fn command(&self) -> String {
		let id = match &self.value {
			Some(value) => &*value.0,
			None => &*self.option.0,
		};
		id.to_ascii_lowercase().replace(['_', ' '], "-")
	}
}

/// Whether value `id` leaves an option as it is without it.
fn plain(id: &str) -> bool {
	["off", "none", "default", "standard", "normal", "disabled", "false"]
		.iter()
		.any(|word| id.eq_ignore_ascii_case(word))
}

/// Whether the model sheet has option `o` as [`toggles`]: a speed or another
/// parameter of the model, with few enough values to see at once.
fn goes_with_model(o: &acp::SessionConfigOption) -> bool {
	use acp::SessionConfigOptionCategory::{ModelConfig, Speed};
	matches!(o.category, Some(ModelConfig | Speed))
		&& match &o.kind {
			acp::SessionConfigKind::Select(select) => (2..=VALUES).contains(&choices(select).len()),
			acp::SessionConfigKind::Boolean(_) => true,
			_ => false,
		}
}

/// Codex's level that keeps it working until it is told to stop: no more
/// thinking than the one below it, so neither a drag to the slider's end nor
/// a step through the levels may come to it.
pub const PERSISTENT: &str = "persistent";

/// The switch for [`PERSISTENT`] among `option`'s levels. Off is the level it
/// goes back to: `high`, else the last but it.
fn persistent(option: &acp::SessionConfigOption) -> Option<Toggle> {
	let acp::SessionConfigKind::Select(select) = &option.kind else {
		return None;
	};
	let values = choices(select);
	let (level, others): (Vec<_>, Vec<_>) =
		values.into_iter().partition(|v| &*v.value.0 == PERSISTENT);
	let (level, last) = (level.first()?, others.last()?);
	let on = level.value == select.current_value;
	let back = others
		.iter()
		.find(|v| &*v.value.0 == "high")
		.unwrap_or(last);
	Some(Toggle {
		option: option.id.clone(),
		value: Some(level.value.clone()),
		name: level.name.clone(),
		about: level.description.clone(),
		on,
		press: acp::SessionConfigOptionValue::value_id(if on {
			back.value.clone()
		} else {
			level.value.clone()
		}),
		one_of: false,
		plain: false,
		kind: Kind::Level,
	})
}

/// Whether value `id` says no more than that its option is on.
fn yes(id: &str) -> bool {
	["on", "true", "yes", "enabled"]
		.iter()
		.any(|word| id.eq_ignore_ascii_case(word))
}

/// The switches of the model sheet, in the agent's order: a boolean option,
/// or one of two values of which one is no more than off, is a single one;
/// the values of any other are one each. Codex's [`PERSISTENT`] is one too.
pub fn toggles(config: &[acp::SessionConfigOption]) -> Vec<Toggle> {
	let mut toggles = Vec::new();
	for option in config {
		if option.category == Some(acp::SessionConfigOptionCategory::ThoughtLevel) {
			toggles.extend(persistent(option));
			continue;
		}
		if !goes_with_model(option) {
			continue;
		}
		let kind = match option.category {
			Some(acp::SessionConfigOptionCategory::Speed) => Kind::Speed,
			_ => Kind::Mode,
		};
		let id = &option.id;
		match &option.kind {
			acp::SessionConfigKind::Boolean(boolean) => toggles.push(Toggle {
				option: id.clone(),
				value: None,
				name: option.name.clone(),
				about: option.description.clone(),
				on: boolean.current_value,
				press: acp::SessionConfigOptionValue::boolean(!boolean.current_value),
				one_of: false,
				plain: false,
				kind,
			}),
			acp::SessionConfigKind::Select(select) => {
				let values = choices(select);
				let toggle = |value: &acp::SessionConfigSelectOption| Toggle {
					option: id.clone(),
					value: Some(value.value.clone()),
					name: value.name.clone(),
					about: value.description.clone(),
					on: value.value == select.current_value,
					press: acp::SessionConfigOptionValue::value_id(value.value.clone()),
					one_of: true,
					plain: plain(&value.value.0),
					kind,
				};
				let off = values.iter().find(|value| plain(&value.value.0));
				let on = values.iter().find(|value| !plain(&value.value.0));
				if let (2, Some(off), Some(on)) = (values.len(), off, on) {
					let mut one = toggle(on);
					one.one_of = false;
					if one.on {
						one.press = acp::SessionConfigOptionValue::value_id(off.value.clone());
					}
					if yes(&on.value.0) {
						one.value = None;
						one.name.clone_from(&option.name);
						one.about.clone_from(&option.description);
					}
					toggles.push(one);
				} else {
					toggles.extend(values.into_iter().map(toggle));
				}
			},
			_ => {},
		}
	}
	toggles
}

/// The select config option of `category`.
pub fn select_of<'a>(
	config: &'a [acp::SessionConfigOption],
	category: &acp::SessionConfigOptionCategory,
) -> Option<(&'a acp::SessionConfigOption, &'a acp::SessionConfigSelect)> {
	config.iter().find_map(|o| match &o.kind {
		acp::SessionConfigKind::Select(s) if o.category.as_ref() == Some(category) => Some((o, s)),
		_ => None,
	})
}

/// `value` of `option` as a session keeps it ([`named`] takes it back), for
/// its speed and what else [`goes_with_model`]; `None` for any other option.
pub fn kept(
	option: &acp::SessionConfigOption,
	value: &acp::SessionConfigOptionValue,
) -> Option<String> {
	match value {
		_ if !goes_with_model(option) => None,
		acp::SessionConfigOptionValue::ValueId { value } => Some(value.to_string()),
		acp::SessionConfigOptionValue::Boolean { value } => Some(value.to_string()),
		_ => None,
	}
}

/// What `option` stands at.
pub fn value(option: &acp::SessionConfigOption) -> Option<acp::SessionConfigOptionValue> {
	match &option.kind {
		acp::SessionConfigKind::Select(select) => {
			Some(acp::SessionConfigOptionValue::value_id(select.current_value.clone()))
		},
		acp::SessionConfigKind::Boolean(boolean) => {
			Some(acp::SessionConfigOptionValue::boolean(boolean.current_value))
		},
		_ => None,
	}
}

/// Shows option `id` at `value` in `config`.
pub fn show(
	config: &mut [acp::SessionConfigOption],
	id: &acp::SessionConfigId,
	value: &acp::SessionConfigOptionValue,
) {
	for option in config.iter_mut().filter(|option| option.id == *id) {
		match (&mut option.kind, value) {
			(
				acp::SessionConfigKind::Select(select),
				acp::SessionConfigOptionValue::ValueId { value },
			) => select.current_value = value.clone(),
			(
				acp::SessionConfigKind::Boolean(boolean),
				acp::SessionConfigOptionValue::Boolean { value },
			) => boolean.current_value = *value,
			_ => {},
		}
	}
}

/// Option `id` and its value `word` names: a select's by id, else by name,
/// and `true` or `false` for a boolean one; whether it stands there already.
pub fn named(
	config: &[acp::SessionConfigOption],
	id: &str,
	word: &str,
) -> Option<(acp::SessionConfigId, acp::SessionConfigOptionValue, bool)> {
	let option = config.iter().find(|o| o.id.0.eq_ignore_ascii_case(id))?;
	let (value, current) = match &option.kind {
		acp::SessionConfigKind::Select(select) => {
			let all = choices(select);
			let hit = all.iter().find(|o| &*o.value.0 == word).or_else(|| {
				all.iter()
					.find(|o| o.value.0.eq_ignore_ascii_case(word) || o.name.eq_ignore_ascii_case(word))
			})?;
			let value = acp::SessionConfigOptionValue::value_id(hit.value.clone());
			(value, hit.value == select.current_value)
		},
		acp::SessionConfigKind::Boolean(boolean) => {
			let on = word.parse().ok()?;
			(acp::SessionConfigOptionValue::boolean(on), on == boolean.current_value)
		},
		_ => return None,
	};
	Some((option.id.clone(), value, current))
}

/// omp's name for thinking level `choice`, which Tern's ring and phone menu
/// draw; `None` for one of the agent's own.
pub fn level(choice: &acp::SessionConfigSelectOption) -> Option<&'static str> {
	[&*choice.value.0, &choice.name]
		.into_iter()
		.find_map(|name| {
			Some(
				match name
					.to_ascii_lowercase()
					.replace(['-', '_', ' '], "")
					.as_str()
				{
					"auto" | "default" => "auto",
					"off" | "none" | "disabled" => "off",
					"minimal" | "min" => "minimal",
					"low" => "low",
					"medium" | "med" => "medium",
					"high" => "high",
					"xhigh" | "extrahigh" => "xhigh",
					"max" | "maximum" => "max",
					"ultra" => "ultra",
					"persistent" => "persistent",
					_ => return None,
				},
			)
		})
}

/// omp's names for every value of thinking option `select`; `None` when one
/// has none, so that a menu of these would leave it out.
pub fn levels(select: &acp::SessionConfigSelect) -> Option<Vec<&'static str>> {
	choices(select).into_iter().map(level).collect()
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn only_settings_without_their_own_control_need_the_settings_button() {
		let options = |extra: serde_json::Value| -> Vec<acp::SessionConfigOption> {
			let mut list = json!([
				{"id": "model", "name": "Model", "category": "model", "type": "select",
					"currentValue": "a", "options": [{"value": "a", "name": "A"}]},
				{"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
					"currentValue": "a", "options": [{"value": "a", "name": "A"}]},
			]);
			if !extra.is_null() {
				list.as_array_mut().expect("a list").push(extra);
			}
			serde_json::from_value(list).expect("options")
		};
		assert!(!has_extra(&options(serde_json::Value::Null)));
		assert!(has_extra(&options(
			json!({"id": "orchestrator_planner", "name": "Orchestrator Planner",
			"type": "select", "currentValue": "a", "options": [{"value": "a", "name": "A"}]})
		)));
		// The model sheet has it.
		let fast = json!({"id": "fast", "name": "Fast mode", "category": "speed",
			"type": "boolean", "currentValue": false});
		assert!(!has_extra(&options(fast)));
	}

	/// The switches of `config`: id, on and icon each.
	fn switches(config: serde_json::Value) -> Vec<(String, bool, Option<&'static str>)> {
		let config: Vec<acp::SessionConfigOption> = serde_json::from_value(config).expect("options");
		let toggles = toggles(&config);
		toggles.iter().map(|t| (t.id(), t.on, t.icon())).collect()
	}

	#[test]
	fn speeds_and_model_parameters_are_switches_of_the_model_sheet() {
		// As Claude Code sends them.
		let claude = json!([
			{"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
				"currentValue": "high", "options": [{"value": "high", "name": "High"}]},
			{"id": "fast", "name": "Fast mode", "category": "speed", "type": "boolean",
				"currentValue": true},
			{"id": "ultracode", "name": "Ultracode", "category": "model_config", "type": "boolean",
				"currentValue": false},
		]);
		assert_eq!(switches(claude), [
			("fast".into(), true, Some("bolt")),
			("ultracode".into(), false, Some("workflow")),
		]);

		// As Codex does: two speeds are one switch, three one each.
		let codex = |current: &str, speeds: &[&str]| {
			let options: Vec<_> = speeds
				.iter()
				.map(|id| json!({"value": id, "name": if *id == "off" { "Standard" } else { id }}))
				.collect();
			switches(json!([{"id": "fast-mode", "name": "Speed", "category": "speed",
				"type": "select", "currentValue": current, "options": options}]))
		};
		assert_eq!(codex("off", &["off", "fast"]), [("fast-mode=fast".into(), false, Some("bolt"))]);
		assert_eq!(codex("fast", &["off", "fast", "ultrafast"]), [
			("fast-mode=off".into(), false, None),
			("fast-mode=fast".into(), true, Some("bolt")),
			("fast-mode=ultrafast".into(), false, Some("rocket")),
		]);
	}

	#[test]
	fn a_press_on_a_lone_switch_turns_it_the_other_way() {
		let press = |current: &str| {
			let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([{
				"id": "fast-mode", "name": "Speed", "category": "speed", "type": "select",
				"currentValue": current,
				"options": [{"value": "off", "name": "Standard"}, {"value": "fast", "name": "Fast"}],
			}]))
			.expect("options");
			let toggles = toggles(&config);
			toggles[0].press.clone()
		};
		assert_eq!(press("off"), acp::SessionConfigOptionValue::value_id("fast"));
		assert_eq!(press("fast"), acp::SessionConfigOptionValue::value_id("off"));
	}

	#[test]
	fn a_value_that_only_says_on_is_named_after_its_option() {
		let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([{
			"id": "long_context", "name": "Long context", "category": "model_config",
			"type": "select", "currentValue": "true",
			"options": [{"value": "false", "name": "Off"}, {"value": "true", "name": "On"}],
		}]))
		.expect("options");
		let toggles = toggles(&config);
		assert_eq!((toggles[0].name.as_str(), toggles[0].on), ("Long context", true));
		assert_eq!(toggles[0].command(), "long-context");
		assert_eq!(toggles[0].press, acp::SessionConfigOptionValue::value_id("false"));
	}

	#[test]
	fn one_of_several_speeds_is_turned_off_by_the_standard_one() {
		let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([{
			"id": "speed", "name": "Speed", "category": "speed", "type": "select",
			"currentValue": "fast", "options": [{"value": "off", "name": "Standard"},
				{"value": "fast", "name": "Fast"}, {"value": "ultrafast", "name": "Ultrafast"}],
		}]))
		.expect("options");
		let toggles = toggles(&config);
		let turn = |at: usize, on: bool| toggles[at].turn(on, &toggles);
		let to = |value: &str| Some(acp::SessionConfigOptionValue::value_id(value.to_owned()));
		assert_eq!(turn(1, true), None);
		assert_eq!(turn(1, false), to("off"));
		assert_eq!(turn(2, true), to("ultrafast"));
		assert_eq!(turn(2, false), None);
	}

	#[test]
	fn codexs_persistent_level_is_a_switch_that_goes_back_to_high() {
		let pressed = |current: &str| {
			let levels = ["low", "high", "ultra", "persistent"];
			let options: Vec<_> = levels
				.iter()
				.map(|id| json!({"value": id, "name": id}))
				.collect();
			let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([{
				"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
				"currentValue": current, "options": options,
			}]))
			.expect("options");
			let toggles = toggles(&config);
			(toggles[0].on, toggles[0].press.clone())
		};
		let to = |value: &str| acp::SessionConfigOptionValue::value_id(value.to_owned());
		assert_eq!(pressed("low"), (false, to("persistent")));
		assert_eq!(pressed("persistent"), (true, to("high")));
	}

	#[test]
	fn an_option_with_many_values_stays_behind_the_settings_button() {
		let options: Vec<_> = (0..=VALUES)
			.map(|i| json!({"value": format!("v{i}"), "name": format!("V{i}")}))
			.collect();
		let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([{
			"id": "worker", "name": "Worker", "category": "model_config", "type": "select",
			"currentValue": "v0", "options": options,
		}]))
		.expect("options");
		assert!(toggles(&config).is_empty() && has_extra(&config));
	}
}
