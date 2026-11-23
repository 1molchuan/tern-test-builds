//! Hosts: the machines a window's sessions run on.
//!
//! Every [`Space`](super::Space) belongs to one [`Host`]: this machine
//! ([`LOCAL`], its per-user daemon) or a remote one reached through
//! `tern remote serve` ([`crate::daemon::remote`]). The window attaches to
//! several daemons at once, one [`Client`] each, and keeps every host's
//! sessions, tabs and panes side by side in the one [`Session`].
//!
//! **Ids.** Each daemon hands a window its own block of ids, so two hosts'
//! ids may collide. The session keeps a remote host's ids tagged with its
//! slot in the top byte ([`host_of`]); the local host's slot is 0, so its
//! ids are the daemon's own. Ids travel to a daemon (spawns, input, the
//! published structure) untagged ([`native`]) and come back tagged.
//!
//! **Connecting.** [`Session::add_host`] connects on a worker thread. A
//! host met for the first time stops at [`HostState::Verify`] with its key's
//! fingerprint until the user pins it ([`Session::trust_host`]); once
//! attached, the host's saved structure is adopted and the host is
//! remembered ([`remote::add_host`]) so the next launch reconnects to it
//! ([`Session::restore_hosts`]). A connected client reconnects by itself;
//! its [`LinkState`] shows as [`HostState::Stalled`] while the host is
//! silent, [`HostState::Reconnecting`] once the connection is lost (for as
//! long as it takes) and, when the host refuses for good,
//! [`HostState::Failed`]; in each the user may retry
//! ([`Session::retry_host`]).
//! Reopening an unreachable saved cloud host first asks its recorded provider:
//! paused machines show [`HostState::Resuming`] while waking, running machines
//! retry, and discarded machines are forgotten. An attached cloud host does
//! the same when its link starts reconnecting, leaving the client's reconnect
//! loop to restore the connection. Provider checks are single-flight per host
//! and at least 30 seconds apart. Both handshakes use the same known-hosts pin;
//! changed cloud-provider settings are never guessed around.

use std::{sync::Arc, time::Duration};

#[cfg(not(target_arch = "wasm32"))]
use flume::{Receiver, Sender};
use stencil_lens::Registry;
use stencil_plugins::{
	catalog::Catalog,
	lens::{Lenses, Rules},
	widget::HostWidget,
};
#[cfg(not(target_arch = "wasm32"))]
use stencil_thread::Wake;
use web_time::Instant;

#[cfg(not(target_arch = "wasm32"))]
use super::{DEFAULT_SPACE, Toast};
use super::{Park, PathBuf, Session, Space};
#[cfg(not(target_arch = "wasm32"))]
use crate::daemon::client::Update;
#[cfg(not(target_arch = "wasm32"))]
use crate::daemon::{
	client::Welcome,
	remote::{self, ConnectError, HostSpec},
};
use crate::daemon::{
	client::{Client, GitLink, LinkState},
	identity::Identity,
	remote::{Service, Upgrade},
	wire::SharedHost,
};

/// The longest wait between two tries to close a window on a remote host
/// ([`Session::close_remote`]).
#[cfg(not(target_arch = "wasm32"))]
const CLOSE_RETRY_MOST: Duration = Duration::from_secs(30);

/// The shortest interval between lifecycle checks for a reconnecting host.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const CLOUD_RESUME_EVERY: Duration = Duration::from_secs(30);

/// A host's slot in the session (the top byte of its tagged ids).
pub type HostId = u8;

/// This machine.
pub const LOCAL: HostId = 0;

/// Where the slot sits in a tagged id.
const SHIFT: u32 = 56;
/// The daemon's own bits of a tagged id.
const NATIVE: u64 = (1 << SHIFT) - 1;

/// The host a tagged space, tab, split or pane id belongs to.
pub fn host_of(id: u64) -> HostId {
	HostId::try_from(id >> SHIFT).unwrap_or(LOCAL)
}

/// Daemon id `id` of host `host`, tagged for the session.
pub(crate) fn tagged(host: HostId, id: u64) -> u64 {
	(u64::from(host) << SHIFT) | (id & NATIVE)
}

/// Tagged id `id` as its daemon knows it.
pub const fn native(id: u64) -> u64 {
	id & NATIVE
}

/// How prose names this machine mid-sentence: "this Mac", "this PC", else
/// "this computer".
pub const THIS_MACHINE: &str = if cfg!(target_os = "macos") {
	"this Mac"
} else if cfg!(windows) {
	"this PC"
} else {
	"this computer"
};

/// [`THIS_MACHINE`] starting a sentence or label.
pub const THIS_MACHINE_LABEL: &str = if cfg!(target_os = "macos") {
	"This Mac"
} else if cfg!(windows) {
	"This PC"
} else {
	"This computer"
};

/// Whether host `host`'s programs run on this machine.
///
/// This machine's own,
/// except in a browser tab, whose one host is the machine serving the page
/// (a directory, shell or home there is its daemon's to resolve).
pub const fn on_this_machine(host: HostId) -> bool {
	host == LOCAL && !cfg!(target_arch = "wasm32")
}

/// Whether host `host`'s repositories run in this process (git, workers,
/// omp): this machine's, in a build that runs git itself; every other
/// host's run through its link.
pub const fn runs_git_here(host: HostId) -> bool {
	stencil_git::IN_PROCESS && on_this_machine(host)
}

/// Whether `host` (a shell's OSC 7 host) names this machine.
///
/// Its host name,
/// compared case-insensitively, with either side's short name (before the
/// first `.`) accepted too. A browser tab has no machine of its own.
pub fn names_this_machine(host: &str) -> bool {
	stencil_sys::user::host_name().is_some_and(|me| same_host(host, &me))
}

/// Whether `name` (a shell's OSC 7 host) names the machine host `host`'s shells
/// run on.
///
/// This machine for a window's own daemon, else the machine
/// its daemon's connection reached (the identity chain's last hop) — a
/// browser tab's one host, a remote host.
pub fn names_machine_of(hosts: &[Host], host: HostId, name: &str) -> bool {
	if on_this_machine(host) && names_this_machine(name) {
		return true;
	}
	hosts
		.iter()
		.filter(|h| h.id == host)
		.filter_map(|h| h.identity.as_ref()?.hops.last())
		.any(|hop| !hop.host.is_empty() && same_host(name, &hop.host))
}

/// Whether host names `a` and `b` name one machine: equal ignoring case, or
/// one is the other's short name (`box` and `box.lan`).
pub(crate) fn same_host(a: &str, b: &str) -> bool {
	let short = |s: &str| s.split('.').next().unwrap_or(s).to_owned();
	a.eq_ignore_ascii_case(b)
		|| a.eq_ignore_ascii_case(&short(b))
		|| short(a).eq_ignore_ascii_case(b)
}

/// Where a host is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKind {
	/// This machine.
	Local,
	/// A machine running `tern remote serve`, by its `user@host:port`
	/// address.
	Remote(String),
}

/// A host's connection, as the views show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostState {
	/// Connecting (first contact, a retry or a relaunch).
	Connecting,
	/// Its cloud provider is waking a paused machine before reconnecting.
	Resuming,
	/// First contact: the host's key (this fingerprint) waits for the user
	/// to pin it (trust on first use).
	Verify(String),
	/// Attached and live.
	Connected,
	/// Attached, but the host has not answered for a few seconds; what the
	/// user types is kept and goes out when it answers.
	Stalled,
	/// The link dropped; the client is reconnecting (this attempt, the last
	/// error).
	Reconnecting {
		/// Attempts so far.
		attempt: u32,
		/// Why the last one failed.
		error:   String,
	},
	/// It could not connect, or gave up reconnecting.
	Failed(String),
}

impl HostState {
	/// One calm word or phrase for the state (tooltips, the popover).
	pub fn describe(&self) -> String {
		match self {
			Self::Connecting => String::from("Connecting…"),
			Self::Resuming => String::from("Resuming…"),
			Self::Verify(_) => String::from("Waiting for you to verify its key"),
			Self::Connected => String::from("Connected"),
			Self::Stalled => String::from("No answer for a few seconds; typing is kept"),
			Self::Reconnecting { attempt, .. } => format!("Reconnecting (attempt {attempt})…"),
			Self::Failed(error) => format!("Disconnected: {error}"),
		}
	}

	/// Whether the user can have it connect again
	/// ([`Session::retry_host`]): it failed, or its link is stalled or
	/// reconnecting.
	pub const fn retryable(&self) -> bool {
		matches!(self, Self::Stalled | Self::Reconnecting { .. } | Self::Failed(_))
	}
}

/// Where a host whose daemon kept nothing opens its first session: a
/// kicked-off project, its session named after it at its folder there
/// ([`Session::open_fresh_at`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Start {
	/// The session's name.
	pub name: String,
	/// The first tab's directory (the daemon expands `~`).
	pub cwd:  PathBuf,
	/// The first tab, when one was sent: its splits and what each pane
	/// runs, in place of one pane at `cwd`.
	pub tab:  Option<StartTab>,
}

/// A tab a host's first session opens with ([`Start::tab`]): a tab sent to
/// a cloud machine, rebuilt there.
#[derive(Clone, Debug, PartialEq)]
pub struct StartTab {
	/// Its splits with what each leaf runs, and its name
	/// ([`Session::build_tab`]).
	pub spec:  super::TabSpec,
	/// What each pane's shell is typed once it starts, in reading order
	/// (`omp --resume '<file>'`); `None`: nothing.
	pub typed: Vec<Option<String>>,
	/// The pane (reading order) that takes focus.
	pub focus: usize,
	/// Its color.
	pub color: Option<super::TabColor>,
}

/// A machine the window's sessions run on.
#[derive(Debug)]
pub struct Host {
	/// Its slot.
	pub id:               HostId,
	/// What the views call it: the display name the user gave it, else the
	/// host name.
	pub name:             String,
	/// Where it is.
	pub kind:             HostKind,
	/// Its connection.
	pub state:            HostState,
	/// When its link tries again while [`HostState::Reconnecting`]: the
	/// client waits out its backoff after reporting an attempt
	/// ([`retry_wait`]); `None` otherwise. Once past, an attempt is under
	/// way.
	pub retry_at:         Option<Instant>,
	/// Who acts there: the identity chain the daemon reported.
	pub identity:         Option<Identity>,
	/// The next id of its block (daemon numbering).
	pub(super) next:      u64,
	/// The structure last published to its daemon (JSON).
	pub(super) published: String,
	/// What this window knows of the structure its daemon keeps: the edits
	/// it publishes go in over that one ([`super::layout_sync`]).
	pub(super) sync:      super::layout_sync::LayoutSync,
	/// The space shown last on it (for switching back to the host).
	pub(super) space:     Option<u64>,
	/// Show its sessions once attached (added from the palette, or the
	/// host the window showed before a relaunch).
	pub(super) show:      Option<Show>,
	/// Where its first session opens when its daemon kept nothing (a
	/// kicked-off project); taken once it attaches.
	pub(super) start:     Option<Start>,
	/// A round trip standing in for its link's (automation: an in-process
	/// daemon's link has none; goldens set one to show predictive echo).
	pub(super) rtt:       Option<Duration>,
	/// From when its programs' output is held back, as if the link stalled
	/// (automation: goldens show typing whose echo is still on its way).
	pub(super) held:      Option<Instant>,
	/// Its daemon; `None` while connecting, after a failure or (local)
	/// without a daemon.
	pub(super) client:    Option<Client>,
	/// Its repositories' link, kept across its connections: a new one
	/// reattaches it ([`Session::link_git`]).
	pub(super) git:       Option<GitLink>,
	/// Its plugins, as its daemon (or, for this machine without one, the
	/// window's own host runtime) reported them.
	pub catalog:          Catalog,
	/// Its plugins' lens claims, shared with every screen mirroring one of
	/// its panes and updated in place when its catalog changes.
	pub(super) rules:     Rules,
	/// The lenses its mirrored screens run: its claims, then the built-in
	/// lenses the window leaves on.
	pub(super) lenses:    Arc<Lenses>,
	/// Bumped whenever its catalog changes.
	pub plugin_version:   u64,
	/// The widgets its plugins' host halves offer the widget bar, with
	/// what each shows now, as its daemon (or, for this machine without one,
	/// the window's own host runtime) last told.
	pub widgets:          Vec<HostWidget>,
	/// How to reach it (remote hosts).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) spec:      Option<HostSpec>,
	/// Whether [`Self::name`] is a display name the user gave it (kept over
	/// the name its identity suggests).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) named:     bool,
	/// The window key its daemon took this window as, as its last welcome
	/// said (remote hosts): it may hand the window sessions it kept under
	/// another key ([`Session::connect_host`], [`Session::close_remote`]).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) key:       Option<String>,
	/// The window of its own the user chose for this window to show there
	/// ([`Session::show_host_window`]): asked for over [`Self::key`] and
	/// this window's own key, and never closed with this window (another
	/// window, there or elsewhere, owns it).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) picked:    Option<String>,
	/// A reconnecting cloud host's lifecycle worker and displayed link.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	cloud_resume:         CloudResume,
	/// Its last connection attempt failed in a way setting the machine up
	/// over SSH may fix (no answer, refused, nothing to log in with): the
	/// Add remote host dialog offers that.
	pub settable:         bool,
	/// Its last connection attempt was refused because the host presented
	/// this key (`SHA256:…`) instead of the pinned one: the user may trust it.
	pub changed_key:      Option<String>,
	/// What its Tern service is, standing in for what its link heard
	/// (automation: goldens show a host's version without a network).
	pub(super) staged:    Option<Service>,
	/// Its own host preferences, once the Settings screen asked for them
	/// (remote hosts; [`Session::ask_host_prefs`]).
	pub prefs:            Option<super::host_prefs::HostPrefs>,
	/// The hosts its machine saved and shares, as its daemon last said
	/// them (remote hosts; [`Session::shared_hosts`]).
	pub(super) shared:    Vec<SharedHost>,
	/// The user asked for its current connection attempt (added it,
	/// Retry, trusted its key): a failure says why even when its notices
	/// are off ([`Session::host_notices`]). Taken as the attempt ends.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) asked:     bool,
}

