//! A control-mode client of the daemon's own on one tmux session.
//!
//! `tmux -C attach-session -f ignore-size` never sizes the session, hears
//! the raw output of the session's panes and what changes in it, and takes
//! commands.
//!
//! Each command line written answers with exactly one block, `%begin` …
//! `%end` (or `%error`), in the order written; blocks for the client's own
//! commands carry flag 1, the one the attach itself produced does not. So
//! every command sent records what its answer is for ([`Kind`]), and the
//! reader matches answers to that queue first in, first out. Lines outside
//! blocks are notifications: `%output %N data` (octal-escaped) and the
//! changes the daemon refreshes its view on.

use std::{
	collections::VecDeque,
	fmt::Write as _,
	io::{self, Read as _, Write as _},
	process::{Child, Stdio},
	sync::Arc,
	thread::{self, JoinHandle},
	time::{Duration, Instant},
};

use crossbeam_channel::Sender;
use parking_lot::Mutex;

use super::Server;

/// Most bytes one `send-keys -H` command carries.
const SEND_KEYS_CHUNK: usize = 1000;
/// How long a detached client may take to leave before it is killed.
const LEAVE_TIMEOUT: Duration = Duration::from_secs(1);

/// What a command's answer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::daemon) enum Kind {
	/// Nothing: its answer is dropped (`send-keys`, `set-option`,
	/// selections).
	Ignored,
	/// `list-clients`.
	Clients,
	/// `display` of the session's name and status options.
	Session,
	/// `list-windows`.
	Windows,
	/// `list-panes -s`.
	Panes,
}

/// A change in the session the daemon's view depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::daemon) enum Notification {
	/// A window's panes moved or resized (`%layout-change`).
	Layout,
	/// The session's windows changed: added, closed, renamed, another
	/// current (`%window-add`, `%window-close`, `%unlinked-window-close`,
	/// `%window-renamed`, `%session-window-changed`).
	Windows,
	/// A window's active pane changed (`%window-pane-changed`).
	ActivePane,
	/// A pane entered or left a mode such as copy mode
	/// (`%pane-mode-changed`).
	PaneMode,
	/// Clients or sessions changed: a client moved to another session or
	/// left, sessions came, went or were renamed (`%client-session-changed`,
	/// `%session-changed`, `%sessions-changed`, `%session-renamed`,
	/// `%client-detached`).
	Sessions,
}

/// What the control client heard, for the daemon.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::daemon) enum Event {
	/// The answer to a command whose answer is wanted.
	Reply {
		/// What the command was for.
		kind:  Kind,
		/// It succeeded (`%end`, not `%error`).
		ok:    bool,
		/// Its output lines.
		lines: Vec<String>,
	},
	/// A pane's program wrote (its raw pty bytes).
	Output {
		/// The tmux pane (`%N`'s number).
		pane:  u32,
		/// The bytes.
		bytes: Vec<u8>,
	},
	/// The session changed.
	Notify(Notification),
	/// The client ended (`%exit`, or its output closed).
	Exit,
}

/// One line the parser read.
#[derive(Debug, PartialEq, Eq)]
enum Message {
	/// A whole block: whether it answers one of the client's own commands
	/// (flag 1), whether it succeeded, its lines.
	Block {
		/// Flag 1 was set.
		ours:  bool,
		/// `%end` rather than `%error`.
		ok:    bool,
		/// Its output lines.
		lines: Vec<String>,
	},
	/// `%output` or `%extended-output`.
	Output {
		/// The pane.
		pane:  u32,
		/// The decoded bytes.
		bytes: Vec<u8>,
	},
	/// A notification the daemon acts on.
	Notify(Notification),
	/// `%exit`.
	Exit,
}

/// Splits the control client's output into lines and lines into messages.
#[derive(Debug, Default)]
struct Parser {
	/// The start of a line not ended yet.
	partial: Vec<u8>,
	/// The block being read: its flag 1, its lines so far.
	block:   Option<(bool, Vec<String>)>,
}

