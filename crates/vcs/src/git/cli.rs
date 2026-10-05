//! The git-CLI escape hatch for reftable ref reads (no in-process reftable
//! implementation exists) and the working-tree summary (`git status`, whose
//! untracked walk and stat refresh gitoxide would have to reimplement).
//!
//! The runner applies a hardened subprocess contract:
//! non-interactive env (`GIT_TERMINAL_PROMPT=0`, askpass rejection, `LC_ALL`
//! handling), `--no-optional-locks` (every call is a read, so the repository's
//! fsmonitor and untracked cache stay on), ambient `GIT_DIR`-family vars
//! stripped, bounded output capture, and a deadline kill.

use std::{
	path::Path,
	process::{Command, Stdio},
	time::Duration,
};

use crate::error::{Error, Result};

/// Deadline for synchronous plumbing on render paths (reftable HEAD reads):
/// a stalled invocation degrades instead of freezing the UI.
pub const SYNC_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum captured stdout bytes before truncation.
pub const OUTPUT_LIMIT_BYTES: usize = 8 * 1024 * 1024;

const TRUNCATION_MARKER: &str = "\n[git subprocess output truncated at the capture limit]\n";

/// Captured result of a completed git invocation.
#[derive(Debug, Clone)]
pub struct CliOutput {
	/// Process exit code (`124` designates a deadline kill).
	pub exit_code: i32,
	/// Captured stdout, possibly truncated.
	pub stdout:    String,
}

/// Captured result of a completed git invocation, stdout kept as raw bytes
/// (paths in `-z` output need not be UTF-8).
#[derive(Debug, Clone)]
pub struct CliBytes {
	/// Process exit code (`124` designates a deadline kill).
	pub exit_code: i32,
	/// Captured stdout, cut at the retention cap.
	pub stdout:    Vec<u8>,
	/// Whether stdout exceeded the cap and was cut.
	pub truncated: bool,
}

/// Build the hardened argv prefix: `--no-optional-locks` (every call is a
/// read).
///
/// That already keeps a read from rewriting the index, so the repository's
/// fsmonitor and untracked cache stay in effect: a whole-worktree `git status`
/// on a large repository, repeated on a timer for every visible pane, is far
/// cheaper with both.
fn hardened_args(args: &[String]) -> Vec<String> {
	let mut out = Vec::with_capacity(args.len() + 1);
	if !args.iter().any(|arg| arg == "--no-optional-locks") {
		out.push("--no-optional-locks".to_owned());
	}
	out.extend(args.iter().cloned());
	out
}

/// Apply the non-interactive environment contract to a command builder:
/// prompts rejected, editors disabled, ambient repo-location and pathspec
/// overrides stripped, `LC_MESSAGES=C` for parseable errors while preserving a
/// UTF-8 character locale. `LC_ALL` must go: it outranks `LC_MESSAGES`, so
/// leaving it inherited would hand back localized diagnostics.
///
/// The `*_PATHSPECS` variables are global pathspec modes, so an inherited
/// `GIT_LITERAL_PATHSPECS=1` would make the `:(literal)` magic this crate
/// builds match a filename containing that prefix (i.e. nothing), and
/// `GIT_ICASE_PATHSPECS=1` would match case variants the caller did not ask
/// for. Explicit magic is only explicit once they are gone.
fn apply_env(cmd: &mut Command) {
	for stripped in [
		"GIT_DIR",
		"GIT_COMMON_DIR",
		"GIT_WORK_TREE",
		"GIT_INDEX_FILE",
		"GIT_OBJECT_DIRECTORY",
		"GIT_ALTERNATE_OBJECT_DIRECTORIES",
		"GIT_LITERAL_PATHSPECS",
		"GIT_GLOB_PATHSPECS",
		"GIT_NOGLOB_PATHSPECS",
		"GIT_ICASE_PATHSPECS",
	] {
		cmd.env_remove(stripped);
	}
	if let Some(lc_all) = std::env::var_os("LC_ALL") {
		let lc_all = lc_all.to_string_lossy().into_owned();
		if is_utf8_locale(&lc_all) {
			cmd.env("LC_CTYPE", &lc_all);
		}
	}
	cmd.env_remove("LC_ALL");
	cmd.env("LC_MESSAGES", "C");
	cmd.env("GIT_OPTIONAL_LOCKS", "0");
	cmd.env("GIT_ASKPASS", "true");
	cmd.env("GIT_EDITOR", "true");
	cmd.env("GIT_TERMINAL_PROMPT", "0");
	cmd.env("SSH_ASKPASS", "false");
}

/// Loose match for a UTF-8 character locale (`en_US.UTF-8`, `C.utf8`, …).
fn is_utf8_locale(value: &str) -> bool {
	let lower = value.to_ascii_lowercase();
	["utf-8", "utf8"].iter().any(|needle| {
		lower
			.split(['.', '_', '-', '@'])
			.any(|part| part == *needle)
			|| lower.ends_with(needle)
			|| lower.contains(&format!(".{needle}"))
	})
}

