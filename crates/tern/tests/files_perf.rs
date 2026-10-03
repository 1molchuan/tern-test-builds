//! The Files pane stays cheap on a huge tree: a 500 000-row model
//! scrolls and takes arrow keys with only the rows that enter the
//! viewport rewritten, and no frame over the 8.3 ms budget; the loaded
//! pane hides and shows, and a filter query's results apply, within
//! 2 ms.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock
//! with timing on; the rows are merged into the model directly (`files
//! model`), so the numbers are the view's, not the disk's.
//!
//! Stepped runs ([`Watch`]) go one frame at a time and check every frame:
//! its work against the §6 budget, and every row inside the viewport
//! showing its model row's name (no blank or stale row, ever).
//!
//! `.config/nextest.toml` reserves all test slots for this binary: the
//! wall-clock phase budgets must not measure other workspace tests' CPU/GPU
//! contention. Run this binary alone when using the cargo test runner.

mod hermetic;

use std::collections::BTreeMap;

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport};

/// Rows in the model: 100 folders of `ROWS / 100` files.
const ROWS: usize = 500_000;
/// Model rows per folder, its own row included.
const PER: usize = ROWS / 100 + 1;
/// Row pitch in CSS px (kit `TREE_ROW`).
const ROW: f64 = 24.0;
/// Most elements a frame showing no newly filled row may restyle: the two
/// rows whose selection changes, each with its icon and label.
const RESTYLED: usize = 6;
/// More a frame may restyle per row it fills in view (a sticky row, a row
/// scrolled in): the row and what its new state reaches.
const RESTYLED_PER_ROW: usize = 10;
/// Most boxes a frame may lay out: a refilled row, its label and the
/// label's text.
const LAID_OUT: usize = 4;
/// Most elements the pointer entering the pane may restyle: the pane
/// (`.ft:hover`), its header tools and the masked title (`.ft:hover .ft-rv`,
/// `.ft:hover .ft-title`), the row under the pointer and its label.
const ENTER_RESTYLED: f64 = 8.0;
/// Most style + layout + paint time (ms) a frame may take while the loaded
/// pane hides or shows (§6 "Show (warm root)") or a filter query is typed,
/// and the main-thread CPU time of applying a query's results with their
/// frame (§6 "Filter keystroke": UI apply).
const APPLY_MS: f64 = 2.0;
/// Files in the on-disk tree the filter runs over: ten times the results
/// the filter shows at most (`MATCH_CAP`), so a query's results are capped
/// as on a huge tree (the match itself runs off the UI thread).
const FILTER_FILES: usize = 50_000;
/// The filter query typed.
const QUERY: &str = "f001";
/// Runs of a scenario timed by the wall clock (style, layout, paint),
/// allowing for transient system preemption even with workspace tests isolated:
/// the best run counts; the per-frame limits remain unchanged.
const RUNS: usize = 3;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// `perf since`, after the lines run.
fn measure(session: &mut Session<Tern>, lines: &[String]) -> Json {
	run(session, "perf mark");
	for line in lines {
		run(session, line);
	}
	run(session, "perf since").expect("perf since replies")
}

/// A `perf since` phase maximum.
fn max(s: &Json, key: &str) -> f64 {
	s[key]["max"].as_f64().unwrap_or(0.0)
}

/// Sends `input` (if any) and lets one frame pass (`ms` < 8.3); its
/// `perf since`.
fn frame(session: &mut Session<Tern>, input: Option<&str>, ms: f64) -> Json {
	run(session, "perf mark");
	if let Some(input) = input {
		run(session, input);
	}
	run(session, &format!("wait {ms}"));
	run(session, "perf since").expect("perf since replies")
}

/// The most style + layout + paint time (ms) of one frame in `s` (the
/// phases' maxima: an upper bound when `s` holds several frames).
fn work(s: &Json) -> f64 {
	max(s, "style") + max(s, "layout") + max(s, "paint")
}

