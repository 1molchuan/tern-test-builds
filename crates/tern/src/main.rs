//! `tern [DIR]`: the terminal, with a tab in `DIR` beside the sessions the
//! daemon keeps. Without `DIR` a fresh session starts in the current
//! directory when a shell starts Tern, else home, and on Linux the folder a
//! file manager starts it in counts as `DIR`. `tern -e COMMAND [ARGS…]` runs
//! `COMMAND` in that tab. On the generic runtime (`stencil_window::cli`):
//!
//! - `tern --control EP [DIR]` also serves the automation endpoint (a socket
//!   path or a TCP port; 0 = any, printed as
//!   `{"control":{"host":…,"port":N}}`).
//! - `tern shot [SCENARIO…] [--dir DIR] [--size WxH] [--theme light|dark|both]
//!   [--out DIR]` renders scenarios (`goldens/<name>.txt`) offscreen to PNGs
//!   instead.
//! - `tern serve` runs a headless session behind the control endpoint (a dev
//!   tool, not the network server: on a terminal it points at `tern remote
//!   serve`); `tern ctl` talks to one.
//! - `tern daemon [--socket PATH]` runs the session daemon that keeps panes'
//!   programs alive between windows (windows start it themselves).
//! - `tern remote serve|install|update|login|trust|hosts|discover` is remoting:
//!   the network service in front of session daemons and its tools
//!   (`stencil_tern::daemon::remote`).
//! - `tern web serve [--listen ADDR:PORT] [--token FILE] [--assets DIR]
//!   [--allow-origin ORIGIN]… [--access FILE]` serves the web client and the
//!   daemon to browsers: its wire protocol and the scripting commands as JSON,
//!   over `WebSockets` (`stencil_tern::daemon::web`).
//! - `tern kickoff apply DIR` rebuilds a checkout a window kicked off to this
//!   machine (`stencil_tern::kickoff`).
//! - `tern --version` (`-V`) prints this build's version and commit
//!   (`stencil_tern::view::update::this_build`).
//! - `tern whoami [--json]` prints the identity chain of the pane it runs in.
//! - `tern ssh [SSH ARGUMENTS…]` is ssh as integrated shells' `ssh` runs it,
//!   carrying Tern's terminfo entry to the host (`stencil_tern::ssh`), for
//!   scripts and other places without that function (Unix).
//! - `tern plugin list|reload|dir|install|remove|link|unlink|types …` manages
//!   the plugins in the plugins directory (`stencil_tern::plugins::cli`).
//! - `tern ls|inspect|new|split|run|move|rename|focus|close|kill|wait|
//!   keep-open|send|capture|process|events …` script the sessions through the
//!   daemon; every window follows live (`tern ls --help`,
//!   `stencil_tern::daemon::cli`).
//! - `tern open [--split right|down|--tab|--preview] [--wait]
//!   PATH[:LINE[:COL]]…` shows files in file blocks beside the block it runs
//!   in, starting Tern when none runs; `--wait` returns once they close, so
//!   `EDITOR='tern open --wait'` works for `git commit`
//!   (`stencil_tern::daemon::open`).
//!
//! On Windows `tern.exe` is a GUI-subsystem program, so launching Tern opens
//! no console window. Its command-line modes print through the handles they
//! were given (pipes, or the console `tern.com` hands down: the launcher in
//! `crates/tern-console` that a typed `tern` runs, which waits for them);
//! run as `tern.exe` from a console without any, they borrow that console
//! (`stencil_platform::console::attach_parent`). A window opened through
//! `tern.com` is handed to a fresh `tern.exe` (`hand_off`), so the
//! console gets its prompt back and closing it leaves the window open. With
//! no console to print to, a panic goes to `crash.log` in
//! `%LOCALAPPDATA%\Tern` (`stencil_tern::crashlog`), and a window launch
//! that cannot start says why in a message box.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

