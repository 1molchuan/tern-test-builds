//! One kick off, on its own thread.
//!
//! It packs the checkout, starts a machine, installs Tern on it, connects,
//! uploads the job and runs
//! `tern kickoff apply` there, reporting each [`Step`] and ending in
//! [`Event::Ready`], [`Event::Failed`] or [`Event::Canceled`] (the
//! [`crate::update::Updater`] pattern: a crossbeam channel of events and a
//! wake).
//!
//! The job owns the machine it created until the window takes it over at
//! `Ready`: it heartbeats it every minute from creation on, and releases
//! it when it fails or is canceled first. Apply's end is heard on an event
//! feed rather than with [`Client::wait`]: a timed-out wait leaves its
//! waiter on the daemon, while the feed is looked at every second beside
//! the cancel flag and the heartbeat.

use std::{
	env, fs,
	io::{self, Read},
	path::{Path, PathBuf},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender};
use stencil_term::CaptureFormat;
use stencil_window::Wake;

use super::{
	BUNDLE, JOB_DIR, MACHINE_TARGET, MACHINE_TERN, MANIFEST, NEEDS_HISTORY, TOKEN, WORK_WINDOW,
	capture::Capture,
	cloud::{self, Build, CloudError, Machine, MachineState},
	github,
	manifest::Manifest,
	project_name,
};
use crate::{
	account::Access,
	daemon::{
		client::{Client, EventFeed, Update, Welcome},
		remote::{self, ConnectError, HostSpec, Options},
		wire::{self, Events, Spawn},
	},
	device,
	settings::cloud::MachineSize,
	update,
};

/// Environment variable naming the Tern archive a machine installs instead
/// of the build service's newest [`MACHINE_TARGET`] build (development;
/// with [`BUILD_SHA256_ENV`]).
pub const BUILD_URL_ENV: &str = "TERN_KICKOFF_BUILD_URL";

/// Environment variable with the SHA-256 (hex) of [`BUILD_URL_ENV`]'s
/// archive.
pub const BUILD_SHA256_ENV: &str = "TERN_KICKOFF_BUILD_SHA256";

/// How often the job heartbeats its machine at most, from creation on.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(60);

/// How often a waiting job looks at the cancel flag.
const TICK: Duration = Duration::from_secs(1);

/// How often a starting machine is asked for its state.
const START_POLL: Duration = Duration::from_secs(2);

/// How long a machine gets to start.
const START_LIMIT: Duration = Duration::from_mins(10);

/// How long one connection attempt may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a fresh machine may stay unreachable (its relay reaches the
/// pkarr server with a lag).
const CONNECT_LIMIT: Duration = Duration::from_secs(90);

/// The apply pane's columns.
const APPLY_COLS: u16 = 120;

/// The apply pane's rows.
const APPLY_ROWS: u16 = 40;

/// How many lines of a failed apply's output the warning keeps.
const WARNING_LINES: usize = 20;

/// What to kick off and how.
#[derive(Clone, Debug)]
pub struct Order {
	/// The checkout's root.
	pub root:    PathBuf,
	/// The machine's size.
	pub size:    MachineSize,
	/// Globs of ignored files that travel too.
	pub include: Vec<String>,
	/// Whether the GitHub token goes along.
	pub github:  bool,
	/// The git executable the capture runs.
	pub git:     stencil_git::GitConfig,
}

/// Where a job stands, as the window shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
	/// Capturing the checkout.
	Packing,
	/// Creating the machine and waiting for it to run.
	Starting,
	/// Installing Tern on the machine.
	Installing,
	/// Connecting to the machine's session daemon.
	Connecting,
	/// Sending the bundle: bytes so far of the bundle's size.
	Uploading {
		/// Bytes sent.
		sent:  u64,
		/// The bundle's size.
		total: u64,
	},
	/// `tern kickoff apply` runs; its last output line.
	SettingUp(String),
}

/// A machine ready for the window to attach.
#[derive(Clone, Debug)]
pub struct Ready {
	/// The machine, running with its endpoint id.
	pub machine:     Machine,
	/// The host to add: the endpoint id as a [`HostSpec`] string.
	pub address:     String,
	/// `~/<name>` once apply rebuilt the checkout there; `None` when it
	/// failed (`warning` says why).
	pub dir:         Option<String>,
	/// Apply's last lines when it failed.
	pub warning:     Option<String>,
	/// Whether a GitHub token went along.
	pub github_sent: bool,
}

