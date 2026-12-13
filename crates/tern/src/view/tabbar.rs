//! The tabs of every layout, and the tab bar (see [`Layout`]).
//!
//! [`tab_rows`] is what a tab shows in the tab bar and the phone's drawer:
//! its Deck icon (`deck`; where tabs are text alone, one flat icon per
//! block before the title instead, the focused leaf's last), each icon
//! wearing its own pane's state ([`deck::Mark`]), title, the focused leaf's
//! directory, pane count, a gauge while the tab has resource limits
//! ([`limits_text`]), then the tab's shortcut where a layout shows it
//! and its color label ([`meta`], [`color`]); once ⌥ alone has stayed down
//! a moment, its number instead, the digit ⌥N
//! picks it by ([`number`], [`hold_numbers`]); the pointer resting on it
//! shows its card ([`super::tabcard`]), and its `title` says the same in
//! words ([`tooltip`]). While the pane its title names works, a glint
//! sweeps the title
//! (`.working`, [`Deck::working`]). One `#tabbar` serves
//! every layout (`vtabs` has the orientation rule; rail with vertical tabs
//! makes it the tab column's head): its tabs, a new-tab button and the pane
//! tools (Files, the splits, Find, the palette and Settings, pressed while
//! its window shows: [`sync_prefs`]), which `layouts.css` (studio:
//! `studio.css`, Settings alone) places and styles per layout (`html.lay-*`)
//! and hides where a layout leaves them out. Tabs take
//! dropped panes
//! (`panedrag::attach_tab`), the new-tab button takes one into a tab of its
//! own (`panedrag::attach_space`) and opens dropped files in new tabs
//! (`files::drag::attach_new_tab`), and tabs are dragged to new places
//! ([`tabdrag`]). Shift-clicks and ⌘-clicks (Ctrl on PCs) pick tabs
//! together (`.picked`), which closing closes together ([`pick`],
//! [`close_picked`]). The strip rebuilds only when what it shows changes.
//!
//! In the float layout the tab pill fades while you type into a grid
//! ([`typed`]) and returns when the pointer moves. In the dock layout the
//! strip is a capsule at the window's foot that stays up: its command field
//! (`.tb-cmd`, shown there alone) opens the palette, which rises from where
//! the dock stands, and the pane tools wait in a tray over it (`dock.css`).
//!
//! **Motion.** When tabs open, close or move, each tab that stays slides
//! from where it shows
//! (a dragged tab: where it was let go)
//! to its new place (FLIP on `transform`) and, where the active tab is a
//! floating fill (float, tiles, studio), the fill flows from the tab
//! that was active to the new one as a liquid `.tb-pill` ([`glide`]): its
//! leading end rides [`TAB_SPRING`] with the tabs (critically damped,
//! ~280 ms, no overshoot), its trailing end follows on the softer
//! [`TRAIL_SPRING`], so the fill stretches toward the new tab, necks and
//! parts on a long way, and draws back into one pill there, turning from
//! the old tab's fill into the new one's as its leading end goes (their
//! color labels crossfade; the tabs' own fill hides meanwhile,
//! `.tb-tabs.flying`), and each label it passes takes the open tab's ink
//! as its leading end covers it, frame for frame, the close button of the
//! tab it leaves and reaches with it ([`ink`]). A new tab's contents drift
//! in from the right as they fade in ([`ARRIVE_MS`]); a closed tab's last
//! frame fades out ([`LEAVE_MS`]) while its neighbors close the gap, and
//! the open tab's, closed with no tab after it, goes after its fill as that
//! flows to the tab taking over ([`carry`]). The strip gives a closed tab's
//! room up on the tabs' spring, never ahead of the fill. Another session's
//! tabs swap in sequence: the old fade out, a beat, the new fade in
//! ([`SWAP_OUT_MS`]). Selecting another tab glides the fill the same way
//! (`update_tabs`); a title or a status change snaps, and a fill on its way
//! goes on to where its tab now is ([`refit`]). The fill holds still
//! over the frame that shows the tab it glides to ([`hold_motion`]); a
//! press on a tab lets it set off before then ([`select`]).

use std::{collections::HashMap, sync::LazyLock};

use stencil_kit::{
	Kbd, Kbds,
	motion::{
		FlipMotion, FlipSpace, Frame, OUT, SAMPLE_HZ, Spring, flip_keyed, frames, px, spring_frames,
		timing, translate,
	},
};
use stencil_math::{DRect, DVec4, Vec2};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Key, Modifiers, NodeId, PointerButton, Retention,
	TimerId, Zoom,
	anim::{AnimId, Fill, KeyframeSpec},
	css::{Keyword, Length, Property, TimingFunction},
	gfx::Rect,
	ui,
};

use super::{
	Tern,
	commands::Command,
	deck::{self, Card, Deck},
	keymap, menus, palette, panedrag,
	tabdrag::{self, List},
	touch::{self, Haptic},
};
use crate::{limits::Limits, session::TabColor, settings::Layout};

/// The tabs' slides and the active fill's leading end: a critically damped
/// spring, ω ≈ 23 rad/s (stiffness ω², damping 2ω), τ ≈ 43 ms: 90 % in
/// ~170 ms, 98 % in 250 ms, no overshoot.
pub(super) const TAB_SPRING: (f64, f64) = (529.0, 46.0);
/// The active fill's trailing end ([`glide`]): critically damped and softer
/// than [`TAB_SPRING`] (ω = 17 rad/s: 90 % in ~230 ms), started
/// [`TRAIL_DELAY_MS`] late, so the fill stretches toward the new tab and
/// draws in after it, up to ~40 % of the way behind.
const TRAIL_SPRING: (f64, f64) = (289.0, 34.0);
/// How long the fill's trailing end holds before it follows (ms).
const TRAIL_DELAY_MS: f64 = 40.0;
/// How much the fill's trailing end narrows and flattens at full stretch
/// (fractions of its width and height): the tail. A drop that parts on a
/// long way stays under 60 % of a tab, so it never reads as a second
/// selected tab.
const TAIL: (f64, f64) = (0.45, 0.35);
/// The least smoothness of the fill's union while its ends are apart (px).
const SMOOTH_MIN: f64 = 6.0;
/// How far the fill's trailing end may fall behind its leading one: the
/// gap between them, in smoothnesses (past ½ the two drops would part, and
/// a distant switch would read as two selected tabs): it necks, never parts.
const REACH: f64 = 0.4;
/// How long a new tab's contents take to come in (ms; opaque at 60 %).
const ARRIVE_MS: f64 = 250.0;
/// How far right of its place a new tab's contents start (px).
const ARRIVE_DX: f64 = 12.0;
/// How long a closed tab's last frame takes to fade out (ms): gone before
/// the tabs after it slide over where it showed.
const LEAVE_MS: f64 = 80.0;
/// How long the open tab's label takes to fade out when it closes with no
/// tab after it (ms): nothing slides over it, so it goes with its fill
/// ([`carry`]).
const CARRY_MS: f64 = 200.0;
/// How far a carried label drifts: this much of the way its fill's
/// trailing end goes, which keeps it in the fill's tail.
const CARRY: f32 = 0.5;
/// Another session's tabs: the old contents fade out (ms), the strip rests
/// empty (ms), the new contents fade in (ms).
const SWAP_OUT_MS: f64 = 80.0;
/// See [`SWAP_OUT_MS`].
const SWAP_GAP_MS: f64 = 80.0;
/// See [`SWAP_OUT_MS`].
const SWAP_IN_MS: f64 = 160.0;

/// One tab, as the sidebar and the tab bar show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabRow {
	/// Its tab's id (stable across closes and moves, unlike `index`).
	pub id:     u64,
	/// Its index into [`Session::tabs`] (what selecting it passes).
	pub index:  usize,
	/// Title, without the session icon its focused leaf's icon wears
	/// ([`Deck::beside`]).
	pub title:  String,
	/// Its color label.
	pub color:  Option<TabColor>,
	/// Its resource limits (a gauge shows while it has any).
	pub limits: Limits,
	/// The focused leaf's directory, and the pane count when split.
	pub sub:    String,
	/// Pane count.
	pub panes:  usize,
	/// Active.
	pub on:     bool,
	/// Picked with other tabs ([`picked`]).
	pub picked: bool,
	/// Its Deck icon.
	pub deck:   Deck,
	/// Its title is a name ([`tab_name`]): its `title` heads its blocks with
	/// it ([`tooltip`]).
	pub named:  bool,
	/// Its blocks' labels ([`Session::tab_labels`]): its `title`'s lines.
	pub labels: Vec<String>,
	/// Where tabs are text alone ([`Layout::tab_icons`]): its blocks
	/// (leaves and `PiPs`) whose icons lead the title, the others in
	/// reading order, then the focused leaf the title names.
	pub faces:  Vec<Card>,
	/// How often another client changed it (each change flashes it).
	pub peer:   u32,
}

/// One mounted tab button and the parts [`fill`] changes in place.
#[derive(Clone, Copy, Debug)]
struct Item {
	/// `.tt`.
	root: NodeId,
	/// Its tab's id ([`TabRow::id`]).
	id:   u64,
	/// `.nm`, the title.
	nm:   NodeId,
	/// `.sub`, the second line.
	sub:  NodeId,
	/// `.mk`, the shortcut and the color label.
	mk:   NodeId,
	/// `.tn-lim`, the resource limits' gauge.
	lim:  NodeId,
	/// `.fc`, the blocks' icons ([`TabRow::faces`]).
	fc:   NodeId,
	/// Its Deck icon.
	dk:   Option<NodeId>,
}

/// The strip's motion under way: its animations, the gliding fill, closing
/// tabs and the timer that clears them.
#[derive(Debug, Default)]
struct Motion {
	/// Every animation it started.
	anims: Vec<AnimId>,
	/// `.tb-pill`, and `.tb-view` with closed tabs' last frames.
	nodes: Vec<NodeId>,
	/// `.tb-view`: the strip's view as tabs opened or closed, which closed
	/// tabs fade out in and the fill flows in ([`animate_tabs`]), and where
	/// it sits in the strip's content.
	view:  Option<(NodeId, Vec2)>,
	/// The fill flowing to the active tab ([`glide`]).
	flow:  Option<Flow>,
	/// The end.
	timer: Option<TimerId>,
}

/// Where the active fill sits: what [`glide`] flows it from and to.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
	/// The active tab ([`TabRow::id`]).
	tab:   u64,
	/// The active tab's box in the px of what the fill flows in: the strip's
	/// content ([`placed`]) or its view ([`seen`]).
	rect:  Rect,
	/// Its color label.
	color: Option<TabColor>,
}

/// The active fill on its way ([`glide`]): what [`refit`] reshapes when the
/// tab it flows to moves or resizes before it lands.
#[derive(Clone, Copy, Debug)]
struct Flow {
	/// `.tb-pill`.
	pill:  NodeId,
	/// Its liquid body's animation ([`liquid_frames`]).
	body:  AnimId,
	/// Its shape.
	shape: Pill,
	/// The box it flows from.
	from:  Rect,
	/// Where it flows to.
	to:    Spot,
}

