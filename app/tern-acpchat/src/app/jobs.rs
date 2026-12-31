//! Background commands: following what they write, and stopping them.

use std::{
	fs::File,
	io::{Read as _, Seek as _, SeekFrom},
	time::{Duration, Instant},
};

use stencil_os::process::{self, Signal};

use super::App;
use crate::transcript::now_ms;

/// How often the chat looks at what nothing announces: the output files of
/// background commands, and a retry's countdown.
const TICK: Duration = Duration::from_secs(1);
/// The end of an output file a card shows.
const TAIL: u64 = 16 << 10;

/// The background commands' output files as last read.
#[derive(Default)]
pub(super) struct Jobs {
	/// Each followed command's call and how long its file was.
	seen: Vec<(String, u64)>,
	/// The background commands known by their process alone: call, process id
	/// and birth, by which it stays the same process.
	pids: Vec<(String, u32, u64)>,
	/// When these were looked at.
	at:   Option<Instant>,
}

impl App {
	/// How long the loop may wait for input: a second while a countdown, an
	/// output file, a turn that ends by going quiet or the wait for one the
	/// agent may start moves on without telling, else as long as it takes.
	pub(super) fn tick(&self) -> Option<Duration> {
		let counts = self
			.transcript
			.retrying()
			.is_some_and(|retry| retry.until.is_some());
		let follows = || {
			self
				.transcript
				.jobs()
				.any(|job| job.output_path().is_some() || job.shell_pid().is_some())
		};
		let woken = self
			.prompts
			.turn
			.as_ref()
			.is_some_and(|turn| turn.woken.is_some());
		let awaits =
			self.status.held.is_some() && self.status.left.iter().any(|left| left.since.is_some());
		(counts || woken || awaits || self.screen.git.is_some() || follows()).then_some(TICK)
	}

	/// A second passed ([`App::tick`]).
	pub(super) fn ticked(&mut self) {
		if self.jobs.at.is_some_and(|at| at.elapsed() < TICK) {
			return;
		}
		self.jobs.at = Some(Instant::now());
		self.screen.dirty |= self.transcript.retrying().is_some();
		self.tick_git();
		self.watch_processes();
		let mut seen = std::mem::take(&mut self.jobs.seen);
		let mut fresh = Vec::new();
		seen.retain(|(call, _)| self.transcript.jobs().any(|job| job.id == *call));
		for job in self.transcript.jobs() {
			let Some(path) = job.output_path() else {
				continue;
			};
			let at = seen.iter().position(|(call, _)| *call == job.id);
			let before = at.map_or(0, |at| seen[at].1);
			let Some((len, tail)) = tail(path, before) else {
				continue;
			};
			match at {
				Some(at) => seen[at].1 = len,
				None => seen.push((job.id.clone(), len)),
			}
			fresh.push((job.id.clone(), tail));
		}
		self.jobs.seen = seen;
		for (call, tail) in fresh {
			self.transcript.job_output(&call, tail);
			self.screen.dirty = true;
		}
	}

	/// Ends the commands whose process, all there was to tell by, is gone.
	pub(super) fn watch_processes(&mut self) {
		let pids = &mut self.jobs.pids;
		for job in self.transcript.jobs() {
			if let Some(pid) = job.shell_pid()
				&& !pids.iter().any(|(call, ..)| *call == job.id)
			{
				// One gone already has no birth, and ends right below.
				pids.push((job.id.clone(), pid, process::birth(pid).unwrap_or(0)));
			}
		}
		let gone = pids.extract_if(.., |(_, pid, birth)| process::birth(*pid) != Some(*birth));
		for (call, ..) in gone {
			self.transcript.command_gone(&call, now_ms());
			self.screen.dirty = true;
		}
	}

	/// Whether the user can stop command `call`: one in a terminal Tern runs,
	/// or whose process the agent named. Agents take no request to stop one.
	pub(super) fn stops_job(&self, call: &str) -> bool {
		let client = self.agent.client.as_ref();
		self.jobs.pids.iter().any(|(id, ..)| id == call)
			|| self.transcript.tool(call).is_some_and(|tool| {
				tool.terminals().any(|id| {
					client
						.and_then(|c| c.terminal(id))
						.is_some_and(|t| t.running)
				})
			})
	}

	/// Stops command `call`, when it can be ([`App::stops_job`]).
	pub(super) fn stop_job(&mut self, call: &str) {
		let (Some(tool), Some(client)) = (self.transcript.tool(call), &self.agent.client) else {
			return;
		};
		for id in tool.terminals() {
			client.stop_terminal(id);
		}
		if let Some((_, pid, birth)) = self.jobs.pids.iter().find(|(id, ..)| id == call)
			&& let Err(err) = process::signal_born(*pid, *birth, Signal::Terminate)
		{
			tracing::warn!(pid, %err, "stopping a background command failed");
		}
		self.transcript.job_stopped(call);
	}
}

/// The length of the file at `path` and its last [`TAIL`] bytes, when it isn't
/// `before` long any more.
fn tail(path: &str, before: u64) -> Option<(u64, String)> {
	let mut file = File::open(path).ok()?;
	let len = file.metadata().ok().filter(|meta| meta.is_file())?.len();
	if len == before {
		return None;
	}
	file.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
	let mut bytes = Vec::new();
	file.take(TAIL).read_to_end(&mut bytes).ok()?;
	Some((len, String::from_utf8_lossy_owned(bytes)))
}
