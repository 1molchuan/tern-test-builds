//! The window's agent navigator. A workspace is a working directory on a
//! particular machine. An agent can have delegated task subtasks (backed by
//! orchestration records and/or live panes) and in-surface subagent children.

pub(super) mod lights;
mod overlay;
mod resize;
mod state;
#[cfg(all(test, desktop))]
mod tests;
mod usage;

use std::path::{Path, PathBuf};

use stencil_hash::{HashMap, HashSet};
use stencil_i18n::{Arg, tr};
use stencil_kit::{FieldAction, FieldHandle, SearchField};
use stencil_ui::{Document, EventKind, Key, NodeId, ScrollBlock, ui};
use tern_icons::Icon;

#[cfg(native)]
use self::overlay::PopoverKind;
use self::{
	overlay::Overlay,
	state::{SubtaskState, TaskOps},
};
use super::{
	Tern,
	commands::Command,
	deck, phone,
	reactive::{self, Change, Phase, Reaction},
	stage,
	standing::{self, Group},
	workplane,
};
#[cfg(native)]
use crate::session::orchestration::api;
use crate::session::{
	Pane, Session,
	hosts::{HostId, HostState, host_of},
	orchestration::{
		api::{Reason, State},
		discover,
	},
};

#[derive(Default)]
pub(super) struct Panel {
	pub open:         bool,
	field:            Option<FieldHandle>,
	list:             Option<NodeId>,
	folded:           HashSet<Folder>,
	search_query:     String,
	search_folded:    HashSet<Folder>,
	usage:            bool,
	hidden_completed: HashSet<u64>,
	children:         HashMap<u64, Children>,
	items:            Vec<NavItem>,
	active:           Option<ItemKey>,
	focus_list:       bool,
	overlay:          Overlay,
	/// Where the providers' usage draws.
	usage_slot:       Option<NodeId>,
	/// The drag of its edge under way.
	drag:             Option<resize::Drag>,
	/// What each chat's transcript tells of its tokens, as of a revision.
	turn_tokens:      HashMap<u64, (TranscriptStamp, Option<u64>)>,
	/// When its rows were last brought up to date (document ms).
	refreshed:        f64,
	/// A refresh for output since then is due.
	due:              bool,
}

/// A chat's surface and the revision of its transcript.
type TranscriptStamp = (stencil_term::surface::SurfaceId, Option<stencil_term::surface::EpochId>);

/// The least time between refreshes for output alone (ms): every agent's
/// output, on every host, asks for one, and so does the echo of each key.
const OUTPUT_EVERY_MS: f64 = 200.0;

impl Panel {
	/// Whether it shows the AI providers' usage, which the widgets' feed
	/// then reads.
	pub const fn shows_usage(&self) -> bool {
		self.open && self.usage
	}

