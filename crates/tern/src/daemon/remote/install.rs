//! `tern remote install [--user] [--prefix DIR] [--state-dir DIR] [--allow
//! USER]…`: sets a machine up for `tern remote serve` and prints how to
//! start it, the fingerprint clients will be asked to trust and the iroh
//! endpoint id clients can reach it by from anywhere (no inbound UDP
//! needed: over iroh's relay).
//!
//! Two kinds of service:
//! - **System** (the default, as root): the launchd daemon (macOS) or systemd
//!   unit (Linux) running `tern remote serve` as root, `/etc/pam.d/tern`, and
//!   in its state directory (`/etc/tern`, or `--state-dir`: somewhere that
//!   survives reboots on hosts that keep only `/home`, owned and writable by
//!   root alone) the access policy `access.toml` and the host key. A login
//!   needs the client's key in the user's `authorized_keys` *and* a policy
//!   rule, so the policy gets an active rule per `--allow USER` (that user's
//!   own authorized keys log in as them). Without `--allow`, run through `sudo`
//!   on a terminal, it asks whether to allow the invoking user; otherwise the
//!   policy allows nobody and it says so loudly, with the rule to add. It never
//!   allows everyone by default.
//! - **User** (`--user`, by any user, root included): a systemd user unit
//!   (`~/.config/systemd/user`, started with the user's manager: at boot with
//!   `loginctl enable-linger`) or a launch agent (`~/Library/LaunchAgents`)
//!   running `tern remote serve --user`, its host key in Tern's config
//!   directory (or `--state-dir`). It serves only this user, to the keys in
//!   their own `authorized_keys`. On Linux without a systemd user manager
//!   (another init system, such as dinit or runit), Connect from mobile
//!   ([`enable_user`]) runs the unit's command itself, detached, until the next
//!   reboot.
//!
//! The service carries the proxy variables (`HTTPS_PROXY`, `NO_PROXY`, …)
//! set when it is installed, which iroh's relay may need: a service manager
//! does not pass the installing shell's environment on (`sudo` drops them
//! too unless told to keep them).
//!
//! Existing files are left alone (a policy is never overwritten; `--allow`
//! then only says what the kept policy lacks). With `--prefix` everything
//! goes under that directory instead of `/`, to stage a package or look
//! before installing; which PAM profile it gets still follows this host's
//! PAM stacks (in `/etc/pam.d`), not the prefix's.

use std::{
	fmt::Write as _,
	fs,
	io::{self, IsTerminal as _},
	os::unix::fs::MetadataExt as _,
	path::{Path, PathBuf},
	process::{Command, ExitCode, Stdio},
	thread,
	time::{Duration, Instant},
};

use stencil_platform::user::{self, Account};
use stencil_thread::{Builder, Qos};

use super::{
	policy::{self, Policy},
	serve,
	tls::HostKey,
};
use crate::daemon::identity::Method;

/// The system's systemd unit.
const UNIT: &str = include_str!("../../../dist/tern-remote.service");
/// The user's systemd unit.
const USER_UNIT: &str = include_str!("../../../dist/tern-remote-user.service");
/// The launchd daemon or agent.
const PLIST: &str = include_str!("../../../dist/so.stencil.tern.remote.plist");
/// `/etc/pam.d/tern` for macOS.
const PAM_MACOS: &str = include_str!("../../../dist/pam.d/tern-macos");
/// `/etc/pam.d/tern` for Debian-style Linux (`common-*` stacks).
const PAM_DEBIAN: &str = include_str!("../../../dist/pam.d/tern-debian");
/// `/etc/pam.d/tern` for Red Hat-style Linux (`password-auth`).
const PAM_REDHAT: &str = include_str!("../../../dist/pam.d/tern-redhat");
/// The policy's explanation and commented examples (allowing nobody).
const ACCESS: &str = include_str!("../../../dist/access.toml");
/// The systemd unit's name, system or user (`tern remote update` restarts
/// it).
pub(super) const SYSTEMD_UNIT: &str = "tern-remote.service";
/// The launchd job's label, daemon or agent (`tern remote update` restarts
/// it).
pub(super) const LAUNCHD_LABEL: &str = "so.stencil.tern.remote";
/// The PAM profile, relative to `/`.
pub(super) const PAM_PATH: &str = "etc/pam.d/tern";
/// The system's systemd unit, relative to `/`.
pub(super) const SYSTEMD_UNIT_PATH: &str = "etc/systemd/system/tern-remote.service";
/// The launchd daemon, relative to `/`.
pub(super) const LAUNCHD_PLIST_PATH: &str = "Library/LaunchDaemons/so.stencil.tern.remote.plist";
/// The proxy variables the service gets as they were at install time (and
/// passes on to each login, [`super::login`]).
pub(super) const PROXY_VARS: [&str; 8] = [
	"HTTPS_PROXY",
	"https_proxy",
	"HTTP_PROXY",
	"http_proxy",
	"ALL_PROXY",
	"all_proxy",
	"NO_PROXY",
	"no_proxy",
];
/// The usage line.
const USAGE: &str =
	"usage: tern remote install [--user] [--prefix DIR] [--state-dir DIR] [--allow USER]...";
/// What a user service run detached ([`start_detached`]) printed since it
/// started, in Tern's state directory (where `tern remote setup` logs one).
const DETACHED_LOG: &str = "remote.log";
/// How long a user service run detached gets to fail before it counts as
/// started: it checks sharing and binds its port at once.
const DETACHED_GRACE: Duration = Duration::from_secs(1);
/// How often a user service run detached is looked at within
/// [`DETACHED_GRACE`].
const DETACHED_TICK: Duration = Duration::from_millis(50);

/// One file to install.
struct File {
	/// Where (absolute; below the prefix when there is one).
	path: PathBuf,
	/// What.
	text: String,
	/// Its mode.
	mode: u32,
}

