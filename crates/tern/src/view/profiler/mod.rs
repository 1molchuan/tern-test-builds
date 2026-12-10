//! Profile blocks: a process's sampled call stacks as a flame graph among
//! the terminals.
//!
//! The platform's profiler samples them ([`crate::profiling`]:
//! `sample` on macOS, `perf` on Linux, a `DbgHelp` sampler on Windows).
//!
//! A task-manager block's row menu (Profile, or the palette's Profile
//! process) opens a block beside it that records the selected process for
//! up to [`SECONDS`]: a dial counts the time, Stop ends early and keeps what
//! was sampled. The block lives on the process's host. This machine's
//! processes record in this window ([`Profiles`]); another host's in that
//! host's session daemon (a profile session, [`ProfileSession`]), which
//! every window showing the block follows, so any of them may stop it and
//! the recording outlives link drops and tab reloads. The block says when
//! it ends ([`Take`]), so every window reads the file then: through the file
//! hub of the block's host ([`crate::files`], this machine's too), parsing
//! each piece as it arrives ([`profile::Parser`]).
//!
//! The graph ([`flame`]) is an icicle of the call tree, callers above their
//! callees, each box as wide as its share of the samples, siblings heaviest
//! first. Samples that caught a thread parked in a blocking wait are hidden
//! unless Show idle is on, so the graph is what ran. Top down or bottom up
//! (the innermost functions first, their callers under them); one thread or
//! all of them. The functions sheet lists every function by self time (or
//! total); picking one lights its every call in the graph. The search
//! lights matching functions and says what share of the samples they take.
//!
//! | keys (the graph focused) | action |
//! |---|---|
//! | ← → | the previous, next box on the row |
//! | ↑ ↓ | the caller, the heaviest callee |
//! | ⏎, double click | zoom into the selected box |
//! | Esc | the picked function, the search, one zoom level, the selection, in that order |
//! | 0 | the whole profile |
//! | i | top down ⇄ bottom up |
//! | / ⌘F | the search |
//! | ⌘C | copy the selected function's name |
//!
//! Scrolling moves through the rows and, zoomed in, sideways; ⌘ or a pinch
//! zooms around the pointer. The secondary button on a box opens its menu.

mod flame;
mod functions;
mod input;
mod phone;
pub mod world;

use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc};

use stencil_i18n::tr;
use stencil_kit::{Kbds, Segmented, SegmentedHandle, Switch, ToastLevel, rows as vrows};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, EventKind, Items, NodeId, TimerId, Ui, css::Property as P, ui};

pub use self::world::Script;
use self::{
	flame::Flame,
	functions::{Fill, Sort},
};
use super::Tern;
use crate::{
	daemon::{
		client::{Client, ProfileSession},
		profile::{Key, ProfileReply, Progress, Recorded},
	},
	files::wire,
	profiling::{self as profile, Function, Label, Profile, Shape, Tree},
	session::{
		Pane,
		file::{FileRef, Open, Where},
		hosts,
		profiler::{ProfileBlock, Take},
	},
};

/// The default duration of a process recording (s).
pub const SECONDS: u32 = 20;
/// The largest profile file a block reads (bytes): a larger one fails before
/// any of it is parsed.
pub const MAX_PROFILE_BYTES: u64 = 256 << 20;
/// How often the recording dials tick, and a read waiting for its host's
/// hub looks again (ms).
const TICK_MS: f64 = 100.0;
/// Below this width (the sheet's px) the functions sheet and the facts go.
const NARROW: f32 = 760.0;
/// Below this width the bar keeps only what it must (a picture in picture).
const TINY: f32 = 520.0;
/// How long past its end a recording another window runs may still be
/// going (ms); later, that window went away with it.
const STALE_MS: u64 = 60_000;
/// The dial's ring circumference (its `r` is 40).
const RING: f32 = 251.327;

/// The window's recordings and file reads, shared by its profile blocks.
#[derive(Default)]
pub struct Profiles {
	/// The recordings this window runs (this machine's processes).
	#[cfg(native)]
	live:    live::Live,
	/// Hosts' recordings followed, by block.
	hosted:  HashMap<u64, Hosted>,
	/// Files being read through their host's hub, by block.
	reads:   HashMap<u64, Read>,
	/// The dials' next tick.
	timer:   Option<TimerId>,
	/// The task-manager block each block was recorded from (the phone's
	/// Back goes there).
	origins: HashMap<u64, u64>,
}

impl Profiles {
	/// Hands the recordings the window's wake (`Doc::waker`); a host's
	/// replies wake the window through its connection.
	#[cfg_attr(
		wasm,
		allow(clippy::needless_pass_by_ref_mut, reason = "the desktop build keeps the wake")
	)]
	pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
		#[cfg(native)]
		self.live.set_wake(wake);
		#[cfg(wasm)]
		drop(wake);
	}
}

/// A host's recording this window follows ([`ProfileSession`]).
struct Hosted {
	/// The session with the host's daemon.
	session:  ProfileSession,
	/// The recording.
	key:      Key,
	/// The last progress and `ui.now` when it came (the dial extrapolates).
	progress: Option<(Progress, f64)>,
	/// The host doesn't know it (its Tern stopped before it finished).
	unknown:  bool,
}

impl Hosted {
	/// Following `key` through `session`; nothing heard yet.
	const fn new(session: ProfileSession, key: Key) -> Self {
		Self { session, key, progress: None, unknown: false }
	}
}

/// Why a host can't record for this window.
enum Unhosted {
	/// It runs an older Tern: what to tell the user.
	TooOld(super::hosts::TooOld),
	/// It can't be reached: its name.
	Unreachable(String),
}

/// Host `host`'s connection, when it records profiles.
fn reach(app: &Tern, host: hosts::HostId) -> Result<&crate::daemon::client::Client, Unhosted> {
	let name = || {
		app.session.host(host).map_or_else(
			|| tr!("widgets.profiler.the_host"),
			|h| std::borrow::Cow::Borrowed(h.name.as_str()),
		)
	};
	match app.session.screen_client(host) {
		Some(client) if client.runs_profiles() => Ok(client),
		Some(_) => Err(Unhosted::TooOld(super::hosts::too_old(
			&name(),
			&tr!("widgets.profiler.profile_its_processes_here"),
		))),
		None => Err(Unhosted::Unreachable(name().into_owned())),
	}
}

/// A profile file being read through its host's hub ([`piece`]).
struct Read {
	/// The read's ticket (`file::read_profile`).
	ticket: u64,
	/// The file, on the block's host.
	path:   PathBuf,
	/// What was read so far.
	parser: profile::Parser,
}

