//! `tern ssh [SSH ARGUMENTS…]`: pure-Rust SSH terminfo wrapper.
//!
//! `ssh` forwards `TERM` to the remote host but not `TERMINFO`. A Tern pane's
//! `TERM=xterm-kitty` names a compiled entry in Tern's own `TERMINFO`
//! directory that most remote hosts lack (breaking cursor movement and color),
//! so the first session with a pseudoterminal on a host copies the compiled
//! entry into `~/.terminfo/<first>/<TERM>` and `~/.terminfo/<hex>/<TERM>` over
//! a short-lived `ControlMaster` connection that the session then shares. Hosts
//! that cannot accept the entry fall back to `TERM=xterm-256color`, and
//! `COLORTERM`, `TERM_PROGRAM`, and `TERM_PROGRAM_VERSION` are sent via
//! `SendEnv`.

use std::{
	ffi::{OsStr, OsString},
	fs,
	io::{self, Write as _},
	path::{Path, PathBuf},
	process::{Command, ExitCode},
};

/// `SendEnv` option passed to ssh so hosts whose `AcceptEnv` permits it receive
/// Tern's terminal identity and truecolor capability.
const SEND_ENV: &str = "SendEnv COLORTERM TERM_PROGRAM TERM_PROGRAM_VERSION";

/// Marker echoed by the remote shell once the terminfo entry has been verified
/// and atomically moved into place.
#[cfg(unix)]
const MARKER: &str = "terminfo-installed";

/// Fallback `TERM` used when the remote host cannot store Tern's terminfo entry
/// or when the entry is unavailable locally.
const FALLBACK_TERM: &str = "xterm-256color";

/// Parsed SSH command line split into options, destination and remote command
/// word count, matching OpenSSH `ssh.c`'s `getopt` handling.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedSshArgs {
	/// Option arguments from both before and after the destination, without
	/// any `--` terminator.
	options:       Vec<OsString>,
	/// Target host / `user@host` destination.
	dest:          OsString,
	/// Number of remote command words following the destination and trailing
	/// options.
	command_count: usize,
	/// `false` when the user passed `-M`, `-S`, `-n` or `-w`, preventing us
	/// from opening our own `ControlMaster` connection.
	own:           bool,
}

/// Subset of `ssh -G` output used to determine PTY allocation and cache key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SshConfig {
	user: String,
	hostname: String,
	port: String,
	request_tty: String,
	session_type: String,
	fork_after_authentication: String,
	stdin_null: String,
	remote_command: String,
}

/// Runs `ssh` with the arguments after `tern ssh`, carrying Tern's terminfo
/// entry to the host when appropriate. Returns only if `ssh` cannot start or
/// fails to connect during terminfo upload.
pub fn main() -> ExitCode {
	let args: Vec<OsString> = std::env::args_os().skip(2).collect();
	#[cfg(unix)]
	{
		run_unix(&args)
	}
	#[cfg(not(unix))]
	{
		run_windows(&args)
	}
}