/// The service being installed.
struct Service<'a> {
	/// The program it runs.
	exe:   &'a Path,
	/// Its state directory (the policy, the host key).
	state: &'a Path,
	/// Whether the service is told `--state-dir` (it would not find `state`
	/// by itself).
	pass:  bool,
	/// The users whose own keys the policy lets in.
	allow: &'a [String],
	/// The variables it runs with.
	env:   &'a [(String, String)],
	/// The user's home, for a user service.
	home:  Option<&'a Path>,
}

/// Where a user's service is installed: [`SYSTEMD_UNIT`] in
/// `~/.config/systemd/user`, on macOS [`LAUNCHD_LABEL`] (`.plist`) in
/// `~/Library/LaunchAgents`.
pub(super) fn user_service_path(home: &Path) -> PathBuf {
	if cfg!(target_os = "macos") {
		home
			.join("Library/LaunchAgents")
			.join(format!("{LAUNCHD_LABEL}.plist"))
	} else {
		home.join(".config/systemd/user").join(SYSTEMD_UNIT)
	}
}

/// An installed service, as its unit or property list says.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Installed {
	/// Whether it runs `tern remote serve --user` (wherever its file is: a
	/// cloud machine's system unit runs one as its user).
	pub(super) user:      bool,
	/// The `--state-dir` it was installed with; `None` when it uses
	/// [`serve::state_dir`]'s default.
	pub(super) state_dir: Option<PathBuf>,
}

/// The installed service: the invoking user's own when `user`, else the
/// system's (`None`: not installed, or unreadable).
pub(super) fn installed(user: bool) -> Option<Installed> {
	let path = if user {
		user_service_path(&Account::current()?.home)
	} else if cfg!(target_os = "macos") {
		Path::new("/").join(LAUNCHD_PLIST_PATH)
	} else {
		Path::new("/").join(SYSTEMD_UNIT_PATH)
	};
	Some(installed_in(&fs::read_to_string(path).ok()?))
}

/// The service a unit or property list (`text`, as [`files`] writes them)
/// runs.
fn installed_in(text: &str) -> Installed {
	let words = service_words(text);
	let state_dir = words
		.iter()
		.position(|w| w == "--state-dir")
		.and_then(|at| words.get(at + 1))
		.map(PathBuf::from);
	Installed { user: words.iter().any(|w| w == "--user"), state_dir }
}

/// The words of a unit's `ExecStart=`, else a plist's strings (its
/// `ProgramArguments` among them).
fn service_words(text: &str) -> Vec<String> {
	if let Some(exec) = text.lines().find_map(|l| l.strip_prefix("ExecStart=")) {
		return systemd_words(exec);
	}
	text
		.split("<string>")
		.skip(1)
		.filter_map(|s| {
			s.split_once("</string>")
				.map(|(value, _)| xml_unescape(value))
		})
		.collect()
}

/// The files for `service` on this system; `host` is the root of the
/// system whose PAM stacks the profile uses (`/`).
fn files(service: &Service<'_>, host: &Path) -> Vec<File> {
	let mut args = Vec::new();
	if service.pass {
		args.push(String::from("--state-dir"));
		args.push(service.state.to_string_lossy().into_owned());
	}
	let restricted = !service.env.is_empty();
	// Proxy URLs may carry credentials.
	let mode = if restricted { 0o600 } else { 0o644 };
	let mut out = Vec::new();
	if service.home.is_none() {
		out.push(File {
			path: service.state.join(policy::FILE_NAME),
			text: policy_text(service.allow),
			mode: 0o644,
		});
		let pam = if cfg!(target_os = "macos") {
			PAM_MACOS
		} else {
			linux_pam(host)
		};
		out.push(File { path: Path::new("/").join(PAM_PATH), text: String::from(pam), mode: 0o644 });
	}
	if cfg!(target_os = "macos") {
		let (path, log) = match service.home {
			Some(home) => (user_service_path(home), home.join("Library/Logs/tern-remote.log")),
			None => {
				(Path::new("/").join(LAUNCHD_PLIST_PATH), PathBuf::from("/var/log/tern-remote.log"))
			},
		};
		if service.home.is_some() {
			args.insert(0, String::from("--user"));
		}
		out.push(File { path, text: plist(service, &args, &log), mode });
	} else {
		let (path, template) = match service.home {
			Some(home) => (user_service_path(home), USER_UNIT),
			None => (Path::new("/").join(SYSTEMD_UNIT_PATH), UNIT),
		};
		out.push(File { path, text: unit(template, service, &args), mode });
	}
	out
}

/// `template` (a systemd unit) for `service`, run with `args`.
fn unit(template: &str, service: &Service<'_>, args: &[String]) -> String {
	let args = args.iter().fold(String::new(), |mut out, a| {
		let _ = write!(out, " {}", systemd_quote(a, true));
		out
	});
	let env = service.env.iter().fold(String::new(), |mut out, (k, v)| {
		let _ = writeln!(out, "Environment={}", systemd_quote(&format!("{k}={v}"), false));
		out
	});
	template
		.replace("@TERN@", &systemd_quote(&service.exe.to_string_lossy(), true))
		.replace("@ARGS@", &args)
		.replace("@ENV@\n", &env)
}

/// The launchd plist for `service`, run with `args`, logging to `log`.
fn plist(service: &Service<'_>, args: &[String], log: &Path) -> String {
	let string = |s: &str| format!("<string>{}</string>", xml_escape(s));
	let args = args.iter().fold(String::new(), |mut out, a| {
		let _ = writeln!(out, "\t\t{}", string(a));
		out
	});
	let env = if service.env.is_empty() {
		String::new()
	} else {
		let vars = service.env.iter().fold(String::new(), |mut out, (k, v)| {
			let _ = writeln!(out, "\t\t<key>{}</key>\n\t\t{}", xml_escape(k), string(v));
			out
		});
		format!("\t<key>EnvironmentVariables</key>\n\t<dict>\n{vars}\t</dict>\n")
	};
	PLIST
		.replace("@TERN@", &xml_escape(&service.exe.to_string_lossy()))
		.replace("@ARGS@\n", &args)
		.replace("@ENV@\n", &env)
		.replace("@LOG@", &xml_escape(&log.to_string_lossy()))
}

