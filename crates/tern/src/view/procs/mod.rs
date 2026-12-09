//! Task-manager blocks: a pane listing the processes of the machine its host
//! runs on, as Activity Monitor or Task Manager does, among the terminals.
//!
//! One sampler per window and machine ([`Procs`]) runs while a task-manager
//! block of that machine shows in the current tab and the window is in sight:
//! on this machine `stencil_procs::Monitor` on its own thread, on a remote host
//! (or a browser tab's host) that host's session daemon
//! ([`crate::daemon::client::ProcsSession`]), which also signals the
//! processes there. Headless runs (shots, `serve`) sample
//! `stencil_procs`' synthetic table instead of this machine, once as a block
//! opens and again only when asked (`procs sample`), so shots never show the
//! machine they run on.
//!
//! Every block draws its machine's latest snapshot: the machine's meters
//! (CPU and GPU with
//! their last minute, memory, load), a list or tree of the
//! processes sorted by any column (the block's [`ProcsBlock`], which the
//! session keeps and every window shares), and the selected processes'
//! details with Quit and Force Quit. The table is an engine virtual
//! container ([`stencil_kit::rows`]): only the
//! rows in view are mounted, refilled when a sample lands. Typing in the
//! table filters it: a glass pill pops up over its bottom-right corner
//! with what was typed and goes once the filter is cleared.
//!
//! Ending a process asks first (a native message box, [`super::ask`]):
//! Quit sends SIGTERM (`TerminateProcess` on Windows), Force Quit SIGKILL.
//! Profile (the row menu, the foot, the palette's Profile process) samples
//! the selected process's call stacks into a profile block beside the
//! table ([`super::profiler`]).
//!
//! | keys (the table focused) | action |
//! |---|---|
//! | ↑↓ Home End ⇞⇟, ⇧ with them | move, extend the selection |
//! | ← → | fold, unfold (tree); ← on a child goes to its parent |
//! | ⌫ / ⌘⌫ | quit / force quit the selected processes (asks first) |
//! | any letter, ⌘F, `/` | the filter pill (a letter starts it); in it ↓ ↵ back to the table, Esc (or erasing the last letter) clears and closes it |
//! | ⌘C | copy the selected rows (id, name, command line) |
//! | Esc | clear the selection |
//!
//! Click selects (⌘ toggles, ⇧ extends), the chevron or a double click
//! folds, a header sorts (again: the other way), the secondary button opens
//! the row menu (quit, stop and continue, copy, reveal the executable, filter
//! to the name); off the rows (meters, column headers, the foot) it opens the
//! pane menu (`stage::procs_press`).

mod phone;
pub(crate) mod table;
pub(crate) mod units;

use std::{
	collections::{HashMap, HashSet, VecDeque},
	fmt::Write as _,
	sync::Arc,
	time::Duration,
};

#[cfg(native)]
use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_kit::{
	Kbds, MenuItem, Segmented, SegmentedHandle, SelectMode, ToastLevel, rows as vrows,
};
use stencil_math::DVec2;
use stencil_procs::{Proc, Snapshot};
use stencil_sys::process::Signal;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Items, Key, NodeId, PointerButton, ScrollBlock, Ui, ui,
};
use stencil_window::grammar::{Grammar, OnOff};

use self::table::{Cells, Fill, Row};
use super::{Tern, menus};
use crate::{
	daemon::{
		client::{Client, ProcsSession},
		procs::ProcsReply,
	},
	session::{
		Pane,
		hosts::{self, HostId},
		procs::{Column, ProcsBlock},
	},
};

/// Samples the meters' traces keep.
const HISTORY: usize = 60;
/// A meter card's trace height (px).
const TRACE_H: f32 = 26.0;
/// The update intervals offered (ms); [`Procs::default`] takes 2 s.
const INTERVALS: [u64; 4] = [500, 1000, 2000, 5000];
/// Rows ⇞⇟ move by when the table has no height yet.
const PAGE_ROWS: usize = 10;
/// Below this width (the sheet's px, as the columns' widths: window px over
/// the block's zoom) a block drops its user, threads and disk columns and
/// its summary (`narrow`).
const NARROW: f32 = 680.0;
/// Below this width (the sheet's px) it also drops the id and GPU columns
/// and keeps only the CPU meter (`tiny`): a picture in picture.
const TINY: f32 = 480.0;
/// How long a remote host's feed stays without a block of it after a plugin
/// or Carly last asked for its processes ([`request`]).
const KEEP: Duration = Duration::from_secs(30);

/// The window's samplers and what they last sampled, one per machine whose
/// processes its blocks show, shared by that machine's blocks.
pub struct Procs {
	/// The window's wake (`Doc::waker`), for this machine's sampler.
	wake:     stencil_thread::Wake,
	/// Each machine's sampler, by host.
	feeds:    HashMap<HostId, Feed>,
	/// The update interval ([`INTERVALS`] index).
	interval: usize,
	/// Sampling paused by hand.
	paused:   bool,
	/// The window was out of sight at the last [`sync`].
	hidden:   bool,
	/// Remote hosts whose feeds stay without a block of them, until when
	/// ([`request`]).
	kept:     HashMap<HostId, web_time::Instant>,
	/// The sample `procs sample` waits for the focused block to show.
	#[cfg(native)]
	awaited:  u64,
}

impl Default for Procs {
	fn default() -> Self {
		Self {
			wake:                   stencil_thread::Wake::Noop,
			feeds:                  HashMap::new(),
			interval:               2,
			paused:                 false,
			hidden:                 false,
			kept:                   HashMap::new(),
			#[cfg(native)]
			awaited:                0,
		}
	}
}

impl Procs {
	/// Hands the samplers the window's wake (`Doc::waker`).
	pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
		for feed in self.feeds.values_mut() {
			if let Source::Here(live) = &mut feed.source {
				live.set_wake(wake.clone());
			}
		}
		self.wake = wake;
	}

	/// Starts or refreshes this machine's sampler without blocking the
	/// window thread; the number of the sample that answers the request
	/// (`None`: this platform samples nothing).
	///
	/// A sampler that has yet to land its first sample is not refreshed: that
	/// sample answers. So every request adds one sample, and a caller that
	/// waits for its answer before asking again sees every sample (the
	/// meters' traces as well), however the sampler thread is scheduled.
	pub fn request_snapshot(&mut self) -> Option<u64> {
		if !stencil_procs::SUPPORTED {
			return None;
		}
		let every = Duration::from_millis(INTERVALS[self.interval]);
		let feed = self.here();
		let newest = feed.latest().map(|s| s.seq);
		feed.run(true, every);
		if newest.is_some() {
			feed.refresh();
		}
		Some(newest.map_or(1, |seq| seq + 1))
	}

	/// Host `host`'s latest process inventory (this machine's for a host on
	/// it), after adopting any newer background sample.
	pub fn latest_snapshot(&mut self, host: HostId) -> Option<&Snapshot> {
		let host = if hosts::on_this_machine(host) {
			hosts::LOCAL
		} else {
			host
		};
		let feed = self.feeds.get_mut(&host)?;
		feed.take();
		feed.snapshot.as_deref()
	}

	/// This machine's feed, its sampler thread made on first use.
	fn here(&mut self) -> &mut Feed {
		let wake = self.wake.clone();
		let feed = self.feeds.entry(hosts::LOCAL).or_default();
		if !matches!(feed.source, Source::Here(_)) {
			#[cfg_attr(
				not(desktop),
				expect(clippy::default_constructed_unit_structs, reason = "the stand-in sampler")
			)]
			let mut live = live::Live::default();
			live.set_wake(wake);
			feed.switch(Source::Here(live));
		}
		feed
	}

	/// The snapshot block `id`'s machine's feed shows.
	fn snapshot_of(&self, id: u64) -> Option<Arc<Snapshot>> {
		self.feeds.get(&hosts::host_of(id))?.snapshot.clone()
	}
}

/// One machine's sampler and what it sampled.
#[derive(Default)]
struct Feed {
	/// Where its samples come from.
	source:   Source,
	/// The snapshot its blocks show.
	snapshot: Option<Arc<Snapshot>>,
	/// The machine's last [`HISTORY`] CPU, GPU and memory shares (0–1).
	history:  VecDeque<[f32; 3]>,
	/// Why its blocks show no processes (the host can't sample them, or
	/// can't be reached), in place of `tr!("widgets.procs.reading_processes`").
	note:     Option<String>,
}

/// Where a feed's samples come from.
#[derive(Default)]
enum Source {
	/// Nowhere (yet): the host is out of reach or cannot sample.
	#[default]
	None,
	/// This machine's sampler thread.
	Here(live::Live),
	/// The host's session daemon.
	Daemon(ProcsSession),
}

impl Feed {
	/// Takes samples from `source` from now on: what the last one sampled
	/// goes (a new source numbers its samples afresh).
	fn switch(&mut self, source: Source) {
		self.source = source;
		self.snapshot = None;
		self.history.clear();
	}

	/// Samples every `every` while `on`, else pauses.
	fn run(&mut self, on: bool, every: Duration) {
		match &mut self.source {
			Source::None => {},
			Source::Here(live) => live.run(on, every),
			Source::Daemon(session) => session.run(on, every),
		}
	}

	/// Samples at once.
	fn refresh(&self) {
		match &self.source {
			Source::None => {},
			Source::Here(live) => live.refresh(),
			Source::Daemon(session) => session.refresh(),
		}
	}

	/// Whether a sample or (from a host's daemon) news arrived since the
	/// last [`Self::take`].
	fn fresh(&self) -> bool {
		let newer = self
			.latest()
			.is_some_and(|l| self.snapshot.as_ref().is_none_or(|s| l.seq > s.seq));
		newer || matches!(&self.source, Source::Daemon(session) if session.has_news())
	}

	/// The source's newest sample.
	fn latest(&self) -> Option<Arc<Snapshot>> {
		match &self.source {
			Source::None => None,
			Source::Here(live) => live.latest(),
			Source::Daemon(session) => session.latest(),
		}
	}

	/// Takes the source's newest snapshot when it is newer than the one
	/// shown; whether it was.
	fn take(&mut self) -> bool {
		let Some(snap) = self.latest() else {
			return false;
		};
		if self.snapshot.as_ref().is_some_and(|s| s.seq >= snap.seq) {
			return false;
		}
		let t = &snap.totals;
		let memory = if t.memory_total == 0 {
			0.0
		} else {
			#[expect(clippy::cast_precision_loss, reason = "a meter's share")]
			let share = t.memory_used as f32 / t.memory_total as f32;
			share
		};
		if self.history.len() == HISTORY {
			self.history.pop_front();
		}
		self
			.history
			.push_back([t.cpu / 100.0, t.gpu.unwrap_or(0.0) / 100.0, memory]);
		self.snapshot = Some(snap);
		true
	}
}

/// Where the sampler runs: desktop builds read processes, the web client
/// and iOS cannot (their blocks say so).
#[cfg(desktop)]
mod live {
	use std::{io, sync::Arc, time::Duration};

	use stencil_procs::{Monitor, Snapshot};
	use stencil_sys::process::Signal;

