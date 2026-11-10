//! macOS agents ([`crate::agent`]): launch agents in the main bundle's
//! `Contents/Library/LaunchAgents`, registered through `SMAppService` and
//! started with `launchctl kickstart` (`SMAppService` registers a job but
//! starts none that is not run at load, and launchd has no public API that
//! does).

use std::{
	path::{Path, PathBuf},
	process::{Command, Stdio},
};

use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use crate::{Agent, AgentError};

/// `agent`'s launchd label and its `SMAppService` in the main bundle.
///
/// # Errors
/// [`AgentError::Unavailable`] when the process runs from no bundle, or
/// from one that does not carry the agent.
fn service(agent: &Agent) -> Result<(String, Retained<SMAppService>), AgentError> {
	let Some(bundle) = super::main_bundle() else {
		return Err(AgentError::Unavailable);
	};
	let Some(id) = bundle.bundleIdentifier() else {
		return Err(AgentError::Unavailable);
	};
	let label = agent.label(&id.to_string());
	let plist = format!("{label}.plist");
	// `SMAppService` reads only the main bundle's agents; one that lacks the
	// file (a development build's directory, an older bundle) has none.
	let carried = PathBuf::from(bundle.bundlePath().to_string())
		.join("Contents/Library/LaunchAgents")
		.join(&plist);
	if !carried.is_file() {
		return Err(AgentError::Unavailable);
	}
	// SAFETY: a class method taking the plist's file name in the main bundle.
	let service = unsafe { SMAppService::agentServiceWithPlistName(&NSString::from_str(&plist)) };
	Ok((label, service))
}

/// See [`crate::agent_process`].
pub fn process(agent: &Agent) -> Result<Option<u32>, AgentError> {
	let (label, service) = service(agent)?;
	// SAFETY: a property read on a live service.
	match unsafe { service.status() } {
		SMAppServiceStatus::Enabled => Ok(running_pid(&label)),
		SMAppServiceStatus::RequiresApproval => Err(AgentError::Disabled),
		// Not registered yet: [`start`] registers it.
		_ => Ok(None),
	}
}

/// See [`crate::start_agent`].
pub fn start(agent: &Agent) -> Result<(), AgentError> {
	let label = enable(agent)?;
	if agent.helper {
		reload_moved(agent, &label)?;
	}
	kickstart(&label)
}

/// Has launchd load helper agent `agent` ([`Agent::helper`], job `label`)
/// again when its job runs no process and runs a program outside the
/// app's helper: launchd keeps a job as it was loaded, from a bundle
/// before the agent moved into the helper, until the job is unloaded (at
/// logout, or as it is unregistered).
fn reload_moved(agent: &Agent, label: &str) -> Result<(), AgentError> {
	let Some(description) = describe(label) else {
		return Ok(());
	};
	let helper = Path::new(&crate::helper_bundle(crate::app_identity())).join("Contents/MacOS");
	let moved = job_program(&description).is_some_and(|program| {
		!Path::new(program)
			.parent()
			.is_some_and(|dir| dir.ends_with(&helper))
	});
	if !moved || job_pid(&description).is_some() {
		return Ok(());
	}
	tracing::info!(label, "launch agent predates the app's helper; registering it again");
	unregister(agent)?;
	enable(agent).map(drop)
}

/// See [`crate::register_login_agent`]. launchd starts a `RunAtLoad` job
/// itself on registration and at each login.
pub fn register(agent: &Agent) -> Result<(), AgentError> {
	enable(agent).map(drop)
}

/// See [`crate::unregister_login_agent`].
pub fn unregister(agent: &Agent) -> Result<(), AgentError> {
	let (label, service) = service(agent)?;
	// SAFETY: a property read on a live service.
	let status = unsafe { service.status() };
	if !matches!(status, SMAppServiceStatus::Enabled | SMAppServiceStatus::RequiresApproval) {
		return Ok(());
	}
	// SAFETY: unregistering a live service; failures come back as `NSError`.
	match unsafe { service.unregisterAndReturnError() } {
		Ok(()) => {
			tracing::info!(label, "launch agent unregistered");
			Ok(())
		},
		Err(error) => Err(AgentError::Failed(format!(
			"cannot unregister launch agent {label}: {}",
			error.localizedDescription()
		))),
	}
}