/// The elements `s`'s frames restyled, counted by their path's first
/// `depth` steps (for failure messages).
fn restyled_by(s: &Json, depth: usize) -> BTreeMap<String, usize> {
	let mut by = BTreeMap::new();
	for f in s["nodes"].as_array().into_iter().flatten() {
		for p in f["restyled"]
			.as_array()
			.into_iter()
			.flatten()
			.filter_map(Json::as_str)
		{
			let key: Vec<&str> = p.split('>').take(depth).collect();
			*by.entry(key.join(">")).or_default() += 1;
		}
	}
	by
}

/// The name model row `r` shows (`files model`: `dirNNN`, then its files
/// `fileNNN_IIIIII.rs`, every seventh `.md`).
fn name(r: usize) -> String {
	let (f, k) = (r / PER, r % PER);
	if k == 0 {
		return format!("dir{f:03}");
	}
	let i = k - 1;
	format!("file{f:03}_{i:06}.{}", if i % 7 == 0 { "md" } else { "rs" })
}

/// One stepped frame's work and what it showed.
#[derive(Debug)]
struct Frame {
	/// Frames drawn (0: idle).
	drawn:    u64,
	/// Elements restyled.
	restyled: usize,
	/// Boxes laid out (anonymous text boxes included).
	laid_out: usize,
	/// Rows filled in view: rows that entered the viewport, sticky rows
	/// that changed.
	filled:   usize,
	/// Frames over the main-thread budget.
	over:     u64,
}

/// Steps a session frame by frame, checking each frame's rows against the
/// model and collecting its work.
struct Watch {
	/// The body's `[left, top, width, height]` in the viewport.
	body:   [f64; 4],
	/// Rows inside the viewport at the last frame.
	shown:  Vec<usize>,
	/// The sticky stack's label at the last frame.
	stuck:  Option<String>,
	/// Every frame so far.
	frames: Vec<Frame>,
}

impl Watch {
	/// Watches the pane as it stands.
	fn new(session: &mut Session<Tern>) -> Self {
		let body = run(session, "dump .ft-body").expect("dump");
		let rect = &body["elements"][0]["rect"];
		let body = [0, 1, 2, 3].map(|i| {
			rect[i]
				.as_f64()
				.unwrap_or_else(|| panic!("no .ft-body box: {body}"))
		});
		let mut watch = Self { body, shown: Vec::new(), stuck: None, frames: Vec::new() };
		(watch.shown, watch.stuck) = watch.check(session);
		watch
	}

	/// Sends `input` (if any), lets one frame pass (`ms` < 8.3) and checks
	/// it.
	fn step(&mut self, session: &mut Session<Tern>, input: Option<&str>, ms: f64) {
		let since = frame(session, input, ms);
		let (shown, stuck) = self.check(session);
		let entered = shown.iter().filter(|r| !self.shown.contains(r)).count();
		let filled = entered + usize::from(stuck.is_some() && stuck != self.stuck);
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small counts")]
		let frame = Frame {
			drawn: since["frames"].as_u64().unwrap_or(0),
			restyled: max(&since, "restyled") as usize,
			laid_out: max(&since, "laidOut") as usize,
			filled,
			over: since["threadOver8ms"].as_u64().unwrap_or(0),
		};
		self.frames.push(frame);
		(self.shown, self.stuck) = (shown, stuck);
	}

	/// Steps idle frames until the overscan rows a sync deferred are all
	/// filled (a row a frame); panics past `limit` frames.
	fn settle(&mut self, session: &mut Session<Tern>, limit: usize) {
		for _ in 0..limit {
			let state = run(session, "state").expect("state");
			if state["files"]["pool"]["deferred"] == false {
				return;
			}
			self.step(session, None, 8.0);
		}
		panic!("the overscan never caught up in {limit} frames");
	}

