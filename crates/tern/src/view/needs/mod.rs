//! Needs-you cards: what waits on you or failed ([`crate::needs`]) shown as
//! stacks of glass cards, one per [`Group`], until each is resolved.
//!
//! **On the stage** (desktop; the phone keeps its banners) the stacks stand
//! at the top right under the bar, below the temporary banners' stack and
//! Carly while she shows ([`place`]), over the stage without pushing it (a
//! push would resize every pane's terminal); over a native web view they cut
//! holes in it. Stacks run oldest first, failures last; past [`MAX_STACKS`]
//! one pill says how many more and opens the Notification Center. They hide
//! while the Notification Center shows: its Needs you section
//! ([`Shelf::Center`]) lists every live item, put off and snoozed ones too,
//! with this same surface ([`sync_center`]).
//!
//! A stack **at rest** shows its front card (the longest waiting) with its
//! next two cards as edges behind it, and the count of its items on the
//! front card's icon. A click on a folded stack unfolds it
//! into its group: a header with the type's name, Show less and × (Later,
//! all of them), then every card oldest first. A card shows its pane's app
//! icon wearing the alert's badge, what it asks, where (tab · app), a third
//! muted line, and a live clock counting up on the document clock (muted,
//! warning from 30 s, error from 2 min with the eyebrow "Waiting N min").
//! Hovering it shows × (Later), › (expand in place: a live preview of the
//! pane, the answers as full-width rows, a reply field when typed text can
//! answer) and Options ▾ (the ask's own answers, then Peek, Go to tab,
//! Snooze 10 min, Mute this tab, Allow all N for folded identical asks), and
//! **locates** it: its tab and, when visible, its pane wear a highlight. A
//! click on a card's body peeks at its pane ([`super::summon::peek`]), a
//! double click goes to its tab. Dragging a stack right (a press or two
//! fingers) past the swipe's threshold puts all of it off for later.
//!
//! **Motion** ([`motion`]): a stack folding or unfolding, cards and stacks
//! coming and going, and the selection moving between cards travel from
//! where they showed; the stylesheet moves what a state alone decides (a
//! card opening, the eyebrow, the clock's colors, the hover controls).
//!
//! Cards land without motion while keys go to a terminal (`.quiet`,
//! [`super::summon::typing`]); every card's buttons and keys take presses
//! only [`ARM_MS`] after it lands or moves (`.armed`). An answer from a card
//! says so (✓) for [`crate::needs::ANSWERED_MS`] before the card leaves. One
//! timer ticks the clocks while any shows; another wakes the model when a
//! snooze ends or an outcome was said ([`crate::needs::Needs::next_wake`]).
//!
//! **Keyboard**: [`focus`] puts the keys in the stage's stacks, the Center
//! hands its Needs you section the keys it gets ([`key`], [`enter`]). ↑↓
//! move through stops (a folded stack is one, an unfolded group's cards are
//! each one, an expanded card's rows and reply field next), Home/End; Space
//! unfolds a stack or expands a card; → expands, ← collapses then folds;
//! Enter picks (a permission's Allow once, else expands, else peeks; a
//! highlighted row; the reply); ⇧Enter the second answer; 1–9 the answer by
//! number; ⌘Enter or P peeks; O, the context-menu key or ⇧F10 open Options;
//! ⌫ puts the card off, ⌘⌫ its whole group; Tab goes through the card's
//! buttons; Esc steps back out one level, last of all back to the pane.

mod card;
mod motion;

use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_kit::{
	MenuItem,
	banners::sideways,
	gesture::{SwipeFollow, SwipeStep},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Code, Event, EventKind, Key as UiKey, NodeId, PointerButton, SwipeDirection, SwipeKind, TimerId,
	css::{Property as P, TransformFn},
	ui,
};
use stencil_window::grammar::Grammar;

pub use self::card::{Act, Choice};
use self::card::{CardNodes, Face, Primary};
use super::{Tern, commands::Command, inbox, menus, phone, stage, summon, tabbar, vtabs};
use crate::{
	attention::Answer,
	needs::{Group, Key, Shelf, Stack},
};

/// Most stacks on the stage; more show as one pill.
pub const MAX_STACKS: usize = 4;
/// A card's buttons and keys take presses this long after it lands or moves
/// (ms).
pub const ARM_MS: f64 = 400.0;
/// Space between what stands above the stacks and them (px).
const GAP: f32 = 10.0;

/// The needs-you model and the surfaces showing it (`Tern::needs`).
#[derive(Debug, Default)]
pub struct Needs {
	/// What waits on you ([`crate::needs`]), synced before the stage.
	pub model: crate::needs::Needs,
	/// The stage's stacks.
	stage:     Surface,
	/// The Notification Center's Needs you section, while it shows.
	center:    Surface,
	/// The clocks' next tick.
	tick:      Option<TimerId>,
	/// The render at the model's next wake, and when.
	wake:      Option<(f64, TimerId)>,
	/// The tab and pane nodes the located card's pane highlights.
	located:   Vec<NodeId>,
}

/// Where a selection enters a surface ([`enter`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
	/// Its first stop.
	First,
	/// Its last stop.
	Last,
	/// The stop showing this item (the first when it shows none).
	Key(Key),
}

/// What a key did in a surface ([`key`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
	/// It took the key.
	Handled,
	/// The selection went up past the first stop (the Center: the section
	/// above); the surface holds none now.
	Above,
	/// The selection went down past the last stop; the surface holds none now.
	Below,
	/// Esc at the outermost level: the keys leave (the Center closes).
	Out,
	/// Not its key.
	Ignored,
}

/// One surface's nodes and view state.
#[derive(Debug, Default)]
struct Surface {
	/// `.tn-nd`; `NodeId::default()` while unmounted.
	root:     NodeId,
	/// What it is mounted into.
	host:     NodeId,
	/// The stacks' container.
	list:     NodeId,
	/// The "N more" pill (the stage).
	more:     Option<NodeId>,
	/// The mounted stacks, in order.
	stacks:   Vec<StackNodes>,
	/// The mounted cards, by their front item.
	cards:    HashMap<Key, CardNodes>,
	/// Groups unfolded.
	unfolded: HashSet<Group>,
	/// The card expanded in place.
	expanded: Option<Key>,
	/// The selected card (a folded stack's front for the stack).
	sel:      Option<Key>,
	/// The highlighted row of the selected card expanded (its rows, then
	/// its reply field).
	row:      Option<usize>,
	/// The card the pointer rests on.
	hover:    Option<Key>,
	/// What shows, as the model gave it.
	shown:    Vec<Stack>,
	/// Stacks past [`MAX_STACKS`].
	overflow: usize,
	/// Its motion: the travels under way, what leaves.
	motion:   motion::Motion,
}

impl Surface {
	/// Whether it is mounted.
	fn mounted(&self) -> bool {
		self.root != NodeId::default()
	}

	/// Whether stack `st` shows folded (more than one card, not unfolded).
	fn folded(&self, st: &Stack) -> bool {
		st.cards.len() > 1 && !self.unfolded.contains(&st.group)
	}

	/// The selection's stops in order: a folded stack's front, an unfolded
	/// group's every card.
	fn stops(&self) -> Vec<Key> {
		self
			.shown
			.iter()
			.flat_map(|st| {
				let n = if self.folded(st) { 1 } else { st.cards.len() };
				st.cards.iter().take(n).map(crate::needs::Card::front)
			})
			.collect()
	}

	/// The card showing item `key` (its front, its stack's index).
	fn card_of(&self, key: Key) -> Option<(usize, &crate::needs::Card)> {
		self.shown.iter().enumerate().find_map(|(i, st)| {
			st.cards
				.iter()
				.find(|c| c.keys.contains(&key))
				.map(|c| (i, c))
		})
	}

	/// Every item card `front` stands for.
	fn keys_of(&self, front: Key) -> Vec<Key> {
		self
			.card_of(front)
			.map_or_else(|| vec![front], |(_, c)| c.keys.clone())
	}

