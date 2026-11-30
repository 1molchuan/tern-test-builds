//! The process monitor on the phone (`styles/procs-phone.css`).
//!
//! The meters become three cards (CPU, Memory, GPU, each with its last
//! minute) that double as sort shortcuts: a tap sorts by that column. Under
//! them a row of chips: Filter (the query once one filters, with its ✕),
//! the sort (a menu of the columns), and Tree / List. Rows are 50px with a
//! 44px disclosure target; the selection's foot, the headers and the bar's
//! controls give way to the action pill ([`super::super::block_pill`]):
//! Pause (sampling freezes, the list with it), the update interval, and
//! `tr!("widgets.procs_phone.updated_live`").
//!
//! A row swiped left shows Quit and Force ([`swipe_move`]): a light impact
//! as they are revealed, a medium one past the point where letting go quits
//! (Quit stretches over the row). The long-press menu is the desktop's row
//! menu, its twin (Quit…, Force Quit…, Stop, Profile, Copy PID, Copy Command
//! Line, Show in Folder).
//!
//! A tap on a row pushes its page ([`open_page`]; Back says "Processes",
//! [`crumbs`]): the process's CPU over the last minute, its facts and its
//! command line (Copy), with Profile, Stop / Continue and the white Quit…
//! in the pill. Quit… asks first in a sheet naming the process, its pid and
//! how many helpers go with it ([`confirm_quit`]); Force Quit is its own red
//! row. The outcome plays a success or error haptic and an ended process's
//! page goes back to the list ([`ended`]).

use std::collections::{HashMap, VecDeque};

use stencil_i18n::tr;
use stencil_kit::{MenuItem, ToastLevel};
use stencil_procs::{Proc, Snapshot, State};
use stencil_sys::process::Signal;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId, Ui,
	css::{Property as P, TransformFn},
	ui,
};

use super::{HISTORY, INTERVALS, Procs, ProcsView, Trace, every_label, facts, profiles, units};
use crate::{
	session::{
		Pane, hosts,
		procs::{Column, ProcsBlock},
	},
	view::{
		Tern,
		block_pill::{self, Act, Pill},
		menus,
		phone_nav::Crumb,
		phone_sheet::{self, Detent, Dismiss, Row, Spec},
		touch::{self, Haptic},
	},
};

/// A row's height on the phone (px).
const ROW: f32 = 50.0;
/// Indent per tree level on the phone (px).
const INDENT: f32 = 20.0;
/// The disclosure's target width at a row's leading edge (px).
const DISCLOSURE: f32 = 44.0;
/// How far a row slides to show Quit and Force (px), where an open swipe
/// rests.
const REVEAL: f32 = 160.0;
/// How much of a row's width a swipe crosses to quit on letting go.
const FULL: f32 = 0.6;
/// How far a finger moves sideways before the row follows it (px).
const SLOP: f32 = 6.0;
/// How long a row takes to settle after a swipe (ms; `.pr-settle`).
const SETTLE_MS: f64 = 420.0;
/// The page's trace height (px).
const PAGE_TRACE_H: f32 = 64.0;
/// A click this soon after a swipe lifted is the swipe's (ms).
const EAT_MS: f64 = 350.0;

/// The phone's parts of one task-manager block.
pub struct Parts {
	/// The phone shell shows (the parts are in use).
	on:      bool,
	/// The chips.
	chips:   Chips,
	/// What the chips last showed: the arrangement and the filter.
	chipped: Option<(ProcsBlock, String)>,
	/// The action pill.
	pill:    Pill,
	/// What the pill last offered.
	pilled:  Option<PillKey>,
	/// The process page, while pushed.
	page:    Option<Page>,
	/// A row being swiped or swiped open.
	swipe:   Option<Swipe>,
	/// When the last swipe lifted (document ms): its click is eaten.
	lifted:  f64,
}

/// The chips under the meters.
struct Chips {
	/// Filter (the query while one filters).
	filter: NodeId,
	/// Its label.
	label:  NodeId,
	/// ✕: clears the filter.
	clear:  NodeId,
	/// The sort.
	sort:   NodeId,
	/// Its label.
	by:     NodeId,
	/// Tree.
	tree:   NodeId,
	/// List.
	list:   NodeId,
}

/// What the pill offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PillKey {
	/// The list: Pause, the interval, `tr!("widgets.procs_phone.updated_live`").
	List {
		/// Sampling is paused.
		paused:   bool,
		/// The interval ([`INTERVALS`] index).
		interval: usize,
	},
	/// A process page: Profile, Stop / Continue, Quit….
	Page {
		/// The process.
		pid:     u32,
		/// It is stopped.
		stopped: bool,
		/// It exited.
		gone:    bool,
	},
}

/// The pushed page of one process.
struct Page {
	/// The process.
	pid:   u32,
	/// Its name.
	name:  String,
	/// `.pr-pin`.
	root:  NodeId,
	/// The header's line under the title (`pid 812`).
	sub:   NodeId,
	/// The trace card's caption (`CPU · last minute`).
	span:  NodeId,
	/// Its value (`3.8%`).
	value: NodeId,
	/// Its trace.
	trace: Trace,
	/// Its CPU samples (percent of a core), oldest first.
	cpu:   VecDeque<f32>,
	/// The facts' values: memory, helpers, user, state, started, threads.
	facts: [NodeId; 6],
	/// The command line.
	cmd:   NodeId,
	/// What the command line shows.
	line:  String,
	/// The last sample it showed.
	seq:   u64,
	/// The process exited.
	gone:  bool,
}

