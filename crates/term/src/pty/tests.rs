//! Pseudoterminal tests. These start real programs and read what they print
//! back through the screen, so they need a Unix host and a `sh`.

use std::{
	fmt::Write as _,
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

/// A tee taking the output raw.
fn raw_tee() -> Tee {
	Tee { raw: Some(Vec::new()), ..Tee::default() }
}

/// The raw output `tee` took.
fn raw(tee: &Tee) -> &[u8] {
	tee.raw.as_deref().unwrap_or_default()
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
	Terminal::spawn_command(
		"/bin/sh",
		&["-c", &script],
		&std::env::temp_dir(),
		cols,
		8,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh")
}

/// Waits until an [`echo_back`] program is ready to echo.
fn ready(term: &mut Terminal) {
	assert!(wait_for_text(term, "GO", Duration::from_secs(10)), "{}", screen_text(term));
}

#[test]
fn line_editing_erases_whole_utf8_characters() {
	let script = "stty -echo; printf 'GO\\n'; read l; printf 'LINE[%s]\\n' \"$l\"";
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", script],
		&std::env::temp_dir(),
		80,
		8,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	ready(&mut term);
	term.paste("é\x7f\n", Vec::new());
	assert!(wait_for_text(&mut term, "LINE[", Duration::from_secs(10)), "{}", screen_text(&term));
	let text = screen_text(&term);
	assert!(text.contains("LINE[]"), "{text}");
}

#[test]
fn program_output_reaches_the_screen_and_exit_is_reported() {
	let dir = std::env::temp_dir();
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", "printf 'hello\\n'"],
		&dir,
		40,
		5,
		stencil_thread::Wake::Noop,
	)
	.unwrap();
	assert!(wait_for_text(&mut term, "hello", Duration::from_secs(10)));
	let deadline = Instant::now() + Duration::from_secs(10);
	while term.exit_status().is_none() && Instant::now() < deadline {
		thread::sleep(Duration::from_millis(20));
	}
	assert_eq!(term.exit_status(), Some(0));
}

#[test]
fn a_program_exiting_after_pty_eof_wakes_the_terminal_again() {
	use std::process::{Command, Stdio};

	let (master, slave) = spawn::open(80, 5).expect("a PTY");
	// The slave is only stdout, not the shell's controlling terminal.
	// Closing it produces EOF while the shell waits on a separate pipe.
	let mut child = Command::new("/bin/sh")
		.args(["-c", "exec >/dev/null; read line; exit 23"])
		.stdin(Stdio::piped())
		.stdout(Stdio::from(slave))
		.stderr(Stdio::null())
		.spawn()
		.expect("a shell");
	let gate = child.stdin.take().expect("the shell's input");
	let (wake, wakes) = flume::unbounded();
	let mut term = Terminal::adopt(
		master,
		child.id(),
		None,
		Screen::new(80, 5),
		stencil_thread::Wake::Channel(wake),
	)
	.expect("a shell");
	let deadline = Instant::now() + Duration::from_secs(10);
	while !term.output_closed() {
		wakes.recv_deadline(deadline).expect("the PTY closes");
	}
	assert_eq!(term.exit_status(), None, "EOF is not the child's exit");
	while wakes.try_recv().is_ok() {}
	drop(gate);
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		wakes
			.recv_deadline(deadline)
			.expect("the child exits without more output");
		if let Some(status) = term.exit_status() {
			assert_eq!(status, 23);
			break;
		}
	}
	// The terminal reaped the shell; this only releases the handle.
	let _ = child.wait();
}

#[test]
fn adoption_requires_a_positive_process_id() {
	let (master, _slave) = spawn::open(80, 5).expect("a PTY");
	// With an already-known status even a broken implementation that
	// accepted zero cannot signal or wait for this test's process group.
	let adopted =
		Terminal::adopt(master, 0, Some(0), Screen::new(80, 5), stencil_thread::Wake::Noop);
	assert!(matches!(adopted, Err(TermError::Io(_))));
}

