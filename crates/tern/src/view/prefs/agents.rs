//! The Agents page: Default (what agent blocks run, where they open),
//! Notifications (which agent events post a system notification while Tern
//! is in the background, on a desktop whether an agent waiting on you comes
//! to the middle of the window, and on a phone whether they reach it while
//! Tern is closed and whether the Lock Screen shows what the agents do);
//! on desktop also ACP chats (typed agent CLIs open as ACP chats, Claude's
//! thinking), a group per built-in agent (its CLI and adapter, whether it
//! opens as one and uses its own file and terminal tools), Custom agents
//! (the user's own ACP commands) and MCP servers (what agents' sessions
//! get).
//!
//! Agent rows read [`crate::agents::Agents`], which detects off the UI
//! thread; the page rebuilds when its answer or an install changes
//! ([`super::Prefs`]' key).

#[cfg(desktop)]
use std::cell::RefCell;
use std::{collections::BTreeMap, rc::Rc};

#[cfg(desktop)]
use stencil_acp::catalog::{Agent, Launch, Source};
#[cfg(desktop)]
use stencil_kit::prefs::actions;
use stencil_kit::{
	MenuItem,
	prefs::{self as kit, row, section, segmented, switch, text},
};
use stencil_surface::Chat;
use stencil_tern_icons::Icon;
#[cfg(desktop)]
use stencil_ui::{Event, NodeId, Ui};
use stencil_ui::{EventKind, ui};

use super::{At, Tern};
#[cfg(desktop)]
use crate::settings::agents::{CustomAgent, McpServer};
use crate::{
	settings::{
		AgentPlacement, ChatThinking, ChatWork, DEFAULT_AGENT,
		agents::{AgentSettings, McpTransport},
	},
	view::{commands::Command, keymap::command_label as key, menus},
};

/// The agents section the host rows edit: the focused tab's host's, which
/// runs the agents typed in its shells (all but the notifications are host
/// preferences: [`crate::settings::side`]).
#[cfg(desktop)]
fn host_agents(app: &mut Tern) -> &mut AgentSettings {
	&mut super::remote::settings(app, At::Host).agents
}

/// Builds the page.
pub fn build(app: &mut Tern) {
	default(app);
	chat(app);
	notifications(app);
	#[cfg(desktop)]
	acp_chats(app);
	#[cfg(desktop)]
	custom_list(app);
	#[cfg(desktop)]
	mcp_list(app);
}

/// `settings` without what the Custom agents and MCP servers fields change
/// as they are typed (rebuilding would take their focus); the lists' lengths,
/// the servers' transports, switches and agents stay, so they rebuild. A
/// custom agent's `own_tools` entry following its typed id marks the page
/// seen itself ([`Claims::follow_id`]).
pub fn discrete(settings: &AgentSettings) -> AgentSettings {
	AgentSettings {
		mcp: settings
			.mcp
			.iter()
			.map(|server| crate::settings::agents::McpServer {
				name:      String::new(),
				enabled:   server.enabled,
				agents:    server.agents.clone(),
				transport: retransport(
					&McpTransport::Stdio {
						command: String::new(),
						args:    Vec::new(),
						env:     BTreeMap::new(),
					},
					server.transport.label(),
				),
			})
			.collect(),
		custom: settings
			.custom
			.iter()
			.map(|_| crate::settings::agents::CustomAgent {
				id:      String::new(),
				name:    String::new(),
				command: String::new(),
				args:    Vec::new(),
				env:     BTreeMap::new(),
			})
			.collect(),
		..settings.clone()
	}
}

/// The agent choices: (name, command it writes, sub), omp first.
fn choices(app: &Tern) -> Vec<(String, String, String)> {
	#[cfg(desktop)]
	let (omp, found): (bool, Vec<(String, String, String)>) = (
		app.session.agents.omp(),
		app.session
			.agents
			.list()
			.iter()
			.filter(|a| a.available)
			.map(|agent| (agent.name.clone(), crate::agents::acp_command(&agent.id), String::new()))
			.collect(),
	);
	// No catalog on the web and iOS: omp alone.
	#[cfg(not(desktop))]
	let (omp, found) = {
		let _ = app;
		(true, Vec::new())
	};
	let sub = if omp {
		String::new()
	} else {
		stencil_i18n::tr!("prefs.agents.not_found").into_owned()
	};
	std::iter::once((String::from("omp"), String::from(DEFAULT_AGENT), sub))
		.chain(found)
		.collect()
}

/// The choice `command` is, if any.
fn chosen<'a>(choices: &'a [(String, String, String)], command: &str) -> Option<&'a str> {
	let command = command.trim();
	choices
		.iter()
		.find(|(_, c, _)| c == command)
		.map(|(name, ..)| name.as_str())
}

