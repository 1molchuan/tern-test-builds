//! `/settings`: the agent's files in Tern's editor, and the current
//! session's switches and pickers, on the same prefs page as omp uses.

use serde_json::Value;
use stencil_acp::{acp, catalog::Source};
use stencil_i18n::tr;
use stencil_os::user::Env;
use tern_sdk::{
	Key, Node,
	ui::{self, Control, PrefsRow, PrefsSection},
};

use super::panel::short;
use crate::{
	Launch,
	composer::Composer,
	config::{current_name, select_of},
	history::History,
	msg::Msg,
	overlay::{Action, Effect, Feed, Overlay, Step, msg},
	search,
};

mod files;

pub const KEY: &str = "settings";

/// A custom command can reuse a built-in id without sharing its files.
pub fn offers_files(launch: &Launch) -> bool {
	launch.agent.source == Source::BuiltIn && launch.open_file.is_some()
}

/// Let prefs draw short lists as segments. The menu button for longer
/// lists opens the existing picker, including groups and the model slider.
fn choice(value: &str, options: Vec<ui::ChoiceOption>) -> Control {
	Control::Choice { value: value.to_owned(), options, style: None, mono: None }
}

/// A session can report its model and mode outside `configOptions`.
pub fn session_rows(
	config: &[acp::SessionConfigOption],
	model: Option<&str>,
	mode: Option<&str>,
) -> Vec<PrefsRow> {
	use acp::SessionConfigOptionCategory::{Mode, Model};
	let mut rows = Vec::new();
	for (category, id, label, current) in [
		(Model, "model", "overlays_info.model", model),
		(Mode, "mode", "overlays_picker.title_modes", mode),
	] {
		if let Some(value) = current
			&& select_of(config, &category).is_none()
		{
			rows.push(PrefsRow {
				id: id.to_owned(),
				label: Some(tr!(label).into_owned()),
				control: Some(choice(value, Vec::new())),
				..PrefsRow::default()
			});
		}
	}
	let primary_model = select_of(config, &Model).map(|(option, _)| &option.id);
	for option in config {
		let is_model = primary_model == Some(&option.id);
		let control = match &option.kind {
			acp::SessionConfigKind::Boolean(b) => Control::Switch { on: b.current_value },
			acp::SessionConfigKind::Select(s) => match &s.options {
				acp::SessionConfigSelectOptions::Ungrouped(options)
					if !is_model && options.len() <= 4 =>
				{
					let labels = options
						.iter()
						.map(|o| ui::ChoiceOption {
							value:  o.value.0.to_string(),
							label:  Some(o.name.clone()),
							detail: None,
						})
						.collect();
					choice(&s.current_value.0, labels)
				},
				_ => choice(current_name(s).unwrap_or(&s.current_value.0), Vec::new()),
			},
			_ => continue,
		};
		rows.push(PrefsRow {
			id: if is_model {
				"model".to_owned()
			} else {
				format!("option:{}", option.id.0)
			},
			label: Some(option.name.clone()),
			hint: option.description.clone(),
			control: Some(control),
			..PrefsRow::default()
		});
	}
	rows
}

pub struct Settings {
	agent:    String,
	files:    Vec<files::File>,
	session:  Vec<PrefsRow>,
	query:    Composer,
	selected: Option<String>,
}

impl Settings {
	pub fn new(launch: &Launch, session: Vec<PrefsRow>) -> Option<Self> {
		let agent = &launch.agent;
		let files = if offers_files(launch) {
			files::paths(&agent.id, &launch.cwd, Env::current())
		} else {
			Vec::new()
		};
		if files.is_empty() && session.is_empty() {
			return None;
		}
		Some(Self {
			agent: agent.name.clone(),
			files,
			session,
			query: Composer::new(History::default()),
			selected: None,
		})
	}

	fn sections(&self) -> Vec<PrefsSection> {
		let files = self.files.iter().map(|file| PrefsRow {
			id: file.id.to_owned(),
			label: Some(
				tr!(match file.id {
					"user" => "settings.user",
					"local" => "settings.local",
					"custom" | "directory" => "settings.custom",
					_ => "settings.project",
				})
				.into_owned(),
			),
			hint: Some(short(&file.path)),
			control: Some(Control::Action {
				act:   None,
				label: Some(tr!("overlays_picker.verb_edit").into_owned()),
			}),
			..PrefsRow::default()
		});
		let query = self.query.text.to_lowercase();
		let mut sections = Vec::new();
		for (id, title, mut rows) in [
			("files", tr!("settings.files"), files.collect::<Vec<_>>()),
			("session", tr!("settings.session"), self.session.clone()),
		] {
			if !query.trim().is_empty() {
				rows.retain(|row| {
					let label = row.label.as_deref().unwrap_or_default();
					let hint = row.hint.as_deref().unwrap_or_default();
					let name = row.id.strip_prefix("option:").unwrap_or(&row.id);
					let text = format!("{title} {label} {hint} {name}").to_lowercase();
					query.split_whitespace().all(|word| text.contains(word))
				});
			}
			if !rows.is_empty() {
				sections.push(PrefsSection {
					id: Some(id.to_owned()),
					title: Some(title.into_owned()),
					page: Some(KEY.to_owned()),
					rows,
				});
			}
		}
		sections
	}