/// A row being swiped, or resting open on Quit and Force.
struct Swipe {
	/// Its process.
	pid:      u32,
	/// The row element.
	row:      NodeId,
	/// `.pr-swl`, once the row moved.
	layer:    Option<NodeId>,
	/// Where the press landed.
	x0:       f32,
	/// Where the press landed, y.
	y0:       f32,
	/// The row's offset when the press landed (0, or −[`REVEAL`] open).
	from:     f32,
	/// Its offset now (px, ≤ 0).
	at:       f32,
	/// The row's width.
	width:    f32,
	/// A finger is down on it.
	held:     bool,
	/// The row follows the finger.
	live:     bool,
	/// It rests open.
	open:     bool,
	/// The light impact played (revealed).
	revealed: bool,
	/// Past the full-swipe point (the medium impact played).
	full:     bool,
	/// Bumped by each settle, so a late timer leaves a newer swipe alone.
	seq:      u32,
}

/// Mounts block `id`'s phone parts: the chips into `chips`, the pill into
/// `root` (hidden off the phone by CSS).
pub fn mount(ui: &mut Ui<Tern>, root: NodeId, chips: NodeId, id: u64) -> Parts {
	let c = ui!(ui, chips =>
		<div class="pr-chrow">
			<button ref=filter class="pr-chip tp-press tp-btn" type="button" aria-label={tr!("widgets.procs_phone.filter")}
				on:click={move |app: &mut Tern, _| filter(app, id)}>
				<i:search/><span ref=label class="pr-chl">{tr!("widgets.procs_phone.filter")}</span>
			</button>
			<button ref=clear class="pr-chip pr-chip-x tp-press tp-btn" type="button"
				aria-label={tr!("widgets.procs_phone.clear_the_filter")} hidden
				on:click={move |app: &mut Tern, _| {
					super::clear_filter(app, id);
					touch::haptic(app, Haptic::Selection);
				}}><i:x/></button>
			<button ref=sort class="pr-chip tp-press tp-btn" type="button"
				on:click={move |app: &mut Tern, ev| sort_menu(app, id, ev.current)}>
				<i:list-ordered/><span ref=by class="pr-chl"/>
			</button>
			<span class="pr-chsp"/>
			<button ref=tree class="pr-chip pr-mode tp-press tp-btn" type="button" aria-label={tr!("widgets.procs_phone.tree")}
				on:click={move |app: &mut Tern, _| set_tree(app, id, true)}>
				<i:tree/><span class="pr-chl">{tr!("widgets.procs_phone.tree")}</span>
			</button>
			<button ref=list class="pr-chip pr-mode tp-press tp-btn" type="button" aria-label={tr!("widgets.procs_phone.list")}
				on:click={move |app: &mut Tern, _| set_tree(app, id, false)}>
				<i:list/><span class="pr-chl">{tr!("widgets.procs_phone.list")}</span>
			</button>
		</div>
	);
	let pill = block_pill::mount(ui, root);
	Parts {
		on: false,
		chips: Chips {
			filter: c.filter,
			label:  c.label,
			clear:  c.clear,
			sort:   c.sort,
			by:     c.by,
			tree:   c.tree,
			list:   c.list,
		},
		chipped: None,
		pill,
		pilled: None,
		page: None,
		swipe: None,
		lifted: f64::NEG_INFINITY,
	}
}

/// Whether the phone shell shows `view` (`on`): on a change the rows are
/// arranged again at the phone's height and indent, the meters become sort
/// buttons, and a page or swipe left over goes.
pub fn set_on(ui: &mut Ui<Tern>, view: &mut ProcsView, on: bool) {
	if view.phone.on == on {
		return;
	}
	view.phone.on = on;
	view.shown = None;
	view.phone.chipped = None;
	view.phone.pilled = None;
	for cells in view.cells.values_mut() {
		cells.forget_indent();
	}
	for (meter, column) in view
		.meters
		.iter()
		.zip([Column::Cpu, Column::Memory, Column::Gpu])
	{
		if on {
			ui.set_attr(meter.root, "role", "button");
			let label = super::table::label(column);
			let label = label.trim_start_matches("% ");
			ui.set_attr(
				meter.root,
				"aria-label",
				tr!("widgets.procs_phone.sort_by_2", label = stencil_i18n::Arg::display(&label),),
			);
		} else {
			ui.remove_attr(meter.root, "role");
			ui.remove_attr(meter.root, "aria-label");
		}
	}
	if !on {
		if let Some(page) = view.phone.page.take() {
			ui.remove(page.root);
		}
		if let Some(swipe) = view.phone.swipe.take() {
			drop_swipe(ui, &swipe);
		}
	}
}

/// The rows' stride: [`ROW`] on the phone, the kit's tree row elsewhere.
pub const fn stride(view: &ProcsView) -> f32 {
	if view.phone.on {
		ROW
	} else {
		stencil_kit::TREE_ROW
	}
}

/// The indent per tree level: [`INDENT`] on the phone, the table's
/// elsewhere.
pub const fn indent(view: &ProcsView) -> f32 {
	if view.phone.on {
		INDENT
	} else {
		super::table::INDENT
	}
}

