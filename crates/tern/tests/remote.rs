//! Remoting end to end: a real `tern remote serve --user` on localhost with
//! throwaway SSH keys. A client pins the host, logs in, runs programs,
//! types into one, lists directories, asks `tern whoami` inside a pane,
//! loses the connection (the service is killed) and gets it back with the
//! program still running; an image pasted alone into a program there that
//! reads no pastes reaches it as a file saved on the host, by its path (the
//! clipboard it would read is the host's); a link blacked out for a few
//! seconds says it stalled and carries on over the same connection; wrong
//! keys, users the policy denies and a changed host key are turned away (a
//! refusal naming the user asked for and the keys offered, the service's
//! log what each key lacked). Two people on two connections share one
//! session live; a window's shells there are the account's login shell,
//! and every split of the window rides its one connection. A Files tree
//! runs on the host: it lists, follows changes, renames and opens again
//! after the link comes back, and so does a screen session sharing the
//! host's (synthetic) display. A window's blocks on the host work there:
//! its Files pane, open before the host attached, lists the host's home
//! once the shell there reports it; a git block reads the host's repository
//! through its daemon; a task-manager block lists the host's processes,
//! sampled there, and the host signals them; a notebook block runs its
//! cells on the host's Python (skipped without one) and its kernel outlives
//! a dropped link. A state directory `tern remote install --allow` set up
//! keeps its host key across runs, and its policy lets the allowed user's
//! keys in and nobody else's.
//!
//! Through a Stencil relay on loopback (one for the whole run, its
//! certificate pinned), a host named by its endpoint id logs in without a
//! trust prompt, pins its key for the host's direct address too, and a
//! restart of the service (`SIGTERM`) tells the client so as it
//! reconnects; a host behind an HTTP proxy links to the relay through it.
//! The direct address a relayed connection moved to is dialed first by a
//! later process, and one that went stale falls back to the relay at once.
//!
//! The bound login (the proof in the hello) welcomes a client a round trip
//! sooner than the challenged one over a slow link, and a client or host
//! from before it still logs in with a current one.
//!
//! The system service (root: a real login with PAM, `utmpx` and the user's
//! uid) has its own test, ignored by default because it needs root:
//! `sudo -E cargo test -p stencil-tern --test it remote:: -- --ignored`.
#![cfg(unix)]

