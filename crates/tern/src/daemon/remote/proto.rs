//! The authentication handshake on the control stream, in
//! [`stencil_net::frame`]s.
//!
//! Before authentication only [`ClientMsg`] and [`ServerMsg`] travel, each
//! a `tern.remote` protobuf (`proto/remote.proto`, the schema between
//! builds; `crate::pb::remote` is its generated code) in the daemon's frame
//! format (`u32` length, payload) capped at [`MAX_AUTH_FRAME`]:
//!
//! 1. client → [`ClientMsg::Hello`]: handshake version, the user to act as,
//!    whether to try Tailscale, the SSH public keys it can sign with, and the
//!    chain it already carries;
//! 2. server → [`ServerMsg::Challenge`] (sign with key `key`), or straight
//!    [`ServerMsg::Accepted`] (Tailscale) or [`ServerMsg::Denied`];
//! 3. client → [`ClientMsg::Proof`]: an SSHSIG over
//!    [`stencil_net::proof::ssh::transcript`] in [`super::profile::DOMAIN`];
//! 4. server → `Accepted` with the identity chain, or `Denied`.
//!
//! On a connection whose ALPN is [`super::profile::ALPN_BOUND`] the client
//! skips the challenge's round trip: its hello carries the proof (`proof`,
//! by the first of `keys`, over the bound transcript,
//! [`super::profile::BOUND`]) and the daemon's hello (`greeting`), and the
//! host answers step 4 at once. A host that would let another of the keys
//! in challenges that one as in step 2, holding the greeting for the
//! session meanwhile.
//!
//! The enums here are the API; each converts to and from its message, and a
//! peer of another [`VERSION`] is served the same way, skipping what it does
//! not know (the compatibility notes in `proto/remote.proto`). Tern 0.3.0
//! and older spoke handshake version 1, JSON, which no build since reads:
//! [`read_server`] tells their answers apart, so a client can say what runs
//! there rather than that a message broke.
//!
//! From then on the control stream carries [`wire`](crate::daemon::wire)
//! frames; each server-opened unidirectional stream starts with the `u64`
//! id of the pane or screen sharing session it carries
//! ([`read_stream_header`](stencil_net::frame::read_stream_header)).

use std::io;

use bytes::Bytes;
use prost::Message as _;
use stencil_net::frame::{read_frame, write_frame};
use tokio::io::{AsyncRead, AsyncWrite};

use super::service::Service;
use crate::{
	daemon::{
		identity::{Hop, Identity},
		wire::DecodeError,
	},
	pb::{
		daemon as pbd, remote as pb,
		remote::{client_msg, server_msg},
	},
};

/// The handshake's version (1: JSON messages; 2: protobuf messages; 3:
/// the service says what it is, and updates over the link; 4: the hello
/// carries a pairing secret; 5: the hello carries a proof bound to the
/// connection and the daemon's hello).
///
/// Bumped when a message, a field or a value is added, never a gate: the
/// server serves a client of any version, skipping what it does not know.
pub(super) const VERSION: u32 = 5;
/// The largest frame accepted before authentication completes.
pub(super) const MAX_AUTH_FRAME: usize = 64 << 10;
/// What [`read_server`] says of an answer in JSON: the service there is
/// Tern 0.3.0 or older (handshake version 1), which answers a protobuf
/// hello with a JSON refusal.
const JSON_ERA: &str = "its Tern service is 0.3.0 or older, which can't talk to this Tern: \
                        replace that Tern there with a current one and restart the service";
/// [`ServerMsg::Denied`]'s reason for every refused authentication,
/// whatever the cause (the server's log says which): no key or identity
/// may log in, or the proof failed.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(super) const DENIED: &str = "permission denied";
/// [`ServerMsg::Denied`]'s reason when the client authenticated but its
/// session could not start (the login, PAM, the user's daemon).
pub(super) const NO_SESSION: &str = "the session could not start";

