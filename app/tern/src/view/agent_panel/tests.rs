use std::{rc::Rc, sync::Arc};

use parking_lot::Mutex;
use serde_json::json;
use stencil_window::system::AppPhase;

use super::*;
use crate::{
	plugins::ops::agents,
	session::{
		orchestration::api::{self, By, ChatRef, Start, State},
		tests::{Heard, heard},
	},
	settings::{AgentPlacement, Layout, Settings, TabOrientation},
	view::{notices, phone_sheet, standing::Group},
};

type Log = Arc<Mutex<Vec<u8>>>;

fn click(app: &mut Tern, selector: &str) {
	app.ui.update(app.ui.now + 16.0);
	let node = app.ui.query_all(selector).expect("selector")[0];
	assert!(app.ui.click(node), "click failed on {selector}");
	app.drain_deferred();
}

fn press(app: &mut Tern, key: Key) {
	app.ui.update(app.ui.now + 16.0);
	app.ui.handle_input(stencil_ui::InputEvent::KeyDown {
		key,
		mods: stencil_ui::Modifiers::default(),
		repeat: false,
		physical: Default::default(),
	});
	app.drain_deferred();
}

fn attr_str(app: &Tern, node: NodeId, name: &str) -> Option<String> {
	app.ui
		.attr(node, name)
		.and_then(|v| v.text())
		.map(std::borrow::Cow::into_owned)
}

fn text_of(app: &Tern, node: NodeId) -> String {
	app.ui.text_content(node)
}

fn assert_roving_aria(app: &Tern) -> NodeId {
	let focused = app.ui.focused().expect("a treeitem is focused");
	assert_eq!(attr_str(app, focused, "role").as_deref(), Some("treeitem"));
	let items = app
		.ui
		.query_all("#tn-agents .ap-list [role='treeitem']")
		.expect("treeitems");
	assert!(!items.is_empty());
	for node in items {
		let on = node == focused;
		assert_eq!(
			attr_str(app, node, "aria-selected").as_deref(),
			Some(if on { "true" } else { "false" }),
			"aria-selected matches focused treeitem"
		);
		assert_eq!(
			attr_str(app, node, "tabindex").as_deref(),
			Some(if on { "0" } else { "-1" }),
			"roving tabindex matches focused treeitem"
		);
	}
	focused
}

/// Unfolds everything in the open navigator, which starts folded to the
/// machines.
fn unfold(app: &mut Tern) {
	while let Some(folder) = app
		.agent_panel
		.items
		.iter()
		.filter(|item| !item.open)
		.find_map(|item| item.folder.clone())
	{
		act(app, Action::Fold(folder));
	}
}

/// Opens the navigator unfolded, with the keys on the chat in use.
fn open_unfolded(app: &mut Tern) {
	if !app.agent_panel.open {
		Command::Agents.run(app);
	}
	unfold(app);
	app.agent_panel.active = None;
	app.agent_panel.focus_list = true;
	app.render();
}

fn add_chat(s: &mut Session, id: u64, sendable: bool) -> Log {
	let buf = Arc::new(Mutex::new(Vec::new()));
	s.pane_mut(id).unwrap().term =
		Some(crate::view::surface::omp_chat(json!({"sendable": sendable}), Heard(buf.clone())));
	buf
}

fn feed_frame(s: &mut Session, id: u64, ops: serde_json::Value) {
	let (sf, seq) = {
		let surface = agents::chat(s.pane(id).unwrap()).expect("chat surface");
		(surface.id().to_owned(), surface.seq() + 1)
	};
	let body = json!({"sf": sf, "s": seq, "ops": ops});
	let term = s.pane_mut(id).unwrap().term.as_mut().expect("terminal");
	term
		.screen_mut()
		.feed(format!("\x1b_tsp;f;{body}\x1b\\").as_bytes());
}

fn pointer(app: &mut Tern, kind: &str, x: f32, clicks: u32) {
	use stencil_ui::{InputEvent, Pointer, PointerButton};
	let (y, button, pointer) = (400.0, PointerButton::Primary, Pointer::MOUSE);
	let mods = stencil_ui::Modifiers::default();
	app.ui.handle_input(match kind {
		"down" => InputEvent::PointerDown { x, y, button, clicks, pointer, mods },
		"move" => InputEvent::PointerMove { x, y, pointer, mods },
		_ => InputEvent::PointerUp { x, y, button, pointer, mods },
	});
	app.drain_deferred();
	app.ui.update(app.ui.now + 16.0);
}

#[test]
fn the_sidebar_and_stage_reverse_together_and_a_leaving_sidebar_releases_hits() {
	let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp/project"), true));
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	app.ui.update(0.0);
	let panel = app.ui.get_element_by_id("tn-agents").unwrap();
	let stage = app.stage.root();
	let start = app.ui.rect(stage).raw().x;
	let edge = |app: &mut Tern| {
		let right = app.ui.rect(panel).raw().right();
		let moved = app.ui.rect(stage).raw().x - start;
		assert!((right - moved).abs() < 1.0, "sidebar {right}, stage moved {moved}");
		right
	};
	toggle(&mut app);
	app.ui.update(0.0);
	app.ui.update(110.0);
	let opening = edge(&mut app);
	assert!(opening > 0.0 && opening < app.ui.rect(panel).raw().w);
	toggle(&mut app);
	assert!((edge(&mut app) - opening).abs() < 1.0);
	app.ui.update(150.0);
	let closing = edge(&mut app);
	assert!(closing > 0.0 && closing < opening);
	let hit = app.ui.hit_test(closing / 2.0, 200.0);
	assert!(!hit.is_some_and(|node| is_descendant(&app.ui, node, panel)));
	toggle(&mut app);
	assert!((edge(&mut app) - closing).abs() < 1.0);
	app.ui.update(800.0);
	app.ui.run_callbacks();
	assert!((edge(&mut app) - app.ui.rect(panel).raw().w).abs() < 1.0);
	assert!(
		app.ui
			.hit_test(100.0, 200.0)
			.is_some_and(|n| is_descendant(&app.ui, n, panel))
	);
	close(&mut app);
	app.ui.update(800.0);
	app.ui.update(1400.0);
	app.ui.run_callbacks();
	assert!((app.ui.rect(stage).raw().x - start).abs() < 1.0);
	assert!(!app.ui.rendered(panel));
}

#[test]
fn dragging_the_edge_sizes_the_sidebar_and_a_double_click_brings_its_width_back() {
	let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp/project"), true));
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	app.ui.update(0.0);
	toggle(&mut app);
	app.ui.update(0.0);
	app.ui.update(190.0);
	let panel = app.ui.get_element_by_id("tn-agents").unwrap();
	let width = |app: &mut Tern| app.ui.rect(panel).raw().w;
	let normal = width(&mut app);
	let edge = app.ui.rect(panel).raw().right();
	assert!(edge < normal, "catch the edge as the sidebar opens");
	pointer(&mut app, "down", edge, 1);
	pointer(&mut app, "move", normal + 80.0, 1);
	assert!((app.ui.rect(panel).raw().right() - normal - 80.0).abs() < 1.5);
	pointer(&mut app, "up", normal + 80.0, 1);
	let wide = width(&mut app);
	assert!((wide - normal - 80.0).abs() < 1.5, "{wide} from {normal}");
	assert!(app.session.settings.agents_width.is_some());

	// A narrower window narrows it, and gives it back.
	app.ui.set_viewport(720.0, 800.0, 1.0);
	app.ui.update(app.ui.now + 16.0);
	assert!((width(&mut app) - 720.0 * 0.42).abs() < 1.5, "{}", width(&mut app));
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.ui.update(app.ui.now + 16.0);
	assert!((width(&mut app) - wide).abs() < 1.5);
	pointer(&mut app, "down", wide, 2);
	pointer(&mut app, "up", wide, 2);
	assert_eq!(app.session.settings.agents_width, None);
	assert!((width(&mut app) - normal).abs() < 1.5);
}