	fn activate(&self, id: &str, change: Option<&Value>) -> Step {
		if change.is_none()
			&& let Some(file) = self.files.iter().find(|file| file.id == id)
		{
			return Step::Finish(Effect::EditSettings(file.path.clone()));
		}
		let Some(row) = self.session.iter().find(|row| row.id == id) else {
			return Step::Stay;
		};
		let value = match (&row.control, change) {
			(Some(Control::Choice { .. }), None) => {
				return Step::Run(Effect::PickSetting(id.to_owned()));
			},
			(Some(Control::Switch { on }), None) => acp::SessionConfigOptionValue::boolean(!on),
			(Some(Control::Switch { .. }), Some(Value::Bool(on))) => {
				acp::SessionConfigOptionValue::boolean(*on)
			},
			(Some(Control::Choice { options, .. }), Some(Value::String(value)))
				if options.iter().any(|option| option.value == *value) =>
			{
				acp::SessionConfigOptionValue::value_id(acp::SessionConfigValueId::new(value.as_str()))
			},
			_ => return Step::Stay,
		};
		let Some(option) = id.strip_prefix("option:") else {
			return Step::Stay;
		};
		Step::Run(Effect::SetConfig { id: acp::SessionConfigId::new(option), value })
	}
}

impl Overlay for Settings {
	fn key(&self) -> &str {
		KEY
	}

	fn focus(&self, id: &str) -> Option<String> {
		Some(format!("{id}.search"))
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let search = ui::input()
			.key("search")
			.prop("slot", "search")
			.text(self.query.text.as_str())
			.cursor(self.query.cursor)
			.placeholder(tr!("settings.search").into_owned())
			.on_edit(|edit| msg(KEY, Action::Edit(edit.clone())))
			.on_undo(msg(KEY, Action::Undo));
		let mut page = ui::prefs()
			.key(KEY)
			.role("acp.settings")
			.title(tr!("overlays_picker.title_config").into_owned())
			.pages(vec![ui::PrefsPage {
				id: KEY.to_owned(),
				label: Some(self.agent.clone()),
				icon: Some("settings".into()),
				..ui::PrefsPage::default()
			}])
			.page(KEY)
			.query(self.query.text.as_str())
			.sections(self.sections())
			.child(search)
			.on_action("close", msg(KEY, Action::Act("close".into())))
			.on_action("page", msg(KEY, Action::Act("clear".into())))
			.on_action_with("edit", |action| {
				let id = action
					.value
					.as_ref()
					.and_then(|v| v.as_str())
					.unwrap_or_default();
				msg(KEY, Action::Activate(id.to_owned()))
			})
			.on_select(|id| msg(KEY, Action::Select(id.to_owned())))
			.on_activate(|id| msg(KEY, Action::Activate(id.to_owned())))
			.on_change(|change| {
				let id = change.item.clone().unwrap_or_default();
				msg(KEY, Action::Setting(id, change.value.clone()))
			});
		if let Some(id) = &self.selected {
			page = page.focus(id.as_str());
		}
		page.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") {
			if self.query.text.is_empty() {
				return Step::Close;
			}
			self.query.set("", None);
			self.selected = None;
			return Step::Stay;
		}
		let ids: Vec<_> = self
			.sections()
			.into_iter()
			.flat_map(|s| s.rows)
			.map(|r| r.id)
			.collect();
		let selected = self.selected.as_ref().filter(|s| ids.contains(s));
		if key.is("enter") {
			return selected
				.or_else(|| ids.first())
				.map_or(Step::Stay, |id| self.activate(id, None));
		}
		if let Some(id) = search::move_selection(key, &ids, selected.map(String::as_str)) {
			self.selected = Some(id);
		} else {
			self.query.key(key);
			self.selected = None;
		}
		Step::Stay
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Activate(id) => return self.activate(&id, None),
			Action::Setting(id, value) => return self.activate(&id, Some(&value)),
			Action::Select(id) => self.selected = Some(id),
			Action::Act(act) if act == "close" => return Step::Close,
			Action::Act(act) if act == "clear" => self.query.set("", None),
			Action::Edit(edit) => {
				self.query.edit(&edit);
				self.selected = None;
			},
			Action::Undo => self.query.undo(),
			_ => {},
		}
		Step::Stay
	}

	fn paste(&mut self, text: &str) -> bool {
		self.query.insert(text);
		self.selected = None;
		true
	}

	fn feed(&mut self, feed: Feed) {
		if let Feed::Settings(rows) = feed {
			self.session = rows;
		}
	}
}