/// Now, in Unix ms.
fn now_ms() -> u64 {
	web_time::SystemTime::now()
		.duration_since(web_time::UNIX_EPOCH)
		.map_or_default(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// This machine's processes' recordings, run in the window (a browser tab
/// has no machine of its own: its host's daemon records).
#[cfg(native)]
mod live {
	use std::{collections::HashMap, path::PathBuf, time::Duration};

	use stencil_thread::Wake;

	use crate::profiling::{Error, Phase, Profile, Recording};

	/// What a recording this window runs is doing.
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	pub enum Local {
		/// Sampling: for this long so far, of at most this long; stopping
		/// early once asked.
		Sampling {
			/// Time since it started.
			elapsed:  Duration,
			/// Stop was asked.
			stopping: bool,
		},
		/// Sampling is over; the profiler names frames.
		Reading,
	}

	/// One recording and how long it sampled, by the window's clock
	/// (`ui.now`, ms): a headless run's clock is the scenario's, so the dial
	/// and the time sampled read the same in every run.
	struct Rec {
		/// The recording.
		recording: Recording,
		/// When it started (ms).
		started:   f64,
		/// How long it sampled, once it stopped sampling.
		sampled:   Option<Duration>,
	}

	impl Rec {
		/// How long it has sampled at `now` (ms), at most its duration.
		fn elapsed(&self, now: f64) -> Duration {
			Duration::from_secs_f64((now - self.started).max(0.0) / 1000.0)
				.min(self.recording.duration())
		}
	}

	/// The recordings this window runs, by block.
	#[derive(Default)]
	pub struct Live {
		/// The window's wake.
		wake: Wake,
		/// The recordings.
		recs: HashMap<u64, Rec>,
	}

	impl Live {
		/// Keeps the window's wake.
		pub fn set_wake(&mut self, wake: Wake) {
			self.wake = wake;
		}

		/// The wake (a no-op before the window gives one).
		fn wake(&self) -> Wake {
			self.wake.clone()
		}

		/// Starts recording `pid` for block `id` into `path` for up to
		/// `duration` at `now` (ms); one already running for it is let go.
		pub fn start(&mut self, id: u64, pid: u32, path: PathBuf, duration: Duration, now: f64) {
			let recording = Recording::start(pid, duration, path, self.wake());
			self
				.recs
				.insert(id, Rec { recording, started: now, sampled: None });
		}

		/// Asks block `id`'s recording to stop sampling; whether it runs.
		pub fn stop(&self, id: u64) -> bool {
			self.recs.get(&id).is_some_and(|r| {
				r.recording.stop();
				true
			})
		}

		/// Lets block `id`'s recording go (its file goes with it).
		pub fn cancel(&mut self, id: u64) {
			self.recs.remove(&id);
		}

		/// What block `id`'s recording is doing at `now` (ms), if this
		/// window runs one.
		pub fn state(&self, id: u64, now: f64) -> Option<Local> {
			let rec = self.recs.get(&id)?;
			Some(match rec.recording.phase() {
				Phase::Sampling => {
					Local::Sampling { elapsed: rec.elapsed(now), stopping: rec.recording.stopped() }
				},
				Phase::Symbolicating | Phase::Done => Local::Reading,
			})
		}

		/// Takes the recordings that ended by `now` (ms): block, profile (or
		/// why none) and how long they sampled (ms). Notes when the others
		/// stopped sampling.
		pub fn finished(&mut self, now: f64) -> Vec<(u64, Result<Profile, Error>, u64)> {
			let mut done = Vec::new();
			for rec in self.recs.values_mut() {
				if rec.sampled.is_none() && rec.recording.phase() != Phase::Sampling {
					rec.sampled = Some(rec.elapsed(now));
				}
			}
			self.recs.retain(|&id, rec| {
				let Some(result) = rec.recording.take() else {
					return true;
				};
				let sampled = rec.sampled.unwrap_or_else(|| rec.elapsed(now));
				let ms = u64::try_from(sampled.as_millis()).unwrap_or(u64::MAX);
				done.push((id, result, ms));
				false
			});
			done
		}
	}
}

/// What a block's view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Show {
	/// Nothing yet.
	Blank,
	/// This window, or the host's daemon it follows, samples the process.
	Sampling,
	/// Sampling is over: frames are being named, or the file read.
	Reading,
	/// Another window samples it.
	Elsewhere,
	/// The window that sampled it went away before it finished (or, its
	/// host's name, the host's Tern stopped).
	Interrupted(Option<String>),
	/// Recording or reading failed: what happened and the details.
	Failed(String, String),
	/// The flame graph.
	Ready,
}

/// The recording dial's parts.
struct Dial {
	/// The progress ring.
	ring: NodeId,
	/// The time sampled.
	time: NodeId,
	/// What it is doing.
	sub:  NodeId,
}

/// The selection's details under the graph.
struct Foot {
	/// `.fl-foot`.
	root:  NodeId,
	/// The binary's chip.
	from:  NodeId,
	/// The function's whole name.
	name:  NodeId,
	/// Its shares.
	facts: NodeId,
}

/// The hover card over the graph.
struct Tip {
	/// `.fl-tip`.
	root:  NodeId,
	/// The function's name.
	name:  NodeId,
	/// Its binary.
	from:  NodeId,
	/// Total share and samples.
	total: NodeId,
	/// Self share and samples.
	own:   NodeId,
}

/// One profile block's mounted view.
pub struct ProfilerView {
	/// The block.
	id:        u64,
	/// `.tn-prof`.
	root:      NodeId,
	/// The process's name.
	name:      NodeId,
	/// Its id.
	pid:       NodeId,
	/// Profile again button.
	again:     NodeId,
	/// Samples, duration, interval.
	facts:     NodeId,
	/// The thread picker.
	threads:   NodeId,
	/// Top down or bottom up.
	mode:      SegmentedHandle,
	/// Show idle (a switch).
	idle:      NodeId,
	/// The search pill.
	find:      NodeId,
	/// The search field.
	filter:    NodeId,
	/// What the search lights.
	count:     NodeId,
	/// The functions sheet's switch.
	side_btn:  NodeId,
	/// The graph's column (the hover card's containing block).
	graph:     NodeId,
	/// The breadcrumbs of the zoom.
	crumbs:    NodeId,
	/// The painted graph (focusable: it takes the keys).
	canvas:    NodeId,
	/// The hover card.
	tip:       Tip,
	/// How many functions the sheet lists.
	side_n:    NodeId,
	/// Shared table headers and column geometry.
	heads:     stencil_kit::Table<Tern>,
	/// The sheet's scroller (focusable).
	list:      NodeId,
	/// The sheet's rows' virtual container (in `list`).
	table:     NodeId,
	/// Each mounted row's elements, by row element.
	cells:     HashMap<NodeId, functions::Cells>,
	/// The selection's details.
	foot:      Foot,
	/// The state card's host.
	state:     NodeId,
	/// The recording dial, while one shows.
	dial:      Option<Dial>,
	/// What the painter draws.
	flame:     Rc<RefCell<Flame>>,
	/// The profile shown.
	profile:   Option<Rc<Profile>>,
	/// The file it was read from.
	source:    Option<PathBuf>,
	/// Why the file couldn't be read.
	error:     Option<(PathBuf, profile::Error)>,
	/// The shape the tree was built in.
	shape:     Option<Shape>,
	/// The tree drawn.
	tree:      Option<Rc<Tree>>,
	/// Every function the tree shows.
	functions: Vec<Function>,
	/// The sheet's rows: indices into `functions`.
	rows:      Vec<usize>,
	/// What the sheet sorts by.
	sort:      Sort,
	/// The search, lowercase.
	query:     String,
	/// The function picked in the sheet (its frame).
	picked:    Option<u32>,
	/// The sheet's keyboard cursor.
	cursor:    Option<usize>,
	/// The thread shown alone.
	thread:    Option<u32>,
	/// The functions sheet is open.
	side_open: bool,
	/// What shows.
	show:      Show,
	/// Bumped whenever the rows' contents change.
	epoch:     u64,
	/// What the crumbs, foot and lights were last drawn from.
	drawn:     Option<(u64, u32, Option<u32>, Option<u32>)>,
	/// The width the bar was last fitted to (the sheet's px).
	width:     f32,
	/// The phone's page header and frame readout.
	phone:     phone::Parts,
}

impl ProfilerView {
	/// Whether keyboard focus is inside the block.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Gives the graph keyboard focus.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.canvas);
	}

	/// The samples the tree shows.
	fn whole(&self) -> u64 {
		self.tree.as_ref().map_or_default(|t| t.nodes[0].total)
	}

	/// The name of what node `node` stands for.
	fn label(&self, node: u32) -> String {
		let (Some(profile), Some(tree)) = (&self.profile, &self.tree) else {
			return String::new();
		};
		match tree.nodes.get(node as usize).map(|n| n.label) {
			Some(Label::Frame(f)) => profile.frames[f as usize].name.clone(),
			Some(Label::Thread(t)) => profile.threads[t as usize].clone(),
			Some(Label::Root) | None => self.root_name(),
		}
	}

	/// What the root stands for: every thread, or the one shown.
	fn root_name(&self) -> String {
		match (self.thread, &self.profile) {
			(Some(t), Some(p)) => p.threads[t as usize].clone(),
			_ => tr!("widgets.profiler.all_threads").into_owned(),
		}
	}

	/// The heaviest node standing for frame `frame`, one inside the zoom
	/// first.
	fn heaviest(&self, frame: u32) -> Option<u32> {
		let tree = self.tree.as_ref()?;
		let focus = self.flame.borrow().focus;
		let inside = |mut at: u32| loop {
			if at == focus {
				return true;
			}
			if at == 0 {
				return false;
			}
			at = tree.nodes[at as usize].parent;
		};
		let at = tree
			.nodes
			.iter()
			.enumerate()
			.filter(|(_, n)| n.label == Label::Frame(frame))
			.max_by_key(|&(i, n)| {
				let id = u32::try_from(i).unwrap_or(u32::MAX);
				(inside(id), n.total, std::cmp::Reverse(i))
			})?
			.0;
		u32::try_from(at).ok()
	}
}