	/// The stack of `group`'s items.
	fn stack(&self, group: Group) -> Option<&Stack> {
		self.shown.iter().find(|st| st.group == group)
	}
}

/// One stack's nodes and the hand on it.
#[derive(Debug)]
struct StackNodes {
	/// Its group.
	group:   Group,
	/// `.tn-nd-stack`.
	root:    NodeId,
	/// Its header (unfolded).
	head:    NodeId,
	/// The cards' container.
	cards:   NodeId,
	/// Whether it shows unfolded, under its header.
	open:    bool,
	/// A press on it.
	press:   Option<Press>,
	/// A two-finger swipe it claimed.
	swipe:   SwipeFollow<()>,
	/// A drag just let go of it: the click its release makes is no click.
	dragged: bool,
}

/// A press on a stack.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Press {
	/// Where it went down (window px).
	x0:       f32,
	/// Where it went down (window px).
	y0:       f32,
	/// Past the slop: sideways (the stack follows) or not.
	sideways: Option<bool>,
}

/// The surface on `shelf`.
const fn surface(app: &Tern, shelf: Shelf) -> &Surface {
	match shelf {
		Shelf::Stage => &app.needs.stage,
		Shelf::Center => &app.needs.center,
	}
}

/// The surface on `shelf`, to change.
const fn surface_mut(app: &mut Tern, shelf: Shelf) -> &mut Surface {
	match shelf {
		Shelf::Stage => &mut app.needs.stage,
		Shelf::Center => &mut app.needs.center,
	}
}

/// Mounts the stage's (empty) stacks into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="needs" class="tn-nd stage" role="region" aria-label={tr!("stage.needs.needs_you")} tabindex="-1" hidden>
			<div ref=ghosts class="tn-nd-ghosts" aria-hidden="true"/>
			<div ref=list class="tn-nd-list" role="list"/>
			<button ref=more class="tn-nd-pill" tabindex="-1" hidden/>
		</div>
	);
	ui.set_native_hole(r.more, true);
	ui.on(r.more, EventKind::Click, |app: &mut Tern, _| {
		inbox::open(app, inbox::Select::Needs);
	});
	wire_root(app, Shelf::Stage, r.root);
	app.needs.stage = Surface {
		root: r.root,
		host: body,
		list: r.list,
		more: Some(r.more),
		motion: motion::Motion::on(r.ghosts),
		..Surface::default()
	};
}

/// Mounts the Center's surface into `host`.
fn mount_center(app: &mut Tern, host: NodeId) {
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tn-nd center" tabindex="-1">
			<div ref=ghosts class="tn-nd-ghosts" aria-hidden="true"/>
			<div ref=list class="tn-nd-list" role="list" aria-label={tr!("stage.needs.needs_you")}/>
		</div>
	);
	wire_root(app, Shelf::Center, r.root);
	app.needs.center = Surface {
		root: r.root,
		host,
		list: r.list,
		motion: motion::Motion::on(r.ghosts),
		..Surface::default()
	};
}

/// The keys reaching a surface's root, or a card's button or field in it.
fn wire_root(app: &mut Tern, shelf: Shelf, root: NodeId) {
	app.ui
		.on(root, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
			let edge = key(app, shelf, ev);
			if shelf == Shelf::Center && matches!(edge, Edge::Above | Edge::Below | Edge::Out) {
				inbox::needs_edge(app, edge);
			}
		});
}

/// Brings the stage's stacks and the Center's section up to the model (after
/// the model synced), then the clocks' tick, the model's wake and the
/// located pane.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("needs_sync").entered();
	let home = crate::session::home_dir();
	sync_surface(app, Shelf::Stage, &home);
	sync_center_in(app, &home);
	schedule(app);
	locate(app);
}

/// Mounts the Center's Needs you surface into [`inbox::needs_host`] (again
/// when the host changed) and brings it up to the model; drops it while the
/// Center is closed. The Center calls it as it syncs.
pub fn sync_center(app: &mut Tern) {
	let home = crate::session::home_dir();
	sync_center_in(app, &home);
	schedule(app);
}

/// [`sync_center`] with the home directory paths shorten under.
fn sync_center_in(app: &mut Tern, home: &std::path::Path) {
	let c = &app.needs.center;
	if let Some(host) = inbox::needs_host(app) {
		if !c.mounted() || c.host != host || !app.ui.contains(c.root) {
			if c.mounted() && app.ui.contains(c.root) {
				app.ui.remove(c.root);
			}
			mount_center(app, host);
		}
		sync_surface(app, Shelf::Center, home);
	} else if c.mounted() {
		if app.ui.contains(c.root) {
			app.ui.remove(c.root);
		}
		app.needs.center = Surface::default();
	}
}

/// What a surface shows: each stack's group, whether it is folded, and its
/// cards' fronts and faces.
type Plan = Vec<(Group, bool, Vec<(Key, Face)>)>;

/// Brings surface `shelf` up to the model: stacks and cards mounted, moved
/// and dropped by key, each filled with only what changed.
fn sync_surface(app: &mut Tern, shelf: Shelf, home: &std::path::Path) {
	if !surface(app, shelf).mounted() {
		return;
	}
	let off = shelf == Shelf::Stage && (phone::on(app) || inbox::is_open(app));
	let mut stacks = if off {
		Vec::new()
	} else {
		app.needs.model.stacks(shelf)
	};
	let overflow = if shelf == Shelf::Stage && stacks.len() > MAX_STACKS {
		let n = stacks.len() - MAX_STACKS;
		stacks.truncate(MAX_STACKS);
		n
	} else {
		0
	};
	let had = surface(app, shelf).sel.is_some();
	{
		let sf = surface_mut(app, shelf);
		sf.unfolded
			.retain(|g| stacks.iter().any(|st| st.group == *g && st.cards.len() > 1));
		let front = |k: Key| {
			stacks
				.iter()
				.flat_map(|st| &st.cards)
				.find(|c| c.keys.contains(&k))
				.map(crate::needs::Card::front)
		};
		sf.expanded = sf.expanded.and_then(front);
		let sel = sf.sel.and_then(front);
		if sel != sf.sel {
			sf.row = None;
		}
		sf.sel = sel;
		sf.hover = sf.hover.and_then(front);
		sf.shown = stacks;
		sf.overflow = overflow;
		// What was selected went: the selection takes the first stop.
		if had && sf.sel.is_none() {
			sf.sel = sf.stops().first().copied();
		}
	}
	let plan = plan(app, shelf, home);
	// Only a change to what is laid out moves anything: where things show is
	// read before it, and they travel from there after it.
	let shape = motion::shape(&plan);
	let before = motion::changes(app, shelf, &shape).then(|| motion::before(app, shelf, &shape));
	let cue = apply(app, shelf, plan);
	let sf = surface(app, shelf);
	let (root, empty) = (sf.root, sf.shown.is_empty());
	if shelf == Shelf::Stage {
		// What leaves the stage still shows on it, except under the Center:
		// its cards are the column's then, the stage's go at once.
		app.ui.toggle_class(root, "away", off);
		let hidden = empty && overflow == 0 && !motion::leaving(app, shelf);
		app.ui.set_attr(root, "hidden", hidden);
		if let Some(more) = app.needs.stage.more {
			let keys = Command::Inbox.shortcut();
			app.ui
				.set_text(more, &format!("{} · {keys}", tr!("stage.needs.more", count = overflow)));
			app.ui.set_attr(
				more,
				"aria-label",
				tr!("stage.needs.more_label", count = overflow, keys = &keys),
			);
			app.ui.set_attr(more, "hidden", overflow == 0);
		}
		// Nothing left to hold the keys: they go back to the pane.
		if empty && focused_in(app, Shelf::Stage) {
			app.needs.stage.sel = None;
			app.ui.blur();
			stage::focus_grid(app);
		}
	}
	motion::settle(app, shelf, before, &cue, shape);
	restyle(app, shelf);
}