/// What the job reports.
#[derive(Clone, Debug)]
pub enum Event {
	/// Progress.
	Step(Step),
	/// Done: the machine is the window's.
	Ready(Box<Ready>),
	/// Stopped with this message; a machine it created is released.
	Failed(String),
	/// Stopped on [`Job::cancel`]; a machine it created is released.
	Canceled,
}

/// A kick off under way: a thread reporting [`Event`]s and waking the
/// window. Dropping it cancels.
#[derive(Debug)]
pub struct Job {
	/// The project's name on the machine.
	name:   String,
	/// Set to stop.
	cancel: Arc<AtomicBool>,
	/// What the thread reports.
	events: Receiver<Event>,
}

impl Job {
	/// Starts `order`'s kick off: `access` gets the account's tokens, `wake`
	/// wakes the window at every event.
	///
	/// # Errors
	/// The thread could not start.
	pub fn start(order: Order, access: Access, wake: Wake) -> io::Result<Self> {
		let name = project_name(&order.root);
		let cancel = Arc::new(AtomicBool::new(false));
		let (tx, events) = crossbeam_channel::unbounded();
		let (flag, project) = (Arc::clone(&cancel), name.clone());
		thread::Builder::new()
			.name(String::from("tern-kickoff"))
			.spawn(move || run(order, &project, &access, &flag, &tx, &wake))?;
		Ok(Self { name, cancel, events })
	}

	/// The project's name on the machine (`~/<name>`, the session's name).
	pub fn name(&self) -> &str {
		&self.name
	}

	/// Stops the job at its next look (within a second); a machine it
	/// created is released, and [`Event::Canceled`] follows.
	pub fn cancel(&self) {
		self.cancel.store(true, Ordering::Relaxed);
	}

	/// The events reported since the last poll.
	pub fn poll(&self) -> Vec<Event> {
		let mut events = Vec::new();
		while let Ok(event) = self.events.try_recv() {
			events.push(event);
		}
		events
	}
}

impl Drop for Job {
	fn drop(&mut self) {
		self.cancel();
	}
}

/// Why the job stopped short of `Ready`.
enum Halt {
	/// The cancel flag was set.
	Canceled,
	/// A step failed with this message.
	Failed(String),
}

impl From<String> for Halt {
	fn from(why: String) -> Self {
		Self::Failed(why)
	}
}

impl From<CloudError> for Halt {
	fn from(error: CloudError) -> Self {
		Self::Failed(error.to_string())
	}
}

/// What every wait looks at: the cancel flag, and the machine's heartbeat
/// once there is one.
struct Watch<'a> {
	/// The broker.
	cloud:   &'a cloud::Client,
	/// Set by [`Job::cancel`].
	cancel:  &'a AtomicBool,
	/// The machine created so far.
	machine: Option<String>,
	/// When the machine was last heartbeated (or created).
	beat:    Instant,
}

impl Watch<'_> {
	/// The machine `id` exists from now on: heartbeat it, release it on a
	/// halt.
	fn created(&mut self, id: &str) {
		self.machine = Some(id.to_owned());
		self.beat = Instant::now();
	}

	/// Whether [`Job::cancel`] was called.
	fn canceled(&self) -> bool {
		self.cancel.load(Ordering::Relaxed)
	}

	/// Stops on the cancel flag; heartbeats the machine when
	/// [`HEARTBEAT_EVERY`] passed (a failed heartbeat is logged: the next
	/// request to the broker reports what is wrong).
	fn check(&mut self) -> Result<(), Halt> {
		if self.canceled() {
			return Err(Halt::Canceled);
		}
		if let Some(id) = &self.machine
			&& self.beat.elapsed() >= HEARTBEAT_EVERY
		{
			self.beat = Instant::now();
			if let Err(error) = self.cloud.heartbeat(id) {
				tracing::debug!(machine = %id, error = %error, "kickoff heartbeat failed");
			}
		}
		Ok(())
	}

	/// Waits `time`, looking every [`TICK`] ([`Watch::check`]).
	fn wait(&mut self, time: Duration) -> Result<(), Halt> {
		let until = Instant::now() + time;
		loop {
			self.check()?;
			let left = until.saturating_duration_since(Instant::now());
			if left.is_zero() {
				return Ok(());
			}
			thread::sleep(left.min(TICK));
		}
	}
}

/// A source whose every read looks at the watch first, so a long upload
/// stops when the job is canceled (as an upload error).
struct Watched<'a, 'w, R> {
	/// The bytes.
	inner: R,
	/// What stops the upload.
	watch: &'a mut Watch<'w>,
}

