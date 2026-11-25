//! Parked panes' cards show what their panes show. A parked pane the window
//! never showed being parked (a window reopened over a session's parked
//! panes) still gets its card's face: the pile lays it out out of sight at
//! its terminal's size and captures it; the omp messages a parked pane
//! mounts there (ones that came while it was parked, or a reopened
//! window's) show as arrived, not at the first, invisible frame of their
//! arrival. A wide omp pane, whose chat reads on a measure centered in the
//! pane, shows that chat, not the empty margin left of it. After a restart
//! ([`restart`]) the cards show the panes the session daemon kept, whose
//! screens come after the window's first frames and whose views never
//! painted in it. The hand's preview shows the pane of the card the pointer
//! rests on, else of the selected card, including output that arrives
//! after it opens.

use stencil_harness::{Session, Viewport};
use stencil_image::{Format, Limits};
use stencil_tern::view::{Tern, park};
use stencil_window::Json;

#[cfg(unix)]
use crate::checkout;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// A fresh window `name` at `width`×`height` px (device scale 1).
fn boot(name: &str, width: f32, height: f32) -> Session<Tern> {
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width, height, scale: 1.0 };
	session
		.open(name, std::env::temp_dir().join(format!("stencil-{name}")), viewport, false, "")
		.expect("tern boots");
	session
}

/// The faces of the pile's cards.
const PILE: &str = ".pk-card .pk-face";
/// The picture in the hand's preview, while it shows.
const PREVIEW: &str = ".pk-look.on .pk-lp";

/// The center pixels of the `nth` displayed picture in shot `name`,
/// ignoring the part of a pile card that extends below the window.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "px in the shot")]
fn picture(session: &mut Session<Tern>, faces: &str, nth: usize, name: &str) -> Vec<[u8; 4]> {
	let faces = run(session, &format!("dump {faces}")).expect("a dump");
	let face = &faces["elements"][nth];
	assert_eq!(face["visible"], serde_json::json!(true), "{faces:#}");
	let rect: Vec<f64> = (0..4)
		.map(|i| face["rect"][i].as_f64().expect("a rect"))
		.collect();
	let shot = run(session, &format!("shot {name}")).expect("a shot");
	let png = std::fs::read(shot["png"].as_str().expect("its path")).expect("the shot");
	let image = stencil_image::decode(Format::Png, &png, Limits::NONE).expect("a png");
	let tall = rect[3].min(f64::from(image.height) - rect[1]);
	// The middle half each way: clear of the turned card's corners.
	let (x0, y0, x1, y1) = (
		(rect[0] + rect[2] / 4.0) as u32,
		(rect[1] + tall / 4.0) as u32,
		(rect[0] + rect[2] * 3.0 / 4.0) as u32,
		(rect[1] + tall * 3.0 / 4.0) as u32,
	);
	(y0..y1)
		.flat_map(|y| (x0..x1).map(move |x| (x, y)))
		.map(|(x, y)| image.pixels[(y * image.width + x) as usize].0)
		.collect()
}

/// The share of a picture with visible ink: 0 for a flat background.
#[expect(clippy::cast_precision_loss, reason = "pixels in the shot")]
fn ink(session: &mut Session<Tern>, faces: &str, nth: usize, name: &str) -> f64 {
	let pixels = picture(session, faces, nth, name);
	let mut counts = std::collections::HashMap::new();
	for &p in &pixels {
		*counts.entry(p).or_insert(0_usize) += 1;
	}
	let (&common, _) = counts.iter().max_by_key(|&(_, n)| *n).expect("pixels");
	let far = |p: &[u8; 4]| {
		p.iter()
			.zip(common)
			.map(|(&a, b)| u32::from(a.abs_diff(b)))
			.sum::<u32>()
			> 60
	};
	pixels.iter().filter(|p| far(p)).count() as f64 / pixels.len() as f64
}

#[test]
fn a_pane_parked_out_of_view_gets_a_face() {
	let mut session = boot("park-faces", 1200.0, 800.0);
	for line in ["ready", "run \"seq 1 40\"", "split right", "run \"echo parked\""] {
		run(&mut session, line);
	}
	let app = session.app();
	let pane = app.session.focus_id().expect("a pane");
	// As a reopened window finds it: parked, no face taken here.
	assert!(app.session.park_pane(pane));
	app.render();
	for _ in 0..10 {
		run(&mut session, "wait 200");
	}
	let state = park::state(session.app());
	assert_eq!(state["cards"][0]["face"], serde_json::json!(true), "{state:#}");
}

