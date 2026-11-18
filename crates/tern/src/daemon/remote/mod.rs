//! Remoting: session daemons on other machines, over QUIC, with real
//! logins.
//!
//! `tern remote serve` ([`serve`]) listens on UDP port [`DEFAULT_PORT`] and
//! through Stencil's relay ([`stencil_net::relay`]), authenticates each client,
//! maps it to a local user through the access policy ([`access`]), finds or
//! starts that user's session daemon
//! ([`super`]) and proxies the client to it. A window connects with
//! [`connect`] and gets the same [`Client`](super::client::Client) a local
//! window has: panes, scrollback, structure, directory listings, several
//! windows (on several machines) live in one session.
//!
//! Two modes:
//! - **System** (Unix only: root, from launchd or systemd; `tern remote
//!   install` ([`install`]) writes the unit, `/etc/pam.d/tern` and, in the
//!   state directory (`/etc/tern` or `--state-dir`, root's alone), the host key
//!   and the policy `access.toml` with a rule per `--allow USER` (nobody
//!   otherwise: a login needs both the key in the user's `authorized_keys` and
//!   a rule), and `tern remote update` ([`update`]) later installs the newest
//!   build and restarts it, each user's daemon following in place): every
//!   connection is a real login ([`login`]) — PAM account and session, the
//!   user's groups, uid and gid, a `utmpx` entry so it shows in `who`, the
//!   login environment and PAM's per-user limits — before the user's daemon is
//!   found or started as that user.
//! - **User** (`tern remote serve --user`; `tern remote install --user` writes
//!   a systemd user unit or launch agent for it): serves only the invoking
//!   user's own daemon (root's, run by root); no login switching. Its default
//!   policy lets the keys in `~/.ssh/authorized_keys` in (and nothing else);
//!   its host key lives in Tern's config directory (or `--state-dir`). A
//!   Windows host has this mode alone (`serve`, `install` and `host-key` take
//!   `--user` as given): `tern remote install` registers the service to start
//!   at sign-in (an `HKCU` `Run` value) and starts it at once, out of the `ssh`
//!   session's job when set up over `ssh`; while it runs it holds a named pipe
//!   (`control`) through which Tern finds, stops and restarts it, as launchd
//!   and systemd do elsewhere.
//!
//! `tern remote setup [user@]HOST` and the Add remote host dialog ([`Setup`])
//! do all of that from the client over the system's `ssh`: install Tern in
//! the user's home, start the user service (unless the system's runs), let
//! this device's key in and pin the host key `ssh` brought back.
//!
//! Every login hears what the host's service is ([`Service`]: its version and
//! build target). A window offers to update a host running an older Tern
//! ([`Service::upgrade`]) over the link ([`HostUpdate`], `tern remote update
//! HOST`): a user's own service installs the newest build of its target this
//! machine resolved, the system service the newest one it fetches itself
//! with this machine's sign-in, and either starts again as it. Services from
//! before they updated over the link take `tern remote update` on the host.
//!
//! When a connection fails, `tern remote doctor [user@]HOST` on the client
//! and `tern remote doctor --host` on the host ([`doctor`]) test each layer
//! below on its own and say which one fails and how to fix it.
//!
//! # Transport
//!
//! One QUIC connection per window ([`noq`], TLS 1.3 on *ring*): it
//! survives address changes (roaming), keeps alive through NAT, and
//! multiplexes every pane. It reaches the host one of two ways, behind one
//! connection type ([`stencil_net::Conn`]):
//! - **Directly**: `host[:port]` ([`HostSpec`]) over UDP — the LAN, a public
//!   address, a private network ([`stencil_net::Network`]: a tailnet,
//!   Cloudflare Mesh).
//! - **Through the relay**: `<endpoint id>` — the host key's public half — from
//!   anywhere, without Tailscale. The service keeps a link to Stencil's relay (`https://my.omp.sh`,
//!   a WebSocket over TLS on TCP 443) and proves its key there; a client asks
//!   the relay for a route to the endpoint id and runs its QUIC connection, end
//!   to end, through it. Both sides reach the relay through the proxy
//!   `HTTPS_PROXY`/`ALL_PROXY` name (minus `NO_PROXY`). One relay client (a
//!   throwaway identity) serves every link of a process. Once the client logged
//!   in, the host advertises its addresses inside the connection and both ends
//!   probe each other's; the connection moves to the first direct path that
//!   answers (the same Wi-Fi, a public address, a tailnet), keeping the relay
//!   as a standby it returns to if that path falls silent, and the client
//!   remembers that address beside `known_hosts` (`direct_addresses`), so the
//!   next connection, from this process or a later one, tries it first and the
//!   relay 250 ms behind it (at once when it fails); an address the relay
//!   beats, or that fails, is forgotten. The app links to the relay as soon as
//!   it starts connecting to such a host, launch's restored ones included.
//!
//! Clients released before the Stencil relay reach a host by endpoint id
//! over iroh through `https://iroh.stencil.so` instead: the service binds an
//! iroh endpoint with its key beside the relay link for them
//! ([`stencil_net::legacy`]), and their connections take the same pipeline.
//!
//! A host is its key, so every authority `known_hosts` pins to that key is
//! a way to it: setup pins the endpoint id beside the address it found, a
//! "Connect from mobile" code the id beside the host's address on each
//! private network. A client tries a host's ways together, its saved one
//! first, those on a private network this device is on next, then the
//! rest, then the endpoint id through the relay, each started 250 ms after
//! the one before (at once when one fails); the first QUIC handshake to
//! finish carries the login, alone.
//!
//! Both ways everything below is the same. The client offers the ALPNs
//! `tern/2` and `tern` and loads its keys while it dials; it opens one
//! bidirectional **control stream**: the authentication
//! handshake ([`proto`]), then the daemon's
//! [`wire`](super::wire) frames both ways — requests up, and replies that
//! concern no single pane (welcome, structure, listings) down. Where the
//! host picked `tern/2` (the bound login, `profile`), the client's hello
//! carries its first key's proof, signed over the connection's TLS
//! exporter, and the daemon's hello, and the host answers at once: the
//! welcome comes one round trip after the QUIC handshake. With `tern` (a
//! host or client before the bound login) the host challenges a key with a
//! nonce first, and the client writes the daemon's hello right behind its
//! proof rather than after the host accepts it (the host challenges once
//! and reads nothing more before it accepts; a refusal leaves the hello
//! unread), so the welcome comes two round trips after the handshake. The
//! server opens one unidirectional **pane stream**
//! per pane (a `u64` pane id, then that pane's snapshot, output and exit
//! frames in order), so a pane flooding output never delays another pane's
//! keystroke echo; one **history stream** per pane (the pane id, then its
//! scrollback) at a lower priority than every other stream, so megabytes of
//! scrollback never delay a screen, output or echo (the client applies a
//! pane's scrollback once that pane's snapshot is in, whatever order they
//! came in; a client older than
//! [`wire::LATE_SNAPSHOTS`](super::wire::LATE_SNAPSHOTS), which may get a
//! large screen twice, first without its surfaces, gets scrollback on the
//! pane stream behind both); and one **screen stream** per
//! screen sharing session (its `u64` session id, then everything the session
//! reports), finished when the client closes the session, so frames never delay
//! output or control replies. The client opens a bidirectional **tunnel
//! stream** for each TCP connection the host makes for it, where the
//! acceptance said the host's policy forwards ([`tunnel`]): browser blocks on
//! the host load their pages that way ([`pages`]). The server starts each
//! connection with a 64 KiB congestion window
//! ([`stencil_net::tls::INITIAL_WINDOW`]), so a welcome
//! with several panes' screens goes out in the first round trip rather than
//! at slow start's pace. Both ends run `BBRv3`
//! ([`stencil_net::tls::Congestion`]), which keeps the queues on the path (a
//! relay's, a cellular link's) short so keystrokes do not wait behind bulk;
//! `TERN_REMOTE_CONGESTION=cubic` runs Cubic instead.
//!
//! Both sides send a keep-alive after a second without a packet, so a
//! live connection is heard every second. A connection unheard for 3 s (or
//! four round trips, if longer) shows as
//! [`LinkState::Stalled`](super::client::LinkState::Stalled): typing and
//! other requests still go into it and arrive when the path is back, and a
//! direct one moves to a fresh UDP socket so QUIC migrates it to whatever
//! network is up now; the first packet heard makes it
//! [`Connected`](super::client::LinkState::Connected) again, with nothing
//! to resync. A connection unheard for the idle timeout is lost: the client
//! keeps its window and reconnects — the first attempt at once, then after
//! 250 ms doubling to 2 s, each attempt's login given at most 4 s so a dead
//! network gets fresh attempts often, a direct link's attempts guessing the
//! round trip it last measured ([`stencil_net::tls::INITIAL_RTT`]) so a lost
//! handshake packet is sent again after a few round trips rather than a second
//! (resuming TLS; the handshake's first flight carries its hello as 0-RTT
//! when it can), re-authenticates, and resyncs from fresh snapshots
//! ([`Update::Resync`](super::client::Update::Resync));
//! requests made meanwhile are queued. The welcome behind the login (a
//! connection's first one too) takes as long as the host keeps sending it,
//! so a large session reaches a slow link: an attempt fails only once no
//! stream data came for the stall window past its deadline, or after
//! 2 minutes in all, and its connection is closed so the host stops
//! sending. Attempts go on until one works (or the host refuses for good),
//! however long the network is gone, and the window keeps its panes
//! meanwhile. The user may retry a stalled or reconnecting link
//! ([`Client::reconnect`](super::client::Client::reconnect)): a stalled
//! connection is dropped for a fresh one, a wait between attempts ends,
//! and the count starts over. A service stopping
//! (`SIGTERM`: a restart, an upgrade) closes every connection saying
//! `restarting`, so windows start reconnecting at once rather than after
//! their idle timeout.
//!
//! # Authentication
//!
//! - **The server** proves itself with a host key ([`stencil_net::NodeKey`])
//!   generated on first run. Clients pin its fingerprint trust-on-first-use in
//!   `known_hosts` in Tern's config directory ([`stencil_net::pins`]): first
//!   contact asks ([`ConnectError::UnknownHost`]), a changed key is a hard
//!   error. By endpoint id the address *is* the key: the client's TLS accepts
//!   only the key the id names, so nothing is asked; the id's fingerprint is
//!   pinned (under the id), and a host later reached by name that presents a
//!   key some pinned id names is trusted and pinned under its name too.
//! - **The client** proves who it is one of two ways
//!   ([`proof::ssh`](stencil_net::proof::ssh)):
//!   - an SSH key, from `ssh-agent` or a key file (honoring the host's
//!     `IdentityAgent` and `IdentityFile` in `~/.ssh/config`,
//!     [`ssh_config`](stencil_net::proof::ssh_config)), signing a challenge
//!     that includes the TLS exporter of this very connection (SSHSIG,
//!     namespace `tern-auth@stencil.so`); the key must be listed in the target
//!     user's `authorized_keys`;
//!   - Tailscale, when the policy turns it on (`tailscale = true`): a peer
//!     whose connection arrived directly on this host's Tailscale interface
//!     ([`stencil_net::Interfaces`]) is identified by Tailscale's `LocalAPI`
//!     `whois` ([`stencil_net::tailscale`]), e.g. `alice@github`. Never
//!     through the relay, and never over Cloudflare Mesh, which says nothing of
//!     who connects.
//!
//!   The policy then decides which local user that identity may act as.
//!   The resulting [identity chain](super::identity) goes to the daemon,
//!   into every pane it starts for this client (`TERN_IDENTITY`), into
//!   [`Welcome`](super::client::Welcome) and `tern whoami`.
//!
//! # Threat model
//!
//! Protected against:
//! - **Network attackers** (on path, spoofing, replaying): everything is TLS
//!   1.3; the host key is pinned; the SSH proof signs the connection's exporter
//!   (and, in the challenged login, a fresh server nonce), which only that
//!   connection's two ends know, so a captured signature is worthless on any
//!   other connection.
//! - **Unauthenticated clients**: nothing but the handshake runs before
//!   authentication completes — no daemon is contacted, no user looked up
//!   beyond the policy and `authorized_keys`, no process started but a bounded
//!   `tailscale whois`. Pre-auth frames are capped at 64 KiB; at most 64
//!   connections are before authentication at once, each for at most 15 s from
//!   its first packet to its denial — TLS handshake, control stream,
//!   authentication and the denial's delivery included, so a peer that stalls
//!   any of them (withholding flow-control credit, say) loses its slot.
//!   Tailscale lookups are few at once and each killed after 3 s. Failed
//!   attempts are rate-limited per IPv4 address and per IPv6 `/64` (through the
//!   relay per client), and in total ([`limit`](stencil_net::limit)), and
//!   answered after a delay with one undifferentiated "permission denied" (the
//!   client can tell only what the protocol shows it: whether a key was
//!   challenged). Which check failed — every offered key's fingerprint, whether
//!   the user's `authorized_keys` lists it, whether an `[[allow]]` rule of
//!   which policy file lets it act as the user, or the proof — goes to the
//!   service's log alone. Relayed connections share the same handshake slots
//!   and deadline.
//! - **The relay**: it forwards QUIC packets it cannot read (TLS 1.3 end to
//!   end, the host's key checked by the client) and learns only which endpoint
//!   ids talk, when and how much; a host proves its key to the relay, so the
//!   relay can withhold a host's traffic, never redirect a client to another
//!   key. The relay down leaves hosts reachable directly.
//! - **Over-broad access**: the policy denies by default; `root` (and any user)
//!   needs an explicit line naming it — `users = ["*"]` never matches an
//!   account with uid 0, whatever its name (rules see the resolved account, and
//!   a name the password database answers under another spelling admits
//!   nobody). `authorized_keys` entries with options Tern cannot enforce
//!   (`command=`, `from=`, `restrict`, `expiry-time=`, `no-pty`, …) are ignored
//!   rather than widened; the system service reads a user's `authorized_keys`
//!   only if it, `.ssh` and the home are the user's (or root's) and writable by
//!   nobody else — a group of the user's alone counts as nobody, as for
//!   Debian's sshd ([`stencil_os::strict`]) — checking each as opened with no
//!   symlinks below the home, so nothing can be swapped in between check and
//!   read.
//! - **Spoofed tailnet sources**: Tailscale identities count only when the
//!   policy turns them on and the connection was addressed to this host's
//!   tailnet address on the Tailscale interface — told by its name, or on macOS
//!   by the tailnet IPv6 address it holds, not by being a `utun` with an
//!   address in `100.64.0.0/10`: another VPN's (Cloudflare Mesh's) is one too,
//!   and its peers may send from an address the tailnet gave someone.
//! - **Log and terminal injection**: identity strings a client or tailnet
//!   supplies are [`sanitize`](super::identity::sanitize)d before they are
//!   logged, written to `utmpx`, put in the environment or shown.
//! - **Socket spoofing** (system mode): the server only proxies to a daemon
//!   socket owned by, and whose peer is, the target user.
//! - **Other local users**: a session daemon's socket is `0600` in a directory
//!   created `0700`, and the daemon drops every connection whose peer is
//!   neither its user nor root — another user (or a remote client logged in as
//!   one) gets no panes, listings or identities. On Windows the daemon's pipe
//!   (and the service's) grants the user's SID alone, and the service talks to
//!   a pipe only once its server runs as the same user.
//! - **Skipped or forged identity stamps**: the proxy forwards nothing before
//!   the client's hello and stamps it with the verified chain; the daemon
//!   itself acts on nothing but a hello (and `Whoami`) before one.
//! - **Leaked privileges**: the user's daemon starts with no descriptor but its
//!   standard three (everything else is close-on-exec), after the groups, gid
//!   and uid are dropped for good. Every PAM item and step is checked; a
//!   failure refuses the login, and failures ending a session are logged.
//!   Without libpam, system mode refuses logins unless the policy says `pam =
//!   "optional"`. `utmpx` failures are logged.
//! - **Tampered pins**: `known_hosts` pins nothing when it or its directory is
//!   another user's, writable by others, or a symlink; it is changed under a
//!   lock, through a private temporary file and a rename.
//! - **Logins installing code as root**: the system service updates over the
//!   link only to the newest build the build service (its own
//!   `TERN_BUILD_URL`, over TLS) names to a token the client lends, never to
//!   a build, link or checksum a client sends; a login can choose only when
//!   the host takes the newest build. The token is used for that request
//!   and kept nowhere.
//!
//! Trusted, not defended against:
//! - The host's root, the target user's own processes (they can connect to
//!   their own daemon and claim any identity for panes they start), and
//!   `tailscaled`: a Tailscale identity is as good as the tailnet's. Root
//!   sees the short-lived Stencil access token a window lends the system
//!   service to update it, as it sees everything typed in that user's
//!   sessions.
//! - The network below Tailscale: the interface check relies on the host not
//!   accepting tailnet-addressed packets from other interfaces. Linux answers
//!   packets for a local address on any interface (the weak host model);
//!   tailscaled's firewall rules drop tailnet sources arriving elsewhere.
//!   **Deployment requirement**: turn `tailscale = true` on only where those
//!   rules (or an equivalent firewall) are in force; elsewhere use SSH keys.
//! - Hops a client claims from earlier connections (`TERN_IDENTITY` of the pane
//!   it runs in): shown as the chain's prefix, never used to decide access.
//! - First contact: trust-on-first-use pins whatever answers the first time;
//!   compare the fingerprint `tern remote serve` prints. An endpoint id is as
//!   good as where it was copied from (it is the key).
//! - The relay's availability: without it a host is reached only where a direct
//!   path exists; its operator sees connection metadata.
//! - Direct paths after a relayed login: the host's addresses (LAN, tailnet,
//!   the public one the relay sees) go only to a client that logged in, inside
//!   the encrypted connection; a client that has not logged in can make the
//!   host answer probes to its own address only (the host's socket sends to an
//!   address it heard from, dials, or a logged-in client named). A path that
//!   opens later never changes who the client is: Tailscale identity is decided
//!   by the address the connection came in on.
//! - Denial of service by a flood of handshakes: bounded by the limiter and
//!   QUIC's address validation, not prevented — and the global failure budget,
//!   once a flood from many networks spends it, refuses everyone (legitimate
//!   users too) until its window passes.