impl<R: Read> Read for Watched<'_, '_, R> {
	fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
		// Not `Interrupted`: the client's chunk filler retries that kind.
		self
			.watch
			.check()
			.map_err(|_| io::Error::other("the kick off was canceled"))?;
		self.inner.read(buf)
	}
}

/// The job thread: runs the kick off and reports how it ended, releasing
/// the machine it created when it did not end in `Ready`.
fn run(
	order: Order,
	name: &str,
	access: &Access,
	cancel: &AtomicBool,
	events: &Sender<Event>,
	wake: &Wake,
) {
	let _span = tracing::info_span!("kickoff", name).entered();
	let mut last = None;
	let mut emit = |event: Event| {
		if let Event::Step(step) = &event {
			if last.as_ref() == Some(step) {
				return;
			}
			last = Some(step.clone());
		}
		if events.send(event).is_ok() {
			wake();
		}
	};
	let cloud = cloud::Client::new(access.clone());
	let mut watch = Watch { cloud: &cloud, cancel, machine: None, beat: Instant::now() };
	match kick(order, name, access, &cloud, &mut watch, &mut emit) {
		Ok(ready) => {
			tracing::info!(machine = %ready.machine.id, dir = ?ready.dir, "kicked off");
			emit(Event::Ready(Box::new(ready)));
		},
		Err(halt) => {
			if let Some(id) = &watch.machine
				&& let Err(error) = cloud.release(id)
			{
				tracing::warn!(machine = %id, error = %error, "cannot release the kickoff machine");
			}
			emit(match halt {
				Halt::Canceled => {
					tracing::info!("kick off canceled");
					Event::Canceled
				},
				Halt::Failed(why) => {
					tracing::warn!(error = %why, "kick off failed");
					Event::Failed(why)
				},
			});
		},
	}
}

/// The kick off, step by step; what the window attaches to.
fn kick(
	order: Order,
	name: &str,
	access: &Access,
	cloud: &cloud::Client,
	watch: &mut Watch<'_>,
	emit: &mut impl FnMut(Event),
) -> Result<Ready, Halt> {
	// 1. Packing: the checkout as git objects, the token, this device's key.
	emit(Event::Step(Step::Packing));
	let mut capture = Capture::new(&order.root, &order.include, order.git)?;
	let bundle = capture.bundle(false)?;
	watch.check()?;
	let token = if order.github { github::token() } else { None };
	capture.manifest.github = token.is_some();
	let key = device::key(&stencil_window::secrets())
		.map_err(|error| format!("This device's key is unavailable: {error}"))?;
	let key_line = device::public_line(&key);
	watch.check()?;

	// 2. Starting: a machine, running.
	emit(Event::Step(Step::Starting));
	let machine = cloud.create(name, order.size)?;
	watch.created(&machine.id);
	let machine = started(cloud, machine, watch)?;

	// 3. Installing: Tern and this device's key on the machine.
	emit(Event::Step(Step::Installing));
	let build = build(access)?;
	watch.check()?;
	let machine = cloud.bootstrap(&machine.id, &key_line, &build)?;
	watch.check()?;

	// 4. Connecting: to its session daemon, by endpoint id.
	emit(Event::Step(Step::Connecting));
	let endpoint = machine
		.endpoint_id
		.as_deref()
		.ok_or_else(|| String::from("The machine has no endpoint id"))?;
	let spec: HostSpec = endpoint
		.parse()
		.map_err(|error| format!("The machine's endpoint id is unusable: {error}"))?;
	let (client, welcome) = connect(&spec, watch)?;
	if welcome.version < wire::PUT {
		return Err(Halt::Failed(format!(
			"This machine runs Tern protocol {}; kick off needs {} or later",
			welcome.version,
			wire::PUT
		)));
	}

	// 5. Uploading: the job directory.
	let job = format!("{JOB_DIR}/{}", machine.id);
	upload_job(&client, &job, token.as_deref(), &bundle, &capture.manifest, watch, emit)?;

	// 6. Setting up: `tern kickoff apply` in a hidden pane, once more with
	// the full history when the thin bundle could not be applied.
	let feed = client.subscribe(Events::PANE_EXITED);
	let mut attempt = 0;
	let (dir, warning) = loop {
		let pane = welcome.ids + attempt;
		client.start(Spawn {
			pane,
			cwd: String::from("~"),
			program: String::from(MACHINE_TERN),
			args: vec![String::from("kickoff"), String::from("apply"), job.clone()],
			cols: APPLY_COLS,
			rows: APPLY_ROWS,
			theme: None,
			keep_open: true,
			prompt: None,
			plugin: None,
			limits: None,
		});
		let status = applied(&client, &feed, pane, watch, emit)?;
		if attempt == 0 && status == i32::from(NEEDS_HISTORY) {
			client.kill(pane);
			tracing::info!("thin bundle not applicable; sending the full history");
			let bundle = capture.bundle(true)?;
			upload_job(&client, &job, None, &bundle, &capture.manifest, watch, emit)?;
			attempt = 1;
			continue;
		}
		let outcome = if status == 0 {
			(Some(format!("~/{name}")), None)
		} else {
			let what = stencil_term::Capture { scrollback: true, surfaces: false };
			let output = client
				.capture(pane, CaptureFormat::Text, what)
				.unwrap_or_default();
			let lines = tail(&output, WARNING_LINES);
			let warning = if lines.is_empty() {
				format!("tern kickoff apply exited with status {status}")
			} else {
				lines
			};
			(None, Some(warning))
		};
		client.kill(pane);
		break outcome;
	};
	client.detach();
	Ok(Ready { machine, address: spec.to_string(), dir, warning, github_sent: token.is_some() })
}

