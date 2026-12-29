//! The window's agent navigator: the folders its chats work in, each with
//! those chats, whichever machine they run on. A folder of one name on several
//! machines is one, as a repository's checkouts are; what the user pinned
//! stands before them all. A chat's row is its light and its title; the machine
//! is told on hover ([`card`]), as are a folder's machines and its chats on
//! each. An agent can have delegated task subtasks (backed by orchestration
//! records and/or live panes) and in-surface subagent children.

mod card;
pub(super) mod delegates;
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
	deck, guard, panedrag, phone,
	reactive::{self, Change, Phase, Reaction},
	stage, standing, workplane,
};
#[cfg(native)]
use crate::session::orchestration::api;
use crate::session::{
	Pane, Session,
	hosts::{HostId, HostState, LOCAL, host_of},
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
	/// What the user folded or unfolded: the pinned chats start in sight,
	/// every folder and agent folded.
	toggled:          HashSet<Folder>,
	search_query:     String,
	search_folded:    HashSet<Folder>,
	usage:            bool,
	hidden_completed: HashSet<u64>,
	/// Finished subagents the user put away, by their chat's pane and id. One
	/// that works again is back.
	released:         HashSet<(u64, String)>,
	children:         HashMap<u64, Children>,
	/// The rows shown, by folder.
	folders:          Vec<Workspace>,
	items:            Vec<NavItem>,
	active:           Option<ItemKey>,
	focus_list:       bool,
	overlay:          Overlay,
	card:             card::HoverCard,
	/// Where the chats' spending and the providers' usage draw.
	usage_slot:       Option<NodeId>,
	/// What each folder's chats spent, a search's misses among them, while
	/// usage shows.
	spending:         Vec<usage::Project>,
	/// The drag of its edge under way.
	drag:             Option<resize::Drag>,
	/// What each chat's transcript tells of its tokens, as of a revision.
	turn_tokens:      HashMap<u64, (TranscriptStamp, Option<u64>)>,
	/// The agents the chats' trays show.
	trays:            delegates::Trays,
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

	/// What `pane`'s session spent, and how its row tells it (`41K · $0.42`):
	/// the tokens of all its turns where its dock counts them, else
	/// [`tokens`](Self::tokens).
	fn spent(&mut self, pane: &Pane) -> (usage::Spent, String) {
		use crate::agent_snapshot as read;
		let screen = pane.term.as_ref().or(pane.ended.as_ref());
		let dock = screen.and_then(|term| Some(read::chat_surface(term.screen())?.doc()));
		let tokens = dock
			.and_then(read::session_tokens)
			.or_else(|| self.tokens(pane));
		let cost = dock.and_then(read::session_cost);
		let cents = cost.as_deref().and_then(read::parse_usage_cents);
		let told = tokens.map(usage::tokens).into_iter().chain(cost);
		let spent = usage::Spent {
			chats:  1,
			tokens: tokens.unwrap_or(0),
			cents:  cents.map_or(0, u64::from),
		};
		(spent, told.collect::<Vec<_>>().join(" · "))
	}
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Folder {
	/// The chats kept at the top.
	Pinned,
	/// A folder by its name, and which of those one machine has by that name.
	Directory(String, usize),
	Agent(u64),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum ItemKey {
	Folder(Folder),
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
	/// Whether it is pinned, for a chat that can be.
	pinned:   Option<bool>,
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
	id:      String,
	label:   String,
	state:   SubtaskState,
	meta:    String,
	nested:  bool,
	current: bool,
}

#[derive(Clone)]
enum Action {
	Fold(Folder),
	Open(u64, Option<String>),
	/// Keeps a chat at the top, or no longer.
	Pin(u64, bool),
	/// Closes a chat that rests. Its conversation stays with its agent.
	Archive(u64),
	ChatSheet(u64),
	Usage,
	ToggleCompleted(u64),
	/// Puts a finished subagent of this pane's chat away.
	Release(u64, String),
	/// The same for all of its finished subagents and tasks.
	ReleaseCompleted(u64),
	#[cfg(native)]
	TaskPopover(PopoverKind, String, Option<ItemKey>),
	#[cfg(native)]
	TaskCancel(String),
	#[cfg(native)]
	TaskArchive(String),
	#[cfg(native)]
	TaskPhoneSheet(String),
}

/// Keep the outgoing sidebar laid out but out of the focus and hit paths.
/// A second toggle retargets the CSS transitions and replaces their cleanup.
fn sync_visibility(doc: &mut Document, open: bool) {
	let html = doc.root();
	if doc.has_class(html, "tn-agents-open") == open {
		return;
	}
	let root = doc
		.get_element_by_id("tn-agents")
		.expect("mounted navigator");
	if open {
		doc.remove_attr(root, "inert");
	} else {
		doc.set_attr(root, "inert", true);
	}
	doc.toggle_class(html, "tn-agents-open", open);
	if doc.rendered(doc.body()) {
		doc.add_class(html, "tn-agents-sliding");
		// The spring's tail (--tn-pane-slide). Outside the slide the edge
		// follows a resize directly.
		doc.debounce(root, 500.0, move |doc| {
			doc.remove_class(html, "tn-agents-sliding");
		});
	}
}

pub(super) fn close(app: &mut Tern) {
	if !app.agent_panel.open {
		return;
	}
	overlay::close(app, false);
	app.agent_panel.open = false;
	forget_rows(app);
	let doc = &mut app.ui;
	sync_visibility(doc, false);
	for name in ["tn-agents-toggle", "tn-ph-agents"] {
		if let Some(button) = doc.get_element_by_id(name) {
			doc.patch_attr(button, "aria-pressed", "false");
		}
	}
}

/// Drops what a closed list showed.
fn forget_rows(app: &mut Tern) {
	card::close(app);
	let panel = &mut app.agent_panel;
	panel.children.clear();
	panel.folders.clear();
	panel.items.clear();
	panel.focus_list = false;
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
	doc.on_event(root, EventKind::PointerDown, |doc, ev| {
		if doc.direct(ev.pointer) {
			return;
		}
		// Pressing a row's button leaves the keys where they are, in the chat
		// being written to: from here they would run the row's shortcuts.
		if doc.closest(ev.target, ".ap-act").is_some() {
			ev.prevent();
			return;
		}
		if doc.closest(ev.target, ".ap-fold").is_some() {
			return;
		}
		// A chat's row is a handle of its pane: dragged onto the stage it
		// lands as a pane dragged by its grip does.
		let Some(idx) = row_treeitem(doc, ev.target).and_then(|node| item_index(doc, node)) else {
			return;
		};
		let ev = ev.clone();
		super::defer(doc, move |app| {
			if let Some(&ItemKey::Agent(pane)) = app.agent_panel.items.get(idx).map(|item| &item.key) {
				panedrag::arm(app, panedrag::Dragged::Pane(pane), &ev);
			}
		});
	});
	doc.on_event(root, EventKind::KeyDown, move |doc, ev| {
		if ev.key == Some(Key::Escape) {
			ev.stop();
			ev.prevent();
			if is_descendant(doc, ev.target, list)
				&& doc.has_class(ev.target, "ap-act")
				&& let Some(row_btn) = row_treeitem(doc, ev.target)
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
			Some(Key::Char(c)) if c.eq_ignore_ascii_case(&'p') => {
				if let Some(i) = idx {
					ev.stop();
					ev.prevent();
					super::defer(doc, move |app| pin_shortcut(app, i));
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
	card::attach(app, list);
	resize::mount(app, root);
	locale_changed(app);
}

pub(super) fn locale_changed(app: &mut Tern) {
	let doc = &mut app.ui;
	for (name, label) in [
		("ap-caption", tr!("core.palette_group.agents")),
		("ap-usage-label", tr!("widgets.editor_groups.usage")),
		("ap-switch-label", tr!("core.commands.switch_host")),
	] {
		if let Some(node) = doc.get_element_by_id(name) {
			doc.set_text(node, &label);
		}
	}
	for name in ["tn-agents-toggle", "tn-ph-agents", "tn-agents"] {
		if let Some(node) = doc.get_element_by_id(name) {
			let label = tr!("core.palette_group.agents");
			doc.set_attr(node, "aria-label", label.clone());
			if name == "tn-ph-agents" {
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
				&mut app.agent_panel.toggled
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
		Action::Release(pane, child) => {
			app.agent_panel.released.insert((pane, child));
		},
		Action::ReleaseCompleted(pane) => release_completed(app, pane),
		Action::Pin(pane, pinned) => app.session.pin_chat(pane, pinned),
		Action::Archive(pane) => {
			guard::close(app, guard::Target::Pane(pane));
		},
		Action::ChatSheet(pane) => {
			card::open_sheet(app, pane);
			return;
		},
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
		Action::TaskArchive(task_id) => {
			overlay::archive_task(app, &task_id);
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

/// Puts away every completed subagent and task of pane `pane`'s chat.
fn release_completed(app: &mut Tern, pane: u64) {
	let panel = &mut app.agent_panel;
	let done = panel.children.get(&pane).into_iter().flat_map(|c| &c.rows);
	let done: Vec<_> = done
		.filter(|child| child.state.is_completed())
		.map(|child| (pane, child.id.clone()))
		.collect();
	panel.released.extend(done);
	panel.hidden_completed.remove(&pane);
	#[cfg(native)]
	if let Ok(parent) = api::chat_ref(&mut app.session, pane) {
		for task in api::tasks(&app.session, Some(&parent)) {
			if task.state == State::Done {
				overlay::archive_task(app, &task.id);
			}
		}
	}
}

/// Resolve the link again at activation, after any close or session switch.
pub(super) fn return_to_parent(app: &mut Tern, child: u64) -> bool {
	let Some(pane) = app.session.focused().filter(|p| p.id == child) else {
		return false;
	};
	let Some(parent) = app.session.parent_chat(pane) else {
		return false;
	};
	act(app, Action::Open(parent.id, None));
	true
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
		sync_visibility(doc, open);
		for (name, active) in
			[("tn-agents-toggle", open), ("tn-ph-agents", open), ("ap-usage", app.agent_panel.usage)]
		{
			if let Some(button) = doc.get_element_by_id(name) {
				doc.patch_attr(button, "aria-pressed", if active { "true" } else { "false" });
			}
		}
		if !open {
			overlay::close(app, false);
			forget_rows(app);
			return;
		}
		if change == Change::Full {
			resize::sync(app);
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
				let row = row_treeitem(doc, n)?;
				let idx = item_index(doc, row)?;
				let key = app.agent_panel.items.get(idx)?.key.clone();
				Some((key, act))
			});
		let folders = folders(&app.session, &mut app.agent_panel, &query, is_phone);
		let items = flatten(&folders);
		let active = resolve_active(app.agent_panel.active.as_ref(), &folders, &items);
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
			&folders,
			!query.is_empty(),
			app.agent_panel.active.as_ref(),
			&index_map,
			&app.agent_panel.overlay,
		);
		app.agent_panel.folders = folders;
		// Its chats' spending moves as they work.
		if let Some(slot) = app.agent_panel.usage_slot
			&& (change == Change::Full || app.agent_panel.usage)
		{
			usage::sync(app, slot);
		}
		overlay::sync(app);
		card::sync(app);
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
	let Some(line) = doc.closest(ev.target, ".ap-line") else {
		return;
	};
	let row_btn = row_treeitem(doc, ev.target);
	let idx = row_btn.and_then(|n| item_index(doc, n));
	let Ok(btns) = doc.query_all_in(line, ".ap-act") else {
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

/// `p` pins the chat of row `idx`, or lets it go; the keys stay on it.
fn pin_shortcut(app: &mut Tern, idx: usize) {
	let Some(item) = app.agent_panel.items.get(idx) else {
		return;
	};
	if let (&ItemKey::Agent(pane), Some(pinned)) = (&item.key, item.pinned) {
		app.agent_panel.focus_list = true;
		act(app, Action::Pin(pane, !pinned));
	}
}

#[cfg(native)]
fn task_key_shortcut(app: &mut Tern, idx: usize, key: Key) {
	let Some(item) = app.agent_panel.items.get(idx).cloned() else {
		return;
	};
	if key == Key::Delete && item.ops.archive {
		let action = match (item.key, item.task_id) {
			(ItemKey::Child(pane, child), _) => Action::Release(pane, child),
			(_, Some(task_id)) => Action::TaskArchive(task_id),
			(ItemKey::Agent(pane), None) => Action::Archive(pane),
			_ => return,
		};
		act(app, action);
		// The keys go on to the row that took its place.
		let last = app.agent_panel.items.len().saturating_sub(1);
		focus_item(app, idx.min(last));
		return;
	}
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

/// The tree item of the row `node` is in.
fn row_treeitem(doc: &Document, node: NodeId) -> Option<NodeId> {
	let line = doc.closest(node, ".ap-line")?;
	doc.query_all_in(line, "[role='treeitem']")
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
			if let Some(line) = doc.closest(node, ".ap-line")
				&& let Ok(acts) = doc.query_all_in(line, ".ap-act")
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
			&& let Some(line) = app.ui.closest(node, ".ap-line")
			&& let Ok(acts) = app.ui.query_all_in(line, ".ap-act")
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

/// Puts away the chat of `row`, in pane `pane`: with the task it is, if any.
fn archive_action(row: &Row, pane: u64) -> Action {
	#[cfg(native)]
	if let Some(task) = row.task_id.clone() {
		return Action::TaskArchive(task);
	}
	let _ = row;
	Action::Archive(pane)
}

fn flatten_row(items: &mut Vec<NavItem>, row: &Row, parent: ItemKey, chat: bool) {
	let agent_key = row_key(row);
	let has_children = !row.children.is_empty() || !row.links.is_empty() || row.completed_count > 0;
	items.push(NavItem {
		key:                    agent_key.clone(),
		parent:                 Some(parent),
		folder:                 row.pane_id.filter(|_| has_children).map(Folder::Agent),
		open:                   row.open,
		activate:               row_activate(row),
		pinned:                 chat.then_some(row.pinned),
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
				pinned:                 None,
				#[cfg(native)]
				task_id:                None,
				#[cfg(native)]
				ops:                    TaskOps {
					archive: child.state.is_over(),
					..TaskOps::default()
				},
			});
		}
	}
	for link in &row.links {
		flatten_row(items, link, agent_key.clone(), false);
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
			pinned:                 None,
			#[cfg(native)]
			task_id:                None,
			#[cfg(native)]
			ops:                    TaskOps::default(),
		});
	}
}

fn flatten(folders: &[Workspace]) -> Vec<NavItem> {
	let mut items = Vec::new();
	for folder in folders {
		let key = ItemKey::Folder(folder.key.clone());
		items.push(NavItem {
			key:                    key.clone(),
			parent:                 None,
			folder:                 Some(folder.key.clone()),
			open:                   folder.open,
			activate:               Action::Fold(folder.key.clone()),
			pinned:                 None,
			#[cfg(native)]
			task_id:                None,
			#[cfg(native)]
			ops:                    TaskOps::default(),
		});
		if folder.open {
			for row in &folder.rows {
				flatten_row(&mut items, row, key.clone(), true);
			}
		}
	}
	items
}

fn focused_row_key(row: &Row) -> Option<ItemKey> {
	if row.current() {
		return Some(row_key(row));
	}
	if !row.open {
		return None;
	}
	if let Some(child) = row.children.iter().find(|c| c.current) {
		return Some(ItemKey::Child(row.pane_id?, child.id.clone()));
	}
	row.links.iter().find_map(focused_row_key)
}

fn resolve_active(
	previous: Option<&ItemKey>,
	folders: &[Workspace],
	items: &[NavItem],
) -> Option<ItemKey> {
	if let Some(prev) = previous
		&& items.iter().any(|item| &item.key == prev)
	{
		return Some(prev.clone());
	}
	let open = folders.iter().filter(|folder| folder.open);
	open
		.flat_map(|folder| &folder.rows)
		.filter_map(focused_row_key)
		.find(|key| items.iter().any(|item| &item.key == key))
		.or_else(|| items.first().map(|item| item.key.clone()))
}

/// A folder chats work in, or the chats pinned.
struct Workspace {
	key:    Folder,
	name:   String,
	/// The folder it is in, when another shown has its name.
	hint:   String,
	/// Where it is on each machine that has it.
	places: Vec<Place>,
	open:   bool,
	rows:   Vec<Row>,
}

/// A folder on one machine.
struct Place {
	host:  HostId,
	path:  PathBuf,
	/// Its chats there, a search's misses among them: told on hover
	/// ([`card`]).
	chats: usize,
}

struct Row {
	/// DOM key string (stable across pane-backed and pane-less rows).
	dom_key:          String,
	pane_id:          Option<u64>,
	task_id:          Option<String>,
	title:            String,
	/// The machine it runs on, by name: told on hover, in ARIA and to search.
	machine:          String,
	/// That machine, while the window has it.
	host:             Option<HostId>,
	/// Whether it is this one.
	local:            bool,
	/// Whether to mark that it runs elsewhere: not on this machine, or for a
	/// subtask not on its agent's.
	away:             bool,
	/// The user keeps it at the top.
	pinned:           bool,
	dir:              String,
	card:             Option<deck::Card>,
	detail:           String,
	/// What it and the chats under it spent, the finished ones folded away
	/// among them: read while usage shows.
	spent:            usage::Spent,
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

impl Row {
	/// A native subagent shares its parent's pane. Highlight only the row
	/// the user is viewing, or the enclosing chat when that row is folded.
	fn current(&self) -> bool {
		if !self.open {
			return self.contains_focus();
		}
		self.focused && !self.children.iter().any(|c| c.current)
	}

	fn contains_focus(&self) -> bool {
		self.focused || self.links.iter().any(Self::contains_focus)
	}

	/// The row `key` names, this one or one under it.
	fn find(&self, key: &ItemKey) -> Option<&Self> {
		if row_key(self) == *key {
			return Some(self);
		}
		self.links.iter().find_map(|link| link.find(key))
	}

	/// Whether nothing of it is at work, waits for an answer or is out of
	/// reach.
	fn rests(&self) -> bool {
		let rests = |state: SubtaskState| state.is_over() || state == SubtaskState::Idle;
		rests(self.state)
			&& self.children.iter().all(|child| rests(child.state))
			&& self.links.iter().all(Self::rests)
	}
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

/// The user's name for the tab when this pane names it.
pub(super) fn tab_name<'a>(session: &'a Session, p: &Pane) -> Option<&'a str> {
	session
		.tab_of(p.id)
		.and_then(|i| session.tabs.get(i))
		.filter(|t| t.root.leaves().len() == 1 || t.focused_leaf() == p.id)
		.and_then(|t| t.name.as_deref())
		.map(str::trim)
		.filter(|s| !s.is_empty())
}

/// Main session title: shares the tab's title source, falling back to the
/// first prompt only while the tab has no title yet.
fn session_title(session: &Session, p: &Pane) -> String {
	tab_name(session, p)
		.map(str::to_owned)
		.or_else(|| {
			p.title()
				.map(|s| s.trim().to_owned())
				.filter(|s| !s.is_empty())
		})
		.unwrap_or_else(|| title(p))
}

/// A nested task has an assignment even when its program just says "omp".
pub(super) fn parent_title(session: &Session, pane: &Pane) -> String {
	tab_name(session, pane).map_or_else(|| title(pane), str::to_owned)
}

pub(super) fn title(p: &Pane) -> String {
	p.agent
		.thread
		.as_ref()
		.and_then(|t| t.title.clone())
		.filter(|s| !s.is_empty())
		.or_else(|| {
			p.title()
				.map(|s| s.trim().to_owned())
				.filter(|s| !s.is_empty())
		})
		.or_else(|| p.status()?.title.clone().filter(|s| !s.is_empty()))
		.or_else(|| first_prompt(p))
		.unwrap_or_else(|| p.label())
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

/// The name of the folder `path` is in, read as [`folder_name`] does.
fn parent_name(path: &Path) -> String {
	if let Some((parent, _)) = path.to_str().and_then(crate::pathlink::windows_split) {
		return folder_name(Path::new(parent));
	}
	path.parent().map_or_default(folder_name)
}

fn is_open(panel: &Panel, query: &str, key: &Folder) -> bool {
	if query.is_empty() {
		panel.toggled.contains(key) != (*key == Folder::Pinned)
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
	let state = SubtaskState::of(task.state, task.reason);
	let ops = TaskOps::compute(state, task.reason, true, pane_id.is_some());
	let host = task_host_id(session, &task.node);
	let detail = state.row_meta(task.reason, Some(task.updated_ms), task.ended_ms, now_ms, is_phone);
	Row {
		dom_key: format!("task:{}", task.id),
		pane_id,
		task_id: Some(task.id.clone()),
		title: task.title.clone(),
		machine: node_display_name(session, &task.node),
		host,
		local: host == Some(LOCAL),
		away: host.is_none() || host != parent_host,
		pinned: false,
		dir: task.cwd.to_string_lossy().into_owned(),
		card: None,
		detail,
		spent: usage::Spent::default(),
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
	#[cfg(native)]
	let thread_id = pane.agent.thread.as_ref().map(|t| t.id.as_str());
	#[cfg(native)]
	let task = thread_id.and_then(|id| ctx.tasks.by_chat.get(id));
	let connected = node.link.state == HostState::Connected;
	#[cfg(native)]
	let (task_id, state, reason, ops) = if let Some(t) = task {
		let s = SubtaskState::of(t.state, t.reason);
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
	// A chat of its own stands as it does itself, whatever once came of a task
	// another one gave it.
	let state = if is_link {
		state
	} else {
		let own = if state.is_over() {
			SubtaskState::from_pane(pane, connected)
		} else {
			state
		};
		own.lit(!state::unseen(pane))
	};
	let mut spent = usage::Spent::default();
	let detail = if panel.usage {
		let (own, told) = panel.spent(pane);
		spent = own;
		told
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
	} else {
		let since = pane.signals.since;
		since.map_or_else(String::new, |since| state::age(since, ctx.now))
	};
	let mut children = children(pane, panel);
	if !panel.released.is_empty() {
		children.retain(|child| {
			let key = (pane_id, child.id.clone());
			if child.state.is_over() {
				return !panel.released.contains(&key);
			}
			panel.released.remove(&key);
			true
		});
	}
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
		let states = links.iter().map(|link| link.state);
		states
			.chain(children.iter().map(|child| child.state))
			.filter(|state| state.is_completed())
			.count()
	} else {
		0
	};
	for link in &links {
		spent.add(link.spent);
	}
	let completed_folded = completed_count > 0 && panel.hidden_completed.contains(&pane_id);
	if completed_folded {
		links.retain(|link| !link.state.is_completed());
		children.retain(|child| !child.state.is_completed());
	}
	if ctx.focused == Some(pane.id)
		&& !children.is_empty()
		&& let Some(surface) = pane
			.term
			.as_ref()
			.and_then(|t| t.screen().surfaces().live())
		&& let Some(viewed) = tern_surface::View::viewing(surface)
	{
		let id = viewed.agent.replace('>', ".");
		if let Some(child) = children.iter_mut().find(|child| child.id == id) {
			child.current = true;
		}
	}
	let title = if is_link {
		title(pane)
	} else {
		card.beside(session_title(ctx.session, pane))
	};
	let mut row = Row {
		dom_key: format!("pane:{}", pane.id),
		pane_id: Some(pane.id),
		task_id,
		title,
		machine: node.name.clone(),
		host: Some(host_id),
		local: node.is_local(),
		away: parent_host.map_or_else(|| !node.is_local(), |parent| parent != host_id),
		pinned: pane.agent.thread.as_ref().is_some_and(|t| t.pinned),
		dir: pane.dir.path.to_string_lossy().into_owned(),
		card: Some(card),
		detail,
		spent,
		state,
		reason,
		ops,
		focused: ctx.focused == Some(pane.id),
		open: is_open(panel, ctx.query, &Folder::Agent(pane.id)),
		children,
		links,
		completed_count,
		completed_folded,
	};
	if !is_link {
		row.ops.archive = row.rests();
	}
	Some(row)
}

fn filter_row(row: &mut Row, query: &str) -> bool {
	let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(query);
	if matches(&row.title) || matches(&row.machine) || matches(&row.dir) {
		return true;
	}
	row.children.retain(|c| matches(&c.label));
	row.links.retain_mut(|link| filter_row(link, query));
	!row.children.is_empty() || !row.links.is_empty()
}

/// The folders of the chats shown, what is pinned first.
fn folders(session: &Session, panel: &mut Panel, query: &str, is_phone: bool) -> Vec<Workspace> {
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
	panel.released.retain(|(id, _)| session.pane(*id).is_some());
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
	let mut pinned = Vec::new();
	let mut folders: Vec<Workspace> = Vec::new();
	for host in session.hosts() {
		for pane in session.panes.iter().filter(|p| host_of(p.id) == host.id) {
			if !eligible.contains(&pane.id) || owned.contains(&pane.id) {
				continue;
			}
			let Some(row) = build_row(&ctx, panel, pane.id, None) else {
				continue;
			};
			if row.pinned {
				pinned.push(row);
				continue;
			}
			let path = &pane.dir.path;
			let mut name = folder_name(path);
			if name.is_empty() {
				name = session.place(pane).label;
			}
			// Two of one name on one machine are two folders.
			let same = folders.iter().position(|folder| {
				let mut places = folder.places.iter();
				folder.name == name && places.all(|place| place.host != host.id || place.path == *path)
			});
			let at = same.unwrap_or_else(|| {
				let nth = folders.iter().filter(|f| f.name == name).count();
				let key = Folder::Directory(name.clone(), nth);
				let open = is_open(panel, query, &key);
				let hint = String::new();
				folders.push(Workspace { key, name, hint, places: Vec::new(), open, rows: Vec::new() });
				folders.len() - 1
			});
			let folder = &mut folders[at];
			match folder.places.iter_mut().find(|place| place.host == host.id) {
				Some(place) => place.chats += 1,
				None => folder
					.places
					.push(Place { host: host.id, path: path.clone(), chats: 1 }),
			}
			folder.rows.push(row);
		}
	}
	let mut names = HashMap::<String, usize>::default();
	for folder in &folders {
		*names.entry(folder.name.clone()).or_default() += 1;
	}
	for folder in folders.iter_mut().filter(|f| names[&f.name] > 1) {
		folder.hint = parent_name(&folder.places[0].path);
	}
	if !pinned.is_empty() {
		folders.insert(0, Workspace {
			key:    Folder::Pinned,
			name:   tr!("stage.agent_panel.pinned").into_owned(),
			hint:   String::new(),
			places: Vec::new(),
			open:   is_open(panel, query, &Folder::Pinned),
			rows:   pinned,
		});
	}
	panel.spending = if panel.usage {
		folders.iter().map(usage::Project::of).collect()
	} else {
		Vec::new()
	};
	if !query.is_empty() {
		let matches = |text: &str| text.to_lowercase().contains(query);
		folders.retain_mut(|folder| {
			let whole = folder.key != Folder::Pinned && matches(&folder.name);
			if !whole {
				folder.rows.retain_mut(|row| filter_row(row, query));
			}
			!folder.rows.is_empty()
		});
	}
	folders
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
	let last = panel.children.get(&pane.id);
	if let Some(cache) = last
		&& cache.stamp == stamp
	{
		return cache.rows.clone();
	}
	// A card tells what its agent does now, which is no name for a row: it
	// keeps the one it had in this chat.
	let named = |id: &str| {
		let rows = &last.filter(|cache| cache.stamp.0 == stamp.0)?.rows;
		Some(rows.iter().find(|row| row.id == id)?.label.clone())
	};
	let rows: Vec<_> = discover::discover(surface.doc())
		.into_iter()
		.map(|child| {
			let state = match child.status.as_str() {
				"running" => SubtaskState::Task(State::Running),
				"pending" | "queued" => SubtaskState::Task(State::Queued),
				"failed" | "error" => SubtaskState::Task(State::Failed),
				"done" | "completed" => SubtaskState::Task(State::Done),
				"stopped" | "aborted" | "cancelled" => SubtaskState::Task(State::Cancelled),
				_ => SubtaskState::Idle,
			};
			let meta = state.label(None).into_owned();
			let label = if child.card {
				named(&child.id).unwrap_or(child.name)
			} else if child.task.is_empty() {
				child.name
			} else {
				child.task
			};
			Child { id: child.id, label, state, meta, nested: child.parent.is_some(), current: false }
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

/// A chat's light: one dot, its color what the agent is doing. Subtasks have
/// marks ([`paint_status_mark`]).
fn paint_light(doc: &mut Document, parent: NodeId, state: SubtaskState) -> NodeId {
	let light = match state {
		SubtaskState::Task(State::Queued | State::Starting | State::Running) => "ap-dot working",
		SubtaskState::Task(State::AwaitingApproval) => "ap-dot warn",
		SubtaskState::Task(State::Done) => "ap-dot done",
		SubtaskState::Task(State::Failed) => "ap-dot failed",
		SubtaskState::Task(State::Offline) => "ap-dot offline",
		SubtaskState::Task(State::Cancelled) | SubtaskState::Idle => "ap-dot idle",
	};
	ui!(retain doc, parent =>
		<span class="ap-st" data-task-state={state.key()} aria-hidden="true"><span class={light}/></span>
	)
}

/// A row in words: its title, the machine when that is another, its state.
fn spoken(row: &Row) -> String {
	let mut text = row.title.clone();
	if row.away && !row.machine.is_empty() {
		text = format!("{text} · {}", row.machine);
	}
	let state = row.state.label(row.reason);
	if !state.is_empty() {
		text = format!("{text} — {state}");
	}
	text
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
	folders: &[Workspace],
	searching: bool,
	active: Option<&ItemKey>,
	index_map: &HashMap<ItemKey, usize>,
	overlay: &Overlay,
) {
	ui!(patch doc, list =>
		<div class="ap-list" role="tree" aria-label={tr!("core.palette_group.agents")}>
			if folders.is_empty() {
				<div class="ap-empty">
					{if searching { tr!("stage.find.no_matches") } else { tr!("widgets.skins_agents.no_agents") }}
				</div>
			}
			for folder in folders, key = folder.key.clone() {
				<div class="ap-work" class:pinned={folder.key == Folder::Pinned}>
					{|doc, parent| paint_folder(doc, parent, folder, active, index_map)}
					if folder.open {
						for row in &folder.rows, key = row.dom_key.clone() {
							<div>{|doc, parent| agent(doc, parent, row, active, index_map, overlay)}</div>
						}
					}
				</div>
			}
		</div>
	);
}

fn paint_folder(
	doc: &mut Document,
	parent: NodeId,
	folder: &Workspace,
	active: Option<&ItemKey>,
	index_map: &HashMap<ItemKey, usize>,
) -> NodeId {
	let key = ItemKey::Folder(folder.key.clone());
	let selected = active == Some(&key);
	let icon = match (&folder.key, folder.open) {
		(Folder::Pinned, _) => Icon::Pin,
		(_, true) => Icon::FolderOpen,
		(_, false) => Icon::Folder,
	};
	ui!(retain doc, parent =>
		<div class="ap-line">
			{|doc, parent| fold(doc, parent, folder.key.clone(), folder.open)}
			<button class="ap-dir"
				role="treeitem" aria-level="1"
				aria-expanded={if folder.open { "true" } else { "false" }}
				aria-selected={if selected { "true" } else { "false" }}
				tabindex={if selected { "0" } else { "-1" }}
				data-ap-idx={index_map.get(&key).map(usize::to_string)}
				on:click={Action::Fold(folder.key.clone())}>
				<i:{icon}/>
				<span class="ap-name">{folder.name.as_str()}</span>
				if !folder.hint.is_empty() { <span class="ap-meta">{folder.hint.as_str()}</span> }
				if folder.places.iter().any(|place| place.host != LOCAL) {
					<span class="ap-away" aria-hidden="true"><i:server/></span>
				}
			</button>
		</div>
	)
}

/// The level of a chat's row in the tree: in a folder.
const CHAT_LEVEL: usize = 2;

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
	let tab = if agent_active { "0" } else { "-1" };
	let aria = spoken(row);
	let pin = if row.pinned {
		tr!("stage.agent_panel.unpin")
	} else {
		tr!("stage.agent_panel.pin")
	};
	ui!(retain doc, parent =>
		<div class="ap-thread">
			<div class="ap-line ap-chat" class:current={row.current()}>
				if count > 0 {
					{|doc, parent| fold(doc, parent, Folder::Agent(pane_id), row.open)}
				}
				<button class="ap-agent"
					role="treeitem" aria-level={CHAT_LEVEL.to_string()}
					aria-expanded={(count > 0).then_some(if row.open { "true" } else { "false" })}
					aria-selected={if agent_active { "true" } else { "false" }}
					aria-label={aria.as_str()}
					tabindex={tab}
					data-ap-idx={index_map.get(&agent_key).map(usize::to_string)}
					on:click={Action::Open(pane_id, None)}>
					{|doc, parent| paint_light(doc, parent, row.state)}
					<span class="ap-name">{row.title.as_str()}</span>
				</button>
				<div class="ap-acts">
					<button class="ap-act" data-ap-act="pin" tabindex={tab}
						aria-pressed={if row.pinned { "true" } else { "false" }}
						aria-label={pin.as_ref()} title={pin.as_ref()}
						on:click={Action::Pin(pane_id, !row.pinned)}>
						<i:pin/>
					</button>
					if row.ops.archive {
						<button class="ap-act" data-ap-act="archive" tabindex={tab}
							aria-label={tr!("stage.tasks.action_archive")}
							title={tr!("stage.tasks.action_archive")}
							on:click={archive_action(row, pane_id)}>
							<i:stash/>
						</button>
					}
				</div>
				<span class="ap-tail" hidden={row.detail.is_empty()} aria-hidden="true" on:click={Action::Open(pane_id, None)}>
					<span class="ap-meta">{row.detail.as_str()}</span>
				</span>
				<button class="ap-more" data-ap-act="more" tabindex="-1"
					aria-haspopup="dialog"
					aria-label={tr!("stage.tasks.action_more")}
					title={tr!("stage.tasks.action_more")}
					on:click={Action::ChatSheet(pane_id)}>
					<i:more/>
				</button>
			</div>
			if row.open {
				for child in &row.children, key = child.id.clone() {
					<div>{|doc, parent| {
						let level = CHAT_LEVEL + if child.nested { 2 } else { 1 };
						paint_child(doc, parent, pane_id, child, child.nested, level, active, index_map)
					}}</div>
				}
				for link in &row.links, key = link.dom_key.clone() {
					<div>{|doc, parent| paint_link(doc, parent, link, 1, active, index_map, overlay)}</div>
				}
				if row.completed_count > 0 {
					{|doc, parent| paint_completed_fold(doc, parent, pane_id, row.completed_count, row.completed_folded, CHAT_LEVEL + 1, active, index_map)}
				}
			}
		</div>
	)
}

/// A subagent the chat of pane `pane` runs itself.
fn paint_child(
	doc: &mut Document,
	parent: NodeId,
	pane: u64,
	child: &Child,
	nested: bool,
	level: usize,
	active: Option<&ItemKey>,
	index_map: &HashMap<ItemKey, usize>,
) -> NodeId {
	let key = ItemKey::Child(pane, child.id.clone());
	let selected = active == Some(&key);
	let over = child.state.is_over();
	let level = level.to_string();
	let tab = if selected { "0" } else { "-1" };
	ui!(retain doc, parent =>
		<div class="ap-line ap-subline ap-native" class:current={child.current} class:has-actions={over} data-task-state={child.state.key()}>
			<button class="ap-child" class:nested={nested}
				role="treeitem" aria-level={level.as_str()}
				data-task-state={child.state.key()}
				aria-selected={if selected { "true" } else { "false" }}
				tabindex={tab}
				data-ap-idx={index_map.get(&key).map(usize::to_string)}
				on:click={Action::Open(pane, Some(child.id.clone()))}>
				{|doc, parent| paint_status_mark(doc, parent, child.state)}
				<span class="ap-sub-text">
					<span class="ap-name">{child.label.as_str()}</span>
					if !child.meta.is_empty() {
						<span class="ap-meta" data-task-state={child.state.key()}>{child.meta.as_str()}</span>
					}
				</span>
			</button>
			if over {
				<div class="ap-acts">
					<button class="ap-act" data-ap-act="archive" tabindex={tab}
						aria-label={tr!("stage.tasks.action_archive")}
						title={tr!("stage.tasks.action_archive")}
						on:click={Action::Release(pane, child.id.clone())}>
						<i:stash/>
					</button>
				</div>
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
		<div class="ap-line ap-subline ap-native has-actions">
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
			<div class="ap-acts">
				<button class="ap-act" data-ap-act="archive-all" tabindex={if selected { "0" } else { "-1" }}
					aria-label={tr!("stage.tasks.action_archive_completed")}
					title={tr!("stage.tasks.action_archive_completed")}
					on:click={Action::ReleaseCompleted(owner_pane)}>
					<i:stash/>
				</button>
			</div>
		</div>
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
/// result), right = Cancel while it can be, Archive once it ended. Follow-up
/// and Open pane live in the popovers and keyboard shortcuts (`f`, `Enter`).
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
			} else if ops.archive {
				<button class="ap-act" data-ap-act="archive" tabindex={tab}
					aria-label={tr!("stage.tasks.action_archive")}
					title={tr!("stage.tasks.action_archive")}
					on:click={Action::TaskArchive(task_id.clone())}>
					<i:stash/>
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
	let level = (CHAT_LEVEL + depth).to_string();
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
	let aria = spoken(row);
	let has_tail = row.away || (count > 0 && !row.open) || !row.detail.is_empty();
	ui!(retain doc, parent =>
		<div class="ap-sub">
			<div class="ap-line ap-subline"
				class:ap-sub-branch={count > 0 && row.pane_id.is_some()}
				class:nested={nested}
				class:current={row.current()}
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
					aria-label={aria.as_str()}
					tabindex={if selected { "0" } else { "-1" }}
					data-task-state={state_key}
					data-ap-task={row.task_id.as_deref()}
					data-ap-idx={index_map.get(&key).map(usize::to_string)}
					on:click={row_activate(row)}>
					{|doc, parent| paint_status_mark(doc, parent, row.state)}
					<span class="ap-sub-text">
						<span class="ap-name">{row.title.as_str()}</span>
						if has_tail {
							<span class="ap-sub-tail">
								if row.away {
									<span class="ap-away" aria-hidden="true"><i:{if row.local { Icon::Laptop } else { Icon::Server }}/></span>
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
						<div>{|doc, parent| paint_child(doc, parent, pid, child, true, CHAT_LEVEL + 1 + depth, active, index_map)}</div>
					}
				}
				for link in &row.links, key = link.dom_key.clone() {
					<div>{|doc, parent| paint_link(doc, parent, link, depth + 1, active, index_map, overlay)}</div>
				}
				if row.completed_count > 0
					&& let Some(pid) = row.pane_id
				{
					{|doc, parent| paint_completed_fold(doc, parent, pid, row.completed_count, row.completed_folded, CHAT_LEVEL + 1 + depth, active, index_map)}
				}
			}
		</div>
	)
}
