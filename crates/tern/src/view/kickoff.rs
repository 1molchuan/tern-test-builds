//! Kick off to cloud in the window: the ⌘K command sends the focused
//! pane's checkout to a cloud.stencil.so machine and opens a session
//! there ([`crate::kickoff`]).
//!
//! [`start`] runs one [`Job`] on a thread; while it runs a pill in the
//! chrome names its step (`kickoff.css`, hidden behind the gate like the
//! Restart to update pill; it arrives like that pill,
//! [`super::update::arrive`], then its color field drifts at a few frames
//! a second while the job works) and a click asks to stop it
//! ([`super::ask::stop_kickoff`]). [`poll`] applies what the job reports:
//! once the machine is ready ([`adopt`]) the host "`<name> (cloud)`" joins
//! the window and its first session opens at the project
//! ([`crate::session::Session::open_fresh_at`]). The cloud host is saved
//! like any host, so a relaunch (Restart to Update) within the server's
//! grace period reconnects to it.
//!
//! A [`Keeper`] heartbeats the machines whose hosts are connected and
//! lists them; a machine the server released leaves the window.
//! Disconnecting from a cloud host asks first ([`super::ask::release`]),
//! since it releases the machine ([`released`]).
//!
//! The feature ships behind the `TERN_KICKOFF` flag
//! ([`crate::kickoff::enabled`]), off by default: then this view stays
//! empty, the command is not offered, and no keeper starts. Scenarios
//! show the pill at a step without the cloud (`kickoff …`, [`Script`]).

use std::{fmt, path::PathBuf};

use stencil_kit::ToastLevel;
use stencil_ui::{NodeId, TimerId, ui};
use stencil_window::{CommandError, Settle, Wake};

use super::{Tern, ask, gate, inbox};
use crate::{
	daemon::remote::{self, HostSpec},
	gitinfo,
	kickoff::{
		cloud::{Machine, MachineState},
		job::{Event, Job, Order, Ready, Step},
		keeper::Keeper,
	},
	session::{
		Session,
		hosts::{self, HostId, HostState, Start},
	},
};

/// The window's side of kicking off.
#[derive(Default)]
pub struct View {
	/// Wakes the window when the job or the keeper has news.
	wake:      Option<Wake>,
	/// The running kick off.
	job:       Option<Job>,
	/// Heartbeats connected machines and lists them.
	keeper:    Option<Keeper>,
	/// The account's machines, as the keeper last listed them (plus the
	/// one a job just made).
	machines:  Vec<Machine>,
	/// The job's step, as the pill says it.
	step:      Option<String>,
	/// The chrome's pills (tab bar, the vertical tab column).
	pills:     Vec<NodeId>,
	/// Ends the pills' arrival ([`super::update::arrive`]).
	arrival:   Option<TimerId>,
	/// What the pills last showed: the step while a job runs.
	shown:     Option<String>,
	/// A scenario's stand-in for a running job: the checkout it names
	/// ([`Script`]).
	scripted:  Option<String>,
	/// The machine ids the keeper heartbeats: those whose host is
	/// connected.
	connected: Vec<String>,
}

/// Mounts the hidden progress pills, one per chrome, in the Restart to
/// update pills' slots ([`super::update::mount`]).
pub fn mount(app: &mut Tern) {
	let slots = [inbox::badge_button(app), None];
	let sidebar = app.regions.sidebar;
	for before in slots {
		let parent = before.and_then(|b| app.ui.parent(b)).unwrap_or(sidebar);
		let ui = &mut app.ui;
		let pill = ui!(ui, parent =>
			<button class="tn-kick" aria-label="Kicking off to cloud" on:click={|app: &mut Tern, _| stop_asked(app)}>
				<span class="tn-kick-fx" aria-hidden="true"/>
				<i:rocket/><span class="lbl"/>
			</button>
		)
		.root;
		if before.is_some() {
			ui.insert_before(parent, pill, before);
		}
		app.kickoff.pills.push(pill);
	}
}