/// Mounted tab bar refs.
#[derive(Default)]
pub struct Tabbar {
	/// `#tabbar`.
	bar:            NodeId,
	/// `.tb-in`, the strip (the float layout's pill).
	inner:          NodeId,
	/// `.tb-lead`, the host, peer and session buttons before the tabs.
	lead:           NodeId,
	/// `.tb-tabs`.
	tabs:           NodeId,
	/// The tools' Find button.
	find:           NodeId,
	/// The Find button is pressed: the find bar is open ([`sync_find`]).
	finding:        bool,
	/// The tools' Settings button.
	prefs:          NodeId,
	/// The Settings row rail draws in its column, where the tools hide
	/// (`.tb-set`).
	prefs_row:      NodeId,
	/// The Settings button is pressed: the settings window shows
	/// ([`sync_prefs`]).
	prefs_open:     bool,
	/// The tab buttons, in tab order.
	items:          Vec<Item>,
	/// Tabs last shown.
	shown:          Option<Vec<TabRow>>,
	/// `.tb-in.tn-typing` is set (float: the pill is hidden).
	typing:         bool,
	/// Where the pointer last moved to (viewport px): a move to the same
	/// place is no move ([`moved`]).
	pointer:        Option<Vec2>,
	/// The strip's motion under way.
	motion:         Option<Motion>,
	/// Tabs hide before the strip's start and past its end
	/// (`.tb-tabs.more-start`, `.more-end`; [`follow`]).
	more:           [bool; 2],
	/// ⌥'s tab numbers ([`hold_numbers`]).
	nums:           Numbers,
	/// The tabs picked together by Shift- and ⌘-clicks (Ctrl on PCs), by
	/// id, as last picked ([`picked`] says which still hold).
	picked:         Vec<u64>,
	/// The New tab button's block strip.
	pub(super) add: super::addstrip::AddStrip,
	/// The active tab should be scrolled into view once laid out ([`follow`]).
	reveal:         bool,
	/// The strip paints inline, not into a fragment of its own ([`retain`]).
	inline:         bool,
	/// `.tb-cmd`, the dock layout's command field.
	cmd:            NodeId,
}

/// Space `space`'s tabs' rows, in tab order (the tab bar shows the current
/// space's, the phone's drawer every session's); a plugin's
/// `tern.chrome.tab_title` titles them where it gives one.
pub fn tab_rows(app: &Tern, space: u64) -> Vec<TabRow> {
	let (s, plugins) = (&app.session, &app.plugins);
	let layout = super::shell::layout(app);
	let picked = picked(app);
	s.space_tabs(space)
		.into_iter()
		.map(|i| {
			let t = &s.tabs[i];
			let panes = t.root.leaves().len();
			let lead = t.focused_leaf();
			let cwd = s.pane(lead).map_or_default(|p| s.place(p).label);
			let name = tab_name(s, plugins, t);
			let named = name.is_some();
			let title = name.unwrap_or_else(|| {
				if layout == Some(Layout::Studio) {
					s.tab_caption(t)
				} else {
					s.tab_title(t)
				}
			});
			let deck = Deck::of(s, t);
			// The phone's drawer lists tabs by their Deck icons too.
			let faces = if layout.is_none_or(Layout::tab_icons) {
				Vec::new()
			} else {
				t.blocks()
					.into_iter()
					.filter(|&id| id != lead)
					.chain([lead])
					.filter_map(|id| s.pane(id))
					.map(|p| Card::of(s, p))
					.collect()
			};
			TabRow {
				id: t.id,
				index: i,
				title: deck.beside(title),
				color: t.color,
				limits: t.limits,
				// Where the tab lists show a second line (rail, side lists), it
				// leads with what the tab's icons say in words: the state a
				// glyph's tint and badge alone would leave to guess.
				sub: {
					let place = if panes > 1 {
						stencil_i18n::tr!("core.tabbar.panes", cwd = cwd.as_str(), count = panes)
					} else {
						cwd
					};
					match deck.mark().filter(|_| layout.is_some()) {
						Some(mark) => format!("{} · {place}", mark.sentence()),
						None => place,
					}
				},
				panes,
				on: i == s.nav.active,
				picked: picked.contains(&t.id),
				deck,
				named,
				labels: s.tab_labels(t),
				faces,
				peer: s.peer_changes(t.id),
			}
		})
		.collect()
}

/// Tab `t`'s name: a plugin's title (`tern.chrome.tab_title`), else the
/// name it was given; `None` while its focused pane names it. The tab lists
/// and its card ([`super::tabcard`]) head its blocks with it.
pub fn tab_name(
	s: &crate::session::Session,
	plugins: &crate::plugins::Window,
	t: &crate::session::Tab,
) -> Option<String> {
	plugins
		.formatters()
		.tab
		.then(|| plugins.tab_title(&crate::plugins::TabInput::of(s, t)))
		.flatten()
		.or_else(|| t.name.clone())
}

/// The tab buttons by tab id (orientation switches animate them).
pub fn tab_nodes(app: &Tern) -> Vec<(u64, NodeId)> {
	let s = &app.session;
	let rows = app.tabbar.shown.as_deref().unwrap_or_default();
	rows
		.iter()
		.zip(&app.tabbar.items)
		.filter(|(row, _)| s.tabs.iter().any(|t| t.id == row.id))
		.map(|(row, item)| (row.id, item.root))
		.collect()
}

/// The tab buttons' container.
pub const fn tabs_host(app: &Tern) -> NodeId {
	app.tabbar.tabs
}

/// `.tb-lead`, the host, peer and session buttons' box before the tabs
/// ([`super::sessions`], [`super::hosts`]). Under tiles it moves the tabs
/// clear of the Files pane ([`super::files`] gives it the pane's room).
pub const fn lead(app: &Tern) -> NodeId {
	app.tabbar.lead
}

/// `.tb-cmd`, the dock layout's command field ([`super::dock`]).
pub const fn command_field(app: &Tern) -> NodeId {
	app.tabbar.cmd
}

/// `.tb-in`, the strip the bell ends while the bar holds it (the phone's top
/// bar takes it meanwhile, [`super::phone`]).
pub const fn strip(app: &Tern) -> NodeId {
	app.tabbar.inner
}

/// The active tab's title as its tab shows it, once the tabs synced.
pub fn active_title(app: &Tern) -> Option<String> {
	app.tabbar
		.shown
		.as_ref()?
		.iter()
		.find(|r| r.on)
		.map(|r| r.title.clone())
}

/// Tab `index`'s shortcut (the keymap's: `⌘1` … `⌘9`, `Ctrl+Shift+1` …
/// `Ctrl+Shift+0` on PCs; none past that).
pub fn hint(index: usize) -> String {
	keymap::shown_label(&keymap::Action::Tab(index))
}

/// A tab's `title` in the tab bar and the vertical list.
///
/// What its card shows, in words for assistive technology (the card keeps
/// its tooltip silent, [`super::tabcard`]): its `name`, when it has one,
/// heading its blocks' `labels` ([`TabRow::labels`]), one per line, its
/// shortcut `keys` ending the first line.
pub fn tooltip(
	name: Option<&str>,
	keys: &str,
	labels: &[String],
	state: Option<deck::Mark>,
) -> String {
	let mut lines = name.into_iter().chain(labels.iter().map(String::as_str));
	let mut out = String::from(lines.next().unwrap_or_default());
	if !keys.is_empty() {
		out.push_str("  ");
		out.push_str(keys);
	}
	for line in lines {
		out.push('\n');
		out.push_str(line);
	}
	if let Some(mark) = state {
		out.push('\n');
		out.push_str(&mark.sentence());
	}
	out
}

/// Mounts the number badge of the current session's `nth` tab into `tab` before
/// `before` (appended without one).
///
/// A kit keycap with the digit ⌥N picks it by (`1`…`9`; none past nine), shown
/// while the tab lists show their numbers ([`hold_numbers`]).
pub fn number(ui: &mut stencil_ui::Ui<Tern>, tab: NodeId, before: Option<NodeId>, nth: usize) {
	if nth >= 9 {
		return;
	}
	let cap = Kbd::default().key((nth + 1).to_string()).mount(ui, tab);
	ui.add_class(cap, "tn-num");
	ui.set_attr(cap, "aria-hidden", "true");
	ui.insert_before(tab, cap, before);
}

/// How long ⌥ stays down alone before the tabs show their numbers (ms): the
/// rest of a chord begun with it (⌃⌥⇧, ⌥⌫, ⌥←) comes well within it, so
/// chords never flash them.
const NUMBERS_MS: f64 = 500.0;

/// Where ⌥'s tab numbers stand ([`hold_numbers`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Numbers {
	#[default]
	Hidden,
	/// ⌥ is down alone: they show when the timer fires, [`NUMBERS_MS`] after
	/// it went down.
	Held(TimerId),
	Shown,
}

/// Whether the tab lists show their numbers ([`hold_numbers`]).
pub const fn numbers(app: &Tern) -> bool {
	matches!(app.tabbar.nums, Numbers::Shown)
}

/// Whether ⌥ alone is held for the tabs' numbers: they show, or will once
/// it has stayed down for [`NUMBERS_MS`].
pub const fn numbers_held(app: &Tern) -> bool {
	!matches!(app.tabbar.nums, Numbers::Hidden)
}

/// Follows whether ⌥ alone is held (`keys::numbers`): the tabs show their
/// numbers once it has stayed down for [`NUMBERS_MS`], and hide them (or
/// never show them) as it ends.
pub fn hold_numbers(app: &mut Tern, held: bool) {
	match (held, app.tabbar.nums) {
		(true, Numbers::Hidden) => {
			let timer = app
				.ui
				.after(NUMBERS_MS, |app: &mut Tern| show_numbers(app, true));
			app.tabbar.nums = Numbers::Held(timer);
		},
		(false, Numbers::Held(timer)) => {
			app.ui.cancel_timer(timer);
			app.tabbar.nums = Numbers::Hidden;
		},
		(false, Numbers::Shown) => show_numbers(app, false),
		_ => {},
	}
}

/// Shows or hides the tabs' numbers: `.tn-nums` on each tab list's host —
/// the tab bar's tabs and `#sidebar` (the vertical list) — so only those
/// lists restyle. An auto-hidden tab column comes out with them.
fn show_numbers(app: &mut Tern, on: bool) {
	app.tabbar.nums = if on { Numbers::Shown } else { Numbers::Hidden };
	for host in [app.tabbar.tabs, app.regions.sidebar] {
		app.ui.toggle_class(host, "tn-nums", on);
	}
	super::sidebar::sync(app);
}

/// `#tabbar`.
pub const fn bar(app: &Tern) -> NodeId {
	app.tabbar.bar
}

/// Fills a tab's trailing meta with its shortcut `hint`. The states of its
/// panes are on their icons ([`deck::Mark`]); its color label's dot ends
/// the row, after the meta ([`color`]).
///
/// `host` shows the hint as `.keys`: the side lists (`tabs.css`,
/// `layouts.css` rail) show it only while it fits beside the title, which
/// never gives way to it.
pub fn meta(ui: &mut stencil_ui::Ui<Tern>, host: NodeId, hint: &str) {
	ui.clear_children(host);
	ui.toggle_class(host, "keys", !hint.is_empty());
	if !hint.is_empty() {
		ui!(ui, host => <span class="hint">{hint.to_owned()}</span>);
	}
}

