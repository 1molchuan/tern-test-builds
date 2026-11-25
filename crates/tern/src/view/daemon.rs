//! The session daemon in the window: replacing a stale one, restarting an
//! outdated one or, on macOS, one under a stale code identity.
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
//! daemon becomes this build in place, and from protocol 67 on macOS it
//! hands everything to a new daemon process of this build; either way every
//! program keeps running), the way an update finishes. Otherwise an older
//! daemon stops and this build's
//! restores what it saved, as does on Windows any daemon, and on macOS one a
//! Tern spawned itself, which Tern's launch agent replaces (else the app
//! stays "Running in Background" in the Dock after it quits): a Tern that
//! Restart to Update started restarts it all the same when no program would
//! end ([`Session::daemon_restart_loses_nothing`]), else a dialog asks at
//! every launch until it is restarted (a development build offers it once
//! per window in a toast instead). The
//! palette's Restart session daemon (listed whenever the daemon can become
//! this build, [`restartable`], outdated or not) runs [`restart`]
//! ([`Session::restart_daemon`]), which asks first when programs would end
//! and something would be lost. New Window stays shut beside an outdated
//! daemon ([`refuse_window`] offers the restart instead).
//!
//! A restart ends programs only with its user's word or when nothing is
//! lost ([`Programs`]): one that promised, or did not say, that everything
//! keeps running only ever upgrades in place. A daemon that can't (its
//! handoff failed, it timed out) runs on unchanged with the window
//! attached; a toast says why, and a dialog offers the restart that ends
//! its programs.
//!
//! On macOS a daemon process keeps the code identity it started with, even
//! once it became this build in place, and macOS privacy (TCC) holds it
//! against every program it starts: after an update replaced Tern, they are
//! refused Documents and other folders. `renew` shows a card at the foot
//! of the banner stack while the attached daemon runs under another
//! identity than this window (`Session::daemon_other_identity`): its
//! Restart has the daemon hand every program to a new process of this
//! build (`Programs::Renew`, from protocol 67), else stops it and starts
//! this build's, asking first when programs would end; Later puts it away
//! in this window.
//!
//! [`Session::stale_daemon`]: crate::session::Session::stale_daemon
//! [`Session::replace_daemon`]: crate::session::Session::replace_daemon
//! [`Session::keep_stale_daemon`]: crate::session::Session::keep_stale_daemon
//! [`Session::daemon_outdated`]: crate::session::Session::daemon_outdated
//! [`Session::daemon_restart_keeps_programs`]: crate::session::Session::daemon_restart_keeps_programs
//! [`Session::daemon_restart_loses_nothing`]: crate::session::Session::daemon_restart_loses_nothing
//! [`Session::restart_daemon`]: crate::session::Session::restart_daemon

use std::sync::atomic::{AtomicBool, Ordering};

use stencil_kit::ToastLevel;
use stencil_system::{DialogResult, MessageBox, MessageKind};
#[cfg(target_os = "macos")]
use stencil_tern_icons::Icon;
#[cfg(target_os = "macos")]
use stencil_ui::{NodeId, ui};

use super::Tern;
use crate::daemon::client::Programs;

/// Asks once whether to replace the older daemon
/// [`Session::stale_daemon`](crate::session::Session::stale_daemon) names;
/// after Restart to Update, replaces it at once.
pub fn ask(app: &mut Tern) {
	if app.daemon_ux.asking {
		return;
	}
	if app.session.daemon.stale.is_none() {
		return;
	}
	#[cfg(hosts)]
	if crate::update::restarted() {
		app.session.replace_daemon();
		app.render();
		return;
	}
	let detail = String::from(
		"It is from an older Tern that cannot read this window's hello, so they cannot talk. \
		 Replacing it restarts every program it runs: omp sessions resume, agents and editors start \
		 again, other panes come back as shells with their scrollback. Keeping it runs this \
		 window's programs in the window, and they end when it closes.",
	);
	app.daemon_ux.asking = true;
	let question = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Session daemon")),
		message:  String::from("Replace the session daemon from an older Tern?"),
		detail:   Some(detail),
		buttons:  vec![String::from("Replace"), String::from("Keep")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	};
	app.system
		.message_box_then(question, |app: &mut Tern, result| {
			app.daemon_ux.asking = false;
			match result {
				DialogResult::Message { button: 0, .. } => app.session.replace_daemon(),
				_ => app.session.keep_stale_daemon(),
			}
			app.render();
		});
}