#[test]
fn an_adopted_program_runs_on_with_its_input_output_size_and_exit() {
	let dir = std::env::temp_dir();
	let script = "stty raw -echo; printf 'GO\\n'; head -c 2; stty size; exit 3";
	let mut first = Terminal::spawn_with(
		SpawnOptions {
			program:           "/bin/sh",
			args:              &["-c", script],
			launcher:          &[],
			cwd:               &dir,
			cols:              40,
			rows:              8,
			config:            Config::default(),
			shell_integration: ShellIntegration::Disabled,
			base_env:          None,
			env:               &[],
			resume:            false,
		},
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	assert!(wait_for_text(&mut first, "GO", Duration::from_secs(10)), "{}", screen_text(&first));
	let mut term = hand_over(first, Screen::new(40, 8));
	term.resize(50, 9);
	term.write(b"hi");
	assert!(wait_for_text(&mut term, "9 50", Duration::from_secs(10)), "{}", screen_text(&term));
	assert!(screen_text(&term).contains("hi"), "{}", screen_text(&term));
	let deadline = Instant::now() + Duration::from_secs(10);
	while term.exit_status().is_none() && Instant::now() < deadline {
		thread::sleep(Duration::from_millis(20));
	}
	assert_eq!(term.exit_status(), Some(3));
}

/// A program another process started (a session daemon handing its
/// programs to a new process) is no child of the one adopting it: it runs
/// on while the system has it, and once it is gone it ends with 0, its
/// status told to its parent alone.
#[test]
fn a_handed_over_program_of_another_process_ends_once_it_is_gone() {
	use std::process::{Command, Stdio};

	let dir = std::env::temp_dir().join(format!("stencil-handed-over-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).expect("a fixture directory");
	let (gate, pid_file) = (dir.join("gate"), dir.join("pid"));
	fifo(&gate);
	let (master, slave) = spawn::open(80, 5).expect("a PTY");
	// The outer shell starts the program (holding the PTY until the gate
	// opens) and exits: the program is its, not this process's.
	let started = Command::new("/bin/sh")
		.args(["-c", "(exec sh -c 'read x <\"$1\"; exit 23' sh \"$1\") & echo $! >\"$2\""])
		.args(["sh", &gate.to_string_lossy(), &pid_file.to_string_lossy()])
		.stdin(Stdio::null())
		.stdout(Stdio::from(slave))
		.status()
		.expect("the outer shell");
	assert!(started.success());
	let pid: u32 = std::fs::read_to_string(&pid_file)
		.expect("the program's pid")
		.trim()
		.parse()
		.expect("a pid");
	let (wake, wakes) = flume::unbounded();
	let mut term =
		Terminal::adopt(master, pid, None, Screen::new(80, 5), stencil_thread::Wake::Channel(wake))
			.expect("adopts");
	thread::sleep(Duration::from_millis(100));
	assert_eq!(term.exit_status(), None, "it runs on");
	std::fs::write(&gate, b"go\n").expect("opens the gate");
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		wakes
			.recv_deadline(deadline)
			.expect("its end wakes the terminal");
		if let Some(status) = term.exit_status() {
			assert_eq!(status, 0, "its own status (23) is its parent's to hear");
			break;
		}
	}
	let _ = std::fs::remove_dir_all(&dir);
}

/// Makes a named pipe at `path`: a command that reads it runs until the test
/// writes it, however long the test takes to look.
fn fifo(path: &Path) {
	let made = std::process::Command::new("mkfifo")
		.arg(path)
		.status()
		.expect("runs mkfifo");
	assert!(made.success(), "mkfifo {}", path.display());
}

/// What a daemon's upgrade does with `first`: stops its reader, leaves it
/// without hanging up on its program (as `exec` does) and adopts the
/// program again showing `screen`.
fn hand_over(mut first: Terminal, screen: Screen) -> Terminal {
	use std::os::fd::{FromRawFd as _, OwnedFd};

	first.stop_reading();
	let fd = first.pty_fd().expect("a pseudoterminal");
	let pid = first.child_pid().expect("a process");
	// SAFETY: duplicates an open descriptor into a fresh one this test owns.
	let master = unsafe { OwnedFd::from_raw_fd(libc::dup(fd)) };
	std::mem::forget(first);
	Terminal::adopt(master, pid, None, screen, stencil_thread::Wake::Noop).expect("adopts")
}

#[test]
fn stopping_the_reader_loses_none_of_the_output() {
	const LINES: usize = 180_000;
	let script = format!("stty raw -echo; seq 1 {LINES}; printf END; exec cat");
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", &script],
		&std::env::temp_dir(),
		40,
		5,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	let mut tee = raw_tee();
	// Stopped mid-stream: what it read is queued, the rest still in the
	// pseudoterminal for when it reads on.
	for _ in 0..5 {
		thread::sleep(Duration::from_millis(2));
		term.stop_reading();
		term.pump_tee(&mut tee);
		term.resume_reading().expect("reads on");
	}
	term.stop_reading();
	term.pump_tee(&mut tee);
	// And handed over: the next owner reads what is left.
	let mut term = hand_over(term, Screen::new(40, 5));
	let deadline = Instant::now() + Duration::from_secs(60);
	while !raw(&tee).ends_with(b"END") {
		assert!(Instant::now() < deadline, "{} bytes", tee.parsed);
		thread::sleep(Duration::from_millis(5));
		term.pump_tee(&mut tee);
	}
	let out = tee.raw.unwrap_or_default();
	let mut expected = String::new();
	for n in 1..=LINES {
		writeln!(expected, "{n}").expect("formats");
	}
	expected.push_str("END");
	let got = String::from_utf8_lossy(&out).replace('\r', "");
	let at = got
		.bytes()
		.zip(expected.bytes())
		.take_while(|(a, b)| a == b)
		.count();
	assert!(
		got == expected,
		"{} bytes, differ at {at}: {:?} vs {:?}",
		out.len(),
		&got[at.saturating_sub(20)..(at + 20).min(got.len())],
		&expected[at.saturating_sub(20)..(at + 20).min(expected.len())]
	);
}

#[test]
fn a_flood_nobody_parses_stays_bounded_and_finishes_once_parsed() {
	const TOTAL: usize = 8 << 20;
	let script = format!("stty raw -echo; head -c {TOTAL} /dev/zero | tr '\\0' x");
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", &script],
		&std::env::temp_dir(),
		80,
		5,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	let deadline = Instant::now() + Duration::from_secs(10);
	let Backend::Pty(local) = &term.backend else {
		panic!("expected a local PTY")
	};
	while local.out().queued() < reader::QUEUE_CAP {
		assert!(Instant::now() < deadline, "{} bytes queued", local.out().queued());
		thread::sleep(Duration::from_millis(10));
	}
	thread::sleep(Duration::from_millis(200));
	let queued = local.out().queued();
	assert!(queued <= reader::QUEUE_CAP + reader::BATCH, "{queued} bytes queued");
	assert_eq!(term.exit_status(), None, "the program is held back");
	let mut tee = raw_tee();
	let deadline = Instant::now() + Duration::from_secs(20);
	while !term.output_closed() || term.exit_status().is_none() {
		assert!(Instant::now() < deadline, "{} bytes parsed", tee.parsed);
		term.pump_tee(&mut tee);
		thread::sleep(Duration::from_millis(1));
	}
	term.pump_tee(&mut tee);
	assert_eq!(tee.parsed, TOTAL);
	assert_eq!(raw(&tee).len(), TOTAL);
	assert!(raw(&tee).iter().all(|&b| b == b'x'));
	assert_eq!(term.exit_status(), Some(0));
}

#[test]
fn input_larger_than_the_programs_queue_arrives_whole_and_in_order() {
	let script = "stty raw -echo; printf 'GO\\n'; exec cat";
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", script],
		&std::env::temp_dir(),
		80,
		8,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	ready(&mut term);
	let input: Vec<u8> = (0..1 << 19).map(|i: u32| b'a' + (i % 26) as u8).collect();
	term.write(&input);
	let mut tee = raw_tee();
	let deadline = Instant::now() + Duration::from_secs(30);
	while raw(&tee).len() < input.len() {
		assert!(Instant::now() < deadline, "{} of {} bytes", raw(&tee).len(), input.len());
		term.pump_tee(&mut tee);
		thread::sleep(Duration::from_millis(1));
	}
	assert!(raw(&tee) == input.as_slice(), "{} bytes, out of order", raw(&tee).len());
}

#[test]
fn a_key_overtakes_a_clipboard_answer_the_program_has_no_room_for() {
	let script = "stty raw -echo; printf 'GO\\n'; sleep 1; exec cat";
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", script],
		&std::env::temp_dir(),
		80,
		8,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	ready(&mut term);
	// A multi-megabyte answer to a program that is not reading: most of it
	// waits for room.
	let packet = [b"\x1b]P".as_slice(), &[b'x'; 8192], b"\x1b\\"].concat();
	let count = 256;
	term.send_bulk(vec![packet.clone(); count]);
	term.write(b"Z");
	let total = packet.len() * count + 1;
	let mut tee = raw_tee();
	let deadline = Instant::now() + Duration::from_secs(30);
	while raw(&tee).len() < total {
		assert!(Instant::now() < deadline, "{} of {total} bytes", raw(&tee).len());
		term.pump_tee(&mut tee);
		thread::sleep(Duration::from_millis(1));
	}
	let out = raw(&tee);
	let key = out
		.iter()
		.position(|&b| b == b'Z')
		.expect("the key arrives");
	// It waits for the packet the program's queue cut into, not for the rest.
	assert!(key < packet.len() * 8, "the key came after {key} of {total} bytes");
	// Every packet arrives whole around it.
	let mut packets = out.to_vec();
	packets.remove(key);
	assert!(packets == packet.repeat(count), "the packets arrived split or out of order");
}

#[test]
fn a_program_starts_with_the_open_file_limit_this_process_inherited() {
	let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
	// SAFETY: getrlimit fills the struct the pointer names.
	assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) }, 0);
	let inherited = limit.rlim_cur.min(256);
	limit.rlim_cur = inherited;
	// SAFETY: lowers this test process's own soft limit.
	assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) }, 0);
	stencil_os::open_files::raise();
	let script = "printf 'LIMIT[%s]\\n' \"$(ulimit -n)\"";
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", script],
		&std::env::temp_dir(),
		40,
		5,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	let expected = format!("LIMIT[{inherited}]");
	assert!(wait_for_text(&mut term, &expected, Duration::from_secs(10)), "{}", screen_text(&term));
}