/// Unix implementation: parses SSH options, queries `ssh -G`, checks the
/// per-host cache, uploads terminfo over a `ControlMaster` socket when needed,
/// and `exec`s into `ssh`.
#[cfg(unix)]
fn run_unix(args: &[OsString]) -> ExitCode {
	use std::io::IsTerminal as _;

	let Some(term) = std::env::var("TERM").ok().filter(|t| valid_term(t)) else {
		return exec_passthrough(args);
	};

	let first = term.as_bytes()[0] as char;
	let terminfo_dir = resolve_unix_terminfo_dir();
	let entry_bytes = terminfo_dir
		.as_deref()
		.filter(|dir| !dir.as_os_str().is_empty())
		.map(|dir| dir.join(first.to_string()).join(&term))
		.filter(|path| path.is_file())
		.and_then(|path| fs::read(path).ok());

	if entry_bytes.is_none() && term != "xterm-kitty" {
		// Another terminal's TERM is not ours to change.
		return exec_passthrough(args);
	}

	let Some(parsed) = split_ssh_args(args) else {
		return exec_passthrough(args);
	};
	let Some(config) = query_ssh_config(&parsed) else {
		return exec_passthrough(args);
	};
	if !allocates_pty(&config, parsed.command_count, io::stdin().is_terminal()) {
		return exec_passthrough(args);
	}

	let Some(entry_bytes) = entry_bytes else {
		stencil_trace::errln!(
			"ssh: no {term} terminfo entry to install on {}; using TERM={FALLBACK_TERM}",
			config.hostname,
		);
		return exec_with_term(FALLBACK_TERM, None, args);
	};

	let key = host_cache_key(&config);
	let checksum = entry_checksum(&entry_bytes);
	let hosts_path = host_cache_path();
	let cached = hosts_path
		.as_deref()
		.and_then(|path| lookup_host_cache(path, &key));

	if cached.as_deref() == Some(checksum.as_str()) {
		return exec_with_term(&term, None, args);
	}
	if cached.as_deref() == Some("no") || !parsed.own {
		return exec_with_term(FALLBACK_TERM, None, args);
	}

	let Ok(temp_dir) = create_socket_dir() else {
		return exec_with_term(FALLBACK_TERM, None, args);
	};
	let socket = temp_dir.join("socket");

	let final_term = match upload_terminfo(&parsed, &config, &socket, &term, &entry_bytes) {
		UploadOutcome::Installed => {
			if let Some(path) = hosts_path.as_deref() {
				record_host_cache(path, &key, &checksum);
			}
			term.as_str()
		},
		UploadOutcome::ConnectFailed => {
			// ssh already printed why; don't connect a second time.
			let _ = fs::remove_dir_all(&temp_dir);
			return ExitCode::from(255);
		},
		UploadOutcome::Rejected => {
			if let Some(path) = hosts_path.as_deref() {
				record_host_cache(path, &key, "no");
			}
			stencil_trace::errln!(
				"ssh: could not install the {term} terminfo entry on {}; using TERM={FALLBACK_TERM}",
				config.hostname,
			);
			FALLBACK_TERM
		},
		UploadOutcome::Dropped => {
			// Connection dropped mid-upload: leave the host uncached so the next
			// session tries again.
			stencil_trace::errln!(
				"ssh: could not install the {term} terminfo entry on {}; using TERM={FALLBACK_TERM}",
				config.hostname,
			);
			FALLBACK_TERM
		},
	};

	schedule_socket_dir_cleanup(&temp_dir);
	exec_with_term(final_term, Some(&socket), args)
}

/// Windows implementation: replaces `TERM` with `xterm-256color` and passes
/// `SendEnv` when `TERM` names Tern's own entry (or `xterm-kitty` with a
/// missing entry), matching the PowerShell integration.
#[cfg(not(unix))]
fn run_windows(args: &[OsString]) -> ExitCode {
	let term = std::env::var("TERM").ok();
	let has_entry = term.as_deref().is_some_and(|t| {
		valid_term(t)
			&& std::env::var_os("TERMINFO")
				.filter(|dir| !dir.is_empty())
				.map(|dir| {
					let first = t.as_bytes()[0] as char;
					PathBuf::from(dir).join(first.to_string()).join(t)
				})
				.is_some_and(|p| p.is_file())
	});

	if !has_entry {
		if term.as_deref() != Some("xterm-kitty") {
			return exec_passthrough(args);
		}
		stencil_trace::errln!(
			"ssh: no xterm-kitty terminfo entry in TERMINFO; using TERM={FALLBACK_TERM}",
		);
	}

	let mut cmd = base_ssh_command();
	cmd.env("TERM", FALLBACK_TERM)
		.args(["-o", SEND_ENV])
		.args(args);
	crate::exec::replace(&mut cmd, "ssh")
}

/// Builds a `Command` for `ssh` with `OSC7577_TOKEN` stripped so a local
/// program-resume token never leaks off this machine.
fn base_ssh_command() -> Command {
	let mut cmd = Command::new("ssh");
	cmd.env_remove(stencil_term::resume::TOKEN_ENV);
	cmd
}

