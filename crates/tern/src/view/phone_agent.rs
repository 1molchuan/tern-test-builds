//! An omp subagent on the phone: who you are talking to, in the top bar,
//! and what you can do to it, in ⋯.
//!
//! While the focused pane's omp shows a subagent
//! ([`stencil_surface::View::viewing`]), the top bar's title gives way to the
//! agent's warm pill (`button.ph-agent`, `#tn-ph-top.ph-agented`): its name
//! with a chevron, and under it a status dot, `running` or `idle`, and its
//! model. A tap (a medium impact as the sheet rises) opens omp's agent hub, to
//! move sideways to another agent ([`title`]). Back, named for the parent, and
//! the edge swipe are the one back rule's ([`super::phone_nav`]).
//!
//! ⋯ (the pane & tab sheet, [`super::phone_actions`]) starts with the agent
//! ([`actions`]): what it was asked, its model, who spawned it, its cost
//! and context, then All agents, Find in transcript, Stop turn while it runs
//! and Kill…, which says what stops and what stays before it kills it (a
//! warning as it asks, success as the hub shows it killed). On the main
//! session it starts with All agents while the session has any, the way in
//! besides a hold on the composer.

use stencil_i18n::tr;
use stencil_surface::{View, agents::Viewing};
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, Ui, ui};

use super::{
	Tern,
	commands::Command,
	phone,
	phone_sheet::{self, Row},
	touch::{self, Haptic},
};

/// The agent's pill in the top bar, mounted the first time a subagent
/// shows (a field of [`Tern`]).
#[derive(Default)]
pub struct Pill {
	/// `#tn-ph-top`, while mounted.
	top:   Option<NodeId>,
	/// `button.ph-agent`.
	root:  NodeId,
	/// The agent's name.
	name:  NodeId,
	/// `running` or `idle`.
	state: NodeId,
	/// The model.
	model: NodeId,
	/// What it last showed.
	shown: Option<Viewing>,
}

/// Keeps the top bar's agent pill: the subagent the focused pane's omp
/// shows, while the phone shell is on (the title shows otherwise); returns
/// it.
pub fn title(app: &mut Tern) -> Option<Viewing> {
	let viewing = if phone::on(app) { viewing(app) } else { None };
	if app.phone_ui.agent.shown == viewing {
		return viewing;
	}
	if viewing.is_some() && app.phone_ui.agent.top.is_none() {
		mount(app);
	}
	let p = &app.phone_ui.agent;
	let Some(top) = p.top else {
		return viewing;
	};
	let ui = &mut app.ui;
	ui.toggle_class(top, "ph-agented", viewing.is_some());
	ui.set_attr(p.root, "hidden", viewing.is_none());
	if let Some(v) = &viewing {
		let state = if v.running {
			tr!("phone.agent.running")
		} else {
			tr!("phone.agent.idle")
		};
		ui.set_text(p.name, &v.agent);
		ui.set_text(p.state, &state);
		ui.set_text(p.model, v.model.as_deref().unwrap_or_default());
		ui.toggle_class(p.root, "run", v.running);
		let model = v.model.as_deref().map_or_default(|m| format!(", {m}"));
		ui.set_attr(
			p.root,
			"aria-label",
			tr!("phone.agent.agent_accessibility", agent = &v.agent, state = &state, model = &model,),
		);
		ui.set_attr(p.root, "title", tr!("phone.agent.agents_title", agent = &v.agent));
	}
	app.phone_ui.agent.shown.clone_from(&viewing);
	viewing
}

/// Mounts the pill right after the top bar's title.
fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let Some(top) = ui
		.query_all("#tn-ph-top")
		.ok()
		.and_then(|v| v.first().copied())
	else {
		return;
	};
	let after = ui
		.query_all("#tn-ph-top > .ph-head")
		.ok()
		.and_then(|v| v.first().copied())
		.and_then(|head| {
			let kids = ui.children(top);
			let at = kids.iter().position(|&c| c == head)?;
			kids.get(at + 1).copied()
		});
	let p = ui!(ui, top =>
		<button class="ph-agent tp-press tp-btn" aria-haspopup="dialog" hidden
			on:click={|app: &mut Tern, _| open_hub(app)}>
			<span class="pa-t"><span ref=name class="pa-nm"/><i:chev/></span>
			<span class="pa-sub">
				<i class="pa-dot" aria-hidden="true"/>
				<span ref=state class="pa-st"/>
				<span ref=model class="pa-md"/>
			</span>
		</button>
	);
	ui.insert_before(top, p.root, after);
	app.phone_ui.agent = Pill {
		top:   Some(top),
		root:  p.root,
		name:  p.name,
		state: p.state,
		model: p.model,
		shown: None,
	};
}

/// The subagent the focused pane's omp shows.
fn viewing(app: &Tern) -> Option<Viewing> {
	let id = app.session.focus_id()?;
	let surface = app
		.session
		.pane(id)?
		.term
		.as_ref()?
		.screen()
		.surfaces()
		.live()?;
	View::viewing(surface)
}

/// Runs `f` on the focused pane's live omp view; re-renders when it acted.
fn with_view(app: &mut Tern, f: impl FnOnce(&mut View, &mut Ui<Tern>) -> bool) -> bool {
	let Some(pane) = app.session.focus_id() else {
		return false;
	};
	let Tern { session, stage, ui, .. } = app;
	let Some(term) = session.pane(pane).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	let Some(view) = stage.surfaces_mut(pane).and_then(|(_, v)| v.live_mut(term)) else {
		return false;
	};
	let acted = f(view, ui);
	if acted {
		app.render();
	}
	acted
}