/// What surface `shelf`'s cards show, stack by stack.
fn plan(app: &Tern, shelf: Shelf, home: &std::path::Path) -> Plan {
	let sf = surface(app, shelf);
	let model = &app.needs.model;
	sf.shown
		.iter()
		.map(|st| {
			let folded = sf.folded(st);
			let count: usize = st.cards.iter().map(|c| c.keys.len()).sum();
			let cards = st
				.cards
				.iter()
				.enumerate()
				.filter_map(|(i, c)| {
					let item = model.item(c.front())?;
					let expanded = sf.expanded == Some(c.front());
					let badge = if folded && i == 0 { count } else { 0 };
					Some((c.front(), Face::of(app, item, c.keys.len(), badge, expanded, home)))
				})
				.collect();
			(st.group, folded, cards)
		})
		.collect()
}

/// Shows `plan` on surface `shelf` (what it no longer holds left already,
/// [`motion::before`]); what came with it, for the motion.
fn apply(app: &mut Tern, shelf: Shelf, plan: Plan) -> motion::Cue {
	let now = app.ui.now;
	let quiet = summon::typing(app);
	let list = surface(app, shelf).list;
	let mut cue = motion::Cue { quiet, ..motion::Cue::default() };
	let mut order = Vec::with_capacity(plan.len());
	for (si, (group, folded, cards)) in plan.into_iter().enumerate() {
		let at = if let Some(at) = surface(app, shelf)
			.stacks
			.iter()
			.position(|s| s.group == group)
		{
			at
		} else {
			let nodes = mount_stack(app, shelf, list, group);
			cue.stacks.push(group);
			let sf = surface_mut(app, shelf);
			sf.stacks.push(nodes);
			sf.stacks.len() - 1
		};
		let (root, head, holder, was_open) = {
			let st = &surface(app, shelf).stacks[at];
			(st.root, st.head, st.cards, st.open)
		};
		order.push(root);
		let multi = cards.len() > 1;
		let open = multi && !folded;
		let ui = &mut app.ui;
		ui.toggle_class(root, "folded", folded);
		ui.toggle_class(root, "open", open);
		ui.toggle_class(root, "multi", multi);
		// A third card deepens a folded stack by a second edge.
		ui.toggle_class(root, "deep", folded && cards.len() > 2);
		if open != was_open {
			let fresh = cue.stacks.contains(&group);
			surface_mut(app, shelf).stacks[at].open = open;
			if !fresh {
				cue.toggled.push((group, open));
			}
			motion::head(app, shelf, head, open, fresh);
		}
		let ui = &mut app.ui;
		let count: usize = cards.iter().map(|(_, f)| f.panes).sum();
		ui.set_attr(
			root,
			"aria-label",
			tr!("stage.needs.stack_label", name = group.name().as_ref(), count = count),
		);
		ui.set_attr(root, "aria-expanded", if folded { "false" } else { "true" });
		let mut wanted = Vec::with_capacity(cards.len());
		for (ci, (front, face)) in cards.into_iter().enumerate() {
			let fresh = !surface(app, shelf).cards.contains_key(&front);
			if fresh {
				let c = card::mount(&mut app.ui, holder, front, now + ARM_MS);
				app.ui.toggle_class(c.root, "quiet", quiet);
				wire_card(app, shelf, &c);
				surface_mut(app, shelf).cards.insert(front, c);
				arm_later(app, shelf, front, ARM_MS);
				cue.cards.push(front);
			}
			let rows = face.rows.clone();
			let (expanded, count) = (face.expanded, face.count);
			let Needs { model, stage, center, .. } = &mut *app.needs;
			let sf = match shelf {
				Shelf::Stage => stage,
				Shelf::Center => center,
			};
			let Some(c) = sf.cards.get_mut(&front) else {
				continue;
			};
			wanted.push(c.root);
			let moved = !fresh && c.spot != (si, ci);
			c.spot = (si, ci);
			if moved {
				c.armed_at = now + ARM_MS;
				app.ui.remove_class(c.root, "armed");
			}
			app.ui.toggle_class(c.root, "front", folded && ci == 0);
			c.plate = folded && ci > 0;
			// Its depth as an edge of a folded stack: the first, the second,
			// or unseen under them.
			app.ui.toggle_class(c.root, "e1", folded && ci == 1);
			app.ui.toggle_class(c.root, "e2", folded && ci == 2);
			app.ui.toggle_class(c.root, "far", folded && ci > 2);
			let was = c.shown.as_ref().map(|f| (f.expanded, f.count));
			// A card opening fills its rows anew: closed, they stayed under
			// its fold.
			let rebuild = card::rows_changed(c, &rows) || (expanded && !was.is_some_and(|w| w.0));
			card::fill(&mut app.ui, c, face);
			if let Some(item) = model.item(front) {
				card::tick(&mut app.ui, c, item, now);
			}
			// A card joined the folded stack it fronts: its count bumps.
			if !fresh && !quiet && !was_open && was.is_some_and(|w| count > w.1) {
				motion::bump(&mut app.ui, c.count);
			}
			if rebuild {
				if expanded {
					mount_rows(app, shelf, front, &rows);
				} else {
					// Closing, the rows stay under the fold, out of the keys'
					// reach.
					c.row_btns.clear();
				}
			}
			if moved {
				arm_later(app, shelf, front, ARM_MS);
			}
		}
		// Moved, not inserted again: what plays in a card goes on.
		if app.ui.children(holder) != wanted.as_slice() {
			for &n in &wanted {
				app.ui.lift(n);
				app.ui.insert_before(holder, n, None);
			}
		}
	}
	if app.ui.children(list) != order.as_slice() {
		for &n in &order {
			app.ui.lift(n);
			app.ui.insert_before(list, n, None);
		}
	}
	cue
}

/// Mounts the stack of `group` into `list` and wires its header and the
/// hand on it.
fn mount_stack(app: &mut Tern, shelf: Shelf, list: NodeId, group: Group) -> StackNodes {
	let ui = &mut app.ui;
	let r = ui!(ui, list =>
		<div class="tn-nd-stack" role="listitem">
			<div ref=head class="tn-nd-head" hidden>
				<span class="tn-nd-hn">{group.name().into_owned()}</span>
				<button ref=less class="tn-nd-less" tabindex="-1">{tr!("stage.needs.show_less")}</button>
				<button ref=all class="tn-nd-all" tabindex="-1" aria-label={tr!("stage.needs.later_all")} title={tr!("stage.needs.later_all")}><i:x/></button>
			</div>
			<div ref=cards class="tn-nd-cards" role="list"/>
		</div>
	);
	ui.add_class(r.root, &format!("g-{}", group.key()));
	ui.set_attr(r.root, "data-group", group.key());
	if shelf == Shelf::Stage {
		ui.set_native_hole(r.root, true);
		ui.set_native_hole(r.all, true);
	}
	ui.on(r.less, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		fold(app, shelf, group);
	});
	ui.on(r.all, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		later_group(app, shelf, group);
	});
	let root = r.root;
	ui.on(root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		press(app, shelf, group, ev);
	});
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
		drag(app, shelf, group, ev);
	});
	ui.on(root, EventKind::PointerUp, move |app: &mut Tern, ev: &mut Event| {
		release(app, shelf, group, ev);
	});
	ui.on(root, EventKind::PointerCancel, move |app: &mut Tern, _| {
		if stack_mut(app, shelf, group)
			.and_then(|st| st.press.take())
			.is_some()
		{
			spring(app, shelf, group);
		}
	});
	ui.on(root, EventKind::Swipe, move |app: &mut Tern, ev: &mut Event| {
		swipe(app, shelf, group, ev);
	});
	StackNodes {
		group,
		root,
		head: r.head,
		cards: r.cards,
		open: false,
		press: None,
		swipe: SwipeFollow::new(),
		dragged: false,
	}
}

