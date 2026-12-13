use stencil_kit::Select;
use stencil_ui::{InputEvent, Key, Modifiers, Pointer, PointerButton};

use super::*;
use crate::{session::Session, settings::Settings};

/// A frame at `t` ms, as a window draws it; whether it asks for another.
fn frame_at(app: &mut Tern, t: f64) -> bool {
	let ticked = stencil_window::Doc::tick(app, t);
	stencil_window::update(app, t) || ticked
}

/// Whether pane view `root` holds a transcript still filling in
/// ([`stencil_surface::View::pace`]: `.sf-filling`).
fn filling(ui: &stencil_ui::Document, root: NodeId) -> bool {
	ui.has_class(root, "sf-filling") || ui.children(root).iter().any(|&c| filling(ui, c))
}

/// Shows, for the first time, a tab whose pane holds a resumed omp
/// transcript it never showed (as one the session daemon kept across a
/// restart), after the window idled 2 s resting, or with the user's
/// input held (`rest`). Returns whether its transcript was still filling
/// in on the frame that showed it, and the frames the last second of the
/// idling asked for.
fn first_show(rest: bool) -> (bool, usize) {
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
	app.session.set_wake(stencil_thread::Wake::Noop);
	app.ui.set_viewport(1440.0, 900.0, 1.0);
	app.session.new_tab();
	// A long omp transcript, left open: the recording ends closing its surface.
	let recording = std::fs::read_to_string("goldens/fixtures/omp-scrollback.jsonl").unwrap();
	let open = recording
		.lines()
		.filter(|line| !line.contains(r#""verb":"x""#))
		.collect::<Vec<_>>()
		.join("\n");
	let bytes = super::super::surface::recorded(&open);
	let pane = app.session.focus_id().expect("a pane");
	app.session
		.pane_mut(pane)
		.and_then(|p| p.term.as_mut())
		.expect("a terminal")
		.screen_mut()
		.feed(&bytes);
	app.session.select_tab(0);
	app.render();
	let policy = app.ui.frame_policy();
	app.ui
		.set_frame_policy(stencil_ui::anim::FramePolicy { interacting: !rest, ..policy });
	let mut t = 0.0;
	let mut asked = 0;
	for n in 0..240 {
		t += 8.33;
		asked += usize::from(frame_at(&mut app, t) && n >= 120);
	}
	app.ui
		.set_frame_policy(stencil_ui::anim::FramePolicy { interacting: false, ..policy });
	app.session.select_tab(1);
	app.render();
	frame_at(&mut app, t + 8.33);
	let root = app.stage.pane_root(pane).expect("its view");
	(filling(&app.ui, root), asked)
}

/// A tab never shown since its panes mounted warms up while the window
/// rests, then asks for no frames, and shows its transcript whole on the
/// frame that shows it. Shown before it warmed up (input held), the
/// transcript fills in over the next frames instead of holding that one.
#[test]
fn a_tab_never_shown_warms_up_while_the_window_rests() {
	let (cold, _) = first_show(false);
	let (warmed, asked) = first_show(true);
	assert!(cold, "shown cold, the transcript fills in");
	assert!(!warmed, "warmed up, the transcript shows whole at once");
	assert_eq!(asked, 0, "frames asked for at rest once warm");
}

/// Delivers the Focus/Blur events focus moves queued, then the frame's
/// deferred hooks, as a frame does.
fn deliver(app: &mut Tern) {
	app.ui.dispatch_pending();
	app.drain_deferred();
}

/// A window with the native canvas Lua `code` opens (run as Carly), drawn,
/// and that canvas's pane.
#[cfg(desktop)]
fn canvas(code: &str) -> (Tern, u64) {
	use stencil_plugins::catalog::CANVAS;

	use crate::view::carly::{lua, tools::Outcome};

	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
	app.session.set_wake(stencil_thread::Wake::Noop);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	let call = stencil_carly::Call {
		id:     String::from("canvas"),
		name:   String::from("lua"),
		origin: stencil_carly::Origin::User,
		args:   serde_json::json!({ "code": code }),
	};
	let mut outcome = lua::run(&mut app, &call);
	// A hang guard: a loaded run can take seconds.
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
	loop {
		assert!(std::time::Instant::now() < deadline, "canvas Lua call settles");
		match outcome {
			Outcome::Now(answer) => {
				assert!(!answer.error, "{}", answer.text);
				break;
			},
			Outcome::Wait(mut pending) => {
				app.poll();
				if let Some(answer) = pending.step(&mut app, std::time::Instant::now()) {
					assert!(!answer.error, "{}", answer.text);
					break;
				}
				outcome = Outcome::Wait(pending);
				std::thread::sleep(std::time::Duration::from_millis(1));
			},
		}
	}
	let pane = app
		.session
		.panes
		.iter()
		.find(|p| p.plugin.as_ref().is_some_and(|p| p.kind == CANVAS))
		.expect("Lua opened a native canvas")
		.id;
	app.poll();
	app.poll();
	app.render();
	app.ui.update(0.0);
	fit(&mut app);
	app.ui.update(1000.0);
	deliver(&mut app);
	(app, pane)
}

#[cfg(desktop)]
#[test]
fn canvas_actions_are_delivered_without_a_layout_pass() {
	let (mut app, pane) = canvas(
		r#"
			return cx.canvas:open {
				title = "CI", about = "Retry checks CI status.",
				view = tern.ui.node("badge", {text = "Retry", actions = {click = "retry"}}),
			}
		"#,
	);
	assert_eq!(
		crate::plugins::cx::canvas::metadata(&app.session, pane)
			.expect("native replica has metadata")
			.owner,
		"carly",
	);
	let badge = app
		.ui
		.query_all("[data-surface='plugin.tern.canvas'] .sf-badge")
		.unwrap()[0];
	let r = app.ui.rect(badge).raw();
	let c = r.center();
	let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
	app.ui
		.handle_input(InputEvent::PointerMove { x: c.x, y: c.y, pointer, mods });
	app.drain_deferred();
	app.ui.dispatch_pending();
	stencil_window::Doc::tick(&mut app, 1000.0);
	app.ui.update(1000.0);
	stencil_window::Doc::fit(&mut app, 1000.0);
	app.ui.update(1000.0);
	app.ui.handle_input(InputEvent::PointerDown {
		x: c.x,
		y: c.y,
		button,
		clicks: 1,
		pointer,
		mods,
	});
	app.drain_deferred();
	app.ui.dispatch_pending();
	app.ui
		.handle_input(InputEvent::PointerUp { x: c.x, y: c.y, button, pointer, mods });
	app.drain_deferred();
	deliver(&mut app);
	// Only the input-frame update follows: no later tick or terminal wake.
	stencil_window::update(&mut app, 1000.0);
	let action = app
		.carly
		.last
		.as_ref()
		.expect("the Action fallback was queued");
	assert!(action.text.contains("[canvas action]"));
	assert!(action.text.contains("Retry checks CI status."));
}

/// A canvas opened as a glimpse takes the keys, and Esc closes it, as its
/// footer says and as it closes a file glimpse.
#[cfg(desktop)]
#[test]
fn escape_closes_a_canvas_glimpse() {
	let (mut app, pane) = canvas(
		r#"
			return cx.canvas:open {
				title = "Test", how = "glimpse",
				view = tern.ui.node("badge", {text = "Retry"}),
			}
		"#,
	);
	app.render();
	deliver(&mut app);
	assert_eq!(app.session.glimpse().map(|g| g.pane), Some(pane), "the canvas is a glimpse");
	assert_eq!(app.session.focus_id(), Some(pane), "the glimpse has the keys");
	let owner = app.session.glimpse().expect("glimpse").owner;
	let Tern { ui, stage, .. } = &mut app;
	assert!(stage.grid(ui, pane).is_some_and(|g| g.focused(ui)), "its grid reads the keys");
	assert!(
		stage.grid(ui, owner).is_some_and(|g| !g.focused(ui)),
		"the pane behind reads none, so Esc cannot reach its program"
	);
	app.ui.handle_input(InputEvent::KeyDown {
		key:      Key::Escape,
		mods:     Modifiers::default(),
		repeat:   false,
		physical: Default::default(),
	});
	app.drain_deferred();
	deliver(&mut app);
	assert!(app.session.glimpse().is_none(), "Esc closed the glimpse");
	assert_eq!(app.session.focus_id(), Some(owner), "the keys went back to the pane behind");
}

#[test]
fn a_sync_leaves_the_keys_in_an_open_popover() {
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
	app.session.set_wake(stencil_thread::Wake::Noop);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	let pane = app.session.focus_id().expect("the first tab's pane");
	let Tern { ui, stage, .. } = &mut app;
	assert!(stage.grid(ui, pane).is_some_and(|g| g.focused(ui)), "the grid takes the keys");

	// A select's options open under `<body>`, outside every pane; a sync
	// (pane output re-renders the stage) must not take the keys back,
	// which would close them.
	let body = app.ui.body();
	let select = Select::<u8>::default()
		.option(0, "Code")
		.option(1, "Markdown")
		.value(0)
		.mount_in(&mut app.ui, body);
	app.ui.focus(select.root());
	select.open(&mut app.ui);
	deliver(&mut app);
	app.render();
	deliver(&mut app);
	assert!(select.is_open(&app.ui), "the options stay open");
}

#[test]
fn a_crashed_pane_gives_its_runner_the_keys() {
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
	app.session.set_wake(stencil_thread::Wake::Noop);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	let pane = app.session.focus_id().expect("the first tab's pane");
	crash_pane(&mut app, pane, "test drawing failure").expect("the pane crashes");
	let runner = app.ui.query_all(".sf-dino").expect("parses")[0];
	// Pane output re-renders the stage: the keys stay with the runner
	// rather than going back to the covered grid.
	app.render();
	deliver(&mut app);
	assert_eq!(app.ui.focused(), Some(runner), "the runner has the keys");
	app.ui.handle_input(InputEvent::KeyDown {
		key:      Key::Space,
		mods:     Modifiers::default(),
		repeat:   false,
		physical: Default::default(),
	});
	app.drain_deferred();
	app.ui.dispatch_pending();
	let Tern { ui, stage, .. } = &mut app;
	let cover = stage.panes.iter_mut().find_map(|v| v.crash.as_mut());
	let now = ui.now;
	assert!(cover.expect("the cover").view.tick(ui, now).is_some(), "Space starts the run");
}

#[test]
fn a_render_while_new_tab_is_pressed_keeps_the_new_tab() {
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
	app.session.set_wake(stencil_thread::Wake::Noop);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	app.ui.update(0.0);
	deliver(&mut app);
	let add = app.ui.query_all(".tb-add").expect("parses")[0];
	let r = app.ui.rect(add).raw();
	let c = r.center();
	let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());

	// The press focuses ＋; pane output re-renders before the release (a
	// wake: no frame delivers its events), handing the keys back to the
	// first tab's grid; the click then opens a tab whose grid takes them.
	let press = InputEvent::PointerDown { x: c.x, y: c.y, button, clicks: 1, pointer, mods };
	app.ui.handle_input(press);
	app.drain_deferred();
	deliver(&mut app);
	app.render();
	app.ui
		.handle_input(InputEvent::PointerUp { x: c.x, y: c.y, button, pointer, mods });
	app.drain_deferred();
	deliver(&mut app);
	assert_eq!(app.session.nav.active, 1, "the new tab shows");
	let pane = app.session.focus_id().expect("the new tab's pane");
	let Tern { ui, stage, .. } = &mut app;
	assert!(stage.grid(ui, pane).is_some_and(|g| g.focused(ui)), "its grid has the keys");
	// The first tab's stale Focus took nothing back: no refocus queued the
	// next one, the two tabs trading focus every frame.
	assert!(!app.ui.dispatch_pending(), "focus settled");
}

/// Of two stacked panes only the lower one reaches the stage's foot
/// (`.foot`): the dock layout runs that pane's wash on down under the dock,
/// which a pane ending at a divider would paint over the pane below it.
#[test]
fn only_a_pane_at_the_stages_foot_is_marked_so() {
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
	app.session.set_wake(stencil_thread::Wake::Noop);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	app.session.split(crate::layout::Axis::Column);
	app.render();
	app.ui.update(0.0);
	let mut panes = app
		.ui
		.query_all(".tn-stage > .tn-pane:not(.off)")
		.expect("parses");
	panes.sort_by(|&a, &b| app.ui.rect(a).raw().y.total_cmp(&app.ui.rect(b).raw().y));
	let at_foot: Vec<bool> = panes
		.iter()
		.map(|&pane| app.ui.has_class(pane, "foot"))
		.collect();
	assert_eq!(at_foot, [false, true]);
}
