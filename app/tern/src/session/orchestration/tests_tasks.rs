//! Delegated tasks from the asking chat's side: what each agent is sent,
//! what the ledger says and how often the parent is woken.

use std::{
	path::Path,
	sync::Arc,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde_json::json;
use stencil_encoding::base64::{Engine as _, STANDARD};

use super::{
	Chat,
	api::{self, By, ChatRef, Delivery, Error, Reason, Reply, Shown, Start, State, Task},
	ledger::{self, Mark, Op, Wake, WakeItem},
	tasks::{GATHER_MAX_MS, GATHER_MS, turn_view},
};
use crate::{
	daemon::{
		agents::Operation,
		client::{self, Client, Welcome},
		identity::Identity,
		wire::{self, ClientKind},
	},
	plugins::ops::agents::{self, Turn},
	session::{
		Session,
		hosts::{self, HostId, HostState, LOCAL},
		tests::{Heard, heard},
	},
	settings::Settings,
	view::sessworld::operate,
};

pub(super) type Log = Arc<Mutex<Vec<u8>>>;

pub(crate) fn add_chat(s: &mut Session, id: u64, sendable: bool) -> Arc<Mutex<Vec<u8>>> {
	let buf = Arc::new(Mutex::new(Vec::new()));
	s.pane_mut(id).unwrap().term =
		Some(crate::view::surface::omp_chat(json!({"sendable": sendable}), Heard(buf.clone())));
	buf
}

pub(super) fn frame(s: &mut Session, id: u64, ops: serde_json::Value) {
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

pub(crate) fn prompt(s: &mut Session, id: u64, node: &str, text: &str) {
	frame(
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

pub(crate) fn reply(s: &mut Session, id: u64, node: &str, text: &str) {
	frame(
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

pub(crate) fn status(s: &mut Session, id: u64, state: &str) {
	let term = s.pane_mut(id).unwrap().term.as_mut().expect("terminal");
	term
		.screen_mut()
		.feed(format!("\x1b]7501;state={state}:app=omp\x07").as_bytes());
}

/// A window with a main agent's chat in focus, and `me@devbox`, which runs
/// Codex.
struct Rig {
	s:      Session,
	main:   u64,
	log:    Log,
	parent: ChatRef,
	devbox: HostId,
}

fn rig() -> Rig {
	let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
	s.set_test_clock_ms(0);
	let main = s.focus_id().unwrap();
	let log = add_chat(&mut s, main, true);
	let devbox = s.stage_host("me@devbox").unwrap();
	s.set_host_state(devbox, HostState::Connected);
	s.new_space_on(devbox, None);
	s.hear_host_prefs(devbox, r#"{"available_agents":[["codex","Codex"]]}"#, String::new());
	s.focus(main);
	let parent = api::chat_ref(&mut s, main).unwrap();
	Rig { s, main, log, parent, devbox }
}

/// The agent of `chat`, on this machine.
pub(super) const fn by(chat: &ChatRef) -> By<'_> {
	By { home: LOCAL, me: Some(chat) }
}

/// The state of the task an operation answered with.
fn stands(shown: Result<Shown, Error>) -> State {
	match shown {
		Ok(Shown::Task(task)) => task.state,
		shown => panic!("no task: {shown:?}"),
	}
}

impl Rig {
	fn start(&mut self, prompt: &str) -> Result<Task, Error> {
		self.start_on("codex", prompt)
	}

	fn start_on(&mut self, agent: &str, prompt: &str) -> Result<Task, Error> {
		let home = self
			.s
			.chat_pane(&self.parent)
			.map_or(LOCAL, |p| hosts::host_of(p.id));
		let by = By { home, me: Some(&self.parent) };
		api::start(&mut self.s, by, Start {
			node: Some("me@devbox".into()),
			cwd: None,
			agent: agent.into(),
			title: None,
			prompt: prompt.into(),
			watch: true,
			..Start::default()
		})
	}

	fn agent(&self) -> ChatRef {
		self.parent.clone()
	}

	fn pane(&self, task: &Task) -> u64 {
		pane_of(&self.s, &task.chat)
	}

	fn at(&self, task: &Task) -> Task {
		api::read(&self.s, &task.id).unwrap().task
	}

	/// A task whose prompt reached its agent, that agent's pane and log.
	fn running(&mut self, text: &str) -> (Task, u64, Log) {
		self.running_on("codex", text)
	}

	fn running_on(&mut self, agent: &str, text: &str) -> (Task, u64, Log) {
		let task = self.start_on(agent, text).unwrap();
		let pane = self.pane(&task);
		let log = add_chat(&mut self.s, pane, true);
		self.s.poll();
		assert_eq!(texts(&log), [text]);
		prompt(&mut self.s, pane, &format!("p-{}", task.id), text);
		status(&mut self.s, pane, "working");
		self.s.poll();
		assert_eq!(self.at(&task).state, State::Running);
		(task, pane, log)
	}

	/// The parent took up what it was woken for, and is done with it.
	fn parent_rests(&mut self) {
		for state in ["working", "done"] {
			status(&mut self.s, self.main, state);
			self.s.poll();
		}
	}

	fn finish(&mut self, pane: u64, node: &str, text: &str) {
		reply(&mut self.s, pane, node, text);
		status(&mut self.s, pane, "done");
		gather(&mut self.s);
	}
}

/// Moves `s`'s clock on by `ms`.
fn tick(s: &mut Session, ms: u64) {
	let now = s.test_clock_ms.unwrap();
	s.set_test_clock_ms(now + ms);
	s.poll();
}

/// Polls `s` until what ended had its moment to gather.
pub(super) fn gather(s: &mut Session) {
	s.poll();
	tick(s, GATHER_MS);
}

fn pane_of(s: &Session, chat: &ChatRef) -> u64 {
	s.chat_pane(chat).expect("the task's chat").id
}

/// The prompts sent since the last call.
pub(super) fn texts(log: &Log) -> Vec<String> {
	heard(log, "send")
		.iter()
		.map(|event| event["text"].as_str().unwrap().to_owned())
		.collect()
}

#[test]
fn a_started_agent_gets_its_prompt_and_its_parent_only_hears_where_to_read() {
	let mut r = rig();
	let task = r.start("check types\nin lib").unwrap();
	assert_eq!((task.title.as_str(), task.node.as_str()), ("check types", "me@devbox"));
	assert_eq!((task.state, task.persists), (State::Starting, false));
	assert_eq!(r.s.focus_id(), Some(r.main), "the focus stays");
	let pane = r.pane(&task);
	assert_eq!(hosts::host_of(pane), r.devbox);
	assert_eq!(r.s.pane(pane).unwrap().agent.command.as_deref(), Some("tern acp codex"));
	let worker = add_chat(&mut r.s, pane, true);
	r.s.poll();
	assert_eq!(texts(&worker), ["check types\nin lib"]);
	prompt(&mut r.s, pane, "p1", "check types\nin lib");
	r.finish(pane, "r1", "all of them hold");
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1);
	assert!(sent[0].contains(&task.id) && sent[0].contains("check types"));
	assert!(tern_mentions::wake(&sent[0]).is_some());
	assert!(!sent[0].contains("all of them hold"));
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.reply.as_deref(), Some("all of them hold"));
	assert_eq!((read.task.state, read.task.watched), (State::Done, false));
	assert!(!r.s.pane(pane).unwrap().agent.pending, "it is free though it never reported work");
	r.s.poll();
	assert!(texts(&r.log).is_empty() && texts(&worker).is_empty());
}

#[test]
fn tasks_that_end_while_the_parent_works_wake_it_once_when_it_rests() {
	let mut r = rig();
	let (a, pane_a, _) = r.running("first");
	let (b, pane_b, _) = r.running("second");
	let main = r.main;
	status(&mut r.s, main, "working");
	r.finish(pane_a, "ra", "one");
	r.finish(pane_b, "rb", "two");
	assert!(texts(&r.log).is_empty(), "never mid-turn");
	status(&mut r.s, main, "done");
	r.s.poll();
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1);
	assert!(sent[0].contains(&a.id) && sent[0].contains(&b.id));
}

#[test]
fn a_finished_task_does_not_wait_for_one_still_at_work() {
	let mut r = rig();
	let (done, pane, _) = r.running("quick");
	let (_, slow, _) = r.running("slow");
	reply(&mut r.s, pane, "ra", "one");
	status(&mut r.s, pane, "done");
	r.s.poll();
	assert!(texts(&r.log).is_empty(), "a moment for what ends with it");
	tick(&mut r.s, GATHER_MS);
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1);
	assert!(sent[0].contains(&done.id) && !sent[0].contains("slow"));
	// It takes that up, and rests again.
	let main = r.main;
	status(&mut r.s, main, "working");
	r.s.poll();
	status(&mut r.s, main, "done");
	// One whose screen is on its way back is waited for, but not for long.
	let (_, pane, _) = r.running("quick again");
	disconnect(&mut r.s, r.devbox, slow);
	r.s.set_host_state(r.devbox, HostState::Connected);
	reply(&mut r.s, pane, "rb", "two");
	status(&mut r.s, pane, "done");
	gather(&mut r.s);
	assert!(texts(&r.log).is_empty());
	tick(&mut r.s, GATHER_MAX_MS);
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn tasks_ending_moments_apart_wake_their_parent_once() {
	let mut r = rig();
	let (a, pane_a, _) = r.running("first");
	let (b, pane_b, _) = r.running("second");
	reply(&mut r.s, pane_a, "ra", "one");
	status(&mut r.s, pane_a, "done");
	r.s.poll();
	tick(&mut r.s, GATHER_MS / 2);
	assert!(texts(&r.log).is_empty());
	// It stopped, and its last frame is still to come.
	status(&mut r.s, pane_b, "done");
	tick(&mut r.s, GATHER_MS);
	assert!(texts(&r.log).is_empty());
	reply(&mut r.s, pane_b, "rb", "two");
	r.s.poll();
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1);
	assert!(sent[0].contains(&a.id) && sent[0].contains(&b.id));
}

/// What a chat puts under the last reply of a turn its user stopped.
fn abort(s: &mut Session, pane: u64, reply: &str) {
	let id = format!("{reply}.abort");
	let mark = json!({"id": id, "k": "text", "p": {
		"role": "omp.assistant.abort", "spans": [{"t": "Interrupted", "s": "error"}]
	}});
	frame(s, pane, json!([["add", id, reply, null, mark]]));
	status(s, pane, "idle");
	gather(s);
}

#[test]
fn a_turn_its_user_stopped_is_interrupted_and_keeps_what_was_said() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	reply(&mut r.s, pane, "part", "half of it");
	abort(&mut r.s, pane, "part");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::UserStopped)));
	assert_eq!(read.reply.as_deref(), Some("half of it"));
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1);
	assert!(sent[0].contains(stencil_i18n::tr!("stage.tasks.wake_user_stopped").as_ref()));
	assert!(!sent[0].contains(stencil_i18n::tr!("stage.tasks.wake_completed").as_ref()));

	// Stopped before it said anything: there is no reply.
	let (task, pane, _) = r.running("more work");
	reply(&mut r.s, pane, "nothing", "");
	abort(&mut r.s, pane, "nothing");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.reason, read.reply), (Some(Reason::UserStopped), None));
}

/// Its user writes `text` into the chat of `pane`, whose agent takes it up.
fn goes_on(s: &mut Session, pane: u64, node: &str, text: &str) {
	prompt(s, pane, node, text);
	status(s, pane, "working");
	s.poll();
}

#[test]
fn a_task_goes_on_with_its_chat_after_its_user_stopped_it() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	reply(&mut r.s, pane, "part", "half of it");
	abort(&mut r.s, pane, "part");
	assert_eq!(r.at(&task).reason, Some(Reason::UserStopped));
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();
	tick(&mut r.s, 60_000);
	assert_eq!(r.at(&task).state, State::Failed, "nothing more happened");

	goes_on(&mut r.s, pane, "more", "go on, but shorter");
	let at = r.at(&task);
	assert_eq!((at.state, at.reason, at.ended_ms), (State::Running, None, None));
	// What it asks meanwhile is the task's.
	permission(&mut r.s, pane, "perm", &SHEET);
	r.s.poll();
	assert_eq!(r.at(&task).state, State::AwaitingApproval);
	assert!(texts(&r.log)[0].contains(stencil_i18n::tr!("stage.tasks.wake_approval").as_ref()));
	r.parent_rests();
	frame(&mut r.s, pane, json!([["del", "perm"]]));
	status(&mut r.s, pane, "working");
	r.s.poll();
	r.finish(pane, "whole", "all of it");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("all of it")));
	assert_eq!(read.note.as_deref(), Some(stencil_i18n::tr!("stage.tasks.note_taken").as_ref()));
	// It was told of no result before.
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1);
	assert!(sent[0].contains(stencil_i18n::tr!("stage.tasks.wake_completed").as_ref()), "{sent:?}");
	r.parent_rests();

	// What they talk about in there from now on is theirs.
	goes_on(&mut r.s, pane, "chat", "and what is a mutex?");
	assert_eq!(r.at(&task).state, State::Running);
	r.finish(pane, "talk", "a lock");
	assert_eq!(r.at(&task).state, State::Done);
	assert!(texts(&r.log).is_empty());
	// A result asked for again is one of the parent's own.
	let me = r.agent();
	api::send(&mut r.s, by(&me), &task.id, "again".into(), Delivery::Queue, true, None).unwrap();
	prompt(&mut r.s, pane, "again", "again");
	r.finish(pane, "last", "once more");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.reply.as_deref(), read.note), (Some("once more"), None));
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn a_task_stopped_and_gone_on_with_at_once_never_ends_in_between() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	reply(&mut r.s, pane, "nothing", "");
	let mark = json!({"id": "cut", "k": "text", "p": {"role": "omp.assistant.abort"}});
	frame(&mut r.s, pane, json!([["add", "cut", "nothing", null, mark]]));
	goes_on(&mut r.s, pane, "more", "use the other branch");
	assert_eq!(r.at(&task).state, State::Running);
	r.finish(pane, "done", "used it");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("used it")));
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1, "{sent:?}");
	assert!(sent[0].contains(stencil_i18n::tr!("stage.tasks.wake_completed").as_ref()));
	r.parent_rests();

	// The same between two looks of the window.
	let (task, pane, _) = r.running("other work");
	reply(&mut r.s, pane, "none", "");
	let mark = json!({"id": "cut2", "k": "text", "p": {"role": "omp.assistant.abort"}});
	frame(&mut r.s, pane, json!([["add", "cut2", "none", null, mark]]));
	prompt(&mut r.s, pane, "quick", "just say yes");
	r.finish(pane, "yes", "yes");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("yes")));
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn a_task_stopped_again_after_it_went_on_stands_as_stopped() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	reply(&mut r.s, pane, "one", "half");
	abort(&mut r.s, pane, "one");
	texts(&r.log);
	r.parent_rests();
	goes_on(&mut r.s, pane, "more", "go on");
	reply(&mut r.s, pane, "two", "three quarters");
	abort(&mut r.s, pane, "two");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::UserStopped)));
	assert_eq!(read.reply.as_deref(), Some("three quarters"));
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn a_cancelled_task_stays_so_until_its_chat_goes_on() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	let me = r.agent();
	api::cancel(&mut r.s, by(&me), &task.id).unwrap();
	// The agent takes its time to stop.
	for _ in 0..5 {
		tick(&mut r.s, 1_000);
	}
	assert_eq!(r.at(&task).state, State::Cancelled);
	reply(&mut r.s, pane, "part", "half");
	abort(&mut r.s, pane, "part");
	tick(&mut r.s, 60_000);
	assert_eq!(r.at(&task).state, State::Cancelled);
	goes_on(&mut r.s, pane, "mine", "finish it for me");
	assert_eq!(r.at(&task).state, State::Running);
	// It is the user's now: it takes no room of the parent's, which cancelled
	// it itself and hears nothing.
	assert!(texts(&r.log).is_empty());
	r.finish(pane, "whole", "there");
	assert_eq!(r.at(&task).state, State::Done);
	assert!(texts(&r.log).is_empty());
	api::archive(&mut r.s, by(&me), &task.id).unwrap();
	assert!(r.s.pane(pane).is_some(), "and theirs to close");
}

/// What the parent of a task is told of `count` commands its agent left
/// running; `again`: and that it is woken once that agent went on.
fn left(count: u32, again: bool) -> String {
	if again {
		stencil_i18n::tr!("stage.tasks.left_goes_on", count = count)
	} else {
		stencil_i18n::tr!("stage.tasks.left_running", count = count)
	}
}

/// A Claude Code or Codex task that said "it builds" and rests, with `cards`
/// on its chat's tray.
fn builds(r: &mut Rig, agent: &str, cards: &[(&str, &str, &str)]) -> (Task, u64) {
	let offered = r#"{"available_agents":[["codex","Codex"],["claude","Claude"]]}"#;
	r.s.hear_host_prefs(r.devbox, offered, String::new());
	let (task, pane, _) = r.running_on(agent, "build it in the background");
	tray(&mut r.s, pane, cards);
	r.finish(pane, &format!("first-{}", task.id), "it builds");
	assert_eq!(r.at(&task).state, State::Done, "no command holds it open");
	(task, pane)
}

const BUILD: (&str, &str, &str) = ("job", "build", "running");

#[test]
fn an_agent_that_goes_on_by_itself_has_its_task_go_on() {
	// Its command still runs as its turn ends, or there is none on the tray.
	for runs in [true, false] {
		let mut r = rig();
		let (task, pane) = builds(&mut r, "claude", if runs { &[BUILD] } else { &[] });
		let sent = texts(&r.log);
		assert_eq!(sent.len(), 1);
		assert_eq!(sent[0].contains(&left(1, true)), runs, "{sent:?}");
		let read = api::read(&r.s, &task.id).unwrap();
		assert_eq!(
			(read.task.background, read.note),
			if runs {
				(Some(1), Some(left(1, true)))
			} else {
				(None, None)
			}
		);
		assert_eq!(note(&r.s, &task).contains(" background=1"), runs);
		r.parent_rests();
		// It is done, and its agent takes that up unasked.
		tick(&mut r.s, 60_000);
		tray(&mut r.s, pane, &[]);
		status(&mut r.s, pane, "working");
		r.s.poll();
		assert_eq!(r.at(&task).state, State::Done, "that may be a moment's");
		tick(&mut r.s, 2_000);
		let at = r.at(&task);
		assert_eq!((at.state, at.watched, at.background), (State::Running, runs, None));
		r.finish(pane, "second", "it is built");
		let read = api::read(&r.s, &task.id).unwrap();
		assert_eq!((read.task.state, read.last.as_deref()), (State::Done, Some("it is built")));
		assert_eq!(read.note, None, "nobody took it over");
		let sent = texts(&r.log);
		assert_eq!(sent.len(), usize::from(runs), "{sent:?}");
		assert!(
			sent
				.iter()
				.all(|told| told.contains(&task.id) && !told.contains(&left(1, true)))
		);
		r.parent_rests();
		tick(&mut r.s, 60_000);
		assert!(texts(&r.log).is_empty(), "once for each end");
	}
}

#[test]
fn what_an_agent_says_of_its_command_in_no_time_is_heard_too() {
	// The window sees it at work for a moment, or only that it was.
	for seen in [true, false] {
		let mut r = rig();
		let (task, pane) = builds(&mut r, "claude", &[BUILD]);
		assert_eq!(texts(&r.log).len(), 1);
		r.parent_rests();
		tick(&mut r.s, 60_000);
		tray(&mut r.s, pane, &[]);
		status(&mut r.s, pane, "working");
		if seen {
			r.s.poll();
			tick(&mut r.s, 500);
		}
		r.finish(pane, "second", "it is built");
		let at = r.at(&task);
		assert_eq!((at.state, at.turn), (State::Done, 2));
		assert_eq!(texts(&r.log).len(), 1, "{seen}");
	}
}

#[test]
fn an_agent_that_goes_on_by_itself_and_asks_at_once_wakes_its_parent() {
	let mut r = rig();
	let (task, pane) = builds(&mut r, "claude", &[BUILD]);
	texts(&r.log);
	r.parent_rests();
	tray(&mut r.s, pane, &[]);
	status(&mut r.s, pane, "working");
	r.s.poll();
	permission(&mut r.s, pane, "perm", &SHEET);
	// Nothing more comes of its chat until someone answers.
	assert!(r.s.waiting_for_reply_frame());
	tick(&mut r.s, 2_000);
	assert_eq!(r.at(&task).state, State::AwaitingApproval);
	let sent = texts(&r.log);
	assert!(sent[0].contains(stencil_i18n::tr!("stage.tasks.wake_approval").as_ref()), "{sent:?}");
}