use std::{
	io::{BufRead as _, BufReader},
	net::{SocketAddr, UdpSocket},
	os::unix::fs::PermissionsExt as _,
	path::{Path, PathBuf},
	process::{Child, Command, Stdio},
	sync::{
		Arc, LazyLock,
		atomic::{AtomicBool, AtomicUsize, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use stencil_color::Rgba8;
use stencil_encoding::hex;
use stencil_files::{
	ops::{Op, UndoRecord},
	proto::{Change, Event as FsEvent, Opts, Prio, Request as FsRequest},
};
use stencil_net::{pins::KnownHosts, testing::relay::LoopbackRelay};
use stencil_screen::{
	Button, Buttons, Mods as ScreenMods,
	proto::{Event as ScreenEvent, Open, Request as ScreenRequest},
};
use stencil_sshkey::{Key, PrivateKey};
use stencil_term::{Config, SurfaceEnv, SurfaceMode, Terminal, Theme};
use stencil_tern::{
	browse::{Listing, Source},
	daemon::{
		client::{Client, Depth, FsSession, LinkState, ScreenSession, Update},
		identity::Method,
		remote::{
			Auth, ConnectError, Denial, DenialStage, HostSpec, Options, Unreachable, Way,
			connect_with, use_relay,
		},
		wire::Spawn,
	},
	layout::Axis,
	profile,
	session::{
		Session, Tab,
		file::{FileRef, Where},
		hosts::{self, HostId, host_of},
	},
	settings::Settings,
	view::{self, Tern},
};
use stencil_window::{ClipboardData, Doc, Image};

use crate::checkout;

/// How long a wait for something a test expects gives it before failing.
///
/// These tests run real hosts (a service, its daemon, shells, Python
/// kernels, relay links), and a full workspace run loads the machine
/// enough to slow them several times over: a short wait failed them on load
/// alone. A missing event still fails, after this.
const WAIT: Duration = Duration::from_secs(60);

/// The login shell the served account has (`SHELL` of the service, which
/// its daemon inherits in user mode): not the baked-in zsh, so a pane that
/// runs it ran the account's shell.
const ACCOUNT_SHELL: &str = "/bin/bash";

/// A `tern remote serve` process, killed when dropped.
struct Server {
	/// The process.
	child:       Child,
	/// Where it listens.
	port:        u16,
	/// Its host key.
	fingerprint: String,
	/// Its endpoint id (the host key).
	endpoint_id: String,
	/// Connections it logged in so far (its log says so for each).
	logins:      Arc<AtomicUsize>,
	/// Every line of its log so far.
	log:         Arc<parking_lot::Mutex<Vec<String>>>,
}

impl Server {
	/// Connections logged in so far, once its log shows at least
	/// `at_least` (or a few seconds passed: the log is read on a thread).
	fn logged_in(&self, at_least: usize) -> usize {
		let deadline = Instant::now() + Duration::from_secs(5);
		loop {
			let n = self.logins.load(Ordering::SeqCst);
			if n >= at_least || Instant::now() >= deadline {
				return n;
			}
			thread::sleep(Duration::from_millis(20));
		}
	}

	/// The first line of its log that `wanted` accepts, once there is one.
	fn logged(&self, what: &str, wanted: impl Fn(&str) -> bool) -> String {
		let deadline = Instant::now() + WAIT;
		loop {
			if let Some(line) = self.log.lock().iter().find(|l| wanted(l)) {
				return line.clone();
			}
			assert!(Instant::now() < deadline, "the service never logged {what}");
			thread::sleep(Duration::from_millis(20));
		}
	}
}

impl Drop for Server {
	fn drop(&mut self) {
		let _ = self.child.kill();
		let _ = self.child.wait();
	}
}

/// Starts the service `command` describes: waits for where it listens, and
/// counts the logins it logs (passing its log on).
fn launch(command: &mut Command) -> Server {
	let mut child = command
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.expect("the service starts");
	let logins = Arc::new(AtomicUsize::new(0));
	let log = Arc::new(parking_lot::Mutex::new(Vec::new()));
	let stderr = child.stderr.take().expect("stderr");
	let (counted, kept) = (Arc::clone(&logins), Arc::clone(&log));
	stencil_thread::Builder::new("remote-log", stencil_thread::Qos::User)
		.spawn(move || {
			for line in BufReader::new(stderr).lines().map_while(Result::ok) {
				if line.ends_with(" logged in") {
					counted.fetch_add(1, Ordering::SeqCst);
				}
				eprintln!("{line}");
				kept.lock().push(line);
			}
		})
		.expect("spawn");
	let mut line = String::new();
	BufReader::new(child.stdout.take().expect("stdout"))
		.read_line(&mut line)
		.expect("it says where it listens");
	let said: serde_json::Value =
		serde_json::from_str(&line).unwrap_or_else(|e| panic!("{line:?}: {e}"));
	let addr: std::net::SocketAddr = said["listening"]
		.as_str()
		.expect("address")
		.parse()
		.expect("socket address");
	Server {
		child,
		port: addr.port(),
		fingerprint: said["fingerprint"]
			.as_str()
			.expect("fingerprint")
			.to_owned(),
		endpoint_id: said["endpoint_id"]
			.as_str()
			.expect("endpoint id")
			.to_owned(),
		logins,
		log,
	}
}

/// Starts the user service for `dir`'s keys and daemon on `port` (0: any),
/// without the relay.
fn serve(dir: &Path, port: u16) -> Server {
	serve_with(dir, port, &["--relay", "none"])
}

/// Starts the user service for `dir`'s keys and daemon on `port` (0: any)
/// with the `extra` arguments.
fn serve_with(dir: &Path, port: u16, extra: &[&str]) -> Server {
	serve_env(dir, port, extra, &[])
}

/// [`serve_with`], the service's environment having `env` too.
fn serve_env(dir: &Path, port: u16, extra: &[&str], env: &[(&str, &str)]) -> Server {
	serve_at(dir, &format!("127.0.0.1:{port}"), extra, env)
}

/// [`serve_env`] listening on `listen` (`ADDR:PORT`).
fn serve_at(dir: &Path, listen: &str, extra: &[&str], env: &[(&str, &str)]) -> Server {
	launch(
		Command::new(checkout::tern())
			.args(["remote", "serve", "--user", "--listen", listen])
			.args(extra)
			.envs(env.iter().copied())
			.arg("--authorized-keys")
			.arg(dir.join("authorized_keys"))
			.env("TERN_CONFIG_DIR", dir.join("server"))
			.env("TERN_DAEMON_SOCKET", dir.join("daemon.sock"))
			// Its daemon shares a test pattern, never the real display.
			.env("STENCIL_SCREEN_SOURCE", "synthetic")
			.env("SHELL", ACCOUNT_SHELL),
	)
}

/// A new Ed25519 key in `path` (mode 0600).
fn key(path: &Path) -> PrivateKey {
	let key = PrivateKey::ed25519("").expect("key");
	std::fs::write(path, key.to_openssh()).expect("key file");
	std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
	key
}

/// Writes `dir`'s `authorized_keys` listing `keys`.
fn authorize(dir: &Path, keys: &[&PrivateKey]) {
	let lines: String = keys
		.iter()
		.map(|k| k.public().to_openssh() + "\n")
		.collect();
	std::fs::write(dir.join("authorized_keys"), lines).expect("authorized_keys");
}

/// A temporary directory, and its real path (short: Unix socket paths are
/// limited to ~100 bytes).
fn scratch() -> (tempfile::TempDir, PathBuf) {
	let tmp = tempfile::tempdir().expect("tmp");
	let dir = tmp.path().canonicalize().expect("real path");
	(tmp, dir)
}

/// `server` on localhost, its key pinned in `dir`'s known hosts.
fn pinned(dir: &Path, server: &Server, user: Option<&str>) -> HostSpec {
	let spec = HostSpec {
		host: String::from("127.0.0.1"),
		port: server.port,
		user: user.map(str::to_owned),
	};
	KnownHosts::at(dir.join("known_hosts"))
		.trust(&spec.authority(), &server.fingerprint)
		.expect("pin");
	spec
}

/// Options using `key` and `dir`'s known hosts, with a 10 s timeout: a
/// shorter one can run out while a loaded machine logs in.
fn options(dir: &Path, key: &Path) -> Options {
	Options {
		auth:        Auth::KeyFile(key.to_path_buf()),
		known_hosts: dir.join("known_hosts"),
		timeout:     Duration::from_secs(10),
		window:      String::new(),
		pair:        None,
		bound:       true,
	}
}

/// Pumps `term` until its text satisfies `done`.
fn wait_for(term: &mut Terminal, what: &str, done: impl Fn(&str) -> bool) -> String {
	let deadline = Instant::now() + WAIT;
	loop {
		term.pump();
		let text = term.screen().scrollback_text();
		if done(&text) {
			return text;
		}
		assert!(Instant::now() < deadline, "waited for {what}; the screen reads:\n{text}");
		thread::sleep(Duration::from_millis(20));
	}
}

/// Polls `session` until pane `pane`'s text satisfies `done`.
fn wait_pane(session: &mut Session, pane: u64, what: &str, done: impl Fn(&str) -> bool) -> String {
	let deadline = Instant::now() + WAIT;
	loop {
		let _ = session.poll();
		let shown = session.pane(pane).expect("the pane");
		let text = shown
			.term
			.as_ref()
			.map_or_default(|t| t.screen().scrollback_text());
		if done(&text) {
			return text;
		}
		assert!(
			Instant::now() < deadline,
			"waited for {what} (error: {:?}); the screen reads:\n{text}",
			shown.error
		);
		thread::sleep(Duration::from_millis(20));
	}
}

/// Pumps `term` until its screen holds the finished lens block of a `cat` of
/// a file ending `file`, and returns the block's role.
fn wait_block(term: &mut Terminal, file: &str) -> String {
	let deadline = Instant::now() + WAIT;
	loop {
		term.pump();
		let block = term.screen().surfaces().iter().find(|b| {
			b.mode() == SurfaceMode::Block
				&& b
					.title()
					.is_some_and(|t| t.starts_with("cat ") && t.ends_with(file))
				&& b
					.doc()
					.get("b")
					.and_then(|node| node.prop("state"))
					.is_some_and(|state| state == "done")
		});
		if let Some(block) = block {
			return block.role().unwrap_or_default().to_owned();
		}
		assert!(
			Instant::now() < deadline,
			"waited for the block of `cat {file}`; the screen reads:\n{}",
			term.screen().scrollback_text()
		);
		thread::sleep(Duration::from_millis(20));
	}
}

/// Types `text` into pane `pane` of `session`.
fn type_into(session: &mut Session, pane: u64, text: &str) {
	session
		.pane_mut(pane)
		.and_then(|p| p.term.as_mut())
		.expect("a running pane")
		.write(text.as_bytes());
}

/// Collects updates until one satisfies `want`.
fn wait_update(client: &Client, what: &str, want: impl Fn(&Update) -> bool) -> Vec<Update> {
	let deadline = Instant::now() + WAIT;
	let mut seen = Vec::new();
	loop {
		seen.extend(client.updates());
		if seen.iter().any(&want) {
			return seen;
		}
		assert!(Instant::now() < deadline, "waited for {what}; got {seen:?}");
		thread::sleep(Duration::from_millis(20));
	}
}

/// Waits for `client` to receive the screen of pane `pane`, which another
/// window started, and takes it with `config` (the window takes the
/// screens of the panes it finds in the host's order).
fn take(client: &Client, pane: u64, config: &Config) -> Terminal {
	client.prioritize(&[], 0);
	let deadline = Instant::now() + WAIT;
	loop {
		if let Some(term) = client.take_terminal(pane, config.clone()) {
			return term;
		}
		assert!(Instant::now() < deadline, "the pane never reached this window");
		thread::sleep(Duration::from_millis(20));
	}
}

/// Takes `tree`'s events until one satisfies `want`, and returns it.
fn wait_fs(tree: &FsSession, what: &str, want: impl Fn(&FsEvent) -> bool) -> FsEvent {
	let deadline = Instant::now() + WAIT;
	let mut seen = Vec::new();
	loop {
		while let Some(event) = tree.try_recv() {
			if want(&event) {
				return event;
			}
			seen.push(event);
		}
		assert!(Instant::now() < deadline, "waited for {what}; got {seen:?}");
		thread::sleep(Duration::from_millis(20));
	}
}

/// Takes `session`'s events until one satisfies `want`, and returns it.
fn wait_screen(
	session: &ScreenSession,
	what: &str,
	want: impl Fn(&ScreenEvent) -> bool,
) -> ScreenEvent {
	let deadline = Instant::now() + WAIT;
	let mut seen = Vec::new();
	loop {
		while let Some(event) = session.try_recv() {
			if want(&event) {
				return event;
			}
			seen.push(event);
		}
		assert!(Instant::now() < deadline, "waited for {what}; got {seen:?}");
		thread::sleep(Duration::from_millis(20));
	}
}

/// Waits for frames to change `session`'s mirror, and returns the newest.
fn wait_frame(session: &ScreenSession, what: &str) -> u64 {
	let deadline = Instant::now() + WAIT;
	loop {
		if let Some(seq) = session.mirror().drain(|_, _| {}) {
			return seq;
		}
		assert!(Instant::now() < deadline, "waited for {what}");
		thread::sleep(Duration::from_millis(20));
	}
}

/// The highest `tick N` in `text`.
fn last_tick(text: &str) -> u32 {
	text
		.lines()
		.filter_map(|l| l.trim().strip_prefix("tick "))
		.filter_map(|n| n.trim().parse().ok())
		.max()
		.unwrap_or(0)
}

/// A UDP relay on localhost in front of a service's port, which can black
/// out: drop every datagram both ways while `dark` is set; and which can
/// hold each datagram for a while each way ([`udp_relay_delayed`]). Replies
/// go to wherever the client last sent from, so a client that moves to a
/// fresh socket is followed (the service sees the relay's one address).
struct UdpRelay {
	/// Where clients send.
	addr: SocketAddr,
	/// Whether everything is dropped.
	dark: Arc<AtomicBool>,
}

/// Starts a [`UdpRelay`] to the service on `port`; its threads end with
/// the test process.
fn udp_relay(port: u16) -> UdpRelay {
	udp_relay_delayed(port, Duration::ZERO)
}

/// Hands each datagram given to the sender it returns, with when to send
/// it, to `send` then, in order, on a thread of its own: one way of a slow
/// link.
fn later(name: &str, send: impl Fn(&[u8]) + Send + 'static) -> flume::Sender<(Instant, Vec<u8>)> {
	let (tx, rx) = flume::unbounded::<(Instant, Vec<u8>)>();
	stencil_thread::Builder::new(name, stencil_thread::Qos::User)
		.spawn(move || {
			while let Ok((at, datagram)) = rx.recv() {
				thread::sleep(at.saturating_duration_since(Instant::now()));
				send(&datagram);
			}
		})
		.expect("spawn");
	tx
}

/// [`udp_relay`], each datagram held for `delay` each way: a round trip
/// through it takes twice that longer.
fn udp_relay_delayed(port: u16, delay: Duration) -> UdpRelay {
	let front = UdpSocket::bind("127.0.0.1:0").expect("relay socket");
	let back = UdpSocket::bind("127.0.0.1:0").expect("relay socket");
	back
		.connect(("127.0.0.1", port))
		.expect("relay to the service");
	let addr = front.local_addr().expect("relay address");
	let dark = Arc::new(AtomicBool::new(false));
	let client = Arc::new(parking_lot::Mutex::new(None::<SocketAddr>));
	let (up_front, up_back) = (front.try_clone().expect("clone"), back.try_clone().expect("clone"));
	let (up_dark, up_client) = (Arc::clone(&dark), Arc::clone(&client));
	let up = later("udp-relay-up-send", move |datagram| {
		let _ = up_back.send(datagram);
	});
	stencil_thread::Builder::new("udp-relay-up", stencil_thread::Qos::User)
		.spawn(move || {
			let mut buf = vec![0u8; 65536];
			while let Ok((n, from)) = up_front.recv_from(&mut buf) {
				*up_client.lock() = Some(from);
				if !up_dark.load(Ordering::SeqCst) {
					let _ = up.send((Instant::now() + delay, buf[..n].to_vec()));
				}
			}
		})
		.expect("spawn");
	let down_dark = Arc::clone(&dark);
	let down_front = front.try_clone().expect("clone");
	let down = later("udp-relay-down-send", move |datagram| {
		let to = *client.lock();
		if let Some(to) = to {
			let _ = down_front.send_to(datagram, to);
		}
	});
	stencil_thread::Builder::new("udp-relay-down", stencil_thread::Qos::User)
		.spawn(move || {
			let mut buf = vec![0u8; 65536];
			while let Ok(n) = back.recv(&mut buf) {
				if !down_dark.load(Ordering::SeqCst) {
					let _ = down.send((Instant::now() + delay, buf[..n].to_vec()));
				}
			}
		})
		.expect("spawn");
	UdpRelay { addr, dark }
}

/// A pane running `program args…` in `cwd` (an empty program: the login
/// shell of the account the daemon runs as).
fn spawn(pane: u64, cwd: &Path, program: &str, args: &[&str]) -> Spawn {
	Spawn {
		pane,
		cwd: cwd.to_string_lossy().into_owned(),
		program: program.to_owned(),
		args: args.iter().map(|a| (*a).to_owned()).collect(),
		cols: 200,
		rows: 12,
		theme: None,
		keep_open: false,
		prompt: None,
		plugin: None,
		limits: None,
	}
}

/// The Stencil relay's loopback stand-in every relay test here shares: the
/// client's relay ([`use_relay`]) and the one client it makes are the
/// process's, so the whole run dials through one relay.
struct SharedRelay {
	/// Its URL (`http://127.0.0.1:PORT/`: a plain link).
	url:  String,
	/// Its port.
	port: u16,
}

/// The [`SharedRelay`]: started on first use, on a thread and runtime of
/// its own for the rest of the run, and the client told to dial through
/// it.
static RELAY: LazyLock<SharedRelay> = LazyLock::new(|| {
	let (tx, rx) = flume::bounded(1);
	stencil_thread::Builder::new("loopback-relay", stencil_thread::Qos::User)
		.spawn(move || {
			let runtime = tokio::runtime::Runtime::new().expect("runtime");
			runtime.block_on(async move {
				let relay = LoopbackRelay::start().await.expect("the relay starts");
				let _ =
					tx.send(SharedRelay { url: relay.url().to_string(), port: relay.addr().port() });
				std::future::pending::<()>().await;
			});
		})
		.expect("spawn");
	let relay = rx.recv().expect("the relay starts");
	use_relay(&relay.url, None).expect("the client dials through the relay");
	relay
});

/// Starts the user service for `dir`'s keys and daemon on `port` (0: any)
/// linked to the [`SharedRelay`], the service's environment having `env`
/// too; returns once its link is up.
fn serve_relayed(dir: &Path, port: u16, env: &[(&str, &str)]) -> Server {
	let relay = &*RELAY;
	let server = serve_env(dir, port, &["--relay", &relay.url], env);
	server.logged("its relay link up", |l| l.contains("relay link up"));
	server
}

#[test]
fn a_host_reached_by_endpoint_id_logs_in_through_the_relay_and_hears_a_restart() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve_relayed(&dir, 0, &[]);
	let spec: HostSpec = server.endpoint_id.parse().expect("an endpoint id");
	let opts = options(&dir, &dir.join("id_me"));

	// The endpoint id is the host key: no trust prompt, and the pin is
	// recorded — for the host's direct address too.
	let (client, welcome) = connect_with(&spec, &opts).expect("logs in through the relay");
	let hop = welcome.identity.acting();
	assert_eq!(hop.method, Method::SshKey);
	assert_eq!(hop.from, "relay", "the hop says the client came through the relay: {hop:?}");
	let known = KnownHosts::at(dir.join("known_hosts"));
	assert_eq!(known.pinned(&server.endpoint_id), Some(server.fingerprint.clone()));
	let direct = HostSpec { host: String::from("127.0.0.1"), port: server.port, user: None };
	let (by_address, _) = connect_with(&direct, &opts).expect("trusted through its endpoint id");
	by_address.detach();
	assert_eq!(known.pinned(&direct.authority()), Some(server.fingerprint.clone()));

	// A pane's output arrives over the relayed connection.
	let pane = welcome.ids + 1;
	let script = "echo \"over $((6*7)) relayed\"; exec sleep 600";
	let mut term = client.spawn(spawn(pane, &dir, "/bin/sh", &["-c", script]), Config::default());
	wait_for(&mut term, "the pane's output", |t| t.contains("over 42 relayed"));

	// A restart closes the connection saying so: the client reconnects
	// knowing why rather than after its idle timeout.
	let killed = Command::new("kill")
		.args(["-TERM", &server.child.id().to_string()])
		.status()
		.expect("kill");
	assert!(killed.success());
	let updates = wait_update(&client, "the link noticing", |u| {
		matches!(u, Update::Link(LinkState::Reconnecting { .. }))
	});
	assert!(
		updates.iter().any(|u| matches!(u,
			Update::Link(LinkState::Reconnecting { error, .. }) if error.contains("restarting"))),
		"{updates:?}"
	);
	let port = server.port;
	drop(server);
	let server = serve_relayed(&dir, port, &[]);
	// Back with the pane resumed from the output its mirror had (the same
	// daemon runs it): no screen sent again.
	let mut updates =
		wait_update(&client, "the link coming back", |u| *u == Update::Link(LinkState::Connected));
	let deadline = Instant::now() + WAIT;
	while !client.in_sync(pane) {
		assert!(Instant::now() < deadline, "the pane never came back in sync");
		thread::sleep(Duration::from_millis(20));
	}
	updates.extend(client.updates());
	assert!(!updates.contains(&Update::Resync { pane }), "{updates:?}");
	assert_eq!(server.logged_in(1), 1, "one attempt was enough");
	client.detach();
}

/// Whether this machine has an address other than loopback to reach
/// itself by (a host on a network): what a direct path between two of its
/// processes needs, as loopback is advertised by neither.
fn has_network_address() -> bool {
	let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") else {
		return false;
	};
	// Connecting a UDP socket sends nothing: it asks the system which
	// address it would send from.
	socket.connect("192.0.2.1:9").is_ok()
		&& socket
			.local_addr()
			.is_ok_and(|addr| !addr.ip().is_loopback() && !addr.ip().is_unspecified())
}

/// A client that knows the host only by its endpoint id logs in through
/// the relay; the host then advertises its addresses, and the connection
/// moves to a direct path, which the host logs as its `PathKind` reports
/// it: `now direct (ADDR, rtt N ms)`.
#[test]
fn a_host_reached_by_endpoint_id_moves_to_a_direct_path() {
	if !has_network_address() {
		eprintln!("skipped: this machine has no address but loopback");
		return;
	}
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let relay = &*RELAY;
	let server = serve_at(&dir, "0.0.0.0:0", &["--relay", &relay.url], &[]);
	server.logged("its relay link up", |l| l.contains("relay link up"));
	let spec: HostSpec = server.endpoint_id.parse().expect("an endpoint id");
	let opts = options(&dir, &dir.join("id_me"));
	let (client, welcome) = connect_with(&spec, &opts).expect("logs in through the relay");
	assert_eq!(welcome.identity.acting().from, "relay", "made through the relay");
	let line = server.logged("the move to a direct path", |l| l.contains(": now direct ("));
	assert!(line.contains("rtt"), "{line}");
	assert!(
		!server
			.log
			.lock()
			.iter()
			.any(|l| l.contains("back on the relay")),
		"the direct path held"
	);
	client.detach();
}

/// Waits until `dir`'s remembered direct addresses (`direct_addresses`,
/// beside `known_hosts`) satisfy `done`.
fn wait_memo(dir: &Path, what: &str, done: impl Fn(&str) -> bool) {
	let deadline = Instant::now() + WAIT;
	while !done(&std::fs::read_to_string(dir.join("direct_addresses")).unwrap_or_default()) {
		assert!(Instant::now() < deadline, "the client never remembered {what}");
		thread::sleep(Duration::from_millis(20));
	}
}

/// The direct address a relayed connection moved to outlives the client
/// that learned it: a later process (a fresh state directory with the same
/// files) dials it first and logs in straight there, not through the relay.
#[test]
fn a_direct_address_one_process_learned_is_dialed_first_by_the_next() {
	if !has_network_address() {
		eprintln!("skipped: this machine has no address but loopback");
		return;
	}
	let relay = &*RELAY;
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve_at(&dir, "0.0.0.0:0", &["--relay", &relay.url], &[]);
	server.logged("its relay link up", |l| l.contains("relay link up"));
	let spec: HostSpec = server.endpoint_id.parse().expect("an endpoint id");
	let (client, welcome) =
		connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in through the relay");
	assert_eq!(welcome.identity.acting().from, "relay", "made through the relay");
	wait_memo(&dir, "the direct address", |memo| memo.contains(&server.endpoint_id));
	client.detach();

	let (_later_tmp, later) = scratch();
	for file in ["known_hosts", "direct_addresses", "id_me"] {
		std::fs::copy(dir.join(file), later.join(file)).expect("copy");
	}
	let (client, welcome) =
		connect_with(&spec, &options(&later, &later.join("id_me"))).expect("logs in");
	let hop = welcome.identity.acting();
	assert_ne!(hop.from, "relay", "the remembered address answered first: {hop:?}");
	client.detach();
}

/// A remembered direct address nothing answers at any more costs the login
/// no timeout: the relay, right behind it, logs in, and the address is
/// forgotten.
#[test]
fn a_stale_direct_address_falls_back_to_the_relay_at_once_and_is_forgotten() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve_relayed(&dir, 0, &[]);
	let spec: HostSpec = server.endpoint_id.parse().expect("an endpoint id");
	// TEST-NET-1: datagrams to it go nowhere.
	let stale = "192.0.2.1:9";
	std::fs::write(dir.join("direct_addresses"), format!("{} {stale}\n", server.endpoint_id))
		.expect("the remembered address");
	let start = Instant::now();
	let (client, welcome) =
		connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in through the relay");
	let took = start.elapsed();
	assert_eq!(welcome.identity.acting().from, "relay");
	assert!(took < Duration::from_secs(5), "the stale address held the login up for {took:?}");
	wait_memo(&dir, "to forget the stale address", |memo| !memo.contains(stale));
	client.detach();
}