	/// Every row inside the viewport shows its model row's name at its
	/// place, and the sticky stack its folder's; returns those rows and the
	/// stack's label.
	fn check(&self, session: &mut Session<Tern>) -> (Vec<usize>, Option<String>) {
		let state = run(session, "state").expect("state");
		let files = &state["files"];
		let rows = files["rows"].as_u64().expect("rows") as usize;
		let scroll = files["pool"]["scroll"].as_f64().expect("pool scroll");
		let [_, top, _, height] = self.body;
		let dom = run(session, "tree .ft-body .tree-row").expect("tree");
		let mut at: BTreeMap<usize, Vec<String>> = BTreeMap::new();
		for n in dom["nodes"].as_array().expect("nodes") {
			let y = n["rect"][1].as_f64().expect("rect");
			if y + ROW <= top || y >= top + height {
				continue;
			}
			let offset = y - top + scroll;
			let r = (offset / ROW).round();
			assert!(
				(offset - r * ROW).abs() < 0.5,
				"a row out of place at {y} (scroll {scroll}): {n}"
			);
			#[expect(
				clippy::cast_possible_truncation,
				clippy::cast_sign_loss,
				reason = "row indices"
			)]
			at.entry(r as usize)
				.or_default()
				.push(n["text"].as_str().unwrap_or("").to_owned());
		}
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "row indices")]
		let (first, end) =
			((scroll / ROW) as usize, (((scroll + height) / ROW).ceil() as usize).min(rows));
		let shown: Vec<usize> = (first..end).collect();
		for &r in &shown {
			let want = name(r);
			match at.get(&r).map(Vec::as_slice) {
				Some([text]) => assert_eq!(text, &want, "row {r} (scroll {scroll}) shows {text:?}"),
				other => panic!("row {r} (scroll {scroll}) shows {other:?}, want [{want:?}]"),
			}
		}
		// The stack: the folder of the first row wholly below the top, unless
		// that row is a folder's own.
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "row indices")]
		let under = ((scroll / ROW).ceil() as usize).min(rows - 1);
		let want = (!under.is_multiple_of(PER)).then(|| name(under / PER * PER));
		let stuck = run(session, "tree .ft-stuck").expect("tree");
		let stuck: Vec<String> = stuck["nodes"]
			.as_array()
			.expect("nodes")
			.iter()
			.filter(|n| {
				!n["class"]
					.as_str()
					.unwrap_or("")
					.split(' ')
					.any(|c| c == "parked")
			})
			.map(|n| n["text"].as_str().unwrap_or("").to_owned())
			.collect();
		assert_eq!(stuck, Vec::from_iter(want.clone()), "sticky stack at scroll {scroll}");
		(shown, want)
	}

	/// Asserts every frame since `from` within the budget, with `per_row`
	/// more boxes laid out per row filled in view; returns the most
	/// restyled and laid out by frames that filled no row and by those that
	/// did, and how many frames were drawn.
	fn budget(&self, what: &str, from: usize, per_row: usize) -> Json {
		let frames = &self.frames[from..];
		let mut most = [[0; 2]; 2];
		for (i, f) in frames.iter().enumerate() {
			let restyled = RESTYLED + RESTYLED_PER_ROW * f.filled;
			assert!(
				f.restyled <= restyled,
				"{what}: frame {i} restyled {} > {restyled}: {f:?}",
				f.restyled
			);
			let laid_out = LAID_OUT + per_row * f.filled;
			assert!(
				f.laid_out <= laid_out,
				"{what}: frame {i} laid out {} > {laid_out}: {f:?}",
				f.laid_out
			);
			assert_eq!(f.over, 0, "{what}: frame {i} over budget: {f:?}");
			let m = &mut most[usize::from(f.filled > 0)];
			m[0] = m[0].max(f.restyled);
			m[1] = m[1].max(f.laid_out);
		}
		let drawn: u64 = frames.iter().map(|f| f.drawn).sum();
		serde_json::json!({
			"frames": drawn,
			"quiet": { "restyled": most[0][0], "laidOut": most[0][1] },
			"filling": { "restyled": most[1][0], "laidOut": most[1][1] },
		})
	}
}

