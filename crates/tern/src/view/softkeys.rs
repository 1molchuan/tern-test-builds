//! The software keyboard on a touch client (the iOS app, the web client in a
//! phone's browser): what brings it up, and the key row riding it.
//!
//! On a phone the keyboard is the user's to raise, not the app's. A finger
//! (or a pen, which scrolls and taps as one) raises it only by pressing
//! what takes typing ([`types`]): a text field, a
//! terminal's cells, a chat's composer. A press anywhere else (a chat's
//! transcript, a button, the chrome) lets go of the field as it ends, so the
//! keyboard goes down after the tap landed (going down at once, it would
//! give its room back to the window and move what the finger is on before
//! it lifts), and a press that turns into a scroll takes back the focus it
//! gave. Between presses Tern focuses no pane's input by itself
//! ([`may_focus`]: a pane shown, an overlay closed, the drawer gone). The
//! platform raises the keyboard when a touch ends with a field focused, so
//! where focus rests after a press is the whole rule.
//!
//! The key row (`esc tab ctrl alt ↑ ↓ | ~`, the arrows in a full-screen
//! program and in a chat) rides the keyboard only while a pane's input has
//! the keys ([`key_row`]): a terminal's, or a chat's composer's, whose caps
//! press what a hardware keyboard's keys would there. It's drawn at
//! the window's foot on the iOS app and Android alike, whose windows shrink
//! above the keyboard, phone shell or not ([`super::extrakeys`]); the web
//! client, whose browser lays the keyboard over the page, has none. While the
//! focused pane is a chat, `#panel`
//! carries `.ph-chat`, and while the user types into a pane `.ph-typing`
//! ([`sync`]): the phone shell floats a chat's folded composer as a pill over
//! the home indicator and spreads it to the window's edges over the keyboard
//! (`phone.css`).
//!
//! A mouse or trackpad pointer (an iPad's) and every desktop keep the
//! desktop's rules: a press focuses what it lands on, panes take focus back.

use serde_json::{Value, json};
use stencil_math::Vec2;
use stencil_ui::{Event, EventKind, NodeId, PointerButton, PointerType, Ui};

use super::Tern;

/// What takes typing: text fields (a surface's one-line inputs too), a
/// chat's composer (its parts, `[data-composer-part]`, omp's editor and its
/// bar among them), code editors and block key rows, the completion sheet
/// (`super::complete`),
/// which the terminal's typing goes on in, and what types into the focused
/// field (`.sf-types`: a sheet's insert chips, a field's clear button). A
/// terminal's cells take it too ([`types`]).
const TYPING: &str = "input,textarea,[contenteditable],.sf-editor,.sf-input,.sf-types,.ed-code,\
                      [data-keyrow],[data-composer-part],#cmp";
/// A pane's surface content over or under its cells: a covering view, a
/// chat's dock, overlays.
const SURFACE: &str = ".tv-cover,.tv-dock,.tv-layer";

/// Where the keyboard stands with the user (a field of the app).
#[derive(Debug, Default)]
pub struct SoftKeys {
	/// The user's last press landed on what takes typing.
	engaged:   bool,
	/// The touch press under way: whether typing was engaged before it, and
	/// where it touched down.
	was:       Option<(bool, Vec2)>,
	/// The touch press under way doesn't type, though typing was engaged:
	/// the field lets go when it ends ([`released`], [`scrolled`]).
	leaving:   bool,
	/// Whether `#panel.ph-typing` is set.
	typing:    bool,
	/// Whether `#panel.ph-chat` is set.
	chat:      bool,
	/// The key row the phone shell draws over the keyboard.
	pub extra: super::extrakeys::ExtraKeys,
}

/// Marks `#panel.ph-chat` and `#panel.ph-typing` (after each press and render).
///
/// `ph-chat` holds while the focused pane is a chat; `ph-typing` while a
/// touch client types: typing engaged and what takes it ([`TYPING`]: a
/// pane's input, a surface's field) holding focus.
pub fn sync(app: &mut Tern) {
	let panel = app.regions.panel;
	let typing = touch_client(app)
		&& app.phone_ui.softkeys.engaged
		&& !engaging(app)
		&& app
			.ui
			.focused()
			.is_some_and(|f| app.ui.closest(f, TYPING).is_some());
	if typing != app.phone_ui.softkeys.typing {
		app.phone_ui.softkeys.typing = typing;
		app.ui.toggle_class(panel, "ph-typing", typing);
	}
	let chatting = app
		.session
		.focus_id()
		.and_then(|id| app.stage.grid(id))
		.is_some_and(|grid| chat(&app.ui, grid.root()));
	if chatting != app.phone_ui.softkeys.chat {
		app.phone_ui.softkeys.chat = chatting;
		app.ui.toggle_class(panel, "ph-chat", chatting);
	}
	super::phone::edge_yields(app, typing && chatting);
	super::extrakeys::sync(app, typing, chatting);
}

