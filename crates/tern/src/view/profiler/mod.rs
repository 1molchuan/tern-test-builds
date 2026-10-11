//! Profile blocks: a process's sampled call stacks as a flame graph among
//! the terminals.
//!
//! The platform's profiler samples them (`stencil_platform::profile`:
//! `sample` on macOS, `perf` on Linux, a `DbgHelp` sampler on Windows).
//!
//! A task-manager block's row menu (Profile, or the palette's Profile
//! process) opens a block beside it that records the selected process for
//! up to [`SECONDS`]: a dial counts the time, Stop ends early and keeps what
//! was sampled. The recording runs in this window ([`Profiles`]); the block
//! says when it ends ([`Take`]), so every window reads the file then: through
//! the file hub of the block's host ([`crate::files`], this machine's too),
//! parsing each piece as it arrives ([`profile::Parser`]), so a browser tab
//! shows what a desktop window on its serving machine recorded.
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
pub mod world;

use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc};

use stencil_kit::{Kbds, Segmented, SegmentedHandle, ToastLevel};
use stencil_platform::profile::{self, Function, Label, Profile, Shape, Tree};
use stencil_ui::{Component, EventKind, Items, NodeId, TimerId, Ui, css::Property as P, ui};

pub use self::world::Script;
use self::{
	flame::Flame,
	functions::{Fill, Sort},
};
use super::{Tern, vrows};
use crate::{
	files::wire,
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
	/// The recordings this window runs.
	live:  live::Live,
	/// Files being read through their host's hub, by block.
	reads: HashMap<u64, Read>,
	/// The dials' next tick.
	timer: Option<TimerId>,
}

