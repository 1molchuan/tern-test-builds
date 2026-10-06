//! World commands for remote hosts (see `world`).
//!
//! Goldens have no remote machine: a host is played by a session daemon
//! running in this process on a private socket (`remote loopback`),
//! attached through the same client a network connection yields — its
//! panes, directory listings and published structure take the real path —
//! and link states it never goes through are set directly.
//!
//! - `remote loopback <address>`: attach an in-process daemon as host
//!   `<address>` (`user@name`) and show its session; its first shell moves to
//!   the window's directory.
//! - `remote state <name> connected|connecting|stalled|reconnecting|failed
//!   [<message>]|verify <fingerprint>`: show host `<name>` in that state.
//! - `remote identity <name> <principal> <method> <from> <user>`: host
//!   `<name>`'s identity chain (`method`: `local`, `ssh-key`, `tailscale`).
//! - `remote service <name> <version>|old [system]`: host `<name>`'s Tern
//!   service runs `<version>` (a packaged build of a user's own service, which
//!   takes updates over the link; `system`: the system service), or (`old`) is
//!   one from before services said: Settings › Hosts offers Update when it is
//!   older than this Tern.
//! - `remote add [<address>]`: the Add remote host dialog, filled in.
//! - `remote stage <address> [<fingerprint>]`: a host the dialog waits on,
//!   connecting or (with a fingerprint) waiting for its key to be trusted.
//! - `remote peers <name>…`: the dialog's tailnet peers.
//! - `remote ssh-hosts <alias>…`: the dialog's `~/.ssh/config` hosts.
//! - `remote setup <destination>`: the dialog setting `<destination>` up over
//!   SSH, with no engine behind it: `remote setup-step <step> [<note>]` moves
//!   it to `<step>` (`login`, `inspect`, `install`, `service`, `route`) with
//!   that note, `remote setup-fail <step> <error> [terminal]` fails it there
//!   (`terminal`: ssh needs one to ask a password).
//! - `remote setup-offer <name>`: failed host `<name>` (`remote stage`, then
//!   `remote state … failed`) is one a setup over SSH may fix: the dialog
//!   offers that.
//! - `remote popover [<name>]`: host `<name>`'s popover (default: the current
//!   host).
//! - `remote hosts`: the palette's Hosts scope.
//! - `remote switch <name>`, `remote disconnect <name>`.
//! - `remote rtt <name> <ms>|off`: host `<name>`'s link round trip as its panes
//!   see it (predictive echo guesses above 30 ms and underlines its guesses
//!   above 80 ms); `off` goes back to the link's own.
//! - `remote peer-join <name> <identity>`: someone else attached to the current
//!   session's host from machine `<name>` as `<identity>` (a tailnet login,
//!   `alice@github`), as another window there would be: presence shows
//!   them. `remote peer-leave <name>`: they detach.
//! - `remote hold <name>`: output already on its way from host `<name>` lands,
//!   then the rest is held back, as if the link stalled (the echo of what is
//!   typed next is still on its way); `remote release <name>` lets it through.

use std::{fmt, time::Duration};

use stencil_window::{CommandError, Settle};

use super::{Tern, hosts, world};
#[cfg(not(target_os = "ios"))]
use crate::daemon::remote::{SetupEvent, SetupStep};
use crate::{
	daemon::{
		identity::{Hop, Identity, Method},
		remote::Service,
	},
	session::hosts::{HostId, HostState},
};

/// Settle after a command (ms).
const SETTLED_MS: f64 = 450.0;
/// Real time for output already on its way from an in-process daemon to
/// land before `remote hold` holds the rest.
const IN_FLIGHT: Duration = Duration::from_millis(300);

