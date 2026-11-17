//! Agents: helper processes the system runs for the app from its bundle,
//! apart from the app's own processes, so they outlive it without the app
//! counting as still running.
//!
//! On macOS each [`Agent`] is a launch agent the bundle carries
//! (`Contents/Library/LaunchAgents/<label>.plist`, which `<app> bundle`
//! writes from [`agent_plist`](crate::agent_plist)), running the app's
//! executable as the app. [`start_agent`]
//! registers it with `SMAppService` the first time (the system says so once
//! and lists it under System Settings › General › Login Items & Extensions,
//! where the user may turn it off) and has launchd start it. Its parent is
//! then launchd, not the app: a process the app spawns itself belongs to the
//! app, and macOS 27 keeps an app that quit while such a process runs in the
//! Dock as "Running in Background".
//!
//! A login agent ([`Agent::login`]) is one the system runs at each login
//! once [`register_login_agent`] registered it: on macOS its launch agent
//! runs at load (registering starts it too); on Linux it is an XDG autostart
//! entry (`$XDG_CONFIG_HOME/autostart/<label>.desktop`); on Windows a value
//! `<label>` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//! The user may turn it off in the desktop's settings (Login Items, the
//! desktop's startup applications, Task Manager's Startup apps). Only macOS
//! starts agents on demand ([`start_agent`]); other systems have no such
//! agents.
//!
//! On Windows a login command ([`register_login_command`]) is such a `Run`
//! value for a program and arguments known only at run time (an [`Agent`]'s
//! are fixed): [`login_command`] reads it back as words,
//! [`unregister_login_command`] removes it.
//!
//! # Example
//! ```ignore
//! const DAEMON: Agent = Agent::new("daemon", &["daemon"]);
//! // `BundleConfig { agents: &[DAEMON], .. }` bundles it; at run time:
//! if stencil_platform::start_agent(&DAEMON).is_err() {
//! 	spawn_daemon_myself();
//! }
//! ```

#[cfg(windows)]
use std::path::Path;

/// A helper process the system runs for the app from its bundle.
///
/// The app's executable with [`Agent::args`], as launch agent
/// `<bundle id>.<name>` on macOS.
/// Declared in [`BundleConfig::agents`](crate::BundleConfig::agents)
/// (`#[app(bundle = …)]`), started by [`start_agent`], or at each login while
/// [`register_login_agent`] registered an [`Agent::login`] one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agent {
	/// Unique among the app's agents: the last component of its label.
	pub name:     &'static str,
	/// The app executable's arguments.
	pub args:     &'static [&'static str],
	/// The system runs it at each login while registered
	/// ([`register_login_agent`]); macOS launch agents get `RunAtLoad`.
	pub at_login: bool,
}

impl Agent {
	/// Agent `name`, running the app's executable with `args`.
	pub const fn new(name: &'static str, args: &'static [&'static str]) -> Self {
		Self { name, args, at_login: false }
	}

	/// Login agent `name`: the system runs the app's executable with `args`
	/// at each login while [`register_login_agent`] registered it.
	pub const fn login(name: &'static str, args: &'static [&'static str]) -> Self {
		Self { name, args, at_login: true }
	}

	/// Its launchd label in the app whose bundle id is `app_id`
	/// (`com.example.app.daemon`).
	pub fn label(&self, app_id: &str) -> String {
		format!("{app_id}.{}", self.name)
	}
}

/// Why [`start_agent`] did not start an agent, or a login agent's
/// registration failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AgentError {
	/// The system has no agents, or this process runs from no bundle that
	/// carries this one (a development build, an older bundle), or (Linux)
	/// there is no config directory.
	#[error("no launch agent in this app's bundle")]
	Unavailable,
	/// The user turned the app's background items off (System Settings ›
	/// General › Login Items & Extensions).
	#[error("the app's background items are turned off in Login Items")]
	Disabled,
	/// The system refused to register, start or unregister it; what failed
	/// and why.
	#[error("{0}")]
	Failed(String),
}

/// Has the system start the app's `agent`, registering it the first time.
///
/// Returns once launchd ran its program or found it running (the program
/// may still be starting up). Blocks briefly: on macOS it asks
/// `SMAppService`, then runs `launchctl kickstart` and watches
/// `launchctl print` until the spawn settles (up to a second).
///
/// # Errors
/// [`AgentError::Unavailable`] off macOS and outside a bundle carrying the
/// agent, [`AgentError::Disabled`] when the user turned it off,
/// [`AgentError::Failed`] when registering or starting it fails. The app
/// then starts the helper itself. A job launchd failed to spawn (one whose
/// recorded launch constraint the program no longer meets, as after the
/// agent's program moved within the bundle) is registered again in the
/// background for the next start (macOS). A process of the app's helper
/// ([`MacBundle::helper`](crate::MacBundle::helper)) registers nothing: it
/// starts the job the app registered, when launchd has it.
#[cfg_attr(
	not(target_os = "macos"),
	expect(clippy::missing_const_for_fn, reason = "the macOS body asks the system")
)]
pub fn start_agent(agent: &Agent) -> Result<(), AgentError> {
	#[cfg(target_os = "macos")]
	{
		crate::mac::agent::start(agent)
	}
	#[cfg(not(target_os = "macos"))]
	{
		let _ = agent;
		Err(AgentError::Unavailable)
	}
}

