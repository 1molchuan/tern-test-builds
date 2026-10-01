//! Dragging a picture in picture stays within its frame budget: each
//! steady pointer move restyles the card alone (plus the accent bracket
//! on the frames where the target corner changes) and lays nothing out,
//! the press and the release restyle only the card and its guides, and
//! no frame goes over the 8.3 ms budget.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock
//! with timing on: one pointer event a frame, as a 120 Hz mouse sends.

mod hermetic;

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport};

/// Most elements a steady move may restyle at p95: the card (its
/// transform).
const MOVE_RESTYLED_P95: f64 = 1.0;
/// Most elements a move may restyle at all: the card, the accent bracket
/// turning to a new target corner and the guides it sits in.
const MOVE_RESTYLED_MAX: f64 = 4.0;
/// Most elements a press or a release may restyle: the card's subtree
/// (its classes change), the guides and the owner's cursor.
const EDGE_RESTYLED: f64 = 40.0;
/// Frames of pointer moves each way in the measured drag.
const MOVES: usize = 60;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Sends `input` and lets `ms` pass; the `perf since` of those frames.
fn frames(session: &mut Session<Tern>, input: &str, ms: f64) -> Json {
	run(session, "perf mark");
	run(session, input);
	run(session, &format!("wait {ms}"));
	run(session, "perf since").expect("perf since replies")
}

/// A `perf since` maximum.
fn max(s: &Json, key: &str) -> f64 {
	s[key]["max"].as_f64().unwrap_or(0.0)
}

/// The most distinct elements one of `s`'s frames restyled (an element
/// restyled twice in a frame counts once).
#[expect(clippy::cast_precision_loss, reason = "few elements")]
fn distinct(s: &Json) -> f64 {
	s["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.map(|f| {
			let mut paths: Vec<&str> = f["restyled"]
				.as_array()
				.into_iter()
				.flatten()
				.filter_map(Json::as_str)
				.collect();
			paths.sort_unstable();
			paths.dedup();
			paths.len() as f64
		})
		.fold(0.0, f64::max)
}

/// The card's center in the viewport.
fn center(session: &mut Session<Tern>) -> (f64, f64) {
	let dump = run(session, "dump .tn-pane.pip").expect("dump");
	let r = &dump["elements"][0]["rect"];
	let at = |i: usize| {
		r[i]
			.as_f64()
			.unwrap_or_else(|| panic!("no PiP box: {dump}"))
	};
	(at(0) + at(2) / 2.0, at(1) + at(3) / 2.0)
}

/// Drags the card from its center by (`dx`, `dy`) and back to (`bx`, `by`)
/// from it, [`MOVES`] frames each way, and releases it there. Returns the
/// press frame's, every move frame's and the release's `perf since`.
fn drag(
	session: &mut Session<Tern>,
	(dx, dy): (f64, f64),
	(bx, by): (f64, f64),
) -> (Json, Vec<Json>, Json) {
	let (x, y) = center(session);
	run(session, &format!("move {x} {y}"));
	run(session, "wait 200");
	let press = frames(session, &format!("down {x} {y}"), 8.0);
	#[expect(clippy::cast_precision_loss, reason = "few frames")]
	let moves = (1..=2 * MOVES)
		.map(|k| {
			let (px, py) = if k <= MOVES {
				let f = k as f64 / MOVES as f64;
				(dx * f, dy * f)
			} else {
				let f = (k - MOVES) as f64 / MOVES as f64;
				(dx + (bx - dx) * f, dy + (by - dy) * f)
			};
			frames(session, &format!("move {:.1} {:.1}", x + px, y + py), 8.0)
		})
		.collect();
	let release = frames(session, &format!("up {:.1} {:.1}", x + bx, y + by), 900.0);
	(press, moves, release)
}

#[test]
fn dragging_a_pip_stays_within_the_frame_budget() {
	let mut session = hermetic::session("pip-perf");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open("pip-perf", std::env::temp_dir().join("stencil-pip-perf"), viewport, false, "")
		.expect("tern boots");
	for line in [
		"window-focus on",
		"ready",
		"files hide",
		"split right",
		"pip new br \"https://example.com\"",
		"focus left",
		"focus right",
		"close",
		"wait 900",
	] {
		run(&mut session, line);
	}
	let state = run(&mut session, "state").expect("state");
	assert_eq!(state["pips"][0]["corner"], "br", "a PiP in the bottom right: {}", state["pips"]);

	// The first drag lays the guides out once; the measured one follows.
	drop(drag(&mut session, (-120.0, 0.0), (-40.0, 0.0)));
	run(&mut session, "pip corner br");
	run(&mut session, "wait 900");

	// Slowly up and left across the frame's center (the target corner
	// turns to the top left) and back, released in the bottom right.
	let (press, mut moves, release) = drag(&mut session, (-560.0, -330.0), (-40.0, -20.0));
	let corner = run(&mut session, "state").expect("state")["pips"][0]["corner"].clone();
	assert_eq!(corner, "br", "the drag came back to the bottom right");
	// The first move lifts the card: it belongs to the press.
	let lift = moves.remove(0);
	let press_restyled = distinct(&press).max(distinct(&lift));
	let press_laid = max(&press, "laidOut").max(max(&lift, "laidOut"));

	let mut restyled: Vec<f64> = moves.iter().map(distinct).collect();
	restyled.sort_by(f64::total_cmp);
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		clippy::cast_precision_loss,
		reason = "few frames"
	)]
	let p95 = restyled[((restyled.len() as f64 * 0.95).ceil() as usize).min(restyled.len()) - 1];
	let laid = moves.iter().map(|s| max(s, "laidOut")).fold(0.0, f64::max);
	let over: u64 = [&press, &lift, &release]
		.into_iter()
		.chain(&moves)
		.map(|s| s["threadOver8ms"].as_u64().unwrap_or(0))
		.sum();
	eprintln!(
		"pip perf: moves restyled p95 {p95} max {} laidOut {laid}; press restyled {} laidOut {}; \
		 release restyled {} laidOut {}; over 8 ms {over}",
		restyled.last().copied().unwrap_or(0.0),
		press_restyled,
		press_laid,
		distinct(&release),
		max(&release, "laidOut"),
	);
	let worst = moves
		.iter()
		.max_by(|a, b| max(a, "restyled").total_cmp(&max(b, "restyled")))
		.map(|s| &s["nodes"]);
	assert!(p95 <= MOVE_RESTYLED_P95, "moves restyled {p95} at p95: {worst:?}");
	assert!(
		restyled.last().copied().unwrap_or(0.0) <= MOVE_RESTYLED_MAX,
		"a move restyled {:?}: {worst:?}",
		restyled.last()
	);
	assert!(laid == 0.0, "moves laid out {laid} boxes");
	assert!(press_restyled <= EDGE_RESTYLED, "the press restyled: {}", lift["nodes"]);
	assert!(press_laid == 0.0, "the press laid out: {}", lift["nodes"]);
	assert!(distinct(&release) <= EDGE_RESTYLED, "the release restyled: {}", release["nodes"]);
	assert!(max(&release, "laidOut") == 0.0, "the release laid out: {}", release["nodes"]);
	assert_eq!(over, 0, "frames over the 8.3 ms budget");
}