/// Polls `machine` every [`START_POLL`] until it runs.
///
/// # Errors
/// It was released (with its error), or [`START_LIMIT`] passed.
fn started(
	cloud: &cloud::Client,
	mut machine: Machine,
	watch: &mut Watch<'_>,
) -> Result<Machine, Halt> {
	let deadline = Instant::now() + START_LIMIT;
	loop {
		match machine.state {
			MachineState::Running => return Ok(machine),
			MachineState::Released => {
				return Err(Halt::Failed(
					machine
						.error
						.unwrap_or_else(|| String::from("The machine was released before it started")),
				));
			},
			MachineState::Provisioning => {},
		}
		if Instant::now() >= deadline {
			return Err(Halt::Failed(String::from("The machine did not start")));
		}
		watch.wait(START_POLL)?;
		machine = cloud.get(&machine.id)?;
	}
}

/// The Tern archive the machine installs: the development override, else
/// the build service's newest [`MACHINE_TARGET`] build.
fn build(access: &Access) -> Result<Build, String> {
	if let Some(build) = overridden(env::var(BUILD_URL_ENV).ok(), env::var(BUILD_SHA256_ENV).ok()) {
		return Ok(build);
	}
	let offer = update::newest(access, MACHINE_TARGET)?;
	Ok(Build { url: offer.download, sha256: offer.sha256 })
}

/// [`BUILD_URL_ENV`] and [`BUILD_SHA256_ENV`] as a build, when both are
/// set (`tern remote setup` installs it too).
pub(crate) fn overridden(url: Option<String>, sha256: Option<String>) -> Option<Build> {
	let (url, sha256) = (url?, sha256?);
	(!url.is_empty() && !sha256.is_empty()).then_some(Build { url, sha256 })
}

/// Connects to `spec` as the job's own window ([`WORK_WINDOW`]), trying
/// again while the host is unreachable until [`CONNECT_LIMIT`] passes.
///
/// # Errors
/// Any other [`ConnectError`], or the host still unreachable.
fn connect(spec: &HostSpec, watch: &mut Watch<'_>) -> Result<(Client, Welcome), Halt> {
	let options =
		Options { window: String::from(WORK_WINDOW), timeout: CONNECT_TIMEOUT, ..Options::default() };
	let deadline = Instant::now() + CONNECT_LIMIT;
	loop {
		watch.check()?;
		match remote::connect_with(spec, &options) {
			Ok(connected) => return Ok(connected),
			Err(ConnectError::Unreachable(why)) if Instant::now() < deadline => {
				tracing::debug!(error = %why, "kickoff machine not reachable yet");
				watch.wait(TICK)?;
			},
			Err(error) => return Err(Halt::Failed(error.to_string())),
		}
	}
}

/// Uploads the job into `dir` on the machine: the token when there is one,
/// the bundle at `path` (reporting [`Step::Uploading`]), then the manifest,
/// which apply reads first.
fn upload_job(
	client: &Client,
	dir: &str,
	token: Option<&str>,
	bundle: &Path,
	manifest: &Manifest,
	watch: &mut Watch<'_>,
	emit: &mut impl FnMut(Event),
) -> Result<(), Halt> {
	let file = fs::File::open(bundle).map_err(|error| format!("Cannot read the bundle: {error}"))?;
	let total = file
		.metadata()
		.map_err(|error| format!("Cannot read the bundle: {error}"))?
		.len();
	emit(Event::Step(Step::Uploading { sent: 0, total }));
	if let Some(token) = token {
		send(client, dir, TOKEN, token.as_bytes(), watch, &mut |_: u64| {})?;
	}
	send(client, dir, BUNDLE, file, watch, &mut |sent| {
		emit(Event::Step(Step::Uploading { sent, total }));
	})?;
	let json = serde_json::to_vec_pretty(manifest)
		.map_err(|error| format!("Cannot encode the manifest: {error}"))?;
	send(client, dir, MANIFEST, json.as_slice(), watch, &mut |_: u64| {})
}