/// What to show once a host attaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Show {
	/// The session and tab its saved structure showed.
	Saved,
	/// This session (daemon id), then its tab (daemon id).
	#[cfg_attr(
		target_arch = "wasm32",
		expect(dead_code, reason = "only a relaunch reconnecting remote hosts shows one")
	)]
	At(u64, Option<u64>),
}

impl Host {
	/// This machine, before its daemon attaches; ids start at `next`, and
	/// its screens run the built-in lenses `builtin` leaves on.
	pub(super) fn local(next: u64, builtin: Registry) -> Self {
		let rules = Rules::default();
		Self {
			lenses: Lenses::mirror(rules.clone(), builtin),
			rules,
			catalog: Catalog::default(),
			plugin_version: 0,
			widgets: Vec::new(),
			id: LOCAL,
			name: crate::daemon::identity::hostname(),
			kind: HostKind::Local,
			state: HostState::Connected,
			retry_at: None,
			identity: Some(Identity::local()),
			next,
			published: String::new(),
			sync: super::layout_sync::LayoutSync::default(),
			space: None,
			show: None,
			start: None,
			rtt: None,
			held: None,
			client: None,
			git: None,
			#[cfg(not(target_arch = "wasm32"))]
			spec: None,
			#[cfg(not(target_arch = "wasm32"))]
			named: false,
			#[cfg(not(target_arch = "wasm32"))]
			key: None,
			#[cfg(not(target_arch = "wasm32"))]
			picked: None,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			cloud_resume: CloudResume::default(),
			settable: false,
			changed_key: None,
			staged: None,
			prefs: None,
			shared: Vec::new(),
			#[cfg(not(target_arch = "wasm32"))]
			asked: false,
		}
	}

	/// Whether it is this machine.
	pub const fn is_local(&self) -> bool {
		self.id == LOCAL
	}

	/// What its Tern service said it is when its link last logged in
	/// ([`Client::service`]); `None` for this machine and while not
	/// attached.
	pub fn service(&self) -> Option<Service> {
		if self.is_local() {
			return None;
		}
		self
			.staged
			.clone()
			.or_else(|| self.client.as_ref().and_then(Client::service))
	}

	/// How to update it, while attached and running a Tern older than this
	/// one, or any this development build could update
	/// ([`Service::upgrade`]).
	pub fn upgrade(&self) -> Option<Upgrade> {
		self.service()?.upgrade(crate::release())
	}

	/// The hosts its machine saved and shares, as its daemon last said them
	/// (none for this machine).
	pub fn shared(&self) -> &[SharedHost] {
		&self.shared
	}

	/// Its address (`user@host:port`), empty for this machine.
	pub fn address(&self) -> &str {
		match &self.kind {
			HostKind::Local => "",
			HostKind::Remote(address) => address,
		}
	}
}

/// The remote session a window showed, as the local daemon keeps it for
/// the next launch.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Shown {
	/// The host's address.
	pub host:  String,
	/// The session (daemon id).
	pub space: u64,
	/// The tab (daemon id).
	pub tab:   Option<u64>,
}

/// A host another host's machine saved and shares, for this window to
/// connect to as well ([`Session::shared_hosts`]).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offered {
	/// The remote host whose machine shares it.
	pub from:    HostId,
	/// Its address (`user@host:port`).
	pub address: String,
	/// What that machine calls it, else its host name.
	pub name:    String,
}

/// Remote hosts to reconnect to at the next wake (a relaunch).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, Default)]
pub(super) struct Restore {
	/// The remote session the window showed last, to show again.
	pub shown: Option<Shown>,
}

/// How long a remote client waits before reconnect attempt `attempt`
/// ([`stencil_net::live::backoff`]: the client draws its own jitter, so
/// this is its wait give or take a fifth).
#[cfg(not(target_arch = "wasm32"))]
fn retry_wait(attempt: u32) -> Duration {
	stencil_net::live::backoff(attempt)
}

/// A browser tab's link never reconnects on its own.
#[cfg(target_arch = "wasm32")]
const fn retry_wait(_attempt: u32) -> Duration {
	Duration::ZERO
}

/// When a link reporting `link` at `now` tries again: after its wait while
/// it reconnects, else never.
fn retry_at(link: &LinkState, now: Instant) -> Option<Instant> {
	match link {
		LinkState::Reconnecting { attempt, .. } => Some(now + retry_wait(*attempt)),
		_ => None,
	}
}

/// The displayed state of a link, without a lifecycle worker's overlay.
fn link_state(link: LinkState) -> HostState {
	match link {
		LinkState::Connected => HostState::Connected,
		LinkState::Stalled => HostState::Stalled,
		LinkState::Reconnecting { attempt, error } => HostState::Reconnecting { attempt, error },
		LinkState::Failed(error) => HostState::Failed(error),
	}
}

/// Whether to check a reconnecting host's saved cloud machine. An unknown
/// record is resolved on the worker; a known non-cloud host never resumes.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn cloud_resume_due(
	cloud_record: Option<bool>,
	in_flight: bool,
	last_attempt: Option<Instant>,
	link: &LinkState,
	now: Instant,
) -> bool {
	cloud_record != Some(false)
		&& !in_flight
		&& matches!(link, LinkState::Reconnecting { .. })
		&& last_attempt.is_none_or(|last| now.duration_since(last) >= CLOUD_RESUME_EVERY)
}

/// Lifecycle worker ownership is separate from its display: a connected link
/// clears the overlay immediately, but cannot start another concurrent worker.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
#[derive(Debug, Default)]
struct CloudResume {
	in_flight:    Option<Instant>,
	last_attempt: Option<Instant>,
	reconnecting: bool,
	resuming:     bool,
	pending:      Option<HostState>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
impl CloudResume {
	fn link_changed(&mut self, link: LinkState) -> HostState {
		self.reconnecting = matches!(link, LinkState::Reconnecting { .. });
		let state = link_state(link);
		if !self.reconnecting {
			self.resuming = false;
			self.pending = None;
		}
		if self.resuming && self.in_flight.is_some() {
			self.pending = Some(state);
			HostState::Resuming
		} else {
			state
		}
	}

	fn resuming(&mut self, started: Instant, state: &mut HostState) {
		if self.in_flight != Some(started) || !self.reconnecting {
			return;
		}
		self.resuming = true;
		if *state != HostState::Resuming {
			self.pending = Some(std::mem::replace(state, HostState::Resuming));
		}
	}

	fn finish(&mut self, started: Instant, state: &mut HostState) -> bool {
		if self.in_flight != Some(started) {
			return false;
		}
		self.in_flight = None;
		self.resuming = false;
		if let Some(pending) = self.pending.take() {
			*state = pending;
		}
		true
	}
}

/// A connection attempt's outcome, from its worker thread.
#[cfg(not(target_arch = "wasm32"))]
pub(super) enum Attempt {
	/// A finished handshake.
	Finished { host: HostId, result: Result<(Client, Welcome), ConnectError> },
	/// A finished handshake with a "Connect from mobile" code, to the host
	/// it calls `name`.
	Paired { host: HostId, result: Result<(Client, Welcome), ConnectError>, name: String },
	/// The provider is waking the paused machine.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	Resuming { host: HostId, started: Option<Instant> },
	/// A lifecycle check finished; the client still owns reconnecting.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	ResumeFinished {
		host:    HostId,
		started: Instant,
		result:  Result<Option<ResumeAction>, String>,
	},
	/// The provider no longer has this machine.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	Gone { host: HostId, started: Option<Instant> },
}

/// The channel connection workers report on.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Attempts {
	/// Cloned into each worker.
	tx: Sender<Attempt>,
	/// Drained by [`Session::poll`].
	rx: Receiver<Attempt>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for Attempts {
	fn default() -> Self {
		let (tx, rx) = flume::unbounded();
		Self { tx, rx }
	}
}

impl Session {
	/// Every host, this machine first.
	pub fn hosts(&self) -> &[Host] {
		&self.hosts
	}

	/// Host `id`.
	pub fn host(&self, id: HostId) -> Option<&Host> {
		self.hosts.iter().find(|h| h.id == id)
	}

	/// Where host `id` moves one place up (`up`) or down among the remote
	/// hosts: the neighbour's index in [`Self::hosts`], `None` at the ends
	/// and for this machine.
	fn host_neighbor(&self, id: HostId, up: bool) -> Option<usize> {
		if id == LOCAL {
			return None;
		}
		let at = self.hosts.iter().position(|h| h.id == id)?;
		let to = if up { at.checked_sub(1)? } else { at + 1 };
		self.hosts.get(to).filter(|h| !h.is_local()).map(|_| to)
	}

	/// Whether remote host `id` can move one place up (`up`) or down.
	pub fn can_move_host(&self, id: HostId, up: bool) -> bool {
		self.host_neighbor(id, up).is_some()
	}

	/// Host `id`, mutably.
	pub(super) fn host_mut(&mut self, id: HostId) -> Option<&mut Host> {
		self.hosts.iter_mut().find(|h| h.id == id)
	}

	/// Whether remote host `address` says in a notice that it cannot be
	/// reached or that its connection dropped: the `host_notices` setting
	/// on, and the host not quieted ([`Self::host_quiet`]).
	pub fn host_notices(&self, address: &str) -> bool {
		self.settings.host_notices && !self.host_quiet(address)
	}

	/// Whether remote host `address`'s notices are quieted (the
	/// `quiet_hosts` setting).
	pub fn host_quiet(&self, address: &str) -> bool {
		self.settings.quiet_hosts.iter().any(|q| q == address)
	}

	/// Quiets remote host `address`'s notices (`quiet`) or lets them show
	/// again, and saves the settings.
	pub fn set_host_quiet(&mut self, address: &str, quiet: bool) {
		if set_listed(&mut self.settings.quiet_hosts, address, quiet) {
			self.save_settings();
		}
	}

	/// Whether saved host `address` stays private to this machine: the
	/// devices that connect here are not offered it (the `private_hosts`
	/// setting).
	pub fn host_private(&self, address: &str) -> bool {
		self.settings.private_hosts.iter().any(|p| p == address)
	}

	/// Keeps saved host `address` private to this machine (`private`) or
	/// shares it again with the devices that connect here, and saves the
	/// settings.
	pub fn set_host_private(&mut self, address: &str, private: bool) {
		if set_listed(&mut self.settings.private_hosts, address, private) {
			self.save_settings();
		}
	}

	/// Has host `id`'s machine share `hosts` as if its daemon said them
	/// (automation: an in-process daemon shares nothing of its own).
	pub fn set_host_shared(&mut self, id: HostId, hosts: Vec<SharedHost>) {
		self.hear_shared_hosts(id, hosts);
	}