/// Replaces this process with plain `ssh <args>` (only `OSC7577_TOKEN`
/// stripped).
fn exec_passthrough(args: &[OsString]) -> ExitCode {
	let mut cmd = base_ssh_command();
	cmd.args(args);
	crate::exec::replace(&mut cmd, "ssh")
}

/// Replaces this process with `ssh` using `TERM=term`, `SendEnv`, and an
/// optional `ControlMaster` socket to share.
#[cfg(unix)]
fn exec_with_term(term: &str, socket: Option<&Path>, args: &[OsString]) -> ExitCode {
	let mut cmd = base_ssh_command();
	cmd.env("TERM", term);
	if let Some(sock) = socket {
		cmd.args(["-o", "ControlMaster=no", "-S"]).arg(sock);
	}
	cmd.args(["-o", SEND_ENV]).args(args);
	crate::exec::replace(&mut cmd, "ssh")
}

/// Locates `TERMINFO`, installing Tern's compiled terminfo entry via
/// `stencil-term` when `TERMINFO` is unset in the environment.
#[cfg(unix)]
fn resolve_unix_terminfo_dir() -> Option<PathBuf> {
	if let Some(dir) = std::env::var_os("TERMINFO") {
		return Some(PathBuf::from(dir));
	}
	// Probing `stencil_term::ssh_command` lazily ensures the compiled terminfo
	// entry is installed in `<cache_dir>/stencil-term/terminfo` and exposes
	// its path without spawning a subprocess.
	let probe = stencil_term::ssh_command(std::iter::empty::<&str>());
	probe
		.get_envs()
		.find(|(k, _)| *k == OsStr::new("TERMINFO"))
		.and_then(|(_, v)| v.map(PathBuf::from))
}

/// Returns `true` when `term` contains only safe terminfo entry characters
/// (`[A-Za-z0-9._+-]+`).
fn valid_term(term: &str) -> bool {
	!term.is_empty()
		&& term
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

/// Classification of a single OpenSSH short option letter (matching OpenSSH
/// `ssh.c`'s `getopt` string).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OptKind {
	/// Valid boolean flag that keeps `ControlMaster` upload enabled.
	Flag,
	/// Valid boolean flag that prevents `ControlMaster` upload (`-M`, `-n`).
	FlagNoOwn,
	/// Valid option taking a value that keeps `ControlMaster` upload enabled.
	Value,
	/// Valid option taking a value that prevents `ControlMaster` upload (`-S`,
	/// `-w`).
	ValueNoOwn,
	/// Valid option that means no interactive session (`-G`, `-N`, `-O`, `-Q`,
	/// `-V`, `-W`, `-f`, `-s`), or unknown option: pass through untouched.
	Bail,
}

const fn classify_ssh_opt(opt: u8) -> OptKind {
	match opt {
		b'1' | b'2' | b'4' | b'6' | b'a' | b'g' | b'k' | b'q' | b't' | b'v' | b'x' | b'A' | b'C'
		| b'K' | b'T' | b'X' | b'Y' | b'y' => OptKind::Flag,
		b'M' | b'n' => OptKind::FlagNoOwn,
		b'b' | b'c' | b'e' | b'i' | b'l' | b'm' | b'o' | b'p' | b'B' | b'D' | b'E' | b'F' | b'I'
		| b'J' | b'L' | b'P' | b'R' => OptKind::Value,
		b'S' | b'w' => OptKind::ValueNoOwn,
		_ => OptKind::Bail,
	}
}

/// Splits SSH arguments into options, destination and remote command count.
///
/// Returns `None` on options that disable interactive sessions (`-G`, `-N`,
/// `-O`, `-Q`, `-V`, `-W`, `-f`, `-s`), unknown options, missing option
/// arguments, or a missing destination.
fn split_ssh_args(args: &[OsString]) -> Option<ParsedSshArgs> {
	let mut options = Vec::new();
	let mut own = true;
	let mut idx = 0;

	let ended = scan_ssh_options(args, &mut idx, &mut options, &mut own)?;
	let dest = args.get(idx)?.clone();
	idx += 1;

	if !ended && idx < args.len() {
		scan_ssh_options(args, &mut idx, &mut options, &mut own)?;
	}

	let command_count = args.len() - idx;
	Some(ParsedSshArgs { options, dest, command_count, own })
}

