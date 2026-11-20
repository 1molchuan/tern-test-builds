//! Hosts in the window ([`crate::session::hosts`]):
//!
//! - **The host button** beside the session button in the tab bar, shown while
//!   the current session runs on a remote host: its connection dot and name. A
//!   press opens the host popover.
//! - **The host popover**: the connection (live, reconnecting, failed with
//!   Retry), the identity chain `tern whoami` prints there (who you are, how
//!   you proved it, from where, acting as which user), and the host's actions
//!   with their keycaps: new session there, switch host, disconnect; and who
//!   else is attached there from another machine (presence), each with its
//!   identity chain and since when (windows and scripts on the host itself are
//!   left out: they are its own user's). This machine's popover leaves out its
//!   name, who acts there and New session while every session runs here
//!   ([`Session::named`](crate::session::Session::named)).
//! - **The peer stack** beside the host button: the signed-in Stencil account's
//!   picture or initial first ([`account::signed_in_as`], [`super::picture`]),
//!   then the initials of the clients attached to the current session's host
//!   from other machines; shown while either is there. Rail's column gives it a
//!   row of its own, where the account's name follows its picture. A press
//!   opens the host popover, which leads with the account (Go to Stencil,
//!   Settings…, Sign out) while signed in.
//! - **Add remote host** (⌃⌘N): a dialog taking an address, an endpoint id
//!   (reached through the relay) or a peer found on the tailnet
//!   ([`remote::discover`](crate::daemon::remote::discover)), and the user to
//!   act as. The first connection stops on the host key's fingerprint for the
//!   user to compare and trust (the pin is kept; a changed key later is
//!   refused); an endpoint id is the key, so it connects straight away. Once
//!   attached the dialog closes on the host's sessions. Hosts in
//!   `~/.ssh/config` not added yet are listed too: one of them, or a host a
//!   plain connect could not reach or log in to, is set up over SSH in place
//!   (`setup`: Tern installed, its service started, the key pinned).
//! - **The palette's Hosts scope** ([`Pick`]): Switch host (⌃⌘H; a remote
//!   host's row there also has a Disconnect button, `palette::host_buttons`),
//!   New session on host, Disconnect from host, Forget saved host (those saved
//!   but not connected; it asks first, `forget_saved`), Update remote host
//!   (those running an older Tern: `update`).
//!
//! Connection states read calmly: a steady `--accent` dot while connected,
//! a slow shimmer while reconnecting (a still tint and the attempt count
//! under reduced motion), a `--bad` dot with Retry once it gave up.

#[cfg(not(target_arch = "wasm32"))]
use flume::Receiver;
use stencil_kit::{Kbd, Kbds};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, ImageKey, InlineStyle, Key, NodeId, css::Property as P, ui};

use super::{Tern, account, commands::Command, palette, picture::Picture, sessions};
use crate::{
	daemon::identity::{Identity, Method},
	session::hosts::{self, Host, HostId, HostState},
};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod setup;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod update;

/// Whether this build sets machines up over SSH (not in a browser tab or
/// on iOS, which have no ssh to run).
const SETUP: bool =
	cfg!(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")));

/// Gap between the popover and the viewport edge (px).
const EDGE: f32 = 8.0;

/// What choosing a host in the palette's Hosts scope does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pick {
	/// Show its sessions (Switch host).
	#[default]
	Switch,
	/// Open a new session there.
	NewSession,
	/// Disconnect from it (remote hosts only).
	Disconnect,
	/// Forget it: a saved host that is not connected ([`Hosts::saved`]).
	Forget,
	/// Update its Tern (remote hosts running an older one).
	Update,
}

impl Pick {
	/// The palette group its rows list under.
	pub const fn group(self) -> &'static str {
		match self {
			Self::Switch => "Hosts",
			Self::NewSession => "New session on",
			Self::Disconnect => "Disconnect from",
			Self::Forget => "Forget",
			Self::Update => "Update",
		}
	}

	/// Whether host `host` is one to pick.
	#[cfg_attr(
		any(target_arch = "wasm32", target_os = "ios", target_os = "android"),
		expect(clippy::missing_const_for_fn, reason = "the desktop asks for a host's update")
	)]
	pub fn lists(self, app: &Tern, host: &Host) -> bool {
		match self {
			Self::Switch | Self::NewSession => true,
			Self::Disconnect => !host.is_local(),
			// Its rows are the saved hosts, none of them in the window.
			Self::Forget => false,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::Update => update::offered(app, host.id).is_some(),
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::Update => {
				let _ = app;
				false
			},
		}
	}
}

/// A peer the dialog offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
	/// Its name.
	pub name:    String,
	/// Its address (`host:port`).
	pub address: String,
	/// Where it was found (`tailnet · macOS · can@github`, `configured`).
	pub detail:  String,
}

/// What the dialog's discovery worker finds, as it finds it.
#[cfg(not(target_arch = "wasm32"))]
enum Found {
	/// The hosts in `~/.ssh/config` (quick: sent first).
	Ssh(Vec<String>),
	/// The Tern hosts on the tailnet (the last news).
	Peers(Vec<Peer>),
}

/// What the dialog's primary button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Primary {
	/// Connect to the host typed.
	Connect,
	/// Set up the host picked from `~/.ssh/config`.
	SetUp,
	/// Set up the host a plain connect could not reach or log in to.
	SetUpInstead,
}

impl Primary {
	/// Its button's words.
	const fn label(self) -> &'static str {
		match self {
			Self::Connect => "Connect",
			Self::SetUp => "Set up",
			Self::SetUpInstead => "Set up over SSH",
		}
	}
}

/// The Add remote host dialog.
#[derive(Default)]
struct Dialog {
	/// Showing.
	open:     bool,
	/// The address step.
	address:  NodeId,
	/// Its host field.
	host:     NodeId,
	/// Its user field.
	user:     NodeId,
	/// The discovered peers' list.
	peers:    NodeId,
	/// The `~/.ssh/config` hosts' heading.
	ssh_head: NodeId,
	/// Their list.
	ssh_list: NodeId,
	/// The error line.
	error:    NodeId,
	/// The primary button (Connect, Set up).
	connect:  NodeId,
	/// Its words.
	clabel:   NodeId,
	/// What it does, as last shown.
	primary:  Option<Primary>,
	/// Retry, beside Set up over SSH once a plain connect failed.
	retry:    NodeId,
	/// The verify step.
	verify:   NodeId,
	/// Its heading.
	vtitle:   NodeId,
	/// The fingerprint.
	print:    NodeId,
	/// The host it waits on.
	pending:  Option<HostId>,
	/// Peers found so far.
	found:    Vec<Peer>,
	/// The hosts in `~/.ssh/config`.
	ssh:      Vec<String>,
	/// The `~/.ssh/config` host picked into the host field: while the field
	/// still says it, the primary button sets it up.
	ssh_pick: Option<String>,
	/// Discovery running on a worker.
	#[cfg(not(target_arch = "wasm32"))]
	discover: Option<Receiver<Found>>,
	/// The phone's Hosts page started a discovery already.
	#[cfg(not(target_arch = "wasm32"))]
	looked:   bool,
	/// The host state last shown (host, state, a setup showing).
	shown:    Option<(Option<HostId>, Option<HostState>, bool)>,
	/// The setup step.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	setup:    setup::Panel,
	/// iOS: the row showing this device's public key, once built.
	#[cfg(any(target_os = "ios", target_os = "android"))]
	device:   Option<NodeId>,
	/// The kit dialog while it is mounted.
	handle:   Option<stencil_kit::DialogHandle>,
	/// The phone sheet's own parts while the dialog shows in one.
	sheet:    Option<Sheet>,
}

/// The parts the Add host sheet has beyond the dialog's (the phone shell
/// shows the dialog as a [`phone_sheet`](super::phone_sheet)): its foot
/// for each step, Trust and connect's words, whether a trust waits on the
/// connection it started.
#[derive(Clone, Copy)]
struct Sheet {
	/// The address step's foot: Scan code, Retry, the primary pill.
	afoot:    NodeId,
	/// The verify step's foot: Cancel, Trust and connect.
	vfoot:    NodeId,
	/// Trust and connect.
	trust:    NodeId,
	/// Its words.
	tlabel:   NodeId,
	/// The doubt line under the fingerprint, naming the host.
	doubt:    NodeId,
	/// Trust and connect was pressed: the verify step stays, its pill
	/// saying Connecting…, until the host attaches or fails.
	trusting: bool,
}

/// What the host popover shows but its state line. [`sync`] runs on every
/// render; the popover is rebuilt only when this changes, so the hovered and
/// focused rows survive output in the panes below.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Card {
	/// The host's name.
	name:     String,
	/// Its connection.
	state:    HostState,
	/// Its address (empty on this machine).
	address:  String,
	/// Its identity chain, once connected.
	chain:    Option<Identity>,
	/// It is this machine.
	local:    bool,
	/// The views name it ([`Session::named`]): off, the popover leaves out
	/// its head, who acts there and New session.
	///
	/// [`Session::named`]: crate::session::Session::named
	named:    bool,
	/// It is the current session's host.
	current:  bool,
	/// The signed-in Stencil account.
	me:       Option<String>,
	/// The account picture shown.
	pictured: Option<ImageKey>,
	/// The others attached there.
	here:     Vec<Other>,
}

/// What the host buttons show: the current remote host's name and state,
/// nothing on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown(Option<(String, HostState)>);

/// The host button, popover and dialog.
#[derive(Default)]
pub struct Hosts {
	/// The tab bar host button.
	bar:       NodeId,
	/// Its dot.
	bar_dot:   NodeId,
	/// Its name.
	bar_nm:    NodeId,
	/// What the button last showed.
	shown:     Option<Shown>,
	/// The tab bar peer stack.
	bar_peers: NodeId,
	/// What the peer stack last showed: the signed-in account and its
	/// picture, the others.
	stacked:   Option<(Option<String>, Option<ImageKey>, Vec<Other>)>,
	/// The open popover (its backdrop) and its host.
	popover:   Option<(NodeId, HostId)>,
	/// What held focus when the popover opened (it gets it back on close).
	prev:      Option<NodeId>,
	/// What the open popover shows and its state line's text node (updated
	/// in place as the round trip changes; none while the host goes
	/// unnamed).
	card:      Option<(Card, Option<NodeId>)>,
	/// The dialog.
	dialog:    Dialog,
	/// What the palette's Hosts scope does.
	pub pick:  Pick,
	/// The saved hosts the Hosts scope's [`Pick::Forget`] lists: those not
	/// in the window when it opened.
	pub saved: Vec<crate::daemon::remote::SavedHost>,
	/// Updates of remote hosts under way.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	updates:   update::Updates,
}

/// The note shown when a host's Tern predates a feature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooOld {
	/// The headline: who runs an older Tern.
	pub title:  String,
	/// What to do about it, and what it gets you.
	pub detail: String,
}

