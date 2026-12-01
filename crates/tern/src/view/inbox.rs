//! The needs-attention inbox (⇧⌘I, palette "Show needs-attention
//! inbox"): a glass popover under a bell badge in the chrome listing what
//! panes did out of sight ([`crate::inbox`]) across every tab and session.
//!
//! The badge sits at the end of the `#tabbar` tools ([`badge`]); it
//! carries the count in
//! a pen-orange pip and toggles the popover. Rail's column draws it as a
//! row like New tab and Files above it: the bell, Inbox, the count and the
//! shortcut. Studio with vertical tabs, whose bar is the column's head row,
//! keeps a second badge at the column's foot ([`foot_badge`]) and shows that
//! one. The popover groups entries by
//! session (the current one first), one line each: kind icon · tab (and
//! pane) · detail, then a repeat count and, outside headless runs, how
//! long ago. ↑↓ (j/k) select, ↵ jumps to the pane (switching tab and
//! session; staying there clears its entries), ⌫ dismisses one, ⌘⌫ clears all,
//! Esc or input outside it closes it. Nothing is modal: the terminal keeps
//! running underneath and the popover follows the log while open.
//!
//! What calls for you arrives as a banner first ([`super::banners`]); the
//! badge counts an entry once its banner has landed in the bell ([`land`]),
//! and opening the popover puts every banner away.
//!
//! A pane counts as read once it has stayed in sight (focused, its window in
//! front) for [`READ_MS`] ([`sync_sight`]): tabs and sessions passed through
//! on the way elsewhere (⇧⌘], a session switch) keep their alerts and
//! entries.

use std::time::Duration;

use stencil_effects::glyph::DocumentGlyphEffects as _;
use stencil_i18n::tr;
use stencil_kit::{
	Kbd, Kbds, Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle,
	motion::{Frame, frames, timing},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, ScrollBlock, TimerId,
	anim::Fill,
	css::{Length, Property as P, TimingFunction},
	gfx::Rect,
	placement::{Overflow, Side, place_fixed},
	ui,
};
use stencil_window::grammar::Grammar;

use super::{Tern, banners, commands::Command, menus, palette, picker, stage, vtabs};
use crate::{
	inbox::{Entry, done_detail, exited_detail, line, phrase},
	session::{Alert, Session},
	settings::Layout,
};

/// Gap between the badge and the popover, and the popover and the window
/// edge (px).
const GAP: f32 = 6.0;
/// Least distance from the window edge (px).
const EDGE: f32 = 8.0;
/// How long the bell swings when a banner lands in it (ms).
const SWING_MS: f64 = 720.0;
/// How long the count pip bumps when a banner lands (ms).
const BUMP_MS: f64 = 360.0;
/// How long a pane stays in sight before what it did counts as read (ms).
const READ_MS: f64 = 1_000.0;

/// A mounted count badge.
#[derive(Clone, Copy, Debug, Default)]
struct Badge {
	/// The button.
	button: NodeId,
	/// The count pip (`[hidden]` while nothing needs attention).
	pip:    NodeId,
}

/// One entry as the popover and its banner ([`super::banners`]) show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
	/// The entry's sequence number.
	pub(super) seq:    u64,
	/// Its pane.
	pub(super) pane:   u64,
	/// What happened.
	pub(super) alert:  Alert,
	/// What the pane is called: the name you gave its tab when it is alone
	/// there, else its own label (never another pane's title through its
	/// tab's).
	pub(super) label:  String,
	/// One line of detail.
	pub(super) detail: String,
	/// Repeats since the pane was seen.
	pub(super) count:  u32,
	/// How long ago (live sessions only).
	pub(super) ago:    Option<String>,
	/// Its pane waits in a session's parked deck, out of every tab: the
	/// row says so and going there deals the pane out.
	pub(super) parked: bool,
}

impl Row {
	/// Entry `e` as shown; `None` once its pane is gone.
	pub(super) fn of(s: &Session, e: &Entry) -> Option<Self> {
		let own = s.pane(e.pane)?.label();
		let label = s
			.pane_tab(e.pane)
			.filter(|tab| tab.root.leaves().len() == 1)
			.and_then(|tab| tab.name.clone())
			.unwrap_or(own);
		Some(Self {
			seq: e.seq,
			pane: e.pane,
			alert: e.alert,
			label,
			detail: e.detail.clone(),
			count: e.count,
			parked: s.parked(e.pane),
			ago: e.at.map(|at| {
				stencil_time::ago(
					i64::try_from(at.elapsed().as_secs()).unwrap_or(i64::MAX),
					0,
					stencil_time::Format {
						max: stencil_time::Unit::Day,
						..stencil_time::Format::COMPACT
					},
				)
			}),
		})
	}

	/// The line beside the label and whether it is a machine string
	/// ([`crate::inbox::line`]).
	pub(super) fn line(&self) -> (String, bool) {
		line(self.alert, &self.label, &self.detail)
	}
}

