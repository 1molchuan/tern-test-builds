//! Real logins for the system service: the steps between "this client is
//! alice@github" and "its panes run in alice's session daemon, as a
//! login would start them".
//!
//! Per authenticated connection the service (root) starts `tern remote
//! login --user NAME --from ADDR --identity JSON --pam required|optional`,
//! a helper that holds the login open for as long as its standard input
//! does:
//!
//! 1. looks the user up ([`Account`]);
//! 2. opens a PAM session ([`pam`](super::pam): account checks, `pam_limits`,
//!    `pam_systemd`/`pam_launchd`), adopting its environment — or, on a host
//!    without libpam, refuses unless the policy made PAM optional;
//! 3. writes a `utmpx` record ([`utmp`](super::utmp)) so `who` lists it
//!    (logging when it cannot);
//! 4. builds the login environment ([`login_env`]) and from it the socket the
//!    user's daemon uses ([`crate::daemon::socket_path_in`]);
//! 5. connects there if the daemon runs — and has one of an older packaged
//!    build become this one in place, every program running on
//!    ([`upgrade_outdated`]: after `tern remote update` restarted the service,
//!    each user's daemon follows as their first window reconnects) — else
//!    starts `tern daemon` as the user — new session, `setlogin` (macOS), the
//!    user's groups ([`groups`]), gid, uid, home, the login environment, no
//!    descriptor but its standard three ([`close_inherited`]) — and waits for
//!    it;
//! 6. prints `ready SOCKET` (or `error MESSAGE`) and waits for end of input,
//!    then marks the `utmpx` record dead and closes the PAM session.
//!
//! The daemon outlives the helper, as a `tmux` started over SSH outlives its
//! session: its programs keep running between connections.

use std::{
	ffi::{CStr, CString, OsString},
	io::{self, BufRead as _, Write as _},
	os::unix::{fs::MetadataExt as _, net::UnixStream, process::CommandExt as _},
	path::Path,
	process::{Command, ExitCode, Stdio},
	time::{Duration, Instant},
};

use stencil_login::env::{Account, basics};
use stencil_platform::user::Env;

use super::{pam, policy::Pam, utmp};
use crate::daemon::{
	client::{Client, Welcome, upgrades_in_place},
	identity::{IDENTITY_ENV, Identity},
	wire::{self, ClientKind},
};

/// Variables the service's own environment passes on (locale, time zone).
const KEPT: [&str; 3] = ["LANG", "LC_ALL", "TZ"];
/// How long a freshly started daemon gets to answer.
const STARTUP: Duration = Duration::from_secs(5);
/// The window key the helper's own look at a running daemon uses: no
/// window shows it, so the daemon sends it no screens.
const UPGRADE_KEY: &str = "tern-remote-login";

/// The groups `account` belongs to at login (the group database's
/// `getgrouplist`), its primary group first, without duplicates.
///
/// # Errors
/// When the name has a NUL or the list keeps growing.
pub(super) fn groups(account: &Account) -> io::Result<Vec<libc::gid_t>> {
	let name =
		CString::new(account.name.as_str()).map_err(|_| io::Error::other("NUL in a user name"))?;
	let mut capacity: libc::c_int = 64;
	loop {
		let mut count = capacity;
		#[cfg(target_os = "macos")]
		let (rc, list) = {
			let mut list: Vec<libc::c_int> = vec![0; usize::try_from(capacity).unwrap_or(0)];
			let base = libc::c_int::try_from(account.gid).map_err(io::Error::other)?;
			// SAFETY: `list` holds `count` entries; getgrouplist writes at
			// most that many and sets `count`.
			let rc =
				unsafe { libc::getgrouplist(name.as_ptr(), base, list.as_mut_ptr(), &raw mut count) };
			(
				rc,
				list
					.into_iter()
					.filter_map(|g| libc::gid_t::try_from(g).ok())
					.collect::<Vec<_>>(),
			)
		};
		#[cfg(not(target_os = "macos"))]
		let (rc, list) = {
			let mut list: Vec<libc::gid_t> = vec![0; usize::try_from(capacity).unwrap_or(0)];
			// SAFETY: as above.
			let rc = unsafe {
				libc::getgrouplist(name.as_ptr(), account.gid, list.as_mut_ptr(), &raw mut count)
			};
			(rc, list)
		};
		if rc < 0 {
			if capacity >= 1 << 16 {
				return Err(io::Error::other("too many groups"));
			}
			capacity = capacity.saturating_mul(4).max(count);
			continue;
		}
		let mut out = vec![account.gid];
		for gid in list.into_iter().take(usize::try_from(count).unwrap_or(0)) {
			if !out.contains(&gid) {
				out.push(gid);
			}
		}
		return Ok(out);
	}
}

