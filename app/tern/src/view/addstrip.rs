//! The New tab button's block strip.
//!
//! A click on + opens a new tab, holding what new tabs open (a terminal, an
//! agent, or the block chooser, `super::chooser`); a pane dropped on + moves
//! into a new tab of its own (`panedrag::attach_space`), and files dropped on
//! it open each in a new tab (`files::drag::attach_new_tab`). Holding it, its
//! secondary press, resting the pointer on it, or ↓ / → while it has focus
//! stretches an icon-only strip out of it: the blocks a new tab can hold
//! (terminal, agents, files, browser, …), each opening its block in a tab
//! of its own ([`open_block`]).
//! The first, the terminal ([`LEAD`]), is + itself while the strip is out:
//! it turns into the terminal's icon and opens one. Next to it stands the
//! unified Agents button (`Icon::Users`): resting the pointer on it (or
//! pressing it / ↓) extends a bridged column downward (`#tb-agents`,
//! `-stencil-bridge`) listing the machine's available agents (`omp` and each
//! detected ACP agent). Clicking an agent opens it in a new tab; dragging an
//! agent row (or any other strip icon) onto a pane opens that block on the
//! side of the pane the drop overlay shows ([`land`]; the drag is
//! `panedrag`'s). Esc, input elsewhere, or (when hovering opened it) the
//! pointer leaving folds it back. The morph itself is CSS
//! (`styles/layouts.css`, `.tb-add.open`, `.tb-blocks.open`,
//! `.tb-agents.open`).

use std::borrow::Cow;

use stencil_i18n::tr;
use stencil_icons::IconHandle;
use stencil_math::Vec2;
use stencil_ui::{
	Document, Event, EventKind, Key, NodeId, PointerButton, ScrollBlock, Tag, TimerId,
	input::HoverWatch,
	placement::Side,
	top_layer::{Anchor, AnchorGeometry, AnchorPlacement, AnchorSizing, InputTrap, LayerTier},
	ui,
};
use tern_icons::Icon;

use super::{
	Tern,
	commands::Command,
	panedrag::{self, Dragged},
};
use crate::{layout::Dir, session::Landing, settings::DEFAULT_AGENT};

/// How long a press on + is held before the strip opens (ms).
const HOLD_MS: f64 = 400.0;

/// How long the pointer rests on + before the strip opens (ms).
const HOVER_MS: f64 = 600.0;

/// How long a hover-opened strip stays after the pointer left + and the
/// strip, so it can come back (ms). On its way from + into the strip, +
/// stays hovered (the strip is its aim target).
const LEAVE_MS: f64 = 250.0;

/// How long the pointer rests on the unified Agents icon before the
/// downward list extends (ms).
const AGENTS_HOVER_MS: f64 = 120.0;

/// How long a hover-opened agents list stays after the pointer leaves both
/// the Agents icon and the list (ms).
const AGENTS_LEAVE_MS: f64 = 160.0;

/// Exit transition duration for `#tb-agents` before demoting and hiding (ms).
const AGENTS_EXIT_MS: f64 = 160.0;

/// Drag payload prefix for an agent row from the downward list.
const AGENT_PAYLOAD_PREFIX: &str = "agent:";

/// Blocks shared with the chooser. After the terminal, the strip offers
/// the unified Agents menu (detected local/host agents), while the chooser
/// offers the user's configured default agent.
pub const BLOCKS: [(&str, Command); 11] = [
	("stage.addstrip.terminal", Command::NewShellBlock),
	("stage.crumbs.files", Command::NewFilesBlock),
	("stage.addstrip.browser", Command::NewBrowserBlock),
	("stage.addstrip.note", Command::NewNote),
	("stage.addstrip.database", Command::NewMemoryDatabase),
	("stage.addstrip.notebook", Command::NewNotebook),
	("stage.addstrip.board", Command::NewBoardBlock),
	("stage.addstrip.canvas", Command::NewCanvasBlock),
	("stage.addstrip.task_manager", Command::NewTaskManagerBlock),
	("stage.addstrip.screen", Command::NewScreenBlock),
	("stage.addstrip.git", Command::NewGitBlock),
];

/// The block + turns into while the strip is out, what a new tab holds by
/// default: the terminal.
const LEAD: (&str, Command) = BLOCKS[0];

/// What a strip button or agent-list row opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
	/// A block opened by its regular command.
	Command(Command),
	/// A specific agent by id (`"omp"`, `"claude"`, `"codex"`, custom ACP id,
	/// …).
	Agent(String),
}

impl Block {
	/// The block's drag payload, without the `tern-block:` prefix.
	pub fn id(&self) -> Cow<'static, str> {
		match self {
			Self::Command(command) => Cow::Borrowed(command.id()),
			Self::Agent(id) => Cow::Owned(format!("{AGENT_PAYLOAD_PREFIX}{id}")),
		}
	}

	/// Only accept blocks offered by the strip (or valid agent ids), never
	/// arbitrary commands.
	pub fn from_id(id: &str) -> Option<Self> {
		if id == "new_omp_block" {
			return Some(Self::Agent(String::from("omp")));
		}
		if let Some(agent) = id.strip_prefix(AGENT_PAYLOAD_PREFIX) {
			return crate::settings::agents::valid_id(agent).then(|| Self::Agent(agent.to_owned()));
		}
		BLOCKS
			.iter()
			.find(|(_, command)| command.id() == id)
			.map(|&(_, command)| Self::Command(command))
	}
}

/// One agent offered in the downward list.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AgentEntry {
	id:   String,
	name: String,
	icon: Icon,
}

/// The command run to open agent `id` in a new agent block.
fn agent_command(id: &str) -> String {
	if id == "omp" {
		return String::from(DEFAULT_AGENT);
	}
	#[cfg(desktop)]
	{
		crate::agents::acp_command(id)
	}
	#[cfg(not(desktop))]
	{
		format!("tern acp {id}")
	}
}

