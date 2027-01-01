//! The pickers' behavior.

use std::path::{Path, PathBuf};

use stencil_acp::ext::legacy;

use super::{sessions::folder_label, *};
use crate::{
	history::Sent,
	overlay::Scope,
	overlays::completion::Command,
	sessions::marks::{Change, Mark, Pinned},
};

/// A deletable sessions picker on `s1` fed `s1` and `s2`.
fn sessions() -> Picker {
	let mut picker =
		Picker::sessions(Some("s1")).removable(Removal::Delete, "This removes the session.");
	let list = ["s1", "s2"]
		.iter()
		.map(|id| {
			serde_json::from_value(json!({"sessionId": id, "cwd": "/tmp", "title": id}))
				.expect("a valid session")
		})
		.collect();
	picker.feed(Feed::Sessions { list, next: None });
	picker
}

/// What `picker` gives the composer for `key`.
fn drafted(picker: &mut Picker, key: &str) -> Option<String> {
	match picker.key_press(&Key::named(key)) {
		Step::Finish(Effect::Draft(text)) => Some(text),
		_ => None,
	}
}

/// The state of a sessions picker.
fn state(picker: &mut Picker) -> &mut Sessions {
	picker.listed().expect("a sessions picker")
}

/// Types `text` in `picker`'s search.
fn search_for(picker: &mut Picker, text: &str) {
	for c in text.chars() {
		let key = Key::named(c.to_string());
		picker.key_press(&Key { text: Some(c.into()), ..key });
	}
}

/// The ids and group labels `picker` shows, in order.
fn listed(picker: &Picker) -> Vec<String> {
	let (_, order, _) = picker.shown();
	order
		.iter()
		.map(|entry| match entry {
			Value::String(id) => id.clone(),
			group => format!("[{}]", group["label"].as_str().unwrap_or_default()),
		})
		.collect()
}

/// `text` sent `ago` seconds before [`NOW`] in `cwd`.
fn sent(text: &str, ago: i64, cwd: &str) -> Sent {
	Sent { text: text.into(), at: Some(NOW - ago), cwd: Some(cwd.into()) }
}

const NOW: i64 = 1_798_000_000;

#[test]
fn ctrl_r_lists_each_prompt_once_newest_first_and_finds_it_by_folder_and_day() {
	const DAY: i64 = 86_400;
	let history = [
		sent("fix the test", 5 * DAY, "/work/app"),
		sent("two\nlines", 4 * DAY, "/work/lib"),
		sent("fix the test", DAY, "/work/app"),
		Sent { text: "explain".into(), at: None, cwd: None },
	];
	let open = || Picker::prompts(&history, jiff::Timestamp::from_second(NOW).unwrap());
	let mut picker = open();
	let labels: Vec<_> = picker.rows.iter().map(|r| r.label.as_str()).collect();
	assert_eq!(labels, ["explain", "fix the test", "two lines"]);
	assert_eq!(picker.rows[1].facts["when"], "1d");
	assert_eq!(drafted(&mut picker, "enter").as_deref(), Some("explain"));
	// The pick keeps the prompt's own newlines.
	for query in ["lines", "work/lib"] {
		let mut picker = open();
		search_for(&mut picker, query);
		assert_eq!(drafted(&mut picker, "enter").as_deref(), Some("two\nlines"), "{query}");
	}
	let mut picker = open();
	search_for(&mut picker, "yesterday");
	assert_eq!(drafted(&mut picker, "enter").as_deref(), Some("fix the test"));
}

#[test]
fn backspace_confirms_then_deletes_and_the_feed_removes_the_row() {
	let mut picker = sessions();
	assert!(matches!(picker.key_press(&Key::named("backspace")), Step::Stay));
	assert_eq!(state(&mut picker).confirm.as_deref(), Some("s2"));
	assert!(matches!(picker.key_press(&Key::named("n")), Step::Stay));
	assert_eq!(state(&mut picker).confirm, None);
	picker.key_press(&Key::named("backspace"));
	match picker.key_press(&Key::named("y")) {
		Step::Run(Effect::DeleteSession(id)) => assert_eq!(&*id.0, "s2"),
		_ => panic!("y confirms the delete"),
	}
	picker.feed(Feed::Deleted(acp::SessionId::new("s2")));
	assert_eq!(
		picker
			.rows
			.iter()
			.map(|r| r.id.as_str())
			.collect::<Vec<_>>(),
		["s1"]
	);
	assert_eq!(picker.selected.as_deref(), Some("s1"));
}

#[test]
fn the_delete_key_asks_like_backspace() {
	let mut picker = sessions();
	assert!(matches!(picker.key_press(&Key::named("delete")), Step::Stay));
	assert_eq!(state(&mut picker).confirm.as_deref(), Some("s2"));
}

#[test]
fn a_row_being_deleted_cannot_be_opened_or_deleted_again() {
	let mut picker = sessions();
	picker.key_press(&Key::named("backspace"));
	assert!(matches!(picker.key_press(&Key::named("y")), Step::Run(Effect::DeleteSession(_))));
	assert_eq!(picker.selected.as_deref(), Some("s2"));
	assert!(matches!(picker.key_press(&Key::named("enter")), Step::Stay));
	assert!(matches!(picker.action(Action::Activate("s2".into())), Step::Stay));
	assert!(matches!(picker.action(Action::Act("use".into())), Step::Stay));
	picker.key_press(&Key::named("backspace"));
	assert_eq!(state(&mut picker).confirm, None, "no second delete while one is pending");
	picker.feed(Feed::Failed("denied".into()));
	assert!(!state(&mut picker).leaving("s2"), "a failure lifts the guard");
	picker.feed(Feed::Deleted(acp::SessionId::new("s2")));
	assert!(picker.rows.iter().all(|r| r.id != "s2"));
}