	/// The tokens `pane`'s agent used. A transcript is read again only once
	/// it changed, not as its composer does.
	fn tokens(&mut self, pane: &Pane) -> Option<u64> {
		use crate::agent_snapshot as read;
		if let Some(n) = pane.status().and_then(|s| s.tokens) {
			return Some(n);
		}
		let screen = pane.term.as_ref().or(pane.ended.as_ref())?.screen();
		if let Some(n) = read::reported_tokens(screen) {
			return Some(n);
		}
		let surface = read::chat_surface(screen)?;
		let doc = surface.doc();
		let stamp = (surface.key(), doc.get("main").map(|main| doc.subtree_epoch(main)));
		let turn = match self.turn_tokens.get(&pane.id) {
			Some((read, tokens)) if *read == stamp => *tokens,
			_ => {
				let tokens = read::turn_tokens(doc);
				self.turn_tokens.insert(pane.id, (stamp, tokens));
				tokens
			},
		};
		turn.or_else(|| read::context_tokens(doc))
	}
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Folder {
	Machine(HostId),
	Directory(HostId, PathBuf),
	Agent(u64),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum ItemKey {
	Machine(HostId),
	Directory(HostId, PathBuf),
	Agent(u64),
	Task(String),
	Child(u64, String),
	CompletedFold(u64),
}

#[derive(Clone)]
struct NavItem {
	key:      ItemKey,
	parent:   Option<ItemKey>,
	folder:   Option<Folder>,
	open:     bool,
	activate: Action,
	#[cfg(native)]
	task_id:  Option<String>,
	#[cfg(native)]
	ops:      TaskOps,
}

struct Children {
	stamp: discover::Stamp,
	rows:  Vec<Child>,
}

#[derive(Clone, PartialEq, Eq)]
struct Child {
	id:     String,
	label:  String,
	state:  SubtaskState,
	meta:   String,
	nested: bool,
}

#[derive(Clone)]
enum Action {
	Fold(Folder),
	Host(HostId),
	Workspace(u64),
	Open(u64, Option<String>),
	Usage,
	ToggleCompleted(u64),
	#[cfg(native)]
	TaskPopover(PopoverKind, String, Option<ItemKey>),
	#[cfg(native)]
	TaskCancel(String),
	#[cfg(native)]
	TaskPhoneSheet(String),
}

pub(super) fn close(app: &mut Tern) {
	if !app.agent_panel.open {
		return;
	}
	overlay::close(app, false);
	app.agent_panel.open = false;
	app.agent_panel.children.clear();
	app.agent_panel.items.clear();
	app.agent_panel.focus_list = false;
	let doc = &mut app.ui;
	doc.remove_class(doc.root(), "tn-agents-open");
	for name in ["tn-agents-toggle", "tn-ph-agents"] {
		if let Some(button) = doc.get_element_by_id(name) {
			doc.patch_attr(button, "aria-pressed", "false");
		}
	}
}

pub(super) fn toggle(app: &mut Tern) {
	toggle_with_focus(app, false);
}

pub(super) fn toggle_focused(app: &mut Tern) {
	toggle_with_focus(app, true);
}

fn toggle_with_focus(app: &mut Tern, focus_list: bool) {
	app.agent_panel.open = !app.agent_panel.open;
	if app.agent_panel.open {
		if phone::on(app) {
			phone::close(app);
		} else {
			app.agent_panel.focus_list = focus_list;
		}
	} else {
		overlay::close(app, false);
		app.agent_panel.focus_list = false;
		stage::focus_grid(app);
	}
	app.render();
	if app.agent_panel.open && !focus_list && !phone::on(app) {
		stage::focus_grid(app);
	}
}

pub(super) fn install(app: &mut Tern) {
	let doc = &mut app.ui;
	let body = doc.body();
	let mut slot = None;
	let mut usage = None;
	let mut list = None;
	let root = ui!(retain doc, body =>
		<aside id="tn-agents" aria-label={tr!("core.palette_group.agents")}>
			<div ref={&mut slot} class="ap-search"/>
			<div class="ap-tools">
				<button class="ap-tool" id="ap-usage" aria-pressed="false" on:click={Action::Usage}>
					<i:chart/><span id="ap-usage-label"/>
				</button>
				<button class="ap-tool" on:click={|doc, _| super::defer(doc, |app| run(app, Command::SwitchHost))}>
					<i:server/><span id="ap-switch-label"/>
				</button>
			</div>
			<div ref={&mut usage} class="ap-usage" hidden/>
			<div class="ap-section">
				<span id="ap-section-label"/>
				<button class="icon-btn" id="ap-add-host"
					on:click={|doc, _| super::defer(doc, |app| run(app, Command::AddRemoteHost))}><i:plus/></button>
			</div>
			<div class="ap-list" ref={&mut list} role="tree" aria-label={tr!("core.palette_group.agents")}/>
		</aside>
	);
	let list = list.expect("agent list");
	app.agent_panel.list = Some(list);
	app.agent_panel.usage_slot = usage;
	// The phone sheet can cover a natively hosted browser or PDF.
	doc.set_native_hole(root, true);
	let search = SearchField::default()
		.placeholder(tr!("core.palette.search"))
		.label(tr!("core.palette.search"))
		.host_escape(true);
	let field = doc.mount_component::<SearchField>(slot.expect("agent search"), search);
	let field = doc
		.component_state::<SearchField>(field)
		.expect("agent search")
		.field();
	doc.on_action::<FieldAction>(field.root, |doc, act| {
		if matches!(act, FieldAction::Input(_)) {
			super::defer(doc, Tern::render);
			return true;
		}
		false
	});
	doc.on_event(root, EventKind::FocusIn, move |doc, ev| {
		if is_descendant(doc, ev.target, list)
			&& doc.focused() == Some(ev.target)
			&& let Some(node) = treeitem_of(doc, ev.target)
			&& let Some(idx) = item_index(doc, node)
		{
			sync_roving_dom(doc, list, node);
			super::defer(doc, move |app| {
				if app.ui.focused() == Some(node)
					&& let Some(item) = app.agent_panel.items.get(idx)
				{
					app.agent_panel.active = Some(item.key.clone());
				}
			});
		}
	});
	// Pressing a task's button leaves the keys where they are, in the chat
	// being written to: from here they would run the row's shortcuts.
	doc.on_event(root, EventKind::PointerDown, |doc, ev| {
		if doc.closest(ev.target, ".ap-act").is_some() && !doc.direct(ev.pointer) {
			ev.prevent();
		}
	});
	doc.on_event(root, EventKind::KeyDown, move |doc, ev| {
		if ev.key == Some(Key::Escape) {
			ev.stop();
			ev.prevent();
			if is_descendant(doc, ev.target, list)
				&& doc.has_class(ev.target, "ap-act")
				&& let Some(row_btn) = subline_treeitem(doc, ev.target)
			{
				doc.focus(row_btn);
				return;
			}
			super::defer(doc, |app| {
				if app.agent_panel.overlay.is_open() {
					overlay::close(app, true);
				} else if let Some(field) = app.agent_panel.field
					&& !app.ui.input_value(field.input).is_empty()
				{
					field.set_value(&mut app.ui, "");
					app.render();
				} else {
					toggle(app);
				}
			});
			return;
		}
		if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
			return;
		}
		if ev.target == field.input {
			match ev.key {
				Some(Key::Down) => {
					ev.stop();
					ev.prevent();
					super::defer(doc, |app| focus_item(app, 0));
				},
				Some(Key::Enter) => {
					ev.stop();
					ev.prevent();
					super::defer(doc, activate_active);
				},
				_ => {},
			}
			return;
		}
		if !is_descendant(doc, ev.target, list) {
			return;
		}
		if doc.has_class(ev.target, "ap-act") {
			handle_action_btn_key(doc, ev);
			return;
		}
		let Some(node) = treeitem_of(doc, ev.target) else {
			return;
		};
		let idx = item_index(doc, node);
		match ev.key {
			Some(Key::Up) => {
				ev.stop();
				ev.prevent();
				super::defer(doc, move |app| move_focus(app, idx, -1));
			},
			Some(Key::Down) => {
				ev.stop();
				ev.prevent();
				super::defer(doc, move |app| move_focus(app, idx, 1));
			},
			Some(Key::Home) => {
				ev.stop();
				ev.prevent();
				super::defer(doc, |app| focus_item(app, 0));
			},
			Some(Key::End) => {
				ev.stop();
				ev.prevent();
				super::defer(doc, |app| {
					let last = app.agent_panel.items.len().saturating_sub(1);
					focus_item(app, last);
				});
			},
			Some(Key::Left) => {
				ev.stop();
				ev.prevent();
				super::defer(doc, move |app| step_horizontal(app, idx, false));
			},
			Some(Key::Right) => {
				ev.stop();
				ev.prevent();
				super::defer(doc, move |app| step_horizontal(app, idx, true));
			},
			Some(Key::Enter) => {
				ev.stop();
				ev.prevent();
				super::defer(doc, move |app| {
					if let Some(item) = idx.and_then(|i| app.agent_panel.items.get(i)).cloned() {
						app.agent_panel.active = Some(item.key);
						act(app, item.activate);
					} else {
						activate_active(app);
					}
				});
			},
			#[cfg(native)]
			Some(key @ (Key::Space | Key::Delete)) => {
				if let Some(i) = idx {
					ev.stop();
					ev.prevent();
					super::defer(doc, move |app| task_key_shortcut(app, i, key));
				}
			},
			#[cfg(native)]
			Some(Key::Char(c)) if matches!(c.to_ascii_lowercase(), 'r' | 'a' | 'f' | 'x') => {
				if let Some(i) = idx {
					ev.stop();
					ev.prevent();
					let ch = c.to_ascii_lowercase();
					super::defer(doc, move |app| task_char_shortcut(app, i, ch));
				}
			},
			_ => {},
		}
	});
	app.agent_panel.field = Some(field);
	doc.on_action::<Action>(root, |doc, action| {
		let action = action.clone();
		super::defer(doc, move |app| act(app, action));
		true
	});
	reactive::install::<Panel>(doc, list, ());
	resize::mount(app, root);
	locale_changed(app);
}

pub(super) fn locale_changed(app: &mut Tern) {
	let doc = &mut app.ui;
	for (name, label) in [
		("ap-caption", tr!("core.palette_group.agents")),
		("ap-usage-label", tr!("widgets.editor_groups.usage")),
		("ap-switch-label", tr!("core.commands.switch_host")),
		("ap-section-label", tr!("prefs.pages.hosts_title")),
	] {
		if let Some(node) = doc.get_element_by_id(name) {
			doc.set_text(node, &label);
		}
	}
	for name in ["tn-agents-toggle", "tn-ph-agents", "tn-agents", "ap-add-host"] {
		if let Some(node) = doc.get_element_by_id(name) {
			let label = if name == "ap-add-host" {
				tr!("core.commands.add_remote_host")
			} else {
				tr!("core.palette_group.agents")
			};
			doc.set_attr(node, "aria-label", label.clone());
			if matches!(name, "tn-ph-agents" | "ap-add-host") {
				doc.set_attr(node, "title", label);
			}
		}
	}
	if let Some(field) = app.agent_panel.field {
		doc.set_attr(field.input, "placeholder", tr!("core.palette.search"));
		doc.set_attr(field.input, "aria-label", tr!("core.palette.search"));
	}
	if let Some(list) = app.agent_panel.list {
		doc.set_attr(list, "aria-label", tr!("core.palette_group.agents"));
	}
	app.agent_panel.children.clear();
}

fn run(app: &mut Tern, command: Command) {
	if phone::on(app) {
		app.agent_panel.open = false;
	}
	command.run(app);
}

fn act(app: &mut Tern, action: Action) {
	match action {
		Action::Fold(key) => {
			let set = if app.agent_panel.search_query.is_empty() {
				&mut app.agent_panel.folded
			} else {
				&mut app.agent_panel.search_folded
			};
			if !set.remove(&key) {
				set.insert(key);
			}
		},
		Action::Usage => {
			app.agent_panel.usage = !app.agent_panel.usage;
			super::widgets::sync(app);
		},
		Action::ToggleCompleted(parent_id) => {
			if !app.agent_panel.hidden_completed.remove(&parent_id) {
				app.agent_panel.hidden_completed.insert(parent_id);
				overlay::close(app, false);
			}
		},
		Action::Host(id) => {
			let Some(host) = app.session.host(id) else {
				return;
			};
			match &host.link.state {
				HostState::Connected => app.session.switch_host(id),
				HostState::Verify(_) => super::hosts::open_verify(app, id),
				#[cfg(native)]
				state if state.retryable() => app.session.retry_host(id),
				_ => return,
			}
			navigated(app);
		},
		Action::Workspace(id) => focus(app, id),
		Action::Open(id, child) => {
			overlay::close(app, false);
			focus(app, id);
			// Changing hosts can mount a new surface. Deliver focus only
			// after the pane is on stage and still owns the live chat.
			if let Some(plane) = app.session.workplane_of(id) {
				let target = match child {
					Some(agent) => workplane::xp::Target::Subagent { sheet: id, agent },
					None if app.session.is_sheet(id) => workplane::xp::Target::Sheet(id),
					None => workplane::xp::Target::Tile(id),
				};
				workplane::xp::open(app, plane, target);
			} else if app.session.focus_id() == Some(id) {
				match child {
					Some(agent) => workplane::xp::show_agent(app, id, &agent),
					None => workplane::xp::go_home(app, id),
				}
			}
		},
		#[cfg(native)]
		Action::TaskPopover(kind, task_id, key) => {
			overlay::open_desktop(app, kind, task_id, key);
			return;
		},
		#[cfg(native)]
		Action::TaskCancel(task_id) => {
			overlay::cancel_task(app, &task_id);
			return;
		},
		#[cfg(native)]
		Action::TaskPhoneSheet(task_id) => {
			overlay::open_phone_sheet(app, task_id, None);
			return;
		},
	}
	app.render();
}

fn focus(app: &mut Tern, id: u64) {
	let Some(space) = app.session.pane_space(id) else {
		return;
	};
	if space != app.session.space {
		app.session.switch_space(space);
	}
	app.session.focus(id);
	navigated(app);
}

fn navigated(app: &mut Tern) {
	if phone::on(app) {
		app.agent_panel.open = false;
	}
	app.agent_panel.focus_list = false;
	app.render();
	stage::focus_grid(app);
}

impl Reaction for Panel {
	type Props = ();

	const PHASE: Phase = Phase::Details;
	const SCREENS: bool = true;