/// Listens to presses over the window.
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	app.ui.on_capture(body, EventKind::PointerDown, press);
	app.ui.on(body, EventKind::PointerDown, pressed);
	app.ui
		.on_capture(body, EventKind::PointerCancel, |app: &mut Tern, _: &mut Event| scrolled(app));
	app.ui.on_capture(body, EventKind::PointerMove, moved);
	app.ui.on_capture(body, EventKind::PointerUp, released);
	super::extrakeys::mount(app);
}

/// Whether the keyboard is the user's to raise: the iOS app, the web client
/// on a touch-first device, or a window a scenario made its stand-in.
const fn touch_client(app: &Tern) -> bool {
	super::phone::client(app)
}

/// Whether panes may take keyboard focus by themselves: anywhere but a
/// touch client, and there only while the user is typing.
pub const fn may_focus(app: &Tern) -> bool {
	!touch_client(app) || app.phone_ui.softkeys.engaged
}

/// Whether the touch press under way is what engaged typing (a finger down
/// on a chat's folded composer, on a terminal's cells).
///
/// Until it lands the
/// shell keeps its layout (`#panel.ph-typing` waits, [`sync`]) and a chat's
/// composer stays folded (`stage::typed_in`), so a hold opens what it holds
/// over the pill as it was, and a tap opens the composer as it lifts.
pub const fn engaging(app: &Tern) -> bool {
	app.phone_ui.softkeys.engaged && matches!(app.phone_ui.softkeys.was, Some((false, _)))
}

/// Whether the user is typing (a touch client's keyboard is theirs, up): a
/// surface that takes the keys for a while (a phone sheet) notes it as it
/// opens, to put it back as it closes ([`resume`]).
pub const fn engaged(app: &Tern) -> bool {
	app.phone_ui.softkeys.engaged
}

/// Puts typing back as [`engaged`] read it before a surface took the keys.
///
/// That holds whatever press closed it (a mouse's engages typing, a finger's
/// off a field lets go): engaged, the focused pane may take the keys again
/// (`stage::return_focus` gives them), its chat's composer spread over the
/// keyboard; not, a pane's input lets go, the composer folds and the
/// keyboard goes down. Anywhere but a touch client, nothing.
pub fn resume(app: &mut Tern, engaged: bool) {
	if !touch_client(app) {
		return;
	}
	app.phone_ui.softkeys.engaged = engaged;
	if !engaged {
		let_go(app);
	}
	sync(app);
}

/// Lets go of what the panes may not keep while [`may_focus`] says no
/// (`stage::focus_grid`).
///
/// That is a pane's input, so the keyboard goes down, and focus resting in
/// a pane the session's focus left (a canvas, a board's cards). No pane
/// takes it from there on a touch client, so its queued focus event would
/// claim the pane back (`stage::mount_pane`) and the drawer's or the
/// switcher's choice would not stick. The peeked pane, shown over the
/// focused one, keeps its own.
pub fn let_go(app: &mut Tern) {
	let Some(focused) = app.ui.focused() else {
		return;
	};
	let root = |id: Option<u64>| id.and_then(|id| app.stage.pane_root(id));
	let left = app.ui.closest(focused, ".tn-pane").is_some_and(|pane| {
		Some(pane) != root(app.session.focus_id())
			&& Some(pane) != root(super::phone_peek::peeked(app))
	});
	if left || app.ui.has_class(focused, "tv-input") {
		app.ui.blur();
	}
}

/// Whether a press on `target` asks to type: a text field or a chat's
/// composer, or a terminal's cells and the blocks among them (in a pane,
/// off its surface content and the grid's own buttons, such as the Latest
/// pill; a chat's blocks are its transcript). An option
/// (`[role=option]`: a choice in a question omp asks in place of its
/// editor) is picked, as a button is pressed, not typed into. The key row's
/// caps type into the pane. A plugin block's pane types only into its
/// fields: a press on its region or in the margin around it does not.
fn types(app: &Tern, target: NodeId) -> bool {
	let ui = &app.ui;
	if ui.closest(target, "[role=option]").is_some() {
		return false;
	}
	if ui.closest(target, TYPING).is_some() || ui.closest(target, "#tn-ph-keys").is_some() {
		return true;
	}
	let Some(tv) = ui.closest(target, ".tv") else {
		return false;
	};
	ui.closest(target, SURFACE).is_none()
		&& ui.closest(target, "button").is_none()
		&& !block_pane(app, tv)
		&& (ui.closest(target, ".tv-block").is_none() || !chat(ui, tv))
}