#[test]
fn a_legacy_model_is_picked_through_set_model() {
	let models = legacy::Models {
		current:   "gemini-2.5-pro".into(),
		available: vec![
			legacy::Model {
				id:          "gemini-2.5-pro".into(),
				name:        "Gemini 2.5 Pro".into(),
				description: None,
			},
			legacy::Model {
				id:          "gemini-2.5-flash".into(),
				name:        "Gemini 2.5 Flash".into(),
				description: Some("Fast".into()),
			},
		],
	};
	let mut picker = Picker::legacy_models(&models, None);
	assert_eq!(picker.current.as_deref(), Some("gemini-2.5-pro"));
	assert_eq!(picker.selected.as_deref(), Some("gemini-2.5-pro"));
	assert!(
		matches!(picker.key_press(&Key::named("enter")), Step::Close),
		"the current model closes"
	);
	let mut picker = Picker::legacy_models(&models, None);
	picker.key_press(&Key::named("down"));
	match picker.key_press(&Key::named("enter")) {
		Step::Finish(Effect::SwitchModel { model: ModelChoice::Legacy(id), effort: None }) => {
			assert_eq!(id, "gemini-2.5-flash");
		},
		_ => panic!("Enter sets the highlighted model"),
	}
}

/// A legacy model list of `ids`, the first current.
fn models_of(ids: &[&str]) -> legacy::Models {
	legacy::Models {
		current:   ids[0].into(),
		available: ids
			.iter()
			.map(|id| legacy::Model {
				id:          (*id).into(),
				name:        (*id).into(),
				description: None,
			})
			.collect(),
	}
}

/// The model switcher of `agent` over `ids`.
fn switcher_of(agent: &str, ids: &[&str]) -> Picker {
	let known = Known { agent: agent.into(), ..Known::default() };
	Picker::legacy_models(&models_of(ids), None).informed(&known)
}

#[test]
fn a_models_row_leads_with_the_logo_of_whoever_makes_it() {
	let logos = |agent: &str, ids: &[&str]| {
		let logo = |row: &Row| Some(row.mark()?["icon"].as_str()?.to_owned());
		let picker = switcher_of(agent, ids);
		picker.rows.iter().map(logo).collect::<Vec<_>>()
	};
	let of = |makers: &[&str]| {
		let logo = |maker: &&str| Some(format!("provider:{maker}"));
		makers.iter().map(logo).collect::<Vec<_>>()
	};
	// Each built-in agent's models, named as it names them.
	// Claude Code's aliases name no maker: Anthropic's. Pointed at another
	// API, its models are whoever's they say.
	assert_eq!(
		logos("claude", &["default", "mythos-5-2", "gpt-5.5", "glm-5", "deepseek-chat"]),
		of(&["anthropic", "anthropic", "openai", "zai", "deepseek"])
	);
	assert_eq!(logos("codex", &["gpt-6.2-sol[high]", "6.2 Sol"]), of(&["openai", "openai"]));
	// Copilot and Antigravity run other makers' models, and their own under
	// their own mark.
	assert_eq!(
		logos("copilot", &["claude-opus-5.5", "gpt-5.5", "raptor-mini"]),
		of(&["anthropic", "openai", "github-copilot"])
	);
	assert_eq!(
		logos("agy", &["Gemini 3.1 Pro (Low)", "Claude Opus 5.5 (High)", "swe-2"]),
		of(&["gemini", "anthropic", "google-antigravity"])
	);
	assert_eq!(logos("vibe", &["devstral-2", "local"]), of(&["mistral", "mistral"]));
	// OpenCode and Pi name the provider in the id, whatever the model is.
	assert_eq!(
		logos("opencode", &["anthropic/claude-opus", "opencode/deepseek-v4-pro", "big-pickle"]),
		of(&["anthropic", "opencode", "opencode"])
	);
	assert_eq!(logos("pi", &["openrouter/anthropic/claude-opus"]), of(&["openrouter"]));
	// The user's own agent: what the model says, else the agent itself, so
	// no row of a list stands without a mark.
	assert_eq!(logos("my-agent", &["qwen3-coder", "wizard-2"]), of(&["qwen-portal", "my-agent"]));
}

#[test]
fn a_list_of_several_makers_models_narrows_to_one_makers_and_back() {
	let ids = ["opus", "gpt-5.5", "glm-5", "gpt-5.5-mini"];
	let mut picker = switcher_of("claude", &ids);
	let makers = |picker: &Picker| {
		let makers = picker.parts();
		makers
			.iter()
			.map(|(maker, count)| format!("{maker} {count}"))
			.collect::<Vec<_>>()
	};
	assert_eq!(makers(&picker), ["anthropic 1", "openai 2", "zai 1"]);
	assert_eq!(listed(&picker), ids);
	picker.action(Action::Scope("provider:openai".into()));
	assert_eq!(listed(&picker), ["gpt-5.5", "gpt-5.5-mini"]);
	// A search looks among those only.
	search_for(&mut picker, "mini");
	assert_eq!(listed(&picker), ["gpt-5.5-mini"]);
	picker.action(Action::Act("clear".into()));
	// The one showing, pressed again, shows them all.
	picker.action(Action::Scope("provider:openai".into()));
	assert_eq!(listed(&picker), ids);
	// Tab walks the makers as the list has them, and past the last shows all.
	let mut tabbed = Vec::new();
	for _ in 0..4 {
		picker.key_press(&Key::named("tab"));
		tabbed.push(listed(&picker).join(" "));
	}
	assert_eq!(tabbed, ["opus", "gpt-5.5 gpt-5.5-mini", "glm-5", ids.join(" ").as_str()]);
	// Enter picks among what shows.
	picker.key_press(&Key::named("tab"));
	picker.key_press(&Key::named("tab"));
	match picker.key_press(&Key::named("enter")) {
		Step::Finish(Effect::SwitchModel { model: ModelChoice::Legacy(id), .. }) => {
			assert_eq!(id, "gpt-5.5");
		},
		_ => panic!("Enter sets the first model showing"),
	}
	// One maker's list has no rail and ignores Tab.
	let mut alone = switcher_of("claude", &["opus", "sonnet"]);
	assert!(alone.parts().is_empty());
	alone.key_press(&Key::named("tab"));
	assert_eq!(listed(&alone), ["opus", "sonnet"]);
}

