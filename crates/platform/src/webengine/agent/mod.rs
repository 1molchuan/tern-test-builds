//! `ABHost` as the app's web engine (macOS, `STENCIL_WEBKIT=agent`):
//! the headless browser host of the installed WPE WebKit (`~/.o2/lib/abkit`,
//! [`wpe::host`]) runs as a child process, started with the first web view,
//! and each web view is one of its blocks. The engine, its helper processes
//! and its GLib loop are the host's; this process holds no part of them.
//!
//! The host is driven over its standard streams ([`wire`]): requests go to
//! its input through a writer thread, a reader thread hands its answers to
//! the main thread ([`drain`]), and what it writes to its standard error is
//! logged. Closing its input tells it to exit, which the system does when
//! the app ends. A host that exits (it crashed, or something ended it to
//! update ABKit) fails every page
//! ([`WebViewEvent::Failed`](crate::WebViewEvent::Failed)); the next page
//! opened starts another ([`Host::get`]).
//!
//! A shown page is presented: the host's web processes draw its frames into
//! `IOSurface`s, which arrive over a Mach channel ([`mach`], one service
//! per app process, read by a thread of its own) and go to the page's
//! presenter as [`Frame::IoSurface`](super::engine::Frame::IoSurface),
//! without copies. The presenter's releases go back the same way, and so do
//! the display's refreshes while a presented page is visible, which pace
//! the host's pages ([`Clock`]).
//!
//! A [`Page`] is to its host what the in-process engines' pages are: it
//! reports through the same events, takes the same input (as the host's
//! `input` steps) and, driven, answers the same calls ([`calls`]) with the
//! host's ops instead of scripts of the app's.

#[cfg(feature = "webview-drive")]
mod calls;
mod mach;
mod page;
mod wire;

use std::{
	cell::{Cell, RefCell},
	collections::HashMap,
	io::{BufRead, BufReader, Write},
	path::{Path, PathBuf},
	process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio},
	rc::{Rc, Weak},
	sync::atomic::{AtomicU32, Ordering},
};

pub use page::Page;
use serde_json::{Value as Json, json};
use stencil_thread::{Builder, Qos, Wake};
use wire::{Answer, Fault, Message};

use super::{
	engine::{Caps, Clock, Sink, Tick},
	webkit::Report,
	wpe,
};
#[cfg(feature = "webview-drive")]
use crate::WebEdit;
use crate::{Cursor, WebInspector};

/// What hears a request's answer, on the main thread.
type Answered = Box<dyn FnOnce(Answer)>;

/// What the host's threads hand the main thread.
enum Incoming {
	/// A message of the host's standard output.
	Message(Message),
	/// The host exited (or its output broke): why.
	Exited(String),
	/// A message of the presentation channel.
	Present(mach::Event),
}

thread_local! {
	/// The main thread's hosts, oldest first: the last serves new pages
	/// while it runs; the ones before it ended and stay while their pages
	/// hold them, for the answers still on their way to those pages.
	static HOSTS: RefCell<Vec<Rc<Host>>> = const { RefCell::new(Vec::new()) };
}

/// How many hosts this process started: each presents to a Mach service of
/// its own.
static STARTS: AtomicU32 = AtomicU32::new(0);

/// The app's host process, as the main thread drives it.
pub struct Host {
	/// Frames for the host's standard input, which the writer thread
	/// writes; `None` once the host is gone (dropping it closes the input).
	requests: RefCell<Option<flume::Sender<Vec<u8>>>>,
	/// What the host's threads heard.
	incoming: flume::Receiver<Incoming>,
	/// Where they say it, for the answers the app gives itself
	/// ([`refuse`](Self::refuse)).
	heard:    flume::Sender<Incoming>,
	/// Has the app run [`drain`].
	wake:     Wake,
	/// The last request's id.
	last:     Cell<u64>,
	/// What the unanswered requests' answers go to.
	waiting:  RefCell<HashMap<u64, Answered>>,
	/// The pages, while they live.
	pages:    RefCell<Vec<Weak<page::Inner>>>,
	/// The Mach service the host presents to.
	service:  String,
	/// The service's receive right, closed once the host is gone.
	port:     mach::Port,
	/// The host's process id.
	pid:      u32,
	/// The display's clock, which ticks the host while it presents a
	/// visible page.
	clock:    Option<Clock>,
	/// The pages presented and visible.
	shown:    Cell<usize>,
	/// Why the host is gone, once it is.
	gone:     RefCell<Option<String>>,
}