#[test]
fn a_command_that_never_ends_leaves_its_task_done() {
	// Codex takes up what comes of one only with its next prompt.
	for (agent, again) in [("claude", true), ("codex", false)] {
		let mut r = rig();
		let server = ("job", "server", "running");
		let (task, _) = builds(&mut r, agent, &[server, ("job", "lint", "failed")]);
		let sent = texts(&r.log);
		assert_eq!(sent.len(), 1);
		assert!(sent[0].contains(&left(1, again)), "{sent:?}");
		r.parent_rests();
		for _ in 0..3 {
			tick(&mut r.s, 60 * 60_000);
		}
		let at = r.at(&task);
		assert_eq!((at.state, at.turn, at.background), (State::Done, 1, Some(1)));
		assert!(texts(&r.log).is_empty());
	}
}

#[test]
fn a_user_who_writes_before_a_command_ends_has_the_chat_to_themself() {
	let mut r = rig();
	let (task, pane) = builds(&mut r, "claude", &[BUILD]);
	texts(&r.log);
	r.parent_rests();
	goes_on(&mut r.s, pane, "mine", "how long will it take?");
	assert_eq!(r.at(&task).state, State::Running);
	r.finish(pane, "answer", "a minute");
	// What the parent reads promises nothing any more.
	let taken = stencil_i18n::tr!("stage.tasks.note_taken");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.note, Some(format!("{taken} {}", left(1, false))));
	tray(&mut r.s, pane, &[]);
	status(&mut r.s, pane, "working");
	r.s.poll();
	tick(&mut r.s, 2_000);
	assert_eq!(r.at(&task).state, State::Running, "it stands as its chat does");
	r.finish(pane, "second", "it is built");
	assert_eq!(r.at(&task).state, State::Done);
	assert!(texts(&r.log).is_empty());
}

#[test]
fn what_others_have_an_agent_leave_running_is_not_its_parents() {
	// The command its task left is, whoever wrote in between.
	for own in [true, false] {
		let mut r = rig();
		let (task, pane) = builds(&mut r, "claude", if own { &[BUILD] } else { &[] });
		texts(&r.log);
		r.parent_rests();
		r.s.new_tab();
		let other = r.s.focus_id().unwrap();
		let heard = add_chat(&mut r.s, other, true);
		let stranger = api::chat_ref(&mut r.s, other).unwrap();
		let queue = Delivery::Queue;
		api::send(&mut r.s, by(&stranger), &task.id, "test it".into(), queue, true, None).unwrap();
		goes_on(&mut r.s, pane, "asked", "test it");
		assert_eq!(r.at(&task).background, None, "it is at work");
		tray(&mut r.s, pane, &[BUILD]);
		r.finish(pane, "answer", "the tests run");
		// That is a chat it did not open, and follows no further.
		assert!(texts(&heard)[0].contains(&left(1, false)));
		assert_eq!(r.at(&task).background, own.then_some(1));
		tray(&mut r.s, pane, &[]);
		status(&mut r.s, pane, "working");
		r.s.poll();
		tick(&mut r.s, 2_000);
		assert_eq!(r.at(&task).state, State::Running);
		r.finish(pane, "second", "all pass");
		assert_eq!(texts(&r.log).len(), usize::from(own));
		assert!(texts(&heard).is_empty());
	}
}

#[test]
fn a_parent_that_watches_no_more_hears_nothing_of_what_its_agent_left_running() {
	let mut r = rig();
	let (task, pane) = builds(&mut r, "claude", &[BUILD]);
	texts(&r.log);
	r.parent_rests();
	let me = r.agent();
	api::watch(&mut r.s, by(&me), &task.id, false, None).unwrap();
	assert_eq!(api::read(&r.s, &task.id).unwrap().note, Some(left(1, false)));
	tray(&mut r.s, pane, &[]);
	r.finish(pane, "second", "it is built");
	let at = r.at(&task);
	assert_eq!((at.state, at.turn), (State::Done, 2));
	assert!(texts(&r.log).is_empty());
}

#[test]
fn a_parent_hears_again_once_the_agents_of_its_agent_are_done() {
	let mut r = rig();
	let (task, pane, _) = r.running("split it up");
	let called = api::chat_ref(&mut r.s, pane).unwrap();
	let mut below = Vec::new();
	for (name, text) in [("one", "part one"), ("two", "part two")] {
		let home = r.devbox;
		let by = By { home, me: Some(&called) };
		let start =
			Start { agent: "codex".into(), prompt: text.into(), watch: true, ..Start::default() };
		let sub = api::start(&mut r.s, by, start).unwrap();
		let at = r.pane(&sub);
		add_chat(&mut r.s, at, true);
		r.s.poll();
		prompt(&mut r.s, at, name, text);
		status(&mut r.s, at, "working");
		r.s.poll();
		below.push((sub, at));
	}
	r.finish(pane, "waits", "two agents are on it");
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();
	for (n, (_, at)) in below.iter().enumerate() {
		r.finish(*at, &format!("r{n}"), "done");
		let news = stencil_i18n::tr!("stage.tasks.wake", id = format!("w{n}"));
		goes_on(&mut r.s, pane, &format!("news{n}"), &news);
		assert_eq!(r.at(&task).state, State::Running);
		r.finish(pane, &format!("took{n}"), &format!("took {n}"));
		let read = api::read(&r.s, &task.id).unwrap();
		assert_eq!((read.task.state, read.note), (State::Done, None));
		assert_eq!(texts(&r.log).len(), n, "only with the last of them");
		r.parent_rests();
	}
}

/// Has the tray of `pane`'s chat show `cards`: subagents of its agent's own
/// (`agent`) and commands it runs in the background (`job`), by name, each
/// with how it stands.
fn tray(s: &mut Session, pane: u64, cards: &[(&str, &str, &str)]) {
	let cards: Vec<_> = cards
		.iter()
		.map(|(item, name, status)| {
			json!({"id": format!("card-{name}"), "k": "col", "p": {"role": "omp.tray.card",
				"item": item, "ref": name, "status": status}})
		})
		.collect();
	let tray = json!({"id": "own-tray", "k": "col", "p": {"role": "omp.tray"}, "c": cards});
	frame(s, pane, json!([["del", "own-tray"], ["add", "own-tray", "dock", null, tray]]));
}

/// Has the tray of `pane`'s chat show a subagent of its agent's own.
fn subagent(s: &mut Session, pane: u64, name: &str, status: &str) {
	tray(s, pane, &[("agent", name, status)]);
}

#[test]
fn a_task_is_not_over_while_subagents_of_its_agent_report_back() {
	let mut r = rig();
	let offered = r#"{"available_agents":[["codex","Codex"],["claude","Claude"]]}"#;
	r.s.hear_host_prefs(r.devbox, offered, String::new());
	let (task, pane, _) = r.running_on("claude", "split it up");
	let (left, other, log) = r.running_on("claude", "split that too");
	subagent(&mut r.s, pane, "Look", "running");
	r.finish(pane, "waits", "one is looking");
	tick(&mut r.s, 60_000);
	assert_eq!(r.at(&task).state, State::Running);
	assert!(texts(&r.log).is_empty());
	// It reports, and its agent takes a moment to go on with that.
	subagent(&mut r.s, pane, "Look", "done");
	tick(&mut r.s, 3_000);
	assert_eq!(r.at(&task).state, State::Running);
	status(&mut r.s, pane, "working");
	r.s.poll();
	r.finish(pane, "whole", "it found two");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.last.as_deref()), (State::Done, Some("it found two")));
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();

	// One that takes nothing up by itself is over with its reply.
	let (codex, its, _) = r.running("ask two");
	subagent(&mut r.s, its, "Look", "running");
	r.finish(its, "asked", "asked them");
	assert_eq!(r.at(&codex).state, State::Done);
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();

	// Cancelled, it is not brought back by them.
	subagent(&mut r.s, other, "Dig", "running");
	r.finish(other, "waits2", "one digs");
	assert_eq!(r.at(&left).state, State::Running);
	texts(&log);
	api::cancel(&mut r.s, By::USER, &left.id).unwrap();
	let stop = heard(&log, "action");
	assert_eq!((&stop[0]["act"], &stop[0]["value"]), (&json!("tray.stop"), &json!("Dig")));
	assert_eq!(r.at(&left).state, State::Cancelled);
}

/// `pane`'s chat ends its turn with `text` while a subagent runs on: it is at
/// rest, and not done yet.
fn waits(s: &mut Session, pane: u64, node: &str, text: &str) {
	status(s, pane, "working:id=agents/look");
	reply(s, pane, node, text);
	status(s, pane, "idle");
	s.poll();
}

/// `pane`'s chat has the state `state`, and its subagent's record goes.
fn over(s: &mut Session, pane: u64, state: &str) {
	status(s, pane, state);
	status(s, pane, "clear:id=agents/look");
	gather(s);
}

/// How the chats of Claude Code and `OpenCode` report themselves.
#[test]
fn a_task_is_over_once_its_chat_is_done_with_its_subagents() {
	for goes_on in [true, false] {
		let mut r = rig();
		let offered = r#"{"available_agents":[["claude","Claude"]]}"#;
		r.s.hear_host_prefs(r.devbox, offered, String::new());
		let (task, pane, log) = r.running_on("claude", "split it up");
		waits(&mut r.s, pane, "waits", "one is looking");
		tick(&mut r.s, 60_000);
		assert_eq!(r.at(&task).state, State::Running);
		assert!(texts(&r.log).is_empty());
		// It takes messages all the same.
		let chat = r.s.pane(pane).unwrap();
		assert!(matches!(agents::chat_send_state(chat, "hi"), agents::SendState::Ready(_)));
		assert!(texts(&log).is_empty(), "nothing went in yet");

		// However long the model takes with the report.
		tick(&mut r.s, 60_000);
		if goes_on {
			over(&mut r.s, pane, "working");
			assert_eq!(r.at(&task).state, State::Running);
			reply(&mut r.s, pane, "whole", "it found two");
		}
		over(&mut r.s, pane, "done");
		let read = api::read(&r.s, &task.id).unwrap();
		let said = if goes_on {
			"it found two"
		} else {
			"one is looking"
		};
		assert_eq!((read.task.state, read.last.as_deref()), (State::Done, Some(said)));
		assert_eq!(texts(&r.log).len(), 1);
		r.parent_rests();
		tick(&mut r.s, 60_000);
		assert!(texts(&r.log).is_empty(), "once");
	}
}

#[test]
fn a_parent_that_waits_for_its_own_subagent_is_woken_meanwhile() {
	let mut r = rig();
	let (task, pane, _) = r.running("look into it");
	waits(&mut r.s, r.main, "handed", "two look into it");
	r.finish(pane, "found", "nothing there");
	assert_eq!(r.at(&task).state, State::Done);
	assert_eq!(texts(&r.log).len(), 1);
}

/// What is asked of a chat that is there already is over with its answer.
#[test]
fn a_request_to_an_open_chat_does_not_wait_for_its_subagents() {
	let mut r = rig();
	r.s.new_tab();
	let pane = r.s.focus_id().unwrap();
	let log = add_chat(&mut r.s, pane, true);
	session_of(&mut r.s, pane, "claude", "s1");
	let chat = api::chat_ref(&mut r.s, pane).unwrap().to_string();
	r.s.focus(r.main);
	let (me, queue) = (r.agent(), Delivery::Queue);
	let task = api::send(&mut r.s, by(&me), &chat, "look".into(), queue, true, None).unwrap();
	r.s.poll();
	assert_eq!(texts(&log), ["look"]);
	prompt(&mut r.s, pane, "asked", "look");
	status(&mut r.s, pane, "working");
	r.s.poll();
	waits(&mut r.s, pane, "answer", "one is looking");
	gather(&mut r.s);
	assert_eq!(r.at(&task).state, State::Done);
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();
	// Its subagent's work is none of the task's.
	tick(&mut r.s, 60_000);
	assert_eq!(r.at(&task).state, State::Done);
	assert!(texts(&r.log).is_empty());
}

#[test]
fn a_chat_opened_again_does_not_bring_its_task_back() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	reply(&mut r.s, pane, "part", "half of it");
	abort(&mut r.s, pane, "part");
	texts(&r.log);
	r.parent_rests();
	// Its program starts again and reads the transcript anew, with a line of
	// its agent's own after the turn.
	r.s.pane_mut(pane).unwrap().term = None;
	tick(&mut r.s, 1_000);
	add_chat(&mut r.s, pane, true);
	prompt(&mut r.s, pane, "again-p", "long work");
	reply(&mut r.s, pane, "again-r", "half of it");
	r.s.poll();
	prompt(&mut r.s, pane, "again-i", "[Request interrupted by user]");
	r.s.poll();
	tick(&mut r.s, 60_000);
	assert_eq!(r.at(&task).reason, Some(Reason::UserStopped));
	assert!(texts(&r.log).is_empty());
	// Nor does a message that had joined the turn, which it shows as a turn of
	// its own now.
	reply(&mut r.s, pane, "again-l", "the rest");
	status(&mut r.s, pane, "done");
	tick(&mut r.s, 60_000);
	assert_eq!(r.at(&task).reason, Some(Reason::UserStopped));
	assert!(texts(&r.log).is_empty());
	// What comes from now on does.
	goes_on(&mut r.s, pane, "more", "go on");
	assert_eq!(r.at(&task).state, State::Running);
	r.finish(pane, "end", "all of it");
	assert_eq!(api::read(&r.s, &task.id).unwrap().reply.as_deref(), Some("all of it"));
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn a_reply_that_goes_on_after_a_stop_or_only_talks_of_one_completes() {
	let mut r = rig();
	let (task, pane, _) = r.running("switch models");
	// omp marks a request cut short to change models, and goes on.
	reply(&mut r.s, pane, "cut", "one moment");
	let mark = json!({"id": "cut.abort", "k": "text",
		"p": {"role": "omp.assistant.abort", "text": "Interrupted"}});
	frame(&mut r.s, pane, json!([["add", "cut.abort", "cut", null, mark]]));
	r.finish(pane, "rest", "Interrupted");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.last.as_deref()), (State::Done, Some("Interrupted")));
	assert_eq!(read.reply.as_deref(), Some("one moment\n\nInterrupted"), "its parent reads it all");
}

#[test]
fn a_reply_reads_without_what_the_chat_says_of_its_turn() {
	let mut r = rig();
	let (task, pane, _) = r.running("measure");
	reply(&mut r.s, pane, "first", "worker result 7");
	let footer = json!({"id": "f", "k": "row", "p": {"role": "omp.turn.usage"}, "c": [
		{"id": "f.copy", "k": "icon", "p": {"role": "omp.turn.copy", "name": "copy"}},
		{"id": "f.dot", "k": "text", "p": {"text": "·"}},
		{"id": "f.text", "k": "text", "p": {"text": "13s · 12:12 PM"}}
	]});
	frame(&mut r.s, pane, json!([["add", "f", "first", null, footer]]));
	status(&mut r.s, pane, "done");
	gather(&mut r.s);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("worker result 7")));
	let last = api::history(&r.s, By::USER, task.chat.as_str(), 1).unwrap();
	assert_eq!(last.messages.last().unwrap().text, "worker result 7");
}

#[test]
fn an_unwatched_task_wakes_nobody_until_it_is_watched() {
	let mut r = rig();
	let (task, pane, _) = r.running("quietly");
	let me = r.agent();
	assert!(
		!api::watch(&mut r.s, by(&me), &task.id, false, None)
			.unwrap()
			.watched
	);
	// Of one that ended it is told at once, and never woken.
	r.finish(pane, "r-new", "done");
	let told = api::watch(&mut r.s, by(&me), &task.id, true, None).unwrap();
	assert_eq!((told.state, told.watched), (State::Done, false));
	gather(&mut r.s);
	assert!(texts(&r.log).is_empty());
	// At work again it is watched to its end.
	let sent = api::send(&mut r.s, by(&me), &task.id, "more".into(), Delivery::Queue, false, None);
	assert!(!sent.unwrap().watched);
	assert!(
		api::watch(&mut r.s, by(&me), &task.id, true, None)
			.unwrap()
			.watched
	);
	prompt(&mut r.s, pane, "p-more", "more");
	r.finish(pane, "r-more", "done too");
	assert_eq!(texts(&r.log).len(), 1);
}

/// Has the chat in `pane` say how it stands.
fn stands_as(s: &mut Session, pane: u64, own: bool, was: &[&str]) {
	let says = json!({"own": own, "was": was});
	frame(s, pane, json!([["set", "dock", {tern_mentions::STANDING: says}]]));
}

#[test]
fn a_subagents_conversation_on_screen_is_not_the_tasks() {
	let mut r = rig();
	let (task, pane, _) = r.running("split it up");
	reply(&mut r.s, pane, "r1", "one looks");
	// The user looks into the subagent while the chat works, and as it ends.
	stands_as(&mut r.s, pane, false, &[]);
	for (id, text) in [("sub-1", "its assignment"), ("sub-2", "a word to it")] {
		prompt(&mut r.s, pane, id, text);
	}
	reply(&mut r.s, pane, "sub-r", "what it found");
	r.s.poll();
	assert_eq!(r.at(&task).turn, 1);
	status(&mut r.s, pane, "done");
	r.s.poll();
	tick(&mut r.s, 3_000);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.turn, read.note), (State::Done, 1, None));
	frame(&mut r.s, pane, json!([["del", "sub-1"], ["del", "sub-2"], ["del", "sub-r"]]));
	stands_as(&mut r.s, pane, true, &[]);
	tick(&mut r.s, 60_000);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.turn, read.reply.as_deref()), (1, Some("one looks")));
}

#[test]
fn a_task_stays_its_chats_when_the_user_goes_back_in_it() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	acp_session(&mut r.s, pane, "s1");
	reply(&mut r.s, pane, "part", "half of it");
	abort(&mut r.s, pane, "part");
	texts(&r.log);
	r.parent_rests();
	tick(&mut r.s, 60_000);
	// Its prompt edited, the agent goes on in a session of its own.
	let node = format!("p-{}", task.id);
	frame(&mut r.s, pane, json!([["del", node], ["del", "part"]]));
	stands_as(&mut r.s, pane, true, &["codex:s1"]);
	acp_session(&mut r.s, pane, "s2");
	goes_on(&mut r.s, pane, "edited", "shorter work");
	assert_eq!(r.at(&task).state, State::Running);
	r.finish(pane, "whole", "all of it");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("all of it")));
	assert_eq!(texts(&r.log).len(), 1);
	// Another conversation is another chat.
	stands_as(&mut r.s, pane, true, &[]);
	acp_session(&mut r.s, pane, "s3");
	assert!(r.s.chat_pane(&task.chat).is_none());
}

#[test]
fn a_prompt_its_user_wrote_anew_has_the_task_go_on() {
	// Seen as they went back, or only as the agent took it up.
	for seen in [true, false] {
		let mut r = rig();
		let (task, pane, log) = r.running("long work");
		let me = r.agent();
		let queue = Delivery::Queue;
		api::send(&mut r.s, by(&me), &task.id, "then the docs".into(), queue, false, None).unwrap();
		reply(&mut r.s, pane, "part", "half of it");
		abort(&mut r.s, pane, "part");
		assert_eq!(texts(&r.log).len(), 1);
		r.parent_rests();
		// What it showed before the task stands there again, with its reply.
		let node = format!("p-{}", task.id);
		frame(&mut r.s, pane, json!([["del", node], ["del", "part"]]));
		if seen {
			tick(&mut r.s, 60_000);
			let at = r.at(&task);
			assert_eq!((at.state, at.turn, at.queued), (State::Failed, 1, 1));
			assert!(texts(&r.log).is_empty() && texts(&log).is_empty(), "nothing was written yet");
		}
		// It goes in where the one before did.
		goes_on(&mut r.s, pane, "edited", "shorter work");
		assert_eq!(r.at(&task).state, State::Running, "{seen}");
		reply(&mut r.s, pane, "whole", "all of it");
		status(&mut r.s, pane, "done");
		r.s.poll();
		assert_eq!(
			(texts(&log).as_slice(), r.at(&task).turn),
			(["then the docs".to_owned()].as_slice(), 3)
		);
		prompt(&mut r.s, pane, "docs", "then the docs");
		r.finish(pane, "docs-r", "written");
		let read = api::read(&r.s, &task.id).unwrap();
		assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("written")));
		let told = texts(&r.log);
		assert_eq!(told.len(), 1, "{told:?}");
	}
}

