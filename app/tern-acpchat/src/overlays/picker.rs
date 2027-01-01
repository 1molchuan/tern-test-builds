//! Picker sheets over ACP data (← Hermes `models.tsx` / `sessions.tsx`): the
//! model switcher ([`models`]), stored sessions ([`sessions`]), the prompts
//! sent before ([`prompts`], Ctrl+R), what can be typed ([`commands`],
//! `/help`), and a config option's values, the session modes, every config
//! option (`/config`) and the agents ([`options`]). Typing searches; ↑/↓ move;
//! Enter picks; Esc closes.

use std::borrow::Cow;

use serde_json::{Map, Value, json};
use stencil_acp::acp;
use stencil_textbuf::fuzzy;
use tern_sdk::{Key, Node, ui};

use self::{commands::Commands, models::Models, sessions::Sessions};
use crate::{
	Target,
	msg::Msg,
	overlay::{Action, Effect, Feed, ModelChoice, Overlay, Step},
	overlays::help::Help,
	search,
};

mod commands;
mod models;
mod options;
/// The prompts sent before.
mod prompts;
mod sessions;
#[cfg(test)]
mod tests;

pub use self::{models::Known, sessions::Removal};

/// The key of the sessions picker (fed pages of `session/list`).
pub const SESSIONS: &str = "sessions";
/// The key of the model switcher.
pub const MODELS: &str = "models";
/// The key of the sheet of every option (`/config`).
pub const CONFIG: &str = "config";

/// What picking a row does.
#[derive(Clone, Debug)]
enum Pick {
	/// Sets option `.0` to `.1`.
	Value(acp::SessionConfigId, acp::SessionConfigOptionValue),
	/// Flips boolean option `.0` (now `.1`).
	Flip(acp::SessionConfigId, bool),
	/// Opens the values of a select option.
	Values(Box<acp::SessionConfigOption>),
	/// Opens the model switcher.
	Models,
	/// Opens the mode picker.
	Modes,
	/// Switches to a mode.
	Mode(acp::SessionModeId),
	/// Switches to Tern's synthetic Bypass mode for Antigravity.
	Bypass,
	/// Switches to a model (the model switcher).
	Model(ModelChoice),
	/// Opens a stored session in its folder, with its additional roots.
	Session(Box<acp::SessionInfo>),
	/// Leaves for another agent.
	Agent(Target),
	/// Puts this in the composer: a prompt sent before, or a command.
	Prompt(String),
	/// Nothing: the row only tells of something.
	Told,
	/// Has this model look at replies in precise mode; `None`: the agent's
	/// cheapest.
	Judge(Option<String>),
	/// The row that's already current: closes (the model switcher sets a
	/// level its slider moved to).
	Nothing,
}

/// One row.
struct Row {
	/// The picker item id.
	id:     String,
	/// Its label.
	label:  String,
	/// A second line or column.
	detail: Option<String>,
	/// The group it's listed under.
	group:  Option<String>,
	/// Its group leads the list, while searching too.
	top:    bool,
	/// Words a search finds it by besides its label and detail.
	search: String,
	/// Column facts (`when`).
	facts:  Map<String, Value>,
	/// Badges after the label.
	badges: Vec<Value>,
	/// The row's tooltip.
	title:  Option<String>,
	/// The agent's `_meta` on it (a model's).
	meta:   Option<acp::Meta>,
	/// The provider whose logo leads it (a model's).
	maker:  Option<String>,
	/// What picking it does.
	pick:   Pick,
}

impl Row {
	/// A row with only a label.
	fn new(id: impl Into<String>, label: impl Into<String>, pick: Pick) -> Self {
		Self {
			id: id.into(),
			label: label.into(),
			detail: None,
			group: None,
			top: false,
			search: String::new(),
			facts: Map::new(),
			badges: Vec::new(),
			title: None,
			meta: None,
			maker: None,
			pick,
		}
	}

	/// The mark leading the row, as omp's model rows have theirs.
	fn mark(&self) -> Option<Value> {
		self.maker.as_deref().map(mark)
	}

	/// Adds a second line or column.
	fn detail(mut self, detail: Option<String>) -> Self {
		self.detail = detail;
		self
	}
}

