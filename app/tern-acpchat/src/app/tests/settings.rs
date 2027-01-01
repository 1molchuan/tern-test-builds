//! Exercise the slash command, the surface's file action, the controls that
//! write the agent's files and the session requests through a scripted chat.

use stencil_acp::config::{File, Scope};

use super::*;
use crate::overlays::settings::{Places, Settings, Update, Updater};

/// What others write in the files.
mod files;

/// A chat with built-in agent `id` in a project of its own, its settings
/// open on `page`.
fn open(id: &str, page: &str) -> Chat {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.id = id.into();
	std::fs::create_dir(chat.app.launch.cwd.join(".git")).unwrap();
	chat.submit("/settings", Delivery::FollowUp);
	chat.act("layer.settings", "page", json!(page));
	chat
}

impl Chat {
	/// The settings page's node.
	fn settings(&mut self) -> Node<Msg> {
		self.app.render(&mut self.ui);
		self.app.overlays.nodes().pop().unwrap()
	}

	/// The row `id` of the settings page.
	fn setting(&mut self, id: &str) -> Option<Value> {
		let page = self.settings();
		page.props()["sections"]
			.as_array()
			.unwrap()
			.iter()
			.flat_map(|section| section["rows"].as_array().unwrap())
			.find(|row| row["id"] == id)
			.cloned()
	}

	/// Opens the settings over `file` as the user's own, on `page`.
	fn open_over(&mut self, file: &Path, page: &str) {
		let file = File { scope: Scope::User, path: file.to_owned(), under: Vec::new() };
		let places = Places { files: vec![file], ..Places::default() };
		let launch = &self.app.launch;
		let open = Settings::new(launch, places, Vec::new(), Vec::new(), Update::default());
		self.app.overlays.open(open.unwrap());
		self.act("layer.settings", "page", json!(page));
	}

	/// The user changes the control of row `id`.
	fn set(&mut self, id: &str, value: Value) {
		let event = json!({"ev":"change","sf":SURFACE,"id":"layer.settings","item":id,"value":value});
		self
			.input
			.send(format!("\x1b_tsp;e;{event}\x1b\\").into_bytes())
			.unwrap();
		let input = self.ui.tern.next(Some(Duration::ZERO)).unwrap().unwrap();
		self.app.input(&mut self.ui, input);
	}
}

#[test]
fn settings_opens_the_project_file_locally_and_preserves_the_agents_command() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.id = "codex".into();
	let root = chat.app.launch.cwd.clone();
	std::fs::create_dir(root.join(".git")).unwrap();
	chat.app.launch.cwd = root.join("src");
	std::fs::create_dir(&chat.app.launch.cwd).unwrap();
	let (tx, rx) = flume::unbounded();
	chat.app.launch.open_file = Some(std::sync::Arc::new(move |path| {
		tx.send(path.to_owned()).unwrap();
		Ok(())
	}));
	chat.update_in(
		"s1",
		json!({
			"sessionUpdate": "available_commands_update",
			"availableCommands": [{"name":"settings", "description":"Agent settings"}],
		}),
	);
	let commands = chat.app.all_commands();
	assert!(commands.iter().any(|c| c.name == "settings"));
	assert!(commands.iter().any(|c| c.name == "/settings"));
	chat.submit("/settings", Delivery::FollowUp);
	chat.act("layer.settings", "page", json!("files"));
	chat.act("layer.settings", "edit", json!("../outside"));
	assert!(chat.app.overlays.contains("settings"));
	chat.act("layer.settings", "edit", json!("project"));
	let file = rx.recv_timeout(Duration::from_secs(5)).unwrap();
	assert_eq!(file, root.join(".codex/config.toml"));
	assert!(!file.exists());
	assert!(!chat.app.overlays.contains("settings"));
	chat.submit("//settings", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["/settings"]);
}

