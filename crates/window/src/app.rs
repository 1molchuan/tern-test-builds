//! [`App`]: what an app binary tells the runtime beyond its main [`Doc`]:
//! name, identity, window, boot, URL schemes and file types, extensions and
//! inspection state.

use stencil_platform::{AppIcon, AppIdentity, BundleConfig, WebViewPolicy, WindowOptions};
use stencil_ui::gfx::GpuChoice;

use crate::{Doc, Extensions};

/// Which driver an app boots for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
	/// A platform window.
	Window,
	/// An offscreen session (`stencil-harness`'s `shot`, `serve`):
	/// deterministic where the app can be (pinned clocks, no restored user
	/// state).
	Headless,
}

/// An app binary's main document plus what the runtime needs to run it:
/// [`cli::run`](crate::cli::run) builds the window, `register`,
/// `unregister` and `bundle` from it (`stencil-harness`'s `Harness` adds
/// `shot`, `serve` and `ctl`). Implemented by [`#[app]`](crate::app) on the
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
	/// App flags that take a value (`--repo DIR`), passed to [`App::boot`]
	/// with it.
	const VALUE_FLAGS: &'static [&'static str] = &[];
	/// Whether the window mode is single-instance: it claims the lock of the
	/// app id before booting ([`stencil_platform::single_instance`]), and a
	/// launch while another instance runs hands its arguments and working
	/// directory to that one (arriving as
	/// `stencil-system`'s `SystemEvent::SecondInstance`,
	/// its open requests as `OpenUrl` / `OpenFiles`) and exits 0. Headless
	/// sessions and `ctl` never claim it. `false`: every launch opens its
	/// own window.
	const SINGLE_INSTANCE: bool = false;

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

	/// App state for the `state` control command and
	/// [`Driver::state`](crate::Driver::state) (for assertions).
	fn state(&mut self) -> serde_json::Value {
		serde_json::Value::Null
	}
}
