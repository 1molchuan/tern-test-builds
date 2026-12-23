//! Per-host agent delegation controls and defaults (Settings › Hosts ›
//! Machine).
//!
//! Shared between the desktop Hosts subpage (`hosts.rs`) and the phone host
//! detail page (`host.rs`) so both platforms present identical states, menus,
//! and save feedback without parallel styling.

use std::collections::BTreeMap;

use stencil_i18n::{Arg, tr};
use stencil_kit::{
	MenuItem, Switch, SwitchAction,
	prefs::{self as kit, row, section},
};
use stencil_ui::{Document, Event, EventKind, NodeId, Tag, ui};
use tern_icons::Icon;

use super::{HostSnapshot, TernPrefsModel};
use crate::{
	session::{
		Session,
		hosts::{Host, HostId, HostState},
		orchestration::defaults::{DelegateDefaults, DelegateOptions, DelegateSupport},
	},
	view::{Tern, hosts::set_dot, menus, phone_sheet::Row as PhoneRow},
};

/// Which of the three per-agent delegation fields a dropdown edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
	Model,
	Mode,
	Effort,
}

impl Field {
	fn label(self) -> String {
		match self {
			Self::Model => tr!("prefs.hosts.delegate_model").into_owned(),
			Self::Mode => tr!("prefs.hosts.delegate_mode").into_owned(),
			Self::Effort => tr!("prefs.hosts.delegate_effort").into_owned(),
		}
	}

	fn current(self, defaults: &DelegateDefaults) -> Option<&str> {
		match self {
			Self::Model => defaults.model.as_deref(),
			Self::Mode => defaults.mode.as_deref(),
			Self::Effort => defaults.effort.as_deref(),
		}
	}

	fn choices(self, options: &DelegateOptions) -> &[(String, String)] {
		match self {
			Self::Model => &options.model,
			Self::Mode => &options.mode,
			Self::Effort => &options.effort,
		}
	}

	fn apply(self, defaults: &DelegateDefaults, value: Option<String>) -> DelegateDefaults {
		let mut next = defaults.clone();
		match self {
			Self::Model => next.model = value,
			Self::Mode => next.mode = value,
			Self::Effort => next.effort = value,
		}
		next
	}
}

/// Snapshot of one agent's delegation defaults & observed choices on a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AgentSnapshot {
	pub id:       String,
	pub name:     String,
	pub defaults: DelegateDefaults,
	pub options:  DelegateOptions,
}

/// Snapshot of one host's delegation switch, capability, agents, and save
/// state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HostDelegateSnapshot {
	pub delegates: bool,
	pub support:   DelegateSupport,
	pub count:     usize,
	pub agents:    Vec<AgentSnapshot>,
	pub rev:       u64,
	pub error:     Option<String>,
}

/// Builds a [`HostDelegateSnapshot`] for `host` from the live [`Session`].
pub(super) fn snapshot_for(session: &Session, host: &Host) -> HostDelegateSnapshot {
	let id = host.id;
	let delegates = !host.is_local() && session.host_delegates(host.address());
	let support = session.delegate_support(id);
	let count = session.delegate_count(id);
	let (rev, error) = host
		.prefs
		.as_ref()
		.map_or((0, None), |p| (p.rev, p.error.clone()));

	let mut by_id: BTreeMap<String, String> = BTreeMap::new();
	let mut order: Vec<String> = Vec::new();
	let mut push_agent = |agent_id: String, name: String| {
		if !by_id.contains_key(&agent_id) {
			order.push(agent_id.clone());
		}
		by_id.entry(agent_id).or_insert(name);
	};

	#[cfg(native)]
	for (agent_id, name) in session.available_agents(host) {
		push_agent(agent_id, name);
	}
	#[cfg(not(native))]
	if let Some(prefs) = host.prefs.as_ref() {
		for (agent_id, name) in &prefs.available_agents {
			push_agent(agent_id.clone(), name.clone());
		}
	}

	// Keep any agent that already has saved defaults visible so the user can
	// inspect or reset it even if it is not currently in available_agents.
	let saved_map = if host.is_local() {
		Some(&session.settings.agents.delegate_defaults)
	} else {
		host.prefs.as_ref().map(|p| &p.delegate_defaults)
	};
	if let Some(saved) = saved_map {
		for (agent_id, values) in saved {
			if *values != DelegateDefaults::default() {
				let label = agent_display_name(session, agent_id);
				push_agent(agent_id.clone(), label);
			}
		}
	}

	let agents = order
		.into_iter()
		.map(|agent_id| {
			let name = by_id
				.remove(&agent_id)
				.filter(|s| !s.is_empty())
				.unwrap_or_else(|| agent_id.clone());
			let defaults = session.delegate_defaults(id, &agent_id);
			let options = session.delegate_options(id, &agent_id);
			AgentSnapshot { id: agent_id, name, defaults, options }
		})
		.collect();

	HostDelegateSnapshot { delegates, support, count, agents, rev, error }
}

