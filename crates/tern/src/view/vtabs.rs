//! Tab orientation (⇧⌘S, [`TabOrientation`]) and the vertical tab list.
//!
//! **The rule, per layout.** Horizontal puts the tabs along the top in the
//! layout's own tab bar: `#tabbar` (`tabbar`). Vertical puts every
//! session's tabs down the left edge, grouped by session in switcher order
//! (switching sessions never reorders them; the list scrolls to the active
//! row instead, [`reveal_active`]), each row a Deck icon (its tiles wearing
//! their panes' states), the title (a glint sweeping it while the pane it
//! names works, [`Deck::working`]), the shortcut where it fits and the color
//! label, with a filter at the foot. With remote hosts in the window the list
//! spans hosts: each remote host heads its sessions with its name and
//! connection — a steady dot while live, a shimmer while reconnecting, a
//! red dot and Retry once it gave up — and a press on the head opens the
//! host popover ([`super::hosts`]). This Mac's sessions come first, headed
//! by its name only while another host has sessions too (one still
//! connecting or failed leaves them unnamed). Float, tiles, studio and dock
//! get a vertical tab column of the list: `#sidebar` shown at the window's
//! left edge with only the list and the filter, the tab bar keeping its
//! tools (and the traffic lights) but not its tabs; studio adds a
//! Preferences gear before the filter. Rail's bar is already a column of
//! the current session's tabs: horizontal keeps it, vertical swaps it for
//! the grouped list in the same place and keeps the bar as the column's
//! head, one row under the traffic lights (account, session button, `+`,
//! Files, bell; no host button, as the host heads name it). The column can
//! auto-hide to a strip at the edge, which
//! ⌘B turns on and off (`super::sidebar`).
//!
//! The filter fuzzy-matches titles (kit `fuzzy`) and marks the hits with a
//! tint, never a heavier weight, so matched text keeps its width. Groups
//! without hits hide; a folded group with hits opens while filtering.
//! ↵ in the filter opens the first hit, Esc clears it (then returns to the
//! terminal).
//!
//! A press on another session's row switches to it, unless
//! [`crate::settings::CrossSessionClick::Stay`] holds it: then the row
//! flashes and the current session stays; a double click still switches.
//! Dragging a row moves its tab within its session's group, and dragging a
//! group's head moves the whole session among its host's: the switcher
//! order, which restarts keep ([`super::tabdrag`]). ⌥↑↓ on a focused head
//! moves its session too.
//!
//! Switching animates FLIP-style: every tab measures where it was, the
//! chrome switches, and each tab travels from its old place into its new
//! one on `transform` and `opacity`.
//!
//! The list re-lays out with motion: when filtering, folding or tabs
//! coming and going change it,
//! the rows and group heads that stay slide to their new places
//! ([`SETTLE_MS`], ease-out, no overshoot), rows that go fade out where
//! they were ([`FADE_OUT_MS`], on a layer over the list, `.tn-vt-ghosts`)
//! and rows that come fade in ([`FADE_IN_MS`]) as the others slide past.

use std::collections::HashMap;

use stencil_kit::{
	FieldHandle, ListboxRow, NavGroup, SearchField, Selection, mark_hits,
	motion::{FlipMotion, FlipSpace, Frame, OUT, flip, flip_keyed, frames, timing},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Key, NodeId, PointerButton, ScrollBlock, ScrollPhase,
	anim::Fill,
	css::{Keyword, Property},
	gfx::{Rect, Vec2},
	ui,
};

use super::{
	Tern,
	deck::{self, Deck},
	panedrag,
	tabbar::{self, hint, meta, number, tab_press},
	tabdrag::{self, List},
};
use crate::{
	limits::Limits,
	session::{
		Session, TabColor,
		hosts::{self, HostId, HostState, host_of},
	},
	settings::{Layout, TabOrientation},
};

/// FLIP travel duration (ms).
const TRAVEL_MS: f64 = 460.0;
/// Stagger between traveling tabs (ms).
const STAGGER_MS: f64 = 16.0;
/// How long rows and heads take to slide to their new places when the list
/// changes (ms).
const SETTLE_MS: f64 = 300.0;
/// How long a row that goes takes to fade out (ms).
const FADE_OUT_MS: f64 = 90.0;
/// How long a row that comes takes to fade in (ms).
const FADE_IN_MS: f64 = 120.0;

/// Vertical travel (CSS px) one trackpad gesture over the list gathers
/// before it switches tab
/// ([`Settings::wheel_tabs`](crate::settings::Settings)).
const WHEEL_STEP: f32 = 24.0;

/// One tab row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
	/// Index into the session's tabs.
	index:  usize,
	/// Tab id.
	tab:    u64,
	/// Title.
	title:  String,
	/// Its color label.
	color:  Option<TabColor>,
	/// Its resource limits (a gauge shows while it has any).
	limits: Limits,
	/// Filter hits in the title.
	hits:   Vec<usize>,
	/// The active tab of the current session.
	on:     bool,
	/// Picked with other tabs ([`tabbar::picked`]).
	picked: bool,
	/// Its deck.
	deck:   Deck,
	/// Its title is a name ([`tabbar::tab_name`]): its `title` heads its
	/// blocks with it ([`tabbar::tooltip`]).
	named:  bool,
	/// Its blocks' labels ([`Session::tab_labels`]): its `title`'s lines.
	labels: Vec<String>,
	/// Its place among the numbered tabs ([`Session::numbered_tabs`]: what
	/// its shortcut and number pick); `None` for a tab they leave out
	/// (another session's, unless the numbers run through every session).
	nth:    Option<usize>,
}

/// One host's head ([`heads`]).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Head {
	/// The host.
	host:  HostId,
	/// Its name.
	name:  String,
	/// Its connection.
	state: HostState,
	/// It is this machine.
	local: bool,
}

/// One session's group.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Group {
	/// Space id.
	space:   u64,
	/// Its name.
	name:    String,
	/// The current session.
	current: bool,
	/// Its tabs (matching the filter).
	rows:    Vec<Row>,
	/// All its tabs, filter aside.
	total:   usize,
}