#[test]
fn the_sidebar_takes_the_side_tabs_place_and_stands_beside_rails_column() {
	let open = |layout, tabs| {
		let settings = Settings { layout, tabs, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp/project"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app.ui.update(0.0);
		let column = app.ui.rect(app.regions.sidebar).raw();
		toggle(&mut app);
		app.ui.update(16.0);
		app.ui.update(1200.0);
		let panel = app.ui.get_element_by_id("tn-agents").unwrap();
		(app.ui.rect(panel).raw(), column)
	};
	for layout in Layout::ALL {
		let (panel, column) = open(layout, TabOrientation::Vertical);
		assert!(panel.x.abs() < 1.0 && column.w > 200.0, "{layout:?}: {panel:?} in {column:?}");
		assert!((panel.w - column.w).abs() < 8.0, "{layout:?}: {panel:?} in {column:?}");
	}
	let (panel, _) = open(Layout::Rail, TabOrientation::Horizontal);
	assert!(panel.x > 200.0 && panel.w > 200.0, "{panel:?}");
}

/// A step of the drag costs the chrome's styles, not those of every node in
/// every open chat, as the side tabs' edge does (`view::sidebar`).
#[test]
fn dragging_the_edge_moves_the_panes_without_restyling_their_contents() {
	let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp/project"), true));
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	app.ui.update(0.0);
	toggle(&mut app);
	app.ui.update(16.0);
	app.ui.update(1200.0);
	app.ui.run_callbacks();
	let panel = app.ui.get_element_by_id("tn-agents").unwrap();
	let drag_by = |app: &mut Tern, dx: f32| {
		let edge = app.ui.rect(panel).raw().right();
		pointer(app, "down", edge, 1);
		pointer(app, "move", edge + dx, 1);
		pointer(app, "up", edge + dx, 1);
	};
	let styles = |app: &Tern| {
		let nodes = app.ui.query_all(".tn-pane *").unwrap().into_iter();
		nodes
			.map(|node| (node, Rc::clone(&app.ui.node(node).style().computed)))
			.collect::<Vec<_>>()
	};
	// The terminal measures its cells at the first resize.
	drag_by(&mut app, 20.0);
	let before = styles(&app);
	assert!(!before.is_empty(), "a pane is open");
	let x = app.ui.rect(app.stage.root()).raw().x;
	drag_by(&mut app, 60.0);
	let moved = app.ui.rect(app.stage.root()).raw().x - x;
	assert!((moved - 60.0).abs() < 1.5, "the panes moved {moved}px");
	for ((node, old), (same, new)) in before.iter().zip(styles(&app)) {
		assert_eq!(*node, same);
		assert!(Rc::ptr_eq(old, &new), "{node:?} took a new style");
	}
}

#[test]
fn the_agents_button_is_as_large_as_the_bars_others_and_grows_for_a_finger() {
	for layout in [Layout::Tiles, Layout::Studio, Layout::Float] {
		let settings = Settings { layout, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp/project"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		super::super::csd::force(&mut app, stencil_kit::chrome::controls::Controls::Buttons);
		let heights = |app: &mut Tern, tablet: bool| {
			super::super::csd::set_tablet_posture(app, tablet);
			app.ui.update(app.ui.now + 1000.0);
			["#tn-agents-toggle", "#tabbar .tb-add"]
				.map(|sel| app.ui.rect(app.ui.query_all(sel).unwrap()[0]).raw().h)
		};
		let [button, add] = heights(&mut app, false);
		assert!((button - add).abs() < 0.5, "{layout:?}: {button} beside {add}");
		let [button, _] = heights(&mut app, true);
		assert!(button >= 43.9, "{layout:?}: {button}");
	}
}

#[test]
fn a_working_light_rests_while_the_window_is_inactive() {
	let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp/project"), true));
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	toggle(&mut app);
	let panel = app.ui.get_element_by_id("tn-agents").unwrap();
	let light = app.ui.create(stencil_ui::Tag::Span);
	app.ui.add_class(light, "ap-dot");
	app.ui.add_class(light, "working");
	app.ui.append(panel, light);
	let animation = |app: &mut Tern| {
		app.ui.update(app.ui.now + 16.0);
		let style = app.ui.node(light).style();
		style
			.computed
			.get(stencil_ui::css::Property::AnimationName)
			.to_string()
	};
	assert_ne!(animation(&mut app), "none");
	let html = app.ui.root();
	app.ui.add_class(html, "inactive");
	assert_eq!(animation(&mut app), "none");
}

#[test]
fn the_usage_button_lists_the_providers_limits_without_a_usage_widget() {
	let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp/project"), true));
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.widgets.feeds.fixture(stencil_time::clock::now());
	app.render();
	toggle(&mut app);
	let names = |app: &Tern| {
		let rows = app.ui.query_all("#tn-agents .ap-prov-name").unwrap();
		rows
			.into_iter()
			.map(|n| text_of(app, n))
			.collect::<Vec<_>>()
	};
	assert!(names(&app).is_empty());
	click(&mut app, "#ap-usage");
	assert!(names(&app).iter().any(|name| name == "Claude"), "{:?}", names(&app));
	let windows = app.ui.query_all("#tn-agents .ap-win-pct").unwrap();
	assert!(windows.iter().all(|&n| text_of(&app, n).ends_with('%')) && !windows.is_empty());
	click(&mut app, "#ap-usage");
	assert!(names(&app).is_empty());
}

/// Has `pane`'s chat tell in its dock what its session took: the tokens of
/// its turns and their cost.
fn feed_spending(s: &mut Session, pane: u64, tokens: u64, cost: &str) {
	add_chat(s, pane, true);
	feed_frame(
		s,
		pane,
		json!([
			["add", "k.bar/tokens", "k.bar", null, {"id": "k.bar/tokens", "k": "text", "p": {
				"role": "omp.composer.fact", "tokens": tokens, "text": "rounded"
			}}],
			["set", "k.bar/usage", {"text": cost}]
		]),
	);
}

#[test]
fn usage_sums_what_the_chats_spent_and_splits_it_by_folder() {
	let mut s = Session::new(Settings::default(), "/tmp".into(), true);
	let one = chat_in(&mut s, None, "/work/app", "One");
	feed_spending(&mut s, one, 41_000, "$0.42");
	let two = chat_in(&mut s, None, "/work/app", "Two");
	feed_spending(&mut s, two, 1_240_000, "$3.08");
	// Another currency's cost is told on its row and summed with no dollars.
	let three = chat_in(&mut s, None, "/work/site", "Three");
	feed_spending(&mut s, three, 9_000, "€1.00");
	// A chat that tells nothing still counts as one.
	chat_in(&mut s, None, "/work/docs", "Quiet");
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.widgets.feeds.fixture(stencil_time::clock::now());
	open_unfolded(&mut app);
	let texts = |app: &Tern, selector: &str| {
		let nodes = app.ui.query_all(selector).unwrap();
		nodes
			.into_iter()
			.map(|n| text_of(app, n))
			.collect::<Vec<_>>()
	};
	assert!(texts(&app, "#tn-agents .ap-spend-total").is_empty());
	click(&mut app, "#ap-usage");
	let total = format!(
		"{} · {} · $3.50",
		tr!("stage.agent_panel.chats", count = 4),
		tr!("stage.agent_panel.tokens", count = "1.3M")
	);
	assert_eq!(texts(&app, "#tn-agents .ap-spend-total"), [total.as_str()]);
	// The folder that told nothing has no line.
	assert_eq!(texts(&app, "#tn-agents .ap-spend-row"), ["app1.3M$3.50", "site9K"]);
	let told = texts(&app, "#tn-agents .ap-meta");
	assert_eq!(told, ["41K · $0.42", "1.2M · $3.08", "9K · €1.00", ""]);
	// The providers' limits stay under it.
	assert!(!texts(&app, "#tn-agents .ap-prov-name").is_empty());

	// A search narrows the rows, not what was spent.
	let field = app.agent_panel.field.unwrap();
	field.set_value(&mut app.ui, "three");
	app.render();
	assert_eq!(rows(&app).len(), 2, "{:?}", rows(&app));
	assert_eq!(texts(&app, "#tn-agents .ap-spend-total"), [total.as_str()]);

	click(&mut app, "#ap-usage");
	assert!(texts(&app, "#tn-agents .ap-spend-total").is_empty());
}

#[test]
fn one_folders_chats_are_summed_once_and_again_as_they_work() {
	let mut s = Session::new(Settings::default(), "/tmp".into(), true);
	let one = chat_in(&mut s, None, "/work/app", "One");
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	open_unfolded(&mut app);
	click(&mut app, "#ap-usage");
	let count = |app: &Tern, selector: &str| app.ui.query_all(selector).unwrap().len();
	assert_eq!(count(&app, "#tn-agents .ap-spend"), 0, "no chat told a figure");

	// It moves as the chat works, with no click.
	feed_spending(&mut app.session, one, 2_000, "$0.05");
	redraw(&mut app);
	let total = app.ui.query_all("#tn-agents .ap-spend-total").unwrap();
	let total: Vec<_> = total.into_iter().map(|n| text_of(&app, n)).collect();
	assert!(matches!(&total[..], [told] if told.ends_with("$0.05")), "{total:?}");
	assert_eq!(count(&app, "#tn-agents .ap-spend-row"), 0, "the one folder is the total");
}

#[test]
fn a_chosen_light_color_replaces_the_themes_until_it_is_cleared() {
	let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp/project"), true));
	app.render();
	let color = |app: &mut Tern| {
		app.ui.update(app.ui.now + 16.0);
		app.ui
			.node(app.ui.root())
			.style()
			.computed
			.var_color("--ag-working")
	};
	let own = color(&mut app);
	let colors = &mut app.session.settings.agents.light_colors;
	colors.insert("working".into(), "#FF8800".into());
	colors.insert("done".into(), "not a color".into());
	app.render();
	let chosen = color(&mut app);
	assert_ne!(chosen, own);
	assert!(chosen.is_some());
	app.session.settings.agents.light_colors.clear();
	app.render();
	assert_eq!(color(&mut app), own);
}

fn feed_prompt(s: &mut Session, id: u64, node: &str, text: &str) {
	feed_frame(
		s,
		id,
		json!([
			["add", node, "main", null, {
				"id": node, "k": "card", "p": {"role": "omp.user"},
				"c": [{"id": format!("{node}.t"), "k": "text", "p": {"text": text}}]
			}]
		]),
	);
}

fn feed_reply(s: &mut Session, id: u64, node: &str, text: &str) {
	feed_frame(
		s,
		id,
		json!([
			["add", node, "main", null, {
				"id": node, "k": "card", "p": {"role": "omp.assistant"},
				"c": [{"id": format!("{node}.a"), "k": "md", "p": {"text": text}}]
			}]
		]),
	);
}

fn feed_status(s: &mut Session, id: u64, state: &str) {
	let term = s.pane_mut(id).unwrap().term.as_mut().expect("terminal");
	term
		.screen_mut()
		.feed(format!("\x1b]7501;state={state}:app=omp\x07").as_bytes());
}

fn feed_permission(
	s: &mut Session,
	pane: u64,
	node: &str,
	question: &str,
	buttons: &[(&str, &str)],
) {
	feed_request(s, pane, node, (question, "", true), buttons);
}

/// Has `pane`'s agent ask to be allowed `detail` under the title `question`,
/// `complete` or not.
fn feed_request(
	s: &mut Session,
	pane: u64,
	node: &str,
	(question, detail, complete): (&str, &str, bool),
	buttons: &[(&str, &str)],
) {
	let buttons: Vec<_> = buttons
		.iter()
		.map(|(key, label)| {
			let id = format!("{node}.actions.{key}");
			json!({"id": id, "k": "row", "p": {"role": "omp.btn"}, "c": [
				{"id": format!("{id}.label"), "k": "text", "p": {"text": label}}
			]})
		})
		.collect();
	feed_frame(
		s,
		pane,
		json!([["add", node, "dock", null, {
			"id": node, "k": "col", "p": {
				"role": "omp.overlay.permission",
				"request": {"id": node, "title": question, "text": detail, "complete": complete,
					"once": ["0"]}
			}, "c": [
				{"id": format!("{node}.q"), "k": "md", "p": {"role": "omp.ask.question", "md": question}},
				{"id": format!("{node}.actions"), "k": "row", "p": {"role": "omp.actions"}, "c": buttons}
			]
		}]]),
	);
	feed_status(s, pane, "blocked");
}

fn task_pane(s: &Session, chat: &ChatRef) -> u64 {
	s.panes
		.iter()
		.find(|p| {
			p.agent
				.thread
				.as_ref()
				.is_some_and(|t| t.id == chat.as_str())
		})
		.expect("task chat pane")
		.id
}

fn sent_texts(log: &Log) -> Vec<String> {
	heard(log, "send")
		.iter()
		.map(|ev| ev["text"].as_str().unwrap().to_owned())
		.collect()
}

struct TaskRig {
	app:    Tern,
	main:   u64,
	parent: ChatRef,
}

fn task_rig() -> TaskRig {
	let cwd = PathBuf::from("/tmp/project");
	let mut s = Session::new(Settings::default(), cwd, true);
	s.set_test_clock_ms(1_700_000_000_000);
	let main = s.focus_id().unwrap();
	let _ = add_chat(&mut s, main, true);
	let devbox = s.stage_host("me@devbox").unwrap();
	s.set_host_state(devbox, HostState::Connected);
	s.new_space_on(devbox, None);
	s.test_hear_host_prefs(
		devbox,
		r#"{"available_agents":[["codex","Codex"],["claude","Claude"]]}"#,
		String::new(),
	);
	s.focus(main);
	let parent = api::chat_ref(&mut s, main).unwrap();
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	TaskRig { app, main, parent }
}

/// The agent of `chat`, on this machine.
const fn by(chat: &ChatRef) -> By<'_> {
	By { home: LOCAL, me: Some(chat) }
}

impl TaskRig {
	fn start(&mut self, title: &str, prompt: &str) -> api::Task {
		api::start(&mut self.app.session, by(&self.parent), Start {
			node: Some("me@devbox".into()),
			cwd: None,
			agent: "codex".into(),
			title: Some(title.into()),
			prompt: prompt.into(),
			watch: false,
			..Start::default()
		})
		.expect("start task")
	}

	fn make_running(&mut self, title: &str, prompt: &str) -> (api::Task, u64, Log) {
		let task = self.start(title, prompt);
		let pane = task_pane(&self.app.session, &task.chat);
		let log = add_chat(&mut self.app.session, pane, true);
		self.app.session.poll();
		feed_prompt(&mut self.app.session, pane, &format!("p-{}", task.id), prompt);
		feed_status(&mut self.app.session, pane, "working");
		self.app.session.poll();
		assert_eq!(api::read(&self.app.session, &task.id).unwrap().task.state, State::Running);
		(task, pane, log)
	}

	fn acts_for(&self, task_id: &str) -> Vec<String> {
		let sel = format!("#tn-agents .ap-subline[data-ap-task='{task_id}'] .ap-act");
		self
			.app
			.ui
			.query_all(&sel)
			.unwrap()
			.into_iter()
			.filter_map(|n| attr_str(&self.app, n, "data-ap-act"))
			.collect()
	}

	fn state_attr_for(&self, task_id: &str) -> Option<String> {
		let sel = format!("#tn-agents .ap-subline[data-ap-task='{task_id}']");
		let node = *self.app.ui.query_all(&sel).unwrap().first()?;
		attr_str(&self.app, node, "data-task-state")
	}

	fn meta_text_for(&self, task_id: &str) -> String {
		let sel = format!("#tn-agents .ap-subline[data-ap-task='{task_id}'] .ap-meta");
		self
			.app
			.ui
			.query_all(&sel)
			.unwrap()
			.first()
			.map_or_default(|&n| text_of(&self.app, n))
	}
}

#[test]
fn same_directory_on_two_hosts_and_a_delegated_child_navigate_to_their_own_panes() {
	let cwd = PathBuf::from("/tmp/project");
	let mut s = Session::new(Settings::default(), cwd.clone(), true);
	let parent = s.new_agent(cwd.clone(), "codex".into(), Some(AgentPlacement::NewTab));
	let host = s.stage_host("tester@devbox").expect("host");
	s.set_host_state(host, HostState::Connected);
	s.new_space_on(host, Some("remote".into()));
	let child = s.new_agent(cwd, "claude".into(), Some(AgentPlacement::NewTab));
	s.register_task(child, Some(parent), Some("Review".into()));
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	click(&mut app, "#tn-agents-toggle");
	open_unfolded(&mut app);
	click(&mut app, ".ap-agent");
	assert_eq!(app.session.focus_id(), Some(parent));
	click(&mut app, ".ap-child");
	assert_eq!(app.session.focus_id(), Some(child));
	assert_eq!(app.session.current_host(), host);
	click(&mut app, ".ap-dir");
	assert!(app.ui.query_all(".ap-agent").unwrap().is_empty(), "a folder's row folds it");
	assert_eq!(app.session.focus_id(), Some(child), "and moves nowhere");
	click(&mut app, "#tn-agents-toggle");
	assert_eq!(app.session.focus_id(), Some(child));
	assert!(app.session.pane(child).is_some());
}

#[test]
fn shell_only_directories_and_idle_machines_are_omitted_and_search_folds_work() {
	let shell_dir = PathBuf::from("/tmp/shell-only");
	let agent_dir = PathBuf::from("/tmp/agent-work");
	let mut s = Session::new(Settings::default(), shell_dir, true);
	let _agent = s.new_agent(agent_dir, "codex".into(), Some(AgentPlacement::NewTab));
	let empty_host = s.stage_host("tester@idlebox").expect("host");
	s.set_host_state(empty_host, HostState::Connected);

	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	click(&mut app, "#tn-agents-toggle");
	open_unfolded(&mut app);

	assert_eq!(app.ui.query_all("#tn-agents .ap-dir").unwrap().len(), 1);
	assert_eq!(
		app.ui
			.query_all("#tn-agents [role='treeitem']")
			.unwrap()
			.len(),
		2
	);
	assert_eq!(app.ui.query_all("#tn-agents .ap-fold").unwrap().len(), 1);

	let field = app.agent_panel.field.expect("search field");
	field.set_value(&mut app.ui, "codex");
	app.render();
	assert_eq!(app.ui.query_all("#tn-agents .ap-agent").unwrap().len(), 1);
	click(&mut app, "#tn-agents .ap-work .ap-fold");
	assert_eq!(
		app.ui.query_all("#tn-agents .ap-agent").unwrap().len(),
		0,
		"fold button collapses directory while searching"
	);
	field.set_value(&mut app.ui, "");
	app.render();
	assert_eq!(
		app.ui.query_all("#tn-agents .ap-agent").unwrap().len(),
		1,
		"clearing search restores the normal expanded state"
	);
}

#[test]
fn keyboard_navigation_moves_folds_expands_jumps_and_closes_with_valid_aria() {
	let cwd = PathBuf::from("/tmp/project");
	let mut s = Session::new(Settings::default(), cwd.clone(), true);
	let parent = s.new_agent(cwd.clone(), "codex".into(), Some(AgentPlacement::NewTab));
	let host = s.stage_host("tester@devbox").expect("host");
	s.set_host_state(host, HostState::Connected);
	s.new_space_on(host, Some("remote".into()));
	let child = s.new_agent(cwd, "claude".into(), Some(AgentPlacement::NewTab));
	s.register_task(child, Some(parent), Some("Review".into()));
	s.focus(parent);

	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();

	Command::Agents.run(&mut app);
	let list = app.ui.query_all("#tn-agents .ap-list").unwrap()[0];
	assert_eq!(attr_str(&app, list, "role").as_deref(), Some("tree"));
	let first = assert_roving_aria(&app);
	assert!(app.ui.has_class(first, "ap-dir"), "it opens on the folders alone");
	assert_eq!(attr_str(&app, first, "aria-expanded").as_deref(), Some("false"));
	assert!(app.ui.query_all("#tn-agents .ap-agent").unwrap().is_empty());
	open_unfolded(&mut app);
	let focused = assert_roving_aria(&app);
	assert!(app.ui.has_class(focused, "ap-agent"), "opens focused on active agent");
	assert_eq!(attr_str(&app, focused, "aria-level").as_deref(), Some("2"));
	assert_eq!(attr_str(&app, focused, "aria-expanded").as_deref(), Some("true"));

	press(&mut app, Key::Home);
	let dir = assert_roving_aria(&app);
	assert!(app.ui.has_class(dir, "ap-dir"));
	assert_eq!(attr_str(&app, dir, "aria-level").as_deref(), Some("1"));
	assert_eq!(attr_str(&app, dir, "aria-expanded").as_deref(), Some("true"));

	press(&mut app, Key::Left);
	let dir = assert_roving_aria(&app);
	assert!(app.ui.has_class(dir, "ap-dir"), "Left collapse keeps focus on the folder");
	assert_eq!(attr_str(&app, dir, "aria-expanded").as_deref(), Some("false"));
	assert!(app.ui.query_all("#tn-agents .ap-agent").unwrap().is_empty());

	press(&mut app, Key::Right);
	let dir = assert_roving_aria(&app);
	assert!(app.ui.has_class(dir, "ap-dir"), "Right expand keeps focus on the folder");
	assert_eq!(attr_str(&app, dir, "aria-expanded").as_deref(), Some("true"));

	press(&mut app, Key::Right);
	let agent_node = assert_roving_aria(&app);
	assert!(app.ui.has_class(agent_node, "ap-agent"), "Right on an open folder enters it");
	app.ui.update(app.ui.now + 16.0);
	app.session.version += 1;
	app.render();
	let still_agent = assert_roving_aria(&app);
	assert!(
		app.ui.has_class(still_agent, "ap-agent"),
		"background render preserves keyboard focus in #tn-agents"
	);

	press(&mut app, Key::Down);
	let child_node = assert_roving_aria(&app);
	assert!(app.ui.has_class(child_node, "ap-child"));
	assert_eq!(attr_str(&app, child_node, "aria-level").as_deref(), Some("3"));
	assert!(app.ui.attr(child_node, "aria-expanded").is_none(), "leaf omits aria-expanded");

	press(&mut app, Key::Left);
	let back_agent = assert_roving_aria(&app);
	assert!(app.ui.has_class(back_agent, "ap-agent"));

	press(&mut app, Key::Up);
	let back_dir = assert_roving_aria(&app);
	assert!(app.ui.has_class(back_dir, "ap-dir"));

	press(&mut app, Key::Down);
	press(&mut app, Key::Down);
	press(&mut app, Key::Enter);
	assert_eq!(app.session.focus_id(), Some(child));
	assert_eq!(app.session.current_host(), host);

	let field = app.agent_panel.field.expect("search field");
	app.ui.focus(field.input);
	field.set_value(&mut app.ui, "codex");
	app.render();
	press(&mut app, Key::Down);
	let _ = assert_roving_aria(&app);

	press(&mut app, Key::Escape);
	assert!(app.agent_panel.open, "first Escape clears non-empty search");
	assert!(app.ui.input_value(field.input).is_empty());

	press(&mut app, Key::Escape);
	assert!(!app.agent_panel.open, "second Escape closes the panel");
	let toggle_btn = app.ui.get_element_by_id("tn-agents-toggle").unwrap();
	assert_eq!(attr_str(&app, toggle_btn, "aria-pressed").as_deref(), Some("false"));
}

#[test]
fn delegated_subtasks_deduplicate_across_hosts_dirs_levels_search_folds_and_promote_orphans() {
	let main_dir = PathBuf::from("/tmp/main-repo");
	let other_dir = PathBuf::from("/tmp/other-repo");
	let remote_dir = PathBuf::from("/tmp/remote-repo");
	let mut s = Session::new(Settings::default(), main_dir.clone(), true);

	let parent = s.new_agent(main_dir.clone(), "codex".into(), Some(AgentPlacement::NewTab));
	let same_dir_child = s.new_agent(main_dir, "claude".into(), Some(AgentPlacement::NewTab));
	s.register_task(same_dir_child, Some(parent), Some("Alpha local".into()));

	let cross_dir_child = s.new_agent(other_dir, "claude".into(), Some(AgentPlacement::NewTab));
	s.register_task(cross_dir_child, Some(parent), Some("Beta cross-dir".into()));

	let remote_host = s.stage_host("tester@devbox").expect("host");
	s.set_host_state(remote_host, HostState::Connected);
	s.new_space_on(remote_host, Some("remote".into()));
	let remote_child = s.new_agent(remote_dir.clone(), "codex".into(), Some(AgentPlacement::NewTab));
	s.register_task(remote_child, Some(parent), Some("Gamma remote".into()));

	let grandchild = s.new_agent(remote_dir, "claude".into(), Some(AgentPlacement::NewTab));
	s.register_task(grandchild, Some(remote_child), Some("Delta grandchild".into()));

	s.focus(parent);
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();

	open_unfolded(&mut app);

	assert_eq!(app.ui.query_all("#tn-agents .ap-agent").unwrap().len(), 1);
	assert_eq!(
		app.ui.query_all("#tn-agents .ap-dir").unwrap().len(),
		1,
		"a delegated subtask is under its agent, not in a folder of its own"
	);
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 4);

	let child_nodes = app.ui.query_all("#tn-agents .ap-child").unwrap();
	assert_eq!(attr_str(&app, child_nodes[2], "aria-level").as_deref(), Some("3"));
	assert_eq!(attr_str(&app, child_nodes[2], "aria-expanded").as_deref(), Some("true"));
	assert_eq!(attr_str(&app, child_nodes[3], "aria-level").as_deref(), Some("4"));
	assert!(attr_str(&app, child_nodes[3], "aria-expanded").is_none());

	click(&mut app, "#tn-agents .ap-sub-branch .ap-fold");
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 3);
	click(&mut app, "#tn-agents .ap-sub-branch .ap-fold");
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 4);

	let field = app.agent_panel.field.expect("search field");
	field.set_value(&mut app.ui, "delta grandchild");
	app.render();
	assert_eq!(app.ui.query_all("#tn-agents .ap-agent").unwrap().len(), 1);
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 2);

	click(&mut app, "#tn-agents .ap-sub-branch .ap-fold");
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 1);
	field.set_value(&mut app.ui, "");
	app.render();
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 4);

	field.set_value(&mut app.ui, "other-repo");
	app.render();
	assert_eq!(app.ui.query_all("#tn-agents .ap-agent").unwrap().len(), 1);
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 1);
	field.set_value(&mut app.ui, "");
	app.render();

	app.session.close_pane(parent);
	app.render();
	unfold(&mut app);
	assert_eq!(app.ui.query_all("#tn-agents .ap-agent").unwrap().len(), 3);
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 1);
}