//!
//! # Connect from mobile
//!
//! A window shows a one-time code as a QR code (`tern://pair?…`, [`pair`]);
//! the phone's camera opens it in Tern, which pins the host key it names
//! and connects by endpoint id with the code's secret in its hello. A
//! user's own service that still holds the offer appends the phone's first
//! offered (Ed25519) key to the user's `authorized_keys`, then challenges
//! it as usual; the system service refuses pairing.
//!
//! # Cloud boot
//!
//! `tern remote boot FILE` provisions a cloud machine and serves it or builds
//! its environment.

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod boot;
mod service;
mod spec;

pub use service::{Service, Upgrade};
pub use spec::{
	DEFAULT_PORT, HostSpec, ParseError, SavedHost, add_host, forget_host, hosts, last_shown,
	move_host, picked_window, remove_host, rename_host, saved_name, set_last_shown,
	set_picked_window,
};

// The service's policy file: stencil-net's policy and Tern's `pam` switch.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod access;
// The direct addresses hosts reached by endpoint id answered at, kept
// beside `known_hosts`.
#[cfg(not(target_arch = "wasm32"))]
mod addresses;
// The client side (QUIC, keys from ssh-agent or files, pinned host keys,
// discovery) runs wherever there are sockets: Unix and Windows.
#[cfg(not(target_arch = "wasm32"))]
mod client;
#[cfg(not(target_arch = "wasm32"))]
mod discover;
// The doctor checks the service's side where it serves (the system
// service's on Unix alone); an iOS app has no command line.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod doctor;
// The service side serves from a desktop host: a user's own service
// anywhere, the system service (logins, PAM, utmpx) from a Unix host alone;
// an iOS app is only ever a client.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod install;
// What a Windows user service has for launchd and systemd.
#[cfg(windows)]
mod control;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
mod login;
// "Connect from mobile": the link every client reads; offers on the
// serving side.
#[cfg(not(target_arch = "wasm32"))]
pub mod pair;
// Browser blocks' pages through the host: the proxy on this machine.
#[cfg(not(target_arch = "wasm32"))]
mod pages;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
mod pam;
#[cfg(not(target_arch = "wasm32"))]
mod profile;
#[cfg(not(target_arch = "wasm32"))]
mod proto;
// The client's way through the relay, to a host by its endpoint id.
#[cfg(not(target_arch = "wasm32"))]
mod relay;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod serve;
// Setting a host up runs the system's `ssh`; an iOS app has none.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod setup;
// Connections the host makes for a client, over the link.
#[cfg(not(target_arch = "wasm32"))]
mod tunnel;
/// `known_hosts` in Tern's config directory: the host keys it pins.
#[cfg(not(target_arch = "wasm32"))]
pub fn known_hosts_path() -> Option<std::path::PathBuf> {
	crate::settings::config_dir().map(|dir| dir.join("known_hosts"))
}
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod update;
// Updating a host resolves its build with this machine's Stencil sign-in.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod upgrade;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
mod utmp;