/// The monochrome/brand icon representing agent `id` in the downward list.
fn agent_icon(id: &str) -> Icon {
	if let Some((_, icon)) = tern_surface::kinds::mention::agent(id) {
		return icon;
	}
	match crate::program::Program::named(id) {
		crate::program::Program::Other => Icon::User,
		program => program.mark(),
	}
}

/// The agents currently available on the active session's host (on local
/// desktop: `omp` when installed, followed by every available ACP/custom
/// agent; on a connected remote host: its advertised available agents).
fn available_agents(app: &Tern) -> Vec<AgentEntry> {
	let mut out = Vec::new();
	let mut push = |id: &str, name: &str| {
		if !crate::settings::agents::valid_id(id) || out.iter().any(|e: &AgentEntry| e.id == id) {
			return;
		}
		out.push(AgentEntry { id: id.to_owned(), name: name.to_owned(), icon: agent_icon(id) });
	};
	let host = app.session.current_host();
	let info = app.session.host(host);
	let local = info.is_none_or(crate::session::hosts::Host::is_local);
	if local {
		#[cfg(desktop)]
		{
			if app.session.agents.omp() {
				push("omp", "omp");
			}
			for agent in app.session.agents.list().iter().filter(|a| a.available) {
				push(&agent.id, &agent.name);
			}
		}
		#[cfg(not(desktop))]
		{
			push("omp", "omp");
		}
	} else if let Some(host) = info
		&& host.link.state == crate::session::hosts::HostState::Connected
		&& let Some(prefs) = host.prefs.as_ref()
	{
		if prefs.available_agents.iter().any(|(id, _)| id == "omp") {
			push("omp", "omp");
		}
		for (id, name) in &prefs.available_agents {
			push(id, name);
		}
	}
	out
}

/// The strip's state.
#[derive(Default)]
pub struct AddStrip {
	/// The pending hold or hover timer.
	timer:             Option<TimerId>,
	/// The strip is out.
	open:              bool,
	/// Resting the pointer on + opened it: it folds once the pointer leaves
	/// both.
	hovered:           bool,
	/// A held press opened it: the release's click opens no tab.
	held:              bool,
	/// The pointer is over + or the strip (including `#tb-agents`).
	over:              bool,
	/// The New tab button.
	button:            Option<NodeId>,
	/// Its icon: + while the strip is folded, [`LEAD`]'s while it is out.
	icon:              Option<IconHandle>,
	/// The strip.
	strip:             Option<NodeId>,
	/// The unified Agents icon button inside `strip`.
	agents_btn:        Option<NodeId>,
	/// The bridged downward agents dropdown (`#tb-agents`), mounted in `strip`.
	agents_menu:       Option<NodeId>,
	/// The inner scrollable list inside `#tb-agents`.
	agents_list:       Option<NodeId>,
	/// The direct command buttons in `strip`, in display order (after Agents).
	command_btns:      Vec<(NodeId, Command)>,
	/// The agents dropdown is open.
	agents_open:       bool,
	/// Opened explicitly by click or keyboard.
	agents_pinned:     bool,
	/// The pointer is over `agents_btn`.
	agents_btn_over:   bool,
	/// The pointer is over `#tb-agents`.
	agents_menu_over:  bool,
	/// Pending hover-open timer for `#tb-agents`.
	agents_timer:      Option<TimerId>,
	/// Pending exit-hide timer for `#tb-agents`.
	agents_exit_timer: Option<TimerId>,
	/// The agents currently rendered in `#tb-agents`.
	agents:            Vec<AgentEntry>,
}