#[test]
fn settings_search_changes_a_custom_agents_options_and_tracks_its_reply() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.source = Source::Custom;
	chat.app.launch.open_file = Some(std::sync::Arc::new(|_| panic!("custom agent")));
	let options = json!([
		{"id":"option:fast", "name":"Fast mode", "type":"boolean", "currentValue":false},
		{"id":"depth", "name":"Depth", "type":"select", "currentValue":"short",
		 "options":[{"value":"short","name":"Short"},{"value":"long","name":"Long"}]},
	]);
	chat.app.transcript.session.config = serde_json::from_value(options.clone()).unwrap();
	chat.app.draft.composer.set("/setting", None);
	chat.app.render(&mut chat.ui);
	chat.press(&["enter"]);
	let page = chat.settings();
	assert_eq!(page.kind(), "prefs");
	assert_eq!(page.props()["pages"].as_array().unwrap().len(), 1);
	assert_eq!(page.props()["sections"].as_array().unwrap().len(), 1);
	chat.press(&["f", "a", "s", "t", "enter"]);
	let set = &chat.wire(1)[0];
	assert_eq!(set["method"], "session/set_config_option");
	assert_eq!(set["params"]["configId"], "option:fast");
	assert_eq!(set["params"]["value"], true);
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), Ok(json!({"configOptions": options})));
	let page = chat.settings();
	let rows = page.props()["sections"][0]["rows"].as_array().unwrap();
	assert_eq!(rows.len(), 1);
	assert_eq!(rows[0]["control"]["on"], false, "the agent's answer wins");
	chat.press(&["escape", "end", "enter", "down", "enter"]);
	let set = &chat.wire(2)[1];
	assert_eq!(set["params"]["configId"], "depth");
	assert_eq!(set["params"]["value"], "long");
}

#[test]
fn antigravity_settings_distinguish_bypass_from_auto() {
	let mut chat = Chat::agy();
	chat.app.launch.agent.id = "agy".to_owned();
	chat.app.transcript.session.config = serde_json::from_value(agy_modes("auto")).unwrap();
	assert!(chat.app.apply_mode("bypass"));
	chat.submit("/config", Delivery::FollowUp);
	chat.app.render(&mut chat.ui);
	assert_eq!(chat.app.overlays.nodes()[0].props()["items"][0]["facts"]["value"], "Bypass");
	chat.hit("escape");
	chat.submit("/settings", Delivery::FollowUp);
	assert_eq!(chat.setting("mode").unwrap()["control"]["value"], "Bypass");
	chat.event(json!({"ev":"activate", "id":"layer.settings", "item":"mode"}));
	chat.event(json!({"ev":"activate", "id":"layer.modes", "item":"auto"}));
	assert_eq!(chat.setting("mode").unwrap()["control"]["value"], "Auto");
	assert!(!chat.app.auto_approve());
}

#[test]
fn controls_write_the_file_of_the_picked_scope_and_reset_takes_the_setting_out() {
	let mut chat = open("codex", "permissions");
	chat.set("scope", json!("project"));
	let file = chat.app.launch.cwd.join(".codex/config.toml");
	std::fs::create_dir(file.parent().unwrap()).unwrap();
	std::fs::write(&file, "# ours\nsandbox_mode = \"read-only\"\n").unwrap();
	chat.act("layer.settings", "page", json!("permissions"));
	let row = chat.setting("set:sandbox_mode").unwrap();
	assert_eq!((&row["control"]["value"], &row["changed"]), (&json!("read-only"), &json!(true)));
	chat.set("set:sandbox_mode", json!("danger-full-access"));
	chat.set("set:sandbox_workspace_write.network_access", json!(true));
	// Not one of its values.
	chat.set("set:approval_policy", json!("whatever"));
	assert_eq!(
		std::fs::read_to_string(&file).unwrap(),
		"# ours\nsandbox_mode = \"danger-full-access\"\n\n[sandbox_workspace_write]\nnetwork_access \
		 = true\n"
	);
	assert!(chat.setting("set:sandbox_mode").unwrap()["warning"].is_string());
	chat.set("set:sandbox_mode", Value::Null);
	let row = chat.setting("set:sandbox_mode").unwrap();
	assert_eq!((&row["control"]["value"], &row["changed"]), (&json!(""), &json!(false)));
	assert!(
		!std::fs::read_to_string(&file)
			.unwrap()
			.contains("sandbox_mode")
	);
}