	fn react(app: &mut Tern, list: NodeId, (): &(), change: Change) {
		if change == Change::Full {
			lights::sync(app);
		} else if app.agent_panel.open {
			let wait = app.agent_panel.refreshed + OUTPUT_EVERY_MS - app.ui.now;
			if wait > 0.0 {
				if !std::mem::replace(&mut app.agent_panel.due, true) {
					app.ui.after_for(list, wait, move |doc| {
						super::defer_tracked(doc, move |app| {
							if app.agent_panel.due {
								Self::react(app, list, &(), Change::Screens);
							}
						});
					});
				}
				return;
			}
		}
		app.agent_panel.due = false;
		app.agent_panel.refreshed = app.ui.now;
		let open = app.agent_panel.open && !app.is_embed();
		let is_phone = phone::on(app);
		let doc = &mut app.ui;
		if !open && !doc.has_class(doc.root(), "tn-agents-open") {
			return;
		}
		doc.toggle_class(doc.root(), "tn-agents-open", open);
		for (name, active) in
			[("tn-agents-toggle", open), ("tn-ph-agents", open), ("ap-usage", app.agent_panel.usage)]
		{
			if let Some(button) = doc.get_element_by_id(name) {
				doc.patch_attr(button, "aria-pressed", if active { "true" } else { "false" });
			}
		}
		if !open {
			overlay::close(app, false);
			app.agent_panel.children.clear();
			app.agent_panel.items.clear();
			app.agent_panel.focus_list = false;
			return;
		}
		if change == Change::Full {
			resize::sync(app);
			if let Some(slot) = app.agent_panel.usage_slot {
				usage::sync(app, slot);
			}
		}
		let doc = &mut app.ui;
		let field = app.agent_panel.field.expect("mounted search");
		let query = doc.input_value(field.input).trim().to_lowercase();
		if app.agent_panel.search_query != query {
			app.agent_panel.search_query.clone_from(&query);
			app.agent_panel.search_folded.clear();
		}
		let focused_in_list = doc.focused().is_some_and(|n| is_descendant(doc, n, list));
		let focused_action = doc
			.focused()
			.filter(|&n| is_descendant(doc, n, list) && doc.has_class(n, "ap-act"))
			.and_then(|n| {
				let act = doc.attr(n, "data-ap-act")?.text()?.into_owned();
				let row = subline_treeitem(doc, n)?;
				let idx = item_index(doc, row)?;
				let key = app.agent_panel.items.get(idx)?.key.clone();
				Some((key, act))
			});
		let machines = machines(&app.session, &mut app.agent_panel, &query, is_phone);
		let items = flatten(&machines);
		let active = resolve_active(app.agent_panel.active.as_ref(), &machines, &items);
		let index_map: HashMap<ItemKey, usize> = items
			.iter()
			.enumerate()
			.map(|(i, item)| (item.key.clone(), i))
			.collect();
		app.agent_panel.items = items;
		app.agent_panel.active = active;
		paint(
			&mut app.ui,
			list,
			&machines,
			app.agent_panel.active.as_ref(),
			&index_map,
			&app.agent_panel.overlay,
		);
		overlay::sync(app);
		let overlay = stage::overlay_holds_keys(app);
		if !overlay && (app.agent_panel.focus_list || focused_in_list) {
			let should_fallback_search = app.agent_panel.focus_list && !is_phone;
			app.agent_panel.focus_list = false;
			if let Some((ref key, ref act_name)) = focused_action
				&& let Some(&idx) = index_map.get(key)
				&& let Some(row_node) = treeitem_at(&app.ui, list, idx)
				&& let Some(subline) = app.ui.parent(row_node)
				&& let Ok(btns) = app.ui.query_all_in(subline, ".ap-act")
				&& let Some(&btn) = btns.iter().find(|&&b| {
					app.ui
						.attr(b, "data-ap-act")
						.and_then(|v| v.text())
						.as_deref()
						== Some(act_name.as_str())
				}) {
				app.ui.focus(btn);
			} else if let Some(idx) = app
				.agent_panel
				.active
				.as_ref()
				.and_then(|k| index_map.get(k).copied())
				&& let Some(node) = treeitem_at(&app.ui, list, idx)
			{
				app.ui.focus(node);
				app.ui.scroll_into_view(node, ScrollBlock::Nearest);
			} else if should_fallback_search {
				app.ui.focus(field.input);
			}
		} else {
			app.agent_panel.focus_list = false;
		}
	}
}

fn handle_action_btn_key(doc: &mut Document, ev: &mut stencil_ui::Event) {
	let Some(subline) = doc.closest(ev.target, ".ap-subline") else {
		return;
	};
	let row_btn = subline_treeitem(doc, ev.target);
	let idx = row_btn.and_then(|n| item_index(doc, n));
	let Ok(btns) = doc.query_all_in(subline, ".ap-act") else {
		return;
	};
	let pos = btns.iter().position(|&b| b == ev.target);
	match ev.key {
		Some(Key::Left) => {
			ev.stop();
			ev.prevent();
			if let Some(i) = pos {
				if i > 0 {
					doc.focus(btns[i - 1]);
				} else if let Some(row) = row_btn {
					doc.focus(row);
				}
			}
		},
		Some(Key::Right) => {
			ev.stop();
			ev.prevent();
			if let Some(i) = pos
				&& i + 1 < btns.len()
			{
				doc.focus(btns[i + 1]);
			}
		},
		Some(Key::Up) => {
			ev.stop();
			ev.prevent();
			super::defer(doc, move |app| move_focus(app, idx, -1));
		},
		Some(Key::Down) => {
			ev.stop();
			ev.prevent();
			super::defer(doc, move |app| move_focus(app, idx, 1));
		},
		_ => {},
	}
}

#[cfg(native)]
fn task_key_shortcut(app: &mut Tern, idx: usize, key: Key) {
	let Some(item) = app.agent_panel.items.get(idx).cloned() else {
		return;
	};
	let Some(task_id) = item.task_id else {
		return;
	};
	match key {
		Key::Space => {
			if item.ops.approve {
				overlay::open_desktop(app, PopoverKind::Approval, task_id, Some(item.key));
			} else if item.ops.view_result {
				overlay::open_desktop(app, PopoverKind::Result, task_id, Some(item.key));
			}
		},
		Key::Delete if item.ops.cancel => overlay::cancel_task(app, &task_id),
		_ => {},
	}
}

#[cfg(native)]
fn task_char_shortcut(app: &mut Tern, idx: usize, ch: char) {
	let Some(item) = app.agent_panel.items.get(idx).cloned() else {
		return;
	};
	let Some(task_id) = item.task_id else {
		return;
	};
	match ch {
		'r' if item.ops.view_result => {
			overlay::open_desktop(app, PopoverKind::Result, task_id, Some(item.key));
		},
		'a' if item.ops.approve => {
			overlay::open_desktop(app, PopoverKind::Approval, task_id, Some(item.key));
		},
		'f' if item.ops.follow_up => {
			overlay::open_desktop(app, PopoverKind::FollowUp, task_id, Some(item.key));
		},
		'x' if item.ops.cancel => overlay::cancel_task(app, &task_id),
		_ => {},
	}
}

#[cfg(native)]
fn subline_node_for(app: &Tern, anchor_key: Option<&ItemKey>, task_id: &str) -> Option<NodeId> {
	let list = app.agent_panel.list?;
	if let Some(key) = anchor_key
		&& let Some(idx) = app.agent_panel.items.iter().position(|i| &i.key == key)
		&& let Some(btn) = treeitem_at(&app.ui, list, idx)
	{
		return app.ui.closest(btn, ".ap-subline").or(Some(btn));
	}
	app.ui
		.query_all_in(list, ".ap-subline")
		.ok()?
		.into_iter()
		.find(|&n| {
			app.ui
				.attr(n, "data-ap-task")
				.and_then(|v| v.text())
				.as_deref()
				== Some(task_id)
		})
}

#[cfg(native)]
fn focus_row_after_overlay(app: &mut Tern, anchor_key: Option<&ItemKey>, task_id: Option<&str>) {
	if let Some(key) = anchor_key
		&& let Some(idx) = app.agent_panel.items.iter().position(|i| &i.key == key)
	{
		focus_item(app, idx);
		return;
	}
	if let Some(tid) = task_id
		&& let Some(idx) = app
			.agent_panel
			.items
			.iter()
			.position(|i| i.task_id.as_deref() == Some(tid))
	{
		focus_item(app, idx);
		return;
	}
	if !app.agent_panel.items.is_empty() {
		focus_item(app, 0);
	}
}

/// Whether the keys are in the list of agents.
#[cfg(native)]
fn list_has_focus(app: &Tern) -> bool {
	let held = app.agent_panel.list.zip(app.ui.focused());
	held.is_some_and(|(list, node)| is_descendant(&app.ui, node, list))
}

fn is_descendant(doc: &Document, mut node: NodeId, ancestor: NodeId) -> bool {
	loop {
		if node == ancestor {
			return true;
		}
		let Some(parent) = doc.parent(node) else {
			return false;
		};
		node = parent;
	}
}

fn treeitem_of(doc: &Document, node: NodeId) -> Option<NodeId> {
	if doc.attr(node, "role").and_then(|v| v.text()).as_deref() == Some("treeitem") {
		Some(node)
	} else {
		doc.closest(node, "[role='treeitem']")
	}
}

fn subline_treeitem(doc: &Document, node: NodeId) -> Option<NodeId> {
	let subline = doc.closest(node, ".ap-subline")?;
	doc.query_all_in(subline, "[role='treeitem']")
		.ok()?
		.into_iter()
		.next()
}

fn item_index(doc: &Document, node: NodeId) -> Option<usize> {
	doc.attr(node, "data-ap-idx")?.text()?.parse().ok()
}

fn treeitem_at(doc: &Document, list: NodeId, idx: usize) -> Option<NodeId> {
	doc.query_all_in(list, "[role='treeitem']")
		.ok()?
		.into_iter()
		.find(|&n| item_index(doc, n) == Some(idx))
}

fn sync_roving_dom(doc: &mut Document, list: NodeId, target: NodeId) {
	if let Ok(nodes) = doc.query_all_in(list, "[role='treeitem']") {
		for node in nodes {
			let selected = node == target;
			doc.patch_attr(node, "aria-selected", if selected { "true" } else { "false" });
			doc.patch_attr(node, "tabindex", if selected { "0" } else { "-1" });
			if let Some(subline) = doc.closest(node, ".ap-subline")
				&& let Ok(acts) = doc.query_all_in(subline, ".ap-act")
			{
				let tab = if selected { "0" } else { "-1" };
				for act in acts {
					doc.patch_attr(act, "tabindex", tab);
				}
			}
		}
	}
}

fn current_index(app: &Tern, hint: Option<usize>) -> Option<usize> {
	hint
		.filter(|&i| i < app.agent_panel.items.len())
		.or_else(|| {
			let active = app.agent_panel.active.as_ref()?;
			app.agent_panel
				.items
				.iter()
				.position(|item| &item.key == active)
		})
}

fn focus_item(app: &mut Tern, idx: usize) {
	let Some(item) = app.agent_panel.items.get(idx) else {
		return;
	};
	app.agent_panel.active = Some(item.key.clone());
	let Some(list) = app.agent_panel.list else {
		return;
	};
	if let Some(node) = treeitem_at(&app.ui, list, idx) {
		sync_roving_dom(&mut app.ui, list, node);
		app.ui.focus(node);
		app.ui.scroll_into_view(node, ScrollBlock::Nearest);
	}
}

fn move_focus(app: &mut Tern, hint: Option<usize>, delta: isize) {
	let len = app.agent_panel.items.len();
	if len == 0 {
		return;
	}
	let cur = current_index(app, hint).unwrap_or(0);
	let next = if delta < 0 {
		cur.saturating_sub(delta.unsigned_abs())
	} else {
		cur.saturating_add(delta as usize).min(len - 1)
	};
	focus_item(app, next);
}

fn step_horizontal(app: &mut Tern, hint: Option<usize>, expand: bool) {
	let Some(idx) = current_index(app, hint) else {
		return;
	};
	let Some(item) = app.agent_panel.items.get(idx).cloned() else {
		return;
	};
	if expand {
		if let ItemKey::CompletedFold(parent_id) = item.key {
			app.agent_panel.active = Some(ItemKey::Agent(parent_id));
			act(app, Action::ToggleCompleted(parent_id));
			return;
		}
		if let Some(folder) = item.folder {
			if !item.open {
				app.agent_panel.active = Some(item.key);
				app.agent_panel.focus_list = true;
				act(app, Action::Fold(folder));
			} else if app
				.agent_panel
				.items
				.get(idx + 1)
				.is_some_and(|next| next.parent.as_ref() == Some(&item.key))
			{
				focus_item(app, idx + 1);
			}
		} else if let Some(list) = app.agent_panel.list
			&& let Some(node) = treeitem_at(&app.ui, list, idx)
			&& let Some(subline) = app.ui.closest(node, ".ap-subline")
			&& let Ok(acts) = app.ui.query_all_in(subline, ".ap-act")
			&& let Some(&first) = acts.first()
		{
			app.ui.focus(first);
		}
	} else if let Some(folder) = item.folder.filter(|_| item.open) {
		app.agent_panel.active = Some(item.key);
		app.agent_panel.focus_list = true;
		act(app, Action::Fold(folder));
	} else if let Some(parent) = item.parent
		&& let Some(parent_idx) = app
			.agent_panel
			.items
			.iter()
			.position(|candidate| candidate.key == parent)
	{
		focus_item(app, parent_idx);
	}
}

fn activate_active(app: &mut Tern) {
	let Some(idx) =
		current_index(app, None).or_else(|| (!app.agent_panel.items.is_empty()).then_some(0))
	else {
		return;
	};
	if let Some(item) = app.agent_panel.items.get(idx).cloned() {
		app.agent_panel.active = Some(item.key);
		act(app, item.activate);
	}
}

fn row_key(row: &Row) -> ItemKey {
	if let Some(id) = row.pane_id {
		ItemKey::Agent(id)
	} else {
		ItemKey::Task(row.task_id.clone().unwrap_or_default())
	}
}

fn row_activate(row: &Row) -> Action {
	if let Some(id) = row.pane_id {
		return Action::Open(id, None);
	}
	#[cfg(native)]
	if let Some(tid) = row.task_id.clone() {
		let kind = if row.ops.approve {
			PopoverKind::Approval
		} else {
			PopoverKind::Result
		};
		return Action::TaskPopover(kind, tid, Some(row_key(row)));
	}
	Action::Usage
}

fn flatten_row(items: &mut Vec<NavItem>, row: &Row, parent: ItemKey) {
	let agent_key = row_key(row);
	let has_children = !row.children.is_empty() || !row.links.is_empty() || row.completed_count > 0;
	items.push(NavItem {
		key:                    agent_key.clone(),
		parent:                 Some(parent),
		folder:                 row.pane_id.filter(|_| has_children).map(Folder::Agent),
		open:                   row.open,
		activate:               row_activate(row),
		#[cfg(native)]
		task_id:                row.task_id.clone(),
		#[cfg(native)]
		ops:                    row.ops,
	});
	if !row.open {
		return;
	}
	if let Some(pane_id) = row.pane_id {
		for child in &row.children {
			items.push(NavItem {
				key:                    ItemKey::Child(pane_id, child.id.clone()),
				parent:                 Some(agent_key.clone()),
				folder:                 None,
				open:                   false,
				activate:               Action::Open(pane_id, Some(child.id.clone())),
				#[cfg(native)]
				task_id:                None,
				#[cfg(native)]
				ops:                    TaskOps::default(),
			});
		}
	}
	for link in &row.links {
		flatten_row(items, link, agent_key.clone());
	}
	if row.completed_count > 0
		&& let Some(pane_id) = row.pane_id
	{
		items.push(NavItem {
			key:                    ItemKey::CompletedFold(pane_id),
			parent:                 Some(agent_key),
			folder:                 None,
			open:                   !row.completed_folded,
			activate:               Action::ToggleCompleted(pane_id),
			#[cfg(native)]
			task_id:                None,
			#[cfg(native)]
			ops:                    TaskOps::default(),
		});
	}
}

fn flatten(machines: &[Machine]) -> Vec<NavItem> {
	let mut items = Vec::new();
	for host in machines {
		let host_key = ItemKey::Machine(host.id);
		items.push(NavItem {
			key:                    host_key.clone(),
			parent:                 None,
			folder:                 (!host.folders.is_empty()).then_some(Folder::Machine(host.id)),
			open:                   host.open,
			activate:               Action::Host(host.id),
			#[cfg(native)]
			task_id:                None,
			#[cfg(native)]
			ops:                    TaskOps::default(),
		});
		if !host.open {
			continue;
		}
		for folder in &host.folders {
			let dir_key = ItemKey::Directory(host.id, folder.path.clone());
			items.push(NavItem {
				key:                    dir_key.clone(),
				parent:                 Some(host_key.clone()),
				folder:                 (!folder.rows.is_empty())
					.then_some(Folder::Directory(host.id, folder.path.clone())),
				open:                   folder.open,
				activate:               Action::Workspace(folder.target),
				#[cfg(native)]
				task_id:                None,
				#[cfg(native)]
				ops:                    TaskOps::default(),
			});
			if !folder.open {
				continue;
			}
			for row in &folder.rows {
				flatten_row(&mut items, row, dir_key.clone());
			}
		}
	}
	items
}

fn focused_row_key(row: &Row) -> Option<ItemKey> {
	if row.focused {
		return Some(row_key(row));
	}
	if !row.open {
		return None;
	}
	row.links.iter().find_map(focused_row_key)
}

fn resolve_active(
	previous: Option<&ItemKey>,
	machines: &[Machine],
	items: &[NavItem],
) -> Option<ItemKey> {
	if let Some(prev) = previous
		&& items.iter().any(|item| &item.key == prev)
	{
		return Some(prev.clone());
	}
	for host in machines {
		if !host.open {
			continue;
		}
		for folder in &host.folders {
			if !folder.open {
				continue;
			}
			for row in &folder.rows {
				if let Some(key) = focused_row_key(row)
					&& items.iter().any(|item| item.key == key)
				{
					return Some(key);
				}
			}
		}
	}
	items.first().map(|item| item.key.clone())
}

struct Machine {
	id:      HostId,
	name:    String,
	state:   String,
	open:    bool,
	folders: Vec<Workspace>,
}

struct Workspace {
	path:   PathBuf,
	name:   String,
	target: u64,
	open:   bool,
	rows:   Vec<Row>,
}

struct Row {
	/// DOM key string (stable across pane-backed and pane-less rows).
	dom_key:          String,
	pane_id:          Option<u64>,
	task_id:          Option<String>,
	title:            String,
	/// Short remote machine label displayed after the title (omitted for
	/// same-host subtasks and top-level sessions).
	host_short:       Option<String>,
	/// Full remote machine name preserved in hover tooltip, ARIA, and search.
	host_full:        Option<String>,
	dir:              String,
	card:             Option<deck::Card>,
	detail:           String,
	state:            SubtaskState,
	reason:           Option<Reason>,
	ops:              TaskOps,
	focused:          bool,
	open:             bool,
	children:         Vec<Child>,
	links:            Vec<Self>,
	completed_count:  usize,
	completed_folded: bool,
}

#[cfg(native)]
struct TaskIndex {
	by_chat:   HashMap<String, api::Task>,
	by_parent: HashMap<String, Vec<api::Task>>,
}

#[cfg(native)]
impl TaskIndex {
	fn build(session: &Session) -> Self {
		let mut all = api::tasks(session, None);
		// Prefer non-ended, then newest created_ms so one chat's latest task
		// wins.
		all.sort_by_key(|t| std::cmp::Reverse((!t.state.ended(), t.created_ms)));
		let mut by_chat: HashMap<String, api::Task> = HashMap::default();
		let mut by_parent: HashMap<String, Vec<api::Task>> = HashMap::default();
		let mut parent_chat_seen: HashSet<(String, String)> = HashSet::default();
		for task in all {
			let chat = task.chat.as_str().to_owned();
			let parent = task.parent.as_str().to_owned();
			by_chat.entry(chat.clone()).or_insert_with(|| task.clone());
			if parent_chat_seen.insert((parent.clone(), chat)) {
				by_parent.entry(parent).or_default().push(task);
			}
		}
		// Keep subtasks under a parent in stable creation order (oldest first).
		for list in by_parent.values_mut() {
			list.sort_by(|a, b| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
		}
		Self { by_chat, by_parent }
	}
}

fn first_prompt(p: &Pane) -> Option<String> {
	use stencil_term::surface::part::{self, Chat};

	use crate::plugins::ops::agents;
	let doc = agents::chat(p)?.doc();
	let node = agents::find(doc, doc.get("main")?, &|n| part::chat(n) == Some(Chat::Prompt))?;
	let text = agents::content(doc, node);
	Some(text.trim().lines().next()?.chars().take(160).collect())
}

/// Tab title source shared with the tab strip: an explicit tab name (when this
/// pane names its tab), else `Pane::title()` (OSC/surface title). Returns
/// `None` while the tab has no title yet.
fn tab_title_of(session: &Session, p: &Pane) -> Option<String> {
	let tab_name = session
		.tab_of(p.id)
		.and_then(|i| session.tabs.get(i))
		.filter(|t| t.root.leaves().len() == 1 || t.focused_leaf() == p.id)
		.and_then(|t| t.name.as_deref())
		.map(str::trim)
		.filter(|s| !s.is_empty())
		.map(str::to_owned);
	tab_name.or_else(|| {
		p.title()
			.map(str::trim)
			.filter(|s| !s.is_empty())
			.map(str::to_owned)
	})
}

/// Main session title: shares the tab's title source, falling back to the
/// first prompt only while the tab has no title yet.
fn session_title(session: &Session, p: &Pane) -> String {
	tab_title_of(session, p).unwrap_or_else(|| title(p))
}

pub(super) fn title(p: &Pane) -> String {
	p.agent
		.thread
		.as_ref()
		.and_then(|t| t.title.clone())
		.filter(|s| !s.is_empty())
		.or_else(|| {
			p.title()
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(str::to_owned)
		})
		.or_else(|| p.status()?.title.clone().filter(|s| !s.is_empty()))
		.or_else(|| first_prompt(p))
		.unwrap_or_else(|| p.label())
}

fn strip_user(name: &str) -> &str {
	match name.split_once('@') {
		Some((user, host)) if !user.is_empty() && !host.is_empty() => host,
		_ => name,
	}
}

/// Omits a leading `user@` from a remote machine name unless another known
/// host collapses to the same host part.
fn short_host_name(session: &Session, full: &str, host_id: Option<HostId>) -> String {
	let short = strip_user(full);
	if short == full {
		return full.to_owned();
	}
	let ambiguous = session
		.hosts()
		.iter()
		.any(|h| Some(h.id) != host_id && strip_user(&h.name).eq_ignore_ascii_case(short));
	if ambiguous {
		full.to_owned()
	} else {
		short.to_owned()
	}
}

/// The last folder of `path`, by Windows' rules when it is a Windows host's:
/// [`Path`] elsewhere reads `C:\work\app` as one name. A root reads whole.
fn folder_name(path: &Path) -> String {
	if let Some((_, name)) = path.to_str().and_then(crate::pathlink::windows_split) {
		return name.to_owned();
	}
	path
		.file_name()
		.map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned())
}

fn is_open(panel: &Panel, query: &str, key: &Folder) -> bool {
	if query.is_empty() {
		!panel.folded.contains(key)
	} else {
		!panel.search_folded.contains(key)
	}
}

fn delegation_forest(
	session: &Session,
	eligible: &HashSet<u64>,
) -> (HashSet<u64>, HashMap<u64, Vec<u64>>) {
	let raw = session.delegations();
	let mut owner_of: HashMap<u64, u64> = HashMap::default();
	let mut children_of: HashMap<u64, Vec<u64>> = HashMap::default();
	// Walk parents in deterministic pane order so each delegated child has at
	// most one visible parent and cycles can never hide panes.
	for pane in &session.panes {
		let parent = pane.id;
		if !eligible.contains(&parent) {
			continue;
		}
		let Some(children) = raw.get(&parent) else {
			continue;
		};
		for &child in children {
			if child == parent || !eligible.contains(&child) || owner_of.contains_key(&child) {
				continue;
			}
			let mut cursor = Some(parent);
			let mut creates_cycle = false;
			while let Some(id) = cursor {
				if id == child {
					creates_cycle = true;
					break;
				}
				cursor = owner_of.get(&id).copied();
			}
			if creates_cycle {
				continue;
			}
			owner_of.insert(child, parent);
			children_of.entry(parent).or_default().push(child);
		}
	}
	let owned = owner_of.into_keys().collect();
	(owned, children_of)
}

#[cfg(native)]
fn node_display_name(session: &Session, node: &str) -> String {
	if node.is_empty() || node == "local" {
		return session
			.hosts()
			.iter()
			.find(|h| h.is_local())
			.map_or_else(|| String::from("local"), |h| h.name.clone());
	}
	session
		.hosts()
		.iter()
		.find(|h| !h.is_local() && h.address() == node)
		.map_or_else(|| node.to_owned(), |h| h.name.clone())
}

#[cfg(native)]
fn task_host_id(session: &Session, node: &str) -> Option<HostId> {
	if node.is_empty() || node == "local" {
		session.hosts().iter().find(|h| h.is_local()).map(|h| h.id)
	} else {
		session
			.hosts()
			.iter()
			.find(|h| !h.is_local() && h.address() == node)
			.map(|h| h.id)
	}
}

#[cfg(native)]
fn build_task_only_row(
	session: &Session,
	task: &api::Task,
	parent_host: Option<HostId>,
	now_ms: u64,
	is_phone: bool,
	focused: Option<u64>,
) -> Row {
	let pane_id = session
		.panes
		.iter()
		.find(|p| {
			p.agent
				.thread
				.as_ref()
				.is_some_and(|t| t.id == task.chat.as_str())
				&& session.pane_space(p.id).is_some()
		})
		.map(|p| p.id);
	let state = SubtaskState::Task(task.state);
	let ops = TaskOps::compute(state, task.reason, true, pane_id.is_some());
	let target_host = task_host_id(session, &task.node);
	let same_host = parent_host.is_some() && target_host == parent_host;
	let node_name = node_display_name(session, &task.node);
	let (host_short, host_full) = if same_host || node_name.is_empty() {
		(None, None)
	} else {
		let short = short_host_name(session, &node_name, target_host);
		(Some(short), Some(node_name))
	};
	let detail = state.row_meta(task.reason, Some(task.updated_ms), task.ended_ms, now_ms, is_phone);
	Row {
		dom_key: format!("task:{}", task.id),
		pane_id,
		task_id: Some(task.id.clone()),
		title: task.title.clone(),
		host_short,
		host_full,
		dir: task.cwd.to_string_lossy().into_owned(),
		card: None,
		detail,
		state,
		reason: task.reason,
		ops,
		focused: pane_id.is_some() && focused == pane_id,
		open: true,
		children: Vec::new(),
		links: Vec::new(),
		completed_count: 0,
		completed_folded: false,
	}
}

struct BuildCtx<'a> {
	session:     &'a Session,
	query:       &'a str,
	now:         jiff::Timestamp,
	now_ms:      u64,
	is_phone:    bool,
	focused:     Option<u64>,
	children_of: &'a HashMap<u64, Vec<u64>>,
	#[cfg(native)]
	tasks:       &'a TaskIndex,
}