/// One session's entries.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Group {
	/// The session's name.
	name:    String,
	/// It is the current session.
	current: bool,
	/// Its entries, newest first.
	rows:    Vec<Row>,
}

/// The mounted inbox and its state.
#[derive(Debug, Default)]
pub struct Inbox {
	/// The open popover.
	popover: Option<PopoverHandle>,
	/// The popover's content root.
	root:    NodeId,
	/// The entry count beside the title.
	count:   NodeId,
	/// Clear all.
	clear:   NodeId,
	/// The listbox.
	list:    NodeId,
	/// The tab bar badge.
	bar:     Option<Badge>,
	/// The vertical tab column's badge ([`foot_badge`]).
	foot:    Option<Badge>,
	/// Showing.
	open:    bool,
	/// The selected row (index into `rows`).
	sel:     usize,
	/// Row nodes in list order, with the entry's sequence number and pane.
	rows:    Vec<(NodeId, u64, u64)>,
	/// What the list last showed.
	shown:   Option<Vec<Group>>,
	/// The count the badges last showed.
	badged:  Option<usize>,
	/// The pane in sight and, until it has stayed [`READ_MS`], the timer
	/// that marks it read ([`sync_sight`]).
	sight:   Option<(u64, Option<TimerId>)>,
}

/// Mounts the tab bar's count badge into `parent` (before `before`, else
/// last).
pub fn badge(app: &mut Tern, parent: NodeId, before: Option<NodeId>) {
	let badge = build(app, parent);
	if before.is_some() {
		app.ui.insert_before(parent, badge.button, before);
	}
	app.inbox.bar = Some(badge);
}

/// Mounts the count badge at the foot of the vertical tab column
/// (`#sidebar`), which Studio shows in place of the tab bar's while its
/// tabs are vertical (`studio.css`).
pub fn foot_badge(app: &mut Tern, sidebar: NodeId) {
	let badge = build(app, sidebar);
	app.ui.add_class(badge.button, "tn-ib-foot");
	app.inbox.foot = Some(badge);
}

/// Builds a count badge as `parent`'s last child.
fn build(app: &mut Tern, parent: NodeId) -> Badge {
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<button class="icon-btn tb-row tn-ib-badge" aria-label={tr!("phone.inbox.inbox")} aria-haspopup="dialog"
			aria-expanded="false" title={Command::Inbox.title()}
			on:click={|app: &mut Tern, _| toggle(app)} on:pointerdown={bell_hold}>
			<i:bell/>
			<span class="lbl">{tr!("phone.inbox.inbox")}</span>
			<span ref=pip class="tn-ib-pip" aria-hidden="true" hidden/>
			<Kbds keys={&Command::Inbox.keys()}/>
		</button>
	);
	app.inbox.badged = None;
	Badge { button: r.root, pip: r.pip }
}

/// The tab bar's badge, once mounted (the update pill sits before it).
pub fn badge_button(app: &Tern) -> Option<NodeId> {
	app.inbox.bar.map(|badge| badge.button)
}

/// The badge the chrome shows: the column's foot in Studio with vertical
/// tabs (`studio.css`), else the tab bar's.
fn current(app: &Tern) -> Option<Badge> {
	let foot = super::shell::layout(app) == Some(Layout::Studio) && vtabs::vertical(app);
	app.inbox.foot.filter(|_| foot).or(app.inbox.bar)
}

/// The shown badge's bell, once mounted: banners fly into it and it swings
/// as they land ([`land`]), wherever the badge's label puts it.
pub(super) fn bell(app: &Tern) -> Option<NodeId> {
	current(app).and_then(|badge| app.ui.children(badge.button).first().copied())
}

/// A long press on the bell (the phone): the Attention sheet with Carly's
/// field focused.
fn bell_hold(app: &mut Tern, ev: &mut Event) {
	if ev.button == PointerButton::Secondary && super::phone::on(app) {
		ev.prevent();
		ev.stop();
		super::attention::hold(app);
	}
}

/// How many entries need you: the bell's count (what banners still announce
/// joins it once they land).
pub fn needs(app: &Tern) -> usize {
	app.session.inbox.len().saturating_sub(banners::held(app))
}

/// Whether the popover shows.
pub const fn is_open(app: &Tern) -> bool {
	app.inbox.open
}

/// Opens the popover, or closes it when open; on the phone, the Attention
/// sheet ([`super::attention`]).
pub fn toggle(app: &mut Tern) {
	if super::phone::on(app) {
		super::attention::toggle(app);
		return;
	}
	if app.inbox.open {
		close(app);
	} else {
		open(app);
	}
}