/// Default: the agent agent blocks run (a menu, or a command of your own)
/// and where they open.
fn default(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.agents.default"));
	let choices = choices(app);
	let command = app.session.settings.agent_command.clone();
	let choice = chosen(&choices, &command);
	let custom = choice.is_none();
	let shown =
		choice.map_or_else(|| stencil_i18n::tr!("prefs.agents.custom").into_owned(), str::to_owned);
	let ctl = row(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.agent"),
		&stencil_i18n::tr!(
			"prefs.agents.what_agent_blocks_shortcut_run",
			shortcut = stencil_i18n::Arg::display(&(key(Command::NewAgentBlock, "cmd+shift+a")))
		),
	);
	let choices: Rc<[(String, String, String)]> = choices.into();
	let ui = &mut app.ui;
	let r = ui!(ui, ctl =>
		<button class="btn sm pf-pick" aria-label={stencil_i18n::tr!("prefs.agents.agent")} aria-haspopup="menu">
			<span class="v">{shown}</span><i:chev/>
		</button>
	);
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut stencil_ui::Event| {
		let current = app.session.settings.agent_command.clone();
		let picked = chosen(&choices, &current).is_some();
		let mut items: Vec<MenuItem<Tern>> = choices
			.iter()
			.map(|(name, command, sub)| {
				let item = MenuItem::new(name.clone());
				let item = if command == current.trim() {
					item.lead(Icon::Check)
				} else {
					item
				};
				let item = if sub.is_empty() {
					item
				} else {
					item.sub(sub.clone())
				};
				let command = command.clone();
				item.on_click(move |app: &mut Tern| {
					app.session.settings.agent_command.clone_from(&command);
					kit::refresh(app);
					kit::save(app, At::Client);
				})
			})
			.collect();
		let item = MenuItem::new(stencil_i18n::tr!("prefs.agents.custom_command"));
		let item = if picked { item } else { item.lead(Icon::Check) };
		items.push(item.on_click(move |app: &mut Tern| {
			if picked {
				app.session.settings.agent_command.clear();
			}
			kit::refresh(app);
			kit::save(app, At::Client);
		}));
		menus::toggle_below(app, ev.current, items);
	});
	if custom {
		text(
			app,
			sec,
			&stencil_i18n::tr!("prefs.agents.agent_command"),
			&stencil_i18n::tr!("prefs.agents.what_agent_blocks_run_through_the_shell"),
			DEFAULT_AGENT,
			|s| s.agent_command.clone(),
			|s, v| s.agent_command = v,
		);
	}
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.agent_opens"),
		&stencil_i18n::tr!("prefs.agents.where_a_new_agent_block_goes_replace"),
		&[
			(AgentPlacement::Split, &stencil_i18n::tr!("prefs.agents.split")),
			(AgentPlacement::ReplaceIfAlone, &stencil_i18n::tr!("prefs.agents.replace")),
			(AgentPlacement::NewTab, &stencil_i18n::tr!("prefs.agents.new_tab")),
		],
		|s| s.agent_placement,
		|s, v| s.agent_placement = v,
	);
}

/// Chat: how omp's chat transcripts read (style, agent work, thoughts) and
/// the composer's context line and folding, mapped into the surface's env by
/// [`crate::view::surface`].
fn chat(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.agents.chat"));
	let chats = Chat::ALL.map(|c| (c, c.label()));
	let chats = chats.each_ref().map(|(c, label)| (*c, label.as_ref()));
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.chat_style"),
		&stencil_i18n::tr!("prefs.agents.chat_style_detail"),
		&chats,
		|s| s.surface_chat,
		|s, v| s.surface_chat = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.work"),
		&stencil_i18n::tr!("prefs.agents.work_detail"),
		&[
			(ChatWork::Separate, &stencil_i18n::tr!("prefs.agents.work_separate")),
			(ChatWork::Grouped, &stencil_i18n::tr!("prefs.agents.work_grouped")),
			(ChatWork::Folded, &stencil_i18n::tr!("prefs.agents.work_folded")),
		],
		|s| s.chat_work,
		|s, v| s.chat_work = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.thinking"),
		&stencil_i18n::tr!("prefs.agents.thinking_detail"),
		&[
			(ChatThinking::Inline, &stencil_i18n::tr!("prefs.agents.thinking_inline")),
			(ChatThinking::Folded, &stencil_i18n::tr!("prefs.agents.thinking_folded")),
			(ChatThinking::InToolCalls, &stencil_i18n::tr!("prefs.agents.thinking_in_tool_calls")),
		],
		|s| s.chat_thinking,
		|s, v| s.chat_thinking = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.context_line"),
		&stencil_i18n::tr!("prefs.agents.context_line_detail"),
		|s| s.context_bar,
		|s, v| s.context_bar = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.keep_composer_open"),
		&stencil_i18n::tr!("prefs.agents.keep_composer_open_detail"),
		|s| s.keep_composer_open,
		|s, v| s.keep_composer_open = v,
	);
}

/// Notifications: which agent events post a system notification while Tern
/// is not the active app ([`crate::view::notices`]), and outside the phone
/// shell whether an agent waiting on you comes to the middle of the window
/// ([`crate::view::summon`]).
fn notifications(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.agents.notifications"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.needs_attention"),
		&stencil_i18n::tr!("prefs.agents.while_tern_is_in_the_background_an"),
		|s| s.agents.notify_needs_attention,
		|s, v| s.agents.notify_needs_attention = v,
	);
	if !crate::view::phone::on(app) {
		switch(
			app,
			sec,
			&stencil_i18n::tr!("prefs.agents.bring_to_the_middle"),
			&stencil_i18n::tr!("prefs.agents.an_agent_in_another_tab_that_starts"),
			|s| s.agents.summon_needs_attention,
			|s, v| s.agents.summon_needs_attention = v,
		);
	}
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.turn_finished"),
		&stencil_i18n::tr!("prefs.agents.while_tern_is_in_the_background_an_2"),
		|s| s.agents.notify_turn_finished,
		|s, v| s.agents.notify_turn_finished = v,
	);
	#[cfg(native)]
	if crate::view::push::live_offered(app) {
		switch(
			app,
			sec,
			&stencil_i18n::tr!("prefs.agents.live_activity"),
			&stencil_i18n::tr!("prefs.agents.while_agents_on_a_connected_computer_work"),
			|s| s.agents.live_activity,
			|s, v| s.agents.live_activity = v,
		);
	}
	#[cfg(native)]
	if let Some(line) = push_line(app) {
		let ctl = row(app, sec, &stencil_i18n::tr!("prefs.agents.while_tern_is_closed"), &line);
		if let Some(status) = app.ui.parent(ctl) {
			app.ui.add_class(status, "push-status");
		}
	}
}