	/// The sampler thread, while a block shows.
	#[derive(Default)]
	pub struct Live {
		/// The window's wake.
		wake:    stencil_thread::Wake,
		/// The sampler.
		monitor: Option<Monitor>,
		/// What it was last told: sampling, every so often.
		told:    Option<(bool, Duration)>,
	}

	impl Live {
		/// Keeps the window's wake for the sampler.
		pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
			self.wake = wake;
		}

		/// Samples every `interval` while `on`; starts the sampler the first
		/// time (once the window's wake exists).
		pub fn run(&mut self, on: bool, interval: Duration) {
			if self.monitor.is_none() {
				if !on {
					return;
				}
				match Monitor::start(interval, self.wake.clone()) {
					Ok(monitor) => self.monitor = Some(monitor),
					// Tried again on the next run.
					Err(error) => tracing::warn!(%error, "cannot start the process sampler"),
				}
				self.told = Some((true, interval));
				return;
			}
			if self.told == Some((on, interval)) {
				return;
			}
			if let Some(monitor) = &self.monitor {
				monitor.set_interval(interval);
				monitor.set_paused(!on);
			}
			self.told = Some((on, interval));
		}

		/// The newest snapshot.
		pub fn latest(&self) -> Option<Arc<Snapshot>> {
			self.monitor.as_ref()?.latest()
		}

		/// Samples at once (after a process was signaled).
		pub fn refresh(&self) {
			if let Some(monitor) = &self.monitor {
				monitor.refresh();
			}
		}
	}

	/// Sends `signal` to `pid` ([`stencil_procs::signal`]).
	pub fn signal(pid: u32, signal: Signal) -> io::Result<()> {
		stencil_procs::signal(pid, signal)
	}
}

/// Where the sampler runs: desktop builds read processes, the web client
/// and iOS cannot (their blocks say so).
#[cfg(not(desktop))]
mod live {
	use std::{io, sync::Arc, time::Duration};

	use stencil_procs::Snapshot;
	use stencil_sys::process::Signal;

	/// No sampler here.
	#[derive(Default)]
	pub struct Live;

	#[expect(
		clippy::unused_self,
		clippy::needless_pass_by_ref_mut,
		reason = "the desktop sampler's signatures"
	)]
	impl Live {
		/// Nothing samples here.
		pub fn set_wake(&mut self, _wake: stencil_thread::Wake) {}

		/// Nothing samples here.
		pub const fn run(&mut self, _on: bool, _interval: Duration) {}

		/// Never a snapshot.
		pub const fn latest(&self) -> Option<Arc<Snapshot>> {
			None
		}

		/// Nothing samples here.
		pub const fn refresh(&self) {}
	}

	/// This platform signals nothing.
	pub fn signal(_pid: u32, _signal: Signal) -> io::Result<()> {
		Err(io::ErrorKind::Unsupported.into())
	}
}

/// A live trace: the last [`HISTORY`] samples as a line over a faint area,
/// right-aligned and drawn to the width its box has (observed).
struct Trace {
	/// The `<svg>`.
	svg:    NodeId,
	/// The area's path.
	area:   NodeId,
	/// The line's path.
	line:   NodeId,
	/// Its box's width (the sheet's px), once laid out.
	width:  f32,
	/// Its height (px).
	height: f32,
}

impl Trace {
	/// Mounts an empty trace `height` px tall into `parent`; it draws once
	/// its box has a width ([`trace_resized`]).
	fn mount(ui: &mut Ui<Tern>, parent: NodeId, height: f32) -> Self {
		let t = ui!(ui, parent =>
			<svg class="pr-trace" aria-hidden="true">
				<path ref=area class="pr-area" fill="currentColor" fill-opacity="0.14" stroke="none"/>
				<path ref=line class="pr-line" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>
			</svg>
		);
		ui.observe_size(t.root, trace_resized);
		Self { svg: t.root, area: t.area, line: t.line, width: 0.0, height }
	}

	/// Draws `shares` (0–1, oldest first, at most [`HISTORY`]).
	fn draw(&self, ui: &mut Ui<Tern>, shares: impl ExactSizeIterator<Item = f32>) {
		let (w, h) = (f64::from(self.width), f64::from(self.height));
		if w <= 0.0 {
			return;
		}
		let n = shares.len();
		let points: Vec<_> = shares
			.enumerate()
			.map(|(i, share)| {
				let x = stencil_kit::meter::at((HISTORY + i).saturating_sub(n), HISTORY);
				let y = (1.0 + f64::from(share.clamp(0.0, 1.0)) * (h - 2.0)) / h;
				Some(DVec2::new(x, y))
			})
			.collect();
		let (line, area) = stencil_kit::meter::paths(&points, w, h, h);
		ui.set_attr(self.svg, "viewBox", format!("0 0 {w} {h}"));
		ui.set_attr(self.area, "d", area);
		ui.set_attr(self.line, "d", line);
	}
}

/// A meter card in the block's bar: CPU and GPU with their traces, memory
/// with its bar. On the phone a tap sorts by its column.
struct Meter {
	/// `.pr-m`.
	root:  NodeId,
	/// Its value.
	value: NodeId,
	/// What follows the value (memory: `of 128 GB`).
	sub:   NodeId,
	/// Its trace (CPU, GPU).
	trace: Option<Trace>,
	/// Its bar (memory).
	bar:   Option<stencil_kit::MeterHandle>,
}

/// The selection's details under the table.
struct Foot {
	/// `.pr-foot`.
	root:    NodeId,
	/// The program glyph's host.
	icon:    NodeId,
	/// The glyph mounted in `icon`: remounting an unchanged one would
	/// replace its nodes (and their rasters) on every sync.
	glyph:   Option<Icon>,
	/// Name.
	name:    NodeId,
	/// Facts (id, parent, user, state, age, threads).
	facts:   NodeId,
	/// The command line.
	cmd:     NodeId,
	/// Stop or Continue.
	pause:   NodeId,
	/// Profile (one process selected, where processes can be sampled).
	profile: NodeId,
}

/// One task-manager block's mounted view.
pub struct ProcsView {
	/// The block.
	id:       u64,
	/// `.tn-procs`.
	root:     NodeId,
	/// CPU, memory, GPU.
	meters:   [Meter; 3],
	/// Load and the process count.
	summary:  NodeId,
	/// The filter's floating pill (`.on` while it filters or has focus).
	find:     NodeId,
	/// The filter field.
	filter:   NodeId,
	/// How many rows the filter keeps.
	count:    NodeId,
	/// List or tree.
	mode:     SegmentedHandle,
	/// Pause or resume sampling.
	pause:    NodeId,
	/// The glyph mounted in `pause` (Pause or Play).
	paused:   Option<Icon>,
	/// The update interval button.
	speed:    NodeId,
	/// Shared table headers and column geometry.
	heads:    stencil_kit::Table<Tern>,
	/// The scrolling table (focusable: it takes the keys).
	list:     NodeId,
	/// Loading, empty and unavailable messages over the table.
	note:     NodeId,
	/// The rows' virtual container (in `list`).
	table:    NodeId,
	/// Each mounted row's elements, by row element.
	cells:    HashMap<NodeId, Cells>,
	/// The selection's details.
	foot:     Foot,
	/// The phone's parts: chips, the action pill, the process page, a
	/// swipe.
	phone:    phone::Parts,
	/// The rows shown.
	rows:     Vec<Row>,
	/// The filter's text, lowercase.
	query:    String,
	/// The selected processes.
	selected: HashSet<u32>,
	/// The keyboard cursor's process.
	cursor:   Option<u32>,
	/// Where ⇧ extends from.
	anchor:   Option<u32>,
	/// Folded parents (tree).
	shut:     HashSet<u32>,
	/// Bumped by every change of the view's own (filter, folds,
	/// selection): the rows are arranged again.
	edits:    u64,
	/// What the rows were last arranged from: snapshot, block, `edits`.
	shown:    Option<(u64, ProcsBlock, u64)>,
	/// The snapshot the meters last showed.
	metered:  u64,
	/// The headers' last arrangement.
	headed:   Option<ProcsBlock>,
	/// The width the columns were last fitted to (px).
	width:    f32,
}

impl ProcsView {
	/// Whether keyboard focus is inside the block.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Gives the table keyboard focus.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.list);
	}

	/// The processes selected, in table order.
	fn picked<'a>(&self, snap: &'a Snapshot) -> Vec<&'a Proc> {
		self
			.rows
			.iter()
			.map(|r| &snap.procs[r.at])
			.filter(|p| self.selected.contains(&p.pid))
			.collect()
	}

	/// The row showing `pid`.
	fn row_of(&self, snap: &Snapshot, pid: u32) -> Option<usize> {
		self.rows.iter().position(|r| snap.procs[r.at].pid == pid)
	}

	/// Selects only `pid` (cursor and anchor).
	fn select_only(&mut self, pid: u32) {
		self.selected.clear();
		self.selected.insert(pid);
		self.cursor = Some(pid);
		self.anchor = Some(pid);
		self.edits += 1;
	}

	/// Adds or removes `pid` (⌘-click); it becomes cursor and anchor.
	fn toggle(&mut self, pid: u32) {
		if !self.selected.remove(&pid) {
			self.selected.insert(pid);
		}
		self.cursor = Some(pid);
		self.anchor = Some(pid);
		self.edits += 1;
	}

	/// Selects the rows from the anchor to `pid` (⇧-click, ⇧↑↓).
	fn extend(&mut self, snap: &Snapshot, pid: u32) {
		let anchor = *self.anchor.get_or_insert(pid);
		let (Some(a), Some(b)) = (self.row_of(snap, anchor), self.row_of(snap, pid)) else {
			self.select_only(pid);
			return;
		};
		let (lo, hi) = (a.min(b), a.max(b));
		self.selected = self.rows[lo..=hi]
			.iter()
			.map(|r| snap.procs[r.at].pid)
			.collect();
		self.cursor = Some(pid);
		self.edits += 1;
	}
}