/// Mounts profile block `id`'s view into its pane body.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, block: &ProfileBlock) -> ProfilerView {
	let r = ui!(ui, body =>
		<div class="tn-prof" role="region" aria-label={tr!("widgets.profiler.profile")}
			on:pointerdown={move |app: &mut Tern, ev| input::pressed(app, id, ev)}>
			<div class="fl-bar">
				<span class="fl-id">
					<span class="fl-glyph" aria-hidden="true"><i:flame/></span>
					<span ref=name class="fl-name"/>
					<span ref=pid class="fl-pid"/>
				</span>
				<span ref=facts class="fl-facts"/>
				<span class="fl-sp"/>
				<button ref=threads class="btn sm quiet fl-threads" aria-haspopup="menu"
					on:click={move |app: &mut Tern, ev| input::thread_menu(app, id, ev)}/>
				<span ref=modes class="fl-modes"/>
				<span ref=idle_host/>
				<span ref=find_host/>
				<button ref=again class="icon-btn fl-again" title={tr!("widgets.profiler.profile_again")} aria-label={tr!("widgets.profiler.profile_again")}
					on:click={move |app: &mut Tern, _| again(app, id)}><i:repeat/></button>
				<button class="icon-btn fl-report" title={tr!("widgets.profiler.open_the_profiler_s_report")} aria-label={tr!("widgets.profiler.open_the_report")}
					on:click={move |app: &mut Tern, _| open_report(app, id)}><i:doc/></button>
				<button ref=side_btn class="icon-btn fl-side-btn" title={tr!("widgets.profiler.functions")} aria-label={tr!("widgets.profiler.functions")}
					on:click={move |app: &mut Tern, _| input::toggle_side(app, id)}><i:dock-right/></button>
			</div>
			<div class="fl-main">
				<div ref=graph class="fl-graph">
					<div ref=crumbs class="fl-crumbs" role="navigation" aria-label={tr!("widgets.profiler.zoom")}/>
					<div ref=canvas class="fl-canvas" tabindex="0" role="img" aria-label={tr!("widgets.profiler.flame_graph")}
						on:keydown={move |app: &mut Tern, ev| input::graph_key(app, id, ev)}
						on:pointerdown={move |app: &mut Tern, ev| input::graph_press(app, id, ev)}
						on:pointermove={move |app: &mut Tern, ev| input::graph_move(app, id, ev)}
						on:pointerleave={move |app: &mut Tern, _| input::graph_leave(app, id)}
						on:click={move |app: &mut Tern, ev| phone::tap(app, id, ev)}
						on:dblclick={move |app: &mut Tern, ev| input::graph_double(app, id, ev)}/>
					<div ref=tip class="fl-tip" aria-hidden="true">
						<div ref=tip_name class="fl-tip-n"/>
						<div ref=tip_from class="fl-tip-m"/>
						<div class="fl-tip-g">
							<span class="k">{tr!("widgets.profiler.total")}</span><span ref=tip_total class="v"/>
							<span class="k">{tr!("widgets.profiler.self")}</span><span ref=tip_own class="v"/>
						</div>
					</div>
				</div>
				<div class="fl-side">
					<div class="fl-side-head">
						<span class="fl-side-t">{tr!("widgets.profiler.functions")}</span>
						<span ref=side_n class="fl-side-n"/>
					</div>
					<div ref=head class="fl-heads"/>
					<div ref=list class="fl-list" role="grid" aria-label={tr!("widgets.profiler.functions")} tabindex="0"
						on:keydown={move |app: &mut Tern, ev| input::list_key(app, id, ev)}
						on:pointerdown={move |app: &mut Tern, ev| input::list_press(app, id, ev)}
						on:dblclick={move |app: &mut Tern, ev| input::list_double(app, id, ev)}/>
				</div>
			</div>
			<div ref=foot class="fl-foot">
				<span ref=from class="fl-from"/>
				<div class="fl-fmain">
					<div ref=fname class="fl-fname"/>
					<div ref=ffacts class="fl-ffacts"/>
				</div>
				<button class="btn sm quiet" title={tr!("widgets.profiler.zoom_into_it")}
					on:click={move |app: &mut Tern, _| input::zoom_selected(app, id)}>{tr!("widgets.profiler.zoom")}<Kbds keys={&["⏎"]}/></button>
				<button class="btn sm quiet" title={tr!("widgets.profiler.copy_its_name_c")}
					on:click={move |app: &mut Tern, _| { copy(app, id); }}>{tr!("widgets.profiler.copy")}<Kbds keys={&["⌘", "C"]}/></button>
			</div>
			<div ref=state class="fl-state"/>
		</div>
	);
	let find = stencil_kit::SearchField::default()
		.placeholder(tr!("widgets.profiler.search"))
		.label(tr!("widgets.profiler.search_functions"))
		.host_escape()
		.on_input(move |app: &mut Tern, text| input::set_query(app, id, text.trim().to_lowercase()))
		.mount(ui, r.find_host);
	ui.add_class(find.root, "fl-find");
	let count = ui.create(stencil_ui::Tag::Span);
	ui.add_class(count, "fl-count");
	ui.append(find.root, count);
	ui.on(find.input, EventKind::KeyDown, move |app: &mut Tern, ev| input::search_key(app, id, ev));
	let idle = Switch::default()
		.label(tr!("widgets.profiler.idle"))
		.title(tr!("widgets.profiler.show_wait_samples"))
		.checked(block.show_idle)
		.on_change(move |app: &mut Tern, _| input::toggle_idle(app, id))
		.mount(ui, r.idle_host);
	ui.add_class(idle.root, "fl-idle");
	let mode = Segmented::default()
		.option("down", tr!("widgets.profiler.top_down"))
		.option("up", tr!("widgets.profiler.bottom_up"))
		.value(if block.inverted { "up" } else { "down" })
		.on_change(move |app: &mut Tern, value| {
			app.session.set_profile_inverted(id, value == "up");
			app.render();
		})
		.mount(ui, r.modes);
	ui.add_class(mode.root, "mode-seg");
	ui.set_attr(mode.root, "aria-label", tr!("widgets.profiler.call_tree"));
	ui.on(find.input, EventKind::FocusIn, move |app: &mut Tern, _| input::show_find(app, id));
	ui.on(find.input, EventKind::FocusOut, move |app: &mut Tern, _| {
		app.ui
			.after(0.0, move |app: &mut Tern| input::show_find(app, id));
	});
	ui.on(r.canvas, EventKind::Wheel, move |app: &mut Tern, ev| input::graph_wheel(app, id, ev));
	ui.on(r.canvas, EventKind::Magnify, move |app: &mut Tern, ev| {
		input::graph_pinch(app, id, ev);
	});
	let flame = Rc::new(RefCell::new(Flame::default()));
	ui.set_painted(r.canvas, flame::Canvas(Rc::clone(&flame)));
	let labels = [
		tr!("widgets.profiler_functions.self"),
		tr!("widgets.profiler_functions.total"),
		tr!("widgets.profiler_functions.function"),
	];
	let columns = functions::columns(&labels);
	let table = stencil_kit::Table::mount(
		ui,
		r.head,
		r.list,
		&columns,
		stencil_kit::TREE_ROW,
		Items {
			mount:   Box::new(move |app: &mut Tern, row| {
				let node = vrows::row(&mut app.ui, "tree-row");
				let Tern { ui, stage, .. } = app;
				if let Some(view) = stage.profiler_mut(id) {
					let cells = Fill::create(ui, node, &view.heads.columns);
					view.cells.insert(node, cells);
					refill_rows(ui, view, Some((node, row)));
				}
				node
			}),
			unmount: Box::new(move |app: &mut Tern, _, node| {
				if let Some(view) = app.stage.profiler_mut(id) {
					view.cells.remove(&node);
				}
				app.ui.remove(node);
			}),
		},
		move |app: &mut Tern, col, _| {
			input::sort(app, id, if col == 0 { Sort::Own } else { Sort::Total });
		},
	);
	let body = table.body;
	let heads = table;
	ui.observe_size(r.root, resized);
	let phone = phone::mount(ui, r.root, id);
	ProfilerView {
		id,
		root: r.root,
		name: r.name,
		pid: r.pid,
		again: r.again,
		facts: r.facts,
		threads: r.threads,
		mode,
		idle: idle.root,
		find: find.root,
		filter: find.input,
		count,
		side_btn: r.side_btn,
		graph: r.graph,
		crumbs: r.crumbs,
		canvas: r.canvas,
		tip: Tip {
			root:  r.tip,
			name:  r.tip_name,
			from:  r.tip_from,
			total: r.tip_total,
			own:   r.tip_own,
		},
		side_n: r.side_n,
		heads,
		list: r.list,
		table: body,
		cells: HashMap::new(),
		foot: Foot { root: r.foot, from: r.from, name: r.fname, facts: r.ffacts },
		state: r.state,
		dial: None,
		flame,
		profile: None,
		source: None,
		error: None,
		shape: None,
		tree: None,
		functions: Vec::new(),
		rows: Vec::new(),
		sort: Sort::Own,
		query: String::new(),
		picked: None,
		cursor: None,
		thread: None,
		side_open: true,
		show: Show::Blank,
		epoch: 0,
		drawn: None,
		width: 0.0,
		phone,
	}
}

/// The task-manager block focused now, which a profile opened next was
/// recorded from.
fn origin(app: &Tern) -> Option<u64> {
	app.session
		.focus_id()
		.filter(|&f| app.session.pane(f).and_then(Pane::procs).is_some())
}

/// Remembers that profile block `id` was opened from task-manager block
/// `origin`.
fn remember(app: &mut Tern, origin: Option<u64>, id: u64) {
	if let Some(origin) = origin {
		app.profiles.origins.insert(id, origin);
	}
}

/// Profiles process `pid` (`process` its name) on host `host`: a profile
/// block beside the focused pane there records it for up to [`SECONDS`].
pub fn record(app: &mut Tern, host: hosts::HostId, pid: u32, process: &str) {
	if let Err(error) = record_for(app, host, pid, process, SECONDS) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("widgets.profiler.couldn_t_profile"),
			&error,
		);
	}
}