/// See [`crate::login_agent_registered`].
pub fn registered(agent: &Agent) -> Result<bool, AgentError> {
	let (_, service) = service(agent)?;
	// SAFETY: a property read on a live service.
	match unsafe { service.status() } {
		SMAppServiceStatus::Enabled => Ok(true),
		SMAppServiceStatus::RequiresApproval => Err(AgentError::Disabled),
		_ => Ok(false),
	}
}

/// Registers `agent` unless it is, and returns its label once enabled.
fn enable(agent: &Agent) -> Result<String, AgentError> {
	let (label, service) = service(agent)?;
	// An agent never registered reads as not found too (macOS 27), not only
	// as not registered; the bundle carries it, so either way it registers.
	// SAFETY: a property read on a live service.
	let status = unsafe { service.status() };
	let registered =
		if matches!(status, SMAppServiceStatus::NotRegistered | SMAppServiceStatus::NotFound) {
			// SAFETY: registering a live service; failures come back as `NSError`.
			let registered = unsafe { service.registerAndReturnError() };
			if registered.is_ok() {
				tracing::info!(label, "launch agent registered");
			}
			registered
		} else {
			Ok(())
		};
	// SAFETY: as above.
	match (unsafe { service.status() }, registered) {
		(SMAppServiceStatus::Enabled, _) => Ok(label),
		(SMAppServiceStatus::RequiresApproval, _) => Err(AgentError::Disabled),
		(_, Err(error)) => Err(AgentError::Failed(format!(
			"cannot register launch agent {label}: {}",
			error.localizedDescription()
		))),
		(other, Ok(())) => Err(AgentError::Failed(format!(
			"launch agent {label} is not enabled (status {})",
			other.0
		))),
	}
}

/// The process launchd runs for job `label` of this user's login session;
/// `None` when it runs none, or `launchctl` does not say.
fn running_pid(label: &str) -> Option<u32> {
	job_pid(&describe(label)?)
}

/// `launchctl print`'s description of job `label` of this user's login
/// session; `None` when launchd has no such job, or `launchctl` does not
/// run.
fn describe(label: &str) -> Option<String> {
	let uid = stencil_sys::user::uid();
	let output = Command::new("/bin/launchctl")
		.arg("print")
		.arg(format!("gui/{uid}/{label}"))
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.inspect_err(|error| tracing::debug!(label, error = %error, "cannot run launchctl"))
		.ok()?;
	if !output.status.success() {
		return None;
	}
	Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The `program = PATH` line of a `launchctl print` job description: the
/// program launchd runs for it.
fn job_program(description: &str) -> Option<&str> {
	description
		.lines()
		.find_map(|line| line.trim().strip_prefix("program = "))
		.map(str::trim)
}

/// The `pid = N` line of a `launchctl print` job description: present while
/// the job runs.
fn job_pid(description: &str) -> Option<u32> {
	description
		.lines()
		.find_map(|line| line.trim().strip_prefix("pid = "))
		.and_then(|pid| pid.trim().parse().ok())
}

/// Has launchd start job `label` of this user's login session, unless it
/// runs already.
fn kickstart(label: &str) -> Result<(), AgentError> {
	let uid = stencil_sys::user::uid();
	let output = Command::new("/bin/launchctl")
		.arg("kickstart")
		.arg(format!("gui/{uid}/{label}"))
		.stdin(Stdio::null())
		.output()
		.map_err(|error| AgentError::Failed(format!("cannot run launchctl: {error}")))?;
	if output.status.success() {
		tracing::debug!(label, "launch agent started");
		return Ok(());
	}
	Err(AgentError::Failed(format!(
		"launchctl kickstart {label}: {}",
		String::from_utf8_lossy(&output.stderr).trim()
	)))
}

#[cfg(test)]
mod tests {
	use super::{job_pid, job_program};

	#[test]
	fn a_running_jobs_pid_is_read_and_a_stopped_one_has_none() {
		let running = "gui/501/com.example.app.daemon = {\n\tactive count = 1\n\tpath = \
		               /Applications/Example.app/Contents/Library/LaunchAgents/com.example.app.\
		               daemon.plist\n\tstate = running\n\n\tprogram = \
		               /Applications/Example.app/Contents/MacOS/example\n\tpid = 4242\n\timmediate \
		               reason = speculative\n}\n";
		assert_eq!(job_pid(running), Some(4242));
		assert_eq!(job_program(running), Some("/Applications/Example.app/Contents/MacOS/example"));
		let stopped = "gui/501/com.example.app.daemon = {\n\tactive count = 0\n\tstate = not \
		               running\n\tlast exit code = 0\n}\n";
		assert_eq!(job_pid(stopped), None);
	}
}
