//! Relayed control lines: `tern ctl` in a pane of this machine's daemon
//! drives the window showing it. The daemon relays each line
//! ([`crate::daemon::client::Update::ControlCall`]) only to windows that
//! said they run them ([`Session::enable_control_routes`]); the session
//! queues it as a [`stencil_window::control::Request`] for the view
//! ([`Session::take_control_calls`]) and sends the view's reply line back.

use super::{
	Session,
	hosts::{HostId, LOCAL},
};
use crate::daemon::client::Client;

impl Session {
	/// Takes relayed control lines from this machine's daemon, now and on
	/// every later attach; never from another host's. The view calls it
	/// once it runs control lines.
	pub(crate) fn enable_control_routes(&mut self) {
		if self.control_routes {
			return;
		}
		self.control_routes = true;
		if let Some(client) = self.host(LOCAL).and_then(|h| h.client.as_ref()) {
			client.take_controls();
		}
	}

	/// Tells this machine's daemon, as host `host` attaches through
	/// `client`, that this window runs control lines when it does.
	pub(super) fn offer_controls(&self, host: HostId, client: &Client) {
		if host == LOCAL && self.control_routes {
			client.take_controls();
		}
	}

	/// Queues control line `line` host `host`'s daemon relayed through
	/// `client` as call `call` over connection `conn` for the view, and
	/// wakes the window; its reply goes back while `client` still holds
	/// that connection (a reconnected daemon numbers calls afresh). Only
	/// this machine's daemon drives this window: another host's is dropped.
	pub(super) fn hear_control_call(
		&mut self,
		host: HostId,
		client: &Client,
		(call, conn): (u64, u64),
		line: String,
	) {
		if host != LOCAL {
			tracing::warn!(host, call, "dropped a control line from a remote host");
			return;
		}
		let (reply, answer) = crossbeam_channel::bounded::<String>(1);
		let answering = client.clone();
		let spawned = stencil_thread::Builder::new("tern-control-answer", stencil_thread::Qos::User)
			.spawn(move || {
				if let Ok(reply) = answer.recv()
					&& answering.conn_id() == conn
				{
					answering.answer_control(call, reply);
				}
			});
		if let Err(error) = spawned {
			tracing::warn!(%error, call, "could not start a control answer thread");
			let why = format!("the window could not take the command: {error}");
			client.answer_control(call, stencil_window::control::reply(Err(why)));
			return;
		}
		self
			.control_calls
			.push(stencil_window::control::Request { line, reply });
		if let Some(wake) = &self.wake {
			wake();
		}
	}

	/// The control lines relayed since the last call, oldest first.
	pub fn take_control_calls(&mut self) -> Vec<stencil_window::control::Request> {
		std::mem::take(&mut self.control_calls)
	}
}
