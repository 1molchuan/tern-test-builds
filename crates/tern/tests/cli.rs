//! The scripting commands end to end: `tern ls`, `tern inspect`, `tern
//! split`, `tern move`, `tern run`, `tern wait`, `tern capture`, `tern
//! events` and `tern open` against a real `tern daemon` on a temporary
//! socket, with a stand-in window that publishes a structure and adopts the
//! ones the commands publish (edits made at once all landing), and with a
//! real window session that must show what the commands add and keep it
//! when it publishes again; and `tern plugin` on a temporary plugins
//! directory with no daemon.
#![cfg(unix)]

use std::{
	io::{BufRead as _, BufReader},
	path::{Path, PathBuf},
	process::{Child, Command, Output, Stdio},
	thread,
	time::{Duration, Instant},
};

use flume::Receiver;
use serde_json::{Value, json};
use stencil_term::Config;
use stencil_tern::{
	daemon::{
		client::{Client, Update, Welcome},
		script::{Launch, Script},
		wire::{ClientKind, Spawn},
	},
	layout::Axis,
	session::{Session, Tab},
	settings::Settings,
	view::Tern,
};

use crate::{checkout, daemon::StopsServing};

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
		let _ = std::fs::remove_file(state_of(&self.socket));
	}
}

/// The state file of the daemon on `socket`.
fn state_of(socket: &Path) -> PathBuf {
	socket.with_added_extension("state")
}

/// Starts `tern daemon` on a fresh socket; blocks run `/bin/sh` as their
/// login shell there.
fn daemon(name: &str) -> Daemon {
	let socket = std::env::temp_dir().join(format!("tern-cli-{name}-{}.sock", std::process::id()));
	let _ = std::fs::remove_file(&socket);
	let _ = std::fs::remove_file(state_of(&socket));
	let child = Command::new(checkout::tern())
		.args(["daemon", "--socket"])
		.arg(&socket)
		.env("SHELL", "/bin/sh")
		.spawn()
		.expect("the daemon starts");
	Daemon { child, socket }
}

/// Connects a window, waiting for the daemon to listen.
fn connect(socket: &Path) -> (Client, Welcome) {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		match Client::connect_to(socket) {
			Ok(attached) => return attached,
			Err(error) if Instant::now() >= deadline => {
				panic!("no daemon on {}: {error}", socket.display())
			},
			Err(_) => thread::sleep(Duration::from_millis(20)),
		}
	}
}

/// `tern ARGS…` against the daemon on `socket`, not started.
fn command(socket: &Path, args: &[&str]) -> Command {
	let mut command = Command::new(checkout::tern());
	command
		.args(args)
		.env("TERN_DAEMON_SOCKET", socket)
		.env_remove("TERN_PANE_SOCKET")
		.env_remove("TERN_WINDOW_SOCKET")
		.env_remove("TERN_WINDOW_KEY");
	command
}

/// `tern ARGS…` against the daemon on `socket`.
fn tern(socket: &Path, args: &[&str]) -> Output {
	command(socket, args).output().expect("tern runs")
}

/// What `tern ARGS…` printed, asserting it succeeded.
fn ok(socket: &Path, args: &[&str]) -> String {
	let output = tern(socket, args);
	assert!(
		output.status.success(),
		"tern {args:?} failed ({}): {}",
		output.status,
		String::from_utf8_lossy(&output.stderr)
	);
	String::from_utf8(output.stdout).expect("UTF-8 output")
}

/// What `tern ARGS… --json` printed, parsed.
fn json_of(socket: &Path, args: &[&str]) -> Value {
	let text = ok(socket, args);
	serde_json::from_str(&text)
		.unwrap_or_else(|e| panic!("tern {args:?} printed no JSON ({e}): {text}"))
}

/// The next structure the window gets from the daemon.
fn next_layout(window: &Client) -> Value {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		let layout = window.updates().into_iter().find_map(|u| match u {
			Update::Layout { json, .. } => Some(json),
			_ => None,
		});
		if let Some(json) = layout {
			return serde_json::from_str(&json).expect("the structure is JSON");
		}
		assert!(Instant::now() < deadline, "the window got no structure");
		thread::sleep(Duration::from_millis(20));
	}
}

/// Asks `probe` until it has an answer.
fn eventually<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		if let Some(found) = probe() {
			return found;
		}
		assert!(Instant::now() < deadline, "waited for {what}");
		thread::sleep(Duration::from_millis(50));
	}
}

/// `tern events` running, its lines parsed as they come; killed when
/// dropped.
struct Feed {
	/// The process.
	child: Child,
	/// Its events.
	lines: Receiver<Value>,
}