/// The too-old note for host `name`, updating which lets the user `to`
/// (a phrase such as "see its processes here").
pub fn too_old(name: &str, to: &str) -> TooOld {
	TooOld {
		title:  format!("{name} runs an older Tern"),
		detail: format!("Update Tern on {name} (Settings › Hosts › Update) to {to}."),
	}
}

/// Mounts the host button (before the session button) and the hidden
/// dialog.
pub fn mount(app: &mut Tern) {
	let bar_at = sessions::bar(app);
	let ui = &mut app.ui;
	let bar_parent = ui.parent(bar_at);
	let body = ui.body();
	let bar = ui!(ui, body =>
		<button class="tn-host-tab" hidden aria-haspopup="dialog" aria-expanded="false"
			on:click={|app: &mut Tern, _| toggle_popover(app)}>
			<span ref=dot class="tn-hdot" aria-hidden="true"/>
			<span ref=nm class="nm"/>
		</button>
	);
	let bar_peers = ui!(ui, body =>
		<button class="tn-peers" hidden aria-haspopup="dialog" aria-expanded="false"
			on:click={|app: &mut Tern, _| toggle_popover(app)}/>
	)
	.root;
	if let Some(parent) = bar_parent {
		ui.insert_before(parent, bar.root, Some(bar_at));
		ui.insert_before(parent, bar_peers, Some(bar_at));
	}
	app.hosts.bar_peers = bar_peers;
	app.hosts.bar = bar.root;
	app.hosts.bar_dot = bar.dot;
	app.hosts.bar_nm = bar.nm;
}

/// Shows `state` on connection dot `dot` (`.tn-hdot` plus its state
/// class: host buttons, heads, the popover).
pub(super) fn set_dot(ui: &mut stencil_ui::Ui<Tern>, dot: NodeId, state: &HostState) {
	let on = match state {
		HostState::Connected => "live",
		HostState::Connecting
		| HostState::Resuming
		| HostState::Stalled
		| HostState::Reconnecting { .. } => "busy",
		HostState::Verify(_) => "wait",
		HostState::Failed(_) => "failed",
	};
	ui.add_class(dot, "tn-hdot");
	for class in ["live", "busy", "wait", "failed"] {
		ui.toggle_class(dot, class, class == on);
	}
}

/// The title of a host control: name, state, then the action.
fn host_title(host: &Host, action: &str) -> String {
	format!("{} · {} · {action}", host.name, host.state.describe())
}

/// Shows the current session's host on the buttons (hidden on this
/// machine), and keeps the popover and the dialog in step.
pub fn sync(app: &mut Tern) {
	let s = &app.session;
	let current = s.host(s.current_host()).filter(|h| !h.is_local());
	let next = Shown(current.map(|h| (h.name.clone(), h.state.clone())));
	if app.hosts.shown.as_ref() != Some(&next) {
		let title = current.map_or_default(|h| host_title(h, "Host details"));
		let h = &app.hosts;
		let (button, dot, nm) = (h.bar, h.bar_dot, h.bar_nm);
		let ui = &mut app.ui;
		ui.set_attr(button, "hidden", next.0.is_none());
		ui.set_attr(button, "title", title);
		let label = next
			.0
			.as_ref()
			.map_or_default(|(name, _)| format!("Host {name}"));
		ui.set_attr(button, "aria-label", label);
		if let Some((name, state)) = &next.0 {
			set_dot(ui, dot, state);
			ui.set_text(nm, name);
		}
		app.hosts.shown = Some(next);
	}
	sync_stack(app);
	if let Some((_, host)) = app.hosts.popover
		&& app.session.host(host).is_some()
	{
		render_popover(app);
	} else if app.hosts.popover.is_some() {
		close_popover(app);
	}
	sync_dialog(app);
}

/// Where the host popover opens: the host button, else the peer stack
/// (this machine's host button is hidden, and vertical tabs leave it out:
/// their host heads name the host, `tabs.css`).
fn anchor(app: &mut Tern) -> NodeId {
	let (bar, peers) = (app.hosts.bar, app.hosts.bar_peers);
	if matches!(app.hosts.shown, Some(Shown(Some(_)))) && app.ui.rect(bar).w > 0.0 {
		bar
	} else {
		peers
	}
}

// --------------------------------------------------------------- presence

/// Another client attached to a host, as the views show it: the
/// connections with one identity chain (a machine holds one per window it
/// has open there) as one.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Other {
	/// Its first connection's id.
	conn:    u64,
	/// Who it is: its origin's principal.
	name:    String,
	/// Its identity chain as `tern whoami` prints it.
	chain:   String,
	/// Since when its first connection came, relative (`just now`, `5 min`,
	/// `2 h`, `3 d`).
	since:   String,
	/// How many connections it holds: one per window.
	windows: usize,
	/// One of them changed the structure last.
	editing: bool,
}

/// The others attached to host `host` from other machines, in the order
/// they came. Windows and scripts on the host itself are its own user's, not
/// someone else's presence: the daemon gives them its local identity.
fn others(app: &Tern, host: HostId) -> Vec<Other> {
	let now = u64::try_from(stencil_time::clock::now().as_millisecond()).unwrap_or_default();
	group_others(app.session.peers(host), app.session.peer_editor(host), now)
}

/// The remote clients among `peers` (in the order they came) as [`Other`]s
/// at `now` (ms since the Unix epoch), `editor` the connection that
/// changed the structure last. Connections with the same identity chain
/// are one: a machine attaches each of its windows on its own, and rows
/// that read the same would tell nothing apart.
fn group_others(
	peers: &[crate::daemon::wire::ClientInfo],
	editor: Option<u64>,
	now: u64,
) -> Vec<Other> {
	use crate::daemon::wire::ClientKind;

	let mut others: Vec<Other> = Vec::new();
	for c in peers.iter().filter(|c| c.kind == ClientKind::Remote) {
		let chain = c.identity.to_string();
		let editing = editor == Some(c.conn);
		if let Some(seen) = others.iter_mut().find(|o| o.chain == chain) {
			seen.windows += 1;
			seen.editing |= editing;
			continue;
		}
		let name = c
			.identity
			.hops
			.first()
			.map_or_default(|h| peer_name(&h.principal));
		let age = i64::try_from(now.saturating_sub(c.since) / 1000).unwrap_or(i64::MAX);
		let since = stencil_time::ago(age, 0, stencil_time::Format::PROSE);
		others.push(Other { conn: c.conn, name, chain, since, windows: 1, editing });
	}
	others
}

/// What a peer is called after the principal of its first hop
/// (`SHA256:… me@laptop`): the key's comment when it has one, else the
/// fingerprint shortened (`SHA256:AbCd…wXyZ`).
fn peer_name(principal: &str) -> String {
	let principal = principal.trim();
	match principal.split_once(char::is_whitespace) {
		Some((_, comment)) => comment.trim().to_owned(),
		None => short_prints(principal),
	}
}

/// `text` with every `SHA256:` fingerprint in it shortened to its first and
/// last four characters (`SHA256:AbCd…wXyZ`): full prints stay in tooltips.
fn short_prints(text: &str) -> String {
	const TAG: &str = "SHA256:";
	text
		.split(' ')
		.map(|word| match word.strip_prefix(TAG) {
			Some(print) if print.chars().count() > 12 => {
				let head: String = print.chars().take(4).collect();
				let tail: String = print.chars().skip(print.chars().count() - 4).collect();
				format!("{TAG}{head}…{tail}")
			},
			_ => word.to_owned(),
		})
		.collect::<Vec<_>>()
		.join(" ")
}

/// `name`'s initial for an avatar (`?` without a letter or digit): the peer
/// stack's, the host popover's, the phone shell's.
pub(super) fn initial(name: &str) -> String {
	name
		.chars()
		.find(|c| c.is_alphanumeric())
		.map_or_else(|| String::from("?"), |c| c.to_uppercase().collect())
}

/// Most initials a peer stack shows before `+N`.
const STACK: usize = 3;

/// Shows the signed-in account, then the others attached to the current
/// session's host ([`others`]), as the peer stack (hidden when there is
/// neither).
fn sync_stack(app: &mut Tern) {
	let me = account::signed_in_as(app).map(str::to_owned);
	let pictured = app.picture.shown();
	let next = others(app, app.session.current_host());
	if app
		.hosts
		.stacked
		.as_ref()
		.is_some_and(|(m, p, o)| *m == me && *p == pictured && *o == next)
	{
		return;
	}
	let names: Vec<&str> = next.iter().map(|o| o.name.as_str()).collect();
	let title = match (&me, names.is_empty()) {
		(Some(me), true) => format!("Signed in to Stencil as {me}"),
		(Some(me), false) => {
			format!("Signed in to Stencil as {me} · Also attached to this host: {}", names.join(", "))
		},
		(None, _) => format!("Also attached to this host: {}", names.join(", ")),
	};
	let ui = &mut app.ui;
	let stack = app.hosts.bar_peers;
	ui.clear_children(stack);
	ui.set_attr(stack, "hidden", me.is_none() && next.is_empty());
	ui.set_attr(stack, "title", title.clone());
	ui.set_attr(stack, "aria-label", title);
	if let Some(me) = &me {
		let av =
			ui!(ui, stack => <span class="tn-peer-av tn-me" aria-hidden="true">{initial(me)}</span>)
				.root;
		app.picture.paint(ui, av);
		// Shown only where the stack has a row of its own (rail's column).
		ui!(ui, stack => <span class="tn-peers-nm" aria-hidden="true">{me.clone()}</span>);
	}
	for other in next.iter().take(STACK) {
		let av = ui!(ui, stack => <span class="tn-peer-av" aria-hidden="true">{initial(&other.name)}</span>).root;
		ui.add_class(av, &tint(other.conn));
	}
	if next.len() > STACK {
		let more = format!("+{}", next.len() - STACK);
		ui!(ui, stack => <span class="tn-peer-more" aria-hidden="true">{more}</span>);
	}
	app.hosts.stacked = Some((me, pictured, next));
}

/// The popover's account section while signed in: who, Go to Stencil (the
/// account's page at the issuer), Settings… and Sign out.
fn render_account(ui: &mut stencil_ui::Ui<Tern>, picture: &Picture, card: NodeId, me: &str) {
	let (host, url) = account::profile();
	let r = ui!(ui, card =>
		<div class="tn-hp-me">
			<div class="tn-hp-acct">
				<span ref=av class="tn-peer-av tn-me" aria-hidden="true">{initial(me)}</span>
				<span class="tn-hp-pid">
					<span class="tn-hp-who">{me.to_owned()}</span>
					<span class="tn-hp-where">{format!("Stencil account · {host}")}</span>
				</span>
			</div>
			<div ref=acts class="tn-hp-acts"/>
		</div>
	);
	picture.paint(ui, r.av);
	let go = action(ui, r.acts, Icon::Open, "Go to Stencil", &[], move |app| {
		close_popover(app);
		app.system.open_url(url.clone());
	});
	ui.set_attr(go, "title", format!("Opens your account on {host}"));
	action(ui, r.acts, Icon::Sliders, "Settings…", &Command::Preferences.keys(), |app| {
		close_popover(app);
		Command::Preferences.run(app);
	});
	let out = action(ui, r.acts, Icon::LogOut, "Sign out", &[], |app| {
		close_popover(app);
		account::sign_out(app);
	});
	ui.add_class(out, "danger");
}