fn agent_display_name(session: &Session, id: &str) -> String {
	if id == "omp" {
		return String::from("omp");
	}
	#[cfg(desktop)]
	if let Some(found) = session.agents.list().iter().find(|a| a.id == id) {
		return found.name.clone();
	}
	#[cfg(not(desktop))]
	let _ = session;
	id.to_owned()
}

/// Short host-row summary shown in Settings › Hosts when `count > 0`.
pub(super) fn host_summary(count: usize) -> Option<String> {
	(count > 0).then(|| tr!("prefs.hosts.delegate_host_summary", count = Arg::display(&count)))
}

/// Resolves `value` to its human display name from `choices`, falling back to
/// an unavailable tag when `options.known` is true and the value is missing.
fn display_choice(
	value: Option<&str>,
	choices: &[(String, String)],
	known: bool,
) -> (String, bool) {
	let Some(id) = value else {
		return (tr!("prefs.hosts.delegate_default").into_owned(), false);
	};
	if let Some((_, name)) = choices.iter().find(|(cid, _)| cid == id) {
		let shown = if name.is_empty() { id } else { name.as_str() };
		return (shown.to_owned(), false);
	}
	if known {
		return (tr!("prefs.hosts.delegate_unavailable_value", value = id), true);
	}
	(id.to_owned(), false)
}

/// Concise right-side summary for an agent row: display names of customized
/// fields only, or `Default` when untouched, or `Not configurable` for `omp`.
pub(super) fn agent_summary(agent: &AgentSnapshot) -> (String, bool, bool) {
	if agent.id == "omp" {
		return (tr!("prefs.hosts.delegate_omp_short").into_owned(), false, false);
	}
	if agent.defaults == DelegateDefaults::default() {
		return (tr!("prefs.hosts.delegate_default").into_owned(), false, false);
	}
	let mut parts = Vec::new();
	let mut any_stale = false;
	for field in [Field::Model, Field::Mode, Field::Effort] {
		if let Some(val) = field.current(&agent.defaults) {
			let (label, stale) =
				display_choice(Some(val), field.choices(&agent.options), agent.options.known);
			any_stale |= stale;
			parts.push(label);
		}
	}
	(parts.join(" · "), true, any_stale)
}

fn has_stale_value(agent: &AgentSnapshot) -> bool {
	if !agent.options.known {
		return false;
	}
	[Field::Model, Field::Mode, Field::Effort]
		.into_iter()
		.any(|field| {
			field.current(&agent.defaults).is_some_and(|id| {
				!field
					.choices(&agent.options)
					.iter()
					.any(|(cid, _)| cid == id)
			})
		})
}

fn active_error(model: &TernPrefsModel, snap: &HostSnapshot, agent_id: &str) -> Option<String> {
	if let Some((hid, aid, msg)) = &model.delegate_save_error
		&& *hid == snap.id
		&& aid == agent_id
	{
		return Some(msg.clone());
	}
	if let Some((hid, aid, ticket)) = &model.delegate_save_ticket
		&& *hid == snap.id
		&& aid == agent_id
		&& snap.delegate.rev >= *ticket
	{
		return snap.delegate.error.clone();
	}
	None
}