#[cfg(not(target_arch = "wasm32"))]
use std::process::ExitCode;

#[cfg(not(target_arch = "wasm32"))]
pub use client::{
	Auth, ConnectError, Denial, DenialStage, OfferedKey, Options, Unreachable, Way, connect,
	connect_with, trust, warm_relay,
};
#[cfg(not(target_arch = "wasm32"))]
pub use discover::{Peer, PeerSource, discover};
#[cfg(not(target_arch = "wasm32"))]
pub use pages::PageProxy;
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub use relay::use_relay;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use setup::{Setup, SetupDone, SetupEvent, SetupOptions, SetupStep};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use upgrade::{HostUpdate, UpdateEvent};

/// `tern remote SUBCOMMAND …`: the network service and its tools (on iOS
/// only the tools).
#[cfg(not(target_arch = "wasm32"))]
pub fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(2).collect();
	let (command, rest) = args.split_first().map_or_default(|(c, r)| (c.as_str(), r));
	// Acting as this user's client, the command line offers (and `setup`
	// authorizes) the device key and the Stencil sign-in the user's windows
	// keep; without this they would be a throwaway in-memory store's. The
	// service's side (`doctor --host`, perhaps under sudo) has no business
	// there.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	if command == "setup"
		|| (command == "update" && !rest.is_empty())
		|| (command == "doctor" && rest.first().is_none_or(|a| a != "--host"))
	{
		use_window_secrets();
	}
	match command {
		// From a client to a host; without one, this machine's own service.
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		"update" if !rest.is_empty() => upgrade::main(rest),
		#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
		"boot" => boot::main(rest),
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		"serve" => serve::main(rest),
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		"host-key" => serve::host_key_main(rest),
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		"install" => install::main(rest),
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		"update" => update::main(rest),
		#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
		"login" => login::main(rest),
		"trust" => trust_main(rest),
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		"setup" => setup::main(rest),
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		"doctor" => doctor::main(rest),
		"hosts" => {
			for SavedHost { spec, name } in hosts() {
				match name {
					Some(name) => println!("{spec}\t{name}"),
					None => println!("{spec}"),
				}
			}
			ExitCode::SUCCESS
		},
		"forget" => forget_main(rest),
		"discover" => {
			for peer in discover() {
				println!("{}\t{}\t{}", peer.name, peer.spec, peer.source);
			}
			ExitCode::SUCCESS
		},
		_ => {
			// A Windows host has no system service: it serves the user who
			// runs it, `--user` or not.
			#[cfg(windows)]
			eprintln!(
				"usage: tern remote serve [--user] [--listen ADDR:PORT] [--state-dir DIR] [--access \
				 FILE] [--authorized-keys FILE] [--relay URL|none] [--relay-ca FILE]\n       tern \
				 remote host-key [--user | --state-dir DIR]\n       tern remote install [--user] \
				 [--state-dir DIR]\n       tern remote update [HOST]\n       tern remote trust \
				 HOST[:PORT] SHA256:…\n       tern remote setup [user@]HOST[:SSH-PORT]\n       tern \
				 remote doctor [user@]HOST | --host [--state-dir DIR] [--access FILE] \
				 [--authorized-keys FILE] [--port PORT] [--key SHA256:…]\n       tern remote hosts | \
				 discover\n       tern remote forget ADDRESS"
			);
			#[cfg(not(windows))]
			eprintln!(
				"usage: tern remote serve [--user] [--listen ADDR:PORT] [--state-dir DIR] [--access \
				 FILE] [--authorized-keys FILE] [--relay URL|none] [--relay-ca FILE]\n       tern \
				 remote host-key [--user | --state-dir DIR]\n       tern remote install [--user] \
				 [--prefix DIR] [--state-dir DIR] [--allow USER]...\n       tern remote update \
				 [HOST]\n       tern remote trust HOST[:PORT] SHA256:…\n       tern remote setup \
				 [user@]HOST[:SSH-PORT]\n       tern remote doctor [user@]HOST | --host [--mode \
				 system|user] [--state-dir DIR] [--access FILE] [--authorized-keys FILE] [--port \
				 PORT] [--key SHA256:…] [--user NAME]\n       tern remote hosts | discover\n       \
				 tern remote forget ADDRESS"
			);
			ExitCode::from(2)
		},
	}
}