/// Whether grid `tv` is a plugin block pane's (a block running in place of
/// a program), which takes typing only through its fields.
fn block_pane(app: &Tern, tv: NodeId) -> bool {
	app.session.panes.iter().any(|pane| {
		pane.plugin.is_some()
			&& app
				.stage
				.grid(pane.id)
				.is_some_and(|grid| grid.root() == tv)
	})
}

/// Whether grid `tv` shows a chat: a dock (its composer) under the cells.
///
/// Every inline surface mounts a region into the dock, so a terminal whose
/// commands showed one (`ls`'s listing) has regions there too, all empty: only
/// one holding nodes docks something.
pub fn chat(ui: &Ui<Tern>, tv: NodeId) -> bool {
	ui.children(tv)
		.iter()
		.filter(|&&n| ui.has_class(n, "tv-dock"))
		.flat_map(|&dock| ui.children(dock))
		.any(|&region| !ui.children(region).is_empty())
}

/// A press on a touch client (capture): a finger or a pen engages typing
/// on what takes it, else disengages: at once when typing wasn't engaged,
/// else as the press ends ([`released`], [`scrolled`]), the field keeping
/// focus until then; a mouse or trackpad press (an iPad's pointer) goes back
/// to the desktop's rules.
fn press(app: &mut Tern, ev: &mut Event) {
	if !touch_client(app) || ev.button != PointerButton::Primary {
		return;
	}
	if ev.pointer.kind == PointerType::Mouse {
		app.phone_ui.softkeys.engaged = true;
		return;
	}
	let typing = types(app, ev.target);
	let keys = &mut app.phone_ui.softkeys;
	keys.was = Some((keys.engaged, Vec2::new(ev.x, ev.y)));
	keys.leaving = keys.engaged && !typing;
	keys.engaged |= typing;
	if app.phone_ui.softkeys.leaving && field_focused(app) {
		ev.keep_focus();
	}
}

/// The finger or pen moves: past the slop, its press is a scroll
/// ([`scrolled`]), which a terminal's cells take as moves rather than a
/// canceled press.
fn moved(app: &mut Tern, ev: &mut Event) {
	let Some((_, at)) = app.phone_ui.softkeys.was else {
		return;
	};
	let slop = app.ui.host_config().tuning.touch_slop;
	if ev.pointer.kind != PointerType::Mouse && Vec2::new(ev.x, ev.y).distance(at) > slop {
		scrolled(app);
	}
}

/// After the press's own handlers (a pane focuses its input on any press):
/// a press that doesn't type while typing isn't engaged lets go of the field
/// (one leaving typing lets go as it ends); one that types keeps the field
/// the pane focused (a finger's press on the cells isn't prevented, and its
/// default would move focus to the cells, which take none).
fn pressed(app: &mut Tern, ev: &mut Event) {
	if app.phone_ui.softkeys.was.is_none() {
		return;
	}
	if !app.phone_ui.softkeys.engaged {
		blur_field(app);
	} else if app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, TYPING).is_some())
	{
		ev.keep_focus();
	}
	sync(app);
}

/// The press under way opened a menu by being held (the phone composer's,
/// [`super::menus::rise`]): it types nothing, as a scroll doesn't
/// ([`scrolled`]), so a folded composer it held stays folded.
pub fn held(app: &mut Tern) {
	if !touch_client(app) {
		return;
	}
	scrolled(app);
	// Lifted already: what it engaged lets go all the same while nothing
	// that takes typing holds the keys.
	let typing = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, TYPING).is_some());
	if app.phone_ui.softkeys.engaged && !typing {
		app.phone_ui.softkeys.engaged = false;
		sync(app);
	}
}

/// The press became a scroll or a pinch: a field it focused lets go, and so
/// does one a press that doesn't type leaves.
fn scrolled(app: &mut Tern) {
	let leaving = std::mem::take(&mut app.phone_ui.softkeys.leaving);
	let gave = app
		.phone_ui
		.softkeys
		.was
		.take()
		.is_some_and(|(was, _)| !was);
	if leaving || gave {
		app.phone_ui.softkeys.engaged = false;
		blur_field(app);
		sync(app);
	}
}

