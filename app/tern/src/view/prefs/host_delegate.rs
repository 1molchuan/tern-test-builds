//! Per-host agent delegation controls and defaults (Settings › Hosts ›
//! Machine).
//!
//! Shared between the desktop Hosts subpage (`hosts.rs`) and the phone host
//! detail page (`host.rs`) so both platforms present identical states, menus,
//! and save feedback without parallel styling.

use std::collections::BTreeMap;

use stencil_i18n::tr;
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
	view::{Tern, hosts::set_dot, menus},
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

	/// What the field says unless the user chose: the agent starts in the mode
	/// that decides by itself what is safe, where it has one.
	fn unset(self, options: &DelegateOptions) -> String {
		let auto = options.auto.as_deref().filter(|_| self == Self::Mode);
		let mode = auto.and_then(|auto| options.mode.iter().find(|(id, _)| id == auto));
		match mode {
			Some((id, name)) => {
				let name = if name.is_empty() { id } else { name };
				tr!("prefs.hosts.delegate_default_mode", mode = name)
			},
			None => tr!("prefs.hosts.delegate_default").into_owned(),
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
	(count > 0).then(|| tr!("prefs.hosts.delegate_host_summary", count = count))
}

/// Resolves `value` to its human display name from `choices`, falling back to
/// an unavailable tag when `options.known` is true and the value is missing.
fn display_choice(id: &str, choices: &[(String, String)], known: bool) -> (String, bool) {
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
				display_choice(val, field.choices(&agent.options), agent.options.known);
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
	model: &TernPrefsModel,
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
		build_delegation_switch(doc, prefs, model, snap);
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
	model: &TernPrefsModel,
	snap: &HostSnapshot,
) {
	if !snap.local {
		build_delegation_switch(doc, prefs, model, snap);
	}

	let rows = section(doc, prefs, &tr!("prefs.hosts.delegate_defaults_section"));
	build_agents_list(doc, prefs, model, rows, snap, true);
}

fn build_delegation_switch(
	doc: &mut Document,
	prefs: kit::Prefs,
	model: &TernPrefsModel,
	snap: &HostSnapshot,
) {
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
		let next = *next;
		crate::view::defer(doc, move |app| {
			app.session.set_host_delegates(&addr, next);
			super::refresh(app);
			app.render();
		});
		true
	});
}

