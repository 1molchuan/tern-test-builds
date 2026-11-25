//! omp's tray (`omp.tray`, host feature `tray`): what the user's moves send
//! the program (`tray.peek`, `tray.open`, `agents.open` on the tray node),
//! which card is selected when, and when the cards show.

use serde_json::{Value, json};
use stencil_math::Vec2;
use stencil_surface::{Output, tray};
use stencil_ui::{InputEvent, Key, Modifiers, NodeId, Ui};

use crate::support::Pane;

/// A card `id` (ref `id` too) in `status`.
fn card(id: &str, status: &str) -> Value {
	json!({"id": id, "k": "col", "p": {"role": "omp.tray.card", "item": "agent", "ref": id,
		"status": status, "aria": format!("{id}, {status}")}, "c": [
		{"id": format!("{id}.head"), "k": "row", "p": {"role": "omp.tray.head"}, "c": [
			{"id": format!("{id}.name"), "k": "text", "p": {"role": "omp.tray.name", "text": id}},
		]},
	]})
}

/// A pane whose dock shows the status row, a tray of `cards` without a
/// `focus` yet, as omp first sends it, and the composer.
fn pane(cards: &[(&str, &str)]) -> Pane {
	pane_with(json!({"role": "omp.tray"}), cards)
}

/// [`pane`] with the tray's props `props`.
fn pane_with(props: Value, cards: &[(&str, &str)]) -> Pane {
	mount(Pane::new(), props, cards)
}

/// Draws [`pane_with`]'s document in `p`, a host set up before its first sync.
fn mount(p: Pane, props: Value, cards: &[(&str, &str)]) -> Pane {
	let cards: Vec<Value> = cards.iter().map(|(id, status)| card(id, status)).collect();
	dock(p, Some(json!({"id": "tray", "k": "col", "p": props, "c": cards})))
}

/// A pane whose dock is [`pane`]'s without a tray.
fn bare() -> Pane {
	dock(Pane::new(), None)
}

/// Draws a dock of the status row, `tray` and the composer in `p`.
fn dock(mut p: Pane, tray: Option<Value>) -> Pane {
	let mut kids = vec![json!({"id": "act", "k": "row", "p": {"role": "omp.hud.activity"}, "c": [
		{"id": "act.status", "k": "text", "p": {"text": "Waiting on 4 agents"}},
	]})];
	kids.extend(tray);
	kids.push(json!({"id": "g", "k": "col", "c": [
		{"id": "n", "k": "col", "p": {"role": "omp.editor"}, "c": [
			{"id": "n.input", "k": "editor", "p": {"text": ""}},
		]},
	]}));
	p.frame(json!([
		["add", "main", "s1", null, {"id": "main", "k": "col"}],
		["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": kids}],
		["focus", "n.input"],
	]));
	p.sync();
	p
}

/// Four cards, the second and the fourth failed.
const FOUR: [(&str, &str); 4] =
	[("a", "running"), ("b", "failed"), ("c", "running"), ("d", "failed")];

/// A pane of the [`FOUR`] cards.
fn four() -> Pane {
	pane(&FOUR)
}

/// The selected card's id.
fn selected(p: &Pane) -> Option<String> {
	p.tray_selected()
}

/// The events sent since the last call.
fn events(p: &mut Pane) -> Vec<Value> {
	p.view
		.take()
		.into_iter()
		.filter_map(|o| match o {
			Output::Event(ev) => Some(ev),
			_ => None,
		})
		.collect()
}

/// `act` with `value` on the tray node, as sent.
fn act(act: &str, value: &str) -> Value {
	json!({"ev": "action", "id": "tray", "act": act, "value": value, "sf": "s1"})
}

/// Clicks card `id` and syncs; returns what it sent.
fn click(p: &mut Pane, id: &str) -> Vec<Value> {
	let el = p.el(id).expect("card drawn");
	p.click(el);
	p.sync();
	events(p)
}

/// Presses `key` (no modifiers) at the focused element and syncs; returns
/// what it sent.
fn key(p: &mut Pane, key: Key) -> Vec<Value> {
	p.key(key);
	p.sync();
	events(p)
}

/// The tray's cards row (the listbox).
fn strip(p: &Pane) -> NodeId {
	p.app.ui.query_all(".sf-tray-strip").expect("selector")[0]
}

/// Bumps the tray's `focus` prop.
fn bump(p: &mut Pane, focus: u32) {
	p.frame(json!([["set", "tray", {"focus": focus}]]));
	p.sync();
}

/// Adds the closer look at card `r`.
fn peek(p: &mut Pane, r: &str) {
	p.frame(json!([
		["set", "tray", {"peek": r}],
		["add", "tray.peek", "tray", null, {"id": "tray.peek", "k": "col", "p": {"role": "omp.tray.peek", "ref": r}, "c": [
			{"id": "tray.peek.task", "k": "text", "p": {"role": "omp.tray.peek.task", "text": "Review the diff"}},
		]}],
	]));
	p.sync();
}

/// Whether the closer look's panel shows.
fn panel_open(p: &Pane) -> bool {
	let ui = &p.app.ui;
	let tray = p.el("tray").expect("tray drawn");
	ui.has_class(tray, "peek")
}

#[test]
fn at_rest_the_first_card_is_selected_and_the_row_is_a_named_listbox() {
	let p = four();
	assert_eq!(selected(&p).as_deref(), Some("a"));
	let ui = &p.app.ui;
	let s = strip(&p);
	assert_eq!(ui.attr(s, "role").and_then(|v| v.text()).as_deref(), Some("listbox"));
	assert_eq!(ui.attr(s, "aria-label").and_then(|v| v.text()).as_deref(), Some("Agents and jobs"));
	let a = p.el("a").expect("card a");
	let active = ui
		.attr(s, "aria-activedescendant")
		.and_then(|v| v.text())
		.map(|v| v.into_owned());
	assert_eq!(
		active,
		ui.attr(a, "id")
			.and_then(|v| v.text())
			.map(|v| v.into_owned())
	);
	assert_eq!(ui.attr(a, "role").and_then(|v| v.text()).as_deref(), Some("option"));
	assert_eq!(ui.attr(a, "aria-label").and_then(|v| v.text()).as_deref(), Some("a, running"));
}

#[test]
fn a_click_selects_the_card_and_asks_to_look_closer_and_again_on_its_open_look_closes_it() {
	let mut p = four();
	assert_eq!(click(&mut p, "c"), [act("tray.peek", "c")]);
	assert_eq!(selected(&p).as_deref(), Some("c"));
	assert!(!panel_open(&p), "the panel waits for the program's look");
	peek(&mut p, "c");
	assert!(panel_open(&p));
	assert_eq!(click(&mut p, "c"), [act("tray.peek", "")], "a click on the open card closes it");
	assert_eq!(click(&mut p, "b"), [act("tray.peek", "b")], "another card asks for its own look");
	assert_eq!(selected(&p).as_deref(), Some("b"));
}

#[test]
fn a_look_the_program_sends_selects_its_card() {
	let mut p = four();
	peek(&mut p, "d");
	assert!(panel_open(&p));
	assert_eq!(selected(&p).as_deref(), Some("d"));
	p.frame(json!([["del", "tray.peek"], ["set", "tray", {"peek": null}]]));
	p.sync();
	assert!(!panel_open(&p));
}

#[test]
fn without_room_for_the_panel_a_click_opens_the_card() {
	let mut p = four();
	let layer = p.app.ui.query_all(".sf-layer").expect("selector")[0];
	let dock = p
		.app
		.ui
		.box_size(p.app.ui.query_all(".sf-dock").expect("selector")[0])
		.h;
	// The transcript keeps 100px: under the panel's 152 and the 150 it leaves.
	p.app
		.ui
		.set_style(layer, format!("height:{}px", dock + 100.0));
	p.sync();
	assert_eq!(click(&mut p, "b"), [act("tray.open", "b")]);
	p.app
		.ui
		.set_style(layer, format!("height:{}px", dock + 400.0));
	p.sync();
	assert_eq!(click(&mut p, "c"), [act("tray.peek", "c")]);
}

#[test]
fn a_double_click_opens_the_card() {
	let mut p = four();
	let el = p.el("b").expect("card b");
	let r = p.app.ui.rect(el);
	let at = (r.x + 8.0, r.center().y);
	p.press(Vec2::from(at), 1);
	p.release(Vec2::from(at));
	p.press(Vec2::from(at), 2);
	p.release(Vec2::from(at));
	p.sync();
	let sent = events(&mut p);
	assert_eq!(sent.last(), Some(&act("tray.open", "b")), "{sent:?}");
}

