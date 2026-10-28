//! `tern remote serve`: the network service (see the [module docs](super)
//! for the design and threat model).
//!
//! Two endpoints take connections: the direct one on UDP [`DEFAULT_PORT`]
//! and, unless `--no-iroh`, an iroh endpoint with the host key as its
//! identity ([`overlay`]). Both feed one pipeline: rate limit → QUIC/TLS
//! handshake → authentication on the control stream ([`authenticate`]) →
//! the user's session daemon ([`attach`]: in system mode through a real
//! login) → [`proxy`] until either side leaves. Everything before
//! authentication succeeds — handshake, control stream, authentication,
//! the denial — runs under one absolute deadline ([`PRE_AUTH`]).
//!
//! On `SIGTERM` or `SIGINT` (on Windows, which has neither: asked through
//! its control pipe, `\\.\pipe\tern-<user>-remote`, or by Ctrl+C,
//! Ctrl+Break, its console closing or the machine shutting down) the
//! service closes every connection saying `restarting` and gives the
//! closes a moment to go out ([`stop`]), so clients reconnect at once
//! instead of waiting out their idle timeout.
//!
//! A Windows host has no system service (logins, PAM, utmpx): it serves
//! the user who runs it, `--user` or not.

use std::{
	collections::{HashMap, HashSet},
	fmt, io,
	net::{IpAddr, SocketAddr},
	path::{Path, PathBuf},
	process::{ExitCode, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};
#[cfg(unix)]
use std::{
	ffi::CStr,
	fs::File,
	io::Read as _,
	os::{
		fd::FromRawFd as _,
		unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
	},
	process::Child,
};

use bytes::Bytes;
use noq::{Endpoint, RecvStream, SendStream};
use parking_lot::Mutex;
#[cfg(unix)]
use stencil_platform::user;
use stencil_platform::user::Account;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::{
	io::{AsyncRead, AsyncWrite},
	sync::{Notify, Semaphore, mpsc},
};

#[cfg(windows)]
use super::control;
use super::{
	DEFAULT_PORT, auth,
	conn::Conn,
	install,
	limit::{Limiter, Source},
	network::{Interfaces, Network},
	overlay::{self, Infra},
	pair,
	policy::{Origin, Policy, Privilege},
	proto::{self, ClientMsg, ServerMsg},
	service::Service,
	tailscale, tls, update,
};
#[cfg(unix)]
use super::{
	login,
	policy::{self, Pam},
	strict,
};
use crate::{
	daemon::{
		identity::{self, Hop, Identity, Method, sanitize},
		transport::AsyncClientStream,
		wire::{self, Reply, Request, Route},
	},
	sshkey::PublicKey,
	update::Install,
};

/// How long authentication may take.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long a connection may take from its first packet until it is
/// authenticated or has heard "denied": [`HANDSHAKE`], [`DENY_DELAY`] and
/// room for the TLS handshake and the denial. A connection past it is
/// closed, whatever it is waiting for, and its handshake slot freed.
const PRE_AUTH: Duration = Duration::from_secs(15);
/// Tailscale `whois` lookups in progress at once (each on a blocking
/// thread, for at most [`tailscale::TIMEOUT`]); beyond them clients fall
/// back to SSH keys.
const MAX_WHOIS: usize = 4;
/// The largest `authorized_keys` read (system mode).
#[cfg(unix)]
const MAX_AUTHORIZED_KEYS: u64 = 1 << 20;
/// How long a failed attempt waits before it hears "denied".
const DENY_DELAY: Duration = Duration::from_secs(1);
/// How long a silent connection lives (clients keep alive every second).
const IDLE: Duration = Duration::from_secs(30);
/// Handshakes in progress at once.
const MAX_PENDING: usize = 64;
/// Keys a client may offer.
const MAX_KEYS: usize = 16;
/// How long a freshly started daemon (user mode) gets to answer.
const STARTUP: Duration = Duration::from_secs(5);
/// The close code telling clients the service is stopping and will be back:
/// reconnect now.
const RESTARTING: u32 = 3;
/// How long a stopping service waits for its closes to go out.
const STOP_GRACE: Duration = Duration::from_secs(1);
/// How long a connection that asked to update may take to say which
/// build, once accepted.
const UPDATE_WAIT: Duration = Duration::from_secs(30);
/// How long the service waits, after saying an update is installed, for
/// the client to hang up before it starts again (closing first would drop
/// the news).
const UPDATE_GOODBYE: Duration = Duration::from_secs(3);
/// The send priority of a pane's scrollback stream ([`Route::History`]),
/// below every other stream's (0): megabytes of scrollback go out only
/// when the panes' output, the screens and control have nothing to send.
const HISTORY_PRIORITY: i32 = -1;

/// Whom the service serves.
enum Mode {
	/// `--user` (on Windows, always): only the invoking user, no login
	/// switching; refused at startup while they turned sharing off
	/// ([`crate::settings::Settings::share_sessions`]).
	User {
		/// The user.
		account:    Account,
		/// Who may act as them.
		policy:     Policy,
		/// Their `authorized_keys`.
		authorized: PathBuf,
		/// The service's state directory: its "Connect from mobile" offers
		/// ([`pair`]).
		state:      PathBuf,
	},
	/// Root: any user the policy (re-read per connection) allows, through a
	/// real login.
	#[cfg(unix)]
	System {
		/// The policy file.
		access: PathBuf,
	},
}

/// The service's state.
struct Server {
	/// Whom it serves.
	mode:    Mode,
	/// This host's name, for identity hops.
	host:    String,
	/// Failed attempts by address.
	limiter: Mutex<Limiter>,
	/// Bounds handshakes in progress.
	pending: Semaphore,
	/// Bounds Tailscale lookups in progress (a permit lives as long as its
	/// blocking worker, even when the handshake gave up on it).
	whois:   Arc<Semaphore>,
	/// [`PRE_AUTH`] (shorter in tests).
	preauth: Duration,
	/// Authenticated connections, to close when the service stops.
	live:    Mutex<HashMap<u64, Conn>>,
	/// The next key in `live`.
	next:    AtomicU64,
	/// What an update over the link installs over (`None`: this service
	/// takes none, [`update::updatable`]).
	install: Option<Install>,
	/// An update over the link asking the service to start again.
	restart: Restart,
}

/// An update over the link under way, and the service's start as the build
/// it installed.
#[derive(Default)]
struct Restart {
	/// An update is under way: another is refused meanwhile.
	busy: AtomicBool,
	/// The executable to start in this one's stead, once an update
	/// installed it.
	exe:  Mutex<Option<PathBuf>>,
	/// Told once `exe` is set.
	now:  Notify,
}

impl Restart {
	/// Has the service close every connection and start `exe` in its stead.
	fn request(&self, exe: PathBuf) {
		*self.exe.lock() = Some(exe);
		self.now.notify_one();
	}
}

impl Server {
	/// What the service is, as every acceptance says.
	fn service(&self) -> Service {
		Service {
			version:                crate::VERSION.to_owned(),
			commit:                 crate::commit().unwrap_or_default().to_owned(),
			target:                 crate::update::target().to_owned(),
			#[cfg(unix)]
			system:                 matches!(self.mode, Mode::System { .. }),
			#[cfg(windows)]
			system:                 false,
			updates:                self.install.is_some(),
		}
	}
}

/// Parsed `tern remote serve` arguments.
struct Args {
	/// `--user` (on Windows, always).
	user:            bool,
	/// `--listen`.
	listen:          Option<SocketAddr>,
	/// `--access`.
	access:          Option<PathBuf>,
	/// `--authorized-keys` (user mode).
	authorized_keys: Option<PathBuf>,
	/// `--state-dir`.
	state_dir:       Option<PathBuf>,
	/// `--relay`, `--pkarr`; `None` with `--no-iroh`.
	iroh:            Option<Infra>,
}

/// The variable naming the service's state directory when `--state-dir`
/// does not.
pub(super) const STATE_DIR_ENV: &str = "TERN_REMOTE_DIR";
/// The system service's state directory by default (Unix: a Windows host
/// has no system service).
pub(super) const SYSTEM_STATE_DIR: &str = "/etc/tern";

/// Where the service keeps its state: the host key (`host_key`,
/// `host_cert.der`) and, in system mode, the policy
/// ([`super::policy::FILE_NAME`]). `flag` (`--state-dir`), else
/// `$TERN_REMOTE_DIR`, else [`SYSTEM_STATE_DIR`] for the system service
/// and Tern's config directory for a `user`'s (on Windows every service
/// is a user's); `None` when the user has none.
pub(super) fn state_dir(user: bool, flag: Option<&Path>) -> Option<PathBuf> {
	let system = cfg!(unix) && !user;
	flag
		.map(Path::to_path_buf)
		.or_else(|| {
			std::env::var_os(STATE_DIR_ENV)
				.filter(|v| !v.is_empty())
				.map(PathBuf::from)
		})
		.or_else(|| {
			if system {
				Some(PathBuf::from(SYSTEM_STATE_DIR))
			} else {
				crate::settings::config_dir()
			}
		})
}

/// Resolves `path` (the system service's state directory or policy, which
/// decide who may log in as whom, root included) to the path to use from
/// then on — the same file, by a way without symbolic links — refusing it
/// unless root alone can change what it names. Each step of the way as
/// spelled, and as each symbolic link on it leads, is checked: every
/// symbolic link owned by root, every directory and the file itself owned
/// by root and writable by nobody else (a directory on the way may be
/// world-writable with the sticky bit, as `/tmp` is: then nobody else can
/// replace what root put there). Where `path` does not exist yet, the
/// directory it would be made in must be root's alone, the rest being made
/// by root.
///
/// Using the resolved path afterwards (not `path` again) keeps a check that
/// passed true: nothing on it can be swapped by anyone but root.
///
/// # Errors
/// What is wrong with which directory, link or file, to print.
#[cfg(unix)]
pub(super) fn root_only(path: &Path) -> Result<PathBuf, String> {
	use std::{collections::VecDeque, ffi::OsString, path::Component};
	/// Symbolic links followed at most (Linux's `MAXSYMLINKS`).
	const MAX_LINKS: usize = 40;
	/// Queues `path`'s components (after any root) in front of `todo`.
	fn queue(todo: &mut VecDeque<OsString>, path: &Path) {
		for component in path.components().rev() {
			match component {
				Component::Normal(name) => todo.push_front(name.to_owned()),
				Component::ParentDir => todo.push_front(OsString::from("..")),
				Component::RootDir | Component::Prefix(_) | Component::CurDir => {},
			}
		}
	}
	let refuse = |at: &Path, why: &str| {
		format!(
			"{}: {} {why}; the system service's policy and host key must be changeable by root alone \
			 (use a root-owned directory on persistent storage, such as /etc/tern or \
			 /home/.tern-remote, or serve only yourself with --user)",
			path.display(),
			at.display()
		)
	};
	// Why `meta` (of `at`) is not root's alone; `Ok(true)` when it passes
	// only as a sticky directory (fine to pass through, not to make in).
	let check = |at: &Path, meta: &std::fs::Metadata, last: bool| {
		let mode = meta.mode();
		let sticky = meta.is_dir() && mode & 0o1000 != 0 && !last;
		if meta.uid() != 0 {
			Err(refuse(at, &format!("is owned by uid {}", meta.uid())))
		} else if mode & 0o022 == 0 {
			Ok(false)
		} else if sticky {
			Ok(true)
		} else {
			Err(refuse(at, "is writable by group or others"))
		}
	};
	let absolute = if path.is_absolute() {
		path.to_path_buf()
	} else {
		std::env::current_dir()
			.map_err(|e| format!("{}: {e}", path.display()))?
			.join(path)
	};
	let mut real = PathBuf::from("/");
	let root = std::fs::symlink_metadata(&real).map_err(|e| format!("/: {e}"))?;
	if check(&real, &root, false)? {
		return Err(refuse(&real, "is writable by group or others"));
	}
	let mut todo = VecDeque::new();
	queue(&mut todo, &absolute);
	// Per component of `real`, whether it passed only as a sticky
	// directory; whether `real` does not exist (made by root later, as is
	// everything below it).
	let mut lenient: Vec<bool> = Vec::new();
	let mut missing = false;
	let mut links = 0;
	while let Some(name) = todo.pop_front() {
		if name == ".." {
			if missing {
				return Err(format!(
					"{}: `..` below {}, which does not exist",
					path.display(),
					real.display()
				));
			}
			// `real` holds no symbolic links: its parent is the one it was
			// reached from (and checked) or `/`.
			real.pop();
			lenient.pop();
			continue;
		}
		let next = real.join(&name);
		if missing {
			real = next;
			continue;
		}
		let meta = match std::fs::symlink_metadata(&next) {
			Ok(meta) => meta,
			Err(error) if error.kind() == io::ErrorKind::NotFound => {
				if lenient.last() == Some(&true) {
					return Err(refuse(&real, "is writable by group or others"));
				}
				missing = true;
				real = next;
				continue;
			},
			Err(error) => return Err(format!("{}: {}: {error}", path.display(), next.display())),
		};
		if meta.file_type().is_symlink() {
			if meta.uid() != 0 {
				return Err(refuse(&next, &format!("is a symbolic link owned by uid {}", meta.uid())));
			}
			links += 1;
			if links > MAX_LINKS {
				return Err(format!("{}: too many levels of symbolic links", path.display()));
			}
			let target = std::fs::read_link(&next)
				.map_err(|e| format!("{}: {}: {e}", path.display(), next.display()))?;
			if target.is_absolute() {
				real = PathBuf::from("/");
				lenient.clear();
			}
			queue(&mut todo, &target);
			continue;
		}
		lenient.push(check(&next, &meta, todo.is_empty())?);
		real = next;
	}
	Ok(real)
}

/// Parses the arguments (on Windows `--user` is the only mode, and may be
/// left out).
fn parse(args: &[String]) -> Result<Args, String> {
	let mut out = Args {
		user:            cfg!(windows),
		listen:          None,
		access:          None,
		authorized_keys: None,
		state_dir:       None,
		iroh:            None,
	};
	let mut infra = Infra::stencil();
	let mut no_iroh = false;
	let url = |flag: &str, value: &str| {
		if value == "none" {
			return Ok(None);
		}
		value
			.parse()
			.map(Some)
			.map_err(|e| format!("{flag}: {value:?}: {e}"))
	};
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
		match arg.as_str() {
			"--user" => out.user = true,
			"--listen" => out.listen = Some(value()?.parse().map_err(|e| format!("--listen: {e}"))?),
			"--access" => out.access = Some(PathBuf::from(value()?)),
			"--authorized-keys" => out.authorized_keys = Some(PathBuf::from(value()?)),
			"--state-dir" => out.state_dir = Some(PathBuf::from(value()?)),
			"--relay" => {
				// A relay of one's own may serve QUIC address discovery (an
				// iroh-relay with `enable_quic_addr_discovery` and TLS, UDP
				// 7842 open; off by default): probe it there, which one
				// without it does not answer.
				infra.relay = url(arg, value()?)?;
				infra.qad = true;
			},
			"--pkarr" => infra.pkarr = url(arg, value()?)?,
			"--no-iroh" => no_iroh = true,
			other => return Err(format!("unknown argument {other}")),
		}
	}
	out.iroh = (!no_iroh).then_some(infra);
	if out.authorized_keys.is_some() && !out.user {
		return Err(String::from(
			"--authorized-keys is for --user; the system service reads each user's own",
		));
	}
	Ok(out)
}