/// The environment of `account`'s login: the basics a login sets
/// ([`basics`]: `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH`, `MAIL`), the
/// locale and time zone the service passes on (`kept` reads its
/// environment), then whatever the PAM session set (it wins), then the
/// identity chain.
pub(super) fn login_env(
	account: &Account,
	pam: &[(String, String)],
	identity: &Identity,
	kept: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
	let mut env = basics(account);
	env.extend(KEPT.iter().filter_map(|&k| Some((k.to_owned(), kept(k)?))));
	env.extend(pam.iter().cloned());
	env.push((String::from(IDENTITY_ENV), identity.to_env()));
	// The last setting of a variable wins.
	let mut out: Vec<(String, String)> = Vec::with_capacity(env.len());
	for (key, value) in env.into_iter().rev() {
		if !out.iter().any(|(k, _)| *k == key) {
			out.push((key, value));
		}
	}
	out.reverse();
	out
}

/// Connects to the daemon socket at `socket`, only if it and the process
/// behind it belong to `uid` (root must not be tricked into another user's
/// or an impostor's socket).
///
/// # Errors
/// When nothing listens there, or it belongs to someone else.
pub(super) fn connect_owned(socket: &Path, uid: libc::uid_t) -> io::Result<UnixStream> {
	let owner = std::fs::symlink_metadata(socket)?.uid();
	if owner != uid {
		return Err(io::Error::new(
			io::ErrorKind::PermissionDenied,
			format!("{} belongs to uid {owner}", socket.display()),
		));
	}
	let stream = UnixStream::connect(socket)?;
	let peer = crate::daemon::transport::peer_uid(&stream)?;
	if peer != uid {
		return Err(io::Error::new(
			io::ErrorKind::PermissionDenied,
			format!("the daemon on {} runs as uid {peer}", socket.display()),
		));
	}
	Ok(stream)
}

/// Has the user's running daemon, reached on `daemon`, become this build
/// when it is an [`outdated`] one, every program running on; failures leave
/// it as it is (logged). A helper whose own executable an install already
/// replaced leaves it too: the service that started it is the stale one.
pub(super) fn upgrade_outdated(daemon: UnixStream) {
	let _span = tracing::debug_span!("remote_login_upgrade").entered();
	let Some(commit) = crate::commit() else {
		return;
	};
	let exe = match std::env::current_exe() {
		Ok(exe) if !crate::update::replaced(&exe) => exe,
		_ => return,
	};
	let (client, welcome) = match Client::over(daemon, ClientKind::Window, UPGRADE_KEY) {
		Ok(attached) => attached,
		Err(error) => {
			tracing::warn!(error = %error, "cannot ask the session daemon its build");
			return;
		},
	};
	if outdated(&welcome, commit) {
		match client.upgrade(&exe) {
			Ok(()) => tracing::info!("session daemon upgraded in place"),
			Err(error) => tracing::warn!(error = %error, "session daemon did not upgrade in place"),
		}
	}
	client.detach();
}

/// Whether a running daemon that said `welcome` is to become this build
/// (`commit`): another packaged build (a development one is someone's
/// choice) that upgrades in place and speaks no newer protocol than this
/// one (which would make it the newer build).
fn outdated(welcome: &Welcome, commit: &str) -> bool {
	welcome
		.build
		.as_deref()
		.is_some_and(|build| build != commit)
		&& upgrades_in_place(welcome.version)
		&& welcome.version <= wire::VERSION
}