	/// Host `id`'s daemon said the hosts its machine saved and shares.
	pub(super) fn hear_shared_hosts(&mut self, id: HostId, hosts: Vec<SharedHost>) {
		if let Some(host) = self.host_mut(id).filter(|h| !h.is_local())
			&& host.shared != hosts
		{
			host.shared = hosts;
			self.touch();
		}
	}

	/// Opens remote host `id`'s first session at `start` (a kicked-off
	/// project) when its daemon kept nothing, instead of the default
	/// session at home; set before the host attaches.
	pub fn open_fresh_at(&mut self, id: HostId, start: Start) {
		if let Some(host) = self.host_mut(id).filter(|h| !h.is_local()) {
			host.start = Some(start);
		}
	}

	/// Whether the session is headless (no saved state, nothing looked up
	/// on the network).
	pub const fn is_ephemeral(&self) -> bool {
		self.ephemeral
	}

	/// Whether sessions run on a host other than this machine.
	pub fn spans_hosts(&self) -> bool {
		self.spaces.iter().any(|s| host_of(s.id) != LOCAL)
	}

	/// Whether the views name `host` (the tab list's heads, the palette, the
	/// host popover): a remote host always, this machine only while
	/// sessions run on another host too ([`Self::spans_hosts`]).
	pub fn named(&self, host: &Host) -> bool {
		!host.is_local() || self.spans_hosts()
	}

	/// The host the current space runs on.
	pub fn current_host(&self) -> HostId {
		host_of(self.space)
	}

	/// The remote host a relaunch reconnects to: one on its way
	/// ([`Self::arriving`]), else one the window showed before the relaunch
	/// whose connection failed before it attached (the phone's welcome keeps
	/// naming it, with Retry, rather than falling back to how to connect a
	/// computer).
	pub fn returning(&self) -> Option<&Host> {
		self.arriving().or_else(|| {
			self.hosts.iter().find(|h| {
				!h.is_local()
					&& h.client.is_none()
					&& h.show.is_some()
					&& matches!(h.state, HostState::Failed(_))
			})
		})
	}

	/// The remote host whose sessions the window waits for: one connecting
	/// (or resuming) without having attached since launch, preferably the
	/// one whose sessions show once it attaches (the one the window showed
	/// before a relaunch, or one just added). `None` while none is on its
	/// way.
	pub fn arriving(&self) -> Option<&Host> {
		let on_its_way = |h: &&Host| {
			!h.is_local()
				&& h.client.is_none()
				&& matches!(h.state, HostState::Connecting | HostState::Resuming)
		};
		self
			.hosts
			.iter()
			.filter(on_its_way)
			.find(|h| h.show.is_some())
			.or_else(|| self.hosts.iter().find(on_its_way))
	}

	/// The host pane `id` runs on, when it is remote (the views mark it).
	pub fn remote_host_of(&self, id: u64) -> Option<&Host> {
		self.host(host_of(id)).filter(|h| !h.is_local())
	}

	/// Pane `id`'s smoothed round-trip time, for a remote pane with a live
	/// link (predictive echo), or the one [`Self::set_host_rtt`] stood in.
	pub fn pane_rtt(&self, id: u64) -> Option<Duration> {
		self.host_rtt(host_of(id))
	}

	/// Host `id`'s measured round-trip time, or its automation override.
	pub fn host_rtt(&self, id: HostId) -> Option<Duration> {
		let host = self.host(id).filter(|h| !h.is_local())?;
		if let Some(rtt) = host.rtt {
			return Some(rtt);
		}
		host.client.as_ref()?.rtt()
	}

	/// Stands `rtt` in for remote host `id`'s link round trip (`None`: the
	/// link's own again). Automation: an in-process daemon has no link, so
	/// goldens set one to show predictive echo.
	pub fn set_host_rtt(&mut self, id: HostId, rtt: Option<Duration>) {
		if let Some(host) = self.host_mut(id).filter(|h| !h.is_local()) {
			host.rtt = rtt;
			self.touch();
		}
	}

	/// Holds back remote host `id`'s output once `after` has passed (what
	/// is already on its way lands first), as if its link stalled: what its
	/// programs print waits in the client until released (`None`).
	/// Automation: goldens show typing whose echo is still on its way.
	pub fn hold_host(&mut self, id: HostId, after: Option<Duration>) {
		if let Some(host) = self.host_mut(id).filter(|h| !h.is_local()) {
			host.held = after.map(|after| Instant::now() + after);
			self.touch();
		}
	}

	/// Whether every hold [`Self::hold_host`] asked for is in force.
	pub fn holds_in_force(&self) -> bool {
		let now = Instant::now();
		self.hosts.iter().all(|h| h.held.is_none_or(|at| now >= at))
	}

	/// The hosts whose output is held back now ([`Self::hold_host`]).
	pub(super) fn held_hosts(&self) -> Vec<HostId> {
		let now = Instant::now();
		self
			.hosts
			.iter()
			.filter(|h| h.held.is_some_and(|at| now >= at))
			.map(|h| h.id)
			.collect()
	}

	/// Where pane `id`'s files are: this machine, or its host's daemon
	/// (Go to directory and Insert path browse there).
	pub fn source_of(&self, id: u64) -> crate::browse::Source {
		self.source_on(host_of(id))
	}

	/// Where host `host`'s files are: this machine, or its daemon (pickers
	/// that know a host but not a pane browse there).
	pub fn source_on(&self, host: HostId) -> crate::browse::Source {
		self
			.files_client(host)
			.map_or(crate::browse::Source::Local, crate::browse::Source::Remote)
	}

	/// Host `host`'s daemon client when it is remote and attached (the Files
	/// pane browses its trees through it, pickers through [`Self::source_on`]).
	pub fn files_client(&self, host: HostId) -> Option<Client> {
		(!on_this_machine(host))
			.then(|| self.host(host).and_then(|h| h.client.clone()))
			.flatten()
	}

	/// Host `host`'s daemon client while attached, this machine's too: a
	/// screen block's display is shared by the daemon of its pane's host.
	pub fn screen_client(&self, host: HostId) -> Option<&Client> {
		self.host(host).and_then(|h| h.client.as_ref())
	}

	/// Makes this machine's next fresh ids start at `next`, as a daemon
	/// past many id blocks hands them out.
	#[cfg(test)]
	pub(crate) fn continue_ids_at(&mut self, next: u64) {
		if let Some(h) = self.host_mut(LOCAL) {
			h.next = next;
		}
	}

	/// A fresh id on host `host` (from its daemon's block).
	pub(super) fn id_on(&mut self, host: HostId) -> u64 {
		let Some(h) = self.host_mut(host) else {
			return 0;
		};
		let id = h.next;
		h.next += 1;
		tagged(host, id)
	}

	/// The spaces of host `host`, in switcher order.
	pub fn host_spaces(&self, host: HostId) -> Vec<&Space> {
		self
			.spaces
			.iter()
			.filter(|s| host_of(s.id) == host)
			.collect()
	}

	/// Switches to host `id`: the session shown there last, else its first,
	/// else a new one.
	pub fn switch_host(&mut self, id: HostId) {
		if self.host(id).is_none() || id == self.current_host() {
			return;
		}
		let last = self
			.host(id)
			.and_then(|h| h.space)
			.filter(|&s| self.space_of(s).is_some());
		match last.or_else(|| self.host_spaces(id).first().map(|s| s.id)) {
			Some(space) => self.switch_space(space),
			None => {
				self.new_space_on(id, None);
			},
		}
	}

	/// Creates a session on host `host` named `name` (`None`: a random
	/// name), switches to it and opens its first tab (in the host's home
	/// directory when it is remote); returns its id.
	pub fn new_space_on(&mut self, host: HostId, name: Option<String>) -> u64 {
		let name = name
			.map(|n| n.trim().to_owned())
			.filter(|n| !n.is_empty())
			.unwrap_or_else(|| self.random_name());
		let id = self.id_on(host);
		self.spaces.push(Space {
			id,
			name,
			key: super::webdata::space_key(),
			locked: false,
			folded: false,
			note: None,
			park: Park::default(),
		});
		self.switch_space(id);
		let cwd = if host == LOCAL {
			self.start_dir()
		} else {
			remote_home()
		};
		self.open_tab(id, cwd);
		id
	}

	/// Notes the space shown on its host, for [`Self::switch_host`].
	pub(super) fn note_host_space(&mut self) {
		let space = self.space;
		if let Some(host) = self.host_mut(host_of(space)) {
			host.space = Some(space);
		}
	}

	/// Drops host `id`'s sessions, tabs and panes from the window (their
	/// programs keep running on it); the current session moves to this
	/// machine when it was there.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn drop_host_state(&mut self, id: HostId) {
		if let Some(host) = self.host_mut(id) {
			host.git = None;
		}
		let gone = String::from("the host is not connected");
		self.repos.set_gateway(id, Err(gone.clone()));
		self.repos.set_link(id, Err(gone));
		let current = self.current_host() == id;
		let shown = self.tab().map(|t| t.id);
		self.spaces.retain(|s| host_of(s.id) != id);
		self.tabs.retain(|t| host_of(t.id) != id);
		self.panes.retain(|p| host_of(p.id) != id);
		self.recent.retain(|&s, _| host_of(s) != id);
		if self.spaces.is_empty() {
			let space = self.id_on(LOCAL);
			self.spaces.push(Space {
				id:     space,
				name:   String::from(DEFAULT_SPACE),
				key:    super::webdata::space_key(),
				locked: false,
				folded: false,
				note:   None,
				park:   Park::default(),
			});
			self.space = space;
			self.open_tab(space, self.local_home());
		}
		if current {
			let local = self
				.host(LOCAL)
				.and_then(|h| h.space)
				.filter(|&s| self.space_of(s).is_some());
			let space = local.unwrap_or(self.spaces[0].id);
			self.space = space;
			self.switch_space(space);
		} else if let Some(index) = shown.and_then(|t| self.tabs.iter().position(|x| x.id == t)) {
			self.active = index;
		}
		self.touch();
	}
}

/// Puts `item` in `list` (`on`) or takes it out; whether `list` changed.
fn set_listed(list: &mut Vec<String>, item: &str, on: bool) -> bool {
	let at = list.iter().position(|i| i == item);
	match (at, on) {
		(None, true) => list.push(item.to_owned()),
		(Some(at), false) => {
			list.remove(at);
		},
		_ => return false,
	}
	true
}

/// Holds what is typed into `host`'s panes while its link is lost (stalled,
/// reconnecting or failed: the views count it and offer to drop it), and
/// sends it once the link is back.
fn hold_input(host: &Host) {
	if let Some(client) = &host.client {
		client.hold_input(host.state.retryable());
	}
}

/// Where a new remote session starts: the acting user's home (the daemon
/// expands `~`).
pub(super) fn remote_home() -> PathBuf {
	PathBuf::from("~")
}

impl Session {
	/// Applies host `id`'s link news; true when the link came back on a new
	/// connection (what the daemon announced meanwhile was lost), not when
	/// a stalled one answers again.
	pub(super) fn link_changed(&mut self, id: HostId, link: LinkState) -> bool {
		let Some(host) = self.host(id) else {
			return false;
		};
		let back = link == LinkState::Connected && host.state != HostState::Stalled;
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		self.resume_reconnecting_host(id, &link);
		let host = self.host_mut(id).expect("the host remains registered");
		host.retry_at = retry_at(&link, Instant::now());
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		{
			host.state = host.cloud_resume.link_changed(link);
		}
		#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
		{
			host.state = link_state(link);
		}
		hold_input(host);
		// The daemon reached again may be another build: git follows it.
		if back {
			self.link_git(id);
		}
		self.touch();
		back
	}

	/// Runs host `id`'s repositories through its connection when its daemon
	/// runs git sessions, and their AI help through its omp, else says why
	/// not ([`Repos::set_link`]); none for a host whose repositories run in
	/// this process ([`runs_git_here`]). A link kept from an earlier
	/// connection to the same daemon moves to the current one: the
	/// repositories stay open, with their selection and composer.
	///
	/// [`Repos::set_link`]: stencil_git::repos::Repos::set_link
	pub(super) fn link_git(&mut self, id: HostId) {
		if runs_git_here(id) {
			return;
		}
		let Some(host) = self.hosts.iter_mut().find(|h| h.id == id) else {
			return;
		};
		if let (Some(client), Some(git)) = (&host.client, &host.git)
			&& self.repos.linked(id)
			&& git.reattach(client)
		{
			return;
		}
		let name = host.name.as_str();
		let link = match &host.client {
			Some(c) if c.runs_git() => Ok(c.git_link(name)),
			Some(_) => {
				let old = crate::view::hosts::too_old(name, "open git blocks on it");
				Err(format!("{}. {}", old.title, old.detail))
			},
			None => Err(format!("{name} is not connected")),
		};
		match link {
			Ok(link) => {
				host.git = Some(link.clone());
				self.repos.set_gateway(id, link.gateway());
				self.repos.set_link(id, Ok(Box::new(link)));
			},
			Err(why) => {
				host.git = None;
				self.repos.set_gateway(id, Err(why.clone()));
				self.repos.set_link(id, Err(why));
			},
		}
	}
}

