//! System notifications for what calls for you while Tern is in the
//! background.
//!
//! A program in a pane starting to wait on you (an agent blocked or asking;
//! Settings › Agents › Notifications › Needs attention,
//! `agents.notify_needs_attention`, on by default) and, when asked for, one
//! saying its turn ended (Turn finished, `agents.notify_turn_finished`).
//!
//! They follow the needs-attention inbox ([`crate::inbox`]): an entry
//! recorded while none of Tern's windows is the key window posts one through
//! [`stencil_system::System::notify`] (Notification Center, a freedesktop
//! notification, a Windows toast, the web Notification API), titled with the
//! pane's label, under its session when that is another one, and saying
//! what happened. Its id names the pane (`pane:12`), so a newer one about
//! the same pane replaces it. Clicking it brings Tern forward, this window in
//! front, on that pane (switching tab and session). While Tern is the
//! active app nothing posts: the banners ([`super::banners`]) say it.
//! Entries already in the inbox when the window opens never post.

use stencil_system::Notification;

use super::{
	Tern,
	inbox::{Row, phrase},
};
use crate::{
	inbox::Entry,
	session::{Alert, Session},
	settings::agents::AgentSettings,
};

/// What a pane's notification id starts with (`pane:12`).
const PREFIX: &str = "pane:";

/// What the window posted.
#[derive(Debug, Default)]
pub struct Notices {
	/// Inbox entries numbered below it were considered already.
	next:  u64,
	/// A click on a notification asked for this window to come to the front:
	/// a desktop window shows itself on its next turn ([`take_raise`]).
	raise: bool,
}

/// Starts after the entries the inbox holds as the window opens.
pub const fn mount(app: &mut Tern) {
	app.notices.next = app.session.inbox.next();
}

/// Posts a notification for each inbox entry recorded since the last sync
/// that [`posts`] lets through, oldest first (so a pane's newest stays).
pub fn sync(app: &mut Tern) {
	let next = app.session.inbox.next();
	let from = std::mem::replace(&mut app.notices.next, next);
	if from >= next {
		return;
	}
	let active = super::windows::any_focused(app);
	for notification in due(&app.session, from, active) {
		app.system.notify(notification);
	}
}

/// The notifications session `s`'s inbox entries numbered `from` up post
/// ([`posts`]; Tern `active` or not), oldest first.
fn due(s: &Session, from: u64, active: bool) -> Vec<Notification> {
	s.inbox
		.entries()
		.iter()
		.rev()
		.filter(|e| e.seq >= from && posts(e.alert, active, &s.settings.agents))
		.filter_map(|e| notification(s, e))
		.collect()
}

/// Whether `alert` posts a system notification.
///
/// Never while Tern is the `active` app; otherwise a program waiting on you
/// when Needs attention is on, one saying its turn finished or failed when
/// Turn finished is on. A bell, a long command finishing and a program
/// exiting never post.
pub const fn posts(alert: Alert, active: bool, agents: &AgentSettings) -> bool {
	if active {
		return false;
	}
	match alert {
		Alert::Waiting => agents.notify_needs_attention,
		Alert::Finished | Alert::Failed => agents.notify_turn_finished,
		Alert::Bell | Alert::Done(_) | Alert::Exited(_) => false,
	}
}

/// A click on notification `id`: a pane's brings Tern forward, this window
/// in front, on that pane. False for another notification.
pub fn clicked(app: &mut Tern, id: &str) -> bool {
	let Some(pane) = pane_of(id) else {
		return false;
	};
	app.system.activate_app();
	app.notices.raise = true;
	if app.session.pane(pane).is_some() {
		app.session.focus(pane);
	}
	app.render();
	true
}

/// Whether a click asked for this window to come to the front since the
/// last call.
pub fn take_raise(app: &mut Tern) -> bool {
	std::mem::take(&mut app.notices.raise)
}

/// The notification for entry `e`; `None` once its pane is gone.
fn notification(s: &Session, e: &Entry) -> Option<Notification> {
	let row = Row::of(s, e)?;
	let (line, _) = row.line();
	let said = phrase(row.alert);
	let body = if line == said {
		line
	} else {
		format!("{said}: {line}")
	};
	let session = s
		.pane_tab(row.pane)
		.map(|t| t.space)
		.filter(|&space| space != s.space)
		.and_then(|space| s.space_of(space))
		.map(|sp| sp.name.clone());
	Some(Notification {
		id: id(row.pane),
		title: row.label,
		subtitle: session,
		body,
		..Notification::default()
	})
}

/// Pane `pane`'s notification id.
fn id(pane: u64) -> String {
	format!("{PREFIX}{pane}")
}