fn build_row(
	ctx: &BuildCtx<'_>,
	panel: &mut Panel,
	pane_id: u64,
	parent_host: Option<HostId>,
) -> Option<Row> {
	let is_link = parent_host.is_some();
	let pane = ctx.session.pane(pane_id)?;
	let host_id = host_of(pane_id);
	let node = ctx.session.host(host_id)?;
	let mut card = deck::Card::of(ctx.session, pane);
	// The row's light tells its state.
	card.mark = None;
	let group = state::group_of(pane);
	#[cfg(native)]
	let thread_id = pane.agent.thread.as_ref().map(|t| t.id.as_str());
	#[cfg(native)]
	let task = thread_id.and_then(|id| ctx.tasks.by_chat.get(id));
	let connected = node.link.state == HostState::Connected;
	#[cfg(native)]
	let (task_id, state, reason, ops) = if let Some(t) = task {
		let s = SubtaskState::Task(t.state);
		(Some(t.id.clone()), s, t.reason, TaskOps::compute(s, t.reason, true, true))
	} else {
		let s = SubtaskState::from_pane(pane, connected);
		(None, s, None, TaskOps::compute(s, None, false, true))
	};
	#[cfg(not(native))]
	let (task_id, state, reason, ops) = {
		let s = SubtaskState::from_pane(pane, connected);
		(None, s, None, TaskOps::compute(s, None, false, true))
	};
	let detail = if panel.usage {
		panel.tokens(pane).map_or_else(String::new, usage::tokens)
	} else if is_link {
		#[cfg(native)]
		let (since_ms, ended_ms) = if let Some(t) = task {
			(Some(t.updated_ms), t.ended_ms)
		} else {
			let pane_ms = pane
				.signals
				.since
				.and_then(|ts| u64::try_from(ts.as_millisecond()).ok());
			(pane_ms, pane_ms)
		};
		#[cfg(not(native))]
		let (since_ms, ended_ms) = {
			let pane_ms = pane
				.signals
				.since
				.and_then(|ts| u64::try_from(ts.as_millisecond()).ok());
			(pane_ms, pane_ms)
		};
		state.row_meta(reason, since_ms, ended_ms, ctx.now_ms, ctx.is_phone)
	} else if matches!(group, Group::Failed | Group::Waiting) {
		group.heading().into_owned()
	} else {
		pane.signals.since.map_or_else(
			|| {
				if matches!(group, Group::Working) {
					group.heading().into_owned()
				} else {
					String::new()
				}
			},
			|since| standing::span(group, since, ctx.now),
		)
	};
	let children = children(pane, panel);
	let mut links: Vec<Row> = ctx
		.children_of
		.get(&pane_id)
		.into_iter()
		.flatten()
		.filter_map(|&child_id| build_row(ctx, panel, child_id, Some(host_id)))
		.collect();
	#[cfg(native)]
	if let Some(parent_thread) = thread_id
		&& let Some(parent_tasks) = ctx.tasks.by_parent.get(parent_thread)
	{
		let represented_chats: HashSet<&str> = links
			.iter()
			.filter_map(|r| {
				r.pane_id
					.and_then(|pid| ctx.session.pane(pid))
					.and_then(|p| p.agent.thread.as_ref())
					.map(|t| t.id.as_str())
			})
			.collect();
		for t in parent_tasks {
			if !represented_chats.contains(t.chat.as_str()) {
				links.push(build_task_only_row(
					ctx.session,
					t,
					Some(host_id),
					ctx.now_ms,
					ctx.is_phone,
					ctx.focused,
				));
			}
		}
	}
	// Completed subtasks show by default; a quiet inline toggle at the end of
	// each parent's subtasks folds or unfolds them (always shown during search).
	let completed_count = if ctx.query.is_empty() {
		links
			.iter()
			.filter(|link| link.state.is_completed())
			.count()
	} else {
		0
	};
	let completed_folded = completed_count > 0 && panel.hidden_completed.contains(&pane_id);
	if completed_folded {
		links.retain(|link| !link.state.is_completed());
	}
	let (row_title, host_short, host_full) = if is_link {
		let t = title(pane);
		if parent_host == Some(host_id) || node.name.is_empty() {
			(t, None, None)
		} else {
			let short = short_host_name(ctx.session, &node.name, Some(host_id));
			(t, Some(short), Some(node.name.clone()))
		}
	} else {
		(card.beside(session_title(ctx.session, pane)), None, None)
	};
	Some(Row {
		dom_key: format!("pane:{}", pane.id),
		pane_id: Some(pane.id),
		task_id,
		title: row_title,
		host_short,
		host_full,
		dir: pane.dir.path.to_string_lossy().into_owned(),
		card: Some(card),
		detail,
		state,
		reason,
		ops,
		focused: ctx.focused == Some(pane.id),
		open: is_open(panel, ctx.query, &Folder::Agent(pane.id)),
		children,
		links,
		completed_count,
		completed_folded,
	})
}