impl Feed {
	/// Starts `tern events ARGS…` against the daemon on `socket`.
	fn start(socket: &Path, args: &[&str]) -> Self {
		let mut child = Command::new(checkout::tern())
			.arg("events")
			.args(args)
			.env("TERN_DAEMON_SOCKET", socket)
			.env_remove("TERN_PANE_SOCKET")
			.env_remove("TERN_WINDOW_SOCKET")
			.env_remove("TERN_WINDOW_KEY")
			.stdout(Stdio::piped())
			.spawn()
			.expect("tern events runs");
		let stdout = child.stdout.take().expect("its output");
		let (tx, lines) = flume::unbounded();
		stencil_thread::Builder::new("cli-events", stencil_thread::Qos::User)
			.spawn(move || {
				for line in BufReader::new(stdout).lines().map_while(Result::ok) {
					let event = serde_json::from_str(&line).expect("each line is a JSON event");
					if tx.send(event).is_err() {
						return;
					}
				}
			})
			.expect("spawn");
		Self { child, lines }
	}

	/// Events until one satisfies `done`, which is returned.
	fn until(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
		let deadline = Instant::now() + Duration::from_secs(10);
		loop {
			let left = deadline.saturating_duration_since(Instant::now());
			let event = self
				.lines
				.recv_timeout(left)
				.unwrap_or_else(|error| panic!("no event for {what}: {error}"));
			if done(&event) {
				return event;
			}
		}
	}
}

impl Drop for Feed {
	fn drop(&mut self) {
		let _ = self.child.kill();
		let _ = self.child.wait();
	}
}