/// The policy to install: [`ACCESS`] and an active rule per user in
/// `allow`.
fn policy_text(allow: &[String]) -> String {
	let mut text = String::from(ACCESS);
	for user in allow {
		text.push('\n');
		text.push_str(&rule(user, true));
	}
	text
}

/// The rule letting the keys in `user`'s own `authorized_keys` log in as
/// them; `ours` says `tern remote install` wrote it.
fn rule(user: &str, ours: bool) -> String {
	let what = if user == "*" {
		String::from("Keys in a user's own ~/.ssh/authorized_keys log in as that user (not root).")
	} else {
		format!("Keys in {user}'s ~/.ssh/authorized_keys log in as {user}.")
	};
	let by = if ours {
		format!(" (tern remote install --allow {user})")
	} else {
		String::new()
	};
	format!(
		"# {what}{by}\n[[allow]]\nmethod = \"ssh-key\"\nidentity = \"*\"\nusers = [{}]\n",
		toml_string(user)
	)
}

/// `s` as a TOML basic string.
fn toml_string(s: &str) -> String {
	let mut out = String::from("\"");
	for c in s.chars() {
		if matches!(c, '"' | '\\') {
			out.push('\\');
		}
		out.push(c);
	}
	out.push('"');
	out
}

/// `s` as one word of a systemd command line (`exec`) or an `Environment=`
/// assignment: quoted when it has to be, with `%` doubled (no specifiers)
/// and on a command line `$` (no variables).
fn systemd_quote(s: &str, exec: bool) -> String {
	let escaped = s
		.replace('\\', "\\\\")
		.replace('"', "\\\"")
		.replace('%', "%%");
	// Only command lines expand variables.
	let escaped = if exec {
		escaped.replace('$', "$$")
	} else {
		escaped
	};
	if s.is_empty()
		|| s
			.chars()
			.any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ';'))
	{
		format!("\"{escaped}\"")
	} else {
		escaped
	}
}

/// The words of a command line [`systemd_quote`] wrote.
fn systemd_words(line: &str) -> Vec<String> {
	let mut words = Vec::new();
	let mut chars = line.chars().peekable();
	loop {
		while chars.next_if(|c| c.is_whitespace()).is_some() {}
		let Some(&first) = chars.peek() else {
			return words;
		};
		let quoted = first == '"';
		if quoted {
			chars.next();
		}
		let mut word = String::new();
		while let Some(c) = chars.next() {
			match c {
				'"' if quoted => break,
				c if c.is_whitespace() && !quoted => break,
				'\\' => word.extend(chars.next()),
				'%' | '$' if chars.peek() == Some(&c) => {
					chars.next();
					word.push(c);
				},
				c => word.push(c),
			}
		}
		words.push(word);
	}
}

/// `s` escaped for XML text.
fn xml_escape(s: &str) -> String {
	s.replace('&', "&amp;")
		.replace('<', "&lt;")
		.replace('>', "&gt;")
		.replace('"', "&quot;")
}

/// [`xml_escape`] undone.
fn xml_unescape(s: &str) -> String {
	s.replace("&quot;", "\"")
		.replace("&gt;", ">")
		.replace("&lt;", "<")
		.replace("&amp;", "&")
}

/// The Linux PAM profile for the system rooted at `host`: Debian's
/// `common-*` stacks where it has them, else Red Hat's `password-auth`.
fn linux_pam(host: &Path) -> &'static str {
	if host.join("etc/pam.d/common-account").exists() {
		PAM_DEBIAN
	} else {
		PAM_REDHAT
	}
}

/// `path` below `prefix`.
fn under(prefix: &Path, path: &Path) -> PathBuf {
	prefix.join(path.strip_prefix("/").unwrap_or(path))
}

/// Writes `file` under `prefix` unless it exists; whether it wrote it.
fn install(prefix: &Path, file: &File) -> io::Result<bool> {
	use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
	let path = under(prefix, &file.path);
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir)?;
	}
	match fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(file.mode)
		.open(&path)
	{
		Ok(mut out) => out.write_all(file.text.as_bytes()).map(|()| true),
		Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
		Err(error) => Err(error),
	}
}

/// Parsed `tern remote install` arguments.
#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
	/// `--user`.
	user:   bool,
	/// `--prefix`.
	prefix: Option<PathBuf>,
	/// `--state-dir`.
	state:  Option<PathBuf>,
	/// `--allow`, in order.
	allow:  Vec<String>,
}

/// Parses the arguments.
fn parse(args: &[String]) -> Result<Args, String> {
	let mut out = Args::default();
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
		match arg.as_str() {
			"--user" => out.user = true,
			"--prefix" => out.prefix = Some(PathBuf::from(value()?)),
			"--state-dir" => {
				let dir = PathBuf::from(value()?);
				if !dir.is_absolute() {
					return Err(format!("--state-dir {}: give an absolute path", dir.display()));
				}
				out.state = Some(dir);
			},
			"--allow" => {
				let user = value()?;
				if user.is_empty() || user.chars().any(char::is_control) {
					return Err(format!("--allow {user:?}: not a user name"));
				}
				out.allow.push(user.clone());
			},
			other => return Err(format!("unknown argument {other}")),
		}
	}
	if out.user && !out.allow.is_empty() {
		return Err(String::from(
			"--allow is for the system service; --user serves only you, to the keys in your own \
			 ~/.ssh/authorized_keys",
		));
	}
	Ok(out)
}

/// The user who ran `sudo`, unless it was root.
fn sudo_user() -> Option<String> {
	std::env::var("SUDO_USER")
		.ok()
		.filter(|u| !u.is_empty() && u != "root")
}

/// Asks on the terminal whether `user`'s own keys may log in as them
/// (the answer defaults to yes).
fn ask(user: &str) -> bool {
	eprint!(
		"Tern logins need a rule in access.toml as well as the key in authorized_keys.\nLet the \
		 keys in {user}'s ~/.ssh/authorized_keys log in as {user}? [Y/n] "
	);
	let mut answer = String::new();
	if std::io::stdin().read_line(&mut answer).is_err() {
		return false;
	}
	matches!(answer.trim().to_ascii_lowercase().as_str(), "" | "y" | "yes")
}