#[test]
fn a_program_inherits_no_descriptor_but_its_terminal() {
	use std::os::fd::AsRawFd as _;

	// Left open across `exec`, as a library may leave one.
	const LEFT_OPEN: libc::c_int = 200;
	let null = std::fs::File::open("/dev/null").expect("open /dev/null");
	// SAFETY: duplicates an open descriptor onto a number this test owns.
	assert_eq!(unsafe { libc::dup2(null.as_raw_fd(), LEFT_OPEN) }, LEFT_OPEN);
	let script = format!("[ -e /dev/fd/{LEFT_OPEN} ] && echo LEAKED || echo CLOSED");
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", &script],
		&std::env::temp_dir(),
		40,
		5,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	let answered = wait_until(&mut term, Duration::from_secs(10), |term| {
		let text = screen_text(term);
		text.contains("CLOSED") || text.contains("LEAKED")
	});
	// SAFETY: closes the descriptor this test opened.
	unsafe { libc::close(LEFT_OPEN) };
	assert!(answered && screen_text(&term).contains("CLOSED"), "{}", screen_text(&term));
}

#[test]
fn a_program_that_cannot_start_is_an_error() {
	// Failing in the child, at `exec`, and before it, in the search of `PATH`.
	for program in ["/nonexistent/program", "no-such-program-anywhere"] {
		let started = Terminal::spawn_command(
			program,
			&[],
			&std::env::temp_dir(),
			40,
			5,
			stencil_thread::Wake::Noop,
		);
		assert!(matches!(started, Err(TermError::Spawn { .. })), "{program}: {started:?}");
	}
}

#[test]
fn a_program_whose_directory_is_gone_starts_at_home() {
	let home = PathBuf::from(std::env::var("HOME").expect("HOME"));
	let home = home.canonicalize().unwrap_or(home);
	let script = "printf 'PWD[%s]\\n' \"$(pwd -P)\"";
	let gone = Path::new("/nonexistent-directory");
	let mut term =
		Terminal::spawn_command("/bin/sh", &["-c", script], gone, 200, 5, stencil_thread::Wake::Noop)
			.expect("spawn");
	let expected = format!("PWD[{}]", home.display());
	assert!(wait_for_text(&mut term, &expected, Duration::from_secs(10)), "{}", screen_text(&term));
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_starts_with_the_smallest_descriptor_table_however_large_this_processs_is() {
	use std::os::fd::AsRawFd as _;

	// Grows this process's table to 8192 slots.
	const HIGH: libc::c_int = 4999;
	// Before Linux 5.9 (no `close_range`) the child copies the whole table.
	let none: libc::c_uint = libc::c_uint::MAX;
	// SAFETY: closes nothing: the range starts past every descriptor.
	if unsafe { libc::syscall(libc::SYS_close_range, none, none, 0) } != 0 {
		return;
	}
	let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
	// SAFETY: getrlimit fills the struct the pointer names.
	assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) }, 0);
	if limit.rlim_max <= 5000 {
		return;
	}
	limit.rlim_cur = limit.rlim_cur.max(5000);
	// SAFETY: raises this test process's own soft limit under its hard one.
	assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) }, 0);
	let null = std::fs::File::open("/dev/null").expect("open /dev/null");
	// SAFETY: duplicates an open descriptor onto a number this test owns.
	assert_eq!(unsafe { libc::dup2(null.as_raw_fd(), HIGH) }, HIGH);
	// The shell's own table: `$$` is the program this process started.
	let script = "set -- $(grep FDSize /proc/$$/status); printf 'TABLE[%s]\\n' \"$2\"";
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", script],
		&std::env::temp_dir(),
		40,
		5,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	let answered = wait_for_text(&mut term, "TABLE[", Duration::from_secs(10));
	// SAFETY: closes the descriptor this test opened.
	unsafe { libc::close(HIGH) };
	assert!(answered && screen_text(&term).contains("TABLE[64]"), "{}", screen_text(&term));
}

