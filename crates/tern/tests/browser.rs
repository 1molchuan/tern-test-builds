//! Browser automation end to end against a real `tern daemon` on a
//! temporary socket: scripts' ops reach one window (the focused one, else
//! the newest; the one a block was opened in once pinned), fail at once
//! with no window and when the window holding them leaves; a JSON script
//! (omp's `browser` tool) gets the same answers by id and hands its pages
//! back when it disconnects; and a headless Tern window attached to the
//! daemon runs them: `open` floats a browser block over the owner without
//! taking focus (with `how`, docks a focused one by it), `state`, `events`
//! and `close` answer, runtime ops answer the headless error.
#![cfg(unix)]

use std::{
	path::{Path, PathBuf},
	process::{Child, Command, Output},
	thread,
	time::{Duration, Instant},
};

use json_script::JsonScript;
use serde_json::{Value, json};
use stencil_tern::daemon::{
	client::{Client, Update, Welcome},
	wire::ClientKind,
};
use stencil_webview::WebDocument as _;

use crate::{checkout, json_script};

/// A daemon on its own socket, killed when dropped.
struct Daemon {
	/// The process.
	child:  Child,
	/// Its socket.
	socket: PathBuf,
}

impl Drop for Daemon {
	fn drop(&mut self) {
		let _ = self.child.kill();
		let _ = self.child.wait();
		let _ = std::fs::remove_file(&self.socket);
		let _ = std::fs::remove_file(self.socket.with_added_extension("state"));
	}
}

/// Starts `tern daemon` on a fresh socket; blocks run `/bin/sh` there.
fn daemon(name: &str) -> Daemon {
	let socket =
		std::env::temp_dir().join(format!("tern-browser-{name}-{}.sock", std::process::id()));
	let _ = std::fs::remove_file(&socket);
	let child = Command::new(checkout::tern())
		.args(["daemon", "--socket"])
		.arg(&socket)
		.env("SHELL", "/bin/sh")
		.spawn()
		.expect("the daemon starts");
	Daemon { child, socket }
}

/// Connects as `kind`, waiting for the daemon to listen.
fn connect(socket: &Path, kind: ClientKind) -> (Client, Welcome) {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		match Client::connect_as(socket, kind, "") {
			Ok(attached) => return attached,
			Err(error) if Instant::now() >= deadline => {
				panic!("no daemon on {}: {error}", socket.display())
			},
			Err(_) => thread::sleep(Duration::from_millis(20)),
		}
	}
}

/// `tern browser OP` against the daemon on `socket`, started.
fn browser(socket: &Path, op: &Value) -> Child {
	Command::new(checkout::tern())
		.args(["browser", &op.to_string(), "--timeout", "15"])
		.env("TERN_DAEMON_SOCKET", socket)
		.env_remove("TERN_PANE_SOCKET")
		.env_remove("TERN_WINDOW_KEY")
		.env_remove("TERN_WINDOW_SOCKET")
		.stdout(std::process::Stdio::piped())
		.stderr(std::process::Stdio::piped())
		.spawn()
		.expect("tern browser runs")
}

/// What a finished `tern browser` printed, parsed, and whether it exited 0.
fn answer_of(output: &Output) -> (Value, bool) {
	let text = String::from_utf8_lossy(&output.stdout);
	let answer = serde_json::from_str(&text).unwrap_or_else(|e| {
		panic!(
			"tern browser printed no JSON ({e}): {text} / {}",
			String::from_utf8_lossy(&output.stderr)
		)
	});
	(answer, output.status.success())
}

/// The next op window `window` is asked to run: its call id and JSON.
fn next_call(window: &Client) -> (u64, Value) {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		let call = window.updates().into_iter().find_map(|u| match u {
			Update::BrowserCall { call, json, .. } => Some((call, json)),
			_ => None,
		});
		if let Some((call, json)) = call {
			return (call, serde_json::from_str(&json).expect("ops are JSON"));
		}
		assert!(Instant::now() < deadline, "the window got no op");
		thread::sleep(Duration::from_millis(10));
	}
}

