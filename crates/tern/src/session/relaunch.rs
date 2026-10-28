//! Restarts a command line asks for (`tern restart`): a window that starts
//! Tern again when asked tells this machine's daemon so
//! ([`Session::enable_relaunch`]), which tells it when a restart comes
//! ([`crate::daemon::client::Update::Relaunch`]); the view then restarts
//! Tern ([`Session::take_relaunch`]).

use super::{
	Session,
	hosts::{HostId, LOCAL},
};
use crate::daemon::client::Client;

impl Session {
	/// Has this machine's daemon, now and on every later attach, tell this
	/// window about restarts. The view calls it once it can start Tern
	/// again (a desktop window).
	pub(crate) fn enable_relaunch(&mut self) {
		if self.relaunches {
			return;
		}
		self.relaunches = true;
		if let Some(client) = self.host(LOCAL).and_then(|h| h.client.as_ref()) {
			client.offer_relaunch();
		}
	}

	/// Tells this machine's daemon, as host `host` attaches through
	/// `client`, that this window starts Tern again when a restart asks,
	/// when it does.
	pub(super) fn offer_relaunch(&self, host: HostId, client: &Client) {
		if host == LOCAL && self.relaunches {
			client.offer_relaunch();
		}
	}

	/// Host `host`'s daemon asked for a restart: only this machine's
	/// restarts the window.
	pub(super) const fn hear_relaunch(&mut self, host: HostId) {
		if host == LOCAL && self.relaunches {
			self.relaunch = true;
		}
	}

	/// Whether a restart was asked since the last call: the view starts
	/// Tern again.
	pub fn take_relaunch(&mut self) -> bool {
		std::mem::take(&mut self.relaunch)
	}
}