/// Memory of `mib` MiB as the tab menu and tooltips show it: `8 GB` for
/// whole GiB, else `512 MB`.
pub fn memory_text(mib: u32) -> String {
	if mib.is_multiple_of(1024) {
		stencil_i18n::tr!("core.tabbar.value1_gb", value1 = stencil_i18n::Arg::display(&(mib / 1024)))
	} else {
		stencil_i18n::tr!("core.tabbar.mib_mb", mib = mib)
	}
}

/// What `limits` hold a tab to (`4 vCPU · 8 GB`); `None` without any.
pub fn limits_text(limits: &Limits) -> Option<String> {
	let cpus = limits
		.cpus
		.map(|n| stencil_i18n::tr!("core.tabbar.n_vcpu", n = stencil_i18n::Arg::display(&n)));
	let memory = limits.memory_mib.map(|m| memory_text(m.get()));
	match (cpus, memory) {
		(Some(c), Some(m)) => Some(format!("{c} · {m}")),
		(one, other) => one.or(other),
	}
}

/// What a tab row's accessible name adds for its [`limits_text`]
/// (`, limited to 4 vCPU`); nothing without limits.
pub fn spoken_limits(limited: Option<&str>) -> String {
	limited.map_or_default(|l| stencil_i18n::tr!("core.tabbar.limited_to_l", l = l))
}

/// Mounts the gauge a limited tab row shows (`.tn-lim`, titled with its
/// [`limits_text`] `limited`) in `row`, before `before`: the vertical
/// list's rows, which are built afresh.
pub fn limits_gauge(ui: &mut stencil_ui::Ui<Tern>, row: NodeId, before: NodeId, limited: &str) {
	let title = gauge_title(limited);
	let gauge =
		ui!(ui, row => <span class="tn-lim" aria-hidden="true" title={title}><i:gauge/></span>).root;
	ui.insert_before(row, gauge, Some(before));
}

/// A limited tab's gauge's tooltip.
fn gauge_title(limited: &str) -> String {
	stencil_i18n::tr!("core.tabbar.limited_to_limited", limited = limited)
}

/// Ends tab row `row` with its close button (`.tn-tx`).
///
/// `row` is a strip's tab button or a vertical list's row. The button shows
/// on hover, on the active tab and with focus inside; a click closes tab `id`
/// as Close tab would, locks and the close confirmation included
/// ([`close_tab`]). It is no Tab stop of its own: the keys close tabs.
pub fn close_button(ui: &mut stencil_ui::Ui<Tern>, row: NodeId, id: u64) {
	ui!(ui, row =>
		<button class="tn-tx" tabindex="-1" title={stencil_i18n::tr!("core.tabbar.close_tab")} aria-label={stencil_i18n::tr!("core.tabbar.close_tab")}
			on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
			on:click={move |app: &mut Tern, ev| { ev.stop(); close_tab(app, id); }}><i:x/></button>
	);
}

/// Labels tab node `root` with `color` (`data-tc`, which tints the `.tn-tc`
/// dot ending its row and, where the active tab is a floating fill, the
/// fill), or clears it.
pub fn color(ui: &mut stencil_ui::Ui<Tern>, root: NodeId, color: Option<TabColor>) {
	match color {
		Some(c) => ui.set_attr(root, "data-tc", c.key()),
		None => ui.remove_attr(root, "data-tc"),
	}
}

/// A press on tab `index`: the middle button closes it; any other
/// activates it, and the secondary button then opens its menu.
///
/// A primary press with Shift or ⌘ (Ctrl on PCs) picks it with other tabs
/// instead ([`pick`]); a plain one drops the picked tabs, a secondary one
/// keeps them while it is among them (its menu closes them all).
///
/// A single press [`Session::holds_press`] (another session's tab, set to
/// stay) only flashes the tab (its menu would be the current tab's); a
/// double click switches.
///
/// [`Session::holds_press`]: crate::session::Session::holds_press
pub fn tab_press(app: &mut Tern, index: usize, ev: &mut Event) {
	if ev.button == PointerButton::Auxiliary {
		ev.prevent();
		ev.stop();
		if let Some(id) = app.session.tabs.get(index).map(|t| t.id) {
			super::guard::close(app, super::guard::Target::Tab(id));
		}
		return;
	}
	if ev.clicks < 2 && app.session.holds_press(index) {
		flash(app, ev.current);
		return;
	}
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if !secondary && pick(app, index, ev.mods) {
		return;
	}
	let id = app.session.tabs.get(index).map(|t| t.id);
	if !(secondary && id.is_some_and(|id| picked(app).contains(&id))) {
		app.tabbar.picked.clear();
	}
	select(app, index);
	if secondary {
		// The document's press handler would close the menu as a press
		// outside it.
		ev.stop();
		touch::haptic(app, Haptic::Medium);
		menus::tab_menu(app, None, ev.x, ev.y);
	}
}

/// Selects tab `index` for a press on it (the strip, the tab list) or a
/// drag resting on it ([`super::panedrag`]): the stage shows it once the
/// fill is on its way ([`super::stage::lag`]).
pub(super) fn select(app: &mut Tern, index: usize) {
	app.session.select_tab(index);
	super::stage::lag(app);
	app.render();
}

/// A click on tab `index` in the strip: with Shift or ⌘ (Ctrl on PCs) it
/// picks the tab with others ([`pick`]), else it selects the tab alone. A
/// Mac's ⌃-click opened the tab's menu on the press ([`tab_press`]) and
/// keeps what that picked.
fn click(app: &mut Tern, index: usize, ev: &Event) {
	if !(cfg!(target_os = "macos") && ev.mods.secondary) {
		if pick(app, index, ev.mods) {
			return;
		}
		app.tabbar.picked.clear();
	}
	select(app, index);
}

/// Picks tab `index` with other tabs of the current session for a click
/// held with `mods`: Shift picks every tab from the active one to it, ⌘
/// (Ctrl on PCs) adds it or takes it out; the active tab stays among them
/// (taking it out activates the last one picked). False when `mods` hold
/// neither or the tab is another session's: the click selects it as usual.
fn pick(app: &mut Tern, index: usize, mods: Modifiers) -> bool {
	let toggle = if cfg!(target_os = "macos") {
		mods.primary
	} else {
		mods.secondary
	};
	if !(mods.shift || toggle) {
		return false;
	}
	let s = &app.session;
	let order: Vec<u64> = s
		.space_tabs(s.space)
		.into_iter()
		.map(|i| s.tabs[i].id)
		.collect();
	let (Some(id), Some(active)) = (s.tabs.get(index).map(|t| t.id), s.tab().map(|t| t.id)) else {
		return false;
	};
	let (Some(to), Some(from)) =
		(order.iter().position(|&t| t == id), order.iter().position(|&t| t == active))
	else {
		return false;
	};
	if mods.shift {
		app.tabbar.picked = order[from.min(to)..=from.max(to)].to_vec();
		app.render();
		return true;
	}
	let mut ids = picked(app);
	if ids.is_empty() {
		ids.push(active);
	}
	match ids.iter().position(|&t| t == id) {
		Some(at) => {
			ids.remove(at);
		},
		None => ids.push(id),
	}
	let next = ids
		.last()
		.copied()
		.filter(|_| id == active)
		.and_then(|next| app.session.tab_index(next));
	app.tabbar.picked = ids;
	match next {
		Some(index) => select(app, index),
		None => app.render(),
	}
	true
}

/// The tabs picked together ([`pick`]), by id: the current session's that
/// are still open, while the active tab and at least one more are among
/// them; else none.
pub fn picked(app: &Tern) -> Vec<u64> {
	let s = &app.session;
	let ids: Vec<u64> = app
		.tabbar
		.picked
		.iter()
		.copied()
		.filter(|&id| s.tabs.iter().any(|t| t.id == id && t.space == s.space))
		.collect();
	let held = ids.len() > 1 && s.tab().is_some_and(|t| ids.contains(&t.id));
	if held { ids } else { Vec::new() }
}

/// Closes the picked tabs ([`picked`]) one by one, each as closing it alone
/// would ([`super::guard::close`]: asking first where that asks); a locked
/// session refuses once for all. False when no tabs are picked.
pub fn close_picked(app: &mut Tern) -> bool {
	let ids = picked(app);
	if ids.is_empty() {
		return false;
	}
	app.tabbar.picked.clear();
	// Their highlight goes even while each asks first.
	app.render();
	for id in ids {
		if super::guard::close(app, super::guard::Target::Tab(id)) == super::guard::Closing::Refused {
			break;
		}
	}
	true
}

/// Closes tab `id` (its close button): with the tabs picked with it while
/// it is among them ([`close_picked`]), else alone.
pub fn close_tab(app: &mut Tern, id: u64) {
	if !(picked(app).contains(&id) && close_picked(app)) {
		super::guard::close(app, super::guard::Target::Tab(id));
	}
}

/// How long a held press's flash fades (ms).
const FLASH_MS: f64 = 600.0;

/// Tints tab element `node` with the accent and fades it back: the press
/// on it was seen and kept the current session.
fn flash(app: &mut Tern, node: NodeId) {
	let keys = frames([
		Frame::new().set(Property::BackgroundColor, "rgb(from var(--accent) r g b/24%)"),
		Frame::new().set(Property::BackgroundColor, "rgb(from var(--accent) r g b/0%)"),
	]);
	app.ui
		.animate(node, keys, timing(FLASH_MS, OUT, Fill::None));
}

/// Where popovers about the active tab open: the active tab, in the
/// vertical list while it shows.
pub fn anchor(app: &Tern) -> NodeId {
	let s = &app.session;
	if super::vtabs::vertical(app)
		&& let Some(row) = s.tab().and_then(|t| super::vtabs::row(app, t.id))
	{
		return row;
	}
	s.space_tabs(s.space)
		.iter()
		.position(|&i| i == s.nav.active)
		.and_then(|at| app.tabbar.items.get(at).map(|item| item.root))
		.unwrap_or(app.tabbar.tabs)
}

/// The shortest top bar (window px): a standard macOS title bar, so the
/// traffic lights fit at the smallest font (`--tn-bar` in `layouts.css`).
const MIN_TITLEBAR: f64 = 28.0;

/// The height the platform centers the traffic lights in (window px).
///
/// Each layout's top bar (the rail: above its first tab) at the frame's
/// zoom `zoom` ([`super::zoom::factor`]), at least [`MIN_TITLEBAR`].
pub fn titlebar_height(layout: Layout, zoom: f32) -> f64 {
	let px = match layout {
		Layout::Rail => 48.0,
		Layout::Float => 44.0,
		Layout::Tiles => 40.0,
		Layout::Studio => 38.0,
		// No bar up there: a title bar's strip for the window's controls.
		Layout::Dock => 28.0,
	};
	(px * f64::from(zoom)).max(MIN_TITLEBAR)
}

