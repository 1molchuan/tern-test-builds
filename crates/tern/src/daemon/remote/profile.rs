//! Tern's constants for the stencil-net primitives: the ALPN its QUIC
//! connections speak, their TLS and transport settings, and the proof
//! domain its logins sign in. Changing any of them breaks every Tern host
//! and client released before.

use std::time::Duration;

use stencil_net::{
	ProofDomain,
	tls::{ClientAuth, DEFAULT_UDP_PAYLOAD, TlsOpts},
};

/// The ALPN protocol both sides speak.
pub(super) const ALPN: &[u8] = b"tern";

/// Tern's proofs: the exporter label, SSHSIG namespace and transcript tag
/// every released Tern signs and checks.
pub(super) const DOMAIN: ProofDomain = ProofDomain {
	exporter_label:   b"EXPORTER-tern-auth",
	sshsig_namespace: "tern-auth@stencil.so",
	transcript_tag:   b"tern-auth-v1\0",
};

/// Tern's QUIC settings with idle timeout `idle`: its [`ALPN`], 0-RTT both
/// ways (the first flight carries only the client's hello; nothing acts on
/// it before the exporter-bound proof), and one control stream per client
/// toward the host plus one spare (the host opens the rest).
pub(super) fn tls(idle: Duration) -> TlsOpts {
	TlsOpts {
		alpns: vec![ALPN],
		idle,
		bidi: 2,
		uni: 0,
		early_data: true,
		client_auth: ClientAuth::Off,
		max_udp_payload: DEFAULT_UDP_PAYLOAD,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// What every released Tern put on the wire (base `14aba97f3`:
	/// `tls::ALPN`, `tls::EXPORTER_LABEL`, `auth::NAMESPACE`, the
	/// transcript's tag).
	#[test]
	fn the_constants_are_the_released_ones() {
		assert_eq!(ALPN, b"tern");
		assert_eq!(DOMAIN.exporter_label, b"EXPORTER-tern-auth");
		assert_eq!(DOMAIN.sshsig_namespace, "tern-auth@stencil.so");
		assert_eq!(DOMAIN.transcript_tag, b"tern-auth-v1\0");
		let opts = tls(Duration::from_secs(30));
		assert_eq!(
			(opts.alpns, opts.bidi, opts.uni, opts.early_data),
			(vec![&b"tern"[..]], 2, 0, true)
		);
	}
}
