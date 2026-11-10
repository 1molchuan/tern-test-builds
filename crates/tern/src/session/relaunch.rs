//! Restarts a command line asks for (`tern restart`): a window that starts
//! Tern again when asked tells this machine's daemon so
//! ([`Session::enable_relaunch`]), which tells it when a restart comes
//! ([`crate::daemon::client::Update::Relaunch`]); the view then restarts
//! Tern ([`Session::take_relaunch`]).
//!
//! The same daemon carries what its tray asks of a window: to quit when
//! the user stops the sessions there
//! ([`crate::daemon::client::Update::Quit`], [`Session::take_quit`]), and
//! to show something ([`crate::daemon::client::Update::Show`],
//! [`Session::take_shows`]).

use super::{
	Session,
	hosts::{HostId, LOCAL},
};
use crate::daemon::{client::Client, wire::Show};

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

	/// Host `host`'s daemon stops for its user: this machine's has the
	/// window quit ([`Session::take_quit`]) and is not redialled once it is
	/// gone ([`Session::daemon_stopped`]).
	pub(super) const fn hear_quit(&mut self, host: HostId) {
		if host == LOCAL {
			self.quit = true;
			self.stopped = true;
		}
	}

	/// Whether this machine's daemon said it stops for its user since the
	/// last call: the view quits Tern, keeping its sessions.
	pub fn take_quit(&mut self) -> bool {
		std::mem::take(&mut self.quit)
	}

	/// Whether this machine's daemon said it stops for its user: the window
	/// neither redials nor starts it again when the connection ends.
	pub(super) const fn daemon_stopped(&self) -> bool {
		self.stopped
	}

	/// The window attached to this machine's daemon: one that goes away
	/// from now on is redialled again.
	pub(super) const fn daemon_attached(&mut self) {
		self.stopped = false;
	}

	/// Host `host`'s daemon asks the window to show `what` for its tray:
	/// only this machine's does.
	pub(super) fn hear_show(&mut self, host: HostId, what: Show) {
		if host == LOCAL {
			self.shows.push(what);
		}
	}

	/// What the tray asked this window to show since the last call, in
	/// order: the view shows each.
	pub fn take_shows(&mut self) -> Vec<Show> {
		std::mem::take(&mut self.shows)
	}
}