/// Builds the desktop machine subpage (Settings › Hosts › Machine).
pub(super) fn build_desktop_page(
	doc: &mut Document,
	prefs: kit::Prefs,
	model: &mut TernPrefsModel,
	snap: &HostSnapshot,
) {
	let target = prefs.target(doc);
	let head = doc.create(Tag::Div);
	doc.append(target, head);
	let mut dot = NodeId::default();
	let where_ = if snap.local {
		crate::session::hosts::this_machine_label().into_owned()
	} else {
		snap.address.clone()
	};
	let sub_line = match (&snap.state, &snap.identity) {
		(HostState::Connected, Some(chain)) => chain.clone(),
		(state, _) => state.describe(),
	};
	ui!(patch doc, head =>
		<div class="tn-phd-head">
			<button class="btn sm quiet tn-phd-back" type="button"
				aria-label={tr!("prefs.hosts.delegate_back")}
				on:click={move |doc: &mut Document, _| super::leave_host(doc, prefs)}>
				<i:back/><span>{tr!("prefs.hosts.delegate_back")}</span>
			</button>
			<div class="tn-phd-id">
				<span ref={&mut dot} aria-hidden="true"/>
				<span class="tn-phd-name">{snap.name.clone()}</span>
				<span class="tn-phd-addr">{where_}</span>
			</div>
			<div class="tn-phd-sub">{sub_line}</div>
		</div>
	);
	set_dot(doc, dot, &snap.state);

	// Top section: remote-only outbound delegation switch (Section 7.3 & 8.2.2).
	if !snap.local {
		let sec = section(doc, prefs, &tr!("prefs.hosts.delegate_section"));
		let help = tr!("prefs.hosts.delegate_allow_help", name = snap.name.as_str());
		let ctl = row(doc, prefs, sec, &tr!("prefs.hosts.delegate_allow_title"), &help);
		super::remote::host_status(doc, ctl);
		let on = model.host_delegates(&snap.address);
		let addr = snap.address.clone();
		let title = tr!("prefs.hosts.delegate_allow_title").into_owned();
		let sw = doc.mount_component::<Switch>(ctl, Switch::default().checked(on).aria_label(title));
		doc.on_action::<SwitchAction>(sw, move |doc, SwitchAction::Changed(next)| {
			let addr = addr.clone();
			super::with_model(doc, prefs, |m| m.set_host_delegates(&addr, *next));
			let addr_sess = addr.clone();
			let next = *next;
			crate::view::defer(doc, move |app| {
				app.session.set_host_delegates(&addr_sess, next);
				super::refresh(app);
				app.render();
			});
			true
		});
	}

	// Bottom section: per-agent delegation defaults.
	let sec = section(doc, prefs, &tr!("prefs.hosts.delegate_defaults_section"));
	build_agents_list(doc, prefs, model, sec, snap, false);
}

/// Builds delegation switch + per-agent defaults sections inside the phone
/// host detail page (`host.rs`).
pub(super) fn build_phone_sections(
	doc: &mut Document,
	prefs: kit::Prefs,
	model: &mut TernPrefsModel,
	snap: &HostSnapshot,
) {
	if !snap.local {
		let rows = section(doc, prefs, &tr!("prefs.hosts.delegate_section"));
		let help = tr!("prefs.hosts.delegate_allow_help", name = snap.name.as_str());
		let on = model.host_delegates(&snap.address);
		let addr = snap.address.clone();
		PhoneRow::new(tr!("prefs.hosts.delegate_allow_title"))
			.icon(Icon::Server)
			.title(help.clone())
			.key("delegate-allow")
			.switch(on, move |doc, next| {
				let addr = addr.clone();
				super::with_model(doc, prefs, |m| m.set_host_delegates(&addr, next));
				let addr_sess = addr.clone();
				crate::view::defer(doc, move |app| {
					app.session.set_host_delegates(&addr_sess, next);
					super::refresh(app);
					app.render();
				});
			})
			.mount(doc, rows);
		let note = doc.create(Tag::Div);
		doc.append(rows, note);
		ui!(patch doc, note => <div class="pf-row tn-hdg-note">{help}</div>);
	}

	let rows = section(doc, prefs, &tr!("prefs.hosts.delegate_defaults_section"));
	build_agents_list(doc, prefs, model, rows, snap, true);
}