/// Fills `strip` with the unified Agents trigger, the other block icons
/// (besides [`LEAD`]), and `#tb-agents`.
///
/// Also wires New tab button `button` with icon `icon` (`click` remains its
/// click handler).
pub fn mount(ui: &mut Document, button: NodeId, icon: IconHandle, strip: NodeId) -> AddStrip {
	let agents_label = tr!("core.palette_group.agents");
	let agents_btn = ui.create(Tag::Button);
	ui.append(strip, agents_btn);
	ui!(patch ui, agents_btn =>
		<button class="icon-btn tb-blk tb-agents-btn" style:--i={0}
			aria-label={&*agents_label} title={&*agents_label}
			aria-haspopup="menu" aria-controls="tb-agents" aria-expanded="false"
			on:pointerenter={|doc, _| super::defer_tracked(doc, enter_agents_btn)}
			on:pointerleave={|doc, _| super::defer_tracked(doc, leave_agents_btn)}
			on:click={|doc, _| super::defer_tracked(doc, click_agents_btn)}/>
	);
	IconHandle::mount(Icon::Users, ui, agents_btn);

	let mut command_btns = Vec::with_capacity(BLOCKS.len().saturating_sub(1));
	for (i, &(key, command)) in BLOCKS[1..].iter().enumerate() {
		let name = tr!(key);
		let tip = title(&name, command);
		let btn = ui.create(Tag::Button);
		ui.append(strip, btn);
		ui!(patch ui, btn =>
			<button class="icon-btn tb-blk" style:--i={i + 1} aria-label={name} title={tip}
				on:pointerenter={|doc, _| super::defer_tracked(doc, enter_other_block)}
				on:pointerdown={move |doc, ev| {
					let ev = ev.clone();
					super::defer_tracked(doc, move |app| {
						panedrag::arm(app, Dragged::Block(Block::Command(command)), &ev);
					});
				}}
				on:click={move |doc, _| {
					super::defer(doc, move |app| choose(app, Block::Command(command)));
				}}/>
		);
		IconHandle::mount(command.icon(), ui, btn);
		command_btns.push((btn, command));
	}

	let mut agents_list = None;
	let agents_menu = ui!(retain ui, strip =>
		<div id="tb-agents" class="tb-agents" role="menu"
			aria-label={tr!("core.palette_group.agents")} hidden inert>
			<div ref={&mut agents_list} class="tb-agents-list"/>
		</div>
	);
	let agents_list = agents_list.expect("mounted agents list");

	ui.on_event(agents_list, EventKind::PointerDown, |doc, ev| {
		let Some(id) = row_agent_id(doc, ev.target) else {
			return;
		};
		let ev = ev.clone();
		super::defer_tracked(doc, move |app| {
			panedrag::arm(app, Dragged::Block(Block::Agent(id)), &ev);
		});
	});
	ui.on_event(agents_list, EventKind::Click, |doc, ev| {
		let Some(id) = row_agent_id(doc, ev.target) else {
			return;
		};
		super::defer(doc, move |app| choose(app, Block::Agent(id)));
	});

	// Safe triangles: heading from + into the strip keeps + hovered; heading
	// from the unified Agents icon down into `#tb-agents` keeps Agents hovered
	// so crossing the bridge gap or grazing neighbors never closes it.
	ui.set_aim_host(strip, Some(button));
	ui.set_aim_host(agents_menu, Some(agents_btn));
	ui.set_attr(strip, "id", "tb-blocks");
	ui.set_attr(strip, "inert", true);
	ui.set_attr(button, "aria-haspopup", "true");
	ui.set_attr(button, "aria-controls", "tb-blocks");
	ui.set_attr(button, "aria-expanded", "false");
	ui.on_layer_dismiss(strip, |doc| super::defer_tracked(doc, close));
	ui.on_layer_dismiss(agents_menu, |doc| {
		super::defer_tracked(doc, |app| close_agents(app, true));
	});
	ui.on_event(button, EventKind::PointerDown, press);
	ui.on_event(button, EventKind::PointerEnter, |doc, _| {
		super::defer_tracked(doc, enter_other_block);
	});
	for kind in [EventKind::PointerUp, EventKind::PointerCancel] {
		ui.on_event(button, kind, |doc, _| super::defer_tracked(doc, stop_timer));
	}
	ui.on_event(agents_menu, EventKind::PointerEnter, |doc, _| {
		super::defer_tracked(doc, enter_agents_menu);
	});
	ui.on_event(agents_menu, EventKind::PointerLeave, |doc, _| {
		super::defer_tracked(doc, leave_agents_menu);
	});
	ui.on_event(agents_menu, EventKind::KeyDown, move |doc, ev| {
		key_agents(doc, button, strip, agents_btn, agents_menu, agents_list, ev);
	});
	for node in [button, strip] {
		ui.on_event(node, EventKind::KeyDown, move |doc, ev| {
			key(doc, button, strip, agents_btn, agents_menu, ev);
		});
		ui.on_event(node, EventKind::PointerEnter, |doc, _| super::defer_tracked(doc, enter));
		ui.on_event(node, EventKind::PointerLeave, |doc, _| {
			super::defer_tracked(doc, |app| {
				app.tabbar.add.over = false;
				stop_timer(app);
				leave(app);
			});
		});
	}
	AddStrip {
		button: Some(button),
		icon: Some(icon),
		strip: Some(strip),
		agents_btn: Some(agents_btn),
		agents_menu: Some(agents_menu),
		agents_list: Some(agents_list),
		command_btns,
		..AddStrip::default()
	}
}

/// The agent id of the `.tb-agent` row holding `target`, if any.
fn row_agent_id(doc: &Document, target: NodeId) -> Option<String> {
	let row = doc.closest(target, ".tb-agent")?;
	doc.attr(row, "data-agent")?.text().map(Cow::into_owned)
}

/// Whether the strip is out.
pub const fn is_open(app: &Tern) -> bool {
	app.tabbar.add.open
}

/// Folds the downward agents list immediately when a drag starts from it,
/// so the terminal panes underneath stay unobstructed.
pub fn close_agents_on_drag(app: &mut Tern) {
	close_agents(app, false);
}

/// A block's tooltip: its name, with its command's keys when it has some.
fn title(name: &str, command: Command) -> String {
	let keys = command.shortcut();
	if keys.is_empty() {
		name.to_owned()
	} else {
		format!("{name}  {keys}")
	}
}

/// A click on +: a new tab after the last one; while the strip is out, + is
/// [`LEAD`]'s icon, which it opens in a tab of its own.
pub fn click(app: &mut Tern, _: &mut Event) {
	if std::mem::take(&mut app.tabbar.add.held) {
		return;
	}
	if app.tabbar.add.open {
		choose(app, Block::Command(LEAD.1));
	} else {
		open_block(app, Block::Command(Command::NewTab), Landing::Tab);
	}
}

/// A press on +: the secondary button (⌃ on macOS) opens the strip now, the
/// primary one once held [`HOLD_MS`]; with the strip out, it may start
/// dragging [`LEAD`] as the strip's icons do.
fn press(doc: &mut Document, ev: &mut Event) {
	if ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary) {
		ev.stop();
		super::defer_tracked(doc, |app| {
			app.tabbar.add.held = false;
			open(app, false);
		});
		return;
	}
	let ev = ev.clone();
	super::defer_tracked(doc, move |app| arm(app, &ev));
}

fn arm(app: &mut Tern, ev: &Event) {
	app.tabbar.add.held = false;
	stop_timer(app);
	if ev.button != PointerButton::Primary {
		return;
	}
	if app.tabbar.add.open {
		panedrag::arm(app, Dragged::Block(Block::Command(LEAD.1)), ev);
		return;
	}
	let Some(button) = app.tabbar.add.button else {
		return;
	};
	let timer = app.ui.after_for(button, HOLD_MS, |doc| {
		super::defer_tracked(doc, |app| {
			app.tabbar.add.timer = None;
			app.tabbar.add.held = true;
			open(app, false);
		});
	});
	app.tabbar.add.timer = Some(timer);
}