/// What the Notifications section says about notifications reaching a phone
/// while Tern is closed ([`crate::view::push::status`]); `None` on a
/// desktop, which no push service reaches.
#[cfg(native)]
pub fn push_line(app: &Tern) -> Option<String> {
	crate::view::phone::client(app).then(|| crate::view::push::status(app).line())
}

/// ACP chats: typed agent CLIs open as ACP chats (`auto_acp`); then a group
/// per built-in agent under its name: its CLI, adapter and install, whether
/// it opens as an ACP chat (`keep_tui`) and whether it uses its own tools
/// (`own_tools`), each on its own labeled row.
#[cfg(desktop)]
fn acp_chats(app: &mut Tern) {
	// A pane may have answered the first-run question when an agent CLI was
	// typed; show what it saved (the answer is the host's) while this window
	// has not answered itself.
	if super::remote::host(app).is_none()
		&& host_agents(app).auto_acp.is_none()
		&& let Some(saved) = crate::settings::Settings::load().agents.auto_acp
	{
		host_agents(app).auto_acp = Some(saved);
	}
	let sec = section(app, &stencil_i18n::tr!("prefs.agents.acp_chats"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.open_agent_commands_as_acp_chats"),
		&stencil_i18n::tr!("prefs.agents.typing_claude_codex_or_copilot_in_a"),
		|s| s.agents.opens_chats(),
		|s, v| s.agents.auto_acp = Some(v),
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.show_claude_s_thinking"),
		&stencil_i18n::tr!("prefs.agents.claude_s_chat_shows_a_summary_of"),
		|s| s.agents.show_claude_thinking,
		|s, v| s.agents.show_claude_thinking = v,
	);
	let builtins: Vec<Agent> = app
		.session
		.agents
		.list()
		.iter()
		.filter(|a| a.source == Source::BuiltIn)
		.cloned()
		.collect();
	for agent in builtins {
		let found = agent.cli_path.as_ref().map_or_else(
			|| stencil_i18n::tr!("prefs.agents.not_installed").into_owned(),
			|p| {
				stencil_i18n::tr!(
					"prefs.agents.found_at_path",
					path = stencil_i18n::Arg::display(&(p.display()))
				)
			},
		);
		let adapter = match (&agent.launch, &agent.installed) {
			(Launch::Npm { .. }, Some(installed)) => stencil_i18n::tr!(
				"prefs.agents.adapter_version",
				version = stencil_i18n::Arg::display(&(installed.version))
			),
			(Launch::Npm { .. }, None) => {
				stencil_i18n::tr!("prefs.agents.adapter_installs_on_first_use").into_owned()
			},
			_ => String::new(),
		};
		let name = &agent.name;
		let sec = section(app, name);
		let ctl = agent_row(app, sec, &agent, &format!("{found}{adapter}"));
		super::remote::place_key(app, ctl, "agents.keep_tui");
		let label = stencil_i18n::tr!(
			"prefs.agents.open_name_as_an_acp_chat",
			name = stencil_i18n::Arg::display(&(name))
		);
		let ctl = row(
			app,
			sec,
			&label,
			&stencil_i18n::tr!(
				"prefs.agents.typing_command_in_a_new_tern_shell",
				command = stencil_i18n::Arg::display(&(agent.id)),
				name = stencil_i18n::Arg::display(&(name))
			),
		);
		super::remote::place_key(app, ctl, "agents.keep_tui");
		let on = !host_agents(app).keep_tui.contains(&agent.id);
		let id = agent.id.clone();
		stencil_ui::Component::mount(
			stencil_kit::Switch::default()
				.checked(on)
				.aria_label(label.clone())
				.title(label)
				.on_change(move |app: &mut Tern, on| {
					let keep = &mut host_agents(app).keep_tui;
					if *on {
						keep.retain(|k| *k != id);
					} else {
						keep.push(id.clone());
					}
					kit::save(app, At::Host);
				}),
			&mut app.ui,
			ctl,
		);
		let ctl = row(
			app,
			sec,
			&stencil_i18n::tr!(
				"prefs.agents.use_name_s_own_file_and_terminal",
				name = stencil_i18n::Arg::display(&(name))
			),
			&stencil_i18n::tr!(
				"prefs.agents.in_its_acp_chat_name_reads_and",
				name = stencil_i18n::Arg::display(&name)
			),
		);
		super::remote::place_key(app, ctl, "agents.own_tools");
		let own = host_agents(app).own_tools.contains(&agent.id);
		let id = agent.id.clone();
		own_tools_switch(&mut app.ui, ctl, name, own, move |agents| {
			toggle_agent(&mut agents.own_tools, &id);
			Some(agents.own_tools.contains(&id))
		});
	}
}

/// A switch in slot `ctl` letting agent `name` use its own file and terminal
/// tools instead of Tern's (`own_tools`), `on` when it does; `flip` flips
/// it, saying whether it is on now (`None`: it can't flip).
#[cfg(desktop)]
fn own_tools_switch(
	ui: &mut Ui<Tern>,
	ctl: NodeId,
	name: &str,
	on: bool,
	flip: impl Fn(&mut AgentSettings) -> Option<bool> + 'static,
) {
	let label = stencil_i18n::tr!(
		"prefs.agents.use_name_s_own_file_and_terminal",
		name = stencil_i18n::Arg::display(&(name))
	);
	stencil_ui::Component::mount(
		stencil_kit::Switch::default()
			.checked(on)
			.aria_label(label.clone())
			.title(label)
			.on_change(move |app: &mut Tern, on| {
				let result = flip(host_agents(app));
				let actual = result.unwrap_or(!*on);
				if let Some(root) = app.ui.children(ctl).last().copied() {
					app.ui.toggle_class(root, "on", actual);
					app.ui.set_attr(root, "aria-checked", actual.to_string());
				}
				if result.is_some() {
					kit::save(app, At::Host);
				}
			}),
		ui,
		ctl,
	);
}

/// The command line tool row in built-in `agent`'s group, with
/// Install/Update and Remove for its adapter (or its running job's step, or
/// its failed job's error as the hint); returns the slot.
#[cfg(desktop)]
fn agent_row(app: &mut Tern, sec: NodeId, agent: &Agent, hint: &str) -> NodeId {
	let job = app.session.agents.job(&agent.id).cloned();
	let hint = match job.as_ref().and_then(|j| j.error.as_deref()) {
		Some(error) => error.to_owned(),
		None => hint.to_owned(),
	};
	let ctl = actions(app, sec, &stencil_i18n::tr!("prefs.agents.command_line_tool"), &hint);
	let ui = &mut app.ui;
	if let Some(job) = job.filter(|j| j.running()) {
		ui!(ui, ctl => <span class="pf-db-path">{job.step}</span>);
		return ctl;
	}
	if !matches!(agent.launch, Launch::Npm { .. }) {
		return ctl;
	}
	let installed = agent.installed.as_ref().map(|i| i.version.as_str());
	let current = installed.is_some() && installed == agent.version.as_deref();
	if !current {
		let label = if installed.is_some() {
			stencil_i18n::tr!("prefs.agents.update")
		} else {
			stencil_i18n::tr!("prefs.agents.install")
		};
		let id = agent.id.clone();
		ui!(ui, ctl =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| {
				app.session.agents.install(&id);
				kit::refresh(app);
				app.render();
			}}>{label}</button>
		);
	}
	if installed.is_some() {
		let id = agent.id.clone();
		ui!(ui, ctl =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| {
				app.session.agents.remove(&id);
				kit::refresh(app);
				app.render();
			}}>{stencil_i18n::tr!("prefs.agents.remove")}</button>
		);
	}
	ctl
}