/// What a client says before it is authenticated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ClientMsg {
	/// The opening.
	Hello {
		/// [`VERSION`] as the client knows it.
		version:   u32,
		/// The local user to act as; the policy's default when `None`.
		user:      Option<String>,
		/// Try the peer's Tailscale identity first.
		tailscale: bool,
		/// SSH public keys (OpenSSH format) the client can sign with.
		keys:      Vec<String>,
		/// The chain the client already carries (claimed).
		prior:     Vec<Hop>,
		/// This connection updates the service ([`ClientMsg::Update`]
		/// follows the acceptance) rather than reaching a session.
		update:    bool,
		/// A one-time pairing secret (base64url) from the host's "Connect
		/// from mobile" code: the host authorizes the first of `keys` before
		/// challenging it (`super::pair`). `None` on every other connection.
		pair:      Option<String>,
		/// The proof sent ahead: an SSHSIG in PEM by the first of `keys`
		/// over [`super::profile::bound_transcript`], sent only on a
		/// connection whose ALPN is [`super::profile::ALPN_BOUND`]. `None`:
		/// the host challenges.
		proof:     Option<String>,
		/// The daemon's hello frame, sent beside `proof` for the host to hand
		/// to the session first, whichever way the login goes.
		greeting:  Option<Bytes>,
	},
	/// The signature the challenge asked for.
	Proof {
		/// An SSHSIG in PEM.
		signature: String,
	},
	/// Install this build and restart (on a connection whose hello said
	/// `update`, once accepted).
	Update(Build),
}

/// A build on the build service, as the client resolved it for the
/// service's target ([`Service::target`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Build {
	/// The build id (`YYYYMMDD-HHMMSS-<sha7>`).
	pub id:         String,
	/// The workspace version it carries.
	pub version:    String,
	/// The commit it was built from.
	pub commit:     String,
	/// When CI made it (RFC 3339).
	pub created_at: String,
	/// The archive's file name.
	pub name:       String,
	/// Its size in bytes.
	pub size:       u64,
	/// Its SHA-256, lowercase hex.
	pub sha256:     String,
	/// A short-lived link to it.
	pub download:   String,
}

/// What the server answers before the client is authenticated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ServerMsg {
	/// Sign [`stencil_net::proof::ssh::transcript`] with offered key `key`.
	Challenge {
		/// Fresh random bytes.
		nonce: [u8; 32],
		/// Index into the hello's `keys`.
		key:   u32,
		/// The user the proof is for (the default when the hello named
		/// none).
		user:  String,
	},
	/// Authenticated: the daemon protocol starts (or, on a connection
	/// whose hello said `update`, the update).
	Accepted {
		/// The chain, as the daemon records it.
		identity: Identity,
		/// What the service is; `None` from a build before updates over the
		/// link.
		service:  Option<Service>,
	},
	/// Not authenticated; the connection closes.
	Denied {
		/// A reason safe to tell an unauthenticated peer.
		reason: String,
		/// Why the session could not start, told only a peer that
		/// authenticated ([`NO_SESSION`]); empty otherwise.
		detail: String,
	},
	/// An update under way: bytes of the build downloaded so far.
	UpdateProgress {
		/// Downloaded.
		downloaded: u64,
		/// The build's size.
		size:       u64,
	},
	/// The update's end: `Ok(true)` installed (the service restarts as the
	/// new build once this went out), `Ok(false)` it runs that build
	/// already, `Err` why it installed nothing.
	Updated(Result<bool, String>),
}

/// A handshake message: either enum, as the bytes of its frame.
pub(super) trait Msg {
	/// The message's protobuf.
	fn encode(&self) -> Vec<u8>;
}

impl Msg for ClientMsg {
	fn encode(&self) -> Vec<u8> {
		pb::ClientMsg::from(self).encode_to_vec()
	}
}

impl Msg for ServerMsg {
	fn encode(&self) -> Vec<u8> {
		pb::ServerMsg::from(self).encode_to_vec()
	}
}

impl From<&ClientMsg> for pb::ClientMsg {
	fn from(msg: &ClientMsg) -> Self {
		let kind = match msg {
			ClientMsg::Hello {
				version,
				user,
				tailscale,
				keys,
				prior,
				update,
				pair,
				proof,
				greeting,
			} => client_msg::Kind::Hello(client_msg::Hello {
				version:   *version,
				user:      user.clone(),
				tailscale: *tailscale,
				keys:      keys.clone(),
				prior:     prior.iter().map(pbd::Hop::from).collect(),
				update:    *update,
				pair:      pair.clone(),
				proof:     proof.clone(),
				greeting:  greeting.clone(),
			}),
			ClientMsg::Proof { signature } => {
				client_msg::Kind::Proof(client_msg::Proof { signature: signature.clone() })
			},
			ClientMsg::Update(build) => {
				client_msg::Kind::Update(client_msg::Update { build: Some(build.into()) })
			},
		};
		Self { kind: Some(kind) }
	}
}

impl TryFrom<pb::ClientMsg> for ClientMsg {
	type Error = DecodeError;

