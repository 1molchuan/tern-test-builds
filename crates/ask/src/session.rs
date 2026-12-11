//! In-pane session handle ([`AskSession`]) for embedding `?` Ask directly
//! inside Tern's native UI without a subprocess, `/dev/fd/3`, or temporary
//! output files.

use std::{fmt, time::Instant};

use crate::{
	Error, Request, hear,
	omp::Omp,
	start,
	transcript::{Ask, End, Entry, Live, Phase, Proposal},
	view::{self, Status},
};

/// A live in-pane Ask session driving `omp --mode rpc` directly.
///
/// The UI thread creates a session with [`AskSession::start`], receives wakeup
/// notifications whenever `omp` emits a frame, calls [`AskSession::poll`] to
/// fold incoming frames into the transcript, and renders [`Self::entries`],
/// [`Self::live`], and [`Self::phase`]. User actions drive the exchange via
/// [`Self::submit`], [`Self::accept`], and [`Self::dismiss`].
///
/// Dropping the session kills the underlying `omp` child process if it is
/// still running.
pub struct AskSession {
	/// Transcript and state machine folded from omp frames and user turns.
	ask: Ask,
	/// Running `omp --mode rpc` child; dropped as soon as the exchange ends.
	omp: Option<Omp>,
}

impl fmt::Debug for AskSession {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("AskSession")
			.field("ask", &self.ask)
			.field("running", &self.omp.is_some())
			.finish()
	}
}

impl AskSession {
	/// Starts an in-pane Ask session for `request`.
	///
	/// Spawns `omp --mode rpc` with the read-only file tools plus `docs` and
	/// `drive`, calling `wake` from the reader thread whenever `omp` emits a
	/// frame or exits so the UI can schedule a [`Self::poll`].
	///
	/// If `request.question` (trimmed) is non-empty, the initial prompt is sent
	/// immediately and the session enters [`Phase::Working`]. Otherwise it
	/// waits in [`Phase::Prompting`] until [`Self::submit`] supplies the
	/// question.
	///
	/// # Errors
	/// Returns [`Error::Start`] when `request.omp` is `None` or the `omp`
	/// process (or its reader threads) cannot be spawned.
	pub fn start(
		mut request: Request,
		wake: impl Fn() + Send + Sync + 'static,
	) -> Result<Self, Error> {
		let mut omp = start(&mut request, wake).map_err(Error::Start)?;
		let mut ask = Ask::new();
		let question = request.question.trim();
		if !question.is_empty() {
			omp.send(&ask.prompt(question, false));
		}
		Ok(Self { ask, omp: Some(omp) })
	}

	/// Drains any pending frames from `omp` without blocking, advances the
	/// transcript state, and sends any automatic host-tool replies (`docs`,
	/// invalid `drive` feedback, cancelled extension dialogs) back to `omp`.
	///
	/// Returns `true` if at least one frame or termination event changed
	/// session state.
	pub fn poll(&mut self) -> bool {
		let mut changed = false;
		let mut disconnected = false;
		if let Some(omp) = &mut self.omp {
			loop {
				match omp.said().try_recv() {
					Ok(said) => {
						hear(&mut self.ask, omp, said);
						changed = true;
					},
					Err(flume::TryRecvError::Empty) => break,
					Err(flume::TryRecvError::Disconnected) => {
						disconnected = true;
						break;
					},
				}
			}
		}
		if disconnected && !self.ask.over() {
			self.ask.fail(stencil_i18n::tr!("error.stopped"));
			changed = true;
		}
		if self.ask.over() {
			self.omp = None;
		}
		changed
	}

	/// Submits user input for the current phase:
	/// - [`Phase::Prompting`]: sends the initial question (non-empty).
	/// - [`Phase::Answering`]: answers omp's clarifying question (non-empty).
	/// - [`Phase::Deciding`]: requests a revision to the proposed command
	///   (non-empty), or accepts it when `text` is blank.
	pub fn submit(&mut self, text: &str) {
		if let Some(frame) = self.ask.submit(text)
			&& let Some(omp) = &mut self.omp
		{
			omp.send(&frame);
		}
		if self.ask.over() {
			self.omp = None;
		}
	}

