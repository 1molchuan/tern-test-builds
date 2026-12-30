//! The agents a chat started through Tern, for the tray over its composer
//! ([`tern_surface::View::set_delegates`]): the window alone knows who started
//! whom, whichever program the chat is. And what the user does with them there.

use std::rc::Rc;

use stencil_hash::HashMap;
#[cfg(native)]
use stencil_i18n::tr;
use stencil_ui::NodeId;
use tern_surface::{
	Asker, ExcerptAct,
	fleet::Status,
	tape,
	tray::{Delegate, DelegateAct, Switch},
};

use super::{
	super::{Tern, deck},
	Panel,
	state::{SubtaskState, TaskOps, failure_note},
	usage,
};
#[cfg(native)]
use crate::session::orchestration::api;
use crate::{
	agent_snapshot as read,
	attention::{self, Asking},
	plugins::ops::agents,
	program::Program,
	session::{
		Pane, Session, hosts,
		orchestration::{
			api::{Reason, State},
			delegated::Delegated,
		},
	},
};

/// Both directions of the chat links drawn in the dock.
#[derive(Default, PartialEq)]
pub(in crate::view) struct ByPane {
	pub cards:    HashMap<u64, Rc<[Delegate]>>,
	pub parents:  HashMap<u64, Rc<str>>,
	pub handoffs: HashMap<u64, (Rc<str>, usize)>,
	/// What the user is to answer in a chat for an agent it started.
	pub raised:   HashMap<u64, Raised>,
	/// The panes, by id, whose question is for now the agent's that started
	/// them: the user is not called for it.
	pub left:     Vec<u64>,
}

/// What an agent asks, for the user to answer in the chat that started it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::view) struct Raised {
	/// The agent's task.
	pub task:   String,
	/// Its chat's pane.
	pub pane:   u64,
	/// Where that chat asks it.
	pub asking: Asking,
	/// Who asks, and how many others do.
	pub asker:  Asker,
	/// The panes of those others.
	pub others: Vec<u64>,
}

/// The least time between looks at the agents' output (ms).
const EVERY_MS: f64 = 200.0;
/// How long the models an agent offers are taken as told (ms).
#[cfg(native)]
const MODELS_MS: f64 = 5_000.0;
/// How long an agent that may answer for the user is given to begin (ms).
const GRACE_MS: f64 = 3_000.0;
/// How long a request is left to the agent that may answer, whatever that does
/// (ms): then it calls the user too, who may still find it answered.
const LEFT_MS: f64 = 30_000.0;
/// How long after the user answered an agent its next question comes to them
/// at once (ms).
const TAKEN_MS: f64 = 60_000.0;

/// What the panel keeps for the trays.
#[derive(Default)]
pub(super) struct Trays {
	shown: Rc<ByPane>,
	/// The session's version and the time (document ms) they are of.
	at:    Option<(u64, f64)>,
	/// What each agent's chat told, by pane.
	told:  HashMap<u64, Told>,
	/// The requests that wait, by the chat they show in and their task.
	waits: Vec<Wait>,
	/// The task whose request the user asked to see.
	asked: Option<String>,
}

/// A request that waits for an answer.
struct Wait {
	chat:   u64,
	task:   String,
	asking: Asking,
	/// Since when it waits (document ms).
	from:   f64,
	/// Since when its parent could answer it but does not (document ms).
	since:  Option<f64>,
	/// The user put it aside.
	later:  bool,
	/// The user answered one of the same task before, at this time (document
	/// ms).
	taken:  Option<f64>,
	/// It is the user's turn.
	due:    bool,
	/// This look found it.
	here:   bool,
}

/// What an agent's chat tells of it, at a version of its screen.
struct Told {
	version: u64,
	/// Read lazily, only for a caller showing its Work Tape.
	steps:   Option<Rc<[tape::Step]>>,
	about:   About,
	reply:   String,
	/// What it asks its user.
	asking:  Option<Asking>,
	/// Its [`Switch`], the model it was read with and when.
	switch:  Option<(f64, Switch)>,
}

/// An agent's model and what it used so far.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct About {
	/// Its model's id or name as its program tells it.
	raw:       String,
	/// The same, short.
	pub model: String,
	/// Its tokens, cost and share of its context, those there are.
	pub usage: String,
	/// What it does now.
	step:      String,
	/// Why it stopped, when it failed and says so.
	failure:   String,
}