/// A remote-host world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remote {
	/// `remote loopback <address>`.
	Loopback(String),
	/// `remote state <name> <state>`.
	State(String, HostState),
	/// `remote identity <name> <principal> <method> <from> <user>`.
	Identity(String, [String; 4]),
	/// `remote service <name> <version>|old [system]` (`None`: old).
	Service(String, Option<String>, bool),
	/// `remote add [<address>]`.
	Add(String),
	/// `remote stage <address> [<fingerprint>]`.
	Stage(String, Option<String>),
	/// `remote peers <name>…`.
	Peers(Vec<String>),
	/// `remote ssh-hosts <alias>…`.
	SshHosts(Vec<String>),
	/// `remote setup…`.
	#[cfg(not(target_os = "ios"))]
	Setup(Setting),
	/// `remote popover [<name>]`.
	Popover(Option<String>),
	/// `remote hosts`.
	Hosts,
	/// `remote switch <name>`.
	Switch(String),
	/// `remote disconnect <name>`.
	Disconnect(String),
	/// `remote rtt <name> <ms>|off` (`None`: off).
	Rtt(String, Option<u64>),
	/// `remote hold <name>` (true) or `remote release <name>`.
	Hold(String, bool),
	/// `remote peer-join <name> <identity>`.
	PeerJoin(String, String),
	/// `remote peer-leave <name>`.
	PeerLeave(String),
}

/// A `remote setup…` command: the Add remote host dialog setting a host up
/// over SSH.
#[cfg(not(target_os = "ios"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
	/// `remote setup <destination>`.
	Start(String),
	/// `remote setup-step <step> [<note>]`.
	Step(SetupStep, String),
	/// `remote setup-fail <step> <error> [terminal]`.
	Fail(SetupStep, String, bool),
	/// `remote setup-offer <name>`.
	Offer(String),
}

/// The scenario names of the setup steps.
#[cfg(not(target_os = "ios"))]
const STEPS: [(SetupStep, &str); 5] = [
	(SetupStep::Login, "login"),
	(SetupStep::Inspect, "inspect"),
	(SetupStep::Install, "install"),
	(SetupStep::Service, "service"),
	(SetupStep::Route, "route"),
];

/// The setup step named `name` in scenarios.
#[cfg(not(target_os = "ios"))]
fn step(name: &str) -> Result<SetupStep, String> {
	STEPS
		.iter()
		.find(|(_, n)| *n == name)
		.map(|(s, _)| *s)
		.ok_or_else(|| format!("the step is login, inspect, install, service or route, not {name}"))
}

/// Setup step `step`'s scenario name.
#[cfg(not(target_os = "ios"))]
fn step_name(step: SetupStep) -> &'static str {
	STEPS
		.iter()
		.find(|(s, _)| *s == step)
		.map_or("login", |(_, n)| n)
}

/// The usage line.
const USAGE: &str = "remote takes loopback, state, identity, service, add, stage, peers, \
                     ssh-hosts, setup, setup-step, setup-fail, setup-offer, popover, hosts, \
                     switch, disconnect, rtt, hold, release, peer-join or peer-leave";