	fn try_from(msg: pb::ClientMsg) -> Result<Self, DecodeError> {
		Ok(match msg.kind.ok_or(DecodeError::Unknown)? {
			client_msg::Kind::Hello(m) => Self::Hello {
				version:   m.version,
				user:      m.user,
				tailscale: m.tailscale,
				keys:      m.keys,
				prior:     m
					.prior
					.into_iter()
					.map(Hop::try_from)
					.collect::<Result<_, _>>()?,
				update:    m.update,
				pair:      m.pair,
				proof:     m.proof,
				greeting:  m.greeting,
			},
			client_msg::Kind::Proof(m) => Self::Proof { signature: m.signature },
			client_msg::Kind::Update(m) => Self::Update(m.build.ok_or(DecodeError::Malformed)?.into()),
		})
	}
}

impl From<&ServerMsg> for pb::ServerMsg {
	fn from(msg: &ServerMsg) -> Self {
		let kind = match msg {
			ServerMsg::Challenge { nonce, key, user } => {
				server_msg::Kind::Challenge(server_msg::Challenge {
					nonce: nonce.to_vec().into(),
					key:   *key,
					user:  user.clone(),
				})
			},
			ServerMsg::Accepted { identity, service } => {
				server_msg::Kind::Accepted(server_msg::Accepted {
					identity: Some(identity.into()),
					service:  service.as_ref().map(pb::Service::from),
				})
			},
			ServerMsg::Denied { reason, detail } => server_msg::Kind::Denied(server_msg::Denied {
				reason: reason.clone(),
				detail: detail.clone(),
			}),
			ServerMsg::UpdateProgress { downloaded, size } => {
				server_msg::Kind::UpdateProgress(server_msg::UpdateProgress {
					downloaded: *downloaded,
					size:       *size,
				})
			},
			ServerMsg::Updated(outcome) => server_msg::Kind::Updated(match outcome {
				Ok(installed) => server_msg::Updated { error: String::new(), current: !installed },
				Err(error) => server_msg::Updated { error: error.clone(), current: false },
			}),
		};
		Self { kind: Some(kind) }
	}
}

impl TryFrom<pb::ServerMsg> for ServerMsg {
	type Error = DecodeError;

	/// A nonce not of 32 bytes or a missing chain is malformed.
	fn try_from(msg: pb::ServerMsg) -> Result<Self, DecodeError> {
		Ok(match msg.kind.ok_or(DecodeError::Unknown)? {
			server_msg::Kind::Challenge(m) => Self::Challenge {
				nonce: *m.nonce.as_array().ok_or(DecodeError::Malformed)?,
				key:   m.key,
				user:  m.user,
			},
			server_msg::Kind::Accepted(m) => Self::Accepted {
				identity: m.identity.ok_or(DecodeError::Malformed)?.try_into()?,
				service:  m.service.map(Service::from),
			},
			server_msg::Kind::Denied(m) => Self::Denied { reason: m.reason, detail: m.detail },
			server_msg::Kind::UpdateProgress(m) => {
				Self::UpdateProgress { downloaded: m.downloaded, size: m.size }
			},
			server_msg::Kind::Updated(m) if m.error.is_empty() => Self::Updated(Ok(!m.current)),
			server_msg::Kind::Updated(m) => Self::Updated(Err(m.error)),
		})
	}
}

impl From<&Build> for pb::Build {
	fn from(b: &Build) -> Self {
		Self {
			id:         b.id.clone(),
			version:    b.version.clone(),
			commit:     b.commit.clone(),
			created_at: b.created_at.clone(),
			name:       b.name.clone(),
			size:       b.size,
			sha256:     b.sha256.clone(),
			download:   b.download.clone(),
		}
	}
}

impl From<pb::Build> for Build {
	fn from(b: pb::Build) -> Self {
		Self {
			id:         b.id,
			version:    b.version,
			commit:     b.commit,
			created_at: b.created_at,
			name:       b.name,
			size:       b.size,
			sha256:     b.sha256,
			download:   b.download,
		}
	}
}

impl From<&Service> for pb::Service {
	fn from(s: &Service) -> Self {
		Self {
			version: s.version.clone(),
			commit:  s.commit.clone(),
			target:  s.target.clone(),
			system:  s.system,
			updates: s.updates,
		}
	}
}

