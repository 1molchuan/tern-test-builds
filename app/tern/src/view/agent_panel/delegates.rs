//! The agents a chat started through Tern, for the tray over its composer
//! ([`tern_surface::View::set_delegates`]): the window alone knows who started
//! whom, whichever program the chat is. And what the user does with them there.

use std::rc::Rc;

use stencil_hash::HashMap;
#[cfg(native)]
use stencil_i18n::tr;
use stencil_ui::NodeId;
use tern_surface::{
	fleet::Status,
	tray::{Delegate, DelegateAct, Switch},
};

use super::{
	super::{Tern, deck},
	Panel,
	state::{SubtaskState, TaskOps, failure_note},
	usage,
};
use crate::{
	agent_snapshot as read,
	program::Program,
	session::{
		Pane, Session, hosts,
		orchestration::{
			api::{Reason, State},
			delegated::Delegated,
		},
	},
};
#[cfg(native)]
use crate::{plugins::ops::agents, session::orchestration::api};

/// Both directions of the chat links drawn in the dock.
#[derive(Default, PartialEq)]
pub(in crate::view) struct ByPane {
	pub cards:    HashMap<u64, Rc<[Delegate]>>,
	pub parents:  HashMap<u64, Rc<str>>,
	pub handoffs: HashMap<u64, (Rc<str>, usize)>,
}

/// The least time between looks at the agents' output (ms).
const EVERY_MS: f64 = 200.0;
/// How long the models an agent offers are taken as told (ms).
#[cfg(native)]
const MODELS_MS: f64 = 5_000.0;

/// What the panel keeps for the trays.
#[derive(Default)]
pub(super) struct Trays {
	shown: Rc<ByPane>,
	/// The session's version and the time (document ms) they are of.
	at:    Option<(u64, f64)>,
	/// What each agent's chat told, by pane.
	told:  HashMap<u64, Told>,
}

/// What an agent's chat tells of it, at a version of its screen.
struct Told {
	version: u64,
	about:   About,
	reply:   String,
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
		let list = match trays.shown.cards.get(&pane.id) {
			Some(old) if **old == *list => Rc::clone(old),
			_ => Rc::from(list),
		};
		by_pane.cards.insert(pane.id, list);
	}
	if *trays.shown != by_pane {
		trays.shown = Rc::new(by_pane);
	}
	let shown = Rc::clone(&trays.shown);
	app.agent_panel.trays = trays;
	shown
}

fn cards(
	session: &Session,
	panel: &mut Panel,
	told: &mut HashMap<u64, Told>,
	chat: u64,
	found: &[Delegated<'_>],
	now: f64,
) -> Vec<Delegate> {
	let mut above: Vec<&str> = Vec::new();
	found
		.iter()
		.map(|d| {
			above.truncate(usize::from(d.level - 1));
			let under = above.last().map(|&name| name.to_owned());
			above.push(&d.task.title);
			if let Some(pane) = d.pane {
				look(session, panel, told, pane, &d.task.agent, now);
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
	let same_model = old.is_some_and(|t| t.about.raw == about.raw);
	let kept = old.and_then(|t| t.switch.clone());
	let switch = if stale || !same_model {
		switch(session, pane, agent, &about.raw, now)
	} else {
		kept
	};
	told.insert(pane.id, Told { version, about, reply, switch });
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
	let state = SubtaskState::Task(task.state);
	let reason = task.why();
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
		DelegateAct::Open => {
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
	if act != DelegateAct::Open && act != DelegateAct::Sheet {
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
	let done = api::set_model(&mut app.session, &api::Caller::User, id, model);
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