impl About {
	pub(super) fn of(panel: &mut Panel, pane: &Pane) -> Self {
		let Some(term) = pane.term.as_ref().or(pane.ended.as_ref()) else {
			return Self::default();
		};
		let screen = term.screen();
		let brief = read::brief(screen, Program::of(pane).label());
		let share = brief.context.map(|share| format!("{:.0}%", share * 100.0));
		let used = [panel.tokens(pane).filter(|&n| n > 0).map(usage::tokens), brief.cost, share];
		let used: Vec<String> = used.into_iter().flatten().collect();
		Self {
			raw:     brief.raw_model,
			model:   brief.model,
			usage:   used.join(" · "),
			step:    brief.step,
			failure: brief.failure,
		}
	}
}

/// Whether the chat of pane `pane` started any, as [`all`] last found.
pub(in crate::view) fn has(app: &Tern, pane: u64) -> bool {
	app.agent_panel.trays.shown.cards.contains_key(&pane)
}

/// The agents every chat shows in its tray, brought up to date: at once when
/// the session changed, every [`EVERY_MS`] for output alone.
pub(in crate::view) fn all(app: &mut Tern) -> Rc<ByPane> {
	let now = app.ui.now;
	let version = app.session.version;
	let trays = &app.agent_panel.trays;
	if let Some((seen, at)) = trays.at
		&& seen == version
	{
		if trays.shown.cards.is_empty() && trays.shown.parents.is_empty() {
			return Rc::clone(&trays.shown);
		}
		if (0.0..EVERY_MS).contains(&(now - at)) {
			app.ui.wake_at(at + EVERY_MS);
			return Rc::clone(&trays.shown);
		}
	}
	let mut trays = std::mem::take(&mut app.agent_panel.trays);
	trays.at = Some((version, now));
	let (session, panel) = (&app.session, &mut app.agent_panel);
	trays.told.retain(|&id, _| session.pane(id).is_some());
	for wait in &mut trays.waits {
		wait.here = false;
	}
	let mut by_pane = ByPane::default();
	for pane in session.panes.iter().filter(|p| p.is_agent()) {
		if let Some(pending) = pane.pending_handoff() {
			by_pane
				.handoffs
				.insert(pane.id, (Rc::from(pending.source.as_str()), pending.turn));
		}
		if let Some(parent) = session.parent_chat(pane) {
			let title = super::parent_title(session, parent);
			by_pane.parents.insert(pane.id, Rc::from(title));
		}
		let found = session.delegated(pane.id);
		if found.is_empty() {
			continue;
		}
		let list = cards(session, panel, &mut trays.told, pane.id, &found, now);
		if let Some(raised) = raise(session, &mut trays, pane.id, &found, &mut by_pane.left, now) {
			by_pane.raised.insert(pane.id, raised);
		}
		let list = match trays.shown.cards.get(&pane.id) {
			Some(old) if **old == *list => Rc::clone(old),
			_ => Rc::from(list),
		};
		by_pane.cards.insert(pane.id, list);
	}
	by_pane.left.sort_unstable();
	by_pane.left.dedup();
	trays
		.waits
		.retain(|w| w.here || w.taken.is_some_and(|at| now - at < TAKEN_MS));
	let waits = &trays.waits;
	trays
		.asked
		.take_if(|task| !waits.iter().any(|w| w.here && w.task == *task));
	if *trays.shown != by_pane {
		trays.shown = Rc::new(by_pane);
	}
	let shown = Rc::clone(&trays.shown);
	app.agent_panel.trays = trays;
	shown
}