/// Whether `policy` lets some key act as `user` (any key in their
/// `authorized_keys`, as `--allow` means).
fn admits(policy: &Policy, user: &str) -> bool {
	let uid = Account::lookup(user).map_or_else(|| libc::uid_t::from(user != "root"), |a| a.uid);
	policy.allows(Method::SshKey, "SHA256:tern-install", user, uid)
}

/// The loud note that `access` lets nobody in, with the rule letting
/// `example`'s keys in.
fn nobody_warning(access: &Path, example: &str) -> String {
	format!(
		"\nWARNING: {} allows nobody: every login will be refused, even with the client's key in \
		 the user's ~/.ssh/authorized_keys. To let {example}'s keys log in as {example}, \
		 add\n\n{}\nto it. It is read afresh for each login.\n",
		access.display(),
		indent(&rule(example, false))
	)
}

/// `text` indented two spaces.
fn indent(text: &str) -> String {
	text.lines().fold(String::new(), |mut out, l| {
		let _ = writeln!(out, "  {l}");
		out
	})
}

/// The proxy variables set here.
fn proxy_env() -> Vec<(String, String)> {
	PROXY_VARS
		.iter()
		.filter_map(|&k| {
			let v = std::env::var(k).ok().filter(|v| !v.is_empty())?;
			Some((k.to_owned(), v))
		})
		.collect()
}

/// `tern remote install [--user] [--prefix DIR] [--state-dir DIR] [--allow
/// USER]…`.
pub(super) fn main(args: &[String]) -> ExitCode {
	let _span = tracing::debug_span!("remote_install").entered();
	let fail = |message: &str| {
		eprintln!("tern remote install: {message}");
		ExitCode::FAILURE
	};
	let args = match parse(args) {
		Ok(args) => args,
		Err(error) => {
			eprintln!("tern remote install: {error}\n{USAGE}");
			return ExitCode::from(2);
		},
	};
	let prefix = args.prefix.clone().unwrap_or_else(|| PathBuf::from("/"));
	let staging = args.prefix.is_some();
	let exe = match std::env::current_exe().and_then(|e| e.canonicalize()) {
		Ok(exe) => exe,
		Err(error) => return fail(&error.to_string()),
	};
	let root = user::is_root();
	let account = if args.user {
		match Account::current() {
			Some(account) => Some(account),
			None => return fail("this user has no password database entry"),
		}
	} else {
		None
	};
	let Some(state) = serve::state_dir(args.user, args.state.as_deref()) else {
		return fail("no config directory for the host key; pass --state-dir DIR");
	};
	if !state.is_absolute() {
		return fail(&format!("state directory {}: give an absolute path", state.display()));
	}
	if !args.user
		&& !staging
		&& root
		&& let Err(why) = serve::root_only(&state)
	{
		return fail(&why);
	}
	let access = state.join(policy::FILE_NAME);
	let existing = under(&prefix, &access).exists();
	let mut allow = args.allow.clone();
	if !args.user
		&& allow.is_empty()
		&& !existing
		&& let Some(user) = sudo_user()
		&& std::io::stdin().is_terminal()
		&& std::io::stderr().is_terminal()
		&& ask(&user)
	{
		allow.push(user);
	}
	let env = proxy_env();
	let service = Service {
		exe:   &exe,
		state: &state,
		pass:  args.user || state != Path::new(serve::SYSTEM_STATE_DIR),
		allow: &allow,
		env:   &env,
		home:  account.as_ref().map(|a| a.home.as_path()),
	};
	for file in files(&service, Path::new("/")) {
		let path = under(&prefix, &file.path);
		match install(&prefix, &file) {
			Ok(true) => println!("wrote {}", path.display()),
			Ok(false) => println!("kept  {}", path.display()),
			Err(error) => return fail(&format!("{}: {error}", path.display())),
		}
	}
	let keys = under(&prefix, &state);
	match HostKey::load_or_create(&keys) {
		Ok(host) => {
			println!("host key {} ({})", host.fingerprint(), keys.join("host_key").display());
			println!(
				"endpoint id {} (clients reach [user@]<endpoint id> over iroh from anywhere, no \
				 inbound UDP needed)",
				host.secret_key().public()
			);
		},
		Err(error) => return fail(&format!("host key: {error}")),
	}
	if !env.is_empty() {
		let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
		println!("The service gets this shell's {} (for iroh's relay).", names.join(", "));
	}
	if let Some(account) = &account {
		user_next(account);
	} else {
		system_next(&under(&prefix, &access), existing, &allow);
	}
	ExitCode::SUCCESS
}

/// What to do after installing the system service: who may log in, and
/// how to start it.
fn system_next(access: &Path, existing: bool, allow: &[String]) {
	let policy = Policy::load(access);
	if existing {
		match &policy {
			Ok(policy) => {
				for user in allow.iter().filter(|u| !admits(policy, u)) {
					eprintln!(
						"\nNOTE: kept your {}; it does not let {user}'s keys in. Add\n\n{}",
						access.display(),
						indent(&rule(user, false))
					);
				}
			},
			Err(error) => eprintln!("\nWARNING: the kept policy does not load: {error}"),
		}
	}
	for user in allow.iter().filter(|u| *u != "*") {
		if Account::lookup(user).is_none() {
			eprintln!("note: there is no user {user} on this host (the rule names them anyway)");
		}
	}
	let nobody = matches!(&policy, Ok(p) if p.is_empty());
	if nobody {
		let example = sudo_user()
			.or_else(|| {
				std::env::var("USER")
					.ok()
					.filter(|u| !u.is_empty() && u != "root")
			})
			.unwrap_or_else(|| String::from("alice"));
		eprintln!("{}", nobody_warning(access, &example));
	} else {
		println!(
			"\nWho may log in: {} (a login needs the client's key in the user's \
			 ~/.ssh/authorized_keys and a rule there).",
			access.display()
		);
	}
	println!("Start the service:");
	if cfg!(target_os = "macos") {
		println!("  sudo launchctl bootstrap system /{LAUNCHD_PLIST_PATH}");
	} else {
		println!("  sudo systemctl daemon-reload && sudo systemctl enable --now {SYSTEMD_UNIT}");
	}
	println!("Later, `sudo tern remote update` brings it to the newest build.");
}

