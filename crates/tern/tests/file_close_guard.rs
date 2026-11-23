//! Closing a tab whose file blocks hold unsaved text asks first, end to end
//! on a headless Tern, as closing such a block alone does: Save / Don't
//! Save / Cancel. Cancel keeps the tab and its text, Don't Save closes it
//! with the file as it was on disk, and Save writes every unsaved file of
//! the tab, then closes it.
//!
//! Headless ([`hermetic::session`]).

use std::time::{Duration, Instant};

use stencil_harness::{Session, Viewport};
use stencil_tern::{
	settings::ConfirmClose,
	view::{Tern, commands::Command},
};
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// How many dialogs wait for an answer.
fn questions(session: &mut Session<Tern>) -> usize {
	let system = run(session, "system").expect("system state");
	system["dialogs"].as_array().map_or(0, Vec::len)
}

/// Whether tab `tab` is open.
fn tab_open(session: &mut Session<Tern>, tab: u64) -> bool {
	session.app().session.tabs.iter().any(|t| t.id == tab)
}

/// A file block on a scratch copy of each fixture of `names`, in a new tab,
/// with a line typed at its top; returns the tab and the files' paths with
/// their content on disk.
fn unsaved_tab(session: &mut Session<Tern>, names: &[&str]) -> (u64, Vec<(String, String)>) {
	run(session, "tab new");
	run(session, "ready");
	let mut files = Vec::new();
	for name in names {
		run(session, &format!("file scratch {name} split"));
		run(session, "file select 0 0");
		let path = session
			.app()
			.session
			.focused()
			.and_then(|p| p.file())
			.map(|b| b.file.path.to_string_lossy().into_owned())
			.expect("the focused file block");
		let disk = std::fs::read_to_string(&path).expect("the scratch file");
		run(session, r#"type "// unsaved\n""#);
		files.push((path, disk));
	}
	let tab = session
		.app()
		.session
		.tab()
		.map(|t| t.id)
		.expect("the new tab");
	(tab, files)
}

/// Closes tab `tab` as ⌥⌘W does; asserts that it asks first and keeps the
/// tab open meanwhile.
fn close_asks(session: &mut Session<Tern>, tab: u64) {
	assert_eq!(questions(session), 0, "no question before closing");
	Command::CloseTab.run(session.app());
	run(session, "wait 50");
	assert_eq!(questions(session), 1, "closing a tab with unsaved text asks first");
	assert!(tab_open(session, tab), "the tab stays open until the answer");
}

#[test]
fn closing_a_tab_with_unsaved_text_asks_first() {
	let mut session = hermetic::session("file-close-guard");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	let out = std::env::temp_dir().join("stencil-file-close-guard");
	session
		.open("file-close-guard", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "window-focus on");
	run(&mut session, "ready");
	// Only the unsaved text asks: an idle shell never does.
	session.app().session.settings.confirm_close = ConfirmClose::Never;

	let (tab, files) = unsaved_tab(&mut session, &["crlf.txt"]);
	let [(path, disk)] = &files[..] else {
		panic!("one file");
	};
	let block = session.app().session.focus_id().expect("the file block");
	let dirty = |session: &mut Session<Tern>| {
		session
			.app()
			.session
			.pane(block)
			.and_then(|p| p.file())
			.is_some_and(|b| b.dirty)
	};
	assert!(dirty(&mut session), "the typed line is unsaved");

	// Cancel: the tab and its text stay; nothing is written.
	close_asks(&mut session, tab);
	run(&mut session, "dialog button 2");
	run(&mut session, "wait 50");
	assert_eq!(questions(&mut session), 0);
	assert!(tab_open(&mut session, tab), "Cancel keeps the tab");
	assert!(dirty(&mut session), "Cancel keeps the unsaved text");
	assert_eq!(&std::fs::read_to_string(path).expect("the file"), disk);

	// Don't Save: the tab closes, the file as it was.
	close_asks(&mut session, tab);
	run(&mut session, "dialog button 1");
	run(&mut session, "wait 50");
	assert!(!tab_open(&mut session, tab), "Don't Save closes the tab");
	assert_eq!(&std::fs::read_to_string(path).expect("the file"), disk);

	// Save: every unsaved file of the tab is written, then the tab closes.
	let (tab, files) = unsaved_tab(&mut session, &["sample.rs", "links.txt"]);
	close_asks(&mut session, tab);
	run(&mut session, "dialog button 0");
	// The hub writes on its own thread, in real time.
	let start = Instant::now();
	while tab_open(&mut session, tab) {
		assert!(start.elapsed() < Duration::from_secs(10), "the tab never closed after Save");
		run(&mut session, "wait 50");
		std::thread::sleep(Duration::from_millis(20));
	}
	for (path, disk) in &files {
		let saved = std::fs::read_to_string(path).expect("the file");
		let written = saved.starts_with("// unsaved") && saved.ends_with(disk.as_str());
		assert!(written, "{path} holds the typed line over its text: {saved}");
	}
}