/// Mounts the tab bar (hidden until a layout shows it).
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	let files = super::files::is_open(app);
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<nav id="tabbar" aria-label={stencil_i18n::tr!("core.tabbar.tabs")}>
			<div ref=inner class="tb-in">
				<div ref=lead class="tb-lead"/>
				<div ref=tabs class="tb-tabs"/>
				<button ref=add class="icon-btn tb-row tb-add" title={Command::NewTab.title()} aria-label={stencil_i18n::tr!("core.tabbar.new_tab")}
					on:click={super::addstrip::click}>
					<i:plus ref=add_icon/><span class="lbl">{stencil_i18n::tr!("core.tabbar.new_tab")}</span><Kbds keys={&Command::NewTab.keys()}/>
				</button>
				<div ref=blocks class="tb-blocks" role="toolbar" aria-label={stencil_i18n::tr!("core.tabbar.new_tab_with")}/>
				<button class="icon-btn tb-row tb-files tn-files-t" title={super::files::toggle_title(files)} aria-label={stencil_i18n::tr!("core.tabbar.files")}
					aria-pressed={if files { "true" } else { "false" }}
					on:click={|app: &mut Tern, _| Command::Files.run(app)}>
					<i:files/><span class="lbl">{stencil_i18n::tr!("core.tabbar.files")}</span><Kbds keys={&Command::Files.keys()}/>
				</button>
				<button ref=prefs_row class="icon-btn tb-row tb-set" title={Command::Preferences.title()}
					aria-label={stencil_i18n::tr!("core.tabbar.settings")} aria-pressed="false" on:click={toggle_prefs}>
					<i:gear/><span class="lbl">{stencil_i18n::tr!("core.tabbar.settings")}</span><Kbds keys={&Command::Preferences.keys()}/>
				</button>
				<span class="tb-sp"/>
				<button ref=cmd class="tb-cmd" aria-label={stencil_i18n::tr!("core.tabbar.run_a_command")}
					on:click={|app: &mut Tern, _| palette::open(app)}>
					<i:search/><span class="lbl">{stencil_i18n::tr!("core.tabbar.run_a_command")}</span>
					<Kbds keys={&keymap::shown_caps(&keymap::Action::Palette)}/>
				</button>
				<div class="tb-tools" role="group" aria-label={stencil_i18n::tr!("core.tabbar.blocks")}>
					<button class="icon-btn tn-files-t" title={super::files::toggle_title(files)} aria-label={stencil_i18n::tr!("core.tabbar.files")}
						aria-pressed={if files { "true" } else { "false" }}
						on:click={|app: &mut Tern, _| Command::Files.run(app)}><i:files/></button>
					<button class="icon-btn" title={Command::SplitRight.title()} aria-label={stencil_i18n::tr!("core.tabbar.split_right")}
						on:click={|app: &mut Tern, _| Command::SplitRight.run(app)}><i:split/></button>
					<button class="icon-btn" title={Command::SplitDown.title()} aria-label={stencil_i18n::tr!("core.tabbar.split_down")}
						on:click={|app: &mut Tern, _| Command::SplitDown.run(app)}><i:split-down/></button>
					<button ref=find class="icon-btn" title={Command::Find.title()} aria-label={stencil_i18n::tr!("core.tabbar.find")}
						aria-pressed="false"
						on:click={|app: &mut Tern, _| Command::Find.run(app)}><i:search/></button>
					<button class="icon-btn tb-cmdk"
						title={stencil_i18n::tr!("core.tabbar.run_a_command_value1", value1 = stencil_i18n::Arg::display(&(keymap::shown_label(&keymap::Action::Palette))))}
						aria-label={stencil_i18n::tr!("core.tabbar.run_a_command")}
						on:click={|app: &mut Tern, _| palette::open(app)}><i:slash/></button>
					<button ref=prefs class="icon-btn tb-prefs" title={Command::Preferences.title()}
						aria-label={stencil_i18n::tr!("core.tabbar.settings")} aria-pressed="false" on:click={toggle_prefs}><i:gear/></button>
				</div>
			</div>
		</nav>
	);
	// The strip paints into a retained fragment: a change in it records it
	// alone, and the window's own scene stays a few references. The strip,
	// not the bar: float's strip filters its backdrop, which a root draws in
	// the scene around it. The dock layout takes it off again ([`retain`]).
	ui.set_retention(r.inner, Retention::FRAGMENT);
	// Tiles move the tabs clear of the Files pane by the room the lead's
	// width leaves (`--tb-lead-w`, files.css).
	ui.observe_size(r.lead, |app: &mut Tern, lead, size| {
		app.ui.style(lead).var("--tb-lead-w", Length::Px(size.w));
	});
	super::sidebar::mount_rail_grip(ui, r.root);
	let add = super::addstrip::mount(ui, r.add, r.add_icon, r.blocks);
	panedrag::attach_space(ui, r.add, None);
	super::files::drag::attach_new_tab(ui, r.add);
	tabdrag::attach(ui, r.tabs, List::Bar);
	// One Tab stop (the active tab); ← → Home End move to another, ⏎ / Space
	// select it (`strip_key`).
	stencil_kit::Tabs::<Tern>::attach_manual(ui, r.tabs, &stencil_i18n::tr!("core.tabbar.tabs"));
	ui.on(r.tabs, EventKind::KeyDown, strip_key);
	ui.on(r.tabs, EventKind::Wheel, sideways);
	// Settings' click-away scrim ends at the stage. A press on the dock is
	// outside the sheet too, except on the gear whose own click toggles it.
	ui.on_capture(r.root, EventKind::PointerDown, |app: &mut Tern, ev: &mut Event| {
		if super::prefs::is_open(app)
			&& super::shell::layout(app) == Some(Layout::Dock)
			&& app.ui.closest(ev.target, ".tb-prefs, .tb-set").is_none()
		{
			super::prefs::close(app);
		}
	});
	ui.on(body, EventKind::PointerMove, moved);
	// The find bar opens without a render (⌘F): its field taking the
	// keyboard is when the Find button learns of it.
	ui.on_capture(body, EventKind::FocusIn, |app: &mut Tern, _| sync_find(app));
	app.tabbar = Tabbar {
		bar: r.root,
		inner: r.inner,
		lead: r.lead,
		tabs: r.tabs,
		find: r.find,
		prefs: r.prefs,
		prefs_row: r.prefs_row,
		cmd: r.cmd,
		add,
		..Tabbar::default()
	};
	super::inbox::badge(app, r.inner, None);
}

/// Keeps the strip a fragment root, except under the dock layout: its tools
/// rise out of the strip in a tray (`dock.css`), and a root clips what it
/// holds to its border box.
pub fn retain(app: &mut Tern, layout: Option<Layout>) {
	let inline = layout == Some(Layout::Dock);
	if app.tabbar.inline != inline {
		app.tabbar.inline = inline;
		let retention = if inline {
			Retention::NONE
		} else {
			Retention::FRAGMENT
		};
		app.ui.set_retention(app.tabbar.inner, retention);
	}
}

/// Moves keyboard focus to the tab list: the vertical list's active row
/// while tabs are vertical, else the strip's active tab.
pub fn focus_tabs(app: &mut Tern) {
	set_typing(app, false);
	if super::vtabs::vertical(app) {
		super::vtabs::focus_list(app);
		return;
	}
	let tabs = app.tabbar.tabs;
	stencil_kit::focus::rove(&mut app.ui, tabs);
	let on = app
		.tabbar
		.items
		.iter()
		.map(|i| i.root)
		.find(|&n| app.ui.has_class(n, "on"));
	if let Some(on) = on {
		stencil_kit::focus::focus(&mut app.ui, on);
	}
}

/// Esc with keyboard focus on a window chrome control (the tab bar, widget
/// bar, tab column, a pane header, the window controls): back to the
/// focused pane. False when focus is elsewhere.
pub fn escape_chrome(app: &mut Tern) -> bool {
	let on_chrome = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, CHROME).is_some());
	if on_chrome {
		app.ui.blur();
		super::stage::focus_grid(app);
	}
	on_chrome
}

/// The window chrome controls: the tab bar, widget bar, tab column, the pane
/// headers and the window controls.
const CHROME: &str = "#tabbar,#widgetbar,#sidebar,.tn-head,.csd-ctl";

/// Whether the keyboard moved focus to a shown window chrome control
/// (Focus tab list, Tab): a press focuses one without `:focus-visible`.
pub fn keyed_on_chrome(app: &mut Tern) -> bool {
	let Some(f) = app.ui.focused() else {
		return false;
	};
	app.ui.matches(f, ":focus-visible")
		&& app.ui.closest(f, CHROME).is_some()
		&& app.ui.rect(f).w > 0.0
}

/// A wheel over a strip whose tabs overflow it sideways scrolls it sideways
/// with its vertical travel too (a mouse wheel, a Magic Mouse, a trackpad
/// swiping up or down), as browsers' tab strips do.
fn sideways(app: &mut Tern, ev: &mut Event) {
	let d = ev.delta;
	if d.y != 0.0 && app.ui.user_scrollable(ev.current)[0] {
		ev.delta = stencil_ui::gfx::Vec2::new(d.x + d.y, 0.0);
	}
}

/// The strip's own keys beside its arrows (`focus::roving`): ↵ / Space go
/// to the selected tab's terminal, Esc too.
fn strip_key(app: &mut Tern, ev: &mut Event) {
	let m = ev.mods;
	if m.primary
		|| m.secondary
		|| m.alt
		|| !matches!(ev.key, Some(Key::Enter | Key::Space | Key::Escape))
	{
		return;
	}
	// Other buttons in the strip (the session and host tabs) keep theirs.
	let Some(at) = app
		.ui
		.focused()
		.and_then(|f| app.tabbar.items.iter().position(|i| i.root == f))
	else {
		return;
	};
	ev.prevent();
	ev.stop();
	if ev.key != Some(Key::Escape)
		&& let Some(index) = tab_rows(app, app.session.space).get(at).map(|r| r.index)
	{
		app.session.select_tab(index);
		app.render();
	}
	app.ui.blur();
	super::stage::focus_grid(app);
}

/// Keeps the tools' Find button pressed while the find bar is open
/// ([`super::find::is_open`]), as the Files button and the bell are while
/// their surfaces show. Checked on every sync (closing the bar renders; a
/// bar whose pane went is closed by the stage's sync, which runs before the
/// tab bar's last one in every render) and as focus moves (opening it does
/// not render, but focuses its field: [`mount`]).
fn sync_find(app: &mut Tern) {
	let open = super::find::is_open(app);
	if app.tabbar.finding == open {
		return;
	}
	app.tabbar.finding = open;
	let tool = app.tabbar.find;
	app.ui
		.set_attr(tool, "aria-pressed", if open { "true" } else { "false" });
}

/// A press on a Settings button (the tools' gear, rail's row): opens the
/// settings window, or closes it while it shows. The press took focus from
/// the window, so a pressed button closes it rather than focusing it again.
fn toggle_prefs(app: &mut Tern, _: &mut Event) {
	if super::prefs::is_open(app) {
		super::prefs::close(app);
	} else {
		super::prefs::open(app, None);
	}
}

