use serde_json::{Value, json};
use stencil_math::Size;
use stencil_term::{
	Config, Kind, Screen, Surface,
	surface::{EpochId, InstanceUid},
};
use stencil_ui::{Document as UiDocument, EditCommand, Tag, css::Property};

use super::{
	Chat, ChatWidth, DESIGN_FONT, EditOp, Env, FIT_SIGHT_READS, Hosts, Intro, Place, Settled,
	TAB_WIDTH, Tags, View, isolating, list_at_caret, spacing,
};

struct Keyboard {
	ui:     UiDocument,
	view:   View,
	screen: Screen,
	seq:    u64,
}

impl Keyboard {
	fn new() -> Self {
		let mut ui = UiDocument::new();
		let host = ui.body();
		let view = View::mount(&mut ui, Hosts { main: host, dock: host, layer: host });
		let mut screen = Screen::with_config(80, 24, Config { surfaces: true, ..Config::default() });
		screen.feed(b"\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"inline\"}\x1b\\");
		Self { ui, view, screen, seq: 0 }
	}

	fn surface(&self) -> &Surface {
		self.screen.surfaces().live().unwrap()
	}

	fn frame(&mut self, ops: Value) {
		self.seq += 1;
		let frame = json!({"sf":"s1", "s":self.seq, "ops":ops});
		self
			.screen
			.feed(format!("\x1b_tsp;f;{frame}\x1b\\").as_bytes());
		let env = Env {
			surfaces:          self.screen.surfaces(),
			dark:              false,
			reduce_motion:     false,
			font:              DESIGN_FONT,
			ui_font:           DESIGN_FONT,
			cell:              Size::new(8.0, 17.0),
			advance:           8.0,
			now:               self.ui.now,
			visible:           true,
			sized_headings:    false,
			theme_markdown:    false,
			split_diffs:       false,
			tab_width:         TAB_WIDTH,
			fold_work:         false,
			expand_thoughts:   false,
			thought_lines:     1,
			wrap_code:         false,
			chat:              Chat::default(),
			focused:           true,
			fold_unfocused:    false,
			window_focused:    true,
			phone:             false,
			compact:           false,
			caption:           Default::default(),
			place:             Place::default(),
			dir:               "",
			tags:              Tags::default(),
			chat_width:        ChatWidth::default(),
			intro:             Intro::default(),
			settings_window:   false,
			native_editing:    true,
			markdown_composer: false,
			plain_links:       false,
			run_code:          false,
			native_output:     true,
			images:            None,
			images_version:    0,
			attach:            false,
			draft_editor:      false,
			web:               None,
		};
		self
			.view
			.sync(&mut self.ui, env.surfaces.live().unwrap(), &env);
		assert!(self.view.crash_why().is_none(), "{:?}", self.view.crash_why());
	}
}

#[test]
fn keyboard_lists_follow_kind_replacement_removal_and_remount() {
	let mut pane = Keyboard::new();
	let all = EditOp::Command(EditCommand::SelectAll);
	let list = |p: &Keyboard| list_at_caret(&p.ui, &p.view.st.borrow());
	pane.frame(json!([["add", "layer", "s1", null, {"id":"layer", "k":"col", "c":[
		{"id":"menu", "k":"picker", "p":{"query":"abc", "cursor":3, "items":[]}}
	]}]]));
	assert!(pane.view.accepts(&pane.ui, all));
	assert!(!list(&pane));

	pane.frame(json!([["set", "menu", {"modal":false}]]));
	assert!(!pane.view.accepts(&pane.ui, all));
	assert!(list(&pane));

	pane.frame(json!([
		["del", "menu"],
		["add", "menu", "layer", null, {"id":"menu", "k":"overlay", "p":{"anchor":{"caret":"ed"}}}]
	]));
	assert!(list(&pane));
	assert!(
		pane
			.view
			.st
			.borrow()
			.nodes
			.of_kind(Kind::Picker)
			.next()
			.is_none()
	);
	pane.frame(json!([["del", "menu"]]));
	assert!(!list(&pane));

	pane.frame(json!([
		["add", "menu", "layer", null, {"id":"menu", "k":"picker", "p":{"modal":false}}],
		["add", "hint", "layer", null, {"id":"hint", "k":"overlay", "p":{"anchor":{"caret":"ed"}}}]
	]));
	// A replacement can also arrive under an occupied id without a separate
	// unmount.
	{
		let mut st = pane.view.st.borrow_mut();
		let hint = st.nodes.remove("hint").unwrap();
		st.nodes.insert("menu".to_owned(), hint);
		assert!(st.nodes.of_kind(Kind::Picker).next().is_none());
		assert!(list_at_caret(&pane.ui, &st));
	}
	pane.view.reload.set(true);
	pane.view.isolated(&mut pane.ui, |_, _| ()).unwrap();
	assert!(!list(&pane), "remount must forget the old surface's lists");
}