/// The pill's tap: omp's agent hub rises.
fn open_hub(app: &mut Tern) {
	if with_view(app, View::open_hub) {
		touch::haptic(app, Haptic::Medium);
	}
}

/// The agent group heading the ⋯ sheet's `page` (see the module docs):
/// while a subagent shows, it; on the main session, All agents while the
/// session has any.
pub fn actions(app: &mut Tern, page: NodeId) {
	if !phone::on(app) {
		return;
	}
	let Some(v) = viewing(app) else {
		if has_hub(app) {
			let group = phone_sheet::group(&mut app.ui, page, &tr!("phone.agent.agents"));
			all_agents(&mut app.ui, group);
		}
		return;
	};
	let ui = &mut app.ui;
	phone_sheet::section(ui, page, &v.agent);
	let facts = phone_sheet::group(ui, page, &tr!("phone.agent.agent_facts", agent = &v.agent));
	if let Some(task) = &v.assignment {
		ui!(ui, facts =>
			<div class="ps-row pa-assign" role="note">
				<span class="pa-by">{tr!("phone.agent.assigned_by", parent = &v.parent)}</span>
				<span class="pa-task">{task.clone()}</span>
			</div>
		);
	}
	let state = if v.running {
		tr!("phone.agent.running")
	} else {
		tr!("phone.agent.idle")
	};
	Row::new(tr!("phone.agent.status"))
		.icon(Icon::Activity)
		.value(state)
		.mount(ui, facts);
	if let Some(model) = &v.model {
		Row::new(tr!("phone.agent.model"))
			.icon(Icon::Cpu)
			.value(model.clone())
			.mount(ui, facts);
	}
	Row::new(tr!("phone.agent.spawned_by"))
		.icon(Icon::Users)
		.value(v.parent.clone())
		.mount(ui, facts);
	if let Some(cost) = &v.cost {
		Row::new(tr!("phone.agent.cost"))
			.icon(Icon::Gauge)
			.value(cost.clone())
			.mount(ui, facts);
	}
	if let Some((fill, label)) = &v.context {
		let row = Row::new(tr!("phone.agent.context"))
			.icon(Icon::Layers)
			.value(label.clone())
			.mount(ui, facts);
		let meter = ui!(ui, row => <span class="pa-meter" role="meter" aria-label={tr!("phone.agent.context")}><i/></span>);
		ui.set_attr(meter.root, "aria-valuenow", format!("{:.0}", fill * 100.0));
		if let Some(&bar) = ui.children(meter.root).first() {
			ui.style(bar)
				.text(stencil_ui::css::Property::Width, &format!("{:.1}%", fill * 100.0));
		}
		ui.toggle_class(meter.root, "warn", *fill >= 0.66);
	}
	let group = phone_sheet::group(ui, page, &tr!("phone.agent.agent_actions", agent = &v.agent));
	all_agents(ui, group);
	Row::new(tr!("phone.agent.find_in_transcript"))
		.icon(Icon::Search)
		.key("agent-find")
		.on_click(|app| {
			phone_sheet::close(app);
			Command::Find.run(app);
		})
		.mount(ui, group);
	if v.running {
		Row::new(tr!("phone.agent.stop_turn"))
			.icon(Icon::Stop)
			.key("agent-stop")
			.on_click(|app| {
				phone_sheet::close(app);
				if with_view(app, |v, _| v.interrupt()) {
					touch::haptic(app, Haptic::Rigid);
				}
			})
			.mount(ui, group);
	}
	let agent = v.agent.clone();
	Row::new(tr!("phone.agent.kill_agent_action", agent = &v.agent))
		.icon(Icon::XCircle)
		.destructive()
		.key("agent-kill")
		.on_click(move |app| kill_page(app, agent.clone()))
		.mount(ui, group);
}

/// The All agents row in `group`: omp's agent hub rises.
fn all_agents(ui: &mut Ui<Tern>, group: NodeId) {
	Row::new(tr!("phone.agent.all_agents"))
		.icon(Icon::Users)
		.chevron()
		.key("agents")
		.on_click(|app| {
			phone_sheet::close(app);
			open_hub(app);
		})
		.mount(ui, group);
}

/// Whether the focused pane's omp shows a way into its agent hub.
fn has_hub(app: &Tern) -> bool {
	let Some(pane) = app.session.focus_id() else {
		return false;
	};
	let Some(term) = app.session.pane(pane).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	app.stage
		.surfaces(pane)
		.and_then(|views| views.live(term))
		.is_some_and(View::has_hub)
}

/// Kill's confirmation, pushed in the sheet: what stops and what stays,
/// then the red Kill and Cancel.
fn kill_page(app: &mut Tern, agent: String) {
	touch::haptic(app, Haptic::Warning);
	phone_sheet::push(
		app,
		tr!("phone.agent.kill_agent_question", agent = &agent),
		move |app, page| {
			let ui = &mut app.ui;
			ui!(ui, page =>
				<p class="pa-warn">
					{tr!("phone.agent.kill_warning", agent = &agent)}
				</p>
			);
			let group = phone_sheet::group(ui, page, &tr!("phone.agent.kill"));
			let name = agent.clone();
			Row::new(tr!("phone.agent.kill_agent", agent = &agent))
				.icon(Icon::XCircle)
				.destructive()
				.key("agent-kill-confirm")
				.on_click(move |app| {
					phone_sheet::close(app);
					with_view(app, |v, _| v.kill(&name));
				})
				.mount(ui, group);
			Row::new(tr!("phone.agent.cancel"))
				.key("agent-kill-cancel")
				.on_click(|app| {
					phone_sheet::pop(app);
				})
				.mount(ui, group);
		},
	);
}
