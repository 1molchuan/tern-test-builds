//! A virtual desktop, for hosts where nobody is signed in to one: an X
//! server that draws to memory (Xvfb) and the desktop installed here, started
//! on it when a viewer asks for [`Display::VIRTUAL_ID`].
//!
//! The process keeps one, which every viewer shares, and it outlives them:
//! programs run in it, and a viewer leaves by hiding its block or losing its
//! connection. It ends when
//!
//! - its desktop does (the person logs out),
//! - no viewer watched it and no window was open in it for [`UNUSED`],
//! - or the process stops ([`leave`]).
//!
//! What it takes to reach it is on disk (a [`Record`]), so a process that
//! replaced this one by `exec`, or one started after this one crashed, takes
//! it over ([`resume`]).
//!
//! Only this user reaches the server: it listens on no network, and asks for
//! a random cookie kept in files only the user may read.

use std::{
	ffi::OsString,
	fs::{self, File},
	io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _},
	os::unix::net::UnixStream,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicUsize, Ordering},
	},
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use stencil_os::process::Signal;
use stencil_thread::{Builder, Qos};
use x11rb::{
	protocol::xproto::{AtomEnum, ConnectionExt as _},
	rust_connection::{DefaultStream, RustConnection},
};

use super::{X, monitors};
use crate::{Display, Failure, FailureKind, Rect};

/// The size a virtual desktop starts at. Its own display settings change it.
const SIZE: [u32; 2] = [1920, 1080];

/// The display numbers tried, away from those display managers and SSH's X11
/// forwarding (from 10) hand out.
const NUMBERS: std::ops::Range<u32> = 90..190;

/// How long the X server may take to say it is ready.
const SERVER_START: Duration = Duration::from_secs(10);

/// How long the desktop may take to put up its window manager before it is
/// shown as it is.
const DESKTOP_START: Duration = Duration::from_secs(10);

/// How often a start is looked at.
const POLL: Duration = Duration::from_millis(50);

/// How often the watch looks whether the desktop still runs.
const TICK: Duration = Duration::from_secs(2);

/// How often the watch looks for open windows while nobody views.
const USE_CHECK: Duration = Duration::from_secs(30);

/// How long a desktop with no viewer and no window open is kept.
const UNUSED: Duration = Duration::from_mins(10);

/// How long a process may take to end before it is killed.
const END: Duration = Duration::from_secs(2);

/// The X server.
const SERVER: &str = "Xvfb";

/// The desktops that run without a GPU on an X server already there, the
/// ones that ask least of software rendering first; window managers alone
/// last.
const DESKTOPS: [&str; 8] = [
	"startxfce4",
	"mate-session",
	"startlxqt",
	"startlxde",
	"startplasma-x11",
	"icewm-session",
	"openbox-session",
	"fluxbox",
];

/// What installs the server and a desktop as root, by package manager. Without
/// what the desktop only recommends where that is a display manager and a
/// screen locker, which a server has no use for.
const INSTALLS: [(&str, &str); 4] = [
	("apt-get", "apt install --no-install-recommends xvfb xfce4 xfce4-terminal dbus-x11"),
	(
		"dnf",
		"dnf install --setopt=install_weak_deps=False xorg-x11-server-Xvfb xfce4-session xfwm4 \
		 xfdesktop xfce4-panel xfce4-terminal dbus-daemon",
	),
	("pacman", "pacman -S xorg-server-xvfb xfce4"),
	("apk", "apk add xvfb xfce4 xfce4-terminal dbus"),
];

/// This process's virtual desktop.
static CURRENT: Mutex<Option<Arc<Desktop>>> = Mutex::new(None);

/// How a client reaches a virtual desktop's X server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
	/// Its display number.
	number: u32,
	/// Its `MIT-MAGIC-COOKIE-1`.
	cookie: [u8; 16],
}

