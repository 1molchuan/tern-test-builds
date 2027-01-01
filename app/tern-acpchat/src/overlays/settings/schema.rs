//! What the settings pages of an agent are made of.
//!
//! Each built-in agent has a table of its own ([`table`]): the pages its own
//! apps have, under their names, and on them the documented settings a chat
//! in Tern goes by. What an agent's terminal interface alone reads stays in
//! its file.
//!
//! The words are in the agent's locale file (`locales/settings-<agent>.toml`),
//! under its id and then those of here: `page_<id>` for a page, `sec_<id>` for
//! a section, `k_<id>` for a setting and `v_<id>` for a value, each with an
//! explanation under the same id and `_about`. What several agents call alike
//! is under `settings` instead, once ([`Words`]).
//!
//! A default is given only where the agent documents one for every version;
//! else the control offers the agent's own ([`Kind::Choice`]).

use serde_json::Value;
use stencil_acp::config::Scope;

use super::{agy, claude, codex, copilot, opencode, pi, vibe};

/// How a choice or presets setting renders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
	/// Segments when short, else a menu.
	#[default]
	Auto,
	/// Compact horizontal segments.
	Segmented,
	/// 2-column (1-column when narrow/phone) posture cards.
	Cards,
}

/// The settings of one agent.
#[derive(Debug)]
pub struct Table {
	/// Its pages, in the order of the navigation.
	pub pages:           &'static [Page],
	/// The navigation group that holds the MCP page (`""` for none).
	pub mcp_group:       &'static str,
	/// Settings shown at the top of the MCP page instead of a separate page.
	pub mcp_settings:    &'static [Setting],
	/// Page id that also surfaces quick-open links to the agent's
	/// instructions files (`CLAUDE.md` / `AGENTS.md`).
	pub instructions_on: &'static str,
	/// Concise scope notices displayed in the header scope bar (`note_<id>`).
	pub scope_notes:     &'static [(Scope, &'static str)],
	/// What goes under its version, on the page of updates.
	pub updates:         &'static [Setting],
	/// Keys of its older versions that it still goes by, each with the one that
	/// takes its place where a file has both. A `*` in both is the same name.
	pub older:           &'static [(&'static str, &'static str)],
}

/// A page of an agent's settings.
#[derive(Debug)]
pub struct Page {
	/// The id of its name; also its own.
	pub id:       &'static str,
	/// Navigation group key (`grp_<group>`).
	pub group:    &'static str,
	/// Legacy page ids accepted by `/settings <name>`.
	pub aliases:  &'static [&'static str],
	/// Its icon in the navigation.
	pub icon:     &'static str,
	/// Where the agent documents what is on it.
	pub docs:     &'static str,
	/// What is on it.
	pub sections: &'static [Section],
}

/// A titled part of a page.
#[derive(Debug)]
pub struct Section {
	/// The id of its title; empty where the page's own name says it.
	pub id:       &'static str,
	/// Its settings. Those of several entries ([`Setting::several`]) show as
	/// sections of their own.
	pub settings: &'static [Setting],
}

/// A setting with a control.
#[derive(Clone, Copy, Debug)]
pub struct Setting {
	/// Its key in the agent's file, dotted. A `*` in it stands for a name:
	/// each one there is an entry of its own. Empty for [`Kind::Presets`],
	/// which have several.
	pub key:   &'static str,
	/// The id of its name.
	pub id:    &'static str,
	/// How it is changed.
	pub kind:  Kind,
	/// Whose names stand for the `*` of its key.
	pub names: Names,
	/// An example of what to type for a new entry, or for its value.
	pub like:  &'static str,
	/// What a new list starts with, where the agent's own entries would go
	/// without it.
	pub seed:  &'static str,
	/// The files it takes effect from, a bit each ([`bit`]).
	from:      u8,
	/// Values that count in the user's own file alone.
	held:      &'static [&'static str],
	/// Values that don't count in the file a project shares.
	apart:     &'static [&'static str],
	/// Values that stand whichever file has them, the first over the next.
	/// Without one of them the last file counts, as for any setting.
	strict:    &'static [&'static str],
	/// Values that take a safeguard away, each with the id of the warning.
	risks:     &'static [(&'static str, &'static str)],
	/// How a choice or presets row renders.
	pub style: Style,
	/// Semantic tones (`ok`, `warn`, `bad`, `accent`) keyed by value/preset id.
	tones:     &'static [(&'static str, &'static str)],
	/// Short monospace metadata summaries keyed by value/preset id (shown on
	/// [`Style::Cards`]).
	metas:     &'static [(&'static str, &'static str)],
	/// A key that takes its place.
	pub gone:  Option<Gone>,
	/// The key of what the user can define besides its values, whose names it
	/// takes too, and no other; empty: any text goes.
	pub named: &'static str,
}