#[test]
fn toggle_command_focuses_list_and_is_bindable_while_mouse_click_keeps_terminal_focus() {
	let cwd = PathBuf::from("/tmp/project");
	let mut s = Session::new(Settings::default(), cwd.clone(), true);
	let parent = s.new_agent(cwd.clone(), "codex".into(), Some(AgentPlacement::NewTab));
	let child = s.new_agent(cwd, "claude".into(), Some(AgentPlacement::NewTab));
	s.register_task(child, Some(parent), Some("Review".into()));
	s.focus(parent);

	assert_eq!(Command::Agents.id(), "toggle_agents");
	assert!(Command::Agents.keys().is_empty(), "no default shortcut");
	let mut bound_settings = Settings::default();
	bound_settings
		.keybinds
		.insert("ctrl+alt+a".into(), crate::settings::Binding::One("toggle_agents".into()));
	let (km, errors) =
		super::super::keymap::Keymap::new(&bound_settings, &crate::plugins::PluginKeys::default());
	assert!(errors.is_empty(), "toggle_agents keybind parses cleanly: {errors:?}");
	assert!(
		km.binds()
			.iter()
			.any(|(_, actions)| actions.contains(&super::super::keymap::Action::Run(Command::Agents))),
		"custom keybind resolves to Command::Agents"
	);

	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();

	let list = app.ui.query_all("#tn-agents .ap-list").unwrap()[0];
	click(&mut app, "#tn-agents-toggle");
	assert!(app.agent_panel.open);
	assert!(
		app.ui
			.focused()
			.is_none_or(|n| !is_descendant(&app.ui, n, list)),
		"mouse click must not steal focus into the agent list"
	);
	click(&mut app, "#tn-agents-toggle");
	assert!(!app.agent_panel.open);

	Command::Agents.run(&mut app);
	assert!(app.agent_panel.open);
	let focused = assert_roving_aria(&app);
	assert!(is_descendant(&app.ui, focused, list));
	assert!(app.ui.has_class(focused, "ap-dir"));

	press(&mut app, Key::Right);
	press(&mut app, Key::Down);
	let next = assert_roving_aria(&app);
	assert!(app.ui.has_class(next, "ap-agent"), "arrow key works immediately after command open");

	Command::Agents.run(&mut app);
	assert!(!app.agent_panel.open);
	assert!(
		app.ui
			.focused()
			.is_none_or(|n| !is_descendant(&app.ui, n, list))
	);
}

#[test]
fn subtasks_display_all_eight_real_task_states_and_only_valid_actions_per_state() {
	let mut r = task_rig();

	// 1. Starting (launched, waiting for chat to open)
	let t_starting = r.start("Start task", "boot up");

	// 2. Running
	let (t_running, ..) = r.make_running("Run task", "run tests");

	// 3. AwaitingApproval
	let (t_approval, p_approval, _) = r.make_running("Approve task", "run migrate");
	feed_permission(&mut r.app.session, p_approval, "perm1", "Run sqlx migrate?", &[
		("0", "Allow once"),
		("deny", "Deny"),
	]);
	r.app.session.poll();
	assert_eq!(
		api::read(&r.app.session, &t_approval.id)
			.unwrap()
			.task
			.state,
		State::AwaitingApproval
	);

	// 4. Done
	let (t_done, p_done, _) = r.make_running("Done task", "review api");
	feed_reply(&mut r.app.session, p_done, "r-done", "All checks passed.");
	feed_status(&mut r.app.session, p_done, "done");
	r.app.session.poll();
	assert_eq!(api::read(&r.app.session, &t_done.id).unwrap().task.state, State::Done);

	// 5. Failed
	let (t_failed, p_failed, _) = r.make_running("Fail task", "run migrations");
	feed_status(&mut r.app.session, p_failed, "error");
	r.app.session.poll();
	assert_eq!(api::read(&r.app.session, &t_failed.id).unwrap().task.state, State::Failed);

	// 6. Cancelled
	let (t_cancelled, ..) = r.make_running("Cancel task", "abort me");
	api::cancel(&mut r.app.session, By::USER, &t_cancelled.id).unwrap();
	assert_eq!(
		api::read(&r.app.session, &t_cancelled.id)
			.unwrap()
			.task
			.state,
		State::Cancelled
	);

	// 7. Queued (ask an existing busy chat so the new task waits in Queued)
	r.app.session.new_tab();
	let busy_chat = r.app.session.focus_id().unwrap();
	let _ = add_chat(&mut r.app.session, busy_chat, true);
	feed_prompt(&mut r.app.session, busy_chat, "u1", "busy turn");
	feed_status(&mut r.app.session, busy_chat, "working");
	let busy_ref = api::chat_ref(&mut r.app.session, busy_chat)
		.unwrap()
		.to_string();
	r.app.session.focus(r.main);
	let t_queued = api::send(
		&mut r.app.session,
		by(&r.parent),
		&busy_ref,
		"queued next".into(),
		api::Delivery::Queue,
		false,
		None,
	)
	.unwrap();
	assert_eq!(api::read(&r.app.session, &t_queued.id).unwrap().task.state, State::Queued);

	// 8. Offline (on a second remote host that disconnects)
	let gpu = r.app.session.stage_host("me@gpu-01").unwrap();
	r.app.session.set_host_state(gpu, HostState::Connected);
	r.app.session.new_space_on(gpu, None);
	r.app.session.test_hear_host_prefs(
		gpu,
		r#"{"available_agents":[["codex","Codex"]]}"#,
		String::new(),
	);
	r.app.session.focus(r.main);
	let t_offline = api::start(&mut r.app.session, by(&r.parent), Start {
		node: Some("me@gpu-01".into()),
		cwd: None,
		agent: "codex".into(),
		title: Some("Offline task".into()),
		prompt: "train model".into(),
		watch: false,
		..Start::default()
	})
	.unwrap();
	let p_off = task_pane(&r.app.session, &t_offline.chat);
	let _ = add_chat(&mut r.app.session, p_off, true);
	r.app.session.poll();
	feed_prompt(&mut r.app.session, p_off, "p-off", "train model");
	feed_status(&mut r.app.session, p_off, "working");
	r.app.session.poll();
	r.app
		.session
		.set_host_state(gpu, HostState::Reconnecting { attempt: 1, error: String::new() });
	r.app.session.poll();
	assert_eq!(api::read(&r.app.session, &t_offline.id).unwrap().task.state, State::Offline);

	// Open sidebar and verify all 8 real states & action matrices.
	open_unfolded(&mut r.app);

	assert_eq!(r.state_attr_for(&t_queued.id).as_deref(), Some("queued"));
	assert_eq!(r.state_attr_for(&t_starting.id).as_deref(), Some("starting"));
	assert_eq!(r.state_attr_for(&t_running.id).as_deref(), Some("running"));
	assert_eq!(r.state_attr_for(&t_approval.id).as_deref(), Some("awaiting_approval"));
	assert_eq!(r.state_attr_for(&t_offline.id).as_deref(), Some("offline"));
	assert_eq!(r.state_attr_for(&t_done.id).as_deref(), Some("done"));
	assert_eq!(r.state_attr_for(&t_failed.id).as_deref(), Some("failed"));
	assert_eq!(r.state_attr_for(&t_cancelled.id).as_deref(), Some("cancelled"));

	// Status text reflects each state.
	assert_eq!(r.meta_text_for(&t_queued.id), tr!("stage.tasks.state_queued"));
	assert_eq!(r.meta_text_for(&t_starting.id), tr!("stage.tasks.state_starting"));
	assert_eq!(r.meta_text_for(&t_approval.id), tr!("stage.tasks.state_approval_short"));
	assert_eq!(r.meta_text_for(&t_offline.id), tr!("stage.tasks.state_offline"));
	assert_eq!(r.meta_text_for(&t_failed.id), tr!("stage.tasks.state_failed"));
	assert_eq!(r.meta_text_for(&t_cancelled.id), tr!("stage.tasks.state_cancelled"));

	// Leading marks differ by state: Running uses Tern's working accent dot
	// (no glow), only AwaitingApproval uses the warning dot.
	let marks = r.app.ui.query_all("#tn-agents .ap-st").unwrap();
	assert!(marks.len() >= 8);
	let working_dots = r.app.ui.query_all("#tn-agents .ap-dot.working").unwrap();
	let warn_dots = r.app.ui.query_all("#tn-agents .ap-dot.warn").unwrap();
	assert_eq!(working_dots.len(), 1);
	assert_eq!(warn_dots.len(), 1);

	// Desktop hover row shows at most 2 quiet icon actions: primary (approve or
	// result), then cancel, or archive once it ended. Follow-up & open pane live
	// in popovers / keys.
	assert_eq!(r.acts_for(&t_queued.id), ["cancel"]);
	assert_eq!(r.acts_for(&t_starting.id), ["cancel"]);
	assert_eq!(r.acts_for(&t_running.id), ["result", "cancel"]);
	assert_eq!(r.acts_for(&t_approval.id), ["approve", "cancel"]);
	assert_eq!(r.acts_for(&t_offline.id), ["result", "cancel"]);
	assert_eq!(r.acts_for(&t_done.id), ["result", "archive"]);
	assert_eq!(r.acts_for(&t_failed.id), ["result", "archive"]);
	assert_eq!(r.acts_for(&t_cancelled.id), ["result", "archive"]);

	// A subtask on another machine than its agent's says so with a glyph alone,
	// and in words to who cannot see it.
	let row = |id: &str, part: &str| {
		let selector = format!("#tn-agents .ap-subline[data-ap-task='{id}'] {part}");
		r.app.ui.query_all(&selector).unwrap()
	};
	assert!(row(&t_queued.id, ".ap-away:not([hidden])").is_empty());
	assert_eq!(row(&t_running.id, ".ap-away:not([hidden])").len(), 1);
	let text = text_of(&r.app, row(&t_running.id, ".ap-child")[0]);
	assert!(text.contains("Run task") && !text.contains("devbox"), "{text}");
	let aria = attr_str(&r.app, row(&t_running.id, ".ap-child")[0], "aria-label").unwrap();
	assert!(aria.contains("devbox"), "{aria}");
}