#[test]
fn huge_trees_scroll_and_step_within_the_frame_budget() {
	let mut session = hermetic::session("files-perf");
	let viewport = Viewport { width: 1440.0, height: 900.0, scale: 1.0 };
	session
		.open("files-perf", std::env::temp_dir().join("stencil-files-perf"), viewport, false, "")
		.expect("tern boots");
	for line in
		["layout tiles", "window-focus on", "ready", "files fixture empty", "ready", "files wait"]
	{
		run(&mut session, line);
	}
	run(&mut session, &format!("files model {ROWS}"));
	let state = run(&mut session, "state").expect("state");
	assert_eq!(state["files"]["rows"].as_u64(), Some(ROWS as u64 + 100), "{}", state["files"]);
	run(&mut session, "files focus");
	run(&mut session, "wait 500");

	// Arrow keys: the cursor moves in the same frame, a handful of
	// elements restyled and laid out per keystroke; the rows scrolled in
	// were filled a frame ahead (overscan), the sticky folder row appearing
	// is the only row filled in view.
	let mut watch = Watch::new(&mut session);
	for _ in 0..50 {
		watch.step(&mut session, Some("key Down"), 5.0);
		watch.step(&mut session, None, 5.0);
	}
	let keys = watch.budget("arrow keys", 0, 0);
	eprintln!("files perf: keys {keys}");
	assert!(keys["frames"].as_u64().unwrap_or(0) >= 50, "arrow keys drew: {keys}");

	// A held arrow key at the fastest macOS repeat (InitialKeyRepeat 15,
	// KeyRepeat 2): 225 ms, then a step every 30 ms.
	let from = watch.frames.len();
	watch.step(&mut session, Some("key Down"), 7.5);
	for _ in 0..29 {
		watch.step(&mut session, None, 7.5);
	}
	for _ in 0..240 {
		watch.step(&mut session, Some("key Down"), 7.5);
		for _ in 0..3 {
			watch.step(&mut session, None, 7.5);
		}
	}
	watch.settle(&mut session, 8);
	let repeat = watch.budget("key repeat", from, 0);
	eprintln!("files perf: repeat {repeat}");
	let state = run(&mut session, "state").expect("state");
	assert_eq!(
		state["files"]["cursor"].as_str(),
		Some("dir000/file000_000290.rs"),
		"{}",
		state["files"]
	);

	// A wheel sweep over the body: every frame within budget, and the rows
	// rewritten are only the ones entering.
	let [left, top, _, _] = watch.body;
	let (x, y) = (left + 60.0, top + 200.0);
	// The pointer rests outside the window, left of the pane (at its edge),
	// so the frame is the pane's entering alone (not the terminal's leaving).
	assert!(left < 40.0, "the pane starts at the window's edge: {:?}", watch.body);
	run(&mut session, &format!("move {} {y}", left - 40.0));
	run(&mut session, "wait 300");
	// The pointer entering the pane restyles what `:hover` on the pane and
	// the row under it can reach (the header tools, the masked title, the row
	// and its label), not the pane's subtree; the tools overlay the header,
	// so nothing reflows.
	let enter = measure(&mut session, &[format!("move {x} {y}"), String::from("wait 10")]);
	eprintln!("files perf: enter {enter}");
	assert!(max(&enter, "restyled") <= ENTER_RESTYLED, "pointer enter restyled: {enter}");
	assert!(max(&enter, "laidOut") <= LAID_OUT as f64, "pointer enter laid out: {enter}");
	assert_eq!(enter["threadOver8ms"].as_u64(), Some(0), "pointer enter over budget: {enter}");
	// From the terminal beside it, the frame also has the terminal's
	// leaving (its header tools) and the grip the pointer crosses; inside
	// the pane, the same.
	run(&mut session, &format!("move {} {y}", left + watch.body[2] + 200.0));
	run(&mut session, "wait 300");
	let beside = measure(&mut session, &[format!("move {x} {y}"), String::from("wait 10")]);
	for frame in beside["nodes"].as_array().expect("nodes") {
		let inside: Vec<_> = frame["restyled"]
			.as_array()
			.expect("restyled")
			.iter()
			.filter_map(Json::as_str)
			.filter(|p| p.contains(">nav.ft") && !p.contains(">div.ft-grip"))
			.collect();
		assert!(
			inside.len() as f64 <= ENTER_RESTYLED,
			"pointer enter from the terminal restyled in the pane: {inside:?}"
		);
	}
	assert!(
		max(&beside, "laidOut") <= LAID_OUT as f64,
		"pointer enter from the terminal laid out: {beside}"
	);
	run(&mut session, "wait 300");
	let mut sweep = Vec::new();
	sweep.extend((0..120).flat_map(|_| [String::from("wheel 0 480"), String::from("wait 10")]));
	let since = measure(&mut session, &sweep);
	assert_eq!(since["threadOver8ms"].as_u64(), Some(0), "scrolling over budget: {since}");
	assert!(since["frames"].as_u64().unwrap_or(0) >= 120, "scrolling drew: {since}");
	// 480 px = 20 rows enter per step: their slots are refilled, the rest
	// of the pool is untouched (a row is 11 elements).
	eprintln!("files perf: scroll {since}");
	assert!(max(&since, "restyled") <= 20.0 * 11.0, "scrolling restyled: {since}");
	let state = run(&mut session, "state").expect("state");
	let visible = &state["files"]["pool"]["visible"];
	// 120 × 480 px is at least 2 000 rows of ≤ 28 px.
	assert!(visible[0].as_u64().unwrap_or(0) >= 2_000, "the sweep scrolled: {}", state["files"]);

	// A trackpad fling: a short pan, then momentum from 60 000 px a frame
	// decaying over 2 s (about 85 000 rows, across folders). Rows scrolled
	// in are filled in the frame that shows them; each lays out its row,
	// label and label text there, the overscan waits for the fling to end.
	let mut watch = Watch::new(&mut session);
	let from = watch.frames.len();
	watch.step(&mut session, Some("wheel 0 400 phase began"), 8.0);
	for _ in 0..8 {
		watch.step(&mut session, Some("wheel 0 1600 phase changed"), 8.0);
	}
	watch.step(&mut session, Some("wheel 0 0 phase ended"), 8.0);
	let mut dy = 60_000.0_f64;
	watch.step(&mut session, Some(&format!("wheel 0 {dy:.0} momentum began")), 8.0);
	for _ in 0..240 {
		dy *= 0.98;
		watch.step(&mut session, Some(&format!("wheel 0 {dy:.0} momentum changed")), 8.0);
	}
	watch.step(&mut session, Some("wheel 0 0 momentum ended"), 8.0);
	// Then the overscan fills, a row a frame.
	watch.settle(&mut session, 40);
	let fling = watch.budget("fling", from, 3);
	eprintln!("files perf: fling {fling}");
	let state = run(&mut session, "state").expect("state");
	assert!(
		state["files"]["pool"]["visible"][0].as_u64().unwrap_or(0) >= 80_000,
		"the fling flew: {}",
		state["files"]
	);

	// Hiding the loaded pane and showing it again (⌃⌘E): it slides out and
	// in, the stage widens and narrows; every frame's style, layout and
	// paint stay within 2 ms.
	run(&mut session, "wait 300");
	// Per direction, the run whose slowest frame was fastest: that frame's
	// time, the most restyled and laid out, and that frame.
	let mut best: [Option<(f64, f64, f64, Json)>; 2] = [None, None];
	for _ in 0..RUNS {
		for (k, open) in [false, true].into_iter().enumerate() {
			let mut worst = (0.0_f64, 0.0_f64, 0.0_f64, Json::Null);
			for i in 0..48 {
				let since = frame(&mut session, (i == 0).then_some("key Ctrl+Meta+e"), 8.0);
				let ms = work(&since);
				(worst.1, worst.2) =
					(worst.1.max(max(&since, "restyled")), worst.2.max(max(&since, "laidOut")));
				if ms >= worst.0 {
					(worst.0, worst.3) = (ms, since);
				}
			}
			let state = run(&mut session, "state").expect("state");
			assert_eq!(state["files"]["shown"].as_bool(), Some(open), "{}", state["files"]);
			if best[k].as_ref().is_none_or(|b| worst.0 < b.0) {
				best[k] = Some(worst);
			}
		}
		if best.iter().flatten().all(|b| b.0 <= APPLY_MS) {
			break;
		}
	}
	for (what, best) in ["hide", "show"].into_iter().zip(best) {
		let (ms, restyled, laid_out, since) = best.expect("a run");
		eprintln!(
			"files perf: {what}: frames ≤ {ms:.2} ms (style + layout + paint), restyled ≤ \
			 {restyled}, laid out ≤ {laid_out}"
		);
		assert!(
			ms <= APPLY_MS,
			"{what}: a frame took {ms:.2} ms (style + layout + paint) in each of {RUNS} runs, \
			 restyled {:?}: {since}",
			restyled_by(&since, 7)
		);
	}

	// Typing a filter query over a tree on disk, a key at a time (its
	// answer held until the key's frame is drawn, so the two are measured
	// apart): the key's frame, the frame its results (capped, tree-ordered)
	// land in and the overscan refills after it each stay within 2 ms of
	// style + layout + paint (with what input or the results forced between
	// frames), and so do the results' apply and their frame's update and
	// paint together.
	run(&mut session, &format!("files fixture synth {FILTER_FILES}"));
	run(&mut session, "files wait");
	// The index builds with the first query; clearing it (each run) keeps
	// the field focused.
	run(&mut session, "files filter f");
	run(&mut session, "files wait");
	// Per key, the run where it cost least: the most of its frames' style +
	// layout + paint and its results' apply + update + paint, the summary
	// and the `perf since` of its results.
	let mut best: Vec<Option<(f64, String, Json)>> = vec![None; QUERY.len()];
	for _ in 0..RUNS {
		run(&mut session, "files filter");
		run(&mut session, "files wait");
		let mut query = String::new();
		for (k, c) in QUERY.chars().enumerate() {
			query.push(c);
			run(&mut session, "files hold");
			let key = work(&frame(&mut session, Some(&format!("type \"{c}\"")), 8.0));
			// The match takes ≤ 30 ms (§6): its answer waits by now (else it
			// lands on a wake during the release's settle).
			std::thread::sleep(std::time::Duration::from_millis(100));
			// The release applies it (`applyMs`, main-thread CPU, the style
			// and layout its scroll forced included), then its frame (update
			// and paint: the rest of its style and layout) and the
			// overscan's follow; the most among those counts as the
			// results' frame.
			let since = measure(&mut session, &[String::from("files release")]);
			let state = run(&mut session, "state").expect("state");
			let files = &state["files"];
			let filter = &files["filter"];
			assert_eq!(filter["query"].as_str(), Some(query.as_str()), "{files}");
			assert!(filter["matches"].as_u64().unwrap_or(0) > 0, "{query:?}: no results: {filter}");
			assert_eq!(files["pool"]["deferred"], false, "{query:?}: the overscan waits: {files}");
			let (apply, ms) = (filter["applyMs"].as_f64().expect("applyMs"), work(&since));
			let frame_ms = max(&since, "update") + max(&since, "paint");
			let cost = key.max(ms).max(apply + frame_ms);
			let summary = format!(
				"filter {query:?} ({} matches): key {key:.2} ms; results apply {apply:.2} + update \
				 and paint {frame_ms:.2} ms, frames ≤ {ms:.2} ms style + layout + paint, restyled {}, \
				 laid out {}",
				filter["matches"],
				max(&since, "restyled"),
				max(&since, "laidOut")
			);
			if best[k].as_ref().is_none_or(|b| cost < b.0) {
				best[k] = Some((cost, summary, since));
			}
		}
		if best.iter().flatten().all(|b| b.0 <= APPLY_MS) {
			break;
		}
	}
	for best in best {
		let (cost, summary, since) = best.expect("a run");
		eprintln!("files perf: {summary}");
		assert!(
			cost <= APPLY_MS,
			"{summary} in each of {RUNS} runs, restyled {:?}: {since}",
			restyled_by(&since, 7)
		);
	}
}
