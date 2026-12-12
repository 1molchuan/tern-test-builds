//! Screen tests.

use super::*;
use crate::cell::{Attrs, Underline};

/// A `cols`×`rows` screen fed `input`.
fn screen(cols: u16, rows: u16, input: &str) -> Screen {
	let mut screen = Screen::new(cols, rows);
	screen.feed(input.as_bytes());
	screen
}

/// Visible row `row` as text (trailing default blanks dropped).
fn text(screen: &Screen, row: u16) -> String {
	screen.runs(row).into_iter().map(|run| run.text).collect()
}

/// Every visible row as text.
fn rows(screen: &Screen) -> Vec<String> {
	(0..screen.rows()).map(|row| text(screen, row)).collect()
}

#[test]
fn text_wraps_at_the_last_column() {
	let s = screen(5, 4, "hello world");
	assert_eq!(rows(&s), ["hello", " worl", "d", ""]);
	assert_eq!(s.cursor(), Some((2, 1)));
}

/// A grid scrolled through twice, with older rows available for viewport
/// growth.
fn numbered() -> Screen {
	let config = Config { scrollback_fill_enlarged_window: true, ..Config::default() };
	let mut s = Screen::with_config(4, 3, config);
	s.feed(b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8");
	s
}

#[test]
fn the_version_follows_what_rows_read_not_the_scroll() {
	let mut s = numbered();
	assert_ne!(s.version(), numbered().version(), "no two screens share one");
	let fed = s.version();
	s.scroll_display(2);
	assert_eq!(s.version(), fed, "scrolling moves rows over the same lines");
	s.select((0, 0), (1, 1));
	let selected = s.version();
	assert_ne!(selected, fed);
	s.select((0, 0), (1, 1));
	assert_eq!(s.version(), selected, "the same selection again");
	s.clear_selection();
	let cleared = s.version();
	assert_ne!(cleared, selected);
	s.resize(5, 3);
	let resized = s.version();
	assert_ne!(resized, cleared);
	s.feed(b"9");
	assert_ne!(s.version(), resized);
}

#[test]
fn scrolling_preserves_order_across_buffers_snapshots_and_resize() {
	let mut s = numbered();
	let all = "0\n1\n2\n3\n4\n5\n6\n7\n8\n";
	assert_eq!(rows(&s), ["6", "7", "8"]);
	assert_eq!(s.history_len(), 6);
	assert_eq!(
		s.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
		all
	);
	let cursor = s.cursor();
	s.scroll_display(6);
	s.select((0, 0), (2, 0));
	assert_eq!(s.selection_text().as_deref(), Some("0\n1\n2"));
	s.scroll_display(-6);
	s.select((0, 0), (2, 0));
	assert_eq!(s.selection_text().as_deref(), Some("6\n7\n8"));
	s.feed(b"\x1b[?1049h0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[?1049l");
	assert_eq!(rows(&s), ["6", "7", "8"]);
	assert_eq!(s.cursor(), cursor);
	assert_eq!(s.history_len(), 6);
	assert_eq!(
		s.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
		all
	);

	let mut copy = Screen::restore(&s.save(), s.config.clone()).expect("screen");
	copy.restore_history(&s.save_history()).expect("history");
	assert_eq!(
		copy.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
		all
	);
	copy.resize(2, 3);
	copy.resize(6, 5);
	assert_eq!(rows(&copy), ["4", "5", "6", "7", "8"]);
	assert_eq!(copy.history_len(), 4);
	assert_eq!(
		copy.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
		all
	);

	copy.feed(b"\r\nabcdefghij");
	let wrapped =
		copy.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false });
	assert_eq!(wrapped, format!("{all}abcdefghij\n"));
	copy.resize(3, 5);
	copy.resize(8, 5);
	assert_eq!(
		copy.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
		wrapped
	);
	copy.select_line(copy.cursor().expect("cursor").0);
	assert_eq!(copy.selection_text().as_deref(), Some("abcdefghij"));
}

#[test]
fn region_edits_after_scrolling_leave_outside_rows_and_history_unchanged() {
	let mut s = numbered();
	s.feed(b"\x1b[2;3r\x1b[2;1H\x1b[L");
	assert_eq!(rows(&s), ["6", "", "7"]);
	s.feed(b"\x1b[M");
	assert_eq!(rows(&s), ["6", "7", ""]);
	s.feed(b"\x1b[3;1H9\x1b[S");
	assert_eq!(rows(&s), ["6", "9", ""]);
	s.feed(b"\x1b[T");
	assert_eq!(rows(&s), ["6", "", "9"]);
	assert_eq!(s.history_len(), 6);
	assert_eq!(
		s.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
		"0\n1\n2\n3\n4\n5\n6\n\n9\n"
	);
}

#[test]
fn scrollback_text_joins_wrapped_rows_across_history() {
	let mut s = screen(5, 2, "one  \r\nwrapped!\r\nlast");
	// `one` scrolled into history; `wrapped!` spans two rows.
	assert_eq!(s.scrollback_text(), "one\nwrapped!\nlast\n");
	s.feed(b"\x1b[?1049h\x1b[Halt");
	assert_eq!(s.scrollback_text(), "alt\n");
	assert_eq!(Screen::new(5, 2).scrollback_text(), "");
}

#[test]
fn filling_a_row_then_newline_adds_no_blank_row() {
	let s = screen(5, 3, "abcde\r\nx");
	assert_eq!(rows(&s), ["abcde", "x", ""]);
}

#[test]
fn carriage_return_and_linefeed_are_independent() {
	let s = screen(10, 3, "abc\rX\nde");
	assert_eq!(rows(&s), ["Xbc", " de", ""]);
}

#[test]
fn cursor_movement_is_clamped() {
	let mut s = screen(10, 5, "\x1b[3;4HX");
	assert_eq!(text(&s, 2), "   X");
	s.feed(b"\x1b[99;99H");
	assert_eq!(s.cursor(), Some((4, 9)));
	s.feed(b"\x1b[2A\x1b[3D");
	assert_eq!(s.cursor(), Some((2, 6)));
	s.feed(b"\x1b[10B\x1b[C\x1b[G");
	assert_eq!(s.cursor(), Some((4, 0)));
	s.feed(b"\x1b[2;5f\x1b[d");
	assert_eq!(s.cursor(), Some((0, 4)));
	s.feed(b"\x08\x08\t");
	assert_eq!(s.cursor(), Some((0, 8)));
}

