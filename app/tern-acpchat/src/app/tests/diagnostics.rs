//! What language servers find wrong with edited files, on the edits' cards.

use std::cell::RefCell;

use super::*;
use crate::{
	diagnostics::{Problem, Watch},
	view::tools::testkit::{all, child_roles, render, tool},
};

/// A chat whose edited files are followed by the test, as they come.
fn followed() -> (Chat, std::rc::Rc<RefCell<Vec<Watch>>>) {
	let mut chat = Chat::agy();
	let watches = std::rc::Rc::<RefCell<Vec<Watch>>>::default();
	let to = std::rc::Rc::clone(&watches);
	chat.app.launch.diagnostics = Some(Box::new(move |watch| to.borrow_mut().push(watch)));
	(chat, watches)
}

impl Chat {
	/// The agent edits `path`, as call `id`.
	fn edit(&mut self, id: &str, path: &str) {
		for update in [
			json!({"sessionUpdate": "tool_call", "toolCallId": id, "kind": "edit",
				"title": "Edit", "status": "in_progress",
				"content": [{"type": "diff", "path": path, "oldText": "a\n", "newText": "b\n"}]}),
			json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"}),
			// Claude patches a finished call once more.
			json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "title": "Edited"}),
		] {
			let update = serde_json::from_value(update).expect("an update");
			let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
			self.app.event(&mut self.ui, Event::Update(note));
		}
	}

	/// The text of call `id`'s card, and whether it lists problems.
	fn card(&mut self, id: &str) -> (String, bool) {
		self.app.drain_diagnostics();
		let nodes = render(&self.app.transcript);
		let card = tool(&nodes, id);
		let mut text = card.props().get("badges").map_or_default(Value::to_string);
		for row in all(card, "row") {
			collect_text(row, &mut text);
		}
		(
			text,
			child_roles(card)
				.iter()
				.any(|role| role == "omp.tool.diagnostics"),
		)
	}
}

fn problem(error: bool, line: u32, message: &str) -> Problem {
	Problem {
		error,
		line,
		col: 9,
		message: message.into(),
		source: Some("rustc".into()),
		code: Some("E0609".into()),
	}
}

#[test]
fn the_newest_edit_of_a_file_shows_its_problems() {
	let (mut chat, watches) = followed();
	chat.edit("e1", "/work/app/src/a.rs");
	assert_eq!(watches.borrow().len(), 1, "followed once");
	assert_eq!(watches.borrow()[0].path, Path::new("/work/app/src/a.rs"));
	assert_eq!(chat.card("e1"), (String::new(), false), "nothing until something is found");

	(watches.borrow()[0].report)(vec![
		problem(true, 214, "no field `timer`\n  on type `Tool`"),
		problem(false, 12, "unused import"),
	]);
	let (text, listed) = chat.card("e1");
	assert!(listed);
	for part in ["1 error", "214:9", "no field `timer` on type `Tool` (rustc E0609)", "12:9"] {
		assert!(text.contains(part), "{part}: {text}");
	}

	// The next edit's take their place, and the first edit's late ones are
	// about text that is gone.
	chat.edit("e2", "/work/app/src/a.rs");
	assert!(watches.borrow()[0].stop.is_disconnected());
	assert_eq!(chat.card("e1"), (String::new(), false));
	(watches.borrow()[0].report)(vec![problem(true, 1, "stale")]);
	(watches.borrow()[1].report)(vec![problem(false, 3, "unused variable")]);
	assert_eq!(chat.card("e1"), (String::new(), false));
	let (text, _) = chat.card("e2");
	assert!(text.contains("1 warning") && text.contains("unused variable"), "{text}");

	// Fixed elsewhere: the server says so, and the card is an edit's again.
	(watches.borrow()[1].report)(Vec::new());
	assert_eq!(chat.card("e2"), (String::new(), false));
}

#[test]
fn an_edit_of_several_files_lists_errors_first_and_names_their_files() {
	let (mut chat, watches) = followed();
	let diff = |path: &str, kind: &str| json!({"type": "diff", "path": path, "oldText": "a\n", "newText": "b\n", "_meta": {"kind": kind}});
	let call = json!({"sessionUpdate": "tool_call", "toolCallId": "m", "kind": "edit",
		"title": "Editing files", "status": "completed",
		"content": [diff("src/a.rs", "update"), diff("src/gone.rs", "delete"), diff("src/b.rs", "update")]});
	let update = serde_json::from_value(call).expect("an update");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
	chat.app.launch.cwd = "/work/app".into();
	chat.app.event(&mut chat.ui, Event::Update(note));
	let paths: Vec<_> = watches.borrow().iter().map(|w| w.path.clone()).collect();
	assert_eq!(paths, [Path::new("/work/app/src/a.rs"), Path::new("/work/app/src/b.rs")]);
	(watches.borrow()[0].report)(vec![problem(false, 7, "unused import")]);
	(watches.borrow()[1].report)(vec![problem(true, 3, "no field")]);
	let (text, _) = chat.card("m");
	let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part}: {text}"));
	assert!(at("1 error") < at("b.rs:3:9") && at("b.rs:3:9") < at("a.rs:7:9"), "{text}");
}

#[test]
fn a_replayed_or_failed_edit_is_not_followed() {
	let (mut chat, watches) = followed();
	chat.app.session.opening = Some(acp::SessionId::new("s1"));
	chat.edit("old", "/work/app/src/a.rs");
	chat.app.session.opening = None;
	let failed = json!({"sessionUpdate": "tool_call", "toolCallId": "bad", "kind": "edit",
		"title": "Edit", "status": "failed",
		"content": [{"type": "diff", "path": "/work/app/src/a.rs", "oldText": "a", "newText": "b"}]});
	let update = serde_json::from_value(failed).expect("an update");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
	assert!(watches.borrow().is_empty());
}