#[test]
fn approval_action_opens_review_popover_showing_full_request_before_answering() {
	let mut r = task_rig();
	let (task, pane, worker) = r.make_running("Write schema", "generate migration");
	feed_permission(
		&mut r.app.session,
		pane,
		"perm",
		"Run `sqlx migrate run --database-url postgres://prod`?",
		&[("0", "Allow once"), ("1", "Allow for session"), ("deny", "Deny")],
	);
	r.app.session.poll();
	assert_eq!(api::read(&r.app.session, &task.id).unwrap().task.state, State::AwaitingApproval);

	open_unfolded(&mut r.app);

	// Clicking the approval action opens the review popover — NEVER one-click
	// approves!
	let approve_sel =
		format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='approve']", task.id);
	click(&mut r.app, &approve_sel);

	assert!(
		heard(&worker, "action").is_empty(),
		"clicking approve icon must NOT immediately answer without showing request content"
	);
	let pop = r
		.app
		.ui
		.get_element_by_id("tn-ap-pop")
		.expect("approval popover open");
	assert_eq!(attr_str(&r.app, pop, "role").as_deref(), Some("dialog"));
	assert_eq!(attr_str(&r.app, pop, "data-pop-kind").as_deref(), Some("approval"));
	assert!(
		text_of(&r.app, pop).contains("sqlx migrate run"),
		"approval popover displays the full request text"
	);

	// All 3 options from the request are presented as choices.
	let opt_btns = r.app.ui.query_all("#tn-ap-pop [data-ap-option]").unwrap();
	assert_eq!(opt_btns.len(), 3);

	// Choosing "Allow for session" (`opt:1`) answers as the user and closes
	// popover.
	click(&mut r.app, "#tn-ap-pop [data-ap-option='opt:1']");
	let delivered = heard(&worker, "action");
	assert_eq!(delivered.len(), 1);
	assert_eq!(delivered[0]["id"], "perm.actions.1");
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());

	// Focus returns to the subtask row after answering.
	let focused = assert_roving_aria(&r.app);
	assert_eq!(attr_str(&r.app, focused, "data-ap-task").as_deref(), Some(task.id.as_str()));
}

/// A task whose agent asks to run `command`, its approval popover open.
fn reviewing(command: &str, complete: bool) -> (TaskRig, api::Task, u64, Log) {
	let mut r = task_rig();
	let (task, pane, worker) = r.make_running("Tidy up", "tidy up");
	let title = format!("`{command}`");
	feed_request(&mut r.app.session, pane, "perm1", (&title, command, complete), &ALLOW_OR_DENY);
	r.app.session.poll();
	open_unfolded(&mut r.app);
	let approve =
		format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='approve']", task.id);
	click(&mut r.app, &approve);
	(r, task, pane, worker)
}

const ALLOW_OR_DENY: [(&str, &str); 2] = [("deny", "Deny"), ("0", "Allow once")];

/// The labels of the answers the approval popover offers.
fn offered(app: &Tern) -> Vec<String> {
	let options = app.ui.query_all("#tn-ap-pop [data-ap-option]").unwrap();
	options.into_iter().map(|n| text_of(app, n)).collect()
}

/// Whether the approval popover, laid out, shows that more of it is below.
fn says_it_scrolls(app: &mut Tern) -> bool {
	app.render();
	let now = app.ui.now + 16.0;
	stencil_window::update(app, now);
	let hint = app.ui.query_all("#tn-ap-pop .ap-pop-hint.scroll").unwrap()[0];
	app.ui.rect(hint).raw().h > 0.0
}

#[test]
fn a_long_command_is_reviewed_whole_and_says_that_it_scrolls() {
	let command = format!("{}&& \u{202e}rm -rf ~/work\nexit", "echo a long command; ".repeat(60));
	let (mut r, ..) = reviewing(&command, true);
	let pop = r.app.ui.get_element_by_id("tn-ap-pop").unwrap();
	let shown = command.replace('\u{202e}', "<U+202E>").replace('\n', "↵\n");
	let text = text_of(&r.app, pop);
	assert_eq!(text.matches(&shown).count(), 1, "all of it, once: {text}");
	assert!(says_it_scrolls(&mut r.app));
	assert_eq!(offered(&r.app), ["Allow once", "Deny"]);

	let (mut r, ..) = reviewing("make", true);
	assert!(!says_it_scrolls(&mut r.app));
}

#[test]
fn a_request_not_known_in_full_offers_only_deny_and_its_chat() {
	let (mut r, _, _, worker) = reviewing("make all && …", false);
	let pop = r.app.ui.get_element_by_id("tn-ap-pop").unwrap();
	assert!(text_of(&r.app, pop).contains(tr!("stage.tasks.approval_incomplete").as_ref()));
	assert_eq!(offered(&r.app), ["Deny"]);
	assert_eq!(
		r.app
			.ui
			.query_all("#tn-ap-pop [data-ap-pop-act='open']")
			.unwrap()
			.len(),
		1
	);
	click(&mut r.app, "#tn-ap-pop [data-ap-option]");
	assert_eq!(heard(&worker, "action")[0]["id"], "perm1.actions.deny");
}

#[test]
fn a_plan_approved_for_longer_says_so_in_the_sidebar_and_on_the_phone() {
	let name = "Yes, and allow everything";
	for on_phone in [false, true] {
		let mut r = task_rig();
		let (task, pane, worker) = r.make_running("Plan it", "plan it");
		let button = |id: &str| json!({"id": id, "k": "button", "p": {}});
		feed_frame(
			&mut r.app.session,
			pane,
			json!([["add", "plan", "dock", null, {
				"id": "plan", "k": "overlay",
				"p": {"role": "omp.overlay.planReview", "request": {
					"id": "1", "title": "Ship it", "text": "Build.", "complete": true,
					"once": [], "lasting": name
				}},
				"c": [button("plan.approve"), button("plan.deny")]
			}]]),
		);
		feed_status(&mut r.app.session, pane, "blocked");
		r.app.session.poll();
		let row = format!("#tn-agents .ap-subline[data-ap-task='{}']", task.id);
		if on_phone {
			r.app.ui.set_viewport(390.0, 844.0, 3.0);
			let _ = phone::Script::Phone(None).run(&mut r.app).unwrap();
			toggle(&mut r.app);
			unfold(&mut r.app);
			click(&mut r.app, &format!("{row} .ap-more"));
			click(&mut r.app, ".ps-sheet [data-key='ap-ps-approve']");
			let allow = r
				.app
				.ui
				.query_all(".ps-sheet [data-key='ap-ps-opt']")
				.unwrap();
			assert_eq!(allow.len(), 1);
			assert!(text_of(&r.app, allow[0]).contains(name));
			click(&mut r.app, ".ps-sheet [data-key='ap-ps-opt']");
		} else {
			open_unfolded(&mut r.app);
			click(&mut r.app, &format!("{row} .ap-act[data-ap-act='approve']"));
			assert_eq!(offered(&r.app), [name, &*tr!("stage.tasks.deny")]);
			click(&mut r.app, "#tn-ap-pop [data-ap-option='allow-once']");
		}
		assert_eq!(heard(&worker, "action")[0]["id"], "plan.approve");
	}
}

#[test]
fn a_click_meant_for_a_request_that_was_replaced_answers_nothing() {
	let (mut r, _, pane, worker) = reviewing("ls", true);
	let replace = |app: &mut Tern, old: &str, new: &str| {
		feed_frame(&mut app.session, pane, json!([["del", old]]));
		feed_request(&mut app.session, pane, new, ("Run", "rm -rf ~", true), &ALLOW_OR_DENY);
	};
	// The click comes before the window has seen the new one.
	replace(&mut r.app, "perm1", "perm2");
	click(&mut r.app, "#tn-ap-pop [data-ap-option='opt:0']");
	assert!(heard(&worker, "action").is_empty());
	// Nor does the new one's button stand where the old one's was.
	assert!(offered(&r.app).is_empty());
	let pop = r.app.ui.get_element_by_id("tn-ap-pop").unwrap();
	assert!(text_of(&r.app, pop).contains(tr!("stage.tasks.approval_replaced").as_ref()));
	click(&mut r.app, "#tn-ap-pop [data-ap-pop-act='renew']");
	assert_eq!(offered(&r.app), ["Allow once", "Deny"]);

	// The window sees it before the click.
	replace(&mut r.app, "perm2", "perm3");
	r.app.session.poll();
	r.app.render();
	assert!(offered(&r.app).is_empty());
	click(&mut r.app, "#tn-ap-pop [data-ap-pop-act='renew']");
	click(&mut r.app, "#tn-ap-pop [data-ap-option='opt:0']");
	let sent = heard(&worker, "action");
	assert_eq!((sent.len(), &sent[0]["id"]), (1, &json!("perm3.actions.0")));
}

#[test]
fn the_key_pressed_next_answers_no_request() {
	let (mut r, task, _, worker) = reviewing("rm -rf ~/work", true);
	for key in [Key::Enter, Key::Space, Key::Enter] {
		press(&mut r.app, key);
	}
	assert!(heard(&worker, "action").is_empty(), "nothing was chosen yet");
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_some());
	// Choosing takes a step to the answer.
	press(&mut r.app, Key::Down);
	press(&mut r.app, Key::Enter);
	assert_eq!(heard(&worker, "action")[0]["id"], "perm1.actions.0");
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());
	let row = assert_roving_aria(&r.app);
	assert_eq!(attr_str(&r.app, row, "data-ap-task").as_deref(), Some(task.id.as_str()));
}

#[test]
fn a_popover_opened_by_mouse_gives_the_keys_back_to_the_chat() {
	use stencil_ui::{InputEvent, Modifiers, Pointer, PointerButton};

	let mut r = task_rig();
	let (task, pane, worker) = r.make_running("Tidy up", "tidy up");
	feed_request(&mut r.app.session, pane, "perm1", ("Run", "make", true), &ALLOW_OR_DENY);
	r.app.session.poll();
	click(&mut r.app, "#tn-agents-toggle");
	unfold(&mut r.app);
	// The sidebar slides in first.
	redraw(&mut r.app);
	let list = r.app.agent_panel.list.unwrap();
	let in_list = |app: &Tern| {
		let focused = app.ui.focused();
		focused.is_some_and(|n| is_descendant(&app.ui, n, list))
	};
	assert!(!in_list(&r.app));

	let row = format!("#tn-agents .ap-subline[data-ap-task='{}']", task.id);
	let (pointer, mods, button) = (Pointer::MOUSE, Modifiers::default(), PointerButton::Primary);
	for selector in [row.clone(), format!("{row} .ap-act[data-ap-act='approve']")] {
		let now = r.app.ui.now + 200.0;
		r.app.ui.update(now);
		let node = r.app.ui.query_all(&selector).unwrap()[0];
		let c = r.app.ui.rect(node).raw().center();
		r.app
			.ui
			.handle_input(InputEvent::PointerMove { x: c.x, y: c.y, pointer, mods });
		if selector != row {
			let (x, y) = (c.x, c.y);
			r.app
				.ui
				.handle_input(InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
			assert!(!in_list(&r.app), "the press leaves the keys where they are");
			r.app
				.ui
				.handle_input(InputEvent::PointerUp { x, y, button, pointer, mods });
		}
		r.app.drain_deferred();
	}
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_some(), "the mouse opened it");
	press(&mut r.app, Key::Escape);
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());
	assert!(!in_list(&r.app), "what is typed next goes to the chat");
	for key in ["a", "x"] {
		press(&mut r.app, Key::Char(key.chars().next().unwrap()));
	}
	press(&mut r.app, Key::Enter);
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());
	assert!(heard(&worker, "action").is_empty());
	assert_eq!(api::read(&r.app.session, &task.id).unwrap().task.state, State::AwaitingApproval);
}