/// Opens the popover on the newest entry, under the badge of the current
/// layout, with the keyboard in the list. Input outside it and its badge
/// (whose click toggles it) closes it.
pub fn open(app: &mut Tern) {
	if super::phone::on(app) {
		super::attention::open(app, false);
		return;
	}
	if app.inbox.open {
		close(app);
	}
	menus::close(app);
	palette::close(app);
	if picker::is_open(app) {
		picker::cancel(app);
	}
	// The list shows what the banners announce.
	banners::stow(app);
	let badge = current(app).map(|badge| badge.button);
	let popover = Popover::new()
		.anchor(PopoverAnchor::Point(stencil_math::Vec2::ZERO))
		.dismiss(PopoverDismiss::Light { invoker: badge })
		.focus(PopoverFocus::Restore)
		.role("dialog", tr!("phone.inbox.needs_attention"))
		.on_close(closed)
		.open(&mut app.ui);
	let root = popover.root;
	let ui = &mut app.ui;
	ui.set_attr(root, "id", "inbox");
	ui.add_class(root, "tn-ib");
	ui.on(root, EventKind::KeyDown, keydown);
	let head = ui!(ui, root =>
		<div class="tn-ib-head">
			<span class="tn-ib-t">{tr!("phone.inbox.needs_attention")}</span>
			<span ref=count class="tn-ib-n"/>
			<span class="tn-ib-sp"/>
			<button ref=clear class="tn-ib-clear" title={tr!("phone.inbox.clear_all")}
				on:click={|app: &mut Tern, _| clear_all(app)}>{tr!("phone.inbox.clear_all_2")}</button>
		</div>
	);
	let list = ui!(ui, root =>
		<div class="tn-ib-list" role="listbox" aria-label={tr!("phone.inbox.needs_attention")} tabindex="0"/>
	)
	.root;
	ui!(ui, root =>
		<div class="tn-ib-foot">
			<span><Kbd key="↑"/><Kbd key="↓"/>{tr!("phone.inbox.select")}</span>
			<span><Kbd key="↵"/>{tr!("phone.inbox.go_to_pane")}</span>
			<span><Kbd key="⌫"/>{tr!("phone.inbox.dismiss")}</span>
			<span class="grow"><Kbd key="esc"/>{tr!("phone.inbox.close")}</span>
		</div>
	);
	stencil_kit::focus::contain(ui, root);
	app.inbox.popover = Some(popover);
	app.inbox.root = root;
	app.inbox.count = head.count;
	app.inbox.clear = head.clear;
	app.inbox.list = list;
	app.inbox.open = true;
	app.inbox.sel = 0;
	app.inbox.rows.clear();
	app.inbox.shown = None;
	sync(app);
	app.ui.focus(list);
}

/// Closes the popover and gives the keyboard back to what had it before.
pub fn close(app: &mut Tern) {
	if let Some(popover) = app.inbox.popover.take() {
		popover.close(&mut app.ui);
		closed(app);
	}
}

/// Updates the inbox after the popover is dismissed.
fn closed(app: &mut Tern) {
	app.inbox.popover = None;
	app.inbox.open = false;
	app.render();
}

/// Syncs the badge's count and, while open, the list and placement.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("inbox_sync").entered();
	sync_sight(app);
	// An entry a banner still announces joins the count when it lands.
	let count = needs(app);
	if app.inbox.badged != Some(count) {
		let grew = app.inbox.badged.is_some_and(|n| count > n);
		app.inbox.badged = Some(count);
		sync_badges(app, count, grew);
	}
	let open = app.inbox.open || super::attention::is_open(app);
	for badge in [app.inbox.bar, app.inbox.foot].into_iter().flatten() {
		app.ui.toggle_class(badge.button, "on", open);
		app.ui
			.set_attr(badge.button, "aria-expanded", if open { "true" } else { "false" });
	}
	if !app.inbox.open {
		return;
	}
	let groups = groups(&app.session);
	if app.inbox.shown.as_ref() != Some(&groups) {
		list(app, &groups);
		app.inbox.shown = Some(groups);
		place(app);
	}
}

/// Follows the pane in sight (focused, its window in front): one that came
/// into sight is read once it stays [`READ_MS`] on the document clock, so a
/// hop through it on the way elsewhere leaves its alert and entries be.
/// Renders and app frames call it, and the window as its focus changes.
pub(super) fn sync_sight(app: &mut Tern) {
	let now = in_sight(app);
	if app.inbox.sight.map(|(pane, _)| pane) == now {
		return;
	}
	if let Some((_, Some(timer))) = app.inbox.sight.take() {
		app.ui.cancel_timer(timer);
	}
	app.inbox.sight = now.map(|pane| {
		let timer = app.ui.after(READ_MS, move |app: &mut Tern| read(app, pane));
		(pane, Some(timer))
	});
}

/// The pane in sight: the focused one, while its window has focus (as the
/// window heard it, and as its document did: a headless one hears it there
/// alone). A summoned pane is not read by being in sight: put off, its
/// entries stay; answered, they go ([`super::summon`]).
fn in_sight(app: &Tern) -> Option<u64> {
	let s = &app.session;
	(s.window_focused && app.ui.window_focused())
		.then(|| s.focus_id())
		.flatten()
		.filter(|&id| !s.is_summoned(id))
}