/// Whether to offer restarting this machine's daemon: it is another build
/// than this window's, and this window is the build installed (a window an
/// update left behind would downgrade it).
pub fn outdated(app: &Tern) -> bool {
	#[cfg(hosts)]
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
	#[cfg(hosts)]
	if super::update::behind(app) {
		return false;
	}
	app.session.daemon_restartable()
}

/// The process asked [`offer`]'s question already: its windows ask once per
/// launch.
static ASKED: AtomicBool = AtomicBool::new(false);

/// What a window does about an outdated daemon ([`upgrade`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Upgrade {
	/// Restarts it at once, doing to its programs only this.
	Now(Programs),
	/// Asks whether to restart it, in a dialog at every launch.
	Ask,
	/// Offers to restart it, in a toast.
	Offer,
}

/// What a window does about an outdated daemon.
///
/// A packaged window (`packaged`) restarts it at once when every program
/// keeps running (`keeps_programs`), the way an update finishes, keeping
/// them ([`Programs::Keep`]), or after Restart to Update (`restarted`: its
/// user chose to update) when the restart loses nothing it runs
/// (`loses_nothing`, which asks the daemon: called only then), which may
/// end them ([`Programs::MayEnd`]). Otherwise it asks. A development build
/// only offers it in a toast: its executable is a checkout's, which the
/// daemon should not come to run unasked, and one attaching to an installed
/// Tern's daemon is routine.
fn upgrade(
	packaged: bool,
	keeps_programs: bool,
	restarted: bool,
	loses_nothing: impl FnOnce() -> bool,
) -> Upgrade {
	if !packaged {
		Upgrade::Offer
	} else if keeps_programs {
		Upgrade::Now(Programs::Keep)
	} else if restarted && loses_nothing() {
		Upgrade::Now(Programs::MayEnd)
	} else {
		Upgrade::Ask
	}
}

/// What a restart whose user was told whether programs keep running
/// (`keeps_programs`, what the toast or dialog said) may do to them.
const fn told(keeps_programs: bool) -> Programs {
	if keeps_programs {
		Programs::Keep
	} else {
		Programs::MayEnd
	}
}

/// What a restart whose user was told nothing about its programs may do
/// to them ([`restart`]): keep them where the daemon becomes this build in
/// place (`keeps_programs`), else end them when that loses nothing
/// (`loses_nothing`, which asks the daemon: called only then). `None`: its
/// user is asked first.
fn untold(keeps_programs: bool, loses_nothing: impl FnOnce() -> bool) -> Option<Programs> {
	if keeps_programs {
		Some(Programs::Keep)
	} else if loses_nothing() {
		Some(Programs::MayEnd)
	} else {
		None
	}
}

/// Upgrades or offers to restart an outdated daemon, once it is outdated
/// (`upgrade` decides which).
///
/// A packaged build's question is a dialog, asked
/// by the first window to get here at every launch until the daemon runs
/// this build; Later leaves the palette's Restart session daemon. A
/// development build's windows offer [`restart`] in a toast instead.
pub fn offer(app: &mut Tern) {
	let outdated = outdated(app);
	if std::mem::replace(&mut app.daemon_ux.offered, outdated) || !outdated {
		return;
	}
	let keeps_programs = app.session.daemon_restart_keeps_programs();
	#[cfg(hosts)]
	let restarted = crate::update::restarted();
	#[cfg(not(hosts))]
	let restarted = false;
	let session = &app.session;
	let packaged = crate::commit().is_some();
	match upgrade(packaged, keeps_programs, restarted, || session.daemon_restart_loses_nothing()) {
		Upgrade::Now(programs) => {
			tracing::info!(?programs, restarted, "restarting the outdated session daemon");
			restart_with(app, programs);
		},
		Upgrade::Ask if !ASKED.swap(true, Ordering::Relaxed) => ask_restart(app, keeps_programs),
		Upgrade::Ask => {},
		Upgrade::Offer => offer_restart(app, keeps_programs),
	}
}