/// Custom agents: the user's own ACP commands (desktop; wasm and iOS show
/// only Default). The Custom agents list editor.
#[cfg(desktop)]
fn custom_list(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.agents.custom_agents"));
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.agents"),
		&stencil_i18n::tr!("prefs.agents.commands_that_speak_acp_over_stdio_environment"),
	);
	super::remote::place_key(app, ctl, "agents.custom");
	let agents = host_agents(app).custom.clone();
	let mut claims = Claims { owns: vec![None; agents.len()] };
	let settings = &*host_agents(app);
	for (i, agent) in agents.iter().enumerate() {
		if settings.own_tools.contains(&agent.id) && claims.claimable(settings, i, &agent.id) {
			claims.owns[i] = Some(agent.id.clone());
		}
	}
	let claims = Rc::new(RefCell::new(claims));
	let ui = &mut app.ui;
	kit::EditableList::add(
		ui,
		ctl,
		Icon::Plus,
		&stencil_i18n::tr!("prefs.agents.add"),
		|app: &mut Tern| {
			let custom = &mut host_agents(app).custom;
			let id = (1..=custom.len() + 1)
				.map(|n| format!("agent-{n}"))
				.find(|id| !custom.iter().any(|a| a.id == *id))
				.unwrap_or_default();
			custom.push(CustomAgent {
				id,
				name: stencil_i18n::tr!("prefs.agents.my_agent").into_owned(),
				command: String::new(),
				args: Vec::new(),
				env: BTreeMap::new(),
			});
			kit::refresh(app);
			kit::save(app, At::Host);
		},
	);
	let list = kit::EditableList::mount(
		ui,
		sec,
		agents.len(),
		&stencil_i18n::tr!("prefs.agents.no_custom_agents"),
	);
	ui.add_class(list.root, "pf-db-list");
	for (i, agent) in agents.iter().enumerate() {
		let (claims_id, claims_remove) = (Rc::clone(&claims), Rc::clone(&claims));
		let row = list.row(ui, "pf-db-ft");
		let r = ui!(ui, row =>
				<div class="pf-db-ft-in">
					<input ref=name class="pf-in" placeholder={stencil_i18n::tr!("prefs.agents.name")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.agents.name")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit(app, i, |a| a.name = v);
						}}/>
					<input ref=id class="pf-in" placeholder={stencil_i18n::tr!("prefs.agents.id")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.agents.id")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit(app, i, |a| a.id = v);
							let agents = host_agents(app);
							if claims_id.borrow_mut().follow_id(agents, i) {
								// The row's switch already shows it.
								super::seen(app);
							}
						}}/>
					<input ref=command class="pf-in mono" placeholder={stencil_i18n::tr!("prefs.agents.command")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.agents.command")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit(app, i, |a| a.command = v);
						}}/>
					<input ref=args class="pf-in mono" placeholder={stencil_i18n::tr!("prefs.agents.arguments")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.agents.arguments")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = split_args(app.ui.input_value(ev.current));
							edit(app, i, |a| a.args = v);
						}}/>
					<div ref=btns class="pf-btns"/>
				</div>
		);
		kit::EditableList::action(
			ui,
			row,
			Icon::Trash,
			&stencil_i18n::tr!("prefs.agents.remove"),
			&stencil_i18n::tr!("prefs.agents.remove"),
			move |app: &mut Tern| {
				let agents = host_agents(app);
				if claims_remove.borrow_mut().remove(agents, i) {
					kit::refresh(app);
					kit::save(app, At::Host);
				}
			},
		);
		let name = if agent.name.trim().is_empty() {
			stencil_i18n::tr!("prefs.agents.unnamed_agent")
		} else {
			std::borrow::Cow::Borrowed(agent.name.as_str())
		};
		let on = claims.borrow().owns[i].is_some();
		let claims = Rc::clone(&claims);
		own_tools_switch(ui, r.btns, &name, on, move |agents| claims.borrow_mut().flip(agents, i));
		ui.set_input_value(r.name, &agent.name);
		ui.set_input_value(r.id, &agent.id);
		ui.set_input_value(r.command, &agent.command);
		ui.set_input_value(r.args, &join_args(&agent.args));
	}
}