/// Opens a profile block on `host` recording its process `pid`.
///
/// It records for `seconds`: in this window on this machine, else through the
/// host's daemon (a host running an older Tern gets the block in its too-old
/// state); returns its pane.
pub fn record_for(
	app: &mut Tern,
	host: hosts::HostId,
	pid: u32,
	process: &str,
	seconds: u32,
) -> Result<u64, String> {
	let since = now_ms();
	let from = origin(app);
	tracing::debug!(host, pid, "profile recording");
	#[cfg(native)]
	if hosts::on_this_machine(host) {
		let path = crate::daemon::profile::profile_path(process, pid, since).ok_or_else(|| {
			tr!("widgets.profiler.tern_has_no_cache_folder_to_keep_the_profile_in").into_owned()
		})?;
		let block =
			ProfileBlock::recording(path.clone(), process.to_owned(), pid, since, seconds, false);
		let id = app.session.new_profile(host, block);
		remember(app, from, id);
		let duration = std::time::Duration::from_secs(u64::from(seconds));
		app.profiles.live.start(id, pid, path, duration, app.ui.now);
		app.render();
		return Ok(id);
	}
	let session = match reach(app, host) {
		Ok(client) => client.profile_session(),
		Err(Unhosted::Unreachable(name)) => {
			return Err(tr!(
				"widgets.profiler.can_t_be_reached",
				name = stencil_i18n::Arg::display(&name),
			));
		},
		Err(Unhosted::TooOld(old)) => {
			let mut block =
				ProfileBlock::recording(PathBuf::new(), process.to_owned(), pid, since, seconds, false);
			block.take = Take::Failed { title: old.title, detail: old.detail };
			let id = app.session.new_profile(host, block);
			remember(app, from, id);
			app.render();
			return Ok(id);
		},
	};
	// The host names the file once it starts.
	let block =
		ProfileBlock::recording(PathBuf::new(), process.to_owned(), pid, since, seconds, true);
	let id = app.session.new_profile(host, block);
	remember(app, from, id);
	let key = Key { block: id, since };
	session.record(key, pid, process.to_owned(), seconds, None);
	app.profiles.hosted.insert(id, Hosted::new(session, key));
	app.render();
	Ok(id)
}

/// Records block `id`'s process again into a new file (the old one goes).
pub fn again(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::profile).cloned() else {
		return;
	};
	if block.pid == 0 {
		return;
	}
	let host = hosts::host_of(id);
	let since = now_ms();
	let (path, hosted) = if hosts::on_this_machine(host) {
		#[cfg(wasm)]
		return;
		#[cfg(native)]
		{
			let Some(path) = crate::daemon::profile::profile_path(&block.process, block.pid, since)
			else {
				return;
			};
			app.profiles.live.start(
				id,
				block.pid,
				path.clone(),
				std::time::Duration::from_secs(u64::from(SECONDS)),
				app.ui.now,
			);
			crate::daemon::profile::forget(&block.path);
			(path, false)
		}
	} else {
		let session = match reach(app, host) {
			Ok(client) => client.profile_session(),
			Err(Unhosted::Unreachable(name)) => {
				let why =
					tr!("widgets.profiler.can_t_be_reached", name = stencil_i18n::Arg::display(&name));
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					&tr!("widgets.profiler.couldn_t_profile"),
					&why,
				);
				return;
			},
			Err(Unhosted::TooOld(old)) => {
				app.session
					.set_profile_take(id, Take::Failed { title: old.title, detail: old.detail });
				app.render();
				return;
			},
		};
		// The host removes the old file, when it recorded it.
		let key = Key { block: id, since };
		let forget = (!block.path.is_empty()).then(|| block.path.to_string_lossy().into_owned());
		session.record(key, block.pid, block.process, SECONDS, forget);
		app.profiles.hosted.insert(id, Hosted::new(session, key));
		(PathBuf::new(), true)
	};
	app.profiles.reads.remove(&id);
	app.session
		.rerecord_profile(id, path, Take::Recording { since, secs: SECONDS, hosted });
	if let Some(view) = app.stage.profiler_mut(id) {
		view.profile = None;
		view.source = None;
		view.error = None;
		view.tree = None;
		view.shape = None;
		view.picked = None;
		view.flame.borrow_mut().clear();
	}
	app.render();
}

/// Ends block `id`'s recording now (this window's or its host's, whichever
/// window started it); what was sampled is kept.
pub fn stop(app: &mut Tern, id: u64) {
	if let Some(hosted) = app.profiles.hosted.get(&id) {
		hosted.session.stop();
		app.render();
	} else {
		#[cfg(native)]
		if app.profiles.live.stop(id) {
			app.render();
		}
	}
}

/// Gives up block `id`'s recording and closes the block.
fn cancel(app: &mut Tern, id: u64) {
	if let Some(hosted) = app.profiles.hosted.remove(&id) {
		hosted.session.cancel();
	}
	#[cfg(native)]
	app.profiles.live.cancel(id);
	super::guard::close(app, super::guard::Target::Pane(id));
}

/// Opens block `id`'s file (the profiler's report) in a file block, from
/// the block's host.
fn open_report(app: &mut Tern, id: u64) {
	let Some(path) = app
		.session
		.pane(id)
		.and_then(Pane::profile)
		.map(|b| b.path.clone())
	else {
		return;
	};
	let file = FileRef { host: hosts::host_of(id), path };
	if opens_file(&file, false) {
		super::file::open_source(app, Open::new(file, Where::Tab));
	} else {
		super::file::open_from(app, Open::new(file, Where::Tab), crate::plugins::Origin::System);
	}
	app.render();
}

/// Whether `path` names a profile by extension or compound suffix.
pub fn opens(path: &std::path::Path) -> bool {
	crate::session::place::is_profile(path)
}

/// Whether `file` opens in a profiler block: by extension on any host, or by
/// content-sniffing local `.json` profiles when no line jump was requested.
pub fn opens_file(file: &FileRef, has_line: bool) -> bool {
	if opens(&file.path) {
		return true;
	}
	!has_line && file.host == hosts::LOCAL && crate::session::place::is_profile_file(&file.path)
}

/// Opens a profile beside the focused pane on its host.
pub fn open_path(app: &mut Tern, file: FileRef) -> u64 {
	open_file(app, file, Where::Beside).expect("profile host is attached")
}

/// Opens a profile on its host at the requested placement.
pub fn open_file(app: &mut Tern, file: FileRef, how: Where) -> Option<u64> {
	let process = file
		.path
		.file_name()
		.and_then(|n| n.to_str())
		.and_then(|n| n.split(['.', '-']).next())
		.unwrap_or(crate::session::profiler::TITLE)
		.to_owned();
	let block = ProfileBlock {
		path: file.path,
		process,
		pid: 0,
		take: Take::Recorded { ms: 0 },
		inverted: false,
		show_idle: false,
	};
	let from = origin(app);
	let id = app.session.place_profile(file.host, block, how)?;
	remember(app, from, id);
	app.render();
	Some(id)
}

/// Whether the focused pane is a profile block.
pub fn focused(app: &Tern) -> bool {
	app.session.focused().is_some_and(|p| p.profile().is_some())
}

/// Takes recordings that ended since the last sync (the wake) and what
/// hosts said of theirs, and brings the blocks up to date.
pub fn poll(app: &mut Tern) {
	#[cfg(native)]
	let here = poll_here(app);
	#[cfg(wasm)]
	let here = false;
	if poll_hosted(app) || here {
		app.render();
	}
}

/// Applies what hosts said of the recordings this window follows; whether
/// anything came.
fn poll_hosted(app: &mut Tern) -> bool {
	let mut changed = false;
	let ids: Vec<u64> = app.profiles.hosted.keys().copied().collect();
	for id in ids {
		let Some(hosted) = app.profiles.hosted.get_mut(&id) else {
			continue;
		};
		let news = hosted.session.take_news();
		let key = hosted.key;
		if news.is_empty() {
			continue;
		}
		changed = true;
		// News of a recording the block no longer shows (another window
		// recorded it again) is stale.
		let current = matches!(
			app.session.pane(id).and_then(Pane::profile).map(|b| &b.take),
			Some(Take::Recording { since, hosted: true, .. }) if *since == key.since
		);
		if !current {
			continue;
		}
		for reply in news {
			match reply {
				ProfileReply::Started { path } => app.session.set_profile_path(id, PathBuf::from(path)),
				ProfileReply::Progress(progress) => {
					let now = app.ui.now;
					if let Some(hosted) = app.profiles.hosted.get_mut(&id) {
						hosted.progress = Some((progress, now));
					}
				},
				ProfileReply::Done(Ok(Recorded { path, ms })) => {
					app.session.set_profile_path(id, PathBuf::from(path));
					app.session.set_profile_take(id, Take::Recorded { ms });
				},
				ProfileReply::Done(Err(failure)) => {
					let take = Take::Failed { title: failure.title, detail: failure.detail };
					app.session.set_profile_take(id, take);
				},
				ProfileReply::Unknown => {
					if let Some(hosted) = app.profiles.hosted.get_mut(&id) {
						hosted.unknown = true;
					}
				},
				ProfileReply::Refused(why) => {
					let take = Take::Failed {
						title:  tr!("widgets.profiler.couldn_t_profile").into_owned(),
						detail: why,
					};
					app.session.set_profile_take(id, take);
				},
			}
		}
	}
	// Recordings that ended (or blocks that went) are followed no more.
	let Tern { session, profiles, .. } = app;
	profiles.hosted.retain(|&id, hosted| {
		matches!(
			session.pane(id).and_then(Pane::profile).map(|b| &b.take),
			Some(Take::Recording { since, hosted: true, .. }) if *since == hosted.key.since
		)
	});
	changed
}

