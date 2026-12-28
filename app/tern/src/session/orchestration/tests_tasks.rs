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
	api::{self, Caller, ChatRef, Delivery, Error, Reason, Reply, Start, State, Task},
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
		hosts::{self, HostId, HostState},
		tests::{Heard, heard},
	},
	settings::Settings,
	view::sessworld::operate,
};

pub(super) type Log = Arc<Mutex<Vec<u8>>>;

pub(super) fn add_chat(s: &mut Session, id: u64, sendable: bool) -> Arc<Mutex<Vec<u8>>> {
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

pub(super) fn prompt(s: &mut Session, id: u64, node: &str, text: &str) {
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

pub(super) fn reply(s: &mut Session, id: u64, node: &str, text: &str) {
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

pub(super) fn status(s: &mut Session, id: u64, state: &str) {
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

impl Rig {
	fn start(&mut self, prompt: &str) -> Result<Task, Error> {
		api::start(&mut self.s, &self.parent, Start {
			node:   Some("me@devbox".into()),
			cwd:    None,
			agent:  "codex".into(),
			title:  None,
			prompt: prompt.into(),
			watch:  true,
		})
	}

	fn agent(&self) -> Caller {
		Caller::Agent(self.parent.clone())
	}

	fn pane(&self, task: &Task) -> u64 {
		pane_of(&self.s, &task.chat)
	}

	fn at(&self, task: &Task) -> Task {
		api::read(&self.s, &task.id).unwrap().task
	}

	/// A task whose prompt reached its agent, that agent's pane and log.
	fn running(&mut self, text: &str) -> (Task, u64, Log) {
		let task = self.start(text).unwrap();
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
	assert_eq!((read.task.state, read.reply.as_deref()), (State::Done, Some("Interrupted")));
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
	let chat = api::chat(&r.s, task.chat.as_str()).unwrap();
	assert_eq!(chat.as_deref(), Some("worker result 7"));
}

#[test]
fn an_unwatched_task_wakes_nobody_until_it_is_watched() {
	let mut r = rig();
	let (task, pane, _) = r.running("quietly");
	let me = r.agent();
	assert!(!api::watch(&mut r.s, &me, &task.id, false).unwrap().watched);
	r.finish(pane, "r-new", "done");
	assert!(texts(&r.log).is_empty());
	api::watch(&mut r.s, &me, &task.id, true).unwrap();
	gather(&mut r.s);
	assert_eq!(texts(&r.log).len(), 1);
}

#[test]
fn an_agent_only_controls_tasks_it_started() {
	let mut r = rig();
	let (task, pane, worker) = r.running("mine");
	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	add_chat(&mut r.s, other, true);
	let stranger = Caller::Agent(api::chat_ref(&mut r.s, other).unwrap());
	let refused = Error::NotYours(task.id.clone());
	let s = &mut r.s;
	assert_eq!(api::cancel(s, &stranger, &task.id), Err(refused.clone()));
	assert_eq!(api::watch(s, &stranger, &task.id, true), Err(refused.clone()));
	let yes = Reply::Option("allow-once".into());
	assert_eq!(api::answer(s, &stranger, &task.id, "", &yes), Err(refused.clone()));
	let sent = api::send(s, &stranger, &task.id, "x".into(), Delivery::Queue, false);
	assert_eq!(sent, Err(refused));
	// Nor may the called agent write to the chat it works for.
	let called = Caller::Agent(api::chat_ref(s, pane).unwrap());
	let parent = r.parent.to_string();
	let back = api::send(s, &called, &parent, "x".into(), Delivery::Queue, false);
	assert_eq!(back, Err(Error::NotYours(parent)));
	assert!(texts(&worker).is_empty());
	assert_eq!(r.at(&task).state, State::Running);
	assert_eq!(
		api::cancel(&mut r.s, &Caller::User, &task.id)
			.unwrap()
			.state,
		State::Cancelled
	);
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
		api::start(&mut r.s, &r.parent, Start {
			node:   node.map(str::to_owned),
			cwd:    None,
			agent:  agent.into(),
			title:  None,
			prompt: prompt.into(),
			watch:  false,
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
	assert_eq!(api::cancel(&mut r.s, &me, &task.id).unwrap().state, State::Cancelled);
	assert_eq!(heard(&worker, "action")[0]["act"], "interrupt");
	r.finish(pane, "late", "finished anyway");
	assert_eq!(r.at(&task).state, State::Cancelled);
	assert!(texts(&r.log).is_empty(), "it cancelled the task itself");
	assert_eq!(api::cancel(&mut r.s, &me, &task.id), Err(Error::Ended));
	// Asked again, only what answers the new prompt counts.
	api::send(&mut r.s, &me, &task.id, "again".into(), Delivery::Queue, true).unwrap();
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
		api::send(&mut r.s, &me, &task.id, "polish".into(), Delivery::Queue, false).unwrap();
	assert_eq!((queued.turn, queued.queued), (1, 1));
	assert!(texts(&worker).is_empty());
	r.finish(pane, "r1", "a draft");
	assert_eq!(texts(&worker), ["polish"]);
	assert!(texts(&r.log).is_empty(), "more is under way");
	prompt(&mut r.s, pane, "p2", "polish");
	status(&mut r.s, pane, "working");
	r.s.poll();
	api::send(&mut r.s, &me, &task.id, "stop, do this".into(), Delivery::Interrupt, false).unwrap();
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
	let lasting = Reply::Option("allow-session".into());
	assert_eq!(
		answer(&mut r.s, &me, &task.id, &lasting),
		Err(Error::BadAnswer("allow-session".into()))
	);
	assert!(heard(&worker, "action").is_empty());
	answer(&mut r.s, &me, &task.id, &Reply::Option("allow-once".into())).unwrap();
	let sent = heard(&worker, "action");
	assert_eq!((&sent[0]["act"], &sent[0]["value"]), (&json!("allow"), &json!("once")));
	frame(&mut r.s, pane, json!([["set", "ask1", {"status": "ok"}]]));
	status(&mut r.s, pane, "working");
	// However long the user took, the task goes on.
	r.s.set_test_clock_ms(3 * 60 * 60 * 1000);
	r.s.poll();
	assert_eq!(r.at(&task).state, State::Running);
	assert_eq!(
		answer(&mut r.s, &me, &task.id, &Reply::Option("deny".into())),
		Err(Error::NoQuestion)
	);
}

/// Answers what `spec`'s agent asks now, as one who has just read it.
fn answer(s: &mut Session, caller: &Caller, spec: &str, reply: &Reply) -> Result<Task, Error> {
	let asked = api::read(s, spec)?.question;
	let request = asked.map_or_default(|question| question.request);
	api::answer(s, caller, spec, &request, reply)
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
fn steering_an_existing_chat_joins_its_turn_but_its_user_keeps_approvals() {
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
			api::send(&mut r.s, &caller, &spec, "check it".into(), Delivery::Steer, false).unwrap();
		assert_eq!((task.turn, task.state), (turn, State::Running));
		assert_eq!(texts(&worker), ["check it"]);
		prompt(&mut r.s, pane, &format!("extra-{turn}"), "check it");
		permission(&mut r.s, pane, "perm", &SHEET);
		r.s.poll();
		assert_eq!(api::read(&r.s, &task.id).unwrap().question, None);
		let yes = Reply::Text("Allow once".into());
		assert_eq!(answer(&mut r.s, &caller, &task.id, &yes), Err(Error::NoQuestion));
		assert!(heard(&worker, "action").is_empty());
		frame(&mut r.s, pane, json!([["del", "perm"]]));
		r.finish(pane, &format!("done-{turn}"), "checked");
		let read = api::read(&r.s, &task.id).unwrap();
		assert_eq!(read.task.state, State::Done);
		assert_eq!(read.reply.as_deref(), Some("checked"));
	}
}

#[test]
fn an_old_task_cannot_steer_another_callers_work_in_the_same_chat() {
	let mut r = rig();
	r.s.new_tab();
	let pane = r.s.focus_id().unwrap();
	let worker = add_chat(&mut r.s, pane, true);
	let spec = api::chat_ref(&mut r.s, pane).unwrap().to_string();
	let first = r.agent();
	let old = api::send(&mut r.s, &first, &spec, "start".into(), Delivery::Queue, false).unwrap();
	assert_eq!(texts(&worker), ["start"]);
	prompt(&mut r.s, pane, "initial", "start");
	r.finish(pane, "initial-result", "done");
	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	add_chat(&mut r.s, other, true);
	let second = Caller::Agent(api::chat_ref(&mut r.s, other).unwrap());
	api::send(&mut r.s, &second, &spec, "other".into(), Delivery::Queue, false).unwrap();
	assert_eq!(texts(&worker), ["other"]);
	status(&mut r.s, pane, "working");
	r.s.poll();
	let result = api::send(&mut r.s, &first, &old.id, "not yours".into(), Delivery::Steer, false);
	assert_eq!(result, Err(Error::NotYours(old.id)));
	assert!(texts(&worker).is_empty());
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
	let task = api::send(&mut r.s, &me, &spec, "later".into(), Delivery::Queue, false).unwrap();
	assert_eq!(task.state, State::Queued);
	assert!(texts(&worker).is_empty());
	api::send(&mut r.s, &me, &spec, "first".into(), Delivery::Steer, false).unwrap();
	assert_eq!(texts(&worker), ["first"]);
	r.finish(pane, "answered", "done");
	assert_eq!(texts(&worker), ["later"]);
}

#[test]
fn a_permission_the_users_own_turn_asks_for_is_none_of_a_waiting_tasks() {
	let mut r = rig();
	r.s.new_tab();
	let chat = r.s.focus_id().unwrap();
	let theirs = add_chat(&mut r.s, chat, true);
	prompt(&mut r.s, chat, "mine", "the user's own request");
	status(&mut r.s, chat, "working");
	let spec = api::chat_ref(&mut r.s, chat).unwrap().to_string();
	let me = r.agent();
	let queue = Delivery::Queue;
	let task = api::send(&mut r.s, &me, &spec, "after that".into(), queue, true).unwrap();
	permission(&mut r.s, chat, "perm1", &SHEET);
	r.s.poll();
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!((read.task.state, read.question), (State::Queued, None));
	assert!(texts(&r.log).is_empty(), "nobody is woken for it");
	let yes = Reply::Text("Allow once".into());
	assert_eq!(answer(&mut r.s, &me, &task.id, &yes), Err(Error::NoQuestion));
	assert!(heard(&theirs, "action").is_empty());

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
	answer(&mut r.s, &me, &task.id, &yes).unwrap();
	assert_eq!(heard(&theirs, "action")[0]["id"], "perm2.actions.0");

	// Once the user wrote again, what it asks is theirs again.
	frame(&mut r.s, chat, json!([["del", "perm2"]]));
	prompt(&mut r.s, chat, "mine2", "and now this");
	permission(&mut r.s, chat, "perm3", &SHEET);
	r.s.poll();
	assert_eq!(api::read(&r.s, &task.id).unwrap().question, None);
	assert_eq!(answer(&mut r.s, &me, &task.id, &yes), Err(Error::NoQuestion));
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
	assert!(detail.ends_with("~/work\n⟨U+202E⟩txt.exe⟨U+001B⟩[2K⟨U+000D⟩⟨U+200B⟩"), "{detail}");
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
			for caller in [&me, &Caller::User] {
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
		api::answer(&mut r.s, &Caller::User, &task.id, &question.request, &deny).unwrap();
		assert_eq!(heard(&worker, "action")[0]["id"], format!("{node}.actions.deny"));
		frame(&mut r.s, pane, json!([["del", node]]));
	}

	// omp's own approvals cannot say that they tell all. The user goes by what
	// they show, as in its chat; an agent does not.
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
	assert_eq!(offered(&read["question"]["options"]), ["deny"]);
	let allowed = api::answer(&mut r.s, &me, &task.id, &question.request, &once);
	assert_eq!(allowed, Err(Error::Incomplete));
	assert!(heard(&worker, "action").is_empty());
	api::answer(&mut r.s, &Caller::User, &task.id, &question.request, &once).unwrap();
	assert_eq!(heard(&worker, "action")[0]["act"], "allow");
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
			for caller in [&me, &Caller::User] {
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
	answer(&mut r.s, &me, &task.id, &Reply::Option("opt:0".into())).unwrap();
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
fn an_agent_grants_a_permission_only_where_it_surely_lasts_once() {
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
			let answered = answer(&mut r.s, &me, &task.id, &reply);
			assert_eq!(answered.is_ok(), certain, "{}", option.label);
			if !certain {
				assert!(matches!(answered, Err(Error::BadAnswer(_))));
			}
			assert_eq!(heard(&worker, "action").len(), usize::from(certain));
		}
	}
	// The user may choose any.
	let lasting = Reply::Text("始终允许".into());
	answer(&mut r.s, &Caller::User, &task.id, &lasting).unwrap();
	assert_eq!(heard(&worker, "action")[0]["id"], "perm.actions.3");
}

#[test]
fn a_plan_only_a_lasting_option_approves_says_so_and_is_the_users_to_approve() {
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
	assert_eq!(answer(&mut r.s, &me, &task.id, &yes), Err(Error::BadAnswer(name.into())));
	assert!(heard(&worker, "action").is_empty());
	answer(&mut r.s, &Caller::User, &task.id, &yes).unwrap();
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
	let task = api::start(&mut s, &parent, Start {
		node:   Some("local".into()),
		cwd:    None,
		agent:  "claude".into(),
		title:  None,
		prompt: "review".into(),
		watch:  true,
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
	api::watch(&mut r.s, &me, &task.id, false).unwrap();
	let command = Operation::Send {
		spec:      task.id.clone(),
		prompt:    "also test".into(),
		delivery:  Some(crate::daemon::agents::SendMode::Steer),
		interrupt: false,
		watch:     true,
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
		api::send(&mut r.s, &Caller::User, &task.id, "also test".into(), Delivery::Steer, false)
			.unwrap();
	assert_eq!(sent.queued, 0);
	assert_eq!(texts(&log), ["also test"]);
	prompt(&mut r.s, pane, "inserted", "also test");
	frame(&mut r.s, pane, json!([["set", "inserted", {"steer": true}]]));
	r.finish(pane, "after", "final answer");
	let read = api::read(&r.s, &task.id).unwrap();
	assert_eq!(read.task.state, State::Done);
	assert_eq!(read.reply.as_deref(), Some("final answer"));
}

#[test]
fn a_user_who_takes_the_chat_over_ends_the_task_without_a_reply() {
	let mut r = rig();
	let (taken, pane, _) = r.running("review");
	prompt(&mut r.s, pane, "user1", "different question");
	r.finish(pane, "user1-answer", "for the user");
	let read = api::read(&r.s, &taken.id).unwrap();
	assert_eq!((read.task.state, read.task.reason), (State::Failed, Some(Reason::UserStopped)));
	assert_eq!(read.reply, None);
	// What the user asks after the reply takes nothing from it.
	let (answered, pane, _) = r.running("review again");
	reply(&mut r.s, pane, "own", "task answer");
	prompt(&mut r.s, pane, "user2", "follow up");
	r.finish(pane, "user2-answer", "for the user again");
	let read = api::read(&r.s, &answered.id).unwrap();
	assert_eq!(read.task.state, State::Done);
	assert_eq!(read.reply.as_deref(), Some("task answer"));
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
	let (caller, gone) = (Caller::Agent(key(&mut s, main)), key(&mut s, worker).to_string());
	s.close_pane(worker);
	let sent = api::send(&mut s, &caller, &gone, "more".into(), Delivery::Queue, true);
	assert!(sent.is_ok_and(|task| task.turn == 2));
	s.poll();
	s.set_test_clock_ms(60_000);
	s.poll();
	let task = &api::tasks(&s, None)[0];
	assert_eq!((task.state, task.reason), (State::Failed, Some(Reason::Gone)));
	let unknown = api::send(&mut s, &caller, "nobody", "x".into(), Delivery::Queue, true);
	assert_eq!(unknown, Err(Error::Unknown("nobody".into())));
}

#[test]
fn a_chat_that_stands_still_is_reported_once() {
	let mut r = rig();
	let (task, pane, _) = r.running("stuck");
	r.s.set_test_clock_ms(11 * 60_000);
	gather(&mut r.s);
	assert_eq!(texts(&r.log).len(), 1);
	r.s.set_test_clock_ms(30 * 60_000);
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
	assert!(!task.persists && !api::nodes(&s)[0].persists);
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
	let caller = Caller::Agent(key(s, main));
	let worker = key(s, worker).to_string();
	api::send(s, &caller, &worker, text.into(), Delivery::Queue, true).unwrap()
}

fn listed(s: &mut Session) {
	until(s, "the daemon lists its tasks", |s| {
		api::nodes(s)[0].persists && s.task_records().count() == 0 && s.tasks_listed()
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
	let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
		"params": {"name": name, "arguments": arguments}});
	let mut output = Vec::new();
	crate::daemon::agents::mcp::serve(request.to_string().as_bytes(), &mut output, |op| {
		// As the relay carries it.
		let op = serde_json::from_value(json!(op)).unwrap();
		operate(s, pane, op).map_err(|error| error.to_string())
	})
	.unwrap();
	let reply: serde_json::Value = serde_json::from_slice(&output).unwrap();
	let result = &reply["result"];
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
	assert_eq!((&read["task"]["state"], &read["reply"]), (&json!("done"), &json!("no\n\"lints\"")));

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
	// Another agent's chat, a program in no agent's pane, and one of
	// another machine.
	r.s.new_tab();
	let other = r.s.focus_id().unwrap();
	add_chat(&mut r.s, other, true);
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
		for (pane, why) in [
			(None, Error::NoChat),
			(Some(far), Error::NoChat),
			(Some(other), Error::NotYours(id.into())),
		] {
			let refused = tool(&mut r.s, pane, name, arguments.clone());
			assert_eq!(refused, Err(why.to_string()), "{name} from {pane:?}");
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
	api::send(&mut r.s, &me, &task.id, "try now".into(), Delivery::Queue, true).unwrap();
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
	api::send(&mut r.s, &me, &task.id, "again".into(), Delivery::Queue, true).unwrap();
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
	api::cancel(&mut r.s, &Caller::User, &cancelled.id).unwrap();
	gather(&mut r.s);
	let told = texts(&r.log);
	assert!(told[0].contains(stencil_i18n::tr!("stage.tasks.wake_cancelled").as_ref()), "{told:?}");
	assert!(note(&r.s, &cancelled).contains(advice.as_ref()));
	// What the parent cancelled itself needs no such word.
	let (own, ..) = r.running("not that");
	let me = r.agent();
	api::cancel(&mut r.s, &me, &own.id).unwrap();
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
	};
	let (mut users, other) = (json!(step(true)), json!(step(false)));
	assert_eq!(users["reason"], "interrupted");
	assert!(other.get("by_user").is_none());
	assert_eq!(users.as_object_mut().unwrap().remove("by_user"), Some(json!(true)));
	assert_eq!(users, other);
	assert_eq!(serde_json::from_value::<Op>(other).unwrap(), step(false));
}

/// What `tern acp` tells of its session as it opens one.
fn acp_session(s: &mut Session, id: u64, name: &str) {
	let term = s.pane_mut(id).unwrap().term.as_mut().expect("terminal");
	let value = STANDARD.encode(format!("codex:{name}"));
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
	let me = Caller::Agent(now.clone());
	assert_eq!(api::cancel(&mut r.s, &me, &task.id), Err(Error::NotYours(task.id.clone())));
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
	let stranger = Caller::Agent(api::chat_ref(&mut r.s, other).unwrap());
	let refused = Err(Error::NotYours(task.id.clone()));
	assert_eq!(api::set_model(&mut r.s, &stranger, &task.id, "opus"), refused);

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
	api::set_model(&mut r.s, &me, &task.id, "gpt 9").unwrap();
	assert_eq!(texts(&worker), ["/model gpt-9"]);
	let wrong = api::set_model(&mut r.s, &me, &task.id, "gpt-1").unwrap_err();
	assert_eq!(wrong, Error::UnknownModel("gpt-1".into(), "gpt-9".into()));
	assert!(texts(&worker).is_empty());
}
