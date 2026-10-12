//! The link card in a mounted editor: the hover delay, hiding on leave,
//! editing the target and opening it.

use std::fmt::Write as _;

use stencil_ui::{InputEvent, Key, Modifiers, Pointer, paint};

use super::{AWAY_MS, Act, HOVER_MS, button};
use crate::{
	OpenTarget,
	markdown::tests::{App, app, frame},
};

const DOC: &str = "Read [the docs](https://a.example/x) now.\n\nMore text below.\n";

/// The viewport point over the link's text.
fn over_link(app: &mut App) -> (f32, f32) {
	let (md, ui, _) = app.parts();
	let r = md.editor.coords_at_pos(ui, 9, 1).expect("laid out");
	(r.x + 1.0, r.y + r.h / 2.0)
}

/// Moves the pointer to (`x`, `y`).
fn move_to(app: &mut App, x: f32, y: f32) {
	app.send(InputEvent::PointerMove { x, y, pointer: Pointer::MOUSE, mods: Modifiers::default() });
}

/// Whether the card shows.
fn card_open(app: &mut App) -> bool {
	app.md().chrome.card.is_open()
}

/// Rests on the link until its card shows.
fn show_card(app: &mut App) {
	frame(app, 100.0);
	let (x, y) = over_link(app);
	move_to(app, x, y);
	frame(app, 100.0 + HOVER_MS + 1.0);
	assert!(card_open(app));
}

#[test]
fn hover_shows_the_card_after_the_delay_and_leaving_hides_it() {
	let mut app = app(DOC);
	frame(&mut app, 100.0);
	let (x, y) = over_link(&mut app);
	move_to(&mut app, x, y);
	frame(&mut app, 100.0 + HOVER_MS - 50.0);
	assert!(!card_open(&mut app), "not before the delay");
	frame(&mut app, 100.0 + HOVER_MS + 1.0);
	assert!(card_open(&mut app), "after the delay");
	// The card sits under the link, inside the pane.
	let (md, ui, _) = app.parts();
	let pop = md.chrome.card.pop().expect("open");
	let r = paint::client_rect(ui, pop);
	let pane = crate::markdown::chrome::place::pane(ui, md.root);
	assert!(
		r.y >= y && r.bottom() <= pane.bottom() && r.right() <= pane.right(),
		"{r:?} in {pane:?}"
	);
	// Off the link (onto plain text): it hides once the grace has passed.
	let (md, ui, _) = app.parts();
	let below = md.editor.coords_at_pos(ui, 25, 1).expect("laid out");
	move_to(&mut app, below.x + 2.0, below.y + below.h / 2.0);
	let t = app.ui.now;
	frame(&mut app, t + AWAY_MS / 2.0);
	assert!(card_open(&mut app), "the grace to reach the card");
	frame(&mut app, t + AWAY_MS + 1.0);
	assert!(!card_open(&mut app), "hidden after leaving");
}

#[test]
fn in_a_narrow_scrolling_pane_the_card_keeps_off_the_scrollbar() {
	let mut text = String::from(
		"See [a long link](https://stencil.so/docs/editor/markdown/popovers/placement) here.\n",
	);
	for k in 0..60 {
		let _ = write!(text, "\nFiller paragraph {k}.\n");
	}
	let mut app = app(&text);
	{
		let (md, ui, _) = app.parts();
		ui.set_style(md.root, "flex:none;width:380px");
	}
	show_card(&mut app);
	let (md, ui, _) = app.parts();
	let pane = crate::markdown::chrome::place::pane(ui, md.root);
	let whole = paint::client_rect(ui, md.root);
	assert!(pane.w < whole.w, "the scrollbar's strip is left out: {pane:?} of {whole:?}");
	let r = paint::client_rect(ui, md.chrome.card.pop().expect("open"));
	assert!(r.x >= pane.x && r.right() <= pane.right() + 0.5, "{r:?} in {pane:?}");
}

#[test]
fn editing_the_link_rewrites_only_its_href() {
	let mut app = app(DOC);
	show_card(&mut app);
	button(&mut app, 1, Act::Edit);
	let input = {
		let md = app.md();
		assert!(md.chrome.card.is_editing());
		md.chrome
			.card
			.card
			.as_ref()
			.and_then(|c| c.input)
			.expect("field")
	};
	assert_eq!(app.ui.input_value(input), "https://a.example/x");
	app.ui.set_input_value(input, "https://b.example/y");
	app.key(Key::Enter);
	assert_eq!(app.text(), DOC.replace("https://a.example/x", "https://b.example/y"));
	assert!(!card_open(&mut app));
	// An empty field unlinks.
	show_card(&mut app);
	button(&mut app, 1, Act::Edit);
	let input = app
		.md()
		.chrome
		.card
		.card
		.as_ref()
		.and_then(|c| c.input)
		.expect("field");
	app.ui.set_input_value(input, "");
	app.key(Key::Enter);
	assert_eq!(app.text(), "Read the docs now.\n\nMore text below.\n");
}

#[test]
fn open_asks_the_host_and_copy_copies() {
	let mut app = app(DOC);
	show_card(&mut app);
	button(&mut app, 1, Act::Open);
	assert_eq!(app.opened, vec![OpenTarget::Url("https://a.example/x".to_owned())]);
	assert!(!card_open(&mut app));
	show_card(&mut app);
	button(&mut app, 1, Act::Copy);
	assert_eq!(app.ui.input.copied.as_deref(), Some("https://a.example/x"));
}

#[test]
fn the_link_chord_opens_the_field_for_the_selection() {
	let mut app = app(DOC);
	{
		let (md, ui, doc) = app.parts();
		md.select(ui, 0, 4);
		md.show(ui, doc);
	}
	let ran = crate::markdown::input::run_chord(&mut app, 1, crate::markdown::keys::Chord::Link);
	assert!(ran);
	assert!(app.md().chrome.card.is_editing());
	let input = app
		.md()
		.chrome
		.card
		.card
		.as_ref()
		.and_then(|c| c.input)
		.expect("field");
	app.ui.set_input_value(input, "https://c.example");
	app.key(Key::Enter);
	assert_eq!(app.text(), DOC.replacen("Read", "[Read](https://c.example)", 1));
}
