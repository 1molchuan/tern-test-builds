//! [`App`]: what an app binary tells the runtime beyond its main [`Doc`]:
//! name, identity, window, boot, world commands, URL schemes and file types,
//! and inspection state.

use std::{
	path::{Path, PathBuf},
	time::Duration,
};

use stencil_platform::{AppIcon, AppIdentity, BundleConfig, WebViewPolicy, WindowOptions};
use stencil_ui::gfx::GpuChoice;

use crate::{Doc, Extensions, Help, Pane, scenario::World};

/// Resolves the app crate directory used by named scenarios and fixtures.
///
/// `STENCIL_FIXTURE_ROOT` overrides the developer checkout root and should
/// contain the app's `goldens` directory. For Tern, point it at `crates/tern`;
/// plugin fixtures remain at `../plugins/fixtures` relative to that root.
/// Without it, a developer build finds its crate in the checkout at run time
/// ([`SourceCrate`]). Prefer [`fixture_root!`](crate::fixture_root!), which
/// passes no [`SourceCrate`] in shipping builds.
///
/// # Errors
/// Neither a nonempty runtime override nor the developer's crate directory is
/// available.
pub fn fixture_root(developer: Option<SourceCrate>) -> std::io::Result<PathBuf> {
	std::env::var_os("STENCIL_FIXTURE_ROOT")
		.filter(|root| !root.is_empty())
		.map(PathBuf::from)
		.or_else(|| developer.and_then(SourceCrate::dir))
		.ok_or_else(|| {
			std::io::Error::new(
				std::io::ErrorKind::NotFound,
				"set STENCIL_FIXTURE_ROOT to the app crate directory containing goldens, or supply an \
				 explicit path",
			)
		})
}

/// An app crate a developer build locates in its checkout at run time, so
/// the compiled code embeds no checkout path and is reusable from a build
/// cache across checkouts. [`fixture_root!`](crate::fixture_root!) builds it.
#[derive(Clone, Copy, Debug)]
pub struct SourceCrate {
	/// The crate's package name (`CARGO_PKG_NAME`).
	pub package: &'static str,
	/// One of its source files as rustc saw it (`file!()`): relative to the
	/// workspace root for workspace members.
	pub source:  &'static str,
}

impl SourceCrate {
	/// The crate directory: `CARGO_MANIFEST_DIR` when cargo or nextest runs
	/// this package; otherwise the nearest directory with a `Cargo.toml` above
	/// [`Self::source`], under the first ancestor of the executable or the
	/// working directory that holds it.
	fn dir(self) -> Option<PathBuf> {
		if std::env::var_os("CARGO_PKG_NAME").is_some_and(|name| name == self.package)
			&& let Some(dir) = std::env::var_os("CARGO_MANIFEST_DIR")
		{
			return Some(PathBuf::from(dir));
		}
		let starts = [std::env::current_exe(), std::env::current_dir()];
		let source = starts
			.iter()
			.flatten()
			.flat_map(|start| start.ancestors())
			.map(|root| root.join(self.source))
			.find(|file| file.is_file())?;
		source
			.ancestors()
			.skip(1)
			.find(|dir| dir.join("Cargo.toml").is_file())
			.map(Path::to_path_buf)
	}
}

/// Resolves fixtures relative to the calling app's crate directory.
///
/// Honors `STENCIL_FIXTURE_ROOT` in every profile. Developer builds default
/// to the calling crate's directory, found at run time ([`SourceCrate`]);
/// `cfg(stencil_shipping)` drops that default and requires the override.
/// Returns [`std::io::Result<std::path::PathBuf>`].
#[macro_export]
macro_rules! fixture_root {
	() => {{
		#[cfg(not(stencil_shipping))]
		let developer =
			Some($crate::SourceCrate { package: env!("CARGO_PKG_NAME"), source: file!() });
		#[cfg(stencil_shipping)]
		let developer = None;
		$crate::fixture_root(developer)
	}};
}

/// Which driver an app boots for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
	/// A platform window.
	Window,
	/// An offscreen [`Session`](crate::Session) (`shot`, `serve`):
	/// deterministic where the app can be (pinned clocks, no restored user
	/// state).
	Headless,
}

/// How long a world command takes to settle before the next command runs.
pub enum Settle<A> {
	/// `ms` of app time.
	After(f64),
	/// Until `done` holds (background work, real time), then `then` ms more.
	Until {
		/// The condition.
		done: fn(&A) -> bool,
		/// App time (ms) after it holds.
		then: f64,
	},
	/// Until `ready` holds, then the same command runs again (multi-step
	/// commands that need background results between steps).
	Retry(fn(&A) -> bool),
}

