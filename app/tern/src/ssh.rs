//! `tern ssh [SSH ARGUMENTS…]`: ssh as the shells Tern integrates run it.
//!
//! Like [`stencil_term::ssh_command`], for ssh started where their `ssh`
//! function is not: scripts, tmux bindings, `command ssh`. A pane's
//! `TERM=xterm-kitty` names an entry most hosts lack (their programs then
//! cannot move the cursor, so zsh redraws lines over themselves), so the
//! first session with a pseudoterminal on a host copies Tern's entry there,
//! and a host that cannot take it gets `TERM=xterm-256color`.

use std::{os::unix::process::CommandExt as _, process::ExitCode};

/// Becomes ssh with the arguments after `ssh`; returns only when it cannot.
pub fn main() -> ExitCode {
	let error = stencil_term::ssh_command(std::env::args_os().skip(2)).exec();
	stencil_trace::errln!(
		"{}",
		stencil_i18n::tr!("daemon.ssh.ssh", error = stencil_i18n::Arg::display(&error),)
	);
	ExitCode::FAILURE
}