impl Parser {
	/// Reads `bytes`, appending each message completed to `out`.
	fn feed(&mut self, bytes: &[u8], out: &mut Vec<Message>) {
		let mut rest = bytes;
		while let Some(nl) = rest.iter().position(|&b| b == b'\n') {
			let message = if self.partial.is_empty() {
				self.line(&rest[..nl])
			} else {
				let mut line = std::mem::take(&mut self.partial);
				line.extend_from_slice(&rest[..nl]);
				self.line(&line)
			};
			out.extend(message);
			rest = &rest[nl + 1..];
		}
		self.partial.extend_from_slice(rest);
	}

	/// One whole line (without its newline).
	fn line(&mut self, line: &[u8]) -> Option<Message> {
		let line = line.strip_suffix(b"\r").unwrap_or(line);
		if let Some((ours, lines)) = &mut self.block {
			let end = line.starts_with(b"%end ");
			if end || line.starts_with(b"%error ") {
				let (ours, lines) = (*ours, std::mem::take(lines));
				self.block = None;
				return Some(Message::Block { ours, ok: end, lines });
			}
			lines.push(String::from_utf8_lossy(line).into_owned());
			return None;
		}
		if let Some(rest) = line.strip_prefix(b"%output ") {
			let (pane, data) = split_once(rest, b' ')?;
			let pane = id(pane, b'%')?;
			return Some(Message::Output { pane, bytes: unescape(data) });
		}
		if let Some(rest) = line.strip_prefix(b"%extended-output ") {
			let (pane, rest) = split_once(rest, b' ')?;
			let pane = id(pane, b'%')?;
			let at = rest.windows(3).position(|w| w == b" : ")?;
			return Some(Message::Output { pane, bytes: unescape(&rest[at + 3..]) });
		}
		let (name, args) = split_once(line, b' ').unwrap_or((line, b""));
		let note = match name {
			b"%begin" => {
				let flags = args.split(|&b| b == b' ').nth(2)?;
				let flags: u32 = std::str::from_utf8(flags).ok()?.parse().ok()?;
				self.block = Some((flags & 1 != 0, Vec::new()));
				return None;
			},
			b"%exit" => return Some(Message::Exit),
			b"%layout-change" => Notification::Layout,
			b"%window-add"
			| b"%window-close"
			| b"%unlinked-window-close"
			| b"%window-renamed"
			| b"%session-window-changed" => Notification::Windows,
			b"%window-pane-changed" => Notification::ActivePane,
			b"%pane-mode-changed" => Notification::PaneMode,
			b"%client-session-changed"
			| b"%session-changed"
			| b"%sessions-changed"
			| b"%session-renamed"
			| b"%client-detached" => Notification::Sessions,
			_ => return None,
		};
		Some(Message::Notify(note))
	}
}

/// `bytes` split at the first `sep`.
fn split_once(bytes: &[u8], sep: u8) -> Option<(&[u8], &[u8])> {
	let at = bytes.iter().position(|&b| b == sep)?;
	Some((&bytes[..at], &bytes[at + 1..]))
}

/// The number of a tmux id with `sigil` (`%3`, `@1`, `$0`).
fn id(text: &[u8], sigil: u8) -> Option<u32> {
	std::str::from_utf8(text.strip_prefix(&[sigil])?)
		.ok()?
		.parse()
		.ok()
}

/// `%output` data decoded: each `\ooo` (three octal digits) the byte it
/// names, every other byte as it is (UTF-8 comes through raw).
fn unescape(data: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(data.len());
	let mut i = 0;
	while i < data.len() {
		let b = data[i];
		if b == b'\\'
			&& let Some(digits) = data.get(i + 1..i + 4)
			&& digits.iter().all(|d| (b'0'..=b'7').contains(d))
		{
			let value = digits.iter().fold(0u32, |n, d| n * 8 + u32::from(d - b'0'));
			out.push(u8::try_from(value).unwrap_or(u8::MAX));
			i += 4;
			continue;
		}
		out.push(b);
		i += 1;
	}
	out
}