/// The pointer came over + or the strip: resting on + opens it after
/// [`HOVER_MS`].
fn enter(app: &mut Tern) {
	app.tabbar.add.over = true;
	if app.tabbar.add.timer.is_some() || app.tabbar.add.open {
		return;
	}
	let Some(button) = app.tabbar.add.button else {
		return;
	};
	let timer = app.ui.after_for(button, HOVER_MS, |doc| {
		super::defer_tracked(doc, |app| {
			app.tabbar.add.timer = None;
			if app.tabbar.add.over && !app.tabbar.add.open {
				open(app, true);
			}
		});
	});
	app.tabbar.add.timer = Some(timer);
}

/// The pointer left + or the strip: a hover-opened strip folds once the
/// pointer is over neither.
fn leave(app: &mut Tern) {
	if !app.tabbar.add.hovered || !app.tabbar.add.open {
		return;
	}
	let Some(button) = app.tabbar.add.button else {
		return;
	};
	app.ui.debounce(button, LEAVE_MS, |doc| {
		super::defer_tracked(doc, |app| {
			let add = &app.tabbar.add;
			if add.open && add.hovered && !add.over {
				close(app);
			}
		});
	});
}

/// Cancels the pending hold or hover timer for the strip.
fn stop_timer(app: &mut Tern) {
	let Some(timer) = app.tabbar.add.timer.take() else {
		return;
	};
	if let Some(button) = app.tabbar.add.button {
		app.ui.cancel_timer_for(button, timer);
	}
}

/// Cancels the pending hover-open timer for `#tb-agents`.
fn stop_agents_timer(app: &mut Tern) {
	let Some(timer) = app.tabbar.add.agents_timer.take() else {
		return;
	};
	if let Some(btn) = app.tabbar.add.agents_btn {
		app.ui.cancel_timer_for(btn, timer);
	}
}

/// Cancels the pending exit-hide timer for `#tb-agents`.
fn stop_agents_exit_timer(app: &mut Tern) {
	let Some(timer) = app.tabbar.add.agents_exit_timer.take() else {
		return;
	};
	if let Some(menu) = app.tabbar.add.agents_menu {
		app.ui.cancel_timer_for(menu, timer);
	}
}

/// Pointer entered the unified Agents icon: open `#tb-agents` after a brief
/// hover-intent delay.
fn enter_agents_btn(app: &mut Tern) {
	app.tabbar.add.agents_btn_over = true;
	if !app.tabbar.add.open || app.tabbar.add.agents_open || app.tabbar.add.agents_timer.is_some() {
		return;
	}
	let Some(btn) = app.tabbar.add.agents_btn else {
		return;
	};
	let timer = app.ui.after_for(btn, AGENTS_HOVER_MS, |doc| {
		super::defer_tracked(doc, |app| {
			app.tabbar.add.agents_timer = None;
			if app.tabbar.add.open && app.tabbar.add.agents_btn_over && !app.tabbar.add.agents_open {
				open_agents(app, false);
			}
		});
	});
	app.tabbar.add.agents_timer = Some(timer);
}

/// Pointer left the unified Agents icon.
fn leave_agents_btn(app: &mut Tern) {
	app.tabbar.add.agents_btn_over = false;
	stop_agents_timer(app);
	schedule_agents_leave(app);
}

/// Pointer entered another block icon in the strip (outside the safe triangle):
/// fold `#tb-agents` immediately so the sibling icon works cleanly.
fn enter_other_block(app: &mut Tern) {
	stop_agents_timer(app);
	if app.tabbar.add.agents_open {
		close_agents(app, false);
	}
}

/// Pointer entered `#tb-agents`.
fn enter_agents_menu(app: &mut Tern) {
	app.tabbar.add.agents_menu_over = true;
	stop_agents_timer(app);
}

/// Pointer left `#tb-agents`.
fn leave_agents_menu(app: &mut Tern) {
	app.tabbar.add.agents_menu_over = false;
	schedule_agents_leave(app);
}

/// Schedules folding `#tb-agents` after [`AGENTS_LEAVE_MS`] once the pointer
/// has left both the trigger button and the menu (unless pinned).
fn schedule_agents_leave(app: &mut Tern) {
	let add = &app.tabbar.add;
	if !add.agents_open || add.agents_pinned || add.agents_btn_over || add.agents_menu_over {
		return;
	}
	let Some(menu) = add.agents_menu else {
		return;
	};
	app.ui.debounce(menu, AGENTS_LEAVE_MS, |doc| {
		super::defer_tracked(doc, |app| {
			let add = &app.tabbar.add;
			if add.agents_open && !add.agents_pinned && !add.agents_btn_over && !add.agents_menu_over {
				close_agents(app, false);
			}
		});
	});
}

/// Clicking the unified Agents button: opens `#tb-agents` pinned when closed,
/// pins it when hover-opened, or folds it when already pinned.
fn click_agents_btn(app: &mut Tern) {
	stop_agents_timer(app);
	if !app.tabbar.add.open {
		return;
	}
	if app.tabbar.add.agents_open {
		if app.tabbar.add.agents_pinned {
			close_agents(app, false);
		} else {
			app.tabbar.add.agents_pinned = true;
		}
	} else {
		open_agents(app, true);
	}
}

/// Opens `#tb-agents` pinned and focuses the first agent row (keyboard ↓ / ↑).
fn open_agents_focus(app: &mut Tern) {
	if app.tabbar.add.agents_open {
		app.tabbar.add.agents_pinned = true;
	} else {
		open_agents(app, true);
	}
	if app.tabbar.add.agents_open
		&& let Some(list) = app.tabbar.add.agents_list
		&& let Some(&first) = app.ui.children(list).first()
	{
		focus_agent(&mut app.ui, list, first);
	}
}

