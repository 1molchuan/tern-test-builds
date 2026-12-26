//! What a chat's row tells when the pointer rests on it: its whole title, the
//! machine it runs on and how the window reaches it, which agent it is and
//! what that is doing. The rows name no machine and say their state with a
//! light alone. A phone, which hovers nothing, has the same at the head of the
//! chat's sheet of actions ([`open_sheet`]).
//!
//! A folder's row tells the same way which machines have it, how many chats
//! it has on each and where it is there: folded, it shows none of them.
//!
//! It is timed as a tab's card is ([`super::super::tabcard`]) and never hit
//! either. A row's buttons have tooltips of their own: over them it goes.

use stencil_i18n::tr;
use stencil_ui::{
	EventKind, NodeId, PointerType,
	input::{HoverTiming, HoverWatch},
	placement::{Overflow, Side},
	top_layer::{Anchor, AnchorPlacement, AnchorSizing, InputTrap, LayerTier},
	ui,
};
use tern_icons::Icon;

use super::{
	super::{Tern, deck, defer, defer_tracked, menus, phone, phone_sheet},
	Action, Folder, ItemKey, Place, Row, act, archive_action,
	delegates::About,
	item_index, row_treeitem,
};
use crate::{
	daemon::identity::Method,
	session::{display_path, hosts::HostState},
};

/// A tooltip's times ([`super::super::tabcard`]), and a moment to cross from
/// one row to the next.
const TIMING: HoverTiming = HoverTiming { delay: 350.0, warm: 200.0, grace: 100.0 };
/// Room between a row and its card: past the sidebar's edge (CSS px).
const GAP: f32 = 16.0;
/// The card's least room from the window's edges (CSS px).
const EDGE: f32 = 8.0;

/// The card and the row it is for.
#[derive(Default)]
pub(super) struct HoverCard {
	/// What the pointer does.
	watch:      HoverWatch<ItemKey>,
	/// The card showing.
	root:       Option<NodeId>,
	/// The row it stands beside.
	host:       Option<NodeId>,
	/// [`stencil_ui::input::InputState::dismissals`] as of the last look.
	dismissals: u64,
	/// The last pointer was a finger.
	touch:      bool,
}

/// A rest or the grace ran out.
#[derive(Clone, Copy)]
struct Due;

/// What the card says.
struct Facts {
	title: String,
	/// The machine a chat runs on, or each that has a folder.
	spots: Vec<Spot>,
	/// The agent's icon, for a chat the window has.
	agent: Option<deck::Card>,
	/// The agent's name and what it is doing.
	doing: String,
	/// Its model and what it used.
	about: About,
}

/// A machine and what the card says of it.
#[derive(Default)]
struct Spot {
	machine: String,
	local:   bool,
	/// How the window reaches it, for a chat. For a folder, its chats there
	/// and where it is.
	note:    String,
}

/// Has the rows of `list` show their cards.
pub(super) fn attach(app: &mut Tern, list: NodeId) {
	let doc = &mut app.ui;
	doc.on_action::<Due>(list, |doc, _| {
		defer_tracked(doc, settle);
		true
	});
	for kind in
		[EventKind::PointerMove, EventKind::PointerLeave, EventKind::PointerDown, EventKind::Wheel]
	{
		doc.on(list, kind, |doc, ev| {
			let touch = ev.pointer.kind == PointerType::Touch;
			defer_tracked(doc, move |app| {
				app.agent_panel.card.touch = touch;
				settle(app);
			});
		});
	}
}

/// Brings the card showing, or about to, up to date with the rows.
pub(super) fn sync(app: &mut Tern) {
	let watch = &app.agent_panel.card.watch;
	if watch.shown().is_some() || watch.pending().is_some() {
		settle(app);
	}
}

/// Takes the card away.
pub(super) fn close(app: &mut Tern) {
	app.agent_panel.card.watch.clear();
	hide(app);
}

/// Shows, moves or hides the card as the pointer is now.
fn settle(app: &mut Tern) {
	if blocked(app) {
		close(app);
		return;
	}
	let Some(list) = app.agent_panel.list else {
		return;
	};
	let (over, line) = under(app, list).unzip();
	let now = app.ui.now;
	let seen = app.ui.input().dismissals();
	let card = &mut app.agent_panel.card;
	let watch = &mut card.watch;
	// A press, key or scroll sends it away until the pointer leaves the row.
	if std::mem::replace(&mut card.dismissals, seen) != seen
		&& (watch.shown().is_some() || watch.pending().is_some())
	{
		watch.dismiss(over.clone(), now, 0.0);
	}
	let before = watch.due();
	watch.follow(over, now, TIMING, true, false);
	let due = watch.due().filter(|due| Some(*due) != before);
	match watch.shown().cloned() {
		Some(key) => show(app, &key, line),
		None => hide(app),
	}
	if let Some(due) = due {
		app.ui.debounce(list, (due - now).max(0.0), move |doc| {
			doc.emit(list, Due);
		});
	}
}

