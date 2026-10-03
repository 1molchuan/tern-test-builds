//! `tern.fetch(url, opts?, cb)`: one HTTP/1.1 request off the VM's thread,
//! its whole response handed to `cb({status, headers, body, error,
//! timed_out})` through [`crate::vm::Vm::ready`] (after the VM's wake).
//!
//! Every status is a response. A request that got no whole response (no
//! host, refused, TLS, the timeout, a body over 16 MiB) has `status` 0 and
//! `error` set; malformed URLs, methods and headers raise at the call. One
//! agent per VM keeps connections alive, checks certificates against the
//! platform's trust store and takes proxies from the environment.

use std::{cell::OnceCell, rc::Rc, time::Duration};

use mlua::{Function, Lua, Table, Value};
use ureq::{
	Agent, AsSendBody, Body,
	http::{HeaderMap, Request, Response, Uri},
	tls::{RootCerts, TlsConfig, TlsProvider},
};

use super::Outcome;
use crate::vm::{Awaitable, Cap, State};

/// Most response body bytes; a longer body fails the request.
const CAP: u64 = 16 << 20;

/// How long a whole request may take when `timeout_ms` doesn't say.
const TIMEOUT: Duration = Duration::from_secs(30);

/// `User-Agent` of requests whose `headers` don't set one.
const USER_AGENT: &str = "Tern";

/// A response that arrived whole.
pub(super) struct Answer {
	/// Its status code.
	status:  u16,
	/// Its headers.
	headers: HeaderMap,
	/// Its body.
	body:    Vec<u8>,
}

/// A request ready to send.
struct Outgoing {
	/// Method, URL and headers.
	head:    Request<()>,
	/// The body; `None` sends none at all.
	body:    Option<Vec<u8>>,
	/// `timeout_ms`; `None` keeps the agent's [`TIMEOUT`].
	timeout: Option<Duration>,
}

/// Installs `tern.fetch`.
pub(super) fn install(lua: &Lua, tern: &Table, state: &Rc<State>) -> mlua::Result<()> {
	let state = Rc::clone(state);
	let agent = OnceCell::new();
	tern.set(
		"fetch",
		lua.create_function(move |lua, (url, opts, cb): (String, Value, Option<Function>)| {
			state.check(Cap::Fetch)?;
			let (opts, cb) = super::opts_and_callback(opts, cb)
				.ok_or_else(|| mlua::Error::runtime("tern.fetch(url, opts?, cb): bad arguments"))?;
			let out = outgoing(&url, opts.as_ref())?;
			let agent = agent.get_or_init(http_agent).clone();
			let value = if cb.is_none() {
				Some(super::awaitable::hold(lua, &state, "fetch")?)
			} else {
				None
			};
			let id = match &value {
				Some(value) => value.borrow::<Awaitable>()?.id,
				None => state.id(),
			};
			super::off_thread(&state, "tern-plugin-fetch", id, cb, move || {
				Outcome::Fetch(send(&agent, out))
			})?;
			Ok(value.map_or(Value::Nil, Value::UserData))
		})?,
	)
}

/// The callback's argument for `response`.
pub(super) fn table(lua: &Lua, response: &Result<Answer, ureq::Error>) -> mlua::Result<Table> {
	let t = lua.create_table()?;
	let headers = lua.create_table()?;
	match response {
		Ok(answer) => {
			let mut value = Vec::new();
			for name in answer.headers.keys() {
				value.clear();
				for (i, v) in answer.headers.get_all(name).iter().enumerate() {
					if i > 0 {
						value.extend_from_slice(b", ");
					}
					value.extend_from_slice(v.as_bytes());
				}
				headers.set(name.as_str(), lua.create_string(&value)?)?;
			}
			t.set("status", answer.status)?;
			t.set("body", lua.create_string(&answer.body)?)?;
			t.set("timed_out", false)?;
		},
		Err(error) => {
			t.set("status", 0)?;
			t.set("body", "")?;
			t.set("error", error.to_string())?;
			t.set("timed_out", matches!(error, ureq::Error::Timeout(_)))?;
		},
	}
	t.set("headers", headers)?;
	Ok(t)
}

/// The request `url` and `opts` describe.
///
/// # Errors
/// When `url` is not an absolute http(s) URL, the method, a header name or
/// value doesn't parse, or an option has the wrong type.
fn outgoing(url: &str, opts: Option<&Table>) -> mlua::Result<Outgoing> {
	let bad =
		|reason: &dyn std::fmt::Display| mlua::Error::runtime(format!("tern.fetch {url}: {reason}"));
	let uri: Uri = url.parse().map_err(|e| bad(&e))?;
	if !matches!(uri.scheme_str(), Some("http" | "https")) || uri.host().is_none() {
		return Err(bad(&"not an absolute http or https URL"));
	}
	let mut head = Request::builder().uri(uri);
	let (mut body, mut timeout) = (None, None);
	if let Some(opts) = opts {
		if let Some(method) = opts.get::<Option<String>>("method")? {
			head = head.method(method.to_ascii_uppercase().as_str());
		}
		if let Some(headers) = opts.get::<Option<Table>>("headers")? {
			for pair in headers.pairs::<String, mlua::LuaString>() {
				let (name, value) = pair?;
				head = head.header(name, &*value.as_bytes());
			}
		}
		body = opts
			.get::<Option<mlua::LuaString>>("body")?
			.map(|b| b.as_bytes().to_vec());
		timeout = super::timeout(opts)?;
	}
	let head = head.body(()).map_err(|e| bad(&e))?;
	Ok(Outgoing { head, body, timeout })
}

/// Sends `out` and reads its whole response (at most [`CAP`] body bytes).
fn send(agent: &Agent, out: Outgoing) -> Result<Answer, ureq::Error> {
	let Outgoing { head, body, timeout } = out;
	let mut response = match body {
		Some(body) => run(agent, head.map(|()| body), timeout),
		None => run(agent, head, timeout),
	}?;
	let body = response.body_mut().with_config().limit(CAP).read_to_vec()?;
	let (parts, _) = response.into_parts();
	Ok(Answer { status: parts.status.as_u16(), headers: parts.headers, body })
}

/// Runs `request` on `agent`, within `timeout` instead of the agent's when
/// given.
fn run<B: AsSendBody>(
	agent: &Agent,
	request: Request<B>,
	timeout: Option<Duration>,
) -> Result<Response<Body>, ureq::Error> {
	match timeout {
		Some(t) => agent.run(
			agent
				.configure_request(request)
				.timeout_global(Some(t))
				.build(),
		),
		None => agent.run(request),
	}
}

/// The agent of one VM's requests: rustls with the platform's trust store,
/// proxies from the environment, every status a response, any method,
/// [`TIMEOUT`] for each whole request and [`USER_AGENT`].
fn http_agent() -> Agent {
	let tls = TlsConfig::builder()
		.provider(TlsProvider::Rustls)
		.root_certs(RootCerts::PlatformVerifier)
		.build();
	Agent::config_builder()
		.tls_config(tls)
		.timeout_global(Some(TIMEOUT))
		.http_status_as_error(false)
		.allow_non_standard_methods(true)
		.user_agent(USER_AGENT)
		.build()
		.into()
}