impl Host {
	/// The app's running host (main thread), started on first use and
	/// again once the last one ended, or why none starts. Its threads call
	/// `wake` when they heard something: the app answers by running
	/// [`drain`] on the main thread.
	pub fn get(caps: Caps, wake: Wake) -> Result<Rc<Self>, String> {
		if let Some(host) = Self::running() {
			return Ok(host);
		}
		let host = Self::start(caps, wake)
			.map(Rc::new)
			.inspect_err(|error| tracing::error!(%error, "no web host is available"))?;
		tracing::debug!(pid = host.pid, "web host started");
		HOSTS.with_borrow_mut(|hosts| hosts.push(Rc::clone(&host)));
		Ok(host)
	}

	/// The host [`get`](Self::get) started last, while it runs.
	pub fn running() -> Option<Rc<Self>> {
		HOSTS.with_borrow(|hosts| hosts.last().filter(|host| !host.ended()).cloned())
	}

	/// Whether the host is gone: it exited, or cannot serve this app.
	fn ended(&self) -> bool {
		self.gone.borrow().is_some()
	}

	/// Starts the host process from the engine installed now (an update
	/// since the last host started included) and its threads, and greets
	/// it.
	fn start(caps: Caps, wake: Wake) -> Result<Self, String> {
		let executable = wpe::host().ok_or(
			"no ABHost is installed (~/.o2/lib/abkit; STENCIL_WEBKIT_DIR names the directory of a \
			 build)",
		)?;
		let service = format!(
			"{}.webhost.{}.{}",
			crate::app_identity().id,
			std::process::id(),
			STARTS.fetch_add(1, Ordering::Relaxed)
		);
		let port = mach::check_in(&service)?;
		Self::spawn(&executable, caps, wake, service, port).inspect_err(|_| mach::close(port))
	}

	/// Starts `executable` presenting to `service` (whose receive right
	/// `port` is) and its threads, and greets it.
	fn spawn(
		executable: &Path,
		caps: Caps,
		wake: Wake,
		service: String,
		port: mach::Port,
	) -> Result<Self, String> {
		let mut command = Command::new(executable);
		if let Some(data) = data_dir() {
			command.arg("--data-dir").arg(data);
		}
		let mut child = command
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.spawn()
			.map_err(|e| format!("ABHost does not start: {e}"))?;
		let (Some(input), Some(output), Some(errors)) =
			(child.stdin.take(), child.stdout.take(), child.stderr.take())
		else {
			return Err(String::from("ABHost started without its streams"));
		};
		let pid = child.id();
		let (requests, frames) = flume::unbounded();
		let (heard, incoming) = flume::unbounded();
		let threads = [
			Builder::new("web-host-write", Qos::User).spawn(move || write(input, &frames)),
			Builder::new("web-host-log", Qos::Utility).spawn(move || log(errors)),
			Builder::new("web-host-read", Qos::User).spawn({
				let (heard, wake) = (heard.clone(), wake.clone());
				move || read(child, output, &heard, &wake)
			}),
			Builder::new("web-host-frames", Qos::Interactive).spawn({
				let (heard, wake) = (heard.clone(), wake.clone());
				move || {
					mach::receive(port, |event| {
						if heard.send(Incoming::Present(event)).is_ok() {
							wake.wake();
						}
					});
				}
			}),
		];
		// A thread that did not start leaves the host's input closed, so it
		// exits.
		for thread in threads {
			thread.map_err(|e| format!("ABHost's threads do not start: {e}"))?;
		}
		let host = Self {
			requests: RefCell::new(Some(requests)),
			incoming,
			heard,
			wake,
			last: Cell::new(0),
			waiting: RefCell::default(),
			pages: RefCell::default(),
			service,
			port,
			pid,
			clock: caps.clock,
			shown: Cell::new(0),
			gone: RefCell::new(None),
		};
		host.write(&wire::hello())?;
		Ok(host)
	}

	/// The Mach service the host presents its blocks to.
	fn service(&self) -> &str {
		&self.service
	}

