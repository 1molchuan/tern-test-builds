//! A notification banner always comes to rest at the window's top right,
//! end to end on a headless Tern whose window is in the background (as when
//! an agent finishes its turn out of sight):
//! - it slides in on frames the document keeps asking for, and rests;
//! - two fingers swiping it partway whose end never arrives (momentum comes
//!   instead) spring it back: before, the engine dropped the claimed swipe
//!   without telling the card, which stayed held partway right of its place for
//!   good;
//! - a press dragging it partway whose release never arrives (the next press
//!   comes instead) springs it back too: before, the card kept the lost press
//!   and stayed where the drag left it.
//!
//! A card about a pane with a long label, in a split tab with another name,
//! stays inside the window (before, its unbroken title widened it past the
//! window's right edge) and says which pane and what happened, without the
//! tab's name or the label twice.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock.

use stencil_harness::{Session, Viewport};
use stencil_math::DRect;
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Window size (CSS px).
const VIEWPORT: Viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The text of the first element matching `selector`.
fn text(session: &mut Session<Tern>, selector: &str) -> String {
	let tree = run(session, &format!("tree {selector}")).expect("tree");
	tree["nodes"][0]["text"]
		.as_str()
		.unwrap_or_else(|| panic!("no {selector}: {tree}"))
		.to_owned()
}

/// The card's layout box (viewport px; its place, before transforms).
fn card(session: &mut Session<Tern>) -> DRect {
	let tree = run(session, "tree .tn-bn-card").expect("tree");
	let r = tree["nodes"][0]["rect"]
		.as_array()
		.unwrap_or_else(|| panic!("no card: {tree}"));
	DRect::from([0, 1, 2, 3].map(|i| r.get(i).and_then(Json::as_f64).unwrap_or(0.0)))
}

/// How far right of its place the card is drawn (its computed transform's
/// horizontal translation, px): 0 at rest.
fn off(session: &mut Session<Tern>) -> f64 {
	let dump = run(session, "dump .tn-bn-card").expect("dump");
	let transform = dump["elements"][0]["transform"]
		.as_str()
		.unwrap_or_else(|| panic!("no card: {dump}"));
	if transform == "none" {
		return 0.0;
	}
	let values: Vec<f64> = transform
		.trim_start_matches("matrix(")
		.trim_end_matches(')')
		.split(',')
		.map(|v| {
			v.trim()
				.parse()
				.unwrap_or_else(|_| panic!("transform {transform}"))
		})
		.collect();
	assert_eq!(values.len(), 6, "a 2D matrix: {transform}");
	values[4]
}

/// The banners in `state`.
fn banners(session: &mut Session<Tern>) -> Json {
	run(session, "state").expect("state")["inbox"]["banners"].clone()
}

/// Whether a hand still holds the only card.
fn held(session: &mut Session<Tern>) -> bool {
	let banners = banners(session);
	assert_eq!(banners.as_array().map(Vec::len), Some(1), "one card: {banners}");
	assert_eq!(banners[0]["phase"], "up", "the card stays up: {banners}");
	banners[0]["held"]
		.as_bool()
		.unwrap_or_else(|| panic!("held: {banners}"))
}

/// Whether the document keeps asking for frames for the card.
fn sliding(session: &mut Session<Tern>) -> bool {
	let stats = run(session, "stats").expect("stats");
	stats["animating"]["elements"]
		.as_array()
		.is_some_and(|paths| {
			paths
				.iter()
				.any(|p| p.as_str().is_some_and(|p| p.contains("tn-bn-card")))
		})
}

#[test]
fn a_banner_about_a_long_label_fits_and_names_the_pane() {
	let mut session = hermetic::session("banner-long");
	let out = std::env::temp_dir().join(format!("stencil-banner-long-out-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	session
		.open("banner-long", out, VIEWPORT, false, "")
		.expect("tern boots");
	// The pane's label is its directory's name.
	let pane = "rewrite-unreleased-tern-changelog-entries-and-more-words-that-run-long";
	let tab = "IPV6: Find tdpServer vulnerability";
	let dir = std::env::temp_dir()
		.join(format!("stencil-banner-long-{}", std::process::id()))
		.join(pane);
	std::fs::create_dir_all(&dir).expect("pane directory");
	for line in [
		"ready".to_owned(),
		"split right".to_owned(),
		"ready".to_owned(),
		format!("rename \"{tab}\""),
		format!("run \"cd '{}'\"", dir.display()),
		"ready".to_owned(),
		"window-focus off".to_owned(),
		"alert finished".to_owned(),
		"wait 800".to_owned(),
	] {
		run(&mut session, &line);
	}
	let card = card(&mut session);
	let (x, w) = (card.x, card.w);
	let width = f64::from(VIEWPORT.width);
	assert!(x >= 0.0 && x + w <= width, "the card fits the window: x {x}, w {w}");
	let card = text(&mut session, ".tn-bn-card");
	assert_eq!(text(&mut session, ".tn-bn-t"), pane, "the card names the pane");
	assert!(!card.contains(tab), "the tab's name stays off the card: {card}");
	assert_eq!(card.matches(pane).count(), 1, "the label shows once: {card}");
	let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
}

#[test]
fn a_banner_comes_to_rest_whatever_happens_to_the_hand_on_it() {
	let mut session = hermetic::session("banner-release");
	let out =
		std::env::temp_dir().join(format!("stencil-banner-release-out-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	session
		.open("banner-release", out, VIEWPORT, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		"split right",
		"ready",
		"window-focus off",
		"alert done 0 \"npm run build\" 12",
		"wait 50",
	] {
		run(&mut session, line);
	}
	// Sliding in from the right (the alert's settle ran most of it), the
	// window in the background.
	assert!(sliding(&mut session), "the slide-in keeps frames coming");
	run(&mut session, "wait 700");
	assert!(!sliding(&mut session), "the slide-in ended");
	assert!(off(&mut session).abs() < 0.5, "at rest: {}", off(&mut session));
	assert!(!held(&mut session));

	let card = card(&mut session);
	let (x, y, w, h) = (card.x, card.y, card.w, card.h);
	let (cx, cy) = (x + w / 2.0, y + h / 2.0);

	// Two fingers take it partway right; momentum arrives without their end.
	run(&mut session, &format!("move {cx} {cy}"));
	for line in [
		"wheel -6 0 phase began",
		"wheel -30 0 phase changed",
		"wheel -20 0 phase changed",
		"wheel -2 0 phase changed",
	] {
		run(&mut session, line);
	}
	assert!(held(&mut session), "the swipe holds the card");
	assert!(off(&mut session) > 20.0, "partway right: {}", off(&mut session));
	run(&mut session, "wheel -1 0 momentum began");
	run(&mut session, "wheel 0 0 momentum ended");
	assert!(!held(&mut session), "the swipe's lost end lets go of the card");
	run(&mut session, "wait 500");
	assert!(off(&mut session).abs() < 0.5, "sprung back: {}", off(&mut session));

	// A press drags it partway right; the next press comes without its
	// release.
	for line in [
		format!("down {cx} {cy}"),
		format!("move {} {cy}", cx + 30.0),
		format!("move {} {cy}", cx + 60.0),
	] {
		run(&mut session, &line);
	}
	assert!(held(&mut session), "the drag holds the card");
	assert!(off(&mut session) > 30.0, "partway right: {}", off(&mut session));
	run(&mut session, "down 300 500");
	run(&mut session, "up 300 500");
	assert!(!held(&mut session), "the lost release lets go of the card");
	run(&mut session, "wait 500");
	assert!(off(&mut session).abs() < 0.5, "sprung back: {}", off(&mut session));
}