#[test]
fn commands_edit_the_structure_every_window_follows_and_drive_blocks() {
	let d = daemon("drive");
	let (window, welcome) = connect(&d.socket);
	let (session, tab, shell) = (welcome.ids, welcome.ids + 1, welcome.ids + 2);
	let tmp = std::env::temp_dir().to_string_lossy().into_owned();
	window.start(Spawn {
		pane:      shell,
		cwd:       tmp.clone(),
		program:   String::from("/bin/sh"),
		args:      vec![String::from("-i")],
		cols:      80,
		rows:      24,
		theme:     None,
		keep_open: false,
		prompt:    None,
		plugin:    None,
		limits:    None,
	});
	window.publish(
		json!({
			"spaces": [{ "id": session, "name": "work" }],
			"space": session,
			"tabs": [{
				"id": tab, "space": session, "name": null, "root": { "Leaf": shell },
				"focus": shell, "zoomed": false,
			}],
			"active": tab,
			"panes": [{ "id": shell, "cwd": tmp, "command": null }],
			"recent": [],
		})
		.to_string(),
	);
	// An answer on the same connection: the structure is in.
	window.inspect().expect("the daemon answers");

	let ls = json_of(&d.socket, &["ls", "--json"]);
	let work = &ls["sessions"][0];
	assert_eq!((&work["name"], &work["shown"]), (&json!("work"), &json!(true)), "{ls:#}");
	let block = &work["tabs"][0]["blocks"][0];
	assert_eq!(block["id"], shell);
	assert_eq!(block["program"], "/bin/sh");
	assert_eq!(block["focused"], true);
	assert!(ok(&d.socket, &["ls"]).contains("work (shown)"));

	let inspect = json_of(&d.socket, &["inspect", "--json"]);
	let clients = inspect["clients"].as_array().expect("clients");
	assert!(clients.iter().any(|c| c["kind"] == "window"), "{inspect:#}");
	// Each client says its window key beside its conn: the first window's
	// is empty, and `--window` takes it as inspect spells it.
	assert!(
		clients
			.iter()
			.any(|c| c["kind"] == "window" && c["window"] == ""),
		"{inspect:#}"
	);
	assert!(ok(&d.socket, &["inspect"]).contains("window \"\""));
	assert!(ok(&d.socket, &["ls", "--window", ""]).contains("work (shown)"));
	let missing = tern(&d.socket, &["ls", "--window", "7"]);
	assert!(!missing.status.success());
	let why = String::from_utf8_lossy(&missing.stderr);
	assert!(why.contains("no window has key 7; window keys: \"\" (the first)"), "{why}");
	assert!(
		inspect["panes"]
			.as_array()
			.expect("panes")
			.iter()
			.any(|p| p["pane"] == shell)
	);

	// Events flow once the feed is subscribed: another client connecting
	// shows it.
	let feed = Feed::start(&d.socket, &["--filter", "client_connected,pane_spawned,layout_changed"]);
	eventually("the feed to hear a client", || {
		ok(&d.socket, &["ls"]);
		feed.lines.recv_timeout(Duration::from_millis(200)).ok()
	});

	// A split starts its block and every window gets it live.
	let created = json_of(&d.socket, &[
		"split",
		&shell.to_string(),
		"right",
		"--keep-open",
		"--json",
		"--",
		"sh",
		"-c",
		"echo hello-$((6*7)); exit 3",
	]);
	assert_eq!((&created["session"], &created["tab"]), (&json!(session), &json!(tab)));
	let new = created["block"].as_u64().expect("the new block");
	let layout = next_layout(&window);
	let split = &layout["tabs"][0]["root"]["Split"];
	assert_eq!(
		(&split["axis"], &split["a"], &split["b"]),
		(&json!("Row"), &json!({ "Leaf": shell }), &json!({ "Leaf": new }))
	);
	assert_eq!(layout["tabs"][0]["focus"], shell, "the focus stays");
	let saved = layout["panes"]
		.as_array()
		.expect("panes")
		.iter()
		.find(|p| p["id"] == new);
	assert_eq!(saved.map(|p| &p["command"]), Some(&json!("sh -c 'echo hello-$((6*7)); exit 3'")));
	assert!(
		window.take_terminal(new, Config::default()).is_some(),
		"the window has the block's screen before the structure naming it"
	);
	feed.until("the spawn", |e| e["event"] == "pane_spawned" && e["pane"] == new);
	feed.until("the structure change", |e| e["event"] == "layout_changed");

	// The block's program exits with 3; kept open, its screen stays.
	let waited = tern(&d.socket, &["wait", &new.to_string(), "--timeout", "20"]);
	assert_eq!(waited.status.code(), Some(3), "{}", String::from_utf8_lossy(&waited.stderr));
	assert!(ok(&d.socket, &["capture", &new.to_string()]).contains("hello-42"));

	// `shell` is the block whose shell is at its prompt.
	ok(&d.socket, &["move", "shell", "right-of", &new.to_string()]);
	let layout = next_layout(&window);
	let split = &layout["tabs"][0]["root"]["Split"];
	assert_eq!((&split["a"], &split["b"]), (&json!({ "Leaf": new }), &json!({ "Leaf": shell })));
	let ls = json_of(&d.socket, &["ls", "--json"]);
	let ids: Vec<&Value> = ls["sessions"][0]["tabs"][0]["blocks"]
		.as_array()
		.expect("blocks")
		.iter()
		.map(|b| &b["id"])
		.collect();
	assert_eq!(ids, [&json!(new), &json!(shell)]);

	// A command typed into the shell runs there.
	ok(&d.socket, &["run", &shell.to_string(), "echo ran-$((6*7))"]);
	eventually("the command's output", || {
		ok(&d.socket, &["capture", &shell.to_string()])
			.contains("ran-42")
			.then_some(())
	});

	// A block moves to window 2, which shows it in a new tab of a session
	// made for it; the first window's sessions hold it no more.
	let (_second, _) =
		Client::connect_as(&d.socket, ClientKind::Window, "2").expect("a second window connects");
	let moved = json_of(&d.socket, &["move", &new.to_string(), "window", "2", "--json"]);
	assert_eq!(moved["block"], new, "{moved:#}");
	let blocks_of = |ls: &Value| -> Vec<Value> {
		ls["sessions"]
			.as_array()
			.expect("sessions")
			.iter()
			.flat_map(|s| s["tabs"].as_array().expect("tabs").clone())
			.flat_map(|t| t["blocks"].as_array().expect("blocks").clone())
			.map(|b| b["id"].clone())
			.collect()
	};
	let there = json_of(&d.socket, &["ls", "--window", "2", "--json"]);
	assert_eq!(blocks_of(&there), [json!(new)], "{there:#}");
	let here = json_of(&d.socket, &["ls", "--json"]);
	assert_eq!(blocks_of(&here), [json!(shell)], "{here:#}");
}

/// A script connected to the daemon on `socket` for the first window,
/// having loaded what runs there.
fn script(socket: &Path) -> Script {
	Script::connect_in(socket, "").expect("the script connects")
}

/// The blocks `tern ls` lists in tabs, in id order, and those it lists in
/// none (`detached`).
fn placed(socket: &Path) -> (Vec<u64>, Vec<u64>) {
	let ls = json_of(socket, &["ls", "--json"]);
	let ids = |blocks: &Value| -> Vec<u64> {
		blocks
			.as_array()
			.into_iter()
			.flatten()
			.filter_map(|b| b["id"].as_u64())
			.collect()
	};
	let mut tabbed: Vec<u64> = ls["sessions"]
		.as_array()
		.into_iter()
		.flatten()
		.flat_map(|s| s["tabs"].as_array().into_iter().flatten())
		.flat_map(|t| ids(&t["blocks"]))
		.collect();
	tabbed.sort_unstable();
	(tabbed, ids(&ls["detached"]))
}

