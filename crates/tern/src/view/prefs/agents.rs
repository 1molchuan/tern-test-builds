//! The Agents page: Default (what agent blocks run, where they open),
//! Notifications (which agent events post a system notification while Tern
//! is in the background, and on a phone whether they reach it while Tern is
//! closed and whether the Lock Screen shows what the agents do);
//! on desktop also ACP chats (typed agent CLIs open as ACP chats, Claude's
//! thinking), a group per built-in agent (its CLI and adapter, whether it
//! opens as one and uses its own file and terminal tools), Custom agents
//! (the user's own ACP commands) and MCP servers (what agents' sessions
//! get).
//!
//! Agent rows read [`crate::agents::Agents`], which detects off the UI
//! thread; the page rebuilds when its answer or an install changes
//! ([`super::Prefs`]' key).

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use std::cell::RefCell;
use std::{collections::BTreeMap, rc::Rc};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use stencil_acp::catalog::{Agent, Launch, Source};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use stencil_kit::prefs::actions;
use stencil_kit::{
	MenuItem,
	prefs::{self as kit, row, section, segmented, switch, text},
};
use stencil_tern_icons::Icon;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use stencil_ui::{Event, NodeId, Ui};
use stencil_ui::{EventKind, ui};

use super::{At, Tern};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use crate::settings::agents::{CustomAgent, McpServer};
use crate::{
	settings::{
		AgentPlacement, DEFAULT_AGENT,
		agents::{AgentSettings, McpTransport},
	},
	view::{commands::Command, keymap::command_label as key, menus},
};

/// The agents section the host rows edit: the focused tab's host's, which
/// runs the agents typed in its shells (all but the notifications are host
/// preferences: [`crate::settings::side`]).
fn host_agents(app: &mut Tern) -> &mut AgentSettings {
	&mut super::remote::settings(app, At::Host).agents
}

/// Builds the page.
pub fn build(app: &mut Tern) {
	default(app);
	notifications(app);
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	acp_chats(app);
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	custom_list(app);
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	let (omp, found) = {
		let _ = app;
		(true, Vec::new())
	};
	let sub = if omp {
		String::new()
	} else {
		String::from("not found")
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
	let sec = section(app, "Default");
	let choices = choices(app);
	let command = app.session.settings.agent_command.clone();
	let shown = chosen(&choices, &command).map_or_else(|| String::from("Custom"), str::to_owned);
	let custom = shown == "Custom";
	let ctl = row(
		app,
		sec,
		"Agent",
		&format!("What agent blocks ({}) run.", key(Command::NewAgentBlock, "cmd+shift+a")),
	);
	let choices: Rc<[(String, String, String)]> = choices.into();
	let ui = &mut app.ui;
	let r = ui!(ui, ctl =>
		<button class="btn sm pf-pick" aria-label="Agent" aria-haspopup="menu">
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
		let item = MenuItem::new("Custom command…");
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
			"Agent command",
			"What agent blocks run through the shell.",
			DEFAULT_AGENT,
			|s| s.agent_command.clone(),
			|s, v| s.agent_command = v,
		);
	}
	segmented(
		app,
		sec,
		"Agent opens",
		"Where a new agent block goes. Replace takes the tab's only pane when it is a shell idle at \
		 its prompt, and splits otherwise.",
		&[
			(AgentPlacement::Split, "Split"),
			(AgentPlacement::ReplaceIfAlone, "Replace"),
			(AgentPlacement::NewTab, "New tab"),
		],
		|s| s.agent_placement,
		|s, v| s.agent_placement = v,
	);
}

/// Notifications: which agent events post a system notification while Tern
/// is not the active app ([`crate::view::notices`]).
fn notifications(app: &mut Tern) {
	let sec = section(app, "Notifications");
	switch(
		app,
		sec,
		"Needs attention",
		"While Tern is in the background, an agent waiting for you (blocked or asking) posts a \
		 system notification. Clicking it goes to the agent's pane.",
		|s| s.agents.notify_needs_attention,
		|s, v| s.agents.notify_needs_attention = v,
	);
	switch(
		app,
		sec,
		"Turn finished",
		"While Tern is in the background, an agent finishing or failing its turn posts a system \
		 notification.",
		|s| s.agents.notify_turn_finished,
		|s, v| s.agents.notify_turn_finished = v,
	);
	#[cfg(not(target_arch = "wasm32"))]
	if crate::view::push::live_offered(app) {
		switch(
			app,
			sec,
			"Live Activity",
			"While agents on a connected computer work and Tern is not in front, the Lock Screen \
			 shows what they are doing, and lets you allow or deny what one asks. Needs one of the \
			 notifications above.",
			|s| s.agents.live_activity,
			|s, v| s.agents.live_activity = v,
		);
	}
	#[cfg(not(target_arch = "wasm32"))]
	if let Some(line) = push_line(app) {
		let ctl = row(app, sec, "While Tern is closed", &line);
		if let Some(status) = app.ui.parent(ctl) {
			app.ui.add_class(status, "push-status");
		}
	}
}