/// Card `c`'s handlers: its body peeks (unfolds its folded stack), a double
/// click goes to its tab, the pointer resting locates it, its buttons, a
/// secondary press opens Options. A card standing behind a folded front is
/// its stack's edge: a click on it unfolds the stack, nothing else.
fn wire_card(app: &mut Tern, shelf: Shelf, c: &CardNodes) {
	let key = c.key;
	let ui = &mut app.ui;
	if shelf == Shelf::Stage {
		ui.set_native_hole(c.x, true);
	}
	ui.on(c.face, EventKind::Click, move |app: &mut Tern, _| body(app, shelf, key));
	ui.on(c.face, EventKind::DblClick, move |app: &mut Tern, _| {
		if armed(app, shelf, key) && !plate(app, shelf, key) {
			go_to(app, shelf, key.pane());
		}
	});
	ui.on(c.root, EventKind::PointerEnter, move |app: &mut Tern, _| {
		if plate(app, shelf, key) {
			return;
		}
		surface_mut(app, shelf).hover = Some(key);
		locate(app);
	});
	ui.on(c.root, EventKind::PointerLeave, move |app: &mut Tern, _| {
		let sf = surface_mut(app, shelf);
		if sf.hover == Some(key) {
			sf.hover = None;
		}
		locate(app);
	});
	ui.on(c.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary && !plate(app, shelf, key) {
			ev.prevent();
			ev.stop();
			options(app, shelf, key, Some((ev.x, ev.y)));
		}
	});
	ui.on(c.x, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if !armed(app, shelf, key) {
			return;
		}
		// A folded stack's × puts all of it off.
		match folded_front(app, shelf, key) {
			Some(group) => later_group(app, shelf, group),
			None => later_card(app, shelf, key),
		}
	});
	ui.on(c.more, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if armed(app, shelf, key) {
			toggle_expand(app, shelf, key, false);
		}
	});
	ui.on(c.opt, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if armed(app, shelf, key) {
			options(app, shelf, key, None);
		}
	});
	ui.on(c.reply, EventKind::Click, |_: &mut Tern, ev: &mut Event| ev.stop());
}

/// Mounts card `front`'s answer rows (`rows`), each picking its own.
fn mount_rows(app: &mut Tern, shelf: Shelf, front: Key, rows: &[Choice]) {
	let Some(holder) = surface(app, shelf).cards.get(&front).map(|c| c.rows) else {
		return;
	};
	let ui = &mut app.ui;
	ui.clear_children(holder);
	let mut btns = Vec::with_capacity(rows.len());
	for (i, row) in rows.iter().enumerate() {
		let numbered = row.keys.chars().all(|ch| ch.is_ascii_digit()) && !row.keys.is_empty();
		let r = ui!(ui, holder =>
			<button class="tn-nd-row" tabindex="-1">
				<span ref=n class="tn-nd-rn" aria-hidden="true" hidden/>
				<span class="tn-nd-rl">{row.label.clone()}</span>
				<span ref=hint class="tn-nd-rh" aria-hidden="true" hidden/>
			</button>
		);
		if numbered {
			ui.set_text(r.n, &row.keys);
			ui.set_attr(r.n, "hidden", false);
			ui.add_class(r.root, "numbered");
		} else if !row.keys.is_empty() {
			ui.set_text(r.hint, &row.keys);
			ui.set_attr(r.hint, "hidden", false);
		}
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			pick_row(app, shelf, front, i);
		});
		btns.push(r.root);
	}
	if let Some(c) = surface_mut(app, shelf).cards.get_mut(&front) {
		c.row_btns = btns;
	}
}

/// Card `front` takes presses `after` ms from now (`.armed`).
fn arm_later(app: &mut Tern, shelf: Shelf, front: Key, after: f64) {
	app.ui.after(after, move |app: &mut Tern| {
		let now = app.ui.now;
		if let Some(c) = surface(app, shelf)
			.cards
			.get(&front)
			.filter(|c| c.armed_at <= now + 1.0)
		{
			let root = c.root;
			app.ui.add_class(root, "armed");
		}
	});
}

/// Whether card `front` stands behind a folded stack's front, as its edge.
fn plate(app: &Tern, shelf: Shelf, front: Key) -> bool {
	surface(app, shelf)
		.cards
		.get(&front)
		.is_some_and(|c| c.plate)
}

/// Whether card `front` takes presses ([`ARM_MS`] after it landed or moved).
fn armed(app: &Tern, shelf: Shelf, front: Key) -> bool {
	surface(app, shelf)
		.cards
		.get(&front)
		.is_some_and(|c| c.armed_at <= app.ui.now)
}

/// Shows surface `shelf`'s selection: the selected card's ring (`.sel`),
/// its highlighted row (`.hl`), and the located pane.
fn restyle(app: &mut Tern, shelf: Shelf) {
	let Tern { ui, needs, .. } = &mut *app;
	let sf = match shelf {
		Shelf::Stage => &needs.stage,
		Shelf::Center => &needs.center,
	};
	let (sel, row) = (sf.sel, sf.row);
	for (&k, c) in &sf.cards {
		let on = sel == Some(k);
		ui.toggle_class(c.root, "sel", on);
		for (i, &b) in c.row_btns.iter().enumerate() {
			ui.toggle_class(b, "hl", on && row == Some(i));
		}
	}
	// The Center holds the keys itself: its selection here always shows.
	let shown = shelf == Shelf::Center || focused_in(app, shelf);
	motion::ring(app, shelf, sel, shown);
	locate(app);
}

/// Highlights where the card the pointer rests on (else the selected one,
/// while the keys are in its surface) lives: its tab in the bar and the
/// vertical list, and its pane when visible.
fn locate(app: &mut Tern) {
	let pane = app
		.needs
		.stage
		.hover
		.or(app.needs.center.hover)
		.or_else(|| {
			[Shelf::Stage, Shelf::Center]
				.into_iter()
				.find(|&s| focused_in(app, s))
				.and_then(|s| surface(app, s).sel)
		})
		.map(Key::pane);
	let mut nodes = Vec::new();
	if let Some(pane) = pane {
		if let Some(tab) = app.session.pane_tab(pane).map(|t| t.id) {
			nodes.extend(
				tabbar::tab_nodes(app)
					.into_iter()
					.filter(|&(id, _)| id == tab)
					.map(|(_, n)| n),
			);
			nodes.extend(vtabs::row(app, tab));
		}
		nodes.extend(app.stage.pane_root(pane));
	}
	if nodes == app.needs.located {
		return;
	}
	for n in std::mem::take(&mut app.needs.located) {
		if app.ui.contains(n) {
			app.ui.remove_class(n, "tn-nd-locate");
		}
	}
	for &n in &nodes {
		app.ui.add_class(n, "tn-nd-locate");
	}
	app.needs.located = nodes;
}

/// Arms the clocks' tick while any shows, and a render at the model's next
/// wake (an outcome said, a snooze due).
fn schedule(app: &mut Tern) {
	let now = app.ui.now;
	if app.needs.tick.is_none() {
		// An expanded card's preview follows its pane every second too.
		let expanded = [&app.needs.stage, &app.needs.center]
			.into_iter()
			.any(|sf| sf.expanded.is_some())
			.then_some(1000.0);
		let next = [&app.needs.stage, &app.needs.center]
			.into_iter()
			.flat_map(|sf| sf.cards.keys())
			.filter(|&&k| card::ticks(k))
			.filter_map(|&k| app.needs.model.item(k))
			.map(|i| 1000.0 - i.waited(now) % 1000.0)
			.chain(expanded)
			.min_by(f64::total_cmp);
		if let Some(ms) = next {
			let timer = app.ui.after(ms.max(16.0), |app: &mut Tern| {
				app.needs.tick = None;
				tick(app);
				schedule(app);
			});
			app.needs.tick = Some(timer);
		}
	}
	let wake = app.needs.model.next_wake(now);
	if app.needs.wake.map(|(at, _)| at) != wake {
		if let Some((_, timer)) = app.needs.wake.take() {
			app.ui.cancel_timer(timer);
		}
		if let Some(at) = wake {
			let timer = app.ui.after(at - now, |app: &mut Tern| {
				app.needs.wake = None;
				app.render();
			});
			app.needs.wake = Some((at, timer));
		}
	}
}