fn filter_row(row: &mut Row, query: &str, ancestor_matched: bool) -> bool {
	let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(query);
	if ancestor_matched
		|| matches(&row.title)
		|| row.host_full.as_deref().is_some_and(matches)
		|| matches(&row.dir)
	{
		return true;
	}
	row.children.retain(|c| matches(&c.label));
	row.links.retain_mut(|link| filter_row(link, query, false));
	!row.children.is_empty() || !row.links.is_empty()
}

fn machines(session: &Session, panel: &mut Panel, query: &str, is_phone: bool) -> Vec<Machine> {
	let mut machines = Vec::new();
	let now = stencil_time::clock::now();
	let now_ms = u64::try_from(now.as_millisecond()).unwrap_or_default();
	let focused = session.focus_id();
	panel.children.retain(|&id, _| session.pane(id).is_some());
	panel
		.turn_tokens
		.retain(|&id, _| session.pane(id).is_some());
	panel
		.hidden_completed
		.retain(|&id| session.pane(id).is_some());
	let eligible: HashSet<u64> = session
		.panes
		.iter()
		.filter(|p| {
			p.body.is_program()
				&& p.is_agent()
				&& session.pane_space(p.id).is_some()
				&& session.host(host_of(p.id)).is_some()
		})
		.map(|p| p.id)
		.collect();
	let (owned, children_of) = delegation_forest(session, &eligible);
	#[cfg(native)]
	let tasks = TaskIndex::build(session);
	let ctx = BuildCtx {
		session,
		query,
		now,
		now_ms,
		is_phone,
		focused,
		children_of: &children_of,
		#[cfg(native)]
		tasks: &tasks,
	};
	for host in session.hosts() {
		let mut folders: Vec<Workspace> = Vec::new();
		let mut indices = HashMap::default();
		for pane in session.panes.iter().filter(|p| host_of(p.id) == host.id) {
			if !eligible.contains(&pane.id) || owned.contains(&pane.id) {
				continue;
			}
			let Some(row) = build_row(&ctx, panel, pane.id, None) else {
				continue;
			};
			let path = &pane.dir.path;
			let index = *indices.entry(path).or_insert_with(|| {
				let name = folder_name(path);
				folders.push(Workspace {
					path:   path.clone(),
					name:   if name.is_empty() {
						session.place(pane).label
					} else {
						name
					},
					target: pane.id,
					open:   is_open(panel, query, &Folder::Directory(host.id, path.clone())),
					rows:   Vec::new(),
				});
				folders.len() - 1
			});
			let folder = &mut folders[index];
			if session.focus_recency(pane.id) > session.focus_recency(folder.target) {
				folder.target = pane.id;
			}
			folder.rows.push(row);
		}
		let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(query);
		if !matches(&host.name) {
			folders.retain_mut(|folder| {
				if matches(&folder.name) || matches(&folder.path.to_string_lossy()) {
					return !folder.rows.is_empty();
				}
				folder.rows.retain_mut(|row| filter_row(row, query, false));
				!folder.rows.is_empty()
			});
			if folders.is_empty() {
				continue;
			}
		}
		machines.push(Machine {
			id: host.id,
			name: host.name.clone(),
			state: if host.link.state == HostState::Connected {
				String::new()
			} else {
				host.link.state.describe()
			},
			open: is_open(panel, query, &Folder::Machine(host.id)),
			folders,
		});
	}
	machines
}