#[test]
fn a_chat_its_user_goes_back_and_forth_in_brings_no_news() {
	let mut r = rig();
	let (task, pane, _) = r.running("first");
	r.finish(pane, "r1", "one");
	r.parent_rests();
	let me = r.agent();
	api::send(&mut r.s, by(&me), &task.id, "second".into(), Delivery::Queue, true, None).unwrap();
	goes_on(&mut r.s, pane, "p2", "second");
	reply(&mut r.s, pane, "r2", "tw");
	abort(&mut r.s, pane, "r2");
	texts(&r.log);
	r.parent_rests();
	frame(&mut r.s, pane, json!([["del", "p2"], ["del", "r2"]]));
	tick(&mut r.s, 10_000);
	// Undone.
	prompt(&mut r.s, pane, "p2", "second");
	reply(&mut r.s, pane, "r2", "tw");
	tick(&mut r.s, 10_000);
	let at = r.at(&task);
	assert_eq!((at.state, at.reason, at.turn), (State::Failed, Some(Reason::UserStopped), 2));
	assert!(texts(&r.log).is_empty());
}

#[test]
fn a_chat_tells_what_its_new_session_is_after_its_name() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	let tells = |s: &mut Session, session: &str, was: &[&str]| {
		let says = json!({"own": true, "was": was, "session": session});
		frame(s, pane, json!([["set", "dock", {tern_mentions::STANDING: says}]]));
		s.poll();
	};
	acp_session(&mut r.s, pane, "s1");
	tells(&mut r.s, "codex:s1", &[]);
	acp_session(&mut r.s, pane, "s2");
	assert_eq!(pane_of(&r.s, &task.chat), pane, "whose it is is to come");
	tells(&mut r.s, "codex:s2", &["codex:s1"]);
	assert_eq!(pane_of(&r.s, &task.chat), pane, "its user went back in it");
	acp_session(&mut r.s, pane, "s3");
	tells(&mut r.s, "codex:s3", &[]);
	assert!(r.s.chat_pane(&task.chat).is_none(), "another conversation");
}

#[test]
fn what_others_ask_of_a_chat_is_not_its_parents() {
	let mut r = rig();
	let (task, pane, _) = r.running("first");
	reply(&mut r.s, pane, "part", "half of it");
	abort(&mut r.s, pane, "part");
	texts(&r.log);
	r.parent_rests();
	tick(&mut r.s, 60_000);
	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	let heard = add_chat(&mut r.s, other, true);
	let stranger = api::chat_ref(&mut r.s, other).unwrap();
	let queue = Delivery::Queue;
	api::send(&mut r.s, by(&stranger), &task.id, "and you?".into(), queue, true, None).unwrap();
	goes_on(&mut r.s, pane, "asked", "and you?");
	assert_eq!(r.at(&task).state, State::Running, "it stands as its chat does");
	r.finish(pane, "answer", "fine");
	assert_eq!(texts(&heard).len(), 1);
	assert!(texts(&r.log).is_empty(), "its parent asked nothing");
	assert_eq!(api::read(&r.s, &task.id).unwrap().note, None, "nor did its user write");
}

#[test]
fn what_the_users_own_agents_report_in_a_chat_is_not_its_parents() {
	let mut r = rig();
	let (task, pane, _) = r.running("look into it");
	r.finish(pane, "r1", "done");
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();
	// The user has it call another one, which reports back.
	goes_on(&mut r.s, pane, "mine", "ask codex about that");
	r.finish(pane, "r2", "codex is on it");
	let news = stencil_i18n::tr!("stage.tasks.wake", id = "w1");
	goes_on(&mut r.s, pane, "news", &news);
	r.finish(pane, "r3", "codex says yes");
	assert_eq!(r.at(&task).state, State::Done);
	assert!(texts(&r.log).is_empty());
}

#[test]
fn what_a_chat_said_is_read_while_it_sleeps() {
	let mut r = rig();
	let (task, pane, _) = r.running("look into it");
	reply(&mut r.s, pane, "r1", "the finding");
	r.finish(pane, "r2", "tests pass");
	r.s.pane_mut(pane).unwrap().term = None;
	r.s.pane_mut(pane).unwrap().hibernated = true;
	r.s.poll();
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.reply.as_deref(), Some("the finding\n\ntests pass"));
	let last = api::history(&r.s, By::USER, &task.id, 1).unwrap();
	assert_eq!(last.messages.last().unwrap().text, "the finding\n\ntests pass");
	let me = r.agent();
	api::archive(&mut r.s, by(&me), &task.id).unwrap();
	let op = Operation::Read(task.id.clone());
	let kept = operate(&mut r.s, Some(r.main), op).unwrap();
	assert_eq!(kept["reply"], "the finding\n\ntests pass");
}

#[test]
fn a_stopped_turn_holds_what_waits_behind_it_and_says_so() {
	let mut r = rig();
	let (task, pane, log) = r.running("long work");
	let me = r.agent();
	let send = |r: &mut Rig, text: &str, how| {
		api::send(&mut r.s, by(&me), &task.id, text.into(), how, false, None).unwrap()
	};
	send(&mut r, "then the docs", Delivery::Queue);
	reply(&mut r.s, pane, "part", "half of it");
	abort(&mut r.s, pane, "part");
	let at = r.at(&task);
	assert_eq!((at.reason, at.queued), (Some(Reason::UserStopped), 1));
	assert!(texts(&log).is_empty(), "the user stopped it");
	assert!(texts(&r.log)[0].contains(stencil_i18n::tr!("stage.tasks.wake_user_stopped").as_ref()));
	r.parent_rests();
	// The user goes on, and the rest follows.
	goes_on(&mut r.s, pane, "more", "go on");
	r.finish(pane, "whole", "all of it");
	assert_eq!(texts(&log), ["then the docs"]);
	prompt(&mut r.s, pane, "docs", "then the docs");
	status(&mut r.s, pane, "working");
	r.s.poll();
	// What stops it goes before what waits.
	send(&mut r, "and the changelog", Delivery::Queue);
	send(&mut r, "in French", Delivery::Interrupt);
	reply(&mut r.s, pane, "docs-r", "some");
	abort(&mut r.s, pane, "docs-r");
	r.s.poll();
	assert_eq!(texts(&log), ["in French"]);
	assert_eq!(r.at(&task).queued, 1);
}

#[test]
fn what_waits_behind_an_ended_task_can_be_called_off() {
	let mut r = rig();
	let (task, pane, log) = r.running("long work");
	let me = r.agent();
	let queue = Delivery::Queue;
	api::send(&mut r.s, by(&me), &task.id, "then the docs".into(), queue, false, None).unwrap();
	reply(&mut r.s, pane, "part", "half of it");
	abort(&mut r.s, pane, "part");
	api::cancel(&mut r.s, by(&me), &task.id).unwrap();
	let at = r.at(&task);
	assert_eq!((at.state, at.reason, at.queued), (State::Failed, Some(Reason::UserStopped), 0));
	api::cancel(&mut r.s, by(&me), &task.id).unwrap_err();
	goes_on(&mut r.s, pane, "more", "go on");
	r.finish(pane, "whole", "all of it");
	assert!(texts(&log).is_empty());
}

#[test]
fn a_failed_turn_says_why() {
	let mut r = rig();
	let (task, pane, _) = r.running("long work");
	reply(&mut r.s, pane, "part", "half of it");
	let card = json!({"id": "err", "k": "card", "p": {"role": "omp.error"}, "c": [
		{"id": "err.t", "k": "text", "p": {"text": "Usage limit reached"}},
		{"id": "err.a", "k": "row", "p": {"role": "omp.error.actions"}, "c": [
			{"id": "err.r", "k": "text", "p": {"text": "Retry"}}]}]});
	frame(&mut r.s, pane, json!([["add", "err", "part", null, card]]));
	status(&mut r.s, pane, "error");
	gather(&mut r.s);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::AgentError)));
	assert_eq!(read.error.as_deref(), Some("Usage limit reached"));
	assert_eq!(read.reply.as_deref(), Some("half of it"));
}

#[test]
fn an_agent_controls_every_chat_but_puts_away_only_its_own_tasks() {
	let mut r = rig();
	let (task, pane, worker) = r.running("mine");
	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	add_chat(&mut r.s, other, true);
	let stranger = api::chat_ref(&mut r.s, other).unwrap();
	let s = &mut r.s;
	assert_eq!(api::archive(s, by(&stranger), &task.id), Err(Error::NotYours(task.id.clone())));
	// What it watches and asks for are tasks of its own.
	let watched = api::watch(s, by(&stranger), &task.id, true, None).unwrap();
	assert_eq!((&watched.parent, &watched.chat), (&stranger, &task.chat));
	assert_eq!((watched.state, watched.watched), (State::Running, true));
	assert_ne!(watched.id, task.id);
	let queue = Delivery::Queue;
	let sent =
		api::send(s, by(&stranger), &task.id, "then this".into(), queue, false, None).unwrap();
	assert_eq!((&sent.parent, sent.state), (&stranger, State::Queued));
	assert!(texts(&worker).is_empty());
	// But the called agent may not write to the chat it works for.
	let called = api::chat_ref(s, pane).unwrap();
	let parent = r.parent.to_string();
	let back = api::send(s, by(&called), &parent, "x".into(), Delivery::Queue, false, None);
	assert_eq!(back, Err(Error::NotYours(parent)));
	assert_eq!(r.at(&task).state, State::Running);

	// The chat's approvals are anyone's to answer.
	permission(&mut r.s, pane, "perm", &SHEET);
	r.s.poll();
	answer(&mut r.s, by(&stranger), task.chat.as_str(), &Reply::Primary).unwrap();
	assert_eq!(heard(&worker, "action")[0]["id"], "perm.actions.0");
	frame(&mut r.s, pane, json!([["del", "perm"]]));
	status(&mut r.s, pane, "working");
	r.s.poll();
	// And its turn is anyone's to stop; the task is its parent's all the same.
	api::cancel(&mut r.s, by(&stranger), task.chat.as_str()).unwrap();
	assert_eq!(heard(&worker, "action")[0]["act"], "interrupt");
	assert_eq!(r.at(&task).state, State::Running);
	assert_eq!(stands(api::cancel(&mut r.s, By::USER, &task.id)), State::Cancelled);
}

#[test]
fn a_chat_that_is_no_task_is_listed_read_watched_answered_and_stopped() {
	let mut r = rig();
	r.s.new_tab();
	let pane = r.s.focus_id().unwrap();
	let theirs = add_chat(&mut r.s, pane, true);
	let main = Some(r.main);
	let ask =
		|r: &mut Rig, op: Operation| operate(&mut r.s, main, op).map_err(|error| error.to_string());
	let listed = ask(&mut r, Operation::Chats { host: None }).unwrap();
	assert_eq!(listed.as_array().unwrap().len(), 2, "the asker's own and this one: {listed}");
	let chat = listed
		.as_array()
		.unwrap()
		.iter()
		.find(|chat| chat["chat"] != json!(r.parent))
		.unwrap();
	assert_eq!((&chat["state"], &chat["host"]), (&json!("idle"), &json!("local")));
	let spec = chat["chat"].as_str().unwrap().to_owned();
	// Nothing goes on that could end.
	let watch =
		|note: &str| Operation::Watch { spec: spec.clone(), on: true, note: Some(note.into()) };
	assert_eq!(ask(&mut r, watch("x")), Err(Error::Ended.to_string()));

	prompt(&mut r.s, pane, "own", "the user's request");
	status(&mut r.s, pane, "working");
	r.s.poll();
	let watched = ask(&mut r, watch("compare the two")).unwrap();
	assert_eq!((&watched["state"], &watched["watched"]), (&json!("running"), &json!(true)));
	permission(&mut r.s, pane, "perm", &SHEET);
	r.s.poll();
	let woken = texts(&r.log).concat();
	assert!(woken.contains("compare the two"), "{woken}");
	let read = ask(&mut r, Operation::Read(spec.clone())).unwrap();
	let request = read["question"]["request"].as_str().unwrap().to_owned();
	assert!(woken.contains(&request) && woken.contains("Run it?"), "{woken}");
	let answer = json!({"ref": spec, "request": request, "option": "opt:0"});
	tool(&mut r.s, main, "answer", answer).unwrap();
	assert_eq!(heard(&theirs, "action")[0]["id"], "perm.actions.0");
	frame(&mut r.s, pane, json!([["del", "perm"]]));
	r.parent_rests();
	r.finish(pane, "answer", "looks fine");
	let woken = texts(&r.log).concat();
	assert!(woken.contains("compare the two"), "{woken}");
	// The sample chat has a turn of its own before.
	let turns = Operation::Turns { spec: spec.clone(), from: Some(2), to: None };
	let turns = ask(&mut r, turns).unwrap();
	assert_eq!((&turns["total"], &turns["turns"][0]["reply"]), (&json!(2), &json!("looks fine")));

	prompt(&mut r.s, pane, "more", "another");
	status(&mut r.s, pane, "working");
	r.s.poll();
	ask(&mut r, Operation::Cancel(spec.clone())).unwrap();
	assert_eq!(heard(&theirs, "action")[0]["act"], "interrupt");
	status(&mut r.s, pane, "done");
	r.s.poll();
	assert_eq!(ask(&mut r, Operation::Cancel(spec)), Err(Error::Ended.to_string()));
}

#[test]
fn called_agents_call_others_once_and_running_tasks_are_limited() {
	let mut r = rig();
	let (task, ..) = r.running("one deep");
	r.parent = task.chat;
	let below = r.start("two deep").unwrap();
	r.parent = below.chat;
	assert_eq!(r.start("three deep"), Err(Error::TooDeep(ledger::MAX_DEPTH)));
	r.parent = api::chat_ref(&mut r.s, r.main).unwrap();
	for n in 1..ledger::MAX_RUNNING {
		r.start(&format!("task {n}")).unwrap();
	}
	let panes = r.s.panes.len();
	assert_eq!(r.start("over"), Err(Error::TooMany(ledger::MAX_RUNNING)));
	assert_eq!(r.s.panes.len(), panes, "a refused task opens nothing");
}

#[test]
fn what_cannot_start_says_why() {
	let mut r = rig();
	let mut start = |node: Option<&str>, agent: &str, prompt: &str| {
		api::start(&mut r.s, by(&r.parent), Start {
			node: node.map(str::to_owned),
			cwd: None,
			agent: agent.into(),
			title: None,
			prompt: prompt.into(),
			watch: false,
			..Start::default()
		})
	};
	let node = Some("me@devbox");
	assert_eq!(start(Some("nowhere"), "codex", "x"), Err(Error::UnknownNode("nowhere".into())));
	assert_eq!(start(node, "claude", "x"), Err(Error::UnknownAgent("claude".into())));
	assert_eq!(start(node, "codex", " \n"), Err(Error::BadPrompt));
	r.s.set_host_state(r.devbox, HostState::Failed(String::from("gone")));
	assert!(matches!(r.start("x"), Err(Error::Disconnected(_))));
	assert!(api::tasks(&r.s, None).is_empty());
}

#[test]
fn a_cancelled_task_is_stopped_and_a_late_reply_changes_nothing() {
	let mut r = rig();
	let (task, pane, worker) = r.running("long work");
	let me = r.agent();
	assert_eq!(stands(api::cancel(&mut r.s, by(&me), &task.id)), State::Cancelled);
	assert_eq!(heard(&worker, "action")[0]["act"], "interrupt");
	r.finish(pane, "late", "finished anyway");
	assert_eq!(r.at(&task).state, State::Cancelled);
	assert!(texts(&r.log).is_empty(), "it cancelled the task itself");
	assert_eq!(api::cancel(&mut r.s, by(&me), &task.id), Err(Error::Ended));
	// Asked again, only what answers the new prompt counts.
	api::send(&mut r.s, by(&me), &task.id, "again".into(), Delivery::Queue, true, None).unwrap();
	assert_eq!(texts(&worker), ["again"]);
	assert_eq!(api::read(&r.s, &task.id).unwrap().reply, None);
	prompt(&mut r.s, pane, "p2", "again");
	r.finish(pane, "r2", "second answer");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.turn, read.task.state), (2, State::Done));
	assert_eq!(read.reply.as_deref(), Some("second answer"));
}

#[test]
fn a_further_prompt_waits_for_the_turn_or_stops_it() {
	let mut r = rig();
	let (task, pane, worker) = r.running("draft");
	let me = r.agent();
	let queued =
		api::send(&mut r.s, by(&me), &task.id, "polish".into(), Delivery::Queue, false, None)
			.unwrap();
	assert_eq!((queued.turn, queued.queued), (1, 1));
	assert!(texts(&worker).is_empty());
	r.finish(pane, "r1", "a draft");
	assert_eq!(texts(&worker), ["polish"]);
	assert!(texts(&r.log).is_empty(), "more is under way");
	prompt(&mut r.s, pane, "p2", "polish");
	status(&mut r.s, pane, "working");
	r.s.poll();
	api::send(&mut r.s, by(&me), &task.id, "stop, do this".into(), Delivery::Interrupt, false, None)
		.unwrap();
	assert_eq!(heard(&worker, "action")[0]["act"], "interrupt");
	status(&mut r.s, pane, "idle");
	r.s.poll();
	assert_eq!(texts(&worker), ["stop, do this"]);
	assert_eq!(r.at(&task).turn, 3);
}

#[test]
fn a_question_shows_as_one_and_an_agent_grants_it_only_once() {
	let mut r = rig();
	let (task, pane, worker) = r.running("edit it");
	frame(
		&mut r.s,
		pane,
		json!([["add", "ask1", "main", null, {
			"id": "ask1", "k": "tool",
			"p": {"name": "bash", "status": "ask", "confirm": "scopes", "title": "Run tests",
				"request": {"id": "1", "title": "Run tests", "text": "make test", "complete": true}}
		}]]),
	);
	status(&mut r.s, pane, "blocked");
	r.s.poll();
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.task.state, State::AwaitingApproval);
	let ids: Vec<_> = read
		.question
		.unwrap()
		.options
		.into_iter()
		.map(|o| o.id)
		.collect();
	assert_eq!(ids, ["allow-once", "allow-session", "deny"]);
	assert_eq!(texts(&r.log).len(), 1, "the parent hears of it");
	let me = r.agent();
	for (option, scope) in [("allow-session", "session"), ("allow-once", "once")] {
		answer(&mut r.s, by(&me), &task.id, &Reply::Option(option.into())).unwrap();
		let sent = heard(&worker, "action");
		assert_eq!((&sent[0]["act"], &sent[0]["value"]), (&json!("allow"), &json!(scope)));
	}
	frame(&mut r.s, pane, json!([["set", "ask1", {"status": "ok"}]]));
	status(&mut r.s, pane, "working");
	// However long the user took, the task goes on.
	r.s.set_test_clock_ms(3 * 60 * 60 * 1000);
	r.s.poll();
	assert_eq!(r.at(&task).state, State::Running);
	assert_eq!(
		answer(&mut r.s, by(&me), &task.id, &Reply::Option("deny".into())),
		Err(Error::NoQuestion)
	);
}

/// Answers what `spec`'s agent asks now, as one who has just read it.
fn answer(s: &mut Session, caller: By<'_>, spec: &str, reply: &Reply) -> Result<Shown, Error> {
	let read = api::operate(s, LOCAL, caller.me, Operation::Read(spec.to_owned()))?;
	let request = read["question"]["request"].as_str().unwrap_or_default();
	api::answer(s, caller, spec, request, reply)
}

/// Has `pane`'s agent ask for a permission with `buttons` (key and label).
pub(super) fn permission(s: &mut Session, pane: u64, node: &str, buttons: &[(&str, &str)]) {
	let request = json!({"id": node, "title": "Run it?", "text": "make all", "complete": true,
		"once": ["0"]});
	permission_for(s, pane, node, &request, buttons);
}

/// The same for what `request` says (`tern-acpchat`'s `Told`).
fn permission_for(
	s: &mut Session,
	pane: u64,
	node: &str,
	request: &serde_json::Value,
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
	frame(
		s,
		pane,
		json!([["add", node, "dock", null, {
			"id": node, "k": "col", "p": {"role": "omp.overlay.permission", "request": request}, "c": [
				{"id": format!("{node}.q"), "k": "md", "p": {"role": "omp.ask.question", "md": "Run it?"}},
				{"id": format!("{node}.actions"), "k": "row", "p": {"role": "omp.actions"}, "c": buttons}
			]
		}]]),
	);
	status(s, pane, "blocked");
}

const SHEET: [(&str, &str); 2] = [("deny", "Reject"), ("0", "Allow once")];

