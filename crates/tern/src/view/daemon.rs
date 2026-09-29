//! Replacing a stale session daemon.
//!
//! When this machine's daemon is an older build that refused the window
//! ([`Session::stale_daemon`]), [`ask`] opens a native dialog and
//! [`dialog`] answers it: Replace stops the old daemon
//! and starts the window's panes in this build's
//! ([`Session::replace_daemon`]), Keep runs them in the window
//! ([`Session::keep_stale_daemon`]).
//!
//! [`Session::stale_daemon`]: crate::session::Session::stale_daemon
//! [`Session::replace_daemon`]: crate::session::Session::replace_daemon
//! [`Session::keep_stale_daemon`]: crate::session::Session::keep_stale_daemon

use stencil_window::{DialogId, DialogResult, MessageBox, MessageKind};

use super::Tern;
use crate::daemon::wire;

/// Asks once whether to replace the older daemon
/// [`Session::stale_daemon`](crate::session::Session::stale_daemon) names.
pub fn ask(app: &mut Tern) {
	if app.daemon_ask.is_some() {
		return;
	}
	let Some(stale) = &app.session.stale_daemon else {
		return;
	};
	let detail = format!(
		"It speaks protocol {} and this window {}, so they cannot talk. Replacing it ends every \
		 program it runs; its sessions come back as fresh shells if the new daemon can read what \
		 it saved. Keeping it runs this window's programs in the window, and they end when it \
		 closes.",
		stale.protocol,
		wire::VERSION,
	);
	app.daemon_ask = Some(app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Session daemon")),
		message:  String::from("Replace the session daemon from an older Tern?"),
		detail:   Some(detail),
		buttons:  vec![String::from("Replace"), String::from("Keep")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	}));
}

/// A dialog [`ask`] opened answered; whether it was ours.
pub fn dialog(app: &mut Tern, id: DialogId, result: &DialogResult) -> bool {
	if app.daemon_ask != Some(id) {
		return false;
	}
	app.daemon_ask = None;
	match result {
		DialogResult::Message { button: 0, .. } => app.session.replace_daemon(),
		_ => app.session.keep_stale_daemon(),
	}
	app.render();
	true
}