/// Offers to restart the outdated daemon in a toast (`keeps_programs`: the
/// daemon's programs keep running, as it says).
fn offer_restart(app: &mut Tern, keeps_programs: bool) {
	let sub = if keeps_programs {
		"Restart it to finish updating: everything keeps running"
	} else {
		"Restart it to finish updating: omp sessions resume, agents and editors start again, other \
		 programs end"
	};
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		"The session daemon runs an older Tern",
		sub,
		"Restart",
		"",
		move |app: &mut Tern| restart_with(app, told(keeps_programs)),
	);
}

/// Asks whether to restart the outdated daemon (`keeps_programs`: its
/// programs keep running, as it says).
fn ask_restart(app: &mut Tern, keeps_programs: bool) {
	let ends = if keeps_programs {
		"Everything it runs keeps running."
	} else {
		"Restarting it ends the programs it runs: omp sessions resume, agents and editors start \
		 again, other panes come back as shells with their scrollback."
	};
	let detail = format!(
		"It runs an older Tern, which starts new panes with that version's code. {ends} Restart \
		 session daemon in the command palette does it later."
	);
	let question = MessageBox {
		kind:     MessageKind::Info,
		title:    Some(String::from("Session daemon")),
		message:  String::from("Restart the session daemon to finish updating?"),
		detail:   Some(detail),
		buttons:  vec![String::from("Restart"), String::from("Later")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	};
	app.system
		.message_box_then(question, move |app: &mut Tern, result| {
			if matches!(result, DialogResult::Message { button: 0, .. }) {
				restart_with(app, told(keeps_programs));
			}
		});
}

/// Asks whether to restart the daemon and end its programs, which it
/// can't become this build without (`kept`: why keeping them just failed);
/// Restart does it ([`Programs::MayEnd`]).
fn ask_ending(app: &mut Tern, kept: Option<&str>) {
	const ENDS: &str = "Restarting it ends the programs it runs: omp sessions resume, agents and \
	                    editors start again, other panes come back as shells with their scrollback.";
	let detail = match kept {
		Some(why) => format!(
			"It couldn't switch to this build and keep them ({why}), so it kept running as it \
			 was. {ENDS}"
		),
		None => format!("It can't switch to this build and keep them. {ENDS}"),
	};
	let question = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Session daemon")),
		message:  String::from("Restart the session daemon and end its programs?"),
		detail:   Some(detail),
		buttons:  vec![String::from("Restart"), String::from("Cancel")],
		// Cancel: the Return that chose the restart can't also end them.
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	};
	app.system
		.message_box_then(question, |app: &mut Tern, result| {
			if matches!(result, DialogResult::Message { button: 0, .. }) {
				restart_with(app, Programs::MayEnd);
			}
		});
}