/// The popover's presence section: who else is attached to its host.
fn render_others(ui: &mut stencil_ui::Ui<Tern>, card: NodeId, others: Vec<Other>) {
	if others.is_empty() {
		return;
	}
	ui!(ui, card => <div class="tn-hp-sec" title="Clients attached to this host from other machines, each named by the SSH key or Tailscale login it signed in with">"Also attached here"</div>);
	let list = ui!(ui, card => <ul class="tn-hp-peers" aria-label="Also attached"/>).root;
	for other in others {
		let mut when = other.since.clone();
		if other.windows > 1 {
			when = format!("{} windows · {when}", other.windows);
		}
		if other.editing {
			when = format!("{when} · changed tabs");
		}
		let row = ui!(ui, list =>
			<li class="tn-hp-peer" title={other.chain.clone()}>
				<span ref=av class="tn-peer-av" aria-hidden="true">{initial(&other.name)}</span>
				<span class="tn-hp-pid">
					<span class="tn-hp-who">{other.name.clone()}</span>
					<span class="tn-hp-where">{short_prints(&other.chain)}</span>
				</span>
				<span class="tn-hp-since">{when}</span>
			</li>
		);
		ui.add_class(row.av, &tint(other.conn));
	}
}

/// The avatar tint class of connection `conn` (`c0`–`c5`). A class
/// attribute from an expression stays one token, so the tint is added on
/// its own.
fn tint(conn: u64) -> String {
	format!("c{}", conn % 6)
}

// ---------------------------------------------------------------- popover

/// Opens the current host's popover, or closes it.
fn toggle_popover(app: &mut Tern) {
	if app.hosts.popover.is_some() {
		close_popover(app);
		return;
	}
	let host = app.session.current_host();
	let button = anchor(app);
	let at = app.ui.rect(button);
	open_popover(app, host, at.x, at.y + at.h + 6.0);
	// The button keeps its open look while its popover shows.
	app.ui.set_attr(button, "aria-expanded", "true");
}

/// Opens host `host`'s popover with its top-left at viewport (`x`, `y`).
pub fn open_popover(app: &mut Tern, host: HostId, x: f32, y: f32) {
	let prev = app
		.hosts
		.popover
		.map_or_else(|| app.ui.focused(), |_| app.hosts.prev);
	close_popover(app);
	app.hosts.prev = prev;
	super::menus::close(app);
	let body = app.ui.body();
	let ui = &mut app.ui;
	let back = ui!(ui, body =>
		<div class="tn-hp-back" on:pointerdown={|app: &mut Tern, ev| {
			if app.hosts.popover.is_some_and(|(back, _)| ev.target == back) {
				close_popover(app);
			}
		}}>
			<div class="tn-hp" role="dialog" aria-label="Host" on:keydown={popover_key}/>
		</div>
	)
	.root;
	app.hosts.popover = Some((back, host));
	render_popover(app);
	let Some(card) = app.ui.children(back).first().copied() else {
		return;
	};
	stencil_kit::focus::contain(&mut app.ui, card);
	let r = app.ui.rect(card);
	let (vw, vh) = (app.ui.viewport.w, app.ui.viewport.h);
	let left = x.min(vw - r.w - EDGE).max(EDGE);
	let top = y.min(vh - r.h - EDGE).max(EDGE);
	// The card follows the font size: its px are at its zoom.
	let zoom = app.ui.zoom_of(card);
	app.ui.set_style(
		card,
		InlineStyle::new()
			.with(P::Left, zoom.local(left))
			.with(P::Top, zoom.local(top)),
	);
	let first = app
		.ui
		.query_all(".tn-hp .tn-hp-act")
		.ok()
		.and_then(|n| n.first().copied());
	if let Some(first) = first {
		app.ui.focus(first);
	}
}

/// Closes the host popover.
pub fn close_popover(app: &mut Tern) {
	app.hosts.card = None;
	if let Some((back, _)) = app.hosts.popover.take()
		&& app.ui.contains(back)
	{
		app.ui.remove(back);
		for button in [app.hosts.bar, app.hosts.bar_peers] {
			app.ui.set_attr(button, "aria-expanded", "false");
		}
		let prev = app.hosts.prev.take();
		super::stage::return_focus(app, prev);
	}
}

/// Whether the host popover shows (automation).
pub const fn popover_open(app: &Tern) -> bool {
	app.hosts.popover.is_some()
}

/// Esc closes the popover; ↑↓ (Home/End) move between its actions.
fn popover_key(app: &mut Tern, ev: &mut Event) {
	if ev.key == Some(Key::Escape) {
		close_popover(app);
		ev.prevent();
		ev.stop();
		return;
	}
	if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	let acts = app.ui.query_all(".tn-hp .tn-hp-act").unwrap_or_default();
	let Some(last) = acts.len().checked_sub(1) else {
		return;
	};
	let at = acts
		.iter()
		.position(|&a| a == ev.target)
		.unwrap_or_else(|| if ev.key == Some(Key::Down) { last } else { 0 });
	let Some(to) = stencil_kit::list_jump(ev, at, acts.len(), stencil_kit::ListboxQuery::Empty)
	else {
		return;
	};
	stencil_kit::focus::focus(&mut app.ui, acts[to]);
	ev.prevent();
	ev.stop();
}

/// Fills the popover for its host: the account, head and identity chain
/// (while the host is named), the others attached, actions. Rebuilds only
/// when its [`Card`] changed; otherwise just refreshes the state line.
fn render_popover(app: &mut Tern) {
	let Some((back, id)) = app.hosts.popover else {
		return;
	};
	let Some(card) = app.ui.children(back).first().copied() else {
		return;
	};
	let Some(host) = app.session.host(id) else {
		return;
	};
	let next = Card {
		name:     host.name.clone(),
		state:    host.state.clone(),
		address:  host.address().to_owned(),
		chain:    host.identity.clone(),
		local:    host.is_local(),
		named:    app.session.named(host),
		current:  app.session.current_host() == id,
		me:       account::signed_in_as(app).map(str::to_owned),
		pictured: app.picture.shown(),
		here:     others(app, id),
	};
	let line = next.named.then(|| {
		let mut line = next.state.describe();
		if let Some(ms) = host_rtt(app, id).filter(|_| next.state == HostState::Connected) {
			line = format!("{line} · {ms} ms");
		}
		if !next.address.is_empty() {
			line = format!("{line} · {}", next.address);
		}
		line
	});
	if let Some((shown, text)) = &app.hosts.card
		&& *shown == next
	{
		if let (Some(text), Some(line)) = (*text, &line) {
			app.ui.set_text(text, line);
		}
		return;
	}
	let Card { name, state, local, named, current, me, here, .. } = next.clone();
	let ui = &mut app.ui;
	// The action row holding the keys, by place: the rebuilt card gives
	// them to the row there, so they never fall out of the popover.
	let held = ui.focused().and_then(|f| {
		let rows = ui.query_all(".tn-hp .tn-hp-act").ok()?;
		rows.iter().position(|&row| row == f)
	});
	ui.clear_children(card);
	let label = if named {
		format!("Host {name}")
	} else {
		String::from(hosts::THIS_MACHINE_LABEL)
	};
	ui.set_attr(card, "aria-label", label);
	if let Some(me) = &me {
		render_account(ui, &app.picture, card, me);
	}
	let text = line.map(|line| render_host(ui, card, &next, &line));
	app.hosts.card = Some((next, text));
	render_others(ui, card, here);
	let acts = ui!(ui, card => <div class="tn-hp-acts"/>).root;
	if let HostState::Failed(error) = &state
		&& !error.is_empty()
	{
		ui!(ui, card => <div class="tn-hp-err">{error.clone()}</div>);
	}
	#[cfg(not(target_arch = "wasm32"))]
	if state.retryable() {
		action(ui, acts, Icon::Rewind, "Retry", &[], move |app| {
			app.session.retry_host(id);
			app.render();
		});
	}
	if named {
		let new = format!("New session on {name}");
		action(ui, acts, Icon::Plus, &new, &[], move |app| {
			close_popover(app);
			app.session.new_space_on(id, None);
			app.render();
		});
	}
	if !current {
		let show = format!("Show {name}");
		action(ui, acts, Icon::Layers, &show, &[], move |app| {
			close_popover(app);
			app.session.switch_host(id);
			app.render();
		});
	}
	action(ui, acts, Icon::Server, "Switch host…", &Command::SwitchHost.keys(), |app| {
		close_popover(app);
		Command::SwitchHost.run(app);
	});
	if !local {
		let r = action(ui, acts, Icon::X, "Disconnect", &[], move |app| {
			close_popover(app);
			disconnect(app, id);
		});
		ui.add_class(r, "danger");
	}
	if let Some(at) = held {
		let rows = ui.children(acts);
		let row = rows.get(at.min(rows.len().saturating_sub(1))).copied();
		if let Some(row) = row {
			ui.focus(row);
		}
	}
}

/// The popover's host section: its head (icon, name, connection dot and
/// state line `line`), then who acts there. Returns the state line's text
/// node.
fn render_host(ui: &mut stencil_ui::Ui<Tern>, card: NodeId, host: &Card, line: &str) -> NodeId {
	let head = ui!(ui, card =>
		<div class="tn-hp-head">
			<span class="tn-hp-ic" aria-hidden="true"/>
			<div class="tn-hp-id">
				<div class="tn-hp-name">{host.name.clone()}</div>
				<div ref=line class="tn-hp-state"><span ref=dot aria-hidden="true"/></div>
			</div>
		</div>
	);
	set_dot(ui, head.dot, &host.state);
	let ic = ui.children(head.root).first().copied().unwrap_or(head.root);
	Component::<Tern>::mount(
		if host.local {
			Icon::Laptop
		} else {
			Icon::Server
		},
		ui,
		ic,
	);
	let text = ui.append_text(head.line, line);
	ui!(ui, card => <div class="tn-hp-sec">"Signed in as"</div>);
	match &host.chain {
		Some(chain) => {
			let list = ui!(ui, card => <ol class="tn-hp-chain" aria-label="Identity chain"/>).root;
			for hop in &chain.hops {
				let method = hop.method.to_string();
				let r = ui!(ui, list =>
					<li class="tn-hp-hop">
						<span class="tn-hp-who">{hop.principal.clone()}</span>
						<span class="tn-hp-how">{method}</span>
						<span ref=rest class="tn-hp-where"/>
					</li>
				);
				let from = if hop.from.is_empty() {
					String::new()
				} else {
					format!("from {} ", hop.from)
				};
				ui.append_text(r.rest, &format!("{from}→ {}@{}", hop.user, hop.host));
			}
			let whoami = ui!(ui, card =>
				<div class="tn-hp-whoami" title="What `tern whoami` prints in its panes"/>
			)
			.root;
			whoami_facts(ui, whoami, chain);
		},
		None => {
			ui!(ui, card => <div class="tn-hp-none">"Known once connected"</div>);
		},
	}
	text
}