#[test]
fn focus_moves_into_the_row_on_a_new_focus_never_on_the_first() {
	let mut p =
		pane_with(json!({"role": "omp.tray", "focus": 3}), &[("a", "running"), ("b", "running")]);
	let s = strip(&p);
	assert_ne!(p.app.ui.focused(), Some(s), "a focus there on first sight is no request");
	p.frame(json!([["set", "tray", {"aria": "Agents and jobs"}]]));
	p.sync();
	assert_ne!(p.app.ui.focused(), Some(s), "nor a change of other props");
	bump(&mut p, 4);
	assert_eq!(p.app.ui.focused(), Some(s));
	assert!(p.view.tray_focused(&p.app.ui));
}

#[test]
fn keys_in_the_row_select_look_closer_open_and_step_back() {
	let mut p = four();
	let editor = p.app.ui.focused();
	bump(&mut p, 1);
	assert_eq!(key(&mut p, Key::Right), [] as [Value; 0]);
	assert_eq!(selected(&p).as_deref(), Some("b"));
	key(&mut p, Key::End);
	assert_eq!(selected(&p).as_deref(), Some("d"));
	key(&mut p, Key::Right);
	assert_eq!(selected(&p).as_deref(), Some("d"), "the last card stops");
	key(&mut p, Key::Home);
	assert_eq!(selected(&p).as_deref(), Some("a"));
	assert_eq!(key(&mut p, Key::Space), [act("tray.peek", "a")]);
	peek(&mut p, "a");
	assert_eq!(
		key(&mut p, Key::Right),
		[act("tray.peek", "b")],
		"the open look follows the selection"
	);
	assert_eq!(key(&mut p, Key::Escape), [act("tray.peek", "")], "Esc closes the look first");
	p.frame(json!([["del", "tray.peek"], ["set", "tray", {"peek": null}]]));
	p.sync();
	assert_eq!(key(&mut p, Key::Escape), [] as [Value; 0]);
	assert_eq!(p.app.ui.focused(), editor, "then the keyboard goes back to the composer");
	bump(&mut p, 2);
	key(&mut p, Key::Right);
	assert_eq!(key(&mut p, Key::Enter), [act("tray.open", "b")]);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)), "opening an agent keeps the keyboard");
}

#[test]
fn left_on_the_first_card_stays_and_omps_next_bump_keeps_the_selection() {
	let mut p = four();
	bump(&mut p, 1);
	key(&mut p, Key::Right);
	assert_eq!(key(&mut p, Key::Left), [] as [Value; 0], "a move to the first card is a move");
	p.now += 100.0;
	assert_eq!(key(&mut p, Key::Left), [] as [Value; 0], "←← sends nothing: no hub from here");
	assert_eq!(selected(&p).as_deref(), Some("a"));
	key(&mut p, Key::Right);
	bump(&mut p, 2);
	let s = strip(&p);
	assert_eq!(p.app.ui.focused(), Some(s), "the keyboard stays");
	assert_eq!(selected(&p).as_deref(), Some("b"), "and so does the selection");
}

#[test]
fn the_row_keeps_up_with_arrows_pressed_in_a_row() {
	let ids: Vec<String> = (0..12).map(|i| format!("x{i}")).collect();
	let cards: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), "running")).collect();
	let mut p = pane(&cards);
	room(&mut p, 400.0);
	bump(&mut p, 1);
	// No time passes between the presses: a glide would not have moved yet.
	for _ in 0..6 {
		p.key(Key::Right);
	}
	p.sync();
	assert_eq!(selected(&p).as_deref(), Some("x6"));
	let card = p.el("x6").expect("card drawn");
	let row = strip(&p);
	let (row, card) = (p.app.ui.rect(row), p.app.ui.rect(card));
	assert!(row.w < 12.0 * card.w, "the cards overflow the row: {row:?} {card:?}");
	assert!(
		card.x >= row.x - 0.5 && card.x + card.w <= row.x + row.w + 0.5,
		"the selected card is in the row at once: {card:?} in {row:?}"
	);
}

#[test]
fn the_selection_goes_back_to_the_first_card_once_the_keyboard_and_pointer_have_left() {
	let mut p = four();
	click(&mut p, "c");
	assert_eq!(selected(&p).as_deref(), Some("c"));
	key(&mut p, Key::Escape);
	p.move_to(Vec2::new(790.0, 590.0));
	p.now += tray::REST_MS / 2.0;
	p.sync();
	p.view.tick(&mut p.app.ui, p.now);
	assert_eq!(selected(&p).as_deref(), Some("c"), "it stays the user's for a while");
	p.now += tray::REST_MS;
	p.sync();
	p.view.tick(&mut p.app.ui, p.now);
	assert_eq!(selected(&p).as_deref(), Some("a"));
}

/// Gives the pane `room` CSS px over what the dock holds from the tray down
/// and the 200 the transcript keeps, and syncs.
fn room(p: &mut Pane, room: f32) {
	let composer = p.el("g").expect("composer drawn");
	let ui = &mut p.app.ui;
	let layer = ui.query_all(".sf-layer").expect("selector")[0];
	let dock = ui.query_all(".sf-dock").expect("selector")[0];
	let d = ui.rect(dock);
	let rest = d.y + d.h - ui.rect(composer).y;
	ui.set_style(layer, format!("height:{}px", rest + tray::TRANSCRIPT + room));
	p.sync();
	p.sync();
}

/// The tray's tier class.
fn tier(p: &Pane) -> &'static str {
	let el = p.el("tray").expect("tray drawn");
	["tier-full", "tier-row", "tier-dots"]
		.into_iter()
		.find(|c| p.app.ui.has_class(el, c))
		.expect("a tier")
}

#[test]
fn the_tier_follows_the_room_the_pane_has_over_the_transcripts_200px() {
	let mut p = four();
	room(&mut p, tray::FULL_H);
	assert_eq!(tier(&p), "tier-full");
	room(&mut p, tray::FULL_H - 1.0);
	assert_eq!(tier(&p), "tier-row");
	room(&mut p, tray::ROW_H);
	assert_eq!(tier(&p), "tier-row");
	room(&mut p, tray::ROW_H - 1.0);
	assert_eq!(tier(&p), "tier-dots");
	room(&mut p, 400.0);
	assert_eq!(tier(&p), "tier-full", "it grows back");
}

/// A queued message (anything omp docks between the tray and the composer)
/// shows above the tray, under the status row: the tray still joins the
/// composer.
#[test]
fn a_queue_shows_between_the_status_row_and_the_tray_which_joins_the_composer() {
	let mut p = four();
	p.frame(json!([
		["add", "q", "dock", "g", {"id": "q", "k": "col", "p": {"role": "omp.queue"}, "c": [
			{"id": "q.0", "k": "text", "p": {"text": "queued"}},
		]}],
	]));
	p.sync();
	p.sync();
	let [q, head, tray, composer] = ["q", "act", "tray", "n"].map(|id| p.el(id).expect("drawn"));
	let [q, head, tray_r, composer] = [q, head, tray, composer].map(|el| p.app.ui.rect(el));
	assert!(head.y + head.h <= q.y + 0.5, "the status row over the queue: {head:?} {q:?}");
	assert!(q.y + q.h <= tray_r.y + 0.5, "the queue over the tray: {q:?} {tray_r:?}");
	assert!(
		tray_r.y + tray_r.h >= composer.y - 0.5,
		"the tray meets the composer: {tray_r:?} {composer:?}"
	);
	assert!(!p.app.ui.has_class(tray, "closed"));
}

/// The queue above the tray takes its room from the transcript too.
#[test]
fn the_tier_counts_a_queue_above_the_tray() {
	let mut p = four();
	p.frame(json!([
		["add", "q", "dock", "g", {"id": "q", "k": "col", "p": {"role": "omp.queue"}, "c": [
			{"id": "q.0", "k": "text", "p": {"text": "queued"}},
		]}],
	]));
	p.sync();
	p.sync();
	let queue = p.el("q").expect("queue drawn");
	let queued = p.app.ui.rect(queue).h + 4.0;
	room(&mut p, tray::FULL_H + queued);
	assert_eq!(tier(&p), "tier-full");
	room(&mut p, tray::FULL_H + queued - 1.0);
	assert_eq!(tier(&p), "tier-row");
}