/// `tern remote host-key [--user | --state-dir DIR]`: the service's iroh
/// endpoint id and fingerprint as one JSON line, making the host key first
/// if there is none (what a cloud machine's bootstrap reports back). The
/// service is the one in `DIR`; with `--user` this user's own `tern remote
/// serve --user`, installed or not (root's own, which setup may run
/// detached, among them); else the installed one ([`key_service`]). A
/// Windows host has no system service: there it is this user's own,
/// `--user` or not.
pub(super) fn host_key_main(args: &[String]) -> ExitCode {
	let fail = |message: &str| {
		eprintln!("tern remote host-key: {message}");
		ExitCode::FAILURE
	};
	let (user, flag) = match args {
		#[cfg(unix)]
		[] => match key_service(user::is_root(), install::installed) {
			Ok(service) => service,
			Err(why) => return fail(why),
		},
		#[cfg(windows)]
		[] => (true, install::installed(true).and_then(|s| s.state_dir)),
		[flag] if flag == "--user" => (true, install::installed(true).and_then(|s| s.state_dir)),
		[flag, dir] if flag == "--state-dir" => (true, Some(PathBuf::from(dir))),
		_ => {
			eprintln!("usage: tern remote host-key [--user | --state-dir DIR]");
			return ExitCode::from(2);
		},
	};
	let Some(dir) = state_dir(user, flag.as_deref()) else {
		return fail("no config directory for the host key; pass --state-dir DIR");
	};
	// The system service's directory as the service takes it, or not at all.
	#[cfg(unix)]
	let dir = if user {
		dir
	} else {
		match root_only(&dir) {
			Ok(dir) => dir,
			Err(why) => return fail(&why),
		}
	};
	let key = match tls::HostKey::load_or_create(&dir) {
		Ok(key) => key,
		Err(error) => return fail(&format!("host key in {}: {error}", dir.display())),
	};
	println!(
		"{}",
		serde_json::json!({
			"endpoint_id": key.secret_key().public().to_string(),
			"fingerprint": key.fingerprint(),
		})
	);
	ExitCode::SUCCESS
}

/// Whose host key `tern remote host-key` shows without `--user` or
/// `--state-dir`: whether it is a `--user` service's and the `--state-dir`
/// it was installed with. Everyone, root included, gets their own user
/// service (`installed(true)`, as [`install::installed`]); else the
/// system's file (`installed(false)`): root gets the system service, anyone
/// else theirs when it runs a `--user` service (a cloud machine's); else,
/// nothing installed, root the system service's default and anyone else
/// their own. A host key the caller cannot have is an error saying who can.
///
/// # Errors
/// The system service's key asked for without root, and a `--user` service
/// in the system's file (run as some user) asked for by root.
#[cfg(unix)]
fn key_service(
	root: bool,
	installed: impl Fn(bool) -> Option<install::Installed>,
) -> Result<(bool, Option<PathBuf>), &'static str> {
	if let Some(own) = installed(true).filter(|service| service.user) {
		return Ok((true, own.state_dir));
	}
	match (root, installed(false)) {
		(true, Some(service)) if service.user => Err(
			"the installed service is a --user one: run `tern remote host-key` as the user it runs as",
		),
		(true, Some(service)) => Ok((false, service.state_dir)),
		(false, Some(service)) if service.user => Ok((true, service.state_dir)),
		(false, Some(_)) => Err(
			"the system service's host key is root's: run `sudo tern remote host-key` (or pass \
			 --user for a `tern remote serve --user` of yours)",
		),
		(_, None) => Ok((!root, None)),
	}
}

/// `tern remote serve [--user] [--listen ADDR:PORT] [--state-dir DIR]
/// [--access FILE] [--authorized-keys FILE] [--relay URL|none] [--pkarr
/// URL|none] [--no-iroh]`.
pub(super) fn main(args: &[String]) -> ExitCode {
	let fail = |message: &str| {
		tracing::error!(error = message, "remote server startup failed");
		eprintln!("tern remote serve: {message}");
		ExitCode::FAILURE
	};
	let args = match parse(args) {
		Ok(args) => args,
		Err(error) => {
			eprintln!("tern remote serve: {error}");
			return ExitCode::from(2);
		},
	};
	#[cfg(unix)]
	let mode = if args.user {
		user_mode(&args)
	} else {
		system_mode(&args)
	};
	#[cfg(windows)]
	let mode = user_mode(&args);
	let (mode, key_dir) = match mode {
		Ok(mode) => mode,
		Err(error) => return fail(&error),
	};
	// One service per user, its control pipe the lock: held for the
	// service's life, given up before it starts again.
	#[cfg(windows)]
	let mut held = match control::claim() {
		Ok(Some(held)) => held,
		Ok(None) => return fail(&running_already(control::find())),
		Err(error) => return fail(&format!("the service's control pipe: {error}")),
	};
	let host = match tls::HostKey::load_or_create(&key_dir) {
		Ok(host) => host,
		Err(error) => return fail(&format!("host key in {}: {error}", key_dir.display())),
	};
	// Found before any install renames this executable aside.
	let install = std::env::current_exe()
		.and_then(|exe| exe.canonicalize())
		.ok()
		.and_then(|exe| update::updatable(args.user, &exe));
	// After an update restarted the service, the user's daemon of the old
	// build becomes this one in place, every program running on, before
	// the windows reconnect (the system service's logins do it per user).
	// A Windows daemon never upgrades in place.
	#[cfg(unix)]
	if let Mode::User { .. } = mode
		&& let Some(socket) = crate::daemon::socket_path()
		&& let Ok(daemon) = std::os::unix::net::UnixStream::connect(&socket)
	{
		login::upgrade_outdated(daemon);
	}
	let runtime = match tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
	{
		Ok(runtime) => runtime,
		Err(error) => return fail(&error.to_string()),
	};
	let server = Arc::new(Server {
		mode,
		host: identity::hostname(),
		limiter: Mutex::new(Limiter::default()),
		pending: Semaphore::new(MAX_PENDING),
		whois: Arc::new(Semaphore::new(MAX_WHOIS)),
		preauth: PRE_AUTH,
		live: Mutex::new(HashMap::new()),
		next: AtomicU64::new(0),
		install,
		restart: Restart::default(),
	});
	// A policy that admits nobody is the install's default: say so before
	// the first login is refused (warnings reach standard error too).
	if let Ok(policy) = server.policy()
		&& policy.is_empty()
	{
		let fix = match policy.origin() {
			Origin::File(path) | Origin::Missing(path) => {
				format!("add an [[allow]] rule to {}", path.display())
			},
			Origin::OwnKeys | Origin::Inline => String::from("add an [[allow]] rule"),
		};
		tracing::warn!(policy = %policy.describe(), "every login will be refused: {fix}");
	}
	#[cfg(windows)]
	let pipe = &mut held;
	let served = runtime.block_on(async move {
		#[cfg(unix)]
		let asked = asked_to_stop();
		#[cfg(windows)]
		let asked = asked_to_stop(pipe);
		let asked = match asked {
			Ok(asked) => asked,
			Err(error) => return Err(fail(&format!("signals: {error}"))),
		};
		let config = match tls::server_config(&host, IDLE) {
			Ok(config) => config,
			Err(error) => return Err(fail(&error.to_string())),
		};
		let endpoint = match bind(config, args.listen) {
			Ok(endpoint) => endpoint,
			Err(error) => return Err(fail(&listen_failure(args.listen, &error))),
		};
		let overlay = match &args.iroh {
			Some(infra) => match overlay::server(host.secret_key(), infra, IDLE).await {
				Ok(overlay) => Some(overlay),
				Err(error) => return Err(fail(&format!("iroh: {error}"))),
			},
			None => None,
		};
		let bound = endpoint.local_addr().ok();
		let local = bound.map_or_default(|a| a.to_string());
		let port = bound.map_or(DEFAULT_PORT, |a| a.port());
		let id = host.secret_key().public();
		let name = |url: &Option<iroh::RelayUrl>| url.as_ref().map(ToString::to_string);
		let iroh = overlay
			.as_ref()
			.zip(args.iroh.as_ref())
			.map(|(overlay, infra)| {
				serde_json::json!({
					"relay": name(&infra.relay),
					"pkarr": name(&infra.pkarr),
					"sockets": overlay.bound_sockets().iter().map(ToString::to_string).collect::<Vec<_>>(),
				})
			});
		println!(
			"{}",
			serde_json::json!({
				"listening": local,
				"fingerprint": host.fingerprint(),
				"endpoint_id": id.to_string(),
				"iroh": iroh,
			})
		);
		let via = match &args.iroh {
			Some(infra) => {
				let or_none =
					|url: &Option<iroh::RelayUrl>| name(url).unwrap_or_else(|| String::from("none"));
				format!("relay {}, pkarr {}", or_none(&infra.relay), or_none(&infra.pkarr))
			},
			None => String::from("iroh off"),
		};
		eprintln!(
			"tern remote serve: listening on {local}, host key {}, endpoint id {id} ({via})",
			host.fingerprint()
		);
		if args
			.iroh
			.as_ref()
			.is_some_and(|infra| infra.relay.is_some())
		{
			eprintln!(
				"tern remote serve: clients connect to UDP {port} here (the LAN, a public address, a \
				 tailnet; SSH and TCP tunnels don't carry it) or, with no inbound UDP, to endpoint id \
				 {id} over the relay"
			);
		} else {
			eprintln!(
				"tern remote serve: clients need UDP {port} reachable here (e.g. over a tailnet); SSH \
				 and TCP tunnels don't carry it"
			);
		}
		tracing::info!(address = %local, "remote server started");
		let direct = tokio::spawn(tracing::Instrument::instrument(
			accept_loop(Arc::clone(&server), endpoint.clone()),
			tracing::debug_span!("remote_accept"),
		));
		if let Some(overlay) = &overlay {
			tokio::spawn(tracing::Instrument::instrument(
				accept_iroh(Arc::clone(&server), overlay.clone()),
				tracing::debug_span!("remote_iroh_accept"),
			));
		}
		tokio::select! {
			() = asked => {},
			() = server.restart.now.notified() => {},
			_ = direct => return Err(ExitCode::FAILURE),
		}
		tracing::info!("remote server stopping");
		eprintln!("tern remote serve: stopping");
		stop(&server, &endpoint, overlay.as_ref()).await;
		let again = server.restart.exe.lock().take();
		Ok(again)
	});
	// The endpoints, the connections and every task go with the runtime
	// (and on Windows the control pipe after them): what starts next finds
	// the port, the sockets and the pipe free.
	runtime.shutdown_timeout(STOP_GRACE);
	#[cfg(windows)]
	drop(held);
	match served {
		Ok(Some(exe)) => start_again(&exe),
		Ok(None) => ExitCode::SUCCESS,
		Err(code) => code,
	}
}

/// The user service `args` ask for (on Windows the only one): the user's
/// own keys and Tern's config directory, unless the arguments say others.
///
/// # Errors
/// What to print: sharing is off, there is no account, policy or state
/// directory.
fn user_mode(args: &Args) -> Result<(Mode, PathBuf), String> {
	super::ensure_sharing_on()?;
	#[cfg(unix)]
	let no_account = "this user has no password database entry";
	#[cfg(windows)]
	let no_account = "this user has no user name or profile (%USERNAME%, %USERPROFILE%)";
	let account = Account::current().ok_or(no_account)?;
	let policy = match &args.access {
		Some(path) => Policy::load(path)?,
		None => Policy::own_keys(&account.name),
	};
	let authorized = args
		.authorized_keys
		.clone()
		.unwrap_or_else(|| account.home.join(".ssh").join("authorized_keys"));
	let dir = state_dir(true, args.state_dir.as_deref())
		.ok_or("no config directory for the host key; pass --state-dir DIR")?;
	Ok((Mode::User { account, policy, authorized, state: dir.clone() }, dir))
}

/// The system service `args` ask for, from its state directory and policy
/// as root alone can change them ([`root_only`]).
///
/// # Errors
/// What to print: not root, or the state directory or policy does not
/// qualify or cannot be read.
#[cfg(unix)]
fn system_mode(args: &Args) -> Result<(Mode, PathBuf), String> {
	if !user::is_root() {
		return Err(String::from(
			"the system service runs as root; pass --user to serve only yourself",
		));
	}
	let dir = state_dir(false, args.state_dir.as_deref())
		.ok_or("no state directory; pass --state-dir DIR")?;
	let access = args
		.access
		.clone()
		.unwrap_or_else(|| dir.join(policy::FILE_NAME));
	// From here on the resolved paths, which nobody but root can swap.
	let (dir, access) = (root_only(&dir)?, root_only(&access)?);
	Policy::load(&access)?;
	Ok((Mode::System { access }, dir))
}

/// Why a Windows service cannot start while `found` holds this user's
/// control pipe.
#[cfg(windows)]
fn running_already(found: control::Found) -> String {
	let which = match found {
		control::Found::Serving(pid) => format!(" (pid {pid})"),
		control::Found::Elevated => String::from(" as administrator"),
		control::Found::Nothing => String::new(),
	};
	format!("Tern's remote service runs already{which}: one serves each user")
}

/// Resolves once the service is asked to stop: `SIGTERM` or `SIGINT`.
///
/// # Errors
/// When the signals cannot be watched.
#[cfg(unix)]
fn asked_to_stop() -> io::Result<impl Future<Output = ()>> {
	use tokio::signal::unix::{SignalKind, signal};
	let (mut term, mut int) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
	Ok(async move {
		tokio::select! {
			_ = term.recv() => {},
			_ = int.recv() => {},
		}
	})
}