/// What the list shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// Host heads in order; empty without remote hosts.
	heads:     Vec<Head>,
	/// Groups in order: by host, then in switcher order.
	groups:    Vec<Group>,
	/// The filter.
	query:     String,
	/// Folded groups.
	collapsed: Vec<u64>,
}

impl Shown {
	/// The active tab, while its row is listed (the filter may leave it out).
	fn active(&self) -> Option<u64> {
		self
			.groups
			.iter()
			.flat_map(|g| &g.rows)
			.find(|r| r.on)
			.map(|r| r.tab)
	}

	/// Whether session `space`'s group shows folded: folded, and no filter
	/// opens it.
	fn folded(&self, space: u64) -> bool {
		self.query.is_empty() && self.collapsed.contains(&space)
	}
}

/// The vertical list's refs and state.
#[derive(Default)]
pub struct Vtabs {
	/// `.tn-vt`, the list host.
	list:      NodeId,
	/// `.tn-vt-find`, the filter row.
	find:      NodeId,
	/// The filter field.
	input:     NodeId,
	/// The field wrapper and clear button.
	field:     Option<FieldHandle>,
	/// Row roots by tab id, for FLIP.
	rows:      Vec<(u64, NodeId)>,
	/// Group heads by space id, for FLIP.
	heads:     Vec<(u64, NodeId)>,
	/// Group roots by space id, in list order, for dragging a session.
	groups:    Vec<(u64, NodeId)>,
	/// `.tn-vt-ghosts`, where rows that go fade out.
	ghosts:    NodeId,
	/// Keyboard cursor for the currently mounted list items.
	selection: Selection<NodeId>,
	/// What was last shown.
	shown:     Option<Shown>,
	/// Vertical wheel travel gathered toward a tab switch ([`wheel`]).
	wheel:     f32,
	/// The current trackpad gesture switched tab already.
	wheeled:   bool,
}

/// Mounts the list host into the sidebar.
pub fn mount_list(app: &mut Tern, side: NodeId) {
	let ui = &mut app.ui;
	let list =
		ui!(ui, side => <nav class="tn-vt" aria-label={stencil_i18n::tr!("core.vtabs.tabs_by_session")} on:keydown={list_key}/>).root;
	let ghosts = ui!(ui, side => <div class="tn-vt tn-vt-ghosts" aria-hidden="true"/>).root;
	tabdrag::attach(ui, list, List::Vertical);
	ui.on(list, EventKind::Wheel, wheel);
	app.vtabs.list = list;
	app.vtabs.ghosts = ghosts;
}

/// Mounts the filter row into the sidebar: the field, and a Preferences
/// gear before it that only the studio layout shows.
pub fn mount_filter(app: &mut Tern, side: NodeId) {
	let ui = &mut app.ui;
	let r = ui!(ui, side =>
		<div class="tn-vt-find">
			<button class="icon-btn tn-vt-gear" title={super::commands::Command::Preferences.title()} aria-label={stencil_i18n::tr!("core.vtabs.preferences")}
				on:click={|app: &mut Tern, _| super::prefs::open(app, None)}><i:gear/></button>
			<span ref=field class="tn-vt-q"/>
		</div>
	);
	let field = SearchField::<Tern>::default()
		.placeholder(stencil_i18n::tr!("core.vtabs.filter_tabs"))
		.label(stencil_i18n::tr!("core.vtabs.filter_tabs"))
		.on_input(|app, _| sync(app))
		.host_escape()
		.mount(ui, r.field);
	ui.on(field.input, EventKind::KeyDown, filter_key);
	app.vtabs.find = r.root;
	app.vtabs.input = field.input;
	app.vtabs.field = Some(field);
}

/// With [`Settings::wheel_tabs`](crate::settings::Settings) on, a wheel
/// over the list selects the next or previous listed tab (down: next)
/// instead of scrolling it, wrapping. A mouse wheel moves one tab a notch;
/// a trackpad gesture moves one tab once it travels [`WHEEL_STEP`], and its
/// coast none, so a swipe never skips tabs. Sideways travel scrolls as ever.
fn wheel(app: &mut Tern, ev: &mut Event) {
	let d = ev.delta;
	if !app.session.settings.wheel_tabs || d.y.abs() <= d.x.abs() {
		return;
	}
	ev.prevent();
	let vt = &mut app.vtabs;
	if ev.momentum != ScrollPhase::None {
		return;
	}
	let step = if ev.precise {
		if ev.phase == ScrollPhase::Began {
			vt.wheel = 0.0;
			vt.wheeled = false;
		}
		vt.wheel += d.y;
		if vt.wheeled || vt.wheel.abs() < WHEEL_STEP {
			return;
		}
		let step = vt.wheel.signum();
		vt.wheel = 0.0;
		// Without phases (most Linux and Windows trackpads) each further
		// `WHEEL_STEP` moves on.
		vt.wheeled = ev.phase != ScrollPhase::None;
		step
	} else {
		d.y.signum()
	};
	let Some(shown) = &vt.shown else {
		return;
	};
	let listed: Vec<usize> = shown
		.groups
		.iter()
		.filter(|g| !shown.folded(g.space))
		.flat_map(|g| g.rows.iter().map(|r| r.index))
		.collect();
	let Some(n) = isize::try_from(listed.len()).ok().filter(|&n| n > 0) else {
		return;
	};
	let at = listed.iter().position(|&i| i == app.session.nav.active);
	let to = match at.and_then(|a| isize::try_from(a).ok()) {
		Some(from) => (from + if step > 0.0 { 1 } else { -1 }).rem_euclid(n),
		None if step > 0.0 => 0,
		None => n - 1,
	};
	let Some(&index) = usize::try_from(to).ok().and_then(|to| listed.get(to)) else {
		return;
	};
	app.session.select_tab(index);
	app.render();
}

/// `.tn-vt`, the list host.
pub const fn list(app: &Tern) -> NodeId {
	app.vtabs.list
}

/// Session `space`'s rows in the vertical list, in order, by tab id.
pub fn rows_of(app: &Tern, space: u64) -> Vec<(u64, NodeId)> {
	let s = &app.session;
	app.vtabs
		.rows
		.iter()
		.copied()
		.filter(|&(tab, _)| s.tabs.iter().any(|t| t.id == tab && t.space == space))
		.collect()
}