#[test]
fn structure_edits_made_at_once_all_land() {
	let d = daemon("swap");
	let (window, welcome) = connect(&d.socket);
	let (session, tab, shell) = (welcome.ids, welcome.ids + 1, welcome.ids + 2);
	let tmp = std::env::temp_dir().to_string_lossy().into_owned();
	window.start(Spawn {
		pane:      shell,
		cwd:       tmp.clone(),
		program:   String::from("/bin/sh"),
		args:      vec![String::from("-i")],
		cols:      80,
		rows:      24,
		theme:     None,
		keep_open: false,
		prompt:    None,
		plugin:    None,
		limits:    None,
	});
	window.publish(
		json!({
			"spaces": [{ "id": session, "name": "work" }],
			"space": session,
			"tabs": [{
				"id": tab, "space": session, "name": null, "root": { "Leaf": shell },
				"focus": shell, "zoomed": false,
			}],
			"active": tab,
			"panes": [{ "id": shell, "cwd": tmp, "command": null }],
			"recent": [],
		})
		.to_string(),
	);
	window.inspect().expect("the daemon answers");
	let launch = Launch { command: Some(String::from("sleep 60")), ..Launch::default() };

	// Two scripts load the same structure, then each opens a tab: the
	// second edited a structure the first replaced, so its tab goes in over
	// the first's instead of in place of it.
	let (mut a, mut b) = (script(&d.socket), script(&d.socket));
	let one = a.new_tab(session, &launch).expect("a tab");
	let two = b.new_tab(session, &launch).expect("another tab");
	// So do splits of blocks in different tabs.
	let (mut a, mut b) = (script(&d.socket), script(&d.socket));
	let right = a.split(one.block, Axis::Row, &launch).expect("a split");
	let down = b
		.split(two.block, Axis::Column, &launch)
		.expect("another split");
	let mut want = vec![shell, one.block, two.block, right.block, down.block];
	want.sort_unstable();
	assert_eq!(placed(&d.socket), (want.clone(), Vec::new()));

	// A split of a block another script closed meanwhile fails, and the
	// block started for it does not run on in no tab.
	let (mut a, mut b) = (script(&d.socket), script(&d.socket));
	b.close(down.block).expect("the close");
	let error = a
		.split(down.block, Axis::Row, &launch)
		.expect_err("the block is gone");
	assert!(
		error
			.to_string()
			.contains(&format!("block {} is in no tab", down.block)),
		"{error}"
	);
	want.retain(|&id| id != down.block);
	assert_eq!(placed(&d.socket), (want.clone(), Vec::new()));
	let inspect = json_of(&d.socket, &["inspect", "--json"]);
	let mut running: Vec<u64> = inspect["panes"]
		.as_array()
		.expect("panes")
		.iter()
		.filter_map(|p| p["pane"].as_u64())
		.collect();
	running.sort_unstable();
	assert_eq!(running, want, "{inspect:#}");

	// Commands run at once, as separate processes: every tab and split
	// they report lands, round after round.
	let (one, two) = (one.block.to_string(), two.block.to_string());
	let new_tab = ["new", "tab", "--json", "--", "sleep", "60"];
	let split_right = ["split", one.as_str(), "right", "--json", "--", "sleep", "60"];
	let split_down = ["split", two.as_str(), "down", "--json", "--", "sleep", "60"];
	let commands: [&[&str]; 6] = [&new_tab, &new_tab, &new_tab, &new_tab, &split_right, &split_down];
	for round in 0..3 {
		let children: Vec<Child> = commands
			.iter()
			.map(|args| {
				command(&d.socket, args)
					.stdout(Stdio::piped())
					.stderr(Stdio::piped())
					.spawn()
					.expect("tern runs")
			})
			.collect();
		for (child, args) in children.into_iter().zip(&commands) {
			let output = child.wait_with_output().expect("tern ends");
			assert!(
				output.status.success(),
				"round {round}: tern {args:?} failed ({}): {}",
				output.status,
				String::from_utf8_lossy(&output.stderr)
			);
			let created: Value = serde_json::from_slice(&output.stdout).expect("JSON");
			want.push(created["block"].as_u64().expect("the block made"));
		}
		want.sort_unstable();
		assert_eq!(placed(&d.socket), (want.clone(), Vec::new()), "round {round}");
	}
}

/// Waits until `window` hears that Tern restarts.
fn hears_relaunch(window: &Client) {
	eventually("the window hears the restart", || {
		window
			.updates()
			.into_iter()
			.any(|u| matches!(u, Update::Relaunch))
			.then_some(())
	});
}