// Remote hosts are reached over QUIC, which a browser tab cannot speak: the
// one host it has is the page's.
#[cfg(not(target_arch = "wasm32"))]
impl Session {
	/// Connects to the host at `address` (`user@host:port`, port and user
	/// optional) and shows its sessions once attached; a host already
	/// added is switched to instead (retried when it failed). Returns its
	/// id.
	///
	/// # Errors
	/// When the address does not parse, or every host slot is taken.
	pub fn add_host(&mut self, address: &str) -> Result<HostId, String> {
		self.add_named(address, None)
	}

	/// Connects to host `offered`, which another host's machine shares
	/// ([`Self::shared_hosts`]), as [`Self::add_host`] does; it keeps the
	/// name that machine gave it, saved with it once it attaches.
	///
	/// # Errors
	/// When the address does not parse, or every host slot is taken.
	pub fn add_shared_host(&mut self, offered: &Offered) -> Result<HostId, String> {
		self.add_named(&offered.address, Some(offered.name.clone()))
	}

	/// [`Self::add_host`], called `name` unless the hosts file names it.
	fn add_named(&mut self, address: &str, name: Option<String>) -> Result<HostId, String> {
		let spec = parse(address)?;
		let address = spec.to_string();
		if let Some(host) = self.hosts.iter().find(|h| h.address() == address) {
			let id = host.id;
			self.retry_host(id);
			self.switch_host(id);
			return Ok(id);
		}
		let name = remote::saved_name(&spec).or(name);
		let id = self.register_host(spec, name, Some(Show::Saved))?;
		self.connect_asked(id);
		Ok(id)
	}

	/// The hosts the machines of the remote hosts in the window saved and
	/// share, but those saved here or in the window already: each once, by
	/// the first host offering it, in their order.
	pub fn shared_hosts(&self) -> Vec<Offered> {
		let saved: Vec<String> = if self.ephemeral {
			Vec::new()
		} else {
			remote::hosts().iter().map(|h| h.spec.to_string()).collect()
		};
		let mut offered: Vec<Offered> = Vec::new();
		for host in self.hosts.iter().filter(|h| !h.is_local()) {
			for shared in &host.shared {
				let Ok(spec) = shared.address.parse::<HostSpec>() else {
					continue;
				};
				let address = spec.to_string();
				let known = saved.contains(&address)
					|| self.hosts.iter().any(|h| h.address() == address)
					|| offered.iter().any(|o| o.address == address);
				if !known {
					offered.push(Offered {
						from: host.id,
						name: shared.name.clone().unwrap_or_else(|| spec.name()),
						address,
					});
				}
			}
		}
		offered
	}

	/// [`Self::connect_host`] on the user's word: its failure says why
	/// whatever the host's notices ([`Host::asked`]).
	fn connect_asked(&mut self, id: HostId) {
		if let Some(host) = self.host_mut(id) {
			host.asked = true;
		}
		self.connect_host(id);
	}

	/// Pairs with the host a "Connect from mobile" code names (the phone's
	/// camera opened its `tern://pair` link): pins the host key the link
	/// names, for its endpoint id and each address it gives (so no
	/// fingerprint question follows, and every later connection tries them
	/// all), makes sure this device has a key, and connects with the code's
	/// secret by whichever of those ways answers first. Once the host
	/// accepts, it is saved under the link's name and its sessions show; a
	/// refusal of the code says so, any other failure what it was. A host
	/// already connected is just shown. An ephemeral session (automation)
	/// only adds the host, waiting in [`HostState::Connecting`]: no pins,
	/// keys or network. Returns its id.
	///
	/// # Errors
	/// When every host slot is taken.
	pub fn pair_host(&mut self, link: &remote::pair::Link) -> Result<HostId, String> {
		let spec = link.spec();
		let address = spec.to_string();
		let found = self
			.hosts
			.iter()
			.find(|h| h.address() == address)
			.map(|h| h.id);
		if let Some(id) = found
			&& self
				.host(id)
				.is_some_and(|h| h.state == HostState::Connected)
		{
			self.switch_host(id);
			self.touch();
			return Ok(id);
		}
		if self.ephemeral {
			return match found {
				Some(id) => Ok(id),
				None => self.register_host(spec, Some(link.name.clone()), Some(Show::Saved)),
			};
		}
		// Every way pinned to the key is one connecting tries.
		let mut pins = vec![spec.authority()];
		pins.extend(link.addr_specs().map(|s| s.authority()));
		if let Some(path) = remote::known_hosts_path() {
			let known = stencil_net::pins::KnownHosts::at(path);
			for authority in &pins {
				if let Err(error) = known.trust(authority, &link.fingerprint) {
					tracing::warn!(error = %error, "cannot pin the paired host's key");
				}
			}
		}
		let id = match found {
			Some(id) => id,
			None => self.register_host(spec, Some(link.name.clone()), Some(Show::Saved))?,
		};
		self.connect_paired(id, link.clone());
		Ok(id)
	}

	/// Starts pairing with remote host `id` on a worker thread
	/// ([`Self::pair_host`]).
	fn connect_paired(&mut self, id: HostId, link: remote::pair::Link) {
		tracing::debug!(host = id, "remote pairing requested");
		let Some(host) = self.host_mut(id) else {
			return;
		};
		let Some(spec) = host.spec.clone() else {
			return;
		};
		host.state = HostState::Connecting;
		host.settable = false;
		host.changed_key = None;
		host.asked = true;
		let tx = self.attempts.tx.clone();
		let wake = self.wake.clone();
		let options = remote::Options {
			window: self.window_key.clone(),
			pair: Some(link.secret.clone()),
			..remote::Options::default()
		};
		let secrets = stencil_secrets::secrets();
		let spawned =
			stencil_thread::Builder::new("tern-pair", stencil_thread::Qos::User).spawn(move || {
				let _span = tracing::debug_span!("remote_pair", host = id).entered();
				// The key the host authorizes: the first one offered.
				if let Err(error) = crate::device::key(&secrets) {
					tracing::warn!(error = %error, "no device key to pair with");
				}
				let mut result = remote::connect_with(&spec, &options);
				// The host refuses a code it already took, though the key it
				// authorized then logs in: an attempt that reached it and ran
				// out of time spent the code, or this one was scanned again.
				if matches!(
					&result,
					Err(ConnectError::Denied(denial)) if denial.stage == remote::DenialStage::Hello
				) {
					tracing::debug!(host = id, "code refused; logging in without it");
					let options = remote::Options { pair: None, ..options };
					if let Ok(connected) = remote::connect_with(&spec, &options) {
						result = Ok(connected);
					}
				}
				let _ = tx.send(Attempt::Paired { host: id, result, name: link.name });
				wake.wake();
			});
		if let Err(error) = spawned {
			host_failed(self, id, error.to_string());
		}
		self.touch();
	}

	/// Host `id`, paired with a "Connect from mobile" code, was just
	/// accepted: it keeps the name `name` the code gave it, its sessions
	/// show, and a toast says so.
	fn paired(&mut self, id: HostId, name: &str) {
		self.rename_host(id, name);
		self.switch_host(id);
		self.toasts.push(Toast {
			level: stencil_kit::ToastLevel::Success,
			text:  format!("Paired with {name}"),
			sub:   String::new(),
			pane:  None,
		});
	}

	/// Adds a host at `address` without connecting, waiting in
	/// [`HostState::Connecting`] (automation: goldens stage the add-host
	/// flow's steps with [`Self::set_host_state`]).
	///
	/// # Errors
	/// When the address does not parse, or every host slot is taken.
	pub fn stage_host(&mut self, address: &str) -> Result<HostId, String> {
		self.register_host(parse(address)?, None, Some(Show::Saved))
	}

	/// Adds a host at `address` over an already connected `client` (a
	/// daemon reached some other way: goldens attach an in-process daemon
	/// as a stand-in remote host) and shows its sessions; returns its id.
	///
	/// # Errors
	/// When the address does not parse, or every host slot is taken.
	pub fn attach_client(
		&mut self,
		address: &str,
		client: Client,
		welcome: Welcome,
	) -> Result<HostId, String> {
		let id = self.register_host(parse(address)?, None, Some(Show::Saved))?;
		self.attach_host(id, client, welcome);
		self.name_by_identity(id);
		Ok(id)
	}

	/// Calls host `id`, when reached by endpoint id and not named by the
	/// user, what its verified hop says it is (`user@host`) rather than by
	/// the id.
	fn name_by_identity(&mut self, id: HostId) {
		if let Some(h) = self.host_mut(id)
			&& !h.named
			&& h.spec.as_ref().is_some_and(|s| s.endpoint_id().is_some())
			&& let Some(hop) = h.identity.as_ref().and_then(|i| i.hops.last())
			&& !hop.host.is_empty()
		{
			h.name = format!("{}@{}", hop.user, hop.host);
		}
	}