/// The commands sent and not answered yet, and the writer thread's queue.
struct Queue {
	/// The writer thread's queue (`None` once closed).
	tx:    Option<Sender<Vec<u8>>>,
	/// What each command waiting for its answer was for, oldest first.
	kinds: VecDeque<Kind>,
}

/// Sends commands to a control client: cloneable, never blocks (a thread
/// of its own writes them).
#[derive(Clone)]
pub(in crate::daemon) struct Writer(Arc<Mutex<Queue>>);

impl Writer {
	/// Sends command `line` (one line, no newline), whose answer is for
	/// `kind`; false once the client is closed.
	pub(in crate::daemon) fn command(&self, kind: Kind, line: &str) -> bool {
		let mut queue = self.0.lock();
		let Some(tx) = &queue.tx else {
			return false;
		};
		let mut bytes = Vec::with_capacity(line.len() + 1);
		bytes.extend_from_slice(line.as_bytes());
		bytes.push(b'\n');
		if tx.send(bytes).is_err() {
			return false;
		}
		// Under the lock: the reader pops in the order lines were queued.
		queue.kinds.push_back(kind);
		true
	}

	/// Writes `bytes` to tmux pane `pane`'s pseudoterminal as they are
	/// (`send-keys -H`, past tmux's key tables), in chunks.
	pub(in crate::daemon) fn send_keys(&self, pane: u32, bytes: &[u8]) {
		for chunk in bytes.chunks(SEND_KEYS_CHUNK) {
			let mut line = String::with_capacity(24 + chunk.len() * 3);
			let _ = write!(line, "send-keys -H -t %{pane}");
			for b in chunk {
				let _ = write!(line, " {b:02x}");
			}
			if !self.command(Kind::Ignored, &line) {
				return;
			}
		}
	}

	/// What the oldest command waiting for its answer was for.
	fn answered(&self) -> Option<Kind> {
		self.0.lock().kinds.pop_front()
	}

	/// Sends nothing more: the writer thread writes what is queued and
	/// closes the client's input.
	fn close(&self) {
		self.0.lock().tx = None;
	}
}

/// A control client attached to one session; detached (its input closed,
/// killed when it lingers) when dropped.
pub(in crate::daemon) struct Control {
	/// Its commands.
	writer:  Writer,
	/// The client process.
	child:   Option<Child>,
	/// The thread writing its input.
	writing: Option<JoinHandle<()>>,
}