/// Keeps the Settings buttons (the tools' gear, rail's row) pressed while
/// the settings window shows, as Find is while its bar is open.
fn sync_prefs(app: &mut Tern) {
	let open = super::prefs::is_open(app);
	if app.tabbar.prefs_open == open {
		return;
	}
	app.tabbar.prefs_open = open;
	let pressed = if open { "true" } else { "false" };
	for tool in [app.tabbar.prefs, app.tabbar.prefs_row] {
		app.ui.set_attr(tool, "aria-pressed", pressed);
	}
}

/// Syncs the tabs and the widget bar.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("tabbar_sync").entered();
	sync_find(app);
	sync_prefs(app);
	// Picked tabs that no longer hold (closed, another tab or session
	// active) are dropped for good.
	app.tabbar.picked = picked(app);
	let rows = tab_rows(app, app.session.space);
	if app.tabbar.shown.as_ref() != Some(&rows) {
		let before = app.tabbar.shown.take();
		let counted = before.as_ref().is_none_or(|old| old.len() != rows.len());
		if counted {
			tracing::debug!(count = rows.len(), "tab views changed");
		}
		let active = |rows: &[TabRow]| rows.iter().find(|r| r.on).map(|r| r.id);
		let selected = before.as_deref().and_then(active) != active(&rows);
		let kept = before.as_deref().is_some_and(|b| active_shows(app, b));
		sync_tabs(app, &rows, before.as_deref());
		if counted || selected || kept {
			app.tabbar.reveal = true;
		}
		app.tabbar.shown = Some(rows);
	}
	// After both tab lists refilled their tabs.
	super::tabcard::sync(app);
	super::widgets::sync(app);
}

/// Whether some of the active tab among `rows` (the tabs the strip shows,
/// as last laid out) shows in the strip, not scrolled out of it.
fn active_shows(app: &Tern, rows: &[TabRow]) -> bool {
	let Some(root) = active_root(app, rows) else {
		return false;
	};
	let host = app.tabbar.tabs;
	let at = app.ui.node(host).scroll;
	let view = app.ui.client_size(host);
	let view = [view.w, view.h];
	let place = app.ui.offset_in(root, host);
	let size = app.ui.box_size(root);
	let size = [size.w, size.h];
	(0..2).all(|axis| place[axis] + size[axis] > at[axis] && place[axis] < at[axis] + view[axis])
}

/// The button of the active tab among `rows` (the tabs the strip shows).
fn active_root(app: &Tern, rows: &[TabRow]) -> Option<NodeId> {
	let at = rows.iter().position(|r| r.on)?;
	app.tabbar.items.get(at).map(|item| item.root)
}

/// Marks the strip's edges that tabs hide past after layout or scrolling.
///
/// `.more-start` while the strip is scrolled past tabs, `.more-end` while
/// tabs overflow past its end: the horizontal layouts fade that edge.
pub fn follow(app: &mut Tern) {
	let _span = tracing::trace_span!("tabbar_follow").entered();
	if std::mem::take(&mut app.tabbar.reveal)
		&& let Some(root) = app
			.tabbar
			.shown
			.as_deref()
			.and_then(|rows| active_root(app, rows))
	{
		app.ui
			.scroll_into_view(root, stencil_ui::ScrollBlock::Nearest);
	}
	let host = app.tabbar.tabs;
	let at = app.ui.node(host).scroll;
	let max = app.ui.max_scroll(host);
	let more = [at.x > 0.5 || at.y > 0.5, max.x - at.x > 0.5 || max.y - at.y > 0.5];
	if more != app.tabbar.more {
		app.tabbar.more = more;
		app.ui.toggle_class(host, "more-start", more[0]);
		app.ui.toggle_class(host, "more-end", more[1]);
	}
}

/// The pointer moved: the pill comes back. Only a move to another place:
/// Windows repeats the last move where the pointer rests (as the cursor
/// hides for typing, or the window changes under it), which would bring the
/// pill back after every keystroke and fade it again with the next.
fn moved(app: &mut Tern, ev: &mut Event) {
	let at = Vec2::new(ev.x, ev.y);
	if app.tabbar.pointer.replace(at) != Some(at) {
		set_typing(app, false);
	}
}

/// The user typed into a grid: under the float layout the pill fades.
pub fn typed(app: &mut Tern) {
	if super::shell::chrome(app) == Layout::Float {
		set_typing(app, true);
	}
}

/// Sets `.tb-in.tn-typing` when it changes: on the pill itself, as a class
/// on `html` would re-match every element's selectors at each burst of
/// typing; and on the stage, which (compact) reclaims the bar's strip while
/// the pill is hidden (`styles/layouts.css`), with the peek overlay that
/// covers it.
fn set_typing(app: &mut Tern, on: bool) {
	if app.tabbar.typing != on {
		app.tabbar.typing = on;
		app.ui.toggle_class(app.tabbar.inner, "tn-typing", on);
		let stage = app.stage.root();
		app.ui.toggle_class(stage, "tn-typing", on);
		let peek = app.peek.root();
		app.ui.toggle_class(peek, "tn-typing", on);
		app.ui.toggle_class(app.tabbar.bar, "tn-typing", on);
	}
}

/// Syncs the tab buttons with `rows` (`before`: the rows shown until now,
/// whose decks the new ones animate from): in place while the same tabs
/// show in the same order (so motion under way carries on through a title
/// or status change), else rebuilt.
fn sync_tabs(app: &mut Tern, rows: &[TabRow], before: Option<&[TabRow]>) {
	match before {
		Some(b)
			if b.len() == rows.len()
				&& b
					.iter()
					.zip(rows)
					.all(|(o, n)| o.id == n.id && o.index == n.index) =>
		{
			update_tabs(app, rows, b);
		},
		_ => rebuild_tabs(app, rows, before),
	}
}

/// Refills the tab buttons of the same tabs in place. Selecting another
/// tab lands any motion under way and, where the active tab is a floating
/// fill, glides the fill there ([`glide`]); a fill on its way while tabs
/// resize goes on to where its tab now is ([`refit`]).
fn update_tabs(app: &mut Tern, rows: &[TabRow], before: &[TabRow]) {
	let selected = rows.iter().zip(before).any(|(n, o)| n.on != o.on);
	let pill = pill(app);
	let from = if selected {
		end_motion(app);
		pill.and_then(|_| spot_last(app, before))
	} else {
		None
	};
	// Whether any tab's own geometry changed in `fill`: those need a flush
	// to measure the fill's new place.
	let mut resized = false;
	for (i, (row, old)) in rows.iter().zip(before).enumerate() {
		if row != old {
			resized |= row.title != old.title
				|| row.sub != old.sub
				|| row.limits != old.limits
				|| row.deck != old.deck
				|| row.faces != old.faces;
			let post = i > 0 && rows[i - 1].on;
			let mut item = app.tabbar.items[i];
			fill(&mut app.ui, &mut item, row, i, post, Some(old), false);
			app.tabbar.items[i] = item;
		}
	}
	if let Some(from) = from
		&& let Some(pill) = pill
	{
		// A hidden strip (laid out at no size) has nothing to glide.
		let to = if resized {
			spot(app, rows)
		} else {
			spot_last(app, rows)
		};
		if let Some(to) = to
			&& from.rect.w > 0.0
			&& to.rect.w > 0.0
		{
			let mut motion = Motion::default();
			let shown: &Tern = app;
			let tabs: Vec<(u64, NodeId, Rect, Rect)> = shown
				.tabbar
				.items
				.iter()
				.map(|item| {
					let place = placed_last(shown, item.root);
					(item.id, item.root, place, place)
				})
				.collect();
			let labels = labels(&shown.ui, (from.tab, to.tab), tabs);
			let ms = glide(&mut app.ui, app.tabbar.tabs, pill, &mut motion, from, to, &labels);
			motion.timer = Some(app.ui.after(ms, end_motion));
			app.tabbar.motion = Some(motion);
			if !super::stage::lagging(app) {
				hold_motion(app);
			}
		}
	} else if resized {
		refit(app);
	}
	if selected {
		let tabs = app.tabbar.tabs;
		stencil_kit::focus::rove(&mut app.ui, tabs);
	}
}

/// Where the active fill sits among `rows` (the tabs the strip shows): the
/// active tab's box, as [`placed`] measures it (flushing pending layout),
/// and color label.
fn spot(app: &mut Tern, rows: &[TabRow]) -> Option<Spot> {
	let on = rows.iter().find(|r| r.on)?;
	let root = app.tabbar.items.iter().find(|item| item.id == on.id)?.root;
	Some(Spot { tab: on.id, rect: placed(app, root), color: on.color })
}

/// Where the active fill sits among `rows` (the tabs the strip shows): the
/// active tab's box, as [`placed_last`] measures it (the last layout, no
/// flush), and color label.
fn spot_last(app: &Tern, rows: &[TabRow]) -> Option<Spot> {
	let on = rows.iter().find(|r| r.on)?;
	let root = app.tabbar.items.iter().find(|item| item.id == on.id)?.root;
	Some(Spot { tab: on.id, rect: placed_last(app, root), color: on.color })
}

/// Rebuilds the tab buttons; the strip animates from tabs it showed
/// ([`animate_tabs`]; the first showing just appears).
fn rebuild_tabs(app: &mut Tern, rows: &[TabRow], before: Option<&[TabRow]>) {
	end_motion(app);
	if let Some(before) = before.filter(|b| !b.is_empty() && !rows.is_empty()) {
		animate_tabs(app, rows, before);
	} else {
		remount(app, rows, None, &HashMap::new());
	}
}

/// Swaps the tab buttons for `rows`' (`before`: the rows they showed, whose
/// decks the new ones animate from). The buttons of closed tabs that `was`
/// places (by tab id) stay for their exit: lifted out of the strip,
/// returned with their places, the open one still in the open tab's ink
/// (`.on`; `.leaving` hides its own fill). The rest go (the strip holds
/// nothing else:
/// `end_motion` took the last motion's nodes).
fn remount(
	app: &mut Tern,
	rows: &[TabRow],
	before: Option<&[TabRow]>,
	was: &HashMap<u64, Rect>,
) -> Vec<(NodeId, Rect)> {
	let host = app.tabbar.tabs;
	let mut leaving = Vec::new();
	for &Item { root: node, id, .. } in &app.tabbar.items {
		match was
			.get(&id)
			.filter(|_| !rows.iter().any(|new| new.id == id))
		{
			Some(&r) => {
				app.ui.add_class(node, "leaving");
				app.ui.set_attr(node, "aria-hidden", "true");
				app.ui.set_attr(node, "aria-selected", "false");
				app.ui.set_attr(node, "disabled", true);
				app.ui.lift(node);
				leaving.push((node, r));
			},
			None => app.ui.remove(node),
		}
	}
	let ui = &mut app.ui;
	app.tabbar.items.clear();
	for (i, row) in rows.iter().enumerate() {
		let (index, id) = (row.index, row.id);
		let super::tabrow::Row::Bar { root, icon: fc, title: nm, sub, limits: lim, meta: mk } =
			super::tabrow::mount(ui, host, super::tabrow::Layout::Bar)
		else {
			unreachable!()
		};
		ui.on(root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| click(app, index, ev));
		number(ui, root, Some(mk), i);
		close_button(ui, root, id);
		super::tabcard::watch(ui, root, id, hint(i), List::Bar);
		panedrag::attach_tab(ui, root, index);
		ui.on(root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			// A plain primary press selects on `on:click`, unless it drags
			// the tab to another place.
			if ev.button != PointerButton::Primary || (cfg!(target_os = "macos") && ev.mods.secondary)
			{
				tab_press(app, index, ev);
			} else {
				tabdrag::arm(app, List::Bar, id, ev);
			}
		});
		let mut item = Item { root, id, nm, sub, mk, lim, fc, dk: None };
		let old = before.and_then(|b| b.iter().find(|p| p.id == row.id));
		fill(ui, &mut item, row, i, i > 0 && rows[i - 1].on, old, true);
		app.tabbar.items.push(item);
	}
	stencil_kit::focus::rove(&mut app.ui, host);
	leaving
}