/// omp keeps empty containers in the dock (its queue while nothing waits):
/// one between the tray and the composer has no box and takes no room.
#[test]
fn an_empty_container_after_the_tray_does_not_take_its_room() {
	let mut p = four();
	p.frame(json!([["add", "q", "dock", "g", {"id": "q", "k": "col"}]]));
	p.sync();
	room(&mut p, tray::FULL_H);
	assert_eq!(tier(&p), "tier-full");
	room(&mut p, tray::FULL_H - 1.0);
	assert_eq!(tier(&p), "tier-row");
}

/// The dots a short pane shows: `(status, aria)` of each, in order.
fn dots(p: &Pane) -> Vec<String> {
	let ui = &p.app.ui;
	ui.query_all(".sf-tray-dots > .sf-tray-pip")
		.expect("selector")
		.into_iter()
		.filter_map(|el| {
			ui.attr(el, "data-status")
				.and_then(|v| v.text())
				.map(|s| s.into_owned())
		})
		.collect()
}

#[test]
fn a_short_pane_shows_a_dot_per_card_in_card_order() {
	let mut p = pane(&[
		("a", "running"),
		("b", "done"),
		("q", "queued"),
		("c", "queued"),
		("d", "failed"),
		("e", "stopped"),
		("r", "running"),
	]);
	room(&mut p, tray::ROW_H - 1.0);
	assert_eq!(tier(&p), "tier-dots");
	assert_eq!(
		dots(&p),
		["running", "done", "queued", "queued", "failed", "stopped", "running"],
		"as the cards and their scrubber segments, never by state"
	);
	p.frame(json!([["set", "a", {"status": "done"}], ["set", "q", {"status": "done"}],
		["set", "c", {"status": "done"}], ["set", "d", {"status": "stopped"}],
		["set", "r", {"status": "done"}]]));
	p.sync();
	assert_eq!(
		dots(&p),
		["done", "done", "done", "done", "stopped", "stopped", "done"],
		"with nothing to watch, still a dot per card, in card order"
	);
}

#[test]
fn past_eight_dots_a_count_names_the_rest_and_brings_the_cards_in() {
	let ids: Vec<String> = (0..12).map(|i| format!("x{i}")).collect();
	let cards: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), "running")).collect();
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &cards);
	room(&mut p, 400.0);
	assert_eq!(dots(&p).len(), tray::MAX_DOTS);
	let more = p.app.ui.query_all(".sf-tray-more").expect("selector")[0];
	assert_eq!(p.app.ui.text_content(more), "+4");
	assert_eq!(
		p.app
			.ui
			.attr(more, "title")
			.and_then(|v| v.text())
			.as_deref(),
		Some("4 more")
	);
	p.click(more);
	p.sync();
	assert!(events(&mut p).is_empty(), "no hub: the cards come in");
	assert_eq!(tier(&p), "tier-full");
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
}

#[test]
fn a_dot_brings_the_cards_in_on_its_item_or_without_room_opens_it() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &FOUR);
	room(&mut p, 400.0);
	let dot = p.app.ui.query_all(".sf-tray-pip").expect("selector")[2];
	p.click(dot);
	p.sync();
	assert!(events(&mut p).is_empty());
	assert_eq!(tier(&p), "tier-full");
	assert_eq!(selected(&p).as_deref(), Some("c"), "the third dot is the third card");
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &FOUR);
	room(&mut p, tray::ROW_H - 1.0);
	let dot = p.app.ui.query_all(".sf-tray-pip").expect("selector")[2];
	p.click(dot);
	p.sync();
	assert_eq!(events(&mut p), [act("tray.open", "c")]);
}

/// Lets `ms` of the document clock pass, ticking the tray.
fn later(p: &mut Pane, ms: f64) {
	p.now += ms;
	p.sync();
	p.view.tick(&mut p.app.ui, p.now);
	p.sync();
}

/// Sets the tray's `main` prop.
fn main_is(p: &mut Pane, main: &str) {
	p.frame(json!([["set", "tray", {"main": main}]]));
	p.sync();
}

#[test]
fn cards_show_while_the_main_agent_waits_or_yielded_and_dots_while_it_works() {
	for (main, want) in [("working", "tier-dots"), ("waiting", "tier-full"), ("idle", "tier-full")] {
		let mut p = pane_with(json!({"role": "omp.tray", "main": main}), &FOUR);
		room(&mut p, 400.0);
		assert_eq!(tier(&p), want, "{main}");
		room(&mut p, tray::ROW_H);
		let short = if main == "working" {
			"tier-dots"
		} else {
			"tier-row"
		};
		assert_eq!(tier(&p), short, "{main}: the room still caps it");
	}
	let mut p = four();
	room(&mut p, 400.0);
	assert_eq!(tier(&p), "tier-full", "an omp without `main` reads as idle");
}

#[test]
fn the_cards_wait_for_the_main_agent_to_settle() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &FOUR);
	room(&mut p, 400.0);
	main_is(&mut p, "waiting");
	later(&mut p, tray::CARDS_IN_MS - 1.0);
	assert_eq!(tier(&p), "tier-dots");
	later(&mut p, 1.0);
	assert_eq!(tier(&p), "tier-full");
	main_is(&mut p, "working");
	later(&mut p, tray::CARDS_OUT_MS - 1.0);
	assert_eq!(tier(&p), "tier-full");
	later(&mut p, 1.0);
	assert_eq!(tier(&p), "tier-dots");
}

#[test]
fn a_short_spell_of_work_never_folds_the_cards() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "waiting"}), &FOUR);
	room(&mut p, 400.0);
	main_is(&mut p, "working");
	later(&mut p, tray::CARDS_OUT_MS - 100.0);
	main_is(&mut p, "waiting");
	later(&mut p, 200.0);
	later(&mut p, tray::CARDS_OUT_MS);
	assert_eq!(tier(&p), "tier-full");
}

#[test]
fn left_left_brings_the_cards_in_at_once_and_esc_folds_them() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &FOUR);
	room(&mut p, 400.0);
	bump(&mut p, 1);
	assert_eq!(tier(&p), "tier-full");
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
	later(&mut p, tray::HOLD_MS * 2.0);
	assert_eq!(tier(&p), "tier-full", "they stay while the keyboard is in them");
	key(&mut p, Key::Escape);
	assert_eq!(tier(&p), "tier-dots");
}

#[test]
fn the_cards_fold_once_the_pointer_has_left_them() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "waiting"}), &FOUR);
	room(&mut p, 400.0);
	let tray_el = p.el("tray").expect("tray drawn");
	let r = p.app.ui.rect(tray_el);
	p.move_to(r.center());
	main_is(&mut p, "working");
	later(&mut p, tray::CARDS_OUT_MS);
	later(&mut p, tray::HOLD_MS * 2.0);
	assert_eq!(tier(&p), "tier-full", "never under the pointer");
	p.move_to(Vec2::new(r.center().x, 2.0));
	later(&mut p, tray::HOLD_MS - 1.0);
	assert_eq!(tier(&p), "tier-full");
	later(&mut p, 1.0);
	assert_eq!(tier(&p), "tier-dots");
}

#[test]
fn a_row_of_the_done_cards_closer_look_opens_its_agent() {
	let mut p = pane(&[("a", "running"), ("done", "done")]);
	p.frame(json!([
		["set", "tray", {"peek": "done"}],
		["add", "tray.peek", "tray", null, {"id": "tray.peek", "k": "col", "p": {"role": "omp.tray.peek", "ref": "done"}, "c": [
			{"id": "list", "k": "col", "p": {"role": "omp.tray.done"}, "c": [
				{"id": "r1", "k": "row", "p": {"role": "omp.tray.done.item", "ref": "x1", "actions": {"click": "tray.open=x1"}}, "c": [
					{"id": "r1.name", "k": "text", "p": {"role": "omp.tray.name", "text": "x1"}},
				]},
				{"id": "r2", "k": "row", "p": {"role": "omp.tray.done.item", "ref": "x2", "actions": {"click": "tray.open=x2"}}, "c": [
					{"id": "r2.name", "k": "text", "p": {"role": "omp.tray.name", "text": "x2"}},
				]},
			]},
		]}],
	]));
	p.sync();
	// The panel lies over the cards until it has opened.
	later(&mut p, 400.0);
	let row = p.el("r1").expect("row drawn");
	p.click(row);
	p.sync();
	assert_eq!(events(&mut p), [
		json!({"ev": "action", "id": "r1", "act": "tray.open", "value": "x1", "sf": "s1"})
	]);
	bump(&mut p, 1);
	key(&mut p, Key::Down);
	key(&mut p, Key::Down);
	assert_eq!(key(&mut p, Key::Enter), [act("tray.open", "x2")]);
}