impl Address {
	/// A connection to the server and its screen's index.
	pub(super) fn connect(&self) -> Result<(RustConnection, usize), Failure> {
		let refused = |error: &dyn std::fmt::Display| {
			Failure::new(
				FailureKind::DisplayGone,
				stencil_i18n::tr!(
					"x11.connection_failed",
					target = format!(":{}", self.number),
					error = stencil_i18n::Arg::display(&error)
				),
			)
		};
		let stream = UnixStream::connect(socket(self.number)).map_err(|e| refused(&e))?;
		let (stream, _) = DefaultStream::from_unix_stream(stream).map_err(|e| refused(&e))?;
		let conn = RustConnection::connect_to_stream_with_auth_info(
			stream,
			0,
			b"MIT-MAGIC-COOKIE-1".to_vec(),
			self.cookie.to_vec(),
		)
		.map_err(|e| refused(&e))?;
		Ok((conn, 0))
	}
}

/// The socket X display `number` listens on.
fn socket(number: u32) -> PathBuf {
	PathBuf::from(format!("/tmp/.X11-unix/X{number}"))
}

/// A process told from a later one with its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Process {
	/// Its id.
	pid:   u32,
	/// When it started ([`stencil_os::process::birth`]).
	birth: u64,
}

impl Process {
	/// The running process `pid`.
	fn of(pid: u32) -> Option<Self> {
		Some(Self { pid, birth: stencil_os::process::birth(pid)? })
	}

	/// Whether it still runs. A child of this process that ended is reaped:
	/// a desktop taken over after an `exec` has no `Child` to do it.
	fn runs(self) -> bool {
		if let Ok(pid) = libc::pid_t::try_from(self.pid) {
			// SAFETY: plain syscall without a status to write; a process that
			// is no child of this one only fails it.
			unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
		}
		stencil_os::process::birth(self.pid) == Some(self.birth)
	}

	/// Ends it, and the process group it leads.
	fn end(self) {
		for signal in [Signal::Terminate, Signal::Kill] {
			if !self.runs() {
				return;
			}
			let _ = stencil_os::process::signal_group(self.pid, signal);
			let until = Instant::now() + END;
			while self.runs() && Instant::now() < until {
				std::thread::sleep(POLL);
			}
		}
	}
}

/// What is on disk about a virtual desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Record {
	/// The process keeping it: the same one after an `exec`.
	owner:   Process,
	/// Its X server.
	server:  Process,
	/// Its desktop.
	desktop: Process,
	/// How to reach it.
	address: Address,
}

impl Record {
	/// The record's file in `dir`.
	fn path(dir: &Path, number: u32) -> PathBuf {
		dir.join(format!("desktop-{number}"))
	}

	/// Its text: a process a line (id, start), then the cookie.
	fn encode(&self) -> String {
		let line = |p: Process| format!("{} {}\n", p.pid, p.birth);
		format!(
			"{}{}{}{:032x}\n",
			line(self.owner),
			line(self.server),
			line(self.desktop),
			u128::from_be_bytes(self.address.cookie)
		)
	}

	/// The record of display `number` that `text` is.
	fn decode(number: u32, text: &str) -> Option<Self> {
		let mut lines = text.lines();
		let mut process = || {
			let (pid, birth) = lines.next()?.split_once(' ')?;
			Some(Process { pid: pid.parse().ok()?, birth: birth.parse().ok()? })
		};
		let (owner, server, desktop) = (process()?, process()?, process()?);
		let cookie = u128::from_str_radix(lines.next()?, 16).ok()?.to_be_bytes();
		Some(Self { owner, server, desktop, address: Address { number, cookie } })
	}

	/// Writes it into `dir`.
	fn write(&self, dir: &Path) -> std::io::Result<()> {
		write_private(&Self::path(dir, self.address.number), self.encode().as_bytes())
	}
}

/// Replaces the file at `path` with one only this user may read.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
	// One that exists would keep its permissions.
	let _ = fs::remove_file(path);
	stencil_os::fs::private_files()
		.write(true)
		.create_new(true)
		.open(path)?
		.write_all(bytes)
}

/// Where virtual desktops keep their records, cookies and logs.
fn dir() -> Option<PathBuf> {
	stencil_os::user::Env::current().state_dir("stencil-screen")
}

/// The cookie file of display `number`, for its server and its programs.
fn authority(dir: &Path, number: u32) -> PathBuf {
	dir.join(format!("desktop-{number}.xauth"))
}

