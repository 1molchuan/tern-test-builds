//! The needs-attention inbox (⇧⌘I, palette "Show needs-attention
//! inbox"): a glass popover under a bell badge in the chrome listing what
//! panes did out of sight ([`crate::inbox`]) across every tab and session.
//!
//! The badge sits at the end of the `#tabbar` tools ([`badge`]); it
//! carries the count in
//! a pen-orange pip and toggles the popover. The popover groups entries by
//! session (the current one first), one line each: kind icon · tab (and
//! pane) · mono detail, then a repeat count and, outside headless runs, how
//! long ago. ↑↓ (j/k) select, ↵ jumps to the pane (switching tab and
//! session, which clears its entries), ⌫ dismisses one, ⌘⌫ clears all, Esc
//! or a press outside closes it. Nothing is modal: the terminal keeps
//! running underneath and the popover follows the log while open.

use std::{fmt, time::Duration};

use stencil_icons::Icon;
use stencil_kit::Kbd;
use stencil_ui::{Component, Event, EventKind, Key, NodeId, ScrollBlock, css::Property as P, ui};

use super::{Tern, commands::Command, menus, palette, picker, stage};
use crate::{
	inbox::{done_detail, exited_detail},
	session::{Alert, Session, display_path},
};

/// Gap between the badge and the popover, and the popover and the window
/// edge (px).
const GAP: f32 = 6.0;
/// Least distance from the window edge (px).
const EDGE: f32 = 8.0;

/// A mounted count badge.
#[derive(Clone, Copy, Debug, Default)]
struct Badge {
	/// The button.
	button: NodeId,
	/// The count pip (`[hidden]` while nothing needs attention).
	pip:    NodeId,
}

/// One entry as the popover shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
	/// The entry's sequence number.
	seq:    u64,
	/// Its pane.
	pane:   u64,
	/// What happened.
	alert:  Alert,
	/// The tab's title.
	label:  String,
	/// The pane's label, when its tab is split and it says something else.
	sub:    Option<String>,
	/// One line of detail.
	detail: String,
	/// Repeats since the pane was seen.
	count:  u32,
	/// How long ago (live sessions only).
	ago:    Option<String>,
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
	/// The popover; `[hidden]` while closed.
	root:   NodeId,
	/// The entry count beside the title.
	count:  NodeId,
	/// Clear all.
	clear:  NodeId,
	/// The listbox.
	list:   NodeId,
	/// The tab bar badge.
	bar:    Option<Badge>,
	/// Showing.
	open:   bool,
	/// The selected row (index into `rows`).
	sel:    usize,
	/// Row nodes in list order, with the entry's sequence number and pane.
	rows:   Vec<(NodeId, u64, u64)>,
	/// What the list last showed.
	shown:  Option<Vec<Group>>,
	/// The count the badges last showed.
	badged: Option<usize>,
	/// What held focus when it opened (it gets it back on close).
	prev:   Option<NodeId>,
}

/// Mounts the hidden popover into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="inbox" class="tn-ib" role="dialog" aria-label="Needs attention" hidden on:keydown={keydown}>
			<div class="tn-ib-head">
				<span class="tn-ib-t">"Needs attention"</span>
				<span ref=count class="tn-ib-n"/>
				<span class="tn-ib-sp"/>
				<button ref=clear class="tn-ib-clear" title="Clear all  ⌘⌫"
					on:click={|app: &mut Tern, _| clear_all(app)}>"Clear all"</button>
			</div>
			<div ref=list class="tn-ib-list" role="listbox" aria-label="Needs attention" tabindex="0"/>
			<div class="tn-ib-foot">
				<span><Kbd key="↑"/><Kbd key="↓"/>"select"</span>
				<span><Kbd key="↵"/>"go to pane"</span>
				<span><Kbd key="⌫"/>"dismiss"</span>
				<span class="grow"><Kbd key="esc"/>"close"</span>
			</div>
		</div>
	);
	stencil_kit::focus::contain(ui, r.root);
	app.inbox.root = r.root;
	app.inbox.count = r.count;
	app.inbox.clear = r.clear;
	app.inbox.list = r.list;
}