/// What takes a setting's place.
#[derive(Clone, Copy, Debug)]
pub struct Gone {
	/// Its key.
	pub key:  &'static str,
	/// The id of what to say then (`why_<id>`).
	pub why:  &'static str,
	/// Only in a file that has the key itself; one with neither, or a more
	/// specific one, still counts.
	pub here: bool,
}

/// How a setting is changed.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
	/// `true` or `false`, and which stands unset.
	Switch(bool),
	/// On unless this word is there (`disableAllHooks: true`), so the control
	/// shows it the other way round. A variable counts unless it says no
	/// ([`truthy`]).
	Unless(&'static str),
	/// On as long as nothing is there: a variable that turns it off whatever it
	/// says; written as this word.
	Absent(&'static str),
	/// On when this word is there, off unset.
	When(&'static str),
	/// One of several values, each with the id of its name, and the one that
	/// stands unset; without one the first choice is the agent's default,
	/// whatever it is. `true`, `false` and whole numbers are written as such,
	/// but in a variable; [`BLANK`] as an empty text.
	Choice(Option<&'static str>, &'static [(&'static str, &'static str)]),
	/// One of these values, or any other text; unset the agent's default
	/// stands.
	Open(&'static [(&'static str, &'static str)]),
	/// A whole number.
	Number(Number),
	/// Any words.
	Text,
	/// A path, an id or a command.
	Code,
	/// A model: one the session offers, or another by its id.
	Model,
	/// Any number of texts, an entry each.
	List,
	/// Rules in several lists, each list with the id of its name; a rule goes
	/// from one to another. A new one is added to the last unless its first
	/// word names another.
	Rules(&'static [(&'static str, &'static str)]),
	/// `OpenCode`'s rules, in one list whose order counts: objects of an
	/// `action`, a `resource` and the `effect`.
	Grants,
	/// Several settings set together under one name.
	Presets(&'static [Preset]),
	/// More than a control can hold: what is there in short, and its file.
	Raw,
}

/// The value that stands for an empty text, which means something else than
/// none (`attribution.commit`).
pub const BLANK: &str = "\u{1}blank";

/// The bounds of a [`Kind::Number`].
#[derive(Clone, Copy, Debug)]
pub struct Number {
	/// What stands unset, where the agent documents it.
	pub unset: Option<u32>,
	/// The least.
	pub from:  u32,
	/// The most.
	pub to:    u32,
	/// How far a step goes.
	pub step:  u32,
	/// The id of its unit (`unit_<id>`); empty for a bare number.
	pub unit:  &'static str,
}

impl Number {
	/// Whether steps get through its range; a wider one is typed.
	pub const fn steps(&self) -> bool {
		(self.to - self.from) / self.step <= 100
	}
}

/// Several settings set together ([`Kind::Presets`]).
#[derive(Clone, Copy, Debug)]
pub struct Preset {
	/// Its value, and the id of its name.
	pub id:   &'static str,
	/// The keys and what each is set to; empty: it is taken out.
	pub sets: &'static [(&'static str, &'static str)],
}

/// Whose names stand for the `*` of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Names {
	/// Those in the file, and what the user adds.
	Typed,
	/// The same of folders, by their full path.
	Folders,
	/// Those in the file and the session's models.
	Models,
	/// Those in the file and these.
	Known(&'static [&'static str]),
}

/// The bit of `scope` in [`Setting::from`]. The file `OPENCODE_CONFIG` names
/// is as good as the user's.
const fn bit(scope: Scope) -> u8 {
	match scope {
		Scope::User | Scope::Custom => 1,
		Scope::Project => 2,
		Scope::Local => 4,
	}
}

/// Setting `key`, named `id`, changed as `kind`.
pub const fn set(key: &'static str, id: &'static str, kind: Kind) -> Setting {
	Setting {
		key,
		id,
		kind,
		names: Names::Typed,
		like: "",
		seed: "",
		from: 7,
		held: &[],
		apart: &[],
		strict: &[],
		risks: &[],
		style: Style::Auto,
		tones: &[],
		metas: &[],
		gone: None,
		named: "",
	}
}

impl Setting {
	/// The agent goes by it in the user's own file alone.
	pub const fn users(mut self) -> Self {
		self.from = bit(Scope::User);
		self
	}

	/// The agent goes by it in a project's files alone.
	pub const fn projects(mut self) -> Self {
		self.from = bit(Scope::Project) | bit(Scope::Local);
		self
	}

	/// The agent does not go by it in the file a project shares.
	pub const fn unshared(mut self) -> Self {
		self.from = bit(Scope::User) | bit(Scope::Local);
		self
	}

	/// What to type looks like `example`.
	pub const fn like(mut self, example: &'static str) -> Self {
		self.like = example;
		self
	}

	/// A new list starts with `entry`.
	pub const fn seed(mut self, entry: &'static str) -> Self {
		self.seed = entry;
		self
	}

	/// `names` stand for the `*` of its key.
	pub const fn each(mut self, names: Names) -> Self {
		self.names = names;
		self
	}

	/// The agent takes `values` from the user's own file alone.
	pub const fn held(mut self, values: &'static [&'static str]) -> Self {
		self.held = values;
		self
	}

	/// The agent does not take `values` from the file a project shares.
	pub const fn apart(mut self, values: &'static [&'static str]) -> Self {
		self.apart = values;
		self
	}

	/// These values stand whichever file has them, the first over the next.
	pub const fn strictest(mut self, values: &'static [&'static str]) -> Self {
		self.strict = values;
		self
	}

	/// It takes the names under `key` too, and no other text.
	pub const fn named_in(mut self, key: &'static str) -> Self {
		self.named = key;
		self
	}

	/// These values take a safeguard away, each with the id of the warning.
	pub const fn risks(mut self, risks: &'static [(&'static str, &'static str)]) -> Self {
		self.risks = risks;
		self
	}

	/// Renders choices or presets as selectable posture cards.
	pub const fn cards(mut self) -> Self {
		self.style = Style::Cards;
		self
	}

	/// Renders choices as compact horizontal segments.
	pub const fn segmented(mut self) -> Self {
		self.style = Style::Segmented;
		self
	}

	/// Attaches semantic tones (`ok`, `warn`, `bad`, `accent`) to option values.
	pub const fn tones(mut self, tones: &'static [(&'static str, &'static str)]) -> Self {
		self.tones = tones;
		self
	}

	/// Attaches short monospace metadata summaries to card options.
	pub const fn metas(mut self, metas: &'static [(&'static str, &'static str)]) -> Self {
		self.metas = metas;
		self
	}

	/// Semantic tone for `value`, if declared.
	pub fn value_tone(&self, value: &str) -> Option<&'static str> {
		self
			.tones
			.iter()
			.find(|(v, _)| *v == value)
			.map(|(_, tone)| *tone)
	}

	/// Short monospace summary for `value`, if declared.
	pub fn value_meta(&self, value: &str) -> Option<&'static str> {
		self
			.metas
			.iter()
			.find(|(v, _)| *v == value)
			.map(|(_, meta)| *meta)
	}

	/// The agent leaves it out once any file has `key`; `why_<id>` says so.
	pub const fn unless(mut self, key: &'static str, id: &'static str) -> Self {
		self.gone = Some(Gone { key, why: id, here: false });
		self
	}

	/// The agent leaves it out of a file that has `key`; `why_<id>` says so.
	pub const fn unless_beside(mut self, key: &'static str, id: &'static str) -> Self {
		self.gone = Some(Gone { key, why: id, here: true });
		self
	}

	/// What tells it from the others of its table.
	pub const fn name(&self) -> &'static str {
		if self.key.is_empty() {
			self.id
		} else {
			self.key
		}
	}

	/// The parts of its key, `entry` for the `*` in it.
	pub fn path<'e>(&self, entry: &'e str) -> Vec<&'e str>
	where
		'static: 'e,
	{
		self
			.key
			.split('.')
			.map(|part| if part == "*" { entry } else { part })
			.collect()
	}

	/// The parts of the key its entries' names are under.
	pub fn above(&self) -> Vec<&'static str> {
		self
			.key
			.split('.')
			.take_while(|part| *part != "*")
			.collect()
	}

	/// Whether the user adds entries to it.
	pub fn grows(&self) -> bool {
		self.several() && matches!(self.names, Names::Typed | Names::Folders)
	}

	/// Whether it has any number of entries, a row each.
	pub fn several(&self) -> bool {
		self.key.contains('*') || matches!(self.kind, Kind::List | Kind::Rules(_) | Kind::Grants)
	}

	/// The keys it writes, for [`Kind::Presets`] and [`Kind::Rules`], else its
	/// own.
	pub fn keys(&self) -> Vec<&'static str> {
		match self.kind {
			Kind::Rules(lists) => lists.iter().map(|(key, _)| *key).collect(),
			Kind::Presets(presets) => {
				let mut keys = Vec::new();
				for (key, _) in presets.iter().flat_map(|preset| preset.sets) {
					if !keys.contains(key) {
						keys.push(*key);
					}
				}
				keys
			},
			_ => vec![self.key],
		}
	}

	/// Whether the agent goes by it in a file of `scope`.
	pub const fn applies(&self, scope: Scope) -> bool {
		self.from & bit(scope) != 0
	}

	/// The values to choose from in a file of `scope`, each with the id of its
	/// name.
	pub fn values(&self, scope: Scope) -> Vec<(&'static str, &'static str)> {
		let (Kind::Choice(_, values) | Kind::Open(values)) = self.kind else {
			return Vec::new();
		};
		values
			.iter()
			.filter(|(value, _)| self.counts(scope, value))
			.copied()
			.collect()
	}

	/// Whether the agent goes by `value` in a file of `scope`.
	pub fn counts(&self, scope: Scope, value: &str) -> bool {
		let users = bit(scope) == bit(Scope::User);
		self.applies(scope)
			&& (users || !self.held.contains(&value))
			&& (scope != Scope::Project || !self.apart.contains(&value))
	}

	/// The place of `value` among those that stand whichever file has them.
	pub fn strictness(&self, value: &str) -> Option<usize> {
		self.strict.iter().position(|strict| *strict == value)
	}

	/// The id of what to warn of where `value` takes a safeguard away.
	pub fn risk(&self, value: &str) -> Option<&'static str> {
		self
			.risks
			.iter()
			.find(|(risky, _)| *risky == value)
			.map(|(_, id)| *id)
	}

	/// Whether it is an environment variable, whose value is always text.
	pub fn variable(&self) -> bool {
		self.key.starts_with("env.")
	}

	/// `value` as the agent's file has it.
	pub fn written(&self, value: &str) -> Value {
		if value == BLANK {
			return "".into();
		}
		let text = matches!(self.kind, Kind::Text | Kind::Code | Kind::Model | Kind::Open(_));
		if !self.variable() && !text {
			if let Ok(on) = value.parse::<bool>() {
				return on.into();
			}
			if let Ok(number) = value.parse::<u32>() {
				return number.into();
			}
		}
		value.into()
	}
}