/// Host `host`'s session groups in the vertical list, in order, by space
/// id.
pub fn groups_of(app: &Tern, host: HostId) -> Vec<(u64, NodeId)> {
	app.vtabs
		.groups
		.iter()
		.copied()
		.filter(|&(space, _)| host_of(space) == host)
		.collect()
}

/// Tab `tab`'s row in the vertical list, while it is listed.
pub fn row(app: &Tern, tab: u64) -> Option<NodeId> {
	app.vtabs
		.rows
		.iter()
		.find(|&&(id, _)| id == tab)
		.map(|&(_, node)| node)
}

/// Whether the vertical list shows: vertical tabs, but never under the phone
/// shell, whose tabs run along its bottom bar.
pub fn vertical(app: &Tern) -> bool {
	app.session.settings.tabs == TabOrientation::Vertical && !super::phone::on(app)
}

/// The host heads, in host order: every remote host's (one connecting or
/// failed still shows its state and Retry), and this machine's only while
/// another host has sessions; sessions all on this machine go unnamed.
fn heads(s: &Session) -> Vec<Head> {
	s.hosts()
		.iter()
		.filter(|h| s.named(h))
		.map(|h| Head {
			host:  h.id,
			name:  h.name.clone(),
			state: h.link.state.clone(),
			local: h.is_local(),
		})
		.collect()
}

/// The groups for the session and `query`, in the list's order
/// ([`Session::listed_spaces`]): the order stays put as sessions are
/// switched. `picked`: the tabs picked together ([`tabbar::picked`]). A
/// plugin's `tern.chrome.tab_title` titles the rows where it gives one.
fn groups(
	s: &Session,
	plugins: &crate::plugins::Window,
	query: &str,
	picked: &[u64],
) -> Vec<Group> {
	let global = s.numbers_globally();
	// The tabs of the sessions listed so far: where the next session's
	// numbers start while they run through every session.
	let mut listed = 0;
	s.listed_spaces()
		.into_iter()
		.filter_map(|sp| {
			let current = sp.id == s.space;
			let indices = s.space_tabs(sp.id);
			let total = indices.len();
			let first = if global { listed } else { 0 };
			listed += total;
			let rows: Vec<Row> = indices
				.into_iter()
				.enumerate()
				.filter_map(|(nth, i)| {
					let tab = &s.tabs[i];
					let deck = Deck::of(s, tab);
					let name = tabbar::tab_name(s, plugins, tab);
					let named = name.is_some();
					let title = name.unwrap_or_else(|| {
						if s.settings.layout == Layout::Studio {
							s.tab_caption(tab)
						} else {
							s.tab_title(tab)
						}
					});
					let title = deck.beside(title);
					let option = ListboxRow { label: title, ..ListboxRow::default() };
					let hits = option.matches(query)?.hits;
					Some(Row {
						index: i,
						tab: tab.id,
						title: option.label,
						color: tab.color,
						limits: tab.limits,
						hits,
						on: current && i == s.nav.active,
						picked: picked.contains(&tab.id),
						deck,
						named,
						labels: s.tab_labels(tab),
						nth: (global || current).then_some(first + nth),
					})
				})
				.collect();
			let keep = query.is_empty() || !rows.is_empty();
			keep.then(|| Group { space: sp.id, name: sp.name.clone(), current, rows, total })
		})
		.collect()
}

/// The folded sessions' ids ([`crate::session::Space::folded`]), in order.
fn folded(s: &Session) -> Vec<u64> {
	s.spaces
		.iter()
		.filter(|sp| sp.folded)
		.map(|sp| sp.id)
		.collect()
}

/// Syncs the orientation classes and, while vertical, the list.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("vertical_tabs").entered();
	let vertical = vertical(app);
	let html = app.ui.root();
	// The list slides in when the tabs turn vertical (`.tn-vt.turn`,
	// `tabs.css`); a window that opens with them vertical shows it in place.
	if vertical && app.ui.has_class(html, "tabs-h") {
		app.ui.add_class(app.vtabs.list, "turn");
	}
	app.ui.toggle_class(html, "tabs-v", vertical);
	app.ui.toggle_class(html, "tabs-h", !vertical);
	if !vertical {
		app.vtabs.shown = None;
		return;
	}
	let query = app.ui.input_value(app.vtabs.input).trim().to_owned();
	let mut next = Shown {
		heads: heads(&app.session),
		groups: groups(&app.session, &app.plugins, &query, &tabbar::picked(app)),
		query,
		collapsed: folded(&app.session),
	};
	// Another tab became active (keys, the palette, a switch): its session
	// unfolds, so the tab shows.
	let was = app.vtabs.shown.as_ref().map(Shown::active);
	if let Some(was) = was
		&& was != next.active()
		&& let Some(current) = next.groups.iter().find(|g| g.current).map(|g| g.space)
		&& next.collapsed.contains(&current)
	{
		app.session.set_folded(current, false);
		next.collapsed.retain(|&s| s != current);
	}
	if app.vtabs.shown.as_ref() == Some(&next) {
		return;
	}
	let before = app.vtabs.shown.take();
	let selected = before.as_ref().and_then(Shown::active) != next.active();
	let change = |app: &mut Tern, was: &HashMap<Part, Rect>| {
		lift(app, &next, was);
		render(app, &next, before.as_ref());
		if selected {
			reveal_active(app, &next);
		}
	};
	if before.is_some() {
		// The rows and heads that stay slide in the list's px; new ones
		// (a new tab, a new session's group) fade in.
		let list = app.vtabs.list;
		flip_keyed(
			app,
			FlipSpace::Container { node: list, stay_hidden: false },
			|app: &Tern| -> Vec<(Part, NodeId)> {
				let rows = app
					.vtabs
					.rows
					.iter()
					.map(|&(tab, node)| (Part::Row(tab), node));
				let heads = app
					.vtabs
					.heads
					.iter()
					.map(|&(id, node)| (Part::Head(id), node));
				rows.chain(heads).collect()
			},
			change,
			FlipMotion::Eased(timing(SETTLE_MS, OUT, Fill::Backwards)),
			|app, part| {
				if part.from.is_none() {
					let fade_in = timing(FADE_IN_MS, OUT, Fill::Backwards);
					flip(&mut app.ui, part.node, part.to, part.to, 0.0, fade_in);
				}
			},
		);
	} else {
		change(app, &HashMap::new());
	}
	app.vtabs.shown = Some(next);
}