impl Remote {
	/// Parses `remote` with the rest of the line `text`; `None` when `head`
	/// is not `remote`.
	pub fn parse(head: &str, text: Option<String>) -> Option<Result<Self, String>> {
		if head != "remote" {
			return None;
		}
		let text = text.unwrap_or_default();
		let words: Vec<&str> = text.split_whitespace().collect();
		let owned = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		Some(match words.as_slice() {
			["loopback", address] => Ok(Self::Loopback((*address).to_owned())),
			["state", name, "connected"] => Ok(Self::State((*name).to_owned(), HostState::Connected)),
			["state", name, "connecting"] => {
				Ok(Self::State((*name).to_owned(), HostState::Connecting))
			},
			["state", name, "stalled"] => Ok(Self::State((*name).to_owned(), HostState::Stalled)),
			["state", name, "reconnecting", rest @ ..] => {
				let error = if rest.is_empty() {
					String::from("the network went away")
				} else {
					rest.join(" ")
				};
				Ok(Self::State((*name).to_owned(), HostState::Reconnecting { attempt: 2, error }))
			},
			["state", name, "failed", rest @ ..] => {
				let error = if rest.is_empty() {
					String::from("the connection timed out")
				} else {
					rest.join(" ")
				};
				Ok(Self::State((*name).to_owned(), HostState::Failed(error)))
			},
			["state", name, "verify", print] => {
				Ok(Self::State((*name).to_owned(), HostState::Verify((*print).to_owned())))
			},
			["identity", name, principal, method, from, user] => Ok(Self::Identity(
				(*name).to_owned(),
				[principal, method, from, user].map(|s| (*s).to_owned()),
			)),
			["service", name, version, rest @ ..] if matches!(rest, [] | ["system"]) => {
				let version = (*version != "old").then(|| (*version).to_owned());
				Ok(Self::Service((*name).to_owned(), version, !rest.is_empty()))
			},
			["add"] => Ok(Self::Add(String::new())),
			["add", address] => Ok(Self::Add((*address).to_owned())),
			["stage", address] => Ok(Self::Stage((*address).to_owned(), None)),
			["stage", address, print] => {
				Ok(Self::Stage((*address).to_owned(), Some((*print).to_owned())))
			},
			["peers", names @ ..] => Ok(Self::Peers(owned(names))),
			["ssh-hosts", names @ ..] => Ok(Self::SshHosts(owned(names))),
			#[cfg(not(target_os = "ios"))]
			["setup", destination] => Ok(Self::Setup(Setting::Start((*destination).to_owned()))),
			#[cfg(not(target_os = "ios"))]
			["setup-step", name, note @ ..] => {
				step(name).map(|s| Self::Setup(Setting::Step(s, note.join(" "))))
			},
			#[cfg(not(target_os = "ios"))]
			["setup-fail", name, rest @ ..] if !rest.is_empty() => {
				let (error, terminal) = match rest {
					[error @ .., "terminal"] if !error.is_empty() => (error, true),
					error => (error, false),
				};
				step(name).map(|s| Self::Setup(Setting::Fail(s, error.join(" "), terminal)))
			},
			#[cfg(not(target_os = "ios"))]
			["setup-offer", name] => Ok(Self::Setup(Setting::Offer((*name).to_owned()))),
			["popover"] => Ok(Self::Popover(None)),
			["popover", name] => Ok(Self::Popover(Some((*name).to_owned()))),
			["hosts"] => Ok(Self::Hosts),
			["switch", name] => Ok(Self::Switch((*name).to_owned())),
			["disconnect", name] => Ok(Self::Disconnect((*name).to_owned())),
			["rtt", name, "off"] => Ok(Self::Rtt((*name).to_owned(), None)),
			["rtt", name, ms] => ms
				.parse()
				.map(|ms| Self::Rtt((*name).to_owned(), Some(ms)))
				.map_err(|_| String::from("remote rtt takes a host and milliseconds or off")),
			["hold", name] => Ok(Self::Hold((*name).to_owned(), true)),
			["release", name] => Ok(Self::Hold((*name).to_owned(), false)),
			["peer-join", name, identity] => {
				Ok(Self::PeerJoin((*name).to_owned(), (*identity).to_owned()))
			},
			["peer-leave", name] => Ok(Self::PeerLeave((*name).to_owned())),
			_ => Err(String::from(USAGE)),
		})
	}