/// Asks `op` on `script`'s connection in a thread; its answer, parsed.
fn ask(script: &Client, op: Value) -> thread::JoinHandle<Value> {
	let script = script.clone();
	stencil_thread::Builder::new("browser-ask", stencil_thread::Qos::User)
		.spawn(move || {
			let answer = script
				.browser(&op.to_string(), Some(Duration::from_secs(10)))
				.expect("an answer");
			serde_json::from_str(&answer).expect("answers are JSON")
		})
		.expect("spawn")
}

#[test]
fn ops_reach_the_focused_window_stay_with_the_window_a_block_opened_in_and_fail_without_one() {
	let d = daemon("relay");
	let (script, _) = connect(&d.socket, ClientKind::Cli);

	// No window: an error at once, and `tern browser` exits 1 with it.
	let output = browser(&d.socket, &json!({ "op": "blocks" }))
		.wait_with_output()
		.expect("tern browser ends");
	let (answer, ok) = answer_of(&output);
	assert!(!ok, "an error answer fails the command");
	assert_eq!(answer["error"]["kind"], "no_window", "{answer}");

	// A window that runs no browser ops (a `tern web serve` tab) never
	// gets one, focused or newest.
	let (web_tab, _) = connect(&d.socket, ClientKind::Window);
	take_focus(&web_tab);
	let asked = ask(&script, json!({ "op": "blocks" }));
	assert_eq!(asked.join().expect("answered")["error"]["kind"], "no_window");

	// Among the windows that do, the one that said hello last gets
	// block-less ops, until another takes focus.
	let (first, _) = connect(&d.socket, ClientKind::Window);
	offer(&first);
	let (second, _) = connect(&d.socket, ClientKind::Window);
	offer(&second);
	let (_newest, _) = connect(&d.socket, ClientKind::Window);
	let asked = ask(&script, json!({ "op": "blocks" }));
	let (call, op) = next_call(&second);
	assert_eq!(op, json!({ "op": "blocks" }), "relayed as sent");
	first.answer_browser(call, String::from(r#"{"ok":{"from":"first"}}"#));
	second.answer_browser(call, String::from(r#"{"ok":{"blocks":[]}}"#));
	assert_eq!(
		asked.join().expect("answered"),
		json!({ "ok": { "blocks": [] } }),
		"only the callee answers"
	);
	take_focus(&first);

	// An open the first window answers pins its block there.
	let asked = ask(&script, json!({ "op": "open", "owner": 3 }));
	let (call, _) = next_call(&first);
	first.answer_browser(call, String::from(r#"{"ok":{"block":42,"url":"about:blank"}}"#));
	assert_eq!(asked.join().expect("answered")["ok"]["block"], 42);
	take_focus(&second);
	let pinned = ask(&script, json!({ "op": "state", "block": 42 }));
	let (call, op) = next_call(&first);
	assert_eq!(op["block"], 42, "the block's own window");
	first.answer_browser(call, String::from(r#"{"ok":{}}"#));
	pinned.join().expect("answered");
	let other = ask(&script, json!({ "op": "state", "block": 7 }));
	let (call, _) = next_call(&second);
	second.answer_browser(call, String::from(r#"{"ok":{}}"#));
	other.join().expect("answered");

	// The window leaving fails what it held, and its pins go with it.
	let held = ask(&script, json!({ "op": "state", "block": 42 }));
	next_call(&first);
	first.detach();
	assert_eq!(held.join().expect("answered")["error"]["kind"], "window_closed");
	let after = ask(&script, json!({ "op": "state", "block": 42 }));
	let (call, _) = next_call(&second);
	second.answer_browser(call, browser_error_json());
	assert_eq!(after.join().expect("answered")["error"]["kind"], "not_found");
}

#[test]
fn a_json_script_greets_and_gets_each_answer_under_its_own_id() {
	let d = daemon("json");
	let (mut script, _) = JsonScript::connect(&d.socket);

	// No window: an error at once, under the op's id.
	script.send(&json!({ "id": 5, "browser": { "op": "blocks" } }));
	let none = script.next();
	assert_eq!((&none["id"], &none["browser"]["error"]["kind"]), (&json!(5), &json!("no_window")));

	// A message kind this daemon does not know is skipped; answers come back
	// by id in the order the window gives them.
	let (window, _) = connect(&d.socket, ClientKind::Window);
	offer(&window);
	script.send(&json!({ "id": 6, "capture": {} }));
	script.send(&json!({ "id": 7, "browser": { "op": "open", "owner": 3, "url": "about:blank" } }));
	let (open, op) = next_call(&window);
	assert_eq!(op, json!({ "op": "open", "owner": 3, "url": "about:blank" }), "relayed as sent");
	script.send(&json!({ "id": 8, "browser": { "op": "blocks" } }));
	let (blocks, _) = next_call(&window);
	window.answer_browser(blocks, String::from(r#"{"ok":{"blocks":[]}}"#));
	window.answer_browser(open, String::from(r#"{"ok":{"block":42}}"#));
	assert_eq!(script.next(), json!({ "id": 8, "browser": { "ok": { "blocks": [] } } }));
	assert_eq!(script.next(), json!({ "id": 7, "browser": { "ok": { "block": 42 } } }));

	// A window answer that is not JSON still reaches the script as JSON.
	script.send(&json!({ "id": 9, "browser": { "op": "state", "block": 42 } }));
	let (state, _) = next_call(&window);
	window.answer_browser(state, String::from(r#"{"ok":"#));
	let broken = script.next();
	assert_eq!((&broken["id"], &broken["browser"]["error"]["kind"]), (&json!(9), &json!("failed")));
}

/// Window `window` runs browser ops, and the daemon has heard it.
fn offer(window: &Client) {
	window.offer_browsers();
	window.inspect().expect("the daemon answers in order");
}

/// Window `window` takes focus, and the daemon has heard it.
fn take_focus(window: &Client) {
	window.focus(false);
	window.focus(true);
	window.inspect().expect("the daemon answers in order");
}

/// A `not_found` error answer.
fn browser_error_json() -> String {
	stencil_tern::daemon::browser_error("not_found", "no browser block 42 in this window")
}

/// A headless Tern window attached to the daemon on `socket`, showing one
/// block (returned once the daemon has its structure).
#[cfg(target_os = "macos")]
fn window(socket: &Path) -> (stencil_harness::Session<stencil_tern::view::Tern>, u64) {
	use stencil_harness::{Session, Viewport};
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<stencil_tern::view::Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("browser", std::env::temp_dir().join("stencil-browser"), viewport, false, "")
		.expect("tern boots");
	let (client, welcome) = connect(socket, ClientKind::Window);
	let app = session.app();
	app.session.settings.shell = String::from("/bin/sh");
	app.session.attach(client, welcome);
	app.render();
	let shell = session
		.app()
		.session
		.focus_id()
		.expect("the window's block");
	let deadline = Instant::now() + Duration::from_secs(10);
	while !listed(socket).contains(&shell) {
		assert!(Instant::now() < deadline, "the daemon never got the window's structure");
		frames(&mut session, 50);
	}
	(session, shell)
}

/// Lets `session` run `ms` milliseconds of frames, in real time too.
#[cfg(target_os = "macos")]
fn frames(session: &mut stencil_harness::Session<stencil_tern::view::Tern>, ms: u64) {
	let (result, _) = session.control(&format!("wait {ms}"));
	result.expect("wait");
	thread::sleep(Duration::from_millis(ms));
}

/// `tern ls --json`'s blocks of the first tab, as JSON.
#[cfg(target_os = "macos")]
fn blocks(socket: &Path) -> Vec<Value> {
	let output = Command::new(checkout::tern())
		.args(["ls", "--json"])
		.env("TERN_DAEMON_SOCKET", socket)
		.env_remove("TERN_PANE_SOCKET")
		.env_remove("TERN_WINDOW_KEY")
		.output()
		.expect("tern ls runs");
	let ls: Value = serde_json::from_slice(&output.stdout).expect("tern ls --json prints JSON");
	ls["sessions"][0]["tabs"][0]["blocks"]
		.as_array()
		.cloned()
		.unwrap_or_default()
}

/// The ids `tern ls` lists in the first tab.
#[cfg(target_os = "macos")]
fn listed(socket: &Path) -> Vec<u64> {
	blocks(socket)
		.iter()
		.filter_map(|b| b["id"].as_u64())
		.collect()
}

/// Runs `tern browser OP` while `session` runs frames; its answer and
/// whether it exited 0.
#[cfg(target_os = "macos")]
fn run(
	session: &mut stencil_harness::Session<stencil_tern::view::Tern>,
	socket: &Path,
	op: &Value,
) -> (Value, bool) {
	let mut child = browser(socket, op);
	let deadline = Instant::now() + Duration::from_secs(20);
	while child.try_wait().expect("tern browser runs").is_none() {
		assert!(Instant::now() < deadline, "tern browser {op} never answered");
		frames(session, 16);
	}
	answer_of(&child.wait_with_output().expect("its output"))
}

#[cfg(target_os = "macos")]
#[test]
fn a_headless_snapshot_fails_without_driving_and_keeps_the_sync_page_read() {
	use stencil_plugins::{
		api::json,
		clock::Clock,
		vm::{Awaitable, Context, Owner, Profile, Setup, Vm},
	};
	use stencil_tern::view::{automation, read};
	use stencil_webview::WebEvent;

	let d = daemon("snapshot");
	let (mut session, _) = window(&d.socket);
	let fixture = checkout::crate_dir().join("goldens/fixtures/browser/snapshot.html");
	let url = format!("file://{}", fixture.display());
	let block = session
		.app()
		.session
		.new_browser(&url, stencil_tern::session::file::Where::Beside);
	session
		.app()
		.session
		.web_event(block, &WebEvent::Title(String::from("Snapshot fixture")));
	session.app().render();
	assert!(!session.app().automation.drives(block));

	let (snapshot, ok) = run(
		&mut session,
		&d.socket,
		&json!({
			"op": "snapshot", "block": block,
		}),
	);
	assert!(!ok);
	assert_eq!(snapshot["error"]["kind"], "failed", "{snapshot}");
	assert_eq!(snapshot["error"]["message"], "a headless session shows no pages");
	assert!(!session.app().automation.drives(block));
	assert!(!automation::new_window(session.app(), block, "https://example.com"));
	let value = read::read(session.app(), block, &read::Caps::default()).expect("page facts");
	assert_eq!(value["url"], url);
	assert_eq!(value["title"], "Snapshot fixture");
	let (blocks, ok) = run(&mut session, &d.socket, &json!({ "op": "blocks" }));
	assert!(ok, "{blocks}");
	assert_eq!(
		blocks["ok"]["blocks"],
		json!([{
			"block": block, "url": url, "title": "Snapshot fixture", "owner": null, "shown": true,
			"driven": false,
		}]),
		"the user's own browser block is listed, undriven"
	);

	// The same executor settles the original VM's awaitable, not a callback-only
	// API.
	let scratch = tempfile::tempdir().expect("VM scratch directory");
	let vm = Vm::new(Setup {
		context: Context::Window,
		owner:   Owner {
			id:   String::from("browser-test"),
			name: String::from("Browser test"),
			dir:  scratch.path().to_owned(),
		},
		data:    scratch.path().join("lua"),
		profile: Profile::Plugin,
		wake:    stencil_thread::Wake::Noop,
		clock:   Clock::default(),
	})
	.expect("window VM");
	let events = Awaitable::hold(vm.lua(), "browser").expect("events awaitable");
	let events_id = events.borrow::<Awaitable>().expect("events id").id;
	automation::call(
		session.app(),
		vm.lua(),
		events_id,
		&json!({
			"op": "events", "block": block,
		}),
	);
	let events = json::to_json(
		&vm.outcome(events_id)
			.expect("sync events")
			.expect("events result envelope"),
	)
	.expect("events JSON");
	assert_eq!(events["ok"]["events"], json!([]));
	assert!(!session.app().automation.drives(block), "Lua events are non-driving");

	let pending = Awaitable::hold(vm.lua(), "browser").expect("awaitable");
	let id = pending.borrow::<Awaitable>().expect("awaitable id").id;
	automation::call(
		session.app(),
		vm.lua(),
		id,
		&json!({
			"op": "snapshot", "block": block,
		}),
	);
	let deadline = Instant::now() + Duration::from_secs(10);
	let answer = loop {
		if let Some(answer) = vm.outcome(id) {
			break answer.expect("browser result envelope");
		}
		assert!(Instant::now() < deadline, "Lua browser awaitable never settled");
		frames(&mut session, 16);
	};
	let answer = json::to_json(&answer).expect("JSON result");
	assert_eq!(answer["error"]["kind"], "failed", "{answer}");

	let late = Awaitable::hold(vm.lua(), "browser").expect("reset awaitable");
	let late_id = late.borrow::<Awaitable>().expect("awaitable id").id;
	automation::call(
		session.app(),
		vm.lua(),
		late_id,
		&json!({
			"op": "snapshot", "block": block,
		}),
	);
	automation::cancel(session.app(), vm.lua());
	frames(&mut session, 50);
	assert!(vm.outcome(late_id).is_none(), "a reset VM's late result is dropped");
	assert!(!session.app().automation.drives(block));

	let (action, ok) = run(
		&mut session,
		&d.socket,
		&json!({
			"op": "act", "block": block, "action": "fill", "ref": "e1", "text": "Grace",
		}),
	);
	assert!(!ok);
	assert_eq!(action["error"]["kind"], "failed", "{action}");
	assert_eq!(action["error"]["message"], "a headless session shows no pages");
	assert!(session.app().automation.drives(block), "actions enable Tern driving");
}

#[cfg(target_os = "macos")]
#[test]
fn a_headless_window_opens_a_browser_over_the_owner_and_answers_its_ops() {
	let d = daemon("window");
	let (mut session, shell) = window(&d.socket);

	// Open floats a browser block over the owner, the focus staying put.
	let open = json!({
		"op": "open", "owner": shell, "url": "https://example.com", "width": 1024, "height": 700,
	});
	let (answer, ok) = run(&mut session, &d.socket, &open);
	assert!(ok, "{answer}");
	let block = answer["ok"]["block"].as_u64().expect("the new block");
	assert_eq!(answer["ok"]["url"], "https://example.com");
	let app = session.app();
	assert_eq!(app.session.focus_id(), Some(shell), "the focus stays on the owner");
	let pip = app.session.pip(block).expect("it floats");
	assert_eq!((pip.owner, pip.natural), (shell, Some(stencil_ui::gfx::Size::new(1024.0, 700.0))));
	assert_eq!(
		app.session
			.pane(block)
			.and_then(|p| p.page())
			.map(|p| &p.profile),
		Some(&stencil_webview::WebProfile::Named(String::from("agent")))
	);
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		let listed = blocks(&d.socket);
		let entry = listed.iter().find(|b| b["id"] == block);
		if let Some(entry) = entry {
			assert_eq!(entry["pip"]["owner"], shell);
			assert_eq!(entry["browser"], "https://example.com");
			break;
		}
		assert!(
			Instant::now() < deadline,
			"the structure never showed the browser block: {listed:?}"
		);
		frames(&mut session, 50);
	}

	// Tern-level ops answer from the window.
	let (state, ok) = run(&mut session, &d.socket, &json!({ "op": "state", "block": block }));
	assert!(ok, "{state}");
	assert_eq!(state["ok"]["url"], "https://example.com");
	assert_eq!(
		(state["ok"]["width"].as_f64(), state["ok"]["height"].as_f64()),
		(Some(1024.0), Some(700.0))
	);
	assert_eq!(state["ok"]["shown"], true);
	let (listed, _) = run(&mut session, &d.socket, &json!({ "op": "blocks" }));
	assert_eq!(
		listed["ok"]["blocks"],
		json!([{
			"block": block, "url": "https://example.com", "title": "", "owner": shell,
			"shown": true, "driven": true,
		}])
	);
	let (events, _) =
		run(&mut session, &d.socket, &json!({ "op": "events", "block": block, "after": 0 }));
	assert!(events["ok"]["events"].is_array(), "{events}");
	assert_eq!(events["ok"]["dropped"], 0);
	let (viewport, ok) = run(
		&mut session,
		&d.socket,
		&json!({ "op": "viewport", "block": block, "width": 800, "height": 600 }),
	);
	assert!(ok, "{viewport}");
	assert_eq!(
		session.app().session.pip(block).and_then(|p| p.natural),
		Some(stencil_ui::gfx::Size::new(800.0, 600.0))
	);
	let (bad, ok) = run(&mut session, &d.socket, &json!({ "op": "goto", "block": block }));
	assert!(!ok);
	assert_eq!(bad["error"]["kind"], "invalid", "{bad}");
	let (terminal, _) = run(&mut session, &d.socket, &json!({ "op": "state", "block": shell }));
	assert_eq!(terminal["error"]["kind"], "not_found", "a terminal is no browser block");
	let (nowhere, _) = run(&mut session, &d.socket, &json!({ "op": "open", "owner": 999_999 }));
	assert_eq!(nowhere["error"]["kind"], "not_found", "{nowhere}");
	let (huge, _) = run(
		&mut session,
		&d.socket,
		&json!({ "op": "viewport", "block": block, "width": 1e100, "height": 600 }),
	);
	assert_eq!(huge["error"]["kind"], "invalid", "{huge}");
	let (unread, _) = run(&mut session, &d.socket, &json!({ "op": "dialog", "block": block }));
	assert_eq!(unread["error"]["kind"], "invalid", "a dialog answer names `accept`: {unread}");

	// Runtime ops reach the page, which a headless session does not show.
	let (eval, ok) = run(
		&mut session,
		&d.socket,
		&json!({
			"op": "eval", "block": block, "function": "() => document.title",
		}),
	);
	assert!(!ok);
	assert_eq!(eval["error"]["kind"], "failed", "{eval}");
	assert_eq!(eval["error"]["message"], "a headless session shows no pages");

	// Release hands the block back to the user: it stays, undriven.
	let (released, ok) = run(&mut session, &d.socket, &json!({ "op": "release", "block": block }));
	assert!(ok, "{released}");
	let app = session.app();
	assert!(!app.automation.drives(block) && app.session.pane(block).is_some());

	// Close takes the block away; a block the user closes is gone too.
	let (closed, ok) = run(&mut session, &d.socket, &json!({ "op": "close", "block": block }));
	assert!(ok, "{closed}");
	assert!(session.app().session.pane(block).is_none());
	let (gone, _) = run(&mut session, &d.socket, &json!({ "op": "state", "block": block }));
	assert_eq!(gone["error"]["kind"], "not_found");
	let (again, _) = run(&mut session, &d.socket, &json!({ "op": "open", "owner": shell }));
	let user_closed = again["ok"]["block"].as_u64().expect("another block");
	let app = session.app();
	app.session.close_pane(user_closed);
	app.render();
	let (gone, _) = run(&mut session, &d.socket, &json!({ "op": "blocks" }));
	assert_eq!(gone["ok"]["blocks"], json!([]), "{gone}");
}

#[cfg(target_os = "macos")]
#[test]
fn an_open_with_how_docks_a_focused_page_by_the_owner_or_in_its_place_until_it_closes() {
	let d = daemon("docked");
	let (mut session, shell) = window(&d.socket);
	let leaves = |session: &mut stencil_harness::Session<stencil_tern::view::Tern>| {
		let app = session.app();
		let at = app.session.tab_of(shell).expect("the shell's tab");
		app.session.tabs[at].root.leaves()
	};

	// Beside: a split to the owner's right, focused.
	let beside =
		json!({ "op": "open", "owner": shell, "url": "https://example.com", "how": "beside" });
	let (answer, ok) = run(&mut session, &d.socket, &beside);
	assert!(ok, "{answer}");
	let page = answer["ok"]["block"].as_u64().expect("the new block");
	assert_eq!(leaves(&mut session), [shell, page]);
	let app = session.app();
	assert_eq!(app.session.focus_id(), Some(page));
	assert!(app.session.pip(page).is_none(), "docked, it does not float");
	let (closed, ok) = run(&mut session, &d.socket, &json!({ "op": "close", "block": page }));
	assert!(ok, "{closed}");

	// Over: the owner's slot until the page closes, the owner parked.
	let over = json!({ "op": "open", "owner": shell, "url": "https://example.com", "how": "over" });
	let (answer, ok) = run(&mut session, &d.socket, &over);
	assert!(ok, "{answer}");
	let page = answer["ok"]["block"].as_u64().expect("the new block");
	let app = session.app();
	assert!(app.session.parked(shell));
	assert_eq!(app.session.focus_id(), Some(page));

	// Handed to the user and out of sight, it still answers: a script
	// watching for it to close is not fooled by a tab switch.
	let (released, ok) = run(&mut session, &d.socket, &json!({ "op": "release", "block": page }));
	assert!(ok, "{released}");
	let app = session.app();
	app.session.new_tab();
	app.render();
	frames(&mut session, 100);
	let (state, ok) = run(&mut session, &d.socket, &json!({ "op": "state", "block": page }));
	assert!(ok, "{state}");
	assert_eq!(state["ok"]["shown"], false, "{state}");

	// Closed, it gives the owner its slot back.
	let (closed, ok) = run(&mut session, &d.socket, &json!({ "op": "close", "block": page }));
	assert!(ok, "{closed}");
	assert!(!session.app().session.parked(shell));
	assert_eq!(leaves(&mut session), [shell]);
	let (gone, _) = run(&mut session, &d.socket, &json!({ "op": "state", "block": page }));
	assert_eq!(gone["error"]["kind"], "not_found", "{gone}");

	// `how` docks: no corner, no parked open, nothing but its three places.
	for op in [
		json!({ "op": "open", "owner": shell, "how": "over", "corner": "tl" }),
		json!({ "op": "open", "owner": shell, "how": "beside", "show": false }),
		json!({ "op": "open", "owner": shell, "how": "tab" }),
	] {
		let (answer, ok) = run(&mut session, &d.socket, &op);
		assert!(!ok);
		assert_eq!(answer["error"]["kind"], "invalid", "{op}: {answer}");
	}
}

#[cfg(target_os = "macos")]
#[test]
fn an_agents_page_shows_in_other_tabs_while_it_works_and_the_users_own_stays_put() {
	use stencil_tern::view::{automation, pip};

	let d = daemon("hidden");
	let (mut session, shell) = window(&d.socket);
	let (answer, ok) = run(&mut session, &d.socket, &json!({ "op": "open", "owner": shell }));
	assert!(ok, "{answer}");
	let block = answer["ok"]["block"].as_u64().expect("the new block");
	// A page of the user's over the same block, which the agent takes over.
	let app = session.app();
	let mine = app
		.session
		.new_browser_pip("https://example.com/mine")
		.expect("the user's page");
	app.render();
	let take = json!({ "op": "events", "block": mine, "after": 0 });
	let (answer, ok) = run(&mut session, &d.socket, &take);
	assert!(ok, "{answer}");
	assert!(session.app().automation.adopted(mine));
	let shown = |session: &mut stencil_harness::Session<stencil_tern::view::Tern>, block: u64| {
		let (state, _) = run(session, &d.socket, &json!({ "op": "state", "block": block }));
		state["ok"]["shown"].clone()
	};

	// The user moves to another tab: while the agent works, its page comes
	// along as a passive card, the focus staying in the tab shown; the
	// user's own page stays in its tab.
	let app = session.app();
	app.session.new_tab();
	app.render();
	frames(&mut session, 1000);
	let goto = json!({ "op": "goto", "block": block, "url": "https://example.com/next" });
	let (answer, ok) = run(&mut session, &d.socket, &goto);
	assert!(ok, "{answer}");
	assert_eq!(shown(&mut session, block), true, "it shows over the tab the user looks at");
	assert_eq!(shown(&mut session, mine), false, "the user's own page stays in its tab");
	let app = session.app();
	let root = app.stage.pane_root(block).expect("the block's view");
	assert!(app.ui.has_class(root, "pip-guest") && !app.ui.has_class(root, "off"));
	let page = app.stage.web(block).expect("the block's view").page();
	let slot = app.ui.web_slot(page).expect("its web view");
	assert_eq!(slot.url, "https://example.com/next", "the web view loads the new address");
	assert_ne!(app.session.focus_id(), Some(block), "the focus stays in the tab shown");

	// The agent stops: its card goes a few seconds later, and comes back
	// with its next op.
	let (waited, _) = session.control("wait 4100");
	waited.expect("wait");
	assert!(!session.app().pip.on_screen(block), "idle, it stays in its own tab");
	let (answer, ok) = run(&mut session, &d.socket, &json!({ "op": "state", "block": block }));
	assert!(ok, "{answer}");
	frames(&mut session, 16);
	assert!(session.app().pip.on_screen(block), "at work again");

	// ⌃⌥⌘P hides it with the tab's own: out of sight, it stays live.
	pip::stash_all(session.app());
	assert_eq!(shown(&mut session, block), false);
	let app = session.app();
	// What a window does before it syncs its web views (headless has none).
	automation::keep_live(app);
	let slot = app.ui.web_slot(page).expect("its web view");
	assert_eq!(
		slot.offstage,
		Some(stencil_ui::gfx::Size::new(1280.0, 800.0)),
		"out of sight, it stays live at its size"
	);
	pip::stash_all(app);
	assert_eq!(shown(&mut session, block), true, "brought back");

	// Released, it is the user's again: only in its own tab, and it hides.
	let (released, ok) = run(&mut session, &d.socket, &json!({ "op": "release", "block": block }));
	assert!(ok, "{released}");
	assert_eq!(shown(&mut session, block), false);
	let app = session.app();
	assert_eq!(app.ui.web_slot(page).and_then(|s| s.offstage), None, "released, it hides");
}

#[cfg(target_os = "macos")]
#[test]
fn a_json_script_disconnecting_hands_its_pages_back() {
	let d = daemon("session");
	let (mut session, shell) = window(&d.socket);
	let socket = d.socket.clone();
	let opening = stencil_thread::Builder::new("json-script", stencil_thread::Qos::User)
		.spawn(move || {
			let (mut script, _) = JsonScript::connect(&socket);
			script.send(&json!({ "id": 1, "browser": { "op": "open", "owner": shell } }));
			let opened = script.next();
			(script, opened)
		})
		.expect("spawn");
	while !opening.is_finished() {
		frames(&mut session, 16);
	}
	let (script, opened) = opening.join().expect("answered");
	let block = opened["browser"]["ok"]["block"]
		.as_u64()
		.expect("the new block");
	assert!(session.app().automation.drives(block));

	drop(script);
	let deadline = Instant::now() + Duration::from_secs(10);
	while session.app().automation.drives(block) {
		assert!(Instant::now() < deadline, "the page stayed driven after its script left");
		frames(&mut session, 16);
	}
	assert!(session.app().session.pip(block).is_some(), "handed back, the page stays");
}

#[cfg(target_os = "macos")]
#[test]
fn a_goto_to_the_address_the_page_shows_reloads_it() {
	use stencil_webview::WebNav;

	let d = daemon("reload");
	let (mut session, shell) = window(&d.socket);
	let url = "https://example.com/";
	let (answer, ok) =
		run(&mut session, &d.socket, &json!({ "op": "open", "owner": shell, "url": url }));
	assert!(ok, "{answer}");
	let block = answer["ok"]["block"].as_u64().expect("the new block");
	let page = session
		.app()
		.stage
		.web(block)
		.expect("the block's view")
		.page();
	session.app().ui.take_web_requests(page);

	let (answer, ok) =
		run(&mut session, &d.socket, &json!({ "op": "goto", "block": block, "url": url }));
	assert!(ok, "{answer}");
	let asked = session.app().ui.take_web_requests(page);
	assert_eq!((asked.load, asked.navs), (false, vec![WebNav::Reload]), "a reload, not a no-op");

	let next = json!({ "op": "goto", "block": block, "url": "https://example.com/next" });
	let (answer, ok) = run(&mut session, &d.socket, &next);
	assert!(ok, "{answer}");
	let asked = session.app().ui.take_web_requests(page);
	assert_eq!((asked.load, asked.navs), (true, vec![]), "another address loads");
}