fn build_agents_list(
	doc: &mut Document,
	prefs: kit::Prefs,
	model: &mut TernPrefsModel,
	sec: NodeId,
	snap: &HostSnapshot,
	phone: bool,
) {
	let connected = snap.local || snap.state == HostState::Connected;
	if !connected {
		note_row(doc, sec, &tr!("prefs.hosts.delegate_offline"), "offline");
		return;
	}
	match snap.delegate.support {
		DelegateSupport::Pending => {
			if !snap.local && model.delegate_asked.insert(snap.id) {
				let host_id = snap.id;
				crate::view::defer(doc, move |app| {
					if app.session.ask_host_prefs(host_id) {
						app.render();
					}
				});
			}
			note_row(doc, sec, &tr!("prefs.hosts.delegate_loading"), "loading");
			return;
		},
		DelegateSupport::TooOld => {
			let msg = tr!("prefs.hosts.delegate_too_old", name = snap.name.as_str());
			note_row(doc, sec, &msg, "too_old");
			return;
		},
		DelegateSupport::Ready => {},
	}

	if snap.delegate.agents.is_empty() {
		let msg = tr!("prefs.hosts.delegate_no_agents", name = snap.name.as_str());
		note_row(doc, sec, &msg, "empty");
		return;
	}

	for agent in &snap.delegate.agents {
		agent_disclosure(doc, prefs, model, sec, snap, agent, phone);
	}
}

fn note_row(doc: &mut Document, sec: NodeId, text: &str, state: &'static str) {
	let el = doc.create(Tag::Div);
	doc.append(sec, el);
	ui!(patch doc, el =>
		<div class="pf-row tn-hdg-note" data-delegate-state={state}>{text}</div>
	);
	super::remote::host_status(doc, el);
}

fn agent_disclosure(
	doc: &mut Document,
	prefs: kit::Prefs,
	model: &TernPrefsModel,
	sec: NodeId,
	snap: &HostSnapshot,
	agent: &AgentSnapshot,
	phone: bool,
) {
	let expanded = model
		.expanded_agent
		.as_ref()
		.is_some_and(|(hid, aid)| *hid == snap.id && aid == &agent.id);
	let (summary, customized, stale) = agent_summary(agent);
	let host_id = snap.id;
	let agent_id = agent.id.clone();

	let item = doc.create(Tag::Div);
	doc.append(sec, item);
	let mut head = NodeId::default();
	let mut body = NodeId::default();
	ui!(patch doc, item =>
		<div class="tn-hdg-item" class:open={expanded} data-delegate-agent={agent.id.as_str()}>
			<button ref={&mut head} class="tn-hdg-head" type="button"
				aria-expanded={if expanded { "true" } else { "false" }}
				on:click={move |doc: &mut Document, _| {
					let aid = agent_id.clone();
					super::with_model(doc, prefs, |m| {
						let same = m
							.expanded_agent
							.as_ref()
							.is_some_and(|(h, a)| *h == host_id && *a == aid);
						m.expanded_agent = if same { None } else { Some((host_id, aid)) };
					});
					kit::refresh(doc, prefs);
					crate::view::defer(doc, Tern::render);
				}}>
				<span class="tn-hdg-nm">{agent.name.clone()}</span>
				<span class="tn-hdg-sum" class:custom={customized} class:stale={stale}>{summary}</span>
				<span class="tn-hdg-chev" aria-hidden="true">
					if expanded { <i:chev/> } else { <i:chev-r/> }
				</span>
			</button>
			if expanded {
				<div ref={&mut body} class="tn-hdg-body"/>
			}
		</div>
	);
	let _ = head;
	if !expanded {
		return;
	}

	if agent.id == "omp" {
		let el = doc.create(Tag::Div);
		doc.append(body, el);
		ui!(patch doc, el =>
			<div class="tn-hdg-msg" data-delegate-agent-state="omp">{tr!("prefs.hosts.delegate_omp_note")}</div>
		);
		return;
	}

	if !agent.options.known {
		let msg = tr!(
			"prefs.hosts.delegate_not_started",
			agent = agent.name.as_str(),
			host = snap.name.as_str()
		);
		let el = doc.create(Tag::Div);
		doc.append(body, el);
		ui!(patch doc, el =>
			<div class="tn-hdg-msg" data-delegate-agent-state="unknown">{msg}</div>
		);
		if let Some(err) = active_error(model, snap, &agent.id) {
			let e = doc.create(Tag::Div);
			doc.append(body, e);
			ui!(patch doc, e => <div class="tn-hdg-err" data-delegate-error="true">{err}</div>);
		}
		if agent.defaults != DelegateDefaults::default() {
			reset_footer(doc, prefs, body, snap.id, &agent.id);
		}
		return;
	}

	for field in [Field::Model, Field::Mode, Field::Effort] {
		dropdown_field(doc, prefs, body, snap.id, agent, field, phone);
	}

	if has_stale_value(agent) {
		let warn = doc.create(Tag::Div);
		doc.append(body, warn);
		ui!(patch doc, warn =>
			<div class="tn-hdg-warn" data-delegate-stale="true">{tr!("prefs.hosts.delegate_unavailable_note")}</div>
		);
	}

	if let Some(err) = active_error(model, snap, &agent.id) {
		let e = doc.create(Tag::Div);
		doc.append(body, e);
		ui!(patch doc, e => <div class="tn-hdg-err" data-delegate-error="true">{err}</div>);
	}

	if agent.defaults != DelegateDefaults::default() {
		reset_footer(doc, prefs, body, snap.id, &agent.id);
	}
}