impl Profiles {
	/// Hands the recordings the window's wake (`Doc::waker`).
	pub fn set_wake(&mut self, wake: stencil_window::Wake) {
		self.live.set_wake(wake);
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
		.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Where the recorder runs: desktop builds sample processes; the web client
/// samples none.
#[cfg(not(target_arch = "wasm32"))]
mod live {
	use std::{
		collections::HashMap,
		path::{Path, PathBuf},
		sync::Arc,
		time::Duration,
	};

	use stencil_platform::profile::{self, Error, Phase, Profile, Recording};
	use stencil_window::Wake;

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

	/// One recording and how long it sampled.
	struct Rec {
		/// The recording.
		recording: Recording,
		/// How long it sampled, once it stopped sampling.
		sampled:   Option<Duration>,
	}

	/// The recordings this window runs, by block.
	#[derive(Default)]
	pub struct Live {
		/// The window's wake.
		wake: Option<Wake>,
		/// The recordings.
		recs: HashMap<u64, Rec>,
	}

	impl Live {
		/// Keeps the window's wake.
		pub fn set_wake(&mut self, wake: Wake) {
			self.wake = Some(wake);
		}

		/// The wake (a no-op before the window gives one).
		fn wake(&self) -> Wake {
			self.wake.clone().unwrap_or_else(|| Arc::new(|| {}))
		}

		/// Starts recording `pid` for block `id` into `path` for up to
		/// `duration`; one already running for it is let go.
		pub fn start(&mut self, id: u64, pid: u32, path: PathBuf, duration: Duration) {
			let recording = Recording::start(pid, duration, path, self.wake());
			self.recs.insert(id, Rec { recording, sampled: None });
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

		/// What block `id`'s recording is doing, if this window runs one.
		pub fn state(&self, id: u64) -> Option<Local> {
			let rec = self.recs.get(&id)?;
			Some(match rec.recording.phase() {
				Phase::Sampling => Local::Sampling {
					elapsed:  rec.recording.elapsed(),
					stopping: rec.recording.stopped(),
				},
				Phase::Symbolicating | Phase::Done => Local::Reading,
			})
		}

		/// Takes the recordings that ended: block, profile (or why none)
		/// and how long they sampled (ms). Notes when the others stopped
		/// sampling.
		pub fn finished(&mut self) -> Vec<(u64, Result<Profile, Error>, u64)> {
			let mut done = Vec::new();
			for rec in self.recs.values_mut() {
				if rec.sampled.is_none() && rec.recording.phase() != Phase::Sampling {
					rec.sampled = Some(rec.recording.elapsed().min(rec.recording.duration()));
				}
			}
			self.recs.retain(|&id, rec| {
				let Some(result) = rec.recording.take() else {
					return true;
				};
				let sampled = rec
					.sampled
					.unwrap_or_else(|| rec.recording.elapsed().min(rec.recording.duration()));
				let ms = u64::try_from(sampled.as_millis()).unwrap_or(u64::MAX);
				done.push((id, result, ms));
				false
			});
			done
		}
	}

	/// Where a profile of `process` (`pid`) recorded at `since` goes:
	/// `<cache>/profiles/<process>-<pid>-<since>.<ext>`.
	pub fn path(process: &str, pid: u32, since: u64) -> Option<PathBuf> {
		let dir = stencil_platform::user::Env::current()
			.cache_dir("Tern")?
			.join("profiles");
		let name: String = process
			.chars()
			.map(|c| {
				if c.is_alphanumeric() || c == '-' || c == '_' {
					c
				} else {
					'_'
				}
			})
			.take(48)
			.collect();
		Some(dir.join(format!("{name}-{pid}-{since}.{}", profile::EXTENSION)))
	}

	/// Removes `path` when it is a profile Tern recorded (in the cache's
	/// `profiles` folder).
	pub fn forget(path: &Path) {
		let ours = stencil_platform::user::Env::current()
			.cache_dir("Tern")
			.is_some_and(|c| path.starts_with(c.join("profiles")));
		if ours
			&& let Err(err) = std::fs::remove_file(path)
			&& err.kind() != std::io::ErrorKind::NotFound
		{
			tracing::debug!(error = %err, "cannot remove an old profile");
		}
	}
}

/// Where the recorder runs: desktop builds sample processes; the web client
/// samples none.
#[cfg(target_arch = "wasm32")]
mod live {
	use std::{
		path::{Path, PathBuf},
		time::Duration,
	};

	use stencil_platform::profile::{Error, Profile};
	use stencil_window::Wake;

	/// What a recording this window runs is doing (never: none run here).
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	#[expect(dead_code, reason = "the desktop recorder's states, which the view matches")]
	pub enum Local {
		/// Sampling.
		Sampling {
			/// Time since it started.
			elapsed:  Duration,
			/// Stop was asked.
			stopping: bool,
		},
		/// Naming frames.
		Reading,
	}

	/// No recordings here.
	#[derive(Default)]
	pub struct Live;

	#[expect(
		clippy::unused_self,
		clippy::needless_pass_by_ref_mut,
		reason = "the desktop recorder's signatures"
	)]
	impl Live {
		/// Nothing records here.
		pub fn set_wake(&mut self, _wake: Wake) {}

		/// Nothing records here.
		pub fn start(&mut self, _id: u64, _pid: u32, _path: PathBuf, _duration: Duration) {}

		/// Nothing records here.
		pub const fn stop(&self, _id: u64) -> bool {
			false
		}

		/// Nothing records here.
		pub const fn cancel(&mut self, _id: u64) {}

		/// Nothing records here.
		pub const fn state(&self, _id: u64) -> Option<Local> {
			None
		}

		/// Nothing records here.
		pub const fn finished(&mut self) -> Vec<(u64, Result<Profile, Error>, u64)> {
			Vec::new()
		}
	}

	/// No files here.
	pub const fn path(_process: &str, _pid: u32, _since: u64) -> Option<PathBuf> {
		None
	}

	/// No files here.
	pub const fn forget(_path: &Path) {}
}

/// What a block's view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Show {
	/// Nothing yet.
	Blank,
	/// This window samples the process.
	Sampling,
	/// Sampling is over: frames are being named, or the file read.
	Reading,
	/// Another window samples it.
	Elsewhere,
	/// The window that sampled it went away before it finished.
	Interrupted,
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
	/// The Self and Total headers.
	heads:     [NodeId; 2],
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
		self.tree.as_ref().map_or(0, |t| t.nodes[0].total)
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
			_ => String::from("All threads"),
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
		<div class="tn-prof" role="region" aria-label="Profile"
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
				<button ref=idle class="fl-idle" role="switch" title="Show samples of threads parked in a wait"
					on:click={move |app: &mut Tern, _| input::toggle_idle(app, id)}><i:check/>"Idle"</button>
				<label ref=find class="fl-find">
					<i:search/>
					<input ref=filter type="search" placeholder="Search" aria-label="Search functions"
						spellcheck="false" autocomplete="off"
						on:input={move |app: &mut Tern, ev| input::searched(app, id, ev)}
						on:keydown={move |app: &mut Tern, ev| input::search_key(app, id, ev)}/>
					<span ref=count class="fl-count"/>
				</label>
				<button class="icon-btn fl-again" title="Profile again" aria-label="Profile again"
					on:click={move |app: &mut Tern, _| again(app, id)}><i:repeat/></button>
				<button class="icon-btn fl-report" title="Open the profiler's report" aria-label="Open the report"
					on:click={move |app: &mut Tern, _| open_report(app, id)}><i:doc/></button>
				<button ref=side_btn class="icon-btn fl-side-btn" title="Functions" aria-label="Functions"
					on:click={move |app: &mut Tern, _| input::toggle_side(app, id)}><i:dock-right/></button>
			</div>
			<div class="fl-main">
				<div ref=graph class="fl-graph">
					<div ref=crumbs class="fl-crumbs" role="navigation" aria-label="Zoom"/>
					<div ref=canvas class="fl-canvas" tabindex="0" role="img" aria-label="Flame graph"
						on:keydown={move |app: &mut Tern, ev| input::graph_key(app, id, ev)}
						on:pointerdown={move |app: &mut Tern, ev| input::graph_press(app, id, ev)}
						on:pointermove={move |app: &mut Tern, ev| input::graph_move(app, id, ev)}
						on:pointerleave={move |app: &mut Tern, _| input::graph_leave(app, id)}
						on:dblclick={move |app: &mut Tern, ev| input::graph_double(app, id, ev)}/>
					<div ref=tip class="fl-tip" aria-hidden="true">
						<div ref=tip_name class="fl-tip-n"/>
						<div ref=tip_from class="fl-tip-m"/>
						<div class="fl-tip-g">
							<span class="k">"Total"</span><span ref=tip_total class="v"/>
							<span class="k">"Self"</span><span ref=tip_own class="v"/>
						</div>
					</div>
				</div>
				<div class="fl-side">
					<div class="fl-side-head">
						<span class="fl-side-t">"Functions"</span>
						<span ref=side_n class="fl-side-n"/>
					</div>
					<div class="fl-heads" role="row">
						<button ref=head_own class="fl-h own" role="columnheader"
							on:click={move |app: &mut Tern, _| input::sort(app, id, Sort::Own)}><span class="lbl">"Self"</span><i:chev/></button>
						<button ref=head_total class="fl-h total" role="columnheader"
							on:click={move |app: &mut Tern, _| input::sort(app, id, Sort::Total)}><span class="lbl">"Total"</span><i:chev/></button>
						<span class="fl-h name" role="columnheader">"Function"</span>
					</div>
					<div ref=list class="fl-list" role="grid" aria-label="Functions" tabindex="0"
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
				<button class="btn sm quiet" title="Zoom into it  ⏎"
					on:click={move |app: &mut Tern, _| input::zoom_selected(app, id)}>"Zoom"<Kbds keys={&["⏎"]}/></button>
				<button class="btn sm quiet" title="Copy its name  ⌘C"
					on:click={move |app: &mut Tern, _| { copy(app, id); }}>"Copy"<Kbds keys={&["⌘", "C"]}/></button>
			</div>
			<div ref=state class="fl-state"/>
		</div>
	);
	let mode = Segmented::default()
		.option("down", "Top down")
		.option("up", "Bottom up")
		.value(if block.inverted { "up" } else { "down" })
		.on_change(move |app: &mut Tern, value| {
			app.session.set_profile_inverted(id, value == "up");
			app.render();
		})
		.mount(ui, r.modes);
	ui.add_class(mode.root, "mode-seg");
	ui.set_attr(mode.root, "aria-label", "Call tree");
	ui.on(r.filter, EventKind::FocusIn, move |app: &mut Tern, _| input::show_find(app, id));
	ui.on(r.filter, EventKind::FocusOut, move |app: &mut Tern, _| {
		app.ui
			.after(0.0, move |app: &mut Tern| input::show_find(app, id));
	});
	ui.on(r.canvas, EventKind::Wheel, move |app: &mut Tern, ev| input::graph_wheel(app, id, ev));
	ui.on(r.canvas, EventKind::Magnify, move |app: &mut Tern, ev| {
		input::graph_pinch(app, id, ev);
	});
	let flame = Rc::new(RefCell::new(Flame::default()));
	ui.set_painter(r.canvas, Some(flame::painter(Rc::clone(&flame))));
	let table = vrows::container(ui, r.list, 0, stencil_kit::TREE_ROW);
	ui.set_items(table, Items {
		mount:   Box::new(move |app: &mut Tern, row| {
			let node = vrows::row(&mut app.ui);
			let cells = Fill::create(&mut app.ui, node);
			let Tern { ui, stage, .. } = app;
			if let Some(view) = stage.profiler_mut(id) {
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
	});
	ProfilerView {
		id,
		root: r.root,
		name: r.name,
		pid: r.pid,
		facts: r.facts,
		threads: r.threads,
		mode,
		idle: r.idle,
		find: r.find,
		filter: r.filter,
		count: r.count,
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
		heads: [r.head_own, r.head_total],
		list: r.list,
		table,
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
	}
}

/// Profiles process `pid` (`process` its name): a profile block beside the
/// focused pane records it for up to [`SECONDS`].
pub fn record(app: &mut Tern, pid: u32, process: &str) {
	if let Err(error) = record_for(app, pid, process, SECONDS) {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "Couldn't profile", &error);
	}
}

/// Opens a profile block recording local `pid` for `seconds`; returns its pane.
pub fn record_for(app: &mut Tern, pid: u32, process: &str, seconds: u32) -> Result<u64, String> {
	let since = now_ms();
	let path = live::path(process, pid, since)
		.ok_or_else(|| String::from("Tern has no cache folder to keep the profile in."))?;
	tracing::debug!(pid, "profile recording");
	let block = ProfileBlock::recording(path.clone(), process.to_owned(), pid, since, seconds);
	let id = app.session.new_profile(hosts::LOCAL, block);
	app.profiles
		.live
		.start(id, pid, path, std::time::Duration::from_secs(u64::from(seconds)));
	app.render();
	Ok(id)
}

/// Records block `id`'s process again into a new file (the old one goes).
pub fn again(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::profile).cloned() else {
		return;
	};
	let since = now_ms();
	let Some(path) = live::path(&block.process, block.pid, since) else {
		return;
	};
	app.profiles.reads.remove(&id);
	app.profiles.live.start(
		id,
		block.pid,
		path.clone(),
		std::time::Duration::from_secs(u64::from(SECONDS)),
	);
	if let Some(old) = app
		.session
		.rerecord_profile(id, path, Take::Recording { since, secs: SECONDS })
	{
		live::forget(&old);
	}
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

/// Ends block `id`'s recording now; what was sampled is kept.
pub fn stop(app: &mut Tern, id: u64) {
	if app.profiles.live.stop(id) {
		app.render();
	}
}

/// Gives up block `id`'s recording and closes the block.
fn cancel(app: &mut Tern, id: u64) {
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
	super::file::open_from(app, Open::new(file, Where::Tab), crate::plugins::Origin::System);
	app.render();
}

/// Opens the profile `file` (a `sample` report or folded stacks) in a block
/// on its host, beside the focused pane.
pub fn open_path(app: &mut Tern, file: FileRef) -> u64 {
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
	let id = app.session.new_profile(file.host, block);
	app.render();
	id
}

/// Whether the focused pane is a profile block.
pub fn focused(app: &Tern) -> bool {
	app.session.focused().is_some_and(|p| p.profile().is_some())
}

/// Takes recordings that ended since the last sync (the wake) and brings
/// the blocks up to date.
pub fn poll(app: &mut Tern) {
	let mut changed = false;
	for (id, result, ms) in app.profiles.live.finished() {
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
			&& matches!(app.profiles.live.state(v.id), Some(live::Local::Reading))
	});
	if changed || reading {
		app.render();
	}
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
		Err(profile::Error::Unreadable(format!(
			"The profile is too large to show ({} MiB; at most {} MiB).",
			size >> 20,
			MAX_PROFILE_BYTES >> 20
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
	let zoom = super::zoom::factor(app);
	let reduced = app.ui.reduced_motion;
	let ids: Vec<u64> = app.stage.profiler_views_ref().map(|v| v.id).collect();
	let mut ticking = false;
	for id in ids {
		let Some(block) = app.session.pane(id).and_then(Pane::profile).cloned() else {
			continue;
		};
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
			if flame.zoom != zoom || flame.reduced != reduced {
				flame.zoom = zoom;
				flame.reduced = reduced;
				ui.mark_paint(view.canvas);
			}
		}
		sync_view(ui, view, &block, show, profiles);
	}
	if ticking && app.profiles.timer.is_none() {
		app.profiles.timer = Some(app.ui.after(TICK_MS, |app: &mut Tern| {
			app.profiles.timer = None;
			sync(app);
		}));
	}
}

/// What block `id`'s view should show.
fn show_of(app: &Tern, id: u64, block: &ProfileBlock) -> Show {
	match &block.take {
		Take::Failed { title, detail } => Show::Failed(title.clone(), detail.clone()),
		Take::Recording { since, secs } => match app.profiles.live.state(id) {
			Some(live::Local::Sampling { .. }) => Show::Sampling,
			Some(live::Local::Reading) => Show::Reading,
			None => {
				let now = now_ms();
				let end = since + u64::from(*secs) * 1000 + STALE_MS;
				if now > end {
					Show::Interrupted
				} else {
					Show::Elsewhere
				}
			},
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
			if size[0] > 0.0 && size[1] > 0.0 {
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
	ui.set_text(view.side_n, &stencil_editor::find::thousands(view.rows.len()));
	for (head, sort) in view.heads.into_iter().zip([Sort::Own, Sort::Total]) {
		ui.toggle_class(head, "on", view.sort == sort);
		ui.set_attr(
			head,
			"aria-sort",
			if view.sort == sort {
				"descending"
			} else {
				"none"
			},
		);
	}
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
	let mut facts =
		vec![format!("{} samples", stencil_editor::find::thousands(to_usize(tree.nodes[0].total)))];
	let ms = match block.take {
		Take::Recorded { ms } if ms > 0 => ms,
		_ => profile.meta.duration_ms,
	};
	if ms > 0 {
		#[expect(clippy::cast_precision_loss, reason = "seconds to one decimal")]
		let secs = ms as f64 / 1000.0;
		facts.push(format!("{secs:.1} s"));
	}
	let every = profile.meta.interval_us;
	if every > 0 {
		facts.push(if every % 1000 == 0 {
			format!("every {} ms", every / 1000)
		} else {
			#[expect(clippy::cast_precision_loss, reason = "a sampling interval")]
			let ms = every as f64 / 1000.0;
			format!("every {ms:.2} ms")
		});
	}
	if tree.hidden > 0 {
		facts.push(format!(
			"{} idle hidden",
			functions::share(tree.hidden, tree.hidden + tree.nodes[0].total)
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
	ui.set_attr(view.threads, "title", "Thread");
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
}

/// The zoom's breadcrumbs: the root, the focus's ancestors (the middle
/// ones folded past a few) and the focus.
fn crumbs(ui: &mut Ui<Tern>, view: &ProfilerView, focus: u32) {
	let Some(tree) = view.tree.clone() else {
		return;
	};
	ui.clear_children(view.crumbs);
	let path = tree.path(focus);
	let id = view.id;
	let shown: Vec<Option<u32>> = if path.len() > 6 {
		let mut v: Vec<Option<u32>> = vec![Some(path[0]), Some(path[1]), None];
		v.extend(path[path.len() - 3..].iter().copied().map(Some));
		v
	} else {
		path.iter().copied().map(Some).collect()
	};
	for (i, node) in shown.iter().enumerate() {
		if i > 0 {
			ui!(ui, view.crumbs => <span class="fl-sep" aria-hidden="true"><i:chev-r/></span>);
		}
		let Some(node) = *node else {
			ui!(ui, view.crumbs => <span class="fl-crumb more">"…"</span>);
			continue;
		};
		let name = if node == 0 {
			view.root_name()
		} else {
			profile::compact(&profile::short(&view.label(node))).into_owned()
		};
		let full = view.label(node);
		let c = ui!(ui, view.crumbs =>
			<button class="fl-crumb" title={full}
				on:click={move |app: &mut Tern, _| input::zoom(app, id, node)}>{name}</button>
		);
		if node == focus {
			ui.add_class(c.root, "cur");
			ui.set_attr(c.root, "aria-current", "true");
		}
		if node == 0 {
			ui.add_class(c.root, "root");
		}
	}
	let hint = if focus == 0 {
		"Click a box to select it · double-click to zoom"
	} else {
		"esc zooms out · 0 shows everything"
	};
	ui!(ui, view.crumbs => <span class="fl-hint">{hint.to_owned()}</span>);
}

/// The selected box's details: its function, binary and shares.
fn foot(ui: &mut Ui<Tern>, view: &ProfilerView, selected: Option<u32>) {
	let (Some(profile), Some(tree)) = (&view.profile, &view.tree) else {
		return;
	};
	let Some(node) = selected.and_then(|s| tree.nodes.get(s as usize)) else {
		ui.toggle_class(view.foot.root, "on", false);
		ui.set_attr(view.canvas, "aria-label", "Flame graph");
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
		format!(
			"total {} · {}",
			functions::share(node.total, whole),
			stencil_editor::find::thousands(to_usize(node.total))
		),
		format!(
			"self {} · {}",
			functions::share(node.own, whole),
			stencil_editor::find::thousands(to_usize(node.own))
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
			facts.push(format!("{} in {calls} places", functions::share(func.total, whole)));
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
		format!(
			"Flame graph; selected {} ({})",
			profile::short(&name),
			functions::share(node.total, whole)
		),
	);
}

/// `n` as an index-sized count (saturating).
fn to_usize(n: u64) -> usize {
	usize::try_from(n).unwrap_or(usize::MAX)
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
					<div class="fl-card-t">"Reading symbols"</div>
					<div class="fl-card-s">{format!("Naming the frames sampled from {process} and building the call tree.")}</div>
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
							<span class="fl-dial-of">{format!("of {}", clock(u64::from(seconds) * 1000))}</span>
						</div>
					</div>
					<div class="fl-card-t"><span class="fl-live" aria-hidden="true"/>{format!("Profiling {process}")}</div>
					<div ref=sub class="fl-card-s mono"/>
					<div ref=acts class="fl-card-acts"/>
				</div>
			);
			if here {
				ui!(ui, r.acts =>
					<button class="btn sm" title="Stop and show the profile  ⏎"
						on:click={move |app: &mut Tern, _| stop(app, id)}>"Stop"<Kbds keys={&["⏎"]}/></button>
				);
				ui!(ui, r.acts =>
					<button class="btn sm quiet" title="Cancel and close the block  esc"
						on:click={move |app: &mut Tern, _| cancel(app, id)}>"Cancel"<Kbds keys={&["esc"]}/></button>
				);
			}
			view.dial = Some(Dial { ring: r.ring, time: r.time, sub: r.sub });
		},
		Show::Interrupted => {
			let r = ui!(ui, view.state =>
				<div class="fl-card">
					<span class="fl-ring"><i:flame/></span>
					<div class="fl-card-t">"The recording was interrupted"</div>
					<div class="fl-card-s">{format!("The window profiling {process} closed before it finished.")}</div>
					<div ref=acts class="fl-card-acts"/>
				</div>
			);
			again_button(ui, r.acts, id);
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
			again_button(ui, r.acts, id);
		},
	}
}

/// The Profile again button in `parent`, where processes can be sampled.
fn again_button(ui: &mut Ui<Tern>, parent: NodeId, id: u64) {
	if profile::SUPPORTED {
		ui!(ui, parent =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| again(app, id)}><i:repeat/>"Profile again"</button>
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
	let Take::Recording { since, secs } = block.take else {
		return;
	};
	let cap = u64::from(secs) * 1000;
	let (ms, stopping) = match profiles.live.state(view.id) {
		Some(live::Local::Sampling { elapsed, stopping }) => {
			(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX), stopping)
		},
		_ => (now_ms().saturating_sub(since), false),
	};
	let ms = ms.min(cap);
	ui.set_text(dial.time, &clock(ms));
	#[expect(clippy::cast_precision_loss, reason = "a share of the dial")]
	let done = ms as f32 / cap.max(1) as f32;
	ui.set_attr(dial.ring, "stroke-dashoffset", format!("{:.2}", RING * (1.0 - done)));
	let sub = if stopping {
		String::from("Stopping…")
	} else if view.show == Show::Elsewhere {
		String::from("Another window is recording it")
	} else {
		format!("pid {} · every thread · every 1 ms", block.pid)
	};
	ui.set_text(dial.sub, &sub);
}

/// Drops columns and the sheet that don't fit each profile block's width
/// (`narrow`, `tiny`) as panes resize or the font size changes; every
/// frame, cheap while widths stay.
pub fn fit(app: &mut Tern) {
	let z = super::zoom::factor(app);
	let Tern { ui, stage, .. } = app;
	for view in stage.profiler_views() {
		let width = ui.box_size(view.root)[0] / z;
		if width <= 0.0 || (width - view.width).abs() < 1.0 {
			continue;
		}
		view.width = width;
		ui.toggle_class(view.root, "narrow", width < NARROW);
		ui.toggle_class(view.root, "tiny", width < TINY);
		ui.mark_paint(view.canvas);
	}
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
	app.ui.input.copied = Some(name);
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
		"show": match &v.show {
			Show::Blank => "blank", Show::Sampling => "sampling", Show::Reading => "reading",
			Show::Elsewhere => "elsewhere", Show::Interrupted => "interrupted",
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
				Show::Interrupted => "interrupted",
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
	let z = ui.current_zoom(node).max(0.01);
	ui.style(node)
		.set(P::Left, stencil_ui::css::Length::Px(left / z))
		.set(P::Top, stencil_ui::css::Length::Px(top / z));
}