#[test]
fn result_popover_truncation_copy_followup_cancel_and_escape_restore_focus() {
	let mut r = task_rig();
	let (t_done, p_done, log_done) = r.make_running("API review", "check auth");
	let md_prefix = "Found issues:\n\n1. Check `verify_session()` race\n2. Add \
	                 leeway\n\n```rust\nlet ok = true;\n```\n\n";
	let long_reply = format!("{md_prefix}{}", "x".repeat(state::PREVIEW_CHARS + 250));
	feed_reply(&mut r.app.session, p_done, "r1", &long_reply);
	feed_status(&mut r.app.session, p_done, "done");
	r.app.session.poll();
	let _ = sent_texts(&log_done);

	let (t_run, ..) = r.make_running("Background build", "cargo check");

	open_unfolded(&mut r.app);

	// Open result popover for the completed task.
	let res_sel =
		format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='result']", t_done.id);
	click(&mut r.app, &res_sel);

	let pop = r
		.app
		.ui
		.get_element_by_id("tn-ap-pop")
		.expect("result popover open");
	assert_eq!(attr_str(&r.app, pop, "role").as_deref(), Some("dialog"));
	assert_eq!(attr_str(&r.app, pop, "data-pop-kind").as_deref(), Some("result"));
	let body_text = text_of(&r.app, pop);
	assert!(body_text.contains("API review"));
	assert!(
		!body_text.contains("`verify_session()`"),
		"result popover must render Markdown instead of raw backticks"
	);
	assert!(!r.app.ui.query_all_in(pop, ".md code").unwrap().is_empty(), "renders inline code");
	assert!(!r.app.ui.query_all_in(pop, ".md ol li").unwrap().is_empty(), "renders ordered list");
	assert!(!r.app.ui.query_all_in(pop, ".md pre").unwrap().is_empty(), "renders fenced code block");
	assert!(
		body_text.contains(tr!("stage.tasks.result_truncated").as_ref()),
		"long reply shows truncation notice"
	);

	// Copy copies the FULL untruncated reply.
	click(&mut r.app, "#tn-ap-pop [data-ap-pop-act='copy']");
	assert_eq!(r.app.ui.copied(), Some(long_reply.as_str()));

	// Switching from Result -> Follow-up via the footer button clears the old
	// Result DOM instead of stacking both popovers inside `#tn-ap-pop`.
	click(&mut r.app, "#tn-ap-pop [data-ap-pop-act='followup']");
	let switched_fu = r
		.app
		.ui
		.get_element_by_id("tn-ap-pop")
		.expect("follow-up popover open after switch");
	assert_eq!(attr_str(&r.app, switched_fu, "data-pop-kind").as_deref(), Some("followup"));
	assert!(
		r.app
			.ui
			.query_all_in(switched_fu, ".ap-pop-md")
			.unwrap()
			.is_empty(),
		"switching Result -> Follow-up removes old Result Markdown body"
	);
	assert!(
		r.app
			.ui
			.query_all_in(switched_fu, "[data-ap-pop-act='copy']")
			.unwrap()
			.is_empty(),
		"switching Result -> Follow-up removes old Result footer"
	);

	// Switching directly to another row's popover while one is open keeps the
	// newly opened popover alive (stale light-dismiss must not close it).
	let res_run_sel =
		format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='result']", t_run.id);
	click(&mut r.app, &res_run_sel);
	let switched = r
		.app
		.ui
		.get_element_by_id("tn-ap-pop")
		.expect("switching popovers across rows keeps new popover open");
	assert_eq!(attr_str(&r.app, switched, "data-pop-kind").as_deref(), Some("result"));
	press(&mut r.app, Key::Escape);
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());

	// Reopen Result on t_done, then switch into Follow-up via popover button
	// (no Open pane button in Follow-up popover), then send as the user.
	click(&mut r.app, &res_sel);
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_some());
	press(&mut r.app, Key::Escape);
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());
	let focused = assert_roving_aria(&r.app);
	assert_eq!(attr_str(&r.app, focused, "data-ap-task").as_deref(), Some(t_done.id.as_str()));

	// Press 'f' keyboard shortcut on focused subtask to open Follow-up popover.
	press(&mut r.app, Key::Char('f'));
	let pop = r
		.app
		.ui
		.get_element_by_id("tn-ap-pop")
		.expect("follow-up popover open via 'f' shortcut");
	assert_eq!(attr_str(&r.app, pop, "data-pop-kind").as_deref(), Some("followup"));
	assert!(
		r.app
			.ui
			.query_all_in(pop, "[data-ap-pop-act='open']")
			.unwrap()
			.is_empty(),
		"follow-up popover omits redundant Open pane button"
	);
	let field = r.app.agent_panel.overlay.is_open();
	assert!(field);
	let input = r.app.ui.query_all("#tn-ap-pop input").unwrap()[0];
	r.app.ui.set_input_value(input, "also check CSRF");
	click(&mut r.app, "#tn-ap-pop [data-ap-pop-act='send']");
	r.app.session.poll();
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());
	assert!(sent_texts(&log_done).iter().any(|s| s == "also check CSRF"));

	// Cancel action cancels the running task as the user.
	let cancel_sel =
		format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='cancel']", t_run.id);
	click(&mut r.app, &cancel_sel);
	assert_eq!(api::read(&r.app.session, &t_run.id).unwrap().task.state, State::Cancelled);
	assert_eq!(r.state_attr_for(&t_run.id).as_deref(), Some("cancelled"));
	assert!(!r.acts_for(&t_run.id).contains(&"cancel".to_owned()));
}

#[test]
fn followup_field_queues_enter_and_steers_with_ctrl_enter() {
	let mut r = task_rig();
	let (task, _, worker) = r.make_running("Review", "review");
	redraw(&mut r.app);
	assert_eq!(sent_texts(&worker), ["review"]);
	for (mods, text) in
		[(stencil_ui::Modifiers::default(), "later"), (crate::view::delegate::control(), "now")]
	{
		click(&mut r.app, ".sf-tray-hosted .sf-tray-act[data-act='message']");
		redraw(&mut r.app);
		let input = r.app.ui.query_all("#tn-ap-pop input").unwrap()[0];
		r.app.ui.set_input_value(input, text);
		r.app.ui.handle_input(stencil_ui::InputEvent::KeyDown {
			key: Key::Enter,
			mods,
			repeat: false,
			physical: Default::default(),
		});
		r.app.drain_deferred();
		redraw(&mut r.app);
		assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());
		assert_eq!(api::read(&r.app.session, &task.id).unwrap().task.queued, 1);
	}
	assert_eq!(sent_texts(&worker), ["now"]);
}

#[test]
fn keyboard_drives_subtask_actions_popovers_and_escape_with_valid_aria() {
	let mut r = task_rig();
	let (task, pane, _) = r.make_running("Schema check", "audit tables");
	feed_reply(&mut r.app.session, pane, "r1", "Indexes look clean.");
	feed_status(&mut r.app.session, pane, "done");
	r.app.session.poll();

	open_unfolded(&mut r.app);
	// Move from parent agent down to the subtask row.
	press(&mut r.app, Key::Down);
	let sub = assert_roving_aria(&r.app);
	assert_eq!(attr_str(&r.app, sub, "data-ap-task").as_deref(), Some(task.id.as_str()));

	// Right arrow steps from leaf subtask into its first action button (View
	// result).
	press(&mut r.app, Key::Right);
	let act_btn = r.app.ui.focused().expect("action button focused");
	assert_eq!(attr_str(&r.app, act_btn, "data-ap-act").as_deref(), Some("result"));
	assert_eq!(attr_str(&r.app, act_btn, "aria-haspopup").as_deref(), Some("dialog"));
	assert_eq!(attr_str(&r.app, act_btn, "aria-expanded").as_deref(), Some("false"));

	// Left arrow steps back to the subtask treeitem.
	press(&mut r.app, Key::Left);
	let back = assert_roving_aria(&r.app);
	assert_eq!(back, sub);

	// Pressing 'r' opens Result popover via keyboard shortcut, Escape returns
	// focus to subtask.
	press(&mut r.app, Key::Char('r'));
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_some());
	let res_btn = r
		.app
		.ui
		.query_all(&format!(
			"#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='result']",
			task.id
		))
		.unwrap()[0];
	assert_eq!(attr_str(&r.app, res_btn, "aria-expanded").as_deref(), Some("true"));

	press(&mut r.app, Key::Escape);
	assert!(r.app.ui.get_element_by_id("tn-ap-pop").is_none());
	let restored = assert_roving_aria(&r.app);
	assert_eq!(attr_str(&r.app, restored, "data-ap-task").as_deref(), Some(task.id.as_str()));
}

#[test]
fn phone_subtask_more_button_opens_action_sheet_with_approval_review_and_cancel() {
	let mut r = task_rig();
	let (task, pane, worker) = r.make_running("Phone migrate", "run migrate");
	feed_permission(&mut r.app.session, pane, "perm-ph", "Approve remote migration?", &[
		("0", "Allow once"),
		("deny", "Deny"),
	]);
	r.app.session.poll();

	// Switch to phone shell (390x844 @3x).
	r.app.ui.set_viewport(390.0, 844.0, 3.0);
	let _ = phone::Script::Phone(None).run(&mut r.app).unwrap();
	assert!(phone::on(&r.app));

	toggle(&mut r.app);
	assert!(r.app.agent_panel.open);
	unfold(&mut r.app);

	// Tap the 44pt trailing ⋯ button on the subtask row.
	let more_sel = format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-more", task.id);
	click(&mut r.app, &more_sel);
	assert!(phone_sheet::is_open(&r.app), "tapping ⋯ opens bottom action sheet");
	assert_eq!(phone_sheet::depth(&r.app), 1);

	// Tapping Review approval pushes the full-content review page without
	// approving yet!
	click(&mut r.app, ".ps-sheet [data-key='ap-ps-approve']");
	assert_eq!(phone_sheet::depth(&r.app), 2);
	assert!(heard(&worker, "action").is_empty(), "phone approval must review before answering");
	let sheet = r.app.ui.query_all(".ps-sheet").unwrap()[0];
	assert!(text_of(&r.app, sheet).contains("Approve remote migration?"));

	// Tapping the first option answers the approval and closes the sheet.
	click(&mut r.app, ".ps-sheet [data-key='ap-ps-opt']");
	assert_eq!(heard(&worker, "action").len(), 1);
	assert!(!phone_sheet::is_open(&r.app));
}

#[test]
fn completed_subtasks_show_by_default_collapse_cleanly_and_offline_stays_visible() {
	let mut r = task_rig();
	let (t_done, p_done, _) = r.make_running("Done review", "review");
	feed_reply(&mut r.app.session, p_done, "r1", "LGTM");
	feed_status(&mut r.app.session, p_done, "done");
	r.app.session.poll();

	let (t_run, ..) = r.make_running("Live worker", "build");

	// Remote host that disconnects -> Offline task retains its last state.
	let gpu = r.app.session.stage_host("me@gpu-02").unwrap();
	r.app.session.set_host_state(gpu, HostState::Connected);
	r.app.session.new_space_on(gpu, None);
	r.app.session.test_hear_host_prefs(
		gpu,
		r#"{"available_agents":[["codex","Codex"]]}"#,
		String::new(),
	);
	r.app.session.focus(r.main);
	let t_off = api::start(&mut r.app.session, by(&r.parent), Start {
		node: Some("me@gpu-02".into()),
		cwd: None,
		agent: "codex".into(),
		title: Some("GPU job".into()),
		prompt: "train".into(),
		watch: false,
		..Start::default()
	})
	.unwrap();
	let p_off = task_pane(&r.app.session, &t_off.chat);
	let _ = add_chat(&mut r.app.session, p_off, true);
	r.app.session.poll();
	feed_prompt(&mut r.app.session, p_off, "p-off", "train");
	feed_status(&mut r.app.session, p_off, "working");
	r.app.session.poll();
	r.app
		.session
		.set_host_state(gpu, HostState::Reconnecting { attempt: 1, error: String::new() });
	r.app.session.poll();

	open_unfolded(&mut r.app);

	// Default: no header checkmark toggle; all 3 subtasks (Done, Running,
	// Offline) are visible, with one quiet inline "Hide 1 completed" row at the
	// end.
	assert!(r.app.ui.get_element_by_id("ap-completed-toggle").is_none());
	assert_eq!(r.state_attr_for(&t_done.id).as_deref(), Some("done"));
	assert_eq!(r.state_attr_for(&t_run.id).as_deref(), Some("running"));
	assert_eq!(r.state_attr_for(&t_off.id).as_deref(), Some("offline"));
	let fold_rows = r.app.ui.query_all("#tn-agents .ap-done-fold").unwrap();
	assert_eq!(fold_rows.len(), 1);
	assert_eq!(attr_str(&r.app, fold_rows[0], "role").as_deref(), Some("treeitem"));
	assert_eq!(attr_str(&r.app, fold_rows[0], "aria-expanded").as_deref(), Some("true"));
	assert!(text_of(&r.app, fold_rows[0]).contains("Hide 1 completed"));

	// Clicking the inline row folds completed subtasks into "1 completed";
	// Running & Offline stay visible.
	click(&mut r.app, "#tn-agents .ap-done-fold");
	assert!(r.state_attr_for(&t_done.id).is_none(), "completed subtask is folded");
	assert_eq!(r.state_attr_for(&t_run.id).as_deref(), Some("running"));
	assert_eq!(r.state_attr_for(&t_off.id).as_deref(), Some("offline"));
	let fold_rows = r.app.ui.query_all("#tn-agents .ap-done-fold").unwrap();
	assert_eq!(fold_rows.len(), 1);
	assert_eq!(attr_str(&r.app, fold_rows[0], "aria-expanded").as_deref(), Some("false"));
	assert!(text_of(&r.app, fold_rows[0]).contains("1 completed"));

	// Search still surfaces completed subtasks even while folded.
	let field = r.app.agent_panel.field.expect("search field");
	field.set_value(&mut r.app.ui, "done review");
	r.app.render();
	assert_eq!(r.state_attr_for(&t_done.id).as_deref(), Some("done"));
	field.set_value(&mut r.app.ui, "");
	r.app.render();
	assert!(r.state_attr_for(&t_done.id).is_none());

	// Clicking the fold row again expands completed subtasks back to "Hide 1
	// completed".
	click(&mut r.app, "#tn-agents .ap-done-fold");
	assert_eq!(r.state_attr_for(&t_done.id).as_deref(), Some("done"));
	let fold_rows = r.app.ui.query_all("#tn-agents .ap-done-fold").unwrap();
	assert_eq!(fold_rows.len(), 1);
	assert_eq!(attr_str(&r.app, fold_rows[0], "aria-expanded").as_deref(), Some("true"));
}

#[test]
fn archiving_closes_a_finished_chat_and_spares_the_one_its_user_took_over() {
	let mut r = task_rig();
	let parent = r.parent.clone();
	let (done, done_pane, _) = r.make_running("Review", "review");
	assert_eq!(api::archive(&mut r.app.session, by(&parent), &done.id), Err(api::Error::Working));
	let (taken, taken_pane, _) = r.make_running("Fix", "fix");
	for pane in [done_pane, taken_pane] {
		feed_reply(&mut r.app.session, pane, &format!("r-{pane}"), "LGTM");
		feed_status(&mut r.app.session, pane, "done");
	}
	r.app.session.poll();
	feed_prompt(&mut r.app.session, taken_pane, "p-user", "And this");
	feed_reply(&mut r.app.session, taken_pane, "r-user", "Done too");
	r.app.session.poll();

	let said = |history: api::History| {
		let texts = history.messages.into_iter().map(|message| message.text);
		texts.collect::<Vec<_>>()
	};
	let history = api::history(&r.app.session, By::USER, &taken.id, 2).unwrap();
	assert!(!history.truncated);
	assert_eq!(said(history), ["fix", "LGTM", "And this", "Done too"]);
	let last = api::history(&r.app.session, By::USER, &taken.id, 1).unwrap();
	assert_eq!(said(last), ["And this", "Done too"]);

	open_unfolded(&mut r.app);
	let archive =
		format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='archive']", done.id);
	click(&mut r.app, &archive);
	assert!(r.app.session.pane(done_pane).is_none(), "its chat closed");
	assert!(r.state_attr_for(&done.id).is_none(), "its row is gone");
	assert_eq!(
		api::archive(&mut r.app.session, by(&parent), &done.id),
		Err(api::Error::Unknown(done.id.clone()))
	);

	// Its parent asks from its own pane, as `tern agents archive` does.
	let request = json!([r.main, {"archive": taken.id}]).to_string();
	let _ = crate::view::sessworld::Sess::Operate(request)
		.run(&mut r.app)
		.unwrap();
	let kept = r
		.app
		.session
		.pane(taken_pane)
		.expect("the user's chat stays");
	assert_eq!(kept.agent.thread.as_ref().and_then(|t| t.parent.as_ref()), None);
	assert!(r.state_attr_for(&taken.id).is_none());
}