/// Mounts task-manager block `id`'s view into its pane body.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, block: ProcsBlock) -> ProcsView {
	let meter = |ui: &mut Ui<Tern>, parent: NodeId, label: &str, column: Column| {
		let r = ui!(ui, parent =>
			<div class="pr-m tp-press" on:click={move |app: &mut Tern, _| phone::sort_by(app, id, column)}>
				<span class="pr-mh">
					<span class="pr-ml">{label.to_owned()}</span>
					<span ref=value class="pr-mv"/>
					<span ref=sub class="pr-mx"/>
				</span>
			</div>
		);
		ui.add_class(r.root, column.code());
		let (trace, bar) = if column == Column::Memory {
			let b = stencil_kit::Meter::new(&tr!("widgets.procs.memory_2"), 0.0).mount(ui, r.root);
			ui.add_class(b.root, "pr-bar");
			(None, Some(b))
		} else {
			(Some(Trace::mount(ui, r.root, TRACE_H)), None)
		};
		Meter { root: r.root, value: r.value, sub: r.sub, trace, bar }
	};
	let r = ui!(ui, body =>
		<div class="tn-procs" role="region" aria-label={tr!("widgets.procs.processes")}>
			<div ref=bar class="pr-bar-row">
				<div ref=meters class="pr-meters"/>
				<span ref=summary class="pr-sum"/>
				<span class="pr-sp"/>
				<span ref=modes class="pr-modes"/>
				<button ref=speed class="btn sm quiet pr-speed" aria-label={tr!("widgets.procs.update_interval")}
					on:click={move |app: &mut Tern, ev| speed_menu(app, ev)}/>
				<button ref=pause class="icon-btn pr-pause"
					on:click={move |app: &mut Tern, _| toggle_paused(app)}/>
			</div>
			<div ref=chips class="pr-chips" role="toolbar" aria-label={tr!("widgets.procs.arrange")}/>
			<div ref=head class="pr-head"/>
			<div class="pr-table">
				<div ref=list class="pr-list" role="grid" aria-label={tr!("widgets.procs.processes")} tabindex="0"
					on:keydown={move |app: &mut Tern, ev| list_key(app, id, ev)}
					on:pointerdown={move |app: &mut Tern, ev| press(app, id, ev)}
					on:pointermove={move |app: &mut Tern, ev| phone::swipe_move(app, id, ev)}
					on:pointerup={move |app: &mut Tern, ev| phone::swipe_up(app, id, ev)}
					on:pointercancel={move |app: &mut Tern, _| phone::swipe_cancel(app, id)}
					on:click={move |app: &mut Tern, ev| phone::tap(app, id, ev)}
					on:scroll={move |app: &mut Tern, _| phone::scrolled(app, id)}
					on:dblclick={move |app: &mut Tern, ev| double_click(app, id, ev)}/>
				<div ref=note class="pr-note"/>
				<div ref=find_host/>
			</div>
			<div ref=foot class="pr-foot">
				<span ref=icon class="pr-fic" aria-hidden="true"/>
				<div class="pr-fmain">
					<div class="pr-ft"><span ref=name class="pr-fn"/><span ref=facts class="pr-ff"/></div>
					<div ref=cmd class="pr-fcmd"/>
				</div>
				<button ref=prof class="btn sm quiet" title={tr!("widgets.procs.sample_its_call_stacks_into_a_flame_graph")}
					on:click={move |app: &mut Tern, _| profile_selected(app, id)}><i:flame/>{tr!("widgets.procs.profile")}</button>
				<button ref=stop class="btn sm quiet"
					on:click={move |app: &mut Tern, _| pause_selected(app, id)}/>
				<button class="btn sm quiet" title={tr!("widgets.procs.quit")}
					on:click={move |app: &mut Tern, _| ask_quit(app, id, false)}>{tr!("widgets.procs.quit_2")}<Kbds keys={&["⌫"]}/></button>
				<button class="btn sm quiet pr-danger" title={tr!("widgets.procs.force_quit")}
					on:click={move |app: &mut Tern, _| ask_quit(app, id, true)}>{tr!("widgets.procs.force_quit_2")}<Kbds keys={&["⌘", "⌫"]}/></button>
			</div>
		</div>
	);
	let find = stencil_kit::SearchField::default()
		.placeholder(tr!("widgets.procs.filter"))
		.label(tr!("widgets.procs.filter_processes"))
		.host_escape()
		.on_input(move |app: &mut Tern, text| set_query(app, id, text))
		.mount(ui, r.find_host);
	ui.add_class(find.root, "pr-find");
	let count = ui.create(stencil_ui::Tag::Span);
	ui.add_class(count, "pr-count");
	ui.append(find.root, count);
	ui.on(find.input, EventKind::KeyDown, move |app: &mut Tern, ev| filter_key(app, id, ev));
	let meters = [
		meter(ui, r.meters, &tr!("widgets.procs.cpu_2"), Column::Cpu),
		meter(ui, r.meters, &tr!("widgets.procs.memory_2"), Column::Memory),
		meter(ui, r.meters, &tr!("widgets.procs.gpu_2"), Column::Gpu),
	];
	let phone = phone::mount(ui, r.root, r.chips, id);
	let mode = Segmented::default()
		.option("list", tr!("widgets.procs.list"))
		.option("tree", tr!("widgets.procs.tree"))
		.value(if block.tree { "tree" } else { "list" })
		.on_change(move |app: &mut Tern, value| {
			app.session.set_procs_tree(id, value == "tree");
			app.render();
		})
		.mount(ui, r.modes);
	// Tab into the closed pill opens it, as typing does.
	ui.on(find.input, EventKind::FocusIn, move |app: &mut Tern, _| show_find(app, id));
	// An empty filter left behind goes (after focus has moved on).
	ui.on(find.input, EventKind::FocusOut, move |app: &mut Tern, _| {
		// The filter lands (felt on the phone, where its chip now says it).
		if app.stage.procs(id).is_some_and(|v| !v.query.is_empty()) {
			super::touch::haptic(app, super::touch::Haptic::Light);
		}
		app.ui.after(0.0, move |app: &mut Tern| show_find(app, id));
	});
	ui.add_class(mode.root, "mode-seg");
	ui.set_attr(mode.root, "aria-label", tr!("widgets.procs.show_as"));
	ui.observe_size(r.root, resized);
	let labels = Column::ALL.map(table::label);
	let columns = table::columns(&labels);
	let table = stencil_kit::Table::mount(
		ui,
		r.head,
		r.list,
		&columns,
		stencil_kit::TREE_ROW,
		Items {
			mount:   Box::new(move |app: &mut Tern, i| mount_row(app, id, i)),
			unmount: Box::new(move |app: &mut Tern, _, node| {
				if let Some(view) = app.stage.procs_mut(id) {
					view.cells.remove(&node);
				}
				app.ui.remove(node);
			}),
		},
		move |app: &mut Tern, col, _| {
			app.session.sort_procs(id, Column::ALL[col]);
			app.render();
		},
	);
	for (column, &head) in Column::ALL.into_iter().zip(&table.headers) {
		ui.add_class(head, column.code());
	}
	let body = table.body;
	let heads = table;
	ProcsView {
		id,
		root: r.root,
		meters,
		summary: r.summary,
		find: find.root,
		filter: find.input,
		count,
		mode,
		pause: r.pause,
		paused: None,
		speed: r.speed,
		heads,
		list: r.list,
		note: r.note,
		table: body,
		cells: HashMap::new(),
		foot: Foot {
			root:    r.foot,
			icon:    r.icon,
			glyph:   None,
			name:    r.name,
			facts:   r.facts,
			cmd:     r.cmd,
			pause:   r.stop,
			profile: r.prof,
		},
		phone,
		rows: Vec::new(),
		query: String::new(),
		selected: HashSet::new(),
		cursor: None,
		anchor: None,
		shut: HashSet::new(),
		edits: 0,
		shown: None,
		metered: 0,
		headed: None,
		width: 0.0,
	}
}

/// Drops columns that don't fit the task-manager block whose root is `root`
/// (`narrow`, `tiny`) as its pane resizes or the font size changes (its
/// size observer, [`Ui::observe_size`]).
fn resized(app: &mut Tern, root: NodeId, size: stencil_ui::gfx::Size) {
	let z = super::zoom::factor(app);
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.procs_views().find(|v| v.root == root) else {
		return;
	};
	// In the sheet's px (`.tn-procs` carries the font size's zoom).
	let width = size.w / z;
	if width <= 0.0 || (width - view.width).abs() < 1.0 {
		return;
	}
	view.width = width;
	ui.toggle_class(view.root, "narrow", width < NARROW);
	ui.toggle_class(view.root, "tiny", width < TINY);
}

/// Opens a task-manager block beside the focused pane; its table takes the
/// keys.
pub fn open(app: &mut Tern) {
	tracing::debug!("task-manager block opening");
	app.session.new_procs();
	app.render();
}

/// Whether the focused pane is a task-manager block.
pub fn focused(app: &Tern) -> bool {
	app.session.focused().is_some_and(|p| p.procs().is_some())
}

/// The update interval chosen.
const fn interval(app: &Tern) -> Duration {
	Duration::from_millis(INTERVALS[app.procs.interval])
}

/// Pauses or resumes this machine's sampler as the window goes out of sight or
/// shows again (an app-frame cause), sampling at once on return.
pub fn tick(app: &mut Tern) {
	if app.procs.hidden != app.ui.occluded() && !app.procs.feeds.is_empty() {
		sync(app);
	}
}

/// Brings every process block's view up to date from its machine's sampler.
///
/// Runs each machine's sampler while a task-manager block of that machine
/// shows in the current tab, the window is in sight and sampling isn't paused
/// (a remote host's session ends once no block of it is left), and takes what
/// they sampled and how signals there went.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("procs_sync").entered();
	let visible = app.session.tab().map_or_default(|t| t.visible());
	let every = interval(app);
	let paused = app.procs.paused;
	// Nobody sees the window: this machine's sampler waits until it shows.
	let hidden = app.ui.occluded();
	app.procs.hidden = hidden;
	// The machines with blocks, and whether one of them shows.
	let mut machines: HashMap<HostId, bool> = HashMap::new();
	for view in app.stage.procs_views_ref() {
		*machines.entry(hosts::host_of(view.id)).or_default() |= visible.contains(&view.id);
	}
	// This machine's sampler stays (paused) for plugins and Carly, as do
	// the remote hosts they asked about lately.
	let now = web_time::Instant::now();
	app.procs.kept.retain(|_, until| *until > now);
	let Procs { feeds, kept, .. } = &mut app.procs;
	feeds.retain(|host, _| {
		*host == hosts::LOCAL || machines.contains_key(host) || kept.contains_key(host)
	});
	if !machines.contains_key(&hosts::LOCAL)
		&& let Some(feed) = app.procs.feeds.get_mut(&hosts::LOCAL)
	{
		feed.run(false, every);
	}
	let asked: Vec<HostId> = app
		.procs
		.kept
		.keys()
		.copied()
		.filter(|host| !machines.contains_key(host))
		.collect();
	for host in asked {
		connect(app, host);
		if let Some(feed) = app.procs.feeds.get_mut(&host) {
			feed.run(false, every);
		}
	}
	for (&host, &shown) in &machines {
		connect(app, host);
		if let Some(feed) = app.procs.feeds.get_mut(&host) {
			let seen = shown && !(hidden && hosts::on_this_machine(host));
			feed.run(seen && !paused, every);
		}
	}
	let mut signaled = Vec::new();
	for feed in app.procs.feeds.values_mut() {
		feed.take();
		let Source::Daemon(session) = &feed.source else {
			continue;
		};
		for news in session.take_news() {
			match news {
				ProcsReply::Signaled { signal, results } => signaled.push((signal, results)),
				ProcsReply::Failed(why) => feed.note = Some(why),
				ProcsReply::Sample(_) | ProcsReply::Vitals(_) | ProcsReply::Load(_) => {},
			}
		}
	}
	for (sig, results) in signaled {
		let results: Vec<_> = results
			.into_iter()
			.map(|(pid, name, refusal)| (pid, name, refusal.map(std::io::Error::from)))
			.collect();
		report(app, sig, &results);
	}
	let on = super::phone::on(app);
	let Tern { ui, session, stage, procs, .. } = app;
	for view in stage.procs_views() {
		let block = session
			.pane(view.id)
			.and_then(Pane::procs)
			.copied()
			.unwrap_or_default();
		phone::set_on(ui, view, on);
		let feed = procs.feeds.get(&hosts::host_of(view.id));
		sync_view(ui, view, block, procs, feed);
	}
}