/// An HTTP proxy on loopback: `CONNECT` tunnels and requests in absolute
/// form, each connection's first request line kept.
struct Proxy {
	/// Its URL.
	url:  String,
	/// The request lines so far.
	seen: Arc<parking_lot::Mutex<Vec<String>>>,
}

impl Proxy {
	/// Waits until a request line starting with `what` came through.
	fn saw(&self, what: &str) {
		let deadline = Instant::now() + WAIT;
		while !self.seen.lock().iter().any(|l| l.starts_with(what)) {
			assert!(
				Instant::now() < deadline,
				"no {what:?} through the proxy: {:?}",
				self.seen.lock()
			);
			thread::sleep(Duration::from_millis(20));
		}
	}
}

/// Starts a [`Proxy`].
fn proxy() -> Proxy {
	let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("proxy");
	let url = format!("http://{}", listener.local_addr().expect("address"));
	let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
	let kept = Arc::clone(&seen);
	stencil_thread::Builder::new("fake-proxy", stencil_thread::Qos::User)
		.spawn(move || {
			for client in listener.incoming().map_while(Result::ok) {
				let kept = Arc::clone(&kept);
				stencil_thread::Builder::new("fake-proxy-conn", stencil_thread::Qos::User)
					.spawn(move || {
						let _ = tunnel(client, &kept);
					})
					.expect("spawn");
			}
		})
		.expect("spawn");
	Proxy { url, seen }
}

/// Serves one proxy client: reads its request's head, connects where it
/// asks, then carries bytes both ways.
fn tunnel(
	client: std::net::TcpStream,
	seen: &parking_lot::Mutex<Vec<String>>,
) -> std::io::Result<()> {
	use std::io::Write as _;
	let mut reader = BufReader::new(client.try_clone()?);
	let mut head = Vec::new();
	loop {
		let mut line = String::new();
		if reader.read_line(&mut line)? == 0 {
			return Ok(());
		}
		if line == "\r\n" {
			break;
		}
		head.push(line);
	}
	let request = head.first().cloned().unwrap_or_default();
	seen.lock().push(request.trim_end().to_owned());
	let mut parts = request.split_whitespace();
	let (method, target) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
	let mut back = client;
	let mut upstream = if method == "CONNECT" {
		let upstream = std::net::TcpStream::connect(target)?;
		back.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
		upstream
	} else {
		let rest = target.strip_prefix("http://").unwrap_or(target);
		let (authority, path) = rest
			.split_once('/')
			.map_or_else(|| (rest, String::from("/")), |(a, p)| (a, format!("/{p}")));
		let mut upstream = std::net::TcpStream::connect(authority)?;
		let version = parts.next().unwrap_or("HTTP/1.1");
		write!(upstream, "{method} {path} {version}\r\n")?;
		for line in head.iter().skip(1) {
			upstream.write_all(line.as_bytes())?;
		}
		upstream.write_all(b"\r\n")?;
		upstream
	};
	let mut down = upstream.try_clone()?;
	let answers = stencil_thread::Builder::new("fake-proxy-down", stencil_thread::Qos::User)
		.spawn(move || std::io::copy(&mut down, &mut back))
		.expect("spawn");
	std::io::copy(&mut reader, &mut upstream)?;
	let _ = upstream.shutdown(std::net::Shutdown::Write);
	let _ = answers.join();
	Ok(())
}

#[test]
fn a_host_behind_a_proxy_is_reached_by_endpoint_id_through_the_relay() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let relay = &*RELAY;
	let proxy = proxy();
	// The service has the relay only through its proxy, as on a corporate
	// network (`HTTP_PROXY`: the loopback relay's URL is `http://`).
	let server = serve_relayed(&dir, 0, &[("HTTP_PROXY", &proxy.url), ("NO_PROXY", "")]);
	proxy.saw(&format!("CONNECT 127.0.0.1:{}", relay.port));

	// A client on the same relay reaches the host by its endpoint id.
	let spec: HostSpec = server.endpoint_id.parse().expect("an endpoint id");
	let mut opts = options(&dir, &dir.join("id_me"));
	let (client, welcome) = connect_with(&spec, &opts).expect("logs in through the relay");
	assert_eq!(welcome.identity.acting().method, Method::SshKey);
	client.detach();

	// An endpoint id no host is linked to the relay as: the error names the
	// relay and says so.
	let nobody = PrivateKey::ed25519("").expect("key");
	let Key::Ed25519(point) = nobody.public().key() else {
		panic!("an Ed25519 key");
	};
	let nobody = hex::encode(point);
	let spec: HostSpec = nobody.parse().expect("an endpoint id");
	opts.timeout = Duration::from_secs(5);
	let error = connect_with(&spec, &opts)
		.map(|_| ())
		.expect_err("nobody answers")
		.to_string();
	assert!(
		error.contains(&format!("node {nobody} has no link to the relay"))
			&& error.contains(&format!("through the relay {} to endpoint {nobody}", relay.url)),
		"{error}"
	);
}

