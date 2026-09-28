//! Pseudoterminal tests. These start real programs and read what they print
//! back through the screen, so they need a Unix host and a `sh`.

use std::{
	path::{Path, PathBuf},
	thread,
	time::{Duration, Instant},
};

use super::*;
use crate::{Key, KeyAction, Mods, MouseAction, MouseEvent, Prompt};

/// Pumps `term` until `check` holds or `timeout` passes.
fn wait_until(
	term: &mut Terminal,
	timeout: Duration,
	mut check: impl FnMut(&mut Terminal) -> bool,
) -> bool {
	let deadline = Instant::now() + timeout;
	loop {
		term.pump();
		if check(term) {
			return true;
		}
		if Instant::now() >= deadline {
			return false;
		}
		thread::sleep(Duration::from_millis(20));
	}
}

/// The whole visible grid, rows joined by newlines.
fn screen_text(term: &Terminal) -> String {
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

/// Pumps `term` until the screen text contains `needle`.
fn wait_for_text(term: &mut Terminal, needle: &str, timeout: Duration) -> bool {
	wait_until(term, timeout, |term| screen_text(term).contains(needle))
}

/// An Escape press.
const fn escape() -> KeyEvent<'static> {
	KeyEvent {
		key:             Key::Escape,
		mods:            Mods::EMPTY,
		action:          KeyAction::Press,
		shifted_key:     None,
		base_layout_key: None,
		text:            "",
	}
}

/// A Control+letter press.
const fn ctrl(c: char) -> KeyEvent<'static> {
	KeyEvent { key: Key::Char(c), mods: Mods::CTRL, ..escape() }
}

/// A left-button press in cell (`col`, `row`).
const fn press(col: u16, row: u16) -> MouseEvent {
	MouseEvent {
		action: MouseAction::Press,
		button: Some(crate::MouseButton::Left),
		mods: Mods::EMPTY,
		col,
		row,
		x: 0,
		y: 0,
	}
}

/// A program that puts its terminal in raw mode and echoes, `cat -v` style,
/// everything the terminal writes to it; `setup` runs after `stty`. Prints
/// `GO` once the terminal is raw and `cat` is about to run, which is the point
/// from which input reaches it verbatim.
fn echo_back(setup: &str, cols: u16) -> Terminal {
	let script = format!("stty raw -echo; {setup} printf 'GO\\n'; exec cat -v");
	Terminal::spawn_command("/bin/sh", &["-c", &script], &std::env::temp_dir(), cols, 8, || {})
		.expect("spawn /bin/sh")
}

/// Waits until an [`echo_back`] program is ready to echo.
fn ready(term: &mut Terminal) {
	assert!(wait_for_text(term, "GO", Duration::from_secs(10)), "{}", screen_text(term));
}

#[test]
fn program_output_reaches_the_screen_and_exit_is_reported() {
	let dir = std::env::temp_dir();
	let mut term =
		Terminal::spawn_command("/bin/sh", &["-c", "printf 'hello\\n'"], &dir, 40, 5, || {}).unwrap();
	assert!(wait_for_text(&mut term, "hello", Duration::from_secs(10)));
	let deadline = Instant::now() + Duration::from_secs(10);
	while term.exit_status().is_none() && Instant::now() < deadline {
		thread::sleep(Duration::from_millis(20));
	}
	assert_eq!(term.exit_status(), Some(0));
}

#[test]
fn written_input_runs_in_the_shell() {
	let dir = std::env::temp_dir();
	let mut term = Terminal::spawn_command("/bin/sh", &[], &dir, 60, 10, || {}).unwrap();
	term.write(b"echo kraken-$((40 + 2))\n");
	assert!(wait_for_text(&mut term, "kraken-42", Duration::from_secs(10)));
	term.resize(30, 4);
	assert_eq!((term.screen().cols(), term.screen().rows()), (30, 4));
}