/// `tern restart --json` against the daemon on `socket` while `window`
/// (this process: one that stays would be ended) leaves when it hears the
/// restart, as a window starting Tern again does; what it printed.
fn restart_leaving(socket: &Path, window: Client) -> Value {
	window.offer_relaunch();
	// Complete the offer on this connection before the CLI asks on another.
	window
		.inspect()
		.expect("the daemon knows the window relaunches");
	let restart = command(socket, &["restart", "--json"])
		.stdout(Stdio::piped())
		.spawn()
		.expect("tern runs");
	hears_relaunch(&window);
	window.detach();
	let output = restart.wait_with_output().expect("tern restart ends");
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	serde_json::from_slice(&output.stdout).expect("JSON")
}

#[test]
fn restart_tells_the_windows_and_hands_the_daemon_a_build_installed_over_its_own() {
	let dir = tempfile::tempdir().expect("temp dir");
	let installed = dir.path().join("tern");
	std::fs::copy(checkout::tern(), &installed).expect("installs");
	let socket = dir.path().join("daemon.sock");
	let child = Command::new(&installed)
		.args(["daemon", "--socket"])
		.arg(&socket)
		.env("SHELL", "/bin/sh")
		.spawn()
		.expect("the daemon starts");
	let mut d = Daemon { child, socket };
	let _stops = StopsServing(&d.socket);
	let (window, _) = connect(&d.socket);
	let echo = r#"while IFS= read -r line; do echo "reply: $line"; done"#;
	let block = ok(&d.socket, &["new", "session", "work", "--", "/bin/sh", "-c", echo]);
	let block = block.trim();
	let program = || json_of(&d.socket, &["process", block, "--json"])["child"]["pid"].as_u64();
	let exchange = |word: &str| {
		ok(&d.socket, &["run", block, word]);
		let reply = format!("reply: {word}");
		eventually("the program to answer on its PTY", || {
			let screen = ok(&d.socket, &["capture", block]);
			screen.contains(&reply).then_some(screen)
		})
	};
	exchange("before");
	let running = program().expect("the running program's pid");

	// Nothing installed since: the window restarts, the daemon keeps its build.
	let kept = restart_leaving(&d.socket, window);
	assert_eq!(kept["windows"], 1, "{kept}");
	assert_eq!(kept["relaunched"], 1, "{kept}");
	assert_eq!(kept["failed"], 0, "{kept}");
	assert!(kept["kept"].is_string(), "{kept}");

	// Another build renamed into place, as an update or a reinstall does: the
	// daemon waits for the window to leave, then hands its state to that build.
	let (window, welcome) = connect(&d.socket);
	let layout = welcome.layout.expect("the window sees the work session");
	let staged = dir.path().join("tern.new");
	std::fs::copy(checkout::tern(), &staged).expect("stages");
	std::fs::rename(&staged, &installed).expect("installs over it");
	let restarted = restart_leaving(&d.socket, window);
	assert_eq!(restarted["relaunched"], 1, "{restarted}");
	assert_eq!(restarted["failed"], 0, "{restarted}");
	assert_eq!(restarted["kept"], Value::Null, "{restarted}");
	// `tern restart` has reconnected to the installed image. macOS starts
	// a successor for its code identity; other Unix daemons exec in place.
	#[cfg(target_os = "macos")]
	{
		let old = eventually("the original daemon to exit", || d.child.try_wait().expect("waits"));
		assert!(old.success(), "the original daemon handed off cleanly: {old}");
	}
	#[cfg(not(target_os = "macos"))]
	assert!(d.child.try_wait().expect("waits").is_none(), "the same process runs on");

	let (window, welcome) = connect(&d.socket);
	assert_eq!(welcome.layout.as_ref(), Some(&layout), "the window gets its session back");
	window.detach();
	assert_eq!(program(), Some(running), "the program kept running");
	assert!(exchange("after").contains("reply: before"), "the PTY kept its previous output");

	// The new image runs what is installed: nothing to become again.
	let again = json_of(&d.socket, &["restart", "--json"]);
	assert_eq!(again["windows"], 0, "{again}");
	assert_eq!(again["kept"], kept["kept"], "the installed executable is unchanged: {again}");
}

/// One frame of a window: apply what its daemon sent, then publish its
/// structure (`Tern::poll`, then `Tern::render`); the blocks its tab shows.
fn frame(session: &mut Session) -> Vec<u64> {
	let _ = session.poll();
	session.publish();
	session.tab().map_or_default(Tab::visible)
}

/// Frames `session` until its tab shows `blocks`.
fn frames_until(session: &mut Session, blocks: &[u64]) {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		let shown = frame(session);
		if shown == blocks {
			return;
		}
		assert!(Instant::now() < deadline, "the window shows {shown:?}, not {blocks:?}");
		thread::sleep(Duration::from_millis(20));
	}
}

