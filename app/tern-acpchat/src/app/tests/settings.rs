//! Exercise the slash command, the surface's file action and the session
//! requests through a scripted chat.

use super::*;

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
	chat.app.key(&mut chat.ui, &chord("enter"));
	let page = chat.app.overlays.nodes().pop().unwrap();
	assert_eq!(page.kind(), "prefs");
	assert_eq!(page.props()["sections"].as_array().unwrap().len(), 1);
	for key in ["f", "a", "s", "t", "enter"] {
		chat.app.key(&mut chat.ui, &chord(key));
	}
	let set = &chat.wire(1)[0];
	assert_eq!(set["method"], "session/set_config_option");
	assert_eq!(set["params"]["configId"], "option:fast");
	assert_eq!(set["params"]["value"], true);
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), Ok(json!({"configOptions": options})));
	chat.app.render(&mut chat.ui);
	let page = chat.app.overlays.nodes().pop().unwrap();
	let rows = page.props()["sections"][0]["rows"].as_array().unwrap();
	assert_eq!(rows.len(), 1);
	assert_eq!(rows[0]["control"]["on"], false, "the agent's answer wins");
	for key in ["escape", "end", "enter", "down", "enter"] {
		chat.app.key(&mut chat.ui, &chord(key));
	}
	let set = &chat.wire(2)[1];
	assert_eq!(set["params"]["configId"], "depth");
	assert_eq!(set["params"]["value"], "long");
}