fn dropdown_field(
	doc: &mut Document,
	prefs: kit::Prefs,
	body: NodeId,
	host_id: HostId,
	agent: &AgentSnapshot,
	field: Field,
	phone: bool,
) {
	let label = field.label();
	let current = field.current(&agent.defaults).map(str::to_owned);
	let choices: Vec<(String, String)> = field.choices(&agent.options).to_vec();
	let (shown, stale) = display_choice(current.as_deref(), &choices, agent.options.known);
	let disabled = choices.is_empty() && current.is_none();

	let field_key = match field {
		Field::Model => "model",
		Field::Mode => "mode",
		Field::Effort => "effort",
	};
	let row_el = doc.create(Tag::Div);
	doc.append(body, row_el);
	let mut btn = NodeId::default();
	let btn_class = if phone {
		"btn pf-pick tn-hdg-pick"
	} else {
		"btn sm pf-pick tn-hdg-pick"
	};
	ui!(patch doc, row_el =>
		<div class="tn-hdg-field" data-delegate-field={field_key}>
			<span class="tn-hdg-flbl">{label.clone()}</span>
			<button ref={&mut btn} class={btn_class} class:stale={stale} type="button"
				disabled={disabled} aria-label={label} aria-haspopup="menu">
				<span class="v">{shown}</span><i:chev/>
			</button>
		</div>
	);
	if disabled {
		return;
	}
	let defaults = agent.defaults.clone();
	let agent_id = agent.id.clone();
	doc.on(btn, EventKind::Click, move |doc: &mut Document, ev: &mut Event| {
		let anchor = ev.current;
		let mut items = Vec::new();
		let def_defaults = field.apply(&defaults, None);
		let def_aid = agent_id.clone();
		let def_item = MenuItem::new(tr!("prefs.hosts.delegate_default"));
		let def_item = if current.is_none() {
			def_item.lead(Icon::Check)
		} else {
			def_item
		};
		items.push(def_item.on_click(move |doc: &mut Document| {
			save_value(doc, prefs, host_id, def_aid.clone(), def_defaults.clone());
		}));
		if !choices.is_empty() {
			items.push(MenuItem::separator());
		}
		for (cid, cname) in &choices {
			let label = if cname.is_empty() {
				cid.clone()
			} else {
				cname.clone()
			};
			let item = MenuItem::new(label);
			let item = if current.as_deref() == Some(cid.as_str()) {
				item.lead(Icon::Check)
			} else {
				item
			};
			let next = field.apply(&defaults, Some(cid.clone()));
			let aid = agent_id.clone();
			items.push(item.on_click(move |doc: &mut Document| {
				save_value(doc, prefs, host_id, aid.clone(), next.clone());
			}));
		}
		crate::view::defer(doc, move |app| {
			menus::toggle_below(app, anchor, items);
		});
	});
}