/// Copies `source` to `<dir>/<file>` on the machine, looking at `watch`
/// between chunks; `progress` hears the bytes sent.
fn send(
	client: &Client,
	dir: &str,
	file: &str,
	source: impl Read,
	watch: &mut Watch<'_>,
	progress: &mut dyn FnMut(u64),
) -> Result<(), Halt> {
	let path = format!("{dir}/{file}");
	let mut source = Watched { inner: source, watch: &mut *watch };
	match client.upload(&path, &mut source, progress) {
		Ok(_) => Ok(()),
		Err(_) if watch.canceled() => Err(Halt::Canceled),
		Err(error) => Err(Halt::Failed(format!("Uploading {file} to the machine failed: {error}"))),
	}
}

/// Waits for pane `pane`'s `tern kickoff apply` to exit, reporting its last
/// output line every second; its exit status.
///
/// # Errors
/// The program could not start, or the connection is gone.
fn applied(
	client: &Client,
	feed: &EventFeed,
	pane: u64,
	watch: &mut Watch<'_>,
	emit: &mut impl FnMut(Event),
) -> Result<i32, Halt> {
	loop {
		watch.check()?;
		match feed.recv_timeout(TICK) {
			Some(wire::Event::PaneExited { pane: exited, status }) if exited == pane => {
				return Ok(status);
			},
			Some(_) => continue,
			None => {},
		}
		for update in client.updates() {
			match update {
				Update::Failed { pane: failed, error } if failed == pane => {
					return Err(Halt::Failed(format!(
						"The machine could not run {MACHINE_TERN}: {error}"
					)));
				},
				Update::Lost => {
					return Err(Halt::Failed(String::from("The connection to the machine was lost")));
				},
				_ => {},
			}
		}
		let what = stencil_term::Capture { scrollback: false, surfaces: false };
		match client.capture(pane, CaptureFormat::Text, what) {
			Ok(text) => {
				if let Some(line) = last_line(&text) {
					emit(Event::Step(Step::SettingUp(line.to_owned())));
				}
			},
			Err(error) => tracing::debug!(pane, error = %error, "apply pane capture failed"),
		}
	}
}

/// The last line of `text` with anything on it, trimmed.
fn last_line(text: &str) -> Option<&str> {
	text.lines().map(str::trim).rfind(|line| !line.is_empty())
}

/// The last `n` lines of `text` with anything on them, trimmed at the end,
/// one per line.
fn tail(text: &str, n: usize) -> String {
	let lines: Vec<&str> = text
		.lines()
		.map(str::trim_end)
		.filter(|line| !line.is_empty())
		.collect();
	lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn last_line_skips_blank_screen_rows() {
		assert_eq!(
			last_line("tern kickoff: cloning\nReceiving objects: 40%  \n\n   \n"),
			Some("Receiving objects: 40%")
		);
		assert_eq!(last_line("\n  \n"), None);
		assert_eq!(last_line(""), None);
	}

	#[test]
	fn tail_keeps_the_last_lines_with_text() {
		let text = "one\n\ntwo  \nthree\n\n\nfour\n";
		assert_eq!(tail(text, 2), "three\nfour");
		assert_eq!(tail(text, 10), "one\ntwo\nthree\nfour");
		assert_eq!(tail("\n\n", 3), "");
	}

	#[test]
	fn build_override_needs_both_variables() {
		let url = Some(String::from("http://localhost:8000/tern.tar.gz"));
		let sha = Some("ab".repeat(32));
		assert_eq!(
			overridden(url.clone(), sha.clone()),
			Some(Build { url: url.clone().unwrap(), sha256: sha.clone().unwrap() })
		);
		assert_eq!(overridden(url.clone(), None), None);
		assert_eq!(overridden(None, sha.clone()), None);
		assert_eq!(overridden(url, Some(String::new())), None);
		assert_eq!(overridden(Some(String::new()), sha), None);
	}
}