/// The ids of the blocks `tern ls` lists in the first tab.
fn listed(socket: &Path) -> Vec<u64> {
	json_of(socket, &["ls", "--json"])["sessions"][0]["tabs"][0]["blocks"]
		.as_array()
		.map_or_default(|blocks| blocks.iter().filter_map(|b| b["id"].as_u64()).collect())
}

#[test]
fn a_real_window_shows_a_scripted_split_and_keeps_it_when_it_publishes() {
	let d = daemon("window");
	let (client, welcome) = connect(&d.socket);
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut session = Session::new(settings, std::env::temp_dir(), true);
	session.attach(client, welcome);
	session.set_wake(stencil_thread::Wake::Noop);
	let shell = session.focus_id().expect("the window's first block");
	frames_until(&mut session, &[shell]);
	eventually("the window's structure in the daemon", || {
		(listed(&d.socket) == [shell]).then_some(())
	});

	// A split a script makes shows in the window with its program's output.
	let split = ok(&d.socket, &[
		"split",
		"@focused",
		"right",
		"--",
		"sh",
		"-c",
		"echo split-$((6*7)); sleep 30",
	]);
	let new: u64 = split.trim().parse().expect("the new block's id");
	frames_until(&mut session, &[shell, new]);
	let deadline = Instant::now() + Duration::from_secs(10);
	while !session
		.pane(new)
		.and_then(|p| p.term.as_ref())
		.is_some_and(|t| t.screen().scrollback_text().contains("split-42"))
	{
		assert!(Instant::now() < deadline, "the window never showed the block's output");
		frame(&mut session);
		thread::sleep(Duration::from_millis(20));
	}

	// The window's own changes publish its structure, the split still in
	// it.
	session.focus(new);
	for _ in 0..25 {
		assert_eq!(frame(&mut session), [shell, new], "the window keeps the split");
		thread::sleep(Duration::from_millis(20));
	}
	eventually("the window's publish", || {
		let ls = json_of(&d.socket, &["ls", "--json"]);
		let blocks = &ls["sessions"][0]["tabs"][0]["blocks"];
		(blocks[1]["id"] == new && blocks[1]["focused"] == true).then_some(())
	});
	assert_eq!(listed(&d.socket), [shell, new]);

	// A kept-open block stays in the window after its program succeeds (one
	// that is not kept closes then, as the window's own blocks do).
	let kept = ok(&d.socket, &[
		"split",
		&new.to_string(),
		"down",
		"--keep-open",
		"--",
		"echo kept-$((6*7))",
	]);
	let kept: u64 = kept.trim().parse().expect("the kept block's id");
	let deadline = Instant::now() + Duration::from_secs(10);
	while session.pane(kept).is_none_or(|p| p.exited != Some(0)) {
		assert!(Instant::now() < deadline, "the kept block never exited in the window");
		frame(&mut session);
		thread::sleep(Duration::from_millis(20));
	}
	for _ in 0..25 {
		assert_eq!(frame(&mut session), [shell, new, kept], "the kept block stays");
		thread::sleep(Duration::from_millis(20));
	}
	assert_eq!(listed(&d.socket), [shell, new, kept]);
	assert!(ok(&d.socket, &["capture", &kept.to_string()]).contains("kept-42"));
}

#[test]
fn a_window_edit_and_a_command_made_at_once_both_land() {
	let d = daemon("window-race");
	let (mut session, shell) = window(&d.socket);
	let mut script = script(&d.socket);
	let work = script.shown_session().expect("the window's session");
	// The window splits its block, and before it publishes that, a command
	// opens a tab.
	session.split(Axis::Row);
	let split = session
		.tab()
		.map_or_default(Tab::visible)
		.into_iter()
		.find(|&id| id != shell)
		.expect("the split's block");
	let launch = Launch { command: Some(String::from("sleep 60")), ..Launch::default() };
	let tab = script.new_tab(work, &launch).expect("the command's tab");
	// The window's structure, made before it heard of that tab, does not go
	// in over it: the window takes the tab, makes its split again over it
	// and publishes both.
	session.publish();
	let mut want = vec![shell, split, tab.block];
	want.sort_unstable();
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		frame(&mut session);
		let (tabbed, detached) = placed(&d.socket);
		if tabbed == want && detached.is_empty() {
			break;
		}
		assert!(Instant::now() < deadline, "the daemon holds {tabbed:?}, and {detached:?} in no tab");
		thread::sleep(Duration::from_millis(20));
	}
	// The window shows both as well.
	assert_eq!(session.tabs.len(), 2);
	assert!(session.pane(split).is_some() && session.pane(tab.block).is_some());
	let shown: Vec<u64> = session.tabs.iter().flat_map(|t| t.root.leaves()).collect();
	assert!(shown.contains(&split) && shown.contains(&tab.block), "{shown:?}");
}