/// The clocks' tick: every card's clock, eyebrow and tone, and an expanded
/// card's preview.
fn tick(app: &mut Tern) {
	if [&app.needs.stage, &app.needs.center]
		.into_iter()
		.any(|sf| sf.expanded.is_some())
	{
		let home = crate::session::home_dir();
		for shelf in [Shelf::Stage, Shelf::Center] {
			if surface(app, shelf).expanded.is_some() {
				sync_surface(app, shelf, &home);
			}
		}
	}
	let now = app.ui.now;
	let Needs { model, stage, center, .. } = &mut *app.needs;
	for sf in [stage, center] {
		for c in sf.cards.values_mut() {
			if let Some(item) = model.item(c.key) {
				card::tick(&mut app.ui, c, item, now);
			}
		}
	}
}

/// Places the stage's stacks below the banners' stack (while it holds
/// cards), else below Carly, else under the bar (the sheet's top). Runs in
/// the post-layout fit, after the banners placed themselves.
pub fn place(app: &mut Tern) {
	let root = app.needs.stage.root;
	if !app.ui.contains(root) {
		return;
	}
	let banners = app.ui.rect_now(super::banners::root(app));
	let below = if banners.h > 0.0 {
		Some(banners.y + banners.h)
	} else {
		super::carly::bottom(app).map(|y| y + GAP)
	};
	match below {
		Some(y) => {
			let top = y / app.ui.node(root).style().computed.zoom();
			app.ui.style(root).set(P::Top, top);
		},
		None => {
			app.ui.style(root).clear(P::Top);
		},
	}
}

/// Whether the keyboard is in the needs-you stacks: the stage's, or a card's
/// button or field in the Center's section. Overlays that hold the keys ask
/// ([`stage::focus_grid`]).
pub fn focused(app: &Tern) -> bool {
	focused_in(app, Shelf::Stage) || focused_in(app, Shelf::Center)
}

/// Whether the keyboard is in surface `shelf`.
fn focused_in(app: &Tern, shelf: Shelf) -> bool {
	let root = surface(app, shelf).root;
	surface(app, shelf).mounted() && app.ui.focused().is_some_and(|f| within(app, f, root))
}

/// Whether `node` is `root` or inside it.
fn within(app: &Tern, node: NodeId, root: NodeId) -> bool {
	node == root || app.ui.ancestors(node).any(|n| n == root)
}

/// Puts the keys in the stage's stacks, the first stack's front card
/// selected (⇧⌘I); false when the stage shows none.
pub fn focus(app: &mut Tern) -> bool {
	let sf = &mut app.needs.stage;
	let Some(&first) = sf.stops().first() else {
		return false;
	};
	sf.sel = Some(first);
	sf.row = None;
	let root = sf.root;
	app.ui.focus(root);
	restyle(app, Shelf::Stage);
	true
}

/// The item selected in surface `shelf` (a folded stack's front for the
/// stack).
pub const fn selected(app: &Tern, shelf: Shelf) -> Option<Key> {
	surface(app, shelf).sel
}

/// Selects `at` in surface `shelf` (the Center keeps its own focus and hands
/// this surface the keys, [`key`]); false when it shows nothing.
pub fn enter(app: &mut Tern, shelf: Shelf, at: At) -> bool {
	let sf = surface_mut(app, shelf);
	let stops = sf.stops();
	let pick = match at {
		At::First => stops.first().copied(),
		At::Last => stops.last().copied(),
		At::Key(k) => sf
			.card_of(k)
			.map(|(_, c)| c.front())
			.filter(|f| stops.contains(f))
			.or_else(|| stops.first().copied()),
	};
	let Some(pick) = pick else {
		return false;
	};
	sf.sel = Some(pick);
	sf.row = None;
	reveal(app, shelf);
	restyle(app, shelf);
	true
}

/// Clears surface `shelf`'s selection (the Center's moved elsewhere).
pub fn leave(app: &mut Tern, shelf: Shelf) {
	let sf = surface_mut(app, shelf);
	sf.sel = None;
	sf.row = None;
	restyle(app, shelf);
}

/// Scrolls the selected card into view.
fn reveal(app: &mut Tern, shelf: Shelf) {
	let sf = surface(app, shelf);
	if let Some(root) = sf.sel.and_then(|k| sf.cards.get(&k)).map(|c| c.root) {
		app.ui
			.scroll_into_view(root, stencil_ui::ScrollBlock::Nearest);
	}
}

/// The stage's stacks give the keys back: no selection, the pane's grid
/// focused.
fn give_back(app: &mut Tern) {
	app.needs.stage.sel = None;
	app.needs.stage.row = None;
	app.ui.blur();
	restyle(app, Shelf::Stage);
	stage::focus_grid(app);
}

/// Handles a key in surface `shelf`; see the module docs.
///
/// It reaches the surface's root, a card's button or field, or comes from
/// the Center's list handing it on. Prevents and stops what it took. On the
/// stage it gives the keys back itself on [`Edge::Out`] and stays put at its
/// ends.
pub fn key(app: &mut Tern, shelf: Shelf, ev: &mut Event) -> Edge {
	let Some(k) = ev.key else {
		return Edge::Ignored;
	};
	let m = ev.mods;
	if m.alt || m.secondary || !surface(app, shelf).mounted() {
		return Edge::Ignored;
	}
	let root = surface(app, shelf).root;
	let inside = ev.target != root && within(app, ev.target, root);
	let field = inside && app.ui.has_class(ev.target, "tn-nd-reply");
	let button = inside && !field;
	let Some(sel) = surface(app, shelf).sel else {
		let edge = match k {
			UiKey::Up | UiKey::Down | UiKey::Home | UiKey::End if !m.primary => {
				if enter(app, shelf, At::First) {
					Edge::Handled
				} else {
					Edge::Ignored
				}
			},
			UiKey::Escape if shelf == Shelf::Stage => {
				give_back(app);
				Edge::Out
			},
			UiKey::Escape => Edge::Out,
			_ => Edge::Ignored,
		};
		if edge == Edge::Handled || (edge == Edge::Out && shelf == Shelf::Stage) {
			ev.prevent();
			ev.stop();
		}
		return edge;
	};
	let edge = match k {
		UiKey::Escape if m == Default::default() => escape(app, shelf, sel, inside),
		UiKey::Tab if !m.primary => {
			tab(app, shelf, sel, m.shift);
			Edge::Handled
		},
		UiKey::Down if !m.primary => step(app, shelf, sel, true),
		UiKey::Up if !m.primary => step(app, shelf, sel, false),
		UiKey::Home | UiKey::End if !field => {
			let at = if k == UiKey::Home {
				At::First
			} else {
				At::Last
			};
			enter(app, shelf, at);
			focus_home(app, shelf);
			Edge::Handled
		},
		UiKey::Space if !field && !button => {
			match folded_front(app, shelf, sel) {
				Some(group) => unfold(app, shelf, group),
				None => toggle_expand(app, shelf, sel, true),
			}
			Edge::Handled
		},
		UiKey::Right if !field => {
			if surface(app, shelf).expanded != Some(sel) {
				toggle_expand(app, shelf, sel, true);
			}
			Edge::Handled
		},
		UiKey::Left if !field => {
			back(app, shelf, sel);
			Edge::Handled
		},
		UiKey::Enter if m.primary => {
			if armed(app, shelf, sel) {
				run(app, shelf, sel, Act::Peek);
			}
			Edge::Handled
		},
		UiKey::Enter if button => return Edge::Ignored,
		UiKey::Enter if field => {
			submit(app, shelf, sel);
			Edge::Handled
		},
		UiKey::Enter if m.shift => {
			if armed(app, shelf, sel) {
				let second = item_answers(app, sel)
					.into_iter()
					.find(|c| c.act == Act::Answer(Answer::Session));
				if let Some(c) = second {
					run(app, shelf, sel, c.act);
				}
			}
			Edge::Handled
		},
		UiKey::Enter => {
			pick(app, shelf, sel);
			Edge::Handled
		},
		UiKey::Char('p' | 'P') if !m.primary && !field => {
			if armed(app, shelf, sel) {
				run(app, shelf, sel, Act::Peek);
			}
			Edge::Handled
		},
		UiKey::Char('o' | 'O') if !m.primary && !field => {
			options(app, shelf, sel, None);
			Edge::Handled
		},
		UiKey::F(10) if m.shift && !m.primary => {
			options(app, shelf, sel, None);
			Edge::Handled
		},
		UiKey::Other(Code::ContextMenu) => {
			options(app, shelf, sel, None);
			Edge::Handled
		},
		UiKey::Char(d @ '1'..='9') if !m.primary && !field => {
			if armed(app, shelf, sel) {
				let n = d
					.to_digit(10)
					.and_then(|d| usize::try_from(d).ok())
					.map_or(0, |d| d - 1);
				if let Some(c) = item_answers(app, sel).into_iter().nth(n) {
					run(app, shelf, sel, c.act);
				}
			}
			Edge::Handled
		},
		UiKey::Backspace | UiKey::Delete if !field => {
			if armed(app, shelf, sel) {
				if m.primary {
					if let Some(group) = app.needs.model.item(sel).map(|i| i.group) {
						later_group(app, shelf, group);
					}
				} else {
					later_card(app, shelf, sel);
				}
			}
			Edge::Handled
		},
		_ => Edge::Ignored,
	};
	match edge {
		Edge::Handled => {
			ev.prevent();
			ev.stop();
		},
		Edge::Out if shelf == Shelf::Stage => {
			give_back(app);
			ev.prevent();
			ev.stop();
		},
		Edge::Above | Edge::Below | Edge::Out => {
			ev.prevent();
			ev.stop();
		},
		Edge::Ignored => {},
	}
	edge
}

