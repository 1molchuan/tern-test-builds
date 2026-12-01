//! What a pane's program asks of its user, read from its terminal alone.
//!
//! A window turns it into its needs-attention inbox
//! ([`crate::session::Session`], [`Alert`]) and the session daemon into
//! what it tells the clients following it ([`crate::daemon`]), so both
//! read a program the same way: its status reports (OSC 7501), a
//! notification (OSC 9/99/777) from a program that reports none, and the
//! structured approval it waits on (an omp tool asking), with the event
//! that answers it from outside its own buttons ([`Approval::event`]): a
//! notification's, or a phone's Lock Screen through the daemon.

use stencil_term::{
	Notification, Screen,
	status::{Record, State},
};

use crate::session::Alert;

/// What a pane's program is doing, as far as its user is concerned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AttentionState {
	/// At rest, or it never said.
	#[default]
	Idle,
	/// It says it works (OSC 7501 `working`).
	Working,
	/// It waits on the user: it says it is blocked (OSC 7501 `blocked`),
	/// or, not reporting its status, sent a notification (OSC 9/99/777).
	Waiting,
	/// It says it finished a piece of work (OSC 7501 `done`).
	Finished,
	/// It says it failed and stopped (OSC 7501 `error`).
	Failed,
}

impl AttentionState {
	/// The state of a program whose terminal's current status record
	/// (`stencil_term::Event::Status`) says `state`; `None`: no record.
	pub const fn of(state: Option<State>) -> Self {
		match state {
			Some(State::Blocked) => Self::Waiting,
			Some(State::Done) => Self::Finished,
			Some(State::Error) => Self::Failed,
			Some(state) if state.under_way() => Self::Working,
			_ => Self::Idle,
		}
	}

	/// The state a notification from the program of `screen` puts it in:
	/// waiting, unless the program reports its status, which then says when
	/// it waits or finished (its notices only repeat it).
	pub fn of_notice(screen: &Screen) -> Option<Self> {
		(!screen.status().reported()).then_some(Self::Waiting)
	}

	/// The inbox alert a program entering it raises; `None` when it does
	/// not call for its user.
	pub const fn alert(self) -> Option<Alert> {
		match self {
			Self::Waiting => Some(Alert::Waiting),
			Self::Finished => Some(Alert::Finished),
			Self::Failed => Some(Alert::Failed),
			Self::Idle | Self::Working => None,
		}
	}
}

/// A status report's task label and message for inboxes and notifications;
/// an unlabeled child uses its id so its work can be distinguished.
pub fn status_text(record: Record) -> String {
	let label = record
		.title
		.or_else(|| (!record.id.is_empty()).then_some(record.id));
	match (label, record.msg) {
		(Some(mut label), Some(message)) => {
			label.push_str(": ");
			label.push_str(&message);
			label
		},
		(Some(label), None) => label,
		(None, message) => message.unwrap_or_default(),
	}
}

/// A notification's headline and what stands under it: its title and body,
/// or the body alone when it has no title.
pub fn notice_text(notification: Notification) -> (String, String) {
	if notification.title.is_empty() {
		(notification.body, String::new())
	} else {
		(notification.title, notification.body)
	}
}

/// A notification's headline `text` and what stands under it (`sub`,
/// [`notice_text`]) as the one line said of a pane waiting on it.
pub fn notice_line(text: &str, sub: &str) -> String {
	if sub.is_empty() {
		text.to_owned()
	} else {
		format!("{text}: {sub}")
	}
}

/// A structured approval a program waits on: an omp tool asking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
	/// Its surface.
	pub surface: String,
	/// The asking node.
	pub node:    String,
	/// It offers scopes (once, this session, always).
	pub scopes:  bool,
}

/// An answer to an [`Approval`] given outside its own buttons: on a
/// notification, or on a phone's Lock Screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
	/// Allow only this time.
	Once,
	/// Allow for this session.
	Session,
	/// Deny.
	Deny,
}

impl Answer {
	/// The answer button `action` gives (`allow-once`, `allow-session`,
	/// `deny`); `None` for any other, which answers nothing.
	#[must_use]
	pub fn of(action: &str) -> Option<Self> {
		match action {
			"allow-once" => Some(Self::Once),
			"allow-session" => Some(Self::Session),
			"deny" => Some(Self::Deny),
			_ => None,
		}
	}

	/// Its button's action, as [`Answer::of`] reads it and an answer from a
	/// phone says it.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Once => "allow-once",
			Self::Session => "allow-session",
			Self::Deny => "deny",
		}
	}
}