	/// Runs the command.
	///
	/// # Errors
	/// When a name matches no host, an address does not parse, or the
	/// in-process daemon does not answer.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let failed = |e: String| CommandError::Failed(e);
		match self {
			Self::Loopback(address) => {
				loopback(app, address).map_err(failed)?;
				app.render();
				return Ok(Settle::Until { done: world::ready, then: SETTLED_MS });
			},
			Self::State(name, state) => {
				let id = host(app, name)?;
				app.session.set_host_state(id, state.clone());
			},
			Self::Identity(name, [principal, method, from, user]) => {
				let id = host(app, name)?;
				let method = match method.as_str() {
					"local" => Method::Local,
					"ssh-key" => Method::SshKey,
					"tailscale" => Method::Tailscale,
					_ => return Err(failed(String::from("the method is local, ssh-key or tailscale"))),
				};
				let hop = Hop {
					principal: principal.clone(),
					method,
					from: from.clone(),
					host: name.clone(),
					user: user.clone(),
				};
				app.session
					.set_host_identity(id, Identity { hops: vec![hop] });
			},
			Self::Service(name, version, system) => {
				let id = host(app, name)?;
				let service = version
					.as_ref()
					.map_or_else(Service::default, |version| Service {
						version: version.clone(),
						commit:  String::from("0123456789abcdef0123456789abcdef01234567"),
						target:  String::from("linux-x86_64"),
						system:  *system,
						updates: !*system,
					});
				app.session.set_host_service(id, service);
			},
			Self::Add(address) => {
				app.render();
				hosts::open_dialog(app, address);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Stage(address, print) => {
				let id = app.session.stage_host(address).map_err(failed)?;
				if let Some(print) = print {
					app.session
						.set_host_state(id, HostState::Verify(print.clone()));
				}
				if !hosts::dialog_open(app) {
					hosts::open_dialog(app, address);
				}
				hosts::follow(app, id);
			},
			Self::Peers(names) => {
				let peers = names
					.iter()
					.map(|name| hosts::Peer {
						name:    name.clone(),
						address: format!("{name}:{}", crate::daemon::remote::DEFAULT_PORT),
						detail:  String::from("tailnet · Linux · online"),
					})
					.collect();
				hosts::set_peers(app, peers);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::SshHosts(names) => {
				hosts::set_ssh_hosts(app, names.clone());
				return Ok(Settle::After(SETTLED_MS));
			},
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Start(destination)) => hosts::stage_setup(app, destination),
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Step(step, note)) => {
				let mut events = vec![SetupEvent::Step(*step)];
				if !note.is_empty() {
					events.push(SetupEvent::Note(note.clone()));
				}
				hosts::setup_events(app, events);
			},
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Fail(step, error, needs_terminal)) => {
				hosts::setup_events(app, vec![SetupEvent::Failed {
					step:           *step,
					error:          error.clone(),
					needs_terminal: *needs_terminal,
				}]);
			},
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Offer(name)) => {
				let id = host(app, name)?;
				app.session.offer_setup(id);
				hosts::follow(app, id);
			},
			Self::Popover(name) => {
				app.render();
				let id = match name {
					Some(name) => host(app, name)?,
					None => app.session.current_host(),
				};
				let at = app.ui.viewport;
				hosts::open_popover(app, id, at[0] * 0.5 - 170.0, 64.0);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Hosts => {
				hosts::open_pick(app, hosts::Pick::Switch);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Switch(name) => {
				let id = host(app, name)?;
				app.session.switch_host(id);
			},
			Self::Disconnect(name) => {
				let id = host(app, name)?;
				hosts::disconnect(app, id);
			},
			Self::Rtt(name, ms) => {
				let id = host(app, name)?;
				app.session.set_host_rtt(id, ms.map(Duration::from_millis));
			},
			Self::Hold(name, true) => {
				let id = host(app, name)?;
				app.session.hold_host(id, Some(IN_FLIGHT));
				app.render();
				return Ok(Settle::Until { done: holding, then: 100.0 });
			},
			Self::Hold(name, false) => {
				let id = host(app, name)?;
				app.session.hold_host(id, None);
				// What arrived meanwhile woke nobody (its wake came while held):
				// apply it now.
				app.poll();
			},
			Self::PeerJoin(name, identity) => peer_join(app, name, identity).map_err(failed)?,
			Self::PeerLeave(name) => peer_leave(app, name).map_err(failed)?,
		}
		app.render();
		Ok(Settle::After(SETTLED_MS))
	}
}

/// Whether the holds `remote hold` asked for are in force.
fn holding(app: &Tern) -> bool {
	app.session.holds_in_force()
}