impl<A> Settle<A> {
	/// No settle time.
	pub const NONE: Self = Self::After(0.0);
}

/// A world command the app cannot run.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
	/// Not implemented (yet); scenario files skip it with a warning.
	#[error("`{0}` is not supported")]
	Unsupported(&'static str),
	/// The command failed.
	#[error("{0}")]
	Failed(String),
	/// The rest of the scenario does not apply (a precondition does not
	/// hold, such as Reel's `select-chores` without a chores chapter): a
	/// scenario file stops there without failing.
	#[error("stopped: {0}")]
	Stop(String),
}

/// A second document an app runs next to its main one (Reel's popup), for
/// headless sessions; windows open their own and name them through
/// [`DocWindow::named`](crate::DocWindow::named).
pub struct Companion {
	/// Name for the `target` command.
	pub name:    &'static str,
	/// The document.
	pub doc:     Box<dyn Pane>,
	/// Its window (viewport size, transparency).
	pub options: WindowOptions,
}

/// An app binary's main document plus what the runtime needs to run it
/// everywhere: [`cli::run`](crate::cli::run) builds the window, `shot`,
/// `serve` and `ctl` from it. Implemented by [`#[app]`](crate::app) on the
/// app's boot function.
pub trait App: Doc + Sized {
	/// Binary name: usage, error prefix, default socket
	/// (`/tmp/<NAME>.sock`) and shot directory (`target/shots/<NAME>`).
	const NAME: &'static str;
	/// Reverse-DNS app id (`com.example.app`; see [`App::identity`]):
	/// generated bundles, the Windows `AppUserModelID` and registry keys,
	/// the keychain service of `stencil-secrets`' store, the
	/// single-instance lock, the Linux desktop entries and window class.
	const ID: &'static str;
	/// The name shown to people (`Example`): bundle and registry names.
	const DISPLAY_NAME: &'static str = Self::NAME;
	/// The app icon (`#[app(icon = "…")]`): packaged by `<app> bundle`, the
	/// Dock icon of unbundled macOS runs, the Windows executable, window and
	/// file-type icon, the Linux window and desktop-entry icon. `None`: the
	/// system's generic one.
	const ICON: Option<&'static AppIcon> = None;
	/// The app's packaging metadata (`#[app(bundle = BUNDLE)]`): privacy
	/// usage descriptions and launch agents `<app> bundle` writes
	/// ([`stencil_platform::start_agent`] starts an agent), the URL schemes
	/// and file types `<app> register` and
	/// `stencil-system`'s `System::register_associations` register (opening
	/// one reaches the app as its `SystemEvent::OpenUrl` / `OpenFiles`), its
	/// `Info.plist` policy and its Linux desktop entry.
	/// [`BundleConfig::DEFAULT`] by default.
	const BUNDLE: BundleConfig = BundleConfig::DEFAULT;
	/// What the app's web views let their pages do (`#[app(web_views =
	/// POLICY)]`), set before anything else
	/// ([`stencil_platform::set_webview_policy`]).
	/// [`WebViewPolicy::DEFAULT`] by default.
	const WEB_VIEWS: WebViewPolicy = WebViewPolicy::DEFAULT;
	/// What `<app> help` says about the app's own commands and environment;
	/// the runtime adds its own, and `help dev` every command set's forms
	/// ([`Commands::of`](crate::commands::Commands::of)).
	const HELP: Help = Help::NONE;
	/// The ways control lines reach the app's windows besides their
	/// endpoint (`#[app(control_sources = [SOURCE])]`; Tern's `tern ctl` in
	/// one of its panes): a bare `<app> ctl` sends along the first whose
	/// route applies, else to the `serve` socket
	/// ([`Endpoint::socket`](crate::control::Endpoint::socket)). None by
	/// default.
	const CONTROL_SOURCES: &'static [crate::control::Source] = &[];
	/// App flags that take a value (`--repo DIR`), passed to [`App::boot`]
	/// with it.
	const VALUE_FLAGS: &'static [&'static str] = &[];
	/// Goldens `shot` runs without scenario arguments (all when empty).
	const DEFAULT_SHOTS: &'static [&'static str] = &[];
	/// Appearances `shot` runs each scenario in without `--theme` (`true`:
	/// dark, shot names get `-dark`).
	const APPEARANCES: &'static [bool] = &[false];

	/// The longest a world command waits for background work
	/// ([`Settle::Until`], [`Settle::Retry`]) before it fails.
	const TIMEOUT: Duration = Duration::from_secs(20);
	/// Whether the window mode is single-instance: it claims the lock of the
	/// app id before booting ([`stencil_platform::single_instance`]), and a
	/// launch while another instance runs hands its arguments and working
	/// directory to that one (arriving as
	/// `stencil-system`'s `SystemEvent::SecondInstance`,
	/// its open requests as `OpenUrl` / `OpenFiles`) and exits 0. `shot`,
	/// `serve` and `ctl` never claim it. `false`: every launch opens its own
	/// window.
	const SINGLE_INSTANCE: bool = false;

	/// The app's world commands: its own words, which no other command set
	/// may claim ([`crate::commands`]); `#[app]` without `world` gives
	/// [`NoWorld`](crate::scenario::NoWorld).
	type World: World<App = Self>;

	/// The main window.
	fn window() -> WindowOptions;

	/// Boots the app for `mode` from the arguments the runtime did not take.
	///
	/// # Errors
	/// Bad arguments or unavailable resources; printed with the usage.
	fn boot(args: &[String], mode: Mode) -> Result<Self, String>;

	/// The app's identity: [`App::ID`], [`App::DISPLAY_NAME`], [`App::ICON`]
	/// and [`App::BUNDLE`]. The command line sets it
	/// ([`stencil_platform::set_app_identity`]) before anything else.
	fn identity() -> AppIdentity {
		AppIdentity {
			id:     Self::ID.to_owned(),
			name:   Self::DISPLAY_NAME.to_owned(),
			icon:   Self::ICON,
			bundle: Self::BUNDLE,
		}
	}

	/// Where scenario names resolve (`<dir>/<name>.txt`).
	///
	/// Generated implementations use [`fixture_root!`](crate::fixture_root!):
	/// `STENCIL_FIXTURE_ROOT` names the app crate directory, with the declared
	/// goldens directory beneath it. Developer builds default to the checkout;
	/// shipping builds require the override. Explicit scenario file/directory
	/// arguments bypass this lookup.
	///
	/// # Errors
	/// A declared fixture directory has no runtime root in a shipping build.
	fn goldens() -> std::io::Result<Option<PathBuf>> {
		Ok(None)
	}

	/// Which device the window draws with (`#[app(gpu_choice = …)]`): the
	/// app's renderer setting and its record of GPUs that hung. Called once,
	/// on the thread that opens the window's device while the app boots;
	/// `STENCIL_GPU` overrides it. Headless sessions always use the default.
	fn gpu_choice() -> GpuChoice {
		GpuChoice::default()
	}

	/// The app's diagnostics identity (`#[app(trace = …)]`) on top of the
	/// [`TraceConfig`](crate::TraceConfig) [`cli::run`](crate::cli::run)
	/// starts from ([`App::DISPLAY_NAME`] names the log directory, the
	/// command the role): its own log targets, the variables' prefix, its log
	/// directory and its profiles' default directives. Unchanged by default:
	/// the framework's `stencil` targets and `STENCIL_*` variables.
	fn trace(config: crate::TraceConfig<'_>) -> crate::TraceConfig<'_> {
		config
	}

	/// Rewrites the command line (without the program name) before parsing:
	/// legacy spellings such as Reel's `SHOT_DIR`.
	fn argv(args: Vec<String>) -> Vec<String> {
		args
	}

	/// The app's runtime extensions (`#[app(extensions = [...])]`), fresh
	/// for a document of type `D`: every driver builds them for each
	/// document it shows (the main window, [`open`](crate::open)ed ones,
	/// headless documents). None by default: no tooltip overlay, no drawn
	/// context menus, no devtools.
	fn extensions<D: Doc>() -> Extensions<D> {
		Extensions::default()
	}

	/// Documents headless sessions run next to this one.
	fn companions(&mut self) -> Vec<Companion> {
		Vec::new()
	}

	/// App state for the `state` control command (for assertions).
	fn state(&mut self) -> serde_json::Value {
		serde_json::Value::Null
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::SourceCrate;

	/// The crate directory cargo and nextest name for this test process.
	fn manifest_dir() -> PathBuf {
		PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
	}

	#[test]
	fn the_running_package_takes_cargo_s_manifest_dir_without_a_search() {
		let running = SourceCrate { package: env!("CARGO_PKG_NAME"), source: "no/such/file.rs" };
		assert_eq!(running.dir(), Some(manifest_dir()));
	}

	#[test]
	fn another_package_is_the_nearest_manifest_above_its_source() {
		let other = SourceCrate { package: "another-app", source: file!() };
		let found = other.dir().expect("the source is in this checkout");
		assert_eq!(found.canonicalize().ok(), manifest_dir().canonicalize().ok());
	}

	#[test]
	fn a_source_outside_every_ancestor_is_no_crate() {
		let other = SourceCrate { package: "another-app", source: "no/such/file.rs" };
		assert_eq!(other.dir(), None);
	}
}
