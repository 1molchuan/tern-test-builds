//! The client of cloud.stencil.so's machine broker.
//!
//! Every call is one bearer-authenticated request to `/api/machines…` on
//! [`cloud_url`]; the account's access token ([`Access`]) is fetched once
//! and reused for forty minutes, and a 401 drops it and retries the
//! request once with a fresh one. Statuses map to [`CloudError`]; the
//! bodies are [`Machine`]s.

use std::{
	fmt,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;

use crate::{
	account::{self, Access},
	settings::cloud::MachineSize,
};

/// Environment variable naming another broker origin (a local one in
/// development).
pub const CLOUD_URL_ENV: &str = "TERN_CLOUD_URL";

/// The broker when [`CLOUD_URL_ENV`] is unset.
pub const DEFAULT_CLOUD_URL: &str = "https://cloud.stencil.so";

/// The budget of a request to the broker.
const API_TIMEOUT: Duration = Duration::from_secs(30);

/// The budget of a bootstrap request: the broker waits for the machine's
/// bootstrap script.
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(200);

/// How long a token is reused (`Access::token` refreshes the session on
/// every call; tokens last an hour).
const TOKEN_FOR: Duration = Duration::from_mins(40);

/// How long a request waits for the account worker's access token.
const TOKEN_WAIT: Duration = Duration::from_secs(60);

/// The broker's origin: [`CLOUD_URL_ENV`] when set, else
/// [`DEFAULT_CLOUD_URL`]; without a trailing slash.
pub fn cloud_url() -> String {
	origin(std::env::var(CLOUD_URL_ENV).ok())
}

/// [`cloud_url`] for the variable's value `set`.
fn origin(set: Option<String>) -> String {
	set.map(|v| v.trim().trim_end_matches('/').to_owned())
		.filter(|v| !v.is_empty())
		.unwrap_or_else(|| DEFAULT_CLOUD_URL.to_owned())
}

/// A machine the broker runs for the account.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Machine {
	/// The broker's id for it.
	pub id:          String,
	/// The project name it was created for.
	pub name:        String,
	/// Its size on the wire ([`MachineSize::wire`]).
	pub size:        String,
	/// Where it stands.
	pub state:       MachineState,
	/// The iroh endpoint id of its `tern remote serve`, once bootstrapped.
	pub endpoint_id: Option<String>,
	/// Why it failed, when it did.
	pub error:       Option<String>,
	/// When it was created (Unix seconds).
	pub created_at:  i64,
	/// When it was released (Unix seconds), once it was.
	pub released_at: Option<i64>,
}

/// Where a [`Machine`] stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MachineState {
	/// boat.dev is still starting it.
	Provisioning,
	/// Up; reachable once bootstrapped.
	Running,
	/// Deleted at boat.dev.
	Released,
}

/// Why a request to the broker failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloudError {
	/// The broker did not accept the account's token (401).
	SignedOut,
	/// The account has no `cloud` grant (403 `waitlisted`).
	NoAccess,
	/// No such machine (404, 410).
	Gone,
	/// Any other refusal, with the broker's error code and message.
	Refused {
		/// The HTTP status.
		status:  u16,
		/// The broker's `error` code.
		code:    String,
		/// The broker's `message`, else the code.
		message: String,
	},
	/// The broker did not answer (network, timeout, an unreadable body).
	Unreachable(String),
}

impl fmt::Display for CloudError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::SignedOut => f.write_str("Sign in to Stencil again"),
			Self::NoAccess => f.write_str("This Stencil account has no access to Stencil Cloud"),
			Self::Gone => f.write_str("This machine is gone"),
			Self::Refused { message, .. } => f.write_str(message),
			Self::Unreachable(why) => write!(f, "Could not reach Stencil Cloud: {why}"),
		}
	}
}

impl std::error::Error for CloudError {}

/// The Tern archive a machine installs: a short-lived link and its
/// SHA-256 (`update::Offer`'s, or the development override).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
	/// A presigned GET for the archive.
	pub url:    String,
	/// Its SHA-256, lowercase hex.
	pub sha256: String,
}

/// The broker's error body.
#[derive(Deserialize)]
struct Failure {
	#[serde(default)]
	error:   String,
	#[serde(default)]
	message: Option<String>,
}

/// `GET /api/machines`'s body.
#[derive(Deserialize)]
struct Machines {
	machines: Vec<Machine>,
}

/// Maps a non-2xx answer to the error it means.
fn refusal(status: u16, body: &[u8]) -> CloudError {
	let failure = serde_json::from_slice::<Failure>(body).ok();
	let code = failure
		.as_ref()
		.map_or_else(String::new, |f| f.error.clone());
	match status {
		401 => CloudError::SignedOut,
		403 if code == "waitlisted" => CloudError::NoAccess,
		404 | 410 => CloudError::Gone,
		_ => {
			let code = if code.is_empty() {
				format!("http_{status}")
			} else {
				code
			};
			let message = failure
				.and_then(|f| f.message)
				.filter(|m| !m.trim().is_empty())
				.unwrap_or_else(|| code.clone());
			CloudError::Refused { status, code, message }
		},
	}
}