/// The pane notification `id` is about.
fn pane_of(id: &str) -> Option<u64> {
	id.strip_prefix(PREFIX)?.parse().ok()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn agents(needs_attention: bool, turn_finished: bool) -> AgentSettings {
		AgentSettings {
			notify_needs_attention: needs_attention,
			notify_turn_finished: turn_finished,
			..AgentSettings::default()
		}
	}

	#[test]
	fn waiting_posts_only_in_the_background_with_needs_attention_on() {
		let on = agents(true, false);
		let off = agents(false, true);
		assert!(posts(Alert::Waiting, false, &on));
		assert!(!posts(Alert::Waiting, true, &on), "never while Tern is active");
		assert!(!posts(Alert::Waiting, false, &off));
		assert!(!posts(Alert::Waiting, true, &off));
	}

	#[test]
	fn a_finished_turn_posts_only_in_the_background_with_turn_finished_on() {
		let on = agents(false, true);
		let off = agents(true, false);
		for alert in [Alert::Finished, Alert::Failed] {
			assert!(posts(alert, false, &on), "{alert:?}");
			assert!(!posts(alert, true, &on), "{alert:?} never while Tern is active");
			assert!(!posts(alert, false, &off), "{alert:?}");
			assert!(!posts(alert, true, &off), "{alert:?}");
		}
	}

	#[test]
	fn defaults_post_waiting_but_not_finished_turns() {
		let defaults = AgentSettings::default();
		assert!(posts(Alert::Waiting, false, &defaults));
		assert!(!posts(Alert::Finished, false, &defaults));
		assert!(!posts(Alert::Failed, false, &defaults));
	}

	#[test]
	fn bells_commands_and_exits_never_post() {
		let all = agents(true, true);
		for alert in [Alert::Bell, Alert::Done(0), Alert::Done(1), Alert::Exited(130)] {
			assert!(!posts(alert, false, &all), "{alert:?}");
		}
	}

	/// A session whose shells never start (no wake).
	fn session(agents: AgentSettings) -> Session {
		let settings = crate::settings::Settings { agents, ..Default::default() };
		Session::new(settings, std::env::temp_dir(), true)
	}

	#[test]
	fn a_pane_waiting_out_of_sight_posts_under_its_session_unless_tern_is_active() {
		let mut s = session(AgentSettings::default());
		let home = s.space;
		s.new_space(Some(String::from("api")));
		let pane = s.focus_id().expect("a pane");
		let label = s
			.pane(pane)
			.map(crate::session::Pane::label)
			.expect("its label");
		// Back in the first session: the pane's is another one.
		s.switch_space(home);
		assert_ne!(s.focus_id(), Some(pane));
		let from = s.inbox.next();
		s.record(pane, Alert::Waiting, String::from("Allow edit?"));
		assert_eq!(due(&s, from, false), [Notification {
			id: format!("pane:{pane}"),
			title: label,
			subtitle: Some(String::from("api")),
			body: String::from("Waiting for you: Allow edit?"),
			..Notification::default()
		}]);
		assert!(due(&s, from, true).is_empty(), "never while Tern is active");
		assert!(due(&s, s.inbox.next(), false).is_empty(), "each entry posts once");
	}

	#[test]
	fn a_finished_turn_posts_only_once_asked_for() {
		let mut s = session(AgentSettings::default());
		let pane = s.focus_id().expect("a pane");
		let from = s.inbox.next();
		s.record(pane, Alert::Finished, String::from("Refactored the parser"));
		assert!(due(&s, from, false).is_empty(), "off by default");
		s.settings.agents.notify_turn_finished = true;
		let posted = due(&s, from, false);
		assert_eq!(posted.len(), 1);
		assert_eq!(posted[0].body, "Finished: Refactored the parser");
		assert_eq!(posted[0].subtitle, None, "the pane is in the current session");
	}

	#[test]
	fn a_click_brings_the_window_forward_on_its_pane() {
		let mut s = session(AgentSettings::default());
		let first = s.focus_id().expect("a pane");
		s.new_space(Some(String::from("api")));
		let mut app = Tern::new(s);
		app.session.set_wake(stencil_thread::Wake::Noop);
		assert_ne!(app.session.focus_id(), Some(first));
		assert!(clicked(&mut app, &id(first)));
		assert_eq!(app.session.focus_id(), Some(first), "the pane's session and tab come back");
		assert!(take_raise(&mut app), "the window comes to the front");
		assert!(!take_raise(&mut app), "once");
		assert!(!clicked(&mut app, super::super::carly::NOTIFICATION), "Carly's is hers");
		assert!(!take_raise(&mut app));
	}
}