/// An Xauthority entry with `cookie` for every address and display.
fn xauth(cookie: &[u8; 16]) -> Vec<u8> {
	/// `FamilyWild`.
	const ANY: u16 = 0xffff;
	let mut entry = ANY.to_be_bytes().to_vec();
	for field in [&b""[..], b"", b"MIT-MAGIC-COOKIE-1", cookie] {
		#[expect(clippy::cast_possible_truncation, reason = "the fields above are short")]
		entry.extend((field.len() as u16).to_be_bytes());
		entry.extend(field);
	}
	entry
}

/// A running virtual desktop.
struct Desktop {
	/// What is on disk about it.
	record:  Record,
	/// Where.
	dir:     PathBuf,
	/// The viewers sharing it.
	viewers: AtomicUsize,
	/// It ended.
	over:    AtomicBool,
}

/// A viewer of the virtual desktop, counted until dropped.
pub struct Viewer(Arc<Desktop>);

impl Viewer {
	/// How to reach the desktop.
	pub fn address(&self) -> &Address {
		&self.0.record.address
	}
}

impl Drop for Viewer {
	fn drop(&mut self) {
		self.0.viewers.fetch_sub(1, Ordering::Relaxed);
	}
}

impl Desktop {
	/// Keeps the desktop of `record`, watching it on a thread of its own.
	fn keep(record: Record, dir: PathBuf) -> std::io::Result<Arc<Self>> {
		record.write(&dir)?;
		let desktop =
			Arc::new(Self { record, dir, viewers: AtomicUsize::new(0), over: AtomicBool::new(false) });
		let watched = Arc::clone(&desktop);
		Builder::new("virtual-desktop", Qos::Utility).spawn(move || watched.watch())?;
		Ok(desktop)
	}

	/// Whether it can be shared.
	fn runs(&self) -> bool {
		!self.over.load(Ordering::Relaxed) && self.record.server.runs() && self.record.desktop.runs()
	}

	/// Ends it once its desktop did, or nobody used it for [`UNUSED`].
	fn watch(&self) {
		let mut used = Instant::now();
		let mut checked = Instant::now();
		while !self.over.load(Ordering::Relaxed) {
			std::thread::sleep(TICK);
			let now = Instant::now();
			if self.viewers.load(Ordering::Relaxed) > 0 {
				used = now;
			} else if now >= checked + USE_CHECK {
				checked = now;
				if windows(&self.record.address) {
					used = now;
				}
			}
			if self.runs() && now < used + UNUSED {
				continue;
			}
			// Viewers come under the lock: none is on its way in.
			let mut current = CURRENT.lock();
			if self.runs() && self.viewers.load(Ordering::Relaxed) > 0 {
				used = now;
				continue;
			}
			tracing::info!(number = self.record.address.number, "virtual desktop ended");
			self.end();
			if current
				.as_ref()
				.is_some_and(|kept| std::ptr::eq(Arc::as_ptr(kept), self))
			{
				*current = None;
			}
		}
	}

	/// Ends its programs and forgets it.
	fn end(&self) {
		if !self.over.swap(true, Ordering::Relaxed) {
			end(&self.record, &self.dir);
		}
	}
}

/// Ends the desktop of `record` and removes its files from `dir`.
fn end(record: &Record, dir: &Path) {
	// The desktop first: it ends what it started, while its server is there.
	record.desktop.end();
	record.server.end();
	let number = record.address.number;
	let _ = fs::remove_file(Record::path(dir, number));
	let _ = fs::remove_file(authority(dir, number));
}