/// What the user is to answer in pane `chat` for one of the agents `found` it
/// started: the one they asked to see, else the one shown, else the first
/// that waited. The panes that wait for an agent's answer go to `left_to`.
fn raise(
	session: &Session,
	trays: &mut Trays,
	chat: u64,
	found: &[Delegated<'_>],
	left_to: &mut Vec<u64>,
	now: f64,
) -> Option<Raised> {
	for d in found
		.iter()
		.filter(|d| d.task.state == State::AwaitingApproval)
	{
		let Some(asking) = d.pane.and_then(|p| trays.told.get(&p.id)?.asking.as_ref()) else {
			continue;
		};
		let at = trays
			.waits
			.iter()
			.position(|w| w.chat == chat && w.task == d.task.id);
		let at = at.unwrap_or_else(|| {
			trays.waits.push(Wait {
				chat,
				task: d.task.id.clone(),
				asking: asking.clone(),
				from: now,
				since: None,
				later: false,
				taken: None,
				due: false,
				here: true,
			});
			trays.waits.len() - 1
		});
		let wait = &mut trays.waits[at];
		wait.here = true;
		if !wait.asking.is(asking) {
			wait.from = now;
			wait.since = None;
			wait.later = false;
		}
		wait.asking = asking.clone();
		let parent = session.caller_of(d.task);
		let grace = wait.taken.is_none();
		wait.due = match turn(session, d, parent, asking) {
			Turn::Parents => {
				wait.since = None;
				false
			},
			Turn::Either if grace => now - *wait.since.get_or_insert(now) >= GRACE_MS,
			Turn::Either | Turn::Users => true,
		};
		let left = now - wait.from < LEFT_MS && trays.asked.as_ref() != Some(&d.task.id);
		if left && !wait.due {
			left_to.extend(d.pane.map(|p| p.id));
		}
	}
	let asked = trays.asked.as_deref();
	let shown = trays.shown.raised.get(&chat).map(|r| r.task.as_str());
	let ready: Vec<&Wait> = trays
		.waits
		.iter()
		.filter(|w| w.here && w.chat == chat)
		.filter(|w| asked == Some(&*w.task) || w.due && !w.later)
		.collect();
	let of = |task: Option<&str>| ready.iter().find(|w| Some(&*w.task) == task);
	let wait = of(asked).or_else(|| of(shown)).or_else(|| ready.first())?;
	let task = |wait: &Wait| found.iter().find(|d| d.task.id == wait.task);
	let d = task(wait)?;
	let others: Vec<u64> = ready
		.iter()
		.filter(|other| other.task != wait.task)
		.filter_map(|other| Some(task(other)?.pane?.id))
		.collect();
	let Delegate { icon, name, agent, machine, open, .. } = card(session, chat, d, None);
	Some(Raised {
		task: wait.task.clone(),
		pane: d.pane?.id,
		asking: wait.asking.clone(),
		asker: Asker { icon, name, agent, machine, others: others.len(), open },
		others,
	})
}

/// Who answers a request.
enum Turn {
	/// The user alone.
	Users,
	/// The agent that started the one that asks, which was told and works on
	/// it.
	Parents,
	/// That agent may, but does not yet.
	Either,
}

/// Whose turn it is to answer what the agent of `d`, called by the chat in
/// `parent`, asks.
fn turn(session: &Session, d: &Delegated<'_>, parent: Option<&Pane>, asking: &Asking) -> Turn {
	let busy = parent.is_some_and(Pane::working);
	if !session.settings.agents.answer_approvals || !asking.known || !d.task.watched && !busy {
		Turn::Users
	} else if busy && d.task.asked_parent() {
		Turn::Parents
	} else {
		Turn::Either
	}
}

/// Whether what pane `pane` waits on is for now the agent's that started it to
/// answer.
pub(in crate::view) fn left_to_agent(app: &mut Tern, pane: u64) -> bool {
	all(app).left.binary_search(&pane).is_ok()
}

/// [`left_to_agent`] as the last frame had it.
#[cfg(any(target_os = "macos", test))]
pub(in crate::view) fn was_left(app: &Tern, pane: u64) -> bool {
	let left = &app.agent_panel.trays.shown.left;
	left.binary_search(&pane).is_ok()
}

/// The user answered what the agent of task `task` asks in pane `chat`: its
/// next question is theirs too.
pub(in crate::view) fn answered(app: &mut Tern, chat: u64, task: &str) {
	let now = app.ui.now;
	let trays = &mut app.agent_panel.trays;
	for wait in trays.waits.iter_mut().filter(|w| w.task == task) {
		wait.taken = Some(now);
	}
	if trays.shown.raised.contains_key(&chat) {
		trays.at = None;
	}
}

/// Has the next frame look at the agents again: one's question is over.
pub(in crate::view) const fn look_again(app: &mut Tern) {
	app.agent_panel.trays.at = None;
}

/// Does what the user asked of the question of task `task` shown in pane
/// `chat`.
pub(in crate::view) fn on_raised(app: &mut Tern, chat: u64, task: &str, what: ExcerptAct) {
	let trays = &mut app.agent_panel.trays;
	match what {
		ExcerptAct::Open => return act(app, task, DelegateAct::Open, None),
		ExcerptAct::Later => {
			trays.asked.take_if(|asked| asked == task);
			for wait in trays.waits.iter_mut().filter(|w| w.task == task) {
				wait.later = true;
			}
		},
		ExcerptAct::Next => {
			let mut ready: Vec<&str> = trays
				.waits
				.iter()
				.filter(|w| w.here && w.chat == chat && (w.task == task || w.due && !w.later))
				.map(|w| &*w.task)
				.collect();
			if let Some(at) = ready.iter().position(|t| *t == task) {
				ready.rotate_left(at + 1);
			}
			trays.asked = ready.first().map(|&task| task.to_owned());
		},
	}
	trays.at = None;
	app.render();
}

/// Shows the user what the agent of task `task` asks in the chat that started
/// it; whether its chat asks anything that can be drawn there.
fn review(app: &mut Tern, task: &str) -> bool {
	let trays = &mut app.agent_panel.trays;
	let Some(wait) = trays.waits.iter_mut().find(|w| w.here && w.task == task) else {
		return false;
	};
	wait.later = false;
	trays.asked = Some(task.to_owned());
	trays.at = None;
	app.render();
	true
}

fn cards(
	session: &Session,
	panel: &mut Panel,
	told: &mut HashMap<u64, Told>,
	chat: u64,
	found: &[Delegated<'_>],
	now: f64,
) -> Vec<Delegate> {
	let showing_tape = session
		.pane(chat)
		.and_then(agents::chat)
		.is_some_and(|surface| {
			let doc = surface.doc();
			doc.get("layer").is_some_and(|layer| {
				doc.children(layer)
					.any(|overlay| read::role(overlay) == "omp.overlay.tape")
			})
		});
	let mut above: Vec<&str> = Vec::new();
	found
		.iter()
		.map(|d| {
			above.truncate(usize::from(d.level - 1));
			let under = above.last().map(|&name| name.to_owned());
			above.push(&d.task.title);
			if let Some(pane) = d.pane {
				look(session, panel, told, pane, &d.task.agent, now);
				if showing_tape && let Some(info) = told.get_mut(&pane.id) {
					info.steps.get_or_insert_with(|| {
						agents::own_chat(pane).map_or_default(|surface| tape::steps(surface.doc()))
					});
				}
			}
			let told = d.pane.and_then(|p| told.get(&p.id));
			Delegate { under, ..card(session, chat, d, told) }
		})
		.collect()
}

/// Reads `pane`'s chat again if it moved since.
fn look(
	session: &Session,
	panel: &mut Panel,
	told: &mut HashMap<u64, Told>,
	pane: &Pane,
	agent: &str,
	now: f64,
) {
	let version = pane
		.term
		.as_ref()
		.or(pane.ended.as_ref())
		.map_or(0, |t| t.screen().version());
	let old = told.get(&pane.id);
	let moved = old.is_none_or(|t| t.version != version);
	let stale = moved && old.is_none_or(|t| t.switch.as_ref().is_none_or(|(at, _)| now >= *at));
	if !moved {
		return;
	}
	let about = About::of(panel, pane);
	#[cfg(native)]
	let reply = agents::last_answer(pane, true).map_or_default(|text| {
		let line = text.trim().lines().next().unwrap_or_default();
		read::truncate_words(&read::strip_markdown(line), 120)
	});
	#[cfg(not(native))]
	let reply = String::new();
	let asking = pane
		.term
		.as_ref()
		.and_then(|t| attention::asking(t.screen()));
	let same_model = old.is_some_and(|t| t.about.raw == about.raw);
	let kept = old.and_then(|t| t.switch.clone());
	let switch = if stale || !same_model {
		switch(session, pane, agent, &about.raw, now)
	} else {
		kept
	};
	told.insert(pane.id, Told { version, steps: None, about, reply, asking, switch });
}

#[cfg(native)]
#[expect(clippy::unnecessary_wraps, reason = "a browser knows of none")]
fn switch(
	session: &Session,
	pane: &Pane,
	agent: &str,
	raw: &str,
	now: f64,
) -> Option<(f64, Switch)> {
	let switch = match api::models(session, pane, agent) {
		api::Models::Fixed => Switch::No,
		api::Models::Unlisted => Switch::Pick,
		api::Models::Listed(models) => Switch::To(
			models
				.into_iter()
				.map(|(id, name)| {
					let on = [&id, &name].iter().any(|s| s.eq_ignore_ascii_case(raw))
						|| read::normalize_model(&name, "").1 == read::normalize_model(raw, "").1;
					tern_surface::tray::Model { id, name, on }
				})
				.collect(),
		),
	};
	Some((now + MODELS_MS, switch))
}

#[cfg(not(native))]
fn switch(_: &Session, _: &Pane, _: &str, _: &str, _: f64) -> Option<(f64, Switch)> {
	None
}

fn card(session: &Session, chat: u64, d: &Delegated<'_>, told: Option<&Told>) -> Delegate {
	let Delegated { task, pane, at, busy, .. } = *d;
	let reason = task.why();
	let state = SubtaskState::of(task.state, reason);
	let (agent, icon) = if let Some(pane) = pane {
		let face = deck::Card::of(session, pane);
		(face.program.label(), face.icon.unwrap_or_else(|| face.program.glyph()))
	} else {
		let program = Program::named(&task.agent);
		(program.label(), program.glyph())
	};
	let machine = if at == Some(hosts::host_of(chat)) {
		None
	} else {
		let host = at.and_then(|at| session.host(at));
		Some(host.map_or_else(|| task.node.clone(), |h| h.name.clone()))
	};
	let status = match task.state {
		State::Queued => Status::Queued,
		State::Starting | State::Running | State::AwaitingApproval | State::Offline => {
			Status::Running
		},
		State::Done => Status::Done,
		State::Failed if reason == Some(Reason::UserStopped) => Status::Stopped,
		State::Failed => Status::Failed,
		State::Cancelled => Status::Stopped,
	};
	let said = match task.state {
		State::Running => told.map(|t| t.about.step.clone()),
		State::Done => told.map(|t| t.reply.clone()),
		State::Failed if task.error.is_none() && reason != Some(Reason::UserStopped) => told
			.map(|t| t.about.failure.clone())
			.filter(|s| !s.is_empty())
			.or_else(|| Some(failure_note(None, reason))),
		State::Failed => Some(failure_note(task.error.as_deref(), reason)),
		_ => None,
	};
	let doing = said
		.filter(|s| !s.is_empty())
		.unwrap_or_else(|| state.label(reason).into_owned());
	// The ledger tells when a task was made and when its state last moved, not
	// when a later turn of it began.
	let begun = match task.state {
		State::Queued => None,
		_ if task.turn == 1 => Some(task.created_ms),
		State::Running => Some(task.updated_ms),
		_ => None,
	};
	let over = task.state.ended();
	let ops = TaskOps::compute(state, reason, true, pane.is_some());
	let runs = matches!(task.state, State::Running | State::AwaitingApproval);
	Delegate {
		id: task.id.clone(),
		name: task.title.clone(),
		// One the user added goes by the id it is called by.
		agent: if agent == Program::Agent.label() && !task.agent.is_empty() {
			task.agent.clone()
		} else {
			agent.to_owned()
		},
		icon,
		machine,
		under: None,
		status,
		waiting: task.state == State::Offline,
		doing,
		asks: task.state == State::AwaitingApproval,
		since: begun.filter(|_| !over),
		created_ms: task.created_ms,
		ended_ms: task.ended_ms,
		steps: told.and_then(|t| t.steps.clone()).unwrap_or_default(),
		took: begun
			.zip(task.ended_ms)
			.filter(|_| over)
			.map(|(from, to)| to.saturating_sub(from)),
		model: told.map_or_default(|t| t.about.model.clone()),
		usage: told.map_or_default(|t| t.about.usage.clone()),
		open: ops.open_pane,
		message: ops.follow_up,
		stop: ops.cancel,
		archive: ops.archive && !busy,
		switch: told
			.and_then(|t| t.switch.as_ref())
			.map_or_default(|(_, s)| s.clone()),
		later: runs && pane.is_some_and(|p| Program::of(p) != Program::Omp),
	}
}

/// Does what the user asked of agent `id` in a tray, from element `at` of it.
#[cfg(native)]
pub(in crate::view) fn act(app: &mut Tern, id: &str, act: DelegateAct, at: Option<NodeId>) {
	use stencil_kit::ToastLevel;

	use super::overlay::{self, PopoverKind};
	let task = match api::read(&app.session, id) {
		Ok(reading) => reading.task,
		Err(why) => {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &why.to_string(), "");
			return;
		},
	};
	match act {
		DelegateAct::Review if review(app, id) => {},
		DelegateAct::Open | DelegateAct::Review => {
			if let Some(pane) = overlay::pane_for_task(app, &task) {
				super::act(app, super::Action::Open(pane, None));
			}
		},
		DelegateAct::Message => overlay::open_from_tray(app, PopoverKind::FollowUp, task.id, at),
		DelegateAct::Stop => overlay::cancel_task(app, id),
		DelegateAct::Archive => overlay::archive_task(app, id),
		DelegateAct::Sheet => overlay::open_phone_sheet(app, task.id, None),
		DelegateAct::Model(model) => set_model(app, id, &model),
		DelegateAct::PickModel => {
			if let Some(pane) = overlay::pane_for_task(app, &task) {
				super::act(app, super::Action::Open(pane, None));
				pick_model(app, pane);
			}
		},
	}
}

#[cfg(not(native))]
pub(in crate::view) fn act(app: &mut Tern, id: &str, act: DelegateAct, _: Option<NodeId>) {
	if act == DelegateAct::Review && review(app, id) {
		return;
	}
	if !matches!(act, DelegateAct::Open | DelegateAct::Review | DelegateAct::Sheet) {
		return;
	}
	let chat = app
		.session
		.panes
		.iter()
		.flat_map(|p| app.session.delegated(p.id))
		.find(|d| d.task.id == id)
		.and_then(|d| Some(d.pane?.id));
	if let Some(pane) = chat {
		super::act(app, super::Action::Open(pane, None));
	}
}

/// Changes the model of task `id`'s agent to `model`.
#[cfg(native)]
pub(super) fn set_model(app: &mut Tern, id: &str, model: &str) {
	let done = api::set_model(&mut app.session, api::By::USER, id, model);
	if let Err(why) = done {
		let level = stencil_kit::ToastLevel::Error;
		stencil_kit::toast_level(&mut app.ui, level, &why.to_string(), "");
	}
	app.render();
}

/// Opens the model picker of the chat in `pane`, as a click on its model does.
#[cfg(native)]
pub(super) fn pick_model(app: &mut Tern, pane: u64) {
	use serde_json::{Value, json};
	use stencil_term::surface::part;
	let Some(pane) = app.session.pane_mut(pane) else {
		return;
	};
	let event = agents::chat(pane).and_then(|chat| {
		let doc = chat.doc();
		let chip = agents::find(doc, doc.get("dock")?, &part::model)?;
		let act = chip.prop("actions")?.get("click").and_then(Value::as_str)?;
		Some(json!({"ev": "action", "sf": chat.id(), "id": chip.id(), "act": act}))
	});
	if let Some((event, term)) = event.zip(pane.term.as_mut()) {
		term.respond(|screen| screen.surface_event(&event));
	}
}

/// The rows an agent's model is chosen from, on the phone: id, name and
/// whether it is the one in use; `None` when it cannot be changed.
#[cfg(native)]
pub(super) fn switch_of(app: &mut Tern, pane: u64, agent: &str) -> Switch {
	let (session, panel) = (&app.session, &mut app.agent_panel);
	let Some(pane) = session.pane(pane) else {
		return Switch::No;
	};
	let raw = About::of(panel, pane).raw;
	switch(session, pane, agent, &raw, 0.0).map_or_default(|(_, s)| s)
}

/// What changing the model of a running agent is called.
#[cfg(native)]
pub(super) fn switch_label(later: bool) -> std::borrow::Cow<'static, str> {
	if later {
		tr!("stage.tasks.action_model_later")
	} else {
		tr!("stage.tasks.action_model")
	}
}
