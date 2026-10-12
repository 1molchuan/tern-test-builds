//! Typed transport and E2B refusals, shared by the lifecycle and envd clients.
//!
//! Status-specific variants let Tern distinguish authentication, absence and
//! limits without depending on provider-specific error messages.
//!
//! ```ignore
//! match client.get("sandbox") {
//!     Err(stencil_e2b::Error::NotFound) => forget_machine(),
//!     result => handle(result),
//! }
//! ```

use serde::Deserialize;

/// A failed E2B or envd request.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
	/// The supplied credential was refused, including after a bearer refresh.
	#[error("unauthorized")]
	Unauthorized,
	/// The sandbox, template or file does not exist.
	#[error("not found")]
	NotFound,
	/// The operation conflicts with the resource's current state.
	#[error("conflict: {0}")]
	Conflict(String),
	/// The provider's rate or resource limit was reached.
	#[error("limit reached: {0}")]
	Limit(String),
	/// Another API refusal, preserving its HTTP status and E2B envelope.
	#[error("E2B HTTP {status} ({code}): {message}")]
	Api {
		/// HTTP response status.
		status:  u16,
		/// E2B error code, or the HTTP status when no envelope was returned.
		code:    i64,
		/// Provider message, or the standard HTTP status text.
		message: String,
	},
	/// A transport, response-body or token-source failure.
	#[error("unreachable: {0}")]
	Unreachable(String),
	/// A successful response has an unexpected status or invalid JSON shape.
	#[error("malformed response: {0}")]
	Malformed(String),
}

/// The result of an E2B or envd operation.
pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Deserialize)]
struct Failure {
	code:    i64,
	message: String,
}

impl Error {
	/// Interprets the E2B error envelope, falling back to the HTTP reason
	/// phrase.
	pub(super) fn refusal(status: u16, body: &[u8]) -> Self {
		let failure = serde_json::from_slice::<Failure>(body).ok();
		let code = failure
			.as_ref()
			.map_or_else(|| i64::from(status), |failure| failure.code);
		let message = failure
			.map(|failure| failure.message)
			.filter(|message| !message.trim().is_empty())
			.unwrap_or_else(|| {
				ureq::http::StatusCode::from_u16(status)
					.ok()
					.and_then(|status| status.canonical_reason())
					.unwrap_or("Unknown HTTP status")
					.to_owned()
			});
		match status {
			401 => Self::Unauthorized,
			404 => Self::NotFound,
			409 => Self::Conflict(message),
			429 => Self::Limit(message),
			_ => Self::Api { status, code, message },
		}
	}
}