/// The mark of provider `maker`: its logo where Tern has one, else its first
/// letters.
fn mark(maker: &str) -> Value {
	let mut initials = maker.chars().filter(|c| c.is_alphanumeric()).take(2);
	let text: String = initials
		.next()
		.into_iter()
		.flat_map(char::to_uppercase)
		.chain(initials)
		.collect();
	json!({"text": text, "seed": maker, "icon": format!("provider:{maker}")})
}

/// The scope that lists part `part` alone, a provider's named as omp's are.
fn scope_of(part: &str) -> String {
	format!("provider:{part}")
}

/// What the rows are, for the parts only some pickers have.
enum Kind {
	/// Rows fixed at open.
	Plain,
	/// The stored sessions.
	Sessions(Box<Sessions>),
	/// The model switcher.
	Models(Box<Models>),
	/// The command reference.
	Commands(Box<Commands>),
}

/// A picker sheet.
pub struct Picker {
	/// The overlay key.
	key:         String,
	/// The heading.
	title:       String,
	/// The heading's icon.
	icon:        &'static str,
	/// What the rows are called.
	noun:        String,
	/// The search field's placeholder.
	placeholder: String,
	/// `rows` or `cards`.
	layout:      &'static str,
	/// `md` or `lg`.
	size:        &'static str,
	/// The primary action's label.
	verb:        &'static str,
	/// The fact columns.
	columns:     Vec<Value>,
	/// The rows.
	rows:        Vec<Row>,
	/// The current row's id.
	current:     Option<String>,
	/// The search.
	query:       String,
	/// The highlighted row's id.
	selected:    Option<String>,
	/// What the rows are.
	kind:        Kind,
	/// A failure to show instead of rows.
	error:       Option<String>,
	/// A short notice under the heading (a refused delete).
	notice:      Option<String>,
}

impl Picker {
	/// An empty picker.
	fn new(key: &str, title: impl Into<String>, icon: &'static str, noun: &'static str) -> Self {
		let noun = stencil_i18n::tr!(noun);
		Self {
			key: key.to_owned(),
			title: title.into(),
			icon,
			placeholder: stencil_i18n::tr!("overlays_picker.search", noun = &noun),
			noun: noun.into_owned(),
			layout: "rows",
			size: "lg",
			verb: "overlays_picker.verb_switch",
			columns: Vec::new(),
			rows: Vec::new(),
			current: None,
			query: String::new(),
			selected: None,
			kind: Kind::Plain,
			error: None,
			notice: None,
		}
	}

	/// Opens with `query` in its search field.
	pub fn searching(mut self, query: String) -> Self {
		self.query = query;
		self
	}

	/// Shows what `query` finds, the best of it highlighted; the row it opened
	/// on once nothing is asked.
	fn search(&mut self, query: String) {
		self.selected = self.current.clone().filter(|_| query.is_empty());
		self.query = query;
	}

	/// Marks row `id` current and highlights it.
	fn mark_current(&mut self, id: String) {
		self.selected = Some(id.clone());
		self.current = Some(id);
	}

	/// The action bar: the primary verb, the sessions' own actions and Close;
	/// none on the model switcher (Enter picks, Esc or the backdrop closes).
	fn actions(&self) -> Vec<Value> {
		let mut actions = vec![action("use", &["enter"], &stencil_i18n::tr!(self.verb))];
		actions[0]["primary"] = json!(true);
		match &self.kind {
			Kind::Models(_) => return Vec::new(),
			Kind::Sessions(sessions) => actions.extend(sessions.actions(self.selected.as_deref())),
			Kind::Commands(commands) => commands.actions(self.selected.as_deref(), &mut actions),
			Kind::Plain => {},
		}
		let mut close = action("close", &["esc"], &stencil_i18n::tr!("overlays_picker.close"));
		close["end"] = json!(true);
		actions.push(close);
		actions
	}