/// A model option (Sonnet, Opus current) and a thought level option (Low,
/// Medium current, High).
fn model_config() -> Vec<acp::SessionConfigOption> {
	serde_json::from_value(json!([
		{"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": "opus", "options": [{"value": "sonnet", "name": "Sonnet"}, {"value": "opus", "name": "Opus"}]},
		{"id": "effort", "name": "Thinking", "category": "thought_level", "type": "select",
			"currentValue": "medium", "options": [{"value": "low", "name": "Low"}, {"value": "medium", "name": "Medium"}, {"value": "high", "name": "High"}]},
	]))
	.expect("config")
}

/// The model switcher over [`model_config`], after `keys`; then what the
/// last key did.
fn switcher_after(keys: &[&str]) -> Step {
	let config = model_config();
	let mut picker = Picker::models(&config[0], Some(&config[1])).expect("a select option");
	let (&last, before) = keys.split_last().expect("a key");
	for &key in before {
		picker.key_press(&Key::named(key));
	}
	picker.key_press(&Key::named(last))
}

/// The model and the level after it that `step` switches to.
fn switched(step: Step) -> Option<(String, Option<String>)> {
	match step {
		Step::Finish(Effect::SwitchModel { model: ModelChoice::Config(id, value), effort }) => {
			assert_eq!(&*id.0, "model");
			Some((value.0.to_string(), effort.map(|e| e.0.to_string())))
		},
		_ => None,
	}
}

/// The thought level `step` sets alone.
fn level_set(step: Step) -> Option<String> {
	match step {
		Step::Finish(Effect::SetConfig {
			id,
			value: acp::SessionConfigOptionValue::ValueId { value },
		}) if &*id.0 == "effort" => Some(value.0.to_string()),
		_ => None,
	}
}

#[test]
fn a_level_moved_on_the_slider_follows_the_picked_model() {
	let pick = |keys: &[&str]| switched(switcher_after(keys));
	assert_eq!(pick(&["up", "enter"]), Some(("sonnet".into(), None)));
	assert_eq!(pick(&["right", "up", "enter"]), Some(("sonnet".into(), Some("high".into()))));
	// The ends hold; back on the session's level, nothing follows.
	assert_eq!(
		pick(&["right", "right", "right", "up", "enter"]),
		Some(("sonnet".into(), Some("high".into())))
	);
	assert_eq!(pick(&["left", "left", "up", "enter"]), Some(("sonnet".into(), Some("low".into()))));
	assert_eq!(pick(&["right", "left", "up", "enter"]), Some(("sonnet".into(), None)));
}

#[test]
fn on_the_current_model_a_moved_level_is_set_alone_by_enter_or_esc() {
	assert!(matches!(switcher_after(&["enter"]), Step::Close));
	assert!(matches!(switcher_after(&["escape"]), Step::Close));
	assert_eq!(level_set(switcher_after(&["left", "enter"])).as_deref(), Some("low"));
	assert_eq!(level_set(switcher_after(&["right", "escape"])).as_deref(), Some("high"));
	// Esc elsewhere drops it.
	assert!(matches!(switcher_after(&["right", "up", "escape"]), Step::Close));
}

#[test]
fn the_sliders_release_moves_it_and_config_opens_the_switcher() {
	let config = model_config();
	let mut picker = Picker::models(&config[0], Some(&config[1])).expect("a select option");
	picker.action(Action::Level("nope".into()));
	picker.action(Action::Level("high".into()));
	assert_eq!(level_set(picker.key_press(&Key::named("enter"))).as_deref(), Some("high"));
	// `/config` → Model: the same switcher.
	let mut config = Picker::config(&config, false);
	assert!(matches!(config.key_press(&Key::named("enter")), Step::Run(Effect::PickModel)));
}

/// The label of the picker's scope action, if any.
fn scope_label(picker: &Picker) -> Option<String> {
	picker
		.actions()
		.iter()
		.find(|a| a["id"] == "scope")
		.and_then(|a| a["label"].as_str().map(str::to_owned))
}