/// Pane `pane` stayed in sight [`READ_MS`]: its alert and entries go.
fn read(app: &mut Tern, pane: u64) {
	if app.inbox.sight.map(|(p, _)| p) != Some(pane) {
		return;
	}
	if in_sight(app) == Some(pane) {
		if let Some(sight) = app.inbox.sight.as_mut() {
			sight.1 = None;
		}
		app.session.seen();
		app.render();
	} else {
		// Out of sight since, with no render to notice: the next one starts
		// the wait for whatever is in sight then.
		app.inbox.sight = None;
	}
}

/// What the `alert` world command records on the focused pane happened out
/// of sight: the wait for the pane in sight to be read ends unread.
fn settle_sight(app: &mut Tern) {
	if let Some((_, timer)) = app.inbox.sight.as_mut()
		&& let Some(timer) = timer.take()
	{
		app.ui.cancel_timer(timer);
	}
}

/// Shows `count` on both badges. The pip pops in when it appears because the
/// count `grew` (shown at once otherwise), then rolls its digits as the
/// count changes.
fn sync_badges(app: &mut Tern, count: usize, grew: bool) {
	let keys = Command::Inbox.shortcut();
	let (title, label) = match count {
		0 => (
			tr!("phone.inbox.nothing_needs_you_shortcut", keys = &keys),
			tr!("phone.inbox.inbox").into_owned(),
		),
		n => (
			tr!("phone.inbox.need_attention_shortcut", count = n, keys = &keys,),
			tr!("phone.inbox.inbox_attention", count = n),
		),
	};
	let text = if count > 99 {
		String::from("99+")
	} else {
		count.to_string()
	};
	for badge in [app.inbox.bar, app.inbox.foot].into_iter().flatten() {
		let ui = &mut app.ui;
		ui.toggle_class(badge.button, "has", count > 0);
		ui.set_attr(badge.button, "title", title.clone());
		ui.set_attr(badge.button, "aria-label", label.clone());
		let appears = ui.attr(badge.pip, "hidden").is_some();
		ui.set_attr(badge.pip, "hidden", count == 0);
		if count == 0 {
			ui.remove_class(badge.pip, "pop");
			continue;
		}
		ui.set_text(badge.pip, &text);
		if appears {
			ui.clear_glyph_effects(badge.pip);
			ui.toggle_class(badge.pip, "pop", grew);
		}
	}
}

/// Takes in what a banner announced as it lands in the bell
/// ([`super::banners`]): the count grows (its pip pops in, or rolls its
/// digits and bumps) and the bell swings.
pub(super) fn land(app: &mut Tern) {
	let shown = current(app).is_some_and(|b| app.ui.attr(b.pip, "hidden").is_none());
	sync(app);
	let Some(badge) = current(app) else {
		return;
	};
	let sway = TimingFunction::CubicBezier(0.37, 0.0, 0.63, 1.0);
	let tilt = |deg: f32| {
		Frame::new()
			.set(P::Transform, format!("rotate({deg}deg)"))
			.ease(sway)
	};
	if let Some(bell) = bell(app) {
		let keys = frames([0.0, 16.0, -13.0, 8.0, -4.0, 1.5, 0.0].map(tilt));
		app.ui
			.animate(bell, keys, timing(SWING_MS, TimingFunction::Linear, Fill::None));
	}
	// A pip appearing pops in by itself (`.pop`).
	if shown {
		let keys = frames([1.0, 1.32, 1.0].map(|s| {
			Frame::new()
				.set(P::Transform, format!("scale({s})"))
				.ease(sway)
		}));
		app.ui
			.animate(badge.pip, keys, timing(BUMP_MS, TimingFunction::Linear, Fill::None));
	}
}

/// How pressing an alert is, most first: what waits on you, what failed,
/// what finished, then bells.
const fn urgency(alert: Alert) -> u8 {
	match alert {
		Alert::Waiting => 0,
		Alert::Failed | Alert::Exited(_) => 1,
		Alert::Done(status) if status != 0 => 1,
		Alert::Done(_) | Alert::Finished => 2,
		Alert::Bell => 3,
	}
}

/// The entries grouped by session (a parked pane's with the session whose
/// deck holds it): the current one first, then the others in switcher
/// order; most pressing first within each, newest first among equals.
fn groups(s: &Session) -> Vec<Group> {
	let order =
		std::iter::once(s.space).chain(s.spaces.iter().map(|sp| sp.id).filter(|&id| id != s.space));
	let mut groups = Vec::new();
	for space in order {
		let mut rows: Vec<Row> = s
			.inbox
			.entries()
			.iter()
			.filter(|e| {
				s.pane_tab(e.pane)
					.map(|t| t.space)
					.or_else(|| s.parked_in(e.pane))
					== Some(space)
			})
			.filter_map(|e| Row::of(s, e))
			.collect();
		rows.sort_by_key(|row| urgency(row.alert));
		if rows.is_empty() {
			continue;
		}
		let name = s.space_of(space).map_or_default(|sp| sp.name.clone());
		groups.push(Group { name, current: space == s.space, rows });
	}
	groups
}