/// Resolves once the service is asked to stop: through its control pipe
/// (`held`: what `tern remote install` and `tern remote update` do), or by
/// Ctrl+C, Ctrl+Break, its console closing or the machine shutting down.
///
/// # Errors
/// When the console's events cannot be watched.
#[cfg(windows)]
fn asked_to_stop(held: &mut control::Held) -> io::Result<impl Future<Output = ()> + '_> {
	use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown};
	let (mut interrupt, mut breaking) = (ctrl_c()?, ctrl_break()?);
	let (mut closing, mut shutting_down) = (ctrl_close()?, ctrl_shutdown()?);
	Ok(async move {
		tokio::select! {
			() = held.stop_asked() => {},
			_ = interrupt.recv() => {},
			_ = breaking.recv() => {},
			_ = closing.recv() => {},
			_ = shutting_down.recv() => {},
		}
	})
}

/// Starts `exe`, the build an update over the link installed, in this
/// process's place with the arguments this one started with: the service
/// again, under whatever runs it (systemd, launchd, or nothing), the
/// process id kept. The runtime and with it every socket are gone by then
/// (descriptors close on `exec` all the same).
#[cfg(unix)]
fn start_again(exe: &Path) -> ExitCode {
	use std::os::unix::process::CommandExt as _;
	tracing::info!(path = %exe.display(), "remote server starting again as the updated build");
	eprintln!("tern remote serve: starting again as the updated build");
	let mut command = std::process::Command::new(exe);
	command.args(std::env::args_os().skip(1));
	// SAFETY: `restore` is async-signal-safe. The new build finds (and
	// passes on) the service's open-file limit, not the one this process
	// raised to; should the exec fail, this process exits anyway.
	unsafe { command.pre_exec(stencil_platform::open_files::restore) };
	let error = command.exec();
	tracing::error!(error = %error, "cannot start the updated build");
	eprintln!("tern remote serve: cannot start the updated build: {error}");
	ExitCode::FAILURE
}

/// Starts `exe`, the build an update over the link installed, with the
/// arguments this process started with: the service again, detached
/// (Windows has no `exec`, nor a service manager to start it). This
/// process gave up its port, sockets and control pipe first, and exits
/// once it started. The new one logs to Tern's log as this one does; it
/// writes to no console.
#[cfg(windows)]
fn start_again(exe: &Path) -> ExitCode {
	tracing::info!(path = %exe.display(), "remote server starting again as the updated build");
	eprintln!("tern remote serve: starting again as the updated build");
	let mut command = std::process::Command::new(exe);
	command
		.args(std::env::args_os().skip(1))
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null());
	match stencil_platform::process::spawn_detached(&mut command) {
		Ok(child) => {
			tracing::info!(program = "tern", pid = child.id(), "remote server started again");
			ExitCode::SUCCESS
		},
		Err(error) => {
			tracing::error!(error = %error, "cannot start the updated build");
			eprintln!("tern remote serve: cannot start the updated build: {error}");
			ExitCode::FAILURE
		},
	}
}

/// Closes every connection saying [`RESTARTING`] (clients reconnect at
/// once) and waits up to [`STOP_GRACE`] for the closes to go out.
#[tracing::instrument(level = "debug", skip_all, name = "remote_stop")]
async fn stop(server: &Server, direct: &Endpoint, overlay: Option<&iroh::Endpoint>) {
	let live: Vec<Conn> = server.live.lock().drain().map(|(_, conn)| conn).collect();
	for conn in live {
		conn.close(RESTARTING, b"restarting");
	}
	direct.close(RESTARTING.into(), b"restarting");
	let drained = async {
		let iroh = async {
			if let Some(overlay) = overlay {
				overlay.close().await;
			}
		};
		tokio::join!(direct.wait_idle(), iroh);
	};
	let _ = tokio::time::timeout(STOP_GRACE, drained).await;
}

/// Hands each connection `endpoint` accepts to [`handle`], refusing
/// rate-limited sources.
async fn accept_loop(server: Arc<Server>, endpoint: Endpoint) {
	while let Some(incoming) = endpoint.accept().await {
		let peer = incoming.remote_address();
		if server
			.limiter
			.lock()
			.blocked(peer.ip().into(), Instant::now())
		{
			incoming.refuse();
			continue;
		}
		tokio::spawn(tracing::Instrument::instrument(
			handle(Arc::clone(&server), Arriving::Direct(incoming)),
			tracing::debug_span!("remote_session", peer = %peer),
		));
	}
}

/// Hands each connection the iroh endpoint accepts to [`handle`], refusing
/// everyone while the global failure budget is spent (and relayed peers
/// whose endpoint id is blocked; the others are checked once their
/// handshake says who they are).
async fn accept_iroh(server: Arc<Server>, endpoint: iroh::Endpoint) {
	while let Some(incoming) = endpoint.accept().await {
		let now = Instant::now();
		let blocked = match incoming.remote_addr() {
			iroh::endpoint::IncomingAddr::Relay { endpoint_id, .. } => server
				.limiter
				.lock()
				.blocked(Source::Endpoint(*endpoint_id.as_bytes()), now),
			_ => server.limiter.lock().exhausted(now),
		};
		if blocked {
			incoming.refuse();
			continue;
		}
		tokio::spawn(tracing::Instrument::instrument(
			handle(Arc::clone(&server), Arriving::Iroh(incoming)),
			tracing::debug_span!("remote_session", kind = "iroh"),
		));
	}
}

/// A connection before its handshake, on either endpoint.
enum Arriving {
	/// On the direct endpoint.
	Direct(noq::Incoming),
	/// On the iroh endpoint.
	Iroh(iroh::endpoint::Incoming),
}

impl Arriving {
	/// Turns it away without a handshake.
	fn refuse(self) {
		match self {
			Self::Direct(incoming) => incoming.refuse(),
			Self::Iroh(incoming) => incoming.refuse(),
		}
	}

	/// Who it is from, as far as known before the handshake.
	fn peer(&self) -> Peer {
		match self {
			Self::Direct(incoming) => {
				Peer::Ip { remote: incoming.remote_address(), local: incoming.local_ip() }
			},
			Self::Iroh(incoming) => Peer::Arriving(match incoming.remote_addr() {
				iroh::endpoint::IncomingAddr::Ip(addr) => format!("{addr} via iroh"),
				iroh::endpoint::IncomingAddr::Relay { endpoint_id, .. } => {
					format!("{endpoint_id} via iroh (relay)")
				},
				other => format!("{other:?} via iroh"),
			}),
		}
	}
}

/// Who a connection is from: for the log, the limiter and identity hops.
#[derive(Clone)]
enum Peer {
	/// A direct connection: its address and the local address it reached.
	Ip {
		/// The client's address.
		remote: SocketAddr,
		/// This host's address it reached, when the platform says.
		local:  Option<IpAddr>,
	},
	/// An iroh connection past its handshake (its endpoint id is proven).
	Iroh(iroh::endpoint::Connection),
	/// An iroh connection still in its handshake, as the log names it.
	Arriving(String),
}

impl Peer {
	/// How it reached this host, for the log.
	const fn transport(&self) -> &'static str {
		match self {
			Self::Ip { .. } => "UDP",
			Self::Iroh(_) | Self::Arriving(_) => "iroh",
		}
	}

	/// What its failures count against (`None`: nothing known yet).
	fn source(&self) -> Option<Source> {
		match self {
			Self::Ip { remote, .. } => Some(Source::Ip(remote.ip())),
			Self::Iroh(conn) => Some(Source::Endpoint(*conn.remote_id().as_bytes())),
			Self::Arriving(_) => None,
		}
	}

	/// Where it came from, for its identity hop and login record: the
	/// address, or `iroh:` and the endpoint id's first ten digits (a
	/// client's id is thrown away with its process; the log names it whole).
	fn origin(&self) -> String {
		match self {
			Self::Ip { remote, .. } => remote.ip().to_canonical().to_string(),
			Self::Iroh(conn) => format!("iroh:{}", conn.remote_id().fmt_short()),
			Self::Arriving(what) => what.clone(),
		}
	}
}

impl fmt::Display for Peer {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Ip { remote, .. } => write!(f, "{remote}"),
			Self::Iroh(conn) => {
				let relayed = conn
					.paths()
					.iter()
					.find(|p| p.is_selected())
					.is_none_or(|p| p.is_relay());
				let path = if relayed { "relay" } else { "direct" };
				write!(f, "{} via iroh ({path})", conn.remote_id())
			},
			Self::Arriving(what) => f.write_str(what),
		}
	}
}

impl Server {
	/// Counts a failed attempt from `peer`.
	fn failed(&self, peer: &Peer) {
		let now = Instant::now();
		let mut limiter = self.limiter.lock();
		match peer.source() {
			Some(source) => limiter.fail(source, now),
			None => limiter.fail_anonymous(now),
		}
	}

	/// Keeps `conn` among the live connections until the guard drops.
	fn track(self: &Arc<Self>, conn: &Conn) -> Tracked {
		let key = self.next.fetch_add(1, Ordering::Relaxed);
		self.live.lock().insert(key, conn.clone());
		Tracked { server: Arc::clone(self), key }
	}
}

/// A connection in [`Server::live`] while it lives.
struct Tracked {
	/// Whose.
	server: Arc<Server>,
	/// Its key.
	key:    u64,
}

impl Drop for Tracked {
	fn drop(&mut self) {
		self.server.live.lock().remove(&self.key);
	}
}

/// The endpoint on `listen`, else on [`DEFAULT_PORT`] of every address
/// (IPv6 dual-stack, IPv4 when that fails).
fn bind(config: noq::ServerConfig, listen: Option<SocketAddr>) -> io::Result<Endpoint> {
	if let Some(addr) = listen {
		return Endpoint::server(config, addr);
	}
	Endpoint::server(config.clone(), SocketAddr::from(([0u16; 8], DEFAULT_PORT)))
		.or_else(|_| Endpoint::server(config, SocketAddr::from(([0u8; 4], DEFAULT_PORT))))
}

/// What [`bind`] failing on `listen` (`None`: [`DEFAULT_PORT`] of every
/// address) with `error` says: the UDP port it tried, and for one in use
/// what to do.
fn listen_failure(listen: Option<SocketAddr>, error: &io::Error) -> String {
	let at = listen.map_or_else(|| format!("UDP port {DEFAULT_PORT}"), |addr| format!("UDP {addr}"));
	if error.kind() == io::ErrorKind::AddrInUse {
		format!(
			"listen on {at}: {error}; another program has it (another `tern remote serve`, or the \
			 service `tern remote install` set up): stop it, or listen elsewhere with --listen \
			 ADDR:PORT"
		)
	} else {
		format!("listen on {at}: {error}")
	}
}

/// A log line about `peer`: the operator's on standard error, as the
/// server always printed it, and the same in the log file. Whatever a
/// client supplied is [`sanitize`]d where it goes into `message`; here
/// only control characters are replaced, so a long decision is never cut
/// short.
fn log(peer: &Peer, message: &str) {
	let peer = sanitize(&peer.to_string());
	let message: String = message
		.chars()
		.map(|c| if c.is_control() { '?' } else { c })
		.collect();
	tracing::info!(peer, "{message}");
	eprintln!("tern remote serve: {peer}: {message}");
}

/// Serves one connection from handshake to goodbye.
async fn handle(server: Arc<Server>, arriving: Arriving) {
	let Ok(permit) = server.pending.try_acquire() else {
		arriving.refuse();
		return;
	};
	let mut held = None;
	let first = arriving.peer();
	let admitted = tokio::time::timeout(server.preauth, preauth(&server, arriving, &mut held)).await;
	drop(permit);
	let Admitted { conn, peer, mut send, recv, authed } = match admitted {
		Ok(Ok(admitted)) => admitted,
		Ok(Err(_)) => return,
		Err(_) => {
			let peer = held.as_ref().map_or(first, |(_, peer)| peer.clone());
			server.failed(&peer);
			log(&peer, "dropped: not authenticated in time");
			if let Some((conn, _)) = held {
				conn.close(1, b"too slow");
			}
			return;
		},
	};
	if let Some(source) = peer.source() {
		server.limiter.lock().succeed(source);
	}
	log(&peer, &format!("{} logged in", authed.identity.acting()));
	let _live = server.track(&conn);
	if authed.update {
		let mut recv = recv;
		let outcome = update_service(&server, &peer, authed.identity, &mut send, &mut recv).await;
		match outcome {
			Ok(Some(exe)) => {
				// The client hangs up once it has the news.
				let _ = tokio::time::timeout(
					UPDATE_GOODBYE,
					proto::read_frame(&mut recv, proto::MAX_AUTH_FRAME),
				)
				.await;
				conn.close(0, b"bye");
				server.restart.request(exe);
			},
			Ok(None) => conn.close(0, b"bye"),
			Err(error) => {
				log(&peer, &format!("left the update: {error}"));
				conn.close(0, b"bye");
			},
		}
		return;
	}
	let attached = match &server.mode {
		Mode::User { .. } => own_daemon().await.map(Attached::own),
		#[cfg(unix)]
		Mode::System { .. } => login_session(&server, &authed, &peer).await,
	};
	let attached = match attached {
		Ok(attached) => attached,
		Err(error) => {
			log(
				&peer,
				&format!(
					"denied after authentication: the session for {} could not start: {error}",
					authed.account.name
				),
			);
			// The client authenticated: it hears why, and hears it before
			// the connection closes (closing drops what is unsent).
			let denied = ServerMsg::Denied {
				reason: String::from(proto::NO_SESSION),
				detail: error.to_string(),
			};
			let _ = proto::write_msg(&mut send, &denied).await;
			let _ = send.finish();
			let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
			conn.close(2, b"no session");
			return;
		},
	};
	let accepted =
		ServerMsg::Accepted { identity: authed.identity.clone(), service: Some(server.service()) };
	if proto::write_msg(&mut send, &accepted).await.is_ok() {
		let outcome = proxy(&conn, send, recv, attached.daemon, authed.identity).await;
		log(
			&peer,
			&format!(
				"left ({})",
				outcome
					.err()
					.map_or_else(|| String::from("closed"), |e| e.to_string())
			),
		);
	}
	conn.close(0, b"bye");
	#[cfg(unix)]
	if let Some(mut child) = attached.login {
		// Closing its input ends the login; reap it off the loop.
		drop(child.stdin.take());
		let pid = child.id();
		match tokio::task::spawn_blocking(move || child.wait()).await {
			Ok(Ok(status)) => {
				tracing::debug!(program = "tern", pid, status = %status, "login helper exited");
			},
			Ok(Err(error)) => tracing::warn!(pid, error = %error, "cannot reap login helper"),
			Err(error) => tracing::error!(pid, error = %error, "login helper reaper failed"),
		}
	}
}