/// Over a link with a 200 ms round trip, the bound login (the proof in the
/// hello) is welcomed a round trip before the challenged one (the host's
/// challenge first), each the quickest of three cold connections.
#[test]
fn the_bound_login_is_welcomed_a_round_trip_sooner() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	let one_way = Duration::from_millis(100);
	let relay = udp_relay_delayed(server.port, one_way);
	let spec = HostSpec { host: String::from("127.0.0.1"), port: relay.addr.port(), user: None };
	KnownHosts::at(dir.join("known_hosts"))
		.trust(&spec.authority(), &server.fingerprint)
		.expect("pin");
	let bound = options(&dir, &dir.join("id_me"));
	let challenged = Options { bound: false, ..bound.clone() };
	// The host's daemon starts on the first login, not one measured.
	let (client, _) = connect_with(&spec, &bound).expect("logs in");
	client.detach();
	let quickest = |opts: &Options| {
		(0..3)
			.map(|_| {
				let start = Instant::now();
				let (client, _) = connect_with(&spec, opts).expect("logs in");
				let took = start.elapsed();
				client.detach();
				took
			})
			.min()
			.expect("three")
	};
	let (bound, challenged) = (quickest(&bound), quickest(&challenged));
	assert!(
		challenged >= bound + one_way,
		"bound {bound:?}, challenged {challenged:?}: a round trip is {:?}",
		one_way * 2
	);
}

/// The bound login is negotiated: a current client logs in to a host that
/// offers only the challenged login (as builds before it), and a client
/// that offers only that logs in to a current host.
#[test]
fn a_client_or_a_host_from_before_the_bound_login_still_logs_in() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let current = options(&dir, &dir.join("id_me"));
	{
		let older = serve_env(&dir, 0, &["--relay", "none"], &[("TERN_REMOTE_CHALLENGE_ONLY", "1")]);
		let spec = pinned(&dir, &older, None);
		let (client, _) = connect_with(&spec, &current).expect("logs in to an older host");
		client.detach();
		assert_eq!(older.logged_in(1), 1);
	}
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	let older = Options { bound: false, ..current };
	let (client, _) = connect_with(&spec, &older).expect("an older client logs in");
	client.detach();
	assert_eq!(server.logged_in(1), 1);
}

/// What a shell prints for `echo "[$0] $(shopt -q login_shell && echo
/// login)"` when it is a bash login shell (`$0` is `/bin/bash` or `-bash`).
const BASH_LOGIN: &str = "bash] login";
/// The line asking a shell what it is.
const WHICH_SHELL: &str = "echo \"[$0] $(shopt -q login_shell && echo login)\"\r";

#[test]
fn a_remote_session_logs_in_runs_programs_and_survives_losing_the_connection() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	let spec = HostSpec { host: String::from("127.0.0.1"), port: server.port, user: None };
	let opts = options(&dir, &dir.join("id_me"));

	// First contact: nothing is pinned without asking.
	match connect_with(&spec, &opts) {
		Err(ConnectError::UnknownHost { fingerprint }) => assert_eq!(fingerprint, server.fingerprint),
		other => panic!("expected an unknown host, got {other:?}"),
	}
	assert!(!dir.join("known_hosts").exists(), "first contact pins nothing by itself");
	KnownHosts::at(dir.join("known_hosts"))
		.trust(&spec.authority(), &server.fingerprint)
		.expect("pin");

	let (client, welcome) = connect_with(&spec, &opts).expect("logs in");
	let hop = welcome.identity.acting();
	assert_eq!(hop.method, Method::SshKey);
	assert!(hop.principal.starts_with("SHA256:"), "the key is the identity: {hop:?}");
	assert_eq!(hop.from, "127.0.0.1");

	// A program that keeps running, and a shell to type into.
	let (ticker, shell) = (welcome.ids + 1, welcome.ids + 2);
	let loop_script =
		"i=0; while [ $i -lt 100000 ]; do i=$((i+1)); echo \"tick $i\"; sleep 0.05; done";
	let mut ticking =
		client.spawn(spawn(ticker, &dir, "/bin/sh", &["-c", loop_script]), Config::default());
	let mut sh = client.spawn(spawn(shell, &dir, "/bin/sh", &[]), Config::default());
	wait_for(&mut ticking, "the counter", |t| last_tick(t) >= 5);
	sh.write(b"echo \"got $((6*7))\"\r");
	wait_for(&mut sh, "the shell's answer", |t| t.contains("got 42"));

	// `tern whoami` in the pane asks its daemon, which recorded the chain.
	let tern = checkout::tern();
	sh.write(format!("{} whoami\r", tern.display()).as_bytes());
	let text = wait_for(&mut sh, "whoami", |t| t.contains("via ssh key from 127.0.0.1 as"));
	assert!(text.contains(&hop.principal[..20]), "whoami names the key:\n{text}");

	// Directory listings on the remote side, through the QUIC link.
	std::fs::create_dir_all(dir.join("tree/sub")).expect("mkdir");
	std::fs::write(dir.join("tree/sub/deep.txt"), "").expect("write");
	std::fs::write(dir.join("tree/top.txt"), "").expect("write");
	let drain = |listing: stencil_tern::daemon::client::Listing| {
		let deadline = Instant::now() + WAIT;
		let mut entries = Vec::new();
		loop {
			let (more, done) = listing.drain();
			entries.extend(more.into_iter().map(|e| (e.rel, e.dir)));
			if done {
				return (entries, listing.root(), listing.error());
			}
			assert!(Instant::now() < deadline, "the listing never finished");
			thread::sleep(Duration::from_millis(10));
		}
	};
	let tree = dir.join("tree");
	let (children, root, error) =
		drain(client.list_dir(&tree.to_string_lossy(), Depth::Children { hidden: false }, false));
	assert_eq!(error, None);
	assert_eq!(root.as_deref(), Some(&*tree.to_string_lossy()));
	assert_eq!(children, vec![(String::from("sub"), true), (String::from("top.txt"), false)]);
	let (walked, ..) = drain(client.list_dir(&tree.to_string_lossy(), Depth::Tree, false));
	assert!(walked.contains(&(String::from("sub/deep.txt"), false)), "{walked:?}");
	let (dirs, ..) = drain(client.list_dir(&tree.to_string_lossy(), Depth::Tree, true));
	assert_eq!(dirs, vec![(String::from("sub"), true)]);
	let (_, _, missing) =
		drain(client.list_dir(&dir.join("nope").to_string_lossy(), Depth::Tree, false));
	assert!(missing.is_some(), "a missing directory says so");

	// Lose the connection: the service dies. The program keeps running in
	// the daemon; the window keeps its terminals and reconnects once the
	// service is back.
	let before = last_tick(&wait_for(&mut ticking, "more ticks", |t| last_tick(t) >= 10));
	let port = server.port;
	drop(server);
	wait_update(&client, "the link noticing", |u| {
		matches!(u, Update::Link(LinkState::Reconnecting { .. }))
	});
	thread::sleep(Duration::from_millis(500));
	sh.write(b"echo \"queued $((2+3))\"\r");
	let server = serve(&dir, port);
	let updates =
		wait_update(&client, "the link coming back", |u| *u == Update::Link(LinkState::Connected));
	// The window's terminals resume from the output they had (the same
	// daemon runs them): what the counter wrote meanwhile arrives, and no
	// screen is sent again.
	let after = last_tick(&wait_for(&mut ticking, "the ticks written while down", |t| {
		last_tick(t) > before + 10
	}));
	wait_for(&mut ticking, "live output again", |t| last_tick(t) > after + 3);
	wait_for(&mut sh, "input typed while offline", |t| t.contains("queued 5"));
	let updates = [updates, client.updates()].concat();
	assert!(
		!updates
			.iter()
			.any(|u| matches!(u, Update::Resync { pane } if [ticker, shell].contains(pane))),
		"no screen re-sent: {updates:?}"
	);
	assert!(client.rtt().is_some(), "an RTT estimate");

	client.kill(ticker);
	client.kill(shell);
	client.detach();
	drop(server);
}

#[test]
fn a_blacked_out_link_says_it_stalled_and_carries_on_on_the_same_connection() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	let relay = udp_relay(server.port);
	let spec = HostSpec { host: String::from("127.0.0.1"), port: relay.addr.port(), user: None };
	KnownHosts::at(dir.join("known_hosts"))
		.trust(&spec.authority(), &server.fingerprint)
		.expect("pin");
	// Silence is lost only after 10 s: a 4 s blackout is a stall.
	let opts = Options { timeout: Duration::from_secs(10), ..options(&dir, &dir.join("id_me")) };
	let (client, welcome) = connect_with(&spec, &opts).expect("connects through the relay");
	let pane = welcome.ids + 1;
	let mut sh = client.spawn(spawn(pane, &dir, "/bin/sh", &[]), Config::default());
	sh.write(b"echo \"lit $((1+1))\"\r");
	wait_for(&mut sh, "the shell answering", |t| t.contains("lit 2"));
	let sink = "stty raw -echo; echo sinking; exec cat >/dev/null";
	let mut paste = client.spawn(spawn(pane + 1, &dir, "/bin/sh", &["-c", sink]), Config::default());
	wait_for(&mut paste, "the sink", |t| t.contains("sinking"));
	let _ = client.updates();

	// Nothing gets through for 4 s: the link says so — even with a paste
	// bigger than the host's flow-control credit waiting to be written —
	// and what is typed meanwhile is kept.
	relay.dark.store(true, Ordering::SeqCst);
	let dark = Instant::now();
	paste.write(&b"0123456789abcdef".repeat(1 << 18));
	let mut updates =
		wait_update(&client, "the link stalling", |u| *u == Update::Link(LinkState::Stalled));
	sh.write(b"echo \"dark $((2+3))\"\r");
	thread::sleep(Duration::from_secs(4).saturating_sub(dark.elapsed()));
	relay.dark.store(false, Ordering::SeqCst);

	// The same connection answers again: nothing to resync, and the typing
	// arrives.
	updates.extend(wait_update(&client, "the link answering again", |u| {
		*u == Update::Link(LinkState::Connected)
	}));
	wait_for(&mut sh, "input typed in the dark", |t| t.contains("dark 5"));
	updates.extend(client.updates());
	assert!(
		!updates.iter().any(|u| matches!(
			u,
			Update::Resync { .. } | Update::Link(LinkState::Reconnecting { .. })
		)),
		"the connection never dropped: {updates:?}"
	);
	assert_eq!(server.logins.load(Ordering::SeqCst), 1, "one login");
	client.detach();
}

#[test]
fn a_stalled_link_the_user_retries_drops_its_connection_and_logs_in_afresh_at_once() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	let relay = udp_relay(server.port);
	let spec = HostSpec { host: String::from("127.0.0.1"), port: relay.addr.port(), user: None };
	KnownHosts::at(dir.join("known_hosts"))
		.trust(&spec.authority(), &server.fingerprint)
		.expect("pin");
	// Silence is lost only after a minute: left alone, the link stays
	// stalled for longer than any wait below.
	let opts = Options { timeout: Duration::from_secs(60), ..options(&dir, &dir.join("id_me")) };
	let (client, welcome) = connect_with(&spec, &opts).expect("connects through the relay");
	let pane = welcome.ids + 1;
	let mut sh = client.spawn(spawn(pane, &dir, "/bin/sh", &[]), Config::default());
	sh.write(b"echo \"lit $((1+1))\"\r");
	wait_for(&mut sh, "the shell answering", |t| t.contains("lit 2"));
	let _ = client.updates();

	relay.dark.store(true, Ordering::SeqCst);
	wait_update(&client, "the link stalling", |u| *u == Update::Link(LinkState::Stalled));

	// The user retries: the stalled connection goes and the first attempt
	// starts at once, which gets through once the network is back.
	client.reconnect();
	wait_update(&client, "the first attempt", |u| {
		matches!(u, Update::Link(LinkState::Reconnecting { attempt: 1, .. }))
	});
	relay.dark.store(false, Ordering::SeqCst);
	wait_update(&client, "the link coming back", |u| *u == Update::Link(LinkState::Connected));
	assert_eq!(server.logged_in(2), 2, "a second login");
	// The shell's terminal resumes on the new connection.
	sh.write(b"echo \"back $((3+4))\"\r");
	wait_for(&mut sh, "the shell on the new connection", |t| t.contains("back 7"));
	client.kill(pane);
	client.detach();
}