/// Moves host `host`'s feed's daemon session to its new connection
/// `client` ([`crate::view::reconnect`]).
pub(crate) fn reattach(app: &mut Tern, host: HostId, client: &Client) {
	if let Some(feed) = app.procs.feeds.get_mut(&host)
		&& let Source::Daemon(session) = &mut feed.source
	{
		session.reattach(client);
	}
}

/// Gives host `host`'s feed its source: this machine's sampler thread, else
/// a session with the host's daemon, or a note saying why there is none.
fn connect(app: &mut Tern, host: HostId) {
	if hosts::on_this_machine(host) {
		app.procs.here();
		return;
	}
	let Tern { session, procs, .. } = app;
	let feed = procs.feeds.entry(host).or_default();
	let name = || {
		session.host(host).map_or_else(
			|| tr!("widgets.procs.the_host_2"),
			|h| std::borrow::Cow::Borrowed(h.name.as_str()),
		)
	};
	match session.screen_client(host) {
		Some(client) if client.runs_procs() => {
			if !matches!(feed.source, Source::Daemon(_)) {
				tracing::debug!(host, "process session opening");
				feed.switch(Source::Daemon(client.procs_session()));
				feed.note = None;
			}
		},
		Some(_) => {
			if !matches!(feed.source, Source::None) {
				feed.switch(Source::None);
			}
			let old = super::hosts::too_old(&name(), &tr!("widgets.procs.see_its_processes_here"));
			feed.note = Some(format!("{}. {}", old.title, old.detail));
		},
		// Out of reach: a session keeps its last sample until the link is
		// back.
		None if matches!(feed.source, Source::None) => {
			let state = session.host(host).map_or_else(
				|| tr!("widgets.procs.not_connected").into_owned(),
				|h| h.link.state.describe(),
			);
			feed.note = Some(format!("{}: {state}", name()));
		},
		None => {},
	}
}

/// Starts or refreshes host `host`'s sampler for a plugin's or Carly's
/// reading, without blocking the window thread.
///
/// This machine's sampler for a host on it, else a session with the host's
/// daemon, kept 30 s past the last request when no block of the host shows.
///
/// # Errors
///
/// Why the host's processes can't be read here.
pub fn request(app: &mut Tern, host: HostId) -> Result<(), String> {
	if hosts::on_this_machine(host) {
		return app.procs.request_snapshot().map(|_| ()).ok_or_else(|| {
			tr!("widgets.procs.process_sampling_is_unavailable_on_this_platform").into_owned()
		});
	}
	app.procs.kept.insert(host, web_time::Instant::now() + KEEP);
	connect(app, host);
	let every = interval(app);
	let feed = app.procs.feeds.entry(host).or_default();
	if matches!(feed.source, Source::None) {
		return Err(
			feed.note.clone().unwrap_or_else(|| {
				tr!("widgets.procs.the_host_s_processes_can_t_be_read").into_owned()
			}),
		);
	}
	feed.run(true, every);
	feed.refresh();
	Ok(())
}

/// How long a sampler's first sample may stand alone before [`Rated`] asks
/// for a second.
const RATED_WAIT: Duration = Duration::from_secs(1);

/// A plugin's or Carly's wait for a sample with per-process rates: a
/// sampler's first sample reads every process's CPU as 0, and one over the
/// synthetic table takes a second only when asked.
#[derive(Default)]
pub struct Rated {
	/// When the first sample was first seen alone, and whether a second has
	/// been asked for since.
	alone: Option<(web_time::Instant, bool)>,
}

impl Rated {
	/// Whether host `host`'s latest sample carries rates (`seq` past 1);
	/// asks for a second ([`request`]) once the first has stood alone for
	/// [`RATED_WAIT`].
	pub fn ready(&mut self, app: &mut Tern, host: HostId, now: web_time::Instant) -> bool {
		match app.procs.latest_snapshot(host).map(|s| s.seq) {
			Some(seq) if seq > 1 => true,
			Some(_) => {
				let (seen, asked) = self.alone.get_or_insert((now, false));
				if !*asked && now.duration_since(*seen) >= RATED_WAIT {
					*asked = true;
					// Its failure shows as the caller's timeout.
					let _ = request(app, host);
				}
				false
			},
			None => false,
		}
	}
}

/// Applies a sample or a signal's outcome that landed since the last sync
/// (the sampler's or the connection's wake).
pub fn poll(app: &mut Tern) {
	if app.procs.feeds.values().any(Feed::fresh) {
		sync(app);
	}
}

/// Brings `view` up to date with `block` and its machine's samples
/// (`feed`).
fn sync_view(
	ui: &mut Ui<Tern>,
	view: &mut ProcsView,
	block: ProcsBlock,
	procs: &Procs,
	feed: Option<&Feed>,
) {
	sync_bar(ui, view, block, procs);
	phone::sync_bar(ui, view, block, procs);
	let Some((snap, feed)) = feed.and_then(|f| Some((f.snapshot.as_deref()?, f))) else {
		let text = match feed.and_then(|f| f.note.as_deref()) {
			Some(note) => std::borrow::Cow::Borrowed(note),
			None if hosts::on_this_machine(hosts::host_of(view.id)) && !stencil_procs::SUPPORTED => {
				tr!("widgets.procs.this_window_can_t_see_the_processes_of_the_machine_it_s")
			},
			None => tr!("widgets.procs.reading_processes"),
		};
		ui.set_text(view.note, &text);
		ui.toggle_class(view.root, "noted", true);
		// The next sample (a new source numbers them afresh) arranges the
		// rows again.
		view.shown = None;
		view.metered = 0;
		return;
	};
	if view.metered != snap.seq {
		view.metered = snap.seq;
		sync_meters(ui, view, snap, &feed.history);
		phone::sampled(ui, view, snap);
	}
	let key = (snap.seq, block, view.edits);
	if view.shown == Some(key) {
		return;
	}
	view.shown = Some(key);
	view.rows = table::arrange(&snap.procs, block, &view.query, &view.shut);
	// Processes gone since leave the selection.
	let alive: HashSet<u32> = view.rows.iter().map(|r| snap.procs[r.at].pid).collect();
	view.selected.retain(|pid| alive.contains(pid));
	view.cursor = view.cursor.filter(|pid| alive.contains(pid));
	if !view.query.is_empty() {
		let found = view.rows.iter().filter(|r| !r.context).count();
		ui.set_text(view.count, found.format_into(&mut std::fmt::NumBuffer::new()));
	}
	let empty = view.rows.is_empty();
	ui.toggle_class(view.root, "noted", empty);
	if empty {
		ui.set_text(view.note, &tr!("widgets.procs.no_process_matches_the_filter"));
	}
	ui.set_uniform_items(view.table, view.rows.len(), phone::stride(view));
	refill(ui, view, &snap.procs, None);
	sync_foot(ui, view, snap);
	phone::recheck(ui, view, snap);
}

/// Fills the mounted rows of `view` again from `procs` (`only`: that row
/// element alone, showing that row).
fn refill(ui: &mut Ui<Tern>, view: &mut ProcsView, procs: &[Proc], only: Option<(NodeId, usize)>) {
	let memory = view
		.rows
		.iter()
		.map(|r| procs[r.at].memory)
		.max()
		.unwrap_or(0);
	let own = own(view.id);
	let indent = phone::indent(view);
	let ProcsView { table, cells, rows, selected, cursor, shut, .. } = view;
	let fill = Fill { procs, rows, selected, cursor: *cursor, shut, memory, own, indent };
	if let Some((node, row)) = only {
		if let Some(slot) = cells.get_mut(&node) {
			fill.fill(ui, node, slot, row);
		}
		return;
	}
	for (&node, slot) in cells.iter_mut() {
		if let Some(row) = ui.item_index(*table, node) {
			fill.fill(ui, node, slot, row);
		}
	}
}

/// Builds a row of block `id`'s table for the engine to mount, filled
/// from the latest snapshot.
fn mount_row(app: &mut Tern, id: u64, row: usize) -> NodeId {
	let node = vrows::row(&mut app.ui, "tree-row");
	let snap = app.procs.snapshot_of(id);
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.procs_mut(id) {
		let cells = Fill::create(ui, node, &view.heads.columns);
		view.cells.insert(node, cells);
		if let Some(snap) = snap {
			refill(ui, view, &snap.procs, Some((node, row)));
		}
	}
	node
}

/// Tern's own process among block `id`'s, when they are this machine's.
fn own(id: u64) -> Option<u32> {
	hosts::on_this_machine(hosts::host_of(id)).then(std::process::id)
}

/// Whether block `id`'s processes can be profiled: another host's (its
/// daemon samples them), or this machine's where processes can be sampled.
fn profiles(id: u64) -> bool {
	!hosts::on_this_machine(hosts::host_of(id)) || crate::profiling::SUPPORTED
}

/// The bar's controls: the list/tree switch, pause, the interval, the
/// sort headers.
fn sync_bar(ui: &mut Ui<Tern>, view: &mut ProcsView, block: ProcsBlock, procs: &Procs) {
	let (icon, label) = if procs.paused {
		(Icon::Play, tr!("widgets.procs.resume_updates"))
	} else {
		(Icon::Pause, tr!("widgets.procs.pause_updates"))
	};
	if view.paused != Some(icon) {
		view.paused = Some(icon);
		ui.clear_children(view.pause);
		Component::<Tern>::mount(icon, ui, view.pause);
	}
	ui.set_attr(view.pause, "title", label.clone());
	ui.set_attr(view.pause, "aria-label", label);
	ui.toggle_class(view.pause, "on", procs.paused);
	ui.set_text(view.speed, &every_label(INTERVALS[procs.interval]));
	ui.set_attr(view.speed, "title", tr!("widgets.procs.update_interval"));
	if view.headed == Some(block) {
		return;
	}
	view.headed = Some(block);
	view
		.mode
		.set_value(ui, if block.tree { "tree" } else { "list" });
	ui.toggle_class(view.root, "flat", !block.tree);
	let index = Column::ALL
		.iter()
		.position(|column| *column == block.sort)
		.unwrap_or(0);
	let direction = if block.descending {
		stencil_kit::table::SortDirection::Descending
	} else {
		stencil_kit::table::SortDirection::Ascending
	};
	view.heads.set_sort(ui, Some((index, direction)));
	for (column, &head) in Column::ALL.into_iter().zip(&view.heads.headers) {
		ui.set_attr(
			head,
			"title",
			tr!(
				"widgets.procs.sort_by",
				value = stencil_i18n::Arg::display(&(table::label(column).trim_start_matches("% "))),
			),
		);
	}
}

/// `ms` as the interval button says it (`0.5 s`, `2 s`).
fn every_label(ms: u64) -> String {
	if ms.is_multiple_of(1000) {
		tr!("widgets.procs.s", value = stencil_i18n::Arg::display(&(ms / 1000)))
	} else {
		#[expect(clippy::cast_precision_loss, reason = "a few seconds")]
		let s = ms as f64 / 1000.0;
		tr!("widgets.procs.s_2", s = stencil_i18n::Arg::display(&s))
	}
}