/// Scans leading SSH options starting at `*idx`, appending option tokens
/// (without any `--` terminator) to `options`. Returns `Some(true)` if `--`
/// terminated option scanning, `Some(false)` if a non-option argument was
/// reached, or `None` on a bail-out / invalid option.
fn scan_ssh_options(
	args: &[OsString],
	idx: &mut usize,
	options: &mut Vec<OsString>,
	own: &mut bool,
) -> Option<bool> {
	while *idx < args.len() {
		let arg = &args[*idx];
		let Some(bytes) = os_str_bytes(arg) else {
			return Some(false);
		};
		if bytes == b"--" {
			*idx += 1;
			return Some(true);
		}
		if bytes.len() < 2 || bytes[0] != b'-' {
			return Some(false);
		}

		options.push(arg.clone());
		*idx += 1;

		let mut j = 1;
		while j < bytes.len() {
			match classify_ssh_opt(bytes[j]) {
				OptKind::Flag => j += 1,
				OptKind::FlagNoOwn => {
					*own = false;
					j += 1;
				},
				OptKind::Value => {
					if j + 1 == bytes.len() {
						let val = args.get(*idx)?;
						options.push(val.clone());
						*idx += 1;
					}
					break;
				},
				OptKind::ValueNoOwn => {
					*own = false;
					if j + 1 == bytes.len() {
						let val = args.get(*idx)?;
						options.push(val.clone());
						*idx += 1;
					}
					break;
				},
				OptKind::Bail => return None,
			}
		}
	}
	Some(false)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_wraps, reason = "non-Unix OsStr may not be UTF-8")]
fn os_str_bytes(s: &OsStr) -> Option<&[u8]> {
	use std::os::unix::ffi::OsStrExt as _;
	Some(s.as_bytes())
}

#[cfg(not(unix))]
fn os_str_bytes(s: &OsStr) -> Option<&[u8]> {
	s.to_str().map(str::as_bytes)
}

/// Runs `ssh -G <options> -- <dest>` and parses the resolved configuration.
#[cfg(unix)]
fn query_ssh_config(parsed: &ParsedSshArgs) -> Option<SshConfig> {
	use std::process::Stdio;

	let output = base_ssh_command()
		.arg("-G")
		.args(&parsed.options)
		.arg("--")
		.arg(&parsed.dest)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	if !output.status.success() {
		return None;
	}
	let text = String::from_utf8_lossy(&output.stdout);
	Some(parse_ssh_config(&text))
}

/// Parses `ssh -G` stdout lines (`<key> <value>`).
fn parse_ssh_config(output: &str) -> SshConfig {
	let mut cfg = SshConfig::default();
	for line in output.lines() {
		let line = line.trim();
		let Some((name, value)) = line.split_once(|c: char| c.is_ascii_whitespace()) else {
			continue;
		};
		let value = value.trim_start();
		match name {
			"user" => value.clone_into(&mut cfg.user),
			"hostname" => value.clone_into(&mut cfg.hostname),
			"port" => value.clone_into(&mut cfg.port),
			"requesttty" => value.clone_into(&mut cfg.request_tty),
			"sessiontype" => value.clone_into(&mut cfg.session_type),
			"forkafterauthentication" => value.clone_into(&mut cfg.fork_after_authentication),
			"stdinnull" => value.clone_into(&mut cfg.stdin_null),
			"remotecommand" => value.clone_into(&mut cfg.remote_command),
			_ => {},
		}
	}
	cfg
}

/// Reports whether `ssh` will allocate a remote pseudoterminal, matching
/// OpenSSH `ssh.c`'s rules.
fn allocates_pty(config: &SshConfig, command_count: usize, stdin_is_tty: bool) -> bool {
	if !matches!(config.session_type.as_str(), "" | "default") {
		return false;
	}
	if matches!(config.fork_after_authentication.as_str(), "yes" | "true") {
		return false;
	}
	match config.request_tty.as_str() {
		"force" => true,
		"no" | "false" => false,
		"yes" | "true" => stdin_is_tty && config.stdin_null != "yes",
		_ => {
			stdin_is_tty
				&& config.stdin_null != "yes"
				&& command_count == 0
				&& config.remote_command.is_empty()
		},
	}
}