/// Keeps `wake` for the job and the keeper; starts the keeper when a
/// gated window with someone signed in has a cloud host saved (a relaunch
/// within the grace period keeps its machine).
pub fn attach(app: &mut Tern, wake: Wake) {
	app.kickoff.wake = Some(wake);
	if !crate::kickoff::enabled() {
		return;
	}
	let saved = remote::hosts()
		.iter()
		.any(|h| h.spec.endpoint_id().is_some());
	if saved && gate::access(app).is_some() {
		start_keeper(app);
	}
}

/// Starts the keeper (once) in a gated window that can be woken.
fn start_keeper(app: &mut Tern) {
	if app.kickoff.keeper.is_some() {
		return;
	}
	let (Some(access), Some(wake)) = (gate::access(app), app.kickoff.wake.clone()) else {
		return;
	};
	match Keeper::start(access, wake) {
		Ok(keeper) => app.kickoff.keeper = Some(keeper),
		Err(e) => tracing::warn!(error = %e, "cannot start cloud keeper"),
	}
}

/// Whether Kick off to cloud can run.
///
/// The feature is on ([`crate::kickoff::enabled`]) and so are remote hosts
/// (the machine is one), someone is signed in, no kick off runs, and the
/// focused pane is this machine's, inside a git checkout.
pub fn available(app: &Tern) -> bool {
	crate::kickoff::enabled()
		&& app.session.remote_enabled()
		&& gate::signed_in(app)
		&& app.kickoff.job.is_none()
		&& root(app).is_some()
}

/// The checkout the focused pane is in, when the pane is this machine's.
fn root(app: &Tern) -> Option<PathBuf> {
	app.session
		.focused()
		.filter(|p| hosts::host_of(p.id) == hosts::LOCAL)
		.and_then(|p| gitinfo::root_of(&p.cwd))
}

/// Kick off to cloud: sends the focused pane's checkout to a new machine
/// and says why not when it can't.
pub fn start(app: &mut Tern) {
	let _span = tracing::debug_span!("kickoff_start").entered();
	if !crate::kickoff::enabled() || !app.session.remote_enabled() || app.kickoff.job.is_some() {
		return;
	}
	let Some(access) = gate::access(app).filter(|_| gate::signed_in(app)) else {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Sign in to Stencil to kick off", "");
		return;
	};
	let Some(pane) = app.session.focused() else {
		return;
	};
	if hosts::host_of(pane.id) != hosts::LOCAL {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"Kick off works from this machine's panes",
			"",
		);
		return;
	}
	let Some(root) = gitinfo::root_of(&pane.cwd) else {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"Kick off needs a git repository",
			"",
		);
		return;
	};
	let Some(wake) = app.kickoff.wake.clone() else {
		return;
	};
	let settings = &app.session.settings;
	let order = Order {
		root,
		size: settings.cloud.size,
		include: settings.cloud.include.clone(),
		github: settings.cloud.github,
		git: settings.git.git_config(),
	};
	let name = crate::kickoff::project_name(&order.root);
	match Job::start(order, access, wake) {
		Ok(job) => {
			tracing::info!(%name, "kick off started");
			app.kickoff.step = Some(describe(&name, &Step::Packing));
			app.kickoff.job = Some(job);
		},
		Err(e) => {
			tracing::error!(%name, error = %e, "cannot start kick off");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&format!("Couldn't kick off {name}"),
				&e.to_string(),
			);
		},
	}
	start_keeper(app);
	app.render();
}

/// The pill's words for `step` of kicking off `name`.
fn describe(name: &str, step: &Step) -> String {
	match step {
		Step::Packing => format!("Packing {name}…"),
		Step::Starting => String::from("Starting a cloud machine…"),
		Step::Installing => String::from("Installing Tern…"),
		Step::Connecting => String::from("Connecting…"),
		Step::Uploading { sent, total } => {
			format!("Uploading {}/{} MB…", mb(*sent), mb(*total))
		},
		Step::SettingUp(line) => format!("Setting up {name} · {line}"),
	}
}

/// `bytes` in whole megabytes.
const fn mb(bytes: u64) -> u64 {
	bytes / 1_000_000
}

/// The pill was clicked: asks to stop the running kick off.
fn stop_asked(app: &mut Tern) {
	if let Some(name) = app.kickoff.job.as_ref().map(|j| j.name().to_owned()) {
		ask::stop_kickoff(app, &name);
	}
}

