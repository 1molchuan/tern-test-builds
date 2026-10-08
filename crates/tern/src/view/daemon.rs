//! The session daemon in the window: replacing a stale one, restarting an
//! outdated one.
//!
//! Only a daemon from before protocol 12 hangs up on the window's hello
//! ([`Session::stale_daemon`]): [`ask`] opens a native dialog and
//! [`dialog`] answers it. Replace stops the old daemon and starts this
//! build's, which restores its sessions ([`Session::replace_daemon`]); Keep
//! runs the window's panes in the window ([`Session::keep_stale_daemon`]).
//! A Tern that Restart to Update started replaces it without asking: its
//! user already chose to update.
//!
//! A daemon of another build, or of an older protocol level, serves the
//! window and keeps its programs running ([`Session::daemon_outdated`]), but
//! starts new panes with its own build's code: its shell integration, its
//! `TERM_PROGRAM_VERSION`. [`offer`] has a packaged window upgrade it as
//! soon as it attaches when nothing is lost by it
//! ([`Session::daemon_restart_keeps_programs`]: from protocol 13 on Unix the
//! daemon becomes this build in place and every program keeps running), the
//! way an update finishes; otherwise it shows a toast once, since an older
//! daemon stops and this build's restores what it saved, as does on macOS
//! one a Tern spawned itself, which Tern's launch agent replaces (else the
//! app stays "Running in Background" in the Dock after it quits). The
//! palette's Restart session daemon (listed whenever the daemon can become
//! this build, [`restartable`], outdated or not) runs [`restart`]
//! ([`Session::restart_daemon`]). New Window stays shut beside an outdated
//! daemon ([`refuse_window`] offers the restart instead).
//!
//! [`Session::stale_daemon`]: crate::session::Session::stale_daemon
//! [`Session::replace_daemon`]: crate::session::Session::replace_daemon
//! [`Session::keep_stale_daemon`]: crate::session::Session::keep_stale_daemon
//! [`Session::daemon_outdated`]: crate::session::Session::daemon_outdated
//! [`Session::daemon_restart_keeps_programs`]: crate::session::Session::daemon_restart_keeps_programs
//! [`Session::restart_daemon`]: crate::session::Session::restart_daemon

use stencil_kit::ToastLevel;
use stencil_window::{DialogId, DialogResult, MessageBox, MessageKind};

use super::Tern;

/// Asks once whether to replace the older daemon
/// [`Session::stale_daemon`](crate::session::Session::stale_daemon) names;
/// after Restart to Update, replaces it at once.
pub fn ask(app: &mut Tern) {
	if app.daemon_ask.is_some() {
		return;
	}
	if app.session.stale_daemon.is_none() {
		return;
	}
	#[cfg(not(target_os = "ios"))]
	if crate::update::restarted() {
		app.session.replace_daemon();
		app.render();
		return;
	}
	let detail = String::from(
		"It is from an older Tern that cannot read this window's hello, so they cannot talk. \
		 Replacing it restarts every program it runs: omp sessions resume, other panes come back as \
		 shells with their scrollback. Keeping it runs this window's programs in the window, and \
		 they end when it closes.",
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

/// Whether the palette offers [`restart`].
///
/// It does when this machine's daemon can become
/// this build ([`Session::daemon_restartable`]), and this window is the build
/// installed. Unlike [`outdated`], also when it already runs this build.
///
/// [`Session::daemon_restartable`]: crate::session::Session::daemon_restartable
pub fn restartable(app: &Tern) -> bool {
	#[cfg(not(target_os = "ios"))]
	if super::update::behind(app) {
		return false;
	}
	app.session.daemon_restartable()
}

/// Upgrades or offers to restart an outdated daemon.
///
/// Once the daemon is outdated: upgrades it in place from a packaged window
/// when every program keeps running, else offers [`restart`] in a toast. A
/// development build (no commit) only offers it: its executable is a
/// checkout's, which the daemon should not come to run unasked.
pub fn offer(app: &mut Tern) {
	let outdated = outdated(app);
	if std::mem::replace(&mut app.daemon_offered, outdated) || !outdated {
		return;
	}
	let keeps_programs = app.session.daemon_restart_keeps_programs();
	if keeps_programs && crate::commit().is_some() {
		tracing::info!("upgrading the outdated session daemon in place");
		app.session.restart_daemon();
		return;
	}
	let sub = if keeps_programs {
		"Restart it to finish updating: everything keeps running"
	} else {
		"Restart it to finish updating: omp sessions resume, other programs end"
	};
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		"The session daemon runs an older Tern",
		sub,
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