/// Makes this process's secret store the one Tern's windows use (named by
/// the app identity `main` set).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn use_window_secrets() {
	stencil_secrets::use_window_store();
}

/// Whether this user's sessions may be served beyond their own windows
/// (`tern remote serve --user`, `tern web serve`): their
/// [`Settings::share_sessions`] has the last word. The system service
/// answers to its access policy alone.
///
/// # Errors
/// What to print when the setting is off.
///
/// [`Settings::share_sessions`]: crate::settings::Settings::share_sessions
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(super) fn ensure_sharing_on() -> Result<(), &'static str> {
	crate::settings::Settings::load().share_sessions.ok_or(
		"sharing your sessions is off in your Tern settings (Settings › Hosts › Share sessions); \
		 turn it on to serve them",
	)
}

/// The identity chain of the peer at `peer` whose connection reached this
/// host's `local` address over Tailscale, when the access policy at
/// `access` turns Tailscale on and lets the peer's login act as this
/// process's user: how `tern web serve` admits browsers on the tailnet
/// without a token. Blocks for at most [`stencil_net::tailscale::TIMEOUT`].
///
/// # Errors
/// Why the peer is not admitted (for the log).
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub(super) fn tailnet_identity(
	access: &std::path::Path,
	peer: std::net::SocketAddr,
	local: std::net::IpAddr,
) -> Result<super::identity::Identity, String> {
	use super::identity::{self, Hop, Identity, Method};
	let (policy, _) = access::load(access)?;
	// As for the network service: only when the policy turns Tailscale on
	// and the connection came in over the Tailscale interface.
	if !policy.tailscale()
		|| !stencil_net::tailscale::is_tailnet(peer.ip())
		|| stencil_net::Interfaces::current().carrying(local) != Some(stencil_net::Network::Tailscale)
	{
		return Err(String::from("not a Tailscale connection the policy lets in"));
	}
	let who = stencil_net::tailscale::whois(peer).map_err(|e| format!("tailscale whois: {e}"))?;
	let account =
		stencil_sys::user::Account::current().ok_or("this user has no password database entry")?;
	let privilege = stencil_net::policy::Privilege::of(account.uid);
	if !policy.allows(
		stencil_net::policy::Method::Tailscale,
		&who.principal,
		&account.name,
		privilege,
	) {
		return Err(format!("tailscale identity {} may not act as {}", who.principal, account.name));
	}
	let from = peer.ip().to_canonical().to_string();
	let node = who.node.split('.').next().unwrap_or_default();
	let from = if node.is_empty() {
		from
	} else {
		format!("{node} ({from})")
	};
	let hop =
		Hop::new(&who.principal, Method::Tailscale, &from, &identity::hostname(), &account.name);
	Ok(Identity::chain(Vec::new(), hop))
}