/// Fills `host` with a machine line (`cargo test · exit 1 · 12.3s`) part by
/// part: cut short, it gives way in its longest part (the command, a path:
/// `.give`) and keeps the facts beside it whole.
pub(super) fn machine_line(ui: &mut stencil_ui::Ui<Tern>, host: NodeId, line: &str) {
	ui.clear_children(host);
	let longest = line.split(" · ").map(str::len).max().unwrap_or(0);
	let mut gave = false;
	for (i, part) in line.split(" · ").enumerate() {
		let text = if i == 0 {
			part.to_owned()
		} else {
			format!(" · {part}")
		};
		let span = ui!(ui, host => <span>{text}</span>).root;
		if !gave && part.len() == longest {
			gave = true;
			ui.add_class(span, "give");
		}
	}
}

/// An alert's icon and tone class.
pub(super) const fn look(alert: Alert) -> (Icon, &'static str) {
	match alert {
		Alert::Bell => (Icon::Bell, "bell"),
		Alert::Done(0) => (Icon::Check, "done"),
		Alert::Done(_) => (Icon::Warn, "failed"),
		Alert::Exited(_) => (Icon::Stop, "failed"),
		Alert::Waiting => (Icon::Message, "waiting"),
		Alert::Finished => (Icon::Check, "done"),
		Alert::Failed => (Icon::Warn, "failed"),
	}
}

/// Rebuilds the list from `groups`, keeping the selected entry selected.
fn list(app: &mut Tern, groups: &[Group]) {
	let selected = app.inbox.rows.get(app.inbox.sel).map(|&(_, seq, _)| seq);
	let (root, list, count, clear) =
		(app.inbox.root, app.inbox.list, app.inbox.count, app.inbox.clear);
	let total: usize = groups.iter().map(|g| g.rows.len()).sum();
	let ui = &mut app.ui;
	ui.clear_children(list);
	ui.toggle_class(root, "empty", total == 0);
	// Rows stagger in when the popover opens, not on every change after;
	// the count shows at once then and rolls as entries come and go.
	let arrive = app.inbox.shown.is_none();
	ui.toggle_class(list, "arrive", arrive);
	ui.set_text(
		count,
		&if total > 0 {
			total.to_string()
		} else {
			String::new()
		},
	);
	if arrive {
		ui.clear_glyph_effects(count);
	}
	// Nothing to clear: no button, rather than a disabled one.
	ui.set_attr(clear, "hidden", total == 0);
	app.inbox.rows.clear();
	if total == 0 {
		Component::mount(
			stencil_kit::Empty::default()
				.kind(stencil_kit::EmptyKind::Presentation)
				.icon(Icon::Check)
				.title(tr!("phone.inbox.nothing_needs_you"))
				.body(tr!("phone.inbox.bells_long_commands_failed_exits_and_agents_waiting"))
				.skin(stencil_kit::EmptySkin {
					root: "tn-ib-empty",
					icon: "tn-ib-empty-ic",
					title: "tn-ib-empty-t",
					body: "tn-ib-empty-s",
					..Default::default()
				}),
			ui,
			list,
		);
		app.inbox.sel = 0;
		return;
	}
	let mut i = 0;
	for group in groups {
		let ui = &mut app.ui;
		let g = ui!(ui, list =>
			<div class="tn-ib-grp" role="group" aria-label={group.name.clone()}>
				<div class="tn-ib-gh" aria-hidden="true">
					<span class="nm">{group.name.clone()}</span>
					<span class="n">{group.rows.len().to_string()}</span>
				</div>
			</div>
		);
		ui.toggle_class(g.root, "cur", group.current);
		for row in &group.rows {
			let node = mount_row(app, g.root, row, i);
			app.inbox.rows.push((node, row.seq, row.pane));
			i += 1;
		}
	}
	app.inbox.sel = selected
		.and_then(|seq| app.inbox.rows.iter().position(|&(_, s, _)| s == seq))
		.unwrap_or(0)
		.min(app.inbox.rows.len().saturating_sub(1));
	select(app);
}