#[test]
fn child_gets_kitty_environment() {
	let dir = std::env::temp_dir();
	// The braces in the script are shell parameter expansion, not a format
	// argument.
	#[expect(
		clippy::literal_string_with_formatting_args,
		reason = "`${TERMINFO:+set}` is shell syntax, not a format argument"
	)]
	let script = "printf 'TERM=%s\\nCOLORTERM=%s\\nTERMINFO=%s\\nTERMINFO_X=%s\\nWINDOW=%s\\n' \
	            \"$TERM\" \"$COLORTERM\" \"$TERMINFO\" \"${TERMINFO:+set}\" \"$KITTY_WINDOW_ID\"";
	let mut term = Terminal::spawn_command("/bin/sh", &["-c", script], &dir, 200, 10, || {})
		.expect("spawn /bin/sh");
	assert!(wait_for_text(&mut term, "WINDOW=", Duration::from_secs(10)));
	let text = screen_text(&term);
	assert!(text.contains("TERM=xterm-kitty"), "{text}");
	assert!(!text.contains("xterm-256color"), "{text}");
	assert!(text.contains("COLORTERM=truecolor"), "{text}");
	let terminfo = terminfo_dir().expect("the terminfo entry is installed");
	assert!(text.contains(&format!("TERMINFO={}", terminfo.display())), "{text}");
	assert!(text.contains("TERMINFO_X=set"), "{text}");
	let window = text
		.lines()
		.find_map(|line| line.strip_prefix("WINDOW="))
		.expect("a WINDOW line");
	assert!(window.trim().parse::<u64>().is_ok_and(|id| id > 0), "{text}");
}

#[test]
fn terminfo_entry_resolves_with_infocmp() {
	let dir = terminfo_dir().expect("the terminfo entry is installed");
	assert!(dir.join("x").join("xterm-kitty").is_file());
	if std::process::Command::new("infocmp")
		.arg("-V")
		.output()
		.is_err()
	{
		return; // ncurses is not installed, nothing to check against
	}
	let out = std::process::Command::new("infocmp")
		.env("TERMINFO", dir)
		.arg("xterm-kitty")
		.output()
		.expect("run infocmp");
	assert!(
		out.status.success(),
		"infocmp could not read the entry: {}",
		String::from_utf8_lossy(&out.stderr)
	);
}

#[test]
fn key_encoding_follows_the_programs_flags() {
	let mut term = echo_back("printf '\\033[>1u';", 80);
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().key_flags() == 1));
	assert!(term.key(&escape()));
	assert!(wait_for_text(&mut term, "^[[27u", Duration::from_secs(10)), "{}", screen_text(&term));
}

#[test]
fn key_encoding_is_legacy_without_flags() {
	let mut term = echo_back("", 80);
	ready(&mut term);
	assert!(term.key(&escape()));
	assert!(wait_for_text(&mut term, "^[", Duration::from_secs(10)));
	let text = screen_text(&term);
	assert!(!text.contains("27u"), "the key protocol was used without its flags: {text}");
}

#[test]
fn mouse_reports_reach_the_program() {
	let mut term = echo_back("printf '\\033[?1000;1006h';", 80);
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().mouse_encoding()
		== crate::mouse::MouseEncoding::Sgr));
	assert!(term.mouse(&press(3, 2)));
	assert!(
		wait_for_text(&mut term, "^[[<0;4;3M", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
}

#[test]
fn mouse_is_not_consumed_when_the_program_does_not_track() {
	let mut term = echo_back("", 80);
	ready(&mut term);
	assert!(!term.mouse(&press(3, 2)));
}

#[test]
fn focus_reports_are_edge_triggered() {
	let mut term = echo_back("printf '\\033[?1004h';", 80);
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().focus_events()));
	assert!(term.focus(true));
	assert!(!term.focus(true), "focus-in was reported twice");
	assert!(term.focus(false));
	assert!(wait_for_text(&mut term, "^[[I^[[O", Duration::from_secs(10)), "{}", screen_text(&term));
}