/// The meters: CPU and GPU with their traces, memory with its bar, the
/// load and the process count.
fn sync_meters(ui: &mut Ui<Tern>, view: &ProcsView, snap: &Snapshot, history: &VecDeque<[f32; 3]>) {
	let t = &snap.totals;
	let [cpu, mem, gpu] = &view.meters;
	// The `%` is the meter's CSS, so the text rolls up or down as a number.
	ui.set_text(cpu.value, &format!("{:.0}", t.cpu));
	ui.set_attr(
		cpu.root,
		"title",
		tr!(
			"widgets.procs.cpu_of_cores",
			value1 = format!("{:.1}", t.cpu),
			value2 = stencil_i18n::Arg::display(&(t.cores.len())),
		),
	);
	draw_meters(ui, view, history);
	// Until two samples give the traces width, the CPU and GPU cards show their
	// share as a bar, the way memory does (procs.css `.pr-m.still`).
	let still = history.len() < 2;
	for (meter, share) in [(cpu, t.cpu), (gpu, t.gpu.unwrap_or(0.0))] {
		ui.toggle_class(meter.root, "still", still);
		ui.style(meter.root)
			.var("--p", stencil_ui::css::Length::Percent(share.clamp(0.0, 100.0)));
	}
	let (used, total) = (units::size(t.memory_used), units::size(t.memory_total));
	ui.set_text(mem.value, &used);
	ui.set_text(mem.sub, &tr!("widgets.procs.of_2", total = stencil_i18n::Arg::display(&total)));
	let used = tr!(
		"widgets.procs.of",
		used = stencil_i18n::Arg::display(&used),
		total = stencil_i18n::Arg::display(&total),
	);
	let share = history.back().map_or_default(|h| h[2]);
	if let Some(bar) = mem.bar {
		bar.set_value(ui, f64::from(share));
	}
	ui.toggle_class(
		mem.root,
		"high",
		stencil_kit::meter::level(Some(f64::from(share)), Some(0.9), None).is_some(),
	);
	let swap = if t.swap_total > 0 {
		tr!(
			"widgets.procs.swap_of",
			value1 = stencil_i18n::Arg::display(&(units::size(t.swap_used))),
			value2 = stencil_i18n::Arg::display(&(units::size(t.swap_total))),
		)
	} else {
		String::new()
	};
	ui.set_attr(
		mem.root,
		"title",
		tr!(
			"widgets.procs.memory",
			used = stencil_i18n::Arg::display(&used),
			swap = stencil_i18n::Arg::display(&swap),
		),
	);
	match t.gpu {
		Some(g) => {
			ui.toggle_class(gpu.root, "none", false);
			ui.set_text(gpu.value, &format!("{g:.0}"));
			ui.set_attr(gpu.root, "title", tr!("widgets.procs.gpu", g = format!("{:.1}", g)));
		},
		None => ui.toggle_class(gpu.root, "none", true),
	}
	let mut sum =
		tr!("widgets.procs.processes_3", value = stencil_i18n::Arg::display(&(snap.procs.len())),);
	if let Some([one, five, fifteen]) = t.load {
		let _ = write!(sum, " · load {one:.2} {five:.2} {fifteen:.2}");
	}
	ui.set_text(view.summary, &sum);
	if t.uptime >= 60 {
		ui.set_attr(
			view.summary,
			"title",
			tr!(
				"widgets.procs.up",
				value = stencil_i18n::Arg::display(
					&(stencil_time::ago(
						i64::try_from(t.uptime).unwrap_or(i64::MAX),
						0,
						stencil_time::Format::COMPACT,
					))
				)
			),
		);
	}
}

/// Draws the CPU and GPU cards' traces of `history` (oldest first), a line
/// over a faint area once two samples give it width.
fn draw_meters(ui: &mut Ui<Tern>, view: &ProcsView, history: &VecDeque<[f32; 3]>) {
	let [cpu, _, gpu] = &view.meters;
	if let Some(trace) = &cpu.trace {
		trace.draw(ui, history.iter().map(|h| h[0]));
	}
	if let Some(trace) = &gpu.trace {
		trace.draw(ui, history.iter().map(|h| h[1]));
	}
}

/// A trace's box took a new size (its observer): it draws again to the
/// new width.
fn trace_resized(app: &mut Tern, svg: NodeId, size: stencil_ui::gfx::Size) {
	let z = super::zoom::factor(app);
	let Tern { ui, stage, procs, .. } = app;
	for view in stage.procs_views() {
		let width = size.w / z;
		let meter = view
			.meters
			.iter_mut()
			.filter_map(|m| m.trace.as_mut())
			.find(|t| t.svg == svg);
		if let Some(trace) = meter {
			if (trace.width - width).abs() < 0.5 {
				return;
			}
			trace.width = width;
			if let Some(feed) = procs.feeds.get(&hosts::host_of(view.id)) {
				draw_meters(ui, view, &feed.history);
			}
			return;
		}
		if phone::page_trace_resized(ui, view, svg, width) {
			return;
		}
	}
}

/// The selection's details: one process's name, facts and command line,
/// or how many are selected with their sums.
fn sync_foot(ui: &mut Ui<Tern>, view: &mut ProcsView, snap: &Snapshot) {
	let picked = view.picked(snap);
	let foot = &mut view.foot;
	ui.toggle_class(foot.root, "on", !picked.is_empty());
	let Some(first) = picked.first() else {
		return;
	};
	let icon = table::glyph(first);
	if foot.glyph != Some(icon) {
		foot.glyph = Some(icon);
		ui.clear_children(foot.icon);
		Component::<Tern>::mount(icon, ui, foot.icon);
	}
	let stopped = picked
		.iter()
		.all(|p| p.state == stencil_procs::State::Stopped);
	ui.set_text(
		foot.pause,
		&if stopped {
			tr!("widgets.procs.continue")
		} else {
			tr!("widgets.procs.stop")
		},
	);
	ui.set_attr(
		foot.pause,
		"title",
		if stopped {
			tr!("widgets.procs.continue_the_stopped_processes_sigcont")
		} else {
			tr!("widgets.procs.pause_the_processes_sigstop")
		},
	);
	ui.toggle_class(foot.pause, "none", cfg!(windows));
	ui.toggle_class(foot.profile, "none", picked.len() != 1 || !profiles(view.id));
	if let [p] = picked.as_slice() {
		ui.set_text(foot.name, &p.name);
		ui.set_text(foot.facts, &facts(p, snap));
		let cmd = if p.cmd.is_empty() {
			p.exe.as_ref().map_or_default(|e| e.display().to_string())
		} else {
			p.cmd.join(" ")
		};
		ui.set_text(foot.cmd, &cmd);
		ui.set_attr(foot.cmd, "title", cmd);
		return;
	}
	let cpu: f32 = picked.iter().map(|p| p.cpu).sum();
	let memory: u64 = picked.iter().map(|p| p.memory).sum();
	ui.set_text(
		foot.name,
		&tr!("widgets.procs.processes_3", value = stencil_i18n::Arg::display(&(picked.len())),),
	);
	ui.set_text(
		foot.facts,
		&tr!(
			"widgets.procs.cpu",
			value1 = stencil_i18n::Arg::display(&(units::share(cpu))),
			value2 = stencil_i18n::Arg::display(&(units::size(memory))),
		),
	);
	let names: Vec<&str> = picked.iter().take(12).map(|p| p.name.as_str()).collect();
	ui.set_text(foot.cmd, &names.join(", "));
	ui.set_attr(foot.cmd, "title", names.join(", "));
}

/// One process's facts: id, parent, user, state, age, threads, GPU memory
/// and disk traffic.
fn facts(p: &Proc, snap: &Snapshot) -> String {
	let mut out = vec![tr!("widgets.procs.pid", value = stencil_i18n::Arg::display(&p.pid))];
	if let Some(parent) = p.parent {
		let name = snap
			.procs
			.iter()
			.find(|q| q.pid == parent)
			.map_or_default(|q| format!(" ({})", q.name));
		out.push(tr!(
			"widgets.procs.parent",
			parent = stencil_i18n::Arg::display(&parent),
			name = stencil_i18n::Arg::display(&name),
		));
	}
	if let Some(user) = &p.user {
		out.push(user.clone());
	}
	out.push(
		(match p.state {
			stencil_procs::State::Running => tr!("widgets.procs.state_running"),
			stencil_procs::State::Sleeping => tr!("widgets.procs.state_sleeping"),
			stencil_procs::State::Idle => tr!("widgets.procs.state_idle"),
			stencil_procs::State::Stopped => tr!("widgets.procs.state_stopped"),
			stencil_procs::State::Zombie => tr!("widgets.procs.state_zombie"),
			stencil_procs::State::Other => tr!("widgets.procs.state_other"),
		})
		.into_owned(),
	);
	if p.started > 0 {
		let ago = stencil_time::ago(
			stencil_time::clock::now().as_second(),
			i64::try_from(p.started).unwrap_or(i64::MAX),
			stencil_time::Format::PROSE,
		);
		out.push(tr!("widgets.procs.started", ago = stencil_i18n::Arg::display(&ago)));
	}
	if let Some(n) = p.threads {
		out.push(tr!("widgets.procs.threads", n = stencil_i18n::Arg::display(&n)));
	}
	if let Some(bytes) = p.gpu_memory.filter(|&b| b > 0) {
		out.push(tr!(
			"widgets.procs.gpu_memory",
			value = stencil_i18n::Arg::display(&(units::size(bytes))),
		));
	}
	if p.disk_read + p.disk_write > 0 {
		out.push(tr!(
			"widgets.procs.disk_read_s_write_s",
			value1 = stencil_i18n::Arg::display(&(units::size(p.disk_read))),
			value2 = stencil_i18n::Arg::display(&(units::size(p.disk_write))),
		));
	}
	out.join(" · ")
}

/// The view of block `id` with the snapshot it shows.
fn view_of(app: &mut Tern, id: u64) -> Option<(&mut ProcsView, Arc<Snapshot>)> {
	let snap = app.procs.snapshot_of(id)?;
	Some((app.stage.procs_mut(id)?, snap))
}

/// Re-syncs block `id`'s view after a change of its own.
fn resync(app: &mut Tern, id: u64) {
	let block = app
		.session
		.pane(id)
		.and_then(Pane::procs)
		.copied()
		.unwrap_or_default();
	let Tern { ui, stage, procs, .. } = app;
	if let Some(view) = stage.procs_mut(id) {
		let feed = procs.feeds.get(&hosts::host_of(id));
		sync_view(ui, view, block, procs, feed);
	}
}

/// Scrolls block `id`'s table so its cursor row shows.
fn reveal_cursor(app: &mut Tern, id: u64) {
	let Some(snap) = app.procs.snapshot_of(id) else {
		return;
	};
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.procs_mut(id) else {
		return;
	};
	let Some(row) = view.cursor.and_then(|pid| view.row_of(&snap, pid)) else {
		return;
	};
	ui.reveal_item(view.table, row, ScrollBlock::Nearest);
}

/// The process of the row under `ev` in block `id`'s table, and that row.
fn row_under(app: &mut Tern, id: u64, ev: &Event) -> Option<(u32, Row)> {
	let snap = app.procs.snapshot_of(id)?;
	let Tern { ui, stage, .. } = app;
	let view = stage.procs_mut(id)?;
	let row = *view.rows.get(ui.item_index(view.table, ev.target)?)?;
	Some((snap.procs[row.at].pid, row))
}