/// Positions `node` absolutely at `place`, in its parent's px.
fn pin(ui: &mut stencil_ui::Ui<Tern>, node: NodeId, place: Rect) {
	ui.set_style(
		node,
		InlineStyle::new()
			.with(Property::Position, Keyword::Absolute)
			.with(Property::Left, place.x)
			.with(Property::Top, place.y)
			.with(Property::Width, place.w)
			.with(Property::Height, place.h),
	);
}

/// Fills tab button `item` (the `i`th) with `row`; `post`: it follows the
/// active tab; `old`: what the same tab showed before (its deck animates
/// from that one's); `fresh`: the button was just mounted (else parts that
/// match `old` stay as they are, and icons that only changed marks show
/// them in place, [`deck::remark`]).
fn fill(
	ui: &mut stencil_ui::Ui<Tern>,
	item: &mut Item,
	row: &TabRow,
	i: usize,
	post: bool,
	old: Option<&TabRow>,
	fresh: bool,
) {
	let keys = hint(i);
	let root = item.root;
	ui.toggle_class(root, "on", row.on);
	// `.picked`: picked with other tabs, which closing closes together.
	ui.toggle_class(root, "picked", row.picked);
	// `.post`: the tab right after the active one drops its leading
	// hairline (layouts that separate tabs with one).
	ui.toggle_class(root, "post", post);
	ui.toggle_class(root, "working", row.deck.working());
	// Another client changed it: one flash per change (the two classes
	// alternate so each change restarts the animation).
	if row.peer > 0 && old.is_none_or(|o| o.peer != row.peer) {
		ui.add_class(root, "tn-pc");
		ui.toggle_class(root, "odd", row.peer % 2 == 1);
	}
	ui.set_attr(root, "aria-selected", if row.on { "true" } else { "false" });
	let cards = if row.faces.is_empty() {
		&row.deck.cards
	} else {
		&row.faces
	};
	let limited = limits_text(&row.limits);
	let spoken = format!("{}{}", deck::spoken(cards), spoken_limits(limited.as_deref()));
	ui.set_attr(root, "aria-label", format!("{}{spoken}", row.title));
	match &limited {
		Some(l) => {
			ui.remove_attr(item.lim, "hidden");
			ui.set_attr(item.lim, "title", gauge_title(l));
		},
		None => ui.set_attr(item.lim, "hidden", true),
	}
	color(ui, root, row.color);
	let name = row.named.then_some(&*row.title);
	ui.set_attr(root, "title", tooltip(name, &keys, &row.labels, row.deck.mark()));
	ui.set_text(item.nm, &row.title);
	ui.set_text(item.sub, &row.sub);
	let was = old.map(|o| &o.deck);
	match (item.dk, was) {
		(Some(dk), Some(was)) if !fresh && was.same_icons(&row.deck) => {
			deck::remark(ui, dk, &row.deck.cards);
		},
		_ => {
			if let Some(dk) = item.dk.take() {
				ui.remove(dk);
			}
			let dk = deck::mount(ui, root, &row.deck, was);
			let first = ui.children(root).first().copied();
			ui.insert_before(root, dk, first);
			item.dk = Some(dk);
		},
	}
	match old {
		Some(old) if !fresh && deck::same_icons(&old.faces, &row.faces) => {
			deck::remark(ui, item.fc, &row.faces);
		},
		_ => {
			ui.clear_children(item.fc);
			if let Some((lead, others)) = row.faces.split_last() {
				// Faces further from the title pulse earlier (deck.css).
				for (i, card) in others.iter().enumerate() {
					let face = deck::face(ui, item.fc, card);
					ui.style(face).var("--ahead", others.len() - i);
				}
				let face = deck::face(ui, item.fc, lead);
				ui.add_class(face, "lead");
			}
		},
	}
	if fresh {
		meta(ui, item.mk, &keys);
	}
}

/// Tab button `root`'s box in the strip's content coordinates (what an
/// absolutely placed child of `.tb-tabs` uses, in its px at zoom `zoom`:
/// what its styles and animations write): its place in the last layout, or
/// where a drag that just dropped left it ([`tabdrag::shift`]).
fn place(app: &Tern, root: NodeId, zoom: Zoom) -> Rect {
	let at = app.ui.offset_in(root, app.tabbar.tabs);
	let size = zoom.local_size(app.ui.box_size(root));
	let shift = tabdrag::shift(app, root);
	Rect::from_origin_size(Vec2::new(zoom.local(at.x), zoom.local(at.y)) + shift, size)
}

/// [`place`] at the frame's zoom, flushing pending layout.
fn placed(app: &mut Tern, root: NodeId) -> Rect {
	let zoom = app.ui.zoom_of(app.tabbar.tabs);
	place(app, root, zoom)
}

/// [`place`] at the window's zoom as last laid out, without flushing
/// pending stage changes.
fn placed_last(app: &Tern, root: NodeId) -> Rect {
	let zoom = app.ui.node(app.tabbar.tabs).style().computed.zoom();
	place(app, root, Zoom::new(zoom.max(f32::EPSILON)))
}

/// Tab button `root`'s box where it shows: its [`placed`] box less the
/// strip's scroll offset, flushing pending layout.
fn seen(app: &mut Tern, root: NodeId) -> Rect {
	let zoom = app.ui.zoom_of(app.tabbar.tabs);
	place(app, root, zoom) - scrolled(app, zoom)
}

/// The strip's scroll offset in its px at zoom `zoom` (those of [`place`]).
fn scrolled(app: &Tern, zoom: Zoom) -> Vec2 {
	let at = app.ui.node(app.tabbar.tabs).scroll;
	Vec2::new(zoom.local(at.x), zoom.local(at.y))
}

/// The shape of the active tab's floating fill (the pill that glides).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pill {
	/// Corners of 8 px (tiles).
	Rounded,
	/// A capsule (float's and studio's tab pills, the dock's, the phone's
	/// tab bar).
	Capsule,
}

impl Pill {
	/// Its corner radius on tab box `tab` (px).
	fn radius(self, tab: Rect) -> f64 {
		match self {
			Self::Capsule => f64::from(tab.h) / 2.0,
			Self::Rounded => 8.0,
		}
	}
}

/// How the window draws the active tab's fill: a pill that glides, unless
/// rail, whose column marks the open tab as a card in place.
fn pill(app: &Tern) -> Option<Pill> {
	match super::shell::layout(app) {
		Some(Layout::Rail) => None,
		Some(Layout::Tiles) => Some(Pill::Rounded),
		Some(Layout::Float | Layout::Studio | Layout::Dock) | None => Some(Pill::Capsule),
	}
}

/// Sends the open tab's label after its fill as the tab closes: `node`, the
/// tab's last frame, drifts [`CARRY`] of the way the fill's trailing end
/// goes from tab box `from` to `to`, no further than the fill reaches past
/// the tab, as it fades and blurs ([`CARRY_MS`]). Its close button goes at
/// once: the fill's tail narrows off it first.
fn carry(
	ui: &mut stencil_ui::Ui<Tern>,
	motion: &mut Motion,
	node: NodeId,
	(from, to): (Rect, Rect),
) {
	let d = (to.center() - from.center()) * CARRY;
	let drift = Vec2::new(
		d.x.clamp((to.x - from.x).min(0.0), (to.right() - from.right()).max(0.0)),
		d.y.clamp((to.y - from.y).min(0.0), (to.bottom() - from.bottom()).max(0.0)),
	);
	if drift != Vec2::ZERO {
		let (dx, dy) = (f64::from(drift.x), f64::from(drift.y));
		let keys = frames(WAYS.0.iter().map(|&(_, trail)| {
			Frame::new().set(Property::Transform, translate(dx * trail, dy * trail))
		}));
		let t = timing(WAYS.1, TimingFunction::Linear, Fill::Forwards);
		motion.anims.push(ui.animate(node, keys, t));
	}
	let out = frames([
		Frame::new()
			.set(Property::Opacity, "1")
			.set(Property::Filter, "blur(0)"),
		Frame::new()
			.set(Property::Opacity, "0")
			.set(Property::Filter, "blur(3px)"),
	]);
	let t = timing(CARRY_MS, TimingFunction::EASE_IN_OUT, Fill::Forwards);
	motion.anims.push(ui.animate(node, out, t));
	if let Some(close) = tab_close_button(ui, node) {
		let t = timing(LEAVE_MS, OUT, Fill::Forwards);
		motion.anims.push(ui.animate(close, fade(1.0, 0.0), t));
	}
}