/// Installs this user's own service as `tern remote install --user` does
/// (files already there are kept) and starts it: "Connect from mobile"'s
/// "Allow connections from your devices" ([`super::pair`]). Blocks.
///
/// # Errors
/// What failed, for people.
pub(super) fn enable_user() -> Result<(), String> {
	let _span = tracing::debug_span!("remote_enable_user").entered();
	let exe = std::env::current_exe()
		.and_then(|e| e.canonicalize())
		.map_err(|e| format!("Tern's own program: {e}"))?;
	let account = Account::current().ok_or("this user has no password database entry")?;
	let state = serve::state_dir(true, None).ok_or("no config directory for the host key")?;
	let env = proxy_env();
	let service = Service {
		exe:   &exe,
		state: &state,
		pass:  true,
		allow: &[],
		env:   &env,
		home:  Some(&account.home),
	};
	let root = Path::new("/");
	for file in files(&service, root) {
		match install(root, &file) {
			Ok(true) => tracing::info!(path = %file.path.display(), "remote service file written"),
			Ok(false) => {},
			Err(error) => return Err(format!("{}: {error}", file.path.display())),
		}
	}
	HostKey::load_or_create(&state).map_err(|e| format!("host key: {e}"))?;
	start_user(&account)
}

/// Starts `account`'s installed user service with its service manager
/// (one already running is left so); on Linux without a systemd user
/// manager, runs it detached ([`start_detached`]).
fn start_user(account: &Account) -> Result<(), String> {
	let run = |program: &str, args: &[&str]| {
		Command::new(program)
			.args(args)
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::piped())
			.output()
			.map_err(|e| format!("{program}: {e}"))
	};
	let failed = |output: &std::process::Output, what: &str| {
		let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
		if said.is_empty() {
			format!("{what} failed ({})", output.status)
		} else {
			format!("{what}: {said}")
		}
	};
	if cfg!(target_os = "macos") {
		let domain = format!("gui/{}", account.uid);
		let plist = user_service_path(&account.home);
		let plist = plist.to_string_lossy();
		let plist: &str = &plist;
		let loaded = run("launchctl", &["bootstrap", domain.as_str(), plist])?;
		if !loaded.status.success() && !user_running() {
			// Loaded already but stopped: start it again.
			let job = format!("{domain}/{LAUNCHD_LABEL}");
			let kicked = run("launchctl", &["kickstart", "-k", job.as_str()])?;
			if !kicked.status.success() {
				return Err(failed(&kicked, "launchctl kickstart"));
			}
		}
	} else if succeeds("systemctl", &["--user", "show-environment"]) {
		let reloaded = run("systemctl", &["--user", "daemon-reload"])?;
		if !reloaded.status.success() {
			return Err(failed(&reloaded, "systemctl --user daemon-reload"));
		}
		let started = run("systemctl", &["--user", "enable", "--now", SYSTEMD_UNIT])?;
		if !started.status.success() {
			return Err(failed(&started, "systemctl --user enable --now"));
		}
	} else {
		start_detached(account)?;
	}
	Ok(())
}

/// Runs `account`'s installed user service as its unit's `ExecStart=` says,
/// for an init system Tern has no unit for (dinit, runit, s6) or a login
/// the systemd user manager does not run for: in a session of its own, its
/// output in [`DETACHED_LOG`], until it stops or the machine restarts. One
/// already running is left so. Blocks for [`DETACHED_GRACE`].
///
/// # Errors
/// The unit cannot be read or names no program, the log cannot be created,
/// the program cannot start, or it stopped within [`DETACHED_GRACE`] (the
/// last line it printed says why).
fn start_detached(account: &Account) -> Result<(), String> {
	if serving(account.uid) {
		return Ok(());
	}
	let unit = user_service_path(&account.home);
	let text = fs::read_to_string(&unit).map_err(|e| format!("{}: {e}", unit.display()))?;
	let words = service_words(&text);
	let (program, args) = words
		.split_first()
		.ok_or_else(|| format!("{} names no program", unit.display()))?;
	let dir = user::Env::current()
		.state_dir("Tern")
		.ok_or("no state directory for the service's log")?;
	let log = dir.join(DETACHED_LOG);
	let output = fs::create_dir_all(&dir)
		.and_then(|()| fs::File::create(&log))
		.map_err(|e| format!("{}: {e}", log.display()))?;
	let stderr = output
		.try_clone()
		.map_err(|e| format!("{}: {e}", log.display()))?;
	let mut command = Command::new(program);
	command
		.args(args)
		.stdin(Stdio::null())
		.stdout(output)
		.stderr(stderr);
	stencil_platform::process::in_new_session(&mut command);
	let mut child = command.spawn().map_err(|e| format!("{program}: {e}"))?;
	tracing::info!(pid = child.id(), "remote service started detached");
	let deadline = Instant::now() + DETACHED_GRACE;
	while Instant::now() < deadline {
		match child.try_wait() {
			Ok(None) => thread::sleep(DETACHED_TICK),
			Ok(Some(status)) => {
				let said = fs::read_to_string(&log).unwrap_or_default();
				let last = said.lines().rev().map(str::trim).find(|l| !l.is_empty());
				return Err(last.map_or_else(
					|| format!("Tern's remote service stopped ({status})"),
					str::to_owned,
				));
			},
			Err(error) => return Err(format!("{program}: {error}")),
		}
	}
	// Reaped once it stops; if this process leaves first, init takes it over.
	Builder::new("tern-remote-reap", Qos::Background)
		.spawn(move || {
			let _ = child.wait();
		})
		.map_err(|e| format!("Tern's remote service runs, but: {e}"))?;
	Ok(())
}