/// The process the system runs for the app's `agent` now: `None` when it
/// runs none (or was never registered, which [`start_agent`] does). Tells a
/// helper the system runs from one the app started itself.
///
/// Blocks briefly: on macOS it asks `SMAppService`, then runs
/// `launchctl print`.
///
/// # Errors
/// As [`start_agent`]: [`AgentError::Unavailable`] off macOS and outside a
/// bundle carrying the agent, [`AgentError::Disabled`] when the user turned
/// it off.
#[cfg_attr(
	not(target_os = "macos"),
	expect(clippy::missing_const_for_fn, reason = "the macOS body asks the system")
)]
pub fn agent_process(agent: &Agent) -> Result<Option<u32>, AgentError> {
	#[cfg(target_os = "macos")]
	{
		crate::mac::agent::process(agent)
	}
	#[cfg(not(target_os = "macos"))]
	{
		let _ = agent;
		Err(AgentError::Unavailable)
	}
}

/// Has the system run `agent` at each login from now on.
///
/// Registers its launch agent (macOS, which starts it now too), writes its
/// autostart entry (Linux) or its `Run` value (Windows, turning it back on
/// if Task Manager turned it off).
///
/// # Errors
/// [`AgentError::Unavailable`] on other systems, outside a bundle carrying
/// the agent (macOS) or without a config directory (Linux),
/// [`AgentError::Disabled`] when the user turned the app's background items
/// off (macOS), [`AgentError::Failed`] when the system refuses.
#[cfg_attr(
	not(any(target_os = "macos", target_os = "linux", windows)),
	expect(clippy::missing_const_for_fn, reason = "the desktop bodies ask the system")
)]
pub fn register_login_agent(agent: &Agent) -> Result<(), AgentError> {
	#[cfg(target_os = "macos")]
	{
		crate::mac::agent::register(agent)
	}
	#[cfg(target_os = "linux")]
	{
		crate::linux::agent::register(agent)
	}
	#[cfg(windows)]
	{
		crate::win::agent::register(agent)
	}
	#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
	{
		let _ = agent;
		Err(AgentError::Unavailable)
	}
}

/// Stops the system running `agent` at login; a no-op when it does not.
///
/// # Errors
/// As [`register_login_agent`], without [`AgentError::Disabled`].
#[cfg_attr(
	not(any(target_os = "macos", target_os = "linux", windows)),
	expect(clippy::missing_const_for_fn, reason = "the desktop bodies ask the system")
)]
pub fn unregister_login_agent(agent: &Agent) -> Result<(), AgentError> {
	#[cfg(target_os = "macos")]
	{
		crate::mac::agent::unregister(agent)
	}
	#[cfg(target_os = "linux")]
	{
		crate::linux::agent::unregister(agent)
	}
	#[cfg(windows)]
	{
		crate::win::agent::unregister(agent)
	}
	#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
	{
		let _ = agent;
		Err(AgentError::Unavailable)
	}
}

/// Repairs `agent`'s autostart entry where a build from October to
/// November 2026 wrote it malformed (`NoDisplay=true\`), unless the user
/// turned it off; whether it did. Leaves its command and any other line
/// as they are.
///
/// # Errors
/// [`AgentError::Unavailable`] without a config directory,
/// [`AgentError::Failed`] when the entry cannot be read or written.
#[cfg(target_os = "linux")]
pub fn repair_login_agent(agent: &Agent) -> Result<bool, AgentError> {
	crate::linux::agent::repair(agent)
}

/// Has Explorer run `program` with `args` at each login: a login agent
/// whose command is known only at run time.
///
/// It is value `label` under
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, turned back on if
/// Task Manager turned it off. `program` loses a verbatim (`\\?\`) prefix,
/// which the shell refuses; each word is quoted as the program will read
/// it ([`login_command`] reads it back).
///
/// # Errors
/// [`AgentError::Failed`] when `program` is no Unicode path, a word holds
/// a NUL, or the registry refuses.
#[cfg(windows)]
pub fn register_login_command(
	label: &str,
	program: &Path,
	args: &[&str],
) -> Result<(), AgentError> {
	crate::win::agent::register_command(label, program, args)
}

/// The words of login command `label` ([`register_login_command`]): its
/// program first, then its arguments, as the program reads them. `None`
/// when there is none; whether Task Manager turned it off is not asked.
///
/// # Errors
/// [`AgentError::Failed`] when the registry cannot be read.
#[cfg(windows)]
pub fn login_command(label: &str) -> Result<Option<Vec<String>>, AgentError> {
	crate::win::agent::command(label)
}

/// Removes login command `label` ([`register_login_command`]); a no-op when
/// there is none.
///
/// # Errors
/// [`AgentError::Failed`] when the registry refuses.
#[cfg(windows)]
pub fn unregister_login_command(label: &str) -> Result<(), AgentError> {
	crate::win::agent::unregister_command(label)
}

/// Whether the system runs `agent` at login now.
///
/// Registered and not turned off in the desktop's settings (a Linux
/// autostart entry with `Hidden=true` or `X-GNOME-Autostart-enabled=false`,
/// a Windows entry Task Manager turned off).
///
/// # Errors
/// As [`register_login_agent`]; on macOS [`AgentError::Disabled`] when the
/// user turned the app's background items off.
#[cfg_attr(
	not(any(target_os = "macos", target_os = "linux", windows)),
	expect(clippy::missing_const_for_fn, reason = "the desktop bodies ask the system")
)]
pub fn login_agent_registered(agent: &Agent) -> Result<bool, AgentError> {
	#[cfg(target_os = "macos")]
	{
		crate::mac::agent::registered(agent)
	}
	#[cfg(target_os = "linux")]
	{
		crate::linux::agent::registered(agent)
	}
	#[cfg(windows)]
	{
		crate::win::agent::registered(agent)
	}
	#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
	{
		let _ = agent;
		Err(AgentError::Unavailable)
	}
}