/// Keep the focused row visible without scrolling the surrounding tab strip.
fn focus_agent(doc: &mut Document, list: NodeId, row: NodeId) {
	doc.focus(row);
	doc.scroll_into_view_within(row, list, ScrollBlock::Nearest);
}

/// Tracks the anchored placement side and flush edges so CSS squares the
/// joined corner and orients `-stencil-bridge` toward the Agents button.
fn on_agents_anchor(doc: &mut Document, menu: NodeId, at: AnchorGeometry) {
	let above = at.side == Side::Above;
	let flush_left = (at.bounds.x - at.reference.x).abs() < 1.5;
	let flush_right = (at.bounds.right() - at.reference.right()).abs() < 1.5;
	doc.toggle_class(menu, "above", above);
	doc.toggle_class(menu, "flush-left", flush_left);
	doc.toggle_class(menu, "flush-right", flush_right);
	if let Some(btn) = doc
		.parent(menu)
		.and_then(|strip| doc.children(strip).first().copied())
		.filter(|&n| doc.has_class(n, "tb-agents-btn"))
	{
		doc.toggle_class(btn, "agents-above", above);
	}
}

/// Extends `#tb-agents` from the unified Agents button, populated with the
/// machine's currently available agents.
fn open_agents(app: &mut Tern, pinned: bool) {
	stop_agents_timer(app);
	stop_agents_exit_timer(app);
	let entries = available_agents(app);
	if entries.is_empty() {
		return;
	}
	let add = &app.tabbar.add;
	let (Some(btn), Some(menu), Some(list)) = (add.agents_btn, add.agents_menu, add.agents_list)
	else {
		return;
	};
	app.tabbar.add.agents = entries;
	let entries = &app.tabbar.add.agents;
	ui!(patch &mut app.ui, list =>
		<div class="tb-agents-list">
			for (i, entry) in entries.iter().enumerate(), key = entry.id.clone() {
				<button class="tb-agent" role="menuitem" type="button"
					style:--i={i} data-agent={entry.id.as_str()}>
					<span class="tb-ag-ico" aria-hidden="true"><i:{entry.icon}/></span>
					<span class="tb-ag-name">{entry.name.as_str()}</span>
				</button>
			}
		</div>
	);
	let zoom = super::zoom::factor(app);
	let dock = super::shell::layout(app) == Some(crate::settings::Layout::Dock);
	let gap = (if dock { 9.0 } else { 3.0 } * zoom).round();
	app.ui.remove_attr(menu, "hidden");
	app.ui.remove_attr(menu, "inert");
	app.ui.toggle_class(menu, "above", dock);
	app.ui.toggle_class(btn, "agents-above", dock);
	app.ui.add_class(btn, "agents-open");
	app.ui.add_class(menu, "open");
	app.ui.set_attr(btn, "aria-expanded", "true");
	// Suppress the icon button's tooltip while the menu itself is open.
	app.ui.remove_attr(btn, "title");
	HoverWatch::<()>::suppress_tooltip(&mut app.ui, btn, true);
	app.ui
		.show_top_layer(menu, LayerTier::Popover, InputTrap::None);
	app.ui.observe_layer_anchor(menu, on_agents_anchor);
	app.ui.set_layer_anchor_sizing(
		menu,
		Some(AnchorPlacement {
			anchor: Anchor::Node(btn),
			prefer: if dock { Side::Above } else { Side::Below },
			gap,
			margin: 8.0,
		}),
		AnchorSizing::Fit,
	);
	let add = &mut app.tabbar.add;
	add.agents_open = true;
	add.agents_pinned = pinned;
	app.edited();
}

/// Folds `#tb-agents` smoothly back into the Agents button; hides it once
/// its exit clip-path transition completes.
fn close_agents(app: &mut Tern, restore_focus: bool) {
	stop_agents_timer(app);
	stop_agents_exit_timer(app);
	let add = &app.tabbar.add;
	let (Some(btn), Some(menu)) = (add.agents_btn, add.agents_menu) else {
		return;
	};
	if !add.agents_open {
		return;
	}
	let had_focus = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.inclusive_ancestors(f).any(|n| n == menu));
	app.ui.retire_top_layer(menu);
	app.ui.remove_class(menu, "open");
	app.ui.remove_class(btn, "agents-open");
	app.ui.remove_class(btn, "agents-above");
	app.ui.set_attr(menu, "inert", true);
	app.ui.set_attr(btn, "aria-expanded", "false");
	app.ui
		.set_attr(btn, "title", tr!("core.palette_group.agents"));
	HoverWatch::<()>::suppress_tooltip(&mut app.ui, btn, false);
	let add = &mut app.tabbar.add;
	add.agents_open = false;
	add.agents_pinned = false;
	add.agents_menu_over = false;
	if restore_focus && had_focus {
		app.ui.focus(btn);
	}
	let timer = app.ui.after_for(menu, AGENTS_EXIT_MS, move |doc| {
		super::defer_tracked(doc, |app| {
			app.tabbar.add.agents_exit_timer = None;
			if !app.tabbar.add.agents_open
				&& let Some(menu) = app.tabbar.add.agents_menu
			{
				app.ui.hide_top_layer(menu);
				app.ui.set_attr(menu, "hidden", true);
			}
		});
	});
	app.tabbar.add.agents_exit_timer = Some(timer);
	app.edited();
}