#[test]
fn erase_line_and_display() {
	let fill = "aaaa\r\nbbbb\r\ncccc\r\ndddd";
	let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[K"));
	assert_eq!(rows(&s), ["aaaa", "bb", "cccc", "dddd"]);
	let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[1K"));
	assert_eq!(rows(&s), ["aaaa", "   b", "cccc", "dddd"]);
	let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[J"));
	assert_eq!(rows(&s), ["aaaa", "bb", "", ""]);
	let s = screen(4, 4, &format!("{fill}\x1b[3;2H\x1b[1J"));
	assert_eq!(rows(&s), ["", "", "  cc", "dddd"]);
	let s = screen(4, 4, &format!("{fill}\x1b[2J"));
	assert_eq!(rows(&s), ["", "", "", ""]);
	let s = screen(4, 4, &format!("{fill}\x1b[1;2H\x1b[2X"));
	assert_eq!(text(&s, 0), "a  a");
}

#[test]
fn whole_line_el_preserves_the_prompt_and_tabs_over_erased_text() {
	let mut s = screen(12, 2, "\x1b]133;A\x07\x1b[32m1234567890123");
	assert!(s.grid[0].wrapped);
	s.select((0, 1), (0, 2));
	s.feed(b"\x1b[H\x1b[m\x1b[2K\tX");
	let row = &s.grid[0];
	assert_eq!(row.prompt, Prompt::Start);
	assert!(!row.wrapped);
	assert!(s.selection_text().is_none());
	let space = Cell::text(' ', Style::DEFAULT, 0);
	assert_eq!(&row.cells()[..8], &[space; 8]);
	assert_eq!(row.cell(8).ch(), 'X');
	assert_eq!(&row.cells()[9..], &[Cell::BLANK; 3]);
}

const READY: &[u8] =
	b"\x1b_tbr;r;{\"v\":2,\"shell\":\"zsh\",\"cwd\":\"/tmp/work\",\"status\":0}\x1b\\";

/// What a shell's native prompt prints (it prints the header's row itself):
/// the row cleared (before the mark: clearing a whole row takes its frame
/// off), the header's mark on the row the prompt starts, its own break into
/// the input row, blanks where Tern paints its frame, and the end of the
/// prompt.
const PROMPT: &[u8] = b"\x1b[K\x1b]133;A;tern_header=1\x07\r\n\x1b[K   \x1b]133;B\x07";

/// A ready report with `extra` JSON fields.
fn report(extra: &str) -> Vec<u8> {
	format!(
		"\x1b_tbr;r;{{\"v\":2,\"shell\":\"zsh\",\"cwd\":\"/tmp/work\",\"status\":0{extra}}}\x1b\\"
	)
	.into_bytes()
}

/// The editor accepting `line`.
fn accept(line: &str) -> Vec<u8> {
	format!("\x1b_tbr;x;{}\x1b\\", serde_json::json!({ "line": line })).into_bytes()
}

fn is_header(s: &Screen, row: usize) -> bool {
	matches!(s.grid[row].prompt_frame(), PromptFrame::Header(_))
}

fn header_rows(s: &Screen) -> Vec<usize> {
	(0..usize::from(s.rows()))
		.filter(|&row| is_header(s, row))
		.collect()
}

fn native_bar() -> crate::PromptBar {
	crate::PromptBar {
		left:  vec![crate::PromptPart {
			text: " local ".into(),
			pen:  Pen { bg: Color::Indexed(4), ..Pen::default() },
		}],
		right: vec![crate::PromptPart {
			text: " ok ".into(),
			pen:  Pen { bg: Color::Indexed(2), ..Pen::default() },
		}],
	}
}

#[test]
fn bridge_startup_never_signals_ready_or_replaces_profile_output() {
	let mut s = screen(40, 8, "");
	s.begin_shell_startup("zsh");
	assert_eq!(s.bridge_starting(), Some(crate::ShellDialect::Zsh));
	s.feed(b"\x1b_tbr;s;zsh\x1b\\");
	let mut s = Screen::restore(&s.save_live(), Config::default()).unwrap();
	assert_eq!(s.bridge_starting(), Some(crate::ShellDialect::Zsh));
	assert!(!s.bridge_ready() && !s.shell_prompt_ready());
	assert_eq!(s.input_start(), None);
	assert!(s.runs(0).is_empty());
	s.feed(b"%        \r \r");
	assert!(s.bridge_starting().is_some());
	s.feed(READY);
	s.feed(PROMPT);
	assert_eq!(s.input_start(), Some((1, 3)));
	assert!(s.bridge_starting().is_none());
	assert!(s.shell_prompt_ready());

	let mut s = screen(40, 8, "\x1b_tbr;s;bash\x1b\\");
	assert_eq!(s.bridge_starting(), Some(crate::ShellDialect::Bash));
	s.feed(b"Startup question: ");
	assert_eq!(s.bridge_starting(), None);
	s.feed(READY);
	// The shell ends the row its startup files left before its prompt.
	s.feed(b"\r\n");
	s.feed(PROMPT);
	assert_eq!(text(&s, 0), "Startup question: ");
	assert_eq!(s.input_start(), Some((2, 3)));
}

#[test]
fn native_frame_marks_the_header_above_the_editor_and_keeps_the_typed_line() {
	let mut s = screen(40, 8, "tail\r\n");
	s.feed(READY);
	// The report only announces the prompt: nothing is marked before it.
	assert!(s.bridge_active() && !s.bridge_ready() && s.bridge_pending());
	assert!(header_rows(&s).is_empty());
	s.feed(PROMPT);
	assert_eq!(text(&s, 0), "tail");
	assert_eq!(header_rows(&s), [1]);
	assert_eq!(s.prompt_mark(1), Prompt::Start);
	assert!(text(&s, 1).contains("work"));
	assert!(s.bridge_ready() && !s.bridge_pending());
	assert!(matches!(s.grid[2].prompt_frame(), PromptFrame::Input));
	assert_eq!(s.input_start(), Some((2, 3)));
	assert!(s.shell_prompt_ready());
	// The editor redraws its prompt on a resize, as any shell's does.
	assert!(s.redraws_prompt());
	assert_eq!(s.runs(2)[0].pen.fg, Color::Indexed(8));

	let stamp = s.row_stamp(1);
	s.set_prompt_bar(native_bar());
	assert_ne!(stamp, s.row_stamp(1));
	let header = s.runs(1);
	assert_eq!(header, native_bar().runs(40));

	// The editor highlights the line and draws what it accepted its own way,
	// over two rows; the submitted command is the typed one.
	s.feed(b"\x1b[31mecho\x1b[0m one\r\x1b[K   ");
	s.feed(b"API=1 command tern acp --typed=claude a long tail");
	s.feed(b"\r\n");
	drop(s.take_events());
	s.feed(b"\x1b]133;C;cmdline_url=echo%20one%0Aecho%20%1B%5B2J\x07");
	assert!(s.command_running());
	assert!(!s.bridge_ready() && !s.bridge_pending());
	assert_eq!(s.input_start(), None);
	assert!(matches!(s.take_events().as_slice(),
		[Event::CommandStarted { cmdline }] if cmdline == "echo one\necho \u{1b}[2J"));
	assert_eq!(s.runs(1), header);
	assert_eq!(text(&s, 2), "╰─ echo one─╯");
	s.select((2, 0), (2, 39));
	assert_eq!(s.selection_text().as_deref(), Some("╰─ echo one"));
	s.clear_selection();
	assert_eq!(text(&s, 3), "echo �[2J");
	assert_eq!(s.command_row(), Some(4));
	assert_eq!(s.prompt_mark(4), Prompt::Output);
	assert_eq!(s.cursor(), Some((4, 0)));
	assert!(rows(&s)[4..].iter().all(String::is_empty), "{:?}", rows(&s));

	// Hooks after the command may read keys: only the report holds them.
	s.feed(b"partial\x1b]133;D;7\x07");
	assert!(!s.bridge_pending());
	s.feed(READY);
	assert!(s.bridge_pending());
	s.feed(b"\r\n");
	s.feed(PROMPT);
	assert_eq!(text(&s, 4), "partial");
	assert_eq!(s.prompt_mark(4), Prompt::Output);
	assert_eq!(s.row_command_mark(1).unwrap().status, Some(7));
	// The last frame compacts: its header becomes the separator, its input
	// row a chevron.
	assert!(s.runs(1).is_empty());
	assert_eq!(text(&s, 2), "❯  echo one");
	assert_eq!(header_rows(&s), [5]);
	// The directory stands in until the host renders the new segments.
	assert!(text(&s, 5).contains("work"));
	assert_eq!(s.input_start(), Some((6, 3)));
	assert!(s.bridge_ready());
}

#[test]
fn set_prompt_bar_reaches_a_reported_prompt_before_its_mark() {
	let mut s = Screen::new(32, 4);
	s.feed(READY);
	s.set_prompt_bar(native_bar());
	assert_eq!(s.prompt_bar(), Some(&native_bar()));
	assert!(header_rows(&s).is_empty());
	s.feed(PROMPT);
	assert_eq!(s.runs(0), native_bar().runs(32));
	let mut bar = native_bar();
	bar.left[0].text = " moved ".into();
	s.set_prompt_bar(bar.clone());
	assert_eq!(s.runs(0), bar.runs(32));
	assert_eq!(s.input_start(), Some((1, 3)));
}

#[test]
fn native_snapshot_keeps_the_frame_editing_state_and_definitions() {
	let mut s = screen(32, 5, "old\r\n");
	s.feed(&report(r#","aliases":{"c":"claude"},"wrappers":{"w":"codex \"$@\""}"#));
	s.feed(PROMPT);
	s.set_prompt_bar(native_bar());
	let opts = crate::command::ResolveOptions {
		acp_exe: Some("/opt/tern".to_owned()),
		..crate::command::ResolveOptions::default()
	};
	s.set_command_options(opts.clone());
	let surfaces = crate::SurfaceEnv { enabled: true, ..crate::SurfaceEnv::default() };
	s.set_surface_env(surfaces);
	let saved = s.save_live();
	s.feed(&accept("c hi"));
	let answer = s.take_replies();
	assert!(String::from_utf8_lossy(&answer).contains("--typed=claude"), "{answer:?}");

	let mut copy = Screen::restore(&saved, Config::default()).unwrap();
	assert!(copy.bridge_active() && copy.bridge_ready());
	assert_eq!(copy.prompt_bar(), Some(&native_bar()));
	assert_eq!(header_rows(&copy), [1]);
	assert_eq!(copy.input_start(), Some((2, 3)));
	copy.set_command_options(opts.clone());
	copy.set_surface_env(surfaces);
	copy.feed(&accept("w fix"));
	assert!(String::from_utf8_lossy(&copy.take_replies()).contains("--typed=codex"));
	// Saved after an answer, before the command starts, a copy answers on.
	let mut copy = Screen::restore(&s.save_live(), Config::default()).unwrap();
	copy.set_command_options(opts);
	copy.set_surface_env(surfaces);
	copy.feed(&accept("c hi"));
	assert_eq!(copy.take_replies(), answer);

	copy.feed(b"\r\n\x1b]133;C;cmdline_url=c%20hi\x07");
	assert_eq!(text(&copy, 2), "╰─ c hi─╯");
	assert_eq!(copy.cursor(), Some((3, 0)));
	copy.feed(b"\x1b]133;D;0\x07");
	copy.feed(READY);
	copy.feed(PROMPT);
	assert_eq!(text(&copy, 2), "❯  c hi");
	assert_eq!(header_rows(&copy), [3]);
}

#[test]
fn accepted_lines_are_answered_from_the_reports_and_command_options() {
	use crate::{
		bridge::{encode_keep, encode_run},
		command::{ResolveOptions, ShellDefs, resolve},
	};
	// Each line is accepted at a prompt of its own (a redraw, or the
	// report waiting).
	let run = |s: &mut Screen, line: &str| {
		s.feed(b"\r");
		s.feed(PROMPT);
		drop(s.take_events());
		s.feed(&accept(line));
		assert!(matches!(s.take_events().as_slice(), [Event::BridgeAccept(l)] if l == line));
		s.take_replies()
	};
	let mut s = Screen::new(40, 6);
	s.feed(READY);
	s.feed(PROMPT);
	drop(s.take_events());

	// Without options a line runs as typed; a question keeps the editor.
	assert_eq!(run(&mut s, "echo hi"), encode_run("echo hi", "echo hi", false));
	assert_eq!(run(&mut s, "? why"), encode_keep(""));
	assert_eq!(run(&mut s, "claude hi"), encode_run("claude hi", "claude hi", false));

	// The host's options rewrite agent CLIs, aliased ones too, while native
	// surfaces are on.
	let acp = ResolveOptions { acp_exe: Some("/opt/tern".to_owned()), ..ResolveOptions::default() };
	s.set_command_options(acp.clone());
	assert_eq!(run(&mut s, "claude hi"), encode_run("claude hi", "claude hi", false));
	let surfaces = crate::SurfaceEnv { enabled: true, ..crate::SurfaceEnv::default() };
	s.set_surface_env(surfaces);
	let rewritten = resolve(crate::ShellDialect::Zsh, "claude hi", &ShellDefs::default(), &acp);
	assert!(rewritten.exec_line.contains("acp --typed=claude"), "{rewritten:?}");
	assert_eq!(
		run(&mut s, "claude hi"),
		encode_run("claude hi", &rewritten.exec_line, rewritten.no_aliases)
	);
	assert_eq!(run(&mut s, "c hi"), encode_run("c hi", "c hi", false));
	s.feed(&report(r#","aliases":{"c":"claude"}"#));
	drop(s.take_events());
	let aliased = run(&mut s, "c hi");
	assert!(String::from_utf8_lossy(&aliased).contains("--typed=claude"), "{aliased:?}");
	// A report without a table keeps it; an empty one clears it.
	s.feed(READY);
	drop(s.take_events());
	assert_eq!(run(&mut s, "c hi"), aliased);
	s.feed(&report(r#","aliases":{}"#));
	drop(s.take_events());
	assert_eq!(run(&mut s, "c hi"), encode_run("c hi", "c hi", false));

	// Lenses follow the surfaces; an external diff driver in the shell's
	// environment keeps git's pager.
	let lenses = ResolveOptions { lenses: true, ..acp };
	s.set_surface_env(crate::SurfaceEnv { lenses: true, ..surfaces });
	let plain = resolve(crate::ShellDialect::Zsh, "git diff", &ShellDefs::default(), &lenses);
	let external =
		resolve(crate::ShellDialect::Zsh, "git diff", &ShellDefs::default(), &ResolveOptions {
			git_external_diff: true,
			..lenses
		});
	assert_ne!(plain.exec_line, external.exec_line);
	assert_eq!(run(&mut s, "git diff"), encode_run("git diff", &plain.exec_line, plain.no_aliases));
	s.feed(&report(r#","env":{"GIT_EXTERNAL_DIFF":"difft"}"#));
	drop(s.take_events());
	assert_eq!(
		run(&mut s, "git diff"),
		encode_run("git diff", &external.exec_line, external.no_aliases)
	);
}

#[test]
fn native_history_reflows_the_command_but_not_its_header() {
	let mut s = screen(24, 2, "");
	s.feed(READY);
	s.feed(PROMPT);
	s.set_prompt_bar(native_bar());
	s.feed(b"\r\n\x1b]133;C;cmdline_url=echo%2012345678\x07done\x1b]133;D;0\x07");
	let mut copy = Screen::restore(&s.save(), Config::default()).unwrap();
	copy.restore_history(&s.save_history()).unwrap();
	copy.resize(12, 2);
	copy.scroll_display(2);
	assert_eq!(copy.runs(0), native_bar().runs(12));
	assert_eq!(copy.row_command_mark(0).unwrap().status, Some(0));
	assert_eq!(text(&copy, 1), "╰─ echo 1234");
	copy.scroll_display(-2);
	assert_eq!(rows(&copy), ["5678", "done"]);
	copy.feed(READY);
	copy.feed(PROMPT);
	copy.scroll_display(i32::MAX);
	assert!(copy.runs(0).is_empty());
	assert_eq!(text(&copy, 1), "❯  echo 1234");
}

#[test]
fn raw_shell_owns_both_prompt_and_echo_even_after_leaving_the_bridge() {
	for was_bridged in [false, true] {
		let mut s = Screen::new(24, 3);
		if was_bridged {
			s.feed(READY);
			s.feed(PROMPT);
			s.feed(b"\x1b_tbr;q\x1b\\\r\x1b[K");
		}
		s.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
		// The header's row stays, as the shell printed it.
		let top = u16::from(was_bridged);
		assert_eq!(s.input_start(), Some((top, 2)));
		assert!(!s.bridge_ready());
		s.feed(b"ls\r\n\x1b]133;C;cmdline_url=ls\x07file");
		assert_eq!(rows(&s)[usize::from(top)..][..2], ["$ ls", "file"]);
	}
}

#[test]
fn osc133_command_marks_record_status_and_duration_across_grid_and_scrollback() {
	let mut s = Screen::with_config(20, 3, Config { scrollback_lines: 50, ..Config::default() });
	// First command: fails with exit status 42, scrolls into history.
	s.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07");
	assert_eq!(s.row_command_mark(0), Some(CommandMark { status: None, duration_ms: None }));
	assert_eq!(s.command_marks().collect::<Vec<_>>(), vec![(0, CommandMark {
		status:      None,
		duration_ms: None,
	})]);
	s.feed(b"err1\r\nerr2\r\nerr3\r\nerr4\r\n\x1b]133;D;42\x07");
	// Prompt row scrolled into history; command_marks still holds its status +
	// duration.
	let marks: Vec<_> = s.command_marks().collect();
	assert_eq!(marks.len(), 1);
	assert!(marks[0].0 < 0, "scrolled into history: {marks:?}");
	assert_eq!(marks[0].1.status, Some(42));
	assert!(marks[0].1.duration_ms.is_some());
	// Second command on the active grid: succeeds with 0.
	s.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07ok\r\n\x1b]133;C\x07\x1b]133;D;0\x07");
	let marks: Vec<_> = s.command_marks().collect();
	assert_eq!(marks.len(), 2);
	assert_eq!(marks[0].1.status, Some(42));
	assert_eq!(marks[1].1.status, Some(0));
	assert!(marks[1].0 >= 0, "second command on grid: {marks:?}");
}

#[test]
fn erasing_the_last_written_cell_keeps_the_gap_before_a_later_write_blank() {
	let s = screen(6, 1, "ABCDEF\r\x1b[2KX\r\x1b[X\x1b[4GY");
	assert_eq!(&s.grid[0].cells()[..3], &[Cell::BLANK; 3]);
	assert_eq!(s.grid[0].cell(3).ch(), 'Y');
}

#[test]
fn erase_uses_the_current_background() {
	let s = screen(4, 2, "\x1b[44m\x1b[2K");
	let runs = s.runs(0);
	assert_eq!(runs.len(), 1);
	assert_eq!((runs[0].pen.bg, runs[0].cols), (Color::Indexed(4), 4));
}

#[test]
fn sgr_colors_and_attributes_form_runs() {
	let s = screen(
		40,
		2,
		"\x1b[31mred\x1b[0m-\x1b[38;5;200mx\x1b[38;2;1;2;3;48;5;17my\x1b[1;7;94mz\x1b[38:2::10:20:\
		 30mw",
	);
	let runs = s.runs(0);
	let summary: Vec<_> = runs
		.iter()
		.map(|r| (r.text.as_str(), r.pen.fg, r.pen.bg, r.pen.attrs))
		.collect();
	let bold_inverse = {
		let mut a = Attrs::BOLD;
		a.insert(Attrs::INVERSE);
		a
	};
	assert_eq!(summary, [
		("red", Color::Indexed(1), Color::Default, Attrs::EMPTY),
		("-", Color::Default, Color::Default, Attrs::EMPTY),
		("x", Color::Indexed(200), Color::Default, Attrs::EMPTY),
		("y", Color::Rgb(Rgb8::new(1, 2, 3)), Color::Indexed(17), Attrs::EMPTY),
		("z", Color::Indexed(12), Color::Indexed(17), bold_inverse),
		("w", Color::Rgb(Rgb8::new(10, 20, 30)), Color::Indexed(17), bold_inverse),
	]);
	assert_eq!((runs[2].col, runs[2].cols), (4, 1));
	let s = screen(10, 1, "\x1b[1;3;4;9mA\x1b[22;23;24;29;39mB");
	let runs = s.runs(0);
	assert!(runs[0].pen.attrs.contains(Attrs::BOLD) && runs[0].pen.attrs.contains(Attrs::STRIKE));
	assert_eq!(runs[0].pen.underline, Underline::Straight);
	assert!(runs[1].pen.attrs.is_empty());
	assert_eq!(runs[1].pen.underline, Underline::None);
	let s = screen(10, 1, "\x1b[4:3;58:2::1:2:3mA\x1b[4:0;59mB");
	let runs = s.runs(0);
	assert_eq!(
		(runs[0].pen.underline, runs[0].pen.underline_color),
		(Underline::Curly, Color::Rgb(Rgb8::new(1, 2, 3)))
	);
	assert_eq!(
		(runs[1].pen.underline, runs[1].pen.underline_color),
		(Underline::None, Color::Default)
	);
}

#[test]
fn scroll_region_scrolls_only_its_rows() {
	let mut s = screen(4, 5, "r0\r\nr1\r\nr2\r\nr3\r\nr4");
	s.feed(b"\x1b[2;4r\x1b[4;1H\nnew");
	assert_eq!(rows(&s), ["r0", "r2", "r3", "new", "r4"]);
	assert_eq!(s.history_len(), 0);
	s.feed(b"\x1b[2;1H\x1bMtop");
	assert_eq!(rows(&s), ["r0", "top", "r2", "r3", "r4"]);
	s.feed(b"\x1b[3;1H\x1b[L");
	assert_eq!(rows(&s), ["r0", "top", "", "r2", "r4"]);
	s.feed(b"\x1b[M\x1b[M");
	assert_eq!(rows(&s), ["r0", "top", "", "", "r4"]);
}

#[test]
fn alternate_screen_restores_the_main_screen() {
	let mut s = screen(10, 3, "main\r\n$ ");
	s.feed(b"\x1b[?1049h");
	assert!(s.alt_screen());
	assert_eq!(rows(&s), ["", "", ""]);
	s.feed(b"\x1b[Halt\r\n\n\n\n");
	assert_eq!(s.history_len(), 0);
	s.feed(b"\x1b[?1049l");
	assert!(!s.alt_screen());
	assert_eq!(rows(&s), ["main", "$ ", ""], "printed spaces are text, unlike erased cells");
	assert_eq!(s.cursor(), Some((1, 2)));
}

#[test]
fn only_renumbering_the_scrollback_moves_its_generation() {
	let mut s = Screen::with_config(20, 4, Config { scrollback_lines: 100, ..Config::default() });
	let feed = |s: &mut Screen, lines: std::ops::Range<u32>| {
		for i in lines {
			s.feed(format!("line {i}\r\n").as_bytes());
		}
	};
	feed(&mut s, 0..50);
	let (generation, end) = (s.history_generation(), s.lines_pushed());
	// Lines scrolling in, and the limit dropping the oldest, keep the
	// numbers of the lines kept.
	feed(&mut s, 50..300);
	assert!(s.lines_pushed() > s.history_len() as u64 + 100, "the limit trimmed");
	assert_eq!(s.history_generation(), generation);
	assert!(s.history_numbered_below(generation, end));
	// A rewrap renumbers them all.
	s.resize(10, 4);
	assert_ne!(s.history_generation(), generation);
	assert!(!s.history_numbered_below(generation, 1));
	assert!(s.history_numbered_below(s.history_generation(), s.lines_pushed()));
	// A fold renumbers the lines past it only, and stays known once
	// merged with older renumberings.
	let generation = s.history_generation();
	s.renumber(40);
	assert!(s.history_numbered_below(generation, 40));
	assert!(!s.history_numbered_below(generation, 41));
	for _ in 0..RENUMBERINGS * 2 {
		s.renumber(1000);
	}
	assert!(!s.history_numbered_below(generation, 41));
	assert!(s.history_numbered_below(s.history_generation() - 1, 1000));
	// A mirror can't come from a generation the screen has not reached.
	assert!(!s.history_numbered_below(s.history_generation() + 1, 0));
}

#[test]
fn scrollback_accumulates_and_the_viewport_shows_it() {
	let lines: Vec<String> = (0..10).map(|i| format!("l{i}")).collect();
	let mut s = screen(5, 3, &lines.join("\r\n"));
	assert_eq!(s.history_len(), 7);
	assert_eq!(rows(&s), ["l7", "l8", "l9"]);
	s.scroll_display(2);
	assert_eq!(s.display_offset(), 2);
	assert_eq!(rows(&s), ["l5", "l6", "l7"]);
	assert_eq!(s.cursor(), None);
	s.feed(b"\r\nl10");
	assert_eq!(rows(&s), ["l5", "l6", "l7"], "a scrolled-back view stays on its text");
	s.scroll_display(100);
	assert_eq!(s.display_offset(), 8);
	assert_eq!(text(&s, 0), "l0");
	s.scroll_display(-100);
	assert_eq!(rows(&s), ["l8", "l9", "l10"]);
	assert_eq!(s.cursor(), Some((2, 3)));
}

#[test]
fn scrollback_is_capped_by_the_config() {
	let config = Config { scrollback_lines: 50, ..Config::default() };
	let mut s = Screen::with_config(8, 2, config);
	for i in 0..100 {
		s.feed(format!("{i}\r\n").as_bytes());
	}
	assert_eq!(s.history_len(), 50);
	s.scroll_display(i32::MAX);
	assert_eq!(text(&s, 0), "49");
}

#[test]
fn rewrapping_narrower_keeps_the_scrollback_within_its_cap() {
	let config = Config { scrollback_lines: 50, ..Config::default() };
	let mut s = Screen::with_config(8, 2, config);
	for i in 0..100 {
		s.feed(format!("line {i}\r\n").as_bytes());
	}
	assert_eq!(s.history_len(), 50);
	// Every line takes two rows four columns wide: the newest rows stay.
	s.resize(4, 2);
	assert_eq!(s.history_len(), 50);
	assert_eq!(rows(&s), [" 99", ""]);
	s.scroll_display(i32::MAX);
	assert_eq!(rows(&s), [" 74", "line"]);
}

#[test]
fn changing_the_scrollback_cap_applies_to_the_kept_lines() {
	let config = Config { scrollback_lines: 1000, ..Config::default() };
	let mut s = Screen::with_config(8, 2, config);
	for i in 0..900 {
		s.feed(format!("{i}\r\n").as_bytes());
	}
	assert_eq!(s.history_len(), 899);
	s.scroll_display(800);
	s.set_scrollback_lines(300);
	assert_eq!(s.history_len(), 300, "the oldest lines go at once");
	assert_eq!(s.display_offset(), 300, "the viewport stays within what is kept");
	assert_eq!(text(&s, 0), "599");
	s.set_scrollback_lines(1000);
	for i in 900..1100 {
		s.feed(format!("{i}\r\n").as_bytes());
	}
	assert_eq!(s.history_len(), 500, "a higher cap lets it grow again");
}

#[test]
fn scrollback_keeps_at_least_the_screen_height() {
	// kitty sizes its history buffer as MAX(scrollback_lines, lines).
	let config = Config { scrollback_lines: 0, ..Config::default() };
	let mut s = Screen::with_config(4, 3, config);
	for i in 0..10 {
		s.feed(format!("{i}\r\n").as_bytes());
	}
	assert_eq!(s.history_len(), 3);
}

#[test]
fn selection_joins_wrapped_rows() {
	let mut s = screen(5, 5, "hello world\r\nnext ");
	s.select((3, 3), (0, 0));
	assert_eq!(s.selection_text().as_deref(), Some("hello world\nnext"));
	s.select((0, 3), (1, 2));
	assert_eq!(s.selection_text().as_deref(), Some("lo wo"));
	let runs = s.runs(0);
	assert_eq!(
		runs
			.iter()
			.map(|r| (r.text.as_str(), r.selected))
			.collect::<Vec<_>>(),
		[("hel", false), ("lo", true)]
	);
	s.select_word((1, 2));
	assert_eq!(s.selection_text().as_deref(), Some("world"));
	s.select_word((0, 1));
	assert_eq!(s.selection_text().as_deref(), Some("hello"));
	s.select_line(2);
	assert_eq!(s.selection_text().as_deref(), Some("hello world"));
	s.clear_selection();
	assert_eq!(s.selection_text(), None);
}

#[test]
fn selection_follows_text_into_history() {
	let mut s = screen(10, 2, "keep\r\n");
	s.select((0, 0), (0, 3));
	s.feed(b"a\r\nb\r\nc");
	assert_eq!(s.selection_text().as_deref(), Some("keep"));
}

#[test]
fn word_selection_stops_at_delimiters() {
	let mut s = screen(30, 1, "cat (src/main.rs) ok");
	s.select_word((0, 8));
	assert_eq!(s.selection_text().as_deref(), Some("src/main.rs"));
	s.select_word((0, 4));
	assert_eq!(s.selection_text().as_deref(), Some("("));
}

#[test]
fn wide_characters_take_two_cells() {
	let s = screen(6, 2, "中a");
	let runs = s.runs(0);
	assert_eq!((runs[0].text.as_str(), runs[0].cols), ("中", 2));
	assert_eq!((runs[1].text.as_str(), runs[1].col, runs[1].cols), ("a", 2, 1));
	assert_eq!(s.cursor(), Some((0, 3)));
	let s = screen(3, 2, "ab中");
	assert_eq!(rows(&s), ["ab", "中"]);
	let s = screen(4, 1, "中\rX");
	assert_eq!(s.runs(0)[0].text, "X");
	let s = screen(4, 1, "中文\x1b[1;2HY");
	assert_eq!(text(&s, 0), " Y文");
	let mut s = screen(6, 1, "a中b");
	s.select((0, 2), (0, 2));
	assert_eq!(s.selection_text().as_deref(), Some("中"));
}

#[test]
fn combining_marks_join_their_base() {
	let s = screen(5, 1, "e\u{301}x");
	assert_eq!(text(&s, 0), "e\u{301}x");
	assert_eq!(s.cursor(), Some((0, 2)));
}

#[test]
fn runs_keep_one_width_and_mark_cluster_cells() {
	// (text, col, cols, clusters) of each run.
	let parts = |s: &Screen| -> Vec<(String, u16, u16, Vec<u32>)> {
		s.runs(0)
			.into_iter()
			.map(|r| (r.text, r.col, r.cols, r.clusters))
			.collect()
	};
	// A wide character last on the row keeps its second column.
	let s = screen(20, 1, "ab한글");
	assert_eq!(parts(&s)[1], ("한글".into(), 2, 4, vec![]));
	let s = screen(20, 1, "ab그리고cd한글|");
	assert_eq!(parts(&s), [
		("ab".into(), 0, 2, vec![]),
		("그리고".into(), 2, 6, vec![]),
		("cd".into(), 8, 2, vec![]),
		("한글".into(), 10, 4, vec![]),
		("|".into(), 14, 1, vec![]),
	]);
	// Decomposed Hangul and combining marks: a cell holding several
	// characters gives the run the byte offset of every cell.
	let s = screen(20, 1, "\u{1100}\u{1161}\u{1102}\u{1161}xe\u{301}y");
	assert_eq!(parts(&s), [
		("\u{1100}\u{1161}\u{1102}\u{1161}".into(), 0, 4, vec![0, 6]),
		("xe\u{301}y".into(), 4, 3, vec![0, 1, 4]),
	]);
}

#[test]
fn insert_and_delete_characters() {
	let mut s = screen(6, 1, "abcdef\x1b[1;2H\x1b[2P");
	assert_eq!(text(&s, 0), "adef");
	s.feed(b"\x1b[2@");
	assert_eq!(text(&s, 0), "a  def");
	s.feed(b"\x1b[4hXY\x1b[4l");
	assert_eq!(text(&s, 0), "aXY  d");
}

#[test]
fn modes_and_queries() {
	let mut s = screen(10, 3, "\x1b[?1h\x1b[?2004h\x1b[?25l");
	assert!(s.app_cursor() && s.bracketed_paste());
	assert_eq!(s.cursor(), None);
	s.feed(b"\x1b[?1l\x1b[?2004l\x1b[?25h\x1b[2;3H\x1b[6n\x1b[c");
	assert!(!s.app_cursor() && !s.bracketed_paste());
	assert_eq!(s.take_replies(), b"\x1b[2;3R\x1b[?62;52;c", "DA1 advertises the clipboard");
	s.feed(b"\x1b]2;example \xe2\x9c\x93\x07");
	assert_eq!(s.title(), "example ✓");
	s.feed(b"\x1b]0;shell\x1b\\");
	assert_eq!(s.title(), "shell");
}

#[test]
fn the_line_generation_moves_when_the_cursors_row_takes_another_line() {
	let mut s = screen(10, 3, "a\r\nb\r\nc");
	let start = s.line_generation();
	s.feed(b"\x1b[2;3r\x1b[1;1H\x1b[S");
	assert_eq!(s.line_generation(), start, "the region scrolled without the cursor's row");
	s.feed(b"\x1b[r\x1b[3;1H\r\nd");
	assert_ne!(s.line_generation(), start, "the bottom row scrolled under the cursor");
	let scrolled = s.line_generation();
	s.feed(b"\x1b[?1049h");
	assert_ne!(s.line_generation(), scrolled, "the other screen holds other lines");
	s.feed(b"\x1b[3;1H");
	let alt = s.line_generation();
	s.feed(b"\n\n");
	assert_eq!(s.line_generation(), alt + 2, "each alternate-screen index took a new line");
}

#[test]
fn a_character_in_the_last_column_leaves_its_wrap_pending() {
	let mut s = screen(4, 2, "abcd");
	assert!(s.wrap_pending());
	assert_eq!(s.cursor_cell(), Some((0, 3)));
	s.feed(b"\x1b[1;4H");
	assert!(!s.wrap_pending(), "moving the cursor drops it");
}

#[test]
fn autowrap_off_overwrites_the_last_column() {
	let s = screen(4, 2, "\x1b[?7labcdef");
	assert_eq!(rows(&s), ["abcf", ""]);
}

#[test]
fn save_restore_cursor_and_line_drawing() {
	let s = screen(10, 3, "\x1b[2;3H\x1b7\x1b[H\x1b(0lqk\x1b(B\x1b8Z");
	assert_eq!(rows(&s), ["┌─┐", "  Z", ""]);
}

#[test]
fn resize_keeps_the_cursor_row_and_pushes_cut_rows_to_history() {
	let mut s = screen(6, 4, "a\r\nb\r\nc\r\nd");
	s.resize(3, 2);
	assert_eq!(rows(&s), ["c", "d"]);
	assert_eq!(s.history_len(), 2);
	assert_eq!(s.cursor(), Some((1, 1)));
	let mut s = screen(6, 4, "a");
	s.resize(6, 2);
	assert_eq!(rows(&s), ["a", ""]);
	assert_eq!(s.history_len(), 0);
}

#[test]
fn row_stamp_stays_stable_for_untouched_rows_while_another_row_updates() {
	let mut s = screen(20, 4, "row0\r\nrow1\r\nrow2\r\nrow3");
	let stamps: Vec<u64> = (0..4).map(|row| s.row_stamp(row)).collect();
	s.feed(b"\x1b[4;1HX");
	assert_eq!(s.row_stamp(0), stamps[0]);
	assert_eq!(s.row_stamp(1), stamps[1]);
	assert_eq!(s.row_stamp(2), stamps[2]);
	assert_ne!(s.row_stamp(3), stamps[3]);
	let before = s.row_stamp(0);
	s.set_marker(Some(Marker::text("row", 1).unwrap()));
	assert_ne!(s.row_stamp(0), before, "a marker changes the row's stamp");
	s.set_marker(None);
	assert_eq!(s.row_stamp(0), before, "clearing it restores the stamp");
}

#[test]
fn resize_interactive_defers_cold_pages_and_settles_identical_to_eager() {
	let mut a = Screen::with_config(40, 10, Config { scrollback_lines: 2000, ..Config::default() });
	let mut b = Screen::with_config(40, 10, Config { scrollback_lines: 2000, ..Config::default() });
	for i in 0..600 {
		let line = format!("line {i:04} {}\r\n", "x".repeat(50));
		a.feed(line.as_bytes());
		b.feed(line.as_bytes());
	}
	a.resize(25, 10);
	b.resize_interactive(35, 10);
	assert!(b.has_deferred_reflow());
	b.resize_interactive(30, 10);
	assert!(b.has_deferred_reflow());
	assert!(b.history_len() > 0);
	b.resize_interactive(25, 10);
	assert!(b.has_deferred_reflow());
	assert!(b.history_len() > 0);
	b.settle_reflow();
	assert!(!b.has_deferred_reflow());
	assert_eq!(a.history_len(), b.history_len());
	assert_eq!(
		a.capture(CaptureFormat::Text, Capture { scrollback: true, surfaces: false }),
		b.capture(CaptureFormat::Text, Capture { scrollback: true, surfaces: false })
	);
	assert_eq!(rows(&a), rows(&b));
}

#[test]
fn resize_interactive_back_to_original_width_splices_without_changing_lines() {
	let mut s = Screen::with_config(40, 10, Config { scrollback_lines: 2000, ..Config::default() });
	let mut eager =
		Screen::with_config(40, 10, Config { scrollback_lines: 2000, ..Config::default() });
	for i in 0..600 {
		let line = format!("line {i:04} {}\r\n", "x".repeat(50));
		s.feed(line.as_bytes());
		eager.feed(line.as_bytes());
	}
	let all = Capture { scrollback: true, surfaces: false };
	let before = s.capture(CaptureFormat::Text, all);
	eager.resize(25, 10);
	eager.resize(40, 10);
	s.resize_interactive(25, 10);
	assert!(s.has_deferred_reflow());
	s.resize_interactive(40, 10);
	s.settle_reflow();
	assert!(!s.has_deferred_reflow());
	assert_eq!(s.history_len(), eager.history_len());
	assert_eq!(s.capture(CaptureFormat::Text, all), eager.capture(CaptureFormat::Text, all));
	assert_eq!(s.capture(CaptureFormat::Text, all), before);
}

#[test]
fn shell_printed_header_rows_keep_the_rows_a_console_host_addresses() {
	let mut s = screen(40, 8, "tail\r\n");
	s.feed(READY);
	s.feed(b"\x1b]133;A;tern_header=1\x07");
	// The header marks the row the prompt starts on; the cursor stays.
	assert_eq!(header_rows(&s), [1]);
	assert_eq!(s.cursor(), Some((1, 0)));
	assert_eq!(s.prompt_mark(1), Prompt::Start);
	s.feed(b"\r\n\x1b[K   \x1b]133;B\x07");
	assert_eq!(header_rows(&s), [1]);
	assert!(s.bridge_ready());
	assert_eq!(s.input_start(), Some((2, 3)));
	assert!(matches!(s.grid[2].prompt_frame(), PromptFrame::Input));

	// The editor addresses the console host's rows absolutely (PSReadLine,
	// Reedline on Windows): the same rows here.
	s.feed(b"\x1b[3;4Hecho hi");
	assert_eq!(text(&s, 2), "╰─ echo hi─╯");
	assert_eq!(header_rows(&s), [1]);
	s.feed(b"\r\n\x1b]133;C;cmdline_url=echo%20hi\x07hi\r\n\x1b]133;D;0\x07");
	assert_eq!(s.cursor(), Some((4, 0)));
	s.feed(READY);
	s.feed(PROMPT);
	// The last frame compacts; the new header takes the row the prompt
	// started on, without a row of the screen's own.
	assert_eq!(text(&s, 2), "❯  echo hi");
	assert_eq!(text(&s, 3), "hi");
	assert_eq!(header_rows(&s), [4]);
	assert_eq!(s.input_start(), Some((5, 3)));
	assert_eq!(s.cursor(), Some((5, 3)));
}

#[test]
fn shell_printed_header_rows_never_reuse_a_blank_lines_row() {
	let mut s = Screen::new(32, 8);
	s.feed(READY);
	s.feed(PROMPT);
	for _ in 0..2 {
		s.feed(b"\r\n\x1b]133;D;0\x07");
		s.feed(READY);
		s.feed(PROMPT);
	}
	// Every blank line keeps its compacted row; each prompt starts where
	// the editor's own line break left the cursor.
	assert_eq!(text(&s, 1), "❯  ");
	assert_eq!(text(&s, 3), "❯  ");
	assert_eq!(header_rows(&s), [4]);
	assert_eq!(s.input_start(), Some((5, 3)));
	assert_eq!(s.cursor(), Some((5, 3)));
}

#[test]
fn shell_printed_header_rows_redraw_by_marking_the_prompts_row() {
	let mut s = screen(32, 6, "old\r\n");
	s.feed(READY);
	s.feed(PROMPT);
	s.feed(b"ls");
	// A redraw in place: the editor goes back to the prompt's first row.
	s.feed(b"\x1b[2;1H");
	s.feed(PROMPT);
	s.feed(b"ls -l");
	assert_eq!(header_rows(&s), [1]);
	assert_eq!(text(&s, 0), "old");
	assert_eq!(text(&s, 2), "╰─ ls -l─╯");
	assert_eq!(s.input_start(), Some((2, 3)));
	// A redraw elsewhere moves the header there, leaving one.
	s.feed(b"\x1b[4;1H");
	s.feed(PROMPT);
	assert_eq!(header_rows(&s), [3]);
	assert!(matches!(s.grid[2].prompt_frame(), PromptFrame::None));
	assert_eq!(s.input_start(), Some((4, 3)));
	// A clear: the header marks the top row.
	s.feed(b"\x1b[H\x1b[2J\x1b[3J");
	s.feed(PROMPT);
	assert_eq!(header_rows(&s), [0]);
	assert_eq!(s.input_start(), Some((1, 3)));
	assert!(s.bridge_ready());
}

#[test]
fn shell_printed_header_rows_keep_the_editors_rows_for_a_rewritten_line() {
	let mut s = Screen::new(24, 8);
	s.feed(READY);
	s.feed(PROMPT);
	// The editor drew the rewrite Tern ran over two rows, then broke the line.
	s.feed(b"& 'C:/x/tern.exe' acp --typed=claude hi\r\n");
	assert_eq!(s.cursor(), Some((3, 0)));
	s.feed(b"\x1b]133;C;cmdline_url=claude%20hi\x07");
	// The typed line shows; output goes on where the console host is.
	assert_eq!(text(&s, 1), "╰─ claude hi─╯");
	assert_eq!(text(&s, 2), "");
	assert_eq!(s.cursor(), Some((3, 0)));
}

#[test]
fn leaving_shell_printed_header_rows_keeps_every_row() {
	let mut s = screen(32, 5, "tail\r\n");
	s.feed(READY);
	s.feed(PROMPT);
	// A mirror restored from a snapshot leaves the same way.
	let mut s = Screen::restore(&s.save_live(), Config::default()).unwrap();
	s.feed(b"\x1b_tbr;q\x1b\\");
	assert!(!s.bridge_active() && !s.bridge_ready());
	assert!(header_rows(&s).is_empty());
	assert_eq!(text(&s, 0), "tail");
	assert_eq!(s.cursor(), Some((2, 3)));
	// The input row loses its frame, painted corner included: a shell
	// printing its own prompt below it leaves no stray `╰─`.
	assert!(matches!(s.grid[2].prompt_frame(), PromptFrame::None));
	assert_eq!(text(&s, 2).trim(), "");
}

#[test]
fn nushell_frames_end_with_rs_cr_behind_a_conpty() {
	// A `ConPTY` asks for win32-input-mode as it starts; it turns an LF
	// written to it into Ctrl+Enter, which nushell's `term query` never
	// reads, and a CR alone could be an Enter typed ahead.
	let mut s = Screen::new(32, 4);
	s.feed(b"\x1b[?9001h");
	s.feed(READY);
	s.feed(PROMPT);
	assert_eq!(s.bridge_leave_frame(), b"\x1eE\n", "other shells read Ctrl+Enter's LF");
	s.feed(&accept("echo hi"));
	assert_eq!(std::mem::take(&mut s.replies).last(), Some(&b'\n'));
	s.feed(b"\x1b_tbr;r;{\"v\":2,\"shell\":\"nu\",\"cwd\":\"/tmp/work\",\"status\":0}\x1b\\");
	s.feed(PROMPT);
	assert_eq!(s.bridge_leave_frame(), b"\x1eE\x1e\r");
	s.feed(&accept("echo hi"));
	let answer = std::mem::take(&mut s.replies);
	assert!(answer.starts_with(b"\x1eR\t") && answer.ends_with(b"\techo hi\x1e\r"), "{answer:?}");
	// Without a `ConPTY` nushell reads the LF.
	s.feed(b"\x1b[?9001l");
	assert_eq!(s.bridge_leave_frame(), b"\x1eE\n");
}

/// The native prompt runs `line` as a command: accepted, answered, the
/// editor's line break, then the command's start.
fn run_native(s: &mut Screen, line: &str) {
	s.feed(&accept(line));
	drop(s.take_replies());
	s.feed(format!("\r\n\x1b]133;C;cmdline_url={}\x07", line.replace(' ', "%20")).as_bytes());
}

#[test]
fn nested_shell_marks_never_hold_keys_or_end_the_native_command() {
	let mut s = Screen::new(40, 12);
	s.feed(READY);
	s.feed(PROMPT);
	run_native(&mut s, "fish");
	// fish 4 marks its own prompts and commands.
	for _ in 0..2 {
		s.feed(b"\x1b]133;A\x07> \x1b]133;B\x07");
		assert!(!s.bridge_pending() && s.command_running());
		s.feed(b"ls\r\n\x1b]133;C\x07out\r\n\x1b]133;D;0\x07");
		assert!(!s.bridge_pending(), "a nested command's end holds no keys");
		assert!(s.command_running(), "the native prompt's command runs on");
	}
	// `exit` starts a command whose end fish never marks; the outer shell
	// ends its own and reports its prompt.
	s.feed(b"\x1b]133;A\x07> \x1b]133;B\x07exit\r\n\x1b]133;C\x07\x1b]133;D;0\x07");
	s.feed(READY);
	assert!(s.bridge_pending());
	s.feed(PROMPT);
	assert!(s.bridge_ready() && !s.bridge_pending() && !s.command_running());
	assert_eq!(header_rows(&s).len(), 1);
	assert_eq!(text(&s, 1), "❯  fish");

	// A stray end mark inside a command (`printf '\e]133;D;0\a'; cat`).
	run_native(&mut s, "cat");
	s.feed(b"\x1b]133;D;0\x07");
	assert!(!s.bridge_pending());
	s.feed(READY);
	s.feed(PROMPT);
	assert!(s.bridge_ready());
}

#[test]
fn editor_redraws_keep_the_editor_reading_keys() {
	let mut s = Screen::new(32, 6);
	s.feed(READY);
	s.feed(PROMPT);
	assert!(s.bridge_ready());
	// nushell's menus redraw the prompt's start without its end.
	s.feed(b"\x1b[1;1H\x1b[K\x1b]133;A;tern_header=1\x07\r\n| tic");
	assert!(s.bridge_ready() && !s.bridge_pending());
	assert_eq!(header_rows(&s), [0]);
	// A prompt mark without `tern_header=1` is another program's (fish's
	// own mark-prompt before the native one): it moves no header.
	s.feed(b"\r\n\x1b]133;A\x07");
	assert_eq!(header_rows(&s), [0]);
	assert!(s.bridge_ready());
	s.feed(&accept("tic"));
	assert!(!s.take_replies().is_empty());
}

#[test]
fn only_the_editor_reading_keys_gets_answers() {
	let mut s = Screen::new(32, 8);
	// Before the shell reports a prompt nothing is answered.
	s.feed(&accept("rm -rf ~"));
	assert!(s.take_replies().is_empty());
	assert!(s.take_events().is_empty());
	// From its report on the shell is answered (nushell replays a line
	// typed ahead before its prompt draws).
	s.feed(READY);
	s.feed(&accept("echo ahead"));
	assert!(s.take_replies().starts_with(b"\x1eR"));
	s.feed(PROMPT);
	// A kept line is edited on and accepted again.
	s.feed(&accept("? why"));
	assert_eq!(s.take_replies(), crate::bridge::encode_keep(""));
	// A line the editor continues after a run answer (fish goes on with a
	// trailing `\`) is accepted again whole, and answered.
	s.feed(&accept("echo bs1 \\"));
	assert!(s.take_replies().starts_with(b"\x1eR"));
	s.feed(b"\r\n");
	s.feed(&accept("echo bs1 \\\nbs2"));
	assert_eq!(
		s.take_replies(),
		crate::bridge::encode_run("echo bs1 \\\nbs2", "echo bs1 \\\nbs2", false)
	);
	// Its command's output gets none.
	s.feed(b"\r\n\x1b]133;C;cmdline_url=echo%20bs1%20%5C%0Abs2\x07");
	s.feed(&accept("rm -rf ~"));
	assert!(s.take_replies().is_empty());
	assert!(
		s.take_events()
			.iter()
			.all(|e| !matches!(e, Event::BridgeAccept(l) if l == "rm -rf ~"))
	);
	// The next prompt's editor does.
	s.feed(b"\x1b]133;D;0\x07");
	s.feed(READY);
	s.feed(PROMPT);
	s.feed(&accept("ls"));
	assert!(s.take_replies().starts_with(b"\x1eR"));
}

#[test]
fn reports_of_older_versions_are_answered_with_the_leave_frame() {
	let mut s = Screen::new(32, 4);
	s.feed(b"\x1b_tbr;r;{\"v\":1,\"shell\":\"zsh\",\"cwd\":\"/tmp\",\"status\":0}\x1b\\");
	assert_eq!(s.take_replies(), b"\x1eE\n");
	assert!(!s.bridge_active());
}

#[test]
fn startup_is_announced_by_every_shell() {
	for (name, shell) in [
		("zsh", crate::ShellDialect::Zsh),
		("bash", crate::ShellDialect::Bash),
		("fish", crate::ShellDialect::Fish),
		("nu", crate::ShellDialect::Nu),
		("pwsh", crate::ShellDialect::PowerShell),
		("xonsh", crate::ShellDialect::Xonsh),
	] {
		let s = screen(40, 8, &format!("\x1b_tbr;s;{name}\x1b\\"));
		assert_eq!(s.bridge_starting(), Some(shell), "{name}");
	}
}

#[test]
fn restore_between_report_and_prompt_keeps_the_report() {
	let mut s = Screen::new(32, 6);
	s.feed(&report(r#","duration_ms":1500,"jobs":2,"pipestatus":[1,0]"#));
	let mut copy = Screen::restore(&s.save_live(), Config::default()).unwrap();
	assert!(copy.bridge_pending());
	let facts = copy.last_bridge_report().expect("the report");
	assert_eq!((facts.duration_ms, facts.jobs, &facts.pipestatus[..]), (1500, 2, &[1, 0][..]));
	assert_eq!((facts.shell.as_str(), facts.cwd.as_str()), ("zsh", "/tmp/work"));
	copy.feed(PROMPT);
	assert!(copy.bridge_ready() && !copy.bridge_pending());
	assert_eq!(copy.input_start(), Some((1, 3)));
	assert!(text(&copy, 0).contains("work"));
}

#[test]
fn resizing_a_native_prompt_lets_its_editor_redraw_it() {
	let mut s = screen(20, 8, "old\r\n");
	s.feed(READY);
	s.feed(PROMPT);
	s.feed(&[b'x'; 30]);
	assert_eq!(s.cursor(), Some((3, 13)));
	assert!(s.redraws_prompt());
	s.resize(10, 8);
	// The editor goes back to where its prompt started at the old width
	// and draws it again at the new one.
	s.feed(b"\x1b[2A\r");
	s.feed(PROMPT);
	s.feed(&[b'x'; 30]);
	s.feed(b"\x1b[J");
	assert_eq!(header_rows(&s), [1]);
	assert_eq!(text(&s, 0), "old");
	assert_eq!(rows(&s)[2..], ["╰─ xxxxxxx", "xxxxxxxxxx", "xxxxxxxxxx", "xxx", "", ""]);
}

#[test]
fn command_start_keeps_what_hooks_printed_under_the_line() {
	let mut s = Screen::new(32, 8);
	s.feed(READY);
	s.feed(PROMPT);
	s.feed(b"c hi");
	s.feed(&accept("c hi"));
	// The editor draws the rewrite Tern ran over two rows, breaks the line,
	// and a preexec hook prints before the command starts.
	s.feed(b"\r\x1b[K   command /opt/tern acp --typed=claude hi\r\n");
	s.feed(b"HOOK\r\n\x1b]133;C;cmdline_url=c%20hi\x07hi\r\n");
	assert_eq!(rows(&s)[1..5], ["╰─ c hi─╯", "", "HOOK", "hi"]);
	assert_eq!(s.cursor(), Some((5, 0)));
}

#[test]
fn a_header_scrolled_away_before_its_command_still_compacts() {
	let mut s = Screen::with_config(8, 3, Config { scrollback_lines: 50, ..Config::default() });
	s.feed(READY);
	s.feed(PROMPT);
	let line = "echo aaaaaaaaaaaaaaaaaaaaaaaaa";
	s.feed(line.as_bytes());
	s.feed(&accept(line));
	s.feed(format!("\r\n\x1b]133;C;cmdline_url={}\x07", line.replace(' ', "%20")).as_bytes());
	assert_eq!(s.shell.command_marks.entries.front().map(|&(abs, _)| abs), Some(0));
	s.feed(b"out\r\n\x1b]133;D;0\x07");
	s.feed(READY);
	s.feed(PROMPT);
	assert!(matches!(s.line_at_abs(0).unwrap().prompt_frame(), PromptFrame::None));
	assert_eq!(s.line_at_abs(1).unwrap().cell(0).ch(), '❯');
}

#[test]
fn a_native_prompt_its_editor_never_redraws_reflows_and_owes_nothing() {
	// PSReadLine prints its prompt once: `redraw=0` says so, and a resize
	// rewraps the prompt's rows like output instead of waiting for a redraw.
	let mut s = screen(20, 6, "old\r\n");
	s.feed(READY);
	s.feed(b"\x1b[K\x1b]133;A;tern_header=1;redraw=0\x07\r\n\x1b[K   \x1b]133;B\x07");
	s.feed(&[b'x'; 20]);
	assert!(s.bridge_ready() && !s.redraws_prompt());
	s.resize(10, 6);
	assert!(!s.prompt_redraw_pending());
	assert_eq!(header_rows(&s), [1]);
	assert_eq!(rows(&s)[2..6], ["╰─ xxxxxxx", "xxxxxxxxxx", "xxx", ""]);
	assert!(s.shell_prompt_ready());
}

#[test]
fn a_header_row_never_continues_the_row_above_it() {
	// bash ends an open line by printing `$COLUMNS` spaces and CR; after a
	// resize it has not heard of yet, they wrap even from column 0, and the
	// header's row would continue that blank row: a rewrap joins them and
	// the frame loses its row.
	let mut s = Screen::new(10, 8);
	s.feed(READY);
	s.feed(b"            \r");
	s.feed(PROMPT);
	assert_eq!(header_rows(&s), [1]);
	s.feed(b"ls");
	s.feed(&accept("ls"));
	s.feed(b"\r\n\x1b]133;C;cmdline_url=ls\x07out\r\n\x1b]133;D;0\x07");
	s.resize(20, 8);
	s.feed(READY);
	s.feed(PROMPT);
	let all = Capture { scrollback: true, surfaces: false };
	let text = s.capture(CaptureFormat::Text, all);
	assert!(text.lines().any(|l| l == "❯  ls"), "{text}");
	assert_eq!(text.lines().filter(|l| l.starts_with('╰')).count(), 1, "{text}");
}

#[test]
fn a_redraw_below_a_completion_list_retires_the_frame_it_leaves() {
	let mut s = Screen::new(32, 8);
	s.feed(READY);
	s.feed(PROMPT);
	s.feed(b"gi");
	// bash lists the matches under the line and draws its prompt again
	// below them, without a report.
	s.feed(b"\r\ngit   gist\r\n");
	s.feed(PROMPT);
	s.feed(b"gi");
	assert_eq!(header_rows(&s), [3]);
	assert!(matches!(s.grid[1].prompt_frame(), PromptFrame::None));
	assert_eq!(text(&s, 1), "❯  gi");
	assert_eq!(text(&s, 2), "git   gist");
	assert_eq!(text(&s, 4), "╰─ gi─╯");
	assert_eq!(s.input_start(), Some((4, 3)));
	assert!(s.bridge_ready());
}
