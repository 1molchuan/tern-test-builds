//! What the settings pages make of files that others write too: the user by
//! hand, an older version of the agent, another chat.

use super::*;

/// The settings of agent `id` over `files`, all in one folder, on `page`.
struct Over {
	chat: Chat,
	dir:  tempfile::TempDir,
}

impl Over {
	fn new(id: &str, page: &str, files: &[(Scope, &str, &str)]) -> Self {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		chat.app.launch.agent.id = id.into();
		chat.app.launch.open_file = Some(std::sync::Arc::new(|_| Ok(())));
		let dir = tempfile::tempdir().unwrap();
		let file = |(scope, name, text): &(Scope, &str, &str)| {
			let path = dir.path().join(name);
			std::fs::write(&path, text).unwrap();
			File { scope: *scope, path, under: Vec::new() }
		};
		let places = Places { files: files.iter().map(file).collect(), ..Places::default() };
		let launch = &chat.app.launch;
		let settings = Settings::new(launch, places, Vec::new(), Vec::new(), Update::default());
		chat.app.overlays.open(settings.unwrap());
		chat.act("layer.settings", "page", json!(page));
		Self { chat, dir }
	}

	fn text(&self, name: &str) -> String {
		std::fs::read_to_string(self.dir.path().join(name)).unwrap()
	}

	fn write(&self, name: &str, text: &str) {
		std::fs::write(self.dir.path().join(name), text).unwrap();
	}

	/// The hint of row `id` and whether it only offers the file.
	fn told(&mut self, id: &str) -> (String, bool) {
		let row = self
			.chat
			.setting(id)
			.unwrap_or_else(|| panic!("no row {id}"));
		let hint = row["hint"].as_str().unwrap_or_default().to_owned();
		(hint, row["control"]["k"] == "action")
	}

	/// How many settings the column says the file has of page `id`.
	fn count(&self, id: &str) -> u64 {
		let node = self.chat.app.overlays.nodes().pop().unwrap();
		let pages = node.props()["pages"].clone();
		let mut pages = pages.as_array().unwrap().iter();
		let page = pages.find(|page| page["id"] == id).unwrap();
		page["changed"].as_u64().unwrap_or_default()
	}
}

/// What takes the entry of a row out, once it asked.
const REMOVE: &str = "\u{1}remove";

#[test]
fn what_a_file_sets_under_an_older_key_is_shown_and_left_to_it() {
	let before = r#"{
  "agent": {"build": {"prompt": "Mine", "permission": {"bash": "ask"}}},
  "small_model": "a/b",
  "snapshot": false,
  "permission": {"edit": "ask"}
}"#;
	let mut over = Over::new("opencode", "roles", &[(Scope::User, "opencode.json", before)]);
	let (hint, file) = over.told("set:agents.build.model");
	assert!(file && hint.contains("agent.build") && hint.contains("prompt"), "{hint}");
	assert!(
		over
			.told("set:agents.title.model")
			.0
			.contains("small_model")
	);
	assert!(!over.told("set:agents.plan.model").1, "nothing older of it");
	assert_eq!(["roles", "changes", "tools"].map(|page| over.count(page)), [3, 1, 0]);
	// A model for it would take the place of its prompt and rules.
	over.chat.set("set:agents.plan.model", json!("a/b"));
	assert!(over.text("opencode.json").contains("\"prompt\": \"Mine\""));
	over.chat.act("layer.settings", "page", json!("changes"));
	assert!(over.told("set:snapshots").0.contains("false"));
	// Rules of both kinds count.
	over
		.chat
		.act("layer.settings", "page", json!("permissions"));
	over
		.chat
		.set("set:permissions/+", json!("bash git push * deny"));
	assert!(
		over
			.told("set:permissions/\u{1}file")
			.0
			.contains("permission")
	);
	assert!(over.chat.setting("set:permissions/0").is_some());

	// The newer entry stands, whatever the older one says.
	let both = r#"{"agent": {"build": {"prompt": "Mine"}}, "agents": {"build": {"model": "a/b"}}}"#;
	let mut over = Over::new("opencode", "roles", &[(Scope::User, "opencode.json", both)]);
	assert!(!over.told("set:agents.build.model").1);
	let codex = "[agents]\nmax_threads = 6\n";
	let mut over = Over::new("codex", "agents", &[(Scope::User, "config.toml", codex)]);
	let (hint, file) = over.told("set:agents.max_concurrent_threads_per_session");
	assert!(file && hint.contains("agents.max_threads: 6"), "{hint}");
}