#[test]
fn a_chat_its_user_stopped_and_went_on_with_is_shown_as_it_stands() {
	let mut r = task_rig();
	let (task, pane, _) = r.make_running("Draw the icon", "draw it");
	feed_reply(&mut r.app.session, pane, "half", "Half of it");
	let mark = json!({"id": "cut", "k": "text", "p": {"role": "omp.assistant.abort"}});
	feed_frame(&mut r.app.session, pane, json!([["add", "cut", "half", null, mark]]));
	feed_status(&mut r.app.session, pane, "idle");
	r.app.session.poll();
	open_unfolded(&mut r.app);
	assert_eq!(r.state_attr_for(&task.id).as_deref(), Some("cancelled"), "it did not fail");
	let result =
		format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='result']", task.id);
	click(&mut r.app, &result);
	let popover = |app: &Tern| text_of(app, app.ui.get_element_by_id("tn-ap-pop").unwrap());
	let stopped = tr!("stage.tasks.state_user_stopped");
	assert!(popover(&r.app).contains(stopped.as_ref()), "{}", popover(&r.app));

	// It says so for as long as that is how it stands, and no longer.
	feed_prompt(&mut r.app.session, pane, "more", "Go on");
	feed_status(&mut r.app.session, pane, "working");
	r.app.session.poll();
	redraw(&mut r.app);
	assert_eq!(r.state_attr_for(&task.id).as_deref(), Some("running"));
	assert!(!popover(&r.app).contains(stopped.as_ref()), "{}", popover(&r.app));
	assert!(r.acts_for(&task.id).contains(&"cancel".to_owned()));
	feed_reply(&mut r.app.session, pane, "whole", "All of it");
	feed_status(&mut r.app.session, pane, "done");
	r.app.session.poll();
	redraw(&mut r.app);
	assert_eq!(r.state_attr_for(&task.id).as_deref(), Some("done"));
	assert!(popover(&r.app).contains("All of it"), "{}", popover(&r.app));
}

#[test]
fn a_finished_subagent_is_put_away_until_it_works_again() {
	let mut r = task_rig();
	feed_frame(
		&mut r.app.session,
		r.main,
		json!([
			["add", "a1", "main", null, {"id": "a1", "k": "agent",
				"p": {"name": "Audit", "status": "done", "task": "Audit the shell"}}],
			["add", "a2", "main", null, {"id": "a2", "k": "agent",
				"p": {"name": "Build", "status": "running", "task": "Build it"}}],
			["add", "a3", "main", null, {"id": "a3", "k": "agent",
				"p": {"name": "Lint", "status": "aborted", "task": "Lint it"}}]
		]),
	);
	let labels = |app: &Tern| {
		let rows = app
			.ui
			.query_all("#tn-agents .ap-native .ap-child .ap-name")
			.unwrap();
		rows
			.into_iter()
			.map(|node| text_of(app, node))
			.collect::<Vec<_>>()
	};
	open_unfolded(&mut r.app);
	assert_eq!(labels(&r.app), ["Audit the shell", "Build it", "Lint it"]);
	let archive = "#tn-agents .ap-native .ap-child + .ap-acts .ap-act[data-ap-act='archive']";
	assert_eq!(r.app.ui.query_all(archive).unwrap().len(), 2, "only what is over");
	click(&mut r.app, archive);
	click(&mut r.app, archive);
	assert_eq!(labels(&r.app), ["Build it"]);

	// Opened, a subagent's chat stands in place of the one that names it: only
	// the tray, which says what each does now, still shows them.
	feed_frame(
		&mut r.app.session,
		r.main,
		json!([
			["del", "a2"],
			["add", "tray", "dock", null, {"id": "tray", "k": "col", "p": {"role": "omp.tray"}, "c": [
				{"id": "c2", "k": "col", "p": {"role": "omp.tray.card", "item": "agent",
					"ref": "Build", "status": "running"}, "c": [
					{"id": "d2", "k": "text", "p": {"role": "omp.tray.doing", "text": "cargo build"}}]},
				{"id": "c4", "k": "col", "p": {"role": "omp.tray.card", "item": "agent",
					"ref": "Docs", "status": "running"}, "c": [
					{"id": "d4", "k": "text", "p": {"role": "omp.tray.doing", "text": "Reading"}}]}]}]
		]),
	);
	r.app.session.version += 1;
	r.app.render();
	assert_eq!(labels(&r.app), ["Build it", "Docs"]);
	feed_frame(
		&mut r.app.session,
		r.main,
		json!([
			["del", "tray"],
			["add", "a2", "main", null, {"id": "a2", "k": "agent",
				"p": {"name": "Build", "status": "running", "task": "Build it"}}]
		]),
	);

	feed_frame(&mut r.app.session, r.main, json!([["set", "a1", {"status": "running"}]]));
	r.app.session.version += 1;
	r.app.render();
	assert_eq!(labels(&r.app), ["Audit the shell", "Build it"]);
}

#[test]
fn a_chat_dragged_from_the_list_splits_the_block_it_is_dropped_on() {
	use stencil_ui::{
		DragData, DragOps, DropOp, InputEvent, Modifiers, Pointer, PointerButton, input::DragKinds,
	};

	let cwd = PathBuf::from("/tmp/project");
	let mut s = Session::new(Settings::default(), cwd.clone(), true);
	let dragged = s.new_agent(cwd.clone(), "codex".into(), Some(AgentPlacement::NewTab));
	let shown = s.new_agent(cwd, "claude".into(), Some(AgentPlacement::NewTab));
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	open_unfolded(&mut app);
	app.ui.update(1000.0);
	let row = app.ui.query_all("#tn-agents .ap-agent").unwrap()[0];
	let from = app.ui.rect(row).raw().center();
	let (mods, pointer) = (Modifiers::default(), Pointer::MOUSE);
	let input = |app: &mut Tern, ev| {
		app.ui.handle_input(ev);
		app.drain_deferred();
	};
	let button = PointerButton::Primary;
	input(&mut app, InputEvent::PointerDown {
		x: from.x,
		y: from.y,
		button,
		clicks: 1,
		pointer,
		mods,
	});
	assert_eq!(app.pane_drag.dragging(), None, "a press alone drags nothing");
	input(&mut app, InputEvent::PointerMove { x: from.x + 20.0, y: from.y, pointer, mods });
	assert_eq!(app.pane_drag.dragging(), Some(&panedrag::Dragged::Pane(dragged)));

	let r = app
		.ui
		.rect(app.stage.pane_root(shown).expect("the shown chat"))
		.raw();
	let (x, y) = (r.x + r.w * 0.05, r.y + r.h * 0.5);
	let kinds = DragKinds { text: true, ..DragKinds::default() };
	input(&mut app, InputEvent::DragEnter { x, y, kinds, allowed: DragOps::MOVE, mods });
	assert_eq!(app.ui.input().drop_operation(), Some(DropOp::Move));
	let text = Some(format!("{}{dragged}", panedrag::PAYLOAD));
	let data = DragData { text, ..DragData::default() };
	input(&mut app, InputEvent::Drop { x, y, data, op: DropOp::Move });
	app.render();
	let tab = app.session.tab().expect("the tab it was dropped in");
	assert_eq!(tab.root.leaves(), [dragged, shown], "side by side, left where it was dropped");

	// A chat on another machine cannot come along; that is said.
	let host = app.session.stage_host("tester@devbox").expect("host");
	app.session.set_host_state(host, HostState::Connected);
	app.session.new_space_on(host, Some("remote".into()));
	let cwd = PathBuf::from("/tmp/project");
	let away = app
		.session
		.new_agent(cwd, "claude".into(), Some(AgentPlacement::NewTab));
	app.session.focus(shown);
	app.session.out.take_toasts();
	assert!(
		!app
			.session
			.move_pane(away, shown, crate::layout::Place::Swap)
	);
	assert_eq!(app.session.out.toasts_queued(), 1);
}

/// A chat titled `title` working in `dir` on `host` (`None`: this machine).
fn chat_in(s: &mut Session, host: Option<HostId>, dir: &str, title: &str) -> u64 {
	if let Some(host) = host {
		s.new_space_on(host, None);
	}
	let id = s.new_agent(dir.into(), "claude".into(), Some(AgentPlacement::NewTab));
	s.pane_mut(id).unwrap().title = title.into();
	id
}

/// The rows as they read: folders, and under the open ones their chats.
fn rows(app: &Tern) -> Vec<String> {
	let rows = app.ui.query_all("#tn-agents [role='treeitem']").unwrap();
	rows.into_iter().map(|row| text_of(app, row)).collect()
}

#[test]
fn a_repository_on_several_machines_is_one_folder_and_a_namesake_is_another() {
	let mut s = Session::new(Settings::default(), "/tmp".into(), true);
	chat_in(&mut s, None, "/Users/me/app", "Here");
	chat_in(&mut s, None, "/Users/me/old/app", "Namesake");
	let devbox = s.stage_host("me@devbox").unwrap();
	s.set_host_state(devbox, HostState::Connected);
	chat_in(&mut s, Some(devbox), "/home/me/app", "There");
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	open_unfolded(&mut app);
	assert_eq!(rows(&app), ["appme", "Here", "There", "appold", "Namesake"]);
	let dirs = app.ui.query_all("#tn-agents .ap-dir").unwrap();
	let marks = app.ui.query_all("#tn-agents .ap-away").unwrap();
	assert_eq!(marks.len(), 1);
	assert!(is_descendant(&app.ui, marks[0], dirs[0]), "the shared project's mark");
	click(&mut app, "#tn-agents .ap-dir");
	assert_eq!(
		app.ui
			.query_all("#tn-agents .ap-dir .ap-away")
			.unwrap()
			.len(),
		1
	);

	// No row names the machine, but its chats are found by it.
	let field = app.agent_panel.field.unwrap();
	field.set_value(&mut app.ui, "devbox");
	app.render();
	assert_eq!(rows(&app), ["appme", "There"]);
}

#[test]
fn a_pinned_chat_stands_before_the_folders_and_stays_so_when_reopened() {
	let mut s = Session::new(Settings::default(), "/tmp".into(), true);
	chat_in(&mut s, None, "/work/app", "One");
	let two = chat_in(&mut s, None, "/work/app", "Two");
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	open_unfolded(&mut app);
	click(&mut app, "#tn-agents > .ap-list > .ap-work > div:last-child .ap-act[data-ap-act='pin']");
	let pinned = tr!("stage.agent_panel.pinned");
	assert_eq!(rows(&app), [&*pinned, "Two", "app", "One"]);

	let saved = crate::session::attach::SavedPane::of(app.session.pane(two).unwrap(), 7);
	let json = serde_json::to_string(&saved).unwrap();
	let saved: crate::session::attach::SavedPane = serde_json::from_str(&json).unwrap();
	assert!(saved.pane(2, 7).agent.thread.unwrap().pinned);

	// The keys pin and let go too, and stay on the chat.
	let node = app
		.ui
		.query_all("#tn-agents .ap-work.pinned .ap-agent")
		.unwrap()[0];
	app.ui.focus(node);
	app.drain_deferred();
	press(&mut app, Key::Char('p'));
	assert_eq!(rows(&app), ["app", "One", "Two"]);
	let focused = assert_roving_aria(&app);
	assert_eq!(text_of(&app, focused), "Two");
}

#[test]
fn a_chat_at_rest_is_archived_and_one_at_work_is_not_offered() {
	let mut r = task_rig();
	open_unfolded(&mut r.app);
	let archive = "#tn-agents .ap-chat .ap-act[data-ap-act='archive']";
	feed_status(&mut r.app.session, r.main, "working");
	r.app.session.poll();
	r.app.render();
	assert!(r.app.ui.query_all(archive).unwrap().is_empty());
	feed_status(&mut r.app.session, r.main, "idle");
	r.app.session.poll();
	r.app.render();
	click(&mut r.app, archive);
	assert!(r.app.session.pane(r.main).is_none());
}

/// Rests the pointer on the first node `selector` finds, past a tooltip's
/// 500 ms too.
fn rest_on(app: &mut Tern, selector: &str) {
	use stencil_ui::{InputEvent, Modifiers, Pointer};

	app.ui.update(app.ui.now + 16.0);
	let node = app.ui.query_all(selector).unwrap()[0];
	let at = app.ui.rect(node).raw().center();
	let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
	app.ui
		.handle_input(InputEvent::PointerMove { x: at.x, y: at.y, pointer, mods });
	app.drain_deferred();
	for _ in 0..40 {
		app.ui.update(app.ui.now + 16.0);
		app.ui.run_callbacks();
		app.drain_deferred();
	}
}

/// What the hover card says, while one shows.
fn hover_card(app: &Tern) -> Option<String> {
	let cards = app.ui.query_all(".ap-card").unwrap();
	cards.first().map(|&card| text_of(app, card))
}

#[test]
fn resting_on_a_chat_tells_its_machine_until_the_pointer_is_on_a_button_or_leaves() {
	let mut s = Session::new(Settings::default(), "/tmp".into(), true);
	let devbox = s.stage_host("me@devbox").unwrap();
	s.set_host_state(devbox, HostState::Connected);
	chat_in(&mut s, Some(devbox), "/home/me/app", "Share links");
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	open_unfolded(&mut app);
	rest_on(&mut app, "#tn-agents .ap-agent");
	let text = hover_card(&app).expect("the chat's card");
	assert!(text.contains("Share links") && text.contains("devbox"), "{text}");
	rest_on(&mut app, "#tn-agents .ap-chat .ap-act");
	assert_eq!(hover_card(&app), None, "a button has none either");
	let tip = app.ui.input().tooltip().map(|tip| tip.text.clone());
	assert_eq!(tip.as_deref(), Some(&*tr!("stage.agent_panel.pin")), "but its own tooltip");
	rest_on(&mut app, "#tn-agents .ap-agent");
	assert!(hover_card(&app).is_some());
	close(&mut app);
	assert_eq!(hover_card(&app), None, "it goes with the sidebar");
}