/// Fills `host` with what `tern whoami` prints for `chain` ([`Identity`]'s
/// `Display`), a span per fact: who, how, from where, as whom, and the arrow
/// to the next hop. The line then breaks between facts and never inside one
/// (`.tn-hp-whoami > span`).
fn whoami_facts(ui: &mut stencil_ui::Ui<Tern>, host: NodeId, chain: &Identity) {
	let mut facts: Vec<String> = Vec::new();
	for (nth, hop) in chain.hops.iter().enumerate() {
		if nth > 0 {
			facts.push(String::from("→"));
		}
		match hop.method {
			Method::Local => facts.push(hop.to_string()),
			method => facts.extend([
				hop.principal.clone(),
				format!("via {method}"),
				format!("from {}", hop.from),
				format!("as {}@{}", hop.user, hop.host),
			]),
		}
	}
	debug_assert_eq!(
		facts.join(" "),
		chain.to_string(),
		"the facts spell what `tern whoami` prints"
	);
	for (nth, fact) in facts.into_iter().enumerate() {
		if nth > 0 {
			ui.append_text(host, " ");
		}
		ui!(ui, host => <span>{fact}</span>);
	}
}

/// One popover action row: icon, label, keycaps; returns the row.
fn action(
	ui: &mut stencil_ui::Ui<Tern>,
	host: NodeId,
	icon: Icon,
	label: &str,
	keys: &[&str],
	run: impl Fn(&mut Tern) + 'static,
) -> NodeId {
	let title = if keys.is_empty() {
		label.to_owned()
	} else {
		format!("{label}  {}", keys.concat())
	};
	let r = ui!(ui, host =>
		<button class="tn-hp-act" title={title} on:click={move |app: &mut Tern, _| run(app)}>
			<span ref=ic class="tn-hp-act-ic" aria-hidden="true"/>
			<span class="lbl">{label.to_owned()}</span>
		</button>
	);
	Component::<Tern>::mount(icon, ui, r.ic);
	if !keys.is_empty() {
		ui!(ui, r.root => <span class="tn-keys"><Kbds keys={keys}/></span>);
	}
	r.root
}

/// Host `id`'s round-trip time in whole ms, while connected.
fn host_rtt(app: &Tern, id: HostId) -> Option<u128> {
	let pane = app
		.session
		.panes
		.iter()
		.find(|p| crate::session::hosts::host_of(p.id) == id)?;
	app.session.pane_rtt(pane.id).map(|d| d.as_millis())
}

/// Disconnects from host `id` and says so; a cloud machine's host asks
/// first, since disconnecting releases the machine ([`super::cloud`]).
pub fn disconnect(app: &mut Tern, id: HostId) {
	let Some(name) = app
		.session
		.host(id)
		.filter(|h| !h.is_local())
		.map(|h| h.name.clone())
	else {
		return;
	};
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	if let Some(machine) = super::cloud::machine_of(app, id).map(|m| m.sandbox.clone()) {
		super::ask::discard(app, id, machine, &name);
		return;
	}
	#[cfg(not(target_arch = "wasm32"))]
	app.session.disconnect_host(id);
	stencil_kit::toast(
		&mut app.ui,
		&format!("Disconnected from {name}"),
		"Its sessions keep running there",
	);
	app.render();
}

// ------------------------------------------------------------ the palette

/// Opens the palette's Hosts scope to `pick` a host.
pub fn open_pick(app: &mut Tern, pick: Pick) {
	palette::open(app);
	app.hosts.pick = pick;
	app.hosts.saved = if pick == Pick::Forget {
		unconnected(app)
	} else {
		Vec::new()
	};
	palette::set_scope(app, palette::Scope::Hosts);
}

/// Runs the palette's pick on host `id`.
///
/// Switching to a host that failed to connect and has no session in the
/// window connects to it again (its sessions show once it attaches): its row
/// is the way back to a host whose first connection failed, which has no
/// session to open its host menu (and Retry) from.
pub fn pick(app: &mut Tern, id: HostId) {
	#[cfg(not(target_arch = "wasm32"))]
	if app.hosts.pick == Pick::Switch
		&& app
			.session
			.host(id)
			.is_some_and(|h| matches!(h.state, HostState::Failed(_)))
		&& app.session.host_spaces(id).is_empty()
	{
		app.session.retry_host(id);
		app.render();
		return;
	}
	match app.hosts.pick {
		Pick::Switch => app.session.switch_host(id),
		Pick::NewSession => {
			app.session.new_space_on(id, None);
		},
		Pick::Disconnect => return disconnect(app, id),
		// Its rows are saved hosts ([`pick_saved`]).
		Pick::Forget => {},
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Pick::Update => {
			app.hosts.pick = Pick::Switch;
			return update::start(app, id);
		},
		#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
		Pick::Update => {},
	}
	app.hosts.pick = Pick::Switch;
	app.render();
}

/// Runs the palette's [`Pick::Forget`] on saved host `n` of
/// [`Hosts::saved`].
pub fn pick_saved(app: &mut Tern, n: usize) {
	let saved = app.hosts.saved.get(n).cloned();
	app.hosts.pick = Pick::Switch;
	#[cfg(not(target_arch = "wasm32"))]
	if let Some(crate::daemon::remote::SavedHost { spec, name }) = saved {
		let name = name.unwrap_or_else(|| spec.name());
		forget_saved(app, &spec, &name);
	}
	#[cfg(target_arch = "wasm32")]
	let _ = saved;
	app.render();
}

/// The saved hosts not in the window now (none in a session that saves no
/// hosts).
fn unconnected(app: &Tern) -> Vec<crate::daemon::remote::SavedHost> {
	if app.session.is_ephemeral() {
		return Vec::new();
	}
	let mut saved = crate::daemon::remote::hosts();
	saved.retain(|h| {
		let address = h.spec.to_string();
		!app
			.session
			.hosts()
			.iter()
			.any(|shown| shown.address() == address)
	});
	saved
}

/// Forget…: asks first, saying exactly what goes, then takes host `spec`
/// (shown as `name`) out of the saved hosts and un-pins its key; one in the
/// window is disconnected too. An Undo toast pins the key again and saves
/// the host under its name, where it was in the list.
///
/// The way to remove a host that is saved but not connected: Settings ›
/// Hosts' saved rows and the palette's Forget saved host… call it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn forget_saved(app: &mut Tern, spec: &crate::daemon::remote::HostSpec, name: &str) {
	use stencil_system::{DialogResult, MessageBox, MessageKind};
	let address = spec.to_string();
	let who = if name == address {
		address
	} else {
		format!("{name} ({address})")
	};
	let question = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Forget host?")),
		message:  format!("Forget {name}?"),
		detail:   Some(format!(
			"Removes {who} from your saved hosts and un-pins its host key. What runs on {name} keeps \
			 running; add the host again to see it."
		)),
		buttons:  vec![String::from("Forget"), String::from("Cancel")],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	};
	let (spec, name) = (spec.clone(), name.to_owned());
	app.system
		.message_box_then(question, move |app: &mut Tern, result| {
			if matches!(result, DialogResult::Message { button: 0, .. }) {
				forget_now(app, &spec, &name);
			}
		});
	app.render();
}

/// Forgets host `spec`, shown as `name` ([`forget_saved`], once confirmed).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn forget_now(app: &mut Tern, spec: &crate::daemon::remote::HostSpec, name: &str) {
	use crate::daemon::remote;
	let address = spec.to_string();
	let saved = if app.session.is_ephemeral() {
		Vec::new()
	} else {
		remote::hosts()
	};
	let found = saved.iter().enumerate().find(|(_, h)| &h.spec == spec);
	let at = found.map(|(at, _)| at);
	let stored = found.and_then(|(_, h)| h.name.clone());
	let shown = app
		.session
		.hosts()
		.iter()
		.find(|h| h.address() == address)
		.map(|h| h.id);
	match shown {
		Some(id) => app.session.disconnect_host(id),
		// A session that saves no hosts has none to forget.
		None if app.session.is_ephemeral() => return,
		None => {
			if let Err(error) = remote::remove_host(spec) {
				stencil_kit::toast_level(
					&mut app.ui,
					stencil_kit::ToastLevel::Error,
					&format!("Could not forget {name}"),
					&error.to_string(),
				);
				return;
			}
		},
	}
	let pins = unpin(app, spec);
	stencil_kit::prefs::refresh(app);
	app.render();
	let (spec, name) = (spec.clone(), name.to_owned());
	super::phone_sheet::undo_toast(app, &format!("Forgot {name}"), move |app| {
		if let Some(known) = known_hosts(app) {
			for (authority, fingerprint) in &pins {
				if let Err(error) = known.trust(authority, fingerprint) {
					tracing::warn!(error = %error, "cannot pin host key again");
				}
			}
		}
		let again = match shown {
			Some(_) => app
				.session
				.add_host(&address)
				.map(|id| app.session.rename_host(id, &name)),
			None => remote::add_host(&spec)
				.and_then(|()| remote::rename_host(&spec, stored.as_deref()))
				.map_err(|error| error.to_string()),
		}
		.and_then(|()| {
			at.map_or(Ok(()), |at| remote::move_host(&spec, at))
				.map_err(|error| error.to_string())
		});
		if let Err(error) = again {
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				&format!("Could not add {name} again"),
				&error,
			);
		}
		stencil_kit::prefs::refresh(app);
		app.render();
	});
}

/// Tern's pinned host keys (none in a session that saves nothing).
#[cfg(not(target_arch = "wasm32"))]
fn known_hosts(app: &Tern) -> Option<stencil_net::pins::KnownHosts> {
	(!app.session.is_ephemeral())
		.then(crate::daemon::remote::known_hosts_path)
		.flatten()
		.map(stencil_net::pins::KnownHosts::at)
}

/// Un-pins the keys pinned for `spec`'s host (any port), unless another
/// saved host on that machine still goes by them; the pins removed, as
/// `(authority, fingerprint)`.
#[cfg(not(target_arch = "wasm32"))]
fn unpin(app: &mut Tern, spec: &crate::daemon::remote::HostSpec) -> Vec<(String, String)> {
	let Some(known) = known_hosts(app) else {
		return Vec::new();
	};
	if crate::daemon::remote::hosts()
		.iter()
		.any(|h| h.spec.host.eq_ignore_ascii_case(&spec.host))
	{
		return Vec::new();
	}
	let authority = spec.authority();
	let host = authority
		.rsplit_once(':')
		.map_or(authority.as_str(), |(host, _)| host);
	let pins = pins_of(&known, &[host]);
	for (authority, _) in &pins {
		if let Err(error) = known.forget(authority) {
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				"Could not forget the key",
				&error.to_string(),
			);
		}
	}
	pins
}