/// The chips and the pill, as the block's arrangement, the filter, the
/// sampling and the page say.
pub fn sync_bar(ui: &mut Ui<Tern>, view: &mut ProcsView, block: ProcsBlock, procs: &Procs) {
	if !view.phone.on {
		return;
	}
	let id = view.id;
	let chipped = (block, view.query.clone());
	if view.phone.chipped.as_ref() != Some(&chipped) {
		let c = &view.phone.chips;
		let filtering = !view.query.is_empty();
		let typed = ui.input_value(view.filter).trim().to_owned();
		let label = if filtering {
			std::borrow::Cow::Borrowed(typed.as_str())
		} else {
			tr!("widgets.procs_phone.filter")
		};
		ui.set_text(c.label, &label);
		ui.toggle_class(c.filter, "on", filtering);
		ui.set_attr(
			c.filter,
			"aria-label",
			if filtering {
				tr!("widgets.procs_phone.filter_2", label = stencil_i18n::Arg::display(&label))
			} else {
				tr!("widgets.procs_phone.filter").into_owned()
			},
		);
		if filtering {
			ui.remove_attr(c.clear, "hidden");
		} else {
			ui.set_attr(c.clear, "hidden", true);
		}
		let by = super::table::label(block.sort);
		let by = by.trim_start_matches("% ");
		ui.set_text(c.by, by);
		let order = if block.descending {
			tr!("widgets.procs_phone.biggest_first")
		} else {
			tr!("widgets.procs_phone.smallest_first")
		};
		ui.set_attr(
			c.sort,
			"aria-label",
			tr!(
				"widgets.procs_phone.sort_by",
				by = stencil_i18n::Arg::display(&by),
				order = stencil_i18n::Arg::display(&order),
			),
		);
		for (chip, on) in [(c.tree, block.tree), (c.list, !block.tree)] {
			ui.toggle_class(chip, "on", on);
			ui.set_attr(chip, "aria-pressed", if on { "true" } else { "false" });
		}
		view.phone.chipped = Some(chipped);
	}
	let key = match &view.phone.page {
		Some(page) => {
			let p = procs
				.snapshot_of(id)
				.and_then(|s| s.procs.iter().find(|p| p.pid == page.pid).cloned());
			if let Some(page) = &view.phone.page {
				ui.set_text(page.span, &span_label(INTERVALS[procs.interval]));
			}
			PillKey::Page {
				pid:     page.pid,
				stopped: p.as_ref().is_some_and(|p| p.state == State::Stopped),
				gone:    p.is_none(),
			}
		},
		None => PillKey::List { paused: procs.paused, interval: procs.interval },
	};
	if view.phone.pilled == Some(key) {
		return;
	}
	view.phone.pilled = Some(key);
	let acts = match key {
		PillKey::List { paused, interval } => vec![
			Act::new(if paused {
				tr!("widgets.procs_phone.resume")
			} else {
				tr!("widgets.procs_phone.pause")
			})
			.icon(if paused { Icon::Play } else { Icon::Pause })
			.key("pause")
			.on_click(super::toggle_paused),
			Act::new(every_label(INTERVALS[interval]))
				.icon(Icon::Clock)
				.key("interval")
				.on_click(move |app| interval_menu(app, id)),
			Act::note(if paused {
				tr!("widgets.procs_phone.paused")
			} else {
				tr!("widgets.procs_phone.updated_live")
			}),
		],
		PillKey::Page { pid, stopped, gone } => {
			let mut acts = vec![
				Act::new(tr!("widgets.procs_phone.profile"))
					.icon(Icon::Flame)
					.key("profile")
					.off(gone || !profiles(id))
					.on_click(move |app| {
						pick(app, id, pid);
						super::profile_selected(app, id);
					}),
			];
			if !cfg!(windows) {
				acts.push(
					Act::new(if stopped {
						tr!("widgets.procs_phone.continue")
					} else {
						tr!("widgets.procs_phone.stop")
					})
					.icon(if stopped { Icon::Play } else { Icon::Pause })
					.key("stop")
					.off(gone)
					.on_click(move |app| {
						pick(app, id, pid);
						super::pause_selected(app, id);
					}),
				);
			}
			acts.push(
				Act::new(tr!("widgets.procs_phone.quit_3"))
					.primary()
					.key("quit")
					.off(gone)
					.on_click(move |app| confirm_quit(app, id, pid, false))
					.on_hold(move |app| confirm_quit(app, id, pid, true)),
			);
			acts
		},
	};
	block_pill::set(ui, view.phone.pill, acts);
}

/// What the page's trace spans at `ms` per sample (`CPU · last minute`).
fn span_label(ms: u64) -> String {
	let secs = ms * HISTORY as u64 / 1000;
	match secs {
		60 => tr!("widgets.procs_phone.cpu_last_minute").into_owned(),
		s if s % 60 == 0 => {
			tr!("widgets.procs_phone.cpu_last_minutes", value = stencil_i18n::Arg::display(&(s / 60)),)
		},
		s => tr!("widgets.procs_phone.cpu_last_s", s = stencil_i18n::Arg::display(&s)),
	}
}

/// A sample landed: the page's process gets its CPU on the trace and its
/// facts again, or says it exited.
pub fn sampled(ui: &mut Ui<Tern>, view: &mut ProcsView, snap: &Snapshot) {
	let Some(page) = &mut view.phone.page else {
		return;
	};
	if page.seq == snap.seq {
		return;
	}
	page.seq = snap.seq;
	let Some(p) = snap.procs.iter().find(|p| p.pid == page.pid) else {
		if !page.gone {
			page.gone = true;
			ui.set_text(
				page.sub,
				&tr!("widgets.procs_phone.pid_exited", value = stencil_i18n::Arg::display(&page.pid),),
			);
			ui.add_class(page.root, "gone");
		}
		return;
	};
	if page.cpu.len() == HISTORY {
		page.cpu.pop_front();
	}
	page.cpu.push_back(p.cpu);
	fill_page(ui, page, p, snap);
}

