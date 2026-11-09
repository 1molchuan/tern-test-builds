//! omp's `@` file strip on a phone: the crumb steps back out of a folder
//! through the composer's text, and a file reference deletes as one token.

mod support;

use serde_json::{Value, json};
use stencil_surface::{EditOp, Output};
use stencil_ui::{EditCommand, NodeId};
use support::Pane;

impl Pane {
	/// A phone pane whose composer editor `in` holds `text`, the caret at
	/// `cursor`, with `decor`.
	fn phone_editor(text: &str, cursor: usize, decor: Value) -> Self {
		let mut pane = Self::new();
		pane.phone = true;
		pane.frame(json!([
			["add", "main", "s1", null, {"id": "main", "k": "col"}],
			["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": [
				{"id": "k", "k": "col", "p": {"role": "omp.editor"}, "c": [
					{"id": "in", "k": "editor", "p": {"text": text, "cursor": cursor, "decor": decor}}
				]}
			]}],
			["add", "layer", "s1", null, {"id": "layer", "k": "col"}],
			["focus", "in"]
		]));
		pane.sync();
		pane
	}

	/// The `@` strip listing `src/`: a folder and a file.
	fn strip(&mut self) {
		let item = |id: &str, name: &str, icon: &str| {
			json!({"id": format!("f.list/{id}"), "k": "item", "p": {
				"label": [{"t": name, "s": "strong"}], "detail": "", "icon": icon
			}})
		};
		self.frame(json!([["add", "ac", "layer", null, {"id": "ac", "k": "overlay", "p": {
			"anchor": {"caret": "in"}, "role": "omp.autocomplete"
		}, "c": [{"id": "f", "k": "col", "c": [{"id": "f.list", "k": "list", "c": [
			item("src/surface/", "surface/", "folder"),
			item("src/lib.rs", "lib.rs", "file")
		]}]}]}]]));
		self.sync();
		self.sync();
	}

	fn events(&mut self) -> Vec<Value> {
		self
			.view
			.take()
			.into_iter()
			.filter_map(|out| match out {
				Output::Event(ev) => Some(ev),
				_ => None,
			})
			.collect()
	}

	/// The attached element with class `class`.
	fn by_class(&self, class: &str) -> NodeId {
		let ui = &self.app.ui;
		ui.nodes
			.iter()
			.map(|(id, _)| id)
			.find(|&id| ui.is_attached(id) && ui.has_class(id, class))
			.unwrap_or_else(|| panic!("no .{class}"))
	}
}

#[test]
fn the_crumb_steps_back_out_of_the_folder() {
	let mut pane = Pane::phone_editor("look at @src/", 13, json!([]));
	pane.strip();
	let crumb = pane.by_class("ph-crumb");
	assert!(!pane.app.ui.has_class(crumb, "sf-hidden"), "inside src/");
	assert_eq!(pane.app.ui.text_content(crumb), "‹src/");
	pane.events();
	pane.click(crumb);
	pane.sync();
	assert_eq!(pane.events(), [
		json!({"ev": "edit", "sf": "s1", "id": "in", "from": 9, "to": 13, "text": "", "cursor": 9, "len": 13})
	]);
}

#[test]
fn a_file_reference_deletes_as_one_token() {
	let decor = json!([{"from": 8, "to": 19, "s": "accent strong"}]);
	let mut pane = Pane::phone_editor("look at @src/lib.rs ", 19, decor);
	let erase = EditOp::Command(EditCommand::DeleteBackward);
	assert!(pane.view.accepts(&pane.app.ui, erase), "the token is native editing's");
	let edited = pane
		.view
		.edit(&mut pane.app.ui, erase)
		.expect("deletes the token");
	assert_eq!(
		edited.event,
		Some(
			json!({"ev": "edit", "sf": "s1", "id": "in", "from": 8, "to": 19, "text": "", "cursor": 8, "len": 20})
		)
	);
}