/// Whether no card may show: the list is closed or under a finger, a menu or
/// a task's popover is open, or a pane is dragged.
const fn blocked(app: &Tern) -> bool {
	let panel = &app.agent_panel;
	!panel.open
		|| panel.card.touch
		|| panel.overlay.is_open()
		|| phone::on(app)
		|| menus::is_open(app)
		|| app.pane_drag.dragging().is_some()
}

/// The chat, task or folder whose row the pointer is on, its buttons aside,
/// and the row. The pinned chats are no folder of any machine.
fn under(app: &Tern, list: NodeId) -> Option<(ItemKey, NodeId)> {
	let doc = &app.ui;
	let over = doc.hovered_within(list)?;
	if doc.closest(over, ".ap-act").is_some() || doc.closest(over, ".ap-fold").is_some() {
		return None;
	}
	let line = doc.closest(over, ".ap-line")?;
	let index = item_index(doc, row_treeitem(doc, line)?)?;
	let key = &app.agent_panel.items.get(index)?.key;
	let told =
		matches!(key, ItemKey::Agent(_) | ItemKey::Task(_) | ItemKey::Folder(Folder::Directory(..)));
	told.then(|| (key.clone(), line))
}

/// Shows the card of `key`, beside its row `line` (`None`: where it is).
fn show(app: &mut Tern, key: &ItemKey, line: Option<NodeId>) {
	let Some(facts) = facts(app, key) else {
		hide(app);
		return;
	};
	let card = &app.agent_panel.card;
	let (old, host) = (card.root, card.host);
	let doc = &mut app.ui;
	let root = old.unwrap_or_else(|| {
		let body = doc.body();
		let root = ui!(retain doc, body => <div class="ap-card" role="tooltip" aria-hidden="true"/>);
		// Over everything, passive, and over a browser block's native page.
		doc.show_top_layer(root, LayerTier::Tooltip, InputTrap::None);
		doc.set_native_hole(root, true);
		root
	});
	if let Some(line) = line.filter(|line| host != Some(*line)) {
		let place = AnchorPlacement {
			anchor: Anchor::Node(line),
			prefer: Side::Right,
			gap:    GAP,
			margin: EDGE,
		};
		doc.set_layer_anchor_sizing(root, Some(place), AnchorSizing::Fixed(Overflow::Flip));
		app.agent_panel.card.host = Some(line);
	}
	app.agent_panel.card.root = Some(root);
	let doc = &mut app.ui;
	ui!(patch doc, root =>
		<div>
			<div class="ap-card-title">{facts.title.as_str()}</div>
			for (i, spot) in facts.spots.iter().enumerate(), key = i {
				<div class="ap-card-row">
					<span class="ap-card-icon"><i:{if spot.local { Icon::Laptop } else { Icon::Server }}/></span>
					<span class="ap-card-text">
						<span>{spot.machine.as_str()}</span>
						if !spot.note.is_empty() { <span class="dim">{spot.note.as_str()}</span> }
					</span>
				</div>
			}
			if !facts.doing.is_empty() {
				<div class="ap-card-row">
					<span class="ap-card-icon">
						if let Some(agent) = &facts.agent { {deck::Face(agent)} }
					</span>
					<span class="ap-card-text">{facts.doing.as_str()}</span>
				</div>
			}
			if !facts.about.model.is_empty() || !facts.about.usage.is_empty() {
				<div class="ap-card-row">
					<span class="ap-card-icon"><i:asterisk/></span>
					<span class="ap-card-text">
						if !facts.about.model.is_empty() { <span>{facts.about.model.as_str()}</span> }
						if !facts.about.usage.is_empty() { <span class="dim num">{facts.about.usage.as_str()}</span> }
					</span>
				</div>
			}
		</div>
	);
}

fn hide(app: &mut Tern) {
	let card = &mut app.agent_panel.card;
	card.host = None;
	let root = card.root.take();
	if let Some(root) = root.filter(|&root| app.ui.contains(root)) {
		app.ui.remove(root);
	}
}