/// Shows `p` on `page`: its value and trace, facts and command line.
fn fill_page(ui: &mut Ui<Tern>, page: &mut Page, p: &Proc, snap: &Snapshot) {
	let state = if p.state == State::Stopped {
		" · stopped"
	} else {
		""
	};
	ui.set_text(
		page.sub,
		&tr!(
			"widgets.procs_phone.pid_2",
			value = stencil_i18n::Arg::display(&p.pid),
			state = stencil_i18n::Arg::display(&state),
		),
	);
	ui.set_text(page.value, &format!("{}%", units::share(p.cpu)));
	draw_page(ui, page);
	let helpers = descendants(&snap.procs, p.pid);
	let mut memory = units::size(p.memory);
	if !helpers.is_empty() {
		let all: u64 = p.memory + helpers.iter().map(|&i| snap.procs[i].memory).sum::<u64>();
		memory = tr!(
			"widgets.procs_phone.with_helpers",
			memory = stencil_i18n::Arg::display(&memory),
			value = stencil_i18n::Arg::display(&(units::size(all))),
		);
	}
	let started = if p.started > 0 {
		stencil_time::ago(
			stencil_time::clock::now().as_second(),
			i64::try_from(p.started).unwrap_or(i64::MAX),
			stencil_time::Format::PROSE,
		)
	} else {
		String::from("—")
	};
	let values = [
		memory,
		helpers.len().to_string(),
		p.user.clone().unwrap_or_else(|| String::from("—")),
		String::from(state_label(p.state)),
		started,
		p.threads
			.map_or_else(|| String::from("—"), |t| t.to_string()),
	];
	for (node, value) in page.facts.into_iter().zip(values) {
		ui.set_text(node, &value);
	}
	let line = command_line(p);
	if page.line != line {
		ui.set_text(page.cmd, &line);
		page.line = line;
	}
	ui.set_attr(page.root, "title", facts(p, snap));
}

/// Draws the page's trace: a scale of 100% of a core, or more for a busier
/// process.
fn draw_page(ui: &mut Ui<Tern>, page: &Page) {
	let peak = page.cpu.iter().copied().fold(100.0_f32, f32::max);
	page.trace.draw(ui, page.cpu.iter().map(|c| c / peak));
}

/// The page's trace box took width `width` (its observer); false when
/// `svg` is not its trace.
pub fn page_trace_resized(
	ui: &mut Ui<Tern>,
	view: &mut ProcsView,
	svg: NodeId,
	width: f32,
) -> bool {
	let Some(page) = &mut view.phone.page else {
		return false;
	};
	if page.trace.svg != svg {
		return false;
	}
	if (page.trace.width - width).abs() >= 0.5 {
		page.trace.width = width;
		draw_page(ui, page);
	}
	true
}

/// What a process's state reads as.
fn state_label(state: State) -> std::borrow::Cow<'static, str> {
	match state {
		State::Running => tr!("widgets.procs_phone.running"),
		State::Sleeping => tr!("widgets.procs_phone.sleeping"),
		State::Idle => tr!("widgets.procs_phone.idle"),
		State::Stopped => tr!("widgets.procs_phone.stopped"),
		State::Zombie => tr!("widgets.procs_phone.zombie"),
		State::Other => tr!("widgets.procs_phone.other"),
	}
}

/// `p`'s command line, or its executable's path.
fn command_line(p: &Proc) -> String {
	if p.cmd.is_empty() {
		p.exe.as_ref().map_or_default(|e| e.display().to_string())
	} else {
		p.cmd.join(" ")
	}
}

/// The indexes in `procs` of `pid`'s descendants (its helpers), nearest
/// first.
fn descendants(procs: &[Proc], pid: u32) -> Vec<usize> {
	let mut kids: HashMap<u32, Vec<usize>> = HashMap::new();
	for (i, p) in procs.iter().enumerate() {
		if let Some(parent) = p.parent.filter(|&parent| parent != p.pid) {
			kids.entry(parent).or_default().push(i);
		}
	}
	let mut out = Vec::new();
	let mut queue = VecDeque::from([pid]);
	while let Some(pid) = queue.pop_front() {
		for &i in kids.get(&pid).map_or(&[][..], Vec::as_slice) {
			// a cycle in a racy snapshot ends here
			if out.len() >= procs.len() {
				return out;
			}
			out.push(i);
			queue.push_back(procs[i].pid);
		}
	}
	out
}

/// Selects only `pid` in block `id` (what the page's and the swipe's
/// actions act on).
fn pick(app: &mut Tern, id: u64, pid: u32) {
	if let Some(view) = app.stage.procs_mut(id)
		&& !(view.selected.len() == 1 && view.selected.contains(&pid))
	{
		view.select_only(pid);
		super::resync(app, id);
	}
}

// ------------------------------------------------------------------ chips

/// The Filter chip: the filter field takes the keyboard.
fn filter(app: &mut Tern, id: u64) {
	if let Some(filter) = app.stage.procs(id).map(|v| v.filter) {
		app.ui.focus(filter);
		super::show_find(app, id);
	}
}

/// The sort chip `anchor`: a menu of the columns, a check on the sorted
/// one with its order.
fn sort_menu(app: &mut Tern, id: u64, anchor: NodeId) {
	let block = app
		.session
		.pane(id)
		.and_then(Pane::procs)
		.copied()
		.unwrap_or_default();
	let items = Column::ALL
		.into_iter()
		.map(|column| {
			let mut item = MenuItem::new(super::table::label(column).trim_start_matches("% "))
				.on_click(move |app: &mut Tern| sort(app, id, column));
			if column == block.sort {
				item = item
					.lead(Icon::Check)
					.sub(if block.descending { "↓" } else { "↑" });
			}
			item
		})
		.collect();
	menus::toggle_below(app, anchor, items);
}