#[test]
fn on_one_line_a_click_and_the_arrows_open_and_roll_through_the_cards() {
	let mut p = four();
	room(&mut p, 80.0);
	assert_eq!(click(&mut p, "a"), [act("tray.open", "a")], "a click opens, no closer look");
	bump(&mut p, 1);
	key(&mut p, Key::Right);
	assert_eq!(selected(&p).as_deref(), Some("b"), "the same keys as at full height");
	assert_eq!(key(&mut p, Key::Space), [] as [Value; 0], "Space opens nothing");
	assert_eq!(key(&mut p, Key::Enter), [act("tray.open", "b")]);
}

#[test]
fn on_the_phone_the_tray_is_the_agents_chip_that_opens_the_hub() {
	// A phone is one from its first sync.
	let mut phone = Pane::new();
	phone.phone = true;
	let mut p = mount(phone, json!({"role": "omp.tray"}), &FOUR);
	let chip = p.app.ui.query_all(".sf-tray-chip").expect("selector")[0];
	assert_eq!(p.app.ui.text_content(chip), "2 running ›", "the running agents");
	p.click(chip);
	p.sync();
	assert_eq!(events(&mut p), [
		json!({"ev": "action", "id": "tray", "act": "agents.open", "sf": "s1"})
	]);
	p.frame(json!([["set", "a", {"status": "done"}], ["set", "c", {"status": "done"}]]));
	p.sync();
	assert_eq!(p.app.ui.text_content(chip), "Agents ›", "only finished ones");
}

#[test]
fn the_context_line_tops_the_tray_while_it_shows_and_is_back_on_the_composer_after() {
	let mut p = four();
	p.frame(json!([["add", "n.context", "n", "n.input", {"id": "n.context", "k": "meter", "p": {
		"role": "omp.composer.context", "value": 0.61, "style": "bar", "label": "61%", "total": "1M"}}]]));
	p.sync();
	p.sync();
	let line = |p: &mut Pane| {
		let track = p
			.app
			.ui
			.query_all("[data-role='omp.composer.context'] .sf-mt-track")
			.expect("selector")[0];
		p.app.ui.rect(track).y
	};
	let tray = p.el("tray").expect("tray drawn");
	let composer = p.el("n").expect("composer drawn");
	let (top, line_top) = (p.app.ui.rect(tray).y, line(&mut p));
	assert!((line_top - top).abs() <= 1.0, "on the tray's top edge: {line_top} vs {top}");
	room(&mut p, 80.0);
	assert_eq!(tier(&p), "tier-row");
	let (top, line_top) = (p.app.ui.rect(tray).y, line(&mut p));
	assert!((line_top - top).abs() <= 1.0, "and the one line's: {line_top} vs {top}");
	room(&mut p, tray::ROW_H - 1.0);
	assert_eq!(tier(&p), "tier-dots");
	// The line keeps to the cards' top while they fold.
	later(&mut p, 400.0);
	let (edge, line_top) = (p.app.ui.rect(composer).y, line(&mut p));
	assert!((line_top - edge).abs() <= 1.0, "dots: on the composer's edge: {line_top} vs {edge}");
	room(&mut p, 400.0);
	p.frame(json!([["set", "tray", {"hidden": true}]]));
	p.sync();
	p.sync();
	let (edge, line_top) = (p.app.ui.rect(composer).y, line(&mut p));
	assert!((line_top - edge).abs() <= 1.0, "back on the composer's edge: {line_top} vs {edge}");
}

/// A phone pane whose dock holds `hud` (omp's pill, or nothing) and the
/// tray of `cards` (or none).
fn phone(hud: Option<Value>, cards: Option<&[(&str, &str)]>) -> Pane {
	let mut p = Pane::new();
	p.phone = true;
	let mut dock = Vec::new();
	dock.extend(hud);
	if let Some(cards) = cards {
		let cards: Vec<Value> = cards.iter().map(|(id, status)| card(id, status)).collect();
		dock.push(json!({"id": "tray", "k": "col", "p": {"role": "omp.tray"}, "c": cards}));
	}
	dock.push(json!({"id": "g", "k": "col", "c": [
		{"id": "n", "k": "col", "p": {"role": "omp.editor"}, "c": [
			{"id": "n.input", "k": "editor", "p": {"text": ""}},
		]},
	]}));
	p.frame(json!([
		["add", "main", "s1", null, {"id": "main", "k": "col"}],
		["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": dock}],
		["focus", "n.input"],
	]));
	p.sync();
	p.sync();
	p
}

/// Holds (a secondary press on) `el` and returns the menu it opened: the
/// node it is for and its rows' actions.
fn hold(p: &mut Pane, el: NodeId) -> Option<(String, Vec<String>)> {
	let r = p.app.ui.rect(el);
	Ui::handle_input(&mut p.app, InputEvent::PointerDown {
		x:       r.center().x,
		y:       r.center().y,
		button:  stencil_ui::PointerButton::Secondary,
		clicks:  1,
		pointer: stencil_ui::Pointer::default(),
		mods:    Modifiers::default(),
	});
	p.sync();
	p.view.take().into_iter().find_map(|o| match o {
		Output::Menu { node, items, .. } => Some((node, items.into_iter().map(|i| i.act).collect())),
		_ => None,
	})
}

#[test]
fn on_the_phone_holding_the_trays_chip_lists_its_agents_and_the_hub() {
	let mut p = phone(None, Some(&FOUR));
	let chip = p.app.ui.query_all(".sf-tray-chip").expect("selector")[0];
	let (node, acts) = hold(&mut p, chip).expect("a menu");
	assert_eq!(node, "tray", "the hub is the tray's");
	for agent in ["a", "b", "c", "d"] {
		assert!(acts.contains(&format!("agent:open:{agent}")), "{agent} to jump to: {acts:?}");
	}
	assert!(acts.contains(&String::from("agents.open")));
}

#[test]
fn on_the_phone_omps_pill_still_makes_the_chip() {
	let pill = json!({"id": "hud", "k": "row", "p": {"role": "omp.hud"}, "c": [
		{"id": "hud.pill", "k": "row", "p": {"role": "omp.hud.pill"}, "c": [
			{"id": "seg", "k": "row", "p": {"role": "omp.hud.seg", "actions": {"click": "agents.open"}}, "c": [
				{"id": "seg.icon", "k": "icon", "p": {"name": "users"}},
				{"id": "seg.count", "k": "text", "p": {"text": "2"}},
			]},
		]},
	]});
	let mut p = phone(Some(pill), None);
	let seg = p.el("seg").expect("segment drawn");
	assert!(p.app.ui.has_class(seg, "ag-chip") && p.app.ui.has_class(seg, "ag-live"));
	let (node, acts) = hold(&mut p, seg).expect("a menu");
	assert_eq!(node, "seg");
	assert!(acts.contains(&String::from("agents.open")));
	p.click(seg);
	p.sync();
	assert_eq!(events(&mut p), [
		json!({"ev": "action", "id": "seg", "act": "agents.open", "sf": "s1"})
	]);
}

/// Shows omp's viewing header in the composer for `agent`, the levels
/// `crumbs` between it and the main session.
fn view(p: &mut Pane, agent: &str, crumbs: &[&str]) {
	let mut kids = vec![
		json!({"id": "n.focus.icon", "k": "icon", "p": {"name": "eye"}}),
		json!({"id": "n.focus.label", "k": "text", "p": {"text": "Viewing"}}),
	];
	for c in crumbs {
		kids.push(json!({"id": format!("n.focus.crumb:{c}"), "k": "text", "p": {
			"role": "omp.composer.crumb", "text": c, "actions": {"click": format!("focus:{c}")}}}));
	}
	kids.push(
		json!({"id": "n.focus.agent", "k": "text", "p": {"role": "omp.composer.agent", "text": agent}}),
	);
	kids.push(json!({"id": "n.focus.exit", "k": "row", "p": {"role": "omp.composer.exit",
		"actions": {"click": "focus:Main"}}, "c": [
		{"id": "n.focus.exit.label", "k": "text", "p": {"text": "main"}},
	]}));
	p.frame(json!([["add", "n.focus", "n", "n.input", {"id": "n.focus", "k": "row",
		"p": {"role": "omp.composer.focus"}, "c": kids}]]));
	p.sync();
	p.sync();
}

