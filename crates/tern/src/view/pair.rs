//! "Connect from mobile": pairing a phone with a computer by a code.
//!
//! The phone's camera opens a host's code (`tern://pair?…`,
//! [`crate::daemon::remote::pair`]) in Tern, which asks, then pairs with
//! that host ([`open_url`]); on a machine that serves its sessions, the
//! sheet shows this machine's code ([`sheet`]).

#[cfg(desktop)]
mod sheet;

#[cfg(desktop)]
pub use sheet::{Script, Sheet, Step, is_open, open, state};
use stencil_i18n::tr;
use stencil_kit::ToastLevel;

use super::Tern;
#[cfg(desktop)]
use super::services::Capability;
use crate::daemon::remote::pair::{Link, is_pair_link};

#[cfg(desktop)]
pub(in crate::view) fn install(app: &mut Tern) {
	app.subscribe(app.stage.root(), &[Capability::Pair], sheet::poll);
}

/// Asks whether to pair with the host a "Connect from mobile" link names,
/// and pairs once the user agrees; `false` for any other link.
///
/// `url` came from outside Tern's own controls: the system opened it (the
/// camera read it, a page linked to it) or the desktop scanner read it.
pub fn open_url(app: &mut Tern, url: &str) -> bool {
	if !is_pair_link(url) {
		return false;
	}
	if let Some(link) = read(app, url) {
		ask(app, link, url);
	}
	app.render();
	true
}

/// Asks whether to pair with `link`'s host (`url`) as the window's shell
/// does: the phone shell in the scanner's confirm card
/// ([`super::scan::confirm`]), elsewhere a message box
/// ([`super::ask::pair`]). A phone client first takes the shell its
/// current width calls for, which no render may have applied yet.
fn ask(app: &mut Tern, link: Link, url: &str) {
	if super::phone::client(app) {
		super::phone::apply(app);
	}
	if super::phone::on(app) {
		super::scan::confirm(app, url.to_owned());
	} else if cfg!(target_os = "android") {
		// Android answers every message box with Cancel unseen, so nothing
		// wider than the phone shell can ask there.
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("stage.pair.couldn_t_ask_before_pairing"),
			&tr!("stage.pair.tern_asks_in_its_phone_layout_here"),
		);
	} else {
		super::ask::pair(app, link);
	}
}

/// Pairs with the host pairing link `url` names, which the user agreed to
/// in the confirm card Tern drew for it (the phone scanner's).
pub fn confirmed(app: &mut Tern, url: &str) {
	if let Some(link) = read(app, url) {
		pair(app, &link);
	}
	app.render();
}

/// Pairs with the host `link` names, the user having agreed: the session
/// pins its key, connects with the link's code and shows its sessions once
/// in ([`crate::session::Session::pair_host`]).
pub fn pair(app: &mut Tern, link: &Link) {
	tracing::info!(host = %link.name, "pairing with a Connect from mobile code");
	if let Err(error) = app.session.pair_host(link) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("stage.pair.could_not_pair_with", link_name = AsRef::<str>::as_ref(&link.name)),
			&error,
		);
	}
}

/// The pairing link `url`; `None`, a toast saying why, when Tern can't use
/// it.
fn read(app: &mut Tern, url: &str) -> Option<Link> {
	match Link::parse(url) {
		Ok(link) => Some(link),
		Err(error) => {
			tracing::warn!(error = %error, "not a pairing link Tern takes");
			let why = capitalized(&error.to_string());
			let sub =
				tr!("stage.pair.show_a_new_one_on_your_computer", why = AsRef::<str>::as_ref(&why),);
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("stage.pair.tern_can_t_use_this_code"),
				&sub,
			);
			None
		},
	}
}