/// A window session attached to the daemon on `socket`, showing its first
/// block (returned).
fn window(socket: &Path) -> (Session, u64) {
	let (client, welcome) = connect(socket);
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut session = Session::new(settings, std::env::temp_dir(), true);
	session.attach(client, welcome);
	session.set_wake(stencil_thread::Wake::Noop);
	let shell = session.focus_id().expect("the window's first block");
	frames_until(&mut session, &[shell]);
	eventually("the window's structure in the daemon", || (listed(socket) == [shell]).then_some(()));
	(session, shell)
}

/// Frames the real view until `probe` finds the requested state.
fn view_until<T>(app: &mut Tern, what: &str, mut probe: impl FnMut(&Tern) -> Option<T>) -> T {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		app.poll();
		app.render();
		if let Some(found) = probe(app) {
			return found;
		}
		assert!(Instant::now() < deadline, "waited for {what}");
		thread::sleep(Duration::from_millis(20));
	}
}

#[test]
fn a_view_answers_waiting_opens_with_a_daemon_attached_before_or_after_it() {
	for name in ["open-before-view", "open-after-view"] {
		let d = daemon(name);
		let mut app = if name == "open-before-view" {
			let (session, _) = window(&d.socket);
			Tern::new(session)
		} else {
			let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
			let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
			let (client, welcome) = connect(&d.socket);
			app.session.attach(client, welcome);
			app
		};
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let shell = app.session.focus_id().expect("the first block");
		view_until(&mut app, "the shell", |app| {
			(app.session.tab()?.visible() == [shell]).then_some(())
		});
		eventually("the view's structure", || (listed(&d.socket) == [shell]).then_some(()));

		let dir = tempfile::tempdir().expect("tmp");
		let dir = std::fs::canonicalize(dir.path()).expect("canonical");
		let first_path = dir.join("message.txt");
		let second_path = dir.join("new.txt");
		std::fs::write(&first_path, "a message\n").expect("write");
		// Use the real relay directly, without the CLI's structure-edit
		// fallback: the view must advertise and consume this capability.
		let script = Script::connect_in(&d.socket, "").expect("the CLI connects");
		let call = script.relay_open(
			json!({
				"files": [
					{ "path": first_path },
					{ "path": second_path },
				],
				"pane": shell,
				"wait": true,
			})
			.to_string(),
		);
		let (send, replies) = flume::unbounded();
		let reader = stencil_thread::Builder::new("cli-replies", stencil_thread::Qos::User)
			.spawn(move || {
				while let Some(reply) = call.recv() {
					let reply: Value = serde_json::from_str(&reply).expect("an open reply is JSON");
					let done = matches!(reply["reply"].as_str(), Some("closed" | "failed"))
						|| reply["unrouted"] == true;
					if send.send(reply).is_err() || done {
						break;
					}
				}
			})
			.expect("spawn");
		let shown = view_until(&mut app, "both relayed files", |app| {
			let shown = app.session.tab()?.visible();
			(shown.len() == 3).then_some(shown)
		});
		let (first, second) = (shown[1], shown[2]);
		assert_eq!(shown[0], shell);
		assert_eq!(
			app.session
				.pane(first)
				.and_then(|p| p.file())
				.expect("first file")
				.file
				.path,
			first_path,
		);
		assert_eq!(
			app.session
				.pane(second)
				.and_then(|p| p.file())
				.expect("second file")
				.file
				.path,
			second_path,
		);
		assert_eq!(app.session.focus_id(), Some(first));
		assert_eq!(
			replies
				.recv_timeout(Duration::from_secs(10))
				.expect("the opened reply"),
			json!({"reply": "opened", "blocks": [first, second]}),
		);
		app.session.close_pane(second);
		let until = Instant::now() + Duration::from_millis(300);
		while Instant::now() < until {
			app.poll();
			app.render();
			thread::sleep(Duration::from_millis(20));
		}
		assert!(
			matches!(replies.try_recv(), Err(flume::TryRecvError::Empty)),
			"one file is open while the relay listens"
		);
		app.session.close_pane(first);
		let closed = view_until(&mut app, "the closed reply", |_| match replies.try_recv() {
			Ok(reply) => Some(reply),
			Err(error) => {
				assert!(matches!(error, flume::TryRecvError::Empty), "the relay answers: {error}");
				None
			},
		});
		assert_eq!(closed, json!({"reply": "closed", "discarded": false}));
		reader.join().expect("the relay reader finished");
	}
}

/// `tern plugin ARGS…` with Tern's config (and so its plugins directory)
/// in `config`, run there, and no daemon.
fn plugin(config: &Path, args: &[&str]) -> Output {
	let socket = config.join("no-daemon.sock");
	command(&socket, &[&["plugin"], args].concat())
		.env("TERN_CONFIG_DIR", config)
		.current_dir(config)
		.output()
		.expect("tern plugin runs")
}