#[test]
fn a_setting_whose_section_holds_something_else_is_left_to_the_file() {
	let off = r#"{"websearch": false, "skills": {"paths": ["./a"]}}"#;
	let mut over = Over::new("opencode", "tools", &[(Scope::User, "opencode.json", off)]);
	let (hint, file) = over.told("set:websearch.provider");
	assert!(file && hint.contains("false"), "{hint}");
	assert_eq!(over.count("tools"), 1);
	over.chat.act("layer.settings", "page", json!("extensions"));
	assert!(over.told("set:skills/\u{1}file").0.contains("paths"));
	assert!(over.chat.setting("set:skills/+").is_none(), "there is no list to add to");
	assert_eq!(over.text("opencode.json"), off);
}

#[test]
fn a_file_told_to_win_is_the_one_that_does() {
	let hint = |page: &str, scope: &str, id: &str, user: &str, project: &str| {
		let files = [(Scope::User, "user.json", user), (Scope::Project, "project.json", project)];
		let mut over = Over::new("claude", page, &files);
		over.chat.set("scope", json!(scope));
		over.told(id).0
	};
	let cap = |scope: &str, user: &str, project: &str| {
		let text = |level: &str| format!("{{\"maxEffortLevel\": \"{level}\"}}");
		hint("model", scope, "set:maxEffortLevel", &text(user), &text(project))
	};
	// The lowest cap, wherever it is.
	assert!(!cap("user", "low", "high").contains("project.json"));
	assert!(cap("project", "low", "high").contains("user.json"));
	assert!(cap("user", "high", "low").contains("project.json"));
	assert!(!cap("user", "low", "low").contains("project.json"), "both say so");
	// As a rule, the file of the project.
	let id = "set:permissions.defaultMode";
	let mode = |mode: &str| format!("{{\"permissions\": {{\"defaultMode\": \"{mode}\"}}}}");
	let told = |project: &str| hint("permissions", "user", id, &mode("auto"), &mode(project));
	assert!(told("plan").contains("project.json"));
	assert!(!told("bypassPermissions").contains("project.json"), "it can't ask for that");
}

#[test]
fn a_permission_profile_takes_the_place_of_the_sandbox_in_its_own_file() {
	let profile = "default_permissions = \"mine\"\n";
	let files = [(Scope::User, "user.toml", profile), (Scope::Project, "project.toml", "")];
	let mut over = Over::new("codex", "permissions", &files);
	assert!(over.chat.setting("set:sandbox_mode").unwrap()["disabled"].is_string());
	over.chat.set("scope", json!("project"));
	assert!(over.chat.setting("set:sandbox_mode").unwrap()["disabled"].is_null());
	// The other way round the project's profile wins over the user's mode.
	let files = [
		(Scope::User, "user.toml", "sandbox_mode = \"read-only\"\n"),
		(Scope::Project, "project.toml", profile),
	];
	let mut over = Over::new("codex", "permissions", &files);
	let row = over.chat.setting("set:sandbox_mode").unwrap();
	assert!(row["disabled"].is_null());
	assert!(row["hint"].as_str().unwrap().contains("project.toml"), "{row}");
}

#[test]
fn a_folder_is_written_as_codex_compares_it_and_a_provider_by_a_name_there_is() {
	let mut over = Over::new("codex", "permissions", &[(Scope::User, "config.toml", "")]);
	let folder = over.dir.path().join("work");
	std::fs::create_dir(&folder).unwrap();
	let add = "set:projects.*.trust_level/+";
	over.chat.set(add, json!("work=untrusted"));
	assert!(over.chat.setting(add).unwrap()["warning"].is_string());
	assert_eq!(over.text("config.toml"), "", "a relative one means nothing");
	over
		.chat
		.set(add, json!(format!("{}/=untrusted", folder.display())));
	let real = std::fs::canonicalize(&folder).unwrap();
	let row = format!("set:projects.*.trust_level/{}", real.display());
	assert_eq!(over.chat.setting(&row).unwrap()["control"]["value"], "untrusted");

	let own = "[model_providers.mine]\nname = \"Mine\"\n";
	let mut over = Over::new("codex", "providers", &[(Scope::User, "config.toml", own)]);
	let row = over.chat.setting("set:model_provider").unwrap();
	assert!(values(&row).contains(&"mine"));
	let other = values(&row).pop().unwrap().to_owned();
	over.chat.set("set:model_provider", json!(other));
	over.chat.press(&["O", "p", "e", "n", "A", "I", "enter"]);
	assert!(over.chat.setting("set:model_provider").unwrap()["warning"].is_string());
	assert_eq!(over.text("config.toml"), own, "no chat would start with that");
	over.chat.set("set:model_provider", json!("mine"));
	assert!(
		over
			.text("config.toml")
			.contains("model_provider = \"mine\"")
	);
}