	/// Gives remote host `id` the display name `name` (blank: back to its
	/// host name) and remembers it in the hosts file. Cosmetic: the
	/// connection and the pinned key stay as they are.
	pub fn rename_host(&mut self, id: HostId, name: &str) {
		let ephemeral = self.ephemeral;
		let Some(host) = self.host_mut(id) else {
			return;
		};
		let Some(spec) = host.spec.clone() else {
			return;
		};
		let name = name.trim();
		host.named = !name.is_empty();
		host.name = if host.named {
			name.to_owned()
		} else {
			spec.name()
		};
		if !host.named {
			self.name_by_identity(id);
		}
		if !ephemeral && let Err(error) = remote::rename_host(&spec, Some(name)) {
			tracing::warn!(host = id, error = %error, "cannot save remote host name");
			self.toasts.push(Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  String::from("Could not save the host's name"),
				sub:   error.to_string(),
				pane:  None,
			});
		}
		self.touch();
	}

	/// Adds remote host `spec` in the first free slot, not connected yet,
	/// called `name` when the user named it; `show`: what to show once it
	/// attaches.
	fn register_host(
		&mut self,
		spec: HostSpec,
		name: Option<String>,
		show: Option<Show>,
	) -> Result<HostId, String> {
		let id = (1..=HostId::MAX)
			.find(|slot| self.host(*slot).is_none())
			.ok_or_else(|| String::from("too many hosts"))?;
		let rules = Rules::default();
		self.hosts.push(Host {
			id,
			lenses: Lenses::mirror(rules.clone(), self.lenses.clone()),
			rules,
			catalog: Catalog::default(),
			plugin_version: 0,
			widgets: Vec::new(),
			named: name.is_some(),
			name: name.unwrap_or_else(|| spec.name()),
			kind: HostKind::Remote(spec.to_string()),
			state: HostState::Connecting,
			retry_at: None,
			identity: None,
			next: 1,
			published: String::new(),
			sync: super::layout_sync::LayoutSync::default(),
			space: None,
			show,
			start: None,
			rtt: None,
			held: None,
			client: None,
			git: None,
			spec: Some(spec),
			key: None,
			picked: None,
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			cloud_resume: CloudResume::default(),
			settable: false,
			changed_key: None,
			staged: None,
			prefs: None,
			shared: Vec::new(),
			asked: false,
		});
		self.touch();
		Ok(id)
	}

	/// How many keys typed into remote pane `pane` wait for its host's link
	/// to come back ([`Client::hold_input`]).
	pub fn held_keys(&self, pane: u64) -> u32 {
		self
			.remote_host_of(pane)
			.and_then(|h| h.client.as_ref())
			.map_or(0, |c| c.held_keys(native(pane)))
	}

	/// Forgets the keys typed into remote pane `pane` while its host's link
	/// is lost: they never reach its program.
	pub fn drop_held(&mut self, pane: u64) {
		if let Some(client) = self.remote_host_of(pane).and_then(|h| h.client.as_ref()) {
			client.drop_held(native(pane));
			self.touch();
		}
	}

	/// Puts host `id` in `state` as if its link reported it (automation:
	/// goldens show link states an in-process daemon never goes through).
	pub fn set_host_state(&mut self, id: HostId, state: HostState) {
		if let Some(host) = self.host_mut(id).filter(|h| !h.is_local()) {
			host.state = state;
			host.retry_at = None;
			hold_input(host);
			self.touch();
		}
	}

	/// Has reconnecting host `id` try again `after` from now, as if its link
	/// reported an attempt with that backoff (automation: goldens show the
	/// countdown without a network).
	pub fn set_host_retry(&mut self, id: HostId, after: Duration) {
		if let Some(host) = self
			.host_mut(id)
			.filter(|h| matches!(h.state, HostState::Reconnecting { .. }))
		{
			host.retry_at = Some(Instant::now() + after);
			self.touch();
		}
	}

	/// Has host `id`'s pairing end as a computer refusing the code ends it
	/// (automation: goldens show the refusal without a network).
	pub fn refuse_pairing(&mut self, id: HostId) {
		let Some(name) = self.host(id).map(|h| h.name.clone()) else {
			return;
		};
		let denial = remote::Denial {
			user:      None,
			keys:      Vec::new(),
			tailscale: false,
			stage:     remote::DenialStage::Hello,
			reason:    String::from("permission denied"),
		};
		let result = Err(ConnectError::Denied(Box::new(denial)));
		let _ = self
			.attempts
			.tx
			.send(Attempt::Paired { host: id, result, name });
		self.poll_attempts();
	}

	/// Sets host `id`'s identity chain (automation: a stand-in daemon on
	/// this machine reports a local chain).
	pub fn set_host_identity(&mut self, id: HostId, identity: Identity) {
		if let Some(host) = self.host_mut(id) {
			host.identity = Some(identity);
			self.touch();
		}
	}

	/// Has host `id`'s Tern service be `service` as if its link heard it
	/// (automation: goldens show an outdated host without a network).
	pub fn set_host_service(&mut self, id: HostId, service: Service) {
		if let Some(host) = self.host_mut(id).filter(|h| !h.is_local()) {
			host.staged = Some(service);
			self.touch();
		}
	}

	/// Pins host `id`'s key after the user compared its fingerprint, and
	/// connects again.
	pub fn trust_host(&mut self, id: HostId) {
		let Some(host) = self.host(id) else {
			return;
		};
		let (HostState::Verify(fingerprint), Some(spec)) = (&host.state, &host.spec) else {
			return;
		};
		if let Err(error) = remote::trust(spec, fingerprint) {
			tracing::warn!(host = id, error = %error, "cannot pin remote host key");
			let name = host.name.clone();
			if let Some(host) = self.host_mut(id) {
				host.state = HostState::Failed(format!("could not pin its key: {error}"));
			}
			self.toasts.push(Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  format!("Could not trust {name}"),
				sub:   error.to_string(),
				pane:  None,
			});
			self.touch();
			return;
		}
		self.connect_asked(id);
	}

	/// Pins the new key host `id` presented when it was refused for a changed
	/// key ([`Host::changed_key`]), after the user compared it, and connects
	/// again.
	pub fn retrust_host(&mut self, id: HostId) {
		let Some(host) = self.host(id) else {
			return;
		};
		let (Some(fingerprint), Some(spec)) = (host.changed_key.clone(), host.spec.clone()) else {
			return;
		};
		if let Err(error) = remote::trust(&spec, &fingerprint) {
			tracing::warn!(host = id, error = %error, "cannot pin changed remote host key");
			let name = host.name.clone();
			self.toasts.push(Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  format!("Could not trust {name}'s new key"),
				sub:   error.to_string(),
				pane:  None,
			});
			self.touch();
			return;
		}
		self.connect_asked(id);
	}

	/// Connects to host `id` again: a failed one afresh, one whose link is
	/// stalled or reconnecting on a fresh connection at once
	/// ([`Client::reconnect`]).
	pub fn retry_host(&mut self, id: HostId) {
		let Some(host) = self.host(id) else {
			return;
		};
		if matches!(host.state, HostState::Failed(_)) {
			self.connect_asked(id);
		} else if host.state.retryable()
			&& let Some(client) = &host.client
		{
			tracing::debug!(host = id, "remote reconnect requested");
			client.reconnect();
			// The client ends its wait: the next attempt starts now.
			if let Some(host) = self.host_mut(id)
				&& host.retry_at.is_some()
			{
				host.retry_at = Some(Instant::now());
				self.touch();
			}
		}
	}

	/// Adds host `spec`, which `tern remote setup` just set up (its key is
	/// pinned, so no trust prompt follows), remembers it as `name` at once
	/// and connects; a host already added is retried instead. Returns its
	/// id.
	///
	/// # Errors
	/// When every host slot is taken.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	pub fn add_set_up_host(&mut self, spec: &HostSpec, name: &str) -> Result<HostId, String> {
		let id = self.add_host(&spec.to_string())?;
		if !self.ephemeral
			&& let Err(error) = remote::add_host(spec)
		{
			tracing::warn!(host = id, error = %error, "cannot remember remote host");
			self.toasts.push(Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  String::from("Could not remember the host"),
				sub:   error.to_string(),
				pane:  None,
			});
		}
		self.rename_host(id, name);
		Ok(id)
	}

	/// Marks failed host `id` as one setting up over SSH may fix
	/// (automation: goldens show the dialog's offer without a network).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	pub fn offer_setup(&mut self, id: HostId) {
		if let Some(host) = self
			.host_mut(id)
			.filter(|h| matches!(h.state, HostState::Failed(_)))
		{
			host.settable = true;
			self.touch();
		}
	}

	/// Opens a tab on this machine running shell command line `command`
	/// in the start folder (home unless set), switching to this machine's
	/// sessions first when another host's show.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	pub fn open_here(&mut self, command: String) {
		self.switch_host(LOCAL);
		let home = self.local_home();
		self.open_tab_running(self.space, home, Some(command));
	}

	/// How to reach remote host `id`.
	pub fn host_spec(&self, id: HostId) -> Option<HostSpec> {
		self.host(id)?.spec.clone()
	}

	/// Opens a tab on remote host `id` running shell command line `command`
	/// in its home directory, showing that host's sessions first.
	pub fn open_on(&mut self, id: HostId, command: String) {
		if id == LOCAL || self.host(id).is_none() {
			return;
		}
		self.switch_host(id);
		self.open_tab_running(self.space, remote_home(), Some(command));
	}

	/// Starts connecting to remote host `id` on a worker thread.
	fn connect_host(&mut self, id: HostId) {
		tracing::debug!(host = id, "remote daemon connection requested");
		let own = self.window_key.clone();
		let ephemeral = self.ephemeral;
		let Some(host) = self.host_mut(id) else {
			return;
		};
		let Some(spec) = host.spec.clone() else {
			return;
		};
		host.state = HostState::Connecting;
		host.settable = false;
		host.changed_key = None;
		if host.picked.is_none() && !ephemeral {
			host.picked = remote::picked_window(&spec, &own);
		}
		// The window of the host the user picked, else the sessions the
		// host gave this window last time, else its own.
		let window = host.picked.clone().or_else(|| host.key.clone());
		let tx = self.attempts.tx.clone();
		let wake = self.wake.clone();
		let options = remote::Options { window: window.unwrap_or(own), ..remote::Options::default() };
		// A host through the relay: the link to it comes up while the
		// connection gets ready (at launch, for every restored host).
		remote::warm_relay(&spec, &options);
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		let secrets = stencil_secrets::secrets();
		let spawned =
			stencil_thread::Builder::new("tern-connect", stencil_thread::Qos::User).spawn(move || {
				let _span = tracing::debug_span!("remote_handshake", host = id).entered();
				let mut result = remote::connect_with(&spec, &options);
				#[cfg(not(any(target_os = "ios", target_os = "android")))]
				if matches!(&result, Err(ConnectError::Unreachable(_))) {
					match resume_cloud(
						&spec.to_string(),
						secrets,
						|| {
							let _ = tx.send(Attempt::Resuming { host: id, started: None });
							wake.wake();
						},
						|| result = remote::connect_with(&spec, &options),
					) {
						Ok(Some(ResumeAction::Retry | ResumeAction::Resume)) => {},
						Ok(Some(ResumeAction::Gone)) => {
							let _ = tx.send(Attempt::Gone { host: id, started: None });
							wake.wake();
							return;
						},
						Ok(None) => {},
						Err(error) => result = Err(ConnectError::Protocol(error)),
					}
				}
				let _ = tx.send(Attempt::Finished { host: id, result });
				wake.wake();
			});
		if let Err(error) = spawned {
			host_failed(self, id, error.to_string());
		}
		self.touch();
	}

	/// The window key of remote host `id` this window shows: the one the
	/// user picked ([`Self::show_host_window`]), else the one its daemon
	/// took this window as, else this window's own key.
	pub fn host_window(&self, id: HostId) -> String {
		self
			.host(id)
			.and_then(|h| h.picked.clone().or_else(|| h.key.clone()))
			.unwrap_or_else(|| self.window_key.clone())
	}

	/// Follows what remote host `id`'s windows show ([`Client::attend`]):
	/// each summary names the window keys a window shows and those whose
	/// sessions its daemon keeps, and every pane with its key. Fails, with
	/// why for the user, when the host isn't connected or its daemon is too
	/// old to say.
	///
	/// # Errors
	/// When there is nothing to follow.
	pub fn follow_host_windows(
		&self,
		id: HostId,
	) -> Result<crate::daemon::client::AttentionFeed, &'static str> {
		let client = self
			.host(id)
			.filter(|h| !h.is_local() && h.state == HostState::Connected)
			.and_then(|h| h.client.as_ref())
			.ok_or("It isn't connected.")?;
		client
			.attend()
			.ok_or("It runs an older Tern: update Tern there to list its windows.")
	}

	/// Shows remote host `id`'s window of key `key` in this window in place
	/// of the one shown there now: the host's sessions leave the window
	/// (their programs keep running there) and the link attaches again as
	/// that window, mirroring it beside whichever window shows it there,
	/// and shows the session it showed. Remembered for this window
	/// (`remote::set_picked_window`), so it shows that window there after
	/// a relaunch too; this window's own key there is no pick. Closing this
	/// window never closes a picked window of the host.
	pub fn show_host_window(&mut self, id: HostId, key: String) {
		let own = self.window_key.clone();
		let ephemeral = self.ephemeral;
		let Some(host) = self.host_mut(id).filter(|h| !h.is_local()) else {
			return;
		};
		let shown = host
			.picked
			.clone()
			.or_else(|| host.key.clone())
			.unwrap_or_else(|| own.clone());
		if shown == key && host.client.is_some() {
			self.switch_host(id);
			self.touch();
			return;
		}
		tracing::info!(host = id, from = %shown, to = %key, "showing another window of the host");
		host.picked = (key != own).then_some(key);
		host.key = None;
		host.show = Some(Show::Saved);
		host.published.clear();
		let (spec, picked) = (host.spec.clone(), host.picked.clone());
		if let Some(client) = host.client.take() {
			client.detach();
		}
		self.drop_host_state(id);
		if !ephemeral
			&& let Some(spec) = &spec
			&& let Err(error) = remote::set_picked_window(spec, &own, picked.as_deref())
		{
			tracing::warn!(host = id, error = %error, "cannot remember the host's window");
		}
		self.connect_host(id);
	}

	/// The window remote host `id` was picked to show is gone there (its
	/// daemon took this window as `given` instead): this window shows the
	/// host's window it was given from now on, and forgets the pick.
	pub(super) fn picked_gone(&mut self, id: HostId, given: &str) {
		let own = self.window_key.clone();
		let ephemeral = self.ephemeral;
		let Some(host) = self.host_mut(id) else {
			return;
		};
		if host.picked.as_deref().is_none_or(|picked| picked == given) {
			return;
		}
		tracing::info!(host = id, given, "the host's picked window is gone");
		host.picked = None;
		if !ephemeral
			&& let Some(spec) = &host.spec
			&& let Err(error) = remote::set_picked_window(spec, &own, None)
		{
			tracing::warn!(host = id, error = %error, "cannot forget the host's window");
		}
	}

	/// Checks a dropped link's cloud lifecycle without replacing its client.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn resume_reconnecting_host(&mut self, id: HostId, link: &LinkState) {
		let Some(host) = self.host_mut(id) else {
			return;
		};
		let Some(spec) = host.spec.as_ref() else {
			return;
		};
		let started = Instant::now();
		let resume = &mut host.cloud_resume;
		// The saved record is read on the worker, not the UI thread.
		if !cloud_resume_due(None, resume.in_flight.is_some(), resume.last_attempt, link, started) {
			return;
		}
		let address = spec.to_string();
		resume.in_flight = Some(started);
		resume.last_attempt = Some(started);
		let tx = self.attempts.tx.clone();
		let wake = self.wake.clone();
		let secrets = stencil_secrets::secrets();
		let spawned =
			stencil_thread::Builder::new("tern-resume", stencil_thread::Qos::User).spawn(move || {
				let _span = tracing::debug_span!("remote_resume", host = id).entered();
				let result = wake_cloud(&address, secrets, || {
					let _ = tx.send(Attempt::Resuming { host: id, started: Some(started) });
					wake.wake();
				});
				let attempt = if matches!(&result, Ok(Some(ResumeAction::Gone))) {
					Attempt::Gone { host: id, started: Some(started) }
				} else {
					Attempt::ResumeFinished { host: id, started, result }
				};
				let _ = tx.send(attempt);
				wake.wake();
			});
		if let Err(error) = spawned {
			self.finish_cloud_resume(id, started, Err(error.to_string()));
		}
	}

	/// Releases a lifecycle worker, retaining the client's latest link state.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn finish_cloud_resume(
		&mut self,
		id: HostId,
		started: Instant,
		result: Result<Option<ResumeAction>, String>,
	) {
		let Some(host) = self.host_mut(id) else {
			return;
		};
		if !host.cloud_resume.finish(started, &mut host.state) {
			return;
		}
		match result {
			Ok(Some(ResumeAction::Gone)) => self.cloud_host_gone(id),
			Err(error) => {
				tracing::warn!(host = id, error = %error, "cannot resume reconnecting cloud host");
			},
			Ok(_) => {},
		}
	}

	/// Forgets a saved host whose provider has discarded its machine.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn cloud_host_gone(&mut self, id: HostId) {
		if let Some(host) = self.host(id) {
			let name = host.name.clone();
			self.disconnect_host(id);
			self.toasts.push(Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  format!("{name} is gone; its cloud machine was discarded"),
				sub:   String::new(),
				pane:  None,
			});
		}
	}

	/// Carries the close of window `key` for good to remote host `spec` on a
	/// worker that outlives the window: over `client` (the window's link,
	/// which may be reconnecting), else a link of its own as that window.
	/// The close is said again, after outages over a link dialled afresh,
	/// until the daemon answers a question asked after it (answers come in
	/// order); it is given up only when the host refuses this machine for
	/// good. One still undelivered when Tern quits is lost: that window's
	/// sessions keep running there, as after a quit.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn close_remote(spec: HostSpec, key: String, client: Option<Client>) {
		let spawned = stencil_thread::Builder::new(
			"tern-close-window",
			stencil_thread::Qos::Background,
		)
		.spawn(move || {
			let _span = tracing::debug_span!("remote_close_window", host = %spec.name()).entered();
			let mut link = client;
			let mut wait = Duration::from_secs(1);
			loop {
				let client = if let Some(client) = link.take() {
					client
				} else {
					let options = remote::Options { window: key.clone(), ..Default::default() };
					match remote::connect_with(&spec, &options) {
						// The host keeps nothing under this window's key and
						// handed the link sessions kept for another: there is
						// nothing to close, and those must not end.
						Ok((client, welcome)) if welcome.window.as_ref().is_some_and(|w| *w != key) => {
							tracing::info!("window kept nothing on its host");
							client.detach();
							return;
						},
						Ok((client, _)) => client,
						Err(error) if error.fatal() => {
							tracing::warn!(error = %error, "cannot close a window on its host");
							return;
						},
						Err(error) => {
							tracing::debug!(error = %error, "window close waits for its host");
							std::thread::sleep(wait);
							wait = (wait * 2).min(CLOSE_RETRY_MOST);
							continue;
						},
					}
				};
				client.close_window();
				if client.inspect().is_ok() {
					tracing::info!("window closed on its host");
					client.detach();
					return;
				}
				// A link the host refused for good is dialled afresh;
				// another waits out its outage.
				let lost = client.updates().iter().any(|u| matches!(u, Update::Lost));
				if !lost {
					link = Some(client);
				}
				std::thread::sleep(wait);
				wait = (wait * 2).min(CLOSE_RETRY_MOST);
			}
		});
		if let Err(error) = spawned {
			tracing::error!(error = %error, "cannot start closing a window on its host");
		}
	}

	/// Disconnects from remote host `id` and forgets it: its sessions leave
	/// the window (their programs keep running there) and the next launch
	/// no longer reconnects.
	pub fn disconnect_host(&mut self, id: HostId) {
		let Some(host) = self.take_host(id) else {
			return;
		};
		if let Some(spec) = &host.spec
			&& !self.ephemeral
			&& let Err(error) = remote::remove_host(spec)
		{
			tracing::warn!(host = id, error = %error, "cannot forget remote host");
			self.toasts.push(Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  format!("Could not forget {}", host.name),
				sub:   error.to_string(),
				pane:  None,
			});
		}
		self.drop_host_state(id);
	}

	/// Disconnects from remote host `id` but keeps it saved: its sessions
	/// leave the window (their programs keep running there) and Settings ›
	/// Hosts lists it with Connect (the next launch still reconnects).
	pub fn detach_host(&mut self, id: HostId) {
		if self.take_host(id).is_some() {
			self.drop_host_state(id);
		}
	}

	/// Moves remote host `id` one place up (`up`) or down, in the window's
	/// list and in the hosts file (it takes its neighbour's saved place).
	pub fn move_host(&mut self, id: HostId, up: bool) {
		let Some(to) = self.host_neighbor(id, up) else {
			return;
		};
		let Some(at) = self.hosts.iter().position(|h| h.id == id) else {
			return;
		};
		self.hosts.swap(at, to);
		if self.ephemeral {
			return;
		}
		let (Some(spec), Some(other)) = (&self.hosts[to].spec, &self.hosts[at].spec) else {
			return;
		};
		let Some(place) = remote::hosts().iter().position(|h| &h.spec == other) else {
			return;
		};
		if let Err(error) = remote::move_host(spec, place) {
			tracing::warn!(host = id, error = %error, "cannot reorder saved hosts");
			self.toasts.push(Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  format!("Could not move {}", self.hosts[to].name),
				sub:   error.to_string(),
				pane:  None,
			});
		}
	}

	/// Takes remote host `id` out of the window and detaches its client;
	/// the host taken, `None` for this machine or an unknown id.
	fn take_host(&mut self, id: HostId) -> Option<Host> {
		if id == LOCAL {
			return None;
		}
		let at = self.hosts.iter().position(|h| h.id == id)?;
		let mut host = self.hosts.remove(at);
		tracing::info!(host = id, "remote daemon detached");
		if let Some(client) = host.client.take() {
			client.detach();
		}
		Some(host)
	}

	/// Reconnects to every host the last session remembered (a relaunch):
	/// they attach in the background; the one the window showed shows
	/// again.
	pub(super) fn restore_hosts(&mut self, restore: Restore) {
		if self.ephemeral {
			return;
		}
		let saved = remote::hosts();
		// iOS keeps no local structure naming the session shown: the host
		// shown last shows its own saved one (else the first, when that host
		// was forgotten since).
		#[cfg(any(target_os = "ios", target_os = "android"))]
		let first = {
			let last = remote::last_shown().unwrap_or_default();
			let at = saved
				.iter()
				.position(|h| h.spec.to_string() == last)
				.unwrap_or(0);
			self.attached.last_shown = last;
			at
		};
		for (i, remote::SavedHost { spec, name }) in saved.into_iter().enumerate() {
			let address = spec.to_string();
			if self.hosts.iter().any(|h| h.address() == address) {
				continue;
			}
			let show = restore
				.shown
				.as_ref()
				.filter(|shown| shown.host == address)
				.map(|shown| Show::At(shown.space, shown.tab));
			#[cfg(any(target_os = "ios", target_os = "android"))]
			let show = show.or_else(|| (i == first).then_some(Show::Saved));
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			let _ = i;
			let id = match self.register_host(spec, name, show) {
				Ok(id) => id,
				Err(error) => {
					tracing::warn!(error = %error, "cannot restore remote host");
					return;
				},
			};
			self.connect_host(id);
		}
	}

	/// Applies finished connection attempts; true when any finished.
	pub(super) fn poll_attempts(&mut self) -> bool {
		let mut attempts: Vec<Attempt> = Vec::new();
		while let Ok(attempt) = self.attempts.rx.try_recv() {
			attempts.push(attempt);
		}
		let changed = !attempts.is_empty();
		for attempt in attempts {
			let (host, result, paired) = match attempt {
				Attempt::Finished { host, result } => (host, result, None),
				Attempt::Paired { host, result, name } => (host, result, Some(name)),
				#[cfg(not(any(target_os = "ios", target_os = "android")))]
				Attempt::Resuming { host, started } => {
					if let Some(h) = self.host_mut(host) {
						match started {
							Some(started) => h.cloud_resume.resuming(started, &mut h.state),
							None => h.state = HostState::Resuming,
						}
					}
					continue;
				},
				#[cfg(not(any(target_os = "ios", target_os = "android")))]
				Attempt::ResumeFinished { host, started, result } => {
					self.finish_cloud_resume(host, started, result);
					continue;
				},
				#[cfg(not(any(target_os = "ios", target_os = "android")))]
				Attempt::Gone { host, started } => {
					if let Some(started) = started {
						self.finish_cloud_resume(host, started, Ok(Some(ResumeAction::Gone)));
					} else {
						self.cloud_host_gone(host);
					}
					continue;
				},
			};
			if self.host(host).is_none() {
				// Canceled while connecting.
				if let Ok((client, _)) = result {
					client.detach();
				}
				continue;
			}
			match result {
				Ok((client, welcome)) => {
					let first = self.host(host).is_some_and(|h| h.show == Some(Show::Saved));
					// A name it came with (a shared host's) is saved with it.
					let named = self
						.host(host)
						.and_then(|h| h.named.then(|| h.name.clone()));
					self.attach_host(host, client, welcome);
					self.name_by_identity(host);
					// iOS runs nothing locally: its placeholder session (a pane
					// explaining that shells run on hosts) goes once one attaches;
					// it comes back only when no host's session is left.
					#[cfg(any(target_os = "ios", target_os = "android"))]
					if self.spaces.iter().any(|s| host_of(s.id) != LOCAL) {
						self.drop_host_state(LOCAL);
					}
					if first
						&& !self.ephemeral
						&& let Some(spec) = self.host(host).and_then(|h| h.spec.clone())
						&& let Err(error) = remote::add_host(&spec).and_then(|()| {
							named.map_or(Ok(()), |name| remote::rename_host(&spec, Some(&name)))
						}) {
						tracing::warn!(host, error = %error, "cannot remember remote host");
						self.toasts.push(Toast {
							level: stencil_kit::ToastLevel::Error,
							text:  String::from("Could not remember the host"),
							sub:   error.to_string(),
							pane:  None,
						});
					}
					if let Some(name) = paired {
						self.paired(host, &name);
					}
				},
				// Refused before any key was challenged: the host took no key
				// for the code. It says no more by design (its log says which:
				// the code expired, was used or withdrawn, or the service there
				// cannot pair). A refusal after the challenge means the code
				// was taken, so it is the host's to explain below.
				Err(ConnectError::Denied(denial))
					if paired.is_some() && denial.stage == remote::DenialStage::Hello =>
				{
					tracing::warn!(
						host,
						reason = %denial.reason,
						"pairing refused: no key taken for the code"
					);
					let why = String::from("the computer refused the pairing code");
					if let Some(h) = self.host_mut(host) {
						h.state = HostState::Failed(why);
					}
					self.toasts.push(Toast {
						level: stencil_kit::ToastLevel::Error,
						text:  String::from("Your computer refused this code"),
						sub:   String::from(
							"Codes work once, for 10 minutes. If a new one is refused too, update Tern \
							 on your computer and show a new code.",
						),
						pane:  None,
					});
				},
				Err(ConnectError::UnknownHost { fingerprint }) => {
					if let Some(h) = self.host_mut(host) {
						h.state = HostState::Verify(fingerprint);
					}
				},
				Err(error) => {
					let changed = match &error {
						ConnectError::HostKeyMismatch { got, .. } => Some(got.clone()),
						_ => None,
					};
					let settable = matches!(
						error,
						ConnectError::Unreachable(_)
							| ConnectError::Denied(_)
							| ConnectError::NoCredentials(_)
					);
					host_failed(self, host, error.to_string());
					// An endpoint id names no machine ssh could reach.
					if let Some(h) = self.host_mut(host) {
						h.settable =
							settable && h.spec.as_ref().is_some_and(|s| s.endpoint_id().is_none());
						h.changed_key = changed;
					}
				},
			}
			// The attempt the user asked for is over, whichever way.
			if let Some(h) = self.host_mut(host) {
				h.asked = false;
			}
		}
		if changed {
			self.touch();
		}
		changed
	}
}