#[test]
fn a_clear_reaches_mirrors_after_the_output_before_it() {
	let dir = std::env::temp_dir();
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", "seq 1 30; exec cat"],
		&dir,
		20,
		5,
		stencil_thread::Wake::Noop,
	)
	.unwrap();
	let mut mirror = Screen::new(20, 5);
	let mut tee = Tee { imageless: Some(Vec::new()), ..Tee::default() };
	let deadline = Instant::now() + Duration::from_secs(10);
	while !screen_text(&term).contains("30") {
		assert!(Instant::now() < deadline, "{}", screen_text(&term));
		term.pump_tee(&mut tee);
		thread::sleep(Duration::from_millis(20));
	}
	assert!(term.screen().history_len() > 0);
	term.clear();
	term.pump_tee(&mut tee);
	mirror.feed(tee.imageless.as_deref().unwrap_or_default());
	for screen in [term.screen(), &mirror] {
		assert_eq!(screen.history_len(), 0);
		let text: String = (0..5)
			.flat_map(|row| screen.runs(row))
			.map(|run| run.text)
			.collect();
		assert!(!text.contains("30"), "{text}");
	}
}

#[test]
fn written_input_runs_in_the_shell() {
	let dir = std::env::temp_dir();
	let mut term =
		Terminal::spawn_command("/bin/sh", &[], &dir, 60, 10, stencil_thread::Wake::Noop).unwrap();
	// Where /bin/sh is bash, an interactive one saves its history to the
	// user's ~/.bash_history when it exits: keep it in memory.
	term.write(b"unset HISTFILE; echo example-$((40 + 2))\n");
	assert!(wait_for_text(&mut term, "example-42", Duration::from_secs(10)));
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
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", script],
		&dir,
		200,
		10,
		stencil_thread::Wake::Noop,
	)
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
fn a_named_host_sets_term_program() {
	let dir = std::env::temp_dir();
	let script = "printf 'PROGRAM=%s/%s.\\n' \"$TERM_PROGRAM\" \"$TERM_PROGRAM_VERSION\"";
	let config = Config {
		term_program: Some(crate::TermProgram { name: "tern".into(), version: "0.1.0".into() }),
		..Config::default()
	};
	let options = SpawnOptions {
		program: "/bin/sh",
		args: &["-c", script],
		launcher: &[],
		cwd: &dir,
		cols: 80,
		rows: 5,
		config,
		shell_integration: ShellIntegration::Disabled,
		base_env: None,
		env: &[],
		resume: false,
	};
	let mut term = Terminal::spawn_with(options, stencil_thread::Wake::Noop).expect("spawn /bin/sh");
	assert!(
		wait_for_text(&mut term, "PROGRAM=tern/0.1.0.", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
}

/// A program that asks for the surface `hello` in raw mode and prints
/// whether the reply came before the DA1 answer; it never gets other input.
const HELLO_PROBE: &str = "stty raw -echo; printf \
                           '\\033_tsp;q;{\"q\":\"hello\",\"v\":[1],\"app\":\"probe\"}\\033\\\\\\\
                           033[c'; reply=$(dd bs=1 count=8 2>/dev/null); stty sane; case \
                           \"$reply\" in *'tsp;r;'*) echo \"HELLO-OK $TERM_PROGRAM\" ;; *) echo \
                           NO-HELLO ;; esac";

#[test]
fn the_hello_reply_reaches_the_program_without_further_input() {
	let dir = std::env::temp_dir();
	let config = Config {
		surfaces: true,
		term_program: Some(crate::TermProgram { name: "tern".into(), version: "0.1.0".into() }),
		..Config::default()
	};
	let options = SpawnOptions {
		program: "/bin/sh",
		args: &["-c", HELLO_PROBE],
		launcher: &[],
		cwd: &dir,
		cols: 80,
		rows: 5,
		config,
		shell_integration: ShellIntegration::Disabled,
		base_env: None,
		env: &[],
		resume: false,
	};
	let mut term = Terminal::spawn_with(options, stencil_thread::Wake::Noop).expect("spawn /bin/sh");
	// Only pumps, as the UI loop does: nothing is ever written to the program.
	assert!(
		wait_until(&mut term, Duration::from_secs(10), |t| screen_text(t).contains("HELLO")),
		"the program never heard back: {}",
		screen_text(&term)
	);
	assert!(screen_text(&term).contains("HELLO-OK tern"), "{}", screen_text(&term));
}

#[test]
fn purged_shell_integration_is_written_again() {
	// macOS purges ~/Library/Caches while the terminal runs: the next spawn
	// must find the scripts again, or zsh reads a `ZDOTDIR` that is gone.
	let dir = std::env::temp_dir().join(format!("stencil-pty-purged-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	let scripts = |dir: &Path| {
		CacheFiles::new(
			"shell integration",
			Some(dir.to_path_buf()),
			shell::installed,
			shell::install,
		)
	};
	let files = scripts(&dir);
	assert_eq!(files.dir(), Some(dir.as_path()));
	assert!(shell::installed(&dir));
	std::fs::remove_dir_all(dir.join("zsh")).expect("purge one shell");
	assert_eq!(files.dir(), Some(dir.as_path()));
	assert!(shell::installed(&dir), "a missing script was not written again");
	std::fs::remove_dir_all(&dir).expect("purge everything");
	assert_eq!(files.dir(), Some(dir.as_path()));
	assert!(shell::installed(&dir), "the purged directory was not written again");
	// Where nothing can be written there is no directory, and so no integration.
	let blocked = dir.join("file");
	std::fs::write(&blocked, "").expect("write file");
	assert_eq!(scripts(&blocked.join("sub")).dir(), None);
	let _ = std::fs::remove_dir_all(&dir);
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
fn a_focus_report_leaves_a_scrolled_back_view_where_it_is() {
	// Windows' ConPTY turns mode 1004 on in every pane: switching windows
	// must not take a reader back to the live end as typing does.
	let mut term = echo_back("printf '\\033[?1004h'; seq 1 40;", 80);
	ready(&mut term);
	assert!(term.screen().focus_events());
	term.scroll(5);
	assert_eq!(term.screen().display_offset(), 5);
	assert!(term.focus(true));
	assert!(term.focus(false));
	assert_eq!(term.screen().display_offset(), 5, "a focus report scrolled the view");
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
	term.paste("hi", vec![(String::from("image/png"), vec![0x89])]);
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
	term.paste("hi there!", Vec::new());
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
fn a_paste_event_offers_the_clipboards_other_flavors() {
	let png = (String::from("image/png"), vec![0x89, b'P']);
	let plain = |text: &str| (String::from("text/plain"), text.as_bytes().to_vec());
	assert_eq!(paste_data("hi", vec![png.clone()]), [plain("hi"), png.clone()]);
	// An image alone is no empty text; nothing at all still is one.
	assert_eq!(paste_data("", vec![png.clone()]), [png]);
	assert_eq!(paste_data("", Vec::new()), [plain("")]);
}

#[test]
fn synchronized_updates_hold_the_draw_and_time_out() {
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", "printf '\\033[?2026hhidden\\n'; sleep 30"],
		&std::env::temp_dir(),
		40,
		5,
		stencil_thread::Wake::Noop,
	)
	.unwrap();
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().synchronized()));
	// Parsed but not drawn: renderers get the frame before it, and nothing new.
	assert!(screen_text(&term).contains("hidden"));
	let shown = term.screen().shown();
	assert!((0..5).all(|row| {
		shown
			.runs(row)
			.iter()
			.all(|run| !run.text.contains("hidden"))
	}));
	let (frame, start) = term.held_update.expect("a held update");
	assert_eq!(term.sync_deadline(), Some(start + SYNC_TIMEOUT));
	term.held_update = Some((
		frame,
		Instant::now()
			.checked_sub(SYNC_TIMEOUT)
			.expect("a past instant"),
	));
	assert!(term.pump(), "the synchronized update never timed out");
	assert!(!term.screen().synchronized());
	assert_eq!(term.sync_deadline(), None, "an ended update keeps no deadline");
}

#[test]
fn termios_signal_mode_signals_the_foreground_group() {
	let script = "printf '\\033[?19997h'; trap 'printf \"GOT-INT\\n\"' INT; printf 'READY\\n'; \
	              while true; do sleep 1; done";
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", script],
		&std::env::temp_dir(),
		40,
		5,
		stencil_thread::Wake::Noop,
	)
	.unwrap();
	assert!(wait_for_text(&mut term, "READY", Duration::from_secs(10)));
	assert!(wait_until(&mut term, Duration::from_secs(10), |term| term.screen().termios_signals()));
	assert!(term.key(&ctrl('c')));
	assert!(wait_for_text(&mut term, "GOT-INT", Duration::from_secs(10)), "{}", screen_text(&term));
	// The byte itself must not reach the program: the terminal produced the
	// signal instead of letting the line discipline see `^C`.
	assert!(!screen_text(&term).contains("^C"), "{}", screen_text(&term));
}

#[test]
fn only_line_and_sudo_reads_without_echo_are_password_prompts() {
	// Each step prints its name once its modes are set, then waits for a line
	// (raw: a byte) before the next.
	// SUDO is sudo's half-cooked password read; PYREPL, LIBEDIT, ZLE and
	// FISH are those line editors at a prompt, the same but for OPOST,
	// INLCR, IEXTEN or ICRNL.
	let script = "printf 'ECHOING\\n'; read l; stty -echo; printf 'HIDDEN\\n'; read l; stty \
	              -icanon -iexten isig; printf 'SUDO\\n'; head -c 1 >/dev/null; stty -opost; \
	              printf 'PYREPL\\r\\n'; head -c 1 >/dev/null; stty opost inlcr; printf \
	              'LIBEDIT\\n'; head -c 1 >/dev/null; stty -inlcr iexten; printf 'ZLE\\n'; head -c \
	              1 >/dev/null; stty -iexten -icrnl; printf 'FISH\\n'; head -c 1 >/dev/null; stty \
	              raw; printf 'RAW\\n'; head -c 1 >/dev/null; stty sane; printf 'SANE\\n'; read l";
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", script],
		&std::env::temp_dir(),
		40,
		8,
		stencil_thread::Wake::Noop,
	)
	.unwrap();
	let step = |term: &mut Terminal, name: &str| {
		assert!(wait_for_text(term, name, Duration::from_secs(10)), "{}", screen_text(term));
		term.password_input()
	};
	assert!(!step(&mut term, "ECHOING"));
	term.write(b"\r");
	assert!(step(&mut term, "HIDDEN"));
	term.write(b"\r");
	assert!(step(&mut term, "SUDO"));
	term.write(b"x");
	assert!(!step(&mut term, "PYREPL"));
	term.write(b"x");
	assert!(!step(&mut term, "LIBEDIT"));
	term.write(b"x");
	assert!(!step(&mut term, "ZLE"));
	term.write(b"x");
	assert!(!step(&mut term, "FISH"));
	term.write(b"x");
	// A full-screen program reads raw without echo too.
	assert!(!step(&mut term, "RAW"));
	term.write(b"x");
	assert!(!step(&mut term, "SANE"));
}

