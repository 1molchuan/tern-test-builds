//! Links to a chat by its reference, `tern://chat/REF`: what agents put into
//! their replies for the tasks and chats they tell the user of
//! (`tern agents`).
//!
//! A click goes to the chat where this window shows it. One put away with its
//! task is opened again as Copy link to chat's links are
//! ([`super::session_link`]), which asks first.

use stencil_i18n::tr;
use stencil_kit::ToastLevel;

use super::{Tern, notices};
use crate::session::orchestration::api;

const PREFIX: &str = "tern://chat/";
/// The longest reference read.
const MAX_REF: usize = 128;

/// The reference link `url` names; `None` for any other link, empty for one
/// that names nothing a chat can go by.
fn reference(url: &str) -> Option<&str> {
	let url = url.trim();
	let head = url.get(..PREFIX.len())?;
	if !head.eq_ignore_ascii_case(PREFIX) {
		return None;
	}
	let spec = url[PREFIX.len()..].trim_end_matches('/');
	let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
	let known = spec.len() <= MAX_REF && spec.chars().all(plain);
	Some(if known { spec } else { "" })
}

/// The link to the chat `spec` names.
#[cfg(desktop)]
pub(super) fn to(spec: &str) -> String {
	format!("{PREFIX}{spec}")
}

/// Goes to the chat link `url` names; `false` for any other link.
pub(in crate::view) fn open_url(app: &mut Tern, url: &str) -> bool {
	let Some(spec) = reference(url) else {
		return false;
	};
	match api::pane_called(&app.session, spec) {
		Ok(pane) => {
			notices::bring_forward(app, Some(pane));
			return true;
		},
		#[cfg(desktop)]
		Err(_) if super::session_link::open_chat(app, spec) => {},
		Err(error) => gone(app, &error.to_string()),
	}
	app.render();
	true
}

/// Says that there is no chat to go to, and `why`.
pub(super) fn gone(app: &mut Tern, why: &str) {
	let title = tr!("stage.session_link.the_chat_is_gone");
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &title, why);
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{session::Session, settings::Settings};

	#[test]
	fn only_a_plain_reference_names_a_chat() {
		assert_eq!(reference("tern://chat/abc-1_F"), Some("abc-1_F"));
		assert_eq!(reference(" TERN://CHAT/abc/ "), Some("abc"));
		for nothing in ["tern://chat/", "tern://chat/a/../b", "tern://chat/a?x=1", "tern://chat/项目"]
		{
			assert_eq!(reference(nothing), Some(""), "{nothing}");
		}
		for other in ["tern://omp?v=1&pane=1", "tern://chat", "https://chat/abc", "项目"] {
			assert_eq!(reference(other), None, "{other}");
		}
	}

	#[test]
	fn a_link_goes_to_its_chat_and_one_to_no_chat_says_so() {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let first = s.focus_id().unwrap();
		s.new_tab();
		let second = s.focus_id().unwrap();
		for pane in [first, second] {
			s.pane_mut(pane).unwrap().term = Some(crate::view::surface::omp_chat(
				serde_json::json!({"sendable": true}),
				crate::session::tests::Heard(std::sync::Arc::default()),
			));
		}
		let chat = api::chat_ref(&mut s, first).unwrap();
		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		let click = stencil_ui::Modifiers::default();
		super::super::follow_link(&mut app, second, &format!("tern://chat/{chat}"), click, true);
		assert_eq!(app.session.focus_id(), Some(first));
		app.session.focus(second);
		for nobody in ["tern://chat/zzzz", "tern://chat/"] {
			assert!(open_url(&mut app, nobody));
			assert_eq!(app.session.focus_id(), Some(second));
		}
		assert!(!open_url(&mut app, "https://example.com"));
	}
}