impl Control {
	/// Attaches to session `$session` of `server`; what it hears goes to
	/// `deliver` in batches (false: nobody listens any more), ending with
	/// [`Event::Exit`].
	///
	/// # Errors
	/// When the client or its threads cannot start.
	pub(in crate::daemon) fn attach(
		server: &Server,
		session: u32,
		deliver: impl Fn(Vec<Event>) -> bool + Send + 'static,
	) -> io::Result<Self> {
		let mut command = server.command();
		command
			.args(["-C", "attach-session", "-f", "ignore-size", "-t"])
			.arg(format!("${session}"))
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::null());
		let mut child = command.spawn()?;
		let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
			let _ = child.kill();
			let _ = child.wait();
			return Err(io::Error::other("tmux control client without pipes"));
		};
		let (tx, rx) = crossbeam_channel::unbounded::<Vec<u8>>();
		let writer = Writer(Arc::new(Mutex::new(Queue { tx: Some(tx), kinds: VecDeque::new() })));
		let writing =
			stencil_thread::Builder::new("tern-daemon-tmux-write", stencil_thread::Qos::User).spawn(
				move || {
					while let Ok(line) = rx.recv() {
						if let Err(error) = stdin.write_all(&line) {
							tracing::debug!(error = %error, "tmux control client stopped reading");
							return;
						}
					}
				},
			);
		let writing = match writing {
			Ok(handle) => handle,
			Err(error) => {
				let _ = child.kill();
				let _ = child.wait();
				return Err(error);
			},
		};
		let answers = writer.clone();
		let reading =
			stencil_thread::Builder::new("tern-daemon-tmux-read", stencil_thread::Qos::User).spawn(
				move || {
					let mut parser = Parser::default();
					let mut buf = vec![0; 64 << 10];
					loop {
						let n = match stdout.read(&mut buf) {
							Ok(0) => break,
							Ok(n) => n,
							Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
							Err(error) => {
								tracing::debug!(error = %error, "cannot read the tmux control client");
								break;
							},
						};
						let mut messages = Vec::new();
						parser.feed(&buf[..n], &mut messages);
						let mut ended = false;
						let events: Vec<Event> = messages
							.into_iter()
							.filter_map(|message| {
								let event = event(message, &answers);
								ended |= event == Some(Event::Exit);
								event
							})
							.collect();
						if (!events.is_empty() && !deliver(events)) || ended {
							return;
						}
					}
					deliver(vec![Event::Exit]);
				},
			);
		if let Err(error) = reading {
			writer.close();
			let _ = child.kill();
			let _ = child.wait();
			return Err(error);
		}
		Ok(Self { writer, child: Some(child), writing: Some(writing) })
	}

	/// Its commands.
	pub(in crate::daemon) const fn writer(&self) -> &Writer {
		&self.writer
	}

	/// Detaches now, as the daemon stops: the commands queued last are
	/// written and the client has left (or was killed) when this returns.
	pub(in crate::daemon) fn leave(&mut self) {
		self.writer.close();
		if let Some(child) = self.child.take() {
			leave(child, self.writing.take());
		}
	}
}

impl Drop for Control {
	fn drop(&mut self) {
		self.writer.close();
		let (Some(child), writing) = (self.child.take(), self.writing.take()) else {
			return;
		};
		// Off the loop.
		let reaped =
			stencil_thread::Builder::new("tern-daemon-tmux-reap", stencil_thread::Qos::Background)
				.spawn(move || leave(child, writing));
		if let Err(error) = reaped {
			tracing::warn!(error = %error, "cannot reap a tmux control client");
		}
	}
}

/// Waits for a closed client's writer to write what was queued, then for
/// the client to end on its closed input; one that lingers is killed.
fn leave(mut child: Child, writing: Option<JoinHandle<()>>) {
	if let Some(writing) = writing {
		let _ = writing.join();
	}
	let deadline = Instant::now() + LEAVE_TIMEOUT;
	loop {
		match child.try_wait() {
			Ok(Some(_)) => return,
			Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
			Ok(None) | Err(_) => break,
		}
	}
	tracing::debug!("tmux control client lingered; killing it");
	let _ = child.kill();
	let _ = child.wait();
}