/// Stable checksum of the compiled terminfo entry bytes, stored in the host
/// cache so updated entries are re-uploaded automatically.
fn entry_checksum(bytes: &[u8]) -> String {
	format!("{:016x}:{}", stencil_hash::stable_hash(bytes), bytes.len())
}

/// Builds the per-host cache key `<user>@<hostname>:<port>`.
fn host_cache_key(config: &SshConfig) -> String {
	format!("{}@{}:{}", config.user, config.hostname, config.port)
}

/// Path to the per-user SSH terminfo host cache
/// (`<cache_dir>/stencil-term/ssh-hosts`).
#[cfg(unix)]
fn host_cache_path() -> Option<PathBuf> {
	stencil_sys::user::Env::current()
		.cache_dir("stencil-term")
		.map(|dir| dir.join("ssh-hosts"))
}

/// Reads the last recorded status for `key` from `path`, if present.
fn lookup_host_cache(path: &Path, key: &str) -> Option<String> {
	let contents = fs::read_to_string(path).ok()?;
	let mut found = None;
	for line in contents.lines() {
		let Some((name, value)) = line.split_once(|c: char| c.is_ascii_whitespace()) else {
			continue;
		};
		if name == key {
			found = Some(value.trim().to_owned());
		}
	}
	found
}

/// Appends `<key> <value>\n` to the host cache file, silently ignoring I/O
/// failures (e.g. read-only cache directories).
fn record_host_cache(path: &Path, key: &str, value: &str) {
	if let Some(parent) = path.parent() {
		let _ = fs::create_dir_all(parent);
	}
	let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) else {
		return;
	};
	let _ = writeln!(file, "{key} {value}");
}

/// Outcome of uploading the terminfo entry over a `ControlMaster` connection.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UploadOutcome {
	/// Entry copied, verified by byte size, and moved into `~/.terminfo`.
	Installed,
	/// No `ControlMaster` socket was created and ssh exited 255 (connection
	/// failure already reported by ssh).
	ConnectFailed,
	/// Remote host ran the script but could not write `~/.terminfo`.
	Rejected,
	/// Connection dropped mid-transfer (exit 255 after socket creation).
	Dropped,
}

/// Uploads `entry_bytes` to `~/.terminfo/<first>/<term>` and
/// `~/.terminfo/<hex>/<term>` over a new `ControlMaster` connection at
/// `socket`.
#[cfg(unix)]
fn upload_terminfo(
	parsed: &ParsedSshArgs,
	config: &SshConfig,
	socket: &Path,
	term: &str,
	entry_bytes: &[u8],
) -> UploadOutcome {
	use std::process::Stdio;

	let first_byte = term.as_bytes()[0];
	let first = first_byte as char;
	let hashed = format!("{first_byte:x}");
	let size = entry_bytes.len();
	let remote_cmd = format!(
		"sh -c 'e={first}/{term} h={hashed}/{term} n={size}; exec 2>/dev/null; t=$HOME/.terminfo; \
		 mkdir -p \"$t/${{e%/*}}\" \"$t/${{h%/*}}\" && cat > \"$t/$e.$$\" && [ $(wc -c < \
		 \"$t/$e.$$\") -eq \"$n\" ] && cp \"$t/$e.$$\" \"$t/$h.$$\" && mv -f \"$t/$e.$$\" \"$t/$e\" \
		 && mv -f \"$t/$h.$$\" \"$t/$h\" && echo {MARKER}; rm -f \"$t/$e.$$\" \"$t/$h.$$\"'"
	);

	let mut cmd = base_ssh_command();
	cmd.args(["-o", "ControlPersist=10", "-o", "ClearAllForwardings=yes"]);
	if !config.remote_command.is_empty() {
		cmd.args(["-o", "RemoteCommand=none"]);
	}
	cmd.arg("-M")
		.arg("-S")
		.arg(socket)
		.args(&parsed.options)
		.arg("-T")
		.arg("--")
		.arg(&parsed.dest)
		.arg(&remote_cmd)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::inherit());

	let Ok(mut child) = cmd.spawn() else {
		return UploadOutcome::Dropped;
	};
	if let Some(mut stdin) = child.stdin.take() {
		let _ = stdin.write_all(entry_bytes);
	}
	let Ok(output) = child.wait_with_output() else {
		return UploadOutcome::Dropped;
	};

	let stdout = String::from_utf8_lossy(&output.stdout);
	if stdout.contains(MARKER) {
		return UploadOutcome::Installed;
	}
	let code = output.status.code();
	if !socket.exists() && code == Some(255) {
		return UploadOutcome::ConnectFailed;
	}
	if code == Some(255) {
		UploadOutcome::Dropped
	} else {
		UploadOutcome::Rejected
	}
}