	/// Accepts the currently open command proposal, transitioning the session
	/// to [`Phase::Over`] with [`End::Used`], stopping `omp`, and returning the
	/// accepted command line.
	///
	/// Returns `None` if the session is not currently in [`Phase::Deciding`].
	pub fn accept(&mut self) -> Option<String> {
		if !matches!(self.ask.phase, Phase::Deciding { .. }) {
			return None;
		}
		self.ask.submit("");
		self.omp = None;
		match &self.ask.phase {
			Phase::Over(End::Used(command)) => Some(command.clone()),
			_ => None,
		}
	}

	/// Cancels and stops the session cleanly, killing `omp` if still running.
	///
	/// If the exchange is not already over, it transitions to
	/// [`Phase::Over`] with [`End::Dismissed`].
	pub fn dismiss(&mut self) {
		if !self.ask.over() {
			self.ask.dismiss();
		}
		self.omp = None;
	}

	/// The current phase of the exchange.
	#[must_use]
	pub const fn phase(&self) -> &Phase {
		&self.ask.phase
	}

	/// The permanent transcript entries, in chronological order.
	#[must_use]
	pub fn entries(&self) -> &[Entry] {
		&self.ask.entries
	}

	/// Live streaming state (reasoning, text, tool steps) for the current
	/// stretch of work.
	#[must_use]
	pub const fn live(&self) -> &Live {
		&self.ask.live
	}

	/// Summary of what `omp` is currently doing while [`Phase::Working`].
	#[must_use]
	pub fn status(&self) -> Status<'_> {
		view::status(&self.ask.live)
	}

	/// The model name reported by `omp`, once its first assistant message
	/// arrives.
	#[must_use]
	pub fn model(&self) -> Option<&str> {
		self.ask.model.as_deref()
	}

	/// When the current stretch of work began.
	#[must_use]
	pub const fn since(&self) -> Instant {
		self.ask.since
	}

	/// The currently open proposal while in [`Phase::Deciding`].
	#[must_use]
	pub fn proposal(&self) -> Option<&Proposal> {
		match self.ask.phase {
			Phase::Deciding { at, .. } => match self.ask.entries.get(at) {
				Some(Entry::Proposal(proposal)) => Some(proposal),
				_ => None,
			},
			_ => None,
		}
	}

	/// The currently open clarifying question while in [`Phase::Answering`].
	#[must_use]
	pub fn question(&self) -> Option<&str> {
		if !matches!(self.ask.phase, Phase::Answering { .. }) {
			return None;
		}
		self.ask.entries.iter().rev().find_map(|entry| match entry {
			Entry::Asked(question) => Some(question.as_str()),
			_ => None,
		})
	}

	/// How the exchange ended, once [`Self::is_done`] is `true`.
	#[must_use]
	pub const fn end(&self) -> Option<&End> {
		match &self.ask.phase {
			Phase::Over(end) => Some(end),
			_ => None,
		}
	}

	/// Whether the exchange has finished (`Phase::Over(_)`).
	#[must_use]
	pub const fn is_done(&self) -> bool {
		self.ask.over()
	}
}

#[cfg(test)]
mod tests {
	use std::{
		path::PathBuf,
		process::Command,
		sync::{
			Arc,
			atomic::{AtomicUsize, Ordering},
		},
		time::{Duration, Instant},
	};

	use super::*;
	use crate::{MODEL, THINKING, transcript::Verdict};

	fn base_request(omp: Option<Command>, question: &str) -> Request {
		Request {
			question: question.to_owned(),
			omp,
			model: MODEL.to_owned(),
			thinking: THINKING.to_owned(),
			shell: Some("zsh".to_owned()),
			last: None,
			status: None,
			cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
			out: None,
		}
	}

	#[test]
	fn start_without_omp_errors() {
		let err = AskSession::start(base_request(None, "list files"), || {})
			.expect_err("missing omp should fail");
		assert!(matches!(err, Error::Start(_)));
	}

	#[cfg(unix)]
	fn wait_until(session: &mut AskSession, mut pred: impl FnMut(&AskSession) -> bool) {
		let deadline = Instant::now() + Duration::from_secs(5);
		while Instant::now() < deadline {
			session.poll();
			if pred(session) {
				return;
			}
			std::thread::sleep(Duration::from_millis(10));
		}
		panic!("timed out waiting for session state; phase={:?}", session.phase());
	}