/// Takes the recordings this window ran that ended; whether the blocks
/// changed.
#[cfg(native)]
fn poll_here(app: &mut Tern) -> bool {
	let mut changed = false;
	for (id, result, ms) in app.profiles.live.finished(app.ui.now) {
		changed = true;
		match result {
			Ok(profile) => {
				let path = app
					.session
					.pane(id)
					.and_then(Pane::profile)
					.map(|b| b.path.clone());
				if let (Some(view), Some(path)) = (app.stage.profiler_mut(id), path) {
					view.profile = Some(Rc::new(profile));
					view.source = Some(path);
					view.error = None;
					view.shape = None;
				}
				app.session.set_profile_take(id, Take::Recorded { ms });
			},
			Err(err) => {
				let take =
					Take::Failed { title: err.title().to_owned(), detail: err.detail().to_owned() };
				app.session.set_profile_take(id, take);
			},
		}
	}
	// A recording that stopped sampling shows it at once.
	let reading = app.stage.profiler_views_ref().any(|v| {
		v.show == Show::Sampling
			&& matches!(app.profiles.live.state(v.id, app.ui.now), Some(live::Local::Reading))
	});
	changed || reading
}

/// A piece of block `block`'s profile file came: read `ticket`'s `bytes` of
/// a file `size` bytes long (`last`: the read is done). A stale ticket (the
/// block recorded again since) is dropped. Whether the block's view changed.
pub(super) fn piece(
	app: &mut Tern,
	block: u64,
	ticket: u64,
	bytes: &[u8],
	size: u64,
	last: bool,
) -> bool {
	let Some(read) = app
		.profiles
		.reads
		.get_mut(&block)
		.filter(|r| r.ticket == ticket)
	else {
		return false;
	};
	let fed = if size > MAX_PROFILE_BYTES {
		Err(profile::Error::Unreadable(tr!(
			"widgets.profiler.the_profile_is_too_large_to_show_mib_at_most_mib",
			value1 = stencil_i18n::Arg::display(&(size >> 20)),
			value2 = stencil_i18n::Arg::display(&(MAX_PROFILE_BYTES >> 20)),
		)))
	} else {
		read.parser.feed(bytes)
	};
	if fed.is_ok() && !last {
		return false;
	}
	let Some(Read { path, parser, .. }) = app.profiles.reads.remove(&block) else {
		return false;
	};
	let read = fed.and_then(|()| parser.finish());
	if let Some(view) = app.stage.profiler_mut(block) {
		match read {
			Ok(profile) => {
				view.profile = Some(Rc::new(profile));
				view.source = Some(path);
				view.error = None;
				view.shape = None;
			},
			Err(err) => view.error = Some((path, err)),
		}
	}
	true
}

/// Block `block`'s profile file couldn't be read (`ticket`'s read failed
/// with `error`): its view says why.
pub(super) fn unread(app: &mut Tern, block: u64, ticket: u64, error: &wire::Error) {
	if app
		.profiles
		.reads
		.get(&block)
		.is_none_or(|r| r.ticket != ticket)
	{
		return;
	}
	let Some(read) = app.profiles.reads.remove(&block) else {
		return;
	};
	if let Some(view) = app.stage.profiler_mut(block) {
		let why = profile::Error::Unreadable(format!("{}: {error}", read.path.display()));
		view.error = Some((read.path, why));
	}
}

/// Brings every profile block's view up to date with its block, the
/// window's recordings and what was read.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("profiler_sync").entered();
	// The phone's rows are taller, for a finger.
	let rows = if super::phone::on(app) {
		phone::ROWS
	} else {
		1.0
	};
	let zoom = super::zoom::factor(app) * rows;
	let ids: Vec<u64> = app.stage.profiler_views_ref().map(|v| v.id).collect();
	let mut ticking = false;
	for id in ids {
		let Some(block) = app.session.pane(id).and_then(Pane::profile).cloned() else {
			continue;
		};
		if let Take::Recording { since, hosted: true, .. } = block.take {
			follow(app, id, since);
		}
		let show = show_of(app, id, &block);
		// A file to read that no one reads yet, once its host's hub is
		// reached (until then the tick looks again).
		if show == Show::Reading
			&& matches!(block.take, Take::Recorded { .. })
			&& app
				.profiles
				.reads
				.get(&id)
				.is_none_or(|r| r.path != block.path)
		{
			let file = FileRef { host: hosts::host_of(id), path: block.path.clone() };
			match super::file::read_profile(app, id, &file) {
				Some(ticket) => {
					let read = Read { ticket, path: file.path, parser: profile::Parser::new() };
					app.profiles.reads.insert(id, read);
				},
				None => ticking = true,
			}
		}
		ticking |= matches!(show, Show::Sampling | Show::Elsewhere);
		let Tern { ui, stage, profiles, .. } = app;
		let Some(view) = stage.profiler_mut(id) else {
			continue;
		};
		{
			let mut flame = view.flame.borrow_mut();
			if flame.zoom != zoom {
				flame.zoom = zoom;
				ui.mark_paint(view.canvas);
			}
		}
		sync_view(ui, view, &block, show, profiles);
		phone::head(ui, view, &block);
	}
	if ticking && app.profiles.timer.is_none() {
		app.profiles.timer = Some(app.ui.after(TICK_MS, |app: &mut Tern| {
			app.profiles.timer = None;
			sync(app);
		}));
	}
}

/// Moves every recording session followed on `host` to its new connection
/// `client` ([`crate::view::reconnect`]).
pub(crate) fn reattach(app: &mut Tern, host: hosts::HostId, client: &Client) {
	for (&id, hosted) in &mut app.profiles.hosted {
		if hosts::host_of(id) == host {
			hosted.session.reattach(client);
		}
	}
}

/// Follows block `id`'s recording on its host (started at `since`): a
/// session watching it ([`reattach`] carries it over when the window
/// redials). Out of reach, what was heard stays; a host running
/// an older Tern is followed no more ([`show_of`] says so).
fn follow(app: &mut Tern, id: u64, since: u64) {
	let host = hosts::host_of(id);
	let Tern { session, profiles, .. } = app;
	let Some(client) = session.screen_client(host) else {
		return;
	};
	if !client.runs_profiles() {
		profiles.hosted.remove(&id);
		return;
	}
	let key = Key { block: id, since };
	match profiles.hosted.get_mut(&id) {
		Some(hosted) if hosted.key == key => {},
		_ => {
			tracing::debug!(host, block = id, "following a host's profile recording");
			let session = client.profile_session();
			session.watch(key);
			profiles.hosted.insert(id, Hosted::new(session, key));
		},
	}
}

/// What block `id`'s view should show.
fn show_of(app: &Tern, id: u64, block: &ProfileBlock) -> Show {
	match &block.take {
		Take::Failed { title, detail } => Show::Failed(title.clone(), detail.clone()),
		Take::Recording { hosted: true, .. } => hosted_show(app, id),
		Take::Recording { since, secs, .. } => {
			#[cfg(native)]
			match app.profiles.live.state(id, app.ui.now) {
				Some(live::Local::Sampling { .. }) => return Show::Sampling,
				Some(live::Local::Reading) => return Show::Reading,
				None => {},
			}
			let now = now_ms();
			let end = since + u64::from(*secs) * 1000 + STALE_MS;
			if now > end {
				Show::Interrupted(None)
			} else {
				Show::Elsewhere
			}
		},
		Take::Recorded { .. } => {
			let Some(view) = app.stage.profiler(id) else {
				return Show::Blank;
			};
			if let Some((path, err)) = &view.error
				&& *path == block.path
			{
				return Show::Failed(err.title().to_owned(), err.detail().to_owned());
			}
			if view.profile.is_some() && view.source.as_deref() == Some(block.path.as_path()) {
				Show::Ready
			} else {
				Show::Reading
			}
		},
	}
}

/// What block `id`'s view shows of the recording its host's daemon runs:
/// sampling (Stop and Cancel in every window) until the host says it reads,
/// interrupted when the host doesn't know it, the too-old state when the
/// host's Tern can't record.
fn hosted_show(app: &Tern, id: u64) -> Show {
	let host = hosts::host_of(id);
	let name = || {
		app.session
			.host(host)
			.map_or_else(|| tr!("widgets.profiler.the_host").into_owned(), |h| h.name.clone())
	};
	if app
		.session
		.screen_client(host)
		.is_some_and(|c| !c.runs_profiles())
	{
		let old = super::hosts::too_old(&name(), &tr!("widgets.profiler.profile_its_processes_here"));
		return Show::Failed(old.title, old.detail);
	}
	match app.profiles.hosted.get(&id) {
		Some(hosted) if hosted.unknown => Show::Interrupted(Some(name())),
		Some(Hosted { progress: Some((Progress::Reading, _)), .. }) => Show::Reading,
		_ => Show::Sampling,
	}
}