/// Says New Window can't open beside the outdated daemon (it would not keep
/// the window's sessions apart) and offers [`restart`] in a toast, standing
/// in for [`offer`]'s question.
pub fn refuse_window(app: &mut Tern) {
	app.daemon_ux.offered = true;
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

/// Restarts the daemon as this build's, its user told nothing about its
/// programs.
///
/// The palette's Restart session daemon, [`refuse_window`]'s and other
/// toasts: in place keeping them, else ending them only when that loses
/// nothing ([`untold`]), else asking first ([`ask_ending`]).
pub fn restart(app: &mut Tern) {
	let keeps_programs = app.session.daemon_restart_keeps_programs();
	let session = &app.session;
	match untold(keeps_programs, || session.daemon_restart_loses_nothing()) {
		Some(programs) => restart_with(app, programs),
		None => ask_ending(app, None),
	}
}

/// Restarts the daemon as this build's, doing to its programs only what
/// `programs` allows; when it could only keep them and the daemon could
/// not become this build in place, offers the restart that ends them
/// ([`ask_ending`]).
fn restart_with(app: &mut Tern, programs: Programs) {
	if let Some(why) = app.session.restart_daemon(programs) {
		ask_ending(app, Some(&why));
	}
	app.render();
}

/// The card offering to restart a daemon whose code identity macOS privacy
/// holds against its programs ([`renew`]).
#[cfg(target_os = "macos")]
#[derive(Debug, Default)]
pub struct Renew {
	/// The card's slot at the foot of the banner stack, while it shows.
	slot:   Option<NodeId>,
	/// Later: it stays away in this window.
	later:  bool,
	/// The question whether to end the programs is open.
	asking: bool,
}

/// Shows or takes down the card saying this machine's daemon runs under
/// another code identity than this window, so macOS privacy refuses its
/// programs Documents and other folders.
///
/// A packaged window of the build installed shows it while
/// [`Session::daemon_other_identity`] holds and Later was not chosen; a
/// restart that stops the daemon takes it down. Post-layout placement keeps
/// it under Carly with the banners ([`super::banners::place`]).
///
/// [`Session::daemon_other_identity`]: crate::session::Session::daemon_other_identity
#[cfg(target_os = "macos")]
pub fn renew(app: &mut Tern) {
	let shows = !app.daemon_ux.renew.later
		&& crate::commit().is_some()
		&& !super::update::behind(app)
		&& app.session.daemon_other_identity();
	match app.daemon_ux.renew.slot {
		None if shows => {
			app.daemon_ux.renew.slot = Some(mount_renew(app));
		},
		Some(slot) if !shows => {
			app.daemon_ux.renew.slot = None;
			if app.ui.contains(slot) {
				app.ui.remove(slot);
			}
		},
		Some(_) | None => {},
	}
}

/// Mounts the card at the foot of the banner stack (the banners arrive
/// above it): what is wrong, what a restart does to the daemon's programs
/// (they keep running where it hands them to a new process), Later and
/// Restart. Its slot.
#[cfg(target_os = "macos")]
fn mount_renew(app: &mut Tern) -> NodeId {
	let stack = super::banners::root(app);
	let programs = if app.session.daemon_renews_keeping_programs() {
		"Restarting it keeps everything it runs."
	} else {
		"Restarting it ends the programs it runs: omp sessions resume, agents and editors start \
		 again, other panes come back as shells."
	};
	let body = format!(
		"It runs an older copy of Tern than this window, so macOS may keep its programs out of \
		 Documents and other folders. {programs}"
	);
	let ui = &mut app.ui;
	let r = ui!(ui, stack =>
		<div class="tn-bn tn-renew">
			<div class="tn-bn-in">
				<div ref=card class="tn-bn-card" role="alert" aria-label="Restart the session daemon">
					<span class="tn-bn-ic tn-renew-ic" aria-hidden="true"><i:warn/></span>
					<div class="tn-bn-tx">
						<div class="tn-bn-hd">
							<span class="tn-bn-t">"Restart the session daemon"</span>
						</div>
						<div class="tn-renew-b">{body}</div>
						<div class="tn-renew-do">
							<button class="btn sm quiet" on:click={|app: &mut Tern, _| later(app)}>"Later"</button>
							<button class="btn sm accent" on:click={|app: &mut Tern, _| renew_daemon(app)}>"Restart"</button>
						</div>
					</div>
				</div>
			</div>
		</div>
	);
	ui.set_native_hole(r.card, true);
	r.root
}

/// Later: the card goes for the rest of this window's life.
#[cfg(target_os = "macos")]
fn later(app: &mut Tern) {
	app.daemon_ux.renew.later = true;
	app.render();
}

/// The card's Restart: has the daemon hand every program to a new process
/// of this build ([`Programs::Renew`]) where it can, else, or when that
/// fails, stops it and starts this build's ([`renew_ending`]).
#[cfg(target_os = "macos")]
fn renew_daemon(app: &mut Tern) {
	if app.daemon_ux.renew.asking {
		return;
	}
	if app.session.daemon_renews_keeping_programs() {
		tracing::info!("renewing the session daemon's process, keeping its programs");
		let kept = app.session.restart_daemon(Programs::Renew);
		app.render();
		if let Some(why) = kept {
			renew_ending(app, Some(&why));
		}
		return;
	}
	renew_ending(app, None);
}

/// Stops the daemon and starts this build's ([`renew_now`]), its programs
/// ending, asking first unless nothing would be lost
/// ([`Session::daemon_restart_loses_nothing`], which asks the daemon);
/// `kept`: why it just could not hand them to a new process.
///
/// [`Session::daemon_restart_loses_nothing`]: crate::session::Session::daemon_restart_loses_nothing
#[cfg(target_os = "macos")]
fn renew_ending(app: &mut Tern, kept: Option<&str>) {
	if app.session.daemon_restart_loses_nothing() {
		renew_now(app);
		return;
	}
	const ENDS: &str = "Programs are running in it, in this window or others. Restarting it ends \
	                    them: omp sessions resume, agents and editors start again, other panes \
	                    come back as shells with their scrollback.";
	let detail = match kept {
		Some(why) => format!("It couldn't hand them to a new process ({why}). {ENDS}"),
		None => String::from(ENDS),
	};
	app.daemon_ux.renew.asking = true;
	let question = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Session daemon")),
		message:  String::from("Restart the session daemon and end its programs?"),
		detail:   Some(detail),
		buttons:  vec![String::from("Restart"), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	};
	app.system
		.message_box_then(question, |app: &mut Tern, result| {
			app.daemon_ux.renew.asking = false;
			if matches!(result, DialogResult::Message { button: 0, .. }) {
				renew_now(app);
			}
		});
}

/// Stops the daemon and starts this build's, which takes the identity of
/// this window's executable (never in place: that keeps the old one).
#[cfg(target_os = "macos")]
fn renew_now(app: &mut Tern) {
	tracing::info!("restarting the session daemon under this build's code identity");
	app.session.restart_daemon(Programs::End);
	app.render();
}

#[cfg(test)]
mod tests {
	use std::cell::Cell;

	use super::*;

	#[test]
	fn an_update_restarts_the_daemon_only_when_nothing_ends() {
		let asked = Cell::new(0);
		let loses = |answer: bool| {
			let asked = &asked;
			move || {
				asked.update(|n| n + 1);
				answer
			}
		};
		// An upgrade in place keeps everything: no need to ask the daemon,
		// and it may only keep them, even after Restart to Update.
		assert_eq!(upgrade(true, true, false, loses(false)), Upgrade::Now(Programs::Keep));
		assert_eq!(upgrade(true, true, true, loses(true)), Upgrade::Now(Programs::Keep));
		assert_eq!(asked.get(), 0);
		// After Restart to Update, a restart that ends nothing goes ahead
		// and may end what rests.
		assert_eq!(upgrade(true, false, true, loses(true)), Upgrade::Now(Programs::MayEnd));
		assert_eq!(upgrade(true, false, true, loses(false)), Upgrade::Ask);
		assert_eq!(asked.get(), 2);
		// Without an update the user decides, whatever runs.
		assert_eq!(upgrade(true, false, false, loses(true)), Upgrade::Ask);
		// A development build never restarts the daemon into its checkout,
		// and only offers it in a toast.
		assert_eq!(upgrade(false, true, true, loses(true)), Upgrade::Offer);
		assert_eq!(upgrade(false, false, false, loses(true)), Upgrade::Offer);
		assert_eq!(asked.get(), 2);
	}

	#[test]
	fn a_restart_ends_programs_only_when_its_user_was_told_or_nothing_is_lost() {
		// The toast and the dialog: what their text said.
		assert_eq!(told(true), Programs::Keep);
		assert_eq!(told(false), Programs::MayEnd);
		// The palette says nothing about programs.
		let asked = Cell::new(false);
		let loses = |answer: bool| {
			let asked = &asked;
			move || {
				asked.set(true);
				answer
			}
		};
		assert_eq!(untold(true, loses(false)), Some(Programs::Keep));
		assert!(!asked.get(), "keeping them needs no question to the daemon");
		assert_eq!(untold(false, loses(true)), Some(Programs::MayEnd));
		assert_eq!(untold(false, loses(false)), None, "its user is asked first");
	}
}
