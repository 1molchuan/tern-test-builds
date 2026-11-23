//! Carly inspects native objects, edits preferences and invokes registered
//! actions through the same headless window used by consumers.
#![cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;

use crate::hermetic;

fn run(window: &mut Session<Tern>, command: &str) -> Option<Value> {
	let (result, _) = window.control(command);
	result.unwrap_or_else(|error| panic!("{command}: {error}"))
}

#[cfg(unix)]
struct Process(std::process::Child);

#[cfg(unix)]
impl Drop for Process {
	fn drop(&mut self) {
		let _ = self.0.kill();
		let _ = self.0.wait();
	}
}

/// A process to signal. The headless window lists the synthetic process
/// table and refuses to signal what it shows, so a child that got one of
/// its numbers is started again.
#[cfg(unix)]
fn process() -> Process {
	loop {
		let child = Process(
			std::process::Command::new("/bin/sleep")
				.arg("30")
				.stdin(std::process::Stdio::null())
				.stdout(std::process::Stdio::null())
				.stderr(std::process::Stdio::null())
				.spawn()
				.expect("a process to signal"),
		);
		if !stencil_procs::is_synthetic(child.0.id()) {
			return child;
		}
	}
}

fn answer(window: &mut Session<Tern>, name: &str, args: Value) -> Value {
	run(window, &format!("carly tool {name} {args}"));
	run(window, "state").expect("window state")["carly"]["last_tool"].clone()
}

fn tool(window: &mut Session<Tern>, name: &str, args: Value) -> Value {
	let answer = answer(window, name, args);
	assert_eq!(answer["error"], false, "{name}: {answer}");
	serde_json::from_str(answer["text"].as_str().expect("tool text")).expect("structured answer")
}