#[test]
fn steering_an_existing_chat_joins_its_turn_and_hears_what_it_asks() {
	let mut r = rig();
	r.s.new_tab();
	let pane = r.s.focus_id().unwrap();
	let worker = add_chat(&mut r.s, pane, true);
	let spec = api::chat_ref(&mut r.s, pane).unwrap().to_string();
	let caller = r.agent();
	for turn in 1..=2 {
		prompt(&mut r.s, pane, &format!("own-{turn}"), "user work");
		status(&mut r.s, pane, "working");
		r.s.poll();
		let task =
			api::send(&mut r.s, by(&caller), &spec, "check it".into(), Delivery::Steer, false, None)
				.unwrap();
		assert_eq!((task.turn, task.state), (turn, State::Running));
		assert_eq!(texts(&worker), ["check it"]);
		prompt(&mut r.s, pane, &format!("extra-{turn}"), "check it");
		permission(&mut r.s, pane, "perm", &SHEET);
		r.s.poll();
		assert_eq!(r.at(&task).state, State::AwaitingApproval);
		let yes = Reply::Text("Allow once".into());
		answer(&mut r.s, by(&caller), &task.id, &yes).unwrap();
		assert_eq!(heard(&worker, "action")[0]["id"], "perm.actions.0");
		frame(&mut r.s, pane, json!([["del", "perm"]]));
		r.finish(pane, &format!("done-{turn}"), "checked");
		let read = api::read(&r.s, &task.id).unwrap();
		assert_eq!(read.task.state, State::Done);
		assert_eq!(read.reply.as_deref(), Some("checked"));
	}
}

#[test]
fn an_old_task_steers_another_callers_work_in_the_same_chat() {
	let mut r = rig();
	r.s.new_tab();
	let pane = r.s.focus_id().unwrap();
	let worker = add_chat(&mut r.s, pane, true);
	let spec = api::chat_ref(&mut r.s, pane).unwrap().to_string();
	let first = r.agent();
	let old =
		api::send(&mut r.s, by(&first), &spec, "start".into(), Delivery::Queue, false, None).unwrap();
	assert_eq!(texts(&worker), ["start"]);
	prompt(&mut r.s, pane, "initial", "start");
	r.finish(pane, "initial-result", "done");
	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	add_chat(&mut r.s, other, true);
	let second = api::chat_ref(&mut r.s, other).unwrap();
	api::send(&mut r.s, by(&second), &spec, "other".into(), Delivery::Queue, false, None).unwrap();
	assert_eq!(texts(&worker), ["other"]);
	status(&mut r.s, pane, "working");
	r.s.poll();
	let result = api::send(
		&mut r.s,
		by(&first),
		&old.id,
		"look here too".into(),
		Delivery::Steer,
		false,
		None,
	);
	let steered = result.unwrap();
	assert_eq!((steered.id, steered.turn, steered.state), (old.id, 2, State::Running));
	assert_eq!(texts(&worker), ["look here too"]);
}

#[test]
fn steering_past_a_waiting_request_preserves_the_queue_and_the_original_turn() {
	let mut r = rig();
	r.s.new_tab();
	let pane = r.s.focus_id().unwrap();
	let worker = add_chat(&mut r.s, pane, true);
	let spec = api::chat_ref(&mut r.s, pane).unwrap().to_string();
	let me = r.agent();
	prompt(&mut r.s, pane, "own", "user work");
	status(&mut r.s, pane, "working");
	r.s.poll();
	let task =
		api::send(&mut r.s, by(&me), &spec, "later".into(), Delivery::Queue, false, None).unwrap();
	assert_eq!(task.state, State::Queued);
	assert!(texts(&worker).is_empty());
	api::send(&mut r.s, by(&me), &spec, "first".into(), Delivery::Steer, false, None).unwrap();
	assert_eq!(texts(&worker), ["first"]);
	r.finish(pane, "answered", "done");
	assert_eq!(texts(&worker), ["later"]);
}

#[test]
fn a_permission_the_users_own_turn_asks_for_wakes_no_waiting_task() {
	let mut r = rig();
	r.s.new_tab();
	let chat = r.s.focus_id().unwrap();
	let theirs = add_chat(&mut r.s, chat, true);
	prompt(&mut r.s, chat, "mine", "the user's own request");
	status(&mut r.s, chat, "working");
	let spec = api::chat_ref(&mut r.s, chat).unwrap().to_string();
	let me = r.agent();
	let queue = Delivery::Queue;
	let task = api::send(&mut r.s, by(&me), &spec, "after that".into(), queue, true, None).unwrap();
	permission(&mut r.s, chat, "perm1", &SHEET);
	r.s.poll();
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.question), (State::Queued, None));
	assert!(texts(&r.log).is_empty(), "nobody is woken for it");
	// Whoever reads the chat is told, and may answer.
	let yes = Reply::Text("Allow once".into());
	answer(&mut r.s, by(&me), &task.id, &yes).unwrap();
	assert_eq!(heard(&theirs, "action")[0]["id"], "perm1.actions.0");

	// Its own turn's is its own.
	frame(&mut r.s, chat, json!([["del", "perm1"]]));
	status(&mut r.s, chat, "done");
	r.s.poll();
	assert_eq!(texts(&theirs), ["after that"]);
	prompt(&mut r.s, chat, "task", "after that");
	permission(&mut r.s, chat, "perm2", &SHEET);
	r.s.poll();
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.task.state, State::AwaitingApproval);
	assert!(read.question.is_some());
	assert_eq!(texts(&r.log).len(), 1);
	answer(&mut r.s, by(&me), &task.id, &yes).unwrap();
	assert_eq!(heard(&theirs, "action")[0]["id"], "perm2.actions.0");

	// Once the user wrote again, what it asks is of their turn again.
	frame(&mut r.s, chat, json!([["del", "perm2"]]));
	prompt(&mut r.s, chat, "mine2", "and now this");
	permission(&mut r.s, chat, "perm3", &SHEET);
	r.s.poll();
	assert_eq!(api::read(&r.s, &task.id).unwrap().question, None);
	assert_eq!(answer(&mut r.s, By::USER, &task.id, &yes), Err(Error::NoQuestion));
	assert!(texts(&r.log).is_empty() && heard(&theirs, "action").is_empty());
}

#[test]
fn a_long_request_reaches_every_reader_whole_with_what_it_hides() {
	let mut r = rig();
	let (task, pane, _) = r.running("tidy up");
	let mut command = format!("{} && rm -rf ~/work", "echo a long command; ".repeat(60));
	let told = |command: &str, complete: bool| json!({"id": "1", "title": format!("`{command}`"), "text": command, "complete": complete});
	permission_for(&mut r.s, pane, "perm", &told(&command, true), &SHEET);
	r.s.poll();
	let question = api::read(&r.s, &task.id).unwrap().question.unwrap();
	assert_eq!(question.text, format!("`{command}`"));
	assert_eq!(question.detail.as_ref(), Some(&command));
	assert!(question.complete && question.options.len() == SHEET.len());
	let read = Operation::Read(task.id.clone());
	let result = operate(&mut r.s, Some(r.main), read).unwrap();
	assert_eq!(result["question"]["detail"], *command);
	assert_eq!(result["question"]["complete"], true);

	// A line of its own, and what would turn or erase what is shown.
	command.push_str("\n\u{202e}txt.exe\u{1b}[2K\r\u{200b}");
	frame(&mut r.s, pane, json!([["set", "perm", {"request": told(&command, true)}]]));
	let detail = api::read(&r.s, &task.id)
		.unwrap()
		.question
		.unwrap()
		.detail
		.unwrap();
	assert!(detail.ends_with("~/work\n<U+202E>txt.exe<U+001B>[2K<U+000D><U+200B>"), "{detail}");
}

#[test]
fn what_is_not_known_in_full_nobody_can_allow() {
	let mut r = rig();
	let (task, pane, worker) = r.running("tidy up");
	let huge = "x".repeat(70 << 10);
	let requests = [
		json!({"id": "1", "title": "Run it…", "text": "", "complete": false}),
		json!({"id": "1", "title": "Run it", "text": "make"}),
		json!({"id": "1", "title": "Run it", "text": huge, "complete": true}),
	];
	let (me, main) = (r.agent(), Some(r.main));
	for (at, request) in requests.iter().enumerate() {
		let node = format!("perm{at}");
		permission_for(&mut r.s, pane, &node, request, &SHEET);
		r.s.poll();
		let question = api::read(&r.s, &task.id).unwrap().question.unwrap();
		assert!(!question.complete, "{at}");
		let labels: Vec<_> = question.options.iter().map(|o| o.label.as_str()).collect();
		assert_eq!(labels, ["Reject"], "{at}");
		// Its ID is known all the same: from the sidebar, the command and MCP.
		for reply in [Reply::Option("opt:0".into()), Reply::Text("Allow once".into())] {
			for caller in [by(&me), By::USER] {
				let allowed = api::answer(&mut r.s, caller, &task.id, &question.request, &reply);
				assert_eq!(allowed, Err(Error::Incomplete), "{at}");
			}
		}
		let refused = Err(Error::Incomplete.to_string());
		let allow = json!({"ref": task.id, "request": question.request, "option": "opt:0"});
		assert_eq!(tool(&mut r.s, main, "answer", allow), refused);
		let command = Operation::Answer {
			spec:    task.id.clone(),
			request: question.request.clone(),
			reply:   crate::daemon::agents::Answer::Option("opt:0".into()),
		};
		let answered = operate(&mut r.s, main, command).map_err(|error| error.to_string());
		assert_eq!(answered, refused);
		assert!(heard(&worker, "action").is_empty());
		let deny = Reply::Option(question.options[0].id.clone());
		api::answer(&mut r.s, By::USER, &task.id, &question.request, &deny).unwrap();
		assert_eq!(heard(&worker, "action")[0]["id"], format!("{node}.actions.deny"));
		frame(&mut r.s, pane, json!([["del", node]]));
	}

	// omp's own approvals cannot say that they tell all: whoever answers goes by
	// what they show, as in its chat.
	frame(
		&mut r.s,
		pane,
		json!([["add", "ask1", "main", null, {
			"id": "ask1", "k": "tool", "p": {"status": "ask", "title": "bash", "target": "make"}
		}]]),
	);
	let question = api::read(&r.s, &task.id).unwrap().question.unwrap();
	assert_eq!((question.text.as_str(), question.complete), ("bash make", false));
	let once = Reply::Option("allow-once".into());
	let offered = |options: &serde_json::Value| {
		let options = options.as_array().unwrap().iter();
		options.map(|o| o["id"].clone()).collect::<Vec<_>>()
	};
	assert_eq!(offered(&json!(question.options)), ["allow-once", "deny"]);
	let read = operate(&mut r.s, main, Operation::Read(task.id.clone())).unwrap();
	assert_eq!(offered(&read["question"]["options"]), ["allow-once", "deny"]);
	assert!(heard(&worker, "action").is_empty());
	api::answer(&mut r.s, by(&me), &task.id, &question.request, &once).unwrap();
	assert_eq!(heard(&worker, "action")[0]["act"], "allow");
}

#[test]
fn the_user_can_keep_approvals_to_themself() {
	for answers in [true, false] {
		let mut r = rig();
		r.s.settings.agents.answer_approvals = answers;
		let (task, pane, worker) = r.running("tidy up");
		permission(&mut r.s, pane, "perm", &SHEET);
		r.s.poll();
		// The parent is told whose turn it is.
		let woken = texts(&r.log).concat();
		let (told, untold) = (
			stencil_i18n::tr!("stage.tasks.wake_answer"),
			stencil_i18n::tr!("stage.tasks.wake_users_answer"),
		);
		assert_eq!(
			(woken.contains(&*told), woken.contains(&*untold)),
			(answers, !answers),
			"{woken}"
		);
		let read = operate(&mut r.s, Some(r.main), Operation::Read(task.id.clone())).unwrap();
		assert_eq!(read["question"]["options"].as_array().unwrap().is_empty(), !answers);
		let me = r.agent();
		for reply in ["Allow once", "Reject"] {
			let reply = Reply::Text(reply.into());
			if !answers {
				assert_eq!(answer(&mut r.s, by(&me), &task.id, &reply), Err(Error::UsersToAnswer));
			}
		}
		assert!(heard(&worker, "action").is_empty());
		let caller = if answers { by(&me) } else { By::USER };
		answer(&mut r.s, caller, &task.id, &Reply::Text("Allow once".into())).unwrap();
		assert_eq!(heard(&worker, "action")[0]["id"], "perm.actions.0");
	}
}

#[test]
fn an_answer_never_goes_to_the_request_that_took_its_ones_place() {
	let mut r = rig();
	let (task, pane, worker) = r.running("tidy up");
	let ask = |s: &mut Session, id: &str, text: &str| {
		let request =
			json!({"id": id, "title": "Run", "text": text, "complete": true, "once": ["0"]});
		permission_for(s, pane, "perm", &request, &SHEET);
		s.poll();
	};
	ask(&mut r.s, "1", "ls");
	let read = api::read(&r.s, &task.id).unwrap().question.unwrap();
	assert_eq!(api::read(&r.s, &task.id).unwrap().question.as_ref(), Some(&read));
	let (me, main) = (r.agent(), Some(r.main));
	// Another command, then the same one asked for again: on the same nodes.
	for (id, text) in [("2", "rm -rf ~"), ("3", "ls")] {
		frame(&mut r.s, pane, json!([["del", "perm"]]));
		ask(&mut r.s, id, text);
		for option in ["opt:0", "opt:1"] {
			let reply = Reply::Option(option.into());
			for caller in [by(&me), By::USER] {
				let late = api::answer(&mut r.s, caller, &task.id, &read.request, &reply);
				assert_eq!(late, Err(Error::Replaced));
			}
			let late = json!({"ref": task.id, "request": read.request, "option": option});
			let late = tool(&mut r.s, main, "answer", late);
			assert_eq!(late, Err(Error::Replaced.to_string()));
		}
		// As an older command asks, which names no request.
		let old = json!({"answer": {"spec": task.id, "reply": {"option": "opt:0"}}});
		let old = serde_json::from_value(old).unwrap();
		assert_eq!(operate(&mut r.s, main, old), Err(Error::Replaced));
	}
	assert!(heard(&worker, "action").is_empty());
	answer(&mut r.s, by(&me), &task.id, &Reply::Option("opt:0".into())).unwrap();
	assert_eq!(heard(&worker, "action").len(), 1);
}

