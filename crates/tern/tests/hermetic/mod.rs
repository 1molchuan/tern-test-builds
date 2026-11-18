//! A hermetic headless Tern for timing tests: nothing may arrive on its own
//! while a test measures.

use stencil_harness::Session;
use stencil_tern::view::Tern;

/// The directory [`session`] `name`'s panes start in (its work directory):
/// files a test has a pane name relatively go here.
#[allow(dead_code, reason = "the binaries whose tests name files relatively")]
pub fn work(name: &str) -> std::path::PathBuf {
	root(name).join("work")
}

/// [`session`] `name`'s directory: its `home` and `work` inside.
fn root(name: &str) -> std::path::PathBuf {
	std::env::temp_dir().join(format!("stencil-{name}-{}", std::process::id()))
}

/// A headless Tern with timing on (naming the elements each frame worked
/// on: `STENCIL_PERF_NODES`, for failure messages) whose panes start in an
/// empty directory
/// outside any git repository (no git reads to finish) and run the stock
/// login shell in an empty home: no user startup files, so no prompt theme
/// redrawing on its own (async git segments, clocks).
///
/// Call it first in the only test of its binary: it sets `HOME`.
pub fn session(name: &str) -> Session<Tern> {
	let root = root(name);
	let (home, work) = (root.join("home"), root.join("work"));
	for dir in [&home, &work] {
		std::fs::create_dir_all(dir).expect("temporary directories");
	}
	// Panes start from a fresh login's environment (`stencil_login::env`),
	// whose `HOME` is the password database's, not the one set below; the
	// `ZDOTDIR` they keep points zsh's startup files here instead. An empty
	// `.zshrc` so the shell integration still goes in.
	std::fs::write(home.join(".zshrc"), "").expect("an empty .zshrc");
	// SAFETY: the only test in its binary calls this before starting any
	// thread; nothing reads the environment concurrently.
	unsafe {
		std::env::set_var("HOME", &home);
		std::env::set_var("ZDOTDIR", &home);
		std::env::set_var("STENCIL_PERF_NODES", "1");
	}
	let args = vec![String::from("--dir"), work.to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	session.set_perf(true);
	session
}
