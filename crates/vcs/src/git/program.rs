//! Which `git` executable runs: the first one on the search path that runs.
//!
//! A `git` that is found may still not run. On macOS `/usr/bin/git` is the
//! Xcode shim, which fails until the Xcode license is accepted or the
//! command line tools are installed, and an app started from the Dock has
//! only `/usr/bin:/bin:/usr/sbin:/sbin` on `PATH`, so a git installed
//! elsewhere (Homebrew, nix) is never tried. [`program`] probes each `git`
//! on the login shell's `PATH` ([`set_login_path`]) and then this process's
//! with `git --version`, and runs the first that answers. The answer is
//! kept for the life of the process, except "none works" while the login
//! `PATH` is not known yet: that is probed again on the next call.

use std::{
	borrow::Cow,
	ffi::OsStr,
	io::Read as _,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	sync::OnceLock,
	time::{Duration, Instant},
};

use parking_lot::Mutex;

/// How long `git --version` may take before that git counts as broken.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The executable's file name.
const EXE: &str = if cfg!(windows) { "git.exe" } else { "git" };

/// Where the login shell's `PATH` comes from (`None` while it is unknown).
static LOGIN_PATH: OnceLock<fn() -> Option<&'static str>> = OnceLock::new();

/// The settled answer.
static RESOLVED: OnceLock<Resolved> = OnceLock::new();

/// Serializes probing, so concurrent first calls probe once.
static PROBING: Mutex<()> = Mutex::new(());

/// What probing found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
	/// This git runs.
	Found(PathBuf),
	/// No git on the search path runs: why (each one tried and how it
	/// failed), or none was found.
	Broken(String),
}

/// Has [`program`] search the login shell's `PATH` (what `path` returns,
/// `None` while it is unknown) before this process's. Set once, before the
/// first git runs; later calls are ignored.
pub fn set_login_path(path: fn() -> Option<&'static str>) {
	let _ = LOGIN_PATH.set(path);
}

/// The git to run: the first on the search path that runs, else plain
/// `git` (whose failure then says why).
pub fn program() -> Cow<'static, OsStr> {
	match resolved() {
		Cow::Borrowed(Resolved::Found(path)) => Cow::Borrowed(path.as_os_str()),
		Cow::Owned(Resolved::Found(path)) => Cow::Owned(path.into_os_string()),
		Cow::Borrowed(Resolved::Broken(_)) | Cow::Owned(Resolved::Broken(_)) => {
			Cow::Borrowed(OsStr::new("git"))
		},
	}
}

/// Why no git runs, when none does.
pub fn broken() -> Option<String> {
	match &*resolved() {
		Resolved::Found(_) => None,
		Resolved::Broken(why) => Some(why.clone()),
	}
}

/// The settled answer, probing first when there is none.
fn resolved() -> Cow<'static, Resolved> {
	if let Some(done) = RESOLVED.get() {
		return Cow::Borrowed(done);
	}
	let _probing = PROBING.lock();
	if let Some(done) = RESOLVED.get() {
		return Cow::Borrowed(done);
	}
	let login = LOGIN_PATH.get().and_then(|path| path());
	let process = std::env::var_os("PATH");
	let found = resolve(login.map(OsStr::new), process.as_deref(), probe);
	match &found {
		Resolved::Found(path) => tracing::debug!(git = %path.display(), "git resolved"),
		Resolved::Broken(why) => tracing::warn!(why = %why, "no git runs"),
	}
	// "None works" may change once the login shell's `PATH` is known.
	if matches!(found, Resolved::Found(_)) || login.is_some() || LOGIN_PATH.get().is_none() {
		return Cow::Borrowed(RESOLVED.get_or_init(|| found));
	}
	Cow::Owned(found)
}

/// The first `git` in `login` then `process` (`PATH` lists) that `runs`;
/// else why none did.
fn resolve(
	login: Option<&OsStr>,
	process: Option<&OsStr>,
	runs: impl Fn(&Path) -> Result<(), String>,
) -> Resolved {
	let mut tried: Vec<PathBuf> = Vec::new();
	let mut failures = Vec::new();
	let dirs = [login, process]
		.into_iter()
		.flatten()
		.flat_map(std::env::split_paths);
	for dir in dirs {
		let candidate = dir.join(EXE);
		if !candidate.is_file() {
			continue;
		}
		let real = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
		if tried.contains(&real) {
			continue;
		}
		tried.push(real);
		match runs(&candidate) {
			Ok(()) => return Resolved::Found(candidate),
			Err(why) => {
				tracing::info!(git = %candidate.display(), why = %why, "git does not run; next");
				failures.push(format!("{}: {why}", candidate.display()));
			},
		}
	}
	Resolved::Broken(if failures.is_empty() {
		String::from("git is not installed (no git on PATH)")
	} else {
		format!("no git on PATH runs ({})", failures.join("; "))
	})
}

