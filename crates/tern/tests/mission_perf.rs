//! Mission Control retains its thumbnails without an idle animation loop,
//! takes them from the stage as tabs leave it, and activating a scaled card
//! keeps the transcript's prose visible.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::{checkout, hermetic};

fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|error| panic!("{line}: {error}"))
}

fn transcript(session: &mut Session<Tern>) -> Vec<String> {
	let tree = run(session, "tree .tn-stage .tn-pane:not(.off) .sf-md p").expect("paragraphs");
	tree["nodes"]
		.as_array()
		.expect("paragraph nodes")
		.iter()
		.filter(|node| {
			let y = node["rect"][1].as_f64().expect("paragraph top");
			let h = node["rect"][3].as_f64().expect("paragraph height");
			h > 0.0 && y < 800.0 && y + h > 0.0
		})
		.map(|node| node["text"].as_str().expect("paragraph text").to_owned())
		.collect()
}

fn thumbnails(session: &mut Session<Tern>) -> Json {
	run(session, "state").expect("state")["peek"]["thumbnails"].clone()
}

fn idle_frames(session: &mut Session<Tern>) -> u64 {
	run(session, "perf mark");
	run(session, "wait 1000");
	let perf = run(session, "perf since").expect("frame timings");
	perf["frames"].as_u64().expect("painted frames")
}

fn still_panes(session: &mut Session<Tern>) -> u64 {
	let tree = run(session, "tree .tn-pane.still").expect("tree");
	tree["count"].as_u64().expect("match count")
}

#[test]
fn tabs_leaving_the_stage_keep_their_last_frame() {
	let mut session = hermetic::session("mission-stills");
	let out = std::env::temp_dir().join(format!("stencil-mission-stills-{}", std::process::id()));
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 2.0 };
	session
		.open("mission-stills", out, viewport, false, "")
		.expect("tern boots");
	let fixture = checkout::crate_dir().join("goldens/fixtures/omp-tools.jsonl");
	let play = format!("surface-play {:?} until 39", fixture.display().to_string());
	let setup =
		["window-focus on", "ready", "files hide", "wait 500", "run \"ls -G\"", "split right"];
	for line in setup
		.into_iter()
		.chain(["tab new", &play, "tab 1", "wait 100"])
	{
		run(&mut session, line);
	}
	let left = thumbnails(&mut session);
	assert_eq!(left["stills"], 2, "each tab left the stage once: {left}");
	assert_eq!(left["completed"], 0, "stills need no darkroom capture: {left}");
	// The panes stay laid out until the window draws for another reason.
	run(&mut session, "run \"true\"");
	assert_eq!(still_panes(&mut session), 0, "a drawn frame left panes laid out out of sight");

	// A tab that never left the stage is taken as the overlay covers it.
	for line in ["tab new", "run \"ls -G\"", "peek mission", "wait 700"] {
		run(&mut session, line);
	}
	let open = thumbnails(&mut session);
	assert_eq!(open["stills"], 3, "the covered tab's frame: {open}");
	assert_eq!(open["ready"].as_array().map(Vec::len), Some(3), "{open}");
	assert_eq!(open["completed"], 0, "fresh stills were redrawn: {open}");
	assert_eq!(still_panes(&mut session), 0, "a drawn frame left panes laid out out of sight");
}