	#[cfg(unix)]
	#[test]
	fn full_lifecycle_prompt_ask_propose_revise_accept() {
		// Mock `omp --mode rpc`: consumes set_host_tools, set_event_filter,
		// prompt, then asks a clarifying question, reads the answer, proposes a
		// command, reads a revision, and proposes the revised command.
		let script = r#"
read -r _tools
read -r _filter
read -r _prompt
printf '%s\n' '{"type":"message_start","message":{"role":"assistant","model":"mock-smol"}}'
printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"checking dir"}}'
printf '%s\n' '{"type":"host_tool_call","id":"c1","toolName":"drive","arguments":{"action":"ask","text":"Include hidden files?"}}'
read -r answer
case "$answer" in
  *yes*)
    printf '%s\n' '{"type":"host_tool_call","id":"c2","toolName":"drive","arguments":{"action":"propose","text":"List all files","command":"ls -la"}}'
    ;;
  *)
    printf '%s\n' '{"type":"host_tool_call","id":"c2","toolName":"drive","arguments":{"action":"propose","text":"List files","command":"ls -l"}}'
    ;;
esac
read -r revision
case "$revision" in
  *sort*)
    printf '%s\n' '{"type":"host_tool_call","id":"c3","toolName":"drive","arguments":{"action":"propose","text":"List all files sorted by size","command":"ls -laS"}}'
    ;;
esac
sleep 5
"#;
		let mut cmd = Command::new("/bin/sh");
		cmd.args(["-c", script, "--"]);

		let wakes = Arc::new(AtomicUsize::new(0));
		let wakes_cb = Arc::clone(&wakes);
		let mut session = AskSession::start(base_request(Some(cmd), ""), move || {
			wakes_cb.fetch_add(1, Ordering::Relaxed);
		})
		.expect("session starts");

		assert_eq!(session.phase(), &Phase::Prompting);
		assert!(!session.is_done());
		assert_eq!(session.accept(), None);

		session.submit("list files here");
		assert_eq!(session.phase(), &Phase::Working);
		assert_eq!(session.entries(), &[Entry::Prompt("list files here".into())]);

		wait_until(&mut session, |s| matches!(s.phase(), Phase::Answering { .. }));
		assert!(wakes.load(Ordering::Relaxed) >= 3);
		assert_eq!(session.model(), Some("mock-smol"));
		assert_eq!(session.live().thought, "checking dir");
		assert_eq!(session.question(), Some("Include hidden files?"));
		assert_eq!(session.proposal(), None);

		session.submit("yes");
		assert_eq!(session.phase(), &Phase::Working);

		wait_until(&mut session, |s| matches!(s.phase(), Phase::Deciding { .. }));
		let first = session.proposal().expect("first proposal");
		assert_eq!(first.command, "ls -la");
		assert_eq!(first.state, Verdict::Open);

		session.submit("sort by size");
		assert_eq!(session.phase(), &Phase::Working);

		wait_until(&mut session, |s| matches!(s.phase(), Phase::Deciding { .. }));
		let second = session.proposal().expect("revised proposal");
		assert_eq!(second.command, "ls -laS");

		let accepted = session.accept().expect("accepts proposal");
		assert_eq!(accepted, "ls -laS");
		assert!(session.is_done());
		assert_eq!(session.end(), Some(&End::Used("ls -laS".into())));
		assert!(!session.poll(), "polling a finished session reports no changes");
	}

	#[cfg(unix)]
	#[test]
	fn dismiss_stops_running_session_and_is_idempotent() {
		let mut cmd = Command::new("/bin/sh");
		cmd.args(["-c", "sleep 30", "--"]);

		let mut session =
			AskSession::start(base_request(Some(cmd), "find big files"), || {}).expect("starts");
		assert_eq!(session.phase(), &Phase::Working);

		session.dismiss();
		assert!(session.is_done());
		assert_eq!(session.end(), Some(&End::Dismissed));
		assert_eq!(session.entries(), &[Entry::Stopped]);

		// Calling dismiss again does not duplicate Stopped or change end.
		session.dismiss();
		assert_eq!(session.entries(), &[Entry::Stopped]);
		assert_eq!(session.end(), Some(&End::Dismissed));
	}
}