	/// Queues `message` for the host's standard input.
	///
	/// # Errors
	/// A message too long for a frame. One the writer thread no longer
	/// takes is no error: the host is ending, which the reader thread says.
	fn write(&self, message: &Json) -> Result<(), String> {
		let frame = wire::frame(message).map_err(|e| e.to_string())?;
		if let Some(requests) = self.requests.borrow().as_ref()
			&& requests.send(frame).is_err()
		{
			tracing::debug!("a request for a web host that takes no more");
		}
		Ok(())
	}

	/// A new request's id, with `then` waiting for its answer.
	fn expect(&self, then: Option<Answered>) -> u64 {
		let id = self.last.get() + 1;
		self.last.set(id);
		if let Some(then) = then {
			self.waiting.borrow_mut().insert(id, then);
		}
		id
	}

	/// Answers request `id` with `fault` on the app's own account, as the
	/// host's answers come: with the next [`drain`], never inside the call
	/// that asked.
	fn fail(&self, id: u64, fault: Fault) {
		let answer = Message::Answer { id, answer: Err(fault) };
		if self.heard.send(Incoming::Message(answer)).is_ok() {
			self.wake.wake();
		}
	}

	/// Asks the host for `op` ([`wire::op`]); `then` hears its answer, on
	/// a later turn of the main thread (also when the host is gone).
	fn request(&self, op: Json, then: Option<Answered>) {
		let id = self.expect(then);
		let gone = self.gone.borrow().clone();
		let refused = gone.or_else(|| self.write(&wire::request(id, op)).err());
		if let Some(why) = refused {
			self.fail(id, Fault::failed(why));
		}
	}

	/// Has `then` hear `fault`, as [`request`](Self::request) would have
	/// it hear an answer.
	fn refuse(&self, then: Answered, fault: Fault) {
		let id = self.expect(Some(then));
		self.fail(id, fault);
	}

	/// A page keeping its data in profile `profile` (`None`: a store of its
	/// own), reporting through `report`, handing its frames to `sink` and
	/// its cursor to `cursor`.
	///
	/// # Errors
	/// The host is gone.
	pub fn page(
		self: &Rc<Self>,
		profile: Option<&str>,
		report: Report,
		sink: Sink,
		cursor: Box<dyn Fn(Cursor)>,
	) -> Result<Page, String> {
		if let Some(why) = self.gone.borrow().clone() {
			return Err(why);
		}
		let scale = self.clock.map_or(1.0, |clock| clock.scale);
		Ok(Page::open(self, profile, scale, report, sink, cursor))
	}

	/// Erases every cookie, storage and cache entry of profile `profile`,
	/// then runs `then` (also when it failed, which is logged).
	pub fn clear(&self, profile: &str, then: impl FnOnce() + 'static) {
		let erased: Answered = Box::new(move |answer: Answer| {
			if let Err(fault) = answer {
				tracing::warn!(error = %fault.message, "website data was not erased");
			}
			then();
		});
		self.request(wire::op("clear", None, json!({ "profile": profile })), Some(erased));
	}

	/// Keeps `page` among the host's pages.
	fn adopt(&self, page: &Rc<page::Inner>) {
		let mut pages = self.pages.borrow_mut();
		pages.retain(|page| page.strong_count() > 0);
		pages.push(Rc::downgrade(page));
	}

	/// The page of block `block`, while it is open.
	fn page_of(&self, block: u32) -> Option<Rc<page::Inner>> {
		self
			.pages
			.borrow()
			.iter()
			.filter_map(Weak::upgrade)
			.find(|page| page.block() == Some(u64::from(block)))
	}

	/// A page is now presented and visible (`true`), or no longer: the
	/// display's clock ticks the host while any is.
	fn showing(&self, shown: bool) {
		let before = self.shown.get();
		let now = if shown {
			before + 1
		} else {
			before.saturating_sub(1)
		};
		self.shown.set(now);
		if (before == 0) != (now == 0)
			&& let Some(clock) = self.clock
		{
			let tick = Tick { observer: 0, sync: mach::refreshed };
			(clock.run)((now > 0).then_some(tick));
		}
	}

	/// Handles what the host's threads heard since the last call.
	fn drain(&self) {
		while let Ok(incoming) = self.incoming.try_recv() {
			match incoming {
				Incoming::Message(Message::Welcome(ops)) => {
					tracing::debug!(?ops, "web host welcomed the app");
					if !ops.iter().any(|op| op == "present") {
						self.lost("This ABHost cannot present its pages (an older build)");
					}
				},
				Incoming::Message(Message::Answer { id, answer }) => {
					let then = self.waiting.borrow_mut().remove(&id);
					if let Some(then) = then {
						then(answer);
					}
				},
				Incoming::Exited(why) => self.lost(&why),
				Incoming::Present(event) => self.presented(event),
			}
		}
	}

