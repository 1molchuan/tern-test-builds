//! `tern remote serve`: the network service (see the [module docs](super)
//! for the design and threat model).
//!
//! One endpoint on UDP [`DEFAULT_PORT`] takes connections: directly, and,
//! unless `--relay none`, through the relay its link (with the host key as
//! its identity, [`stencil_net::relay`]) reaches for clients no direct way
//! reaches. With a relay, an iroh endpoint with the same key takes the
//! connections of clients released before the Stencil relay, which reach a
//! host by endpoint id over iroh ([`stencil_net::legacy`]). Every
//! connection takes one pipeline: rate limit →
//! QUIC/TLS handshake → authentication on the control stream ([`authenticate`])
//! → the user's session daemon ([`attach`]: in system mode through a real
//! login) → [`proxy`] until either side leaves. Everything before
//! authentication succeeds — handshake, control stream, authentication,
//! the denial — runs under one absolute deadline
//! ([`GateOpts::pre_auth`]), at the service's [`Gate`].
//!
//! On `SIGTERM` or `SIGINT` (on Windows, which has neither: asked through
//! its control pipe, `\\.\pipe\tern-<user>-remote`, or by Ctrl+C,
//! Ctrl+Break, its console closing or the machine shutting down) the
//! service closes every connection saying `restarting` and gives the
//! closes a moment to go out ([`Gate::stop`]), so clients reconnect at once
//! instead of waiting out their idle timeout.
//!
//! A Windows host has no system service (logins, PAM, utmpx): it serves
//! the user who runs it, `--user` or not.

use std::{
	collections::{HashMap, HashSet},
	fmt, io,
	net::SocketAddr,
	path::{Path, PathBuf},
	process::{ExitCode, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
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
use rustls::pki_types::{CertificateDer, pem::PemObject as _};
use stencil_net::{
	Conn, Interfaces, KeyFiles, Network, NodeKey, PathKind,
	direct::{Candidates, Direct},
	frame::{read_frame, write_frame},
	gate::{self, Arriving, Gate, GateOpts, PeerAddr, PreAuthError},
	infra::Infra,
	policy::{self, Origin, Policy, Privilege},
	proof,
	relay::{self, RelayError, RelayIdentity, RelayLink, RelayTarget, Relaying},
	tailscale, tls,
};
#[cfg(unix)]
use stencil_os::strict;
use stencil_sshkey::{AuthorizedKey, PublicKey};
use stencil_sys::user::Account;
use stencil_trace::{errln, outln};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::{
	io::{AsyncRead, AsyncWrite},
	sync::{Notify, Semaphore, mpsc, watch},
	task::JoinSet,
};

#[cfg(windows)]
use super::control;
use super::{
	DEFAULT_PORT,
	access::{self, Forward},
	install, pair, profile,
	proto::{self, Build, ClientMsg, Codec, Compressor, ServerMsg, Tally},
	service::Service,
	tunnel, update,
};
#[cfg(unix)]
use super::{access::Pam, login};
use crate::{
	daemon::{
		identity::{self, Hop, Identity, Method, sanitize},
		outbox::{Budget, Inbox, Outbox, SendError},
		transport::AsyncClientStream,
		wire::{self, Reply, Request, Route},
	},
	update::Install,
};

/// How long authentication may take (within the gate's
/// [`GateOpts::pre_auth`]).
const HANDSHAKE: Duration = Duration::from_secs(10);
/// Tailscale `whois` lookups in progress at once (each on a blocking
/// thread, for at most
/// [`tailscale::TIMEOUT`](stencil_net::tailscale::TIMEOUT)); beyond them
/// clients fall back to SSH keys.
const MAX_WHOIS: usize = 4;
/// The largest `authorized_keys` read (system mode).
#[cfg(unix)]
const MAX_AUTHORIZED_KEYS: u64 = 1 << 20;
/// How long the service gives its relay link to come up before it says
/// why not (startup does not wait for it).
const RELAY_UP: Duration = Duration::from_secs(10);
/// How long a silent connection lives (clients keep alive every second).
const IDLE: Duration = Duration::from_secs(30);
/// Keys a client may offer.
const MAX_KEYS: usize = 16;
/// How long a freshly started daemon (user mode) gets to answer.
const STARTUP: Duration = Duration::from_secs(5);
/// How long a connection that asked to update may take to say which
/// build, once accepted.
const UPDATE_WAIT: Duration = Duration::from_secs(30);
/// How long the service waits, after saying an update is installed, for
/// the client to hang up before it starts again (closing first would drop
/// the news).
const UPDATE_GOODBYE: Duration = Duration::from_secs(3);
/// The send priority (noq sends higher first, the same round robin) of
/// control, screen sharing and the streams of the panes the client shows
/// ([`Request::Shown`]): what the user waits on.
const FRONT_PRIORITY: i32 = 2;
/// The send priority of the other panes' streams: their screens and output
/// go out while what is shown has nothing to send.
const PANE_PRIORITY: i32 = 1;
/// The send priority of a pane's scrollback stream ([`Route::History`]),
/// below every other stream's: scrollback goes out only when nothing else
/// has anything to send.
const HISTORY_PRIORITY: i32 = 0;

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
		/// Where it connects for a login (`--access`'s `forward`).
		forward:    Forward,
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
	/// The pre-authentication gate: rate limit, handshake slots, the
	/// deadline, and the authenticated connections to close on stopping.
	gate:    Arc<Gate>,
	/// Bounds Tailscale lookups in progress (a permit lives as long as its
	/// blocking worker, even when the handshake gave up on it).
	whois:   Arc<Semaphore>,
	/// How an update over the link installs over this service's
	/// installation (`None`: it takes none, [`update::updatable`]).
	takes:   Option<Takes>,
	/// An update over the link asking the service to start again.
	restart: Restart,
}

/// How the service takes an update over the link, over its installation.
#[derive(Clone)]
enum Takes {
	/// The build its client resolved ([`ClientMsg::Update`]): a user's own
	/// service.
	Build(Install),
	/// Only the newest build it fetches itself with the token its client
	/// lends ([`ClientMsg::Fetch`]): the system service, which installs as
	/// root no build a client names.
	Newest(Install),
}

/// An update over the link its client asked for, as the service takes it.
enum Wanted {
	/// Install this build ([`update::over_link`]).
	Build(Build),
	/// Install the newest build the build service names to this access
	/// token ([`update::fetched`]).
	Newest(String),
}

impl Takes {
	/// The installation an update replaces.
	const fn install(&self) -> &Install {
		match self {
			Self::Build(install) | Self::Newest(install) => install,
		}
	}

	/// What to install for `asked`, an update's [`ClientMsg::Update`] or
	/// [`ClientMsg::Fetch`]; why not, when the service takes no such update.
	fn wanted(&self, asked: ClientMsg) -> Result<Wanted, &'static str> {
		match (self, asked) {
			(Self::Build(_), ClientMsg::Update(build)) => Ok(Wanted::Build(build)),
			(Self::Newest(_), ClientMsg::Fetch { token }) => Ok(Wanted::Newest(token)),
			(Self::Newest(_), _) => {
				Err("This is the system service: it installs only the newest build it fetches itself.")
			},
			(Self::Build(_), _) => Err("This service installs the build its client resolved."),
		}
	}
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
	/// What the service is, as every acceptance says: `forward`, whether it
	/// connects to addresses for this login.
	fn service(&self, forward: bool) -> Service {
		Service {
			version: crate::VERSION.to_owned(),
			commit: crate::commit().unwrap_or_default().to_owned(),
			target: crate::update::target().to_owned(),
			#[cfg(unix)]
			system: matches!(self.mode, Mode::System { .. }),
			#[cfg(windows)]
			system: false,
			updates: matches!(self.takes, Some(Takes::Build(_))),
			fetches: matches!(self.takes, Some(Takes::Newest(_))),
			forward,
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
	/// `--relay`, `--relay-ca`: the relay clients with no direct way reach
	/// the service through (none with `--relay none`).
	relay:           Infra,
}

/// The variable naming the service's state directory when `--state-dir`
/// does not.
pub(super) const STATE_DIR_ENV: &str = "TERN_REMOTE_DIR";
/// Set (to anything), the service offers only [`profile::ALPN`], as builds
/// before the bound login did: what tests stand such a host in with.
const CHALLENGE_ONLY_ENV: &str = "TERN_REMOTE_CHALLENGE_ONLY";
/// The system service's state directory by default (Unix: a Windows host
/// has no system service).
pub(super) const SYSTEM_STATE_DIR: &str = "/etc/tern";

/// Where the service keeps its state: the host key (`host_key`,
/// `host_cert.der`) and, in system mode, the policy
/// ([`policy::POLICY_FILE`]). `flag` (`--state-dir`), else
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
	root_owned(
		path,
		"the system service's policy and host key must be changeable by root alone (use a \
		 root-owned directory on persistent storage, such as /etc/tern or /home/.tern-remote, or \
		 serve only yourself with --user)",
	)
}

/// [`root_only`] for the executable `exe` the system service runs as root,
/// and starts as root for every login: `tern remote install` runs the
/// service only from one that passes, and `tern remote doctor` flags a
/// service installed from one that does not, so that nobody but root can
/// swap the program root runs.
///
/// # Errors
/// What is wrong with which directory, link or file, and the fix, to print.
#[cfg(unix)]
pub(super) fn root_only_exe(exe: &Path) -> Result<PathBuf, String> {
	root_owned(
		exe,
		&format!(
			"the system service runs Tern as root for every login, so root alone may be able to \
			 change it (`sudo tern remote install` copies Tern to {} and points the service there; \
			 or serve only yourself with --user)",
			install::SYSTEM_COPY_DIR
		),
	)
}

/// [`root_only`], its refusals ending in `advice`.
#[cfg(unix)]
fn root_owned(path: &Path, advice: &str) -> Result<PathBuf, String> {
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
	let refuse =
		|at: &Path, why: &str| format!("{}: {} {why}; {advice}", path.display(), at.display());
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
		relay:           Infra::stencil(),
	};
	let mut ca = None;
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
				let value = value()?;
				out.relay.relay = if value == "none" {
					None
				} else {
					let url = value
						.parse::<url::Url>()
						.map_err(|e| format!("{arg}: {value:?}: {e}"))?;
					Some(RelayTarget::new(url))
				};
			},
			"--relay-ca" => ca = Some(relay_ca(Path::new(value()?))?),
			other => return Err(format!("unknown argument {other}")),
		}
	}
	if let Some(ca) = ca {
		let Some(target) = &mut out.relay.relay else {
			return Err(String::from("--relay-ca is for a relay; --relay none has none"));
		};
		target.ca = Some(ca);
	}
	if out.authorized_keys.is_some() && !out.user {
		return Err(String::from(
			"--authorized-keys is for --user; the system service reads each user's own",
		));
	}
	Ok(out)
}