/// `tern remote forget ADDRESS`: takes a host out of the hosts the user
/// added, named as `tern remote hosts` prints it (its pinned key stays; a
/// window showing it keeps it until it is closed).
#[cfg(not(target_arch = "wasm32"))]
fn forget_main(args: &[String]) -> ExitCode {
	let [address] = args else {
		eprintln!("usage: tern remote forget ADDRESS");
		return ExitCode::from(2);
	};
	let spec = match address.parse::<HostSpec>() {
		Ok(spec) => spec,
		Err(error) => {
			eprintln!("tern remote forget: {error}");
			return ExitCode::from(2);
		},
	};
	match forget_host(&spec) {
		Ok(()) => ExitCode::SUCCESS,
		Err(error) => {
			eprintln!("tern remote forget: {error}");
			ExitCode::FAILURE
		},
	}
}

/// `tern remote trust HOST[:PORT] SHA256:…`, run on the connecting device:
/// pins (or re-pins, after a deliberate host key change) a host's
/// fingerprint as `tern remote host-key` prints it on the host.
#[cfg(not(target_arch = "wasm32"))]
fn trust_main(args: &[String]) -> ExitCode {
	let [host, fingerprint] = args else {
		eprintln!(
			"usage: tern remote trust HOST[:PORT] SHA256:…\nRun on the device that connects: pins \
			 the host's key, the SHA256: fingerprint `tern remote host-key` prints on the host \
			 (`sudo tern remote host-key` for the system service)."
		);
		return ExitCode::from(2);
	};
	let spec = match host.parse::<HostSpec>() {
		Ok(spec) => spec,
		Err(error) => {
			eprintln!("tern remote trust: {error}");
			return ExitCode::from(2);
		},
	};
	match trust(&spec, fingerprint) {
		Ok(()) => ExitCode::SUCCESS,
		Err(error) => {
			eprintln!("tern remote trust: {error}");
			ExitCode::FAILURE
		},
	}
}