/// One entry row in `host`: icon · the pane's label · detail · count, age ·
/// dismiss. `index` staggers its arrival.
fn mount_row(app: &mut Tern, host: NodeId, row: &Row, index: usize) -> NodeId {
	let (icon, tone) = look(row.alert);
	let what = phrase(row.alert);
	let (detail, machine) = row.line();
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tn-ib-row" role="option" aria-selected="false">
			<span ref=ic class="tn-ib-ic" aria-hidden="true"/>
			<span class="tn-ib-lbl">{row.label.clone()}</span>
			<span ref=det class="tn-ib-det"/>
			<span ref=meta class="tn-ib-meta"/>
			<button ref=x class="tn-ib-x" tabindex="-1" aria-label={tr!("phone.inbox.dismiss_2")} title={tr!("phone.inbox.dismiss_3")}><i:x/></button>
		</div>
	);
	ui.add_class(r.ic, tone);
	Component::<Tern>::mount(icon, ui, r.ic);
	if machine {
		machine_line(ui, r.det, &detail);
	} else {
		ui.set_text(r.det, &detail);
	}
	ui.style(r.root).var("--i", index.min(12));
	if row.count > 1 {
		ui!(ui, r.meta => <span class="tn-ib-x-n" title={tr!("phone.inbox.repeat_hint")}>{tr!("phone.inbox.repeated", count = row.count)}</span>);
	}
	if row.parked {
		ui!(ui, r.meta => <span class="tn-ib-pk" title={tr!("phone.inbox.parked_hint")}><i:cards/>{tr!("phone.inbox.parked")}</span>);
	}
	if let Some(ago) = &row.ago {
		ui!(ui, r.meta => <span>{ago.clone()}</span>);
	}
	ui.set_attr(r.root, "id", format!("tn-inbox-row-{}", row.seq));
	ui.set_attr(
		r.root,
		"title",
		tr!("phone.inbox.item_title", what = what, label = &row.label, detail = &detail,),
	);
	let (root, seq) = (r.root, row.seq);
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, _| {
		if let Some(i) = app.inbox.rows.iter().position(|&(n, ..)| n == root)
			&& app.inbox.sel != i
		{
			app.inbox.sel = i;
			select(app);
		}
	});
	ui.on(root, EventKind::Click, move |app: &mut Tern, _| {
		if let Some(i) = app.inbox.rows.iter().position(|&(n, ..)| n == root) {
			jump(app, i);
		}
	});
	ui.on(r.x, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		dismiss(app, seq);
	});
	root
}

/// Marks the selected row and scrolls it into view.
fn select(app: &mut Tern) {
	let sel = app.inbox.sel;
	for (i, &(row, ..)) in app.inbox.rows.clone().iter().enumerate() {
		app.ui
			.set_attr(row, "aria-selected", if i == sel { "true" } else { "false" });
	}
	if let Some(&(row, seq, _)) = app.inbox.rows.get(sel) {
		app.ui
			.set_attr(app.inbox.list, "aria-activedescendant", format!("tn-inbox-row-{seq}"));
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
	} else {
		app.ui.remove_attr(app.inbox.list, "aria-activedescendant");
	}
}

/// Moves the selection `by` rows (negative: up), wrapping.
fn step(app: &mut Tern, by: isize) {
	let Some(n) = isize::try_from(app.inbox.rows.len())
		.ok()
		.filter(|&n| n > 0)
	else {
		return;
	};
	let at = isize::try_from(app.inbox.sel).unwrap_or(0);
	app.inbox.sel = usize::try_from((at + by).rem_euclid(n)).unwrap_or(0);
	select(app);
}

/// Goes to row `index`'s pane (switching tab and session; seeing it clears
/// its entries) and closes the popover.
fn jump(app: &mut Tern, index: usize) {
	let Some(&(_, _, pane)) = app.inbox.rows.get(index) else {
		return;
	};
	app.session.focus(pane);
	close(app);
	app.ui.blur();
	stage::focus_grid(app);
}

/// Dismisses entry `seq` without going there.
fn dismiss(app: &mut Tern, seq: u64) {
	app.session.dismiss_entry(seq);
	app.render();
	let list = app.inbox.list;
	app.ui.focus(list);
}

/// Clears every entry (Clear all); the popover stays on its empty state.
pub fn clear_all(app: &mut Tern) {
	app.session.clear_inbox();
	app.render();
	if app.inbox.open {
		let list = app.inbox.list;
		app.ui.focus(list);
	}
}

/// Goes to the selected entry's pane, as ↵ does; false when the popover
/// is closed or empty.
pub fn go(app: &mut Tern) -> bool {
	let sel = app.inbox.sel;
	if !app.inbox.open || sel >= app.inbox.rows.len() {
		return false;
	}
	jump(app, sel);
	true
}

/// The selected entry's sequence number while the popover is open.
pub fn selected(app: &Tern) -> Option<u64> {
	app.inbox
		.open
		.then(|| app.inbox.rows.get(app.inbox.sel).map(|&(_, seq, _)| seq))
		.flatten()
}