/// The pins of the host going by any of `names` (any port), and every other
/// way to it pinned to the same key (its relay endpoint id, its other
/// addresses), as `(authority, fingerprint)` in file order.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn pins_of(
	known: &stencil_net::pins::KnownHosts,
	names: &[&str],
) -> Vec<(String, String)> {
	let entries = known.entries();
	let keys: Vec<&str> = entries
		.iter()
		.filter(|(pinned, _)| {
			let at = pinned
				.rsplit_once(':')
				.map_or(pinned.as_str(), |(host, _)| host);
			names.iter().any(|name| at.eq_ignore_ascii_case(name))
		})
		.map(|(_, fingerprint)| fingerprint.as_str())
		.collect();
	entries
		.iter()
		.filter(|(_, fingerprint)| keys.contains(&fingerprint.as_str()))
		.cloned()
		.collect()
}

/// The sub-label of host `host` in the palette: its state, its sessions,
/// whether it is the current one.
pub fn describe(app: &Tern, host: &Host) -> String {
	let n = app.session.host_spaces(host.id).len();
	let sessions = if n == 1 {
		String::from("1 session")
	} else {
		format!("{n} sessions")
	};
	let current = if app.session.current_host() == host.id {
		" · current"
	} else {
		""
	};
	let state = match &host.state {
		HostState::Connected if host.is_local() => String::from(hosts::THIS_MACHINE_LABEL),
		state => state.describe(),
	};
	format!("{state} · {sessions}{current}")
}

// -------------------------------------------------------------- the dialog

/// Mounts the Add remote host wizard into a kit dialog; on the phone, into
/// a sheet titled `title`.
fn mount_dialog(app: &mut Tern, title: &str) {
	if super::phone::on(app) {
		mount_sheet(app, title);
		return;
	}
	let nodes = std::rc::Rc::new(std::cell::RefCell::new(None));
	let built = std::rc::Rc::clone(&nodes);
	let body = app.ui.body();
	let handle = stencil_kit::Dialog::new("Add remote host")
		.no_cancel()
		.dismiss_on_backdrop()
		.on_close(cancel_dialog)
		.on_escape(|app: &mut Tern| {
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			if setup::showing(app) {
				setup::back(app);
				return true;
			}
			false
		})
		.body(move |ui, body| {
			let add = Command::AddRemoteHost.keys();
			let r = ui!(ui, body =>
			<div ref=card class="tn-hd" on:keydown={dialog_key}>
				<div ref=address class="tn-hd-step">
					<div class="tn-hd-head">
						<span class="tn-hd-ic" aria-hidden="true"><i:server/></span>
						<div>
							<div class="tn-hd-t">"Add remote host"</div>
							<div class="tn-hd-s">"A machine you can ssh into, which Tern sets up, or one running " <code>"tern remote serve"</code> "."</div>
						</div>
					</div>
					<div ref=host_row class="tn-hd-field-slot"/>
					<div ref=user_row class="tn-hd-field-slot"/>
					<div class="tn-hd-sec">"On your tailnet"</div>
					<div ref=peers class="tn-hd-peers" role="listbox" aria-label="Discovered hosts"/>
					<div ref=ssh_head class="tn-hd-sec" hidden>"In your SSH config"</div>
					<div ref=ssh_list class="tn-hd-peers ssh" role="listbox" aria-label="Hosts in your SSH config" hidden/>
					<div ref=error class="tn-hd-err" hidden/>
					<div class="tn-hd-foot">
						<span class="tn-hd-keys"><Kbds keys={&add}/></span>
						<button ref=scan class="btn sm quiet" on:click={|app: &mut Tern, _| scan_code(app)}><i:scan-qr/>"Scan code"</button>
						<span class="grow"/>
						<button class="btn sm quiet" on:click={|app: &mut Tern, _| cancel_dialog(app)}>"Cancel"<Kbd key="esc"/></button>
						<button ref=retry class="btn sm quiet" hidden on:click={|app: &mut Tern, _| submit(app)}>"Retry"</button>
						<button ref=connect class="btn sm" on:click={|app: &mut Tern, _| press_primary(app)}><span ref=clabel>"Connect"</span><Kbd key="↵"/></button>
					</div>
				</div>
				<div ref=verify class="tn-hd-step" hidden>
					<div class="tn-hd-head">
						<span class="tn-hd-ic warn" aria-hidden="true"><i:key/></span>
						<div>
							<div ref=vtitle class="tn-hd-t"/>
							<div class="tn-hd-s">"First connection. Compare this fingerprint with the one " <code>"tern remote serve"</code> " printed on that machine. Tern remembers it and refuses a different key later."</div>
						</div>
					</div>
					<div ref=print class="tn-hd-print"/>
					<div class="tn-hd-foot">
						<span class="grow"/>
						<button class="btn sm quiet" on:click={|app: &mut Tern, _| cancel_dialog(app)}>"Cancel"<Kbd key="esc"/></button>
						<button class="btn sm" on:click={|app: &mut Tern, _| trust(app)}>"Trust and connect"<Kbd key="↵"/></button>
					</div>
				</div>
			</div>
			);
			let host_row = stencil_kit::form::stack(ui, r.host_row, "Host");
			let host = Component::mount(stencil_kit::TextField::<Tern>::default()
				.label("Host address")
				.placeholder("ssh host, hostname or IP[:port], or endpoint id")
				.on_input(|app, _| sync_primary(app)), ui, host_row.control).input;
			let user_row = stencil_kit::form::stack(ui, r.user_row, "Act as");
			let user = Component::mount(stencil_kit::TextField::<Tern>::default()
				.label("User to act as").placeholder("your user there"), ui, user_row.control).input;
			ui.set_attr(r.scan, "hidden", !stencil_platform::camera::SUPPORTED);
			*built.borrow_mut() = Some((Dialog {
		address: r.address,
		host,
		user,
		peers: r.peers,
		ssh_head: r.ssh_head,
		ssh_list: r.ssh_list,
		error: r.error,
		connect: r.connect,
		clabel: r.clabel,
		retry: r.retry,
		verify: r.verify,
		vtitle: r.vtitle,
		print: r.print,
		..Dialog::default()
	}, r.card));
		})
		.open(&mut app.ui, body);
	app.ui.set_attr(handle.layer, "id", "hostdlg");
	app.ui.add_class(handle.layer, "tn-host-layer");
	app.ui.add_class(handle.card, "tn-host-dialog");
	let (mut dialog, card) = nodes.borrow_mut().take().expect("dialog body built");
	dialog.handle = Some(handle);
	dialog.found = std::mem::take(&mut app.hosts.dialog.found);
	dialog.ssh = std::mem::take(&mut app.hosts.dialog.ssh);
	app.hosts.dialog = dialog;
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	setup::mount(app, card, None);
	// Setup's steps mount only where it runs.
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	let _ = card;
}

/// The phone's Add host sheet (titled `title`, at Large: its field takes
/// the keyboard): the field on top with the suggestions narrowing under it
/// as it is typed, the fingerprint in numbered blocks, the setup's steps,
/// and each step's pills in the sheet's foot. The dialog's state machine
/// drives it as it drives the kit dialog; closing the sheet cancels.
fn mount_sheet(app: &mut Tern, title: &str) {
	use super::phone_sheet::{self, Dismiss, Spec};

	let found = std::mem::take(&mut app.hosts.dialog.found);
	let ssh = std::mem::take(&mut app.hosts.dialog.ssh);
	let spec = Spec::new(title)
		.dismiss(Dismiss::Cancel)
		.large_only()
		.class("tn-hs")
		.on_close(|app: &mut Tern| {
			app.hosts.dialog.sheet = None;
			if dialog_open(app) {
				cancel_dialog(app);
			}
		});
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let r = ui!(ui, parts.page =>
			<div ref=card class="tn-hd tn-hs-card" on:keydown={dialog_key}>
				<div ref=address class="tn-hd-step">
					<div ref=host_row class="tn-hs-field"><i:server/></div>
					<div class="tn-hs-hint">"ssh host, hostname, IP[:port] or endpoint id"</div>
					<div ref=user_row class="tn-hs-field user"><i:user/></div>
					<div ref=error class="tn-hd-err" role="alert" hidden/>
					<div ref=ssh_head class="tn-hd-sec" hidden>"In your SSH config"</div>
					<div ref=ssh_list class="tn-hd-peers ssh" role="listbox" aria-label="Hosts in your SSH config" hidden/>
					<div class="tn-hd-sec">"On your tailnet"</div>
					<div ref=peers class="tn-hd-peers" role="listbox" aria-label="Discovered hosts"/>
				</div>
				<div ref=verify class="tn-hd-step" hidden>
					<div class="tn-hd-head">
						<span class="tn-hd-ic warn" aria-hidden="true"><i:key/></span>
						<div>
							<div ref=vtitle class="tn-hd-t"/>
							<div class="tn-hd-s">"First connection. Compare it with the one " <code>"tern remote serve"</code> " printed there. Tern remembers it and refuses a different key later."</div>
						</div>
					</div>
					<div class="tn-hs-fp">
						<div class="tn-hs-fp-h">
							<span class="tn-hs-fp-k">"SHA256"</span>
							<button class="tn-hs-copy tp-press tp-btn" on:click={|app: &mut Tern, _| copy_print(app)}><i:copy/>"Copy"</button>
						</div>
						<div ref=print class="tn-hs-blocks" role="list"/>
					</div>
					<div ref=doubt class="tn-hs-note"/>
				</div>
			</div>
		);
		let a = ui!(ui, parts.foot =>
			<div class="tn-hs-foot">
				<button ref=scan class="tn-hs-pill tp-press" on:click={|app: &mut Tern, _| scan_code(app)}><i:scan-qr/>"Scan code"</button>
				<button ref=retry class="tn-hs-pill tp-press" hidden on:click={|app: &mut Tern, _| submit(app)}><i:refresh/>"Retry"</button>
				<button ref=connect class="ps-primary tp-press" on:click={|app: &mut Tern, _| press_primary(app)}><span ref=clabel>"Connect"</span></button>
			</div>
		);
		let v = ui!(ui, parts.foot =>
			<div class="tn-hs-foot" hidden>
				<button class="tn-hs-pill tp-press" on:click={|app: &mut Tern, _| cancel_dialog(app)}>"Cancel"</button>
				<button ref=trust class="ps-primary tp-press" on:click={|app: &mut Tern, _| trust(app)}><i:shield/><span ref=tlabel>"Trust and connect"</span></button>
			</div>
		);
		let host = Component::mount(
			stencil_kit::TextField::<Tern>::default()
				.label("Host address")
				.placeholder("spark, devbox.local, 10.0.0.4:8376")
				.on_input(|app, _| {
					sync_primary(app);
					render_peers(app);
					render_ssh(app);
				}),
			ui,
			r.host_row,
		)
		.input;
		let user = Component::mount(
			stencil_kit::TextField::<Tern>::default()
				.label("User to act as")
				.placeholder("Act as: your user there"),
			ui,
			r.user_row,
		)
		.input;
		ui.set_attr(a.scan, "hidden", !stencil_platform::camera::SUPPORTED);
		app.hosts.dialog = Dialog {
			address: r.address,
			host,
			user,
			peers: r.peers,
			ssh_head: r.ssh_head,
			ssh_list: r.ssh_list,
			error: r.error,
			connect: a.connect,
			clabel: a.clabel,
			retry: a.retry,
			verify: r.verify,
			vtitle: r.vtitle,
			print: r.print,
			found,
			ssh,
			sheet: Some(Sheet {
				afoot:    a.root,
				vfoot:    v.root,
				trust:    v.trust,
				tlabel:   v.tlabel,
				doubt:    r.doubt,
				trusting: false,
			}),
			..Dialog::default()
		};
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		setup::mount(app, r.card, Some(parts.foot));
	});
}

