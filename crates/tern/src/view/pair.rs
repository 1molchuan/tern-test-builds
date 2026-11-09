//! "Connect from mobile": pairing a phone with a computer by a code.
//!
//! The phone's camera opens a host's code (`tern://pair?…`,
//! [`crate::daemon::remote::pair`]) in Tern, which pairs with that host
//! ([`open_url`]); on a machine that serves its sessions, the sheet shows
//! this machine's code ([`sheet`]).

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod sheet;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use sheet::{Script, Sheet, Step, is_open, open, poll, state};
use stencil_kit::ToastLevel;

use super::Tern;
use crate::daemon::remote::pair::{Link, is_pair_link};

/// Pairs with the host a "Connect from mobile" link names; `false` for any
/// other link.
///
/// The system opened `url`, a `tern://pair` link the camera read: the session
/// pins its key, connects with the link's code and shows its sessions once in
/// ([`crate::session::Session::pair_host`]).
pub fn open_url(app: &mut Tern, url: &str) -> bool {
	if !is_pair_link(url) {
		return false;
	}
	match Link::parse(url) {
		Ok(link) => {
			tracing::info!(host = %link.name, "pairing with a Connect from mobile code");
			if let Err(error) = app.session.pair_host(&link) {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					&format!("Could not pair with {}", link.name),
					&error,
				);
			}
		},
		Err(error) => {
			tracing::warn!(error = %error, "not a pairing link Tern takes");
			let why = capitalized(&error.to_string());
			let sub = format!("{why}. Show a new one on your computer and scan it again.");
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "Tern can't use this code", &sub);
		},
	}
	app.render();
	true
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
	use stencil_system::{HasSystem as _, SystemEvent};

	use super::*;
	use crate::{
		daemon::remote::pair::{SECRET_LEN, sample_host},
		session::{Session, hosts::HostState},
		settings::Settings,
	};

	/// The system opening a pairing link (the camera read a code) reaches
	/// the pairing path: the host it names is added under its name, by
	/// endpoint id (an ephemeral session connects nowhere). A broken code
	/// adds nothing; other links are not taken.
	#[test]
	fn a_pairing_link_the_system_opens_adds_the_host_it_names() {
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
		app.system_event(&SystemEvent::OpenUrl(link.to_url()));
		// By its address: this machine may share the name.
		let address = link.spec().to_string();
		let host = app
			.session
			.hosts()
			.iter()
			.find(|h| h.address() == address)
			.expect("the host is added");
		assert_eq!(host.name, "Paired workstation");
		assert_eq!(host.state, HostState::Connecting);
		let hosts = app.session.hosts().len();
		assert!(open_url(&mut app, "tern://pair?v=1&id=nope"), "a broken code is still ours");
		assert_eq!(app.session.hosts().len(), hosts, "and adds nothing");
		assert!(!open_url(&mut app, "https://example.com/pair"));
	}
}