impl Approval {
	/// The action event `answer` sends, as the approval's own buttons do.
	#[must_use]
	pub fn event(&self, answer: Answer) -> serde_json::Value {
		let (act, value) = match (answer, self.scopes) {
			(Answer::Deny, _) => ("deny", None),
			(Answer::Once, true) => ("allow", Some("once")),
			(Answer::Session, true) => ("allow", Some("session")),
			(Answer::Once | Answer::Session, false) => ("allow", None),
		};
		let mut ev =
			serde_json::json!({ "ev": "action", "sf": self.surface, "id": self.node, "act": act });
		if let Some(value) = value {
			ev["value"] = serde_json::json!(value);
		}
		ev
	}
}

/// The approval the program of `screen` waits on, if it asks one: a node of
/// its live surface with `status:"ask"` (`confirm:"scopes"` when it offers
/// scopes).
pub fn approval(screen: &Screen) -> Option<Approval> {
	let surface = screen.surfaces().live()?;
	let doc = surface.doc();
	let mut stack = vec![doc.root()];
	while let Some(node) = stack.pop() {
		if node.prop("status").and_then(serde_json::Value::as_str) == Some("ask") {
			let confirm = node.prop("confirm").and_then(serde_json::Value::as_str);
			return Some(Approval {
				surface: surface.id().to_owned(),
				node:    node.id().to_owned(),
				scopes:  confirm == Some("scopes"),
			});
		}
		stack.extend(doc.children(node));
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_status_maps_to_one_state_and_only_calling_states_alert() {
		let cases = [
			(None, AttentionState::Idle, None),
			(Some(State::Idle), AttentionState::Idle, None),
			(Some(State::Working), AttentionState::Working, None),
			(Some(State::Blocked), AttentionState::Waiting, Some(Alert::Waiting)),
			(Some(State::Done), AttentionState::Finished, Some(Alert::Finished)),
			(Some(State::Error), AttentionState::Failed, Some(Alert::Failed)),
		];
		for (status, state, alert) in cases {
			assert_eq!(AttentionState::of(status), state, "{status:?}");
			assert_eq!(state.alert(), alert, "{state:?}");
		}
	}

	#[test]
	fn a_notice_waits_only_while_its_program_reports_no_status() {
		let mut screen = Screen::new(20, 4);
		assert_eq!(AttentionState::of_notice(&screen), Some(AttentionState::Waiting));
		screen.feed(b"\x1b]7501;state=working\x1b\\");
		assert_eq!(AttentionState::of_notice(&screen), None);
	}

	/// The notification the OSC `bytes` asks a terminal for.
	fn noticed(bytes: &[u8]) -> Notification {
		let mut screen = Screen::new(20, 4);
		screen.feed(bytes);
		screen
			.take_events()
			.into_iter()
			.find_map(|event| match event {
				stencil_term::Event::Notification(notification) => Some(notification),
				_ => None,
			})
			.expect("a notification")
	}

	#[test]
	fn a_notice_reads_as_its_title_alone_or_over_its_body() {
		let (text, sub) = notice_text(noticed(b"\x1b]9;Build done\x07"));
		assert_eq!((text.as_str(), sub.as_str()), ("Build done", ""));
		assert_eq!(notice_line(&text, &sub), "Build done");
		let (text, sub) = notice_text(noticed(b"\x1b]777;notify;omp;Allow edit?\x07"));
		assert_eq!((text.as_str(), sub.as_str()), ("omp", "Allow edit?"));
		assert_eq!(notice_line(&text, &sub), "omp: Allow edit?");
	}

	#[test]
	fn an_answer_is_its_buttons_action_and_nothing_else_answers() {
		for answer in [Answer::Once, Answer::Session, Answer::Deny] {
			assert_eq!(Answer::of(answer.as_str()), Some(answer));
		}
		for other in ["open", "allow", "Deny", "allow-always", ""] {
			assert_eq!(Answer::of(other), None, "{other}");
		}
	}

	#[test]
	fn an_answer_sends_what_the_approvals_own_buttons_send() {
		let scoped =
			Approval { surface: String::from("s:1"), node: String::from("n"), scopes: true };
		let said = |act: &str, value: Option<&str>| {
			let mut ev = serde_json::json!({ "ev": "action", "sf": "s:1", "id": "n", "act": act });
			if let Some(value) = value {
				ev["value"] = serde_json::json!(value);
			}
			ev
		};
		assert_eq!(scoped.event(Answer::Once), said("allow", Some("once")));
		assert_eq!(scoped.event(Answer::Session), said("allow", Some("session")));
		assert_eq!(scoped.event(Answer::Deny), said("deny", None));
		// One that offers no scopes takes no scope: either allow is its one.
		let plain = Approval { scopes: false, ..scoped };
		assert_eq!(plain.event(Answer::Once), said("allow", None));
		assert_eq!(plain.event(Answer::Session), said("allow", None));
		assert_eq!(plain.event(Answer::Deny), said("deny", None));
	}
}