/// The values row `row` offers to choose from.
fn values(row: &Value) -> Vec<&str> {
	let options = row["control"]["options"].as_array().unwrap().iter();
	options
		.map(|option| option["value"].as_str().unwrap())
		.collect()
}

#[test]
fn a_file_offers_only_what_the_agent_goes_by_in_it() {
	let mut chat = open("claude", "permissions");
	let mut modes = |scope: &str| {
		chat.set("scope", json!(scope));
		let row = chat.setting("set:permissions.defaultMode").unwrap();
		values(&row)
			.into_iter()
			.map(str::to_owned)
			.collect::<Vec<_>>()
	};
	assert_eq!(modes("user"), ["default", "acceptEdits", "plan", "auto", "bypassPermissions"]);
	assert_eq!(modes("local"), ["default", "acceptEdits", "plan"]);
	assert_eq!(modes("project"), ["default", "plan"]);
	chat.act("layer.settings", "page", json!("model"));
	assert!(chat.setting("set:effortLevel").is_some());
	chat.set("scope", json!("user"));
	assert!(chat.setting("set:effortLevel").is_none(), "the newer models ignore it there");
}

#[test]
fn keys_type_a_model_and_pick_from_a_menu() {
	let mut chat = open("claude", "model");
	chat.set("scope", json!("local"));
	// Without a list of the session's, a model is typed by its id.
	chat.press(&["down", "enter", "o", "p", "u", "s"]);
	assert_eq!(chat.settings().props()["editing"]["draft"], "opus");
	chat.press(&["enter"]);
	let file = chat.app.launch.cwd.join(".claude/settings.local.json");
	let read = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
	assert_eq!(read(), json!({"model": "opus"}));
	chat.press(&["enter", "x", "escape"]);
	assert_eq!(read(), json!({"model": "opus"}), "Escape leaves the text as it was");
	chat.act("layer.settings", "page", json!("permissions"));
	let row = "set:permissions.defaultMode";
	chat.act("layer.settings", "edit", json!(row));
	chat.press(&["down", "down", "down", "enter"]);
	assert_eq!(read()["permissions"]["defaultMode"], "plan");
	// What was changed waits for a restart, offered below the rest: what was
	// pressed stays where it is, and Enter alone does not press it.
	let page = chat.settings();
	let last = page.props()["sections"]
		.as_array()
		.unwrap()
		.last()
		.unwrap()
		.clone();
	assert_eq!((&last["id"], &last["pin"]), (&json!("restart"), &json!(true)));
	chat.act("layer.settings", "page", json!("git"));
	chat.press(&["enter"]);
	assert!(chat.app.overlays.contains("settings"));
	chat.act("layer.settings", "edit", json!("restart"));
	assert!(!chat.app.overlays.contains("settings"));
}

#[test]
fn a_model_is_one_the_session_offers_or_typed() {
	let mut chat = open("claude", "model");
	chat.app.transcript.session.config = serde_json::from_value(json!([
		{"id":"model", "name":"Model", "category":"model", "type":"select", "currentValue":"default",
		 "options":[{"value":"default","name":"Default"},{"value":"opus[1m]","name":"Opus 1M"}]},
	]))
	.unwrap();
	chat.set("scope", json!("project"));
	let row = chat.setting("set:model").unwrap();
	assert_eq!(values(&row)[..3], ["", "default", "opus[1m]"]);
	// Each model's own level goes by its id without the wider window.
	assert!(
		chat
			.setting("set:modelSettings.*.effortLevel/opus")
			.is_some()
	);
	let other = values(&row).pop().unwrap().to_owned();
	chat.set("set:model", json!(other));
	chat.press(&["g", "l", "m", "enter"]);
	let row = chat.setting("set:model").unwrap();
	assert_eq!(row["control"]["value"], "glm");
	assert!(values(&row).contains(&"glm"), "one from elsewhere shows as it is");
}

