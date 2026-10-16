//! Diagnostics for every Stencil process: a log file by default, profiles on
//! demand.
//!
//! Crates log and mark spans through the [`tracing`] facade; a binary calls
//! [`init`] once, first thing in `main` (`stencil_window::cli::run` does for
//! every app's window, `serve` and `shot`; Tern's daemon and remoting
//! commands do for theirs; the WebAssembly modules in `mount`). Without it,
//! in tests and libraries' examples, nothing listens and every callsite costs
//! one relaxed load.
//!
//! # Outputs
//!
//! - **Log file** `<dir>/<role>.log`: `stencil_*` targets from `info`,
//!   dependencies from `warn`. `<dir>` is `~/Library/Logs/<App>` on Apple
//!   systems, `%LOCALAPPDATA%\<App>\Logs` on Windows,
//!   `$XDG_STATE_HOME/<app>/logs` elsewhere, or `STENCIL_LOG_DIR`. A line is
//!   formatted on the thread that logs it into memory; a background thread
//!   writes it (at once for warnings and errors, within a second otherwise),
//!   and [`flush`] does on demand: the panic hook and process exit call it. The
//!   file moves to `<role>.1.log` at 16 MiB (`<role>.2.log` is the oldest
//!   kept). Each line carries local time and the process id.
//! - **Standard error**: warnings and errors. A command's own output for the
//!   person running it (a server's per-connection lines among them) stays
//!   `eprintln!`, with an `info!` of the same line for the file.
//! - **Profile** ([`profile`]): spans and events as a Chrome trace,
//!   `<dir>/<role>-<time>-<pid>.trace.json`, to open in
//!   <https://ui.perfetto.dev> or `chrome://tracing`; from launch with
//!   `STENCIL_TRACE`, or between the control protocol's `trace start` and
//!   `trace stop`.
//! - **Recent log** ([`ring`]): the last few thousand events the log file lets
//!   through, in memory, for viewers inside the process (the devtools Console).
//! - **Panics** log their message, thread, location, [`image_base`] and full
//!   backtrace (each frame's address, for the symbols of a stripped build) as
//!   an error, then run the previous hook.
//! - **`log` records** (wgpu, naga, ureq, rustls) arrive as events of their
//!   module's target.
//!
//! In a browser the log is the console (`localStorage.STENCIL_LOG` sets its
//! directives) and there is no file or profile.
//!
//! CI shipping builds omit automatic tracing file/line/module metadata and
//! location-derived event names. Default targets become crate names, so use
//! `stencil_tern=trace`, not `stencil_tern::daemon=trace`, in their filters.
//! Explicit semantic targets, span names, messages and fields remain intact;
//! private debug-symbol sidecars still resolve crash addresses. Developer
//! builds retain module-level targets and source locations.
//!
//! # Environment
//!
//! - `STENCIL_LOG=DIRECTIVES` replaces the filter of the log file and standard
//!   error: comma-separated `target=level` (a target prefix: `stencil` is every
//!   workspace crate, `stencil_term::vt` one module) and a bare level for the
//!   rest. `STENCIL_LOG=debug`, `STENCIL_LOG=warn,stencil_tern::daemon=trace`.
//! - `STENCIL_TRACE=1` records a profile from launch with [`profile::DEFAULT`];
//!   `STENCIL_TRACE=DIRECTIVES` chooses what.
//! - `STENCIL_LOG_DIR=DIR` moves the log files and profiles.
//!
//! # Conventions
//!
//! Every crate uses `tracing`'s macros (never `log`, never `eprintln!` for
//! diagnostics). The target is the module path, so a message needs no
//! `crate:` prefix.
//!
//! | Level | For | Budget |
//! |---|---|---|
//! | `error!` | A failure that loses work or breaks a feature: a save failed, the daemon died, the GPU device was lost. | Rare |
//! | `warn!` | Degraded but going on: a fallback taken, an unexpected error handled or swallowed, bad input from outside. | Rare |
//! | `info!` | Lifecycle: process, window, daemon, server, connection start and end; the GPU adapter; settings loaded; updates. | ≤ 1/s |
//! | `debug!` | What a person debugging needs: requests and replies (kinds, not payloads), processes spawned and how they ended, state transitions, cache resets. | ≤ 100/s |
//! | `trace!` | High-frequency detail, one per batch (a read, a message), never per byte, cell, glyph or element. | Batches |
//!
//! Spans are for profiles. `trace_span!` for anything that can run per frame
//! or more often (a frame's phases, a pass, a pane's paint); `debug_span!`
//! only for coarse work, a few a second at most (open a file, a git
//! snapshot, a highlight job, an index build). Never `info_span!` or above:
//! the log file would build every span.
//!
//! ```ignore
//! let _span = tracing::trace_span!("layout", boxes = dirty.len()).entered();
//! tracing::warn!(path = %path.display(), error = %e, "cannot save the session");
//! ```
//!
//! - Names are short `snake_case` nouns of the work (`frame`, `style`,
//!   `git_status`); messages are lowercase, without a trailing period, and say
//!   what happened.
//! - Fields are `snake_case`: `error = %e`, `path = %path.display()`, `bytes`,
//!   `count`, `elapsed = ?duration`, `pid`, `program`, `status`. Field values
//!   are evaluated only when the callsite is enabled, so they may compute; but
//!   `Span::record` evaluates its value always: guard expensive ones with
//!   `span.is_disabled()`.
//! - `#[tracing::instrument]` always with `skip_all` (and `level = "trace"` or
//!   `"debug"`, explicit `fields(...)`); never `ret` or `err`: log an error
//!   where it is handled, not on its way up.
//! - Futures take a span with `.instrument(span)`; an entered guard never lives
//!   across an `.await`.
//! - Threads are named (`stencil_thread::Builder::new` takes the name; pool
//!   threads are `stencil-<class>-N`): profiles and log lines show the name.
//! - Never log secrets or people's content: tokens, keys, passwords, cookies,
//!   clipboard, terminal input and output, file contents, environment values,
//!   command lines of the user's own commands (their program name is fine),
//!   URLs' queries.
//! - What a person running a command reads (usage, results, prompts, a server's
//!   banner) stays `println!`/`eprintln!`.