/// Takes omp's viewing header away: back on the main session.
fn unview(p: &mut Pane) {
	p.frame(json!([["del", "n.focus"]]));
	p.sync();
	p.sync();
}

/// The card marked as the one the user views.
fn viewed(p: &Pane) -> Option<String> {
	let ui = &p.app.ui;
	let on: Vec<String> = ui
		.query_all(".sf-tray-card.viewed")
		.expect("selector")
		.into_iter()
		.filter_map(|el| {
			ui.attr(el, "data-id")
				.and_then(|v| v.text())
				.map(|s| s.into_owned())
		})
		.collect();
	assert!(on.len() <= 1, "one card viewed at most: {on:?}");
	on.into_iter().next()
}

/// Whether the composer's viewing header shows (it has a box).
fn header_shows(p: &mut Pane) -> bool {
	let header = p.el("n.focus").expect("header drawn");
	p.app.ui.rect(header).h > 0.0
}

#[test]
fn the_viewed_agents_card_is_marked_and_stands_in_for_the_viewing_header() {
	let mut p = four();
	room(&mut p, 400.0);
	let composer = p.el("n").expect("composer drawn");
	let before = p.app.ui.rect(composer);
	view(&mut p, "c", &[]);
	assert_eq!(viewed(&p).as_deref(), Some("c"));
	assert_eq!(selected(&p).as_deref(), Some("c"), "viewing selects its card");
	assert!(!header_shows(&mut p), "the card says it: the header gives way");
	assert_eq!(p.app.ui.rect(composer), before, "the composer as with no header");
	let card = p.el("c").expect("card c");
	let title = p
		.app
		.ui
		.attr(card, "title")
		.and_then(|v| v.text())
		.map(|v| v.into_owned());
	assert_eq!(
		title.as_deref(),
		Some("Viewing c: what you send goes to it · Esc goes back to Main")
	);
	p.frame(json!([["set", "n.focus.agent", {"text": "a"}]]));
	p.sync();
	p.sync();
	assert_eq!(viewed(&p).as_deref(), Some("a"), "the mark moves with the agent viewed");
	assert_eq!(selected(&p).as_deref(), Some("a"));
	later(&mut p, tray::REST_MS * 2.0);
	assert_eq!(selected(&p).as_deref(), Some("a"), "the selection rests on it");
	unview(&mut p);
	assert_eq!(viewed(&p), None);
	assert!(
		p.app
			.ui
			.query_all(".sf-tray-viewed")
			.expect("selector")
			.is_empty()
	);
}

#[test]
fn the_viewing_header_stays_without_a_card_to_stand_in_for_it() {
	// The dots tier: no card shows.
	let mut p = four();
	room(&mut p, tray::ROW_H - 1.0);
	view(&mut p, "c", &[]);
	assert_eq!(tier(&p), "tier-dots");
	assert!(header_shows(&mut p), "dots: the header shows");
	// An agent without a card.
	let mut p = four();
	room(&mut p, 400.0);
	view(&mut p, "elsewhere", &[]);
	assert_eq!(viewed(&p), None);
	assert!(header_shows(&mut p));
	// A nested agent: its lineage shows only in the header's crumbs.
	let mut p = four();
	room(&mut p, 400.0);
	view(&mut p, "c", &["a"]);
	assert_eq!(viewed(&p).as_deref(), Some("c"), "its card is still marked");
	assert!(header_shows(&mut p), "the crumbs keep the header");
}

#[test]
fn on_one_line_the_viewed_agents_card_stays_on_the_line() {
	let mut p = four();
	room(&mut p, 80.0);
	assert_eq!(tier(&p), "tier-row");
	view(&mut p, "c", &[]);
	assert_eq!(selected(&p).as_deref(), Some("c"));
	assert!(!header_shows(&mut p), "the line says it");
	p.frame(json!([["set", "a", {"acted": 5_000.0}], ["set", "b", {"acted": 6_000.0}]]));
	p.sync();
	for _ in 0..4 {
		later(&mut p, 3000.0);
	}
	assert_eq!(selected(&p).as_deref(), Some("c"), "not the agent that acted last");
}

/// Whether the tray is folded to its dots.
fn off(p: &Pane) -> bool {
	tier(p) == "tier-dots"
}

/// A pane of finished cards, the tray quiet, omp's main agent `main`.
fn quiet(main: &str) -> Pane {
	let mut p = pane_with(json!({"role": "omp.tray", "main": main, "quiet": true}), &[
		("a", "done"),
		("b", "done"),
		("done", "done"),
	]);
	room(&mut p, 400.0);
	p
}

#[test]
fn a_quiet_tray_at_rest_is_its_dots_and_takes_no_room() {
	let mut p = quiet("idle");
	let mut b = bare();
	room(&mut b, 400.0);
	assert!(off(&p));
	let composer = (p.el("n").expect("drawn"), b.el("n").expect("drawn"));
	assert_eq!(p.app.ui.rect(composer.0), b.app.ui.rect(composer.1), "the composer as with no tray");
	let act = p.el("act").expect("status row");
	assert!(p.app.ui.has_class(act, "sf-tray-dotted"), "the dots in the status row");
	assert!(!p.app.ui.has_class(act, "sf-tray-low"), "in its own place");
	assert_eq!(dots(&p), ["done", "done", "done"], "a dot per card, none hidden");
	// One for a settled card opens the cards on it, with the keyboard.
	let dot = p.app.ui.query_all(".sf-tray-pip").expect("selector")[1];
	p.click(dot);
	p.sync();
	assert_eq!(tier(&p), "tier-full");
	assert_eq!(selected(&p).as_deref(), Some("b"));
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
}

#[test]
fn without_cards_there_are_no_dots() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &[]);
	room(&mut p, 400.0);
	assert!(dots(&p).is_empty());
}

#[test]
fn left_left_opens_a_quiet_tray_with_the_keyboard_and_esc_folds_it_away() {
	let mut p = quiet("idle");
	bump(&mut p, 1);
	assert!(!off(&p));
	assert_eq!(tier(&p), "tier-full");
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
	later(&mut p, tray::HOLD_MS * 2.0);
	assert_eq!(tier(&p), "tier-full", "it stays while the keyboard is in it");
	key(&mut p, Key::Escape);
	assert!(off(&p), "Esc folds it to nothing");
}

#[test]
fn an_opened_quiet_tray_folds_away_once_the_pointer_has_left_it() {
	let mut p = quiet("idle");
	bump(&mut p, 1);
	// The cards open from nothing: the pointer needs them there to be over.
	later(&mut p, 400.0);
	let tray_el = p.el("tray").expect("tray drawn");
	let r = p.app.ui.rect(tray_el);
	p.move_to(r.center());
	key(&mut p, Key::Escape);
	later(&mut p, tray::HOLD_MS * 2.0);
	assert!(!off(&p), "never under the pointer");
	p.move_to(Vec2::new(r.center().x, 2.0));
	later(&mut p, tray::HOLD_MS - 1.0);
	assert!(!off(&p));
	later(&mut p, 1.0);
	assert!(off(&p));
}

#[test]
fn without_room_for_cards_left_left_opens_a_quiet_tray_on_one_line() {
	let mut p = quiet("idle");
	room(&mut p, tray::ROW_H - 1.0);
	bump(&mut p, 1);
	assert_eq!(tier(&p), "tier-row", "the user asked for its cards");
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
}

#[test]
fn turning_quiet_folds_the_cards_once_settled_and_never_under_the_pointer() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "waiting"}), &FOUR);
	room(&mut p, 400.0);
	p.frame(json!([["set", "tray", {"quiet": true}]]));
	p.sync();
	later(&mut p, tray::CARDS_OUT_MS - 1.0);
	assert_eq!(tier(&p), "tier-full");
	later(&mut p, 1.0);
	assert!(off(&p));
	let mut p = pane_with(json!({"role": "omp.tray", "main": "waiting"}), &FOUR);
	room(&mut p, 400.0);
	let tray_el = p.el("tray").expect("tray drawn");
	let r = p.app.ui.rect(tray_el);
	p.move_to(r.center());
	p.frame(json!([["set", "tray", {"quiet": true}]]));
	p.sync();
	later(&mut p, tray::CARDS_OUT_MS);
	later(&mut p, tray::HOLD_MS * 2.0);
	assert_eq!(tier(&p), "tier-full", "held under the pointer");
	p.move_to(Vec2::new(r.center().x, 2.0));
	later(&mut p, tray::HOLD_MS);
	assert!(off(&p));
}