/// Whether a program has a window open on the desktop at `address`: one its
/// window manager lists that is not the desktop's own background or panel.
fn windows(address: &Address) -> bool {
	let Ok(x) = X::on(address) else {
		return false;
	};
	let atom = |name: &str| {
		let atom = x
			.conn
			.intern_atom(true, name.as_bytes())
			.ok()?
			.reply()
			.ok()?
			.atom;
		(atom != x11rb::NONE).then_some(atom)
	};
	let list = |window, property, kind: AtomEnum| -> Vec<u32> {
		x.conn
			.get_property(false, window, property, kind, 0, 1024)
			.ok()
			.and_then(|cookie| cookie.reply().ok())
			.and_then(|reply| Some(reply.value32()?.collect()))
			.unwrap_or_default()
	};
	let Some(clients) = atom("_NET_CLIENT_LIST") else {
		return false;
	};
	let kind = atom("_NET_WM_WINDOW_TYPE");
	let own = [atom("_NET_WM_WINDOW_TYPE_DESKTOP"), atom("_NET_WM_WINDOW_TYPE_DOCK")];
	list(x.root, clients, AtomEnum::WINDOW)
		.into_iter()
		.any(|window| {
			!kind
				.map_or_default(|kind| list(window, kind, AtomEnum::ATOM))
				.into_iter()
				.any(|kind| own.contains(&Some(kind)))
		})
}

/// Whether a window manager runs on the desktop at `address`.
fn managed(address: &Address) -> bool {
	let Ok(x) = X::on(address) else {
		return false;
	};
	x.conn
		.intern_atom(true, b"_NET_SUPPORTING_WM_CHECK")
		.ok()
		.and_then(|cookie| cookie.reply().ok())
		.filter(|reply| reply.atom != x11rb::NONE)
		.and_then(|reply| {
			x.conn
				.get_property(false, x.root, reply.atom, AtomEnum::WINDOW, 0, 1)
				.ok()?
				.reply()
				.ok()
		})
		.is_some_and(|reply| reply.value_len > 0)
}

/// The programs a virtual desktop takes.
struct Programs {
	/// The X server.
	server:  PathBuf,
	/// The desktop.
	desktop: PathBuf,
	/// `dbus-run-session`, which gives the desktop a session bus of its own.
	bus:     Option<PathBuf>,
}

impl Programs {
	/// Those installed here.
	///
	/// # Errors
	///
	/// [`FailureKind::Unsupported`] with what to install when some are
	/// missing.
	fn find() -> Result<Self, Failure> {
		let path = search_path();
		let which = |name: &str| stencil_os::path::which(name, &path, None);
		let desktop = DESKTOPS.iter().find_map(|name| which(name));
		if let (Some(server), Some(desktop)) = (which(SERVER), desktop) {
			return Ok(Self { server, desktop, bus: which("dbus-run-session") });
		}
		let install = INSTALLS
			.iter()
			.find(|(manager, _)| which(manager).is_some())
			.map(|&(_, command)| as_root(command, stencil_os::user::uid() == 0));
		Err(Failure::new(FailureKind::Unsupported, match install {
			Some(command) => stencil_i18n::tr!("desktop.install_with", command = command),
			None => stencil_i18n::tr!("desktop.install").into_owned(),
		}))
	}
}

/// `command`, which only root may run, as a user who is `root` or not types
/// it: root needs no `sudo`, and a small system may have none.
fn as_root(command: &str, root: bool) -> String {
	if root {
		command.to_owned()
	} else {
		format!("sudo {command}")
	}
}

/// Where programs are looked for: this process's `PATH` and the system's
/// directories, which a service's may lack.
fn search_path() -> OsString {
	let mut path = std::env::var_os("PATH").unwrap_or_default();
	if !path.is_empty() {
		path.push(":");
	}
	path.push("/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin");
	path
}

/// The virtual display as the host lists it: at the running desktop's size,
/// else the one a new desktop gets.
fn listed(size: [u32; 2]) -> Display {
	Display {
		id:      Display::VIRTUAL_ID.to_owned(),
		name:    stencil_i18n::tr!("virtual.display_name").into_owned(),
		width:   size[0],
		height:  size[1],
		scale:   1.0,
		primary: false,
	}
}

/// The virtual display of the desktop running now, if one does.
pub fn running() -> Option<Display> {
	let current = CURRENT.lock().clone().filter(|desktop| desktop.runs())?;
	let size = X::on(&current.record.address)
		.and_then(|x| monitors(&x.conn, x.root))
		.ok()
		.and_then(|monitors| monitors.first().map(|m| m.rect))
		.map_or(SIZE, |Rect { width, height, .. }| [width, height]);
	Some(listed(size))
}