#[test]
fn rules_go_from_list_to_list_and_out_after_asking() {
	let mut chat = open("claude", "permissions");
	chat.set("scope", json!("project"));
	let file = chat.app.launch.cwd.join(".claude/settings.json");
	let read = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
	let add = "set:rules/+";
	chat.set(add, json!("Bash(npm run test *)"));
	// The first word can name the list.
	chat.set(add, json!("deny Read(./.env)"));
	chat.set(add, json!("Bash(npm run test *)"));
	let rules = json!({"allow": ["Bash(npm run test *)"], "deny": ["Read(./.env)"]});
	assert_eq!(read(), json!({"permissions": rules}));
	// A row's place is its list's and its own in that.
	let row = chat.setting("set:rules/2.0").unwrap();
	assert_eq!(row["label"], "Bash(npm run test *)");
	assert_eq!(row["control"]["value"], "permissions.allow");
	chat.set("set:rules/2.0", json!("permissions.ask"));
	assert_eq!(read()["permissions"]["ask"], json!(["Bash(npm run test *)"]));
	assert!(
		read()["permissions"]
			.get("allow")
			.is_none_or(|list| list == &json!([]))
	);
	chat.act("layer.settings", "remove", json!("set:rules/1.0"));
	assert_eq!(read()["permissions"]["ask"], json!(["Bash(npm run test *)"]), "it asks first");
	chat.set("set:rules/1.0", json!("\u{1}remove"));
	assert!(chat.setting("set:rules/1.0").is_none());
}

#[test]
fn a_new_list_starts_with_what_the_agents_own_would_be_lost_without() {
	let mut chat = open("claude", "permissions");
	let file = chat.app.launch.cwd.join("settings.json");
	chat.open_over(&file, "permissions");
	chat.set("set:autoMode.allow/+", json!("Pushing to my branches"));
	let read = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
	let list = json!(["$defaults", "Pushing to my branches"]);
	assert_eq!(read(), json!({"autoMode": {"allow": list}}));
	chat.act("layer.settings", "edit", json!("set:autoMode.allow/1"));
	assert_eq!(read()["autoMode"]["allow"], list, "it asks first");
	chat.press(&["enter"]);
	assert_eq!(read()["autoMode"]["allow"], json!(["$defaults"]));
}

#[test]
fn a_file_that_does_not_parse_offers_the_editor_instead_of_controls() {
	let mut chat = open("claude", "model");
	let file = chat.app.launch.cwd.join(".claude/settings.json");
	std::fs::create_dir_all(file.parent().unwrap()).unwrap();
	std::fs::write(&file, "{\"model\": ").unwrap();
	chat.set("scope", json!("project"));
	assert!(chat.setting("project").unwrap()["warning"].is_string());
	assert!(chat.setting("set:model").is_none());
	chat.set("set:model", json!("opus"));
	assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"model\": ");
}

#[test]
fn the_update_row_follows_the_update() {
	let mut chat = open("codex", "updates");
	chat.app.updates.state =
		Update { version: Some("1.0.0".into()), by: Some(Updater::Own), ..Update::default() };
	let row = chat.setting("update").unwrap();
	assert!(row["label"].as_str().unwrap().ends_with(" 1.0.0"));
	assert_eq!(row["control"]["k"], "action");
	chat.app.updates.state.running = true;
	assert!(chat.setting("update").unwrap().get("control").is_none());
	chat.app.updates.state.running = false;
	chat.app.updates.state.ended = Some(Err("no network".into()));
	let row = chat.setting("update").unwrap();
	assert_eq!(row["warning"], "no network");
	assert_eq!(row["control"]["k"], "action");
}

