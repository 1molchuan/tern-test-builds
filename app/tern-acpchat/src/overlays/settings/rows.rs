//! The rows of the settings in an agent's own files, and what a change of one
//! writes there.
//!
//! A row is `set:<name>` ([`Setting::name`]). A setting of several entries is a
//! section of its own: a row `set:<name>/<entry>` each, the entry being the
//! name in its key, or its place in the list, and `set:<name>/+` to add one.

use std::{cmp::Reverse, collections::BTreeMap, path::PathBuf};

use serde_json::Value;
use stencil_acp::config::{self, ConfigError, Scope};
use stencil_i18n::tr;
use tern_sdk::ui::{self, ChoiceStyle, Control, PrefsRow, PrefsRowAction};

use super::{
	Draft, Held, Settings, option,
	schema::{BLANK, Gone, Kind, Names, Number, Page, Preset, Setting, Style, Words, truthy},
	then,
};
use crate::overlays::panel::short;

/// What the row of a setting in the agent's file is called before its name.
pub(super) const SET: &str = "set:";
/// The entry that adds one.
const NEW: &str = "+";
/// The entry that stands for what only the file can say.
const FILE: &str = "\u{1}file";
/// The choice that takes an entry, or a server, out.
pub(super) const REMOVE: &str = "\u{1}remove";
/// The choice that leaves it there after all.
const KEEP: &str = "\u{1}keep";
/// The choice that asks for a model by its id.
const OTHER: &str = "\u{1}other";
/// The choice that stands for settings no preset makes.
const CUSTOM: &str = "\u{1}custom";

/// A titled group of rows.
#[derive(Default)]
pub(super) struct Group {
	pub id:    String,
	pub title: Option<String>,
	pub hint:  Option<String>,
	pub rows:  Vec<PrefsRow>,
}

/// An entry of [`Kind::Rules`] or [`Kind::Grants`].
struct Rule {
	/// Its place, as its row has it.
	at:     String,
	/// What it says.
	text:   String,
	/// Optional action name for `Grants` (e.g. `shell`, `read`).
	action: Option<String>,
	/// Where it is: the key of its list, or the effect.
	of:     String,
	/// Zero-based position and total count (for ordered `Grants`).
	index:  usize,
	total:  usize,
}

/// What asks whether to take an entry out. *Keep* is where the button that
/// asked was, so pressing that twice takes nothing out.
pub(super) fn sure() -> Control {
	Control::Choice {
		value:   String::new(),
		options: vec![option(REMOVE, tr!("settings.remove")), option(KEEP, tr!("settings.keep"))],
		style:   Some(ChoiceStyle::Segmented),
		mono:    None,
	}
}

pub(super) fn on_off(on: bool) -> String {
	Words("settings").name("v", if on { "on" } else { "off" })
}

/// Whether variable `name` likely holds a secret.
fn secret(name: &str) -> bool {
	let name = name.to_ascii_uppercase();
	["KEY", "TOKEN", "SECRET", "PASSWORD", "HEADERS", "CREDENTIAL"]
		.iter()
		.any(|word| name.contains(word))
}

/// The setting at the dotted `key` of `values`.
fn at<'v>(values: &'v Value, key: &str) -> Option<&'v Value> {
	let path: Vec<&str> = key.split('.').collect();
	config::get(values, &path)
}

/// `value` as a field shows it.
fn plain(value: &Value) -> String {
	match value {
		Value::String(text) => text.clone(),
		value => value.to_string(),
	}
}

/// `value` as a choice names it: empty for none, [`BLANK`] for an empty text.
fn chosen(value: Option<&Value>) -> String {
	match value.map(plain) {
		None => String::new(),
		Some(text) if text.is_empty() => BLANK.to_owned(),
		Some(text) => text,
	}
}

/// Whether `value` of `setting` is its word `word` ([`Kind::Unless`],
/// [`Kind::When`]).
fn says(setting: &Setting, value: Option<&Value>, word: &str) -> bool {
	value.is_some_and(|value| match value {
		value if setting.variable() => truthy(value),
		value => plain(value) == word,
	})
}

/// What more there is at a setting than a control can hold.
fn in_short(value: &Value) -> String {
	match value {
		Value::Array(list) => tr!("settings.entries", count = list.len()),
		Value::Object(fields) => {
			let names: Vec<&str> = fields.keys().map(String::as_str).collect();
			if names.len() <= 4 {
				names.join(", ")
			} else {
				format!("{} +{}", names[..4].join(", "), names.len() - 4)
			}
		},
		value => plain(value),
	}
}

/// The number `value` holds: a variable's is text.
fn number(value: &Value) -> Option<f64> {
	value
		.as_f64()
		.or_else(|| value.as_str()?.trim().parse().ok())
}

/// `n` of the unit `words` has under `unit`.
fn measured(words: Words, n: u32, unit: &str) -> String {
	match unit {
		"" => n.to_string(),
		"percent" => format!("{n}%"),
		unit => format!("{n} {}", words.name("unit", unit)),
	}
}

/// What a section that `path` goes through holds in its place, where that is
/// no section (`websearch: false`): nothing can be set in it.
fn in_the_way<'v>(values: &'v Value, path: &[&str]) -> Option<&'v Value> {
	let mut at = values;
	for part in &path[..path.len().saturating_sub(1)] {
		at = at.get(part)?;
		if !at.is_object() {
			return Some(at).filter(|value| !value.is_null());
		}
	}
	None
}

/// Folder `typed` as the agents name one a session is in: its full path,
/// links followed where it is there, nothing after its name; `None` for a
/// relative one.
fn full(typed: &str) -> Option<String> {
	let rest = typed.strip_prefix('~');
	let path = match rest.filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])) {
		Some(rest) => std::env::home_dir()?.join(rest.trim_start_matches(['/', '\\'])),
		None => PathBuf::from(typed),
	};
	if !path.is_absolute() {
		return None;
	}
	// Windows names it another way then.
	let real = (!cfg!(windows)).then(|| path.canonicalize().ok()).flatten();
	let path: PathBuf = real.unwrap_or(path).components().collect();
	path.to_str().map(str::to_owned)
}

