//! A relay on loopback, with TLS: the real relay core
//! ([`crate::relay::server`]) behind a self-signed certificate for
//! `127.0.0.1`, which a test's nodes trust by pinning it.
//!
//! # Example
//! ```ignore
//! let relay = LoopbackRelay::start().await?;
//! let url = relay.url(); // https://127.0.0.1:<port>
//! relay.relay().disconnect(&node); // the node loses its link
//! relay.restart().await?; // every node is asked back
//! ```

use std::{
	io,
	net::{Ipv4Addr, SocketAddr},
	sync::Arc,
	time::Duration,
};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::{net::TcpListener, task::JoinHandle};

use crate::relay::server::{Relay, RelayConfig, server_tls};

/// How long a restart waits for the old relay's links to close.
const RESTART_GRACE: Duration = Duration::from_secs(3);

/// A relay serving on `127.0.0.1` until dropped.
pub struct LoopbackRelay {
	/// The relay core now serving.
	relay:   Relay,
	/// Where it listens.
	addr:    SocketAddr,
	/// Its self-signed certificate (for `127.0.0.1`).
	cert:    CertificateDer<'static>,
	/// Its TLS configuration.
	tls:     Arc<rustls::ServerConfig>,
	/// What it was made with (a restart makes the next core the same way).
	config:  RelayConfig,
	/// The accept loop, which hands the listener back when the relay stops.
	serving: Option<JoinHandle<TcpListener>>,
}

impl LoopbackRelay {
	/// A relay with the default limits, open to every node.
	///
	/// # Errors
	/// When the certificate cannot be made or the port cannot be bound.
	pub async fn start() -> io::Result<Self> {
		Self::start_with(RelayConfig::default()).await
	}

	/// A relay made with `config`.
	///
	/// # Errors
	/// When the certificate cannot be made or the port cannot be bound.
	pub async fn start_with(config: RelayConfig) -> io::Result<Self> {
		let minted = rcgen::generate_simple_self_signed(vec![String::from("127.0.0.1")])
			.map_err(io::Error::other)?;
		let cert = minted.cert.der().clone();
		let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(minted.signing_key.serialize_der()));
		let tls = server_tls(vec![cert.clone()], key).map_err(io::Error::other)?;
		let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
		let addr = listener.local_addr()?;
		let relay = Relay::new(config.clone());
		let serving = Some(serve(&relay, listener, &tls));
		Ok(Self { relay, addr, cert, tls, config, serving })
	}

	/// The relay's URL, as a node's `Infra` names it.
	///
	/// # Panics
	/// Never: a socket address is a valid URL authority.
	pub fn url(&self) -> url::Url {
		url::Url::parse(&format!("https://{}", self.addr)).expect("a loopback address is a URL host")
	}

	/// Where it listens.
	pub const fn addr(&self) -> SocketAddr {
		self.addr
	}

	/// The certificate a node must trust to reach it.
	pub const fn cert(&self) -> &CertificateDer<'static> {
		&self.cert
	}

	/// The relay core now serving: its metrics, and `disconnect` to cut a
	/// node's link.
	pub const fn relay(&self) -> &Relay {
		&self.relay
	}

	/// Restarts the relay on the same port: the old core asks every node
	/// to come back and closes their links, a fresh core takes over.
	///
	/// # Errors
	/// When the accept loop cannot be joined (it panicked).
	pub async fn restart(&mut self) -> io::Result<()> {
		self.relay.shutdown(RESTART_GRACE).await;
		let listener = match self.serving.take() {
			Some(serving) => serving.await.map_err(io::Error::other)?,
			None => TcpListener::bind(self.addr).await?,
		};
		self.relay = Relay::new(self.config.clone());
		self.serving = Some(serve(&self.relay, listener, &self.tls));
		Ok(())
	}
}

impl std::fmt::Debug for LoopbackRelay {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("LoopbackRelay")
			.field("addr", &self.addr)
			.field("relay", &self.relay)
			.finish_non_exhaustive()
	}
}