/// Applies what the job and the keeper reported since the last poll.
pub fn poll(app: &mut Tern) {
	let mut changed = false;
	let polled = app
		.kickoff
		.job
		.as_ref()
		.map(|job| (job.name().to_owned(), job.poll()));
	if let Some((name, events)) = polled {
		changed |= !events.is_empty();
		for event in events {
			match event {
				Event::Step(step) => app.kickoff.step = Some(describe(&name, &step)),
				Event::Ready(ready) => {
					finish(app);
					adopt(app, ready);
				},
				Event::Failed(e) => {
					finish(app);
					tracing::error!(%name, error = %e, "kick off failed");
					stencil_kit::toast_level(
						&mut app.ui,
						ToastLevel::Error,
						&format!("Couldn't kick off {name}"),
						&e,
					);
				},
				Event::Canceled => {
					finish(app);
					tracing::info!(%name, "kick off canceled");
					stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Kick off canceled", "");
				},
			}
		}
	}
	if let Some(machines) = app.kickoff.keeper.as_ref().and_then(Keeper::poll) {
		app.kickoff.machines = machines;
		changed = true;
		reap(app);
	}
	heartbeat(app);
	if changed {
		sync(app);
	}
}

/// The job is over: drops it and its step.
fn finish(app: &mut Tern) {
	app.kickoff.job = None;
	app.kickoff.step = None;
}

/// Tells the keeper which machines to heartbeat: those whose host is
/// connected.
fn heartbeat(app: &mut Tern) {
	let Tern { kickoff, session, .. } = app;
	let connected: Vec<String> = kickoff
		.machines
		.iter()
		.filter(|m| m.state != MachineState::Released)
		.filter(|m| host_of_machine(session, m).is_some_and(|h| h.state == HostState::Connected))
		.map(|m| m.id.clone())
		.collect();
	if kickoff.connected != connected {
		if let Some(keeper) = &kickoff.keeper {
			keeper.set_connected(connected.clone());
		}
		kickoff.connected = connected;
	}
}

/// Takes released machines out of the window: their hosts leave (with a
/// word), and saved hosts no window shows are forgotten.
fn reap(app: &mut Tern) {
	let released: Vec<Machine> = app
		.kickoff
		.machines
		.iter()
		.filter(|m| m.state == MachineState::Released)
		.cloned()
		.collect();
	for machine in released {
		let Some(spec) = spec_of(&machine) else {
			continue;
		};
		if let Some(id) = host_of_machine(&app.session, &machine).map(|h| h.id) {
			tracing::info!(machine = %machine.id, "cloud machine released");
			app.session.disconnect_host(id);
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&format!("{} (cloud) was released", machine.name),
				machine.error.as_deref().unwrap_or_default(),
			);
		} else if !app.session.is_ephemeral()
			&& remote::hosts().iter().any(|h| h.spec == spec)
			&& let Err(e) = remote::remove_host(&spec)
		{
			tracing::warn!(machine = %machine.id, error = %e, "cannot forget cloud host");
		}
	}
}

/// How `machine` is reached: its endpoint id as a host spec.
fn spec_of(machine: &Machine) -> Option<HostSpec> {
	machine.endpoint_id.as_deref()?.parse().ok()
}

/// The window host reached at `machine`'s endpoint.
fn host_of_machine<'a>(session: &'a Session, machine: &Machine) -> Option<&'a hosts::Host> {
	let address = spec_of(machine)?.to_string();
	session.hosts().iter().find(|h| h.address() == address)
}