/// What `tern plugin ARGS…` printed, asserting it succeeded.
fn plugin_ok(config: &Path, args: &[&str]) -> String {
	let output = plugin(config, args);
	assert!(
		output.status.success(),
		"tern plugin {args:?} failed ({}): {}",
		output.status,
		String::from_utf8_lossy(&output.stderr)
	);
	String::from_utf8(output.stdout).expect("UTF-8 output")
}

/// What failed `tern plugin ARGS…` said.
fn plugin_err(config: &Path, args: &[&str]) -> String {
	let output = plugin(config, args);
	assert_eq!(output.status.code(), Some(1), "tern plugin {args:?} fails");
	String::from_utf8(output.stderr).expect("UTF-8 output")
}

#[test]
fn plugin_commands_install_list_link_and_remove_packages() {
	let config = tempfile::tempdir().expect("tmp");
	let config = std::fs::canonicalize(config.path()).expect("canonical");
	let plugins = config.join("plugins");
	let fixture = checkout::crate_dir().join("../plugins/fixtures/hello");
	let fixture = std::fs::canonicalize(fixture).expect("the fixture");
	let source = fixture.to_str().expect("UTF-8");
	let line = "hello 0.1.0 Hello — 3 blocks, 1 lenses, window  ready";

	assert_eq!(plugin_ok(&config, &["dir"]).trim(), plugins.to_str().expect("UTF-8"));
	assert_eq!(plugin_ok(&config, &["list"]).trim(), "no plugins");
	assert!(plugin_err(&config, &["reload"]).contains("no daemon running"));

	// Installed: a copy, listed from the directory with no daemon to ask.
	let installed = plugin_ok(&config, &["install", source]);
	let copy = plugins.join("hello");
	assert_eq!(
		installed,
		format!(
			"installed hello 0.1.0 → {}\nno daemon running; changes apply at next start\n",
			copy.display()
		)
	);
	assert!(copy.join("plugin.toml").is_file());
	assert_eq!(plugin_ok(&config, &["list"]).trim(), line);
	let listed = json_of_plugin(&config);
	assert_eq!(listed["plugins"][0]["id"], "hello");
	assert_eq!(listed["plugins"][0]["status"], "ready");

	// Again only with --force, which replaces the copy.
	let _ = plugin_err(&config, &["install", source]);
	std::fs::write(copy.join("stale"), "").expect("write");
	plugin_ok(&config, &["install", "--force", source]);
	assert!(copy.join("plugin.toml").is_file());
	assert!(!copy.join("stale").exists(), "--force replaces the copy");

	let removed = plugin_ok(&config, &["remove", "hello"]);
	assert!(removed.starts_with("removed hello"), "{removed}");
	assert!(!copy.exists());
	assert_eq!(plugin_ok(&config, &["list"]).trim(), "no plugins");
	assert!(plugin_err(&config, &["remove", "hello"]).contains("no plugin hello"));

	// Linked: a .path file naming the package where it is.
	let linked = plugin_ok(&config, &["link", source]);
	assert!(linked.starts_with(&format!("linked hello 0.1.0 → {source}\n")), "{linked}");
	let link = plugins.join("hello.path");
	assert_eq!(std::fs::read_to_string(&link).expect("the link").trim(), source);
	assert_eq!(plugin_ok(&config, &["list"]).trim(), line);
	assert!(plugin_err(&config, &["remove", "hello"]).contains("linked; use unlink"));
	let _ = plugin_err(&config, &["install", source]);
	let unlinked = plugin_ok(&config, &["unlink", "hello"]);
	assert!(unlinked.starts_with("unlinked hello"), "{unlinked}");
	assert!(!link.exists());
	assert!(fixture.join("plugin.toml").is_file(), "unlink leaves the package");
	assert!(plugin_err(&config, &["unlink", "hello"]).contains("no plugin hello"));

	// Not a plugin.
	let empty = config.join("empty");
	std::fs::create_dir(&empty).expect("mkdir");
	assert!(plugin_err(&config, &["install", "empty"]).contains("is not a plugin"));

	let types = plugin_ok(&config, &["types", "types"]);
	let file = config.join("types/tern.d.luau");
	assert_eq!(types.trim(), format!("wrote {}", file.display()));
	assert_eq!(std::fs::read_to_string(file).expect("the types"), stencil_plugins::TYPES);
}

/// `tern plugin list --json` in `config`, parsed.
fn json_of_plugin(config: &Path) -> Value {
	let text = plugin_ok(config, &["list", "--json"]);
	serde_json::from_str(&text).unwrap_or_else(|e| panic!("no JSON ({e}): {text}"))
}