fn reset_footer(
	doc: &mut Document,
	prefs: kit::Prefs,
	body: NodeId,
	host_id: HostId,
	agent_id: &str,
) {
	let aid = agent_id.to_owned();
	let foot = doc.create(Tag::Div);
	doc.append(body, foot);
	ui!(patch doc, foot =>
		<div class="tn-hdg-foot">
			<button class="btn sm quiet" type="button" data-delegate-reset="true"
				on:click={move |doc: &mut Document, _| {
					let aid = aid.clone();
					reset_value(doc, prefs, host_id, aid);
				}}>{tr!("prefs.hosts.delegate_reset")}</button>
		</div>
	);
}

fn save_value(
	doc: &mut Document,
	prefs: kit::Prefs,
	host_id: HostId,
	agent_id: String,
	values: DelegateDefaults,
) {
	super::with_model(doc, prefs, |m| {
		m.delegate_save_error = None;
		m.delegate_save_ticket = None;
	});
	crate::view::defer(doc, move |app| {
		let res = app
			.session
			.save_delegate_defaults(host_id, &agent_id, values);
		apply_save_result(app, host_id, agent_id, res);
	});
}

fn reset_value(doc: &mut Document, prefs: kit::Prefs, host_id: HostId, agent_id: String) {
	super::with_model(doc, prefs, |m| {
		m.delegate_save_error = None;
		m.delegate_save_ticket = None;
	});
	crate::view::defer(doc, move |app| {
		let res = app.session.reset_delegate_defaults(host_id, &agent_id);
		apply_save_result(app, host_id, agent_id, res);
	});
}

fn apply_save_result(
	app: &mut Tern,
	host_id: HostId,
	agent_id: String,
	result: Result<Option<u64>, String>,
) {
	{
		let mut m = app.prefs.model.borrow_mut();
		match result {
			Ok(None) => {
				m.delegate_save_error = None;
				m.delegate_save_ticket = None;
			},
			Ok(Some(ticket)) => {
				m.delegate_save_error = None;
				m.delegate_save_ticket = Some((host_id, agent_id, ticket));
			},
			Err(err) => {
				m.delegate_save_ticket = None;
				m.delegate_save_error = Some((host_id, agent_id, err));
			},
		}
	}
	super::refresh(app);
	app.render();
}

#[cfg(all(test, desktop))]
mod tests {
	use std::path::PathBuf;

	use serde_json::json;

	use super::*;
	use crate::{
		daemon::wire::{HOST_SETTINGS_LEVEL, VERSION},
		session::hosts::LOCAL,
		settings::Settings,
		view::{phone, prefs},
	};

	fn app_with_session(s: Session) -> Tern {
		let mut app = Tern::new(s);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app
	}

	fn click_node(app: &mut Tern, selector: &str) {
		app.ui.update(app.ui.now + 16.0);
		let node = app
			.ui
			.query_all(selector)
			.unwrap_or_else(|e| panic!("selector {selector}: {e}"))
			.into_iter()
			.next()
			.unwrap_or_else(|| panic!("no element matching {selector}"));
		assert!(app.ui.click(node), "click failed on {selector}");
		app.drain_deferred();
		app.render();
	}

	fn text(app: &Tern, selector: &str) -> String {
		app.ui
			.query_all(selector)
			.unwrap()
			.into_iter()
			.map(|n| app.ui.text_content(n))
			.collect::<Vec<_>>()
			.join("\n")
	}