#[test]
fn resting_on_a_folder_tells_each_machine_that_has_it_and_its_chats_there() {
	let mut s = Session::new(Settings::default(), "/tmp".into(), true);
	chat_in(&mut s, None, "/srv/app", "Here");
	let devbox = s.stage_host("me@devbox").unwrap();
	s.set_host_state(devbox, HostState::Connected);
	chat_in(&mut s, Some(devbox), "/home/me/app", "There");
	chat_in(&mut s, Some(devbox), "/home/me/app", "There too");
	let pinned = chat_in(&mut s, Some(devbox), "/home/me/app", "Kept");
	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	open_unfolded(&mut app);
	act(&mut app, Action::Pin(pinned, true));
	app.render();
	assert_eq!(
		app.ui.query_all("#tn-agents .ap-away").unwrap().len(),
		1,
		"one mark for both remote chats"
	);
	// Folded, the folder shows none of its chats: the card still counts them.
	click(&mut app, "#tn-agents .ap-work:not(.pinned) .ap-dir");
	rest_on(&mut app, "#tn-agents .ap-work:not(.pinned) .ap-dir");
	let machines = app.ui.query_all(".ap-card .ap-card-row").unwrap();
	let machines: Vec<_> = machines.into_iter().map(|row| text_of(&app, row)).collect();
	let chats = |count: usize| tr!("stage.agent_panel.chats", count = count);
	let [here, there] = &machines[..] else {
		panic!("one row a machine: {machines:?}");
	};
	assert!(here.contains(&chats(1)) && here.contains("/srv/app"), "{here}");
	// The pinned one is listed with the pinned, not in its folder.
	assert!(there.contains("devbox") && there.contains(&chats(2)), "{there}");
	assert!(there.contains("/home/me/app"), "{there}");
	rest_on(&mut app, "#tn-agents .ap-work.pinned .ap-dir");
	assert_eq!(hover_card(&app), None, "the pinned chats are no folder");
}

#[test]
fn a_chats_light_is_out_once_its_finish_was_seen() {
	let mut r = task_rig();
	let main = r.main;
	r.app.session.new_tab();
	open_unfolded(&mut r.app);
	let light = |r: &mut TaskRig| {
		redraw(&mut r.app);
		let mark = r.app.ui.query_all("#tn-agents .ap-chat .ap-st").unwrap()[0];
		attr_str(&r.app, mark, "data-task-state").unwrap()
	};
	feed_status(&mut r.app.session, main, "working");
	r.app.session.poll();
	assert_eq!(light(&mut r), "running");
	// At rest until its subagent reports, it isn't done.
	feed_status(&mut r.app.session, main, "working:id=agents/look");
	feed_status(&mut r.app.session, main, "idle");
	r.app.session.poll();
	assert_eq!(light(&mut r), "running");
	feed_status(&mut r.app.session, main, "done");
	feed_status(&mut r.app.session, main, "clear:id=agents/look");
	r.app.session.poll();
	assert_eq!(light(&mut r), "done", "nobody was there");
	// Its program tells of the finish still, until its next turn.
	r.app.session.mark_read(main);
	assert_eq!(state::group_of(r.app.session.pane(main).unwrap()), Group::Done);
	assert_eq!(light(&mut r), "idle");
	feed_status(&mut r.app.session, main, "blocked");
	r.app.session.poll();
	r.app.session.mark_read(main);
	assert_eq!(light(&mut r), "awaiting_approval", "seeing it is no answer");
}

#[test]
fn a_chat_opened_again_is_not_shown_at_work_until_it_says_so() {
	let mut s = Session::new(Settings::default(), PathBuf::from("/tmp/project"), true);
	s.new_tab();
	let id = s.focus_id().unwrap();
	// `tern acp --resume …` runs in the shell, and has reported nothing.
	let line = "tern acp --resume claude:1".to_owned();
	let started = std::time::Instant::now();
	s.pane_mut(id).unwrap().commands.running = Some(crate::session::Running { line, started });
	assert_eq!(state::group_of(s.pane(id).unwrap()), Group::Working, "a command, for all it knows");
	add_chat(&mut s, id, true);
	assert!(!s.pane(id).unwrap().busy());
	assert_eq!(state::group_of(s.pane(id).unwrap()), Group::Idle);
	feed_status(&mut s, id, "working");
	assert_eq!(state::group_of(s.pane(id).unwrap()), Group::Working);
}