/// `text` with its first letter capitalized.
fn capitalized(text: &str) -> String {
	let mut chars = text.chars();
	chars
		.next()
		.map_or_default(|first| first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use stencil_encoding::base64::{Engine as _, URL_SAFE_NO_PAD};
	use stencil_system::{DialogResult, HasSystem as _, SystemEvent};

	use super::*;
	use crate::{
		daemon::remote::pair::{SECRET_LEN, sample_host},
		session::{Session, hosts::HostState},
		settings::Settings,
		view::phone::Script,
	};

	/// A phone client whose window became phone-sized with no render since
	/// takes the phone shell before it asks: the scanner's confirm card
	/// asks, never a message box or a toast, and nothing is paired before
	/// Pair, which adds the host.
	#[test]
	fn a_pairing_link_on_a_phone_sized_window_not_yet_rendered_asks_in_the_pair_card() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		assert!(Script::Phone(None).run(&mut app).is_ok(), "a phone client");
		app.ui.set_viewport(390.0, 844.0, 1.0);
		assert!(!crate::view::phone::on(&app), "no render has applied the shell yet");
		let (id, fingerprint) = sample_host();
		let link = Link {
			id,
			fingerprint,
			name: String::from("Paired workstation"),
			user: String::from("you"),
			secret: URL_SAFE_NO_PAD.encode([5; SECRET_LEN]),
			expires: None,
			addrs: Vec::new(),
		};
		let address = link.spec().to_string();
		let paired = |app: &Tern| app.session.hosts().iter().any(|h| h.address() == address);
		let count = |app: &Tern, selector| app.ui.query_all(selector).expect("selector").len();
		app.system_event(&SystemEvent::OpenUrl(link.to_url()));
		assert_eq!(count(&app, ".tn-pp-card"), 1, "the confirm card asks");
		assert_eq!(app.system.dialogs().count(), 0, "no message box");
		assert_eq!(count(&app, "body > .toast"), 0, "no toast");
		assert!(!paired(&app), "nothing is paired before the answer");
		let pair = app.ui.query_all(".tn-pp-pair").expect("selector")[0];
		assert!(app.ui.click(pair), "the Pair button handles the click");
		app.drain_deferred();
		assert!(paired(&app), "Pair adds the host the code names");
	}

	/// The system opening a pairing link (the camera read a code, a page
	/// linked to it) asks first, naming the host, its address and key:
	/// nothing is added before the answer or after Cancel. Pair adds the
	/// host it names under its name, by endpoint id (an ephemeral session
	/// connects nowhere). A broken code adds nothing; other links are not
	/// taken.
	#[test]
	fn a_pairing_link_the_system_opens_asks_before_adding_the_host_it_names() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let (id, fingerprint) = sample_host();
		let link = Link {
			id,
			fingerprint,
			name: String::from("Paired workstation"),
			user: String::from("you"),
			secret: URL_SAFE_NO_PAD.encode([5; SECRET_LEN]),
			expires: None,
			addrs: Vec::new(),
		};
		// By its address: this machine may share the name.
		let address = link.spec().to_string();
		let paired = |app: &Tern| app.session.hosts().iter().any(|h| h.address() == address);
		for (button, adds) in [(1, false), (0, true)] {
			app.system_event(&SystemEvent::OpenUrl(link.to_url()));
			let [question] = app.system.dialogs().collect::<Vec<_>>()[..] else {
				panic!("one pairing question is open");
			};
			assert!(!paired(&app), "nothing is added before the answer");
			stencil_system::answer_dialog(&mut app, question, DialogResult::Message {
				button,
				checked: false,
			});
			assert_eq!(paired(&app), adds, "button {button}");
			assert_eq!(app.system.dialogs().count(), 0);
		}
		let host = app
			.session
			.hosts()
			.iter()
			.find(|h| h.address() == address)
			.expect("the host is added");
		assert_eq!(host.name, "Paired workstation");
		assert_eq!(host.link.state, HostState::Connecting);
		let hosts = app.session.hosts().len();
		assert!(open_url(&mut app, "tern://pair?v=1&id=nope"), "a broken code is still ours");
		assert_eq!(app.session.hosts().len(), hosts, "and adds nothing");
		assert!(!open_url(&mut app, "https://example.com/pair"));
	}
}