/// Sorts block `id` by `column` (again: the other way).
fn sort(app: &mut Tern, id: u64, column: Column) {
	app.session.sort_procs(id, column);
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// A meter card's tap on the phone: sorts by its column.
pub fn sort_by(app: &mut Tern, id: u64, column: Column) {
	if super::super::phone::on(app) {
		sort(app, id, column);
	}
}

/// Tree (`tree`) or List.
fn set_tree(app: &mut Tern, id: u64, tree: bool) {
	if app
		.session
		.pane(id)
		.and_then(Pane::procs)
		.is_some_and(|b| b.tree == tree)
	{
		return;
	}
	app.session.set_procs_tree(id, tree);
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// The pill's interval button: every interval offered, a check on the one
/// sampling.
fn interval_menu(app: &mut Tern, id: u64) {
	let Some(pill) = app.stage.procs(id).map(|v| v.phone.pill.pill) else {
		return;
	};
	let anchor = app.ui.children(pill).iter().copied().find(|&b| {
		app.ui
			.attr(b, "data-key")
			.and_then(|k| k.text())
			.is_some_and(|k| k == "interval")
	});
	let Some(anchor) = anchor else {
		return;
	};
	let items = INTERVALS
		.iter()
		.enumerate()
		.map(|(i, &ms)| {
			let mut item = MenuItem::new(tr!(
				"widgets.procs_phone.every",
				value = stencil_i18n::Arg::display(&(every_label(ms))),
			))
			.on_click(move |app: &mut Tern| {
				app.procs.interval = i;
				touch::haptic(app, Haptic::Selection);
				super::sync(app);
			});
			if i == app.procs.interval {
				item = item.lead(Icon::Check);
			}
			item
		})
		.collect();
	menus::toggle_below(app, anchor, items);
}

// ------------------------------------------------------------------ swipe

/// A primary press on row `pid` of block `id`: on the phone it may become
/// a swipe or a tap ([`tap`]) and selects nothing; false off the phone.
pub fn down(app: &mut Tern, id: u64, pid: u32, ev: &Event) -> bool {
	if !super::super::phone::on(app) {
		return false;
	}
	// The swipe's own buttons take their press.
	if app.ui.closest(ev.target, ".pr-swl").is_some() {
		return true;
	}
	let Some(row) = app.ui.closest(ev.target, ".pr-row") else {
		return true;
	};
	let width = app.ui.rect(row).w;
	let Some(view) = app.stage.procs_mut(id) else {
		return true;
	};
	// Another row's open swipe closes; the same row's is grabbed again.
	if let Some(swipe) = &mut view.phone.swipe {
		if swipe.row == row && swipe.pid == pid {
			swipe.x0 = ev.x;
			swipe.y0 = ev.y;
			swipe.from = swipe.at;
			swipe.held = true;
			swipe.live = false;
			return true;
		}
		close_swipe(app, id);
	}
	if let Some(view) = app.stage.procs_mut(id) {
		view.phone.swipe = Some(Swipe {
			pid,
			row,
			layer: None,
			x0: ev.x,
			y0: ev.y,
			from: 0.0,
			at: 0.0,
			width,
			held: true,
			live: false,
			open: false,
			revealed: false,
			full: false,
			seq: 0,
		});
	}
	true
}

/// The finger moving: sideways the row follows it, Quit and Force coming
/// out from under its trailing edge (a light impact once they show, a
/// medium one past the point where letting go quits).
pub fn swipe_move(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(view) = app.stage.procs_mut(id) else {
		return;
	};
	let Some(swipe) = view.phone.swipe.as_mut().filter(|s| s.held) else {
		return;
	};
	let (dx, dy) = (ev.x - swipe.x0, ev.y - swipe.y0);
	if !swipe.live {
		if dx.abs() < SLOP || dx.abs() < dy.abs() || (dx > 0.0 && swipe.from == 0.0) {
			return;
		}
		swipe.live = true;
	}
	// The press is the swipe's now: the list doesn't pan.
	ev.prevent();
	let row = swipe.row;
	let at = (swipe.from + dx).min(0.0);
	swipe.at = at;
	let revealed = -at >= REVEAL;
	let full = -at >= swipe.width * FULL;
	let feel = if full && !swipe.full {
		Some(Haptic::Medium)
	} else if revealed && !swipe.revealed {
		Some(Haptic::Light)
	} else {
		None
	};
	swipe.revealed |= revealed;
	swipe.full = full;
	let layer = if let Some(layer) = swipe.layer {
		layer
	} else {
		let layer = mount_layer(&mut app.ui, id, row);
		if let Some(swipe) = app.stage.procs_mut(id).and_then(|v| v.phone.swipe.as_mut()) {
			swipe.layer = Some(layer);
		}
		layer
	};
	let ui = &mut app.ui;
	ui.set_pointer_capture(row);
	ui.remove_class(row, "pr-settle");
	ui.add_class(row, "pr-drag");
	ui.style(row)
		.set(P::Transform, TransformFn::translate_x(at));
	ui.style(layer).set(P::Width, (-at).max(REVEAL));
	ui.toggle_class(layer, "full", full);
	if let Some(feel) = feel {
		touch::haptic(app, feel);
	}
}

/// The finger lifted: past the full-swipe point the process is asked to
/// quit; past half of Quit and Force the row rests open on them; else it
/// closes.
pub fn swipe_up(app: &mut Tern, id: u64, ev: &Event) {
	let Some(view) = app.stage.procs_mut(id) else {
		return;
	};
	let Some(swipe) = view.phone.swipe.as_mut().filter(|s| s.held) else {
		return;
	};
	swipe.held = false;
	if !swipe.live {
		if !swipe.open {
			view.phone.swipe = None;
		}
		return;
	}
	swipe.live = false;
	view.phone.lifted = ev.time;
	let (pid, full, at) = (swipe.pid, swipe.full, swipe.at);
	if full {
		close_swipe(app, id);
		pick(app, id, pid);
		confirm_quit(app, id, pid, false);
	} else if -at >= REVEAL / 2.0 {
		settle(app, id, -REVEAL);
	} else {
		close_swipe(app, id);
	}
}

/// The system took the press (the list scrolls): the row goes back.
pub fn swipe_cancel(app: &mut Tern, id: u64) {
	let Some(swipe) = app.stage.procs_mut(id).and_then(|v| v.phone.swipe.as_mut()) else {
		return;
	};
	swipe.held = false;
	if swipe.live {
		swipe.live = false;
		close_swipe(app, id);
	} else if !swipe.open
		&& let Some(view) = app.stage.procs_mut(id)
	{
		view.phone.swipe = None;
	}
}

/// A tap in block `id`'s table on the phone: it closes an open swipe, folds
/// on a parent's disclosure, else pushes the row's page.
pub fn tap(app: &mut Tern, id: u64, ev: &Event) {
	if !super::super::phone::on(app) || app.ui.closest(ev.target, ".pr-swl").is_some() {
		return;
	}
	let Some(view) = app.stage.procs(id) else {
		return;
	};
	if ev.time - view.phone.lifted < EAT_MS {
		return;
	}
	if view.phone.swipe.as_ref().is_some_and(|s| s.open) {
		close_swipe(app, id);
		return;
	}
	let Some((pid, row)) = super::row_under(app, id, ev) else {
		return;
	};
	let Some(node) = app.ui.closest(ev.target, ".pr-row") else {
		return;
	};
	let left = app.ui.rect(node).x;
	let edge = left + 14.0 + f32::from(row.depth) * INDENT + DISCLOSURE;
	if row.kids && ev.x < edge {
		super::fold(app, id, pid, None);
		return;
	}
	open_page(app, id, pid);
}

/// The table scrolled: an open swipe closes.
pub fn scrolled(app: &mut Tern, id: u64) {
	if app
		.stage
		.procs(id)
		.and_then(|v| v.phone.swipe.as_ref())
		.is_some_and(|s| !s.held)
	{
		close_swipe(app, id);
	}
}

/// Mounts Quit and Force under row `row` of block `id`.
fn mount_layer(ui: &mut Ui<Tern>, id: u64, row: NodeId) -> NodeId {
	let l = ui!(ui, row =>
		<div class="pr-swl" role="group" aria-label={tr!("widgets.procs_phone.actions")}>
			<button class="pr-swq" type="button" data-key="swipe-quit"
				on:click={move |app: &mut Tern, ev| swiped(app, id, ev, false)}>
				<i:x/><span>{tr!("widgets.procs_phone.quit")}</span>
			</button>
			<button class="pr-swf" type="button" data-key="swipe-force"
				on:click={move |app: &mut Tern, ev| swiped(app, id, ev, true)}>
				<i:bolt/><span>{tr!("widgets.procs_phone.force")}</span>
			</button>
		</div>
	);
	l.root
}

/// Quit (`force`: Force) under a swiped row of block `id`.
fn swiped(app: &mut Tern, id: u64, ev: &mut Event, force: bool) {
	ev.stop();
	let Some(pid) = app
		.stage
		.procs(id)
		.and_then(|v| v.phone.swipe.as_ref())
		.map(|s| s.pid)
	else {
		return;
	};
	close_swipe(app, id);
	pick(app, id, pid);
	confirm_quit(app, id, pid, force);
}

/// The swiped row of block `id` springs to `at` (−[`REVEAL`]: resting open
/// on Quit and Force).
fn settle(app: &mut Tern, id: u64, at: f32) {
	let Some(swipe) = app.stage.procs_mut(id).and_then(|v| v.phone.swipe.as_mut()) else {
		return;
	};
	swipe.at = at;
	swipe.from = at;
	swipe.open = true;
	swipe.full = false;
	let (row, layer) = (swipe.row, swipe.layer);
	let ui = &mut app.ui;
	ui.remove_class(row, "pr-drag");
	ui.add_class(row, "pr-settle");
	ui.style(row)
		.set(P::Transform, TransformFn::translate_x(at));
	if let Some(layer) = layer {
		ui.style(layer).set(P::Width, REVEAL);
		ui.remove_class(layer, "full");
	}
}

/// Closes block `id`'s swipe: the row springs back, then Quit and Force go.
pub fn close_swipe(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.procs_mut(id) else {
		return;
	};
	let Some(mut swipe) = view.phone.swipe.take() else {
		return;
	};
	if swipe.layer.is_none() {
		return;
	}
	swipe.seq = swipe.seq.wrapping_add(1);
	let (row, layer) = (swipe.row, swipe.layer);
	let ui = &mut app.ui;
	ui.remove_class(row, "pr-drag");
	ui.add_class(row, "pr-settle");
	ui.style(row).clear(P::Transform);
	if let Some(layer) = layer {
		ui.remove_class(layer, "full");
		ui.style(layer).set(P::Width, REVEAL);
	}
	app.ui.after(SETTLE_MS, move |app: &mut Tern| {
		// A new swipe of the same row keeps it.
		let again = app
			.stage
			.procs(id)
			.and_then(|v| v.phone.swipe.as_ref())
			.is_some_and(|s| s.row == row);
		if !again {
			app.ui.remove_class(row, "pr-settle");
			if let Some(layer) = layer {
				app.ui.remove(layer);
			}
		}
	});
}

/// Drops `swipe` at once (rows rearranged under it, the phone shell went).
fn drop_swipe(ui: &mut Ui<Tern>, swipe: &Swipe) {
	for class in ["pr-drag", "pr-settle"] {
		ui.remove_class(swipe.row, class);
	}
	ui.style(swipe.row).clear(P::Transform);
	if let Some(layer) = swipe.layer {
		ui.remove(layer);
	}
}

/// After the rows were filled again: a swipe whose row now shows another
/// process (the rows re-sort with each sample) goes.
pub fn recheck(ui: &mut Ui<Tern>, view: &mut ProcsView, snap: &Snapshot) {
	let Some(swipe) = &view.phone.swipe else {
		return;
	};
	let shows = ui
		.item_index(view.table, swipe.row)
		.and_then(|i| view.rows.get(i))
		.is_some_and(|r| snap.procs[r.at].pid == swipe.pid);
	if !shows && let Some(swipe) = view.phone.swipe.take() {
		drop_swipe(ui, &swipe);
	}
}

/// Swipes the row of `pid` in block `id` open on Quit and Force (the
/// `procs swipe` scenario command).
#[cfg(native)]
pub fn reveal_swipe(app: &mut Tern, id: u64, pid: u32) {
	let Some((view, snap)) = super::view_of(app, id) else {
		return;
	};
	let Some(index) = view.row_of(&snap, pid) else {
		return;
	};
	let table = view.table;
	app.ui
		.reveal_item(table, index, stencil_ui::ScrollBlock::Nearest);
	app.render();
	app.ui.after(0.0, move |app: &mut Tern| {
		let Some(row) = app.ui.item_element(table, index) else {
			return;
		};
		close_swipe(app, id);
		let width = app.ui.rect(row).w;
		let layer = mount_layer(&mut app.ui, id, row);
		if let Some(view) = app.stage.procs_mut(id) {
			view.phone.swipe = Some(Swipe {
				pid,
				row,
				layer: Some(layer),
				x0: 0.0,
				y0: 0.0,
				from: 0.0,
				at: 0.0,
				width,
				held: false,
				live: false,
				open: true,
				revealed: true,
				full: false,
				seq: 0,
			});
		}
		settle(app, id, -REVEAL);
		app.render();
	});
}

// ------------------------------------------------------------------ page

/// Pushes the page of process `pid` of block `id` (a tap on its row): it
/// slides in from the right; Back returns to the list as it was.
pub fn open_page(app: &mut Tern, id: u64, pid: u32) {
	if !super::super::phone::on(app) {
		return;
	}
	close_swipe(app, id);
	pick(app, id, pid);
	let Some((view, snap)) = super::view_of(app, id) else {
		return;
	};
	let Some(p) = snap.procs.iter().find(|p| p.pid == pid) else {
		return;
	};
	if let Some(old) = view.phone.page.take() {
		app.ui.remove(old.root);
	}
	let Some(view) = app.stage.procs_mut(id) else {
		return;
	};
	let root = view.root;
	let ui = &mut app.ui;
	let fact = |ui: &mut Ui<Tern>, group: NodeId, label: &str| {
		ui!(ui, group =>
			<div class="ps-row pr-fact">
				<span class="ps-lbl">{label.to_owned()}</span>
				<span ref=value class="ps-val pr-fv"/>
			</div>
		)
		.value
	};
	let r = ui!(ui, root =>
		<div class="pr-pin pr-in" role="region" aria-label={p.name.clone()}>
			<div class="pr-ph">
				<span class="pr-phs"/>
				<div class="pr-pt">
					<h2 class="pr-pn">{p.name.clone()}</h2>
					<span ref=sub class="pr-ps"/>
				</div>
				<button ref=more class="pr-pmore tp-press tp-btn" type="button" aria-label={tr!("widgets.procs_phone.more")}
					on:click={move |app: &mut Tern, ev| more(app, id, ev.current)}><i:more/></button>
			</div>
			<div ref=scroll class="pr-pscroll">
				<div ref=card class="pr-pcard">
					<div class="pr-pch">
						<span ref=span class="pr-pcl"/>
						<span ref=value class="pr-pcv"/>
					</div>
				</div>
				<h3 class="ps-section">{tr!("widgets.procs_phone.facts")}</h3>
				<div ref=facts class="ps-group" role="group" aria-label={tr!("widgets.procs_phone.facts")}/>
				<div class="pr-pcmdh">
					<h3 class="ps-section">{tr!("widgets.procs_phone.command_line")}</h3>
					<button class="pr-copy tp-press tp-btn" type="button" data-key="copy-cmd"
						on:click={move |app: &mut Tern, _| copy_line(app, id)}>{tr!("widgets.procs_phone.copy")}</button>
				</div>
				<div ref=cmd class="pr-pcmd"/>
			</div>
		</div>
	);
	let trace = Trace::mount(ui, r.card, PAGE_TRACE_H);
	let facts = [
		tr!("widgets.procs_phone.memory"),
		tr!("widgets.procs_phone.helpers"),
		tr!("widgets.procs_phone.user"),
		tr!("widgets.procs_phone.state"),
		tr!("widgets.procs_phone.started"),
		tr!("widgets.procs_phone.threads"),
	]
	.map(|label| fact(ui, r.facts, &label));
	ui.on(r.root, EventKind::AnimationEnd, |app: &mut Tern, ev| {
		if ev.animation.as_deref() == Some("prPush") || ev.animation.as_deref() == Some("prFade") {
			app.ui.remove_class(ev.current, "pr-in");
		}
	});
	let _ = r.scroll;
	let _ = r.more;
	let mut page = Page {
		pid,
		name: p.name.clone(),
		root: r.root,
		sub: r.sub,
		span: r.span,
		value: r.value,
		trace,
		cpu: VecDeque::from([p.cpu]),
		facts,
		cmd: r.cmd,
		line: String::new(),
		seq: snap.seq,
		gone: false,
	};
	fill_page(ui, &mut page, p, &snap);
	view.phone.page = Some(page);
	view.phone.pilled = None;
	app.render();
}

/// The page's ⋯: the row menu for its process.
fn more(app: &mut Tern, id: u64, anchor: NodeId) {
	let Some(pid) = app
		.stage
		.procs(id)
		.and_then(|v| v.phone.page.as_ref())
		.map(|p| p.pid)
	else {
		return;
	};
	pick(app, id, pid);
	let r = app.ui.rect(anchor);
	super::row_menu(app, id, r.max().x, r.max().y);
}

/// Copies the page's command line.
fn copy_line(app: &mut Tern, id: u64) {
	let Some(line) = app
		.stage
		.procs(id)
		.and_then(|v| v.phone.page.as_ref())
		.map(|p| p.line.clone())
		.filter(|l| !l.is_empty())
	else {
		return;
	};
	app.ui.copy(line);
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Success,
		&tr!("widgets.procs_phone.copied_the_command_line"),
		"",
	);
}

/// Closes block `id`'s page: the list shows as it was.
pub fn close_page(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.procs_mut(id) else {
		return;
	};
	let Some(page) = view.phone.page.take() else {
		return;
	};
	view.phone.pilled = None;
	app.ui.remove(page.root);
	super::resync(app, id);
	app.render();
}

/// The levels above where block `id` is: "Processes" under a page.
pub fn crumbs(app: &Tern, id: u64) -> Vec<Crumb> {
	match app.stage.procs(id).and_then(|v| v.phone.page.as_ref()) {
		Some(_) => vec![Crumb { label: String::from(crate::session::procs::TITLE) }],
		None => Vec::new(),
	}
}

/// The name of the process whose page block `id` shows.
pub fn page_name(app: &Tern, id: u64) -> Option<String> {
	app.stage
		.procs(id)?
		.phone
		.page
		.as_ref()
		.map(|p| p.name.clone())
}

/// Processes `pids` were ended: pages showing them go back to the list.
pub fn ended(app: &mut Tern, pids: &[u32]) {
	let ids: Vec<u64> = app
		.stage
		.procs_views()
		.filter(|v| v.phone.page.as_ref().is_some_and(|p| pids.contains(&p.pid)))
		.map(|v| v.id)
		.collect();
	for id in ids {
		close_page(app, id);
	}
}

// ------------------------------------------------------------------ quit

/// Asks whether to quit (`force`: force quit) process `pid` of block `id`
/// and its helpers, in a sheet that says how many go: Quit, and Force Quit
/// in red.
pub fn confirm_quit(app: &mut Tern, id: u64, pid: u32, force: bool) {
	let Some(snap) = app.procs.snapshot_of(id) else {
		return;
	};
	let Some(p) = snap.procs.iter().find(|p| p.pid == pid) else {
		return;
	};
	let own = super::own(id);
	let name = p.name.clone();
	let mut targets: Vec<(u32, String)> = descendants(&snap.procs, pid)
		.into_iter()
		.map(|i| &snap.procs[i])
		.filter(|q| Some(q.pid) != own)
		.map(|q| (q.pid, q.name.clone()))
		.collect();
	let helpers = targets.len();
	// The helpers go first, the deepest first, so none is gone before its
	// signal arrives.
	targets.reverse();
	targets.push((pid, name.clone()));
	let host = hosts::host_of(id);
	let scope = match helpers {
		0 => tr!("widgets.procs_phone.pid", pid = stencil_i18n::Arg::display(&pid)),
		1 => tr!("widgets.procs_phone.pid_and_its_helper", pid = stencil_i18n::Arg::display(&pid)),
		n => tr!(
			"widgets.procs_phone.pid_and_its_helpers",
			pid = stencil_i18n::Arg::display(&pid),
			n = stencil_i18n::Arg::display(&n),
		),
	};
	let message = if own == Some(pid) {
		tr!("widgets.procs_phone.this_is_tern_itself_this_window_closes").into_owned()
	} else if force {
		tr!(
			"widgets.procs_phone.ends_at_once_sigkill_without_saving_anything",
			scope = stencil_i18n::Arg::display(&scope),
		)
	} else {
		tr!(
			"widgets.procs_phone.asks_to_exit_sigterm_unsaved_work_in_may_be_lost",
			scope = stencil_i18n::Arg::display(&scope),
			name = stencil_i18n::Arg::display(&name),
		)
	};
	let title = if force {
		tr!("widgets.procs_phone.force_quit", name = stencil_i18n::Arg::display(&name))
	} else {
		tr!("widgets.procs_phone.quit_2", name = stencil_i18n::Arg::display(&name))
	};
	let spec = Spec::new(title)
		.dismiss(Dismiss::Cancel)
		.at(Detent::Medium)
		.class("pr-quit");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		ui!(ui, parts.page => <p class="pr-qmsg">{message}</p>);
		let group = phone_sheet::group(ui, parts.page, &tr!("widgets.procs_phone.quit"));
		let go = move |sig: Signal| {
			let targets = targets.clone();
			move |app: &mut Tern| {
				phone_sheet::close(app);
				super::signal(app, host, targets.clone(), sig);
			}
		};
		if !force {
			Row::new(tr!("widgets.procs_phone.quit"))
				.icon(Icon::X)
				.key("quit")
				.on_click(go(Signal::Terminate))
				.mount(ui, group);
		}
		Row::new(tr!("widgets.procs_phone.force_quit_sigkill"))
			.icon(Icon::Bolt)
			.key("force")
			.destructive()
			.on_click(go(Signal::Kill))
			.mount(ui, group);
	});
}