/// MCP servers: what agents' sessions get, each with its transport, the
/// agents it goes to and a switch (desktop).
#[cfg(desktop)]
fn mcp_list(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.agents.mcp_servers"));
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.agents.servers"),
		&stencil_i18n::tr!("prefs.agents.tools_agents_get_in_tern_s_chat", syntax = "${VAR}"),
	);
	super::remote::place_key(app, ctl, "agents.mcp");
	let servers = host_agents(app).mcp.clone();
	let catalog: Rc<[(String, String)]> = app
		.session
		.agents
		.list()
		.iter()
		.map(|agent| (agent.id.clone(), agent.name.clone()))
		.collect::<Vec<_>>()
		.into();
	let ui = &mut app.ui;
	kit::EditableList::add(
		ui,
		ctl,
		Icon::Plus,
		&stencil_i18n::tr!("prefs.agents.add"),
		|app: &mut Tern| {
			let mcp = &mut host_agents(app).mcp;
			let name = (1..=mcp.len() + 1)
				.map(|n| format!("server-{n}"))
				.find(|name| !mcp.iter().any(|s| s.name == *name))
				.unwrap_or_default();
			mcp.push(McpServer {
				name,
				enabled: true,
				agents: Vec::new(),
				transport: McpTransport::Stdio {
					command: String::new(),
					args:    Vec::new(),
					env:     BTreeMap::new(),
				},
			});
			kit::refresh(app);
			kit::save(app, At::Host);
		},
	);
	let list = kit::EditableList::mount(
		ui,
		sec,
		servers.len(),
		&stencil_i18n::tr!("prefs.agents.no_mcp_servers"),
	);
	ui.add_class(list.root, "pf-db-list");
	for (i, server) in servers.iter().enumerate() {
		let on = server.enabled;
		let row = list.row(ui, "pf-db-ft");
		let r = ui!(ui, row =>
				<div ref=fields class="pf-db-ft-in">
					<input ref=name class="pf-in" placeholder={stencil_i18n::tr!("prefs.agents.name")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.agents.name")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit_mcp(app, i, |s| s.name = v);
						}}/>
				</div>
		);
		kit::EditableList::action(
			ui,
			row,
			Icon::Trash,
			&stencil_i18n::tr!("prefs.agents.remove"),
			&stencil_i18n::tr!("prefs.agents.remove"),
			move |app: &mut Tern| {
				let mcp = &mut host_agents(app).mcp;
				if i < mcp.len() {
					mcp.remove(i);
					kit::refresh(app);
					kit::save(app, At::Host);
				}
			},
		);
		ui.set_input_value(r.name, &server.name);
		let fields = r.fields;
		match &server.transport {
			McpTransport::Stdio { command, args, .. } => {
				let input = ui!(ui, fields =>
					<input class="pf-in mono" placeholder={stencil_i18n::tr!("prefs.agents.command")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.agents.command")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit_mcp(app, i, |s| {
								if let McpTransport::Stdio { command, .. } = &mut s.transport {
									*command = v;
								}
							});
						}}/>
				)
				.root;
				ui.set_input_value(input, command);
				let input = ui!(ui, fields =>
					<input class="pf-in mono" placeholder={stencil_i18n::tr!("prefs.agents.arguments")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.agents.arguments")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = split_args(app.ui.input_value(ev.current));
							edit_mcp(app, i, |s| {
								if let McpTransport::Stdio { args, .. } = &mut s.transport {
									*args = v;
								}
							});
						}}/>
				)
				.root;
				ui.set_input_value(input, &join_args(args));
			},
			McpTransport::Http { url, .. } | McpTransport::Sse { url, .. } => {
				let input = ui!(ui, fields =>
					<input class="pf-in" placeholder="https://…" autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.agents.url")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit_mcp(app, i, |s| {
								if let McpTransport::Http { url, .. } | McpTransport::Sse { url, .. } =
									&mut s.transport
								{
									*url = v;
								}
							});
						}}/>
				)
				.root;
				ui.set_input_value(input, url);
			},
		}
		let transport = transport_name(server.transport.label());
		let who = served(&server.agents, &catalog);
		let b = ui!(ui, fields =>
			<div class="pf-btns">
				<button ref=transport class="btn sm pf-pick" aria-label={stencil_i18n::tr!("prefs.agents.transport")} aria-haspopup="menu">
					<span class="v">{transport}</span><i:chev/>
				</button>
				<button ref=agents class="btn sm pf-pick" aria-label={stencil_i18n::tr!("prefs.agents.agents")} aria-haspopup="menu">
					<span class="v">{who}</span><i:chev/>
				</button>
			</div>
		);
		stencil_ui::Component::mount(
			stencil_kit::Switch::default()
				.checked(on)
				.aria_label(stencil_i18n::tr!("prefs.agents.enabled"))
				.title(stencil_i18n::tr!("prefs.agents.enabled"))
				.on_change(move |app: &mut Tern, on| {
					let Some(server) = host_agents(app).mcp.get_mut(i) else {
						return;
					};
					server.enabled = *on;
					kit::save(app, At::Host);
				}),
			ui,
			b.root,
		);
		ui.on(b.transport, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			let Some(current) = app
				.session
				.settings
				.agents
				.mcp
				.get(i)
				.map(|s| s.transport.label())
			else {
				return;
			};
			let items: Vec<MenuItem<Tern>> = ["stdio", "http", "sse"]
				.into_iter()
				.map(|label| {
					let item = MenuItem::new(transport_name(label));
					let item = if label == current {
						item.lead(Icon::Check)
					} else {
						item
					};
					item.on_click(move |app: &mut Tern| {
						if let Some(server) = host_agents(app).mcp.get_mut(i) {
							server.transport = retransport(&server.transport, label);
						}
						kit::refresh(app);
						kit::save(app, At::Host);
					})
				})
				.collect();
			menus::toggle_below(app, ev.current, items);
		});
		let catalog = Rc::clone(&catalog);
		ui.on(b.agents, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			let Some(listed) = app
				.session
				.settings
				.agents
				.mcp
				.get(i)
				.map(|s| s.agents.clone())
			else {
				return;
			};
			let all = MenuItem::new(stencil_i18n::tr!("prefs.agents.all_agents"));
			let all = if listed.is_empty() {
				all.lead(Icon::Check)
			} else {
				all
			};
			let mut items = vec![all.on_click(move |app: &mut Tern| {
				if let Some(server) = host_agents(app).mcp.get_mut(i) {
					server.agents.clear();
				}
				kit::refresh(app);
				kit::save(app, At::Host);
			})];
			// The catalog's agents, then ids it no longer has, so they can go.
			let unknown = listed
				.iter()
				.filter(|id| !catalog.iter().any(|(known, _)| known == *id))
				.map(|id| (id.clone(), id.clone()));
			let choices: Vec<(String, String)> = catalog.iter().cloned().chain(unknown).collect();
			for (id, name) in choices {
				let item = MenuItem::new(name);
				let item = if listed.contains(&id) {
					item.lead(Icon::Check)
				} else {
					item
				};
				items.push(item.on_click(move |app: &mut Tern| {
					if let Some(server) = host_agents(app).mcp.get_mut(i) {
						toggle_agent(&mut server.agents, &id);
					}
					kit::refresh(app);
					kit::save(app, At::Host);
				}));
			}
			menus::toggle_below(app, ev.current, items);
		});
	}
}