/// A press in block `id`'s table: select (⌘ toggles, ⇧ extends), the
/// chevron folds; the secondary button opens the row menu.
fn press(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some((pid, _)) = row_under(app, id, ev) else {
		return;
	};
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if secondary {
		ev.prevent();
		ev.stop();
		let Some(view) = app.stage.procs_mut(id) else {
			return;
		};
		if !view.selected.contains(&pid) {
			view.select_only(pid);
		}
		let list = view.list;
		resync(app, id);
		app.ui.focus(list);
		phone::close_swipe(app, id);
		// A long press lifts the row (silent on the desktop).
		super::touch::haptic(app, super::touch::Haptic::Medium);
		row_menu(app, id, ev.x, ev.y);
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	// On the phone a tap opens the row's page and a sideways drag swipes
	// it ([`phone::tap`], [`phone::swipe_move`]); a press alone selects
	// nothing (a scroll starts with one).
	if phone::down(app, id, pid, ev) {
		return;
	}
	if app.ui.closest(ev.target, ".tw").is_some() {
		ev.prevent();
		fold(app, id, pid, None);
		return;
	}
	let Some((view, snap)) = view_of(app, id) else {
		return;
	};
	match SelectMode::of(ev.mods) {
		SelectMode::Toggle => view.toggle(pid),
		SelectMode::Extend => view.extend(&snap, pid),
		SelectMode::Replace => view.select_only(pid),
	}
	resync(app, id);
}

/// A double click on a row folds or unfolds its children (tree).
fn double_click(app: &mut Tern, id: u64, ev: &Event) {
	if let Some((pid, row)) = row_under(app, id, ev)
		&& row.kids
	{
		fold(app, id, pid, None);
	}
}

/// Folds (`Some(true)`), unfolds (`Some(false)`) or toggles `pid`'s
/// children in block `id`'s tree.
fn fold(app: &mut Tern, id: u64, pid: u32, shut: Option<bool>) {
	let Some(view) = app.stage.procs_mut(id) else {
		return;
	};
	let now = view.shut.contains(&pid);
	let want = shut.unwrap_or(!now);
	if want == now {
		return;
	}
	if want {
		view.shut.insert(pid);
	} else {
		view.shut.remove(&pid);
	}
	view.edits += 1;
	resync(app, id);
}

/// Keys in block `id`'s table (the table in the module docs).
fn list_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let m = ev.mods;
	let Some(list) = app.stage.procs(id).map(|v| v.list) else {
		return;
	};
	let page = {
		// Window px over the rows' (zoomed) stride.
		let h = app.ui.client_size(list).h / super::zoom::factor(app);
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "rows in view")]
		let rows = (h / stencil_kit::TREE_ROW) as usize;
		if rows > 1 { rows - 1 } else { PAGE_ROWS }
	};
	let Some((view, snap)) = view_of(app, id) else {
		return;
	};
	let len = view.rows.len();
	let at = view.cursor.and_then(|pid| view.row_of(&snap, pid));
	let target = |to: usize| to.min(len.saturating_sub(1));
	let goto = match key {
		Key::Up if !m.primary => Some(at.map_or_default(|a| a.saturating_sub(1))),
		Key::Down if !m.primary => Some(at.map_or_default(|a| target(a + 1))),
		Key::Home => Some(0),
		Key::End => Some(target(usize::MAX)),
		Key::PageUp => Some(at.map_or_default(|a| a.saturating_sub(page))),
		Key::PageDown => Some(at.map_or_default(|a| target(a + page))),
		_ => None,
	};
	if let Some(to) = goto.filter(|_| len > 0) {
		let pid = snap.procs[view.rows[to].at].pid;
		if m.shift {
			view.extend(&snap, pid);
		} else {
			view.select_only(pid);
		}
		ev.prevent();
		ev.stop();
		resync(app, id);
		reveal_cursor(app, id);
		return;
	}
	let current = at.map(|a| view.rows[a]);
	match key {
		Key::Left | Key::Right if !m.primary && !m.alt => {
			let Some(r) = current else { return };
			let pid = snap.procs[r.at].pid;
			let shut = view.shut.contains(&pid);
			ev.prevent();
			ev.stop();
			if key == Key::Right {
				if r.kids && shut {
					fold(app, id, pid, Some(false));
				}
				return;
			}
			if r.kids && !shut {
				fold(app, id, pid, Some(true));
				return;
			}
			// A child goes to its parent row.
			let parent = snap.procs[r.at].parent;
			if let Some(parent) = parent.filter(|&p| view.row_of(&snap, p).is_some()) {
				view.select_only(parent);
				resync(app, id);
				reveal_cursor(app, id);
			}
		},
		Key::Backspace | Key::Delete if !view.selected.is_empty() => {
			ev.prevent();
			ev.stop();
			ask_quit(app, id, m.primary);
		},
		Key::Escape if !view.selected.is_empty() => {
			ev.prevent();
			ev.stop();
			view.selected.clear();
			view.anchor = None;
			view.edits += 1;
			resync(app, id);
		},
		Key::Char('/') if !m.primary && !m.secondary => {
			ev.prevent();
			ev.stop();
			focus_filter(app);
		},
		Key::Char(ch) if !m.primary && !m.secondary && !m.alt && !ch.is_control() && ch != ' ' => {
			ev.prevent();
			ev.stop();
			// Typing filters: the pill pops up with the letter, keys go on there.
			let filter = view.filter;
			let text = if m.shift {
				ch.to_uppercase().collect()
			} else {
				ch.to_string()
			};
			app.ui.set_input_value(filter, &text);
			app.ui.focus(filter);
			set_query(app, id, &text);
		},
		_ => {},
	}
}

/// Shows block `id`'s filter pill while it filters or has focus.
fn show_find(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.procs(id) else {
		return;
	};
	let typing = app.ui.focused() == Some(view.filter);
	let on = !view.query.is_empty() || typing;
	let find = view.find;
	app.ui.toggle_class(find, "on", on);
	// The phone shows the field only while it takes the keyboard; the
	// Filter chip says the query once it lands.
	app.ui.toggle_class(find, "typing", typing);
}

/// Clears block `id`'s filter; the pill goes and the table takes the keys.
fn clear_filter(app: &mut Tern, id: u64) {
	let Some((filter, list)) = app.stage.procs(id).map(|v| (v.filter, v.list)) else {
		return;
	};
	app.ui.set_input_value(filter, "");
	app.ui.focus(list);
	set_query(app, id, "");
	show_find(app, id);
}

/// Sets block `id`'s filter to `text`.
fn set_query(app: &mut Tern, id: u64, text: &str) {
	let Some(view) = app.stage.procs_mut(id) else {
		return;
	};
	let query = text.trim().to_lowercase();
	if view.query != query {
		view.query = query;
		view.edits += 1;
		resync(app, id);
		if let Some(view) = app.stage.procs_mut(id) {
			app.ui.set_scroll(view.list, 0.0, 0.0);
		}
	}
	show_find(app, id);
}

/// Keys in the filter: ↓ and ↵ go to the table (its first row when none is
/// selected); Esc clears, then goes back to the table.
fn filter_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let Some(view) = app.stage.procs_mut(id) else {
		return;
	};
	let (filter, list) = (view.filter, view.list);
	match key {
		Key::Down | Key::Enter => {
			ev.prevent();
			ev.stop();
			if let Some((view, snap)) = view_of(app, id)
				&& view.selected.is_empty()
				&& let Some(first) = view.rows.first()
			{
				let pid = snap.procs[first.at].pid;
				view.select_only(pid);
				resync(app, id);
			}
			app.ui.focus(list);
		},
		Key::Escape => {
			ev.prevent();
			ev.stop();
			clear_filter(app, id);
		},
		// Erasing the last letter closes the pill, as typing opened it.
		Key::Backspace if app.ui.input_value(filter).chars().count() <= 1 => {
			ev.prevent();
			ev.stop();
			clear_filter(app, id);
		},
		_ => {},
	}
}

/// Gives the focused task-manager block's filter keyboard focus (⌘F); whether
/// one was focused.
pub fn focus_filter(app: &mut Tern) -> bool {
	let Some(view) = app.session.focus_id().and_then(|id| app.stage.procs(id)) else {
		return false;
	};
	let (id, filter) = (view.id, view.filter);
	app.ui.focus(filter);
	show_find(app, id);
	true
}

/// Copies task-manager block `id`'s selected rows (id, name, command line, one
/// per line); false when it has none selected or its filter holds focus.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let Some(filter) = app.stage.procs(id).map(|v| v.filter) else {
		return false;
	};
	if app.ui.focused() == Some(filter) {
		return false;
	}
	let Some((view, snap)) = view_of(app, id) else {
		return false;
	};
	let lines: Vec<String> = view
		.picked(&snap)
		.iter()
		.map(|p| format!("{}\t{}\t{}", p.pid, p.name, p.cmd.join(" ")))
		.collect();
	if lines.is_empty() {
		return false;
	}
	let count = lines.len();
	app.ui.copy(lines.join("\n"));
	let what =
		tr!("widgets.procs.count_plural_one_copied_process_other_copied_processes", count = count,);
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Success, &what, "");
	true
}

/// The process to profile: the one selected in the focused task-manager
/// block (its host, id and name), where processes can be sampled.
pub fn profile_target(app: &Tern) -> Option<(HostId, u32, String)> {
	let id = app.session.focus_id().filter(|_| focused(app))?;
	if !profiles(id) {
		return None;
	}
	let snap = app.procs.snapshot_of(id)?;
	match app.stage.procs(id)?.picked(&snap).as_slice() {
		[p] => Some((hosts::host_of(id), p.pid, p.name.clone())),
		_ => None,
	}
}

/// Profiles block `id`'s selected process (one) in a profile block beside
/// it.
fn profile_selected(app: &mut Tern, id: u64) {
	if let [(pid, name)] = targets(app, id).as_slice() {
		let (pid, name) = (*pid, name.clone());
		super::profiler::record(app, hosts::host_of(id), pid, &name);
	}
}

/// The selected processes of block `id` as signal targets: id and name.
fn targets(app: &mut Tern, id: u64) -> Vec<(u32, String)> {
	view_of(app, id).map_or_default(|(view, snap)| {
		view
			.picked(&snap)
			.iter()
			.map(|p| (p.pid, p.name.clone()))
			.collect()
	})
}

/// Asks whether to quit (`force`: force quit) block `id`'s selected
/// processes ([`super::ask::quit`]).
fn ask_quit(app: &mut Tern, id: u64, force: bool) {
	let targets = targets(app, id);
	if let [(pid, _)] = targets.as_slice()
		&& super::phone::on(app)
	{
		phone::confirm_quit(app, id, *pid, force);
		return;
	}
	if !targets.is_empty() {
		super::ask::quit(app, hosts::host_of(id), targets, force);
	}
}