/// Serves a connection whose hello asked to update the service: accepts
/// it, saying what the service is (the client may leave there), takes the
/// build it sends ([`ClientMsg::Update`]) and installs it
/// ([`update::over_link`]), sending the download's progress and the
/// outcome. `Some` executable to start in this one's stead once installed.
///
/// # Errors
/// The stream failed, the client sent something else, or sent nothing in
/// time.
async fn update_service(
	server: &Server,
	peer: &Peer,
	identity: Identity,
	send: &mut SendStream,
	recv: &mut RecvStream,
) -> io::Result<Option<PathBuf>> {
	let accepted = ServerMsg::Accepted { identity, service: Some(server.service()) };
	proto::write_msg(send, &accepted).await?;
	let build = match tokio::time::timeout(UPDATE_WAIT, proto::read_client(recv)).await {
		Ok(Ok(ClientMsg::Update(build))) => build,
		Ok(Ok(_)) => {
			return Err(io::Error::new(io::ErrorKind::InvalidData, "sent something but an update"));
		},
		// It only asked what the service is, and hung up.
		Ok(Err(_)) => return Ok(None),
		Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "no update in time")),
	};
	let refuse = |why: &str| ServerMsg::Updated(Err(why.to_owned()));
	let Some(install) = server.install.clone() else {
		let why = match server.mode {
			#[cfg(unix)]
			Mode::System { .. } => {
				"This is the system service: run sudo tern remote update on the host to update it."
			},
			Mode::User { .. } => {
				"This service can't update itself: it isn't a packaged Tern in a folder it may write."
			},
		};
		proto::write_msg(send, &refuse(why)).await?;
		return Ok(None);
	};
	if server.restart.busy.swap(true, Ordering::AcqRel) {
		proto::write_msg(send, &refuse("Another update of this host is under way.")).await?;
		return Ok(None);
	}
	log(
		peer,
		&format!(
			"asked to update to Tern {} ({})",
			sanitize(&build.version),
			sanitize(crate::update::short(&build.commit))
		),
	);
	let (tx, mut progress) = mpsc::unbounded_channel();
	let installing = install.clone();
	let worker = tokio::task::spawn_blocking(move || {
		update::over_link(build, &installing, crate::commit(), &mut |downloaded, size| {
			let _ = tx.send((downloaded, size));
		})
	});
	// The client gone meanwhile, the update goes on all the same.
	let mut listening = true;
	while let Some((downloaded, size)) = progress.recv().await {
		if listening {
			let news = ServerMsg::UpdateProgress { downloaded, size };
			listening = proto::write_msg(send, &news).await.is_ok();
		}
	}
	let outcome = worker
		.await
		.unwrap_or_else(|e| Err(format!("The update stopped: {e}")));
	match &outcome {
		Ok(true) => log(peer, "update installed; starting again as the new build"),
		Ok(false) => log(peer, "update not needed: this is that build"),
		Err(error) => log(peer, &format!("update failed: {error}")),
	}
	let installed = outcome == Ok(true);
	if !installed {
		server.restart.busy.store(false, Ordering::Release);
	}
	// Installed, the service starts again whether or not the news went out.
	if listening {
		let _ = proto::write_msg(send, &ServerMsg::Updated(outcome)).await;
	}
	Ok(installed.then(|| install.exe().to_path_buf()))
}

/// An authenticated connection, its control stream and who it is.
struct Admitted {
	/// The connection.
	conn:   Conn,
	/// Whom it is from.
	peer:   Peer,
	/// The control stream's sending half.
	send:   SendStream,
	/// Its receiving half.
	recv:   RecvStream,
	/// Who authenticated.
	authed: Authed,
}

/// The pre-authentication part of [`handle`], which bounds it as a whole:
/// the handshake, the control stream, [`authenticate`], and on failure the
/// logged decision and the delayed denial (`Err` with the decision, or
/// `None` when the connection closed before there was one). `held` gets
/// the connection as soon as there is one, so the caller can close it
/// when the deadline cuts this short.
#[tracing::instrument(level = "debug", skip_all, name = "remote_preauth")]
async fn preauth(
	server: &Arc<Server>,
	arriving: Arriving,
	held: &mut Option<(Conn, Peer)>,
) -> Result<Admitted, Option<Box<Denial>>> {
	let first = arriving.peer();
	let handshake = match arriving {
		Arriving::Direct(incoming) => incoming
			.await
			.map(|conn| (Conn::Direct(conn), first.clone()))
			.map_err(|e| e.to_string()),
		Arriving::Iroh(incoming) => incoming
			.await
			.map(|conn| (Conn::Iroh(conn.clone()), Peer::Iroh(conn)))
			.map_err(|e| e.to_string()),
	};
	let (conn, peer) = match handshake {
		Ok(connected) => connected,
		Err(error) => {
			log(&first, &format!("handshake failed: {error}"));
			return Err(None);
		},
	};
	tracing::debug!(peer = %sanitize(&peer.to_string()), "remote connection accepted");
	*held = Some((conn.clone(), peer.clone()));
	// An iroh peer's endpoint id is known only now.
	if let (Peer::Iroh(_), Some(source)) = (&peer, peer.source())
		&& server.limiter.lock().blocked(source, Instant::now())
	{
		conn.close(1, b"denied");
		return Err(None);
	}
	let Ok((mut send, mut recv)) = conn.accept_bi().await else {
		conn.close(0, b"no control stream");
		return Err(None);
	};
	let mut attempt = Attempt::default();
	let outcome = tokio::time::timeout(
		HANDSHAKE,
		authenticate(server, &conn, &peer, &mut send, &mut recv, &mut attempt),
	)
	.await
	.unwrap_or_else(|_| Err(Cause::Handshake(String::from("handshake timed out"))));
	match outcome {
		Ok(authed) => Ok(Admitted { conn, peer, send, recv, authed }),
		Err(cause) => {
			server.failed(&peer);
			let denial = Denial { transport: peer.transport(), attempt, cause };
			log(&peer, &denial.to_string());
			// Whatever the cause, the peer hears the same words after the
			// same delay.
			tokio::time::sleep(DENY_DELAY).await;
			let denied =
				ServerMsg::Denied { reason: String::from(proto::DENIED), detail: String::new() };
			let _ = proto::write_msg(&mut send, &denied).await;
			let _ = send.finish();
			let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
			conn.close(1, b"denied");
			Err(Some(Box::new(denial)))
		},
	}
}

/// An authenticated client.
struct Authed {
	/// Its chain, with the hop just verified.
	identity: Identity,
	/// The local user it acts as.
	account:  Account,
	/// Its hello asked to update the service, not for a session.
	update:   bool,
}

/// Runs the handshake on the control stream, noting in `attempt` what it
/// learns; `Err` says why it failed (for the log only). Accounts are
/// looked up and `authorized_keys` read on a blocking thread: the password
/// database may be a network service (LDAP, NIS), and the service's one
/// event loop carries every other connection.
#[tracing::instrument(level = "debug", skip_all, name = "remote_authenticate")]
async fn authenticate(
	server: &Arc<Server>,
	conn: &Conn,
	peer: &Peer,
	send: &mut SendStream,
	recv: &mut RecvStream,
	attempt: &mut Attempt,
) -> Result<Authed, Cause> {
	let io = |e: io::Error| Cause::Handshake(e.to_string());
	let ClientMsg::Hello { version, user, tailscale, keys, prior, update, pair } =
		proto::read_client(recv).await.map_err(io)?
	else {
		return Err(Cause::Handshake(String::from("did not start with hello")));
	};
	attempt.hello = true;
	attempt.user.clone_from(&user);
	if version != proto::VERSION {
		tracing::info!(
			client = version,
			ours = proto::VERSION,
			"a client of another handshake version; serving what both know"
		);
	}
	let policy = server.policy().map_err(Cause::Policy)?;
	attempt.policy = Some(policy.describe());
	if let Some(secret) = pair {
		pair_key(server, secret, keys.first().cloned()).await?;
	}
	let from = peer.origin();
	// Tailscale only when the policy turns it on and the connection came in
	// directly over the Tailscale interface (a tailnet source address alone
	// can be spoofed from anywhere, Cloudflare Mesh included; iroh peers
	// never count).
	let tailnet = match *peer {
		Peer::Ip { remote, local }
			if tailscale
				&& policy.tailscale()
				&& tailscale::is_tailnet(remote.ip())
				&& local.and_then(|local| Interfaces::current().carrying(local))
					== Some(Network::Tailscale) =>
		{
			Some(remote)
		},
		_ => None,
	};
	let lookup = if tailnet.is_some() {
		Arc::clone(&server.whois).try_acquire_owned().ok()
	} else {
		None
	};
	if tailnet.is_some() && lookup.is_none() {
		attempt.tailscale = Some(String::from("whois: too many lookups in progress"));
	}
	if let (Some(permit), Some(remote)) = (lookup, tailnet) {
		let (served, rules, asked) = (Arc::clone(server), policy.clone(), user.clone());
		let whois = tokio::task::spawn_blocking(move || {
			let who = {
				let _permit = permit;
				tailscale::whois(remote)
			};
			who.map(|who| {
				let accounts = served.accounts();
				let target =
					asked.or_else(|| accounts.default_user(&rules, Method::Tailscale, &who.principal));
				let admitted =
					target.map(|u| (accounts.admit(&rules, Method::Tailscale, &who.principal, &u), u));
				(who, admitted)
			})
		})
		.await
		.map_err(|e| Cause::Handshake(e.to_string()))?;
		match whois {
			Ok((who, admitted)) => {
				let principal = sanitize(&who.principal);
				match admitted {
					Some((Ok(account), _)) => {
						let node = who.node.split('.').next().unwrap_or_default();
						let from = if node.is_empty() {
							from
						} else {
							format!("{node} ({from})")
						};
						let hop = Hop::new(
							&who.principal,
							Method::Tailscale,
							&from,
							&server.host,
							&account.name,
						);
						return Ok(Authed { identity: Identity::chain(prior, hop), account, update });
					},
					Some((Err(refusal), target)) => {
						attempt.tailscale =
							Some(format!("{principal} cannot act as {}: {refusal}", sanitize(&target)));
					},
					None => {
						attempt.tailscale =
							Some(format!("{principal}: no user named, and no [[allow]] rule names one"));
					},
				}
			},
			Err(error) => attempt.tailscale = Some(format!("whois: {error}")),
		}
	}
	// SSH keys: the first offered key that may act as the user and that
	// the user's authorized_keys lists gets the challenge; each one looked
	// at until then is noted with what it lacked.
	attempt.ignored = keys.len().saturating_sub(MAX_KEYS);
	let served = Arc::clone(server);
	let (checks, chosen, keys) = tokio::task::spawn_blocking(move || {
		let (checks, chosen) = choose_key(served.accounts(), &policy, user.as_deref(), &keys);
		(checks, chosen, keys)
	})
	.await
	.map_err(|e| Cause::Handshake(e.to_string()))?;
	attempt.keys = checks;
	let Some(Chosen { index, key, account, authorized }) = chosen else {
		return Err(Cause::NoKey);
	};
	let mut nonce = [0; 32];
	getrandom::fill(&mut nonce).map_err(|e| Cause::Handshake(e.to_string()))?;
	let challenge = ServerMsg::Challenge {
		nonce,
		key: u32::try_from(index).unwrap_or(u32::MAX),
		user: account.name.clone(),
	};
	proto::write_msg(send, &challenge).await.map_err(io)?;
	let ClientMsg::Proof { signature } = proto::read_client(recv).await.map_err(io)? else {
		return Err(Cause::Handshake(String::from("answered the challenge with something else")));
	};
	let exporter = tls::exporter(conn).map_err(io)?;
	let message = auth::transcript(&exporter, &nonce, &account.name, &keys[index]);
	auth::verify(&key, &authorized, &signature, &message).map_err(|why| Cause::Proof {
		fingerprint: auth::fingerprint(&key),
		why:         why.to_string(),
	})?;
	let hop = Hop::new(&auth::principal(&key), Method::SshKey, &from, &server.host, &account.name);
	Ok(Authed { identity: Identity::chain(prior, hop), account, update })
}

/// A hello carrying a "Connect from mobile" secret: consumes the offer and
/// authorizes `key` (the first offered) in the served user's
/// `authorized_keys`, on a blocking thread, before the usual challenge
/// (which the key must still pass). Only a user's own service pairs.
async fn pair_key(server: &Arc<Server>, secret: String, key: Option<String>) -> Result<(), Cause> {
	let (authorized, state) = match &server.mode {
		Mode::User { authorized, state, .. } => (authorized.clone(), state.clone()),
		#[cfg(unix)]
		Mode::System { .. } => {
			return Err(Cause::Pair(String::from("pairing is for a user's own service")));
		},
	};
	let now = jiff::Timestamp::now();
	let today = now.strftime("%Y-%m-%d").to_string();
	let admitted = tokio::task::spawn_blocking(move || {
		pair::admit(&state, &secret, key.as_deref(), &authorized, now.as_second(), &today)
	})
	.await
	.map_err(|e| Cause::Handshake(e.to_string()))?;
	match admitted {
		Ok((key, added)) => {
			tracing::info!(
				key = %auth::fingerprint(&key),
				added,
				"a device paired with a Connect from mobile code"
			);
			Ok(())
		},
		Err(error) => Err(Cause::Pair(error.to_string())),
	}
}

/// The offered key that gets the challenge, with what it may log in as.
struct Chosen {
	/// Its place among the offered keys.
	index:      usize,
	/// The key.
	key:        PublicKey,
	/// The account it may act as.
	account:    Account,
	/// Every key the account's `authorized_keys` lists.
	authorized: Vec<PublicKey>,
}

