//! The live control channel: the control protocol ([`crate::control`])
//! driving real windows (`<app> --control EP`).
//!
//! One process-wide hub (on the UI thread) queues requests from the
//! endpoint's client threads and routes each to a window by its first word
//! ([`Commands::owner`]): scenario input and inspection commands to the
//! `target` window (`main` until `target <name>` switches), world commands,
//! the extensions' commands and `state` to the main window. A window runs
//! its requests in [`DocWindow::pump`]; commands that take time (`wait`,
//! typing delays, settles) reply when it has passed, without blocking the
//! UI thread, and later requests queue behind them. The hub runs without an
//! endpoint too: control sources a document adds as it attaches
//! ([`control::add_source`]: Tern's `tern ctl` in one of its panes) hand
//! their lines to that window, which takes them when their sender wakes it
//! and runs them on itself, whatever `target` names, before the endpoint's
//! next.
//!
//! Input commands synthesize the platform events AppKit would deliver and
//! feed them through the window's `App::event`, the path real `NSEvent`s take,
//! with the same coordinates (view points = CSS px); the OS cursor and
//! keyboard are never touched, and an injected pointer's cursor shape is not
//! pushed to the OS. Gestures (`pinch`, `rotate`, `swipe`, `force-click`,
//! `touch move`) play their events one display frame apart, replying after
//! the last. `size W H` resizes the window's content (then settles
//! 300 ms like the harness), `shot <name>` renders the window's current
//! frame at its pixel size to `<out>/<name>.png` plus its layout dump.
//! `menu <id>` delivers the `Event::Menu` choosing the item would (closing
//! the open context menu first when the item is in it; the platform's
//! `MenuClosed` follows), `menu-close` closes the context menu. `a11y ACTION
//! SELECTOR` delivers the `Event::AccessibilityAction` a screen reader's
//! request would; `a11y` alone snapshots the window's accessibility tree
//! without touching the updates it sends the platform. `drop` delivers the
//! `DragEnter`, `DragOver` and (when accepted) `Drop` a system drag from
//! another app would, or `DragLeave` when the document rejects it. A drag
//! out requested by injected input is not handed to the system (it can only
//! drag from a real press); `drag-end` delivers its `DragEnded`.
//! `stencil-system`'s words (`dialog`, `notification-click`, `system`, …)
//! and `stencil-spelling`'s `spelling` are their extensions' own.
//! `css NAME PATH` restyles the window from a file on
//! disk (replacing the sheet named `NAME`) and `css reload` from every
//! sheet's edited file, bringing it up to date at once, so styles can be
//! iterated on without a rebuild. An extension's words (`devtools
//! [open|close]`, `stencil-webview`'s `webcall`) run on the main window,
//! whichever window is targeted
//! ([`Extension::command`](crate::Extension::command)), replying at once or,
//! when the extension says so, once its reply is ready (or after the
//! channel's timeout; [`Extension::reply`](crate::Extension::reply)).

use std::{cell::RefCell, collections::VecDeque, path::PathBuf, rc::Rc};

use serde_json::{Value, json};
use stencil_platform::{
	self as platform, EditCommand, Event, Host, Point, Pointer, PointerButton, Proxy, Size,
	WindowOptions,
};
use stencil_thread::{Builder, Later, Qos, Wake};
use stencil_ui::gfx::{Gpu, GpuChoice};

use crate::{
	App, DocWindow, MAIN, Settle,
	commands::{Commands, Owner},
	control::{self, Control, Listener, PerfCmd, Request},
	dump,
	grammar::{Grammar as _, Token, tokenize},
	menus::no_menus_json,
	pane::{Caret, capture},
	scenario::{self, ClickButton, ClickTarget, Op, World as _},
	session::{FRAME_MS, MOVE_STEPS, RESIZE_MS, TYPE_DELAY_MS, write_shot},
	synth::{self, Script},
};

/// Delay between the `quit` reply and quitting, so it reaches the client
/// (s).
const QUIT_S: f64 = 0.1;
/// How often a pending wait is re-checked (s).
const POLL_S: f64 = 0.05;