/// Stops the selected processes of block `id`, or continues them when all
/// are stopped.
fn pause_selected(app: &mut Tern, id: u64) {
	let Some((view, snap)) = view_of(app, id) else {
		return;
	};
	let picked = view.picked(&snap);
	let stopped = picked
		.iter()
		.all(|p| p.state == stencil_procs::State::Stopped);
	let targets: Vec<(u32, String)> = picked.iter().map(|p| (p.pid, p.name.clone())).collect();
	let sig = if stopped {
		Signal::Continue
	} else {
		Signal::Stop
	};
	signal(app, hosts::host_of(id), targets, sig);
}

/// Sends `sig` to each of `targets` (id, name) on host `host`: here at
/// once, on a remote host through its daemon, which answers how it went
/// ([`report`]). Its sampler samples again at once.
pub fn signal(app: &mut Tern, host: HostId, targets: Vec<(u32, String)>, sig: Signal) {
	let _span =
		tracing::debug_span!("process_signal", host, count = targets.len(), kind = ?sig).entered();
	if hosts::on_this_machine(host) {
		let results: Vec<_> = targets
			.into_iter()
			.map(|(pid, name)| {
				let error = live::signal(pid, sig).err();
				(pid, name, error)
			})
			.collect();
		report(app, sig, &results);
		if let Some(feed) = app.procs.feeds.get(&host) {
			feed.refresh();
		}
		return;
	}
	// The same id here is another process: only the host may signal it.
	if let Some(Source::Daemon(session)) = app.procs.feeds.get(&host).map(|f| &f.source) {
		session.signal(sig, targets);
		return;
	}
	let name = app
		.session
		.host(host)
		.map_or_else(|| tr!("widgets.procs.the_host").into_owned(), |h| h.name.clone());
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Error,
		&tr!("widgets.procs.couldn_t_signal_the_processes"),
		&tr!("widgets.procs.can_t_be_reached", name = stencil_i18n::Arg::display(&name)),
	);
}

/// Says how signaling went (`results`: id, name and the error, if any):
/// one toast for what succeeded, one for each failure.
fn report(app: &mut Tern, sig: Signal, results: &[(u32, String, Option<std::io::Error>)]) {
	let mut done = Vec::new();
	let mut failed = Vec::new();
	for (pid, name, error) in results {
		match error {
			None => done.push(name.as_str()),
			Some(err) => failed.push((name.as_str(), *pid, err)),
		}
	}
	// The outcome, felt on the phone; a process page whose process was
	// ended goes back to the list.
	let ended: Vec<u32> = results
		.iter()
		.filter(|(_, _, error)| error.is_none())
		.map(|(pid, ..)| *pid)
		.collect();
	if matches!(sig, Signal::Terminate | Signal::Kill) {
		phone::ended(app, &ended);
	}
	let feel = if failed.is_empty() {
		super::touch::Haptic::Success
	} else {
		super::touch::Haptic::Error
	};
	super::touch::haptic(app, feel);
	let verb = match sig {
		Signal::Terminate => tr!("widgets.procs.quit_3"),
		Signal::Kill => tr!("widgets.procs.force_quit_3"),
		Signal::Stop => tr!("widgets.procs.stopped"),
		Signal::Continue => tr!("widgets.procs.continued"),
		Signal::Interrupt => tr!("widgets.procs.interrupted"),
		Signal::Hangup => tr!("widgets.procs.hung_up"),
	};
	match done.as_slice() {
		[] => {},
		[one] => {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Success, &format!("{verb} “{one}”"), "");
		},
		many => stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Success,
			&tr!(
				"widgets.procs.processes_2",
				verb = stencil_i18n::Arg::display(&verb),
				value = stencil_i18n::Arg::display(&(many.len())),
			),
			&many.join(", "),
		),
	}
	for (name, pid, err) in failed {
		if err.kind() != std::io::ErrorKind::NotFound {
			tracing::warn!(pid, error = %err, "cannot signal process");
		}
		let why = match err.kind() {
			std::io::ErrorKind::NotFound => tr!("widgets.procs.it_already_exited").into_owned(),
			std::io::ErrorKind::PermissionDenied => {
				tr!("widgets.procs.it_belongs_to_another_user_ending_it_needs_administrato")
					.into_owned()
			},
			std::io::ErrorKind::Unsupported => {
				tr!("widgets.procs.this_system_can_t_send_that_signal").into_owned()
			},
			_ => err.to_string(),
		};
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!(
				"widgets.procs.couldn_t_signal",
				name = stencil_i18n::Arg::display(&name),
				pid = stencil_i18n::Arg::display(&pid),
			),
			&why,
		);
	}
}

/// The row menu over block `id`'s selection at (`x`, `y`).
fn row_menu(app: &mut Tern, id: u64, x: f32, y: f32) {
	let Some((view, snap)) = view_of(app, id) else {
		return;
	};
	let picked = view.picked(&snap);
	let Some(first) = picked.first() else {
		return;
	};
	let one = picked.len() == 1;
	let stopped = picked
		.iter()
		.all(|p| p.state == stencil_procs::State::Stopped);
	let name = first.name.clone();
	// A remote host's executable is no path here.
	let exe = first
		.exe
		.clone()
		.filter(|_| one && hosts::on_this_machine(hosts::host_of(id)));
	let pid = first.pid;
	let cmd = first.cmd.join(" ");
	let mut items = Vec::new();
	if one && profiles(id) {
		items.push(
			MenuItem::new(tr!("widgets.procs.profile"))
				.lead(Icon::Flame)
				.sub(tr!(
					"widgets.procs.s",
					value = stencil_i18n::Arg::display(&(super::profiler::SECONDS))
				))
				.on_click(move |app: &mut Tern| profile_selected(app, id)),
		);
		items.push(MenuItem::separator());
	}
	items.extend([
		MenuItem::new(if one {
			tr!("widgets.procs.quit_2")
		} else {
			tr!("widgets.procs.quit_processes")
		})
		.lead(Icon::X)
		.sub(crate::view::menus::glyphs("⌫"))
		.on_click(move |app: &mut Tern| ask_quit(app, id, false)),
		MenuItem::new(if one {
			tr!("widgets.procs.force_quit_2")
		} else {
			tr!("widgets.procs.force_quit_processes")
		})
		.lead(Icon::Bolt)
		.sub(crate::view::menus::glyphs("⌘⌫"))
		.on_click(move |app: &mut Tern| ask_quit(app, id, true)),
	]);
	if !cfg!(windows) {
		items.push(
			MenuItem::new(if stopped {
				tr!("widgets.procs.continue")
			} else {
				tr!("widgets.procs.stop")
			})
			.lead(if stopped { Icon::Play } else { Icon::Pause })
			.on_click(move |app: &mut Tern| pause_selected(app, id)),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new(if one {
			tr!("widgets.procs.copy")
		} else {
			tr!("widgets.procs.copy_rows")
		})
		.lead(Icon::Copy)
		.sub(crate::view::menus::glyphs("⌘C"))
		.on_click(move |app: &mut Tern| {
			copy(app, id);
		}),
	);
	if one {
		items.push(
			MenuItem::new(tr!("widgets.procs.copy_pid"))
				.lead(Icon::Hash)
				.on_click(move |app: &mut Tern| {
					app.ui.copy(pid.to_string());
				}),
		);
		if !cmd.is_empty() {
			items.push(
				MenuItem::new(tr!("widgets.procs.copy_command_line"))
					.lead(Icon::Terminal)
					.on_click(move |app: &mut Tern| app.ui.copy(cmd.clone())),
			);
		}
	}
	if let Some(exe) = exe {
		items.push(
			MenuItem::new(stencil_platform::reveal_label())
				.lead(Icon::FolderGo)
				.on_click(move |app: &mut Tern| app.system.reveal_path(exe.clone())),
		);
	}
	items.push(MenuItem::separator());
	let filter_to = tr!("widgets.procs.filter_to", name = stencil_i18n::Arg::display(&name));
	items.push(
		MenuItem::new(filter_to)
			.lead(Icon::Funnel)
			.on_click(move |app: &mut Tern| {
				if let Some(view) = app.stage.procs_mut(id) {
					let filter = view.filter;
					app.ui.set_input_value(filter, &name);
				}
				set_query(app, id, &name);
			}),
	);
	menus::open_at(app, x, y, items);
}

/// The update interval menu under the button `ev` pressed.
fn speed_menu(app: &mut Tern, ev: &Event) {
	let items = INTERVALS
		.iter()
		.enumerate()
		.map(|(i, &ms)| {
			let mut item = MenuItem::new(tr!(
				"widgets.procs.every",
				value = stencil_i18n::Arg::display(&(every_label(ms))),
			))
			.on_click(move |app: &mut Tern| {
				app.procs.interval = i;
				sync(app);
			});
			if i == app.procs.interval {
				item = item.lead(Icon::Check);
			}
			item
		})
		.collect();
	menus::toggle_below(app, ev.current, items);
}

/// Pauses or resumes sampling.
fn toggle_paused(app: &mut Tern) {
	app.procs.paused = !app.procs.paused;
	super::touch::haptic(app, super::touch::Haptic::Selection);
	if !app.procs.paused {
		for feed in app.procs.feeds.values() {
			feed.refresh();
		}
	}
	sync(app);
}

/// A `procs` world command: drives task-manager blocks.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Opens a task-manager block beside the focused pane.
	///
	/// Settles once its first sample shows.
	#[op("procs open")]
	Open,
	/// Sorts the focused task-manager block by a column.
	///
	/// The column it already sorts by sorts the other way.
	#[op("procs sort {column}")]
	Sort(Column),
	/// Shows the focused task-manager block's processes as a tree or a list.
	#[op("procs tree {on}")]
	Tree(OnOff),
	/// Filters the focused task-manager block's rows by text.
	///
	/// No text clears the filter.
	#[op("procs filter {text...}")]
	Filter(String),
	/// Selects the focused task-manager block's row of this process (Tern's
	/// own, whatever else of its name runs; the synthetic table's Tern in a
	/// headless run).
	#[op("procs select self")]
	SelectSelf,
	/// Selects the focused task-manager block's first row of a process name.
	#[op("procs select {name}")]
	Select(String),
	/// Opens the row menu over the focused task-manager block's selection.
	#[op("procs menu")]
	Menu,
	/// Asks to quit the focused task-manager block's selected processes.
	///
	/// `force` asks to force quit them.
	#[op("procs quit [force]")]
	Quit {
		/// Force quit (SIGKILL) rather than quit (SIGTERM).
		force: bool,
	},
	/// Pushes the process page of the focused task-manager block's
	/// selected process (the phone's tap on its row).
	#[op("procs page")]
	Page,
	/// Swipes the row of the focused task-manager block's selected process
	/// open on its Quit and Force actions (the phone's swipe left).
	#[op("procs swipe")]
	Swipe,
	/// Samples every so many milliseconds (500, 1000, 2000 or 5000).
	#[op("procs interval {ms}")]
	Interval(u64),
	/// Samples the focused task-manager block's machine now.
	///
	/// Settles once the block shows that sample. Headless runs show the
	/// synthetic process table, sampled only when a block opens and on this
	/// command, whatever the interval.
	#[op("procs sample")]
	Sample,
}

