//! `tern whoami [--json]`: prints the identity chain of the pane it runs in,
//! as the daemon that owns the pane recorded it (not as the environment
//! claims it), e.g. `alice@github via tailscale from 100.101.102.103 as
//! alice@server`.

use std::{process::ExitCode, time::Duration};

use super::{
	identity::{PANE_ENV, PANE_SOCKET_ENV},
	transport,
	wire::{self, Reply, Request},
};

/// How long the daemon may take to answer.
const TIMEOUT: Duration = Duration::from_secs(3);

/// Asks the pane's daemon ([`PANE_SOCKET_ENV`], [`PANE_ENV`]) who started
/// the pane and prints the chain (one line, or JSON with `--json`).
pub fn main() -> ExitCode {
	let _span = tracing::debug_span!("whoami_query").entered();
	let json = match std::env::args().nth(2).as_deref() {
		None => false,
		Some("--json") => true,
		Some(other) => {
			stencil_trace::errln!(
				"tern whoami: unknown argument {other}\nusage: tern whoami [--json]"
			);
			return ExitCode::from(2);
		},
	};
	let (Some(socket), Some(pane)) = (
		std::env::var_os(PANE_SOCKET_ENV).filter(|s| !s.is_empty()),
		std::env::var(PANE_ENV)
			.ok()
			.and_then(|p| p.parse::<u64>().ok()),
	) else {
		stencil_trace::errln!(
			"tern whoami: not inside a Tern pane ({PANE_SOCKET_ENV} and {PANE_ENV} are unset)"
		);
		return ExitCode::FAILURE;
	};
	match ask(std::path::Path::new(&socket), pane) {
		Ok(Reply::Identity(identity)) if json => {
			stencil_trace::outln!("{}", identity.to_env());
			ExitCode::SUCCESS
		},
		Ok(Reply::Identity(identity)) => {
			stencil_trace::outln!("{identity}");
			ExitCode::SUCCESS
		},
		Ok(Reply::Failed { error, .. }) => {
			stencil_trace::errln!("tern whoami: {error}");
			ExitCode::FAILURE
		},
		Ok(_) => {
			stencil_trace::errln!("tern whoami: the session daemon answered something else");
			ExitCode::FAILURE
		},
		Err(error) => {
			stencil_trace::errln!("tern whoami: {}: {error}", socket.display());
			ExitCode::FAILURE
		},
	}
}

/// Sends [`Request::Whoami`] for `pane` to the daemon on `socket` and reads
/// its answer.
fn ask(socket: &std::path::Path, pane: u64) -> std::io::Result<Reply> {
	let mut stream = transport::connect(socket)?;
	stream.set_read_timeout(Some(TIMEOUT))?;
	stream.set_write_timeout(Some(TIMEOUT))?;
	wire::write_frame(&mut stream, &Request::Whoami { pane }.frame()?)?;
	let payload = bytes::Bytes::from(wire::read_frame(&mut stream)?);
	Reply::decode(payload).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}