/// Immediately hides `#tb-agents` when the entire strip closes.
fn close_agents_now(app: &mut Tern) {
	stop_agents_timer(app);
	stop_agents_exit_timer(app);
	let add = &mut app.tabbar.add;
	add.agents_open = false;
	add.agents_pinned = false;
	add.agents_btn_over = false;
	add.agents_menu_over = false;
	let (Some(btn), Some(menu)) = (add.agents_btn, add.agents_menu) else {
		return;
	};
	app.ui.hide_top_layer(menu);
	app.ui.set_layer_anchor(menu, None);
	app.ui.remove_class(menu, "open");
	app.ui.remove_class(menu, "above");
	app.ui.remove_class(menu, "flush-left");
	app.ui.remove_class(menu, "flush-right");
	app.ui.set_attr(menu, "inert", true);
	app.ui.set_attr(menu, "hidden", true);
	app.ui.remove_class(btn, "agents-open");
	app.ui.remove_class(btn, "agents-above");
	app.ui.set_attr(btn, "aria-expanded", "false");
	app.ui
		.set_attr(btn, "title", tr!("core.palette_group.agents"));
	HoverWatch::<()>::suppress_tooltip(&mut app.ui, btn, false);
}

/// The blocks that can open now, in the strip's order: + ([`LEAD`]), then
/// the strip's visible `.tb-blk` icons.
fn shown(ui: &Document, button: NodeId, strip: NodeId) -> Vec<NodeId> {
	let icons = ui
		.children(strip)
		.iter()
		.copied()
		.filter(|&n| ui.has_class(n, "tb-blk") && !ui.has_class(n, "off"));
	std::iter::once(button).chain(icons).collect()
}

/// Stretches the strip out of + (`hovered`: by resting the pointer on it),
/// + turning into [`LEAD`]. Input outside it and + folds it.
fn open(app: &mut Tern, hovered: bool) {
	stop_timer(app);
	let agents_available = !available_agents(app).is_empty();
	let add = &app.tabbar.add;
	let (Some(button), Some(icon), Some(strip)) = (add.button, add.icon, add.strip) else {
		return;
	};
	if let Some(agents_btn) = add.agents_btn {
		app.ui.toggle_class(agents_btn, "off", !agents_available);
	}
	let command_btns = add.command_btns.clone();
	for (child, command) in command_btns {
		let available = command.available(app);
		app.ui.toggle_class(child, "off", !available);
	}
	let (key, lead) = LEAD;
	let name = tr!(key);
	icon.show(&mut app.ui, lead.icon());
	app.ui.add_class(button, "open");
	app.ui.add_class(strip, "open");
	app.ui.remove_attr(strip, "inert");
	app.ui.set_attr(button, "aria-expanded", "true");
	app.ui.set_attr(button, "aria-label", name.clone());
	app.ui.set_attr(button, "title", title(&name, lead));
	app.ui
		.show_top_layer(strip, LayerTier::Popover, InputTrap::None);
	app.ui.set_layer_light_dismiss(strip, Some(button));
	let add = &mut app.tabbar.add;
	add.hovered = hovered;
	if !add.open {
		add.open = true;
		app.edited();
	}
}

/// Folds the strip back into +, handing focus back to + if it was inside.
fn close(app: &mut Tern) {
	stop_timer(app);
	close_agents_now(app);
	let add = &app.tabbar.add;
	let (Some(button), Some(icon), Some(strip)) = (add.button, add.icon, add.strip) else {
		return;
	};
	if !add.open {
		return;
	}
	app.ui.hide_top_layer(strip);
	let had_focus = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.inclusive_ancestors(f).any(|n| n == strip));
	app.ui.remove_class(button, "open");
	app.ui.remove_class(strip, "open");
	app.ui.set_attr(strip, "inert", true);
	icon.show(&mut app.ui, Command::NewTab.icon());
	app.ui.set_attr(button, "aria-expanded", "false");
	app.ui
		.set_attr(button, "aria-label", tr!("stage.addstrip.new_tab"));
	app.ui.set_attr(button, "title", Command::NewTab.title());
	let add = &mut app.tabbar.add;
	add.open = false;
	add.hovered = false;
	if had_focus {
		app.ui.focus(button);
	}
	// An auto-hidden column it held out may go back in now.
	super::sidebar::sync(app);
	app.edited();
}

/// Keys while focus is inside `#tb-agents`: ↑ ↓ Home End cycle rows,
/// ← → fold the menu and step to the adjacent strip icon, Esc folds back
/// to the Agents icon.
fn key_agents(
	doc: &mut Document,
	button: NodeId,
	strip: NodeId,
	agents_btn: NodeId,
	agents_menu: NodeId,
	agents_list: NodeId,
	ev: &mut Event,
) {
	if !doc.has_class(agents_menu, "open") {
		return;
	}
	let rows = doc.children(agents_list);
	if rows.is_empty() {
		return;
	}
	let at = doc
		.focused()
		.and_then(|f| rows.iter().position(|&n| n == f));
	let next = match ev.key {
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			super::defer_tracked(doc, |app| close_agents(app, true));
			return;
		},
		Some(Key::Down) => at.map_or(0, |i| (i + 1) % rows.len()),
		Some(Key::Up) => at.map_or(rows.len() - 1, |i| (i + rows.len() - 1) % rows.len()),
		Some(Key::Home) => 0,
		Some(Key::End) => rows.len() - 1,
		Some(Key::Left | Key::Right) => {
			ev.prevent();
			ev.stop();
			let dir = ev.key == Some(Key::Right);
			let items = shown(doc, button, strip);
			let target = items.iter().position(|&n| n == agents_btn).map(|i| {
				if dir {
					items[(i + 1) % items.len()]
				} else {
					items[(i + items.len() - 1) % items.len()]
				}
			});
			super::defer_tracked(doc, move |app| {
				close_agents(app, false);
				if let Some(target) = target {
					app.ui.focus(target);
				}
			});
			return;
		},
		_ => return,
	};
	ev.prevent();
	ev.stop();
	let row = rows[next];
	focus_agent(doc, agents_list, row);
}