/// Whether `git --version` runs at `path`: why not.
fn probe(path: &Path) -> Result<(), String> {
	let mut command = Command::new(path);
	command
		.arg("--version")
		.env("LC_ALL", "C")
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	#[cfg(windows)]
	{
		use std::os::windows::process::CommandExt as _;
		/// `CREATE_NO_WINDOW`.
		const CREATE_NO_WINDOW: u32 = 0x0800_0000;
		command.creation_flags(CREATE_NO_WINDOW);
	}
	let mut child = command.spawn().map_err(|e| e.to_string())?;
	let deadline = Instant::now() + PROBE_TIMEOUT;
	let status = loop {
		match child.try_wait().map_err(|e| e.to_string())? {
			Some(status) => break status,
			None if Instant::now() >= deadline => {
				let _ = child.kill();
				let _ = child.wait();
				return Err(String::from("timed out"));
			},
			None => std::thread::sleep(Duration::from_millis(5)),
		}
	};
	// `--version` and the shim's complaint fit in the pipes: read after exit.
	let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
	if let Some(mut pipe) = child.stdout.take() {
		let _ = pipe.read_to_end(&mut stdout);
	}
	if let Some(mut pipe) = child.stderr.take() {
		let _ = pipe.read_to_end(&mut stderr);
	}
	let (stdout, stderr) = (String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
	if status.success() && stdout.starts_with("git version") {
		return Ok(());
	}
	let said = stderr
		.lines()
		.chain(stdout.lines())
		.map(str::trim)
		.find(|line| !line.is_empty())
		.map(str::to_owned);
	Err(said.unwrap_or_else(|| format!("exited with {status}")))
}

#[cfg(test)]
mod tests {
	use std::ffi::OsString;

	use super::*;

	/// `PATH` from `dirs`.
	fn path_of(dirs: &[&Path]) -> OsString {
		std::env::join_paths(dirs).expect("joinable")
	}

	/// A directory with an executable `git` in it.
	fn bin(root: &Path, name: &str) -> PathBuf {
		let dir = root.join(name);
		std::fs::create_dir_all(&dir).expect("dir");
		std::fs::write(dir.join(EXE), "").expect("git");
		dir
	}

	/// The Xcode shim before its license is accepted: the next git on the
	/// login `PATH` runs instead.
	#[test]
	fn a_git_that_does_not_run_gives_way_to_the_next() {
		let root = tempfile::tempdir().expect("tmp");
		let (shim, nix) = (bin(root.path(), "usr-bin"), bin(root.path(), "nix-bin"));
		let runs = |path: &Path| {
			if path.starts_with(&shim) {
				Err(String::from("You have not agreed to the Xcode license agreements."))
			} else {
				Ok(())
			}
		};
		let process = path_of(&[&shim]);
		let login = path_of(&[&shim, &nix]);
		assert_eq!(
			resolve(Some(&login), Some(&process), runs),
			Resolved::Found(nix.join(EXE)),
			"the login PATH's next git"
		);
		assert_eq!(
			resolve(None, Some(&path_of(&[&shim, &nix])), runs),
			Resolved::Found(nix.join(EXE))
		);
	}

	/// The login shell's git comes before this process's.
	#[test]
	fn the_login_path_comes_first() {
		let root = tempfile::tempdir().expect("tmp");
		let (system, brew) = (bin(root.path(), "usr-bin"), bin(root.path(), "brew-bin"));
		let found = resolve(Some(&path_of(&[&brew])), Some(&path_of(&[&system])), |_: &Path| Ok(()));
		assert_eq!(found, Resolved::Found(brew.join(EXE)));
	}

	/// No git runs: the error names each one and why, once.
	#[test]
	fn none_running_says_why() {
		let root = tempfile::tempdir().expect("tmp");
		let shim = bin(root.path(), "usr-bin");
		let empty = root.path().join("empty");
		let path = path_of(&[&shim, &empty, &shim]);
		let Resolved::Broken(why) =
			resolve(Some(&path), Some(&path), |_: &Path| Err(String::from("license")))
		else {
			panic!("nothing runs");
		};
		assert_eq!(why.matches("license").count(), 1, "{why}");
		assert!(why.contains(&shim.join(EXE).display().to_string()), "{why}");
		assert_eq!(
			resolve(Some(&path_of(&[&empty])), None, |_: &Path| Ok(())),
			Resolved::Broken(String::from("git is not installed (no git on PATH)"))
		);
	}

	/// The real probe takes this machine's git and refuses a program that
	/// is not git.
	#[cfg(unix)]
	#[test]
	fn the_probe_runs_git_version() {
		let Resolved::Found(git) = resolve(None, std::env::var_os("PATH").as_deref(), probe) else {
			return;
		};
		assert_eq!(probe(&git), Ok(()));
		assert!(probe(Path::new("/bin/false")).is_err());
	}
}