/// Brings `view` up to date: the bar, the state card or the graph, the
/// sheet and the foot.
fn sync_view(
	ui: &mut Ui<Tern>,
	view: &mut ProfilerView,
	block: &ProfileBlock,
	show: Show,
	profiles: &Profiles,
) {
	ui.set_text(view.name, &block.process);
	ui.set_text(
		view.pid,
		&if block.pid == 0 {
			String::new()
		} else {
			block.pid.to_string()
		},
	);
	view
		.mode
		.set_value(ui, if block.inverted { "up" } else { "down" });
	ui.toggle_class(view.idle, "on", block.show_idle);
	ui.set_attr(view.idle, "aria-checked", if block.show_idle { "true" } else { "false" });
	ui.set_attr(view.again, "hidden", block.pid == 0);
	ui.toggle_class(view.side_btn, "on", view.side_open);
	ui.toggle_class(view.root, "no-side", !view.side_open);
	if view.show != show {
		view.show = show.clone();
		card(ui, view, block);
	}
	ui.toggle_class(view.root, "ready", show == Show::Ready);
	match show {
		Show::Sampling | Show::Elsewhere => tick_dial(ui, view, block, profiles),
		Show::Ready => {
			// Zooms and reveals before the first paint scroll against the
			// laid-out size.
			let size = ui.client_size(view.canvas);
			if size.w > 0.0 && size.h > 0.0 {
				view.flame.borrow_mut().size = size;
			}
			let shape = Shape {
				thread:    view.thread,
				hide_idle: !block.show_idle,
				inverted:  block.inverted,
			};
			if view.shape != Some(shape) {
				build(ui, view, shape);
			}
			sync_facts(ui, view, block);
			sync_drawn(ui, view);
		},
		_ => {},
	}
}

/// Builds the tree and the function table of `view`'s profile in `shape`,
/// keeping the zoom and the selection where the same calls still are.
fn build(ui: &mut Ui<Tern>, view: &mut ProfilerView, shape: Shape) {
	let Some(profile) = view.profile.clone() else {
		return;
	};
	let _span = tracing::debug_span!("profile_build", stacks = profile.stacks.len()).entered();
	let same_way = view.shape.is_some_and(|s| s.inverted == shape.inverted) && view.tree.is_some();
	let (focus, selected) = match (&view.tree, same_way) {
		(Some(old), true) => {
			let f = view.flame.borrow();
			(old.labels(f.focus), f.selected.map(|s| old.labels(s)))
		},
		_ => (Vec::new(), None),
	};
	let tree = Rc::new(profile.tree(shape));
	let fresh = view.shape.is_none() && view.tree.is_none();
	view.shape = Some(shape);
	view.tree = Some(Rc::clone(&tree));
	view.functions = profile.functions(shape);
	view.epoch += 1;
	{
		let mut flame = view.flame.borrow_mut();
		flame.set(Rc::clone(&profile), Rc::clone(&tree), !same_way);
		if same_way {
			let found = |labels: &[Label]| {
				let at = tree.find(labels);
				(tree.labels(at) == labels).then_some(at)
			};
			let focus = found(&focus).unwrap_or(0);
			flame.selected = selected.as_deref().and_then(found);
			flame.zoom_to(focus, ui.now);
		}
	}
	if fresh {
		view.picked = None;
	}
	if view
		.picked
		.is_some_and(|p| !view.functions.iter().any(|f| f.frame == p))
	{
		view.picked = None;
	}
	arrange(ui, view);
	light(view);
	ui.mark_paint(view.canvas);
}

/// Sorts and filters the sheet's rows and refills them.
fn arrange(ui: &mut Ui<Tern>, view: &mut ProfilerView) {
	let Some(profile) = view.profile.clone() else {
		return;
	};
	view.rows = functions::arrange(&profile, &view.functions, view.sort, &view.query);
	view.cursor = view
		.picked
		.and_then(|p| view.rows.iter().position(|&i| view.functions[i].frame == p));
	view.epoch += 1;
	ui.set_text(view.side_n, &stencil_code::find::thousands(view.rows.len()));
	let index = usize::from(view.sort != Sort::Own);
	view
		.heads
		.set_sort(ui, Some((index, stencil_kit::table::SortDirection::Descending)));
	refill(ui, view);
}

/// Sets the sheet's row count and cursor pin and fills its rows again.
fn refill(ui: &mut Ui<Tern>, view: &mut ProfilerView) {
	ui.set_uniform_items(view.table, view.rows.len(), stencil_kit::TREE_ROW);
	ui.pin_item(view.table, view.cursor);
	refill_rows(ui, view, None);
}