#[test]
fn visibility_reports_follow_mode_2033() {
	let mut term = echo_back("printf '\\033[?2033h';", 80);
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term
		.screen()
		.visibility_reports()));
	term.set_visible(true);
	assert!(
		wait_for_text(&mut term, "^[[?999;1n", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
	term.set_visible(false);
	assert!(
		wait_for_text(&mut term, "^[[?999;2n", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
}

#[test]
fn paste_is_bracketed_when_the_program_asks() {
	let mut term = echo_back("printf '\\033[?2004h';", 80);
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().bracketed_paste()));
	term.paste("hi");
	assert!(
		wait_for_text(&mut term, "^[[200~hi^[[201~", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
}

#[test]
fn paste_announces_an_event_in_mode_5522() {
	let mut term = echo_back("printf '\\033[?5522h';", 80);
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().paste_events()));
	// Spaces and `!` never occur in the base64 of the event's random password.
	term.paste("hi there!");
	assert!(
		wait_for_text(&mut term, "5522;type=read:status=OK", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
	assert!(
		!screen_text(&term).contains("hi there!"),
		"the pasted text was sent instead of the event: {}",
		screen_text(&term)
	);
}

#[test]
fn synchronized_updates_hold_the_draw_and_time_out() {
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", "printf '\\033[?2026h'; printf 'hidden\\n'; sleep 30"],
		&std::env::temp_dir(),
		40,
		5,
		|| {},
	)
	.unwrap();
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().synchronized()));
	// Parsed but not drawn: the renderer is told there is nothing to show.
	assert!(screen_text(&term).contains("hidden"));
	assert!(!term.pump(), "a synchronized update must hold the draw");
	thread::sleep(SYNC_TIMEOUT + Duration::from_millis(100));
	assert!(term.pump(), "the synchronized update never timed out");
	assert!(!term.screen().synchronized());
}

#[test]
fn termios_signal_mode_signals_the_foreground_group() {
	let script = "printf '\\033[?19997h'; trap 'printf \"GOT-INT\\n\"' INT; printf 'READY\\n'; \
	              while true; do sleep 1; done";
	let mut term =
		Terminal::spawn_command("/bin/sh", &["-c", script], &std::env::temp_dir(), 40, 5, || {})
			.unwrap();
	assert!(wait_for_text(&mut term, "READY", Duration::from_secs(10)));
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().termios_signals()));
	assert!(term.key(&ctrl('c')));
	assert!(wait_for_text(&mut term, "GOT-INT", Duration::from_secs(10)), "{}", screen_text(&term));
	// The byte itself must not reach the program: the terminal produced the
	// signal instead of letting the line discipline see `^C`.
	assert!(!screen_text(&term).contains("^C"), "{}", screen_text(&term));
}

/// Whether zsh would read a startup file in `home`, which is what makes
/// [`crate::shell::inject`] apply to it.
fn zsh_has_startup_files(home: &Path) -> bool {
	[".zshrc", ".zshenv", ".zprofile", ".zlogin"]
		.iter()
		.any(|name| home.join(name).exists())
}

#[test]
fn zsh_shell_integration_is_sourced_when_spawned() {
	let zsh = Path::new("/bin/zsh");
	if !zsh.exists() {
		return;
	}
	let Some(home) = std::env::var_os("HOME")
		.map(PathBuf::from)
		.filter(|h| !h.as_os_str().is_empty())
	else {
		return;
	};
	if !zsh_has_startup_files(&home) {
		return; // zsh would not read the integration; injection is declined
	}
	let dir = std::env::temp_dir();
	let mut term = Terminal::spawn_with(
		SpawnOptions {
			program:           "/bin/zsh",
			args:              &["-l"],
			cwd:               &dir,
			cols:              80,
			rows:              24,
			config:            Config::default(),
			shell_integration: ShellIntegration::Enabled,
		},
		|| {},
	)
	.expect("spawn zsh");
	// The integration marks the prompt with `OSC 133;A` as it draws it, so a
	// `Start` mark on a row means it was installed, sourced and run.
	assert!(
		wait_until(&mut term, Duration::from_secs(20), |term| {
			(0..term.screen().rows()).any(|row| term.screen().prompt_mark(row) == Prompt::Start)
		}),
		"no shell-integration prompt mark arrived: {}",
		screen_text(&term)
	);
}

#[test]
fn shell_integration_can_be_declined() {
	let dir = std::env::temp_dir();
	let mut term = Terminal::spawn_with(
		SpawnOptions {
			program:           "/bin/sh",
			args:              &["-c", "printf 'KSI=%s\\n' \"${KITTY_SHELL_INTEGRATION-unset}\""],
			cwd:               &dir,
			cols:              80,
			rows:              5,
			config:            Config::default(),
			shell_integration: ShellIntegration::Disabled,
		},
		|| {},
	)
	.unwrap();
	assert!(
		wait_for_text(&mut term, "KSI=disabled", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
}