/// Esc with card `sel` selected: a button or field gives the keys back to
/// the surface, an expanded card collapses, an unfolded group folds, else
/// the keys leave.
fn escape(app: &mut Tern, shelf: Shelf, sel: Key, inside: bool) -> Edge {
	if inside {
		focus_home(app, shelf);
		surface_mut(app, shelf).row = None;
		restyle(app, shelf);
		return Edge::Handled;
	}
	if surface(app, shelf).expanded == Some(sel) {
		toggle_expand(app, shelf, sel, false);
		return Edge::Handled;
	}
	let group = surface(app, shelf)
		.card_of(sel)
		.map(|(i, _)| surface(app, shelf).shown[i].group);
	if let Some(group) = group.filter(|g| surface(app, shelf).unfolded.contains(g)) {
		fold(app, shelf, group);
		return Edge::Handled;
	}
	if shelf == Shelf::Center {
		leave(app, shelf);
	}
	Edge::Out
}

/// A card's button or field gives the keys back to surface `shelf`'s root
/// (Esc, ↑↓ out of the reply field), which takes them from there; in the
/// Center its edges hand them to the column ([`inbox::needs_edge`]).
fn focus_home(app: &mut Tern, shelf: Shelf) {
	let root = surface(app, shelf).root;
	let Some(f) = app.ui.focused() else {
		return;
	};
	if f != root && within(app, f, root) {
		app.ui.focus(root);
	}
}

/// ↓ (`down`) or ↑ with card `sel` selected: through an expanded card's rows
/// and reply field, then on to the next stop; past the ends, out (the
/// Center) or nowhere (the stage).
fn step(app: &mut Tern, shelf: Shelf, sel: Key, down: bool) -> Edge {
	let sf = surface(app, shelf);
	let rows = if sf.expanded == Some(sel) {
		sf.cards
			.get(&sel)
			.map_or(0, |c| c.row_btns.len() + usize::from(c.shown.as_ref().is_some_and(|f| f.reply)))
	} else {
		0
	};
	let row = sf.row;
	let next_row = match (row, down) {
		(None, true) if rows > 0 => Some(Some(0)),
		(Some(i), true) if i + 1 < rows => Some(Some(i + 1)),
		(Some(0), false) => Some(None),
		(Some(i), false) => Some(Some(i - 1)),
		_ => None,
	};
	if let Some(row) = next_row {
		set_row(app, shelf, sel, row);
		return Edge::Handled;
	}
	let stops = sf.stops();
	let at = stops.iter().position(|&k| k == sel).unwrap_or(0);
	let to = if down {
		at.checked_add(1).filter(|&i| i < stops.len())
	} else {
		at.checked_sub(1)
	};
	match to {
		Some(i) => {
			let sf = surface_mut(app, shelf);
			sf.sel = Some(stops[i]);
			sf.row = None;
			focus_home(app, shelf);
			reveal(app, shelf);
			restyle(app, shelf);
			Edge::Handled
		},
		None if shelf == Shelf::Center => {
			leave(app, shelf);
			if down { Edge::Below } else { Edge::Above }
		},
		None => Edge::Handled,
	}
}

/// Highlights row `row` of card `sel` (its reply field past its rows: the
/// field takes the keys), or none.
fn set_row(app: &mut Tern, shelf: Shelf, sel: Key, row: Option<usize>) {
	surface_mut(app, shelf).row = row;
	let field = surface(app, shelf)
		.cards
		.get(&sel)
		.filter(|c| row.is_some_and(|r| r == c.row_btns.len()))
		.map(|c| c.reply);
	match field {
		Some(reply) => app.ui.focus(reply),
		None => focus_home(app, shelf),
	}
	restyle(app, shelf);
}

/// Tab (`back`: ⇧Tab) through card `sel`'s buttons and field, round through
/// the surface itself.
fn tab(app: &mut Tern, shelf: Shelf, sel: Key, back: bool) {
	let Some(controls) = surface(app, shelf).cards.get(&sel).map(card::controls) else {
		return;
	};
	let at = app
		.ui
		.focused()
		.and_then(|f| controls.iter().position(|&n| n == f));
	let to = match (at, back) {
		(None, false) => Some(0),
		(None, true) => controls.len().checked_sub(1),
		(Some(i), false) => (i + 1 < controls.len()).then_some(i + 1),
		(Some(i), true) => i.checked_sub(1),
	};
	match to.and_then(|i| controls.get(i)) {
		Some(&n) => app.ui.focus(n),
		None => focus_home(app, shelf),
	}
}

/// ← with card `sel` selected: an expanded card collapses, else its
/// unfolded group folds.
fn back(app: &mut Tern, shelf: Shelf, sel: Key) {
	if surface(app, shelf).expanded == Some(sel) {
		toggle_expand(app, shelf, sel, false);
		return;
	}
	if let Some(group) = surface(app, shelf)
		.card_of(sel)
		.map(|(i, _)| surface(app, shelf).shown[i].group)
	{
		fold(app, shelf, group);
	}
}

/// Enter with card `sel` selected: its highlighted row, else its primary
/// action (a permission's Allow once; a question, plan or sign-in expands
/// with its first row highlighted; else Peek).
fn pick(app: &mut Tern, shelf: Shelf, sel: Key) {
	if !armed(app, shelf, sel) {
		return;
	}
	if let Some(row) = surface(app, shelf).row {
		pick_row(app, shelf, sel, row);
		return;
	}
	let Some(item) = app.needs.model.item(sel) else {
		return;
	};
	match card::primary(item) {
		Primary::Act(act) => run(app, shelf, sel, act),
		Primary::Expand => {
			surface_mut(app, shelf).expanded = Some(sel);
			app.render();
			// Its first row, else its reply field (the row after the last).
			set_row(app, shelf, sel, Some(0));
		},
	}
}

/// Card `front`'s row `i` picked (a click, Enter on it).
fn pick_row(app: &mut Tern, shelf: Shelf, front: Key, i: usize) {
	if !armed(app, shelf, front) {
		return;
	}
	let Some(act) = app
		.needs
		.model
		.item(front)
		.and_then(|item| card::rows(item).into_iter().nth(i))
		.map(|c| c.act)
	else {
		return;
	};
	run(app, shelf, front, act);
}