impl Script {
	/// Runs it on the focused task-manager block (`open`: a new one).
	#[cfg(native)]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		const SETTLED_MS: f64 = 450.0;
		if *self == Self::Open {
			open(app);
			return Ok(Settle::Until { done: sampled, then: SETTLED_MS });
		}
		let id = app
			.session
			.focus_id()
			.filter(|_| focused(app))
			.ok_or_else(|| {
				CommandError::Failed(tr!("widgets.procs.no_task_manager_block_has_focus").into_owned())
			})?;
		match self {
			Self::Open => {},
			Self::Sort(column) => app.session.sort_procs(id, *column),
			Self::Tree(on) => app.session.set_procs_tree(id, on.on()),
			Self::Filter(text) => {
				if let Some(view) = app.stage.procs_mut(id) {
					let filter = view.filter;
					app.ui.set_input_value(filter, text);
				}
				set_query(app, id, text);
			},
			Self::Select(_) | Self::SelectSelf => {
				let own = stencil_procs::own_pid();
				let (view, snap) = view_of(app, id).ok_or_else(|| {
					CommandError::Failed(tr!("widgets.procs.no_sample_yet").into_owned())
				})?;
				let pid = view
					.rows
					.iter()
					.map(|r| &snap.procs[r.at])
					.find(|p| match self {
						Self::Select(name) => p.name == *name,
						_ => p.pid == own,
					})
					.map(|p| p.pid)
					.ok_or_else(|| {
						CommandError::Failed(match self {
							Self::Select(name) => {
								tr!("widgets.procs.unknown_row", name = format!("{name:?}"))
							},
							_ => tr!("widgets.procs.no_row_is_this_process").into_owned(),
						})
					})?;
				view.select_only(pid);
				resync(app, id);
				reveal_cursor(app, id);
			},
			Self::Menu => {
				app.render();
				let list = app.stage.procs(id).map(|v| v.list);
				let r = list.map_or_default(|l| app.ui.rect(l));
				row_menu(app, id, r.x + r.w * 0.4, r.y + 40.0);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Quit { force } => ask_quit(app, id, *force),
			Self::Page | Self::Swipe => {
				let (view, snap) = view_of(app, id).ok_or_else(|| {
					CommandError::Failed(tr!("widgets.procs.no_sample_yet").into_owned())
				})?;
				let picked = view.picked(&snap);
				let [p] = picked.as_slice() else {
					return Err(CommandError::Failed(
						tr!("widgets.procs.select_one_process_first").into_owned(),
					));
				};
				let pid = p.pid;
				if *self == Self::Page {
					phone::open_page(app, id, pid);
				} else {
					phone::reveal_swipe(app, id, pid);
				}
			},
			Self::Interval(ms) => {
				app.procs.interval = INTERVALS.iter().position(|i| i == ms).ok_or_else(|| {
					CommandError::Failed(tr!(
						"widgets.procs.no_interval_of_ms",
						ms = stencil_i18n::Arg::display(&ms),
					))
				})?;
				sync(app);
			},
			Self::Sample => {
				let feed = app.procs.feeds.get(&hosts::host_of(id)).ok_or_else(|| {
					CommandError::Failed(tr!("widgets.procs.no_sample_yet").into_owned())
				})?;
				let awaited = feed.latest().map_or(1, |s| s.seq + 1);
				feed.refresh();
				app.procs.awaited = awaited;
				return Ok(Settle::Until { done: resampled, then: SETTLED_MS });
			},
		}
		app.render();
		Ok(Settle::After(SETTLED_MS))
	}
}

/// Whether the focused task-manager block shows the sample `procs sample`
/// asked for.
#[cfg(native)]
fn resampled(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.procs(id))
		.is_some_and(|v| v.metered >= app.procs.awaited)
}

/// Whether the focused task-manager block shows a sample.
#[cfg(native)]
fn sampled(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.procs(id))
		.is_some_and(|v| v.shown.is_some())
}

/// Reads a capped process inventory of host `host` from its background
/// sampler ([`request`]).
pub fn inspect(app: &mut Tern, host: HostId, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;

	let machine = if hosts::on_this_machine(host) {
		app.session.hosts().iter().find(|h| h.is_local())
	} else {
		app.session.host(host)
	}
	.map(|h| h.name.as_str());
	let Some(snapshot) = app.procs.latest_snapshot(host) else {
		return json!({
			"supported": stencil_procs::SUPPORTED,
			"sampled": false,
			"processes": [],
		});
	};
	let totals = json!({
		"cpu": snapshot.totals.cpu,
		"cores": snapshot.totals.cores,
		"memory_used": snapshot.totals.memory_used,
		"memory_total": snapshot.totals.memory_total,
		"swap_used": snapshot.totals.swap_used,
		"swap_total": snapshot.totals.swap_total,
		"gpu": snapshot.totals.gpu,
		"load": snapshot.totals.load,
		"uptime": snapshot.totals.uptime,
	});
	let mut processes: Vec<_> = snapshot.procs.iter().collect();
	processes.sort_by(|a, b| {
		b.cpu
			.total_cmp(&a.cpu)
			.then_with(|| b.memory.cmp(&a.memory))
			.then_with(|| a.pid.cmp(&b.pid))
	});
	let total = processes.len();
	let from = caps.from.unwrap_or(1).saturating_sub(1).min(total);
	fn clip(text: &str, remaining: &mut usize) -> String {
		let text = super::read::prefix(text, *remaining).to_owned();
		*remaining = remaining.saturating_sub(text.chars().count());
		text
	}
	let mut text_remaining = caps.chars;
	let rows: Vec<_> = processes
		.into_iter()
		.skip(from)
		.take(caps.rows)
		.map(|process| {
			let name = clip(&process.name, &mut text_remaining);
			let executable = process
				.exe
				.as_ref()
				.map(|path| clip(&path.to_string_lossy(), &mut text_remaining));
			let user = process
				.user
				.as_deref()
				.map(|user| clip(user, &mut text_remaining));
			let mut command = Vec::new();
			for arg in process.cmd.iter().take(caps.nodes) {
				if text_remaining == 0 {
					break;
				}
				command.push(clip(arg, &mut text_remaining));
			}
			json!({
				"pid": process.pid,
				"parent": process.parent,
				"name": name,
				"executable": executable,
				"command": command,
				"user": user,
				"state": format!("{:?}", process.state).to_lowercase(),
				"cpu": process.cpu,
				"memory": process.memory,
				"gpu": process.gpu,
				"gpu_memory": process.gpu_memory,
				"threads": process.threads,
				"started": process.started,
			})
		})
		.collect();
	json!({
		"supported": true,
		"sampled": true,
		"machine": machine,
		"totals": totals,
		"first": from + 1,
		"total": total,
		"more": total.saturating_sub(from + rows.len()),
		"processes": rows,
	})
}

/// Reads the displayed process arrangement and the latest machine sample.
pub fn read(app: &Tern, id: u64, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	let Some(v) = app.stage.procs(id) else {
		return json!({ "sampled": false, "rows": [] });
	};
	let block = app
		.session
		.pane(id)
		.and_then(Pane::procs)
		.copied()
		.unwrap_or_default();
	let mut selected: Vec<_> = v.selected.iter().copied().collect();
	selected.sort_unstable();
	let snapshot = app.procs.snapshot_of(id);
	let mut value = json!({
		"sampled": v.shown.is_some() && snapshot.is_some(),
		"sort": block.sort.code(), "descending": block.descending,
		"tree": block.tree, "filter": super::read::prefix(&v.query, caps.chars),
		"selected": selected,
		"rows": [],
	});
	let Some(snap) = &snapshot else {
		return value;
	};
	let totals = &snap.totals;
	value["totals"] = json!({
		"cpu": totals.cpu, "cores": totals.cores,
		"memory_used": totals.memory_used, "memory_total": totals.memory_total,
		"swap_used": totals.swap_used, "swap_total": totals.swap_total, "load": totals.load,
	});
	let from = caps.from.unwrap_or(1).saturating_sub(1).min(v.rows.len());
	let shown = v.rows.iter().skip(from).take(caps.rows);
	let rows: Vec<_> = shown
		.filter_map(|row| {
			let p = snap.procs.get(row.at)?;
			Some(json!({
				"pid": p.pid, "parent": p.parent, "name": super::read::prefix(&p.name, caps.chars),
				"user": p.user.as_deref().map(|s| super::read::prefix(s, caps.chars)),
				"state": format!("{:?}", p.state).to_lowercase(),
				"cpu": p.cpu, "memory": p.memory, "threads": p.threads, "depth": row.depth,
			}))
		})
		.collect();
	value["first"] = json!(from + 1);
	value["total"] = json!(v.rows.len());
	value["more"] = json!(v.rows.len().saturating_sub(from + rows.len()));
	value["rows"] = json!(rows);
	value
}

/// Every task-manager block's view for `state.task_manager_blocks[]`:
/// arrangement, filter, rows shown and the selection.
pub fn state(app: &Tern) -> serde_json::Value {
	let blocks: Vec<serde_json::Value> = app
		.stage
		.procs_views_ref()
		.map(|v| {
			let block = app
				.session
				.pane(v.id)
				.and_then(Pane::procs)
				.copied()
				.unwrap_or_default();
			let mut selected: Vec<u32> = v.selected.iter().copied().collect();
			selected.sort_unstable();
			serde_json::json!({
				"id": v.id,
				"sort": block.sort.code(),
				"descending": block.descending,
				"tree": block.tree,
				"filter": v.query,
				"rows": v.rows.len(),
				"selected": selected,
				"sampled": v.shown.is_some(),
			})
		})
		.collect();
	serde_json::json!({
		"blocks": blocks,
		"paused": app.procs.paused,
		"interval_ms": INTERVALS[app.procs.interval],
		"seq": app.procs.feeds.get(&hosts::LOCAL).and_then(|f| f.snapshot.as_ref()).map(|s| s.seq),
	})
}

/// The phone's levels above where block `id` is
/// ([`super::phone_nav`]), root first; empty at its root.
pub fn phone_crumbs(app: &Tern, id: u64) -> Vec<super::phone_nav::Crumb> {
	phone::crumbs(app, id)
}

/// The name of the process whose page block `id` shows on the phone.
pub fn phone_page(app: &Tern, id: u64) -> Option<String> {
	phone::page_name(app, id)
}

/// Goes up `levels` of block `id`'s [`phone_crumbs`].
pub fn phone_pop(app: &mut Tern, id: u64, levels: usize) {
	if levels > 0 {
		phone::close_page(app, id);
	}
}

#[cfg(test)]
mod tests {
	use super::Script;

	#[test]
	fn world_commands_print_back_as_they_parse() {
		for text in [
			"procs open",
			"procs sort memory",
			"procs tree on",
			"procs filter node",
			"procs filter",
			"procs select self",
			"procs select zsh",
			"procs select \"Google Chrome\"",
			"procs menu",
			"procs quit",
			"procs quit force",
			"procs page",
			"procs swipe",
			"procs interval 500",
		] {
			let script: Script = text.parse().expect(text);
			assert_eq!(script.to_string(), text);
		}
		let quoted = "procs filter \"node\"".parse::<Script>();
		assert_eq!(quoted, Ok(Script::Filter(String::from("node"))));
		assert!("procs sort size".parse::<Script>().is_err(), "only the columns it names");
	}
}