/// Closes what shows the dialog: the kit dialog, or the phone sheet.
fn close_shown(app: &mut Tern) {
	if let Some(handle) = app.hosts.dialog.handle.take() {
		handle.close(&mut app.ui);
	}
	if app.hosts.dialog.sheet.take().is_some() {
		super::phone_sheet::close(app);
	}
}

/// The fingerprint's Copy: the whole `SHA256:…` to the clipboard.
fn copy_print(app: &mut Tern) {
	let Some(HostState::Verify(print)) = app
		.hosts
		.dialog
		.pending
		.and_then(|id| app.session.host(id))
		.map(|h| h.state.clone())
	else {
		return;
	};
	app.ui.copy(print);
	stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Info, "Copied", "");
}

/// `fingerprint` (`SHA256:Vn8Rt2Lw…`) in the 4-character blocks the phone
/// compares it by, its algorithm prefix dropped (the last block may be
/// shorter).
pub fn fingerprint_blocks(fingerprint: &str) -> Vec<&str> {
	let digest = fingerprint
		.split_once(':')
		.map_or(fingerprint, |(_, digest)| digest);
	let mut blocks = Vec::with_capacity(digest.len().div_ceil(4));
	let mut rest = digest;
	while !rest.is_empty() {
		let end = rest.char_indices().nth(4).map_or(rest.len(), |(at, _)| at);
		let (block, tail) = rest.split_at(end);
		blocks.push(block);
		rest = tail;
	}
	blocks
}

/// Opens Add remote host with `address` filled in (and, in a window, looks
/// for peers on the tailnet and hosts in `~/.ssh/config`).
pub fn open_dialog(app: &mut Tern, address: &str) {
	open_titled(app, address, "Add host");
}

/// Opens the dialog on host `id`'s key to verify (the phone's Hosts list
/// Verify): the fingerprint in blocks, Cancel and Trust and connect.
pub fn open_verify(app: &mut Tern, id: HostId) {
	let Some(host) = app.session.host(id) else {
		return;
	};
	let (address, title) = (host.address().to_owned(), format!("Verify {}", host.name));
	open_titled(app, &address, &title);
	follow(app, id);
}

/// Opens the dialog with `~/.ssh/config` host `alias` picked: its primary
/// button sets it up over SSH (the phone's Hosts list Set up).
pub fn open_setup(app: &mut Tern, alias: &str) {
	open_dialog(app, alias);
	app.hosts.dialog.ssh_pick = Some(alias.to_owned());
	render_ssh(app);
	sync_primary(app);
}

/// The others attached to host `host` from other machines, for the phone's
/// host page: who (the principal), their identity chain, and since when.
pub fn attached_here(app: &Tern, host: HostId) -> Vec<(String, String, String)> {
	others(app, host)
		.into_iter()
		.map(|o| (o.name, o.chain, o.since))
		.collect()
}

/// Opens the dialog titled `title` (the phone sheet's) with `address`.
fn open_titled(app: &mut Tern, address: &str, title: &str) {
	palette::close(app);
	close_popover(app);
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	setup::cancel(app);
	if !app.hosts.dialog.open {
		mount_dialog(app, title);
	}
	let d = &mut app.hosts.dialog;
	d.pending = None;
	d.shown = None;
	d.ssh_pick = None;
	d.open = true;
	let (host, user) = (d.host, d.user);
	app.ui.set_input_value(host, address);
	app.ui.set_input_value(user, "");
	#[cfg(not(target_arch = "wasm32"))]
	if !app.session.is_ephemeral() {
		discover(app);
	}
	#[cfg(any(target_os = "ios", target_os = "android"))]
	show_device_key(app);
	render_peers(app);
	render_ssh(app);
	sync_dialog(app);
	app.ui.focus(host);
}

/// iOS: shows this device's public key (the line the host's
/// `authorized_keys` needs) under the address fields, with a Copy button;
/// built the first time the dialog opens.
#[cfg(any(target_os = "ios", target_os = "android"))]
fn show_device_key(app: &mut Tern) {
	if app.hosts.dialog.device.is_some() {
		return;
	}
	let key = match crate::device::key(&stencil_secrets::secrets()) {
		Ok(key) => key,
		Err(error) => {
			tracing::warn!(error = %error, "cannot load device key");
			return;
		},
	};
	let line = crate::device::public_line(&key);
	let (address, user) = (app.hosts.dialog.address, app.hosts.dialog.user);
	let ui = &mut app.ui;
	let copied = line.clone();
	let r = ui!(ui, address =>
		<div class="tn-hd-dev">
			<span class="tn-hd-l">"This device"</span>
			<code class="tn-hd-key" title={line.clone()}>{line}</code>
			<button class="btn sm quiet" on:click={move |app: &mut Tern, _| {
				app.ui.copy(copied.clone());
				stencil_kit::toast_level(
					&mut app.ui,
					stencil_kit::ToastLevel::Info,
					"Copied this device's key",
					"Add it to ~/.ssh/authorized_keys on the host",
				);
			}}>"Copy"</button>
		</div>
	);
	// Right after the "Act as" field.
	let next = ui.closest(user, ".tn-hd-field-slot").and_then(|field| {
		let rows = ui.children(address);
		let at = rows.iter().position(|&row| row == field)?;
		rows.get(at + 1).copied()
	});
	ui.insert_before(address, r.root, next);
	app.hosts.dialog.device = Some(r.root);
}

/// Scan code: closes the dialog for the scanner, which pairs with the host
/// whose "Connect from mobile" code it reads.
fn scan_code(app: &mut Tern) {
	cancel_dialog(app);
	#[cfg(not(target_arch = "wasm32"))]
	super::scan::open(app);
}

/// Whether the dialog shows.
pub const fn dialog_open(app: &Tern) -> bool {
	app.hosts.dialog.open
}

/// Lists the hosts in `~/.ssh/config`, then looks for peers, on a worker
/// thread (`poll` takes them).
#[cfg(not(target_arch = "wasm32"))]
fn discover(app: &mut Tern) {
	let (tx, rx) = flume::unbounded();
	let wake = app.source_wake(super::woken::Source::Hosts);
	let spawned =
		stencil_thread::Builder::new("tern-discover", stencil_thread::Qos::User).spawn(move || {
			let _span = tracing::debug_span!("host_discovery").entered();
			tracing::debug!("host discovery started");
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			let ssh = stencil_net::proof::ssh_config::ssh_hosts(&crate::session::home_dir());
			#[cfg(any(target_os = "ios", target_os = "android"))]
			let ssh = Vec::new();
			let _ = tx.send(Found::Ssh(ssh));
			wake.wake();
			let peers = crate::daemon::remote::discover()
				.into_iter()
				.map(|p| {
					let detail = match &p.source {
						crate::daemon::remote::PeerSource::Configured => String::from("configured"),
						crate::daemon::remote::PeerSource::Tailscale { os, login, online } => {
							let seen = if *online { "" } else { " · offline" };
							format!("tailnet · {os} · {login}{seen}")
						},
					};
					Peer { name: p.name, address: p.spec.to_string(), detail }
				})
				.collect();
			let _ = tx.send(Found::Peers(peers));
			wake.wake();
		});
	match spawned {
		Ok(_) => app.hosts.dialog.discover = Some(rx),
		Err(error) => tracing::warn!(error = %error, "cannot spawn host discovery worker"),
	}
}

/// Takes what discovery found and the running setup's news (called on
/// wakes).
#[cfg(not(target_arch = "wasm32"))]
pub fn poll(app: &mut Tern) {
	while let Some(rx) = &app.hosts.dialog.discover
		&& let Ok(found) = rx.try_recv()
	{
		match found {
			Found::Ssh(hosts) => set_ssh_hosts(app, hosts),
			Found::Peers(peers) => set_peers(app, peers),
		}
	}
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	{
		setup::poll(app);
		update::poll(app);
	}
}

/// Lists `hosts` (`~/.ssh/config` aliases) in the dialog, but those added
/// already.
pub fn set_ssh_hosts(app: &mut Tern, hosts: Vec<String>) {
	app.hosts.dialog.ssh = hosts;
	render_ssh(app);
	// The phone's Hosts page lists them too.
	if super::phone::on(app) && super::prefs::is_open(app) {
		stencil_kit::prefs::refresh(app);
	}
}

/// The hosts in `~/.ssh/config` not added yet (the phone's Hosts page
/// offers to set them up); looks for them once in a window when none are
/// known.
pub fn ssh_suggestions(app: &mut Tern) -> Vec<String> {
	#[cfg(not(target_arch = "wasm32"))]
	if app.hosts.dialog.ssh.is_empty()
		&& app.hosts.dialog.discover.is_none()
		&& !app.hosts.dialog.open
		&& !app.hosts.dialog.looked
		&& !app.session.is_ephemeral()
	{
		app.hosts.dialog.looked = true;
		discover(app);
	}
	app.hosts
		.dialog
		.ssh
		.iter()
		.filter(|alias| !added(app, alias))
		.cloned()
		.collect()
}

/// Lists `peers` in the dialog.
pub fn set_peers(app: &mut Tern, peers: Vec<Peer>) {
	app.hosts.dialog.found = peers;
	#[cfg(not(target_arch = "wasm32"))]
	{
		app.hosts.dialog.discover = None;
	}
	render_peers(app);
}

/// Whether discovery still runs.
const fn discovering(app: &Tern) -> bool {
	#[cfg(not(target_arch = "wasm32"))]
	{
		app.hosts.dialog.discover.is_some()
	}
	#[cfg(target_arch = "wasm32")]
	{
		let _ = app;
		false
	}
}