#[test]
fn a_tray_no_longer_quiet_follows_the_main_agent_again() {
	let mut p = quiet("waiting");
	p.frame(json!([["set", "tray", {"quiet": false}], ["set", "a", {"status": "running"}]]));
	p.sync();
	later(&mut p, tray::CARDS_IN_MS);
	assert!(!off(&p));
	assert_eq!(tier(&p), "tier-full");
	let mut p = quiet("working");
	p.frame(json!([["set", "tray", {"quiet": false}], ["set", "a", {"status": "running"}]]));
	p.sync();
	later(&mut p, tray::CARDS_IN_MS);
	assert_eq!(tier(&p), "tier-dots", "working: its dots");
}

#[test]
fn viewing_a_subagent_holds_the_cards_open_until_it_ends() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &FOUR);
	room(&mut p, 400.0);
	let editor = p.app.ui.focused();
	assert_eq!(tier(&p), "tier-dots");
	view(&mut p, "c", &[]);
	assert_eq!(tier(&p), "tier-full", "viewing brings the cards in");
	assert_eq!(p.app.ui.focused(), editor, "without taking the keyboard");
	assert_eq!(viewed(&p).as_deref(), Some("c"));
	main_is(&mut p, "waiting");
	later(&mut p, tray::CARDS_IN_MS);
	main_is(&mut p, "working");
	later(&mut p, tray::CARDS_OUT_MS * 2.0);
	p.frame(json!([["set", "tray", {"quiet": true}]]));
	p.sync();
	later(&mut p, tray::CARDS_OUT_MS * 2.0);
	assert_eq!(tier(&p), "tier-full", "through main's turns and the tray turning quiet");
	assert!(!header_shows(&mut p));
	p.frame(json!([["set", "tray", {"quiet": false}]]));
	p.sync();
	unview(&mut p);
	later(&mut p, tray::HOLD_MS - 1.0);
	assert_eq!(tier(&p), "tier-full");
	later(&mut p, 1.0);
	assert_eq!(tier(&p), "tier-dots", "the usual rule once the hold is over");
}

#[test]
fn after_viewing_ends_a_quiet_tray_folds_away_and_a_waiting_one_stays() {
	let mut p = quiet("idle");
	view(&mut p, "a", &[]);
	assert!(!off(&p));
	assert_eq!(viewed(&p).as_deref(), Some("a"));
	unview(&mut p);
	later(&mut p, tray::HOLD_MS);
	assert!(off(&p));
	let mut p = pane_with(json!({"role": "omp.tray", "main": "waiting"}), &FOUR);
	room(&mut p, 400.0);
	view(&mut p, "c", &[]);
	unview(&mut p);
	later(&mut p, tray::HOLD_MS * 2.0);
	assert_eq!(tier(&p), "tier-full");
}

/// Marks card `id` as having nothing more to show than its face
/// (`look: false`).
fn no_look(p: &mut Pane, id: &str) {
	p.frame(json!([["set", id, {"look": false}]]));
	p.sync();
}

#[test]
fn a_card_without_a_look_opens_on_a_click_and_never_expands() {
	let mut p = four();
	no_look(&mut p, "b");
	assert_eq!(click(&mut p, "b"), [act("tray.open", "b")], "no closer look asked for");
	assert_eq!(selected(&p).as_deref(), Some("b"));
	assert!(!panel_open(&p));
	// The click left the keyboard in the row, on the card it opened.
	assert_eq!(key(&mut p, Key::Space), [] as [Value; 0], "Space asks for nothing");
	assert_eq!(selected(&p).as_deref(), Some("b"));
	assert!(!panel_open(&p));
}

#[test]
fn moving_onto_a_card_without_a_look_closes_the_open_one() {
	let mut p = four();
	no_look(&mut p, "b");
	bump(&mut p, 1);
	peek(&mut p, "a");
	assert!(panel_open(&p));
	assert_eq!(key(&mut p, Key::Right), [act("tray.peek", "")], "closed, not asked for b's");
	assert_eq!(selected(&p).as_deref(), Some("b"));
}

#[test]
fn a_cards_menu_opens_it_and_stops_it_while_live_or_dismisses_it_once_settled() {
	let mut p = pane(&[("a", "running"), ("b", "done"), ("done", "done")]);
	no_look(&mut p, "b");
	let a = p.el("a").expect("card a");
	let (node, acts) = hold(&mut p, a).expect("a live card's menu");
	assert_eq!(node, "tray", "the tray's actions");
	assert_eq!(acts, ["tray.open=a", "tray.stop=a"]);
	let b = p.el("b").expect("card b");
	let (_, acts) = hold(&mut p, b).expect("a settled card's menu, look or not");
	assert_eq!(acts, ["tray.open=b", "tray.dismiss=b"]);
	let done = p.el("done").expect("the done card");
	assert!(hold(&mut p, done).is_none(), "the done card's look lists its agents");
	p.view.menu_chosen("tray", None, "tray.stop=a");
	p.sync();
	assert_eq!(events(&mut p), [act("tray.stop", "a")]);
}

/// An agent card `id` named `name` as omp sends one with progress: its
/// clock at `age` ms and a three-digit tool count with its gear.
fn timed(id: &str, name: &str, age: f64) -> Value {
	json!({"id": id, "k": "col", "p": {"role": "omp.tray.card", "item": "agent", "ref": id,
		"status": "running", "aria": id}, "c": [
		{"id": format!("{id}.head"), "k": "row", "p": {"role": "omp.tray.head", "align": "center"}, "c": [
			{"id": format!("{id}.dot"), "k": "text", "p": {"role": "omp.tray.dot", "text": "●"}},
			{"id": format!("{id}.name"), "k": "text", "p": {"role": "omp.tray.name", "text": name,
				"wrap": "none", "truncate": "end"}},
			{"id": format!("{id}.time"), "k": "elapsed", "p": {"role": "omp.tray.time",
				"format": "short", "age": age}},
			{"id": format!("{id}.tools"), "k": "row", "p": {"role": "omp.tray.tools",
				"align": "center"}, "c": [
				{"id": format!("{id}.tools.n"), "k": "text", "p": {"wrap": "none",
					"spans": [{"t": "/", "s": "dim"}, {"t": "236"}]}},
				{"id": format!("{id}.tools.ic"), "k": "icon", "p": {"name": "gear", "tone": "muted"}},
			]},
		]},
	]})
}

/// A pane of `n` [`timed`] cards 47 minutes in, the first named with 12
/// characters, in a tray `width` px wide.
fn timed_pane(n: usize, width: f32) -> Pane {
	let cards: Vec<Value> = (0..n)
		.map(|i| {
			let name = if i == 0 { "IntentReview" } else { "Scan" };
			timed(&format!("t{i}"), name, 2_820_000.0)
		})
		.collect();
	let mut p = dock(
		Pane::new(),
		Some(json!({"id": "tray", "k": "col", "p": {"role": "omp.tray"},
		"c": cards})),
	);
	let tray = p.el("tray").expect("tray drawn");
	p.app
		.ui
		.set_style(tray, format!("width:{width}px;max-width:none"));
	room(&mut p, 400.0);
	p
}

#[test]
fn narrow_cards_give_up_their_clocks_second_unit_and_the_gear_before_the_name() {
	// Two cards share 720px; beside the 20px MAIN bar three a page, each at
	// the narrowest.
	let mut wide = timed_pane(2, 720.0);
	let mut tight = timed_pane(6, 3.0 * tray::MIN_CARD + 20.0);
	let text = |p: &Pane, id: &str| p.app.ui.text_content(p.el(id).expect("drawn"));
	let width = |p: &mut Pane, id: &str| {
		let el = p.el(id).expect("drawn");
		p.app.ui.rect(el).w
	};
	assert_eq!(text(&wide, "t0.time"), "47m 00s", "wide cards keep the clock as sent");
	assert!(width(&mut wide, "t0.tools.ic") > 0.0, "and the gear");
	let card = width(&mut tight, "t0");
	assert!((card - tray::MIN_CARD).abs() < 0.5, "at the narrowest: {card}");
	assert_eq!(text(&tight, "t0.time"), "47m", "one unit");
	assert_eq!(width(&mut tight, "t0.tools.ic"), 0.0, "the gear gives way too");
	let (whole, shown) = (width(&mut wide, "t0.name"), width(&mut tight, "t0.name"));
	assert!(shown >= whole - 0.5, "the 12-character name whole: {shown} of {whole}");
	tight.now += 60_000.0;
	tight.view.tick(&mut tight.app.ui, tight.now);
	assert_eq!(text(&tight, "t0.time"), "48m", "and it keeps counting in one unit");
}