#[test]
fn leaving_an_agent_tracks_actionable_exits_and_layer_changes() {
	let mut pane = Keyboard::new();
	let leaves = |p: &Keyboard| p.view.leaves_agent(&p.ui, p.surface());
	pane.frame(json!([
		["add", "dock", "s1", null, {"id":"dock", "k":"col", "c":[
			{"id":"col", "k":"col", "p":{"composerPart":"composer"}, "c":[
				{"id":"crumb", "k":"text", "p":{"composerPart":"crumb", "actions":{"click":"up"}}},
				{"id":"exit", "k":"row", "p":{"composerPart":"exit"}},
				{"id":"ed", "k":"editor", "p":{"text":""}}
			]}
		]}],
		["focus", "ed"]
	]));
	assert!(!leaves(&pane), "a crumb without a clickable exit is not a way back");
	pane.frame(json!([["set", "exit", {"actions":{"click":"root"}}]]));
	assert!(
		pane
			.view
			.st
			.borrow()
			.composer
			.has_ancestors(pane.surface().doc())
	);
	assert!(leaves(&pane));
	pane.frame(json!([["add", "layer", "s1", null, {"id":"layer", "k":"col", "c":[
		{"id":"notice", "k":"toast", "p":{"text":"Saved"}}
	]}]]));
	assert!(leaves(&pane), "a toast does not take Escape");
	pane.frame(json!([["add", "sheet", "layer", null, {"id":"sheet", "k":"col"}]]));
	assert!(!leaves(&pane));
	pane.frame(json!([["del", "sheet"]]));
	assert!(leaves(&pane));
	pane.frame(json!([["set", "exit", {"actions":null}]]));
	assert!(!leaves(&pane), "removing the click invalidates the cached exit");
	pane.frame(json!([["set", "exit", {"actions":{"click":"root"}}]]));
	assert!(leaves(&pane));
	pane.frame(json!([["del", "exit"]]));
	assert!(!leaves(&pane), "removing the exit invalidates its ancestors' stamp");
}

#[test]
fn a_settled_fit_holds_while_only_another_part_of_the_window_lays_out() {
	let mut ui = UiDocument::new();
	let body = ui.body();
	let [main, dock, layer, other] = [(); 4].map(|()| {
		let el = ui.create(Tag::Div);
		ui.append(body, el);
		el
	});
	let regions = [main, dock, layer];
	let grow = |ui: &mut UiDocument, parent| {
		let el = ui.create(Tag::Div);
		ui.style(el).set(Property::Height, 10.0);
		ui.append(parent, el);
		ui.update(ui.now);
	};
	ui.update(ui.now);
	let epoch = EpochId::new(InstanceUid::fresh(), 7);
	let settled = Settled::of(&ui, regions, epoch);
	grow(&mut ui, other);
	let elsewhere = Settled::of(&ui, regions, epoch);
	assert_ne!(elsewhere.generation, settled.generation, "the document did change");
	assert_ne!(elsewhere.placement, settled.placement);
	assert_eq!((elsewhere.layout, elsewhere.sight), (settled.layout, settled.sight));
	grow(&mut ui, dock);
	assert_ne!(Settled::of(&ui, regions, epoch).layout, settled.layout, "a region grew");
}

