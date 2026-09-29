//! `tern [DIR]`: the terminal, one tab starting in `DIR` (default: the
//! current directory). On the generic runtime (`stencil_window::cli`):
//!
//! - `tern --control EP [DIR]` also serves the automation endpoint (a socket
//!   path or a TCP port; 0 = any, printed as
//!   `{"control":{"host":…,"port":N}}`).
//! - `tern shot [SCENARIO…] [--dir DIR] [--size WxH] [--theme light|dark|both]
//!   [--out DIR]` renders scenarios (`goldens/<name>.txt`) offscreen to PNGs
//!   instead.
//! - `tern serve` runs a headless session behind the control endpoint; `tern
//!   ctl` talks to one.
//! - `tern daemon [--socket PATH]` runs the session daemon that keeps panes'
//!   programs alive between windows (windows start it themselves).
//! - `tern remote serve|install|login|trust|hosts|discover` is remoting: the
//!   network service in front of session daemons and its tools
//!   (`stencil_tern::daemon::remote`).
//! - `tern web serve [--listen ADDR:PORT] [--token FILE] [--assets DIR]
//!   [--allow-origin ORIGIN]… [--access FILE]` serves the web client and the
//!   daemon to browsers: its wire protocol and the scripting commands as
//!   JSON, over WebSockets (`stencil_tern::daemon::web`).
//! - `tern whoami [--json]` prints the identity chain of the pane it runs in.
//! - `tern ls|inspect|new|split|run|move|rename|focus|close|kill|wait|
//!   keep-open|send|capture|process|events …` script the sessions through
//!   the daemon; every window follows live (`tern ls --help`,
//!   `stencil_tern::daemon::cli`).
//! - `tern open [--split right|down|--tab|--preview] [--wait]
//!   PATH[:LINE[:COL]]…` shows files in file blocks beside the block it runs
//!   in, starting Tern when none runs; `--wait` returns once they close, so
//!   `EDITOR='tern open --wait'` works for `git commit`
//!   (`stencil_tern::daemon::open`).

use std::process::ExitCode;

/// `tern daemon`, `tern remote …`, `tern whoami` and the scripting
/// commands serve, inspect and drive sessions ([`stencil_tern::daemon`]);
/// everything else is the app's command line.
fn main() -> ExitCode {
	match std::env::args().nth(1).as_deref() {
		#[cfg(not(target_arch = "wasm32"))]
		Some("daemon") => stencil_tern::daemon::main(),
		#[cfg(not(target_arch = "wasm32"))]
		Some("remote") => stencil_tern::daemon::remote::main(),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		Some("web") => stencil_tern::daemon::web::main(),
		#[cfg(not(target_arch = "wasm32"))]
		Some("whoami") => stencil_tern::daemon::whoami(),
		#[cfg(not(target_arch = "wasm32"))]
		Some(command) if stencil_tern::daemon::cli::handles(command) => {
			stencil_tern::daemon::cli::main()
		},
		_ => stencil_tern::view::world::main(),
	}
}