fn children(pane: &Pane, panel: &mut Panel) -> Vec<Child> {
	let Some(surface) = pane
		.term
		.as_ref()
		.and_then(|term| term.screen().surfaces().live())
		.filter(|s| s.chat())
	else {
		return Vec::new();
	};
	let stamp = discover::stamp(surface.key(), surface.doc());
	if let Some(cache) = panel.children.get(&pane.id)
		&& cache.stamp == stamp
	{
		return cache.rows.clone();
	}
	let rows: Vec<_> = discover::discover(surface.doc())
		.into_iter()
		.map(|child| {
			let state = match child.status.as_str() {
				"running" => SubtaskState::Task(State::Running),
				"pending" | "queued" => SubtaskState::Task(State::Queued),
				"failed" | "error" => SubtaskState::Task(State::Failed),
				"done" | "completed" => SubtaskState::Task(State::Done),
				_ => SubtaskState::Idle,
			};
			let meta = state.label(None).into_owned();
			Child {
				id: child.id,
				label: if child.task.is_empty() {
					child.name
				} else {
					child.task
				},
				state,
				meta,
				nested: child.parent.is_some(),
			}
		})
		.collect();
	panel
		.children
		.insert(pane.id, Children { stamp, rows: rows.clone() });
	rows
}

fn fold(doc: &mut Document, parent: NodeId, key: Folder, open: bool) -> NodeId {
	ui!(retain doc, parent =>
		<button class="ap-fold" tabindex="-1" aria-expanded={if open {"true"} else {"false"}}
			aria-label={if open {tr!("stage.needs.collapse")} else {tr!("stage.needs.expand")}}
			on:click={Action::Fold(key)}>
			if open { <i:chev/> } else { <i:chev-r/> }
		</button>
	)
}