/// The machine is ready: the host "`<name> (cloud)`" joins the window
/// (saved like any host) with its first session at the project.
pub fn adopt(app: &mut Tern, ready: Ready) {
	let Ready { machine, address, dir, warning, github_sent } = ready;
	let name = machine.name.clone();
	let host = format!("{name} (cloud)");
	let spec = match address.parse::<HostSpec>() {
		Ok(spec) => spec,
		Err(e) => {
			tracing::error!(%address, error = %e, "cloud machine has no usable address");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&format!("Couldn't connect to {host}"),
				&e.to_string(),
			);
			return;
		},
	};
	if !app.session.is_ephemeral() {
		if let Err(e) = remote::add_host(&spec) {
			tracing::warn!(error = %e, "cannot save cloud host");
		}
		if let Err(e) = remote::rename_host(&spec, Some(host.as_str())) {
			tracing::warn!(error = %e, "cannot save cloud host name");
		}
	}
	match app.session.add_host(&spec.to_string()) {
		Ok(id) => {
			let cwd = PathBuf::from(dir.as_deref().unwrap_or("~"));
			app.session
				.open_fresh_at(id, Start { name: name.clone(), cwd });
		},
		Err(e) => {
			tracing::error!(error = %e, "cannot add cloud host");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&format!("Couldn't connect to {host}"),
				&e,
			);
		},
	}
	app.kickoff.machines.retain(|m| m.id != machine.id);
	app.kickoff.machines.push(machine);
	stencil_kit::toast(
		&mut app.ui,
		&format!("Kicked off {name}"),
		"Released when no window is connected to it",
	);
	if let Some(warning) = warning {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&format!("Couldn't set up {name} on the machine"),
			&warning,
		);
	}
	if app.session.settings.cloud.github && !github_sent {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"No GitHub sign-in to send",
			"Run gh auth login on the machine to push",
		);
	}
	app.render();
}

/// The machine behind host `host`, while it runs.
pub fn machine_of(app: &Tern, host: HostId) -> Option<&Machine> {
	let address = app.session.host(host)?.address();
	app.kickoff
		.machines
		.iter()
		.filter(|m| m.state != MachineState::Released)
		.find(|m| spec_of(m).is_some_and(|s| s.to_string() == address))
}

/// Release confirmed: releases machine `machine`, disconnects from host
/// `host` and says so.
pub fn released(app: &mut Tern, host: HostId, machine: &str) {
	let name = app
		.session
		.host(host)
		.map_or_else(|| String::from("the machine"), |h| h.name.clone());
	tracing::info!(machine, "cloud machine release requested");
	if let Some(keeper) = &app.kickoff.keeper {
		keeper.release(machine);
	}
	app.kickoff.machines.retain(|m| m.id != machine);
	app.session.disconnect_host(host);
	stencil_kit::toast(&mut app.ui, &format!("Released {name}"), "");
	app.render();
}

/// Stop confirmed: cancels the running kick off (its machine is released;
/// the job reports [`Event::Canceled`]).
pub fn stop(app: &mut Tern) {
	if let Some(job) = &app.kickoff.job {
		tracing::info!(name = job.name(), "kick off cancel requested");
		job.cancel();
	}
}

/// Shows the pills while a job runs, with its step.
pub fn sync(app: &mut Tern) {
	let html = app.ui.root();
	let name = match (&app.kickoff.job, &app.kickoff.scripted) {
		(Some(job), _) => Some(job.name()),
		(None, scripted) => scripted.as_deref(),
	};
	let title = name.map_or_else(String::new, |n| format!("Kicking off {n} · Click to stop"));
	let running = name.is_some() && !gate::is_shown(app);
	if running != app.ui.has_class(html, "tn-kickoff") {
		app.ui.toggle_class(html, "tn-kickoff", running);
		let pills = app.kickoff.pills.clone();
		super::update::arrive(&mut app.ui, &pills, running, &mut app.kickoff.arrival);
	}
	let shown = running.then(|| app.kickoff.step.clone().unwrap_or_default());
	if app.kickoff.shown == shown {
		return;
	}
	let label = shown.clone().unwrap_or_default();
	for pill in app.kickoff.pills.clone() {
		let lbl = app.ui.children(pill).last().copied();
		if let Some(lbl) = lbl {
			app.ui.set_text(lbl, &label);
		}
		app.ui.set_attr(pill, "title", title.clone());
	}
	app.kickoff.shown = shown;
}

/// The checkout [`Script`] kicks off.
const SCRIPT_NAME: &str = "stencil";

/// The `kickoff` world command: shows the pill at a step as if a job ran
/// (for the checkout [`SCRIPT_NAME`]), without the cloud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `kickoff packing|starting|installing|connecting`, `kickoff
	/// uploading <sent> <total>` (MB) or `kickoff setting-up "<line>"`.
	Step(Step),
	/// `kickoff off`: the stand-in job ends.
	Off,
}