/// Whether a `tern remote serve --user` of user `uid` runs, as `/proc`
/// lists it: one [`start_detached`] started, or one started by hand.
fn serving(uid: libc::uid_t) -> bool {
	let Ok(procs) = fs::read_dir("/proc") else {
		return false;
	};
	procs.flatten().any(|entry| {
		entry
			.file_name()
			.to_str()
			.is_some_and(|name| name.bytes().all(|b| b.is_ascii_digit()))
			&& entry.metadata().is_ok_and(|m| m.uid() == uid)
			&& fs::read(entry.path().join("cmdline")).is_ok_and(|cmdline| serves_user(&cmdline))
	})
}

/// Whether `cmdline` (`/proc/PID/cmdline`: its arguments, each ended by a
/// NUL) runs `tern remote serve --user`, whatever the program's path.
fn serves_user(cmdline: &[u8]) -> bool {
	let mut args = cmdline.split(|&b| b == 0).skip(1);
	args.next() == Some(b"remote".as_slice())
		&& args.next() == Some(b"serve".as_slice())
		&& args.any(|arg| arg == b"--user")
}

/// Whether `program args…` runs and succeeds, its input and output
/// discarded. Blocks.
fn succeeds(program: &str, args: &[&str]) -> bool {
	Command::new(program)
		.args(args)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.is_ok_and(|s| s.success())
}

/// Whether this user's own service runs now, as its service manager says;
/// on Linux, also one outside systemd ([`serving`]). Blocks.
pub(super) fn user_running() -> bool {
	let Some(account) = Account::current() else {
		return false;
	};
	if cfg!(target_os = "macos") {
		let job = format!("gui/{}/{LAUNCHD_LABEL}", account.uid);
		Command::new("launchctl")
			.args(["print", job.as_str()])
			.stdin(Stdio::null())
			.stderr(Stdio::null())
			.output()
			.is_ok_and(|out| {
				out.status.success() && String::from_utf8_lossy(&out.stdout).contains("state = running")
			})
	} else {
		succeeds("systemctl", &["--user", "is-active", "--quiet", SYSTEMD_UNIT])
			|| serving(account.uid)
	}
}

/// Restarts this user's own service when the process serving it runs a
/// build an update has replaced since it started: the service manager
/// keeps the process it started (an always-on Mac runs it for weeks) while
/// updates swap the program under it, so it lacks what came since (one
/// from before Connect from mobile ignores the code a phone brings and
/// refuses the phone). Whether it restarted. Blocks.
///
/// # Errors
/// The service manager could not be asked to restart it, or failed.
pub(super) fn restart_replaced_user() -> Result<bool, String> {
	let Some(account) = Account::current() else {
		return Ok(false);
	};
	let Ok(text) = fs::read_to_string(user_service_path(&account.home)) else {
		return Ok(false);
	};
	let words = service_words(&text);
	let Some(program) = words
		.windows(3)
		.find(|w| w[1] == "remote" && w[2] == "serve")
		.map(|w| PathBuf::from(&w[0]))
	else {
		return Ok(false);
	};
	let Some(pid) = user_pid(&account) else {
		return Ok(false);
	};
	if !runs_replaced(pid, &program) {
		return Ok(false);
	}
	tracing::info!(pid, program = %program.display(), "the remote service runs a replaced build");
	super::update::restart(true).map(|()| true)
}

/// The main process of this user's own service, as its service manager
/// says (`None`: none runs, or one outside systemd).
fn user_pid(account: &Account) -> Option<u32> {
	let (mut command, key) = if cfg!(target_os = "macos") {
		let mut command = Command::new("launchctl");
		command
			.arg("print")
			.arg(format!("gui/{}/{LAUNCHD_LABEL}", account.uid));
		(command, "pid = ")
	} else {
		let mut command = Command::new("systemctl");
		command.args(["--user", "show", "-p", "MainPID", SYSTEMD_UNIT]);
		(command, "MainPID=")
	};
	let output = command
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()
		.filter(|out| out.status.success())?;
	String::from_utf8_lossy(&output.stdout)
		.lines()
		.find_map(|line| line.trim().strip_prefix(key))
		.and_then(|pid| pid.trim().parse().ok())
		.filter(|&pid| pid != 0)
}

/// Whether process `pid` runs an older build than `program` holds now: it
/// started before the program file was made (an update makes a new one,
/// the old bundle renamed aside and later deleted).
#[cfg(target_os = "macos")]
fn runs_replaced(pid: u32, program: &Path) -> bool {
	let Ok(made) = fs::metadata(program).and_then(|m| m.created()) else {
		return false;
	};
	let (Ok(pid), Ok(size)) = (
		libc::c_int::try_from(pid),
		libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()),
	) else {
		return false;
	};
	// SAFETY: the struct is plain data, valid all zeroes.
	let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
	// SAFETY: `info` is writable for `size` bytes, what PROC_PIDTBSDINFO
	// fills.
	let written =
		unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
	if written != size {
		return false;
	}
	let started = std::time::UNIX_EPOCH
		+ Duration::from_secs(info.pbi_start_tvsec)
		+ Duration::from_micros(info.pbi_start_tvusec);
	started < made
}

/// Whether process `pid` runs an older build than the program: the file it
/// started from was renamed aside by an update ([`crate::update::replaced`])
/// or deleted since (`/proc/PID/exe` follows it).
#[cfg(not(target_os = "macos"))]
fn runs_replaced(pid: u32, _program: &Path) -> bool {
	fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| {
		crate::update::replaced(&exe) || exe.to_string_lossy().ends_with(" (deleted)")
	})
}

