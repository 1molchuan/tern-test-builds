//! The session daemon in the window: replacing a stale one, restarting an
//! outdated one.
//!
//! A daemon of an older protocol refuses the window
//! ([`Session::stale_daemon`]): [`ask`] opens a native dialog and
//! [`dialog`] answers it. Replace stops the old daemon and starts this
//! build's, which restores its sessions ([`Session::replace_daemon`]); Keep
//! runs the window's panes in the window ([`Session::keep_stale_daemon`]).
//! A Tern that Restart to Update started replaces it without asking: its
//! user already chose to update.
//!
//! A daemon of another build that speaks this protocol serves the window
//! and keeps its programs running ([`Session::daemon_outdated`]), so
//! nothing restarts it by itself: [`offer`] shows a toast once, and the
//! palette's Restart session daemon runs [`restart`]
//! ([`Session::restart_daemon`]). New Window stays shut beside it
//! ([`refuse_window`] offers the restart instead).
//!
//! [`Session::stale_daemon`]: crate::session::Session::stale_daemon
//! [`Session::replace_daemon`]: crate::session::Session::replace_daemon
//! [`Session::keep_stale_daemon`]: crate::session::Session::keep_stale_daemon
//! [`Session::daemon_outdated`]: crate::session::Session::daemon_outdated
//! [`Session::restart_daemon`]: crate::session::Session::restart_daemon

use stencil_kit::ToastLevel;
use stencil_window::{DialogId, DialogResult, MessageBox, MessageKind};

use super::Tern;
use crate::daemon::wire;

/// Asks once whether to replace the older daemon
/// [`Session::stale_daemon`](crate::session::Session::stale_daemon) names;
/// after Restart to Update, replaces it at once.
pub fn ask(app: &mut Tern) {
	if app.daemon_ask.is_some() {
		return;
	}
	let Some(stale) = &app.session.stale_daemon else {
		return;
	};
	#[cfg(not(target_os = "ios"))]
	if crate::update::restarted() {
		app.session.replace_daemon();
		app.render();
		return;
	}
	let detail = format!(
		"It speaks protocol {} and this window {}, so they cannot talk. Replacing it restarts every \
		 program it runs: omp sessions resume, other panes come back as shells with their \
		 scrollback. Keeping it runs this window's programs in the window, and they end when it \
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

/// Whether to offer restarting this machine's daemon: it is another build
/// than this window's, and this window is the build installed (a window an
/// update left behind would downgrade it).
pub fn outdated(app: &Tern) -> bool {
	#[cfg(not(target_os = "ios"))]
	if super::update::behind(app) {
		return false;
	}
	app.session.daemon_outdated()
}

/// Offers [`restart`] in a toast, once while the daemon stays outdated.
pub fn offer(app: &mut Tern) {
	let outdated = outdated(app);
	if std::mem::replace(&mut app.daemon_offered, outdated) || !outdated {
		return;
	}
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		"The session daemon runs an older Tern",
		"Restart it to finish updating: omp sessions resume, other programs end",
		"Restart",
		"",
		restart,
	);
}

/// Says New Window can't open beside the outdated daemon (it would not keep
/// the window's sessions apart) and offers [`restart`], standing in for
/// [`offer`]'s toast.
pub fn refuse_window(app: &mut Tern) {
	app.daemon_offered = true;
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		"Couldn't open a new window",
		"The session daemon runs an older Tern: restart it first",
		"Restart",
		"",
		restart,
	);
}

/// Restarts the outdated daemon as this build's.
pub fn restart(app: &mut Tern) {
	app.session.restart_daemon();
	app.render();
}