#[test]
fn tab_flips_the_scope_and_rows_elsewhere_show_and_load_their_folder() {
	let mut picker = Picker::sessions(Some("here")).scoped(Scope::Here, "/work/a");
	assert_eq!(scope_label(&picker).as_deref(), Some("All folders"));
	picker.feed(Feed::Sessions {
		list: vec![acp::SessionInfo::new("here", "/work/a")],
		next: Some("c1".into()),
	});
	match picker.key_press(&Key::named("tab")) {
		Step::Run(Effect::SessionScope(Scope::All)) => {},
		_ => panic!("Tab asks for every folder's sessions"),
	}
	assert!(picker.rows.is_empty(), "the old scope's rows are dropped");
	assert!(state(&mut picker).loading);
	assert_eq!(scope_label(&picker).as_deref(), Some("This folder"));
	let mut elsewhere: acp::SessionInfo =
		serde_json::from_value(json!({"sessionId": "there", "cwd": "/work/b", "title": "B"}))
			.expect("a valid session");
	elsewhere.additional_directories = vec![PathBuf::from("/work/shared")];
	picker.feed(Feed::Sessions {
		list: vec![acp::SessionInfo::new("here", "/work/a"), elsewhere],
		next: None,
	});
	let detail = |id: &str| {
		picker
			.rows
			.iter()
			.find(|r| r.id == id)
			.and_then(|r| r.detail.clone())
	};
	assert_eq!(detail("here"), None, "the chat's own folder isn't repeated");
	assert!(detail("there").is_some_and(|d| d.ends_with("work/b")));
	match picker.action(Action::Activate("there".into())) {
		Step::Finish(Effect::Load { id, cwd, add_dirs, title }) => {
			assert_eq!(&*id.0, "there");
			assert_eq!(title.as_deref(), Some("B"));
			assert_eq!(cwd, Some(PathBuf::from("/work/b")));
			assert_eq!(add_dirs, [PathBuf::from("/work/shared")]);
		},
		_ => panic!("Enter loads the session in its folder"),
	}
	match picker.action(Action::Act("scope".into())) {
		Step::Run(Effect::SessionScope(Scope::Here)) => {},
		_ => panic!("the scope action flips back"),
	}
}

#[test]
fn an_unscoped_picker_ignores_tab() {
	let mut picker = sessions();
	assert_eq!(scope_label(&picker), None);
	assert!(matches!(picker.key_press(&Key::named("tab")), Step::Stay));
	assert_eq!(picker.rows.len(), 2);
}

#[test]
fn folders_read_home_relative() {
	let home = Path::new("/home/u");
	let chat = Some(Path::new("/home/u/a"));
	assert_eq!(folder_label(Path::new("/home/u/a"), chat, Some(home)), None);
	assert_eq!(
		folder_label(Path::new("/home/u/src/b"), chat, Some(home)).as_deref(),
		Some("~/src/b")
	);
	assert_eq!(folder_label(Path::new("/home/u"), chat, Some(home)).as_deref(), Some("~"));
	assert_eq!(folder_label(Path::new("/srv/c"), chat, Some(home)).as_deref(), Some("/srv/c"));
	assert_eq!(folder_label(Path::new(""), chat, Some(home)), None);
}

