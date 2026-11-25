//! `actions.outside`: a press starting outside the node sends its action;
//! one on the node or in the dock's composer, which writes to it, does not.

use serde_json::{Value, json};

use crate::support::Pane;

/// A note with an `outside` action over another block, and a composer in
/// the dock.
fn pane() -> Pane {
	let mut pane = Pane::new();
	pane.frame(json!([
		["add", "main", "s1", null, {"id": "main", "k": "col", "c": [
			{"id": "note", "k": "col", "p": {"actions": {"click": "focus", "outside": "blur"}}, "c": [
				{"id": "q", "k": "text", "p": {"text": "how much is left?"}},
			]},
			{"id": "other", "k": "text", "p": {"text": "the chat goes on"}},
		]}],
		["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": [
			{"id": "composer", "k": "col", "p": {"composerPart": "composer"}, "c": [
				{"id": "in", "k": "input", "p": {"text": ""}},
			]},
			{"id": "status", "k": "text", "p": {"text": "Working…"}},
		]}],
	]));
	pane.sync();
	pane.view.take();
	pane
}

/// Clicks node `id` and returns the `act`s of the action events it sent.
fn acts(pane: &mut Pane, id: &str) -> Vec<(String, String)> {
	pane.click_id(id);
	pane
		.events()
		.into_iter()
		.filter(|ev| ev["ev"] == "action")
		.map(|ev: Value| {
			(
				ev["id"].as_str().unwrap_or_default().into(),
				ev["act"].as_str().unwrap_or_default().into(),
			)
		})
		.collect()
}

#[test]
fn a_press_outside_the_node_sends_its_outside_action() {
	let mut p = pane();
	assert_eq!(acts(&mut p, "other"), [("note".into(), "blur".into())]);
	assert_eq!(
		acts(&mut p, "status"),
		[("note".into(), "blur".into())],
		"the dock outside the composer"
	);
}

#[test]
fn a_press_on_the_node_or_in_the_composer_keeps_it() {
	let mut p = pane();
	assert_eq!(acts(&mut p, "q"), [("note".into(), "focus".into())]);
	assert_eq!(acts(&mut p, "in"), []);
}