/// What the list's FLIP follows: a tab's row or a session's group head.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
	/// The row of the tab with this id.
	Row(u64),
	/// The head of the session with this id.
	Head(u64),
}

/// Lifts the rows that go as the list changes to `next` onto the ghost
/// layer, at their last places (`was`, viewport px), where they fade out.
fn lift(app: &mut Tern, next: &Shown, was: &HashMap<Part, Rect>) {
	let layer = app.vtabs.ghosts;
	let origin = app.ui.rect(layer);
	// The ghosts are placed in the layer's px, at the frame's zoom.
	let zoom = app.ui.zoom_of(layer);
	let stays = |tab: u64| {
		next
			.groups
			.iter()
			.flat_map(|g| &g.rows)
			.any(|r| r.tab == tab)
	};
	for &(tab, node) in &app.vtabs.rows {
		let Some(&r) = was.get(&Part::Row(tab)) else {
			continue;
		};
		if stays(tab) || r.h <= 0.0 {
			continue;
		}
		let ui = &mut app.ui;
		ui.append(layer, node);
		ui.set_style(
			node,
			InlineStyle::new()
				.with(Property::Position, Keyword::Absolute)
				.with(Property::Left, zoom.local(r.x - origin.x))
				.with(Property::Top, zoom.local(r.y - origin.y))
				.with(Property::Width, zoom.local(r.w))
				.with(Property::Height, zoom.local(r.h)),
		);
		let keys = frames([
			Frame::new().set(Property::Opacity, "1"),
			Frame::new().set(Property::Opacity, "0"),
		]);
		ui.animate(node, keys, timing(FADE_OUT_MS, OUT, Fill::Forwards));
		ui.after(FADE_OUT_MS, move |app: &mut Tern| app.ui.remove(node));
	}
}

/// Scrolls the list to the current session's head, then to the active
/// tab's row unless its group is folded, after another tab became active:
/// a session switched to off screen comes into view with its name. Only
/// then, so a list the user scrolled away from it stays put while titles
/// update.
fn reveal_active(app: &mut Tern, shown: &Shown) {
	let Some(group) = shown.groups.iter().find(|g| g.current) else {
		return;
	};
	let head = app
		.vtabs
		.heads
		.iter()
		.find(|&&(space, _)| space == group.space)
		.map(|&(_, head)| head);
	let active = (!shown.folded(group.space))
		.then(|| shown.active().and_then(|tab| row(app, tab)))
		.flatten();
	for node in [head, active].into_iter().flatten() {
		app.ui.scroll_into_view(node, ScrollBlock::Nearest);
	}
}