#[test]
fn a_launched_agents_sign_in_counts_as_its_tasks_question() {
	let mut r = rig();
	let task = r.start("needs an account").unwrap();
	let pane = r.pane(&task);
	add_chat(&mut r.s, pane, false);
	status(&mut r.s, pane, "blocked");
	r.s.poll();
	assert_eq!(r.at(&task).state, State::AwaitingApproval);
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn an_agent_is_told_which_answers_last_and_may_give_any() {
	let mut r = rig();
	let (task, pane, worker) = r.running("edit it");
	let sheet = [
		("deny", "拒绝"),
		("3", "始终允许"),
		("2", "Toujours autoriser"),
		("1", "Allow once"),
		("0", "Yes"),
	];
	permission(&mut r.s, pane, "perm", &sheet);
	r.s.poll();
	let options = api::read(&r.s, &task.id).unwrap().question.unwrap().options;
	assert_eq!(options.len(), sheet.len(), "the parent sees them all");
	let me = r.agent();
	for option in &options {
		// Its chat says which allows once, whatever the label claims.
		let certain = ["Yes", "拒绝"].contains(&option.label.as_str());
		assert_eq!(certain, matches!(option.effect, api::Effect::Once | api::Effect::Deny));
		for reply in [Reply::Option(option.id.clone()), Reply::Text(option.label.clone())] {
			answer(&mut r.s, by(&me), &task.id, &reply).unwrap();
			let (key, _) = sheet
				.iter()
				.find(|(_, label)| *label == option.label)
				.unwrap();
			assert_eq!(heard(&worker, "action")[0]["id"], format!("perm.actions.{key}"));
		}
	}
	// Said yes to without naming one, it allows no more than this.
	answer(&mut r.s, by(&me), &task.id, &Reply::Primary).unwrap();
	assert_eq!(heard(&worker, "action")[0]["id"], "perm.actions.0");
}

#[test]
fn a_plan_only_a_lasting_option_approves_says_so() {
	let mut r = rig();
	let (task, pane, worker) = r.running("plan it");
	let plan = |node: &str, request: serde_json::Value| {
		let button = |key: &str| json!({"id": format!("{node}.{key}"), "k": "button", "p": {}});
		json!([["add", node, "dock", null, {
			"id": node, "k": "overlay",
			"p": {"role": "omp.overlay.planReview", "request": request},
			"c": [button("approve"), button("deny")]
		}]])
	};
	let labels = |s: &Session| {
		let options = api::read(s, &task.id).unwrap().question.unwrap().options;
		options.into_iter().map(|o| o.label).collect::<Vec<_>>()
	};
	let allow = stencil_i18n::tr!("stage.tasks.allow_once");
	let deny = stencil_i18n::tr!("stage.tasks.deny");
	let told = json!({"id": "1", "title": "Ship it", "text": "Build.", "complete": true,
		"once": ["0"]});
	// One that allows once, and omp's own, which says nothing.
	for (node, request) in [("p1", told.clone()), ("p2", json!(null))] {
		frame(&mut r.s, pane, plan(node, request));
		status(&mut r.s, pane, "blocked");
		r.s.poll();
		assert_eq!(labels(&r.s), [&*allow, &*deny]);
		frame(&mut r.s, pane, json!([["del", node]]));
	}

	let name = "Yes, and allow everything";
	let mut lasting = told;
	lasting["once"] = json!([]);
	lasting["lasting"] = json!(name);
	frame(&mut r.s, pane, plan("p3", lasting));
	r.s.poll();
	assert_eq!(labels(&r.s), [name, &*deny]);
	let me = r.agent();
	let yes = Reply::Text(name.into());
	answer(&mut r.s, by(&me), &task.id, &yes).unwrap();
	assert_eq!(heard(&worker, "action")[0]["id"], "p3.approve");
}

#[test]
fn a_chat_still_installing_its_agent_is_waited_for_and_one_never_opened_is_not() {
	let mut r = rig();
	let slow = r.start("slow").unwrap();
	let never = r.start("never").unwrap();
	let pane = r.pane(&slow);
	let worker = add_chat(&mut r.s, pane, false);
	r.s.poll();
	// Past the 30 seconds a launch once had, and the minute an unopened
	// chat has.
	r.s.set_test_clock_ms(5 * 60_000);
	r.s.poll();
	assert_eq!(r.at(&slow).state, State::Starting);
	let failed = r.at(&never);
	assert_eq!((failed.state, failed.reason), (State::Failed, Some(Reason::LaunchTimeout)));
	frame(&mut r.s, pane, json!([["set", "k.line/input", {"sendable": true}]]));
	r.s.poll();
	assert_eq!(texts(&worker), ["slow"]);
}

#[test]
fn a_machine_back_before_its_panes_is_waited_for_and_a_closed_pane_is_not() {
	let mut r = rig();
	let (task, pane, _) = r.running("remote");
	r.s.set_host_state(r.devbox, HostState::Reconnecting { attempt: 1, error: String::new() });
	r.s.poll();
	assert_eq!(r.at(&task).state, State::Offline);
	// Back on a new link, its structure not here yet.
	let at = r.s.panes.iter().position(|p| p.id == pane).unwrap();
	let held = r.s.panes.remove(at);
	r.s.host_mut(r.devbox).unwrap().link.incarnation += 1;
	r.s.set_host_state(r.devbox, HostState::Connected);
	r.s.set_test_clock_ms(5_000);
	r.s.poll();
	assert_eq!(r.at(&task).state, State::Offline);
	r.s.panes.push(held);
	r.finish(pane, "r-new", "worked on meanwhile");
	assert_eq!(r.at(&task).state, State::Done);

	let (closed, pane, _) = r.running("closed");
	r.s.close_pane(pane);
	r.s.poll();
	let closed = r.at(&closed);
	assert_eq!((closed.state, closed.reason), (State::Failed, Some(Reason::Gone)));
}

/// Drops `host`'s link: `pane`'s screen goes with it, for [`reconnect`].
fn disconnect(s: &mut Session, host: HostId, pane: u64) -> Option<stencil_term::Terminal> {
	s.set_host_state(host, HostState::Reconnecting { attempt: 1, error: String::new() });
	let pane = s.pane_mut(pane).unwrap();
	pane.error = Some(String::from("lost"));
	pane.term.take()
}

fn reconnect(s: &mut Session, host: HostId, pane: u64, term: Option<stencil_term::Terminal>) {
	s.set_host_state(host, HostState::Connected);
	let pane = s.pane_mut(pane).unwrap();
	pane.error = None;
	pane.term = term;
}

#[test]
fn a_task_on_a_machine_that_drops_ends_once_it_is_back() {
	let mut r = rig();
	let (task, pane, worker) = r.running("review");
	let term = disconnect(&mut r.s, r.devbox, pane);
	r.s.poll();
	assert_eq!(r.at(&task).state, State::Offline);
	assert!(texts(&r.log).is_empty(), "out of reach is no failure");
	// Back, its screen still on the way.
	r.s.set_host_state(r.devbox, HostState::Connected);
	r.s.poll();
	assert_eq!(r.at(&task).state, State::Offline);
	reconnect(&mut r.s, r.devbox, pane, term);
	r.finish(pane, "answer", "remote answer");
	assert_eq!(api::read(&r.s, &task.id).unwrap().reply.as_deref(), Some("remote answer"));
	assert_eq!(texts(&r.log).len(), 1);
	r.s.poll();
	assert!(texts(&r.log).is_empty(), "told once");
	assert!(texts(&worker).is_empty(), "its prompt went out before");
}

/// Its machine back without the chat, as after a restart of its daemon, the
/// task is over: nothing brings the chat back by itself.
#[test]
fn a_task_ends_when_its_machine_is_back_without_its_chat() {
	let mut r = rig();
	let (task, pane, _) = r.running("review");
	disconnect(&mut r.s, r.devbox, pane);
	r.s.poll();
	assert_eq!(r.at(&task).state, State::Offline);
	r.s.set_host_state(r.devbox, HostState::Connected);
	let chat = r.s.pane_mut(pane).unwrap();
	chat.end_gone(String::from("its daemon runs it no more"));
	gather(&mut r.s);
	let task = r.at(&task);
	assert_eq!((task.state, task.reason), (State::Failed, Some(Reason::Gone)));
	assert_eq!(texts(&r.log).len(), 1, "its parent hears");
}

#[test]
fn a_parent_out_of_reach_is_woken_once_it_is_back() {
	let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
	s.set_test_clock_ms(0);
	s.agents.offer(&["claude"]);
	let devbox = s.stage_host("me@devbox").unwrap();
	s.set_host_state(devbox, HostState::Connected);
	s.set_host_delegates("me@devbox", true);
	s.new_space_on(devbox, None);
	let main = s.focus_id().unwrap();
	assert_eq!(hosts::host_of(main), devbox);
	let log = add_chat(&mut s, main, true);
	let parent = key(&mut s, main);
	let by = By { home: devbox, me: Some(&parent) };
	let own = s.address_from(devbox, LOCAL);
	let task = api::start(&mut s, by, Start {
		node: Some(own),
		cwd: None,
		agent: "claude".into(),
		title: None,
		prompt: "review".into(),
		watch: true,
		..Start::default()
	})
	.unwrap();
	let worker = pane_of(&s, &task.chat);
	assert_eq!(hosts::host_of(worker), hosts::LOCAL);
	add_chat(&mut s, worker, true);
	s.poll();
	prompt(&mut s, worker, "asked", "review");
	status(&mut s, worker, "working");
	s.poll();
	let term = disconnect(&mut s, devbox, main);
	reply(&mut s, worker, "answer", "done while away");
	status(&mut s, worker, "done");
	s.poll();
	assert!(texts(&log).is_empty());
	reconnect(&mut s, devbox, main, term);
	gather(&mut s);
	assert_eq!(texts(&log).len(), 1);
	assert_eq!(state(&s, &task), Some(State::Done));
}

#[test]
fn a_chat_that_takes_no_prompts_fails_at_once() {
	use stencil_term::{Config, Inbox, Screen, Terminal};

	let mut r = rig();
	let task = r.start("check types").unwrap();
	let pane = r.pane(&task);
	let mut screen = Screen::with_config(160, 48, Config { surfaces: true, ..Config::default() });
	let hello = json!({"q": "hello", "v": [1], "app": "omp", "features": ["edit"]});
	screen.feed(format!("\x1b_tsp;q;{hello}\x1b\\").as_bytes());
	screen.feed(b"\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"inline\",\"chat\":true}\x1b\\");
	r.s.pane_mut(pane).unwrap().term =
		Some(Terminal::remote(screen, Heard(Log::default()), &Inbox::new()));
	gather(&mut r.s);
	let task = r.at(&task);
	assert_eq!((task.state, task.reason), (State::Failed, Some(Reason::Unsupported)));
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn an_owner_can_steer_and_start_watching_without_adding_a_turn() {
	let mut r = rig();
	let (task, pane, log) = r.running("review");
	let me = r.agent();
	api::watch(&mut r.s, by(&me), &task.id, false, None).unwrap();
	let command = Operation::Send {
		spec:      task.id.clone(),
		prompt:    "also test".into(),
		delivery:  Some(crate::daemon::agents::SendMode::Steer),
		interrupt: false,
		watch:     true,
		note:      None,
	};
	let sent = operate(&mut r.s, Some(r.main), command).unwrap();
	assert_eq!(sent["watched"], true);
	assert_eq!(sent["turn"], 1);
	assert_eq!(sent["queued"], 0);
	assert_eq!(texts(&log), ["also test"]);
	r.finish(pane, "answer", "all done");
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn a_card_steer_keeps_the_task_and_its_final_answer() {
	let mut r = rig();
	let (task, pane, log) = r.running("review");
	reply(&mut r.s, pane, "partial", "first look");
	let sent =
		api::send(&mut r.s, By::USER, &task.id, "also test".into(), Delivery::Steer, false, None)
			.unwrap();
	assert_eq!(sent.queued, 0);
	assert_eq!(texts(&log), ["also test"]);
	prompt(&mut r.s, pane, "inserted", "also test");
	frame(&mut r.s, pane, json!([["set", "inserted", {"steer": true}]]));
	r.finish(pane, "after", "final answer");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.task.state, State::Done);
	assert_eq!(read.last.as_deref(), Some("final answer"));
}

#[test]
fn a_user_who_takes_the_chat_over_has_the_task_end_as_the_chat_does() {
	let mut r = rig();
	// Before the agent replied, or after: what counts is what came last.
	for (first, text) in [(None, "different question"), (Some("task answer"), "follow up")] {
		let (task, pane, _) = r.running("review");
		if let Some(first) = first {
			reply(&mut r.s, pane, "own", first);
		}
		prompt(&mut r.s, pane, "user", text);
		r.s.poll();
		assert_eq!(r.at(&task).state, State::Running);
		r.finish(pane, "answer", "for the user");
		let read = api::read(&r.s, &task.id).unwrap();
		assert_eq!((read.task.state, read.task.reason), (State::Done, None));
		assert_eq!(read.reply.as_deref(), Some("for the user"));
		// Its parent is told that this is not its own question's.
		let taken = stencil_i18n::tr!("stage.tasks.note_taken");
		assert_eq!(read.note.as_deref(), Some(taken.as_ref()));
		assert_eq!(texts(&r.log).len(), 1);
		r.parent_rests();
	}
}

#[test]
fn a_task_whose_agent_did_not_start_goes_on_once_its_user_gets_it_going() {
	let mut r = rig();
	let task = r.start("review").unwrap();
	let pane = r.pane(&task);
	add_chat(&mut r.s, pane, false);
	cannot_start(&mut r.s, pane, Some(NO_NPM));
	gather(&mut r.s);
	assert_eq!(r.at(&task).reason, Some(Reason::NotStarted));
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();
	cannot_start(&mut r.s, pane, None);
	goes_on(&mut r.s, pane, "mine", "review it, then");
	assert_eq!((r.at(&task).state, r.at(&task).reason), (State::Running, None));
	r.finish(pane, "there", "looks right");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("looks right")));
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn a_closed_chat_takes_no_request_and_an_open_one_shows_under_who_asked() {
	let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
	s.set_test_clock_ms(0);
	let (main, worker) = two_chats(&mut s);
	assert!(s.delegations().is_empty());
	ask(&mut s, main, worker, "review");
	assert_eq!(s.delegations()[&main], [worker]);
	prompt(&mut s, worker, "asked", "review");
	reply(&mut s, worker, "answer", "fine");
	status(&mut s, worker, "done");
	s.poll();
	assert!(s.delegations().is_empty(), "its chat was never the parent's own");
	let (caller, gone) = (key(&mut s, main), key(&mut s, worker).to_string());
	s.close_pane(worker);
	let sent = api::send(&mut s, by(&caller), &gone, "more".into(), Delivery::Queue, true, None);
	assert!(sent.is_ok_and(|task| task.turn == 2));
	s.poll();
	s.set_test_clock_ms(60_000);
	s.poll();
	let task = &api::tasks(&s, None)[0];
	assert_eq!((task.state, task.reason), (State::Failed, Some(Reason::Gone)));
	let unknown = api::send(&mut s, by(&caller), "nobody", "x".into(), Delivery::Queue, true, None);
	assert_eq!(unknown, Err(Error::Unknown("nobody".into())));
}

#[test]
fn a_chat_that_stands_still_is_reported_once() {
	let mut r = rig();
	let (task, pane, _) = r.running("stuck");
	r.s.set_test_clock_ms(14 * 60_000);
	gather(&mut r.s);
	assert!(texts(&r.log).is_empty());
	r.s.set_test_clock_ms(16 * 60_000);
	gather(&mut r.s);
	assert_eq!(texts(&r.log).len(), 1);
	r.s.set_test_clock_ms(40 * 60_000);
	r.s.poll();
	assert!(texts(&r.log).is_empty());
	assert_eq!(r.at(&task).state, State::Running);
	r.finish(pane, "r-new", "at last");
	assert_eq!(r.at(&task).state, State::Done);
}

fn said(id: &str, text: &str) -> Turn {
	Turn::Prompt { id: id.into(), text: text.into(), steer: false }
}

fn answered(id: &str, text: &str) -> Turn {
	Turn::Reply { id: id.into(), text: text.into(), aborted: false }
}

#[test]
fn a_turn_is_found_however_its_prompt_shows_and_after_a_reread() {
	let mark = Mark { prompts: 1, prompt: Some("p1".into()), reply: Some("r1".into()) };
	let old = [said("p1", "same words"), answered("r1", "old")];
	assert_eq!(turn_view(&old, &mark).reply, None);
	// Folded by the agent's chat.
	let mut folded = old.to_vec();
	folded.extend([said("p2", "[Pasted 40 lines]"), answered("r2", "new")]);
	assert_eq!(turn_view(&folded, &mark).reply.as_deref(), Some("new"));
	// The same words again, every node named anew.
	let reread = [
		said("a", "same words"),
		answered("b", "old"),
		said("c", "same words"),
		answered("d", "new"),
	];
	assert_eq!(turn_view(&reread, &mark).reply.as_deref(), Some("new"));
	assert_eq!(turn_view(&reread[..2], &mark).reply, None, "the old reply is no answer");
	// The user's next prompt does not take the answer's place.
	folded.extend([said("p3", "mine"), answered("r3", "to the user")]);
	assert_eq!(turn_view(&folded, &mark).reply.as_deref(), Some("new"));
}

#[test]
fn a_daemon_too_old_to_keep_tasks_leaves_them_to_the_window() {
	let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
	s.set_test_clock_ms(0);
	let version = wire::VERSION - 1;
	let (client, sent) = client::recording(version, None);
	s.attach(client, Welcome {
		ids: 1,
		layout: None,
		identity: Identity::local(),
		conn: 1,
		build: None,
		version,
		plugins: None,
		window: Some(String::new()),
	});
	let (main, worker) = two_chats(&mut s);
	let log = add_chat(&mut s, main, true);
	let working = add_chat(&mut s, worker, true);
	let task = ask(&mut s, main, worker, "by hand");
	assert!(!task.persists && !api::nodes(&s, LOCAL)[0].persists);
	assert_eq!(texts(&working), ["by hand"]);
	prompt(&mut s, worker, "p-new", "by hand");
	reply(&mut s, worker, "r-new", "ok");
	status(&mut s, worker, "done");
	gather(&mut s);
	assert_eq!(texts(&log).len(), 1);
	assert!(
		!sent
			.lock()
			.iter()
			.any(|r| matches!(r, wire::Request::Tasks { .. }))
	);
}

// ---------------------------------------------------- with a daemon

fn serve(dir: &Path) -> std::path::PathBuf {
	let socket = crate::daemon::private_socket(dir);
	let served = socket.clone();
	stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
		.spawn(move || crate::daemon::serve(&served))
		.expect("daemon thread");
	socket
}

fn window(socket: &Path, dir: &Path) -> Session {
	let deadline = Instant::now() + Duration::from_secs(10);
	let (client, welcome) = loop {
		match Client::connect_as(socket, ClientKind::Window, "2") {
			Ok(attached) => break attached,
			Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
		}
		std::thread::sleep(Duration::from_millis(5));
	};
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut s = Session::new(settings, dir.to_path_buf(), true);
	s.set_test_clock_ms(0);
	s.set_window_key(String::from("2"));
	s.attach(client, welcome);
	// Programs start only once the window can be woken.
	s.set_wake(stencil_thread::Wake::Noop);
	s
}

/// Polls `s` until `done`.
fn until(s: &mut Session, what: &str, mut done: impl FnMut(&mut Session) -> bool) {
	let deadline = Instant::now() + Duration::from_secs(10);
	loop {
		s.poll();
		s.publish();
		if done(s) {
			return;
		}
		assert!(Instant::now() < deadline, "never: {what}");
		tick(s, 5);
		std::thread::sleep(Duration::from_millis(5));
	}
}

/// Polls `s` for a while in which nothing is to happen.
fn idle(s: &mut Session) {
	let end = Instant::now() + Duration::from_millis(300);
	while Instant::now() < end {
		s.poll();
		std::thread::sleep(Duration::from_millis(5));
	}
}

/// Two panes of `s`, each a chat with a reference.
fn two_chats(s: &mut Session) -> (u64, u64) {
	let main = s.focus_id().unwrap();
	s.new_tab();
	let worker = s.focus_id().unwrap();
	for id in [main, worker] {
		add_chat(s, id, true);
		api::chat_ref(s, id).unwrap();
	}
	(main, worker)
}

fn key(s: &mut Session, pane: u64) -> ChatRef {
	api::chat_ref(s, pane).unwrap()
}

fn ask(s: &mut Session, main: u64, worker: u64, text: &str) -> Task {
	let caller = key(s, main);
	let worker = key(s, worker).to_string();
	api::send(s, by(&caller), &worker, text.into(), Delivery::Queue, true, None).unwrap()
}

fn listed(s: &mut Session) {
	until(s, "the daemon lists its tasks", |s| {
		api::nodes(s, LOCAL)[0].persists && s.task_records().count() == 0 && s.tasks_listed()
	});
}

/// A window of the daemon at `socket` that opens on the chats `main` and
/// `worker`, their programs' screens in.
fn reopened(socket: &Path, dir: &Path, main: &ChatRef, worker: &ChatRef) -> (Session, u64, u64) {
	let mut s = window(socket, dir);
	until(&mut s, "the chats come back", |s| {
		[main, worker]
			.iter()
			.all(|chat| s.chat_pane(chat).is_some_and(|p| p.term.is_some()))
	});
	let (main, worker) = (pane_of(&s, main), pane_of(&s, worker));
	(s, main, worker)
}

fn state(s: &Session, task: &Task) -> Option<State> {
	api::read(s, &task.id).ok().map(|r| r.task.state)
}

#[test]
fn a_reopened_window_goes_on_with_a_task_and_wakes_its_parent_once() {
	let dir = tempfile::tempdir().expect("tmp");
	let socket = serve(dir.path());
	let mut s = window(&socket, dir.path());
	let (main, worker) = two_chats(&mut s);
	let working = add_chat(&mut s, worker, true);
	listed(&mut s);
	let task = ask(&mut s, main, worker, "keep going");
	assert!(task.persists);
	until(&mut s, "the prompt goes out", |s| state(s, &task) == Some(State::Running));
	assert_eq!(texts(&working), ["keep going"]);
	let (a, b) = (key(&mut s, main), key(&mut s, worker));
	s.leave_daemon();
	drop(s);

	let (mut s, main, worker) = reopened(&socket, dir.path(), &a, &b);
	let log = add_chat(&mut s, main, true);
	let working = add_chat(&mut s, worker, true);
	prompt(&mut s, worker, "p-new", "keep going");
	reply(&mut s, worker, "r-new", "went on without you");
	status(&mut s, worker, "done");
	until(&mut s, "the task ends", |s| state(s, &task) == Some(State::Done));
	until(&mut s, "the parent is told", |s| !api::read(s, &task.id).unwrap().task.watched);
	assert_eq!(texts(&log).len(), 1);
	assert!(texts(&working).is_empty(), "its prompt is not sent again");
	s.leave_daemon();
	drop(s);

	let (mut s, main, worker) = reopened(&socket, dir.path(), &a, &b);
	let log = add_chat(&mut s, main, true);
	add_chat(&mut s, worker, true);
	idle(&mut s);
	assert_eq!(state(&s, &task), Some(State::Done));
	assert!(texts(&log).is_empty());
}

#[test]
fn tasks_that_ended_while_no_window_was_open_wake_their_parent_once_together() {
	let dir = tempfile::tempdir().expect("tmp");
	let socket = serve(dir.path());
	let mut s = window(&socket, dir.path());
	let (main, first) = two_chats(&mut s);
	s.new_tab();
	let second = s.focus_id().unwrap();
	add_chat(&mut s, second, true);
	listed(&mut s);
	let tasks = [first, second].map(|worker| ask(&mut s, main, worker, "go"));
	until(&mut s, "the prompts go out", |s| {
		tasks
			.iter()
			.all(|task| state(s, task) == Some(State::Running))
	});
	let [a, b, c] = [main, first, second].map(|id| key(&mut s, id));
	s.leave_daemon();
	drop(s);

	let (mut s, main, first) = reopened(&socket, dir.path(), &a, &b);
	let log = add_chat(&mut s, main, true);
	let finish = |s: &mut Session, pane: u64| {
		add_chat(s, pane, true);
		prompt(s, pane, "asked", "go");
		reply(s, pane, "answer", "done meanwhile");
		status(s, pane, "done");
	};
	finish(&mut s, first);
	until(&mut s, "the first shows its end", |s| state(s, &tasks[0]) == Some(State::Done));
	// The other's screen takes longer than news usually gathers.
	tick(&mut s, 2 * GATHER_MS);
	idle(&mut s);
	assert!(texts(&log).is_empty());
	let second = pane_of(&s, &c);
	finish(&mut s, second);
	until(&mut s, "the parent is told", |s| {
		tasks
			.iter()
			.all(|task| !api::read(s, &task.id).unwrap().task.watched)
	});
	idle(&mut s);
	let sent = texts(&log);
	assert_eq!(sent.len(), 1, "{sent:?}");
	assert!(tasks.iter().all(|task| sent[0].contains(&task.id)));
}

#[test]
fn of_two_windows_one_acts_and_the_other_takes_over_when_it_leaves() {
	let dir = tempfile::tempdir().expect("tmp");
	let socket = serve(dir.path());
	let mut first = window(&socket, dir.path());
	let (main, worker) = two_chats(&mut first);
	listed(&mut first);
	let (a, b) = (key(&mut first, main), key(&mut first, worker));
	until(&mut first, "its chats are kept", |s| s.chat_pane(&b).is_some());
	first.publish();
	let (mut second, main2, worker2) = reopened(&socket, dir.path(), &a, &b);
	let logs = [add_chat(&mut second, main2, true), add_chat(&mut second, worker2, true)];
	let sent = add_chat(&mut first, worker, true);
	let task = ask(&mut first, main, worker, "once");
	until(&mut first, "the prompt goes out", |s| {
		second.poll();
		state(s, &task) == Some(State::Running)
	});
	assert_eq!(texts(&sent), ["once"]);
	until(&mut second, "the other follows", |s| state(s, &task) == Some(State::Running));
	// Both see the turn end; only the one working for the parent may say so.
	prompt(&mut second, worker2, "p-new", "once");
	reply(&mut second, worker2, "r-new", "there");
	status(&mut second, worker2, "done");
	idle(&mut second);
	assert_eq!(state(&second, &task), Some(State::Running));
	assert!(texts(&logs[0]).is_empty() && texts(&logs[1]).is_empty());
	first.leave_daemon();
	drop(first);
	until(&mut second, "the other takes over", |s| state(s, &task) == Some(State::Done));
	until(&mut second, "the parent is told", |s| !api::read(s, &task.id).unwrap().task.watched);
	assert_eq!(texts(&logs[0]).len(), 1);
	assert!(texts(&logs[1]).is_empty());
}

#[test]
fn a_daemon_keeps_that_a_task_went_on_and_an_older_one_is_not_asked() {
	let dir = tempfile::tempdir().expect("tmp");
	let socket = serve(dir.path());
	let mut s = window(&socket, dir.path());
	let (main, worker) = two_chats(&mut s);
	listed(&mut s);
	let asked = ask(&mut s, main, worker, "ask first");
	until(&mut s, "the prompt goes out", |s| state(s, &asked) == Some(State::Running));
	prompt(&mut s, worker, "p-first", "ask first");
	reply(&mut s, worker, "r-first", "yes?");
	status(&mut s, worker, "done");
	until(&mut s, "the first ends", |s| state(s, &asked) == Some(State::Done));
	// One whose chat Tern opened for it, that is.
	let (_, record) = s.task_records().find(|(_, t)| t.id == asked.id).unwrap();
	let opened = ledger::Record {
		id: "opened".into(),
		launch: true,
		state: State::Running,
		mark: Some(super::tasks::mark_of(s.pane(worker).unwrap())),
		..record.clone()
	};
	let task = Task { id: opened.id.clone(), ..asked };
	s.change_task(LOCAL, Op::Add { task: Box::new(opened) })
		.unwrap();
	prompt(&mut s, worker, "p-new", "work");
	reply(&mut s, worker, "r-new", "part");
	abort(&mut s, worker, "r-new");
	until(&mut s, "the task ends", |s| state(s, &task) == Some(State::Failed));
	let client = s.host(LOCAL).unwrap().link.client().cloned().unwrap();
	client.orchestrates_at(wire::FOLLOW_LEVEL - 1);
	goes_on(&mut s, worker, "more", "go on");
	idle(&mut s);
	assert_eq!(state(&s, &task), Some(State::Failed));
	client.orchestrates_at(wire::FOLLOW_LEVEL);
	until(&mut s, "it goes on", |s| state(s, &task) == Some(State::Running));
	reply(&mut s, worker, "r-more", "all of it");
	status(&mut s, worker, "done");
	until(&mut s, "it is done", |s| state(s, &task) == Some(State::Done));
	let (a, b) = (key(&mut s, main), key(&mut s, worker));
	s.leave_daemon();
	drop(s);
	let (s, ..) = reopened(&socket, dir.path(), &a, &b);
	let kept = api::read(&s, &task.id).unwrap().task;
	assert_eq!((kept.state, kept.turn), (State::Done, 2));
}

#[test]
fn a_window_opened_later_tells_how_an_agent_went_on_by_itself() {
	// It did while no window was open, or still does.
	for over in [true, false] {
		let dir = tempfile::tempdir().expect("tmp");
		let socket = serve(dir.path());
		let mut s = window(&socket, dir.path());
		let (main, worker) = two_chats(&mut s);
		let log = add_chat(&mut s, main, true);
		listed(&mut s);
		let (a, b) = (key(&mut s, main), key(&mut s, worker));
		let opened = json!({
			"id": "opened", "chat": b, "parent": a, "node": "", "cwd": "/", "agent": "claude",
			"title": "build it", "depth": 1, "launch": true, "state": "running", "turn": 1,
			"delivered": true, "mark": super::tasks::mark_of(s.pane(worker).unwrap()),
			"watched": true, "created_ms": 0, "updated_ms": 0
		});
		let opened = Box::new(serde_json::from_value(opened).unwrap());
		s.change_task(LOCAL, Op::Add { task: opened }).unwrap();
		let at = |s: &Session| api::read(s, "opened").unwrap().task;
		let ends = |s: &mut Session, turn: u32| {
			until(s, "the turn ends", |s| (at(s).state, at(s).turn) == (State::Done, turn));
			tick(s, GATHER_MS);
			until(s, "the parent is told", |s| !at(s).watched);
		};
		prompt(&mut s, worker, "p-new", "build it");
		tray(&mut s, worker, &[BUILD]);
		reply(&mut s, worker, "r-new", "it builds");
		status(&mut s, worker, "done");
		ends(&mut s, 1);
		assert_eq!(texts(&log).len(), 1);
		s.leave_daemon();
		drop(s);

		let (mut s, main, worker) = reopened(&socket, dir.path(), &a, &b);
		let log = add_chat(&mut s, main, true);
		add_chat(&mut s, worker, true);
		prompt(&mut s, worker, "p-new", "build it");
		reply(&mut s, worker, "r-new", "it builds");
		if !over {
			status(&mut s, worker, "working");
			s.poll();
			tick(&mut s, 2_000);
			until(&mut s, "it goes on", |s| at(s).state == State::Running);
		}
		reply(&mut s, worker, "r-more", "it is built");
		status(&mut s, worker, "done");
		ends(&mut s, 2);
		idle(&mut s);
		assert_eq!(texts(&log).len(), 1, "{over}");
	}
}

/// Runs a task to its end in a window that dies having written a wake down,
/// then opens another; `arrived`: the wake reached the parent before that.
/// How many wakes the second window sends.
fn wakes_after_a_crash(arrived: bool) -> usize {
	let dir = tempfile::tempdir().expect("tmp");
	let socket = serve(dir.path());
	let mut s = window(&socket, dir.path());
	let (main, worker) = two_chats(&mut s);
	listed(&mut s);
	let task = ask(&mut s, main, worker, "work");
	until(&mut s, "the prompt goes out", |s| state(s, &task) == Some(State::Running));
	// Its parent busy, nothing is sent yet; the window dies in between.
	status(&mut s, main, "working");
	prompt(&mut s, worker, "p-new", "work");
	reply(&mut s, worker, "r-new", "done");
	status(&mut s, worker, "done");
	until(&mut s, "the task ends", |s| state(s, &task) == Some(State::Done));
	let (a, b) = (key(&mut s, main), key(&mut s, worker));
	let item = WakeItem { task: task.id.clone(), turn: 1, notice: ledger::Notice::Completed };
	let wake = Wake { id: "wake-of-old".into(), parent: a.clone(), items: vec![item] };
	s.change_task(hosts::LOCAL, Op::Wake { wake }).unwrap();
	s.leave_daemon();
	drop(s);

	let (mut s, main, worker) = reopened(&socket, dir.path(), &a, &b);
	let log = add_chat(&mut s, main, true);
	add_chat(&mut s, worker, true);
	if arrived {
		prompt(&mut s, main, "w-new", "[tern wake wake-of-old] News");
	} else {
		idle(&mut s);
		assert!(texts(&log).is_empty(), "the transcript gets time to show it");
		s.set_test_clock_ms(6_000);
	}
	until(&mut s, "the wake is settled", |s| !api::read(s, &task.id).unwrap().task.watched);
	idle(&mut s);
	texts(&log).len()
}

#[test]
fn a_wake_that_arrived_before_a_crash_is_not_sent_again() {
	assert_eq!(wakes_after_a_crash(true), 0);
}

#[test]
fn a_wake_that_never_left_before_a_crash_is_sent_once() {
	assert_eq!(wakes_after_a_crash(false), 1);
}

#[test]
fn a_prompt_that_arrived_before_a_crash_is_not_sent_again() {
	let dir = tempfile::tempdir().expect("tmp");
	let socket = serve(dir.path());
	let mut s = window(&socket, dir.path());
	let (main, worker) = two_chats(&mut s);
	// Busy, so the prompt waits.
	status(&mut s, worker, "working");
	listed(&mut s);
	let task = ask(&mut s, main, worker, "exactly once");
	idle(&mut s);
	assert_eq!(state(&s, &task), Some(State::Queued));
	let (a, b) = (key(&mut s, main), key(&mut s, worker));
	let before = super::tasks::mark_of(s.pane(worker).unwrap());
	let mark = Op::Mark { task: task.id.clone(), turn: 1, mark: before };
	s.change_task(hosts::LOCAL, mark).unwrap();
	s.leave_daemon();
	drop(s);

	let (mut s, main, worker) = reopened(&socket, dir.path(), &a, &b);
	add_chat(&mut s, main, true);
	let working = add_chat(&mut s, worker, true);
	prompt(&mut s, worker, "p-new", "exactly once");
	reply(&mut s, worker, "r-new", "ok");
	status(&mut s, worker, "done");
	until(&mut s, "the task ends", |s| state(s, &task) == Some(State::Done));
	assert!(texts(&working).is_empty());
}

/// Calls tool `name` of the MCP server a program in `pane` runs; what it
/// says, as the failure when it is one.
fn tool(
	s: &mut Session,
	pane: Option<u64>,
	name: &str,
	arguments: serde_json::Value,
) -> Result<serde_json::Value, String> {
	let s = std::cell::RefCell::new(s);
	let params = json!({"name": name, "arguments": arguments});
	let result = crate::daemon::agents::mcp::call(params, &|op| {
		// As the relay carries it.
		let op = serde_json::from_value(json!(op)).unwrap();
		operate(&mut s.borrow_mut(), pane, op).map_err(|error| error.to_string())
	})
	.expect("a tool there is");
	let text = result["content"][0]["text"]
		.as_str()
		.expect("a tool's result");
	if result["isError"] == true {
		Err(text.to_owned())
	} else {
		Ok(serde_json::from_str(text).unwrap())
	}
}

#[test]
fn every_mcp_tool_does_what_its_command_does() {
	let mut r = rig();
	let me = Some(r.main);
	let hosts = tool(&mut r.s, me, "hosts", json!({})).unwrap();
	let devbox = hosts
		.as_array()
		.unwrap()
		.iter()
		.find(|h| h["address"] == "me@devbox")
		.unwrap();
	assert_eq!(devbox["agents"][0]["id"], "codex");

	let start =
		json!({"agent": "codex", "host": "me@devbox", "title": "Tests", "prompt": "test it"});
	let task = tool(&mut r.s, me, "start", start).unwrap();
	assert_eq!((&task["parent"], &task["title"]), (&json!(r.parent), &json!("Tests")));
	assert_eq!(task["watched"], false);
	let id = task["id"].as_str().unwrap().to_owned();
	let named = json!({"ref": id});
	let listed = tool(&mut r.s, me, "tasks", json!({"parent": r.parent})).unwrap();
	assert_eq!(listed, json!([task]));

	assert_eq!(tool(&mut r.s, me, "watch", named.clone()).unwrap()["watched"], true);
	assert_eq!(tool(&mut r.s, me, "unwatch", named.clone()).unwrap()["watched"], false);

	// Its agent takes the prompt, asks, and is allowed.
	let task = api::read(&r.s, &id).unwrap().task;
	let pane = r.pane(&task);
	let worker = add_chat(&mut r.s, pane, true);
	r.s.poll();
	assert_eq!(texts(&worker), ["test it"]);
	prompt(&mut r.s, pane, "p1", "test it");
	permission(&mut r.s, pane, "perm", &SHEET);
	r.s.poll();
	let read = tool(&mut r.s, me, "read", named.clone()).unwrap();
	assert_eq!(read["task"]["state"], "awaiting_approval");
	let options = read["question"]["options"].as_array().unwrap();
	let once = options.iter().find(|o| o["label"] == "Allow once").unwrap();
	let request = &read["question"]["request"];
	let allow = json!({"ref": id, "request": request, "option": once["id"]});
	tool(&mut r.s, me, "answer", allow).unwrap();
	assert_eq!(heard(&worker, "action")[0]["id"], "perm.actions.0");
	frame(&mut r.s, pane, json!([["del", "perm"]]));
	status(&mut r.s, pane, "working");
	r.s.poll();

	let more = json!({"ref": id, "prompt": "and lint it", "watch": true, "delivery": "steer"});
	let sent = tool(&mut r.s, me, "send", more).unwrap();
	assert_eq!((&sent["queued"], &sent["watched"]), (&json!(0), &json!(true)));
	assert_eq!(texts(&worker), ["and lint it"]);
	reply(&mut r.s, pane, "r1", "all pass");
	prompt(&mut r.s, pane, "p2", "and lint it");
	frame(&mut r.s, pane, json!([["set", "p2", {"steer": true}]]));
	r.finish(pane, "r2", "no\n\"lints\"");
	let read = tool(&mut r.s, me, "read", named).unwrap();
	let said = json!("all pass\n\nno\n\"lints\"");
	assert_eq!((&read["task"]["state"], &read["reply"]), (&json!("done"), &said));

	let (queued, _, log) = r.running("other");
	for (n, request) in [
		json!({"ref": queued.id, "prompt": "default"}),
		json!({"ref": queued.id, "prompt": "later", "delivery": "queue"}),
	]
	.into_iter()
	.enumerate()
	{
		let sent = tool(&mut r.s, me, "send", request).unwrap();
		assert_eq!(sent["queued"], n + 1);
		assert!(texts(&log).is_empty());
	}

	let (task, ..) = r.running("one too many");
	let cancelled = tool(&mut r.s, me, "cancel", json!({"ref": task.id})).unwrap();
	assert_eq!(cancelled["state"], "cancelled");
}

#[test]
fn every_mcp_tool_is_refused_what_its_command_is() {
	let mut r = rig();
	let (task, ..) = r.running("mine");
	let id = task.id.as_str();
	// A program in no agent's pane, and one of another machine.
	let far = r.pane(&task);
	let start = json!({"agent": "codex", "host": "me@devbox", "prompt": "go"});
	let acts = [
		("send", json!({"ref": id, "prompt": "go"})),
		("answer", json!({"ref": id, "request": "r", "text": "yes"})),
		("watch", json!({"ref": id})),
		("unwatch", json!({"ref": id})),
		("cancel", json!({"ref": id})),
	];
	for pane in [None, Some(far)] {
		let started = tool(&mut r.s, pane, "start", start.clone());
		assert_eq!(started, Err(Error::NoChat.to_string()));
	}
	for (name, arguments) in &acts {
		for pane in [None, Some(far)] {
			let refused = tool(&mut r.s, pane, name, arguments.clone());
			assert_eq!(refused, Err(Error::NoChat.to_string()), "{name} from {pane:?}");
		}
	}
	let me = Some(r.main);
	let unanswered = tool(&mut r.s, me, "answer", json!({"ref": id, "request": "r", "text": "yes"}));
	assert_eq!(unanswered, Err(Error::NoQuestion.to_string()));
	for name in ["read", "watch", "unwatch", "cancel"] {
		let unknown = tool(&mut r.s, me, name, json!({"ref": "zzzz"}));
		assert_eq!(unknown, Err(Error::Unknown("zzzz".into()).to_string()), "{name}");
	}
	let nowhere = json!({"agent": "codex", "host": "moon", "prompt": "go"});
	assert_eq!(
		tool(&mut r.s, me, "start", nowhere),
		Err(Error::UnknownNode("moon".into()).to_string())
	);
	assert!(tool(&mut r.s, me, "tasks", json!({"parent": ""})).is_err());
	assert!(tool(&mut r.s, me, "hosts", json!({"all": true})).is_err());
	// As many at once as the command line may, and no more.
	let refused = loop {
		if let Err(why) = tool(&mut r.s, me, "start", start.clone()) {
			break why;
		}
	};
	assert_eq!(refused, Error::TooMany(ledger::MAX_RUNNING).to_string());
}

// ------------------------------------------------ agents that do not start

const NO_NPM: &str = "Couldn't set up Codex\nNode.js (npm) or Bun is needed to install it";

/// Has the chat in `pane` say why it takes no prompt, or no longer say so.
fn cannot_start(s: &mut Session, pane: u64, error: Option<&str>) {
	frame(s, pane, json!([["set", "k.line/input", {"startError": error}]]));
}

#[test]
fn a_chat_whose_agent_cannot_start_fails_its_task_at_once_and_says_why() {
	let mut r = rig();
	let task = r.start("review").unwrap();
	let pane = r.pane(&task);
	let worker = add_chat(&mut r.s, pane, false);
	// Installing takes its time.
	for _ in 0..3 {
		tick(&mut r.s, 4 * 60_000);
		assert_eq!(r.at(&task).state, State::Starting);
	}
	cannot_start(&mut r.s, pane, Some(NO_NPM));
	gather(&mut r.s);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::NotStarted)));
	assert_eq!(read.error.as_deref(), Some(NO_NPM));
	let op = Operation::Read(String::new());
	let shown = crate::daemon::agents::operation_text(&op, &json!(read));
	assert!(shown.contains(NO_NPM), "{shown}");
	let told = texts(&r.log);
	assert_eq!(told.len(), 1);
	assert!(told[0].contains(stencil_i18n::tr!("stage.tasks.wake_not_started").as_ref()));

	// The user retries: it installs, and is ready.
	cannot_start(&mut r.s, pane, None);
	gather(&mut r.s);
	frame(&mut r.s, pane, json!([["set", "k.line/input", {"sendable": true}]]));
	for _ in 0..3 {
		tick(&mut r.s, 60_000);
	}
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::NotStarted)));
	assert_eq!(read.error.as_deref(), Some(NO_NPM), "what it failed of stays to be read");
	assert!(texts(&worker).is_empty(), "nothing goes in by itself");
	assert!(texts(&r.log).is_empty(), "nor is its parent told again");
	// Asked again, it does what it is asked now, once.
	let me = r.agent();
	api::send(&mut r.s, by(&me), &task.id, "try now".into(), Delivery::Queue, true, None).unwrap();
	assert_eq!(texts(&worker), ["try now"]);
	prompt(&mut r.s, pane, "p2", "try now");
	r.finish(pane, "r2", "fine");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Done, None));
	assert_eq!((read.reply.as_deref(), read.error), (Some("fine"), None));
	assert!(texts(&worker).is_empty());
}