/// Keys on + and in the strip: ↓ or → on + opens it, focus staying on +
/// (now [`LEAD`]); while it is out, ← → Home End move between + and the
/// strip's icons, ↓ / ↑ on the Agents icon opens its list, Esc folds it.
fn key(
	doc: &mut Document,
	button: NodeId,
	strip: NodeId,
	agents_btn: NodeId,
	agents_menu: NodeId,
	ev: &mut Event,
) {
	if doc.inclusive_ancestors(ev.target).any(|n| n == agents_menu) {
		return;
	}
	if !doc.has_class(strip, "open") {
		if matches!(ev.key, Some(Key::Down | Key::Right)) {
			ev.prevent();
			super::defer_tracked(doc, |app| open(app, false));
		}
		return;
	}
	let items = shown(doc, button, strip);
	let focused = doc.focused();
	if focused == Some(agents_btn) && matches!(ev.key, Some(Key::Down | Key::Up)) {
		ev.prevent();
		ev.stop();
		super::defer_tracked(doc, open_agents_focus);
		return;
	}
	let at = focused.and_then(|f| items.iter().position(|&n| n == f));
	let next = match (&ev.key, at) {
		(Some(Key::Escape), _) => {
			ev.prevent();
			ev.stop();
			super::defer_tracked(doc, close);
			return;
		},
		(Some(Key::Right), Some(i)) => (i + 1) % items.len(),
		(Some(Key::Left), Some(i)) => (i + items.len() - 1) % items.len(),
		(Some(Key::Home), Some(_)) => 0,
		(Some(Key::End), Some(_)) => items.len() - 1,
		_ => return,
	};
	ev.prevent();
	ev.stop();
	doc.focus(items[next]);
}

/// A block's icon or agent row chosen: the strip folds and the block opens
/// in a new tab.
fn choose(app: &mut Tern, block: Block) {
	close(app);
	open_block(app, block, Landing::Tab);
}

/// Lands a block icon or agent row dropped onto `pane`'s `dir` edge.
///
/// Folds the strip and opens the block as though `pane` had focus (a git
/// block shows its checkout; a terminal or agent starts in its directory).
pub fn land(app: &mut Tern, block: Block, pane: u64, dir: Dir) {
	close(app);
	app.session.focus(pane);
	open_block(app, block, Landing::Edge(dir));
}

/// Lands a block icon or agent row dropped onto Workplane card `card`.
///
/// Folds the strip and hangs the block off `card`'s sheet as though `card`
/// had focus. Returns the tile opened, if any.
pub fn hang(app: &mut Tern, block: Block, card: u64) -> Option<u64> {
	close(app);
	app.session.focus(card);
	open_block(app, block, Landing::Over);
	app.session
		.focus_id()
		.filter(|&pane| pane != card && app.session.tile(pane).is_some())
}

/// Lands a terminal or agent dropped onto Workplane `plane` near `at`.
///
/// Folds the strip and starts the shell or agent as a sheet at the nearest
/// free spot in `plane`'s directory. Returns the sheet opened, if any.
pub fn lay(app: &mut Tern, plane: u64, at: Vec2, block: Block) -> Option<u64> {
	close(app);
	let cwd = app.session.pane(plane)?.dir.path.clone();
	let command = match block {
		Block::Command(Command::NewShellBlock) => None,
		Block::Agent(id) => Some(agent_command(&id)),
		Block::Command(_) => return None,
	};
	app.session.dispatch(plane, Some(at), cwd, command)
}

/// Opens the block at `landing` rather than beside the focused pane or
/// right of the active tab.
fn open_block(app: &mut Tern, block: Block, landing: Landing) {
	app.session.nav.landing = landing;
	match block {
		Block::Command(command) => command.run(app),
		Block::Agent(id) => {
			app.session.new_agent_block(agent_command(&id));
			app.render();
		},
	}
	app.session.nav.landing = Landing::Beside;
}

#[cfg(test)]
mod tests {
	use stencil_ui::{InputEvent, Modifiers, Pointer};

	use super::*;
	use crate::{
		session::Session,
		settings::{AgentPlacement, Settings},
	};

