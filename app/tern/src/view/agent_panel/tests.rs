use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::json;

use super::*;
use crate::{
	plugins::ops::agents,
	session::{
		orchestration::api::{self, ChatRef, Start, State},
		tests::{Heard, heard},
	},
	settings::{AgentPlacement, Settings},
	view::phone_sheet,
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
			"id": node, "k": "col", "p": {"role": "omp.overlay.permission"}, "c": [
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

impl TaskRig {
	fn start(&mut self, title: &str, prompt: &str) -> api::Task {
		api::start(&mut self.app.session, &self.parent, Start {
			node:   Some("me@devbox".into()),
			cwd:    None,
			agent:  "codex".into(),
			title:  Some(title.into()),
			prompt: prompt.into(),
			watch:  false,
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
			.map(|&n| text_of(&self.app, n))
			.unwrap_or_default()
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
	assert_eq!(app.ui.query_all(".ap-machine").unwrap().len(), 2);
	click(&mut app, ".ap-machine:first-child .ap-agent");
	assert_eq!(app.session.focus_id(), Some(parent));
	click(&mut app, ".ap-child");
	assert_eq!(app.session.focus_id(), Some(child));
	assert_eq!(app.session.current_host(), host);
	click(&mut app, ".ap-machine:first-child .ap-dir");
	assert_eq!(app.session.focus_id(), Some(parent));
	click(&mut app, "#tn-agents-toggle");
	assert_eq!(app.session.focus_id(), Some(parent));
	assert!(app.session.pane(child).is_some());
}

#[test]
fn shell_only_directories_and_empty_host_folds_are_omitted_and_search_folds_work() {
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

	assert_eq!(app.ui.query_all("#tn-agents .ap-dir").unwrap().len(), 1);
	assert_eq!(
		app.ui
			.query_all("#tn-agents .ap-machine:nth-child(2) .ap-fold")
			.unwrap()
			.len(),
		0
	);
	assert_eq!(
		app.ui
			.query_all("#tn-agents .ap-machine:first-child .ap-fold")
			.unwrap()
			.len(),
		2
	);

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
	let focused = assert_roving_aria(&app);
	assert!(app.ui.has_class(focused, "ap-agent"), "opens focused on active agent");
	assert_eq!(attr_str(&app, focused, "aria-level").as_deref(), Some("3"));
	assert_eq!(attr_str(&app, focused, "aria-expanded").as_deref(), Some("true"));

	press(&mut app, Key::Home);
	let machine = assert_roving_aria(&app);
	assert!(app.ui.has_class(machine, "ap-host"));
	assert_eq!(attr_str(&app, machine, "aria-level").as_deref(), Some("1"));
	assert_eq!(attr_str(&app, machine, "aria-expanded").as_deref(), Some("true"));

	press(&mut app, Key::Left);
	let machine = assert_roving_aria(&app);
	assert!(app.ui.has_class(machine, "ap-host"), "Left collapse keeps focus on host");
	assert_eq!(attr_str(&app, machine, "aria-expanded").as_deref(), Some("false"));
	assert_eq!(
		app.ui
			.query_all("#tn-agents .ap-machine:first-child .ap-dir")
			.unwrap()
			.len(),
		0
	);

	press(&mut app, Key::Right);
	let machine = assert_roving_aria(&app);
	assert!(app.ui.has_class(machine, "ap-host"), "Right expand keeps focus on host");
	assert_eq!(attr_str(&app, machine, "aria-expanded").as_deref(), Some("true"));

	press(&mut app, Key::Right);
	let dir = assert_roving_aria(&app);
	assert!(app.ui.has_class(dir, "ap-dir"), "Right on expanded host enters directory");
	assert_eq!(attr_str(&app, dir, "aria-level").as_deref(), Some("2"));

	press(&mut app, Key::Down);
	let agent_node = assert_roving_aria(&app);
	assert!(app.ui.has_class(agent_node, "ap-agent"));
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
	assert_eq!(attr_str(&app, child_node, "aria-level").as_deref(), Some("4"));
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

	Command::Agents.run(&mut app);

	assert_eq!(app.ui.query_all("#tn-agents .ap-agent").unwrap().len(), 1);
	assert_eq!(app.ui.query_all("#tn-agents .ap-dir").unwrap().len(), 1);
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 4);
	assert_eq!(
		app.ui
			.query_all("#tn-agents .ap-machine:nth-child(2) .ap-dir")
			.unwrap()
			.len(),
		0,
		"remote host must not duplicate delegated subtask as top-level folder"
	);

	let child_nodes = app.ui.query_all("#tn-agents .ap-child").unwrap();
	assert_eq!(attr_str(&app, child_nodes[2], "aria-level").as_deref(), Some("4"));
	assert_eq!(attr_str(&app, child_nodes[2], "aria-expanded").as_deref(), Some("true"));
	assert_eq!(attr_str(&app, child_nodes[3], "aria-level").as_deref(), Some("5"));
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
	assert_eq!(app.ui.query_all("#tn-agents .ap-agent").unwrap().len(), 3);
	assert_eq!(app.ui.query_all("#tn-agents .ap-child").unwrap().len(), 1);
	assert_eq!(
		app.ui
			.query_all("#tn-agents .ap-machine:nth-child(2) .ap-agent")
			.unwrap()
			.len(),
		1
	);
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
	assert!(app.ui.has_class(focused, "ap-agent"));

	press(&mut app, Key::Down);
	let next = assert_roving_aria(&app);
	assert!(app.ui.has_class(next, "ap-child"), "arrow key works immediately after command open");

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
	api::cancel(&mut r.app.session, &api::Caller::User, &t_cancelled.id).unwrap();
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
		&api::Caller::Agent(r.parent.clone()),
		&busy_ref,
		"queued next".into(),
		api::Delivery::Queue,
		false,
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
	let t_offline = api::start(&mut r.app.session, &r.parent, Start {
		node:   Some("me@gpu-01".into()),
		cwd:    None,
		agent:  "codex".into(),
		title:  Some("Offline task".into()),
		prompt: "train model".into(),
		watch:  false,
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
	Command::Agents.run(&mut r.app);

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
	// result) + optional cancel. Follow-up & open pane live in popovers / keys.
	assert_eq!(r.acts_for(&t_queued.id), ["cancel"]);
	assert_eq!(r.acts_for(&t_starting.id), ["cancel"]);
	assert_eq!(r.acts_for(&t_running.id), ["result", "cancel"]);
	assert_eq!(r.acts_for(&t_approval.id), ["approve", "cancel"]);
	assert_eq!(r.acts_for(&t_offline.id), ["result", "cancel"]);
	assert_eq!(r.acts_for(&t_done.id), ["result"]);
	assert_eq!(r.acts_for(&t_failed.id), ["result"]);
	assert_eq!(r.acts_for(&t_cancelled.id), ["result"]);

	// Same-host subtask omits machine prefix; remote-host subtask keeps it.
	let queued_name = text_of(
		&r.app,
		r.app
			.ui
			.query_all(&format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-name", t_queued.id))
			.unwrap()[0],
	);
	let local_name = r.app.session.hosts()[0].name.clone();
	assert!(
		!queued_name.starts_with(&format!("{local_name} · ")),
		"same-host subtask must omit machine prefix, got: {queued_name}"
	);
	let remote_name = text_of(
		&r.app,
		r.app
			.ui
			.query_all(&format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-name", t_running.id))
			.unwrap()[0],
	);
	assert!(
		remote_name.starts_with("devbox · "),
		"cross-host subtask must show machine prefix, got: {remote_name}"
	);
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

	Command::Agents.run(&mut r.app);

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

	// Choosing "Allow for session" (`opt:1`) answers as Caller::User and closes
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

	Command::Agents.run(&mut r.app);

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
	// (no Open pane button in Follow-up popover), then send as Caller::User.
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

	// Cancel action cancels the running task as Caller::User.
	let cancel_sel =
		format!("#tn-agents .ap-subline[data-ap-task='{}'] .ap-act[data-ap-act='cancel']", t_run.id);
	click(&mut r.app, &cancel_sel);
	assert_eq!(api::read(&r.app.session, &t_run.id).unwrap().task.state, State::Cancelled);
	assert_eq!(r.state_attr_for(&t_run.id).as_deref(), Some("cancelled"));
	assert!(!r.acts_for(&t_run.id).contains(&"cancel".to_owned()));
}

#[test]
fn keyboard_drives_subtask_actions_popovers_and_escape_with_valid_aria() {
	let mut r = task_rig();
	let (task, pane, _) = r.make_running("Schema check", "audit tables");
	feed_reply(&mut r.app.session, pane, "r1", "Indexes look clean.");
	feed_status(&mut r.app.session, pane, "done");
	r.app.session.poll();

	Command::Agents.run(&mut r.app);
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
	let t_off = api::start(&mut r.app.session, &r.parent, Start {
		node:   Some("me@gpu-02".into()),
		cwd:    None,
		agent:  "codex".into(),
		title:  Some("GPU job".into()),
		prompt: "train".into(),
		watch:  false,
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

	Command::Agents.run(&mut r.app);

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
