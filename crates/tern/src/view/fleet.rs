//! What needs the user in other panes, as cards in a chat's tray
//! ([`stencil_surface::Away`], `stencil_surface::tray`).
//!
//! The inbox's entries that wait on the user or failed ([`Alert::Waiting`],
//! [`Alert::Failed`]) become cards at the head of every omp chat's tray,
//! the chat's own pane left out ([`stencil_surface::Fleet::here`]): the
//! entry's pane label and session, its line and age, and the approval that
//! pane's program asks, if any ([`attention::approval`]). Waiting ones come
//! first, newest first within each. A card's Allow once, Allow for session
//! and Deny answer that pane's approval as its own buttons would
//! ([`attention::Approval::event`]); Jump, and any answer once it no longer
//! asks, goes there as the inbox's jump does ([`jump`]). The bell keeps
//! every entry: these cards only show them where the user already looks.

use stencil_surface::{Away, FleetAct};

use super::{Tern, inbox::Row};
use crate::{
	attention::{self, Answer},
	session::{Alert, Session},
};

/// The cards the trays draw from `s`'s inbox (see the module docs).
pub fn away(s: &Session) -> Vec<Away> {
	let mut out: Vec<(bool, Away)> = s
		.inbox
		.entries()
		.iter()
		.filter(|e| matches!(e.alert, Alert::Waiting | Alert::Failed))
		.filter_map(|e| {
			let row = Row::of(s, e)?;
			let session = s
				.pane_tab(e.pane)
				.and_then(|t| s.space_of(t.space))
				.map_or_default(|sp| sp.name.clone());
			let approval = s
				.pane(e.pane)
				.and_then(|p| p.term.as_ref())
				.and_then(|t| attention::approval(t.screen()))
				.map(|a| a.scopes);
			let failed = e.alert == Alert::Failed;
			Some((failed, Away {
				origin: e.pane,
				failed,
				session,
				label: row.label,
				detail: row.detail,
				age: row.ago.unwrap_or_default(),
				approval,
			}))
		})
		.collect();
	// Entries are newest first; the sort keeps that within each state.
	out.sort_by_key(|(failed, _)| *failed);
	out.into_iter().map(|(_, a)| a).collect()
}

/// Does `act` for the card of pane `pane` (a tray's
/// [`stencil_surface::Output::Fleet`]).
pub fn act(app: &mut Tern, pane: u64, act: FleetAct) {
	let answer = match act {
		FleetAct::Allow { session: false } => Some(Answer::Once),
		FleetAct::Allow { session: true } => Some(Answer::Session),
		FleetAct::Deny => Some(Answer::Deny),
		FleetAct::Jump => None,
	};
	if let Some(answer) = answer
		&& answer_approval(app, pane, answer)
	{
		return;
	}
	jump(app, pane);
}

/// Answers the approval pane `pane`'s program asks; false when it asks none
/// (any more).
fn answer_approval(app: &mut Tern, pane: u64, answer: Answer) -> bool {
	let asked = app
		.session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.and_then(|t| attention::approval(t.screen()));
	let Some(asked) = asked else {
		return false;
	};
	let event = asked.event(answer);
	let Some(term) = app.session.pane_mut(pane).and_then(|p| p.term.as_mut()) else {
		return false;
	};
	term.respond(|s| s.surface_event(&event));
	app.render();
	true
}

/// Goes to pane `pane`, switching tab and session, as an inbox row does.
fn jump(app: &mut Tern, pane: u64) {
	if app.session.pane(pane).is_none() {
		return;
	}
	app.session.focus(pane);
	app.ui.blur();
	super::stage::focus_grid(app);
	app.render();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn panes_that_wait_on_you_come_first_then_failed_ones_and_nothing_else() {
		let mut s =
			Session::new(crate::settings::Settings::default(), std::path::PathBuf::from("/tmp"), true);
		let here = s.focus_id().expect("a pane");
		s.record(here, Alert::Bell, String::from("vim"));
		s.new_space(Some(String::from("infra")));
		let failed = s.focus_id().expect("a pane");
		s.record(failed, Alert::Failed, String::from("cargo test · exit 101"));
		s.new_space(Some(String::from("pi")));
		let waiting = s.focus_id().expect("a pane");
		s.record(waiting, Alert::Done(1), String::from("make"));
		s.record(waiting, Alert::Waiting, String::from("Review 12 files"));
		let cards = away(&s);
		let got: Vec<(u64, bool, &str, &str)> = cards
			.iter()
			.map(|a| (a.origin, a.failed, a.session.as_str(), a.detail.as_str()))
			.collect();
		assert_eq!(got, [
			(waiting, false, "pi", "Review 12 files"),
			(failed, true, "infra", "cargo test · exit 101"),
		]);
	}
}