/// Fills the sheet's mounted rows again (`only`: that row element alone,
/// showing that row).
fn refill_rows(ui: &mut Ui<Tern>, view: &mut ProfilerView, only: Option<(NodeId, usize)>) {
	let Some(profile) = view.profile.clone() else {
		return;
	};
	let whole = view.whole();
	let ProfilerView { table, cells, rows, functions, picked, cursor, epoch, .. } = view;
	let fill = Fill {
		profile: &profile,
		functions,
		rows,
		whole,
		picked: *picked,
		cursor: *cursor,
		epoch: *epoch,
	};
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

/// Lights the frames the picked function or the search names; the rest of
/// the graph fades.
fn light(view: &ProfilerView) {
	let Some(profile) = view.profile.clone() else {
		return;
	};
	let lit: Option<Vec<bool>> = if let Some(picked) = view.picked {
		let mut lit = vec![false; profile.frames.len()];
		lit[picked as usize] = true;
		Some(lit)
	} else if view.query.is_empty() {
		None
	} else {
		Some(
			profile
				.frames
				.iter()
				.map(|f| f.name.to_lowercase().contains(&view.query))
				.collect(),
		)
	};
	view.flame.borrow_mut().lit = lit.map(Rc::new);
}

/// The samples under the topmost nodes `lit` lights.
fn lit_samples(tree: &Tree, lit: &[bool]) -> u64 {
	let mut sum = 0;
	let mut stack = vec![0u32];
	while let Some(at) = stack.pop() {
		let node = &tree.nodes[at as usize];
		if let Label::Frame(f) = node.label
			&& lit.get(f as usize).copied().unwrap_or(false)
		{
			sum += node.total;
			continue;
		}
		stack.extend(node.children.iter().copied());
	}
	sum
}

/// The bar's facts: samples, how long, how often, idle hidden; the thread
/// picker's label; the search's count.
fn sync_facts(ui: &mut Ui<Tern>, view: &ProfilerView, block: &ProfileBlock) {
	let (Some(profile), Some(tree)) = (&view.profile, &view.tree) else {
		return;
	};
	let weight = functions::weight(tree.nodes[0].total, profile.meta.time_weighted);
	let mut facts = vec![if profile.meta.time_weighted {
		tr!("widgets.profiler.sampled", weight = stencil_i18n::Arg::display(&weight))
	} else {
		tr!("widgets.profiler.samples", weight = stencil_i18n::Arg::display(&weight))
	}];
	let ms = match block.take {
		Take::Recorded { ms } if ms > 0 => ms,
		_ => profile.meta.duration_ms,
	};
	if ms > 0 {
		#[expect(clippy::cast_precision_loss, reason = "seconds to one decimal")]
		let secs = ms as f64 / 1000.0;
		facts.push(tr!("widgets.profiler.s", secs = format!("{:.1}", secs)));
	}
	let every = profile.meta.interval_us;
	if every > 0 {
		facts.push(if every.is_multiple_of(1000) {
			tr!("widgets.profiler.every_ms_2", value = stencil_i18n::Arg::display(&(every / 1000)))
		} else {
			#[expect(clippy::cast_precision_loss, reason = "a sampling interval")]
			let ms = every as f64 / 1000.0;
			tr!("widgets.profiler.every_ms", ms = format!("{:.2}", ms))
		});
	}
	if tree.hidden > 0 {
		facts.push(tr!(
			"widgets.profiler.idle_hidden",
			value = stencil_i18n::Arg::display(
				&(functions::share(tree.hidden, tree.hidden + tree.nodes[0].total))
			),
		));
	}
	ui.set_text(view.facts, &facts.join(" · "));
	ui.set_attr(
		view.facts,
		"title",
		profile
			.meta
			.path
			.clone()
			.unwrap_or_else(|| profile.meta.process.clone()),
	);
	let thread = view.root_name();
	ui.set_text(view.threads, &thread);
	ui.set_attr(view.threads, "title", tr!("widgets.profiler.thread"));
	if view.query.is_empty() {
		ui.set_text(view.count, "");
	} else if let Some(lit) = view.flame.borrow().lit.as_deref() {
		let found = lit_samples(tree, lit);
		ui.set_text(view.count, &functions::share(found, tree.nodes[0].total));
	}
}

/// The crumbs, the foot and the canvas's name, when the zoom, the
/// selection or the picked function changed.
fn sync_drawn(ui: &mut Ui<Tern>, view: &mut ProfilerView) {
	let (focus, selected) = {
		let f = view.flame.borrow();
		(f.focus, f.selected)
	};
	let key = (view.epoch, focus, selected, view.picked);
	if view.drawn == Some(key) {
		return;
	}
	view.drawn = Some(key);
	crumbs(ui, view, focus);
	foot(ui, view, selected);
	phone::read(ui, view, selected);
}

/// The zoom's breadcrumbs: the root, the focus's ancestors (the middle
/// ones folded past a few) and the focus.
fn crumbs(ui: &mut Ui<Tern>, view: &ProfilerView, focus: u32) {
	let Some(tree) = view.tree.clone() else {
		return;
	};
	let path = tree.path(focus);
	let id = view.id;
	let items = path
		.iter()
		.map(|&node| stencil_kit::Breadcrumb {
			label:      if node == 0 {
				view.root_name()
			} else {
				profile::compact(&profile::short(&view.label(node))).into_owned()
			},
			selectable: true,
			current:    node == focus,
			arrive:     false,
		})
		.collect();
	stencil_kit::Breadcrumbs::default()
		.items(items)
		.max(6)
		.separator("›")
		.label(tr!("widgets.profiler.zoom"))
		.on_select(move |app: &mut Tern, index| input::zoom(app, id, path[*index]))
		.render(ui, view.crumbs);
	let hint = if focus == 0 {
		tr!("widgets.profiler.click_a_box_to_select_it_double_click_to_zoom")
	} else {
		tr!("widgets.profiler.esc_zooms_out_0_shows_everything")
	};
	ui!(ui, view.crumbs => <span class="fl-hint">{hint.clone()}</span>);
}

/// The selected box's details: its function, binary and shares.
fn foot(ui: &mut Ui<Tern>, view: &ProfilerView, selected: Option<u32>) {
	let (Some(profile), Some(tree)) = (&view.profile, &view.tree) else {
		return;
	};
	let Some(node) = selected.and_then(|s| tree.nodes.get(s as usize)) else {
		ui.toggle_class(view.foot.root, "on", false);
		ui.set_attr(view.canvas, "aria-label", tr!("widgets.profiler.flame_graph"));
		return;
	};
	ui.toggle_class(view.foot.root, "on", true);
	let whole = tree.nodes[0].total;
	let name = view.label(selected.unwrap_or_default());
	let from = match node.label {
		Label::Frame(f) => profile.module(f).unwrap_or("").to_owned(),
		Label::Thread(_) => String::from("thread"),
		Label::Root => String::new(),
	};
	let mut facts = vec![
		tr!(
			"widgets.profiler.total_2",
			value1 = stencil_i18n::Arg::display(&(functions::share(node.total, whole))),
			value2 = stencil_i18n::Arg::display(
				&(functions::weight(node.total, profile.meta.time_weighted))
			),
		),
		tr!(
			"widgets.profiler.self_2",
			value1 = stencil_i18n::Arg::display(&(functions::share(node.own, whole))),
			value2 =
				stencil_i18n::Arg::display(&(functions::weight(node.own, profile.meta.time_weighted))),
		),
	];
	if let Label::Frame(f) = node.label {
		let calls = tree
			.nodes
			.iter()
			.filter(|n| n.label == Label::Frame(f))
			.count();
		if calls > 1
			&& let Some(func) = view.functions.iter().find(|x| x.frame == f)
		{
			facts.push(tr!(
				"widgets.profiler.in_places",
				value = stencil_i18n::Arg::display(&(functions::share(func.total, whole))),
				calls = stencil_i18n::Arg::display(&calls),
			));
		}
	}
	ui.set_text(view.foot.from, &from);
	ui.toggle_class(view.foot.from, "none", from.is_empty());
	ui.set_text(view.foot.name, &name);
	ui.set_attr(view.foot.name, "title", name.clone());
	ui.set_text(view.foot.facts, &facts.join("   "));
	ui.set_attr(
		view.canvas,
		"aria-label",
		tr!(
			"widgets.profiler.flame_graph_selected",
			value1 = stencil_i18n::Arg::display(&(profile::short(&name))),
			value2 = stencil_i18n::Arg::display(&(functions::share(node.total, whole))),
		),
	);
}

/// Rebuilds `view`'s state card for what it shows.
fn card(ui: &mut Ui<Tern>, view: &mut ProfilerView, block: &ProfileBlock) {
	ui.clear_children(view.state);
	view.dial = None;
	let id = view.id;
	let process = block.process.clone();
	ui.toggle_class(view.root, "noted", view.show != Show::Ready);
	match view.show.clone() {
		Show::Ready => {},
		Show::Blank | Show::Reading => {
			ui!(ui, view.state =>
				<div class="fl-card">
					<span class="fl-ring"><i:flame/></span>
					<div class="fl-card-t">{tr!("widgets.profiler.reading_symbols")}</div>
					<div class="fl-card-s">{tr!(
						"widgets.profiler.naming_the_frames_sampled_from_and_building_the_call_tr",
						process = stencil_i18n::Arg::display(&process),
					)}</div>
					<div class="fl-skel" aria-hidden="true"><i/><i/><i/></div>
				</div>
			);
		},
		Show::Sampling | Show::Elsewhere => {
			let here = view.show == Show::Sampling;
			let seconds = match block.take {
				Take::Recording { secs, .. } => secs,
				_ => SECONDS,
			};
			let r = ui!(ui, view.state =>
				<div class="fl-card rec">
					<div class="fl-dial">
						<svg class="fl-dial-svg" viewBox="0 0 100 100" aria-hidden="true">
							<circle class="fl-dial-track" cx="50" cy="50" r="40" fill="none" stroke-width="5"/>
							<circle ref=ring class="fl-dial-ring" cx="50" cy="50" r="40" fill="none" stroke-width="5"
								stroke-linecap="round" stroke-dasharray={format!("{RING}")} stroke-dashoffset={format!("{RING}")}
								transform="rotate(-90 50 50)"/>
						</svg>
						<div class="fl-dial-c">
							<span ref=time class="fl-dial-t"/>
							<span class="fl-dial-of">{tr!(
								"widgets.profiler.of",
								value = stencil_i18n::Arg::display(&(clock(u64::from(seconds) * 1000))),
							)}</span>
						</div>
					</div>
					<div class="fl-card-t"><span class="fl-live" aria-hidden="true"/>{tr!(
						"widgets.profiler.profiling",
						process = stencil_i18n::Arg::display(&process),
					)}</div>
					<div ref=sub class="fl-card-s"/>
					<div ref=acts class="fl-card-acts"/>
				</div>
			);
			if here {
				ui!(ui, r.acts =>
					<button class="btn sm" title={tr!("widgets.profiler.stop_and_show_the_profile")}
						on:click={move |app: &mut Tern, _| stop(app, id)}>{tr!("widgets.profiler.stop")}<Kbds keys={&["⏎"]}/></button>
				);
				ui!(ui, r.acts =>
					<button class="btn sm quiet" title={tr!("widgets.profiler.cancel_and_close_the_block_esc")}
						on:click={move |app: &mut Tern, _| cancel(app, id)}>{tr!("widgets.profiler.cancel")}<Kbds keys={&["esc"]}/></button>
				);
			}
			view.dial = Some(Dial { ring: r.ring, time: r.time, sub: r.sub });
		},
		Show::Interrupted(host) => {
			let why = host.map_or_else(
				|| {
					tr!(
						"widgets.profiler.the_window_profiling_closed_before_it_finished",
						process = stencil_i18n::Arg::display(&process),
					)
				},
				|host| {
					tr!(
						"widgets.profiler.s_tern_stopped_before_the_recording_finished",
						host = stencil_i18n::Arg::display(&host),
					)
				},
			);
			let r = ui!(ui, view.state =>
				<div class="fl-card">
					<span class="fl-ring"><i:flame/></span>
					<div class="fl-card-t">{tr!("widgets.profiler.the_recording_was_interrupted")}</div>
					<div class="fl-card-s">{why}</div>
					<div ref=acts class="fl-card-acts"/>
				</div>
			);
			if block.pid != 0 {
				again_button(ui, r.acts, id);
			}
		},
		Show::Failed(title, detail) => {
			let r = ui!(ui, view.state =>
				<div class="fl-card">
					<span class="fl-ring bad"><i:flame/></span>
					<div class="fl-card-t">{title}</div>
					<div class="fl-card-err">{detail}</div>
					<div ref=acts class="fl-card-acts"/>
				</div>
			);
			if block.pid != 0 {
				again_button(ui, r.acts, id);
			}
		},
	}
}

/// The Profile again button in `parent`, where block `id`'s process can be
/// sampled: on another host (its daemon samples), or here where processes
/// can be.
fn again_button(ui: &mut Ui<Tern>, parent: NodeId, id: u64) {
	if !hosts::on_this_machine(hosts::host_of(id)) || profile::SUPPORTED {
		ui!(ui, parent =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| again(app, id)}><i:repeat/>{tr!("widgets.profiler.profile_again")}</button>
		);
	}
}

/// `ms` as a clock (`0:07`, `1:20`).
fn clock(ms: u64) -> String {
	let secs = ms / 1000;
	format!("{}:{:02}", secs / 60, secs % 60)
}