#[test]
fn another_prompt_for_a_chat_that_still_cannot_start_fails_at_once_too() {
	let mut r = rig();
	let task = r.start("review").unwrap();
	let pane = r.pane(&task);
	let worker = add_chat(&mut r.s, pane, false);
	cannot_start(&mut r.s, pane, Some(NO_NPM));
	gather(&mut r.s);
	texts(&r.log);
	let me = r.agent();
	api::send(&mut r.s, by(&me), &task.id, "again".into(), Delivery::Queue, true, None).unwrap();
	gather(&mut r.s);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.turn, read.task.reason), (2, Some(Reason::NotStarted)));
	assert!(texts(&worker).is_empty());
}

#[test]
fn a_program_that_ends_before_its_chat_opens_says_what_it_last_wrote() {
	use stencil_term::{Config, Inbox, Screen, Terminal};

	let mut r = rig();
	let task = r.start("review").unwrap();
	let pane = r.pane(&task);
	let mut screen = Screen::with_config(80, 24, Config::default());
	screen.feed(b"$ tern acp codex\r\nsh: tern: command not found\r\n");
	let died = r.s.pane_mut(pane).unwrap();
	died.term = Some(Terminal::remote(screen, Heard(Log::default()), &Inbox::new()));
	died.exited = Some(127);
	gather(&mut r.s);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::NotStarted)));
	let error = read.error.unwrap();
	assert!(error.ends_with("sh: tern: command not found\nexit status 127"), "{error}");

	// The machine could not even run it.
	let task = r.start("again").unwrap();
	let pane = r.pane(&task);
	let gone = r.s.pane_mut(pane).unwrap();
	(gone.term, gone.error) = (None, Some("No such file or directory".into()));
	gather(&mut r.s);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.task.reason, Some(Reason::NotStarted));
	assert_eq!(read.error.as_deref(), Some("No such file or directory"));

	// One the user left is gone, and did not fail to start.
	let task = r.start("third").unwrap();
	let pane = r.pane(&task);
	r.s.pane_mut(pane).unwrap().exited = Some(0);
	gather(&mut r.s);
	assert_eq!(r.at(&task).reason, Some(Reason::Gone));
}

#[test]
fn a_daemon_that_keeps_no_errors_still_has_a_reason_it_knows() {
	let mut r = rig();
	let task = r.start("review").unwrap();
	let pane = r.pane(&task);
	add_chat(&mut r.s, pane, false);
	cannot_start(&mut r.s, pane, Some(NO_NPM));
	let op = |error: Option<String>| Op::Step {
		task: task.id.clone(),
		turn: 1,
		to: State::Failed,
		reason: Some(Reason::LaunchTimeout),
		error,
		by_user: false,
		left: None,
	};
	// Old and new spell the step alike but for a field the old one skips.
	let mut sent = json!(op(Some(NO_NPM.into())));
	assert_eq!(sent["error"], NO_NPM);
	sent.as_object_mut().unwrap().remove("error");
	assert_eq!(sent, json!(op(None)));
	let dropped: Op = serde_json::from_value(sent).unwrap();
	// Its record has no error then: the chat still shows it.
	r.s.change_task(hosts::LOCAL, dropped).unwrap();
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.task.reason, Some(Reason::NotStarted));
	assert_eq!(read.error.as_deref(), Some(NO_NPM));
	cannot_start(&mut r.s, pane, None);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.reason, read.error), (Some(Reason::LaunchTimeout), None));
}