/// Whether `value` is one `kind`'s control can show.
fn fits(kind: Kind, value: &Value) -> bool {
	match kind {
		Kind::Switch(_) => value.is_boolean(),
		Kind::Unless(_) | Kind::Absent(_) | Kind::When(_) | Kind::Choice(..) => {
			!value.is_array() && !value.is_object()
		},
		Kind::Number(_) => number(value).is_some(),
		Kind::Text | Kind::Code | Kind::Model | Kind::Open(_) => value.is_string(),
		Kind::List | Kind::Grants => value.is_array(),
		Kind::Rules(_) | Kind::Presets(_) | Kind::Raw => true,
	}
}

/// The text field for `value`.
fn field(value: String, like: &str, mono: bool) -> Control {
	let placeholder = if like.is_empty() {
		tr!("settings.v_default").into_owned()
	} else {
		like.to_owned()
	};
	Control::Text { value, placeholder: Some(placeholder), secret: None, mono: mono.then_some(true) }
}

impl Settings {
	/// The setting of row `row` and which entry of it that is.
	pub(super) fn setting<'r>(&self, row: &'r str) -> Option<(&'static Setting, &'r str)> {
		let row = row.strip_prefix(SET)?;
		let (name, entry) = row.split_once('/').unwrap_or((row, ""));
		let (table, _) = self.table?;
		let setting = table.settings().find(|setting| setting.name() == name)?;
		Some((setting, entry))
	}

	/// The scope whose file `setting`'s control writes: the one picked; on the
	/// page of updates, which has no choice of one, the user's.
	pub(super) fn target(&self, setting: &Setting) -> Option<Scope> {
		let (table, _) = self.table?;
		let updates = table
			.updates
			.iter()
			.any(|update| update.name() == setting.name());
		let mcp_user = !setting.applies(self.scope)
			&& table
				.mcp_settings
				.iter()
				.any(|mcp| mcp.name() == setting.name());
		let scope = if updates || mcp_user {
			Scope::User
		} else {
			self.scope
		};
		(setting.applies(scope) && self.held(scope).is_some()).then_some(scope)
	}

	/// The groups of agent page `page` in the picked scope's file.
	pub(super) fn own_groups(&self, page: &'static Page) -> Vec<Group> {
		let Some((_, words)) = self.table else {
			return Vec::new();
		};
		let mut groups = Vec::new();
		for (at, section) in page.sections.iter().enumerate() {
			let named = !section.id.is_empty();
			let mut group = Group {
				id:    format!("{}/{at}", page.id),
				title: named.then(|| words.name("sec", section.id)),
				hint:  words.about("sec", section.id).filter(|_| named),
				rows:  Vec::new(),
			};
			for setting in section.settings {
				if !setting.several() && setting.style != Style::Cards {
					group.rows.extend(self.row(setting, ""));
				} else if setting.style == Style::Cards {
					if let Some(row) = self.row(setting, "") {
						if !group.rows.is_empty() {
							let id = format!("{}+", group.id);
							groups.push(std::mem::replace(&mut group, Group { id, ..Group::default() }));
						}
						let id = format!("{SET}{}", setting.name());
						groups.push(Group {
							id,
							title: group.title.take(),
							hint: group.hint.take(),
							rows: vec![row],
						});
					}
				} else if let Some(entries) = self.entries(setting) {
					if !group.rows.is_empty() {
						let id = format!("{}+", group.id);
						groups.push(std::mem::replace(&mut group, Group { id, ..Group::default() }));
					}
					groups.push(entries);
				}
			}
			if !group.rows.is_empty() {
				groups.push(group);
			}
		}
		groups
	}

	/// How many of `page`'s settings the picked scope's file has, those it says
	/// in a way no control can show among them.
	pub(super) fn set_on(&self, page: &Page) -> usize {
		let settings = page.sections.iter().flat_map(|section| section.settings);
		settings
			.filter(|setting| {
				let held = self.target(setting).and_then(|scope| self.held(scope));
				held.is_some_and(|held| self.is_in(setting, held))
			})
			.count()
	}

	/// Whether `held` sets `setting`, or an entry of it.
	fn is_in(&self, setting: &Setting, held: &Held) -> bool {
		let has = |path: &[&str]| {
			config::get(&held.values, path).is_some()
				|| in_the_way(&held.values, path).is_some()
				|| self.older(held, path, false).is_some()
		};
		if setting.key.contains('*') {
			let mut names = self.names(setting, held).into_iter();
			return names.any(|(name, _)| has(&setting.path(&name)));
		}
		let mut keys = setting.keys().into_iter();
		keys.any(|key| has(&key.split('.').collect::<Vec<_>>()))
	}

	/// The rows of settings `settings`, none of several entries.
	pub(super) fn plain_rows(&self, settings: &'static [Setting]) -> Vec<PrefsRow> {
		settings
			.iter()
			.filter_map(|setting| self.row(setting, ""))
			.collect()
	}

	/// Says which file has the last word on `path`, when that is another than
	/// the one of `scope`.
	fn overridden(&self, setting: &Setting, scope: Scope, path: &[&str]) -> Option<String> {
		// What takes its place in a file does so with it.
		let instead = setting.gone.filter(|gone| gone.here);
		let says = |held: &Held| {
			let value = config::get(&held.values, path).map(plain);
			let value = value.filter(|value| setting.counts(held.file.scope, value));
			let instead = instead.filter(|gone| self::at(&held.values, gone.key).is_some());
			value.or_else(|| instead.map(|_| String::new()))
		};
		let strict = |value: &String| setting.strictness(value).unwrap_or(usize::MAX);
		let files = self.files.iter();
		let (wins, value) = files
			.filter_map(|held| Some((held, says(held)?)))
			.min_by_key(|(held, value)| (strict(value), Reverse(super::rank(held.file.scope))))?;
		let own = self.held(scope).and_then(says);
		let beaten = match strict(&value) {
			usize::MAX => super::rank(wins.file.scope) > super::rank(scope),
			place => own.is_none_or(|own| strict(&own) > place),
		};
		(wins.file.scope != scope && beaten)
			.then(|| tr!("settings.overridden", file = short(&wins.file.path)))
	}

	/// What `held` sets for `path` under a key of an older version, and that
	/// key: where the newer one takes its place, only without that, unless
	/// `both` count.
	fn older<'h>(&self, held: &'h Held, path: &[&str], both: bool) -> Option<(String, &'h Value)> {
		let (table, _) = self.table?;
		table.older.iter().find_map(|(old, new)| {
			let mut old: Vec<&str> = old.split('.').collect();
			let mut new: Vec<&str> = new.split('.').collect();
			// All of its names, for a setting that shows them as one.
			if path.len() + 1 == new.len() && new.last() == Some(&"*") {
				old.pop();
				new.pop();
			}
			let mut name = "*";
			for (at, part) in new.iter_mut().enumerate() {
				let asked = path.get(at)?;
				if *part == "*" {
					name = asked;
					*part = asked;
				} else if part != asked {
					return None;
				}
			}
			for part in old.iter_mut().filter(|part| **part == "*") {
				*part = name;
			}
			let value = config::get(&held.values, &old)?;
			let stands = both || config::get(&held.values, &new).is_none();
			stands.then(|| (old.join("."), value))
		})
	}

	/// What is in the file for `setting` at `path` that no control can show,
	/// or put back, as its row says it.
	fn by_hand(&self, setting: &Setting, held: &Held, path: &[&str]) -> Option<String> {
		if matches!(setting.kind, Kind::Presets(_)) {
			let mut keys = setting.keys().into_iter();
			let table =
				keys.find_map(|key| at(&held.values, key).filter(|value| value.is_object()))?;
			return Some(tr!("settings.by_file", value = in_short(table)));
		}
		let value = config::get(&held.values, path).filter(|value| !value.is_null());
		let odd = value.filter(|value| !fits(setting.kind, value));
		if let Some(value) = odd.or_else(|| in_the_way(&held.values, path)) {
			return Some(tr!("settings.by_file", value = in_short(value)));
		}
		let (key, value) = self.older(held, path, false).filter(|_| value.is_none())?;
		Some(tr!("settings.older", key = key, value = in_short(value)))
	}

	/// The row of `setting`, or of its entry `entry`, when the picked file can
	/// hold it.
	fn row(&self, setting: &Setting, entry: &str) -> Option<PrefsRow> {
		let (_, words) = self.table?;
		let scope = self.target(setting)?;
		let held = self.held(scope)?;
		let mut id = format!("{SET}{}", setting.name());
		if !entry.is_empty() {
			id = format!("{id}/{entry}");
		}
		let mut row = PrefsRow {
			label: (setting.style != Style::Cards).then(|| words.name("k", setting.id)),
			// The section says it for its entries and posture cards.
			hint: words
				.about("k", setting.id)
				.filter(|_| entry.is_empty() && setting.style != Style::Cards),
			..PrefsRow::default()
		};
		if let Some(Gone { key, why, here }) = setting.gone {
			let mut files = self
				.files
				.iter()
				.filter(|file| !here || file.file.scope == scope);
			let gone = files.any(|held| at(&held.values, key).is_some());
			row.disabled = gone.then(|| words.name("why", why));
		}
		let path = setting.path(entry);
		let raw = matches!(setting.kind, Kind::Raw);
		let by_hand = self.by_hand(setting, held, &path);
		if !raw && by_hand.is_some() {
			row.label = Some(words.name("k", setting.id));
			row.hint = by_hand;
			row.control = self.edit_file();
			row.id = id;
			return Some(row);
		}
		let failed = self.failed.as_ref().filter(|(failed, _)| *failed == id);
		if let Kind::Presets(presets) = setting.kind {
			let preset = Self::preset(held, presets);
			let shown = preset.map_or(CUSTOM, |preset| preset.id);
			let any = setting
				.keys()
				.iter()
				.any(|key| at(&held.values, key).is_some());
			row.control = Some(Self::preset_choice(setting, words, presets, preset, any));
			row.changed = Some(any);
			row.default_label = Some(tr!("settings.v_default").into_owned());
			row.warning = failed
				.map(|(_, error)| error.clone())
				.or_else(|| words.get(&format!("risk_{}", setting.risk(shown)?)));
			if setting.style == Style::Cards && (row.warning.is_some() || row.disabled.is_some()) {
				row.label = Some(words.name("k", setting.id));
			}
			row.id = id;
			return Some(row);
		}
		let value = config::get(&held.values, &path);
		if let Some(over) = self.overridden(setting, scope, &path) {
			row.hint = Some(match row.hint.take() {
				Some(hint) => then(hint, &over),
				None => over,
			});
		}
		if raw {
			let set = value.map(in_short).filter(|what| !what.is_empty());
			let set = set.map(|what| tr!("settings.by_file", value = what));
			let about = row.hint.take().unwrap_or_default();
			row.hint = Some(match set.or(by_hand) {
				Some(set) => then(about, &set),
				None => about,
			});
			row.control = self.edit_file();
			row.id = id;
			return Some(row);
		}
		let typing = matches!(&self.editing, Some((edited, Draft::Text(_))) if *edited == id);
		let (control, default) = self.control(setting, scope, value, typing);
		let shown = match &control {
			Control::Switch { on } => on.to_string(),
			_ => chosen(value),
		};
		let agy_sandbox_gap = self.id == "agy"
			&& setting.key == "toolPermission"
			&& shown == "proceed-in-sandbox"
			&& self
				.effective("enableTerminalSandbox")
				.and_then(Value::as_bool)
				!= Some(true);
		row.warning = failed
			.map(|(_, error)| error.clone())
			.or_else(|| agy_sandbox_gap.then(|| tr!("settings.agy_sandbox_needed").into_owned()))
			.or_else(|| words.get(&format!("risk_{}", setting.risk(&shown)?)));
		if setting.style == Style::Cards && (row.warning.is_some() || row.disabled.is_some()) {
			row.label = Some(words.name("k", setting.id));
		}
		row.changed = Some(value.is_some());
		row.default_label = Some(default);
		row.control = Some(control);
		row.id = id;
		Some(row)
	}

	/// The control of `setting` at `value`, and what stands while it is unset;
	/// `typing`: the user types a value in its place.
	fn control(
		&self,
		setting: &Setting,
		scope: Scope,
		value: Option<&Value>,
		typing: bool,
	) -> (Control, String) {
		let words = self.table.map_or(Words("settings"), |(_, words)| words);
		let agents = || tr!("settings.v_default").into_owned();
		let shown = value.map_or_default(plain);
		let switch = |on: bool, default: bool| (Control::Switch { on }, on_off(default));
		let named = |values: &[(&'static str, &'static str)]| -> Vec<ui::ChoiceOption> {
			let options = values.iter().map(|(value, name)| ui::ChoiceOption {
				detail: words.about("v", name),
				meta: setting.value_meta(value).map(str::to_owned),
				tone: setting.value_tone(value).map(str::to_owned),
				..option(value, words.name("v", name))
			});
			options.collect()
		};
		match setting.kind {
			Kind::Switch(default) => {
				switch(value.and_then(Value::as_bool).unwrap_or(default), default)
			},
			Kind::Unless(word) => switch(!says(setting, value, word), true),
			// An empty one counts as none.
			Kind::Absent(_) => switch(shown.is_empty(), true),
			Kind::When(word) => switch(says(setting, value, word), false),
			Kind::Choice(default, _) => {
				let values = setting.values(scope);
				let shown = if value.is_none() {
					default.unwrap_or_default().to_owned()
				} else {
					chosen(value)
				};
				let mut options = named(&values);
				if default.is_none() && setting.style != Style::Cards {
					options.insert(0, option("", tr!("settings.v_default")));
				}
				// One written by hand, or a newer agent's.
				if !shown.is_empty() && !options.iter().any(|option| option.value == shown) {
					options.push(option(&shown, shown.as_str()));
				}
				let stands = default
					.and_then(|default| values.iter().find(|(value, _)| *value == default))
					.map(|(_, name)| words.name("v", name));
				let style = match setting.style {
					Style::Cards => Some(ChoiceStyle::Cards),
					Style::Segmented => Some(ChoiceStyle::Segmented),
					Style::Auto => options
						.iter()
						.any(|option| option.detail.is_some())
						.then_some(ChoiceStyle::Menu),
				};
				let control = Control::Choice { value: shown, options, style, mono: None };
				(control, stands.unwrap_or_else(agents))
			},
			Kind::Number(bounds) => {
				let default = bounds
					.unset
					.map_or_else(agents, |n| measured(words, n, bounds.unit));
				let unit = (!bounds.unit.is_empty()).then(|| words.name("unit", bounds.unit));
				let set = value.and_then(number);
				let control = match set.or_else(|| bounds.unset.map(f64::from)) {
					Some(value) if bounds.steps() && !typing => Control::Number {
						value,
						min: Some(bounds.from.into()),
						max: Some(bounds.to.into()),
						step: Some(bounds.step.into()),
						unit,
						labels: BTreeMap::new(),
					},
					_ => field(shown, &default, false),
				};
				(control, default)
			},
			Kind::Model | Kind::Open(_)
				if !typing && (!self.models.is_empty() || !matches!(setting.kind, Kind::Model)) =>
			{
				let shown = chosen(value);
				let mut options = vec![option("", tr!("settings.v_default"))];
				if matches!(setting.kind, Kind::Model) {
					options.extend(
						self
							.models
							.iter()
							.map(|(id, name)| option(id, name.as_str())),
					);
				}
				options.extend(named(&setting.values(scope)));
				for name in self.defined(setting) {
					if !options.iter().any(|option| option.value == name) {
						options.push(option(&name, name.as_str()));
					}
				}
				if !options.iter().any(|option| option.value == shown) {
					options.push(option(&shown, shown.as_str()));
				}
				options.push(option(OTHER, tr!("settings.other")));
				let style = Some(ChoiceStyle::Menu);
				(Control::Choice { value: shown, options, style, mono: None }, agents())
			},
			Kind::Code | Kind::Model => (field(shown, setting.like, true), agents()),
			_ => (field(shown, setting.like, false), agents()),
		}
	}

	/// The preset `held` is at: the one that sets each key as it is there.
	fn preset(held: &Held, presets: &'static [Preset]) -> Option<&'static Preset> {
		let is = |key: &str| at(&held.values, key).map_or_default(plain);
		presets.iter().find(|preset| {
			let anything = preset.sets.iter().any(|(_, value)| !value.is_empty());
			anything && preset.sets.iter().all(|(key, value)| is(key) == *value)
		})
	}

	/// The names of what the user defined that `setting` takes besides its
	/// values.
	fn defined(&self, setting: &Setting) -> Vec<String> {
		if setting.named.is_empty() {
			return Vec::new();
		}
		let files = self.files.iter();
		let defined = files.filter_map(|held| at(&held.values, setting.named)?.as_object());
		defined.flat_map(|fields| fields.keys().cloned()).collect()
	}

	/// The choice among `presets`, `at` one of them, or with `any` of their
	/// keys set otherwise.
	fn preset_choice(
		setting: &Setting,
		words: Words,
		presets: &[Preset],
		at: Option<&Preset>,
		any: bool,
	) -> Control {
		let cards = setting.style == Style::Cards;
		let mut options = Vec::new();
		if !cards {
			options.push(option("", tr!("settings.v_default")));
		}
		options.extend(presets.iter().map(|preset| ui::ChoiceOption {
			detail: words.about("v", preset.id),
			meta: setting.value_meta(preset.id).map(str::to_owned),
			tone: setting.value_tone(preset.id).map(str::to_owned),
			..option(preset.id, words.name("v", preset.id))
		}));
		let value = match at {
			Some(preset) => preset.id,
			None if any && !cards => {
				options.push(option(CUSTOM, tr!("settings.v_custom")));
				CUSTOM
			},
			None => "",
		};
		let style = if cards {
			ChoiceStyle::Cards
		} else {
			ChoiceStyle::Menu
		};
		Control::Choice { value: value.to_owned(), options, style: Some(style), mono: None }
	}

	/// The names of `setting`'s entries: those in the file, in its order, and
	/// those known besides, each with what to call it when that is another
	/// name. One with a control of its own is left to that.
	fn names(&self, setting: &Setting, held: &Held) -> Vec<(String, Option<String>)> {
		let elsewhere = |name: &str| {
			let key = setting.path(name).join(".");
			let mut settings = self
				.table
				.into_iter()
				.flat_map(|(table, _)| table.settings());
			settings.any(|other| other.key == key)
		};
		let mut names: Vec<(String, Option<String>)> =
			match config::get(&held.values, &setting.above()) {
				Some(Value::Object(fields)) => fields
					.keys()
					.filter(|name| config::get(&held.values, &setting.path(name)).is_some())
					.filter(|name| !elsewhere(name))
					.map(|name| (name.clone(), None))
					.collect(),
				_ => Vec::new(),
			};
		let known: Vec<(String, Option<String>)> = match setting.names {
			Names::Typed | Names::Folders => Vec::new(),
			Names::Known(known) => known
				.iter()
				.map(|name| ((*name).to_owned(), None))
				.collect(),
			// Without what widens its context, which is no other model.
			Names::Models => self
				.models
				.iter()
				.filter(|(id, _)| id != "default")
				.map(|(id, name)| {
					let id = id.split('[').next().unwrap_or(id);
					(id.to_owned(), Some(name.clone()))
				})
				.collect(),
		};
		// Those under an older key, of which the whole entry is left to it.
		let older = setting
			.key
			.ends_with(".*")
			.then(|| self.older(held, &setting.above(), true));
		let older = older.flatten().and_then(|(_, entries)| entries.as_object());
		let older = older
			.into_iter()
			.flat_map(|entries| entries.keys().cloned());
		for (name, label) in older.map(|name| (name, None)).chain(known) {
			match names.iter_mut().find(|(known, _)| *known == name) {
				Some((_, called)) => *called = called.take().or(label),
				None => names.push((name, label)),
			}
		}
		names
	}

	/// The section of `setting`'s entries and the row that adds one.
	fn entries(&self, setting: &Setting) -> Option<Group> {
		let (_, words) = self.table?;
		let scope = self.target(setting)?;
		let held = self.held(scope)?;
		let id = format!("{SET}{}", setting.name());
		// What is there in another form than a list's, or an older one's, which
		// goes before what is added here.
		let whole = !matches!(setting.kind, Kind::Rules(_)) && !setting.key.contains('*');
		let path = setting.above();
		let by_hand = || {
			if let Some(what) = self.by_hand(setting, held, &path) {
				let taken = config::get(&held.values, &path).is_some()
					|| in_the_way(&held.values, &path).is_some();
				return Some((what, taken));
			}
			let (key, value) = self.older(held, &path, true)?;
			Some((tr!("settings.older", key = key, value = in_short(value)), false))
		};
		let by_hand = whole.then(by_hand).flatten();
		let file_row = |what: String| PrefsRow {
			id: format!("{id}/{FILE}"),
			label: Some(tr!("settings.in_file").into_owned()),
			hint: Some(what),
			control: self.edit_file(),
			..PrefsRow::default()
		};
		if let Some((what, true)) = by_hand {
			return Some(Group {
				title: Some(words.name("k", setting.id)),
				hint: words.about("k", setting.id),
				rows: vec![file_row(what)],
				id,
			});
		}
		let entries = |key: &str| match at(&held.values, key) {
			Some(Value::Array(entries)) => entries.clone(),
			_ => Vec::new(),
		};
		let rows: Vec<PrefsRow> = match setting.kind {
			Kind::List => entries(setting.key)
				.iter()
				.enumerate()
				.map(|(at, entry)| self.entry_row(format!("{id}/{at}"), plain(entry), &held.file))
				.collect(),
			Kind::Rules(_) | Kind::Grants => Self::rules(setting, held)
				.into_iter()
				.map(|rule| self.rule_row(setting, words, &id, rule, held))
				.collect(),
			_ => self
				.names(setting, held)
				.into_iter()
				.filter_map(|(name, label)| {
					let mut row = self.row(setting, &name)?;
					if let (true, Some(Control::Text { secret: hides, .. })) =
						(secret(&name), &mut row.control)
					{
						*hides = Some(true);
					}
					row.mono = label.is_none().then_some(true);
					row.label = Some(label.unwrap_or(name));
					Some(row)
				})
				.collect(),
		};
		let older = by_hand.map(|(what, _)| file_row(what));
		let mut group = Group {
			title: Some(words.name("k", setting.id)),
			hint:  words.about("k", setting.id),
			id:    id.clone(),
			rows:  older.into_iter().chain(rows).collect(),
		};
		if setting.grows() {
			let id = format!("{id}/{NEW}");
			group.rows.push(PrefsRow {
				label: Some(tr!("settings.add_entry").into_owned()),
				warning: self
					.failed
					.as_ref()
					.filter(|(row, _)| *row == id)
					.map(|(_, error)| error.clone()),
				control: Some(field(String::new(), setting.like, true)),
				id,
				..PrefsRow::default()
			});
		}
		(!group.rows.is_empty()).then_some(group)
	}

	/// The row of a list's entry `text`, which can only go.
	fn entry_row(&self, id: String, text: String, file: &config::File) -> PrefsRow {
		let removing = self.removing.as_ref() == Some(&id);
		PrefsRow {
			label: Some(text),
			mono: Some(true),
			warning: removing.then(|| tr!("settings.remove_from", file = short(&file.path))),
			control: Some(if removing {
				sure()
			} else {
				Control::Action { act: None, label: Some(tr!("settings.remove").into_owned()) }
			}),
			id,
			..PrefsRow::default()
		}
	}

	/// The rules of `setting` in `held`, list by list.
	fn rules(setting: &Setting, held: &Held) -> Vec<Rule> {
		let entries = |key: &str| match at(&held.values, key) {
			Some(Value::Array(entries)) => entries.clone(),
			_ => Vec::new(),
		};
		if let Kind::Rules(lists) = setting.kind {
			let mut out: Vec<Rule> = lists
				.iter()
				.enumerate()
				.flat_map(|(nth, (key, _))| {
					entries(key)
						.into_iter()
						.enumerate()
						.map(move |(at, entry)| Rule {
							at:     format!("{nth}.{at}"),
							text:   plain(&entry),
							action: None,
							of:     (*key).to_owned(),
							index:  0,
							total:  0,
						})
				})
				.collect();
			let total = out.len();
			for (i, rule) in out.iter_mut().enumerate() {
				rule.index = i;
				rule.total = total;
			}
			out
		} else {
			let list = entries(setting.key);
			let total = list.len();
			list
				.into_iter()
				.enumerate()
				.map(|(at, entry)| {
					let part = |key: &str| entry.get(key).map_or_default(plain);
					let action = part("action");
					let resource = part("resource");
					Rule {
						at: at.to_string(),
						text: if resource.is_empty() {
							action.clone()
						} else {
							resource
						},
						action: (!action.is_empty()).then_some(action),
						of: part("effect"),
						index: at,
						total,
					}
				})
				.collect()
		}
	}

	/// The places a rule of `setting` can be at, and their names' ids.
	fn places(setting: &Setting) -> Vec<(&'static str, &'static str)> {
		match setting.kind {
			Kind::Rules(lists) => lists.to_vec(),
			_ => vec![("allow", "allow"), ("ask", "ask"), ("deny", "deny")],
		}
	}

	/// The row of `rule`: what it says, semantic Allow/Ask/Deny segments,
	/// optional reorder controls (for ordered `Grants`), and a remove action.
	fn rule_row(
		&self,
		setting: &Setting,
		words: Words,
		id: &str,
		rule: Rule,
		held: &Held,
	) -> PrefsRow {
		let id = format!("{id}/{}", rule.at);
		let mut row = self.entry_row(id, rule.text, &held.file);
		if let Some(action) = rule.action {
			row.badge = Some(format!("#{} · {action}", rule.index + 1));
			row.badge_tone = Some("muted".to_owned());
		}
		if row.warning.is_none() {
			let mut places = Self::places(setting);
			// Present consistent Allow | Ask | Deny ordering across agents.
			let rank_name = |name: &str| match name {
				"allow" => 0,
				"ask" => 1,
				"deny" => 2,
				_ => 3,
			};
			places.sort_by_key(|(_, name)| rank_name(name));
			let options: Vec<_> = places
				.into_iter()
				.map(|(place, name)| {
					let tone = match name {
						"allow" => Some("ok".to_owned()),
						"ask" => Some("warn".to_owned()),
						"deny" => Some("bad".to_owned()),
						_ => None,
					};
					ui::ChoiceOption { tone, ..option(place, words.name("v", name)) }
				})
				.collect();
			row.control = Some(Control::Choice {
				value: rule.of,
				options,
				style: Some(ChoiceStyle::Segmented),
				mono: None,
			});
			let mut actions = Vec::new();
			if matches!(setting.kind, Kind::Grants) && rule.total > 1 {
				actions.push(PrefsRowAction {
					act:      "move-up".to_owned(),
					label:    Some(tr!("settings.move_up").into_owned()),
					icon:     Some(ui::Icon::ArrowUp),
					tone:     None,
					disabled: (rule.index == 0).then_some(true),
				});
				actions.push(PrefsRowAction {
					act:      "move-down".to_owned(),
					label:    Some(tr!("settings.move_down").into_owned()),
					icon:     Some(ui::Icon::ArrowDown),
					tone:     None,
					disabled: (rule.index + 1 >= rule.total).then_some(true),
				});
			}
			actions.push(PrefsRowAction {
				act:      "remove".to_owned(),
				label:    Some(tr!("settings.remove").into_owned()),
				icon:     Some(ui::Icon::Trash),
				tone:     Some("bad".to_owned()),
				disabled: None,
			});
			row.actions = actions;
			let failed = self.failed.as_ref().filter(|(failed, _)| *failed == row.id);
			row.warning = failed.map(|(_, error)| error.clone());
		}
		row
	}

	/// Moves an ordered `Grants` rule up (`delta < 0`) or down (`delta > 0`).
	pub(super) fn reorder_rule(&mut self, row: &str, delta: isize) {
		let Some((setting, entry)) = self.setting(row) else {
			return;
		};
		if !matches!(setting.kind, Kind::Grants) {
			return;
		}
		let Some((key, at, rule)) = self.listed(setting, entry) else {
			return;
		};
		let Some(to) = at.checked_add_signed(delta) else {
			return;
		};
		let path: Vec<&str> = key.split('.').collect();
		self.write(row, setting, |file| file.move_item(&path, at, &rule, to));
	}

	/// Runs `write` on the file `setting`'s control writes, and shows what came
	/// of it on `row`.
	fn write(
		&mut self,
		row: &str,
		setting: &Setting,
		write: impl FnOnce(&config::File) -> Result<(), ConfigError>,
	) {
		let Some(held) = self.target(setting).and_then(|scope| self.held(scope)) else {
			return;
		};
		let written = write(&held.file);
		self.written |= written.is_ok();
		self.failed = written
			.err()
			.map(|error| (row.to_owned(), error.to_string()));
		self.reload();
	}

	/// The value `change` from `setting`'s control stands for, null for the
	/// agent's default; `Err(None)` when it is none of the control's, and with
	/// what is wrong with it where the user typed it.
	fn value(&self, setting: &Setting, change: &Value) -> Result<Value, Option<String>> {
		let text = change.as_str().map(str::trim);
		Ok(match setting.kind {
			_ if change.is_null() => Value::Null,
			Kind::Switch(_) => change.as_bool().ok_or(None)?.into(),
			Kind::Unless(word) | Kind::Absent(word) | Kind::When(word) => {
				let on = change.as_bool().ok_or(None)?;
				if on == matches!(setting.kind, Kind::When(_)) {
					setting.written(word)
				} else if self.set_below(setting) && setting.written(word) == Value::Bool(true) {
					// Another file says it, which only the opposite undoes.
					false.into()
				} else {
					Value::Null
				}
			},
			Kind::Choice(..) => match text.ok_or(None)? {
				"" => Value::Null,
				value => {
					let known = setting.values(self.target(setting).ok_or(None)?);
					let (value, _) = known.iter().find(|(v, _)| *v == value).ok_or(None)?;
					setting.written(value)
				},
			},
			Kind::Number(_) if text == Some("") => Value::Null,
			Kind::Number(Number { from, to, .. }) => {
				let typed = number(change)
					.filter(|n| n.fract() == 0.0 && (f64::from(from)..=f64::from(to)).contains(n));
				let typed = typed.ok_or_else(|| Some(tr!("settings.between", from = from, to = to)))?;
				// Without the sign of -0.
				setting.written(&format!("{:.0}", typed + 0.0))
			},
			_ => match text.ok_or(None)? {
				"" => Value::Null,
				text => {
					let known = |text: &str| {
						let values = self.target(setting).map_or_default(|to| setting.values(to));
						let mut defined = self.defined(setting).into_iter();
						values.iter().any(|(value, _)| *value == text) || defined.any(|name| name == text)
					};
					if !setting.named.is_empty() && !known(text) {
						return Err(Some(tr!("settings.undefined", key = setting.named)));
					}
					setting.written(text)
				},
			},
		})
	}

	/// The user changed the control of `setting`'s row `row`, that of its entry
	/// `entry` when it has several.
	pub(super) fn change_setting(
		&mut self,
		row: &str,
		setting: &'static Setting,
		entry: &str,
		change: &Value,
	) {
		if entry == NEW {
			return self.add_entry(row, setting, change.as_str().unwrap_or_default().trim());
		}
		if matches!(setting.kind, Kind::Rules(_) | Kind::Grants) {
			match change.as_str() {
				Some(REMOVE) => self.removing = Some(row.to_owned()),
				Some(place) if Self::places(setting).iter().any(|(at, _)| *at == place) => {
					self.move_rule(row, setting, entry, place);
				},
				_ => {},
			}
			return;
		}
		// As the file is now: what was written in it since is not for the
		// control to replace.
		self.reload();
		let held = self.target(setting).and_then(|scope| self.held(scope));
		let path = setting.path(entry);
		if held.is_some_and(|held| self.by_hand(setting, held, &path).is_some()) {
			return;
		}
		if let Kind::Presets(presets) = setting.kind {
			return self.pick_preset(row, setting, presets, change);
		}
		if matches!(setting.kind, Kind::Model | Kind::Open(_)) && change == OTHER {
			return self.type_in(row, "");
		}
		match self.value(setting, change) {
			Ok(value) => {
				let path = setting.path(entry);
				let held = self.target(setting).and_then(|scope| self.held(scope));
				let old = held.and_then(|held| config::get(&held.values, &path));
				// Enter in a field nobody typed in.
				if old.is_some() && old.map(plain).as_deref() == change.as_str() {
					self.failed = None;
					return;
				}
				let value = Some(&value).filter(|value| !value.is_null());
				self.write(row, setting, |file| file.set(&path, value));
			},
			Err(Some(why)) => {
				self.type_in(row, change.as_str().unwrap_or_default());
				self.failed = Some((row.to_owned(), why));
			},
			Err(None) => {},
		}
	}

	/// Whether a file under the one `setting`'s control writes has it.
	fn set_below(&self, setting: &Setting) -> bool {
		let path = setting.path("");
		let Some(scope) = self.target(setting) else {
			return false;
		};
		let mut below = self
			.files
			.iter()
			.filter(|held| super::rank(held.file.scope) < super::rank(scope));
		below.any(|held| config::get(&held.values, &path).is_some())
	}

	fn pick_preset(
		&mut self,
		row: &str,
		setting: &'static Setting,
		presets: &'static [Preset],
		change: &Value,
	) {
		let picked = match change.as_str() {
			None | Some("") => None,
			Some(id) => match presets.iter().find(|preset| preset.id == id) {
				Some(preset) => Some(preset),
				None => return,
			},
		};
		self.write(row, setting, |file| {
			setting.keys().into_iter().try_for_each(|key| {
				let sets = picked.into_iter().flat_map(|preset| preset.sets);
				let value = sets
					.filter(|(set, value)| *set == key && !value.is_empty())
					.map(|(_, value)| setting.written(value))
					.next();
				let path: Vec<&str> = key.split('.').collect();
				file.set(&path, value.as_ref())
			})
		});
	}

	/// The entry at `at` of the rule or list row, with the key of its list and
	/// its place there.
	fn listed(&self, setting: &Setting, at: &str) -> Option<(&'static str, usize, Value)> {
		let (key, at) = match setting.kind {
			Kind::Rules(lists) => {
				let (nth, at) = at.split_once('.')?;
				(lists.get(nth.parse::<usize>().ok()?)?.0, at)
			},
			_ => (setting.key, at),
		};
		let held = self.held(self.target(setting)?)?;
		let path: Vec<&str> = key.split('.').collect();
		let at = at.parse().ok()?;
		let entry = config::get(&held.values, &path)?.get::<usize>(at)?;
		Some((key, at, entry.clone()))
	}

	/// Puts the rule at `entry` in the list `place`, or gives it that effect.
	fn move_rule(&mut self, row: &str, setting: &'static Setting, entry: &str, place: &str) {
		let Some((from, nth, rule)) = self.listed(setting, entry) else {
			return;
		};
		if from == place {
			return;
		}
		let at: Vec<&str> = from.split('.').collect();
		if matches!(setting.kind, Kind::Grants) {
			let mut new = rule.clone();
			new["effect"] = place.into();
			return self.write(row, setting, |file| file.swap(&at, nth, &rule, &new));
		}
		let to: Vec<&str> = place.split('.').collect();
		// As the file is now: the rule may be gone, or be there already.
		self.reload();
		if !self.has(setting, &at, &rule) {
			return;
		}
		let there = self.has(setting, &to, &rule);
		self.write(row, setting, |file| {
			if !there {
				file.push(&to, &rule)?;
			}
			file.take(&at, nth, &rule)
		});
	}

	/// Takes the entry of `row` out.
	pub(super) fn remove_entry(&mut self, row: &str) {
		let Some((setting, entry)) = self.setting(row) else {
			return;
		};
		if let Some((key, at, value)) = self.listed(setting, entry) {
			let path: Vec<&str> = key.split('.').collect();
			self.write(row, setting, |file| file.take(&path, at, &value));
		}
	}

	/// Whether `row` is a list's entry, whose only control takes it out.
	pub(super) fn is_entry(&self, row: &str) -> bool {
		self.setting(row).is_some_and(|(setting, entry)| {
			matches!(setting.kind, Kind::List) && !matches!(entry, "" | NEW | FILE)
		})
	}

	/// Whether what `row` holds likely is a secret, which shows as dots.
	pub(super) fn hides(&self, row: &str) -> bool {
		self
			.setting(row)
			.is_some_and(|(setting, entry)| setting.key.contains('*') && secret(entry))
	}

	/// Adds the entry the user typed.
	fn add_entry(&mut self, row: &str, setting: &'static Setting, text: &str) {
		if text.is_empty() {
			return;
		}
		let wrong = |settings: &mut Self| {
			settings.type_in(row, text);
			let why = tr!("settings.like", example = setting.like);
			settings.failed = Some((row.to_owned(), why));
		};
		// What is in the file now, not when the page was opened.
		self.reload();
		match setting.kind {
			Kind::List => {
				let path = setting.path("");
				if self.has(setting, &path, &text.into()) {
					return;
				}
				let starts = !setting.seed.is_empty() && self.listed(setting, "0").is_none();
				self.write(row, setting, |file| {
					if starts {
						file.push(&path, &setting.seed.into())?;
					}
					file.push(&path, &text.into())
				});
			},
			Kind::Rules(lists) => {
				let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
				let named = lists.iter().find(|(key, id)| {
					let last = key.rsplit('.').next().unwrap_or(key);
					first.eq_ignore_ascii_case(last) || first.eq_ignore_ascii_case(id)
				});
				let (key, rule) = match named.filter(|_| !rest.trim().is_empty()) {
					Some((key, _)) => (*key, rest.trim()),
					None => match lists.last() {
						Some((key, _)) => (*key, text),
						None => return,
					},
				};
				let path: Vec<&str> = key.split('.').collect();
				if !self.has(setting, &path, &rule.into()) {
					self.write(row, setting, |file| file.push(&path, &rule.into()));
				}
			},
			Kind::Grants => {
				// `bash git push * ask`: what is asked for can have spaces.
				let words: Vec<&str> = text.split_whitespace().collect();
				let effects = ["allow", "ask", "deny"];
				let [action, resource @ .., effect] = words.as_slice() else {
					return wrong(self);
				};
				if resource.is_empty() || !effects.contains(effect) {
					return wrong(self);
				}
				let rule = serde_json::json!({
					"action": action, "resource": resource.join(" "), "effect": effect,
				});
				let path = setting.path("");
				self.write(row, setting, |file| file.push(&path, &rule));
			},
			_ => {
				let (name, value) = match (setting.kind, text.split_once('=')) {
					(Kind::Text | Kind::Code | Kind::Model | Kind::Number(_), None) => {
						return wrong(self);
					},
					(_, Some((name, value))) => (name.trim(), Some(value.trim())),
					(_, None) => (text, None),
				};
				if name.is_empty() || setting.variable() && name.contains(char::is_whitespace) {
					return wrong(self);
				}
				let folder = (setting.names == Names::Folders).then(|| full(name));
				let name = match &folder {
					None => name,
					Some(Some(folder)) => folder,
					Some(None) => {
						self.type_in(row, text);
						let why = tr!("settings.full_path").into_owned();
						self.failed = Some((row.to_owned(), why));
						return;
					},
				};
				let change = match (setting.kind, value) {
					(Kind::Switch(default), None) => (!default).into(),
					(Kind::Switch(_), Some(value)) => {
						value.parse::<bool>().map_or(Value::Null, Value::from)
					},
					(Kind::Choice(_, values), None) => {
						values.first().map_or(Value::Null, |(v, _)| (*v).into())
					},
					(_, value) => value.unwrap_or_default().into(),
				};
				match self.value(setting, &change) {
					Ok(value) if !value.is_null() => {
						let path = setting.path(name);
						self.write(row, setting, |file| file.set(&path, Some(&value)));
					},
					_ => wrong(self),
				}
			},
		}
	}

	/// Whether the list at `path` has `entry` already.
	fn has(&self, setting: &Setting, path: &[&str], entry: &Value) -> bool {
		self
			.target(setting)
			.and_then(|scope| self.held(scope))
			.and_then(|held| config::get(&held.values, path)?.as_array())
			.is_some_and(|entries| entries.contains(entry))
	}
}