#[test]
fn a_burst_is_asked_about_a_password_once_its_output_stops() {
	// Back-to-back APC strings (as kitty image chunks come) of 200 KiB, 4 MiB
	// in all, then a password prompt.
	const STRINGS: usize = 20;
	let string = r"printf '\033_X'; head -c 204800 /dev/zero | tr '\0' A; printf '\033\\'";
	let burst = format!("i=0; while [ $i -lt {STRINGS} ]; do {string}; i=$((i+1)); done");
	let script = format!("{burst}; stty -echo; printf PW; read l");
	let (woke, wakes) = flume::unbounded();
	let wake = stencil_thread::Wake::Channel(woke);
	let mut term =
		Terminal::spawn_command("/bin/sh", &["-c", &script], &std::env::temp_dir(), 80, 5, wake)
			.expect("spawn /bin/sh");
	// The daemon's discipline: on each wake parse what came, and ask only
	// when nothing more is on its way. A batch that ends inside a string
	// never asks, however the reader cut the stream.
	let mut tee = raw_tee();
	let (mut batches, mut asked) = (0_usize, 0_usize);
	loop {
		let wake = wakes.recv_timeout(Duration::from_secs(30));
		assert!(wake.is_ok(), "missed the prompt: {asked} asks, {} bytes", tee.parsed);
		let parsed = tee.parsed;
		term.pump_tee(&mut tee);
		if tee.parsed == parsed {
			continue;
		}
		batches += 1;
		if !term.output_pending() {
			asked += 1;
			if term.password_input() && raw(&tee).ends_with(b"PW") {
				break;
			}
		}
	}
	assert!(asked <= STRINGS + 1, "{asked} asks over {batches} batches");
	assert!(batches > STRINGS + 1, "{batches} batches");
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
		.filter(|h| !h.is_empty())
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
			launcher:          &[],
			cwd:               &dir,
			cols:              80,
			rows:              24,
			config:            Config::default(),
			shell_integration: ShellIntegration::Enabled,
			base_env:          None,
			env:               &[],
			resume:            false,
		},
		stencil_thread::Wake::Noop,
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
			launcher:          &[],
			cwd:               &dir,
			cols:              80,
			rows:              5,
			config:            Config::default(),
			shell_integration: ShellIntegration::Disabled,
			base_env:          None,
			env:               &[],
			resume:            false,
		},
		stencil_thread::Wake::Noop,
	)
	.unwrap();
	assert!(
		wait_for_text(&mut term, "KSI=disabled", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
}

/// A program run under a launcher (a sandbox) still gets its shell
/// integration: the launcher receives the program with the arguments and
/// environment the integration rewrote, as it would have started.
#[test]
fn a_launcher_runs_the_program_with_its_shell_integration() {
	let dir = std::env::temp_dir();
	let mut term = Terminal::spawn_with(
		SpawnOptions {
			program:           "bash",
			args:              &["-l"],
			launcher:          &["/bin/sh", "-c", "printf 'RAN[%s] ENV[%s]\\n' \"$*\" \"$ENV\"", "sh"],
			cwd:               &dir,
			cols:              200,
			rows:              5,
			config:            Config::default(),
			shell_integration: ShellIntegration::Enabled,
			base_env:          None,
			env:               &[],
			resume:            false,
		},
		stencil_thread::Wake::Noop,
	)
	.unwrap();
	assert!(
		wait_for_text(&mut term, "/shell-integration/", Duration::from_secs(10)),
		"the integration's ENV reaches the launcher: {}",
		screen_text(&term)
	);
	let text = screen_text(&term);
	let ran = text
		.split("RAN[")
		.nth(1)
		.and_then(|rest| rest.split(']').next())
		.unwrap_or_default();
	let args: Vec<&str> = ran.split(' ').collect();
	assert_eq!(args.first(), Some(&"bash"), "{text}");
	assert!(args.contains(&"--posix") && args.contains(&"-l"), "{text}");
}

#[test]
fn prompt_env_vars_are_not_inherited() {
	let cwd = std::env::temp_dir();
	let base = [
		(String::from("TERN_PROMPT_COLUMNS"), String::from("99")),
		(String::from("TERN_PROMPT_FILE"), String::from("/other/pane")),
		(String::from("TERN_PROMPT_ENV"), String::from("PATH")),
	];
	let mut env = Env::new(Some(&base));
	child_env(&mut env, &cwd, &ShellIntegration::Enabled, None);
	assert!(
		env.get("TERN_PROMPT_COLUMNS").is_none()
			&& env.get("TERN_PROMPT_FILE").is_none()
			&& env.get("TERN_PROMPT_ENV").is_none()
	);
}

/// A shell script that asks the terminal what `kitten ssh`'s askpass asks,
/// in object `file`, then reads a line and prints it as `GOT[…]`.
#[cfg(unix)]
fn askpass_script(file: &str) -> String {
	format!(
		"stty -echo; printf '\\033P@kitty-ask|{file}\\033\\\\'; IFS= read -r l; printf 'GOT[%s]\\n' \
		 \"$l\""
	)
}

#[cfg(unix)]
#[test]
fn kitten_ssh_data_reaches_the_program_that_asked() {
	use stencil_encoding::base64::{Engine as _, STANDARD};

	let file = format!("kssh-pty{}", std::process::id());
	crate::kitten::fixtures::create(&file, 0, br#"{"pw":"pw","tarfile":"VGFy"}"#, 0, 0o600);
	let request = STANDARD.encode(format!("id=1-1:pwfile={file}:pw=pw"));
	let script = format!(
		"stty -echo; printf '\\033P@kitty-ssh|{request}\\033\\\\'; while IFS= read -r l; do [ \
		 \"$l\" = KITTY_DATA_END ] && break; printf '[%s]' \"$l\"; done; printf '\\nDONE\\n'"
	);
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", &script],
		&std::env::temp_dir(),
		80,
		5,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	assert!(wait_for_text(&mut term, "DONE", Duration::from_secs(10)), "{}", screen_text(&term));
	assert!(screen_text(&term).contains("[][KITTY_DATA_START][OK][VGFy]"), "{}", screen_text(&term));
}

#[cfg(unix)]
#[test]
fn a_kitten_question_takes_the_typed_answer_and_the_program_the_rest() {
	let file = format!("askpass-pty{}", std::process::id());
	let question = br#"{"message":"Password:","type":"get_line","is_password":true}"#;
	crate::kitten::fixtures::create(&file, 1, question, 32, 0o600);
	let script = askpass_script(&file);
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", &script],
		&std::env::temp_dir(),
		80,
		5,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	assert!(
		wait_for_text(&mut term, "Password:", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);

	term.write(b"secret\r");
	assert_eq!(crate::kitten::fixtures::answer(&file), (1, r#""secret""#.to_owned()));
	// Answered, the question lets input reach the program again.
	term.write(b"after\r");
	assert!(
		wait_for_text(&mut term, "GOT[after]", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
	assert!(!screen_text(&term).contains("secret"), "{}", screen_text(&term));
	crate::kitten::fixtures::remove(&file);
}

#[cfg(unix)]
#[test]
fn a_kitten_question_nobody_waits_on_lets_input_through() {
	let file = format!("askpass-gone{}", std::process::id());
	let question = br#"{"message":"Password:","type":"get_line","is_password":true}"#;
	crate::kitten::fixtures::create(&file, 1, question, 32, 0o600);
	let script = askpass_script(&file);
	let mut term = Terminal::spawn_command(
		"/bin/sh",
		&["-c", &script],
		&std::env::temp_dir(),
		80,
		5,
		stencil_thread::Wake::Noop,
	)
	.expect("spawn /bin/sh");
	assert!(
		wait_for_text(&mut term, "Password:", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
	// The askpass ended (killed, say) and took its object with it.
	crate::kitten::fixtures::remove(&file);
	term.write(b"typed\r");
	assert!(
		wait_for_text(&mut term, "GOT[typed]", Duration::from_secs(10)),
		"{}",
		screen_text(&term)
	);
}

#[test]
fn a_program_finds_utf8_line_editing_on_from_its_first_instruction() {
	// Set through the master once the program runs, macOS would throw away
	// what the program had written and leave it waiting for that output to
	// drain (zsh's `TCSADRAIN` before its prompt), and a shell that read the
	// settings first would put them back without IUTF8.
	let env = [("PATH".into(), "/usr/bin:/bin".into())];
	let args = ["-c".to_owned(), "stty -a".to_owned()];
	let out = short_program_output(&Spawn {
		program: "/bin/sh",
		args:    &args,
		cwd:     &std::env::temp_dir(),
		env:     &env,
		cols:    80,
		rows:    24,
	});
	assert!(out.split_whitespace().any(|flag| flag == "iutf8"), "{out}");
}

/// Runs a short, noninteractive program and reads its output to EOF.
fn short_program_output(command: &Spawn<'_>) -> String {
	use std::io::Read as _;

	let started = spawn::start(command).expect("spawn");
	let mut master = started.master;
	let (send, receive) = flume::unbounded();
	stencil_thread::Builder::new("test-pty-read", stencil_thread::Qos::User)
		.spawn(move || {
			let mut out = Vec::new();
			// The program's end reads as the end (macOS) or an error (Linux),
			// after its output.
			let _ = master.read_to_end(&mut out);
			let _ = send.send(out);
		})
		.expect("a thread");
	let out = receive.recv_timeout(Duration::from_secs(10));
	let mut status = 0;
	// SAFETY: signals and waits on this process's own child, unreaped so
	// its pid is its; `status` outlives the call.
	unsafe {
		if out.is_err() {
			libc::kill(started.pid, libc::SIGKILL);
		}
		libc::waitpid(started.pid, &raw mut status, 0);
	}
	String::from_utf8(out.expect("program ends")).expect("UTF-8 output")
}

#[test]
fn osc7577_token_is_fresh_never_inherited_and_survives_terminal_resets() {
	let dir = std::env::temp_dir();
	let inherited =
		[(crate::resume::TOKEN_ENV.to_owned(), "inherited-outer-token-0123456789".to_owned())];

	// When resume is disabled, any inherited token is stripped.
	let mut disabled = Terminal::spawn_with(
		SpawnOptions {
			program:           "/bin/sh",
			args:              &["-c", "printf 'TOK=%s\\n' \"${OSC7577_TOKEN-unset}\""],
			launcher:          &[],
			cwd:               &dir,
			cols:              80,
			rows:              5,
			config:            Config::default(),
			shell_integration: ShellIntegration::Disabled,
			base_env:          Some(&inherited),
			env:               &[],
			resume:            false,
		},
		stencil_thread::Wake::Noop,
	)
	.expect("spawn disabled");
	assert!(
		wait_for_text(&mut disabled, "TOK=unset", Duration::from_secs(10)),
		"{}",
		screen_text(&disabled)
	);
	assert!(disabled.resume_token().is_none());

	// When resume is enabled, a fresh random token is generated (not the
	// inherited one), and an authenticated OSC 7577 report still verifies after
	// RIS, DECSTR, and OSC 133.
	let script = r#"
		printf '\033c\033[!p\033]133;A\007'
		body="pid=$$:time=$(date +%s):argv=bnZpbQ=="
		mac=$(printf '%s:%s' "$body" "$OSC7577_TOKEN" | { sha256sum 2>/dev/null || shasum -a 256; } | cut -c1-64)
		printf '\033]7577;%s:mac=%s\033\\' "$body" "$mac"
		printf 'SENT=%s\n' "$OSC7577_TOKEN"
	"#;
	let mut armed = Terminal::spawn_with(
		SpawnOptions {
			program:           "/bin/sh",
			args:              &["-c", script],
			launcher:          &[],
			cwd:               &dir,
			cols:              120,
			rows:              5,
			config:            Config::default(),
			shell_integration: ShellIntegration::Disabled,
			base_env:          Some(&inherited),
			env:               &[],
			resume:            true,
		},
		stencil_thread::Wake::Noop,
	)
	.expect("spawn armed");
	let token = armed
		.resume_token()
		.expect("resume token armed")
		.as_str()
		.to_owned();
	assert_ne!(token, "inherited-outer-token-0123456789");

	let mut got_report = None;
	let deadline = Instant::now() + Duration::from_secs(10);
	while Instant::now() < deadline && got_report.is_none() {
		armed.pump();
		for event in armed.events() {
			if let crate::Event::Resume(report) = event {
				got_report = Some(report);
			}
		}
		if got_report.is_none() {
			thread::sleep(Duration::from_millis(10));
		}
	}
	assert!(
		matches!(
			got_report,
			Some(crate::resume::Report::Set { ref argv, cwd: None, .. }) if argv == &["nvim"]
		),
		"expected verified OSC 7577 report after resets, got {got_report:?}"
	);
}

#[test]
fn shell_integration_executes_resume_file_verbatim_and_removes_it() {
	let fixture = std::env::temp_dir().join(format!("tern-resume-file-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&fixture);
	std::fs::create_dir_all(&fixture).expect("fixture");
	let out = fixture.join("out.txt");
	let resume_file = fixture.join("resume.args");
	let argv = vec![
		"/bin/sh".to_owned(),
		"-c".to_owned(),
		r#"printf '%s|%s|%s\n' "$1" "$2" "$3" > "$0""#.to_owned(),
		out.to_string_lossy().into_owned(),
		String::new(),
		"$(echo PWNED)".to_owned(),
		"a; echo PWNED".to_owned(),
	];
	let encoded = crate::resume::encode_resume_file(&argv).expect("encode");
	std::fs::write(&resume_file, encoded).expect("write resume file");

	// Use bash with an empty HOME so no user rc interferes.
	let base = [
		("HOME".to_owned(), fixture.to_string_lossy().into_owned()),
		("PATH".to_owned(), "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned()),
		("BASH_SILENCE_DEPRECATION_WARNING".to_owned(), "1".to_owned()),
	];
	let env =
		[(crate::resume::RESUME_FILE_ENV.to_owned(), resume_file.to_string_lossy().into_owned())];
	let mut term = Terminal::spawn_with(
		SpawnOptions {
			program:           "/bin/bash",
			args:              &[],
			launcher:          &[],
			cwd:               &fixture,
			cols:              100,
			rows:              10,
			config:            Config::default(),
			shell_integration: ShellIntegration::Enabled,
			base_env:          Some(&base),
			env:               &env,
			resume:            false,
		},
		stencil_thread::Wake::Noop,
	)
	.expect("spawn bash");

	// The redirection creates the file before printf writes its line.
	let deadline = Instant::now() + Duration::from_secs(10);
	let mut got = String::new();
	while !got.ends_with('\n') && Instant::now() < deadline {
		term.pump();
		thread::sleep(Duration::from_millis(20));
		got = std::fs::read_to_string(&out).unwrap_or_default();
	}
	assert_eq!(got, "|$(echo PWNED)|a; echo PWNED\n", "the resume command ran");
	assert!(!resume_file.exists(), "one-time resume file must be removed after reading");
	let _ = std::fs::remove_dir_all(&fixture);
}

#[test]
fn shell_integration_resume_file_emits_command_lifecycle_in_bash_and_zsh() {
	for (name, program, has_theme_hook) in [("bash", "/bin/bash", false), ("zsh", "/bin/zsh", true)]
	{
		if !Path::new(program).exists() {
			continue;
		}
		let fixture =
			std::env::temp_dir().join(format!("tern-resume-lifecycle-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&fixture);
		std::fs::create_dir_all(&fixture).expect("fixture");
		let hook_seen = fixture.join("hook_status.txt");
		if has_theme_hook {
			let rc = format!(
				"_theme_precmd() {{ local s=$?; printf '%s\\n' \"$s\" >> '{}'; \
				 }}\nprecmd_functions+=(_theme_precmd)\n",
				hook_seen.display()
			);
			std::fs::write(fixture.join(".zshrc"), rc).expect("write .zshrc");
		}
		let resume_file = fixture.join("resume.args");
		let argv = vec!["/bin/sh".to_owned(), "-c".to_owned(), "exit 143".to_owned()];
		let encoded = crate::resume::encode_resume_file(&argv).expect("encode");
		std::fs::write(&resume_file, encoded).expect("write resume file");

		let base = [
			("HOME".to_owned(), fixture.to_string_lossy().into_owned()),
			("PATH".to_owned(), "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned()),
			("BASH_SILENCE_DEPRECATION_WARNING".to_owned(), "1".to_owned()),
		];
		let env =
			[(crate::resume::RESUME_FILE_ENV.to_owned(), resume_file.to_string_lossy().into_owned())];
		let mut term = Terminal::spawn_with(
			SpawnOptions {
				program,
				args: &[],
				launcher: &[],
				cwd: &fixture,
				cols: 100,
				rows: 10,
				config: Config::default(),
				shell_integration: ShellIntegration::Enabled,
				base_env: Some(&base),
				env: &env,
				resume: false,
			},
			stencil_thread::Wake::Noop,
		)
		.unwrap_or_else(|e| panic!("spawn {program}: {e}"));

		let deadline = Instant::now() + Duration::from_secs(10);
		let mut started = Vec::new();
		let mut finished = Vec::new();
		while finished.is_empty() && Instant::now() < deadline {
			term.pump();
			for event in term.events() {
				match event {
					crate::Event::CommandStarted { cmdline } => started.push(cmdline),
					crate::Event::CommandFinished { exit_status } => finished.push(exit_status),
					_ => {},
				}
			}
			if finished.is_empty() {
				thread::sleep(Duration::from_millis(20));
			}
		}
		assert!(
			started
				.iter()
				.any(|c| c.contains("/bin/sh") && c.contains("143")),
			"{name}: expected CommandStarted for resumed command, got {started:?}"
		);
		assert_eq!(finished, vec![143], "{name}: expected CommandFinished(143) for resumed command");
		if has_theme_hook {
			let deadline = Instant::now() + Duration::from_secs(5);
			let mut contents = String::new();
			while !contents.lines().any(|l| l == "143") && Instant::now() < deadline {
				term.pump();
				thread::sleep(Duration::from_millis(20));
				contents = std::fs::read_to_string(&hook_seen).unwrap_or_default();
			}
			assert!(
				contents.lines().any(|l| l == "143"),
				"{name}: expected trailing precmd hook to see exit status 143, got {contents:?}"
			);
		}
		let _ = std::fs::remove_dir_all(&fixture);
	}
}