#[test]
fn a_prompt_left_waiting_in_a_chat_that_opens_no_session_fails_its_task() {
	let mut r = rig();
	let task = r.start("review").unwrap();
	let pane = r.pane(&task);
	let worker = add_chat(&mut r.s, pane, true);
	r.s.poll();
	assert_eq!(texts(&worker), ["review"]);
	r.s.poll();
	// It holds the prompt back while its session opens, and none does.
	let error = "Claude Code couldn't open a session (-32603)\nToo old. Update it to 2.1.327";
	cannot_start(&mut r.s, pane, Some(error));
	gather(&mut r.s);
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::NotStarted)));
	assert_eq!(read.error.as_deref(), Some(error));
	assert_eq!(texts(&r.log).len(), 1);
}

// ------------------------------------------------------ who cut a turn off

fn note(s: &Session, task: &Task) -> String {
	let op = Operation::Read(String::new());
	crate::daemon::agents::operation_text(&op, &json!(api::read(s, &task.id).unwrap()))
}

#[test]
fn a_parent_is_told_not_to_run_again_what_the_user_stopped() {
	let advice = stencil_i18n::tr!("stage.tasks.no_rerun");
	let mut r = rig();
	let (stopped, pane, _) = r.running("long work");
	reply(&mut r.s, pane, "part", "half of it");
	abort(&mut r.s, pane, "part");
	let shown = note(&r.s, &stopped);
	assert!(shown.contains(stencil_i18n::tr!("stage.tasks.reason_user_stopped").as_ref()));
	assert!(shown.contains(advice.as_ref()) && shown.contains("half of it"), "{shown}");
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();

	let (cancelled, ..) = r.running("more work");
	api::cancel(&mut r.s, By::USER, &cancelled.id).unwrap();
	gather(&mut r.s);
	let told = texts(&r.log);
	assert!(told[0].contains(stencil_i18n::tr!("stage.tasks.wake_cancelled").as_ref()), "{told:?}");
	assert!(note(&r.s, &cancelled).contains(advice.as_ref()));
	// What the parent cancelled itself needs no such word.
	let (own, ..) = r.running("not that");
	let me = r.agent();
	api::cancel(&mut r.s, by(&me), &own.id).unwrap();
	assert!(!note(&r.s, &own).contains(advice.as_ref()));
}

#[test]
fn a_turn_cut_off_by_a_restart_or_a_crash_is_not_laid_on_the_user() {
	let advice = stencil_i18n::tr!("stage.tasks.no_rerun");
	let mut r = rig();
	// The program restarts, and its chat shows the turn as cut off.
	let (task, pane, _) = r.running("long work");
	r.s.pane_mut(pane).unwrap().term = None;
	tick(&mut r.s, 1_000);
	add_chat(&mut r.s, pane, true);
	prompt(&mut r.s, pane, "again-p", "long work");
	reply(&mut r.s, pane, "again-r", "half");
	abort(&mut r.s, pane, "again-r");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::Interrupted)));
	assert!(!note(&r.s, &task).contains(advice.as_ref()));
	let told = texts(&r.log);
	assert!(told[0].contains(stencil_i18n::tr!("stage.tasks.wake_interrupted").as_ref()));
	r.parent_rests();

	// The agent dies in the middle of the turn: the chat marks it the same.
	let (task, pane, _) = r.running("other work");
	reply(&mut r.s, pane, "dying", "ha");
	cannot_start(&mut r.s, pane, Some("Codex exited (signal: 9)\nboom"));
	abort(&mut r.s, pane, "dying");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::AgentError)));
	assert_eq!(read.error.as_deref(), Some("Codex exited (signal: 9)\nboom"));
	assert_eq!(read.reply.as_deref(), Some("ha"));

	// News of its own tasks is no word of the user's.
	let (task, pane, _) = r.running("delegate it");
	prompt(&mut r.s, pane, "news", &stencil_i18n::tr!("stage.tasks.wake", id = "abc"));
	status(&mut r.s, pane, "done");
	gather(&mut r.s);
	assert_eq!(r.at(&task).reason, Some(Reason::Interrupted));
}

#[test]
fn a_daemon_that_does_not_tell_who_stopped_a_turn_still_reads_the_step() {
	let step = |by_user| Op::Step {
		task: "a".into(),
		turn: 1,
		to: State::Failed,
		reason: Some(Reason::Interrupted),
		error: None,
		by_user,
		left: None,
	};
	let (mut users, other) = (json!(step(true)), json!(step(false)));
	assert_eq!(users["reason"], "interrupted");
	assert!(other.get("by_user").is_none());
	assert_eq!(users.as_object_mut().unwrap().remove("by_user"), Some(json!(true)));
	assert_eq!(users, other);
	assert_eq!(serde_json::from_value::<Op>(other).unwrap(), step(false));
}

#[test]
fn a_daemon_that_drops_what_was_left_running_has_the_parent_told_once() {
	let mut r = rig();
	r.s.hear_host_prefs(r.devbox, r#"{"available_agents":[["claude","Claude"]]}"#, String::new());
	let (task, pane, _) = r.running_on("claude", "build it in the background");
	let step = |left| Op::Step {
		task: task.id.clone(),
		turn: 1,
		to: State::Done,
		reason: None,
		error: None,
		by_user: false,
		left,
	};
	// Old and new spell the step alike but for a field the old one skips.
	let mut sent = json!(step(Some(ledger::Left { jobs: 1, reply: Some("first".into()) })));
	assert_eq!(sent["left"], json!({"jobs": 1, "reply": "first"}));
	sent.as_object_mut().unwrap().remove("left");
	assert_eq!(sent, json!(step(None)));
	let dropped: Op = serde_json::from_value(sent).unwrap();
	// Its record tells of no command then, and the window goes by that.
	tray(&mut r.s, pane, &[BUILD]);
	reply(&mut r.s, pane, "first", "it builds");
	r.s.change_task(hosts::LOCAL, dropped).unwrap();
	status(&mut r.s, pane, "done");
	gather(&mut r.s);
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1);
	assert!(!sent[0].contains(&left(1, true)) && !sent[0].contains(&left(1, false)), "{sent:?}");
	assert_eq!(api::read(&r.s, &task.id).unwrap().note, None);
	r.parent_rests();
	tick(&mut r.s, 60_000);
	tray(&mut r.s, pane, &[]);
	status(&mut r.s, pane, "working");
	r.s.poll();
	tick(&mut r.s, 2_000);
	assert_eq!(r.at(&task).state, State::Running);
	r.finish(pane, "second", "it is built");
	assert_eq!(r.at(&task).state, State::Done);
	assert!(texts(&r.log).is_empty());
}

/// What `tern acp` tells of its session as it opens one.
fn acp_session(s: &mut Session, id: u64, name: &str) {
	session_of(s, id, "codex", name);
}

/// The chat in `id` is session `name` of `agent`.
fn session_of(s: &mut Session, id: u64, agent: &str, name: &str) {
	let term = s.pane_mut(id).unwrap().term.as_mut().expect("terminal");
	let value = STANDARD.encode(format!("{agent}:{name}"));
	let said = format!("\x1b]1337;SetUserVar=tern_acp_session={value}\x07");
	term.screen_mut().feed(said.as_bytes());
	s.poll();
}

#[test]
fn pending_history_stays_with_the_new_session_across_switches() {
	let mut r = rig();
	let source = Chat::of(&r.s, r.s.pane(r.main).unwrap()).unwrap();
	prompt(&mut r.s, r.main, "question", "ask here");
	reply(&mut r.s, r.main, "cutoff", "only through here");
	prompt(&mut r.s, r.main, "later", "leave this behind");
	reply(&mut r.s, r.main, "last", "other result");
	let target = super::Target::Launch {
		host:    r.devbox,
		address: "me@devbox".into(),
		agent:   "codex".into(),
	};
	let id =
		r.s.hand_off_chat(&source, &target, Some("cutoff"), "source")
			.unwrap();
	add_chat(&mut r.s, id, true);
	acp_session(&mut r.s, id, "first");
	let pending = r.s.pane(id).unwrap().pending_handoff().unwrap();
	assert!(pending.context.contains("only through here"));
	assert!(!pending.context.contains("other result") && !pending.context.contains("agents read"));
	acp_session(&mut r.s, id, "unrelated");
	assert!(r.s.pane(id).unwrap().pending_handoff().is_none());
	acp_session(&mut r.s, id, "first");
	assert!(r.s.pane(id).unwrap().pending_handoff().is_some());
	r.s.consume_handoff(id);
	acp_session(&mut r.s, id, "unrelated");
	acp_session(&mut r.s, id, "first");
	assert!(r.s.pane(id).unwrap().pending_handoff().is_none());
}

#[test]
fn a_handoff_takes_along_what_came_of_the_agents_a_chat_started() {
	let mut r = rig();
	let main = r.main;
	prompt(&mut r.s, main, "u1", "split it up");
	reply(&mut r.s, main, "r1", "three agents are on it");
	let (_, pane, _) = r.running("part one");
	r.finish(pane, "done", "found a bug");
	let news = texts(&r.log).remove(0);
	prompt(&mut r.s, main, "news", &news);
	reply(&mut r.s, main, "r2", "all of it, in short");
	let source = Chat::of(&r.s, r.s.pane(main).unwrap()).unwrap();
	let target = super::Target::Launch {
		host:    r.devbox,
		address: "me@devbox".into(),
		agent:   "codex".into(),
	};
	let id =
		r.s.hand_off_chat(&source, &target, Some("r2"), "source")
			.unwrap();
	let context = &r.s.pane(id).unwrap().pending_handoff().unwrap().context;
	assert!(context.contains("all of it, in short"), "{context}");
	assert!(!context.contains("tern wake"), "{context}");
}

#[test]
fn a_handoff_says_where_to_read_more_only_to_one_that_can() {
	for allowed in [false, true] {
		let mut r = rig();
		r.s.set_host_delegates("me@devbox", allowed);
		prompt(&mut r.s, r.main, "question", "ask here");
		reply(&mut r.s, r.main, "answer", "all of it");
		let source = Chat::of(&r.s, r.s.pane(r.main).unwrap()).unwrap();
		let target = super::Target::Launch {
			host:    r.devbox,
			address: "me@devbox".into(),
			agent:   "codex".into(),
		};
		let id = r.s.hand_off_chat(&source, &target, None, "source").unwrap();
		let context = &r.s.pane(id).unwrap().pending_handoff().unwrap().context;
		let more = format!("agents read {} --turns 10", r.parent);
		assert_eq!(context.contains(&more), allowed, "{context}");
	}
}

#[test]
fn another_session_in_the_pane_is_another_chat_until_the_first_is_back() {
	let mut r = rig();
	let main = r.main;
	acp_session(&mut r.s, main, "one");
	prompt(&mut r.s, main, "u1", "delegate it");
	r.s.poll();
	let picked = Chat::of(&r.s, r.s.pane(main).unwrap()).unwrap();
	let (task, pane, _) = r.running("side work");

	acp_session(&mut r.s, main, "two");
	let now = api::chat_ref(&mut r.s, main).unwrap();
	assert_ne!(now, r.parent);
	assert!(picked.current(&r.s).is_none(), "a `#` picker open on the first one has lost it");
	assert!(r.s.delegated(main).is_empty());
	let refused = Err(Error::NotYours(task.id.clone()));
	assert_eq!(api::archive(&mut r.s, by(&now), &task.id), refused);
	// Its task goes on, and wakes nobody else.
	texts(&r.log);
	r.finish(pane, "r1", "done");
	assert_eq!(r.at(&task).state, State::Done);
	assert!(texts(&r.log).is_empty());
	assert_eq!(api::chat_ref(&mut r.s, main).unwrap(), now, "it keeps its own reference");

	acp_session(&mut r.s, main, "one");
	assert_eq!(api::chat_ref(&mut r.s, main).unwrap(), r.parent);
	assert_eq!(r.s.delegated(main).len(), 1);
	gather(&mut r.s);
	assert_eq!(texts(&r.log).len(), 1, "it hears of its task now");
}

#[test]
fn a_model_is_changed_for_the_session_as_its_program_takes_it() {
	let mut r = rig();
	let (task, pane, worker) = r.running("long work");
	let me = r.agent();
	let to =
		|spec: &Task, model: &str| Operation::Model { spec: spec.id.clone(), model: model.into() };
	// omp: `/model` would set what every new session starts with.
	operate(&mut r.s, Some(r.main), to(&task, "opus")).unwrap();
	assert_eq!(texts(&worker), ["/switch opus"]);
	assert_eq!(r.at(&task).state, State::Running, "its turn goes on");

	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	add_chat(&mut r.s, other, true);
	let stranger = api::chat_ref(&mut r.s, other).unwrap();
	api::set_model(&mut r.s, by(&stranger), task.chat.as_str(), "sonnet").unwrap();
	assert_eq!(texts(&worker), ["/switch sonnet"]);

	// Tern's own chat, on a machine that listed its agent's models.
	r.s.hear_host_prefs(
		r.devbox,
		r#"{"available_agents":[["codex","Codex"]],"delegate_options":{"codex":{"known":true,"model":[["gpt-9","GPT 9"]]}}}"#,
		String::new(),
	);
	let link = Heard(worker.clone());
	let chat = crate::view::surface::chat_of("codex", json!({"sendable": true}), link);
	r.s.pane_mut(pane).unwrap().term = Some(chat);
	acp_session(&mut r.s, pane, "one");
	api::set_model(&mut r.s, by(&me), &task.id, "gpt 9").unwrap();
	assert_eq!(texts(&worker), ["/model gpt-9"]);
	let wrong = api::set_model(&mut r.s, by(&me), &task.id, "gpt-1").unwrap_err();
	assert_eq!(wrong, Error::UnknownModel("gpt-1".into(), "gpt-9".into()));
	assert!(texts(&worker).is_empty());
}

#[test]
fn another_request_right_after_the_first_wakes_the_parent_again() {
	let mut r = rig();
	let (task, pane, worker) = r.running("two steps");
	permission(&mut r.s, pane, "perm1", &SHEET);
	r.s.poll();
	assert_eq!(texts(&r.log).len(), 1);
	r.parent_rests();
	assert!(texts(&r.log).is_empty(), "told once");
	let me = r.agent();
	let first = api::read(&r.s, &task.id).unwrap().question.unwrap().request;
	answer(&mut r.s, by(&me), &task.id, &Reply::Primary).unwrap();
	assert_eq!(heard(&worker, "action")[0]["id"], "perm1.actions.0");
	// The next stands there before anyone looked.
	frame(&mut r.s, pane, json!([["del", "perm1"]]));
	permission(&mut r.s, pane, "perm2", &SHEET);
	gather(&mut r.s);
	gather(&mut r.s);
	let woken = texts(&r.log);
	let next = api::read(&r.s, &task.id).unwrap().question.unwrap().request;
	assert_ne!(first, next);
	assert_eq!(woken.len(), 1, "{woken:?}");
	assert!(woken[0].contains(&next) && woken[0].contains("opt:0"), "{woken:?}");
	r.parent_rests();
	gather(&mut r.s);
	assert!(texts(&r.log).is_empty(), "told once");
}

/// A question sheet of `tern-acpchat` with `form` in it.
fn sheet(s: &mut Session, pane: u64, node: &str, form: &serde_json::Value) {
	let first = form[0]["question"].clone();
	frame(
		s,
		pane,
		json!([["add", node, "dock", null, {
			"id": node, "k": "overlay",
			"p": {"role": "omp.overlay.ask", "request": {"id": node, "form": form}},
			"c": [{"id": format!("{node}.q"), "k": "md", "p": {"role": "omp.ask.question", "md": first}}]
		}]]),
	);
	status(s, pane, "blocked");
	s.poll();
}

#[test]
fn an_agent_answers_every_question_of_a_sheet_at_once() {
	let mut r = rig();
	let (task, pane, worker) = r.running("ask me");
	let choices = |labels: &[&str]| {
		labels
			.iter()
			.map(|l| json!({"label": l}))
			.collect::<Vec<_>>()
	};
	sheet(
		&mut r.s,
		pane,
		"ask1",
		&json!([
			{"question": "Which database?", "choices": choices(&["SQLite", "Postgres"]), "own": true, "required": true},
			{"question": "Which systems?", "choices": choices(&["macOS", "Linux"]), "multi": true},
			{"question": "Name it", "own": true, "required": true},
		]),
	);
	let main = Some(r.main);
	let woken = texts(&r.log).concat();
	assert!(woken.contains("Which systems?") && woken.contains("SQLite / Postgres"), "{woken}");
	let read = operate(&mut r.s, main, Operation::Read(task.id.clone())).unwrap();
	let question = &read["question"];
	assert_eq!(question["form"].as_array().unwrap().len(), 3);
	assert_eq!(question["options"], json!([]), "one tap answers no three questions");
	let mut say = |answers: serde_json::Value| {
		let said = json!({"ref": task.id, "request": question["request"], "answers": answers});
		tool(&mut r.s, main, "answer", said)
	};
	for wrong in [
		json!([["SQLite"]]),
		json!([["SQLite", "Postgres"], [], ["x"]]),
		json!([["SQLite"], ["Windows"], ["x"]]),
		json!([["SQLite"], [], []]),
	] {
		assert!(say(wrong.clone()).is_err(), "{wrong}");
	}
	assert!(heard(&worker, "action").is_empty());
	let mut say = |answers: serde_json::Value| {
		let said = json!({"ref": task.id, "request": question["request"], "answers": answers});
		tool(&mut r.s, main, "answer", said)
	};
	say(json!([["duckdb, please"], ["linux", "macOS"], ["Tern"]])).unwrap();
	let sent = heard(&worker, "action");
	assert_eq!((&sent[0]["id"], &sent[0]["act"]), (&json!("ask1"), &json!("answer")));
	assert_eq!(sent[0]["value"], json!([["duckdb, please"], ["Linux", "macOS"], ["Tern"]]));
}

#[test]
fn an_agent_answers_a_question_in_its_own_words() {
	let mut r = rig();
	let (task, pane, worker) = r.running("ask me");
	let form = |own: bool| {
		json!([{"question": "Which one?", "own": own, "required": true,
			"choices": [{"label": "Red"}, {"label": "Blue", "detail": "like the sky"}]}])
	};
	sheet(&mut r.s, pane, "ask1", &form(false));
	let me = r.agent();
	let offered = api::read(&r.s, &task.id).unwrap().question.unwrap();
	let ids: Vec<_> = offered
		.options
		.iter()
		.map(|o| (o.id.as_str(), o.label.as_str()))
		.collect();
	assert_eq!(ids, [("opt:0", "Red"), ("opt:1", "Blue")]);
	let own = Reply::Text("green".into());
	assert_eq!(answer(&mut r.s, by(&me), &task.id, &own), Err(Error::BadAnswer("green".into())));
	answer(&mut r.s, by(&me), &task.id, &Reply::Option("opt:1".into())).unwrap();
	assert_eq!(heard(&worker, "action")[0]["value"], json!([["Blue"]]));
	frame(&mut r.s, pane, json!([["del", "ask1"]]));
	sheet(&mut r.s, pane, "ask2", &form(true));
	answer(&mut r.s, by(&me), &task.id, &own).unwrap();
	assert_eq!(heard(&worker, "action")[0]["value"], json!([["green"]]));
}

#[test]
fn a_refusal_carries_its_reason() {
	let mut r = rig();
	let (task, pane, worker) = r.running("tidy up");
	let me = r.agent();
	let why = Reply::Refuse { option: None, why: "use the staging copy".into() };
	// A chat that passes the reason on with it, and one that does not.
	let request = json!({"id": "1", "title": "Run it?", "text": "make all", "complete": true,
		"once": ["0"], "refuse": true});
	permission_for(&mut r.s, pane, "perm1", &request, &SHEET);
	r.s.poll();
	answer(&mut r.s, by(&me), &task.id, &why).unwrap();
	let sent = heard(&worker, "action");
	assert_eq!((&sent[0]["id"], &sent[0]["act"]), (&json!("perm1"), &json!("refuse")));
	assert_eq!(sent[0]["value"], "use the staging copy");
	frame(&mut r.s, pane, json!([["del", "perm1"]]));

	permission(&mut r.s, pane, "perm2", &SHEET);
	r.s.poll();
	let allow = Reply::Refuse { option: Some("opt:0".into()), why: "x".into() };
	assert_eq!(answer(&mut r.s, by(&me), &task.id, &allow), Err(Error::BadAnswer("opt:0".into())));
	answer(&mut r.s, by(&me), &task.id, &why).unwrap();
	assert_eq!(texts(&worker), ["use the staging copy"]);
}