/// Creates a private (`0o700`) temporary directory under `/tmp` for the
/// `ControlMaster` Unix socket (kept short for macOS's 104-byte `SUN_LEN`
/// limit).
#[cfg(unix)]
fn create_socket_dir() -> io::Result<PathBuf> {
	use std::os::unix::fs::DirBuilderExt as _;

	const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
	for _ in 0..32 {
		let mut raw = [0u8; 6];
		getrandom::fill(&mut raw).map_err(|e| io::Error::other(e.to_string()))?;
		let mut suffix = String::with_capacity(6);
		for byte in raw {
			suffix.push(ALPHABET[usize::from(byte) % ALPHABET.len()] as char);
		}
		let dir = PathBuf::from(format!("/tmp/ssh-terminfo.{suffix}"));
		match fs::DirBuilder::new().mode(0o700).create(&dir) {
			Ok(()) => return Ok(dir),
			Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {},
			Err(err) => return Err(err),
		}
	}
	Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create ssh-terminfo socket dir"))
}

/// Schedules removal of the temporary `ControlMaster` socket directory after
/// the `exec`'d `ssh` process has attached to it.
#[cfg(unix)]
fn schedule_socket_dir_cleanup(dir: &Path) {
	use std::process::Stdio;

	let _ = Command::new("sh")
		.args(["-c", "trap '' HUP; sleep 15; rm -rf -- \"$1\"", "_"])
		.arg(dir)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.spawn();
}

#[cfg(test)]
mod tests {
	use super::*;

	fn os(slice: &[&str]) -> Vec<OsString> {
		slice.iter().map(OsString::from).collect()
	}

	#[test]
	fn valid_term_accepts_safe_names_and_rejects_shell_chars() {
		assert!(valid_term("xterm-kitty"));
		assert!(valid_term("xterm-256color"));
		assert!(valid_term("tmux+256color"));
		assert!(valid_term("rxvt_unicode.256"));
		assert!(!valid_term(""));
		assert!(!valid_term("xterm/kitty"));
		assert!(!valid_term("xterm;rm"));
		assert!(!valid_term("xterm kitty"));
	}

	#[test]
	fn split_ssh_args_handles_options_both_sides_of_dest() {
		let parsed =
			split_ssh_args(&os(&["-p", "2222", "box", "-tt", "--", "htop"])).expect("valid ssh args");
		assert_eq!(parsed.options, os(&["-p", "2222", "-tt"]));
		assert_eq!(parsed.dest, OsString::from("box"));
		assert_eq!(parsed.command_count, 1);
		assert!(parsed.own);

		// Clustered flags and inline option values.
		let parsed =
			split_ssh_args(&os(&["-tp2222", "-oSendEnv=FOO", "user@host"])).expect("clustered flags");
		assert_eq!(parsed.options, os(&["-tp2222", "-oSendEnv=FOO"]));
		assert_eq!(parsed.dest, OsString::from("user@host"));
		assert_eq!(parsed.command_count, 0);
		assert!(parsed.own);

		// `--` before dest prevents scanning remote command `-N` as an ssh
		// option.
		let parsed =
			split_ssh_args(&os(&["-tt", "--", "box", "-N"])).expect("double dash ends options");
		assert_eq!(parsed.options, os(&["-tt"]));
		assert_eq!(parsed.dest, OsString::from("box"));
		assert_eq!(parsed.command_count, 1);
		assert!(parsed.own);

		// `-M`, `-S`, `-n`, `-w` clear `own`.
		for args in [
			&["-M", "box"][..],
			&["-S", "/tmp/s", "box"][..],
			&["-n", "box"][..],
			&["-w", "0:0", "box"][..],
			&["-MS/tmp/s", "box"][..],
		] {
			let parsed = split_ssh_args(&os(args)).expect("valid non-own args");
			assert!(!parsed.own, "expected own=false for {args:?}");
		}

		// Bail-out options, unknown options, missing arg or missing dest return
		// None.
		for args in [
			&[][..],
			&["-tt"][..],
			&["-p"][..],
			&["-G", "box"][..],
			&["-N", "box"][..],
			&["-O", "check", "box"][..],
			&["-Q", "cipher"][..],
			&["-V"][..],
			&["-W", "h:22", "box"][..],
			&["-f", "box"][..],
			&["-s", "box", "sftp"][..],
			&["-Z", "box"][..],
			&["box", "-N"][..],
		] {
			assert_eq!(split_ssh_args(&os(args)), None, "expected None for {args:?}");
		}
	}