/// The popover's keys: ↑↓ (j/k, ⌃P/⌃N) select, Home/End, ↵ (space) go,
/// ⌫ dismiss, ⌘⌫ clear all, Esc close. Navigation only applies while the
/// list has focus (↵ on Clear all presses it).
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let m = ev.mods;
	if ev.target != app.inbox.list || m.alt || (m.primary && key != Key::Backspace) {
		return;
	}
	match key {
		Key::Down => step(app, 1),
		Key::Char('j') if !m.secondary => step(app, 1),
		Key::Char('n') if m.secondary => step(app, 1),
		Key::Up => step(app, -1),
		Key::Char('k') if !m.secondary => step(app, -1),
		Key::Char('p') if m.secondary => step(app, -1),
		Key::Home => {
			app.inbox.sel = 0;
			select(app);
		},
		Key::End => {
			app.inbox.sel = app.inbox.rows.len().saturating_sub(1);
			select(app);
		},
		Key::Enter | Key::Space => {
			let sel = app.inbox.sel;
			jump(app, sel);
		},
		Key::Backspace if m.primary => clear_all(app),
		Key::Backspace | Key::Delete => {
			if let Some(&(_, seq, _)) = app.inbox.rows.get(app.inbox.sel) {
				dismiss(app, seq);
			}
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Puts the popover under the shown badge, its right edge on the badge's, kept
/// inside the window (above the badge when it would run off the bottom;
/// the top-right corner when no badge shows); on the dock under the dock
/// layout, its right edge on the dock's.
fn place(app: &mut Tern) {
	let root = app.inbox.root;
	let bell = current(app)
		.map(|b| app.ui.rect(b.button))
		.filter(|r| r.w > 0.0 && r.h > 0.0);
	app.ui.style(root).clear(P::MaxHeight);
	// The popover follows the font size: its px are at its zoom (reading it
	// lays the popover out). Its size is the layout box's: its rect is
	// smaller while it grows from the bell (`tnIbIn`, `inbox.css`).
	let zoom = app.ui.zoom_of(root);
	let size = app.ui.box_size(root);
	let (vw, vh) = (app.ui.viewport.w, app.ui.viewport.h);
	let anchor = bell.map_or_else(
		|| Rect::new(vw - size.w - EDGE * 2.0, EDGE * 6.0 - GAP, 0.0, 0.0),
		|a| Rect::new(a.x + a.w - size.w, a.y, 0.0, a.h),
	);
	// The dock layout stands it on the dock, over the dock's far end
	// (`dock.rs` joins the two), where it rises out of the bell.
	let dock = super::dock::rect(app);
	let (anchor, gap, side) = match dock {
		Some(dock) => {
			let left = (dock.x + dock.w - size.w).max(EDGE);
			(Rect::new(left, dock.y, 0.0, dock.h), 0.0, Side::Above)
		},
		None => (anchor, GAP, Side::Below),
	};
	let placed =
		place_fixed(anchor, size, Rect::new(0.0, 0.0, vw, vh), gap, EDGE, side, Overflow::Flip);
	app.ui
		.style(root)
		.set(P::Left, zoom.local(placed.x))
		.set(P::Top, zoom.local(placed.y));
	if let (Some(_), Some(bell)) = (dock, bell) {
		let aim = super::dock::anchor(bell.x + bell.w * 0.5, placed.x, size.w);
		app.ui
			.style(root)
			.var("--dock-anchor", aim)
			.var("--dock-control-width", Length::Px(zoom.local(bell.w)));
	}
}

/// The `alert` world command: an entry on the focused pane, as if it happened
/// out of sight (headless scenarios have no clocks or real agents).
///
/// The details are what the inbox would show: a bell's (none or empty: the
/// pane's label), a finished command's line with its status and duration, the
/// waiting message.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Seed {
	/// Records a bell rung on the focused pane, with its detail.
	#[op("alert bell [{detail}]")]
	Bell(Option<String>),
	/// Records a command on the focused pane finishing with a status, after
	/// running that many seconds.
	#[op("alert done {status} {command} [{seconds}]")]
	Done {
		/// Its exit status.
		status:  i32,
		/// Its command line.
		command: String,
		/// How long it ran (s).
		seconds: Option<u64>,
	},
	/// Records the focused pane's program exiting with a status.
	#[op("alert exited {status}")]
	Exited(i32),
	/// Records the focused pane waiting for you, with its message.
	#[op("alert waiting {message}")]
	Waiting(String),
	/// Records the focused pane's program saying it finished, with its
	/// message (none: the pane's label).
	#[op("alert finished [{message}]")]
	Finished(Option<String>),
	/// Records the focused pane's program saying it failed, with its message
	/// (none: the pane's label).
	#[op("alert failed [{message}]")]
	Failed(Option<String>),
}

impl Seed {
	/// Records the entry on the focused pane, out of sight: staying on the
	/// pane does not read it ([`settle_sight`]).
	pub fn apply(&self, app: &mut Tern) -> Result<(), String> {
		sync_sight(app);
		settle_sight(app);
		let s = &mut app.session;
		let pane = s
			.focused()
			.ok_or_else(|| tr!("phone.inbox.no_pane_has_focus").into_owned())?;
		let (alert, detail) = match self {
			Self::Bell(detail) => (
				Alert::Bell,
				detail
					.clone()
					.filter(|d| !d.is_empty())
					.unwrap_or_else(|| pane.label()),
			),
			Self::Done { status, command, seconds } => {
				(Alert::Done(*status), done_detail(command, *status, seconds.map(Duration::from_secs)))
			},
			Self::Exited(status) => {
				(Alert::Exited(*status), exited_detail(*status, &s.place(pane).label))
			},
			Self::Waiting(message) => (Alert::Waiting, message.clone()),
			Self::Finished(message) => {
				(Alert::Finished, message.clone().unwrap_or_else(|| pane.label()))
			},
			Self::Failed(message) => (Alert::Failed, message.clone().unwrap_or_else(|| pane.label())),
		};
		let id = pane.id;
		s.record(id, alert, detail);
		Ok(())
	}
}

/// The `inbox` world command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Op {
	/// Opens the inbox.
	#[op("inbox")]
	Open,
	/// Goes to the inbox's selected entry.
	#[op("inbox go")]
	Go,
	/// Clears the inbox.
	#[op("inbox clear")]
	Clear,
	/// Closes the inbox.
	#[op("inbox close")]
	Close,
}