/// The process's control hub.
struct Hub {
	/// App name (layout dump `page`).
	page:     &'static str,
	/// Requests from client threads.
	rx:       flume::Receiver<Request>,
	/// Requests not yet run, in arrival order.
	queue:    VecDeque<Request>,
	/// Registered windows in attach order: name, [`Registration`] number,
	/// wake.
	windows:  Vec<(&'static str, u64, Proxy)>,
	/// The last [`Registration`] number given.
	issued:   u64,
	/// Where client threads' wakes go (the main window, once it registers).
	main:     Later,
	/// The window scenario input goes to.
	target:   String,
	/// The window whose request is waiting on time; later ones queue.
	held:     Option<&'static str>,
	/// Where `shot` writes.
	out:      PathBuf,
	/// The app's command sets: which window a line goes to.
	commands: Commands,
}

thread_local! {
	/// The control hub of a process running windows ([`run`]).
	static HUB: RefCell<Option<Hub>> = const { RefCell::new(None) };
	/// The control sources documents added ([`control::add_source`]) that
	/// no window took yet ([`Live::adopt_sources`]).
	static SOURCES: RefCell<Vec<(&'static str, flume::Receiver<Request>)>> =
		const { RefCell::new(Vec::new()) };
}

/// Hands `requests` to the window attaching now ([`control::add_source`]).
pub(crate) fn add_source(name: &'static str, requests: flume::Receiver<Request>) {
	SOURCES.with_borrow_mut(|sources| sources.push((name, requests)));
}

/// Starts the hub of this process's windows (call before the platform
/// runs), serving `listener` when there is one, routing by `commands`; shots
/// go to `out`.
pub fn install(listener: Option<Listener>, page: &'static str, out: PathBuf, commands: Commands) {
	let main = Later::default();
	// No listener: a channel whose sender is gone, so never a request.
	let rx = listener
		.map_or_else(|| flume::bounded(0).1, |listener| listener.spawn(Wake::Later(main.clone())));
	let hub = Hub {
		page,
		rx,
		queue: VecDeque::new(),
		windows: Vec::new(),
		issued: 0,
		main,
		target: MAIN.to_owned(),
		held: None,
		out,
		commands,
	};
	HUB.with_borrow_mut(|h| *h = Some(hub));
}

/// A window's place among the windows requests reach, held by the window
/// ([`register`]); dropping it (the window closed) forgets the window.
#[must_use]
pub struct Registration(u64);

impl Drop for Registration {
	/// Requests for the window's name go to the earliest other window of
	/// that name still open, else fail; the `target` falls back to the main
	/// window when none is left, and requests left waiting for it are
	/// answered.
	fn drop(&mut self) {
		let wake = HUB
			.try_with(|hub| {
				let mut hub = hub.try_borrow_mut().ok()?;
				let hub = hub.as_mut()?;
				let at = hub.windows.iter().position(|(_, n, _)| *n == self.0)?;
				let (name, ..) = hub.windows.remove(at);
				if hub.target == name && !hub.windows.iter().any(|(n, ..)| *n == name) {
					MAIN.clone_into(&mut hub.target);
				}
				(!hub.queue.is_empty()).then(|| Wake::Later(hub.main.clone()))
			})
			.ok()
			.flatten();
		if let Some(main) = wake {
			main.wake();
		}
	}
}

/// Registers the window `name` (at attach): requests for `name` reach it
/// while it holds the registration (the earliest open window of a shared
/// name), `None` without a control endpoint.
pub fn register(name: &'static str, proxy: Proxy) -> Option<Registration> {
	HUB.with_borrow_mut(|hub| {
		let hub = hub.as_mut()?;
		if name == MAIN {
			let proxy = proxy.clone();
			hub.main.set(Wake::new(move || proxy.wake()));
		}
		hub.issued += 1;
		hub.windows.push((name, hub.issued, proxy));
		Some(Registration(hub.issued))
	})
}

/// Which window runs `line`, by the set its first word belongs to: `None`
/// for the hub itself (`target`).
fn route(commands: &Commands, line: &str, target: &str) -> Option<String> {
	let head = line.split_whitespace().next().unwrap_or("");
	match commands.owner(head) {
		Some(Owner::Control) if matches!(head, "state" | "quit") => Some(MAIN.to_owned()),
		Some(Owner::Scenario) if head == "target" => None,
		Some(Owner::Control | Owner::Scenario) => Some(target.to_owned()),
		// The app's and its extensions' words (the devtools inspect the main
		// window) run on the main window, whichever one is targeted.
		Some(Owner::Extension(_) | Owner::World) | None => Some(MAIN.to_owned()),
	}
}

/// The next request for window `me`, if it is at the front of the queue and
/// no other window holds it; wakes the window it is for otherwise. Runs
/// `target` commands itself.
fn next(me: &'static str) -> Option<Request> {
	HUB.with_borrow_mut(|hub| {
		let hub = hub.as_mut()?;
		loop {
			while let Ok(request) = hub.rx.try_recv() {
				hub.queue.push_back(request);
			}
			if hub.held.is_some_and(|h| h != me) {
				return None;
			}
			let front = hub.queue.front()?;
			let Some(window) = route(&hub.commands, &front.line, &hub.target) else {
				let request = hub.queue.pop_front()?;
				let result = match scenario::parse_op(&request.line) {
					Ok(Some(Op::Target(name))) if hub.windows.iter().any(|(n, ..)| *n == name) => {
						hub.target = name;
						Ok(None)
					},
					Ok(Some(Op::Target(name))) => {
						Err(format!("no window `{name}` (have {})", names(hub)))
					},
					_ => Ok(None),
				};
				let _ = request.reply.send(control::reply(result));
				continue;
			};
			if window == me {
				return hub.queue.pop_front();
			}
			if let Some((.., proxy)) = hub.windows.iter().find(|(n, ..)| *n == window) {
				proxy.wake();
				return None;
			}
			let request = hub.queue.pop_front()?;
			let error = format!("no window `{window}` (have {})", names(hub));
			let _ = request.reply.send(control::reply(Err(error)));
		}
	})
}

/// The registered windows' names, comma-separated.
fn names(hub: &Hub) -> String {
	hub.windows
		.iter()
		.map(|(n, ..)| *n)
		.collect::<Vec<_>>()
		.join(", ")
}

/// Holds the queue for window `me` (`Some`) or releases it (`None`).
fn hold(me: Option<&'static str>) {
	HUB.with_borrow_mut(|hub| {
		if let Some(hub) = hub {
			hub.held = me;
		}
	});
}

/// Where `shot` writes, and the app name for its layout dump.
fn shot_target() -> Option<(PathBuf, &'static str)> {
	HUB.with_borrow(|hub| hub.as_ref().map(|h| (h.out.clone(), h.page)))
}

/// Reads and runs a line of window `D`'s world commands on its document.
type WorldFn<D> = fn(&mut D, &[Token]) -> Result<Settle<D>, String>;

/// What a request is waiting for before its reply goes out.
enum Wait<D> {
	/// Host time (s).
	Until(f64),
	/// A condition on the document, then `then` ms.
	Done(fn(&D) -> bool, f64),
	/// A condition on the document, then the request runs again.
	Retry(fn(&D) -> bool, String),
	/// The reply the extension whose command set is named so leaves for
	/// later ([`Extension::reply`](crate::Extension::reply)).
	Reply(&'static str),
	/// A gesture's remaining events, the first due at host time `at` (s).
	Play {
		/// The events and the frames each waits after the previous one.
		script: VecDeque<(u32, Event)>,
		/// When the first is due (s).
		at:     f64,
	},
}

/// A request whose reply waits.
struct Busy<D> {
	/// The client's reply channel.
	reply:    flume::Sender<String>,
	/// The reply.
	result:   Result<Option<Value>, String>,
	/// What it waits for.
	wait:     Wait<D>,
	/// Host time (s) after which a condition wait fails.
	deadline: f64,
}

/// A window's control-channel state.
pub struct Live<D> {
	/// Runs world commands (the app's windows only).
	world:                   Option<WorldFn<D>>,
	/// The command sets the window runs: the app's on its windows, the
	/// runtime's alone on others.
	commands:                Commands,
	/// The app's `state` (the main window only).
	state:                   Option<fn(&mut D) -> Value>,
	/// The request waiting on time or a condition.
	busy:                    Option<Busy<D>>,
	/// Injected pointer position (view points).
	pointer:                 [f32; 2],
	/// The injected primary button is down.
	pressed:                 bool,
	/// Injected fingers on the touch screen.
	touches:                 synth::Touches,
	/// Host time (s) to quit at after a `quit` reply.
	quit_at:                 Option<f64>,
	/// The longest a request waits for a condition (s; [`App::TIMEOUT`]).
	timeout:                 f64,
	/// The control sources the document added as it attached
	/// ([`control::add_source`]).
	sources:                 Vec<(&'static str, flume::Receiver<Request>)>,
	/// Lines its control sources brought, not run yet.
	own:                     VecDeque<Request>,
	/// The window among those requests reach, until it closes (drops this).
	pub(crate) registration: Option<Registration>,
}

impl<D> Default for Live<D> {
	fn default() -> Self {
		Self {
			world:        None,
			commands:     Commands::runtime(),
			state:        None,
			busy:         None,
			pointer:      [0.0; 2],
			pressed:      false,
			touches:      synth::Touches::default(),
			quit_at:      None,
			timeout:      20.0,
			sources:      Vec::new(),
			own:          VecDeque::new(),
			registration: None,
		}
	}
}

impl<D> Live<D> {
	/// Takes the control sources the document added as it attached
	/// ([`control::add_source`]).
	pub(crate) fn adopt_sources(&mut self) {
		self.sources.extend(SOURCES.with_borrow_mut(std::mem::take));
	}

	/// Queues the lines the control sources brought (their senders wake the
	/// window), forgetting sources whose sender is gone.
	pub(crate) fn drain_sources(&mut self) {
		let own = &mut self.own;
		self.sources.retain(|(name, requests)| {
			let before = own.len();
			own.extend(requests.try_iter());
			if own.len() > before {
				tracing::debug!(source = name, lines = own.len() - before, "control source lines");
			}
			!requests.is_disconnected()
		});
	}
}

/// Reads `line` as a world command of `A` and runs it.
fn run_world<A: App>(app: &mut A, line: &[Token]) -> Result<Settle<A>, String> {
	match A::World::from_tokens(line) {
		Some(Ok(world)) => world.run(app).map_err(|e| e.to_string()),
		Some(Err(message)) => Err(message),
		None => {
			let head = line.first().map_or("", |t| t.text.as_str());
			Err(format!("unknown command {head:?}"))
		},
	}
}

impl<A: App> DocWindow<A> {
	/// The app's main window, opened with `options` ([`App::window`]'s, as
	/// [`run`] adapts them), with its extensions ([`App::extensions`]) and
	/// its command sets ([`Commands::of`]), world commands and `state` on
	/// the control channel.
	pub fn app(gpu: Rc<Gpu>, app: A, options: &WindowOptions) -> Self {
		let mut window = Self::new(gpu, app, A::extensions(), options);
		window.live.world = Some(run_world::<A>);
		window.live.commands = Commands::of::<A>();
		window.live.state = Some(A::state);
		window.live.timeout = A::TIMEOUT.as_secs_f64();
		window
	}
}

impl<D: crate::Doc> DocWindow<D> {
	/// The app's state as the `state` command reports it (`null` for a
	/// window other than the app's main one).
	pub(crate) fn app_state(&mut self) -> Value {
		self
			.live
			.state
			.map_or(Value::Null, |state| state(&mut self.doc))
	}

	/// Runs `line` for an extension ([`Driver::run`](crate::Driver::run))
	/// as the control channel would, replying at once: what the command
	/// waits for (a gesture's later events, a settle) still runs, holding
	/// the channel's queue meanwhile as a client's command would.
	///
	/// # Errors
	/// The line does not parse or fails, or it would retarget windows or is
	/// the asking extension's own (it is out of place meanwhile: `no
	/// extension runs …`); other extensions' words run.
	pub(crate) fn run_for_extension(
		&mut self,
		host: &mut Host,
		line: &str,
	) -> Result<Value, String> {
		let head = line.split_whitespace().next().unwrap_or("");
		if head == "target" {
			return Err(format!("{head}: not from an extension"));
		}
		let (result, wait) = self.run(host, line);
		if let Some(wait) = wait
			&& self.live.busy.is_none()
		{
			// Nobody reads this reply.
			let (reply, _) = flume::unbounded();
			self.reply(host, reply, result.clone(), Some(wait));
		}
		result.map(Option::unwrap_or_default)
	}
}

/// A view point from CSS px.
fn point([x, y]: [f32; 2]) -> Point {
	Point { x: f64::from(x), y: f64::from(y) }
}

/// A command's outcome: its result and what the reply waits for.
type Done<D> = (Result<Option<Value>, String>, Option<Wait<D>>);

impl<D: crate::Doc> DocWindow<D> {
	/// Runs this window's queued control requests until one has to wait (it
	/// then schedules a frame to check again) or none are left: its control
	/// sources' first ([`control::add_source`]), then the endpoint's.
	pub(crate) fn pump(&mut self, host: &mut Host) {
		if let Some(at) = self.live.quit_at {
			if host.now() >= at {
				host.quit();
			} else {
				host.request_frame_after(at - host.now());
			}
			return;
		}
		loop {
			if let Some(busy) = self.live.busy.take() {
				match self.settle(host, busy) {
					Some(busy) => {
						self.live.busy = Some(busy);
						return;
					},
					None => hold(None),
				}
			}
			let Some(request) = self.live.own.pop_front().or_else(|| next(self.name)) else {
				return;
			};
			let (result, wait) = self.run(host, &request.line);
			if let Err(error) = &result {
				tracing::debug!(%error, "control command failed");
			}
			self.reply(host, request.reply, result, wait);
		}
	}

	/// Sends a reply now, or parks it until `wait` is over.
	fn reply(
		&mut self,
		host: &Host,
		reply: flume::Sender<String>,
		result: Result<Option<Value>, String>,
		wait: Option<Wait<D>>,
	) {
		match wait {
			None => {
				let _ = reply.send(control::reply(result));
			},
			Some(wait) => {
				hold(Some(self.name));
				let deadline = host.now() + self.live.timeout;
				self.live.busy = Some(Busy { reply, result, wait, deadline });
			},
		}
	}

	/// Advances a waiting request: `None` once its reply went out.
	fn settle(&mut self, host: &mut Host, mut busy: Busy<D>) -> Option<Busy<D>> {
		let now = host.now();
		loop {
			match busy.wait {
				Wait::Play { ref mut script, ref mut at } => {
					if now < *at {
						host.request_frame_after(*at - now);
						return Some(busy);
					}
					// This frame's event and those that go with it.
					while let Some((_, event)) = script.pop_front() {
						self.inject(host, event);
						match script.front() {
							Some((0, _)) => {},
							Some((frames, _)) => {
								*at = now + f64::from(*frames) * FRAME_MS / 1000.0;
								break;
							},
							None => break,
						}
					}
					if script.is_empty() {
						let _ = busy.reply.send(control::reply(busy.result));
						return None;
					}
					host.request_frame_after(*at - now);
					return Some(busy);
				},
				Wait::Until(at) if now >= at => {
					let _ = busy.reply.send(control::reply(busy.result));
					return None;
				},
				Wait::Until(at) => {
					host.request_frame_after(at - now);
					return Some(busy);
				},
				Wait::Done(done, then) if done(&self.doc) => {
					busy.wait = Wait::Until(now + then / 1000.0);
				},
				Wait::Reply(set) => {
					if let Some(result) = self.reply_extension(host, set) {
						let _ = busy.reply.send(control::reply(result));
						return None;
					}
					if now > busy.deadline {
						let error = format!("timed out after {}s", self.live.timeout);
						let _ = busy.reply.send(control::reply(Err(error)));
						return None;
					}
					host.request_frame_after(POLL_S);
					return Some(busy);
				},
				Wait::Retry(ready, ref line) if ready(&self.doc) => {
					let line = line.clone();
					let (result, wait) = self.run(host, &line);
					match wait {
						None => {
							let _ = busy.reply.send(control::reply(result));
							return None;
						},
						Some(wait) => (busy.result, busy.wait) = (result, wait),
					}
				},
				_ if now > busy.deadline => {
					let error = format!("timed out after {}s", self.live.timeout);
					let _ = busy.reply.send(control::reply(Err(error)));
					return None;
				},
				_ => {
					host.request_frame_after(POLL_S);
					return Some(busy);
				},
			}
		}
	}

	/// Runs one request line: the set its first word belongs to reads it
	/// ([`Commands::owner`]).
	fn run(&mut self, host: &mut Host, line: &str) -> Done<D> {
		let _span = tracing::trace_span!("control", head = line.split_whitespace().next()).entered();
		let tokens = match tokenize(line) {
			Ok(tokens) => tokens,
			Err(message) => return (Err(message), None),
		};
		let Some(head) = tokens.first().map(|t| t.text.as_str()) else {
			return (Ok(None), None);
		};
		let owner = self.live.commands.owner(head);
		let world = match owner {
			// Bare `a11y` inspects; with arguments it is the scenario command.
			Some(Owner::Control | Owner::Scenario) => {
				if let Some(control) = Control::parse(line) {
					return match control {
						Ok(control) => self.control(host, control),
						Err(message) => (Err(message), None),
					};
				}
				return match scenario::parse_op(line) {
					Ok(Some(op)) => self.op(host, &op),
					Ok(None) => (Err(format!("unknown command {head:?}")), None),
					Err(message) => (Err(message), None),
				};
			},
			Some(Owner::Extension(set)) => {
				let result = self.command_extension(host, set, line, &tokens);
				let later = matches!(result, Ok(None)) && self.extension_awaits(set);
				return (result, later.then_some(Wait::Reply(set)));
			},
			Some(Owner::World) => self.live.world,
			None => None,
		};
		let Some(world) = world else {
			return if self.live.world.is_some() {
				(Err(format!("unknown command {head:?}")), None)
			} else {
				(Err(format!("{line:?}: not a command this window runs")), None)
			};
		};
		match world(&mut self.doc, &tokens) {
			Err(message) => (Err(message), None),
			Ok(settle) => {
				host.request_frame();
				let now = host.now();
				let wait = match settle {
					Settle::After(ms) if ms <= 0.0 => None,
					Settle::After(ms) => Some(Wait::Until(now + ms / 1000.0)),
					Settle::Until { done, then } => Some(Wait::Done(done, then)),
					Settle::Retry(ready) => Some(Wait::Retry(ready, line.to_owned())),
				};
				(Ok(None), wait)
			},
		}
	}

	/// Replies after `ms` of real time.
	fn after(host: &Host, ms: f64) -> Option<Wait<D>> {
		(ms > 0.0).then(|| Wait::Until(host.now() + ms / 1000.0))
	}

	/// Runs an inspection or driver command.
	fn control(&mut self, host: &mut Host, control: Control) -> Done<D> {
		let now = |result| (result, None);
		match control {
			Control::Dump(selector) => {
				let page = shot_target().map_or("app", |(_, page)| page);
				now(dump::dump_json(self.doc.ui(), page, "live", selector.as_deref()).map(Some))
			},
			Control::Tree(selector) => {
				now(dump::tree_json(self.doc.ui(), selector.as_deref()).map(Some))
			},
			Control::Pick(x, y) => now(Ok(Some(dump::pick_json(self.doc.ui(), x, y)))),
			Control::State => now(Ok(Some(self.app_state()))),
			Control::Stats => now(Ok(Some(self.stats()))),
			Control::Layers => now(Ok(Some(control::layers_json(self.doc.ui())))),
			Control::A11y => {
				let title = Some(self.title.as_str());
				now(Ok(Some(control::a11y_json(self.doc.ui(), title))))
			},
			Control::Menus => now(Ok(Some(
				self
					.doc
					.menus()
					.map_or_else(no_menus_json, |menus| menus.json()),
			))),
			Control::Css(cmd) => {
				let result = control::css_json(self.doc.ui(), &cmd);
				if result.is_ok() {
					self.update_doc(self.doc_now());
					host.request_frame();
				}
				now(result.map(Some))
			},
			Control::Perf(PerfCmd::Summary) => now(Ok(Some(self.perf.summary()))),
			Control::Perf(PerfCmd::Mark) => {
				self.perf.mark();
				now(Ok(None))
			},
			Control::Perf(PerfCmd::Since) => now(self.perf.since().map(Some)),
			Control::Perf(cmd) => {
				self.perf.reset();
				let on = cmd != PerfCmd::Off;
				let gpu = self.renderer.set_gpu_timing(&self.gpu, on);
				now(Ok(Some(json!({ "gpuTiming": gpu }))))
			},
			Control::Resize(w, h) => {
				host.set_content_size(Size { width: f64::from(w), height: f64::from(h) });
				now(Ok(None))
			},
			Control::Trace(cmd) => now(control::trace_json(&cmd)),
			Control::Quit => {
				tracing::info!(window = self.name, "quit requested over the control channel");
				self.live.quit_at = Some(host.now() + QUIT_S);
				host.request_frame_after(QUIT_S);
				now(Ok(None))
			},
		}
	}

	/// Runs one harness command against the window.
	fn op(&mut self, host: &mut Host, op: &Op) -> Done<D> {
		let done = |result: Result<Option<Value>, String>| (result, None);
		match op {
			Op::Size { w, h, .. } => {
				host.set_content_size(Size { width: f64::from(*w), height: f64::from(*h) });
				(Ok(None), Self::after(host, RESIZE_MS))
			},
			Op::Wait(ms) => (Ok(None), Self::after(host, *ms)),
			Op::Move { x, y } => {
				self.move_to(host, [*x, *y], MOVE_STEPS, platform::Modifiers::default());
				done(Ok(None))
			},
			Op::Down(at) | Op::Up(at) => {
				if let Some(at) = at {
					self.move_to(host, *at, 1, platform::Modifiers::default());
				}
				let down = matches!(op, Op::Down(_));
				self.button(host, down, 1, PointerButton::Primary, platform::Modifiers::default());
				done(Ok(None))
			},
			Op::Click { target, clicks, opts } => {
				let at = match target {
					ClickTarget::At(at) => *at,
					ClickTarget::Selector(selector) => match dump::center_of(self.doc.ui(), selector) {
						Ok(at) => at,
						Err(message) => return done(Err(message)),
					},
				};
				self.move_to(host, at, 1, opts.mods);
				let button = match opts.button {
					ClickButton::Left => PointerButton::Primary,
					ClickButton::Right => PointerButton::Secondary,
					ClickButton::Middle => PointerButton::Auxiliary,
				};
				for n in 1..=*clicks {
					self.button(host, true, n, button, opts.mods);
					self.button(host, false, n, button, opts.mods);
				}
				let focused = dump::focused_json(self.doc.ui());
				done(Ok(Some(json!({ "at": at, "focused": focused }))))
			},
			Op::Hover(selector) => match dump::center_of(self.doc.ui(), selector) {
				Ok(at) => {
					self.move_to(host, at, 1, platform::Modifiers::default());
					done(Ok(Some(json!({ "at": at }))))
				},
				Err(message) => done(Err(message)),
			},
			Op::Wheel { dx, dy, opts } => {
				let pos = point(self.live.pointer);
				let (pressed, pointer, mods) = (self.live.pressed, Pointer::MOUSE, opts.mods);
				self.inject(host, Event::PointerMove { pos, pressed, pointer, mods });
				self.inject(host, Event::Scroll {
					pos,
					dx: f64::from(*dx),
					dy: f64::from(*dy),
					precise: !opts.lines,
					phase: opts.phase,
					momentum: opts.momentum,
					mods,
				});
				done(Ok(None))
			},
			Op::Pinch { at, scale, steps } => {
				let pos = self.move_to_point(host, *at);
				(Ok(None), self.play(host, synth::pinch(pos, f64::from(*scale), *steps)))
			},
			Op::Rotate { at, degrees, steps } => {
				let pos = self.move_to_point(host, *at);
				(Ok(None), self.play(host, synth::rotate(pos, f64::from(*degrees), *steps)))
			},
			Op::SmartMagnify(at) => {
				let pos = self.move_to_point(host, *at);
				self.inject(host, Event::SmartMagnify { pos });
				done(Ok(None))
			},
			Op::Swipe { direction, at, discrete } => {
				let pos = self.move_to_point(host, at.unwrap_or(self.live.pointer));
				let script = if *discrete {
					vec![(0, Event::Swipe { pos, direction: *direction })]
				} else {
					synth::swipe(pos, *direction, f64::from(self.doc.ui().viewport[0]))
				};
				(Ok(None), self.play(host, script))
			},
			Op::FingerSwipe { direction, at, to, hold } => {
				let pos = self.move_to_point(host, at.unwrap_or(self.live.pointer));
				(Ok(None), self.play(host, synth::finger_swipe(pos, *direction, *to, *hold)))
			},
			Op::ForceClick(target) => {
				let at = match target {
					ClickTarget::At(at) => *at,
					ClickTarget::Selector(selector) => match dump::center_of(self.doc.ui(), selector) {
						Ok(at) => at,
						Err(message) => return done(Err(message)),
					},
				};
				let pos = self.move_to_point(host, at);
				(Ok(Some(json!({ "at": at }))), self.play(host, synth::force_click(pos)))
			},
			Op::Touch { id, action } => match self.live.touches.run(*id, *action) {
				Ok(script) => (Ok(None), self.play(host, script)),
				Err(message) => done(Err(message)),
			},
			Op::Key(combo) => match synth::combo(combo) {
				Ok((key, mods)) => {
					self.press(host, key, mods, None, None);
					done(Ok(Some(json!({ "focused": dump::focused_json(self.doc.ui()) }))))
				},
				Err(message) => done(Err(message)),
			},
			Op::KeyDown(combo) | Op::KeyUp(combo) => {
				match synth::key_event(combo, matches!(op, Op::KeyDown(_))) {
					Ok(event) => {
						self.inject(host, event);
						done(Ok(None))
					},
					Err(message) => done(Err(message)),
				}
			},
			Op::Type(text) => {
				for ch in text.chars() {
					let (key, mods) = synth::typed_key(ch);
					self.press(host, key, mods, Some(ch), None);
				}
				let delay = TYPE_DELAY_MS * text.chars().count() as f64;
				(
					Ok(Some(json!({ "focused": dump::focused_json(self.doc.ui()) }))),
					Self::after(host, delay),
				)
			},
			Op::Preedit(text) => {
				let end = text.len();
				self.inject(host, Event::Preedit { text: text.clone(), cursor: Some((end, end)) });
				done(Ok(None))
			},
			Op::Commit { text, key: None } => {
				self.inject(host, Event::Text(text.clone()));
				done(Ok(None))
			},
			Op::Commit { text, key: Some(combo) } => match synth::combo(combo) {
				Ok((key, mods)) => {
					self.press(host, key, mods, None, Some(text));
					done(Ok(None))
				},
				Err(message) => done(Err(message)),
			},
			Op::WindowFocus(on) => {
				self.inject(host, Event::WindowFocus(*on));
				done(Ok(None))
			},
			Op::Appearance(dark) => {
				self.inject(host, Event::Appearance { dark: *dark });
				done(Ok(None))
			},
			Op::ReduceMotion(on) => {
				self.inject(host, Event::ReduceMotion(*on));
				done(Ok(None))
			},
			Op::ReduceTransparency(on) => {
				self.inject(host, Event::ReduceTransparency(*on));
				done(Ok(None))
			},
			Op::IncreaseContrast(on) => {
				self.inject(host, Event::IncreaseContrast(*on));
				done(Ok(None))
			},
			Op::DifferentiateWithoutColor(on) => {
				self.inject(host, Event::DifferentiateWithoutColor(*on));
				done(Ok(None))
			},
			Op::FreezeAnims => {
				self.timeline.freeze(self.now);
				done(Ok(None))
			},
			Op::Thaw => {
				self.timeline.thaw(self.now);
				host.request_frame();
				done(Ok(None))
			},
			Op::MotionAt(ms) => {
				self.timeline.freeze(self.now);
				self.doc.ui().seek_animations(*ms);
				host.request_frame();
				done(Ok(None))
			},
			Op::Menu(id) => match self.doc.menus().and_then(|menus| menus.find(id)) {
				Some(in_popup) => {
					if in_popup {
						// `MenuClosed` follows.
						self.close_popup(host);
					}
					self.inject(host, Event::Menu(id.clone()));
					done(Ok(None))
				},
				None => done(Err(format!("no enabled menu item `{id}`"))),
			},
			Op::MenuClose => {
				if self.doc.menus().is_some_and(|menus| menus.popup_open()) {
					self.close_popup(host);
					done(Ok(None))
				} else {
					done(Err("menu-close: no open context menu".to_owned()))
				}
			},
			Op::A11y { action, selector, data } => {
				let request = match dump::a11y_request(self.doc.ui(), selector, *action, data) {
					Ok(request) => request,
					Err(message) => return done(Err(message)),
				};
				if self.inject(host, Event::AccessibilityAction(request)) {
					done(Ok(Some(json!({ "focused": dump::focused_json(self.doc.ui()) }))))
				} else {
					done(Err(format!("{op}: not performed (not exposed, or no such action)")))
				}
			},
			Op::Drop { target, data, op, hold } => {
				let at = match target {
					ClickTarget::At(at) => *at,
					ClickTarget::Selector(selector) => match dump::center_of(self.doc.ui(), selector) {
						Ok(at) => at,
						Err(message) => return done(Err(message)),
					},
				};
				let pos = point(at);
				for event in synth::drag_in(pos, data, *op) {
					self.inject(host, event);
				}
				let answer = self.doc.ui().input().drop_operation();
				let Some(op) = answer else {
					self.inject(host, Event::DragLeave);
					return done(Err(synth::drop_rejected(pos)));
				};
				if *hold {
					return done(Ok(Some(
						json!({ "at": at, "op": scenario::drop_op_name(op), "held": true }),
					)));
				}
				self.inject(host, Event::Drop { pos, data: data.clone(), op });
				done(Ok(Some(json!({ "at": at, "op": scenario::drop_op_name(op) }))))
			},
			Op::DragEnd(op) => {
				if self.doc.ui().input().drag_out().is_none() {
					return done(Err("drag-end: no drag out of the window in progress".to_owned()));
				}
				// The window releases the button the drag loop swallowed.
				self.inject(host, Event::DragEnded(*op));
				self.live.pressed = false;
				done(Ok(None))
			},
			Op::Clipboard(fill) => done(fill.data().map(|data| {
				host.set_clipboard(&data);
				None
			})),
			Op::Shot(name) => done(self.shot(name)),
			Op::Record(_) => done(Err(
				"record: headless only (`shot` and `serve` film on their virtual clock); film a \
				 window with the system's screen recording"
					.to_owned(),
			)),
			// Routed to the hub, never here.
			Op::Target(_) => done(Ok(None)),
		}
	}

	/// Moves the injected pointer to `to` in `steps` interpolated moves
	/// (Playwright `mouse.move`).
	fn move_to(&mut self, host: &mut Host, to: [f32; 2], steps: u32, mods: platform::Modifiers) {
		let from = self.live.pointer;
		let steps = steps.max(1);
		for i in 1..=steps {
			let t = i as f32 / steps as f32;
			let at = [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t];
			let (pressed, pointer) = (self.live.pressed, Pointer::MOUSE);
			self.inject(host, Event::PointerMove { pos: point(at), pressed, pointer, mods });
		}
		self.live.pointer = to;
	}

	/// Moves the injected pointer to `to` in one move (the cursor sits where
	/// a trackpad gesture happens); returns it as a view point.
	fn move_to_point(&mut self, host: &mut Host, to: [f32; 2]) -> Point {
		self.move_to(host, to, 1, platform::Modifiers::default());
		point(to)
	}

	/// Injects a gesture's leading events now and schedules the rest one
	/// display frame (or more) apart: what the reply waits for, if any.
	fn play(&mut self, host: &mut Host, mut script: Script) -> Option<Wait<D>> {
		let lead = script.iter().take_while(|(frames, _)| *frames == 0).count();
		for (_, event) in script.drain(..lead) {
			self.inject(host, event);
		}
		let delay = f64::from(script.first()?.0) * FRAME_MS / 1000.0;
		host.request_frame_after(delay);
		Some(Wait::Play { script: script.into(), at: host.now() + delay })
	}

	/// Presses or releases an injected button at the pointer; `clicks` is the
	/// AppKit click count.
	fn button(
		&mut self,
		host: &mut Host,
		down: bool,
		clicks: u32,
		button: PointerButton,
		mods: platform::Modifiers,
	) {
		let (pos, pointer) = (point(self.live.pointer), Pointer::MOUSE);
		if button == PointerButton::Primary {
			self.live.pressed = down;
		}
		self.inject(
			host,
			if down {
				Event::PointerDown { pos, button, clicks, pointer, mods }
			} else {
				Event::PointerUp { pos, button, pointer, mods }
			},
		);
	}

	/// One key press as AppKit delivers it: key down; unconsumed, a focused
	/// field gets the IME's `commit`, if it commits on the key, then the key
	/// binding's command or the typed text (and ⌘ menu equivalents reach the
	/// Edit menu's actions without one); key up.
	fn press(
		&mut self,
		host: &mut Host,
		key: platform::Key,
		mods: platform::Modifiers,
		typed: Option<char>,
		commit: Option<&str>,
	) {
		let chars = typed
			.map(String::from)
			.or_else(|| synth::key_text(key, mods))
			.unwrap_or_default();
		let (code, unshifted) = key.us_physical();
		let down =
			Event::Key { key, code, unshifted, chars: chars.clone(), mods, repeat: false, down: true };
		let handled = self.inject(host, down);
		let field = self.doc.ui().input().caret().is_some();
		let command = synth::edit_command(key, mods);
		let menu = mods.meta
			&& matches!(
				command,
				Some(
					EditCommand::SelectAll
						| EditCommand::Copy
						| EditCommand::Cut
						| EditCommand::Paste
						| EditCommand::Undo
						| EditCommand::Redo
				)
			);
		if !handled
			&& field
			&& let Some(text) = commit
		{
			self.inject(host, Event::Text(text.to_owned()));
		}
		if !handled && (field || menu) {
			match command {
				Some(command) => {
					self.inject(host, Event::Command(command));
				},
				None if !chars.is_empty() => {
					self.inject(host, Event::Text(chars.clone()));
				},
				None => {},
			}
		}
		self.inject(host, Event::Key {
			key,
			code,
			unshifted,
			chars,
			mods,
			repeat: false,
			down: false,
		});
	}

	/// `shot <name>`: brings the document up to date and renders it at the
	/// window's pixel size to `<out>/<name>.png` plus its layout dump.
	fn shot(&mut self, name: &str) -> Result<Option<Value>, String> {
		let (out, page) = shot_target().ok_or("no control hub")?;
		let now = self.doc_now();
		self.update_doc(now);
		let (gpu, renderer) = (&self.gpu, &mut self.renderer);
		let image = capture(&mut self.doc, gpu, renderer, self.transparent, self.now, Caret::Hidden);
		self.stale = true;
		write_shot(self.doc.ui(), &image, &out, page, "live", name).map(Some)
	}

	/// `stats`: clocks, frames, document size, viewport, pointer, cursor,
	/// what keeps frames coming, the drag out of the window, the renderer's
	/// GPU memory and what the extensions add (`stencil-webview`'s web
	/// views, [`Extension::stats`](crate::Extension::stats)).
	fn stats(&mut self) -> Value {
		let (now, doc_now, frozen, frames) =
			(self.now, self.doc_now(), self.timeline.frozen(), self.perf.frames());
		let (name, pointer) = (self.name, self.live.pointer);
		let next = self.doc.ui().next_timer_due();
		let doc = self.doc.ui();
		let mut stats = json!({
			"target": name,
			"now": now,
			"docNow": doc_now,
			"frozen": frozen,
			"frames": frames,
			"nodes": doc.nodes.len(),
			"images": doc.images.len(),
			"viewport": [doc.viewport[0], doc.viewport[1], doc.scale],
			"pointer": pointer,
			"cursor": doc.input().cursor().to_string(),
			"animating": control::animating_json(doc, next, doc_now),
			"drag": control::drag_json(doc),
			"gpu": control::gpu_json(&self.gpu, &self.renderer, doc),
		});
		if let Value::Object(map) = &mut stats {
			self.extensions.stats(self.doc.ui(), map);
		}
		stats
	}
}

/// The GPU device opening on a thread of its own (its error as text).
pub type GpuOpening = std::thread::JoinHandle<Result<Gpu, String>>;

/// Starts opening the GPU device `choice` picks ([`App::gpu_choice`], called
/// on that thread) on a thread of its own, so it overlaps the app's boot
/// and the platform's launch instead of preceding them. The first frame
/// waits for it, so the thread runs in [`Qos::Interactive`].
///
/// # Errors
/// The thread could not be spawned.
pub fn open_gpu(choice: fn() -> GpuChoice) -> std::io::Result<GpuOpening> {
	Builder::new("stencil-gpu-open", Qos::Interactive).spawn(move || {
		let _span = tracing::debug_span!("gpu_open").entered();
		let choice = choice();
		// Linux: on the display server connection the window presents to
		// (GL binds its EGL display to it); Vulkan alone would not need it.
		#[cfg(target_os = "linux")]
		let gpu = match stencil_platform::gpu_display() {
			// SAFETY: the platform's connection lives for the process.
			Ok(stencil_platform::GpuDisplay::Wayland(display)) => unsafe {
				Gpu::new_on_wayland(display, choice)
			},
			// SAFETY: as above.
			Ok(stencil_platform::GpuDisplay::Xcb { connection, screen }) => unsafe {
				Gpu::new_on_xcb(connection, screen, choice)
			},
			Err(_) => Gpu::with_choice(choice),
		};
		#[cfg(not(target_os = "linux"))]
		let gpu = Gpu::with_choice(choice);
		let gpu = gpu.map_err(|err| err.to_string());
		crate::perf::launch_mark("gpu");
		gpu
	})
}

/// Starts the app's main window and the control hub, serving the control
/// endpoint when given (shots to `out`), delivering the launch's open
/// requests `opens` once it attached; never returns. The window waits for
/// `gpu` only when it attaches, except on Windows: a window with a material
/// has no redirection surface, which only Direct3D 12's swapchains draw in
/// ([`Gpu::direct_composition`]), so the device opens first and a window on
/// the Vulkan or OpenGL fallback goes without its material.
pub fn run<A: App>(
	app: A,
	gpu: GpuOpening,
	listener: Option<Listener>,
	out: PathBuf,
	opens: Vec<Event>,
) -> ! {
	if let Some(listener) = &listener {
		listener.announce(A::NAME);
	}
	install(listener, A::NAME, out, Commands::of::<A>());
	let options = A::window();
	#[cfg(windows)]
	let (gpu, options) = {
		let gpu = opened::<A>(gpu);
		let material = options.material.filter(|_| gpu.direct_composition());
		(gpu, WindowOptions { material, ..options })
	};
	stencil_platform::run(options.clone(), Launch::<A> {
		pending: Some((app, gpu, options, opens)),
		window:  None,
	})
}

/// The main window's GPU device until the window attaches: still opening on
/// its worker thread, joined on attach so the platform launches meanwhile.
#[cfg(not(windows))]
type Device = GpuOpening;
/// The main window's GPU device until the window attaches: open already,
/// since its backend decides the window's style ([`run`]).
#[cfg(windows)]
type Device = Gpu;

/// The device `opening` opened, waiting for it; alerts and exits the process
/// when there is none.
fn opened<A: App>(opening: GpuOpening) -> Gpu {
	let joined = tracing::debug_span!("gpu_join").entered();
	let gpu = match opening.join() {
		Ok(Ok(gpu)) => gpu,
		Ok(Err(err)) => {
			tracing::error!(app = A::NAME, error = %err, "no GPU");
			stencil_sys::console::alert(A::DISPLAY_NAME, &format!("no GPU: {err}"));
			std::process::exit(1);
		},
		Err(panic) => std::panic::resume_unwind(panic),
	};
	drop(joined);
	crate::perf::launch_mark("gpu_joined");
	gpu
}

/// The main window before and after it attaches: until then the booted
/// app, its GPU device, the window's options and the launch's open
/// requests; from then on the [`DocWindow`] every callback goes to (the
/// platform drops events and resizes before attaching).
struct Launch<A: App> {
	/// What the window is built from once it attaches.
	pending: Option<(A, Device, WindowOptions, Vec<Event>)>,
	/// The window, once attached.
	window:  Option<DocWindow<A>>,
}

impl<A: App> stencil_platform::App for Launch<A> {
	fn attached(&mut self, host: &mut Host) {
		let Some((app, gpu, options, opens)) = self.pending.take() else {
			return;
		};
		#[cfg(not(windows))]
		let gpu = opened::<A>(gpu);
		tracing::info!(app = A::NAME, "window opening");
		let _span = tracing::debug_span!("window_attach").entered();
		self
			.window
			.insert(DocWindow::app(Rc::new(gpu), app, &options).opening(opens))
			.attached(host);
	}

	fn resized(&mut self, host: &mut Host, size: stencil_platform::Size, scale: f64) {
		if let Some(window) = &mut self.window {
			window.resized(host, size, scale);
		}
	}

	fn frame(&mut self, host: &mut Host, time: stencil_platform::FrameTime) {
		if let Some(window) = &mut self.window {
			window.frame(host, time);
		}
	}

	fn event(&mut self, host: &mut Host, event: Event) -> bool {
		self
			.window
			.as_mut()
			.is_some_and(|window| window.event(host, event))
	}

	fn wake(&mut self, host: &mut Host) {
		if let Some(window) = &mut self.window {
			window.wake(host);
		}
	}

	#[cfg(target_os = "android")]
	fn surface_destroyed(&mut self, host: &mut Host) {
		if let Some(window) = &mut self.window {
			window.surface_destroyed(host);
		}
	}

	#[cfg(target_os = "android")]
	fn surface_created(&mut self, host: &mut Host) {
		if let Some(window) = &mut self.window {
			window.surface_created(host);
		}
	}
}
