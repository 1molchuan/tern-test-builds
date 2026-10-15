//! Shared readers agree with native fixture models and keep surface reads
//! bounded.

#![cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]

mod hermetic;

use serde_json::{Value, json};
use stencil_tern::view::{
	Tern,
	read::{self, Caps},
};
use stencil_window::{Session, Viewport};

fn run(session: &mut Session<Tern>, line: &str) -> Option<Value> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|error| panic!("{line}: {error}"))
}

fn shown(session: &mut Session<Tern>) -> Value {
	let app = session.app();
	let id = app.session.focus_id().expect("a focused fixture");
	read::read(app, id, &Caps::default()).expect("a read")
}

fn compare(reader: &Value, golden: &Value, fields: &[&str]) {
	for field in fields {
		assert_eq!(reader[*field], golden[*field], "field {field}");
	}
}

fn native_info(session: &mut Session<Tern>, kind: &str) {
	let app = session.app();
	let pane = app.session.focused().unwrap();
	let input = stencil_tern::plugins::PaneInput::of(&app.session, pane);
	let info = read::info(app, pane);
	assert_eq!(info["kind"], kind);
	for key in ["program", "at_prompt", "running", "last", "busy", "exited"] {
		assert!(info.get(key).is_none(), "{kind} has no shell field {key}");
	}
	assert_eq!(input.value()["program"], input.program, "formatter program is unchanged");
	let description = stencil_tern::view::carly::tools::describe(app, pane);
	assert!(!description.contains(" · last `"));
	assert!(!description.contains(" · running `"));
	run(
		session,
		concat!(
			"carly lua \"local p = cx.session:pane('@focused'); local function check(q) ",
			"for _, k in {'program', 'at_prompt', 'running', 'last', 'busy', 'exited'} do ",
			"assert(q[k] == nil, k) end end; check(p); for _, q in cx.session:panes() do ",
			"if q.pane == p.pane then check(q); return true end end; error('pane missing')\"",
		),
	);
	run(session, "carly last \"true\"");
}

#[test]
fn native_reads_match_golden_models_and_surface_wire() {
	let mut session = hermetic::session("read");
	session
		.open(
			"read",
			std::env::temp_dir().join("stencil-read"),
			Viewport { width: 1200.0, height: 800.0, scale: 1.0 },
			false,
			"",
		)
		.expect("tern boots");
	run(&mut session, "ready");
	run(&mut session, "run \"false\"");
	run(&mut session, "ready");
	let app = session.app();
	let pane = app.session.focused().expect("the shell");
	let info = read::info(app, pane);
	assert_eq!(info["last"]["line"], "false");
	assert_eq!(info["last"]["status"], 1);
	assert_eq!(info["at_prompt"], true);
	assert!(info["running"].is_null());

	for (command, state_key, object, fields) in [
		(
			"board fixture checklist",
			"board_blocks",
			false,
			&["path", "phase", "view", "filter", "hide_done"][..],
		),
		(
			"sqlite fixture sample",
			"sqlite_blocks",
			true,
			&["path", "memory", "phase", "read_only", "dirty", "area"][..],
		),
		(
			"notebook fixture tour",
			"notebook_blocks",
			false,
			&["path", "phase", "kernel", "dirty", "active"][..],
		),
		(
			"profile fixture tern",
			"profile_blocks",
			true,
			&["process", "pid", "samples", "thread", "focus", "query"][..],
		),
		("screen open", "screen_blocks", false, &["host", "display", "control", "failure"][..]),
	] {
		run(&mut session, command);
		let state = run(&mut session, "state").expect("golden state");
		let blocks = if object {
			&state[state_key]["blocks"]
		} else {
			&state[state_key]
		};
		let reader = shown(&mut session);
		compare(&reader, &blocks[0], fields);
		assert!(!read::text(reader["kind"].as_str().unwrap(), &reader, 1500).is_empty());
		if state_key == "board_blocks" {
			native_info(&mut session, "board");
		}
		if state_key == "notebook_blocks" {
			let cells = reader["cells"].as_array().unwrap();
			let golden = blocks[0]["cells"].as_array().unwrap();
			let (cell, golden) = cells
				.iter()
				.zip(golden)
				.find(|(cell, _)| {
					cell["source"]
						.as_str()
						.is_some_and(|source| source.chars().count() > 80)
				})
				.expect("tour includes a cell with substantial source");
			assert_eq!(
				cell["source"]
					.as_str()
					.unwrap()
					.chars()
					.take(80)
					.collect::<String>(),
				golden["source"].as_str().unwrap()
			);
		}
	}

	run(&mut session, "git open fixture");
	let state = run(&mut session, "state").unwrap();
	let reader = shown(&mut session);
	let repo = &state["git_blocks"]["blocks"][0]["repo"];
	assert_eq!(reader["root"], repo["path"]);
	compare(&reader, repo, &["ready", "head", "operation", "stashes", "running"]);
	native_info(&mut session, "git");

	let path =
		std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("goldens/fixtures/files/sample.rs");
	run(&mut session, &format!("file open {:?} split", path.to_string_lossy()));
	let state = run(&mut session, "state").unwrap();
	let reader = shown(&mut session);
	compare(&reader, &state["file_blocks"][0], &["path", "host", "mode", "dirty", "load"]);
	assert!(
		reader["lines"]
			.as_array()
			.is_some_and(|lines| !lines.is_empty())
	);

	run(&mut session, "procs open");
	let app = session.app();
	let id = app.session.focus_id().unwrap();
	let reader = read::read(app, id, &Caps { rows: 2, ..Caps::default() }).unwrap();
	assert!(reader["sampled"].is_boolean());
	assert!(reader["rows"].as_array().unwrap().len() <= 2);

	run(&mut session, "plugins fixtures");
	run(&mut session, "palette \"New Counter\"");
	run(&mut session, "key Enter");
	run(&mut session, "plugins expect \"Count: 0\"");
	let app = session.app();
	let id = app.session.focus_id().unwrap();
	let wire = read::surface(app, id, None, &Caps::default()).unwrap();
	assert_eq!(wire["surface"]["role"], "plugin.hello.counter");
	assert_eq!(wire["surface"]["mode"], "screen");
	assert_eq!(wire["main"]["id"], "main");
	assert!(wire["main"]["c"].is_array());
	let brief = read::surface(app, id, Some("main"), &Caps::clamp(&json!({"depth": 0}))).unwrap();
	assert!(brief["main"]["more"].as_u64().is_some_and(|n| n > 0));
	let reader = read::read(app, id, &Caps::default()).unwrap();
	assert!(reader["text"].as_str().unwrap().contains("Count: 0"));
	let view = read::view(app, id, &Caps::default()).expect("visible block UI");
	assert!(view["role"].is_string());
	assert!(view["id"].is_null());
	run(&mut session, "carly lua \"cx.session:event('@focused', {ev = 'action', act = '+'})\"");
	run(&mut session, "plugins expect \"Count: 1\"");
	assert!(
		shown(&mut session)["text"]
			.as_str()
			.unwrap()
			.contains("Count: 1")
	);
	run(&mut session, "tab new");
	assert!(read::view(session.app(), id, &Caps::default()).is_none());
}
