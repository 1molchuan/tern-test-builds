//! Text selected in a terminal becomes the primary selection, and a middle
//! click pastes it at the shell's prompt as Edit › Paste would (Linux
//! hosts; headless sessions keep a primary selection of their own), unless
//! Settings › General › Selection › Middle-click paste is off.
//!
//! Headless ([`hermetic::session`]).

use serde_json::Value;
use stencil_harness::{Session, Viewport};
use stencil_tern::{settings::MiddlePaste, view::Tern};

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Value> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Pane `pane`'s visible rows, joined by newlines.
fn screen(session: &mut Session<Tern>, pane: u64) -> String {
	let term = session
		.app()
		.session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.expect("the pane's terminal");
	(0..term.screen().rows())
		.map(|row| {
			term
				.screen()
				.runs(row)
				.into_iter()
				.map(|run| run.text)
				.collect::<String>()
		})
		.collect::<Vec<_>>()
		.join("\n")
}

/// Sets Middle-click paste to `to`, as the settings page does.
fn middle_paste(session: &mut Session<Tern>, to: MiddlePaste) {
	let app = session.app();
	app.session.settings.middle_paste = to;
	app.render();
}

#[test]
fn a_middle_click_pastes_the_selected_command_at_the_prompt() {
	let mut session = hermetic::session("term-middle-paste");
	let out =
		std::env::temp_dir().join(format!("stencil-term-middle-paste-out-{}", std::process::id()));
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("term-middle-paste", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	// The command shows unexpanded; only running it prints `pasted-42`.
	run(&mut session, r#"run "clear && printf 'echo pasted-$((6*7))\\n'""#);
	run(&mut session, r#"expect "echo pasted-$((6*7))""#);

	let pane = session.app().session.focus_id().expect("a focused pane");
	let mut center = |row: u16, col: u16| {
		let app = session.app();
		let grid = app.stage.grid(pane).expect("the pane's grid");
		let cell = grid
			.cell_rect(&mut app.ui, row, col, 1)
			.expect("a measured grid");
		(cell.x + cell.w / 2.0, cell.y + cell.h / 2.0)
	};
	let (from, to, prompt) = (center(0, 0), center(0, 19), center(1, 0));
	run(&mut session, &format!("down {} {}", from.0, from.1));
	run(&mut session, &format!("move {} {}", to.0, to.1));
	run(&mut session, &format!("up {} {}", to.0, to.1));
	let selected = session
		.app()
		.session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.expect("the pane's terminal")
		.screen()
		.selection_text();
	assert_eq!(selected.as_deref(), Some("echo pasted-$((6*7))"));

	// Off: the click pastes nothing. Back on the desktop's (on headless), it
	// pastes once; a paste from the first click would run the command twice
	// on one line.
	middle_paste(&mut session, MiddlePaste::Off);
	run(&mut session, &format!("click {} {} middle", prompt.0, prompt.1));
	middle_paste(&mut session, MiddlePaste::Desktop);
	run(&mut session, &format!("click {} {} middle", prompt.0, prompt.1));
	run(&mut session, "key Enter");
	run(&mut session, r#"expect "pasted-42""#);
	let shown = screen(&mut session, pane);
	assert_eq!(
		shown.matches("echo pasted-").count(),
		2,
		"the printed command and one pasted copy: {shown}"
	);
}
