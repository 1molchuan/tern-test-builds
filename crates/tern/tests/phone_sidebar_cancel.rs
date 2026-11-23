//! A cancelled phone drawer touch rolls back, while the same completed
//! fling still opens or closes it. Exercise the real phone UI through the
//! headless touch pipeline, including pointer capture and its cancellation.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::{Tern, phone};
use stencil_window::Json;

use crate::hermetic;

/// Runs a scenario command against the real document.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|error| panic!("{line}: {error}"))
}

/// Counts matching document elements, including hidden ones.
fn count(session: &mut Session<Tern>, selector: &str) -> usize {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	dump["elements"].as_array().expect("dump elements").len()
}

/// Checks both the committed state and the drag's temporary presentation.
fn settled(session: &mut Session<Tern>, open: bool) {
	assert_eq!(phone::state(session.app())["drawer"], open, "drawer committed state");
	assert_eq!(count(session, ".ph-drag"), 0, "no drag presentation survives the touch");
	run(session, "wait 600");
	assert_eq!(phone::state(session.app())["drawer"], open, "settling must not toggle it");
	assert_eq!(count(session, "#tn-drawer[hidden]"), usize::from(!open));
	assert_eq!(count(session, "#tn-drawer[aria-hidden=true]"), usize::from(!open));
}

/// Travels far less than halfway across the drawer in one display frame:
/// opening on release must be a fling, not the distance threshold.
fn outward(session: &mut Session<Tern>) {
	run(session, "touch down 1 8 400");
	run(session, "touch move 1 64 400 steps 1");
	assert_eq!(phone::state(session.app())["drawer"], false, "drag has not committed");
}

/// The first move crosses the drawer's sideways slop; the second supplies
/// inward velocity. It still leaves much more than half the drawer out.
fn inward(session: &mut Session<Tern>) {
	run(session, "touch down 1 200 100");
	run(session, "touch move 1 180 100 steps 1");
	run(session, "touch move 1 140 100 steps 1");
	assert_eq!(phone::state(session.app())["drawer"], true, "drag has not committed");
}

#[test]
fn cancelled_phone_sidebar_flings_keep_the_committed_state() {
	// The only test in this binary: hermetic sets HOME before starting any
	// threads. Its directories and this output directory are process-local.
	let mut session = hermetic::session("phone-sidebar-cancel");
	let out = std::env::temp_dir()
		.join(format!("stencil-phone-sidebar-cancel-{}", std::process::id()))
		.join("shots");
	session
		.open(
			"phone-sidebar-cancel",
			out,
			Viewport { width: 390.0, height: 844.0, scale: 1.0 },
			false,
			"",
		)
		.expect("tern boots");
	for line in ["window-focus on", "ready", "phone on", "home-indicator 34", "wait 600"] {
		run(&mut session, line);
	}
	assert_eq!(phone::state(session.app())["on"], true, "real phone shell is active");
	settled(&mut session, false);

	outward(&mut session);
	run(&mut session, "touch cancel 1");
	settled(&mut session, false);

	// Repeating exactly the same motion with a real release opens it. This
	// also proves cancellation relinquished capture and permits a new touch.
	outward(&mut session);
	run(&mut session, "touch up 1 64 400");
	settled(&mut session, true);

	inward(&mut session);
	run(&mut session, "touch cancel 1");
	settled(&mut session, true);

	inward(&mut session);
	run(&mut session, "touch up 1 140 100");
	settled(&mut session, false);
}