impl Script {
	/// Parses the words after `kickoff`.
	///
	/// # Errors
	/// An unknown step, or `uploading` without two sizes.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let bytes = |megabytes: &str| megabytes.parse::<u64>().ok().map(|n| n * 1_000_000);
		match words {
			["packing"] => Ok(Self::Step(Step::Packing)),
			["starting"] => Ok(Self::Step(Step::Starting)),
			["installing"] => Ok(Self::Step(Step::Installing)),
			["connecting"] => Ok(Self::Step(Step::Connecting)),
			["uploading", sent, total] => match (bytes(sent), bytes(total)) {
				(Some(sent), Some(total)) => Ok(Self::Step(Step::Uploading { sent, total })),
				_ => Err(String::from("kickoff uploading takes <sent> <total> (MB)")),
			},
			["setting-up", line] => Ok(Self::Step(Step::SettingUp((*line).to_owned()))),
			["off"] => Ok(Self::Off),
			_ => Err(String::from(
				"kickoff takes packing, starting, installing, connecting, uploading <sent> <total>, \
				 setting-up \"<line>\" or off",
			)),
		}
	}

	/// Puts the stand-in job at the step (or ends it) and settles.
	///
	/// # Errors
	/// None: every step applies.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::Step(step) => {
				app.kickoff.scripted = Some(String::from(SCRIPT_NAME));
				app.kickoff.step = Some(describe(SCRIPT_NAME, step));
			},
			Self::Off => {
				app.kickoff.scripted = None;
				app.kickoff.step = None;
			},
		}
		app.render();
		Ok(Settle::After(450.0))
	}
}

impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Step(Step::Packing) => write!(f, "kickoff packing"),
			Self::Step(Step::Starting) => write!(f, "kickoff starting"),
			Self::Step(Step::Installing) => write!(f, "kickoff installing"),
			Self::Step(Step::Connecting) => write!(f, "kickoff connecting"),
			Self::Step(Step::Uploading { sent, total }) => {
				write!(f, "kickoff uploading {} {}", mb(*sent), mb(*total))
			},
			Self::Step(Step::SettingUp(line)) => write!(f, "kickoff setting-up {line:?}"),
			Self::Off => write!(f, "kickoff off"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn scenario_steps_parse_and_print_back() {
		for line in ["kickoff packing", "kickoff uploading 12 48", "kickoff off"] {
			let words: Vec<&str> = line.split(' ').skip(1).collect();
			assert_eq!(Script::parse(&words).map(|s| s.to_string()).as_deref(), Ok(line));
		}
		assert!(Script::parse(&["uploading", "12"]).is_err());
	}

	#[test]
	fn steps_read_as_the_pill_says_them() {
		assert_eq!(describe("repo", &Step::Packing), "Packing repo…");
		assert_eq!(describe("repo", &Step::Starting), "Starting a cloud machine…");
		assert_eq!(describe("repo", &Step::Installing), "Installing Tern…");
		assert_eq!(describe("repo", &Step::Connecting), "Connecting…");
		assert_eq!(
			describe("repo", &Step::Uploading { sent: 2_500_000, total: 10_000_000 }),
			"Uploading 2/10 MB…"
		);
		assert_eq!(
			describe("repo", &Step::SettingUp(String::from("Cloning"))),
			"Setting up repo · Cloning"
		);
	}

	#[test]
	fn machines_are_matched_to_hosts_by_endpoint() {
		// The Ed25519 base point: a valid public key.
		let endpoint = format!("58{}", "66".repeat(31));
		let machine = Machine {
			id:          String::from("m1"),
			name:        String::from("repo"),
			size:        String::from("default"),
			state:       MachineState::Running,
			endpoint_id: Some(endpoint.clone()),
			error:       None,
			created_at:  0,
			released_at: None,
		};
		let spec = spec_of(&machine).expect("an endpoint id parses");
		assert_eq!(spec.to_string(), endpoint.parse::<HostSpec>().unwrap().to_string());
		assert!(spec_of(&Machine { endpoint_id: None, ..machine }).is_none());
	}
}