/// The host named `name`.
fn host(app: &Tern, name: &str) -> Result<HostId, CommandError> {
	app.session
		.hosts()
		.iter()
		.find(|h| h.name.eq_ignore_ascii_case(name))
		.map(|h| h.id)
		.ok_or_else(|| CommandError::Failed(format!("no host named “{name}”")))
}

/// Starts a session daemon in this process on a private socket, attaches
/// it as host `address` and moves its first shell to the window's
/// directory.
fn loopback(app: &mut Tern, address: &str) -> Result<(), String> {
	use std::{
		sync::atomic::{AtomicUsize, Ordering},
		time::{Duration, Instant},
	};

	use crate::daemon::client::Client;

	/// Loopback daemons started by this process (their sockets differ).
	static STARTED: AtomicUsize = AtomicUsize::new(0);
	let n = STARTED.fetch_add(1, Ordering::Relaxed);
	let dir = std::env::temp_dir().join(format!("tern-loopback-{}-{n}", std::process::id()));
	std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
	let socket = crate::daemon::private_socket(&dir);
	let path = socket.clone();
	std::thread::Builder::new()
		.name(String::from("tern-loopback"))
		.spawn(move || {
			if let Err(error) = crate::daemon::serve(&path) {
				tracing::error!(path = %path.display(), error = %error, "loopback daemon failed");
			}
		})
		.map_err(|e| e.to_string())?;
	let deadline = Instant::now() + Duration::from_secs(3);
	let (client, welcome) = loop {
		match Client::connect_to(&socket) {
			Ok(attached) => break attached,
			Err(error) if Instant::now() >= deadline => {
				return Err(format!("the loopback daemon did not answer: {error}"));
			},
			Err(_) => std::thread::sleep(Duration::from_millis(5)),
		}
	};
	let start = app.session.focused().map(|p| p.cwd.clone());
	let id = app.session.attach_client(address, client, welcome)?;
	let pane = app
		.session
		.tab()
		.filter(|t| crate::session::hosts::host_of(t.id) == id)
		.map(|t| t.focus);
	if let (Some(dir), Some(term)) = (
		start,
		pane
			.and_then(|p| app.session.pane_mut(p))
			.and_then(|p| p.term.as_mut()),
	) {
		let quoted = crate::browse::shell_quote(&dir.to_string_lossy());
		term.write(format!("cd {quoted} && clear\r").as_bytes());
	}
	Ok(())
}

/// Stages a client attached to the current session's host from machine
/// `from` as tailnet login `identity`, acting as the host's user; its
/// connection id follows the peers already there.
fn peer_join(app: &mut Tern, from: &str, identity: &str) -> Result<(), String> {
	use crate::daemon::wire::{ClientInfo, ClientKind};

	let id = app.session.current_host();
	let host = app.session.host(id).ok_or("no current host")?;
	let user = match &host.identity {
		Some(chain) => chain.acting().user.clone(),
		None => identity.split('@').next().unwrap_or(identity).to_owned(),
	};
	let hop = Hop::new(identity, Method::Tailscale, from, &host.name, &user);
	let conn = 1000 + u64::try_from(app.session.peers(id).len()).unwrap_or(0);
	let since = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
	app.session.stage_peer(id, ClientInfo {
		conn,
		identity: Identity { hops: vec![hop] },
		kind: ClientKind::Remote,
		since,
	});
	Ok(())
}

