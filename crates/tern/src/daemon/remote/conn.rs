//! One QUIC connection over either transport: direct UDP ([`noq`]) or iroh.
//! Both are noq underneath, so streams are the same types; only what the
//! remoting protocol uses is here.

use std::time::Duration;

use noq::{ConnectionError, PathId, RecvStream, SendStream, VarInt};

/// A connection, direct or over iroh.
#[derive(Clone, Debug)]
pub(super) enum Conn {
	/// Straight to the host's UDP port.
	Direct(noq::Connection),
	/// Through iroh: hole-punched or relayed, to an endpoint id.
	Iroh(iroh::endpoint::Connection),
}

impl Conn {
	/// Opens a bidirectional stream.
	pub(super) async fn open_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
		match self {
			Self::Direct(conn) => conn.open_bi().await,
			Self::Iroh(conn) => conn.open_bi().await,
		}
	}

	/// Opens a unidirectional stream.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	pub(super) async fn open_uni(&self) -> Result<SendStream, ConnectionError> {
		match self {
			Self::Direct(conn) => conn.open_uni().await,
			Self::Iroh(conn) => conn.open_uni().await,
		}
	}

	/// The next bidirectional stream the peer opens.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	pub(super) async fn accept_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
		match self {
			Self::Direct(conn) => conn.accept_bi().await,
			Self::Iroh(conn) => conn.accept_bi().await,
		}
	}

	/// The next unidirectional stream the peer opens.
	pub(super) async fn accept_uni(&self) -> Result<RecvStream, ConnectionError> {
		match self {
			Self::Direct(conn) => conn.accept_uni().await,
			Self::Iroh(conn) => conn.accept_uni().await,
		}
	}

	/// Closes the connection with an application `code` and `reason`.
	pub(super) fn close(&self, code: u32, reason: &[u8]) {
		match self {
			Self::Direct(conn) => conn.close(VarInt::from_u32(code), reason),
			Self::Iroh(conn) => conn.close(VarInt::from_u32(code), reason),
		}
	}

	/// Why the connection closed, once it has.
	pub(super) fn close_reason(&self) -> Option<ConnectionError> {
		match self {
			Self::Direct(conn) => conn.close_reason(),
			Self::Iroh(conn) => conn.close_reason(),
		}
	}

	/// The round-trip time of the path in use (direct: the one path; iroh:
	/// the selected one, relayed or direct).
	pub(super) fn rtt(&self) -> Option<Duration> {
		match self {
			Self::Direct(conn) => conn.rtt(PathId::ZERO),
			Self::Iroh(conn) => conn
				.paths()
				.iter()
				.find(|p| p.is_selected())
				.map(|p| p.rtt()),
		}
	}

	/// How many UDP datagrams the connection has received, over every path
	/// it had: a count that stands still while the host is not heard.
	pub(super) fn received(&self) -> u64 {
		match self {
			Self::Direct(conn) => conn.stats().udp_rx.datagrams,
			Self::Iroh(conn) => conn.stats().udp_rx.datagrams,
		}
	}

	/// How many stream frames the connection has received: a count that
	/// moves only while the host sends data, not keep-alives.
	pub(super) fn streamed(&self) -> u64 {
		match self {
			Self::Direct(conn) => conn.stats().frame_rx.stream,
			Self::Iroh(conn) => conn.stats().frame_rx.stream,
		}
	}

	/// Fills `output` with TLS keying material for `label` (RFC 5705);
	/// false before the handshake completed.
	pub(super) fn export_keying_material(
		&self,
		output: &mut [u8],
		label: &[u8],
		context: &[u8],
	) -> bool {
		match self {
			Self::Direct(conn) => conn.export_keying_material(output, label, context).is_ok(),
			Self::Iroh(conn) => conn.export_keying_material(output, label, context).is_ok(),
		}
	}
}