#[test]
fn every_approval_takes_the_answers_the_guide_names() {
	let mut r = rig();
	let (task, pane, worker) = r.running("tidy up");
	let me = r.agent();
	for (n, (said, at)) in [("allow-once", "0"), ("deny", "deny")]
		.into_iter()
		.enumerate()
	{
		let node = format!("perm{n}");
		let sheet = [("deny", "Reject"), ("1", "Always allow"), ("0", "Allow once")];
		let request = json!({"id": node, "title": "Run it?", "text": "make all", "complete": true,
			"once": ["0"]});
		permission_for(&mut r.s, pane, &node, &request, &sheet);
		r.s.poll();
		let options = api::read(&r.s, &task.id).unwrap().question.unwrap().options;
		assert!(options.iter().all(|o| o.id != said), "{options:?}");
		answer(&mut r.s, by(&me), &task.id, &Reply::Option(said.into())).unwrap();
		assert_eq!(heard(&worker, "action")[0]["id"], format!("{node}.actions.{at}"));
		frame(&mut r.s, pane, json!([["del", node]]));
	}
}

#[test]
fn an_archived_task_can_still_be_read() {
	let mut r = rig();
	let (task, pane, _) = r.running("look around");
	r.finish(pane, "r1", "all well");
	let main = Some(r.main);
	operate(&mut r.s, main, Operation::Archive(task.id.clone())).unwrap();
	assert!(r.s.chat_pane(&task.chat).is_none(), "its chat closed");
	for spec in [task.id.clone(), task.chat.to_string()] {
		let read = operate(&mut r.s, main, Operation::Read(spec.clone())).unwrap();
		assert_eq!((&read["archived"], &read["reply"]), (&json!(true), &json!("all well")));
		let last = Operation::Turns { spec, from: Some(2), to: None };
		let turns = operate(&mut r.s, main, last).unwrap();
		assert_eq!(turns["turns"][0]["prompt"], "look around");
	}
	let kept = api::Kept::named(&r.s, &task.id).unwrap();
	assert_eq!(kept.at, "me@devbox");
}

/// A task on this machine whose chat is session `codex:s1`.
fn working_here(r: &mut Rig) -> (Task, u64) {
	r.s.agents.offer(&["codex"]);
	let me = r.agent();
	let task = api::start(&mut r.s, by(&me), Start {
		agent: "codex".into(),
		prompt: "look around".into(),
		watch: true,
		..Start::default()
	})
	.unwrap();
	let pane = r.pane(&task);
	add_chat(&mut r.s, pane, true);
	acp_session(&mut r.s, pane, "s1");
	prompt(&mut r.s, pane, "p1", "look around");
	status(&mut r.s, pane, "working");
	r.s.poll();
	assert_eq!(r.at(&task).state, State::Running);
	(task, pane)
}

/// [`working_here`], which said "all well".
fn done_here(r: &mut Rig) -> (Task, u64) {
	let (task, pane) = working_here(r);
	r.finish(pane, "r1", "all well");
	assert_eq!(r.at(&task).state, State::Done);
	r.parent_rests();
	texts(&r.log);
	(task, pane)
}

/// What the program of `pane` was started with.
fn started_with(s: &Session, pane: u64) -> ledger::Start {
	let command = s.pane(pane).unwrap().agent.command.as_deref().unwrap();
	let data = command.strip_prefix("tern acp codex --delegated=").unwrap();
	ledger::Start::decode(data).unwrap()
}

#[test]
fn a_task_whose_chat_was_closed_goes_on_in_a_new_tab() {
	for archived in [false, true] {
		let mut r = rig();
		let (task, pane) = done_here(&mut r);
		let me = r.agent();
		if archived {
			api::archive(&mut r.s, by(&me), &task.id).unwrap();
		} else {
			r.s.close_pane(pane);
			r.s.poll();
		}
		assert!(r.s.chat_pane(&task.chat).is_none());

		let send = |s: &mut Session, text: &str| {
			api::send(s, by(&me), &task.id, text.into(), Delivery::Queue, true, None)
		};
		let again = send(&mut r.s, "and the tests?").unwrap();
		assert_eq!((&again.id, &again.chat), (&task.id, &task.chat), "{archived}");
		r.s.poll();
		let pane = r.pane(&task);
		assert_eq!(r.s.focus_id(), Some(r.main), "the focus stays");
		let start = started_with(&r.s, pane);
		assert_eq!(start.resume.as_deref(), Some("codex:s1"));
		// It shows what was said before, and gets the prompt after that.
		let worker = add_chat(&mut r.s, pane, true);
		stands_as(&mut r.s, pane, false, &[]);
		r.s.poll();
		assert!(texts(&worker).is_empty(), "its session is still opening");
		acp_session(&mut r.s, pane, "s1");
		prompt(&mut r.s, pane, "old-p", "look around");
		reply(&mut r.s, pane, "old-r", "all well");
		stands_as(&mut r.s, pane, true, &[]);
		r.s.poll();
		assert_eq!(texts(&worker), ["and the tests?"]);
		assert_eq!(r.at(&task).state, State::Running);
		prompt(&mut r.s, pane, "new-p", "and the tests?");
		r.finish(pane, "new-r", "they pass");
		let read = api::read(&r.s, &task.id).unwrap();
		assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("they pass")));
		assert_eq!(texts(&r.log).len(), 1);
		// Its next prompt goes into the chat that is open now.
		send(&mut r.s, "thanks").unwrap();
		r.s.poll();
		assert_eq!(
			(texts(&worker).as_slice(), r.pane(&task)),
			(["thanks".to_owned()].as_slice(), pane)
		);
	}
}

#[test]
fn a_chat_closed_in_its_first_turn_or_left_by_its_program_opens_again() {
	for closed in [true, false] {
		let mut r = rig();
		let (task, pane) = working_here(&mut r);
		let me = r.agent();
		if closed {
			r.s.close_pane(pane);
		} else {
			r.s.pane_mut(pane).unwrap().exited = Some(1);
		}
		gather(&mut r.s);
		assert_eq!(r.at(&task).reason, Some(Reason::Gone));
		let queue = Delivery::Queue;
		api::send(&mut r.s, by(&me), &task.id, "go on".into(), queue, true, None).unwrap();
		r.s.poll();
		let again = r.pane(&task);
		assert_ne!(again, pane);
		assert!(r.s.pane(pane).is_none(), "{closed}");
		assert_eq!(started_with(&r.s, again).resume.as_deref(), Some("codex:s1"));
		assert_eq!(r.at(&task).state, State::Starting);
	}
}

#[test]
fn a_chat_two_agents_worked_with_opens_again_once() {
	let mut r = rig();
	let (task, pane) = done_here(&mut r);
	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	add_chat(&mut r.s, other, true);
	let (me, second) = (r.agent(), key(&mut r.s, other));
	let ask = |s: &mut Session, who: &ChatRef, spec: &str, text: &str| {
		api::send(s, by(who), spec, text.into(), Delivery::Queue, true, None).unwrap()
	};
	let theirs = ask(&mut r.s, &second, task.chat.as_str(), "and you?");
	goes_on(&mut r.s, pane, "asked", "and you?");
	r.finish(pane, "answer", "fine");
	api::archive(&mut r.s, by(&second), &theirs.id).unwrap();
	r.s.close_pane(pane);
	r.s.poll();
	// The first has it open again, and the second writes before it says which
	// session it is.
	ask(&mut r.s, &me, &task.id, "more");
	r.s.poll();
	let panes = r.s.panes.len();
	let again = ask(&mut r.s, &second, &theirs.id, "me too");
	r.s.poll();
	assert_eq!((again.chat, r.s.panes.len()), (task.chat, panes));
}

#[test]
fn a_chat_opened_again_keeps_its_name_and_its_users_settings() {
	let mut r = rig();
	let (task, pane) = done_here(&mut r);
	// It called agents itself.
	let inner = Start { agent: "codex".into(), prompt: "deeper".into(), ..Start::default() };
	api::start(&mut r.s, by(&task.chat), inner).unwrap();
	let main = Some(r.main);
	let below = api::tasks(&r.s, Some(&task.chat))[0].clone();
	api::cancel(&mut r.s, By::USER, &below.id).unwrap();
	operate(&mut r.s, main, Operation::Archive(task.id.clone())).unwrap();
	assert!(r.s.pane(pane).is_none());
	let me = r.agent();
	let queue = Delivery::Queue;
	let again = api::send(&mut r.s, by(&me), &task.id, "more".into(), queue, false, None).unwrap();
	assert_eq!(again.chat, task.chat);
	r.s.poll();
	assert!(!started_with(&r.s, r.pane(&again)).users);

	// One its user opened is set up as they had it.
	r.s.new_tab();
	let theirs = r.s.focus_id().unwrap();
	add_chat(&mut r.s, theirs, true);
	acp_session(&mut r.s, theirs, "own");
	let chat = key(&mut r.s, theirs);
	let asked =
		api::send(&mut r.s, by(&me), chat.as_str(), "look".into(), queue, false, None).unwrap();
	r.s.poll();
	prompt(&mut r.s, theirs, "look", "look");
	r.finish(theirs, "seen", "seen it");
	r.s.close_pane(theirs);
	r.s.poll();
	for _ in 0..2 {
		api::send(&mut r.s, by(&me), &asked.id, "again".into(), queue, false, None).unwrap();
		r.s.poll();
		let pane = pane_of(&r.s, &chat);
		assert!(started_with(&r.s, pane).users);
		add_chat(&mut r.s, pane, true);
		acp_session(&mut r.s, pane, "own");
		prompt(&mut r.s, pane, "again", "again");
		r.finish(pane, "still", "still there");
		r.s.close_pane(pane);
		r.s.poll();
	}
}

#[test]
fn a_task_is_put_away_with_its_own_conversation() {
	let mut r = rig();
	let (task, pane) = done_here(&mut r);
	stands_as(&mut r.s, pane, false, &[]);
	frame(&mut r.s, pane, json!([["del", "p1"], ["del", "r1"]]));
	prompt(&mut r.s, pane, "sub-1", "its assignment");
	reply(&mut r.s, pane, "sub-r", "what it found");
	let main = Some(r.main);
	operate(&mut r.s, main, Operation::Archive(task.id.clone())).unwrap();
	let read = operate(&mut r.s, main, Operation::Read(task.id)).unwrap();
	assert_eq!(read["reply"], "all well");
}

#[test]
fn a_closed_chat_its_user_opened_again_is_not_opened_twice() {
	let mut r = rig();
	let (task, pane) = done_here(&mut r);
	r.s.close_pane(pane);
	r.s.new_tab();
	let theirs = r.s.focus_id().unwrap();
	let worker = add_chat(&mut r.s, theirs, true);
	acp_session(&mut r.s, theirs, "s1");
	let (me, panes) = (r.agent(), r.s.panes.len());
	let on = api::send(&mut r.s, by(&me), &task.id, "more".into(), Delivery::Queue, true, None);
	r.s.poll();
	assert_eq!(on.unwrap().chat, key(&mut r.s, theirs));
	assert_eq!((r.s.panes.len(), texts(&worker)), (panes, vec!["more".to_owned()]));
}

#[test]
fn an_agent_can_tell_the_chat_it_works_for_something() {
	let mut r = rig();
	// One on another machine may not write to this one's unless the user lets
	// it.
	let (_, far, _) = r.running("port it");
	let there = hosts::native(far);
	let (devbox, parent) = (r.devbox, r.parent.to_string());
	let send = |watch| Operation::Send {
		spec: parent.clone(),
		prompt: "which branch?".into(),
		delivery: None,
		interrupt: false,
		watch,
		note: None,
	};
	let refused =
		r.s.remote_operation(devbox, there, &json!(send(false)).to_string());
	assert_eq!(refused, Err(Error::Unknown(parent.clone()).to_string()));
	assert!(texts(&r.log).is_empty());

	r.s.agents.offer(&["codex"]);
	let me = r.agent();
	let start = Start { agent: "codex".into(), prompt: "port it".into(), ..Start::default() };
	let task = api::start(&mut r.s, by(&me), start).unwrap();
	let pane = r.pane(&task);
	let worker = add_chat(&mut r.s, pane, true);
	prompt(&mut r.s, pane, "p1", "port it");
	status(&mut r.s, pane, "working");
	r.s.poll();
	texts(&worker);
	let (mut once, watched) = (send(false), send(true));
	assert!(operate(&mut r.s, Some(pane), watched).is_err(), "that would go round in a circle");
	let shown = operate(&mut r.s, Some(pane), once.clone()).unwrap();
	assert_eq!(shown["id"], json!(parent));
	let sent = texts(&r.log);
	assert_eq!(sent.len(), 1);
	let head = format!("[tern message {}] ", task.chat);
	assert!(sent[0].starts_with(&head) && sent[0].ends_with("\n\nwhich branch?"), "{sent:?}");
	assert_eq!(api::tasks(&r.s, None).len(), 2, "it is no task");
	// It need not know what that one goes by.
	let Operation::Send { spec, .. } = &mut once else {
		unreachable!()
	};
	*spec = "parent".into();
	r.parent_rests();
	let shown = operate(&mut r.s, Some(pane), once.clone()).unwrap();
	assert_eq!((&shown["id"], texts(&r.log).len()), (&json!(parent), 1));
	// One that waits for its user takes nothing.
	permission(&mut r.s, r.main, "perm", &SHEET);
	r.s.poll();
	let refused = operate(&mut r.s, Some(pane), once).unwrap_err();
	assert_eq!(refused, Error::NotReady);
	assert!(texts(&worker).is_empty());
}

#[test]
fn an_agent_goes_by_its_name_too() {
	let mut r = rig();
	let hears = r#"{"available_agents":[["agy","Antigravity"],["claude","Claude Code"]]}"#;
	r.s.hear_host_prefs(r.devbox, hears, String::new());
	for (called, id) in [("claude-code", "claude"), ("Antigravity", "agy"), ("agy", "agy")] {
		assert_eq!(r.start_on(called, "go").unwrap().agent, id);
	}
	assert_eq!(r.start_on("codex", "go"), Err(Error::UnknownAgent("codex".into())));
}

#[test]
fn a_sleeping_chat_is_woken_to_be_read() {
	let mut r = rig();
	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	add_chat(&mut r.s, other, true);
	let chat = key(&mut r.s, other).to_string();
	let term = {
		let pane = r.s.pane_mut(other).unwrap();
		pane.agent.command = Some("tern acp codex".into());
		pane.hibernated = true;
		pane.term.take()
	};
	let main = Some(r.main);
	let read = operate(&mut r.s, main, Operation::Read(chat.clone())).unwrap();
	assert_eq!(read["asleep"], json!(true));
	let pane = r.s.pane_mut(other).unwrap();
	(pane.hibernated, pane.term) = (false, term);
	let read = operate(&mut r.s, main, Operation::Read(chat)).unwrap();
	assert!(read.get("asleep").is_none() && read["info"].is_object());
}

#[test]
fn turns_are_read_by_their_number() {
	let mut r = rig();
	let (task, pane, _) = r.running("one");
	reply(&mut r.s, pane, "r1", "first");
	for (n, text) in [(2, "second"), (3, "third")] {
		prompt(&mut r.s, pane, &format!("p{n}"), &format!("ask {n}"));
		let tool = json!({"id": format!("t{n}"), "k": "tool",
			"p": {"name": "bash", "status": "ok", "title": "bash", "target": "make"}});
		frame(&mut r.s, pane, json!([["add", format!("t{n}"), "main", null, tool]]));
		reply(&mut r.s, pane, &format!("r{n}"), text);
	}
	let main = Some(r.main);
	// The first is the sample chat's own.
	let mut read = |from: Option<usize>, to: Option<usize>| {
		let op = Operation::Turns { spec: task.id.clone(), from, to };
		let turns = operate(&mut r.s, main, op).unwrap();
		assert_eq!(turns["total"], 4);
		turns["turns"]
			.as_array()
			.unwrap()
			.iter()
			.map(|turn| (turn["index"].as_u64().unwrap(), turn["reply"].as_str().unwrap().to_owned()))
			.collect::<Vec<_>>()
	};
	let (one, two, three) =
		((2, "first".to_owned()), (3, "second".to_owned()), (4, "third".to_owned()));
	assert_eq!(read(None, None)[1..], [one.clone(), two.clone(), three.clone()]);
	assert_eq!(read(Some(3), None), [two.clone(), three]);
	assert_eq!(read(Some(2), Some(3)), [one, two]);
	assert_eq!(read(Some(9), None), []);
	let op = Operation::Turns { spec: task.id.clone(), from: Some(3), to: Some(3) };
	let turn = operate(&mut r.s, main, op).unwrap()["turns"][0].take();
	assert_eq!(turn["activities"], json!(["bash make"]));
	assert_eq!(turn["outcome"], "completed");
}

#[test]
fn a_task_starts_with_what_it_is_told_and_an_older_machine_says_it_cannot() {
	let mut r = rig();
	r.s.agents.offer(&["codex", "omp"]);
	let main = Some(r.main);
	let start = |agent: &str, extra: serde_json::Value| {
		let mut start = json!({"agent": agent, "prompt": "go"});
		for (key, value) in extra.as_object().unwrap() {
			start[key] = value.clone();
		}
		start
	};
	let setup = json!({"model": "gpt-9; rm -rf ~", "mode": "auto", "effort": "high",
		"options": {"fast": "on"}, "worktree": "fix/a", "base": "main", "note": "then merge"});
	let task = tool(&mut r.s, main, "start", start("codex", setup)).unwrap();
	assert_eq!((&task["setup"]["mode"], &task["note"]), (&json!("auto"), &json!("then merge")));
	let chat = ChatRef(task["chat"].as_str().unwrap().into());
	let command = r.s.chat_pane(&chat).unwrap().agent.command.clone().unwrap();
	let data = command.strip_prefix("tern acp codex --delegated=").unwrap();
	assert!(
		data
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)),
		"{data}"
	);
	let told = ledger::Start::decode(data).unwrap();
	assert_eq!(told.chat, chat.to_string());
	assert_eq!(told.setup.model.as_deref(), Some("gpt-9; rm -rf ~"));
	assert_eq!(told.setup.worktree.unwrap().branch, "fix/a");
	// omp has no modes, and a value is one line.
	for (agent, wrong) in [
		("omp", json!({"mode": "auto"})),
		("codex", json!({"model": " "})),
		("codex", json!({"effort": "a\nb"})),
	] {
		let refused = tool(&mut r.s, main, "start", start(agent, wrong.clone()));
		assert!(refused.is_err(), "{agent} {wrong}");
	}
	let mut far = start("codex", json!({"model": "gpt-9"}));
	far["host"] = json!("me@devbox");
	assert_eq!(tool(&mut r.s, main, "start", far), Err(Error::TooOld("devbox".into()).to_string()));
}

#[test]
fn hosts_lists_what_each_agent_can_be_started_with() {
	let mut r = rig();
	r.s.hear_host_prefs(
		r.devbox,
		r#"{"available_agents":[["codex","Codex"],["claude","Claude"]],
			"agents":{"delegate_defaults":{"codex":{"model":"gpt-9"}}},
			"delegate_options":{"codex":{"known":true,"auto":"agent",
				"model":[["gpt-9","GPT 9"],["gpt-8","GPT 8"]],
				"mode":[["read-only","Read only"],["agent","Agent"]],
				"effort":[["high","High"]]}}}"#,
		String::new(),
	);
	let hosts = operate(&mut r.s, Some(r.main), Operation::Hosts).unwrap();
	let devbox = hosts
		.as_array()
		.unwrap()
		.iter()
		.find(|h| h["address"] == "me@devbox");
	let agents = &devbox.unwrap()["agents"];
	assert_eq!(agents[0]["model"], json!({"default": "gpt-9", "choices": ["gpt-9", "gpt-8"]}));
	assert_eq!(agents[0]["mode"]["default"], "agent", "what it takes unless told otherwise");
	assert!(agents[1].get("model").is_none(), "nothing is known of it yet");
}