#[test]
fn two_people_on_two_connections_share_one_session_live() {
	let (_tmp, dir) = scratch();
	let (me, friend) = (key(&dir.join("id_me")), key(&dir.join("id_friend")));
	authorize(&dir, &[&me, &friend]);
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	let (mine, welcome) = connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("I log in");
	let (theirs, joined) =
		connect_with(&spec, &options(&dir, &dir.join("id_friend"))).expect("my friend logs in");
	assert_ne!(
		welcome.identity.acting().principal,
		joined.identity.acting().principal,
		"each connection is its own key's"
	);
	assert_eq!(server.logged_in(2), 2, "two connections");

	// I start a program; my friend's window gets its screen, then its output.
	let pane = welcome.ids + 1;
	let mut here = mine.spawn(spawn(pane, &dir, "/bin/cat", &[]), Config::default());
	let mut there = take(&theirs, pane, &Config::default());
	there.write(b"typed on the other machine\r");
	wait_for(&mut here, "my friend's input", |t| t.contains("typed on the other machine"));
	wait_for(&mut there, "its echo on their side", |t| t.contains("typed on the other machine"));
	here.write(b"and mine\r");
	wait_for(&mut there, "my input on their side", |t| t.contains("and mine"));

	mine.kill(pane);
	mine.detach();
	theirs.detach();
}

#[test]
fn a_windows_splits_run_the_accounts_login_shell_over_its_one_connection() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	let (client, welcome) =
		connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in");

	// A window attached to the host shows its (fresh) session; a split
	// there adds a second shell.
	let mut session = Session::new(Settings::default(), dir.clone(), true);
	let host = session
		.attach_client(&spec.to_string(), client, welcome)
		.expect("the host attaches");
	session.set_wake(stencil_thread::Wake::Noop);
	session.split(Axis::Row);
	let panes = session.tab().map_or_default(Tab::visible);
	assert_eq!(panes.len(), 2, "two splits");
	assert!(panes.iter().all(|&p| host_of(p) == host), "both on the host: {panes:?}");

	// Each runs the account's login shell (the service's `SHELL`), not the
	// shell this window would run here.
	for &pane in &panes {
		type_into(&mut session, pane, WHICH_SHELL);
		wait_pane(&mut session, pane, "the account's login shell", |t| t.contains(BASH_LOGIN));
	}

	// Go to directory and Insert path browse the host's files from a pane
	// there, through the same link.
	std::fs::create_dir_all(dir.join("tree/sub")).expect("mkdir");
	std::fs::write(dir.join("tree/sub/deep.txt"), "").expect("write");
	let source = session.source_of(panes[1]);
	assert!(matches!(source, Source::Remote(_)), "a remote pane browses its host");
	let finish = |mut listing: Listing| {
		let deadline = Instant::now() + WAIT;
		let mut entries = Vec::new();
		loop {
			let (more, done) = listing.drain();
			entries.extend(more.into_iter().map(|e| e.rel));
			if done {
				return (entries, listing.root(), listing.error());
			}
			assert!(Instant::now() < deadline, "the listing never finished");
			thread::sleep(Duration::from_millis(10));
		}
	};
	let (walked, _, error) =
		finish(source.walk(&dir.join("tree"), false, stencil_thread::Wake::Noop));
	assert_eq!(error, None);
	assert!(walked.contains(&String::from("sub/deep.txt")), "{walked:?}");
	let (_, home, error) = finish(source.children(&source.home(), true, false));
	assert_eq!(error, None);
	assert!(home.is_some_and(|h| h.is_absolute()), "the host resolves its user's home");

	assert_eq!(server.logged_in(1), 1, "every split rides the window's one connection");

	for &pane in &panes {
		type_into(&mut session, pane, "exit\r");
	}
	for &pane in &panes {
		let deadline = Instant::now() + WAIT;
		while session.pane(pane).is_some_and(|p| p.exited.is_none()) {
			assert!(Instant::now() < deadline, "the shell never exited");
			let _ = session.poll();
			thread::sleep(Duration::from_millis(20));
		}
	}
}

#[test]
fn a_remote_shell_starting_as_its_window_attaches_gets_the_windows_lens_and_completion_variables() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	// The host's own settings have both off: the shell's environment comes
	// from the window that starts it, whose settings have both on.
	std::fs::create_dir_all(dir.join("server")).expect("config directory");
	std::fs::write(
		dir.join("server/settings.json"),
		r#"{"command_lenses": false, "native_completion": false}"#,
	)
	.expect("settings");
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	let (client, welcome) =
		connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in");

	// The window's first shell starts as soon as its wake is set.
	let mut session = Session::new(Settings::default(), dir, true);
	session
		.attach_client(&spec.to_string(), client, welcome)
		.expect("the host attaches");
	session.set_wake(stencil_thread::Wake::Noop);
	let pane = session.tab().map_or_default(Tab::visible)[0];
	#[allow(
		clippy::literal_string_with_formatting_args,
		reason = "shell parameter expansions, not format arguments"
	)]
	let print = "printf 'vars[%s %s]\\n' \"${TERN_LENSES:-off}\" \"${TERN_COMPLETE:-off}\"\r";
	type_into(&mut session, pane, print);
	wait_pane(&mut session, pane, "the shell's variables", |t| t.contains("vars[1 1]"));

	type_into(&mut session, pane, "exit\r");
	let deadline = Instant::now() + WAIT;
	while session.pane(pane).is_some_and(|p| p.exited.is_none()) {
		assert!(Instant::now() < deadline, "the shell never exited");
		let _ = session.poll();
		thread::sleep(Duration::from_millis(20));
	}
}

/// A program that shows each file named on a line it reads the way a shell
/// with Tern's integration shows a `cat`: `OSC 133;C` with the command
/// line, the file, `OSC 133;D`.
const CAT_LOOP: &str = r#"while read f; do printf '\033]133;C;cmdline=cat\\ %s\007' "$f"; cat "$f"; printf '\033]133;D;0\007'; done"#;

#[test]
fn commands_are_lensed_in_a_pane_a_window_took_from_the_host_as_in_one_it_started() {
	let (_tmp, dir) = scratch();
	let (me, friend) = (key(&dir.join("id_me")), key(&dir.join("id_friend")));
	authorize(&dir, &[&me, &friend]);
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	for name in ["a.rs", "b.rs"] {
		std::fs::write(dir.join(name), "fn main() {\n\tprintln!(\"hi\");\n}\n").expect("source");
	}
	// Both windows have command lenses on and make their screens as Tern does.
	let env = SurfaceEnv { enabled: true, lenses: true, ..SurfaceEnv::default() };
	let config = profile::config(
		Theme::default(),
		profile::SCROLLBACK_LINES,
		Arc::new(stencil_lens::Registry::default()),
	);
	let (mine, welcome) = connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("I log in");
	mine.surfaces(env);

	// A window lenses what its own pane shows.
	let pane = welcome.ids + 1;
	let mut here = mine.spawn(spawn(pane, &dir, "/bin/sh", &["-c", CAT_LOOP]), config.clone());
	here.write(format!("{}\n", dir.join("a.rs").display()).as_bytes());
	assert_eq!(wait_block(&mut here, "a.rs"), "lens.view.file");

	// A window lenses what a pane it took from the host shows too: the screen
	// the host sent holds the first command's block, and the next one is
	// diverted.
	let (theirs, _) =
		connect_with(&spec, &options(&dir, &dir.join("id_friend"))).expect("my friend logs in");
	theirs.surfaces(env);
	let mut there = take(&theirs, pane, &config);
	assert!(
		there
			.screen()
			.surfaces()
			.iter()
			.any(|b| b.mode() == SurfaceMode::Block),
		"the snapshot carries the first block"
	);
	there.write(format!("{}\n", dir.join("b.rs").display()).as_bytes());
	assert_eq!(wait_block(&mut there, "b.rs"), "lens.view.file");

	mine.kill(pane);
	mine.detach();
	theirs.detach();
}

#[test]
fn a_remote_files_tree_lists_follows_changes_runs_operations_and_reopens_after_a_reconnect() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	let (client, _) = connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in");
	let root = dir.join("files");
	std::fs::create_dir_all(root.join("sub")).expect("mkdir");
	std::fs::write(root.join("a.txt"), "a").expect("write");

	// The tree opens on the host and lists its root.
	let tree = client.fs_session();
	tree.send(FsRequest::Open { root: root.clone(), opts: Opts::default() });
	let opened = wait_fs(&tree, "the root opening", |e| matches!(e, FsEvent::Opened { .. }));
	assert!(matches!(&opened, FsEvent::Opened { error: None, .. }), "{opened:?}");
	tree.send(FsRequest::List { dir: Vec::new(), prio: Prio::Visible });
	let FsEvent::Listed { listing, .. } = wait_fs(
		&tree,
		"the root's listing",
		|e| matches!(e, FsEvent::Listed { dir, .. } if dir.is_empty()),
	) else {
		unreachable!()
	};
	let names: Vec<&[u8]> = listing.iter().map(|e| e.name).collect();
	assert_eq!(names, [&b"sub"[..], b"a.txt"], "folders first");

	// A file created on the host arrives as a change to the listed folder.
	std::fs::write(root.join("new.txt"), "").expect("write");
	wait_fs(&tree, "the new file", |e| {
		matches!(e, FsEvent::Delta { dir, added, .. }
			if dir.is_empty() && added.iter().any(|x| x.name == b"new.txt"))
	});

	// An operation runs on the host and answers with its undo record.
	let (from, to) = (root.join("a.txt"), root.join("b.txt"));
	let rename = Op::Rename { from: from.clone(), to: to.clone() };
	tree.send(FsRequest::Op { id: 5, change: Change::Run(rename) });
	let done = wait_fs(&tree, "the rename", |e| matches!(e, FsEvent::OpDone { id: 5, .. }));
	let FsEvent::OpDone { outcome, .. } = done else {
		unreachable!()
	};
	assert_eq!(outcome.record, Some(UndoRecord::Renamed { from, to: to.clone() }));
	assert!(to.exists(), "renamed on the host");

	// The link drops and comes back: the tree opens again by itself.
	let port = server.port;
	drop(server);
	wait_update(&client, "the link noticing", |u| {
		matches!(u, Update::Link(LinkState::Reconnecting { .. }))
	});
	let server = serve(&dir, port);
	wait_update(&client, "the link coming back", |u| *u == Update::Link(LinkState::Connected));
	let reopened = wait_fs(&tree, "the root opening again", |e| matches!(e, FsEvent::Opened { .. }));
	assert!(matches!(&reopened, FsEvent::Opened { error: None, .. }), "{reopened:?}");
	tree.send(FsRequest::List { dir: Vec::new(), prio: Prio::Visible });
	let FsEvent::Listed { listing, .. } = wait_fs(
		&tree,
		"the root listed again",
		|e| matches!(e, FsEvent::Listed { dir, .. } if dir.is_empty()),
	) else {
		unreachable!()
	};
	assert!(listing.iter().any(|e| e.name == b"b.txt"), "the listing is current");

	drop(tree);
	client.detach();
	drop(server);
}

/// A service whose account's home is `dir/home` (made here), for a window's
/// fresh session there to start in.
fn serve_home(dir: &Path) -> (Server, PathBuf) {
	let home = dir.join("home");
	std::fs::create_dir_all(&home).expect("home");
	let server =
		serve_env(dir, 0, &["--relay", "none"], &[("HOME", home.to_str().expect("a UTF-8 path"))]);
	(server, home)
}