/// Starts `tern daemon --socket SOCKET` as `account`: a new session, its
/// login name (macOS), its groups, gid and uid, its home, exactly `env`.
fn start_daemon_as(
	account: &Account,
	groups: Vec<libc::gid_t>,
	env: &[(String, String)],
	socket: &Path,
) -> io::Result<()> {
	let exe = std::env::current_exe()?;
	let name =
		CString::new(account.name.as_str()).map_err(|_| io::Error::other("NUL in a user name"))?;
	let (uid, gid) = (account.uid, account.gid);
	let mut command = Command::new(exe);
	command
		.arg("daemon")
		.arg("--socket")
		.arg(socket)
		.env_clear()
		.envs(env.iter().map(|(k, v)| (k, v)))
		.current_dir(if account.home.is_dir() {
			account.home.as_path()
		} else {
			Path::new("/")
		})
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null());
	// SAFETY: the closure runs in the forked child of this single-threaded
	// helper before exec, and only makes system calls on data prepared
	// before the fork.
	unsafe {
		command.pre_exec(move || {
			if libc::setsid() < 0 {
				return Err(io::Error::last_os_error());
			}
			#[cfg(target_os = "macos")]
			if libc::setlogin(name.as_ptr()) != 0 {
				return Err(io::Error::last_os_error());
			}
			set_groups(&name, gid, &groups)?;
			if libc::setgid(gid) != 0 || libc::setuid(uid) != 0 {
				return Err(io::Error::last_os_error());
			}
			// Dropping root must be for good.
			if uid != 0 && libc::setuid(0) == 0 {
				return Err(io::Error::other("could not drop root"));
			}
			// The service's own open-file limit, not the one it raised to.
			stencil_platform::open_files::restore()?;
			close_inherited();
			Ok(())
		});
	}
	command
		.spawn()
		.map(|child| {
			tracing::debug!(program = "tern", pid = child.id(), "login daemon process spawned");
		})
		.inspect_err(|error| {
			tracing::error!(error = %error, "cannot spawn login daemon process");
		})
}

/// Marks every descriptor above the standard three close-on-exec, so
/// nothing the helper inherited or a PAM module opened (a root-only file,
/// say) reaches the user's programs. Close-on-exec rather than closed: the
/// channel `spawn` reports exec failures on is one of them.
///
/// Runs in the forked child before exec: system calls only.
fn close_inherited() {
	#[cfg(target_os = "linux")]
	{
		/// `CLOSE_RANGE_CLOEXEC`.
		const CLOEXEC: libc::c_uint = 1 << 2;
		/// The first descriptor past the standard three.
		const FIRST: libc::c_uint = 3;
		// SAFETY: close_range with a flag that only sets close-on-exec.
		if unsafe { libc::syscall(libc::SYS_close_range, FIRST, libc::c_uint::MAX, CLOEXEC) } == 0 {
			return;
		}
	}
	// SAFETY: getrlimit fills a plain struct.
	let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
	// SAFETY: as above.
	let max = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } == 0 {
		limit.rlim_cur
	} else {
		1 << 16
	};
	let max = libc::c_int::try_from(max.min(1 << 20)).unwrap_or(1 << 20);
	for fd in 3..max {
		// SAFETY: fcntl on a descriptor number; unused ones fail with EBADF.
		unsafe {
			let flags = libc::fcntl(fd, libc::F_GETFD);
			if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
				libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
			}
		}
	}
}

/// Sets the supplementary groups of a login: `groups` ([`groups`]).
/// macOS caps `setgroups` at 16 (users are often in more), so there
/// `initgroups` sets them and turns on the kernel's dynamic resolution of
/// the rest.
#[cfg(target_os = "macos")]
fn set_groups(name: &CStr, gid: libc::gid_t, _groups: &[libc::gid_t]) -> io::Result<()> {
	let gid = libc::c_int::try_from(gid).map_err(io::Error::other)?;
	// SAFETY: a valid C string; called in the child before exec.
	if unsafe { libc::initgroups(name.as_ptr(), gid) } != 0 {
		return Err(io::Error::last_os_error());
	}
	Ok(())
}