	#[test]
	fn host_list_navigation_delegation_switch_accordion_display_names_and_all_states() {
		let mut s = Session::new(Settings::default(), PathBuf::from("/tmp/prefs-test"), true);

		// 1. Connected modern host with 4 agents (customized, default,
		//    never-started, omp)
		let devbox = s.stage_host("me@devbox").unwrap();
		let _sent_devbox = s.test_attach_recording_client(devbox, VERSION);
		s.set_host_state(devbox, HostState::Connected);
		let devbox_payload = json!({
			"available_agents": [
				["claude", "Claude Code"],
				["codex", "Codex"],
				["gemini", "Gemini CLI"],
				["omp", "omp"]
			],
			"agents": {
				"delegate_defaults": {
					"claude": {"model": "claude-sonnet-4", "mode": "ask", "effort": "high"}
				}
			},
			"delegate_options": {
				"claude": {
					"known": true,
					"model": [["claude-sonnet-4", "Claude Sonnet 4"], ["claude-opus-4", "Claude Opus 4"]],
					"mode": [["ask", "Ask before edits"], ["auto", "Auto-approve"]],
					"effort": [["medium", "Medium"], ["high", "High"]]
				},
				"codex": {
					"known": true,
					"model": [["gpt-5.3-codex", "GPT-5.3 Codex"]],
					"mode": [["safe", "Read-only"]],
					"effort": [["high", "High"]]
				},
				"gemini": {
					"known": false,
					"model": [],
					"mode": [],
					"effort": []
				}
			}
		});
		s.test_hear_host_prefs(devbox, &devbox_payload.to_string(), String::new());

		// 2. Loading (Pending) connected host
		let loading_host = s.stage_host("me@loading-box").unwrap();
		let _sent_load = s.test_attach_recording_client(loading_host, VERSION);
		s.set_host_state(loading_host, HostState::Connected);

		// 3. Offline host
		let offline_host = s.stage_host("me@offline-box").unwrap();
		s.set_host_state(offline_host, HostState::Reconnecting {
			attempt: 2,
			error:   "timed out".into(),
		});

		// 4. Too-old host
		let old_host = s.stage_host("me@old-box").unwrap();
		let _sent_old = s.test_attach_recording_client(old_host, HOST_SETTINGS_LEVEL - 1);
		s.set_host_state(old_host, HostState::Connected);

		// 5. Stale/unavailable saved value host
		let stale_host = s.stage_host("me@stale-box").unwrap();
		let _sent_stale = s.test_attach_recording_client(stale_host, VERSION);
		s.set_host_state(stale_host, HostState::Connected);
		let stale_payload = json!({
			"available_agents": [["codex", "Codex"]],
			"agents": {
				"delegate_defaults": {
					"codex": {"model": "retired-model-id"}
				}
			},
			"delegate_options": {
				"codex": {
					"known": true,
					"model": [["gpt-5.3-codex", "GPT-5.3 Codex"]],
					"mode": [],
					"effort": []
				}
			}
		});
		s.test_hear_host_prefs(stale_host, &stale_payload.to_string(), String::new());

		let mut app = app_with_session(s);
		prefs::open(&mut app, Some(prefs::Page::Hosts));
		app.render();

		// Host list shows concise summary only for hosts with customized
		// defaults.
		let devbox_row_sel = format!(".tn-ph[data-host-id='{devbox}']");
		assert!(text(&app, &devbox_row_sel).contains("1 customized"));
		let loading_row_sel = format!(".tn-ph[data-host-id='{loading_host}']");
		assert!(!text(&app, &loading_row_sel).contains("customized"));

		// Enter local host: no outbound delegation switch on local machine!
		let local_row_sel = format!(".tn-ph[data-host-id='{LOCAL}']");
		click_node(&mut app, &local_row_sel);
		assert!(app.ui.query_all(".tn-phd-back").unwrap().len() == 1);
		assert!(
			!text(&app, ".pf-doc").contains(tr!("prefs.hosts.delegate_allow_title").as_ref()),
			"local machine omits outbound delegation switch"
		);

		// Escape returns to Hosts list.
		assert!(prefs::escape(&mut app));
		assert!(app.ui.query_all(".tn-phd-back").unwrap().is_empty());

		// Enter devbox: remote delegation switch present with machine name in
		// description.
		click_node(&mut app, &devbox_row_sel);
		let doc_text = text(&app, ".pf-doc");
		assert!(doc_text.contains(tr!("prefs.hosts.delegate_allow_title").as_ref()));
		assert!(doc_text.contains("devbox"));
		assert!(!app.session.host_delegates("me@devbox"));
		click_node(&mut app, ".pf-doc [role='switch']");
		assert!(app.session.host_delegates("me@devbox"));

		// Agent summaries show display names (never raw ids) only when
		// customized; untouched shows Default.
		let claude_sum = text(&app, ".tn-hdg-item[data-delegate-agent='claude'] .tn-hdg-sum");
		assert!(claude_sum.contains("Claude Sonnet 4"));
		assert!(claude_sum.contains("Ask before edits"));
		assert!(claude_sum.contains("High"));
		assert!(!claude_sum.contains("claude-sonnet-4"));
		assert_eq!(
			text(&app, ".tn-hdg-item[data-delegate-agent='codex'] .tn-hdg-sum"),
			tr!("prefs.hosts.delegate_default")
		);

		// Single-expanded accordion: expand claude, then expand gemini -> claude
		// collapses.
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='claude'] .tn-hdg-head");
		assert_eq!(app.ui.query_all(".tn-hdg-item.open").unwrap().len(), 1);
		assert!(
			text(&app, ".tn-hdg-item[data-delegate-agent='claude'] .tn-hdg-body")
				.contains("Claude Sonnet 4")
		);