/// `tern daemon`, `tern remote …`, `tern whoami` and the scripting
/// commands serve, inspect and drive sessions ([`stencil_tern::daemon`]),
/// `tern kickoff` applies a kicked-off checkout ([`stencil_tern::kickoff`]);
/// everything else is the app's command line.
fn main() -> ExitCode {
	let command = std::env::args().nth(1);
	#[cfg(windows)]
	stencil_tern::crashlog::install(!command.as_deref().is_some_and(is_command_line));
	#[cfg(not(target_arch = "wasm32"))]
	trace(command.as_deref());
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	stencil_tern::update::take_restart_marker();
	// Panes keep the relocations Tern honors (its settings directory and
	// daemon socket), so a `tern` run in one finds the same; a packaged
	// macOS Tern's panes have its `Contents/MacOS` on `PATH`, so `tern` runs
	// in them even when no folder on the login shell's `PATH` took the
	// command-line link (`stencil_tern::firstrun`).
	#[cfg(unix)]
	stencil_login::env::configure(stencil_login::env::App {
		kept:    &[stencil_tern::settings::CONFIG_DIR_ENV, stencil_tern::daemon::SOCKET_ENV],
		own_bin: stencil_tern::commit().is_some(),
	});
	// Git blocks and pane headers run the first `git` that works, the login
	// shell's first: an app started from the Dock has only the system's
	// `PATH`, where `/usr/bin/git` is the Xcode shim.
	#[cfg(all(unix, not(target_os = "ios")))]
	stencil_vcs::git::program::set_login_path(stencil_login::env::shell_path);
	#[cfg(windows)]
	{
		let launched = std::env::var_os(LAUNCHER_ENV).is_some();
		// SAFETY: no other thread runs yet. The marker is for this process
		// alone, not the daemon, windows and shells it starts.
		unsafe { std::env::remove_var(LAUNCHER_ENV) };
		if command.as_deref().is_some_and(is_command_line) {
			stencil_platform::console::attach_parent();
		} else if launched && hand_off() {
			return ExitCode::SUCCESS;
		}
	}
	// The runtime's `serve` is a headless dev session on a local control
	// endpoint, easily taken for the network server; say so to a person
	// (stderr, and only on a terminal: tools driving it ignore or pipe it).
	#[cfg(not(target_arch = "wasm32"))]
	if command.as_deref() == Some("serve") && std::io::IsTerminal::is_terminal(&std::io::stderr()) {
		eprintln!(
			"tern serve is the headless dev session; to accept remote connections run: tern remote \
			 serve"
		);
	}
	// The window, the session daemon and the servers hold descriptors for
	// every pane and connection, past the 256 a launchd service may open:
	// they raise their open-file limit (and give shells the one they found,
	// `stencil_platform::open_files`). Commands that run and exit keep it.
	let outcome = match command.as_deref() {
		#[cfg(not(target_arch = "wasm32"))]
		Some("daemon") => {
			#[cfg(unix)]
			stencil_platform::open_files::raise();
			stencil_tern::daemon::main()
		},
		#[cfg(not(target_arch = "wasm32"))]
		Some("remote") => {
			#[cfg(unix)]
			stencil_platform::open_files::raise();
			stencil_tern::daemon::remote::main()
		},
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		Some("web") => {
			#[cfg(unix)]
			stencil_platform::open_files::raise();
			stencil_tern::daemon::web::main()
		},
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		Some("--version" | "-V") => {
			println!("tern {}", stencil_tern::view::update::this_build());
			ExitCode::SUCCESS
		},
		#[cfg(not(target_arch = "wasm32"))]
		Some("whoami") => stencil_tern::daemon::whoami(),
		#[cfg(all(unix, not(target_os = "ios")))]
		Some("ssh") => stencil_tern::ssh::main(),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		Some("kickoff") => stencil_tern::kickoff::main(),
		#[cfg(not(target_arch = "wasm32"))]
		Some(command) if stencil_tern::daemon::cli::handles(command) => stencil_tern::daemon::cli::main(),
		_ => {
			// A restart's duplicate (the window that quit started Tern more
			// than once) leaves the window to the first, which opens once
			// the Tern that quit is gone.
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			{
				if stencil_tern::update::superseded() {
					return ExitCode::SUCCESS;
				}
				stencil_tern::update::await_predecessor();
			}
			#[cfg(unix)]
			stencil_platform::open_files::raise();
			stencil_tern::view::world::main()
		},
	};
	#[cfg(not(target_arch = "wasm32"))]
	stencil_trace::flush();
	outcome
}