/// The cards' ids in the order shown.
fn order(p: &Pane) -> Vec<String> {
	let ui = &p.app.ui;
	ui.children(strip(p))
		.iter()
		.filter_map(|&c| {
			ui.attr(c, "data-id")
				.and_then(|v| v.text())
				.map(|s| s.into_owned())
		})
		.collect()
}

/// The scrubber's segments' states, left to right.
fn segments(p: &Pane) -> Vec<String> {
	let ui = &p.app.ui;
	ui.query_all(".sf-tray-segs > i")
		.expect("selector")
		.into_iter()
		.map(|s| {
			ui.attr(s, "data-status")
				.and_then(|v| v.text())
				.map(|v| v.into_owned())
				.unwrap_or_default()
		})
		.collect()
}

#[test]
fn the_cards_keep_omps_order_whoever_acted_last() {
	let mut p = four();
	room(&mut p, 400.0);
	p.frame(json!([["set", "d", {"acted": 9_000.0}], ["set", "c", {"acted": 8_000.0}]]));
	p.sync();
	for _ in 0..3 {
		later(&mut p, 2_000.0);
	}
	assert_eq!(order(&p), ["a", "b", "c", "d"]);
	assert_eq!(selected(&p).as_deref(), Some("a"));
	// A new card shows where omp put it, its segment with it.
	p.frame(json!([["add", "e", "tray", "b", card("e", "queued")]]));
	p.sync();
	p.sync();
	assert_eq!(order(&p), ["a", "e", "b", "c", "d"]);
	assert_eq!(segments(&p), ["running", "queued", "failed", "running", "failed"]);
	// One line: it stays on the selection whoever acts.
	room(&mut p, 80.0);
	assert_eq!(tier(&p), "tier-row");
	p.frame(json!([["set", "c", {"acted": 20_000.0}]]));
	p.sync();
	for _ in 0..3 {
		later(&mut p, 2_000.0);
	}
	assert_eq!(selected(&p).as_deref(), Some("a"), "the line does not follow the latest agent");
}

/// The MAIN bar.
fn main_bar(p: &Pane) -> NodeId {
	p.app.ui.query_all(".sf-tray-main").expect("selector")[0]
}

#[test]
fn the_main_bar_goes_back_to_the_main_session_only_while_viewing_a_subagent() {
	let mut p = four();
	room(&mut p, 400.0);
	let bar = main_bar(&p);
	p.click(bar);
	p.sync();
	assert!(events(&mut p).is_empty(), "on the main session it only says where you are");
	let ui = &p.app.ui;
	assert_eq!(ui.attr(bar, "aria-label").and_then(|v| v.text()).as_deref(), Some("Main session"));
	assert_eq!(
		ui.attr(bar, "aria-disabled")
			.and_then(|v| v.text())
			.as_deref(),
		Some("true")
	);
	let boxes = |p: &mut Pane| -> Vec<stencil_ui::gfx::Rect> {
		["a", "b", "c", "d"]
			.map(|id| {
				let el = p.el(id).expect("card");
				p.app.ui.rect(el)
			})
			.to_vec()
	};
	let before = boxes(&mut p);
	view(&mut p, "c", &[]);
	assert_eq!(boxes(&mut p), before, "the cards stay where they were");
	let title = p
		.app
		.ui
		.attr(bar, "title")
		.and_then(|v| v.text())
		.map(|v| v.into_owned());
	assert_eq!(title.as_deref(), Some("Back to Main · Esc"));
	p.click(bar);
	p.sync();
	assert_eq!(events(&mut p), [
		json!({"ev": "action", "id": "n.focus.exit", "act": "focus:Main", "sf": "s1"})
	]);
}

#[test]
fn the_cards_share_the_row_beside_the_main_bar() {
	let mut p = four();
	room(&mut p, 400.0);
	let (bar, row) = (main_bar(&p), strip(&p));
	let (bar, row) = (p.app.ui.rect(bar), p.app.ui.rect(row));
	assert!((row.x - (bar.x + bar.w)).abs() < 0.5, "the cards after the bar: {bar:?} {row:?}");
	let a = p.el("a").expect("card a");
	let card = p.app.ui.rect(a).w;
	assert!((4.0 * card - row.w).abs() < 1.0, "four cards share the row: {card} of {}", row.w);
}

/// Presses `key` with Shift at the focused element and syncs; returns what
/// it sent.
fn shifted(p: &mut Pane, key: Key) -> Vec<Value> {
	let mods = Modifiers { shift: true, ..Modifiers::default() };
	p.app.ui.update(p.now);
	Ui::handle_input(&mut p.app, InputEvent::KeyDown {
		key,
		mods,
		repeat: false,
		physical: stencil_ui::Physical::default(),
	});
	Ui::handle_input(&mut p.app, InputEvent::KeyUp {
		key,
		mods,
		physical: stencil_ui::Physical::default(),
	});
	p.sync();
	events(p)
}

#[test]
fn space_only_ever_looks_closer() {
	let mut p = four();
	no_look(&mut p, "b");
	room(&mut p, 400.0);
	bump(&mut p, 1);
	key(&mut p, Key::Right);
	assert_eq!(key(&mut p, Key::Space), [] as [Value; 0], "no look: nothing");
	key(&mut p, Key::Right);
	assert_eq!(key(&mut p, Key::Space), [act("tray.peek", "c")]);
}

#[test]
fn entering_the_dots_starts_on_the_first_dot_every_time() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &FOUR);
	room(&mut p, tray::ROW_H - 1.0);
	bump(&mut p, 1);
	assert_eq!(tier(&p), "tier-dots");
	assert_eq!(selected(&p).as_deref(), Some("a"), "the first card, on its dot");
	key(&mut p, Key::Right);
	key(&mut p, Key::Escape);
	bump(&mut p, 2);
	assert_eq!(selected(&p).as_deref(), Some("a"), "not where the keyboard was");
}

#[test]
fn the_row_keeps_the_navigation_keys_and_gives_the_keyboard_back_on_down_and_tab() {
	let mut p = four();
	room(&mut p, 400.0);
	let editor = p.app.ui.focused();
	bump(&mut p, 1);
	key(&mut p, Key::Right);
	assert_eq!(key(&mut p, Key::Up), [] as [Value; 0]);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)), "↑ does nothing");
	assert_eq!(selected(&p).as_deref(), Some("b"));
	key(&mut p, Key::Down);
	assert_eq!(p.app.ui.focused(), editor, "↓ goes back to the composer");
	bump(&mut p, 2);
	key(&mut p, Key::Tab);
	assert_eq!(p.app.ui.focused(), editor, "Tab goes back to the composer");
	bump(&mut p, 3);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
	shifted(&mut p, Key::Tab);
	assert_eq!(p.app.ui.focused(), editor, "and ⇧Tab");
}

#[test]
fn the_keyboard_enters_on_the_viewed_agents_card_and_reaches_main_from_the_first() {
	let mut p = four();
	room(&mut p, 400.0);
	bump(&mut p, 1);
	key(&mut p, Key::Left);
	assert_eq!(selected(&p).as_deref(), Some("a"), "on the main session ← stops at the first card");
	key(&mut p, Key::Escape);
	view(&mut p, "c", &[]);
	later(&mut p, tray::REST_MS * 2.0);
	bump(&mut p, 2);
	assert_eq!(selected(&p).as_deref(), Some("c"), "it starts on the viewed agent's card");
	key(&mut p, Key::Home);
	assert_eq!(selected(&p), None, "the MAIN bar has the keyboard");
	assert!(p.app.ui.has_class(main_bar(&p), "sel"));
	let exit = json!({"ev": "action", "id": "n.focus.exit", "act": "focus:Main", "sf": "s1"});
	assert_eq!(key(&mut p, Key::Enter), [exit.clone()], "⏎ on the bar goes back");
	key(&mut p, Key::Right);
	assert_eq!(selected(&p).as_deref(), Some("a"));
	assert_eq!(key(&mut p, Key::Left), [] as [Value; 0], "← from the first card stops on the bar");
	assert!(p.app.ui.has_class(main_bar(&p), "sel"));
	assert_eq!(key(&mut p, Key::Left), [exit], "← again goes back");
	unview(&mut p);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)), "the keyboard stays, to switch on");
	assert!(p.app.ui.has_class(main_bar(&p), "sel"), "on the MAIN bar");
	key(&mut p, Key::Right);
	assert_eq!(selected(&p).as_deref(), Some("a"));
	key(&mut p, Key::Left);
	assert_eq!(selected(&p).as_deref(), Some("a"), "back on main the bar is no stop");
}