/// Mounts the count badge into `parent` (before `before`, else last).
pub fn badge(app: &mut Tern, parent: NodeId, before: Option<NodeId>) {
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<button class="icon-btn tn-ib-badge" aria-label="Needs attention" aria-haspopup="dialog"
			aria-expanded="false" title={Command::Inbox.title()}
			on:click={|app: &mut Tern, _| toggle(app)}>
			<i:bell/>
			<span ref=pip class="tn-ib-pip" aria-hidden="true" hidden/>
		</button>
	);
	if before.is_some() {
		ui.insert_before(parent, r.root, before);
	}
	app.inbox.bar = Some(Badge { button: r.root, pip: r.pip });
	app.inbox.badged = None;
}

/// The badge, once mounted (the update pill sits before it).
pub fn badge_button(app: &Tern) -> Option<NodeId> {
	app.inbox.bar.map(|badge| badge.button)
}

/// Whether the popover shows.
pub const fn is_open(app: &Tern) -> bool {
	app.inbox.open
}

/// Opens the popover, or closes it when open.
pub fn toggle(app: &mut Tern) {
	if app.inbox.open {
		close(app);
	} else {
		open(app);
	}
}

/// Opens the popover on the newest entry, under the badge of the current
/// layout, with the keyboard in the list.
pub fn open(app: &mut Tern) {
	menus::close(app);
	palette::close(app);
	if picker::is_open(app) {
		picker::cancel(app);
	}
	let (root, list) = (app.inbox.root, app.inbox.list);
	app.inbox.prev = app.ui.focused();
	app.inbox.open = true;
	app.inbox.sel = 0;
	app.inbox.shown = None;
	app.ui.remove_attr(root, "hidden");
	sync(app);
	app.ui.focus(list);
}

/// Closes the popover and gives the keyboard back to what had it before.
pub fn close(app: &mut Tern) {
	let prev = app.inbox.prev.take();
	shut(app, prev);
}

/// Hides the popover and focuses `back` (else the focused pane's grid).
fn shut(app: &mut Tern, back: Option<NodeId>) {
	if !app.inbox.open {
		return;
	}
	app.inbox.open = false;
	app.inbox.prev = None;
	let root = app.inbox.root;
	app.ui.set_attr(root, "hidden", true);
	app.ui.blur();
	app.render();
	stage::return_focus(app, back);
}

/// Closes the popover on a press outside it and its badge (from the
/// document's press handler).
pub fn press_outside(app: &mut Tern, target: NodeId) {
	if !app.inbox.open {
		return;
	}
	let inside = |node: NodeId| node == target || app.ui.ancestors(target).any(|a| a == node);
	if !inside(app.inbox.root) && !app.inbox.bar.is_some_and(|b| inside(b.button)) {
		close(app);
	}
}