/// The press ended (capture, before its click): one that doesn't type lets
/// go of the field now, so the keyboard goes down once the tap landed on what
/// the finger touched, and a field its click focuses keeps focus; one that
/// engaged typing ([`engaging`]) shows it now, the composer opening. The
/// secondary button a long press's context menu lifts ends no press.
fn released(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let engaged = engaging(app);
	app.phone_ui.softkeys.was = None;
	if std::mem::take(&mut app.phone_ui.softkeys.leaving) {
		app.phone_ui.softkeys.engaged = false;
		blur_field(app);
		sync(app);
	} else if engaged {
		sync(app);
		app.render();
	}
}

/// Whether a text field (the keyboard's reason to show) holds focus.
fn field_focused(app: &Tern) -> bool {
	app.ui.focused().is_some_and(|f| {
		app.ui
			.closest(f, "input,textarea,[contenteditable]")
			.is_some()
	})
}

/// Drops focus off a text field.
fn blur_field(app: &mut Tern) {
	if field_focused(app) {
		app.ui.blur();
	}
}

/// Whether the key row rides the keyboard.
///
/// The focused pane's input has the
/// keys (a terminal's, or a chat's composer's, which keeps it focused), or
/// its completion sheet, which they type on in, with nothing covering the
/// pane.
pub fn key_row(app: &Tern) -> bool {
	let Some(grid) = app.session.focus_id().and_then(|id| app.stage.grid(id)) else {
		return false;
	};
	// The welcome (no host yet) covers the panes: no terminal takes keys.
	!super::phone::greets(app)
		&& (grid.focused(&app.ui) || completing(app))
		&& app.ui.children(grid.cover()).is_empty()
}

/// Whether the completion sheet (`super::complete`) holds focus.
fn completing(app: &Tern) -> bool {
	app.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, "#cmp").is_some())
}

/// Where the keyboard stands (automation state).
pub fn state(app: &Tern) -> Value {
	json!({
		"typing": app.phone_ui.softkeys.engaged,
		"key_row": key_row(app),
		"extra_keys": super::extrakeys::state(app),
	})
}

#[cfg(test)]
mod tests {
	use std::{cell::Cell, path::PathBuf, rc::Rc};

	use stencil_math::Vec2;
	use stencil_ui::{
		EventKind, InputEvent, Modifiers, NodeId, Pointer, PointerButton, PointerType, Ui, ui,
	};

	use super::super::{Tern, phone};
	use crate::{
		session::{PluginPane, Session},
		settings::Settings,
	};

	/// A finger tapping a button off the field the keyboard is up for: the
	/// field keeps focus while the finger is down (the keyboard going down at
	/// once would move the button from under it), then the tap clicks the
	/// button and the field lets go, the keyboard with it.
	#[test]
	#[cfg(native)]
	fn a_tap_off_the_field_lets_go_of_it_once_it_landed() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(390.0, 844.0, 1.0);
		phone::Script::Phone(None)
			.run(&mut app)
			.expect("the phone client");
		let body = app.ui.body();
		let ui = &mut app.ui;
		let r = ui!(ui, body =>
			<div>
				<input ref=field style="position:fixed;left:20px;top:200px;width:200px;height:30px;z-index:999"/>
				<button ref=button style="position:fixed;left:20px;top:300px;width:200px;height:40px;z-index:999">"Close"</button>
			</div>
		);
		let clicked = Rc::new(Cell::new(false));
		let seen = Rc::clone(&clicked);
		app.ui
			.on(r.button, EventKind::Click, move |_: &mut Tern, _| seen.set(true));
		app.render();
		app.ui.update(1000.0);

		let pointer = Pointer {
			kind: PointerType::Touch,
			id: 1,
			pressure: 0.5,
			primary: true,
			..Pointer::MOUSE
		};
		let (button, mods) = (PointerButton::Primary, Modifiers::default());
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		let center = |app: &mut Tern, node: NodeId| app.ui.rect(node).center();

		let Vec2 { x, y } = center(&mut app, r.field);
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		assert_eq!(app.ui.focused(), Some(r.field), "a tap on the field types");

