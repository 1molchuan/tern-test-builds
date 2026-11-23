//! A board block re-reading its file keeps showing what it showed: another
//! program (an agent) moves a ticket from Backlog to the top of Done, and
//! every lane still shows all its cards, the ones already done included;
//! then it deletes a card, and the section folded in List stays folded.
//! Last, scrolled down a long list, it adds cards above the ones in sight,
//! which stay where they were. Before, the re-read numbered the lanes anew:
//! the lanes after the edit were mounted fresh and freed the old ones with
//! the cards still in them (missing until the block was closed and
//! reopened), the folds, kept by lane, lost their lanes, and every card
//! node showed the card a place above its own, so the list slid down.
//!
//! Headless ([`hermetic::session`]).

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The `launch` board fixture, as `board fixture launch` copies it.
const LAUNCH: &str = include_str!("../goldens/fixtures/board/launch.md");

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Writes `text` as the board's file, as another program would.
fn write(session: &mut Session<Tern>, text: &str) {
	run(session, &format!("board write {:?}", text.replace('\n', "\\n")));
}

/// The text of every shown element `selector` matches, in order.
fn texts(session: &mut Session<Tern>, selector: &str) -> Vec<String> {
	let tree = run(session, &format!("tree {selector}")).expect("tree");
	tree["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|n| n["text"].as_str().map(str::to_owned))
		.collect()
}

/// The titles of the cards `lanes` (a lane selector) show, in order.
fn titles(session: &mut Session<Tern>, lanes: &str) -> Vec<String> {
	texts(session, &format!("{lanes} .bd-card .bd-ct"))
}

/// Where the card titled `title` shows (its title's top, px).
fn top(session: &mut Session<Tern>, title: &str) -> f64 {
	let tree = run(session, "tree .bd-card .bd-ct").expect("tree");
	tree["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.find(|n| n["text"] == title)
		.and_then(|n| n["rect"][1].as_f64())
		.unwrap_or_else(|| panic!("{title} shows"))
}

/// The titles of the folded sections.
fn folded(session: &mut Session<Tern>) -> Vec<String> {
	texts(session, ".bd-lane.folded .bd-lt")
}

#[test]
fn a_board_keeps_its_cards_and_folds_when_another_program_edits_it() {
	let mut session = hermetic::session("board-reload");
	let viewport = Viewport { width: 1600.0, height: 900.0, scale: 1.0 };
	session
		.open("board-reload", std::env::temp_dir().join("stencil-board-reload"), viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	run(&mut session, "board fixture launch");
	let before = titles(&mut session, ".bd-lane");
	assert_eq!(before.len(), 10, "the fixture's cards show: {before:?}");

	let moved = LAUNCH
		.replacen("- [ ] Pricing page copy #web\n", "", 1)
		.replacen("## Done\n\n", "## Done\n\n- [x] Pricing page copy #web\n", 1);
	assert_ne!(moved, LAUNCH, "the fixture has the card to move");
	write(&mut session, &moved);

	assert_eq!(
		titles(&mut session, ".bd-lane.done-lane"),
		["Pricing page copy", "Ship the beta to the waitlist", "Crash reporter opt-in"],
		"Done shows the moved card above the ones done before"
	);
	let mut expected: Vec<String> = before
		.into_iter()
		.filter(|t| t != "Pricing page copy")
		.collect();
	expected.insert(expected.len() - 2, String::from("Pricing page copy"));
	assert_eq!(titles(&mut session, ".bd-lane"), expected, "every other lane keeps its cards");

	run(&mut session, "board view list");
	run(&mut session, "board fold 2");
	assert_eq!(folded(&mut session), ["Doing"]);
	let deleted =
		moved.replacen("- [ ] Record the onboarding video #marketing 📅 2099-11-20\n", "", 1);
	assert_ne!(deleted, moved, "the fixture has the card to delete");
	write(&mut session, &deleted);
	assert_eq!(folded(&mut session), ["Doing"], "Doing stays folded after a card above it went");

	let long: String = std::iter::once(String::from("## Todo\n\n"))
		.chain((1..=60).map(|n| format!("- [ ] Card {n}\n")))
		.collect();
	write(&mut session, &long);
	run(&mut session, "move 1200 450");
	run(&mut session, "wheel 0 1200");
	run(&mut session, "wait 300");
	let before = top(&mut session, "Card 40");
	assert!((100.0..800.0).contains(&before), "Card 40 is in sight: {before}");
	let added = long.replacen("- [ ] Card 3\n", "- [ ] New A\n- [ ] New B\n- [ ] Card 3\n", 1);
	write(&mut session, &added);
	let after = top(&mut session, "Card 40");
	assert!(
		(after - before).abs() < 0.5,
		"the cards in sight stay where they were: {before} → {after}"
	);
}
