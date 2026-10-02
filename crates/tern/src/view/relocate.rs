//! Move to Applications: the question a downloaded bundle asks at launch.
//!
//! A bundle started from a disk image, App Translocation or Downloads
//! ([`crate::firstrun::Relocation`]) asks ([`ask`]) unless "Don't ask
//! again" turned
//! [`Settings::ask_to_move`](crate::settings::Settings::ask_to_move) off.
//!
//! Boot holds the session daemon back while the question is open
//! ([`Session::defer_daemon`]): Move copies the bundle into Applications,
//! starts the copy and quits, so no daemon ever runs from the disk image
//! (it would keep the image busy and run the copy that is going away).
//! Not Now, a failed move or a dismissed dialog attach to the daemon
//! as a launch always does ([`Session::resume_daemon`]).
//!
//! [`Session::defer_daemon`]: crate::session::Session::defer_daemon
//! [`Session::resume_daemon`]: crate::session::Session::resume_daemon

use stencil_kit::ToastLevel;
use stencil_window::{DialogId, DialogResult, MessageBox, MessageKind};

use super::Tern;
use crate::firstrun::{self, Relocation};

/// The open question: its dialog and the bundle it would move.
#[derive(Debug)]
pub struct Asked {
	/// The dialog.
	dialog: DialogId,
	/// What Move moves.
	from:   Relocation,
}

/// Asks whether to move `from` to Applications (boot, the daemon deferred).
pub fn ask(app: &mut Tern, from: Relocation) {
	let dialog = app.system.message_box(MessageBox {
		kind:     MessageKind::Question,
		title:    None,
		message:  String::from("Move Tern to Applications?"),
		detail:   Some(String::from("Tern keeps itself up to date from the Applications folder.")),
		buttons:  vec![String::from("Move to Applications"), String::from("Not Now")],
		default:  0,
		cancel:   Some(1),
		checkbox: Some((String::from("Don't ask again"), false)),
	});
	app.relocate = Some(Asked { dialog, from });
}

/// A dialog [`ask`] opened answered; whether it was ours.
pub fn dialog(app: &mut Tern, id: DialogId, result: &DialogResult) -> bool {
	let Some(asked) = app.relocate.take_if(|asked| asked.dialog == id) else {
		return false;
	};
	let (button, checked) = match result {
		DialogResult::Message { button, checked } => (Some(*button), *checked),
		_ => (None, false),
	};
	if checked {
		app.session.settings.ask_to_move = false;
		app.session.save_settings();
	}
	if button == Some(0) {
		let _span = tracing::debug_span!("app_relocate").entered();
		match asked.from.run().and_then(|dest| firstrun::open(&dest)) {
			Ok(()) => {
				tracing::info!("application relocated");
				app.quit = true;
				app.render();
				return true;
			},
			Err(message) => {
				tracing::warn!(error = %message, "cannot relocate application");
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Couldn't move Tern to Applications",
					&message,
				);
			},
		}
	}
	app.session.resume_daemon();
	app.render();
	true
}