	#[test]
	fn agents_use_the_strips_destination_even_with_another_default_agent() {
		let settings = Settings { agent_command: "other".into(), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		let shell = app.session.focus_id().expect("a shell");
		app.session.settings.agent_placement = AgentPlacement::Split;

		choose(&mut app, Block::Agent("omp".into()));
		assert_eq!(app.session.tabs.len(), 2);
		let omp = app.session.focused().expect("new tab");
		assert_eq!(omp.agent.command.as_deref(), Some("omp"));
		assert_eq!(app.session.tabs[0].root.leaves(), [shell]);

		app.session.settings.agent_placement = AgentPlacement::NewTab;
		app.session.select_tab(0);
		land(&mut app, Block::Agent("claude".into()), shell, Dir::Left);
		let split = app.session.focused().expect("new split");
		assert_eq!(split.agent.command.as_deref(), Some("tern acp claude"));
		assert_eq!(app.session.tabs.len(), 2);
		assert_eq!(app.session.tabs[0].root.leaves(), [split.id, shell]);
	}

	#[test]
	fn block_payload_round_trips_and_rejects_arbitrary_commands() {
		assert_eq!(Block::from_id("new_shell_block"), Some(Block::Command(Command::NewShellBlock)));
		assert_eq!(Block::from_id("new_omp_block"), Some(Block::Agent("omp".into())));
		assert_eq!(Block::from_id("agent:claude"), Some(Block::Agent("claude".into())));
		assert_eq!(Block::Agent("codex".into()).id(), "agent:codex");
		assert_eq!(Block::from_id("agent:bad;rm"), None);
		assert_eq!(Block::from_id("agent:"), None);
		assert_eq!(Block::from_id("quit"), None);
	}

	#[cfg(desktop)]
	#[test]
	fn unified_agent_button_extends_local_agents_and_opens_chosen_in_new_tab() {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.session.agents.offer(&["claude", "codex"]);
		app.render();

		open(&mut app, false);
		app.ui.update(0.0);
		app.ui.update(500.0);
		let btn = app.tabbar.add.agents_btn.expect("agents button");
		let menu = app.tabbar.add.agents_menu.expect("agents menu");
		let list = app.tabbar.add.agents_list.expect("agents list");
		assert!(!app.ui.has_class(btn, "off"), "visible when local agents exist");

		// Resting the pointer on the unified Agents button extends #tb-agents.
		let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
		let btn_center = app.ui.rect(btn).raw().center();
		app.ui.handle_input(InputEvent::PointerMove {
			x: btn_center.x,
			y: btn_center.y,
			pointer,
			mods,
		});
		app.drain_deferred();
		app.ui.update(500.0 + AGENTS_HOVER_MS + 10.0);
		app.ui.run_callbacks();
		app.drain_deferred();
		app.ui.update(500.0 + AGENTS_HOVER_MS + 10.0);
		app.ui.update(1000.0);
		assert!(app.tabbar.add.agents_open);
		assert!(app.ui.has_class(btn, "agents-open"));
		assert!(app.ui.has_class(menu, "open"));
		let rows: Vec<NodeId> = app.ui.children(list).to_vec();
		let ids: Vec<String> = rows
			.iter()
			.filter_map(|&n| row_agent_id(&app.ui, n))
			.collect();
		assert_eq!(ids, ["claude", "codex"]);

		// Clicking an agent row opens it in a new tab and closes both menu and
		// strip.
		let center = app.ui.rect(rows[1]).raw().center();
		app.ui.handle_input(InputEvent::PointerDown {
			x: center.x,
			y: center.y,
			button,
			clicks: 1,
			pointer,
			mods,
		});
		app.ui.handle_input(InputEvent::PointerUp {
			x: center.x,
			y: center.y,
			button,
			pointer,
			mods,
		});
		app.drain_deferred();
		assert!(!app.tabbar.add.open);
		assert!(!app.tabbar.add.agents_open);
		assert_eq!(app.session.tabs.len(), 2);
		assert_eq!(
			app.session
				.focused()
				.expect("new tab")
				.agent
				.command
				.as_deref(),
			Some("tern acp codex")
		);
	}

	#[cfg(desktop)]
	#[test]
	fn dragging_an_agent_row_folds_the_list_and_splits_the_target_pane() {
		use stencil_ui::{DragData, DragOps, DropOp};

		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.session.agents.offer(&["claude", "codex"]);
		app.render();
		let shell = app.session.focus_id().expect("shell");

		open(&mut app, false);
		app.ui.update(0.0);
		app.ui.update(500.0);
		open_agents(&mut app, true);
		app.ui.update(500.0);
		app.ui.update(900.0);

		let list = app.tabbar.add.agents_list.expect("agents list");
		let row = app.ui.children(list)[0];
		let center = app.ui.rect(row).raw().center();
		let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
		app.ui.handle_input(InputEvent::PointerDown {
			x: center.x,
			y: center.y,
			button,
			clicks: 1,
			pointer,
			mods,
		});
		app.drain_deferred();
		app.ui.handle_input(InputEvent::PointerMove {
			x: center.x + 24.0,
			y: center.y + 24.0,
			pointer,
			mods,
		});
		app.drain_deferred();

		assert_eq!(app.pane_drag.dragging(), Some(&Dragged::Block(Block::Agent("claude".into()))));
		assert!(!app.tabbar.add.agents_open, "dropdown folds out of the way once drag starts");

		let pane = app.stage.pane_root(shell).expect("shell view");
		let bounds = app.ui.rect(pane).raw();
		let (x, y) = (bounds.x + bounds.w * 0.1, bounds.center().y);
		let data = DragData { text: Some("tern-block:agent:claude".into()), ..Default::default() };
		app.ui.handle_input(InputEvent::DragEnter {
			x,
			y,
			kinds: data.kinds(),
			allowed: DragOps::COPY,
			mods,
		});
		app.drain_deferred();
		app.ui
			.handle_input(InputEvent::Drop { x, y, data, op: DropOp::Copy });
		app.drain_deferred();
		let split = app.session.focused().expect("new split");
		assert_eq!(split.agent.command.as_deref(), Some("tern acp claude"));
		assert_eq!(app.session.tabs[0].root.leaves(), [split.id, shell]);
	}

	#[cfg(desktop)]
	#[test]
	fn keyboard_navigation_keeps_the_focused_agent_visible_in_a_long_list() {
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let ids: Vec<_> = (0..30).map(|i| format!("agent-{i}")).collect();
		app.session
			.agents
			.offer(&ids.iter().map(String::as_str).collect::<Vec<_>>());
		app.render();
		open(&mut app, false);
		app.ui.update(0.0);
		app.ui.update(500.0);
		open_agents_focus(&mut app);
		app.ui.update(500.0);
		app.ui.update(1600.0);
		let list = app.tabbar.add.agents_list.expect("agents list");
		let rows = app.ui.children(list);
		let (first, last) = (rows[0], rows[rows.len() - 1]);
		let visible = |app: &Tern, row| {
			app.ui
				.rect_now(list)
				.raw()
				.contains(app.ui.rect_now(row).raw().center())
		};
		assert!(!visible(&app, last));
		for (key, row) in [(Key::End, last), (Key::Down, first), (Key::Up, last), (Key::Home, first)]
		{
			app.ui.handle_input(InputEvent::KeyDown {
				key,
				mods: Modifiers::default(),
				repeat: false,
				physical: Default::default(),
			});
			app.drain_deferred();
			assert_eq!(app.ui.focused(), Some(row));
			assert!(visible(&app, row));
		}
	}

	#[cfg(desktop)]
	#[test]
	fn unified_agent_button_hides_when_no_agents_are_detected() {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.agents.offer(&[]);
		open(&mut app, false);
		let btn = app.tabbar.add.agents_btn.expect("agents button");
		assert!(app.ui.has_class(btn, "off"));
	}
}