/// What reopening a stored cloud machine must do before another handshake.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResumeAction {
	Resume,
	Retry,
	Gone,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn resume_decision(
	state: Result<stencil_e2b::State, stencil_e2b::Error>,
) -> Result<ResumeAction, stencil_e2b::Error> {
	match state {
		Ok(stencil_e2b::State::Paused) => Ok(ResumeAction::Resume),
		Ok(stencil_e2b::State::Running) => Ok(ResumeAction::Retry),
		Err(stencil_e2b::Error::NotFound) => Ok(ResumeAction::Gone),
		Err(error) => Err(error),
	}
}

/// Applies lifecycle recovery with injectable provider and persistence
/// operations.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn recover_cloud(
	state: Result<stencil_e2b::State, stencil_e2b::Error>,
	resuming: impl FnOnce(),
	connect: impl FnOnce() -> Result<(), stencil_e2b::Error>,
	forget: impl FnOnce() -> Result<(), String>,
) -> Result<ResumeAction, String> {
	let action = resume_decision(state).map_err(|error| error.to_string())?;
	match action {
		ResumeAction::Resume => {
			resuming();
			match connect() {
				Ok(()) => {},
				Err(stencil_e2b::Error::NotFound) => {
					forget()?;
					return Ok(ResumeAction::Gone);
				},
				Err(error) => return Err(error.to_string()),
			}
		},
		ResumeAction::Gone => forget()?,
		ResumeAction::Retry => {},
	}
	Ok(action)
}

