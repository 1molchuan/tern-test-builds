//! `park block` and `park unpark`, the lines `tern park` and `tern unpark`
//! send the window showing a block's session: any block parked by id and
//! brought back in a tab of its own, in its session or another, shown or
//! left out of sight, and what each refuses.

use stencil_harness::{Session, Viewport};
use tern::view::Tern;

/// Runs control line `line`; panics on an error.
fn run(window: &mut Session<Tern>, line: &str) {
	let (result, _) = window.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"));
}

/// Runs control line `line`, which must fail; its error.
fn refused(window: &mut Session<Tern>, line: &str) -> String {
	let (result, _) = window.control(line);
	result.err().unwrap_or_else(|| panic!("{line} succeeded"))
}

/// A fresh window `name` at 1280×800 px whose session `work` shows a tab
/// split in two; the blocks, left first.
fn window(name: &str) -> (Session<Tern>, [u64; 2]) {
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut window = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	window
		.open(name, std::env::temp_dir().join(format!("stencil-{name}")), viewport, false, "")
		.expect("tern boots");
	for line in ["ready", "split right", "session rename work"] {
		run(&mut window, line);
	}
	let leaves = window.app().session.tab().expect("a tab").root.leaves();
	let [left, right] = leaves[..] else {
		panic!("two blocks, not {leaves:?}");
	};
	(window, [left, right])
}

/// What the window shows: its session, tab and focused block.
fn shown(window: &mut Session<Tern>) -> (u64, Option<u64>, Option<u64>) {
	let s = &window.app().session;
	(s.space, s.tab().map(|t| t.id), s.focus_id())
}

#[test]
fn a_parked_block_comes_back_shown_in_a_tab_of_its_own() {
	let (mut window, [left, right]) = window("park-block-round-trip");
	let tab = window.app().session.tab().expect("a tab").id;
	// Not the focused block (the split's new one is).
	run(&mut window, &format!("park block {left}"));
	let s = &window.app().session;
	assert_eq!(s.parked_in(left), Some(s.space));
	assert!(s.tab_of(left).is_none(), "out of every tab");
	assert_eq!(s.tab().map(|t| t.root.leaves()), Some(vec![right]));
	let again = refused(&mut window, &format!("park block {left}"));
	assert_eq!(again, format!("block {left} is parked already"));

	run(&mut window, &format!("park unpark {left}"));
	let s = &window.app().session;
	assert!(!s.parked(left));
	let at = s.tab_of(left).expect("back in a tab");
	assert_eq!(s.tabs[at].root.leaves(), [left], "a tab of its own");
	assert_ne!(s.tabs[at].id, tab);
	assert_eq!(s.focus_id(), Some(left), "the window shows it");
	let again = refused(&mut window, &format!("park unpark {left}"));
	assert_eq!(again, format!("block {left} is not parked"));
}

#[test]
fn a_quiet_unpark_into_another_session_leaves_what_the_window_shows() {
	let (mut window, [left, _]) = window("park-block-elsewhere");
	run(&mut window, &format!("park block {left}"));
	run(&mut window, "session new other");
	let other = window.app().session.space;
	run(&mut window, "session switch work");
	let before = shown(&mut window);
	assert_ne!(before.0, other);

	run(&mut window, &format!("park unpark {left} in {other} quiet"));
	let s = &window.app().session;
	let at = s.tab_of(left).expect("back in a tab");
	assert_eq!((s.tabs[at].space, s.tabs[at].root.leaves()), (other, vec![left]));
	assert_eq!(shown(&mut window), before, "the same session, tab and focus");
}

#[test]
fn park_block_and_park_unpark_say_what_they_refuse() {
	let (mut window, [left, _]) = window("park-block-refusals");
	let unknown = refused(&mut window, "park block 987654321");
	assert_eq!(unknown, "no tab of this window holds block 987654321");

	run(&mut window, &format!("park block {left}"));
	let nowhere = refused(&mut window, &format!("park unpark {left} in 987654321"));
	assert_eq!(nowhere, "this window has no session 987654321");
	assert!(window.app().session.parked(left), "still parked");

	// A Workplane has its tab to itself.
	run(&mut window, "workplane new");
	let plane = window
		.app()
		.session
		.panes
		.iter()
		.find(|p| p.is_fullscreen())
		.map(|p| p.id)
		.expect("a Workplane");
	let whole = refused(&mut window, &format!("park block {plane}"));
	assert_eq!(whole, format!("block {plane} has its tab to itself and parks only with it"));
	assert!(window.app().session.tab_of(plane).is_some());
}