/// A headless window, laid out.
fn window(dir: &Path) -> Tern {
	let mut app = Tern::new(Session::new(Settings::default(), dir.to_path_buf(), true));
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app
}

/// Logs `app` in to `server` with `dir`'s `id_me` and attaches the host,
/// whose fresh session the window shows; returns the host.
fn attach(app: &mut Tern, dir: &Path, server: &Server) -> HostId {
	let spec = pinned(dir, server, None);
	let (client, welcome) = connect_with(&spec, &options(dir, &dir.join("id_me"))).expect("logs in");
	let host = app
		.session
		.attach_client(&spec.to_string(), client, welcome)
		.expect("the host attaches");
	app.session.set_wake(stencil_thread::Wake::Noop);
	app.render();
	assert_eq!(app.session.current_host(), host, "the window shows the host");
	// The host's shell gets its terminal once its first screen came, which
	// a busy machine delivers a poll or more after attaching.
	view_until(app, "the host's shell running", |app| {
		let pane = app.session.focus_id()?;
		app.session.pane(pane)?.term.as_ref().map(|_| ())
	});
	host
}

/// Runs `line` in pane `pane`'s shell on the host, then has the shell report
/// where it is (OSC 7) as Tern's shell integration does at every prompt:
/// the served account's login shell need not load the integration (macOS's
/// `/bin/bash` 3.2 in POSIX login mode never reads `ENV`).
fn run_and_report_dir(app: &mut Tern, pane: u64, line: &str) {
	type_into(
		&mut app.session,
		pane,
		&format!("{line}; printf '\\033]7;file://%s\\007' \"$PWD\"\r"),
	);
}

/// Polls and renders `app` until `probe` finds something.
fn view_until<T>(app: &mut Tern, what: &str, mut probe: impl FnMut(&mut Tern) -> Option<T>) -> T {
	let deadline = Instant::now() + WAIT;
	loop {
		app.poll();
		app.render();
		if let Some(found) = probe(app) {
			return found;
		}
		if Instant::now() >= deadline {
			let toasts: Vec<String> = app
				.ui
				.query_all(".toast")
				.unwrap_or_default()
				.into_iter()
				.map(|n| app.ui.text_content(n))
				.collect();
			panic!("waited for {what}; notebooks: {}; toasts: {toasts:?}", view::notebook::state(app));
		}
		thread::sleep(Duration::from_millis(20));
	}
}

#[test]
fn a_pasted_image_reaches_a_program_there_that_reads_no_pastes_as_a_file_on_the_host() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let (server, _home) = serve_home(&dir);
	let mut app = window(&dir);
	attach(&mut app, &dir, &server);
	let pane = app.session.focus_id().expect("the host's shell");
	// Bracketed pastes but no paste events, as Claude Code or omp behind
	// tmux: such a program reads the clipboard itself, the host's. The
	// shell's own prompt turns bracketed paste on too (bash 5.1+, zsh) and
	// off to run the line, so the wait is for what the program prints once
	// it turned it on: a paste the host takes before that is not bracketed.
	let got = dir.join("got");
	type_into(
		&mut app.session,
		pane,
		&format!(
			"stty raw -echo; printf '\\033[?2004hready %s' $((6*7)); exec cat > '{}'\r",
			got.display()
		),
	);
	view_until(&mut app, "the program's bracketed paste", |app| {
		let screen = app.session.pane(pane)?.term.as_ref()?.screen();
		let printed = screen.scrollback_text().contains("ready 42");
		(printed && screen.bracketed_paste()).then_some(())
	});
	view::stage::focus_grid(&mut app);
	let pixels: Arc<[Rgba8]> = Arc::from(vec![Rgba8::new(255, 0, 0, 255); 4]);
	let mut png = Vec::new();
	stencil_image::encode_png(2, 2, &pixels, &mut png).expect("a PNG");
	let image = Image { width: 2, height: 2, scale: 1.0, pixels, template: false };
	let data = ClipboardData { image: Some(image), ..ClipboardData::default() };
	assert!(Doc::paste(&mut app, &data), "the pane takes the paste");

	let typed = view_until(&mut app, "the paste", |_| {
		let text = String::from_utf8(std::fs::read(&got).ok()?).ok()?;
		let start = text.find("\x1b[200~")? + "\x1b[200~".len();
		let end = text.find("\x1b[201~")?;
		Some(text[start..end].to_owned())
	});
	let path = typed
		.strip_suffix(' ')
		.unwrap_or_else(|| panic!("a path and a space, as a drop types: {typed:?}"));
	assert_eq!(std::fs::read(path).expect("the saved image"), png, "{path}");
}

#[test]
fn a_files_pane_open_before_a_host_attaches_lists_its_folder_once_the_shell_there_reports_one() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let (server, home) = serve_home(&dir);
	std::fs::write(home.join("notes.txt"), "").expect("write");

	// The pane is open before the host attaches; the host's fresh session
	// starts at its `~`, a folder only once its shell says where it is (the
	// shell's own `HOME` is the account's, not the service's: it goes to
	// the folder by name).
	let mut app = window(&dir);
	view::files::set_open(&mut app, true);
	app.render();
	let host = attach(&mut app, &dir, &server);
	let pane = app.session.focus_id().expect("the host's shell");
	run_and_report_dir(&mut app, pane, &format!("cd '{}'", home.display()));
	let names = view_until(&mut app, "the host's folder in the Files pane", |app| {
		let root = app
			.session
			.files
			.root()
			.filter(|r| r.key.host == host && r.key.path == home && r.loaded())?;
		let tree = &root.tree;
		Some(
			tree
				.kids(tree.root())
				.iter()
				.map(|&k| tree.name_str(k).into_owned())
				.collect::<Vec<_>>(),
		)
	});
	assert!(names.iter().any(|n| n == "notes.txt"), "the host's folder: {names:?}");
	assert!(view::files::shows(&app), "the pane shows");
}

#[test]
fn a_git_block_opened_in_a_remote_window_reads_the_hosts_repository_through_its_daemon() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let (server, home) = serve_home(&dir);
	let repo = home.join("repo");
	std::fs::create_dir_all(&repo).expect("mkdir");
	for args in [&["init", "-q"][..], &[
		"-c",
		"user.name=t",
		"-c",
		"user.email=t@t",
		"commit",
		"-q",
		"--allow-empty",
		"-m",
		"first",
	]] {
		let status = Command::new("git")
			.args(args)
			.current_dir(&repo)
			.status()
			.expect("git runs");
		assert!(status.success(), "git {args:?}");
	}

	let mut app = window(&dir);
	let host = attach(&mut app, &dir, &server);
	let pane = app.session.focus_id().expect("the host's shell");
	run_and_report_dir(&mut app, pane, &format!("cd '{}'", repo.display()));
	view_until(&mut app, "the shell in the repository", |app| {
		app.session
			.pane(pane)
			.filter(|p| p.dir.path == repo)
			.map(|_| ())
	});

	// New git block, as the palette and its shortcut run it.
	view::git::open(&mut app);
	let block = app.session.focus_id().expect("the git block");
	assert!(app.session.pane(block).and_then(|p| p.git()).is_some(), "a git block has focus");
	assert_eq!(host_of(block), host, "the block is the host's");
	let commits = view_until(&mut app, "the host's history in the block", |app| {
		let root = view::git::root(app, block)?;
		let repo = view::git::repo(app, block)?;
		Some((root, repo.snap.commits.len())).filter(|(_, n)| *n > 0)
	});
	assert_eq!(commits.0.host, host);
	assert_eq!(commits.0.root, repo, "its worktree root there");
	assert_eq!(commits.1, 1, "one commit");
	assert!(app.session.repos.linked(host), "read through the host's daemon");
}

#[test]
fn a_task_manager_block_in_a_remote_window_lists_and_signals_the_hosts_processes() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let (server, _home) = serve_home(&dir);

	let mut app = window(&dir);
	let host = attach(&mut app, &dir, &server);
	view::procs::open(&mut app);
	let block = app.session.focus_id().expect("the task-manager block");
	assert_eq!(host_of(block), host, "the block is the host's");
	view_until(&mut app, "the host's processes in the block", |app| {
		let state = view::procs::state(app);
		(state["blocks"][0]["sampled"] == true && state["blocks"][0]["rows"].as_u64() > Some(0))
			.then_some(())
	});
	// The host's daemon sampled them: this machine's sampler never ran.
	assert!(app.procs.latest_snapshot(hosts::LOCAL).is_none(), "sampled here");

	// Quit goes to the host, which ends the process there.
	let mut sleeper = Command::new("sleep")
		.arg("60")
		.spawn()
		.expect("sleep starts");
	let target = vec![(sleeper.id(), String::from("sleep"))];
	view::procs::signal(&mut app, host, target, stencil_sys::process::Signal::Terminate);
	view_until(&mut app, "the host ending the process", |_| {
		sleeper.try_wait().expect("waits").map(|_| ())
	});
}

/// Whether a `python3` runs here: the notebook tests skip (saying so)
/// without one.
fn has_python() -> bool {
	Command::new("python3")
		.args(["-c", "pass"])
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.is_ok_and(|s| s.success())
}

/// A notebook whose first cell prints its kernel's pid and whose second
/// sleeps a while, then says so.
const PID_THEN_SLEEP: &str = r#"{
 "nbformat": 4,
 "nbformat_minor": 4,
 "metadata": {},
 "cells": [
  {"cell_type": "code", "metadata": {}, "execution_count": null, "outputs": [],
   "source": "import os\nprint(os.getpid())"},
  {"cell_type": "code", "metadata": {}, "execution_count": null, "outputs": [],
   "source": "import time\ntime.sleep(8)\nprint('slept')"}
 ]
}"#;

/// The text cell `cell`'s first output of notebook block `block` printed.
fn cell_text(app: &Tern, block: u64, cell: usize) -> Option<String> {
	let read = view::notebook::read(app, block, &view::read::Caps::default());
	read["cells"][cell]["outputs"][0]["text"]
		.as_str()
		.map(str::to_owned)
}

#[test]
fn a_notebook_block_in_a_remote_window_runs_cells_on_the_hosts_python() {
	if !has_python() {
		eprintln!("skipped: no python3 on PATH");
		return;
	}
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let (server, home) = serve_home(&dir);
	let path = home.join("remote.ipynb");
	std::fs::write(&path, PID_THEN_SLEEP).expect("write");

	let mut app = window(&dir);
	let host = attach(&mut app, &dir, &server);
	let file = FileRef { host, path };
	let block = view::notebook::open_file(&mut app, file, Where::Default).expect("the block opens");
	assert_eq!(host_of(block), host, "the block is the host's");
	view_until(&mut app, "the host's notebook loaded", |app| {
		(view::notebook::state(app)[0]["phase"] == "ready").then_some(())
	});

	// Every cell runs on the host's Python, through its daemon.
	view::notebook::world::Script::RunAll
		.run(&mut app)
		.expect("runs");
	let pid: u32 = view_until(&mut app, "the host kernel's pid", |app| {
		cell_text(app, block, 0)?.trim().parse().ok()
	});
	assert_ne!(pid, std::process::id(), "the kernel isn't the window's");
	assert_eq!(view::notebook::state(&app)[0]["kernel"]["pid"], pid, "the kernel the chip shows");
	view_until(&mut app, "the sleep running", |app| {
		(view::notebook::state(app)[0]["cells"][1]["state"] == "running").then_some(())
	});

	// The link drops mid-sleep: the host's daemon parks the kernel, and the
	// window takes it back once the service is back; the cell finishes.
	let port = server.port;
	drop(server);
	thread::sleep(Duration::from_secs(1));
	let server = serve_env(&dir, port, &["--relay", "none"], &[(
		"HOME",
		home.to_str().expect("a UTF-8 path"),
	)]);
	let slept = view_until(&mut app, "the cell finishing after the reconnect", |app| {
		cell_text(app, block, 1).filter(|t| t.contains("slept"))
	});
	assert_eq!(slept.trim(), "slept");
	let state = view::notebook::state(&app);
	assert_eq!(state[0]["cells"][1]["state"], "idle");
	assert_eq!(state[0]["kernel"]["pid"], pid, "the same kernel, adopted again");
	drop(server);
}

