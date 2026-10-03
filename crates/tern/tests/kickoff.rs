//! Kick off's two halves end to end with real git. `Capture` snapshots a
//! clone with an unpushed commit, a staged edit, an unstaged edit, an
//! unstaged deletion, an untracked file and an ignored `.env` to include
//! (and an ignored `build/` not to), without touching it; `tern kickoff
//! apply` rebuilds the checkout under a throwaway home from the thin bundle
//! (cloning the bare remote) and, when the remote is out of reach (exit 3,
//! nothing left behind), from the full one. Every git and tern here runs
//! with the throwaway home as `HOME` and its own global config, so apply's
//! `--global` writes stay in the test.
#![cfg(all(unix, not(target_os = "ios")))]

use std::{
	ffi::OsString,
	path::{Path, PathBuf},
	process::{Command, Output},
};

use parking_lot::{Mutex, MutexGuard};
use stencil_git::GitConfig;
use stencil_tern::kickoff::{
	BUNDLE, JOB_DIR, MANIFEST, NEEDS_HISTORY, REF, capture::Capture, manifest::Manifest,
};

/// The tests share the process environment (`HOME`, git's global config),
/// so they run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// A throwaway home, a bare remote with two pushed commits and a clone
/// named `name` with work in progress on `main`.
struct Lab {
	_guard: MutexGuard<'static, ()>,
	_tmp:   tempfile::TempDir,
	/// `HOME` of every git and tern here.
	home:   PathBuf,
	/// The bare remote (`origin` of the clone).
	remote: PathBuf,
	/// The clone being captured.
	work:   PathBuf,
}

/// What a checkout looks like: what apply must reproduce.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Checkout {
	head:     String,
	branch:   String,
	upstream: (String, String),
	/// `git status --porcelain=v2 -z`.
	status:   Vec<u8>,
	/// The staged edit, the unstaged edit.
	edits:    (Vec<u8>, Vec<u8>),
	/// The included ignored file.
	env:      Option<Vec<u8>>,
	/// Whether the ignored `build/` is there.
	build:    bool,
}

impl Lab {
	fn new(name: &str) -> Self {
		let guard = ONE_AT_A_TIME.lock();
		let tmp = tempfile::tempdir().expect("tmp");
		let root = tmp.path().canonicalize().expect("real path");
		let home = root.join("home");
		std::fs::create_dir(&home).expect("home");
		let lab = Self {
			_guard: guard,
			_tmp: tmp,
			home,
			remote: root.join("remote.git"),
			work: root.join(name),
		};
		for (key, value) in lab.env() {
			// SAFETY: the lab lock serializes the tests, and nothing else in
			// this process reads the environment while it is set.
			unsafe { std::env::set_var(key, value) };
		}
		lab.git(&root, &["init", "--bare", "--initial-branch=main", "remote.git"]);
		let seed = root.join("seed");
		lab.git(&root, &["init", "--initial-branch=main", "seed"]);
		lab.git(&seed, &["config", "user.name", "Seed"]);
		lab.git(&seed, &["config", "user.email", "seed@example.com"]);
		write(&seed.join(".gitignore"), b".env\nbuild/\n");
		write(&seed.join("README.md"), b"# one\n");
		write(&seed.join("src/a.txt"), b"a\n");
		write(&seed.join("src/b.txt"), b"b\n");
		write(&seed.join("gone.txt"), b"gone\n");
		lab.git(&seed, &["add", "--all"]);
		lab.git(&seed, &["commit", "--quiet", "-m", "one"]);
		write(&seed.join("README.md"), b"# two\n");
		lab.git(&seed, &["commit", "--quiet", "--all", "-m", "two"]);
		lab.git(&seed, &["remote", "add", "origin", lab.remote.to_str().expect("utf-8")]);
		lab.git(&seed, &["push", "--quiet", "origin", "main"]);
		lab.git(&root, &["clone", "--quiet", "remote.git", name]);
		let work = &lab.work;
		lab.git(work, &["config", "user.name", "Ada"]);
		lab.git(work, &["config", "user.email", "ada@example.com"]);
		write(&work.join("notes.txt"), b"unpushed\n");
		lab.git(work, &["add", "notes.txt"]);
		lab.git(work, &["commit", "--quiet", "-m", "three"]);
		write(&work.join("src/a.txt"), b"a staged\n");
		lab.git(work, &["add", "src/a.txt"]);
		write(&work.join("src/b.txt"), b"b unstaged\n");
		std::fs::remove_file(work.join("gone.txt")).expect("delete");
		write(&work.join("new.txt"), b"untracked\n");
		write(&work.join(".env"), b"SECRET=1\n");
		write(&work.join("build/out.bin"), &[0, 1, 2, 255]);
		lab
	}