/// The first of the offered `keys` (at most [`MAX_KEYS`]) that may act as
/// `user` under `policy` and that the account's `authorized_keys` lists,
/// with what each key looked at until then lacked. Blocks: it looks up
/// accounts and reads their files.
fn choose_key(
	accounts: Accounts<'_>,
	policy: &Policy,
	user: Option<&str>,
	keys: &[String],
) -> (Vec<KeyCheck>, Option<Chosen>) {
	let mut checker = Checker::new(accounts, policy, user);
	let mut checks = Vec::new();
	for (index, text) in keys.iter().take(MAX_KEYS).enumerate() {
		let Ok(key) = PublicKey::from_openssh(text) else {
			checks.push(KeyCheck::unreadable());
			continue;
		};
		let (check, passed) =
			checker.check(&auth::fingerprint(&key), Some(key.algorithm().to_owned()));
		checks.push(check);
		if let Some((account, authorized)) = passed {
			return (checks, Some(Chosen { index, key, account, authorized }));
		}
	}
	(checks, None)
}

/// What the service learned of one authentication attempt: the operator's
/// account of a refusal. The peer hears one undifferentiated "permission
/// denied" whatever it holds.
#[derive(Debug, Default)]
struct Attempt {
	/// Whether the hello arrived.
	hello:     bool,
	/// Whom the hello asked to act as (`None`: each key's default).
	user:      Option<String>,
	/// The policy in force ([`Policy::describe`]).
	policy:    Option<String>,
	/// Why the peer's Tailscale identity did not count, when it was tried.
	tailscale: Option<String>,
	/// What became of each offered key looked at, in order.
	keys:      Vec<KeyCheck>,
	/// Keys offered past [`MAX_KEYS`], never looked at.
	ignored:   usize,
}

/// Why an attempt failed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Cause {
	/// It broke off before a decision: the stream, a message out of turn,
	/// the clock.
	Handshake(String),
	/// The access policy could not be read.
	Policy(String),
	/// A "Connect from mobile" code that admitted no key (expired, used,
	/// or not an Ed25519 key offered first).
	Pair(String),
	/// No offered key (nor Tailscale identity) may act as the user: the
	/// keys' [`KeyCheck`]s say what each lacked.
	NoKey,
	/// The challenged key, listed and allowed, did not prove itself.
	Proof {
		/// Its `SHA256:` fingerprint.
		fingerprint: String,
		/// What was wrong with the proof.
		why:         String,
	},
}

/// A refused attempt, as the operator's log tells it: one line with the
/// transport, the user asked for, the policy read and every key looked at.
#[derive(Debug)]
struct Denial {
	/// How the peer came (`UDP`, `iroh`).
	transport: &'static str,
	/// What the attempt said and what became of it.
	attempt:   Attempt,
	/// Why it failed.
	cause:     Cause,
}

impl fmt::Display for Denial {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let Attempt { hello, user, policy, tailscale, keys, ignored } = &self.attempt;
		write!(f, "denied over {}: ", self.transport)?;
		match &self.cause {
			Cause::Handshake(why) => f.write_str(why)?,
			Cause::Policy(why) => write!(f, "the access policy cannot be read: {why}")?,
			Cause::Pair(why) => write!(f, "pairing refused: {why}")?,
			Cause::NoKey if keys.is_empty() && *ignored == 0 => f.write_str("no SSH key offered")?,
			Cause::NoKey => f.write_str("no offered key may log in")?,
			Cause::Proof { fingerprint, why } => {
				write!(f, "{fingerprint} is listed and allowed, but its proof failed: {why}")?;
			},
		}
		if *hello {
			match user {
				Some(user) => write!(f, "; as {}", sanitize(user))?,
				None => f.write_str("; as the default user")?,
			}
		}
		if let Some(policy) = policy {
			write!(f, "; policy {policy}")?;
		}
		if let Some(tailscale) = tailscale {
			write!(f, "; tailscale: {tailscale}")?;
		}
		for key in keys {
			write!(f, "; key {key}")?;
		}
		if *ignored > 0 {
			write!(f, "; {ignored} more keys ignored (at most {MAX_KEYS} count)")?;
		}
		Ok(())
	}
}

/// What the service makes of one offered key: whether the user's
/// `authorized_keys` lists it and an `[[allow]]` rule lets it act as them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct KeyCheck {
	/// Its algorithm (`ssh-ed25519`, …), when known.
	pub algorithm:   Option<String>,
	/// Its `SHA256:` fingerprint (empty when unreadable).
	pub fingerprint: String,
	/// The decision.
	pub verdict:     Verdict,
}

impl KeyCheck {
	/// A key that is not an OpenSSH public key.
	const fn unreadable() -> Self {
		Self { algorithm: None, fingerprint: String::new(), verdict: Verdict::Unreadable }
	}
}

impl fmt::Display for KeyCheck {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		if let Some(algorithm) = &self.algorithm {
			write!(f, "{algorithm} ")?;
		}
		write!(f, "{}: {}", self.fingerprint, self.verdict)
	}
}

/// What became of an offered key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
	/// Not an OpenSSH public key.
	Unreadable,
	/// The client named no user, and no rule names one for this key.
	NoUser,
	/// The user cannot be acted as at all.
	Refused {
		/// The user asked for.
		user:    String,
		/// Why not.
		refusal: Refusal,
	},
	/// One check or both failed.
	Failed {
		/// The user asked for.
		user:       String,
		/// What the user's `authorized_keys` says.
		authorized: Authorized,
		/// Whether an `[[allow]]` rule lets the key act as the user.
		rule:       bool,
	},
	/// Both passed: the key may log in as `user` once it proves itself.
	Passed {
		/// The user.
		user: String,
	},
}

impl fmt::Display for Verdict {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Unreadable => f.write_str("not an OpenSSH public key"),
			Self::NoUser => f.write_str("no user named, and no [[allow]] rule names one for this key"),
			Self::Refused { user, refusal } => {
				write!(f, "cannot act as {}: {refusal}", sanitize(user))
			},
			Self::Failed { user, authorized, rule } => {
				let user = sanitize(user);
				match (authorized, rule) {
					(Authorized::Listed, _) => {
						write!(
							f,
							"listed in authorized_keys, but no [[allow]] rule lets it act as {user}"
						)
					},
					(_, true) => {
						write!(f, "{authorized}, though the policy lets it act as {user}")
					},
					(_, false) => write!(f, "{authorized}, and no [[allow]] rule lets it act as {user}"),
				}
			},
			Self::Passed { user } => write!(f, "may act as {}", sanitize(user)),
		}
	}
}

/// What a user's `authorized_keys` says of a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Authorized {
	/// It lists the key.
	Listed,
	/// The file (this one) does not list it, or only with options Tern
	/// cannot honor.
	Unlisted(PathBuf),
	/// The file does not count: missing, unreadable, or writable by
	/// others (why).
	Unreadable(String),
}

impl fmt::Display for Authorized {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Listed => f.write_str("listed in authorized_keys"),
			Self::Unlisted(path) => write!(
				f,
				"not in {} (lines with options Tern cannot honor, like command= or from=, do not \
				 count)",
				path.display()
			),
			Self::Unreadable(why) => write!(f, "authorized_keys does not count ({why})"),
		}
	}
}

/// Why an identity may not act as a user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
	/// No account has the name (system mode).
	#[cfg(unix)]
	NoAccount,
	/// The name is another spelling of this account's (rules see the
	/// canonical name, so it admits nobody; system mode).
	#[cfg(unix)]
	Alias(String),
	/// User mode serves only this account.
	NotServed(String),
	/// No `[[allow]]` rule lets the identity act as the user.
	NoRule,
}

impl fmt::Display for Refusal {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			#[cfg(unix)]
			Self::NoAccount => f.write_str("no such user"),
			#[cfg(unix)]
			Self::Alias(name) => {
				write!(f, "the name stands for the account {name}; use that spelling")
			},
			Self::NotServed(name) => write!(f, "this service serves only {name}"),
			Self::NoRule => f.write_str("no [[allow]] rule allows it"),
		}
	}
}

/// What system mode makes of each of `keys` (OpenSSH public keys or
/// `SHA256:` fingerprints) wanting to act as `user` (`None`: each key's
/// default) under `policy`: the decision a login would get, without
/// logging in (`tern remote doctor` on the host).
#[cfg(unix)]
pub(super) fn check_keys(policy: &Policy, user: Option<&str>, keys: &[String]) -> Vec<KeyCheck> {
	let mut checker = Checker::new(Accounts::System, policy, user);
	keys
		.iter()
		.map(|text| {
			if text.starts_with("SHA256:") {
				return checker.check(text, None).0;
			}
			match PublicKey::from_openssh(text) {
				Ok(key) => {
					checker
						.check(&auth::fingerprint(&key), Some(key.algorithm().to_owned()))
						.0
				},
				Err(_) => KeyCheck::unreadable(),
			}
		})
		.collect()
}

/// Checks offered keys against the policy and their user's
/// `authorized_keys`, looking each user up and reading their file once.
struct Checker<'a> {
	/// Where accounts and their keys come from.
	accounts: Accounts<'a>,
	/// The policy in force.
	policy:   &'a Policy,
	/// The user the client asked for (`None`: each key's default).
	user:     Option<&'a str>,
	/// The users looked up so far.
	targets:  Vec<Target>,
}

/// A user keys were checked against.
struct Target {
	/// The name asked for.
	user:  String,
	/// What it stands for, or why it cannot be acted as.
	found: Result<Found, Refusal>,
}

/// An account and its `authorized_keys`.
struct Found {
	/// The account.
	account: Account,
	/// Where its `authorized_keys` is.
	path:    PathBuf,
	/// The keys it lists with their fingerprints, or why it does not count.
	keys:    Result<Vec<(String, PublicKey)>, String>,
}

impl<'a> Checker<'a> {
	/// A checker for keys wanting to act as `user` under `policy`.
	const fn new(accounts: Accounts<'a>, policy: &'a Policy, user: Option<&'a str>) -> Self {
		Self { accounts, policy, user, targets: Vec::new() }
	}

	/// What the key with `fingerprint` (and `algorithm`, when known; else
	/// the `authorized_keys` line listing it says) may do; when it may log
	/// in, the account and every key its `authorized_keys` lists.
	fn check(
		&mut self,
		fingerprint: &str,
		algorithm: Option<String>,
	) -> (KeyCheck, Option<(Account, Vec<PublicKey>)>) {
		let policy = self.policy;
		let named = self.user.map(str::to_owned).or_else(|| {
			self
				.accounts
				.default_user(policy, Method::SshKey, fingerprint)
		});
		let checked =
			|algorithm, verdict| KeyCheck { algorithm, fingerprint: fingerprint.to_owned(), verdict };
		let Some(user) = named else {
			return (checked(algorithm, Verdict::NoUser), None);
		};
		let found = match &self.target(&user).found {
			Ok(found) => found,
			Err(refusal) => {
				return (checked(algorithm, Verdict::Refused { user, refusal: refusal.clone() }), None);
			},
		};
		let rule = admit_resolved(policy, Method::SshKey, fingerprint, &found.account).is_ok();
		let (authorized, listed) = match &found.keys {
			Err(why) => (Authorized::Unreadable(why.clone()), None),
			Ok(keys) => match keys.iter().find(|(f, _)| f == fingerprint) {
				Some((_, key)) => (Authorized::Listed, Some(key.algorithm().to_owned())),
				None => (Authorized::Unlisted(found.path.clone()), None),
			},
		};
		let algorithm = algorithm.or(listed);
		if rule && authorized == Authorized::Listed {
			let keys = found
				.keys
				.as_ref()
				.map_or_default(|keys| keys.iter().map(|(_, k)| k.clone()).collect());
			let passed = (found.account.clone(), keys);
			return (checked(algorithm, Verdict::Passed { user }), Some(passed));
		}
		(checked(algorithm, Verdict::Failed { user, authorized, rule }), None)
	}

	/// `user`, looked up (and their `authorized_keys` read) the first time.
	fn target(&mut self, user: &str) -> &Target {
		if let Some(index) = self.targets.iter().position(|t| t.user == user) {
			return &self.targets[index];
		}
		let accounts = self.accounts;
		let found = accounts.resolve(user).map(|account| Found {
			path: accounts.authorized_path(&account),
			keys: accounts.authorized_keys(&account).map(|keys| {
				keys
					.into_iter()
					.map(|k| (auth::fingerprint(&k), k))
					.collect()
			}),
			account,
		});
		self.targets.push(Target { user: user.to_owned(), found });
		&self.targets[self.targets.len() - 1]
	}
}

impl Server {
	/// The policy in force for this connection.
	#[cfg_attr(
		windows,
		expect(clippy::unnecessary_wraps, reason = "only system mode reads a file, which may fail")
	)]
	fn policy(&self) -> Result<Policy, String> {
		match &self.mode {
			Mode::User { policy, .. } => Ok(policy.clone()),
			#[cfg(unix)]
			Mode::System { access } => Policy::load(access),
		}
	}

	/// Where the accounts a login may act as, and their keys, come from.
	fn accounts(&self) -> Accounts<'_> {
		match &self.mode {
			Mode::User { account, authorized, .. } => Accounts::Served { account, authorized },
			#[cfg(unix)]
			Mode::System { .. } => Accounts::System,
		}
	}
}

/// Whose accounts and `authorized_keys` a login is checked against.
#[derive(Clone, Copy)]
enum Accounts<'a> {
	/// User mode: only the served account, and the file it names.
	Served {
		/// The account.
		account:    &'a Account,
		/// Its `authorized_keys`.
		authorized: &'a Path,
	},
	/// System mode: the password database, and each user's own
	/// `authorized_keys` (ignored, like sshd's `StrictModes`, when others
	/// could have written it; the very file checked is read).
	#[cfg(unix)]
	System,
}