	#[test]
	fn parse_ssh_config_and_pty_allocation_rules() {
		let sample = "\
user alice
hostname 10.0.0.5
port 2222
requesttty auto
sessiontype default
forkafterauthentication no
stdinnull no
";
		let cfg = parse_ssh_config(sample);
		assert_eq!(host_cache_key(&cfg), "alice@10.0.0.5:2222");
		assert!(allocates_pty(&cfg, 0, true));
		assert!(!allocates_pty(&cfg, 0, false));
		assert!(!allocates_pty(&cfg, 1, true));

		// `requesttty force` allocates a PTY even with a command and non-tty
		// stdin.
		let mut forced = cfg.clone();
		forced.request_tty = "force".to_owned();
		assert!(allocates_pty(&forced, 1, false));

		// `requesttty yes` allocates with a command when stdin is a tty.
		let mut yes = cfg.clone();
		yes.request_tty = "yes".to_owned();
		assert!(allocates_pty(&yes, 1, true));
		assert!(!allocates_pty(&yes, 1, false));

		// `requesttty no`, `sessiontype none`, `forkafterauthentication yes`,
		// `stdinnull yes`, or `remotecommand` (with `auto`) skip PTY.
		let mut no = cfg.clone();
		no.request_tty = "no".to_owned();
		assert!(!allocates_pty(&no, 0, true));

		let mut no_session = cfg.clone();
		no_session.session_type = "none".to_owned();
		assert!(!allocates_pty(&no_session, 0, true));

		let mut forked = cfg.clone();
		forked.fork_after_authentication = "yes".to_owned();
		assert!(!allocates_pty(&forked, 0, true));

		let mut stdin_null = cfg.clone();
		stdin_null.stdin_null = "yes".to_owned();
		assert!(!allocates_pty(&stdin_null, 0, true));

		let mut remote_cmd = cfg;
		remote_cmd.remote_command = "htop".to_owned();
		assert!(!allocates_pty(&remote_cmd, 0, true));
	}

	#[test]
	fn host_cache_lookup_uses_last_entry_for_host() {
		let dir = tempfile::tempdir().expect("tempdir");
		let cache = dir.path().join("ssh-hosts");

		assert_eq!(lookup_host_cache(&cache, "alice@box:22"), None);

		let sum1 = entry_checksum(b"entry-v1");
		let sum2 = entry_checksum(b"entry-v2");
		assert_ne!(sum1, sum2);

		record_host_cache(&cache, "alice@box:22", &sum1);
		record_host_cache(&cache, "bob@other:22", "no");
		record_host_cache(&cache, "alice@box:22", &sum2);

		assert_eq!(lookup_host_cache(&cache, "alice@box:22").as_deref(), Some(sum2.as_str()));
		assert_eq!(lookup_host_cache(&cache, "bob@other:22").as_deref(), Some("no"));
		assert_eq!(lookup_host_cache(&cache, "carol@box:22"), None);
	}
}