#[test]
fn native_objects_preferences_sessions_and_actions() {
	let mut window = hermetic::session("carly-objects");
	window
		.open(
			"carly-objects",
			std::env::temp_dir().join("stencil-carly-objects"),
			Viewport { width: 1200.0, height: 800.0, scale: 1.0 },
			false,
			"",
		)
		.expect("Tern boots");
	run(&mut window, "ready");
	let initial = tool(&mut window, "inspect", json!({}));
	let original = initial["current_session"].as_u64().unwrap();
	assert_eq!(initial["hosts"]["rows"][0]["kind"], "local");
	assert_eq!(initial["hosts"]["rows"][0]["id"], 0);
	assert_eq!(initial["panes"]["rows"][0]["kind"], "terminal");
	assert!(initial["tabs"]["rows"][0]["layout"].is_object());
	assert_eq!(initial["panes"]["rows"][0]["pane"], initial["focused_pane"]);
	let hosts = tool(&mut window, "inspect", json!({"object":"hosts"}));
	assert_eq!(hosts, initial["hosts"]);

	let agent_command = if cfg!(windows) {
		"ping -t 127.0.0.1"
	} else {
		"sleep 30"
	};
	let configured = tool(
		&mut window,
		"configure",
		json!({"settings": {
			"theme":"Light", "layout":"Studio", "font_size":14,
			"font_family":"monospace", "tabs":"Vertical", "tabs_autohide":false,
			"widgets":[], "pane_headers":"Always", "confirm_close":"always", "material":"Solid",
			"density":"Islands", "opacity":80, "blur":20, "scrollback_lines":1200,
			"shell":"/bin/sh", "agent_command":agent_command,
			"new_tabs":"Home", "new_blocks":"Agent", "agent_placement":"new_tab",
			"copy_on_select":true, "carly.model":"@default",
			"notebook":{"start_on_open":true}
		}}),
	);
	assert_eq!(configured["settings"]["theme"], "Light");
	assert_eq!(configured["settings"]["layout"], "Studio");
	assert_eq!(configured["settings"]["scrollback_lines"], 1200);
	assert_eq!(configured["settings"]["carly.model"], "@default");
	assert_eq!(configured["settings"]["notebook.start_on_open"], true);
	assert_eq!(configured["ephemeral"], true);
	assert_eq!(window.app().session.settings.font_size, 14);
	assert_eq!(window.app().session.settings.shell, "/bin/sh");
	assert_eq!(window.app().session.settings.agent_command, agent_command);
	let overview = tool(&mut window, "inspect", json!({"object":"settings"}));
	assert!(!overview["themes"].as_array().unwrap().is_empty());
	let settings = overview["settings"].as_object().unwrap();
	for (key, value) in configured["settings"].as_object().unwrap() {
		assert_eq!(&settings[key], value, "{key}");
	}
	let changed = overview["changed"].as_array().unwrap();
	assert!(changed.contains(&json!("notebook.start_on_open")));
	assert!(!changed.contains(&json!("frame_rate")));
	let notebook = tool(&mut window, "inspect", json!({"object":"settings", "prefix":"notebook"}));
	for (key, entry) in notebook["settings"].as_object().unwrap() {
		assert!(key.starts_with("notebook."), "{key}");
		assert!(!entry["doc"].as_str().unwrap().is_empty(), "{key}");
		assert_eq!(&entry["value"], &settings[key], "{key}");
	}
	let layout = tool(&mut window, "inspect", json!({"object":"settings", "prefix":"layout"}));
	assert!(
		layout["settings"]["layout"]["enum"]
			.as_array()
			.unwrap()
			.contains(&json!("Studio"))
	);
	let opacity = tool(&mut window, "inspect", json!({"object":"settings", "prefix":"opacity"}));
	assert_eq!(opacity["settings"]["opacity"]["range"], json!({"min": 0, "max": 100}));
	let unknown = answer(&mut window, "inspect", json!({"object":"settings", "prefix":"no_such_"}));
	assert_eq!(unknown["error"], true, "{unknown}");
	for patch in [
		json!({"font_size":15, "layout":"typo"}),
		json!({"font_size":15, "opacity":101}),
		json!({"font_size":15, "theme_dark":"not-a-real-tern-theme"}),
		json!({"font_size":15, "arbitrary_settings":true}),
	] {
		let rejected = answer(&mut window, "configure", json!({"settings":patch}));
		assert_eq!(rejected["error"], true, "{rejected}");
		assert_eq!(
			tool(&mut window, "inspect", json!({"object":"settings"})),
			overview,
			"invalid patch applied partially"
		);
	}
	tool(&mut window, "configure", json!({"settings":{"new_blocks":"Shell", "new_tabs":"Focused"}}));
	let created =
		tool(&mut window, "session", json!({"operation":"create", "name":"Carly objects"}));
	let created_id = created["created"].as_u64().unwrap();
	assert_ne!(created_id, original);
	tool(&mut window, "session", json!({"operation":"rename", "name":"Carly renamed"}));
	let switched = tool(&mut window, "session", json!({"operation":"switch", "session":original}));
	assert_eq!(switched["current_session"], original);
	let current = tool(&mut window, "inspect", json!({"object":"tabs"}));
	assert!(
		current["rows"]
			.as_array()
			.unwrap()
			.iter()
			.all(|tab| tab["session"] == original)
	);
	let all = tool(&mut window, "inspect", json!({"all_sessions":true}));
	assert!(
		all["tabs"]["rows"]
			.as_array()
			.unwrap()
			.iter()
			.any(|tab| tab["session"] == created_id)
	);
	let capped =
		tool(&mut window, "inspect", json!({"object":"tabs", "all_sessions":true, "rows":1}));
	assert_eq!(capped["rows"].as_array().unwrap().len(), 1);
	assert!(capped["more"].as_u64().unwrap() >= 1);
	tool(&mut window, "session", json!({"operation":"switch", "session":"Carly renamed"}));
	tool(&mut window, "session", json!({"operation":"close", "session":created_id}));
	assert!(
		tool(&mut window, "session", json!({}))["rows"]
			.as_array()
			.unwrap()
			.iter()
			.all(|session| session["id"] != created_id)
	);
	tool(&mut window, "session", json!({"operation":"switch", "session":original}));

	assert_eq!(answer(&mut window, "actions", json!({"action":"new_agent_block"}))["error"], false);
	let agent_id = window.app().session.focus_id().unwrap();
	let agents = tool(&mut window, "inspect", json!({"object":"agents"}));
	assert!(
		agents["rows"]
			.as_array()
			.unwrap()
			.iter()
			.any(|agent| agent["pane"] == agent_id && agent["agent_command"] == agent_command),
		"{agents}"
	);
	for (command, kind) in [
		("board fixture checklist", "board"),
		("sqlite fixture sample", "database"),
		("notebook fixture tour", "notebook"),
		("git open fixture", "git"),
		("profile fixture tern", "profile"),
		("screen open", "screen"),
	] {
		run(&mut window, command);
		let focused = window.app().session.focus_id().unwrap();
		let block = tool(&mut window, "inspect", json!({"object":"block"}));
		assert_eq!(block["kind"], kind);
		assert_eq!(block["info"]["pane"], focused);
		let panes = tool(&mut window, "inspect", json!({"object":"panes"}));
		assert!(
			panes["rows"]
				.as_array()
				.unwrap()
				.iter()
				.any(|pane| pane["pane"] == focused && pane["kind"] == kind)
		);
	}
	let markdown = tempfile::tempdir().expect("Markdown directory");
	let path = markdown.path().join("objects.md");
	std::fs::write(&path, "# Carly objects\n\nNative Markdown document.\n").unwrap();
	let code = format!("cx:open({:?}, 'tab')", path.to_string_lossy());
	let opened = answer(&mut window, "lua", json!({ "code": code }));
	assert_eq!(opened["error"], false, "{opened}");
	run(&mut window, "ready");
	let document = tool(&mut window, "inspect", json!({"object":"block"}));
	assert_eq!(document["kind"], "file");
	assert!(document.to_string().contains("Native Markdown document"));

	assert_eq!(
		answer(&mut window, "actions", json!({"action":"new_browser_block"}))["error"],
		false
	);
	let browser = tool(&mut window, "inspect", json!({"object":"block"}));
	assert_eq!(browser["kind"], "browser");
	assert!(browser["url"].is_string());

	run(&mut window, "plugins fixtures");
	let discovered = tool(&mut window, "actions", json!({"query":"New Counter"}));
	let action = discovered["actions"]
		.as_array()
		.unwrap()
		.iter()
		.find(|action| action["kind"] == "plugin")
		.expect("registered Counter action");
	let action_id = action["id"].as_str().unwrap().to_owned();
	let ran = answer(&mut window, "actions", json!({"action":action_id}));
	assert_eq!(ran["error"], false, "{ran}");
	run(&mut window, "plugins expect \"Count: 0\"");
	let block = tool(&mut window, "inspect", json!({"object":"block"}));
	assert_eq!(block["kind"], "plugin");
	assert!(block["text"].as_str().unwrap().contains("Count: 0"));
	let builtin = tool(&mut window, "actions", json!({"query":"zoom"}));
	let zoom = builtin["actions"]
		.as_array()
		.unwrap()
		.iter()
		.find(|action| action["id"] == "zoom")
		.expect("built-in zoom");
	let label = zoom["label"].as_str().unwrap();
	let before = window.app().session.tab().unwrap().zoomed;
	assert_eq!(answer(&mut window, "actions", json!({"action":label}))["error"], false);
	assert_eq!(window.app().session.tab().unwrap().zoomed, !before);
	assert_eq!(
		answer(&mut window, "actions", json!({"action":"not.a.registered.action"}))["error"],
		true
	);
	for args in [
		json!({"operation":"signal", "pid":0, "signal":"terminate"}),
		json!({"operation":"signal", "pid":1, "signal":"typo"}),
		json!({"operation":"signal", "pid":"not-a-pid", "signal":"kill"}),
	] {
		let rejected = answer(&mut window, "processes", args);
		assert_eq!(rejected["error"], true);
		let error: Value = serde_json::from_str(rejected["text"].as_str().unwrap()).unwrap();
		assert_eq!(error["kind"], "invalid_input");
	}
	#[cfg(unix)]
	{
		for signal in ["interrupt", "hangup", "terminate", "kill"] {
			let mut child = process();
			let pid = child.0.id();
			for name in ["stop", "continue", signal] {
				let result = tool(
					&mut window,
					"processes",
					json!({"operation":"signal", "pid":pid, "signal":name}),
				);
				assert_eq!(result["signaled"], true);
				assert_eq!(result["pid"], pid);
				assert_eq!(result["signal"], name);
			}
			// A process may inherit ignored interrupt/hangup dispositions;
			// delivering those signals need not end it.
			if matches!(signal, "interrupt" | "hangup") {
				let _ = child.0.kill();
			}
			assert!(!child.0.wait().expect("signaled child exits").success());
			let missing = answer(
				&mut window,
				"processes",
				json!({"operation":"signal", "pid":pid, "signal":"terminate"}),
			);
			assert_eq!(missing["error"], true);
			let error: Value = serde_json::from_str(missing["text"].as_str().unwrap()).unwrap();
			assert_eq!(error["kind"], "not_found");
		}
	}
	let listed = tool(&mut window, "processes", json!({"rows":2}));
	assert_eq!(listed["sampled"], true);
	assert!(listed["processes"].as_array().unwrap().len() <= 2);
	for process in listed["processes"].as_array().unwrap() {
		assert!(process["pid"].is_u64());
		assert!(process["name"].is_string());
		assert!(process["command"].is_array());
	}
	let sample = tool(&mut window, "inspect", json!({"object":"processes", "rows":2}));
	assert!(sample["sampled"].is_boolean());
	if sample["sampled"] == true {
		assert!(sample["processes"].as_array().unwrap().len() <= 2);
	}
}