/// Detaches the staged clients from machine `from`.
fn peer_leave(app: &mut Tern, from: &str) -> Result<(), String> {
	let id = app.session.current_host();
	if app.session.drop_peer(id, from) {
		Ok(())
	} else {
		Err(format!("nobody from “{from}” is attached"))
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Remote {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Loopback(address) => write!(f, "remote loopback {address}"),
			Self::State(name, HostState::Connected) => write!(f, "remote state {name} connected"),
			Self::State(name, HostState::Connecting) => write!(f, "remote state {name} connecting"),
			Self::State(name, HostState::Stalled) => write!(f, "remote state {name} stalled"),
			Self::State(name, HostState::Reconnecting { error, .. }) => {
				write!(f, "remote state {name} reconnecting {error}")
			},
			Self::State(name, HostState::Failed(error)) => {
				write!(f, "remote state {name} failed {error}")
			},
			Self::State(name, HostState::Verify(print)) => {
				write!(f, "remote state {name} verify {print}")
			},
			Self::Identity(name, [principal, method, from, user]) => {
				write!(f, "remote identity {name} {principal} {method} {from} {user}")
			},
			Self::Service(name, version, system) => {
				let system = if *system { " system" } else { "" };
				write!(f, "remote service {name} {}{system}", version.as_deref().unwrap_or("old"))
			},
			Self::Add(address) if address.is_empty() => write!(f, "remote add"),
			Self::Add(address) => write!(f, "remote add {address}"),
			Self::Stage(address, None) => write!(f, "remote stage {address}"),
			Self::Stage(address, Some(print)) => write!(f, "remote stage {address} {print}"),
			Self::Peers(names) => write!(f, "remote peers {}", names.join(" ")),
			Self::SshHosts(names) => write!(f, "remote ssh-hosts {}", names.join(" ")),
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Start(destination)) => write!(f, "remote setup {destination}"),
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Step(step, note)) if note.is_empty() => {
				write!(f, "remote setup-step {}", step_name(*step))
			},
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Step(step, note)) => {
				write!(f, "remote setup-step {} {note}", step_name(*step))
			},
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Fail(step, error, terminal)) => {
				let terminal = if *terminal { " terminal" } else { "" };
				write!(f, "remote setup-fail {} {error}{terminal}", step_name(*step))
			},
			#[cfg(not(target_os = "ios"))]
			Self::Setup(Setting::Offer(name)) => write!(f, "remote setup-offer {name}"),
			Self::Popover(None) => write!(f, "remote popover"),
			Self::Popover(Some(name)) => write!(f, "remote popover {name}"),
			Self::Hosts => write!(f, "remote hosts"),
			Self::Switch(name) => write!(f, "remote switch {name}"),
			Self::Disconnect(name) => write!(f, "remote disconnect {name}"),
			Self::Rtt(name, Some(ms)) => write!(f, "remote rtt {name} {ms}"),
			Self::Rtt(name, None) => write!(f, "remote rtt {name} off"),
			Self::Hold(name, true) => write!(f, "remote hold {name}"),
			Self::Hold(name, false) => write!(f, "remote release {name}"),
			Self::PeerJoin(name, identity) => write!(f, "remote peer-join {name} {identity}"),
			Self::PeerLeave(name) => write!(f, "remote peer-leave {name}"),
		}
	}
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
	use super::*;

	/// `remote` followed by `rest`, parsed.
	fn parse(rest: &str) -> Result<Remote, String> {
		Remote::parse("remote", Some(rest.to_owned())).expect("a remote command")
	}

	#[test]
	fn setup_commands_parse_and_print_back() {
		let failed = parse("setup-fail login Permission denied (publickey,password) terminal");
		assert_eq!(
			failed,
			Ok(Remote::Setup(Setting::Fail(
				SetupStep::Login,
				String::from("Permission denied (publickey,password)"),
				true,
			)))
		);
		assert_eq!(
			parse("setup-fail install no space left"),
			Ok(Remote::Setup(Setting::Fail(SetupStep::Install, String::from("no space left"), false))),
			"without the flag ssh needs no terminal"
		);
		assert!(parse("setup-fail login").is_err(), "a failure says why");
		assert!(parse("setup-step reboot").is_err(), "no such step");
		for line in [
			"remote ssh-hosts spark pi",
			"remote setup can@spark",
			"remote setup-step inspect",
			"remote setup-step install Downloading Tern 0.5.1 on spark…",
			"remote setup-fail login Permission denied terminal",
			"remote setup-offer spark",
			"remote service spark 0.5.1",
			"remote service spark 0.5.1 system",
			"remote service spark old",
		] {
			let command = parse(line.trim_start_matches("remote ")).expect(line);
			assert_eq!(command.to_string(), line);
		}
	}
}