/// The virtual display of the running desktop, or of the one this host can
/// start.
///
/// # Errors
///
/// [`FailureKind::Unsupported`] with what to install when it can start none.
pub fn offered() -> Result<Display, Failure> {
	if let Some(display) = running() {
		return Ok(display);
	}
	Programs::find().map(|_| listed(SIZE))
}

/// Joins the virtual desktop, starting one when none runs.
///
/// # Errors
///
/// As [`offered`], and [`FailureKind::Other`] when it does not start.
pub fn join() -> Result<Viewer, Failure> {
	let mut current = CURRENT.lock();
	let desktop = match current.take().filter(|desktop| desktop.runs()) {
		Some(desktop) => desktop,
		None => match adopt() {
			Some(desktop) => desktop,
			None => start()?,
		},
	};
	desktop.viewers.fetch_add(1, Ordering::Relaxed);
	*current = Some(Arc::clone(&desktop));
	Ok(Viewer(desktop))
}

/// Takes over the virtual desktop this process kept before it `exec`ed, or
/// one whose process is gone, so that it still ends when nobody uses it.
pub fn resume() {
	let mut current = CURRENT.lock();
	if current.is_none() {
		*current = adopt();
	}
}

/// Leaves the virtual desktop as this process ends: ends it when the process
/// was `stopped`, and otherwise only when no program has a window open in it
/// (a later process takes it over).
pub fn leave(stopped: bool) {
	let Some(desktop) = CURRENT.lock().take() else {
		return;
	};
	if stopped || !windows(&desktop.record.address) {
		desktop.end();
	}
}

/// The desktop on record that this process may keep. Records of desktops that
/// ended are removed.
fn adopt() -> Option<Arc<Desktop>> {
	let dir = dir()?;
	let me = Process::of(std::process::id())?;
	let mut kept = None;
	for entry in fs::read_dir(&dir).ok()?.flatten() {
		let name = entry.file_name();
		let Some(number) = name
			.to_str()
			.and_then(|name| name.strip_prefix("desktop-")?.parse().ok())
		else {
			continue;
		};
		let Some(record) = fs::read_to_string(entry.path())
			.ok()
			.and_then(|text| Record::decode(number, &text))
		else {
			continue;
		};
		// Another daemon of this user's keeps that one.
		if record.owner != me && record.owner.runs() {
			continue;
		}
		if !record.server.runs() || !record.desktop.runs() || record.address.connect().is_err() {
			end(&record, &dir);
			continue;
		}
		if kept.is_none() {
			tracing::info!(number, "virtual desktop taken over");
			kept = Desktop::keep(Record { owner: me, ..record }, dir.clone())
				.inspect_err(|error| tracing::warn!(%error, "cannot keep the virtual desktop"))
				.ok();
		}
	}
	kept
}

/// Starts a virtual desktop.
fn start() -> Result<Arc<Desktop>, Failure> {
	let _span = tracing::debug_span!("virtual_desktop_start").entered();
	let programs = Programs::find()?;
	let failed = |error: &dyn std::fmt::Display| {
		Failure::new(
			FailureKind::Other,
			stencil_i18n::tr!("desktop.start_failed", error = stencil_i18n::Arg::display(&error)),
		)
	};
	let dir = dir().ok_or_else(|| failed(&std::io::Error::from(std::io::ErrorKind::NotFound)))?;
	stencil_os::fs::private_dirs()
		.recursive(true)
		.create(&dir)
		.map_err(|e| failed(&e))?;
	let me =
		Process::of(std::process::id()).ok_or_else(|| failed(&std::io::Error::last_os_error()))?;
	let log = Log::create(&dir).map_err(|e| failed(&e))?;
	let (server, address) = start_server(&programs.server, &dir, &log)?;
	let number = address.number;
	let authority = authority(&dir, number);
	// Its server ends with a desktop that does not come up.
	let abandon = |failure: Failure| {
		server.end();
		let _ = fs::remove_file(&authority);
		failure
	};
	let desktop = log
		.pair()
		.and_then(|(out, err)| {
			let mut command = desktop_command(&programs);
			command
				.env("DISPLAY", format!(":{number}"))
				.env("XAUTHORITY", &authority)
				.stdin(Stdio::null())
				.stdout(out)
				.stderr(err);
			spawn(&mut command)
		})
		.map_err(|e| abandon(failed(&e)))?;
	let record = Record { owner: me, server, desktop, address };
	let until = Instant::now() + DESKTOP_START;
	while !managed(&record.address) && Instant::now() < until {
		if !desktop.runs() {
			return Err(abandon(Failure::new(
				FailureKind::Other,
				stencil_i18n::tr!("desktop.quit", program = name(&programs.desktop), log = log.tail()),
			)));
		}
		std::thread::sleep(POLL);
	}
	tracing::info!(number, desktop = %programs.desktop.display(), "virtual desktop started");
	Desktop::keep(record.clone(), dir.clone()).map_err(|e| {
		end(&record, &dir);
		failed(&e)
	})
}