/// Rebuilds the groups and rows.
fn render(app: &mut Tern, shown: &Shown, before: Option<&Shown>) {
	let list = app.vtabs.list;
	// Keyboard focus on a row or head survives the rebuild (on the same
	// tab's row, else the active one).
	let held = app
		.ui
		.focused()
		.filter(|&f| app.ui.inclusive_ancestors(f).any(|n| n == list));
	let held_tab = held.and_then(|f| {
		app.vtabs
			.rows
			.iter()
			.find(|&&(_, n)| n == f)
			.map(|&(t, _)| t)
	});
	let decks = |tab: u64| {
		before.and_then(|b| {
			b.groups
				.iter()
				.flat_map(|g| &g.rows)
				.find(|r| r.tab == tab)
				.map(|r| r.deck.clone())
		})
	};
	let ui = &mut app.ui;
	ui.clear_children(list);
	app.vtabs.rows.clear();
	app.vtabs.heads.clear();
	app.vtabs.groups.clear();
	let mut headed: Option<HostId> = None;
	// The heads mounted so far: the ones before this host's are of hosts
	// listing no sessions (connecting, failed) and come first.
	let mut next_head = 0;
	for group in &shown.groups {
		let host = host_of(group.space);
		if headed != Some(host) {
			if let Some(at) = shown.heads.iter().position(|h| h.host == host) {
				for head in shown.heads.get(next_head..=at).unwrap_or_default() {
					mount_head(ui, list, head);
				}
				next_head = next_head.max(at + 1);
			}
			headed = Some(host);
		}
		let space = group.space;
		let group_view = NavGroup::<Tern>::default()
			.key(if group.current { "sp-cur" } else { "sp" })
			.label(&group.name)
			.action((
				Icon::Plus,
				&stencil_i18n::tr!("core.vtabs.new_tab"),
				&stencil_i18n::tr!("core.vtabs.new_tab_in_this_session"),
			))
			.on_action(move |app: &mut Tern| {
				app.session.switch_space(space);
				app.session.new_tab();
				app.render();
			})
			.on_toggle(move |app: &mut Tern, &folded| {
				app.session.set_folded(space, folded);
				// The group already shows it: no rebuild.
				if let Some(shown) = &mut app.vtabs.shown {
					shown.collapsed = self::folded(&app.session);
				}
			});
		let super::tabrow::Group::Vertical(handle) =
			super::tabrow::group(ui, list, super::tabrow::GroupLayout::Vertical(group_view))
		else {
			unreachable!()
		};
		panedrag::attach_space(ui, handle.head, Some(space));
		// Dragging the head moves the whole session among its host's.
		ui.on(handle.head, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			tabdrag::arm_session(app, space, ev);
		});
		app.vtabs.heads.push((space, handle.head));
		app.vtabs.groups.push((space, handle.root));
		handle.set_count(ui, group.total);
		handle.set_collapsed(ui, shown.folded(space));
		if group.rows.is_empty() {
			ui!(ui, handle.items => <div class="tn-vt-none">{stencil_i18n::tr!("core.vtabs.no_tabs")}</div>);
		}
		for row in &group.rows {
			let super::tabrow::Row::Vertical(r) =
				super::tabrow::mount(ui, handle.items, super::tabrow::Layout::Vertical)
			else {
				unreachable!()
			};
			r.set_on(ui, row.on);
			ui.toggle_class(r.root, "picked", row.picked);
			ui.toggle_class(r.root, "working", row.deck.working());
			let before_deck = decks(row.tab);
			let dk = deck::mount(ui, r.root, &row.deck, before_deck.as_ref());
			ui.insert_before(r.root, dk, Some(r.label));
			tabbar::color(ui, r.root, row.color);
			ui.clear_children(r.label);
			mark_hits(ui, r.label, &row.title, &row.hits);
			let keys = row.nth.map_or_default(hint);
			meta(ui, r.meta, &keys);
			let limited = tabbar::limits_text(&row.limits);
			if let Some(l) = &limited {
				tabbar::limits_gauge(ui, r.root, r.meta, l);
			}
			ui!(ui, r.root => <span class="tn-tc" aria-hidden="true"/>);
			tabbar::close_button(ui, r.root, row.tab);
			if let Some(nth) = row.nth {
				number(ui, r.root, Some(r.meta), nth);
			}
			let name = row.named.then_some(&*row.title);
			ui.set_attr(r.root, "title", tabbar::tooltip(name, &keys, &row.labels, row.deck.mark()));
			super::tabcard::watch(ui, r.root, row.tab, keys, List::Vertical);
			let spoken = deck::spoken(&row.deck.cards);
			let spoken = format!("{spoken}{}", tabbar::spoken_limits(limited.as_deref()));
			ui.set_attr(r.root, "aria-label", format!("{}{spoken}", row.title));
			let (index, tab) = (row.index, row.tab);
			ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
				// A finger's press may be the start of a pan through the
				// list: it selects on the tap (`Click`), as selecting
				// rebuilds the list and the pan would lose its row.
				if app.ui.direct(ev.pointer) && ev.button == PointerButton::Primary {
					return;
				}
				tab_press(app, index, ev);
				tabdrag::arm(app, List::Vertical, tab, ev);
			});
			ui.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				if app.ui.direct(ev.pointer) {
					tab_press(app, index, ev);
				}
			});
			ui.on(r.root, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
				let m = ev.mods;
				let chord = m.primary || m.secondary || m.alt;
				if matches!(ev.key, Some(Key::Enter | Key::Space)) && !chord {
					ev.prevent();
					ev.stop();
					app.session.select_tab(index);
					app.render();
					super::stage::focus_grid(app);
				}
			});
			ui.set_attr(r.root, "tabindex", if row.on { "0" } else { "-1" });
			panedrag::attach_tab(ui, r.root, index);
			app.vtabs.rows.push((row.tab, r.root));
		}
	}
	for head in shown.heads.get(next_head..).unwrap_or_default() {
		mount_head(ui, list, head);
	}
	if shown.groups.is_empty() {
		let text =
			stencil_i18n::tr!("core.vtabs.no_tabs_match_value1", value1 = shown.query.as_str());
		ui!(ui, list => <div class="tn-vt-none">{text}</div>);
	}
	// One Tab stop: the active row (else the first item); ↑↓ move inside.
	let items = list_items(&app.ui, list);
	let active = app
		.vtabs
		.rows
		.iter()
		.map(|&(_, n)| n)
		.find(|&n| {
			app.ui
				.attr(n, "tabindex")
				.and_then(|v| v.text().map(|t| t == "0"))
				.unwrap_or(false)
		})
		.or_else(|| items.first().copied());
	let to = held_tab.and_then(|t| row(app, t)).or(active);
	app.vtabs.selection.clear();
	if let Some(cursor) = to {
		app.vtabs.selection.set_cursor(cursor);
	}
	for &n in &items {
		app.ui
			.set_attr(n, "tabindex", if Some(n) == to { "0" } else { "-1" });
	}
	if held.is_some()
		&& let Some(to) = to
	{
		stencil_kit::focus::focus(&mut app.ui, to);
	}
}