		let Vec2 { x, y } = center(&mut app, r.button);
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		assert_eq!(app.ui.focused(), Some(r.field), "the field keeps focus while the finger is down");
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		assert!(clicked.get(), "the tap clicked the button");
		assert_ne!(app.ui.focused(), Some(r.field), "the field let go once the tap landed");
	}

	/// A finger picking a choice in the question omp asks in place of its
	/// editor picks it as a button is pressed: the field lets go, the
	/// keyboard with it, while a press elsewhere on the question types.
	#[test]
	fn a_choice_in_a_question_is_picked_not_typed_into() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(390.0, 844.0, 1.0);
		phone::Script::Phone(None)
			.run(&mut app)
			.expect("the phone client");
		let body = app.ui.body();
		let ui = &mut app.ui;
		let r = ui!(ui, body =>
			<div>
				<input ref=field style="position:fixed;left:20px;top:200px;width:200px;height:30px;z-index:999"/>
				<div data-composer-part="composer" style="position:fixed;left:20px;top:300px;width:200px;height:80px;z-index:999">
					<div ref=choice role="option" style="height:40px">"Delete them"</div>
					<div ref=rest style="height:40px">"Which files?"</div>
				</div>
			</div>
		);
		app.render();
		app.ui.update(1000.0);

		let pointer = Pointer {
			kind: PointerType::Touch,
			id: 1,
			pressure: 0.5,
			primary: true,
			..Pointer::MOUSE
		};
		let (button, mods) = (PointerButton::Primary, Modifiers::default());
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		let tap = |app: &mut Tern, node: NodeId| {
			let r = app.ui.rect(node);
			let Vec2 { x, y } = r.center();
			input(app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
			input(app, InputEvent::PointerUp { x, y, button, pointer, mods });
		};

		tap(&mut app, r.field);
		assert_eq!(app.ui.focused(), Some(r.field), "a tap on the field types");
		tap(&mut app, r.choice);
		assert!(!app.phone_ui.softkeys.engaged, "a choice takes no typing");
		assert_ne!(app.ui.focused(), Some(r.field), "the field let go once the choice was picked");
		tap(&mut app, r.rest);
		assert!(app.phone_ui.softkeys.engaged, "the question's own text is the editor's");
	}

	/// A terminal whose command showed an inline surface (`ls`'s listing)
	/// holds that surface's dock region, empty: it stays a terminal, its
	/// key row in the terminal's layer, until a program docks a composer
	/// there.
	#[test]
	fn an_empty_dock_region_is_no_chat() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let body = app.ui.body();
		let ui = &mut app.ui;
		let r = ui!(ui, body =>
			<div ref=tv class="tv">
				<div class="tv-dock">
					<div ref=region class="sf-region sf-dock"/>
				</div>
			</div>
		);
		assert!(!super::chat(&app.ui, r.tv), "a lens's empty dock region");
		let ui = &mut app.ui;
		ui!(ui, r.region => <div data-composer-part="composer"/>);
		assert!(super::chat(&app.ui, r.tv), "a docked composer");
	}

	/// A plugin block's pane takes typing only through its fields: a press
	/// on the pane off them (the margin around the block's region) raises
	/// no keyboard, where a terminal's cells type.
	#[test]
	fn a_plugin_blocks_margin_is_not_typing() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(390.0, 844.0, 1.0);
		phone::Script::Phone(None)
			.run(&mut app)
			.expect("the phone client");
		app.render();
		let id = app.session.focus_id().expect("a pane");
		let tv = app.stage.grid(id).expect("its grid").root();
		assert!(super::types(&app, tv), "a terminal's cells type");

		app.session.pane_mut(id).expect("the pane").plugin = Some(PluginPane {
			kind:       String::from("hello.rail"),
			args:       Vec::new(),
			title:      String::from("Rail"),
			icon:       String::from("puzzle"),
			fullscreen: false,
		});
		assert!(!super::types(&app, tv), "a block's margin takes no typing");
		let ui = &mut app.ui;
		let field = ui!(ui, tv => <input/>).root;
		assert!(super::types(&app, field), "a block's field types");
	}

	/// A surface's field (`.sf-input`: omp's `/btw` follow-up) focused while
	/// typing is engaged counts as typing, as a pane's input does.
	#[test]
	fn a_surface_field_counts_as_typing() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(390.0, 844.0, 1.0);
		phone::Script::Phone(None)
			.run(&mut app)
			.expect("the phone client");
		let body = app.ui.body();
		let ui = &mut app.ui;
		let field = ui!(ui, body =>
			<div class="sf-input" role="textbox" tabindex="0"
				style="position:fixed;left:20px;top:200px;width:200px;height:30px;z-index:999"/>
		)
		.root;
		app.render();
		app.phone_ui.softkeys.engaged = true;
		app.ui.focus(field);
		super::sync(&mut app);
		assert!(app.phone_ui.softkeys.typing, "the field types");
		assert!(app.ui.has_class(app.regions.panel, "ph-typing"));
	}
}