#[test]
fn holding_enter_takes_out_one_entry_and_a_press_that_came_too_early_none() {
	let roots = "[sandbox_workspace_write]\nwritable_roots = [\"/a\", \"/b\", \"/c\"]\n";
	let mut over = Over::new("codex", "permissions", &[(Scope::User, "config.toml", roots)]);
	let first = "set:sandbox_workspace_write.writable_roots/0";
	over.chat.act("layer.settings", "edit", json!(first));
	over.chat.act("layer.settings", "edit", json!(first));
	assert_eq!(over.text("config.toml"), roots);
	over
		.chat
		.press(&["enter", "enter", "enter", "enter", "enter"]);
	assert!(over.text("config.toml").contains("[\"/b\", \"/c\"]"), "{}", over.text("config.toml"));
	over.chat.act("layer.settings", "edit", json!(first));
	over.chat.set(first, json!(REMOVE));
	assert!(over.text("config.toml").contains("[\"/c\"]"));
}

#[test]
fn what_no_control_can_put_back_is_not_written_over() {
	let table = "[approval_policy.granular]\nrules = false # ours\n";
	let mut over = Over::new("codex", "permissions", &[(Scope::User, "config.toml", table)]);
	assert!(over.told("set:preset").1);
	over.chat.set("set:preset", json!("ask_approval"));
	assert_eq!(over.text("config.toml"), table);
	// Enter in a field nobody typed in.
	let words = "developer_instructions = \"\"\"\nBriefly.\n\"\"\"\n";
	let mut over = Over::new("codex", "personal", &[(Scope::User, "config.toml", words)]);
	over
		.chat
		.act("layer.settings", "edit", json!("set:developer_instructions"));
	over.chat.press(&["enter"]);
	assert_eq!(over.text("config.toml"), words);
	assert!(over.chat.setting("restart").is_none(), "nothing changed");
	// A number is one, whatever its sign.
	over
		.chat
		.act("layer.settings", "page", json!("permissions"));
	over.chat.set("set:auto_review.timeout_ms", json!("-0"));
	assert!(over.text("config.toml").contains("timeout_ms = 0\n"));
}

#[test]
fn a_rule_goes_by_what_is_in_the_file_when_it_is_moved() {
	let rules = r#"{"permissions": {"allow": ["Bash(rm *)", "Edit"], "ask": ["Edit"]}}"#;
	let mut over = Over::new("claude", "permissions", &[(Scope::User, "settings.json", rules)]);
	over.chat.set("set:rules/2.1", json!("permissions.ask"));
	let read = |over: &Over| serde_json::from_str::<Value>(&over.text("settings.json")).unwrap();
	assert_eq!(read(&over)["permissions"], json!({"allow": ["Bash(rm *)"], "ask": ["Edit"]}));
	// Another chat took it out meanwhile.
	over.write("settings.json", r#"{"permissions": {"ask": ["Edit"]}}"#);
	over.chat.set("set:rules/2.0", json!("permissions.ask"));
	assert_eq!(read(&over)["permissions"], json!({"ask": ["Edit"]}));
	// Or moved it.
	over.write("settings.json", r#"{"permissions": {"allow": ["Read", "Edit"]}}"#);
	over
		.chat
		.act("layer.settings", "page", json!("permissions"));
	over.write("settings.json", r#"{"permissions": {"allow": ["Edit", "Write"]}}"#);
	over.chat.set("set:rules/2.1", json!("permissions.deny"));
	assert_eq!(read(&over)["permissions"], json!({"allow": ["Write"], "deny": ["Edit"]}));
	// Of two rules that say the same, the one meant changes.
	let rule = r#"{"action": "shell", "resource": "git *", "effect": "ask"}"#;
	let twice = format!("{{\"permissions\": [{rule}, {rule}]}}");
	let mut over = Over::new("opencode", "permissions", &[(Scope::User, "o.json", &twice)]);
	over.chat.set("set:permissions/1", json!("deny"));
	let list = serde_json::from_str::<Value>(&over.text("o.json")).unwrap()["permissions"].clone();
	assert_eq!((&list[0]["effect"], &list[1]["effect"]), (&json!("ask"), &json!("deny")));
}

#[test]
fn servers_that_cant_be_read_lead_to_the_file_to_blame() {
	let mut chat = open("claude", "mcp");
	let (tx, rx) = flume::unbounded();
	chat.app.launch.open_file = Some(std::sync::Arc::new(move |path| {
		tx.send(path.to_owned()).unwrap();
		Ok(())
	}));
	let cwd = chat.app.launch.cwd.clone();
	std::fs::create_dir(cwd.join(".claude")).unwrap();
	std::fs::write(cwd.join(".mcp.json"), r#"{"mcpServers": {"a": {"command": "b"}}}"#).unwrap();
	let local = cwd.join(".claude/settings.local.json");
	std::fs::write(&local, "{").unwrap();
	chat.submit("/settings mcp", Delivery::FollowUp);
	let row = chat.setting("mcp-broken:1").expect("the project's servers");
	assert!(
		row["hint"]
			.as_str()
			.unwrap()
			.ends_with("settings.local.json"),
		"{row}"
	);
	chat.act("layer.settings", "edit", json!("mcp-broken:1"));
	assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), local);
}