#[cfg(unix)]
#[test]
fn a_new_chat_updates_the_agent_unless_its_own_settings_say_no() {
	use std::os::unix::fs::PermissionsExt as _;
	for allowed in [false, true] {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		let root = chat.app.launch.cwd.clone();
		std::fs::create_dir(root.join(".git")).unwrap();
		std::fs::create_dir_all(root.join(".github/copilot")).unwrap();
		// The project's file outranks whatever the machine running this has.
		std::fs::write(
			root.join(".github/copilot/settings.json"),
			json!({"autoUpdate": allowed}).to_string(),
		)
		.unwrap();
		let (cli, version) = (root.join("copilot"), root.join("version"));
		std::fs::write(&version, "1.0.0").unwrap();
		let script = format!(
			"#!/bin/sh\nif [ \"$1\" = update ]; then printf 1.1.0 > '{0}'; else /bin/cat '{0}'; fi\n",
			version.display()
		);
		std::fs::write(&cli, script).unwrap();
		std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
		let launch = &mut chat.app.launch;
		launch.agent.id = "copilot".into();
		launch.agent.source = Source::BuiltIn;
		launch.agent.cli_path = Some(cli);
		launch.dirs = stencil_acp::Dirs { agents: root.join("agents"), cache: root.join("cache") };
		launch.auto_update = true;
		chat.app.check_update();
		let deadline = Instant::now() + Duration::from_secs(20);
		while !chat.app.updates.settled() {
			assert!(Instant::now() < deadline, "the update never ended");
			std::thread::sleep(Duration::from_millis(5));
			chat.app.drain_updates();
		}
		let now = std::fs::read_to_string(&version).unwrap();
		assert_eq!(now, if allowed { "1.1.0" } else { "1.0.0" });
		let said = chat.app.screen.hint.as_ref().map(|hint| hint.text.clone());
		assert_eq!(said.is_some_and(|text| text.contains("1.1.0")), allowed);
	}
}

#[test]
fn mcp_servers_are_added_turned_off_and_removed_after_asking() {
	let mut chat = open("codex", "mcp");
	chat.set("scope", json!("project"));
	let file = chat.app.launch.cwd.join(".codex/config.toml");
	let place = |chat: &mut Chat, name: &str| -> Option<String> {
		let page = chat.settings();
		let sections = page.props()["sections"].as_array().unwrap().clone();
		sections
			.iter()
			.flat_map(|section| section["rows"].as_array().unwrap())
			.filter_map(|row| row["id"].as_str())
			.find(|id| id.starts_with("mcp:") && id.ends_with(name))
			.map(str::to_owned)
	};
	// What is wrong is said beside the text, which stays to be corrected.
	chat.act("layer.settings", "edit", json!("mcp-add"));
	chat.press(&["d", "o", "c", "s", "enter"]);
	assert!(chat.setting("mcp-add").unwrap()["warning"].is_string());
	assert_eq!(chat.settings().props()["editing"]["draft"], "docs");
	assert!(!file.exists());
	chat.press(&["escape"]);
	assert!(chat.setting("mcp-add").unwrap().get("warning").is_none());
	chat.set("mcp-add", json!("-e TOKEN=s3cret docs npx some-server"));
	let row = place(&mut chat, "docs").expect("the new server");
	assert!(!chat.setting(&row).unwrap().to_string().contains("s3cret"));
	chat.set(&row, json!(false));
	assert!(
		std::fs::read_to_string(&file)
			.unwrap()
			.contains("enabled = false")
	);
	assert_eq!(chat.setting(&row).unwrap()["control"]["on"], false);
	chat.act("layer.settings", "remove", json!(row));
	assert!(place(&mut chat, "docs").is_some(), "it asks first");
	chat.press(&["escape"]);
	assert_eq!(chat.setting(&row).unwrap()["control"]["on"], false);
	// What is under the pointer now keeps it.
	chat.act("layer.settings", "remove", json!(row));
	let keep = json!(values(&chat.setting(&row).unwrap()).pop().unwrap());
	chat.set(&row, keep);
	assert!(place(&mut chat, "docs").is_some());
	chat.act("layer.settings", "remove", json!(row));
	chat.set(&row, json!("\u{1}remove"));
	assert_eq!(place(&mut chat, "docs"), None);
	assert!(!std::fs::read_to_string(&file).unwrap().contains("docs"));
}