/// The saved identity and its authenticated provider, resolved only on workers.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
struct CloudRecovery {
	store:    crate::cloud::machines::Store,
	sandbox:  String,
	provider: crate::cloud::provider::Provider,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn cloud_recovery(
	host: &str,
	secrets: stencil_secrets::Secrets,
) -> Result<Option<CloudRecovery>, String> {
	use crate::cloud::{machines, provider::Provider};
	let store = machines::Store::load().map_err(|error| error.to_string())?;
	let Some(machine) = store.host(host) else {
		return Ok(None);
	};
	let settings = crate::settings::Settings::load().cloud;
	// Compare identities before accessing credentials or making provider calls.
	let matches = match (&machine.provider, settings.provider) {
		(machines::ProviderId::Stencil, crate::settings::cloud::Provider::Stencil) => true,
		(machines::ProviderId::SelfHosted { api }, crate::settings::cloud::Provider::SelfHosted) => {
			settings
				.self_hosted
				.api()
				.is_some_and(|current| current.trim_end_matches('/') == api)
		},
		_ => false,
	};
	if !matches {
		return Err(String::from("This machine's cloud provider no longer matches your settings"));
	}
	let worker =
		crate::account::Worker::start(secrets, Wake::Noop).map_err(|error| error.to_string())?;
	let provider =
		Provider::new(&settings, Some(worker.access())).map_err(|error| error.to_string())?;
	if provider.id != machine.provider {
		return Err(String::from("This machine's cloud provider no longer matches your settings"));
	}
	let sandbox = machine.sandbox.clone();
	Ok(Some(CloudRecovery { store, sandbox, provider }))
}

/// Wakes a saved machine, leaving reconnecting to the caller or its client.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn wake_cloud(
	host: &str,
	secrets: stencil_secrets::Secrets,
	resuming: impl FnOnce(),
) -> Result<Option<ResumeAction>, String> {
	let Some(CloudRecovery { mut store, sandbox, provider }) = cloud_recovery(host, secrets)? else {
		return Ok(None);
	};
	recover_cloud(
		provider.client.get(&sandbox).map(|sandbox| sandbox.state),
		resuming,
		|| {
			provider
				.client
				.connect(&sandbox, u64::from(provider.pause_after_min) * 60)
				.map(|_| ())
		},
		|| {
			store
				.remove(&provider.id, &sandbox)
				.map_err(|error| error.to_string())
		},
	)
	.map(Some)
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn resume_cloud(
	host: &str,
	secrets: stencil_secrets::Secrets,
	resuming: impl FnOnce(),
	reconnect: impl FnOnce(),
) -> Result<Option<ResumeAction>, String> {
	let action = wake_cloud(host, secrets, resuming)?;
	if matches!(action, Some(ResumeAction::Retry | ResumeAction::Resume)) {
		reconnect();
	}
	Ok(action)
}

/// `address` as a host spec.
#[cfg(not(target_arch = "wasm32"))]
fn parse(address: &str) -> Result<HostSpec, String> {
	address.trim().parse().map_err(|e| format!("{e}"))
}

/// Marks host `id` failed with `error` and says so.
#[cfg(not(target_arch = "wasm32"))]
fn host_failed(session: &mut Session, id: HostId, error: String) {
	tracing::warn!(host = id, error = %error, "remote daemon connection failed");
	let Some(host) = session.host_mut(id) else {
		return;
	};
	host.state = HostState::Failed(error.clone());
	let asked = std::mem::take(&mut host.asked);
	let name = host.name.clone();
	let address = host.address().to_owned();
	if !asked && !session.host_notices(&address) {
		session.touch();
		return;
	}
	session.toasts.push(Toast {
		level: stencil_kit::ToastLevel::Error,
		text:  format!("Could not connect to {name}"),
		sub:   error,
		pane:  None,
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A host that cannot be reached says so unless its notices are off
	/// (all hosts', or that one's); a connection the user asked for says
	/// why it failed either way, once.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn unreachable_hosts_stay_quiet_unless_the_user_asked() {
		let mut s =
			Session::new(crate::settings::Settings::default(), std::path::PathBuf::from("/tmp"), true);
		let unreachable = || {
			ConnectError::Unreachable(remote::Unreachable {
				ways:    Vec::new(),
				timeout: Some(Duration::from_secs(10)),
				why:     String::from("timed out"),
			})
		};
		// Returns whether a failed attempt on `host` left a notice.
		let fail = |s: &mut Session, host: HostId| {
			s.toasts.clear();
			s.attempts
				.tx
				.send(Attempt::Finished { host, result: Err(unreachable()) })
				.expect("sent");
			assert!(s.poll_attempts(), "the attempt landed");
			assert!(matches!(s.host(host).expect("the host").state, HostState::Failed(_)));
			!s.toasts.is_empty()
		};
		let loud = s.stage_host("me@loud").expect("a host");
		let quiet = s.stage_host("me@quiet").expect("a host");
		s.set_host_quiet("me@quiet", true);
		assert!(fail(&mut s, loud), "notices are on");
		assert!(!fail(&mut s, quiet), "this host's notices are quiet");

		s.host_mut(quiet).expect("the host").asked = true;
		assert!(fail(&mut s, quiet), "the user asked for this attempt");
		assert!(!fail(&mut s, quiet), "the next one is the host's own again");

		s.set_host_quiet("me@quiet", false);
		s.settings.host_notices = false;
		assert!(!fail(&mut s, loud), "every host's notices are off");
		assert!(!fail(&mut s, quiet), "every host's notices are off");
		s.host_mut(loud).expect("the host").asked = true;
		assert!(fail(&mut s, loud), "the user asked for this attempt");
	}

	/// The hosts a host's machine shares are offered once each, by the
	/// first host sharing them and under the name it gave, but not those
	/// saved here or in the window already.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn shared_hosts_leave_out_those_saved_or_shown_here() {
		let dir = tempfile::tempdir().expect("a config directory");
		// SAFETY: nextest runs each test in a process of its own; nothing
		// else reads the environment here.
		unsafe { std::env::set_var(crate::settings::CONFIG_DIR_ENV, dir.path()) };
		std::fs::write(dir.path().join("hosts"), "me@alpha\n").expect("a hosts file");
		let mut s =
			Session::new(crate::settings::Settings::default(), std::path::PathBuf::from("/tmp"), true);
		s.ephemeral = false;
		let desk = s.stage_host("me@desk").expect("a host");
		let laptop = s.stage_host("me@laptop").expect("a host");
		let host = |address: &str, name: Option<&str>| SharedHost {
			address: address.to_owned(),
			name:    name.map(str::to_owned),
		};
		s.hear_shared_hosts(desk, vec![
			host("me@alpha", Some("Alpha")),
			host("me@laptop", None),
			host("root@gamma:9000", Some("Gamma")),
			host("not a host", None),
			host("me@delta:8376", None),
		]);
		s.hear_shared_hosts(laptop, vec![host("me@delta", Some("Delta")), host("me@desk", None)]);
		s.hear_shared_hosts(LOCAL, vec![host("me@local-only", None)]);
		assert_eq!(s.shared_hosts(), [
			Offered {
				from:    desk,
				address: String::from("root@gamma:9000"),
				name:    String::from("Gamma"),
			},
			Offered {
				from:    desk,
				address: String::from("me@delta"),
				name:    String::from("delta"),
			},
		]);
		// Saved here since: no longer offered.
		remote::add_host(&"me@delta".parse().expect("a spec")).expect("saved");
		let left: Vec<String> = s.shared_hosts().into_iter().map(|o| o.address).collect();
		assert_eq!(left, ["root@gamma:9000"]);
	}

	/// Retry on a remote pane whose host this window has no connection to
	/// is the host's to answer: the pane is not restarted (which would only
	/// say again that the host is not connected) and keeps its card until
	/// the host's daemon hands its program back.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn retrying_a_pane_on_an_unconnected_host_leaves_it_to_the_host() {
		let mut s =
			Session::new(crate::settings::Settings::default(), std::path::PathBuf::from("/tmp"), true);
		let host = s.stage_host("me@example.com").expect("a host");
		s.new_space_on(host, None);
		let pane = s
			.panes
			.iter()
			.find(|p| host_of(p.id) == host)
			.expect("a pane there")
			.id;
		let lost = String::from("Lost the connection to example.com");
		s.pane_mut(pane).expect("the pane").error = Some(lost.clone());
		// Still connecting: nothing to ask again, and nothing to restart.
		s.retry(pane);
		assert_eq!(s.pane(pane).expect("the pane").error, Some(lost));
		assert_eq!(s.host(host).expect("the host").state, HostState::Connecting);
	}

	/// The welcome over a hostless device's own session says which host is
	/// on its way only while one connects without having attached: once it
	/// failed, it is how to connect a computer again.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn a_host_is_arriving_only_while_it_first_connects() {
		let mut s =
			Session::new(crate::settings::Settings::default(), std::path::PathBuf::from("/tmp"), true);
		assert!(s.arriving().is_none(), "no host added");
		let host = s.stage_host("me@example.com").expect("a host");
		assert_eq!(s.arriving().map(|h| h.id), Some(host));
		s.set_host_state(host, HostState::Resuming);
		assert_eq!(s.arriving().map(|h| h.id), Some(host), "a cloud machine waking");
		s.set_host_state(host, HostState::Failed(String::from("timed out")));
		assert!(s.arriving().is_none(), "it gave up");
	}

	/// Moving a host reorders the window's hosts and the hosts file alike;
	/// the ends and this machine stay put, and disconnecting keeps it saved.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn moving_a_host_reorders_hosts_and_the_saved_list() {
		let dir = tempfile::tempdir().expect("a config directory");
		// SAFETY: nextest runs each test in a process of its own; nothing
		// else reads the environment here.
		unsafe { std::env::set_var(crate::settings::CONFIG_DIR_ENV, dir.path()) };
		std::fs::write(dir.path().join("hosts"), "me@alpha\nme@beta\n").expect("a hosts file");
		let mut s =
			Session::new(crate::settings::Settings::default(), std::path::PathBuf::from("/tmp"), true);
		s.ephemeral = false;
		let alpha = s.stage_host("me@alpha").expect("a host");
		let beta = s.stage_host("me@beta").expect("a host");
		let order = |s: &Session| s.hosts().iter().map(|h| h.id).collect::<Vec<_>>();
		let saved = || {
			remote::hosts()
				.into_iter()
				.map(|h| h.spec.to_string())
				.collect::<Vec<_>>()
		};
		assert_eq!(order(&s), [LOCAL, alpha, beta]);
		assert!(!s.can_move_host(alpha, true), "this machine stays first");
		assert!(!s.can_move_host(beta, false), "the last host stays last");
		assert!(!s.can_move_host(LOCAL, false), "this machine does not move");

		s.move_host(beta, true);
		assert_eq!(order(&s), [LOCAL, beta, alpha]);
		assert_eq!(saved(), ["me@beta", "me@alpha"]);
		s.move_host(beta, false);
		assert_eq!(order(&s), [LOCAL, alpha, beta]);
		assert_eq!(saved(), ["me@alpha", "me@beta"]);

		s.detach_host(alpha);
		assert_eq!(order(&s), [LOCAL, beta]);
		assert_eq!(saved(), ["me@alpha", "me@beta"], "a disconnected host stays saved");
	}

	#[test]
	fn a_reconnecting_link_tries_again_after_its_backoff() {
		let now = Instant::now();
		let attempt = |attempt| LinkState::Reconnecting { attempt, error: String::new() };
		assert_eq!(retry_at(&attempt(1), now), Some(now), "the first attempt follows at once");
		let third = retry_at(&attempt(3), now).expect("a reconnecting link tries again");
		let wait = third.duration_since(now);
		assert!(wait >= Duration::from_millis(400) && wait <= Duration::from_millis(500), "{wait:?}");
		assert_eq!(retry_at(&LinkState::Connected, now), None);
		assert_eq!(retry_at(&LinkState::Failed(String::from("refused")), now), None);
	}

	#[test]
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fn reconnect_resume_requires_cloud_idle_worker_and_cooldown() {
		let now = Instant::now();
		let link = LinkState::Reconnecting { attempt: 1, error: String::from("paused") };
		assert!(cloud_resume_due(Some(true), false, None, &link, now));
		assert!(!cloud_resume_due(Some(false), false, None, &link, now));
		assert!(
			cloud_resume_due(None, false, None, &link, now),
			"look up unknown records off-thread",
		);
		assert!(!cloud_resume_due(Some(true), true, None, &link, now));

		let last = Some(now);
		let before = now + Duration::from_millis(29_999);
		let due = now + Duration::from_secs(30);
		assert!(!cloud_resume_due(Some(true), false, last, &link, before));
		assert!(cloud_resume_due(Some(true), false, last, &link, due));
		assert!(!cloud_resume_due(Some(true), true, last, &link, due));
		for link in
			[LinkState::Connected, LinkState::Stalled, LinkState::Failed(String::from("refused"))]
		{
			assert!(!cloud_resume_due(Some(true), false, None, &link, due));
		}
	}

	#[test]
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fn reconnecting_displays_resuming_until_link_returns() {
		let started = Instant::now();
		let mut resume = CloudResume {
			in_flight: Some(started),
			last_attempt: Some(started),
			..CloudResume::default()
		};
		let mut state = resume
			.link_changed(LinkState::Reconnecting { attempt: 1, error: String::from("paused") });
		assert!(matches!(state, HostState::Reconnecting { attempt: 1, .. }));
		resume.resuming(started, &mut state);
		assert_eq!(state, HostState::Resuming);
		for attempt in 2..=12 {
			state = resume
				.link_changed(LinkState::Reconnecting { attempt, error: String::from("still waking") });
			assert_eq!(state, HostState::Resuming);
		}

		state = resume.link_changed(LinkState::Connected);
		assert_eq!(state, HostState::Connected);
		assert!(!resume.resuming);
		assert!(resume.in_flight.is_some(), "a live worker still owns the single-flight slot");
		// A delayed lifecycle notification must not hide the connected link.
		resume.resuming(started, &mut state);
		assert_eq!(state, HostState::Connected);
		assert!(resume.finish(started, &mut state));
		assert_eq!(state, HostState::Connected);
		assert!(resume.in_flight.is_none());

		state = resume.link_changed(LinkState::Reconnecting {
			attempt: 1,
			error:   String::from("another outage"),
		});
		assert!(matches!(state, HostState::Reconnecting { attempt: 1, .. }));
		resume.resuming(started, &mut state);
		assert!(matches!(state, HostState::Reconnecting { attempt: 1, .. }));
	}

	#[test]
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fn finished_resume_restores_latest_attempt_and_ignores_stale_workers() {
		let started = Instant::now();
		let mut resume = CloudResume {
			in_flight: Some(started),
			last_attempt: Some(started),
			..CloudResume::default()
		};
		let mut state = resume
			.link_changed(LinkState::Reconnecting { attempt: 1, error: String::from("paused") });
		let stale = started + Duration::from_secs(1);
		resume.resuming(stale, &mut state);
		assert!(matches!(state, HostState::Reconnecting { .. }));
		assert!(!resume.finish(stale, &mut state));
		assert_eq!(resume.in_flight, Some(started));

		resume.resuming(started, &mut state);
		state = resume
			.link_changed(LinkState::Reconnecting { attempt: 3, error: String::from("latest") });
		assert_eq!(state, HostState::Resuming);
		assert!(resume.finish(started, &mut state));
		assert_eq!(state, HostState::Reconnecting { attempt: 3, error: String::from("latest") });
		assert!(!cloud_resume_due(
			Some(true),
			resume.in_flight.is_some(),
			resume.last_attempt,
			&LinkState::Reconnecting { attempt: 4, error: String::new() },
			started + Duration::from_secs(29),
		));
	}

	#[test]
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fn running_cloud_needs_no_lifecycle_change() {
		assert_eq!(
			recover_cloud(
				Ok(stencil_e2b::State::Running),
				|| panic!("running machines do not show Resuming"),
				|| panic!("running machines do not need waking"),
				|| panic!("running machines are not forgotten"),
			)
			.unwrap(),
			ResumeAction::Retry,
		);
	}

	#[test]
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fn resume_state_table() {
		use stencil_e2b::{Error, State};
		assert_eq!(resume_decision(Ok(State::Paused)).unwrap(), ResumeAction::Resume);
		assert_eq!(resume_decision(Ok(State::Running)).unwrap(), ResumeAction::Retry);
		assert_eq!(resume_decision(Err(Error::NotFound)).unwrap(), ResumeAction::Gone);
		assert!(matches!(resume_decision(Err(Error::Unauthorized)), Err(Error::Unauthorized)));
	}

	#[test]
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fn resume_failure_does_not_forget() {
		assert!(
			recover_cloud(
				Ok(stencil_e2b::State::Paused),
				|| {},
				|| Err(stencil_e2b::Error::Unauthorized),
				|| panic!("authorization failures do not forget machines"),
			)
			.is_err()
		);
	}

	#[test]
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fn paused_cloud_wakes_once_and_gone_cloud_forgets_record() {
		use std::{
			cell::Cell,
			sync::atomic::{AtomicU64, Ordering},
		};

		use stencil_e2b::{Error, State};

		use crate::cloud::{
			machines::{Machine, ProviderId, Sent, SentCheckout, SentTab, Store},
			tab::Layout,
		};
		static NEXT: AtomicU64 = AtomicU64::new(0);
		let path = std::env::temp_dir().join(format!(
			"tern-resume-{}-{}.json",
			std::process::id(),
			NEXT.fetch_add(1, Ordering::Relaxed),
		));
		let mut store = Store::at(path.clone()).unwrap();
		let machine = Machine {
			provider:  ProviderId::Stencil,
			sandbox:   "sandbox".into(),
			host:      "host".into(),
			name:      "checkout".into(),
			checkouts: vec![SentCheckout {
				root: "/checkout".into(),
				dir:  "~/checkout".into(),
				sent: Sent {
					branch:   None,
					head:     "a".into(),
					index:    "b".into(),
					worktree: "c".into(),
				},
			}],
			tab:       SentTab {
				name:   None,
				color:  None,
				layout: Layout::Pane(0),
				focus:  0,
				panes:  Vec::new(),
			},
		};
		store.upsert(machine.clone()).unwrap();
		let connects = Cell::new(0);
		let resuming = Cell::new(false);
		let action = recover_cloud(
			Ok(State::Paused),
			|| resuming.set(true),
			|| {
				connects.update(|n| n + 1);
				Ok(())
			},
			|| {
				store
					.remove(&machine.provider, &machine.sandbox)
					.map_err(|e| e.to_string())
			},
		)
		.unwrap();
		assert_eq!(action, ResumeAction::Resume);
		assert!(resuming.get());
		assert_eq!(connects.get(), 1);
		assert_eq!(store.records().len(), 1);
		let action = recover_cloud(
			Err(Error::NotFound),
			|| panic!("gone machines do not resume"),
			|| panic!("gone machines do not connect"),
			|| {
				store
					.remove(&machine.provider, &machine.sandbox)
					.map_err(|e| e.to_string())
			},
		)
		.unwrap();
		assert_eq!(action, ResumeAction::Gone);
		assert!(Store::at(path.clone()).unwrap().records().is_empty());
		std::fs::remove_file(path).unwrap();
	}

	#[test]
	fn a_shells_directory_is_on_the_machine_its_daemon_connection_reached() {
		use crate::daemon::identity::{Hop, Identity, Method};
		let mut devbox = Host::local(1, Registry::default());
		devbox.id = 3;
		devbox.identity = Some(Identity {
			hops: vec![
				Hop::new("me", Method::Local, "", "laptop", "me"),
				Hop::new("SHA256:k me@laptop", Method::SshKey, "10.0.0.2", "devbox", "me"),
			],
		});
		let hosts = [devbox];
		// A remote host's (or a browser tab's) shell on that machine: the
		// Files root follows it.
		assert!(names_machine_of(&hosts, 3, "devbox.lan"));
		// An ssh hop inside it: another machine, whose paths are not there.
		assert!(!names_machine_of(&hosts, 3, "other"));
		assert!(!names_machine_of(&hosts, 3, "laptop"), "not the chain's origin");
		assert!(!names_machine_of(&hosts, 4, "devbox"), "only that host's machine");
	}

	/// A pairing refused before any key was challenged blames the code;
	/// one refused after it (the code was taken, the login failed) or a
	/// computer that never answered says what happened instead.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn a_pairing_failure_blames_the_code_only_when_the_host_took_no_key() {
		let mut s =
			Session::new(crate::settings::Settings::default(), std::path::PathBuf::from("/tmp"), true);
		let denied = |stage| {
			ConnectError::Denied(Box::new(remote::Denial {
				user: Some(String::from("you")),
				keys: Vec::new(),
				tailscale: false,
				stage,
				reason: String::from("permission denied"),
			}))
		};
		let cases = [
			("you@one.example", denied(remote::DenialStage::Hello), "Your computer refused this code"),
			(
				"you@two.example",
				denied(remote::DenialStage::Session { user: Some(String::from("you")), why: None }),
				"Could not connect to ",
			),
			(
				"you@three.example",
				ConnectError::Unreachable(remote::Unreachable {
					ways:    Vec::new(),
					timeout: Some(Duration::from_secs(10)),
					why:     String::from("timed out"),
				}),
				"Could not connect to ",
			),
		];
		for (address, error, says) in cases {
			let host = s.stage_host(address).expect("a host");
			let name = String::from("studio");
			s.attempts
				.tx
				.send(Attempt::Paired { host, result: Err(error), name })
				.expect("sent");
			s.toasts.clear();
			assert!(s.poll_attempts(), "{address}: the attempt landed");
			let toast = s.toasts.last().expect("a toast");
			assert!(toast.text.starts_with(says), "{address}: {:?}", toast.text);
			assert!(
				matches!(s.host(host).expect("the host").state, HostState::Failed(_)),
				"{address}"
			);
		}
	}

	#[test]
	fn tagged_ids_round_trip_and_name_their_host() {
		let id = tagged(3, 1 << 32 | 7);
		assert_eq!(host_of(id), 3);
		assert_eq!(native(id), 1 << 32 | 7);
		assert_eq!(tagged(LOCAL, 42), 42, "local ids are the daemon's own");
		assert_eq!(host_of(42), LOCAL);
	}

	#[test]
	fn host_names_match_ignoring_case_and_domain() {
		assert!(same_host("Box.lan", "box.lan"));
		assert!(same_host("box", "box.lan"));
		assert!(same_host("box.lan", "BOX"));
		assert!(!same_host("box.lan", "box.home"));
		assert!(!same_host("boxer", "box"));
	}
}