/// Changes MCP server `i` with `f`, saving shortly after.
#[cfg(desktop)]
fn edit_mcp(app: &mut Tern, i: usize, f: impl FnOnce(&mut McpServer)) {
	if let Some(server) = host_agents(app).mcp.get_mut(i) {
		f(server);
		kit::save_soon(app, At::Host);
	}
}

/// `transport` changed to the one `label` names (`stdio`, `http`, `sse`):
/// HTTP and SSE trade their URL and headers, stdio starts blank (and stays
/// as it is when it already was).
fn retransport(transport: &McpTransport, label: &str) -> McpTransport {
	let (url, headers) = match transport {
		McpTransport::Http { url, headers } | McpTransport::Sse { url, headers } => {
			(url.clone(), headers.clone())
		},
		McpTransport::Stdio { .. } => (String::new(), BTreeMap::new()),
	};
	match (label, transport) {
		("http", _) => McpTransport::Http { url, headers },
		("sse", _) => McpTransport::Sse { url, headers },
		(_, McpTransport::Stdio { .. }) => transport.clone(),
		_ => McpTransport::Stdio {
			command: String::new(),
			args:    Vec::new(),
			env:     BTreeMap::new(),
		},
	}
}

/// What the transport `label` names reads as on the page.
#[cfg(desktop)]
fn transport_name(label: &str) -> &'static str {
	match label {
		"http" => "HTTP",
		"sse" => "SSE",
		_ => "Stdio",
	}
}

/// Which agents a server goes to, by name from `catalog` (id, name).
#[cfg(desktop)]
fn served(agents: &[String], catalog: &[(String, String)]) -> String {
	if agents.is_empty() {
		return stencil_i18n::tr!("prefs.agents.all_agents").into_owned();
	}
	agents
		.iter()
		.map(|id| {
			catalog
				.iter()
				.find(|(known, _)| known == id)
				.map_or(id.as_str(), |(_, name)| name.as_str())
		})
		.collect::<Vec<_>>()
		.join(", ")
}

/// Adds agent `id` to `agents`, or takes it out when it is there.
#[cfg(desktop)]
fn toggle_agent(agents: &mut Vec<String>, id: &str) {
	if let Some(at) = agents.iter().position(|listed| listed == id) {
		agents.remove(at);
	} else {
		agents.push(id.to_owned());
	}
}

/// The `own_tools` entries the Custom agents rows hold, shared by the rows
/// so one row never claims an id another still holds while it is retyped.
#[cfg(desktop)]
struct Claims {
	/// Each row's own `own_tools` entry (the id it last settled on, when it
	/// uses its own tools), by row.
	owns: Vec<Option<String>>,
}