/// Synchronous bounded runner with a caller-chosen deadline; render paths pass
/// [`SYNC_TIMEOUT`] so a stalled git cannot freeze the UI. Stdout is drained
/// concurrently with capped retention, so output larger than the OS pipe
/// buffer can never stall the child into a spurious timeout; stderr is
/// discarded.
pub fn run_sync(cwd: &Path, args: &[String], timeout: Duration) -> Result<CliOutput> {
	run_sync_capped(cwd, args, timeout, OUTPUT_LIMIT_BYTES)
}

/// [`run_sync`] with an explicit retention cap. The cap is a parameter rather
/// than a constant read inside the reader threads so a test can exercise the
/// truncation contract on one call without lowering the limit for every other
/// invocation in the process.
pub fn run_sync_capped(
	cwd: &Path,
	args: &[String],
	timeout: Duration,
	limit: usize,
) -> Result<CliOutput> {
	let out = run_sync_bytes(cwd, args, timeout, limit)?;
	let mut stdout = String::from_utf8_lossy(&out.stdout).into_owned();
	if out.truncated {
		stdout.push_str(TRUNCATION_MARKER);
	}
	Ok(CliOutput { exit_code: out.exit_code, stdout })
}

/// [`run_sync_capped`] without decoding: stdout is returned byte for byte and
/// truncation is reported as a flag rather than an appended marker.
pub fn run_sync_bytes(
	cwd: &Path,
	args: &[String],
	timeout: Duration,
	limit: usize,
) -> Result<CliBytes> {
	let _span = tracing::debug_span!("git", cmd = subcommand(args)).entered();
	let started = std::time::Instant::now();
	let argv = hardened_args(args);
	let mut cmd = Command::new(super::program::program());
	cmd.args(&argv)
		.current_dir(cwd)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null());
	apply_env(&mut cmd);
	// No console window from a GUI-subsystem app (`tern.exe`): what
	// `stencil_platform::console::windowless` does, inline since this crate
	// doesn't depend on stencil-platform.
	#[cfg(windows)]
	{
		use std::os::windows::process::CommandExt as _;
		/// `CREATE_NO_WINDOW`.
		const CREATE_NO_WINDOW: u32 = 0x0800_0000;
		cmd.creation_flags(CREATE_NO_WINDOW);
	}
	let mut child = cmd.spawn().map_err(|err| spawn_error(cwd, err))?;
	let stdout = spawn_sync_reader("git-cli-stdout", child.stdout.take(), limit);

	let deadline = std::time::Instant::now() + timeout;
	let status = loop {
		match child.try_wait()? {
			Some(status) => break Some(status),
			None if std::time::Instant::now() >= deadline => {
				let _ = child.kill();
				let _ = child.wait();
				break None;
			},
			None => std::thread::sleep(Duration::from_millis(10)),
		}
	};
	// The child has exited (or been killed), so the pipe reaches EOF and the
	// reader terminates; join can only block briefly on the final drain.
	let (stdout, truncated) = stdout.map_or_else(Default::default, |h| {
		h.join().unwrap_or_else(|_| {
			tracing::warn!(cmd = subcommand(args), "the git output reader panicked");
			Default::default()
		})
	});
	let Some(status) = status else {
		tracing::warn!(cmd = subcommand(args), timeout = ?timeout, "git timed out and was killed");
		return Err(Error::CliTimeout { command: format!("git {}", argv.join(" ")) });
	};
	tracing::debug!(
		cmd = subcommand(args),
		status = ?status.code(),
		bytes = stdout.len(),
		truncated,
		elapsed = ?started.elapsed(),
		"git finished"
	);
	Ok(CliBytes { exit_code: status.code().unwrap_or(-1), stdout, truncated })
}

/// The git subcommand of `args`: the first word that is neither an option nor
/// the value of `-c`/`-C`. Only for diagnostics.
fn subcommand(args: &[String]) -> &str {
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == "-c" || arg == "-C" {
			args.next();
		} else if !arg.starts_with('-') {
			return arg;
		}
	}
	""
}

/// Drain a child stream on a helper thread with capped retention.
///
/// `None` when the stream is absent or the thread cannot be spawned (e.g.
/// under memory pressure); dropping the stream then closes the pipe, so a
/// chatty child fails with EPIPE and
/// surfaces as a non-zero exit instead of a hang.
fn spawn_sync_reader(
	name: &'static str,
	stream: Option<impl std::io::Read + Send + 'static>,
	limit: usize,
) -> Option<std::thread::JoinHandle<(Vec<u8>, bool)>> {
	let stream = stream?;
	std::thread::Builder::new()
		.name(name.into())
		.spawn(move || read_capped_sync(stream, limit))
		.inspect_err(|err| tracing::warn!(error = %err, "cannot spawn the git output reader"))
		.ok()
}