impl Op {
	/// Runs it; `inbox go` fails without an open popover and a selection.
	pub fn run(self, app: &mut Tern) -> Result<(), String> {
		match self {
			Self::Open => {
				if !app.inbox.open {
					open(app);
				}
			},
			Self::Go => {
				if !go(app) {
					return Err(tr!("phone.inbox.the_inbox_is_closed_or_empty").into_owned());
				}
			},
			Self::Clear => clear_all(app),
			Self::Close => close(app),
		}
		Ok(())
	}
}

/// The inbox for `state`: open, the selected entry, every entry (newest
/// first) with its session, and the banners announcing them.
pub fn state(app: &Tern) -> serde_json::Value {
	let s = &app.session;
	let entries: Vec<serde_json::Value> = s
		.inbox
		.entries()
		.iter()
		.map(|e| {
			let space = s.pane_tab(e.pane).map(|t| t.space);
			let (kind, status) = match e.alert {
				Alert::Bell => ("bell", None),
				Alert::Done(status) => ("done", Some(status)),
				Alert::Exited(status) => ("exited", Some(status)),
				Alert::Waiting => ("waiting", None),
				Alert::Finished => ("finished", None),
				Alert::Failed => ("failed", None),
			};
			serde_json::json!({
				"seq": e.seq,
				"pane": e.pane,
				"space": space,
				"session": space.and_then(|id| s.space_of(id)).map(|sp| sp.name.clone()),
				"kind": kind,
				"status": status,
				"detail": e.detail,
				"count": e.count,
			})
		})
		.collect();
	serde_json::json!({
		"open": app.inbox.open,
		"count": entries.len(),
		"selected": selected(app),
		"entries": entries,
		"banners": banners::state(app),
		"summoned": s.summoned(),
	})
}

#[cfg(all(test, native))]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::settings::{Settings, TabOrientation};

	fn app(layout: Layout, tabs: TabOrientation) -> Tern {
		let settings = Settings { layout, tabs, ..Settings::default() };
		Tern::new(Session::new(settings, PathBuf::from("/tmp"), true))
	}

	#[test]
	fn studio_with_vertical_tabs_keeps_the_bell_at_the_columns_foot() {
		let mut app = app(Layout::Studio, TabOrientation::Vertical);
		let foot = app.inbox.foot.expect("a foot badge");
		let bar = app.inbox.bar.expect("a bar badge");
		assert_eq!(app.ui.parent(foot.button), Some(app.regions.sidebar));
		assert_eq!(bell(&app), app.ui.children(foot.button).first().copied());
		assert_ne!(foot.button, bar.button);

		sync_badges(&mut app, 3, true);
		for badge in [foot, bar] {
			assert_eq!(app.ui.text_content(badge.pip), "3");
			assert!(app.ui.attr(badge.pip, "hidden").is_none());
			let label = app
				.ui
				.attr(badge.button, "aria-label")
				.and_then(|v| v.text());
			assert_eq!(label.as_deref(), Some("Inbox, 3 need attention"));
		}
	}

	#[test]
	fn other_chromes_keep_the_bell_in_the_tab_bar() {
		for (layout, tabs) in [
			(Layout::Studio, TabOrientation::Horizontal),
			(Layout::Rail, TabOrientation::Vertical),
			(Layout::Float, TabOrientation::Horizontal),
		] {
			let app = app(layout, tabs);
			let bar = app.inbox.bar.expect("a bar badge");
			assert!(
				app.ui
					.inclusive_ancestors(bar.button)
					.all(|n| n != app.regions.sidebar)
			);
			assert_eq!(
				bell(&app),
				app.ui.children(bar.button).first().copied(),
				"{layout:?} {tabs:?}"
			);
		}
	}
}