#[test]
fn overview_is_default_for_builtin_agents_with_snapshot_and_aliases() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.id = "codex".into();
	std::fs::create_dir(chat.app.launch.cwd.join(".git")).unwrap();
	chat.submit("/settings", Delivery::FollowUp);
	let page = chat.settings();
	assert_eq!(page.props()["page"], "overview");
	assert_eq!(page.props()["role"], "acp.settings");
	let pages = page.props()["pages"].as_array().unwrap();
	assert!(pages.iter().any(|p| p["id"] == "overview"));
	assert!(pages.iter().any(|p| p["group"].is_string()));
	assert!(!pages.iter().any(|p| p["id"] == "configuration"));
	assert!(!pages.iter().any(|p| p["id"] == "skills"));
	// Legacy page aliases still navigate.
	chat.submit("/settings configuration", Delivery::FollowUp);
	assert_eq!(chat.settings().props()["page"], "general");
	chat.submit("/settings skills", Delivery::FollowUp);
	assert_eq!(chat.settings().props()["page"], "plugins");
	chat.submit("/settings session", Delivery::FollowUp);
	assert_eq!(chat.settings().props()["page"], "overview");
}

#[test]
fn codex_posture_cards_and_trusted_folder_segments() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.id = "codex".into();
	let file = chat.app.launch.cwd.join("config.toml");
	std::fs::write(&file, "").unwrap();
	chat.open_over(&file, "permissions");
	let preset = chat.setting("set:preset").unwrap();
	assert_eq!(preset["control"]["style"], "cards");
	assert_eq!(values(&preset), ["ask_approval", "approve_for_me", "full_access", "look_only"]);
	assert!(preset["control"]["options"][0]["meta"].is_string());
	assert_eq!(preset["control"]["options"][2]["tone"], "bad");
	chat.set("set:preset", json!("approve_for_me"));
	let written = std::fs::read_to_string(&file).unwrap();
	assert!(written.contains("approvals_reviewer = \"auto_review\""), "{written}");
	assert_eq!(chat.setting("set:preset").unwrap()["control"]["value"], "approve_for_me");
	// Switch to project scope to test trust_level exists on user scope.
	let folder = chat.app.launch.cwd.clone();
	chat.set("set:projects.*.trust_level/+", json!(format!("{}=untrusted", folder.display())));
	let real = std::fs::canonicalize(&folder).unwrap();
	let row = chat
		.setting(&format!("set:projects.*.trust_level/{}", real.display()))
		.unwrap();
	assert_eq!(row["control"]["style"], "segmented");
	let opts = row["control"]["options"].as_array().unwrap();
	assert_eq!(opts.iter().find(|o| o["value"] == "trusted").unwrap()["tone"], "ok");
	assert_eq!(opts.iter().find(|o| o["value"] == "untrusted").unwrap()["tone"], "warn");
}

#[test]
fn agy_legacy_model_picker_and_sandbox_gap_warning() {
	use stencil_acp::ext::legacy;
	let models = legacy::Models {
		current:   "m1".into(),
		available: vec![
			legacy::Model {
				id:          "m1".into(),
				name:        "Gemini 4 Neon (High)".into(),
				description: None,
			},
			legacy::Model {
				id:          "m2".into(),
				name:        "Gemini 4 Carbon (Low)".into(),
				description: None,
			},
		],
	};
	assert_eq!(crate::overlays::settings::models("agy", &[], Some(&models)), vec![
		("Gemini 4 Neon (High)".into(), "Gemini 4 Neon (High)".into()),
		("Gemini 4 Carbon (Low)".into(), "Gemini 4 Carbon (Low)".into()),
	]);
	assert_eq!(crate::overlays::settings::models("other", &[], Some(&models))[0].0, "m1");
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.id = "agy".into();
	let file = chat.app.launch.cwd.join("agy-settings.json");
	std::fs::write(&file, "{}").unwrap();
	chat.open_over(&file, "permissions");
	chat.set("set:toolPermission", json!("proceed-in-sandbox"));
	let row = chat.setting("set:toolPermission").unwrap();
	assert_eq!(row["control"]["style"], "cards");
	assert!(
		row["warning"]
			.as_str()
			.is_some_and(|w| w.contains("Sandbox")),
		"{row}"
	);
	chat.set("set:enableTerminalSandbox", json!(true));
	assert!(chat.setting("set:toolPermission").unwrap()["warning"].is_null());
}