/// Sets the supplementary groups of a login: `groups` ([`groups`]).
#[cfg(not(target_os = "macos"))]
fn set_groups(_name: &CStr, _gid: libc::gid_t, groups: &[libc::gid_t]) -> io::Result<()> {
	// SAFETY: `groups` is valid for its length; called in the child
	// before exec.
	if unsafe { libc::setgroups(groups.len(), groups.as_ptr()) } != 0 {
		return Err(io::Error::last_os_error());
	}
	Ok(())
}

/// Parsed `tern remote login` arguments.
#[derive(Debug, PartialEq, Eq)]
struct Args {
	/// `--user`.
	user:     String,
	/// `--from`.
	from:     String,
	/// `--identity` (JSON).
	identity: Identity,
	/// `--pam required|optional` (default required).
	pam:      Pam,
}

/// Parses `--user NAME --from ADDR --identity JSON [--pam
/// required|optional]`.
fn parse(args: &[String]) -> Result<Args, String> {
	let (mut user, mut from, mut identity, mut pam) = (None, None, None, Pam::Required);
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		let value = it.next().ok_or_else(|| format!("{arg} needs a value"))?;
		match arg.as_str() {
			"--user" => user = Some(value.clone()),
			"--from" => from = Some(value.clone()),
			"--identity" => {
				identity = Some(
					serde_json::from_str::<Identity>(value).map_err(|e| format!("--identity: {e}"))?,
				);
			},
			"--pam" => {
				pam = match value.as_str() {
					"required" => Pam::Required,
					"optional" => Pam::Optional,
					other => return Err(format!("--pam: {other} is neither required nor optional")),
				};
			},
			other => return Err(format!("unknown argument {other}")),
		}
	}
	Ok(Args {
		user: user.ok_or("--user is required")?,
		from: from.unwrap_or_default(),
		identity: identity
			.filter(|i| !i.hops.is_empty())
			.ok_or("--identity is required")?,
		pam,
	})
}