	/// The group row `row` shows under.
	fn group<'a>(&self, row: &'a Row) -> Option<Cow<'a, str>> {
		let searching = !self.query.is_empty();
		match &self.kind {
			Kind::Sessions(_) if searching && !row.top => {
				Some(stencil_i18n::tr!("overlays_picker.matches"))
			},
			Kind::Models(_) if searching => None,
			// The scope says it, and what a search finds is one list.
			Kind::Commands(commands) if searching || commands.scope.is_some() => None,
			_ => row.group.as_deref().map(Cow::Borrowed),
		}
	}

	/// The part of the list `row` is in: the provider of a model, what a
	/// command is for.
	fn part<'r>(&self, row: &'r Row) -> Option<&'r str> {
		match self.kind {
			Kind::Models(_) => row.maker.as_deref(),
			Kind::Commands(_) => row.group.as_deref(),
			_ => None,
		}
	}

	/// The parts of the list, as it first comes to each, and how many rows
	/// each has: its scopes, once there are two.
	fn parts(&self) -> Vec<(&str, usize)> {
		let mut parts: Vec<(&str, usize)> = Vec::new();
		for part in self.rows.iter().filter_map(|row| self.part(row)) {
			match parts.iter_mut().find(|(known, _)| *known == part) {
				Some((_, count)) => *count += 1,
				None => parts.push((part, 1)),
			}
		}
		if parts.len() < 2 {
			parts.clear();
		}
		parts
	}

	/// The part that shows alone, while the list still has it.
	fn scope(&self) -> Option<&str> {
		let scope = match &self.kind {
			Kind::Models(models) => models.scope.as_deref(),
			Kind::Commands(commands) => commands.scope.as_deref(),
			_ => None,
		}?;
		let listed = self.parts().iter().any(|(part, _)| *part == scope);
		listed.then_some(scope)
	}

	/// Shows part `to` alone, or all of them.
	fn narrow(&mut self, to: Option<String>) {
		match &mut self.kind {
			Kind::Models(models) => models.scope = to,
			Kind::Commands(commands) => commands.scope = to,
			_ => {},
		}
	}

	/// Shows the part of scope `id` alone; all of them when it is the one
	/// showing or names none.
	fn set_scope(&mut self, id: &str) {
		let to = self
			.parts()
			.iter()
			.find(|(part, _)| scope_of(part) == id)
			.map(|(part, _)| (*part).to_owned())
			.filter(|part| self.scope() != Some(part));
		self.narrow(to);
	}

	/// Tab and ⇧Tab: the next part of the list alone, or the one before, then
	/// each switch at the model switcher's foot; every part between the last
	/// and the first.
	fn step_part(&mut self, back: bool) {
		let parts: Vec<String> = self
			.parts()
			.iter()
			.map(|(part, _)| (*part).to_owned())
			.collect();
		let scope = self.scope().map(str::to_owned);
		let (toggles, held) = match &self.kind {
			Kind::Models(models) => (models.toggle_ids(), models.held.clone()),
			_ => (Vec::new(), None),
		};
		// Every part, each one, each switch.
		let stops = 1 + parts.len() + toggles.len();
		let at = match held.and_then(|held| toggles.iter().position(|id| *id == held)) {
			Some(at) => 1 + parts.len() + at,
			None => scope
				.and_then(|scope| parts.iter().position(|part| *part == scope))
				.map_or(0, |at| at + 1),
		};
		let to = (at + if back { stops - 1 } else { 1 }) % stops;
		let held = to.checked_sub(1 + parts.len());
		if held.is_none() {
			self.narrow(to.checked_sub(1).map(|at| parts[at].clone()));
		}
		if let Kind::Models(models) = &mut self.kind {
			models.held = held.map(|at| toggles[at].clone());
		}
	}

	/// A key while a switch of the model switcher has them: ←/→ go to the one
	/// beside it, Space and Enter press it. Any other gives them back to the
	/// list.
	fn toggle_key(&mut self, key: &Key) -> Option<Step> {
		let Kind::Models(models) = &mut self.kind else {
			return None;
		};
		let held = models.held.clone()?;
		if key.is("enter") || key.is("space") || key.typed() == Some(" ") {
			return Some(models.press(&held));
		}
		if key.is("left") || key.is("right") {
			let ids = models.toggle_ids();
			let at = ids.iter().position(|id| *id == held)?;
			let to = if key.is("left") {
				at.checked_sub(1)
			} else {
				Some(at + 1)
			};
			models.held = to.and_then(|at| ids.get(at)).cloned().or(Some(held));
			return Some(Step::Stay);
		}
		if !key.is("tab") && !key.is("shift+tab") {
			models.held = None;
		}
		None
	}

	/// The ids shown, in order, the `order` prop (groups and ids) and the
	/// search's hits.
	fn shown(&self) -> (Vec<String>, Vec<Value>, Map<String, Value>) {
		let scope = self.scope();
		let rows = self
			.rows
			.iter()
			.filter(|row| scope.is_none_or(|scope| self.part(row) == Some(scope)));
		let ranked = if matches!(self.kind, Kind::Commands(_)) {
			commands::found(rows, &self.query)
		} else {
			let haystacks = rows.map(|r| {
				(r, format!("{} {} {}", r.label, r.detail.as_deref().unwrap_or_default(), r.search))
			});
			let hits = fuzzy::rank(haystacks, &self.query, |(_, text)| text.as_str()).into_iter();
			hits
				.map(|hit| fuzzy::Ranked { item: hit.item.0, hits: hit.hits })
				.collect()
		};
		let mut ids = Vec::new();
		let mut order = Vec::new();
		let mut hits = Map::new();
		let mut groups: Vec<(Cow<'_, str>, bool, Vec<String>)> = Vec::new();
		for hit in &ranked {
			let row = hit.item;
			if !hit.hits.is_empty() {
				hits.insert(row.id.clone(), json!(search::hit_runs(&row.label, &hit.hits)));
			}
			if let Some(g) = self.group(row) {
				match groups.iter_mut().find(|(name, ..)| *name == g) {
					Some((_, _, list)) => list.push(row.id.clone()),
					None => groups.push((g, row.top, vec![row.id.clone()])),
				}
			} else {
				ids.push(row.id.clone());
				order.push(Value::String(row.id.clone()));
			}
		}
		groups.sort_by_key(|(_, top, _)| !top);
		for (group, _, list) in groups {
			order.push(json!({"group": group, "label": group, "count": list.len()}));
			for id in list {
				order.push(Value::String(id.clone()));
				ids.push(id);
			}
		}
		(ids, order, hits)
	}

	/// The highlighted row, kept among the shown ones.
	fn selection(&self, shown: &[String]) -> Option<String> {
		self
			.selected
			.clone()
			.filter(|s| shown.contains(s))
			.or_else(|| shown.first().cloned())
	}

	/// Row `id`.
	fn row(&self, id: Option<&str>) -> Option<&Row> {
		let id = id?;
		self.rows.iter().find(|r| r.id == id)
	}

	/// Picks row `id`.
	fn pick(&mut self, id: Option<&str>) -> Step {
		let id = id.filter(|id| match &self.kind {
			Kind::Sessions(sessions) => !sessions.leaving(id),
			_ => true,
		});
		let Some(row) = id.and_then(|id| self.rows.iter_mut().find(|r| r.id == id)) else {
			return Step::Stay;
		};
		match row.pick.clone() {
			Pick::Value(id, value) => Step::Finish(Effect::SetConfig { id, value }),
			// The row follows the option ([`Feed::Config`]).
			Pick::Flip(id, on) => {
				let value = acp::SessionConfigOptionValue::boolean(!on);
				Step::Run(Effect::SetConfig { id, value })
			},
			Pick::Values(option) => match Self::values(&option) {
				Some(values) => Step::Run(Effect::Open(Box::new(values))),
				None => Step::Stay,
			},
			Pick::Models => Step::Run(Effect::PickModel),
			Pick::Modes => Step::Run(Effect::PickMode),
			Pick::Mode(mode) => Step::Finish(Effect::SetMode(mode)),
			Pick::Bypass => Step::Finish(Effect::SetBypass),
			Pick::Model(model) => {
				let effort = match &self.kind {
					Kind::Models(models) => models.moved(self.row(id)),
					_ => None,
				};
				Step::Finish(Effect::SwitchModel { model, effort })
			},
			Pick::Session(info) if self.current.as_deref() == Some(&*info.session_id.0) => Step::Close,
			Pick::Session(info) => Step::Finish(Effect::Load {
				id:       info.session_id,
				cwd:      (!info.cwd.is_empty()).then_some(info.cwd),
				add_dirs: info.additional_directories,
				// The name given in Tern before the agent's own; only a named
				// row is searched by the other.
				title:    if row.search.is_empty() {
					info.title.filter(|title| !title.trim().is_empty())
				} else {
					Some(row.label.clone())
				},
			}),
			Pick::Agent(target) => Step::Finish(Effect::Switch(target)),
			Pick::Prompt(text) => Step::Finish(Effect::Draft(text)),
			Pick::Judge(model) => Step::Finish(Effect::Judge(model)),
			Pick::Told => Step::Stay,
			Pick::Nothing => self.keep_level(),
		}
	}

	/// Esc: closes, or at startup starts a new session; on the current model
	/// the switcher keeps the level its slider moved to (as omp's does).
	fn dismiss(&self) -> Step {
		match &self.kind {
			Kind::Sessions(sessions) if sessions.start => Step::Finish(Effect::NewSession),
			_ if self.selected == self.current => self.keep_level(),
			_ => Step::Close,
		}
	}
}