/// Starts diagnostics ([`stencil_trace`]) for the commands this `main`
/// serves itself.
///
/// The daemon logs to `tern-daemon.log`, `tern remote serve` and
/// `tern web serve` to `tern-remote.log` and `tern-web.log` (their
/// operator's lines, which they print themselves, included), the PAM helper
/// `tern remote login` to `tern-login.log`; the other remote tools and the
/// scripting commands to standard error only. The window and the runtime's
/// commands start theirs in `stencil_window::cli::run`.
#[cfg(not(target_arch = "wasm32"))]
fn trace(command: Option<&str>) {
	use stencil_trace::{Config, init};
	match command {
		Some("daemon") => init(Config::new("Tern", "tern-daemon")),
		// The servers print their operator's lines themselves.
		Some("remote") => match std::env::args().nth(2).as_deref() {
			Some("serve") => init(Config::new("Tern", "tern-remote")),
			Some("login") => init(Config::new("Tern", "tern-login")),
			_ => init(Config::new("Tern", "tern-remote").without_file()),
		},
		Some("web") => init(Config::new("Tern", "tern-web")),
		Some("kickoff" | "ssh") => init(Config::new("Tern", "tern").without_file()),
		Some(command) if command == "whoami" || stencil_tern::daemon::cli::handles(command) => {
			init(Config::new("Tern", "tern").without_file());
		},
		_ => {},
	}
}

/// Set by `tern.com` (`crates/tern-console`, which names it too) on the
/// `tern.exe` it runs and waits for.
#[cfg(windows)]
const LAUNCHER_ENV: &str = "TERN_CONSOLE_LAUNCHER";

/// Restarts a window launch that came through `tern.com` as a `tern.exe` of
/// its own and says whether it did: the launcher waits for its child and
/// ends it with the console, which suits commands but not windows. The new
/// process leaves the launcher's job (`SILENT_BREAKAWAY_OK`). When it can't
/// start, this process opens the window itself. The console's directory
/// goes along as `--dir` (a path argument still wins): without a terminal
/// for standard input the window would take itself for a Start-menu launch
/// and open at home.
#[cfg(windows)]
fn hand_off() -> bool {
	let Ok(exe) = std::env::current_exe() else {
		return false;
	};
	let mut command = std::process::Command::new(exe);
	if let Ok(dir) = std::env::current_dir() {
		command.arg("--dir").arg(dir);
	}
	command
		.args(std::env::args_os().skip(1))
		.stdin(std::process::Stdio::null())
		.stdout(std::process::Stdio::null())
		.stderr(std::process::Stdio::null());
	command.spawn().is_ok()
}

/// Whether `tern COMMAND …` runs on the command line rather than opening a
/// window: `--version`, [`stencil_tern::daemon`]'s commands and the runtime's
/// own (`stencil_window::cli::run`: `shot`, `serve`, `ctl`, `register`,
/// `unregister`, `bundle`, `help`).
#[cfg(windows)]
fn is_command_line(command: &str) -> bool {
	matches!(
		command,
		"--version"
			| "-V"
			| "daemon"
			| "remote"
			| "web"
			| "whoami"
			| "kickoff"
			| "shot"
			| "serve"
			| "ctl"
			| "register"
			| "unregister"
			| "bundle"
			| "help"
			| "-h"
			| "--help"
	) || stencil_tern::daemon::cli::handles(command)
}