/// The certificate in `path` (`--relay-ca`), DER or PEM, that the service
/// trusts for its relay in place of the OS trust store (a private or test
/// relay's own).
///
/// # Errors
/// What to print: the file cannot be read, or holds no certificate.
fn relay_ca(path: &Path) -> Result<CertificateDer<'static>, String> {
	let why = |error: String| format!("--relay-ca: {}: {error}", path.display());
	let bytes = std::fs::read(path).map_err(|e| why(e.to_string()))?;
	let cert = if bytes.starts_with(b"-----BEGIN") {
		CertificateDer::from_pem_slice(&bytes).map_err(|e| why(e.to_string()))?
	} else {
		CertificateDer::from(bytes)
	};
	// Checked as the relay link will take it, so a bad file fails here.
	rustls::RootCertStore::empty()
		.add(cert.clone())
		.map_err(|e| why(e.to_string()))?;
	Ok(cert)
}

/// `tern remote host-key [--user | --state-dir DIR]`: the service's
/// endpoint id and fingerprint as one JSON line, making the host key first
/// if there is none (what a cloud machine's bootstrap reports back). The
/// service is the one in `DIR`; with `--user` this user's own `tern remote
/// serve --user`, installed or not (root's own, which setup may run
/// detached, among them); else the installed one ([`key_service`]). A
/// Windows host has no system service: there it is this user's own,
/// `--user` or not.
pub(super) fn host_key_main(args: &[String]) -> ExitCode {
	let fail = |message: &str| {
		errln!("tern remote host-key: {message}");
		ExitCode::FAILURE
	};
	let (user, flag) = match args {
		#[cfg(unix)]
		[] => match key_service(stencil_sys::user::is_root(), install::installed) {
			Ok(service) => service,
			Err(why) => return fail(why),
		},
		#[cfg(windows)]
		[] => (true, install::installed(true).and_then(|s| s.state_dir)),
		[flag] if flag == "--user" => (true, install::installed(true).and_then(|s| s.state_dir)),
		[flag, dir] if flag == "--state-dir" => (true, Some(PathBuf::from(dir))),
		_ => {
			errln!("usage: tern remote host-key [--user | --state-dir DIR]");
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
	let key = match NodeKey::load_or_create(&dir, KeyFiles::TERN) {
		Ok(key) => key,
		Err(error) => return fail(&format!("host key in {}: {error}", dir.display())),
	};
	outln!(
		"{}",
		serde_json::json!({
			"endpoint_id": key.id().to_string(),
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
/// [--access FILE] [--authorized-keys FILE] [--relay URL|none] [--relay-ca
/// FILE]`.
pub(super) fn main(args: &[String]) -> ExitCode {
	let fail = |message: &str| {
		tracing::error!(error = message, "remote server startup failed");
		errln!("tern remote serve: {message}");
		ExitCode::FAILURE
	};
	let args = match parse(args) {
		Ok(args) => args,
		Err(error) => {
			errln!("tern remote serve: {error}");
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
	let host = match NodeKey::load_or_create(&key_dir, KeyFiles::TERN) {
		Ok(host) => host,
		Err(error) => return fail(&format!("host key in {}: {error}", key_dir.display())),
	};
	// Found before any install renames this executable aside.
	let takes = std::env::current_exe()
		.and_then(|exe| exe.canonicalize())
		.ok()
		.and_then(|exe| update::updatable(&exe))
		.map(|install| {
			if args.user {
				Takes::Build(install)
			} else {
				Takes::Newest(install)
			}
		});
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
		gate: Gate::new(GateOpts::default()),
		whois: Arc::new(Semaphore::new(MAX_WHOIS)),
		takes,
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
		let bound = std::env::var_os(CHALLENGE_ONLY_ENV).is_none();
		let config = match tls::server_config(&host, &profile::tls(IDLE, bound)) {
			Ok(config) => config,
			Err(error) => return Err(fail(&error.to_string())),
		};
		let relay_url = args.relay.relay.as_ref().map(|target| target.url.clone());
		let relaying = args.relay.relay.clone().map(|target| Relaying {
			identity: RelayIdentity::of(&host),
			target,
			proxy: args.relay.proxy.clone(),
		});
		// The link lives as long as the endpoint: until the service stops.
		let relay::Bound { endpoint, link, direct } = match gate::bind_dual_stack(
			config,
			args.listen,
			DEFAULT_PORT,
			relaying,
			Candidates::Interfaces,
		) {
			Ok(bound) => bound,
			Err(error) => {
				let unusable = error
					.get_ref()
					.and_then(|inner| inner.downcast_ref::<RelayError>());
				return Err(match (unusable, &relay_url) {
					(Some(why), Some(url)) => fail(&format!("relay {url}: {why}")),
					_ => fail(&listen_failure(args.listen, &error)),
				});
			},
		};
		let bound = endpoint.local_addr().ok();
		let local = bound.map_or_default(|a| a.to_string());
		let port = bound.map_or(DEFAULT_PORT, |a| a.port());
		let id = host.id();
		outln!(
			"{}",
			serde_json::json!({
				"listening": local,
				"fingerprint": host.fingerprint(),
				"endpoint_id": id.to_string(),
				"relay": relay_url.as_ref().map(ToString::to_string),
			})
		);
		// Clients released before the Stencil relay reach a host by
		// endpoint id over iroh instead: unless the host takes no relay,
		// an iroh endpoint serves them too.
		let iroh = if relay_url.is_some() {
			match stencil_net::legacy::bind(&host, &profile::tls(IDLE, false), &args.relay.proxy).await
			{
				Ok(endpoint) => Some(endpoint),
				Err(error) => {
					tracing::warn!(error = %error, "no iroh endpoint for older clients");
					errln!("tern remote serve: no iroh endpoint for older clients: {error}");
					None
				},
			}
		} else {
			None
		};
		let via = match (&relay_url, &iroh) {
			(Some(url), Some(_)) => format!("relay {url}; iroh for older clients"),
			(Some(url), None) => format!("relay {url}"),
			(None, _) => String::from("no relay"),
		};
		errln!(
			"tern remote serve: listening on {local}, host key {}, endpoint id {id} ({via})",
			host.fingerprint()
		);
		if let Some(url) = &relay_url {
			errln!(
				"tern remote serve: clients connect to UDP {port} here (the LAN, a public address, a \
				 tailnet; SSH and TCP tunnels don't carry it) or, with no inbound UDP, to [user@]{id} \
				 through the relay {url}"
			);
		} else {
			errln!(
				"tern remote serve: clients need UDP {port} reachable here (e.g. over a tailnet); SSH \
				 and TCP tunnels don't carry it"
			);
		}
		tracing::info!(address = %local, "remote server started");
		if let (Some(link), Some(url)) = (&link, relay_url) {
			tokio::spawn(watch_relay(link.clone(), url));
		}
		let accepting = tokio::spawn(tracing::Instrument::instrument(
			accept_loop(Arc::clone(&server), endpoint.clone(), Some(direct)),
			tracing::debug_span!("remote_accept"),
		));
		if let Some(iroh) = &iroh {
			tokio::spawn(tracing::Instrument::instrument(
				accept_iroh(Arc::clone(&server), iroh.clone()),
				tracing::debug_span!("remote_iroh_accept"),
			));
		}
		tokio::select! {
			() = asked => {},
			() = server.restart.now.notified() => {},
			_ = accepting => return Err(ExitCode::FAILURE),
		}
		tracing::info!("remote server stopping");
		errln!("tern remote serve: stopping");
		tracing::Instrument::instrument(
			async {
				server.gate.stop(&endpoint, gate::STOP_GRACE).await;
				if let Some(iroh) = &iroh {
					let _ = tokio::time::timeout(gate::STOP_GRACE, iroh.close()).await;
				}
			},
			tracing::debug_span!("remote_stop"),
		)
		.await;
		// After the closes, relayed clients' among them, went out.
		if let Some(link) = &link {
			link.stop();
		}
		let again = server.restart.exe.lock().take();
		Ok(again)
	});
	// The endpoint, the connections and every task go with the runtime
	// (and on Windows the control pipe after them): what starts next finds
	// the port, the socket and the pipe free.
	runtime.shutdown_timeout(gate::STOP_GRACE);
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
	let (policy, forward) = match &args.access {
		Some(path) => {
			let (policy, switches) = access::load(path)?;
			(policy, switches.forward)
		},
		None => (Policy::own_keys(&account.name), Forward::default()),
	};
	let authorized = args
		.authorized_keys
		.clone()
		.unwrap_or_else(|| account.home.join(".ssh").join("authorized_keys"));
	let dir = state_dir(true, args.state_dir.as_deref())
		.ok_or("no config directory for the host key; pass --state-dir DIR")?;
	Ok((Mode::User { account, policy, authorized, state: dir.clone(), forward }, dir))
}

/// The system service `args` ask for, from its state directory and policy
/// as root alone can change them ([`root_only`]).
///
/// # Errors
/// What to print: not root, or the state directory or policy does not
/// qualify or cannot be read.
#[cfg(unix)]
fn system_mode(args: &Args) -> Result<(Mode, PathBuf), String> {
	if !stencil_sys::user::is_root() {
		return Err(String::from(
			"the system service runs as root; pass --user to serve only yourself",
		));
	}
	let dir = state_dir(false, args.state_dir.as_deref())
		.ok_or("no state directory; pass --state-dir DIR")?;
	let access = args
		.access
		.clone()
		.unwrap_or_else(|| dir.join(policy::POLICY_FILE));
	// From here on the resolved paths, which nobody but root can swap.
	let (dir, access) = (root_only(&dir)?, root_only(&access)?);
	access::load(&access)?;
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
	errln!("tern remote serve: starting again as the updated build");
	let mut command = std::process::Command::new(exe);
	command.args(std::env::args_os().skip(1));
	// SAFETY: `restore` is async-signal-safe. The new build finds (and
	// passes on) the service's open-file limit, not the one this process
	// raised to; should the exec fail, this process exits anyway.
	unsafe { command.pre_exec(stencil_os::open_files::restore) };
	let error = command.exec();
	tracing::error!(error = %error, "cannot start the updated build");
	errln!("tern remote serve: cannot start the updated build: {error}");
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
	errln!("tern remote serve: starting again as the updated build");
	let mut command = std::process::Command::new(exe);
	command
		.args(std::env::args_os().skip(1))
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null());
	match stencil_sys::process::spawn_detached(&mut command) {
		Ok(child) => {
			tracing::info!(program = "tern", pid = child.id(), "remote server started again");
			ExitCode::SUCCESS
		},
		Err(error) => {
			tracing::error!(error = %error, "cannot start the updated build");
			errln!("tern remote serve: cannot start the updated build: {error}");
			ExitCode::FAILURE
		},
	}
}

/// Says once whether the service's link to the relay at `url` came up
/// within [`RELAY_UP`]: `relay link up`, else why not and what to do
/// ([`relay::diag::hint`]). The link keeps redialing either way.
async fn watch_relay(link: RelayLink, url: url::Url) {
	let deadline = tokio::time::Instant::now() + RELAY_UP;
	while !link.is_up() && tokio::time::Instant::now() < deadline {
		tokio::time::sleep(Duration::from_millis(100)).await;
	}
	if link.is_up() {
		tracing::info!(relay = %url, "relay link up");
		errln!("tern remote serve: relay link up ({url})");
	} else {
		let error = link.last_error().unwrap_or(RelayError::Timeout(RELAY_UP));
		let hint = relay::diag::hint(&error);
		tracing::warn!(relay = %url, error = %error, "relay link not up: {hint}");
		errln!(
			"tern remote serve: relay {url}: {error}; {hint} (clients by endpoint id cannot reach \
			 this host until the link is up)"
		);
	}
}

/// Hands each connection `endpoint` accepts, directly or through the
/// relay, to [`handle`], refusing rate-limited sources ([`Gate::accept`]).
/// With `direct` (the endpoint's direct paths), a logged-in client's
/// connection moves to a direct path once one answers.
async fn accept_loop(server: Arc<Server>, endpoint: Endpoint, direct: Option<Direct>) {
	server
		.gate
		.accept(&endpoint, |arriving| session(&server, direct.as_ref(), arriving))
		.await;
}

/// Hands each connection the iroh `endpoint` accepts (from clients
/// released before the Stencil relay) to [`handle`], refusing blocked
/// sources ([`Gate::accept_iroh`]). iroh moves its connections between
/// paths itself.
async fn accept_iroh(server: Arc<Server>, endpoint: stencil_net::legacy::Endpoint) {
	server
		.gate
		.accept_iroh(&endpoint, |arriving| session(&server, None, arriving))
		.await;
}

/// Serves `arriving` ([`handle`]) on a task of its own, in its
/// `remote_session` span.
fn session(server: &Arc<Server>, direct: Option<&Direct>, arriving: Arriving) {
	let span = tracing::debug_span!("remote_session", peer = %arriving.peer());
	let handled = handle(Arc::clone(server), direct.cloned(), arriving);
	tokio::spawn(tracing::Instrument::instrument(handled, span));
}

/// Logs each move of a logged-in client's connection between paths, as its
/// [`Conn::path`] reports it: `now direct (ADDR, rtt N ms)` when a direct
/// path takes it, `back on the relay` when that path falls silent.
fn log_moves(peer: &PeerAddr, conn: &Conn) {
	let (peer, mut changes) = (*peer, conn.path_changes());
	tokio::spawn(async move {
		while changes.changed().await.is_ok() {
			let active = *changes.borrow_and_update();
			let message = match (active.kind, active.addr) {
				(PathKind::Direct, Some(addr)) => {
					let rtt = active
						.rtt
						.map_or_default(|rtt| format!(", rtt {} ms", rtt.as_millis()));
					format!("now direct ({addr}{rtt})")
				},
				(PathKind::Direct, None) => String::from("now direct"),
				(PathKind::Relayed, _) => String::from("back on the relay"),
			};
			log(&peer, &message);
		}
	});
}

/// What [`gate::bind_dual_stack`] failing to bind `listen` (`None`:
/// [`DEFAULT_PORT`] of every address) with `error` says: the UDP port it
/// tried, and for one in use what to do.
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
fn log(peer: &PeerAddr, message: &str) {
	let peer = sanitize(&peer.to_string());
	let message: String = message
		.chars()
		.map(|c| if c.is_control() { '?' } else { c })
		.collect();
	tracing::info!(peer, "{message}");
	errln!("tern remote serve: {peer}: {message}");
}

/// Serves one connection from handshake to goodbye.
async fn handle(server: Arc<Server>, direct: Option<Direct>, arriving: Arriving) {
	let Ok(Admitted { conn, peer, mut send, recv, authed }) = preauth(&server, arriving).await
	else {
		return;
	};
	server.gate.succeeded(&peer);
	log(&peer, &format!("{} logged in", authed.identity.acting()));
	// Logged in: the connection may move to a direct path, and this host
	// advertises its candidates to the client (never before).
	let conn = match &direct {
		Some(direct) => {
			let conn = direct.accepted(&conn);
			conn.advertise_direct();
			log_moves(&peer, &conn);
			conn
		},
		None => conn,
	};
	let _live = server.gate.track(&conn);
	if authed.update {
		let mut recv = recv;
		let outcome = update_service(&server, &peer, authed.identity, &mut send, &mut recv).await;
		match outcome {
			Ok(Some(exe)) => {
				// The client hangs up once it has the news.
				let _ =
					tokio::time::timeout(UPDATE_GOODBYE, read_frame(&mut recv, proto::MAX_AUTH_FRAME))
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
	let forward = server.forward();
	let accepted = ServerMsg::Accepted {
		identity: authed.identity.clone(),
		compress: authed.codec,
		service:  Some(server.service(forward != Forward::Off)),
	};
	if proto::write_msg(&mut send, &accepted).await.is_ok() {
		let streams = Streams { codec: authed.codec, forward };
		let outcome =
			proxy(&conn, send, recv, attached.daemon, authed.identity, authed.greeting, streams).await;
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
/// update it asks for as the service takes one ([`Takes`]: the build it
/// sends, or for the system service the newest one fetched with the token
/// it lends) and installs it, sending the download's progress and the
/// outcome. `Some` executable to start in this one's stead once installed.
///
/// # Errors
/// The stream failed, the client sent something else, or sent nothing in
/// time.
async fn update_service(
	server: &Server,
	peer: &PeerAddr,
	identity: Identity,
	send: &mut SendStream,
	recv: &mut RecvStream,
) -> io::Result<Option<PathBuf>> {
	let accepted =
		ServerMsg::Accepted { identity, compress: Codec::None, service: Some(server.service(false)) };
	proto::write_msg(send, &accepted).await?;
	let asked = match tokio::time::timeout(UPDATE_WAIT, proto::read_client(recv)).await {
		Ok(Ok(asked @ (ClientMsg::Update(_) | ClientMsg::Fetch { .. }))) => asked,
		Ok(Ok(_)) => {
			return Err(io::Error::new(io::ErrorKind::InvalidData, "sent something but an update"));
		},
		// It only asked what the service is, and hung up.
		Ok(Err(_)) => return Ok(None),
		Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "no update in time")),
	};
	let refuse = |why: &str| ServerMsg::Updated(Err(why.to_owned()));
	let Some(takes) = server.takes.clone() else {
		let why =
			"This service can't update itself: it isn't a packaged Tern in a folder it may write.";
		proto::write_msg(send, &refuse(why)).await?;
		return Ok(None);
	};
	let wanted = match takes.wanted(asked) {
		Ok(wanted) => wanted,
		Err(why) => {
			proto::write_msg(send, &refuse(why)).await?;
			return Ok(None);
		},
	};
	if server.restart.busy.swap(true, Ordering::AcqRel) {
		proto::write_msg(send, &refuse("Another update of this host is under way.")).await?;
		return Ok(None);
	}
	log(peer, &match &wanted {
		Wanted::Build(build) => format!(
			"asked to update to Tern {} ({})",
			sanitize(&build.version),
			sanitize(crate::short_commit(&build.commit))
		),
		Wanted::Newest(_) => String::from("asked to update to the newest build"),
	});
	let (tx, mut progress) = mpsc::unbounded_channel();
	let installing = takes.install().clone();
	let worker = tokio::task::spawn_blocking(move || {
		let mut report = |downloaded, size| {
			let _ = tx.send((downloaded, size));
		};
		match wanted {
			Wanted::Build(build) => {
				update::over_link(build, &installing, crate::commit(), &mut report)
			},
			Wanted::Newest(token) => update::fetched(&token, &installing, &mut report),
		}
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
	Ok(installed.then(|| takes.install().exe().to_path_buf()))
}

/// An authenticated connection, its control stream and who it is.
struct Admitted {
	/// The connection.
	conn:   Conn,
	/// Whom it is from.
	peer:   PeerAddr,
	/// The control stream's sending half.
	send:   SendStream,
	/// Its receiving half.
	recv:   RecvStream,
	/// Who authenticated.
	authed: Authed,
}

/// The pre-authentication part of [`handle`], which the [`Gate`] bounds as
/// a whole ([`Gate::preauth`]): a handshake slot, the handshake, the
/// control stream, [`authenticate`], and on failure the logged decision
/// and the delayed denial ([`sign_in`]). `Err` with the decision, or
/// `None` when the connection closed or was dropped before there was one.
async fn preauth(
	server: &Arc<Server>,
	arriving: Arriving,
) -> Result<Admitted, Option<Box<Denial>>> {
	let span = tracing::debug_span!("remote_preauth");
	let admitted = tracing::Instrument::instrument(
		server
			.gate
			.preauth(arriving, |conn, peer| sign_in(server, conn, peer)),
		span.clone(),
	)
	.await;
	match admitted {
		Ok(gate::Admitted { conn, peer, value: (send, recv, authed) }) => {
			Ok(Admitted { conn, peer, send, recv, authed })
		},
		Err(PreAuthError::Refused) => Err(None),
		Err(PreAuthError::Handshake { peer, error }) => {
			span.in_scope(|| log(&peer, &format!("handshake failed: {error}")));
			Err(None)
		},
		Err(PreAuthError::Auth(denial)) => Err(denial),
		Err(PreAuthError::TimedOut { peer }) => {
			log(&peer, "dropped: not authenticated in time");
			Err(None)
		},
	}
}

/// Authenticates `conn` from `peer` once the gate's handshake is done:
/// takes the control stream and runs [`authenticate`] on it; on failure counts
/// it, logs the decision and sends the delayed denial (`Err` with the
/// decision, or `None` when the connection closed before there was one).
async fn sign_in(
	server: &Arc<Server>,
	conn: Conn,
	peer: PeerAddr,
) -> Result<(SendStream, RecvStream, Authed), Option<Box<Denial>>> {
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
		Ok(authed) => Ok((send, recv, authed)),
		Err(cause) => {
			server.gate.failed(&peer);
			let denial = Denial { transport: peer.transport(), attempt, cause };
			log(&peer, &denial.to_string());
			// Whatever the cause, the peer hears the same words after the
			// same delay.
			tokio::time::sleep(server.gate.deny_delay()).await;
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
	/// The daemon's hello its hello carried ([`ClientMsg::Hello`]'s
	/// `greeting`): the first frame the session gets.
	greeting: Option<Bytes>,
	/// What the session's replies go in: the codec picked among those its
	/// hello offered ([`Codec::None`] for an update).
	codec:    Codec,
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
	peer: &PeerAddr,
	send: &mut SendStream,
	recv: &mut RecvStream,
	attempt: &mut Attempt,
) -> Result<Authed, Cause> {
	let io = |e: io::Error| Cause::Handshake(e.to_string());
	let ClientMsg::Hello {
		version,
		user,
		tailscale,
		keys,
		prior,
		update,
		pair,
		proof: ahead,
		compress,
		greeting,
	} = proto::read_client(recv).await.map_err(io)?
	else {
		return Err(Cause::Handshake(String::from("did not start with hello")));
	};
	let codec = if update {
		Codec::None
	} else {
		Codec::pick(&compress)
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
	// can be spoofed from anywhere, Cloudflare Mesh included; relayed peers
	// never count).
	let tailnet = match *peer {
		PeerAddr::Udp { remote, local }
			if tailscale
				&& !peer.relayed()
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
				let target = asked.or_else(|| {
					accounts.default_user(&rules, policy::Method::Tailscale, &who.principal)
				});
				let admitted = target.map(|u| {
					let admitted = accounts.admit(&rules, policy::Method::Tailscale, &who.principal, &u);
					(admitted, u)
				});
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
						return Ok(Authed {
							identity: Identity::chain(prior, hop),
							account,
							update,
							greeting,
							codec,
						});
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
	let asked = user.clone();
	let (checks, chosen, keys) = tokio::task::spawn_blocking(move || {
		let (checks, chosen) = choose_key(served.accounts(), &policy, asked.as_deref(), &keys);
		(checks, chosen, keys)
	})
	.await
	.map_err(|e| Cause::Handshake(e.to_string()))?;
	attempt.keys = checks;
	let Some(Chosen { index, key, account, authorized }) = chosen else {
		return Err(Cause::NoKey);
	};
	// The bound login (`profile::BOUND`): the hello's proof is the first
	// key's, signed over this connection's exporter; any other key chosen
	// is challenged as before.
	let (domain, message, signature) = match ahead {
		Some(signature) if index == 0 => {
			let exporter = tls::exporter(conn, &profile::BOUND).map_err(io)?;
			let message =
				profile::bound_transcript(&exporter, user.as_deref().unwrap_or_default(), &keys[0]);
			(&profile::BOUND, message, signature)
		},
		_ => {
			let mut nonce = [0; 32];
			getrandom::fill(&mut nonce).map_err(|e| Cause::Handshake(e.to_string()))?;
			let challenge = ServerMsg::Challenge {
				nonce,
				key: u32::try_from(index).unwrap_or(u32::MAX),
				user: account.name.clone(),
			};
			proto::write_msg(send, &challenge).await.map_err(io)?;
			let ClientMsg::Proof { signature } = proto::read_client(recv).await.map_err(io)? else {
				return Err(Cause::Handshake(String::from(
					"answered the challenge with something else",
				)));
			};
			let exporter = tls::exporter(conn, &profile::DOMAIN).map_err(io)?;
			let message = proof::ssh::transcript(
				&profile::DOMAIN,
				&exporter,
				&nonce,
				&account.name,
				&keys[index],
			);
			(&profile::DOMAIN, message, signature)
		},
	};
	let verified = proof::ssh::verify(domain, &key, &authorized, &signature, &message);
	verified.map_err(|why| Cause::Proof {
		fingerprint: proof::ssh::fingerprint(&key),
		why:         why.to_string(),
	})?;
	let principal = proof::ssh::principal(&key);
	let hop = Hop::new(&principal, Method::SshKey, &from, &server.host, &account.name);
	Ok(Authed { identity: Identity::chain(prior, hop), account, update, greeting, codec })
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
				key = %proof::ssh::fingerprint(&key),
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
	/// Every entry of the account's `authorized_keys` that counts.
	authorized: Vec<AuthorizedKey>,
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
			checker.check(&proof::ssh::fingerprint(&key), Some(key.algorithm().to_owned()));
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
	/// How the peer came (`UDP`, `relay`).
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
						.check(&proof::ssh::fingerprint(&key), Some(key.algorithm().to_owned()))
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
	/// The entries it lists with their keys' fingerprints, or why it does
	/// not count.
	keys:    Result<Vec<(String, AuthorizedKey)>, String>,
}

impl<'a> Checker<'a> {
	/// A checker for keys wanting to act as `user` under `policy`.
	const fn new(accounts: Accounts<'a>, policy: &'a Policy, user: Option<&'a str>) -> Self {
		Self { accounts, policy, user, targets: Vec::new() }
	}

	/// What the key with `fingerprint` (and `algorithm`, when known; else
	/// the `authorized_keys` line listing it says) may do; when it may log
	/// in, the account and every entry of its `authorized_keys` that counts.
	fn check(
		&mut self,
		fingerprint: &str,
		algorithm: Option<String>,
	) -> (KeyCheck, Option<(Account, Vec<AuthorizedKey>)>) {
		let policy = self.policy;
		let named = self.user.map(str::to_owned).or_else(|| {
			self
				.accounts
				.default_user(policy, policy::Method::SshKey, fingerprint)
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
		let rule =
			admit_resolved(policy, policy::Method::SshKey, fingerprint, &found.account).is_ok();
		let (authorized, listed) = match &found.keys {
			Err(why) => (Authorized::Unreadable(why.clone()), None),
			Ok(keys) => match keys.iter().find(|(f, _)| f == fingerprint) {
				Some((_, entry)) => (Authorized::Listed, Some(entry.key.algorithm().to_owned())),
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
			keys: accounts.authorized_keys(&account).map(|entries| {
				entries
					.into_iter()
					.map(|e| (proof::ssh::fingerprint(&e.key), e))
					.collect()
			}),
			account,
		});
		self
			.targets
			.push_mut(Target { user: user.to_owned(), found })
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
			Mode::System { access, .. } => access::load(access).map(|(policy, _)| policy),
		}
	}

	/// Whether this connection's login needs PAM, as system mode's policy
	/// file says (a user service logs nobody in).
	#[cfg(unix)]
	fn pam(&self) -> Result<Pam, String> {
		match &self.mode {
			Mode::User { .. } => Ok(Pam::default()),
			Mode::System { access, .. } => access::load(access).map(|(_, switches)| switches.pam),
		}
	}

	/// Where the service connects for this connection's login, as the
	/// policy says (system mode's file read afresh, as for the login; one
	/// that cannot be read forwards nothing).
	fn forward(&self) -> Forward {
		match &self.mode {
			Mode::User { forward, .. } => *forward,
			#[cfg(unix)]
			Mode::System { access, .. } => match access::load(access) {
				Ok((_, switches)) => switches.forward,
				Err(error) => {
					tracing::warn!(error = %error, "cannot read the access policy; forwarding nothing");
					Forward::Off
				},
			},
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
	fn default_user(
		self,
		policy: &Policy,
		method: policy::Method,
		principal: &str,
	) -> Option<String> {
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
		method: policy::Method,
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

	/// The `authorized_keys` entries whose keys may log in as `account`, or
	/// why the file does not count.
	#[cfg_attr(
		windows,
		expect(
			unused_variables,
			clippy::unnecessary_wraps,
			reason = "only system mode looks in the home, and may refuse what it finds"
		)
	)]
	fn authorized_keys(self, account: &Account) -> Result<Vec<AuthorizedKey>, String> {
		match self {
			Self::Served { authorized, .. } => Ok(proof::ssh::authorized_keys(authorized)),
			#[cfg(unix)]
			Self::System => owned_authorized_keys(&account.home, account.uid)
				.map(|text| proof::ssh::parse_authorized_keys(&text)),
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
	method: policy::Method,
	principal: &str,
	account: &Account,
) -> Result<(), Refusal> {
	#[cfg(unix)]
	let privilege = Privilege::of(account.uid);
	// A Windows service serves its own account, never root.
	#[cfg(windows)]
	let privilege = Privilege::User;
	policy
		.allows(method, principal, &account.name, privilege)
		.ok_or(Refusal::NoRule)
}

/// Opens `name` (relative to `dir` when given) with `flags` and checks the
/// opened file: owned by `uid` or root, writable by nobody else (a group
/// of `uid`'s alone counts as nobody, as for Debian's sshd: see
/// [`stencil_os::strict`]).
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

/// This user's session daemon (user mode): found, or started, unless its
/// user stopped it at the machine (`daemon::held_refusal`): the client
/// then hears that its sessions were stopped there.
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
	if let Some(why) = crate::daemon::held_refusal(&socket, &identity::hostname()) {
		return Err(io::Error::other(why));
	}
	// What the daemon would refuse to start in, said here rather than as
	// its socket missing.
	#[cfg(unix)]
	if let Some(dir) = socket.parent().filter(|d| !d.is_empty()) {
		crate::daemon::transport::prepare_dir(dir)?;
	}
	crate::daemon::client::start_daemon(&std::env::current_exe()?, &socket)?;
	let deadline = Instant::now() + STARTUP;
	loop {
		match connect_daemon(&socket).await {
			Ok(daemon) => return Ok(daemon),
			Err(error) if Instant::now() >= deadline => {
				let log =
					stencil_trace::log_dir().map_or_default(|dir| format!(" in {}", dir.display()));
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
async fn login_session(server: &Server, authed: &Authed, peer: &PeerAddr) -> io::Result<Attached> {
	let (user, uid) = (authed.account.name.clone(), authed.account.uid);
	let identity = authed.identity.to_env();
	let from = peer.origin();
	let pam = server.pam().map_err(io::Error::other)?;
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
	unsafe { command.pre_exec(stencil_os::open_files::restore) };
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

/// A reply stream's writer: the frames for it, and its send priority.
struct Lane {
	/// Frames to write, in order.
	frames:   Outbox,
	/// Its priority, which changes as its pane comes on screen or leaves it
	/// ([`Lanes::show`]).
	priority: watch::Sender<i32>,
}

/// The reply streams of one connection besides control.
#[derive(Default)]
struct Lanes {
	/// Each stream's writer, by what it carries.
	open:    HashMap<Route, Lane>,
	/// Screen sharing sessions the client closed: what they still report is
	/// dropped rather than opening their stream again (a client never reuses
	/// a session id).
	closed:  HashSet<u64>,
	/// Whether pages travel independently of the pane's stream. Older
	/// handshake snapshots and metered checkpoints order pages with the pane.
	history: bool,
	/// The panes the client shows ([`Request::Shown`]): their streams go
	/// ahead of the other panes'. None until it says (a client before
	/// [`wire::PULL_LEVEL`] never does).
	shown:   HashSet<u64>,
}

impl Lanes {
	/// Notes the protocol level `version` of the client's hello.
	fn greeted(&mut self, version: u32) {
		// In-place checkpoints replace a mirror's history. Use the same
		// ordered stream for their pages so an earlier page cannot overtake
		// its replacement checkpoint.
		self.history = (wire::LATE_SNAPSHOTS..wire::CREDIT_LEVEL).contains(&version);
	}

	/// The stream `route` takes to this client: an older client's
	/// scrollback rides its pane's stream, behind the pane's screens.
	const fn lane(&self, route: Route) -> Route {
		match route {
			Route::History(pane) if !self.history => Route::Pane(pane),
			route => route,
		}
	}

	/// The send priority of the stream for `route` (as [`Self::lane`]
	/// maps it): screen sharing and the shown panes' streams with control,
	/// the other panes' below them, scrollback last.
	fn priority(&self, route: Route) -> i32 {
		match route {
			Route::Screen(_) => FRONT_PRIORITY,
			Route::Pane(pane) if self.shown.contains(&pane) => FRONT_PRIORITY,
			Route::Pane(_) => PANE_PRIORITY,
			Route::History(_) => HISTORY_PRIORITY,
		}
	}

	/// Notes that the client shows `panes` now: the open streams of the
	/// panes that came on screen or left it change priority.
	fn show(&mut self, panes: &[u64]) {
		let was = std::mem::replace(&mut self.shown, panes.iter().copied().collect());
		for (&route, lane) in &self.open {
			if let Route::Pane(pane) = route
				&& was.contains(&pane) != self.shown.contains(&pane)
			{
				lane.priority.send_replace(self.priority(route));
			}
		}
	}
}

/// How a session's streams beside control go, as its login was accepted.
#[derive(Clone, Copy, Debug)]
struct Streams {
	/// The codec of the replies.
	codec:   Codec,
	/// Where the tunnel streams the client opens may connect.
	forward: Forward,
}

/// Relays between the client and its daemon until either leaves: requests
/// up the control stream (the hello stamped with the verified identity),
/// replies down in `streams.codec` — each pane's, each pane's scrollback
/// and each screen sharing session's on its own stream, the rest on
/// control — and serves the tunnel streams the client opens as
/// `streams.forward` allows ([`tunnel`]).
async fn proxy(
	conn: &Conn,
	send: SendStream,
	recv: RecvStream,
	daemon: AsyncClientStream,
	identity: Identity,
	greeting: Option<Bytes>,
	streams: Streams,
) -> io::Result<()> {
	let Streams { codec, forward } = streams;
	#[cfg(unix)]
	let (from_daemon, to_daemon) = daemon.into_split();
	#[cfg(windows)]
	let (from_daemon, to_daemon) = tokio::io::split(daemon);
	let lanes = Mutex::new(Lanes::default());
	let tally = Arc::new(Tally::default());
	let writers = Writers::new(Budget::default(), codec, Arc::clone(&tally));
	let outcome = tokio::select! {
		result = upstream(recv, greeting, to_daemon, identity, &lanes) => result,
		result = downstream(conn, send, from_daemon, &lanes, writers) => result,
		result = tunnel::accept(conn, forward) => result,
	};
	tracing::debug!(
		stats = %conn.link_stats(),
		sent = %tally,
		?codec,
		"remote session ended"
	);
	outcome
}

/// Client requests to the daemon, `greeting` (the hello the client's
/// login carried) first; a screen sharing session's close also finishes
/// its stream (once what is queued on it went out).
#[tracing::instrument(level = "trace", skip_all, name = "remote_upstream")]
async fn upstream(
	mut recv: RecvStream,
	mut greeting: Option<Bytes>,
	mut to_daemon: impl AsyncWrite + Unpin,
	identity: Identity,
	lanes: &Mutex<Lanes>,
) -> io::Result<()> {
	let mut greeted = false;
	loop {
		let payload = match greeting.take() {
			Some(frame) => frame,
			None => Bytes::from(read_frame(&mut recv, wire::MAX_FRAME).await?),
		};
		// A newer protocol's request decodes to nothing here and passes
		// as it is: the daemon decides what it is.
		let request = Request::decode(payload.clone()).ok();
		let payload = stamp(payload, request.as_ref(), &identity, &mut greeted)?;
		// Before the hello reaches the daemon, so before any reply to it.
		match &request {
			Some(Request::Hello { version, .. }) => lanes.lock().greeted(*version),
			// It passes all the same: the daemon notes what its windows show.
			Some(Request::Shown { panes }) => lanes.lock().show(panes),
			_ => {},
		}
		if let Some(id) = request.as_ref().and_then(Request::closes_screen) {
			let mut lanes = lanes.lock();
			lanes.closed.insert(id);
			// The writer finishes the stream when its sender drops.
			lanes.open.remove(&Route::Screen(id));
		}
		write_frame(&mut to_daemon, &payload).await?;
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

/// Daemon replies to the client's streams. A full lane ends the connection
/// rather than delivering a later frame after a missing one.
#[tracing::instrument(level = "trace", skip_all, name = "remote_downstream")]
async fn downstream(
	conn: &Conn,
	send: SendStream,
	mut from_daemon: impl AsyncRead + Unpin,
	lanes: &Mutex<Lanes>,
	mut writers: Writers,
) -> io::Result<()> {
	let control = writers.spawn(async move { Ok(send) }, FRONT_PRIORITY);
	loop {
		let payload = match read_frame(&mut from_daemon, wire::MAX_FRAME).await {
			Ok(payload) => Bytes::from(payload),
			Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
			Err(error) => return Err(error),
		};
		// A reply this build cannot read goes down control: the client
		// decides what it is.
		let Some(route) = Reply::decode(payload.clone()).ok().and_then(|r| r.route()) else {
			control.frames.send(payload).map_err(io::Error::other)?;
			continue;
		};
		let mut lanes = lanes.lock();
		let route = lanes.lane(route);
		if let Route::Screen(id) = route
			&& lanes.closed.contains(&id)
		{
			continue;
		}
		let priority = lanes.priority(route);
		let lane = lanes.open.entry(route).or_insert_with(|| {
			let (Route::Pane(id) | Route::History(id) | Route::Screen(id)) = route;
			let conn = conn.clone();
			let open = async move {
				let mut stream = conn.open_uni().await.map_err(io::Error::other)?;
				// The header is raw: the codec starts behind it.
				stream
					.write_all(&id.to_le_bytes())
					.await
					.map_err(io::Error::other)?;
				Ok(stream)
			};
			writers.spawn(open, priority)
		});
		match lane.frames.send(payload) {
			// A stream the client stopped only loses its own replies.
			Ok(()) | Err(SendError::Closed) => {},
			Err(full @ SendError::Full) => return Err(io::Error::other(full)),
		}
	}

	// The daemon can close immediately after a final reply. Finish the
	// streams before proxy closes QUIC, but don't keep a dead session open
	// indefinitely for a peer that stopped reading.
	drop(control);
	lanes.lock().open.clear();
	let _ = tokio::time::timeout(Duration::from_secs(1), async {
		while writers.jobs.join_next().await.is_some() {}
	})
	.await;
	Ok(())
}

/// All the reply writers of one viewer, including control. Dropping this
/// set aborts even writers still opening streams or draining closed lanes.
struct Writers {
	/// Shared by every lane, including the frame each is writing.
	budget: Budget,
	/// Writer tasks, scoped to this viewer.
	jobs:   JoinSet<()>,
	/// The negotiated codec, with a separate compressor for each stream.
	codec:  Codec,
	/// Bytes written by this connection.
	tally:  Arc<Tally>,
}

impl Writers {
	/// One attachment's writers; no other viewer spends this budget.
	fn new(budget: Budget, codec: Codec, tally: Arc<Tally>) -> Self {
		Self { budget, jobs: JoinSet::new(), codec, tally }
	}

	/// Starts a writer at `priority` for the stream `open` yields.
	fn spawn(
		&mut self,
		open: impl Future<Output = io::Result<SendStream>> + Send + 'static,
		priority: i32,
	) -> Lane {
		// Don't retain finished tasks as screen sessions come and go.
		while self.jobs.try_join_next().is_some() {}
		let (frames, rx) = self.budget.channel();
		let (priority, mut asked) = watch::channel(priority);
		let codec = self.codec;
		let tally = Arc::clone(&self.tally);
		self.jobs.spawn(tracing::Instrument::instrument(
			async move {
				let written: io::Result<()> = async {
					let mut stream = open.await?;
					let mut compressor = Compressor::new(codec)?;
					write_lane(&mut stream, &rx, &mut asked, &mut compressor, &tally).await?;
					stream.finish().map_err(io::Error::other)?;
					// A QUIC connection close discards unacknowledged replies.
					let _ = stream.stopped().await;
					Ok(())
				}
				.await;
				if let Err(error) = written {
					tracing::debug!(kind = ?error.kind(), "remote reply writer ended");
				}
			},
			tracing::trace_span!("remote_writer"),
		));
		Lane { frames, priority }
	}
}

/// Writes the frames `rx` brings to `stream` until its lane closes, giving
/// the stream the priority `asked` says whenever it changes (mid-frame
/// too).
async fn write_lane(
	stream: &mut SendStream,
	rx: &Inbox,
	asked: &mut watch::Receiver<i32>,
	compressor: &mut Compressor,
	tally: &Tally,
) -> io::Result<()> {
	let _ = stream.set_priority(*asked.borrow_and_update());
	loop {
		tokio::select! {
			biased;
			Ok(()) = asked.changed() => {
				let _ = stream.set_priority(*asked.borrow_and_update());
			},
			frame = rx.recv_async() => {
				let Ok(frame) = frame else {
					return Ok(());
				};
				let payload = frame.bytes.len() + 4;
				// Move the bytes, not the charge: it lives through the last chunk's write.
				let mut wire = compressor.frame(frame.bytes.into_bytes())?;
				tally.add(wire.bytes() as u64, payload as u64);
				let mut chunks = wire.chunks();
				while !chunks.is_empty() {
					tokio::select! {
						biased;
						Ok(()) = asked.changed() => {
							let _ = stream.set_priority(*asked.borrow_and_update());
						},
						written = stream.write_many_chunks(&mut chunks) => {
							written.map_err(io::Error::other)?;
						},
					}
				}
			},
		}
	}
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
		// Stencil's relay, through the environment's proxy, unless told
		// otherwise.
		let stencil = parsed.relay.relay.expect("a relay");
		assert_eq!(stencil.url.as_str(), "https://my.omp.sh/");
		assert!(stencil.ca.is_none());
		assert_eq!(parsed.relay.proxy, stencil_net::infra::ProxyMode::Environment);
		let own = parse(&args(&["--relay", "https://relay.example:8443"])).expect("parses");
		let own = own.relay.relay.expect("a relay");
		assert_eq!(own.url.as_str(), "https://relay.example:8443/");
		assert!(own.ca.is_none());
		assert!(
			parse(&args(&["--relay", "none"]))
				.expect("parses")
				.relay
				.relay
				.is_none()
		);
		assert!(parse(&args(&["--relay", "not a url"])).is_err());
		// The flags of the transport the relay replaced are unknown now.
		for gone in ["--pkarr", "--no-iroh"] {
			assert_eq!(parse(&args(&[gone, "none"])).err(), Some(format!("unknown argument {gone}")));
		}
		// `--relay-ca` pins a certificate, DER or PEM, for the relay.
		use stencil_encoding::base64::{Engine as _, STANDARD};
		let dir = tempfile::tempdir().expect("tempdir");
		NodeKey::load_or_create(dir.path(), KeyFiles::TERN).expect("a key and its certificate");
		let der_path = dir.path().join(KeyFiles::TERN.cert);
		let der = std::fs::read(&der_path).expect("the certificate");
		let body = STANDARD.encode(&der);
		let lines: Vec<&str> = body
			.as_bytes()
			.chunks(64)
			.map(|line| std::str::from_utf8(line).expect("base64"))
			.collect();
		let pem_path = dir.path().join("relay.pem");
		let pem =
			format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"));
		std::fs::write(&pem_path, pem).expect("write the PEM");
		let junk_path = dir.path().join("junk.der");
		std::fs::write(&junk_path, [0x30, 0x03, 0x02, 0x01, 0x00]).expect("write the junk");
		let with = |relay: &str, file: &Path| {
			parse(&args(&["--relay", relay, "--relay-ca", file.to_str().expect("UTF-8")]))
		};
		for file in [&der_path, &pem_path] {
			let target = with("https://127.0.0.1:4443", file)
				.expect("parses")
				.relay
				.relay
				.expect("a relay");
			assert_eq!(target.url.as_str(), "https://127.0.0.1:4443/");
			assert_eq!(target.ca.as_deref(), Some(der.as_slice()));
		}
		assert!(with("https://127.0.0.1:4443", &junk_path).is_err());
		assert!(with("https://127.0.0.1:4443", &dir.path().join("missing")).is_err());
		// A certificate for no relay is a mistake.
		assert!(with("none", &der_path).is_err());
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
		let me = stencil_sys::user::uid();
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
		// (stencil_os::strict tests the rule; which group a temporary folder
		// gets depends on the system).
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
		if !stencil_sys::user::is_root() {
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
		if stencil_sys::user::is_root() {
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
		let (wildcard, _) =
			Policy::parse("[[allow]]\nidentity = \"*\"\nusers = [\"*\"]\n").expect("parses");
		let key = |policy: &Policy, user: &str, answered: Option<Account>| {
			let account = resolved(user, answered)?;
			admit_resolved(policy, policy::Method::SshKey, "SHA256:k", &account).map(|()| account)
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
		let (explicit, _) =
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

	/// Control, screen sharing and the shown panes go first, the other
	/// panes next, scrollback last; a pane's open stream moves as it comes
	/// on screen and leaves it, the others' stay where they are.
	#[test]
	fn the_shown_panes_streams_go_ahead_of_the_others_and_scrollback_last() {
		let mut lanes = Lanes::default();
		lanes.greeted(wire::PULL_LEVEL);
		let mut asked = Vec::new();
		for route in [Route::Pane(1), Route::Pane(2), Route::History(1), Route::Screen(9)] {
			let (priority, rx) = watch::channel(lanes.priority(route));
			let (frames, _) = Budget::default().channel();
			lanes.open.insert(route, Lane { frames, priority });
			asked.push(rx);
		}
		let now =
			|asked: &[watch::Receiver<i32>]| asked.iter().map(|rx| *rx.borrow()).collect::<Vec<_>>();
		// Before the client says what it shows (one before the pull level
		// never does), every pane is behind control.
		assert_eq!(now(&asked), [PANE_PRIORITY, PANE_PRIORITY, HISTORY_PRIORITY, FRONT_PRIORITY]);
		lanes.show(&[2]);
		assert_eq!(now(&asked), [PANE_PRIORITY, FRONT_PRIORITY, HISTORY_PRIORITY, FRONT_PRIORITY]);
		assert!(asked[1].has_changed().expect("open"), "an open stream moves at once");
		assert!(!asked[0].has_changed().expect("open"), "an unmoved one is left alone");
		lanes.show(&[1, 3]);
		assert_eq!(now(&asked), [FRONT_PRIORITY, PANE_PRIORITY, HISTORY_PRIORITY, FRONT_PRIORITY]);
		assert_eq!(lanes.priority(Route::Pane(3)), FRONT_PRIORITY, "a stream yet to open");
		assert_eq!(lanes.priority(Route::History(3)), HISTORY_PRIORITY, "scrollback stays last");
		lanes.show(&[]);
		assert_eq!(now(&asked), [PANE_PRIORITY, PANE_PRIORITY, HISTORY_PRIORITY, FRONT_PRIORITY]);
	}

	/// The same two frames fit separately, but not together. Either send
	/// path must end the attachment if the other spent its headroom first.
	#[tokio::test(flavor = "current_thread")]
	async fn control_and_pane_backlogs_share_one_remote_attachment_limit() {
		let dir = tempfile::tempdir().expect("tmp");
		let host = NodeKey::load_or_create(dir.path(), KeyFiles::TERN).expect("host key");
		let bind = SocketAddr::from(([127, 0, 0, 1], 0));
		let config = tls::server_config(&host, &profile::tls(IDLE, true)).expect("config");
		let endpoint = Endpoint::server(config, bind).expect("bind");
		let client = Endpoint::client(bind).expect("client");
		let accept = async {
			Conn::from(
				endpoint
					.accept()
					.await
					.expect("connection")
					.await
					.expect("handshake"),
			)
		};
		let (conn, peer) = tokio::join!(
			accept,
			dial(&client, host.fingerprint(), endpoint.local_addr().expect("addr")),
		);
		let stream = || async {
			let (mut request, recv) = peer.open_bi().await.expect("control");
			request.write_all(b"!").await.expect("opens the stream");
			let (send, _request) = conn.accept_bi().await.expect("control");
			(send, recv)
		};
		let pane =
			Reply::Output { pane: 7, bytes: Bytes::from(vec![7; 320]), seq: 0, credit: 0 }.encode();
		let control = Reply::Error { id: 3, error: "x".repeat(320) }.encode();
		let writers = || Writers::new(Budget::new(512), Codec::None, Arc::default());

		// A daemon that closes right behind its last reply still gets it
		// through the writer and onto the peer's control stream.
		let mut daemon = Vec::new();
		write_frame(&mut daemon, &control).await.expect("frame");
		let (send, mut recv) = stream().await;
		let lanes = Mutex::default();
		let (ended, heard) = tokio::join!(
			downstream(&conn, send, &daemon[..], &lanes, writers()),
			read_frame(&mut recv, wire::MAX_FRAME),
		);
		ended.expect("orderly EOF");
		assert_eq!(heard.expect("final reply"), control);

		// Reading these frames from a slice doesn't yield to the writer:
		// they are pending together, independent of the machine's link.
		for (first, second) in [(&pane, &control), (&control, &pane)] {
			daemon.clear();
			write_frame(&mut daemon, first).await.expect("first");
			write_frame(&mut daemon, second).await.expect("second");
			let (send, _recv) = stream().await;
			let ended = downstream(&conn, send, &daemon[..], &Mutex::default(), writers())
				.await
				.expect_err("the attachment must end rather than skip a frame");
			assert!(matches!(
				ended
					.get_ref()
					.and_then(|cause| cause.downcast_ref::<SendError>()),
				Some(SendError::Full)
			));
		}
	}

	#[tokio::test(flavor = "current_thread")]
	async fn a_stopped_reply_lane_releases_its_backlog_for_other_streams() {
		let mut writers = Writers::new(Budget::new(512), Codec::None, Arc::default());
		let stopped = async { Err(io::ErrorKind::BrokenPipe.into()) };
		let lane = writers.spawn(stopped, PANE_PRIORITY);
		let frame = Bytes::from(vec![0; 400]);
		lane.frames.send(frame.clone()).expect("queued before stop");
		writers
			.jobs
			.join_next()
			.await
			.expect("writer")
			.expect("stopped");

		let (opening, canceled) = tokio::sync::oneshot::channel::<()>();
		let other = writers.spawn(
			async move {
				let _opening = opening;
				std::future::pending().await
			},
			FRONT_PRIORITY,
		);
		other
			.frames
			.send(frame.clone())
			.expect("the other stream still fits");
		assert!(matches!(lane.frames.send(frame.clone()), Err(SendError::Closed)));
		assert!(matches!(other.frames.send(frame), Err(SendError::Full)));
		drop(writers);
		assert!(
			tokio::time::timeout(Duration::from_secs(1), canceled)
				.await
				.expect("the attachment does not leave stream opens behind")
				.is_err()
		);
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
		use stencil_sshkey::{PrivateKey, Sshsig, sshsig_data};
		let dir = tempfile::tempdir().expect("tmp");
		let host = NodeKey::load_or_create(dir.path(), KeyFiles::TERN).expect("host key");
		let pinned = host.fingerprint().to_owned();
		let fresh = || PrivateKey::ed25519("").expect("key");
		let (listed, stranger) = (fresh(), fresh());
		let openssh = |key: &PrivateKey| key.public().to_openssh();
		let fingerprint = |key: &PrivateKey| proof::ssh::fingerprint(key.public());
		let authorized = dir.path().join("authorized_keys");
		std::fs::write(&authorized, openssh(&listed) + "\n").expect("authorized_keys");
		let me = Account::current().expect("an account");
		let rule = |identity: &str| {
			Policy::parse(&format!(
				"[[allow]]\nidentity = \"{identity}\"\nusers = [\"{}\"]\n",
				me.name
			))
			.expect("parses")
			.0
		};
		// A signature by the listed key, but over another transcript.
		let signature = listed
			.sign(&sshsig_data(profile::DOMAIN.sshsig_namespace, b"another connection"))
			.expect("signs");
		let forged =
			Sshsig::new(listed.public(), profile::DOMAIN.sshsig_namespace, signature).to_pem();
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
				tls::server_config(&host, &profile::tls(IDLE, true)).expect("config"),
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
						forward: Forward::Any,
					},
					host:    String::from("test"),
					gate:    Gate::new(GateOpts { max_pending: 1, ..GateOpts::default() }),
					whois:   Arc::new(Semaphore::new(1)),
					takes:   None,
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
					proof:     None,
					compress:  Vec::new(),
					greeting:  None,
				};
				let config =
					tls::client_config(vec![pinned.clone()], Arc::default(), &profile::tls(IDLE, true))
						.expect("client config");
				let serve = async {
					let incoming = endpoint.accept().await.expect("a connection");
					preauth(&server, Arriving::from(incoming)).await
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
		use stencil_net::pins::KnownHosts;

		use super::super::{
			HostSpec,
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
		let host =
			NodeKey::load_or_create(&dir.path().join("state"), KeyFiles::TERN).expect("host key");
		let key = stencil_sshkey::PrivateKey::ed25519("").expect("key");
		let key_file = dir.path().join("id_ed25519");
		std::fs::write(&key_file, key.to_openssh()).expect("key file");
		let authorized = dir.path().join("authorized_keys");
		let public = key.public().to_openssh();
		std::fs::write(&authorized, public + "\n").expect("authorized_keys");
		let me = Account::current().expect("an account");
		let policy =
			Policy::parse(&format!("[[allow]]\nidentity = \"*\"\nusers = [\"{}\"]\n", me.name))
				.expect("parses")
				.0;
		let server = Arc::new(Server {
			mode:    Mode::User {
				account: me.clone(),
				policy,
				authorized,
				state: dir.path().join("state"),
				forward: Forward::Any,
			},
			host:    String::from("test"),
			gate:    Gate::new(GateOpts { max_pending: 4, ..GateOpts::default() }),
			whois:   Arc::new(Semaphore::new(1)),
			takes:   Some(Takes::Build(install.clone())),
			restart: Restart::default(),
		});
		let (bound, addr) = flume::bounded(1);
		let served = Arc::clone(&server);
		let config = tls::server_config(&host, &profile::tls(IDLE, true)).expect("config");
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
					accept_loop(served, endpoint, None).await;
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
			bound: true,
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
		let installed =
			client::update_service(&spec, &options, &Build::from(&offer), "good", &mut |d, s| {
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

	/// The system service installs as root no build a client names: it takes
	/// only a token to fetch the newest build with, and a user's own service
	/// only the build its client resolved.
	#[cfg(unix)]
	#[test]
	fn the_system_service_installs_no_build_a_client_names() {
		let dir = tempfile::tempdir().expect("tmp");
		let (_, _, install) = crate::update::tests::package(dir.path(), "new");
		let named = || ClientMsg::Update(Build::default());
		let lent = || ClientMsg::Fetch { token: String::from("token") };
		let system = Takes::Newest(install.clone());
		assert!(system.wanted(named()).is_err());
		assert!(matches!(system.wanted(lent()), Ok(Wanted::Newest(token)) if token == "token"));
		let user = Takes::Build(install);
		assert!(matches!(user.wanted(named()), Ok(Wanted::Build(_))));
		assert!(user.wanted(lent()).is_err());
	}

	/// A user's own service in `dir` letting `listed` in, and its host key.
	fn letting_in(dir: &Path, listed: &proof::ssh::Credential) -> (Arc<Server>, NodeKey) {
		forwarding(dir, listed, Forward::Any)
	}

	/// [`letting_in`], connecting for its logins as `forward` allows.
	fn forwarding(
		dir: &Path,
		listed: &proof::ssh::Credential,
		forward: Forward,
	) -> (Arc<Server>, NodeKey) {
		let host = NodeKey::load_or_create(dir, KeyFiles::TERN).expect("host key");
		let authorized = dir.join("authorized_keys");
		std::fs::write(&authorized, listed.openssh() + "\n").expect("authorized_keys");
		let me = Account::current().expect("an account");
		let policy =
			Policy::parse(&format!("[[allow]]\nidentity = \"*\"\nusers = [\"{}\"]\n", me.name))
				.expect("parses")
				.0;
		let server = Arc::new(Server {
			mode:    Mode::User { account: me, policy, authorized, state: dir.to_path_buf(), forward },
			host:    String::from("test"),
			gate:    Gate::new(GateOpts { max_pending: 4, ..GateOpts::default() }),
			whois:   Arc::new(Semaphore::new(1)),
			takes:   None,
			restart: Restart::default(),
		});
		(server, host)
	}

	/// A client's connection to the service at `addr` whose key is
	/// `pinned`, offering the bound login.
	async fn dial(client: &Endpoint, pinned: &str, addr: SocketAddr) -> Conn {
		let config =
			tls::client_config(vec![pinned.to_owned()], Arc::default(), &profile::tls(IDLE, true))
				.expect("client config");
		let quic = client
			.connect_with(config, addr, "tern")
			.expect("connect")
			.await
			.expect("handshake");
		Conn::from(quic)
	}

	/// The bound proof `key` makes on `conn` for `user`.
	fn bound_proof(conn: &Conn, key: &proof::ssh::Credential, user: &str) -> String {
		let exporter = tls::exporter(conn, &profile::BOUND).expect("exporter");
		let message = profile::bound_transcript(&exporter, user, &key.openssh());
		key.sign(&profile::BOUND, &message).expect("signs")
	}

	/// A hello asking for `user` offering `keys`, with the bound `proof`
	/// and the daemon's hello `greeting`.
	fn bound_hello(
		user: &str,
		keys: &[&proof::ssh::Credential],
		proof: String,
		greeting: Option<Bytes>,
	) -> ClientMsg {
		ClientMsg::Hello {
			version: proto::VERSION,
			user: Some(user.to_owned()),
			tailscale: false,
			keys: keys.iter().map(|key| key.openssh()).collect(),
			prior: Vec::new(),
			update: false,
			pair: None,
			proof: Some(proof),
			compress: proto::Codec::offers(),
			greeting,
		}
	}

	/// The bound login: a hello carrying the first key's proof over its
	/// connection's exporter logs in with nothing more said, no challenge;
	/// the same proof replayed on another connection is refused.
	#[test]
	fn a_bound_proof_logs_in_at_once_and_only_on_its_own_connection() {
		let dir = tempfile::tempdir().expect("tmp");
		let listed =
			proof::ssh::Credential::from_key(stencil_sshkey::PrivateKey::ed25519("").expect("key"));
		let (server, host) = letting_in(dir.path(), &listed);
		let pinned = host.fingerprint().to_owned();
		let me = Account::current().expect("an account").name;
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("runtime");
		runtime.block_on(async {
			let endpoint = Endpoint::server(
				tls::server_config(&host, &profile::tls(IDLE, true)).expect("config"),
				SocketAddr::from(([127, 0, 0, 1], 0)),
			)
			.expect("bind");
			let addr = endpoint.local_addr().expect("addr");
			let client = Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).expect("client");
			let serve = async {
				let incoming = endpoint.accept().await.expect("a connection");
				preauth(&server, Arriving::from(incoming)).await
			};
			let ask = async {
				let conn = dial(&client, &pinned, addr).await;
				assert_eq!(conn.alpn().as_deref(), Some(profile::ALPN_BOUND));
				let proof = bound_proof(&conn, &listed, &me);
				let (mut send, recv) = conn.open_bi().await.expect("stream");
				let hello = bound_hello(&me, &[&listed], proof.clone(), None);
				proto::write_msg(&mut send, &hello).await.expect("hello");
				(conn, send, recv, proof)
			};
			let (served, (_first, _send, _recv, proof)) = tokio::join!(serve, ask);
			assert!(served.is_ok(), "logged in on the hello alone");

			let serve = async {
				let incoming = endpoint.accept().await.expect("a connection");
				preauth(&server, Arriving::from(incoming)).await
			};
			let replay = async {
				let conn = dial(&client, &pinned, addr).await;
				let (mut send, mut recv) = conn.open_bi().await.expect("stream");
				let hello = bound_hello(&me, &[&listed], proof, None);
				proto::write_msg(&mut send, &hello).await.expect("hello");
				proto::read_server(&mut recv).await.expect("an answer")
			};
			let (served, heard) = tokio::join!(serve, replay);
			let Err(Some(denial)) = served else {
				panic!("the replayed proof was not refused with a decision");
			};
			assert!(matches!(denial.cause, Cause::Proof { .. }), "{:?}", denial.cause);
			assert_eq!(heard, ServerMsg::Denied {
				reason: String::from(proto::DENIED),
				detail: String::new(),
			});
		});
	}

	/// A browser block's connection through the host: the page proxy on the
	/// client's machine takes a `CONNECT` carrying its credentials, the host
	/// connects to a TCP echo server on its loopback and bytes go round
	/// trip; a host whose policy forwards nothing says so in its
	/// acceptance and refuses with its reason, and a request without the
	/// proxy's credentials is asked for them.
	#[test]
	fn a_page_proxy_tunnels_to_a_tcp_server_through_the_host_as_its_policy_allows() {
		use std::net::Ipv4Addr;

		use stencil_encoding::base64::{Engine as _, STANDARD};
		use tokio::{
			io::{AsyncReadExt as _, AsyncWriteExt as _},
			net::{TcpListener, TcpStream},
		};

		use super::super::pages::Tunnels;

		/// Reads `stream` through its response head's blank line.
		async fn head(stream: &mut TcpStream) -> String {
			let mut read = Vec::new();
			while !read.ends_with(b"\r\n\r\n") {
				let byte = stream.read_u8().await.expect("a response");
				read.push(byte);
			}
			String::from_utf8(read).expect("text")
		}

		let listed =
			proof::ssh::Credential::from_key(stencil_sshkey::PrivateKey::ed25519("").expect("key"));
		let me = Account::current().expect("an account").name;
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("runtime");
		runtime.block_on(async {
			let echo = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
				.await
				.expect("bind");
			let echo_port = echo.local_addr().expect("addr").port();
			tokio::spawn(async move {
				while let Ok((mut socket, _)) = echo.accept().await {
					tokio::spawn(async move {
						let (mut from, mut to) = socket.split();
						let _ = tokio::io::copy(&mut from, &mut to).await;
					});
				}
			});
			for forward in [Forward::Any, Forward::Off] {
				let dir = tempfile::tempdir().expect("tmp");
				let (server, host) = forwarding(dir.path(), &listed, forward);
				let pinned = host.fingerprint().to_owned();
				let endpoint = Endpoint::server(
					tls::server_config(&host, &profile::tls(IDLE, true)).expect("config"),
					SocketAddr::from(([127, 0, 0, 1], 0)),
				)
				.expect("bind");
				let addr = endpoint.local_addr().expect("addr");
				let client = Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).expect("client");
				// The host's side once it accepted the login, as `handle` and
				// `proxy` do.
				let serve = async {
					let incoming = endpoint.accept().await.expect("a connection");
					let Ok(mut admitted) = preauth(&server, Arriving::from(incoming)).await else {
						panic!("not logged in");
					};
					let forward = server.forward();
					let accepted = ServerMsg::Accepted {
						identity: admitted.authed.identity.clone(),
						compress: Codec::None,
						service:  Some(server.service(forward != Forward::Off)),
					};
					proto::write_msg(&mut admitted.send, &accepted)
						.await
						.expect("accepted");
					let _ = tunnel::accept(&admitted.conn, forward).await;
				};
				let browse = async {
					let conn = dial(&client, &pinned, addr).await;
					let proof = bound_proof(&conn, &listed, &me);
					let (mut send, mut recv) = conn.open_bi().await.expect("stream");
					let hello = bound_hello(&me, &[&listed], proof, None);
					proto::write_msg(&mut send, &hello).await.expect("hello");
					let ServerMsg::Accepted { service: Some(service), .. } =
						proto::read_server(&mut recv).await.expect("an answer")
					else {
						panic!("not accepted with what the service is");
					};
					assert_eq!(service.forward, forward == Forward::Any, "{forward:?}");
					let tunnels = Arc::new(Tunnels::default());
					tunnels.runs_on(tokio::runtime::Handle::current());
					tunnels.connected(&conn);
					let proxy = tunnels.proxy().expect("the proxy starts");
					assert_eq!(tunnels.proxy().expect("the same proxy"), proxy, "started once");
					let token = STANDARD.encode(format!("{}:{}", proxy.user, proxy.password));
					let connect = |auth: bool| {
						let auth = if auth {
							format!("Proxy-Authorization: Basic {token}\r\n")
						} else {
							String::new()
						};
						format!("CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\n{auth}\r\n")
					};

					let mut stranger = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy.port))
						.await
						.expect("proxy");
					stranger
						.write_all(connect(false).as_bytes())
						.await
						.expect("request");
					let refused = head(&mut stranger).await;
					assert!(refused.starts_with("HTTP/1.1 407 "), "{refused}");

					let mut page = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy.port))
						.await
						.expect("proxy");
					page
						.write_all(connect(true).as_bytes())
						.await
						.expect("request");
					let answer = head(&mut page).await;
					if forward == Forward::Any {
						assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
						page
							.write_all(b"ping through the host")
							.await
							.expect("write");
						let mut echoed = [0u8; 21];
						page.read_exact(&mut echoed).await.expect("echo");
						assert_eq!(&echoed, b"ping through the host");
					} else {
						assert!(answer.starts_with("HTTP/1.1 502 "), "{answer}");
						let mut why = String::new();
						page.read_to_string(&mut why).await.expect("the reason");
						assert!(why.contains("forwards no connections"), "{why}");
					}
					conn.close(0, b"bye");
				};
				tokio::join!(serve, browse);
			}
		});
	}

	/// A bound hello whose first key may not log in has the next one
	/// challenged, as without the bound login, and the daemon's hello it
	/// carried reaches the session first, the client's later requests
	/// behind it.
	#[test]
	fn a_bound_hello_whose_first_key_is_not_let_in_has_the_next_challenged() {
		let dir = tempfile::tempdir().expect("tmp");
		let fresh =
			|| proof::ssh::Credential::from_key(stencil_sshkey::PrivateKey::ed25519("").expect("key"));
		let (stranger, listed) = (fresh(), fresh());
		let (server, host) = letting_in(dir.path(), &listed);
		let pinned = host.fingerprint().to_owned();
		let me = Account::current().expect("an account").name;
		let greeting = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     wire::ClientKind::Window,
			window:   String::from("1"),
			fresh:    false,
		}
		.encode();
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("runtime");
		let (challenged, heard) = runtime.block_on(async {
			let endpoint = Endpoint::server(
				tls::server_config(&host, &profile::tls(IDLE, true)).expect("config"),
				SocketAddr::from(([127, 0, 0, 1], 0)),
			)
			.expect("bind");
			let addr = endpoint.local_addr().expect("addr");
			let client = Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).expect("client");
			let serve = async {
				let incoming = endpoint.accept().await.expect("a connection");
				let Ok(admitted) = preauth(&server, Arriving::from(incoming)).await else {
					panic!("the challenged key was not let in");
				};
				// What the session hears, until the client finishes.
				let mut heard = Vec::new();
				let lanes = Mutex::new(Lanes::default());
				let Authed { identity, greeting, .. } = admitted.authed;
				let _ = upstream(admitted.recv, greeting, &mut heard, identity, &lanes).await;
				heard
			};
			let ask = async {
				let conn = dial(&client, &pinned, addr).await;
				let proof = bound_proof(&conn, &stranger, &me);
				let (mut send, mut recv) = conn.open_bi().await.expect("stream");
				let hello =
					bound_hello(&me, &[&stranger, &listed], proof, Some(Bytes::from(greeting.clone())));
				proto::write_msg(&mut send, &hello).await.expect("hello");
				let ServerMsg::Challenge { nonce, key, user } =
					proto::read_server(&mut recv).await.expect("an answer")
				else {
					panic!("not challenged");
				};
				let exporter = tls::exporter(&conn, &profile::DOMAIN).expect("exporter");
				let message = proof::ssh::transcript(
					&profile::DOMAIN,
					&exporter,
					&nonce,
					&user,
					&listed.openssh(),
				);
				let signature = listed.sign(&profile::DOMAIN, &message).expect("signs");
				proto::write_msg(&mut send, &ClientMsg::Proof { signature })
					.await
					.expect("proof");
				write_frame(&mut send, &Request::Whoami { pane: 1 }.encode())
					.await
					.expect("a request");
				send.finish().expect("finish");
				(conn, key)
			};
			let (heard, (_conn, key)) = tokio::join!(serve, ask);
			(key, heard)
		});
		assert_eq!(challenged, 1, "the second key was challenged");
		let mut heard = heard.as_slice();
		let mut next = || {
			let frame = runtime
				.block_on(read_frame(&mut heard, wire::MAX_FRAME))
				.expect("a frame");
			Request::decode(Bytes::from(frame)).expect("a request")
		};
		assert!(matches!(next(), Request::Hello { identity: Some(_), .. }), "the hello came first");
		assert_eq!(next(), Request::Whoami { pane: 1 });
	}

	/// A phone with a fresh key scans a "Connect from mobile" code: a wrong
	/// code lets nothing in, the right one authorizes its key once, and from
	/// then on it connects without any code (the spent one alone is
	/// refused).
	#[test]
	fn a_fresh_device_pairs_once_with_a_code_and_reconnects_without_it() {
		use stencil_encoding::base64::{Engine as _, URL_SAFE_NO_PAD};
		use stencil_net::pins::KnownHosts;

		use super::super::{
			HostSpec,
			client::{self, Auth, Options},
		};

		let dir = tempfile::tempdir().expect("tmp");
		let state = dir.path().join("state");
		let host = NodeKey::load_or_create(&state, KeyFiles::TERN).expect("host key");
		let phone = stencil_sshkey::PrivateKey::ed25519("tern@iphone").expect("key");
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
				forward:    Forward::Any,
			},
			host:    String::from("test"),
			gate:    Gate::new(GateOpts { max_pending: 4, ..GateOpts::default() }),
			whois:   Arc::new(Semaphore::new(1)),
			takes:   None,
			restart: Restart::default(),
		});
		let (bound, addr) = flume::bounded(1);
		let served = Arc::clone(&server);
		let config = tls::server_config(&host, &profile::tls(IDLE, true)).expect("config");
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
					accept_loop(served, endpoint, None).await;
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
			bound: true,
		};
		let listed = || {
			std::fs::read_to_string(&authorized).is_ok_and(|text| {
				stencil_sshkey::authorized_keys(&text).any(|e| e.key.blob() == phone.public().blob())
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
