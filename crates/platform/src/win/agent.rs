//! Windows login agents ([`crate::agent`]): a value `<label>` under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` holding the command
//! line, which Explorer runs at each login. Task Manager's Startup apps page
//! turns one off through a value of the same name under `StartupApproved`.

use windows_sys::Win32::System::Registry::REG_BINARY;

use super::associations::{Raw, delete_value, executable, quote, read, write};
use crate::{Agent, AgentError, HostError, app_identity};

/// Where per-user login commands live (under `HKEY_CURRENT_USER`).
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager marks them turned on or off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// `agent`'s value name.
fn label(agent: &Agent) -> String {
	agent.label(&app_identity().id)
}

/// A registry failure as an agent error, logged.
fn failed(error: HostError) -> AgentError {
	let message = error.to_string();
	tracing::warn!("{message}");
	AgentError::Failed(message)
}

/// The command line running `exe` with `args`: the executable quoted, each
/// argument quoted only when it must be.
fn command_line(exe: &str, args: &[&str]) -> String {
	let mut line = quote(exe);
	for arg in args {
		line.push(' ');
		if arg.is_empty() || arg.contains([' ', '\t', '\n', '"']) {
			line.push_str(&quote(arg));
		} else {
			line.push_str(arg);
		}
	}
	line
}

/// Whether a `StartupApproved` value turns its entry off: binary data whose
/// first byte is odd (`03 00 …`).
fn approval_off(raw: &Raw) -> bool {
	raw.kind == REG_BINARY && raw.bytes.first().is_some_and(|byte| byte & 1 == 1)
}

/// See [`crate::register_login_agent`].
pub fn register(agent: &Agent) -> Result<(), AgentError> {
	let label = label(agent);
	let exe = executable().map_err(failed)?;
	let exe = exe
		.to_str()
		.filter(|exe| !exe.contains('\0'))
		.ok_or_else(|| {
			failed(HostError::Failed(format!("unusable executable path {}", exe.display())))
		})?;
	write(RUN, &label, &Raw::sz(&command_line(exe, agent.args))).map_err(failed)?;
	delete_value(APPROVED, &label).map_err(failed)?;
	tracing::info!(label, "login command registered");
	Ok(())
}

/// See [`crate::unregister_login_agent`].
pub fn unregister(agent: &Agent) -> Result<(), AgentError> {
	let label = label(agent);
	delete_value(RUN, &label).map_err(failed)?;
	delete_value(APPROVED, &label).map_err(failed)?;
	tracing::info!(label, "login command unregistered");
	Ok(())
}

/// See [`crate::login_agent_registered`].
pub fn registered(agent: &Agent) -> Result<bool, AgentError> {
	let label = label(agent);
	if read(RUN, &label).map_err(failed)?.is_none() {
		return Ok(false);
	}
	Ok(!read(APPROVED, &label)
		.map_err(failed)?
		.is_some_and(|raw| approval_off(&raw)))
}

#[cfg(test)]
mod tests {
	use windows_sys::Win32::System::Registry::REG_SZ;

	use super::*;

	#[test]
	fn command_lines_quote_arguments_only_when_needed() {
		assert_eq!(
			command_line(r"C:\Program Files\Tern\tern.exe", &["daemon", "--login", "a b", ""]),
			r#""C:\Program Files\Tern\tern.exe" daemon --login "a b" """#
		);
	}

	#[test]
	fn task_manager_turns_entries_off_with_an_odd_first_byte() {
		let binary = |bytes: &[u8]| Raw { kind: REG_BINARY, bytes: bytes.to_vec() };
		assert!(approval_off(&binary(&[3, 0, 0, 0])));
		assert!(!approval_off(&binary(&[2, 0, 0, 0])));
		assert!(!approval_off(&binary(&[])));
		assert!(!approval_off(&Raw { kind: REG_SZ, bytes: vec![3] }));
	}
}