/// What the Notifications section says about notifications reaching a phone
/// while Tern is closed ([`crate::view::push::status`]); `None` on a
/// desktop, which no push service reaches.
#[cfg(not(target_arch = "wasm32"))]
pub fn push_line(app: &Tern) -> Option<String> {
	crate::view::phone::client(app).then(|| crate::view::push::status(app).line())
}

/// ACP chats: typed agent CLIs open as ACP chats (`auto_acp`); then a group
/// per built-in agent under its name: its CLI, adapter and install, whether
/// it opens as an ACP chat (`keep_tui`) and whether it uses its own tools
/// (`own_tools`), each on its own labeled row.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn acp_chats(app: &mut Tern) {
	let sec = section(app, "ACP chats");
	switch(
		app,
		sec,
		"Open agent commands as ACP chats",
		"Typing claude, codex or copilot in a new Tern shell opens it in Tern's chat over ACP. \
		 `command claude` runs its own interface.",
		|s| s.agents.auto_acp,
		|s, v| s.agents.auto_acp = v,
	);
	switch(
		app,
		sec,
		"Show Claude's thinking",
		"Claude's chat shows a summary of its reasoning as it works. MAX_THINKING_TOKENS=0 in the \
		 environment turns thinking off.",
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
		let found = agent
			.cli_path
			.as_ref()
			.map_or_else(|| String::from("Not installed"), |p| format!("Found at {}", p.display()));
		let adapter = match (&agent.launch, &agent.installed) {
			(Launch::Npm { .. }, Some(installed)) => format!(" · adapter {}", installed.version),
			(Launch::Npm { .. }, None) => String::from(" · adapter installs on first use"),
			_ => String::new(),
		};
		let name = &agent.name;
		let sec = section(app, name);
		let ctl = agent_row(app, sec, &agent, &format!("{found}{adapter}"));
		super::remote::place_key(app, ctl, "agents.keep_tui");
		let label = format!("Open {name} as an ACP chat");
		let ctl = row(
			app,
			sec,
			&label,
			&format!(
				"Typing {} in a new Tern shell opens Tern's chat. Off, it runs {name}'s own interface.",
				agent.id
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
			&format!("Use {name}'s own file and terminal tools"),
			&format!(
				"In its ACP chat, {name} reads and edits files and runs commands itself instead of \
				 through Tern."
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn own_tools_switch(
	ui: &mut Ui<Tern>,
	ctl: NodeId,
	name: &str,
	on: bool,
	flip: impl Fn(&mut AgentSettings) -> Option<bool> + 'static,
) {
	let label = format!("Use {name}'s own file and terminal tools");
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn agent_row(app: &mut Tern, sec: NodeId, agent: &Agent, hint: &str) -> NodeId {
	let job = app.session.agents.job(&agent.id).cloned();
	let hint = match job.as_ref().and_then(|j| j.error.as_deref()) {
		Some(error) => error.to_owned(),
		None => hint.to_owned(),
	};
	let ctl = actions(app, sec, "Command line tool", &hint);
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
			"Update"
		} else {
			"Install"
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
			}}>"Remove"</button>
		);
	}
	ctl
}

/// Custom agents: the user's own ACP commands (desktop; wasm and iOS show
/// only Default). The Custom agents list editor.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn custom_list(app: &mut Tern) {
	let sec = section(app, "Custom agents");
	let ctl = actions(
		app,
		sec,
		"Agents",
		"Commands that speak ACP over stdio. Environment variables are set in settings.json.",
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
	kit::EditableList::add(ui, ctl, Icon::Plus, "Add", |app: &mut Tern| {
		let custom = &mut host_agents(app).custom;
		let id = (1..=custom.len() + 1)
			.map(|n| format!("agent-{n}"))
			.find(|id| !custom.iter().any(|a| a.id == *id))
			.unwrap_or_default();
		custom.push(CustomAgent {
			id,
			name: String::from("My agent"),
			command: String::new(),
			args: Vec::new(),
			env: BTreeMap::new(),
		});
		kit::refresh(app);
		kit::save(app, At::Host);
	});
	let list = kit::EditableList::mount(ui, sec, agents.len(), "No custom agents.");
	ui.add_class(list.root, "pf-db-list");
	for (i, agent) in agents.iter().enumerate() {
		let (claims_id, claims_remove) = (Rc::clone(&claims), Rc::clone(&claims));
		let row = list.row(ui, "pf-db-ft");
		let r = ui!(ui, row =>
				<div class="pf-db-ft-in">
					<input ref=name class="pf-in" placeholder="Name" autocomplete="off" spellcheck="false"
						aria-label="Name"
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit(app, i, |a| a.name = v);
						}}/>
					<input ref=id class="pf-in mono" placeholder="Id" autocomplete="off" spellcheck="false"
						aria-label="Id"
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit(app, i, |a| a.id = v);
							let agents = host_agents(app);
							if claims_id.borrow_mut().follow_id(agents, i) {
								// The row's switch already shows it.
								super::seen(app);
							}
						}}/>
					<input ref=command class="pf-in mono" placeholder="Command" autocomplete="off" spellcheck="false"
						aria-label="Command"
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit(app, i, |a| a.command = v);
						}}/>
					<input ref=args class="pf-in mono" placeholder="Arguments" autocomplete="off" spellcheck="false"
						aria-label="Arguments"
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = split_args(app.ui.input_value(ev.current));
							edit(app, i, |a| a.args = v);
						}}/>
					<div ref=btns class="pf-btns"/>
				</div>
		);
		kit::EditableList::action(ui, row, Icon::Trash, "Remove", "Remove", move |app: &mut Tern| {
			let agents = host_agents(app);
			if claims_remove.borrow_mut().remove(agents, i) {
				kit::refresh(app);
				kit::save(app, At::Host);
			}
		});
		let name = if agent.name.trim().is_empty() {
			"the agent"
		} else {
			agent.name.as_str()
		};
		let on = claims.borrow().owns[i].is_some();
		let claims = Rc::clone(&claims);
		own_tools_switch(ui, r.btns, name, on, move |agents| claims.borrow_mut().flip(agents, i));
		ui.set_input_value(r.name, &agent.name);
		ui.set_input_value(r.id, &agent.id);
		ui.set_input_value(r.command, &agent.command);
		ui.set_input_value(r.args, &join_args(&agent.args));
	}
}