fn row<'a>(app: &'a Tern, key: &ItemKey) -> Option<&'a Row> {
	let mut rows = app.agent_panel.folders.iter().flat_map(|f| &f.rows);
	rows.find_map(|row| row.find(key))
}

fn facts(app: &mut Tern, key: &ItemKey) -> Option<Facts> {
	if let ItemKey::Folder(folder) = key {
		return folder_facts(app, folder);
	}
	let chat = row(app, key)?.pane_id;
	let (session, panel) = (&app.session, &mut app.agent_panel);
	let about = chat
		.and_then(|id| session.pane(id))
		.map_or_default(|pane| About::of(panel, pane));
	let row = row(app, key)?;
	let state = row.state.label(row.reason);
	let agent = row.card.map(|card| card.program.label());
	let doing = [agent.unwrap_or_default(), &state];
	let doing: Vec<_> = doing.into_iter().filter(|s| !s.is_empty()).collect();
	let spot = Spot { machine: row.machine.clone(), local: row.local, note: link(app, row) };
	Some(Facts {
		title: row.title.clone(),
		spots: vec![spot],
		agent: row.card,
		doing: doing.join(" · "),
		about,
	})
}

/// What the card of the folder `key` says: each machine the window still has
/// that has it.
fn folder_facts(app: &Tern, key: &Folder) -> Option<Facts> {
	let folder = app.agent_panel.folders.iter().find(|f| f.key == *key)?;
	let spot = |place: &Place| {
		let host = app.session.host(place.host)?;
		let local = host.is_local();
		// Only this machine's home is known.
		let path = if local {
			display_path(&place.path)
		} else {
			place.path.display().to_string()
		};
		let chats = tr!("stage.agent_panel.chats", count = place.chats);
		Some(Spot { machine: host.name.clone(), local, note: format!("{chats} · {path}") })
	};
	let spots: Vec<_> = folder.places.iter().filter_map(spot).collect();
	(!spots.is_empty()).then(|| Facts {
		title: folder.name.clone(),
		spots,
		agent: None,
		doing: String::new(),
		about: About::default(),
	})
}

/// How the window reaches the machine `row` is on, or why it does not.
fn link(app: &Tern, row: &Row) -> String {
	let Some(host) = row.host.and_then(|id| app.session.host(id)) else {
		return String::new();
	};
	if host.is_local() {
		return tr!("stage.hosts.this_device").into_owned();
	}
	let link = &host.link;
	let hop = link.identity.as_ref().and_then(|who| who.hops.last());
	match hop.map(|hop| hop.method) {
		Some(Method::SshKey) if link.state == HostState::Connected => {
			tr!("stage.agent_panel.by_ssh_key").into_owned()
		},
		Some(Method::Tailscale) if link.state == HostState::Connected => {
			tr!("stage.agent_panel.by_tailscale").into_owned()
		},
		_ => link.state.describe(),
	}
}

/// Opens the phone's sheet of what can be done with the chat in `pane`.
pub(super) fn open_sheet(app: &mut Tern, pane: u64) {
	let key = ItemKey::Agent(pane);
	let (Some(facts), Some(row)) = (facts(app, &key), row(app, &key)) else {
		return;
	};
	let pinned = row.pinned;
	let archive = row.ops.archive.then(|| archive_action(row, pane));
	let spot = facts.spots.into_iter().next().unwrap_or_default();
	let sub = [spot.machine, spot.note, facts.doing, facts.about.model, facts.about.usage];
	let sub: Vec<_> = sub.into_iter().filter(|s| !s.is_empty()).collect();
	let spec = phone_sheet::Spec::new(facts.title)
		.sub(sub.join(" · "))
		.at(phone_sheet::Detent::Medium)
		.class("ap-ps");
	phone_sheet::open(app, spec, move |app, parts| {
		let group = phone_sheet::group(&mut app.ui, parts.page, &tr!("stage.tasks.action_more"));
		let pin = if pinned {
			tr!("stage.agent_panel.unpin")
		} else {
			tr!("stage.agent_panel.pin")
		};
		let pin = (pin, Icon::Pin, "ap-ps-pin", Action::Pin(pane, !pinned));
		let archive =
			archive.map(|act| (tr!("stage.tasks.action_archive"), Icon::Stash, "ap-ps-archive", act));
		for (label, icon, key, action) in std::iter::once(pin).chain(archive) {
			phone_sheet::Row::new(label)
				.icon(icon)
				.key(key)
				.on_click(move |doc| {
					let action = action.clone();
					defer(doc, move |app| {
						phone_sheet::close(app);
						act(app, action);
					});
				})
				.mount(&mut app.ui, group);
		}
	});
}