impl Drop for LoopbackRelay {
	fn drop(&mut self) {
		if let Some(serving) = self.serving.take() {
			serving.abort();
		}
	}
}

/// Runs `relay`'s accept loop on `listener` until it stops, then hands the
/// listener back.
fn serve(
	relay: &Relay,
	listener: TcpListener,
	tls: &Arc<rustls::ServerConfig>,
) -> JoinHandle<TcpListener> {
	let relay = relay.clone();
	let tls = Arc::clone(tls);
	tokio::spawn(async move {
		relay.serve(&listener, tls).await;
		listener
	})
}

#[cfg(test)]
mod tests {
	use http::{HeaderName, HeaderValue, header::SEC_WEBSOCKET_PROTOCOL};
	use rustls::pki_types::ServerName;
	use tokio_websockets::{ClientBuilder, Message};

	use super::*;
	use crate::relay::{
		RelayIdentity,
		proto::{self, AUTH_HEADER, EXPORTED, EXPORTER_LABEL, Frame, PROTOCOL, Reason},
		ws,
	};

	/// The first frame of the next message on `stream`.
	async fn first_frame<S>(stream: &mut tokio_websockets::WebSocketStream<S>) -> Vec<u8>
	where
		S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
	{
		let message = tokio::time::timeout(Duration::from_secs(5), ws::next(stream))
			.await
			.expect("a message within five seconds")
			.expect("open")
			.expect("a message");
		message.into_payload().to_vec()
	}

	/// A node reaches the loopback relay over real TLS, proves its id
	/// over the session's exported keying material without a challenge,
	/// and is asked back when the relay restarts.
	#[tokio::test]
	async fn a_node_registers_over_tls_by_its_exporter_and_hears_a_restart() {
		let mut relay = LoopbackRelay::start().await.expect("relay");
		let mut roots = rustls::RootCertStore::empty();
		roots.add(relay.cert().clone()).expect("root");
		let provider = Arc::new(rustls::crypto::ring::default_provider());
		let mut config = rustls::ClientConfig::builder_with_provider(provider)
			.with_safe_default_protocol_versions()
			.expect("versions")
			.with_root_certificates(roots)
			.with_no_client_auth();
		config.alpn_protocols = vec![b"http/1.1".to_vec()];
		let tcp = tokio::net::TcpStream::connect(relay.addr())
			.await
			.expect("tcp");
		let name = ServerName::from(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
		let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
			.connect(name, tcp)
			.await
			.expect("tls");
		let material = tls
			.get_ref()
			.1
			.export_keying_material([0u8; EXPORTED], EXPORTER_LABEL, None)
			.expect("exporter");
		let key = RelayIdentity::ephemeral().expect("key");
		let proof = proto::exporter_proof(&key, &material);
		let (mut link, _) = ClientBuilder::new()
			.uri(&format!("wss://{}{}", relay.addr(), proto::PATH))
			.expect("uri")
			.add_header(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(PROTOCOL))
			.expect("protocol")
			.add_header(
				HeaderName::from_static(AUTH_HEADER),
				HeaderValue::from_str(&proof).expect("value"),
			)
			.expect("auth")
			.connect_on(tls)
			.await
			.expect("upgraded");
		let welcome = first_frame(&mut link).await;
		assert!(
			matches!(proto::frames(&welcome).next(), Some(Ok(Frame::Welcome { .. }))),
			"registered at once"
		);
		assert_eq!(relay.relay().metrics().registrations_exporter, 1);

		relay.restart().await.expect("restart");
		let closing = first_frame(&mut link).await;
		let Some(Ok(Frame::Closing { reason, retry_after })) = proto::frames(&closing).next() else {
			panic!("a closing frame");
		};
		assert_eq!(reason, Reason::Restarting);
		assert!(retry_after <= Duration::from_secs(2));
		let _ = ws::send(&mut link, Message::close(None, "")).await;
		let again = tokio::net::TcpStream::connect(relay.addr()).await;
		assert!(again.is_ok(), "the restarted relay listens on the same port");
	}
}