/// An agent's own light: a dot in every state it can tell, its color the
/// state's; a subtask's finish and failure have marks of their own
/// ([`paint_status_mark`]).
fn paint_light(doc: &mut Document, parent: NodeId, state: SubtaskState) -> NodeId {
	match state {
		SubtaskState::Task(State::Done) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="done" aria-hidden="true"><span class="ap-dot done"/></span>
		),
		SubtaskState::Task(State::Failed) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="failed" aria-hidden="true"><span class="ap-dot failed"/></span>
		),
		state => paint_status_mark(doc, parent, state),
	}
}

fn paint_status_mark(doc: &mut Document, parent: NodeId, state: SubtaskState) -> NodeId {
	match state {
		SubtaskState::Task(State::Queued) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="queued" aria-hidden="true"><i:clock/></span>
		),
		SubtaskState::Task(State::Starting) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="starting" aria-hidden="true"><i:circle-dashed/></span>
		),
		SubtaskState::Task(State::Running) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="running" aria-hidden="true"><span class="ap-dot working"/></span>
		),
		SubtaskState::Task(State::AwaitingApproval) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="awaiting_approval" aria-hidden="true"><span class="ap-dot warn"/></span>
		),
		SubtaskState::Task(State::Offline) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="offline" aria-hidden="true"><i:circle-dashed/></span>
		),
		SubtaskState::Task(State::Done) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="done" aria-hidden="true"><i:check/></span>
		),
		SubtaskState::Task(State::Failed) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="failed" aria-hidden="true"><i:x/></span>
		),
		SubtaskState::Task(State::Cancelled) => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="cancelled" aria-hidden="true"><i:slash-circle/></span>
		),
		SubtaskState::Idle => ui!(retain doc, parent =>
			<span class="ap-st" data-task-state="idle" aria-hidden="true"><span class="ap-dot idle"/></span>
		),
	}
}

fn paint(
	doc: &mut Document,
	list: NodeId,
	machines: &[Machine],
	active: Option<&ItemKey>,
	index_map: &HashMap<ItemKey, usize>,
	overlay: &Overlay,
) {
	ui!(patch doc, list =>
		<div class="ap-list" role="tree" aria-label={tr!("core.palette_group.agents")}>
			if machines.is_empty() {
				<div class="ap-empty">{tr!("stage.find.no_matches")}</div>
			}
			for host in machines, key = host.id {
				<div class="ap-machine">
					<div class="ap-line">
						if !host.folders.is_empty() {
							{|doc, parent| fold(doc, parent, Folder::Machine(host.id), host.open)}
						}
						<button class="ap-host" class:leaf={host.folders.is_empty()}
							role="treeitem" aria-level="1"
							aria-expanded={(!host.folders.is_empty()).then_some(if host.open { "true" } else { "false" })}
							aria-selected={if active == Some(&ItemKey::Machine(host.id)) { "true" } else { "false" }}
							tabindex={if active == Some(&ItemKey::Machine(host.id)) { "0" } else { "-1" }}
							data-ap-idx={index_map.get(&ItemKey::Machine(host.id)).map(usize::to_string)}
							on:click={Action::Host(host.id)}>
							<span class="ap-name">{host.name.as_str()}</span>
							<span class="ap-meta">{host.state.as_str()}</span>
						</button>
					</div>
					if host.open && !host.folders.is_empty() {
						for folder in &host.folders, key = folder.path.clone() {
							<div class="ap-work">
								<div class="ap-line">
									if !folder.rows.is_empty() {
										{|doc, parent| fold(doc, parent, Folder::Directory(host.id, folder.path.clone()), folder.open)}
									}
									<button class="ap-dir" class:leaf={folder.rows.is_empty()}
										role="treeitem" aria-level="2"
										aria-expanded={(!folder.rows.is_empty()).then_some(if folder.open { "true" } else { "false" })}
										aria-selected={if active == Some(&ItemKey::Directory(host.id, folder.path.clone())) { "true" } else { "false" }}
										tabindex={if active == Some(&ItemKey::Directory(host.id, folder.path.clone())) { "0" } else { "-1" }}
										data-ap-idx={index_map.get(&ItemKey::Directory(host.id, folder.path.clone())).map(usize::to_string)}
										on:click={Action::Workspace(folder.target)}>
										<i:folder/><span class="ap-name">{folder.name.as_str()}</span>
									</button>
								</div>
								if folder.open && !folder.rows.is_empty() {
									for row in &folder.rows, key = row.dom_key.clone() {
										<div>{|doc, parent| agent(doc, parent, row, active, index_map, overlay)}</div>
									}
								}
							</div>
						}
					}
				</div>
			}
		</div>
	);
}

fn agent(
	doc: &mut Document,
	parent: NodeId,
	row: &Row,
	active: Option<&ItemKey>,
	index_map: &HashMap<ItemKey, usize>,
	overlay: &Overlay,
) -> NodeId {
	let pane_id = row.pane_id.expect("top-level agent row has pane_id");
	let hidden = if row.completed_folded {
		row.completed_count
	} else {
		0
	};
	let count = row.children.len() + row.links.len() + hidden;
	let agent_key = ItemKey::Agent(pane_id);
	let agent_active = active == Some(&agent_key);
	let card = row.card.expect("top-level agent row has deck card");
	ui!(retain doc, parent =>
		<div class="ap-thread">
			<div class="ap-line" class:current={row.focused}>
				if count > 0 {
					{|doc, parent| fold(doc, parent, Folder::Agent(pane_id), row.open)}
				}
				<button class="ap-agent" class:leaf={count == 0}
					role="treeitem" aria-level="3"
					aria-expanded={(count > 0).then_some(if row.open { "true" } else { "false" })}
					aria-selected={if agent_active { "true" } else { "false" }}
					tabindex={if agent_active { "0" } else { "-1" }}
					data-ap-idx={index_map.get(&agent_key).map(usize::to_string)}
					on:click={Action::Open(pane_id, None)}>
					{|doc, parent| paint_light(doc, parent, row.state)}
					<span class="ap-icon" memo={card}>
						{|doc, parent| deck::face(doc, parent, &card)}
					</span>
					<span class="ap-name">{row.title.as_str()}</span>
					if count > 0 && !row.open { <span class="ap-meta">{count}</span> }
					<span class="ap-meta">{row.detail.as_str()}</span>
				</button>
			</div>
			if row.open {
				for child in &row.children, key = child.id.clone() {
					<button class="ap-child" class:nested={child.nested}
						role="treeitem" aria-level={if child.nested { "5" } else { "4" }}
						data-task-state={child.state.key()}
						aria-selected={if active == Some(&ItemKey::Child(pane_id, child.id.clone())) { "true" } else { "false" }}
						tabindex={if active == Some(&ItemKey::Child(pane_id, child.id.clone())) { "0" } else { "-1" }}
						data-ap-idx={index_map.get(&ItemKey::Child(pane_id, child.id.clone())).map(usize::to_string)}
						on:click={Action::Open(pane_id, Some(child.id.clone()))}>
						{|doc, parent| paint_status_mark(doc, parent, child.state)}
						<span class="ap-sub-text">
							<span class="ap-name">{child.label.as_str()}</span>
							if !child.meta.is_empty() {
								<span class="ap-meta" data-task-state={child.state.key()}>{child.meta.as_str()}</span>
							}
						</span>
					</button>
				}
				for link in &row.links, key = link.dom_key.clone() {
					<div>{|doc, parent| paint_link(doc, parent, link, 1, active, index_map, overlay)}</div>
				}
				if row.completed_count > 0 {
					{|doc, parent| paint_completed_fold(doc, parent, pane_id, row.completed_count, row.completed_folded, 4, active, index_map)}
				}
			}
		</div>
	)
}