/// Whether variable `value` counts as set ([`Kind::Unless`], [`Kind::When`]).
pub fn truthy(value: &Value) -> bool {
	match value {
		Value::Bool(on) => *on,
		Value::Number(n) => n.as_f64() != Some(0.0),
		Value::String(s) => !matches!(s.trim(), "" | "0" | "false" | "no" | "off"),
		_ => false,
	}
}

/// The words of agent `.0`'s settings.
#[derive(Clone, Copy, Debug)]
pub struct Words(pub &'static str);

impl Words {
	/// The text `id`: the agent's own, else what several share.
	pub fn get(self, id: &str) -> Option<String> {
		[self.0, "settings"].into_iter().find_map(|whose| {
			let key = format!("{whose}.{id}");
			crate::i18n::has(&key).then(|| crate::i18n::t(&key).into_owned())
		})
	}

	/// The text `prefix_id`, or the id where nobody wrote one.
	pub fn name(self, prefix: &str, id: &str) -> String {
		self
			.get(&format!("{prefix}_{id}"))
			.unwrap_or_else(|| id.to_owned())
	}

	/// The explanation that goes with `prefix_id`.
	pub fn about(self, prefix: &str, id: &str) -> Option<String> {
		self.get(&format!("{prefix}_{id}_about"))
	}
}

/// The settings of built-in agent `agent`, and its words.
pub fn table(agent: &str) -> Option<(&'static Table, Words)> {
	Some(match agent {
		"claude" => (&claude::TABLE, Words("claude")),
		"codex" => (&codex::TABLE, Words("codex")),
		"copilot" => (&copilot::TABLE, Words("copilot")),
		"agy" => (&agy::TABLE, Words("agy")),
		"opencode" => (&opencode::TABLE, Words("opencode")),
		"vibe" => (&vibe::TABLE, Words("vibe")),
		"pi" => (&pi::TABLE, Words("pi")),
		_ => return None,
	})
}

impl Table {
	/// Every setting, those on the MCP and updates pages last.
	pub fn settings(&self) -> impl Iterator<Item = &'static Setting> + use<> {
		let pages = self.pages;
		let own = pages
			.iter()
			.flat_map(|page| page.sections)
			.flat_map(|section| section.settings);
		own.chain(self.mcp_settings).chain(self.updates)
	}

	/// Concise notice key (`note_<id>`) shown in the header scope bar for
	/// `scope`, when the agent restricts or gates that scope.
	pub fn scope_note(&self, scope: Scope) -> Option<&'static str> {
		self
			.scope_notes
			.iter()
			.find(|(s, _)| *s == scope)
			.map(|(_, id)| *id)
	}
}