impl Accounts<'_> {
	/// Who `principal` acts as when it names nobody: the served user in
	/// user mode, else the policy's default.
	#[cfg_attr(
		windows,
		expect(
			unused_variables,
			clippy::unnecessary_wraps,
			reason = "only system mode reads the policy here, and may find nobody"
		)
	)]
	fn default_user(self, policy: &Policy, method: Method, principal: &str) -> Option<String> {
		match self {
			Self::Served { account, .. } => Some(account.name.clone()),
			#[cfg(unix)]
			Self::System => policy.default_user(method, principal).map(str::to_owned),
		}
	}

	/// The account the name `user` stands for (user mode: only the served
	/// one, by its name as spelled; on Windows, whose logon names are
	/// case-insensitive, in any case).
	fn resolve(self, user: &str) -> Result<Account, Refusal> {
		match self {
			Self::Served { account, .. } if names(&account.name, user) => Ok(account.clone()),
			Self::Served { account, .. } => Err(Refusal::NotServed(account.name.clone())),
			#[cfg(unix)]
			Self::System => resolved(user, Account::lookup(user)),
		}
	}

	/// The account `principal`, verified by `method`, may act as if the
	/// policy lets it act as `user`.
	fn admit(
		self,
		policy: &Policy,
		method: Method,
		principal: &str,
		user: &str,
	) -> Result<Account, Refusal> {
		let account = self.resolve(user)?;
		admit_resolved(policy, method, principal, &account)?;
		Ok(account)
	}

	/// Where `account`'s `authorized_keys` is.
	#[cfg_attr(windows, expect(unused_variables, reason = "only system mode looks in the home"))]
	fn authorized_path(self, account: &Account) -> PathBuf {
		match self {
			Self::Served { authorized, .. } => authorized.to_owned(),
			#[cfg(unix)]
			Self::System => account.home.join(".ssh/authorized_keys"),
		}
	}

	/// The keys that may log in as `account`, or why its `authorized_keys`
	/// does not count.
	#[cfg_attr(
		windows,
		expect(
			unused_variables,
			clippy::unnecessary_wraps,
			reason = "only system mode looks in the home, and may refuse what it finds"
		)
	)]
	fn authorized_keys(self, account: &Account) -> Result<Vec<PublicKey>, String> {
		match self {
			Self::Served { authorized, .. } => Ok(auth::authorized_keys(authorized)),
			#[cfg(unix)]
			Self::System => owned_authorized_keys(&account.home, account.uid)
				.map(|text| auth::parse_authorized_keys(&text)),
		}
	}
}

/// Whether the name `user` names the account `name`: as spelled on Unix;
/// in any case on Windows, whose logon names are case-insensitive.
fn names(name: &str, user: &str) -> bool {
	if cfg!(windows) {
		name
			.chars()
			.flat_map(char::to_lowercase)
			.eq(user.chars().flat_map(char::to_lowercase))
	} else {
		name == user
	}
}

/// The account `user` stands for, given what the password database
/// answered for it: none, or one under another spelling, admits nobody.
#[cfg(unix)]
fn resolved(user: &str, account: Option<Account>) -> Result<Account, Refusal> {
	match account {
		None => Err(Refusal::NoAccount),
		Some(account) if account.name != user => Err(Refusal::Alias(account.name)),
		Some(account) => Ok(account),
	}
}

/// Whether the policy lets `principal` act as `account` (the resolved
/// account: its canonical name and uid, so a uid-0 alias is root to `*`).
fn admit_resolved(
	policy: &Policy,
	method: Method,
	principal: &str,
	account: &Account,
) -> Result<(), Refusal> {
	#[cfg(unix)]
	let privilege = Privilege::of(account.uid);
	// A Windows service serves its own account, never root.
	#[cfg(windows)]
	let privilege = Privilege::User;
	if policy.allows(method, principal, &account.name, privilege) {
		Ok(())
	} else {
		Err(Refusal::NoRule)
	}
}

/// Opens `name` (relative to `dir` when given) with `flags` and checks the
/// opened file: owned by `uid` or root, writable by nobody else (a group
/// of `uid`'s alone counts as nobody, as for Debian's sshd: see
/// [`strict`]).
#[cfg(unix)]
fn open_owned(
	dir: Option<&File>,
	name: &CStr,
	flags: libc::c_int,
	uid: libc::uid_t,
) -> io::Result<File> {
	use std::os::fd::AsRawFd as _;
	let flags = flags | libc::O_CLOEXEC;
	// SAFETY: a valid C string and, when given, a live directory fd.
	let fd = unsafe {
		match dir {
			Some(dir) => libc::openat(dir.as_raw_fd(), name.as_ptr(), flags),
			None => libc::open(name.as_ptr(), flags),
		}
	};
	if fd < 0 {
		return Err(io::Error::last_os_error());
	}
	// SAFETY: a fresh descriptor this function owns.
	let file = unsafe { File::from_raw_fd(fd) };
	match strict::foreign_writers(&file.metadata()?, uid) {
		Some(why) => Err(io::Error::new(io::ErrorKind::PermissionDenied, why)),
		None => Ok(file),
	}
}

/// The text of `home/.ssh/authorized_keys` if only `uid` (or root) could
/// have written it, `.ssh` or `home`: each is checked as opened, and each
/// next one opened relative to the checked directory (no symlinks below
/// `home`), so nothing can be swapped in between the check and the read.
///
/// # Errors
/// Which of the three is missing or does not count, and why (for the log).
#[cfg(unix)]
fn owned_authorized_keys(home: &Path, uid: libc::uid_t) -> Result<String, String> {
	let (ssh_path, file_path) = (home.join(".ssh"), home.join(".ssh/authorized_keys"));
	let at = |path: &Path, error: &dyn fmt::Display| format!("{}: {error}", path.display());
	let name = std::ffi::CString::new(home.as_os_str().as_bytes()).map_err(|e| at(home, &e))?;
	let dir =
		open_owned(None, &name, libc::O_RDONLY | libc::O_DIRECTORY, uid).map_err(|e| at(home, &e))?;
	let ssh =
		open_owned(Some(&dir), c".ssh", libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW, uid)
			.map_err(|e| at(&ssh_path, &e))?;
	let file = open_owned(
		Some(&ssh),
		c"authorized_keys",
		libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
		uid,
	)
	.map_err(|e| at(&file_path, &e))?;
	if !file.metadata().map_err(|e| at(&file_path, &e))?.is_file() {
		return Err(at(&file_path, &"not a regular file"));
	}
	let mut text = String::new();
	file
		.take(MAX_AUTHORIZED_KEYS)
		.read_to_string(&mut text)
		.map_err(|e| at(&file_path, &e))?;
	Ok(text)
}

/// The session daemon an authenticated client is relayed to.
struct Attached {
	/// The connection to it.
	daemon: AsyncClientStream,
	/// The login helper that started it (system mode), which stays until
	/// the connection ends.
	#[cfg(unix)]
	login:  Option<Child>,
}

impl Attached {
	/// This user's own daemon, `daemon` (user mode).
	const fn own(daemon: AsyncClientStream) -> Self {
		Self {
			daemon,
			#[cfg(unix)]
			login: None,
		}
	}
}

/// This user's session daemon (user mode): found, or started.
#[tracing::instrument(level = "debug", skip_all, name = "remote_attach")]
async fn own_daemon() -> io::Result<AsyncClientStream> {
	let socket = crate::daemon::socket_path()
		.ok_or_else(|| io::Error::other("no directory for the daemon's socket"))?;
	match connect_daemon(&socket).await {
		Ok(daemon) => return Ok(daemon),
		// Another user's (or an elevated) daemon holds the pipe: one
		// started here could not take it.
		Err(error) if cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied => {
			return Err(error);
		},
		Err(_) => {},
	}
	// What the daemon would refuse to start in, said here rather than as
	// its socket missing.
	#[cfg(unix)]
	if let Some(dir) = socket.parent().filter(|d| !d.as_os_str().is_empty()) {
		crate::daemon::transport::prepare_dir(dir)?;
	}
	crate::daemon::client::start_daemon(&std::env::current_exe()?, &socket)?;
	let deadline = Instant::now() + STARTUP;
	loop {
		match connect_daemon(&socket).await {
			Ok(daemon) => return Ok(daemon),
			Err(error) if Instant::now() >= deadline => {
				let log = stencil_trace::log_dir()
					.map_or_else(String::new, |dir| format!(" in {}", dir.display()));
				return Err(io::Error::new(
					error.kind(),
					format!(
						"the session daemon did not start ({}: {error}); its log{log} says why",
						socket.display()
					),
				));
			},
			Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
		}
	}
}

/// Connects to this user's session daemon on `socket`.
///
/// # Errors
/// When nothing listens there; on Windows also when the pipe's server is
/// not this user's process.
async fn connect_daemon(socket: &Path) -> io::Result<AsyncClientStream> {
	#[cfg(unix)]
	{
		UnixStream::connect(socket).await
	}
	// The pipe's owner is checked as it opens, which may wait for a busy
	// pipe: off the event loop.
	#[cfg(windows)]
	{
		use crate::daemon::transport;
		let socket = socket.to_path_buf();
		tokio::task::spawn_blocking(move || {
			transport::connect(&socket).and_then(transport::into_async)
		})
		.await
		.map_err(io::Error::other)?
	}
}

/// The session daemon of the account `authed` acts as, through a real
/// login (system mode; the helper stays until the connection ends).
#[cfg(unix)]
#[tracing::instrument(level = "debug", skip_all, name = "remote_attach")]
async fn login_session(server: &Server, authed: &Authed, peer: &Peer) -> io::Result<Attached> {
	let (user, uid) = (authed.account.name.clone(), authed.account.uid);
	let identity = authed.identity.to_env();
	let from = peer.origin();
	let pam = server.policy().map_err(io::Error::other)?.pam();
	tokio::task::spawn_blocking(move || {
		let (socket, child) = login_helper(&user, &from, &identity, pam)?;
		let stream = login::connect_owned(&socket, uid)?;
		stream.set_nonblocking(true)?;
		Ok((stream, child))
	})
	.await
	.map_err(io::Error::other)?
	.and_then(|(stream, child)| {
		Ok(Attached { daemon: UnixStream::from_std(stream)?, login: Some(child) })
	})
}

/// Starts `tern remote login` for `user` and waits for its `ready SOCKET`.
#[cfg(unix)]
#[tracing::instrument(level = "debug", skip_all, name = "remote_login_helper")]
fn login_helper(user: &str, from: &str, identity: &str, pam: Pam) -> io::Result<(PathBuf, Child)> {
	use std::{io::BufRead as _, os::unix::process::CommandExt as _};
	let pam = match pam {
		Pam::Required => "required",
		Pam::Optional => "optional",
	};
	let mut command = std::process::Command::new(std::env::current_exe()?);
	command
		.args([
			"remote",
			"login",
			"--user",
			user,
			"--from",
			from,
			"--identity",
			identity,
			"--pam",
			pam,
		])
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::inherit());
	// SAFETY: `restore` is async-signal-safe. The helper finds (and gives
	// the user's daemon) the service's open-file limit, not the one this
	// process raised to.
	unsafe { command.pre_exec(stencil_platform::open_files::restore) };
	let mut child = command.spawn()?;
	tracing::debug!(program = "tern", pid = child.id(), "login helper spawned");
	let mut line = String::new();
	if let Some(stdout) = child.stdout.take() {
		std::io::BufReader::new(stdout).read_line(&mut line)?;
	}
	match line.trim_end().split_once(' ') {
		Some(("ready", socket)) => Ok((PathBuf::from(socket), child)),
		other => {
			drop(child.stdin.take());
			let _ = child.wait();
			let why = other.map_or("the login helper said nothing", |(_, why)| why);
			Err(io::Error::other(format!("login: {why}")))
		},
	}
}

/// The reply streams of one connection besides control.
#[derive(Default)]
struct Lanes {
	/// Each stream's writer, by what it carries.
	open:    HashMap<Route, mpsc::UnboundedSender<Bytes>>,
	/// Screen sharing sessions the client closed: what they still report is
	/// dropped rather than opening their stream again (a client never reuses
	/// a session id).
	closed:  HashSet<u64>,
	/// Whether the client takes pane screens after the welcome
	/// ([`wire::LATE_SNAPSHOTS`]), as its hello said: only then does
	/// scrollback get a stream of its own; an older client's may follow a
	/// screen sent twice, so it stays behind the second on the pane's stream.
	history: bool,
}

impl Lanes {
	/// Notes the protocol level `version` of the client's hello.
	const fn greeted(&mut self, version: u32) {
		self.history = version >= wire::LATE_SNAPSHOTS;
	}

	/// The stream `route` takes to this client: an older client's
	/// scrollback rides its pane's stream, behind the pane's screens.
	const fn lane(&self, route: Route) -> Route {
		match route {
			Route::History(pane) if !self.history => Route::Pane(pane),
			route => route,
		}
	}
}

/// Relays between the client and its daemon until either leaves: requests
/// up the control stream (the hello stamped with the verified identity),
/// replies down — each pane's, each pane's scrollback and each screen
/// sharing session's on its own stream, the rest on control.
async fn proxy(
	conn: &Conn,
	send: SendStream,
	recv: RecvStream,
	daemon: AsyncClientStream,
	identity: Identity,
) -> io::Result<()> {
	#[cfg(unix)]
	let (from_daemon, to_daemon) = daemon.into_split();
	#[cfg(windows)]
	let (from_daemon, to_daemon) = tokio::io::split(daemon);
	let lanes = Mutex::new(Lanes::default());
	tokio::select! {
		result = upstream(recv, to_daemon, identity, &lanes) => result,
		result = downstream(conn, send, from_daemon, &lanes) => result,
	}
}

/// Client requests to the daemon; a screen sharing session's close also
/// finishes its stream (once what is queued on it went out).
#[tracing::instrument(level = "trace", skip_all, name = "remote_upstream")]
async fn upstream(
	mut recv: RecvStream,
	mut to_daemon: impl AsyncWrite + Unpin,
	identity: Identity,
	lanes: &Mutex<Lanes>,
) -> io::Result<()> {
	let mut greeted = false;
	loop {
		let payload = Bytes::from(proto::read_frame(&mut recv, wire::MAX_FRAME).await?);
		// A newer protocol's request decodes to nothing here and passes
		// as it is: the daemon decides what it is.
		let request = Request::decode(payload.clone()).ok();
		let payload = stamp(payload, request.as_ref(), &identity, &mut greeted)?;
		// Before the hello reaches the daemon, so before any reply to it.
		if let Some(Request::Hello { version, .. }) = &request {
			lanes.lock().greeted(*version);
		}
		if let Some(id) = request.as_ref().and_then(Request::closes_screen) {
			let mut lanes = lanes.lock();
			lanes.closed.insert(id);
			// The writer finishes the stream when its sender drops.
			lanes.open.remove(&Route::Screen(id));
		}
		proto::write_frame(&mut to_daemon, &payload).await?;
	}
}

/// A client request `payload` (decoded as `request`, `None` when this
/// build cannot read it) as the daemon hears it: the first must be a
/// hello, and every hello carries the identity verified here (the client
/// cannot claim one, nor skip the hello and act as the daemon's local
/// user).
///
/// # Errors
/// When a request comes before the hello.
fn stamp(
	payload: Bytes,
	request: Option<&Request>,
	identity: &Identity,
	greeted: &mut bool,
) -> io::Result<Bytes> {
	match request {
		Some(Request::Hello { version, kind, window, fresh, .. }) => {
			*greeted = true;
			let hello = Request::Hello {
				version:  *version,
				identity: Some(identity.clone()),
				kind:     *kind,
				window:   window.clone(),
				fresh:    *fresh,
			};
			Ok(Bytes::from(hello.encode()))
		},
		_ if !*greeted => {
			Err(io::Error::new(io::ErrorKind::InvalidData, "a request before the hello"))
		},
		_ => Ok(payload),
	}
}