#[test]
fn a_paint_animation_keeps_settled_fit_without_reading_visibility() {
	let mut ui = UiDocument::new();
	#[expect(
		clippy::literal_string_with_formatting_args,
		reason = "CSS braces, not a format string"
	)]
	let css = "html,body{margin:0}.port{overflow:hidden;height:40px}
		.sf-main{height:80px}.pulse{animation:pulse 1s linear infinite}
		@keyframes pulse{from{background-color:#000}to{background-color:#fff}}";
	assert!(ui.add_sheet("fit.css", css).is_empty());
	let body = ui.body();
	let host = ui.create(Tag::Div);
	ui.add_class(host, "port");
	ui.append(body, host);
	let pulse = ui.create(Tag::Div);
	ui.add_class(pulse, "pulse");
	ui.append(body, pulse);
	let view = View::mount(&mut ui, Hosts { main: host, dock: host, layer: host });
	ui.update(0.0);
	ui.update(16.0);
	let mut st = view.st.borrow_mut();
	st.transcript.spacing = spacing(&ui, st.regions[0]);
	let epoch = EpochId::new(InstanceUid::fresh(), 7);
	st.scrolling.scrolled = Some((epoch.instance(), 0));
	let settled = Settled::of(&ui, st.regions, epoch);
	st.fit.settled = Some(settled);
	FIT_SIGHT_READS.with(|n| n.set(0));

	ui.update(32.0);
	assert_ne!(ui.generation(), settled.generation, "the animation changed the document");
	assert_eq!(ui.placement_epoch(), settled.placement);
	assert!(st.ui_idle(&ui, &settled));
	assert_eq!(st.fit.settled, Some(settled));
	assert_eq!(FIT_SIGHT_READS.with(|n| n.get()), 0);

	ui.set_scroll(host, 0.0, 10.0);
	ui.update(ui.now);
	assert_ne!(ui.placement_epoch(), settled.placement);
	assert!(!st.still(&ui, &settled), "scrolling exposes a different slice");
	assert_eq!(FIT_SIGHT_READS.with(|n| n.get()), 3);
}

#[test]
fn a_panic_drawing_a_view_leaves_a_crashed_page_in_its_hosts_alone() {
	let mut ui = UiDocument::new();
	let body = ui.body();
	let [main, dock, layer] = [(); 3].map(|()| {
		let el = ui.create(Tag::Div);
		ui.append(body, el);
		el
	});
	let mut view = View::mount(&mut ui, Hosts { main, dock, layer });
	let before = view.st.borrow().regions;
	let failed = view.isolated(&mut ui, |_, _| -> u8 { panic!("drawing went wrong") });
	assert_eq!(failed, Err(true), "the failure is a change the host lays out");
	assert!(!isolating(), "the depth unwinds with the panic");
	let after = view.st.borrow().regions;
	assert!(before.iter().all(|&el| ui.parent(el).is_none()), "the half-drawn regions go");
	assert_eq!(after.map(|el| ui.parent(el)), [Some(main), Some(dock), Some(layer)]);
	let shown = ui.text_content(after[0]);
	assert!(shown.contains("drawing went wrong"), "the crashed page names the panic: {shown}");
	assert_eq!(view.isolated(&mut ui, |_, _| unreachable!()), Err::<(), _>(true));
	assert_eq!(view.isolated(&mut ui, |_, _| unreachable!()), Err::<(), _>(false));
	assert_eq!(ui.text_content(view.st.borrow().regions[0]), shown, "the crashed page stays");

	view.reload.set(true);
	let failed = view.isolated(&mut ui, |_, _| -> () { panic!("failed again on reload") });
	assert_eq!(failed, Err(true), "a fresh draw can fail through the same boundary");
	let shown = ui.text_content(view.st.borrow().regions[0]);
	assert!(shown.contains("failed again on reload"), "Reload does not suppress a fresh panic");
}