		// Never-started agent shows concise unknown-options note.
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='gemini'] .tn-hdg-head");
		assert_eq!(app.ui.query_all(".tn-hdg-item.open").unwrap().len(), 1);
		assert!(
			!app
				.ui
				.query_all("[data-delegate-agent-state='unknown']")
				.unwrap()
				.is_empty()
		);

		// omp shows not-configurable note, no dropdowns.
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='omp'] .tn-hdg-head");
		assert_eq!(app.ui.query_all(".tn-hdg-item.open").unwrap().len(), 1);
		assert!(
			!app
				.ui
				.query_all("[data-delegate-agent-state='omp']")
				.unwrap()
				.is_empty()
		);
		assert!(
			app.ui
				.query_all(".tn-hdg-item.open .tn-hdg-pick")
				.unwrap()
				.is_empty()
		);

		// Remote save failure via ticket + HostPrefs.error renders concisely.
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='claude'] .tn-hdg-head");
		click_node(&mut app, "[data-delegate-reset='true']");
		app.session.test_hear_host_prefs(
			devbox,
			&devbox_payload.to_string(),
			"Read-only settings file".into(),
		);
		app.render();
		assert!(text(&app, "[data-delegate-error='true']").contains("Read-only settings file"));

		// Back button returns to Hosts list.
		click_node(&mut app, ".tn-phd-back");
		assert!(app.ui.query_all(".tn-phd-back").unwrap().is_empty());

		// Loading (Pending) host state.
		click_node(&mut app, &loading_row_sel);
		assert!(
			!app
				.ui
				.query_all("[data-delegate-state='loading']")
				.unwrap()
				.is_empty()
		);
		click_node(&mut app, ".tn-phd-back");

		// Offline host state.
		click_node(&mut app, &format!(".tn-ph[data-host-id='{offline_host}']"));
		assert!(
			!app
				.ui
				.query_all("[data-delegate-state='offline']")
				.unwrap()
				.is_empty()
		);
		click_node(&mut app, ".tn-phd-back");

		// Too-old host state.
		click_node(&mut app, &format!(".tn-ph[data-host-id='{old_host}']"));
		assert!(
			!app
				.ui
				.query_all("[data-delegate-state='too_old']")
				.unwrap()
				.is_empty()
		);
		click_node(&mut app, ".tn-phd-back");

		// Unavailable/stale saved value state + Reset button present.
		click_node(&mut app, &format!(".tn-ph[data-host-id='{stale_host}']"));
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='codex'] .tn-hdg-head");
		assert!(
			!app
				.ui
				.query_all("[data-delegate-stale='true']")
				.unwrap()
				.is_empty()
		);
		assert!(
			text(&app, ".tn-hdg-field[data-delegate-field='model'] .tn-hdg-pick")
				.contains("unavailable")
		);
		assert!(
			!app
				.ui
				.query_all("[data-delegate-reset='true']")
				.unwrap()
				.is_empty()
		);

		// Phone shell also pushes into host detail page with delegation controls.
		app.ui.set_viewport(390.0, 844.0, 2.0);
		let _ = phone::Script::Phone(None).run(&mut app).unwrap();
		prefs::open_host(&mut app, devbox);
		app.render();
		assert!(
			!app
				.ui
				.query_all(".tn-hdg-item[data-delegate-agent='claude']")
				.unwrap()
				.is_empty()
		);
	}
}