#[test]
fn omp_messages_that_came_while_parked_show() {
	let mut session = boot("park-faces-omp-parked", 1200.0, 800.0);
	for line in
		["ready", "split down", "surface-play \"goldens/fixtures/omp-chat.jsonl\" until 3 paced"]
	{
		run(&mut session, line);
	}
	let app = session.app();
	let pane = app.session.focus_id().expect("a pane");
	// Parked before the chat comes in: it is never shown here.
	assert!(app.session.park_pane(pane));
	app.render();
	// Putting the hand away has the faces that went stale taken again.
	for line in ["split right", "park", "wait 300", "park hand", "park close"] {
		run(&mut session, line);
	}
	for _ in 0..5 {
		run(&mut session, "wait 200");
	}
	let state = park::state(session.app());
	assert_eq!(state["cards"][0]["label"], serde_json::json!("omp"), "{state:#}");
	let share = ink(&mut session, PILE, 0, "park-faces-omp-parked");
	assert!(share > 0.02, "the omp card's face is empty ({share:.4} of it drawn)");
}

#[test]
fn a_wide_omp_pane_shows_its_chat() {
	let mut session = boot("park-faces-omp", 1800.0, 1000.0);
	for line in [
		"ready",
		"split down",
		"surface-play \"goldens/fixtures/omp-chat.jsonl\" until 3",
		"wait 500",
		"park",
		"split right",
		"park",
	] {
		run(&mut session, line);
	}
	for _ in 0..5 {
		run(&mut session, "wait 200");
	}
	let state = park::state(session.app());
	assert_eq!(state["cards"][0]["label"], serde_json::json!("omp"), "{state:#}");
	let share = ink(&mut session, PILE, 0, "park-faces-omp");
	assert!(share > 0.02, "the omp card's face is empty ({share:.4} of it drawn)");
}

#[test]
fn the_selected_card_previews_its_live_output_without_the_pointer() {
	let mut session = boot("park-preview", 1200.0, 800.0);
	for line in
		["ready", "split right", "surface-play \"goldens/fixtures/park-live.jsonl\" paced", "park"]
	{
		run(&mut session, line);
	}
	run(&mut session, "park hand");
	let previews = |session: &mut Session<Tern>| {
		let shown = run(session, "tree .pk-look.on").expect("a tree");
		shown["count"].as_u64().expect("a count")
	};
	// The pointer never comes onto a card: the selection alone previews.
	run(&mut session, "wait 300");
	let initial = picture(&mut session, PREVIEW, 0, "park-preview-before");
	let red = initial
		.iter()
		.filter(|p| p[0] > p[2].saturating_add(60))
		.count();
	assert!(red > initial.len() / 2, "the preview should show the first frame");

	run(&mut session, "wait 200");
	let held = picture(&mut session, PREVIEW, 0, "park-preview-held");
	let red = held
		.iter()
		.filter(|p| p[0] > p[2].saturating_add(60))
		.count();
	assert!(red > held.len() / 2, "background output waits for the pane's cooldown");
	run(&mut session, "wait 1600");
	let updated = picture(&mut session, PREVIEW, 0, "park-preview-after");
	let blue = updated
		.iter()
		.filter(|p| p[2] > p[0].saturating_add(60))
		.count();
	assert!(blue > updated.len() / 2, "the preview should show the next terminal frame");

	for line in ["move 4 4", "wait 300"] {
		run(&mut session, line);
	}
	assert_eq!(previews(&mut session), 1, "the selected card keeps its preview");
}

/// Tern restarted over a parked pane: a window quits, and another opens on
/// what a real session daemon kept of it. The pile's card must show the
/// pane, which that window gets from the daemon after its first frames
/// and never showed.
#[cfg(unix)]
mod restart {
	use std::{
		path::PathBuf,
		process::{Child, Command},
		thread,
		time::{Duration, Instant},
	};

	use stencil_harness::{Session, Viewport};
	use stencil_tern::{
		daemon::client::{Attach, Client},
		view::{Tern, park},
	};
	use stencil_window::Json;

	use super::{PILE, checkout, ink, run};

	/// A `tern daemon` on its own socket, killed when dropped.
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

	/// Starts `tern daemon` on a fresh socket.
	fn daemon(name: &str) -> Daemon {
		let socket = std::env::temp_dir().join(format!("tern-{name}-{}.sock", std::process::id()));
		let _ = std::fs::remove_file(&socket);
		// A state file left by an earlier run would be restored.
		let _ = std::fs::remove_file(socket.with_added_extension("state"));
		let child = Command::new(checkout::tern())
			.args(["daemon", "--socket"])
			.arg(&socket)
			.spawn()
			.expect("the daemon starts");
		Daemon { child, socket }
	}