/// Cap retention at `limit` while draining to EOF so the child never blocks.
/// Returns the retained bytes and whether anything past the cap was dropped.
fn read_capped_sync(mut stream: impl std::io::Read, limit: usize) -> (Vec<u8>, bool) {
	let mut retained: Vec<u8> = Vec::new();
	let mut buf = [0u8; 8 * 1024];
	let mut truncated = false;
	loop {
		let n = match stream.read(&mut buf) {
			Ok(0) | Err(_) => break,
			Ok(n) => n,
		};
		if truncated {
			continue;
		}
		let remaining = limit - retained.len();
		if n <= remaining {
			retained.extend_from_slice(&buf[..n]);
		} else {
			retained.extend_from_slice(&buf[..remaining]);
			truncated = true;
		}
	}
	(retained, truncated)
}

fn spawn_error(cwd: &Path, err: std::io::Error) -> Error {
	if err.kind() == std::io::ErrorKind::NotFound {
		// A deleted cwd also surfaces as spawn ENOENT; only blame the binary
		// when the working directory actually exists.
		let message = if cwd.exists() {
			"git is not installed.".to_owned()
		} else {
			format!("working directory does not exist: {}", cwd.display())
		};
		return Error::backend("git spawn", message);
	}
	Error::Io(err)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Set on the re-executed child; carries the fixture repository it should
	/// probe. Its presence is what tells the test body which side it is on.
	const ENV_PROBE_REPO: &str = "PI_VCS_TEST_ENV_PROBE_REPO";

	/// Asks git to report the ambient variables it was started with. A `!`-alias
	/// is the only way to make git print its own environment.
	const ENV_PROBE_ALIAS: &str = r#"!printf 'LC_ALL=[%s] LC_CTYPE=[%s] LC_MESSAGES=[%s] LITERAL=[%s] ICASE=[%s]' "$LC_ALL" "$LC_CTYPE" "$LC_MESSAGES" "$GIT_LITERAL_PATHSPECS" "$GIT_ICASE_PATHSPECS""#;

	/// Two guarantees this crate builds on top of, both of which depend on what
	/// the child process actually receives:
	///
	/// - The ownership fallback reads git's diagnostic, and `LC_ALL` outranks
	///   `LC_MESSAGES`, so an inherited one hands back a translated message that
	///   [`is_dubious_ownership`] cannot match.
	/// - The `:(literal)` magic this crate builds is only explicit once the
	///   global pathspec modes are gone; `GIT_LITERAL_PATHSPECS=1` would turn
	///   the prefix into filename text and match nothing.
	///
	/// Asserted through [`run_sync`] rather than [`apply_env`] directly, because
	/// the regression this covers was the synchronous builder not calling the
	/// helper. The variables have to be present before the process starts, and
	/// `set_var` in a running test binary is observable by every other thread,
	/// so the probe runs in a re-executed copy of this test binary spawned with
	/// them already in its environment.
	#[test]
	fn sync_runner_pins_message_locale_and_scrubs_pathspec_modes() {
		if let Some(repo) = std::env::var_os(ENV_PROBE_REPO) {
			let out = run_sync(
				Path::new(&repo),
				&["-c".to_owned(), format!("alias.envprobe={ENV_PROBE_ALIAS}"), "envprobe".to_owned()],
				SYNC_TIMEOUT,
			)
			.expect("run alias");

			assert_eq!(out.exit_code, 0, "alias failed: {out:?}");
			assert!(out.stdout.contains("LC_ALL=[]"), "LC_ALL leaked: {out:?}");
			assert!(out.stdout.contains("LC_MESSAGES=[C]"), "messages not pinned: {out:?}");
			// The character locale is preserved so paths keep round-tripping as
			// UTF-8; only the message locale is forced.
			assert!(
				out.stdout.contains("LC_CTYPE=[fr_FR.UTF-8]"),
				"UTF-8 character locale dropped: {out:?}"
			);
			assert!(out.stdout.contains("LITERAL=[]"), "literal pathspec mode leaked: {out:?}");
			assert!(out.stdout.contains("ICASE=[]"), "icase pathspec mode leaked: {out:?}");
			return;
		}

		let dir = tempfile::tempdir().expect("tempdir");
		let init = std::process::Command::new("git")
			.args(["init", "-q", "-b", "main"])
			.current_dir(dir.path())
			.status()
			.expect("spawn git init");
		assert!(init.success(), "git init failed");

		let name = format!(
			"{}::sync_runner_pins_message_locale_and_scrubs_pathspec_modes",
			module_path!()
				.split_once("::")
				.expect("crate-qualified module path")
				.1
		);
		let child = std::process::Command::new(std::env::current_exe().expect("test binary"))
			.args(["--exact", &name, "--nocapture", "--test-threads=1"])
			.env(ENV_PROBE_REPO, dir.path())
			.env("LC_ALL", "fr_FR.UTF-8")
			.env("GIT_LITERAL_PATHSPECS", "1")
			.env("GIT_ICASE_PATHSPECS", "1")
			.output()
			.expect("re-exec test binary");
		assert!(
			child.status.success(),
			"environment probe failed:\n{}{}",
			String::from_utf8_lossy(&child.stdout),
			String::from_utf8_lossy(&child.stderr)
		);
	}
}