#[cfg(unix)]
#[test]
fn a_folder_reached_through_a_symlink_is_the_chat_s_own() {
	let dir = std::env::temp_dir().join(format!("tern-picker-{}", std::process::id()));
	let real = dir.join("real");
	std::fs::create_dir_all(&real).expect("a temp dir");
	let link = dir.join("link");
	let _ = std::fs::remove_file(&link);
	std::os::unix::fs::symlink(&real, &link).expect("a symlink");
	let canonical = super::sessions::canonical;
	let chat = canonical(&real);
	assert_eq!(folder_label(&link, Some(&chat), None), None);
	assert_eq!(folder_label(&real, Some(&canonical(&link)), None), None);
	assert!(folder_label(&dir, Some(&chat), None).is_some());
	let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_open_session_refuses_to_be_deleted() {
	let mut picker = sessions();
	picker.action(Action::Select("s1".into()));
	assert!(matches!(picker.key_press(&Key::named("backspace")), Step::Stay));
	assert_eq!(state(&mut picker).confirm, None);
	assert!(picker.notice.is_some());
}

#[test]
fn a_pinned_session_leads_before_its_page_loads_and_an_archived_one_waits_apart() {
	let mut old = acp::SessionInfo::new("old", "/work/a");
	old.title = Some("Old one".into());
	let marks = [
		("old".to_owned(), Mark { pinned: Some(Pinned::of(&old)), ..Mark::default() }),
		("away".to_owned(), Mark { archived: true, ..Mark::default() }),
		("named".to_owned(), Mark { name: Some("Mine".into()), ..Mark::default() }),
	];
	let mut picker = Picker::sessions(None)
		.scoped(Scope::Here, "/work/a")
		.marked(marks.into_iter().collect());
	assert_eq!(listed(&picker), ["[Pinned]", "old"]);
	let info = |id: &str| acp::SessionInfo::new(id.to_owned(), "/work/a").title(format!("the {id}"));
	picker.feed(Feed::Sessions { list: vec![info("away"), info("named")], next: Some("c".into()) });
	assert_eq!(listed(&picker), ["[Pinned]", "old", "[Earlier]", "named"]);
	assert_eq!(picker.row(Some("named")).unwrap().label, "Mine");
	// The agent's own title finds a renamed session.
	search_for(&mut picker, "the named");
	assert_eq!(listed(&picker), ["[Matches]", "named"]);
	picker.action(Action::Act("clear".into()));
	// Nothing listed it once every page is in: it is gone at the agent.
	picker.feed(Feed::Sessions { list: Vec::new(), next: None });
	assert_eq!(listed(&picker), ["[Earlier]", "named"]);
	picker.action(Action::Act("archived".into()));
	assert_eq!(listed(&picker), ["[Earlier]", "away"]);
	match picker.action(Action::Act("archive".into())) {
		Step::Run(Effect::MarkSession { id, change: Change::Archive(false) }) => {
			assert_eq!(&*id.0, "away");
		},
		_ => panic!("an archived session is put back"),
	}
}

#[test]
fn codex_says_archive_for_its_delete() {
	let mut picker = Picker::sessions(None).removable(Removal::Archive, "Bring it back.");
	picker
		.feed(Feed::Sessions { list: vec![acp::SessionInfo::new("s", "/w").title("T")], next: None });
	let labels: Vec<_> = picker
		.actions()
		.iter()
		.map(|a| a["label"].as_str().unwrap_or_default().to_owned())
		.collect();
	assert_eq!(labels, ["Resume", "Archive", "Rename", "Pin", "Close"]);
	picker.key_press(&Key::named("backspace"));
	let asked = state(&mut picker).confirm.clone();
	assert_eq!(asked.as_deref(), Some("s"));
	let Kind::Sessions(sessions) = &picker.kind else {
		panic!("a sessions picker");
	};
	let confirm = sessions.confirmation(&picker.rows);
	assert_eq!(confirm["text"], "Archive “T”? Bring it back.");
	assert_eq!(confirm["label"], "Archive");
}

/// A model option with every kind of model of an agent that says which levels
/// each takes.
fn leveled() -> Vec<acp::SessionConfigOption> {
	let mut config = model_config();
	config[0] = serde_json::from_value(json!({
	"id": "model", "name": "Model", "category": "model", "type": "select",
	"currentValue": "opus", "options": [
		{"value": "opus", "name": "Opus"},
		{"value": "sonnet", "name": "Sonnet", "_meta": {"thinking_levels": ["low", "medium"]}},
		{"value": "mythos", "name": "Mythos", "_meta": {"thinking_levels": ["high", "max"]}},
	]}))
	.expect("a model option");
	config
}

/// The steps on `picker`'s slider and its value.
fn slider(picker: &Picker) -> (Vec<String>, String) {
	let Kind::Models(models) = &picker.kind else {
		panic!("the model switcher");
	};
	let level = models
		.level(picker.row(picker.selected.as_deref()))
		.expect("a slider");
	let steps = level["steps"].as_array().expect("steps");
	let ids = steps
		.iter()
		.map(|step| step["id"].as_str().unwrap_or_default().to_owned());
	(ids.collect(), level["value"].as_str().unwrap_or_default().to_owned())
}

/// Codex' model and level options, the session at `current`.
fn codex_levels(current: &str) -> Vec<acp::SessionConfigOption> {
	serde_json::from_value(json!([
		{"id":"model","name":"Model","category":"model","type":"select","currentValue":"one",
			"options":[{"value":"one","name":"One"},{"value":"two","name":"Two",
				"_meta":{"jetbrains":{"air":{"reasoningEfforts":{"values":["low","high","persistent"]}}}}}]},
		{"id":"effort","name":"Thinking","category":"thought_level","type":"select",
			"currentValue":current,
			"options":[{"value":"high","name":"High"},{"value":"ultra","name":"Ultra"},
				{"value":"persistent","name":"Persistent"}]}
	]))
	.expect("options")
}

/// The switcher over `config` with its switches.
fn toggled(config: &[acp::SessionConfigOption]) -> Picker {
	Picker::models(&config[0], Some(&config[1]))
		.expect("a select option")
		.toggled(crate::config::toggles(config))
		.informed(&Known { agent: "codex".into(), ..Known::default() })
}

/// The option and value `step` sets while the sheet stays open.
fn pressed(step: Step) -> Option<(String, Value)> {
	match step {
		Step::Run(Effect::SetConfig { id, value }) => {
			let value = match value {
				acp::SessionConfigOptionValue::Boolean { value } => json!(value),
				acp::SessionConfigOptionValue::ValueId { value } => json!(value),
				_ => Value::Null,
			};
			Some((id.0.to_string(), value))
		},
		_ => None,
	}
}

#[test]
fn a_drag_to_the_sliders_end_never_comes_to_persistent() {
	let mut picker = toggled(&codex_levels("high"));
	assert_eq!(slider(&picker), (vec!["high".into(), "ultra".into()], "high".into()));
	picker.action(Action::Level("persistent".into()));
	assert_eq!(slider(&picker).1, "high");
	// Nor on a model that names it among its levels.
	picker.key_press(&Key::named("down"));
	assert_eq!(slider(&picker).0, ["low", "high"]);
	// It is a switch beside the slider.
	assert_eq!(
		pressed(picker.action(Action::Toggle("effort=persistent".into()))),
		Some(("effort".into(), json!("persistent")))
	);

	// A session on it shows it, and a drag down leaves it.
	let mut picker = toggled(&codex_levels("persistent"));
	assert_eq!(slider(&picker).1, "persistent");
	picker.action(Action::Level("ultra".into()));
	assert_eq!(level_set(picker.key_press(&Key::named("enter"))).as_deref(), Some("ultra"));
}

#[test]
fn the_slider_follows_the_persistent_switch() {
	// A move made before the switch was pressed is off.
	let mut picker = toggled(&codex_levels("high"));
	picker.action(Action::Level("ultra".into()));
	picker.action(Action::Toggle("effort=persistent".into()));
	picker.feed(Feed::Config(codex_levels("persistent"), false));
	assert_eq!(slider(&picker).1, "persistent");
	assert!(matches!(picker.key_press(&Key::named("escape")), Step::Close));
	// One made after it counts, back to where the sheet opened too.
	picker.action(Action::Level("high".into()));
	assert_eq!(level_set(picker.key_press(&Key::named("enter"))).as_deref(), Some("high"));
	// Off, the slider has no such step any more, whatever the model names.
	let mut picker = toggled(&codex_levels("persistent"));
	picker.feed(Feed::Config(codex_levels("high"), false));
	assert_eq!(slider(&picker), (vec!["high".into(), "ultra".into()], "high".into()));
	picker.key_press(&Key::named("down"));
	assert_eq!(slider(&picker).0, ["low", "high"]);
}

/// [`model_config`] of an agent with a speed and Ultracode, as Claude Code.
fn claude_config() -> Vec<acp::SessionConfigOption> {
	let mut config = model_config();
	config.extend(
		serde_json::from_value::<Vec<acp::SessionConfigOption>>(json!([
			{"id": "fast", "name": "Fast mode", "category": "speed", "type": "boolean",
				"currentValue": false, "description": "Faster responses"},
			{"id": "ultracode", "name": "Ultracode", "category": "model_config", "type": "boolean",
				"currentValue": true},
		]))
		.expect("options"),
	);
	config
}

#[test]
fn a_switch_beside_the_slider_is_set_at_once_and_leaves_the_sheet_open() {
	let mut picker = toggled(&claude_config());
	picker.key_press(&Key::named("up"));
	assert_eq!(
		pressed(picker.action(Action::Toggle("fast".into()))),
		Some(("fast".into(), json!(true)))
	);
	assert_eq!(
		pressed(picker.action(Action::Toggle("ultracode".into()))),
		Some(("ultracode".into(), json!(false)))
	);
	assert!(matches!(picker.action(Action::Toggle("gone".into())), Step::Stay));

	// The sheet follows what the session has.
	let mut config = claude_config();
	config[2] = serde_json::from_value(json!({"id": "fast", "name": "Fast mode",
		"category": "speed", "type": "boolean", "currentValue": true}))
	.expect("an option");
	picker.feed(Feed::Config(config, false));
	assert_eq!(
		pressed(picker.action(Action::Toggle("fast".into()))),
		Some(("fast".into(), json!(false)))
	);
}

#[test]
fn a_press_on_a_model_or_the_slider_takes_the_keys_from_a_switch() {
	let mut picker = toggled(&claude_config());
	let held = |picker: &Picker| match &picker.kind {
		Kind::Models(models) => models.held.clone(),
		_ => None,
	};
	let hold = |picker: &mut Picker| {
		while held(picker).as_deref() != Some("fast") {
			picker.key_press(&Key::named("tab"));
		}
	};
	hold(&mut picker);
	picker.action(Action::Select("sonnet".into()));
	assert_eq!(held(&picker), None);
	assert!(matches!(
		picker.key_press(&Key::named("enter")),
		Step::Finish(Effect::SwitchModel { .. })
	));
	hold(&mut picker);
	picker.action(Action::Level("low".into()));
	assert_eq!(held(&picker), None);
}

#[test]
fn every_option_shows_as_the_session_has_it() {
	let mut config = claude_config();
	let mut picker = Picker::config(&config, false);
	let fast = |picker: &Picker| picker.row(Some("fast")).expect("a row").facts["value"].clone();
	assert_eq!(fast(&picker), "off");
	let press = pressed(picker.action(Action::Activate("fast".into())));
	assert_eq!(press, Some(("fast".into(), json!(true))));
	let acp::SessionConfigKind::Boolean(state) = &mut config[2].kind else {
		unreachable!("a switch")
	};
	state.current_value = true;
	picker.feed(Feed::Config(config, false));
	assert_eq!(fast(&picker), "on");
	// The agent refused: the same press asks for the same again.
	picker.feed(Feed::Config(claude_config(), false));
	assert_eq!(fast(&picker), "off");
	let press = pressed(picker.action(Action::Activate("fast".into())));
	assert_eq!(press, Some(("fast".into(), json!(true))));
}

#[test]
fn the_speed_that_is_on_is_not_set_again() {
	let speeds = |current: &str| {
		let mut config = model_config();
		config.push(
			serde_json::from_value(json!({"id": "fast-mode", "name": "Speed", "category": "speed",
				"type": "select", "currentValue": current, "options": [
					{"value": "off", "name": "Standard"}, {"value": "fast", "name": "Fast"},
					{"value": "ultrafast", "name": "Ultrafast"}]}))
			.expect("an option"),
		);
		toggled(&config)
	};
	let press = |id: &str| pressed(speeds("fast").action(Action::Toggle(id.into())));
	assert_eq!(press("fast-mode=fast"), None);
	assert_eq!(press("fast-mode=ultrafast"), Some(("fast-mode".into(), json!("ultrafast"))));
	assert_eq!(press("fast-mode=off"), Some(("fast-mode".into(), json!("off"))));
}

#[test]
fn tab_comes_to_the_switches_after_the_providers_and_the_list_takes_the_keys_back() {
	let held = |picker: &Picker| match &picker.kind {
		Kind::Models(models) => models.held.clone(),
		_ => None,
	};
	let mut picker = toggled(&claude_config());
	picker.key_press(&Key::named("tab"));
	assert_eq!(held(&picker).as_deref(), Some("fast"));
	assert_eq!(pressed(picker.key_press(&Key::named("enter"))), Some(("fast".into(), json!(true))));
	// ←/→ move among them, not the slider.
	picker.key_press(&Key::named("right"));
	assert_eq!(held(&picker).as_deref(), Some("ultracode"));
	assert_eq!(slider(&picker).1, "medium");
	// Past the last the list has the keys; so it does as soon as it is used.
	picker.key_press(&Key::named("tab"));
	assert_eq!(held(&picker), None);
	picker.key_press(&Key { shift: true, ..Key::named("tab") });
	assert_eq!(held(&picker).as_deref(), Some("ultracode"));
	picker.key_press(&Key::named("up"));
	assert_eq!(held(&picker), None);
	picker.key_press(&Key::named("right"));
	assert_eq!(slider(&picker).1, "high");

	// With several providers it goes through theirs first.
	let mut several = switcher_of("opencode", &["openai/gpt", "anthropic/opus"])
		.toggled(crate::config::toggles(&claude_config()));
	let mut stops = Vec::new();
	for _ in 0..5 {
		several.key_press(&Key::named("tab"));
		stops.push(held(&several).or_else(|| several.scope().map(str::to_owned)));
	}
	let named = |stop: &str| Some(stop.to_owned());
	assert_eq!(stops, [
		named("openai"),
		named("anthropic"),
		named("fast"),
		named("ultracode"),
		None
	]);
}

#[test]
fn the_card_says_what_the_switches_do_beside_the_model_they_are_set_on() {
	let picker = toggled(&claude_config());
	let Kind::Models(models) = &picker.kind else {
		panic!("the model switcher");
	};
	let card = |id: &str| {
		models
			.about(picker.row(Some(id)).expect("a row"), id == "opus")
			.len()
	};
	assert_eq!(card("opus"), 2, "its name and what Fast mode does");
	assert_eq!(card("sonnet"), 0);
}

#[test]
fn the_slider_offers_the_highlighted_models_own_levels() {
	let config = leveled();
	let open = || {
		Picker::models(&config[0], Some(&config[1]))
			.expect("a select option")
			.informed(&Known::default())
	};
	let pick = |keys: &[&str]| {
		let mut picker = open();
		let (last, before) = keys.split_last().expect("a key");
		for key in before {
			picker.key_press(&Key::named(*key));
		}
		switched(picker.key_press(&Key::named(*last)))
	};
	assert_eq!(pick(&["down", "right", "right", "enter"]), Some(("sonnet".into(), None)));
	assert_eq!(
		pick(&["down", "down", "right", "enter"]),
		Some(("mythos".into(), Some("max".into())))
	);
	// Moved past what the model picked then takes: its highest below.
	assert_eq!(pick(&["right", "down", "enter"]), Some(("sonnet".into(), None)));
}

#[test]
fn a_search_highlights_what_it_finds_best_not_the_current_model() {
	let config = model_config();
	let open = || Picker::models(&config[0], Some(&config[1])).expect("a select option");
	let mut picker = open();
	search_for(&mut picker, "s");
	assert_eq!(listed(&picker), ["sonnet", "opus"], "both have the letter");
	assert_eq!(switched(picker.key_press(&Key::named("enter"))), Some(("sonnet".into(), None)));
	// Back where it opened once the search is empty again.
	let mut picker = open();
	search_for(&mut picker, "s");
	picker.key_press(&Key::named("backspace"));
	assert!(matches!(picker.key_press(&Key::named("enter")), Step::Close));
}

#[test]
fn models_used_last_lead_the_list_until_a_search() {
	let config = leveled();
	let recent = ["mythos", "gone", "opus"].map(String::from);
	let mut picker = Picker::models(&config[0], None)
		.expect("a select option")
		.recent(&recent);
	assert_eq!(listed(&picker), ["[Recent]", "opus", "mythos", "[All]", "sonnet"]);
	search_for(&mut picker, "o");
	assert!(listed(&picker).iter().all(|entry| !entry.starts_with('[')));
	let alone = Picker::models(&config[0], None)
		.expect("a select option")
		.recent(&recent[2..]);
	assert_eq!(listed(&alone), ["opus", "sonnet", "mythos"]);
}

/// The command reference of the built-in agent `id`, before a session is open.
fn reference_of(id: &str, ours: &[Command], theirs: &[Command], query: &str) -> Picker {
	reference_in(id, ours, theirs, false, query)
}

/// The command reference of the built-in agent `id`; `open`: in a session.
fn reference_in(id: &str, ours: &[Command], theirs: &[Command], open: bool, query: &str) -> Picker {
	let agent = stencil_acp::catalog::Agent {
		id:         id.into(),
		name:       "The Agent".into(),
		cli:        None,
		cli_path:   None,
		launch:     stencil_acp::catalog::Launch::Native { args: Vec::new() },
		source:     stencil_acp::catalog::Source::BuiltIn,
		version:    None,
		icon:       stencil_acp::catalog::AgentIcon::None,
		installed:  None,
		available:  true,
		typed:      false,
		host_tools: true,
	};
	Picker::commands(&agent, ours, theirs, open, query)
}

/// A command `name` of a chat, told in capitals.
fn command(name: &str, value: Option<&str>) -> Command {
	Command {
		name: name.into(),
		detail: name.to_uppercase(),
		value: value.map(str::to_owned),
		..Command::default()
	}
}

/// The command reference of Claude Code, which told of `/goal` and a skill.
fn reference(query: &str) -> Picker {
	let ours = [
		command("model", Some("Opus")),
		command("ultracode", Some("off")),
		command("hub", None),
		Command { args: "<folder>".into(), ..command("move", None) },
	];
	let theirs = [command("goal", None), command("ck:cook", None)];
	reference_of("claude", &ours, &theirs, query)
}

/// What there is to know of `row` in `picker`, by name.
fn told(picker: &Picker, row: &str) -> Vec<(Value, Value)> {
	let Kind::Commands(commands) = &picker.kind else {
		unreachable!("the reference")
	};
	let about = commands.about(picker.row(Some(row)).unwrap());
	let facts = about.iter().find(|node| node.kind() == "kv");
	let items = facts.map_or(&[][..], |kv| kv.props()["items"].as_array().unwrap());
	let first = |of: &Value| of[0]["t"].clone();
	items
		.iter()
		.map(|item| (first(&item["k"]), first(&item["v"])))
		.collect()
}

#[test]
fn the_reference_has_each_command_once_and_the_skills_last() {
	let picker = reference("");
	let ids: Vec<&str> = picker.rows.iter().map(|row| row.id.as_str()).collect();
	for name in ["/model", "/goal", "/hub", "/ck:cook"] {
		assert_eq!(ids.iter().filter(|id| **id == name).count(), 1, "{name}");
	}
	assert_eq!(ids[ids.len() - 3..], ["/hub", "/move", "/ck:cook"]);
	assert!(picker.row(Some("ultracode")).unwrap().facts.is_empty(), "a word, not its switch");
	let model = picker.row(Some("/model")).unwrap();
	assert_eq!(model.facts["value"], "Opus");
	assert_ne!(model.detail.as_deref(), Some("MODEL"), "told as its table tells it");
}

#[test]
fn enter_puts_a_command_in_the_composer_unless_only_the_agents_interface_has_it() {
	let first = |query: &str| {
		let mut picker = reference(query);
		drafted(&mut picker, "enter")
	};
	assert_eq!(first("/goal").as_deref(), Some("/goal "));
	assert_eq!(first("/cd").as_deref(), Some("/move "), "what does it here");
	// What is typed after it is no argument of Tern's `/mode plan`.
	assert_eq!(first("/plan").as_deref(), Some("/plan "));
	assert_eq!(first("/mcp:").as_deref(), Some("/mcp:"));
	let mut picker = reference("/statusline");
	assert_eq!(picker.selection(&picker.shown().0).as_deref(), Some("/statusline"));
	assert!(matches!(picker.key_press(&Key::named("enter")), Step::Stay));
}

#[test]
fn a_command_tells_how_it_is_typed_here() {
	let usage = |query: &str| told(&reference(query), query);
	assert_eq!(usage("/goal")[0], (json!("Usage"), json!("/goal [<condition>|clear]")));
	assert_eq!(usage("@")[0].1, "@<path>");
	// Tern's in its place, with what that takes.
	assert_eq!(usage("/cd")[0], (json!("In Tern"), json!("/move <folder>")));
	assert_eq!(usage("/model"), [], "Tern's own takes nothing more here");
	assert_eq!(usage("/move")[0], (json!("Usage"), json!("/move <folder>")));
	assert_eq!(usage("/statusline").last().unwrap().0, "In Tern");
}

#[test]
fn a_command_of_terns_that_covers_the_agents_is_told_as_terns() {
	// Copilot's makes a worktree.
	let ours = [Command { args: "[folder]".into(), ..command("move", None) }];
	let picker = reference_of("copilot", &ours, &[], "");
	let row = picker.row(Some("/move")).unwrap();
	assert_eq!((row.detail.as_deref(), row.group.as_deref()), (Some("MOVE"), Some("Tern")));
	assert_eq!(told(&picker, "/move"), [(json!("Usage"), json!("/move [folder]"))]);
	assert_eq!(picker.rows.iter().filter(|row| row.id == "/move").count(), 1);
	let without = reference_of("copilot", &[], &[], "");
	assert!(matches!(without.row(Some("/move")).unwrap().pick, Pick::Told));
}

#[test]
fn a_command_the_open_session_has_no_use_for_says_so() {
	let ours = [command("fast", Some("off")), command("mode", None)];
	let refusal = |open: bool, name: &str| {
		let picker = reference_in("codex", &ours, &[], open, "");
		let told = matches!(picker.row(Some(name)).unwrap().pick, Pick::Told);
		let Kind::Commands(commands) = &picker.kind else {
			unreachable!("the reference")
		};
		let why = commands.refusal(name).map(str::to_owned);
		assert_eq!(told, why.is_some(), "{name}");
		why
	};
	assert_eq!(refusal(true, "/fast"), None);
	assert_eq!(refusal(true, "/plan"), None, "it is a mode, which there are");
	let why = refusal(true, "/ultrafast").unwrap();
	assert!(why.contains("/ultrafast isn't available"), "{why}");
	assert_eq!(refusal(false, "/ultrafast"), None, "a session may have it yet");
}

#[test]
fn a_skill_of_codexs_is_listed_once_as_it_is_typed() {
	let skills = [command("$imagegen", None), command("$mine", None)];
	let mut picker = reference_of("codex", &[], &skills, "$");
	let ids: Vec<&str> = picker.rows.iter().map(|row| row.id.as_str()).collect();
	assert_eq!(ids.iter().filter(|id| id.ends_with("imagegen")).count(), 1);
	assert!(ids.contains(&"$mine") && !ids.contains(&"/$mine"));
	picker.selected = Some("$mine".into());
	assert_eq!(drafted(&mut picker, "enter").as_deref(), Some("$mine "));
}

#[test]
fn a_search_finds_names_first_then_what_the_commands_tell() {
	let found = reference("goal").shown().0;
	assert_eq!(found[0], "/goal");
	assert!(!found.contains(&"/setup-vertex".to_owned()), "scattered letters are no find");
	let found = reference("plans & subagents").shown().0;
	assert!(found.contains(&"/plan".to_owned()), "by the part they are in: {found:?}");
	let found = reference("claude.md").shown().0;
	assert!(found.contains(&"/init".to_owned()), "{found:?}");
}

#[test]
fn tab_shows_the_reference_part_by_part_and_a_question_mark_the_shortcuts() {
	let mut picker = reference("");
	let all = picker.shown().0.len();
	assert_eq!(all, picker.rows.len());
	picker.key_press(&Key::named("tab"));
	let typing = picker.shown().0;
	assert!(typing.contains(&"ultracode".to_owned()) && typing.len() < all);
	assert_eq!(listed(&picker), typing, "the scope says what they are");
	picker.key_press(&Key { shift: true, ..Key::named("tab") });
	assert_eq!(picker.shown().0.len(), all);
	let ask = Key { text: Some("?".into()), ..Key::named("?") };
	assert!(matches!(picker.key_press(&ask), Step::Finish(Effect::Open(_))), "in its place");
}