/// Daemon replies to the client's streams.
#[tracing::instrument(level = "trace", skip_all, name = "remote_downstream")]
async fn downstream(
	conn: &Conn,
	send: SendStream,
	mut from_daemon: impl AsyncRead + Unpin,
	lanes: &Mutex<Lanes>,
) -> io::Result<()> {
	let control = writer(async move { Ok(send) });
	loop {
		let payload = Bytes::from(proto::read_frame(&mut from_daemon, wire::MAX_FRAME).await?);
		// A reply this build cannot read goes down control: the client
		// decides what it is.
		let Some(route) = Reply::decode(payload.clone()).ok().and_then(|r| r.route()) else {
			control
				.send(payload)
				.map_err(|_| io::Error::other("the control stream closed"))?;
			continue;
		};
		let mut lanes = lanes.lock();
		let route = lanes.lane(route);
		if let Route::Screen(id) = route
			&& lanes.closed.contains(&id)
		{
			continue;
		}
		let stream = lanes.open.entry(route).or_insert_with(|| {
			let (Route::Pane(id) | Route::History(id) | Route::Screen(id)) = route;
			let conn = conn.clone();
			writer(async move {
				let mut stream = conn.open_uni().await.map_err(io::Error::other)?;
				if matches!(route, Route::History(_)) {
					stream
						.set_priority(HISTORY_PRIORITY)
						.map_err(io::Error::other)?;
				}
				stream
					.write_all(&id.to_le_bytes())
					.await
					.map_err(io::Error::other)?;
				Ok(stream)
			})
		});
		// A stream the client stopped only loses that pane or screen.
		let _ = stream.send(payload);
	}
}