/// Starts the X server on a free display number, waiting until it is ready.
fn start_server(program: &Path, dir: &Path, log: &Log) -> Result<(Process, Address), Failure> {
	let failed = |detail: String| {
		Failure::new(
			FailureKind::Other,
			stencil_i18n::tr!("desktop.quit", program = name(program), log = detail),
		)
	};
	let mut cookie = [0; 16];
	File::open("/dev/urandom")
		.and_then(|mut random| random.read_exact(&mut cookie))
		.map_err(|e| failed(e.to_string()))?;
	let [width, height] = SIZE;
	for number in NUMBERS {
		// Another server's, running or crashed.
		if socket(number).exists() || Path::new(&format!("/tmp/.X{number}-lock")).exists() {
			continue;
		}
		let authority = authority(dir, number);
		write_private(&authority, &xauth(&cookie)).map_err(|e| failed(e.to_string()))?;
		let (_, err) = log.pair().map_err(|e| failed(e.to_string()))?;
		let mut command = Command::new(program);
		command
			.arg(format!(":{number}"))
			.args(["-screen", "0", &format!("{width}x{height}x24")])
			// Keeps going while no client is connected, blanks nothing.
			.args(["-noreset", "-s", "0", "-nolisten", "tcp"])
			.arg("-auth")
			.arg(&authority)
			// Writes the number to its output once it takes connections.
			.args(["-displayfd", "1"])
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.stderr(err);
		let mut child = detach(&mut command)
			.spawn()
			.map_err(|e| failed(e.to_string()))?;
		let (ready, answer) = flume::bounded(1);
		if let Some(out) = child.stdout.take() {
			// Ends with the line, or with the server.
			let _ = Builder::new("virtual-desktop-ready", Qos::User).spawn(move || {
				let mut line = String::new();
				let read = BufReader::new(out).read_line(&mut line);
				let _ = ready.send(read.is_ok_and(|n| n > 0));
			});
		}
		let up = answer.recv_timeout(SERVER_START).unwrap_or(false);
		match Process::of(child.id()) {
			Some(server) if up => return Ok((server, Address { number, cookie })),
			server => {
				if let Some(server) = server {
					server.end();
				}
				let _ = fs::remove_file(&authority);
				// Someone else took the number meanwhile: the next one.
				if !socket(number).exists() {
					return Err(failed(log.tail()));
				}
			},
		}
	}
	Err(failed(stencil_i18n::tr!("desktop.no_number").into_owned()))
}

/// The command that runs the desktop, without what names another session.
fn desktop_command(programs: &Programs) -> Command {
	let mut command = match &programs.bus {
		Some(bus) => {
			let mut command = Command::new(bus);
			command
				.arg("--")
				.arg(&programs.desktop)
				.env_remove("DBUS_SESSION_BUS_ADDRESS");
			command
		},
		None => Command::new(&programs.desktop),
	};
	for name in [
		"WAYLAND_DISPLAY",
		"XDG_CURRENT_DESKTOP",
		"XDG_SESSION_DESKTOP",
		"DESKTOP_SESSION",
		"HYPRLAND_INSTANCE_SIGNATURE",
	] {
		command.env_remove(name);
	}
	command
		.env("XDG_SESSION_TYPE", "x11")
		.env("PATH", search_path());
	// A service often has no locale, and programs in the C one take no text
	// beyond ASCII.
	let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
	if !["LC_ALL", "LC_CTYPE", "LANG"].into_iter().any(set) {
		command.env("LANG", "C.UTF-8");
	}
	if let Some(home) = stencil_os::user::home() {
		command.current_dir(home);
	}
	command
}