/// Rebuilds the tab buttons from `before` (the rows shown until now) to
/// `rows`, FLIP from where they show ([`seen`]).
///
/// The strip scrolls to show the active tab at once; as every tab travels
/// from where it showed, it seems to scroll there on their spring. Closed
/// tabs fade out and the fill flows in a `.tb-view` over the strip's view,
/// which adds no room to scroll into (else the strip would scroll there,
/// and jump back as they go). With some tab staying (tabs opened, closed or
/// moved): the ones that stay slide to their new places on [`TAB_SPRING`],
/// new ones' contents fade in drifting [`ARRIVE_DX`] px leftward, closed
/// ones fade out where they showed ([`remount`]), and the active fill flows
/// to the active tab ([`glide`]), from a closed tab too: its label goes
/// after the fill ([`carry`]) unless a tab slides over where it showed. The
/// strip keeps the room it showed on the first frame and gives it up on the
/// tabs' spring, never ahead of the fill (shrunk at once, it cut a closed
/// tab and the fill leaving it off). With none staying (another session's
/// tabs): the old contents fade out, the strip rests empty a beat, and the
/// new contents fade in; the fill is there at once.
fn animate_tabs(app: &mut Tern, rows: &[TabRow], before: &[TabRow]) {
	let host = app.tabbar.tabs;
	let swap = !rows
		.iter()
		.any(|row| before.iter().any(|old| old.id == row.id));
	let on = rows.iter().find(|row| row.on);
	let mut motion = Motion::default();
	let mut span = if swap {
		SWAP_OUT_MS + SWAP_GAP_MS + SWAP_IN_MS
	} else {
		ARRIVE_MS.max(LEAVE_MS)
	};
	let mut active = None;
	let mut shown = Vec::new();
	let (leaving, active_was, old_size) = flip_keyed(
		app,
		FlipSpace::Measured(&mut seen),
		|app: &Tern| -> Vec<(u64, NodeId)> {
			app.tabbar
				.items
				.iter()
				.map(|item| (item.id, item.root))
				.collect()
		},
		|app, was| {
			let zoom = app.ui.zoom_of(host);
			let old_size = zoom.local_size(app.ui.client_size(host));
			let leaving = remount(app, rows, Some(before), was);
			if let Some(root) = active_root(app, rows) {
				app.ui
					.scroll_into_view(root, stencil_ui::ScrollBlock::Nearest);
			}
			let active_was = before.iter().find(|r| r.on).and_then(|r| {
				let &rect = was.get(&r.id)?;
				Some(Spot { tab: r.id, rect, color: r.color })
			});
			(leaving, active_was, old_size)
		},
		FlipMotion::Spring(TAB_SPRING, Fill::Backwards),
		|app, tab| {
			if let Some(row) = on.filter(|row| row.id == tab.key) {
				active = Some(Spot { tab: row.id, rect: tab.to, color: row.color });
			}
			shown.push((tab.key, tab.node, tab.from.unwrap_or(tab.to), tab.to));
			if tab.from.is_some() {
				if let Some((anim, ms)) = tab.travel {
					motion.anims.push(anim);
					span = span.max(ms);
				}
				return;
			}
			let (ui, root) = (&mut app.ui, tab.node);
			// A new tab's contents come in; its fill (when active) is the
			// gliding pill's, or there at once.
			let (keys, t) = if swap {
				let mut t = timing(SWAP_IN_MS, TimingFunction::EASE, Fill::Backwards);
				t.delay = SWAP_OUT_MS + SWAP_GAP_MS;
				(fade(0.0, 1.0), t)
			} else {
				let keys = frames([
					Frame::new()
						.set(Property::Transform, translate(ARRIVE_DX, 0.0))
						.set(Property::Opacity, "0"),
					Frame::new().at(0.6).set(Property::Opacity, "1"),
					Frame::new()
						.set(Property::Transform, translate(0.0, 0.0))
						.set(Property::Opacity, "1"),
				]);
				(keys, timing(ARRIVE_MS, OUT, Fill::Backwards))
			};
			for part in ui.children(root).to_vec() {
				motion.anims.push(ui.animate(part, keys.clone(), t));
			}
		},
	);
	let zoom = app.ui.zoom_of(host);
	let size = zoom.local_size(app.ui.client_size(host));
	let origin = scrolled(app, zoom);
	let pill = pill(app);
	let ui = &mut app.ui;
	// After the tabs, so the first tab stays the strip's first child.
	let layer = ui!(ui, host => <span class="tb-view" aria-hidden="true"/>).root;
	ui.set_style(
		layer,
		InlineStyle::new()
			.with(Property::Left, origin.x)
			.with(Property::Top, origin.y),
	);
	motion.view = Some((layer, origin));
	motion.nodes.push(layer);
	let hand = match (active_was, active, pill) {
		(Some(from), Some(to), Some(pill))
			if !swap && (from.tab != to.tab || from.rect != to.rect) =>
		{
			Some((from, to, pill))
		},
		_ => None,
	};
	// The strip keeps the room it showed on the first frame and gives it
	// up as its tabs close in, never ahead of the fill.
	if !swap && !leaving.is_empty() {
		let sides: [(Property, f32, f32, fn(&DRect) -> f64); 2] = [
			(Property::MinWidth, old_size.w, size.w, DRect::right),
			(Property::MinHeight, old_size.h, size.h, DRect::bottom),
		];
		for (side, start, end, far) in sides {
			if start <= end {
				continue;
			}
			let (start, end) = (f64::from(start), f64::from(end));
			let room = |x: f64| end + (start - end) * (1.0 - x);
			let (keys, ms) = match hand {
				Some((from, to, _)) => {
					let keys = frames(WAYS.0.iter().map(|&way| {
						// Where its bodies end together, their smooth
						// union swells a quarter of its smoothness past them.
						let (lead, tail, smooth) = drops((from.rect, to.rect), way);
						let fill = far(&lead).max(far(&tail)) + smooth / 4.0;
						Frame::new().set(side, px(room(way.0).max(fill.min(start))))
					}));
					(keys, WAYS.1)
				},
				None => spring_frames(TAB_SPRING.0, TAB_SPRING.1, |x, _, _| {
					Frame::new().set(side, px(room(x)))
				}),
			};
			let t = timing(ms, TimingFunction::Linear, Fill::Backwards);
			motion.anims.push(ui.animate(host, keys, t));
			span = span.max(ms);
		}
	}
	for (node, place) in leaving {
		pin(ui, node, place);
		ui.append(layer, node);
		let after = shown
			.iter()
			.any(|&(_, _, was, _)| was.x > place.x || was.y > place.y);
		if let Some((from, to, _)) = hand.filter(|_| ui.has_class(node, "on") && !after) {
			carry(ui, &mut motion, node, (from.rect, to.rect));
			continue;
		}
		let ms = if swap { SWAP_OUT_MS } else { LEAVE_MS };
		motion
			.anims
			.push(ui.animate(node, fade(1.0, 0.0), timing(ms, OUT, Fill::Forwards)));
	}
	let switched = if let Some((from, to, pill)) = hand {
		let labels = labels(ui, (from.tab, to.tab), shown);
		span = span.max(glide(ui, host, pill, &mut motion, from, to, &labels));
		from.tab != to.tab
	} else {
		false
	};
	motion.timer = Some(ui.after(span, end_motion));
	app.tabbar.motion = Some(motion);
	if switched && !super::stage::lagging(app) {
		hold_motion(app);
	}
}

/// Flows the active fill shaped `shape` from `from` to `to` as a `.tb-pill` in
/// `motion`'s view, else in `host` (`.tb-tabs`; the places are in the px of
/// the one it goes in), laid out over both places and shaped as a liquid
/// body on its way ([`liquid_frames`]), the tabs' own fill hidden meanwhile
/// (`.flying` on `host`). Its `.tb-fill` layers wear the old tab's color label
/// and the new one's ([`color`]) and crossfade on the leading end's spring, so
/// it hands back exactly the new tab's fill. Records it in `motion` (its
/// [`Flow`] too) and returns how long it takes (ms).
fn glide(
	ui: &mut stencil_ui::Ui<Tern>,
	host: NodeId,
	shape: Pill,
	motion: &mut Motion,
	from: Spot,
	to: Spot,
	labels: &[Label],
) -> f64 {
	let (a, b) = (from.rect, to.rect);
	let over = a.union(&b);
	let into = motion.view.map_or(host, |(view, _)| view);
	let pill = ui!(ui, into => <span class="tb-pill" aria-hidden="true"/>).root;
	pin(ui, pill, over);
	ui.add_class(host, "flying");
	let ms = WAYS.1;
	let keys = liquid_frames(over, (a, b), shape.radius(b));
	let t = timing(ms, TimingFunction::Linear, Fill::Forwards);
	let body = ui.animate(pill, keys, t);
	motion.anims.push(body);
	motion.nodes.push(pill);
	motion.flow = Some(Flow { pill, body, shape, from: a, to });
	ink(ui, motion, (a, b), labels, t);
	// The new tab's fill comes in over the old one's as that goes (one
	// layer, still, when their colors match).
	let fades = from.color != to.color;
	let mut span = ms;
	for (tint, rise) in [(from.color, false), (to.color, true)] {
		if !fades && !rise {
			continue;
		}
		let fill = ui!(ui, pill => <span class="tb-fill"/>).root;
		color(ui, fill, tint);
		if fades {
			let (keys, ms) = spring_frames(TAB_SPRING.0, TAB_SPRING.1, |x, _, _| {
				Frame::new().set(Property::Opacity, format!("{}", if rise { x } else { 1.0 - x }))
			});
			motion.anims.push(ui.animate(
				fill,
				keys,
				timing(ms, TimingFunction::Linear, Fill::Forwards),
			));
			span = span.max(ms);
		}
	}
	span
}

/// Lands the fill on its way ([`Flow`]) where the tab it flows to is now,
/// after a title or a status change moved or resized that tab: the fill
/// goes on from the same point of its way to the tab's new box, rather
/// than landing on the one the tab left and holding there over half its
/// title until the motion ends.
fn refit(app: &mut Tern) {
	let Some(motion) = &app.tabbar.motion else {
		return;
	};
	let Some(flow) = motion.flow else {
		return;
	};
	let origin = motion.view.map_or(Vec2::ZERO, |(_, origin)| origin);
	let Some(root) = app
		.tabbar
		.items
		.iter()
		.find(|item| item.id == flow.to.tab)
		.map(|item| item.root)
	else {
		return;
	};
	let to = placed(app, root) - origin;
	if to == flow.to.rect {
		return;
	}
	let over = flow.from.union(&to);
	let keys = liquid_frames(over, (flow.from, to), flow.shape.radius(to));
	pin(&mut app.ui, flow.pill, over);
	app.ui.anim_set_keyframes(flow.body, keys);
	if let Some(motion) = &mut app.tabbar.motion {
		motion.flow = Some(Flow { to: Spot { rect: to, ..flow.to }, ..flow });
	}
}

/// A tab's label as the gliding fill passes over it ([`glide`], [`ink`]):
/// its button, its close button, the box it travels from and the one it
/// travels to on [`TAB_SPRING`] (both the fill's px), and whether the fill
/// sets off from it or lands on it.
#[derive(Clone, Copy, Debug)]
struct Label {
	/// `.tt`.
	root:  NodeId,
	/// Its `.tn-tx`.
	close: Option<NodeId>,
	/// Where it travels from.
	from:  Rect,
	/// Where it travels to.
	to:    Rect,
	/// The tab the fill leaves or reaches (its close button follows too).
	end:   bool,
}

/// The close glyph follows the active fill on a switch or a close.
fn tab_close_button(ui: &stencil_ui::Ui<Tern>, root: NodeId) -> Option<NodeId> {
	ui.children(root)
		.iter()
		.copied()
		.find(|&c| ui.has_class(c, "tn-tx"))
}

/// The labels of `tabs` (id, button, the box it travels from and to) the
/// fill from tab `ends.0` to tab `ends.1` may pass over.
fn labels(
	ui: &stencil_ui::Ui<Tern>,
	ends: (u64, u64),
	tabs: impl IntoIterator<Item = (u64, NodeId, Rect, Rect)>,
) -> Vec<Label> {
	tabs
		.into_iter()
		.map(|(id, root, from, to)| Label {
			root,
			close: tab_close_button(ui, root),
			from,
			to,
			end: id == ends.0 || id == ends.1,
		})
		.collect()
}