/// Rebuilds the peers list: skeleton rows while looking, the peers, or a
/// calm empty line.
fn render_peers(app: &mut Tern) {
	if !dialog_open(app) {
		return;
	}
	let looking = discovering(app);
	let query = typed(app);
	let d = &app.hosts.dialog;
	let (list, all) = (d.peers, d.found.clone());
	let found: Vec<Peer> = all
		.iter()
		.filter(|p| narrows(&query, &p.name) || narrows(&query, &p.address))
		.cloned()
		.collect();
	let ui = &mut app.ui;
	ui.clear_children(list);
	if found.is_empty() && !all.is_empty() {
		ui!(ui, list => <div class="tn-hd-none">"No host on your tailnet by that name"</div>);
		return;
	}
	if found.is_empty() {
		if looking {
			for _ in 0..2 {
				ui!(ui, list => <div class="tn-hd-skel" aria-hidden="true"><span/><span/></div>);
			}
		} else {
			ui!(ui, list => <div class="tn-hd-none">"No Tern hosts on your tailnet. Type an address above."</div>);
		}
		return;
	}
	for (i, peer) in found.into_iter().enumerate() {
		let address = peer.address.clone();
		let title = format!("{} · {}", peer.address, peer.detail);
		// One Tab stop: ↑↓ move between the peers (`peer_key`).
		let tabindex = if i == 0 { "0" } else { "-1" };
		ui!(ui, list =>
			<button class="tn-hd-peer" role="option" aria-selected="false" title={title} tabindex={tabindex}
				on:click={move |app: &mut Tern, _| {
					let host = app.hosts.dialog.host;
					app.ui.set_input_value(host, &address);
					sync_primary(app);
					picked_on_phone(app);
					app.ui.focus(host);
				}}>
				<i:server/>
				<span class="nm">{peer.name}</span>
				<span class="sub">{peer.detail}</span>
			</button>
		);
	}
}

/// A suggestion was picked in the phone sheet: the lists narrow to it, with
/// a selection tick.
fn picked_on_phone(app: &mut Tern) {
	if app.hosts.dialog.sheet.is_none() {
		return;
	}
	super::touch::haptic(app, super::touch::Haptic::Selection);
	render_peers(app);
	render_ssh(app);
}

/// What the phone sheet's host field says, lowercased: the suggestions
/// narrow to it as it is typed (empty in the kit dialog, which lists all).
fn typed(app: &Tern) -> String {
	if app.hosts.dialog.sheet.is_none() {
		return String::new();
	}
	app.ui
		.input_value(app.hosts.dialog.host)
		.trim()
		.to_lowercase()
}

/// Whether a suggestion named `name` stays for `query` (lowercase): it
/// contains it.
fn narrows(query: &str, name: &str) -> bool {
	query.is_empty() || name.to_lowercase().contains(query)
}

/// Whether `alias` names a remote host added already: by its name, or the
/// host in its address.
fn added(app: &Tern, alias: &str) -> bool {
	app.session
		.hosts()
		.iter()
		.filter(|h| !h.is_local())
		.any(|h| {
			let address = h.address();
			let host = address.rsplit_once('@').map_or(address, |(_, host)| host);
			let host = host.rsplit_once(':').map_or(host, |(name, _)| name);
			h.name.eq_ignore_ascii_case(alias) || host.eq_ignore_ascii_case(alias)
		})
}

/// Rebuilds the `~/.ssh/config` hosts' list (those not added yet), hidden
/// with its heading while there are none. Picking one fills the host field
/// and makes the primary button Set up.
fn render_ssh(app: &mut Tern) {
	if !dialog_open(app) {
		return;
	}
	let query = typed(app);
	let hosts: Vec<String> = app
		.hosts
		.dialog
		.ssh
		.iter()
		.filter(|alias| !added(app, alias) && narrows(&query, alias))
		.cloned()
		.collect();
	// The phone sheet ticks the host the field names.
	let picked = app
		.hosts
		.dialog
		.sheet
		.is_some()
		.then(|| ssh_named(app))
		.flatten();
	let d = &app.hosts.dialog;
	let (head, list) = (d.ssh_head, d.ssh_list);
	let ui = &mut app.ui;
	ui.clear_children(list);
	ui.set_attr(head, "hidden", hosts.is_empty());
	ui.set_attr(list, "hidden", hosts.is_empty());
	for (i, alias) in hosts.into_iter().enumerate() {
		let title = format!("{alias} · set up over SSH");
		// One Tab stop: ↑↓ move between the hosts (`peer_key`).
		let tabindex = if i == 0 { "0" } else { "-1" };
		let selected = if picked.as_deref() == Some(alias.as_str()) {
			"true"
		} else {
			"false"
		};
		let picked = alias.clone();
		ui!(ui, list =>
			<button class="tn-hd-peer" role="option" aria-selected={selected} title={title} tabindex={tabindex}
				on:click={move |app: &mut Tern, _| {
					let host = app.hosts.dialog.host;
					app.ui.set_input_value(host, &picked);
					app.hosts.dialog.ssh_pick = Some(picked.clone());
					sync_primary(app);
					picked_on_phone(app);
					app.ui.focus(host);
				}}>
				<i:terminal/>
				<span class="nm">{alias}</span>
				<span class="sub">"ssh · not set up"</span>
			</button>
		);
	}
}

/// The `~/.ssh/config` host the field names: the one picked while the
/// field still says it, or in the phone sheet one not added yet that it
/// names exactly (typing its name picks it).
fn ssh_named(app: &Tern) -> Option<String> {
	let d = &app.hosts.dialog;
	let typed = app.ui.input_value(d.host).trim();
	if let Some(alias) = d.ssh_pick.as_ref().filter(|alias| *alias == typed) {
		return Some(alias.clone());
	}
	d.sheet?;
	d.ssh
		.iter()
		.find(|alias| alias.as_str() == typed && !added(app, alias))
		.cloned()
}

/// The address to connect to: the host field with the user field's user.
fn address(app: &Tern) -> String {
	let d = &app.hosts.dialog;
	let host = app.ui.input_value(d.host).trim().to_owned();
	let user = app.ui.input_value(d.user).trim().to_owned();
	match host.split_once('@') {
		_ if user.is_empty() => host,
		Some((_, rest)) => format!("{user}@{rest}"),
		None => format!("{user}@{host}"),
	}
}

/// Connect: adds the host (or retries the one waiting).
fn submit(app: &mut Tern) {
	let address = address(app);
	if address.is_empty() {
		show_error(app, "Type a host name or pick one below");
		return;
	}
	#[cfg(not(target_arch = "wasm32"))]
	match app.session.add_host(&address) {
		Ok(id) => app.hosts.dialog.pending = Some(id),
		Err(error) => show_error(app, &error),
	}
	#[cfg(target_arch = "wasm32")]
	show_error(app, "A browser tab reaches only the machine serving it: add hosts in the Tern app");
	app.render();
}

/// What the primary button does now: set up a host picked from
/// `~/.ssh/config` while the host field still names it, or one a plain
/// connect failed to reach or log in to; else connect.
fn primary(app: &Tern) -> Primary {
	if !SETUP {
		return Primary::Connect;
	}
	let d = &app.hosts.dialog;
	let failed = d
		.pending
		.and_then(|id| app.session.host(id))
		.is_some_and(|h| h.settable && matches!(h.state, HostState::Failed(_)));
	let picked = ssh_named(app).is_some();
	if failed {
		Primary::SetUpInstead
	} else if picked {
		Primary::SetUp
	} else {
		Primary::Connect
	}
}

/// The primary button (↵ from a field): connects, or sets up over SSH.
fn press_primary(app: &mut Tern) {
	match primary(app) {
		Primary::Connect => submit(app),
		Primary::SetUp | Primary::SetUpInstead => {
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			setup::start_typed(app);
		},
	}
}

/// Shows what the primary button does: its words, and Retry beside it
/// while it offers setting up a host that failed to connect.
fn sync_primary(app: &mut Tern) {
	let now = primary(app);
	// The phone's pill names the outcome: Set up spark over SSH.
	let phone_label = app.hosts.dialog.sheet.is_some().then(|| match now {
		Primary::SetUp => {
			let host = app.ui.input_value(app.hosts.dialog.host);
			format!("Set up {} over SSH", host.trim())
		},
		now => now.label().to_owned(),
	});
	let d = &mut app.hosts.dialog;
	if d.primary == Some(now) && phone_label.is_none() {
		return;
	}
	d.primary = Some(now);
	let (label, retry) = (d.clabel, d.retry);
	app.ui
		.set_text(label, phone_label.as_deref().unwrap_or_else(|| now.label()));
	app.ui
		.set_attr(retry, "hidden", now != Primary::SetUpInstead);
}

/// Trust and connect: pins the waiting host's key.
fn trust(app: &mut Tern) {
	#[cfg(not(target_arch = "wasm32"))]
	if let Some(id) = app.hosts.dialog.pending {
		app.session.trust_host(id);
		if let Some(s) = app.hosts.dialog.sheet.as_mut() {
			s.trusting = true;
		}
	}
	app.render();
}

/// Cancel: a host still waiting on its key is dropped, a setup running
/// stops.
fn cancel_dialog(app: &mut Tern) {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	setup::cancel(app);
	let d = &mut app.hosts.dialog;
	d.open = false;
	#[cfg(not(target_arch = "wasm32"))]
	{
		d.discover.take();
		if let Some(id) = d.pending.take()
			&& app
				.session
				.host(id)
				.is_some_and(|h| h.state != HostState::Connected)
		{
			app.session.disconnect_host(id);
		}
	}
	close_shown(app);
	app.render();
}

/// The dialog's keys: ↵ connects, sets up (or trusts) from a field;
/// ↑↓ (Home/End) move between the
/// listed hosts, ↵ on one picks it, ↵ on a button presses it.
fn dialog_key(app: &mut Tern, ev: &mut Event) {
	let on_button = app.ui.closest(ev.target, "button") == Some(ev.target);
	if on_button && app.ui.has_class(ev.target, "tn-hd-peer") && peer_key(app, ev) {
		ev.prevent();
		ev.stop();
		return;
	}
	match ev.key {
		Some(Key::Enter) if on_button => return,
		Some(Key::Enter) => {
			let verifying = app
				.hosts
				.dialog
				.pending
				.and_then(|id| app.session.host(id))
				.is_some_and(|h| matches!(h.state, HostState::Verify(_)));
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			if !verifying && setup::showing(app) {
				setup::enter(app);
				ev.prevent();
				ev.stop();
				return;
			}
			if verifying {
				trust(app);
			} else {
				press_primary(app);
			}
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// ↑↓ Home End on a listed host (a tailnet peer, a `~/.ssh/config` host):
/// focus moves to another in its list and makes it the list's Tab stop;
/// `false` for other keys.
fn peer_key(app: &mut Tern, ev: &Event) -> bool {
	if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return false;
	}
	let Some(list) = app.ui.parent(ev.target) else {
		return false;
	};
	let peers = app.ui.children(list).to_vec();
	let Some(at) = peers.iter().position(|&p| p == ev.target) else {
		return false;
	};
	let Some(to) = stencil_kit::list_jump(ev, at, peers.len(), stencil_kit::ListboxQuery::Empty)
	else {
		return false;
	};
	for (i, &p) in peers.iter().enumerate() {
		app.ui
			.set_attr(p, "tabindex", if i == to { "0" } else { "-1" });
	}
	stencil_kit::focus::focus(&mut app.ui, peers[to]);
	true
}

/// Waits on host `id` (automation: the dialog follows a staged host).
pub fn follow(app: &mut Tern, id: HostId) {
	app.hosts.dialog.pending = Some(id);
	sync_dialog(app);
}

/// Opens the dialog setting `destination` up over SSH with no engine
/// behind it (automation: [`setup_events`] plays its news).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn stage_setup(app: &mut Tern, destination: &str) {
	if !dialog_open(app) {
		open_dialog(app, destination);
	}
	setup::stage(app, destination);
}

/// Plays setup news `events` on the setup the dialog shows (automation).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn setup_events(app: &mut Tern, events: Vec<crate::daemon::remote::SetupEvent>) {
	setup::apply(app, events);
}