/// Has `command`'s child lead a session of its own, with the open-file limit
/// the user's programs get.
fn detach(command: &mut Command) -> &mut Command {
	use std::os::unix::process::CommandExt as _;

	// SAFETY: `restore` is async-signal-safe and touches no memory of this
	// process, so it may run between fork and exec.
	unsafe { command.pre_exec(stencil_os::open_files::restore) };
	stencil_os::process::in_new_session(command)
}

/// Starts `command` in a session of its own.
fn spawn(command: &mut Command) -> std::io::Result<Process> {
	let child = detach(command).spawn()?;
	Process::of(child.id()).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
}

/// What `program` is called.
fn name(program: &Path) -> String {
	program
		.file_name()
		.unwrap_or_default()
		.to_string_lossy()
		.into_owned()
}

/// The file the server and the desktop write what they say to.
struct Log(PathBuf);

impl Log {
	/// The last bytes of the log a failure quotes from.
	const TAIL: u64 = 2048;

	/// An empty log in `dir`.
	fn create(dir: &Path) -> std::io::Result<Self> {
		let path = dir.join("desktop.log");
		write_private(&path, b"")?;
		Ok(Self(path))
	}

	/// Two handles that append to it: a program's output and errors.
	fn pair(&self) -> std::io::Result<(File, File)> {
		let file = File::options().append(true).open(&self.0)?;
		Ok((file.try_clone()?, file))
	}

	/// Its last lines.
	fn tail(&self) -> String {
		let mut bytes = Vec::new();
		let _ = File::open(&self.0).and_then(|mut file| {
			let len = file.metadata()?.len();
			file.seek(SeekFrom::Start(len.saturating_sub(Self::TAIL)))?;
			file.read_to_end(&mut bytes)
		});
		last_lines(&String::from_utf8_lossy(&bytes))
	}
}

/// The last three lines of `text` that say something.
fn last_lines(text: &str) -> String {
	let lines: Vec<&str> = text
		.lines()
		.map(str::trim)
		.filter(|line| !line.is_empty())
		.collect();
	lines[lines.len().saturating_sub(3)..].join("\n")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_record_reads_back() {
		let process = |pid| Process { pid, birth: u64::from(pid) * 7 };
		let record = Record {
			owner:   process(1),
			server:  process(2),
			desktop: process(3),
			// A leading zero byte must survive.
			address: Address {
				number: 90,
				cookie: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 255],
			},
		};
		assert_eq!(Record::decode(90, &record.encode()), Some(record));
		assert_eq!(Record::decode(90, "1 7\n2 14\n"), None);
	}

	#[test]
	fn a_cookie_file_matches_any_display() {
		let entry = xauth(&[7; 16]);
		assert_eq!(entry[..2], [0xff, 0xff]);
		assert_eq!(entry[2..6], [0; 4], "no address, no number");
		assert_eq!(entry[6..8], [0, 18]);
		assert_eq!(&entry[8..26], b"MIT-MAGIC-COOKIE-1");
		assert_eq!(entry[26..28], [0, 16]);
		assert_eq!(entry[28..], [7; 16]);
	}

	#[test]
	fn root_installs_without_sudo() {
		assert_eq!(as_root("apk add xvfb", true), "apk add xvfb");
		assert_eq!(as_root("apk add xvfb", false), "sudo apk add xvfb");
	}

	#[test]
	fn a_failure_quotes_the_last_lines() {
		assert_eq!(last_lines("a\n\nb\nc\n  d \n\n"), "b\nc\nd");
		assert_eq!(last_lines(""), "");
	}

	#[test]
	fn a_process_is_not_the_next_one_with_its_id() {
		let me = Process::of(std::process::id()).unwrap();
		assert!(me.runs());
		assert!(!Process { birth: me.birth + 1, ..me }.runs());
	}
}