#[test]
fn opencode_grants_reorder_with_move_actions() {
	let initial = r#"{"permissions":[{"action":"read","resource":"*","effect":"allow"},{"action":"shell","resource":"git push *","effect":"ask"}]}"#;
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.id = "opencode".into();
	let file = chat.app.launch.cwd.join("opencode.json");
	std::fs::write(&file, initial).unwrap();
	chat.open_over(&file, "permissions");
	let first = chat.setting("set:permissions/0").unwrap();
	assert_eq!(first["badge"], "#1 · read");
	assert_eq!(first["control"]["options"][0]["tone"], "ok");
	assert_eq!(first["control"]["options"][1]["tone"], "warn");
	assert_eq!(first["control"]["options"][2]["tone"], "bad");
	chat.act("layer.settings", "move-down", json!("set:permissions/0"));
	let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
	assert_eq!(saved["permissions"][0]["action"], "shell");
	assert_eq!(saved["permissions"][1]["action"], "read");
	assert_eq!(chat.setting("set:permissions/0").unwrap()["badge"], "#1 · shell");
	chat.act("layer.settings", "move-up", json!("set:permissions/1"));
	let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
	assert_eq!(saved["permissions"][0]["action"], "read");
}

#[test]
fn vibe_copilot_scope_notes_and_pi_settings() {
	// Vibe per-tool matrix and scope note.
	let mut vibe = open("vibe", "tools");
	vibe.set("scope", json!("project"));
	let node = vibe.settings();
	let scope_note = node
		.child_nodes()
		.iter()
		.find(|c| c.props().get("role").and_then(Value::as_str) == Some("acp.settings.scope"))
		.and_then(|c| {
			c.child_nodes().iter().find(|n| {
				n.props().get("role").and_then(Value::as_str) == Some("acp.settings.scope-note")
			})
		});
	assert!(scope_note.is_some(), "vibe project scope should show trusted folder note");
	let bash = vibe.setting("set:tools.*.permission/bash").unwrap();
	assert_eq!(bash["control"]["style"], "segmented");
	assert_eq!(values(&bash), ["", "always", "ask", "never"]);
	assert_eq!(bash["control"]["options"][1]["tone"], "ok");
	assert_eq!(bash["control"]["options"][2]["tone"], "warn");
	assert_eq!(bash["control"]["options"][3]["tone"], "bad");

	// Copilot 20-key scope note and user-only mcp_settings visible on project
	// scope.
	let mut copilot = open("copilot", "mcp");
	copilot.set("scope", json!("project"));
	let node = copilot.settings();
	let note = node
		.child_nodes()
		.iter()
		.find(|c| c.props().get("role").and_then(Value::as_str) == Some("acp.settings.scope"))
		.and_then(|c| {
			c.child_nodes().iter().find(|n| {
				n.props().get("role").and_then(Value::as_str) == Some("acp.settings.scope-note")
			})
		});
	assert!(note.is_some(), "copilot project scope should show 20-key note");
	assert!(copilot.setting("set:enableAllGithubMcpTools").is_some());

	// Pi settings read/write.
	let mut pi = open("pi", "model");
	let file = pi.app.launch.cwd.join(".pi/settings.json");
	pi.set("scope", json!("project"));
	pi.set("set:defaultThinkingLevel", json!("high"));
	pi.act("layer.settings", "page", json!("workflow"));
	pi.set("set:steeringMode", json!("all"));
	let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
	assert_eq!(saved["defaultThinkingLevel"], "high");
	assert_eq!(saved["steeringMode"], "all");
	pi.act("layer.settings", "page", json!("overview"));
	assert_eq!(pi.settings().props()["page"], "overview");
}