/// Reads a [`Machine`] out of a 2xx body.
fn machine(body: &[u8]) -> Result<Machine, CloudError> {
	serde_json::from_slice(body)
		.map_err(|e| CloudError::Unreachable(format!("the answer is not a machine: {e}")))
}

/// A request's method and body.
enum Verb {
	Get,
	Post(Option<String>),
	Delete,
}

/// The broker client of one window.
#[derive(Debug)]
pub struct Client {
	/// The broker's origin, without a trailing slash.
	base:   String,
	/// The account's tokens.
	access: Access,
	/// The token in use and when it was fetched.
	token:  Mutex<Option<(String, Instant)>>,
}

impl Client {
	/// A client of [`cloud_url`] signing with `access`'s tokens.
	pub fn new(access: Access) -> Self {
		Self { base: cloud_url(), access, token: Mutex::new(None) }
	}

	/// The account's machines, newest first as the broker lists them.
	///
	/// # Errors
	/// The broker refused or did not answer.
	pub fn list(&self) -> Result<Vec<Machine>, CloudError> {
		let body = self.request(&Verb::Get, "/api/machines", API_TIMEOUT)?;
		serde_json::from_slice::<Machines>(&body)
			.map(|m| m.machines)
			.map_err(|e| CloudError::Unreachable(format!("the answer is not a machine list: {e}")))
	}

	/// Asks for a machine of `size` for the project `name`; it is
	/// provisioning.
	///
	/// # Errors
	/// The broker refused (the cap, no Boat key) or did not answer.
	pub fn create(&self, name: &str, size: MachineSize) -> Result<Machine, CloudError> {
		let body = json!({ "name": name, "size": size.wire() }).to_string();
		machine(&self.request(&Verb::Post(Some(body)), "/api/machines", API_TIMEOUT)?)
	}

	/// The machine `id` as it stands.
	///
	/// # Errors
	/// [`CloudError::Gone`] for an unknown id; the broker refused or did
	/// not answer.
	pub fn get(&self, id: &str) -> Result<Machine, CloudError> {
		machine(&self.request(&Verb::Get, &format!("/api/machines/{id}"), API_TIMEOUT)?)
	}

	/// Authorizes the device key `key_line` on machine `id` and installs
	/// `build`'s Tern there as a service; the machine returned has its
	/// endpoint id.
	///
	/// # Errors
	/// The bootstrap script failed (the broker's message), or the broker
	/// refused or did not answer.
	pub fn bootstrap(&self, id: &str, key_line: &str, build: &Build) -> Result<Machine, CloudError> {
		let body = json!({
			"key": key_line,
			"tern": { "url": build.url, "sha256": build.sha256 },
		})
		.to_string();
		machine(&self.request(
			&Verb::Post(Some(body)),
			&format!("/api/machines/{id}/bootstrap"),
			BOOTSTRAP_TIMEOUT,
		)?)
	}

	/// Tells the broker machine `id` is still in use.
	///
	/// # Errors
	/// [`CloudError::Gone`] once it was released; the broker refused or
	/// did not answer.
	pub fn heartbeat(&self, id: &str) -> Result<Machine, CloudError> {
		machine(&self.request(
			&Verb::Post(None),
			&format!("/api/machines/{id}/heartbeat"),
			API_TIMEOUT,
		)?)
	}

	/// Releases machine `id`: deleted at boat.dev.
	///
	/// # Errors
	/// [`CloudError::Gone`] for an unknown id; the broker refused or did
	/// not answer.
	pub fn release(&self, id: &str) -> Result<Machine, CloudError> {
		machine(&self.request(&Verb::Delete, &format!("/api/machines/{id}"), API_TIMEOUT)?)
	}

	/// The token to sign with: the cached one while it is fresh, else a
	/// new one from the account worker.
	fn token(&self) -> Result<String, CloudError> {
		let mut slot = self.token.lock();
		if let Some((token, since)) = slot.as_ref()
			&& since.elapsed() < TOKEN_FOR
		{
			return Ok(token.clone());
		}
		let token = self
			.access
			.token(TOKEN_WAIT)
			.map_err(CloudError::Unreachable)?;
		*slot = Some((token.clone(), Instant::now()));
		Ok(token)
	}

	/// Sends `verb` to `path` within `timeout`: a 2xx body. A 401 drops the
	/// cached token and tries once more with a fresh one.
	fn request(&self, verb: &Verb, path: &str, timeout: Duration) -> Result<Vec<u8>, CloudError> {
		let _span = tracing::debug_span!("cloud_http", path).entered();
		let token = self.token()?;
		match self.send(verb, path, timeout, &token) {
			Err(CloudError::SignedOut) => {
				*self.token.lock() = None;
				let token = self.token()?;
				self.send(verb, path, timeout, &token)
			},
			done => done,
		}
	}

