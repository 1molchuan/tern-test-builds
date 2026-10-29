//! The mesh transport: QUIC between nodes that know each other by key.
//!
//! A node is its Ed25519 key ([`NodeId`]), which is also its iroh endpoint
//! id. A node reaches another over any of its [`Way`]s: UDP to a LAN or
//! public address, to its address on Tailscale or Cloudflare Mesh
//! ([`Network`], [`Interfaces`]), or iroh by id, hole-punched or through a
//! relay. Whichever way answers, the TLS handshake proves the key, so a
//! connection always names a proven peer ([`PeerInfo`]).
//!
//! The node runtime (`Net`, feature `server`) binds a node's endpoints,
//! serves the protocols its `Listener`s claim and keeps a pool of
//! connections to peers (`PeerConn`), which `Link`s keep up. It stores no
//! membership. Two seams, implemented by the embedding daemon, decide where
//! to dial ([`PeerBook`]) and who may connect, per protocol
//! ([`Admission`]); [`testing`] (feature `testing`) has static
//! implementations of both and a loopback mesh. One connection carries one
//! protocol (ALPN); its changes arrive as [`PeerEvent`]s.
//!
//! The primitives the runtime is built from serve applications with their
//! own process model too (Tern's remoting):
//! - [`tls`]: node keys' certificates, QUIC/TLS configurations, pinning and the
//!   exporter a proof binds to; [`Conn`] over noq or iroh.
//! - [`overlay`]: iroh endpoints, the relay and pkarr behind an HTTP proxy, and
//!   their diagnostics.
//! - [`pins`]: `known_hosts`-style pinned keys for people's tools.
//! - [`proof`]: SSH-key proofs of a person over the TLS exporter.
//! - [`policy`]: `access.toml`, who may log in as whom.
//! - [`race`]: racing a node's ways, staggered, from per-family endpoints
//!   ([`race::Dialer`]); [`live`]: keep-alive, stall detection, backoff and
//!   rebinding; [`gate`] (feature `server`): the pre-authentication gate in
//!   front of every accepted connection.
//! - [`limit`]: the failed-authentication rate limiter.
//! - [`frame`]: length-prefixed frames on a stream.
//! - [`probe`]: whose key answers at an address.
//! - [`tailscale`]: who a tailnet peer is (`whois`) and which peers there are,
//!   from tailscaled.
//! - [`close`]: the application close codes on a node's connections.
//!
//! Feature `server`: what serves (host certificates and key files, policy
//! files, iroh servers that publish); off for a client-only build (a phone).
//!
//! Native targets only: there are no UDP sockets in a browser.

mod conn;
pub mod frame;
#[cfg(feature = "server")]
pub mod gate;
mod id;
pub mod limit;
pub mod live;
mod network;
mod node;
pub mod overlay;
mod peer;
pub mod pins;
#[cfg(feature = "server")]
pub mod policy;
pub mod probe;
pub mod proof;
pub mod race;
pub mod tailscale;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tls;

pub use conn::{BiStream, Conn, PathKind};
pub use id::{KeyFiles, NodeId, NodeKey, ParseNodeIdError};
pub use network::{Interfaces, Network};
pub use node::{DEFAULT_MESH_PORT, ListenError, NetError, ProtocolOpts, WayError, close};
#[cfg(feature = "server")]
pub use node::{Link, Listener, Net, NetConfig, PeerConn};
pub use noq::{ConnectionError, PathStats, RecvStream, SendStream, VarInt};
pub use peer::{
	Admission, Admit, ConnInfo, LinkState, PeerBook, PeerEvent, PeerEventKind, PeerInfo,
};
pub use proof::ProofDomain;
pub use race::{ParseWayError, Way};