/// Syncs the badge's count and, while open, the list and placement.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("inbox_sync").entered();
	let count = app.session.inbox.len();
	if app.inbox.badged != Some(count) {
		let grew = app.inbox.badged.is_some_and(|n| count > n);
		app.inbox.badged = Some(count);
		sync_badges(app, count, grew);
	}
	if let Some(badge) = app.inbox.bar {
		app.ui.toggle_class(badge.button, "on", app.inbox.open);
		app.ui
			.set_attr(badge.button, "aria-expanded", if app.inbox.open { "true" } else { "false" });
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

/// Shows `count` on the badge. The pip pops in when it appears because the
/// count `grew` (shown at once otherwise), then rolls its digits as the
/// count changes.
fn sync_badges(app: &mut Tern, count: usize, grew: bool) {
	let keys = Command::Inbox.shortcut();
	let (title, label) = match count {
		0 => (format!("Nothing needs you  {keys}"), String::from("Needs attention")),
		n => (format!("{n} need attention  {keys}"), format!("Needs attention, {n}")),
	};
	if let Some(badge) = app.inbox.bar {
		let ui = &mut app.ui;
		ui.toggle_class(badge.button, "has", count > 0);
		ui.set_attr(badge.button, "title", title);
		ui.set_attr(badge.button, "aria-label", label);
		let appears = ui.attr(badge.pip, "hidden").is_some();
		ui.set_attr(badge.pip, "hidden", count == 0);
		if count == 0 {
			ui.remove_class(badge.pip, "pop");
			return;
		}
		let text = if count > 99 {
			String::from("99+")
		} else {
			count.to_string()
		};
		ui.set_text(badge.pip, &text);
		if appears {
			ui.clear_glyph_effects(badge.pip);
			ui.toggle_class(badge.pip, "pop", grew);
		}
	}
}

/// The entries grouped by session: the current one first, then the others
/// in switcher order; newest first within each.
fn groups(s: &Session) -> Vec<Group> {
	let order =
		std::iter::once(s.space).chain(s.spaces.iter().map(|sp| sp.id).filter(|&id| id != s.space));
	let mut groups = Vec::new();
	for space in order {
		let rows: Vec<Row> = s
			.inbox
			.entries()
			.iter()
			.filter_map(|e| {
				let tab = s.pane_tab(e.pane).filter(|t| t.space == space)?;
				let pane = s.pane(e.pane)?;
				let label = s.tab_title(tab);
				let own = pane.label();
				let sub = (tab.root.leaves().len() > 1 && own != label).then_some(own);
				Some(Row {
					seq: e.seq,
					pane: e.pane,
					alert: e.alert,
					label,
					sub,
					detail: e.detail.clone(),
					count: e.count,
					ago: e.at.map(|at| ago(at.elapsed())),
				})
			})
			.collect();
		if rows.is_empty() {
			continue;
		}
		let name = s
			.space_of(space)
			.map(|sp| sp.name.clone())
			.unwrap_or_default();
		groups.push(Group { name, current: space == s.space, rows });
	}
	groups
}

/// `now`, `4m`, `2h`, `3d`.
fn ago(d: Duration) -> String {
	match d.as_secs() {
		0..60 => String::from("now"),
		s @ 60..3_600 => format!("{}m", s / 60),
		s @ 3_600..86_400 => format!("{}h", s / 3_600),
		s => format!("{}d", s / 86_400),
	}
}

/// What an alert is, in words (tooltips and details that would only
/// repeat the label).
fn phrase(alert: Alert) -> String {
	match alert {
		Alert::Bell => String::from("Rang the bell"),
		Alert::Done(0) => String::from("Finished"),
		Alert::Done(status) => format!("Failed with {status}"),
		Alert::Exited(status) => format!("Exited with {status}"),
		Alert::Waiting => String::from("Waiting for you"),
		Alert::AgentDone => String::from("Finished its turn"),
	}
}

/// An alert's icon and tone class.
const fn look(alert: Alert) -> (Icon, &'static str) {
	match alert {
		Alert::Bell => (Icon::Bell, "bell"),
		Alert::Done(0) => (Icon::Check, "done"),
		Alert::Done(_) => (Icon::Warn, "failed"),
		Alert::Exited(_) => (Icon::Stop, "failed"),
		Alert::Waiting => (Icon::Message, "waiting"),
		Alert::AgentDone => (Icon::Check, "done"),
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
	ui.set_attr(clear, "disabled", total == 0);
	app.inbox.rows.clear();
	if total == 0 {
		ui!(ui, list =>
			<div class="tn-ib-empty" role="presentation">
				<span class="tn-ib-empty-ic"><i:check/></span>
				<div class="tn-ib-empty-t">"Nothing needs you"</div>
				<div class="tn-ib-empty-s">"Bells, long commands, failed exits and agents waiting on you land here."</div>
			</div>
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

/// One entry row in `host`: icon · label (pane) · detail · count, age ·
/// dismiss. `index` staggers its arrival.
fn mount_row(app: &mut Tern, host: NodeId, row: &Row, index: usize) -> NodeId {
	let (icon, tone) = look(row.alert);
	let what = phrase(row.alert);
	let detail = if row.detail.is_empty() || row.detail == row.label {
		what.clone()
	} else {
		row.detail.clone()
	};
	// Commands and titles are machine strings; phrases and messages prose.
	let mono = row.detail == detail && row.alert != Alert::Waiting;
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tn-ib-row" role="option" aria-selected="false">
			<span ref=ic class="tn-ib-ic" aria-hidden="true"/>
			<span class="tn-ib-lbl">{row.label.clone()}</span>
			<span ref=det class="tn-ib-det">{detail.clone()}</span>
			<span ref=meta class="tn-ib-meta"/>
			<button ref=x class="tn-ib-x" tabindex="-1" aria-label="Dismiss" title="Dismiss  ⌫"><i:x/></button>
		</div>
	);
	ui.add_class(r.ic, tone);
	Component::<Tern>::mount(icon, ui, r.ic);
	ui.toggle_class(r.det, "mono", mono);
	ui.style(r.root).var("--i", index.min(12));
	if let Some(sub) = &row.sub {
		let s = ui!(ui, r.root => <span class="tn-ib-sub">{sub.clone()}</span>).root;
		ui.insert_before(r.root, s, Some(r.det));
	}
	if row.count > 1 {
		ui!(ui, r.meta => <span class="tn-ib-x-n" title="Times since you looked">{format!("×{}", row.count)}</span>);
	}
	if let Some(ago) = &row.ago {
		ui!(ui, r.meta => <span>{ago.clone()}</span>);
	}
	let sub = row
		.sub
		.as_deref()
		.map(|s| format!(" · {s}"))
		.unwrap_or_default();
	ui.set_attr(r.root, "title", format!("{what} · {}{sub} · {detail}", row.label));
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
	if let Some(&(row, ..)) = app.inbox.rows.get(sel) {
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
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
	shut(app, None);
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
	let Some(key) = ev.key.clone() else {
		return;
	};
	let m = ev.mods;
	if key == Key::Escape {
		close(app);
	} else if ev.target != app.inbox.list || m.alt || (m.meta && key != Key::Backspace) {
		return;
	} else {
		match key {
			Key::Down => step(app, 1),
			Key::Char('j') if !m.ctrl => step(app, 1),
			Key::Char('n') if m.ctrl => step(app, 1),
			Key::Up => step(app, -1),
			Key::Char('k') if !m.ctrl => step(app, -1),
			Key::Char('p') if m.ctrl => step(app, -1),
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
			Key::Backspace if m.meta => clear_all(app),
			Key::Backspace | Key::Delete => {
				if let Some(&(_, seq, _)) = app.inbox.rows.get(app.inbox.sel) {
					dismiss(app, seq);
				}
			},
			_ => return,
		}
	}
	ev.prevent();
	ev.stop();
}

/// Puts the popover under the badge, its right edge on the badge's, kept
/// inside the window (above the badge when it would run off the bottom;
/// the top-right corner when no badge shows).
fn place(app: &mut Tern) {
	let root = app.inbox.root;
	let anchor = app
		.inbox
		.bar
		.map(|b| app.ui.rect(b.button))
		.filter(|r| r.w > 0.0 && r.h > 0.0);
	let r = app.ui.rect(root);
	let [vw, vh] = app.ui.viewport;
	let (left, top) = match anchor {
		Some(a) => {
			let below = a.y + a.h + GAP;
			let top = if below + r.h > vh - EDGE {
				(a.y - GAP - r.h).max(EDGE)
			} else {
				below
			};
			(a.x + a.w - r.w, top)
		},
		None => (vw - r.w - EDGE * 2.0, EDGE * 6.0),
	};
	let left = left.min(vw - r.w - EDGE).max(EDGE);
	// The popover follows the font size: its px are at its zoom.
	let zoom = app.ui.current_zoom(root);
	app.ui
		.style(root)
		.set(P::Left, left / zoom)
		.set(P::Top, top / zoom);
}

/// The `alert` world command: an entry on the focused pane, as if it happened
/// out of sight (headless scenarios have no clocks or real agents).
///
/// `alert bell ["<detail>"]`, `alert done <status> "<command>" [<seconds>]`,
/// `alert exited <status>`, `alert waiting "<message>"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seed {
	/// What happened.
	alert: Alert,
	/// The bell's detail, the command line or the message.
	text:  String,
	/// How long the command ran.
	secs:  Option<u64>,
}

impl Seed {
	/// Parses the arguments after `alert`.
	pub fn parse(args: &[&str]) -> Result<Self, String> {
		const USAGE: &str = "alert takes bell [\"<detail>\"], done <status> \"<command>\" \
		                     [<seconds>], exited <status>, waiting \"<message>\" or agent-done";
		let status = |i: usize| -> Result<i32, String> {
			args
				.get(i)
				.and_then(|s| s.parse().ok())
				.ok_or_else(|| String::from(USAGE))
		};
		let text = |i: usize| args.get(i).map(|s| (*s).to_owned());
		let seed = match args.first().copied() {
			Some("bell") if args.len() <= 2 => {
				Self { alert: Alert::Bell, text: text(1).unwrap_or_default(), secs: None }
			},
			Some("done") if (3..=4).contains(&args.len()) => Self {
				alert: Alert::Done(status(1)?),
				text:  text(2).unwrap_or_default(),
				secs:  match args.get(3) {
					Some(s) => Some(s.parse().map_err(|_| String::from(USAGE))?),
					None => None,
				},
			},
			Some("exited") if args.len() == 2 => {
				Self { alert: Alert::Exited(status(1)?), text: String::new(), secs: None }
			},
			Some("waiting") if args.len() == 2 => {
				Self { alert: Alert::Waiting, text: text(1).unwrap_or_default(), secs: None }
			},
			Some("agent-done") if args.len() == 1 => {
				Self { alert: Alert::AgentDone, text: String::new(), secs: None }
			},
			_ => return Err(String::from(USAGE)),
		};
		Ok(seed)
	}

	/// Records the entry on the focused pane.
	pub fn apply(&self, s: &mut Session) -> Result<(), String> {
		let pane = s
			.focused()
			.ok_or_else(|| String::from("no pane has focus"))?;
		let detail = match self.alert {
			Alert::Bell if self.text.is_empty() => pane.label(),
			Alert::AgentDone => pane.label(),
			Alert::Bell | Alert::Waiting => self.text.clone(),
			Alert::Done(status) => done_detail(&self.text, status, self.secs.map(Duration::from_secs)),
			Alert::Exited(status) => exited_detail(status, &display_path(&pane.cwd)),
		};
		let id = pane.id;
		s.record(id, self.alert, detail);
		Ok(())
	}
}

/// Canonical DSL spelling after `alert`; parses back to the same seed.
impl fmt::Display for Seed {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self.alert {
			Alert::Bell if self.text.is_empty() => write!(f, "bell"),
			Alert::Bell => write!(f, "bell {:?}", self.text),
			Alert::Done(status) => {
				write!(f, "done {status} {:?}", self.text)?;
				self.secs.map_or(Ok(()), |s| write!(f, " {s}"))
			},
			Alert::Exited(status) => write!(f, "exited {status}"),
			Alert::Waiting => write!(f, "waiting {:?}", self.text),
			Alert::AgentDone => write!(f, "agent-done"),
		}
	}
}

/// The `inbox` world command: `inbox` opens the popover, `inbox go` goes
/// to the selected entry's pane, `inbox clear` clears all, `inbox close`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
	/// Open it.
	Open,
	/// Go to the selected entry.
	Go,
	/// Clear all.
	Clear,
	/// Close it.
	Close,
}

impl Op {
	/// Parses the arguments after `inbox`.
	pub fn parse(args: &[&str]) -> Result<Self, String> {
		match args {
			[] => Ok(Self::Open),
			["go"] => Ok(Self::Go),
			["clear"] => Ok(Self::Clear),
			["close"] => Ok(Self::Close),
			_ => Err(String::from("inbox takes nothing, go, clear or close")),
		}
	}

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
					return Err(String::from("the inbox is closed or empty"));
				}
			},
			Self::Clear => clear_all(app),
			Self::Close => close(app),
		}
		Ok(())
	}
}

/// Canonical DSL spelling (`inbox …`).
impl fmt::Display for Op {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Open => write!(f, "inbox"),
			Self::Go => write!(f, "inbox go"),
			Self::Clear => write!(f, "inbox clear"),
			Self::Close => write!(f, "inbox close"),
		}
	}
}

/// The inbox for `state`: open, the selected entry and every entry
/// (newest first) with its session.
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
				Alert::AgentDone => ("agent-done", None),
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
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ages_read_at_every_scale() {
		assert_eq!(ago(Duration::from_secs(12)), "now");
		assert_eq!(ago(Duration::from_secs(240)), "4m");
		assert_eq!(ago(Duration::from_secs(7_300)), "2h");
		assert_eq!(ago(Duration::from_hours(72)), "3d");
	}
}