#[test]
fn a_remote_screen_session_mirrors_the_host_takes_input_and_reopens_after_a_reconnect() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	let (client, _) = connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in");

	// Frames come down the session's own stream into the mirror.
	let session = client.screen_session();
	session.send(ScreenRequest::Open(Open { fit: Some([320, 200]), ..Open::default() }));
	let started = wait_screen(&session, "the start", |e| matches!(e, ScreenEvent::Started { .. }));
	let ScreenEvent::Started { display, width, height } = started else {
		unreachable!()
	};
	assert!(width <= 320 && height <= 200, "fitted: {width}×{height}");
	let first = wait_frame(&session, "the first frame");

	// Input goes up and is drawn into a later frame.
	session.send(ScreenRequest::Ack(first));
	let (x, y) = (f32::from(u16::try_from(display.width / 2).unwrap_or(1)), 2.0);
	for buttons in [Button::Left.bit(), Buttons::default()] {
		session.send(ScreenRequest::Pointer { x, y, buttons, mods: ScreenMods::NONE });
	}
	let later = wait_frame(&session, "a frame drawing the input");
	assert!(later > first);
	session.send(ScreenRequest::Ack(later));

	// The link drops and comes back: the session opens again by itself,
	// fitted as before.
	session.send(ScreenRequest::Fit(Some([160, 100])));
	wait_screen(
		&session,
		"the refit",
		|e| matches!(e, ScreenEvent::Started { width, .. } if *width <= 160),
	);
	let port = server.port;
	drop(server);
	wait_update(&client, "the link noticing", |u| {
		matches!(u, Update::Link(LinkState::Reconnecting { .. }))
	});
	let server = serve(&dir, port);
	wait_update(&client, "the link coming back", |u| *u == Update::Link(LinkState::Connected));
	let again =
		wait_screen(&session, "the start again", |e| matches!(e, ScreenEvent::Started { .. }));
	assert!(
		matches!(again, ScreenEvent::Started { width, height, .. } if width <= 160 && height <= 100),
		"{again:?}"
	);
	wait_frame(&session, "a frame after the reconnect");

	drop(session);
	client.detach();
	drop(server);
}

#[test]
fn wrong_keys_denied_users_and_changed_host_keys_are_refused() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	let stranger = key(&dir.join("id_stranger"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	let fingerprint = |key: &PrivateKey| key.public().fingerprint();
	let (mine, theirs) = (fingerprint(&me), fingerprint(&stranger));
	// Whom a refusal says the client asked for, which keys it offered, and
	// when the refusal came.
	let asked = |denial: &Denial| {
		let keys = denial.keys.iter().map(|k| k.fingerprint.clone());
		(denial.user.clone(), keys.collect::<Vec<_>>(), denial.stage.clone())
	};

	// The client says whom it asked for and which keys it offered; the
	// service's log says what each key lacked (here: the authorized_keys
	// line).
	match connect_with(&spec, &options(&dir, &dir.join("id_stranger"))) {
		Err(ConnectError::Denied(denial)) => {
			assert_eq!(asked(&denial), (None, vec![theirs.clone()], DenialStage::Hello));
		},
		other => panic!("a key nobody authorized got {other:?}"),
	}
	let authorized = dir.join("authorized_keys").display().to_string();
	server.logged("the unlisted key and its file", |line| {
		line.contains(&theirs) && line.contains(&format!("not in {authorized}"))
	});
	// User mode serves only its own user; root never without a policy.
	let root = HostSpec { user: Some(String::from("root")), ..spec.clone() };
	match connect_with(&root, &options(&dir, &dir.join("id_me"))) {
		Err(ConnectError::Denied(denial)) => assert_eq!(
			asked(&denial),
			(Some(String::from("root")), vec![mine.clone()], DenialStage::Hello)
		),
		other => panic!("acting as root got {other:?}"),
	}
	server.logged("the key refused root", |line| line.contains(&mine) && line.contains("root"));
	// A pinned key that differs is a hard error naming both keys.
	let forged = dir.join("forged_hosts");
	KnownHosts::at(&forged)
		.trust(&spec.authority(), "SHA256:somebodyelse")
		.expect("pin");
	let opts = Options { known_hosts: forged, ..options(&dir, &dir.join("id_me")) };
	match connect_with(&spec, &opts) {
		Err(ConnectError::HostKeyMismatch { authority, expected, got }) => {
			assert_eq!(
				(authority, expected.as_str(), got.as_str()),
				(spec.authority(), "SHA256:somebodyelse", server.fingerprint.as_str())
			);
		},
		other => panic!("a changed host key got {other:?}"),
	}
	// The right key still gets in.
	let (client, _) = connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in");
	client.detach();
}

/// `tern remote install --prefix ROOT --state-dir STATE --allow USER`: the
/// state directory as installed under the prefix, and the host key's
/// fingerprint install printed.
fn install(root: &Path, state: &Path, allow: &str) -> (PathBuf, String) {
	let out = Command::new(checkout::tern())
		.args(["remote", "install", "--prefix"])
		.arg(root)
		.arg("--state-dir")
		.arg(state)
		.args(["--allow", allow])
		.stdin(Stdio::null())
		.output()
		.expect("install runs");
	let stdout = String::from_utf8_lossy(&out.stdout);
	assert!(out.status.success(), "{stdout}{}", String::from_utf8_lossy(&out.stderr));
	let fingerprint = stdout
		.lines()
		.find_map(|l| l.strip_prefix("host key "))
		.and_then(|l| l.split_whitespace().next())
		.unwrap_or_else(|| panic!("install names the host key: {stdout}"))
		.to_owned();
	(root.join(state.strip_prefix("/").expect("absolute")), fingerprint)
}

#[test]
fn an_installed_state_directory_keeps_the_host_key_and_its_policy_lets_the_allowed_user_in() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let whoami = Command::new("id").arg("-un").output().expect("id");
	let user = String::from_utf8_lossy(&whoami.stdout).trim().to_owned();
	let (state, installed) = install(&dir.join("root"), &dir.join("state"), &user);
	let access = state.join("access.toml");
	let with_state = |access: &Path| {
		let (state, access) = (state.to_string_lossy(), access.to_string_lossy());
		serve_with(&dir, 0, &["--relay", "none", "--state-dir", &state, "--access", &access])
	};

	// The service uses the key install made, run after run.
	let server = with_state(&access);
	assert_eq!(server.fingerprint, installed, "the installed host key");
	let spec = pinned(&dir, &server, None);
	let (client, welcome) =
		connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("--allow lets me in");
	assert_eq!(welcome.identity.acting().user, user);
	client.detach();
	drop(server);
	let again = with_state(&access);
	assert_eq!(again.fingerprint, installed, "a restart keeps the host key");
	drop(again);

	// A policy allowing someone else lets my key in as nobody.
	let (elsewhere, _) = install(&dir.join("other"), &dir.join("state"), "tern-nobody");
	let server = with_state(&elsewhere.join("access.toml"));
	let spec = pinned(&dir, &server, None);
	match connect_with(&spec, &options(&dir, &dir.join("id_me"))) {
		Err(ConnectError::Denied { .. }) => {},
		other => panic!("a key the policy does not allow got {other:?}"),
	}
}

#[test]
fn a_host_whose_udp_never_answers_is_unreachable_naming_the_way_tried_and_the_wait() {
	let (_tmp, dir) = scratch();
	key(&dir.join("id_me"));
	// A socket that swallows every packet, like a network that drops UDP.
	let silent = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
	let addr = silent.local_addr().expect("addr");
	let spec = HostSpec { host: String::from("127.0.0.1"), port: addr.port(), user: None };
	let opts = Options { timeout: Duration::from_secs(1), ..options(&dir, &dir.join("id_me")) };
	match connect_with(&spec, &opts) {
		Err(ConnectError::Unreachable(Unreachable { ways, timeout: Some(waited), .. })) => {
			assert_eq!((ways, waited), (vec![Way::Udp(addr)], opts.timeout));
		},
		other => panic!("a silent host got {other:?}"),
	}
	drop(silent);
}

#[test]
fn a_host_saved_where_nothing_answers_logs_in_by_another_way_pinned_to_its_key() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let server = serve(&dir, 0);
	// Saved where a socket swallows every packet, like an address whose
	// network went away; the host's key is pinned there and, by the next
	// line, at its real port too.
	let silent = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
	let port = silent.local_addr().expect("addr").port();
	let spec = HostSpec { host: String::from("127.0.0.1"), port, user: None };
	KnownHosts::at(dir.join("known_hosts"))
		.trust(&spec.authority(), &server.fingerprint)
		.expect("pin");
	pinned(&dir, &server, None);
	let (client, welcome) =
		connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in the other way");
	assert_eq!(welcome.identity.acting().method, Method::SshKey);
	assert_eq!(server.logged_in(1), 1, "one login, over the way that answered");
	client.detach();
	drop(silent);
}

#[test]
fn the_devices_own_key_logs_in_without_an_agent_or_key_files() {
	let (_tmp, dir) = scratch();
	// Whatever the agent and `~/.ssh` hold, the host authorizes only the
	// device key: the login below proves it is offered and signs.
	let device = key(&dir.join("id_device"));
	stencil_tern::device::import(&stencil_secrets::secrets(), &dir.join("id_device"))
		.expect("the device key");
	std::fs::remove_file(dir.join("id_device")).expect("no key file left");
	authorize(&dir, &[&device]);
	let server = serve(&dir, 0);
	let spec = pinned(&dir, &server, None);
	let opts = Options { auth: Auth::Auto, ..options(&dir, &dir.join("none")) };
	let (client, welcome) = connect_with(&spec, &opts).expect("the device key logs in");
	let hop = welcome.identity.acting();
	assert_eq!(hop.method, Method::SshKey);
	let fingerprint = device.public().fingerprint();
	assert!(hop.principal.starts_with(&fingerprint), "the device key is the identity: {hop:?}");
	client.detach();
}

