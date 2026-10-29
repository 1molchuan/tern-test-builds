//! The [`Spelling`] extension in a headless session: the `spelling` word's
//! dictionary marks words, and the text-field menu replaces them.

use std::path::PathBuf;

use serde_json::{Value, json};
use stencil_harness::{Harness, Session, Viewport, scenario::NoWorld};
use stencil_platform::WindowOptions;
use stencil_spelling::{Spelling, text_field_action, text_field_menu};
use stencil_ui::{EventKind, HasUi, PointerButton, Tag, Ui};
use stencil_window::{App, Doc, Extensions, Menus, Mode};

/// A document with one textarea whose secondary presses open the
/// text-field menu, logging the other menu actions.
struct Memo {
	/// The UI.
	ui:    Ui<Self>,
	/// Its menus.
	menus: Menus,
	/// Menu actions not handled by [`text_field_action`].
	log:   Vec<String>,
}

impl HasUi for Memo {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl Doc for Memo {
	fn menus(&mut self) -> Option<&mut Menus> {
		Some(&mut self.menus)
	}

	fn menu_action(&mut self, id: &str) {
		if !text_field_action(self, id) {
			self.log.push(id.to_owned());
		}
	}
}

impl Harness for Memo {
	type World = NoWorld<Self>;
}

impl App for Memo {
	const ID: &'static str = "com.example.memo";
	const NAME: &'static str = "memo";

	fn window() -> WindowOptions {
		WindowOptions::default()
	}

	fn extensions<D: Doc>() -> Extensions<D> {
		Extensions::default().with(Spelling::default())
	}

	fn boot(_: &[String], _: Mode) -> Result<Self, String> {
		let mut ui = Ui::new();
		let area = ui.create(Tag::Textarea);
		let body = ui.body();
		ui.append(body, area);
		ui.on(area, EventKind::PointerDown, move |memo: &mut Self, event| {
			if event.button == PointerButton::Secondary {
				text_field_menu(memo, area, event.x, event.y);
			}
		});
		Ok(Self { ui, menus: Menus::default(), log: Vec::new() })
	}
}

#[test]
fn headless_dictionary_marks_words_and_the_menu_replaces_them() {
	let mut session = Session::<Memo>::new(Vec::new()).expect("a GPU");
	let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
	session
		.open("spelling", PathBuf::new(), viewport, false, "")
		.expect("boots");
	let mut run = |line: &str| session.control(line).0.expect(line);
	let field = |tree: Option<Value>| tree.expect("json")["tree"][0].clone();

	run("click textarea");
	run("type \"helo wrld \"");
	assert_eq!(field(run("tree"))["misspelled"], Value::Null, "nothing is misspelled yet");
	run("spelling helo=hello,halo wrld");
	let area = field(run("tree"));
	assert_eq!(area["misspelled"], json!(["helo", "wrld"]));

	// Right-click the first word: its top-left is inside the border and
	// padding (3 px) at the first line.
	let [x, y] = [area["rect"][0].as_f64().unwrap() + 8.0, area["rect"][1].as_f64().unwrap() + 8.0];
	run(&format!("click {x} {y} right"));
	let popup = run("menus").expect("json")["popup"]["items"].clone();
	let ids: Vec<&str> = popup
		.as_array()
		.expect("rows")
		.iter()
		.map(|row| {
			row["id"]
				.as_str()
				.or_else(|| row["role"].as_str())
				.unwrap_or("-")
		})
		.collect();
	assert_eq!(&ids[..5], [
		"stencil.spelling.guess.0",
		"stencil.spelling.guess.1",
		"-",
		"stencil.spelling.learn",
		"stencil.spelling.ignore"
	]);
	assert_eq!(popup[0]["label"], "hello");

	run("menu stencil.spelling.guess.0");
	let area = field(run("tree"));
	assert_eq!(area["value"], "hello wrld ");
	assert_eq!(area["misspelled"], json!(["wrld"]));
	run("key Meta+z");
	assert_eq!(field(run("tree"))["value"], "helo wrld ", "one undo step");

	run("spelling off");
	assert_eq!(field(run("tree"))["misspelled"], Value::Null);
	drop(run);
	assert!(session.app().log.is_empty());
}