	/// A message of the presentation channel.
	fn presented(&self, event: mach::Event) {
		match event {
			mach::Event::Hello { version, pid, port } => {
				if version == mach::VERSION && pid == self.pid && self.gone.borrow().is_none() {
					tracing::debug!("web host reached the app's frame channel");
					mach::connect(port);
				} else {
					tracing::warn!(version, pid, "a stranger greeted the web host's frame channel");
					mach::discard(port);
				}
			},
			mach::Event::Buffer { block, buffer, width, height, port } => {
				match (self.page_of(block), mach::surface(port)) {
					(Some(page), Some(surface)) => page.buffer(buffer, surface, width, height),
					(page, surface) => tracing::debug!(
						block,
						buffer,
						page = page.is_some(),
						surface = surface.is_some(),
						"a web page's buffer has nowhere to go"
					),
				}
			},
			mach::Event::Frame { block, buffer } => match self.page_of(block) {
				Some(page) => page.frame(buffer),
				// The host has it back, should it still present the block.
				None => {
					mach::released(block, buffer);
				},
			},
			mach::Event::Gone { block, buffer } => {
				if let Some(page) = self.page_of(block) {
					page.gone(buffer);
				}
			},
			mach::Event::Bye { block } => {
				if let Some(page) = self.page_of(block) {
					page.forget();
				}
			},
		}
	}

	/// The host is gone (it exited, or cannot serve this app): every
	/// request fails and every page reports `why`.
	fn lost(&self, why: &str) {
		if self.gone.borrow().is_some() {
			return;
		}
		tracing::error!(reason = why, "the web host is gone");
		self.gone.replace(Some(why.to_owned()));
		self.requests.take();
		mach::disconnect();
		mach::close(self.port);
		if self.shown.replace(0) > 0
			&& let Some(clock) = self.clock
		{
			(clock.run)(None);
		}
		let mut waiting: Vec<_> = self.waiting.take().into_iter().collect();
		waiting.sort_unstable_by_key(|(id, _)| *id);
		for (_, then) in waiting {
			then(Err(Fault::failed(why)));
		}
		let pages: Vec<_> = self
			.pages
			.borrow()
			.iter()
			.filter_map(Weak::upgrade)
			.collect();
		for page in pages {
			page.lost(why);
		}
	}
}

/// Handles what the hosts' threads heard: for the main thread, after a
/// thread called the `wake` of [`Host::get`]. A host that ended is let go
/// once no page holds it.
pub fn drain() {
	let hosts = HOSTS.with_borrow(Vec::clone);
	for host in &hosts {
		host.drain();
	}
	drop(hosts);
	HOSTS.with_borrow_mut(|hosts| {
		hosts.retain(|host| !host.ended() || Rc::strong_count(host) > 1);
	});
}

/// Where the host keeps its profiles' website data: `WebKitHost` under the
/// app's state directory, a directory per profile.
fn data_dir() -> Option<PathBuf> {
	let env = stencil_sys::user::Env::current();
	Some(env.state_dir(&crate::app_identity().id)?.join("WebKitHost"))
}

/// Removes profile `profile`'s website data on a background thread: how a
/// store is erased while no host runs to hold it.
pub fn remove_profile(profile: &str) {
	let Some(dir) = data_dir().map(|dir| dir.join(profile)) else {
		return;
	};
	tracing::debug!("removing an unused web profile's directory");
	stencil_thread::pool(Qos::Background).spawn(move || {
		if let Err(e) = std::fs::remove_dir_all(&dir)
			&& e.kind() != std::io::ErrorKind::NotFound
		{
			tracing::warn!(error = %e, "cannot remove website data");
		}
	});
}

/// Where a host page's Web Inspector is: nowhere, the host starts no
/// inspector server.
pub fn inspector() -> WebInspector {
	WebInspector::Unavailable(String::from(
		"ABHost's pages cannot be inspected: start the app with STENCIL_WEBKIT=wpe and \
		 WEBKIT_INSPECTOR_HTTP_SERVER=127.0.0.1:9222 set to inspect its pages",
	))
}