/// The system service as root, for real (ignored by default: it needs
/// root), where Tern keeps `utmpx` records.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod system {
	use std::os::unix::fs::{OpenOptionsExt as _, chown};

	use stencil_sys::user::Account;

	use super::*;

	/// Undoes what the test changed outside its temporary directory, last
	/// change first.
	#[derive(Default)]
	struct Undo {
		/// The steps, in the order the changes were made.
		steps: Vec<Box<dyn FnOnce()>>,
	}

	impl Undo {
		/// Runs `undo` when dropped.
		fn push(&mut self, undo: impl FnOnce() + 'static) {
			self.steps.push(Box::new(undo));
		}
	}

	impl Drop for Undo {
		fn drop(&mut self) {
			while let Some(undo) = self.steps.pop() {
				undo();
			}
		}
	}

	/// A NUL-padded `utmpx` field as text.
	fn field(chars: &[libc::c_char]) -> String {
		let bytes: Vec<u8> = chars
			.iter()
			.map(|c| c.to_ne_bytes()[0])
			.take_while(|&b| b != 0)
			.collect();
		String::from_utf8_lossy(&bytes).into_owned()
	}

	/// A `utmpx` record of a Tern login.
	#[derive(Clone, Debug, PartialEq, Eq)]
	struct Record {
		/// `tern/<pid>`.
		line: String,
		/// `USER_PROCESS` while logged in, `DEAD_PROCESS` after.
		kind: libc::c_short,
		/// Who (empty once dead).
		user: String,
		/// The login helper.
		pid:  libc::pid_t,
	}

	/// Every `utmpx` record on a `tern/…` line.
	fn tern_records() -> Vec<Record> {
		let mut out = Vec::new();
		// SAFETY: the utmpx calls are paired; each record is copied out
		// before the next call.
		unsafe {
			libc::setutxent();
			loop {
				let entry = libc::getutxent();
				if entry.is_null() {
					break;
				}
				let entry = &*entry;
				let line = field(&entry.ut_line);
				if line.starts_with("tern/") {
					out.push(Record {
						line,
						kind: entry.ut_type,
						user: field(&entry.ut_user),
						pid: entry.ut_pid,
					});
				}
			}
			libc::endutxent();
		}
		out
	}

	/// Adds `line` to `account`'s own `~/.ssh/authorized_keys` (which is
	/// what the system service reads), creating what is missing as theirs;
	/// `undo` puts everything back.
	fn authorize_for_real(account: &Account, line: &str, undo: &mut Undo) {
		let ssh = account.home.join(".ssh");
		if !ssh.exists() {
			std::fs::create_dir(&ssh).expect("mkdir ~/.ssh");
			std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).expect("chmod");
			chown(&ssh, Some(account.uid), Some(account.gid)).expect("chown ~/.ssh");
			let dir = ssh.clone();
			undo.push(move || {
				let _ = std::fs::remove_dir(&dir);
			});
		}
		let path = ssh.join("authorized_keys");
		if let Ok(before) = std::fs::read(&path) {
			let mut text = before.clone();
			if !text.is_empty() && !text.ends_with(b"\n") {
				text.push(b'\n');
			}
			text.extend_from_slice(line.as_bytes());
			std::fs::write(&path, text).expect("add the key");
			undo.push(move || {
				let _ = std::fs::write(&path, before);
			});
		} else {
			use std::io::Write as _;
			std::fs::OpenOptions::new()
				.write(true)
				.create_new(true)
				.mode(0o600)
				.open(&path)
				.and_then(|mut f| f.write_all(line.as_bytes()))
				.expect("authorized_keys");
			chown(&path, Some(account.uid), Some(account.gid)).expect("chown authorized_keys");
			undo.push(move || {
				let _ = std::fs::remove_file(&path);
			});
		}
	}

	/// Puts `from` at `to` unless something is there; `undo` removes it.
	fn place(from: &Path, to: &Path, undo: &mut Undo) {
		if to.exists() {
			return;
		}
		std::fs::copy(from, to).unwrap_or_else(|e| panic!("{}: {e}", to.display()));
		let to = to.to_path_buf();
		undo.push(move || {
			let _ = std::fs::remove_file(&to);
		});
	}

	/// Waits until `records` (read afresh each time) satisfy `done`.
	fn wait_records(what: &str, done: impl Fn(&[Record]) -> bool) -> Vec<Record> {
		let deadline = Instant::now() + WAIT;
		loop {
			let records = tern_records();
			if done(&records) {
				return records;
			}
			assert!(Instant::now() < deadline, "waited for {what}; utmpx has {records:?}");
			thread::sleep(Duration::from_millis(50));
		}
	}

	/// `tern remote install --allow USER` into a temporary prefix and state
	/// directory, `tern remote serve` in system mode on loopback with that
	/// state directory (its policy and host key), and a login with a
	/// throwaway key as the user who ran sudo: the
	/// login shows in `utmpx` while it lasts and is marked dead after, the
	/// user's daemon runs as the user, and a pane with no program runs the
	/// account's login shell.
	///
	/// It changes the machine for its duration, and puts everything back:
	/// the key goes into the user's own `~/.ssh/authorized_keys` (the
	/// system service reads only that) and the installed PAM profile into
	/// `/etc/pam.d/tern` when it is missing. It attaches to the user's
	/// session daemon, starting it if it
	/// is not running (a running one keeps its sessions; the test's panes
	/// are killed at the end).
	#[test]
	#[ignore = "needs root: sudo -E cargo test -p stencil-tern --test it remote:: -- --ignored"]
	fn the_system_service_logs_the_sudo_user_in_for_real() {
		if !stencil_sys::user::is_root() {
			eprintln!(
				"skipped: the system service needs root; run `sudo -E cargo test -p stencil-tern \
				 --test remote -- --ignored`"
			);
			return;
		}
		let Some(user) = std::env::var("SUDO_USER")
			.ok()
			.filter(|u| !u.is_empty() && u != "root")
		else {
			eprintln!(
				"skipped: run through sudo as a regular user (SUDO_USER names whom the test logs in)"
			);
			return;
		};
		let account = Account::lookup(&user).expect("the user has a password database entry");
		let tern = checkout::tern();
		// Under /tmp (root's, sticky), not the invoking user's TMPDIR: the
		// system service takes its policy and host key only from where root
		// alone can change them.
		let tmp = tempfile::tempdir_in("/tmp").expect("tmp");
		let dir = tmp.path().canonicalize().expect("real path");
		let mut undo = Undo::default();

		// Install into a prefix: the PAM profile, the state directory with
		// the policy letting the user's own keys in, and the host key.
		let (state, _) = install(&dir.join("root"), &dir.join("state"), &user);
		let profile = dir.join("root/etc/pam.d/tern");
		assert!(state.join("access.toml").is_file() && profile.is_file(), "policy and PAM profile");
		place(&profile, Path::new("/etc/pam.d/tern"), &mut undo);

		// A throwaway key in the user's authorized_keys.
		let me = key(&dir.join("id_me"));
		let line = format!("{} tern-system-test\n", me.public().to_openssh());
		authorize_for_real(&account, &line, &mut undo);

		let server = launch(
			Command::new(tern)
				.args(["remote", "serve", "--listen", "127.0.0.1:0", "--relay", "none", "--state-dir"])
				.arg(&state),
		);
		let spec = pinned(&dir, &server, Some(user.as_str()));
		let before = tern_records();
		let (client, welcome) =
			connect_with(&spec, &options(&dir, &dir.join("id_me"))).expect("logs in as the user");
		let hop = welcome.identity.acting();
		assert_eq!((hop.method, hop.user.as_str()), (Method::SshKey, user.as_str()));

		// `who` lists the login: a USER_PROCESS record on `tern/<helper pid>`.
		let records = wait_records("the login's record", |records| {
			records
				.iter()
				.any(|r| r.kind == libc::USER_PROCESS && r.user == user && !before.contains(r))
		});
		let login = records
			.into_iter()
			.find(|r| r.kind == libc::USER_PROCESS && r.user == user && !before.contains(r))
			.expect("the login's record");
		assert_eq!(login.line, format!("tern/{}", login.pid), "the line names the login helper");

		// The daemon (so every pane) runs as the user, and a pane with no
		// program is the account's login shell.
		let home = Path::new("~");
		let (probe, shell) = (welcome.ids + 1, welcome.ids + 2);
		let whose = spawn(probe, home, "/bin/sh", &["-c", "echo \"uid=$(id -u)\""]);
		let mut ids = client.spawn(whose, Config::default());
		wait_for(&mut ids, "the pane's uid", |t| t.contains(&format!("uid={}", account.uid)));
		let mut sh = client.spawn(spawn(shell, home, "", &[]), Config::default());
		sh.write(b"echo \"[$0]\"\r");
		let name = account
			.shell
			.as_deref()
			.and_then(Path::file_name)
			.expect("a shell")
			.to_string_lossy()
			.into_owned();
		wait_for(&mut sh, "the account's login shell", |t| t.contains(&format!("{name}]")));

		// Leaving ends the login: its record is marked dead.
		client.kill(probe);
		client.kill(shell);
		client.detach();
		wait_records("the login's record marked dead", |records| {
			records
				.iter()
				.filter(|r| r.line == login.line)
				.all(|r| r.kind == libc::DEAD_PROCESS)
				&& records.iter().any(|r| r.line == login.line)
		});
		drop(server);
	}
}

/// The host half of the served account's `kata` plugin: a widget counting
/// held runs, kept on the host alone, that the `kata-hold` command line
/// makes the host's worker hold one more of a moment later, from a timer
/// (no `cx` reaches a window there).
const KATA: &str = r#"local tern = require("tern")
local held = 0
tern.chrome.widget("held", {
	name = "Held runs",
	description = "Runs waiting for you",
	render = function()
		return { text = held .. " held", tone = if held > 0 then "accent" else "muted" }
	end,
})
tern.on("command_started", function(ev)
	if ev.line == "kata-hold" then
		tern.timer(50, function()
			held += 1
			tern.chrome.refresh()
		end)
	end
end)
"#;

#[test]
fn a_host_halfs_widget_shows_in_a_remote_windows_bar_and_follows_the_host() {
	let (_tmp, dir) = scratch();
	let me = key(&dir.join("id_me"));
	authorize(&dir, &[&me]);
	let plugin = dir.join("server/plugins/kata");
	std::fs::create_dir_all(&plugin).expect("the plugin's directory");
	let manifest =
		"schema = 1\nid = \"kata\"\nname = \"Kata\"\nversion = \"1\"\nhost = \"host.luau\"\n";
	std::fs::write(plugin.join("plugin.toml"), manifest).expect("a manifest");
	std::fs::write(plugin.join("host.luau"), KATA).expect("a host entry");
	let (server, _home) = serve_home(&dir);

	let settings = Settings {
		widgets: vec![stencil_tern::widgets::Placed::new("kata/held")],
		..Settings::default()
	};
	let mut app = Tern::new(Session::new(settings, dir.clone(), true));
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	let host = attach(&mut app, &dir, &server);
	assert_ne!(host, hosts::LOCAL, "a remote window");
	let bar = |app: &Tern| {
		let widget = app
			.ui
			.query_all("#widgetbar .wg[data-widget='kata/held']")
			.expect("a selector");
		widget.first().map(|&w| app.ui.text_content(w))
	};
	view_until(&mut app, "the host's widget in the bar", |app| {
		bar(app).filter(|text| text.contains("0 held"))
	});
	let decl = stencil_tern::plugins::widgets(&app)
		.into_iter()
		.find(|d| d.plugin == "kata" && d.id == "held")
		.expect("offered to the bar's editor");
	assert_eq!((decl.plugin_name.as_str(), decl.name.as_str()), ("Kata", "Held runs"));

	let pane = app.session.focus_id().expect("the host's shell");
	type_into(&mut app.session, pane, "printf '\\033]133;C;cmdline=kata-hold\\007'\r");
	view_until(&mut app, "the widget after the host held a run", |app| {
		bar(app).filter(|text| text.contains("1 held"))
	});
	let view = stencil_tern::plugins::widget(&app, "kata", "held", None).expect("a view");
	assert_eq!(view.tone.as_deref(), Some("accent"));
}