/// A task writing frames to the stream `open` yields, fed by the returned
/// channel (so one slow stream never holds up the others).
fn writer(
	open: impl Future<Output = io::Result<SendStream>> + Send + 'static,
) -> mpsc::UnboundedSender<Bytes> {
	let (tx, mut rx) = mpsc::unbounded_channel::<Bytes>();
	tokio::spawn(tracing::Instrument::instrument(
		async move {
			let mut stream = match open.await {
				Ok(stream) => stream,
				Err(error) => {
					tracing::debug!(kind = ?error.kind(), "cannot open remote reply stream");
					return;
				},
			};
			while let Some(frame) = rx.recv().await {
				if let Err(error) = proto::write_frame(&mut stream, &frame).await {
					tracing::debug!(kind = ?error.kind(), "remote reply writer ended");
					return;
				}
			}
			let _ = stream.finish();
		},
		tracing::trace_span!("remote_writer"),
	));
	tx
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn arguments_parse_and_authorized_keys_are_user_mode_only() {
		let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let parsed = parse(&args(&["--user", "--listen", "127.0.0.1:0", "--authorized-keys", "/k"]))
			.expect("parses");
		assert!(parsed.user);
		assert_eq!(parsed.listen, Some(SocketAddr::from(([127, 0, 0, 1], 0))));
		assert_eq!(parsed.authorized_keys.as_deref(), Some(Path::new("/k")));
		// A Windows host has no system service: `--user` may be left out.
		let bare = parse(&args(&["--authorized-keys", "/k"]));
		assert_eq!(bare.is_ok(), cfg!(windows));
		assert!(parse(&args(&["--listen", "nowhere"])).is_err());
		assert!(parse(&args(&["--bogus"])).is_err());
		// iroh is on with Stencil's infrastructure unless told otherwise.
		let infra = parsed.iroh.expect("iroh on");
		assert_eq!(infra.relay.map(|u| u.to_string()).as_deref(), Some("https://iroh.stencil.so/"));
		// Stencil's relay (behind an HTTP proxy) is not probed for the public
		// address; a relay of one's own is.
		assert!(!infra.qad);
		let own = parse(&args(&["--relay", "https://relay.example/"])).expect("parses");
		assert!(own.iroh.expect("iroh on").qad);
		let direct = parse(&args(&["--relay", "none", "--pkarr", "none"])).expect("parses");
		let infra = direct.iroh.expect("iroh on");
		assert!(infra.relay.is_none() && infra.pkarr.is_none());
		assert!(parse(&args(&["--no-iroh"])).expect("parses").iroh.is_none());
		assert!(parse(&args(&["--relay", "not a url"])).is_err());
	}

	#[test]
	fn the_served_account_is_named_as_spelled_on_unix_and_in_any_case_on_windows() {
		assert!(names("can", "can"));
		assert_eq!(names("Can", "can"), cfg!(windows));
		assert_eq!(names("ÇAN", "çan"), cfg!(windows));
		assert!(!names("can", "cane"));
		assert!(!names("can", ""));
	}

	#[test]
	#[cfg(unix)]
	fn authorized_keys_writable_by_others_do_not_count() {
		use std::os::unix::fs::PermissionsExt as _;
		let chmod = |p: &Path, mode: u32| {
			std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).expect("chmod");
		};
		let dir = tempfile::tempdir().expect("tmp");
		let home = dir.path().join("home");
		let ssh = home.join(".ssh");
		std::fs::create_dir_all(&ssh).expect("mkdir");
		chmod(&home, 0o755);
		chmod(&ssh, 0o700);
		let file = ssh.join("authorized_keys");
		std::fs::write(&file, "keys\n").expect("write");
		chmod(&file, 0o600);
		let me = user::uid();
		assert_eq!(owned_authorized_keys(&home, me).as_deref(), Ok("keys\n"));
		assert!(owned_authorized_keys(&home, me + 1).is_err(), "someone else's file");
		chmod(&file, 0o606);
		assert!(owned_authorized_keys(&home, me).is_err(), "a world-writable file");
		chmod(&file, 0o600);
		chmod(&ssh, 0o707);
		assert!(owned_authorized_keys(&home, me).is_err(), "a world-writable .ssh");
		chmod(&ssh, 0o700);
		chmod(&home, 0o757);
		assert!(owned_authorized_keys(&home, me).is_err(), "a world-writable home");
		chmod(&home, 0o755);
		// Group write access counts only for a group of the user's alone
		// (strict.rs tests the rule; which group a temporary folder gets
		// depends on the system).
		// A symlinked .ssh or authorized_keys is never followed, whoever
		// owns the target.
		let elsewhere = dir.path().join("elsewhere");
		std::fs::create_dir(&elsewhere).expect("mkdir");
		chmod(&elsewhere, 0o700);
		std::fs::write(elsewhere.join("authorized_keys"), "planted\n").expect("write");
		chmod(&elsewhere.join("authorized_keys"), 0o600);
		std::fs::remove_file(&file).expect("rm");
		std::os::unix::fs::symlink(elsewhere.join("authorized_keys"), &file).expect("symlink");
		assert!(owned_authorized_keys(&home, me).is_err(), "a symlinked file");
		std::fs::remove_file(&file).expect("rm");
		std::fs::remove_dir(&ssh).expect("rmdir");
		std::os::unix::fs::symlink(&elsewhere, &ssh).expect("symlink");
		assert!(owned_authorized_keys(&home, me).is_err(), "a symlinked .ssh");
	}

	#[test]
	#[cfg(unix)]
	fn the_system_state_must_be_roots_alone_and_a_given_directory_wins() {
		// /etc/tern, made by root below root's /etc, qualifies.
		root_only(&Path::new(SYSTEM_STATE_DIR).join("not-yet/made")).expect("root's /etc");
		if !user::is_root() {
			let mine = tempfile::tempdir().expect("tmp");
			let why = root_only(&mine.path().join("state")).expect_err("a user's directory");
			assert!(why.contains("owned by uid"), "{why}");
		}
		let dir = Path::new("/home/me/tern");
		assert_eq!(state_dir(false, Some(dir)).as_deref(), Some(dir));
		assert_eq!(state_dir(true, Some(dir)).as_deref(), Some(dir));
		let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let parsed = parse(&args(&["--state-dir", "/home/me/tern"])).expect("parses");
		assert_eq!(parsed.state_dir.as_deref(), Some(dir));
	}

	#[test]
	#[cfg(unix)]
	fn the_system_state_is_used_by_the_way_checked_never_through_a_users_link() {
		// Root's own links (macOS's /etc → private/etc) are followed, and the
		// service goes on with the path they lead to.
		let etc = Path::new("/etc");
		assert_eq!(root_only(etc), etc.canonicalize().map_err(|e| e.to_string()));
		if user::is_root() {
			return;
		}
		// A link of this user's into root's tree: it could be pointed
		// elsewhere once the service checked where it led.
		let mine = tempfile::tempdir().expect("tmp");
		let link = mine.path().join("state");
		std::os::unix::fs::symlink(etc, &link).expect("symlink");
		let why = root_only(&link).expect_err("a user's link");
		assert!(why.contains("owned by uid"), "{why}");
		assert!(root_only(&link.join("tern/access.toml")).is_err(), "nor anything below it");
		// Nor a way through a user's directory and back out of it.
		assert!(root_only(&mine.path().join("../etc")).is_err(), "through a user's directory");
	}

	#[test]
	#[cfg(unix)]
	fn host_key_shows_the_installed_services_key_or_says_who_can() {
		use install::Installed;
		fn system(state_dir: Option<&'static str>) -> impl Fn(bool) -> Option<Installed> {
			move |user| {
				(!user).then(|| Installed { user: false, state_dir: state_dir.map(PathBuf::from) })
			}
		}
		// Root without a service of its own: the system service, where it was
		// installed (or the default).
		let moved = Some(PathBuf::from("/home/.tern"));
		assert_eq!(key_service(true, system(Some("/home/.tern"))), Ok((false, moved)));
		assert_eq!(key_service(true, |_| None), Ok((false, None)));
		// Anyone else is not shown a key of their own in its place.
		assert!(key_service(false, system(None)).is_err_and(|why| why.contains("sudo")));
		// Their own user service (root's included, the system's installed or
		// not), or a system unit running a --user service (a cloud machine's),
		// or nothing installed: theirs.
		let mine = |user: bool| {
			user.then(|| Installed { user: true, state_dir: Some(PathBuf::from("/srv/me")) })
		};
		let both =
			|user: bool| Some(Installed { user, state_dir: user.then(|| PathBuf::from("/srv/me")) });
		assert_eq!(key_service(false, mine), Ok((true, Some(PathBuf::from("/srv/me")))));
		assert_eq!(key_service(true, mine), Ok((true, Some(PathBuf::from("/srv/me")))));
		assert_eq!(key_service(true, both), Ok((true, Some(PathBuf::from("/srv/me")))));
		let cloud = |user: bool| (!user).then_some(Installed { user: true, state_dir: None });
		assert_eq!(key_service(false, cloud), Ok((true, None)));
		assert!(key_service(true, cloud).is_err(), "root is not the user it runs as");
		assert_eq!(key_service(false, |_| None), Ok((true, None)));
	}

	/// An account for [`resolved`] and [`admit_resolved`].
	#[cfg(unix)]
	fn account(name: &str, uid: libc::uid_t) -> Account {
		Account {
			name: name.to_owned(),
			uid,
			gid: uid,
			home: PathBuf::from("/nonexistent"),
			shell: Some(PathBuf::from("/bin/sh")),
		}
	}

	#[test]
	#[cfg(unix)]
	fn root_rules_apply_to_the_resolved_uid_not_the_spelling() {
		let wildcard =
			Policy::parse("[[allow]]\nidentity = \"*\"\nusers = [\"*\"]\n").expect("parses");
		let key = |policy: &Policy, user: &str, answered: Option<Account>| {
			let account = resolved(user, answered)?;
			admit_resolved(policy, Method::SshKey, "SHA256:k", &account).map(|()| account)
		};
		assert_eq!(key(&wildcard, "can", Some(account("can", 501))), Ok(account("can", 501)));
		assert_eq!(
			key(&wildcard, "toor", Some(account("toor", 0))),
			Err(Refusal::NoRule),
			"a uid-0 alias is root to `*`"
		);
		assert_eq!(key(&wildcard, "root", Some(account("root", 0))), Err(Refusal::NoRule));
		assert_eq!(
			key(&wildcard, "Can", Some(account("can", 501))),
			Err(Refusal::Alias(String::from("can"))),
			"the password database answered another name"
		);
		assert_eq!(key(&wildcard, "nobody-here", None), Err(Refusal::NoAccount));
		let explicit =
			Policy::parse("[[allow]]\nidentity = \"SHA256:k\"\nusers = [\"toor\"]\n").expect("parses");
		assert_eq!(key(&explicit, "toor", Some(account("toor", 0))), Ok(account("toor", 0)));
	}

	#[test]
	fn only_clients_that_take_late_screens_get_scrollback_on_a_stream_of_its_own() {
		// An older window may get a pane's screen twice: its scrollback
		// stays behind both, on the pane's stream.
		let mut lanes = Lanes::default();
		assert_eq!(lanes.lane(Route::History(3)), Route::Pane(3), "before any hello");
		lanes.greeted(wire::LATE_SNAPSHOTS - 1);
		assert_eq!(lanes.lane(Route::History(3)), Route::Pane(3));
		lanes.greeted(wire::LATE_SNAPSHOTS);
		assert_eq!(lanes.lane(Route::History(3)), Route::History(3));
		assert_eq!(lanes.lane(Route::Pane(3)), Route::Pane(3));
		assert_eq!(lanes.lane(Route::Screen(3)), Route::Screen(3));
	}

	#[test]
	fn remote_clients_must_say_hello_before_anything_else() {
		let identity = Identity {
			hops: vec![Hop::new("SHA256:k", Method::SshKey, "192.0.2.1", "server", "can")],
		};
		let mut greeted = false;
		let mut stamp = |payload: &Bytes| {
			let request = Request::decode(payload.clone()).ok();
			stamp(payload.clone(), request.as_ref(), &identity, &mut greeted)
		};
		let whoami = Bytes::from(Request::Whoami { pane: 1 }.encode());
		assert!(stamp(&whoami).is_err(), "no requests before the hello");
		let cli = wire::ClientKind::Cli;
		let claimed = Bytes::from(
			Request::Hello {
				version:  wire::VERSION,
				identity: Some(Identity::local()),
				kind:     cli,
				window:   String::from("2"),
				fresh:    false,
			}
			.encode(),
		);
		let heard = stamp(&claimed).expect("hello passes");
		assert_eq!(
			Request::decode(heard),
			Ok(Request::Hello {
				version:  wire::VERSION,
				identity: Some(identity.clone()),
				kind:     cli,
				window:   String::from("2"),
				fresh:    false,
			})
		);
		assert_eq!(stamp(&whoami).expect("after the hello"), whoami);
	}

	#[test]
	fn each_refusal_is_logged_with_its_cause_and_key_but_sounds_the_same_to_the_peer() {
		use crate::sshkey::{PrivateKey, Sshsig, sshsig_data};
		let dir = tempfile::tempdir().expect("tmp");
		let host = tls::HostKey::load_or_create(dir.path()).expect("host key");
		let pinned = host.fingerprint().to_owned();
		let fresh = || PrivateKey::ed25519("").expect("key");
		let (listed, stranger) = (fresh(), fresh());
		let openssh = |key: &PrivateKey| key.public().to_openssh();
		let fingerprint = |key: &PrivateKey| auth::fingerprint(key.public());
		let authorized = dir.path().join("authorized_keys");
		std::fs::write(&authorized, openssh(&listed) + "\n").expect("authorized_keys");
		let me = Account::current().expect("an account");
		let rule = |identity: &str| {
			Policy::parse(&format!(
				"[[allow]]\nidentity = \"{identity}\"\nusers = [\"{}\"]\n",
				me.name
			))
			.expect("parses")
		};
		// A signature by the listed key, but over another transcript.
		let signature = listed
			.sign(&sshsig_data(auth::NAMESPACE, b"another connection"))
			.expect("signs");
		let forged = Sshsig::new(listed.public(), auth::NAMESPACE, signature).to_pem();
		let cases = [
			// Not in authorized_keys, though a rule would let it in.
			(&stranger, rule("*")),
			// In authorized_keys, but no rule lets it in.
			(&listed, rule("SHA256:another-key")),
			// Listed and allowed, but its proof does not verify.
			(&listed, rule("*")),
		];
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("runtime");
		let outcomes = runtime.block_on(async {
			let endpoint = Endpoint::server(
				tls::server_config(&host, IDLE).expect("config"),
				SocketAddr::from(([127, 0, 0, 1], 0)),
			)
			.expect("bind");
			let addr = endpoint.local_addr().expect("addr");
			let client = Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).expect("client");
			let mut outcomes = Vec::new();
			for (key, policy) in cases {
				let server = Arc::new(Server {
					mode:    Mode::User {
						account: me.clone(),
						policy,
						authorized: authorized.clone(),
						state: dir.path().to_path_buf(),
					},
					host:    String::from("test"),
					limiter: Mutex::new(Limiter::default()),
					pending: Semaphore::new(1),
					whois:   Arc::new(Semaphore::new(1)),
					preauth: PRE_AUTH,
					live:    Mutex::new(HashMap::new()),
					next:    AtomicU64::new(0),
					install: None,
					restart: Restart::default(),
				});
				let hello = ClientMsg::Hello {
					version:   proto::VERSION,
					user:      Some(me.name.clone()),
					tailscale: false,
					keys:      vec![openssh(key)],
					prior:     Vec::new(),
					update:    false,
					pair:      None,
				};
				let config = tls::client_config(vec![pinned.clone()], Arc::default(), IDLE)
					.expect("client config");
				let serve = async {
					let incoming = endpoint.accept().await.expect("a connection");
					preauth(&server, Arriving::Direct(incoming), &mut None).await
				};
				let ask = async {
					let conn = client
						.connect_with(config, addr, "tern")
						.expect("connect")
						.await
						.expect("handshake");
					let (mut send, mut recv) = conn.open_bi().await.expect("stream");
					proto::write_msg(&mut send, &hello).await.expect("hello");
					let mut challenged = false;
					loop {
						match proto::read_server(&mut recv).await.expect("an answer") {
							ServerMsg::Challenge { .. } => {
								challenged = true;
								let proof = ClientMsg::Proof { signature: forged.clone() };
								proto::write_msg(&mut send, &proof).await.expect("proof");
							},
							answer => return (challenged, answer),
						}
					}
				};
				let (served, heard) = tokio::join!(serve, ask);
				let Err(Some(denial)) = served else {
					panic!("not refused with a decision");
				};
				outcomes.push((denial, heard));
			}
			outcomes
		});
		let [(unlisted, first), (unruled, second), (unproven, third)] =
			<[_; 3]>::try_from(outcomes).expect("three attempts");
		// The peer hears the same words whatever the cause (only the
		// challenge, by design, told the last one its key was accepted).
		let denied = ServerMsg::Denied { reason: String::from(proto::DENIED), detail: String::new() };
		assert_eq!([&first.1, &second.1, &third.1], [&denied, &denied, &denied]);
		assert_eq!([first.0, second.0, third.0], [false, false, true]);
		// The log names the key and the check it failed.
		let check = |key: &PrivateKey, authorized: Authorized, rule: bool| KeyCheck {
			algorithm:   Some(String::from("ssh-ed25519")),
			fingerprint: fingerprint(key),
			verdict:     Verdict::Failed { user: me.name.clone(), authorized, rule },
		};
		assert_eq!(unlisted.cause, Cause::NoKey);
		assert_eq!(unlisted.attempt.keys, [check(&stranger, Authorized::Unlisted(authorized), true)]);
		assert_eq!(unruled.cause, Cause::NoKey);
		assert_eq!(unruled.attempt.keys, [check(&listed, Authorized::Listed, false)]);
		assert!(
			matches!(&unproven.cause, Cause::Proof { fingerprint: f, .. } if *f == fingerprint(&listed)),
			"{:?}",
			unproven.cause
		);
		for (denial, key) in [(&unlisted, &stranger), (&unruled, &listed), (&unproven, &listed)] {
			assert!(denial.to_string().contains(&fingerprint(key)), "{denial}");
		}
	}

	/// A window updates a user's own service over its link: it learns the
	/// service's target from the acceptance, resolves the newest build of it
	/// on a (fake) build index, and the service downloads, checks and swaps
	/// it into its installation, reporting the download, then asks to start
	/// again as it. No session starts on such a login.
	#[cfg(unix)]
	#[test]
	fn a_window_updates_a_users_service_over_its_link_from_the_build_index() {
		use sha2::Digest as _;
		use stencil_encoding::hex;

		use super::super::{
			HostSpec, KnownHosts,
			client::{self, Auth, Options},
			proto::Build,
		};
		use crate::update::{self as updates, tests as index};

		let dir = tempfile::tempdir().expect("tmp");
		// The build index, and the installation the service runs from.
		let (name, bytes, install) = index::package(dir.path(), "new");
		let sha = hex::encode(&sha2::Sha256::digest(&bytes));
		let (base, downloads) = index::serve(&name, bytes, &sha);
		// The service: a user's own, letting one key in.
		let host = tls::HostKey::load_or_create(&dir.path().join("state")).expect("host key");
		let key = crate::sshkey::PrivateKey::ed25519("").expect("key");
		let key_file = dir.path().join("id_ed25519");
		std::fs::write(&key_file, key.to_openssh()).expect("key file");
		let authorized = dir.path().join("authorized_keys");
		let public = key.public().to_openssh();
		std::fs::write(&authorized, public + "\n").expect("authorized_keys");
		let me = Account::current().expect("an account");
		let policy =
			Policy::parse(&format!("[[allow]]\nidentity = \"*\"\nusers = [\"{}\"]\n", me.name))
				.expect("parses");
		let server = Arc::new(Server {
			mode:    Mode::User {
				account: me.clone(),
				policy,
				authorized,
				state: dir.path().join("state"),
			},
			host:    String::from("test"),
			limiter: Mutex::new(Limiter::default()),
			pending: Semaphore::new(4),
			whois:   Arc::new(Semaphore::new(1)),
			preauth: PRE_AUTH,
			live:    Mutex::new(HashMap::new()),
			next:    AtomicU64::new(0),
			install: Some(install.clone()),
			restart: Restart::default(),
		});
		let (bound, addr) = flume::bounded(1);
		let served = Arc::clone(&server);
		let config = tls::server_config(&host, IDLE).expect("config");
		stencil_thread::Builder::new("test-serve", stencil_thread::Qos::User)
			.spawn(move || {
				let runtime = tokio::runtime::Builder::new_current_thread()
					.enable_all()
					.build()
					.expect("runtime");
				runtime.block_on(async move {
					let endpoint =
						Endpoint::server(config, SocketAddr::from(([127, 0, 0, 1], 0))).expect("bind");
					let _ = bound.send(endpoint.local_addr().expect("addr"));
					accept_loop(served, endpoint).await;
				});
			})
			.expect("spawn");
		let addr = addr.recv().expect("the service listens");
		let spec: HostSpec = format!("{}@127.0.0.1:{}", me.name, addr.port())
			.parse()
			.expect("spec");
		let known_hosts = dir.path().join("known_hosts");
		KnownHosts::at(&known_hosts)
			.trust(&spec.authority(), host.fingerprint())
			.expect("pin");
		let options = Options {
			auth: Auth::KeyFile(key_file),
			known_hosts,
			timeout: Duration::from_secs(10),
			window: String::new(),
			pair: None,
		};

		// The acceptance says what the service is.
		let service = client::service_of(&spec, &options).expect("the service answers");
		assert_eq!(service.version, crate::VERSION);
		assert_eq!(service.target, updates::target());
		assert!(service.updates && !service.system, "{service:?}");
		assert!(server.restart.exe.lock().is_none(), "nothing asked of it yet");

		// The window resolves the build for that target and sends it.
		let offer = updates::latest(&base, "good", &service.target, None)
			.expect("the index answers")
			.expect("a build");
		let mut seen = Vec::new();
		let installed = client::update_service(&spec, &options, &Build::from(&offer), &mut |d, s| {
			seen.push((d, s));
		});
		assert_eq!(installed, Ok(true));
		assert_eq!(std::fs::read_to_string(install.exe()).expect("exe"), "new");
		assert_eq!(downloads.load(Ordering::SeqCst), 1);
		assert_eq!(seen.last(), Some(&(offer.size, offer.size)), "the download's end was told");
		// It starts again as the build it installed once the window hung up.
		let deadline = Instant::now() + Duration::from_secs(5);
		while server.restart.exe.lock().is_none() && Instant::now() < deadline {
			std::thread::sleep(Duration::from_millis(20));
		}
		assert_eq!(server.restart.exe.lock().as_deref(), Some(install.exe()));
	}

	/// A phone with a fresh key scans a "Connect from mobile" code: a wrong
	/// code lets nothing in, the right one authorizes its key once, and from
	/// then on it connects without any code (the spent one alone is
	/// refused).
	#[test]
	fn a_fresh_device_pairs_once_with_a_code_and_reconnects_without_it() {
		use stencil_encoding::base64::{Engine as _, URL_SAFE_NO_PAD};

		use super::super::{
			HostSpec, KnownHosts,
			client::{self, Auth, Options},
		};

		let dir = tempfile::tempdir().expect("tmp");
		let state = dir.path().join("state");
		let host = tls::HostKey::load_or_create(&state).expect("host key");
		let phone = crate::sshkey::PrivateKey::ed25519("tern@iphone").expect("key");
		let key_file = dir.path().join("id_ed25519");
		std::fs::write(&key_file, phone.to_openssh()).expect("key file");
		let authorized = dir.path().join("ssh/authorized_keys");
		let me = Account::current().expect("an account");
		let server = Arc::new(Server {
			mode:    Mode::User {
				account:    me.clone(),
				policy:     Policy::own_keys(&me.name),
				authorized: authorized.clone(),
				state:      state.clone(),
			},
			host:    String::from("test"),
			limiter: Mutex::new(Limiter::default()),
			pending: Semaphore::new(4),
			whois:   Arc::new(Semaphore::new(1)),
			preauth: PRE_AUTH,
			live:    Mutex::new(HashMap::new()),
			next:    AtomicU64::new(0),
			install: None,
			restart: Restart::default(),
		});
		let (bound, addr) = flume::bounded(1);
		let served = Arc::clone(&server);
		let config = tls::server_config(&host, IDLE).expect("config");
		stencil_thread::Builder::new("test-serve", stencil_thread::Qos::User)
			.spawn(move || {
				let runtime = tokio::runtime::Builder::new_current_thread()
					.enable_all()
					.build()
					.expect("runtime");
				runtime.block_on(async move {
					let endpoint =
						Endpoint::server(config, SocketAddr::from(([127, 0, 0, 1], 0))).expect("bind");
					let _ = bound.send(endpoint.local_addr().expect("addr"));
					accept_loop(served, endpoint).await;
				});
			})
			.expect("spawn");
		let addr = addr.recv().expect("the service listens");
		let spec: HostSpec = format!("{}@127.0.0.1:{}", me.name, addr.port())
			.parse()
			.expect("spec");
		let known_hosts = dir.path().join("known_hosts");
		KnownHosts::at(&known_hosts)
			.trust(&spec.authority(), host.fingerprint())
			.expect("pin");
		let options = |pair: Option<String>| Options {
			auth: Auth::KeyFile(key_file.clone()),
			known_hosts: known_hosts.clone(),
			timeout: Duration::from_secs(10),
			window: String::new(),
			pair,
		};
		let listed = || {
			std::fs::read_to_string(&authorized).is_ok_and(|text| {
				crate::sshkey::authorized_keys(&text).any(|e| e.key.blob() == phone.public().blob())
			})
		};
		let now = jiff::Timestamp::now().as_second();
		let offer = pair::mint(&state, now).expect("an offer");

		assert!(client::service_of(&spec, &options(None)).is_err(), "an unknown key");
		let wrong = URL_SAFE_NO_PAD.encode([3; pair::SECRET_LEN]);
		assert!(client::service_of(&spec, &options(Some(wrong))).is_err(), "a wrong code");
		assert!(!listed(), "nothing authorized");
		assert!(pair::pending(&state, &offer.id, now), "the code is still good");

		client::service_of(&spec, &options(Some(offer.secret.clone()))).expect("paired");
		assert!(listed(), "the phone's key is authorized");
		assert!(!pair::pending(&state, &offer.id, now), "the code is spent");

		client::service_of(&spec, &options(None)).expect("reconnects without a code");
		assert!(
			client::service_of(&spec, &options(Some(offer.secret))).is_err(),
			"a spent code is refused, whatever the key"
		);
	}
}