	/// A window `name` at 1200×800 px showing what `daemon` keeps for
	/// window key `park`, taken as `attach` says: its panes run in the
	/// daemon, and their screens come from it after the window opened, as a
	/// launched Tern's do.
	fn attached(daemon: &Daemon, attach: Attach, name: &str) -> Session<Tern> {
		let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
		let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
		let deadline = Instant::now() + Duration::from_secs(10);
		let (client, welcome) = loop {
			match Client::connect_window(&daemon.socket, "park", attach) {
				Ok(attached) => break attached,
				Err(error) if Instant::now() >= deadline => {
					panic!("no daemon on {}: {error}", daemon.socket.display())
				},
				Err(_) => thread::sleep(Duration::from_millis(20)),
			}
		};
		session.app().session.attach(client, welcome);
		let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
		session
			.open(name, std::env::temp_dir().join(format!("stencil-{name}")), viewport, false, "")
			.expect("tern boots");
		session
	}

	/// Runs `session`'s frames while its daemon's messages come in, until
	/// its only parked pane's card has a face.
	fn hear(session: &mut Session<Tern>) {
		let deadline = Instant::now() + Duration::from_secs(10);
		loop {
			thread::sleep(Duration::from_millis(20));
			run(session, "wait 100");
			let state = park::state(session.app());
			if state["cards"][0]["face"] == serde_json::json!(true) {
				return;
			}
			assert!(Instant::now() < deadline, "the parked pane's card got no face: {state:#}");
		}
	}

	/// A window on what `daemon` kept of one that quit: that one showed a
	/// shell beside a pane in which `program` ran (a command line), parked.
	fn restarted(daemon: &Daemon, name: &str, program: &str) -> Session<Tern> {
		let mut before = attached(daemon, Attach::Fresh, &format!("{name}-before"));
		let program = format!("run \"{program}\"");
		for line in ["ready", "run \"seq 1 40\"", "split right", &program, "park"] {
			run(&mut before, line);
		}
		hear(&mut before);
		// Tern quits; the daemon keeps its session and the programs in it.
		drop(before);
		let mut after = attached(daemon, Attach::Restore, name);
		hear(&mut after);
		let state = park::state(after.app());
		assert_eq!(state["cards"].as_array().map(Vec::len), Some(1), "{state:#}");
		after
	}

	/// A file of the terminal-bound bytes of TSP recording `fixture` (of
	/// `goldens/fixtures`) through its frame `until`: a program printing it
	/// shows what the recorded one did.
	fn printed(fixture: &str, until: u64) -> PathBuf {
		let recording = checkout::crate_dir().join("goldens/fixtures").join(fixture);
		let recording = std::fs::read_to_string(recording).expect("the recording");
		let mut bytes = Vec::new();
		for line in recording.lines().filter(|l| !l.trim().is_empty()) {
			let message: Json = serde_json::from_str(line).expect("a JSON line");
			let (verb, body) = (message["verb"].as_str().unwrap_or_default(), &message["body"]);
			if message["dir"] != "out" || !matches!(verb, "q" | "o" | "t" | "s" | "f" | "x") {
				continue;
			}
			bytes.extend_from_slice(format!("\x1b_tsp;{verb};{body}\x1b\\").as_bytes());
			if verb == "f" && body["s"] == until {
				break;
			}
		}
		let file = std::env::temp_dir().join(format!("tern-{fixture}-{}.tsp", std::process::id()));
		std::fs::write(&file, bytes).expect("the printed recording");
		file
	}

	#[test]
	fn a_parked_shell_shows_on_its_card() {
		let daemon = daemon("park-restart");
		let rows = "yes 'rows of a parked pane 0123456789' | head -60";
		let mut session = restarted(&daemon, "park-restart", rows);
		let share = ink(&mut session, PILE, 0, "park-restart");
		assert!(share > 0.02, "the card's face is empty ({share:.4} of it drawn)");
	}

	#[test]
	fn a_parked_omp_chat_shows_on_its_card() {
		let daemon = daemon("park-restart-omp");
		let chat = printed("omp-chat.jsonl", 3);
		// The terminal's answers go nowhere; no alias of the shell's stands in.
		let omp = format!("/bin/stty raw -echo; /bin/cat {}; /bin/cat >/dev/null", chat.display());
		let mut session = restarted(&daemon, "park-restart-omp", &omp);
		let share = ink(&mut session, PILE, 0, "park-restart-omp");
		let _ = std::fs::remove_file(chat);
		assert!(share > 0.02, "the card's face is empty ({share:.4} of it drawn)");
	}
}
