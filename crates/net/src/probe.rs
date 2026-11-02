//! Whose key answers at an address: a QUIC handshake taken as far as the
//! server presenting its certificate, with nothing pinned or sent.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use parking_lot::Mutex;

use crate::{
	NodeId,
	tls::{self, TlsOpts},
};

/// The node whose Ed25519 key `addr` presents for `alpn`.
///
/// The handshake
/// takes whichever it presents, then the probe closes the connection and
/// waits (up to `timeout`, as long as the handshake may take) for the
/// server's answering close, so the server lets the connection go at once
/// instead of holding its handshake slot until its deadline.
///
/// `None` when nothing answers in time, the server speaks no `alpn`, or
/// its key is not Ed25519. The TLS server name sent is `alpn` when that is
/// a DNS name (`tern`), else `stencil-node`.
pub async fn probe(addr: SocketAddr, alpn: &'static [u8], timeout: Duration) -> Option<NodeId> {
	let key = Arc::new(Mutex::new(None));
	let opts = TlsOpts {
		alpns:           vec![alpn],
		idle:            timeout,
		bidi:            0,
		uni:             0,
		early_data:      true,
		client_auth:     tls::ClientAuth::Off,
		max_udp_payload: tls::DEFAULT_UDP_PAYLOAD,
		congestion:      tls::Congestion::Cubic,
	};
	let config = tls::probe_key_config(Arc::clone(&key), &opts).ok()?;
	let local = if addr.is_ipv6() {
		SocketAddr::from(([0u16; 8], 0))
	} else {
		SocketAddr::from(([0u8; 4], 0))
	};
	let endpoint = noq::Endpoint::client(local).ok()?;
	let name = std::str::from_utf8(alpn)
		.ok()
		.filter(|name| rustls::pki_types::ServerName::try_from(*name).is_ok())
		.unwrap_or("stencil-node");
	if let Ok(connecting) = endpoint.connect_with(config, addr, name)
		&& let Ok(Ok(conn)) = tokio::time::timeout(timeout, connecting).await
	{
		conn.close(0u32.into(), b"probe");
		let _ = tokio::time::timeout(timeout, endpoint.wait_all_draining()).await;
	}
	*key.lock()
}

/// [`probe`] of every address in `addrs` in parallel, blocking until all
/// are done; in the order of `addrs`.
pub fn probe_all(
	addrs: &[SocketAddr],
	alpn: &'static [u8],
	timeout: Duration,
) -> Vec<Option<NodeId>> {
	let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
	else {
		return vec![None; addrs.len()];
	};
	runtime.block_on(async {
		let probes: Vec<_> = addrs
			.iter()
			.map(|&addr| {
				tokio::spawn(tracing::Instrument::instrument(
					probe(addr, alpn, timeout),
					tracing::debug_span!("remote_probe", address = %addr),
				))
			})
			.collect();
		let mut out = Vec::with_capacity(probes.len());
		for probe in probes {
			out.push(probe.await.unwrap_or(None));
		}
		out
	})
}