/// The list's keyboard items in order: host names, group heads and rows
/// that show.
fn list_items(ui: &stencil_ui::Ui<Tern>, list: NodeId) -> Vec<NodeId> {
	let mut out = Vec::new();
	let mut stack: Vec<NodeId> = ui.children(list).iter().rev().copied().collect();
	while let Some(n) = stack.pop() {
		if ui.has_class(n, "nav-row")
			|| ui.has_class(n, "nav-head")
			|| ui.has_class(n, "tn-vt-host-name")
		{
			out.push(n);
			continue;
		}
		// A folded group's rows are not shown.
		if ui.has_class(n, "nav-items") && ui.parent(n).is_some_and(|g| ui.has_class(g, "collapsed"))
		{
			continue;
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	out
}

/// Focuses the active tab's row (else the list's first item).
pub fn focus_list(app: &mut Tern) {
	let list = app.vtabs.list;
	let items = list_items(&app.ui, list);
	let to = app
		.session
		.tab()
		.map(|t| t.id)
		.and_then(|t| row(app, t))
		.or_else(|| items.first().copied());
	if let Some(to) = to {
		stencil_kit::focus::focus(&mut app.ui, to);
	}
	// An auto-hidden column slides out while focus is in it.
	super::sidebar::sync(app);
}

/// The list's keys: ↑↓ Home End move between its items (the moved-to one
/// becomes the Tab stop), ⌥↑↓ on a session's head moves the session up or
/// down among its host's, Esc puts back a tab or session being dragged,
/// else returns to the terminal. A row's ↵ / Space opens its tab (its own
/// handler).
fn list_key(app: &mut Tern, ev: &mut Event) {
	let m = ev.mods;
	if m.alt && !(m.primary || m.secondary || m.shift) && move_session_key(app, ev) {
		return;
	}
	if m.primary || m.secondary || m.alt {
		return;
	}
	let list = app.vtabs.list;
	if ev.key == Some(Key::Escape) {
		ev.prevent();
		ev.stop();
		// A press on a head or row focused it: its drag goes back first.
		if tabdrag::cancel(app) {
			return;
		}
		app.ui.blur();
		super::stage::focus_grid(app);
		return;
	}
	let items = list_items(&app.ui, list);
	let Some(focused) = app.ui.focused().filter(|f| items.contains(f)) else {
		return;
	};
	app.vtabs.selection.set_cursor(focused);
	let Some(at) = app
		.vtabs
		.selection
		.cursor()
		.and_then(|cursor| items.iter().position(|n| n == cursor))
	else {
		return;
	};
	let Some(next) = stencil_kit::list_jump(ev, at, items.len(), stencil_kit::ListboxQuery::Empty)
	else {
		return;
	};
	ev.prevent();
	ev.stop();
	app.vtabs.selection.set_cursor(items[next]);
	for &i in &items {
		app.ui.set_attr(
			i,
			"tabindex",
			if app.vtabs.selection.cursor() == Some(&i) {
				"0"
			} else {
				"-1"
			},
		);
	}
	stencil_kit::focus::focus(&mut app.ui, items[next]);
}

/// ⌥↑ / ⌥↓ with a session's head focused: moves the session one place up
/// or down among its host's (wrapping), keeping its head focused. False for
/// any other key or focus.
fn move_session_key(app: &mut Tern, ev: &mut Event) -> bool {
	let step = match ev.key {
		Some(Key::Up) => -1,
		Some(Key::Down) => 1,
		_ => return false,
	};
	let Some(space) = app.ui.focused().and_then(|f| {
		app.vtabs
			.heads
			.iter()
			.find(|&&(_, head)| head == f)
			.map(|&(space, _)| space)
	}) else {
		return false;
	};
	ev.prevent();
	ev.stop();
	app.session.move_space(space, step);
	app.render();
	let Some(head) = app
		.vtabs
		.heads
		.iter()
		.find(|&&(s, _)| s == space)
		.map(|&(_, head)| head)
	else {
		return true;
	};
	for i in list_items(&app.ui, app.vtabs.list) {
		app.ui
			.set_attr(i, "tabindex", if i == head { "0" } else { "-1" });
	}
	stencil_kit::focus::focus(&mut app.ui, head);
	app.ui.scroll_into_view(head, ScrollBlock::Nearest);
	true
}

/// One host's head: its connection dot, name and state; Retry once it
/// gave up. A press opens the host popover.
fn mount_head(ui: &mut stencil_ui::Ui<Tern>, list: NodeId, head: &Head) {
	let host = head.host;
	let (class, state) = match &head.state {
		HostState::Connected if head.local => {
			("tn-vt-host", hosts::this_machine_label().into_owned())
		},
		HostState::Connected => ("tn-vt-host", String::new()),
		HostState::Connecting | HostState::Resuming | HostState::Reconnecting { .. } => {
			("tn-vt-host busy", head.state.describe())
		},
		HostState::Stalled => {
			("tn-vt-host busy", stencil_i18n::tr!("core.vtabs.no_answer").into_owned())
		},
		HostState::Verify(_) => {
			("tn-vt-host", stencil_i18n::tr!("core.vtabs.verify_its_key").into_owned())
		},
		HostState::Failed(_) => {
			("tn-vt-host failed", stencil_i18n::tr!("core.vtabs.disconnected").into_owned())
		},
	};
	let title = stencil_i18n::tr!(
		"core.vtabs.value1_value2_host_details",
		value1 = head.name.as_str(),
		value2 = stencil_i18n::Arg::display(&(head.state.describe()))
	);
	let r = ui!(ui, list =>
		<div class="tn-vt-host">
			<button class="tn-vt-host-name" title={title} aria-label={stencil_i18n::tr!("core.vtabs.host_value1", value1 = head.name.as_str())} aria-haspopup="dialog"
				on:click={move |app: &mut Tern, ev: &mut Event| {
					let r = app.ui.rect(ev.target);
					super::hosts::open_popover(app, host, r.x, r.y + r.h + 4.0);
				}}>
				<span ref=dot aria-hidden="true"/>
				<span class="nm">{head.name.clone()}</span>
			</button>
			<span class="tn-vt-host-st">{state}</span>
		</div>
	);
	super::hosts::set_dot(ui, r.dot, &head.state);
	let root = r.root;
	for (modifier, on) in [("busy", class.contains("busy")), ("failed", class.contains("failed"))] {
		ui.toggle_class(root, modifier, on);
	}
	if matches!(head.state, HostState::Failed(_)) {
		ui!(ui, root =>
			<button class="tn-vt-host-retry" title={stencil_i18n::tr!("core.vtabs.reconnect_to_value1", value1 = head.name.as_str())} aria-label={stencil_i18n::tr!("core.vtabs.retry")}
				on:click={move |app: &mut Tern, _| {
					#[cfg(native)]
					app.session.retry_host(host);
					app.render();
				}}><i:refresh/></button>
		);
	}
}

/// The filter's keys: ↵ opens the first hit, Esc clears (then leaves).
fn filter_key(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) => {
			let first = app
				.vtabs
				.shown
				.as_ref()
				.and_then(|s| s.groups.iter().flat_map(|g| &g.rows).next())
				.map(|r| r.index);
			if let Some(index) = first {
				app.session.select_tab(index);
				app.render();
				super::stage::focus_grid(app);
			}
		},
		Some(Key::Escape) => {
			let input = app.vtabs.input;
			if app.ui.input_value(input).is_empty() {
				app.ui.blur();
				super::stage::focus_grid(app);
			} else {
				if let Some(field) = app.vtabs.field {
					field.set_value(&mut app.ui, "");
				}
				sync(app);
			}
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Types `query` into the filter (automation).
pub fn set_filter(app: &mut Tern, query: &str) {
	if let Some(field) = app.vtabs.field {
		field.set_value(&mut app.ui, query);
	}
	sync(app);
}

/// Every visible tab element by tab id: the vertical rows, else the tab
/// bar's buttons.
fn tab_nodes(app: &Tern) -> Vec<(u64, NodeId)> {
	if vertical(app) {
		app.vtabs.rows.clone()
	} else {
		super::tabbar::tab_nodes(app)
	}
}

/// Switches the orientation, the tabs traveling from their old places to
/// their new ones.
pub fn toggle(app: &mut Tern) {
	let mut from: Vec<(u64, Rect)> = Vec::new();
	for (tab, node) in tab_nodes(app) {
		let r = app.ui.rect(node);
		if r.w > 0.0 && r.h > 0.0 {
			from.push((tab, r));
		}
	}
	let tabs = app.session.settings.tabs.toggled();
	app.session.set_tab_orientation(tabs);
	app.render();
	let mut delay = 0.0;
	for (tab, node) in tab_nodes(app) {
		let to = app.ui.rect(node);
		if to.w <= 0.0 || to.h <= 0.0 {
			continue;
		}
		// The travel is in the tab's px, at the frame's zoom.
		let zoom = app.ui.zoom_of(node);
		let (d, fade) = from
			.iter()
			.find(|(t, _)| *t == tab)
			.map_or((Vec2::new(-16.0, 0.0), "0"), |(_, r)| (r.origin() - to.origin(), ".55"));
		let (dx, dy) = (f64::from(zoom.local(d.x)), f64::from(zoom.local(d.y)));
		let keys = frames([
			Frame::new()
				.set(Property::Transform, format!("translate({dx:.1}px,{dy:.1}px)"))
				.set(Property::Opacity, fade),
			Frame::new()
				.set(Property::Transform, "translate(0px,0px)")
				.set(Property::Opacity, "1"),
		]);
		let mut t = timing(TRAVEL_MS, OUT, Fill::Backwards);
		t.delay = delay;
		app.ui.animate(node, keys, t);
		delay += STAGGER_MS;
	}
}

#[cfg(all(test, native))]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::settings::Settings;

	/// A window with tabs down the side and a remote host that failed to
	/// connect, with no sessions there.
	fn app() -> (Tern, HostId) {
		let settings = Settings { tabs: TabOrientation::Vertical, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		let host = app.session.stage_host("me@devbox").expect("a host");
		app.session
			.set_host_state(host, HostState::Failed(String::from("timed out")));
		app.render();
		(app, host)
	}

	/// The host heads the list shows, by their names' labels.
	fn shown_heads(app: &Tern) -> Vec<String> {
		app.ui
			.query_all(".tn-vt-host-name")
			.expect("parses")
			.into_iter()
			.filter_map(|n| app.ui.attr(n, "aria-label")?.text().map(|t| t.into_owned()))
			.collect()
	}

	/// The Retry buttons the heads show.
	fn retries(app: &Tern) -> usize {
		app.ui.query_all(".tn-vt-host-retry").expect("parses").len()
	}

	#[test]
	fn a_failed_host_without_sessions_leaves_this_machine_unnamed() {
		let (app, host) = app();
		let remote = app.session.host(host).expect("the host").name.clone();
		assert_eq!(shown_heads(&app), [format!("Host {remote}")], "only the remote host's head");
		assert_eq!(retries(&app), 1, "its head offers Retry");
	}

	#[test]
	fn sessions_on_another_host_name_this_machine_first() {
		let (mut app, host) = app();
		app.session.set_host_state(host, HostState::Connected);
		app.session.new_space_on(host, Some(String::from("remote")));
		app.render();
		let local = app
			.session
			.host(hosts::LOCAL)
			.expect("this machine")
			.name
			.clone();
		let remote = app.session.host(host).expect("the host").name.clone();
		assert_eq!(shown_heads(&app), [format!("Host {local}"), format!("Host {remote}")]);
		assert_eq!(retries(&app), 0);
	}

	/// A window with tabs down the side and twelve more sessions of four
	/// tabs each, more than the column shows; the last one made is current.
	fn long_list() -> Tern {
		let settings = Settings { tabs: TabOrientation::Vertical, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1024.0, 600.0, 1.0);
		for n in 0..12 {
			app.session.new_space(Some(format!("session {n}")));
			for _ in 0..3 {
				app.session.new_tab();
			}
		}
		app.render();
		app.ui.update(1000.0);
		app.ui.update(2000.0);
		app
	}

	/// The group heads in list order, by space id.
	fn order(app: &Tern) -> Vec<u64> {
		app.vtabs.heads.iter().map(|&(space, _)| space).collect()
	}

	/// Whether the active tab's row and its group's head show whole in the
	/// list.
	fn active_shows(app: &mut Tern) -> bool {
		let tab = app.session.tab().expect("a tab").id;
		let head = app
			.vtabs
			.heads
			.iter()
			.find(|&&(space, _)| space == app.session.space)
			.map(|&(_, head)| head);
		let bounds = app.ui.rect(app.vtabs.list);
		[head, row(app, tab)].into_iter().all(|node| {
			node.is_some_and(|node| {
				let r = app.ui.rect(node);
				r.y >= bounds.y && r.y + r.h <= bounds.y + bounds.h
			})
		})
	}

	/// Switching sessions leaves the groups in switcher order; the list
	/// scrolls to the session switched to instead, down and back up.
	#[test]
	fn switching_sessions_keeps_their_order() {
		let mut app = long_list();
		let switcher: Vec<u64> = app.session.spaces.iter().map(|sp| sp.id).collect();
		assert_eq!(order(&app), switcher, "the groups in switcher order");
		assert!(active_shows(&mut app), "the current session, last in the list, shows");

		app.session.switch_space(switcher[0]);
		app.render();
		app.ui.update(3000.0);
		assert_eq!(order(&app), switcher, "switching moved no group");
		assert!(active_shows(&mut app), "the list scrolled up to the first session");
	}

	/// A list longer than the column scrolls rather than squeezing its
	/// groups; a finger dragged up from another session's row pans it and
	/// selects nothing, and a tap on that row selects its tab.
	#[test]
	fn a_finger_pans_a_long_list_and_a_tap_selects() {
		use stencil_ui::{InputEvent, Modifiers, Pointer, PointerType, Ui};

		let mut app = long_list();
		// The first session current, so the list rests near its top.
		app.session.switch_space(app.session.spaces[0].id);
		app.render();
		app.ui.update(3000.0);
		let list = app.vtabs.list;
		let rest = app.ui.node(list).scroll[1];
		assert!(app.ui.max_scroll(list)[1] > 0.0, "the long list overflows the column");
		let heads = app.vtabs.heads.clone();
		for (_, head) in heads {
			assert!(app.ui.rect(head).h >= 20.0, "no group is squeezed");
		}

		let (space, active) = (app.session.space, app.session.nav.active);
		let bounds = app.ui.rect(list);
		let rows = app.vtabs.rows.clone();
		let (tab, row) = rows
			.into_iter()
			.find(|&(tab, node)| {
				let r = app.ui.rect(node);
				let other = app
					.session
					.tabs
					.iter()
					.any(|t| t.id == tab && t.space != space);
				other && r.y > bounds.y + 150.0 && r.y + r.h < bounds.y + bounds.h
			})
			.expect("another session's row shows");
		let r = app.ui.rect(row);
		let c = r.center();
		let pointer = Pointer {
			kind: PointerType::Touch,
			id: 1,
			pressure: 0.5,
			primary: true,
			..Pointer::MOUSE
		};
		let (button, mods) = (PointerButton::Primary, Modifiers::default());
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);

		input(&mut app, InputEvent::PointerDown { x: c.x, y: c.y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerMove { x: c.x, y: c.y - 60.0, pointer, mods });
		input(&mut app, InputEvent::PointerMove { x: c.x, y: c.y - 120.0, pointer, mods });
		assert!(app.ui.node(list).scroll[1] > rest, "the finger panned the list");
		input(&mut app, InputEvent::PointerUp { x: c.x, y: c.y - 120.0, button, pointer, mods });
		app.render();
		assert_eq!(
			(app.session.space, app.session.nav.active),
			(space, active),
			"the pan selected nothing"
		);

		app.ui.update(4000.0);
		let r = app.ui.rect(row);
		let c = r.center();
		input(&mut app, InputEvent::PointerDown { x: c.x, y: c.y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x: c.x, y: c.y, button, pointer, mods });
		app.render();
		let index = app.session.tab_index(tab).expect("the tab");
		assert_eq!(app.session.nav.active, index, "the tap selected the row's tab");
	}

	/// With the setting on, a trackpad swipe down the list selects the next
	/// tab once, however far it travels, and a mouse notch up the previous;
	/// off, the same swipe scrolls the list.
	#[test]
	fn a_wheel_over_the_list_switches_tabs_when_set() {
		use stencil_ui::{InputEvent, Modifiers, ScrollPhase, Ui};

		let mut app = long_list();
		app.session.switch_space(app.session.spaces[0].id);
		app.render();
		app.ui.update(3000.0);
		let list = app.vtabs.list;
		let b = app.ui.rect(list);
		let c = b.center();
		let wheel = |app: &mut Tern, dy: f32, precise: bool, phase: ScrollPhase| {
			let momentum = ScrollPhase::None;
			let mods = Modifiers::default();
			let ev = InputEvent::Wheel { x: c.x, y: c.y, dx: 0.0, dy, precise, phase, momentum, mods };
			Ui::handle_input(app, ev);
			app.render();
		};
		let swipe = |app: &mut Tern| {
			wheel(app, 10.0, true, ScrollPhase::Began);
			for _ in 0..20 {
				wheel(app, 30.0, true, ScrollPhase::Changed);
			}
			wheel(app, 0.0, true, ScrollPhase::Ended);
		};

		app.session.settings.wheel_tabs = true;
		let first = app.session.nav.active;
		let shown = app.vtabs.shown.as_ref().expect("shown");
		let order: Vec<usize> = shown
			.groups
			.iter()
			.flat_map(|g| g.rows.iter().map(|r| r.index))
			.collect();
		let at = order
			.iter()
			.position(|&i| i == first)
			.expect("active listed");
		let rest = app.ui.node(list).scroll[1];
		swipe(&mut app);
		assert_eq!(app.session.nav.active, order[at + 1], "one swipe moved one tab down");
		assert_eq!(app.ui.node(list).scroll[1], rest, "the swipe did not scroll the list");

		wheel(&mut app, -100.0, false, ScrollPhase::None);
		assert_eq!(app.session.nav.active, first, "a notch up went back");

		app.session.settings.wheel_tabs = false;
		let rest = app.ui.node(list).scroll[1];
		swipe(&mut app);
		assert_eq!(app.session.nav.active, first, "off, the swipe selected nothing");
		assert!(app.ui.node(list).scroll[1] > rest, "off, the swipe scrolled the list");
	}

	/// With the side tabs numbered across sessions, the rows count from the
	/// top through every session and each number's shortcut shows that row's
	/// tab, in whichever session it is; switching sessions renumbers nothing.
	/// Off, or with the tabs along the top, the numbers are the current
	/// session's own.
	#[test]
	fn tab_numbers_run_through_every_session_when_set() {
		use super::super::{keymap::Action, keys};

		/// Each listed row's tab index and number, in list order.
		fn numbers(app: &Tern) -> Vec<(usize, Option<usize>)> {
			let shown = app.vtabs.shown.as_ref().expect("shown");
			let rows = shown.groups.iter().flat_map(|g| &g.rows);
			rows.map(|r| (r.index, r.nth)).collect()
		}

		let mut app = long_list();
		let last = app.session.space;
		app.session.settings.global_tab_numbers = true;
		app.render();
		let rows = numbers(&app);
		let counted: Vec<Option<usize>> = (0..rows.len()).map(Some).collect();
		assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), counted);

		// The fifth row is another session's tab: its number reaches it.
		let (fifth, _) = rows[4];
		assert_ne!(app.session.tabs[fifth].space, last, "the fifth row is not the current session's");
		keys::run(&mut app, Action::Tab(4));
		assert_eq!(app.session.nav.active, fifth);
		assert_eq!(app.session.space, app.session.tabs[fifth].space, "the session followed");
		assert_eq!(numbers(&app), rows, "switching sessions renumbered nothing");
		keys::run(&mut app, Action::LastTab);
		assert_eq!(Some(app.session.nav.active), rows.last().map(|r| r.0));
		assert_eq!(app.session.space, last);

		// Off: only the current session's rows are numbered, from one.
		app.session.settings.global_tab_numbers = false;
		app.render();
		let own = app.session.space_tabs(last);
		let numbered: Vec<(usize, Option<usize>)> = numbers(&app)
			.into_iter()
			.filter(|r| r.1.is_some())
			.collect();
		let expected: Vec<(usize, Option<usize>)> =
			own.iter().enumerate().map(|(n, &i)| (i, Some(n))).collect();
		assert_eq!(numbered, expected);
		keys::run(&mut app, Action::Tab(0));
		assert_eq!(app.session.nav.active, own[0]);

		// Along the top only the current session's tabs show: the setting
		// waits for the side tabs.
		app.session.settings.global_tab_numbers = true;
		app.session.settings.tabs = TabOrientation::Horizontal;
		keys::run(&mut app, Action::Tab(1));
		assert_eq!(app.session.nav.active, own[1]);
	}
}
