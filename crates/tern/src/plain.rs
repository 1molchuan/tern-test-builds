//! `tern plain COMMAND [ARGS…]`: runs a command with its own terminal
//! interface rather than Tern's native one, in any shell. It is
//! `TERN_TSP=0 COMMAND` for shells without that syntax (PowerShell, `cmd`).
//!
//! The command gets `TERN_TSP=0`, which programs speaking the Tern Surface
//! Protocol honor (omp, programs on the SDKs), and runs from `PATH` rather
//! than through the integrated shells' wrappers, so `tern plain claude` is
//! Claude Code's own interface, not Tern's chat ([`crate::acp`]).

use std::process::ExitCode;

use crate::exec;

/// Runs the command after `plain` in place of this process. Without one it
/// prints the usage and exits 2.
pub fn main() -> ExitCode {
	let mut args = std::env::args_os().skip(2);
	let Some(cli) = args.next() else {
		stencil_trace::errln!("{}", stencil_i18n::tr!("cli.plain.usage"));
		return ExitCode::from(2);
	};
	if cli == "-h" || cli == "--help" {
		stencil_trace::outln!("{}", stencil_i18n::tr!("cli.plain.usage"));
		return ExitCode::SUCCESS;
	}
	let cli = cli.to_string_lossy();
	match exec::command(&cli) {
		Ok(mut command) => exec::replace(command.args(args).env("TERN_TSP", "0"), &cli),
		Err(code) => code,
	}
}
