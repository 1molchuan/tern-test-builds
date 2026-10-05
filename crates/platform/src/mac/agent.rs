//! macOS agents ([`crate::agent`]): launch agents in the main bundle's
//! `Contents/Library/LaunchAgents`, registered through `SMAppService` and
//! started with `launchctl kickstart` (`SMAppService` registers a job but
//! starts none that is not run at load, and launchd has no public API that
//! does).

use std::{
	path::PathBuf,
	process::{Command, Stdio},
};

use objc2_foundation::{NSBundle, NSString};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use crate::{Agent, AgentError};

/// See [`crate::start_agent`].
pub fn start(agent: &Agent) -> Result<(), AgentError> {
	let bundle = NSBundle::mainBundle();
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
		(SMAppServiceStatus::Enabled, _) => kickstart(&label),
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

/// Has launchd start job `label` of this user's login session, unless it
/// runs already.
fn kickstart(label: &str) -> Result<(), AgentError> {
	// SAFETY: getuid has no preconditions.
	let uid = unsafe { libc::getuid() };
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