/// An action bar entry.
fn action(id: &str, keys: &[&str], label: &str) -> Value {
	json!({"id": id, "keys": keys, "label": label})
}

/// How long before `now` something was, as omp's lists say it (`25m`, `2h`).
fn ago(at: jiff::Timestamp, now: jiff::Timestamp) -> String {
	stencil_time::ago(now.as_second(), at.as_second(), stencil_time::Format {
		rounding: stencil_time::Rounding::Nearest,
		..stencil_time::Format::COMPACT
	})
}

/// Today / Yesterday / This week / Earlier, by local calendar day.
fn day(at: jiff::Timestamp, now: jiff::Timestamp) -> Cow<'static, str> {
	let zone = jiff::tz::TimeZone::system();
	let today = now.to_zoned(zone.clone()).date();
	let then = at.to_zoned(zone).date();
	let days = (today - then).get_days();
	match days {
		..=0 => stencil_i18n::tr!("overlays_picker.day_today"),
		1 => stencil_i18n::tr!("overlays_picker.day_yesterday"),
		2..=6 => stencil_i18n::tr!("overlays_picker.day_this_week"),
		_ => stencil_i18n::tr!("overlays_picker.day_earlier"),
	}
}

/// A fact on a card about the highlighted row: its name, then `value`.
fn fact(name: &'static str, value: impl Into<Value>) -> Value {
	json!({"k": [{"t": stencil_i18n::tr!(name), "s": "muted"}], "v": value.into()})
}