/// The reply typed in card `front`'s field goes to its pane, with a Return.
fn submit(app: &mut Tern, shelf: Shelf, front: Key) {
	let Some(field) = surface(app, shelf).cards.get(&front).map(|c| c.reply) else {
		return;
	};
	let text = app.ui.input_value(field).to_owned();
	if text.is_empty() || !armed(app, shelf, front) {
		return;
	}
	let now = app.ui.now;
	if app.needs.model.reply(&mut app.session, front, &text, now) {
		app.ui.set_input_value(field, "");
		focus_home(app, shelf);
		app.render();
	}
}

/// The answers item `key` offers.
fn item_answers(app: &Tern, key: Key) -> Vec<Choice> {
	app.needs.model.item(key).map_or_default(card::answers)
}

/// A click on card `front`'s body: a folded stack's front or an edge behind
/// it unfolds it, else it peeks at the pane. A drag's release is no click.
fn body(app: &mut Tern, shelf: Shelf, front: Key) {
	let group = app.needs.model.item(front).map(|i| i.group);
	if let Some(group) = group
		&& let Some(st) = stack_mut(app, shelf, group)
		&& std::mem::take(&mut st.dragged)
	{
		return;
	}
	if !armed(app, shelf, front) {
		return;
	}
	let sf = surface(app, shelf);
	let folded = sf
		.card_of(front)
		.map(|(i, _)| &sf.shown[i])
		.filter(|st| sf.folded(st))
		.map(|st| st.group);
	match folded {
		Some(group) => unfold(app, shelf, group),
		None => run(app, shelf, front, Act::Peek),
	}
}

/// The group whose folded stack card `front` fronts, if it does.
fn folded_front(app: &Tern, shelf: Shelf, front: Key) -> Option<Group> {
	let sf = surface(app, shelf);
	sf.card_of(front)
		.map(|(i, _)| &sf.shown[i])
		.filter(|st| sf.folded(st) && st.cards[0].front() == front)
		.map(|st| st.group)
}

/// Unfolds `group`'s stack.
fn unfold(app: &mut Tern, shelf: Shelf, group: Group) {
	surface_mut(app, shelf).unfolded.insert(group);
	app.render();
}

/// Folds `group`'s stack; a selection in it goes to its front.
fn fold(app: &mut Tern, shelf: Shelf, group: Group) {
	let sf = surface_mut(app, shelf);
	sf.unfolded.remove(&group);
	let front = sf.stack(group).map(|st| st.cards[0].front());
	let inside = sf
		.sel
		.and_then(|k| sf.card_of(k))
		.is_some_and(|(i, _)| sf.shown[i].group == group);
	if inside {
		sf.sel = front;
		sf.row = None;
	}
	app.render();
}

/// Expands card `front` in place, or collapses it; `keyed`: from the keys
/// (it becomes the selection).
fn toggle_expand(app: &mut Tern, shelf: Shelf, front: Key, keyed: bool) {
	let sf = surface_mut(app, shelf);
	sf.expanded = if sf.expanded == Some(front) {
		None
	} else {
		Some(front)
	};
	sf.row = None;
	if keyed {
		sf.sel = Some(front);
	}
	app.render();
	focus_home(app, shelf);
}

/// × on card `front`: put off for later (a failure's entry dismissed).
fn later_card(app: &mut Tern, shelf: Shelf, front: Key) {
	motion::put_off(app, shelf, &[front]);
	for k in surface(app, shelf).keys_of(front) {
		app.needs.model.close(&mut app.session, k);
	}
	app.render();
}

/// Every card of `group`'s stack put off for later (its header's ×, ⌘⌫, a
/// swipe).
fn later_group(app: &mut Tern, shelf: Shelf, group: Group) {
	let keys: Vec<Key> = surface(app, shelf)
		.stack(group)
		.map_or_default(|st| st.cards.iter().flat_map(|c| c.keys.clone()).collect());
	motion::put_off(app, shelf, &keys);
	for k in keys {
		app.needs.model.close(&mut app.session, k);
	}
	app.render();
}

/// Runs `act` for card `front` (every item it folds).
fn run(app: &mut Tern, shelf: Shelf, front: Key, act: Act) {
	let keys = surface(app, shelf).keys_of(front);
	let pane = front.pane();
	let now = app.ui.now;
	match act {
		Act::Answer(answer) => {
			for k in keys {
				app.needs.model.answer(&mut app.session, k, answer, now);
			}
		},
		Act::AllowAll => {
			for k in keys {
				app.needs
					.model
					.answer(&mut app.session, k, Answer::Once, now);
			}
		},
		Act::SendReturn => {
			for k in keys {
				app.needs.model.send_return(&mut app.session, k, now);
			}
		},
		Act::Peek => {
			leave_for(app, shelf);
			summon::peek(app, pane);
			return;
		},
		Act::GoTo => {
			go_to(app, shelf, pane);
			return;
		},
		Act::Snooze => {
			for k in keys {
				app.needs.model.snooze(k, now);
			}
		},
		Act::Mute => {
			if let Some(tab) = app.session.pane_tab(pane).map(|t| t.id) {
				app.session.mute_tab(tab, true);
			}
		},
		Act::Copy(code) => app.session.out.copy(code),
		Act::Open(url) => app.system.open_url(url),
	}
	app.render();
}

/// The keys leave surface `shelf` for a pane: the stage's give them back,
/// the Center closes.
fn leave_for(app: &mut Tern, shelf: Shelf) {
	match shelf {
		Shelf::Stage => {
			let sf = &mut app.needs.stage;
			sf.sel = None;
			sf.row = None;
			if focused_in(app, Shelf::Stage) {
				app.ui.blur();
			}
		},
		Shelf::Center => inbox::close(app),
	}
}

/// Goes to pane `pane`'s tab (a double click, Go to tab).
fn go_to(app: &mut Tern, shelf: Shelf, pane: u64) {
	leave_for(app, shelf);
	if app.session.is_summoned(pane) {
		app.session.send_back(pane);
	}
	app.session.focus(pane);
	app.render();
	stage::focus_grid(app);
}

/// Opens card `front`'s Options at viewport `at`, else under its Options
/// button: the ask's own answers with their keys, then Peek, Go to tab,
/// Snooze 10 min, Mute this tab, and Allow all N for folded identical
/// approvals.
fn options(app: &mut Tern, shelf: Shelf, front: Key, at: Option<(f32, f32)>) {
	let Some(item) = app.needs.model.item(front) else {
		return;
	};
	let group = item.group;
	let panes = surface(app, shelf).keys_of(front).len();
	let item_of = |c: Choice| {
		let act = c.act;
		let mut it = MenuItem::new(c.label).on_click(move |app: &mut Tern| {
			if armed(app, shelf, front) {
				run(app, shelf, front, act.clone());
			}
		});
		if !c.keys.is_empty() {
			it = it.keys(&c.keys);
		}
		it
	};
	let mut items: Vec<MenuItem<Tern>> = card::answers(item).into_iter().map(item_of).collect();
	if !items.is_empty() {
		items.push(MenuItem::separator());
	}
	let peek =
		Choice { label: tr!("stage.needs.peek").into_owned(), keys: "P".into(), act: Act::Peek };
	items.push(item_of(peek));
	items.push(item_of(Choice {
		label: tr!("stage.needs.go_to_tab").into_owned(),
		keys:  String::new(),
		act:   Act::GoTo,
	}));
	if group != Group::Failed {
		items.push(item_of(Choice {
			label: tr!("stage.needs.snooze").into_owned(),
			keys:  String::new(),
			act:   Act::Snooze,
		}));
	}
	items.push(item_of(Choice {
		label: tr!("stage.needs.mute_this_tab").into_owned(),
		keys:  String::new(),
		act:   Act::Mute,
	}));
	let answerable = item.prompt.as_ref().is_some_and(|p| p.answerable());
	if group == Group::Approvals && panes > 1 && answerable {
		items.push(item_of(Choice {
			label: tr!("stage.needs.allow_all", count = panes),
			keys:  String::new(),
			act:   Act::AllowAll,
		}));
	}
	let opt = surface(app, shelf).cards.get(&front).map(|c| c.opt);
	let menu = match (at, opt) {
		(Some((x, y)), _) => Some(menus::open_at(app, x, y, items)),
		(None, Some(opt)) => menus::toggle_below(app, opt, items),
		(None, None) => None,
	};
	if let Some(menu) = menu {
		app.ui.add_class(menu.root, "tn-nd-menu");
	}
}