fn build_agents_list(
	doc: &mut Document,
	prefs: kit::Prefs,
	model: &TernPrefsModel,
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
			if !snap.local {
				let host_id = snap.id;
				crate::view::defer(doc, move |app| {
					if app.session.refresh_remote_agents(host_id) {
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
	let mut body = NodeId::default();
	ui!(patch doc, item =>
		<div class="tn-hdg-item" class:open={expanded} data-delegate-agent={agent.id.as_str()}>
			<button class="tn-hdg-head" type="button"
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
	let unset = field.unset(&agent.options);
	let (shown, stale) = current.as_deref().map_or_else(
		|| (unset.clone(), false),
		|id| display_choice(id, &choices, agent.options.known),
	);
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
	let agent_id = agent.id.clone();
	doc.on(btn, EventKind::Click, move |doc: &mut Document, ev: &mut Event| {
		let anchor = ev.current;
		let mut items = Vec::new();
		let def_aid = agent_id.clone();
		let def_item = MenuItem::new(unset.clone());
		let def_item = if current.is_none() {
			def_item.lead(Icon::Check)
		} else {
			def_item
		};
		items.push(def_item.on_click(move |doc: &mut Document| {
			save_field(doc, prefs, host_id, def_aid.clone(), field, None);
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
			let picked = cid.clone();
			let aid = agent_id.clone();
			items.push(item.on_click(move |doc: &mut Document| {
				save_field(doc, prefs, host_id, aid.clone(), field, Some(picked.clone()));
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

fn save_field(
	doc: &mut Document,
	prefs: kit::Prefs,
	host_id: HostId,
	agent_id: String,
	field: Field,
	value: Option<String>,
) {
	super::with_model(doc, prefs, |m| {
		m.delegate_save_error = None;
		m.delegate_save_ticket = None;
	});
	crate::view::defer(doc, move |app| {
		let current = app.session.delegate_defaults(host_id, &agent_id);
		let values = field.apply(&current, value);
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
	use std::{path::PathBuf, sync::Arc};

	use parking_lot::Mutex;
	use serde_json::{Value, json};

	use super::*;
	use crate::{
		daemon::wire::{HOST_SETTINGS_LEVEL, Request, VERSION},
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

	fn click_menu_item(app: &mut Tern, label: &str) {
		app.ui.update(app.ui.now + 16.0);
		let node = app
			.ui
			.query_all("[role='menuitem']")
			.unwrap()
			.into_iter()
			.find(|&n| app.ui.text_content(n).contains(label))
			.unwrap_or_else(|| panic!("no menuitem containing {label:?}"));
		assert!(app.ui.click(node), "click failed on menuitem {label:?}");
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

	fn devbox_payload() -> Value {
		json!({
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
		})
	}

	fn session_with_devbox() -> (Session, HostId, Arc<Mutex<Vec<Request>>>) {
		let mut s = Session::new(Settings::default(), PathBuf::from("/tmp/prefs-test"), true);
		let devbox = s.stage_host("me@devbox").unwrap();
		let sent = s.test_attach_recording_client(devbox, VERSION);
		s.set_host_state(devbox, HostState::Connected);
		s.test_hear_host_prefs(devbox, &devbox_payload().to_string(), String::new());
		(s, devbox, sent)
	}

	fn host_settings_requests(sent: &Arc<Mutex<Vec<Request>>>) -> Vec<Option<String>> {
		sent
			.lock()
			.iter()
			.filter_map(|req| match req {
				Request::HostSettings { patch } => Some(patch.clone()),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn navigation_back_and_escape() {
		let (mut s, devbox, _sent) = session_with_devbox();
		let other = s.stage_host("me@idle-box").unwrap();
		let _sent_other = s.test_attach_recording_client(other, VERSION);
		s.set_host_state(other, HostState::Connected);

		let mut app = app_with_session(s);
		prefs::open(&mut app, Some(prefs::Page::Hosts));
		app.render();

		// Host list shows concise summary only for hosts with customized
		// defaults.
		let devbox_sel = format!(".tn-ph[data-host-id='{devbox}']");
		assert!(text(&app, &devbox_sel).contains("1 agent customized"));
		assert!(!text(&app, &format!(".tn-ph[data-host-id='{other}']")).contains("customized"));

		// Enter local host and return via Escape.
		click_node(&mut app, &format!(".tn-ph[data-host-id='{LOCAL}']"));
		assert_eq!(app.ui.query_all(".tn-phd-back").unwrap().len(), 1);
		assert!(prefs::escape(&mut app));
		assert!(app.ui.query_all(".tn-phd-back").unwrap().is_empty());

		// Enter remote host and return via quiet Back button.
		click_node(&mut app, &devbox_sel);
		assert_eq!(app.ui.query_all(".tn-phd-back").unwrap().len(), 1);
		click_node(&mut app, ".tn-phd-back");
		assert!(app.ui.query_all(".tn-phd-back").unwrap().is_empty());
	}

	#[test]
	fn searching_from_host_page_shows_list_and_clicking_host_clears_search() {
		let (s, devbox, _sent) = session_with_devbox();
		let mut app = app_with_session(s);
		prefs::open_host(&mut app, devbox);
		app.render();
		assert_eq!(app.ui.query_all(".tn-phd-back").unwrap().len(), 1);

		// Typing a search query while inside a machine subpage must show the
		// visible host list / Add a host in results, never embed the machine
		// subpage.
		kit::set_query(&mut app.ui, app.prefs.kit, "Connected");
		app.drain_deferred();
		app.render();
		assert!(
			app.ui.query_all(".tn-phd-back").unwrap().is_empty(),
			"search results must not embed the machine subpage"
		);
		let devbox_sel = format!(".tn-ph[data-host-id='{devbox}']");
		let row = app
			.ui
			.query_all(&devbox_sel)
			.unwrap()
			.into_iter()
			.next()
			.expect("host list row is searchable while model.host is set");
		assert!(
			app.ui.closest(row, "[hidden]").is_none(),
			"matched host row is visible in search results"
		);

		// Clicking a machine row from search clears the search and opens that
		// machine's subpage inside Hosts.
		click_node(&mut app, &devbox_sel);
		assert_eq!(app.prefs.kit.query(&app.ui), "");
		assert_eq!(app.prefs.kit.page::<prefs::Page>(&app.ui), Some(prefs::Page::Hosts));
		assert_eq!(app.ui.query_all(".tn-phd-back").unwrap().len(), 1);

		// Add a host is also searchable when model.host is set.
		kit::set_query(&mut app.ui, app.prefs.kit, "Add a host");
		app.drain_deferred();
		app.render();
		assert!(app.ui.query_all(".tn-phd-back").unwrap().is_empty());
		assert!(text(&app, ".pf-doc").contains(tr!("prefs.hosts.add_a_host").as_ref()));

		// Phone: searching from a host detail page also renders the host list
		// instead of embedding the host detail page.
		app.ui.set_viewport(390.0, 844.0, 2.0);
		let _ = phone::Script::Phone(None).run(&mut app).unwrap();
		prefs::open_host(&mut app, devbox);
		app.render();
		assert!(!app.ui.query_all(".tn-hdg-item").unwrap().is_empty());
		kit::set_query(&mut app.ui, app.prefs.kit, "Remote hosts");
		app.drain_deferred();
		app.render();
		assert!(
			app.ui.query_all(".tn-hdg-item").unwrap().is_empty(),
			"phone search results must not embed the host detail page"
		);
		let phone_row = format!(".tn-hr[data-host-id='{devbox}']");
		let prow = app
			.ui
			.query_all(&phone_row)
			.unwrap()
			.into_iter()
			.next()
			.expect("phone host row present in search results");
		assert!(app.ui.closest(prow, "[hidden]").is_none());
		click_node(&mut app, &phone_row);
		assert_eq!(app.prefs.kit.query(&app.ui), "");
		assert!(!app.ui.query_all(".tn-hdg-item").unwrap().is_empty());
	}

	#[test]
	fn remote_delegation_switch_omitted_on_local_and_toggles_on_remote() {
		let (s, devbox, _sent) = session_with_devbox();
		let mut app = app_with_session(s);
		prefs::open_host(&mut app, LOCAL);
		app.render();
		assert!(
			!text(&app, ".pf-doc").contains(tr!("prefs.hosts.delegate_allow_title").as_ref()),
			"local machine omits outbound delegation switch"
		);

		prefs::open_host(&mut app, devbox);
		app.render();
		let doc_text = text(&app, ".pf-doc");
		assert!(doc_text.contains(tr!("prefs.hosts.delegate_allow_title").as_ref()));
		assert!(doc_text.contains("devbox"));
		assert!(!app.session.host_delegates("me@devbox"));
		click_node(&mut app, ".pf-doc [role='switch']");
		assert!(app.session.host_delegates("me@devbox"));
	}

	#[test]
	fn a_mode_nobody_chose_is_named_as_the_one_it_starts_in() {
		let default = tr!("prefs.hosts.delegate_default").into_owned();
		let mut options = DelegateOptions {
			known: true,
			mode: vec![("ask".into(), "Ask".into()), ("auto".into(), "Auto".into())],
			..DelegateOptions::default()
		};
		assert_eq!(Field::Mode.unset(&options), default, "none decides by itself");
		options.auto = Some("auto".into());
		let named = tr!("prefs.hosts.delegate_default_mode", mode = "Auto");
		assert_eq!(Field::Mode.unset(&options), named);
		assert_eq!(Field::Effort.unset(&options), default);
	}

	#[test]
	fn accordion_single_expansion_and_display_name_summaries() {
		let (s, devbox, _sent) = session_with_devbox();
		let mut app = app_with_session(s);
		prefs::open_host(&mut app, devbox);
		app.render();

		// Customized agent displays human names (never raw IDs); untouched
		// agent displays Default.
		let claude_sum = text(&app, ".tn-hdg-item[data-delegate-agent='claude'] .tn-hdg-sum");
		assert!(claude_sum.contains("Claude Sonnet 4"));
		assert!(claude_sum.contains("Ask before edits"));
		assert!(claude_sum.contains("High"));
		assert!(!claude_sum.contains("claude-sonnet-4"));
		assert_eq!(
			text(&app, ".tn-hdg-item[data-delegate-agent='codex'] .tn-hdg-sum"),
			tr!("prefs.hosts.delegate_default")
		);

		// Expanding a second agent collapses the first.
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='claude'] .tn-hdg-head");
		assert_eq!(app.ui.query_all(".tn-hdg-item.open").unwrap().len(), 1);
		assert!(
			text(&app, ".tn-hdg-item[data-delegate-agent='claude'] .tn-hdg-body")
				.contains("Claude Sonnet 4")
		);
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='codex'] .tn-hdg-head");
		assert_eq!(app.ui.query_all(".tn-hdg-item.open").unwrap().len(), 1);
		assert!(
			app.ui
				.query_all(".tn-hdg-item[data-delegate-agent='claude'].open")
				.unwrap()
				.is_empty()
		);
	}

	#[test]
	fn unavailable_states_cover_loading_offline_too_old_unknown_omp_and_stale() {
		let (mut s, devbox, _sent) = session_with_devbox();

		let loading_host = s.stage_host("me@loading-box").unwrap();
		let _sent_load = s.test_attach_recording_client(loading_host, VERSION);
		s.set_host_state(loading_host, HostState::Connected);

		let offline_host = s.stage_host("me@offline-box").unwrap();
		s.set_host_state(offline_host, HostState::Reconnecting {
			attempt: 2,
			error:   "timed out".into(),
		});

		let old_host = s.stage_host("me@old-box").unwrap();
		let _sent_old = s.test_attach_recording_client(old_host, HOST_SETTINGS_LEVEL - 1);
		s.set_host_state(old_host, HostState::Connected);

		let stale_host = s.stage_host("me@stale-box").unwrap();
		let _sent_stale = s.test_attach_recording_client(stale_host, VERSION);
		s.set_host_state(stale_host, HostState::Connected);
		let stale_payload = json!({
			"available_agents": [["codex", "Codex"]],
			"agents": { "delegate_defaults": { "codex": {"model": "retired-model-id"} } },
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

		// Unknown options (!known) & omp not configurable on devbox.
		prefs::open_host(&mut app, devbox);
		app.render();
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='gemini'] .tn-hdg-head");
		assert!(
			!app
				.ui
				.query_all("[data-delegate-agent-state='unknown']")
				.unwrap()
				.is_empty()
		);
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='omp'] .tn-hdg-head");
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

		// Loading (Pending).
		prefs::open_host(&mut app, loading_host);
		app.render();
		assert!(
			!app
				.ui
				.query_all("[data-delegate-state='loading']")
				.unwrap()
				.is_empty()
		);

		// Offline.
		prefs::open_host(&mut app, offline_host);
		app.render();
		assert!(
			!app
				.ui
				.query_all("[data-delegate-state='offline']")
				.unwrap()
				.is_empty()
		);

		// Too old.
		prefs::open_host(&mut app, old_host);
		app.render();
		assert!(
			!app
				.ui
				.query_all("[data-delegate-state='too_old']")
				.unwrap()
				.is_empty()
		);

		// Stale / unavailable saved value + Reset button.
		prefs::open_host(&mut app, stale_host);
		app.render();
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
	}

	#[test]
	fn reentering_host_refreshes_remote_agents_and_shows_dropdowns_once_known() {
		let mut s = Session::new(Settings::default(), PathBuf::from("/tmp/prefs-test"), true);
		let host = s.stage_host("me@devbox").unwrap();
		let sent = s.test_attach_recording_client(host, VERSION);
		s.set_host_state(host, HostState::Connected);

		let unknown_payload = json!({
			"available_agents": [["gemini", "Gemini CLI"]],
			"agents": { "delegate_defaults": {} },
			"delegate_options": {
				"gemini": { "known": false, "model": [], "mode": [], "effort": [] }
			}
		});
		let known_payload = json!({
			"available_agents": [["gemini", "Gemini CLI"]],
			"agents": { "delegate_defaults": {} },
			"delegate_options": {
				"gemini": {
					"known": true,
					"model": [["gemini-2.5-pro", "Gemini 2.5 Pro"]],
					"mode": [["plan", "Plan"]],
					"effort": []
				}
			}
		});

		let mut app = app_with_session(s);
		prefs::open(&mut app, Some(prefs::Page::Hosts));
		app.render();

		// First entry sends initial host-settings request; daemon replies
		// known=false.
		let row_sel = format!(".tn-ph[data-host-id='{host}']");
		click_node(&mut app, &row_sel);
		assert_eq!(host_settings_requests(&sent).len(), 1);
		app.session
			.test_hear_host_prefs(host, &unknown_payload.to_string(), String::new());
		app.render();

		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='gemini'] .tn-hdg-head");
		assert!(
			!app
				.ui
				.query_all("[data-delegate-agent-state='unknown']")
				.unwrap()
				.is_empty()
		);

		// Leave and re-enter: refresh_remote_agents sends a second request!
		click_node(&mut app, ".tn-phd-back");
		click_node(&mut app, &row_sel);
		assert_eq!(
			host_settings_requests(&sent).len(),
			2,
			"re-entering host refreshes remote agents/options"
		);

		// Once daemon replies with known=true, expanding gemini renders
		// dropdown pickers instead of the unknown-options note.
		app.session
			.test_hear_host_prefs(host, &known_payload.to_string(), String::new());
		app.render();
		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='gemini'] .tn-hdg-head");
		assert!(
			app.ui
				.query_all("[data-delegate-agent-state='unknown']")
				.unwrap()
				.is_empty()
		);
		assert_eq!(
			app.ui
				.query_all(".tn-hdg-item.open .tn-hdg-pick")
				.unwrap()
				.len(),
			3
		);
	}

	#[test]
	fn rapid_remote_edits_before_reply_keep_both_fields_and_error_reverts_ui() {
		let (s, devbox, sent) = session_with_devbox();
		let mut app = app_with_session(s);
		prefs::open_host(&mut app, devbox);
		app.render();
		// Clear the refresh request sent by open_host (reply to it so no
		// AgentsOnly request is sitting ahead of our save replies).
		app.session
			.test_hear_host_prefs(devbox, &devbox_payload().to_string(), String::new());
		sent.lock().clear();
		app.render();

		click_node(&mut app, ".tn-hdg-item[data-delegate-agent='claude'] .tn-hdg-head");

		// 1st edit: change Model to "Claude Opus 4" (no daemon reply yet).
		click_node(&mut app, ".tn-hdg-field[data-delegate-field='model'] .tn-hdg-pick");
		click_menu_item(&mut app, "Claude Opus 4");

		// 2nd edit before reply arrives: change Permission mode to
		// "Auto-approve".
		click_node(&mut app, ".tn-hdg-field[data-delegate-field='mode'] .tn-hdg-pick");
		click_menu_item(&mut app, "Auto-approve");

		let patches: Vec<Value> = host_settings_requests(&sent)
			.into_iter()
			.flatten()
			.map(|p| serde_json::from_str(&p).unwrap())
			.collect();
		assert_eq!(patches.len(), 2, "two save patches sent while awaiting replies");
		let second = &patches[1]["agents"]["delegate_defaults"]["claude"];
		assert_eq!(second["model"], "claude-opus-4", "second patch keeps first edit's model");
		assert_eq!(second["mode"], "auto", "second patch includes second edit's mode");
		assert_eq!(second["effort"], "high");

		// Daemon replies to first patch (ok) and fails second patch with the
		// real persisted settings -> UI restores daemon's values & shows error.
		let orig = devbox_payload().to_string();
		app.session
			.test_hear_host_prefs(devbox, &orig, String::new());
		app.session
			.test_hear_host_prefs(devbox, &orig, "Read-only settings file".into());
		app.render();

		assert!(text(&app, "[data-delegate-error='true']").contains("Read-only settings file"));
		assert!(
			text(&app, ".tn-hdg-field[data-delegate-field='model'] .tn-hdg-pick")
				.contains("Claude Sonnet 4"),
			"UI reverts model to daemon's real value"
		);
		assert!(
			text(&app, ".tn-hdg-field[data-delegate-field='mode'] .tn-hdg-pick")
				.contains("Ask before edits"),
			"UI reverts mode to daemon's real value"
		);
	}

	#[test]
	fn phone_host_detail_page_renders_switch_and_delegation_defaults() {
		let (s, devbox, _sent) = session_with_devbox();
		let mut app = app_with_session(s);
		app.ui.set_viewport(390.0, 844.0, 2.0);
		let _ = phone::Script::Phone(None).run(&mut app).unwrap();
		prefs::open_host(&mut app, devbox);
		app.render();
		assert!(
			!app
				.ui
				.query_all(".pf-doc [role='switch']")
				.unwrap()
				.is_empty(),
			"phone host page renders native delegation switch"
		);
		assert!(
			!app
				.ui
				.query_all(".tn-hdg-item[data-delegate-agent='claude']")
				.unwrap()
				.is_empty()
		);
	}
}