#[test]
fn mission_control_preserves_prose_and_sleeps_with_cached_frames() {
	let mut session = hermetic::session("mission-perf");
	let out = std::env::temp_dir().join(format!("stencil-mission-perf-{}", std::process::id()));
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 2.0 };
	session
		.open("mission-perf", out, viewport, false, "")
		.expect("tern boots");
	let fixture = checkout::crate_dir().join("goldens/fixtures/omp-tools.jsonl");
	let play = format!("surface-play {:?} until 39", fixture.display().to_string());
	// Ordinary headless scenarios do not paint between updates unless a
	// capture requests it. Window prefetch must still reach capture readiness.
	session.set_perf(false);
	for line in ["window-focus on", "ready", "files hide", "tab new", &play, "wait 500"] {
		run(&mut session, line);
	}
	let before = transcript(&mut session);
	assert!(before.iter().any(|text| text == "Run the demo"), "missing fixture user: {before:?}");
	assert!(
		before.iter().any(|text| text.starts_with("Done: ran bash")),
		"missing fixture reply: {before:?}"
	);
	for line in ["tab 1", "peek mission", "key ArrowRight", "key Enter", "wait 650"] {
		run(&mut session, line);
	}
	assert_eq!(transcript(&mut session), before, "the zoom must not unmount visible prose");
	run(&mut session, "wait 2500");
	assert_eq!(transcript(&mut session), before, "an idle pane needs no input to restore its prose");

	// Fifteen tabs, ten with the animated omp fixture. Keeping the copies
	// alive used to make this otherwise idle overview paint at 120 Hz.
	session.set_perf(true);
	for _ in 0..9 {
		run(&mut session, "tab new");
		run(&mut session, &play);
	}
	for _ in 0..4 {
		run(&mut session, "tab new");
		run(&mut session, "split right");
	}
	for line in ["tab 1", "peek mission", "wait 6000"] {
		run(&mut session, line);
	}
	let cold = thumbnails(&mut session);
	assert_eq!(cold["cached"], 15, "the rotation must eventually capture every tab: {cold}");
	assert_eq!(cold["inFlight"], Json::Null, "captures settled: {cold}");
	let idle = idle_frames(&mut session);
	assert!(idle <= 2, "unchanged thumbnails painted {idle} frames in one idle second");

	// Closing releases capture views, not the images: reopening an unchanged
	// overview must display the existing images without recapturing them.
	for line in ["peek close", "wait 600"] {
		run(&mut session, line);
	}
	let closed = thumbnails(&mut session);
	assert_eq!(closed["cached"], cold["cached"], "closing lost the retained frames");
	for line in ["peek mission", "wait 1000"] {
		run(&mut session, line);
	}
	let warm = thumbnails(&mut session);
	assert_eq!(warm["completed"], cold["completed"], "warm reopen recaptured unchanged tabs");
	let idle = idle_frames(&mut session);
	assert!(idle <= 2, "a warm overview painted {idle} frames in one idle second");

	// Closing a tab while the overlay is closed must also reclaim its frame.
	for line in ["peek close", "tab 15", "tab close", "wait 600"] {
		run(&mut session, line);
	}
	let pruned = thumbnails(&mut session);
	let cached = warm["cached"].as_u64().expect("cached frame count");
	assert_eq!(pruned["cached"].as_u64(), Some(cached - 1), "closed tab retained its GPU frame");
}

/// A tab with a picture in picture goes to the darkroom; its frame stays
/// current across a closed overlay while its native blocks show the same,
/// and is captured again on reopening once one changed.
#[test]
fn a_darkroom_frame_follows_native_blocks_changed_while_closed() {
	let mut session = hermetic::session("mission-native");
	let out = std::env::temp_dir().join(format!("stencil-mission-native-{}", std::process::id()));
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 2.0 };
	session
		.open("mission-native", out, viewport, false, "")
		.expect("tern boots");
	let setup = [
		"window-focus on",
		"ready",
		"files hide",
		"file fixture large",
		"file wait",
		"split right",
		"ready",
		"pip float",
		"ready",
		"tab new",
		"ready",
		"peek mission",
		"wait 3000",
	];
	for line in setup {
		run(&mut session, line);
	}
	let cold = thumbnails(&mut session);
	let completed = cold["completed"].as_u64().expect("completed captures");
	assert!(completed >= 1, "the tab with a picture in picture went to the darkroom: {cold}");
	assert_eq!(cold["inFlight"], Json::Null, "captures settled: {cold}");

	for line in [
		"peek close",
		"wait 600",
		"tab 1",
		"wait 300",
		"tab 2",
		"wait 300",
		"peek mission",
		"wait 3000",
	] {
		run(&mut session, line);
	}
	let same = thumbnails(&mut session);
	assert_eq!(
		same["completed"].as_u64(),
		Some(completed),
		"an unchanged tab was captured again: {same}"
	);

	for line in [
		"peek close",
		"wait 600",
		"tab 1",
		"file mode hex",
		"wait 500",
		"tab 2",
		"wait 300",
		"peek mission",
		"wait 3000",
	] {
		run(&mut session, line);
	}
	let changed = thumbnails(&mut session);
	assert_eq!(
		changed["completed"].as_u64(),
		Some(completed + 1),
		"a native block changed while closed kept its old frame: {changed}"
	);
}