/// The recording dial: the time sampled and the ring's progress.
fn tick_dial(ui: &mut Ui<Tern>, view: &ProfilerView, block: &ProfileBlock, profiles: &Profiles) {
	let Some(dial) = &view.dial else {
		return;
	};
	let Take::Recording { since, secs, hosted } = block.take else {
		return;
	};
	let cap = u64::from(secs) * 1000;
	let (ms, stopping) = if hosted {
		// The host's time sampled, run on by this window's clock since it
		// came: no clock across machines.
		match profiles.hosted.get(&view.id).and_then(|h| h.progress) {
			Some((Progress::Sampling { elapsed_ms, stopping }, at)) => {
				#[expect(
					clippy::cast_possible_truncation,
					clippy::cast_sign_loss,
					reason = "a non-negative span of ms"
				)]
				let since_heard = (ui.now - at).max(0.0) as u64;
				(elapsed_ms.saturating_add(since_heard), stopping)
			},
			_ => (0, false),
		}
	} else {
		sampled_here(profiles, view.id, ui.now)
			.unwrap_or_else(|| (now_ms().saturating_sub(since), false))
	};
	let ms = ms.min(cap);
	ui.set_text(dial.time, &clock(ms));
	#[expect(clippy::cast_precision_loss, reason = "a share of the dial")]
	let done = ms as f32 / cap.max(1) as f32;
	ui.set_attr(dial.ring, "stroke-dashoffset", format!("{:.2}", RING * (1.0 - done)));
	let sub = if stopping {
		tr!("widgets.profiler.stopping").into_owned()
	} else if view.show == Show::Elsewhere {
		tr!("widgets.profiler.another_window_is_recording_it").into_owned()
	} else {
		tr!(
			"widgets.profiler.pid_every_thread_every_1_ms",
			value = stencil_i18n::Arg::display(&block.pid),
		)
	};
	ui.set_text(dial.sub, &sub);
}

/// The time block `id`'s recording in this window sampled (ms) and whether
/// it stops, while it samples.
#[cfg(native)]
fn sampled_here(profiles: &Profiles, id: u64, now: f64) -> Option<(u64, bool)> {
	match profiles.live.state(id, now) {
		Some(live::Local::Sampling { elapsed, stopping }) => {
			Some((u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX), stopping))
		},
		_ => None,
	}
}

/// Nothing samples in a browser tab's window.
#[cfg(wasm)]
const fn sampled_here(_profiles: &Profiles, _id: u64, _now: f64) -> Option<(u64, bool)> {
	None
}

/// Drops columns and the sheet that don't fit the profile block whose root
/// is `root` (`narrow`, `tiny`) as its pane resizes or the font size
/// changes (its size observer, [`Ui::observe_size`]).
fn resized(app: &mut Tern, root: NodeId, size: stencil_ui::gfx::Size) {
	let z = super::zoom::factor(app);
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.profiler_views().find(|v| v.root == root) else {
		return;
	};
	let width = size.w / z;
	if width <= 0.0 || (width - view.width).abs() < 1.0 {
		return;
	}
	view.width = width;
	ui.toggle_class(view.root, "narrow", width < NARROW);
	ui.toggle_class(view.root, "tiny", width < TINY);
	ui.mark_paint(view.canvas);
}

/// Gives the focused profile block's search keyboard focus (⌘F); whether
/// one was focused.
pub fn focus_filter(app: &mut Tern) -> bool {
	let Some(id) = app.session.focus_id().filter(|_| focused(app)) else {
		return false;
	};
	let Some(filter) = app.stage.profiler(id).map(|v| v.filter) else {
		return false;
	};
	app.ui.focus(filter);
	input::show_find(app, id);
	true
}

/// Copies the selected box's function name in block `id`; false when it
/// has none selected or the search holds the keys.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.profiler(id) else {
		return false;
	};
	if app.ui.focused() == Some(view.filter) {
		return false;
	}
	let Some(selected) = view.flame.borrow().selected else {
		return false;
	};
	let name = view.label(selected);
	if name.is_empty() {
		return false;
	}
	app.ui.copy(name);
	true
}

/// Reads the current profile's function sheet, including its unloaded state.
pub fn read(app: &Tern, id: u64, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	let Some(v) = app.stage.profiler(id) else {
		return json!({ "show": "blank", "functions": [] });
	};
	let block = app.session.pane(id).and_then(Pane::profile);
	let flame = v.flame.borrow();
	let from = caps.from.unwrap_or(1).saturating_sub(1).min(v.rows.len());
	let functions: Vec<_> = v
		.rows
		.iter()
		.skip(from)
		.take(caps.rows)
		.filter_map(|&at| {
			let f = v.functions.get(at)?;
			let name = v
				.profile
				.as_ref()?
				.frames
				.get(f.frame as usize)?
				.name
				.as_str();
			Some(json!({
				"name": super::read::prefix(name, caps.chars), "self": f.own, "total": f.total,
				"name_clipped": super::read::prefix(name, caps.chars).len() < name.len(),
			}))
		})
		.collect();
	json!({
		"process": block.map(|b| super::read::prefix(&b.process, caps.chars)),
		"pid": block.map(|b| b.pid),
		"take": block.map(|b| &b.take), "samples": v.whole(),
		"weight_unit": if v.profile.as_ref().is_some_and(|p| p.meta.time_weighted) { "microseconds" } else { "samples" },
		"show": match &v.show {
			Show::Blank => "blank", Show::Sampling => "sampling", Show::Reading => "reading",
			Show::Elsewhere => "elsewhere", Show::Interrupted(_) => "interrupted",
			Show::Failed(..) => "failed", Show::Ready => "ready",
		},
		"error": match &v.show {
			Show::Failed(title, detail) => Some(json!({
				"title": super::read::prefix(title, caps.chars),
				"detail": super::read::prefix(detail, caps.chars),
			})),
			_ => None,
		},
		"focus": (flame.focus != 0).then(|| v.label(flame.focus)),
		"thread": v.thread.and_then(|t| v.profile.as_ref()?.threads.get(t as usize)),
		"query": super::read::prefix(&v.query, caps.chars),
		"functions": functions, "first": from + 1,
		"total": v.rows.len(), "more": v.rows.len().saturating_sub(from + functions.len()),
	})
}

/// Every profile block's view for `state.profile_blocks[]`: what it shows,
/// the tree's size, zoom, selection, search and the sheet.
pub fn state(app: &Tern) -> serde_json::Value {
	let blocks: Vec<serde_json::Value> = app
		.stage
		.profiler_views_ref()
		.map(|v| {
			let block = app.session.pane(v.id).and_then(Pane::profile);
			let f = v.flame.borrow();
			let name = |node: Option<u32>| node.map(|n| v.label(n));
			let show = match &v.show {
				Show::Blank => "blank",
				Show::Sampling => "sampling",
				Show::Reading => "reading",
				Show::Elsewhere => "elsewhere",
				Show::Interrupted(_) => "interrupted",
				Show::Failed(..) => "failed",
				Show::Ready => "ready",
			};
			serde_json::json!({
				"id": v.id,
				"process": block.map(|b| b.process.clone()),
				"pid": block.map(|b| b.pid),
				"show": show,
				"inverted": block.is_some_and(|b| b.inverted),
				"show_idle": block.is_some_and(|b| b.show_idle),
				"samples": v.whole(),
				"weight_unit": if v.profile.as_ref().is_some_and(|p| p.meta.time_weighted) { "microseconds" } else { "samples" },
				"hidden": v.tree.as_ref().map(|t| t.hidden),
				"nodes": v.tree.as_ref().map(|t| t.nodes.len()),
				"depth": v.tree.as_ref().map(|t| t.depth),
				"threads": v.profile.as_ref().map(|p| p.threads.len()),
				"thread": v.thread.and_then(|t| v.profile.as_ref().map(|p| p.threads[t as usize].clone())),
				"span": f.shown(),
				"focus": (f.focus != 0).then(|| v.label(f.focus)),
				"selected": name(f.selected),
				"picked": v.picked.and_then(|p| v.profile.as_ref().map(|pr| pr.frames[p as usize].name.clone())),
				"query": v.query,
				"functions": v.rows.len(),
				"sort": v.sort.to_string(),
				"side": v.side_open,
			})
		})
		.collect();
	serde_json::json!({ "blocks": blocks })
}

/// Moves absolutely positioned `node` to (`left`, `top`) window px from its
/// containing block (written over its zoom).
fn place(ui: &mut Ui<Tern>, node: NodeId, left: f32, top: f32) {
	let z = ui.zoom_of(node).at_least(0.01);
	ui.style(node)
		.set(P::Left, stencil_ui::css::Length::Px(z.local(left)))
		.set(P::Top, stencil_ui::css::Length::Px(z.local(top)));
}

/// The phone's levels above where block `id` is
/// ([`super::phone_nav`]), root first; empty at its root.
pub fn phone_crumbs(app: &Tern, id: u64) -> Vec<super::phone_nav::Crumb> {
	phone::crumbs(app, id)
}

/// Goes up `levels` of block `id`'s [`phone_crumbs`].
pub fn phone_pop(app: &mut Tern, id: u64, levels: usize) {
	if levels > 0 {
		phone::pop(app, id, levels);
	}
}