/// What to do after installing `account`'s user service.
fn user_next(account: &Account) {
	if let Err(why) = super::ensure_sharing_on() {
		eprintln!("\nWARNING: the service will refuse to start: {why}.");
	}
	println!(
		"\nWho may log in: the keys in {} (as {} only).",
		account.home.join(".ssh/authorized_keys").display(),
		account.name
	);
	println!("Start it:");
	if cfg!(target_os = "macos") {
		println!(
			"  launchctl bootstrap gui/{} {}",
			account.uid,
			user_service_path(&account.home).display()
		);
	} else {
		println!("  systemctl --user daemon-reload && systemctl --user enable --now {SYSTEMD_UNIT}");
		println!(
			"and to have it start at boot, without logging in:\n  loginctl enable-linger {}",
			account.name
		);
	}
	println!("Later, `tern remote update` brings it to the newest build.");
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A system service for `/usr/local/bin/tern` in `/etc/tern`.
	fn system<'a>(allow: &'a [String], env: &'a [(String, String)]) -> Service<'a> {
		Service {
			exe: Path::new("/usr/local/bin/tern"),
			state: Path::new(serve::SYSTEM_STATE_DIR),
			pass: false,
			allow,
			env,
			home: None,
		}
	}

	/// Whether `text` has no placeholder left.
	fn filled(text: &str) -> bool {
		!["@TERN@", "@ARGS@", "@ENV@", "@LOG@"]
			.iter()
			.any(|p| text.contains(p))
	}

	/// The service file among `files`.
	fn service_file(files: &[File]) -> &File {
		files
			.iter()
			.find(|f| {
				let p = f.path.to_string_lossy();
				p.contains("Launch") || p.contains("systemd")
			})
			.expect("a service")
	}

	#[test]
	fn install_writes_each_file_once_and_keeps_existing_ones() {
		let dir = tempfile::tempdir().expect("tmp");
		let files = files(&system(&[], &[]), Path::new("/"));
		let service = service_file(&files);
		assert!(service.text.contains("/usr/local/bin/tern") && filled(&service.text));
		assert!(!service.text.contains("--state-dir"), "the default needs no flag");
		std::fs::create_dir_all(dir.path().join("etc/tern")).expect("mkdir");
		std::fs::write(dir.path().join("etc/tern/access.toml"), "# mine\n").expect("policy");
		for file in &files {
			let wrote = install(dir.path(), file).expect("installs");
			assert_eq!(wrote, !file.path.ends_with("access.toml"), "{}", file.path.display());
		}
		assert_eq!(
			std::fs::read_to_string(dir.path().join("etc/tern/access.toml")).expect("read"),
			"# mine\n",
			"a policy is never overwritten"
		);
		assert!(
			files
				.iter()
				.all(|f| !install(dir.path(), f).expect("again")),
			"a second run changes nothing"
		);
		// Without --allow the policy allows nobody.
		let policy = Policy::parse(&policy_text(&[])).expect("parses");
		assert!(policy.is_empty());
	}

	#[test]
	fn allow_writes_a_rule_letting_that_users_keys_act_as_them_only() {
		let dir = tempfile::tempdir().expect("tmp");
		let prefix = dir.path().join("root");
		let state = dir.path().join("state");
		let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let parsed = parse(&args(&["--state-dir", &state.to_string_lossy(), "--allow", "alice"]))
			.expect("parses");
		assert_eq!(parsed.allow, ["alice"]);
		let service = Service { state: &state, pass: true, ..system(&parsed.allow, &[]) };
		for file in files(&service, Path::new("/")) {
			assert!(install(&prefix, &file).expect("installs"));
		}
		let access = under(&prefix, &state.join(policy::FILE_NAME));
		let policy = Policy::load(&access).expect("the loader accepts it");
		assert!(policy.allows(Method::SshKey, "SHA256:alices-key", "alice", 1001));
		assert!(!policy.allows(Method::SshKey, "SHA256:alices-key", "bob", 1002), "only alice");
		assert!(!policy.allows(Method::Tailscale, "alice@github", "alice", 1001), "only keys");
		assert!(!policy.allows(Method::SshKey, "SHA256:alices-key", "root", 0));
		assert_eq!(policy.default_user(Method::SshKey, "SHA256:alices-key"), Some("alice"));
		// The service is told where its state is.
		let unit = if cfg!(target_os = "macos") {
			prefix.join(LAUNCHD_PLIST_PATH)
		} else {
			prefix.join(SYSTEMD_UNIT_PATH)
		};
		let text = std::fs::read_to_string(unit).expect("the service");
		assert_eq!(installed_in(&text), Installed { user: false, state_dir: Some(state) });
		assert!(parse(&args(&["--state-dir", "relative"])).is_err(), "the unit needs a full path");
		assert!(parse(&args(&["--user", "--allow", "alice"])).is_err(), "user mode serves only you");
	}

	#[test]
	fn without_a_choice_the_policy_allows_nobody_and_the_warning_says_how_to_fix_it() {
		let policy = Policy::parse(&policy_text(&[])).expect("parses");
		assert!(policy.is_empty(), "never allow-all by default");
		let warning = nobody_warning(Path::new("/etc/tern/access.toml"), "carol");
		assert!(warning.contains("allows nobody"), "{warning}");
		// Rerunning would keep the policy as it is: the only fix is the edit.
		assert!(!warning.contains("--allow"), "{warning}");
		// The rule it prints is one the loader accepts and that lets carol in.
		let printed = warning
			.lines()
			.skip_while(|l| !l.contains("Keys in carol's"))
			.take_while(|l| !l.trim().is_empty())
			.map(str::trim)
			.collect::<Vec<_>>()
			.join("\n");
		let fixed = Policy::parse(&printed).expect("a valid rule");
		assert!(fixed.allows(Method::SshKey, "SHA256:k", "carol", 1003), "{printed}");
		assert!(!fixed.allows(Method::SshKey, "SHA256:k", "dave", 1004), "{printed}");
		assert!(!admits(&policy, "carol") && admits(&fixed, "carol"));
	}

	#[test]
	fn a_user_service_starts_with_the_users_manager_without_sudo() {
		let home = Path::new("/home/alice");
		let env = [(String::from("HTTPS_PROXY"), String::from("http://u:p@proxy:3128"))];
		let service = Service {
			exe:   Path::new("/home/alice/.local/bin/tern"),
			state: Path::new("/home/alice/.config/tern"),
			pass:  true,
			allow: &[],
			env:   &env,
			home:  Some(home),
		};
		let files = files(&service, Path::new("/"));
		assert_eq!(files.len(), 1, "only the service: no PAM profile or system policy");
		let file = &files[0];
		assert_eq!(file.path, user_service_path(home));
		assert!(file.path.starts_with(home));
		assert_eq!(file.mode, 0o600, "proxy credentials stay private");
		assert!(filled(&file.text));
		assert_eq!(installed_in(&file.text), Installed {
			user:      true,
			state_dir: Some(PathBuf::from("/home/alice/.config/tern")),
		});
		if cfg!(target_os = "macos") {
			assert!(file.text.contains("<string>--user</string>"));
			assert!(file.text.contains("<key>HTTPS_PROXY</key>"));
		}
		// The systemd user unit (what Linux installs), whatever this OS.
		let text = unit(USER_UNIT, &service, &[
			String::from("--state-dir"),
			String::from("/home/alice/.config/tern"),
		]);
		assert!(filled(&text));
		let exec = text
			.lines()
			.find_map(|l| l.strip_prefix("ExecStart="))
			.expect("ExecStart");
		assert_eq!(systemd_words(exec), [
			"/home/alice/.local/bin/tern",
			"remote",
			"serve",
			"--user",
			"--state-dir",
			"/home/alice/.config/tern"
		]);
		let wanted: Vec<&str> = text
			.lines()
			.filter(|l| l.starts_with("WantedBy="))
			.collect();
		assert_eq!(wanted, ["WantedBy=default.target"], "user managers never start multi-user");
		assert!(text.contains("\nKillMode=process\n"), "the session daemon outlives a stop");
		assert!(text.contains("\nEnvironment=HTTPS_PROXY=http://u:p@proxy:3128\n"));
	}

	#[test]
	fn state_directories_with_awkward_names_survive_the_service_file() {
		for dir in ["/home/me/tern state", "/srv/100%/$HOME/\"x\"", "/a&b<c>"] {
			let service = Service { state: Path::new(dir), pass: true, ..system(&[], &[]) };
			let files = files(&service, Path::new("/"));
			let installed = installed_in(&service_file(&files).text);
			assert_eq!(installed.state_dir, Some(PathBuf::from(dir)));
			// The systemd unit too, whatever this OS installs.
			let text = unit(UNIT, &service, &[String::from("--state-dir"), String::from(dir)]);
			assert_eq!(installed_in(&text).state_dir, Some(PathBuf::from(dir)), "{text}");
		}
	}

	#[test]
	fn only_a_user_service_counts_as_one_running_outside_systemd() {
		assert!(serves_user(b"/home/me/.local/bin/tern\0remote\0serve\0--user\0"));
		assert!(serves_user(b"tern\0remote\0serve\0--state-dir\0/home/me/s\0--user\0"));
		// The system service, other remote commands and stray words don't.
		assert!(!serves_user(b"/usr/bin/tern\0remote\0serve\0"));
		assert!(!serves_user(b"tern\0remote\0install\0--user\0"));
		assert!(!serves_user(b"tern\0--user\0remote\0serve\0"));
		// A zombie's command line is empty.
		assert!(!serves_user(b""));
	}

	#[test]
	fn the_pam_profile_follows_the_host_not_the_staging_prefix() {
		let debian = tempfile::tempdir().expect("tmp");
		std::fs::create_dir_all(debian.path().join("etc/pam.d")).expect("mkdir");
		std::fs::write(debian.path().join("etc/pam.d/common-account"), "").expect("stack");
		assert_eq!(linux_pam(debian.path()), PAM_DEBIAN);
		let redhat = tempfile::tempdir().expect("tmp");
		assert_eq!(linux_pam(redhat.path()), PAM_REDHAT);
		// Staging into an empty prefix on a Debian host still stages the
		// Debian profile.
		if !cfg!(target_os = "macos") {
			let staged = files(&system(&[], &[]), debian.path());
			let pam = staged
				.iter()
				.find(|f| f.path == Path::new("/").join(PAM_PATH))
				.expect("a PAM profile");
			assert_eq!(pam.text, PAM_DEBIAN);
		}
		// Every profile carries the credential stack pam_setcred needs and
		// the account checks.
		for profile in [PAM_DEBIAN, PAM_REDHAT, PAM_MACOS] {
			let has = |kind: &str| {
				profile.lines().any(|l| {
					l.split_whitespace().next() == Some(kind)
						|| l.starts_with(&format!("@include common-{kind}"))
				})
			};
			assert!(has("auth") && has("account") && has("session"), "{profile}");
		}
	}

	/// A service process that started before its program file was made
	/// (an update made it since) runs a replaced build; one started after
	/// it runs the installed one.
	#[cfg(target_os = "macos")]
	#[test]
	fn a_service_started_before_its_program_was_made_runs_a_replaced_build() {
		let dir = tempfile::tempdir().expect("tmp");
		let before = dir.path().join("before");
		fs::write(&before, "old").expect("write");
		thread::sleep(Duration::from_millis(20));
		let mut child = Command::new("/bin/sleep").arg("5").spawn().expect("sleep");
		thread::sleep(Duration::from_millis(20));
		let after = dir.path().join("after");
		fs::write(&after, "new").expect("write");
		let (old, new) = (runs_replaced(child.id(), &before), runs_replaced(child.id(), &after));
		let _ = child.kill();
		let _ = child.wait();
		assert!(!old, "it started after its program was made");
		assert!(new, "its program was made after it started");
	}

	/// A service process whose program an update renamed aside runs a
	/// replaced build.
	#[cfg(target_os = "linux")]
	#[test]
	fn a_service_whose_program_was_set_aside_runs_a_replaced_build() {
		let dir = tempfile::tempdir().expect("tmp");
		let program = dir.path().join("sleep");
		fs::copy("/bin/sleep", &program).expect("copy");
		let mut child = Command::new(&program).arg("5").spawn().expect("sleep");
		let current = runs_replaced(child.id(), &program);
		fs::rename(&program, dir.path().join(".sleep.old-1")).expect("set aside");
		let aside = runs_replaced(child.id(), &program);
		let _ = child.kill();
		let _ = child.wait();
		assert!(!current, "it runs the program as installed");
		assert!(aside, "its program was set aside");
	}
}