/// `at` as a row's tooltip says it, in local time.
fn stamp(at: jiff::Timestamp) -> String {
	at.to_zoned(jiff::tz::TimeZone::system())
		.strftime("%Y-%m-%d %H:%M")
		.to_string()
}

impl Overlay for Picker {
	fn key(&self) -> &str {
		&self.key
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let (shown, order, hits) = self.shown();
		let selected = self.selection(&shown);
		let items: Vec<Value> = self
			.rows
			.iter()
			.map(|r| {
				let mut item = json!({"id": r.id, "label": r.label});
				if let Some(detail) = &r.detail {
					item["detail"] = json!(detail);
				}
				if !r.facts.is_empty() {
					item["facts"] = Value::Object(r.facts.clone());
				}
				if !r.badges.is_empty() {
					item["badges"] = json!(r.badges);
				}
				if let Some(mark) = r.mark() {
					item["mark"] = mark;
				}
				if let Some(title) = &r.title {
					item["title"] = json!(title);
				}
				match &self.kind {
					Kind::Sessions(sessions) if sessions.leaving(&r.id) => {
						let text = sessions.removing();
						item["badges"] = json!([{"text": text, "tone": "warning"}]);
						item["disabled"] = json!(text);
					},
					Kind::Commands(commands) => {
						if let Some(why) = commands.refusal(&r.id) {
							item["disabled"] = json!(why);
						}
					},
					_ => {},
				}
				item
			})
			.collect();
		let loading = matches!(&self.kind, Kind::Sessions(sessions) if sessions.loading);
		let state = if self.error.is_some() {
			"error"
		} else if loading && self.rows.is_empty() {
			"loading"
		} else {
			"ready"
		};
		let key = self.key.clone();
		let on = move |action: Action| Msg::Overlay(key.clone(), action);
		let (select, activate) = (on.clone(), on.clone());
		let mut picker = ui::picker()
			.key(self.key.as_str())
			.prop("icon", self.icon)
			.prop("noun", self.noun.as_str())
			.prop("placeholder", &self.placeholder)
			.prop("layout", self.layout)
			.prop("size", self.size)
			.prop("state", state)
			.prop("items", items)
			.prop("order", order)
			.prop("hits", hits)
			.prop("columns", &self.columns)
			.prop("query", &self.query)
			.prop("current", self.current.iter().collect::<Vec<_>>())
			.prop("total", self.rows.len())
			.prop("actions", Value::Array(self.actions()))
			.on_select(move |item| select(Action::Select(item.to_owned())))
			.on_activate(move |item| activate(Action::Activate(item.to_owned())));
		// Only the kind's own: `scope` is an action of the sessions', and where
		// the parts of the others' lists are pressed.
		let own = match self.kind {
			Kind::Sessions(_) => sessions::ACTS,
			Kind::Commands(_) => &["shortcuts"],
			_ => &[],
		};
		for act in ["use", "close", "clear", "retry"].iter().chain(own) {
			let on = on.clone();
			picker = picker.on_action_with(*act, move |a| on(Action::Act(a.act.clone())));
		}
		let scoped = on.clone();
		picker =
			match &self.kind {
				Kind::Models(models) => {
					let row = self.row(selected.as_deref());
					match models.level(row) {
						Some(level) => {
							let on = on.clone();
							picker = picker
								.prop("level", level)
								.on_action_with("level", move |a| {
									let step = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
									on(Action::Level(step.to_owned()))
								});
						},
						// No slider for a model without levels, but the prop stays: a
						// phone draws omp's own thinking stops, which do nothing
						// here, in a models sheet without one.
						None => picker = picker.prop("level", json!({"steps": []})),
					}
					let toggles = models.switches();
					if !toggles.is_empty() {
						picker = picker
							.prop("toggles", toggles)
							.on_action_with("toggle", move |a| {
								let id = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
								on(Action::Toggle(id.to_owned()))
							});
					}
					if let Some(held) = &models.held {
						picker = picker.prop("focus", "toggles").prop("toggle", held);
					}
					let makers = self.parts();
					if !makers.is_empty() {
						let scopes: Vec<Value> = makers
							.iter()
							.map(|(maker, count)| {
								json!({
									"id": scope_of(maker),
									"label": maker,
									"mark": mark(maker),
									"count": count,
								})
							})
							.collect();
						let active = self.scope().map_or_else(|| "all".to_owned(), scope_of);
						picker = picker
							.prop("scopes", scopes)
							.prop("scope", active)
							.prop("scopeStyle", "rail")
							.on_action_with("scope", move |a| {
								let id = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
								scoped(Action::Scope(id.to_owned()))
							});
					}
					picker
						.prop("anchor", "composer")
						.prop("search", "list")
						.prop("density", "snug")
						.prop("preview", "aside")
						.children(row.map_or_default(|row| {
							models.about(row, self.current.as_ref() == Some(&row.id))
						}))
				},
				Kind::Commands(commands) => {
					let parts = self.parts();
					if !parts.is_empty() {
						let all = json!({
							"id": "all",
							"label": stencil_i18n::tr!("overlays_picker.all_models"),
							"icon": "list",
							"count": self.rows.len(),
						});
						let scopes = parts.iter().map(|(part, count)| {
							json!({
								"id": scope_of(part),
								"label": part,
								"icon": commands::icon(part),
								"count": count,
							})
						});
						let scopes: Vec<Value> = std::iter::once(all).chain(scopes).collect();
						let active = self.scope().map_or_else(|| "all".to_owned(), scope_of);
						picker = picker
							.prop("scopes", scopes)
							.prop("scope", active)
							.on_action_with("scope", move |a| {
								let id = a.value.as_ref().and_then(Value::as_str).unwrap_or_default();
								scoped(Action::Scope(id.to_owned()))
							});
					}
					picker.prop("title", &self.title).children(
						self
							.row(selected.as_deref())
							.map_or_default(|row| commands.about(row)),
					)
				},
				Kind::Sessions(sessions) => picker
					.role("omp.picker.sessions")
					.prop("title", &self.title)
					.prop("confirm", sessions.confirmation(&self.rows))
					.children(
						self
							.row(selected.as_deref())
							.map_or_default(|row| sessions.about(row)),
					),
				Kind::Plain => picker.prop("title", &self.title).prop("preview", "none"),
			};
		let empty = if let Kind::Sessions(sessions) = &self.kind {
			sessions.empty(&self.noun)
		} else {
			stencil_i18n::tr!("overlays_picker.empty", noun = self.noun.as_str())
		};
		picker = picker.prop("empty", empty);
		if let Some(selected) = selected {
			picker = picker.prop("selected", selected);
		}
		if let Some(error) = &self.error {
			picker = picker.prop("message", error);
		}
		if let Some(notice) = &self.notice {
			picker = picker.prop("subtitle", notice);
		}
		picker.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		let (shown, ..) = self.shown();
		self.selected = self.selection(&shown);
		self.notice = None;
		if let Some(step) = self.session_key(key).or_else(|| self.toggle_key(key)) {
			return step;
		}
		if key.is("escape") {
			return self.dismiss();
		}
		if key.is("enter") {
			let selected = self.selected.clone();
			return self.pick(selected.as_deref());
		}
		// ←/→ step the thinking slider: the search has no caret to move.
		if matches!(self.kind, Kind::Models(_)) && (key.is("left") || key.is("right")) {
			self.step_level(if key.is("left") { -1 } else { 1 });
			return Step::Stay;
		}
		if matches!(self.kind, Kind::Models(_) | Kind::Commands(_))
			&& (key.is("tab") || key.is("shift+tab"))
		{
			self.step_part(key.shift);
			return Step::Stay;
		}
		if matches!(self.kind, Kind::Commands(_)) && self.query.is_empty() && key.typed() == Some("?")
		{
			return Step::Finish(Effect::Open(Box::new(Help)));
		}
		if let Some(to) = search::move_selection(key, &shown, self.selected.as_deref()) {
			self.selected = Some(to);
			return self.more(&shown);
		}
		if let Some(query) = search::edit_query(key, &self.query)
			&& query != self.query
		{
			self.search(query);
		}
		Step::Stay
	}