fn paint_completed_fold(
	doc: &mut Document,
	parent: NodeId,
	owner_pane: u64,
	count: usize,
	folded: bool,
	level: usize,
	active: Option<&ItemKey>,
	index_map: &HashMap<ItemKey, usize>,
) -> NodeId {
	let key = ItemKey::CompletedFold(owner_pane);
	let selected = active == Some(&key);
	let level_str = level.to_string();
	let label = if folded {
		tr!("stage.tasks.completed_count", count = Arg::display(&count))
	} else {
		tr!("stage.tasks.hide_completed_count", count = Arg::display(&count))
	};
	ui!(retain doc, parent =>
		<button class="ap-done-fold" role="treeitem" aria-level={level_str.as_str()}
			aria-expanded={if folded { "false" } else { "true" }}
			aria-selected={if selected { "true" } else { "false" }}
			tabindex={if selected { "0" } else { "-1" }}
			data-ap-idx={index_map.get(&key).map(usize::to_string)}
			data-ap-completed-owner={owner_pane.to_string()}
			on:click={Action::ToggleCompleted(owner_pane)}>
			if folded { <i:chev-r/> }
			<span class="ap-name">{label.as_str()}</span>
		</button>
	)
}

#[cfg(native)]
const fn has_desktop_actions(ops: TaskOps, has_task: bool) -> bool {
	has_task && (ops.approve || ops.view_result || ops.cancel)
}

#[cfg(not(native))]
const fn has_desktop_actions(_ops: TaskOps, _has_task: bool) -> bool {
	false
}

/// Renders at most two quiet icon actions on desktop hover/focus:
/// left = current primary action (Review approval when waiting, else View
/// result), right = Cancel (only while cancellable). Follow-up and Open pane
/// live in the popovers and keyboard shortcuts (`f`, `Enter`).
#[cfg(native)]
fn paint_task_actions(
	doc: &mut Document,
	parent: NodeId,
	row: &Row,
	key: &ItemKey,
	selected: bool,
	overlay: &Overlay,
) -> NodeId {
	let Some(task_id) = row.task_id.as_ref() else {
		return ui!(retain doc, parent => <span class="ap-acts" hidden/>);
	};
	let tab = if selected { "0" } else { "-1" };
	let open_kind = overlay.open_kind_for(task_id);
	let ops = row.ops;
	ui!(retain doc, parent =>
		<div class="ap-acts">
			if ops.approve {
				<button class="ap-act warn" data-ap-act="approve" tabindex={tab}
					aria-haspopup="dialog"
					aria-expanded={if open_kind == Some(PopoverKind::Approval) { "true" } else { "false" }}
					aria-label={tr!("stage.tasks.action_review_approval")}
					title={tr!("stage.tasks.action_review_approval")}
					on:click={Action::TaskPopover(PopoverKind::Approval, task_id.clone(), Some(key.clone()))}>
					<i:shield-alert/>
				</button>
			} else if ops.view_result {
				<button class="ap-act" data-ap-act="result" tabindex={tab}
					aria-haspopup="dialog"
					aria-expanded={if open_kind == Some(PopoverKind::Result) { "true" } else { "false" }}
					aria-label={tr!("stage.tasks.action_view_result")}
					title={tr!("stage.tasks.action_view_result")}
					on:click={Action::TaskPopover(PopoverKind::Result, task_id.clone(), Some(key.clone()))}>
					<i:doc/>
				</button>
			}
			if ops.cancel {
				<button class="ap-act bad" data-ap-act="cancel" tabindex={tab}
					aria-label={tr!("stage.tasks.action_cancel")}
					title={tr!("stage.tasks.action_cancel")}
					on:click={Action::TaskCancel(task_id.clone())}>
					<i:x/>
				</button>
			}
		</div>
	)
}

#[cfg(native)]
fn paint_phone_more(doc: &mut Document, parent: NodeId, task_id: &str) -> NodeId {
	ui!(retain doc, parent =>
		<button class="ap-more" data-ap-act="more" tabindex="-1"
			aria-haspopup="dialog"
			aria-label={tr!("stage.tasks.action_more")}
			title={tr!("stage.tasks.action_more")}
			on:click={Action::TaskPhoneSheet(task_id.to_owned())}>
			<i:more/>
		</button>
	)
}

fn paint_link(
	doc: &mut Document,
	parent: NodeId,
	row: &Row,
	depth: usize,
	active: Option<&ItemKey>,
	index_map: &HashMap<ItemKey, usize>,
	overlay: &Overlay,
) -> NodeId {
	let hidden = if row.completed_folded {
		row.completed_count
	} else {
		0
	};
	let count = row.children.len() + row.links.len() + hidden;
	let nested = depth > 1;
	let level = (3 + depth).to_string();
	let child_level = (4 + depth).to_string();
	let key = row_key(row);
	let selected = active == Some(&key);
	let has_task = row.task_id.is_some();
	let has_desktop_acts = has_desktop_actions(row.ops, has_task);
	let has_phone_acts = row.ops.has_actions(has_task);
	let has_pop = row
		.task_id
		.as_deref()
		.is_some_and(|tid| overlay.is_open_for(tid));
	let state_key = row.state.key();
	let status_aria = row.state.label(row.reason);
	let full_title = match row.host_full.as_deref() {
		Some(host) => format!("{} · {host}", row.title),
		None => row.title.clone(),
	};
	let row_aria = if status_aria.is_empty() {
		row.host_full.as_ref().map(|_| full_title.clone())
	} else {
		Some(format!("{full_title} — {status_aria}"))
	};
	let has_tail = row.host_short.is_some() || (count > 0 && !row.open) || !row.detail.is_empty();
	ui!(retain doc, parent =>
		<div class="ap-sub">
			<div class="ap-line ap-subline"
				class:ap-sub-branch={count > 0 && row.pane_id.is_some()}
				class:nested={nested}
				class:current={row.focused}
				class:has-actions={has_desktop_acts}
				class:has-pop={has_pop}
				data-task-state={state_key}
				data-ap-task={row.task_id.as_deref()}>
				if count > 0
					&& let Some(pid) = row.pane_id
				{
					{|doc, parent| fold(doc, parent, Folder::Agent(pid), row.open)}
				}
				<button class="ap-child"
					class:ap-branch={count > 0 && row.pane_id.is_some()}
					class:nested={nested}
					role="treeitem" aria-level={level.as_str()}
					aria-expanded={(count > 0 && row.pane_id.is_some()).then_some(if row.open { "true" } else { "false" })}
					aria-selected={if selected { "true" } else { "false" }}
					aria-label={row_aria.as_deref()}
					title={full_title.as_str()}
					tabindex={if selected { "0" } else { "-1" }}
					data-task-state={state_key}
					data-ap-task={row.task_id.as_deref()}
					data-ap-idx={index_map.get(&key).map(usize::to_string)}
					on:click={row_activate(row)}>
					{|doc, parent| paint_status_mark(doc, parent, row.state)}
					<span class="ap-sub-text" class:has-host={row.host_short.is_some()}>
						<span class="ap-name">{row.title.as_str()}</span>
						if has_tail {
							<span class="ap-sub-tail">
								if let Some(host) = row.host_short.as_deref() {
									<span class="ap-sub-host">{host}</span>
								}
								if count > 0 && !row.open { <span class="ap-meta">{count}</span> }
								if !row.detail.is_empty() {
									<span class="ap-meta" data-task-state={state_key}>{row.detail.as_str()}</span>
								}
							</span>
						}
					</span>
				</button>
				if has_desktop_acts {
					{|doc, parent| {
						#[cfg(native)]
						{ paint_task_actions(doc, parent, row, &key, selected, overlay) }
						#[cfg(not(native))]
						{ let _ = (row, &key, selected, overlay); ui!(retain doc, parent => <span hidden/>) }
					}}
				}
				if has_phone_acts
					&& let Some(tid) = row.task_id.as_deref()
				{
					{|doc, parent| {
						#[cfg(native)]
						{ paint_phone_more(doc, parent, tid) }
						#[cfg(not(native))]
						{ let _ = tid; ui!(retain doc, parent => <span hidden/>) }
					}}
				}
			</div>
			if row.open && count > 0 {
				if let Some(pid) = row.pane_id {
					for child in &row.children, key = child.id.clone() {
						<button class="ap-child nested"
							role="treeitem" aria-level={child_level.as_str()}
							data-task-state={child.state.key()}
							aria-selected={if active == Some(&ItemKey::Child(pid, child.id.clone())) { "true" } else { "false" }}
							tabindex={if active == Some(&ItemKey::Child(pid, child.id.clone())) { "0" } else { "-1" }}
							data-ap-idx={index_map.get(&ItemKey::Child(pid, child.id.clone())).map(usize::to_string)}
							on:click={Action::Open(pid, Some(child.id.clone()))}>
							{|doc, parent| paint_status_mark(doc, parent, child.state)}
							<span class="ap-sub-text">
								<span class="ap-name">{child.label.as_str()}</span>
								if !child.meta.is_empty() {
									<span class="ap-meta" data-task-state={child.state.key()}>{child.meta.as_str()}</span>
								}
							</span>
						</button>
					}
				}
				for link in &row.links, key = link.dom_key.clone() {
					<div>{|doc, parent| paint_link(doc, parent, link, depth + 1, active, index_map, overlay)}</div>
				}
				if row.completed_count > 0
					&& let Some(pid) = row.pane_id
				{
					{|doc, parent| paint_completed_fold(doc, parent, pid, row.completed_count, row.completed_folded, 4 + depth, active, index_map)}
				}
			}
		</div>
	)
}