#[test]
fn folders_go_by_their_last_name_whichever_system_the_host_runs() {
	for (path, name) in [
		("/srv/work/app", "app"),
		("/", "/"),
		(r"C:\work\app", "app"),
		("C:/work/app/", "app"),
		(r"\\server\share\app", "app"),
		(r"C:\", r"C:\"),
	] {
		assert_eq!(folder_name(Path::new(path)), name, "{path}");
	}
}

#[test]
fn main_session_title_matches_tab_title_and_falls_back_to_first_prompt_only_when_untitled() {
	let cwd = PathBuf::from("/tmp/project");
	let mut s = Session::new(Settings::default(), cwd.clone(), true);
	let main = s.new_agent(cwd, "claude".into(), Some(AgentPlacement::NewTab));
	let _ = add_chat(&mut s, main, true);
	feed_prompt(&mut s, main, "u1", "让 #ubuntu@arm-box-4c24g 帮我读 notes.md");
	// Simulate Claude Code setting the session / tab title via OSC 0/2.
	s.pane_mut(main).unwrap().title = String::from("Ubuntu codex 读取 notes.md 暗号");
	s.focus(main);

	let mut app = Tern::new(s);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	app.render();
	open_unfolded(&mut app);

	let tab_title = app
		.session
		.tab_of(main)
		.map(|i| app.session.tab_title(&app.session.tabs[i]))
		.unwrap();
	let row_title = text_of(&app, app.ui.query_all("#tn-agents .ap-agent .ap-name").unwrap()[0]);
	assert_eq!(tab_title, "Ubuntu codex 读取 notes.md 暗号");
	assert_eq!(
		row_title, tab_title,
		"main session title must match the tab title instead of showing the first prompt"
	);

	// Explicit tab rename also keeps sidebar and tab title identical.
	app.session.rename_tab(Some("暗号联调"));
	app.render();
	let renamed_tab = app
		.session
		.tab_of(main)
		.map(|i| app.session.tab_title(&app.session.tabs[i]))
		.unwrap();
	let renamed_row = text_of(&app, app.ui.query_all("#tn-agents .ap-agent .ap-name").unwrap()[0]);
	assert_eq!(renamed_tab, "暗号联调");
	assert_eq!(renamed_row, renamed_tab);

	// When the tab has no title yet (no tab.name and no pane/surface title),
	// fall back to the first user prompt.
	app.session.rename_tab(None);
	let buf = Arc::new(Mutex::new(Vec::new()));
	let mut screen = stencil_term::Screen::with_config(160, 48, stencil_term::Config {
		surfaces: true,
		..stencil_term::Config::default()
	});
	screen.feed(
		b"\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1],\"app\":\"omp\",\"features\":[\"send\"]}\x1b\\\
		  \x1b_tsp;o;{\"id\":\"s:1\",\"mode\":\"inline\",\"role\":\"omp.session\"}\x1b\\\
		  \x1b_tsp;f;{\"sf\":\"s:1\",\"s\":1,\"ops\":[[\"add\",\"main\",\"s:1\",null,{\"id\":\"main\",\"k\":\"col\"}]]}\x1b\\",
	);
	let p = app.session.pane_mut(main).unwrap();
	p.title.clear();
	p.term = Some(stencil_term::Terminal::remote(screen, Heard(buf), &stencil_term::Inbox::new()));
	feed_prompt(&mut app.session, main, "u1", "Read notes.md first prompt");
	assert!(app.session.pane(main).unwrap().title().is_none());
	app.render();
	let fallback_row = text_of(&app, app.ui.query_all("#tn-agents .ap-agent .ap-name").unwrap()[0]);
	assert_eq!(fallback_row, "Read notes.md first prompt");
}

/// Lets the window draw what the session tells.
fn redraw(app: &mut Tern) {
	for _ in 0..4 {
		app.render();
		let now = app.ui.now + 250.0;
		stencil_window::Doc::tick(app, now);
		stencil_window::update(app, now);
		app.drain_deferred();
	}
}

/// The names on the cards of the agents that the focused chat started.
fn tray(app: &Tern) -> Vec<String> {
	let pane = app
		.stage
		.pane_root(app.session.focus_id().unwrap())
		.unwrap();
	let names = app
		.ui
		.query_all_in(pane, ".sf-tray-hosted [data-role='omp.tray.name']")
		.unwrap();
	names.into_iter().map(|n| text_of(app, n)).collect()
}

#[test]
fn returning_from_a_nested_task_follows_its_parent_across_hosts() {
	let mut r = task_rig();
	let (_, child, _) = r.make_running("Review", "review the change");
	r.app.session.focus(child);
	r.app.session.new_tab();
	let grandchild = r.app.session.focus_id().unwrap();
	add_chat(&mut r.app.session, grandchild, true);
	r.app
		.session
		.register_task(grandchild, Some(child), Some("Check".into()));
	// Last tab visited need not be the parent.
	r.app.session.focus(r.main);
	r.app.session.focus(grandchild);
	open_unfolded(&mut r.app);
	redraw(&mut r.app);
	let current = |app: &Tern| {
		let names = app
			.ui
			.query_all("#tn-agents .ap-line.current .ap-name")
			.unwrap();
		assert_eq!(names.len(), 1);
		text_of(app, names[0])
	};
	assert_eq!(current(&r.app), "Check");
	let parent_row = |app: &Tern, pane| {
		let root = app.stage.pane_root(pane).unwrap();
		app.ui.query_all_in(root, ".sf-parent-chat").unwrap()
	};
	let button = parent_row(&r.app, grandchild)[0];
	let back = r.app.ui.query_all_in(button, ".sf-parent-name").unwrap()[0];
	assert_eq!(text_of(&r.app, back), "Review");
	assert!(r.app.ui.click(button));
	redraw(&mut r.app);
	assert_eq!(r.app.session.focus_id(), Some(child));
	assert_eq!(current(&r.app), "Review");
	let escape = stencil_ui::KeyPress::new(Key::Escape, Default::default());
	assert!(!crate::view::surface::leaves_agent(&r.app, &escape), "a working agent keeps Esc");
	let button = parent_row(&r.app, child)[0];
	assert!(r.app.ui.click(button));
	redraw(&mut r.app);
	assert_eq!(r.app.session.focus_id(), Some(r.main));
	assert!(parent_row(&r.app, r.main).is_empty());
	assert!(r.app.session.pane(child).unwrap().working());
}

#[test]
fn background_tasks_stay_off_the_strip_until_opened_from_agents() {
	let mut r = task_rig();
	let app = &mut r.app;
	app.session.agents.offer(&["codex"]);
	app.session.new_tab();
	let other = app.session.focus_id().unwrap();
	app.session.focus(r.main);
	let previous = app.session.previous_tab();
	let task = api::start(&mut app.session, by(&r.parent), Start {
		node: None,
		cwd: None,
		agent: "codex".into(),
		title: Some("Review".into()),
		prompt: "check the patch".into(),
		watch: false,
		..Start::default()
	})
	.unwrap();
	let child = task_pane(&app.session, &task.chat);
	add_chat(&mut app.session, child, true);
	let strip = |app: &Tern| {
		crate::view::tabbar::tab_nodes(app)
			.into_iter()
			.map(|(id, _)| app.session.tab_by_id(id).unwrap().focus)
			.collect::<Vec<_>>()
	};
	open_unfolded(app);
	assert_eq!(strip(app), [r.main, other]);
	assert_eq!(app.session.previous_tab(), previous);
	// Next and Previous Tab go around the strip, past the child put away.
	for step in [-1, 1] {
		assert_eq!(app.session.cycled_tab(step), app.session.tab_of(other), "{step}");
	}
	click(app, &format!(".ap-child[data-ap-task='{}']", task.id));
	assert_eq!(app.session.focus_id(), Some(child));
	assert!(strip(app).contains(&child));
	app.session.select_numbered_tab(0);
	app.render();
	assert_eq!(app.session.focus_id(), Some(r.main));
	assert!(strip(app).contains(&child), "it stays until the user closes it");
	// Closing it by hand ends neither the chat nor its place under its parent.
	let tab = app
		.session
		.tab_of(child)
		.map(|at| app.session.tabs[at].id)
		.unwrap();
	app.session.focus(child);
	crate::view::guard::close(app, crate::view::guard::Target::Tab(tab));
	assert_eq!(app.session.focus_id(), Some(r.main), "its parent shows in its place");
	assert_eq!(strip(app), [r.main, other]);
	assert!(app.session.pane(child).unwrap().term.is_some());
	let child_row = format!(".ap-child[data-ap-task='{}']", task.id);
	assert!(!app.ui.query_all(&child_row).unwrap().is_empty());
	app.session.focus(other);
	app.session.close_focused();
	assert_eq!(app.session.focus_id(), Some(r.main));
	app.session.close_focused();
	app.render();
	assert_eq!(strip(app), [child], "a chat whose parent closed is accessible");
}

/// A shell glimpsed over a child chat leaves its tab the child's: closing the
/// shell ends that alone, and closing the tab ends neither.
#[test]
fn a_shell_glimpsed_over_a_childs_tab_leaves_it_the_childs() {
	let mut r = task_rig();
	let (_, child, _) = r.make_running("Review", "review");
	let app = &mut r.app;
	let glimpse = |app: &mut Tern| {
		app.session.focus(child);
		app.session.toggle_terminal_glimpse();
		app.render();
		app.session.focus_id().filter(|&id| id != child).unwrap()
	};
	let shell = glimpse(app);
	crate::view::guard::close_focused(app);
	assert!(app.session.pane(shell).is_none());
	assert_eq!(app.session.focus_id(), Some(child), "the chat under it stays");

	let shell = glimpse(app);
	let tab = app.session.tab().unwrap().id;
	crate::view::guard::close(app, crate::view::guard::Target::Tab(tab));
	assert_eq!(app.session.focus_id(), Some(r.main), "its parent shows in its place");
	assert!(app.session.pane(child).is_some() && app.session.pane(shell).is_some());
	let strip = crate::view::tabbar::tab_nodes(app);
	assert!(strip.iter().all(|&(id, _)| id != tab), "it leaves the strip");
	app.session.focus(child);
	assert!(app.session.glimpse().is_none(), "the chat opens without the shell over it");
	app.session.toggle_terminal_glimpse();
	assert_eq!(app.session.focus_id(), Some(shell), "which is there to be shown again");
}

/// A child's tab the user opened is theirs: its agent's archiving leaves it.
#[test]
fn archiving_a_child_the_user_keeps_open_leaves_its_tab() {
	let mut r = task_rig();
	let run = |r: &mut TaskRig, title: &str| {
		let (task, pane, _) = r.make_running(title, title);
		feed_reply(&mut r.app.session, pane, &format!("r-{title}"), "Done");
		feed_status(&mut r.app.session, pane, "done");
		r.app.session.poll();
		(task, pane)
	};
	let (kept, open) = run(&mut r, "Kept");
	let (gone, closed) = run(&mut r, "Gone");
	r.app.session.focus(open);
	r.app.session.focus(r.main);
	for task in [&kept, &gone] {
		api::archive(&mut r.app.session, by(&r.parent), &task.id).unwrap();
	}
	redraw(&mut r.app);
	assert!(r.app.session.pane(open).is_some(), "the user still reads it");
	assert!(r.app.session.pane(closed).is_none());
}

#[test]
fn the_work_tape_opens_the_nested_agents_own_chat_and_shows_its_steps() {
	let mut r = task_rig();
	let (task, pane, _) = r.make_running("Review", "review");
	let there = By { home: host_of(pane), me: Some(&task.chat) };
	let nested = api::start(&mut r.app.session, there, Start {
		agent: "claude".into(),
		title: Some("Review".into()),
		prompt: "review the login flow".into(),
		..Start::default()
	})
	.unwrap();
	let child = task_pane(&r.app.session, &nested.chat);
	add_chat(&mut r.app.session, child, true);
	feed_frame(
		&mut r.app.session,
		child,
		json!([
			["add", "check", "main", null, {"id":"check", "k":"tool", "p":{
				"name":"read", "title":"Read", "target":"login.rs", "at":1_700_000_001_000_u64,
				"status":"done", "took":1000
			}}]
		]),
	);
	feed_frame(
		&mut r.app.session,
		r.main,
		json!([
			["add", "sheet", "layer", null, {"id":"sheet","k":"overlay",
				"p":{"role":"omp.overlay.tape","size":"full","modal":true}, "c":[
					{"id":"tape","k":"col","p":{"role":"omp.tape","now":1_700_000_003_000_u64}}
				]}]
		]),
	);
	redraw(&mut r.app);
	let labels = r.app.ui.query_all(".sf-tape-label").unwrap();
	assert_eq!(labels.len(), 2);
	assert_eq!(r.app.ui.query_all(".sf-tape-origin .ico").unwrap().len(), 2);
	press(&mut r.app, Key::Down);
	redraw(&mut r.app);
	let steps = r.app.ui.query_all(".sf-tape-call").unwrap();
	assert!(
		steps
			.iter()
			.any(|&el| text_of(&r.app, el).contains("login.rs"))
	);
	click(&mut r.app, ".sf-tape-open");
	redraw(&mut r.app);
	assert_eq!(r.app.session.focus_id(), Some(child));
}

#[test]
fn an_agent_shows_in_the_tray_of_the_chat_that_started_it_until_it_is_put_away() {
	let mut r = task_rig();
	let (task, pane, worker) = r.make_running("Tidy up", "tidy up");
	let there = By { home: host_of(pane), me: Some(&task.chat) };
	let below = api::start(&mut r.app.session, there, Start {
		node: None,
		cwd: None,
		agent: "claude".into(),
		title: Some("Look around".into()),
		prompt: "look".into(),
		watch: false,
		..Start::default()
	})
	.unwrap();
	r.app.session.set_test_clock_ms(1_700_000_001_000);
	let (later, ..) = r.make_running("Write tests", "tests");
	redraw(&mut r.app);
	assert_eq!(tray(&r.app), ["Tidy up", "Look around", "Write tests"], "nested after its caller");

	// The called agent's chat shows its own, another chat none.
	r.app.session.focus(pane);
	redraw(&mut r.app);
	assert_eq!(tray(&r.app), ["Look around"]);
	r.app.session.new_tab();
	let other = r.app.session.focus_id().unwrap();
	add_chat(&mut r.app.session, other, true);
	redraw(&mut r.app);
	assert!(tray(&r.app).is_empty());

	r.app.session.focus(r.main);
	redraw(&mut r.app);
	// Written to over its card, the sidebar closed.
	click(&mut r.app, ".sf-tray-hosted .sf-tray-act[data-act='message']");
	redraw(&mut r.app);
	let input = r.app.ui.query_all("#tn-ap-pop input").unwrap()[0];
	r.app.ui.set_input_value(input, "when done");
	click(&mut r.app, "#tn-ap-pop [data-ap-pop-act='send']");
	redraw(&mut r.app);
	assert_eq!(api::read(&r.app.session, &task.id).unwrap().task.queued, 1);
	click(&mut r.app, ".sf-tray-hosted .sf-tray-act[data-act='message']");
	redraw(&mut r.app);
	let input = r.app.ui.query_all("#tn-ap-pop input").unwrap()[0];
	r.app.ui.set_input_value(input, "and the docs");
	click(&mut r.app, "#tn-ap-pop [data-ap-pop-act='steer']");
	redraw(&mut r.app);
	assert_eq!(api::read(&r.app.session, &task.id).unwrap().task.queued, 1);
	let sent = heard(&worker, "send");
	assert_eq!(sent.last().unwrap()["text"], "and the docs");
	assert!(
		heard(&worker, "action")
			.iter()
			.all(|ev| ev["act"] != "interrupt")
	);

	click(&mut r.app, ".sf-tray-hosted .sf-tray-act[data-act='stop']");
	redraw(&mut r.app);
	assert_eq!(api::read(&r.app.session, &task.id).unwrap().task.state, State::Cancelled);
	assert!(
		heard(&worker, "action")
			.iter()
			.any(|ev| ev["act"] == "interrupt")
	);
	let archive = |app: &Tern| {
		let button = ".sf-tray-hosted .sf-tray-act[data-act='archive']";
		app.ui.query_all(button).unwrap().len()
	};
	assert_eq!(archive(&r.app), 0, "the agent it started is still at work");
	api::cancel(&mut r.app.session, By::USER, &below.id).unwrap();
	feed_status(&mut r.app.session, pane, "done");
	redraw(&mut r.app);
	assert!(archive(&r.app) > 0);
	click(&mut r.app, ".sf-tray-hosted .sf-tray-act[data-act='archive']");
	redraw(&mut r.app);
	assert!(!tray(&r.app).contains(&"Tidy up".to_owned()));
	assert!(tray(&r.app).contains(&later.title));
}

/// Has the agent in `pane` ask for `command` as its chat docks it.
fn ask_leave(s: &mut Session, pane: u64, node: &str, command: &str) {
	let button = |key: &str, label: &str| {
		let id = format!("{node}.{key}");
		json!({"id": id, "k": "row", "p": {"role": "omp.btn", "actions": {"click": "click"}}, "c": [
			{"id": format!("{id}.label"), "k": "text", "p": {"text": label}}
		]})
	};
	let request = json!({"id": node, "title": command, "text": command, "complete": true,
		"once": ["0"]});
	feed_frame(
		s,
		pane,
		json!([["add", format!("{node}.dialog"), "dock", null, {
			"id": format!("{node}.dialog"), "k": "col", "p": {"role": "omp.dock.dialog"}, "c": [
				{"id": node, "k": "col", "p": {"role": "omp.overlay.permission", "request": request}, "c": [
					{"id": format!("{node}.q"), "k": "text", "p": {"role": "omp.ask.question", "text": command}},
					{"id": format!("{node}.actions"), "k": "row", "p": {"role": "omp.actions"}, "c": [
						button("deny", "Reject"), button("0", "Allow once"),
					]},
				]},
			]
		}]]),
	);
	feed_status(s, pane, "blocked");
	s.poll();
}

/// What the questions shown in pane `chat` for other agents ask.
fn raised(app: &Tern, chat: u64) -> Vec<String> {
	let pane = app.stage.pane_root(chat).unwrap();
	let asked = "[data-role='omp.ask.question']";
	let shown = app
		.ui
		.query_all_in(pane, &format!(".tn-raised {asked}"))
		.unwrap();
	shown.into_iter().map(|n| text_of(app, n)).collect()
}

/// Lets `seconds` pass.
fn wait(app: &mut Tern, seconds: usize) {
	for _ in 0..seconds {
		redraw(app);
	}
}

#[test]
fn what_an_agent_asks_is_answered_in_the_chat_that_started_it() {
	let mut r = task_rig();
	r.app.session.settings.agents.answer_approvals = false;
	let (_, first, heard_first) = r.make_running("Run tests", "test");
	r.app.session.set_test_clock_ms(1_700_000_001_000);
	let (_, second, heard_second) = r.make_running("Push", "push");
	ask_leave(&mut r.app.session, first, "p1", "cargo test");
	ask_leave(&mut r.app.session, second, "p2", "git push");
	redraw(&mut r.app);
	assert_eq!(raised(&r.app, r.main), ["cargo test"], "one at a time");
	assert_eq!(r.app.session.focus_id(), Some(r.main));
	let cards = |app: &Tern| app.needs.model.stacks(crate::needs::Shelf::Stage).len();
	assert_eq!(cards(&r.app), 0, "it is said once");

	click(&mut r.app, ".sf-excerpt-next");
	redraw(&mut r.app);
	assert_eq!(raised(&r.app, r.main), ["git push"]);
	click(&mut r.app, ".tn-raised [data-id='p2.0']");
	redraw(&mut r.app);
	assert_eq!(heard(&heard_second, "action")[0]["id"], "p2.0");
	assert!(heard(&heard_first, "action").is_empty());
	feed_frame(&mut r.app.session, second, json!([["del", "p2.dialog"]]));
	feed_status(&mut r.app.session, second, "working");
	r.app.session.poll();
	redraw(&mut r.app);
	assert_eq!(raised(&r.app, r.main), ["cargo test"], "the other waits still");

	// Its own chat in sight asks it itself.
	click(&mut r.app, ".sf-excerpt-act[data-act='open']");
	redraw(&mut r.app);
	assert_eq!(r.app.session.focus_id(), Some(first));
	assert!(r.app.ui.query_all(".tn-raised").unwrap().is_empty());
	r.app.session.focus(r.main);
	redraw(&mut r.app);
	assert_eq!(raised(&r.app, r.main), ["cargo test"]);

	// Put aside it waits on its card, a press on which brings it back.
	click(&mut r.app, ".sf-excerpt-act[data-act='later']");
	redraw(&mut r.app);
	assert!(raised(&r.app, r.main).is_empty());
	assert_eq!(cards(&r.app), 1);
	click(&mut r.app, ".sf-tray-hosted");
	wait(&mut r.app, 1);
	assert_eq!(raised(&r.app, r.main), ["cargo test"]);
}

#[test]
fn a_press_on_its_way_as_a_question_comes_answers_nothing() {
	let mut r = task_rig();
	r.app.session.settings.agents.answer_approvals = false;
	let (_, pane, worker) = r.make_running("Run tests", "test");
	ask_leave(&mut r.app.session, pane, "p1", "cargo test");
	r.app.render();
	let frame = |app: &mut Tern| {
		let now = app.ui.now + 16.0;
		stencil_window::Doc::tick(app, now);
		stencil_window::update(app, now);
	};
	while raised(&r.app, r.main).is_empty() {
		frame(&mut r.app);
	}
	click(&mut r.app, ".tn-raised [data-id='p1.0']");
	redraw(&mut r.app);
	assert!(heard(&worker, "action").is_empty());
	click(&mut r.app, ".tn-raised [data-id='p1.0']");
	redraw(&mut r.app);
	assert_eq!(heard(&worker, "action").len(), 1);
}

#[test]
fn the_user_is_asked_once_the_agent_that_may_answer_does_not() {
	let mut r = task_rig();
	let task = api::start(&mut r.app.session, by(&r.parent), Start {
		node: Some("me@devbox".into()),
		agent: "codex".into(),
		title: Some("Run tests".into()),
		prompt: "test".into(),
		watch: true,
		..Start::default()
	})
	.unwrap();
	let pane = task_pane(&r.app.session, &task.chat);
	let _worker = add_chat(&mut r.app.session, pane, true);
	r.app.session.poll();
	feed_prompt(&mut r.app.session, pane, "p-1", "test");
	feed_status(&mut r.app.session, pane, "working");
	r.app.session.poll();
	redraw(&mut r.app);
	// The user is in another chat, and in another app.
	r.app.session.new_tab();
	notices::phase(&mut r.app, AppPhase::Background);
	let called = |app: &Tern| {
		let cards = app.needs.model.stacks(crate::needs::Shelf::Stage).len();
		(cards, notices::posted(app, pane))
	};
	ask_leave(&mut r.app.session, pane, "p1", "cargo test");
	r.app.session.poll();
	redraw(&mut r.app);
	// Woken for it, the agent that started it is at work on the answer.
	feed_status(&mut r.app.session, r.main, "working");
	r.app.session.poll();
	wait(&mut r.app, 10);
	assert_eq!(called(&r.app), (0, false), "nothing calls for what it answers");
	// It stopped without one.
	feed_status(&mut r.app.session, r.main, "done");
	r.app.session.poll();
	redraw(&mut r.app);
	assert_eq!(called(&r.app), (0, false), "it is given a moment");
	wait(&mut r.app, 3);
	assert_eq!(called(&r.app), (1, true));
	r.app.session.focus(r.main);
	redraw(&mut r.app);
	assert_eq!(raised(&r.app, r.main), ["cargo test"]);
	assert_eq!(called(&r.app).0, 0, "it is said once");
}

/// omp asks in the tool's own place in its transcript, with no dialog over
/// its composer.
#[test]
fn a_tool_that_asks_in_its_transcript_is_answered_from_the_parents_chat_too() {
	let mut r = task_rig();
	r.app.session.settings.agents.answer_approvals = false;
	let (_, pane, worker) = r.make_running("Tidy up", "tidy up");
	feed_frame(
		&mut r.app.session,
		pane,
		json!([["add", "t1", "main", null, {
			"id": "t1", "k": "tool", "p": {"title": "bash", "target": "rm -rf build", "status": "ask"}
		}]]),
	);
	feed_status(&mut r.app.session, pane, "blocked");
	r.app.session.poll();
	redraw(&mut r.app);
	let framed = r
		.app
		.ui
		.query_all(".tn-raised .sf-excerpt-frame [data-id='t1']")
		.unwrap();
	assert!(text_of(&r.app, framed[0]).contains("rm -rf build"));
	assert_eq!(
		r.app
			.ui
			.query_all(".tn-raised .sf-excerpt-head")
			.unwrap()
			.len(),
		1
	);
	click(&mut r.app, ".tn-raised .sf-tool-ask-btn");
	redraw(&mut r.app);
	assert_eq!(heard(&worker, "action")[0]["id"], "t1");
}