#[cfg(target_arch = "wasm32")]
mod console;
#[cfg(not(target_arch = "wasm32"))]
mod file;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub mod profile;
#[cfg(not(target_arch = "wasm32"))]
pub mod ring;

#[cfg(not(target_arch = "wasm32"))]
pub use native::image_base;
#[cfg(not(target_arch = "wasm32"))]
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;

/// The target prefix of every workspace crate (`stencil_ui::paint`).
#[cfg(not(target_arch = "wasm32"))]
const OURS: &str = "stencil";

/// The log's filter without `STENCIL_LOG`: our crates from `info`,
/// dependencies from `warn`.
const LOG_DEFAULT: &str = "warn,stencil=info";

/// Who logs: the app, which names the log directory, and this process's part
/// in it, which names its files.
#[derive(Clone, Copy, Debug)]
pub struct Config<'a> {
	/// The app's display name (`Tern`).
	app:    &'a str,
	/// The process's part (`tern`, `tern-daemon`).
	role:   &'a str,
	/// Whether the process writes a log file.
	#[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "a browser has no files"))]
	file:   bool,
	/// Whether the process logs to standard error.
	#[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "a browser logs to its console"))]
	stderr: bool,
}

impl<'a> Config<'a> {
	/// `app` names the log directory (its display name, `Tern`), `role` the
	/// process's log file and profiles (`tern`, `tern-daemon`).
	pub const fn new(app: &'a str, role: &'a str) -> Self {
		Self { app, role, file: true, stderr: true }
	}

	/// No standard error output: a process whose standard error is a screen
	/// it draws (`tern acp`'s chat pane).
	pub const fn without_stderr(self) -> Self {
		Self { stderr: false, ..self }
	}

	/// No log file: a short command whose standard error is read at once.
	pub const fn without_file(self) -> Self {
		Self { file: false, ..self }
	}
}

/// Installs the process's subscriber for `config` (see the crate docs); later
/// calls, and calls after another subscriber was installed, do nothing.
pub fn init(config: Config<'_>) {
	static ONCE: std::sync::Once = std::sync::Once::new();
	ONCE.call_once(|| {
		#[cfg(not(target_arch = "wasm32"))]
		native::install(config);
		#[cfg(target_arch = "wasm32")]
		console::install(config);
	});
}

/// The folder this process writes its log file and profiles to (`None`
/// before [`init`], and without a home directory or `STENCIL_LOG_DIR`).
/// Apps show it to people: Tern's Open logs and app state.
#[cfg(not(target_arch = "wasm32"))]
pub fn log_dir() -> Option<&'static std::path::Path> {
	native::HOME.get().and_then(|home| home.dir.as_deref())
}

/// Writes what the log file and a recording profile hold in memory, from
/// the calling thread.
///
/// For a process about to end without running `atexit` handlers
/// (`std::process::exit` on Windows, `abort`). A no-op before [`init`].
#[cfg(not(target_arch = "wasm32"))]
pub fn flush() {
	profile::flush();
	file::flush();
}

/// The directives `STENCIL_LOG` sets (`None` when unset or blank), or why
/// they do not parse.
fn custom(directives: Option<&str>) -> Option<Result<Targets, String>> {
	let directives = directives?.trim();
	(!directives.is_empty()).then(|| {
		directives
			.parse::<Targets>()
			.map_err(|e| format!("STENCIL_LOG={directives:?}: {e}"))
	})
}

/// Standard error's filter without `STENCIL_LOG`.
#[cfg(not(target_arch = "wasm32"))]
const STDERR_DEFAULT: LevelFilter = LevelFilter::WARN;

/// The most verbose level `filter` lets through for any target outside
/// [`OURS`]: what dependencies' `log` callsites must reach.
#[cfg(not(target_arch = "wasm32"))]
fn dependency_level(filter: &Targets) -> LevelFilter {
	filter
		.iter()
		.filter(|(target, _)| !target.starts_with(OURS))
		.map(|(_, level)| level)
		.chain(filter.default_level())
		.max()
		.unwrap_or(LevelFilter::OFF)
}

/// The most verbose level `filter` lets through for any target.
#[cfg(not(target_arch = "wasm32"))]
fn max_level(filter: &Targets) -> LevelFilter {
	filter
		.iter()
		.map(|(_, level)| level)
		.chain(filter.default_level())
		.max()
		.unwrap_or(LevelFilter::OFF)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn dependency_level_ignores_our_targets() {
		let parse = |s: &str| s.parse::<Targets>().expect("directives");
		assert_eq!(dependency_level(&parse(LOG_DEFAULT)), LevelFilter::WARN);
		assert_eq!(dependency_level(&parse("stencil_term=trace")), LevelFilter::OFF);
		assert_eq!(dependency_level(&parse("error,wgpu_core=debug")), LevelFilter::DEBUG);
		assert_eq!(dependency_level(&parse("trace")), LevelFilter::TRACE);
	}

	#[test]
	fn blank_or_bad_directives() {
		assert!(custom(None).is_none());
		assert!(custom(Some("  ")).is_none());
		assert!(custom(Some("stencil=verbose")).is_some_and(|r| r.is_err()));
		assert!(custom(Some("debug,wgpu=warn")).is_some_and(|r| r.is_ok()));
	}
}