impl From<pb::Service> for Service {
	fn from(s: pb::Service) -> Self {
		Self {
			version: s.version,
			commit:  s.commit,
			target:  s.target,
			system:  s.system,
			updates: s.updates,
		}
	}
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl From<&crate::update::Offer> for Build {
	fn from(offer: &crate::update::Offer) -> Self {
		Self {
			id:         offer.release.id.clone(),
			version:    offer.release.version.clone(),
			commit:     offer.release.commit.clone(),
			created_at: offer.release.created_at.clone(),
			name:       offer.name.clone(),
			size:       offer.size,
			sha256:     offer.sha256.clone(),
			download:   offer.download.clone(),
		}
	}
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl From<Build> for crate::update::Offer {
	fn from(b: Build) -> Self {
		Self {
			release:       crate::update::Release {
				id:         b.id,
				version:    b.version,
				commit:     b.commit,
				created_at: b.created_at,
			},
			name:          b.name,
			size:          b.size,
			sha256:        b.sha256,
			download:      b.download,
			// A window resolves the build for the service's target, not from
			// the build the service runs: no patch.
			patch:         None,
			patch_pending: false,
		}
	}
}

/// Reads one client message.
///
/// # Errors
/// When the stream fails, or the frame is too large or not a message this
/// build handles.
#[cfg(any(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")), test))]
pub(super) async fn read_client(r: &mut (impl AsyncRead + Unpin)) -> io::Result<ClientMsg> {
	let payload = read_frame(r, MAX_AUTH_FRAME).await?;
	decode::<pb::ClientMsg, _>(&payload)
}

/// Reads one server message.
///
/// # Errors
/// When the stream fails or ends, or with [`io::ErrorKind::InvalidData`]
/// when the host answered what this build doesn't read: a frame too large,
/// not a message this build handles, or a Tern 0.3.0 or older's JSON.
pub(super) async fn read_server(r: &mut (impl AsyncRead + Unpin)) -> io::Result<ServerMsg> {
	let payload = read_frame(r, MAX_AUTH_FRAME).await?;
	// A JSON object's `{` would be field 15 as a group: no `ServerMsg`
	// starts so.
	if payload.first() == Some(&b'{') {
		return Err(io::Error::new(io::ErrorKind::InvalidData, JSON_ERA));
	}
	decode::<pb::ServerMsg, _>(&payload)
}

/// A frame's payload as a handshake message: a message this build does not
/// know is as much an error as a broken one, since every step expects a
/// particular message.
fn decode<P: prost::Message + Default, M: TryFrom<P, Error = DecodeError>>(
	payload: &[u8],
) -> io::Result<M> {
	let invalid =
		|e: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidData, e.to_string());
	let pb = P::decode(payload).map_err(|e| invalid(&e))?;
	M::try_from(pb).map_err(|e| invalid(&e))
}

/// Writes one handshake message.
///
/// # Errors
/// When the stream fails.
pub(super) async fn write_msg(w: &mut (impl AsyncWrite + Unpin), msg: &impl Msg) -> io::Result<()> {
	write_frame(w, &msg.encode()).await
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::daemon::identity::Method;

	#[tokio::test(flavor = "current_thread")]
	async fn handshake_messages_round_trip_and_big_frames_are_refused() {
		let messages = [
			ClientMsg::Hello {
				version:   VERSION,
				user:      Some(String::from("root")),
				tailscale: true,
				keys:      vec![String::from("ssh-ed25519 AAAA me")],
				prior:     vec![Hop::new("me", Method::Local, "", "laptop", "me")],
				update:    true,
				pair:      Some(String::from("c2VjcmV0")),
				proof:     Some(String::from("-----BEGIN SSH SIGNATURE-----")),
				greeting:  Some(Bytes::from_static(b"\x01\x02")),
			},
			ClientMsg::Proof { signature: String::from("-----BEGIN SSH SIGNATURE-----") },
			ClientMsg::Update(build()),
		];
		for message in messages {
			let mut buf = Vec::new();
			write_msg(&mut buf, &message).await.expect("write");
			let back = read_client(&mut buf.as_slice()).await.expect("read");
			assert_eq!(back, message);
		}
		let answers = [
			ServerMsg::Challenge { nonce: [7; 32], key: 1, user: String::from("me") },
			ServerMsg::Accepted { identity: Identity::local(), service: None },
			ServerMsg::Accepted { identity: Identity::local(), service: Some(service()) },
			ServerMsg::Denied { reason: String::from("no"), detail: String::new() },
			ServerMsg::Denied {
				reason: String::from(NO_SESSION),
				detail: String::from("/home/u/.config/tern: not private"),
			},
			ServerMsg::UpdateProgress { downloaded: 1 << 20, size: 40 << 20 },
			ServerMsg::Updated(Ok(true)),
			ServerMsg::Updated(Ok(false)),
			ServerMsg::Updated(Err(String::from("The downloaded update doesn't match its checksum."))),
		];
		for answer in answers {
			let mut buf = Vec::new();
			write_msg(&mut buf, &answer).await.expect("write");
			let back = read_server(&mut buf.as_slice()).await.expect("read");
			assert_eq!(back, answer);
		}
		let mut huge = Vec::new();
		write_frame(&mut huge, &vec![b' '; MAX_AUTH_FRAME + 1])
			.await
			.expect("write");
		assert!(read_server(&mut huge.as_slice()).await.is_err(), "pre-auth frames are capped");
	}

	/// A build as the client resolves it.
	fn build() -> Build {
		Build {
			id:         String::from("20261006-103200-abcdef0"),
			version:    String::from("0.5.2"),
			commit:     String::from("abcdef0123456789"),
			created_at: String::from("2026-10-06T10:32:00Z"),
			name:       String::from("Tern-0.5.2-linux-x86_64.tar.gz"),
			size:       40 << 20,
			sha256:     "a".repeat(64),
			download:   String::from("https://r2.example/tern.tar.gz?sig=x"),
		}
	}

	/// A user's own service on Linux that takes updates over the link.
	fn service() -> Service {
		Service {
			version: String::from("0.5.1"),
			commit:  String::from("0123456789abcdef"),
			target:  String::from("linux-x86_64"),
			system:  false,
			updates: true,
		}
	}

	/// What builds from before updates over the link send reads as no
	/// update asked for and no service said; an update without its build is
	/// refused.
	#[tokio::test(flavor = "current_thread")]
	async fn older_peers_ask_for_no_update_and_say_no_service() {
		// An older client's hello: no `update` field.
		let old_hello = pb::ClientMsg {
			kind: Some(client_msg::Kind::Hello(client_msg::Hello {
				version: 2,
				..client_msg::Hello::default()
			})),
		};
		let mut buf = Vec::new();
		write_frame(&mut buf, &old_hello.encode_to_vec())
			.await
			.expect("write");
		let ClientMsg::Hello { update, pair, proof, greeting, .. } =
			read_client(&mut buf.as_slice()).await.expect("read")
		else {
			panic!("not a hello");
		};
		assert!(!update, "an older client never asks for an update");
		assert_eq!(pair, None, "an older client never pairs");
		assert_eq!((proof, greeting), (None, None), "an older client sends no proof ahead");
		// An older service's acceptance: no service.
		let old_accepted = pb::ServerMsg {
			kind: Some(server_msg::Kind::Accepted(server_msg::Accepted {
				identity: Some((&Identity::local()).into()),
				service:  None,
			})),
		};
		let mut buf = Vec::new();
		write_frame(&mut buf, &old_accepted.encode_to_vec())
			.await
			.expect("write");
		assert_eq!(read_server(&mut buf.as_slice()).await.expect("read"), ServerMsg::Accepted {
			identity: Identity::local(),
			service:  None,
		});
		// An update without its build is malformed.
		let empty =
			pb::ClientMsg { kind: Some(client_msg::Kind::Update(client_msg::Update { build: None })) };
		let mut buf = Vec::new();
		write_frame(&mut buf, &empty.encode_to_vec())
			.await
			.expect("write");
		assert!(read_client(&mut buf.as_slice()).await.is_err());
	}

	#[tokio::test(flavor = "current_thread")]
	async fn frames_that_are_not_messages_are_refused() {
		let framed = |payload: &[u8]| {
			let mut buf = Vec::new();
			buf.extend_from_slice(&u32::try_from(payload.len()).expect("short").to_le_bytes());
			buf.extend_from_slice(payload);
			buf
		};
		// A kind this build does not know, and not protobuf at all.
		let unknown = framed(&pb::ClientMsg { kind: None }.encode_to_vec());
		assert!(read_client(&mut unknown.as_slice()).await.is_err());
		assert!(read_server(&mut unknown.as_slice()).await.is_err());
		let garbage = framed(&[0xff, 0xff, 0xff, 0xff]);
		assert!(read_client(&mut garbage.as_slice()).await.is_err());
		assert!(read_server(&mut garbage.as_slice()).await.is_err());
		// A short nonce, and an acceptance without a chain.
		let short = framed(
			&pb::ServerMsg {
				kind: Some(server_msg::Kind::Challenge(server_msg::Challenge {
					nonce: vec![7; 31].into(),
					key:   0,
					user:  String::new(),
				})),
			}
			.encode_to_vec(),
		);
		assert!(read_server(&mut short.as_slice()).await.is_err());
		let nobody = framed(
			&pb::ServerMsg {
				kind: Some(server_msg::Kind::Accepted(server_msg::Accepted {
					identity: None,
					service:  None,
				})),
			}
			.encode_to_vec(),
		);
		assert!(read_server(&mut nobody.as_slice()).await.is_err());
	}
}
