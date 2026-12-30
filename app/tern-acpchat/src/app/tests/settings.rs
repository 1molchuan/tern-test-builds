//! Exercise the slash command, the surface's file action, the controls that
//! write the agent's files and the session requests through a scripted chat.

use super::*;
use crate::overlays::settings::{Update, Updater};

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

#[test]
fn only_settings_an_agent_goes_by_are_offered_in_a_projects_file() {
	let mut chat = open("claude", "permissions");
	chat.set("scope", json!("project"));
	let values = |row: Value| -> Vec<String> {
		let options = row["control"]["options"].as_array().unwrap();
		options
			.iter()
			.map(|option| option["value"].as_str().unwrap().to_owned())
			.collect()
	};
	let modes = values(chat.setting("set:permissions.defaultMode").unwrap());
	assert_eq!(modes, ["", "default", "acceptEdits", "plan", "dontAsk"]);
	chat.act("layer.settings", "page", json!("general"));
	assert!(chat.setting("set:effortLevel").is_some());
	chat.set("scope", json!("user"));
	assert!(chat.setting("set:effortLevel").is_none(), "the newer models ignore it there");
}

#[test]
fn keys_edit_a_text_and_pick_from_a_menu() {
	let mut chat = open("claude", "general");
	chat.set("scope", json!("local"));
	chat.press(&["m", "o", "d", "e", "l", "enter", "o", "p", "u", "s"]);
	assert_eq!(chat.settings().props()["editing"]["draft"], "opus");
	chat.press(&["enter"]);
	let file = chat.app.launch.cwd.join(".claude/settings.local.json");
	let read = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
	assert_eq!(read(), json!({"model": "opus"}));
	// Escape leaves the text, then the search, then the page.
	chat.press(&["enter", "x", "escape"]);
	assert_eq!(read(), json!({"model": "opus"}));
	chat.press(&["escape"]);
	chat.act("layer.settings", "page", json!("permissions"));
	chat.press(&["down", "down", "enter", "down", "down", "down", "enter"]);
	assert_eq!(read()["permissions"]["defaultMode"], "plan");
	chat.press(&["escape"]);
	assert!(!chat.app.overlays.contains("settings"));
}

#[test]
fn a_file_that_does_not_parse_offers_the_editor_instead_of_controls() {
	let mut chat = open("claude", "general");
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
	chat.set(&row, json!("off"));
	assert!(
		std::fs::read_to_string(&file)
			.unwrap()
			.contains("enabled = false")
	);
	assert_eq!(chat.setting(&row).unwrap()["control"]["value"], "off");
	chat.set(&row, json!("remove"));
	assert!(place(&mut chat, "docs").is_some(), "it asks first");
	chat.press(&["escape"]);
	assert_eq!(chat.setting(&row).unwrap()["control"]["k"], "choice");
	chat.set(&row, json!("remove"));
	chat.act("layer.settings", "edit", json!(row));
	assert_eq!(place(&mut chat, "docs"), None);
	assert!(!std::fs::read_to_string(&file).unwrap().contains("docs"));
}