#[cfg(test)]
mod tests {
	use std::collections::{HashMap, HashSet};

	use super::*;

	/// The agents with a table.
	const AGENTS: [&str; 7] = ["claude", "codex", "copilot", "agy", "opencode", "vibe", "pi"];

	/// Every text of every file, by its key: the languages it is in.
	fn texts() -> HashMap<String, Vec<String>> {
		let files = [
			include_str!("../../../locales/messages.toml"),
			include_str!("../../../locales/settings-claude.toml"),
			include_str!("../../../locales/settings-codex.toml"),
			include_str!("../../../locales/settings-copilot.toml"),
			include_str!("../../../locales/settings-agy.toml"),
			include_str!("../../../locales/settings-opencode.toml"),
			include_str!("../../../locales/settings-vibe.toml"),
			include_str!("../../../locales/settings-pi.toml"),
		];
		let mut texts: HashMap<String, Vec<String>> = HashMap::new();
		for file in files {
			let mut key = String::new();
			for line in file.lines() {
				if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
					name.clone_into(&mut key);
				} else if let Some((language, _)) = line.split_once(" = ") {
					texts
						.entry(key.clone())
						.or_default()
						.push(language.to_owned());
				}
			}
		}
		texts
	}

	/// The ids of the texts `table` needs, and of those it may have.
	fn needed(table: &Table) -> (Vec<String>, Vec<String>) {
		let (mut must, mut may) = (Vec::new(), Vec::new());
		for page in table.pages {
			must.push(format!("page_{}", page.id));
			may.push(format!("page_{}_about", page.id));
			if !page.group.is_empty() {
				must.push(format!("grp_{}", page.group));
			}
			for section in page
				.sections
				.iter()
				.filter(|section| !section.id.is_empty())
			{
				must.push(format!("sec_{}", section.id));
				may.push(format!("sec_{}_about", section.id));
			}
		}
		if !table.mcp_group.is_empty() {
			must.push(format!("grp_{}", table.mcp_group));
		}
		for (_, note) in table.scope_notes {
			must.push(format!("note_{note}"));
		}
		for setting in table.settings() {
			must.push(format!("k_{}", setting.id));
			must.push(format!("k_{}_about", setting.id));
			must.extend(setting.risks.iter().map(|(_, id)| format!("risk_{id}")));
			must.extend(setting.gone.map(|gone| format!("why_{}", gone.why)));
			let values: Vec<&str> = match setting.kind {
				Kind::Choice(_, values) | Kind::Open(values) => {
					values.iter().map(|(_, id)| *id).collect()
				},
				Kind::Rules(lists) => lists.iter().map(|(_, id)| *id).collect(),
				Kind::Presets(presets) => presets.iter().map(|preset| preset.id).collect(),
				_ => Vec::new(),
			};
			for id in values {
				must.push(format!("v_{id}"));
				may.push(format!("v_{id}_about"));
			}
			if let Kind::Number(number) = setting.kind
				&& !number.unit.is_empty()
			{
				must.push(format!("unit_{}", number.unit));
			}
		}
		(must, may)
	}

	#[test]
	fn every_word_of_the_tables_is_there_in_the_three_languages() {
		let texts = texts();
		for agent in AGENTS {
			let (table, words) = table(agent).expect("a table");
			for id in needed(table).0 {
				let found = [words.0, "settings"]
					.iter()
					.find_map(|whose| texts.get(&format!("{whose}.{id}")));
				let languages = found.unwrap_or_else(|| panic!("{agent} has no text {id}"));
				for language in ["en", "zh-Hans", "zh-Hant"] {
					assert!(languages.iter().any(|l| l == language), "{agent} {id}: no {language}");
				}
			}
		}
	}

	#[test]
	fn no_agent_keeps_words_no_table_uses() {
		let texts = texts();
		for agent in AGENTS {
			let (table, words) = table(agent).expect("a table");
			let (must, may) = needed(table);
			let known: HashSet<String> = must.into_iter().chain(may).collect();
			let prefix = format!("{}.", words.0);
			let stale: Vec<_> = texts
				.keys()
				.filter_map(|key| key.strip_prefix(&prefix))
				.filter(|id| !known.contains(*id))
				.collect();
			assert!(stale.is_empty(), "{agent}: {stale:?}");
		}
	}

	#[test]
	fn tables_are_sound() {
		for agent in AGENTS {
			let (table, _) = table(agent).expect("a table");
			let mut names = HashSet::new();
			let mut pages = HashSet::from(["overview", "session", "mcp", "updates", "files"]);
			for page in table.pages {
				assert!(pages.insert(page.id), "{agent}: two pages {}", page.id);
				assert!(page.docs.starts_with("https://"), "{agent}: {} has no docs", page.id);
				// Settings of several entries have titles of their own.
				let mut sections = page
					.sections
					.iter()
					.filter(|section| !section.id.is_empty());
				let dead = sections.find(|s| s.settings.iter().all(Setting::several));
				assert!(dead.is_none(), "{agent}: nothing shows the title of {dead:?}");
			}
			for setting in table.settings() {
				let name = setting.name();
				assert!(names.insert(name), "{agent}: {name} twice");
				assert!(!name.contains('/'), "{agent}: {name} would not tell its entries");
				assert_eq!(
					setting.key.is_empty(),
					matches!(setting.kind, Kind::Rules(_) | Kind::Presets(_)),
					"{agent}: {name}"
				);
				if let Kind::Choice(Some(default), values) = setting.kind {
					assert!(values.iter().any(|(v, _)| *v == default), "{agent}: {name} by default");
				}
				if let Kind::Number(n) = setting.kind {
					let within = n.unset.is_none_or(|unset| (n.from..=n.to).contains(&unset));
					assert!(n.from < n.to && n.step > 0 && within, "{agent}: {name}");
				}
				if setting.grows() {
					assert!(!setting.like.is_empty(), "{agent}: {name} shows no example");
				}
				let special = setting
					.held
					.iter()
					.chain(setting.apart)
					.chain(setting.strict);
				for value in special.chain(
					setting
						.risks
						.iter()
						.chain(setting.tones)
						.chain(setting.metas)
						.map(|(v, _)| v),
				) {
					let known = match setting.kind {
						Kind::Choice(_, values) | Kind::Open(values) => {
							values.iter().any(|(v, _)| v == value)
						},
						Kind::Presets(presets) => presets.iter().any(|p| p.id == *value),
						Kind::Unless(word) | Kind::When(word) if word == *value => true,
						_ => matches!(*value, "true" | "false"),
					};
					assert!(known, "{agent}: {name} has no value {value}");
				}
			}
		}
	}

	#[test]
	fn an_older_key_leads_to_one_of_the_table() {
		for agent in AGENTS {
			let (table, _) = table(agent).expect("a table");
			for (old, new) in table.older {
				let new = new.trim_end_matches(".*");
				let mut names = table.settings().flat_map(|setting| setting.keys());
				let known = names.any(|key| key == new || key.starts_with(&format!("{new}.")));
				assert!(known, "{agent}: {old} is no setting");
				assert_eq!(old.contains('*'), new.contains('*') || old.ends_with(".*"), "{old}");
			}
		}
	}

	#[test]
	fn a_project_offers_no_value_only_the_user_may_set() {
		let modes = &[("ask", "ask"), ("edits", "accept_edits"), ("all", "bypass")];
		let mode = set("mode", "mode", Kind::Choice(None, modes))
			.held(&["all"])
			.apart(&["edits"])
			.risks(&[("all", "unasked")]);
		assert_eq!(mode.values(Scope::User), modes);
		assert_eq!(mode.values(Scope::Local), modes[..2]);
		assert_eq!(mode.values(Scope::Project), modes[..1]);
		assert_eq!(mode.risk("all"), Some("unasked"));
		assert!(set("a", "a", Kind::Text).users().applies(Scope::Custom));
		assert!(!set("a", "a", Kind::Text).unshared().applies(Scope::Project));
	}

	#[test]
	fn values_are_written_as_the_agent_reads_them() {
		let choice = Kind::Choice(None, &[("true", "on"), ("notify", "notify"), ("3", "three")]);
		let written = |key, value: &str| set(key, "x", choice).written(value);
		assert_eq!(written("update", "true"), Value::Bool(true));
		assert_eq!(written("update", "notify"), Value::from("notify"));
		assert_eq!(written("update", "3"), Value::from(3));
		assert_eq!(written("env.X", "3"), Value::from("3"));
		assert_eq!(set("model", "x", Kind::Model).written("4"), Value::from("4"));
		assert_eq!(set("credit", "x", Kind::Open(&[])).written(BLANK), Value::from(""));
		let entry = set("env.*", "env", Kind::Text);
		assert_eq!(entry.path("A.B"), ["env", "A.B"]);
		assert_eq!(entry.above(), ["env"]);
	}
}