#[cfg(desktop)]
impl Claims {
	/// Whether custom agent `i` of `agents` may go by `id`: valid, and no
	/// built-in's, other custom agent's or other row's entry.
	fn claimable(&self, agents: &AgentSettings, i: usize, id: &str) -> bool {
		agents.custom_id_free(i, id)
			&& !self
				.owns
				.iter()
				.enumerate()
				.any(|(row, own)| row != i && own.as_deref() == Some(id))
	}

	/// Moves custom agent `i`'s entry to the id now typed into its row, once
	/// that id is [`Claims::claimable`]: a half-typed id that is another
	/// agent's (`codex` on the way to `codex-local`) or no id at all leaves
	/// the entry where it is, and never claims or renames another agent's.
	/// Whether `own_tools` changed.
	fn follow_id(&mut self, agents: &mut AgentSettings, i: usize) -> bool {
		let (Some(Some(entry)), Some(typed)) =
			(self.owns.get(i), agents.custom.get(i).map(|a| a.id.as_str()))
		else {
			return false;
		};
		if entry == typed || !self.claimable(agents, i, typed) {
			return false;
		}
		if !agents.own_tools.iter().any(|listed| listed == entry) {
			// Taken out elsewhere (settings.json): the row no longer has one.
			self.owns[i] = None;
			return false;
		}
		let typed = typed.to_owned();
		rename_agent(&mut agents.own_tools, entry, &typed);
		self.owns[i] = Some(typed);
		true
	}

	/// Flips custom agent `i`'s own tools: takes out its entry, or lists it
	/// under its id when that is [`Claims::claimable`] (else it can't flip).
	/// Whether it is on now.
	fn flip(&mut self, agents: &mut AgentSettings, i: usize) -> Option<bool> {
		if let Some(entry) = self.owns.get_mut(i)?.take() {
			agents.own_tools.retain(|listed| *listed != entry);
			return Some(false);
		}
		let id = agents.custom.get(i)?.id.clone();
		if !self.claimable(agents, i, &id) {
			return None;
		}
		if !agents.own_tools.contains(&id) {
			agents.own_tools.push(id.clone());
		}
		self.owns[i] = Some(id);
		Some(true)
	}

	/// Removes custom agent `i` and its own entry, never what its half-typed
	/// id names (another agent's, maybe). Whether there was one to remove.
	fn remove(&mut self, agents: &mut AgentSettings, i: usize) -> bool {
		if i >= agents.custom.len() || i >= self.owns.len() {
			return false;
		}
		agents.custom.remove(i);
		if let Some(entry) = self.owns.remove(i) {
			agents.own_tools.retain(|listed| *listed != entry);
		}
		true
	}
}

/// Renames agent `old` in `agents` to `new`, if it is there (and `new` isn't
/// already).
#[cfg(desktop)]
fn rename_agent(agents: &mut Vec<String>, old: &str, new: &str) {
	let Some(at) = agents.iter().position(|listed| listed == old) else {
		return;
	};
	if agents.iter().any(|listed| listed == new) {
		agents.remove(at);
	} else {
		new.clone_into(&mut agents[at]);
	}
}

/// Changes custom agent `i` with `f`, saving shortly after.
#[cfg(desktop)]
fn edit(app: &mut Tern, i: usize, f: impl FnOnce(&mut CustomAgent)) {
	if let Some(agent) = host_agents(app).custom.get_mut(i) {
		f(agent);
		kit::save_soon(app, At::Host);
	}
}

/// `typed` split on whitespace, `"…"` keeping what it holds as one
/// argument.
#[cfg(desktop)]
fn split_args(typed: &str) -> Vec<String> {
	let mut args = Vec::new();
	let mut arg = String::new();
	let mut quoted = false;
	let mut started = false;
	for c in typed.chars() {
		match c {
			'"' => {
				quoted = !quoted;
				started = true;
			},
			c if c.is_whitespace() && !quoted => {
				if started {
					args.push(std::mem::take(&mut arg));
					started = false;
				}
			},
			c => {
				arg.push(c);
				started = true;
			},
		}
	}
	if started {
		args.push(arg);
	}
	args
}

/// `args` as [`split_args`] reads them back.
#[cfg(desktop)]
fn join_args(args: &[String]) -> String {
	args
		.iter()
		.map(|a| {
			if a.is_empty() || a.chars().any(char::is_whitespace) {
				format!("\"{a}\"")
			} else {
				a.clone()
			}
		})
		.collect::<Vec<_>>()
		.join(" ")
}

#[cfg(all(test, desktop))]
mod tests {
	use super::*;