/// `tern remote login …` (run by the system service as root, one per
/// connection; see the [module docs](self)).
pub(super) fn main(args: &[String]) -> ExitCode {
	let _span = tracing::debug_span!("remote_login").entered();
	tracing::info!("remote login started");
	let fail = |message: &str| {
		println!("error {}", crate::daemon::identity::sanitize(message));
		tracing::error!("remote login failed");
		ExitCode::FAILURE
	};
	let args = match parse(args) {
		Ok(args) => args,
		Err(error) => return fail(&error),
	};
	// SAFETY: geteuid has no preconditions.
	if unsafe { libc::geteuid() } != 0 {
		return fail("tern remote login runs as root (the system service starts it)");
	}
	let Some(account) = Account::lookup(&args.user) else {
		return fail("no such user");
	};
	let groups = match groups(&account) {
		Ok(groups) => groups,
		Err(error) => return fail(&error.to_string()),
	};
	let pid = std::process::id();
	let line = format!("tern/{pid}");
	let session = match pam::Session::open(&account.name, &args.from, &line) {
		Ok(Some(session)) => Some(session),
		Ok(None) if args.pam == Pam::Optional => {
			tracing::warn!("libpam unavailable; continuing without a pam session");
			None
		},
		Ok(None) => return fail("this host has no libpam and the policy requires PAM"),
		Err(error) => return fail(&error),
	};
	let pam_env = session.as_ref().map(pam::Session::env).unwrap_or_default();
	let record = utmp::Entry::login(&account.name, &line, &args.from, pid);
	if record.is_none() && utmp::SUPPORTED {
		tracing::warn!(pid, "cannot write login record");
	}
	let env = login_env(&account, &pam_env, &args.identity, |k| std::env::var(k).ok());
	let lookup = |key: &str| {
		env.iter()
			.find(|(k, _)| k == key)
			.map(|(_, v)| OsString::from(v))
	};
	let Some(socket) = crate::daemon::socket_path_in(Env::new(&lookup)) else {
		return fail("no directory for the user's daemon socket");
	};
	if let Ok(daemon) = connect_owned(&socket, account.uid) {
		upgrade_outdated(daemon);
	} else {
		if let Err(error) = start_daemon_as(&account, groups, &env, &socket) {
			return fail(&format!("could not start the session daemon: {error}"));
		}
		let deadline = Instant::now() + STARTUP;
		while connect_owned(&socket, account.uid).is_err() {
			if Instant::now() >= deadline {
				return fail("the session daemon did not start");
			}
			std::thread::sleep(Duration::from_millis(20));
		}
	}
	println!("ready {}", socket.display());
	let _ = io::stdout().flush();
	// Hold the login until the service closes our input (the client left).
	let mut sink = String::new();
	while matches!(io::stdin().lock().read_line(&mut sink), Ok(n) if n > 0) {
		sink.clear();
	}
	drop(record);
	drop(session);
	tracing::info!("remote login ended");
	ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::daemon::identity::{Hop, Method};

	/// A made-up account.
	fn account() -> Account {
		Account {
			name:  String::from("alice"),
			uid:   501,
			gid:   20,
			home:  PathBuf::from("/Users/alice"),
			shell: PathBuf::from("/bin/zsh"),
		}
	}

	#[test]
	fn the_login_environment_layers_basics_kept_pam_and_identity() {
		let identity = Identity {
			hops: vec![Hop::new(
				"alice@github",
				Method::Tailscale,
				"100.64.0.2",
				"server",
				"alice",
			)],
		};
		let pam = [
			(String::from("XDG_RUNTIME_DIR"), String::from("/run/user/501")),
			(String::from("PATH"), String::from("/pam/bin")),
			(String::from("LANG"), String::from("de_DE.UTF-8")),
		];
		let kept = |k: &str| match k {
			"LANG" => Some(String::from("en_US.UTF-8")),
			"TZ" => Some(String::from("Europe/Berlin")),
			"SSH_AUTH_SOCK" | "HOME" => Some(String::from("leaked")),
			_ => None,
		};
		let env = login_env(&account(), &pam, &identity, kept);
		let get = |k: &str| {
			env.iter()
				.find(|(key, _)| key == k)
				.map(|(_, v)| v.as_str())
		};
		assert_eq!(get("HOME"), Some("/Users/alice"), "the service's own HOME never leaks");
		assert_eq!(
			(get("USER"), get("LOGNAME"), get("SHELL")),
			(Some("alice"), Some("alice"), Some("/bin/zsh"))
		);
		assert_eq!(get("MAIL"), Some("/var/mail/alice"));
		assert_eq!(get("PATH"), Some("/pam/bin"), "PAM overrides the default path");
		assert_eq!(get("LANG"), Some("de_DE.UTF-8"), "PAM overrides the kept locale");
		assert_eq!(get("TZ"), Some("Europe/Berlin"));
		assert_eq!(get("SSH_AUTH_SOCK"), None, "only the locale and time zone pass");
		assert_eq!(get("XDG_RUNTIME_DIR"), Some("/run/user/501"));
		assert_eq!(
			get(IDENTITY_ENV).map(|j| serde_json::from_str::<Identity>(j).ok()),
			Some(Some(identity))
		);
		assert_eq!(env.iter().filter(|(k, _)| k == "PATH").count(), 1, "each variable once");
		// The daemon socket follows the login environment.
		let lookup = |key: &str| {
			env.iter()
				.find(|(k, _)| k == key)
				.map(|(_, v)| OsString::from(v))
		};
		assert_eq!(
			crate::daemon::socket_path_in(Env::new(&lookup)),
			Some(PathBuf::from("/run/user/501/tern/daemon.sock"))
		);
	}

	#[test]
	fn the_current_user_resolves_with_their_groups() {
		let me = Account::current().expect("this process has a passwd entry");
		assert_eq!(Account::lookup(&me.name).as_ref(), Some(&me));
		assert!(Account::lookup("no-such-user-tern-test").is_none());
		let mine = groups(&me).expect("groups");
		assert_eq!(mine[0], me.gid, "the primary group comes first");
		let mut sorted = mine.clone();
		sorted.sort_unstable();
		sorted.dedup();
		assert_eq!(sorted.len(), mine.len(), "no duplicates");
		// `id -G` asks the same database.
		let out = Command::new("id")
			.arg("-G")
			.arg(&me.name)
			.output()
			.expect("id runs");
		let mut id: Vec<libc::gid_t> = String::from_utf8_lossy(&out.stdout)
			.split_whitespace()
			.filter_map(|g| g.parse().ok())
			.collect();
		id.sort_unstable();
		id.dedup();
		assert_eq!(sorted, id);
	}

	#[test]
	fn helper_arguments_parse_and_require_a_user_and_identity() {
		let identity = Identity::local();
		let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let json = identity.to_env();
		let parsed = parse(&args(&["--user", "me", "--from", "100.64.0.2", "--identity", &json]))
			.expect("parses");
		assert_eq!(parsed, Args {
			user: String::from("me"),
			from: String::from("100.64.0.2"),
			identity,
			pam: Pam::Required
		});
		let optional =
			parse(&args(&["--user", "me", "--identity", &json, "--pam", "optional"])).expect("parses");
		assert_eq!(optional.pam, Pam::Optional);
		assert!(parse(&args(&["--user", "me", "--identity", &json, "--pam", "maybe"])).is_err());
		assert!(parse(&args(&["--from", "x", "--identity", &json])).is_err());
		assert!(parse(&args(&["--user", "me", "--identity", "{\"hops\":[]}"])).is_err());
		assert!(parse(&args(&["--user"])).is_err());
	}

	#[test]
	fn inherited_descriptors_do_not_reach_the_program() {
		use std::{io::Read as _, os::fd::FromRawFd as _};
		/// Starts `sleep` holding a pipe's write end that it inherited,
		/// with [`close_inherited`] run first when `clean`; returns how long
		/// the read end took to see end of file once the parent's copy
		/// closed.
		fn eof_after(clean: bool) -> Duration {
			let mut fds = [0; 2];
			// SAFETY: pipe fills two descriptors.
			assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
			// Close-on-exec everywhere else (other tests spawn too); only
			// this child clears it.
			for fd in fds {
				// SAFETY: a descriptor just opened.
				unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
			}
			// SAFETY: fresh descriptors owned here.
			let (mut read, write) =
				unsafe { (std::fs::File::from_raw_fd(fds[0]), std::fs::File::from_raw_fd(fds[1])) };
			let inherit = fds[1];
			let mut command = Command::new("sleep");
			command.arg("2");
			// SAFETY: only system calls in the forked child.
			unsafe {
				command.pre_exec(move || {
					libc::fcntl(inherit, libc::F_SETFD, 0);
					if clean {
						close_inherited();
					}
					Ok(())
				});
			}
			let mut child = command.spawn().expect("sleep");
			drop(write);
			let begun = Instant::now();
			let mut sink = Vec::new();
			let _ = read.read_to_end(&mut sink);
			let took = begun.elapsed();
			let _ = child.kill();
			let _ = child.wait();
			took
		}
		assert!(eof_after(false) >= Duration::from_secs(1), "the test sees an inherited descriptor");
		assert!(
			eof_after(true) < Duration::from_secs(1),
			"close_inherited keeps it from the program"
		);
	}

	#[test]
	fn only_older_packaged_daemons_that_hand_over_are_upgraded() {
		let welcome = |build: Option<&str>, version| Welcome {
			ids: 0,
			layout: None,
			identity: Identity { hops: Vec::new() },
			conn: 0,
			build: build.map(str::to_owned),
			version,
			plugins: None,
			window: None,
		};
		assert!(outdated(&welcome(Some("old"), wire::VERSION), "new"));
		assert!(outdated(&welcome(Some("old"), wire::HANDOFF), "new"), "an older protocol");
		assert!(!outdated(&welcome(Some("new"), wire::VERSION), "new"), "this build");
		assert!(!outdated(&welcome(None, wire::VERSION), "new"), "a development build");
		assert!(!outdated(&welcome(Some("old"), wire::HANDOFF - 1), "new"), "cannot hand over");
		assert!(!outdated(&welcome(Some("newer"), wire::VERSION + 1), "new"), "a newer protocol");
	}

	#[test]
	fn owned_sockets_only() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("d.sock");
		let _listener = std::os::unix::net::UnixListener::bind(&path).expect("bind");
		// SAFETY: getuid has no preconditions.
		let me = unsafe { libc::getuid() };
		assert!(connect_owned(&path, me).is_ok());
		let other = connect_owned(&path, me + 1).expect_err("someone else's");
		assert_eq!(other.kind(), io::ErrorKind::PermissionDenied);
	}
}