	fn action(&mut self, action: Action) -> Step {
		// A press elsewhere takes the keys from the switch that had them.
		if let (Kind::Models(models), Action::Select(_) | Action::Level(_) | Action::Toggle(_)) =
			(&mut self.kind, &action)
		{
			models.held = None;
		}
		match action {
			Action::Select(item) => {
				self.selected = Some(item);
				let (shown, ..) = self.shown();
				self.more(&shown)
			},
			Action::Activate(item) => self.pick(Some(&item)),
			Action::Act(act) => match act.as_str() {
				"use" => {
					let selected = self.selected.clone();
					self.pick(selected.as_deref())
				},
				"close" => self.dismiss(),
				"clear" => {
					self.search(String::new());
					Step::Stay
				},
				"shortcuts" => Step::Finish(Effect::Open(Box::new(Help))),
				act => self.session_act(act),
			},
			Action::Level(step) => {
				if let Kind::Models(models) = &mut self.kind {
					models.set_level(step);
				}
				Step::Stay
			},
			Action::Toggle(id) => match &self.kind {
				Kind::Models(models) => models.press(&id),
				_ => Step::Stay,
			},
			Action::Scope(id) => {
				self.set_scope(&id);
				Step::Stay
			},
			_ => Step::Stay,
		}
	}

	fn feed(&mut self, feed: Feed) {
		match feed {
			Feed::Models(known) => self.inform(&known),
			Feed::Config(config, bypass) => match &mut self.kind {
				Kind::Models(models) => models.refresh(&config),
				_ => self.rows = Self::config(&config, bypass).rows,
			},
			feed => self.session_feed(feed),
		}
	}
}