/// The cursor CSS keyword `name` names (`auto`, or a name unknown here: the
/// arrow).
fn cursor(name: &str) -> Cursor {
	Cursor::ALL
		.iter()
		.copied()
		.find(|cursor| cursor.name() == name)
		.unwrap_or_default()
}

/// An editing command of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
	/// Copies the selection to the system clipboard.
	Copy,
	/// Cuts the selection to the system clipboard.
	Cut,
	/// Pastes the system clipboard at the selection.
	Paste,
	/// Selects everything in the focused field or document.
	SelectAll,
	/// Undoes the last edit.
	#[cfg(feature = "webview-drive")]
	Undo,
	/// Redoes the last undone edit.
	#[cfg(feature = "webview-drive")]
	Redo,
}

impl Edit {
	/// The host's name for it (its `edit` op's `action`).
	const fn action(self) -> &'static str {
		match self {
			Self::Copy => "copy",
			Self::Cut => "cut",
			Self::Paste => "paste",
			Self::SelectAll => "selectAll",
			#[cfg(feature = "webview-drive")]
			Self::Undo => "undo",
			#[cfg(feature = "webview-drive")]
			Self::Redo => "redo",
		}
	}
}

#[cfg(feature = "webview-drive")]
impl From<WebEdit> for Edit {
	fn from(edit: WebEdit) -> Self {
		match edit {
			WebEdit::Copy => Self::Copy,
			WebEdit::Cut => Self::Cut,
			WebEdit::Paste => Self::Paste,
			WebEdit::SelectAll => Self::SelectAll,
			WebEdit::Undo => Self::Undo,
			WebEdit::Redo => Self::Redo,
		}
	}
}

/// The writer thread: writes the frames queued for the host's standard
/// input, then closes it (the queue's sender is gone: the host is to exit).
fn write(mut input: ChildStdin, frames: &flume::Receiver<Vec<u8>>) {
	for frame in frames {
		if let Err(error) = input.write_all(&frame).and_then(|()| input.flush()) {
			tracing::warn!(%error, "the web host takes no more requests");
			return;
		}
	}
}

/// The reader thread: hands the messages of the host's standard output to
/// the main thread until the output ends, then says how the host exited.
fn read(mut child: Child, output: ChildStdout, heard: &flume::Sender<Incoming>, wake: &Wake) {
	let mut output = BufReader::new(output);
	let broke = loop {
		let payload = match wire::read(&mut output) {
			Ok(Some(payload)) => payload,
			Ok(None) => break None,
			Err(error) => break Some(error),
		};
		match wire::decode(&payload) {
			Ok(Some(message)) => {
				if heard.send(Incoming::Message(message)).is_err() {
					return;
				}
				wake.wake();
			},
			Ok(None) => {},
			Err(error) => tracing::warn!(%error, "the web host sent what is no message"),
		}
	};
	if broke.is_some() {
		// Its answers cannot be read any more: it is of no use.
		if let Err(error) = child.kill() {
			tracing::debug!(%error, "the web host was not killed");
		}
	}
	let why = match (broke, child.wait()) {
		(Some(broke), _) => format!("The web engine's host process broke off ({broke})"),
		(None, Ok(status)) => format!("The web engine's host process ended ({status})"),
		(None, Err(error)) => format!("The web engine's host process ended ({error})"),
	};
	if heard.send(Incoming::Exited(why)).is_ok() {
		wake.wake();
	}
}

/// The log thread: the host's standard error, a line at a time. GLib's
/// warnings and worse are warnings here; the rest is for debugging.
fn log(errors: ChildStderr) {
	for line in BufReader::new(errors).split(b'\n') {
		let Ok(line) = line else {
			return;
		};
		let line = String::from_utf8_lossy(&line);
		let line = line.trim_end();
		if line.is_empty() {
			continue;
		}
		if ["WARNING", "CRITICAL", "ERROR"]
			.iter()
			.any(|level| line.contains(level))
		{
			tracing::warn!(line, "web host");
		} else {
			tracing::debug!(line, "web host");
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn css_keywords_name_cursors() {
		assert_eq!(cursor("pointer"), Cursor::Pointer);
		assert_eq!(cursor("text"), Cursor::Text);
		assert_eq!(cursor("ew-resize"), Cursor::EwResize);
		assert_eq!(cursor("default"), Cursor::Default);
		assert_eq!(cursor("auto"), Cursor::Default);
		assert_eq!(cursor("-webkit-grab"), Cursor::Default);
	}
}