	#[test]
	fn arguments_split_on_whitespace_keeping_quoted_runs() {
		let args = split_args(r#"--acp  --dir "my folder" "" x"#);
		assert_eq!(args, ["--acp", "--dir", "my folder", "", "x"]);
		assert_eq!(split_args(&join_args(&args)), args);
	}

	#[test]
	fn mcp_transport_changes_keep_what_carries_over() {
		let headers = BTreeMap::from([(
			stencil_i18n::tr!("prefs.agents.authorization").into_owned(),
			stencil_i18n::tr!("prefs.agents.bearer_x").into_owned(),
		)]);
		let http =
			McpTransport::Http { url: "https://a.example/mcp".into(), headers: headers.clone() };
		assert_eq!(retransport(&http, "sse"), McpTransport::Sse {
			url: "https://a.example/mcp".into(),
			headers
		});
		let blank = McpTransport::Stdio {
			command: String::new(),
			args:    Vec::new(),
			env:     BTreeMap::new(),
		};
		assert_eq!(retransport(&http, "stdio"), blank);
		let stdio = McpTransport::Stdio {
			command: "npx".into(),
			args:    vec!["-y".into()],
			env:     BTreeMap::new(),
		};
		assert_eq!(retransport(&stdio, "stdio"), stdio);
		assert_eq!(retransport(&stdio, "http"), McpTransport::Http {
			url:     String::new(),
			headers: BTreeMap::new(),
		});
	}

	#[test]
	fn mcp_agents_toggle_and_read_by_name() {
		let catalog =
			[(String::from("claude"), stencil_i18n::tr!("prefs.agents.claude_code").into_owned())];
		let mut agents = Vec::new();
		assert_eq!(served(&agents, &catalog), "All agents");
		toggle_agent(&mut agents, "claude");
		toggle_agent(&mut agents, "gone");
		assert_eq!(served(&agents, &catalog), "Claude Code, gone");
		toggle_agent(&mut agents, "claude");
		assert_eq!(agents, ["gone"]);
	}

	fn custom(id: &str) -> CustomAgent {
		CustomAgent {
			id:      id.into(),
			name:    stencil_i18n::tr!("prefs.agents.mine").into_owned(),
			command: String::from("mine-acp"),
			args:    Vec::new(),
			env:     BTreeMap::new(),
		}
	}

	/// The rows' claims, row `i` holding `owns[i]`.
	fn claims(owns: &[Option<&str>]) -> Claims {
		Claims { owns: owns.iter().map(|own| own.map(str::to_owned)).collect() }
	}

	/// Types `id` into custom agent `i`'s Id field a key at a time after
	/// clearing it, as its row's handler sees it.
	fn type_id(settings: &mut AgentSettings, claims: &mut Claims, i: usize, id: &str) {
		for end in 0..=id.len() {
			id[..end].clone_into(&mut settings.custom[i].id);
			claims.follow_id(settings, i);
		}
	}

	#[test]
	fn typing_a_custom_id_through_a_built_in_one_leaves_its_tools_alone() {
		// Codex uses its own tools; a new custom agent doesn't.
		let mut settings = AgentSettings {
			custom: vec![custom("agent-1")],
			own_tools: vec!["codex".into()],
			..AgentSettings::default()
		};
		let mut claims = claims(&[None]);
		type_id(&mut settings, &mut claims, 0, "codex-local");
		assert_eq!(settings.own_tools, ["codex"]);
		assert_eq!(claims.owns, [None]);
	}

	#[test]
	fn a_custom_agents_own_tools_follow_its_settled_ids_only() {
		let mut settings = AgentSettings {
			custom: vec![custom("mine"), custom("other")],
			own_tools: vec!["codex".into(), "mine".into()],
			..AgentSettings::default()
		};
		let before = discrete(&settings);
		let mut claims = claims(&[Some("mine"), None]);
		// Through no id and a built-in's, the entry stays under the last free
		// one.
		type_id(&mut settings, &mut claims, 0, "codex-local");
		assert_eq!(settings.own_tools, ["codex", "codex-local"]);
		assert_eq!(claims.owns[0].as_deref(), Some("codex-local"));
		// Never another custom agent's id.
		type_id(&mut settings, &mut claims, 0, "other");
		assert_eq!(settings.own_tools, ["codex", "othe"]);
		// Its switch flips only its own entry; a taken id can't turn it on.
		assert_eq!(claims.flip(&mut settings, 0), Some(false));
		assert_eq!(settings.own_tools, ["codex"]);
		assert_eq!(claims.owns[0], None);
		assert_eq!(claims.flip(&mut settings, 0), None);
		settings.custom[0].id = "mine".into();
		assert_eq!(claims.flip(&mut settings, 0), Some(true));
		assert_eq!(settings.own_tools, ["codex", "mine"]);
		assert_eq!(claims.owns[0].as_deref(), Some("mine"));
		// The ids typed never rebuild the page.
		assert_eq!(discrete(&settings), before);
	}

	#[test]
	fn a_row_never_takes_the_entry_another_row_holds_while_retyped() {
		let mut settings = AgentSettings {
			custom: vec![custom("alpha"), custom("beta")],
			own_tools: vec!["alpha".into(), "beta".into()],
			..AgentSettings::default()
		};
		let mut claims = claims(&[Some("alpha"), Some("beta")]);
		// Alpha's id is cleared: its entry stays put.
		type_id(&mut settings, &mut claims, 0, "");
		// Beta can't settle on the id alpha's entry still holds.
		type_id(&mut settings, &mut claims, 1, "alpha");
		assert_eq!(claims.owns[1].as_deref(), Some("alph"));
		// Alpha moving on leaves beta's entry, and frees the id.
		type_id(&mut settings, &mut claims, 0, "gamma");
		assert_eq!(settings.own_tools, ["gamma", "alph"]);
		type_id(&mut settings, &mut claims, 1, "alpha");
		assert_eq!(settings.own_tools, ["gamma", "alpha"]);
		// Removing a row takes out its entry only.
		assert!(claims.remove(&mut settings, 0));
		assert_eq!(settings.own_tools, ["alpha"]);
		assert_eq!(claims.owns, [Some("alpha".to_owned())]);
	}

	#[test]
	fn renaming_onto_a_listed_id_lists_it_once() {
		let mut agents = vec![String::from("codex"), String::from("mine2")];
		rename_agent(&mut agents, "mine2", "codex");
		assert_eq!(agents, ["codex"]);
		rename_agent(&mut agents, "absent", "x");
		assert_eq!(agents, ["codex"]);
	}
}