#[test]
fn a_click_that_opens_a_look_takes_the_keyboard_and_esc_closes_it() {
	let mut p = four();
	room(&mut p, 400.0);
	assert_eq!(click(&mut p, "c"), [act("tray.peek", "c")]);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)), "the look's keys are the row's");
	peek(&mut p, "c");
	assert_eq!(key(&mut p, Key::Escape), [act("tray.peek", "")]);
	assert!(p.view.echoes_escape(p.now), "an Escape right after is dropped");
	p.now += tray::ESC_ECHO_MS;
	assert!(!p.view.echoes_escape(p.now));
	// From the composer, the host closes the look instead.
	key(&mut p, Key::Down);
	assert_ne!(p.app.ui.focused(), Some(strip(&p)));
	assert!(p.view.look_open());
	assert!(p.view.close_look(p.now));
	p.sync();
	assert_eq!(events(&mut p), [act("tray.peek", "")]);
}

#[test]
fn a_sheet_omp_opens_from_the_tray_keeps_the_keyboard() {
	let mut p = pane(&[("a", "running"), ("j", "running")]);
	p.frame(json!([["set", "j", {"item": "job"}]]));
	p.sync();
	room(&mut p, 400.0);
	bump(&mut p, 1);
	key(&mut p, Key::Right);
	assert_eq!(key(&mut p, Key::Enter), [act("tray.open", "j")]);
	// omp mounts its jobs sheet and focuses it in the same frame.
	p.frame(json!([
		["add", "layer", "s1", null, {"id": "layer", "k": "col", "c": [
			{"id": "sheet.q", "k": "input", "p": {"text": ""}},
		]}],
		["focus", "sheet.q"],
	]));
	p.sync();
	// The host puts the keyboard where omp asked; the tray must not hold
	// it, nor ask for the composer again as its holds end.
	let tray_el = p.el("tray").expect("tray drawn");
	let in_tray = |p: &Pane| {
		p.app
			.ui
			.focused()
			.is_some_and(|f| p.app.ui.inclusive_ancestors(f).any(|a| a == tray_el))
	};
	assert!(!in_tray(&p), "the keyboard left the tray for the sheet");
	p.view.take();
	later(&mut p, tray::HOLD_MS * 2.0);
	later(&mut p, tray::CARDS_OUT_MS * 2.0);
	assert!(!in_tray(&p), "and the tray does not take it back as its holds end");
	let composes = p
		.view
		.take()
		.into_iter()
		.filter(|o| matches!(o, Output::Compose))
		.count();
	assert_eq!(composes, 0, "nor sends the keyboard to the composer under the sheet");
}

#[test]
fn switching_agents_from_the_row_keeps_the_keyboard_there() {
	let mut p = four();
	room(&mut p, 400.0);
	bump(&mut p, 1);
	key(&mut p, Key::Right);
	assert_eq!(key(&mut p, Key::Enter), [act("tray.open", "b")]);
	// omp switches the view: the viewing header, its composer and
	// transcript change under the row.
	view(&mut p, "b", &[]);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)), "the keyboard stays in the row");
	assert_eq!(selected(&p).as_deref(), Some("b"), "on the card opened");
	key(&mut p, Key::Right);
	assert_eq!(key(&mut p, Key::Enter), [act("tray.open", "c")]);
	p.frame(json!([["set", "n.focus.agent", {"text": "c"}]]));
	p.sync();
	p.sync();
	later(&mut p, tray::REST_MS * 2.0);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
	assert_eq!(selected(&p).as_deref(), Some("c"));
	// ←← in the row moves the selection; it never leaves it.
	key(&mut p, Key::Left);
	key(&mut p, Key::Left);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
	assert_eq!(selected(&p).as_deref(), Some("a"));
	// A click on a card without a look opens it and takes the keyboard too.
	no_look(&mut p, "d");
	key(&mut p, Key::Tab);
	assert_ne!(p.app.ui.focused(), Some(strip(&p)), "Tab goes to the composer");
	assert_eq!(click(&mut p, "d"), [act("tray.open", "d")]);
	assert_eq!(p.app.ui.focused(), Some(strip(&p)));
	assert_eq!(selected(&p).as_deref(), Some("d"));
}

#[test]
fn the_status_row_floats_above_the_tray_as_with_no_tray() {
	let mut p = four();
	room(&mut p, 400.0);
	let mut b = bare();
	room(&mut b, 400.0);
	let (with, without) = (p.el("act").expect("drawn"), b.el("act").expect("drawn"));
	let (rw, rb) = (p.app.ui.rect(with), b.app.ui.rect(without));
	assert_eq!((rw.x, rw.w, rw.h), (rb.x, rb.w, rb.h), "the same box");
	let classes = |p: &Pane, el: NodeId| {
		let ui = &p.app.ui;
		["sf-tray-dotted", "sf-tray-low"].map(|c| ui.has_class(el, c))
	};
	assert_eq!(classes(&p, with), classes(&b, without), "and the same classes");
	let tray = p.el("tray").expect("tray drawn");
	assert!(p.app.ui.rect(tray).y >= rw.y + rw.h, "the tray starts under it");
}

/// omp redraws its status row as another kind (its empty slot is a col, its
/// activity line a row) while the pane is out of sight: the row is freed with
/// the dots in it, and the tray mounts them again in the next one.
#[test]
fn the_dots_come_back_after_omp_redraws_the_status_row_out_of_sight() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &FOUR);
	room(&mut p, 400.0);
	assert_eq!(dots(&p).len(), 4);
	p.unseen = true;
	p.frame(json!([["del", "act"], ["add", "act", "dock", "tray", {"id": "act", "k": "col"}]]));
	p.sync();
	p.frame(json!([
		["del", "act"],
		["add", "act", "dock", "tray", {"id": "act", "k": "row", "p": {"role": "omp.hud.activity"}, "c": [
			{"id": "act.status", "k": "text", "p": {"text": "Working"}},
		]}],
	]));
	p.sync();
	p.unseen = false;
	p.sync();
	assert_eq!(tier(&p), "tier-dots");
	assert_eq!(dots(&p), ["running", "failed", "running", "failed"]);
	let head = p.el("act").expect("status row drawn");
	let dots_el = p.app.ui.query_all(".sf-tray-dots").expect("selector")[0];
	assert_eq!(p.app.ui.parent(dots_el), Some(head), "back in the status row");
}

/// An agent that only waits on its own agents (`waiting`) is told apart from
/// one at work on its card, its segment and its dot, which keeps its card's
/// place.
#[test]
fn a_waiting_agent_is_marked_apart_from_working_ones() {
	let mut p = pane_with(json!({"role": "omp.tray", "main": "working"}), &[
		("w", "running"),
		("r", "running"),
	]);
	p.frame(json!([["set", "w", {"waiting": true}]]));
	p.sync();
	room(&mut p, 400.0);
	let ui = &p.app.ui;
	let waiting = |el: NodeId| ui.attr(el, "data-waiting").is_some();
	let [w, r] = ["w", "r"].map(|id| p.el(id).expect("card drawn"));
	assert!(waiting(w) && !waiting(r), "the cards");
	let pips = ui.query_all(".sf-tray-pip").expect("selector");
	let labels: Vec<_> = pips
		.iter()
		.map(|&el| {
			(
				ui.attr(el, "aria-label")
					.and_then(|v| v.text())
					.map(|s| s.into_owned()),
				waiting(el),
			)
		})
		.collect();
	assert_eq!(
		labels,
		[(Some("w, waiting".to_owned()), true), (Some("r, running".to_owned()), false)],
		"in card order"
	);
}