/// MCP servers: what agents' sessions get, each with its transport, the
/// agents it goes to and a switch (desktop).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn mcp_list(app: &mut Tern) {
	let sec = section(app, "MCP servers");
	let ctl = actions(
		app,
		sec,
		"Servers",
		"Tools agents get in Tern's chat. Environment variables and headers are set in \
		 settings.json; ${VAR} reads the environment.",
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
	kit::EditableList::add(ui, ctl, Icon::Plus, "Add", |app: &mut Tern| {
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
	});
	let list = kit::EditableList::mount(ui, sec, servers.len(), "No MCP servers.");
	ui.add_class(list.root, "pf-db-list");
	for (i, server) in servers.iter().enumerate() {
		let on = server.enabled;
		let row = list.row(ui, "pf-db-ft");
		let r = ui!(ui, row =>
				<div ref=fields class="pf-db-ft-in">
					<input ref=name class="pf-in" placeholder="Name" autocomplete="off" spellcheck="false"
						aria-label="Name"
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							edit_mcp(app, i, |s| s.name = v);
						}}/>
				</div>
		);
		kit::EditableList::action(ui, row, Icon::Trash, "Remove", "Remove", move |app: &mut Tern| {
			let mcp = &mut host_agents(app).mcp;
			if i < mcp.len() {
				mcp.remove(i);
				kit::refresh(app);
				kit::save(app, At::Host);
			}
		});
		ui.set_input_value(r.name, &server.name);
		let fields = r.fields;
		match &server.transport {
			McpTransport::Stdio { command, args, .. } => {
				let input = ui!(ui, fields =>
					<input class="pf-in mono" placeholder="Command" autocomplete="off" spellcheck="false"
						aria-label="Command"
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
					<input class="pf-in mono" placeholder="Arguments" autocomplete="off" spellcheck="false"
						aria-label="Arguments"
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
					<input class="pf-in mono" placeholder="https://…" autocomplete="off" spellcheck="false"
						aria-label="URL"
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
				<button ref=transport class="btn sm pf-pick" aria-label="Transport" aria-haspopup="menu">
					<span class="v">{transport}</span><i:chev/>
				</button>
				<button ref=agents class="btn sm pf-pick" aria-label="Agents" aria-haspopup="menu">
					<span class="v">{who}</span><i:chev/>
				</button>
			</div>
		);
		stencil_ui::Component::mount(
			stencil_kit::Switch::default()
				.checked(on)
				.aria_label("Enabled")
				.title("Enabled")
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
			let all = MenuItem::new("All agents");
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn transport_name(label: &str) -> &'static str {
	match label {
		"http" => "HTTP",
		"sse" => "SSE",
		_ => "Stdio",
	}
}

/// Which agents a server goes to, by name from `catalog` (id, name).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn served(agents: &[String], catalog: &[(String, String)]) -> String {
	if agents.is_empty() {
		return String::from("All agents");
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn toggle_agent(agents: &mut Vec<String>, id: &str) {
	if let Some(at) = agents.iter().position(|listed| listed == id) {
		agents.remove(at);
	} else {
		agents.push(id.to_owned());
	}
}

/// The `own_tools` entries the Custom agents rows hold, shared by the rows
/// so one row never claims an id another still holds while it is retyped.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
struct Claims {
	/// Each row's own `own_tools` entry (the id it last settled on, when it
	/// uses its own tools), by row.
	owns: Vec<Option<String>>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn edit(app: &mut Tern, i: usize, f: impl FnOnce(&mut CustomAgent)) {
	if let Some(agent) = host_agents(app).custom.get_mut(i) {
		f(agent);
		kit::save_soon(app, At::Host);
	}
}

/// `typed` split on whitespace, `"…"` keeping what it holds as one
/// argument.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))))]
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
		let headers = BTreeMap::from([(String::from("Authorization"), String::from("Bearer x"))]);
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
		let catalog = [(String::from("claude"), String::from("Claude Code"))];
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
			name:    String::from("Mine"),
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