/// `group`'s mounted stack on surface `shelf`, to change.
fn stack_mut(app: &mut Tern, shelf: Shelf, group: Group) -> Option<&mut StackNodes> {
	surface_mut(app, shelf)
		.stacks
		.iter_mut()
		.find(|st| st.group == group)
}

/// A primary press on a stack (not on a button or field) may drag it right.
fn press(app: &mut Tern, shelf: Shelf, group: Group, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	if app.ui.closest(ev.target, "button, input").is_some() {
		return;
	}
	ev.keep_focus();
	if let Some(st) = stack_mut(app, shelf, group) {
		st.dragged = false;
		if !st.swipe.is_held() {
			st.press = Some(Press { x0: ev.x, y0: ev.y, sideways: None });
		}
	}
}

/// The pointer moving with a press on a stack: past the slop sideways, the
/// stack follows it.
fn drag(app: &mut Tern, shelf: Shelf, group: Group, ev: &Event) {
	let Some(st) = stack_mut(app, shelf, group) else {
		return;
	};
	let Some(Press { x0, y0, sideways: locked }) = st.press else {
		return;
	};
	let dx = ev.x - x0;
	let way = locked.or_else(|| sideways(dx, ev.y - y0));
	if locked.is_none()
		&& let Some(way) = way
	{
		st.press = Some(Press { x0, y0, sideways: Some(way) });
		if way {
			let root = st.root;
			app.ui.add_class(root, "held");
			app.ui.set_pointer_capture(root);
		}
	}
	if way == Some(true) {
		follow(app, shelf, group, dx);
	}
}

/// The press on a stack let go: dragged right past the swipe's threshold,
/// every card in it is put off; shorter, it springs back.
fn release(app: &mut Tern, shelf: Shelf, group: Group, ev: &Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(st) = stack_mut(app, shelf, group) else {
		return;
	};
	let Some(Press { x0, sideways, .. }) = st.press.take() else {
		return;
	};
	if sideways != Some(true) {
		return;
	}
	st.dragged = true;
	let swipe = app.ui.host_config().tuning.swipe;
	if ev.x - x0 >= swipe.commit * swipe.distance {
		later_group(app, shelf, group);
	}
	// Short of it, or still there (the Center keeps what is put off): back
	// to its place. A stack that left goes on from the hand's offset.
	spring(app, shelf, group);
}

/// Two fingers swiping right over a stack take it along; the engine's
/// verdict as they lift puts it off or springs it back.
fn swipe(app: &mut Tern, shelf: Shelf, group: Group, ev: &mut Event) {
	let tuning = app.ui.host_config().tuning.swipe;
	let right = ev.swipe == Some(SwipeDirection::Right);
	let Some(st) = stack_mut(app, shelf, group) else {
		return;
	};
	let free = st.press.is_none() && !st.swipe.is_held();
	let root = st.root;
	match st.swipe.step(ev, tuning) {
		SwipeStep::Begin if free && right => {
			st.swipe.claim(());
			app.ui.add_class(root, "held");
		},
		SwipeStep::Follow((), reach) => follow(app, shelf, group, reach.travel),
		SwipeStep::Commit(()) => {
			later_group(app, shelf, group);
			spring(app, shelf, group);
		},
		SwipeStep::Cancel(()) => spring(app, shelf, group),
		SwipeStep::Discrete if free && right && ev.swipe_kind == SwipeKind::Fingers => {
			later_group(app, shelf, group);
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Moves a stack `dx` window px right of its place (left only a little,
/// resisting), fading as it goes.
fn follow(app: &mut Tern, shelf: Shelf, group: Group, dx: f32) {
	let Some(root) = stack_mut(app, shelf, group).map(|st| st.root) else {
		return;
	};
	let ui = &mut app.ui;
	let (w, zoom) = (ui.rect(root).w.max(1.0), ui.current_zoom(root));
	let x = if dx < 0.0 { dx * 0.2 } else { dx };
	let gone = (x / w).clamp(0.0, 1.0);
	ui.style(root)
		.set(P::Transform, TransformFn::translate_x(x / zoom))
		.set(P::Opacity, gone.mul_add(-0.7, 1.0));
}

/// A stack let go short of putting it off goes back to its place.
fn spring(app: &mut Tern, shelf: Shelf, group: Group) {
	let Some(st) = stack_mut(app, shelf, group) else {
		return;
	};
	st.swipe.take();
	st.press = None;
	let root = st.root;
	app.ui.remove_class(root, "held");
	app.ui.style(root).clear(P::Transform).clear(P::Opacity);
}

/// The needs-you items and both surfaces for `state`.
pub fn state(app: &Tern) -> serde_json::Value {
	let now = app.ui.now;
	let items: Vec<serde_json::Value> = app
		.needs
		.model
		.items()
		.iter()
		.map(|i| {
			serde_json::json!({
				"pane": i.key.pane(),
				"failed": matches!(i.key, Key::Failed(..)),
				"type": i.group.key(),
				"title": i.title,
				"waited": (i.waited(now) / 1000.0).floor(),
				"later": i.later,
				"snoozed": i.snoozed.map(|until| ((until - now) / 1000.0).ceil()),
				"in_sight": i.in_sight,
				"answered": match i.answered {
					Some(crate::needs::Answered::Says(o, _)) => Some(o.label().into_owned()),
					_ => None,
				},
				"stage": i.on(Shelf::Stage),
			})
		})
		.collect();
	let focus = if focused_in(app, Shelf::Stage) {
		Some("stage")
	} else if focused_in(app, Shelf::Center) {
		Some("center")
	} else {
		None
	};
	serde_json::json!({
		"items": items,
		"focus": focus,
		"stage": surface_state(app, Shelf::Stage),
		"center": surface(app, Shelf::Center).mounted().then(|| surface_state(app, Shelf::Center)),
	})
}

/// Surface `shelf` for `state`: its stacks (type, folded, cards with their
/// panes, title, expanded, selected, armed), the selection and its row, the
/// stacks past the stage's room.
fn surface_state(app: &Tern, shelf: Shelf) -> serde_json::Value {
	let sf = surface(app, shelf);
	let now = app.ui.now;
	let stacks: Vec<serde_json::Value> = sf
		.shown
		.iter()
		.map(|st| {
			let cards: Vec<serde_json::Value> = st
				.cards
				.iter()
				.map(|c| {
					let front = c.front();
					serde_json::json!({
						"panes": c.keys.iter().map(|k| k.pane()).collect::<Vec<_>>(),
						"title": app.needs.model.item(front).map(|i| i.title.clone()),
						"expanded": sf.expanded == Some(front),
						"selected": sf.sel == Some(front),
						"armed": sf.cards.get(&front).is_some_and(|n| n.armed_at <= now),
					})
				})
				.collect();
			serde_json::json!({
				"type": st.group.key(),
				"folded": sf.folded(st),
				"unfolded": sf.unfolded.contains(&st.group),
				"cards": cards,
			})
		})
		.collect();
	serde_json::json!({
		"stacks": stacks,
		"selected": sf.sel.map(Key::pane),
		"row": sf.row,
		"overflow": sf.overflow,
	})
}

/// The `needs` world commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Op {
	/// Ages every needs-you item by this many seconds (headless clocks stand
	/// still).
	#[op("needs age {seconds}")]
	Age(u32),
	/// Puts the keys in the stage's needs-you stacks, as ⇧⌘I does.
	#[op("needs focus")]
	Focus,
}

impl Op {
	/// Runs it; `needs focus` fails when the stage shows no stack.
	pub fn run(self, app: &mut Tern) -> Result<(), String> {
		match self {
			Self::Age(seconds) => {
				app.needs.model.age(f64::from(seconds) * 1000.0);
				app.render();
			},
			Self::Focus => {
				if !focus(app) {
					return Err(tr!("stage.needs.none_on_stage").into_owned());
				}
			},
		}
		Ok(())
	}
}