/// What `message` tells the daemon: a block answering one of the client's
/// commands becomes the reply its [`Kind`] wanted (none for
/// [`Kind::Ignored`] and the attach's own block).
fn event(message: Message, answers: &Writer) -> Option<Event> {
	Some(match message {
		Message::Block { ours: false, .. } => return None,
		Message::Block { ours: true, ok, lines } => {
			let kind = answers.answered().unwrap_or_else(|| {
				tracing::warn!("tmux answered a command it was not sent");
				Kind::Ignored
			});
			if kind == Kind::Ignored {
				if !ok {
					tracing::debug!(error = %lines.join(" "), "tmux refused a command");
				}
				return None;
			}
			Event::Reply { kind, ok, lines }
		},
		Message::Output { pane, bytes } => Event::Output { pane, bytes },
		Message::Notify(note) => Event::Notify(note),
		Message::Exit => Event::Exit,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parse(chunks: &[&[u8]]) -> Vec<Message> {
		let mut parser = Parser::default();
		let mut out = Vec::new();
		for chunk in chunks {
			parser.feed(chunk, &mut out);
		}
		out
	}

	fn output(pane: u32, bytes: &[u8]) -> Message {
		Message::Output { pane, bytes: bytes.to_vec() }
	}

	#[test]
	fn output_is_unescaped_and_utf8_passes_through() {
		let line = "%output %3 a\\033_tsp;q;{}\\033\\134 é\\015\\012\n".as_bytes();
		assert_eq!(parse(&[line]), vec![output(3, "a\x1b_tsp;q;{}\x1b\\ é\r\n".as_bytes())]);
		assert_eq!(
			parse(&[b"%output %1 \\9x\\12 \\\n"]),
			vec![output(1, b"\\9x\\12 \\")],
			"a backslash without three octal digits stays"
		);
		assert_eq!(parse(&[b"%extended-output %7 12 : hi\\040there\n"]), vec![output(
			7,
			b"hi there"
		)]);
	}

	#[test]
	fn lines_split_across_reads_are_joined() {
		assert_eq!(parse(&[b"%outp", b"ut %2 ab", b"c\r\n%output %2 d", b"\n%layout-"]), vec![
			output(2, b"abc"),
			output(2, b"d")
		]);
	}

	#[test]
	fn blocks_are_ours_only_with_flag_one() {
		let read = parse(&[
			b"%begin 1 10 0\n%end 1 10 0\n",
			b"%begin 2 11 1\n17\t$0\t80\t24\n%output %1 x\n%end 2 11 1\n",
			b"%begin 3 12 1\nno such session\n%error 3 12 1\n",
		]);
		assert_eq!(read, vec![
			Message::Block { ours: false, ok: true, lines: vec![] },
			Message::Block {
				ours:  true,
				ok:    true,
				lines: vec![String::from("17\t$0\t80\t24"), String::from("%output %1 x")],
			},
			Message::Block { ours: true, ok: false, lines: vec![String::from("no such session")] },
		]);
	}

	#[test]
	fn notifications_map_to_what_changed() {
		let read = parse(&[
			b"%layout-change @0 b25d,80x24,0,0,1 b25d,80x24,0,0,1 *\n",
			b"%window-add @1\n%window-renamed @1 logs\n%session-window-changed $0 @1\n",
			b"%window-pane-changed @0 %3\n%pane-mode-changed %3\n",
			b"%client-session-changed /dev/ttys003 $1 work\n%sessions-changed\n",
			b"%message hello\n%pause %3\n%exit\n",
		]);
		let n = Message::Notify;
		assert_eq!(read, vec![
			n(Notification::Layout),
			n(Notification::Windows),
			n(Notification::Windows),
			n(Notification::Windows),
			n(Notification::ActivePane),
			n(Notification::PaneMode),
			n(Notification::Sessions),
			n(Notification::Sessions),
			Message::Exit,
		]);
	}

	#[test]
	fn answers_are_matched_to_commands_in_order_and_ignored_ones_dropped() {
		let (tx, _rx) = crossbeam_channel::unbounded();
		let writer = Writer(Arc::new(Mutex::new(Queue { tx: Some(tx), kinds: VecDeque::new() })));
		assert!(writer.command(Kind::Clients, "list-clients"));
		writer.send_keys(3, &[0x1b; 1500]);
		assert!(writer.command(Kind::Panes, "list-panes"));
		let block = |ok| Message::Block { ours: true, ok, lines: vec![] };
		let reply = |kind| Some(Event::Reply { kind, ok: true, lines: vec![] });
		assert_eq!(event(Message::Block { ours: false, ok: true, lines: vec![] }, &writer), None);
		assert_eq!(event(block(true), &writer), reply(Kind::Clients));
		assert_eq!(event(block(true), &writer), None, "the first send-keys chunk");
		assert_eq!(event(block(false), &writer), None, "the second, refused");
		assert_eq!(event(block(true), &writer), reply(Kind::Panes));
	}
}
