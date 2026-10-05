//! Agents: helper processes the system runs for the app from its bundle,
//! apart from the app's own processes, so they outlive it without the app
//! counting as still running.
//!
//! On macOS each [`Agent`] is a launch agent the bundle carries
//! (`Contents/Library/LaunchAgents/<label>.plist`, which `<app> bundle`
//! writes from [`agent_plist`](crate::agent_plist)). [`start_agent`]
//! registers it with `SMAppService` the first time (the system says so once
//! and lists it under System Settings › General › Login Items & Extensions,
//! where the user may turn it off) and has launchd start it. Its parent is
//! then launchd, not the app: a process the app spawns itself belongs to the
//! app, and macOS 27 keeps an app that quit while such a process runs in the
//! Dock as "Running in Background". Other systems have no agents.
//!
//! # Example
//! ```ignore
//! const DAEMON: Agent = Agent::new("daemon", &["daemon"]);
//! // #[app(agents = [DAEMON])] bundles it; at run time:
//! if stencil_platform::start_agent(&DAEMON).is_err() {
//! 	spawn_daemon_myself();
//! }
//! ```

/// A helper process the system runs for the app from its bundle.
///
/// The app's executable with [`Agent::args`], as launch agent
/// `<bundle id>.<name>` on macOS. Declared in
/// [`AppIdentity::agents`](crate::AppIdentity::agents) (`#[app(agents =
/// […])]`), started by [`start_agent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agent {
	/// Unique among the app's agents: the last component of its label.
	pub name: &'static str,
	/// The app executable's arguments.
	pub args: &'static [&'static str],
}

impl Agent {
	/// Agent `name`, running the app's executable with `args`.
	pub const fn new(name: &'static str, args: &'static [&'static str]) -> Self {
		Self { name, args }
	}

	/// Its launchd label in the app whose bundle id is `app_id`
	/// (`so.stencil.tern.daemon`).
	pub fn label(&self, app_id: &str) -> String {
		format!("{app_id}.{}", self.name)
	}
}

/// Why [`start_agent`] did not start an agent.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AgentError {
	/// The system has no agents, or this process runs from no bundle that
	/// carries this one (a development build, an older bundle).
	#[error("no launch agent in this app's bundle")]
	Unavailable,
	/// The user turned the app's background items off (System Settings ›
	/// General › Login Items & Extensions).
	#[error("the app's background items are turned off in Login Items")]
	Disabled,
	/// The system refused to register or start it; its message.
	#[error("{0}")]
	Failed(String),
}

/// Has the system start the app's `agent`, registering it the first time.
///
/// Returns once launchd started it or found it running (it may still be
/// starting up). Blocks briefly: on macOS it asks `SMAppService`, then runs
/// `launchctl kickstart`.
///
/// # Errors
/// [`AgentError::Unavailable`] off macOS and outside a bundle carrying the
/// agent, [`AgentError::Disabled`] when the user turned it off,
/// [`AgentError::Failed`] when registering or starting it fails. The app
/// then starts the helper itself.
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