/// Shows `error` under the fields.
fn show_error(app: &mut Tern, error: &str) {
	let line = app.hosts.dialog.error;
	app.ui.remove_attr(line, "hidden");
	app.ui.set_text(line, error);
}

/// Whether the dialog shows a setup's steps.
const fn setting_up(app: &Tern) -> bool {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	{
		setup::showing(app)
	}
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	{
		let _ = app;
		false
	}
}

/// Follows the waiting host: busy while connecting, the fingerprint to
/// verify, the error when it failed (offering to set it up over SSH when
/// that may help); closed on its sessions once attached. A setup shows its
/// steps instead of the address.
fn sync_dialog(app: &mut Tern) {
	if !dialog_open(app) {
		return;
	}
	sync_primary(app);
	let pending = app.hosts.dialog.pending;
	let state_now = pending
		.and_then(|id| app.session.host(id))
		.map(|h| h.state.clone());
	// The phone keeps the verify step while the trust it started connects,
	// its pill saying Connecting….
	let trusting = app.hosts.dialog.sheet.is_some_and(|s| s.trusting)
		&& matches!(state_now, Some(HostState::Connecting | HostState::Resuming));
	let verifying = trusting || matches!(state_now, Some(HostState::Verify(_)));
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	setup::sync(app, verifying);
	let setting_up = setting_up(app);
	let host = pending.and_then(|id| app.session.host(id));
	let next = (pending, host.map(|h| h.state.clone()), setting_up);
	if app.hosts.dialog.shown.as_ref() == Some(&next) {
		return;
	}
	let name = host.map_or_default(|h| h.name.clone());
	app.hosts.dialog.shown = Some(next.clone());
	let d = &app.hosts.dialog;
	let (address, verify, connect, error, vtitle, print) =
		(d.address, d.verify, d.connect, d.error, d.vtitle, d.print);
	let sheet = app.hosts.dialog.sheet;
	if let Some(s) = sheet
		&& s.trusting
		&& !trusting
	{
		if matches!(next.1, Some(HostState::Failed(_))) {
			super::touch::haptic(app, super::touch::Haptic::Error);
		}
		if let Some(s) = app.hosts.dialog.sheet.as_mut() {
			s.trusting = false;
		}
	}
	let ui = &mut app.ui;
	let state = next.1;
	ui.set_attr(address, "hidden", verifying || setting_up);
	ui.set_attr(verify, "hidden", !verifying);
	if let Some(s) = sheet {
		ui.set_attr(s.afoot, "hidden", verifying || setting_up);
		ui.set_attr(s.vfoot, "hidden", !verifying);
		ui.set_text(
			s.tlabel,
			if trusting {
				"Connecting…"
			} else {
				"Trust and connect"
			},
		);
		ui.toggle_class(s.trust, "busy", trusting);
		ui.set_attr(s.trust, "aria-busy", if trusting { "true" } else { "false" });
	}
	let busy = matches!(
		state,
		Some(HostState::Connecting | HostState::Resuming | HostState::Reconnecting { .. })
	);
	ui.toggle_class(connect, "busy", busy);
	ui.set_attr(connect, "aria-busy", if busy { "true" } else { "false" });
	match state {
		Some(HostState::Verify(fingerprint)) => {
			if let Some(s) = sheet {
				ui.set_text(vtitle, &format!("Check {name}’s key"));
				ui.set_text(
					s.doubt,
					&format!("Doesn't match? Cancel: something answered as {name} that isn't it."),
				);
				ui.set_attr(print, "aria-label", fingerprint.clone());
				ui.clear_children(print);
				for (i, block) in fingerprint_blocks(&fingerprint).into_iter().enumerate() {
					ui!(ui, print =>
						<span class="tn-hs-blk" role="listitem">
							<span class="n" aria-hidden="true">{(i + 1).to_string()}</span>{block.to_owned()}
						</span>
					);
				}
			} else {
				ui.set_text(vtitle, &format!("Verify {name}’s host key"));
				ui.set_text(print, &fingerprint);
			}
		},
		Some(HostState::Failed(message)) => {
			ui.remove_attr(error, "hidden");
			ui.set_text(error, &message);
		},
		Some(HostState::Connected) => {
			ui.set_attr(error, "hidden", true);
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			setup::cancel(app);
			app.hosts.dialog.pending = None;
			app.hosts.dialog.open = false;
			if app.hosts.dialog.sheet.is_some() {
				super::touch::haptic(app, super::touch::Haptic::Success);
			}
			close_shown(app);
			stencil_kit::toast(
				&mut app.ui,
				&format!("Connected to {name}"),
				"Its sessions are in the tab list",
			);
			super::stage::focus_grid(app);
		},
		_ => ui.set_attr(error, "hidden", true),
	}
}

/// The host popover's state for automation: its host, and the dialog's
/// step.
pub fn state(app: &Tern) -> serde_json::Value {
	let dialog = dialog_open(app).then(|| {
		let host = app.hosts.dialog.pending.and_then(|id| app.session.host(id));
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		let setup = setup::state(app);
		#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
		let setup = serde_json::Value::Null;
		serde_json::json!({
			"address": address(app),
			"host": host.map(|h| h.name.clone()),
			"state": host.map(|h| h.state.describe()),
			"peers": app.hosts.dialog.found.len(),
			"ssh": app.hosts.dialog.ssh.len(),
			"primary": primary(app).label(),
			"setup": setup,
		})
	});
	serde_json::json!({
		"current": app.session.host(app.session.current_host()).map(|h| h.name.clone()),
		"hosts": app.session.hosts().iter().map(|h| serde_json::json!({
			"name": h.name,
			"address": h.address(),
			"state": h.state.describe(),
			"sessions": app.session.host_spaces(h.id).len(),
			"identity": h.identity.as_ref().map(ToString::to_string),
			"tern": h.service().map(|s| s.version),
			"update": update_state(app, h.id),
		})).collect::<Vec<_>>(),
		"popover": app.hosts.popover.and_then(|(_, id)| app.session.host(id)).map(|h| h.name.clone()),
		"dialog": dialog,
	})
}

/// How host `id` is offered an update, or how its update goes, for
/// automation.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn update_state(app: &Tern, id: HostId) -> serde_json::Value {
	if let Some(status) = update::status(app, id) {
		return serde_json::Value::String(update::describe(&status));
	}
	match update::offered(app, id) {
		Some(crate::daemon::remote::Upgrade::Link) => serde_json::json!("link"),
		Some(upgrade) => serde_json::json!(upgrade.command()),
		None => serde_json::Value::Null,
	}
}

/// None: this client updates no host.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
const fn update_state(_: &Tern, _: HostId) -> serde_json::Value {
	serde_json::Value::Null
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn fingerprints_split_into_numbered_four_character_blocks() {
		assert_eq!(fingerprint_blocks("SHA256:Vn8Rt2Lw5Kq1Xz7Mp3Hs9Bd4Fj6Gc0Ya2Ue8Ti1Ro5"), [
			"Vn8R", "t2Lw", "5Kq1", "Xz7M", "p3Hs", "9Bd4", "Fj6G", "c0Ya", "2Ue8", "Ti1R", "o5"
		]);
		assert_eq!(fingerprint_blocks("abcdefgh"), ["abcd", "efgh"]);
		assert!(fingerprint_blocks("SHA256:").is_empty());
	}

	#[test]
	fn peers_go_by_key_comment_else_a_short_fingerprint() {
		let print = "SHA256:AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcdefg";
		assert_eq!(peer_name(&format!("{print} me@laptop")), "me@laptop");
		assert_eq!(peer_name(&format!("{print}  ")), "SHA256:AbCd…defg");
		assert_eq!(peer_name(print), "SHA256:AbCd…defg");
		assert_eq!(peer_name("me@github"), "me@github", "a tailscale login stays");
		assert_eq!(
			short_prints(&format!("{print} me@laptop → can@box")),
			"SHA256:AbCd…defg me@laptop → can@box"
		);
		assert_eq!(short_prints("SHA256:short"), "SHA256:short");
	}

	/// A machine attached with several windows (one connection each) is
	/// one row saying how many, not as many rows that read the same; another
	/// machine with the same key stays a row of its own, and the host's own
	/// windows are none.
	#[test]
	fn a_machines_windows_are_one_presence_row() {
		use crate::daemon::{
			identity::{Hop, Method},
			wire::{ClientInfo, ClientKind},
		};

		let client = |conn: u64, from: &str, kind: ClientKind| ClientInfo {
			conn,
			window: Some(String::new()),
			identity: Identity {
				hops: vec![Hop::new("SHA256:k me@laptop", Method::SshKey, from, "box", "me")],
			},
			kind,
			since: 0,
		};
		let peers = [
			client(18, "100.64.0.2", ClientKind::Remote),
			client(19, "100.64.0.2", ClientKind::Remote),
			client(20, "100.64.0.3", ClientKind::Remote),
			client(21, "100.64.0.2", ClientKind::Remote),
			client(22, "", ClientKind::Window),
		];
		let others = group_others(&peers, Some(21), 0);
		let rows: Vec<(u64, usize, bool)> = others
			.iter()
			.map(|o| (o.conn, o.windows, o.editing))
			.collect();
		assert_eq!(rows, [(18, 3, true), (20, 1, false)]);
		assert!(others.iter().all(|o| o.name == "me@laptop"));
	}

	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn this_machines_popover_names_it_only_while_sessions_run_elsewhere_too() {
		use std::path::PathBuf;

		use crate::{session::Session, settings::Settings};

		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let host = app.session.stage_host("me@devbox").expect("a host");
		app.session.set_host_state(host, HostState::Connected);
		app.render();
		let local = app
			.session
			.host(hosts::LOCAL)
			.expect("this machine")
			.name
			.clone();
		let shown = |app: &Tern| {
			let card = app.ui.query_all(".tn-hp").expect("parses");
			app.ui.text_content(card[0])
		};

		open_popover(&mut app, hosts::LOCAL, 0.0, 0.0);
		let text = shown(&app);
		assert!(!text.contains(&local), "every session runs here: {text}");
		assert!(text.contains("Switch host"), "the other hosts stay a press away: {text}");

		app.session.new_space_on(host, None);
		app.render();
		let text = shown(&app);
		assert!(
			text.contains(&format!("New session on {local}")),
			"named once sessions span: {text}"
		);
	}
}