	/// The environment every git and tern runs with.
	fn env(&self) -> [(&'static str, OsString); 3] {
		[
			("HOME", self.home.clone().into()),
			("GIT_CONFIG_GLOBAL", self.home.join(".gitconfig").into()),
			("GIT_CONFIG_NOSYSTEM", OsString::from("1")),
		]
	}

	/// `git -C dir args…`, which must succeed: its trimmed output.
	fn git(&self, dir: &Path, args: &[&str]) -> String {
		let output = self.git_output(dir, args);
		assert!(
			output.status.success(),
			"git {} in {}: {}",
			args.join(" "),
			dir.display(),
			String::from_utf8_lossy(&output.stderr)
		);
		String::from_utf8_lossy(&output.stdout).trim().to_owned()
	}

	fn git_output(&self, dir: &Path, args: &[&str]) -> Output {
		Command::new("git")
			.arg("-C")
			.arg(dir)
			.args(args)
			.envs(self.env())
			.output()
			.expect("git runs")
	}

	/// `tern args…` in the home.
	fn tern(&self, args: &[&str]) -> Output {
		Command::new(env!("CARGO_BIN_EXE_tern"))
			.args(args)
			.current_dir(&self.home)
			.envs(self.env())
			.output()
			.expect("tern runs")
	}

	/// Puts `manifest` and `bundle` in the job directory `<home>/<JOB_DIR>/t`
	/// and returns it.
	fn job(&self, manifest: &Manifest, bundle: &Path) -> PathBuf {
		let job = self.home.join(JOB_DIR).join("t");
		std::fs::create_dir_all(&job).expect("job dir");
		write(&job.join(MANIFEST), &serde_json::to_vec_pretty(manifest).expect("json"));
		std::fs::copy(bundle, job.join(BUNDLE)).expect("bundle copied");
		job
	}

	/// `tern kickoff apply` on the job directory `t`: its exit code.
	fn apply(&self) -> Option<i32> {
		let output = self.tern(&["kickoff", "apply", &format!("{JOB_DIR}/t")]);
		eprintln!(
			"tern kickoff apply:\n{}{}",
			String::from_utf8_lossy(&output.stdout),
			String::from_utf8_lossy(&output.stderr)
		);
		output.status.code()
	}

	fn checkout(&self, dir: &Path) -> Checkout {
		Checkout {
			head:     self.git(dir, &["rev-parse", "HEAD"]),
			branch:   self.git(dir, &["symbolic-ref", "--short", "HEAD"]),
			upstream: (
				self.git(dir, &["config", "branch.main.remote"]),
				self.git(dir, &["config", "branch.main.merge"]),
			),
			status:   self
				.git_output(dir, &["status", "--porcelain=v2", "-z"])
				.stdout,
			edits:    (
				std::fs::read(dir.join("src/a.txt")).expect("a"),
				std::fs::read(dir.join("src/b.txt")).expect("b"),
			),
			env:      std::fs::read(dir.join(".env")).ok(),
			build:    dir.join("build").exists(),
		}
	}

	/// Captures the clone, which stays as it was, and returns the capture
	/// with its thin bundle.
	fn capture(&self, before: &Checkout) -> (Capture, PathBuf) {
		let mut capture = Capture::new(&self.work, &[String::from("**/.env")], GitConfig::default())
			.expect("capture");
		let bundle = capture.bundle(false).expect("bundle");
		assert!(!capture.manifest.full);
		assert_eq!(self.checkout(&self.work), *before, "the clone was touched");
		assert!(
			!self
				.git_output(&self.work, &["show-ref", "--verify", "--quiet", REF])
				.status
				.success(),
			"the bundle ref stayed behind"
		);
		(capture, bundle)
	}

	/// The checkout at `dest` is `before` rebuilt: `.env` included,
	/// `build/` not.
	fn assert_rebuilt(&self, dest: &Path, before: &Checkout) {
		let expected = Checkout { build: false, ..before.clone() };
		assert_eq!(self.checkout(dest), expected);
		assert!(!self.home.join(JOB_DIR).join("t").exists(), "the job directory stayed behind");
		assert_eq!(self.git(&self.home, &["config", "--global", "user.name"]), "Ada");
	}
}

/// Writes `bytes` to `path`, making its directories.
fn write(path: &Path, bytes: &[u8]) {
	std::fs::create_dir_all(path.parent().expect("a parent")).expect("directories");
	std::fs::write(path, bytes).expect("written");
}

#[test]
fn a_thin_bundle_rebuilds_the_checkout_from_the_remote() {
	let lab = Lab::new("thin");
	let before = lab.checkout(&lab.work);
	assert!(before.env.is_some() && before.build);
	let (capture, bundle) = lab.capture(&before);
	assert_eq!(capture.manifest.name, "thin");
	assert_eq!(capture.manifest.remote.as_ref().map(|r| r.name.as_str()), Some("origin"));
	assert_eq!(capture.manifest.merge.as_deref(), Some("refs/heads/main"));
	lab.job(&capture.manifest, &bundle);
	assert_eq!(lab.apply(), Some(0));
	let dest = lab.home.join("thin");
	lab.assert_rebuilt(&dest, &before);
	// The history came from the remote, not the bundle.
	assert_eq!(
		lab.git(&dest, &["rev-parse", "origin/main"]),
		lab.git(&lab.remote, &["rev-parse", "main"])
	);
}

#[test]
fn a_missing_remote_asks_for_the_history_and_the_full_bundle_rebuilds_it() {
	let lab = Lab::new("fallback");
	let before = lab.checkout(&lab.work);
	let (mut capture, bundle) = lab.capture(&before);
	let missing = lab
		.home
		.join("missing.git")
		.to_str()
		.expect("utf-8")
		.to_owned();
	let mut manifest = capture.manifest.clone();
	manifest
		.remote
		.as_mut()
		.expect("a remote")
		.url
		.clone_from(&missing);
	lab.job(&manifest, &bundle);
	assert_eq!(lab.apply(), Some(i32::from(NEEDS_HISTORY)));
	let dest = lab.home.join("fallback");
	assert!(!dest.exists(), "a failed clone stayed behind");

	let bundle = capture.bundle(true).expect("full bundle");
	assert!(capture.manifest.full);
	let mut manifest = capture.manifest.clone();
	manifest.remote.as_mut().expect("a remote").url = missing;
	lab.job(&manifest, &bundle);
	assert_eq!(lab.apply(), Some(0));
	lab.assert_rebuilt(&dest, &before);
}