	/// One request signed with `token`.
	fn send(
		&self,
		verb: &Verb,
		path: &str,
		timeout: Duration,
		token: &str,
	) -> Result<Vec<u8>, CloudError> {
		let agent = account::http_agent(Some(timeout));
		let url = format!("{}{path}", self.base);
		let bearer = format!("Bearer {token}");
		let unreachable = |e: ureq::Error| CloudError::Unreachable(e.to_string());
		let mut response = match verb {
			Verb::Get => agent
				.get(&url)
				.header("Authorization", &bearer)
				.header("Accept", "application/json")
				.call()
				.map_err(unreachable)?,
			Verb::Post(body) => agent
				.post(&url)
				.header("Authorization", &bearer)
				.header("Accept", "application/json")
				.header("Content-Type", "application/json")
				.send(body.as_deref().unwrap_or(""))
				.map_err(unreachable)?,
			Verb::Delete => agent
				.delete(&url)
				.header("Authorization", &bearer)
				.header("Accept", "application/json")
				.call()
				.map_err(unreachable)?,
		};
		let status = response.status().as_u16();
		let body = response
			.body_mut()
			.read_to_vec()
			.map_err(|e| CloudError::Unreachable(format!("could not read the answer: {e}")))?;
		if (200..300).contains(&status) {
			Ok(body)
		} else {
			Err(refusal(status, &body))
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn statuses_map_to_errors() {
		assert_eq!(
			refusal(401, br#"{"error":"unauthenticated","authOrigin":"https://auth"}"#),
			CloudError::SignedOut
		);
		assert_eq!(
			refusal(403, br#"{"error":"waitlisted","authOrigin":"https://auth"}"#),
			CloudError::NoAccess
		);
		assert_eq!(
			refusal(403, br#"{"error":"forbidden","message":"Not yours"}"#),
			CloudError::Refused {
				status:  403,
				code:    String::from("forbidden"),
				message: String::from("Not yours"),
			}
		);
		assert_eq!(refusal(404, b"not found"), CloudError::Gone);
		assert_eq!(refusal(410, b""), CloudError::Gone);
		assert_eq!(refusal(503, br#"{"error":"machines_unavailable"}"#), CloudError::Refused {
			status:  503,
			code:    String::from("machines_unavailable"),
			message: String::from("machines_unavailable"),
		});
		assert_eq!(refusal(502, b"<html>bad gateway</html>"), CloudError::Refused {
			status:  502,
			code:    String::from("http_502"),
			message: String::from("http_502"),
		});
	}

	#[test]
	fn errors_explain_themselves() {
		assert_eq!(CloudError::SignedOut.to_string(), "Sign in to Stencil again");
		assert_eq!(
			CloudError::NoAccess.to_string(),
			"This Stencil account has no access to Stencil Cloud"
		);
		assert_eq!(
			CloudError::Refused {
				status:  429,
				code:    String::from("too_many"),
				message: String::from("Release a machine first"),
			}
			.to_string(),
			"Release a machine first"
		);
		assert_eq!(
			CloudError::Unreachable(String::from("timed out")).to_string(),
			"Could not reach Stencil Cloud: timed out"
		);
	}

	#[test]
	fn machines_decode_from_the_wire() {
		let body = br#"{"machines":[
			{"id":"m_1","name":"stencil","size":"default","state":"provisioning",
			 "endpointId":null,"error":null,"createdAt":1700000000,"releasedAt":null},
			{"id":"m_2","name":"app","size":"large","state":"released",
			 "endpointId":"abc123","error":"boot failed","createdAt":1700000001,
			 "releasedAt":1700000600}
		]}"#;
		let machines = serde_json::from_slice::<Machines>(body).unwrap().machines;
		assert_eq!(machines, vec![
			Machine {
				id:          String::from("m_1"),
				name:        String::from("stencil"),
				size:        String::from("default"),
				state:       MachineState::Provisioning,
				endpoint_id: None,
				error:       None,
				created_at:  1_700_000_000,
				released_at: None,
			},
			Machine {
				id:          String::from("m_2"),
				name:        String::from("app"),
				size:        String::from("large"),
				state:       MachineState::Released,
				endpoint_id: Some(String::from("abc123")),
				error:       Some(String::from("boot failed")),
				created_at:  1_700_000_001,
				released_at: Some(1_700_000_600),
			},
		]);
		let running = br#"{"id":"m","name":"n","size":"small","state":"running",
			"endpointId":"e","error":null,"createdAt":1,"releasedAt":null}"#;
		assert_eq!(machine(running).unwrap().state, MachineState::Running);
		assert!(matches!(machine(b"[]"), Err(CloudError::Unreachable(_))));
	}

	#[test]
	fn cloud_url_defaults_and_trims() {
		assert_eq!(origin(None), DEFAULT_CLOUD_URL);
		assert_eq!(origin(Some(String::from("  "))), DEFAULT_CLOUD_URL);
		assert_eq!(origin(Some(String::from(" http://127.0.0.1:8080/ "))), "http://127.0.0.1:8080");
	}
}