/// Turns each of `labels` to the open tab's ink as the fill's leading end
/// (on its way from tab box `from` to `to`, a keyframe of timing `t` per
/// sample of [`WAYS`]) covers it where its own travel, on the same spring, has
/// it then, and back as it leaves, frame for frame with the
/// fill; the close buttons of the tabs it leaves and reaches show as much
/// as they are covered. Tabs it never covers are left alone. The class
/// switch underneath lands with the motion's end (`.flying` holds the
/// tabs' own transitions).
fn ink(
	ui: &mut stencil_ui::Ui<Tern>,
	motion: &mut Motion,
	(from, to): (Rect, Rect),
	labels: &[Label],
	t: stencil_ui::anim::Timing,
) {
	// A travel from box `a` to `b` as its start and its way, and the box `x`
	// of the way along it.
	let travel = |a: Rect, b: Rect| {
		let a = DVec4::from(a.as_drect().to_array());
		(a, DVec4::from(b.as_drect().to_array()) - a)
	};
	let along = |(a, d): (DVec4, DVec4), x: f64| DRect::from((a + d * x).to_array());
	let fill = travel(from, to);
	// How much of a label `x` of the way along its travel the fill covers.
	let cover = |x: f64, tab: (DVec4, DVec4)| {
		let l = along(fill, x);
		let r = along(tab, x);
		let ix = (l.x + l.w).min(r.x + r.w) - l.x.max(r.x);
		let iy = (l.y + l.h).min(r.y + r.h) - l.y.max(r.y);
		if r.w <= 0.0 || r.h <= 0.0 {
			0.0
		} else {
			(ix.max(0.0) * iy.max(0.0) / (r.w * r.h)).clamp(0.0, 1.0)
		}
	};
	for label in labels {
		let tab = travel(label.from, label.to);
		let covers: Vec<f64> = WAYS.0.iter().map(|&(x, _)| cover(x, tab)).collect();
		if !label.end && covers.iter().all(|&c| c <= 0.0) {
			continue;
		}
		let color = frames(covers.iter().map(|c| {
			Frame::new().set(
				Property::Color,
				format!(
					"color-mix(in oklab, var(--tt-ink, var(--t2)), var(--tt-ink-on, var(--t1)) {:.1}%)",
					c * 100.0
				),
			)
		}));
		motion.anims.push(ui.animate(label.root, color, t));
		if let (true, Some(close)) = (label.end, label.close) {
			let shown = frames(
				covers
					.iter()
					.map(|c| Frame::new().set(Property::Opacity, format!("{c:.3}"))),
			);
			motion.anims.push(ui.animate(close, shown, t));
		}
	}
}

/// The fill's way, a sample per 120 Hz frame: how far along its leading
/// end ([`TAB_SPRING`]) and its trailing end ([`TRAIL_SPRING`] after
/// [`TRAIL_DELAY_MS`]) are, until both settle (at most 2.4 s; the last is
/// exactly there), and how long that takes (ms). What moves with the fill
/// (its shape, the labels' ink, a carried label, the strip's edge) keys a
/// frame to each sample.
static WAYS: LazyLock<(Vec<(f64, f64)>, f64)> = LazyLock::new(|| {
	const DT: f64 = 1.0 / SAMPLE_HZ;
	let settled = |s: Spring| (s.x - 1.0).abs() < 0.0015 && s.v.abs() < 0.02;
	let (mut lead, mut trail) = (Spring::default(), Spring::default());
	let mut ways = Vec::new();
	let mut t = 0.0_f64;
	while t <= 2.4 && !(t > 0.12 && settled(lead) && settled(trail)) {
		ways.push((lead.x, trail.x));
		lead.step(1.0, TAB_SPRING.0, TAB_SPRING.1, DT);
		let held = (t + DT - TRAIL_DELAY_MS / 1000.0).clamp(0.0, DT);
		trail.step(1.0, TRAIL_SPRING.0, TRAIL_SPRING.1, held);
		t += DT;
	}
	ways.push((1.0, 1.0));
	(ways, t * 1000.0)
});

/// The liquid fill's keyframes (one per sample of [`WAYS`]) from tab box
/// `from` to `to` in a `.tb-pill` laid out at `over` with corners `radius`
/// (px); the last frame is exactly `to`.
fn liquid_frames(over: Rect, ends: (Rect, Rect), radius: f64) -> Vec<KeyframeSpec> {
	WAYS
		.0
		.iter()
		.map(|&way| liquid(over, ends, way, radius).into())
		.collect()
}

/// The liquid fill's two bodies with its leading end `lead` and its
/// trailing end `trail` of the way from tab box `from` to `to` (in their
/// px), and the smoothness of their union (px): the leading box and the
/// tail, whose smoothness (up to half the tab's height half a tab's width
/// apart) and [`TAIL`] (in full a tab's width apart) grow with how far
/// apart the ends are, the tail held within [`REACH`] of the leading box.
fn drops((from, to): (Rect, Rect), (lead, trail): (f64, f64)) -> (DRect, DRect, f64) {
	let (a, b) = (DVec4::from(from.as_drect().to_array()), DVec4::from(to.as_drect().to_array()));
	let at = |x: f64| DRect::from((a + (b - a) * x).to_array());
	let lead_box = at(lead);
	let trail_box = at(trail);
	let d = lead_box.center() - trail_box.center();
	let apart = d.length();
	let stretch = (apart / f64::from(from.w.min(to.w))).min(1.0);
	// Never sharper than SMOOTH_MIN once the ends part by a couple of px:
	// two rectangles a pixel off each other in a near-sharp union show a
	// step where they meet. Exactly one tab at rest (k 0).
	let smooth =
		((2.0 * stretch).min(1.0) * f64::from(to.h) / 2.0).max(SMOOTH_MIN * (apart / 2.0).min(1.0));
	let (nw, nh) = (trail_box.w * (1.0 - TAIL.0 * stretch), trail_box.h * (1.0 - TAIL.1 * stretch));
	let reach = f64::midpoint(lead_box.w, nw) + REACH * smooth;
	let pull = if apart > reach {
		1.0 - reach / apart
	} else {
		0.0
	};
	let c = trail_box.center() + d * pull;
	(lead_box, DRect::new(c.x - nw / 2.0, c.y - nh / 2.0, nw, nh), smooth)
}

/// The liquid fill's frame with its leading end and its trailing end `way`
/// of the way from tab box `ends.0` to `ends.1`, as a `-stencil-shape` in
/// the px of a pill laid out at `over`: its two bodies ([`drops`]) as
/// rounded rectangles (corners `radius`) in a smooth union, so the fill is
/// exactly the tab at rest, one stretched body on a short way and a body
/// that necks (never parting) on a long one.
fn liquid(over: Rect, ends: (Rect, Rect), way: (f64, f64), radius: f64) -> Frame {
	let origin = over.as_drect().origin();
	let (lead, tail, smooth) = drops(ends, way);
	let round = |r: DRect| {
		let r = r - origin;
		format!("round-rect({} {} {} {} / {})", px(r.x), px(r.y), px(r.w), px(r.h), px(radius))
	};
	Frame::new().set(
		stencil_effects::shape::property(),
		format!("shape-union({}, {}, {})", px(smooth), round(lead), round(tail)),
	)
}

/// An opacity fade `from` → `to`.
fn fade(from: f32, to: f32) -> Vec<KeyframeSpec> {
	frames([
		Frame::new().set(Property::Opacity, format!("{from}")),
		Frame::new().set(Property::Opacity, format!("{to}")),
	])
}

/// Whether the strip's motion is under way (tabs sliding, the fill
/// gliding): the stage warms no pane up meanwhile.
pub(super) const fn moving(app: &Tern) -> bool {
	app.tabbar.motion.is_some()
}

/// Holds the strip's motion where it is over the frame that shows the tab
/// its fill glides to (this one, or the one ending the stage's lag), then
/// runs it on from there: however long that frame takes, the fill pauses
/// rather than skipping ahead. The motion then ends with its last animation
/// rather than on the clock, which no longer matches it.
pub(super) fn hold_motion(app: &mut Tern) {
	let Tern { ui, tabbar, .. } = app;
	let Some(motion) = tabbar.motion.as_mut() else {
		return;
	};
	for &anim in &motion.anims {
		ui.anim_defer_start(anim);
	}
	let end = |anim: AnimId| ui.anim_duration(anim).unwrap_or(0.0);
	let Some(last) = motion
		.anims
		.iter()
		.copied()
		.max_by(|&a, &b| end(a).total_cmp(&end(b)))
	else {
		return;
	};
	if let Some(timer) = motion.timer.take() {
		ui.cancel_timer(timer);
	}
	ui.on_finish(last, end_motion);
}

/// Ends the strip's motion: the fill hands back to the active tab, closed
/// tabs' last frames go.
pub(super) fn end_motion(app: &mut Tern) {
	let Some(motion) = app.tabbar.motion.take() else {
		return;
	};
	if let Some(timer) = motion.timer {
		app.ui.cancel_timer(timer);
	}
	for anim in motion.anims {
		app.ui.anim_cancel(anim);
	}
	for node in motion.nodes {
		app.ui.remove(node);
	}
	app.ui.remove_class(app.tabbar.tabs, "flying");
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use stencil_ui::{InputEvent, Modifiers, Pointer, Ui};

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// Typing fades the float pill and moving the pointer brings it back,
	/// but not a move to where the pointer already rests: Windows repeats
	/// one as the cursor hides for typing, which flashed the pill in and
	/// out with every keystroke.
	#[test]
	fn only_a_real_pointer_move_brings_the_float_pill_back() {
		let settings = Settings { layout: Layout::Float, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1024.0, 600.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		let to = |app: &mut Tern, x: f32, y: f32| {
			let ev = InputEvent::PointerMove { x, y, pointer, mods };
			Ui::handle_input(app, ev);
		};
		to(&mut app, 300.0, 300.0);
		typed(&mut app);
		assert!(app.tabbar.typing, "typing hid the pill");
		to(&mut app, 300.0, 300.0);
		assert!(app.tabbar.typing, "a repeated move where the pointer rests keeps it hidden");
		to(&mut app, 302.0, 300.0);
		assert!(!app.tabbar.typing, "moving the pointer brings it back");
	}

	/// Float's compact terminal takes the bar's strip back while the pill
	/// hides for typing, but never from under window controls sitting in
	/// it: its first row stayed under the traffic lights.
	#[test]
	fn typing_keeps_the_float_terminal_under_window_controls() {
		let settings = Settings { layout: Layout::Float, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1024.0, 600.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let stage = app.stage.root();
		let bar = app.ui.rect(app.tabbar.bar).h;
		typed(&mut app);
		app.ui.update(2000.0);
		assert_eq!(app.ui.rect(stage).y, 0.0, "without controls the terminal takes the strip");
		super::super::csd::force(&mut app, stencil_chrome::controls::Controls::Lights);
		app.ui.update(3000.0);
		assert!(app.tabbar.typing, "the pill stays hidden");
		assert!(bar > 0.0 && app.ui.rect(stage).y >= bar, "the terminal starts under the lights");
	}
}
